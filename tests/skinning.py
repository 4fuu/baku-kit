"""End-to-end skinning checks for Phase 4D against the real Baku 0.7.5 runtime.

Drives `bk skin` for generate/mirror/transfer/audit/set_weights/normalize/limit and
verifies results with an independent pure-Python weight checker, LBS evaluator and
GLB binary oracle. Includes deliberate bad-input self-tests for the checkers.
"""

import json
import math
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

from character_glb import srun, script_query
from glb_oracle import load_glb, read_accessor

REPO = Path(__file__).resolve().parents[1]
FIXTURE = REPO / "examples" / "synthetic-character.js"

GEOM_JS = r'''
const out = { rig: null, rig_world: null, bones: {}, meshes: {} };
const rigObj = C.scene.objects.find(o => o.type === "ARMATURE");
if (rigObj) {
  out.rig = rigObj.name;
  out.rig_world = Array.from(rigObj.matrix_world).map(r => Array.from(r));
  for (const b of rigObj.data.bones) {
    out.bones[b.name] = {
      head: Array.from(b.head_local),
      tail: Array.from(b.tail_local),
      matrix_local: Array.from(b.matrix_local).map(r => Array.from(r)),
      use_deform: b.use_deform,
    };
  }
}
for (const ob of C.scene.objects) {
  if (ob.type !== "MESH") continue;
  const mw = Array.from(ob.matrix_world).map(r => Array.from(r));
  const local = [];
  const world = [];
  for (const v of ob.data.vertices) {
    const c = v.co;
    const l = [c[0], c[1], c[2]];
    local.push(l);
    world.push([
      mw[0][0]*l[0]+mw[0][1]*l[1]+mw[0][2]*l[2]+mw[0][3],
      mw[1][0]*l[0]+mw[1][1]*l[1]+mw[1][2]*l[2]+mw[1][3],
      mw[2][0]*l[0]+mw[2][1]*l[1]+mw[2][2]*l[2]+mw[2][3],
    ]);
  }
  const mods = [];
  for (const m of ob.modifiers) {
    mods.push({
      name: m.name, type: m.type,
      object: m.object ? m.object.name : null,
      use_deform_preserve_volume: m.type === "ARMATURE" ? m.use_deform_preserve_volume : null,
    });
  }
  const groups = [];
  for (let i = 0; i < ob.vertex_groups.length; i++) groups.push(ob.vertex_groups[i].name);
  out.meshes[ob.name] = {
    local, world, modifiers: mods,
    parent: ob.parent ? ob.parent.name : null,
    vertex_groups: groups,
    has_shape_keys: !!ob.data.shape_keys,
    matrix_world: mw,
  };
}
return out;
'''

CREATE_SHELL_JS = r'''
const src = C.scene.objects.find(o => o.name === "SynthBody");
const me = src.data;
const center = [0, 0, 0.9];
const scale = 1.04;
const local = [];
for (let i = 0; i < me.vertices.length; i++) {
  const c = me.vertices[i].co;
  local.push([
    center[0] + (c[0] - center[0]) * scale,
    center[1] + (c[1] - center[1]) * scale,
    center[2] + (c[2] - center[2]) * scale,
  ]);
}
const faces = [];
for (let i = 0; i < me.polygons.length; i++) {
  faces.push(Array.from(me.polygons[i].vertices));
}
const mesh = D.meshes.new("BodyShellMesh");
mesh.from_pydata(local, [], faces);
const ob = D.objects.new("BodyShell", mesh);
C.scene.collection.objects.link(ob);
return { name: ob.name, vertices: local.length, faces: faces.length, local };
'''

POSE_METRICS_TEMPLATE = r'''
const rigObj = C.scene.objects.find(o => o.name === __RIG__);
const partOb = C.scene.objects.find(o => o.name === __PART__);
function matArr(m) { return Array.from(m).map(r => Array.from(r)); }
function applyMat(m, v) {
  return [
    m[0][0]*v[0]+m[0][1]*v[1]+m[0][2]*v[2]+m[0][3],
    m[1][0]*v[0]+m[1][1]*v[1]+m[1][2]*v[2]+m[1][3],
    m[2][0]*v[0]+m[2][1]*v[1]+m[2][2]*v[2]+m[2][3],
  ];
}
const saved = [];
for (const pb of rigObj.pose.bones) {
  saved.push({
    pb: pb, mode: pb.rotation_mode,
    euler: [pb.rotation_euler[0], pb.rotation_euler[1], pb.rotation_euler[2]],
    quat: [pb.rotation_quaternion[0], pb.rotation_quaternion[1], pb.rotation_quaternion[2], pb.rotation_quaternion[3]],
    loc: [pb.location[0], pb.location[1], pb.location[2]],
    scale: [pb.scale[0], pb.scale[1], pb.scale[2]],
  });
}
function resetPose() {
  for (const sp of saved) {
    sp.pb.rotation_mode = "XYZ";
    sp.pb.rotation_euler = [0, 0, 0];
    sp.pb.rotation_quaternion = [1, 0, 0, 0];
    sp.pb.location = [0, 0, 0];
    sp.pb.scale = [1, 1, 1];
  }
}
function applyPose(bonesDeg) {
  resetPose();
  for (const bn of Object.keys(bonesDeg)) {
    const pb = rigObj.pose.bones.get(bn);
    if (!pb) continue;
    const e = bonesDeg[bn];
    pb.rotation_mode = "XYZ";
    pb.rotation_euler = [e[0]*Math.PI/180, e[1]*Math.PI/180, e[2]*Math.PI/180];
  }
  C.view_layer.update();
}
function boneWorld() {
  const dg = C.evaluated_depsgraph_get();
  const rEv = rigObj.evaluated_get(dg);
  const rwm = matArr(rEv.matrix_world);
  const res = {};
  for (const b of rigObj.data.bones) {
    const pb = rEv.pose.bones.get(b.name);
    const h = [pb.head[0], pb.head[1], pb.head[2]];
    const t = [pb.tail[0], pb.tail[1], pb.tail[2]];
    res[b.name] = { head: applyMat(rwm, h), tail: applyMat(rwm, t) };
  }
  return res;
}
function meshWorld() {
  const dg = C.evaluated_depsgraph_get();
  const ev = partOb.evaluated_get(dg);
  const m = ev.to_mesh();
  const wm = matArr(ev.matrix_world);
  const arr = [];
  for (let i = 0; i < m.vertices.length; i++) {
    const c = m.vertices[i].co;
    arr.push(applyMat(wm, [c[0], c[1], c[2]]));
  }
  ev.to_mesh_clear();
  return arr;
}
const presets = {
  elbow_bend: { "forearm.L": [80, 0, 0], "forearm.R": [80, 0, 0] },
  squat: { "thigh.L": [-65, 0, 0], "thigh.R": [-65, 0, 0], "shin.L": [85, 0, 0], "shin.R": [85, 0, 0] },
};
const out = {
  rig: rigObj.name, part: partOb.name,
  rig_world: matArr(rigObj.matrix_world),
  part_world: matArr(partOb.matrix_world),
  presets: {}, pose_bones_elbow: {}, part_pose_world_elbow: null,
  modifiers: [],
};
for (const m of partOb.modifiers) {
  out.modifiers.push({ name: m.name, type: m.type, object: m.object ? m.object.name : null });
}
resetPose(); C.view_layer.update();
out.rest_bones_world = boneWorld();
applyPose(presets.elbow_bend);
out.presets.elbow_bend = boneWorld();
out.part_pose_world_elbow = meshWorld();
{
  const dg = C.evaluated_depsgraph_get();
  const rEv = rigObj.evaluated_get(dg);
  for (const b of rigObj.data.bones) {
    out.pose_bones_elbow[b.name] = {
      P: matArr(rEv.pose.bones.get(b.name).matrix),
      R: matArr(b.matrix_local),
    };
  }
}
applyPose(presets.squat);
out.presets.squat = boneWorld();
for (const sp of saved) {
  sp.pb.rotation_mode = sp.mode;
  sp.pb.rotation_euler = sp.euler;
  sp.pb.rotation_quaternion = sp.quat;
  sp.pb.location = sp.loc;
  sp.pb.scale = sp.scale;
}
C.view_layer.update();
return out;
'''


def payload(resp):
    data = resp["data"]
    if isinstance(data, dict) and "result" in data and isinstance(data["result"], dict):
        return data["result"]
    return data


def skin(session, action, options=None, error=None):
    return payload(srun(session, "skin", action, json.dumps(options or {}), error=error))


# --- independent Python helpers / checkers ---

def mat_mul(a, b):
    return [[sum(a[i][k] * b[k][j] for k in range(4)) for j in range(4)] for i in range(4)]


def mat_inv(m):
    a, b, c = m[0][0], m[0][1], m[0][2]
    d, e, f = m[1][0], m[1][1], m[1][2]
    g, h, i = m[2][0], m[2][1], m[2][2]
    A = e * i - f * h
    B = -(d * i - f * g)
    C = d * h - e * g
    det = a * A + b * B + c * C
    if abs(det) < 1e-15:
        raise AssertionError(f"singular matrix: {m}")
    r = [[0.0] * 4 for _ in range(4)]
    r[0][0] = A / det
    r[0][1] = -(b * i - c * h) / det
    r[0][2] = (b * f - c * e) / det
    r[1][0] = B / det
    r[1][1] = (a * i - c * g) / det
    r[1][2] = -(a * f - c * d) / det
    r[2][0] = C / det
    r[2][1] = -(a * h - b * g) / det
    r[2][2] = (a * e - b * d) / det
    t = [m[0][3], m[1][3], m[2][3]]
    for row in range(3):
        r[row][3] = -(r[row][0] * t[0] + r[row][1] * t[1] + r[row][2] * t[2])
    r[3][3] = 1.0
    return r


def mat_apply(m, v):
    return [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2] + m[0][3],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2] + m[1][3],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2] + m[2][3],
    ]


def dist(a, b):
    return math.sqrt(sum((x - y) ** 2 for x, y in zip(a, b)))


def vec_sub(a, b):
    return [x - y for x, y in zip(a, b)]


def vec_dot(a, b):
    return sum(x * y for x, y in zip(a, b))


def vec_len(a):
    return math.sqrt(vec_dot(a, a))


def angle_deg(a, b):
    na, nb = vec_len(a), vec_len(b)
    if na == 0 or nb == 0:
        return 0.0
    c = max(-1.0, min(1.0, vec_dot(a, b) / (na * nb)))
    return math.degrees(math.acos(c))


def assert_weights_valid(records, max_influences=4, tol=1e-4, allow_zero=False):
    if not records:
        raise AssertionError("no weight records supplied")
    for rec in records:
        idx = rec.get("index")
        groups = rec.get("groups")
        if not isinstance(groups, dict):
            raise AssertionError(f"vertex {idx}: groups is not an object")
        for name, w in groups.items():
            if not isinstance(w, (int, float)) or math.isnan(float(w)) or math.isinf(float(w)) or w < -tol:
                raise AssertionError(f"vertex {idx}: invalid weight for {name}: {w}")
        nz = [name for name, w in groups.items() if w > 1e-9]
        if len(nz) > max_influences:
            raise AssertionError(f"vertex {idx}: {len(nz)} nonzero influences exceeds limit {max_influences}")
        total = sum(groups.values())
        if not allow_zero and total <= 0:
            raise AssertionError(f"vertex {idx}: unbound vertex with zero weight sum")
        if abs(total - 1.0) > tol:
            raise AssertionError(f"vertex {idx}: weight sum {total} deviates from 1 by more than {tol}")
    return True


def audit_scenario(report, pose_name):
    for sc in report.get("scenarios", []):
        if sc.get("pose_name") == pose_name:
            return sc
    raise AssertionError(f"audit report missing scenario {pose_name}")


def kind_indices(scenario, kind=None):
    out = set()
    for issue in scenario.get("bad_influences", []):
        if kind is None or issue.get("kind") == kind:
            out.add(issue["index"])
    return out


def validate_audit_scenario(sc, pose_name):
    if not isinstance(sc, dict):
        raise AssertionError(f"{pose_name}: audit scenario is not an object")
    for field in ("unbound_count", "bad_influence_count", "unnormalized_count", "max_lbs_error"):
        if field not in sc:
            raise AssertionError(f"{pose_name}: audit scenario missing required numeric field {field}")
        value = sc[field]
        if isinstance(value, bool) or not isinstance(value, (int, float)) or not math.isfinite(float(value)):
            raise AssertionError(f"{pose_name}: audit scenario field {field} is not numeric: {value!r}")
    for field in ("unbound_vertices", "bad_influences", "unnormalized_vertices", "exceeds_influence_limit"):
        if field not in sc or not isinstance(sc[field], list):
            raise AssertionError(f"{pose_name}: audit scenario missing required list field {field}")
    if sc["unbound_count"] != len(sc["unbound_vertices"]):
        raise AssertionError(
            f"{pose_name}: contradictory unbound_count={sc['unbound_count']} vs "
            f"unbound_vertices={len(sc['unbound_vertices'])}"
        )
    if sc["bad_influence_count"] != len(sc["bad_influences"]):
        raise AssertionError(
            f"{pose_name}: contradictory bad_influence_count={sc['bad_influence_count']} vs "
            f"bad_influences={len(sc['bad_influences'])}"
        )
    if sc["unnormalized_count"] != len(sc["unnormalized_vertices"]):
        raise AssertionError(
            f"{pose_name}: contradictory unnormalized_count={sc['unnormalized_count']} vs "
            f"unnormalized_vertices={len(sc['unnormalized_vertices'])}"
        )
    for entry in sc["unbound_vertices"]:
        if not isinstance(entry, dict) or not isinstance(entry.get("index"), int):
            raise AssertionError(f"{pose_name}: malformed unbound vertex entry {entry!r}")
    for issue in sc["bad_influences"]:
        if not isinstance(issue, dict) or not isinstance(issue.get("index"), int) or "kind" not in issue:
            raise AssertionError(f"{pose_name}: malformed bad influence entry {issue!r}")
    return sc


def assert_audit_clean(report, pose_names, max_lbs_error=1e-3):
    for pose_name in pose_names:
        sc = audit_scenario(report, pose_name)
        validate_audit_scenario(sc, pose_name)
        if sc["unbound_count"] != 0 or sc["unbound_vertices"]:
            raise AssertionError(f"{pose_name}: expected no unbound vertices, got {sc['unbound_vertices']}")
        if sc["bad_influence_count"] != 0 or sc["bad_influences"]:
            raise AssertionError(
                f"{pose_name}: expected no bad influences, got "
                + ", ".join(f"{i['index']}:{i['kind']}" for i in sc["bad_influences"][:10])
            )
        if sc["unnormalized_count"] != 0 or sc["unnormalized_vertices"]:
            raise AssertionError(f"{pose_name}: unexpected unnormalized vertices")
        if sc["exceeds_influence_limit"]:
            raise AssertionError(f"{pose_name}: unexpectedly exceeded influence limit")
        if sc["max_lbs_error"] > max_lbs_error:
            raise AssertionError(f"{pose_name}: max_lbs_error {sc['max_lbs_error']} exceeds {max_lbs_error}")
    return True


def assert_audit_detects(report, pose_names, expected_unbound=None, expected_kinds=None,
                         allowed_bad_indices=None):
    expected_unbound = set(expected_unbound or [])
    expected_kinds = expected_kinds or {}
    for pose_name in pose_names:
        sc = audit_scenario(report, pose_name)
        validate_audit_scenario(sc, pose_name)
        unbound = {v["index"] for v in sc["unbound_vertices"]}
        if not expected_unbound.issubset(unbound):
            raise AssertionError(f"{pose_name}: missing unbound vertices {sorted(expected_unbound - unbound)}")
        for kind, expected in expected_kinds.items():
            found = kind_indices(sc, kind)
            if not set(expected).issubset(found):
                raise AssertionError(f"{pose_name}: kind {kind} missing indices {sorted(set(expected) - found)}")
        if allowed_bad_indices is not None:
            all_bad = kind_indices(sc)
            extra = all_bad - set(allowed_bad_indices)
            if extra:
                raise AssertionError(f"{pose_name}: unexpected bad-vertex indices {sorted(extra)}")
    return True


def check_glb_influence_limit(path, max_influences=4):
    doc, bin_data = load_glb(path)
    checked = 0
    worst_inf = 0
    worst_sum_err = 0.0
    for mesh in doc.get("meshes", []):
        for prim in mesh.get("primitives", []):
            attrs = prim.get("attributes", {})
            if "WEIGHTS_0" not in attrs:
                continue
            if "JOINTS_0" not in attrs:
                raise AssertionError("WEIGHTS_0 without JOINTS_0")
            if "WEIGHTS_1" in attrs or "JOINTS_1" in attrs:
                raise AssertionError("GLB exported more than one set of skin influences")
            acc = doc["accessors"][attrs["WEIGHTS_0"]]
            if acc.get("type") != "VEC4":
                raise AssertionError(f"WEIGHTS_0 must be VEC4, got {acc.get('type')}")
            weights = read_accessor(doc, bin_data, attrs["WEIGHTS_0"])
            for row in weights:
                nz = [w for w in row if w > 1e-9]
                if len(nz) > max_influences:
                    raise AssertionError(f"GLB vertex has {len(nz)} nonzero weights > {max_influences}")
                total = sum(row)
                if abs(total - 1.0) > 1e-3:
                    raise AssertionError(f"GLB vertex weight sum {total} not normalized")
                worst_inf = max(worst_inf, len(nz))
                worst_sum_err = max(worst_sum_err, abs(total - 1.0))
                checked += 1
    if checked == 0:
        raise AssertionError("exported GLB contains no WEIGHTS_0 accessors")
    return {"vertices": checked, "max_influences_seen": worst_inf, "max_weight_sum_error": worst_sum_err}


def top_normalized(groups, max_influences=4):
    entries = sorted(
        ((name, float(w)) for name, w in groups.items() if w > 0),
        key=lambda item: (-item[1], item[0]),
    )[:max_influences]
    total = sum(w for _, w in entries)
    if total <= 0:
        return {}
    return {name: w / total for name, w in entries}


def mirror_index(coords, vi, tol=1e-4):
    x, y, z = coords[vi]
    target = [-x, y, z]
    best, best_d = None, float("inf")
    for j, c in enumerate(coords):
        d = dist(target, c)
        if d < best_d:
            best_d, best = d, j
    if best_d > tol:
        raise AssertionError(f"no mirror vertex for {vi}: best distance {best_d}")
    return best


def map_side_name(name):
    if name.endswith(".L"):
        return name[:-2] + ".R"
    if name.endswith(".R"):
        return name[:-2] + ".L"
    return name


def pick_left_near(coords, point, count, exclude):
    candidates = []
    for i, c in enumerate(coords):
        if i in exclude or c[0] <= 0.1:
            continue
        candidates.append((dist(c, point), i))
    candidates.sort()
    pick = [i for _, i in candidates[:count]]
    if len(pick) != count:
        raise AssertionError(f"could not pick {count} left vertices near {point}")
    return pick


def checker_self_tests():
    good = [
        {"index": 0, "groups": {"a": 0.7, "b": 0.3}},
        {"index": 1, "groups": {"a": 1.0}},
    ]
    assert assert_weights_valid(good, max_influences=4) is True

    def expect_weight_failure(records, label, **kwargs):
        try:
            assert_weights_valid(records, **kwargs)
        except AssertionError:
            return
        raise AssertionError(f"weight checker failed to reject bad case: {label}")

    expect_weight_failure([{"index": 0, "groups": {"a": 0.5, "b": 0.2}}], "unnormalized sum=0.7")
    expect_weight_failure(
        [{"index": 0, "groups": {"a": 0.2, "b": 0.2, "c": 0.2, "d": 0.2, "e": 0.2}}],
        "5 nonzero influences over max 4",
        max_influences=4,
    )
    expect_weight_failure([{"index": 0, "groups": {}}], "unbound sum=0")
    expect_weight_failure([{"index": 0, "groups": {"a": 1.2, "b": -0.2}}], "negative weight")
    expect_weight_failure([{"index": 0, "groups": {"a": float("nan")}}], "NaN weight")

    clean_report = {
        "scenarios": [
            {"pose_name": "elbow_bend", "unbound_count": 0, "unbound_vertices": [],
             "bad_influence_count": 0, "bad_influences": [], "unnormalized_count": 0,
             "unnormalized_vertices": [], "exceeds_influence_limit": [], "max_lbs_error": 1e-6},
        ]
    }
    assert assert_audit_clean(clean_report, ["elbow_bend"]) is True

    bad_report = json.loads(json.dumps(clean_report))
    bad_report["scenarios"][0]["bad_influences"] = [{"index": 7, "kind": "cross_side_influence"}]
    bad_report["scenarios"][0]["bad_influence_count"] = 1
    try:
        assert_audit_clean(bad_report, ["elbow_bend"])
    except AssertionError:
        pass
    else:
        raise AssertionError("audit clean checker failed to reject a bad report")

    for label, bad in (
        ("missing all audit fields", {"scenarios": [{"pose_name": "squat"}]}),
        ("missing bad_influence_count", {
            "scenarios": [{
                "pose_name": "squat", "unbound_count": 0, "unbound_vertices": [],
                "bad_influences": [], "unnormalized_count": 0,
                "unnormalized_vertices": [], "exceeds_influence_limit": [], "max_lbs_error": 0.0,
            }]
        }),
        ("non-numeric count", {
            "scenarios": [{
                "pose_name": "squat", "unbound_count": "0", "unbound_vertices": [],
                "bad_influence_count": 0, "bad_influences": [], "unnormalized_count": 0,
                "unnormalized_vertices": [], "exceeds_influence_limit": [], "max_lbs_error": 0.0,
            }]
        }),
        ("contradictory zero count with non-empty list", {
            "scenarios": [{
                "pose_name": "squat", "unbound_count": 0,
                "unbound_vertices": [{"index": 1}], "bad_influence_count": 0,
                "bad_influences": [], "unnormalized_count": 0,
                "unnormalized_vertices": [], "exceeds_influence_limit": [], "max_lbs_error": 0.0,
            }]
        }),
    ):
        try:
            assert_audit_clean(bad, ["squat"])
        except AssertionError:
            pass
        else:
            raise AssertionError(f"audit clean checker failed to reject: {label}")

    try:
        assert_audit_detects(
            clean_report, ["elbow_bend"], expected_unbound={3},
            expected_kinds={"cross_side_influence": {4}},
        )
    except AssertionError:
        pass
    else:
        raise AssertionError("audit recall checker failed to reject missing detections")

    detected_report = json.loads(json.dumps(clean_report))
    detected_report["scenarios"][0]["unbound_vertices"] = [{"index": 3}]
    detected_report["scenarios"][0]["unbound_count"] = 1
    detected_report["scenarios"][0]["bad_influences"] = [
        {"index": 3, "kind": "unbound_vertex"},
        {"index": 4, "kind": "cross_side_influence"},
    ]
    detected_report["scenarios"][0]["bad_influence_count"] = 2
    assert assert_audit_detects(
        detected_report, ["elbow_bend"], expected_unbound={3},
        expected_kinds={"cross_side_influence": {4}},
        allowed_bad_indices={3, 4},
    ) is True
    try:
        assert_audit_detects(
            detected_report, ["elbow_bend"], expected_unbound={3},
            allowed_bad_indices={3},
        )
    except AssertionError:
        pass
    else:
        raise AssertionError("audit recall checker failed to reject extra unexpected bad vertices")


def python_lbs_check(weights_records, rest_local, part_world, rig_world, bones_pose, pose_world):
    rig_inv = mat_inv(rig_world)
    bone_cache = {}
    for name, mats in bones_pose.items():
        bone_cache[name] = mat_mul(mats["P"], mat_inv(mats["R"]))
    max_err = 0.0
    max_disp = 0.0
    moved = 0
    for rec in weights_records:
        vi = rec["index"]
        p_world = mat_apply(part_world, rest_local[vi])
        p_arm = mat_apply(rig_inv, p_world)
        groups = [(n, w) for n, w in rec["groups"].items() if w > 1e-9 and n in bone_cache]
        total = sum(w for _, w in groups)
        if total <= 0:
            pred = p_world
        else:
            acc = [0.0, 0.0, 0.0]
            for name, w in groups:
                q = mat_apply(bone_cache[name], p_arm)
                k = w / total
                for a in range(3):
                    acc[a] += k * q[a]
            pred = mat_apply(rig_world, acc)
        err = dist(pred, pose_world[vi])
        if err > max_err:
            max_err = err
        disp = dist(p_world, pose_world[vi])
        if disp > max_disp:
            max_disp = disp
        if disp > 1e-3:
            moved += 1
    return {"max_lbs_error": max_err, "max_displacement": max_disp, "moved_vertices": moved}


def workflow(root):
    checker_self_tests()
    S = "skin_src"
    A = "skin_aux"
    try:
        # --- Setup fixture and inspect geometry baseline ---
        srun(S, "session", "reset")
        built = srun(S, "run", str(FIXTURE))["data"]["result"]
        assert built["bones"] == 20 and built["vertices"] == 500, built
        geom = script_query(S, GEOM_JS)
        body_coords = geom["meshes"]["SynthBody"]["world"]
        assert len(body_coords) == 500
        bone_names = set(geom["bones"].keys())
        assert "upper_arm.L" in bone_names and "forearm.L" in bone_names

        # --- Generate segment weights and verify independently ---
        gen = skin(S, "generate", {})
        assert gen["ok"] is True and gen["changed"] is True
        assert gen["part"] == "SynthBody" and gen["rig"] == "SynthRig"
        assert gen["method"] == "segment" and gen["vertices"] == 500
        assert gen["max_influences"] == 4
        assert "root" not in gen["groups_created"]
        assert len(gen["groups_created"]) == 19, gen["groups_created"]
        assert gen["zero_weight_vertices"] == []
        assert abs(gen["min_weight_sum"] - 1.0) < 1e-4 and abs(gen["max_weight_sum"] - 1.0) < 1e-4

        ins = skin(S, "inspect", {})
        assert ins["part"] == "SynthBody" and ins["vertex_count"] == 500
        assert len(ins["weights"]) == 500
        assert ins["unbound_vertices"] == [] and ins["unnormalized_vertices"] == []
        assert ins["max_influences_per_vertex"] <= 4
        assert_weights_valid(ins["weights"], max_influences=4, tol=1e-4)
        for rec in ins["weights"]:
            assert set(rec["groups"].keys()).issubset(bone_names), rec

        # vertex near the middle of the left upper arm should be dominated by upper_arm.L
        mid = [0.33, 0.0, 1.35]
        arm_vi = min(range(len(body_coords)), key=lambda i: dist(body_coords[i], mid))
        arm_w = ins["weights"][arm_vi]["groups"]
        dom_bone = max(arm_w.items(), key=lambda kv: kv[1])[0]
        assert dom_bone == "upper_arm.L", (arm_vi, arm_w)
        assert arm_w[dom_bone] > 0.7, arm_w
        assert arm_w.get("upper_arm.R", 0.0) < 0.05, arm_w

        body_geom = geom["meshes"]["SynthBody"]
        arm_mods = [m for m in body_geom["modifiers"] if m["type"] == "ARMATURE"]
        assert arm_mods and arm_mods[0]["object"] == "SynthRig"
        assert body_geom["parent"] == "SynthRig"

        # Strict zero cross-side limb weight for generated vertices outside the side margin.
        assert abs(gen["side_margin"] - 0.02) < 1e-12, gen["side_margin"]
        checked_side_vertices = 0
        max_opposite_weight = 0.0
        for vi, c in enumerate(body_coords):
            if c[0] > 0.02:
                opposite_suffix = ".R"
            elif c[0] < -0.02:
                opposite_suffix = ".L"
            else:
                continue
            checked_side_vertices += 1
            for gname, w in ins["weights"][vi]["groups"].items():
                if gname.endswith(opposite_suffix) and w > max_opposite_weight:
                    max_opposite_weight = w
        assert checked_side_vertices > 400, checked_side_vertices
        assert max_opposite_weight < 1e-6, ("generate cross-side leak", max_opposite_weight)
        max_gen_sym_err = 0.0
        for vi, c in enumerate(body_coords):
            if c[0] <= 1e-6:
                continue
            ti = mirror_index(body_coords, vi)
            expected = {map_side_name(k): v for k, v in ins["weights"][vi]["groups"].items() if v > 0}
            actual = ins["weights"][ti]["groups"]
            for name in set(expected) | set(actual):
                max_gen_sym_err = max(max_gen_sym_err, abs(expected.get(name, 0.0) - actual.get(name, 0.0)))
        assert max_gen_sym_err < 1e-5, max_gen_sym_err

        # --- Mirror: create asymmetric left weights, mirror to right, verify symmetry ---
        mirror_src = min(
            (i for i, c in enumerate(body_coords) if c[0] > 0.1),
            key=lambda i: dist(body_coords[i], [0.66, 0.0, 1.35]),
        )
        skin(S, "set_weights", {
            "clear": True,
            "assignments": [
                {"vertex": mirror_src, "group": "forearm.L", "weight": 0.6},
                {"vertex": mirror_src, "group": "hand.L", "weight": 0.4},
            ],
        })
        mir = skin(S, "mirror", {"direction": "left_to_right", "strict": True})
        assert mir["ok"] is True and mir["changed"] is True
        assert mir["direction"] == "left_to_right"
        assert mir["mirrored_vertices"] > 200
        assert mir["matched_vertices"] == mir["mirrored_vertices"]
        assert mir["unmatched_count"] == 0 and mir["unmatched_vertices"] == []
        assert mir["collision_count"] == 0 and mir["collisions"] == []
        assert mir["max_mirror_distance"] < 1e-5, mir["max_mirror_distance"]
        ins_mir = skin(S, "inspect", {})
        assert_weights_valid(ins_mir["weights"], max_influences=4, tol=1e-4)
        wm = ins_mir["weights"]
        mirror_target = mirror_index(body_coords, mirror_src)
        mt_groups = wm[mirror_target]["groups"]
        assert abs(mt_groups.get("forearm.R", 0.0) - 0.6) < 1e-5, mt_groups
        assert abs(mt_groups.get("hand.R", 0.0) - 0.4) < 1e-5, mt_groups
        assert "forearm.L" not in mt_groups and "hand.L" not in mt_groups
        max_mirror_weight_err = 0.0
        mirrored_pairs = 0
        for vi, c in enumerate(body_coords):
            if c[0] <= 1e-6:
                continue
            ti = mirror_index(body_coords, vi)
            mirrored_pairs += 1
            expected = {map_side_name(k): v for k, v in wm[vi]["groups"].items() if v > 0}
            actual = wm[ti]["groups"]
            keys = set(expected) | set(actual)
            for k in keys:
                err = abs(expected.get(k, 0.0) - actual.get(k, 0.0))
                max_mirror_weight_err = max(max_mirror_weight_err, err)
        assert mirrored_pairs == 239, mirrored_pairs
        assert max_mirror_weight_err < 1e-5, max_mirror_weight_err
        max_opposite_after_mirror = 0.0
        for vi, c in enumerate(body_coords):
            if c[0] > 0.02:
                opposite_suffix = ".R"
            elif c[0] < -0.02:
                opposite_suffix = ".L"
            else:
                continue
            for gname, w in wm[vi]["groups"].items():
                if gname.endswith(opposite_suffix):
                    max_opposite_after_mirror = max(max_opposite_after_mirror, w)
        assert max_opposite_after_mirror < 1e-6, max_opposite_after_mirror
        for rec in wm:
            if rec["groups"]:
                assert abs(sum(rec["groups"].values()) - 1.0) < 1e-5, rec

        # --- Second mesh and weight transfer ---
        shell = script_query(S, CREATE_SHELL_JS)
        assert shell["name"] == "BodyShell" and shell["vertices"] == 500
        shell_local = shell["local"]
        trans = skin(S, "transfer", {
            "source": "SynthBody", "target": "BodyShell", "rig": "SynthRig",
            "method": "nearest_vertex", "max_influences": 4, "normalize": True,
        })
        assert trans["ok"] is True and trans["changed"] is True
        assert trans["source"] == "SynthBody" and trans["target"] == "BodyShell"
        assert trans["transferred_vertices"] == 500 and trans["vertices"] == 500
        assert trans["unbound_after_transfer"] == []
        assert trans["max_distance"] < 0.1, trans["max_distance"]
        assert len(trans["groups"]) == 19, trans["groups"]
        assert abs(trans["min_weight_sum"] - 1.0) < 1e-4
        assert abs(trans["max_weight_sum"] - 1.0) < 1e-4
        assert trans["modifier"]["created"] is True
        assert trans["skipped_source_groups"] == []

        ins_tgt = skin(S, "inspect", {"part": "BodyShell"})
        assert_weights_valid(ins_tgt["weights"], max_influences=4, tol=1e-4)
        tw = ins_tgt["weights"]
        max_transfer_err = 0.0
        for ti, tc in enumerate(shell["local"]):
            # independent nearest source vertex in world space (all transforms are identity)
            si = min(range(len(body_coords)), key=lambda i: dist(tc, body_coords[i]))
            expected = top_normalized(wm[si]["groups"], max_influences=4)
            actual = tw[ti]["groups"]
            for name in set(expected) | set(actual):
                max_transfer_err = max(
                    max_transfer_err,
                    abs(expected.get(name, 0.0) - actual.get(name, 0.0)),
                )
        assert max_transfer_err < 1e-4, max_transfer_err

        # --- Pose metrics: verify built-in elbow/squat poses and target deformation/LBS ---
        pose_js = POSE_METRICS_TEMPLATE.replace("__RIG__", json.dumps("SynthRig")).replace(
            "__PART__", json.dumps("BodyShell")
        )
        metrics = script_query(S, pose_js)
        assert any(m["type"] == "ARMATURE" and m["object"] == "SynthRig" for m in metrics["modifiers"])
        rest_b = metrics["rest_bones_world"]
        elbow_b = metrics["presets"]["elbow_bend"]
        squat_b = metrics["presets"]["squat"]
        elbow_angle = angle_deg(
            vec_sub(rest_b["forearm.L"]["tail"], rest_b["forearm.L"]["head"]),
            vec_sub(elbow_b["forearm.L"]["tail"], elbow_b["forearm.L"]["head"]),
        )
        assert 70.0 <= elbow_angle <= 90.0, elbow_angle
        elbow_lift = elbow_b["hand.L"]["tail"][2] - rest_b["hand.L"]["tail"][2]
        assert elbow_lift > 0.2, elbow_lift
        thigh_angle = angle_deg(
            vec_sub(rest_b["thigh.L"]["tail"], rest_b["thigh.L"]["head"]),
            vec_sub(squat_b["thigh.L"]["tail"], squat_b["thigh.L"]["head"]),
        )
        assert 50.0 <= thigh_angle <= 80.0, thigh_angle
        knee_flex = angle_deg(
            vec_sub(squat_b["shin.L"]["head"], squat_b["thigh.L"]["head"]),
            vec_sub(squat_b["foot.L"]["head"], squat_b["shin.L"]["head"]),
        )
        assert 70.0 <= knee_flex <= 100.0, knee_flex
        knee_forward = squat_b["shin.L"]["head"][1] - rest_b["shin.L"]["head"][1]
        assert knee_forward < -0.2, knee_forward
        assert squat_b["foot.L"]["head"][2] < squat_b["shin.L"]["head"][2], squat_b

        lbs = python_lbs_check(
            tw, shell_local, metrics["part_world"], metrics["rig_world"],
            metrics["pose_bones_elbow"], metrics["part_pose_world_elbow"],
        )
        assert lbs["max_lbs_error"] < 1e-4, lbs
        assert lbs["max_displacement"] > 0.1, lbs
        assert lbs["moved_vertices"] > 100, lbs
        # left hand target vertices move upward under the positive elbow bend
        left_hand_moves = [
            metrics["part_pose_world_elbow"][i][2] - shell_local[i][2]
            for i, rec in enumerate(tw)
            if shell_local[i][0] > 0.75 and rec["groups"].get("forearm.L", 0.0) > 0.2
        ]
        assert left_hand_moves and max(left_hand_moves) > 0.1, max(left_hand_moves or [0])

        # --- Healthy baseline audit: zero false positives for both poses ---
        audit_clean_src = skin(S, "audit", {
            "part": "SynthBody", "scenarios": ["elbow_bend", "squat"], "max_influences": 4,
        })
        assert audit_clean_src["part"] == "SynthBody" and audit_clean_src["rig"] == "SynthRig"
        assert audit_clean_src["preserve_volume"] is False
        assert_audit_clean(audit_clean_src, ["elbow_bend", "squat"])
        for name, expected in (("elbow_bend", {"forearm.L", "forearm.R"}),
                               ("squat", {"thigh.L", "thigh.R", "shin.L", "shin.R"})):
            sc = audit_scenario(audit_clean_src, name)
            assert set(sc["applied_bones"].keys()) == expected, sc["applied_bones"]

        audit_clean_tgt = skin(S, "audit", {
            "part": "BodyShell", "scenarios": ["elbow_bend", "squat"], "max_influences": 4,
        })
        assert audit_clean_tgt["modifier_count"] == 1
        assert_audit_clean(audit_clean_tgt, ["elbow_bend", "squat"])

        custom_audit = skin(S, "audit", {
            "part": "SynthBody",
            "poses": [{"name": "custom_elbow", "bones": {"forearm.L": {"rotate_euler_deg": [70, 0, 0]}}}],
            "max_influences": 4,
        })
        assert_audit_clean(custom_audit, ["custom_elbow"])
        assert audit_scenario(custom_audit, "custom_elbow")["applied_bones"] == {"forearm.L": [70, 0, 0]}
        shorthand_audit = skin(S, "audit", {"part": "BodyShell", "pose": "elbow_bend"})
        assert_audit_clean(shorthand_audit, ["elbow_bend"])

        # --- Controlled bad-weight injection ---
        used = set()
        unbound_targets = pick_left_near(body_coords, [0.56, 0.0, 1.35], 5, used)
        used.update(unbound_targets)
        cross_targets = pick_left_near(body_coords, [0.63, 0.0, 1.35], 4, used)
        used.update(cross_targets)
        unnorm_target = pick_left_near(body_coords, [0.70, 0.0, 1.35], 1, used)[0]
        used.add(unnorm_target)
        distant_target = pick_left_near(body_coords, [0.48, 0.0, 1.35], 1, used)[0]
        used.add(distant_target)
        limit_target = pick_left_near(body_coords, [0.80, 0.0, 1.35], 1, used)[0]
        used.add(limit_target)

        assignments = []
        for vi in unbound_targets:
            assignments.append({"vertex": vi, "group": "forearm.L", "weight": 0})
        for vi in cross_targets:
            assignments.append({"vertex": vi, "group": "forearm.L", "weight": 0.2})
            assignments.append({"vertex": vi, "group": "forearm.R", "weight": 0.8})
        assignments.append({"vertex": unnorm_target, "group": "forearm.L", "weight": 1.7})
        assignments.append({"vertex": distant_target, "group": "foot.L", "weight": 0.9})
        assignments.append({"vertex": distant_target, "group": "forearm.L", "weight": 0.1})
        six = [
            ("forearm.L", 0.55), ("hand.L", 0.25), ("upper_arm.L", 0.08),
            ("chest", 0.05), ("spine", 0.04), ("hips", 0.03),
        ]
        for group, weight in six:
            assignments.append({"vertex": limit_target, "group": group, "weight": weight})

        injected = skin(S, "set_weights", {"part": "SynthBody", "clear": True, "assignments": assignments})
        assert injected["assignments_applied"] == len(assignments)
        assert set(unbound_targets).issubset(set(injected["zero_weight_vertices"]))

        audit_bad = skin(S, "audit", {
            "part": "SynthBody", "scenarios": ["elbow_bend", "squat"], "max_influences": 4,
        })
        allowed_bad = set(unbound_targets) | set(cross_targets) | {unnorm_target, distant_target}
        assert_audit_detects(
            audit_bad,
            ["elbow_bend", "squat"],
            expected_unbound=set(unbound_targets),
            expected_kinds={
                "cross_side_influence": set(cross_targets),
                "unnormalized_weights": {unnorm_target},
                "distant_influence": {distant_target},
            },
            allowed_bad_indices=allowed_bad,
        )
        for pose_name in ("elbow_bend", "squat"):
            sc = audit_scenario(audit_bad, pose_name)
            unbound_idx = {v["index"] for v in sc["unbound_vertices"]}
            assert unbound_idx == set(unbound_targets), unbound_idx
            assert {e["index"] for e in sc["exceeds_influence_limit"]} == {limit_target}, sc["exceeds_influence_limit"]
            # Verify echoed positions/weights for injected vertices.
            by_idx = {v["index"]: v for v in sc["unbound_vertices"]}
            for vi in unbound_targets:
                assert dist(by_idx[vi]["position"], body_coords[vi]) < 1e-5
                assert by_idx[vi]["weight_sum"] < 1e-6
            cross_issues = [
                e for e in sc["bad_influences"]
                if e["kind"] == "cross_side_influence" and e["index"] in cross_targets
            ]
            assert {e["index"] for e in cross_issues} == set(cross_targets)
            for e in cross_issues:
                assert abs(e["value"] - 0.8) < 1e-5, e
                assert abs(e["groups"]["forearm.R"] - 0.8) < 1e-5, e
                assert dist(e["position"], body_coords[e["index"]]) < 1e-5
            unnorm_issues = [
                e for e in sc["bad_influences"]
                if e["kind"] == "unnormalized_weights" and e["index"] == unnorm_target
            ]
            assert len(unnorm_issues) == 1
            assert abs(unnorm_issues[0]["value"] - 1.7) < 1e-5, unnorm_issues[0]
            assert len(kind_indices(sc)) <= len(allowed_bad), sorted(kind_indices(sc))

        # --- Manual repair, normalize, limit, re-audit ---
        repair_assignments = []
        for vi in list(unbound_targets) + list(cross_targets) + [unnorm_target, distant_target]:
            repair_assignments.append({"vertex": vi, "group": "forearm.L", "weight": 1.0})
        repaired = skin(S, "set_weights", {"part": "SynthBody", "clear": True, "assignments": repair_assignments})
        assert repaired["zero_weight_vertices"] == []

        norm = skin(S, "normalize", {"part": "SynthBody"})
        assert norm["ok"] is True and norm["changed"] is True
        assert abs(norm["min_weight_sum"] - 1.0) < 1e-5, norm
        assert abs(norm["max_weight_sum"] - 1.0) < 1e-5, norm
        assert norm["zero_weight_vertices"] == []

        lim_check = skin(S, "limit", {"part": "SynthBody", "max_influences": 4, "enforce": False})
        assert lim_check["changed"] is False and lim_check["enforced"] is False
        assert lim_check["before"]["vertices_exceeding"] >= 1
        assert limit_target in {v["index"] for v in lim_check["violations"]}

        lim = skin(S, "limit", {"part": "SynthBody", "max_influences": 4})
        assert lim["ok"] is True and lim["changed"] is True and lim["enforced"] is True
        assert lim["before"]["max_influences_seen"] >= 6
        assert lim["before"]["vertices_exceeding"] >= 1
        assert lim["after"]["max_influences_seen"] <= 4
        assert lim["after"]["vertices_exceeding"] == 0
        assert abs(lim["after"]["min_weight_sum"] - 1.0) < 1e-5, lim["after"]
        assert abs(lim["after"]["max_weight_sum"] - 1.0) < 1e-5, lim["after"]
        assert limit_target in {v["index"] for v in lim["violations"]}

        final_ins = skin(S, "inspect", {"part": "SynthBody"})
        assert_weights_valid(final_ins["weights"], max_influences=4, tol=1e-5)
        lt_groups = final_ins["weights"][limit_target]["groups"]
        assert len([w for w in lt_groups.values() if w > 1e-9]) == 4, lt_groups
        assert abs(sum(lt_groups.values()) - 1.0) < 1e-5

        audit_fixed = skin(S, "audit", {
            "part": "SynthBody", "scenarios": ["elbow_bend", "squat"], "max_influences": 4,
        })
        assert_audit_clean(audit_fixed, ["elbow_bend", "squat"])

        # --- Bonus: independent GLB binary JOINTS_0/WEIGHTS_0 limit check ---
        glb_path = root / "skinned.glb"
        srun(S, "export", glb_path)
        glb_stats = check_glb_influence_limit(glb_path, max_influences=4)
        assert glb_stats["max_influences_seen"] <= 4
        assert glb_stats["max_weight_sum_error"] < 1e-3

        # transfer max_distance rejects far target vertices as unbound
        far_transfer = skin(S, "transfer", {
            "source": "SynthBody", "target": "BodyShell", "rig": "SynthRig",
            "max_distance": 0.001,
        })
        assert far_transfer["transferred_vertices"] == 0
        assert len(far_transfer["unbound_after_transfer"]) == 500
        assert far_transfer["min_weight_sum"] == 0 and far_transfer["max_weight_sum"] == 0

        # Remove the armature modifier to verify LBS-mismatch and fold criteria catch non-LBS state
        script_query(
            S,
            'const ob = C.scene.objects.find(o => o.name === "SynthBody");'
            'for (const m of Array.from(ob.modifiers)) if (m.type === "ARMATURE") ob.modifiers.remove(m);'
            'return ob.modifiers.length;',
        )
        audit_broken = skin(S, "audit", {
            "part": "SynthBody", "scenarios": ["elbow_bend"], "max_influences": 4,
        })
        sc_b = audit_scenario(audit_broken, "elbow_bend")
        assert audit_broken["modifier_count"] == 0
        assert sc_b["unbound_count"] == 0
        assert kind_indices(sc_b, "lbs_mismatch"), "expected lbs_mismatch after modifier removal"
        assert kind_indices(sc_b, "displacement_fold"), "expected displacement_fold after modifier removal"
        assert sc_b["max_lbs_error"] > 0.01, sc_b["max_lbs_error"]

        # --- Negative CLI inputs and checker self-tests on an auxiliary session ---
        srun(A, "session", "reset")
        srun(A, "run", str(FIXTURE))
        seq_before = srun(A, "history")["data"]["sequence"]
        for bad_options in (
            {"assignments": [{"vertex": 0, "group": "forearm.L", "weight": -0.2}]},
            {"assignments": [{"vertex": 99999, "group": "forearm.L", "weight": 0.5}]},
            {"assignments": [{"vertex": 0, "group": "no_such_group", "weight": 0.5}]},
        ):
            skin(A, "set_weights", bad_options, error="INVALID_SKIN")
        skin(A, "audit", {"poses": [{"name": "bad", "bones": {"missing_bone": {"rotate_euler_deg": [10, 0, 0]}}}]}, error="INVALID_SKIN")
        skin(A, "generate", {"bone_filter": ["not_a_bone"]}, error="INVALID_SKIN")
        skin(A, "mirror", {"axis": "Q"}, error="INVALID_SKIN")
        skin(A, "transfer", {"source": "Nope", "target": "SynthBody"}, error="TARGET_NOT_FOUND")
        seq_after = srun(A, "history")["data"]["sequence"]
        assert seq_after == seq_before, (seq_before, seq_after)

        # bone_filter generate (both sides so the same-side filter still binds every vertex)
        filter_bones = [
            "upper_arm.L", "forearm.L", "hand.L",
            "upper_arm.R", "forearm.R", "hand.R",
        ]
        gen_f = skin(A, "generate", {"bone_filter": filter_bones, "max_influences": 3})
        assert gen_f["groups_created"] == filter_bones, gen_f["groups_created"]
        ins_f = skin(A, "inspect", {})
        assert set(g["name"] for g in ins_f["vertex_groups"]) == set(filter_bones)
        assert_weights_valid(ins_f["weights"], max_influences=3, tol=1e-4)

        # regenerate full weights for group form / orphan / limit-enforce:false checks
        skin(A, "generate", {})
        skin(A, "set_weights", {
            "group": "forearm.L", "indices": [144, 145, 146], "weights": [0.2, 0.4, 0.6],
        })
        ins_g = skin(A, "inspect", {"indices": [144, 145, 146]})
        got = {rec["index"]: rec["groups"].get("forearm.L") for rec in ins_g["weights"]}
        assert abs(got[144] - 0.2) < 1e-6 and abs(got[145] - 0.4) < 1e-6 and abs(got[146] - 0.6) < 1e-6, got

        orphan_vi = 200
        orphan_res = skin(A, "set_weights", {
            "clear": True, "allow_orphan_group": True,
            "assignments": [{"vertex": orphan_vi, "group": "ghost.L", "weight": 1.0}],
        })
        assert "ghost.L" in orphan_res["groups_created"]
        audit_orphan = skin(A, "audit", {"scenarios": ["elbow_bend"]})
        sc_o = audit_scenario(audit_orphan, "elbow_bend")
        orphan_issue_verts = kind_indices(sc_o, "orphan_group")
        assert orphan_vi in orphan_issue_verts, sc_o["bad_influences"][:5]

        limit_vi = 170
        five = [("forearm.L", 0.2), ("hand.L", 0.2), ("upper_arm.L", 0.2), ("chest", 0.2), ("spine", 0.2)]
        skin(A, "set_weights", {
            "clear": True,
            "assignments": [{"vertex": limit_vi, "group": g, "weight": w} for g, w in five],
        })
        lim_aux = skin(A, "limit", {"max_influences": 4, "enforce": False})
        assert lim_aux["changed"] is False
        assert lim_aux["before"]["max_influences_seen"] == 5
        assert lim_aux["before"]["vertices_exceeding"] >= 1
        assert limit_vi in {v["index"] for v in lim_aux["violations"]}
        ins_aux = skin(A, "inspect", {"indices": [limit_vi]})
        assert len([w for w in ins_aux["weights"][0]["groups"].values() if w > 1e-9]) == 5

        # --- Regression: mirror many-to-one collision must never produce weight sum > 1 ---
        script_query(
            A,
            'const m = D.meshes.new("TinyMesh");'
            'm.from_pydata([[1,0,0],[1.0005,0,0],[-1,0,0]],[],[]);'
            'const ob = D.objects.new("Tiny", m);'
            'C.scene.collection.objects.link(ob);'
            'return {name: ob.name, vertices: m.vertices.length};',
        )
        skin(A, "set_weights", {
            "part": "Tiny", "allow_orphan_group": True,
            "assignments": [
                {"vertex": 0, "group": "hand.L", "weight": 1},
                {"vertex": 1, "group": "forearm.L", "weight": 1},
            ],
        })
        seq_tiny = srun(A, "history")["data"]["sequence"]
        skin(A, "mirror", {"part": "Tiny", "strict": True}, error="MIRROR_AMBIGUOUS")
        assert srun(A, "history")["data"]["sequence"] == seq_tiny, "rejected mirror changed history"
        tiny_after_reject = skin(A, "inspect", {"part": "Tiny"})
        assert tiny_after_reject["weights"][2]["groups"] == {}, tiny_after_reject["weights"][2]
        assert tiny_after_reject["weights"][2]["weight_sum"] == 0

        tiny_mirror = skin(A, "mirror", {"part": "Tiny", "strict": False})
        assert tiny_mirror["ok"] is True and tiny_mirror["changed"] is True
        assert tiny_mirror["matched_vertices"] == 2, tiny_mirror
        assert tiny_mirror["mirrored_vertices"] == 1, tiny_mirror
        assert tiny_mirror["collision_count"] == 1, tiny_mirror
        assert tiny_mirror["collisions"] == [{"target": 2, "sources": [0, 1]}], tiny_mirror["collisions"]
        tiny_ins = skin(A, "inspect", {"part": "Tiny"})
        assert_weights_valid(tiny_ins["weights"], max_influences=4, tol=1e-5)
        tiny_target = tiny_ins["weights"][2]["groups"]
        assert abs(tiny_target.get("hand.R", 0.0) - 0.5) < 1e-5, tiny_target
        assert abs(tiny_target.get("forearm.R", 0.0) - 0.5) < 1e-5, tiny_target
        assert abs(sum(tiny_target.values()) - 1.0) < 1e-5, tiny_target

    finally:
        for sess in (S, A):
            try:
                srun(sess, "session", "close")
            except Exception:
                pass


if __name__ == "__main__":
    with TemporaryDirectory(prefix="bk-skin-") as home:
        os.environ.update(BK_HOME=home, BAKU_GPU="0", PYTHONDONTWRITEBYTECODE="1")
        try:
            workflow(Path(home))
            print("skinning tests passed")
        finally:
            subprocess.run([os.getenv("BK", "bk"), "session", "close"], capture_output=True)
