#!/usr/bin/env bash
# Material PBR, presets, procedural effects, slot/face scope, copy-on-write and
# CPU render regression tests against Baku 0.7.5.
#
# Uses BK_BA when set, otherwise `ba` on PATH. See docs/runtime.md for the
# pinned runtime install. Covers the dual-slot textured sample shared by two
# objects and shared mesh/material copy-on-write, CPU render diff isolation,
# save/reopen, all eight presets, procedural patterns and effects, packed
# channels/alpha/colour spaces/+Y normals, structured pre-write failures with
# no residue, metric face regions, assign/update face scopes, preflight/commit
# helpers and post-write throw/rollback semantics.
#
# Environment:
#   BK_BA          path to the ba 0.7.5 executable
#   MATERIAL_KEEP  set to 1 to keep the temporary output directory

set -euo pipefail

ROOT=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
MATERIAL="$ROOT/scripts/material.js"
log() { printf '== %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

[[ -f "$MATERIAL" ]] || fail "missing $MATERIAL"
if [[ -n "${BK_BA:-}" ]]; then
  BA="$BK_BA"
elif command -v ba >/dev/null 2>&1; then
  BA=$(command -v ba)
else
  fail "Baku 0.7.5 not found: set BK_BA or put ba on PATH (see docs/runtime.md)"
fi
[[ -x "$BA" ]] || fail "Baku executable is not runnable: $BA"
VERSION=$("$BA" --version 2>&1 || true)
[[ "$VERSION" == *"0.7.5"* ]] || fail "Baku 0.7.5 required (see docs/runtime.md); got: $VERSION"
command -v python3 >/dev/null 2>&1 || fail "python3 is required"
command -v jq >/dev/null 2>&1 || fail "jq is required"
MAGICK="${MAGICK:-$(command -v magick || command -v convert || true)}"
[[ -n "$MAGICK" ]] || fail "ImageMagick (magick or convert) is required for render checks"

WORK=$(mktemp -d "${TMPDIR:-/tmp}/bkmat.XXXXXX")
RT="$WORK/r"
TEX="$WORK/tex"
mkdir -p "$RT" "$TEX"
export BAKU_GPU=0 MAGICK

S_MAIN="bkmat-main-$$"
S_REOPEN="bkmat-reopen-$$"
S_RELOC1="bkmat-reloc1-$$"
S_RELOC1R="bkmat-reloc1r-$$"
S_RELOC2="bkmat-reloc2-$$"
S_RELOC2R="bkmat-reloc2r-$$"
S_MANUAL="bkmat-manual-$$"
S_MANUALR="bkmat-manualr-$$"
S_CONFLICT="bkmat-conflict-$$"
S_WOOD="bkmat-wood-$$"
S_WOODU="bkmat-woodu-$$"
S_WOODR="bkmat-woodr-$$"
S_WOODP="bkmat-woodp-$$"
S_ID="bkmat-id-$$"
S_IDR="bkmat-idr-$$"
S_PBR="bkmat-pbr-$$"
S_SCOPE="bkmat-scope-$$"
S_ROLL="bkmat-roll-$$"
S_ROLL2="bkmat-roll2-$$"
SESSIONS="$S_MAIN $S_REOPEN $S_RELOC1 $S_RELOC1R $S_RELOC2 $S_RELOC2R $S_MANUAL $S_MANUALR $S_CONFLICT $S_WOOD $S_WOODU $S_WOODR $S_WOODP $S_ID $S_IDR $S_PBR $S_SCOPE $S_ROLL $S_ROLL2"

ba() { "$BA" --runtime-dir "$RT" "$@"; }
close_session() { ba --session "$1" session.shutdown >/dev/null 2>&1 || true; }
cleanup() {
  local s
  for s in $SESSIONS; do close_session "$s"; done
  if [[ "${MATERIAL_KEEP:-0}" == "1" ]]; then
    printf 'Kept test outputs: %s\n' "$WORK"
  else
    rm -rf "$WORK"
  fi
}
trap cleanup EXIT

reset_session() {
  local session="$1"
  shift
  ba --session "$session" session.reset --width 64 --height 64 "$@" >/dev/null
}

extract_result_to() {
  local raw="$1" dest="$2"
  if jq -e '(.result | type) == "object"' "$raw" >/dev/null 2>&1; then
    jq '.result' "$raw" > "$dest"
    return 0
  fi
  if jq -e '(.result_file | type) == "string"' "$raw" >/dev/null 2>&1; then
    local rf
    rf=$(jq -r '.result_file' "$raw")
    [[ -f "$rf" ]] || return 1
    cp "$rf" "$dest"
    return 0
  fi
  return 1
}

run_script() {
  local session="$1" script="$2" params="$3" out="$4"
  local args=(--session "$session" script.run --path "$script")
  if [[ -n "$params" ]]; then args+=(--params "$params"); fi
  if ! ba "${args[@]}" > "$out" 2> "$out.err"; then
    echo "script.run failed in session $session: $script" >&2
    cat "$out" >&2 || true
    cat "$out.err" >&2 || true
    exit 1
  fi
  if ! jq -e '.truncated == false and (((.result | type) == "object") or ((.result_file | type) == "string"))' "$out" >/dev/null; then
    echo "script.run returned an invalid or truncated result in session $session" >&2
    head -c 2000 "$out" >&2 || true
    exit 1
  fi
  extract_result_to "$out" "$out.res" || {
    echo "could not read script result in session $session: $script" >&2
    head -c 2000 "$out" >&2 || true
    exit 1
  }
}

run_material() {
  local session="$1" params="$2" out="$3"
  run_script "$session" "$MATERIAL" "$params" "$out"
}

run_code() {
  local session="$1" code="$2" out="$3"
  if ! ba --session "$session" script.run --code "$code" > "$out" 2> "$out.err"; then
    echo "script.run --code failed in session $session" >&2
    cat "$out" >&2 || true
    cat "$out.err" >&2 || true
    exit 1
  fi
  if ! jq -e '.truncated == false and (((.result | type) == "object") or ((.result_file | type) == "string"))' "$out" >/dev/null; then
    echo "script.run --code returned an invalid result in session $session" >&2
    head -c 2000 "$out" >&2 || true
    exit 1
  fi
  extract_result_to "$out" "$out.res" || {
    echo "could not read script.run --code result in session $session" >&2
    exit 1
  }
}

state_snapshot() {
  local session="$1" out="$2"
  run_script "$session" "$WORK/state.js" '{}' "$out"
}

expect_material_error() {
  local session="$1" name="$2" params="$3" code="$4"
  local out="$WORK/err-$name.json"
  run_material "$session" "$params" "$out"
  if ! jq -e --arg code "$code" '
    .ok == false and .changed == false and
    (.error | type) == "object" and
    .error.code == $code and
    ((.error.message | type) == "string") and ((.error.message | length) > 0) and
    ((.error.hint | type) == "string") and ((.error.hint | length) > 0)
  ' "$out.res" >/dev/null; then
    echo "FAIL: expected structured error $code for $name" >&2
    cat "$out.res" >&2 || true
    exit 1
  fi
}

# ---------------------------------------------------------------------------
# Texture fixtures
# ---------------------------------------------------------------------------
log "0. Generate external texture fixtures"
python3 - "$TEX" <<'PY'
import os, struct, sys, zlib
out = sys.argv[1]

def chunk(tag, data):
    return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xffffffff)

def write_png(name, w, h, fn):
    rows = []
    for y in range(h):
        row = bytearray([0])
        for x in range(w):
            row.extend(fn(x, y, w, h))
        rows.append(bytes(row))
    data = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
    data += chunk(b"IDAT", zlib.compress(b"".join(rows))) + chunk(b"IEND", b"")
    with open(os.path.join(out, name), "wb") as f:
        f.write(data)

solid = lambda r, g, b, a=255: (lambda x, y, w, h: (r, g, b, a))
write_png("albedo_base.png", 16, 16, solid(210, 110, 40))
write_png("albedo_accent.png", 16, 16, solid(30, 90, 200))
write_png("albedo_changed.png", 16, 16, solid(240, 190, 20))
write_png("reloc_blue.png", 16, 16, solid(20, 80, 235))
write_png("reloc_green.png", 16, 16, solid(30, 200, 90))
write_png("albedo_alpha.png", 16, 16, lambda x, y, w, h: (230, 120, 60, int(80 + 175 * x / (w - 1))))
write_png("orm.png", 16, 16, solid(200, 120, 40))
write_png("normal.png", 16, 16, lambda x, y, w, h: (128 + (x % 2), 128 + (y % 2), 255, 255))
write_png("emission.png", 16, 16, solid(30, 200, 160))
write_png("height.png", 16, 16, lambda x, y, w, h: (int(255 * x / (w - 1)),) * 3 + (255,))
write_png("alpha.png", 16, 16, lambda x, y, w, h: (255, 255, 255, int(80 + 175 * x / (w - 1))))
write_png("roll_new.png", 16, 16, solid(120, 40, 200))
PY
(cd "$TEX" && sha256sum *.png | sort) > "$WORK/tex.sha"

# Compact, JSON-safe full-scene probe used for no-residue and rollback checks.
cat > "$WORK/state.js" <<'JS'
function hash(text) {
  let h = 0x811c9dc5 >>> 0;
  for (let i = 0; i < text.length; i++) {
    h ^= text.charCodeAt(i);
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  let hex = (h >>> 0).toString(16);
  while (hex.length < 8) hex = "0" + hex;
  return hex;
}
function cleanNum(v) {
  if (!Number.isFinite(v)) return String(v);
  const r = Math.round(v * 1e6) / 1e6;
  return r === 0 ? 0 : r;
}
function valOf(socket) {
  const v = socket.default_value;
  if (typeof v === "number") return cleanNum(v);
  if (typeof v === "boolean" || typeof v === "string") return v;
  try { return Array.from(v, cleanNum); } catch (e) { return null; }
}
function propDigest(id) {
  const out = {};
  if (!id || typeof id.keys !== "function") return out;
  let keys = [];
  try { keys = Array.from(id.keys()).sort(); } catch (e) { keys = []; }
  for (const k of keys) {
    let v;
    try { v = id[k]; } catch (e) { v = null; }
    if (typeof v === "string") out[k] = "s:" + v.length + ":" + hash(v);
    else if (typeof v === "number" || typeof v === "boolean" || v === null) out[k] = v;
    else {
      try { out[k] = "a:" + JSON.stringify(Array.from(v)); } catch (e) { out[k] = "o:" + String(v); }
    }
  }
  return out;
}
function matInfo(mat) {
  if (!mat) return null;
  const nodes = [];
  const links = [];
  let types = [];
  if (mat.use_nodes && mat.node_tree) {
    for (const n of mat.node_tree.nodes) {
      const blend = (() => { try { return n.blend_type || null; } catch (e) { return null; } })();
      const op = (() => { try { return n.operation || null; } catch (e) { return null; } })();
      const image = n.image ? n.image.name : null;
      const uv = (() => { try { return n.uv_map || null; } catch (e) { return null; } })();
      const space = (() => { try { return n.space || null; } catch (e) { return null; } })();
      nodes.push(n.name + "|" + n.type + "|" + blend + "|" + op + "|" + image + "|" + uv + "|" + space);
      types.push(n.type);
    }
    for (const l of mat.node_tree.links) {
      links.push(l.from_node.name + "." + l.from_socket.name + "->" + l.to_node.name + "." + l.to_socket.name);
    }
  }
  nodes.sort();
  links.sort();
  types = Array.from(new Set(types)).sort();
  const bsdf = mat.use_nodes && mat.node_tree ? Array.from(mat.node_tree.nodes).find((n) => n.type === "BSDF_PRINCIPLED") : null;
  const inputs = {};
  if (bsdf) {
    for (const name of ["Base Color", "Metallic", "Roughness", "IOR", "Alpha", "Specular IOR Level", "Transmission Weight", "Coat Weight", "Coat Roughness", "Sheen Weight", "Sheen Roughness", "Subsurface Weight", "Subsurface Scale", "Subsurface Radius", "Emission Color", "Emission Strength", "Anisotropic"]) {
      const s = bsdf.inputs.get(name);
      if (s) inputs[name] = valOf(s);
    }
  }
  return {
    name: mat.name,
    users: mat.users,
    fake: !!mat.use_fake_user,
    props: propDigest(mat),
    node_count: nodes.length,
    link_count: links.length,
    node_types: types,
    graph: hash(nodes.join("\n") + "\n--\n" + links.join("\n")),
    inputs: inputs
  };
}
function imageInfo(img) {
  const raw = (() => { try { return img.filepath_raw || img.filepath || null; } catch (e) { return null; } })();
  let resolved = raw;
  if (typeof raw === "string") {
    try { resolved = bpy.path.abspath(raw); } catch (e) { /* keep raw */ }
  }
  return {
    name: img.name,
    raw: raw,
    resolved: resolved,
    colorspace: (() => { try { return img.colorspace_settings.name; } catch (e) { return null; } })(),
    alpha_mode: (() => { try { return img.alpha_mode; } catch (e) { return null; } })(),
    size: (() => { try { return [img.size[0], img.size[1]]; } catch (e) { return null; } })(),
    packed: (() => { try { return !!(img.packed_file || (img.packed_files && img.packed_files.length)); } catch (e) { return false; } })(),
    dirty: (() => { try { return !!img.is_dirty; } catch (e) { return false; } })(),
    source: (() => { try { return img.source; } catch (e) { return null; } })()
  };
}
function meshInfo(me) {
  return {
    name: me.name,
    users: me.users,
    id: me["bk_id"] === undefined ? null : String(me["bk_id"]),
    faces: me.polygons.length,
    face_indices: Array.from(me.polygons, (p) => p.material_index),
    uv_layers: Array.from(me.uv_layers, (l) => l.name),
    materials: Array.from(me.materials, (m) => m ? m.name : null),
    props: propDigest(me)
  };
}
const out = {
  unit: (() => {
    const s = C.scene.unit_settings;
    return { system: s.system, scale_length: cleanNum(s.scale_length) };
  })(),
  objects: [],
  meshes: [],
  materials: [],
  images: Array.from(D.images, imageInfo).sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0)
};
for (const me of D.meshes) out.meshes.push(meshInfo(me));
out.meshes.sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0);
for (const mat of D.materials) out.materials.push(matInfo(mat));
out.materials.sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0);
for (const ob of D.objects) {
  if (ob.type !== "MESH" && ob.type !== "EMPTY") continue;
  const row = {
    name: ob.name,
    type: ob.type,
    id: ob["bk_id"] === undefined || ob["bk_id"] === null ? null : String(ob["bk_id"]),
    mesh: ob.type === "MESH" ? ob.data.name : null,
    slots: []
  };
  if (ob.type === "MESH") {
    const idx = Array.from(ob.data.polygons, (p) => p.material_index);
    for (let i = 0; i < ob.material_slots.length; i++) {
      const slot = ob.material_slots[i];
      row.slots.push({
        i: i,
        link: slot.link,
        material: slot.material ? slot.material.name : null,
        data_material: i < ob.data.materials.length && ob.data.materials[i] ? ob.data.materials[i].name : null,
        face_count: idx.filter((v) => v === i).length
      });
    }
  }
  out.objects.push(row);
}
out.objects.sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0);
return out;
JS

# ---------------------------------------------------------------------------
# 1. Dual-slot textured sample, shared COW, CPU render and save/reopen
# ---------------------------------------------------------------------------
log "1. Dual-slot textured sample, shared COW, CPU render and save/reopen"
cat > "$WORK/dual_setup.js" <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 1.0;
const me = D.meshes.new("SampleMesh");
me.from_pydata(
  [[-.25,-.25,-.25],[.25,-.25,-.25],[.25,.25,-.25],[-.25,.25,-.25],[-.25,-.25,.25],[.25,-.25,.25],[.25,.25,.25],[-.25,.25,.25]],
  [],
  [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]
);
me.update();
me.uv_layers.new({ name: "UVMap" });
me.uv_layers.new({ name: "AccentUV" });
const a = D.objects.new("SampleA", me);
C.scene.collection.objects.link(a);
a.location = [-0.42, 0, 0];
a["bk_id"] = "sample/a";
const cam = D.objects.new("Cam", D.cameras.new("Cam"));
C.scene.collection.objects.link(cam);
cam.location = [0, -2.2, 0.55];
cam.rotation_euler = new Vector([0, 0, 0]).sub(cam.location).to_track_quat("-Z", "Y").to_euler();
cam.data.lens = 55;
C.scene.camera = cam;
bpy.ops.object.light_add({ type: "AREA", location: [1.8, -1.8, 2.2] });
const key = C.active_object;
key.name = "Key";
key.data.energy = 600;
key.data.size = 2.5;
key.rotation_euler = new Vector([0, 0, 0]).sub(key.location).to_track_quat("-Z", "Y").to_euler();
bpy.ops.object.light_add({ type: "AREA", location: [-2, -1, 1.2] });
const fill = C.active_object;
fill.name = "Fill";
fill.data.energy = 200;
fill.data.size = 3;
fill.rotation_euler = new Vector([0, 0, 0]).sub(fill.location).to_track_quat("-Z", "Y").to_euler();
const world = D.worlds.new("World");
C.scene.world = world;
world.use_nodes = true;
world.node_tree.nodes.get("Background").inputs.get("Color").default_value = [0.01, 0.01, 0.01, 1];
C.scene.render.engine = "CYCLES";
C.scene.cycles.device = "CPU";
C.scene.cycles.samples = 8;
C.scene.render.resolution_x = 192;
C.scene.render.resolution_y = 96;
C.scene.render.resolution_percentage = 100;
try { C.scene.cycles.use_denoising = false; } catch (err) {}
try { C.scene.cycles.max_bounces = 0; } catch (err) {}
try { C.scene.cycles.diffuse_bounces = 0; } catch (err) {}
try { C.scene.cycles.glossy_bounces = 0; } catch (err) {}
try { C.scene.cycles.transmission_bounces = 0; } catch (err) {}
return { ok: true, uv: Array.from(me.uv_layers, (l) => l.name) };
JS
reset_session "$S_MAIN"
run_script "$S_MAIN" "$WORK/dual_setup.js" '{}' "$WORK/dual_setup.json"

jq -nc --arg d "$TEX" '{
  op:"create", part:"sample/a", slot:0, faces:"all", name:"SampleBase", base_color:"#aa5522",
  textures:{
    base_color:{path:($d+"/albedo_base.png"), uv:"UVMap"},
    roughness:{path:($d+"/orm.png"), channel:"g"},
    metallic:{path:($d+"/orm.png"), channel:"b"},
    normal:{path:($d+"/normal.png"), uv:"UVMap", strength:0.8, convention:"+Y"}
  }
}' > "$WORK/dual_c0.json"
run_material "$S_MAIN" "$(cat "$WORK/dual_c0.json")" "$WORK/dual_c0.json.out"

jq -nc --arg d "$TEX" '{
  op:"create", part:"sample/a", slot:1, faces:[2,3,4], name:"SampleAccent", base_color:"#1e5ac8",
  textures:{
    base_color:{path:($d+"/albedo_accent.png"), uv:"AccentUV"},
    roughness:{path:($d+"/orm.png"), channel:"g"},
    normal:{path:($d+"/normal.png"), uv:"AccentUV", strength:0.7}
  }
}' > "$WORK/dual_c1.json"
run_material "$S_MAIN" "$(cat "$WORK/dual_c1.json")" "$WORK/dual_c1.json.out"

cat > "$WORK/dual_link.js" <<'JS'
const a = D.objects.get("SampleA");
const b = D.objects.new("SampleB", a.data);
C.scene.collection.objects.link(b);
b.location = [0.42, 0, 0];
b["bk_id"] = "sample/b";
return { users: a.data.users };
JS
run_script "$S_MAIN" "$WORK/dual_link.js" '{}' "$WORK/dual_link.json"
state_snapshot "$S_MAIN" "$WORK/dual_pre_state.json"

ba --session "$S_MAIN" render.frame --path "$WORK/before.png" --camera Cam --preset scene \
  --engine CYCLES --device CPU --samples 8 --width 192 --height 96 --attach none > "$WORK/before.json"
ba --session "$S_MAIN" render.frame --path "$WORK/repeat.png" --camera Cam --preset scene \
  --engine CYCLES --device CPU --samples 8 --width 192 --height 96 --attach none > "$WORK/repeat.json"

jq -nc --arg d "$TEX" '{
  op:"update", part:"sample/a", slot:1, faces:[2,3,4],
  textures:{ base_color:{path:($d+"/albedo_changed.png"), uv:"AccentUV"} }
}' > "$WORK/dual_u1.json"
run_material "$S_MAIN" "$(cat "$WORK/dual_u1.json")" "$WORK/dual_u1.json.out"

ba --session "$S_MAIN" render.frame --path "$WORK/after.png" --camera Cam --preset scene \
  --engine CYCLES --device CPU --samples 8 --width 192 --height 96 --attach none > "$WORK/after.json"
run_material "$S_MAIN" '{"op":"inspect","part":"sample/a"}' "$WORK/dual_inspect_a_pre.json"
run_material "$S_MAIN" '{"op":"inspect","part":"sample/b"}' "$WORK/dual_inspect_b_pre.json"
state_snapshot "$S_MAIN" "$WORK/dual_post_state.json"
ba --session "$S_MAIN" session.save --path "$WORK/dual.blend" > "$WORK/dual_save.json"
close_session "$S_MAIN"

ba --session "$S_REOPEN" session.open --path "$WORK/dual.blend" > "$WORK/dual_open.json"
run_material "$S_REOPEN" '{"op":"inspect","part":"sample/a"}' "$WORK/dual_inspect_a_post.json"
run_material "$S_REOPEN" '{"op":"inspect","part":"sample/b"}' "$WORK/dual_inspect_b_post.json"
state_snapshot "$S_REOPEN" "$WORK/dual_reopen_state.json"
ba --session "$S_REOPEN" render.frame --path "$WORK/reopen.png" --camera Cam --preset scene \
  --engine CYCLES --device CPU --samples 8 --width 192 --height 96 --attach none > "$WORK/reopen.json"

python3 - "$WORK" <<'PY'
import json, os, subprocess, sys
w = sys.argv[1]
magick = os.environ["MAGICK"]

def load(name):
    with open(os.path.join(w, name)) as f:
        return json.load(f)

def res(name):
    with open(os.path.join(w, name)) as f:
        return json.load(f)

def near(a, b, tol=1e-5):
    return abs(float(a) - float(b)) <= tol

def vnear(a, b, tol=1e-5):
    return len(a) == len(b) and all(near(x, y, tol) for x, y in zip(a, b))

# Create results: two textured slots, portable node graph, correct spaces/channels.
c0 = res("dual_c0.json.out.res")
c1 = res("dual_c1.json.out.res")
assert c0["ok"] is True and c0["changed"] is True and c0["operation"] == "create"
assert c0["generator"] == "baku-kit/material" and c0["schema"] == 1
assert c0["units"] == "meters" and c0["axes"] == {"up": "Z", "width": "X", "front": "-Y"}
assert c0["params"]["name"] == "SampleBase" and c0["params"]["preset"] is None
assert c0["target"]["id"] == "sample/a"
assert c0["slot"]["index"] == 0 and c0["slot"]["link"] == "DATA" and c0["slot"]["material"] == "SampleBase"
assert c0["face_scope"]["count"] == 6 and c0["face_scope"]["changed_count"] == 6
assert c0["cow"]["mesh_copied"] is False and c0["cow"]["material_copied"] is False
assert c0["losses"] == [], c0["losses"]
imgs = {i["name"]: i for i in c0["material"]["images"]}
assert imgs["albedo_base.png"]["colorspace"] == "sRGB" and imgs["albedo_base.png"]["alpha_mode"] == "STRAIGHT"
assert imgs["orm.png"]["colorspace"] == "Non-Color" and imgs["orm.png"]["alpha_mode"] == "CHANNEL_PACKED"
assert imgs["normal.png"]["colorspace"] == "Non-Color"
assert c0["material"]["normal_map"]["space"] == "TANGENT" and c0["material"]["normal_map"]["convention"] == "+Y"
assert c0["material"]["normal_map"]["uv_map"] == "UVMap"
packed = c0["material"]["packed"]
orm = list(packed.values())[0]
assert orm["colorspace"] == "Non-Color" and orm["alpha_mode"] == "CHANNEL_PACKED"
assert orm["channels"]["g"] == ["roughness"] and orm["channels"]["b"] == ["metallic"]
assert any(c["rule"] == "material.texture_colorspace" and c["status"] == "pass" for c in c0["checks"])
assert any(c["rule"] == "material.normal_convention" and c["status"] == "pass" for c in c0["checks"])
assert any(c["rule"] == "material.uv_layers" and c["status"] == "pass" for c in c0["checks"])
assert "SampleBase" in c0["writes"]["materials"]
assert c0["writes"]["meshes"] != []
assert c0["affected"]["ids"] == ["sample/a", "baku-kit/material/v1/material/SampleBase"]

assert c1["ok"] is True and c1["changed"] is True and c1["operation"] == "create"
assert c1["slot"]["index"] == 1 and c1["slot"]["material"] == "SampleAccent"
assert c1["face_scope"]["count"] == 3 and c1["face_scope"]["changed_count"] == 3
assert c1["losses"] == []
assert c1["material"]["normal_map"]["uv_map"] == "AccentUV"
assert "AccentUV" in c1["material"]["texture_uvs"]
assert c1["cow"]["mesh_copied"] is False

# Link B shares the mesh with both slots.
assert res("dual_link.json.res")["users"] == 2

# Update A slot 1: copy-on-write mesh and material, only A changes.
u = res("dual_u1.json.out.res")
assert u["ok"] is True and u["changed"] is True and u["operation"] == "update"
cow = u["cow"]
assert cow["link"] == "DATA"
assert cow["mesh_users_before"] == 2 and cow["mesh_copied"] is True
assert cow["material_users_before"] == 1 and cow["material_copied"] is True
assert cow["material_name_before"] == "SampleAccent"
assert cow["material_name_after"] != "SampleAccent"
assert cow["material_copied_from"] == "SampleAccent"
assert cow["mesh_name_before"] == "SampleMesh" and cow["mesh_name_after"] != "SampleMesh"
assert u["slot"]["material"] == cow["material_name_after"]
assert u["face_scope"]["count"] == 3 and u["face_scope"]["changed_count"] == 0
assert u["losses"] == [], u["losses"]
u_imgs = {i["name"]: i for i in u["material"]["images"]}
assert "albedo_changed.png" in u_imgs and u_imgs["albedo_changed.png"]["colorspace"] == "sRGB"
assert u_imgs["orm.png"]["colorspace"] == "Non-Color" and u_imgs["orm.png"]["alpha_mode"] == "CHANNEL_PACKED"
assert u_imgs["normal.png"]["colorspace"] == "Non-Color"
assert u["material"]["normal_map"]["uv_map"] == "AccentUV" and u["material"]["normal_map"]["space"] == "TANGENT"
assert u["writes"]["objects"] == ["SampleA"]
assert "SampleA" in u["writes"]["objects"]
assert u["writes"]["materials"] == [cow["material_name_after"]]
assert u["writes"]["meshes"] == [cow["mesh_name_after"]]
assert "albedo_changed.png" in u["writes"]["images"]
assert any(c["rule"] == "material.copy_on_write" and c["status"] == "pass" for c in u["checks"])

# State before/after update: B mesh, face indices, slots and materials stay
# untouched; only A's mesh pointer and slot 1 material changed.
pre = res("dual_pre_state.json.res")
post = res("dual_post_state.json.res")
ob_pre = {o["name"]: o for o in pre["objects"]}
ob_post = {o["name"]: o for o in post["objects"]}
assert ob_pre["SampleA"]["mesh"] == "SampleMesh"
assert ob_post["SampleA"]["mesh"] == cow["mesh_name_after"]
assert ob_post["SampleB"] == ob_pre["SampleB"], (ob_pre["SampleB"], ob_post["SampleB"])
assert ob_pre["SampleB"]["slots"][1]["material"] == "SampleAccent"
assert ob_post["SampleB"]["slots"][1]["material"] == "SampleAccent"
assert ob_post["SampleA"]["slots"][0]["material"] == "SampleBase"
assert ob_post["SampleA"]["slots"][1]["material"] == cow["material_name_after"]
assert ob_post["SampleA"]["slots"][0]["face_count"] == 3
assert ob_post["SampleA"]["slots"][1]["face_count"] == 3
assert ob_post["SampleB"]["slots"][0]["face_count"] == 3
assert ob_post["SampleB"]["slots"][1]["face_count"] == 6 - 3
mesh_post = {m["name"]: m for m in post["meshes"]}
mesh_pre = {m["name"]: m for m in pre["meshes"]}
assert mesh_post["SampleMesh"]["name"] == "SampleMesh" and mesh_post["SampleMesh"]["users"] == 1
assert mesh_post[cow["mesh_name_after"]]["users"] == 1
assert mesh_post[cow["mesh_name_after"]]["face_indices"] == mesh_pre["SampleMesh"]["face_indices"]
assert mesh_post["SampleMesh"]["face_indices"] == mesh_pre["SampleMesh"]["face_indices"]
mat_pre = {m["name"]: m for m in pre["materials"]}
mat_post = {m["name"]: m for m in post["materials"]}
assert mat_pre["SampleBase"]["graph"] == mat_post["SampleBase"]["graph"]
assert mat_pre["SampleAccent"]["graph"] == mat_post["SampleAccent"]["graph"]
assert mat_post["SampleBase"]["users"] == 2
assert mat_post["SampleAccent"]["users"] == 1
assert mat_post[cow["material_name_after"]]["users"] == 1
assert mat_post[cow["material_name_after"]]["graph"] != mat_pre["SampleAccent"]["graph"]

# CPU render: deterministic repeats; only A's left half changes.
def load_rgb(path):
    raw = subprocess.run([magick, path, "-depth", "8", "rgb:-"], check=True, capture_output=True).stdout
    assert len(raw) == 192 * 96 * 3, len(raw)
    return raw

def diff_halves(a, b):
    A = load_rgb(os.path.join(w, a))
    B = load_rgb(os.path.join(w, b))
    left = right = 0
    maxl = maxr = 0
    for i in range(192 * 96):
        x = i % 192
        d = max(abs(A[i * 3 + j] - B[i * 3 + j]) for j in range(3))
        if x < 96:
            if d > 1: left += 1
            if d > maxl: maxl = d
        else:
            if d > 1: right += 1
            if d > maxr: maxr = d
    return left, right, maxl, maxr

for rname in ("before.json", "repeat.json", "after.json", "reopen.json"):
    r = load(rname)
    assert r["device"] == "CPU" and r["engine"] == "CYCLES", (rname, r)
    assert r["width"] == 192 and r["height"] == 96 and r["stats"]["is_blank"] is False, (rname, r)
noise = diff_halves("before.png", "repeat.png")
assert noise == (0, 0, 0, 0), ("render noise", noise)
change = diff_halves("before.png", "after.png")
assert change[0] > 1000, ("A did not change in render", change)
assert change[1] == 0 and change[3] <= 1, ("B changed in render", change)
reopen_diff = diff_halves("after.png", "reopen.png")
assert reopen_diff == (0, 0, 0, 0), ("reopen render changed", reopen_diff)

# Save/reopen: inspect reports match after normalizing Blender's relative paths.
def normalize(obj):
    if isinstance(obj, list):
        return [normalize(x) for x in obj]
    if isinstance(obj, dict):
        out = {k: normalize(v) for k, v in obj.items()}
        if "resolved_path" in out and isinstance(out["resolved_path"], str):
            out["filepath_raw"] = out["resolved_path"]
        return out
    return obj

a_pre = res("dual_inspect_a_pre.json.res")
a_post = res("dual_inspect_a_post.json.res")
b_pre = res("dual_inspect_b_pre.json.res")
b_post = res("dual_inspect_b_post.json.res")
assert a_pre["ok"] is True and a_pre["read_only"] is True and a_pre["changed"] is False
assert normalize(a_pre) == normalize(a_post), "A inspect changed after save/reopen"
assert normalize(b_pre) == normalize(b_post), "B inspect changed after save/reopen"
assert a_post["ok"] is True and b_post["ok"] is True
assert [s["material"] for s in a_post["slots"]] == ["SampleBase", cow["material_name_after"]]
assert [s["material"] for s in b_post["slots"]] == ["SampleBase", "SampleAccent"]
assert [s["face_count"] for s in a_post["slots"]] == [3, 3]
assert [s["face_count"] for s in b_post["slots"]] == [3, 3]
for rep in (a_post, b_post):
    for mat in rep["materials"]:
        for img in mat["images"]:
            assert img["resolved_path"].startswith("/"), img
            assert img["missing"] is False and img["size"] == [16, 16], img
            assert img["colorspace"] in ("sRGB", "Non-Color"), img
assert os.path.exists(a_post["materials"][1]["images"][0]["resolved_path"])
print("ok: dual-slot textured sample, shared COW, CPU render diff, save/reopen")
PY

# ---------------------------------------------------------------------------
# 1b. Relocated copies, live update bindings, manual edits and conflicts
# ---------------------------------------------------------------------------
log "1b. Relocated copies, live bindings, manual edits and pre-write conflicts"
RELOC1="$WORK/reloc-readable"
RELOC2="$WORK/reloc-missing"
mkdir -p "$RELOC1" "$RELOC2"
cp "$WORK/dual.blend" "$RELOC1/dual.blend"
cp -R "$TEX" "$RELOC1/tex"
cp "$TEX/reloc_blue.png" "$RELOC1/tex/albedo_changed.png"
cp "$WORK/dual.blend" "$RELOC2/dual.blend"
cp -R "$TEX" "$RELOC2/tex"
cp "$TEX/reloc_green.png" "$RELOC2/tex/albedo_changed.png"

cat > "$WORK/meta_probe.js" <<'JS'
const a = D.objects.get("SampleA");
const mat = a.material_slots[1].material;
const spec = JSON.parse(mat["bk_spec"]);
const paths = {};
for (const key of Object.keys(spec.textures)) paths[key] = spec.textures[key].path;
const bsdfNode = Array.from(mat.node_tree.nodes).find((n) => n.type === "BSDF_PRINCIPLED");
const metalSocket = bsdfNode ? bsdfNode.inputs.get("Metallic") : null;
const iorSocket = bsdfNode ? bsdfNode.inputs.get("IOR") : null;
return {
  material: mat.name,
  metallic: spec.metallic,
  ior: spec.ior,
  paths: paths,
  live_metallic: metalSocket ? metalSocket.default_value : null,
  live_ior: iorSocket ? iorSocket.default_value : null,
  image_count: D.images.length,
  image_names: Array.from(D.images, (img) => img.name)
};
JS

ba --session "$S_RELOC1" session.open --path "$RELOC1/dual.blend" > "$WORK/reloc1_open.json"
state_snapshot "$S_RELOC1" "$WORK/reloc1_before_state.json"
run_material "$S_RELOC1" '{"op":"update","part":"sample/a","slot":1,"faces":[2,3,4],"ior":1.6}' "$WORK/reloc1_update.json"
state_snapshot "$S_RELOC1" "$WORK/reloc1_after_state.json"
run_script "$S_RELOC1" "$WORK/meta_probe.js" '{}' "$WORK/reloc1_meta.json"
ba --session "$S_RELOC1" render.frame --path "$WORK/reloc1_after.png" --camera Cam --preset scene \
  --engine CYCLES --device CPU --samples 8 --width 192 --height 96 --attach none > "$WORK/reloc1_render.json"
ba --session "$S_RELOC1" session.save --path "$RELOC1/updated.blend" > "$WORK/reloc1_save.json"
close_session "$S_RELOC1"
ba --session "$S_RELOC1R" session.open --path "$RELOC1/updated.blend" > "$WORK/reloc1_reopen.json"
run_script "$S_RELOC1R" "$WORK/meta_probe.js" '{}' "$WORK/reloc1_reopen_meta.json"
run_material "$S_RELOC1R" '{"op":"inspect","part":"sample/a"}' "$WORK/reloc1_inspect.json"
ba --session "$S_RELOC1R" render.frame --path "$WORK/reloc1_reopen.png" --camera Cam --preset scene \
  --engine CYCLES --device CPU --samples 8 --width 192 --height 96 --attach none > "$WORK/reloc1_reopen_render.json"

mv "$TEX" "$WORK/tex.hidden"
ba --session "$S_RELOC2" session.open --path "$RELOC2/dual.blend" > "$WORK/reloc2_open.json"
state_snapshot "$S_RELOC2" "$WORK/reloc2_before_state.json"
run_material "$S_RELOC2" '{"op":"update","part":"sample/a","slot":1,"faces":[2,3,4],"ior":1.6}' "$WORK/reloc2_update.json"
state_snapshot "$S_RELOC2" "$WORK/reloc2_after_state.json"
run_script "$S_RELOC2" "$WORK/meta_probe.js" '{}' "$WORK/reloc2_meta.json"
ba --session "$S_RELOC2" render.frame --path "$WORK/reloc2_after.png" --camera Cam --preset scene \
  --engine CYCLES --device CPU --samples 8 --width 192 --height 96 --attach none > "$WORK/reloc2_render.json"
mv "$WORK/tex.hidden" "$TEX"
ba --session "$S_RELOC2" session.save --path "$RELOC2/updated.blend" > "$WORK/reloc2_save.json"
close_session "$S_RELOC2"
ba --session "$S_RELOC2R" session.open --path "$RELOC2/updated.blend" > "$WORK/reloc2_reopen.json"
run_script "$S_RELOC2R" "$WORK/meta_probe.js" '{}' "$WORK/reloc2_reopen_meta.json"
run_material "$S_RELOC2R" '{"op":"inspect","part":"sample/a"}' "$WORK/reloc2_inspect.json"

ba --session "$S_MANUAL" session.open --path "$WORK/dual.blend" > "$WORK/manual_open.json"
cat > "$WORK/manual_edit.js" <<'JS'
const a = D.objects.get("SampleA");
const mat = a.material_slots[1].material;
let baseNode = null;
for (const node of mat.node_tree.nodes) {
  if (node.type === "TEX_IMAGE" && node.name === "Texture base_color") baseNode = node;
}
if (!baseNode) throw new Error("missing Texture base_color node");
const accent = D.images.get("albedo_accent.png");
if (!accent) throw new Error("missing albedo_accent.png image");
baseNode.image = accent;
const bsdfNode = Array.from(mat.node_tree.nodes).find((n) => n.type === "BSDF_PRINCIPLED");
bsdfNode.inputs.get("Metallic").default_value = 0.75;
return {
  material: mat.name,
  base_image: baseNode.image.name,
  metallic: bsdfNode.inputs.get("Metallic").default_value,
  images: D.images.length
};
JS
run_script "$S_MANUAL" "$WORK/manual_edit.js" '{}' "$WORK/manual_edit.json"
state_snapshot "$S_MANUAL" "$WORK/manual_pre_state.json"
ba --session "$S_MANUAL" render.frame --path "$WORK/manual_before.png" --camera Cam --preset scene \
  --engine CYCLES --device CPU --samples 8 --width 192 --height 96 --attach none > "$WORK/manual_before_render.json"
run_material "$S_MANUAL" '{"op":"update","part":"sample/a","slot":1,"faces":[2,3,4],"ior":1.6}' "$WORK/manual_update.json"
state_snapshot "$S_MANUAL" "$WORK/manual_post_state.json"
run_script "$S_MANUAL" "$WORK/meta_probe.js" '{}' "$WORK/manual_meta.json"
ba --session "$S_MANUAL" render.frame --path "$WORK/manual_after.png" --camera Cam --preset scene \
  --engine CYCLES --device CPU --samples 8 --width 192 --height 96 --attach none > "$WORK/manual_after_render.json"
ba --session "$S_MANUAL" session.save --path "$WORK/manual.blend" > "$WORK/manual_save.json"
close_session "$S_MANUAL"
ba --session "$S_MANUALR" session.open --path "$WORK/manual.blend" > "$WORK/manual_reopen.json"
run_script "$S_MANUALR" "$WORK/meta_probe.js" '{}' "$WORK/manual_reopen_meta.json"
run_material "$S_MANUALR" '{"op":"inspect","part":"sample/a"}' "$WORK/manual_inspect.json"
ba --session "$S_MANUALR" render.frame --path "$WORK/manual_reopen.png" --camera Cam --preset scene \
  --engine CYCLES --device CPU --samples 8 --width 192 --height 96 --attach none > "$WORK/manual_reopen_render.json"

ba --session "$S_CONFLICT" session.open --path "$WORK/dual.blend" > "$WORK/conflict_open.json"
cat > "$WORK/conflict_edit.js" <<'JS'
const a = D.objects.get("SampleA");
const mat = a.material_slots[1].material;
const bsdfNode = Array.from(mat.node_tree.nodes).find((n) => n.type === "BSDF_PRINCIPLED");
const noise = mat.node_tree.nodes.new("ShaderNodeTexNoise");
mat.node_tree.links.new(noise.outputs.get("Color"), bsdfNode.inputs.get("Base Color"));
return { material: mat.name, base_source: noise.type };
JS
run_script "$S_CONFLICT" "$WORK/conflict_edit.js" '{}' "$WORK/conflict_edit.json"
state_snapshot "$S_CONFLICT" "$WORK/conflict_before.json"
expect_material_error "$S_CONFLICT" "binding_conflict" '{"op":"update","part":"sample/a","slot":1,"faces":[2,3,4],"ior":1.6}' BINDING_CONFLICT
state_snapshot "$S_CONFLICT" "$WORK/conflict_after.json"

python3 - "$WORK" "$TEX" "$RELOC1" "$RELOC2" <<'PY'
import json, os, subprocess, sys
w, tex, reloc1, reloc2 = sys.argv[1:5]
magick = os.environ["MAGICK"]

def res(name):
    with open(os.path.join(w, name)) as f:
        return json.load(f)

def near(a, b, tol=1e-4):
    return abs(float(a) - float(b)) <= tol

def check_paths(spec, root):
    expected = {
        "base_color": "albedo_changed.png",
        "roughness": "orm.png",
        "normal": "normal.png",
    }
    assert sorted(spec["textures"]) == sorted(expected), sorted(spec["textures"])
    for channel, filename in expected.items():
        want = os.path.join(root, "tex", filename)
        got = spec["textures"][channel]["path"]
        assert got == want, (channel, got, want)

# Relocated blend with old directory readable but different content.
u1 = res("reloc1_update.json.res")
assert u1["ok"] is True and u1["changed"] is True and u1["operation"] == "update"
assert u1["cow"]["mesh_copied"] is False and u1["cow"]["material_copied"] is False
assert near(u1["spec"]["ior"], 1.6)
check_paths(u1["spec"], reloc1)
images1 = {img["name"] for img in u1["material"]["images"]}
assert images1 == {"albedo_changed.png", "normal.png", "orm.png"}, images1
assert u1["writes"]["images"] == [], u1["writes"]["images"]
b1 = res("reloc1_before_state.json.res")
a1 = res("reloc1_after_state.json.res")
assert b1["images"] == a1["images"], "relocated update changed or duplicated image datablocks"
assert all(".001" not in img["name"] for img in a1["images"])
for img in a1["images"]:
    assert img["resolved"].startswith(reloc1 + os.sep + "tex" + os.sep), img
m1 = res("reloc1_meta.json.res")
assert near(m1["ior"], 1.6) and near(m1["live_ior"], 1.6)
for channel, path in m1["paths"].items():
    assert path.startswith(reloc1 + os.sep + "tex" + os.sep), (channel, path)
assert m1["image_count"] == len(b1["images"])
m1r = res("reloc1_reopen_meta.json.res")
assert m1r == m1, (m1, m1r)
ins1 = res("reloc1_inspect.json.res")
assert ins1["ok"] is True and ins1["read_only"] is True
for mat in ins1["materials"]:
    for img in mat["images"]:
        assert img["resolved_path"].startswith(reloc1 + os.sep + "tex" + os.sep), img
        assert img["missing"] is False and img["size"] == [16, 16], img

# Relocated blend while the stored old absolute directory is unavailable.
u2 = res("reloc2_update.json.res")
assert u2["ok"] is True and u2["changed"] is True and u2["operation"] == "update"
assert u2["cow"]["mesh_copied"] is False and u2["cow"]["material_copied"] is False
assert near(u2["spec"]["ior"], 1.6)
check_paths(u2["spec"], reloc2)
images2 = {img["name"] for img in u2["material"]["images"]}
assert images2 == {"albedo_changed.png", "normal.png", "orm.png"}, images2
assert u2["writes"]["images"] == [], u2["writes"]["images"]
b2 = res("reloc2_before_state.json.res")
a2 = res("reloc2_after_state.json.res")
assert b2["images"] == a2["images"], "unavailable old directory caused duplicate images"
assert all(".001" not in img["name"] for img in a2["images"])
for img in a2["images"]:
    assert img["resolved"].startswith(reloc2 + os.sep + "tex" + os.sep), img
m2 = res("reloc2_meta.json.res")
for channel, path in m2["paths"].items():
    assert path.startswith(reloc2 + os.sep + "tex" + os.sep), (channel, path)
m2r = res("reloc2_reopen_meta.json.res")
assert m2r == m2, (m2, m2r)
ins2 = res("reloc2_inspect.json.res")
assert ins2["ok"] is True
for mat in ins2["materials"]:
    for img in mat["images"]:
        assert img["resolved_path"].startswith(reloc2 + os.sep + "tex" + os.sep), img
        assert img["missing"] is False and img["size"] == [16, 16], img

# Hand-edited base color image and metallic survive an IOR-only update.
manual_edit = res("manual_edit.json.res")
assert manual_edit["base_image"] == "albedo_accent.png"
assert near(manual_edit["metallic"], 0.75)
um = res("manual_update.json.res")
assert um["ok"] is True and um["changed"] is True and um["operation"] == "update"
assert um["losses"] == [], um["losses"]
assert um["spec"]["textures"]["base_color"]["path"] == os.path.join(tex, "albedo_accent.png")
assert near(um["spec"]["metallic"], 0.75) and near(um["spec"]["ior"], 1.6)
assert near(um["material"]["pbr"]["metallic"]["value"], 0.75)
assert near(um["material"]["pbr"]["ior"]["value"], 1.6)
manual_names = {img["name"] for img in um["material"]["images"]}
assert "albedo_accent.png" in manual_names and "albedo_changed.png" not in manual_names, manual_names
assert um["writes"]["images"] == []
assert res("manual_pre_state.json.res")["images"] == res("manual_post_state.json.res")["images"]
mm = res("manual_meta.json.res")
assert near(mm["metallic"], 0.75) and near(mm["live_metallic"], 0.75)
assert near(mm["ior"], 1.6) and near(mm["live_ior"], 1.6)
assert mm["paths"]["base_color"] == os.path.join(tex, "albedo_accent.png")
mmr = res("manual_reopen_meta.json.res")
for key in ("material", "metallic", "ior", "paths", "live_metallic", "live_ior"):
    assert mmr[key] == mm[key], (key, mm, mmr)
assert mmr["image_count"] >= 4 and all(".001" not in name for name in mmr["image_names"]), mmr
insm = res("manual_inspect.json.res")
assert insm["ok"] is True
slot1_mat = next(m for m in insm["materials"] if m["name"] == um["material"]["name"])
assert near(slot1_mat["pbr"]["metallic"]["value"], 0.75)
assert near(slot1_mat["pbr"]["ior"]["value"], 1.6)
assert "albedo_accent.png" in {img["name"] for img in slot1_mat["images"]}
assert all(".001" not in img["name"] for img in insm["materials"][0]["images"] + insm["materials"][1]["images"])

# Replacing the recorded texture with an unrecognized procedural chain rejects before writes.
conflict = res("err-binding_conflict.json.res")
assert conflict["ok"] is False and conflict["changed"] is False
err = conflict["error"]
assert err["code"] == "BINDING_CONFLICT"
assert "base_color" in err["message"] and isinstance(err["hint"], str) and err["hint"]
conflicts = err["details"]["conflicts"]
assert isinstance(conflicts, list) and conflicts
bc = next(c for c in conflicts if c["channel"] == "base_color")
assert bc["kind"] == "live_chain_replaced_texture", bc
assert bc["record_path"].endswith("/albedo_changed.png") and bc["live_node_type"] == "TEX_NOISE", bc
assert res("conflict_before.json.res") == res("conflict_after.json.res"), "conflict rejection mutated the scene"

# CPU renders confirm relocated textures, preserved manual edits and reopen stability.
def load_rgb(path):
    raw = subprocess.run([magick, os.path.join(w, path), "-depth", "8", "rgb:-"],
                         check=True, capture_output=True).stdout
    assert len(raw) == 192 * 96 * 3, len(raw)
    return raw

def diff_halves(a, b):
    A = load_rgb(a)
    B = load_rgb(b)
    left = right = 0
    maxl = maxr = 0
    for i in range(192 * 96):
        x = i % 192
        d = max(abs(A[i * 3 + j] - B[i * 3 + j]) for j in range(3))
        if x < 96:
            if d > 1: left += 1
            if d > maxl: maxl = d
        else:
            if d > 1: right += 1
            if d > maxr: maxr = d
    return left, right, maxl, maxr

for name in ("reloc1_render.json", "reloc1_reopen_render.json", "reloc2_render.json",
             "manual_before_render.json", "manual_after_render.json", "manual_reopen_render.json"):
    r = res(name)
    assert r["device"] == "CPU" and r["engine"] == "CYCLES", (name, r)
    assert r["width"] == 192 and r["height"] == 96 and r["stats"]["is_blank"] is False, (name, r)
assert diff_halves("reloc1_after.png", "reloc1_reopen.png") == (0, 0, 0, 0)
assert diff_halves("manual_after.png", "manual_reopen.png") == (0, 0, 0, 0)

orig_before = load_rgb("before.png")
orig_after = load_rgb("after.png")
mask = []
for i in range(192 * 96):
    if i % 192 >= 96:
        continue
    d = max(abs(orig_before[i * 3 + j] - orig_after[i * 3 + j]) for j in range(3))
    if d > 12:
        mask.append(i)
assert len(mask) > 500, len(mask)

def mean_rgb(name):
    raw = load_rgb(name)
    total = [0, 0, 0]
    for i in mask:
        for j in range(3):
            total[j] += raw[i * 3 + j]
    n = len(mask)
    return [v / n for v in total]

r1 = mean_rgb("reloc1_after.png")
assert r1[2] > r1[0] * 1.2 and r1[2] > r1[1] * 1.05, r1
r2 = mean_rgb("reloc2_after.png")
assert r2[1] > r2[0] * 1.2 and r2[1] > r2[2] * 1.05, r2
mb = mean_rgb("manual_before.png")
ma = mean_rgb("manual_after.png")
assert mb[2] > mb[0] * 1.2, mb
assert ma[2] > ma[0] * 1.2, ma
assert diff_halves("manual_after.png", "after.png")[0] > 1000
assert diff_halves("manual_before.png", "manual_after.png")[0] < diff_halves("manual_before.png", "after.png")[0]
print("ok: relocated copies, live binding preservation, manual edits, conflict rejection and CPU renders")
PY

# ---------------------------------------------------------------------------
# 1c. Live-preserving scalar updates, hand-edited patterns and rebuild proof
# ---------------------------------------------------------------------------
log "1c. Scalar updates preserve live graphs; unproven rebuilds reject before writes"
cat > "$WORK/wood_setup.js" <<'JS'
const me = D.meshes.new("WoodMesh");
me.from_pydata(
  [[-.25,-.25,-.25],[.25,-.25,-.25],[.25,.25,-.25],[-.25,.25,-.25],
   [-.25,-.25,.25],[.25,-.25,.25],[.25,.25,.25],[-.25,.25,.25]],
  [],
  [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]
);
me.update();
const a = D.objects.new("WoodA", me);
C.scene.collection.objects.link(a);
a["bk_id"] = "wood/a";
return { ok: true };
JS
cat > "$WORK/wood_link.js" <<'JS'
const a = D.objects.get("WoodA");
const b = D.objects.new("WoodB", a.data);
C.scene.collection.objects.link(b);
b.location = [1, 0, 0];
b["bk_id"] = "wood/b";
return { mesh_users: a.data.users, material_users: a.material_slots[0].material.users };
JS
cat > "$WORK/wood_probe.js" <<'JS'
function prop(id, key) {
  if (!id || typeof id.keys !== "function") return null;
  let keys = [];
  try { keys = Array.from(id.keys()); } catch (e) { return null; }
  if (keys.indexOf(key) === -1) return null;
  const value = id[key];
  return value === undefined ? null : value;
}
function clean(value) {
  if (typeof value === "number") return Math.round(value * 1e6) / 1e6;
  if (Array.isArray(value)) return value.map(clean);
  return value;
}
function socketValue(socket) {
  let value;
  try { value = socket.default_value; } catch (e) { return null; }
  if (typeof value === "number") return clean(value);
  if (typeof value === "boolean" || typeof value === "string") return value;
  try { return Array.from(value, clean); } catch (e) { return String(value); }
}
function probeObject(name) {
  const ob = D.objects.get(name);
  const mat = ob.material_slots[0].material;
  const nodes = [];
  const links = [];
  let surfaceSource = null;
  if (mat && mat.use_nodes && mat.node_tree) {
    for (const node of mat.node_tree.nodes) {
      const inputs = {};
      if (node.inputs) {
        for (const input of node.inputs) inputs[input.name] = socketValue(input);
      }
      nodes.push({ name: node.name, type: node.type, inputs: inputs });
    }
    nodes.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
    for (const link of mat.node_tree.links) {
      links.push(link.from_node.name + "." + link.from_socket.name + "->" +
        link.to_node.name + "." + link.to_socket.name);
      if (link.to_node.type === "OUTPUT_MATERIAL" && link.to_socket.name === "Surface") {
        surfaceSource = link.from_node.name;
      }
    }
    links.sort();
  }
  return {
    object: name,
    mesh: ob.data ? ob.data.name : null,
    material: mat ? mat.name : null,
    material_id: mat ? prop(mat, "bk_id") : null,
    metadata_sync: mat ? prop(mat, "bk_metadata_sync") : null,
    metadata_reason: mat ? prop(mat, "bk_metadata_reason") : null,
    graph_snapshot: !!(mat && typeof prop(mat, "bk_graph_snapshot") === "string"),
    nodes: nodes,
    links: links,
    surface_source: surfaceSource
  };
}
return {
  a: probeObject("WoodA"),
  b: probeObject("WoodB"),
  mesh_count: D.meshes.length,
  material_count: D.materials.length
};
JS
cat > "$WORK/wood_edit.js" <<'JS'
const ob = D.objects.get("WoodA");
const mat = ob.material_slots[0].material;
let grain = null;
for (const node of mat.node_tree.nodes) {
  if (node.name === "Pattern wood Grain") grain = node;
}
if (!grain) throw new Error("missing Pattern wood Grain node");
const socket = grain.inputs.get("Distortion");
if (!socket) throw new Error("missing Distortion input");
socket.default_value = 7.25;
return { material: mat.name, node: grain.name, distortion: socket.default_value };
JS
reset_session "$S_WOOD"
run_script "$S_WOOD" "$WORK/wood_setup.js" '{}' "$WORK/wood_setup.json"
run_material "$S_WOOD" '{"op":"create","part":"wood/a","slot":0,"faces":"all","name":"WoodMat","preset":"wood","pattern":{"type":"wood","distortion":1.5}}' "$WORK/wood_create.json"
run_script "$S_WOOD" "$WORK/wood_link.js" '{}' "$WORK/wood_link.json"
run_script "$S_WOOD" "$WORK/wood_probe.js" '{}' "$WORK/wood_probe_initial.json"
run_material "$S_WOOD" '{"op":"update","part":"wood/a","slot":0,"faces":"all","ior":1.6}' "$WORK/wood_unmodified_update.json"
run_script "$S_WOOD" "$WORK/wood_probe.js" '{}' "$WORK/wood_probe_unmodified.json"
ba --session "$S_WOOD" session.save --path "$WORK/wood_unmodified.blend" > "$WORK/wood_unmodified_save.json"
ba --session "$S_WOODU" session.open --path "$WORK/wood_unmodified.blend" > "$WORK/wood_unmodified_open.json"
run_script "$S_WOODU" "$WORK/wood_probe.js" '{}' "$WORK/wood_probe_unmodified_reopen.json"
run_material "$S_WOODU" '{"op":"update","part":"wood/a","slot":0,"faces":"all","ior":1.65}' "$WORK/wood_unmodified_reopen_update.json"
run_script "$S_WOODU" "$WORK/wood_probe.js" '{}' "$WORK/wood_probe_unmodified_reopen_after.json"
run_script "$S_WOOD" "$WORK/wood_edit.js" '{}' "$WORK/wood_edit.json"
run_script "$S_WOOD" "$WORK/wood_probe.js" '{}' "$WORK/wood_probe_edited.json"
run_material "$S_WOOD" '{"op":"update","part":"wood/a","slot":0,"faces":"all","ior":1.7}' "$WORK/wood_hand_update.json"
run_script "$S_WOOD" "$WORK/wood_probe.js" '{}' "$WORK/wood_probe_after_hand_update.json"
ba --session "$S_WOOD" session.save --path "$WORK/wood.blend" > "$WORK/wood_save.json"
close_session "$S_WOOD"
ba --session "$S_WOODR" session.open --path "$WORK/wood.blend" > "$WORK/wood_open.json"
run_script "$S_WOODR" "$WORK/wood_probe.js" '{}' "$WORK/wood_probe_reopen.json"
state_snapshot "$S_WOODR" "$WORK/wood_conflict_before.json"
expect_material_error "$S_WOODR" "wood_unproven_rebuild" '{"op":"update","part":"wood/a","slot":0,"faces":"all","effects":[{"type":"blend","amount":0.2}]}' BINDING_CONFLICT
state_snapshot "$S_WOODR" "$WORK/wood_conflict_after.json"
expect_material_error "$S_WOODR" "wood_connected_scalar" '{"op":"update","part":"wood/a","slot":0,"faces":"all","base_color":"#ff0000"}' BINDING_CONFLICT
state_snapshot "$S_WOODR" "$WORK/wood_conflict2_after.json"
run_material "$S_WOODR" '{"op":"update","part":"wood/a","slot":0,"faces":"all","pattern":{"type":"marble","scale_m":0.2,"distortion":3.0,"bump_strength":0.4,"bump_distance_m":0.002}}' "$WORK/wood_pattern_update.json"
run_script "$S_WOODR" "$WORK/wood_probe.js" '{}' "$WORK/wood_probe_pattern.json"
ba --session "$S_WOODR" session.save --path "$WORK/wood_pattern.blend" > "$WORK/wood_pattern_save.json"
close_session "$S_WOODR"
ba --session "$S_WOODP" session.open --path "$WORK/wood_pattern.blend" > "$WORK/wood_pattern_open.json"
run_script "$S_WOODP" "$WORK/wood_probe.js" '{}' "$WORK/wood_probe_pattern_reopen.json"

python3 - "$WORK" <<'PY'
import json, os, sys
w = sys.argv[1]

def res(name):
    with open(os.path.join(w, name)) as f:
        return json.load(f)

def near(a, b, tol=1e-5):
    return abs(float(a) - float(b)) <= tol

def values_equal(a, b):
    if isinstance(a, list) and isinstance(b, list):
        return len(a) == len(b) and all(values_equal(x, y) for x, y in zip(a, b))
    if isinstance(a, (int, float)) and isinstance(b, (int, float)):
        return near(a, b)
    return a == b

def graph_part(probe):
    return {
        "material": probe["material"],
        "material_id": probe["material_id"],
        "metadata_sync": probe["metadata_sync"],
        "metadata_reason": probe["metadata_reason"],
        "graph_snapshot": probe["graph_snapshot"],
        "nodes": probe["nodes"],
        "links": probe["links"],
        "surface_source": probe["surface_source"],
    }

def assert_graph_changed_only(p0, p1, allowed_bsdf_inputs):
    n0 = {n["name"]: n for n in p0["nodes"]}
    n1 = {n["name"]: n for n in p1["nodes"]}
    assert set(n0) == set(n1), (sorted(n0), sorted(n1))
    for name in n0:
        assert n0[name]["type"] == n1[name]["type"], name
        in0 = n0[name]["inputs"]
        in1 = n1[name]["inputs"]
        assert set(in0) == set(in1), name
        for key in in0:
            if name == "Principled BSDF" and key in allowed_bsdf_inputs:
                assert near(in1[key], allowed_bsdf_inputs[key]), (key, in1[key], allowed_bsdf_inputs[key])
            else:
                assert values_equal(in0[key], in1[key]), (name, key, in0[key], in1[key])
    assert p0["links"] == p1["links"], (p0["links"], p1["links"])

def node_input(probe, node_name, input_name):
    for node in probe["nodes"]:
        if node["name"] == node_name:
            return node["inputs"][input_name]
    raise AssertionError("missing node %s" % node_name)

wood_links = sorted([
    "Pattern wood Color Ramp.Color->Principled BSDF.Base Color",
    "Pattern wood Coordinates.Object->Pattern wood Mapping.Vector",
    "Pattern wood Grain.Factor->Pattern Bump.Height",
    "Pattern wood Grain.Factor->Pattern wood Color Ramp.Factor",
    "Pattern wood Mapping.Vector->Pattern wood Grain.Vector",
    "Pattern Bump.Normal->Principled BSDF.Normal",
    "Principled BSDF.BSDF->Material Output.Surface",
])
marble_links = sorted([
    "Pattern marble Color Ramp.Color->Principled BSDF.Base Color",
    "Pattern marble Coordinates.Object->Pattern marble Mapping.Vector",
    "Pattern marble Mapping.Vector->Pattern marble Noise.Vector",
    "Pattern marble Noise.Factor->Pattern Bump.Height",
    "Pattern marble Noise.Factor->Pattern marble Color Ramp.Factor",
    "Pattern Bump.Normal->Principled BSDF.Normal",
    "Principled BSDF.BSDF->Material Output.Surface",
])

create = res("wood_create.json.res")
assert create["ok"] is True and create["changed"] is True
assert create["derived"]["update_mode"] is None and create["metadata"]["status"] == "synced"
assert len(create["losses"]) == 1 and create["losses"][0]["kind"] == "procedural_shader_nodes"

initial = res("wood_probe_initial.json.res")
a0 = initial["a"]
b0 = initial["b"]
assert a0["links"] == wood_links and b0["links"] == wood_links, (a0["links"], b0["links"])
assert near(node_input(a0, "Pattern wood Grain", "Distortion"), 1.5)
assert a0["surface_source"] == "Principled BSDF" and a0["metadata_sync"] == "synced"

# Unmodified wood: scalar update isolates shared mesh/material and preserves
# every actual node link; only the requested unconnected IOR socket changes.
u1 = res("wood_unmodified_update.json.res")
assert u1["ok"] is True and u1["changed"] is True
assert u1["derived"]["update_mode"] == "in_place"
assert u1["derived"]["requested_scalars"] == ["ior"]
assert u1["metadata"]["status"] == "synced" and u1["metadata"]["synced"] is True
assert u1["metadata"]["live_graph_preserved"] is True
assert u1["cow"]["mesh_copied"] is True and u1["cow"]["material_copied"] is True
assert len(u1["losses"]) == 1 and u1["losses"][0]["kind"] == "procedural_shader_nodes"
unmodified = res("wood_probe_unmodified.json.res")
assert graph_part(unmodified["b"]) == graph_part(initial["b"]), "bystander graph changed after COW"
assert_graph_changed_only(a0, unmodified["a"], {"IOR": 1.6})
assert unmodified["a"]["material"] != a0["material"]
assert unmodified["a"]["links"] == wood_links
assert unmodified["a"]["metadata_sync"] == "synced"
assert near(node_input(unmodified["a"], "Pattern wood Grain", "Distortion"), 1.5)
unmodified_reopen = res("wood_probe_unmodified_reopen.json.res")
assert graph_part(unmodified_reopen["a"]) == graph_part(unmodified["a"])
assert graph_part(unmodified_reopen["b"]) == graph_part(initial["b"])
u1r = res("wood_unmodified_reopen_update.json.res")
assert u1r["ok"] is True and u1r["derived"]["update_mode"] == "in_place"
assert u1r["metadata"]["status"] == "synced" and u1r["metadata"]["synced"] is True
unmodified_reopen_after = res("wood_probe_unmodified_reopen_after.json.res")
assert_graph_changed_only(unmodified_reopen["a"], unmodified_reopen_after["a"], {"IOR": 1.65})
assert unmodified_reopen_after["a"]["links"] == wood_links
assert unmodified_reopen_after["a"]["metadata_sync"] == "synced"
assert graph_part(unmodified_reopen_after["b"]) == graph_part(initial["b"])

# Hand-edited wood Distortion: IOR-only update preserves the live graph and
# does not claim stale recorded metadata was synchronized.
edited = res("wood_edit.json.res")
assert near(edited["distortion"], 7.25)
edited_probe = res("wood_probe_edited.json.res")
assert near(node_input(edited_probe["a"], "Pattern wood Grain", "Distortion"), 7.25)
assert edited_probe["a"]["links"] == wood_links
assert graph_part(edited_probe["b"]) == graph_part(initial["b"])
u2 = res("wood_hand_update.json.res")
assert u2["ok"] is True and u2["changed"] is True
assert u2["derived"]["update_mode"] == "in_place"
assert u2["derived"]["requested_scalars"] == ["ior"]
assert u2["metadata"]["status"] == "stale" and u2["metadata"]["synced"] is False
assert u2["metadata"]["recorded_spec_complete"] is False
assert u2["metadata"]["live_graph_preserved"] is True
assert near(u2["spec"]["ior"], 1.7)
assert any(c["rule"] == "material.metadata_sync" and c["status"] == "warn" for c in u2["checks"])
assert len(u2["losses"]) == 1 and u2["losses"][0]["kind"] == "procedural_shader_nodes"
assert u2["cow"]["mesh_copied"] is False and u2["cow"]["material_copied"] is False
after_hand = res("wood_probe_after_hand_update.json.res")
assert_graph_changed_only(edited_probe["a"], after_hand["a"], {"IOR": 1.7})
assert near(node_input(after_hand["a"], "Pattern wood Grain", "Distortion"), 7.25)
assert after_hand["a"]["links"] == wood_links
assert after_hand["a"]["metadata_sync"] == "stale"
assert near(node_input(after_hand["a"], "Principled BSDF", "IOR"), 1.7)
assert graph_part(after_hand["b"]) == graph_part(initial["b"])

# Save/reopen keeps the hand-edited live values, links and honest metadata state.
reopen = res("wood_probe_reopen.json.res")
assert graph_part(reopen["a"]) == graph_part(after_hand["a"]), (graph_part(reopen["a"]), graph_part(after_hand["a"]))
assert graph_part(reopen["b"]) == graph_part(initial["b"])
assert near(node_input(reopen["a"], "Pattern wood Grain", "Distortion"), 7.25)
assert reopen["a"]["links"] == wood_links
assert reopen["a"]["metadata_sync"] == "stale"

# Unproven rebuilds and connected scalar writes reject before any clone/write.
unproven = res("err-wood_unproven_rebuild.json.res")
assert unproven["ok"] is False and unproven["changed"] is False
assert unproven["error"]["code"] == "BINDING_CONFLICT"
unproven_conflicts = unproven["error"]["details"]["conflicts"]
assert any(c["kind"] == "unpreserved_live_node_change" and c.get("node") == "Pattern wood Grain" and c.get("node_region") == "pattern"
           for c in unproven_conflicts), unproven_conflicts
connected = res("err-wood_connected_scalar.json.res")
assert connected["ok"] is False and connected["changed"] is False
assert connected["error"]["code"] == "BINDING_CONFLICT"
connected_conflicts = connected["error"]["details"]["conflicts"]
assert any(c["channel"] == "base_color" and c["kind"] == "requested_input_connected" for c in connected_conflicts), connected_conflicts
before_conf = res("wood_conflict_before.json.res")
assert before_conf == res("wood_conflict_after.json.res"), "unproven rebuild left a clone or write"
assert before_conf == res("wood_conflict2_after.json.res"), "connected scalar write left a clone or write"

# Explicit pattern replacement may rebuild the requested pattern region,
# updates metadata as synced, and leaves the bystander untouched.
pu = res("wood_pattern_update.json.res")
assert pu["ok"] is True and pu["changed"] is True
assert pu["derived"]["update_mode"] == "rebuild"
assert pu["metadata"]["status"] == "synced" and pu["metadata"]["synced"] is True
assert pu["spec"]["pattern"]["type"] == "marble"
assert near(pu["spec"]["pattern"]["scale_m"], 0.2)
assert near(pu["spec"]["pattern"]["distortion"], 3.0)
assert near(pu["spec"]["pattern"]["bump_strength"], 0.4)
assert near(pu["spec"]["pattern"]["bump_distance_m"], 0.002)
assert len(pu["losses"]) == 1 and pu["losses"][0]["kind"] == "procedural_shader_nodes"
pattern_probe = res("wood_probe_pattern.json.res")
ap = pattern_probe["a"]
assert ap["links"] == marble_links, ap["links"]
assert near(node_input(ap, "Pattern marble Noise", "Distortion"), 3.0)
assert values_equal(node_input(ap, "Pattern marble Mapping", "Scale"), [5.0, 5.0, 5.0])
assert near(node_input(ap, "Pattern Bump", "Strength"), 0.4)
assert near(node_input(ap, "Pattern Bump", "Distance"), 0.002)
assert ap["metadata_sync"] == "synced" and ap["graph_snapshot"] is True
assert graph_part(pattern_probe["b"]) == graph_part(initial["b"])
pattern_reopen = res("wood_probe_pattern_reopen.json.res")
assert graph_part(pattern_reopen["a"]) == graph_part(ap)
assert graph_part(pattern_reopen["b"]) == graph_part(initial["b"])
assert pattern_reopen["a"]["links"] == marble_links
assert near(node_input(pattern_reopen["a"], "Pattern marble Noise", "Distortion"), 3.0)
print("ok: scalar updates preserve live links/values, reject unsafe rebuilds pre-write, and explicit pattern replacement syncs metadata")
PY

# ---------------------------------------------------------------------------
# 2. PBR channels, presets, patterns, effects, inspect and validation
# ---------------------------------------------------------------------------
log "2. PBR channels, presets, patterns, effects, inspect and validation"
cat > "$WORK/pbr_setup.js" <<'JS'
function addCube(name, id, loc, uvs) {
  const me = D.meshes.new(name + "Mesh");
  me.from_pydata(
    [[-.2,-.2,-.2],[.2,-.2,-.2],[.2,.2,-.2],[-.2,.2,-.2],[-.2,-.2,.2],[.2,-.2,.2],[.2,.2,.2],[-.2,.2,.2]],
    [],
    [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]
  );
  me.update();
  for (const uvName of uvs) me.uv_layers.new({ name: uvName });
  const ob = D.objects.new(name, me);
  C.scene.collection.objects.link(ob);
  ob.location = loc;
  ob["bk_id"] = id;
  return ob;
}
addCube("PbrFull", "pbr/full", [0, 0, 0], ["UVMap", "DetailUV"]);
addCube("PbrPlain", "pbr/plain", [1, 0, 0], ["UVMap"]);
addCube("PbrNoUv", "pbr/nouv", [2, 0, 0], []);
addCube("PbrFirst", "pbr/first", [3, 0, 0], ["UVMap"]);
addCube("Dup1", "pbr/dup", [4, 0, 0], ["UVMap"]);
addCube("Dup2", "pbr/dup", [5, 0, 0], ["UVMap"]);
const cap = addCube("PbrCapture", "pbr/capture", [6, 0, 0], ["UVMap"]);
addCube("PbrMerge", "pbr/merge", [7, 0, 0], ["UVMap"]);
const cm = D.materials.new("CaptureMat");
cm.use_nodes = true;
const cb = cm.node_tree.nodes.get("Principled BSDF");
cb.inputs.get("Base Color").default_value = [0.5, 0.1, 0.05, 1];
cb.inputs.get("Roughness").default_value = 0.25;
const noise = cm.node_tree.nodes.new("ShaderNodeTexNoise");
cm.node_tree.links.new(noise.outputs.get("Color"), cb.inputs.get("Base Color"));
cap.data.materials.append(cm);
return { ok: true, objects: Array.from(C.scene.objects).length };
JS
reset_session "$S_PBR"
run_script "$S_PBR" "$WORK/pbr_setup.js" '{}' "$WORK/pbr_setup.json"

# Complex PBR material with every channel, packed ORM, +Y normal, alpha and all effects.
jq -nc --arg d "$TEX" '{
  op:"create", part:"pbr/full", slot:0, faces:"all", name:"ComplexFull",
  base_color:"#8B5A2B", metallic:0.25, roughness:0.45, ior:1.47, alpha:0.9,
  specular:0.4, transmission:0.1, coat:0.2, coat_roughness:0.1, sheen:0.15,
  sheen_roughness:0.35, subsurface:0.05, subsurface_scale_m:0.003,
  subsurface_radius:[1,0.3,0.15], emission_color:"#ffcc88", emission_strength:0.4, anisotropic:0.3,
  textures:{
    base_color:{path:($d+"/albedo_base.png"), uv:"UVMap", interpolation:"Linear", extension:"REPEAT",
      mapping:{location:[0.1,0.2,0], rotation_deg:[0,0,30], scale:[2,2,1]}},
    metallic:{path:($d+"/orm.png"), channel:"b"},
    roughness:{path:($d+"/orm.png"), channel:"g"},
    ao:{path:($d+"/orm.png"), channel:"r"},
    normal:{path:($d+"/normal.png"), uv:"DetailUV", strength:0.75, convention:"+Y"},
    emission:{path:($d+"/emission.png"), uv:"UVMap"},
    alpha:{path:($d+"/alpha.png"), uv:"UVMap", channel:"a"},
    height:{path:($d+"/height.png"), uv:"UVMap", strength:0.35, distance_m:0.0015}
  },
  effects:[
    {type:"blend", color:"#336699", amount:0.2, mode:"multiply", scale_m:0.1, detail:2},
    {type:"scratches", color:"#d0d0d0", amount:0.3, scale_m:0.08, depth_m:0.0005, roughness:0.65, direction:"X"},
    {type:"edge_wear", color:"#d6cec0", amount:0.4, scale_m:0.06, depth_m:0.0003, roughness:0.7},
    {type:"rust", color:"#8a3b16", dark_color:"#4e2410", amount:0.2, scale_m:0.05, depth_m:0.0008, roughness:0.85, metallic:0},
    {type:"dirt", color:"#2a2118", amount:0.25, scale_m:0.05, depth_m:0.0004, ao_distance_m:0.05, roughness:0.85}
  ]
}' > "$WORK/pbr_full.json"
run_material "$S_PBR" "$(cat "$WORK/pbr_full.json")" "$WORK/pbr_full.json.out"

state_snapshot "$S_PBR" "$WORK/pbr_state_pre_inspect.json"
run_material "$S_PBR" '{"op":"inspect","part":"pbr/full"}' "$WORK/pbr_inspect_full.json"
run_material "$S_PBR" '{"op":"inspect","part":"pbr/full","slot":0}' "$WORK/pbr_inspect_slot0.json"
state_snapshot "$S_PBR" "$WORK/pbr_state_post_inspect.json"

python3 - "$WORK" <<'PY'
import json, os, sys
w = sys.argv[1]
tex = os.path.join(w, "tex")

def res(name):
    with open(os.path.join(w, name)) as f:
        return json.load(f)

def near(a, b, tol=1e-4):
    return abs(float(a) - float(b)) <= tol

def vnear(a, b, tol=1e-4):
    return len(a) == len(b) and all(near(x, y, tol) for x, y in zip(a, b))

r = res("pbr_full.json.out.res")
assert r["ok"] is True and r["changed"] is True and r["operation"] == "create"
assert r["params"]["name"] == "ComplexFull"
assert r["params"]["preset"] is None
assert sorted(r["params"]["textures"]) == sorted(["base_color", "metallic", "roughness", "ao", "normal", "emission", "alpha", "height"]), r["params"]["textures"]
assert r["params"]["pattern"] is None
assert r["params"]["effects"] == ["blend", "scratches", "edge_wear", "rust", "dirt"]
spec = r["spec"]
assert vnear(spec["base_color"], [139 / 255, 90 / 255, 43 / 255], 1e-6)
assert near(spec["roughness"], 0.45) and near(spec["metallic"], 0.25) and near(spec["ior"], 1.47)
assert near(spec["alpha"], 0.9) and near(spec["transmission"], 0.1) and near(spec["coat"], 0.2)
assert near(spec["sheen"], 0.15) and near(spec["subsurface"], 0.05)
assert near(spec["subsurface_scale_m"], 0.003)
assert vnear(spec["subsurface_radius"], [1, 0.3, 0.15], 1e-6)
assert near(spec["emission_strength"], 0.4) and near(spec["anisotropic"], 0.3)
assert vnear(spec["emission_color"], [1, 204 / 255, 136 / 255], 1e-6)
assert spec["textures"]["base_color"]["uv"] == "UVMap"
assert spec["textures"]["base_color"]["colorspace"] == "sRGB"
assert spec["textures"]["normal"]["colorspace"] == "Non-Color"
assert spec["textures"]["normal"]["convention"] == "+Y"
assert spec["textures"]["normal"]["uv"] == "DetailUV"
assert spec["textures"]["alpha"]["channel"] == "a"
assert spec["textures"]["ao"]["channel"] == "r"
assert spec["textures"]["height"]["distance_m"] > 0
mat = r["material"]
assert mat["name"] == "ComplexFull" and mat["bk_id"] == "baku-kit/material/v1/material/ComplexFull"
assert mat["preset"] == "custom" and mat["normal_convention"] == "OpenGL +Y"
assert mat["normal_map"]["space"] == "TANGENT" and mat["normal_map"]["uv_map"] == "DetailUV"
assert mat["normal_map"]["convention"] == "+Y"
assert "UVMap" in mat["texture_uvs"] and "DetailUV" in mat["texture_uvs"]
images = {i["name"]: i for i in mat["images"]}
expect = {
    "albedo_base.png": ("sRGB", "STRAIGHT"),
    "orm.png": ("Non-Color", "CHANNEL_PACKED"),
    "normal.png": ("Non-Color", "STRAIGHT"),
    "emission.png": ("sRGB", "STRAIGHT"),
    "alpha.png": ("Non-Color", "CHANNEL_PACKED"),
    "height.png": ("Non-Color", "STRAIGHT"),
}
for name, (cs, am) in expect.items():
    assert name in images, (name, images.keys())
    assert images[name]["colorspace"] == cs, (name, images[name])
    assert images[name]["alpha_mode"] == am, (name, images[name])
    assert images[name]["size"] == [16, 16] and images[name]["missing"] is False
orm = mat["packed"][os.path.join(tex, "orm.png")]
assert orm["colorspace"] == "Non-Color" and orm["alpha_mode"] == "CHANNEL_PACKED"
assert orm["channels"]["r"] == ["ao"]
assert orm["channels"]["g"] == ["roughness"]
assert orm["channels"]["b"] == ["metallic"]
assert mat["alpha"]["source"] == "texture" and mat["alpha"]["channel"] == "a"
assert mat["alpha"]["alpha_mode"] == "CHANNEL_PACKED"
assert mat["alpha"]["path"].endswith("/alpha.png")
assert near(mat["pbr"]["roughness"]["value"], 0.45)
assert near(mat["pbr"]["metallic"]["value"], 0.25)
assert mat["pbr"]["base_color"]["srgb"] is not None
node_types = set(mat["node_types"])
for t in ["BSDF_PRINCIPLED", "OUTPUT_MATERIAL", "TEX_IMAGE", "UVMAP", "NORMAL_MAP",
          "SEPARATE_COLOR", "BUMP", "MIX_RGB", "VALTORGB", "MATH", "MAP_RANGE",
          "TEX_NOISE", "NEW_GEOMETRY", "AMBIENT_OCCLUSION", "COMBINE_COLOR", "MAPPING"]:
    assert t in node_types, (t, node_types)
assert len(r["losses"]) == 1 and r["losses"][0]["kind"] == "procedural_shader_nodes"
assert r["losses"][0]["format"] == "glb" and "bake" in r["losses"][0]["detail"]
rules = [(c["rule"], c["status"]) for c in r["checks"]]
assert sum(1 for rule, status in rules if rule == "material.texture_colorspace" and status == "pass") == 8
assert ("material.normal_convention", "pass") in rules
assert ("material.uv_layers", "pass") in rules
assert ("material.slot_assignment", "pass") in rules
assert ("material.copy_on_write", "pass") in rules
assert ("material.procedural_fidelity", "warn") in rules
assert r["writes"]["materials"] == ["ComplexFull"]
assert r["writes"]["meshes"] == ["PbrFullMesh"]
assert len(r["writes"]["images"]) == 6

# Inspect is read-only and reports the same channels, packed map, normal and losses.
assert res("pbr_state_pre_inspect.json.res") == res("pbr_state_post_inspect.json.res"), "inspect mutated scene"
ins = res("pbr_inspect_full.json.res")
assert ins["ok"] is True and ins["changed"] is False and ins["read_only"] is True
assert ins["operation"] == "inspect" and ins["counts"]["slots"] == 1 and ins["counts"]["faces"] == 6
assert ins["slots"][0]["link"] == "DATA" and ins["slots"][0]["material"] == "ComplexFull"
assert ins["slots"][0]["face_count"] == 6
im = ins["materials"][0]
assert im["name"] == "ComplexFull" and im["normal_map"]["space"] == "TANGENT"
assert im["packed"][os.path.join(tex, "orm.png")]["channels"]["r"] == ["ao"]
assert im["alpha"]["source"] == "texture" and im["alpha"]["linked"] is True
assert len(ins["losses"]) == 1 and ins["losses"][0]["kind"] == "procedural_shader_nodes"
assert any(c["rule"] == "material.texture_dependency" and c["status"] == "pass" for c in ins["checks"])
assert any(c["rule"] == "material.normal_convention" and c["status"] == "pass" for c in ins["checks"])
slot0 = res("pbr_inspect_slot0.json.res")
assert slot0["slot_filter"] == 0 and slot0["counts"]["slots"] == 1 and slot0["counts"]["total_slots"] == 1
print("ok: complex PBR channels, packed ORM, +Y normal, alpha, effects, inspect read-only")
PY

# Base-colour alpha and all eight presets on pbr/plain.
jq -nc --arg d "$TEX" '{
  op:"create", part:"pbr/plain", slot:0, faces:"all", name:"AlphaColor", base_color:"#cc6633",
  textures:{ base_color:{path:($d+"/albedo_alpha.png"), uv:"UVMap", alpha:true} }
}' > "$WORK/pbr_alpha.json"
run_material "$S_PBR" "$(cat "$WORK/pbr_alpha.json")" "$WORK/pbr_alpha.json.out"
jq -nc --arg d "$TEX" '{
  op:"create", part:"pbr/merge", slot:0, faces:"all", name:"MergeColor", base_color:"#cc6633",
  textures:{ base_color:{path:($d+"/albedo_alpha.png"), uv:"UVMap", alpha:true} }
}' > "$WORK/pbr_merge_seed.json"
run_material "$S_PBR" "$(cat "$WORK/pbr_merge_seed.json")" "$WORK/pbr_merge_seed.json.out"

PRESET_IDX=0
for preset in wood metal glass plastic stone fabric skin eyes; do
  slot=$((PRESET_IDX + 1))
  jq -nc --arg preset "$preset" --argjson slot "$slot" --arg name "Preset_$preset" '{
    op:"create", part:"pbr/plain", slot:$slot, faces:[($slot % 6)], name:$name, preset:$preset
  }' > "$WORK/preset_$preset.json"
  run_material "$S_PBR" "$(cat "$WORK/preset_$preset.json")" "$WORK/preset_$preset.json.out"
  PRESET_IDX=$((PRESET_IDX + 1))
done

# All eight procedural pattern types on pbr/full.
PATTERN_IDX=0
for pat in wood marble brushed weave checker noise voronoi gradient; do
  slot=$((PATTERN_IDX + 1))
  if [[ "$pat" == "wood" ]]; then
    jq -nc --argjson slot "$slot" --arg name "Pattern_$pat" '{
      op:"create", part:"pbr/full", slot:$slot, faces:[($slot % 6)], name:$name,
      pattern:{type:"wood", colors:["#112233","#445566"], scale_m:0.2, detail:2, distortion:1.5,
        direction:"Z", contrast:0.4, rotation_deg:[0,0,15], bump_strength:0.2, bump_distance_m:0.0005}
    }' > "$WORK/pattern_$pat.json"
  else
    jq -nc --argjson slot "$slot" --arg name "Pattern_$pat" --arg pat "$pat" '{
      op:"create", part:"pbr/full", slot:$slot, faces:[($slot % 6)], name:$name,
      pattern:{type:$pat}
    }' > "$WORK/pattern_$pat.json"
  fi
  run_material "$S_PBR" "$(cat "$WORK/pattern_$pat.json")" "$WORK/pattern_$pat.json.out"
  PATTERN_IDX=$((PATTERN_IDX + 1))
done

# Blend modes and individual procedural effects on remaining pbr/full slots.
BLEND_IDX=0
for mode in mix multiply add screen; do
  slot=$((9 + BLEND_IDX))
  jq -nc --argjson slot "$slot" --arg mode "$mode" --arg name "Blend_$mode" '{
    op:"create", part:"pbr/full", slot:$slot, faces:[($slot % 6)], name:$name, base_color:"#777777",
    effects:[{type:"blend", color:"#336699", amount:0.3, mode:$mode, scale_m:0.1, detail:2}]
  }' > "$WORK/blend_$mode.json"
  run_material "$S_PBR" "$(cat "$WORK/blend_$mode.json")" "$WORK/blend_$mode.json.out"
  BLEND_IDX=$((BLEND_IDX + 1))
done
EFFECT_IDX=0
for eff in scratches edge_wear rust dirt; do
  slot=$((13 + EFFECT_IDX))
  jq -nc --argjson slot "$slot" --arg eff "$eff" --arg name "Effect_$eff" '{
    op:"create", part:"pbr/full", slot:$slot, faces:[($slot % 6)], name:$name, base_color:"#8899aa",
    effects:[{type:$eff, amount:0.3, scale_m:0.05}]
  }' > "$WORK/effect_$eff.json"
  run_material "$S_PBR" "$(cat "$WORK/effect_$eff.json")" "$WORK/effect_$eff.json.out"
  EFFECT_IDX=$((EFFECT_IDX + 1))
done

run_code "$S_PBR" 'const out={}; for (const n of ["Blend_mix","Blend_multiply","Blend_add","Blend_screen"]) { const m=D.materials.get(n); const vals=[]; for (const node of m.node_tree.nodes) if (node.type === "MIX_RGB") vals.push(node.blend_type); out[n]=vals; } return out;' "$WORK/blend_modes.json"

# Update merging stored spec and fallback capture of a hand-built material.
run_material "$S_PBR" '{"op":"update","part":"pbr/merge","slot":0,"faces":"all","roughness":0.75}' "$WORK/pbr_merge.json.out"
run_material "$S_PBR" '{"op":"update","part":"pbr/capture","slot":0,"faces":"all","roughness":0.65}' "$WORK/pbr_capture.json.out"

python3 - "$WORK" <<'PY'
import json, os, sys
w = sys.argv[1]

def res(name):
    with open(os.path.join(w, name)) as f:
        return json.load(f)

def near(a, b, tol=1e-3):
    return abs(float(a) - float(b)) <= tol

alpha = res("pbr_alpha.json.out.res")
assert alpha["ok"] is True and alpha["changed"] is True
assert alpha["spec"]["textures"]["base_color"]["alpha"] is True
assert alpha["spec"]["textures"]["base_color"]["alpha_mode"] == "STRAIGHT"
assert alpha["material"]["alpha"]["source"] == "base_color_alpha"
assert alpha["material"]["alpha"]["alpha_mode"] == "STRAIGHT"
assert alpha["material"]["alpha"]["linked"] is True
assert alpha["material"]["alpha"]["path_resolved"].endswith("/albedo_alpha.png")
assert alpha["losses"] == [], alpha["losses"]
aimg = {i["name"]: i for i in alpha["material"]["images"]}
assert aimg["albedo_alpha.png"]["colorspace"] == "sRGB" and aimg["albedo_alpha.png"]["alpha_mode"] == "STRAIGHT"

expect_presets = {
    "wood": dict(pattern="wood", rough=0.55, metal=0.0, trans=0.0, sheen=0.0, sss=0.0, coat=0.0, ior=1.5, loss=1),
    "metal": dict(pattern="brushed", rough=0.28, metal=1.0, trans=0.0, sheen=0.0, sss=0.0, coat=0.0, ior=1.5, loss=1),
    "glass": dict(pattern=None, rough=0.03, metal=0.0, trans=1.0, sheen=0.0, sss=0.0, coat=0.0, ior=1.45, loss=0),
    "plastic": dict(pattern=None, rough=0.32, metal=0.0, trans=0.0, sheen=0.0, sss=0.0, coat=0.25, ior=1.5, loss=0),
    "stone": dict(pattern="marble", rough=0.85, metal=0.0, trans=0.0, sheen=0.0, sss=0.0, coat=0.0, ior=1.5, loss=1),
    "fabric": dict(pattern="weave", rough=0.9, metal=0.0, trans=0.0, sheen=0.6, sss=0.0, coat=0.0, ior=1.5, loss=1),
    "skin": dict(pattern="noise", rough=0.45, metal=0.0, trans=0.0, sheen=0.0, sss=0.35, coat=0.0, ior=1.4, loss=1),
    "eyes": dict(pattern="voronoi", rough=0.12, metal=0.0, trans=0.0, sheen=0.0, sss=0.0, coat=1.0, ior=1.4, loss=1),
}
for preset, want in expect_presets.items():
    r = res("preset_%s.json.out.res" % preset)
    assert r["ok"] is True and r["changed"] is True and r["operation"] == "create", preset
    assert r["params"]["preset"] == preset and r["params"]["name"] == "Preset_" + preset
    assert r["params"]["pattern"] == want["pattern"], (preset, r["params"]["pattern"])
    pbr = r["material"]["pbr"]
    assert near(pbr["roughness"]["value"], want["rough"], 1e-3), (preset, pbr["roughness"])
    assert near(pbr["metallic"]["value"], want["metal"], 1e-3)
    assert near(pbr["transmission"]["value"], want["trans"], 1e-3)
    assert near(pbr["sheen"]["value"], want["sheen"], 1e-3)
    assert near(pbr["subsurface"]["value"], want["sss"], 1e-3)
    assert near(pbr["coat"]["value"], want["coat"], 1e-3)
    assert near(pbr["ior"]["value"], want["ior"], 1e-3)
    if preset == "skin":
        assert near(r["spec"]["subsurface_scale_m"], 0.004, 1e-6)
    if want["pattern"] is None:
        assert r["losses"] == [], (preset, r["losses"])
        assert r["material"]["node_types"] == ["BSDF_PRINCIPLED", "OUTPUT_MATERIAL"], r["material"]["node_types"]
    else:
        assert len(r["losses"]) == 1 and r["losses"][0]["kind"] == "procedural_shader_nodes", preset
        assert r["spec"]["pattern"]["type"] == want["pattern"]
        assert r["material"]["node_types"] != ["BSDF_PRINCIPLED", "OUTPUT_MATERIAL"]
    # Presets must not be a generic default gray material.
    base = r["spec"]["base_color"]
    assert not (abs(base[0] - 0.8) < 1e-4 and abs(base[1] - 0.8) < 1e-4 and abs(base[2] - 0.8) < 1e-4), preset
assert res("preset_plastic.json.out.res")["spec"]["base_color"][0] > 0.7
assert res("preset_glass.json.out.res")["spec"]["textures"] == {}

pattern_defaults = {
    "wood": 0.2, "marble": 0.35, "brushed": 0.15, "weave": 0.012,
    "checker": 0.1, "noise": 0.1, "voronoi": 0.04, "gradient": 0.5,
}
pattern_nodes = {
    "wood": "TEX_WAVE", "marble": "TEX_NOISE", "brushed": "TEX_NOISE", "weave": "TEX_WAVE",
    "checker": "TEX_CHECKER", "noise": "TEX_NOISE", "voronoi": "TEX_VORONOI", "gradient": "TEX_GRADIENT",
}
for pat, scale in pattern_defaults.items():
    r = res("pattern_%s.json.out.res" % pat)
    assert r["ok"] is True and r["params"]["pattern"] == pat, (pat, r)
    assert near(r["spec"]["pattern"]["scale_m"], scale, 1e-6), (pat, r["spec"]["pattern"]["scale_m"], scale)
    assert len(r["losses"]) == 1 and r["losses"][0]["kind"] == "procedural_shader_nodes", pat
    assert pattern_nodes[pat] in r["material"]["node_types"], (pat, r["material"]["node_types"])
    assert any(c["rule"] == "material.procedural_fidelity" and c["status"] == "warn" for c in r["checks"])
wood = res("pattern_wood.json.out.res")
wp = wood["spec"]["pattern"]
assert wp["type"] == "wood"
assert len(wp["colors"]) == 2 and near(wp["colors"][0][0], 0x11 / 255, 1e-6)
assert near(wp["scale_m"], 0.2) and wp["detail"] == 2 and near(wp["distortion"], 1.5)
assert wp["direction"] == "Z" and near(wp["contrast"], 0.4)
assert list(map(lambda x: round(x, 5), wp["rotation_deg"])) == [0, 0, 15]
assert near(wp["bump_strength"], 0.2) and near(wp["bump_distance_m"], 0.0005)

modes = res("blend_modes.json.res")
assert modes["Blend_mix"] == ["MIX"], modes
assert modes["Blend_multiply"] == ["MULTIPLY"], modes
assert modes["Blend_add"] == ["ADD"], modes
assert modes["Blend_screen"] == ["SCREEN"], modes
for mode in ("mix", "multiply", "add", "screen"):
    r = res("blend_%s.json.out.res" % mode)
    assert r["ok"] is True and r["params"]["effects"] == ["blend"]
    assert len(r["losses"]) == 1 and r["losses"][0]["kind"] == "procedural_shader_nodes"
effect_nodes = {
    "scratches": ["TEX_NOISE", "MIX_RGB", "BUMP", "VALTORGB"],
    "edge_wear": ["NEW_GEOMETRY", "TEX_NOISE", "BUMP", "MAP_RANGE"],
    "rust": ["TEX_NOISE", "VALTORGB", "MIX_RGB", "BUMP"],
    "dirt": ["AMBIENT_OCCLUSION", "TEX_NOISE", "MIX_RGB", "BUMP"],
}
for eff, needed in effect_nodes.items():
    r = res("effect_%s.json.out.res" % eff)
    assert r["ok"] is True and r["params"]["effects"] == [eff], (eff, r)
    types = set(r["material"]["node_types"])
    for n in needed:
        assert n in types, (eff, n, types)
    assert len(r["losses"]) == 1 and r["losses"][0]["kind"] == "procedural_shader_nodes"

# Update preserves stored spec and texturing when only roughness is overridden.
m = res("pbr_merge.json.out.res")
assert m["ok"] is True and m["changed"] is True and m["cow"]["material_copied"] is False
assert m["cow"]["mesh_copied"] is False and m["slot"]["material"] == "MergeColor"
assert m["spec"]["textures"]["base_color"]["path"].endswith("/albedo_alpha.png")
assert m["spec"]["textures"]["base_color"]["alpha"] is True
assert near(m["spec"]["roughness"], 0.75)
assert m["material"]["alpha"]["source"] == "base_color_alpha"
assert len(m["material"]["images"]) == 1 and m["losses"] == []

# Scalar update on a hand-built material writes only the unconnected input and
# preserves unrequested nodes; metadata is honestly reported as unverified.
c = res("pbr_capture.json.out.res")
assert c["ok"] is True and c["changed"] is True
assert c["cow"]["material_copied"] is False and c["cow"]["mesh_copied"] is False
assert c["slot"]["material"] == "CaptureMat"
assert near(c["spec"]["roughness"], 0.65)
assert near(c["spec"]["base_color"][0], 0.735357, 1e-4)
assert near(c["spec"]["base_color"][1], 0.349191, 1e-4)
assert near(c["spec"]["base_color"][2], 0.2478005, 1e-4)
assert c["derived"]["update_mode"] == "in_place"
assert c["derived"]["requested_scalars"] == ["roughness"]
assert c["metadata"]["status"] == "unverified" and c["metadata"]["synced"] is False
assert c["metadata"]["live_graph_preserved"] is True
assert any(l["kind"] == "procedural_shader_nodes" and "TEX_NOISE" in l["detail"] for l in c["losses"]), c["losses"]
assert c["material"]["node_types"] == ["BSDF_PRINCIPLED", "OUTPUT_MATERIAL", "TEX_NOISE"]
print("ok: base alpha, all presets, all patterns, blend modes, individual effects, update merge/capture")
PY

# Validation failures: every case returns a structured envelope and leaves zero residue.
log "2b. Validation failures leave the scene and images untouched"
state_snapshot "$S_PBR" "$WORK/pbr_err_before.json"
EXPECT_ERRORS=0
err() {
  local name="$1" code="$2" params="$3"
  expect_material_error "$S_PBR" "$name" "$params" "$code"
  EXPECT_ERRORS=$((EXPECT_ERRORS + 1))
}
err missing_op INVALID_PARAMS '{"part":"pbr/full"}'
err op_type INVALID_OPTION '{"op":7,"part":"pbr/full"}'
err bad_op UNSUPPORTED_OPERATION '{"op":"warp","part":"pbr/full"}'
err unknown_key INVALID_PARAMS '{"op":"create","part":"pbr/full","slot":17,"faces":"all","name":"X","extra":1}'
err missing_part INVALID_TARGET '{"op":"create","slot":17,"faces":"all"}'
err empty_part INVALID_TARGET '{"op":"create","part":"","slot":17,"faces":"all"}'
err missing_target TARGET_NOT_FOUND '{"op":"create","part":"pbr/missing","slot":0,"faces":"all","name":"X"}'
err duplicate_id DUPLICATE_TARGET_ID '{"op":"create","part":"pbr/dup","slot":0,"faces":"all","name":"DupX"}'
err missing_slot INVALID_PARAMS '{"op":"create","part":"pbr/full","faces":"all","name":"X"}'
err negative_slot INVALID_OPTION '{"op":"create","part":"pbr/full","slot":-1,"faces":"all","name":"X"}'
err float_slot INVALID_OPTION '{"op":"create","part":"pbr/full","slot":1.5,"faces":"all","name":"X"}'
err missing_faces INVALID_PARAMS '{"op":"create","part":"pbr/full","slot":17,"name":"X"}'
err empty_faces EMPTY_FACE_SCOPE '{"op":"create","part":"pbr/full","slot":17,"faces":[],"name":"X"}'
err faces_range FACES_OUT_OF_RANGE '{"op":"create","part":"pbr/full","slot":17,"faces":[99],"name":"X"}'
err faces_dupe INVALID_OPTION '{"op":"create","part":"pbr/full","slot":17,"faces":[0,0],"name":"X"}'
err faces_kind INVALID_OPTION '{"op":"create","part":"pbr/full","slot":17,"faces":{"by":"normal"},"name":"X"}'
err region_order INVALID_OPTION '{"op":"create","part":"pbr/full","slot":17,"faces":{"by":"region","min":[1,1,1],"max":[0,0,0]},"name":"X"}'
err region_empty EMPTY_FACE_SCOPE '{"op":"create","part":"pbr/full","slot":17,"faces":{"by":"region","min":[9,9,9],"max":[10,10,10]},"name":"X"}'
err first_slot_subset INVALID_OPTION '{"op":"create","part":"pbr/first","slot":0,"faces":[0],"name":"X"}'
err slot_occupied SLOT_OCCUPIED '{"op":"create","part":"pbr/full","slot":0,"faces":"all","name":"X"}'
err slot_gap SLOT_OUT_OF_RANGE '{"op":"create","part":"pbr/full","slot":25,"faces":"all","name":"X"}'
err update_slot_range SLOT_OUT_OF_RANGE '{"op":"update","part":"pbr/full","slot":99,"faces":"all","roughness":0.4}'
err update_scope FACE_SCOPE_MISMATCH '{"op":"update","part":"pbr/full","slot":0,"faces":[0],"roughness":0.4}'
err assign_slot_range SLOT_OUT_OF_RANGE '{"op":"assign","part":"pbr/full","slot":99,"faces":[0]}'
err empty_name INVALID_OPTION '{"op":"create","part":"pbr/full","slot":17,"faces":[0],"name":""}'
err long_name INVALID_OPTION '{"op":"create","part":"pbr/full","slot":17,"faces":[0],"name":"0123456789012345678901234567890123456789012345678901234567890123"}'
err name_collision COLLISION '{"op":"create","part":"pbr/full","slot":17,"faces":[0],"name":"ComplexFull"}'
err preset_type INVALID_OPTION '{"op":"create","part":"pbr/full","slot":17,"faces":"all","name":"X","preset":5}'
err preset_bad UNSUPPORTED_PRESET '{"op":"create","part":"pbr/full","slot":17,"faces":"all","name":"X","preset":"gold"}'
err pattern_bad UNSUPPORTED_PATTERN '{"op":"create","part":"pbr/full","slot":17,"faces":"all","name":"X","pattern":{"type":"spiral"}}'
err pattern_key INVALID_PARAMS '{"op":"create","part":"pbr/full","slot":17,"faces":"all","name":"X","pattern":{"type":"wood","extra":1}}'
err pattern_scale INVALID_OPTION '{"op":"create","part":"pbr/full","slot":17,"faces":"all","name":"X","pattern":{"type":"wood","scale_m":0}}'
err pattern_conflict INVALID_OPTION "{\"op\":\"create\",\"part\":\"pbr/full\",\"slot\":17,\"faces\":\"all\",\"name\":\"X\",\"pattern\":{\"type\":\"wood\"},\"textures\":{\"base_color\":{\"path\":\"$TEX/albedo_base.png\"}}}"
err effects_type INVALID_OPTION '{"op":"create","part":"pbr/full","slot":17,"faces":"all","name":"X","effects":"scratches"}'
err effects_many INVALID_OPTION '{"op":"create","part":"pbr/full","slot":17,"faces":"all","name":"X","effects":[{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}]}'
err effect_bad UNSUPPORTED_EFFECT '{"op":"create","part":"pbr/full","slot":17,"faces":"all","name":"X","effects":[{"type":"melt"}]}'
err effect_key INVALID_PARAMS '{"op":"create","part":"pbr/full","slot":17,"faces":"all","name":"X","effects":[{"type":"blend","extra":1}]}'
err effect_mode INVALID_OPTION '{"op":"create","part":"pbr/full","slot":17,"faces":"all","name":"X","effects":[{"type":"blend","mode":"xor"}]}'
err effect_amount INVALID_OPTION '{"op":"create","part":"pbr/full","slot":17,"faces":"all","name":"X","effects":[{"type":"rust","amount":1.5}]}'
err effect_depth INVALID_OPTION '{"op":"create","part":"pbr/full","slot":17,"faces":"all","name":"X","effects":[{"type":"scratches","depth_m":-1}]}'
err tex_relative INVALID_TEXTURE_PATH '{"op":"create","part":"pbr/full","slot":17,"faces":"all","name":"X","textures":{"base_color":{"path":"albedo_base.png"}}}'
err tex_missing TEXTURE_LOAD_FAILED "{\"op\":\"create\",\"part\":\"pbr/full\",\"slot\":17,\"faces\":\"all\",\"name\":\"X\",\"textures\":{\"base_color\":{\"path\":\"$TEX/missing.png\"}}}"
err tex_interp INVALID_OPTION "{\"op\":\"create\",\"part\":\"pbr/full\",\"slot\":17,\"faces\":\"all\",\"name\":\"X\",\"textures\":{\"base_color\":{\"path\":\"$TEX/albedo_base.png\",\"interpolation\":\"Nearest\"}}}"
err tex_ext INVALID_OPTION "{\"op\":\"create\",\"part\":\"pbr/full\",\"slot\":17,\"faces\":\"all\",\"name\":\"X\",\"textures\":{\"base_color\":{\"path\":\"$TEX/albedo_base.png\",\"extension\":\"CLAMP\"}}}"
err tex_channel INVALID_OPTION "{\"op\":\"create\",\"part\":\"pbr/full\",\"slot\":17,\"faces\":\"all\",\"name\":\"X\",\"textures\":{\"roughness\":{\"path\":\"$TEX/orm.png\",\"channel\":\"x\"}}}"
err tex_base_channel INVALID_PARAMS "{\"op\":\"create\",\"part\":\"pbr/full\",\"slot\":17,\"faces\":\"all\",\"name\":\"X\",\"textures\":{\"base_color\":{\"path\":\"$TEX/albedo_base.png\",\"channel\":\"r\"}}}"
err normal_directx UNSUPPORTED_NORMAL_CONVENTION "{\"op\":\"create\",\"part\":\"pbr/full\",\"slot\":17,\"faces\":\"all\",\"name\":\"X\",\"textures\":{\"normal\":{\"path\":\"$TEX/normal.png\",\"uv\":\"UVMap\",\"convention\":\"-Y\"}}}"
err colorspace_conflict COLORSPACE_CONFLICT "{\"op\":\"create\",\"part\":\"pbr/full\",\"slot\":17,\"faces\":\"all\",\"name\":\"X\",\"textures\":{\"base_color\":{\"path\":\"$TEX/albedo_base.png\"},\"roughness\":{\"path\":\"$TEX/albedo_base.png\"}}}"
err missing_uv MISSING_UV "{\"op\":\"create\",\"part\":\"pbr/nouv\",\"slot\":0,\"faces\":\"all\",\"name\":\"X\",\"textures\":{\"base_color\":{\"path\":\"$TEX/albedo_base.png\"}}}"
err bad_uv UV_LAYER_NOT_FOUND "{\"op\":\"create\",\"part\":\"pbr/full\",\"slot\":17,\"faces\":\"all\",\"name\":\"X\",\"textures\":{\"base_color\":{\"path\":\"$TEX/albedo_base.png\",\"uv\":\"Nope\"}}}"
err bad_color INVALID_OPTION '{"op":"create","part":"pbr/full","slot":17,"faces":"all","name":"X","base_color":"#12"}'
err color_type INVALID_OPTION '{"op":"create","part":"pbr/full","slot":17,"faces":"all","name":"X","base_color":5}'
err rough_range INVALID_OPTION '{"op":"create","part":"pbr/full","slot":17,"faces":"all","name":"X","roughness":1.5}'
err ior_range INVALID_OPTION '{"op":"create","part":"pbr/full","slot":17,"faces":"all","name":"X","ior":0.5}'
err sss_scale INVALID_OPTION '{"op":"create","part":"pbr/full","slot":17,"faces":"all","name":"X","subsurface_scale_m":0}'
err sss_radius INVALID_OPTION '{"op":"create","part":"pbr/full","slot":17,"faces":"all","name":"X","subsurface_radius":[1,-1,1]}'
err emission_strength INVALID_OPTION '{"op":"create","part":"pbr/full","slot":17,"faces":"all","name":"X","emission_strength":-1}'
err alpha_range INVALID_OPTION '{"op":"create","part":"pbr/full","slot":17,"faces":"all","name":"X","alpha":-0.1}'
state_snapshot "$S_PBR" "$WORK/pbr_err_after.json"
python3 - "$WORK" "$EXPECT_ERRORS" <<'PY'
import json, os, sys
w = sys.argv[1]
count = int(sys.argv[2])
assert count >= 50, count

def res(name):
    with open(os.path.join(w, name)) as f:
        return json.load(f)

before = res("pbr_err_before.json.res")
after = res("pbr_err_after.json.res")
assert before == after, "validation failures left scene or image residue"
print("ok: %d structured validation failures with zero scene/image residue" % count)
PY

# ---------------------------------------------------------------------------
# 3. Metric face regions, assign, update in-place and shared object/data slots
# ---------------------------------------------------------------------------
log "3. Metric face regions, assign, update in-place and shared slots"
cat > "$WORK/scope_setup.js" <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.01;
function cube(name, id, loc) {
  const me = D.meshes.new(name + "Mesh");
  const s = 25;
  me.from_pydata(
    [[-s,-s,-s],[s,-s,-s],[s,s,-s],[-s,s,-s],[-s,-s,s],[s,-s,s],[s,s,s],[-s,s,s]],
    [],
    [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]
  );
  me.update();
  me.uv_layers.new({ name: "UVMap" });
  const ob = D.objects.new(name, me);
  C.scene.collection.objects.link(ob);
  ob.location = loc;
  ob["bk_id"] = id;
  return ob;
}
cube("MetricA", "scope/a", [50, -25, 10]);
const c = cube("SepC", "scope/c", [200, 0, 0]);
const d = cube("SepD", "scope/d", [300, 0, 0]);
const shared = D.materials.new("SepShared");
shared.use_nodes = true;
const sb = shared.node_tree.nodes.get("Principled BSDF");
sb.inputs.get("Base Color").default_value = [0.1, 0.2, 0.8, 1];
sb.inputs.get("Roughness").default_value = 0.5;
c.data.materials.append(shared);
d.data.materials.append(shared);
const e = cube("ObjE", "scope/e", [400, 0, 0]);
const emat = D.materials.new("EShared");
emat.use_nodes = true;
e.data.materials.append(emat);
const f = D.objects.new("ObjF", e.data);
C.scene.collection.objects.link(f);
f.location = [500, 0, 0];
f["bk_id"] = "scope/f";
const fmat = D.materials.new("FOverride");
fmat.use_nodes = true;
const fb = fmat.node_tree.nodes.get("Principled BSDF");
fb.inputs.get("Base Color").default_value = [0.05, 0.05, 0.05, 1];
fb.inputs.get("Roughness").default_value = 0.5;
f.material_slots[0].link = "OBJECT";
f.material_slots[0].material = fmat;
return { ok: true, meshUsers: e.data.users, sharedUsers: shared.users };
JS
reset_session "$S_SCOPE"
run_script "$S_SCOPE" "$WORK/scope_setup.js" '{}' "$WORK/scope_setup.json"

run_material "$S_SCOPE" '{"op":"create","part":"scope/a","slot":0,"faces":"all","name":"MetricBase","base_color":"#aa2211"}' "$WORK/scope_base.json"
run_material "$S_SCOPE" '{"op":"create","part":"scope/a","slot":1,"faces":{"by":"region","min":[0,-1,0.34],"max":[1,1,0.36]},"name":"MetricTop","base_color":"#22aa11"}' "$WORK/scope_top.json"
run_material "$S_SCOPE" '{"op":"create","part":"scope/a","slot":2,"faces":{"by":"region","min":[0.1,-1,-1],"max":[0.3,1,1],"space":"local"},"name":"MetricSide","preset":"metal"}' "$WORK/scope_side.json"
state_snapshot "$S_SCOPE" "$WORK/scope_filter_state.json"
run_material "$S_SCOPE" '{"op":"update","part":"scope/a","slot":0,"faces":[0,2,4,5],"base_color":"#1188cc","roughness":0.7}' "$WORK/scope_update.json"
expect_material_error "$S_SCOPE" "scope_update_all" '{"op":"update","part":"scope/a","slot":0,"faces":"all","roughness":0.5}' FACE_SCOPE_MISMATCH
expect_material_error "$S_SCOPE" "scope_update_subset" '{"op":"update","part":"scope/a","slot":0,"faces":[1],"roughness":0.5}' FACE_SCOPE_MISMATCH
run_material "$S_SCOPE" '{"op":"assign","part":"scope/a","slot":1,"faces":[0]}' "$WORK/scope_assign1.json"
run_material "$S_SCOPE" '{"op":"assign","part":"scope/a","slot":1,"faces":[0]}' "$WORK/scope_assign2.json"
run_material "$S_SCOPE" '{"op":"update","part":"scope/c","slot":0,"faces":"all","base_color":"#00ff00","roughness":0.8}' "$WORK/scope_sep.json"
run_material "$S_SCOPE" '{"op":"update","part":"scope/f","slot":0,"faces":"all","base_color":"#ff00ff","roughness":0.9}' "$WORK/scope_obj.json"
state_snapshot "$S_SCOPE" "$WORK/scope_state.json"

python3 - "$WORK" <<'PY'
import json, os, sys
w = sys.argv[1]

def res(name):
    with open(os.path.join(w, name)) as f:
        return json.load(f)

def near(a, b, tol=1e-5):
    return abs(float(a) - float(b)) <= tol

def vnear(a, b, tol=1e-5):
    return len(a) == len(b) and all(near(x, y, tol) for x, y in zip(a, b))

base = res("scope_base.json.res")
assert base["ok"] is True and base["changed"] is True and base["losses"] == []
assert base["face_scope"]["count"] == 6 and base["face_scope"]["changed_count"] == 6
assert base["cow"]["mesh_copied"] is False and base["cow"]["material_copied"] is False
assert near(base["spec"]["base_color"][0], 0xaa / 255, 1e-6)
top = res("scope_top.json.res")
assert top["ok"] is True and top["face_scope"]["count"] == 1 and top["face_scope"]["changed_count"] == 1
assert top["face_scope"]["indices"] == [1]
assert top["face_scope"]["requested"] == {"by": "region", "min": [0, -1, 0.34], "max": [1, 1, 0.36], "space": "world"}
side = res("scope_side.json.res")
assert side["ok"] is True and side["face_scope"]["count"] == 1 and side["face_scope"]["indices"] == [3]
assert side["face_scope"]["requested"]["space"] == "local"
assert side["params"]["preset"] == "metal"
fstate = res("scope_filter_state.json.res")
a0 = next(o for o in fstate["objects"] if o["name"] == "MetricA")
assert a0["slots"] == [
    {"i": 0, "link": "DATA", "material": "MetricBase", "data_material": "MetricBase", "face_count": 4},
    {"i": 1, "link": "DATA", "material": "MetricTop", "data_material": "MetricTop", "face_count": 1},
    {"i": 2, "link": "DATA", "material": "MetricSide", "data_material": "MetricSide", "face_count": 1},
], a0["slots"]
meshes = {m["name"]: m for m in fstate["meshes"]}
assert meshes["MetricAMesh"]["face_indices"] == [0, 1, 0, 2, 0, 0], meshes["MetricAMesh"]["face_indices"]
assert meshes["MetricAMesh"]["uv_layers"] == ["UVMap"]

upd = res("scope_update.json.res")
assert upd["ok"] is True and upd["changed"] is True
assert upd["cow"]["mesh_copied"] is False and upd["cow"]["material_copied"] is False
assert upd["slot"]["material"] == "MetricBase"
assert vnear(upd["spec"]["base_color"], [0x11 / 255, 0x88 / 255, 0xcc / 255], 1e-6)
assert near(upd["spec"]["roughness"], 0.7)
assert upd["face_scope"]["count"] == 4 and upd["face_scope"]["changed_count"] == 0
assert upd["writes"]["objects"] == [] and upd["writes"]["meshes"] == []
assert upd["writes"]["materials"] == ["MetricBase"]

a1 = res("scope_assign1.json.res")
assert a1["ok"] is True and a1["changed"] is True and a1["operation"] == "assign"
assert a1["face_scope"]["changed_count"] == 1
assert a1["writes"]["meshes"] == ["MetricAMesh"]
assert a1["writes"]["materials"] == [] and a1["writes"]["objects"] == []
a2 = res("scope_assign2.json.res")
assert a2["ok"] is True and a2["changed"] is False
assert a2["face_scope"]["changed_count"] == 0
assert a2["affected"]["ids"] == [] and a2["affected"]["slots"] == [] and a2["affected"]["faces"] == 0
assert a2["writes"] == {"objects": [], "meshes": [], "materials": [], "images": [], "slots": []}
assert a2["cow"]["mesh_copied"] is False and a2["cow"]["material_copied"] is False

sep = res("scope_sep.json.res")
assert sep["ok"] is True and sep["changed"] is True
assert sep["cow"]["mesh_copied"] is False and sep["cow"]["material_copied"] is True
assert sep["cow"]["material_name_before"] == "SepShared"
assert sep["cow"]["material_name_after"] != "SepShared"
assert sep["slot"]["material"] == sep["cow"]["material_name_after"]
assert vnear(sep["spec"]["base_color"], [0, 1, 0], 1e-6)
assert near(sep["spec"]["roughness"], 0.8)
assert sep["losses"] == [], sep["losses"]
assert sep["writes"]["objects"] == [] and sep["writes"]["meshes"] == ["SepCMesh"]
assert sep["writes"]["materials"] == [sep["cow"]["material_name_after"]]

obj = res("scope_obj.json.res")
assert obj["ok"] is True and obj["changed"] is True
assert obj["cow"]["link"] == "OBJECT"
assert obj["cow"]["mesh_copied"] is False and obj["cow"]["material_copied"] is False
assert obj["slot"]["link"] == "OBJECT" and obj["slot"]["material"] == "FOverride"
assert obj["writes"]["objects"] == [] and obj["writes"]["meshes"] == []
assert obj["writes"]["materials"] == ["FOverride"]

state = res("scope_state.json.res")
assert state["unit"] == {"system": "METRIC", "scale_length": 0.01}
objs = {o["name"]: o for o in state["objects"]}
assert objs["MetricA"]["slots"][0]["material"] == "MetricBase"
assert objs["MetricA"]["slots"][0]["face_count"] == 3
assert objs["MetricA"]["slots"][1]["face_count"] == 2
assert objs["MetricA"]["slots"][2]["face_count"] == 1
assert objs["SepC"]["slots"][0]["link"] == "DATA"
assert objs["SepC"]["slots"][0]["material"] == sep["cow"]["material_name_after"]
assert objs["SepD"]["slots"][0]["material"] == "SepShared"
assert objs["SepD"]["slots"][0]["data_material"] == "SepShared"
assert objs["ObjE"]["slots"][0]["link"] == "DATA" and objs["ObjE"]["slots"][0]["material"] == "EShared"
assert objs["ObjF"]["slots"][0]["link"] == "OBJECT" and objs["ObjF"]["slots"][0]["material"] == "FOverride"
assert objs["ObjF"]["slots"][0]["data_material"] == "EShared"
assert objs["ObjE"]["mesh"] == objs["ObjF"]["mesh"] == "ObjEMesh"
ms = {m["name"]: m for m in state["meshes"]}
assert ms["ObjEMesh"]["users"] == 2
assert ms["SepCMesh"]["users"] == 1 and ms["SepDMesh"]["users"] == 1
mats = {m["name"]: m for m in state["materials"]}
assert mats["SepShared"]["users"] == 1
assert mats[sep["cow"]["material_name_after"]]["users"] == 1
assert mats["EShared"]["users"] == 1
assert near(mats["EShared"]["inputs"]["Base Color"][0], 0.8, 1e-4)
assert mats["FOverride"]["inputs"]["Base Color"][0] == 1 and mats["FOverride"]["inputs"]["Base Color"][2] == 1
print("ok: metric region faces, update in-place, assign, separate-mesh and object-linked COW")
PY

# ---------------------------------------------------------------------------
# 3b. Mesh copy-on-write identity follows the parts owner rules
# ---------------------------------------------------------------------------
log "3b. Mesh copy-on-write identity follows parts owner rules and survives reopen"
cat > "$WORK/identity_setup.js" <<'JS'
function makeMat(name, rgb) {
  const mat = D.materials.new(name);
  mat.use_nodes = true;
  if (rgb) {
    const bsdf = mat.node_tree.nodes.get("Principled BSDF");
    if (bsdf) bsdf.inputs.get("Base Color").default_value = [rgb[0], rgb[1], rgb[2], 1];
  }
  return mat;
}
function makeMesh(name, meshId, ownerId) {
  const me = D.meshes.new(name);
  me.from_pydata(
    [[-.25,-.25,-.25],[.25,-.25,-.25],[.25,.25,-.25],[-.25,.25,-.25],
     [-.25,-.25,.25],[.25,-.25,.25],[.25,.25,.25],[-.25,.25,.25]],
    [],
    [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]
  );
  me.update();
  me["bk_id"] = meshId;
  me["bk_object_id"] = ownerId;
  return me;
}
function addObj(name, id, me, x, y) {
  const ob = D.objects.new(name, me);
  C.scene.collection.objects.link(ob);
  ob.location = [x, y, 0];
  ob["bk_id"] = id;
  return ob;
}
const cme = makeMesh("CreateMesh", "create/mesh/box", "create/owner");
addObj("CreateOwner", "create/owner", cme, 0, 0);
addObj("CreateInstance", "create/instance", cme, 0, 1);
const ume = makeMesh("UpdateMesh", "update/mesh/box", "update/owner");
ume.materials.append(makeMat("UpdateBase", [0.2, 0.3, 0.4]));
addObj("UpdateOwner", "update/owner", ume, 2, 0);
addObj("UpdateInstA", "update/inst-a", ume, 2, 1);
addObj("UpdateInstB", "update/inst-b", ume, 2, 2);
const ame = makeMesh("AssignMesh", "assign/mesh/box", "assign/owner");
ame.materials.append(makeMat("AssignA", [0.5, 0.1, 0.1]));
ame.materials.append(makeMat("AssignB", [0.1, 0.5, 0.1]));
const collision = makeMat("AssignCollision", null);
collision["bk_id"] = "assign/instance/mesh";
addObj("AssignOwner", "assign/owner", ame, 4, 0);
addObj("AssignInstance", "assign/instance", ame, 4, 1);
return { ok: true, objects: D.objects.length };
JS
cat > "$WORK/identity_probe.js" <<'JS'
function prop(id, key) {
  if (!id || typeof id.keys !== "function") return null;
  let keys = [];
  try { keys = Array.from(id.keys()); } catch (e) { return null; }
  if (keys.indexOf(key) === -1) return null;
  const value = id[key];
  return value === undefined ? null : value;
}
const objects = [];
for (const ob of D.objects) {
  if (ob.type !== "MESH") continue;
  const slots = [];
  for (const slot of ob.material_slots) slots.push(slot.material ? slot.material.name : null);
  objects.push({ name: ob.name, id: prop(ob, "bk_id"), mesh: ob.data ? ob.data.name : null, slots: slots });
}
objects.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
const meshes = [];
for (const me of D.meshes) {
  meshes.push({
    name: me.name,
    id: prop(me, "bk_id"),
    object_id: prop(me, "bk_object_id"),
    users: me.users,
    faces: me.polygons.length,
    face_indices: Array.from(me.polygons, (p) => p.material_index),
    materials: Array.from(me.materials, (m) => (m ? m.name : null))
  });
}
meshes.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
const ids = [];
for (const store of [D.objects, D.meshes, D.materials, D.collections]) {
  for (const item of store) {
    const id = prop(item, "bk_id");
    if (typeof id === "string" || typeof id === "number" || typeof id === "boolean") ids.push(String(id));
  }
}
const seen = new Set();
const duplicates = [];
for (const id of ids) {
  if (seen.has(id) && duplicates.indexOf(id) === -1) duplicates.push(id);
  seen.add(id);
}
duplicates.sort();
return { objects: objects, meshes: meshes, duplicates: duplicates };
JS

reset_session "$S_ID"
run_script "$S_ID" "$WORK/identity_setup.js" '{}' "$WORK/id_setup.json"
run_material "$S_ID" '{"op":"create","part":"create/instance","slot":0,"faces":"all","name":"CreateMat","preset":"plastic"}' "$WORK/id_create.json"
run_material "$S_ID" '{"op":"update","part":"update/owner","slot":0,"faces":"all","base_color":"#2266aa","roughness":0.4}' "$WORK/id_update.json"
run_material "$S_ID" '{"op":"assign","part":"assign/instance","slot":1,"faces":[0]}' "$WORK/id_assign.json"
run_script "$S_ID" "$WORK/identity_probe.js" '{}' "$WORK/id_probe.json"
ba --session "$S_ID" session.save --path "$WORK/identity.blend" > "$WORK/id_save.json"
close_session "$S_ID"
ba --session "$S_IDR" session.open --path "$WORK/identity.blend" > "$WORK/id_open.json"
run_script "$S_IDR" "$WORK/identity_probe.js" '{}' "$WORK/id_reopen_probe.json"

python3 - "$WORK" <<'PY'
import json, os, sys
w = sys.argv[1]

def res(name):
    with open(os.path.join(w, name)) as f:
        return json.load(f)

probe = res("id_probe.json.res")
reopen = res("id_reopen_probe.json.res")
assert probe == reopen, "mesh identity probe changed after save/reopen"
assert probe["duplicates"] == [], probe["duplicates"]
objects = {row["name"]: row for row in probe["objects"]}
meshes = {row["name"]: row for row in probe["meshes"]}

def mesh_of(name):
    return meshes[objects[name]["mesh"]]

# create on a non-owner instance: target copy gets its own ID/object association,
# owner keeps the shared source mesh identity.
cres = res("id_create.json.res")
assert cres["ok"] is True and cres["cow"]["mesh_copied"] is True
cinst = mesh_of("CreateInstance")
cowner = mesh_of("CreateOwner")
assert cinst["name"] != cowner["name"]
assert cinst["id"] == "create/instance/mesh" and cinst["object_id"] == "create/instance", cinst
assert cowner["id"] == "create/mesh/box" and cowner["object_id"] == "create/owner", cowner
assert objects["CreateInstance"]["slots"] == ["CreateMat"]
assert objects["CreateOwner"]["slots"] == []
assert cinst["users"] == 1 and cowner["users"] == 1

# update the owner while two instances remain: the owner's detached copy keeps
# the original identity; the remaining shared mesh moves to the deterministic
# first remaining owner (UpdateInstA) and stays shared with UpdateInstB.
ures = res("id_update.json.res")
assert ures["ok"] is True and ures["cow"]["mesh_copied"] is True
assert ures["cow"]["material_copied"] is True
uowner = mesh_of("UpdateOwner")
urem = mesh_of("UpdateInstA")
assert objects["UpdateInstA"]["mesh"] == objects["UpdateInstB"]["mesh"]
assert urem["name"] != uowner["name"]
assert uowner["id"] == "update/mesh/box" and uowner["object_id"] == "update/owner", uowner
assert urem["id"] == "update/inst-a/mesh" and urem["object_id"] == "update/inst-a", urem
assert urem["users"] == 2 and uowner["users"] == 1
assert ures["slot"]["material"] == uowner["materials"][0]
assert urem["materials"] == ["UpdateBase"]
assert objects["UpdateInstA"]["slots"] == ["UpdateBase"]
assert objects["UpdateInstB"]["slots"] == ["UpdateBase"]

# assign on a non-owner instance: target copy gets target/mesh with a unique
# suffix because a material datablock already claims that ID; old owner mesh
# keeps its identity and face assignments.
ares = res("id_assign.json.res")
assert ares["ok"] is True and ares["changed"] is True and ares["cow"]["mesh_copied"] is True
ainst = mesh_of("AssignInstance")
aowner = mesh_of("AssignOwner")
assert ainst["name"] != aowner["name"]
assert ainst["id"] == "assign/instance/mesh-2" and ainst["object_id"] == "assign/instance", ainst
assert aowner["id"] == "assign/mesh/box" and aowner["object_id"] == "assign/owner", aowner
assert ainst["face_indices"] == [1, 0, 0, 0, 0, 0], ainst["face_indices"]
assert aowner["face_indices"] == [0, 0, 0, 0, 0, 0], aowner["face_indices"]
assert objects["AssignInstance"]["slots"] == ["AssignA", "AssignB"]
assert objects["AssignOwner"]["slots"] == ["AssignA", "AssignB"]
assert all(m["id"] is None or m["id"] not in ("",) for m in probe["meshes"])
print("ok: mesh COW identity follows owner/non-owner rules, keeps unique IDs and survives reopen")
PY

# ---------------------------------------------------------------------------
# 4. Preflight/commit helpers, post-write throws and uncaught rollback
# ---------------------------------------------------------------------------
log "4. Preflight/commit helpers, post-write throws and rollback"
cat > "$WORK/roll_setup.js" <<'JS'
const me = D.meshes.new("RollMesh");
me.from_pydata(
  [[-.2,-.2,-.2],[.2,-.2,-.2],[.2,.2,-.2],[-.2,.2,-.2],[-.2,-.2,.2],[.2,-.2,.2],[.2,.2,.2],[-.2,.2,.2]],
  [],
  [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]
);
me.update();
me.uv_layers.new({ name: "UVMap" });
const mat = D.materials.new("RollBase");
mat.use_nodes = true;
me.materials.append(mat);
const ob = D.objects.new("RollPart", me);
C.scene.collection.objects.link(ob);
ob["bk_id"] = "roll/part";
return { ok: true, users: me.users };
JS

python3 - "$MATERIAL" "$WORK" <<'PY'
import sys
src = open(sys.argv[1]).read()
w = sys.argv[2]
marker = "return bkRunMaterial(params);"
base = src[:src.rfind(marker)]
open(w + "/preflight.js", "w").write(base + "\nreturn bkPreflightMaterial(params);\n")
open(w + "/roll_catch.js", "w").write(base + '''
const plan = bkPlanMaterial(params.second);
const first = bkRunMaterial(params.first);
const sneaky = D.materials.new(plan.materialName);
sneaky.use_nodes = true;
let thrown = null;
try { bkCommitMaterialPlan(plan); } catch (e) {
  thrown = { code: e.bkCode || null, message: e.bkMessage || String(e.message || e), hint: e.bkHint || null };
}
return { ok: true, first_ok: first.ok, first_changed: first.changed, first_name: first.slot.material, thrown: thrown, plan_name: plan.materialName };
''')
open(w + "/roll_uncaught.js", "w").write(base + '''
const plan = bkPlanMaterial(params.second);
const first = bkRunMaterial(params.first);
const sneaky = D.materials.new(plan.materialName);
sneaky.use_nodes = true;
bkCommitMaterialPlan(plan);
return { ok: true, unexpected: true };
''')
PY

reset_session "$S_ROLL"
run_script "$S_ROLL" "$WORK/roll_setup.js" '{}' "$WORK/roll_setup.json"
state_snapshot "$S_ROLL" "$WORK/pre_before.json"
run_script "$S_ROLL" "$WORK/preflight.js" '{"op":"create","part":"roll/part","slot":1,"faces":[1],"name":"PreOnly","preset":"glass"}' "$WORK/pre_out.json"
state_snapshot "$S_ROLL" "$WORK/pre_after.json"

jq -nc --arg d "$TEX" '{op:"update",part:"roll/part",slot:0,faces:"all",textures:{base_color:{path:($d+"/roll_new.png"),uv:"UVMap"}}}' > "$WORK/roll_first.json"
jq -nc '{op:"create",part:"roll/part",slot:1,faces:[1],name:"SecondRollMat",preset:"plastic"}' > "$WORK/roll_second.json"
jq -n --slurpfile first "$WORK/roll_first.json" --slurpfile second "$WORK/roll_second.json" '{first:$first[0], second:$second[0]}' > "$WORK/roll_params.json"
run_script "$S_ROLL" "$WORK/roll_catch.js" "$(cat "$WORK/roll_params.json")" "$WORK/roll_catch_out.json"
state_snapshot "$S_ROLL" "$WORK/roll_catch_state.json"

reset_session "$S_ROLL2"
run_script "$S_ROLL2" "$WORK/roll_setup.js" '{}' "$WORK/roll_setup2.json"
state_snapshot "$S_ROLL2" "$WORK/roll_before.json"
if ba --session "$S_ROLL2" script.run --path "$WORK/roll_uncaught.js" --params "$(cat "$WORK/roll_params.json")" > "$WORK/roll_uncaught_out.json" 2>&1; then
  fail "uncaught post-write collision should fail the script"
fi
state_snapshot "$S_ROLL2" "$WORK/roll_after.json"

python3 - "$WORK" <<'PY'
import json, os, sys
w = sys.argv[1]

def res(name):
    with open(os.path.join(w, name)) as f:
        return json.load(f)

pre = res("pre_out.json.res")
assert pre["ok"] is True and pre["changed"] is False and pre["read_only"] is False
assert pre["operation"] == "create" and pre["target"]["id"] == "roll/part"
assert pre["slot"]["material"] == "PreOnly" and pre["slot"]["material_bk_id"] == "baku-kit/material/v1/material/PreOnly"
assert pre["derived"]["material_action"] == "new" and pre["derived"]["slot"] == 1
assert pre["face_scope"]["count"] == 1 and pre["face_scope"]["changed_count"] == 1
assert pre["cow"]["mesh_copied"] is False and pre["cow"]["material_copied"] is False
assert isinstance(pre["plan"], dict) and pre["plan"]["kind"] == "material-plan"
assert res("pre_before.json.res") == res("pre_after.json.res"), "preflight mutated the scene"

caught = res("roll_catch_out.json.res")
assert caught["ok"] is True and caught["first_ok"] is True and caught["first_changed"] is True
assert caught["first_name"] == "RollBase" and caught["plan_name"] == "SecondRollMat"
assert caught["thrown"] is not None, caught
assert caught["thrown"]["code"] == "COLLISION", caught
assert "refusing collision" in caught["thrown"]["message"] and "SecondRollMat" in caught["thrown"]["message"], caught
assert caught["thrown"]["hint"]
state = res("roll_catch_state.json.res")
names = [m["name"] for m in state["materials"]]
assert "SecondRollMat" in names, "prior sneaky material should exist in caught case"
mats = {m["name"]: m for m in state["materials"]}
assert mats["RollBase"]["node_count"] > 2, mats["RollBase"]
assert any(k == "bk_spec" for k in mats["RollBase"]["props"]), mats["RollBase"]["props"]
assert any(i["name"] == "roll_new.png" and i["colorspace"] == "sRGB" for i in state["images"])
assert any(i["resolved"].endswith("/roll_new.png") for i in state["images"])

# Uncaught commit rejection fails script.run, reports rollback, and restores
# the full scene including material nodes and newly loaded image datablocks.
with open(os.path.join(w, "roll_uncaught_out.json"), encoding="utf-8") as f:
    raw = f.read().strip()
decoder = json.JSONDecoder()
err = None
for i in range(len(raw)):
    if raw[i] == "{":
        try:
            err, _ = decoder.raw_decode(raw[i:])
            break
        except Exception:
            continue
assert isinstance(err, dict), raw[:1000]
assert err.get("ok") is False and err["error"]["code"] == "SCRIPT_ERROR", err
assert err["error"]["details"].get("rolled_back") is True, err
msg = err["error"]["message"]
assert "refusing collision" in msg and "SecondRollMat" in msg, msg
before = res("roll_before.json.res")
after = res("roll_after.json.res")
assert before == after, "uncaught post-write failure did not restore the full scene"
assert all(m["name"] not in ("SecondRollMat",) for m in after["materials"])
assert all(not i["resolved"].endswith("/roll_new.png") for i in after["images"])
print("ok: preflight no-write, post-write commit throw, uncaught rollback restores scene/images")
PY

(cd "$TEX" && sha256sum -c "$WORK/tex.sha" >/dev/null) || fail "external texture fixtures were modified"
log "all material checks passed"
