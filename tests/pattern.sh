#!/usr/bin/env bash
# Pattern array and seeded surface scatter regression tests against Baku 0.7.5.
#
# Uses BK_BA when set, otherwise `ba` on PATH. See docs/runtime.md for the
# pinned runtime install. Covers radial arrays around an asymmetric pivot and
# non-principal axis, unequal-length open and closed path polylines, area-
# weighted scatter over triangles of different areas (including an independent
# material-bearing small source scattered onto a separately transformed
# surface), same-seed reproducibility and changed-seed differences, metric
# scenes, whole-batch name/ID preflight, structured pre-write failures,
# post-write rollback and save/reopen.
#
# Environment:
#   BK_BA         path to the ba 0.7.5 executable
#   PATTERN_KEEP  set to 1 to keep the temporary output directory

set -euo pipefail

ROOT=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
PATTERN="$ROOT/scripts/pattern.js"
INSPECT="$ROOT/scripts/inspect.js"
log() { printf '== %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

[[ -f "$PATTERN" ]] || fail "missing $PATTERN"
[[ -f "$INSPECT" ]] || fail "missing $INSPECT"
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

WORK=$(mktemp -d "${TMPDIR:-/tmp}/bkpat.XXXXXX")
RT="$WORK/r"
mkdir -p "$RT"
export BAKU_GPU=0

S_BASE="bkpat-base-$$"
S_RAD="bkpat-rad-$$"
S_RAD2="bkpat-rad2-$$"
S_PATH="bkpat-path-$$"
S_PATHC="bkpat-pathc-$$"
S_SCAT="bkpat-scat-$$"
S_SURF="bkpat-surf-$$"
S_SURF_REOPEN="bkpat-surfreopen-$$"
S_SEED_A="bkpat-seeda-$$"
S_SEED_B="bkpat-seedb-$$"
S_SEED_C="bkpat-seedc-$$"
S_SCAT_REOPEN="bkpat-scatreopen-$$"
S_METRIC="bkpat-metric-$$"
S_METRIC_REOPEN="bkpat-metricreopen-$$"
S_VAL="bkpat-val-$$"
S_VAL2="bkpat-val2-$$"
S_COLL="bkpat-coll-$$"
S_ROLL_THROW="bkpat-rollthrow-$$"
S_ROLL_COLL="bkpat-rollcoll-$$"
S_ROLL_UNCAUGHT="bkpat-rolluncaught-$$"
SESSIONS="$S_BASE $S_RAD $S_RAD2 $S_PATH $S_PATHC $S_SCAT $S_SURF $S_SURF_REOPEN $S_SEED_A $S_SEED_B $S_SEED_C $S_SCAT_REOPEN $S_METRIC $S_METRIC_REOPEN $S_VAL $S_VAL2 $S_COLL $S_ROLL_THROW $S_ROLL_COLL $S_ROLL_UNCAUGHT"

ba() { "$BA" --runtime-dir "$RT" "$@"; }
close_session() { ba --session "$1" session.shutdown >/dev/null 2>&1 || true; }
cleanup() {
  local s
  for s in $SESSIONS; do close_session "$s"; done
  if [[ "${PATTERN_KEEP:-0}" == "1" ]]; then
    printf 'Kept test outputs: %s\n' "$WORK"
  else
    rm -rf "$WORK"
  fi
}
trap cleanup EXIT

reset_session() { ba --session "$1" session.reset --width 320 --height 240 >/dev/null; }
open_copy() {
  cp "$WORK/fixtures.blend" "$2"
  reset_session "$1"
  ba --session "$1" session.open --path "$2" >/dev/null
}
open_existing() {
  reset_session "$1"
  ba --session "$1" session.open --path "$2" >/dev/null
}
save_blend() { ba --session "$1" session.save --path "$2" >/dev/null; }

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
  if ! ba --session "$session" script.run --path "$script" --params "$params" > "$out" 2> "$out.err"; then
    echo "script failed in session $session: $script" >&2
    cat "$out" >&2 || true
    cat "$out.err" >&2 || true
    exit 1
  fi
  if ! jq -e '.truncated == false and (((.result | type) == "object") or ((.result_file | type) == "string"))' "$out" >/dev/null; then
    echo "script returned an invalid or truncated result in session $session" >&2
    head -c 2000 "$out" >&2 || true
    exit 1
  fi
  if ! extract_result_to "$out" "$out.result"; then
    echo "could not read script result in session $session" >&2
    exit 1
  fi
}

run_probe() {
  local session="$1" out="$2"
  if ! ba --session "$session" script.run --path "$WORK/probe.js" > "$out.raw" 2> "$out.err"; then
    echo "probe failed in session $session" >&2
    cat "$out.raw" >&2 || true
    cat "$out.err" >&2 || true
    exit 1
  fi
  if ! jq -e '.truncated == false and (((.result | type) == "object") or ((.result_file | type) == "string"))' "$out.raw" >/dev/null; then
    echo "probe returned an invalid result in session $session" >&2
    head -c 2000 "$out.raw" >&2 || true
    exit 1
  fi
  if ! extract_result_to "$out.raw" "$out"; then
    echo "could not read probe result in session $session" >&2
    exit 1
  fi
}

run_inspect() {
  local session="$1" out="$2"
  if ! ba --session "$session" script.run --path "$INSPECT" > "$out" 2> "$out.err"; then
    echo "inspect failed in session $session" >&2
    cat "$out" >&2 || true
    cat "$out.err" >&2 || true
    exit 1
  fi
  if ! jq -e '.truncated == false and (((.result | type) == "object") or ((.result_file | type) == "string"))' "$out" >/dev/null; then
    echo "inspect returned an invalid result in session $session" >&2
    exit 1
  fi
  if ! extract_result_to "$out" "$out.result"; then
    echo "could not read inspect result in session $session" >&2
    exit 1
  fi
}

run_pattern() {
  local session="$1" params="$2" out="$3"
  run_script "$session" "$PATTERN" "$params" "$out"
}

run_pattern_fail() {
  local session="$1" params="$2" out="$3" code="$4" needle="${5:-}"
  run_script "$session" "$PATTERN" "$params" "$out"
  if ! jq -e --arg code "$code" '
    .ok == false and .changed == false and
    (.error | type) == "object" and
    .error.code == $code and
    ((.error.message | type) == "string") and ((.error.message | length) > 0) and
    ((.error.hint | type) == "string") and ((.error.hint | length) > 0)
  ' "$out.result" >/dev/null; then
    echo "pattern failure envelope mismatch for $out (expected $code)" >&2
    cat "$out.result" >&2 || true
    exit 1
  fi
  if [[ -n "$needle" ]] && ! grep -q -- "$needle" "$out.result"; then
    echo "pattern failure message for $out did not contain '$needle'" >&2
    cat "$out.result" >&2 || true
    exit 1
  fi
}

cat > "$WORK/lib.py" <<'PY'
import json
import math


def load(path):
    with open(path) as f:
        return json.load(f)


def near(a, b, tol=1e-4):
    return abs(a - b) <= tol * max(1.0, abs(a), abs(b))


def vnear(a, b, tol=1e-4):
    return len(a) == len(b) and all(near(x, y, tol) for x, y in zip(a, b))


def near_tree(a, b, tol=1e-4):
    if isinstance(a, bool) or isinstance(b, bool):
        return a == b
    if isinstance(a, (int, float)) and isinstance(b, (int, float)):
        return near(float(a), float(b), tol)
    if a is None or b is None or isinstance(a, str) or isinstance(b, str):
        return a == b
    if isinstance(a, list) and isinstance(b, list):
        return len(a) == len(b) and all(near_tree(x, y, tol) for x, y in zip(a, b))
    if isinstance(a, dict) and isinstance(b, dict):
        return set(a.keys()) == set(b.keys()) and all(near_tree(a[k], b[k], tol) for k in a)
    return a == b


def vsub(a, b):
    return [a[0] - b[0], a[1] - b[1], a[2] - b[2]]


def vadd(a, b):
    return [a[0] + b[0], a[1] + b[1], a[2] + b[2]]


def vscale(a, s):
    return [a[0] * s, a[1] * s, a[2] * s]


def vdot(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def vcross(a, b):
    return [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]


def vlen(a):
    return math.sqrt(vdot(a, a))


def vnorm(a):
    l = vlen(a)
    assert l > 1e-12, a
    return [a[0] / l, a[1] / l, a[2] / l]


def mat_mul(a, b):
    out = [0.0] * 16
    for row in range(4):
        for col in range(4):
            s = 0.0
            for k in range(4):
                s += a[row * 4 + k] * b[k * 4 + col]
            out[row * 4 + col] = s
    return out


def transform_point(m, p):
    return [
        m[0] * p[0] + m[1] * p[1] + m[2] * p[2] + m[3],
        m[4] * p[0] + m[5] * p[1] + m[6] * p[2] + m[7],
        m[8] * p[0] + m[9] * p[1] + m[10] * p[2] + m[11],
    ]


def origin_of(m):
    return [m[3], m[7], m[11]]


def rot_axis4(axis, deg):
    x, y, z = vnorm(axis)
    a = math.radians(deg)
    c, s = math.cos(a), math.sin(a)
    t = 1.0 - c
    return [
        t * x * x + c, t * x * y - s * z, t * x * z + s * y, 0.0,
        t * x * y + s * z, t * y * y + c, t * y * z - s * x, 0.0,
        t * x * z - s * y, t * y * z + s * x, t * z * z + c, 0.0,
        0.0, 0.0, 0.0, 1.0,
    ]


def rot_about_pivot4(axis, deg, pivot):
    r = rot_axis4(axis, deg)
    rp = [
        r[0] * pivot[0] + r[1] * pivot[1] + r[2] * pivot[2],
        r[4] * pivot[0] + r[5] * pivot[1] + r[6] * pivot[2],
        r[8] * pivot[0] + r[9] * pivot[1] + r[10] * pivot[2],
    ]
    r[3] = pivot[0] - rp[0]
    r[7] = pivot[1] - rp[1]
    r[11] = pivot[2] - rp[2]
    return r


def frame4(tangent, up):
    t = vnorm(tangent)
    z = vnorm(vsub(up, vscale(t, vdot(up, t))))
    y = vnorm(vcross(z, t))
    return [
        t[0], y[0], z[0], 0.0,
        t[1], y[1], z[1], 0.0,
        t[2], y[2], z[2], 0.0,
        0.0, 0.0, 0.0, 1.0,
    ]


def find_obj(scene, name):
    matches = [o for o in scene["objects"] if o["name"] == name]
    assert len(matches) == 1, (name, len(matches))
    return matches[0]


def copy_rows(result):
    return [o for o in result["objects"] if o.get("type") == "MESH"]


def assert_unique_ids(scene):
    ids = [entry["id"] for entry in scene["ids"]]
    assert len(ids) == len(set(ids)), "duplicate bk_id values in scene"


def assert_same_source(before, after, name):
    assert find_obj(before, name) == find_obj(after, name), "source or unrelated object changed: " + name
PY

cat > "$WORK/probe.js" <<'JS'
C.view_layer.update();
const unitSettings = C.scene.unit_settings;
let S = 1;
if (
  unitSettings !== null &&
  unitSettings !== undefined &&
  unitSettings.system === "METRIC" &&
  Number.isFinite(unitSettings.scale_length) &&
  unitSettings.scale_length > 0
) {
  S = unitSettings.scale_length;
}
function items(coll) { const a = []; for (const x of coll.values()) a.push(x); return a; }
function byName(coll) {
  return items(coll).sort((a, b) => (String(a.name) < String(b.name) ? -1 : (String(a.name) > String(b.name) ? 1 : 0)));
}
function props(id) {
  const out = {};
  if (!id || typeof id.keys !== "function") return out;
  for (const key of id.keys()) {
    const v = id[key];
    if (v === null || typeof v === "number" || typeof v === "string" || typeof v === "boolean") out[key] = v;
    else if (Array.isArray(v)) out[key] = Array.from(v);
  }
  return out;
}
function vhash(me) {
  let h = 2166136261 >>> 0;
  const mix = (q) => {
    q = q >>> 0;
    h ^= q & 65535;
    h = Math.imul(h, 16777619) >>> 0;
    h ^= Math.floor(q / 65536) & 65535;
    h = Math.imul(h, 16777619) >>> 0;
  };
  const nv = me.vertices.length;
  const co = new Float32Array(nv * 3);
  if (nv > 0) me.vertices.foreach_get("co", co);
  for (let i = 0; i < co.length; i++) {
    let q = Math.round(co[i] * 1e6);
    if (q < 0) q += 4294967296;
    mix(q);
  }
  const nl = me.loops.length;
  const lv = new Int32Array(nl);
  if (nl > 0) me.loops.foreach_get("vertex_index", lv);
  for (let i = 0; i < nl; i++) mix(lv[i]);
  const nf = me.polygons.length;
  const pt = new Int32Array(nf);
  if (nf > 0) me.polygons.foreach_get("loop_total", pt);
  for (let i = 0; i < nf; i++) mix(pt[i]);
  return (h >>> 0).toString(16);
}
function mat16metric(m) {
  const o = [];
  for (let r = 0; r < 4; r++) {
    for (let c = 0; c < 4; c++) {
      let v = m[r][c];
      if (r < 3) v *= S;
      o.push(v);
    }
  }
  return o;
}
function meshInfo(ob) {
  const me = ob.data;
  const nv = me.vertices.length;
  const co = new Float32Array(nv * 3);
  if (nv > 0) me.vertices.foreach_get("co", co);
  const mw = ob.matrix_world;
  const min = [Infinity, Infinity, Infinity];
  const max = [-Infinity, -Infinity, -Infinity];
  for (let i = 0; i < nv; i++) {
    const x = co[3 * i], y = co[3 * i + 1], z = co[3 * i + 2];
    const w = [
      S * (mw[0][0] * x + mw[0][1] * y + mw[0][2] * z + mw[0][3]),
      S * (mw[1][0] * x + mw[1][1] * y + mw[1][2] * z + mw[1][3]),
      S * (mw[2][0] * x + mw[2][1] * y + mw[2][2] * z + mw[2][3]),
    ];
    for (let a = 0; a < 3; a++) {
      if (w[a] < min[a]) min[a] = w[a];
      if (w[a] > max[a]) max[a] = w[a];
    }
  }
  return {
    name: me.name,
    props: props(me),
    hash: vhash(me),
    vertices: nv,
    edges: me.edges.length,
    polygons: me.polygons.length,
    materials: items(me.materials).map((m) => (m ? m.name : null)),
    uv_layers: me.uv_layers ? me.uv_layers.length : 0,
    bounds: nv > 0 ? { min: min, max: max } : null,
  };
}
const objects = byName(D.objects).map((ob) => {
  const m = mat16metric(ob.matrix_world);
  const row = {
    name: ob.name,
    type: ob.type,
    parent: ob.parent ? ob.parent.name : null,
    props: props(ob),
    matrix: m,
    origin: [m[3], m[7], m[11]],
  };
  if (ob.type === "MESH") row.mesh = meshInfo(ob);
  else if (ob.type === "EMPTY") {
    row.scale = Array.from(ob.scale);
    row.rotation_euler = Array.from(ob.rotation_euler);
  }
  return row;
});
const collections = byName(D.collections).map((c) => ({
  name: c.name,
  props: props(c),
  objects: items(c.objects).map((o) => o.name).sort(),
}));
const materials = byName(D.materials).map((m) => ({ name: m.name, props: props(m) }));
const ids = [];
for (const pair of [["object", D.objects], ["mesh", D.meshes], ["material", D.materials], ["collection", D.collections]]) {
  for (const item of pair[1].values()) {
    const p = props(item);
    if (typeof p.bk_id === "string" && p.bk_id.length > 0) ids.push({ kind: pair[0], name: item.name, id: p.bk_id });
  }
}
ids.sort((a, b) => (a.kind + ":" + a.name + ":" + a.id < b.kind + ":" + b.name + ":" + b.id ? -1 : 1));
return {
  unit: {
    system: unitSettings ? unitSettings.system : null,
    scale_length: unitSettings ? unitSettings.scale_length : null,
  },
  objects: objects,
  collections: collections,
  materials: materials,
  ids: ids,
  counts: {
    objects: D.objects.length,
    meshes: D.meshes.length,
    materials: D.materials.length,
    collections: D.collections.length,
  },
};
JS

cat > "$WORK/fixtures.js" <<'JS'
function boxMesh(name, min, max) {
  const v = [
    [min[0], min[1], min[2]], [max[0], min[1], min[2]], [max[0], max[1], min[2]], [min[0], max[1], min[2]],
    [min[0], min[1], max[2]], [max[0], min[1], max[2]], [max[0], max[1], max[2]], [min[0], max[1], max[2]],
  ];
  const f = [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]];
  const me = D.meshes.new(name);
  me.from_pydata(v, [], f);
  me.update();
  return me;
}
const sourceMat = D.materials.new("SourceMaterial");
sourceMat.use_nodes = true;
sourceMat["bk_id"] = "fixture/source_material";
sourceMat["fixture_note"] = "keep-material";

const stage = D.objects.new("FixtureStage", null);
C.scene.collection.objects.link(stage);
stage.location = [0.05, 0.02, -0.01];
stage.rotation_euler = [0, 0, 0.1];
stage["bk_id"] = "fixture/stage";
stage["bk_label"] = "Fixture Stage";

const radialMe = boxMesh("RadialSrcMesh", [-0.06, -0.03, -0.02], [0.09, 0.05, 0.04]);
radialMe.materials.append(sourceMat);
radialMe.uv_layers.new({ name: "UVMap" });
radialMe["bk_id"] = "fixture/radial_mesh";
radialMe["fixture_mesh_note"] = "keep-radial-mesh";
const radial = D.objects.new("RadialSrc", radialMe);
C.scene.collection.objects.link(radial);
radial.parent = stage;
radial.location = [0.25, -0.4, 0.15];
radial.rotation_euler = [0.2, 0.1, 0.3];
radial.scale = [1.2, 0.8, 1.0];
radial["bk_id"] = "fixture/radial_src";
radial["bk_label"] = "Radial Source";
radial["fixture_note"] = "keep-radial-source";

const pathMe = boxMesh("PathSrcMesh", [-0.04, -0.02, 0.0], [0.06, 0.03, 0.05]);
pathMe["bk_id"] = "fixture/path_mesh";
pathMe["fixture_mesh_note"] = "keep-path-mesh";
const pathOb = D.objects.new("PathSrc", pathMe);
C.scene.collection.objects.link(pathOb);
pathOb.location = [0.3, -0.2, 0.4];
pathOb["bk_id"] = "fixture/path_src";
pathOb["bk_label"] = "Path Source";
pathOb["fixture_note"] = "keep-path-source";

const scatterMe = D.meshes.new("ScatterSrcMesh");
scatterMe.from_pydata(
  [
    [0, 0, 0], [0.2, 0, 0], [0, 0.1, 0],
    [0.5, 0, 0], [1.1, 0, 0], [0.5, 0.3, 0],
  ],
  [],
  [[0, 1, 2], [3, 4, 5]]
);
scatterMe.update();
scatterMe.materials.append(sourceMat);
scatterMe["bk_id"] = "fixture/scatter_mesh";
scatterMe["fixture_mesh_note"] = "keep-scatter-mesh";
const scatter = D.objects.new("ScatterSrc", scatterMe);
C.scene.collection.objects.link(scatter);
scatter.location = [0.1, 0.2, 0.3];
scatter.rotation_euler = [0.3, 0.2, 0.5];
scatter.scale = [1.5, 0.8, 1.2];
scatter["bk_id"] = "fixture/scatter_src";
scatter["bk_label"] = "Scatter Source";
scatter["fixture_note"] = "keep-scatter-source";

const sentinelMe = boxMesh("FixtureSentinelMesh", [-0.075, -0.06, -0.05], [0.075, 0.06, 0.05]);
const sentinel = D.objects.new("FixtureSentinel", sentinelMe);
C.scene.collection.objects.link(sentinel);
sentinel.location = [1.5, 0.25, 0.1];
sentinel["bk_id"] = "fixture/sentinel";
sentinel["bk_label"] = "Fixture Sentinel";
sentinel["fixture_note"] = "keep-sentinel";

C.view_layer.update();
return { ok: true };
JS

log "0. Create source fixture scene and baseline save"
reset_session "$S_BASE"
run_script "$S_BASE" "$WORK/fixtures.js" '{}' "$WORK/fixtures.json"
run_probe "$S_BASE" "$WORK/baseline_probe.json"
save_blend "$S_BASE" "$WORK/fixtures.blend"
close_session "$S_BASE"

log "1. Radial array around asymmetric pivot and non-principal axis"
RAD_PARAMS='{"op":"radial","part":"fixture/radial_src","count":5,"axis":[1,2,2],"pivot":[0.35,-0.1,0.22],"angle_deg":360,"start_angle_deg":17,"rotate":true}'
open_copy "$S_RAD" "$WORK/rad.blend"
run_probe "$S_RAD" "$WORK/rad_before_probe.json"
run_pattern "$S_RAD" "$RAD_PARAMS" "$WORK/rad.json"
run_probe "$S_RAD" "$WORK/rad_after_probe.json"
run_inspect "$S_RAD" "$WORK/rad_inspect.json"
close_session "$S_RAD"

python3 - "$WORK" <<'PY'
import os, re, sys
w = sys.argv[1]
sys.path.insert(0, w)
from lib import *

before = load(os.path.join(w, "rad_before_probe.json"))
after = load(os.path.join(w, "rad_after_probe.json"))
r = load(os.path.join(w, "rad.json.result"))
source_before = find_obj(before, "RadialSrc")
assert_same_source(before, after, "RadialSrc")
assert_same_source(before, after, "FixtureStage")
assert_same_source(before, after, "FixtureSentinel")

assert r["ok"] is True and r["changed"] is True
assert r["generator"] == "baku-kit/pattern" and r["schema"] == 1
assert r["operation"] == "radial"
assert r["units"] == "meters"
assert r["params"]["label"] == "Radial Source"
assert r["params"]["axis"] == [1 / 3, 2 / 3, 2 / 3] or vnear(r["params"]["axis"], [1 / 3, 2 / 3, 2 / 3], 1e-9)
assert r["counts"] == {"objects": 6, "meshes": 5, "materials": 0, "copies": 5}
assert len(r["objects"]) == 6
root_row = r["objects"][0]
assert root_row["type"] == "EMPTY" and root_row["role"] == "pattern.root"
assert root_row["bk_id"] == "baku-kit/pattern/v1/root/radial/fixture/radial_src"
assert re.match(r"^BK_Pattern_fixture_radial_src_[0-9a-f]{8}_radial$", r["collection"]), r["collection"]
assert r["roots"] == [root_row["name"]]
assert root_row["name"].endswith("_radial_Root")
assert len(root_row["name"]) <= 63

angles_expected = [17, 89, 161, 233, 305]
assert r["derived"]["angles_deg"] == angles_expected
assert near(r["derived"]["step_deg"], 72)
assert r["derived"]["count"] == 5

rows = copy_rows(r)
assert len(rows) == 5
m_src = source_before["matrix"]
names_seen = set()
for i, row in enumerate(rows):
    index = i + 1
    suffix = "%04d" % index
    assert row["index"] == index
    assert row["bk_id"] == "baku-kit/pattern/v1/object/radial/fixture/radial_src/" + suffix
    assert row["mesh_id"] == "baku-kit/pattern/v1/mesh/radial/fixture/radial_src/" + suffix
    assert row["role"] == "pattern.radial"
    assert row["parent"] == root_row["name"]
    assert row["label"] == "Radial Source radial " + suffix
    assert row["name"].endswith("_radial_" + suffix)
    assert row["mesh_name"] == row["name"] + "_Mesh"
    assert len(row["name"]) <= 63 and len(row["mesh_name"]) <= 63
    assert row["name"] not in names_seen
    names_seen.add(row["name"])
    assert row["materials"] == ["SourceMaterial"]
    assert near(row["angle_deg"], angles_expected[i], 1e-9)

    a = rot_about_pivot4([1, 2, 2], angles_expected[i], [0.35, -0.1, 0.22])
    expected_matrix = mat_mul(a, m_src)
    copy = find_obj(after, row["name"])
    assert vnear(copy["origin"], origin_of(expected_matrix), 1e-4), (row["name"], copy["origin"], origin_of(expected_matrix))
    assert vnear(row["location"], origin_of(expected_matrix), 1e-4)
    assert near_tree(copy["matrix"], expected_matrix, 1e-4), (row["name"], copy["matrix"], expected_matrix)
    assert copy["parent"] == root_row["name"]
    assert copy["props"]["bk_id"] == row["bk_id"]
    assert copy["props"]["bk_role"] == "pattern.radial"
    assert copy["props"]["bk_pattern_index"] == index
    assert copy["mesh"]["name"] == row["mesh_name"]
    assert copy["mesh"]["props"]["bk_id"] == row["mesh_id"]
    assert copy["mesh"]["props"]["bk_object_id"] == row["bk_id"]
    assert copy["mesh"]["hash"] == source_before["mesh"]["hash"]
    assert copy["mesh"]["materials"] == ["SourceMaterial"]
    assert copy["mesh"]["uv_layers"] == source_before["mesh"]["uv_layers"]
    assert source_before["mesh"]["uv_layers"] == 1

assert_unique_ids(after)
expected_ids = {root_row["bk_id"], "baku-kit/pattern/v1/collection/radial/fixture/radial_src"}
for row in rows:
    expected_ids.add(row["bk_id"])
    expected_ids.add(row["mesh_id"])
assert expected_ids <= {entry["id"] for entry in after["ids"]}

root = find_obj(after, root_row["name"])
assert root["props"]["bk_generator"] == "baku-kit/pattern"
assert root["props"]["bk_schema"] == 1
assert root["props"]["bk_kind"] == "pattern"
assert root["props"]["bk_operation"] == "radial"
assert root["props"]["bk_part"] == "fixture/radial_src"
assert root["props"]["bk_source_id"] == "fixture/radial_src"
assert root["props"]["bk_param_count"] == 5
assert root["props"]["bk_param_angle_deg"] == 360
assert near_tree(json.loads(root["props"]["bk_params"]), r["params"], 1e-9)
assert vnear(root["scale"], [1, 1, 1], 1e-9)

coll = [c for c in after["collections"] if c["name"] == r["collection"]]
assert len(coll) == 1
assert coll[0]["props"]["bk_id"] == "baku-kit/pattern/v1/collection/radial/fixture/radial_src"
assert coll[0]["props"]["bk_operation"] == "radial"
assert set(coll[0]["objects"]) == set([root_row["name"]] + [row["name"] for row in rows])

insp = load(os.path.join(w, "rad_inspect.json.result"))
assert insp["complete"] is True and insp["duplicate_ids"] == []
parts = {p["name"]: p for p in insp["parts"]}
assert root_row["name"] in parts and parts[root_row["name"]]["type"] == "EMPTY"
for row in rows:
    p = parts[row["name"]]
    assert p["id"] == row["bk_id"] and p["parent"] == root_row["bk_id"]
    for key in ("suspect_normals", "degenerate_faces", "non_manifold_edges"):
        assert p["issues"][key]["count"] == 0, (row["name"], key, p["issues"][key])
print("ok: radial asymmetric pivot/axis transforms, metadata, source unchanged, inspect")
PY

log "2. Radial partial sweep without rotation and stable names/IDs across options"
RAD2_PARAMS='{"op":"radial","part":"fixture/radial_src","label":"Custom Radial","count":3,"axis":[0,0,1],"pivot":[0.1,0.2,0.3],"angle_deg":180,"start_angle_deg":10,"rotate":false}'
open_copy "$S_RAD2" "$WORK/rad2.blend"
run_probe "$S_RAD2" "$WORK/rad2_before_probe.json"
run_pattern "$S_RAD2" "$RAD2_PARAMS" "$WORK/rad2.json"
run_probe "$S_RAD2" "$WORK/rad2_after_probe.json"
close_session "$S_RAD2"

python3 - "$WORK" <<'PY'
import os, sys
w = sys.argv[1]
sys.path.insert(0, w)
from lib import *

before = load(os.path.join(w, "rad2_before_probe.json"))
after = load(os.path.join(w, "rad2_after_probe.json"))
r = load(os.path.join(w, "rad2.json.result"))
r1 = load(os.path.join(w, "rad.json.result"))
source_before = find_obj(before, "RadialSrc")
assert_same_source(before, after, "RadialSrc")
assert r["ok"] is True and r["operation"] == "radial"
assert r["params"]["label"] == "Custom Radial"
assert r["source"]["label"] == "Radial Source"
assert r["derived"]["angles_deg"] == [10, 100, 190]
assert near(r["derived"]["step_deg"], 90)
rows = copy_rows(r)
assert len(rows) == 3
m_src = source_before["matrix"]
src_origin = origin_of(m_src)
for i, row in enumerate(rows):
    index = i + 1
    suffix = "%04d" % index
    assert row["label"] == "Custom Radial radial " + suffix
    copy = find_obj(after, row["name"])
    a = rot_about_pivot4([0, 0, 1], [10, 100, 190][i], [0.1, 0.2, 0.3])
    moved_origin = transform_point(a, src_origin)
    expected = list(m_src)
    expected[3], expected[7], expected[11] = moved_origin
    assert near_tree(copy["matrix"], expected, 1e-4), (row["name"], copy["matrix"], expected)
    assert vnear(copy["origin"], moved_origin, 1e-4)
    assert row["name"] == copy_rows(r1)[i]["name"] == copy["name"]
    assert row["bk_id"] == copy_rows(r1)[i]["bk_id"]
    assert row["mesh_name"] == copy_rows(r1)[i]["mesh_name"]
    assert row["mesh_id"] == copy_rows(r1)[i]["mesh_id"]

root = find_obj(after, r["roots"][0])
assert root["props"]["bk_label"] == "Custom Radial radial Pattern"
assert root["props"]["bk_param_angle_deg"] == 180
print("ok: radial open-arc rotate=false, custom label, stable names and IDs across options")
PY

log "3. Path arrays on unequal-length open and closed polylines"
PATH_PARAMS='{"op":"path","part":"fixture/path_src","count":5,"path":[[0.05,-0.02,0.12],[0.25,-0.02,0.12],[0.25,0.58,0.12],[1.05,0.58,0.12]],"align":true,"up":[0,0,1]}'
open_copy "$S_PATH" "$WORK/path.blend"
run_probe "$S_PATH" "$WORK/path_before_probe.json"
run_pattern "$S_PATH" "$PATH_PARAMS" "$WORK/path.json"
run_probe "$S_PATH" "$WORK/path_after_probe.json"
close_session "$S_PATH"

PATHC_PARAMS='{"op":"path","part":"fixture/path_src","count":6,"path":[[0,0,0],[0.3,0,0],[0,0.4,0]],"closed":true,"align":true,"up":[0,0,1]}'
open_copy "$S_PATHC" "$WORK/pathc.blend"
run_probe "$S_PATHC" "$WORK/pathc_before_probe.json"
run_pattern "$S_PATHC" "$PATHC_PARAMS" "$WORK/pathc.json"
run_probe "$S_PATHC" "$WORK/pathc_after_probe.json"
close_session "$S_PATHC"

python3 - "$WORK" <<'PY'
import os, sys
w = sys.argv[1]
sys.path.insert(0, w)
from lib import *

# Open unequal-length path: lengths 0.2, 0.6, 0.8; total 1.6.
before = load(os.path.join(w, "path_before_probe.json"))
after = load(os.path.join(w, "path_after_probe.json"))
r = load(os.path.join(w, "path.json.result"))
source_before = find_obj(before, "PathSrc")
assert_same_source(before, after, "PathSrc")
assert r["ok"] is True and r["operation"] == "path"
assert near(r["derived"]["path_length"], 1.6, 1e-6)
assert vnear(r["derived"]["sample_distances"], [0, 0.4, 0.8, 1.2, 1.6], 1e-6)
expected_positions = [
    [0.05, -0.02, 0.12],
    [0.25, 0.18, 0.12],
    [0.25, 0.58, 0.12],
    [0.65, 0.58, 0.12],
    [1.05, 0.58, 0.12],
]
expected_tangents = [
    [1, 0, 0], [0, 1, 0], [0, 1, 0], [1, 0, 0], [1, 0, 0],
]
rows = copy_rows(r)
assert len(rows) == 5
for i, row in enumerate(rows):
    assert vnear(row["location"], expected_positions[i], 1e-4), (i, row["location"], expected_positions[i])
    assert vnear(row["path_tangent"], expected_tangents[i], 1e-5), (i, row["path_tangent"])
    assert near(row["path_distance"], [0, 0.4, 0.8, 1.2, 1.6][i], 1e-5)
    frame = frame4(expected_tangents[i], [0, 0, 1])
    expected = list(frame)
    expected[3], expected[7], expected[11] = expected_positions[i]
    copy = find_obj(after, row["name"])
    assert near_tree(copy["matrix"], expected, 1e-4), (i, copy["matrix"], expected)
    assert copy["mesh"]["hash"] == source_before["mesh"]["hash"]
    assert copy["props"]["bk_id"] == row["bk_id"]
    assert copy["parent"] == r["roots"][0]
assert_unique_ids(after)

# Closed triangle path: lengths 0.3, 0.5, 0.4; total 1.2; 6 samples exclude duplicate start.
before = load(os.path.join(w, "pathc_before_probe.json"))
after = load(os.path.join(w, "pathc_after_probe.json"))
r = load(os.path.join(w, "pathc.json.result"))
assert_same_source(before, after, "PathSrc")
assert r["ok"] is True and r["derived"]["closed"] is True
assert near(r["derived"]["path_length"], 1.2, 1e-6)
assert vnear(r["derived"]["sample_distances"], [0, 0.2, 0.4, 0.6, 0.8, 1.0], 1e-6)
closed_positions = [
    [0, 0, 0],
    [0.2, 0, 0],
    [0.24, 0.08, 0],
    [0.12, 0.24, 0],
    [0, 0.4, 0],
    [0, 0.2, 0],
]
rows = copy_rows(r)
assert len(rows) == 6
for i, row in enumerate(rows):
    assert vnear(row["location"], closed_positions[i], 1e-4), (i, row["location"], closed_positions[i])
assert_unique_ids(after)
print("ok: unequal-length open and closed path arc-length sampling and orientation")
PY

log "4. Area-weighted scatter, seed reproducibility/difference and save/reopen"
SCAT_PARAMS='{"op":"scatter","part":"fixture/scatter_src","count":400,"seed":424242}'
open_copy "$S_SCAT" "$WORK/scat.blend"
run_probe "$S_SCAT" "$WORK/scat_before_probe.json"
run_pattern "$S_SCAT" "$SCAT_PARAMS" "$WORK/scat.json"
run_probe "$S_SCAT" "$WORK/scat_after_probe.json"
close_session "$S_SCAT"

check_scatter_pair() {
  local seed="$1"
  open_copy "$S_SEED_A" "$WORK/seed_a_open.blend"
  run_pattern "$S_SEED_A" "{\"op\":\"scatter\",\"part\":\"fixture/scatter_src\",\"count\":16,\"seed\":$seed}" "$WORK/seed_a.json"
  run_probe "$S_SEED_A" "$WORK/seed_a_before_save_probe.json"
  run_inspect "$S_SEED_A" "$WORK/seed_a_inspect.json"
  save_blend "$S_SEED_A" "$WORK/seed_a_scene.blend"
  close_session "$S_SEED_A"
  open_copy "$S_SEED_B" "$WORK/seed_b_open.blend"
  run_pattern "$S_SEED_B" "{\"op\":\"scatter\",\"part\":\"fixture/scatter_src\",\"count\":16,\"seed\":$seed}" "$WORK/seed_b.json"
  close_session "$S_SEED_B"
}
check_scatter_pair 777
open_copy "$S_SEED_C" "$WORK/seed_c_open.blend"
run_pattern "$S_SEED_C" '{"op":"scatter","part":"fixture/scatter_src","count":16,"seed":778}' "$WORK/seed_c.json"
close_session "$S_SEED_C"
open_existing "$S_SCAT_REOPEN" "$WORK/seed_a_scene.blend"
run_probe "$S_SCAT_REOPEN" "$WORK/scat_reopen_probe.json"
run_inspect "$S_SCAT_REOPEN" "$WORK/scat_reopen_inspect.json"
close_session "$S_SCAT_REOPEN"

python3 - "$WORK" <<'PY'
import os, sys
w = sys.argv[1]
sys.path.insert(0, w)
from lib import *

baseline = load(os.path.join(w, "baseline_probe.json"))
before = load(os.path.join(w, "scat_before_probe.json"))
after = load(os.path.join(w, "scat_after_probe.json"))
r = load(os.path.join(w, "scat.json.result"))
source_before = find_obj(before, "ScatterSrc")
assert_same_source(before, after, "ScatterSrc")
assert source_before == find_obj(baseline, "ScatterSrc")

m = source_before["matrix"]
local_tris = [
    [[0, 0, 0], [0.2, 0, 0], [0, 0.1, 0]],
    [[0.5, 0, 0], [1.1, 0, 0], [0.5, 0.3, 0]],
]
world_tris = []
areas = []
normals = []
for tri in local_tris:
    wt = [transform_point(m, p) for p in tri]
    n = vcross(vsub(wt[1], wt[0]), vsub(wt[2], wt[0]))
    ln = vlen(n)
    world_tris.append(wt)
    normals.append(vscale(n, 1.0 / ln))
    areas.append(0.5 * ln)
assert near(areas[1] / areas[0], 9.0, 1e-4), areas
total_area = sum(areas)
assert r["ok"] is True and r["operation"] == "scatter"
assert r["params"]["surface"] == "fixture/scatter_src"
assert r["surface"]["id"] == "fixture/scatter_src"
assert r["surface"]["mesh_name"] == source_before["mesh"]["name"]
assert r["derived"]["seed"] == 424242
assert r["derived"]["triangles"] == 2 and r["derived"]["triangles_total"] == 2
assert near(r["derived"]["surface_area"], total_area, 1e-4), (r["derived"]["surface_area"], total_area)
rows = copy_rows(r)
assert len(rows) == 400
large = 0
small = 0
for row in rows:
    ti = row["source_triangle"]
    assert ti in (0, 1)
    wt = world_tris[ti]
    p = row["location"]
    assert vnear(p, row["surface_point"], 1e-9)
    # Independent point-in-triangle check from world coordinates.
    e0 = vsub(wt[1], wt[0])
    e1 = vsub(wt[2], wt[0])
    ep = vsub(p, wt[0])
    n = vcross(e0, e1)
    nlen2 = vdot(n, n)
    assert nlen2 > 0
    assert abs(vdot(n, ep)) / math.sqrt(nlen2) <= 1e-4, (row["name"], "off plane")
    u = vdot(vcross(ep, e1), n) / nlen2
    v = vdot(vcross(e0, ep), n) / nlen2
    w0 = 1.0 - u - v
    assert u >= -1e-4 and v >= -1e-4 and w0 >= -1e-4, (row["name"], u, v, w0)
    bc = row["barycentric"]
    assert near(sum(bc), 1.0, 1e-5) and all(x >= -1e-6 for x in bc)
    recon = [bc[0] * wt[0][k] + bc[1] * wt[1][k] + bc[2] * wt[2][k] for k in range(3)]
    assert vnear(p, recon, 1e-4), (row["name"], p, recon)
    assert vnear(row["surface_normal"], normals[ti], 1e-4)
    if ti == 1:
        large += 1
    else:
        small += 1
    copy = find_obj(after, row["name"])
    assert vnear(copy["origin"], p, 1e-4)
    assert copy["mesh"]["hash"] == source_before["mesh"]["hash"]
    assert copy["mesh"]["materials"] == ["SourceMaterial"]
    up = vnorm([copy["matrix"][2], copy["matrix"][6], copy["matrix"][10]])
    assert vnear(up, normals[ti], 5e-3), (row["name"], up, normals[ti])
    assert copy["parent"] == r["roots"][0]

assert large + small == 400
assert 320 <= large <= 395, (large, small)
assert small > 0 and large > 0, (large, small)
assert large / 400.0 > 0.75, (large, small)
assert_unique_ids(after)

# Same seed reproduces identical copies; changed seed changes positions.
ra = load(os.path.join(w, "seed_a.json.result"))
rb = load(os.path.join(w, "seed_b.json.result"))
rc = load(os.path.join(w, "seed_c.json.result"))
for left, right in ((ra, rb),):
    assert left["ok"] is True and right["ok"] is True
    assert near_tree(left["derived"], right["derived"], 1e-9)
    rows_a = copy_rows(left)
    rows_b = copy_rows(right)
    assert len(rows_a) == len(rows_b) == 16
    for x, y in zip(rows_a, rows_b):
        for key in ("name", "bk_id", "mesh_name", "mesh_id", "label", "source_triangle"):
            assert x[key] == y[key], (key, x[key], y[key])
        for key in ("location", "surface_point", "surface_normal", "barycentric"):
            assert vnear(x[key], y[key], 1e-9), (key, x[key], y[key])

assert rc["ok"] is True and rc["derived"]["seed"] == 778
rows_c = copy_rows(rc)
rows_a = copy_rows(ra)
assert len(rows_c) == 16
differing = sum(1 for x, y in zip(rows_a, rows_c) if not vnear(x["location"], y["location"], 1e-5))
assert differing >= 12, ("different seed produced too many identical positions", differing)
for x, y in zip(rows_a, rows_c):
    assert x["name"] == y["name"] and x["bk_id"] == y["bk_id"]
assert any(x["source_triangle"] != y["source_triangle"] for x, y in zip(rows_a, rows_c)) or differing >= 12

# Save/reopen preserves scene, source and generated parts.
pre = load(os.path.join(w, "seed_a_before_save_probe.json"))
post = load(os.path.join(w, "scat_reopen_probe.json"))
assert near_tree(pre, post, 1e-4), "save/reopen changed scatter scene"
assert_same_source(baseline, post, "ScatterSrc")
assert_unique_ids(post)
insp = load(os.path.join(w, "scat_reopen_inspect.json.result"))
assert insp["complete"] is True and insp["duplicate_ids"] == []
parts = {p["name"]: p for p in insp["parts"]}
for row in copy_rows(ra):
    assert row["name"] in parts
    assert parts[row["name"]]["id"] == row["bk_id"]
assert "ScatterSrc" in parts
print("ok: area-weighted scatter, same/different seed, save/reopen")
PY

log "4b. Independent scatter surface: material-bearing small source and transformed multi-area surface"
cat > "$WORK/surface_fixture.js" <<'JS'
function boxMesh(name, min, max) {
  const v = [
    [min[0], min[1], min[2]], [max[0], min[1], min[2]], [max[0], max[1], min[2]], [min[0], max[1], min[2]],
    [min[0], min[1], max[2]], [max[0], min[1], max[2]], [max[0], max[1], max[2]], [min[0], max[1], max[2]],
  ];
  const f = [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]];
  const me = D.meshes.new(name);
  me.from_pydata(v, [], f);
  me.update();
  return me;
}
const screwMat = D.materials.new("ScrewMaterial");
screwMat.use_nodes = true;
screwMat["bk_id"] = "fixture/screw_material";
screwMat["fixture_note"] = "keep-screw-material";
const panelMat = D.materials.new("PanelMaterial");
panelMat.use_nodes = true;
panelMat["bk_id"] = "fixture/panel_material";
panelMat["fixture_note"] = "keep-panel-material";

const screwMe = boxMesh("ScrewSrcMesh", [-0.01, -0.008, 0], [0.01, 0.008, 0.03]);
screwMe.materials.append(screwMat);
screwMe["bk_id"] = "fixture/screw_mesh";
screwMe["fixture_mesh_note"] = "keep-screw-mesh";
const screw = D.objects.new("ScrewSrc", screwMe);
C.scene.collection.objects.link(screw);
screw.location = [0.8, -0.5, 0.6];
screw.rotation_euler = [0.2, -0.3, 0.5];
screw.scale = [1, 1, 1];
screw["bk_id"] = "fixture/screw_src";
screw["bk_label"] = "Screw Source";
screw["fixture_note"] = "keep-screw-source";

const panelMe = D.meshes.new("PanelSurfaceMesh");
panelMe.from_pydata(
  [
    [0, 0, 0], [0.2, 0, 0], [0, 0.1, 0],
    [0.5, 0, 0], [1.1, 0, 0], [0.5, 0, 0.3],
  ],
  [],
  [[0, 1, 2], [3, 4, 5]]
);
panelMe.update();
panelMe.materials.append(panelMat);
panelMe["bk_id"] = "fixture/panel_mesh";
panelMe["fixture_mesh_note"] = "keep-panel-mesh";
const panel = D.objects.new("PanelSurface", panelMe);
C.scene.collection.objects.link(panel);
panel.location = [0.1, -0.2, 0.3];
panel.rotation_euler = [0.35, -0.15, 0.4];
panel.scale = [1.2, 0.8, 1.1];
panel["bk_id"] = "fixture/panel_surface";
panel["bk_label"] = "Panel Surface";
panel["fixture_note"] = "keep-panel-surface";
C.view_layer.update();
return { ok: true };
JS
SCREW_SCAT_PARAMS='{"op":"scatter","part":"fixture/screw_src","surface":"fixture/panel_surface","count":240,"seed":314159}'
reset_session "$S_SURF"
run_script "$S_SURF" "$WORK/surface_fixture.js" '{}' "$WORK/surface_fixture.json"
run_probe "$S_SURF" "$WORK/surf_before_probe.json"
run_pattern "$S_SURF" "$SCREW_SCAT_PARAMS" "$WORK/surf.json"
run_probe "$S_SURF" "$WORK/surf_after_probe.json"
run_inspect "$S_SURF" "$WORK/surf_inspect.json"
save_blend "$S_SURF" "$WORK/surf_scene.blend"
close_session "$S_SURF"
open_existing "$S_SURF_REOPEN" "$WORK/surf_scene.blend"
run_probe "$S_SURF_REOPEN" "$WORK/surf_reopen_probe.json"
run_inspect "$S_SURF_REOPEN" "$WORK/surf_reopen_inspect.json"
close_session "$S_SURF_REOPEN"

python3 - "$WORK" <<'PY'
import os, sys
w = sys.argv[1]
sys.path.insert(0, w)
from lib import *

before = load(os.path.join(w, "surf_before_probe.json"))
after = load(os.path.join(w, "surf_after_probe.json"))
r = load(os.path.join(w, "surf.json.result"))
screw_before = find_obj(before, "ScrewSrc")
panel_before = find_obj(before, "PanelSurface")
assert screw_before == find_obj(after, "ScrewSrc")
assert panel_before == find_obj(after, "PanelSurface")
assert screw_before["mesh"]["materials"] == ["ScrewMaterial"]
assert panel_before["mesh"]["materials"] == ["PanelMaterial"]
assert screw_before["mesh"]["hash"] != panel_before["mesh"]["hash"]
assert screw_before["mesh"]["vertices"] == 8 and panel_before["mesh"]["vertices"] == 6

assert r["ok"] is True and r["operation"] == "scatter"
assert r["params"]["part"] == "fixture/screw_src"
assert r["params"]["surface"] == "fixture/panel_surface"
assert r["source"]["id"] == "fixture/screw_src"
assert r["source"]["mesh_name"] == "ScrewSrcMesh"
assert r["source"]["vertices"] == 8 and r["source"]["faces"] == 6
assert r["source"]["materials"] == ["ScrewMaterial"]
assert r["surface"]["id"] == "fixture/panel_surface"
assert r["surface"]["mesh_name"] == "PanelSurfaceMesh"
assert r["surface"]["vertices"] == 6 and r["surface"]["faces"] == 2
assert r["surface"]["materials"] == ["PanelMaterial"]

panel_m = panel_before["matrix"]
local_panel_tris = [
    [[0, 0, 0], [0.2, 0, 0], [0, 0.1, 0]],
    [[0.5, 0, 0], [1.1, 0, 0], [0.5, 0, 0.3]],
]
panel_world = []
panel_normals = []
panel_areas = []
for tri in local_panel_tris:
    wt = [transform_point(panel_m, p) for p in tri]
    n = vcross(vsub(wt[1], wt[0]), vsub(wt[2], wt[0]))
    ln = vlen(n)
    panel_world.append(wt)
    panel_normals.append(vscale(n, 1.0 / ln))
    panel_areas.append(0.5 * ln)
assert panel_areas[1] > panel_areas[0] * 5.0, panel_areas
total_area = sum(panel_areas)
expected_large_fraction = panel_areas[1] / total_area
assert near(r["derived"]["surface_area"], total_area, 1e-4)
assert r["derived"]["triangles"] == 2 and r["derived"]["triangles_total"] == 2
assert vnear(panel_normals[0], panel_normals[1], 1e-4) is False, "surface triangles should have different normals"

source_linear = screw_before["matrix"]
source_norms = [
    math.sqrt(source_linear[0] ** 2 + source_linear[4] ** 2 + source_linear[8] ** 2),
    math.sqrt(source_linear[1] ** 2 + source_linear[5] ** 2 + source_linear[9] ** 2),
    math.sqrt(source_linear[2] ** 2 + source_linear[6] ** 2 + source_linear[10] ** 2),
]
rows = copy_rows(r)
assert len(rows) == 240
large = 0
small = 0
for row in rows:
    ti = row["source_triangle"]
    assert ti in (0, 1)
    wt = panel_world[ti]
    p = row["location"]
    assert vnear(p, row["surface_point"], 1e-9)
    e0 = vsub(wt[1], wt[0])
    e1 = vsub(wt[2], wt[0])
    ep = vsub(p, wt[0])
    n = vcross(e0, e1)
    nlen2 = vdot(n, n)
    assert nlen2 > 0
    assert abs(vdot(n, ep)) / math.sqrt(nlen2) <= 1e-4, (row["name"], "off surface plane")
    u = vdot(vcross(ep, e1), n) / nlen2
    v = vdot(vcross(e0, ep), n) / nlen2
    w0 = 1.0 - u - v
    assert u >= -1e-4 and v >= -1e-4 and w0 >= -1e-4, (row["name"], u, v, w0)
    assert vnear(row["surface_normal"], panel_normals[ti], 1e-4), (row["name"], row["surface_normal"], panel_normals[ti])
    assert row["materials"] == ["ScrewMaterial"]
    if ti == 1:
        large += 1
    else:
        small += 1

    copy = find_obj(after, row["name"])
    assert vnear(copy["origin"], p, 1e-4)
    assert copy["mesh"]["hash"] == screw_before["mesh"]["hash"]
    assert copy["mesh"]["hash"] != panel_before["mesh"]["hash"]
    assert copy["mesh"]["vertices"] == 8 and copy["mesh"]["polygons"] == 6
    assert copy["mesh"]["materials"] == ["ScrewMaterial"]
    assert copy["mesh"]["props"]["bk_id"] == row["mesh_id"]
    assert copy["parent"] == r["roots"][0]
    dims = vsub(copy["mesh"]["bounds"]["max"], copy["mesh"]["bounds"]["min"])
    assert max(dims) <= 0.06, (row["name"], dims)
    copy_norms = [
        math.sqrt(copy["matrix"][0] ** 2 + copy["matrix"][4] ** 2 + copy["matrix"][8] ** 2),
        math.sqrt(copy["matrix"][1] ** 2 + copy["matrix"][5] ** 2 + copy["matrix"][9] ** 2),
        math.sqrt(copy["matrix"][2] ** 2 + copy["matrix"][6] ** 2 + copy["matrix"][10] ** 2),
    ]
    assert vnear(copy_norms, source_norms, 1e-4), (row["name"], copy_norms, source_norms)
    up = vnorm([copy["matrix"][2], copy["matrix"][6], copy["matrix"][10]])
    assert vnear(up, panel_normals[ti], 5e-3), (row["name"], up, panel_normals[ti])

assert large + small == 240
assert small > 0, (large, small)
assert abs(large / 240.0 - expected_large_fraction) < 0.12, (large, small, expected_large_fraction)
assert after["materials"] == before["materials"], "copying source material created material datablocks"
assert_unique_ids(after)
names_after = {o["name"] for o in after["objects"]}
assert "ScrewSrc" in names_after and "PanelSurface" in names_after

insp = load(os.path.join(w, "surf_inspect.json.result"))
assert insp["complete"] is True and insp["duplicate_ids"] == []
parts = {p["name"]: p for p in insp["parts"]}
for row in rows:
    assert row["name"] in parts and parts[row["name"]]["id"] == row["bk_id"]
    for key in ("suspect_normals", "degenerate_faces", "non_manifold_edges"):
        assert parts[row["name"]]["issues"][key]["count"] == 0

pre = after
post = load(os.path.join(w, "surf_reopen_probe.json"))
assert near_tree(pre, post, 1e-4), "surface scatter save/reopen changed scene"
assert screw_before == find_obj(post, "ScrewSrc")
assert panel_before == find_obj(post, "PanelSurface")
insp_re = load(os.path.join(w, "surf_reopen_inspect.json.result"))
assert insp_re["complete"] is True and insp_re["duplicate_ids"] == []
assert near_tree(insp, insp_re, 1e-4)
print("ok: independent surface scatter copies small source, positions/normals from surface, both unchanged")
PY

log "5. Metric centimetre scene, all operations, save/reopen and inspect"
cat > "$WORK/metric_fixture.js" <<'JS'
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.01;
bpy.ops.mesh.primitive_cube_add({ size: 40, location: [30, -25, 10] });
const ob = C.active_object;
ob.name = "MetricSrc";
ob["bk_id"] = "metric/source";
ob["bk_label"] = "Metric Source";
ob["fixture_note"] = "keep-metric-source";
C.view_layer.update();
return { ok: true };
JS
reset_session "$S_METRIC"
run_script "$S_METRIC" "$WORK/metric_fixture.js" '{}' "$WORK/metric_fixture.json"
run_probe "$S_METRIC" "$WORK/metric_before_probe.json"
MET_RAD='{"op":"radial","part":"metric/source","count":4,"axis":[0,0,1],"pivot":[0.3,0.05,0.1],"angle_deg":360}'
MET_PATH='{"op":"path","part":"metric/source","count":3,"path":[[0,0,0],[0.4,0,0],[0.4,0.3,0]],"align":true,"up":[0,0,1]}'
MET_SCAT='{"op":"scatter","part":"metric/source","count":12,"seed":99}'
run_pattern "$S_METRIC" "$MET_RAD" "$WORK/metric_rad.json"
run_pattern "$S_METRIC" "$MET_PATH" "$WORK/metric_path.json"
run_pattern "$S_METRIC" "$MET_SCAT" "$WORK/metric_scat.json"
run_probe "$S_METRIC" "$WORK/metric_after_probe.json"
run_inspect "$S_METRIC" "$WORK/metric_inspect.json"
save_blend "$S_METRIC" "$WORK/metric.blend"
close_session "$S_METRIC"
open_existing "$S_METRIC_REOPEN" "$WORK/metric.blend"
run_probe "$S_METRIC_REOPEN" "$WORK/metric_reopen_probe.json"
run_inspect "$S_METRIC_REOPEN" "$WORK/metric_reopen_inspect.json"
close_session "$S_METRIC_REOPEN"

python3 - "$WORK" <<'PY'
import os, sys
w = sys.argv[1]
sys.path.insert(0, w)
from lib import *

before = load(os.path.join(w, "metric_before_probe.json"))
after = load(os.path.join(w, "metric_after_probe.json"))
assert before["unit"]["system"] == "METRIC" and near(before["unit"]["scale_length"], 0.01, 1e-9)
assert after["unit"]["system"] == "METRIC" and near(after["unit"]["scale_length"], 0.01, 1e-9)
source_before = find_obj(before, "MetricSrc")
assert source_before["mesh"]["bounds"]["max"][0] - source_before["mesh"]["bounds"]["min"][0] > 0.3999
assert_same_source(before, after, "MetricSrc")
m_src = source_before["matrix"]

# Radial in metres with raw scene units scaled by 0.01.
rr = load(os.path.join(w, "metric_rad.json.result"))
assert rr["ok"] is True and rr["operation"] == "radial"
rad_expected = [[0.3, -0.25, 0.1], [0.6, 0.05, 0.1], [0.3, 0.35, 0.1], [0.0, 0.05, 0.1]]
for i, row in enumerate(copy_rows(rr)):
    a = rot_about_pivot4([0, 0, 1], 90 * i, [0.3, 0.05, 0.1])
    expected = mat_mul(a, m_src)
    copy = find_obj(after, row["name"])
    assert near_tree(copy["matrix"], expected, 1e-4), (row["name"], copy["matrix"], expected)
    assert vnear(copy["origin"], rad_expected[i], 1e-4), (row["name"], copy["origin"])
    dims = vsub(copy["mesh"]["bounds"]["max"], copy["mesh"]["bounds"]["min"])
    assert vnear(dims, [0.4, 0.4, 0.4], 1e-4), (row["name"], dims)
    assert copy["mesh"]["hash"] == source_before["mesh"]["hash"]

# Path aligned in world metres preserves 0.4 m source size.
pr = load(os.path.join(w, "metric_path.json.result"))
assert pr["ok"] is True and pr["operation"] == "path"
assert near(pr["derived"]["path_length"], 0.7, 1e-6)
path_expected = [[0, 0, 0], [0.35, 0, 0], [0.4, 0.3, 0]]
path_tangents = [[1, 0, 0], [1, 0, 0], [0, 1, 0]]
m_linear = list(m_src)
m_linear[3] = m_linear[7] = m_linear[11] = 0.0
for i, row in enumerate(copy_rows(pr)):
    expected = mat_mul(frame4(path_tangents[i], [0, 0, 1]), m_linear)
    expected[3], expected[7], expected[11] = path_expected[i]
    copy = find_obj(after, row["name"])
    assert near_tree(copy["matrix"], expected, 1e-4), (row["name"], copy["matrix"], expected)
    assert vnear(copy["origin"], path_expected[i], 1e-4)
    dims = vsub(copy["mesh"]["bounds"]["max"], copy["mesh"]["bounds"]["min"])
    assert vnear(dims, [0.4, 0.4, 0.4], 1e-4), (row["name"], dims)

# Scatter samples the 0.4 m cube surface by area; copy sizes remain 0.4 m.
sr = load(os.path.join(w, "metric_scat.json.result"))
assert sr["ok"] is True and sr["operation"] == "scatter"
assert near(sr["derived"]["surface_area"], 6 * 0.4 * 0.4, 1e-4), sr["derived"]["surface_area"]
sb = source_before["mesh"]["bounds"]
bmin, bmax = sb["min"], sb["max"]
for row in copy_rows(sr):
    p = row["location"]
    for k in range(3):
        assert bmin[k] - 1e-4 <= p[k] <= bmax[k] + 1e-4, (row["name"], k, p, sb)
    face_dist = min(
        abs(p[0] - bmin[0]), abs(p[0] - bmax[0]),
        abs(p[1] - bmin[1]), abs(p[1] - bmax[1]),
        abs(p[2] - bmin[2]), abs(p[2] - bmax[2]),
    )
    assert face_dist <= 1e-4, (row["name"], p, face_dist)
    copy = find_obj(after, row["name"])
    assert vnear(copy["origin"], p, 1e-4)
    dims = vsub(copy["mesh"]["bounds"]["max"], copy["mesh"]["bounds"]["min"])
    assert vnear(dims, [0.4, 0.4, 0.4], 1e-4), (row["name"], dims)
    up = vnorm([copy["matrix"][2], copy["matrix"][6], copy["matrix"][10]])
    assert vnear(up, row["surface_normal"], 5e-3), (row["name"], up, row["surface_normal"])

assert_unique_ids(after)

# Save/reopen verification and inspect output.
pre = after
post = load(os.path.join(w, "metric_reopen_probe.json"))
assert near_tree(pre, post, 1e-4), "metric save/reopen changed scene"
assert_same_source(before, post, "MetricSrc")
assert_unique_ids(post)
insp = load(os.path.join(w, "metric_inspect.json.result"))
insp_re = load(os.path.join(w, "metric_reopen_inspect.json.result"))
assert insp["complete"] is True and insp_re["complete"] is True
assert insp["duplicate_ids"] == [] and insp_re["duplicate_ids"] == []
assert near_tree(insp, insp_re, 1e-4), "inspect changed after reopen"
parts = {p["name"]: p for p in insp_re["parts"]}
generated_mesh_names = [row["name"] for row in copy_rows(rr) + copy_rows(pr) + copy_rows(sr)]
assert len(generated_mesh_names) == 4 + 3 + 12
for name in generated_mesh_names:
    assert name in parts
    p = parts[name]
    dims = [p["bounds"]["max"][k] - p["bounds"]["min"][k] for k in range(3)]
    assert vnear(dims, [0.4, 0.4, 0.4], 1e-3), (name, dims)
    for key in ("suspect_normals", "degenerate_faces", "non_manifold_edges"):
        assert p["issues"][key]["count"] == 0, (name, key, p["issues"][key])
print("ok: metric cm scene radial/path/scatter, dimensions, inspect and save/reopen")
PY

log "6. Pre-write validation errors are structured and write nothing"
open_copy "$S_VAL" "$WORK/val.blend"
run_probe "$S_VAL" "$WORK/val_before_probe.json"
run_pattern_fail "$S_VAL" '{"part":"fixture/path_src"}' "$WORK/val01.json" INVALID_PARAMS "op is required"
run_pattern_fail "$S_VAL" '{"op":7,"part":"fixture/path_src"}' "$WORK/val02.json" INVALID_OPTION "op must be a string"
run_pattern_fail "$S_VAL" '{"op":"grid","part":"fixture/path_src","count":2}' "$WORK/val03.json" UNSUPPORTED_OPERATION "unsupported op"
run_pattern_fail "$S_VAL" '{"op":"radial","part":"fixture/path_src","count":2,"bogus":1}' "$WORK/val04.json" INVALID_PARAMS "unknown parameter"
run_pattern_fail "$S_VAL" '{"op":"radial","part":"fixture/path_src"}' "$WORK/val05.json" INVALID_PARAMS "count is required"
run_pattern_fail "$S_VAL" '{"op":"radial","part":"fixture/path_src","count":0}' "$WORK/val06.json" INVALID_OPTION "count must be an integer"
run_pattern_fail "$S_VAL" '{"op":"radial","part":"fixture/path_src","count":1025}' "$WORK/val07.json" INVALID_OPTION "count must be an integer"
run_pattern_fail "$S_VAL" '{"op":"radial","count":2}' "$WORK/val08.json" INVALID_TARGET "part must be"
run_pattern_fail "$S_VAL" '{"op":"radial","part":"missing/id","count":2}' "$WORK/val09.json" TARGET_NOT_FOUND "did not match"
run_pattern_fail "$S_VAL" '{"op":"radial","part":"fixture/path_src","count":2,"axis":[0,0,0]}' "$WORK/val10.json" INVALID_OPTION "axis must be a nonzero"
run_pattern_fail "$S_VAL" '{"op":"radial","part":"fixture/path_src","count":2,"angle_deg":0}' "$WORK/val11.json" INVALID_OPTION "angle_deg must be nonzero"
run_pattern_fail "$S_VAL" '{"op":"radial","part":"fixture/path_src","count":2,"label":""}' "$WORK/val12.json" INVALID_OPTION "label must be"
run_pattern_fail "$S_VAL" '{"op":"path","part":"fixture/path_src","count":2}' "$WORK/val13.json" INVALID_PARAMS "path is required"
run_pattern_fail "$S_VAL" '{"op":"path","part":"fixture/path_src","count":2,"path":[[0,0,0]]}' "$WORK/val14.json" INVALID_PATH "at least 2"
run_pattern_fail "$S_VAL" '{"op":"path","part":"fixture/path_src","count":2,"path":[[0,0,0],[0,0,0],[1,0,0]]}' "$WORK/val15.json" INVALID_PATH "zero length"
run_pattern_fail "$S_VAL" '{"op":"path","part":"fixture/path_src","count":2,"closed":true,"path":[[0,0,0],[1,0,0]]}' "$WORK/val16.json" INVALID_PATH "at least 3"
run_pattern_fail "$S_VAL" '{"op":"path","part":"fixture/path_src","count":2,"closed":true,"path":[[0,0,0],[1,0,0],[0,0,0]]}' "$WORK/val17.json" INVALID_PATH "repeats its first"
run_pattern_fail "$S_VAL" '{"op":"path","part":"fixture/path_src","count":2,"path":[[0,0,0],[0,0,1]]}' "$WORK/val18.json" INVALID_OPTION "parallel to up"
run_pattern_fail "$S_VAL" '{"op":"scatter","part":"fixture/scatter_src","count":2,"seed":-1}' "$WORK/val19.json" INVALID_OPTION "seed must be"
run_pattern_fail "$S_VAL" '{"op":"scatter","part":"fixture/scatter_src","count":2,"seed":1.5}' "$WORK/val20.json" INVALID_OPTION "seed must be"
run_pattern_fail "$S_VAL" '{"op":"scatter","part":"fixture/scatter_src","count":2,"seed":4294967296}' "$WORK/val21.json" INVALID_OPTION "seed must be"
run_pattern_fail "$S_VAL" '{"op":"scatter","part":"fixture/scatter_src","count":2,"offset":"x"}' "$WORK/val22.json" INVALID_OPTION "offset must be a finite number"
run_pattern_fail "$S_VAL" '{"op":"scatter","part":"fixture/scatter_src","count":2,"surface":""}' "$WORK/val23.json" INVALID_TARGET "surface must be"
run_pattern_fail "$S_VAL" '{"op":"scatter","part":"fixture/scatter_src","count":2,"surface":7}' "$WORK/val24.json" INVALID_TARGET "surface must be"
run_pattern_fail "$S_VAL" '{"op":"scatter","part":"fixture/scatter_src","count":2,"surface":"missing/surface"}' "$WORK/val25.json" TARGET_NOT_FOUND "surface bk_id"
run_probe "$S_VAL" "$WORK/val_after_probe.json"
close_session "$S_VAL"

cat > "$WORK/val_fixtures.js" <<'JS'
function boxMesh(name, min, max) {
  const v = [
    [min[0], min[1], min[2]], [max[0], min[1], min[2]], [max[0], max[1], min[2]], [min[0], max[1], min[2]],
    [min[0], min[1], max[2]], [max[0], min[1], max[2]], [max[0], max[1], max[2]], [min[0], max[1], max[2]],
  ];
  const f = [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]];
  const me = D.meshes.new(name);
  me.from_pydata(v, [], f);
  me.update();
  return me;
}
const parent = D.objects.new("EmptyParent", null);
C.scene.collection.objects.link(parent);
parent["bk_id"] = "fixture/empty_parent";
const child = D.objects.new("EmptyParentChild", boxMesh("EmptyParentChildMesh", [0,0,0], [0.1,0.1,0.1]));
C.scene.collection.objects.link(child);
child.parent = parent;
child["bk_id"] = "fixture/child_mesh";

const dupA = D.objects.new("DupA", boxMesh("DupAMesh", [0,0,0], [0.1,0.1,0.1]));
const dupB = D.objects.new("DupB", boxMesh("DupBMesh", [0.2,0,0], [0.3,0.1,0.1]));
C.scene.collection.objects.link(dupA);
C.scene.collection.objects.link(dupB);
dupA["bk_id"] = "fixture/dup";
dupB["bk_id"] = "fixture/dup";

const emptyMe = D.meshes.new("EmptySourceMesh");
emptyMe.from_pydata([], [], []);
emptyMe.update();
const emptyOb = D.objects.new("EmptySource", emptyMe);
C.scene.collection.objects.link(emptyOb);
emptyOb["bk_id"] = "fixture/empty_mesh";

const lineMe = D.meshes.new("LineSourceMesh");
lineMe.from_pydata([[0,0,0], [0.1,0,0]], [[0,1]], []);
lineMe.update();
const lineOb = D.objects.new("LineSource", lineMe);
C.scene.collection.objects.link(lineOb);
lineOb["bk_id"] = "fixture/line_mesh";

const shearParent = D.objects.new("ShearParent", null);
C.scene.collection.objects.link(shearParent);
shearParent.location = [0.2, 0.1, 0];
shearParent.scale = [2, 1, 1];
shearParent["bk_id"] = "fixture/shear_parent";
const shearChild = D.objects.new("ShearSrc", boxMesh("ShearSrcMesh", [-0.1, -0.05, -0.02], [0.1, 0.05, 0.02]));
C.scene.collection.objects.link(shearChild);
shearChild.parent = shearParent;
shearChild.location = [0.1, 0, 0];
shearChild.rotation_euler = [0.2, 0.3, 0.7];
shearChild["bk_id"] = "fixture/shear_src";
shearChild["bk_label"] = "Shear Source";
C.view_layer.update();
return { ok: true };
JS

reset_session "$S_VAL2"
run_script "$S_VAL2" "$WORK/val_fixtures.js" '{}' "$WORK/val_fixtures.json"
run_probe "$S_VAL2" "$WORK/val2_before_probe.json"
run_pattern_fail "$S_VAL2" '{"op":"radial","part":"fixture/empty_parent","count":2}' "$WORK/val26.json" TARGET_NOT_MESH "not a mesh"
run_pattern_fail "$S_VAL2" '{"op":"radial","part":"fixture/dup","count":2}' "$WORK/val27.json" DUPLICATE_TARGET_ID "matches 2 parts"
run_pattern_fail "$S_VAL2" '{"op":"radial","part":"fixture/empty_mesh","count":2}' "$WORK/val28.json" EMPTY_SOURCE "has no vertices"
run_pattern_fail "$S_VAL2" '{"op":"scatter","part":"fixture/line_mesh","count":2}' "$WORK/val29.json" EMPTY_SURFACE "no non-degenerate triangles"
run_pattern_fail "$S_VAL2" '{"op":"scatter","part":"fixture/child_mesh","surface":"fixture/empty_parent","count":2}' "$WORK/val30.json" TARGET_NOT_MESH "surface bk_id"
run_pattern_fail "$S_VAL2" '{"op":"scatter","part":"fixture/child_mesh","surface":"fixture/dup","count":2}' "$WORK/val31.json" DUPLICATE_TARGET_ID "surface bk_id"
run_pattern_fail "$S_VAL2" '{"op":"scatter","part":"fixture/child_mesh","surface":"fixture/line_mesh","count":2}' "$WORK/val32.json" EMPTY_SURFACE "surface part 'fixture/line_mesh'"
run_pattern_fail "$S_VAL2" '{"op":"radial","part":"fixture/shear_src","count":2}' "$WORK/val33.json" UNSUPPORTED_SOURCE_TRANSFORM "contains shear"
run_pattern_fail "$S_VAL2" '{"op":"path","part":"fixture/shear_src","count":2,"path":[[0,0,0],[1,0,0]]}' "$WORK/val34.json" UNSUPPORTED_SOURCE_TRANSFORM "contains shear"
run_pattern_fail "$S_VAL2" '{"op":"scatter","part":"fixture/shear_src","count":2}' "$WORK/val35.json" UNSUPPORTED_SOURCE_TRANSFORM "contains shear"
run_probe "$S_VAL2" "$WORK/val2_after_probe.json"
close_session "$S_VAL2"

python3 - "$WORK" <<'PY'
import os, sys
w = sys.argv[1]
sys.path.insert(0, w)
from lib import *

before = load(os.path.join(w, "val_before_probe.json"))
after = load(os.path.join(w, "val_after_probe.json"))
assert before == after, "pre-write validation failure mutated the scene"
assert_same_source(before, after, "PathSrc")
before = load(os.path.join(w, "val2_before_probe.json"))
after = load(os.path.join(w, "val2_after_probe.json"))
assert before == after, "source validation failure mutated the scene"
for n in range(1, 36):
    path = os.path.join(w, "val%02d.json.result" % n)
    assert os.path.exists(path), "missing validation result " + path
    r = load(path)
    assert r["ok"] is False and r["changed"] is False
    assert isinstance(r["error"].get("code"), str) and r["error"]["code"]
    assert isinstance(r["error"].get("message"), str) and r["error"]["message"]
    assert isinstance(r["error"].get("hint"), str) and r["error"]["hint"]

surface_err = load(os.path.join(w, "val32.json.result"))
assert surface_err["error"]["code"] == "EMPTY_SURFACE"
msg = surface_err["error"]["message"]
assert "fixture/line_mesh" in msg and "fixture/child_mesh" not in msg, msg
assert surface_err["error"].get("details", {}).get("surface") == "fixture/line_mesh"

shear = find_obj(before, "ShearSrc")
sm = shear["matrix"]
cols = [
    [sm[0], sm[4], sm[8]],
    [sm[1], sm[5], sm[9]],
    [sm[2], sm[6], sm[10]],
]
lens = [vlen(c) for c in cols]
dots = [
    abs(vdot(cols[0], cols[1]) / (lens[0] * lens[1])),
    abs(vdot(cols[0], cols[2]) / (lens[0] * lens[2])),
    abs(vdot(cols[1], cols[2]) / (lens[1] * lens[2])),
]
assert max(dots) > 0.05, ("fixture is not sheared", dots)
for n in (33, 34, 35):
    r = load(os.path.join(w, "val%02d.json.result" % n))
    assert r["error"]["code"] == "UNSUPPORTED_SOURCE_TRANSFORM", r
    assert "fixture/shear_src" in r["error"]["message"], r["error"]
    assert "shear" in r["error"]["message"].lower(), r["error"]
    assert r["error"].get("details", {}).get("source") == "fixture/shear_src"
    axis_dots = r["error"]["details"].get("axis_dots", [])
    assert axis_dots and max(abs(x) for x in axis_dots) > 1e-4, axis_dots
print("ok: validation and target errors return structured failures with zero writes")
PY

log "7. Whole-batch name and ID preflight detects later-copy collisions with zero writes"
python3 - "$WORK" "$WORK/collision_setup.js" <<'PY'
import json, os, sys
w = sys.argv[1]
r = json.load(open(os.path.join(w, "rad.json.result")))
rows = [o for o in r["objects"] if o.get("type") == "MESH"]
name2 = rows[1]["name"]
id3 = rows[2]["bk_id"]
mesh4 = rows[3]["mesh_name"]
meshid5 = rows[4]["mesh_id"]
js = '''const m = D.meshes.new(%s);
m["bk_id"] = %s;
const o = D.objects.new(%s, null);
C.scene.collection.objects.link(o);
o["bk_id"] = %s;
C.view_layer.update();
return { ok: true, object_name: %s, object_id: %s, mesh_name: %s, mesh_id: %s };
''' % (
    json.dumps(mesh4), json.dumps(meshid5),
    json.dumps(name2), json.dumps(id3),
    json.dumps(name2), json.dumps(id3),
    json.dumps(mesh4), json.dumps(meshid5),
)
open(sys.argv[2], "w").write(js)
PY
open_copy "$S_COLL" "$WORK/coll.blend"
run_script "$S_COLL" "$WORK/collision_setup.js" '{}' "$WORK/collision_setup.json"
run_probe "$S_COLL" "$WORK/coll_before_probe.json"
run_pattern_fail "$S_COLL" "$RAD_PARAMS" "$WORK/coll.json" COLLISION "refusing collision"
run_probe "$S_COLL" "$WORK/coll_after_probe.json"
close_session "$S_COLL"

python3 - "$WORK" <<'PY'
import os, sys
w = sys.argv[1]
sys.path.insert(0, w)
from lib import *

setup = load(os.path.join(w, "collision_setup.json.result"))
before = load(os.path.join(w, "coll_before_probe.json"))
after = load(os.path.join(w, "coll_after_probe.json"))
coll = load(os.path.join(w, "coll.json.result"))
assert before == after, "collision failure wrote scene data"
assert coll["ok"] is False and coll["changed"] is False
assert coll["error"]["code"] == "COLLISION"
problems = coll["error"]["details"]["problems"]
assert len(problems) >= 4, problems
joined = "\n".join(problems)
for key in ("object_name", "object_id", "mesh_name", "mesh_id"):
    value = setup[key]
    assert value in joined, (key, value, joined)
assert any(p.startswith("object '") and setup["object_name"] in p for p in problems), problems
assert any(p.startswith("mesh '") and setup["mesh_name"] in p for p in problems), problems
assert any(p.startswith("bk_id '") and setup["object_id"] in p for p in problems), problems
assert any(p.startswith("bk_id '") and setup["mesh_id"] in p for p in problems), problems

source = find_obj(before, "RadialSrc")
assert find_obj(after, "RadialSrc") == source
rad = load(os.path.join(w, "rad.json.result"))
rad_rows = copy_rows(rad)
after_names = {o["name"] for o in after["objects"]}
assert rad_rows[0]["name"] not in after_names
assert rad["roots"][0] not in after_names
assert setup["object_name"] in after_names
coll_names = {c["name"] for c in after["collections"]}
assert rad["collection"] not in coll_names
print("ok: whole-batch object/mesh name and ID preflight collision with zero writes")
PY

log "8. Post-write failures throw and Baku rolls back the batch"
python3 - "$PATTERN" "$WORK" <<'PY'
import sys
src = open(sys.argv[1]).read()
marker = "return bkRunPattern(params);"
idx = src.rfind(marker)
assert idx != -1, "pattern.js marker missing"
base = src[:idx]
w = sys.argv[2]

forced_throw = base + '''
const pre = bkPreflightPattern(params);
if (!pre.ok) return pre;
const committed = bkCommitPatternPlan(pre.plan);
throw new Error("forced post-write failure after committing " + committed.counts.copies + " copies");
'''
open(w + "/forced_throw.js", "w").write(forced_throw)

common = base + '''
const pre = bkPreflightPattern(params);
if (!pre.ok) return pre;
const conflictName = pre.plan.names.objects[1];
const conflictId = pre.plan.ids.objects[2];
const me = D.meshes.new("SneakyPatternMesh");
me.from_pydata(
  [[-0.05,-0.05,-0.05],[0.05,-0.05,-0.05],[0,0.05,-0.05],[0,0,0.05]],
  [],
  [[0,2,1],[0,1,3],[1,2,3],[2,0,3]]
);
me.update();
const ob = D.objects.new(conflictName, me);
ob["bk_id"] = conflictId;
C.scene.collection.objects.link(ob);
'''
caught = common + '''
let thrown = null;
try { bkCommitPatternPlan(pre.plan); } catch (e) { thrown = { code: e.bkCode, message: e.bkMessage, hint: e.bkHint }; }
return {
  ok: true,
  conflict_name: conflictName,
  conflict_id: conflictId,
  first_name: pre.plan.names.objects[0],
  root_name: pre.plan.names.root,
  collection_name: pre.plan.names.collection,
  thrown: thrown
};
'''
open(w + "/commit_collision_caught.js", "w").write(caught)
uncaught = common + '''
bkCommitPatternPlan(pre.plan);
return { unexpected: true };
'''
open(w + "/commit_collision_uncaught.js", "w").write(uncaught)
PY
ROLL_PARAMS='{"op":"radial","part":"fixture/path_src","count":3,"axis":[0,0,1],"pivot":[0.1,0.2,0.3],"angle_deg":360}'

open_copy "$S_ROLL_THROW" "$WORK/roll_throw.blend"
run_probe "$S_ROLL_THROW" "$WORK/roll_throw_before_probe.json"
if ba --session "$S_ROLL_THROW" script.run --path "$WORK/forced_throw.js" --params "$ROLL_PARAMS" > "$WORK/roll_throw.json" 2>&1; then
  fail "forced post-write throw unexpectedly succeeded"
fi
run_probe "$S_ROLL_THROW" "$WORK/roll_throw_after_probe.json"
close_session "$S_ROLL_THROW"

open_copy "$S_ROLL_COLL" "$WORK/roll_coll.blend"
run_probe "$S_ROLL_COLL" "$WORK/roll_coll_before_probe.json"
run_script "$S_ROLL_COLL" "$WORK/commit_collision_caught.js" "$ROLL_PARAMS" "$WORK/roll_coll_caught.json"
run_probe "$S_ROLL_COLL" "$WORK/roll_coll_after_probe.json"
close_session "$S_ROLL_COLL"

open_copy "$S_ROLL_UNCAUGHT" "$WORK/roll_uncaught.blend"
run_probe "$S_ROLL_UNCAUGHT" "$WORK/roll_uncaught_before_probe.json"
if ba --session "$S_ROLL_UNCAUGHT" script.run --path "$WORK/commit_collision_uncaught.js" --params "$ROLL_PARAMS" > "$WORK/roll_uncaught.json" 2>&1; then
  fail "uncaught commit collision unexpectedly succeeded"
fi
run_probe "$S_ROLL_UNCAUGHT" "$WORK/roll_uncaught_after_probe.json"
close_session "$S_ROLL_UNCAUGHT"

python3 - "$WORK" <<'PY'
import os, sys
w = sys.argv[1]
sys.path.insert(0, w)
from lib import *

raw = load(os.path.join(w, "roll_throw.json"))
assert raw.get("ok") is False and raw["error"]["code"] == "SCRIPT_ERROR", raw
assert raw["error"]["details"]["rolled_back"] is True, raw
before = load(os.path.join(w, "roll_throw_before_probe.json"))
after = load(os.path.join(w, "roll_throw_after_probe.json"))
assert before == after, "forced post-write failure was not rolled back"

caught = load(os.path.join(w, "roll_coll_caught.json.result"))
assert caught["ok"] is True and caught["thrown"] is not None
assert caught["thrown"]["code"] == "COLLISION", caught
assert caught["conflict_name"] in caught["thrown"]["message"], caught
assert caught["conflict_id"] in caught["thrown"]["message"], caught
before = load(os.path.join(w, "roll_coll_before_probe.json"))
after = load(os.path.join(w, "roll_coll_after_probe.json"))
assert find_obj(before, "PathSrc") == find_obj(after, "PathSrc")
before_names = {o["name"] for o in before["objects"]}
after_names = {o["name"] for o in after["objects"]}
assert after_names - before_names == {caught["conflict_name"]}, (after_names - before_names)
assert caught["first_name"] not in after_names
assert caught["root_name"] not in after_names
assert caught["conflict_name"] in after_names
after_collections = {c["name"] for c in after["collections"]}
before_collections = {c["name"] for c in before["collections"]}
assert after_collections == before_collections
assert caught["collection_name"] not in after_collections
assert len(after["collections"]) == len(before["collections"])

raw = load(os.path.join(w, "roll_uncaught.json"))
assert raw.get("ok") is False and raw["error"]["code"] == "SCRIPT_ERROR", raw
assert raw["error"]["details"]["rolled_back"] is True, raw
before = load(os.path.join(w, "roll_uncaught_before_probe.json"))
after = load(os.path.join(w, "roll_uncaught_after_probe.json"))
assert before == after, "uncaught commit collision was not rolled back"
print("ok: post-write throws roll back committed and partially written pattern batches")
PY

log "all pattern checks passed"
