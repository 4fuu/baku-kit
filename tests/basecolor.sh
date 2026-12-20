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
HOT="$WORK/hot"
UNCHECK_ROOT="$WORK/uncheck_root"
UNCHECK_OUT="$WORK/uncheck_out"
mkdir -p "$RT" "$SOURCE/tex" "$DELIVERY" "$MOVED" "$FAILOUT" "$HOT" "$UNCHECK_ROOT" "$UNCHECK_OUT"
export BAKU_GPU=0

S_MAIN="bkbc-main-$$"
S_GRAY="bkbc-gray-$$"
S_FAIL="bkbc-fail-$$"
S_REOPEN="bkbc-reopen-$$"
S_HOT="bkbc-hot-$$"
S_HOT_COLD="bkbc-hot-cold-$$"
S_REVIEW="bkbc-review-$$"
S_SELECT="bkbc-select-$$"
S_SPECIAL="bkbc-special-$$"
S_GRID="bkbc-grid-$$"
SESSIONS="$S_MAIN $S_GRAY $S_FAIL $S_REOPEN $S_HOT $S_HOT_COLD $S_REVIEW $S_SELECT $S_SPECIAL $S_GRID"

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
{
  const black = makeMat("BlackMat", [0, 0, 0, 1], 0, [0, 0, 0, 1], 0);
  const magenta = makeMat("MagentaMat", [1, 0, 1, 1], 0, [0, 0, 0, 1], 0);
  addQuadPart("BlackPart", "fixture/black", black, goodDst, null);
  addQuadPart("MagentaPart", "fixture/magenta", magenta, goodDst, null);
}
function addSevenIslandPart(name, id, degenerateIndex) {
  const verts = [], faces = [], uvs = [];
  for (let f = 0; f < 7; f++) {
    const x0 = f * 2;
    const quad = (f === degenerateIndex)
      ? [[x0, 0, 0], [x0 + 1, 0, 0], [x0 + 2, 0, 0], [x0 + 3, 0, 0]]
      : [[x0, 0, 0], [x0 + 1, 0, 0], [x0 + 1, 1, 0], [x0, 1, 0]];
    const base = verts.length;
    for (const v of quad) verts.push(v);
    faces.push([base, base + 1, base + 2, base + 3]);
    const col = f % 4, row = Math.floor(f / 4);
    const ux = 0.04 + col * 0.23, uy = 0.1 + row * 0.45;
    uvs.push([ux, uy], [ux + 0.18, uy], [ux + 0.18, uy + 0.3], [ux, uy + 0.3]);
  }
  const ob = addMeshObject(name, id, verts, faces, [matSimple]);
  addUvLayer(ob.data, "BakeUV", uvs);
  return ob;
}
addSevenIslandPart("SevenIslandPart", "fixture/seven-islands", -1);
addSevenIslandPart("Degenerate3DFirstPart", "fixture/degenerate-3d-first", 0);
addSevenIslandPart("Degenerate3DLastPart", "fixture/degenerate-3d-last", 6);
function addTwoFaceContinuousPart(name, id, withShapeKey) {
  const verts = [[0, 0, 0], [1, 0, 0], [2, 0, 0], [0, 1, 0], [1, 1, 0], [2, 1, 0]];
  const faces = [[0, 1, 4, 3], [1, 2, 5, 4]];
  const uvs = [
    [0.125, 0.25], [0.5, 0.25], [0.5, 0.75], [0.125, 0.75],
    [0.5, 0.25], [0.875, 0.25], [0.875, 0.75], [0.5, 0.75]
  ];
  const ob = addMeshObject(name, id, verts, faces, [matSimple]);
  addUvLayer(ob.data, "BakeUV", uvs);
  if (withShapeKey) {
    ob.shape_key_add({ name: "Basis" });
    const fold = ob.shape_key_add({ name: "Fold" });
    fold.data[2].co = [1, 0, 0];
    fold.data[5].co = [1, 1, 0];
    fold.value = 0;
  }
  return ob;
}
addTwoFaceContinuousPart("TwoFaceNormalPart", "fixture/two-face-normal", false);
addTwoFaceContinuousPart("ShapeKeyFoldPart", "fixture/shape-key-fold", true);
function addTwentyFiveIslandPart(name, id) {
  const verts = [], faces = [], uvs = [];
  for (let f = 0; f < 25; f++) {
    const col = f % 5, row = Math.floor(f / 5);
    const x0 = col * 2, y0 = row * 2;
    const base = verts.length;
    verts.push([x0, y0, 0], [x0 + 1, y0, 0], [x0 + 1, y0 + 1, 0], [x0, y0 + 1, 0]);
    faces.push([base, base + 1, base + 2, base + 3]);
    const ux = 0.02 + col * 0.195, uy = 0.02 + row * 0.195;
    uvs.push([ux, uy], [ux + 0.16, uy], [ux + 0.16, uy + 0.16], [ux, uy + 0.16]);
  }
  const ob = addMeshObject(name, id, verts, faces, [matSimple]);
  addUvLayer(ob.data, "BakeUV", uvs);
  return ob;
}
addTwentyFiveIslandPart("TwentyFiveIslandPart", "fixture/twenty-five-islands");
{
  const visible = addQuadPart("ModifierPart", "fixture/modifier", matSimple, goodDst, null);
  visible.modifiers.new("Subdivision", "SUBSURF");
  const hidden = addQuadPart("ModifierHiddenPart", "fixture/modifier-hidden", matSimple, goodDst, null);
  const mod = hidden.modifiers.new("DisabledSubdivision", "SUBSURF");
  mod.show_viewport = false; mod.show_render = false;
}
function addTexVariantPart(name, id, modify) {
  const mat = makeTexMat(name + "Mat", 0.0);
  modify(mat);
  addQuadPart(name, id, mat, goodDst, goodSrc);
}
addTexVariantPart("MutedLinkPart", "fixture/muted-link", (mat) => {
  const bsdf = mat.node_tree.nodes.get("Principled BSDF");
  bsdf.inputs.get("Base Color").links[0].is_muted = true;
});
addTexVariantPart("MutedNodePart", "fixture/muted-node", (mat) => {
  mat.node_tree.nodes.get("BaseColorTexture").mute = true;
});
addTexVariantPart("MutedVectorPart", "fixture/muted-vector", (mat) => {
  const tex = mat.node_tree.nodes.get("BaseColorTexture");
  tex.inputs.get("Vector").links[0].is_muted = true;
});
addTexVariantPart("BadSamplingPart", "fixture/bad-sampling", (mat) => {
  mat.node_tree.nodes.get("BaseColorTexture").interpolation = "Linear";
});
addTexVariantPart("BadProjectionPart", "fixture/bad-projection", (mat) => {
  mat.node_tree.nodes.get("BaseColorTexture").projection = "BOX";
});
{
  const mat = makeTexMat("SourceUvRangeMat", 0.0);
  addQuadPart("BadSourceUvRangePart", "fixture/bad-source-uv-range", mat, goodDst, square(-0.1, 0.05, 0.45, 0.45));
}
{
  const genImg = D.images.new("GeneratedTex", 16, 16, { alpha: true });
  genImg.colorspace_settings.name = "sRGB";
  const mat = makeBase("BadGeneratedMat");
  const nt = mat.node_tree;
  const bsdf = nt.nodes.get("Principled BSDF");
  const uv = nt.nodes.new("ShaderNodeUVMap"); uv.uv_map = "SourceUV";
  const tex = nt.nodes.new("ShaderNodeTexImage"); tex.image = genImg; tex.interpolation = "Closest";
  nt.links.new(uv.outputs.get("UV"), tex.inputs.get("Vector"));
  nt.links.new(tex.outputs.get("Color"), bsdf.inputs.get("Base Color"));
  addQuadPart("BadGeneratedPart", "fixture/bad-generated", mat, goodDst, goodSrc);
}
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
mkdir -p "$DELIVERY/out" "$DELIVERY/out_fail" "$HOT/tex" "$HOT/out"
cp "$DELIVERY/panel_delivery.blend" "$HOT/panel_delivery.blend"
cp "$DELIVERY/tex/pattern.png" "$HOT/tex/pattern.png"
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
        if (s.is_linked) for (const l of s.links) links.push({
          from: l.from_node.name, from_socket: l.from_socket.name,
          to: n.name, to_socket: s.name,
          muted: !!l.is_muted, valid: l.is_valid !== false
        });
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
  materials: Array.from(ob.material_slots || [], s => s.material ? s.material.name : null),
  shape_keys: (() => {
    try {
      const sk = ob.data && ob.data.shape_keys;
      if (!sk) return null;
      return Array.from(sk.key_blocks, k => ({ name: k.name, value: Math.round(k.value * 1e6) / 1e6 }));
    } catch (e) { return null; }
  })()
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
import json, math, subprocess, sys
res_path, png_path, source_png, convert = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4]
res = json.load(open(res_path))
if not res.get("ok"):
    print(json.dumps(res, indent=2))
    raise SystemExit("result not ok")
R = res["report"]["output"]["width"]
H = res["report"]["output"]["height"]
raw = subprocess.run([convert, png_path, "-depth", "8", "rgb:-"], check=True, capture_output=True).stdout
assert len(raw) == R * H * 3, (len(raw), R, H)
sw, sh = map(int, subprocess.run([convert, source_png, "-format", "%w %h", "info:"], check=True, capture_output=True, text=True).stdout.split())
src_raw = subprocess.run([convert, source_png, "-depth", "8", "rgb:-"], check=True, capture_output=True).stdout
assert len(src_raw) == sw * sh * 3
def pixel(x, y):
    row = H - 1 - y
    i = (row * R + x) * 3
    return list(raw[i:i+3])
def nearest_source_pixel(u, v):
    # Documented first-sample sampler: Closest interpolation + REPEAT inside [0,1].
    uu = u - math.floor(u)
    vv = v - math.floor(v)
    sx = min(sw - 1, int(math.floor(uu * sw)))
    sy = min(sh - 1, int(math.floor(vv * sh)))
    row = sh - 1 - sy
    i = (row * sw + sx) * 3
    return list(src_raw[i:i+3])
def near(a, b, tol=1):
    return all(abs(int(x) - int(y)) <= tol for x, y in zip(a, b))
face_rects = {
    0: (0.05, 0.05, 0.45, 0.45),
    1: (0.55, 0.05, 0.95, 0.45),
    2: (0.05, 0.55, 0.45, 0.95),
    3: (0.55, 0.55, 0.95, 0.95),
}
expected_face = {
    0: [20, 190, 210],
    1: [215, 35, 175],
    2: [240, 165, 25],
    3: [35, 115, 235],
}
coverage = res["report"]["target_uv"]["coverage"]
totals = coverage["totals"]
assert totals["expected_pixels"] == totals["actual_hit_pixels"], totals
assert totals["missing_hit_pixels"] == 0 and totals["unexpected_hit_pixels"] == 0, totals
assert totals["raw_alpha_hit_pixels"] == totals["expected_pixels"], totals
assert coverage["checks"]["expected_equals_actual"] is True
assert coverage["display_truncated"] is True
assert len(coverage["reference_samples"]) <= 24
refs = coverage["reference_samples"]
assert refs, "no independent-decode reference samples"
seen_faces = set()
seen_islands = set()
for s in refs:
    assert s["base_color_kind"] == "image_texture"
    assert s["source_uv_layer"] == "SourceUV"
    u, v = s["source_uv"]
    x0, y0, x1, y1 = face_rects[s["face"]]
    assert x0 <= u <= x1 and y0 <= v <= y1, ("source UV outside known face rect", s)
    expected = nearest_source_pixel(u, v)
    assert near(expected, expected_face[s["face"]], 0), ("known source decode mismatch", expected, s["face"])
    got = pixel(s["pixel"][0], s["pixel"][1])
    assert near(got, expected, 2), ("independent PNG decode vs known source UV", s, got, expected)
    seen_faces.add(s["face"])
    seen_islands.add(s["island"])
assert seen_faces == {0, 1, 2, 3}, seen_faces
assert seen_islands == {0, 1, 2, 3}, seen_islands
for g in coverage["groups"]:
    assert g["strict_center_pixels"] >= 2 and g["expected_pixels"] == g["actual_hit_pixels"], g
    assert g["samples_truncated"] is True and g["sample"] is not None, g
# Gap centre between the four target islands stays black (no colour bleed/stale fill).
assert pixel(R // 2, H // 2) == [0, 0, 0], pixel(R // 2, H // 2)
print("ok: independently decoded moved PNG matches decoded delivery source at known source UVs")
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
assert res["report"]["modifiers"]["count"] == 0
assert "samples" not in res["report"], "no same-buffer self-verification samples"
assert res["report"]["verification"]["final_png"]["external_decode_required"] is True
assert res["report"]["verification"]["final_png"]["decoded_within_script"] is False
assert res["report"]["materials"]["source_uv_sampling"]["layers"][0]["in_range"] is True
source_images = res["report"]["materials"]["source_images"]
assert len(source_images) == 2 and all(i["verified_after_bake"] for i in source_images), source_images
for s in res["report"]["materials"]["slots"]:
    ic = s["image_checks"]
    assert ic["source"] == "FILE" and ic["packed"] is False and ic["dirty"] is False and ic["file_kind"] == "file", ic
    assert ic["file_format"] == "PNG" and ic["depth"] in (24, 32) and ic["colorspace"] == "sRGB", ic
    assert s["texture_sampling"] == {"projection": "FLAT", "interpolation": "Closest", "extension": "REPEAT"}, s
cov = uv["coverage"]
assert cov["checks"]["verified"] is True and cov["checks"]["expected_equals_actual"] is True
assert cov["totals"]["expected_pixels"] == cov["totals"]["actual_hit_pixels"] == cov["totals"]["raw_alpha_hit_pixels"]
assert cov["totals"]["missing_hit_pixels"] == 0 and cov["totals"]["unexpected_hit_pixels"] == 0
assert cov["totals"]["boundary_hit_pixels"] == 0
assert len(cov["groups"]) == 4 and all(g["expected_pixels"] > 0 and g["expected_pixels"] == g["actual_hit_pixels"] for g in cov["groups"])
assert res["report"]["output"]["encoding"] == "srgb" and res["report"]["output"]["out_of_range"] == "clamp_linear_0_1"
assert res["report"]["output"]["bit_depth"] == 8
assert res["report"]["output"]["output_check_preflight"]["checked"] is True
assert res["report"]["output"]["output_check_post_bake"]["phase"] == "post_bake"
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
python3 "$WORK/check_png.py" "$WORK/panel.json.result" "$MOVED/panel_moved.png" "$DELIVERY/tex/pattern.png" "$CONVERT"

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
def srgb8(v):
    v = min(1.0, max(0.0, float(v)))
    c = 12.92 * v if v <= 0.0031308 else 1.055 * (v ** (1 / 2.4)) - 0.055
    return int(round(c * 255))
def png_pixel(raw, R, H, x, y):
    row = H - 1 - y
    i = (row * R + x) * 3
    return list(raw[i:i+3])
gray = json.load(open(os.path.join(w, "gray.json.result")))
assert gray["ok"] is True and gray["report"]["materials"]["slots"][0]["base_color_kind"] == "constant"
assert abs(gray["report"]["materials"]["slots"][0]["default_value"][0] - 0.18) < 1e-6
expected_gray = srgb8(0.18)
assert expected_gray == 118
cov_gray = gray["report"]["target_uv"]["coverage"]
assert cov_gray["checks"]["expected_equals_actual"] is True
assert cov_gray["totals"]["expected_pixels"] > 0 and cov_gray["totals"]["expected_pixels"] == cov_gray["totals"]["actual_hit_pixels"]
assert cov_gray["totals"]["missing_hit_pixels"] == 0 and cov_gray["totals"]["unexpected_hit_pixels"] == 0
raw = subprocess.run([convert, gray_png, "-depth", "8", "rgb:-"], check=True, capture_output=True).stdout
R = gray["report"]["output"]["width"]
assert len(raw) == R * R * 3
covered = [tuple(raw[i:i+3]) for i in range(0, len(raw), 3) if raw[i:i+3] != b"\x00\x00\x00"]
assert covered and all(c == (expected_gray, expected_gray, expected_gray) for c in covered), covered[:8]
for s in cov_gray["reference_samples"]:
    assert s["base_color_kind"] == "constant" and s["source_uv"] is None
    got = png_pixel(raw, R, R, s["pixel"][0], s["pixel"][1])
    assert got == [expected_gray, expected_gray, expected_gray], (s, got)
before = json.load(open(os.path.join(w, "probe_gray_before.json.result")))
after = json.load(open(os.path.join(w, "probe_gray_after.json.result")))
assert before == after, "gray run changed the live scene"
clamp = json.load(open(os.path.join(w, "clamp.json.result")))
assert clamp["ok"] is True
assert clamp["derived"]["transform"]["uniform"] is True
assert clamp["derived"]["transform"]["target_world"]["column_lengths"] == [2, 2, 2]
assert clamp["derived"]["transform"]["target_world"]["determinant"] == 8
expected_clamp = [srgb8(1.2), srgb8(-0.2), srgb8(0.5)]
assert expected_clamp == [255, 0, 188], expected_clamp
cov_clamp = clamp["report"]["target_uv"]["coverage"]
assert cov_clamp["checks"]["expected_equals_actual"] is True
raw2 = subprocess.run([convert, clamp_png, "-depth", "8", "rgb:-"], check=True, capture_output=True).stdout
R2 = clamp["report"]["output"]["width"]
covered2 = [tuple(raw2[i:i+3]) for i in range(0, len(raw2), 3) if raw2[i:i+3] != b"\x00\x00\x00"]
assert covered2 and all(c == tuple(expected_clamp) for c in covered2), covered2[:8]
for s in cov_clamp["reference_samples"]:
    got = png_pixel(raw2, R2, R2, s["pixel"][0], s["pixel"][1])
    assert got == expected_clamp, (s, got)
b2 = json.load(open(os.path.join(w, "probe_clamp_before.json.result")))
a2 = json.load(open(os.path.join(w, "probe_clamp_after.json.result")))
assert b2 == a2, "clamp run changed the live scene"
print("ok: independently decoded linear 0.18 -> sRGB 118, clamp, metallic/emission/decoys and uniform parent verified")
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
run_fail modifier "$(base_params fixture/modifier BakeUV 64 0 modifier)" UNSUPPORTED_MODIFIER
run_fail modifier_hidden "$(base_params fixture/modifier-hidden BakeUV 64 0 modifier_hidden)" UNSUPPORTED_MODIFIER
run_fail muted_link "$(base_params fixture/muted-link BakeUV 64 0 muted_link)" UNSUPPORTED_MATERIAL
run_fail muted_node "$(base_params fixture/muted-node BakeUV 64 0 muted_node)" UNSUPPORTED_MATERIAL
run_fail muted_vector "$(base_params fixture/muted-vector BakeUV 64 0 muted_vector)" UNSUPPORTED_MATERIAL
run_fail bad_sampling "$(base_params fixture/bad-sampling BakeUV 64 0 bad_sampling)" UNSUPPORTED_MATERIAL
run_fail bad_projection "$(base_params fixture/bad-projection BakeUV 64 0 bad_projection)" UNSUPPORTED_MATERIAL
run_fail source_uv_range "$(base_params fixture/bad-source-uv-range BakeUV 64 0 source_uv_range)" SOURCE_UV_OUT_OF_RANGE
run_fail generated_image "$(base_params fixture/bad-generated BakeUV 64 0 generated_image)" UNSUPPORTED_IMAGE
run_fail degenerate_3d_first "$(base_params fixture/degenerate-3d-first BakeUV 64 0 degenerate_3d_first)" GEOMETRY_DEGENERATE
run_fail degenerate_3d_last "$(base_params fixture/degenerate-3d-last BakeUV 64 0 degenerate_3d_last)" GEOMETRY_DEGENERATE
# Output path inspection failures must reject instead of writing blindly.
run_script "$S_FAIL" "$SCRIPT" "{\"op\":\"basecolor\",\"part\":\"fixture/gray\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$UNCHECK_OUT/escape.png\"}" "$WORK/output_uncheckable.json" "$UNCHECK_ROOT"
jq -e '.ok == false and .changed == false and .error.code == "OUTPUT_UNCHECKABLE"' "$WORK/output_uncheckable.json.result" >/dev/null || { cat "$WORK/output_uncheckable.json.result" >&2; fail "output outside root must be rejected as uncheckable"; }
[[ ! -e "$UNCHECK_OUT/escape.png" ]] || fail "uncheckable output was created"
run_basecolor "$S_FAIL" "{\"op\":\"basecolor\",\"part\":\"fixture/gray\",\"target_uv\":\"BakeUV\",\"resolution\":32,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/no_parent/escape.png\"}" "$WORK/output_parent_missing.json"
jq -e '.ok == false and .changed == false and .error.code == "OUTPUT_UNCHECKABLE"' "$WORK/output_parent_missing.json.result" >/dev/null || { cat "$WORK/output_parent_missing.json.result" >&2; fail "missing output parent must be rejected as uncheckable"; }
[[ ! -e "$DELIVERY/out_fail/no_parent/escape.png" ]] || fail "missing-parent output was created"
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
mod = res("modifier")
assert mod["error"]["details"]["count"] == 1 and mod["error"]["details"]["modifiers"][0]["type"] == "SUBSURF", mod["error"]["details"]
modh = res("modifier_hidden")
assert modh["error"]["details"]["count"] == 1 and modh["error"]["details"]["modifiers"][0]["show_viewport"] is False, modh["error"]["details"]
for name, path in (("muted_link", "base_color"), ("muted_vector", "texture_vector")):
    r = res(name)
    assert r["error"]["details"]["reason"] == "muted_link" and r["error"]["details"]["path"] == path, r["error"]["details"]
mn = res("muted_node")
assert mn["error"]["details"]["reason"] == "muted_node" and "BaseColorTexture" in mn["error"]["details"]["muted_nodes"], mn["error"]["details"]
bs = res("bad_sampling")
assert bs["error"]["details"]["reason"] == "unsupported_texture_sampling" and bs["error"]["details"]["interpolation"] == "Linear", bs["error"]["details"]
bp = res("bad_projection")
assert bp["error"]["details"]["reason"] == "unsupported_texture_sampling" and bp["error"]["details"]["projection"] == "BOX", bp["error"]["details"]
suv = res("source_uv_range")
assert suv["error"]["code"] == "SOURCE_UV_OUT_OF_RANGE" and suv["error"]["details"]["invalid_count"] >= 1, suv["error"]["details"]
gi = res("generated_image")
assert gi["error"]["code"] == "UNSUPPORTED_IMAGE" and "source_generated" in gi["error"]["details"]["reasons"], gi["error"]["details"]
for name, island_idx, face_idx in (("degenerate_3d_first", 0, 0), ("degenerate_3d_last", 6, 6)):
    d3 = res(name)
    assert d3["error"]["code"] == "GEOMETRY_DEGENERATE", d3["error"]
    geom = d3["error"]["details"]["uv"]["geometry"]["degenerate_3d"]
    assert geom["triangle_count"] == 2 and geom["face_count"] == 1, geom
    assert geom["faces"] == [face_idx] and geom["islands"] == [island_idx], geom
    assert geom["samples"] and geom["samples"][0]["slot"] == 0 and geom["samples"][0]["island"] == island_idx, geom
    assert d3["error"]["details"]["violations"][0]["code"] == "GEOMETRY_DEGENERATE"
for n in ("output_uncheckable", "output_parent_missing"):
    p = os.path.join(w, n + ".json.result")
    if os.path.exists(p):
        r = json.load(open(p))
        assert r["ok"] is False and r["changed"] is False and r["error"]["code"] == "OUTPUT_UNCHECKABLE", r
assert not os.path.exists(os.path.join(w, "uncheck_out", "escape.png"))
assert not os.path.exists(os.path.join(faildir, "no_parent", "escape.png"))
before = json.load(open(os.path.join(w, "probe_fail_before.json.result")))
after = json.load(open(os.path.join(w, "probe_fail_after.json.result")))
assert before == after, "failure path changed the live scene"
print("ok: transform/material/UV failures separated and existing PNG preserved")
PY

log "4. Hot-cache moved texture, live muted link, dirty/packed images and empty selection restore"
cat > "$WORK/read_pattern_cache.js" <<'JS'
const img = D.images.get("Pattern");
const size = [img.size[0], img.size[1]];
const px = img.pixels;
const first = Array.from(px).slice(0, 4);
return { size: size, first: first, has_data: img.has_data, is_dirty: img.is_dirty };
JS
open_existing "$S_HOT" "$HOT/panel_delivery.blend"
run_script "$S_HOT" "$WORK/read_pattern_cache.js" "{}" "$WORK/hot_read.json"
run_script "$S_HOT" "$WORK/probe.js" "{}" "$WORK/probe_hot_before.json"
mv "$HOT/tex/pattern.png" "$HOT/tex/pattern_moved.png"
run_script "$S_HOT" "$SCRIPT" "{\"op\":\"basecolor\",\"part\":\"fixture/panel\",\"target_uv\":\"BakeUV\",\"resolution\":128,\"margin_px\":0,\"output\":\"$HOT/out/hot.png\"}" "$WORK/hot_after_move.json" "$HOT"
run_script "$S_HOT" "$WORK/probe.js" "{}" "$WORK/probe_hot_after.json"
close_session "$S_HOT"
open_existing "$S_HOT_COLD" "$HOT/panel_delivery.blend"
run_script "$S_HOT_COLD" "$SCRIPT" "{\"op\":\"basecolor\",\"part\":\"fixture/panel\",\"target_uv\":\"BakeUV\",\"resolution\":128,\"margin_px\":0,\"output\":\"$HOT/out/hot_cold.png\"}" "$WORK/hot_cold.json" "$HOT"
close_session "$S_HOT_COLD"

cat > "$WORK/mute_live.js" <<'JS'
const mat = D.materials.get("MatTexA");
const bsdf = mat.node_tree.nodes.get("Principled BSDF");
const input = bsdf.inputs.get("Base Color");
input.links[0].is_muted = true;
return { is_muted: input.links[0].is_muted, default_value: Array.from(input.default_value) };
JS
open_existing "$S_REVIEW" "$DELIVERY/panel_delivery.blend"
run_script "$S_REVIEW" "$WORK/mute_live.js" "{}" "$WORK/muted_live_setup.json"
run_script "$S_REVIEW" "$WORK/probe.js" "{}" "$WORK/probe_muted_before.json"
run_script "$S_REVIEW" "$SCRIPT" "{\"op\":\"basecolor\",\"part\":\"fixture/panel\",\"target_uv\":\"BakeUV\",\"resolution\":128,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/muted_live.png\"}" "$WORK/muted_live.json" "$DELIVERY"
run_script "$S_REVIEW" "$WORK/probe.js" "{}" "$WORK/probe_muted_after.json"
close_session "$S_REVIEW"

cat > "$WORK/dirty_live.js" <<'JS'
const img = D.images.get("Pattern");
const px = img.pixels;
px[0] = 0.25;
return { dirty: img.is_dirty, has_data: img.has_data };
JS
open_existing "$S_REVIEW" "$DELIVERY/panel_delivery.blend"
run_script "$S_REVIEW" "$WORK/dirty_live.js" "{}" "$WORK/dirty_live_setup.json"
run_script "$S_REVIEW" "$SCRIPT" "{\"op\":\"basecolor\",\"part\":\"fixture/panel\",\"target_uv\":\"BakeUV\",\"resolution\":128,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/dirty_live.png\"}" "$WORK/dirty_live.json" "$DELIVERY"
close_session "$S_REVIEW"

cat > "$WORK/packed_live.js" <<'JS'
const img = D.images.get("Pattern");
const ret = img.pack();
return { packed: !!img.packed_file, source: img.source, dirty: img.is_dirty, ret_type: typeof ret };
JS
open_existing "$S_REVIEW" "$DELIVERY/panel_delivery.blend"
run_script "$S_REVIEW" "$WORK/packed_live.js" "{}" "$WORK/packed_live_setup.json"
run_script "$S_REVIEW" "$SCRIPT" "{\"op\":\"basecolor\",\"part\":\"fixture/panel\",\"target_uv\":\"BakeUV\",\"resolution\":128,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/packed_live.png\"}" "$WORK/packed_live.json" "$DELIVERY"
close_session "$S_REVIEW"

cat > "$WORK/colorspace_live.js" <<'JS'
const img = D.images.get("Pattern");
img.colorspace_settings.name = "Non-Color";
return { colorspace: img.colorspace_settings.name };
JS
open_existing "$S_REVIEW" "$DELIVERY/panel_delivery.blend"
run_script "$S_REVIEW" "$WORK/colorspace_live.js" "{}" "$WORK/colorspace_live_setup.json"
run_script "$S_REVIEW" "$SCRIPT" "{\"op\":\"basecolor\",\"part\":\"fixture/panel\",\"target_uv\":\"BakeUV\",\"resolution\":128,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/colorspace_live.png\"}" "$WORK/colorspace_live.json" "$DELIVERY"
close_session "$S_REVIEW"

cat > "$WORK/sequence_live.js" <<'JS'
const img = D.images.get("Pattern");
img.source = "SEQUENCE";
return { source: img.source, filepath: img.filepath };
JS
open_existing "$S_REVIEW" "$DELIVERY/panel_delivery.blend"
run_script "$S_REVIEW" "$WORK/sequence_live.js" "{}" "$WORK/sequence_live_setup.json"
run_script "$S_REVIEW" "$SCRIPT" "{\"op\":\"basecolor\",\"part\":\"fixture/panel\",\"target_uv\":\"BakeUV\",\"resolution\":128,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/sequence_live.png\"}" "$WORK/sequence_live.json" "$DELIVERY"
close_session "$S_REVIEW"

cat > "$WORK/empty_select.js" <<'JS'
for (const ob of C.scene.objects) {
  try { ob.select_set(false); } catch (err) {}
}
const panel = D.objects.get("BcPanel");
C.view_layer.objects.active = panel;
return {
  active: C.view_layer.objects.active ? C.view_layer.objects.active.name : null,
  selected: Array.from(C.scene.objects).filter((o) => o.select_get()).map((o) => o.name).sort()
};
JS
open_existing "$S_SELECT" "$DELIVERY/panel_delivery.blend"
run_script "$S_SELECT" "$WORK/empty_select.js" "{}" "$WORK/select_setup.json"
run_script "$S_SELECT" "$WORK/probe.js" "{}" "$WORK/probe_select_before.json"
rm -f "$DELIVERY/out/select.png"
run_basecolor "$S_SELECT" "{\"op\":\"basecolor\",\"part\":\"fixture/panel\",\"target_uv\":\"BakeUV\",\"resolution\":128,\"margin_px\":2,\"output\":\"$DELIVERY/out/select.png\"}" "$WORK/select_run.json"
run_script "$S_SELECT" "$WORK/probe.js" "{}" "$WORK/probe_select_after.json"
close_session "$S_SELECT"
[[ -f "$DELIVERY/out/select.png" ]] || fail "empty-selection bake did not produce output"
rm -f "$DELIVERY/out/select.png"

python3 - "$WORK" "$HOT" "$DELIVERY" <<'PY'
import json, os, sys
w, hot, delivery = sys.argv[1:4]
def load(name):
    return json.load(open(os.path.join(w, name + ".json.result")))
hot_read = load("hot_read")
assert hot_read["size"] == [64, 64] and len(hot_read["first"]) == 4, hot_read
assert hot_read["has_data"] is True and hot_read["is_dirty"] is False, hot_read
hot_after = load("hot_after_move")
assert hot_after["ok"] is False and hot_after["changed"] is False, hot_after
assert hot_after["error"]["code"] == "MISSING_TEXTURE", hot_after["error"]
assert hot_after["error"]["details"]["reason"] == "missing_file", hot_after["error"]["details"]
assert hot_after["error"]["details"]["cached_size"] == [64, 64], hot_after["error"]["details"]
assert load("probe_hot_before") == load("probe_hot_after"), "hot missing-file failure changed scene"
hot_cold = load("hot_cold")
assert hot_cold["ok"] is False and hot_cold["changed"] is False and hot_cold["error"]["code"] == "MISSING_TEXTURE", hot_cold
assert os.listdir(os.path.join(hot, "out")) == [], os.listdir(os.path.join(hot, "out"))

mute_setup = load("muted_live_setup")
assert mute_setup["is_muted"] is True and abs(mute_setup["default_value"][0] - 0.5) < 1e-5, mute_setup
muted = load("muted_live")
assert muted["ok"] is False and muted["changed"] is False and muted["error"]["code"] == "UNSUPPORTED_MATERIAL", muted
assert muted["error"]["details"]["reason"] == "muted_link" and muted["error"]["details"]["path"] == "base_color", muted["error"]["details"]
assert load("probe_muted_before") == load("probe_muted_after"), "muted link failure changed scene state"
assert not os.path.exists(os.path.join(delivery, "out_fail", "muted_live.png"))

dirty_setup = load("dirty_live_setup")
assert dirty_setup["dirty"] is True, dirty_setup
dirty = load("dirty_live")
assert dirty["ok"] is False and dirty["changed"] is False and dirty["error"]["code"] == "UNSUPPORTED_IMAGE", dirty
assert "dirty" in dirty["error"]["details"]["reasons"], dirty["error"]["details"]
assert not os.path.exists(os.path.join(delivery, "out_fail", "dirty_live.png"))
packed_setup = load("packed_live_setup")
assert packed_setup["packed"] is True, packed_setup
packed = load("packed_live")
assert packed["ok"] is False and packed["changed"] is False and packed["error"]["code"] == "UNSUPPORTED_IMAGE", packed
assert "packed" in packed["error"]["details"]["reasons"], packed["error"]["details"]
assert not os.path.exists(os.path.join(delivery, "out_fail", "packed_live.png"))
colorspace_setup = load("colorspace_live_setup")
assert colorspace_setup["colorspace"] == "Non-Color", colorspace_setup
colorspace = load("colorspace_live")
assert colorspace["error"]["code"] == "UNSUPPORTED_IMAGE" and "colorspace_non-color" in colorspace["error"]["details"]["reasons"], colorspace
assert not os.path.exists(os.path.join(delivery, "out_fail", "colorspace_live.png"))
sequence_setup = load("sequence_live_setup")
assert sequence_setup["source"] == "SEQUENCE", sequence_setup
sequence = load("sequence_live")
assert sequence["error"]["code"] == "UNSUPPORTED_IMAGE" and "source_sequence" in sequence["error"]["details"]["reasons"], sequence
assert not os.path.exists(os.path.join(delivery, "out_fail", "sequence_live.png"))

select_setup = load("select_setup")
assert select_setup["active"] == "BcPanel" and select_setup["selected"] == [], select_setup
select_run = load("select_run")
assert select_run["ok"] is True and select_run["changed"] is False, select_run
assert load("probe_select_before") == load("probe_select_after"), "empty selection was not restored exactly"
after = load("probe_select_after")
assert after["active"] == "BcPanel" and after["selected"] == [], after
print("ok: hot-cache moved texture rejected, live muted link rejected, dirty/packed rejected, empty selection restored")
PY

log "5. Legal black/magenta and seven-island coverage beyond display truncation limits"
open_existing "$S_SPECIAL" "$DELIVERY/panel_delivery.blend"
rm -f "$DELIVERY/out/seven.png" "$DELIVERY/out/black.png" "$DELIVERY/out/magenta.png"
run_basecolor "$S_SPECIAL" "{\"op\":\"basecolor\",\"part\":\"fixture/seven-islands\",\"target_uv\":\"BakeUV\",\"resolution\":128,\"margin_px\":0,\"output\":\"$DELIVERY/out/seven.png\"}" "$WORK/seven.json"
run_basecolor "$S_SPECIAL" "{\"op\":\"basecolor\",\"part\":\"fixture/black\",\"target_uv\":\"BakeUV\",\"resolution\":64,\"margin_px\":0,\"output\":\"$DELIVERY/out/black.png\"}" "$WORK/black.json"
run_basecolor "$S_SPECIAL" "{\"op\":\"basecolor\",\"part\":\"fixture/magenta\",\"target_uv\":\"BakeUV\",\"resolution\":64,\"margin_px\":0,\"output\":\"$DELIVERY/out/magenta.png\"}" "$WORK/magenta.json"
close_session "$S_SPECIAL"
python3 - "$WORK" "$DELIVERY/out/seven.png" "$DELIVERY/out/black.png" "$DELIVERY/out/magenta.png" "$CONVERT" <<'PY'
import json, os, subprocess, sys
w, seven_png, black_png, magenta_png, convert = sys.argv[1:6]
def load(name):
    return json.load(open(os.path.join(w, name + ".json.result")))
def decode_rgb(path):
    return subprocess.run([convert, path, "-depth", "8", "rgb:-"], check=True, capture_output=True).stdout
def decode_rgba(path):
    return subprocess.run([convert, path, "-depth", "8", "rgba:-"], check=True, capture_output=True).stdout
seven = load("seven")
assert seven["ok"] is True and seven["changed"] is False and seven["report"]["checks"]["all_ok"] is True
cov = seven["report"]["target_uv"]["coverage"]
assert cov["checks"]["verified"] is True and cov["checks"]["expected_equals_actual"] is True
assert cov["display_truncated"] is True and len(cov["reference_samples"]) == 24, len(cov["reference_samples"])
assert cov["totals"]["island_count"] == 7 and cov["totals"]["group_count"] == 7
assert len(cov["groups"]) == 7
assert all(g["strict_center_pixels"] > 0 and g["expected_pixels"] > 0 for g in cov["groups"])
assert all(g["expected_pixels"] == g["actual_hit_pixels"] and g["missing_hit_pixels"] == 0 for g in cov["groups"])
assert all(g["sample"] is not None and g["samples_truncated"] is True for g in cov["groups"])
assert [g["island"] for g in cov["groups"]] == list(range(7))
assert cov["totals"]["expected_pixels"] == cov["totals"]["actual_hit_pixels"]
assert cov["totals"]["raw_alpha_hit_pixels"] == cov["totals"]["expected_pixels"] + cov["totals"]["boundary_hit_pixels"]
assert cov["totals"]["boundary_hit_pixels"] > 0
assert cov["totals"]["missing_hit_pixels"] == 0 and cov["totals"]["unexpected_hit_pixels"] == 0
assert {s["island"] for s in cov["reference_samples"]} == set(range(7))
assert all(s["base_color_kind"] == "constant" and all(abs(v - 0.18) < 1e-6 for v in s["constant_linear"]) for s in cov["reference_samples"])
raw = decode_rgb(seven_png)
R = seven["report"]["output"]["width"]
assert len(raw) == R * R * 3
colors = [tuple(raw[i:i+3]) for i in range(0, len(raw), 3)]
assert all(c in ((0, 0, 0), (118, 118, 118)) for c in colors)
assert sum(1 for c in colors if c == (118, 118, 118)) == cov["totals"]["raw_alpha_hit_pixels"]
assert len(cov["reference_samples"]) < cov["totals"]["expected_pixels"]

black = load("black")
assert black["ok"] is True and black["report"]["checks"]["all_ok"] is True
covb = black["report"]["target_uv"]["coverage"]
assert covb["totals"]["expected_pixels"] > 0 and covb["totals"]["expected_pixels"] == covb["totals"]["actual_hit_pixels"]
assert covb["totals"]["missing_hit_pixels"] == 0 and covb["totals"]["unexpected_hit_pixels"] == 0
assert all(s["constant_linear"] == [0, 0, 0] for s in covb["reference_samples"])
black_raw = decode_rgba(black_png)
Rb = black["report"]["output"]["width"]
assert len(black_raw) == Rb * Rb * 4
assert all(black_raw[i:i+3] == b"\x00\x00\x00" and black_raw[i+3] == 255 for i in range(0, len(black_raw), 4))
assert all(s["pixel"] == [s["pixel"][0], s["pixel"][1]] for s in covb["reference_samples"])

magenta = load("magenta")
assert magenta["ok"] is True and magenta["report"]["checks"]["all_ok"] is True
covm = magenta["report"]["target_uv"]["coverage"]
assert covm["totals"]["expected_pixels"] > 0 and covm["totals"]["expected_pixels"] == covm["totals"]["actual_hit_pixels"]
assert covm["totals"]["missing_hit_pixels"] == 0 and covm["totals"]["unexpected_hit_pixels"] == 0
assert all(s["constant_linear"] == [1, 0, 1] for s in covm["reference_samples"])
mag_raw = decode_rgba(magenta_png)
Rm = magenta["report"]["output"]["width"]
assert len(mag_raw) == Rm * Rm * 4
mag_count = 0
for i in range(0, len(mag_raw), 4):
    rgb = tuple(mag_raw[i:i+3])
    assert mag_raw[i+3] == 255
    assert rgb in ((0, 0, 0), (255, 0, 255)), rgb
    if rgb == (255, 0, 255):
        mag_count += 1
assert mag_count == covm["totals"]["expected_pixels"], (mag_count, covm["totals"])
for s in covm["reference_samples"]:
    x, y = s["pixel"]
    row = Rm - 1 - y
    i = (row * Rm + x) * 4
    assert tuple(mag_raw[i:i+3]) == (255, 0, 255), (s, tuple(mag_raw[i:i+3]))
print("ok: legal black/magenta independently decode and 7-island full-pixel verdict ignores display truncation")
PY

log "6. Shape-key rejection, distributed group verification samples, two-face and 25-island last group"
open_existing "$S_SPECIAL" "$DELIVERY/panel_delivery.blend"
rm -f "$DELIVERY/out_fail/shape_key_w0.png" "$DELIVERY/out_fail/shape_key_w1.png" "$DELIVERY/out/two_face.png" "$DELIVERY/out/twenty_five.png"
run_basecolor "$S_SPECIAL" "{\"op\":\"basecolor\",\"part\":\"fixture/shape-key-fold\",\"target_uv\":\"BakeUV\",\"resolution\":128,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/shape_key_w0.png\"}" "$WORK/shape_key_w0.json"
cat > "$WORK/set_fold_one.js" <<'JS'
const ob = D.objects.get("ShapeKeyFoldPart");
const sk = ob.data.shape_keys;
const fold = Array.from(sk.key_blocks).find((k) => k.name === "Fold");
fold.value = 1;
return {
  shape_keys_present: !!sk,
  keys: Array.from(sk.key_blocks, (k) => ({ name: k.name, value: k.value }))
};
JS
run_script "$S_SPECIAL" "$WORK/set_fold_one.js" "{}" "$WORK/fold_one_setup.json"
run_script "$S_SPECIAL" "$WORK/probe.js" "{}" "$WORK/probe_shape_before.json"
run_basecolor "$S_SPECIAL" "{\"op\":\"basecolor\",\"part\":\"fixture/shape-key-fold\",\"target_uv\":\"BakeUV\",\"resolution\":128,\"margin_px\":0,\"output\":\"$DELIVERY/out_fail/shape_key_w1.png\"}" "$WORK/shape_key_w1.json"
run_script "$S_SPECIAL" "$WORK/probe.js" "{}" "$WORK/probe_shape_after.json"
run_basecolor "$S_SPECIAL" "{\"op\":\"basecolor\",\"part\":\"fixture/two-face-normal\",\"target_uv\":\"BakeUV\",\"resolution\":128,\"margin_px\":0,\"output\":\"$DELIVERY/out/two_face.png\"}" "$WORK/two_face.json"
run_basecolor "$S_SPECIAL" "{\"op\":\"basecolor\",\"part\":\"fixture/twenty-five-islands\",\"target_uv\":\"BakeUV\",\"resolution\":128,\"margin_px\":0,\"output\":\"$DELIVERY/out/twenty_five.png\"}" "$WORK/twenty_five.json"
close_session "$S_SPECIAL"
python3 - "$WORK" "$DELIVERY/out/two_face.png" "$DELIVERY/out/twenty_five.png" "$CONVERT" <<'PY'
import json, os, subprocess, sys
w, two_png, twenty_png, convert = sys.argv[1:5]
def load(name):
    return json.load(open(os.path.join(w, name + ".json.result")))
def decode_rgb(path):
    return subprocess.run([convert, path, "-depth", "8", "rgb:-"], check=True, capture_output=True).stdout
def png_pixel(raw, R, H, x, y):
    row = H - 1 - y
    i = (row * R + x) * 3
    return list(raw[i:i+3])
for name, expected_fold in (("shape_key_w0", 0), ("shape_key_w1", 1)):
    r = load(name)
    assert r["ok"] is False and r["changed"] is False, r
    assert r["error"]["code"] == "UNSUPPORTED_SHAPE_KEYS", r["error"]
    d = r["error"]["details"]
    assert d["shape_keys_present"] is True and d["count"] == 2, d
    names = [b["name"] for b in d["key_blocks"]]
    assert names == ["Basis", "Fold"], names
    fold = [b for b in d["key_blocks"] if b["name"] == "Fold"][0]
    assert abs(fold["value"] - expected_fold) < 1e-5, fold
    assert not os.path.exists(os.path.join(w, "delivery", "out_fail", name + ".png"))
assert load("probe_shape_before") == load("probe_shape_after"), "shape-key rejection changed scene state"
shape_ob = [o for o in load("probe_shape_after")["objects"] if o["name"] == "ShapeKeyFoldPart"][0]
assert shape_ob["shape_keys"] and abs([k for k in shape_ob["shape_keys"] if k["name"] == "Fold"][0]["value"] - 1) < 1e-5, shape_ob

two = load("two_face")
assert two["ok"] is True and two["changed"] is False and two["report"]["checks"]["all_ok"] is True
assert two["report"]["shape_keys"] == {"count": 0, "key_blocks": []}, two["report"]["shape_keys"]
assert two["report"]["checks"]["shape_keys_ok"] is True
uv = two["report"]["target_uv"]
assert uv["islands"]["count"] == 1 and uv["islands"]["items"][0]["faces"] == 2
cov = uv["coverage"]
assert len(cov["groups"]) == 1 and cov["groups"][0]["island"] == 0 and cov["groups"][0]["slot"] == 0
g = cov["groups"][0]
assert g["faces"] == 2 and g["strict_center_pixels"] == 6144 and g["expected_pixels"] == 6144, g
assert g["actual_hit_pixels"] == 6144 and g["missing_hit_pixels"] == 0
assert cov["totals"]["unexpected_hit_pixels"] == 0
vs = g["verification_samples"]
assert len(vs) == 4 and len({(s["pixel"][0], s["pixel"][1]) for s in vs}) == 4
assert {s["face"] for s in vs} == {0, 1}, vs
assert sorted(s["face"] for s in vs) == [0, 0, 1, 1], vs
xs = [s["pixel"][0] for s in vs]; ys = [s["pixel"][1] for s in vs]
assert min(xs) < 64 <= max(xs), xs
assert max(xs) - min(xs) >= 60 and max(ys) - min(ys) >= 30, (xs, ys)
samp = g["verification_sampling"]
assert samp["max_samples_per_group"] == 4 and samp["selected_samples"] == 4
assert samp["faces_with_strict_centers"] == 2 and samp["faces_covered"] == [0, 1]
assert samp["all_faces_with_strict_centers_covered"] is True
assert samp["candidate_bounds"] == {"min_pixel": [16, 32], "max_pixel": [111, 95]}, samp["candidate_bounds"]
assert "all strict interior" in samp["strict_center_range"]
assert "candidate_range" not in samp
assert samp["candidate_pool"]["per_triangle_max_rows"] == 12
assert samp["candidate_pool"]["per_row_max_points"] == 5
assert samp["candidate_pool"]["max_points_per_triangle"] == 60
assert samp["candidate_pool"]["deduplicated"] is True
assert 0 < samp["candidate_pool"]["generated_candidate_points"] < 6144, samp["candidate_pool"]
assert "not all strict interior" in samp["candidate_pool"]["description"]
assert cov["verification_sample_policy"]["candidate_pool"]["max_points_per_triangle"] == 60
assert "candidate_range" not in cov["verification_sample_policy"]
assert "not full-group color proof" in samp["color_proof_scope"]
assert cov["verification_sample_policy"]["global_display_cap_applies_to_group_verification_samples"] is False
raw_two = decode_rgb(two_png)
R = two["report"]["output"]["width"]
for y in range(32, 96):
    for x in range(16, 112):
        assert png_pixel(raw_two, R, R, x, y) == [118, 118, 118], (x, y, png_pixel(raw_two, R, R, x, y))
for s in vs:
    assert png_pixel(raw_two, R, R, s["pixel"][0], s["pixel"][1]) == [118, 118, 118], s

tf = load("twenty_five")
assert tf["ok"] is True and tf["changed"] is False and tf["report"]["checks"]["all_ok"] is True
cov25 = tf["report"]["target_uv"]["coverage"]
assert cov25["totals"]["island_count"] == 25 and cov25["totals"]["group_count"] == 25
assert cov25["totals"]["verification_sample_count"] == 100, cov25["totals"]
assert len(cov25["groups"]) == 25
assert all(len(g["verification_samples"]) == 4 for g in cov25["groups"])
refs = cov25["reference_samples"]
assert len(refs) == 24 and cov25["display_truncated"] is True
assert {s["island"] for s in refs} == set(range(24)), "global display list should stop before island 24"
last = cov25["groups"][-1]
assert last["island"] == 24 and last["slot"] == 0
last_vs = last["verification_samples"]
assert len(last_vs) == 4 and len({(s["pixel"][0], s["pixel"][1]) for s in last_vs}) == 4
assert last["verification_sampling"]["selected_samples"] == 4
assert last["verification_sampling"]["faces_covered"] and last["verification_sampling"]["faces_with_strict_centers"] == 1
assert last["expected_pixels"] == last["actual_hit_pixels"]
raw_tf = decode_rgb(twenty_png)
Rtf = tf["report"]["output"]["width"]
for g in cov25["groups"]:
    for s in g["verification_samples"]:
        assert png_pixel(raw_tf, Rtf, Rtf, s["pixel"][0], s["pixel"][1]) == [118, 118, 118], (g["island"], s)
for s in last_vs:
    assert png_pixel(raw_tf, Rtf, Rtf, s["pixel"][0], s["pixel"][1]) == [118, 118, 118], s
print("ok: shape keys rejected at weight 0/1, two-face group samples cover both faces/spread, 25-island last group has 4 samples outside global cap")
PY

log "7. Near-grid UV boundary rasterization and out-of-bounds separation"
cat > "$WORK/grid_boundary_build.js" <<'JS'
const mat = D.materials.new("SimpleMat");
mat.use_nodes = true;
const bsdf = mat.node_tree.nodes.get("Principled BSDF");
bsdf.inputs.get("Base Color").default_value = [0.18, 0.18, 0.18, 1];
bsdf.inputs.get("Emission Strength").default_value = 0;
function addPart(id, u0, u1, v0, v1) {
  const verts = [[0,0,0],[1,0,0],[1,1,0],[0,1,0]];
  const me = D.meshes.new(id + "Mesh");
  me.from_pydata(verts, [], [[0,1,2,3]]);
  me.update();
  me.materials.append(mat);
  const ob = D.objects.new(id, me);
  C.scene.collection.objects.link(ob);
  ob["bk_id"] = id;
  const layer = me.uv_layers.new({ name: "BakeUV" });
  const vals = [[u0,v0],[u1,v0],[u1,v1],[u0,v1]];
  for (let i = 0; i < 4; i++) {
    layer.data[i].uv.x = vals[i][0];
    layer.data[i].uv.y = vals[i][1];
  }
}
const edge = Math.fround(0.03125 + 2 * 2 ** -28);
const sliverEdge = Math.fround(0.03125 + 2e-7);
addPart("fixture/grid-boundary", 0.2531, 0.7319, edge, edge + 0.30);
addPart("fixture/grid-sliver", 0.2531, 0.7319, sliverEdge, sliverEdge + 0.50);
addPart("fixture/grid-oob", 0.2531, 1.00002, 0.2031, 0.7031);
return { edge, sliverEdge, u: [0.2531, 0.7319], v: [edge, edge + 0.30, sliverEdge, sliverEdge + 0.50] };
JS
reset_empty "$S_GRID"
run_script "$S_GRID" "$WORK/grid_boundary_build.js" "{}" "$WORK/grid_boundary_build.json"
mkdir -p "$DELIVERY/out_grid"
grid_run() {
  local part="$1" res="$2" slot="$3"
  local out="$DELIVERY/out_grid/${slot}_${res}.png"
  rm -f "$out"
  run_basecolor "$S_GRID" "{\"op\":\"basecolor\",\"part\":\"fixture/${part}\",\"target_uv\":\"BakeUV\",\"resolution\":${res},\"margin_px\":0,\"output\":\"$out\"}" "$WORK/grid_${slot}_${res}.json"
}
grid_run grid-boundary 128 boundary
grid_run grid-boundary 256 boundary
grid_run grid-boundary 257 boundary
grid_run grid-sliver 128 sliver
grid_run grid-sliver 256 sliver
grid_run grid-sliver 257 sliver
rm -f "$DELIVERY/out_grid/oob.png"
run_basecolor "$S_GRID" "{\"op\":\"basecolor\",\"part\":\"fixture/grid-oob\",\"target_uv\":\"BakeUV\",\"resolution\":128,\"margin_px\":0,\"output\":\"$DELIVERY/out_grid/oob.png\"}" "$WORK/grid_oob.json"
close_session "$S_GRID"
python3 - "$WORK" "$DELIVERY/out_grid/oob.png" <<'PY'
import json, os, sys
w, oob_png = sys.argv[1:3]
def load(name):
    return json.load(open(os.path.join(w, name + ".json.result")))
for kind in ("boundary", "sliver"):
    rows = {}
    for res in (128, 256, 257):
        r = load("grid_%s_%d" % (kind, res))
        assert r["ok"] is True and r["changed"] is False, r
        assert r["report"]["checks"]["all_ok"] is True, r["report"]["checks"]
        cov = r["report"]["target_uv"]["coverage"]
        t = cov["totals"]
        assert cov["checks"]["verified"] is True and cov["checks"]["expected_equals_actual"] is True, t
        assert t["missing_hit_pixels"] == 0 and t["unexpected_hit_pixels"] == 0, (kind, res, t)
        assert t["expected_pixels"] == t["actual_hit_pixels"], (kind, res, t)
        assert t["raw_alpha_hit_pixels"] == t["expected_pixels"] + t["boundary_hit_pixels"], (kind, res, t)
        if kind == "sliver" and res in (128, 256):
            assert t["excluded_boundary_pixels"] == t["boundary_hit_pixels"] > 0, t
        else:
            assert t["excluded_boundary_pixels"] == 0, t
        assert t["strict_center_pixels"] > 0, (kind, res, t)
        assert "0.002 px" in cov["policy"]["boundary_hits"], cov["policy"]
        rows[res] = t
    assert rows[128]["boundary_hit_pixels"] > 0, (kind, rows[128])
    assert rows[256]["boundary_hit_pixels"] > rows[128]["boundary_hit_pixels"], (kind, rows)
    assert rows[257]["boundary_hit_pixels"] == 0, (kind, rows[257])
    assert rows[257]["raw_alpha_hit_pixels"] == rows[257]["expected_pixels"], (kind, rows[257])
oob = load("grid_oob")
assert oob["ok"] is False and oob["changed"] is False, oob
assert oob["error"]["code"] == "UV_OUT_OF_BOUNDS", oob["error"]
assert not os.path.exists(oob_png)
print("ok: near-grid boundary hits separated at 128/256, 257 exact, boundary slivers tolerated, OOB rejected")
PY

log "8. Reopen delivery copy, no packed/temp residue, source bytes unchanged"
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
assert [i["name"] for i in reopen["images"]] == ["GeneratedTex", "Pattern"], reopen["images"]
assert reopen["images"] == main_before["images"]
assert all(i["packed"] is False for i in reopen["images"])
pattern = [i for i in reopen["images"] if i["name"] == "Pattern"][0]
assert pattern["filepath"] == "//tex/pattern.png"
assert not any("BK_" in n for n in os.listdir(os.path.join(w, "delivery", "out")))
PY
sha256sum -c "$WORK/source.sha256" >/dev/null
sha256sum -c "$WORK/delivery.sha256" >/dev/null
# Outputs are external only: panel moved, gray/clamp remain; no hidden temp files.
python3 - "$DELIVERY" "$FAILOUT" <<'PY'
import os, sys
delivery, failout = sys.argv[1:3]
out = sorted(os.listdir(os.path.join(delivery, "out")))
assert out == ["black.png", "clamp.png", "gray.png", "magenta.png", "seven.png", "twenty_five.png", "two_face.png"], out
assert not any(name.startswith(".") or name.endswith(".tmp") for name in out)
print("ok: reopen shows only original external Pattern image and output directory has only external PNGs")
PY
if [[ -n ${BK:-} ]]; then
  python3 "$ROOT/tests/bake.py" "$DELIVERY/panel_delivery.blend" "$WORK/panel.json.result" "$MOVED/panel_moved.png"
fi
log "all base-color checks passed"
