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
OUT="$WORK/out"
mkdir -p "$RT" "$OUT"

cleanup() {
  for session in chair fresh metric reopen ids ids2 default raw raw2; do
    "$BA" --runtime-dir "$RT" --session "$session" session.shutdown >/dev/null 2>&1 || true
  done
  rm -rf "$WORK"
}
trap cleanup EXIT

reset_session() {
  "$BA" --runtime-dir "$RT" --session "$1" session.reset --width 320 --height 240 >/dev/null
}

run_glb() {
  local session="$1" params="$2" out="$3"
  if ! "$BA" --runtime-dir "$RT" --session "$session" script.run --path "$GLB" --params "$params" > "$out" 2> "$out.err"; then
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

run_inspect() {
  local session="$1" out="$2"
  if ! "$BA" --runtime-dir "$RT" --session "$session" script.run --path "$INSPECT" > "$out" 2> "$out.err"; then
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

run_snapshot() {
  local session="$1" out="$2"
  if ! "$BA" --runtime-dir "$RT" --session "$session" script.run --path "$WORK/snapshot.js" > "$out" 2> "$out.err"; then
    echo "snapshot failed in session $session" >&2
    cat "$out" >&2 || true
    exit 1
  fi
  jq -S '.result' "$out" > "$out.result"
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
def inspectPivot: if .matrix == null then null else [.matrix[3], .matrix[7], .matrix[11]] end;
JQ

cat > "$WORK/snapshot.js" <<'JS'
function propPairs(id) {
  const keys = id.keys().slice().sort();
  const out = [];
  for (let i = 0; i < keys.length; i++) {
    const key = keys[i];
    out.push([key, String(id[key])]);
  }
  return out;
}
const objects = [];
for (const ob of C.scene.objects) {
  let data = null;
  if (ob.data) {
    const mats = [];
    if (ob.data.materials) {
      for (let i = 0; i < ob.data.materials.length; i++) {
        const mat = ob.data.materials[i];
        if (mat) mats.push({ name: mat.name, props: propPairs(mat) });
      }
    }
    data = { name: ob.data.name, type: ob.data.type, props: propPairs(ob.data), materials: mats };
  }
  objects.push({
    name: ob.name,
    type: ob.type,
    parent: ob.parent ? ob.parent.name : null,
    location: [ob.location[0], ob.location[1], ob.location[2]],
    rotation: [ob.rotation_euler[0], ob.rotation_euler[1], ob.rotation_euler[2]],
    scale: [ob.scale[0], ob.scale[1], ob.scale[2]],
    props: propPairs(ob),
    data: data,
  });
}
objects.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
const scenes = [];
for (const sc of D.scenes) scenes.push({ name: sc.name, props: propPairs(sc) });
scenes.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
return {
  activeScene: C.scene.name,
  scenes: scenes,
  counts: {
    objects: D.objects.length,
    meshes: D.meshes.length,
    materials: D.materials.length,
    scenes: D.scenes.length,
  },
  objects: objects,
};
JS

# ---------------------------------------------------------------------------
# 1. Export chair scene with METRIC 0.01, root scale 100 and transformed parent.
# ---------------------------------------------------------------------------
reset_session chair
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
seat["deep.nested.secret"] = "deep-secret";
seat.data["mesh_secret"] = "mesh-secret";
seat.data["mesh.nested"] = "mesh-nested-secret";

const mat = D.materials.new("SeatMat");
mat.use_nodes = true;
mat["mat_secret"] = "mat-secret";
mat["mat.nested"] = "mat-nested-secret";
seat.data.materials.append(mat);
C.scene["scene_secret"] = "scene-secret";
return { objects: C.scene.objects.length };
JS
"$BA" --runtime-dir "$RT" --session chair script.run --path "$WORK/chair_setup.js" > "$WORK/chair_setup.out"
run_snapshot chair "$WORK/chair_before.json"
run_inspect chair "$WORK/chair_inspect_before.json"

run_glb chair "{\"action\":\"export\",\"path\":\"$OUT/chair.glb\"}" "$WORK/chair_export.json"
run_snapshot chair "$WORK/chair_after.json"
if ! cmp -s "$WORK/chair_before.json.result" "$WORK/chair_after.json.result"; then
  echo "chair scene changed during export" >&2
  diff -u "$WORK/chair_before.json.result" "$WORK/chair_after.json.result" >&2 || true
  exit 1
fi

cat > "$WORK/assert_chair_export.jq" <<'JQ'
include "defs";
. as $r
| ($r.action == "export") and
  near($r.scale; 0.01; 1e-6) and
  ($r.parts | length) == 3 and
  idsManaged($r) and
  (partByName($r; "Stage") as $p |
    $p.id == "stage" and $p.label == "Stage Label" and $p.parent == null and
    $p.type == "EMPTY" and $p.bounds == null and vnear($p.pivot; [0.1, 0.2, 0]; 1e-5)) and
  (partByName($r; "ChairRoot") as $p |
    $p.id == "chair-root" and $p.label == "Chair Root" and $p.parent == "stage" and
    $p.type == "EMPTY" and $p.bounds == null and vnear($p.pivot; [0.1, 0.21, 0]; 1e-5)) and
  (partByName($r; "Seat") as $p |
    $p.id == "seat" and $p.label == "Chair Seat" and $p.parent == "chair-root" and
    $p.type == "MESH" and vnear($p.pivot; [-0.9, 0.21, 0.5]; 1e-5) and
    $p.bounds != null and
    vnear($p.bounds.min; [-1.0, 0.01, 0.45]; 1e-5) and
    vnear($p.bounds.max; [-0.8, 0.41, 0.55]; 1e-5) and
    near($p.bounds.max[1] - $p.bounds.min[1]; 0.4; 1e-5)) and
  ($r.bounds != null and
    vnear($r.bounds.min; [-1.0, 0.01, 0.45]; 1e-5) and
    vnear($r.bounds.max; [-0.8, 0.41, 0.55]; 1e-5))
JQ
jq -e -L "$WORK" -f "$WORK/assert_chair_export.jq" "$WORK/chair_export.json.result" >/dev/null

cat > "$WORK/assert_match_inspect.jq" <<'JQ'
include "defs";
($e[0]) as $exp | ($i[0]) as $ins
| ($ins | partMap(.)) as $im
| (($exp.parts | map(.id) | sort) == ($ins.parts | map(.id) | sort)) and
  all($exp.parts[]; . as $p |
    $im[$p.id] as $q |
    $q != null and
    $p.name == $q.name and
    $p.label == $q.label and
    $p.parent == $q.parent and
    $p.type == $q.type and
    (($p.bounds == null and $q.bounds == null) or
      ($p.bounds != null and $q.bounds != null and
        vnear($p.bounds.min; $q.bounds.min; 1e-5) and
        vnear($p.bounds.max; $q.bounds.max; 1e-5))) and
    (($p.pivot == null and ($q | inspectPivot) == null) or
      vnear($p.pivot; ($q | inspectPivot); 1e-5)))
JQ
jq -e -L "$WORK" -n \
  --slurpfile e "$WORK/chair_export.json.result" \
  --slurpfile i "$WORK/chair_inspect_before.json.result" \
  -f "$WORK/assert_match_inspect.jq" >/dev/null

python3 - "$OUT/chair.glb" <<'PY'
import json, struct, sys
path = sys.argv[1]
raw = open(path, "rb").read()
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
def walk(value, where):
    if isinstance(value, dict):
        if "extras" in value:
            seen_extras.append((where, value["extras"]))
        for k, v in value.items():
            walk(v, where + "/" + str(k))
    elif isinstance(value, list):
        for i, v in enumerate(value):
            walk(v, where + "/" + str(i))
walk(doc, "")
assert len(seen_extras) == 3, f"expected 3 extras objects, got {len(seen_extras)}"
for where, extras in seen_extras:
    assert where.startswith("/nodes/"), f"extras outside a node at {where}"
    assert isinstance(extras, dict) and extras and set(extras) <= allowed, f"unexpected extras {where}: {extras}"
    for k, v in extras.items():
        assert isinstance(v, str) and v, f"non-string extras value {where}/{k}"
nodes = {n["name"]: n for n in doc["nodes"]}
assert set(nodes) == {"Stage", "ChairRoot", "Seat"}, nodes.keys()
assert doc["scenes"][0]["name"] == "Scene", doc["scenes"]
assert doc["materials"][0]["name"] == "SeatMat", doc["materials"]
assert doc["meshes"][0]["name"] == "SeatMesh", doc["meshes"]
assert nodes["Stage"]["extras"] == {"bk_id": "stage", "bk_label": "Stage Label"}
assert nodes["ChairRoot"]["extras"] == {"bk_id": "chair-root", "bk_label": "Chair Root"}
assert nodes["Seat"]["extras"] == {"bk_id": "seat", "bk_label": "Chair Seat"}
def near(a, b, tol=1e-5):
    return abs(a - b) <= tol
stage_scale = nodes["Stage"].get("scale", [1, 1, 1])
chair_scale = nodes["ChairRoot"].get("scale", [1, 1, 1])
assert all(near(v, 0.01) for v in stage_scale), stage_scale
assert all(near(v, 100.0) for v in chair_scale), chair_scale
assert "scale" not in nodes["Seat"], "seat scale should stay identity"
stage = doc["nodes"].index(nodes["Stage"])
chair = doc["nodes"].index(nodes["ChairRoot"])
seat = doc["nodes"].index(nodes["Seat"])
assert doc["scenes"][0]["nodes"] == [stage], doc["scenes"]
assert nodes["Stage"].get("children") == [chair], nodes["Stage"]
assert nodes["ChairRoot"].get("children") == [seat], nodes["ChairRoot"]
for token in (b"secret", b"nested", b"scene_secret", b"mesh_secret", b"mat_secret"):
    assert token not in raw, f"leaked metadata token {token!r}"
print("chair glb ok")
PY

# Fresh scale 1 import: 40 cm must not become 40 m, hierarchy/pivot/bounds match.
reset_session fresh
run_glb fresh "{\"action\":\"import\",\"path\":\"$OUT/chair.glb\",\"labels\":{\"Seat\":\"Manual Seat\",\"Stage\":\"Manual Stage\"}}" "$WORK/chair_import.json"
run_inspect fresh "$WORK/chair_inspect.json"

cat > "$WORK/assert_chair_import.jq" <<'JQ'
include "defs";
($r[0]) as $ri | ($ins[0]) as $ii
| ($ii | partMap(.)) as $im
| ($ri.action == "import") and near($ri.scale; 1; 1e-9) and
  ($ri.parts | length) == 3 and idsManaged($ri) and
  (partByName($ri; "Stage") as $p |
    $p.id == "stage" and $p.label == "Manual Stage" and $p.parent == null and
    $p.type == "EMPTY" and $p.bounds == null and vnear($p.pivot; [0.1, 0.2, 0]; 1e-5)) and
  (partByName($ri; "ChairRoot") as $p |
    $p.id == "chair-root" and $p.label == "Chair Root" and $p.parent == "stage" and
    $p.type == "EMPTY" and $p.bounds == null and vnear($p.pivot; [0.1, 0.21, 0]; 1e-5)) and
  (partByName($ri; "Seat") as $p |
    $p.id == "seat" and $p.label == "Manual Seat" and $p.parent == "chair-root" and
    $p.type == "MESH" and vnear($p.pivot; [-0.9, 0.21, 0.5]; 1e-5) and
    $p.bounds != null and
    vnear($p.bounds.min; [-1.0, 0.01, 0.45]; 1e-5) and
    vnear($p.bounds.max; [-0.8, 0.41, 0.55]; 1e-5) and
    near($p.bounds.max[1] - $p.bounds.min[1]; 0.4; 1e-5)) and
  ($ii.scale == 1 and $ii.duplicate_ids == [] and ($ii.parts | length) == 3) and
  all($ri.parts[]; . as $p | $im[$p.id] as $q |
    $q != null and $p.name == $q.name and $p.parent == $q.parent and
    $p.type == $q.type and
    (($p.bounds == null and $q.bounds == null) or
      ($p.bounds != null and $q.bounds != null and
        vnear($p.bounds.min; $q.bounds.min; 1e-5) and
        vnear($p.bounds.max; $q.bounds.max; 1e-5))) and
    vnear($p.pivot; ($q | inspectPivot); 1e-5))
JQ
jq -e -L "$WORK" -n \
  --slurpfile r "$WORK/chair_import.json.result" \
  --slurpfile ins "$WORK/chair_inspect.json.result" \
  -f "$WORK/assert_chair_import.jq" >/dev/null

# Manual label action by id and name, then export/reimport labels.
run_glb fresh "{\"action\":\"label\",\"labels\":{\"seat\":\"Labeled Seat\",\"ChairRoot\":\"Labeled Root\"}}" "$WORK/chair_label.json"
jq -e -L "$WORK" '
  include "defs";
  . as $r | $r.action == "label" and ($r.parts | length) == 2 and
  (partById($r; "seat") | .label == "Labeled Seat") and
  (partById($r; "chair-root") | .label == "Labeled Root")
' "$WORK/chair_label.json.result" >/dev/null
run_snapshot fresh "$WORK/fresh_before_reexport.json"
run_glb fresh "{\"action\":\"export\",\"path\":\"$OUT/chair_labeled.glb\"}" "$WORK/chair_reexport.json"
run_snapshot fresh "$WORK/fresh_after_reexport.json"
if ! cmp -s "$WORK/fresh_before_reexport.json.result" "$WORK/fresh_after_reexport.json.result"; then
  echo "labeled chair scene changed during export" >&2
  exit 1
fi
python3 - "$OUT/chair_labeled.glb" <<'PY'
import json, struct, sys
raw = open(sys.argv[1], "rb").read()
n = struct.unpack_from("<I", raw, 12)[0]
doc = json.loads(raw[20:20 + n])
nodes = {x["name"]: x for x in doc["nodes"]}
assert nodes["Seat"]["extras"] == {"bk_id": "seat", "bk_label": "Labeled Seat"}
assert nodes["Stage"]["extras"] == {"bk_id": "stage", "bk_label": "Manual Stage"}
assert nodes["ChairRoot"]["extras"] == {"bk_id": "chair-root", "bk_label": "Labeled Root"}
PY
reset_session reopen
run_glb reopen "{\"action\":\"import\",\"path\":\"$OUT/chair_labeled.glb\"}" "$WORK/reopen_import.json"
jq -e -L "$WORK" '
  include "defs";
  . as $r | near($r.scale; 1; 1e-9) and idsManaged($r) and
  ($r.parts | length) == 3 and
  (partById($r; "seat") | .label == "Labeled Seat" and .parent == "chair-root" and
    near(.bounds.max[1] - .bounds.min[1]; 0.4; 1e-5)) and
  (partById($r; "stage") | .label == "Manual Stage") and
  (partById($r; "chair-root") | .label == "Labeled Root")
' "$WORK/reopen_import.json.result" >/dev/null

# Import the same labeled GLB twice more; existing parts remain untouched.
run_inspect reopen "$WORK/reopen_inspect_before.json"
run_glb reopen "{\"action\":\"import\",\"path\":\"$OUT/chair_labeled.glb\",\"labels\":{\"Seat\":\"Seat Copy\"}}" "$WORK/reopen_import2.json"
run_inspect reopen "$WORK/reopen_inspect_after.json"
jq -e -L "$WORK" '
  include "defs";
  ($b[0]) as $before | ($a[0]) as $after
  | ($after.duplicate_ids == []) and
    all($before.parts[]; . as $p |
      ([$after.parts[] | select(.name == $p.name)] as $m |
        ($m | length) == 1 and ($m[0] == $p))) and
    (($after.parts | length) == ($before.parts | length) + 3) and
    all($after.parts[]; (.id | type) == "string" and (.id | length) > 0)
' -n \
  --slurpfile b "$WORK/reopen_inspect_before.json.result" \
  --slurpfile a "$WORK/reopen_inspect_after.json.result" >/dev/null
jq -e -L "$WORK" '
  include "defs";
  . as $r | ($r.parts | length) == 3 and idsManaged($r) and
  (partByName($r; "Seat.001") | .label == "Seat Copy" and .parent == "chair-root-2") and
  (partByName($r; "ChairRoot.001") | .id == "chair-root-2" and .label == "Labeled Root")
' "$WORK/reopen_import2.json.result" >/dev/null

# METRIC 0.01 import must invert the scale once and keep physical metres.
reset_session metric
"$BA" --runtime-dir "$RT" --session metric script.run --code \
  'C.scene.unit_settings.system = "METRIC"; C.scene.unit_settings.scale_length = 0.01; return true;' >/dev/null
run_glb metric "{\"action\":\"import\",\"path\":\"$OUT/chair.glb\"}" "$WORK/chair_metric.json"
run_inspect metric "$WORK/chair_metric_inspect.json"
jq -e -L "$WORK" -n \
  --slurpfile r "$WORK/chair_metric.json.result" \
  --slurpfile ins "$WORK/chair_metric_inspect.json.result" -f /dev/stdin >/dev/null <<'JQ'
include "defs";
($r[0]) as $ri | ($ins[0]) as $ii
| ($ii | partMap(.)) as $im
| near($ri.scale; 0.01; 1e-6) and idsManaged($ri) and
  ($ri.parts | length) == 3 and $ii.duplicate_ids == [] and
  all($ri.parts[]; . as $p | $im[$p.id] as $q |
    $q != null and $p.name == $q.name and $p.label == $q.label and $p.parent == $q.parent and
    (($p.bounds == null and $q.bounds == null) or
      ($p.bounds != null and $q.bounds != null and
        vnear($p.bounds.min; $q.bounds.min; 1e-5) and
        vnear($p.bounds.max; $q.bounds.max; 1e-5))) and
    vnear($p.pivot; ($q | inspectPivot); 1e-5))
JQ
"$BA" --runtime-dir "$RT" --session metric script.run --code \
  'const stage=D.objects.get("Stage"); const root=D.objects.get("ChairRoot"); const seat=D.objects.get("Seat"); const mw=seat.matrix_world; return {stageScale:[stage.scale[0],stage.scale[1],stage.scale[2]], rootScale:[root.scale[0],root.scale[1],root.scale[2]], seatLoc:[seat.location[0],seat.location[1],seat.location[2]], seatWorld:[mw[0][3],mw[1][3],mw[2][3]]};' \
  > "$WORK/metric_state.json"
jq -e -L "$WORK" '
  include "defs";
  .result as $s
  | vnear($s.stageScale; [1,1,1]; 1e-4) and
    vnear($s.rootScale; [100,100,100]; 1e-3) and
    vnear($s.seatLoc; [0,1,0.5]; 1e-5) and
    vnear($s.seatWorld; [-90,21,50]; 1e-3)
' "$WORK/metric_state.json" >/dev/null

# ---------------------------------------------------------------------------
# 2. Nested extras and metadata sanitization from an external GLB.
# ---------------------------------------------------------------------------
reset_session raw
cat > "$WORK/raw_setup.js" <<'JS'
const parent = D.objects.new("Parent", null);
C.scene.collection.objects.link(parent);
parent.location = [0, 0, 0];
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
child["meta.secret"] = "flat-secret";
child.data["mesh_secret"] = "mesh-secret";

const mat = D.materials.new("RawMat");
mat.use_nodes = true;
mat["mat_secret"] = "mat-secret";
child.data.materials.append(mat);
C.scene["scene_secret"] = "scene-secret";
return { objects: C.scene.objects.length };
JS
"$BA" --runtime-dir "$RT" --session raw script.run --path "$WORK/raw_setup.js" >/dev/null
"$BA" --runtime-dir "$RT" --session raw script.run --code \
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

reset_session raw2
run_glb raw2 "{\"action\":\"import\",\"path\":\"$OUT/raw_nested.glb\"}" "$WORK/raw_import.json"
jq -e -L "$WORK" '
  include "defs";
  . as $r | near($r.scale; 1; 1e-9) and idsManaged($r) and ($r.parts | length) == 2 and
  (partByName($r; "Parent") | .id == "raw-parent" and .label == "Raw Parent" and .parent == null and .bounds == null) and
  (partByName($r; "Child") | .id == "raw-child" and .label == "Raw Child" and .parent == "raw-parent" and
    .bounds != null and near(.bounds.max[0] - .bounds.min[0]; 1; 1e-5))
' "$WORK/raw_import.json.result" >/dev/null
"$BA" --runtime-dir "$RT" --session raw2 script.run --code \
  'const child=D.objects.get("Child"); const parent=D.objects.get("Parent"); return {childKeys: child.keys().sort(), parentKeys: parent.keys().sort(), nested: child["meta.secret"]};' \
  > "$WORK/raw_props.json"
jq -e '.result.childKeys | index("meta.secret") != null and index("truth") != null and index("count") != null' "$WORK/raw_props.json" >/dev/null
jq -e '.result.parentKeys | index("meta.secret") != null and index("meta.deep.x") != null and index("tags") != null' "$WORK/raw_props.json" >/dev/null

run_snapshot raw2 "$WORK/raw_before_export.json"
run_glb raw2 "{\"action\":\"export\",\"path\":\"$OUT/raw_clean.glb\"}" "$WORK/raw_export.json"
run_snapshot raw2 "$WORK/raw_after_export.json"
if ! cmp -s "$WORK/raw_before_export.json.result" "$WORK/raw_after_export.json.result"; then
  echo "raw imported scene changed during export" >&2
  diff -u "$WORK/raw_before_export.json.result" "$WORK/raw_after_export.json.result" >&2 || true
  exit 1
fi
python3 - "$OUT/raw_clean.glb" <<'PY'
import json, struct, sys
raw = open(sys.argv[1], "rb").read()
n = struct.unpack_from("<I", raw, 12)[0]
doc = json.loads(raw[20:20 + n])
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
for token in (b"secret", b"nested", b"mesh_secret", b"mat_secret", b"scene_secret", b"truth"):
    assert token not in raw, f"leaked metadata token {token!r}"
nodes_by_name = {n["name"]: n for n in doc["nodes"]}
assert nodes_by_name["Parent"]["extras"] == {"bk_id": "raw-parent", "bk_label": "Raw Parent"}, nodes_by_name["Parent"]
assert nodes_by_name["Child"]["extras"] == {"bk_id": "raw-child", "bk_label": "Raw Child"}, nodes_by_name["Child"]
PY

# ---------------------------------------------------------------------------
# 3. Default GLB drops IDs; missing/duplicate/empty/numeric IDs are managed.
# ---------------------------------------------------------------------------
reset_session ids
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
return { objects: C.scene.objects.length };
JS
"$BA" --runtime-dir "$RT" --session ids script.run --path "$WORK/ids_setup.js" >/dev/null
run_snapshot ids "$WORK/ids_before.json"
run_glb ids "{\"action\":\"export\",\"path\":\"$OUT/ids_managed.glb\"}" "$WORK/ids_export.json"
run_snapshot ids "$WORK/ids_after.json"
if ! cmp -s "$WORK/ids_before.json.result" "$WORK/ids_after.json.result"; then
  echo "ids scene changed during export" >&2
  diff -u "$WORK/ids_before.json.result" "$WORK/ids_after.json.result" >&2 || true
  exit 1
fi
jq -e -L "$WORK" '
  include "defs";
  . as $r | idsManaged($r) and ($r.parts | length) == 6 and
  (partByName($r; "Alpha") | .id == "dup" and .label == "Alpha Label") and
  (partByName($r; "Beta") | .id == "dup-2" and .label == "Beta") and
  (partByName($r; "Delta") | .id == "delta") and
  (partByName($r; "Echo") | .id == "echo") and
  (partByName($r; "Foxtrot") | .id == "foxtrot") and
  (partByName($r; "Gamma") | .id == "gamma")
' "$WORK/ids_export.json.result" >/dev/null

"$BA" --runtime-dir "$RT" --session ids script.run --code \
  'await ba.asset.export({ path: params.out + "/default.glb" }); await bpy.ops.export_scene.gltf({ filepath: params.out + "/raw_ids.glb", export_format: "GLB", export_extras: true }); return true;' \
  --params "{\"out\":\"$OUT\"}" >/dev/null
python3 - "$OUT/default.glb" "$OUT/raw_ids.glb" <<'PY'
import json, struct, sys
def load(p):
    raw = open(p, "rb").read()
    n = struct.unpack_from("<I", raw, 12)[0]
    return json.loads(raw[20:20 + n])
default = load(sys.argv[1])
raw = load(sys.argv[2])
assert all("extras" not in n for n in default["nodes"]), default["nodes"]
assert all("bk_id" not in n.get("extras", {}) for n in default["nodes"]), default["nodes"]
extras = {n["name"]: n.get("extras", {}) for n in raw["nodes"]}
assert extras["Alpha"].get("bk_id") == "dup" and extras["Beta"].get("bk_id") == "dup", extras
assert "bk_id" not in extras["Gamma"], extras
assert extras["Delta"].get("bk_id") == "" and extras["Echo"].get("bk_id") == "   ", extras
assert extras["Foxtrot"].get("bk_id") == 7, extras
PY

reset_session ids2
run_glb ids2 "{\"action\":\"import\",\"path\":\"$OUT/raw_ids.glb\"}" "$WORK/ids_import1.json"
jq -e -L "$WORK" '
  include "defs";
  . as $r | idsManaged($r) and ($r.parts | length) == 6 and
  (partByName($r; "Alpha") | .id == "dup" and .label == "Alpha Label") and
  (partByName($r; "Beta") | .id == "dup-2" and .label == "Beta") and
  (partByName($r; "Delta") | .id == "delta" and .label == "Delta") and
  (partByName($r; "Echo") | .id == "echo") and
  (partByName($r; "Foxtrot") | .id == "foxtrot") and
  (partByName($r; "Gamma") | .id == "gamma")
' "$WORK/ids_import1.json.result" >/dev/null
run_inspect ids2 "$WORK/ids_inspect1.json"
jq -e '.duplicate_ids == [] and ([.parts[].id] | unique | length) == 6 and all(.parts[]; (.id | type) == "string" and (.id | length) > 0)' "$WORK/ids_inspect1.json.result" >/dev/null

run_glb ids2 "{\"action\":\"import\",\"path\":\"$OUT/raw_ids.glb\",\"labels\":{\"Alpha\":\"Alpha Two\",\"Gamma\":\"Gamma Two\"}}" "$WORK/ids_import2.json"
jq -e -L "$WORK" '
  include "defs";
  . as $r | idsManaged($r) and ($r.parts | length) == 6 and
  (partByName($r; "Alpha.001") | .id == "dup-3" and .label == "Alpha Two") and
  (partByName($r; "Beta.001") | .id == "dup-4" and .label == "Beta.001") and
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
  | $after.duplicate_ids == [] and ($after.parts | length) == 12 and
    all($before.parts[]; . as $p |
      ([$after.parts[] | select(.name == $p.name)] as $m |
        ($m | length) == 1 and ($m[0] == $p))) and
    (partByName($after; "Alpha") | .label == "Alpha Label") and
    (partByName($after; "Gamma") | .label == "Gamma") and
    all($after.parts[]; (.id | type) == "string" and (.id | length) > 0)
' >/dev/null

reset_session ids2
run_glb ids2 "{\"action\":\"import\",\"path\":\"$OUT/default.glb\"}" "$WORK/default_import.json"
jq -e -L "$WORK" '
  include "defs";
  . as $r | idsManaged($r) and ($r.parts | length) == 6 and
  (partByName($r; "Alpha") | .id == "alpha" and .label == "Alpha") and
  (partByName($r; "Beta") | .id == "beta") and
  (partByName($r; "Delta") | .id == "delta") and
  (partByName($r; "Echo") | .id == "echo") and
  (partByName($r; "Foxtrot") | .id == "foxtrot") and
  (partByName($r; "Gamma") | .id == "gamma")
' "$WORK/default_import.json.result" >/dev/null

run_glb ids2 "{\"action\":\"label\",\"labels\":{\"alpha\":\"Alpha Renamed\",\"Gamma\":\"Gamma Renamed\"}}" "$WORK/label_basic.json"
jq -e -L "$WORK" '
  include "defs";
  . as $r | $r.action == "label" and ($r.parts | length) == 2 and
  (partByName($r; "Alpha") | .id == "alpha" and .label == "Alpha Renamed") and
  (partByName($r; "Gamma") | .label == "Gamma Renamed")
' "$WORK/label_basic.json.result" >/dev/null
run_snapshot ids2 "$WORK/label_before_bad.json"
if "$BA" --runtime-dir "$RT" --session ids2 script.run --path "$GLB" \
  --params '{"action":"label","labels":{"missing-part":"Nope"}}' > "$WORK/label_bad.json" 2>&1; then
  echo "label action accepted an unmatched target" >&2
  exit 1
fi
jq -e '.ok == false and (.error.message | contains("unmatched label target"))' "$WORK/label_bad.json" >/dev/null
run_snapshot ids2 "$WORK/label_after_bad.json"
if ! cmp -s "$WORK/label_before_bad.json.result" "$WORK/label_after_bad.json.result"; then
  echo "failed label action changed the scene" >&2
  exit 1
fi

echo "glb contract assertions passed"
