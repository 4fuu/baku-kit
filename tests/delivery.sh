#!/usr/bin/env bash
# Phase 3 delivery regression test for Baku 0.7.5 and the bk delivery command.
#
# Requires the shared CLI wiring for `bk deliver` (see docs/delivery.md), the
# pinned Baku runtime, jq, python3 and ImageMagick 6 or 7 (`convert` or
# `magick`). Set BK to the bk executable when it is not on PATH, BK_BA to the
# pinned ba executable, or MAGICK to the ImageMagick executable.
#
# Covers: locked live freeze with pending/sequence/tip checks; explicit branch
# and revision snapshots; external texture byte freezing and relocation;
# missing/dirty/unsupported dependency failures; centimeter textured single
# closed shell delivered as metric GLB with IDs and Z-up millimetre STL;
# explicit mobile/web/game/print/film/product profiles with separated outputs,
# budget checks and required skipped evidence for missing capabilities;
# captured runtime identity pinned to Baku 0.7.5/9664773 and Blender 5.3.0;
# print wall-thickness validation measurements, explicit 0.0001 mm tolerance
# without rounding, rotated/thin plate passes, a 0.9998 mm below-tolerance
# plate block and incomplete self-intersection veto blocking publication;
# external cache detection blocking MESH_CACHE, point-cache and unreadable
# cache inventory; product isometric policy and actual film modifier counts;
# independent raw parsing and fresh-session readback; preservation/loss
# reporting; planned internal required-check gating blocking forged,
# duplicated, missing, wrong-stage/role/LOD/scope/part/unit/threshold,
# binding LOD/format/path/parent mismatches, unintegrated derived roles,
# skipped/failed and unbound records; plan-driven bound measurement artifact
# verification; film editable-structure reopen check; new-directory-only
# publication that preserves existing packages, protected
# source/dependency/script paths, working directory and BK_HOME; final output
# symlink rejection, concurrent same-target delivery, lock timeout and
# pre-publish manifest/bundle recheck; retained diagnostics; readback with
# original source resources unavailable.
#
# Environment:
#   BK              bk executable (default: bk on PATH)
#   BK_BA           path to the ba 0.7.5 executable
#   MAGICK          ImageMagick executable (default: magick or convert)
#   DELIVERY_KEEP   set to 1 to keep the temporary directory

set -euo pipefail

ROOT=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
DELIVERY="$ROOT/scripts/delivery.js"
GLB="$ROOT/scripts/glb.js"
INSPECT="$ROOT/scripts/inspect.js"
BK="${BK:-bk}"
log() { printf '== %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || fail "$1 is required"; }

need jq
need python3
MAGICK="${MAGICK:-$(command -v magick || command -v convert || true)}"
[[ -n "$MAGICK" && -x "$MAGICK" ]] || fail "ImageMagick 6 or 7 (convert or magick) is required"
export MAGICK
command -v "$BK" >/dev/null 2>&1 || fail "bk executable not found: $BK (set BK)"
if [[ -n "${BK_BA:-}" ]]; then
  BA="$BK_BA"
elif command -v ba >/dev/null 2>&1; then
  BA=$(command -v ba)
else
  fail "Baku 0.7.5 not found: set BK_BA or put ba on PATH (see docs/runtime.md)"
fi
[[ -x "$BA" ]] || fail "Baku executable is not runnable: $BA"
[[ "$("$BA" --version 2>&1 || true)" == *"0.7.5"* ]] || fail "Baku 0.7.5 required"
[[ -f "$DELIVERY" && -f "$GLB" && -f "$INSPECT" ]] || fail "missing delivery scripts"

WORK=$(mktemp -d "${TMPDIR:-/tmp}/delivery.XXXXXX")
export BK_HOME="$WORK/home"
export BK_BA="$BA"
mkdir -p "$BK_HOME" "$WORK/src" "$WORK/out" "$WORK/rhome"
SESSIONS="live two missing dirty packed filmmod cache cachemiss cachepresent cachecloth printplate printthin printbelow printdisc gameok productbad wax waxread clisolid cliwax strictmat"
cleanup() {
  local s
  for s in $SESSIONS; do
    "$BK" --session "$s" --json session close >/dev/null 2>&1 || true
  done
  BK_HOME="$WORK/rhome" "$BK" --session rg --json session close >/dev/null 2>&1 || true
  BK_HOME="$WORK/rhome" "$BK" --session rs --json session close >/dev/null 2>&1 || true
  BK_HOME="$WORK/rhome" "$BK" --session rf --json session close >/dev/null 2>&1 || true
  if [[ "${DELIVERY_KEEP:-0}" == "1" ]]; then
    printf 'Kept delivery test outputs: %s\n' "$WORK"
  else
    rm -rf "$WORK"
  fi
}
trap cleanup EXIT

bk() { "$BK" --json "$@"; }
bk_session() { local s="$1"; shift; "$BK" --session "$s" --json "$@"; }
tree_hash() { (cd "$1" && find . -type f -print0 | sort -z | xargs -0 sha256sum) | sha256sum | cut -d' ' -f1; }
sha_of() { sha256sum "$1" | cut -d' ' -f1; }
assert_manifest_files() {
  python3 - "$1" <<'PY'
import hashlib, json, os, sys
root = sys.argv[1]
manifest = json.load(open(os.path.join(root, "manifest.json"), encoding="utf-8"))
def check(rel, label):
    path = os.path.join(root, rel)
    assert os.path.isfile(path), f"missing {label}: {rel}"
assert isinstance(manifest["outputs"], dict)
for key, value in manifest["outputs"].items():
    assert isinstance(value, dict) and value.get("path"), (key, value)
    check(value["path"], f"output {key}")
    digest = hashlib.sha256(open(os.path.join(root, value["path"]), "rb").read()).hexdigest()
    assert digest == value["sha256"], (key, digest, value["sha256"])
for key, rel in manifest["reports"].items():
    check(rel, f"report {key}")
assert os.path.isfile(os.path.join(root, "freeze", "manifest.json"))
assert set(manifest["binding"]["outputs"]) == set(manifest["outputs"])
assert (os.path.isdir(os.path.join(root, "web")) == ("glb" in manifest["outputs"]))
assert (os.path.isdir(os.path.join(root, "print")) == ("stl" in manifest["outputs"]))
for record in manifest["checks"]["records"]:
    if record["status"] != "skipped":
        measurement = record["evidence"]["measurement"]
        artifacts = measurement.get("artifacts")
        if artifacts is None:
            artifacts = [measurement["artifact"]]
        for artifact in artifacts:
            check(artifact["path"], f"measurement {record['rule']}")
print("manifest files and digests ok")
PY
}

# ---------------------------------------------------------------------------
# 1. Centimeter fixture: external texture, parent EMPTY, one closed shell.
# ---------------------------------------------------------------------------
log "1. Build centimeter textured single-shell live fixture"
"$MAGICK" -size 8x8 gradient:'#ff8000-#205080' -depth 8 PNG24:"$WORK/src/tex.png"
printf '// user hand-edited script sentinel\n' > "$WORK/src/hand.js"
TEX_SHA=$(sha_of "$WORK/src/tex.png")
TEX_BYTES=$(stat -c '%s' "$WORK/src/tex.png")
HAND_SHA=$(sha_of "$WORK/src/hand.js")
bk_session live session reset --width 64 --height 64 >/dev/null
bk_session live script - --params "{\"img\":\"$WORK/src/tex.png\"}" >/dev/null <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.01;
const root = D.objects.new("AssetRoot", null);
C.scene.collection.objects.link(root);
root.location = [1, 2, 4];
root["bk_id"] = "asset-root";
root["bk_label"] = "Asset Root";
const x = 2, y = 3, z = 4;
const me = D.meshes.new("ShellMesh");
me.from_pydata(
  [[-x,-y,-z],[x,-y,-z],[x,y,-z],[-x,y,-z],[-x,-y,z],[x,-y,z],[x,y,z],[-x,y,z]],
  [],
  [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]
);
me.update();
const shell = D.objects.new("Shell", me);
C.scene.collection.objects.link(shell);
shell.parent = root;
shell["bk_id"] = "shell";
shell["bk_label"] = "Shell";
const mat = D.materials.new("ShellPaint");
mat.use_nodes = true;
const nt = mat.node_tree;
const bsdf = nt.nodes.get("Principled BSDF");
const tex = nt.nodes.new("ShaderNodeTexImage");
const img = bpy.data.images.load(params.img);
img.colorspace_settings.name = "sRGB";
tex.image = img;
nt.links.new(tex.outputs.get("Color"), bsdf.inputs.get("Base Color"));
bsdf.inputs.get("Roughness").default_value = 0.4;
me.materials.append(mat);
me.uv_layers.new({name:"UVMap"});
for (let i = 0; i < me.loops.length; i++) {
  me.uv_layers[0].data[i].uv = [((i % 4) < 2 ? 0 : 1), ((i % 4 === 0 || i % 4 === 3) ? 0 : 1)];
}
C.view_layer.update();
return true;
JS
bk_session live session save "$WORK/src/base.blend" >/dev/null
bk_session live session open "$WORK/src/base.blend" >/dev/null
bk_session live script - >/dev/null <<'JS'
const img = D.images[0];
img.filepath = "//tex.png";
img.filepath_raw = "//tex.png";
img.reload();
return true;
JS
bk_session live session save "$WORK/src/base.blend" >/dev/null
bk_session live session open "$WORK/src/base.blend" >/dev/null
bk_session live sync >/dev/null
BASE_SHA=$(sha_of "$WORK/src/base.blend")
LIVE_INSPECT_BEFORE=$(bk_session live inspect | jq -S '.data | {bounds,triangles,parts:[.parts[]|{name,id,parent,bounds}],scale}')
LIVE_HISTORY_BEFORE=$(bk_session live history | jq -S '.data | {branch,head,sequence,ancestry}')
jq -e '.head == "rev-000001" and .sequence == 1 and .branch == "main"' <<<"$LIVE_HISTORY_BEFORE" >/dev/null \
  || fail "live fixture did not publish revision 1"
# Isolated guard fixture: every file must remain untouched by protected-path attempts.
mkdir -p "$WORK/guard"
cp "$WORK/src/base.blend" "$WORK/guard/base.blend"
cp "$WORK/src/tex.png" "$WORK/guard/tex.png"
printf '// guard hand-edited script\n' > "$WORK/guard/hand.js"
GUARD_HASH=$(tree_hash "$WORK/guard")
GUARD_LIST=$(cd "$WORK/guard" && find . -mindepth 1 -print | sort)
SRC_LIST=$(cd "$WORK/src" && find . -mindepth 1 -print | sort)

# ---------------------------------------------------------------------------
# 2. Default live freeze and dual-format delivery.
# ---------------------------------------------------------------------------
log "2. Deliver live package (metric GLB + millimeter Z-up STL)"
PKG="$WORK/out/pkg"
"$BK" --session live --expect-sequence 1 --json deliver "$PKG" > "$WORK/deliver1.json" \
  || { cat "$WORK/deliver1.json" >&2; fail "first delivery failed"; }
jq -e '
  .ok == true and .data.status == "published" and .data.published == true and
  .data.command_ok == true and .data.checks_passed == true and .data.allowed_to_publish == true and
  .data.checks.fail == 0 and .data.checks.skipped == 0 and .data.checks.blocking == 0
' "$WORK/deliver1.json" >/dev/null || fail "delivery result fields not separate/true"
jq -e '
  .result == {allowed_to_publish:true, checks_passed:true, command_ok:true, published:true} and
  .profile.name == "default" and .unmeasured.wall_thickness.status == "not_measured" and
  .freeze.source.kind == "live" and .freeze.source.session == "live" and
  .freeze.source.tip == "rev-000001" and .freeze.source.sequence == 1 and
  .freeze.source.expected_sequence == 1 and .freeze.source.expected_sequence_matched == true and
  .freeze.source.tip_consistency.status == "matches_tip" and
  .freeze.source.tip_consistency.matches_tip == true and
  .freeze.source.tip_consistency.proof == "inspection_and_snapshot_diff" and
  .freeze.source.tip_consistency.snapshot_diff == {added:0, changed:0, removed:0} and
  .freeze.units.system == "METRIC" and ((.freeze.units.scale_length - 0.01) | fabs) < 1e-6 and
  .freeze.frame.current == 1 and (.runtime_version | contains("0.7.5")) and
  .freeze.runtime_identity.baku_version == "0.7.5" and
  .freeze.runtime_identity.baku_commit == "9664773" and
  .freeze.runtime_identity.baku_version_output == "ba 0.7.5 (9664773 2026-12-18)" and
  .freeze.runtime_identity.blender_version == "5.3.0" and
  .binding.freeze.runtime_identity == .freeze.runtime_identity
' "$PKG/manifest.json" >/dev/null || fail "freeze manifest source fields wrong"
jq -e '
  .binding.outputs.glb.raw_texture_count == 1 and
  .binding.outputs.glb.raw_max_texture_px == 8
' "$PKG/manifest.json" >/dev/null || fail "binding raw GLB texture evidence wrong"
jq -e --arg sha "$TEX_SHA" '
  (.binding.policy_version == "bk.delivery.policy/1") and
  (.checks.binding == .binding) and
  (.checks.records | length) == 20 and
  (.checks.records | all(.[]; (.rule | type) == "string" and (.stage | type) == "string")) and
  (.binding as $b | all(.checks.records[];
    (.stage|type)=="string" and (.rule|type)=="string" and has("part") and
    has("location") and (.measured != null) and ((.unit|type)=="string") and
    (.threshold != null) and (.evidence|type)=="object" and
    (.evidence.binding == $b) and (.status=="pass") and (.severity=="required")))
' "$PKG/manifest.json" >/dev/null || fail "check records missing fields, binding or not passing"
jq -e --arg sha "$TEX_SHA" --arg resolved "$WORK/src/tex.png" --argjson tex_bytes "$TEX_BYTES" '
  (.freeze.dependencies.images | length) == 1 and
  (.freeze.dependencies.images[0] |
    .storage == "file" and .source == "FILE" and .colorspace == "sRGB" and
    .size == [8,8] and .dirty == false and .packed == false and
    .original.raw == "//tex.png" and .original.resolved == $resolved and
    .blend_path == ("//" + .package_path) and .sha256 == $sha and
    .usages[0].part == "shell" and .usages[0].material == "ShellPaint" and
    .usages[0].slot == 0 and .usages[0].channel == "Base Color") and
  (.freeze.dependencies.files | length) == 1 and
  .freeze.dependencies.files[0].sha256 == $sha and
  .freeze.dependencies.files[0].bytes == $tex_bytes
' "$PKG/manifest.json" >/dev/null || fail "dependency freeze manifest wrong"
jq -e '
  .outputs.glb.raw.bounds_zup_meters.min == [-0.009999999776482582,-0.009999999776482582,0] and
  (.outputs.glb.raw.bounds_zup_meters.max | map(. * 1000 | round) == [30,50,80]) and
  .outputs.glb.raw.triangles == 12 and
  .outputs.glb.raw.external_uris == [] and
  .outputs.glb.raw.node_ids == ["asset-root","shell"] and
  .outputs.glb.raw.materials[0].name == "ShellPaint" and
  .outputs.glb.raw.images[0].stored == "embedded" and
  .outputs.glb.raw.images[0].width == 8 and .outputs.glb.raw.images[0].height == 8 and
  .outputs.glb.readback.import.parts[0].id == "asset-root" and
  .outputs.glb.readback.import.parts[1].id == "shell" and
  .outputs.glb.readback.import.parts[1].parent == "asset-root" and
  .outputs.glb.readback.geometry.triangles == 12 and
  .outputs.glb.readback.inventory.images[0].packed == true and
  .outputs.glb.readback.inventory.materials[0].image_links[0].channel == "Base Color"
' "$PKG/manifest.json" >/dev/null || fail "GLB measurements wrong"
jq -e '
  .outputs.glb.raw.images[0].sha256 == .freeze.dependencies.images[0].sha256 and
  .outputs.stl.raw.bounds_mm.min == [-10,-10,0] and
  .outputs.stl.raw.bounds_mm.max == [30,50,80] and
  .outputs.stl.raw.dimensions_mm == [40,60,80] and
  .outputs.stl.raw.triangles == 12 and .outputs.stl.raw.shells == 1 and
  .outputs.stl.raw.open_edges == 0 and .outputs.stl.raw.non_manifold_edges == 0 and
  .outputs.stl.raw.degenerate_triangles == 0 and .outputs.stl.raw.orientation_consistent == true and
  (.outputs.stl.raw.signed_volume_mm3 - 192000 | fabs) < 1e-3 and
  .outputs.stl.readback.import.global_scale == 0.001 and
  .outputs.stl.readback.geometry.triangles == 12
' "$PKG/manifest.json" >/dev/null || fail "STL measurements wrong"
jq -e '
  .preservation.glb.materials == "preserved" and .preservation.glb.hierarchy == "preserved" and
  .preservation.glb.ids == "preserved" and .preservation.glb.textures == "preserved" and
  .preservation.glb.skeleton == "not_present" and .preservation.glb.actions == "not_present" and
  .preservation.stl.materials == "lost" and .preservation.stl.hierarchy == "lost" and
  .preservation.stl.ids == "lost" and .preservation.stl.textures == "lost" and
  .preservation.stl.skeleton == "not_present" and .preservation.stl.actions == "not_present" and
  ([.losses[] | select(.format=="stl") | .kind] | sort) == ["hierarchy","ids","materials","textures"]
' "$PKG/manifest.json" >/dev/null || fail "preservation/loss report wrong"
jq -e --arg p "$PKG/print/asset.stl" '.outputs.stl.readback.import.path == $p' "$PKG/manifest.json" >/dev/null \
  || fail "manifest readback path was not normalized to final output"

# Independent raw parsing of the actual delivered files.
python3 - "$PKG/web/asset.glb" "$PKG/print/asset.stl" "$TEX_SHA" "$TEX_BYTES" <<'PY'
import hashlib, json, struct, sys
glb_path, stl_path, tex_sha, tex_bytes = sys.argv[1:]
blob = open(glb_path, "rb").read()
magic, version, total = struct.unpack_from("<III", blob, 0)
assert magic == 0x46546c67 and version == 2 and total == len(blob)
jlen, jtype = struct.unpack_from("<II", blob, 12)
assert jtype == 0x4e4f534a
doc = json.loads(blob[20:20 + jlen])
off = 20 + jlen
blen, btype = struct.unpack_from("<II", blob, off)
assert btype == 0x004e4942 and off + 8 + blen == len(blob)
bin_start = off + 8
assert all("uri" not in b for b in doc.get("buffers", []))
assert all("uri" not in i for i in doc.get("images", []))
img = doc["images"][0]
bv = doc["bufferViews"][img["bufferView"]]
data = blob[bin_start + bv.get("byteOffset", 0): bin_start + bv.get("byteOffset", 0) + bv["byteLength"]]
assert hashlib.sha256(data).hexdigest() == tex_sha
assert len(data) == int(tex_bytes)
extras = {n["name"]: n.get("extras", {}) for n in doc["nodes"]}
assert extras["Shell"] == {"bk_id": "shell", "bk_label": "Shell"}
assert extras["AssetRoot"] == {"bk_id": "asset-root", "bk_label": "Asset Root"}
mat = doc["materials"][0]
assert mat["name"] == "ShellPaint"
assert "baseColorTexture" in mat["pbrMetallicRoughness"]
stl = open(stl_path, "rb").read()
count = struct.unpack_from("<I", stl, 80)[0]
assert count == 12 and len(stl) == 84 + 50 * 12
lo = [1e9] * 3
hi = [-1e9] * 3
for i in range(count):
    vals = struct.unpack_from("<12f", stl, 84 + i * 50)
    for v in range(3):
        p = vals[3 + 3 * v: 6 + 3 * v]
        for a in range(3):
            lo[a] = min(lo[a], p[a])
            hi[a] = max(hi[a], p[a])
assert all(abs(a - b) < 1e-4 for a, b in zip(lo, [-10, -10, 0])), lo
assert all(abs(a - b) < 1e-4 for a, b in zip(hi, [30, 50, 80])), hi
print("independent GLB/STL raw parse ok")
PY

# Freeze package dependency bytes and frozen source relocation.
DEP=$(find "$PKG/freeze/dependencies" -type f | head -1)
[[ -f "$DEP" ]] || fail "frozen dependency file missing"
[[ "$(sha_of "$DEP")" == "$TEX_SHA" ]] || fail "frozen dependency bytes differ"
[[ "$(sha_of "$WORK/src/base.blend")" == "$BASE_SHA" ]] || fail "source blend changed"
LIVE_INSPECT_AFTER=$(bk_session live inspect | jq -S '.data | {bounds,triangles,parts:[.parts[]|{name,id,parent,bounds}],scale}')
LIVE_HISTORY_AFTER=$(bk_session live history | jq -S '.data | {branch,head,sequence,ancestry}')
[[ "$LIVE_INSPECT_BEFORE" == "$LIVE_INSPECT_AFTER" ]] || fail "delivery mutated live scene"
[[ "$LIVE_HISTORY_BEFORE" == "$LIVE_HISTORY_AFTER" ]] || fail "delivery mutated history"
GOOD_HASH=$(tree_hash "$PKG")

# ---------------------------------------------------------------------------
# 3. Existing outputs, protected paths and external reports are refused.
# ---------------------------------------------------------------------------
log "3. Existing outputs, protected paths and external reports are refused"
set +e
"$BK" --session live --json deliver "$PKG" > "$WORK/deliver-existing.json"
EXIST_CODE=$?
set -e
[[ $EXIST_CODE -eq 5 ]] || fail "existing output exit code $EXIST_CODE"
jq -e '.ok == false and .error.code == "OUTPUT_EXISTS"' "$WORK/deliver-existing.json" >/dev/null \
  || fail "existing output not refused"
[[ "$(tree_hash "$PKG")" == "$GOOD_HASH" ]] || fail "existing output changed"

for target in "$WORK/guard" "$WORK/src" "$WORK"; do
  set +e
  "$BK" --session live --json deliver "$target" > "$WORK/deliver-protected.json"
  PROTECT_CODE=$?
  set -e
  [[ $PROTECT_CODE -eq 5 ]] || fail "protected target $target exit code $PROTECT_CODE"
  jq -e '.error.code == "OUTPUT_EXISTS"' "$WORK/deliver-protected.json" >/dev/null \
    || fail "existing protected target $target not refused"
done

mkdir -p "$WORK/out/existing-empty"
set +e
"$BK" --session live --json deliver "$WORK/out/existing-empty" > "$WORK/deliver-empty.json"
EMPTY_CODE=$?
set -e
[[ $EMPTY_CODE -eq 5 ]] || fail "existing empty directory exit code $EMPTY_CODE"
jq -e '.error.code == "OUTPUT_EXISTS"' "$WORK/deliver-empty.json" >/dev/null \
  || fail "existing empty directory not refused"
[[ -z "$(ls -A "$WORK/out/existing-empty")" ]] || fail "existing empty directory was modified"

SYMLINK_VICTIM="$WORK/out/symlink-victim"
mkdir -p "$SYMLINK_VICTIM"
printf 'keep\n' > "$SYMLINK_VICTIM/keep.txt"
SYMLINK_HASH=$(tree_hash "$SYMLINK_VICTIM")
SYMLINK_OUTPUT="$WORK/out/symlink-target"
ln -s "$SYMLINK_VICTIM" "$SYMLINK_OUTPUT"
set +e
"$BK" --session live --json deliver "$SYMLINK_OUTPUT" > "$WORK/deliver-symlink.json"
SYMLINK_CODE=$?
set -e
[[ $SYMLINK_CODE -eq 5 ]] || fail "final output symlink exit code $SYMLINK_CODE"
jq -e --arg output "$SYMLINK_OUTPUT" '
  .ok == false and
  .error.code == "OUTPUT_EXISTS" and
  .error.details.symlink == true and
  .error.details.output == $output
' "$WORK/deliver-symlink.json" >/dev/null \
  || fail "final output symlink not rejected before path resolution"
[[ -L "$SYMLINK_OUTPUT" && "$(readlink "$SYMLINK_OUTPUT")" == "$SYMLINK_VICTIM" ]] \
  || fail "final output symlink changed"
[[ "$(tree_hash "$SYMLINK_VICTIM")" == "$SYMLINK_HASH" ]] || fail "final output symlink victim changed"

for target in "$WORK/src/delivery-out" "$BK_HOME/delivery-out"; do
  set +e
  "$BK" --session live --json deliver "$target" > "$WORK/deliver-overlap.json"
  OVERLAP_CODE=$?
  set -e
  [[ $OVERLAP_CODE -eq 5 ]] || fail "overlap target $target exit code $OVERLAP_CODE"
  jq -e '.error.code == "OUTPUT_OVERLAP"' "$WORK/deliver-overlap.json" >/dev/null \
    || fail "overlap target $target not refused"
  [[ ! -e "$target" ]] || fail "overlap target $target was created"
done
[[ "$(tree_hash "$WORK/guard")" == "$GUARD_HASH" ]] || fail "guard fixture changed"
[[ "$(cd "$WORK/guard" && find . -mindepth 1 -print | sort)" == "$GUARD_LIST" ]] || fail "guard entries changed"
[[ "$(sha_of "$WORK/src/base.blend")" == "$BASE_SHA" ]] || fail "source blend changed"
[[ "$(sha_of "$WORK/src/tex.png")" == "$TEX_SHA" ]] || fail "source texture changed"
[[ "$(sha_of "$WORK/src/hand.js")" == "$HAND_SHA" ]] || fail "handwritten script changed"

cat > "$WORK/check-pass.json" <<'JSON'
{"schema":"bk.checks/1","required_rules":["validation.wall_thickness"],"checks":[{"stage":"validation","rule":"validation.wall_thickness","part":"not-in-this-scene","evidence":{"source":"other.blend"},"status":"pass","severity":"required"}]}
JSON
set +e
"$BK" --session live --json deliver "$WORK/out/report-target" --check-report "$WORK/check-pass.json" \
  > "$WORK/deliver-report.json"
REPORT_CODE=$?
set -e
[[ $REPORT_CODE -eq 2 ]] || fail "external check report flag was accepted (exit $REPORT_CODE)"
jq -e '.ok == false and .error.code == "USAGE_ERROR"' "$WORK/deliver-report.json" >/dev/null \
  || fail "external check report did not fail as usage error"
[[ ! -e "$WORK/out/report-target" ]] || fail "rejected check report created output"
[[ "$(tree_hash "$PKG")" == "$GOOD_HASH" ]] || fail "rejected check report changed existing output"

# ---------------------------------------------------------------------------
# 4. Second-format single-shell failure preserves the old output.
# ---------------------------------------------------------------------------
log "4. Two-shell scene passes web checks but print single-shell blocks publish"
bk_session two session reset --width 64 --height 64 >/dev/null
bk_session two script - >/dev/null <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.01;
function cube(name, id, x) {
  const me = D.meshes.new(name + "Mesh");
  me.from_pydata([[-2,-2,-2],[2,-2,-2],[2,2,-2],[-2,2,-2],[-2,-2,2],[2,-2,2],[2,2,2],[-2,2,2]],[],[[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]);
  me.update();
  const ob = D.objects.new(name, me);
  C.scene.collection.objects.link(ob);
  ob.location = [x, 0, 0];
  ob["bk_id"] = id;
  return ob;
}
cube("A", "a", -3);
cube("B", "b", 3);
C.view_layer.update();
return true;
JS
TWO_TARGET="$WORK/out/two-shell"
set +e
"$BK" --session two --json deliver "$TWO_TARGET" > "$WORK/deliver-two.json"
TWO_CODE=$?
set -e
[[ $TWO_CODE -eq 5 ]] || fail "two-shell delivery exit code $TWO_CODE"
jq -e '.error.code == "CHECKS_BLOCKED" and (.data.blocking | map(.rule)) == ["print.single_shell"]' \
  "$WORK/deliver-two.json" >/dev/null || fail "two-shell did not block on print.single_shell"
[[ ! -e "$TWO_TARGET" ]] || fail "blocked delivery created target directory"
[[ "$(tree_hash "$PKG")" == "$GOOD_HASH" ]] || fail "two-shell failure changed old output"
DIAG_TWO=$(jq -r '.data.diagnostics' "$WORK/deliver-two.json")
jq -e '
  (.result.published == false) and
  (.checks.binding == .binding) and
  any(.checks.records[]; .rule == "print.single_shell" and .status == "fail" and .measured == 2 and .evidence.binding == $b)
' --argjson b "$(jq -c '.binding' "$DIAG_TWO/manifest.json")" "$DIAG_TWO/manifest.json" >/dev/null || fail "two-shell diagnostics wrong"
jq -e '
  ([.checks.records[] | select(.rule | startswith("web.")) | .status] | length > 0 and all(. == "pass"))
' "$DIAG_TWO/manifest.json" >/dev/null || fail "web checks did not pass before print failure"
jq -e '(.binding) as $b | any(.checks.records[]; .rule == "delivery.binding" and .status == "pass" and .evidence.binding == $b)' \
  "$DIAG_TWO/manifest.json" >/dev/null || fail "missing bound delivery.binding record"

# ---------------------------------------------------------------------------
# 5. Pending requests and stale expected sequence block freeze.
# ---------------------------------------------------------------------------
log "5. Pending request and stale sequence block live freeze"
mkdir -p "$BK_HOME/scenes/live/intents"
jq -n --arg session live --arg branch main --arg head rev-000001 '
  {schema:"bk.history.intent/1", session:$session, request_id:"req-pending-freeze",
   expected:{branch:$branch, head:$head, sequence:1}, operation:{kind:"test"},
   gaps:[], started_at_unix_ms:1}
' > "$BK_HOME/scenes/live/intents/req-pending-freeze.json"
PEND_TARGET="$WORK/out/pending-target"
set +e
"$BK" --session live --json deliver "$PEND_TARGET" > "$WORK/deliver-pending.json"
PEND_CODE=$?
set -e
[[ $PEND_CODE -eq 5 ]] || fail "pending exit code $PEND_CODE"
jq -e '.error.code == "REQUEST_PENDING" and .data.published == false' "$WORK/deliver-pending.json" >/dev/null \
  || fail "pending request not reported"
[[ ! -e "$PEND_TARGET" ]] || fail "pending failure created target directory"
[[ "$(tree_hash "$PKG")" == "$GOOD_HASH" ]] || fail "pending failure changed old output"
rm "$BK_HOME/scenes/live/intents/req-pending-freeze.json"
SEQ_TARGET="$WORK/out/seq-target"
set +e
"$BK" --session live --expect-sequence 0 --json deliver "$SEQ_TARGET" > "$WORK/deliver-seq.json"
SEQ_CODE=$?
set -e
[[ $SEQ_CODE -eq 5 ]] || fail "stale sequence exit code $SEQ_CODE"
jq -e '.error.code == "STALE_HEAD" and .error.details.expected_sequence == 0 and .error.details.sequence == 1' \
  "$WORK/deliver-seq.json" >/dev/null || fail "stale sequence not reported"
[[ ! -e "$SEQ_TARGET" ]] || fail "stale sequence failure created target directory"
[[ "$(tree_hash "$PKG")" == "$GOOD_HASH" ]] || fail "stale sequence failure changed old output"

# ---------------------------------------------------------------------------
# 6. Explicit revision relative path cannot guess original base.
# ---------------------------------------------------------------------------
log "6. Explicit revision with relative external path fails without guessing"
REL_TARGET="$WORK/out/rel-target"
set +e
"$BK" --session live --json deliver "$REL_TARGET" --revision rev-000001 > "$WORK/deliver-rel.json"
REL_CODE=$?
set -e
[[ $REL_CODE -eq 5 ]] || fail "unresolved base exit code $REL_CODE"
jq -e '.error.code == "DEPENDENCY_BASE_UNAVAILABLE" and .error.details.raw == "//tex.png"' \
  "$WORK/deliver-rel.json" >/dev/null || fail "relative revision dependency did not fail explicitly"
[[ ! -e "$REL_TARGET" ]] || fail "unresolved base failure created target directory"
[[ "$(tree_hash "$PKG")" == "$GOOD_HASH" ]] || fail "unresolved base failure changed old output"

# ---------------------------------------------------------------------------
# 7. Packed snapshot: explicit branch and revision ignore drifted live scene.
# ---------------------------------------------------------------------------
log "7. Explicit branch/revision use committed packed snapshot while live drifts"
"$MAGICK" -size 8x8 xc:'#ffcc30' "$WORK/src/packed.png"
bk_session packed session reset --width 64 --height 64 >/dev/null
bk_session packed script - --params "{\"img\":\"$WORK/src/packed.png\"}" >/dev/null <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.01;
const me = D.meshes.new("PackedMesh");
me.from_pydata([[-2,-3,-4],[2,-3,-4],[2,3,-4],[-2,3,-4],[-2,-3,4],[2,-3,4],[2,3,4],[-2,3,4]],[],[[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]);
me.update();
const ob = D.objects.new("PackedShell", me);
C.scene.collection.objects.link(ob);
ob["bk_id"] = "packed-shell";
ob["bk_label"] = "Packed Shell";
const mat = D.materials.new("PackedPaint");
mat.use_nodes = true;
const nt = mat.node_tree;
const bsdf = nt.nodes.get("Principled BSDF");
const tex = nt.nodes.new("ShaderNodeTexImage");
const img = bpy.data.images.load(params.img);
img.colorspace_settings.name = "sRGB";
tex.image = img;
nt.links.new(tex.outputs.get("Color"), bsdf.inputs.get("Base Color"));
me.materials.append(mat);
me.uv_layers.new({name:"UVMap"});
img.pack();
return {packed: !!img.packed_file};
JS
bk_session packed sync >/dev/null
bk_session packed branch alt >/dev/null
bk_session packed script - >/dev/null <<'JS'
const ob = D.objects.get("PackedShell");
ob.location = [2, 0, 0];
C.view_layer.update();
return true;
JS
LIVE_DRIFT=$(bk_session packed inspect | jq -c '.data.bounds')
PACKED_BRANCH="$WORK/out/packed-branch"
"$BK" --session packed --expect-sequence 2 --json deliver "$PACKED_BRANCH" --branch alt > "$WORK/deliver-branch.json" \
  || { cat "$WORK/deliver-branch.json" >&2; fail "explicit branch delivery failed"; }
jq -e '
  .ok == true and .data.published == true and .data.freeze.source.kind == "branch" and
  .data.freeze.source.explicit_selection == true and .data.freeze.source.tip == "rev-000001" and
  .data.freeze.source.workspace_sequence == 2 and .data.freeze.source.expected_sequence_matched == true
' "$WORK/deliver-branch.json" >/dev/null || fail "branch result wrong"
jq -e '
  .freeze.source.tip_consistency.status == "selected_snapshot" and
  .freeze.dependencies.images[0].storage == "packed" and
  .freeze.dependencies.images[0].packed_bytes > 0 and
  (.freeze.dependencies.files | length) == 0 and
  .outputs.glb.raw.bounds_zup_meters.min == [-0.019999999552965164,-0.029999999329447746,-0.03999999910593033] and
  .outputs.stl.raw.bounds_mm.min == [-20,-30,-40] and
  .outputs.stl.raw.bounds_mm.max == [20,30,40] and
  .outputs.glb.readback.inventory.images[0].packed == true
' "$PACKED_BRANCH/manifest.json" >/dev/null || fail "branch snapshot geometry/dependency wrong"
[[ "$(bk_session packed inspect | jq -c '.data.bounds')" == "$LIVE_DRIFT" ]] || fail "branch delivery mutated live drift"
PACKED_REV="$WORK/out/packed-rev"
"$BK" --session packed --expect-sequence 2 --json deliver "$PACKED_REV" --revision rev-000001 > "$WORK/deliver-revpack.json" \
  || { cat "$WORK/deliver-revpack.json" >&2; fail "explicit revision delivery failed"; }
jq -e '.freeze.source.kind == "revision" and .freeze.source.tip == "rev-000001" and
  .outputs.stl.raw.bounds_mm.max == [20,30,40]' "$PACKED_REV/manifest.json" >/dev/null \
  || fail "revision snapshot geometry/source wrong"

# ---------------------------------------------------------------------------
# 8. Missing and dirty external dependencies fail explicitly.
# ---------------------------------------------------------------------------
log "8. Missing and dirty external dependencies fail explicitly"
"$MAGICK" -size 6x6 xc:'#3080ff' "$WORK/src/missing.png"
bk_session missing session reset --width 64 --height 64 >/dev/null
bk_session missing script - --params "{\"img\":\"$WORK/src/missing.png\"}" >/dev/null <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.01;
const me = D.meshes.new("M");
me.from_pydata([[-2,-3,-4],[2,-3,-4],[2,3,-4],[-2,3,-4],[-2,-3,4],[2,-3,4],[2,3,4],[-2,3,4]],[],[[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]);
me.update();
const ob = D.objects.new("MissingShell", me);
C.scene.collection.objects.link(ob);
ob["bk_id"] = "missing-shell";
const mat = D.materials.new("MissingMat");
mat.use_nodes = true;
const nt = mat.node_tree;
const bsdf = nt.nodes.get("Principled BSDF");
const tex = nt.nodes.new("ShaderNodeTexImage");
tex.image = bpy.data.images.load(params.img);
nt.links.new(tex.outputs.get("Color"), bsdf.inputs.get("Base Color"));
me.materials.append(mat);
return true;
JS
rm "$WORK/src/missing.png"
MISS_TARGET="$WORK/out/missing-target"
set +e
"$BK" --session missing --json deliver "$MISS_TARGET" > "$WORK/deliver-missing.json"
MISS_CODE=$?
set -e
[[ $MISS_CODE -eq 5 ]] || fail "missing dependency exit code $MISS_CODE"
jq -e '.error.code == "DEPENDENCY_MISSING" and (.error.message | contains("missing.png"))' \
  "$WORK/deliver-missing.json" >/dev/null || fail "missing dependency not explicit"
[[ ! -e "$MISS_TARGET" ]] || fail "missing dependency failure created target"
[[ "$(tree_hash "$PKG")" == "$GOOD_HASH" ]] || fail "missing dependency changed old output"

"$MAGICK" -size 6x6 xc:'#30ff80' "$WORK/src/dirty.png"
DIRTY_SHA=$(sha_of "$WORK/src/dirty.png")
bk_session dirty session reset --width 64 --height 64 >/dev/null
bk_session dirty script - --params "{\"img\":\"$WORK/src/dirty.png\"}" >/dev/null <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.01;
const me = D.meshes.new("M");
me.from_pydata([[-2,-3,-4],[2,-3,-4],[2,3,-4],[-2,3,-4],[-2,-3,4],[2,-3,4],[2,3,4],[-2,3,4]],[],[[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]);
me.update();
const ob = D.objects.new("DirtyShell", me);
C.scene.collection.objects.link(ob);
ob["bk_id"] = "dirty-shell";
const mat = D.materials.new("DirtyMat");
mat.use_nodes = true;
const nt = mat.node_tree;
const bsdf = nt.nodes.get("Principled BSDF");
const tex = nt.nodes.new("ShaderNodeTexImage");
const img = bpy.data.images.load(params.img);
tex.image = img;
nt.links.new(tex.outputs.get("Color"), bsdf.inputs.get("Base Color"));
me.materials.append(mat);
img.pixels[0] = 0.25;
return true;
JS
DIRTY_TARGET="$WORK/out/dirty-target"
set +e
"$BK" --session dirty --json deliver "$DIRTY_TARGET" > "$WORK/deliver-dirty.json"
DIRTY_CODE=$?
set -e
[[ $DIRTY_CODE -eq 5 ]] || fail "dirty dependency exit code $DIRTY_CODE"
jq -e '.error.code == "DEPENDENCY_DIRTY" and (.error.message | contains("dirty.png"))' \
  "$WORK/deliver-dirty.json" >/dev/null || fail "dirty dependency not explicit"
[[ ! -e "$DIRTY_TARGET" ]] || fail "dirty dependency failure created target"
[[ "$(tree_hash "$PKG")" == "$GOOD_HASH" ]] || fail "dirty dependency changed old output"
[[ "$(sha_of "$WORK/src/dirty.png")" == "$DIRTY_SHA" ]] || fail "dirty source texture changed"

# ---------------------------------------------------------------------------
# 9. Concurrent same-target deliveries and pre-publish recheck.
# ---------------------------------------------------------------------------
log "9. Concurrent same-target delivery and pre-publish recheck"
CONC_TARGET="$WORK/out/concurrent"
(
  set +e
  "$BK" --session live --json deliver "$CONC_TARGET" > "$WORK/conc-live.json"
  echo $? > "$WORK/conc-live.code"
) &
CONC_PID1=$!
(
  set +e
  "$BK" --session packed --json deliver "$CONC_TARGET" > "$WORK/conc-packed.json"
  echo $? > "$WORK/conc-packed.code"
) &
CONC_PID2=$!
wait "$CONC_PID1" || true
wait "$CONC_PID2" || true
CONC_CODE1=$(cat "$WORK/conc-live.code")
CONC_CODE2=$(cat "$WORK/conc-packed.code")
if [[ "$CONC_CODE1" == "0" && "$CONC_CODE2" != "0" ]] || \
   [[ "$CONC_CODE1" != "0" && "$CONC_CODE2" == "0" ]]; then
  :
else
  fail "concurrent same-target deliveries did not produce one winner ($CONC_CODE1, $CONC_CODE2)"
fi
if [[ "$CONC_CODE1" == "0" ]]; then
  CONC_WIN="$WORK/conc-live.json"
  CONC_LOSE="$WORK/conc-packed.json"
else
  CONC_WIN="$WORK/conc-packed.json"
  CONC_LOSE="$WORK/conc-live.json"
fi
jq -e '.ok == true and .data.published == true and .data.checks_passed == true' "$CONC_WIN" >/dev/null \
  || fail "concurrent winner result wrong"
jq -e '.ok == false and (.error.code == "OUTPUT_EXISTS" or .error.code == "OUTPUT_BUSY")' "$CONC_LOSE" >/dev/null \
  || fail "concurrent loser error wrong"
jq -e '.result.published == true and .checks.gate.passed == true' "$CONC_TARGET/manifest.json" >/dev/null \
  || fail "concurrent published package invalid"
CONC_HASH=$(tree_hash "$CONC_TARGET")
sleep 0.2
[[ "$(tree_hash "$CONC_TARGET")" == "$CONC_HASH" ]] || fail "concurrent target changed after publish"

RECHECK_TARGET="$WORK/out/recheck-target"
"$BK" --session live --json deliver "$RECHECK_TARGET" > "$WORK/recheck.json" &
RECHECK_PID=$!
STAGING_SEEN=0
for _ in $(seq 1 100); do
  shopt -s nullglob
  stages=("$WORK/out"/.bk-delivery-stage-*)
  shopt -u nullglob
  if [[ ${#stages[@]} -ge 1 ]]; then
    STAGING_SEEN=1
    break
  fi
  sleep 0.1
done
[[ $STAGING_SEEN -eq 1 ]] || fail "delivery staging directory was not observed"
mkdir "$RECHECK_TARGET"
printf 'keep me\n' > "$RECHECK_TARGET/sentinel.txt"
RECHECK_HASH=$(tree_hash "$RECHECK_TARGET")
set +e
wait "$RECHECK_PID"
RECHECK_CODE=$?
set -e
[[ $RECHECK_CODE -eq 5 ]] || fail "pre-publish recheck exit code $RECHECK_CODE"
jq -e '.ok == false and .error.code == "OUTPUT_EXISTS" and .data.command_ok == false and
  .data.checks_passed == true and .data.allowed_to_publish == false and .data.published == false' \
  "$WORK/recheck.json" >/dev/null \
  || fail "pre-publish recheck did not refuse concurrently created target with separate flags"
[[ "$(tree_hash "$RECHECK_TARGET")" == "$RECHECK_HASH" ]] || fail "pre-publish recheck modified existing target"
RECHECK_DIAG=$(jq -r '.data.diagnostics' "$WORK/recheck.json")
jq -e '.result == {allowed_to_publish:false, checks_passed:true, command_ok:false, published:false}' \
  "$RECHECK_DIAG/manifest.json" >/dev/null || fail "pre-publish diagnostics result flags wrong"
[[ "$(cat "$RECHECK_TARGET/sentinel.txt")" == "keep me" ]] || fail "pre-publish target sentinel changed"
[[ "$(find "$RECHECK_TARGET" -mindepth 1 -maxdepth 1 | wc -l)" -eq 1 ]] || fail "pre-publish target received package files"
[[ "$(tree_hash "$PKG")" == "$GOOD_HASH" ]] || fail "pre-publish recheck changed first package"

# ---------------------------------------------------------------------------
# 10. Fresh-session readback with original source resources unavailable.
# ---------------------------------------------------------------------------
log "10. Read back published GLB/STL/frozen source with original texture unavailable"
mv "$WORK/src/tex.png" "$WORK/src/tex.png.hidden"
BK_HOME="$WORK/rhome" "$BK" --session rg --json session reset --width 64 --height 64 >/dev/null
BK_HOME="$WORK/rhome" "$BK" --session rg --json script "$GLB" \
  --params "{\"action\":\"import\",\"path\":\"$PKG/web/asset.glb\"}" > "$WORK/rb-glb-import.json"
jq -e '.ok == true and .data.result.parts[1].id == "shell" and .data.result.parts[1].parent == "asset-root"' \
  "$WORK/rb-glb-import.json" >/dev/null || fail "source-unavailable GLB import failed"
BK_HOME="$WORK/rhome" "$BK" --session rg --json script "$INSPECT" > "$WORK/rb-glb-inspect.json"
python3 - "$WORK/rb-glb-inspect.json" <<'PY'
import json, sys
r = json.load(open(sys.argv[1]))["data"]["result"]
assert r["triangles"] == 12, r
b = r["bounds"]
for got, want in zip(b["min"], [-0.01, -0.01, 0.0]):
    assert abs(got - want) < 1e-5, (b, want)
for got, want in zip(b["max"], [0.03, 0.05, 0.08]):
    assert abs(got - want) < 1e-5, (b, want)
PY
BK_HOME="$WORK/rhome" "$BK" --session rg --json script "$DELIVERY" --params '{"action":"inspect"}' > "$WORK/rb-glb-inv.json"
jq -e '.data.result.images[0].packed == true and .data.result.images[0].size == [8,8] and
  .data.result.materials[0].image_links[0].channel == "Base Color"' "$WORK/rb-glb-inv.json" >/dev/null \
  || fail "source-unavailable GLB material/image readback wrong"
BK_HOME="$WORK/rhome" "$BK" --session rs --json session reset --width 64 --height 64 >/dev/null
BK_HOME="$WORK/rhome" "$BK" --session rs --json script "$DELIVERY" \
  --params "{\"action\":\"import_stl\",\"path\":\"$PKG/print/asset.stl\"}" > "$WORK/rb-stl-import.json"
BK_HOME="$WORK/rhome" "$BK" --session rs --json script "$INSPECT" > "$WORK/rb-stl-inspect.json"
python3 - "$WORK/rb-stl-inspect.json" <<'PY'
import json, sys
r = json.load(open(sys.argv[1]))["data"]["result"]
assert r["triangles"] == 12, r
b = r["bounds"]
for got, want in zip(b["min"], [-0.01, -0.01, 0.0]):
    assert abs(got - want) < 1e-5, (b, want)
for got, want in zip(b["max"], [0.03, 0.05, 0.08]):
    assert abs(got - want) < 1e-5, (b, want)
PY
BK_HOME="$WORK/rhome" "$BK" --session rf --json session open "$PKG/freeze/source.blend" >/dev/null
BK_HOME="$WORK/rhome" "$BK" --session rf --json script - > "$WORK/rb-freeze.json" <<'JS'
const img = D.images[0];
const before = img.filepath;
img.reload();
return {image_path: before, size: Array.from(img.size), packed: !!img.packed_file, dirty: img.is_dirty};
JS
jq -e '.ok == true and (.data.result.image_path | startswith("//dependencies/")) and
  .data.result.size == [8,8] and .data.result.packed == false and .data.result.dirty == false' \
  "$WORK/rb-freeze.json" >/dev/null || fail "frozen source is not self-contained"
mv "$WORK/src/tex.png.hidden" "$WORK/src/tex.png"

# All original fixture files must remain byte-identical and the guard tree intact.
[[ "$(tree_hash "$WORK/guard")" == "$GUARD_HASH" ]] || fail "guard fixture changed during test"
[[ "$(cd "$WORK/guard" && find . -mindepth 1 -print | sort)" == "$GUARD_LIST" ]] || fail "guard fixture entries changed"
[[ "$(sha_of "$WORK/src/base.blend")" == "$BASE_SHA" ]] || fail "original base.blend changed"
[[ "$(sha_of "$WORK/src/tex.png")" == "$TEX_SHA" ]] || fail "original tex.png changed"
[[ "$(sha_of "$WORK/src/hand.js")" == "$HAND_SHA" ]] || fail "original hand.js changed"
[[ "$(tree_hash "$PKG")" == "$GOOD_HASH" ]] || fail "first published package changed"
assert_manifest_files "$PKG"

# ---------------------------------------------------------------------------
# 11. Explicit Phase 3 profiles produce only their applicable artifacts.
# ---------------------------------------------------------------------------
log "11. Explicit profiles separate GLB/STL/freeze outputs and block missing evidence"
MOBILE_PKG="$WORK/out/mobile-profile"
"$BK" --session live --json deliver "$MOBILE_PKG" --profile mobile > "$WORK/deliver-mobile.json" \
  || fail "mobile profile failed on single-shell fixture"
jq -e '
  .ok == true and .data.published == true and .data.profile.name == "mobile" and
  .data.profile.outputs == ["glb"] and
  .data.profile.config.max_triangles == 50000 and
  .data.profile.config.max_texture_px == 2048 and
  .data.profile.config.max_glb_bytes == 10485760 and
  .data.checks.total == 16 and .data.checks.fail == 0 and .data.checks.skipped == 0 and
  .data.checks.blocking == 0 and .data.unmeasured.wall_thickness.status == "not_applicable"
' "$WORK/deliver-mobile.json" >/dev/null || fail "mobile profile result wrong"
jq -e '
  (.binding) as $b |
  .profile.name == "mobile" and .profile.outputs == ["glb"] and
  (.outputs | has("glb") and (has("stl") | not)) and
  (.binding.outputs | has("glb") and (has("stl") | not)) and
  (.reports | has("raw_glb") and (has("raw_stl") | not)) and
  all(.checks.records[]; (.status == "pass") and (.role != null) and (.scope != null) and
    (.rule | startswith("print.") | not) and (.evidence.binding == $b)) and
  any(.checks.records[]; .rule == "mobile.max_triangles") and
  any(.checks.records[]; .rule == "mobile.texture_max_px") and
  any(.checks.records[]; .rule == "mobile.glb_bytes")
' "$MOBILE_PKG/manifest.json" >/dev/null || fail "mobile manifest shape wrong"
[[ -f "$MOBILE_PKG/web/asset.glb" && ! -e "$MOBILE_PKG/print/asset.stl" ]] \
  || fail "mobile package should contain only GLB"
assert_manifest_files "$MOBILE_PKG"

# Two separate closed bodies: explicit web profile succeeds without an STL and
# without print rules, while the default dual package and explicit print fail.
WEB_TWO="$WORK/out/web-two-shell"
"$BK" --session two --json deliver "$WEB_TWO" --profile web > "$WORK/deliver-web-two.json" \
  || fail "web profile failed on two-shell scene"
jq -e '
  .ok == true and .data.published == true and .data.profile.name == "web" and
  .data.profile.outputs == ["glb"] and
  .data.profile.config.max_triangles == 100000 and
  .data.profile.config.max_texture_px == 2048 and
  .data.profile.config.max_glb_bytes == 20971520 and
  .data.checks.fail == 0 and .data.checks.skipped == 0 and .data.checks.blocking == 0
' "$WORK/deliver-web-two.json" >/dev/null || fail "web profile result on two shells wrong"
jq -e '
  (.outputs | has("glb") and (has("stl") | not)) and
  all(.checks.records[]; (.rule | startswith("print.") | not)) and
  any(.checks.records[]; .rule == "web.max_triangles" and .status == "pass") and
  any(.checks.records[]; .rule == "web.texture_max_px" and .status == "pass") and
  any(.checks.records[]; .rule == "web.glb_bytes" and .status == "pass") and
  (.unmeasured.wall_thickness.status == "not_applicable")
' "$WEB_TWO/manifest.json" >/dev/null || fail "web two-shell manifest wrong"
[[ -f "$WEB_TWO/web/asset.glb" && ! -e "$WEB_TWO/print" ]] \
  || fail "web profile exported STL or missing GLB"
assert_manifest_files "$WEB_TWO"

PRINT_TWO="$WORK/out/print-two-shell"
set +e
"$BK" --session two --json deliver "$PRINT_TWO" --profile print > "$WORK/deliver-print-two.json"
PRINT_TWO_CODE=$?
set -e
[[ $PRINT_TWO_CODE -eq 5 ]] || fail "print profile on two shells exit code $PRINT_TWO_CODE"
[[ ! -e "$PRINT_TWO" ]] || fail "blocked print profile created output"
jq -e '
  .ok == false and .error.code == "CHECKS_BLOCKED" and
  (.data.blocking | map(.rule) | sort) == ["print.single_shell"]
' "$WORK/deliver-print-two.json" >/dev/null || fail "print profile two-shell blocking wrong"
PRINT_TWO_DIAG=$(jq -r '.data.diagnostics' "$WORK/deliver-print-two.json")
jq -e '
  .profile.name == "print" and .profile.outputs == ["stl"] and
  .profile.config.min_wall_mm == 1.0 and .profile.config.min_coverage_ratio == 1.0 and
  .profile.config.wall_numeric_tolerance_mm == 0.0001 and
  .profile.config.effective_min_wall_mm == 0.9999 and
  .profile.config.min_samples_per_non_degenerate_triangle == 1 and
  (.outputs | has("stl") and (has("glb") | not)) and
  (.binding.outputs | has("stl") and (has("glb") | not)) and
  .unmeasured.wall_thickness.status == "measured" and
  all(.checks.records[]; (.rule | startswith("web.") | not)) and
  any(.checks.records[]; .rule == "print.single_shell" and .status == "fail") and
  all(.checks.records[] | select(.rule == "print.wall_thickness_min" or .rule == "print.wall_thickness_coverage");
    .status == "pass" and .severity == "required" and
    .evidence.validation_passed == true and
    .evidence.validation.rule == "print.wall_thickness" and
    .evidence.self_intersection_check_complete == true and
    .evidence.self_intersection_verdict == "clear" and
    .evidence.tolerance_mm == 0.0001 and
    .evidence.effective_threshold_mm == 0.9999 and
    .evidence.request.stl_path == "print/asset.stl")
' "$PRINT_TWO_DIAG/manifest.json" >/dev/null || fail "print two-shell diagnostics wrong"
[[ -f "$PRINT_TWO_DIAG/print/asset.stl" && ! -e "$PRINT_TWO_DIAG/web" ]] \
  || fail "print diagnostics should contain STL only"
assert_manifest_files "$PRINT_TWO_DIAG"

PRINT_SINGLE="$WORK/out/print-single"
"$BK" --session live --json deliver "$PRINT_SINGLE" --profile print > "$WORK/deliver-print-single.json" \
  || fail "print profile failed on single closed shell"
jq -e '
  .ok == true and .data.published == true and .data.profile.name == "print" and
  .data.profile.outputs == ["stl"] and
  .data.checks.total == 13 and .data.checks.fail == 0 and .data.checks.skipped == 0 and
  .data.checks.blocking == 0 and .data.unmeasured.wall_thickness.status == "measured"
' "$WORK/deliver-print-single.json" >/dev/null || fail "print profile result wrong"
PRINT_STL_SHA=$(jq -r '.binding.outputs.stl.sha256' "$PRINT_SINGLE/manifest.json")
jq -e --arg sha "$PRINT_STL_SHA" '
  . as $m |
  (.outputs | has("stl") and (has("glb") | not)) and
  (.binding.outputs | has("stl") and (has("glb") | not)) and
  .unmeasured.wall_thickness.status == "measured" and
  .unmeasured.wall_thickness.numeric_tolerance_mm == 0.0001 and
  .unmeasured.wall_thickness.effective_min_wall_mm == 0.9999 and
  any(.checks.records[]; .rule == "print.wall_thickness_min" and
    .status == "pass" and .unit == "mm" and .threshold == 0.9999 and
    (.measured | type) == "number" and
    .evidence.available == true and .evidence.validation_passed == true and
    .evidence.passed == true and
    .evidence.request.min_wall_mm == 1.0 and
    .evidence.request.stl_path == "print/asset.stl" and
    .evidence.nominal_threshold_mm == 1.0 and
    .evidence.tolerance_mm == 0.0001 and
    .evidence.effective_threshold_mm == 0.9999 and
    .evidence.comparison == "min_sampled_wall_mm + tolerance_mm >= threshold_mm" and
    .evidence.self_intersection_check_complete == true and
    .evidence.self_intersection_verdict == "clear" and
    .evidence.validation.schema == "baku-kit/validation/1" and
    .evidence.validation.ok == true and
    .evidence.validation.op == "print_wall_thickness" and
    .evidence.validation.passed == true and
    .evidence.validation.units == "millimeters" and
    .evidence.validation.scope.path == "print/asset.stl" and
    .evidence.validation.scope.stl_sha256 == $sha and
    .evidence.validation.checks[0].rule == "print.wall_thickness" and
    .evidence.validation.checks[0].status == "pass" and
    .evidence.validation.checks[0].evidence.stl_sha256 == $sha and
    .evidence.validation.checks[0].evidence.total_triangles == $m.outputs.stl.raw.triangles and
    .evidence.rust_independent.stl_sha256 == $sha and
    .evidence.rust_independent.total_triangles == $m.outputs.stl.raw.triangles) and
  any(.checks.records[]; .rule == "print.wall_thickness_coverage" and
    .status == "pass" and .unit == "coverage ratio" and .threshold == 1.0 and
    .measured == 1.0 and .evidence.validation_passed == true)
' "$PRINT_SINGLE/manifest.json" >/dev/null || fail "print wall validation evidence wrong"
[[ -f "$PRINT_SINGLE/print/asset.stl" && ! -e "$PRINT_SINGLE/web" ]] \
  || fail "print package should contain STL only"
assert_manifest_files "$PRINT_SINGLE"

# Real print validation measurements: a rotated 1 mm plate and a 0.99995 mm
# plate pass with unrounded raw values inside the explicit 0.0001 mm numeric
# tolerance; an 800-segment disc triggers an incomplete self-intersection check
# and must fail rather than treat self_intersections=0 as clear.
bk_session printplate session reset --width 64 --height 64 >/dev/null
bk_session printplate script - >/dev/null <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.001;
const me = D.meshes.new("RotatedPlateMesh");
me.from_pydata([[-5,-5,-0.5],[5,-5,-0.5],[5,5,-0.5],[-5,5,-0.5],[-5,-5,0.5],[5,-5,0.5],[5,5,0.5],[-5,5,0.5]],[],[[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]);
me.update();
const ob = D.objects.new("RotatedPlate", me);
C.scene.collection.objects.link(ob);
ob.rotation_euler = [Math.PI / 6, 0, 0];
ob["bk_id"] = "rotated-plate";
C.view_layer.update();
return true;
JS
PRINT_PLATE="$WORK/out/print-rotated-plate"
"$BK" --session printplate --json deliver "$PRINT_PLATE" --profile print > "$WORK/deliver-print-plate.json" \
  || fail "print profile failed on rotated 1 mm plate"
PRINT_PLATE_SHA=$(jq -r '.binding.outputs.stl.sha256' "$PRINT_PLATE/manifest.json")
jq -e --arg sha "$PRINT_PLATE_SHA" '
  .unmeasured.wall_thickness.status == "measured" and
  .outputs.stl.raw.triangles == 12 and .outputs.stl.raw.shells == 1 and
  (.outputs.stl.raw.dimensions_mm[2] > 5.8 and .outputs.stl.raw.dimensions_mm[2] < 5.9) and
  any(.checks.records[]; .rule == "print.wall_thickness_min" and
    .status == "pass" and .threshold == 0.9999 and
    .measured > 0.999999 and .measured < 1.000001 and .measured != 1 and
    .evidence.validation_passed == true and .evidence.passed == true and
    .evidence.min_sampled_wall_mm == .measured and
    .evidence.validation.checks[0].measured == .measured and
    .evidence.validation.checks[0].evidence.min_sampled_wall_mm == .measured and
    .evidence.validation.checks[0].evidence.stl_sha256 == $sha and
    .evidence.tolerance_mm == 0.0001 and .evidence.effective_threshold_mm == 0.9999 and
    .evidence.self_intersection_check_complete == true and
    .evidence.self_intersection_verdict == "clear" and
    .evidence.rust_independent.total_triangles == 12 and
    .evidence.rust_independent.stl_sha256 == $sha)
' "$PRINT_PLATE/manifest.json" >/dev/null || fail "rotated plate wall evidence wrong"
assert_manifest_files "$PRINT_PLATE"

bk_session printthin session reset --width 64 --height 64 >/dev/null
bk_session printthin script - >/dev/null <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.001;
const me = D.meshes.new("ThinPlateMesh");
me.from_pydata([[-5,-5,0],[5,-5,0],[5,5,0],[-5,5,0],[-5,-5,0.99995],[5,-5,0.99995],[5,5,0.99995],[-5,5,0.99995]],[],[[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]);
me.update();
const ob = D.objects.new("ThinPlate", me);
C.scene.collection.objects.link(ob);
ob["bk_id"] = "thin-plate";
C.view_layer.update();
return true;
JS
PRINT_THIN="$WORK/out/print-thin-plate"
"$BK" --session printthin --json deliver "$PRINT_THIN" --profile print > "$WORK/deliver-print-thin.json" \
  || fail "print profile failed on 0.99995 mm plate inside explicit tolerance"
PRINT_THIN_SHA=$(jq -r '.binding.outputs.stl.sha256' "$PRINT_THIN/manifest.json")
jq -e --arg sha "$PRINT_THIN_SHA" '
  .unmeasured.wall_thickness.numeric_tolerance_mm == 0.0001 and
  .unmeasured.wall_thickness.effective_min_wall_mm == 0.9999 and
  .outputs.stl.raw.triangles == 12 and
  any(.checks.records[]; .rule == "print.wall_thickness_min" and
    .status == "pass" and .threshold == 0.9999 and
    .measured > 0.9999 and .measured < 0.99996 and
    .evidence.threshold_met == true and
    .evidence.nominal_threshold_mm == 1.0 and
    .evidence.tolerance_mm == 0.0001 and
    .evidence.effective_threshold_mm == 0.9999 and
    .evidence.min_sampled_wall_mm == .measured and
    .evidence.validation.checks[0].measured == .measured and
    .evidence.validation.checks[0].evidence.min_sampled_wall_mm == .measured and
    .evidence.validation.checks[0].evidence.stl_sha256 == $sha and
    .evidence.validation_passed == true and .evidence.passed == true and
    .evidence.self_intersection_verdict == "clear")
' "$PRINT_THIN/manifest.json" >/dev/null || fail "sub-micron tolerance wall evidence wrong"
assert_manifest_files "$PRINT_THIN"

# 0.9998 mm is below the explicit 0.0001 mm tolerance around the nominal
# 1.0 mm minimum and must be blocked, never rounded up to pass.
bk_session printbelow session reset --width 64 --height 64 >/dev/null
bk_session printbelow script - >/dev/null <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.001;
const me = D.meshes.new("BelowTolerancePlateMesh");
me.from_pydata([[-5,-5,0],[5,-5,0],[5,5,0],[-5,5,0],[-5,-5,0.9998],[5,-5,0.9998],[5,5,0.9998],[-5,5,0.9998]],[],[[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]);
me.update();
const ob = D.objects.new("BelowTolerancePlate", me);
C.scene.collection.objects.link(ob);
ob["bk_id"] = "below-tolerance-plate";
C.view_layer.update();
return true;
JS
PRINT_BELOW="$WORK/out/print-below-tolerance"
set +e
"$BK" --session printbelow --json deliver "$PRINT_BELOW" --profile print > "$WORK/deliver-print-below.json"
PRINT_BELOW_CODE=$?
set -e
[[ $PRINT_BELOW_CODE -eq 5 ]] || fail "0.9998 mm plate below tolerance exit code $PRINT_BELOW_CODE"
[[ ! -e "$PRINT_BELOW" ]] || fail "below-tolerance plate created output"
jq -e '
  .ok == false and .error.code == "CHECKS_BLOCKED" and
  (.data.blocking | map(.rule) | sort) == ["print.wall_thickness_coverage", "print.wall_thickness_min"]
' "$WORK/deliver-print-below.json" >/dev/null || fail "below-tolerance print blocking rules wrong"
PRINT_BELOW_DIAG=$(jq -r '.data.diagnostics' "$WORK/deliver-print-below.json")
PRINT_BELOW_SHA=$(jq -r '.binding.outputs.stl.sha256' "$PRINT_BELOW_DIAG/manifest.json")
jq -e --arg sha "$PRINT_BELOW_SHA" '
  .profile.name == "print" and .profile.outputs == ["stl"] and
  .outputs.stl.raw.triangles == 12 and .outputs.stl.raw.shells == 1 and
  .unmeasured.wall_thickness.status == "measured" and
  .unmeasured.wall_thickness.numeric_tolerance_mm == 0.0001 and
  .unmeasured.wall_thickness.effective_min_wall_mm == 0.9999 and
  any(.checks.records[]; .rule == "print.wall_thickness_min" and
    .status == "fail" and .severity == "required" and
    .threshold == 0.9999 and
    .measured > 0.9997 and .measured < 0.9999 and
    .evidence.threshold_met == false and
    .evidence.validation_passed == false and .evidence.passed == false and
    .evidence.identity_errors == [] and
    .evidence.min_sampled_wall_mm == .measured and
    .evidence.validation.checks[0].status == "fail" and
    .evidence.validation.checks[0].measured == .measured and
    .evidence.validation.checks[0].evidence.min_sampled_wall_mm == .measured and
    .evidence.validation.checks[0].evidence.stl_sha256 == $sha and
    .evidence.tolerance_mm == 0.0001 and .evidence.effective_threshold_mm == 0.9999 and
    .evidence.self_intersection_check_complete == true and
    .evidence.self_intersection_verdict == "clear" and
    (.evidence.vetoes | any(contains("does not meet nominal 1 mm within tolerance 0.0001 mm")))) and
  all(.checks.records[] | select(.rule == "print.wall_thickness_min" or .rule == "print.wall_thickness_coverage");
    .status == "fail" and .evidence.threshold_met == false and
    .evidence.validation_passed == false and .evidence.passed == false)
' "$PRINT_BELOW_DIAG/manifest.json" >/dev/null || fail "below-tolerance wall evidence wrong"
[[ -f "$PRINT_BELOW_DIAG/print/asset.stl" && ! -e "$PRINT_BELOW_DIAG/web" ]] \
  || fail "below-tolerance diagnostics should contain STL only"
assert_manifest_files "$PRINT_BELOW_DIAG"

bk_session printdisc session reset --width 64 --height 64 >/dev/null
bk_session printdisc script - >/dev/null <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.001;
const n = 800;
const radius = 20;
const height = 5;
const verts = [];
for (let i = 0; i < n; i++) {
  const a = (i / n) * Math.PI * 2;
  verts.push([radius * Math.cos(a), radius * Math.sin(a), 0]);
}
for (let i = 0; i < n; i++) {
  const a = (i / n) * Math.PI * 2;
  verts.push([radius * Math.cos(a), radius * Math.sin(a), height]);
}
const bottomCenter = verts.length;
verts.push([0, 0, 0]);
const topCenter = verts.length;
verts.push([0, 0, height]);
const faces = [];
for (let i = 0; i < n; i++) {
  const next = (i + 1) % n;
  faces.push([bottomCenter, next, i]);
  faces.push([topCenter, n + i, n + next]);
  faces.push([i, next, n + next, n + i]);
}
const me = D.meshes.new("Disc800Mesh");
me.from_pydata(verts, [], faces);
me.update();
const ob = D.objects.new("Disc800", me);
C.scene.collection.objects.link(ob);
ob["bk_id"] = "disc-800";
C.view_layer.update();
return true;
JS
PRINT_DISC="$WORK/out/print-disc-800"
set +e
"$BK" --session printdisc --json deliver "$PRINT_DISC" --profile print > "$WORK/deliver-print-disc.json"
PRINT_DISC_CODE=$?
set -e
[[ $PRINT_DISC_CODE -eq 5 ]] || fail "incomplete self-intersection disc exit code $PRINT_DISC_CODE"
[[ ! -e "$PRINT_DISC" ]] || fail "print disc with incomplete validation created output"
jq -e '
  .ok == false and .error.code == "CHECKS_BLOCKED" and
  (.data.blocking | map(.rule) | sort) == ["print.wall_thickness_coverage", "print.wall_thickness_min"]
' "$WORK/deliver-print-disc.json" >/dev/null || fail "print disc blocking rules wrong"
PRINT_DISC_DIAG=$(jq -r '.data.diagnostics' "$WORK/deliver-print-disc.json")
jq -e '
  .profile.name == "print" and .profile.outputs == ["stl"] and
  .outputs.stl.raw.triangles == 3200 and .outputs.stl.raw.shells == 1 and
  .unmeasured.wall_thickness.status == "measured" and
  any(.checks.records[]; .rule == "print.wall_thickness_min" and
    .status == "fail" and .severity == "required" and
    (.message | contains("incomplete")) and
    .evidence.available == true and .evidence.identity_errors == [] and
    .evidence.validation_passed == false and .evidence.passed == false and
    .evidence.validation.passed == false and
    .evidence.validation.checks[0].status == "fail" and
    .evidence.validation.checks[0].evidence.total_triangles == 3200 and
    .evidence.validation.checks[0].evidence.self_intersections == 0 and
    .evidence.validation.checks[0].evidence.self_intersection_check_complete == false and
    .evidence.validation.checks[0].evidence.closed_manifold == true and
    .evidence.validation.checks[0].evidence.coverage_requirement_met == true and
    .evidence.validation.checks[0].evidence.threshold_met == true and
    (.evidence.validation.checks[0].evidence.skipped | any(.reason == "self_intersection_check_truncated")) and
    .evidence.total_triangles == 3200 and .evidence.sampled_triangles == 3200 and
    .evidence.closed_manifold == true and .evidence.coverage_requirement_met == true and
    .evidence.threshold_met == true and
    .evidence.self_intersections == 0 and
    .evidence.self_intersection_check_complete == false and
    .evidence.self_intersection_verdict == "incomplete_not_clear" and
    (.evidence.vetoes | any(. == "self-intersection check incomplete; self_intersections=0 cannot prove absence")) and
    (.evidence.vetoes | any(. == "JS validation passed=false"))) and
  all(.checks.records[] | select(.rule == "print.wall_thickness_min" or .rule == "print.wall_thickness_coverage");
    .status == "fail" and .evidence.identity_errors == [] and
    .evidence.self_intersections == 0 and
    .evidence.self_intersection_check_complete == false and
    .evidence.self_intersection_verdict == "incomplete_not_clear")
' "$PRINT_DISC_DIAG/manifest.json" >/dev/null || fail "print disc incomplete self-intersection veto wrong"
[[ -f "$PRINT_DISC_DIAG/print/asset.stl" && ! -e "$PRINT_DISC_DIAG/web" ]] \
  || fail "print disc diagnostics should contain STL only"
assert_manifest_files "$PRINT_DISC_DIAG"

GAME_PKG="$WORK/out/game-profile"
set +e
"$BK" --session live --json deliver "$GAME_PKG" --profile game > "$WORK/deliver-game.json"
GAME_CODE=$?
set -e
[[ $GAME_CODE -eq 5 ]] || fail "game profile missing LOD/collision exit code $GAME_CODE"
[[ ! -e "$GAME_PKG" ]] || fail "game profile missing evidence created output"
jq -e '
  .profile.name == "game" and .profile.outputs == ["collision", "glb", "lod"] and
  .profile.config.max_triangles == 200000 and .profile.config.max_texture_px == 4096 and
  .profile.config.lod_required == true and .profile.config.collision_required == true and
  .profile.config.lod1_ratio == 0.5 and .profile.config.collision_ratio == 0.2 and
  .profile.config.min_part_triangles == 16 and
  .profile.config.max_bounds_error_ratio == 0.02 and
  .profile.config.max_surface_error_ratio == 0.05 and
  .profile.config.max_collision_hit_mismatch_ratio == 0.05 and
  .profile.config.collision_ray_grid == 20 and
  .profile.config.collision_scope == "static_simplified_triangle_mesh" and
  .profile.config.preserve_boundaries == true and
  .profile.config.preserve_sharp == false and
  .profile.config.preserve_uv_seams == true and
  .profile.config.collision_preserve_uv_seams == false and
  .profile.config.weld_duplicate_vertices == true and
  (.outputs | has("glb") and (has("stl") | not)) and
  (.binding.outputs | keys) == ["glb"] and
  all(.checks.records[] | select(.rule == "game.lod_chain" or .rule == "game.collision_mesh");
    .status == "skipped" and .severity == "required" and .measured == null and
    .evidence.failure.reason == "NO_REDUCTION" and
    .evidence.available == false and .evidence.reason == "NO_REDUCTION") and
  any(.checks.records[]; .rule == "game.max_triangles" and .status == "pass") and
  any(.checks.records[]; .rule == "game.texture_max_px" and .status == "pass")
' "$(jq -r '.data.diagnostics' "$WORK/deliver-game.json")/manifest.json" >/dev/null \
  || fail "game profile diagnostics wrong"
GAME_DIAG=$(jq -r '.data.diagnostics' "$WORK/deliver-game.json")
[[ ! -e "$GAME_DIAG/print" ]] || fail "game profile exported STL"
[[ -z "$(find "$GAME_DIAG/game" -type f -print -quit 2>/dev/null)" ]] || fail "blocked game profile emitted derived artifacts"
assert_manifest_files "$GAME_DIAG"

# A 720-triangle textured shell plus a preserved 12-triangle bracket derives
# independent LOD1 and static collision artifacts from the final GLB, verifies
# both in fresh isolated sessions, checks decoded pixels/materials/UVs and
# publishes only after the whole package passes.
log "11b. Game profile LOD1 and independent collision delivery"
bk_session gameok session reset --width 64 --height 64 >/dev/null
bk_session gameok script - --params "{\"img\":\"$WORK/src/tex.png\"}" >/dev/null <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.01;
const root = D.objects.new("AssetRoot", null);
C.scene.collection.objects.link(root);
root["bk_id"] = "asset-root";
root["bk_label"] = "Asset Root";
const R = 5, N = 24, M = 16;
const verts = [[0, 0, R]];
for (let j = 1; j < M; j++) {
  const ph = Math.PI * j / M;
  const rr = R * Math.sin(ph), z = R * Math.cos(ph);
  for (let i = 0; i < N; i++) {
    const th = 2 * Math.PI * i / N;
    verts.push([rr * Math.cos(th), rr * Math.sin(th), z]);
  }
}
verts.push([0, 0, -R]);
const ringIdx = (j, i) => 1 + (j - 1) * N + (i % N);
const bottom = verts.length - 1;
const faces = [], faceUvs = [];
for (let i = 0; i < N; i++) {
  faces.push([0, ringIdx(1, i), ringIdx(1, i + 1)]);
  faceUvs.push([[i / N, 1], [(i + 0.5) / N, 1 - 1 / M], [(i + 1) / N, 1]]);
}
for (let j = 1; j < M - 1; j++) {
  for (let i = 0; i < N; i++) {
    faces.push([ringIdx(j, i), ringIdx(j + 1, i), ringIdx(j + 1, i + 1), ringIdx(j, i + 1)]);
    faceUvs.push([
      [i / N, 1 - j / M], [i / N, 1 - (j + 1) / M],
      [(i + 1) / N, 1 - (j + 1) / M], [(i + 1) / N, 1 - j / M]
    ]);
  }
}
for (let i = 0; i < N; i++) {
  faces.push([bottom, ringIdx(M - 1, i + 1), ringIdx(M - 1, i)]);
  faceUvs.push([[(i + 0.5) / N, 0], [(i + 1) / N, 1 / M], [i / N, 1 / M]]);
}
const shellMesh = D.meshes.new("ShellMesh");
shellMesh.from_pydata(verts, [], faces);
shellMesh.update();
const shell = D.objects.new("Shell", shellMesh);
C.scene.collection.objects.link(shell);
shell.parent = root;
shell["bk_id"] = "shell";
shell["bk_label"] = "Shell";
const shellMat = D.materials.new("ShellPaint");
shellMat.use_nodes = true;
const nt = shellMat.node_tree;
const bsdf = nt.nodes.get("Principled BSDF");
const tex = nt.nodes.new("ShaderNodeTexImage");
const img = bpy.data.images.load(params.img);
img.colorspace_settings.name = "sRGB";
tex.image = img;
nt.links.new(tex.outputs.get("Color"), bsdf.inputs.get("Base Color"));
shellMesh.materials.append(shellMat);
shellMesh.uv_layers.new({name:"UVMap"});
let loopIndex = 0;
for (let f = 0; f < faceUvs.length; f++) {
  for (let k = 0; k < faceUvs[f].length; k++) {
    shellMesh.uv_layers[0].data[loopIndex].uv = faceUvs[f][k];
    loopIndex++;
  }
}
const bracketMesh = D.meshes.new("BracketMesh");
bracketMesh.from_pydata(
  [[8,4,-1.5],[12,4,-1.5],[12,8,-1.5],[8,8,-1.5],[8,4,1.5],[12,4,1.5],[12,8,1.5],[8,8,1.5]],
  [],
  [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]
);
bracketMesh.update();
const bracket = D.objects.new("Bracket", bracketMesh);
C.scene.collection.objects.link(bracket);
bracket.parent = root;
bracket["bk_id"] = "bracket";
bracket["bk_label"] = "Bracket";
const bracketMat = D.materials.new("BracketMetal");
bracketMat.use_nodes = true;
bracketMesh.materials.append(bracketMat);
C.view_layer.update();
return true;
JS
bk_session gameok session save "$WORK/src/game-ok.blend" >/dev/null
bk_session gameok session open "$WORK/src/game-ok.blend" >/dev/null
bk_session gameok script - >/dev/null <<'JS'
const img = D.images[0];
img.filepath = "//tex.png";
img.filepath_raw = "//tex.png";
img.reload();
return true;
JS
bk_session gameok session save "$WORK/src/game-ok.blend" >/dev/null
bk_session gameok session open "$WORK/src/game-ok.blend" >/dev/null
bk_session gameok sync >/dev/null
GAME_OK="$WORK/out/game-ok"
"$BK" --session gameok --expect-sequence 1 --json deliver "$GAME_OK" --profile game > "$WORK/deliver-game-ok.json" \
  || { cat "$WORK/deliver-game-ok.json" >&2; fail "successful game profile delivery failed"; }
jq -e '
  .ok == true and .data.status == "published" and .data.published == true and
  .data.command_ok == true and .data.checks_passed == true and
  .data.checks.fail == 0 and .data.checks.skipped == 0 and .data.checks.blocking == 0 and
  .data.profile.name == "game" and .data.profile.outputs == ["collision", "glb", "lod"] and
  .data.checks.total >= 17
' "$WORK/deliver-game-ok.json" >/dev/null || fail "game delivery result wrong"
jq -e '
  (.outputs | keys) == ["collision", "glb", "lod"] and
  (.binding.outputs | keys) == ["collision", "glb", "lod"] and
  .binding.outputs.glb.path == "web/asset.glb" and
  .binding.outputs.glb.lod == 0 and
  .binding.outputs.glb.raw_triangles == 732 and
  .binding.outputs.glb.raw_texture_count == 1 and
  .binding.outputs.glb.raw_max_texture_px == 8 and
  .binding.outputs.lod.path == "game/lod1.glb" and
  .binding.outputs.lod.lod == 1 and
  .binding.outputs.lod.raw_triangles == 372 and
  .binding.outputs.lod.parent_role == "glb" and
  .binding.outputs.lod.parent_sha256 == .binding.outputs.glb.sha256 and
  .binding.outputs.lod.raw_materials == ["BracketMetal", "ShellPaint"] and
  .binding.outputs.collision.path == "game/collision.glb" and
  .binding.outputs.collision.lod == null and
  .binding.outputs.collision.raw_triangles == 156 and
  .binding.outputs.collision.parent_role == "glb" and
  .binding.outputs.collision.parent_sha256 == .binding.outputs.glb.sha256 and
  .binding.outputs.collision.raw_materials == ["BracketMetal", "ShellPaint"] and
  (.reports | has("raw_lod1") and has("raw_collision") and
    has("raw_glb") and has("readback_glb") and
    has("optimize_lod1_derive") and has("optimize_lod1_verify") and
    has("optimize_collision_derive") and has("optimize_collision_verify")) and
  (.optimization.artifacts | keys) == ["collision", "lod"] and
  .optimization.static_collision_approximation.promise == "static_simplified_triangle_mesh" and
  .optimization.static_collision_approximation.solid_body == false and
  .optimization.static_collision_approximation.rigid_body_physics == false and
  all(.checks.records[] | select(.rule == "game.lod_chain");
    .status == "pass" and .severity == "required" and .measured == 2 and
    .evidence.optimized == true and .evidence.artifact != null) and
  all(.checks.records[] | select(.rule == "game.collision_mesh");
    .status == "pass" and .severity == "required" and .measured == 1 and
    .evidence.optimized == true and .evidence.artifact != null)
' "$GAME_OK/manifest.json" >/dev/null || fail "game manifest binding/raw/reports wrong"
python3 - "$GAME_OK/manifest.json" <<'PY'
import json, math, sys
m = json.load(open(sys.argv[1], encoding="utf-8"))
base = m["binding"]["outputs"]["glb"]
base_sha = base["sha256"]
base_tri = base["raw_triangles"]
expected_params = {
    "action": "derive", "method": "ba.mesh.decimate", "decimate_type": "COLLAPSE",
    "device": "CPU", "units": "meters", "axes": {"up": "Z", "width": "X", "front": "-Y"},
    "min_part_triangles": 16, "preserve_boundaries": True, "preserve_sharp": False,
    "weld_duplicate_vertices": True,
    "max_bounds_error_ratio": 0.02, "max_surface_error_ratio": 0.05,
    "max_collision_hit_mismatch_ratio": 0.05,
}
for role, ratio, level in [("lod", 0.5, 1), ("collision", 0.2, None)]:
    out = m["binding"]["outputs"][role]
    d = out["derivation"]
    assert out["parent_sha256"] == base_sha and out["lod"] == level
    assert d["independent"] is True and d["parent_sha256"] == base_sha
    assert d["parent_path"] == "web/asset.glb" and d["parent_lod"] == 0
    assert d["level"] == level
    assert d["parameters"] == {**expected_params, "kind": role, "ratio": ratio, "level": level,
                               "preserve_uv_seams": role == "lod"}
    assert d["source_triangles"] == base_tri
    assert out["raw_triangles"] == d["artifact_triangles"] == d["budget"]["actual_triangles"]
    assert d["artifact_triangles"] < d["source_triangles"]
    assert abs(d["errors"]["kept_ratio"] - d["artifact_triangles"] / d["source_triangles"]) < 1e-9
    assert d["errors"]["geometry_changed"] is True and d["errors"]["duplicate_of_parent"] is False
    assert d["tool"]["runtime_version"] == "0.7.5"
    assert d["tool"]["runtime_commit"] == "9664773" and d["tool"]["blender"] == "5.3.0"
    assert d["errors"]["bounds"]["within_tolerance"] is True
    assert d["errors"]["bounds"]["max_part_error_ratio"] <= 0.02
    assert d["errors"]["surface"]["within_tolerance"] is True
    assert d["errors"]["surface"]["max_part_error_ratio"] <= 0.05
    assert d["budget"]["actual_texture_px"] == 8 and d["budget"]["texture_count"] == 1
    assert d["budget"]["actual_texture_px"] <= d["budget"]["max_texture_px"]
    assert d["budget"]["actual_triangles"] <= d["budget"]["max_triangles"]
    assert d["materials"]["source_materials"] == ["BracketMetal", "ShellPaint"]
    assert d["materials"]["artifact_materials"] == ["BracketMetal", "ShellPaint"]
    links = d["materials"]["channel_links"]
    assert len(links) == 1 and links[0]["material"] == "ShellPaint" and links[0]["channel"] == "baseColorTexture"
    pixels = d["image_pixels"]
    assert pixels["decoded"] is True and pixels["method"] == "decoded_rgba8_pixel_equality"
    assert pixels["bit_depth_policy"] == "require_original_8_bit_source_and_artifact"
    assert pixels["supported_bit_depths"] == [8] and pixels["original_bit_depth_required"] is True
    assert pixels["byte_exact_required"] is False and pixels["all_pixels_equal"] is True
    assert len(pixels["images"]) == 1 and pixels["images"][0]["channels"] == 4
    image = pixels["images"][0]
    assert image["source_bit_depth"] == 8 and image["artifact_bit_depth"] == 8
    assert image["decoded_pixels_checked"] is True and image["pixels_equal"] is True
    assert image["source_rgba_sha256"] == image["artifact_rgba_sha256"]
    assert image["name"] in [x["name"] for x in d["materials"]["source_image_inventory"]]
    assert len(d["materials"]["part_bindings"]) == 2
    assert {p["source_id"] for p in d["materials"]["part_bindings"]} == {"bracket", "shell"}
    for part in d["errors"]["parts"]:
        assert part["bounds_within_tolerance"] is True
        assert part["surface_within_tolerance"] is True
        assert part["surface_samples"]["includes_triangle_interiors"] is True
        assert part["surface_samples"]["barycentric_interior_samples_per_triangle"] == 4
    verify = d["readback"]
    assert verify["schema"] == "bk.optimize.verify/1" and verify["verified"] is True
    assert verify["read_only"] is True and verify["changed"] is False
    assert verify["artifact_sha256"] == out["sha256"] and verify["artifact_bytes"] == out["bytes"]
    assert verify["artifact_path"] == out["path"] and verify["parent_sha256"] == base_sha
    assert verify["collision_occupancy_match"] is (True if role == "collision" else None)
    assert verify["chain_decreasing"] is (True if role == "lod" else None)
    assert all(v is True for k, v in d["derive_checks"].items() if k not in ("chain_decreasing", "collision_hit_checks"))
    assert all(v is True for k, v in d["verify_checks"].items() if k not in ("chain_decreasing", "collision_hit_checks"))
    if role == "lod":
        chain = d["chain"]
        assert len(chain) == 2 and chain[0]["role"] == "glb" and chain[1]["role"] == "lod"
        assert chain[0]["triangles"] == base_tri and chain[1]["triangles"] == d["artifact_triangles"]
        assert chain[1]["sha256"] == out["sha256"]
        assert verify["chain"]["decreasing"] is True
        assert d["collision_hit"] is None and d["collision_scope"] is None
    else:
        assert "chain" not in d
        assert d["collision_scope"]["promise"] == "static_simplified_triangle_mesh"
        assert d["collision_scope"]["solid_body"] is False
        hit = d["collision_hit"]
        assert hit["promise"] == "static_simplified_triangle_mesh"
        assert hit["static_sampling_only"] is True
        assert hit["solid_watertight_convex_physics_certified"] is False
        assert hit["grid_resolution"] == 20 and hit["tolerance_ratio"] == 0.05
        ids = set()
        for part in hit["parts"]:
            ids.add(part["source_id"])
            assert part["type"] == "MESH" and part["ray_grid"] == 20 and part["rays"] == 1200
            assert part["mismatch_denominator"] == part["rays"]
            assert part["hole_false_hit_denominator"] == part["hole_rays"]
            assert part["solid_miss_denominator"] == part["solid_rays"]
            assert part["depth_mismatch_denominator"] == part["common_hits"]
            assert part["solid_rays"] == part["source_hits"]
            assert part["hole_rays"] == part["rays"] - part["source_hits"]
            assert part["common_hits"] == part["solid_rays"] - part["solid_misses"]
            assert part["artifact_hits"] == part["common_hits"] + part["hole_false_hits"]
            classes = [
                ("mismatch", part["solid_misses"] + part["hole_false_hits"], part["rays"]),
                ("hole_false_hit", part["hole_false_hits"], part["hole_rays"]),
                ("solid_miss", part["solid_misses"], part["solid_rays"]),
                ("depth_mismatch", part["depth_mismatches"], part["common_hits"]),
            ]
            for name, num, den in classes:
                ratio = None if den == 0 else num / den
                recorded = part[f"{name}_ratio"]
                if ratio is None:
                    assert recorded is None
                else:
                    assert math.isclose(recorded, ratio, abs_tol=1e-12) and recorded <= 0.05
            assert part["passed"] is True and part["proven"] is True
        assert ids == {"bracket", "shell"}
        assert hit["totals"]["rays"] == sum(p["rays"] for p in hit["parts"])
        for field in ["source_hits", "artifact_hits", "hole_rays", "common_hits",
                      "solid_misses", "hole_false_hits", "depth_mismatches"]:
            assert hit["totals"][field] == sum(p[field] for p in hit["parts"])
        assert hit["totals"]["solid_rays"] == hit["totals"]["source_hits"]
        assert hit["denominators"] == {
            "mismatch": hit["totals"]["rays"],
            "hole_false_hit": hit["totals"]["hole_rays"],
            "solid_miss": hit["totals"]["solid_rays"],
            "depth_mismatch": hit["totals"]["common_hits"],
        }
        summary_classes = [
            ("mismatch", hit["totals"]["solid_misses"] + hit["totals"]["hole_false_hits"], hit["totals"]["rays"]),
            ("hole_false_hit", hit["totals"]["hole_false_hits"], hit["totals"]["hole_rays"]),
            ("solid_miss", hit["totals"]["solid_misses"], hit["totals"]["solid_rays"]),
            ("depth_mismatch", hit["totals"]["depth_mismatches"], hit["totals"]["common_hits"]),
        ]
        for name, num, den in summary_classes:
            ratio = None if den == 0 else num / den
            recorded = hit[f"{name}_ratio"]
            if ratio is None:
                assert recorded is None
            else:
                assert math.isclose(recorded, ratio, abs_tol=1e-12) and recorded <= 0.05
        bracket = [p for p in hit["parts"] if p["source_id"] == "bracket"][0]
        assert bracket["hole_rays"] == 0 and bracket["hole_false_hit_ratio"] is None
        assert hit["totals"]["solid_rays"] > 0 and hit["totals"]["common_hits"] > 0
print("game derivation, collision denominators/ratios, pixel and readback evidence ok")
PY
[[ -f "$GAME_OK/web/asset.glb" && -f "$GAME_OK/game/lod1.glb" && -f "$GAME_OK/game/collision.glb" ]] \
  || fail "game package missing GLB outputs"
[[ ! -e "$GAME_OK/print" ]] || fail "game package exported STL"
assert_manifest_files "$GAME_OK"

PRODUCT_PKG="$WORK/out/product-profile"
"$BK" --session live --json deliver "$PRODUCT_PKG" --profile product > "$WORK/deliver-product.json" \
  || { cat "$WORK/deliver-product.json" >&2; fail "product profile delivery failed"; }
jq -e '
  .ok == true and .data.status == "published" and .data.published == true and
  .data.command_ok == true and .data.checks_passed == true and
  .data.checks.total == 15 and .data.checks.fail == 0 and .data.checks.skipped == 0 and
  .data.checks.blocking == 0 and
  .data.profile.name == "product" and .data.profile.outputs == ["glb", "render"] and
  .data.profile.config.material_required == true and
  .data.profile.config.fixed_closeup_required == true and
  .data.profile.config.closeup_view == "isometric" and
  .data.profile.config.closeup_camera == "fixed" and
  .data.profile.config.closeup_direction_source == [1,-1,1] and
  .data.profile.config.closeup_resolution == [1024,1024] and
  .data.profile.config.closeup_samples == 16 and
  .data.profile.config.closeup_seed == 20261219 and
  .data.profile.config.closeup_engine == "CYCLES" and
  .data.profile.config.closeup_device == "CPU" and
  .data.profile.config.closeup_evidence == "renders/product-closeup.json" and
  .data.outputs.glb == ("'"$PRODUCT_PKG"'/web/asset.glb") and
  .data.outputs.render == ("'"$PRODUCT_PKG"'/renders/product-closeup.json")
' "$WORK/deliver-product.json" >/dev/null || fail "product profile result wrong"
jq -e '
  . as $m | (.binding) as $b |
  .profile.name == "product" and .profile.outputs == ["glb", "render"] and
  (.outputs | keys) == ["glb", "render"] and
  (.binding.outputs | keys) == ["glb", "render"] and
  .binding.outputs.render.format == "studio_render" and
  .binding.outputs.render.lod == null and
  .binding.outputs.render.path == "renders/product-closeup.json" and
  .binding.outputs.render.parent_role == "glb" and
  .binding.outputs.render.parent_sha256 == .binding.outputs.glb.sha256 and
  .binding.outputs.render.input_glb == {
    role: "glb", path: "web/asset.glb",
    sha256: .binding.outputs.glb.sha256, bytes: .binding.outputs.glb.bytes,
    triangles: .binding.outputs.glb.raw_triangles
  } and
  (.binding.outputs.render.files | length) == 8 and
  (.binding.outputs.render.files | map(.role)) == [
    "primary", "target_mask", "target_only_mask", "no_target_reference",
    "material_a", "material_b", "material_control", "evidence"
  ] and
  (.binding.outputs.render.files | map(.path)) == [
    "renders/product-closeup.png", "renders/product-closeup-mask.png",
    "renders/product-closeup-target-only-mask.png", "renders/product-closeup-no-target.png",
    "renders/material-a.png", "renders/material-b.png", "renders/material-control.png",
    "renders/product-closeup.json"
  ] and
  .binding.outputs.render.files[7].sha256 == .binding.outputs.render.sha256 and
  .binding.outputs.render.files[7].bytes == .binding.outputs.render.bytes and
  .binding.outputs.render.effective_camera.view == "isometric" and
  .binding.outputs.render.effective_camera.direction_source == [1,-1,1] and
  .binding.outputs.render.effective_camera.lens_mm == 50 and
  .binding.outputs.render.effective_camera.sensor_width_mm == 36 and
  (.binding.outputs.render.effective_camera.view_direction[0] > 0.57735 and
    .binding.outputs.render.effective_camera.view_direction[0] < 0.57736) and
  (.binding.outputs.render.effective_camera.view_direction[1] > -0.57736 and
    .binding.outputs.render.effective_camera.view_direction[1] < -0.57735) and
  (.binding.outputs.render.effective_camera.view_direction[2] > 0.57735 and
    .binding.outputs.render.effective_camera.view_direction[2] < 0.57736) and
  .binding.outputs.render.render.resolution == 1024 and
  .binding.outputs.render.render.samples == 16 and
  .binding.outputs.render.render.seed == 20261219 and
  .binding.outputs.render.render.engine == "CYCLES" and
  .binding.outputs.render.render.device == "CPU" and
  .binding.outputs.render.target.id == "shell" and
  .binding.outputs.render.target.selection == "single_visible_mesh" and
  .binding.outputs.render.target.triangles == 12 and
  .binding.outputs.render.visibility.visible_ratio >= 0.5 and
  .binding.outputs.render.material_comparison.single_visible_mesh == true and
  .binding.outputs.render.material_comparison.localized_to_target == true and
  .binding.outputs.render.material_comparison.material_a_sha256 ==
    .binding.outputs.render.material_comparison.material_control_sha256 and
  .binding.outputs.render.material_comparison.material_a_sha256 !=
    .binding.outputs.render.material_comparison.material_b_sha256 and
  .reports.render_evidence == "renders/product-closeup.json" and
  (.outputs.render | keys) == (.binding.outputs.render | keys) and
  any(.checks.records[]; .rule == "product.material" and .status == "pass" and .role == "glb" and
    .lod == 0 and .measured >= 1 and .evidence.binding == $b) and
  any(.checks.records[]; .rule == "product.fixed_closeup" and .status == "pass" and
    .role == "render" and .lod == null and .measured == 7 and .threshold == 7 and
    .unit == "renders" and .evidence.all_checks_passed == true and
    .evidence.effective_camera == $b.outputs.render.effective_camera and
    .evidence.files == $b.outputs.render.files and
    .evidence.checks == $b.outputs.render.checks and
    .evidence.studio_evidence == {
      path: $b.outputs.render.path,
      sha256: $b.outputs.render.sha256,
      bytes: $b.outputs.render.bytes
    })
' "$PRODUCT_PKG/manifest.json" >/dev/null || fail "product manifest binding/check evidence wrong"
python3 - "$PRODUCT_PKG" <<'PY'
import hashlib, json, math, os, struct, sys
root = sys.argv[1]
manifest = json.load(open(os.path.join(root, "manifest.json"), encoding="utf-8"))
binding = manifest["binding"]
glb = binding["outputs"]["glb"]
render = binding["outputs"]["render"]
assert manifest["outputs"]["render"] == render
assert render["format"] == "studio_render" and render["lod"] is None
assert render["path"] == "renders/product-closeup.json"
assert render["parent_role"] == "glb" and render["parent_sha256"] == glb["sha256"]
assert render["input_glb"] == {
    "role": "glb", "path": "web/asset.glb", "sha256": glb["sha256"],
    "bytes": glb["bytes"], "triangles": glb["raw_triangles"],
}
expected_files = [
    ("primary", "renders/product-closeup.png", "PNG"),
    ("target_mask", "renders/product-closeup-mask.png", "PNG"),
    ("target_only_mask", "renders/product-closeup-target-only-mask.png", "PNG"),
    ("no_target_reference", "renders/product-closeup-no-target.png", "PNG"),
    ("material_a", "renders/material-a.png", "PNG"),
    ("material_b", "renders/material-b.png", "PNG"),
    ("material_control", "renders/material-control.png", "PNG"),
    ("evidence", "renders/product-closeup.json", "JSON"),
]
assert len(render["files"]) == len(expected_files)
for file, (role, path, fmt) in zip(render["files"], expected_files):
    assert file["role"] == role and file["path"] == path and file["format"] == fmt
    data = open(os.path.join(root, path), "rb").read()
    assert len(data) == file["bytes"] == os.path.getsize(os.path.join(root, path))
    assert hashlib.sha256(data).hexdigest() == file["sha256"], (role, path)
    if fmt == "PNG":
        assert data[:8] == b"\x89PNG\r\n\x1a\n" and data[12:16] == b"IHDR"
        width, height = struct.unpack(">II", data[16:24])
        assert (width, height) == (file["width"], file["height"]) == (1024, 1024)
assert hashlib.sha256(open(os.path.join(root, glb["path"]), "rb").read()).hexdigest() == glb["sha256"]
renders_dir = os.path.join(root, "renders")
assert sorted(os.listdir(renders_dir)) == sorted(path.rsplit("/", 1)[1] for _, path, _ in expected_files)
evidence = json.load(open(os.path.join(root, "renders/product-closeup.json"), encoding="utf-8"))
assert evidence["schema"] == "bk.studio/1"
assert evidence["runtime"]["version"].startswith("ba 0.7.5 (9664773 ")
assert evidence["input"]["sha256"] == glb["sha256"]
assert evidence["input"]["sha256_after"] == glb["sha256"]
assert evidence["input"]["bytes"] == glb["bytes"] and evidence["input"]["unchanged"] is True
assert evidence["target"]["id"] == "shell"
assert evidence["target"]["selection"] == "single_visible_mesh"
assert evidence["target"]["opaque"] is True and evidence["opacity"]["policy"] == "opaque_only"
assert evidence["locked"]["schema"] == "bk.studio.locked/1"
assert evidence["locked"]["sha256"] == render["effective_camera"]["locked_sha256"] == render["render"]["locked_sha256"]
assert evidence["render"]["camera"] == evidence["locked"]["parameters"]["camera"]
assert evidence["render"]["resolution"] == 1024
assert evidence["render"]["samples"] == 16 and evidence["render"]["seed"] == 20261219
direction = [1 / math.sqrt(3), -1 / math.sqrt(3), 1 / math.sqrt(3)]
for got, want in zip(render["effective_camera"]["view_direction"], direction):
    assert abs(got - want) < 1e-9, (got, want)
for got, want in zip(render["effective_camera"]["direction_normalized"], direction):
    assert abs(got - want) < 1e-9, (got, want)
assert render["effective_camera"]["direction_source"] == [1.0, -1.0, 1.0]
assert render["effective_camera"]["view"] == "isometric"
assert render["effective_camera"]["matrix_world"] == evidence["locked"]["parameters"]["camera"]["matrix_world"]
for key in ("primary", "target_mask", "target_only_mask", "no_target_reference",
            "material_a", "material_b", "material_control"):
    out = evidence["outputs"][key]
    file = next(f for f in render["files"] if f["role"] == key)
    assert out["path"] == file["path"] and out["sha256"] == file["sha256"] and out["bytes"] == file["bytes"]
    assert out["width"] == 1024 and out["height"] == 1024 and out["opaque"] is True
assert evidence["target_visibility"]["visible_ratio"] >= 0.5
assert abs(evidence["target_visibility"]["visible_ratio"] -
           render["visibility"]["visible_ratio"]) < 1e-9
contribution = evidence["target_visibility"]["contribution"]
assert contribution["significant_pixels"] >= contribution["minimum_significant_pixels"]
assert contribution["significant_pixels"] * 2 >= contribution["mask_pixels"]
same = evidence["material_evidence"]["same_material_control"]
assert same["identical_to_material_a"] is True and same["sha256_equal"] is True
assert same["material_a_sha256"] == same["control_sha256"]
assert same["comparison"]["changed_pixels"] == 0
avb = evidence["material_evidence"]["material_a_vs_b"]
assert avb["identical"] is False and avb["single_visible_mesh"] is True
assert avb["localized_to_target"] is True
assert avb["comparison"]["outside_dilated_target_mask_changed"] == 0
assert avb["inside_target_mask_significant_met"] is True
assert avb["comparison"]["inside_target_mask_changed"] * 2 >= avb["mask_pixels"]
assert avb["comparison"]["mean_channel_delta"] >= 2.0
assert avb["region_color_distance"] >= 20.0
def assert_all_true(value, label):
    if isinstance(value, dict):
        assert value, label
        for key, child in value.items():
            assert_all_true(child, label + "." + key)
    else:
        assert value is True, (label, value)
assert_all_true(evidence["checks"], "evidence.checks")
assert_all_true(evidence["target_visibility"]["checks"], "evidence.target_visibility.checks")
assert_all_true(render["checks"], "binding.render.checks")
assert evidence["isolation"]["fresh_isolated_runtime"] is True
assert evidence["isolation"]["scene_restored"] is True
assert evidence["isolation"]["source_glb_unchanged"] is True
staged = json.loads(open(os.path.join(root, "reports/checks.json"), encoding="utf-8").read())
record = next(r for r in staged["records"] if r["rule"] == "product.fixed_closeup")
assert record["status"] == "pass" and record["measured"] == 7
assert record["evidence"]["measurement"]["artifact"]["role"] == "render"
assert record["evidence"]["measurement"]["artifact"]["transform"]["kind"] == "render_from_reopened_glb"
assert record["evidence"]["measurement"]["artifact"]["transform"]["effective_camera"] == render["effective_camera"]
assert record["evidence"]["measurement"]["artifact"]["transform"]["files"] == render["files"]
print("product render files, effective camera, studio JSON, checks and reverified digests ok")
PY
[[ -f "$PRODUCT_PKG/web/asset.glb" && -f "$PRODUCT_PKG/renders/product-closeup.png" && \
   -f "$PRODUCT_PKG/renders/product-closeup.json" ]] || fail "product package files missing"
[[ ! -e "$PRODUCT_PKG/print" && ! -e "$PRODUCT_PKG/game" ]] || fail "product package exported STL or game artifacts"
assert_manifest_files "$PRODUCT_PKG"

# Multiple visible MESH parts require an explicit unique target; product never guesses.
PRODUCT_TWO="$WORK/out/product-two"
set +e
"$BK" --session two --json deliver "$PRODUCT_TWO" --profile product > "$WORK/deliver-product-two.json"
PRODUCT_TWO_CODE=$?
set -e
[[ $PRODUCT_TWO_CODE -ne 0 ]] || fail "product profile guessed a target in a two-mesh scene"
[[ ! -e "$PRODUCT_TWO" ]] || fail "ambiguous product render published output"
jq -e '.ok == false and .data.published == false and .data.allowed_to_publish == false and
  .data.command_ok == false and
  (.error.message | test("target|MESH|multiple"; "i"))' \
  "$WORK/deliver-product-two.json" >/dev/null || fail "ambiguous product render failure not explicit"

# A transparent material is unsupported by the opaque-only product capture policy.
bk_session productbad session reset --width 64 --height 64 >/dev/null
bk_session productbad script - >/dev/null <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.01;
const me = D.meshes.new("BadMesh");
me.from_pydata([[-2,-3,-4],[2,-3,-4],[2,3,-4],[-2,3,-4],[-2,-3,4],[2,-3,4],[2,3,4],[-2,3,4]],[],[[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]);
me.update();
const ob = D.objects.new("Bad", me);
C.scene.collection.objects.link(ob);
ob["bk_id"] = "bad";
const mat = D.materials.new("BadTransparent");
mat.use_nodes = true;
mat.blend_method = "BLEND";
mat.node_tree.nodes.get("Principled BSDF").inputs.get("Alpha").default_value = 0.5;
me.materials.append(mat);
C.view_layer.update();
return true;
JS
PRODUCT_BAD="$WORK/out/product-bad"
set +e
"$BK" --session productbad --json deliver "$PRODUCT_BAD" --profile product > "$WORK/deliver-product-bad.json"
PRODUCT_BAD_CODE=$?
set -e
[[ $PRODUCT_BAD_CODE -ne 0 ]] || fail "product profile accepted transparent input"
[[ ! -e "$PRODUCT_BAD" ]] || fail "unsupported product input published output"
PRODUCT_BAD_DIAG=$(jq -r '.data.diagnostics' "$WORK/deliver-product-bad.json")
jq -e '.ok == false and .data.published == false and .data.allowed_to_publish == false and
  .data.command_ok == false and (.error.message | test("opaque|alpha|BLEND"; "i"))' \
  "$WORK/deliver-product-bad.json" >/dev/null || fail "unsupported product input failure not explicit"
[[ -z "$(find "$PRODUCT_BAD_DIAG/renders" -type f -print -quit 2>/dev/null)" ]] \
  || fail "unsupported product input emitted render files"

# Principled material fidelity across CLI-created and directly built materials.
# Unsafe/inactive values are separated only when their controlling weights are
# unlinked and exactly zero; active parameter losses still block product.
cat > "$WORK/src/material_probe_box.js" <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 1.0;
const me = D.meshes.new("ProbeMesh");
const x = 0.05, y = 0.03, z = 0.011;
me.from_pydata(
  [[-x,-y,-z],[x,-y,-z],[x,y,-z],[-x,y,-z],[-x,-y,z],[x,-y,z],[x,y,z],[-x,y,z]],
  [],
  [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]
);
me.update();
const ob = D.objects.new("ProbeBox", me);
C.scene.collection.objects.link(ob);
ob["bk_id"] = "probe-box";
ob["bk_label"] = "Probe Box";
return true;
JS

# Directly constructed Principled material (original regression control).
bk_session wax session reset --width 64 --height 64 >/dev/null
bk_session wax script "$WORK/src/material_probe_box.js" >/dev/null
bk_session wax script - >/dev/null <<'JS'
const mat = D.materials.new("Wax");
mat.use_nodes = true;
const bsdf = mat.node_tree.nodes.get("Principled BSDF");
bsdf.inputs.get("Base Color").default_value = [1.0, 0.24620132670783548, 0.05780543019106723, 1.0];
bsdf.inputs.get("Subsurface Weight").default_value = 0.87;
D.objects.get("ProbeBox").data.materials.append(mat);
C.view_layer.update();
return true;
JS
WAX_PKG="$WORK/out/wax-web"
"$BK" --session wax --json deliver "$WAX_PKG" --profile web > "$WORK/deliver-wax-web.json" \
  || { cat "$WORK/deliver-wax-web.json" >&2; fail "web profile with partial material report failed"; }
jq -e '
  .ok == true and .data.published == true and .data.checks.total == 16 and
  .data.checks.fail == 0 and .data.checks.skipped == 0 and .data.checks.blocking == 0 and
  .data.preservation.glb.materials == "partial" and
  (.data.losses | length) == 1 and .data.losses[0].format == "glb" and
  .data.losses[0].kind == "material_parameters" and
  (.data.losses[0].items | length) == 1 and
  .data.losses[0].items[0].material == "Wax" and
  .data.losses[0].items[0].field == "subsurface" and
  .data.losses[0].items[0].socket == "Subsurface Weight" and
  .data.losses[0].items[0].kind == "material_parameter_mismatch" and
  (.data.losses[0].items[0].before > 0.869 and .data.losses[0].items[0].before < 0.871) and
  .data.losses[0].items[0].after == 0
' "$WORK/deliver-wax-web.json" >/dev/null || fail "web partial material loss result wrong"
jq -e '
  .preservation.glb.materials == "partial" and
  any(.checks.records[]; .rule == "web.materials" and .status == "pass" and
    .evidence.issues == [] and .evidence.inactive_parameter_changes == [] and
    (.evidence.parameter_losses | length) == 1 and
    .evidence.parameter_losses[0].material == "Wax" and
    .evidence.parameter_losses[0].field == "subsurface" and
    (.evidence.parameter_losses[0].before > 0.869 and .evidence.parameter_losses[0].before < 0.871) and
    .evidence.parameter_losses[0].after == 0) and
  any(.checks.records[]; .rule == "preservation.reported" and .status == "pass" and
    (.evidence.losses[0].items | length) == 1)
' "$WAX_PKG/manifest.json" >/dev/null || fail "web partial material loss manifest wrong"
python3 - "$WAX_PKG/web/asset.glb" <<'PY'
import json, struct, sys
blob = open(sys.argv[1], "rb").read()
jlen, jtype = struct.unpack_from("<II", blob, 12)
assert jtype == 0x4e4f534a
doc = json.loads(blob[20:20 + jlen])
mat = doc["materials"][0]
assert mat["name"] == "Wax" and mat.get("doubleSided") is True
pbr = mat["pbrMetallicRoughness"]
for got, want in zip(pbr["baseColorFactor"], [1.0, 0.24620132670783548, 0.05780543019106723, 1.0]):
    assert abs(got - want) < 1e-6, (got, want)
assert pbr["metallicFactor"] == 0 and pbr["roughnessFactor"] == 0.5
assert not mat.get("extensions")
print("raw Wax GLB retains base color/roughness and drops subsurface")
PY
bk_session waxread session reset --width 64 --height 64 >/dev/null
bk_session waxread script "$GLB" --params "{\"action\":\"import\",\"path\":\"$WAX_PKG/web/asset.glb\"}" >/dev/null
bk_session waxread material inspect probe-box > "$WORK/wax-readback-material.json"
bk_session wax material inspect probe-box > "$WORK/wax-source-material.json"
python3 - "$WORK/wax-source-material.json" "$WORK/wax-readback-material.json" <<'PY'
import json, sys
source = json.load(open(sys.argv[1], encoding="utf-8"))["data"]["materials"][0]["pbr"]
readback = json.load(open(sys.argv[2], encoding="utf-8"))["data"]["materials"][0]["pbr"]
assert abs(source["subsurface"]["value"] - 0.87) < 1e-6, source["subsurface"]
assert readback["subsurface"]["value"] == 0, readback["subsurface"]
for field in ("base_color", "roughness", "metallic"):
    assert source[field]["value"] == readback[field]["value"], (field, source[field], readback[field])
print("independent source/readback Wax material parameters match expected loss")
PY
WAX_PRODUCT="$WORK/out/wax-product"
set +e
"$BK" --session wax --json deliver "$WAX_PRODUCT" --profile product > "$WORK/deliver-wax-product.json"
WAX_PRODUCT_CODE=$?
set -e
[[ $WAX_PRODUCT_CODE -eq 5 ]] || fail "product profile accepted lost Principled parameters (exit $WAX_PRODUCT_CODE)"
[[ ! -e "$WAX_PRODUCT" ]] || fail "product profile published lost Principled parameters"
WAX_PRODUCT_DIAG=$(jq -r '.data.diagnostics' "$WORK/deliver-wax-product.json")
jq -e '
  .ok == false and .data.published == false and .data.allowed_to_publish == false and
  .data.command_ok == false and .error.code == "CHECKS_BLOCKED" and
  any(.data.blocking[]; .rule == "product.material")
' "$WORK/deliver-wax-product.json" >/dev/null || fail "product partial material block wrong"
jq -e '
  .preservation.glb.materials == "partial" and
  any(.checks.records[]; .rule == "product.material" and .status == "fail" and
    .evidence.inactive_parameter_changes == [] and
    (.evidence.parameter_losses | length) == 1 and
    .evidence.parameter_losses[0].material == "Wax" and
    .evidence.parameter_losses[0].field == "subsurface" and
    .evidence.parameter_losses[0].after == 0)
' "$WAX_PRODUCT_DIAG/manifest.json" >/dev/null || fail "product partial material diagnostics wrong"

# CLI-created Wax: black emission color is inactive at zero emission strength,
# while subsurface scale and the 0.87 subsurface weight remain active losses.
bk_session cliwax session reset --width 64 --height 64 >/dev/null
bk_session cliwax script "$WORK/src/material_probe_box.js" >/dev/null
"$BK" --session cliwax --json material create probe-box \
  '{"slot":0,"faces":"all","name":"Wax","base_color":"#ff8844","subsurface":0.87}' \
  > "$WORK/create-cliwax.json" || fail "CLI Wax material create failed"
jq -e '.ok == true and .data.result.ok == true and .data.result.changed == true and
  .data.result.losses == []' "$WORK/create-cliwax.json" >/dev/null \
  || fail "CLI Wax material create result wrong"
CLIWAX_PKG="$WORK/out/cliwax-web"
"$BK" --session cliwax --json deliver "$CLIWAX_PKG" --profile web > "$WORK/deliver-cliwax-web.json" \
  || { cat "$WORK/deliver-cliwax-web.json" >&2; fail "CLI Wax web delivery failed"; }
jq -e '
  .ok == true and .data.published == true and .data.checks.total == 16 and
  .data.checks.fail == 0 and .data.preservation.glb.materials == "partial" and
  any(.data.losses[]; .format == "glb" and .kind == "material_parameters" and
    ([.items[].field] | sort) == ["subsurface", "subsurface_scale_m"] and
    any(.items[]; .material == "Wax" and .field == "subsurface" and
      (.before > 0.869 and .before < 0.871) and .after == 0) and
    any(.items[]; .material == "Wax" and .field == "subsurface_scale_m" and
      (.before > 0.0009 and .before < 0.0011) and
      (.after > 0.0049 and .after < 0.0051)))
' "$WORK/deliver-cliwax-web.json" >/dev/null || fail "CLI Wax active losses wrong"
jq -e '
  .preservation.glb.materials == "partial" and
  any(.checks.records[]; .rule == "web.materials" and .status == "pass" and
    .evidence.issues == [] and (.evidence.parameter_losses | length) == 2 and
    (.evidence.inactive_parameter_changes | length) == 1 and
    .evidence.inactive_parameter_changes[0].material == "Wax" and
    .evidence.inactive_parameter_changes[0].field == "emission_color" and
    .evidence.inactive_parameter_changes[0].before == [0,0,0,1] and
    .evidence.inactive_parameter_changes[0].after == [1,1,1,1] and
    .evidence.inactive_parameter_changes[0].weight_field == "emission_strength" and
    .evidence.inactive_parameter_changes[0].weight_before == 0 and
    .evidence.inactive_parameter_changes[0].weight_after == 0 and
    .evidence.inactive_parameter_changes[0].source_linked == false and
    .evidence.inactive_parameter_changes[0].readback_linked == false and
    .evidence.inactive_parameter_changes[0].weight_source_linked == false and
    .evidence.inactive_parameter_changes[0].weight_readback_linked == false)
' "$CLIWAX_PKG/manifest.json" >/dev/null || fail "CLI Wax inactive evidence wrong"
bk_session waxread session reset --width 64 --height 64 >/dev/null
bk_session waxread script "$GLB" --params "{\"action\":\"import\",\"path\":\"$CLIWAX_PKG/web/asset.glb\"}" >/dev/null
bk_session waxread material inspect probe-box > "$WORK/cliwax-readback-material.json"
bk_session cliwax material inspect probe-box > "$WORK/cliwax-source-material.json"
python3 - "$WORK/cliwax-source-material.json" "$WORK/cliwax-readback-material.json" <<'PY'
import json, sys
source = json.load(open(sys.argv[1], encoding="utf-8"))["data"]["materials"][0]["pbr"]
readback = json.load(open(sys.argv[2], encoding="utf-8"))["data"]["materials"][0]["pbr"]
assert abs(source["subsurface"]["value"] - 0.87) < 1e-6, source["subsurface"]
assert readback["subsurface"]["value"] == 0, readback["subsurface"]
for field in ("base_color", "roughness", "metallic"):
    assert source[field]["value"] == readback[field]["value"], (field, source[field], readback[field])
print("independent CLI Wax source/readback parameters match expected loss")
PY
CLIWAX_PRODUCT="$WORK/out/cliwax-product"
set +e
"$BK" --session cliwax --json deliver "$CLIWAX_PRODUCT" --profile product > "$WORK/deliver-cliwax-product.json"
CLIWAX_PRODUCT_CODE=$?
set -e
[[ $CLIWAX_PRODUCT_CODE -eq 5 ]] || fail "product profile accepted CLI Wax active losses"
[[ ! -e "$CLIWAX_PRODUCT" ]] || fail "product profile published CLI Wax active losses"
CLIWAX_PRODUCT_DIAG=$(jq -r '.data.diagnostics' "$WORK/deliver-cliwax-product.json")
jq -e '
  .ok == false and .error.code == "CHECKS_BLOCKED" and
  any(.data.blocking[]; .rule == "product.material")
' "$WORK/deliver-cliwax-product.json" >/dev/null || fail "CLI Wax product block wrong"
jq -e '
  .preservation.glb.materials == "partial" and
  any(.checks.records[]; .rule == "product.material" and .status == "fail" and
    ([.evidence.parameter_losses[].field] | sort) == ["subsurface", "subsurface_scale_m"] and
    any(.evidence.parameter_losses[]; .field == "subsurface" and
      (.before > 0.869 and .before < 0.871) and .after == 0) and
    (.evidence.inactive_parameter_changes | length) == 1 and
    .evidence.inactive_parameter_changes[0].field == "emission_color")
' "$CLIWAX_PRODUCT_DIAG/manifest.json" >/dev/null || fail "CLI Wax product diagnostics wrong"

# Ordinary CLI-created solid material has only inactive zero-weight changes,
# so product material fidelity passes and records them as non-blocking evidence.
bk_session clisolid session reset --width 64 --height 64 >/dev/null
bk_session clisolid script "$WORK/src/material_probe_box.js" >/dev/null
"$BK" --session clisolid --json material create probe-box \
  '{"slot":0,"faces":"all","name":"SolidClay","base_color":"#C86428","roughness":0.55}' \
  > "$WORK/create-clisolid.json" || fail "CLI solid material create failed"
jq -e '.ok == true and .data.result.ok == true and .data.result.changed == true and
  .data.result.losses == []' "$WORK/create-clisolid.json" >/dev/null \
  || fail "CLI solid material create result wrong"
CLISOLID_PKG="$WORK/out/clisolid-product"
"$BK" --session clisolid --json deliver "$CLISOLID_PKG" --profile product \
  > "$WORK/deliver-clisolid-product.json" \
  || { cat "$WORK/deliver-clisolid-product.json" >&2; fail "CLI solid product delivery failed"; }
jq -e '
  .ok == true and .data.published == true and .data.profile.name == "product" and
  .data.checks.total == 15 and .data.checks.fail == 0 and .data.checks.skipped == 0 and
  .data.checks.blocking == 0 and .data.preservation.glb.materials == "preserved" and
  ([.data.losses[] | select(.format == "glb" and .kind == "material_parameters")] | length) == 0
' "$WORK/deliver-clisolid-product.json" >/dev/null || fail "CLI solid product result wrong"
jq -e '
  .preservation.glb.materials == "preserved" and
  any(.checks.records[]; .rule == "product.material" and .status == "pass" and
    .evidence.issues == [] and .evidence.parameter_losses == [] and
    (.evidence.inactive_parameter_changes | length) == 2 and
    any(.evidence.inactive_parameter_changes[]; .material == "SolidClay" and
      .field == "emission_color" and .socket == "Emission Color" and
      .before == [0,0,0,1] and .after == [1,1,1,1] and
      .source_linked == false and .readback_linked == false and
      .weight_field == "emission_strength" and .weight_socket == "Emission Strength" and
      .weight_before == 0 and .weight_after == 0 and
      .weight_source_linked == false and .weight_readback_linked == false) and
    any(.evidence.inactive_parameter_changes[]; .material == "SolidClay" and
      .field == "subsurface_scale_m" and .socket == "Subsurface Scale" and
      (.before > 0.0009 and .before < 0.0011) and
      (.after > 0.0049 and .after < 0.0051) and
      .source_linked == false and .readback_linked == false and
      .weight_field == "subsurface" and .weight_socket == "Subsurface Weight" and
      .weight_before == 0 and .weight_after == 0 and
      .weight_source_linked == false and .weight_readback_linked == false)) and
  any(.checks.records[]; .rule == "web.materials" and .status == "pass" and
    .evidence.parameter_losses == [] and
    (.evidence.inactive_parameter_changes | length) == 2)
' "$CLISOLID_PKG/manifest.json" >/dev/null || fail "CLI solid inactive evidence wrong"

# Muted/invalid surface connections cannot be treated as verified material.
for state in muted-link invalid-link muted-principled; do
  bk_session strictmat session reset --width 64 --height 64 >/dev/null
  bk_session strictmat script "$WORK/src/material_probe_box.js" >/dev/null
  bk_session strictmat script - --params "{\"state\":\"$state\"}" >/dev/null <<'JS'
const mat = D.materials.new("Unverified");
mat.use_nodes = true;
const tree = mat.node_tree;
const bsdf = tree.nodes.get("Principled BSDF");
bsdf.inputs.get("Base Color").default_value = [1.0, 0.24620132670783548, 0.05780543019106723, 1.0];
if (params.state === "muted-link") tree.links[0].is_muted = true;
else if (params.state === "invalid-link") tree.links[0].is_valid = false;
else bsdf.mute = true;
D.objects.get("ProbeBox").data.materials.append(mat);
C.view_layer.update();
return true;
JS
  STRICT_PKG="$WORK/out/strict-$state"
  "$BK" --session strictmat --json deliver "$STRICT_PKG" --profile web \
    > "$WORK/deliver-strict-$state.json" \
    || { cat "$WORK/deliver-strict-$state.json" >&2; fail "strict material web delivery failed"; }
  jq -e --arg state "$state" '
    .ok == true and .data.published == true and
    .data.preservation.glb.materials == "partial" and
    any(.data.losses[]; .format == "glb" and .kind == "material_parameters" and
      any(.items[]; .material == "Unverified" and .field == "principled" and
        .kind == "material_parameters_unverified"))
  ' "$WORK/deliver-strict-$state.json" >/dev/null \
    || fail "strict material $state was treated as verified"
done

FILM_PKG="$WORK/out/film-profile"
"$BK" --session live --json deliver "$FILM_PKG" --profile film > "$WORK/deliver-film.json" \
  || fail "film profile failed on editable fixture"
jq -e '
  .ok == true and .data.published == true and .data.profile.name == "film" and
  .data.profile.outputs == [] and .data.profile.config.editable_source == true and
  .data.profile.config.frozen_dependencies == true and
  .data.profile.config.fresh_runtime_reopen == true and
  .data.checks.total == 6 and .data.checks.fail == 0 and .data.checks.skipped == 0 and
  .data.checks.blocking == 0 and .data.unmeasured.wall_thickness.status == "not_applicable"
' "$WORK/deliver-film.json" >/dev/null || fail "film profile result wrong"
jq -e '
  (.outputs == {}) and (.binding.outputs == {}) and
  .reports == {checks: "reports/checks.json"} and
  (.checks.records | length) == 6 and
  all(.checks.records[]; .status == "pass") and
  any(.checks.records[]; .rule == "film.editable_source" and
    .evidence.modifiers == 0 and
    .evidence.structure_matches_freeze_inventory == true and
    .evidence.reopened_structure.objects[1].topology.vertices == 8 and
    .evidence.reopened_structure.objects[1].topology.polygons == 6 and
    .evidence.reopened_structure.objects[1].topology.fingerprint != null) and
  any(.checks.records[]; .rule == "film.dependencies" and
    .evidence.verified_image_count == 1 and .evidence.expected_images[0].name == "tex.png") and
  any(.checks.records[]; .rule == "film.fresh_runtime_reopen" and
    .evidence.geometry_matches_freeze == true and
    .evidence.runtime_isolated == true)
' "$FILM_PKG/manifest.json" >/dev/null || fail "film manifest/evidence wrong"
[[ -f "$FILM_PKG/freeze/source.blend" && ! -e "$FILM_PKG/web" && ! -e "$FILM_PKG/print" ]] \
  || fail "film package should contain only freeze and reports"
assert_manifest_files "$FILM_PKG"

# Film with a real modifier stack records editable modifier settings, not just
# the evaluated triangles/bounds of a baked mesh.
bk_session two session reset --width 64 --height 64 >/dev/null 2>&1 || true
bk_session filmmod session reset --width 64 --height 64 >/dev/null 2>&1 || true
bk_session filmmod script - >/dev/null <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.01;
const me = D.meshes.new("ArrayMesh");
me.from_pydata([[-2,-2,-2],[2,-2,-2],[2,2,-2],[-2,2,-2],[-2,-2,2],[2,-2,2],[2,2,2],[-2,2,2]],[],[[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]);
me.update();
const ob = D.objects.new("ArrayShell", me);
C.scene.collection.objects.link(ob);
ob["bk_id"] = "array-shell";
const mod = ob.modifiers.new("ArrayX", "ARRAY");
mod.count = 2;
mod.relative_offset_displace = [1.0, 0.0, 0.0];
C.view_layer.update();
return true;
JS
FILM_MOD="$WORK/out/film-modifier"
"$BK" --session filmmod --json deliver "$FILM_MOD" --profile film > "$WORK/deliver-film-mod.json" \
  || fail "film profile with modifier failed"
jq -e '
  any(.checks.records[]; .rule == "film.editable_source" and
    .evidence.modifiers == 1 and
    .evidence.structure_matches_freeze_inventory == true and
    any(.evidence.reopened_structure.objects[]; .name == "ArrayShell" and
      any(.modifiers[]; .name == "ArrayX" and .type == "ARRAY" and .settings.count == 2)))
' "$FILM_MOD/manifest.json" >/dev/null || fail "film did not preserve modifier stack/settings"
assert_manifest_files "$FILM_MOD"

log "12. External cache dependencies and missing caches block shared freeze"
bk_session cache session reset --width 64 --height 64 >/dev/null
bk_session cache geometry rounded_box box '{"size":[0.15,0.10,0.12],"radius":0}' >/dev/null
bk_session cache script - >/dev/null <<'JS'
const ob = D.objects.get("BK_Geometry_box");
const mod = ob.modifiers.new("Missing Cache", "MESH_CACHE");
mod.filepath = "//never-here.pc2";
mod.cache_format = "PC2";
return { type: mod.type, path: mod.filepath };
JS
CACHE_TARGET="$WORK/out/cache-film"
set +e
"$BK" --session cache --json deliver "$CACHE_TARGET" --profile film > "$WORK/deliver-cache.json"
CACHE_CODE=$?
set -e
[[ $CACHE_CODE -eq 5 ]] || fail "mesh cache freeze exit code $CACHE_CODE"
[[ ! -e "$CACHE_TARGET" ]] || fail "mesh cache unexpectedly published"
jq -e '
  .ok == false and .data.published == false and
  .error.code == "DEPENDENCY_UNSUPPORTED" and
  .error.details.kind == "mesh_cache_modifier" and
  .error.details.raw == "//never-here.pc2"
' "$WORK/deliver-cache.json" >/dev/null || fail "mesh cache failure not explicit"

# A saved live blend makes the relative cache dependency resolvable and missing.
bk_session cachemiss session reset --width 64 --height 64 >/dev/null
bk_session cachemiss geometry rounded_box box '{"size":[0.15,0.10,0.12],"radius":0}' >/dev/null
bk_session cachemiss session save "$WORK/src/cache-miss.blend" >/dev/null
bk_session cachemiss session open "$WORK/src/cache-miss.blend" >/dev/null
bk_session cachemiss script - >/dev/null <<'JS'
const ob = D.objects.get("BK_Geometry_box");
const mod = ob.modifiers.new("Missing Cache", "MESH_CACHE");
mod.filepath = "//never-here.pc2";
mod.cache_format = "PC2";
return true;
JS
CACHE_MISS_TARGET="$WORK/out/cache-miss-film"
set +e
"$BK" --session cachemiss --json deliver "$CACHE_MISS_TARGET" --profile film > "$WORK/deliver-cache-miss.json"
CACHE_MISS_CODE=$?
set -e
[[ $CACHE_MISS_CODE -eq 5 ]] || fail "missing cache dependency exit code $CACHE_MISS_CODE"
[[ ! -e "$CACHE_MISS_TARGET" ]] || fail "missing cache dependency published"
jq -e '
  .error.code == "DEPENDENCY_MISSING" and
  .error.details.kind == "mesh_cache_modifier" and
  .error.details.missing == true
' "$WORK/deliver-cache-miss.json" >/dev/null || fail "missing cache dependency not explicit"

# Existing external cache bytes are still unsupported and cannot be frozen.
printf 'pc2-cache-sentinel' > "$WORK/src/present.pc2"
bk_session cachepresent session reset --width 64 --height 64 >/dev/null
bk_session cachepresent geometry rounded_box box '{"size":[0.15,0.10,0.12],"radius":0}' >/dev/null
bk_session cachepresent session save "$WORK/src/cache-present.blend" >/dev/null
bk_session cachepresent session open "$WORK/src/cache-present.blend" >/dev/null
bk_session cachepresent script - --params "{\"path\":\"$WORK/src/present.pc2\"}" >/dev/null <<'JS'
const ob = D.objects.get("BK_Geometry_box");
const mod = ob.modifiers.new("Existing Cache", "MESH_CACHE");
mod.filepath = params.path;
mod.cache_format = "PC2";
return true;
JS
CACHE_PRESENT_TARGET="$WORK/out/cache-present-film"
set +e
"$BK" --session cachepresent --json deliver "$CACHE_PRESENT_TARGET" --profile film > "$WORK/deliver-cache-present.json"
CACHE_PRESENT_CODE=$?
set -e
[[ $CACHE_PRESENT_CODE -eq 5 ]] || fail "existing external cache exit code $CACHE_PRESENT_CODE"
[[ ! -e "$CACHE_PRESENT_TARGET" ]] || fail "existing external cache published"
jq -e '
  .error.code == "DEPENDENCY_UNSUPPORTED" and
  .error.details.kind == "mesh_cache_modifier" and
  .error.details.path_exists == true
' "$WORK/deliver-cache-present.json" >/dev/null || fail "existing external cache not rejected"

# Related simulation point cache modifiers are recognized too.
bk_session cachecloth session reset --width 64 --height 64 >/dev/null
bk_session cachecloth geometry rounded_box box '{"size":[0.15,0.10,0.12],"radius":0}' >/dev/null
bk_session cachecloth session save "$WORK/src/cache-cloth.blend" >/dev/null
bk_session cachecloth session open "$WORK/src/cache-cloth.blend" >/dev/null
bk_session cachecloth script - >/dev/null <<'JS'
const ob = D.objects.get("BK_Geometry_box");
const mod = ob.modifiers.new("Cloth Cache", "CLOTH");
mod.point_cache.filepath = "//never-here-cache";
mod.point_cache.use_disk_cache = true;
return true;
JS
CACHE_CLOTH_TARGET="$WORK/out/cache-cloth-film"
set +e
"$BK" --session cachecloth --json deliver "$CACHE_CLOTH_TARGET" --profile film > "$WORK/deliver-cache-cloth.json"
CACHE_CLOTH_CODE=$?
set -e
[[ $CACHE_CLOTH_CODE -eq 5 ]] || fail "cloth point cache exit code $CACHE_CLOTH_CODE"
[[ ! -e "$CACHE_CLOTH_TARGET" ]] || fail "cloth point cache published"
jq -e '
  .error.code == "DEPENDENCY_MISSING" and
  .error.details.kind == "point_cache_modifier"
' "$WORK/deliver-cache-cloth.json" >/dev/null || fail "cloth point cache not rejected"

log "delivery contract assertions passed"
