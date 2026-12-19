#!/usr/bin/env bash
# Validation script regression tests against Baku 0.7.5 (CPU, headless).
#
# Requires BK_BA=/path/to/ba (or ba on PATH), python3, jq and sha256sum.
# Uses only Python stdlib fixtures (binary STL and PNG), so it works on
# Ubuntu CI with software Vulkan and ImageMagick 6 or 7 without invoking an
# image tool. Covers isolated print STL wall-thickness screening (wedge,
# near-edge sampling, 0.99/1.00/1.01 mm boundaries, thin/qualified/missed
# cases, degenerate, empty, open, flipped, self-intersecting, narrow air gap,
# retriangulation, SHA binding) and read-only scene checks (intersections,
# clearance, wall thickness, symmetry, missing textures, naming, transforms,
# budgets, isolated repair previews).
#
# Environment:
#   BK_BA             path to the Baku 0.7.5 ba executable
#   VALIDATION_KEEP   set to 1 to keep the temporary output directory

set -euo pipefail

ROOT=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
VALIDATION="$ROOT/scripts/validation.js"
log() { printf '== %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

[[ -f "$VALIDATION" ]] || fail "missing $VALIDATION"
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
command -v sha256sum >/dev/null 2>&1 || fail "sha256sum is required"

WORK=$(mktemp -d "${TMPDIR:-/tmp}/bkval.XXXXXX")
RT="$WORK/r"
FIX="$WORK/fixtures"
OUT="$WORK/out"
mkdir -p "$RT" "$FIX" "$OUT"
export BAKU_GPU=0

S_STL="bkval-stl-$$"
S_SCENE="bkval-scene-$$"
S_ONE="bkval-one-$$"
SESSIONS="$S_STL $S_SCENE $S_ONE"
cleanup() {
  local s
  for s in $SESSIONS; do
    "$BA" --runtime-dir "$RT" --session "$s" session.shutdown >/dev/null 2>&1 || true
  done
  if [[ "${VALIDATION_KEEP:-0}" == "1" ]]; then
    printf 'Kept test outputs: %s\n' "$WORK"
  else
    rm -rf "$WORK"
  fi
}
trap cleanup EXIT

ba() { "$BA" --runtime-dir "$RT" "$@"; }
reset_session() { ba --session "$1" session.reset --width 64 --height 64 >/dev/null; }

SCENE_SETUP="$WORK/scene_setup.js"
cat > "$SCENE_SETUP" <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.01;

const BOX_FACES = [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]];
function boxVerts(x0, x1, y0, y1, z0, z1) {
  return [
    [x0,y0,z0],[x1,y0,z0],[x1,y1,z0],[x0,y1,z0],
    [x0,y0,z1],[x1,y0,z1],[x1,y1,z1],[x0,y1,z1]
  ];
}
function addMesh(name, id, verts, faces) {
  const me = D.meshes.new(name + "Mesh");
  me.from_pydata(verts, [], faces);
  me.update();
  const ob = D.objects.new(name, me);
  C.scene.collection.objects.link(ob);
  if (id !== null && id !== undefined) ob["bk_id"] = id;
  return ob;
}
function addBox(name, id, x0, x1, y0, y1, z0, z1) {
  return addMesh(name, id, boxVerts(x0, x1, y0, y1, z0, z1), BOX_FACES);
}

const mode = params.mode;
if (mode === "pair") {
  addBox("BoxA", "box-a", -2, 2, -3, 3, 0, 8);
  addBox("BoxB", "box-b", 2.2, 6.2, -3, 3, 0, 8);
} else if (mode === "single") {
  addBox("Solo", "solo", -2, 2, -3, 3, 0, 8);
} else if (mode === "contact") {
  addBox("TouchA", "touch-a", 0, 4, 0, 5, 0, 6);
  addBox("TouchB", "touch-b", 4, 8, 0, 5, 0, 6);
} else if (mode === "intersect") {
  addBox("HitA", "hit-a", 0, 4, 0, 5, 0, 6);
  addBox("HitB", "hit-b", 2, 6, 1, 5, 0, 6);
} else if (mode === "pocket") {
  const O = [[0,0,0],[2,0,0],[2,2,0],[0,2,0]];
  const T = [[0,0,1],[2,0,1],[2,2,1],[0,2,1]];
  const I = [[0.8,0.8,1],[1.2,0.8,1],[1.2,1.2,1],[0.8,1.2,1]];
  const P = [[0.8,0.8,0.05],[1.2,0.8,0.05],[1.2,1.2,0.05],[0.8,1.2,0.05]];
  const verts = [...O, ...T, ...I, ...P];
  const faces = [];
  const tri = (a, b, c) => faces.push([a, b, c]);
  const quad = (a, b, c, d) => { tri(a, b, c); tri(a, c, d); };
  quad(0, 3, 2, 1);
  quad(0, 1, 5, 4); quad(1, 2, 6, 5); quad(2, 3, 7, 6); quad(3, 0, 4, 7);
  quad(4, 5, 9, 8); quad(5, 6, 10, 9); quad(6, 7, 11, 10); quad(7, 4, 8, 11);
  quad(8, 9, 13, 12); quad(9, 10, 14, 13); quad(10, 11, 15, 14); quad(11, 8, 12, 15);
  quad(12, 13, 14, 15);
  addMesh("Pocket", "pocket", verts, faces);
} else if (mode === "open") {
  addMesh("Open", "open", boxVerts(0, 4, 0, 5, 0, 6), BOX_FACES.slice(0, 5));
} else if (mode === "sym_ok") {
  addBox("Sym", "sym", -2, 2, -3, 3, 0, 6);
} else if (mode === "naming_bad") {
  addBox("DupA", "dup", 0, 2, 0, 2, 0, 2);
  addBox("DupB", "dup", 3, 5, 0, 2, 0, 2);
  addBox("NoId", null, 6, 8, 0, 2, 0, 2);
  addBox("Numeric", 123, 9, 11, 0, 2, 0, 2);
} else if (mode === "empty_parent") {
  const root = D.objects.new("RootEmpty", null);
  C.scene.collection.objects.link(root);
  const child = addBox("Child", "child", 0, 2, 0, 2, 0, 2);
  child.parent = root;
  // RootEmpty intentionally has no bk_id to exercise missing ancestor naming.
} else if (mode === "transform_bad") {
  const zero = addBox("ZeroScale", "zero", 0, 2, 0, 2, 0, 2);
  zero.scale = [0, 1, 1];
  const mirror = addBox("MirrorScale", "mirror", 4, 6, 0, 2, 0, 2);
  mirror.scale = [-1, 1, 1];
  const uniform = addBox("NonUniform", "nonuniform", 8, 10, 0, 2, 0, 2);
  uniform.scale = [2, 1, 1];
} else if (mode === "textures") {
  const part = addBox("Textured", "textured", 0, 4, 0, 5, 0, 6);
  const mat = D.materials.new("TexMat");
  mat.use_nodes = true;
  const nt = mat.node_tree;
  const bsdf = nt.nodes.get("Principled BSDF");
  const tex = nt.nodes.new("ShaderNodeTexImage");
  let image = null;
  if (params.image) {
    image = D.images.load(params.image);
  } else if (params.bad_path) {
    try { image = D.images.load(params.bad_path); } catch (err) { image = null; }
    if (!image) {
      image = D.images.new("bad.png", 4, 4);
      image.source = "FILE";
      image.filepath = params.bad_path;
    }
  }
  if (image) tex.image = image;
  nt.links.new(tex.outputs.get("Color"), bsdf.inputs.get("Base Color"));
  part.data.materials.append(mat);
} else {
  throw new Error("unknown scene fixture mode: " + String(mode));
}
C.view_layer.update();
return { mode: mode, objects: C.scene.objects.length };
JS

# ---------------------------------------------------------------------------
# Binary STL and PNG fixtures (Python stdlib only)
# ---------------------------------------------------------------------------

python3 - "$FIX" <<'PY'
import math, os, struct, sys, zlib

out = sys.argv[1]

def vol6(tris):
    total = 0.0
    for (a, b, c) in tris:
        total += (a[0] * (b[1] * c[2] - b[2] * c[1]) +
                  a[1] * (b[2] * c[0] - b[0] * c[2]) +
                  a[2] * (b[0] * c[1] - b[1] * c[0]))
    return total

def box_tris(x0, x1, y0, y1, z0, z1):
    b0 = (x0, y0, z0); b1 = (x1, y0, z0); b2 = (x1, y1, z0); b3 = (x0, y1, z0)
    t0 = (x0, y0, z1); t1 = (x1, y0, z1); t2 = (x1, y1, z1); t3 = (x0, y1, z1)
    ts = []
    def quad(a, b, c, d):
        ts.append((a, b, c)); ts.append((a, c, d))
    quad(b0, b3, b2, b1)
    quad(t0, t1, t2, t3)
    quad(b0, b1, t1, t0)
    quad(b1, b2, t2, t1)
    quad(b2, b3, t3, t2)
    quad(b3, b0, t0, t3)
    return ts

def wedge_tris(t0=0.4, slope=0.3, size=8.0):
    A = (0.0, 0.0, 0.0); B = (size, 0.0, 0.0)
    C = (size, size, 0.0); D = (0.0, size, 0.0)
    E = (0.0, 0.0, t0)
    F = (size, 0.0, t0 + slope * size)
    G = (size, size, t0 + slope * size)
    H = (0.0, size, t0)
    ts = []
    def quad(a, b, c, d):
        ts.append((a, b, c)); ts.append((a, c, d))
    quad(A, D, C, B)
    quad(E, F, G, H)
    quad(A, B, F, E)
    quad(B, C, G, F)
    quad(C, D, H, G)
    quad(D, A, E, H)
    return ts

def pocket_tris():
    O = [(0,0,0),(20,0,0),(20,20,0),(0,20,0)]
    T = [(0,0,10),(20,0,10),(20,20,10),(0,20,10)]
    I = [(8,8,10),(12,8,10),(12,12,10),(8,12,10)]
    P = [(8,8,0.5),(12,8,0.5),(12,12,0.5),(8,12,0.5)]
    ts = []
    def tri(a, b, c): ts.append((a, b, c))
    def quad(a, b, c, d): tri(a, b, c); tri(a, c, d)
    quad(O[0], O[3], O[2], O[1])
    quad(O[0], O[1], T[1], T[0])
    quad(O[1], O[2], T[2], T[1])
    quad(O[2], O[3], T[3], T[2])
    quad(O[3], O[0], T[0], T[3])
    quad(T[0], T[1], I[1], I[0])
    quad(T[1], T[2], I[2], I[1])
    quad(T[2], T[3], I[3], I[2])
    quad(T[3], T[0], I[0], I[3])
    quad(I[0], I[1], P[1], P[0])
    quad(I[1], I[2], P[2], P[1])
    quad(I[2], I[3], P[3], P[2])
    quad(I[3], I[0], P[0], P[3])
    quad(P[0], P[1], P[2], P[3])
    return ts

def write_stl(name, tris, positive=True):
    path = os.path.join(out, name)
    v6 = vol6(tris)
    if positive and v6 <= 0:
        raise SystemExit("fixture %s has non-positive volume %r" % (name, v6))
    with open(path, "wb") as f:
        header = b"baku-kit validation fixture"
        f.write(header + b"\x00" * (80 - len(header)))
        f.write(struct.pack("<I", len(tris)))
        for (a, b, c) in tris:
            ux, uy, uz = b[0] - a[0], b[1] - a[1], b[2] - a[2]
            vx, vy, vz = c[0] - a[0], c[1] - a[1], c[2] - a[2]
            nx = uy * vz - uz * vy
            ny = uz * vx - ux * vz
            nz = ux * vy - uy * vx
            n = math.sqrt(nx * nx + ny * ny + nz * nz) or 1.0
            f.write(struct.pack("<12fH", nx / n, ny / n, nz / n,
                                a[0], a[1], a[2], b[0], b[1], b[2],
                                c[0], c[1], c[2], 0))

def flip(ts):
    return [(a, c, b) for (a, b, c) in ts]

def subdivide_each(ts):
    out_ts = []
    def mid(a, b):
        return tuple((a[i] + b[i]) / 2 for i in range(3))
    for (a, b, c) in ts:
        ab, bc, ca = mid(a, b), mid(b, c), mid(c, a)
        out_ts += [(a, ab, ca), (ab, b, bc), (ca, bc, c), (ab, bc, ca)]
    return out_ts

write_stl("box_20x30x40.stl", box_tris(0, 20, 0, 30, 0, 40))
write_stl("plate_0.4.stl", box_tris(0, 10, 0, 10, 0, 0.4))
write_stl("plate_0.99.stl", box_tris(0, 10, 0, 10, 0, 0.99))
write_stl("plate_1.00.stl", box_tris(0, 10, 0, 10, 0, 1.00))
write_stl("plate_1.01.stl", box_tris(0, 10, 0, 10, 0, 1.01))
write_stl("wedge_0.4.stl", wedge_tris(0.4, 0.3, 8.0))
write_stl("wedge_0.99.stl", wedge_tris(0.99, 0.3, 8.0))
write_stl("wedge_1.00.stl", wedge_tris(1.00, 0.3, 8.0))
write_stl("wedge_1.01.stl", wedge_tris(1.01, 0.3, 8.0))
write_stl("wedge_subdiv.stl", subdivide_each(wedge_tris(0.4, 0.3, 8.0)))
write_stl("pocket_thin.stl", pocket_tris())
write_stl("open_box.stl", box_tris(0, 10, 0, 10, 0, 10)[:-2])
write_stl("flipped_box.stl", flip(box_tris(0, 10, 0, 10, 0, 10)), positive=False)
write_stl("flipped_wedge.stl", flip(wedge_tris(0.4, 0.3, 8.0)), positive=False)
write_stl("narrow_gap.stl", box_tris(0, 2, 0, 2, 0, 2) + box_tris(2.5, 4.5, 0, 2, 0, 2))
write_stl("overlap_boxes.stl", box_tris(0, 4, 0, 4, 0, 4) + box_tris(2, 6, 0, 4, 0, 4))

ts = box_tris(0, 10, 0, 10, 0, 10)
a, b, c = ts[0]
ts[0] = (a, b, (a[0] + (b[0] - a[0]) * 2,
                a[1] + (b[1] - a[1]) * 2,
                a[2] + (b[2] - a[2]) * 2))
write_stl("degenerate_box.stl", ts, positive=False)
with open(os.path.join(out, "empty.stl"), "wb") as f:
    f.write(b"empty" + b"\x00" * 75 + struct.pack("<I", 0))
raw = open(os.path.join(out, "box_20x30x40.stl"), "rb").read()
with open(os.path.join(out, "truncated.stl"), "wb") as f:
    f.write(raw[:-5])

# Minimal valid RGB PNG (64x32) for texture checks; no ImageMagick required.
def write_png(path, w, h):
    def chunk(kind, data):
        return (struct.pack(">I", len(data)) + kind + data +
                struct.pack(">I", zlib.crc32(kind + data) & 0xffffffff))
    raw_rows = b"".join(b"\x00" + bytes([20, 80, 200]) * w for _ in range(h))
    png = (b"\x89PNG\r\n\x1a\n" +
           chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) +
           chunk(b"IDAT", zlib.compress(raw_rows)) +
           chunk(b"IEND", b""))
    with open(path, "wb") as f:
        f.write(png)

write_png(os.path.join(out, "tex_ok.png"), 64, 32)
with open(os.path.join(out, "tex_bad.png"), "wb") as f:
    f.write(b"not a png")
PY

# Helpers ------------------------------------------------------------------

run_scene_setup() {
  local session="$1" mode="$2" extra="${3:-{\}}"
  local params
  params=$(jq -nc --arg m "$mode" --argjson e "$extra" '{mode:$m} + $e')
  reset_session "$session"
  if ! ba --session "$session" script.run --path "$SCENE_SETUP" --params "$params" > "$OUT/setup.raw" 2> "$OUT/setup.err"; then
    printf 'scene setup failed (%s):\n' "$mode" >&2
    cat "$OUT/setup.raw" >&2 || true
    cat "$OUT/setup.err" >&2 || true
    exit 1
  fi
  if ! jq -e '.truncated == false and (.result | type) == "object"' "$OUT/setup.raw" >/dev/null; then
    printf 'scene setup returned invalid result (%s)\n' "$mode" >&2
    head -c 2000 "$OUT/setup.raw" >&2 || true
    exit 1
  fi
}

run_validation() {
  local session="$1" params="$2" out="$3"
  if ! ba --session "$session" script.run --path "$VALIDATION" --params "$params" > "$out.raw" 2> "$out.err"; then
    printf 'validation script failed: %s\n' "$params" >&2
    head -c 3000 "$out.raw" >&2 || true
    head -c 2000 "$out.err" >&2 || true
    exit 1
  fi
  if ! jq -e '.truncated == false and (.result | type) == "object"' "$out.raw" >/dev/null; then
    printf 'validation returned invalid or truncated result: %s\n' "$params" >&2
    head -c 2000 "$out.raw" >&2 || true
    exit 1
  fi
  jq '.result' "$out.raw" > "$out"
}

run_stl() {
  local session="$1" out="$2" file="$3" extra="${4:-{\}}" mode="${5:-hash}"
  local sha params
  sha=$(sha256sum "$FIX/$file" | awk '{print $1}')
  case "$mode" in
    hash)
      params=$(jq -nc --arg p "$file" --arg s "$sha" --argjson e "$extra" '{op:"print_wall_thickness",path:$p,sha256:$s} + $e')
      ;;
    upper)
      params=$(jq -nc --arg p "$file" --arg s "${sha^^}" --argjson e "$extra" '{op:"print_wall_thickness",path:$p,sha256:$s} + $e')
      ;;
    omit)
      params=$(jq -nc --arg p "$file" --argjson e "$extra" '{op:"print_wall_thickness",path:$p} + $e')
      ;;
    bad)
      params=$(jq -nc --arg p "$file" --arg s "0000000000000000000000000000000000000000000000000000000000000000" --argjson e "$extra" '{op:"print_wall_thickness",path:$p,sha256:$s} + $e')
      ;;
    *)
      echo "unknown run_stl mode: $mode" >&2; exit 1
      ;;
  esac
  if ! ba --session "$session" script.run --root "$FIX" --path "$VALIDATION" --params "$params" > "$out.raw" 2> "$out.err"; then
    printf 'STL validation failed: %s\n' "$file" >&2
    head -c 3000 "$out.raw" >&2 || true
    head -c 2000 "$out.err" >&2 || true
    exit 1
  fi
  if ! jq -e '.truncated == false and (.result | type) == "object"' "$out.raw" >/dev/null; then
    printf 'STL validation returned invalid result: %s\n' "$file" >&2
    head -c 2000 "$out.raw" >&2 || true
    exit 1
  fi
  jq '.result' "$out.raw" > "$out"
}

reset_session "$S_STL"
STL_BEFORE=$(sha256sum "$FIX/wedge_0.4.stl" | awk '{print $1}')

# ---------------------------------------------------------------------------
# 1. Isolated print STL wall-thickness entry
# ---------------------------------------------------------------------------

log "1. Decisive wedge and near-edge sampling"
run_stl "$S_STL" "$OUT/wedge_0_4.json" wedge_0.4.stl
run_stl "$S_STL" "$OUT/wedge_0_99.json" wedge_0.99.stl
run_stl "$S_STL" "$OUT/wedge_1_00.json" wedge_1.00.stl
run_stl "$S_STL" "$OUT/wedge_1_01.json" wedge_1.01.stl
run_stl "$S_STL" "$OUT/wedge_subdiv.json" wedge_subdiv.stl
run_stl "$S_STL" "$OUT/pocket_thin.json" pocket_thin.stl
run_stl "$S_STL" "$OUT/box.json" box_20x30x40.stl
run_stl "$S_STL" "$OUT/plate_0_4.json" plate_0.4.stl
run_stl "$S_STL" "$OUT/plate_0_99.json" plate_0.99.stl
run_stl "$S_STL" "$OUT/plate_1_00.json" plate_1.00.stl
run_stl "$S_STL" "$OUT/plate_1_01.json" plate_1.01.stl

python3 - "$OUT" "$FIX" <<'PY'
import hashlib, json, os, sys
out, fix = sys.argv[1], sys.argv[2]
def load(name):
    with open(os.path.join(out, name)) as f: return json.load(f)
def near(a, b, tol): return abs(a - b) <= tol
def sha(name):
    return hashlib.sha256(open(os.path.join(fix, name), "rb").read()).hexdigest()
def check(doc, expected):
    assert doc["ok"] is True and doc["op"] == "print_wall_thickness"
    assert doc["read_only"] is True and doc["changed"] is False
    assert doc["passed"] is (expected == "pass")
    rec = doc["checks"][0]
    assert rec["status"] == expected
    ev = rec["evidence"]
    assert ev["stl_sha256"] == sha(ev["stl_path"])
    assert "missing" in ev and "skipped" in ev and "warnings" in ev
    return ev

w04 = check(load("wedge_0_4.json"), "fail")
assert near(w04["min_sampled_wall_mm"], 0.4, 0.01)
assert w04["coverage_ratio"] == 1.0
assert w04["sampled_triangles"] == 12 and w04["total_triangles"] == 12
assert w04["thinnest_face_index"] == 0 and w04["thinnest_face_number"] == 1
assert w04["thinnest_point_mm"][0] < 0.05 and w04["thinnest_point_mm"][2] < 0.02
assert near(w04["thinnest_normal"][2], -1.0, 1e-6)
assert 0.0 < w04["valid_ray_ratio"] < 1.0
assert w04["unresolved_rays"] == w04["unresolved"]["rays"] > 0
assert w04["unresolved_triangles"] == 0 and w04["missing"] == []
assert w04["degenerate_triangles"] == 0 and w04["boundary_edges"] == 0
assert w04["self_intersections"] == 0 and w04["closed_manifold"] is True
assert w04["global_lower_bound"] is False and "sampled" in w04["interpretation"].lower()
assert w04["deterministic"] is True and w04["seed"] == 0
assert w04["method"] == "deterministic_near_edge_adaptive_grid_inward_ray_v1"
assert w04["threshold_mm"] == 1.0 and w04["coverage_required"] == 1.0
assert w04["tolerance"] == w04["tolerance_mm"] > 0
for k in ("min_sampled_wall_mm", "threshold_mm", "coverage_ratio", "sampled_triangles",
          "total_triangles", "method", "seed", "tolerance", "stl_sha256",
          "valid_ray_ratio", "unresolved_rays", "unresolved_triangles",
          "thinnest_point_mm", "thinnest_normal", "thinnest_face_index"):
    assert k in w04, k

w099 = check(load("wedge_0_99.json"), "fail")
w100 = check(load("wedge_1_00.json"), "pass")
w101 = check(load("wedge_1_01.json"), "pass")
assert w099["min_sampled_wall_mm"] < 1.0 - 1e-4
assert near(w100["min_sampled_wall_mm"], 1.0, 0.002)
assert w101["min_sampled_wall_mm"] > 1.0
assert w099["coverage_ratio"] == 1.0 and w100["coverage_ratio"] == 1.0 and w101["coverage_ratio"] == 1.0

sub = check(load("wedge_subdiv.json"), "fail")
assert sub["total_triangles"] == 48 and sub["sampled_triangles"] == 48
assert sub["coverage_ratio"] == 1.0 and near(sub["min_sampled_wall_mm"], 0.4, 0.01)
assert sub["self_intersections"] == 0

pocket = check(load("pocket_thin.json"), "fail")
assert near(pocket["min_sampled_wall_mm"], 0.5, 0.005)
assert pocket["coverage_ratio"] == 1.0 and pocket["sampled_triangles"] == 28
px, py, pz = pocket["thinnest_point_mm"]
assert 7.5 < px < 12.5 and 7.5 < py < 12.5 and pz < 0.6, (px, py, pz)

box = check(load("box.json"), "pass")
assert near(box["min_sampled_wall_mm"], 20.0, 0.01)
assert box["coverage_ratio"] == 1.0 and box["sampled_triangles"] == 12
for name, expected, expected_min in (
    ("plate_0_4.json", "fail", 0.4),
    ("plate_0_99.json", "fail", 0.99),
    ("plate_1_00.json", "pass", 1.0),
    ("plate_1_01.json", "pass", 1.01),
):
    ev = check(load(name), expected)
    assert near(ev["min_sampled_wall_mm"], expected_min, 0.002), (name, ev["min_sampled_wall_mm"])
    assert ev["coverage_ratio"] == 1.0

print("ok: wedge 12/12 near-edge detection, 0.99/1.00/1.01 boundaries, retriangulation, pocket, boxes")
PY

log "2. Missed, degenerate, open, flipped, self-intersecting, narrow-gap and boundary controls"
run_stl "$S_STL" "$OUT/open_box.json" open_box.stl
run_stl "$S_STL" "$OUT/degenerate.json" degenerate_box.stl
run_stl "$S_STL" "$OUT/empty.json" empty.stl
run_stl "$S_STL" "$OUT/flipped_box.json" flipped_box.stl
run_stl "$S_STL" "$OUT/flipped_wedge.json" flipped_wedge.stl
run_stl "$S_STL" "$OUT/overlap_boxes.json" overlap_boxes.stl
run_stl "$S_STL" "$OUT/narrow_gap.json" narrow_gap.stl
run_stl "$S_STL" "$OUT/truncated.json" truncated.stl
run_stl "$S_STL" "$OUT/wedge_upper.json" wedge_1.00.stl '{}' upper
run_stl "$S_STL" "$OUT/wedge_omit.json" wedge_1.00.stl '{}' omit
run_stl "$S_STL" "$OUT/sha_bad.json" box_20x30x40.stl '{}' bad
run_stl "$S_STL" "$OUT/abs_path.json" wedge_1.00.stl "{\"path\":\"$FIX/wedge_1.00.stl\"}"
BAKU_GPU=0 "$BA" --runtime-dir "$RT" --session "$S_STL" script.run --root "$FIX" --path "$VALIDATION" \
  --params '{"op":"print_wall_thickness","path":"no_such.stl"}' > "$OUT/missing_raw.raw" 2>/dev/null || true
jq '.result' "$OUT/missing_raw.raw" > "$OUT/missing_file.json"
BAKU_GPU=0 "$BA" --runtime-dir "$RT" --session "$S_STL" script.run --root "$FIX" --path "$VALIDATION" \
  --params '{"op":"print_wall_thickness","path":"box_20x30x40.stl","unknown_option":1}' > "$OUT/unknown_raw.raw" 2>/dev/null || true
jq '.result' "$OUT/unknown_raw.raw" > "$OUT/unknown_option.json"

python3 - "$OUT" "$FIX" <<'PY'
import hashlib, json, os, sys
out, fix = sys.argv[1], sys.argv[2]
def load(name):
    with open(os.path.join(out, name)) as f: return json.load(f)
def sha(name):
    return hashlib.sha256(open(os.path.join(fix, name), "rb").read()).hexdigest()
def ev_pass(name):
    doc = load(name)
    assert doc["ok"] is True and doc["passed"] is True and doc["checks"][0]["status"] == "pass", name
    return doc["checks"][0]["evidence"]
def ev_fail(name):
    doc = load(name)
    assert doc["ok"] is True and doc["passed"] is False and doc["checks"][0]["status"] == "fail", name
    return doc["checks"][0]["evidence"]

open_box = ev_fail("open_box.json")
assert open_box["total_triangles"] == 10 and open_box["sampled_triangles"] == 8
assert abs(open_box["coverage_ratio"] - 0.8) < 1e-12
assert open_box["missing_count"] == 2 and len(open_box["missing"]) >= 1
assert open_box["boundary_edges"] > 0 and open_box["non_manifold_edges"] > 0
assert open_box["closed_manifold"] is False
assert open_box["min_sampled_wall_mm"] is not None

deg = ev_fail("degenerate.json")
assert deg["total_triangles"] == 12 and deg["sampled_triangles"] < 12
assert deg["degenerate_triangles"] == 1
assert deg["coverage_ratio"] < 1.0 and deg["missing_count"] >= 1
assert any(m["reason"] == "degenerate" for m in deg["missing"])

empty = ev_fail("empty.json")
assert empty["total_triangles"] == 0 and empty["sampled_triangles"] == 0
assert empty["coverage_ratio"] == 0 and empty["min_sampled_wall_mm"] is None
assert len(empty["skipped"]) >= 1

for name in ("flipped_box.json", "flipped_wedge.json"):
    flip = ev_fail(name)
    assert flip["orientation"] == "inward" and flip["signed_volume_mm3"] < 0
    assert flip["closed_manifold"] is False
    assert flip["sampled_triangles"] == 0 and flip["coverage_ratio"] == 0
    assert flip["min_sampled_wall_mm"] is None

overlap = ev_fail("overlap_boxes.json")
assert overlap["self_intersections"] > 0
assert overlap["self_intersection_check_complete"] is True
assert overlap["total_triangles"] == 24

gap = ev_pass("narrow_gap.json")
assert abs(gap["min_sampled_wall_mm"] - 2.0) < 0.01
assert gap["min_sampled_wall_mm"] > 1.0
assert gap["coverage_ratio"] == 1.0 and gap["sampled_triangles"] == 24
assert gap["self_intersections"] == 0

trunc = load("truncated.json")
assert trunc["ok"] is False and trunc["error"]["code"] == "INVALID_STL"
assert trunc["error"]["details"]["actual_bytes"] == 679
assert trunc["error"]["details"]["expected_bytes"] == 684

up = load("wedge_upper.json")
assert up["ok"] is True and up["passed"] is True
assert up["checks"][0]["evidence"]["stl_sha256"] == sha("wedge_1.00.stl")
assert up["checks"][0]["evidence"]["input_sha256_match"] is True

omit = load("wedge_omit.json")
assert omit["ok"] is True and omit["passed"] is True
assert omit["checks"][0]["evidence"]["stl_sha256"] == sha("wedge_1.00.stl")
assert omit["checks"][0]["evidence"]["input_sha256_match"] is None

bad = load("sha_bad.json")
assert bad["ok"] is False and bad["error"]["code"] == "STL_SHA256_MISMATCH"
assert bad["error"]["details"]["actual_sha256"] == sha("box_20x30x40.stl")
assert bad["error"]["details"]["stl_bytes"] == 684

miss = load("missing_file.json")
assert miss["ok"] is False and miss["error"]["code"] == "STL_READ_FAILED"

absdoc = load("abs_path.json")
assert absdoc["ok"] is True and absdoc["passed"] is True
assert absdoc["checks"][0]["evidence"]["stl_path"] == os.path.join(fix, "wedge_1.00.stl")

unk = load("unknown_option.json")
assert unk["ok"] is False and unk["error"]["code"] == "INVALID_PARAMS"
print("ok: open/degenerate/empty/flipped/self-intersection/narrow-gap controls and SHA binding")
PY
STL_AFTER=$(sha256sum "$FIX/wedge_0.4.stl" | awk '{print $1}')
[[ "$STL_BEFORE" == "$STL_AFTER" ]] || fail "STL fixture bytes changed during print_wall_thickness"
log "ok: STL fixture bytes remained unchanged"

# ---------------------------------------------------------------------------
# 3. Read-only scene checks: centimeter fixture, contact, intersections,
#    open face, local thin point, previews and snapshot immutability
# ---------------------------------------------------------------------------

log "3. Centimeter pair fixture: intersections, clearance, wall thickness, validate, previews"
run_scene_setup "$S_SCENE" pair
ba --session "$S_SCENE" snapshot.save --name before >/dev/null
run_validation "$S_SCENE" '{"op":"intersections"}' "$OUT/pair_intersections.json"
run_validation "$S_SCENE" '{"op":"clearance"}' "$OUT/pair_clearance.json"
run_validation "$S_SCENE" '{"op":"clearance","min_gap_m":0.003}' "$OUT/pair_clearance_fail.json"
run_validation "$S_SCENE" '{"op":"intersections","part":"box-a","against":"box-b"}' "$OUT/pair_intersections_pair.json"
run_validation "$S_SCENE" '{"op":"clearance","part":"box-a","against":"box-b","min_gap_m":0.003}' "$OUT/pair_clearance_pair_fail.json"
run_validation "$S_SCENE" '{"op":"wall_thickness"}' "$OUT/pair_wall.json"
run_validation "$S_SCENE" '{"op":"wall_thickness","part":"box-a"}' "$OUT/pair_wall_part.json"
run_validation "$S_SCENE" '{"op":"validate","rules":["intersections","clearance","wall_thickness","naming","transforms"]}' "$OUT/pair_validate_subset.json"
run_validation "$S_SCENE" '{"op":"validate"}' "$OUT/pair_validate_all.json"
run_validation "$S_SCENE" '{"op":"preview_repair","part":"box-a","repair":{"kind":"translate","translate":[-0.001,0,0]}}' "$OUT/pair_preview_translate.json"
run_validation "$S_SCENE" '{"op":"preview_repair","part":"box-a","repair":{"kind":"assign_id","new_id":"box-b"}}' "$OUT/pair_preview_assign_conflict.json"
run_validation "$S_SCENE" '{"op":"preview_repair","part":"box-a","repair":{"kind":"assign_id","new_id":"box-c"}}' "$OUT/pair_preview_assign_ok.json"
run_validation "$S_SCENE" '{"op":"preview_repair","part":"box-b","repair":{"kind":"remove"}}' "$OUT/pair_preview_remove.json"
run_validation "$S_SCENE" '{"op":"wall_thickness","part":123}' "$OUT/pair_err_numeric_part.json"
run_validation "$S_SCENE" '{"op":"wall_thickness","part":"missing-id"}' "$OUT/pair_err_missing_part.json"
run_validation "$S_SCENE" '{"op":"clearance","part":"box-a","against":"box-a"}' "$OUT/pair_err_same_pair.json"
run_stl "$S_SCENE" "$OUT/pair_stl_readonly.json" wedge_0.4.stl
ba --session "$S_SCENE" snapshot.diff --name before > "$OUT/pair_snapshot_diff.json"

python3 - "$OUT" <<'PY'
import json, os, sys
out = sys.argv[1]
def load(name):
    with open(os.path.join(out, name)) as f: return json.load(f)
def near(a, b, tol): return abs(a - b) <= tol

inter = load("pair_intersections.json")
assert inter["ok"] is True and inter["passed"] is True and inter["changed"] is False
assert inter["read_only"] is True and inter["op"] == "intersections"
assert inter["checks"][0]["rule"] == "validation.intersections"
assert inter["checks"][0]["status"] == "pass"
ev = inter["result"]
assert ev["pairs_total"] == 1 and ev["pairs_checked"] == 1 and ev["coverage_ratio"] == 1.0
assert ev["coverage_requirement_met"] is True
assert ev["overlapping_pairs"] == 0 and ev["missing"] == [] and ev["skipped"] == []
assert inter["checks"][0]["measured"] == 0

pair = load("pair_intersections_pair.json")
assert pair["ok"] is True and pair["passed"] is True
assert pair["checks"][0]["part"] == "box-a" and pair["result"]["pairs_total"] == 1

clr = load("pair_clearance.json")
assert clr["ok"] is True and clr["passed"] is True
assert clr["checks"][0]["rule"] == "validation.clearance"
assert near(clr["checks"][0]["measured"], 0.002, 2e-4), clr["checks"][0]["measured"]
assert clr["checks"][0]["threshold"] == 0 and clr["checks"][0]["unit"] == "m"
ev = clr["result"]
assert near(ev["min_gap_m"], 0.002, 2e-4)
assert near(ev["pairs"][0]["gap_mm"], 2.0, 0.2)
assert near(ev["pairs"][0]["signed_distance_m"], 0.002, 2e-4)
assert ev["pairs"][0]["location"]["space"] == "world_m"
assert near(ev["pairs"][0]["location"]["closest_a_m"][0], 0.02, 2e-4)
assert near(ev["pairs"][0]["location"]["closest_b_m"][0], 0.022, 2e-4)
assert ev["coverage_ratio"] == 1.0 and ev["violations"] == [] and ev["warnings"] == []

clf = load("pair_clearance_fail.json")
assert clf["ok"] is True and clf["passed"] is False
assert clf["checks"][0]["status"] == "fail" and clf["checks"][0]["threshold"] == 0.003
assert len(clf["result"]["violations"]) == 1
assert clf["checks"][0]["location"] is not None
assert near(clf["result"]["violations"][0]["signed_distance_m"], 0.002, 2e-4)

clpf = load("pair_clearance_pair_fail.json")
assert clpf["passed"] is False and clpf["result"]["pairs_total"] == 1
assert len(clpf["result"]["violations"]) == 1

wall = load("pair_wall.json")
assert wall["ok"] is True and wall["passed"] is True
assert wall["checks"][0]["rule"] == "validation.wall_thickness"
assert wall["checks"][0]["unit"] == "m" and wall["checks"][0]["threshold"] == 0.001
ev = wall["result"]
assert near(ev["min_sampled_wall_m"], 0.04, 1e-4), ev["min_sampled_wall_m"]
assert not near(ev["min_sampled_wall_m"], 4.0, 0.1)
assert ev["coverage_ratio"] == 1.0 and ev["sampled_triangles"] == 24 and ev["total_triangles"] == 24
assert ev["sampled_triangles"] == ev["total_triangles"]
assert ev["coverage_requirement_met"] is True and ev["threshold_met"] is True
assert ev["method"] == "deterministic_near_edge_adaptive_grid_inward_ray_v1"
assert ev["deterministic"] is True and ev["seed"] == 0
assert ev["tolerance_m"] > 0 and ev["global_lower_bound"] is False
assert "not a global lower bound" in ev["interpretation"]
assert ev["parts_total"] == 2 and ev["parts_evaluated"] == 2 and ev["skipped"] == []
assert len(ev["parts"]) == 2 and all(p["coverage_requirement_met"] for p in ev["parts"])
assert ev["thinnest"]["thickness_m"] < 0.041
assert wall["checks"][0]["location"]["space"] == "world_m"
assert wall["coverage"]["ratio"] == 1.0 and wall["coverage"]["requirement_met"] is True
assert ev["missing"] == [] and wall["missing"] == [] and wall["skipped"] == []

wp = load("pair_wall_part.json")
assert wp["ok"] is True and wp["passed"] is True
assert wp["checks"][0]["part"] == "box-a"
assert wp["result"]["total_triangles"] == 12 and wp["result"]["sampled_triangles"] == 12
assert wp["result"]["coverage_ratio"] == 1.0 and len(wp["result"]["parts"]) == 1
assert near(wp["result"]["min_sampled_wall_m"], 0.04, 1e-4)

sub = load("pair_validate_subset.json")
assert sub["ok"] is True and sub["passed"] is True and sub["op"] == "validate"
assert sub["rules"] == ["intersections","clearance","wall_thickness","naming","transforms"]
assert sub["counts"] == {"total":5,"pass":5,"fail":0,"skipped":0}
assert len(sub["checks"]) == 5 and all(c["status"] == "pass" for c in sub["checks"])
assert set(sub["coverage"].keys()) == set(sub["rules"])

allv = load("pair_validate_all.json")
assert allv["ok"] is True and allv["passed"] is False
assert allv["counts"]["total"] == 8
assert allv["counts"]["pass"] == 5 and allv["counts"]["fail"] == 1 and allv["counts"]["skipped"] == 2
by_rule = {c["rule"]: c for c in allv["checks"]}
assert by_rule["validation.intersections"]["status"] == "pass"
assert by_rule["validation.clearance"]["status"] == "pass"
assert by_rule["validation.wall_thickness"]["status"] == "pass"
assert by_rule["validation.symmetry"]["status"] == "fail"
assert by_rule["validation.missing_textures"]["status"] == "skipped"
assert by_rule["validation.budgets"]["status"] == "skipped"
assert any(e.get("rule") == "validation.budgets" for e in allv["skipped"])
assert len(allv["results"]) == 8

tr = load("pair_preview_translate.json")
assert tr["ok"] is True and tr["op"] == "preview_repair"
assert tr["changed"] is False and tr["isolated"] is True and tr["applied_to_live"] is False
assert tr["checks"] == []
ev = tr["result"]
assert ev["method"] == "world_aabb_conservative_preview" and ev["exact"] is False
assert near(ev["before"]["bounds_m"]["min"][0], -0.02, 2e-4)
assert near(ev["before"]["bounds_m"]["max"][0], 0.02, 2e-4)
assert near(ev["after"]["bounds_m"]["min"][0], -0.021, 2e-4)
assert near(ev["after"]["bounds_m"]["max"][0], 0.019, 2e-4)
assert near(ev["after_min_aabb_gap_m"], 0.003, 2e-4)
assert ev["before_aabb_overlap_count"] == 0 and ev["after_aabb_overlap_count"] == 0
assert len(ev["warnings"]) == 1 and ev["warnings"][0]["kind"] == "aabb_preview_only"

ac = load("pair_preview_assign_conflict.json")
assert ac["ok"] is True and ac["result"]["after"]["would_pass_naming"] is False
assert len(ac["result"]["after"]["object_conflicts"]) == 1
ao = load("pair_preview_assign_ok.json")
assert ao["ok"] is True and ao["result"]["after"]["would_pass_naming"] is True
assert ao["result"]["after"]["object_conflicts"] == []

rm = load("pair_preview_remove.json")
assert rm["ok"] is True and rm["result"]["before"]["mesh_parts"] == 2
assert rm["result"]["after"]["mesh_parts"] == 1
assert rm["result"]["after"]["removed_pair_count"] == 1
assert len(rm["result"]["before"]["removed_pairs"]) == 1
assert rm["result"]["before"]["removed_pairs"][0]["state"] == "NEAR_GAP"
assert any(s.get("reason") == "remaining_scene_rules_not_recomputed" for s in rm["result"]["skipped"])

for name, code in (("pair_err_numeric_part.json", "INVALID_PART"),
                   ("pair_err_missing_part.json", "TARGET_NOT_FOUND"),
                   ("pair_err_same_pair.json", "INVALID_PART")):
    err = load(name)
    assert err["ok"] is False and err["changed"] is False and err["read_only"] is True
    assert err["error"]["code"] == code, name
    assert err["error"]["message"] and err["error"]["hint"]

stl_scene = load("pair_stl_readonly.json")
assert stl_scene["ok"] is True and stl_scene["passed"] is False

diff = load("pair_snapshot_diff.json")
assert diff["summary"]["added"] == 0 and diff["summary"]["changed"] == 0 and diff["summary"]["removed"] == 0
assert diff["objects"]["added"] == [] and diff["objects"]["changed"] == [] and diff["objects"]["removed"] == []
print("ok: centimeter fixture, clearance/location, wall 40 mm, validate, isolated previews, snapshot unchanged")
PY

log "4. Contact, intersection, open face, local thin point, single-part skip"
run_scene_setup "$S_SCENE" contact
run_validation "$S_SCENE" '{"op":"intersections"}' "$OUT/contact_intersections.json"
run_validation "$S_SCENE" '{"op":"clearance"}' "$OUT/contact_clearance.json"
run_validation "$S_SCENE" '{"op":"clearance","min_gap_m":0.001}' "$OUT/contact_clearance_fail.json"
run_scene_setup "$S_SCENE" intersect
run_validation "$S_SCENE" '{"op":"intersections"}' "$OUT/intersect_intersections.json"
run_validation "$S_SCENE" '{"op":"clearance"}' "$OUT/intersect_clearance.json"
run_scene_setup "$S_SCENE" pocket
run_validation "$S_SCENE" '{"op":"wall_thickness","threshold_m":0.0008,"coverage_required":1}' "$OUT/pocket_fail.json"
run_validation "$S_SCENE" '{"op":"wall_thickness","threshold_m":0.0004,"coverage_required":1}' "$OUT/pocket_pass.json"
run_scene_setup "$S_SCENE" open
run_validation "$S_SCENE" '{"op":"wall_thickness"}' "$OUT/open_wall.json"
run_scene_setup "$S_SCENE" single
run_validation "$S_SCENE" '{"op":"intersections"}' "$OUT/single_intersections.json"
run_validation "$S_SCENE" '{"op":"clearance"}' "$OUT/single_clearance.json"
run_validation "$S_SCENE" '{"op":"wall_thickness"}' "$OUT/single_wall.json"

python3 - "$OUT" <<'PY'
import json, os, sys
out = sys.argv[1]
def load(name):
    with open(os.path.join(out, name)) as f: return json.load(f)
def near(a, b, tol): return abs(a - b) <= tol

ci = load("contact_intersections.json")
assert ci["ok"] is True and ci["passed"] is True and ci["checks"][0]["measured"] == 0
assert ci["result"]["overlapping_pairs"] == 0 and ci["result"]["contact_pairs"] == 1
cc = load("contact_clearance.json")
assert cc["ok"] is True and cc["passed"] is True
assert cc["checks"][0]["measured"] == 0 and cc["checks"][0]["status"] == "pass"
assert cc["result"]["contact_count"] == 1 and cc["result"]["contacts"][0]["state"] == "CONTACT"
assert len(cc["warnings"]) == 1 and cc["warnings"][0]["kind"] == "contact"
assert cc["result"]["violations"] == []
ccf = load("contact_clearance_fail.json")
assert ccf["passed"] is False and len(ccf["result"]["violations"]) == 1
assert ccf["result"]["violations"][0]["violation"] == "below_minimum_gap"

ii = load("intersect_intersections.json")
assert ii["passed"] is False and ii["checks"][0]["status"] == "fail"
assert ii["checks"][0]["measured"] == 1 and ii["result"]["overlapping_pairs"] == 1
assert ii["result"]["intersections"][0]["state"] == "INTERSECTING"
assert ii["result"]["intersections"][0]["location"] is not None
assert ii["checks"][0]["location"] is not None
ic = load("intersect_clearance.json")
assert ic["passed"] is False and ic["result"]["violations"]
assert ic["checks"][0]["measured"] < 0 and ic["checks"][0]["location"] is not None

pf = load("pocket_fail.json")
assert pf["ok"] is True and pf["passed"] is False
assert pf["checks"][0]["status"] == "fail"
ev = pf["result"]
assert near(ev["min_sampled_wall_m"], 0.0005, 5e-6), ev["min_sampled_wall_m"]
assert ev["coverage_ratio"] == 1.0 and ev["sampled_triangles"] == 28 and ev["total_triangles"] == 28
assert ev["missing"] == [] and ev["skipped"] == []
pt = ev["thinnest_point_m"]
assert 0.007 < pt[0] < 0.013 and 0.007 < pt[1] < 0.013 and pt[2] < 0.006, pt
pp = load("pocket_pass.json")
assert pp["ok"] is True and pp["passed"] is True
assert near(pp["result"]["min_sampled_wall_m"], 0.0005, 5e-6)
assert pp["result"]["coverage_ratio"] == 1.0
assert pp["checks"][0]["threshold"] == 0.0004 and pp["checks"][0]["status"] == "pass"

ow = load("open_wall.json")
assert ow["ok"] is True and ow["passed"] is False and ow["checks"][0]["status"] == "fail"
ev = ow["result"]
assert ev["total_triangles"] == 10 and ev["sampled_triangles"] == 8
assert near(ev["coverage_ratio"], 0.8, 1e-9)
assert ev["coverage_requirement_met"] is False and ev["missing_count"] == 2
assert len(ev["missing"]) >= 1 and len(ow["missing"]) >= 1
assert ev["boundary_edges"] > 0 and ev["topology_ok"] is False

si = load("single_intersections.json")
assert si["ok"] is True and si["passed"] is False and si["checks"][0]["status"] == "skipped"
assert si["result"]["pairs_total"] == 0 and any(s.get("reason") == "no_part_pairs" for s in si["skipped"])
sc = load("single_clearance.json")
assert sc["checks"][0]["status"] == "skipped" and sc["result"]["pairs_total"] == 0
sw = load("single_wall.json")
assert sw["ok"] is True and sw["passed"] is True
assert sw["result"]["total_triangles"] == 12 and sw["result"]["sampled_triangles"] == 12
print("ok: contact vs intersection, open face and local thin point, single-part skipped pairs")
PY

log "5. Remaining rules: symmetry, missing textures, naming, transforms, budgets"
run_scene_setup "$S_SCENE" sym_ok
run_validation "$S_SCENE" '{"op":"symmetry"}' "$OUT/sym_ok.json"
run_scene_setup "$S_SCENE" pair
run_validation "$S_SCENE" '{"op":"symmetry"}' "$OUT/sym_fail.json"
run_validation "$S_SCENE" '{"op":"symmetry","axis":"w"}' "$OUT/sym_bad_axis.json"
run_validation "$S_SCENE" '{"op":"clearance","near_gap_mm":0.1,"contact_mm":0.5}' "$OUT/clearance_bad_thresholds.json"
run_validation "$S_SCENE" '{"op":"naming"}' "$OUT/naming_ok.json"
run_scene_setup "$S_SCENE" naming_bad
run_validation "$S_SCENE" '{"op":"naming"}' "$OUT/naming_bad.json"
run_validation "$S_SCENE" '{"op":"wall_thickness","part":"dup"}' "$OUT/naming_dup_target.json"
run_scene_setup "$S_SCENE" empty_parent
run_validation "$S_SCENE" '{"op":"naming"}' "$OUT/naming_empty_parent.json"
run_scene_setup "$S_SCENE" transform_bad
run_validation "$S_SCENE" '{"op":"transforms"}' "$OUT/transforms_bad.json"
run_validation "$S_SCENE" '{"op":"transforms","part":"mirror"}' "$OUT/transforms_warn_only.json"
run_scene_setup "$S_SCENE" pair
run_validation "$S_SCENE" '{"op":"transforms"}' "$OUT/transforms_ok.json"
run_validation "$S_SCENE" '{"op":"missing_textures"}' "$OUT/textures_none.json"
run_scene_setup "$S_SCENE" textures "$(jq -nc --arg p "$FIX/tex_ok.png" '{image:$p}')"
run_validation "$S_SCENE" '{"op":"missing_textures"}' "$OUT/textures_ok.json"
run_validation "$S_SCENE" '{"op":"budgets","profile":"mobile","package_bytes":1000}' "$OUT/budget_mobile_ok.json"
run_validation "$S_SCENE" '{"op":"budgets","profile":"mobile","package_bytes":1000,"part":"textured"}' "$OUT/budget_mobile_part.json"
run_validation "$S_SCENE" '{"op":"budgets","profile":"mobile"}' "$OUT/budget_mobile_skip.json"
run_validation "$S_SCENE" '{"op":"budgets","profile":"mobile","package_bytes":999999999}' "$OUT/budget_mobile_bytes_fail.json"
run_validation "$S_SCENE" '{"op":"budgets","profile":"mobile","package_bytes":1000,"max_triangles":5}' "$OUT/budget_mobile_tri_fail.json"
run_validation "$S_SCENE" '{"op":"budgets","profile":"mobile","package_bytes":1000,"max_texture_px":32}' "$OUT/budget_mobile_tex_fail.json"
run_validation "$S_SCENE" '{"op":"budgets","profile":"game","package_bytes":1000}' "$OUT/budget_game_skip.json"
run_validation "$S_SCENE" '{"op":"budgets","profile":"print"}' "$OUT/budget_print_skip.json"
run_validation "$S_SCENE" '{"op":"budgets","profile":"film"}' "$OUT/budget_film_skip.json"
run_validation "$S_SCENE" '{"op":"budgets","profile":"product"}' "$OUT/budget_product_skip.json"
run_validation "$S_SCENE" '{"op":"budgets","profile":"unknown"}' "$OUT/budget_bad_profile.json"
run_scene_setup "$S_SCENE" textures "$(jq -nc --arg p "$FIX/tex_bad.png" '{bad_path:$p}')"
run_validation "$S_SCENE" '{"op":"missing_textures"}' "$OUT/textures_bad.json"
run_scene_setup "$S_SCENE" textures
run_validation "$S_SCENE" '{"op":"missing_textures"}' "$OUT/textures_empty_node.json"

python3 - "$OUT" <<'PY'
import json, os, sys
out = sys.argv[1]
def load(name):
    with open(os.path.join(out, name)) as f: return json.load(f)
def near(a, b, tol): return abs(a - b) <= tol

sym = load("sym_ok.json")
assert sym["ok"] is True and sym["passed"] is True
assert sym["checks"][0]["rule"] == "validation.symmetry" and sym["checks"][0]["measured"] == 0
ev = sym["result"]
assert ev["axis"] == "x" and ev["plane_offset_m"] == 0 and ev["tolerance_m"] > 0
assert ev["vertices_total"] == 8 and ev["vertices_checked"] == 8
assert ev["coverage_ratio"] == 1.0 and ev["coverage_requirement_met"] is True
assert ev["asymmetric_vertices"] == 0 and ev["missing"] == [] and ev["skipped"] == []
symf = load("sym_fail.json")
assert symf["passed"] is False and symf["checks"][0]["status"] == "fail"
assert symf["result"]["asymmetric_vertices"] > 0
assert len(symf["result"]["asymmetric_samples"]) >= 1
assert symf["checks"][0]["location"]["space"] == "world_m"
assert symf["result"]["coverage_requirement_met"] is True
bad_axis = load("sym_bad_axis.json")
assert bad_axis["ok"] is False and bad_axis["error"]["code"] == "INVALID_OPTION"
bad_gap = load("clearance_bad_thresholds.json")
assert bad_gap["ok"] is False and bad_gap["error"]["code"] == "INVALID_OPTION"

nok = load("naming_ok.json")
assert nok["passed"] is True and nok["checks"][0]["measured"] == 0
assert nok["result"]["errors"] == 0 and nok["result"]["coverage_ratio"] == 1.0
nb = load("naming_bad.json")
assert nb["ok"] is True and nb["passed"] is False and nb["checks"][0]["status"] == "fail"
assert nb["checks"][0]["measured"] == 3 and nb["result"]["errors"] == 3
kinds = {f["kind"] for f in nb["result"]["findings"]}
assert {"duplicate_bk_id", "missing_bk_id", "invalid_bk_id"} <= kinds, kinds
assert len(nb["result"]["missing"]) == 3 and nb["result"]["warning_count"] == 0
dup = load("naming_dup_target.json")
assert dup["ok"] is False and dup["error"]["code"] == "DUPLICATE_TARGET_ID"
ep = load("naming_empty_parent.json")
assert ep["passed"] is False
assert any(f["kind"] == "missing_bk_id" and f["type"] == "EMPTY" and f["object_name"] == "RootEmpty"
           for f in ep["result"]["findings"]), ep["result"]["findings"]

tb = load("transforms_bad.json")
assert tb["ok"] is True and tb["passed"] is False and tb["checks"][0]["status"] == "fail"
assert tb["checks"][0]["measured"] == 1 and tb["result"]["errors"] == 1
assert tb["result"]["warning_count"] == 2
tkinds = {f["kind"] for f in tb["result"]["findings"]}
assert {"zero_scale_or_singular_transform", "mirrored_transform", "non_uniform_scale"} <= tkinds
assert tb["checks"][0]["location"] is not None
tw = load("transforms_warn_only.json")
assert tw["ok"] is True and tw["passed"] is True
assert tw["checks"][0]["status"] == "pass" and tw["result"]["errors"] == 0
assert tw["result"]["warning_count"] == 1 and tw["warnings"][0]["kind"] == "mirrored_transform"
tok = load("transforms_ok.json")
assert tok["passed"] is True and tok["result"]["errors"] == 0 and tok["result"]["warnings"] == []
assert tok["result"]["part_objects_total"] == 2 and tok["result"]["coverage_ratio"] == 1.0

tn = load("textures_none.json")
assert tn["ok"] is True and tn["passed"] is False and tn["checks"][0]["status"] == "skipped"
assert tn["checks"][0]["measured"] == 0 and tn["result"]["coverage_ratio"] == 0
assert any(s.get("reason") == "no_image_texture_nodes" for s in tn["skipped"])
tok = load("textures_ok.json")
assert tok["ok"] is True and tok["passed"] is True and tok["checks"][0]["status"] == "pass"
assert tok["result"]["image_nodes_total"] == 1 and tok["result"]["missing_count"] == 0
assert tok["result"]["coverage_ratio"] == 1.0
img = tok["result"]["images"][0]
assert img["width"] == 64 and img["height"] == 32 and img["source"] == "FILE" and img["missing"] is False
assert tok["result"]["image_nodes"][0]["material"] == "TexMat"
assert tok["result"]["image_nodes"][0]["channels"] == ["Base Color"]
tbad = load("textures_bad.json")
assert tbad["ok"] is True and tbad["passed"] is False and tbad["checks"][0]["status"] == "fail"
assert tbad["checks"][0]["measured"] == 1 and tbad["result"]["missing_count"] == 1
assert tbad["result"]["image_nodes"][0]["missing"] is True
assert tbad["result"]["image_nodes"][0]["part_ids"] == ["textured"]
assert len(tbad["missing"]) == 1
tempty = load("textures_empty_node.json")
assert tempty["passed"] is False and tempty["result"]["image_nodes"][0]["reason"] == "empty_image_node"

bm = load("budget_mobile_ok.json")
assert bm["ok"] is True and bm["passed"] is True and bm["checks"][0]["status"] == "pass"
assert bm["checks"][0]["rule"] == "validation.budgets" and bm["checks"][0]["unit"] == "mixed"
assert bm["result"]["profile"] == "mobile"
assert bm["result"]["measurements"]["triangles"] == 12
assert bm["result"]["measurements"]["max_texture_px"] == 64
assert bm["result"]["measurements"]["package_bytes"] == 1000
assert all(s["status"] == "pass" for s in bm["result"]["subchecks"])
assert bm["result"]["missing"] == [] and bm["result"]["skipped"] == []
bmp = load("budget_mobile_part.json")
assert bmp["passed"] is True and bmp["checks"][0]["part"] == "textured"
assert bmp["result"]["measurements"]["triangles"] == 12
bms = load("budget_mobile_skip.json")
assert bms["passed"] is False and bms["checks"][0]["status"] == "skipped"
assert any(s.get("subcheck") == "max_bytes" for s in bms["skipped"])
assert bms["result"]["measurements"]["package_bytes"] is None
bmbf = load("budget_mobile_bytes_fail.json")
assert bmbf["passed"] is False and bmbf["checks"][0]["status"] == "fail"
assert any(m.get("subcheck") == "max_bytes" for m in bmbf["missing"])
bmtf = load("budget_mobile_tri_fail.json")
assert bmtf["passed"] is False and bmtf["checks"][0]["status"] == "fail"
assert any(m.get("subcheck") == "triangles" for m in bmtf["missing"])
bmxf = load("budget_mobile_tex_fail.json")
assert bmxf["passed"] is False and bmxf["checks"][0]["status"] == "fail"
assert any(m.get("subcheck") == "max_texture_px" for m in bmxf["missing"])
bg = load("budget_game_skip.json")
assert bg["passed"] is False and bg["checks"][0]["status"] == "skipped"
assert {s.get("subcheck") for s in bg["result"]["skipped"]} >= {"lod", "collision"}
bp = load("budget_print_skip.json")
assert bp["passed"] is False and bp["checks"][0]["status"] == "skipped"
assert {s.get("subcheck") for s in bp["result"]["skipped"]} >= {"stl_mm_zup", "sampled_wall_thickness_1mm"}
bf = load("budget_film_skip.json")
assert bf["passed"] is False and bf["checks"][0]["status"] == "skipped"
assert {s.get("subcheck") for s in bf["result"]["skipped"]} >= {"editable_source", "fresh_runtime_reopen", "edit_probe"}
bpr = load("budget_product_skip.json")
assert bpr["passed"] is False and bpr["checks"][0]["status"] == "skipped"
assert {s.get("subcheck") for s in bpr["result"]["skipped"]} >= {"material_fidelity", "fixed_closeups"}
bbp = load("budget_bad_profile.json")
assert bbp["ok"] is False and bbp["error"]["code"] == "INVALID_OPTION"
print("ok: symmetry, missing textures, naming, transforms, budget profiles and skipped reporting")
PY

log "6. Error envelopes and alternate ba script invocation"
run_scene_setup "$S_SCENE" pair
run_validation "$S_SCENE" '{}' "$OUT/err_missing_op.json"
run_validation "$S_SCENE" '{"op":"unknown"}' "$OUT/err_unknown_op.json"
run_validation "$S_SCENE" '{"op":"validate","rules":[]}' "$OUT/err_empty_rules.json"
run_validation "$S_SCENE" '{"op":"validate","rules":["unknown"]}' "$OUT/err_unknown_rule.json"
run_validation "$S_SCENE" '{"op":"naming","extra":1}' "$OUT/err_unknown_option.json"
run_validation "$S_SCENE" '{"op":"preview_repair","part":"box-a","repair":{"kind":"bad"}}' "$OUT/err_bad_repair.json"

python3 - "$OUT" <<'PY'
import json, os, sys
out = sys.argv[1]
def load(name):
    with open(os.path.join(out, name)) as f: return json.load(f)
for name, code in (
    ("err_missing_op.json", "INVALID_PARAMS"),
    ("err_unknown_op.json", "INVALID_OP"),
    ("err_empty_rules.json", "INVALID_OPTION"),
    ("err_unknown_rule.json", "INVALID_OPTION"),
    ("err_unknown_option.json", "INVALID_PARAMS"),
    ("err_bad_repair.json", "INVALID_OPTION"),
):
    doc = load(name)
    assert doc["ok"] is False and doc["read_only"] is True and doc["changed"] is False, name
    assert doc["error"]["code"] == code, (name, doc["error"]["code"])
    assert doc["error"]["message"] and doc["error"]["hint"]
print("ok: structured error envelopes")
PY

# `ba script FILE` is the positional alias for script.run.
PARAMS=$(jq -nc --arg p "wedge_1.00.stl" --arg s "$(sha256sum "$FIX/wedge_1.00.stl" | awk '{print $1}')" \
  '{op:"print_wall_thickness",path:$p,sha256:$s}')
if ! ba --session "$S_STL" script "$VALIDATION" --root "$FIX" --params "$PARAMS" > "$OUT/positional.raw" 2> "$OUT/positional.err"; then
  printf 'positional ba script invocation failed\n' >&2
  cat "$OUT/positional.raw" >&2 || true
  cat "$OUT/positional.err" >&2 || true
  exit 1
fi
jq -e '.truncated == false and .result.ok == true and .result.passed == true' "$OUT/positional.raw" >/dev/null || {
  printf 'positional ba script result mismatch\n' >&2
  head -c 1500 "$OUT/positional.raw" >&2 || true
  exit 1
}

printf 'ok: validation script suite passed\n'
