#!/usr/bin/env bash
# End-to-end chair generator tests against real Baku 0.7.5.
#
# Uses $BAKU_BIN if set, else a matching `ba` on PATH, else downloads the
# pinned v0.7.5 release with gh into a cache directory. Everything else runs
# in an isolated runtime under a temporary/output directory.
#
# Environment:
#   BAKU_BIN              path to the ba 0.7.5 executable
#   BAKU_CACHE_DIR        cache for a gh-downloaded release
#   CHAIR_TEST_OUT        keep outputs (blends, GLB, probes, preview) in this directory
#   CHAIR_SKIP_PREVIEW=1  skip the Cycles CPU preview render
#   CHAIR_PREVIEW_WIDTH, CHAIR_PREVIEW_HEIGHT, CHAIR_PREVIEW_SAMPLES
#
# Requires: bash, python3, and gh (only when Baku must be downloaded).

set -euo pipefail

TEST_DIR=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
CHAIR_DIR=$(CDPATH= cd -- "$TEST_DIR/.." && pwd)
REPO_ROOT=$(CDPATH= cd -- "$CHAIR_DIR/../.." && pwd)
CHAIR_JS="$CHAIR_DIR/scripts/chair.js"
BAKU_VERSION="0.7.5"

log() { printf '\n== %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

if [[ ! -f "$CHAIR_JS" ]]; then
  fail "missing generator at $CHAIR_JS"
fi
command -v python3 >/dev/null 2>&1 || fail "python3 is required"

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

download_baku() {
  command -v gh >/dev/null 2>&1 || fail "Baku 0.7.5 not found; install gh or set BAKU_BIN"
  local os arch asset sha family dir
  os=$(uname -s)
  arch=$(uname -m)
  case "$os:$arch" in
    Linux:x86_64)
      asset="baku-0.7.5-linux-x64.tar.zst"
      sha="6fb277ebde27c2454645a63e68ce93a7a7e7de82766e4c98cf35bc5a19a32ac5"
      family="zst"
      dir="baku-0.7.5-linux-x64"
      ;;
    Darwin:arm64)
      asset="baku-0.7.5-darwin-arm64.tar.xz"
      sha="6d278515793cb5ca39c594d6fa61fb11cb85b132c10b142ef58158d70b4552af"
      family="xz"
      dir="baku-0.7.5-darwin-arm64"
      ;;
    *)
      fail "no pinned Baku asset rule for $os/$arch; set BAKU_BIN"
      ;;
  esac
  local cache="${BAKU_CACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/baku-kit/0.7.5}"
  BA="$cache/$dir/bin/ba"
  if [[ ! -x "$BA" ]]; then
    log "Downloading Baku $BAKU_VERSION ($asset) via gh"
    mkdir -p "$cache/dl"
    local tarball="$cache/dl/$asset"
    gh release download "v$BAKU_VERSION" -R anomalyco/baku -p "$asset" -D "$cache/dl" --clobber
    local got
    got=$(sha256_file "$tarball")
    if [[ "$got" != "$sha" ]]; then
      rm -f "$tarball"
      fail "sha256 mismatch for $asset: got $got expected $sha"
    fi
    if [[ "$family" == "zst" ]]; then
      tar --zstd -xf "$tarball" -C "$cache"
    else
      tar -xJf "$tarball" -C "$cache"
    fi
    [[ -x "$BA" ]] || fail "downloaded archive did not contain $BA"
  fi
}

resolve_baku() {
  if [[ -n "${BAKU_BIN:-}" ]]; then
    BA="$BAKU_BIN"
  elif command -v ba >/dev/null 2>&1 && [[ "$("$(command -v ba)" --version 2>&1 || true)" == *"$BAKU_VERSION"* ]]; then
    BA=$(command -v ba)
  else
    download_baku
  fi
  [[ -x "$BA" ]] || fail "Baku executable not found or not executable: $BA"
  local bindir libdir
  bindir=$(CDPATH= cd -- "$(dirname -- "$BA")" && pwd)
  libdir="$bindir/../lib"
  if [[ -d "$libdir" ]]; then
    case "$(uname -s)" in
      Linux*) export LD_LIBRARY_PATH="$libdir${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" ;;
      Darwin*) export DYLD_LIBRARY_PATH="$libdir${DYLD_LIBRARY_PATH:+:$DYLD_LIBRARY_PATH}" ;;
    esac
  fi
  local version
  version=$("$BA" --version 2>&1 || true)
  if [[ "$version" != *"$BAKU_VERSION"* ]]; then
    fail "expected Baku $BAKU_VERSION, got: $version"
  fi
}

if [[ -n "${CHAIR_TEST_OUT:-}" ]]; then
  mkdir -p "$CHAIR_TEST_OUT"
  OUT_DIR=$(CDPATH= cd -- "$CHAIR_TEST_OUT" && pwd)
  KEEP_OUT=1
else
  OUT_DIR=$(mktemp -d "${TMPDIR:-/tmp}/baku-chair-test.XXXXXX")
  KEEP_OUT=0
fi
export BAKU_RUNTIME_DIR="$OUT_DIR/runtime"
mkdir -p "$BAKU_RUNTIME_DIR"
export OUT_DIR

SESSIONS=""
cleanup() {
  local s
  for s in $SESSIONS; do
    "$BA" --session "$s" session.shutdown >/dev/null 2>&1 || true
  done
  if [[ "$KEEP_OUT" != "1" && -d "$OUT_DIR" ]]; then
    rm -rf "$OUT_DIR"
  fi
}
trap cleanup EXIT

resolve_baku
log "Using $("$BA" --version) at $BA"
log "Test output: $OUT_DIR"

# ---------------------------------------------------------------------------
# Helper scripts run inside Baku (written outside the repository)
# ---------------------------------------------------------------------------

cat > "$OUT_DIR/probe_scene.js" <<'JS'
C.view_layer.update();
function sortedVals(coll) {
  const arr = [];
  for (const item of coll.values()) arr.push(item);
  arr.sort((a, b) => String(a.name) < String(b.name) ? -1 : (String(a.name) > String(b.name) ? 1 : 0));
  return arr;
}
function sortedItems(coll) {
  const arr = [];
  for (const item of coll.values()) arr.push(item);
  return arr;
}
function propsOf(id) {
  const out = {};
  if (!id || typeof id.keys !== "function") return out;
  for (const key of id.keys()) {
    const value = id[key];
    if (value === null || typeof value === "number" || typeof value === "string" || typeof value === "boolean") out[key] = value;
    else if (Array.isArray(value)) out[key] = Array.from(value);
  }
  return out;
}
function matArray(m) {
  const out = [];
  for (let r = 0; r < 4; r++) for (let c = 0; c < 4; c++) out.push(m[r][c]);
  return out;
}
function hashVertices(me) {
  let h = 2166136261 >>> 0;
  for (const v of me.vertices.values()) {
    const co = [v.co[0], v.co[1], v.co[2]];
    for (const c of co) {
      let q = Math.round(c * 1e6);
      if (q < 0) q += 4294967296;
      h ^= (q & 65535); h = Math.imul(h, 16777619) >>> 0;
      h ^= (Math.floor(q / 65536) & 65535); h = Math.imul(h, 16777619) >>> 0;
    }
  }
  return (h >>> 0).toString(16);
}
function hashTopology(me) {
  let h = 2166136261 >>> 0;
  for (const poly of me.polygons.values()) {
    const vs = poly.vertices.toArray();
    h ^= vs.length; h = Math.imul(h, 16777619) >>> 0;
    for (const vi of vs) { h ^= (vi & 65535); h = Math.imul(h, 16777619) >>> 0; }
    h ^= (poly.material_index & 65535); h = Math.imul(h, 16777619) >>> 0;
  }
  return (h >>> 0).toString(16);
}
function inputValue(node, name) {
  if (!node) return null;
  const sock = node.inputs.get(name);
  if (!sock) return null;
  const v = sock.default_value;
  if (Array.isArray(v)) return Array.from(v).map((x) => Number(x));
  if (typeof v === "number") return v;
  if (typeof v === "string") return v;
  return null;
}

const objects = sortedVals(D.objects).map((ob) => {
  const row = {
    name: ob.name,
    type: ob.type,
    parent: ob.parent ? ob.parent.name : null,
    matrix: matArray(ob.matrix_world),
    props: propsOf(ob)
  };
  if (ob.type === "MESH") {
    const me = ob.data;
    row.mesh = me.name;
    row.mesh_props = propsOf(me);
    row.vertices = me.vertices.length;
    row.polygons = me.polygons.length;
    row.triangles = me.loop_triangles.length;
    row.material_slots = sortedItems(me.materials.values()).map((m) => m ? m.name : null);
    const matCounts = {};
    for (const poly of me.polygons.values()) {
      const key = String(poly.material_index);
      matCounts[key] = (matCounts[key] || 0) + 1;
    }
    row.material_face_counts = matCounts;
    row.vertex_hash = hashVertices(me);
    row.topology_hash = hashTopology(me);
    const min = [Infinity, Infinity, Infinity];
    const max = [-Infinity, -Infinity, -Infinity];
    for (const v of me.vertices.values()) {
      const wp = ob.matrix_world.matmul(v.co);
      for (let i = 0; i < 3; i++) {
        if (wp[i] < min[i]) min[i] = wp[i];
        if (wp[i] > max[i]) max[i] = wp[i];
      }
    }
    row.bounds = {
      min: [Number(min[0]), Number(min[1]), Number(min[2])],
      max: [Number(max[0]), Number(max[1]), Number(max[2])],
      size: [Number(max[0] - min[0]), Number(max[1] - min[1]), Number(max[2] - min[2])]
    };
  } else if (ob.type === "EMPTY") {
    const m = ob.matrix_world;
    row.world_location = [m[0][3], m[1][3], m[2][3]];
    row.rotation_euler = Array.from(ob.rotation_euler);
  }
  return row;
});

const meshes = sortedVals(D.meshes).map((me) => ({
  name: me.name,
  props: propsOf(me),
  vertices: me.vertices.length,
  polygons: me.polygons.length
}));

const materials = sortedVals(D.materials).map((mat) => {
  const row = {
    name: mat.name,
    props: propsOf(mat),
    nodes: mat.node_tree ? mat.node_tree.nodes.length : 0,
    links: mat.node_tree ? mat.node_tree.links.length : 0
  };
  if (mat.node_tree) {
    const bsdf = mat.node_tree.nodes.get("Principled BSDF");
    row.node_names = sortedItems(mat.node_tree.nodes.values()).map((n) => n.bl_idname);
    row.base_color = inputValue(bsdf, "Base Color");
    row.metallic = inputValue(bsdf, "Metallic");
    row.roughness = inputValue(bsdf, "Roughness");
    row.coat_weight = inputValue(bsdf, "Coat Weight");
    row.coat_roughness = inputValue(bsdf, "Coat Roughness");
    row.sheen_weight = inputValue(bsdf, "Sheen Weight");
    row.sheen_roughness = inputValue(bsdf, "Sheen Roughness");
    row.specular = inputValue(bsdf, "Specular IOR Level");
    row.ior = inputValue(bsdf, "IOR");
  }
  return row;
});

const collections = sortedVals(D.collections).map((c) => ({
  name: c.name,
  props: propsOf(c),
  objects: sortedItems(c.objects.values()).map((o) => o.name).sort()
}));

const bkIds = [];
function collectIds(datablock, kind) {
  if (!datablock || typeof datablock.keys !== "function") return;
  for (const key of datablock.keys()) {
    if (key === "bk_id") bkIds.push({ kind: kind, name: datablock.name, id: String(datablock["bk_id"]) });
  }
}
for (const x of D.objects.values()) collectIds(x, "object");
for (const x of D.meshes.values()) collectIds(x, "mesh");
for (const x of D.materials.values()) collectIds(x, "material");
for (const x of D.collections.values()) collectIds(x, "collection");

return {
  scene: C.scene.name,
  filepath: bpy.data.filepath,
  object_count: D.objects.length,
  mesh_count: D.meshes.length,
  material_count: D.materials.length,
  objects: objects,
  meshes: meshes,
  materials: materials,
  collections: collections,
  bk_ids: bkIds
};
JS

cat > "$OUT_DIR/probe_quality.js" <<'JS'
C.view_layer.update();
const report = [];
for (const ob of D.objects.values()) {
  if (ob.type !== "MESH") continue;
  const me = ob.data;
  const verts = [];
  for (const v of me.vertices.values()) {
    const p = ob.matrix_world.matmul(v.co);
    verts.push([p[0], p[1], p[2]]);
  }
  const faces = [];
  for (const poly of me.polygons.values()) faces.push(poly.vertices.toArray());
  const n = verts.length;
  const parent = new Int32Array(n);
  for (let i = 0; i < n; i++) parent[i] = i;
  function find(a) { while (parent[a] !== a) { parent[a] = parent[parent[a]]; a = parent[a]; } return a; }
  function union(a, b) { const ra = find(a), rb = find(b); if (ra !== rb) parent[rb] = ra; }
  for (const f of faces) for (let i = 1; i < f.length; i++) union(f[0], f[i]);
  const edgeMap = new Map();
  const compVol = new Map();
  let degenerate = 0;
  for (const f of faces) {
    const root = find(f[0]);
    for (let i = 0; i < f.length; i++) {
      const a = f[i], b = f[(i + 1) % f.length];
      const key = a < b ? a + ":" + b : b + ":" + a;
      edgeMap.set(key, (edgeMap.get(key) || 0) + 1);
    }
    let vol = compVol.get(root) || 0;
    const a = verts[f[0]];
    for (let i = 1; i < f.length - 1; i++) {
      const b = verts[f[i]], c = verts[f[i + 1]];
      const ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
      const ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
      const cr = [
        ab[1] * ac[2] - ab[2] * ac[1],
        ab[2] * ac[0] - ab[0] * ac[2],
        ab[0] * ac[1] - ab[1] * ac[0]
      ];
      const area = 0.5 * Math.sqrt(cr[0] * cr[0] + cr[1] * cr[1] + cr[2] * cr[2]);
      if (area < 1e-12) degenerate++;
      vol += (a[0] * (b[1] * c[2] - b[2] * c[1]) +
              a[1] * (b[2] * c[0] - b[0] * c[2]) +
              a[2] * (b[0] * c[1] - b[1] * c[0])) / 6;
    }
    compVol.set(root, vol);
  }
  let badEdges = 0;
  for (const c of edgeMap.values()) if (c !== 2) badEdges++;
  report.push({
    name: ob.name,
    vertices: n,
    faces: faces.length,
    islands: compVol.size,
    volumes: Array.from(compVol.values()),
    bad_edges: badEdges,
    degenerate_triangles: degenerate
  });
}
return report;
JS

cat > "$OUT_DIR/studio.js" <<'JS'
const scene = C.scene;
scene.render.engine = "CYCLES";
scene.cycles.device = "CPU";
scene.cycles.samples = 24;
scene.cycles.use_adaptive_sampling = true;
scene.cycles.adaptive_threshold = 0.03;
scene.cycles.use_denoising = true;
scene.cycles.max_bounces = 6;
scene.cycles.diffuse_bounces = 3;
scene.cycles.glossy_bounces = 3;
scene.render.resolution_x = 720;
scene.render.resolution_y = 864;
scene.render.resolution_percentage = 100;
scene.render.image_settings.file_format = "PNG";
scene.render.image_settings.color_mode = "RGB";
scene.view_settings.view_transform = "AgX";
try { scene.view_settings.look = "AgX - Medium High Contrast"; } catch (e) {}
scene.view_settings.exposure = 0.0;

function aim(ob, target) {
  ob.rotation_euler = Vector(target).sub(Vector(ob.location)).to_track_quat("-Z", "Y").to_euler();
}

const world = D.worlds.get("PreviewWorld") || D.worlds.new("PreviewWorld");
world.use_nodes = true;
const bg = world.node_tree.nodes.get("Background");
if (bg) {
  bg.inputs.get("Color").default_value = [0.26, 0.26, 0.27, 1.0];
  bg.inputs.get("Strength").default_value = 0.28;
}
scene.world = world;

const prof = [];
prof.push([-3.0, 0.0]);
prof.push([-1.2, 0.0]);
const y0 = 0.50, R = 0.62;
for (let i = 0; i <= 16; i++) {
  const t = (Math.PI / 2) * i / 16;
  prof.push([y0 + R * Math.sin(t), R - R * Math.cos(t)]);
}
prof.push([y0 + R, 3.0]);
const xs = [-4.0, -2.5, -1.2, 0.0, 1.2, 2.5, 4.0];
const verts = [], faces = [];
for (let j = 0; j < prof.length; j++) for (let i = 0; i < xs.length; i++) verts.push([xs[i], prof[j][0], prof[j][1]]);
for (let j = 0; j < prof.length - 1; j++) {
  for (let i = 0; i < xs.length - 1; i++) {
    const a = j * xs.length + i, b = a + 1, c = (j + 1) * xs.length + i + 1, d = (j + 1) * xs.length + i;
    faces.push([a, b, c, d]);
  }
}
const cycMesh = D.meshes.new("PreviewCycloramaMesh");
cycMesh.from_pydata(verts, [], faces);
cycMesh.shade_smooth();
cycMesh.update();
const cycMat = D.materials.new("PreviewCycloramaMat");
cycMat.use_nodes = true;
const cb = cycMat.node_tree.nodes.get("Principled BSDF");
cb.inputs.get("Base Color").default_value = [0.32, 0.30, 0.265, 1.0];
cb.inputs.get("Roughness").default_value = 0.78;
cb.inputs.get("Specular IOR Level").default_value = 0.25;
cycMesh.materials.append(cycMat);
const cyc = D.objects.new("PreviewCyclorama", cycMesh);
scene.collection.objects.link(cyc);

const camData = D.cameras.new("PreviewCamData");
camData.lens = 58;
camData.sensor_width = 36;
const cam = D.objects.new("PreviewCam", camData);
scene.collection.objects.link(cam);
cam.location = [1.02, -1.62, 0.98];
aim(cam, [0.0, 0.045, 0.415]);
scene.camera = cam;

function addArea(name, loc, target, energy, size, color) {
  const ld = D.lights.new("PreviewL" + name + "Data", "AREA");
  ld.energy = energy;
  ld.shape = "DISK";
  ld.size = size;
  ld.color = color;
  const lo = D.objects.new("PreviewL" + name, ld);
  scene.collection.objects.link(lo);
  lo.location = loc;
  aim(lo, target);
  return lo;
}
addArea("Key", [-1.15, -1.45, 1.72], [0.0, 0.04, 0.42], 115, 1.05, [1.0, 0.94, 0.86]);
addArea("Fill", [1.45, -1.05, 1.05], [0.0, 0.04, 0.40], 32, 1.35, [0.86, 0.92, 1.0]);
addArea("Rim", [0.62, 1.02, 1.48], [0.0, 0.10, 0.55], 95, 0.65, [1.0, 0.96, 0.90]);
addArea("Top", [0.0, 0.05, 2.2], [0.0, 0.05, 0.4], 28, 1.4, [1.0, 0.98, 0.95]);
return { camera: cam.name };
JS

cat > "$OUT_DIR/export_glb.js" <<'JS'
const out = await bpy.ops.export_scene.gltf({
  filepath: params.path,
  export_format: "GLB",
  export_extras: true,
  export_apply: false
});
return { ops: out };
JS

# ---------------------------------------------------------------------------
# Baku helpers
# ---------------------------------------------------------------------------

SESSION_MAIN="bkchair-main-$$"
SESSION_REOPEN="bkchair-reopen-$$"
SESSION_COLLIDE="bkchair-collide-$$"
SESSION_WIDTH="bkchair-width-$$"
SESSION_STYLES="bkchair-styles-$$"
SESSION_RT="bkchair-rt-$$"
SESSION_IMPORT="bkchair-import-$$"
SESSIONS="$SESSION_MAIN $SESSION_REOPEN $SESSION_COLLIDE $SESSION_WIDTH $SESSION_STYLES $SESSION_RT $SESSION_IMPORT"

reset_session() {
  "$BA" --session "$1" session.reset --json '{}' >/dev/null
}

build_chair() { # session params_json output_json
  "$BA" --session "$1" script "$CHAIR_JS" --params "$2" > "$3" 2>&1
}

run_script() { # session script_path output_json
  "$BA" --session "$1" script "$2" > "$3" 2>&1
}

probe_scene() { # session output_json
  "$BA" --session "$1" script "$OUT_DIR/probe_scene.js" > "$2" 2>&1
}

probe_quality() { # session output_json
  "$BA" --session "$1" script "$OUT_DIR/probe_quality.js" > "$2" 2>&1
}

# ---------------------------------------------------------------------------
# 1. Build on a scene with unrelated objects, save, reopen, and verify
# ---------------------------------------------------------------------------

log "1. Build with unrelated sentinel, save and reopen"
reset_session "$SESSION_MAIN"
"$BA" --session "$SESSION_MAIN" script --json '{"code":"const me = D.meshes.new(\"Existing_SentinelMesh\"); me.from_pydata([[-0.1,-0.1,-0.1],[0.1,-0.1,-0.1],[0.1,0.1,-0.1],[-0.1,0.1,-0.1],[-0.1,-0.1,0.1],[0.1,-0.1,0.1],[0.1,0.1,0.1],[-0.1,0.1,0.1]],[],[[0,1,2,3],[4,7,6,5],[0,4,5,1],[1,5,6,2],[2,6,7,3],[3,7,4,0]]); me.update(); const ob = D.objects.new(\"Existing_Sentinel\", me); C.scene.collection.objects.link(ob); ob.location = [1.25, -0.8, 0.35]; ob.rotation_euler = [0.1, 0.2, 0.3]; ob[\"owner\"] = \"keep-me\"; ob[\"note\"] = 42; return {name: ob.name};"}' > "$OUT_DIR/sentinel_create.json"
build_chair "$SESSION_MAIN" '{}' "$OUT_DIR/build_default.json"
probe_scene "$SESSION_MAIN" "$OUT_DIR/default_live.json"
probe_quality "$SESSION_MAIN" "$OUT_DIR/default_quality.json"
"$BA" --session "$SESSION_MAIN" session.save --json "{\"path\":\"$OUT_DIR/default.blend\"}" > "$OUT_DIR/save_default.json" 2>&1
"$BA" --session "$SESSION_MAIN" session.shutdown >/dev/null 2>&1 || true

"$BA" --session "$SESSION_REOPEN" session.open --json "{\"path\":\"$OUT_DIR/default.blend\"}" > "$OUT_DIR/open_default.json" 2>&1
probe_scene "$SESSION_REOPEN" "$OUT_DIR/default_reopened.json"
probe_quality "$SESSION_REOPEN" "$OUT_DIR/default_reopened_quality.json"

# Repeat build on the reopened scene must refuse the collision and change nothing.
if build_chair "$SESSION_REOPEN" '{}' "$OUT_DIR/collide_existing.json"; then
  fail "building a second chair in the same scene should refuse the collision"
fi
probe_scene "$SESSION_REOPEN" "$OUT_DIR/default_after_collision.json"

python3 - <<'PY'
import json, os, math
out = os.environ["OUT_DIR"]
def load(name):
    with open(os.path.join(out, name)) as f:
        return json.load(f)
def result(name):
    d = load(name)
    assert "result" in d, (name, d.get("error") or d)
    return d["result"]
def err(name):
    d = load(name)
    assert "error" in d and d.get("ok") is False, (name, d)
    return d["error"]["message"]

build = result("build_default.json")
assert build["ok"] is True
assert build["generator"] == "baku-kit/chair" and build["schema"] == 1
assert build["params"] == {"seat_width": 0.46, "seat_height": 0.46, "backrest_angle": 12, "leg_style": "splayed", "material": "wood"}
assert build["units"] == "meters" and build["axes"] == {"up": "Z", "width": "X", "front": "-Y"}
assert build["counts"] == {"objects": 12, "meshes": 10, "materials": 3}, build["counts"]
assert [m["name"] for m in build["materials"]] == ["BK_Chair_Wood_Frame", "BK_Chair_Wood_Upholstery", "BK_Chair_Wood_Hardware"]

live = result("default_live.json")
assert live["object_count"] == 13, live["object_count"]  # 12 chair objects + sentinel
by_name_live = {o["name"]: o for o in live["objects"]}
sent_live = by_name_live["Existing_Sentinel"]
assert sent_live["type"] == "MESH" and sent_live["mesh"] == "Existing_SentinelMesh"
assert sent_live["props"] == {"owner": "keep-me", "note": 42}, sent_live["props"]
assert sent_live["parent"] is None
assert abs(sent_live["matrix"][3] - 1.25) < 1e-6 and abs(sent_live["matrix"][7] + 0.8) < 1e-6 and abs(sent_live["matrix"][11] - 0.35) < 1e-6

saved = load("save_default.json")
saved_res = saved.get("result", saved)
assert os.path.exists(saved_res["path"]) and saved_res["bytes"] > 100000
assert not saved_res.get("problems"), saved_res.get("problems")

reopened = result("default_reopened.json")
assert reopened["filepath"].endswith("default.blend"), reopened["filepath"]
assert reopened["object_count"] == 13
by_name = {o["name"]: o for o in reopened["objects"]}
# Sentinel survived save/reopen exactly.
assert by_name["Existing_Sentinel"] == sent_live, "sentinel changed across reopen"
# Chair hierarchy, labels, IDs, materials and parameters survived.
expected_roles = {
    "BK_Chair_Root": "root",
    "BK_Chair_Seat_Cushion": "seat.cushion",
    "BK_Chair_Seat_Apron": "seat.apron",
    "BK_Chair_Backrest_Pivot": "backrest.pivot",
    "BK_Chair_Backrest_Shell": "backrest.shell",
    "BK_Chair_Backrest_Frame": "backrest.frame",
    "BK_Chair_Leg_FL": "leg.fl", "BK_Chair_Leg_FR": "leg.fr",
    "BK_Chair_Leg_RL": "leg.rl", "BK_Chair_Leg_RR": "leg.rr",
    "BK_Chair_Stretcher_L": "stretcher.l", "BK_Chair_Stretcher_R": "stretcher.r"
}
for name, role in expected_roles.items():
    assert name in by_name, name
    ob = by_name[name]
    assert ob["props"]["bk_role"] == role
    assert isinstance(ob["props"]["bk_id"], str) and ob["props"]["bk_id"]
    assert isinstance(ob["props"]["label"], str) and ob["props"]["label"]

assert by_name["BK_Chair_Root"]["parent"] is None
assert by_name["BK_Chair_Backrest_Pivot"]["parent"] == "BK_Chair_Root"
assert by_name["BK_Chair_Backrest_Shell"]["parent"] == "BK_Chair_Backrest_Pivot"
assert by_name["BK_Chair_Backrest_Frame"]["parent"] == "BK_Chair_Backrest_Pivot"
for n in ["BK_Chair_Seat_Cushion", "BK_Chair_Seat_Apron", "BK_Chair_Leg_FL", "BK_Chair_Leg_FR",
          "BK_Chair_Leg_RL", "BK_Chair_Leg_RR", "BK_Chair_Stretcher_L", "BK_Chair_Stretcher_R"]:
    assert by_name[n]["parent"] == "BK_Chair_Root", n

# Unique bk_ids across objects, meshes, materials, collections.
ids = [x["id"] for x in reopened["bk_ids"]]
assert len(ids) == len(set(ids)), "duplicate bk_id"
assert len([x for x in reopened["bk_ids"] if x["kind"] == "object"]) == 12
assert len([x for x in reopened["bk_ids"] if x["kind"] == "mesh"]) == 10
assert len([x for x in reopened["bk_ids"] if x["kind"] == "material"]) == 3
assert len([x for x in reopened["bk_ids"] if x["kind"] == "collection"]) == 1
for x in reopened["bk_ids"]:
    assert x["id"].startswith("baku-kit/chair/v1/"), x

# Collection membership.
colls = reopened["collections"]
assert [c["name"] for c in colls] == ["BK_Chair"], colls
assert set(colls[0]["objects"]) == set(expected_roles), colls[0]["objects"]
assert colls[0]["props"]["bk_id"] == "baku-kit/chair/v1/collection/chair"
assert colls[0]["props"]["bk_preset"] == "wood" and colls[0]["props"]["bk_leg_style"] == "splayed"

# Retained parameters.
root = by_name["BK_Chair_Root"]
assert json.loads(root["props"]["bk_params"]) == build["params"]
assert abs(root["props"]["bk_param_seat_width"] - 0.46) < 1e-6
assert abs(root["props"]["bk_param_seat_height"] - 0.46) < 1e-6
assert root["props"]["bk_param_backrest_angle"] == 12
assert root["props"]["bk_param_leg_style"] == "splayed"
assert root["props"]["bk_param_material"] == "wood"
assert root["props"]["bk_units"] == "meters" and root["props"]["bk_up_axis"] == "Z"
assert root["props"]["bk_width_axis"] == "X" and root["props"]["bk_front_axis"] == "-Y"
assert root["props"]["bk_generator"] == "baku-kit/chair" and root["props"]["bk_schema"] == 1
assert abs(root["props"]["bk_seat_depth"] - 0.4416) < 1e-5

# Dimensions and orientation: metres, Z up, X width, front -Y.
cushion = by_name["BK_Chair_Seat_Cushion"]
assert abs(cushion["bounds"]["size"][0] - 0.46) < 2e-4, cushion["bounds"]
assert abs(cushion["bounds"]["size"][1] - 0.4416) < 2e-4, cushion["bounds"]
assert abs(cushion["bounds"]["max"][2] - 0.46) < 2e-4, cushion["bounds"]
assert abs(cushion["bounds"]["min"][2] - 0.39) < 2e-4, cushion["bounds"]
assert abs(cushion["bounds"]["max"][0] + cushion["bounds"]["min"][0]) < 2e-4
shell = by_name["BK_Chair_Backrest_Shell"]
assert shell["bounds"]["min"][1] > 0.15 and shell["bounds"]["max"][1] > cushion["bounds"]["max"][1]
assert shell["bounds"]["max"][2] > 0.75
pivot = by_name["BK_Chair_Backrest_Pivot"]
assert pivot["world_location"][1] > 0.2 and pivot["world_location"][2] > 0.35
assert abs(pivot["rotation_euler"][0] + math.radians(12)) < 1e-5
for n in ["BK_Chair_Leg_FL", "BK_Chair_Leg_FR", "BK_Chair_Leg_RL", "BK_Chair_Leg_RR"]:
    assert abs(by_name[n]["bounds"]["min"][2]) < 5e-4, (n, by_name[n]["bounds"])
assert by_name["BK_Chair_Leg_FL"]["bounds"]["max"][1] < 0, "front legs must sit toward -Y"
assert by_name["BK_Chair_Leg_RL"]["bounds"]["min"][1] > 0, "rear legs must sit toward +Y"

# Material slots and assignments.
assert cushion["material_slots"] == ["BK_Chair_Wood_Upholstery", "BK_Chair_Wood_Hardware"]
assert set(cushion["material_face_counts"]) == {"0", "1"}
assert by_name["BK_Chair_Seat_Apron"]["material_slots"] == ["BK_Chair_Wood_Frame"]
assert by_name["BK_Chair_Leg_FL"]["material_slots"] == ["BK_Chair_Wood_Frame", "BK_Chair_Wood_Hardware"]
assert by_name["BK_Chair_Leg_FL"]["material_face_counts"].get("1", 0) > 0
assert shell["material_slots"] == ["BK_Chair_Wood_Upholstery", "BK_Chair_Wood_Hardware"]
assert by_name["BK_Chair_Backrest_Frame"]["material_slots"] == ["BK_Chair_Wood_Frame", "BK_Chair_Wood_Hardware"]
assert all(m["nodes"] >= 2 for m in reopened["materials"])
assert {"BK_Chair_Wood_Frame", "BK_Chair_Wood_Upholstery", "BK_Chair_Wood_Hardware"} == {m["name"] for m in reopened["materials"]}

# Mesh quality: closed manifold islands, outward normals, no degenerate triangles.
def quality(name):
    q = [r for r in result(name) if r["name"].startswith("BK_Chair_")]
    assert len(q) == 10, q
    for row in q:
        assert row["bad_edges"] == 0, row
        assert row["degenerate_triangles"] == 0, row
        assert row["islands"] >= 1 and all(v > 0 for v in row["volumes"]), row
    return q
q_live = quality("default_quality.json")
q_re = quality("default_reopened_quality.json")
assert {r["name"] for r in q_live} == {r["name"] for r in q_re}

# Collision refusal left the reopened scene untouched.
msg = err("collide_existing.json")
assert "refusing collision" in msg and "BK_Chair_Seat_Cushion" in msg, msg
after_col = result("default_after_collision.json")
assert after_col["objects"] == reopened["objects"], "collision attempt changed objects"
assert after_col["meshes"] == reopened["meshes"], "collision attempt changed meshes"
assert after_col["materials"] == reopened["materials"], "collision attempt changed materials"
assert after_col["collections"] == reopened["collections"], "collision attempt changed collections"
print("ok: default build, sentinel safety, save/reopen, mesh quality, collision refusal, params, hierarchy, materials")
PY
"$BA" --session "$SESSION_REOPEN" session.shutdown >/dev/null 2>&1 || true

# ---------------------------------------------------------------------------
# 2. Collision refusal (name and bk_id) and parameter validation
# ---------------------------------------------------------------------------

log "2. Collision refusal with unrelated objects and parameter validation"
reset_session "$SESSION_COLLIDE"
"$BA" --session "$SESSION_COLLIDE" script --json '{"code":"function cube(name) { const me = D.meshes.new(name + \"Mesh\"); me.from_pydata([[0,0,0],[0.1,0,0],[0.1,0.1,0],[0,0.1,0],[0,0,0.1],[0.1,0,0.1],[0.1,0.1,0.1],[0,0.1,0.1]],[],[[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]); me.update(); return D.objects.new(name, me); } const a = cube(\"BK_Chair_Seat_Cushion\"); C.scene.collection.objects.link(a); a[\"owner\"] = \"unrelated\"; const b = cube(\"Keep_Me_Name\"); b.location = [2,0,0]; b[\"owner\"] = \"unrelated2\"; C.scene.collection.objects.link(b); return 2;"}' > /dev/null
if build_chair "$SESSION_COLLIDE" '{}' "$OUT_DIR/collide_name.json"; then fail "name collision not refused"; fi
probe_scene "$SESSION_COLLIDE" "$OUT_DIR/collide_name_scene.json"

reset_session "$SESSION_COLLIDE"
"$BA" --session "$SESSION_COLLIDE" script --json '{"code":"const me = D.meshes.new(\"ForeignMesh\"); me.from_pydata([[0,0,0],[1,0,0],[0,1,0]],[],[[0,1,2]]); me.update(); const ob = D.objects.new(\"Not_A_Chair\", me); C.scene.collection.objects.link(ob); ob[\"bk_id\"] = \"baku-kit/chair/v1/object/leg.fl\"; ob[\"owner\"] = \"foreign\"; return 1;"}' > /dev/null
if build_chair "$SESSION_COLLIDE" '{}' "$OUT_DIR/collide_bkid.json"; then fail "bk_id collision not refused"; fi
probe_scene "$SESSION_COLLIDE" "$OUT_DIR/collide_bkid_scene.json"

reset_session "$SESSION_COLLIDE"
"$BA" --session "$SESSION_COLLIDE" script --json '{"code":"const me = D.meshes.new(\"ForeignMeshWithBkId\"); me.from_pydata([[0,0,0],[1,0,0],[0,1,0]],[],[[0,1,2]]); me.update(); me[\"bk_id\"] = \"baku-kit/chair/v1/mesh/seat.cushion\"; me[\"owner\"] = \"foreign-mesh\"; const ob = D.objects.new(\"Not_A_Chair_Mesh\", me); C.scene.collection.objects.link(ob); return 1;"}' > /dev/null
if build_chair "$SESSION_COLLIDE" '{}' "$OUT_DIR/collide_mesh_bkid.json"; then fail "mesh bk_id collision not refused"; fi
probe_scene "$SESSION_COLLIDE" "$OUT_DIR/collide_mesh_bkid_scene.json"

reset_session "$SESSION_COLLIDE"
"$BA" --session "$SESSION_COLLIDE" script --json '{"code":"const coll = D.collections.new(\"BK_Chair\"); coll[\"owner\"] = \"foreign-collection\"; return 1;"}' > /dev/null
if build_chair "$SESSION_COLLIDE" '{}' "$OUT_DIR/collide_collection.json"; then fail "collection collision not refused"; fi
probe_scene "$SESSION_COLLIDE" "$OUT_DIR/collide_collection_scene.json"

reset_session "$SESSION_COLLIDE"
"$BA" --session "$SESSION_COLLIDE" script --json '{"code":"const me = D.meshes.new(\"ValidationSentinelMesh\"); me.from_pydata([[0,0,0],[1,0,0],[0,1,0]],[],[[0,1,2]]); me.update(); const ob = D.objects.new(\"Validation_Sentinel\", me); C.scene.collection.objects.link(ob); ob[\"owner\"] = \"keep\"; return 1;"}' > /dev/null
if build_chair "$SESSION_COLLIDE" '{"seat_width":46}' "$OUT_DIR/invalid_units.json"; then fail "centimetre-width input was accepted as metres"; fi
if build_chair "$SESSION_COLLIDE" '{"leg_style":"folding"}' "$OUT_DIR/invalid_leg_style.json"; then fail "invalid leg_style accepted"; fi
if build_chair "$SESSION_COLLIDE" '{"material":"plastic"}' "$OUT_DIR/invalid_material.json"; then fail "invalid material accepted"; fi
if build_chair "$SESSION_COLLIDE" '{"backrest_angle":45}' "$OUT_DIR/invalid_angle.json"; then fail "out-of-range backrest_angle accepted"; fi
if build_chair "$SESSION_COLLIDE" '{"extra_key":1}' "$OUT_DIR/invalid_key.json"; then fail "unknown parameter accepted"; fi
probe_scene "$SESSION_COLLIDE" "$OUT_DIR/invalid_scene.json"

python3 - <<'PY'
import json, os
out = os.environ["OUT_DIR"]
def load(n):
    with open(os.path.join(out, n)) as f: return json.load(f)
def res(n):
    d = load(n); assert "result" in d, (n, d); return d["result"]
def err(n):
    d = load(n); assert d.get("ok") is False and "error" in d, (n, d); return d["error"]["message"]

msg = err("collide_name.json")
assert "refusing collision" in msg and "object 'BK_Chair_Seat_Cushion'" in msg and "object 'Keep_Me_Name'" not in msg, msg
sc = res("collide_name_scene.json")
assert sc["object_count"] == 2 and sc["material_count"] == 0 and sc["collections"] == []
by = {o["name"]: o for o in sc["objects"]}
assert by["BK_Chair_Seat_Cushion"]["props"] == {"owner": "unrelated"}
assert by["Keep_Me_Name"]["props"] == {"owner": "unrelated2"} and by["Keep_Me_Name"]["bounds"]["min"] != [0, 0, 0]

msg = err("collide_bkid.json")
assert "refusing collision" in msg and "bk_id 'baku-kit/chair/v1/object/leg.fl'" in msg, msg
sc = res("collide_bkid_scene.json")
assert sc["object_count"] == 1 and sc["material_count"] == 0 and sc["mesh_count"] == 1
assert sc["objects"][0]["name"] == "Not_A_Chair" and sc["objects"][0]["props"]["owner"] == "foreign"
assert [m["name"] for m in sc["meshes"]] == ["ForeignMesh"]

msg = err("collide_mesh_bkid.json")
assert "refusing collision" in msg and "bk_id 'baku-kit/chair/v1/mesh/seat.cushion'" in msg, msg
sc = res("collide_mesh_bkid_scene.json")
assert sc["object_count"] == 1 and sc["material_count"] == 0 and sc["collections"] == []
assert sc["objects"][0]["name"] == "Not_A_Chair_Mesh"
assert sc["meshes"][0]["name"] == "ForeignMeshWithBkId" and sc["meshes"][0]["props"]["owner"] == "foreign-mesh"

msg = err("collide_collection.json")
assert "refusing collision" in msg and "collection 'BK_Chair'" in msg, msg
sc = res("collide_collection_scene.json")
assert sc["object_count"] == 0 and sc["material_count"] == 0 and len(sc["collections"]) == 1
assert sc["collections"][0]["name"] == "BK_Chair" and sc["collections"][0]["props"]["owner"] == "foreign-collection"

assert "metres" in err("invalid_units.json") and "seat_width" in err("invalid_units.json")
assert "leg_style" in err("invalid_leg_style.json")
assert "material" in err("invalid_material.json")
assert "backrest_angle" in err("invalid_angle.json")
assert "unknown parameter" in err("invalid_key.json") and "extra_key" in err("invalid_key.json")
sc = res("invalid_scene.json")
assert sc["object_count"] == 1 and sc["mesh_count"] == 1 and sc["material_count"] == 0 and sc["collections"] == []
assert sc["objects"][0]["name"] == "Validation_Sentinel" and sc["objects"][0]["props"] == {"owner": "keep"}
print("ok: name and bk_id collisions refused without changes; invalid parameters rejected cleanly")
PY
"$BA" --session "$SESSION_COLLIDE" session.shutdown >/dev/null 2>&1 || true

# ---------------------------------------------------------------------------
# 3. 40 cm vs 50 cm seat widths
# ---------------------------------------------------------------------------

log "3. Seat widths 40 cm vs 50 cm"
reset_session "$SESSION_WIDTH"
build_chair "$SESSION_WIDTH" '{"seat_width":0.40}' "$OUT_DIR/build_40.json"
probe_scene "$SESSION_WIDTH" "$OUT_DIR/width_40.json"
reset_session "$SESSION_WIDTH"
build_chair "$SESSION_WIDTH" '{"seat_width":0.50}' "$OUT_DIR/build_50.json"
probe_scene "$SESSION_WIDTH" "$OUT_DIR/width_50.json"

python3 - <<'PY'
import json, os
out = os.environ["OUT_DIR"]
def res(n):
    with open(os.path.join(out, n)) as f: d = json.load(f)
    assert "result" in d, (n, d); return d["result"]
r40, r50 = res("width_40.json"), res("width_50.json")
objects = {}
for label, r, w in [("40cm", r40, 0.40), ("50cm", r50, 0.50)]:
    assert r["object_count"] == 12 and r["material_count"] == 3 and r["mesh_count"] == 10
    by = {o["name"]: o for o in r["objects"]}
    c = by["BK_Chair_Seat_Cushion"]["bounds"]
    assert abs(c["size"][0] - w) < 2e-4, (label, c)
    assert abs(c["max"][0] + c["min"][0]) < 2e-4, (label, c)
    assert abs(c["max"][2] - 0.46) < 2e-4, (label, c)
    assert abs(c["min"][2] - 0.39) < 2e-4, (label, c)
    params = json.loads(by["BK_Chair_Root"]["props"]["bk_params"])
    assert abs(params["seat_width"] - w) < 1e-9 and params["seat_height"] == 0.46
    assert abs(by["BK_Chair_Root"]["props"]["bk_param_seat_width"] - w) < 1e-6
    # Overall seat width is the widest X extent of the chair.
    xs = [o["bounds"]["min"][0] for o in r["objects"] if o.get("bounds")] + [o["bounds"]["max"][0] for o in r["objects"] if o.get("bounds")]
    assert abs((max(xs) - min(xs)) - w) < 2e-4, (label, min(xs), max(xs))
    # Backrest scales moderately with seat width.
    assert abs(by["BK_Chair_Backrest_Shell"]["bounds"]["size"][0] - w * 0.92) < 3e-4
    for n in ["BK_Chair_Leg_FL", "BK_Chair_Leg_FR", "BK_Chair_Leg_RL", "BK_Chair_Leg_RR"]:
        assert abs(by[n]["bounds"]["min"][2]) < 5e-4
    objects[label] = ({o["name"]: o["props"]["bk_id"] for o in r["objects"]},
                      {m["name"] for m in r["materials"]})
# Stable IDs and material names across widths.
assert objects["40cm"] == objects["50cm"]
print("ok: 40 cm and 50 cm widths measure exactly, center on X=0, keep Y front and stable IDs")
PY

# ---------------------------------------------------------------------------
# 4. Backrest angle changes leave legs and seat untouched
# ---------------------------------------------------------------------------

log "4. Backrest angle change without moving legs"
reset_session "$SESSION_WIDTH"
build_chair "$SESSION_WIDTH" '{"backrest_angle":8}' "$OUT_DIR/build_back8.json"
probe_scene "$SESSION_WIDTH" "$OUT_DIR/back_8.json"
reset_session "$SESSION_WIDTH"
build_chair "$SESSION_WIDTH" '{"backrest_angle":24}' "$OUT_DIR/build_back24.json"
probe_scene "$SESSION_WIDTH" "$OUT_DIR/back_24.json"

python3 - <<'PY'
import json, os, math
out = os.environ["OUT_DIR"]
def res(n):
    with open(os.path.join(out, n)) as f: d = json.load(f)
    assert "result" in d, (n, d); return d["result"]
p8, p24 = res("back_8.json"), res("back_24.json")
b8 = {o["name"]: o for o in p8["objects"]}
b24 = {o["name"]: o for o in p24["objects"]}
fixed = ["BK_Chair_Leg_FL", "BK_Chair_Leg_FR", "BK_Chair_Leg_RL", "BK_Chair_Leg_RR",
         "BK_Chair_Stretcher_L", "BK_Chair_Stretcher_R", "BK_Chair_Seat_Cushion", "BK_Chair_Seat_Apron"]
for n in fixed:
    a, b = b8[n], b24[n]
    assert a["matrix"] == b["matrix"], (n, "matrix moved")
    assert a["vertex_hash"] == b["vertex_hash"], (n, "mesh vertices changed")
    assert a["topology_hash"] == b["topology_hash"], (n, "mesh topology changed")
    assert a["bounds"] == b["bounds"], (n, "bounds changed")
    assert a["props"] == b["props"]
assert b8["BK_Chair_Backrest_Pivot"]["rotation_euler"][0] != b24["BK_Chair_Backrest_Pivot"]["rotation_euler"][0]
assert abs(b8["BK_Chair_Backrest_Pivot"]["rotation_euler"][0] + math.radians(8)) < 1e-5
assert abs(b24["BK_Chair_Backrest_Pivot"]["rotation_euler"][0] + math.radians(24)) < 1e-5
for n in ["BK_Chair_Backrest_Shell", "BK_Chair_Backrest_Frame"]:
    assert b8[n]["matrix"] != b24[n]["matrix"], n
    assert b8[n]["bounds"] != b24[n]["bounds"], n
s8, s24 = b8["BK_Chair_Backrest_Shell"]["bounds"], b24["BK_Chair_Backrest_Shell"]["bounds"]
assert s24["max"][1] > s8["max"][1] + 0.05, "reclining should move the shell top toward +Y (back)"
assert s24["max"][2] < s8["max"][2] - 0.01, "reclining should lower the shell top"
assert json.loads(b8["BK_Chair_Root"]["props"]["bk_params"])["backrest_angle"] == 8
assert json.loads(b24["BK_Chair_Root"]["props"]["bk_params"])["backrest_angle"] == 24
ids8 = sorted(x["id"] for x in p8["bk_ids"])
ids24 = sorted(x["id"] for x in p24["bk_ids"])
assert ids8 == ids24, "bk_ids changed across backrest angle"
print("ok: 8 deg -> 24 deg moves only backrest pivot/shell/frame; legs, stretchers and seat are bit-identical")
PY

# ---------------------------------------------------------------------------
# 5. Remaining leg styles and material presets
# ---------------------------------------------------------------------------

log "5. Leg styles and material presets"
for combo in "metal straight" "solid sled"; do
  set -- $combo
  mat=$1; leg=$2
  reset_session "$SESSION_STYLES"
  build_chair "$SESSION_STYLES" "{\"material\":\"$mat\",\"leg_style\":\"$leg\"}" "$OUT_DIR/build_${mat}_${leg}.json"
  probe_scene "$SESSION_STYLES" "$OUT_DIR/scene_${mat}_${leg}.json"
  probe_quality "$SESSION_STYLES" "$OUT_DIR/quality_${mat}_${leg}.json"
done

python3 - <<'PY'
import json, os
out = os.environ["OUT_DIR"]
def res(n):
    with open(os.path.join(out, n)) as f: d = json.load(f)
    assert "result" in d, (n, d); return d["result"]
def check(mat, leg, expected_objects, expected_leg_names, expected_mesh_count):
    b = res(f"build_{mat}_{leg}.json")
    p = res(f"scene_{mat}_{leg}.json")
    q = res(f"quality_{mat}_{leg}.json")
    assert b["params"]["material"] == mat and b["params"]["leg_style"] == leg
    prefix = {"wood": "BK_Chair_Wood_", "metal": "BK_Chair_Metal_", "solid": "BK_Chair_Solid_"}[mat]
    assert [m["name"] for m in b["materials"]] == [prefix + "Frame", prefix + "Upholstery", prefix + "Hardware"]
    assert sorted(o["name"] for o in p["objects"]) == sorted(expected_objects)
    assert p["material_count"] == 3 and p["mesh_count"] == expected_mesh_count and p["object_count"] == len(expected_objects)
    by = {o["name"]: o for o in p["objects"]}
    assert sorted(n for n in by if by[n]["props"].get("bk_role", "").startswith(("leg.", "stretcher."))) == sorted(expected_leg_names)
    assert by["BK_Chair_Seat_Cushion"]["material_slots"] == [prefix + "Upholstery", prefix + "Hardware"]
    assert by["BK_Chair_Backrest_Shell"]["material_slots"] == [prefix + "Upholstery", prefix + "Hardware"]
    assert by["BK_Chair_Seat_Apron"]["material_slots"] == [prefix + "Frame"]
    if leg == "sled":
        assert "BK_Chair_Backrest_Frame" in by  # frame uses frame + hardware
        assert by["BK_Chair_Backrest_Frame"]["material_slots"] == [prefix + "Frame", prefix + "Hardware"]
    else:
        assert by["BK_Chair_Leg_FL"]["material_slots"] == [prefix + "Frame", prefix + "Hardware"]
    for o in p["objects"]:
        assert "bk_id" in o["props"] and "label" in o["props"]
    ids = [x["id"] for x in p["bk_ids"]]
    assert len(ids) == len(set(ids))
    assert len(ids) == len(p["objects"]) + p["mesh_count"] + 3 + 1
    c = by["BK_Chair_Seat_Cushion"]["bounds"]
    assert abs(c["size"][0] - 0.46) < 2e-4 and abs(c["max"][2] - 0.46) < 2e-4
    floor_meshes = [n for n in by if n.startswith("BK_Chair_Leg_") and "Crossbar" not in n]
    assert floor_meshes
    for n in floor_meshes:
        assert abs(by[n]["bounds"]["min"][2]) < 5e-4, (n, by[n]["bounds"])
    assert q, "quality probe empty"
    for row in q:
        assert row["bad_edges"] == 0, row
        assert row["degenerate_triangles"] == 0, row
        assert row["islands"] >= 1 and all(v > 0 for v in row["volumes"]), row
    print(f"ok: {mat}/{leg} preset builds cleanly with {expected_mesh_count} meshes and closed outward geometry")

splayed = ["BK_Chair_Root", "BK_Chair_Seat_Cushion", "BK_Chair_Seat_Apron", "BK_Chair_Backrest_Pivot",
           "BK_Chair_Backrest_Shell", "BK_Chair_Backrest_Frame", "BK_Chair_Leg_FL", "BK_Chair_Leg_FR",
           "BK_Chair_Leg_RL", "BK_Chair_Leg_RR", "BK_Chair_Stretcher_L", "BK_Chair_Stretcher_R"]
sled = ["BK_Chair_Root", "BK_Chair_Seat_Cushion", "BK_Chair_Seat_Apron", "BK_Chair_Backrest_Pivot",
        "BK_Chair_Backrest_Shell", "BK_Chair_Backrest_Frame", "BK_Chair_Leg_Rail_L", "BK_Chair_Leg_Rail_R",
        "BK_Chair_Leg_Crossbar_F", "BK_Chair_Leg_Crossbar_R"]
check("metal", "straight", splayed, ["BK_Chair_Leg_FL", "BK_Chair_Leg_FR", "BK_Chair_Leg_RL", "BK_Chair_Leg_RR",
                                     "BK_Chair_Stretcher_L", "BK_Chair_Stretcher_R"], 10)
check("solid", "sled", sled, ["BK_Chair_Leg_Rail_L", "BK_Chair_Leg_Rail_R",
                              "BK_Chair_Leg_Crossbar_F", "BK_Chair_Leg_Crossbar_R"], 8)
PY

# ---------------------------------------------------------------------------
# 6. Native glTF export with export_extras:true and GLB round trip
# ---------------------------------------------------------------------------

log "6. Native GLB export (export_extras:true) and round-trip"
reset_session "$SESSION_RT"
build_chair "$SESSION_RT" '{}' "$OUT_DIR/build_rt.json"
probe_scene "$SESSION_RT" "$OUT_DIR/rt_source.json"
"$BA" --session "$SESSION_RT" script "$OUT_DIR/export_glb.js" --params "{\"path\":\"$OUT_DIR/chair.glb\"}" > "$OUT_DIR/rt_export.json" 2>&1
reset_session "$SESSION_IMPORT"
"$BA" --session "$SESSION_IMPORT" asset.import --json "{\"path\":\"$OUT_DIR/chair.glb\"}" > "$OUT_DIR/rt_import_cli.json" 2>&1
probe_scene "$SESSION_IMPORT" "$OUT_DIR/rt_import.json"

python3 - <<'PY'
import json, os, struct, math
out = os.environ["OUT_DIR"]
def load(n):
    with open(os.path.join(out, n)) as f: return json.load(f)
def res(n):
    d = load(n); assert "result" in d, (n, d); return d["result"]

exp = load("rt_export.json")
assert "result" in exp, exp
assert exp["result"]["ops"] == ["FINISHED"], exp["result"]
warnings = exp.get("warnings") or []
assert any("bump mapping is not exported" in w for w in warnings), warnings
glb_path = os.path.join(out, "chair.glb")
assert os.path.getsize(glb_path) > 50000
with open(glb_path, "rb") as f:
    blob = f.read()
magic, version, length = struct.unpack("<4sII", blob[:12])
assert magic == b"glTF" and version == 2 and length == len(blob)
chunk_len, chunk_type = struct.unpack("<I4s", blob[12:20])
assert chunk_type == b"JSON"
gltf = json.loads(blob[20:20 + chunk_len])
assert len(gltf["nodes"]) == 12 and len(gltf["meshes"]) == 10 and len(gltf["materials"]) == 3
nodes = {n["name"]: n for n in gltf["nodes"]}
root = nodes["BK_Chair_Root"]
pivot = nodes["BK_Chair_Backrest_Pivot"]
def node_index(name):
    return next(i for i, n in enumerate(gltf["nodes"]) if n.get("name") == name)
assert node_index("BK_Chair_Backrest_Pivot") in root["children"]
assert node_index("BK_Chair_Backrest_Shell") in pivot["children"]
assert node_index("BK_Chair_Backrest_Frame") in pivot["children"]
assert node_index("BK_Chair_Leg_FL") in root["children"]
assert node_index("BK_Chair_Leg_FR") in root["children"]
assert node_index("BK_Chair_Leg_RL") in root["children"]
assert node_index("BK_Chair_Leg_RR") in root["children"]
assert node_index("BK_Chair_Seat_Cushion") in root["children"]
assert node_index("BK_Chair_Seat_Apron") in root["children"]
for name, n in nodes.items():
    ex = n.get("extras")
    assert ex and ex.get("bk_id") and ex.get("label"), (name, ex)
    assert ex.get("bk_role"), (name, ex)
root_ex = root["extras"]
assert json.loads(root_ex["bk_params"]) == {"seat_width": 0.46, "seat_height": 0.46, "backrest_angle": 12, "leg_style": "splayed", "material": "wood"}
assert root_ex["bk_units"] == "meters" and root_ex["bk_up_axis"] == "Z" and root_ex["bk_front_axis"] == "-Y"
assert root_ex["bk_width_axis"] == "X"
mats = {m["name"]: m for m in gltf["materials"]}
for name, role in [("BK_Chair_Wood_Frame", "frame"), ("BK_Chair_Wood_Upholstery", "upholstery"), ("BK_Chair_Wood_Hardware", "hardware")]:
    m = mats[name]
    assert m["extras"]["bk_id"] == "baku-kit/chair/v1/material/wood_" + role
    assert m["extras"]["bk_role"] == role and m["extras"]["bk_preset"] == "wood"
    assert "baseColorFactor" in m["pbrMetallicRoughness"], m
assert abs(mats["BK_Chair_Wood_Frame"]["pbrMetallicRoughness"]["baseColorFactor"][0] - 0.128) < 1e-5

imp_cli = load("rt_import_cli.json")
assert not imp_cli.get("error"), imp_cli
source = res("rt_source.json")
imported = res("rt_import.json")

def by_name(p): return {o["name"]: o for o in p["objects"]}
s_objs, i_objs = by_name(source), by_name(imported)
assert set(s_objs) == set(i_objs), (set(s_objs) ^ set(i_objs))
assert imported["object_count"] == source["object_count"] == 12
assert imported["mesh_count"] == source["mesh_count"] == 10
assert imported["material_count"] == source["material_count"] == 3

def prop_equal(a, b, label):
    if isinstance(a, (int, float)) and isinstance(b, (int, float)):
        assert abs(float(a) - float(b)) <= 1e-4 * max(1.0, abs(float(a))), (label, a, b)
    else:
        assert a == b, (label, a, b)

max_bound_diff = 0.0
max_matrix_diff = 0.0
for name in s_objs:
    a, b = s_objs[name], i_objs[name]
    assert a["type"] == b["type"] and a["parent"] == b["parent"], name
    for k in range(16):
        d = abs(a["matrix"][k] - b["matrix"][k])
        max_matrix_diff = max(max_matrix_diff, d)
        assert d < 5e-4, (name, "matrix", k, a["matrix"][k], b["matrix"][k])
    # Custom properties on every object survive; numbers may round-trip as floats.
    for key, value in a["props"].items():
        assert key in b["props"], (name, key)
        prop_equal(value, b["props"][key], f"{name}.{key}")
    if a["type"] == "MESH":
        for k in range(3):
            d = abs(a["bounds"]["min"][k] - b["bounds"]["min"][k])
            max_bound_diff = max(max_bound_diff, d)
            assert d < 5e-4, (name, "bounds min", k, a["bounds"]["min"][k], b["bounds"]["min"][k])
            d = abs(a["bounds"]["max"][k] - b["bounds"]["max"][k])
            max_bound_diff = max(max_bound_diff, d)
            assert d < 5e-4, (name, "bounds max", k, a["bounds"]["max"][k], b["bounds"]["max"][k])
        assert a["material_slots"] == b["material_slots"], (name, a["material_slots"], b["material_slots"])
        assert set(a["material_face_counts"]) == set(b["material_face_counts"]), name
        for key in ("bk_id", "bk_object_id", "label"):
            assert a["mesh_props"].get(key) == b["mesh_props"].get(key), (name, key)
assert sum(o["triangles"] for o in source["objects"] if o["type"] == "MESH") == \
       sum(o["triangles"] for o in imported["objects"] if o["type"] == "MESH")

# Root parameters survive reimport.
iroot = i_objs["BK_Chair_Root"]["props"]
assert json.loads(iroot["bk_params"]) == json.loads(s_objs["BK_Chair_Root"]["props"]["bk_params"])
for key in ("bk_units", "bk_up_axis", "bk_width_axis", "bk_front_axis", "bk_generator", "bk_kind", "bk_material", "bk_leg_style"):
    assert iroot[key] == s_objs["BK_Chair_Root"]["props"][key], key
for key, val in [("bk_param_seat_width", 0.46), ("bk_param_seat_height", 0.46), ("bk_param_backrest_angle", 12), ("bk_seat_depth", 0.4416)]:
    assert abs(iroot[key] - val) < 1e-4, (key, iroot[key])

# Deliberately measure and report what the native GLB path loses.
losses = []
if not imported["collections"]:
    losses.append("collection BK_Chair and its membership are not restored by the GLB importer")
if all(not m["props"] for m in imported["materials"]):
    losses.append("material custom properties (bk_id/label/bk_role/bk_preset) are written to GLB extras but not restored on import")
src_nodes = {m["name"]: m["nodes"] for m in source["materials"]}
imp_nodes = {m["name"]: m["nodes"] for m in imported["materials"]}
if any(imp_nodes[n] < src_nodes[n] for n in src_nodes):
    losses.append("procedural shader graphs are not exported: materials drop to Principled + Output (wood grain / fabric noise / leather bump lost)")
bump_warns = [w for w in warnings if "bump mapping is not exported" in w]
if bump_warns:
    losses.append(f"native exporter warned for {len(bump_warns)} procedural bump graph(s): bump maps become no-op in GLB")
src_mats = {m["name"]: m for m in source["materials"]}
imp_mats = {m["name"]: m for m in imported["materials"]}
if abs(src_mats["BK_Chair_Wood_Upholstery"]["sheen_weight"] - imp_mats["BK_Chair_Wood_Upholstery"]["sheen_weight"]) > 1e-4:
    losses.append(
        "sheen weight is approximated through KHR_materials_sheen: authored %.2f on wood upholstery becomes %.2f after import (Sheen Tint drives sheenColorFactor)"
        % (src_mats["BK_Chair_Wood_Upholstery"]["sheen_weight"], imp_mats["BK_Chair_Wood_Upholstery"]["sheen_weight"])
    )
if any(i_objs[n]["vertices"] != s_objs[n]["vertices"] or i_objs[n]["polygons"] != s_objs[n]["polygons"] for n in s_objs if s_objs[n]["type"] == "MESH"):
    losses.append("glTF triangulates n-gons and splits vertices at normals/material seams, so source vertex/face counts change although triangle count and bounds match")
# Base PBR factors that do survive are checked explicitly.
for name in ("BK_Chair_Wood_Frame", "BK_Chair_Wood_Upholstery", "BK_Chair_Wood_Hardware"):
    for key in ("base_color", "metallic", "roughness"):
        prop_equal(src_mats[name][key], imp_mats[name][key], f"{name}.{key}")

with open(os.path.join(out, "glb_losses.txt"), "w") as f:
    for line in losses:
        f.write(line + "\n")
print(f"ok: GLB JSON has 12 nodes, 10 meshes, 3 materials and exported extras; import restores hierarchy/extras/slots/bounds (max matrix diff {max_matrix_diff:.2e}, bounds diff {max_bound_diff:.2e}, triangles identical)")
print(f"GLB round-trip losses ({len(losses)}):")
for line in losses:
    print("  - " + line)
PY

# ---------------------------------------------------------------------------
# 7. Rendered preview (Cycles CPU, no GPU required)
# ---------------------------------------------------------------------------

if [[ "${CHAIR_SKIP_PREVIEW:-0}" == "1" ]]; then
  log "7. Preview render skipped (CHAIR_SKIP_PREVIEW=1)"
else
  log "7. Rendered preview (Cycles CPU)"
  PW="${CHAIR_PREVIEW_WIDTH:-720}"
  PH="${CHAIR_PREVIEW_HEIGHT:-864}"
  PS="${CHAIR_PREVIEW_SAMPLES:-24}"
  "$BA" --session "$SESSION_RT" script "$OUT_DIR/studio.js" > "$OUT_DIR/studio.json" 2>&1
  "$BA" --session "$SESSION_RT" render.frame --json "{\"path\":\"$OUT_DIR/chair-preview.png\",\"width\":$PW,\"height\":$PH,\"samples\":$PS,\"engine\":\"CYCLES\",\"device\":\"CPU\"}" > "$OUT_DIR/preview_render.json" 2>&1
  python3 - <<'PY'
import json, os
out = os.environ["OUT_DIR"]
d = json.load(open(os.path.join(out, "preview_render.json")))
r = d.get("result", d)
assert not d.get("error"), d
assert os.path.exists(os.path.join(out, "chair-preview.png"))
assert os.path.getsize(os.path.join(out, "chair-preview.png")) > 10000
stats = r.get("stats") or {}
assert stats.get("is_blank") is False, stats
assert stats.get("width", 0) > 0 and stats.get("height", 0) > 0
assert r.get("engine") == "CYCLES" and r.get("device") == "CPU"
print(f"ok: preview rendered at {stats.get('width')}x{stats.get('height')} with {r.get('samples')} samples in {int(r.get('render_ms', 0))} ms")
print("preview:", os.path.join(out, "chair-preview.png"))
PY
fi

log "PASS: Baku $BAKU_VERSION chair generator tests passed"
printf 'Output directory: %s\n' "$OUT_DIR"
if [[ "$KEEP_OUT" != "1" ]]; then
  printf 'Output directory is temporary and will be removed on exit.\n'
fi
