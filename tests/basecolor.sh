#!/usr/bin/env bash
# Base-color CPU EMIT first sample regression tests on Baku 0.7.5.
#
# Uses BK_BA when set, otherwise `ba` on PATH. Needs python3, jq and ImageMagick
# 6-compatible `convert`. Covers live-node Principled tracing, emission isolation,
# metallic-1 and decoy nodes, source/target UV locking, multi-slot target image
# assignment, exact cross-slot UV overlap blocking, separate UV failures,
# transform rejection including parent-chain double-negative axes, linear 0.18
# gray to sRGB 118, external PNG readback after moving, failure-safe output and
# unchanged source blend/dependency bytes.
#
# Environment:
#   BK_BA        path to Baku 0.7.5 ba executable
#   BASECOLOR_KEEP set to 1 to keep the temporary output directory
set -euo pipefail

ROOT=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
SCRIPT="$ROOT/scripts/basecolor.js"
log() { printf '== %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

[[ -f "$SCRIPT" ]] || fail "missing $SCRIPT"
if [[ -n "${BK_BA:-}" ]]; then BA="$BK_BA"; elif command -v ba >/dev/null 2>&1; then BA=$(command -v ba); else fail "Baku 0.7.5 not found: set BK_BA or put ba on PATH"; fi
[[ -x "$BA" ]] || fail "Baku executable is not runnable: $BA"
VERSION=$("$BA" --version 2>&1 || true)
[[ "$VERSION" == *"0.7.5"* ]] || fail "Baku 0.7.5 required; got: $VERSION"
command -v python3 >/dev/null 2>&1 || fail "python3 is required"
command -v jq >/dev/null 2>&1 || fail "jq is required"
CONVERT=$(command -v convert || true)
[[ -n "$CONVERT" ]] || fail "ImageMagick 6-compatible convert is required"

WORK=$(mktemp -d "${TMPDIR:-/tmp}/bkbc.XXXXXX")
RT="$WORK/rt"
SOURCE="$WORK/source"
DELIVERY="$WORK/delivery"
MOVED="$WORK/moved"
FAILOUT="$WORK/failout"
mkdir -p "$RT" "$SOURCE/tex" "$DELIVERY" "$MOVED" "$FAILOUT"
export BAKU_GPU=0

S_MAIN="bkbc-main-$$"
S_GRAY="bkbc-gray-$$"
S_FAIL="bkbc-fail-$$"
S_REOPEN="bkbc-reopen-$$"
SESSIONS="$S_MAIN $S_GRAY $S_FAIL $S_REOPEN"

ba() { "$BA" --runtime-dir "$RT" "$@"; }
close_session() { ba --session "$1" session.shutdown >/dev/null 2>&1 || true; }
cleanup() {
  local s
  for s in $SESSIONS; do close_session "$s"; done
  if [[ "${BASECOLOR_KEEP:-0}" == "1" ]]; then printf 'Kept test outputs: %s\n' "$WORK"; else rm -rf "$WORK"; fi
}
trap cleanup EXIT

extract_result_to() {
  local raw="$1" dest="$2"
  if jq -e '(.result | type) == "object"' "$raw" >/dev/null 2>&1; then
    jq '.result' "$raw" > "$dest"; return 0
  fi
  if jq -e '(.result_file | type) == "string"' "$raw" >/dev/null 2>&1; then
    local rf; rf=$(jq -r '.result_file' "$raw"); [[ -f "$rf" ]] || return 1; cp "$rf" "$dest"; return 0
  fi
  return 1
}

run_script() {
  local session="$1" path="$2" params="$3" out="$4" root="${5:-}"
  local args=(--session "$session" script.run --path "$path")
  if [[ -n "$params" ]]; then args+=(--params "$params"); fi
  if [[ -n "$root" ]]; then args+=(--root "$root"); fi
  if ! ba "${args[@]}" > "$out" 2> "$out.err"; then
    echo "script.run failed in session $session: $path" >&2
    cat "$out" >&2 || true; cat "$out.err" >&2 || true; exit 1
  fi
  if ! jq -e '.truncated == false and (((.result | type) == "object") or ((.result_file | type) == "string"))' "$out" >/dev/null; then
    echo "script returned invalid or truncated result" >&2; head -c 2000 "$out" >&2; exit 1
  fi
  extract_result_to "$out" "$out.result" || { echo "could not read result from $out" >&2; exit 1; }
}

run_basecolor() {
  local session="$1" params="$2" out="$3"
  run_script "$session" "$SCRIPT" "$params" "$out" "$DELIVERY"
}

reset_empty() { ba --session "$1" session.reset --width 64 --height 64 >/dev/null; }
open_existing() { reset_empty "$1"; ba --session "$1" session.open --path "$2" >/dev/null; }
reset_session() {
  local session="$1"
  reset_empty "$session"
  run_script "$session" "$WORK/fixture_build.js" "{\"root\":\"$SOURCE\"}" "$WORK/build.json"
}

# ---------------------------------------------------------------------------
# 0. Generate source/delivery asymmetric texture patterns and build fixture
# ---------------------------------------------------------------------------
log "0. Generate texture fixtures and delivery copy"
python3 - "$SOURCE/tex" "$DELIVERY/tex" <<'PY'
import os, struct, sys, zlib
src_dir, dst_dir = sys.argv[1], sys.argv[2]
os.makedirs(src_dir, exist_ok=True); os.makedirs(dst_dir, exist_ok=True)

def write_png(path, quads, size=64):
    rows = []
    for y in range(size):
        row = bytearray([0])
        v = 1.0 - (y + 0.5) / size
        for x in range(size):
            u = (x + 0.5) / size
            q = (0 if u < 0.5 else 1) + (2 if v >= 0.5 else 0)
            row.extend(quads[q])
        rows.append(bytes(row))
    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xffffffff)
    data = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 2, 0, 0, 0))
    data += chunk(b"IDAT", zlib.compress(b"".join(rows))) + chunk(b"IEND", b"")
    open(path, "wb").write(data)

# Source and delivery copies deliberately differ: the script must read the live
# delivery texture resolved through //tex/pattern.png, not the source directory.
write_png(os.path.join(src_dir, "pattern.png"),
          [(220, 60, 20), (20, 180, 70), (35, 80, 220), (235, 200, 30)])
write_png(os.path.join(dst_dir, "pattern.png"),
          [(20, 190, 210), (215, 35, 175), (240, 165, 25), (35, 115, 235)])
PY
cat > "$WORK/fixture_build.js" <<'JS'
const ROOT = params.root;
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 1.0;
const img = D.images.load(ROOT + "/tex/pattern.png");
img.name = "Pattern";
img.colorspace_settings.name = "sRGB";

function makeMat(name, color, metallic, emissionColor, emissionStrength) {
  const mat = D.materials.new(name);
  mat.use_nodes = true;
  const nt = mat.node_tree;
  const bsdf = nt.nodes.get("Principled BSDF");
  bsdf.inputs.get("Base Color").default_value = color;
  bsdf.inputs.get("Metallic").default_value = metallic;
  bsdf.inputs.get("Emission Color").default_value = emissionColor;
  bsdf.inputs.get("Emission Strength").default_value = emissionStrength;
  return mat;
}
function addDecoyPrincipled(mat, color, name) {
  const nt = mat.node_tree;
  const d = nt.nodes.new("ShaderNodeBsdfPrincipled");
  d.name = name || "DecoyPrincipled";
  d.inputs.get("Base Color").default_value = color;
  return d;
}
function makeTexMat(name, metallic) {
  const mat = makeMat(name, [0.5, 0.5, 0.5, 1], metallic, [0, 1, 0, 1], 4.0);
  const nt = mat.node_tree;
  const bsdf = nt.nodes.get("Principled BSDF");
  const uv = nt.nodes.new("ShaderNodeUVMap"); uv.name = "SourceUVNode"; uv.uv_map = "SourceUV";
  const tex = nt.nodes.new("ShaderNodeTexImage"); tex.name = "BaseColorTexture"; tex.image = img; tex.interpolation = "Closest";
  nt.links.new(uv.outputs.get("UV"), tex.inputs.get("Vector"));
  for (const l of Array.from(bsdf.inputs.get("Base Color").links)) nt.links.remove(l);
  nt.links.new(tex.outputs.get("Color"), bsdf.inputs.get("Base Color"));
  addDecoyPrincipled(mat, [1, 0, 1, 1], "DecoyPrincipled");
  const vc = nt.nodes.new("ShaderNodeVertexColor"); vc.name = "DecoyVertexColor"; vc.layer_name = "Tint";
  return mat;
}
const matTexA = makeTexMat("MatTexA", 1.0);
const matTexB = makeTexMat("MatTexB", 1.0);
const unusedBad = D.materials.new("UnusedBadMat"); unusedBad.use_nodes = true;
{
  const nt = unusedBad.node_tree;
  const em = nt.nodes.new("ShaderNodeEmission"); em.inputs.get("Color").default_value = [0, 1, 1, 1];
  const out = nt.nodes.get("Material Output");
  for (const l of Array.from(out.inputs.get("Surface").links)) nt.links.remove(l);
  nt.links.new(em.outputs.get("Emission"), out.inputs.get("Surface"));
}
const matGray = makeMat("GrayMat", [0.7, 0.1, 0.1, 1], 0.0, [0, 1, 0, 1], 5.0);
addDecoyPrincipled(matGray, [1, 0, 0, 1], "GrayDecoyPrincipled");
matGray["stale_base_color"] = "[1.0, 0.0, 0.0, 1.0]";
const matSimple = makeMat("SimpleMat", [0.18, 0.18, 0.18, 1], 0.0, [0, 0, 0, 1], 0.0);

function addMeshObject(name, id, verts, faces, materials) {
  const me = D.meshes.new(name + "Mesh");
  me.from_pydata(verts, [], faces);
  me.update();
  for (const m of materials) me.materials.append(m);
  const ob = D.objects.new(name, me);
  C.scene.collection.objects.link(ob);
  ob["bk_id"] = id;
  return ob;
}
function addUvLayer(me, name, values) {
  const layer = me.uv_layers.new({ name: name });
  for (let i = 0; i < values.length; i++) {
    layer.data[i].uv.x = values[i][0];
    layer.data[i].uv.y = values[i][1];
  }
  return layer;
}
function quadUv(rect, rot) {
  const locals = [[0, 0], [1, 0], [1, 1], [0, 1]];
  const out = [];
  for (const [sx, sy] of locals) {
    let a = sx, b = sy;
    if (rot === 1) { a = 1 - sy; b = sx; }
    else if (rot === 2) { a = 1 - sx; b = 1 - sy; }
    else if (rot === 3) { a = sy; b = 1 - sx; }
    out.push([rect[0] + rect[2] * a, rect[1] + rect[3] * b]);
  }
  return out;
}
function addTint(me, color) {
  const attr = me.color_attributes.new({ name: "Tint", type: "FLOAT_COLOR", domain: "CORNER" });
  for (let i = 0; i < me.loops.length; i++) attr.data[i].color = color;
  try { me.color_attributes.active_color_index = 0; } catch (e) {}
}
function square(x0, y0, x1, y1) { return [[x0, y0], [x1, y0], [x1, y1], [x0, y1]]; }

// Main multi-slot panel: 2x2 connected quads, four asymmetric source quadrants
// mapped into a different/permuted target layout with separated islands.
{
  const verts = [
    [-0.5, -0.5, 0], [0, -0.5, 0], [0.5, -0.5, 0],
    [-0.5, 0, 0], [0, 0, 0], [0.5, 0, 0],
    [-0.5, 0.5, 0], [0, 0.5, 0], [0.5, 0.5, 0]
  ];
  const faces = [[0, 1, 4, 3], [1, 2, 5, 4], [3, 4, 7, 6], [4, 5, 8, 7]];
  const ob = addMeshObject("BcPanel", "fixture/panel", verts, faces, [matTexA, matTexB, unusedBad]);
  const me = ob.data;
  const srcRects = [[0.05, 0.05, 0.4, 0.4], [0.55, 0.05, 0.4, 0.4], [0.05, 0.55, 0.4, 0.4], [0.55, 0.55, 0.4, 0.4]];
  const dstRects = [[0.59, 0.59, 0.36, 0.36], [0.05, 0.05, 0.36, 0.36], [0.59, 0.05, 0.36, 0.36], [0.05, 0.59, 0.36, 0.36]];
  const dstRots = [1, 2, 3, 0];
  const srcUv = [], dstUv = [];
  for (let f = 0; f < 4; f++) {
    const s = quadUv(srcRects[f], 0), d = quadUv(dstRects[f], dstRots[f]);
    for (let k = 0; k < 4; k++) { srcUv.push(s[k]); dstUv.push(d[k]); }
    me.polygons[f].material_index = (f === 0 || f === 2) ? 0 : 1;
  }
  addUvLayer(me, "SourceUV", srcUv);
  addUvLayer(me, "BakeUV", dstUv);
  addTint(me, [0.05, 0.1, 0.95, 1]);
}
function addQuadPart(name, id, mat, bakeUv, sourceUv) {
  const ob = addMeshObject(name, id, [[-0.5,-0.5,0],[0.5,-0.5,0],[0.5,0.5,0],[-0.5,0.5,0]], [[0,1,2,3]], [mat]);
  const me = ob.data;
  if (sourceUv) addUvLayer(me, "SourceUV", sourceUv);
  if (bakeUv) addUvLayer(me, "BakeUV", bakeUv);
  addTint(me, [0.95, 0.1, 0.1, 1]);
  return ob;
}
const goodSrc = square(0.05,0.05,0.45,0.45);
const goodDst = square(0.1,0.1,0.9,0.9);
addQuadPart("GrayPart", "fixture/gray", matGray, goodDst, goodSrc);
addQuadPart("UniformParentChild", "fixture/uniform-parent-child", matSimple, goodDst, null);
const nonUniform = addQuadPart("NonUniformPart", "fixture/nonuniform", matSimple, goodDst, null);
nonUniform.scale = [2, 1, 1];
const negScale = addQuadPart("NegativeScalePart", "fixture/negative", matSimple, goodDst, null);
negScale.scale = [-1, 1, 1];
const parentNeg = D.objects.new("ParentNegEmpty", null);
C.scene.collection.objects.link(parentNeg); parentNeg["bk_id"] = "fixture/parent-neg-empty"; parentNeg.scale = [-1, -1, 1];
const childNeg = addQuadPart("ParentNegDoublePart", "fixture/parent-neg-double", matSimple, goodDst, null);
childNeg.parent = parentNeg;
const parentShear = D.objects.new("ParentShearEmpty", null);
C.scene.collection.objects.link(parentShear); parentShear["bk_id"] = "fixture/parent-shear-empty"; parentShear.scale = [2, 1, 1];
const childShear = addQuadPart("ShearPart", "fixture/shear", matSimple, goodDst, null);
childShear.parent = parentShear; childShear.rotation_euler = [0, 0, Math.PI / 4];
const parentUniform = D.objects.new("ParentUniformEmpty", null);
C.scene.collection.objects.link(parentUniform); parentUniform["bk_id"] = "fixture/parent-uniform-empty"; parentUniform.scale = [2, 2, 2];
const childUniform = D.objects.get("UniformParentChild"); childUniform.parent = parentUniform;
function makeBase(name) { return makeMat(name, [0.2, 0.2, 0.2, 1], 0, [0,0,0,1], 0); }
function outputSurface(nt) { return nt.nodes.get("Material Output").inputs.get("Surface"); }
let m = makeBase("BadMixMat");
{
  const nt = m.node_tree; const bsdf = nt.nodes.get("Principled BSDF");
  const em = nt.nodes.new("ShaderNodeEmission"); em.inputs.get("Color").default_value = [0,1,1,1];
  const mix = nt.nodes.new("ShaderNodeMixShader");
  nt.links.new(bsdf.outputs.get("BSDF"), mix.inputs[1]);
  nt.links.new(em.outputs.get("Emission"), mix.inputs[2]);
  const out = outputSurface(nt); for (const l of Array.from(out.links)) nt.links.remove(l);
  nt.links.new(mix.outputs.get("Shader"), out);
}
addQuadPart("BadMixPart", "fixture/bad-mix", m, goodDst, null);
m = makeBase("BadEmissionMat");
{
  const nt = m.node_tree; const em = nt.nodes.new("ShaderNodeEmission"); em.inputs.get("Color").default_value=[0,1,0,1];
  const out = outputSurface(nt); for (const l of Array.from(out.links)) nt.links.remove(l);
  nt.links.new(em.outputs.get("Emission"), out);
}
addQuadPart("BadEmissionPart", "fixture/bad-emission", m, goodDst, null);
m = makeBase("BadDiffuseMat");
{
  const nt = m.node_tree;
  const diff = nt.nodes.new("ShaderNodeBsdfDiffuse");
  diff.inputs.get("Color").default_value = [0.2, 0.4, 0.6, 1];
  const out = outputSurface(nt); for (const l of Array.from(out.links)) nt.links.remove(l);
  nt.links.new(diff.outputs.get("BSDF"), out);
}
addQuadPart("BadDiffusePart", "fixture/bad-diffuse", m, goodDst, null);
m = makeBase("AmbiguousOutputMat");
{
  const nt = m.node_tree; const out2 = nt.nodes.new("ShaderNodeOutputMaterial"); out2.name = "CyclesOutput2"; out2.target = "CYCLES";
}
addQuadPart("AmbiguousOutputPart", "fixture/ambiguous-output", m, goodDst, null);
m = makeBase("BadImplicitUVMat");
{
  const nt = m.node_tree; const bsdf = nt.nodes.get("Principled BSDF");
  const tex = nt.nodes.new("ShaderNodeTexImage"); tex.image = img;
  nt.links.new(tex.outputs.get("Color"), bsdf.inputs.get("Base Color"));
}
addQuadPart("BadImplicitUVPart", "fixture/bad-implicit-uv", m, goodDst, goodSrc);
m = makeBase("BadMissingUVMat");
{
  const nt = m.node_tree; const bsdf = nt.nodes.get("Principled BSDF");
  const uv = nt.nodes.new("ShaderNodeUVMap"); uv.uv_map = "MissingUV";
  const tex = nt.nodes.new("ShaderNodeTexImage"); tex.image = img;
  nt.links.new(uv.outputs.get("UV"), tex.inputs.get("Vector"));
  nt.links.new(tex.outputs.get("Color"), bsdf.inputs.get("Base Color"));
}
addQuadPart("BadMissingUVPart", "fixture/bad-missing-uv", m, goodDst, goodSrc);
m = makeBase("BadVertexColorMat");
{
  const nt = m.node_tree; const bsdf = nt.nodes.get("Principled BSDF");
  const attr = nt.nodes.new("ShaderNodeAttribute"); attr.attribute_name = "Tint";
  nt.links.new(attr.outputs.get("Color"), bsdf.inputs.get("Base Color"));
}
addQuadPart("BadVertexColorPart", "fixture/bad-vertex-color", m, goodDst, null);
{
  const ob = addMeshObject("MissingMaterialPart", "fixture/missing-material",
    [[-0.5,-0.5,0],[0.5,-0.5,0],[0.5,0.5,0],[-0.5,0.5,0]], [[0,1,2,3]], []);
  addUvLayer(ob.data, "BakeUV", goodDst);
}
// Cross-slot subpixel overlap: one triangle per slot, overlap area far below 1px.
{
  const verts = [
    [0, 0, 0], [1, 0, 0], [0, 1, 0],
    [2, 0, 0], [3, 0, 0], [2, 1, 0]
  ];
  const faces = [[0, 1, 2], [3, 4, 5]];
  const ob = addMeshObject("CrossSlotOverlapPart", "fixture/cross-slot-overlap", verts, faces, [matTexA, matTexB]);
  const me = ob.data;
  const w = 2 ** -20;
  const x = 0.5 - w;
  const srcUv = [[0.1,0.1],[0.4,0.1],[0.1,0.4], [0.6,0.6],[0.9,0.6],[0.6,0.9]];
  const dstUv = [[0.125,0.125],[0.5,0.125],[0.125,0.5], [x,0.125],[x+0.375,0.125],[x,0.5]];
  addUvLayer(me, "SourceUV", srcUv);
  addUvLayer(me, "BakeUV", dstUv);
  me.polygons[0].material_index = 0; me.polygons[1].material_index = 1;
  addTint(me, [0.1,0.9,0.1,1]);
}
addQuadPart("DegenerateUVPart", "fixture/degenerate", matSimple, [[0.1,0.1],[0.1,0.1],[0.8,0.8],[0.1,0.8]], null);
addQuadPart("OutOfBoundsUVPart", "fixture/oob", matSimple, square(-0.1,0.1,0.4,0.5), null);
addQuadPart("EmptyIslandUVPart", "fixture/empty-island", matSimple, square(0.5,0.5,0.5000004,0.5000004), null);
for (const o of C.scene.objects) o.select_set(false);
const mainPanel = D.objects.get("BcPanel"); mainPanel.select_set(true); C.view_layer.objects.active = mainPanel;
C.view_layer.update();
return { ok: true, objects: Array.from(D.objects, o => o.name), materials: Array.from(D.materials, m => m.name) };
JS

# Build the source blend in SOURCE, then relativize //tex and copy to DELIVERY.
reset_session "$S_MAIN"
ba --session "$S_MAIN" session.save --path "$SOURCE/panel_source.blend" >/dev/null
close_session "$S_MAIN"
# Relativize with a small inline script; keep source bytes fixed afterwards.
cat > "$WORK/rel.js" <<'JS'
const op = bpy.ops.file.make_paths_relative({});
return { op, images: Array.from(D.images, i => ({ name: i.name, filepath: i.filepath, resolved: bpy.path.abspath(i.filepath) })) };
JS
open_existing "$S_MAIN" "$SOURCE/panel_source.blend"
run_script "$S_MAIN" "$WORK/rel.js" "{}" "$WORK/rel.json"
ba --session "$S_MAIN" session.save --path "$SOURCE/panel_source_rel.blend" >/dev/null
close_session "$S_MAIN"
mv "$SOURCE/panel_source_rel.blend" "$SOURCE/panel_source.blend"
cp "$SOURCE/panel_source.blend" "$DELIVERY/panel_delivery.blend"
mkdir -p "$DELIVERY/out" "$DELIVERY/out_fail"
sha256sum "$SOURCE/panel_source.blend" "$SOURCE/tex/pattern.png" > "$WORK/source.sha256"
sha256sum "$DELIVERY/panel_delivery.blend" "$DELIVERY/tex/pattern.png" > "$WORK/delivery.sha256"

# Scene snapshot probe used to prove live graph and scene restoration.
cat > "$WORK/probe.js" <<'JS'
function nums(arr) { return Array.from(arr || [], v => typeof v === "number" ? Math.round(v * 1e6) / 1e6 : v); }
const materials = Array.from(D.materials, mat => {
  const nodes = [], links = [];
  if (mat.use_nodes && mat.node_tree) {
    for (const n of mat.node_tree.nodes) {
      const row = { name: n.name, type: n.bl_idname };
      if (n.bl_idname === "ShaderNodeOutputMaterial") { row.target = n.target; row.active = n.is_active_output; }
      if (n.bl_idname === "ShaderNodeUVMap") row.uv_map = n.uv_map;
      if (n.bl_idname === "ShaderNodeTexImage") row.image = n.image ? n.image.name : null;
      if (n.bl_idname === "ShaderNodeAttribute" || n.bl_idname === "ShaderNodeVertexColor") row.attribute = n.attribute_name || n.layer_name || null;
      if (n.bl_idname === "ShaderNodeBsdfPrincipled") {
        row.base = nums(n.inputs.get("Base Color").default_value);
        row.metallic = n.inputs.get("Metallic").default_value;
        row.emission = nums(n.inputs.get("Emission Color").default_value);
        row.emission_strength = n.inputs.get("Emission Strength").default_value;
      }
      for (const s of n.inputs) {
        if (s.is_linked) for (const l of s.links) links.push([l.from_node.name, l.from_socket.name, n.name, s.name]);
      }
      nodes.push(row);
    }
  }
  nodes.sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0);
  links.sort((a, b) => JSON.stringify(a) < JSON.stringify(b) ? -1 : JSON.stringify(a) > JSON.stringify(b) ? 1 : 0);
  return { name: mat.name, users: mat.users, nodes, links, stale: (() => { try { return mat["stale_base_color"] || null; } catch (e) { return null; } })() };
}).sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0);
const meshes = Array.from(D.meshes, me => ({
  name: me.name, users: me.users, verts: me.vertices.length, loops: me.loops.length,
  materials: Array.from(me.materials, m => m ? m.name : null),
  uv: Array.from(me.uv_layers, l => l.name),
  props: (() => { const o = {}; try { for (const k of me.keys()) o[k] = String(me[k]); } catch (e) {} return o; })()
})).sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0);
const images = Array.from(D.images, im => ({
  name: im.name, users: im.users, packed: !!im.packed_file,
  colorspace: im.colorspace_settings.name, filepath: im.filepath,
  resolved: bpy.path.abspath(im.filepath), size: [im.size[0], im.size[1]]
})).sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0);
const objects = Array.from(D.objects, ob => ({
  name: ob.name, type: ob.type, parent: ob.parent ? ob.parent.name : null,
  bk_id: (() => { try { return ob["bk_id"] || null; } catch (e) { return null; } })(),
  scale: nums(ob.scale), delta_scale: nums(ob.delta_scale),
  loc: nums(ob.location), rot: nums(ob.rotation_euler),
  materials: Array.from(ob.material_slots || [], s => s.material ? s.material.name : null)
})).sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0);
const selected = Array.from(C.scene.objects).filter(o => o.select_get()).map(o => o.name).sort();
return {
  materials, meshes, images, objects,
  active: C.view_layer.objects.active ? C.view_layer.objects.active.name : null,
  selected,
  engine: C.scene.render.engine, device: C.scene.cycles.device, samples: C.scene.cycles.samples,
  denoise: (() => { try { return C.scene.cycles.use_denoising; } catch (e) { return null; } })()
};
JS

# Python helpers for result/PNG assertions.
cat > "$WORK/check_png.py" <<'PY'
import json, subprocess, sys
res_path, png_path, convert = sys.argv[1], sys.argv[2], sys.argv[3]
res = json.load(open(res_path))
if not res.get("ok"):
    print(json.dumps(res, indent=2))
    raise SystemExit("result not ok")
R = res["report"]["output"]["width"]
H = res["report"]["output"]["height"]
raw = subprocess.run([convert, png_path, "-depth", "8", "rgb:-"], check=True, capture_output=True).stdout
assert len(raw) == R * H * 3, (len(raw), R, H)
def pixel(x, y):
    row = H - 1 - y
    i = (row * R + x) * 3
    return list(raw[i:i+3])
def near(a, b, tol=1):
    return all(abs(int(x) - int(y)) <= tol for x, y in zip(a, b))
expected = {
    0: [20, 190, 210],
    1: [215, 35, 175],
    2: [240, 165, 25],
    3: [35, 115, 235],
}
samples = res["report"]["samples"]
assert samples, "no readback samples"
seen_faces = set()
seen_islands = set()
for s in samples:
    x, y = s["pixel"]
    got = pixel(x, y)
    assert near(got, s["srgb8"], 0), ("report vs PNG", s, got)
    assert near(got, expected[s["face"]], 2), ("face colour", s, got)
    seen_faces.add(s["face"])
    seen_islands.add(s["island"])
assert seen_faces == {0, 1, 2, 3}, seen_faces
assert seen_islands == {0, 1, 2, 3}, seen_islands
for item in res["report"]["target_uv"]["islands"]["items"]:
    assert len(item["samples"]) >= 2, item
# Gap centre between the four target islands stays black (no colour bleed/stale fill).
assert pixel(R // 2, H // 2) == [0, 0, 0], pixel(R // 2, H // 2)
print("ok: moved PNG readback matches report and all four island colours")
PY

log "1. Main multi-slot bake, live source UV lock and moved-PNG readback"
# Reuse a fresh session for main flow.
open_existing "$S_MAIN" "$DELIVERY/panel_delivery.blend"
run_script "$S_MAIN" "$WORK/probe.js" "{}" "$WORK/probe_main_before.json"
rm -f "$DELIVERY/out/panel.png"
run_basecolor "$S_MAIN" "{\"op\":\"basecolor\",\"part\":\"fixture/panel\",\"target_uv\":\"BakeUV\",\"resolution\":128,\"margin_px\":2,\"output\":\"$DELIVERY/out/panel.png\"}" "$WORK/panel.json"
run_script "$S_MAIN" "$WORK/probe.js" "{}" "$WORK/probe_main_after.json"
close_session "$S_MAIN"

python3 - "$WORK" "$DELIVERY" "$MOVED" "$CONVERT" <<'PY'
import json, os, shutil, sys
w, delivery, moved, convert = sys.argv[1:5]
res = json.load(open(os.path.join(w, "panel.json.result")))
assert res["ok"] is True and res["changed"] is False and res["operation"] == "basecolor"
assert res["generator"] == "baku-kit/basecolor" and res["schema"] == 1
assert res["params"]["target_uv"] == "BakeUV" and res["params"]["resolution"] == 128 and res["params"]["margin_px"] == 2
assert res["report"]["materials"]["source_uvs"] == ["SourceUV"]
assert [s["slot"] for s in res["report"]["materials"]["slots"]] == [0, 1]
for s in res["report"]["materials"]["slots"]:
    assert s["base_color_kind"] == "image_texture" and s["source_uv"] == "SourceUV"
    assert s["target_image_node"] == "BK_BaseColorTarget"
    assert s["target_image"] == "BK_BaseColorLinear"
assert res["report"]["materials"]["slots"][0]["target_image"] == res["report"]["materials"]["slots"][1]["target_image"]
assert all(os.path.abspath(s["image_resolved_path"]).startswith(os.path.abspath(delivery) + os.sep)
           for s in res["report"]["materials"]["slots"]), res["report"]["materials"]["slots"]
uv = res["report"]["target_uv"]
assert uv["layer"] == "BakeUV" and uv["islands"]["count"] == 4
assert uv["overlap"]["pair_count"] == 0 and uv["checks"]["no_overlap"] is True
assert uv["checks"]["complete"] is True and uv["checks"]["no_degenerate_uv"] is True
assert uv["checks"]["in_bounds"] is True and uv["checks"]["no_empty_islands"] is True
assert abs(uv["margin"]["border_px"] - 6.4) < 1e-3 and uv["margin"]["island_gap_px"] > 23.0
assert uv["checks"]["margin_ok"] is True
assert res["report"]["checks"]["all_ok"] is True
assert res["report"]["output"]["encoding"] == "srgb" and res["report"]["output"]["out_of_range"] == "clamp_linear_0_1"
assert res["report"]["output"]["bit_depth"] == 8
before = json.load(open(os.path.join(w, "probe_main_before.json.result")))
after = json.load(open(os.path.join(w, "probe_main_after.json.result")))
assert before == after, "basecolor changed or left residue in the live scene"
files = os.listdir(os.path.join(delivery, "out"))
assert files == ["panel.png"], files
src = os.path.join(delivery, "out", "panel.png")
dst = os.path.join(moved, "panel_moved.png")
os.replace(src, dst)
assert os.listdir(os.path.join(delivery, "out")) == []
print("ok: scene restored, no temp/packed residue, PNG moved")
PY
python3 "$WORK/check_png.py" "$WORK/panel.json.result" "$MOVED/panel_moved.png" "$CONVERT"

log "2. Live 0.18 gray with metallic 1/decoys, uniform parent and clamp policy"
open_existing "$S_GRAY" "$DELIVERY/panel_delivery.blend"
cat > "$WORK/live_gray.js" <<'JS'
const mat = D.materials.get("GrayMat");
const nt = mat.node_tree;
const bsdf = nt.nodes.get("Principled BSDF");
bsdf.inputs.get("Base Color").default_value = [0.18, 0.18, 0.18, 1];
bsdf.inputs.get("Metallic").default_value = 1.0;
bsdf.inputs.get("Emission Color").default_value = [0, 1, 0, 1];
bsdf.inputs.get("Emission Strength").default_value = 5.0;
const attr = D.meshes.get("GrayPartMesh").color_attributes.get("Tint");
return { base: Array.from(bsdf.inputs.get("Base Color").default_value), metallic: bsdf.inputs.get("Metallic").default_value };
JS
run_script "$S_GRAY" "$WORK/live_gray.js" "{}" "$WORK/live_gray.json"
run_script "$S_GRAY" "$WORK/probe.js" "{}" "$WORK/probe_gray_before.json"
rm -f "$DELIVERY/out/gray.png"
run_basecolor "$S_GRAY" "{\"op\":\"basecolor\",\"part\":\"fixture/gray\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":2,\"output\":\"$DELIVERY/out/gray.png\"}" "$WORK/gray.json"
run_script "$S_GRAY" "$WORK/probe.js" "{}" "$WORK/probe_gray_after.json"
# Out-of-range clamp and uniform parent acceptance.
cat > "$WORK/live_clamp.js" <<'JS'
const mat = D.materials.get("SimpleMat");
const bsdf = mat.node_tree.nodes.get("Principled BSDF");
bsdf.inputs.get("Base Color").default_value = [1.2, -0.2, 0.5, 1];
bsdf.inputs.get("Metallic").default_value = 1.0;
return { base: Array.from(bsdf.inputs.get("Base Color").default_value) };
JS
run_script "$S_GRAY" "$WORK/live_clamp.js" "{}" "$WORK/live_clamp.json"
run_script "$S_GRAY" "$WORK/probe.js" "{}" "$WORK/probe_clamp_before.json"
rm -f "$DELIVERY/out/clamp.png"
run_basecolor "$S_GRAY" "{\"op\":\"basecolor\",\"part\":\"fixture/uniform-parent-child\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":2,\"output\":\"$DELIVERY/out/clamp.png\"}" "$WORK/clamp.json"
run_script "$S_GRAY" "$WORK/probe.js" "{}" "$WORK/probe_clamp_after.json"
close_session "$S_GRAY"

python3 - "$WORK" "$DELIVERY/out/gray.png" "$DELIVERY/out/clamp.png" "$CONVERT" <<'PY'
import json, os, subprocess, sys
w, gray_png, clamp_png, convert = sys.argv[1:5]
gray = json.load(open(os.path.join(w, "gray.json.result")))
assert gray["ok"] is True and gray["report"]["materials"]["slots"][0]["base_color_kind"] == "constant"
assert abs(gray["report"]["materials"]["slots"][0]["default_value"][0] - 0.18) < 1e-6
assert all(s["srgb8"] == [118, 118, 118] for s in gray["report"]["samples"]), gray["report"]["samples"]
raw = subprocess.run([convert, gray_png, "-depth", "8", "rgb:-"], check=True, capture_output=True).stdout
R = gray["report"]["output"]["width"]
assert len(raw) == R * R * 3
covered = [tuple(raw[i:i+3]) for i in range(0, len(raw), 3) if raw[i:i+3] != b"\x00\x00\x00"]
assert covered and all(c == (118, 118, 118) for c in covered), covered[:8]
before = json.load(open(os.path.join(w, "probe_gray_before.json.result")))
after = json.load(open(os.path.join(w, "probe_gray_after.json.result")))
assert before == after, "gray run changed the live scene"
clamp = json.load(open(os.path.join(w, "clamp.json.result")))
assert clamp["ok"] is True
assert clamp["derived"]["transform"]["uniform"] is True
assert clamp["derived"]["transform"]["target_world"]["column_lengths"] == [2, 2, 2]
assert clamp["derived"]["transform"]["target_world"]["determinant"] == 8
assert all(s["srgb8"] == [255, 0, 188] for s in clamp["report"]["samples"]), clamp["report"]["samples"]
raw2 = subprocess.run([convert, clamp_png, "-depth", "8", "rgb:-"], check=True, capture_output=True).stdout
covered2 = [tuple(raw2[i:i+3]) for i in range(0, len(raw2), 3) if raw2[i:i+3] != b"\x00\x00\x00"]
assert covered2 and all(c == (255, 0, 188) for c in covered2), covered2[:8]
b2 = json.load(open(os.path.join(w, "probe_clamp_before.json.result")))
a2 = json.load(open(os.path.join(w, "probe_clamp_after.json.result")))
assert b2 == a2, "clamp run changed the live scene"
print("ok: linear 0.18 -> sRGB 118, metallic/emission/decoys isolated, clamp and uniform parent verified")
PY

log "3. Transform, material, UV and output failures"
open_existing "$S_FAIL" "$DELIVERY/panel_delivery.blend"
run_script "$S_FAIL" "$WORK/probe.js" "{}" "$WORK/probe_fail_before.json"
run_fail() {
  local name="$1" params="$2" code="$3"
  local out="$DELIVERY/out_fail/$name.json"
  rm -f "$out.result"
  run_basecolor "$S_FAIL" "$params" "$out"
  if ! jq -e --arg code "$code" '.ok == false and .changed == false and .error.code == $code' "$out.result" >/dev/null; then
    echo "FAIL: $name expected $code" >&2; cat "$out.result" >&2; exit 1
  fi
  if [[ -e "$DELIVERY/out_fail/$name.png" ]]; then echo "FAIL: $name wrote PNG" >&2; exit 1; fi
}
base_params() { printf '{"op":"basecolor","part":"%s","target_uv":"%s","resolution":%s,"margin_px":%s,"output":"%s/out_fail/%s.png"}' "$1" "$2" "$3" "$4" "$DELIVERY" "$5"; }
run_fail nonuniform "$(base_params fixture/nonuniform BakeUV 32 0 nonuniform)" UNSUPPORTED_TRANSFORM
run_fail negative "$(base_params fixture/negative BakeUV 32 0 negative)" UNSUPPORTED_TRANSFORM
run_fail parentneg "$(base_params fixture/parent-neg-double BakeUV 32 0 parentneg)" UNSUPPORTED_TRANSFORM
run_fail shear "$(base_params fixture/shear BakeUV 32 0 shear)" UNSUPPORTED_TRANSFORM
run_fail badmix "$(base_params fixture/bad-mix BakeUV 32 0 badmix)" UNSUPPORTED_MATERIAL
run_fail bad_emission "$(base_params fixture/bad-emission BakeUV 32 0 bad_emission)" UNSUPPORTED_MATERIAL
run_fail bad_diffuse "$(base_params fixture/bad-diffuse BakeUV 32 0 bad_diffuse)" UNSUPPORTED_MATERIAL
run_fail ambiguous "$(base_params fixture/ambiguous-output BakeUV 32 0 ambiguous)" AMBIGUOUS_OUTPUT
run_fail implicit_uv "$(base_params fixture/bad-implicit-uv BakeUV 32 0 implicit_uv)" AMBIGUOUS_SOURCE_UV
run_fail missing_uv "$(base_params fixture/bad-missing-uv BakeUV 32 0 missing_uv)" SOURCE_UV_NOT_FOUND
run_fail vertex_color "$(base_params fixture/bad-vertex-color BakeUV 32 0 vertex_color)" UNSUPPORTED_MATERIAL
run_fail missing_mat "$(base_params fixture/missing-material BakeUV 32 0 missing_mat)" UNSUPPORTED_MATERIAL
run_fail cross_overlap "$(base_params fixture/cross-slot-overlap BakeUV 64 0 cross_overlap)" UV_OVERLAP
run_fail degenerate "$(base_params fixture/degenerate BakeUV 32 0 degenerate)" UV_DEGENERATE
run_fail oob "$(base_params fixture/oob BakeUV 32 0 oob)" UV_OUT_OF_BOUNDS
run_fail empty_island "$(base_params fixture/empty-island BakeUV 32 0 empty_island)" UV_EMPTY_ISLAND
run_fail small_margin "$(base_params fixture/panel BakeUV 128 8 small_margin)" UV_MARGIN_TOO_SMALL
run_fail missing_target_uv "$(base_params fixture/panel MissingUV 64 0 missing_target_uv)" UV_LAYER_NOT_FOUND
# Existing PNG must not be overwritten on validation failure or on OUTPUT_EXISTS.
printf 'SENTINEL-PNG-BYTES\n' > "$DELIVERY/out_fail/sentinel.png"
BEFORE_SENTINEL=$(sha256sum "$DELIVERY/out_fail/sentinel.png" | cut -d' ' -f1)
run_basecolor "$S_FAIL" "$(base_params fixture/bad-mix BakeUV 64 0 sentinel)" "$WORK/sentinel_bad.json"
jq -e '.ok == false and .error.code == "UNSUPPORTED_MATERIAL"' "$WORK/sentinel_bad.json.result" >/dev/null
[[ "$(sha256sum "$DELIVERY/out_fail/sentinel.png" | cut -d' ' -f1)" == "$BEFORE_SENTINEL" ]] || fail "sentinel overwritten on validation failure"
run_basecolor "$S_FAIL" "$(base_params fixture/uniform-parent-child BakeUV 64 2 sentinel)" "$WORK/sentinel_exists.json"
jq -e '.ok == false and .error.code == "OUTPUT_EXISTS"' "$WORK/sentinel_exists.json.result" >/dev/null
[[ "$(sha256sum "$DELIVERY/out_fail/sentinel.png" | cut -d' ' -f1)" == "$BEFORE_SENTINEL" ]] || fail "sentinel overwritten on OUTPUT_EXISTS"
run_script "$S_FAIL" "$WORK/probe.js" "{}" "$WORK/probe_fail_after.json"
close_session "$S_FAIL"

python3 - "$WORK" "$DELIVERY" <<'PY'
import json, os, sys
w, delivery = sys.argv[1:3]
faildir = os.path.join(delivery, "out_fail")
def res(name):
    return json.load(open(os.path.join(faildir, name + ".json.result")))
non = res("nonuniform")
assert non["error"]["details"]["reasons"] == ["NON_UNIFORM_SCALE"]
neg = res("negative")
assert "NEGATIVE_SCALE" in neg["error"]["details"]["reasons"]
par = res("parentneg")
assert par["error"]["details"]["reasons"] == ["NEGATIVE_SCALE"], par["error"]["details"]["reasons"]
assert par["error"]["details"]["transform"]["target_world"]["determinant"] > 0, \
    "double-negative parent chain must have positive determinant yet be rejected by local scale"
shear = res("shear")
assert "SHEAR_TRANSFORM" in shear["error"]["details"]["reasons"]
mix = res("badmix")
assert mix["error"]["details"]["reason"] == "non_principled_surface"
amb = res("ambiguous")
assert amb["error"]["code"] == "AMBIGUOUS_OUTPUT"
imp = res("implicit_uv")
assert imp["error"]["details"]["reason"] == "implicit_source_uv"
miss = res("missing_uv")
assert miss["error"]["code"] == "SOURCE_UV_NOT_FOUND"
vc = res("vertex_color")
assert vc["error"]["details"]["reason"] == "unsupported_base_color_node"
mm = res("missing_mat")
assert mm["error"]["code"] == "UNSUPPORTED_MATERIAL"
over = res("cross_overlap")
assert over["error"]["code"] == "UV_OVERLAP"
pairs = over["error"]["details"]["violations"][0]["details"]
assert pairs["pair_count"] == 1, pairs
assert 0 < pairs["total_area_px"] < 1, ("subpixel overlap must still block", pairs)
deg = res("degenerate")
assert deg["error"]["code"] == "UV_DEGENERATE"
oob = res("oob")
assert oob["error"]["code"] == "UV_OUT_OF_BOUNDS"
emp = res("empty_island")
assert emp["error"]["code"] == "UV_EMPTY_ISLAND"
sm = res("small_margin")
assert sm["error"]["code"] == "UV_MARGIN_TOO_SMALL"
mt = res("missing_target_uv")
assert mt["error"]["code"] == "UV_LAYER_NOT_FOUND"
before = json.load(open(os.path.join(w, "probe_fail_before.json.result")))
after = json.load(open(os.path.join(w, "probe_fail_after.json.result")))
assert before == after, "failure path changed the live scene"
print("ok: transform/material/UV failures separated and existing PNG preserved")
PY

log "4. Reopen delivery copy, no packed/temp residue, source bytes unchanged"
open_existing "$S_REOPEN" "$DELIVERY/panel_delivery.blend"
run_script "$S_REOPEN" "$WORK/probe.js" "{}" "$WORK/probe_reopen.json"
close_session "$S_REOPEN"
python3 - "$WORK" <<'PY'
import json, os, sys
w = sys.argv[1]
reopen = json.load(open(os.path.join(w, "probe_reopen.json.result")))
main_before = json.load(open(os.path.join(w, "probe_main_before.json.result")))
assert reopen["materials"] == main_before["materials"]
assert reopen["meshes"] == main_before["meshes"]
assert reopen["objects"] == main_before["objects"]
assert [i["name"] for i in reopen["images"]] == ["Pattern"], reopen["images"]
assert reopen["images"][0]["packed"] is False
assert reopen["images"][0]["filepath"] == "//tex/pattern.png"
assert not any("BK_" in n for n in os.listdir(os.path.join(w, "delivery", "out")))
PY
sha256sum -c "$WORK/source.sha256" >/dev/null
sha256sum -c "$WORK/delivery.sha256" >/dev/null
# Outputs are external only: panel moved, gray/clamp remain; no hidden temp files.
python3 - "$DELIVERY" "$FAILOUT" <<'PY'
import os, sys
delivery, failout = sys.argv[1:3]
out = sorted(os.listdir(os.path.join(delivery, "out")))
assert out == ["clamp.png", "gray.png"], out
assert not any(name.startswith(".") or name.endswith(".tmp") for name in out)
print("ok: reopen shows only original external Pattern image and output directory has only external PNGs")
PY
log "all base-color checks passed"
