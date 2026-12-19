#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
GLB="$ROOT/scripts/glb.js"
INSPECT="$ROOT/scripts/inspect.js"

BA="${BK_BA:-ba}"
if ! command -v "$BA" >/dev/null 2>&1; then
  echo "tests/glb.sh: Baku 0.7.5 not found; set BK_BA or add ba to PATH (see docs/runtime.md)" >&2
  exit 1
fi
VERSION="$("$BA" --version)"
case "$VERSION" in
  "ba 0.7.5 "*) ;;
  *)
    echo "tests/glb.sh: requires Baku 0.7.5, got: $VERSION" >&2
    exit 1
    ;;
esac

WORK="$(mktemp -d "${TMPDIR:-/tmp}/glbtest.XXXXXX")"
RT="$WORK/r"
FIX="$WORK/fixtures"
COPIES="$WORK/copies"
OUT="$WORK/out"
mkdir -p "$RT" "$FIX" "$COPIES" "$OUT"

cleanup() {
  for session in build export fresh metric reopen ids2 default raw nf; do
    "$BA" --runtime-dir "$RT" --session "$session" session.shutdown >/dev/null 2>&1 || true
  done
  rm -rf "$WORK"
}
trap cleanup EXIT

ba() { "$BA" --runtime-dir "$RT" "$@"; }

reset_session() {
  ba --session "$1" session.reset --width 320 --height 240 >/dev/null
}

save_blend() {
  local session="$1" path="$2"
  ba --session "$session" session.save --path "$path" >/dev/null
}

hash_pair() {
  local tag="$1" source="$2" copy="$3"
  (cd / && sha256sum "$source" "$copy") > "$WORK/$tag.sha"
}

check_hashes() {
  local tag="$1"
  if ! sha256sum -c "$WORK/$tag.sha" >/dev/null 2>&1; then
    echo "on-disk .blend changed during export test $tag" >&2
    sha256sum -c "$WORK/$tag.sha" >&2 || true
    exit 1
  fi
}

run_glb() {
  local session="$1" params="$2" out="$3"
  if ! ba --session "$session" script.run --path "$GLB" --params "$params" > "$out" 2> "$out.err"; then
    echo "glb.js failed in session $session: $params" >&2
    cat "$out" >&2 || true
    cat "$out.err" >&2 || true
    exit 1
  fi
  if ! jq -e '.truncated == false and (.result | type == "object")' "$out" >/dev/null; then
    echo "glb.js returned an invalid or truncated result in session $session" >&2
    head -c 2000 "$out" >&2 || true
    exit 1
  fi
  jq '.result' "$out" > "$out.result"
}

run_glb_fail() {
  local session="$1" params="$2" out="$3"
  if ba --session "$session" script.run --path "$GLB" --params "$params" > "$out" 2>&1; then
    echo "glb.js unexpectedly succeeded in session $session: $params" >&2
    cat "$out" >&2
    exit 1
  fi
  if ! jq -e '.ok == false and (.error.message | type == "string")' "$out" >/dev/null; then
    echo "glb.js failure did not return a structured error in session $session" >&2
    cat "$out" >&2 || true
    exit 1
  fi
}

run_inspect() {
  local session="$1" out="$2"
  if ! ba --session "$session" script.run --path "$INSPECT" > "$out" 2> "$out.err"; then
    echo "inspect.js failed in session $session" >&2
    cat "$out" >&2 || true
    cat "$out.err" >&2 || true
    exit 1
  fi
  if ! jq -e '.truncated == false and (.result | type == "object")' "$out" >/dev/null; then
    echo "inspect.js returned an invalid result in session $session" >&2
    exit 1
  fi
  jq '.result' "$out" > "$out.result"
}

open_copy() {
  local session="$1" source="$2" copy="$3" tag="$4"
  cp "$source" "$copy"
  hash_pair "$tag" "$source" "$copy"
  reset_session "$session"
  ba --session "$session" session.open --path "$copy" >/dev/null
}

cat > "$WORK/defs.jq" <<'JQ'
def absv: if . < 0 then -. else . end;
def near($a; $b; $tol): (($a - $b) | absv) <= $tol;
def vnear($a; $b; $tol):
  ($a | type) == "array" and ($b | type) == "array" and
  ($a | length) == ($b | length) and
  all(range(0; ($a | length)); . as $i | near($a[$i]; $b[$i]; $tol));
def partByName($r; $name):
  ([$r.parts[] | select(.name == $name)]) as $a
  | if ($a | length) == 1 then $a[0] else error("expected one part named " + $name) end;
def partById($r; $id):
  ([$r.parts[] | select(.id == $id)]) as $a
  | if ($a | length) == 1 then $a[0] else error("expected one part id " + ($id | tostring)) end;
def partMap($r): reduce $r.parts[] as $p ({}; .[$p.id] = $p);
def idsManaged($r):
  all($r.parts[]; (.id | type) == "string" and (.id | length) > 0) and
  (([$r.parts[].id] | unique | length) == ($r.parts | length));
def partInfoShape:
  (keys | sort) == ["id", "label", "name", "parent", "type"];
def allPartInfoShape($r): all($r.parts[]; partInfoShape);
def inspectPivot: if .matrix == null then null else [.matrix[3], .matrix[7], .matrix[11]] end;
def sameInspectGeometry($a; $b; $tol):
  (($a.parts | length) == ($b.parts | length)) and
  all($a.parts[]; . as $p |
    ([$b.parts[] | select(.id == $p.id)]) as $m |
    ($m | length) == 1 and
    ($m[0]) as $q |
    $q.name == $p.name and $q.parent == $p.parent and $q.type == $p.type and
    (($p.bounds == null and $q.bounds == null) or
      ($p.bounds != null and $q.bounds != null and
        vnear($p.bounds.min; $q.bounds.min; $tol) and
        vnear($p.bounds.max; $q.bounds.max; $tol))) and
    (($p.matrix == null and $q.matrix == null) or
      ($p.matrix != null and $q.matrix != null and
        vnear(($q | inspectPivot); ($p | inspectPivot); $tol))));
JQ

# ---------------------------------------------------------------------------
# 1. METRIC 0.01 chair with transformed parent, delta_scale and delta_location.
# ---------------------------------------------------------------------------
reset_session build
cat > "$WORK/chair_setup.js" <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.01;

function box(name, sx, sy, sz) {
  const x = sx / 2, y = sy / 2, z = sz / 2;
  const me = D.meshes.new(name + "Mesh");
  me.from_pydata(
    [[-x,-y,-z],[x,-y,-z],[x,y,-z],[-x,y,-z],[-x,-y,z],[x,-y,z],[x,y,z],[-x,y,z]],
    [],
    [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]
  );
  me.update();
  const ob = D.objects.new(name, me);
  C.scene.collection.objects.link(ob);
  return ob;
}

const stage = D.objects.new("Stage", null);
C.scene.collection.objects.link(stage);
stage.location = [10, 20, 0];
stage.rotation_euler = [0, 0, Math.PI / 2];
stage["bk_id"] = "stage";
stage["bk_label"] = "Stage Label";
stage["secret"] = "stage-secret";
stage["meta.secret"] = "stage-nested-secret";

const chair = D.objects.new("ChairRoot", null);
C.scene.collection.objects.link(chair);
chair.parent = stage;
chair.location = [1, 0, 0];
chair.scale = [100, 100, 100];
chair["bk_id"] = "chair-root";
chair["bk_label"] = "Chair Root";
chair["secret"] = "chair-secret";

const seat = box("Seat", 0.4, 0.2, 0.1);
seat.parent = chair;
seat.location = [0, 1, 0.5];
seat["bk_id"] = "seat";
seat["bk_label"] = "Chair Seat";
seat["secret"] = "seat-secret";
seat["meta.secret"] = "seat-nested-secret";
seat["deep.nested.secret"] = "seat-deep-secret";
seat.data["mesh_secret"] = "mesh-secret";
seat.data["mesh.nested"] = "mesh-nested-secret";

const mat = D.materials.new("SeatMat");
mat.use_nodes = true;
mat["mat_secret"] = "mat-secret";
mat["mat.nested"] = "mat-nested-secret";
seat.data.materials.append(mat);

bpy.ops.mesh.primitive_cube_add({ size: 20 });
const delta = C.active_object;
delta.name = "DeltaCube";
delta.data.name = "DeltaMesh";
delta.delta_scale = [2, 1, 1];
delta.delta_location = [10, 0, 0];
delta["bk_id"] = "delta";
delta["bk_label"] = "Delta Cube";
delta["secret"] = "delta-secret";

C.scene["scene_secret"] = "scene-secret";
return { objects: C.scene.objects.length };
JS
ba --session build script.run --path "$WORK/chair_setup.js" >/dev/null
save_blend build "$FIX/chair_source.blend"

open_copy export "$FIX/chair_source.blend" "$COPIES/chair_work.blend" chair
run_inspect export "$WORK/chair_inspect_source.json"
jq -e -L "$WORK" '
  include "defs";
  . as $r | near($r.scale; 0.01; 1e-6) and ($r.parts | length) == 4 and
  (partByName($r; "DeltaCube") | .bounds != null and
    near(.bounds.max[0] - .bounds.min[0]; 0.4; 1e-5) and
    near(.bounds.max[1] - .bounds.min[1]; 0.2; 1e-5) and
    near(.bounds.max[2] - .bounds.min[2]; 0.2; 1e-5) and
    vnear(.bounds.min; [-0.1, -0.1, -0.1]; 1e-5) and
    vnear(.bounds.max; [0.3, 0.1, 0.1]; 1e-5))
' "$WORK/chair_inspect_source.json.result" >/dev/null

run_glb export "{\"action\":\"export\",\"path\":\"$OUT/chair.glb\"}" "$WORK/chair_export.json"
check_hashes chair

cat > "$WORK/assert_chair_export.jq" <<'JQ'
include "defs";
. as $r
| ($r | keys | sort) == ["action", "parts", "path", "scale"] and
  $r.action == "export" and
  near($r.scale; 0.01; 1e-6) and
  ($r.parts | length) == 4 and
  allPartInfoShape($r) and
  idsManaged($r) and
  (partByName($r; "Stage") | .id == "stage" and .label == "Stage Label" and .parent == null and .type == "EMPTY") and
  (partByName($r; "ChairRoot") | .id == "chair-root" and .label == "Chair Root" and .parent == "stage") and
  (partByName($r; "Seat") | .id == "seat" and .label == "Chair Seat" and .parent == "chair-root" and .type == "MESH") and
  (partByName($r; "DeltaCube") | .id == "delta" and .label == "Delta Cube" and .parent == null and .type == "MESH")
JQ
jq -e -L "$WORK" -f "$WORK/assert_chair_export.jq" "$WORK/chair_export.json.result" >/dev/null

python3 - "$OUT/chair.glb" <<'PY'
import json, struct, sys
raw = open(sys.argv[1], "rb").read()
magic, ver, total = struct.unpack_from("<III", raw, 0)
assert magic == 0x46546C67 and ver == 2 and total == len(raw), "bad GLB header"
clen, ctype = struct.unpack_from("<II", raw, 12)
assert ctype == 0x4E4F534A, "first chunk is not JSON"
doc = json.loads(raw[20:20 + clen])
off = 20 + clen
blen, btype = struct.unpack_from("<II", raw, off)
assert btype == 0x004E4942 and off + 8 + blen == len(raw), "bad BIN chunk"
allowed = {"bk_id", "bk_label"}
seen_extras = []
def walk(v, where):
    if isinstance(v, dict):
        if "extras" in v:
            seen_extras.append((where, v["extras"]))
        for k, x in v.items():
            walk(x, where + "/" + str(k))
    elif isinstance(v, list):
        for i, x in enumerate(v):
            walk(x, where + "/" + str(i))
walk(doc, "")
assert len(seen_extras) == 4, seen_extras
for where, extras in seen_extras:
    assert where.startswith("/nodes/"), f"extras outside a node at {where}"
    assert isinstance(extras, dict) and extras and set(extras) <= allowed, extras
    assert all(isinstance(v, str) and v for v in extras.values()), extras
assert doc["scenes"][0]["name"] == "Scene", doc["scenes"]
assert len(doc["scenes"]) == 1, doc["scenes"]
nodes = {n["name"]: n for n in doc["nodes"]}
assert set(nodes) == {"Stage", "ChairRoot", "Seat", "DeltaCube"}, nodes.keys()
assert nodes["Stage"]["extras"] == {"bk_id": "stage", "bk_label": "Stage Label"}
assert nodes["ChairRoot"]["extras"] == {"bk_id": "chair-root", "bk_label": "Chair Root"}
assert nodes["Seat"]["extras"] == {"bk_id": "seat", "bk_label": "Chair Seat"}
assert nodes["DeltaCube"]["extras"] == {"bk_id": "delta", "bk_label": "Delta Cube"}
assert doc["materials"][0]["name"] == "SeatMat" and "extras" not in doc["materials"][0]
assert "extras" not in doc["scenes"][0]
for m in doc["meshes"]:
    assert "extras" not in m, m
idx = {n["name"]: i for i, n in enumerate(doc["nodes"])}
assert doc["scenes"][0]["nodes"] == [idx["DeltaCube"], idx["Stage"]] or set(doc["scenes"][0]["nodes"]) == {idx["DeltaCube"], idx["Stage"]}
assert nodes["Stage"].get("children") == [idx["ChairRoot"]], nodes["Stage"]
assert nodes["ChairRoot"].get("children") == [idx["Seat"]], nodes["ChairRoot"]
assert "children" not in nodes["Seat"] and "children" not in nodes["DeltaCube"]
def near(a, b, tol=1e-5):
    return abs(a - b) <= tol
stage_scale = nodes["Stage"].get("scale", [1, 1, 1])
chair_scale = nodes["ChairRoot"].get("scale", [1, 1, 1])
assert all(near(v, 0.01) for v in stage_scale), stage_scale
assert all(near(v, 100.0) for v in chair_scale), chair_scale
assert "scale" not in nodes["Seat"], nodes["Seat"]
delta_scale = nodes["DeltaCube"].get("scale", [1, 1, 1])
assert near(delta_scale[0], 0.02) and near(delta_scale[1], 0.01) and near(delta_scale[2], 0.01), delta_scale
assert all(near(v, t) for v, t in zip(nodes["DeltaCube"].get("translation", [0, 0, 0]), [0.1, 0, 0])), nodes["DeltaCube"]
for token in (b"stage-secret", b"chair-secret", b"seat-secret", b"mesh-secret", b"mat-secret",
              b"scene-secret", b"stage-nested-secret", b"seat-nested-secret", b"seat-deep-secret"):
    assert token not in raw, f"leaked metadata token {token!r}"
print("chair glb ok")
PY

# Fresh scale-1 import: geometry via inspect.js matches source physical metres.
reset_session fresh
run_glb fresh "{\"action\":\"import\",\"path\":\"$OUT/chair.glb\",\"labels\":{\"Seat\":\"Manual Seat\",\"Stage\":\"Manual Stage\"}}" "$WORK/chair_import.json"
run_inspect fresh "$WORK/chair_inspect_fresh.json"

cat > "$WORK/assert_chair_import.jq" <<'JQ'
include "defs";
($r[0]) as $ri | ($ins[0]) as $ii | ($src[0]) as $si
| near($ri.scale; 1; 1e-9) and
  (($ri | keys | sort) == ["action", "parts", "path", "scale"]) and
  $ri.action == "import" and ($ri.parts | length) == 4 and
  allPartInfoShape($ri) and idsManaged($ri) and
  (partByName($ri; "Stage") | .id == "stage" and .label == "Manual Stage" and .parent == null and .type == "EMPTY") and
  (partByName($ri; "ChairRoot") | .id == "chair-root" and .label == "Chair Root" and .parent == "stage") and
  (partByName($ri; "Seat") | .id == "seat" and .label == "Manual Seat" and .parent == "chair-root" and .type == "MESH") and
  (partByName($ri; "DeltaCube") | .id == "delta" and .label == "Delta Cube" and .parent == null and .type == "MESH") and
  ($ii.scale == 1 and $ii.duplicate_ids == [] and ($ii.parts | length) == 4) and
  sameInspectGeometry($si; $ii; 1e-5) and
  (partByName($ii; "DeltaCube") | .bounds != null and
    near(.bounds.max[0] - .bounds.min[0]; 0.4; 1e-5) and
    near(.bounds.max[1] - .bounds.min[1]; 0.2; 1e-5) and
    near(.bounds.max[2] - .bounds.min[2]; 0.2; 1e-5) and
    vnear(.bounds.min; [-0.1, -0.1, -0.1]; 1e-5) and
    vnear(.bounds.max; [0.3, 0.1, 0.1]; 1e-5) and
    vnear(inspectPivot; [0.1, 0, 0]; 1e-5)) and
  (partByName($ii; "Seat") | .bounds != null and
    vnear(.bounds.min; [-1.0, 0.01, 0.45]; 1e-5) and
    vnear(.bounds.max; [-0.8, 0.41, 0.55]; 1e-5) and
    vnear(inspectPivot; [-0.9, 0.21, 0.5]; 1e-5))
JQ
jq -e -L "$WORK" -n \
  --slurpfile r "$WORK/chair_import.json.result" \
  --slurpfile ins "$WORK/chair_inspect_fresh.json.result" \
  --slurpfile src "$WORK/chair_inspect_source.json.result" \
  -f "$WORK/assert_chair_import.jq" >/dev/null

run_glb fresh "{\"action\":\"label\",\"labels\":{\"seat\":\"Labeled Seat\",\"ChairRoot\":\"Labeled Root\"}}" "$WORK/chair_label.json"
jq -e -L "$WORK" '
  include "defs";
  . as $r | ($r | keys | sort) == ["action", "parts", "scale"] and
  $r.action == "label" and allPartInfoShape($r) and
  (($r.parts | length) == 2) and
  (partById($r; "seat") | .label == "Labeled Seat") and
  (partById($r; "chair-root") | .label == "Labeled Root")
' "$WORK/chair_label.json.result" >/dev/null
save_blend fresh "$FIX/labeled_source.blend"

open_copy export "$FIX/labeled_source.blend" "$COPIES/labeled_work.blend" labeled
run_glb export "{\"action\":\"export\",\"path\":\"$OUT/chair_labeled.glb\"}" "$WORK/chair_labeled_export.json"
check_hashes labeled
python3 - "$OUT/chair_labeled.glb" <<'PY'
import json, struct, sys
raw = open(sys.argv[1], "rb").read()
n = struct.unpack_from("<I", raw, 12)[0]
doc = json.loads(raw[20:20 + n])
nodes = {x["name"]: x for x in doc["nodes"]}
assert nodes["Seat"]["extras"] == {"bk_id": "seat", "bk_label": "Labeled Seat"}
assert nodes["Stage"]["extras"] == {"bk_id": "stage", "bk_label": "Manual Stage"}
assert nodes["ChairRoot"]["extras"] == {"bk_id": "chair-root", "bk_label": "Labeled Root"}
assert nodes["DeltaCube"]["extras"] == {"bk_id": "delta", "bk_label": "Delta Cube"}
PY

reset_session reopen
run_glb reopen "{\"action\":\"import\",\"path\":\"$OUT/chair_labeled.glb\"}" "$WORK/reopen_import.json"
jq -e -L "$WORK" '
  include "defs";
  . as $r | near($r.scale; 1; 1e-9) and ($r.parts | length) == 4 and
  allPartInfoShape($r) and idsManaged($r) and
  (partById($r; "seat") | .label == "Labeled Seat" and .parent == "chair-root") and
  (partById($r; "stage") | .label == "Manual Stage") and
  (partById($r; "chair-root") | .label == "Labeled Root") and
  (partById($r; "delta") | .label == "Delta Cube")
' "$WORK/reopen_import.json.result" >/dev/null
run_inspect reopen "$WORK/reopen_inspect_before.json"
# Import the same labeled GLB twice; existing parts stay byte-for-byte identical in inspect output.
run_glb reopen "{\"action\":\"import\",\"path\":\"$OUT/chair_labeled.glb\",\"labels\":{\"Seat\":\"Seat Copy\"}}" "$WORK/reopen_import2.json"
run_inspect reopen "$WORK/reopen_inspect_after.json"
jq -e -L "$WORK" '
  include "defs";
  ($b[0]) as $before | ($a[0]) as $after
  | ($after.duplicate_ids == []) and
    (($after.parts | length) == ($before.parts | length) + 4) and
    all($before.parts[]; . as $p |
      ([$after.parts[] | select(.name == $p.name)] as $m |
        ($m | length) == 1 and $m[0] == $p))
' -n \
  --slurpfile b "$WORK/reopen_inspect_before.json.result" \
  --slurpfile a "$WORK/reopen_inspect_after.json.result" >/dev/null
jq -e -L "$WORK" '
  include "defs";
  . as $r | ($r.parts | length) == 4 and allPartInfoShape($r) and idsManaged($r) and
  (partByName($r; "Seat.001") | .label == "Seat Copy" and .parent == "chair-root-2") and
  (partByName($r; "ChairRoot.001") | .id == "chair-root-2" and .label == "Labeled Root") and
  (partByName($r; "DeltaCube.001") | .id == "delta-2")
' "$WORK/reopen_import2.json.result" >/dev/null

# METRIC 0.01 import inverts the scale once and preserves metres, including delta_scale on export.
reset_session metric
ba --session metric script.run --code \
  'C.scene.unit_settings.system = "METRIC"; C.scene.unit_settings.scale_length = 0.01; return true;' >/dev/null
run_glb metric "{\"action\":\"import\",\"path\":\"$OUT/chair.glb\"}" "$WORK/chair_metric.json"
run_inspect metric "$WORK/chair_metric_inspect.json"
jq -e -L "$WORK" -n \
  --slurpfile r "$WORK/chair_metric.json.result" \
  --slurpfile ins "$WORK/chair_metric_inspect.json.result" \
  --slurpfile src "$WORK/chair_inspect_source.json.result" '
  include "defs";
  ($r[0]) as $ri | ($ins[0]) as $ii | ($src[0]) as $si
  | near($ri.scale; 0.01; 1e-6) and allPartInfoShape($ri) and idsManaged($ri) and
    ($ri.parts | length) == 4 and $ii.duplicate_ids == [] and
    sameInspectGeometry($si; $ii; 1e-5)
' >/dev/null
ba --session metric script.run --code \
  'const stage=D.objects.get("Stage"); const root=D.objects.get("ChairRoot"); const seat=D.objects.get("Seat"); const delta=D.objects.get("DeltaCube"); const mw=seat.matrix_world; return {stageScale:[stage.scale[0],stage.scale[1],stage.scale[2]], rootScale:[root.scale[0],root.scale[1],root.scale[2]], seatLoc:[seat.location[0],seat.location[1],seat.location[2]], seatWorld:[mw[0][3],mw[1][3],mw[2][3]], deltaScale:[delta.scale[0],delta.scale[1],delta.scale[2]], deltaLoc:[delta.location[0],delta.location[1],delta.location[2]]};' \
  > "$WORK/metric_state.json"
jq -e -L "$WORK" '
  include "defs";
  .result as $s
  | vnear($s.stageScale; [1,1,1]; 1e-4) and
    vnear($s.rootScale; [100,100,100]; 1e-3) and
    vnear($s.seatLoc; [0,1,0.5]; 1e-5) and
    vnear($s.seatWorld; [-90,21,50]; 1e-3) and
    vnear($s.deltaScale; [2,1,1]; 1e-4) and
    vnear($s.deltaLoc; [10,0,0]; 1e-4)
' "$WORK/metric_state.json" >/dev/null

# ---------------------------------------------------------------------------
# 2. Nested extras, object-linked materials, other scenes, and disposable copy.
# ---------------------------------------------------------------------------
reset_session raw
cat > "$WORK/raw_setup.js" <<'JS'
const parent = D.objects.new("Parent", null);
C.scene.collection.objects.link(parent);
parent["bk_id"] = "raw-parent";
parent["bk_label"] = "Raw Parent";
parent["secret"] = "parent-secret";

bpy.ops.mesh.primitive_cube_add({ size: 1 });
const child = C.active_object;
child.name = "Child";
child.parent = parent;
child.location = [2, 0, 0];
child["bk_id"] = "raw-child";
child["bk_label"] = "Raw Child";
child["secret"] = "child-secret";
child.data["mesh_secret"] = "mesh-secret";

const mat = D.materials.new("RawMat");
mat.use_nodes = true;
mat["mat_secret"] = "mat-secret";
child.data.materials.append(mat);
C.scene["scene_secret"] = "scene-secret";
return { objects: C.scene.objects.length };
JS
ba --session raw script.run --path "$WORK/raw_setup.js" >/dev/null
ba --session raw script.run --code \
  'await bpy.ops.export_scene.gltf({filepath: params.out + "/raw_base.glb", export_format: "GLB", export_extras: true}); return true;' \
  --params "{\"out\":\"$OUT\"}" >/dev/null
python3 - "$OUT/raw_base.glb" "$OUT/raw_nested.glb" <<'PY'
import json, struct, sys
src, dst = sys.argv[1], sys.argv[2]
raw = open(src, "rb").read()
clen, ctype = struct.unpack_from("<II", raw, 12)
doc = json.loads(raw[20:20 + clen])
rest = raw[20 + clen:]
for node in doc["nodes"]:
    if node["name"] == "Parent":
        node["extras"] = {
            "bk_id": "raw-parent",
            "bk_label": "Raw Parent",
            "meta": {"secret": "nested-parent-secret", "deep": {"x": "deep-secret"}},
            "tags": ["a", "b"],
        }
    elif node["name"] == "Child":
        node["extras"] = {
            "bk_id": "raw-child",
            "bk_label": "Raw Child",
            "meta": {"secret": "nested-child-secret"},
            "truth": True,
            "count": 3,
        }
doc["scenes"][0]["extras"] = {"scene_secret": "scene-secret"}
doc["meshes"][0]["extras"] = {"mesh_secret": "mesh-secret"}
doc["materials"][0]["extras"] = {"mat_secret": "mat-secret"}
body = json.dumps(doc, separators=(",", ":")).encode()
body += b" " * ((4 - len(body) % 4) % 4)
out = struct.pack("<II", len(body), 0x4E4F534A) + body + rest
out = struct.pack("<III", 0x46546C67, 2, 12 + len(out)) + out
open(dst, "wb").write(out)
PY

reset_session raw
run_glb raw "{\"action\":\"import\",\"path\":\"$OUT/raw_nested.glb\"}" "$WORK/raw_import.json"
jq -e -L "$WORK" '
  include "defs";
  . as $r | near($r.scale; 1; 1e-9) and allPartInfoShape($r) and idsManaged($r) and
  ($r.parts | length) == 2 and
  (partByName($r; "Parent") | .id == "raw-parent" and .label == "Raw Parent" and .parent == null and .type == "EMPTY") and
  (partByName($r; "Child") | .id == "raw-child" and .label == "Raw Child" and .parent == "raw-parent" and .type == "MESH")
' "$WORK/raw_import.json.result" >/dev/null
ba --session raw script.run --code '
const child = D.objects.get("Child");
const parent = D.objects.get("Parent");
const dm = D.materials.new("DataMat"); dm.use_nodes = true; dm["data_secret"] = "data-secret";
const om = D.materials.new("ObjMat"); om.use_nodes = true; om["obj_secret"] = "obj-secret";
if (child.data.materials.length === 0) child.data.materials.append(dm);
else child.data.materials[0] = dm;
const slot = child.material_slots[0];
slot.link = "OBJECT";
slot.material = om;
child.data["mesh_secret2"] = "mesh-secret2";
C.scene["scene_secret"] = "scene-secret";

const other = D.scenes.new("OtherScene");
other["other_scene_secret"] = "other-scene-secret";
const oMat = D.materials.new("OtherMat"); oMat.use_nodes = true; oMat["other_mat_secret"] = "other-mat-secret";
const oMe = D.meshes.new("OtherMesh");
oMe.from_pydata([[-0.5,-0.5,-0.5],[0.5,-0.5,-0.5],[0.5,0.5,-0.5],[-0.5,0.5,-0.5],
  [-0.5,-0.5,0.5],[0.5,-0.5,0.5],[0.5,0.5,0.5],[-0.5,0.5,0.5]], [],
  [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]);
oMe.update();
oMe["other_mesh_secret"] = "other-mesh-secret";
const oCube = D.objects.new("OtherCube", oMe);
other.collection.objects.link(oCube);
oCube["other_obj_secret"] = "other-object-secret";
oCube["bk_id"] = "other-id";
oMe.materials.append(oMat);
const oLightData = D.lights.new("OtherLightData", "AREA");
oLightData["other_light_secret"] = "other-light-secret";
const oLight = D.objects.new("OtherLight", oLightData);
other.collection.objects.link(oLight);
const oCurveData = D.curves.new("OtherCurveData", "CURVE");
oCurveData["other_curve_secret"] = "other-curve-secret";
const oCurve = D.objects.new("OtherCurve", oCurveData);
other.collection.objects.link(oCurve);
return {active: C.scene.name, other: other.name};
' > "$WORK/raw_meta_setup.json"
ba --session raw script.run --code \
  'const c=D.objects.get("Child"); const p=D.objects.get("Parent"); return {childKeys:c.keys().sort(), parentKeys:p.keys().sort(), slotLink:String(c.material_slots[0].link), slotMat:c.material_slots[0].material.name, dataMatKeys:c.data.materials[0].keys().sort(), objMatKeys:c.material_slots[0].material.keys().sort(), scenes:Array.from(D.scenes).map(s=>s.name)};' \
  > "$WORK/raw_meta_state.json"
jq -e '
  .result as $s
  | ($s.childKeys | index("meta.secret") != null) and
    ($s.parentKeys | index("meta.deep.x") != null) and
    ($s.parentKeys | index("tags") != null) and
    $s.slotLink == "OBJECT" and $s.slotMat == "ObjMat" and
    ($s.dataMatKeys | index("data_secret") != null) and
    ($s.objMatKeys | index("obj_secret") != null) and
    ($s.scenes | index("OtherScene") != null)
' "$WORK/raw_meta_state.json" >/dev/null
save_blend raw "$FIX/meta_source.blend"

open_copy export "$FIX/meta_source.blend" "$COPIES/meta_work.blend" meta
run_glb export "{\"action\":\"export\",\"path\":\"$OUT/meta_clean.glb\"}" "$WORK/meta_export.json"
check_hashes meta
jq -e -L "$WORK" '
  include "defs";
  . as $r | allPartInfoShape($r) and idsManaged($r) and ($r.parts | length) == 2 and
  (partByName($r; "Parent") | .id == "raw-parent" and .label == "Raw Parent" and .parent == null) and
  (partByName($r; "Child") | .id == "raw-child" and .label == "Raw Child" and .parent == "raw-parent")
' "$WORK/meta_export.json.result" >/dev/null
python3 - "$OUT/meta_clean.glb" <<'PY'
import json, struct, sys
raw = open(sys.argv[1], "rb").read()
n = struct.unpack_from("<I", raw, 12)[0]
doc = json.loads(raw[20:20 + n])
assert len(doc["scenes"]) == 1 and doc["scenes"][0]["name"] == "Scene", doc["scenes"]
names = {x["name"]: x for x in doc["nodes"]}
assert set(names) == {"Parent", "Child"}, names.keys()
allowed = {"bk_id", "bk_label"}
extras_found = []
def walk(v, where):
    if isinstance(v, dict):
        if "extras" in v:
            extras_found.append((where, v["extras"]))
        for k, x in v.items():
            walk(x, where + "/" + str(k))
    elif isinstance(v, list):
        for i, x in enumerate(v):
            walk(x, where + "/" + str(i))
walk(doc, "")
assert len(extras_found) == 2, extras_found
for where, extras in extras_found:
    assert where.startswith("/nodes/"), where
    assert set(extras) <= allowed, extras
    assert all(isinstance(v, str) and v for v in extras.values()), extras
assert names["Parent"]["extras"] == {"bk_id": "raw-parent", "bk_label": "Raw Parent"}
assert names["Child"]["extras"] == {"bk_id": "raw-child", "bk_label": "Raw Child"}
assert doc["materials"][0]["name"] == "ObjMat", doc["materials"]
assert "DataMat" not in [m.get("name") for m in doc["materials"]], doc["materials"]
for m in doc["materials"] + doc["meshes"] + doc["scenes"]:
    assert "extras" not in m, m
for token in (b"parent-secret", b"child-secret", b"nested-parent-secret", b"nested-child-secret",
              b"deep-secret", b"mesh-secret", b"mesh-secret2", b"data-secret", b"obj-secret",
              b"scene-secret", b"OtherScene", b"OtherCube", b"OtherLight", b"OtherCurve",
              b"other-scene-secret", b"other-object-secret", b"other-mesh-secret",
              b"other-mat-secret", b"other-light-secret", b"other-curve-secret", b"other-id"):
    assert token not in raw, f"leaked metadata token {token!r}"
PY

# Export without an open disposable copy fails before writing.
reset_session nf
run_glb_fail nf "{\"action\":\"export\",\"path\":\"$OUT/no_copy.glb\"}" "$WORK/no_copy.json"
jq -e '.error.message | contains("disposable .blend copy")' "$WORK/no_copy.json" >/dev/null
[ ! -e "$OUT/no_copy.glb" ] || { echo "export without disposable copy wrote a file" >&2; exit 1; }

# Unsupported active-scene object type rejects export and writes nothing.
reset_session build
ba --session build script.run --code '
bpy.ops.mesh.primitive_cube_add({ size: 1 });
const cube = C.active_object; cube.name = "GoodCube"; cube["bk_id"] = "good";
const curve = D.curves.new("BadCurveData", "CURVE");
curve["curve_data_secret"] = "curve-data-secret";
const bad = D.objects.new("BadCurve", curve);
C.scene.collection.objects.link(bad);
bad["bad_secret"] = "curve-secret";
return { type: bad.type };
' > "$WORK/unsupported_setup.json"
save_blend build "$FIX/unsupported_source.blend"
open_copy export "$FIX/unsupported_source.blend" "$COPIES/unsupported_work.blend" unsupported
run_glb_fail export "{\"action\":\"export\",\"path\":\"$OUT/unsupported.glb\"}" "$WORK/unsupported.json"
jq -e '.error.message | contains("supports only static MESH and EMPTY") and contains("CURVE")' "$WORK/unsupported.json" >/dev/null
[ ! -e "$OUT/unsupported.glb" ] || { echo "unsupported export wrote a file" >&2; exit 1; }
check_hashes unsupported

# ---------------------------------------------------------------------------
# 3. Default GLB drops IDs; missing/duplicate IDs; repeated import; labels.
# ---------------------------------------------------------------------------
reset_session build
cat > "$WORK/ids_setup.js" <<'JS'
function cube(name, x) {
  bpy.ops.mesh.primitive_cube_add({ size: 0.4 });
  const ob = C.active_object;
  ob.name = name;
  ob.location = [x, 0, 0];
  return ob;
}
const alpha = cube("Alpha", -2);
alpha["bk_id"] = "dup";
alpha["bk_label"] = "Alpha Label";
const beta = cube("Beta", 0);
beta["bk_id"] = "dup";
const gamma = cube("Gamma", 2);
const delta = cube("Delta", 4);
delta["bk_id"] = "";
const echo = cube("Echo", 6);
echo["bk_id"] = "   ";
const foxtrot = cube("Foxtrot", 8);
foxtrot["bk_id"] = 7;
await ba.asset.export({ path: params.out + "/default.glb" });
await bpy.ops.export_scene.gltf({ filepath: params.out + "/raw_ids.glb", export_format: "GLB", export_extras: true });
return { objects: C.scene.objects.length };
JS
ba --session build script.run --path "$WORK/ids_setup.js" --params "{\"out\":\"$OUT\"}" >/dev/null
save_blend build "$FIX/ids_source.blend"
open_copy export "$FIX/ids_source.blend" "$COPIES/ids_work.blend" ids
run_glb export "{\"action\":\"export\",\"path\":\"$OUT/ids_managed.glb\"}" "$WORK/ids_export.json"
check_hashes ids
jq -e -L "$WORK" '
  include "defs";
  . as $r | allPartInfoShape($r) and idsManaged($r) and ($r.parts | length) == 6 and
  (partByName($r; "Alpha") | .id == "dup" and .label == "Alpha Label") and
  (partByName($r; "Beta") | .id == "dup-2" and .label == "Beta") and
  (partByName($r; "Delta") | .id == "delta" and .label == "Delta") and
  (partByName($r; "Echo") | .id == "echo") and
  (partByName($r; "Foxtrot") | .id == "foxtrot") and
  (partByName($r; "Gamma") | .id == "gamma")
' "$WORK/ids_export.json.result" >/dev/null
python3 - "$OUT/ids_managed.glb" "$OUT/default.glb" "$OUT/raw_ids.glb" <<'PY'
import json, struct, sys
def load(p):
    raw = open(p, "rb").read()
    n = struct.unpack_from("<I", raw, 12)[0]
    return json.loads(raw[20:20 + n])
managed = load(sys.argv[1])
default = load(sys.argv[2])
raw = load(sys.argv[3])
extras = {n["name"]: n.get("extras", {}) for n in managed["nodes"]}
assert extras == {
    "Alpha": {"bk_id": "dup", "bk_label": "Alpha Label"},
    "Beta": {"bk_id": "dup-2"},
    "Delta": {"bk_id": "delta"},
    "Echo": {"bk_id": "echo"},
    "Foxtrot": {"bk_id": "foxtrot"},
    "Gamma": {"bk_id": "gamma"},
}, extras
assert all("extras" not in n for n in default["nodes"]), default["nodes"]
assert all("bk_id" not in n.get("extras", {}) for n in default["nodes"]), default["nodes"]
raw_extras = {n["name"]: n.get("extras", {}) for n in raw["nodes"]}
assert raw_extras["Alpha"].get("bk_id") == "dup" and raw_extras["Beta"].get("bk_id") == "dup", raw_extras
assert "bk_id" not in raw_extras["Gamma"], raw_extras
assert raw_extras["Delta"].get("bk_id") == "" and raw_extras["Echo"].get("bk_id") == "   ", raw_extras
assert raw_extras["Foxtrot"].get("bk_id") == 7, raw_extras
PY

reset_session ids2
ba --session ids2 script.run --code '
bpy.ops.mesh.primitive_cube_add({ size: 0.4 });
const o = C.active_object; o.name = "Existing"; o.location = [5, 0, 0];
o["bk_id"] = "dup"; o["bk_label"] = "Existing Label"; o["secret"] = "keep-existing";
return true;
' >/dev/null
run_glb ids2 "{\"action\":\"import\",\"path\":\"$OUT/raw_ids.glb\"}" "$WORK/ids_import1.json"
jq -e -L "$WORK" '
  include "defs";
  . as $r | allPartInfoShape($r) and idsManaged($r) and ($r.parts | length) == 6 and
  (partByName($r; "Alpha") | .id == "dup-2" and .label == "Alpha Label") and
  (partByName($r; "Beta") | .id == "dup-3" and .label == "Beta") and
  (partByName($r; "Delta") | .id == "delta") and
  (partByName($r; "Echo") | .id == "echo") and
  (partByName($r; "Foxtrot") | .id == "foxtrot") and
  (partByName($r; "Gamma") | .id == "gamma")
' "$WORK/ids_import1.json.result" >/dev/null
run_inspect ids2 "$WORK/ids_inspect1.json"
jq -e '.duplicate_ids == [] and ([.parts[].id] | unique | length) == 7 and all(.parts[]; (.id | type) == "string" and (.id | length) > 0)' "$WORK/ids_inspect1.json.result" >/dev/null

run_glb ids2 "{\"action\":\"import\",\"path\":\"$OUT/raw_ids.glb\",\"labels\":{\"Alpha\":\"Alpha Two\",\"Gamma\":\"Gamma Two\"}}" "$WORK/ids_import2.json"
jq -e -L "$WORK" '
  include "defs";
  . as $r | allPartInfoShape($r) and idsManaged($r) and ($r.parts | length) == 6 and
  (partByName($r; "Alpha.001") | .id == "dup-4" and .label == "Alpha Two") and
  (partByName($r; "Beta.001") | .id == "dup-5" and .label == "Beta.001") and
  (partByName($r; "Delta.001") | .id == "delta-001") and
  (partByName($r; "Echo.001") | .id == "echo-001") and
  (partByName($r; "Foxtrot.001") | .id == "foxtrot-001") and
  (partByName($r; "Gamma.001") | .id == "gamma-001" and .label == "Gamma Two")
' "$WORK/ids_import2.json.result" >/dev/null
run_inspect ids2 "$WORK/ids_inspect2.json"
jq -e -L "$WORK" -n \
  --slurpfile b "$WORK/ids_inspect1.json.result" \
  --slurpfile a "$WORK/ids_inspect2.json.result" '
  include "defs";
  ($b[0]) as $before | ($a[0]) as $after
  | $after.duplicate_ids == [] and ($after.parts | length) == 13 and
    all($before.parts[]; . as $p |
      ([$after.parts[] | select(.name == $p.name)] as $m |
        ($m | length) == 1 and $m[0] == $p)) and
    (partByName($after; "Existing") | .id == "dup" and .label == "Existing Label") and
    (partByName($after; "Alpha") | .label == "Alpha Label") and
    (partByName($after; "Gamma") | .label == "Gamma") and
    all($after.parts[]; (.id | type) == "string" and (.id | length) > 0)
' >/dev/null

reset_session default
run_glb default "{\"action\":\"import\",\"path\":\"$OUT/default.glb\"}" "$WORK/default_import.json"
jq -e -L "$WORK" '
  include "defs";
  . as $r | allPartInfoShape($r) and idsManaged($r) and ($r.parts | length) == 6 and
  (partByName($r; "Alpha") | .id == "alpha" and .label == "Alpha") and
  (partByName($r; "Beta") | .id == "beta") and
  (partByName($r; "Delta") | .id == "delta") and
  (partByName($r; "Echo") | .id == "echo") and
  (partByName($r; "Foxtrot") | .id == "foxtrot") and
  (partByName($r; "Gamma") | .id == "gamma")
' "$WORK/default_import.json.result" >/dev/null

run_glb default "{\"action\":\"label\",\"labels\":{\"alpha\":\"Alpha Renamed\",\"Gamma\":\"Gamma Renamed\"}}" "$WORK/label_basic.json"
jq -e -L "$WORK" '
  include "defs";
  . as $r | $r.action == "label" and allPartInfoShape($r) and
  ($r.parts | length) == 2 and
  (partByName($r; "Alpha") | .id == "alpha" and .label == "Alpha Renamed") and
  (partByName($r; "Gamma") | .label == "Gamma Renamed")
' "$WORK/label_basic.json.result" >/dev/null
run_inspect default "$WORK/label_inspect_before.json"
run_glb_fail default "{\"action\":\"label\",\"labels\":{\"missing-part\":\"Nope\"}}" "$WORK/label_bad.json"
jq -e '.error.message | contains("unmatched label target")' "$WORK/label_bad.json" >/dev/null
run_inspect default "$WORK/label_inspect_after.json"
jq -e -L "$WORK" '
  include "defs";
  ($b[0]) as $before | ($a[0]) as $after
  | (partByName($before; "Alpha") | .label == "Alpha Renamed") and
    (partByName($before; "Gamma") | .label == "Gamma Renamed") and
    $before == $after
' -n \
  --slurpfile b "$WORK/label_inspect_before.json.result" \
  --slurpfile a "$WORK/label_inspect_after.json.result" >/dev/null

echo "glb contract assertions passed"
