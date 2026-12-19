#!/usr/bin/env bash
# Phase 3 optimization sample regression test for Baku 0.7.5.
#
# Runs scripts/optimize.js through `ba script.run` only (no Node.js) on
# disposable copies of a final GLB, exports derived LOD/collision GLBs through
# scripts/glb.js, reopens every output in a fresh isolated runtime, verifies it
# with scripts/inspect.js and optimize verify, parses the raw GLB bytes with
# Python 3, compares decoded texture pixels, checks source preservation, and
# exercises rejection of empty/zero-area shells, unchanged copies, same-bounds
# same-count replaced geometry, misplaced tiny boxes, missing parts,
# unsupported content, non-decreasing LOD chains and invalid parameters.
#
# Environment:
#   BK_BA          path to the pinned Baku 0.7.5 ba executable
#   OPTIMIZE_KEEP  set to 1 to keep the temporary work directory

set -euo pipefail

ROOT=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
OPTIMIZE="$ROOT/scripts/optimize.js"
GLB="$ROOT/scripts/glb.js"
INSPECT="$ROOT/scripts/inspect.js"
log() { printf '== %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || fail "$1 is required"; }

if [[ -n "${BK_BA:-}" ]]; then
  BA="$BK_BA"
elif command -v ba >/dev/null 2>&1; then
  BA=$(command -v ba)
else
  fail "Baku 0.7.5 not found: set BK_BA or put ba on PATH (see docs/runtime.md)"
fi
[[ -x "$BA" ]] || fail "Baku executable is not runnable: $BA"
VERSION=$("$BA" --version 2>&1 || true)
[[ "$VERSION" == "ba 0.7.5 "* ]] || fail "Baku 0.7.5 required (see docs/runtime.md); got: $VERSION"
need python3
need jq
[[ -f "$OPTIMIZE" && -f "$GLB" && -f "$INSPECT" ]] || fail "missing optimize/glb/inspect scripts"

WORK=$(mktemp -d "${TMPDIR:-/tmp}/bkopt.XXXXXX")
RT="$WORK/runtime"
FIX="$WORK/src"
mkdir -p "$RT" "$FIX" "$WORK/work" "$WORK/out" "$WORK/candidates" "$WORK/reports"
export BAKU_GPU=0
export OPT_WORK="$WORK"

declare -a SESSIONS=()
SESSION_SEQ=0
LAST_SESSION=""
cleanup() {
  local s
  for s in "${SESSIONS[@]}"; do
    "$BA" --runtime-dir "$RT" --session "$s" session.shutdown >/dev/null 2>&1 || true
  done
  if [[ "${OPTIMIZE_KEEP:-0}" == "1" ]]; then
    printf 'Kept optimization test outputs: %s\n' "$WORK"
  else
    rm -rf "$WORK"
  fi
}
trap cleanup EXIT

ba() { "$BA" --runtime-dir "$RT" "$@"; }
start_session() {
  local prefix="$1"
  SESSION_SEQ=$((SESSION_SEQ + 1))
  LAST_SESSION="${prefix}_${SESSION_SEQ}_$$"
  SESSIONS+=("$LAST_SESSION")
  ba --session "$LAST_SESSION" session.reset --width 64 --height 64 >/dev/null
}
shutdown_session() {
  local session="$1"
  ba --session "$session" session.shutdown >/dev/null 2>&1 || true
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
run_path() {
  local session="$1" script="$2" params="$3" out="$4"
  local raw="${out}.raw" err="${out}.err"
  local -a args=(--session "$session" script.run --path "$script")
  if [[ -n "$params" ]]; then args+=(--params "$params"); fi
  if ! ba "${args[@]}" > "$raw" 2> "$err"; then
    echo "script.run failed in session $session: $script" >&2
    cat "$raw" >&2 || true
    cat "$err" >&2 || true
    exit 1
  fi
  if ! jq -e '.truncated == false and (((.result | type) == "object") or ((.result_file | type) == "string"))' "$raw" >/dev/null; then
    echo "script returned an invalid or truncated result in session $session: $script" >&2
    head -c 3000 "$raw" >&2 || true
    exit 1
  fi
  if ! extract_result_to "$raw" "$out"; then
    echo "could not extract script result in session $session: $script" >&2
    head -c 3000 "$raw" >&2 || true
    exit 1
  fi
}
run_glb() {
  local session="$1" params="$2" out="$3"
  run_path "$session" "$GLB" "$params" "$out"
  jq -e '(.action == "import" or .action == "export" or .action == "label")' "$out" >/dev/null \
    || fail "glb.js returned wrong action in $out"
}
run_opt() {
  local session="$1" params="$2" out="$3"
  run_path "$session" "$OPTIMIZE" "$params" "$out"
  jq -e '(.ok | type) == "boolean" and (.changed | type) == "boolean"' "$out" >/dev/null \
    || fail "optimize.js returned malformed envelope in $out"
}
run_inspect() {
  local session="$1" out="$2"
  run_path "$session" "$INSPECT" "" "$out"
  jq -e '.complete == true and (.parts | type) == "array"' "$out" >/dev/null \
    || fail "inspect.js did not return a complete scene report in $out"
}
run_probe() {
  local session="$1" out="$2"
  run_path "$session" "$WORK/probe.js" "" "$out"
}
sha_of() { sha256sum "$1" | cut -d' ' -f1; }
tree_hash() { (cd "$1" && find . -type f -print0 | sort -z | xargs -0 sha256sum) | sha256sum | cut -d' ' -f1; }
assert_same_json() {
  local a="$1" b="$2" label="$3"
  if ! cmp -s <(jq -S . "$a") <(jq -S . "$b"); then
    echo "JSON state changed for $label" >&2
    diff -u <(jq -S . "$a") <(jq -S . "$b") | head -200 >&2 || true
    fail "$label changed state"
  fi
}
open_glb_copy() {
  local session="$1" glb="$2" blend="$3" tag="$4"
  run_glb "$session" "$(jq -cn --arg path "$glb" '{action:"import",path:$path}')" "$WORK/reports/${tag}.import.json"
  ba --session "$session" session.save --path "$blend" >/dev/null
  ba --session "$session" session.open --path "$blend" >/dev/null
}
import_glb() {
  local session="$1" glb="$2" tag="$3"
  run_glb "$session" "$(jq -cn --arg path "$glb" '{action:"import",path:$path}')" "$WORK/reports/${tag}.import.json"
}

# ---------------------------------------------------------------------------
# Shared probe and independent raw GLB parser/checker
# ---------------------------------------------------------------------------
cat > "$WORK/probe.js" <<'JS'
function clean(v) { return v === 0 ? 0 : v; }
function encodeHash(typed) {
  let h1 = 0x9e3779b9 >>> 0;
  let h2 = 0x85ebca6b >>> 0;
  const words = new Uint32Array(typed.buffer, typed.byteOffset, typed.length);
  for (let i = 0; i < words.length; i++) {
    const x = words[i] >>> 0;
    h1 = Math.imul(h1 ^ x, 0x01000193) >>> 0;
    let k = Math.imul(x ^ (x >>> 16), 0x85ebca6b) >>> 0;
    k = Math.imul(k ^ (k >>> 13), 0xc2b2ae35) >>> 0;
    h2 = Math.imul(h2 ^ k, 0x27d4eb2d) >>> 0;
    h2 = ((h2 << 15) | (h2 >>> 17)) >>> 0;
  }
  const hex = (v) => ("00000000" + (v >>> 0).toString(16)).slice(-8);
  return hex(h1) + hex(h2);
}
function hashParts(parts) {
  const all = [];
  for (const p of parts) {
    const words = new Uint32Array(p.buffer, p.byteOffset, p.length);
    for (let i = 0; i < words.length; i++) all.push(words[i]);
  }
  return encodeHash(new Uint32Array(all));
}
function meshInfo(ob) {
  const me = ob.data;
  me.calc_loop_triangles();
  const nv = me.vertices.length, nl = me.loops.length, nf = me.polygons.length;
  const coords = new Float32Array(nv * 3);
  if (nv > 0) me.vertices.foreach_get("co", coords);
  const loopVert = new Int32Array(nl);
  if (nl > 0) me.loops.foreach_get("vertex_index", loopVert);
  const polyStart = new Int32Array(nf);
  const polyTotal = new Int32Array(nf);
  const matIdx = new Int32Array(nf);
  if (nf > 0) {
    me.polygons.foreach_get("loop_start", polyStart);
    me.polygons.foreach_get("loop_total", polyTotal);
    me.polygons.foreach_get("material_index", matIdx);
  }
  const triVerts = new Int32Array(me.loop_triangles.length * 3);
  if (me.loop_triangles.length > 0) me.loop_triangles.foreach_get("vertices", triVerts);
  const uvParts = [];
  for (const layer of me.uv_layers) {
    const data = new Float32Array(nl * 2);
    if (nl > 0) layer.data.foreach_get("uv", data);
    uvParts.push(data);
  }
  const fingerprint = hashParts([coords, loopVert, polyStart, polyTotal, matIdx, triVerts].concat(uvParts));
  let minX = Infinity, minY = Infinity, minZ = Infinity;
  let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
  for (let i = 0; i < nv; i++) {
    const x = coords[3 * i], y = coords[3 * i + 1], z = coords[3 * i + 2];
    if (x < minX) minX = x; if (x > maxX) maxX = x;
    if (y < minY) minY = y; if (y > maxY) maxY = y;
    if (z < minZ) minZ = z; if (z > maxZ) maxZ = z;
  }
  return {
    name: String(me.name), vertices: nv, loops: nl, polygons: nf,
    triangles: me.loop_triangles.length,
    materials: Array.from(me.materials).map((m) => m ? String(m.name) : null),
    uv_layers: Array.from(me.uv_layers).map((l) => String(l.name)),
    local_bounds: nv > 0 ? {
      min: [clean(minX), clean(minY), clean(minZ)],
      max: [clean(maxX), clean(maxY), clean(maxZ)],
    } : null,
    fingerprint: fingerprint,
  };
}
const out = {
  filepath: D.filepath || "",
  active: C.view_layer && C.view_layer.objects && C.view_layer.objects.active
    ? String(C.view_layer.objects.active.name) : null,
  selected: Array.from(C.selected_objects || []).map((o) => String(o.name)).sort(),
  objects: [],
  datablocks: {
    objects: Array.from(D.objects).map((o) => String(o.name)).sort(),
    meshes: Array.from(D.meshes).map((m) => String(m.name)).sort(),
  },
  materials: Array.from(D.materials).map((m) => String(m.name)).sort(),
  images: Array.from(D.images).map((i) => ({
    name: String(i.name),
    size: [Number(i.size[0]) || 0, Number(i.size[1]) || 0],
    packed: !!i.packed_file,
    filepath: String(i.filepath || ""),
  })).sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0),
};
for (const ob of C.scene.objects) {
  const mw = [];
  for (let r = 0; r < 4; r++) for (let c = 0; c < 4; c++) mw.push(Number(ob.matrix_world[r][c]));
  out.objects.push({
    name: String(ob.name),
    type: String(ob.type),
    id: ob["bk_id"] === undefined || ob["bk_id"] === null ? null : String(ob["bk_id"]),
    label: ob["bk_label"] === undefined || ob["bk_label"] === null ? String(ob.name) : String(ob["bk_label"]),
    parent: ob.parent ? String(ob.parent.name) : null,
    location: [ob.location[0], ob.location[1], ob.location[2]],
    rotation: [ob.rotation_euler[0], ob.rotation_euler[1], ob.rotation_euler[2]],
    scale: [ob.scale[0], ob.scale[1], ob.scale[2]],
    matrix_world: mw,
    mesh: ob.type === "MESH" && ob.data ? meshInfo(ob) : null,
  });
}
out.objects.sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0);
return out;
JS

cat > "$WORK/parse_glb.py" <<'PY'
import hashlib
import json
import struct


def mat_mul(a, b):
    return [[sum(a[r][k] * b[k][c] for k in range(4)) for c in range(4)] for r in range(4)]


def node_matrix(node):
    if "matrix" in node:
        m = node["matrix"]
        return [[m[c * 4 + r] for c in range(4)] for r in range(4)]
    t = node.get("translation", [0.0, 0.0, 0.0])
    s = node.get("scale", [1.0, 1.0, 1.0])
    q = node.get("rotation", [0.0, 0.0, 0.0, 1.0])
    x, y, z, w = q
    xx, yy, zz = x * x, y * y, z * z
    xy, xz, yz = x * y, x * z, y * z
    wx, wy, wz = w * x, w * y, w * z
    r = [
        [1 - 2 * (yy + zz), 2 * (xy - wz), 2 * (xz + wy)],
        [2 * (xy + wz), 1 - 2 * (xx + zz), 2 * (yz - wx)],
        [2 * (xz - wy), 2 * (yz + wx), 1 - 2 * (xx + yy)],
    ]
    return [
        [r[0][0] * s[0], r[0][1] * s[1], r[0][2] * s[2], t[0]],
        [r[1][0] * s[0], r[1][1] * s[1], r[1][2] * s[2], t[1]],
        [r[2][0] * s[0], r[2][1] * s[1], r[2][2] * s[2], t[2]],
        [0.0, 0.0, 0.0, 1.0],
    ]


def load_glb(path):
    blob = open(path, "rb").read()
    magic, version, total = struct.unpack_from("<III", blob, 0)
    assert magic == 0x46546C67 and version == 2 and total == len(blob), (path, magic, version, total, len(blob))
    off = 12
    chunks = []
    while off < len(blob):
        length, ctype = struct.unpack_from("<II", blob, off)
        data = blob[off + 8: off + 8 + length]
        assert len(data) == length, (path, off, length)
        chunks.append((ctype, data))
        off += 8 + length
    assert len(chunks) == 2 and chunks[0][0] == 0x4E4F534A and chunks[1][0] == 0x004E4942, path
    doc = json.loads(chunks[0][1])
    return doc, chunks[1][1], blob


def accessor_values(doc, binary, index):
    acc = doc["accessors"][index]
    bv = doc["bufferViews"][acc["bufferView"]]
    assert "sparse" not in acc, "sparse accessor unsupported"
    ctype = acc["componentType"]
    fmt_map = {5126: ("f", 4), 5125: ("I", 4), 5123: ("H", 2), 5121: ("B", 1)}
    fmt, size = fmt_map[ctype]
    ncomp = {"SCALAR": 1, "VEC2": 2, "VEC3": 3, "VEC4": 4}[acc["type"]]
    stride = bv.get("byteStride", size * ncomp)
    start = bv.get("byteOffset", 0) + acc.get("byteOffset", 0)
    count = acc["count"]
    out = []
    for i in range(count):
        base = start + i * stride
        vals = struct.unpack_from("<" + fmt * ncomp, binary, base)
        out.append(vals[0] if ncomp == 1 else vals)
    return out


def transform_point(m, p):
    x, y, z = p
    return (
        m[0][0] * x + m[0][1] * y + m[0][2] * z + m[0][3],
        m[1][0] * x + m[1][1] * y + m[1][2] * z + m[1][3],
        m[2][0] * x + m[2][1] * y + m[2][2] * z + m[2][3],
    )


def image_bytes(path):
    doc, binary, _ = load_glb(path)
    out = []
    for img in doc.get("images", []):
        assert "uri" not in img, (path, img)
        assert "bufferView" in img, (path, img)
        bv = doc["bufferViews"][img["bufferView"]]
        data = binary[bv.get("byteOffset", 0): bv.get("byteOffset", 0) + bv["byteLength"]]
        out.append((img, data))
    return out


def png_pixels(png):
    assert png[:8] == b"\x89PNG\r\n\x1a\n", "not PNG"
    off = 8
    idat = b""
    width = height = color_type = bit_depth = None
    while off < len(png):
        length, ctype = struct.unpack_from(">I4s", png, off)
        data = png[off + 8: off + 8 + length]
        off += 12 + length
        if ctype == b"IHDR":
            width, height, bit_depth, color_type, comp, filt, inter = struct.unpack(">IIBBBBB", data)
            assert bit_depth == 8 and comp == 0 and filt == 0 and inter == 0
        elif ctype == b"IDAT":
            idat += data
        elif ctype == b"IEND":
            break
    import zlib
    channels = {0: 1, 2: 3, 4: 2, 6: 4}[color_type]
    raw = zlib.decompress(idat)
    stride = width * channels
    assert len(raw) == height * (stride + 1), "bad PNG scanline size"
    rows = []
    prev = bytearray(stride)
    pos = 0

    def paeth(a, b, c):
        p = a + b - c
        pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
        if pa <= pb and pa <= pc:
            return a
        return b if pb <= pc else c

    for _ in range(height):
        ft = raw[pos]
        pos += 1
        line = bytearray(raw[pos: pos + stride])
        pos += stride
        for i in range(stride):
            a = line[i - channels] if i >= channels else 0
            b = prev[i]
            c = prev[i - channels] if i >= channels else 0
            if ft == 1:
                line[i] = (line[i] + a) & 255
            elif ft == 2:
                line[i] = (line[i] + b) & 255
            elif ft == 3:
                line[i] = (line[i] + ((a + b) // 2)) & 255
            elif ft == 4:
                line[i] = (line[i] + paeth(a, b, c)) & 255
            elif ft != 0:
                raise AssertionError(("bad PNG filter", ft))
        rows.append(bytes(line))
        prev = line
    return width, height, channels, b"".join(rows)


def parse_glb(path):
    doc, binary, blob = load_glb(path)
    for buf in doc.get("buffers", []):
        assert "uri" not in buf, (path, "external buffer URI", buf)
    for img in doc.get("images", []):
        assert "uri" not in img, (path, "external image URI", img)
    assert len(doc.get("buffers", [])) == 1, path
    nodes = doc.get("nodes", [])
    meshes = doc.get("meshes", [])
    scenes = doc.get("scenes", [])
    assert scenes, path
    roots = scenes[doc.get("scene", 0)].get("nodes", [])
    parent = {}
    for idx, node in enumerate(nodes):
        for child in node.get("children", []):
            parent[child] = idx
    identity = [[1.0 if r == c else 0.0 for c in range(4)] for r in range(4)]
    world_mats = {}
    order = []

    def visit(idx, pm):
        node = nodes[idx]
        wm = mat_mul(pm, node_matrix(node))
        world_mats[idx] = wm
        order.append(idx)
        for child in node.get("children", []):
            visit(child, wm)

    for r in roots:
        visit(r, identity)
    out_nodes = []
    total_triangles = 0
    all_min = [float("inf")] * 3
    all_max = [float("-inf")] * 3
    for idx in order:
        node = nodes[idx]
        extras = node.get("extras") or {}
        parent_id = None
        if idx in parent and parent[idx] in order:
            parent_id = (nodes[parent[idx]].get("extras") or {}).get("bk_id")
        entry = {
            "index": idx,
            "name": node.get("name"),
            "id": extras.get("bk_id"),
            "label": extras.get("bk_label"),
            "parent": parent_id,
            "triangles": 0,
            "bounds": None,
        }
        if "mesh" in node:
            mesh = meshes[node["mesh"]]
            wm = world_mats[idx]
            tri_count = 0
            lo = [float("inf")] * 3
            hi = [float("-inf")] * 3
            for prim in mesh.get("primitives", []):
                assert prim.get("mode", 4) == 4, (path, entry["name"], "non-triangle primitive")
                attrs = prim.get("attributes", {})
                assert "POSITION" in attrs, (path, entry["name"])
                pos = accessor_values(doc, binary, attrs["POSITION"])
                indices = accessor_values(doc, binary, prim["indices"]) if "indices" in prim else list(range(len(pos)))
                assert len(indices) % 3 == 0, (path, entry["name"], len(indices))
                tri_count += len(indices) // 3
                for p in pos:
                    gx, gy, gz = transform_point(wm, p)
                    x, y, z = gx, -gz, gy
                    for a, v in enumerate((x, y, z)):
                        if v < lo[a]:
                            lo[a] = v
                        if v > hi[a]:
                            hi[a] = v
                        if v < all_min[a]:
                            all_min[a] = v
                        if v > all_max[a]:
                            all_max[a] = v
            entry["triangles"] = tri_count
            entry["bounds"] = {"min": lo, "max": hi}
            total_triangles += tri_count
        out_nodes.append(entry)
    images = []
    for img, data in image_bytes(path):
        width = height = None
        if data[:8] == b"\x89PNG\r\n\x1a\n":
            width, height = struct.unpack(">II", data[16:24])
        images.append({
            "name": img.get("name"),
            "mime": img.get("mimeType"),
            "bytes": len(data),
            "sha256": hashlib.sha256(data).hexdigest(),
            "width": width,
            "height": height,
        })
    bounds = {"min": all_min, "max": all_max} if out_nodes else None
    dims = [all_max[i] - all_min[i] for i in range(3)] if bounds else None
    return {
        "path": path,
        "bytes": len(blob),
        "sha256": hashlib.sha256(blob).hexdigest(),
        "nodes": out_nodes,
        "triangles": total_triangles,
        "bounds": bounds,
        "dimensions": dims,
        "materials": [m.get("name") for m in doc.get("materials", [])],
        "images": images,
        "external_uris": 0,
        "generator": doc.get("asset", {}).get("generator"),
    }
PY

# ---------------------------------------------------------------------------
# 1. Build centimeter-free metre fixture with a smooth 2048-triangle shell,
#    a 12-triangle bracket, hierarchy, material nodes and an 8x8 PNG texture.
# ---------------------------------------------------------------------------
log "1. Build final-GLB fixture (2048-tri shell, 12-tri bracket, embedded texture)"
python3 - "$FIX/tex.png" <<'PY'
import struct, sys, zlib
path = sys.argv[1]
w = h = 8
rows = []
for y in range(h):
    row = bytearray([0])
    for x in range(w):
        row += bytes([(x * 31 + 40) & 255, (y * 23 + 80) & 255, ((x + y) * 17) & 255, 255])
    rows.append(bytes(row))
raw = b"".join(rows)
def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xffffffff)
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")
open(path, "wb").write(png)
PY

cat > "$WORK/setup.js" <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 1.0;
const root = D.objects.new("AssetRoot", null);
C.scene.collection.objects.link(root);
root.location = [0.1, 0.2, 0.1];
root["bk_id"] = "asset-root";
root["bk_label"] = "Asset Root";

const nx = 32, ny = 32, sx = 0.6, sy = 0.4;
const verts = [], faces = [];
for (let j = 0; j <= ny; j++) {
  for (let i = 0; i <= nx; i++) {
    const x = (i / nx - 0.5) * sx;
    const y = (j / ny - 0.5) * sy;
    const z = 0.025 * Math.sin(i * 0.35) * Math.cos(j * 0.28) + 0.01 * Math.sin(i * 0.11);
    verts.push([x, y, z]);
  }
}
const idx = (i, j) => j * (nx + 1) + i;
for (let j = 0; j < ny; j++) {
  for (let i = 0; i < nx; i++) faces.push([idx(i, j), idx(i + 1, j), idx(i + 1, j + 1), idx(i, j + 1)]);
}
const shellMesh = D.meshes.new("ShellMesh");
shellMesh.from_pydata(verts, [], faces);
shellMesh.update();
const shell = D.objects.new("Shell", shellMesh);
C.scene.collection.objects.link(shell);
shell.parent = root;
shell.location = [0, 0, 0.12];
shell["bk_id"] = "shell";
shell["bk_label"] = "Shell Body";
const shellMat = D.materials.new("ShellPaint");
shellMat.use_nodes = true;
const snt = shellMat.node_tree;
const sbsdf = snt.nodes.get("Principled BSDF");
const tex = snt.nodes.new("ShaderNodeTexImage");
const img = bpy.data.images.load(params.tex);
img.colorspace_settings.name = "sRGB";
tex.image = img;
snt.links.new(tex.outputs.get("Color"), sbsdf.inputs.get("Base Color"));
sbsdf.inputs.get("Roughness").default_value = 0.55;
shellMesh.materials.append(shellMat);
shellMesh.uv_layers.new({ name: "UVMap" });
for (let i = 0; i < shellMesh.loops.length; i++) {
  const vi = shellMesh.loops[i].vertex_index;
  const co = shellMesh.vertices[vi].co;
  shellMesh.uv_layers[0].data[i].uv = [co.x / sx + 0.5, co.y / sy + 0.5];
}

const bx = 0.05, by = 0.04, bz = 0.05;
const bmesh = D.meshes.new("BracketMesh");
bmesh.from_pydata(
  [[-bx,-by,-bz],[bx,-by,-bz],[bx,by,-bz],[-bx,by,-bz],[-bx,-by,bz],[bx,-by,bz],[bx,by,bz],[-bx,by,bz]],
  [],
  [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]
);
bmesh.update();
const bracket = D.objects.new("Bracket", bmesh);
C.scene.collection.objects.link(bracket);
bracket.parent = root;
bracket.location = [0.22, 0.0, 0.06];
bracket["bk_id"] = "bracket";
bracket["bk_label"] = "Bracket";
const bmat = D.materials.new("BracketMetal");
bmat.use_nodes = true;
const bbsdf = bmat.node_tree.nodes.get("Principled BSDF");
bbsdf.inputs.get("Base Color").default_value = [0.1, 0.2, 0.7, 1.0];
bbsdf.inputs.get("Metallic").default_value = 0.8;
bbsdf.inputs.get("Roughness").default_value = 0.3;
bmesh.materials.append(bmat);
C.view_layer.update();
return { ok: true };
JS

cat > "$WORK/minimal_setup.js" <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 1.0;
const me = D.meshes.new("CubeMesh");
me.from_pydata(
  [[-0.5,-0.5,-0.5],[0.5,-0.5,-0.5],[0.5,0.5,-0.5],[-0.5,0.5,-0.5],[-0.5,-0.5,0.5],[0.5,-0.5,0.5],[0.5,0.5,0.5],[-0.5,0.5,0.5]],
  [],
  [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]
);
me.update();
const ob = D.objects.new("OnlyCube", me);
C.scene.collection.objects.link(ob);
ob["bk_id"] = "only-cube";
ob["bk_label"] = "Only Cube";
C.view_layer.update();
return { ok: true };
JS

start_session build
SETUP_PARAMS=$(jq -cn --arg tex "$FIX/tex.png" '{tex:$tex}')
run_path "$LAST_SESSION" "$WORK/setup.js" "$SETUP_PARAMS" "$WORK/reports/setup.json"
ba --session "$LAST_SESSION" session.save --path "$FIX/source.blend" >/dev/null
shutdown_session "$LAST_SESSION"

mkdir -p "$WORK/work/export"
cp "$FIX/source.blend" "$WORK/work/export/source.blend"
cp "$FIX/tex.png" "$WORK/work/export/tex.png"
start_session export_base
# Opening an existing .blend requires session.open, not glb import.
ba --session "$LAST_SESSION" session.open --path "$WORK/work/export/source.blend" >/dev/null
run_glb "$LAST_SESSION" "$(jq -cn --arg path "$FIX/base.glb" '{action:"export",path:$path}')" "$WORK/reports/base.export.json"
shutdown_session "$LAST_SESSION"

# Minimal 12-triangle fixture and an unsupported GLB with a camera node.
start_session minimal_build
run_path "$LAST_SESSION" "$WORK/minimal_setup.js" "" "$WORK/reports/minimal_setup.json"
ba --session "$LAST_SESSION" session.save --path "$FIX/minimal.blend" >/dev/null
shutdown_session "$LAST_SESSION"
cp "$FIX/minimal.blend" "$WORK/work/export/minimal.blend"
start_session minimal_export
ba --session "$LAST_SESSION" session.open --path "$WORK/work/export/minimal.blend" >/dev/null
run_glb "$LAST_SESSION" "$(jq -cn --arg path "$WORK/src/minimal.glb" '{action:"export",path:$path}')" "$WORK/reports/minimal.export.json"
shutdown_session "$LAST_SESSION"

cat > "$WORK/unsupported_export.js" <<'JS'
const cam = D.objects.new("Camera", D.cameras.new("Camera"));
C.scene.collection.objects.link(cam);
C.scene.camera = cam;
C.view_layer.update();
const res = await bpy.ops.export_scene.gltf({
  filepath: params.path,
  export_format: "GLB",
  export_extras: true,
  export_cameras: true,
  export_lights: true,
});
return { res: res, objects: Array.from(C.scene.objects).map((o) => [o.name, o.type]) };
JS
start_session unsupported_build
run_path "$LAST_SESSION" "$WORK/minimal_setup.js" "" "$WORK/reports/unsupported_setup.json"
run_path "$LAST_SESSION" "$WORK/unsupported_export.js" "$(jq -cn --arg path "$WORK/candidates/unsupported.glb" '{path:$path}')" "$WORK/reports/unsupported_export.json"
shutdown_session "$LAST_SESSION"

BASE_SHA=$(sha_of "$FIX/base.glb")
BASE_BYTES=$(stat -c%s "$FIX/base.glb")
SOURCE_SHA=$(sha_of "$FIX/source.blend")
TEX_SHA=$(sha_of "$FIX/tex.png")
MIN_SHA=$(sha_of "$FIX/minimal.glb")
MIN_BYTES=$(stat -c%s "$FIX/minimal.glb")
SRC_HASH=$(tree_hash "$FIX")

python3 - "$WORK/parse_glb.py" "$FIX/base.glb" "$WORK/reports/base.raw.json" <<'PY'
import importlib.util, json, sys
spec = importlib.util.spec_from_file_location("parse_glb", sys.argv[1])
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
raw = mod.parse_glb(sys.argv[2])
json.dump(raw, open(sys.argv[3], "w"), indent=2)
PY
jq -e '
  .triangles == 2060 and (.nodes | length) == 3 and
  (.nodes | map({key:.id, value:.}) | from_entries) as $n |
  $n["asset-root"].name == "AssetRoot" and $n["asset-root"].label == "Asset Root" and
  $n["asset-root"].type == null and $n["bracket"].triangles == 12 and
  $n["bracket"].label == "Bracket" and $n["bracket"].parent == "asset-root" and
  $n["shell"].triangles == 2048 and $n["shell"].label == "Shell Body" and
  $n["shell"].parent == "asset-root" and
  (.materials | sort) == ["BracketMetal","ShellPaint"] and
  (.images | length) == 1 and .images[0].width == 8 and .images[0].height == 8 and
  .images[0].mime == "image/png" and .external_uris == 0
' "$WORK/reports/base.raw.json" >/dev/null || fail "base GLB raw parse mismatch"

# ---------------------------------------------------------------------------
# 2. Derive LOD1, LOD2 and collision on fresh isolated disposable GLB copies.
# ---------------------------------------------------------------------------
derive_artifact() {
  local label="$1" kind="$2" ratio="$3" level_json="$4"
  log "2. Derive $label ($kind ratio=$ratio level=$level_json) on isolated copy"
  start_session "derive_${label}"
  local session="$LAST_SESSION"
  open_glb_copy "$session" "$FIX/base.glb" "$WORK/work/${label}.blend" "$label"
  run_probe "$session" "$WORK/reports/${label}.derive_probe_before.json"
  local params
  params=$(jq -cn --arg kind "$kind" --argjson ratio "$ratio" --argjson level "$level_json" \
    --arg sha "$BASE_SHA" --argjson bytes "$BASE_BYTES" --arg path "$FIX/base.glb" \
    '{action:"derive",kind:$kind,ratio:$ratio,parent:{sha256:$sha,bytes:$bytes,path:$path}}
     + (if $level == null then {} else {level:$level} end)')
  run_opt "$session" "$params" "$WORK/reports/${label}.derive.json"
  jq -e '.ok == true and .changed == true and .reduced == true' "$WORK/reports/${label}.derive.json" >/dev/null \
    || { cat "$WORK/reports/${label}.derive.json" >&2; fail "derive $label failed"; }
  run_probe "$session" "$WORK/reports/${label}.derive_probe_after.json"
  run_glb "$session" "$(jq -cn --arg path "$WORK/out/${label}.glb" '{action:"export",path:$path}')" "$WORK/reports/${label}.export.json"
  [[ -f "$WORK/out/${label}.glb" ]] || fail "derive $label did not export an output GLB"
  shutdown_session "$session"
}
derive_artifact lod1 lod 0.5 1
derive_artifact lod2 lod 0.25 2
derive_artifact collision collision 0.2 null

# High-level report checks for each derived artifact.
jq -e --arg sha "$BASE_SHA" --argjson bytes "$BASE_BYTES" '
  .schema == "bk.optimize.derive/1" and .ok == true and .changed == true and
  .reduced == true and .kind == "lod" and .level == 1 and
  .parent.sha256 == $sha and .parent.bytes == $bytes and .parent.digest_source == "caller_supplied" and
  .parameters.ratio == 0.5 and .parameters.min_part_triangles == 16 and
  .parameters.preserve_boundaries == true and .parameters.preserve_sharp == true and
  .parameters.preserve_uv_seams == true and .parameters.weld_duplicate_vertices == true and
  .parameters.units == "meters" and .parameters.axes == {up:"Z",width:"X",front:"-Y"} and
  .tool_versions.script == "baku-kit/optimize/1" and
  .tool_versions.baku.version == "0.7.5" and .tool_versions.baku.commit == "9664773" and
  .tool_versions.baku.date == "2026-12-18" and .tool_versions.blender == "5.3.0" and
  .tool_versions.device == "CPU" and .tool_versions.gpu.enabled == false and
  .source.triangles == 2060 and .source.mesh_count == 2 and .source.empty_count == 1 and
  .artifact.triangles == 1036 and .artifact.mesh_count == 2 and .artifact.empty_count == 1 and
  (.source.parts | length) == 3 and (.artifact.parts | length) == 3 and
  (.part_mapping | length) == 3 and
  all(.part_mapping[]; .source_id == .output_id and .source_type == .output_type and
    .source_name == .output_name and .source_parent == .output_parent and
    .source_label == .output_label) and
  (.part_mapping[] | select(.source_id == "asset-root") | .policy == "preserved_empty" and .output_triangles == 0) and
  (.part_mapping[] | select(.source_id == "bracket") | .policy == "preserved_minimal" and
    .source_triangles == 12 and .output_triangles == 12 and .surface_error_m == 0) and
  (.part_mapping[] | select(.source_id == "shell") | .policy == "decimated" and
    .source_triangles == 2048 and .output_triangles == 1024 and .welded_vertices == 3007) and
  .measurements.triangles.source == 2060 and .measurements.triangles.artifact == 1036 and
  .measurements.bounds.within_tolerance == true and
  .measurements.surface.within_tolerance == true and
  .measurements.surface.max_error_m > 0 and .measurements.surface.rms_error_m > 0 and
  .checks.all_ok == true and
  .source.images == [{"name":"tex","size":[8,8],"packed":true}] and
  .artifact.images == [{"name":"tex","size":[8,8],"packed":true}]
' "$WORK/reports/lod1.derive.json" >/dev/null || fail "lod1 derive report fields wrong"
jq -e '
  .kind == "lod" and .level == 2 and .artifact.triangles == 524 and
  (.part_mapping[] | select(.source_id == "shell") | .output_triangles == 512 and .policy == "decimated") and
  (.part_mapping[] | select(.source_id == "bracket") | .output_triangles == 12 and .policy == "preserved_minimal") and
  .measurements.surface.max_error_m > 0 and .checks.all_ok == true
' "$WORK/reports/lod2.derive.json" >/dev/null || fail "lod2 derive report fields wrong"
jq -e '
  .kind == "collision" and .level == null and .artifact.triangles == 422 and
  (.part_mapping[] | select(.source_id == "shell") | .output_triangles == 410 and .policy == "decimated") and
  (.part_mapping[] | select(.source_id == "bracket") | .output_triangles == 12) and
  .checks.all_ok == true and .checks.alignment == true and .checks.coverage == true and
  .checks.complexity == true and .checks.not_duplicate_of_base_glb == true
' "$WORK/reports/collision.derive.json" >/dev/null || fail "collision derive report fields wrong"

# ---------------------------------------------------------------------------
# 3. Fresh-session readback: inspect.js + optimize verify + raw GLB parser.
# ---------------------------------------------------------------------------
verify_artifact() {
  local label="$1" kind="$2" prev_json="$3"
  log "3. Fresh readback verify $label (previous_triangles=$prev_json)"
  local glb="$WORK/out/${label}.glb"
  local sha bytes
  sha=$(sha_of "$glb")
  bytes=$(stat -c%s "$glb")
  start_session "verify_${label}"
  local session="$LAST_SESSION"
  import_glb "$session" "$glb" "verify_${label}"
  run_probe "$session" "$WORK/reports/${label}.verify_probe_before.json"
  run_inspect "$session" "$WORK/reports/${label}.inspect.json"
  local params
  params=$(jq -cn --arg kind "$kind" --arg sha "$sha" --argjson bytes "$bytes" --arg path "$glb" \
    --argjson prev "$prev_json" --slurpfile exp "$WORK/reports/${label}.derive.json" \
    '{action:"verify",kind:$kind,expected:$exp[0],artifact:{sha256:$sha,bytes:$bytes,path:$path}}
     + (if $prev == null then {} else {previous_triangles:$prev} end)')
  run_opt "$session" "$params" "$WORK/reports/${label}.verify.json"
  jq -e '.ok == true and .changed == false and .read_only == true and .checks.all_ok == true' \
    "$WORK/reports/${label}.verify.json" >/dev/null \
    || { cat "$WORK/reports/${label}.verify.json" >&2; fail "verify $label failed"; }
  run_probe "$session" "$WORK/reports/${label}.verify_probe_after.json"
  assert_same_json "$WORK/reports/${label}.verify_probe_before.json" \
    "$WORK/reports/${label}.verify_probe_after.json" "verify $label read-only"
  shutdown_session "$session"
  python3 - "$WORK/parse_glb.py" "$glb" "$WORK/reports/${label}.raw.json" <<'PY'
import importlib.util, json, sys
spec = importlib.util.spec_from_file_location("parse_glb", sys.argv[1])
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
raw = mod.parse_glb(sys.argv[2])
json.dump(raw, open(sys.argv[3], "w"), indent=2)
PY
  python3 - "$WORK/parse_glb.py" "$FIX/base.glb" "$WORK/reports/base.raw.json" <<'PY'
import importlib.util, json, sys
spec = importlib.util.spec_from_file_location("parse_glb", sys.argv[1])
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
raw = mod.parse_glb(sys.argv[2])
json.dump(raw, open(sys.argv[3], "w"), indent=2)
PY
}
LOD1_TRIANGLES=$(jq -r '.artifact.triangles' "$WORK/reports/lod1.derive.json")
verify_artifact lod1 lod null
verify_artifact lod2 lod "$LOD1_TRIANGLES"
verify_artifact collision collision null

jq -e '.schema == "bk.optimize.verify/1" and .ok == true and .read_only == true and .changed == false and
  .kind == "lod" and .level == 1 and .checks.all_ok == true and
  .measurements.triangles.artifact == 1036 and .measurements.bounds.within_tolerance == true and
  .measurements.readback.matches_expected_geometry == true and
  .measurements.surface.within_tolerance == true and .tool_versions.baku.version == "0.7.5"
  ' "$WORK/reports/lod1.verify.json" >/dev/null || fail "lod1 verify report wrong"
jq -e '.checks.chain_decreasing == true and .measurements.chain.previous_triangles == 1036 and
  .measurements.chain.artifact_triangles == 524 and .measurements.chain.decreasing == true and
  .measurements.bounds.within_tolerance == true and .checks.all_ok == true
  ' "$WORK/reports/lod2.verify.json" >/dev/null || fail "lod2 chain verify report wrong"
jq -e '.kind == "collision" and .level == null and .checks.chain_decreasing == null and
  .measurements.chain == null and .checks.alignment == true and .checks.coverage == true and
  .checks.complexity == true and .checks.not_duplicate_of_base_glb == true
  ' "$WORK/reports/collision.verify.json" >/dev/null || fail "collision verify report wrong"

# ---------------------------------------------------------------------------
# 4. Pre-commit derive failures leave the scene unchanged.
# ---------------------------------------------------------------------------
log "4. Derive validation, tolerance and minimal-asset rejections"
start_session derive_negative
NEG_SESSION="$LAST_SESSION"
open_glb_copy "$NEG_SESSION" "$FIX/base.glb" "$WORK/work/negative.blend" "negative"
run_probe "$NEG_SESSION" "$WORK/reports/negative.probe_before.json"
NEG_CASE=0
expect_derive_fail() {
  local code="$1" params="$2" label="$3"
  NEG_CASE=$((NEG_CASE + 1))
  local out="$WORK/reports/derive_fail_${NEG_CASE}.json"
  run_opt "$NEG_SESSION" "$params" "$out"
  jq -e --arg code "$code" '
    .ok == false and .changed == false and .error.code == $code and
    (.error.message | type) == "string" and (.error.message | length) > 0 and
    (.error.hint | type) == "string" and (.error.hint | length) > 0
  ' "$out" >/dev/null || { echo "expected $code for $label: $params" >&2; cat "$out" >&2; fail "derive failure case $label wrong"; }
}
BASE_PARENT=$(jq -cn --arg sha "$BASE_SHA" --argjson bytes "$BASE_BYTES" '{sha256:$sha,bytes:$bytes,path:"'"$FIX"'/base.glb"}')
expect_derive_fail INVALID_PARAMS '{}' "missing action"
expect_derive_fail INVALID_PARAMS '{"action":"warp"}' "unknown action"
expect_derive_fail INVALID_PARAMS "$(jq -cn --argjson p "$BASE_PARENT" '{action:"derive",kind:"lod",ratio:0.5,level:1,parent:$p,extra:1}')" "unknown option"
expect_derive_fail INVALID_OPTION "$(jq -cn --argjson p "$BASE_PARENT" '{action:"derive",kind:"prop",ratio:0.5,level:1,parent:$p}')" "bad kind"
expect_derive_fail INVALID_OPTION "$(jq -cn --argjson p "$BASE_PARENT" '{action:"derive",kind:"lod",ratio:0,level:1,parent:$p}')" "ratio zero"
expect_derive_fail INVALID_OPTION "$(jq -cn --argjson p "$BASE_PARENT" '{action:"derive",kind:"lod",ratio:1,level:1,parent:$p}')" "ratio one"
expect_derive_fail INVALID_OPTION "$(jq -cn --argjson p "$BASE_PARENT" '{action:"derive",kind:"lod",ratio:"0.5",level:1,parent:$p}')" "ratio string"
expect_derive_fail INVALID_OPTION "$(jq -cn --argjson p "$BASE_PARENT" '{action:"derive",kind:"lod",ratio:0.5,parent:$p}')" "lod missing level"
expect_derive_fail INVALID_OPTION "$(jq -cn --argjson p "$BASE_PARENT" '{action:"derive",kind:"lod",ratio:0.5,level:0,parent:$p}')" "lod zero level"
expect_derive_fail INVALID_OPTION "$(jq -cn --argjson p "$BASE_PARENT" '{action:"derive",kind:"collision",ratio:0.5,level:1,parent:$p}')" "collision with level"
expect_derive_fail INVALID_OPTION "$(jq -cn '{action:"derive",kind:"lod",ratio:0.5,level:1}')" "missing parent"
expect_derive_fail INVALID_OPTION "$(jq -cn --arg sha "$(printf 'A%.0s' {1..64})" '{action:"derive",kind:"lod",ratio:0.5,level:1,parent:{sha256:$sha}}')" "uppercase parent digest"
expect_derive_fail INVALID_OPTION "$(jq -cn --argjson p "$BASE_PARENT" '{action:"derive",kind:"lod",ratio:0.5,level:1,parent:$p,min_part_triangles:0}')" "zero min floor"
expect_derive_fail INVALID_OPTION "$(jq -cn --argjson p "$BASE_PARENT" '{action:"derive",kind:"lod",ratio:0.5,level:1,parent:$p,weld_duplicate_vertices:1}')" "non-boolean weld"
expect_derive_fail INVALID_OPTION "$(jq -cn --argjson p "$BASE_PARENT" '{action:"derive",kind:"lod",ratio:0.5,level:1,parent:$p,max_bounds_error_ratio:0}')" "zero bounds ratio"
expect_derive_fail INVALID_OPTION "$(jq -cn --argjson p "$BASE_PARENT" '{action:"derive",kind:"lod",ratio:0.5,level:1,parent:$p,max_surface_error_ratio:1.1}')" "surface ratio above one"
expect_derive_fail BOUNDS_MISALIGNED "$(jq -cn --argjson p "$BASE_PARENT" '{action:"derive",kind:"lod",ratio:0.5,level:1,parent:$p,max_bounds_error_ratio:0.00001}')" "bounds tolerance exceeded"
expect_derive_fail SURFACE_ERROR_EXCEEDED "$(jq -cn --argjson p "$BASE_PARENT" '{action:"derive",kind:"lod",ratio:0.5,level:1,parent:$p,max_surface_error_ratio:0.0001}')" "surface tolerance exceeded"
expect_derive_fail NO_REDUCTION "$(jq -cn --argjson p "$BASE_PARENT" '{action:"derive",kind:"lod",ratio:0.5,level:1,parent:$p,weld_duplicate_vertices:false}')" "constraints block reduction"
run_probe "$NEG_SESSION" "$WORK/reports/negative.probe_after.json"
assert_same_json "$WORK/reports/negative.probe_before.json" "$WORK/reports/negative.probe_after.json" "derive failure rollback"
shutdown_session "$NEG_SESSION"

# Minimal cube asset cannot produce a reduced LOD; verify says so explicitly.
start_session minimal_negative
MIN_SESSION="$LAST_SESSION"
open_glb_copy "$MIN_SESSION" "$WORK/src/minimal.glb" "$WORK/work/minimal_run.blend" "minimal"
run_probe "$MIN_SESSION" "$WORK/reports/minimal.probe_before.json"
MIN_PARAMS=$(jq -cn --arg sha "$MIN_SHA" --argjson bytes "$MIN_BYTES" '{action:"derive",kind:"lod",ratio:0.5,level:1,parent:{sha256:$sha,bytes:$bytes}}')
run_opt "$MIN_SESSION" "$MIN_PARAMS" "$WORK/reports/minimal.derive.json"
jq -e '.ok == false and .changed == false and .error.code == "NO_REDUCTION" and
  .error.details.eligible_parts == 0 and .error.details.min_part_triangles == 16 and
  .error.details.source_triangles == 12 and
  (.error.details.policies | map(.policy)) == ["preserved_minimal"]' \
  "$WORK/reports/minimal.derive.json" >/dev/null || { cat "$WORK/reports/minimal.derive.json" >&2; fail "minimal asset policy wrong"; }
run_probe "$MIN_SESSION" "$WORK/reports/minimal.probe_after.json"
assert_same_json "$WORK/reports/minimal.probe_before.json" "$WORK/reports/minimal.probe_after.json" "minimal reject leaves scene unchanged"
shutdown_session "$MIN_SESSION"

# Derive requires a disposable copy (D.filepath), and unsupported content is rejected before writes.
start_session no_copy
import_glb "$LAST_SESSION" "$WORK/src/minimal.glb" "nocopy"
NOCopy_PARAMS=$(jq -cn --arg sha "$MIN_SHA" --argjson bytes "$MIN_BYTES" '{action:"derive",kind:"lod",ratio:0.5,level:1,parent:{sha256:$sha,bytes:$bytes}}')
run_opt "$LAST_SESSION" "$NOCopy_PARAMS" "$WORK/reports/nocopy.derive.json"
jq -e '.ok == false and .changed == false and .error.code == "NOT_DISPOSABLE_COPY"' \
  "$WORK/reports/nocopy.derive.json" >/dev/null || fail "non-copy derive was not rejected"
shutdown_session "$LAST_SESSION"

start_session unsupported_negative
UNS_SESSION="$LAST_SESSION"
USHA=$(sha_of "$WORK/candidates/unsupported.glb")
UBYTES=$(stat -c%s "$WORK/candidates/unsupported.glb")
open_glb_copy "$UNS_SESSION" "$WORK/candidates/unsupported.glb" "$WORK/work/unsupported_run.blend" "unsupported"
run_probe "$UNS_SESSION" "$WORK/reports/unsupported.probe_before.json"
UNS_PARAMS=$(jq -cn --arg sha "$USHA" --argjson bytes "$UBYTES" '{action:"derive",kind:"lod",ratio:0.5,level:1,parent:{sha256:$sha,bytes:$bytes}}')
run_opt "$UNS_SESSION" "$UNS_PARAMS" "$WORK/reports/unsupported.derive.json"
jq -e '.ok == false and .changed == false and .error.code == "UNSUPPORTED_CONTENT" and
  .error.details.type == "CAMERA"' "$WORK/reports/unsupported.derive.json" >/dev/null \
  || fail "camera GLB was not rejected as unsupported content"
run_probe "$UNS_SESSION" "$WORK/reports/unsupported.probe_after.json"
assert_same_json "$WORK/reports/unsupported.probe_before.json" "$WORK/reports/unsupported.probe_after.json" "unsupported derive leaves scene unchanged"
shutdown_session "$UNS_SESSION"

# ---------------------------------------------------------------------------
# 5. Build corrupt/alternative artifacts and prove verify rejects them.
# ---------------------------------------------------------------------------
log "5. Verify rejections for shells, fake shapes, boxes, missing parts, content and chains"
make_candidate() {
  local label="$1" source_glb="$2" code_file="$3"
  start_session "cand_${label}"
  local session="$LAST_SESSION"
  run_glb "$session" "$(jq -cn --arg path "$source_glb" '{action:"import",path:$path}')" "$WORK/reports/cand_${label}.import.json"
  ba --session "$session" session.save --path "$WORK/candidates/${label}.blend" >/dev/null
  ba --session "$session" session.open --path "$WORK/candidates/${label}.blend" >/dev/null
  run_path "$session" "$code_file" "" "$WORK/reports/cand_${label}.code.json"
  run_glb "$session" "$(jq -cn --arg path "$WORK/candidates/${label}.glb" '{action:"export",path:$path}')" "$WORK/reports/cand_${label}.export.json"
  [[ -f "$WORK/candidates/${label}.glb" ]] || fail "candidate $label was not exported"
  shutdown_session "$session"
}

cat > "$WORK/candidates/missing.js" <<'JS'
const bracket = D.objects.get("Bracket");
D.objects.remove(bracket, { do_unlink: true });
return { ok: true };
JS
cat > "$WORK/candidates/misplaced.js" <<'JS'
const shell = D.objects.get("Shell");
const mat = D.materials.get("ShellPaint");
const me = D.meshes.new("TinyBox");
me.from_pydata(
  [[-0.01,-0.01,-0.01],[0.01,-0.01,-0.01],[0.01,0.01,-0.01],[-0.01,0.01,-0.01],
   [-0.01,-0.01,0.01],[0.01,-0.01,0.01],[0.01,0.01,0.01],[-0.01,0.01,0.01]],
  [],
  [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]
);
me.update();
if (mat) me.materials.append(mat);
me.uv_layers.new({ name: "UVMap" });
shell.data = me;
shell.location = [2.0, 2.0, 2.0];
C.view_layer.update();
return { ok: true };
JS
cat > "$WORK/candidates/alien.js" <<'JS'
const shell = D.objects.get("Shell");
const me = shell.data;
let minZ = Infinity, maxZ = -Infinity;
for (let i = 0; i < me.vertices.length; i++) {
  const z = me.vertices[i].co.z;
  if (z < minZ) minZ = z;
  if (z > maxZ) maxZ = z;
}
const lo = minZ + (maxZ - minZ) * 0.2;
const hi = maxZ - (maxZ - minZ) * 0.2;
let target = -1;
for (let i = 0; i < me.vertices.length; i++) {
  const p = me.vertices[i].co;
  if (p.z > lo && p.z < hi) { target = i; break; }
}
if (target < 0) throw new Error("no interior vertex for alien-shape candidate");
me.vertices[target].co.z += 0.02;
me.update();
C.view_layer.update();
return { target: target, z: me.vertices[target].co.z };
JS
cat > "$WORK/candidates/zero.js" <<'JS'
const me = D.objects.get("Shell").data;
for (let i = 0; i < me.vertices.length; i++) {
  me.vertices[i].co.x = 0;
  me.vertices[i].co.y = 0;
  me.vertices[i].co.z = 0;
}
me.update();
C.view_layer.update();
return { ok: true };
JS

make_candidate missing "$WORK/out/lod1.glb" "$WORK/candidates/missing.js"
make_candidate misplaced "$WORK/out/collision.glb" "$WORK/candidates/misplaced.js"
make_candidate alien "$WORK/out/lod1.glb" "$WORK/candidates/alien.js"
make_candidate zero "$WORK/out/lod1.glb" "$WORK/candidates/zero.js"

# Same geometry, different bytes/digest: mutate only asset.generator in the JSON chunk.
python3 - "$FIX/base.glb" "$WORK/candidates/base_metadata.glb" <<'PY'
import json, struct, sys
src, dst = sys.argv[1:3]
blob = open(src, "rb").read()
magic, version, total = struct.unpack_from("<III", blob, 0)
assert magic == 0x46546C67 and version == 2 and total == len(blob)
jlen, jtype = struct.unpack_from("<II", blob, 12)
assert jtype == 0x4E4F534A
doc = json.loads(blob[20:20 + jlen])
rest = blob[20 + jlen:]
doc["asset"]["generator"] = str(doc["asset"].get("generator", "")) + " (metadata rewrite test)"
jbytes = json.dumps(doc, separators=(",", ":")).encode("utf-8")
jbytes += b" " * ((4 - len(jbytes) % 4) % 4)
body = struct.pack("<II", len(jbytes), 0x4E4F534A) + jbytes + rest
open(dst, "wb").write(struct.pack("<III", 0x46546C67, 2, 12 + len(body)) + body)
PY

verify_candidate() {
  local label="$1" glb="$2" kind="$3" expected_file="$4" prev_json="$5" expected_code="$6"
  local sha bytes params
  sha=$(sha_of "$glb")
  bytes=$(stat -c%s "$glb")
  start_session "negverify_${label}"
  local session="$LAST_SESSION"
  import_glb "$session" "$glb" "negverify_${label}"
  run_probe "$session" "$WORK/reports/neg_${label}.probe_before.json"
  params=$(jq -cn --arg kind "$kind" --arg sha "$sha" --argjson bytes "$bytes" --arg path "$glb" \
    --argjson prev "$prev_json" --slurpfile exp "$expected_file" \
    '{action:"verify",kind:$kind,expected:$exp[0],artifact:{sha256:$sha,bytes:$bytes,path:$path}}
     + (if $prev == null then {} else {previous_triangles:$prev} end)')
  run_opt "$session" "$params" "$WORK/reports/neg_${label}.verify.json"
  jq -e --arg code "$expected_code" '
    .ok == false and .changed == false and
    (.error.code == $code or (((.error.details.failures // []) | map(.code) | index($code)) != null))
  ' "$WORK/reports/neg_${label}.verify.json" >/dev/null \
    || { echo "verify $label expected $expected_code" >&2; cat "$WORK/reports/neg_${label}.verify.json" >&2; fail "verify candidate $label wrong failure"; }
  run_probe "$session" "$WORK/reports/neg_${label}.probe_after.json"
  assert_same_json "$WORK/reports/neg_${label}.probe_before.json" "$WORK/reports/neg_${label}.probe_after.json" "verify $label read-only"
  shutdown_session "$session"
}
verify_candidate base_metadata "$WORK/candidates/base_metadata.glb" lod "$WORK/reports/lod1.derive.json" null GEOMETRY_MISMATCH
verify_candidate missing "$WORK/candidates/missing.glb" lod "$WORK/reports/lod1.derive.json" null PART_MAPPING_MISMATCH
verify_candidate misplaced "$WORK/candidates/misplaced.glb" collision "$WORK/reports/collision.derive.json" null BOUNDS_MISALIGNED
verify_candidate alien "$WORK/candidates/alien.glb" lod "$WORK/reports/lod1.derive.json" null GEOMETRY_MISMATCH
verify_candidate zero "$WORK/candidates/zero.glb" lod "$WORK/reports/lod1.derive.json" null EMPTY_MESH
verify_candidate unsupported "$WORK/candidates/unsupported.glb" lod "$WORK/reports/lod1.derive.json" null UNSUPPORTED_CONTENT
LOD2_TRIANGLES=$(jq -r '.artifact.triangles' "$WORK/reports/lod2.derive.json")
verify_candidate chain_bad "$WORK/out/lod2.glb" lod "$WORK/reports/lod2.derive.json" "$LOD2_TRIANGLES" CHAIN_NOT_DECREASING

# Alien replacement keeps bounds and triangle count but fails geometry fingerprint.
jq -e '
  (.error.details.failures | map(.code) | index("BOUNDS_MISALIGNED")) == null and
  any(.error.details.failures[]; .code == "GEOMETRY_MISMATCH" and .details.kind == "fingerprint_mismatch")
' "$WORK/reports/neg_alien.verify.json" >/dev/null || fail "alien replacement was not caught by geometry fingerprint"
# Base copy with changed digest still reports duplicate/no reduction failures too.
jq -e '
  (.error.details.failures | map(.code) | index("DUPLICATE_OF_PARENT")) != null and
  (.error.details.failures | map(.code) | index("NO_REDUCTION")) != null
' "$WORK/reports/neg_base_metadata.verify.json" >/dev/null || fail "base metadata rewrite did not report duplicate/no reduction"
# Zero-area shell candidate must report EMPTY_MESH directly.
jq -e '.error.code == "EMPTY_MESH"' "$WORK/reports/neg_zero.verify.json" >/dev/null \
  || fail "zero-area shell did not report EMPTY_MESH"

# Verify rejects a mutated expected object rather than trusting forged evidence.
start_session forged_expected
FORGE_SESSION="$LAST_SESSION"
import_glb "$FORGE_SESSION" "$WORK/out/lod1.glb" "forge"
LOD1_SHA=$(sha_of "$WORK/out/lod1.glb")
LOD1_BYTES=$(stat -c%s "$WORK/out/lod1.glb")
FORGE_PARAMS=$(jq -cn --arg sha "$LOD1_SHA" --argjson bytes "$LOD1_BYTES" \
  --arg path "$WORK/out/lod1.glb" --slurpfile exp "$WORK/reports/lod1.derive.json" \
  '{action:"verify",kind:"lod",expected:($exp[0] | .reduced = false),artifact:{sha256:$sha,bytes:$bytes,path:$path}}')
run_opt "$FORGE_SESSION" "$FORGE_PARAMS" "$WORK/reports/forged.verify.json"
jq -e '.ok == false and .changed == false and .error.code == "INVALID_EXPECTED"' \
  "$WORK/reports/forged.verify.json" >/dev/null || fail "forged expected was not rejected"
shutdown_session "$FORGE_SESSION"

# ---------------------------------------------------------------------------
# 6. Source preservation, raw parsed outputs, scripts/inspect.js and images.
# ---------------------------------------------------------------------------
log "6. Independent raw GLB, inspect.js, probe and source-preservation checks"
cat > "$WORK/check_outputs.py" <<'PY'
import hashlib
import json
import math
import os
import sys

work = sys.argv[1]
sys.path.insert(0, work)
from parse_glb import load_glb, image_bytes, parse_glb, png_pixels


def load(rel):
    return json.load(open(os.path.join(work, rel), encoding="utf-8"))


def close(a, b, tol=1e-5):
    return abs(a - b) <= tol


def vec_close(a, b, tol=1e-5):
    return len(a) == len(b) and all(close(a[i], b[i], tol) for i in range(len(a)))


def bounds_close(a, b, tol=1e-5):
    if a is None or b is None:
        return a is b
    return vec_close(a["min"], b["min"], tol) and vec_close(a["max"], b["max"], tol)


def bounds_delta(a, b):
    if a is None or b is None:
        return 0.0
    return max(max(abs(a["min"][i] - b["min"][i]), abs(a["max"][i] - b["max"][i])) for i in range(3))


def file_digest(path):
    data = open(path, "rb").read()
    return hashlib.sha256(data).hexdigest(), len(data)


base_raw = load("reports/base.raw.json")
base_nodes = {node["id"]: node for node in base_raw["nodes"]}
assert base_raw["triangles"] == 2060, base_raw["triangles"]
assert set(base_nodes) == {"asset-root", "bracket", "shell"}, base_nodes.keys()
assert base_nodes["asset-root"]["triangles"] == 0
assert base_nodes["bracket"]["triangles"] == 12
assert base_nodes["shell"]["triangles"] == 2048
assert base_nodes["bracket"]["parent"] == "asset-root"
assert base_nodes["shell"]["parent"] == "asset-root"
assert base_nodes["shell"]["label"] == "Shell Body"
assert sorted(base_raw["materials"]) == ["BracketMetal", "ShellPaint"]
assert len(base_raw["images"]) == 1 and base_raw["images"][0]["width"] == 8
assert base_raw["images"][0]["height"] == 8
assert base_raw["images"][0]["mime"] == "image/png"

base_images = image_bytes(os.path.join(work, "src/base.glb"))
assert len(base_images) == 1
base_pixels = png_pixels(base_images[0][1])
assert base_pixels[:3] == (8, 8, 4)

expected = {
    "lod1": {"total": 1036, "shell": 1024, "kind": "lod", "level": 1, "prev": None, "ratio": 0.5},
    "lod2": {"total": 524, "shell": 512, "kind": "lod", "level": 2, "prev": 1036, "ratio": 0.25},
    "collision": {"total": 422, "shell": 410, "kind": "collision", "level": None, "prev": None, "ratio": 0.2},
}
required_checks = [
    "supported_content", "non_empty", "part_mapping_complete", "hierarchy_preserved",
    "materials_preserved", "images_preserved", "triangle_reduction", "no_part_increase",
    "bounds_within_tolerance", "surface_error_within_tolerance", "geometry_changed",
    "alignment", "coverage", "complexity", "not_duplicate_of_base_glb", "all_ok",
]

for label, exp in expected.items():
    derive = load("reports/%s.derive.json" % label)
    verify = load("reports/%s.verify.json" % label)
    inspect = load("reports/%s.inspect.json" % label)
    raw = load("reports/%s.raw.json" % label)
    out_path = os.path.join(work, "out", label + ".glb")
    out_sha, out_bytes = file_digest(out_path)

    assert derive["schema"] == "bk.optimize.derive/1"
    assert derive["ok"] is True and derive["changed"] is True and derive["reduced"] is True
    assert derive["kind"] == exp["kind"] and derive["level"] == exp["level"]
    assert derive["parent"]["sha256"] == base_raw["sha256"]
    assert derive["parent"]["bytes"] == base_raw["bytes"]
    assert derive["parent"]["digest_source"] == "caller_supplied"
    params = derive["parameters"]
    assert params["kind"] == exp["kind"] and params["ratio"] == exp["ratio"]
    assert params["min_part_triangles"] == 16
    assert params["max_bounds_error_ratio"] == 0.02
    assert params["max_surface_error_ratio"] == 0.05
    assert params["units"] == "meters"
    assert params["axes"] == {"up": "Z", "width": "X", "front": "-Y"}
    assert derive["tool_versions"]["baku"] == {
        "version": "0.7.5", "commit": "9664773", "date": "2026-12-18",
    }
    assert derive["tool_versions"]["blender"] == "5.3.0"
    assert derive["tool_versions"]["device"] == "CPU"
    assert all(derive["checks"].get(k) is True for k in required_checks), derive["checks"]
    assert derive["source"]["triangles"] == 2060
    assert derive["artifact"]["triangles"] == exp["total"]
    assert derive["measurements"]["triangles"] == {
        "source": 2060,
        "artifact": exp["total"],
        "removed": 2060 - exp["total"],
        "kept_ratio": exp["total"] / 2060.0,
        "reduced": True,
    }
    assert derive["measurements"]["bounds"]["within_tolerance"] is True
    assert derive["measurements"]["surface"]["within_tolerance"] is True
    assert derive["measurements"]["surface"]["max_error_m"] > 0
    assert derive["measurements"]["surface"]["rms_error_m"] > 0
    assert derive["measurements"]["surface"]["rms_error_m"] <= derive["measurements"]["surface"]["max_error_m"]
    assert derive["measurements"]["surface"]["method"] == "source_world_vertices_to_artifact_surface"
    assert derive["measurements"]["surface"]["units"] == "meters"
    assert derive["measurements"]["surface"]["vertex_samples"] == 4120
    assert derive["measurements"]["parts"] == {
        "total": 3, "meshes": 2, "empties": 1, "reduced_meshes": 1, "preserved_meshes": 1,
    }
    mapping = {item["source_id"]: item for item in derive["part_mapping"]}
    assert set(mapping) == {"asset-root", "bracket", "shell"}
    assert mapping["asset-root"]["policy"] == "preserved_empty"
    assert mapping["bracket"]["policy"] == "preserved_minimal"
    assert mapping["bracket"]["source_triangles"] == 12 and mapping["bracket"]["output_triangles"] == 12
    assert mapping["shell"]["policy"] == "decimated"
    assert mapping["shell"]["source_triangles"] == 2048
    assert mapping["shell"]["output_triangles"] == exp["shell"]
    assert mapping["shell"]["welded_vertices"] == 3007
    assert mapping["shell"]["weld_before_vertices"] == 4096
    assert mapping["shell"]["weld_after_vertices"] == 1089
    assert mapping["shell"]["bounds_delta_m"] <= derive["measurements"]["bounds"]["tolerance_m"]
    assert mapping["shell"]["surface_error_m"] <= derive["measurements"]["surface"]["tolerance_m"]
    assert derive["source"]["images"] == [{"name": "tex", "size": [8, 8], "packed": True}]
    assert derive["artifact"]["images"] == derive["source"]["images"]

    # Fresh output readback and inspect.js agreement.
    assert verify["schema"] == "bk.optimize.verify/1"
    assert verify["ok"] is True and verify["read_only"] is True and verify["changed"] is False
    assert verify["kind"] == exp["kind"] and verify["level"] == exp["level"]
    assert verify["parent"] == derive["parent"]
    assert verify["artifact"]["sha256"] == out_sha == raw["sha256"]
    assert verify["artifact"]["bytes"] == out_bytes == raw["bytes"]
    assert out_sha != base_raw["sha256"]
    assert all(verify["checks"].get(k) is True for k in required_checks), verify["checks"]
    assert verify["measurements"]["triangles"]["artifact"] == exp["total"]
    assert verify["measurements"]["bounds"]["within_tolerance"] is True
    assert verify["measurements"]["readback"]["matches_expected_geometry"] is True
    assert verify["measurements"]["readback"]["bounds_max_delta_vs_expected_m"] <= 1e-6
    assert verify["measurements"]["surface"]["within_tolerance"] is True
    assert close(verify["measurements"]["surface"]["max_error_m"], derive["measurements"]["surface"]["max_error_m"], 1e-12)
    if exp["prev"] is None:
        assert verify["checks"]["chain_decreasing"] is None
        assert verify["measurements"]["chain"] is None
    else:
        assert verify["checks"]["chain_decreasing"] is True
        assert verify["measurements"]["chain"] == {
            "previous_triangles": exp["prev"],
            "artifact_triangles": exp["total"],
            "decreasing": True,
        }

    raw_nodes = {node["id"]: node for node in raw["nodes"]}
    assert set(raw_nodes) == set(base_nodes)
    for node_id in ("asset-root", "bracket", "shell"):
        rn = raw_nodes[node_id]
        bn = base_nodes[node_id]
        assert rn["name"] == bn["name"] and rn["label"] == bn["label"] and rn["parent"] == bn["parent"]
        assert rn["triangles"] == (
            0 if node_id == "asset-root" else 12 if node_id == "bracket" else exp["shell"]
        )
        if bn["bounds"] is not None:
            assert bounds_close(rn["bounds"], derive["artifact"]["parts"][
                [p["id"] for p in derive["artifact"]["parts"]].index(node_id)
            ]["bounds"], 1e-6)
    assert raw["triangles"] == exp["total"]
    assert raw["external_uris"] == 0
    assert bounds_close(raw["bounds"], derive["artifact"]["bounds"], 1e-6)
    assert vec_close(raw["dimensions"], derive["artifact"]["dimensions"], 1e-6)
    assert sorted(raw["materials"]) == sorted(derive["artifact"]["materials"])
    assert len(raw["images"]) == 1
    assert raw["images"][0]["name"] == "tex" and raw["images"][0]["mime"] == "image/png"
    assert raw["images"][0]["width"] == 8 and raw["images"][0]["height"] == 8
    out_images = image_bytes(out_path)
    assert len(out_images) == 1
    assert png_pixels(out_images[0][1]) == base_pixels, "decoded texture pixels changed"

    # Raw bounds error agrees with the report and stays in tolerance.
    raw_global_delta = bounds_delta(base_raw["bounds"], raw["bounds"])
    raw_part_delta = 0.0
    for node_id, bn in base_nodes.items():
        if bn["bounds"] is not None:
            raw_part_delta = max(raw_part_delta, bounds_delta(bn["bounds"], raw_nodes[node_id]["bounds"]))
    raw_bounds_delta = max(raw_global_delta, raw_part_delta)
    tol_m = derive["measurements"]["bounds"]["tolerance_m"]
    assert raw_bounds_delta <= tol_m + 1e-9, (label, raw_bounds_delta, tol_m)
    assert close(raw_bounds_delta, derive["measurements"]["bounds"]["max_delta_m"], 1e-5)
    assert verify["measurements"]["bounds"]["max_delta_m"] <= tol_m + 1e-9
    assert verify["artifact_scene"]["triangles"] == exp["total"]
    assert verify["artifact_scene"]["fingerprint"] == derive["artifact"]["fingerprint"]
    assert bounds_close(verify["artifact_scene"]["bounds"], raw["bounds"], 1e-5)

    # Existing inspect.js agrees on parts, IDs, labels, parents and counts.
    assert inspect["complete"] is True and inspect["duplicate_ids"] == []
    inspect_parts = {part["id"]: part for part in inspect["parts"]}
    assert set(inspect_parts) == set(base_nodes)
    assert inspect["triangles"] == exp["total"]
    assert bounds_close(inspect["bounds"], raw["bounds"], 1e-5)
    for part in derive["artifact"]["parts"]:
        ip = inspect_parts[part["id"]]
        assert ip["name"] == part["name"] and ip["label"] == part["label"]
        assert ip["parent"] == part["parent"] and ip["type"] == part["type"]
        assert ip["triangles"] == part["triangles"]
        if part["bounds"] is not None:
            assert bounds_close(ip["bounds"], part["bounds"], 1e-5)
    inspect_dims = [inspect["bounds"]["max"][i] - inspect["bounds"]["min"][i] for i in range(3)]
    assert vec_close(inspect_dims, derive["artifact"]["dimensions"], 1e-5)

    # Derive changed only eligible MESH geometry on the disposable copy.
    before = load("reports/%s.derive_probe_before.json" % label)
    after = load("reports/%s.derive_probe_after.json" % label)
    assert before["filepath"] == after["filepath"] and before["filepath"] != ""
    assert before["active"] == after["active"]
    assert before["selected"] == after["selected"]
    assert before["materials"] == after["materials"]
    assert before["images"] == after["images"]
    assert before["datablocks"]["objects"] == after["datablocks"]["objects"]
    assert len(after["datablocks"]["meshes"]) == len(before["datablocks"]["meshes"])
    assert "ShellMesh" not in after["datablocks"]["meshes"]
    assert not any("BK_Optimize_Work_" in name for name in after["datablocks"]["meshes"])
    b_objects = {o["name"]: o for o in before["objects"]}
    a_objects = {o["name"]: o for o in after["objects"]}
    assert set(b_objects) == set(a_objects)
    for name in b_objects:
        bo, ao = b_objects[name], a_objects[name]
        for key in ("type", "id", "label", "parent", "location", "rotation", "scale", "matrix_world"):
            assert bo[key] == ao[key], (label, name, key, bo[key], ao[key])
    assert b_objects["AssetRoot"] == a_objects["AssetRoot"]
    assert b_objects["Bracket"] == a_objects["Bracket"]
    shell_before = b_objects["Shell"]["mesh"]
    shell_after = a_objects["Shell"]["mesh"]
    assert shell_before["triangles"] == 2048
    assert shell_after["triangles"] == exp["shell"]
    assert shell_before["fingerprint"] != shell_after["fingerprint"]
    assert shell_after["materials"] == shell_before["materials"]
    assert shell_after["uv_layers"] == shell_before["uv_layers"]

    # Success verify probes were read-only.
    vb = load("reports/%s.verify_probe_before.json" % label)
    va = load("reports/%s.verify_probe_after.json" % label)
    assert vb == va

# Raw parsed chain order and collision behavior.
lod1_raw = load("reports/lod1.raw.json")
lod2_raw = load("reports/lod2.raw.json")
collision_raw = load("reports/collision.raw.json")
assert base_raw["triangles"] == 2060 > lod1_raw["triangles"] == 1036 > lod2_raw["triangles"] == 524
assert collision_raw["triangles"] == 422 < base_raw["triangles"]
assert lod1_raw["nodes"] and lod2_raw["nodes"] and collision_raw["nodes"]

# Negative candidate evidence.
alien_verify = load("reports/neg_alien.verify.json")
assert alien_verify["ok"] is False and alien_verify["changed"] is False
alien_codes = [f["code"] for f in alien_verify["error"]["details"]["failures"]]
assert "GEOMETRY_MISMATCH" in alien_codes and "BOUNDS_MISALIGNED" not in alien_codes
assert any(f["code"] == "GEOMETRY_MISMATCH" and f.get("details", {}).get("kind") == "fingerprint_mismatch"
           for f in alien_verify["error"]["details"]["failures"])
alien_raw = parse_glb(os.path.join(work, "candidates", "alien.glb"))
assert alien_raw["triangles"] == lod1_raw["triangles"] == 1036
alien_nodes = {n["id"]: n for n in alien_raw["nodes"]}
lod1_nodes = {n["id"]: n for n in lod1_raw["nodes"]}
assert alien_nodes["shell"]["triangles"] == lod1_nodes["shell"]["triangles"] == 1024
assert bounds_delta(alien_raw["bounds"], lod1_raw["bounds"]) <= 0.014709012396893005 + 1e-9

misplaced_verify = load("reports/neg_misplaced.verify.json")
misplaced_codes = [f["code"] for f in misplaced_verify["error"]["details"]["failures"]]
assert "BOUNDS_MISALIGNED" in misplaced_codes
misplaced_raw = parse_glb(os.path.join(work, "candidates", "misplaced.glb"))
assert bounds_delta(misplaced_raw["bounds"], collision_raw["bounds"]) > 0.014709012396893005

missing_raw = parse_glb(os.path.join(work, "candidates", "missing.glb"))
assert set(n["id"] for n in missing_raw["nodes"]) == {"asset-root", "shell"}
assert missing_raw["triangles"] == 1024
missing_verify = load("reports/neg_missing.verify.json")
assert "PART_MAPPING_MISMATCH" in [f["code"] for f in missing_verify["error"]["details"]["failures"]]

base_meta_raw = parse_glb(os.path.join(work, "candidates", "base_metadata.glb"))
assert base_meta_raw["sha256"] != base_raw["sha256"]
assert base_meta_raw["triangles"] == base_raw["triangles"] == 2060
assert bounds_close(base_meta_raw["bounds"], base_raw["bounds"], 1e-9)
base_meta_verify = load("reports/neg_base_metadata.verify.json")
base_meta_codes = [f["code"] for f in base_meta_verify["error"]["details"]["failures"]]
assert "DUPLICATE_OF_PARENT" in base_meta_codes and "NO_REDUCTION" in base_meta_codes

assert load("reports/neg_zero.verify.json")["error"]["code"] == "EMPTY_MESH"
assert load("reports/neg_unsupported.verify.json")["error"]["code"] == "UNSUPPORTED_CONTENT"
assert load("reports/neg_chain_bad.verify.json")["error"]["code"] == "CHAIN_NOT_DECREASING"
assert load("reports/forged.verify.json")["error"]["code"] == "INVALID_EXPECTED"
assert load("reports/minimal.derive.json")["error"]["code"] == "NO_REDUCTION"
assert load("reports/unsupported.derive.json")["error"]["code"] == "UNSUPPORTED_CONTENT"
assert load("reports/nocopy.derive.json")["error"]["code"] == "NOT_DISPOSABLE_COPY"
print("ok: raw GLB parse, fresh readback, inspect.js, texture pixels, probes and rejection evidence match")
PY
python3 "$WORK/check_outputs.py" "$WORK"

[[ "$(tree_hash "$FIX")" == "$SRC_HASH" ]] || fail "source fixture tree changed during optimization test"
[[ "$(sha_of "$FIX/source.blend")" == "$SOURCE_SHA" ]] || fail "source.blend changed"
[[ "$(sha_of "$FIX/base.glb")" == "$BASE_SHA" ]] || fail "final base GLB changed"
[[ "$(sha_of "$FIX/tex.png")" == "$TEX_SHA" ]] || fail "source texture changed"
for label in lod1 lod2 collision; do
  [[ -s "$WORK/out/${label}.glb" ]] || fail "missing output $label"
  [[ "$(sha_of "$WORK/out/${label}.glb")" != "$BASE_SHA" ]] || fail "output $label duplicates base digest"
done
[[ ! -e "$FIX/lod1.glb" && ! -e "$FIX/lod2.glb" && ! -e "$FIX/collision.glb" ]] \
  || fail "optimization outputs leaked into source fixture"

log "all optimization checks passed"

