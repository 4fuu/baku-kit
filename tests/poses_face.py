"""End-to-end Phase 4E checks: body pose library, facial shape keys, gaze/mouth keyframes.

Runs against the pinned Baku 0.7.5 runtime. Uses independent Python math for linear
shape-key blending, body snapshot diffs, curve sampling and GLB channel inspection,
plus explicit self-tests that the diff checkers detect deliberate pollution.
"""

import copy
import json
import math
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

from character_glb import script_query, srun
from glb_oracle import load_glb

REPO = Path(__file__).resolve().parents[1]
FIXTURE = REPO / "examples" / "synthetic-character.js"
WALK_FRAMES = [1, 7, 13, 19, 25]
MOUTH_KEYS = [[1, 0.1], [13, 0.9], [25, 0.1]]
GAZE_KEYS = [[1, [-0.25, -0.8, 1.55]], [13, [0.0, -0.8, 1.55]], [25, [0.25, -0.8, 1.55]]]


def result_of(resp):
    return resp["data"].get("result", resp["data"])


def run_env(env, *args, error=None, script=None):
    process = subprocess.run(
        [os.getenv("BK", "bk"), "--json", *args],
        stdout=subprocess.PIPE,
        input=script,
        text=True,
        env=env,
    )
    result = json.loads(process.stdout)
    assert result["ok"] == (error is None) == (process.returncode == 0), result.get("error")
    if error:
        assert result["error"]["code"] == error, result["error"]
    return result


def script_env(env, session, code):
    result = run_env(env, "--session", session, "script", "-", script=code)
    data = result["data"]
    if data.get("result") is None and data.get("result_file"):
        rf = Path(data["result_file"])
        value = json.loads(rf.read_text())
        rf.unlink(missing_ok=True)
        return value
    return data["result"]


BODY_SCRIPT = r"""
const scene = C.scene;
const rig = D.objects.get("SynthRig");
const names = JSON.parse(scene["bk_body_bones"]);
const frames = __FRAMES__;
const orig = scene.frame_current;
function mulPoint(m, v) {
  return [
    m[0][0]*v[0] + m[0][1]*v[1] + m[0][2]*v[2] + m[0][3],
    m[1][0]*v[0] + m[1][1]*v[1] + m[1][2]*v[2] + m[1][3],
    m[2][0]*v[0] + m[2][1]*v[1] + m[2][2]*v[2] + m[2][3],
  ];
}
const out = { frames: {}, local: {} };
for (const f of frames) {
  scene.frame_set(f);
  C.view_layer.update();
  const dg = C.evaluated_depsgraph_get();
  const rEv = rig.evaluated_get(dg);
  const rwm = rEv.matrix_world;
  const bones = {};
  for (const n of names) {
    const pb = rEv.pose.bones.get(n);
    bones[n] = {
      head: mulPoint(rwm, [pb.head[0], pb.head[1], pb.head[2]]),
      tail: mulPoint(rwm, [pb.tail[0], pb.tail[1], pb.tail[2]]),
    };
  }
  out.frames[String(f)] = bones;
}
scene.frame_set(orig);
C.view_layer.update();
for (const n of names) {
  const pb = rig.pose.bones.get(n);
  out.local[n] = {
    location: [pb.location[0], pb.location[1], pb.location[2]],
    rotation_mode: pb.rotation_mode,
    rotation_euler: [pb.rotation_euler[0], pb.rotation_euler[1], pb.rotation_euler[2]],
    rotation_quaternion: [pb.rotation_quaternion[0], pb.rotation_quaternion[1], pb.rotation_quaternion[2], pb.rotation_quaternion[3]],
    scale: [pb.scale[0], pb.scale[1], pb.scale[2]],
  };
}
return out;
"""

FACE_SCRIPT = r"""
const scene = C.scene;
const rig = D.objects.get("SynthRig");
const body = D.objects.get("SynthBody");
const kd = body.data.shape_keys;
const gazeObj = D.objects.get("GazeTarget");
const frames = __FRAMES__;
const orig = scene.frame_current;
function mulPoint(m, v) {
  return [
    m[0][0]*v[0] + m[0][1]*v[1] + m[0][2]*v[2] + m[0][3],
    m[1][0]*v[0] + m[1][1]*v[1] + m[1][2]*v[2] + m[1][3],
    m[2][0]*v[0] + m[2][1]*v[1] + m[2][2]*v[2] + m[2][3],
  ];
}
const basisKb = kd.key_blocks.get("Basis");
const openKb = kd.key_blocks.get("MouthOpen");
const jawIdx = [];
for (let i = 0; i < basisKb.data.length; i++) {
  const a = basisKb.data[i].co;
  const c = openKb.data[i].co;
  if (Math.hypot(c[0]-a[0], c[1]-a[1], c[2]-a[2]) > 0.005) jawIdx.push(i);
}
const out = {};
for (const f of frames) {
  scene.frame_set(f);
  C.view_layer.update();
  const dg = C.evaluated_depsgraph_get();
  const rEv = rig.evaluated_get(dg);
  const rwm = rEv.matrix_world;
  const dirs = {};
  for (const bn of ["eye.L", "eye.R"]) {
    const pb = rEv.pose.bones.get(bn);
    const h = mulPoint(rwm, [pb.head[0], pb.head[1], pb.head[2]]);
    const t = mulPoint(rwm, [pb.tail[0], pb.tail[1], pb.tail[2]]);
    const d = [t[0]-h[0], t[1]-h[1], t[2]-h[2]];
    const n = Math.hypot(d[0], d[1], d[2]) || 1;
    dirs[bn] = [d[0]/n, d[1]/n, d[2]/n];
  }
  const sk = {};
  for (const kb of kd.key_blocks) {
    if (kb.name !== "Basis") sk[kb.name] = kb.value;
  }
  const ev = body.evaluated_get(dg);
  const mesh = ev.to_mesh();
  const mw = ev.matrix_world;
  const jaw = [];
  for (const vi of jawIdx) {
    const co = mesh.vertices[vi].co;
    jaw.push(mulPoint(mw, [co[0], co[1], co[2]]));
  }
  ev.to_mesh_clear();
  out[String(f)] = {
    sk: sk,
    dirs: dirs,
    gaze: [gazeObj.location[0], gazeObj.location[1], gazeObj.location[2]],
    jaw: jaw,
  };
}
scene.frame_set(orig);
C.view_layer.update();
return out;
"""

BLEND_READ_SCRIPT = r"""
const body = D.objects.get("SynthBody");
const kd = body.data.shape_keys;
C.view_layer.update();
const dg = C.evaluated_depsgraph_get();
const ev = body.evaluated_get(dg);
const mesh = ev.to_mesh();
const mw = ev.matrix_world;
function mulPoint(m, v) {
  return [
    m[0][0]*v[0] + m[0][1]*v[1] + m[0][2]*v[2] + m[0][3],
    m[1][0]*v[0] + m[1][1]*v[1] + m[1][2]*v[2] + m[1][3],
    m[2][0]*v[0] + m[2][1]*v[1] + m[2][2]*v[2] + m[2][3],
  ];
}
const verts = [];
for (let i = 0; i < mesh.vertices.length; i++) {
  const co = mesh.vertices[i].co;
  verts.push(mulPoint(mw, [co[0], co[1], co[2]]));
}
ev.to_mesh_clear();
const sk = {};
for (const kb of kd.key_blocks) if (kb.name !== "Basis") sk[kb.name] = kb.value;
return { verts: verts, sk: sk };
"""

EYE_SCRIPT = r"""
const scene = C.scene;
const rig = D.objects.get("SynthRig");
const frames = __FRAMES__;
const orig = scene.frame_current;
const bodyNames = JSON.parse(scene["bk_body_bones"]);
function mulPoint(m, v) {
  return [
    m[0][0]*v[0] + m[0][1]*v[1] + m[0][2]*v[2] + m[0][3],
    m[1][0]*v[0] + m[1][1]*v[1] + m[1][2]*v[2] + m[1][3],
    m[2][0]*v[0] + m[2][1]*v[1] + m[2][2]*v[2] + m[2][3],
  ];
}
const out = {};
for (const f of frames) {
  scene.frame_set(f);
  C.view_layer.update();
  const dg = C.evaluated_depsgraph_get();
  const rEv = rig.evaluated_get(dg);
  const rwm = rEv.matrix_world;
  const eye = {};
  for (const bn of ["eye.L", "eye.R"]) {
    const pb = rig.pose.bones.get(bn);
    const ev = rEv.pose.bones.get(bn);
    const h = mulPoint(rwm, [ev.head[0], ev.head[1], ev.head[2]]);
    const t = mulPoint(rwm, [ev.tail[0], ev.tail[1], ev.tail[2]]);
    const d = [t[0]-h[0], t[1]-h[1], t[2]-h[2]];
    const n = Math.hypot(d[0], d[1], d[2]) || 1;
    eye[bn] = {
      rot: [pb.rotation_euler[0], pb.rotation_euler[1], pb.rotation_euler[2]],
      dir: [d[0]/n, d[1]/n, d[2]/n],
    };
  }
  const body = {};
  for (const bn of bodyNames) {
    const pb = rig.pose.bones.get(bn);
    body[bn] = {
      location: [pb.location[0], pb.location[1], pb.location[2]],
      rotation_euler: [pb.rotation_euler[0], pb.rotation_euler[1], pb.rotation_euler[2]],
      rotation_quaternion: [pb.rotation_quaternion[0], pb.rotation_quaternion[1], pb.rotation_quaternion[2], pb.rotation_quaternion[3]],
      scale: [pb.scale[0], pb.scale[1], pb.scale[2]],
    };
  }
  out[String(f)] = { eye: eye, body: body };
}
scene.frame_set(orig);
C.view_layer.update();
return out;
"""

CLIP_META_SCRIPT = r"""
const scene = C.scene;
const body = D.objects.get("SynthBody");
const kd = body.data.shape_keys;
const gaze = D.objects.get("GazeTarget");
const rig = D.objects.get("SynthRig");
const clips = JSON.parse(scene["bk_clips"]);
const walk = clips.find(c => c.name === "Walk");
const fake = {};
for (const n of ["Walk.Body", "Walk.Face", "Walk.Gaze"]) {
  const a = D.actions.get(n);
  fake[n] = a ? !!a.use_fake_user : false;
}
const names = ["Walk.Body", "Walk.Face", "Walk.Gaze"];
const exists = {};
for (const n of names) exists[n] = !!D.actions.get(n);
return {
  walk: walk,
  fake: fake,
  exists: exists,
  shape_action: kd.animation_data && kd.animation_data.action ? kd.animation_data.action.name : null,
  gaze_action: gaze.animation_data && gaze.animation_data.action ? gaze.animation_data.action.name : null,
  rig_action: rig.animation_data && rig.animation_data.action ? rig.animation_data.action.name : null,
};
"""


def read_body(session, frames, env=None, script_runner=None):
    code = BODY_SCRIPT.replace("__FRAMES__", json.dumps(frames))
    if script_runner is None:
        return script_query(session, code)
    return script_runner(env, session, code)


def read_face(session, frames):
    return script_query(session, FACE_SCRIPT.replace("__FRAMES__", json.dumps(frames)))


def read_eye(session, frames):
    return script_query(session, EYE_SCRIPT.replace("__FRAMES__", json.dumps(frames)))


ORIGINAL_CURVES_SCRIPT = r"""
const spec = __SPEC__;
const out = {};
for (const name of Object.keys(spec)) {
  const act = D.actions.get(name);
  if (!act) { out[name] = null; continue; }
  let total = 0;
  let eyeX = null;
  let eyeKeyCount = null;
  for (let li = 0; li < act.layers.length; li++) {
    const strips = act.layers[li].strips;
    for (let si = 0; si < strips.length; si++) {
      const bags = strips[si].channelbags;
      for (let bi = 0; bi < bags.length; bi++) {
        const fcs = bags[bi].fcurves;
        for (let ci = 0; ci < fcs.length; ci++) {
          total++;
          const fc = fcs[ci];
          if (fc.data_path === 'pose.bones["eye.L"].rotation_euler' && fc.array_index === 0) {
            eyeX = [];
            for (let k = 0; k < spec[name].length; k++) eyeX.push(fc.evaluate(spec[name][k]));
            eyeKeyCount = fc.keyframe_points.length;
          }
        }
      }
    }
  }
  out[name] = { total_curves: total, face_eye_x: eyeX, eye_key_count: eyeKeyCount };
}
return out;
"""

SWITCH_CLIP_SCRIPT = r"""
const scene = C.scene;
const clipName = __CLIP__;
const clips = JSON.parse(scene["bk_clips"]);
let clip = null;
for (let i = 0; i < clips.length; i++) if (clips[i].name === clipName) clip = clips[i];
if (!clip) throw new Error("unknown clip " + clipName);
const rig = D.objects.get("SynthRig");
const kd = D.objects.get("SynthBody").data.shape_keys;
const gaze = D.objects.get("GazeTarget");
const owners = [rig, kd, gaze];
for (const owner of owners) {
  if (!owner.animation_data) continue;
  owner.animation_data.action = null;
  for (const tr of owner.animation_data.nla_tracks) tr.mute = true;
}
function bind(owner, actionName) {
  if (!actionName) return;
  const act = D.actions.get(actionName);
  if (!act) throw new Error("missing action " + actionName);
  if (!owner.animation_data) owner.animation_data_create();
  owner.animation_data.action = act;
  if (act.slots && act.slots.length > 0) owner.animation_data.action_slot = act.slots[0];
}
bind(rig, clip.bone_action);
bind(kd, clip.face_action);
for (const aux of (clip.aux_actions || [])) {
  const ob = D.objects.get(aux.object);
  if (ob) bind(ob, aux.action);
}
scene["bk_active_clip"] = clip.name;
scene["bk_frames"] = clip.frames;
scene["bk_fps"] = clip.fps;
scene["bk_clip_kind"] = "character";
scene.render.fps = clip.fps;
scene.render.fps_base = 1;
scene.frame_start = 1;
scene.frame_end = clip.frames;
scene.frame_step = 1;
scene.frame_set(1);
C.view_layer.update();
return true;
"""


def read_action_eye_curves(session, spec):
    return script_query(session, ORIGINAL_CURVES_SCRIPT.replace("__SPEC__", json.dumps(spec)))


def assert_action_curves_preserved(expected, actual):
    assert set(expected) == set(actual)
    for name in expected:
        exp = expected[name]
        got = actual[name]
        assert exp is not None and got is not None, name
        assert got["total_curves"] == exp["total_curves"], (name, got["total_curves"], exp["total_curves"])
        assert got["eye_key_count"] == exp["eye_key_count"], (name, got["eye_key_count"], exp["eye_key_count"])
        assert exp["face_eye_x"] is not None and got["face_eye_x"] is not None, name
        assert len(got["face_eye_x"]) == len(exp["face_eye_x"]), name
        for a, b in zip(exp["face_eye_x"], got["face_eye_x"]):
            assert abs(a - b) < 1e-6, (name, a, b)


def switch_clip(session, name):
    return script_query(session, SWITCH_CLIP_SCRIPT.replace("__CLIP__", json.dumps(name)))


def angle_rad(a, b):
    dot = max(-1.0, min(1.0, sum(x * y for x, y in zip(a, b))))
    return math.acos(dot)


def max_body_delta(a, b):
    """Maximum head/tail distance (metres) between two body snapshot frame maps."""
    if set(a) != set(b):
        return float("inf")
    worst = 0.0
    for f in a:
        if set(a[f]) != set(b[f]):
            return float("inf")
        for bone in a[f]:
            for end in ("head", "tail"):
                if len(a[f][bone][end]) != len(b[f][bone][end]):
                    return float("inf")
                worst = max(worst, math.dist(a[f][bone][end], b[f][bone][end]))
    return worst


def curve_snapshot(report, include_gaze=True):
    out = {}
    for mesh, data in report.get("shape_keys", {}).items():
        for c in data.get("curves", []):
            out[(mesh, c["data_path"], c["array_index"])] = (
                c["key_count"],
                list(c.get("values_at_sample_frames") or []),
            )
    if include_gaze and report.get("gaze"):
        for c in report["gaze"].get("curves", []):
            out[("gaze", c["data_path"], c["array_index"])] = (
                c["key_count"],
                list(c.get("values_at_sample_frames") or []),
            )
    return out


def curve_max_delta(a, b):
    """Maximum sampled curve difference; infinity when a curve or key count is missing."""
    if set(a) != set(b):
        return float("inf")
    worst = 0.0
    for key in a:
        ca, va = a[key]
        cb, vb = b[key]
        if ca != cb or len(va) != len(vb):
            return float("inf")
        for x, y in zip(va, vb):
            worst = max(worst, abs(x - y))
    return worst


def linear_value(keys, frame):
    if frame <= keys[0][0]:
        return keys[0][1]
    if frame >= keys[-1][0]:
        return keys[-1][1]
    for (f0, v0), (f1, v1) in zip(keys, keys[1:]):
        if f0 <= frame <= f1:
            if f1 == f0:
                return v1
            t = (frame - f0) / (f1 - f0)
            return v0 + (v1 - v0) * t
    return keys[-1][1]


def linear_blend_max_error(base, smile, mouth, mix, ws, wm):
    assert len(base) == len(smile) == len(mouth) == len(mix)
    worst = 0.0
    max_single = 0.0
    for i in range(len(base)):
        for k in range(3):
            ds = smile[i][k] - base[i][k]
            dm = mouth[i][k] - base[i][k]
            d = mix[i][k] - base[i][k]
            max_single = max(max_single, abs(ds), abs(dm))
            worst = max(worst, abs(d - (ws * ds + wm * dm)))
    return worst, max_single


def angle_deg(a, b):
    dot = max(-1.0, min(1.0, sum(x * y for x, y in zip(a, b))))
    return math.degrees(math.acos(dot))


def self_check_detectors():
    base_frames = {
        "1": {
            "hips": {"head": [0.0, 0.0, 0.9], "tail": [0.0, 0.0, 1.0]},
            "thigh.L": {"head": [0.1, 0.0, 0.9], "tail": [0.1, 0.0, 0.5]},
        }
    }
    assert max_body_delta(base_frames, copy.deepcopy(base_frames)) == 0.0
    polluted_frames = copy.deepcopy(base_frames)
    polluted_frames["1"]["thigh.L"]["head"][2] += 0.05
    polluted_frames["1"]["thigh.L"]["tail"][2] += 0.05
    assert max_body_delta(base_frames, polluted_frames) >= 0.049999

    curves = {("SynthBody", 'key_blocks["MouthOpen"].value', 0): (3, [0.1, 0.9, 0.1])}
    assert curve_max_delta(curves, copy.deepcopy(curves)) == 0.0
    bad_curves = copy.deepcopy(curves)
    bad_curves[("SynthBody", 'key_blocks["MouthOpen"].value', 0)][1][1] += 0.2
    assert curve_max_delta(curves, bad_curves) >= 0.19999
    missing_curves = {}
    assert math.isinf(curve_max_delta(curves, missing_curves))

    base_v = [[0.0, 0.0, 0.0], [1.0, 1.0, 1.0]]
    smile_v = [[0.0, 0.0, 0.0], [1.02, 1.0, 1.0]]
    mouth_v = [[0.0, 0.0, 0.0], [1.0, 1.06, 1.0]]
    mix_v = [[0.0, 0.0, 0.0], [1.0 + 0.5 * 0.02, 1.0 + 0.25 * 0.06, 1.0]]
    err, max_single = linear_blend_max_error(base_v, smile_v, mouth_v, mix_v, 0.5, 0.25)
    assert err < 1e-9 and max_single >= 0.06
    bad_mix = copy.deepcopy(mix_v)
    bad_mix[1][0] += 0.01
    bad_err, _ = linear_blend_max_error(base_v, smile_v, mouth_v, bad_mix, 0.5, 0.25)
    assert bad_err > 0.005


def body_pose_fixture():
    return {
        "rig": "SynthRig",
        "bones": {
            "spine": {
                "location": [0, 0, 0], "rotation_mode": "XYZ",
                "rotation_euler": [0.32, 0.11, 0.23],
                "rotation_quaternion": [1, 0, 0, 0], "scale": [1, 1, 1],
            },
            "upper_arm.L": {
                "location": [0, 0, 0], "rotation_mode": "XYZ",
                "rotation_euler": [0.15, -0.1, 1.05],
                "rotation_quaternion": [1, 0, 0, 0], "scale": [1, 1, 1],
            },
            "forearm.L": {
                "location": [0, 0, 0], "rotation_mode": "XYZ",
                "rotation_euler": [0.5, 0.2, 0],
                "rotation_quaternion": [1, 0, 0, 0], "scale": [1, 1, 1],
            },
            "thigh.R": {
                "location": [0, 0, 0], "rotation_mode": "XYZ",
                "rotation_euler": [-0.38, 0.05, 0],
                "rotation_quaternion": [1, 0, 0, 0], "scale": [1, 1, 1],
            },
            "hips": {
                "location": [0.015, 0.02, 0.07], "rotation_mode": "XYZ",
                "rotation_euler": [0.06, 0, -0.04],
                "rotation_quaternion": [1, 0, 0, 0], "scale": [1, 1, 1],
            },
        },
    }


def second_pose():
    return {
        "rig": "SynthRig",
        "bones": {
            "spine": {
                "location": [0, 0, 0], "rotation_mode": "XYZ",
                "rotation_euler": [-0.2, 0, 0.1],
                "rotation_quaternion": [1, 0, 0, 0], "scale": [1, 1, 1],
            },
            "upper_arm.L": {
                "location": [0, 0, 0], "rotation_mode": "XYZ",
                "rotation_euler": [0, 0, 0.2],
                "rotation_quaternion": [1, 0, 0, 0], "scale": [1, 1, 1],
            },
        },
    }


def check_pose_library(root):
    session = "pose_main"
    fresh_session = "pose_fresh"
    library = root / "shared_pose_library"
    srun(session, "session", "reset")
    built = srun(session, "run", str(FIXTURE))["data"]["result"]
    body_bones = built["body_bones"]
    assert len(body_bones) == 18 and "eye.L" not in body_bones

    pose = body_pose_fixture()
    srun(session, "pose", "apply", json.dumps({"pose": pose, "mode": "override"}))
    captured = result_of(srun(session, "pose", "capture_pose"))
    assert captured["ok"] is True and captured["changed"] is False
    assert set(captured["pose"]["bones"]) == set(body_bones)
    assert captured["pose"]["face_bones_excluded"] == ["eye.L", "eye.R"]
    for bone, expected in pose["bones"].items():
        got = captured["pose"]["bones"][bone]
        for i in range(3):
            assert abs(got["rotation_euler"][i] - expected["rotation_euler"][i]) < 1e-6
            assert abs(got["location"][i] - expected["location"][i]) < 1e-6

    pose_world_ref = read_body(session, [1, 7, 13])["frames"]

    saved = result_of(srun(session, "pose", "library_save", json.dumps({"name": "hero_pose", "library": str(library)})))
    assert saved["saved"] is True and saved["name"] == "hero_pose"
    pose_file = library / "hero_pose.pose.json"
    assert pose_file.is_file()
    doc = json.loads(pose_file.read_text())
    assert doc["schema"] == "bk.pose/1" and doc["name"] == "hero_pose"
    assert set(doc["pose"].keys()) <= {"rig", "bones", "face_bones_excluded"}
    assert set(doc["pose"]["bones"]) == set(body_bones)
    assert "eye.L" not in doc["pose"]["bones"] and "eye.R" not in doc["pose"]["bones"]
    assert not ({"Smile", "MouthOpen", "Blink", "Basis"} & set(doc["pose"]["bones"]))
    for name in ("Smile", "MouthOpen", "Blink"):
        assert name not in json.dumps(doc["pose"]["bones"])
    for bone, expected in pose["bones"].items():
        got = doc["pose"]["bones"][bone]
        for i in range(3):
            assert abs(got["rotation_euler"][i] - expected["rotation_euler"][i]) < 1e-6

    listed = result_of(srun(session, "pose", "library_list", json.dumps({"library": str(library)})))
    assert listed["poses"] == ["hero_pose"]

    # Applying the pose must survive frame changes and not touch facial animation.
    before_load_face = result_of(srun(session, "pose", "inspect"))
    srun(session, "pose", "reset_body")
    reset_state = result_of(srun(session, "pose", "inspect"))
    assert all(abs(v) < 1e-6 for v in reset_state["body_bones"]["upper_arm.L"]["rotation_euler"])
    loaded = result_of(srun(session, "pose", "library_load", json.dumps({"name": "hero_pose", "library": str(library)})))
    assert loaded["ok"] is True and loaded["action"] == "library_load" and loaded["mode"] == "override"
    assert set(loaded["applied_bones"]) == set(body_bones)
    loaded_body = read_body(session, [1, 7, 13])
    assert max_body_delta(pose_world_ref, loaded_body["frames"]) < 1e-5
    for bone, expected in pose["bones"].items():
        got = loaded_body["local"][bone]
        for i in range(3):
            assert abs(got["rotation_euler"][i] - expected["rotation_euler"][i]) < 1e-5
            assert abs(got["location"][i] - expected["location"][i]) < 1e-5
    after_load = result_of(srun(session, "pose", "inspect"))
    assert after_load["shape_key_actions"]["SynthBody"]["action"] == before_load_face["shape_key_actions"]["SynthBody"]["action"]
    assert after_load["gaze"]["action_name"] == before_load_face["gaze"]["action_name"]
    assert after_load["gaze"]["location"] == before_load_face["gaze"]["location"]
    for key in ("Smile", "MouthOpen", "Blink"):
        assert abs(after_load["shape_keys"]["SynthBody"][key]["value"] - before_load_face["shape_keys"]["SynthBody"][key]["value"]) < 1e-6

    # Save, reopen, reset body, then load the same pose from disk.
    blend_path = root / "pose_library.blend"
    srun(session, "session", "save", str(blend_path))
    srun(session, "session", "close")
    srun(session, "session", "open", str(blend_path))
    srun(session, "pose", "reset_body")
    reopened_load = result_of(srun(session, "pose", "library_load", json.dumps({"name": "hero_pose", "library": str(library)})))
    assert reopened_load["ok"] is True
    reopened_body = read_body(session, [1, 7, 13])
    assert max_body_delta(pose_world_ref, reopened_body["frames"]) < 1e-5
    listed_after = result_of(srun(session, "pose", "library_list", json.dumps({"library": str(library)})))
    assert "hero_pose" in listed_after["poses"]

    # Fresh process and fresh BK_HOME with only the shared library directory.
    fresh_home = root / "fresh_home"
    fresh_home.mkdir()
    fresh_env = os.environ.copy()
    fresh_env["BK_HOME"] = str(fresh_home)
    fresh_env["BAKU_GPU"] = "0"
    fresh_env["PYTHONDONTWRITEBYTECODE"] = "1"
    try:
        run_env(fresh_env, "--session", fresh_session, "session", "reset")
        run_env(fresh_env, "--session", fresh_session, "run", str(FIXTURE))
        fresh_loaded = result_of(
            run_env(
                fresh_env, "--session", fresh_session, "pose", "library_load",
                json.dumps({"name": "hero_pose", "library": str(library)}),
            )
        )
        assert fresh_loaded["ok"] is True and fresh_loaded["mode"] == "override"
        fresh_body = read_body(fresh_session, [1, 7, 13], env=fresh_env, script_runner=script_env)
        assert max_body_delta(pose_world_ref, fresh_body["frames"]) < 1e-5
        for bone, expected in pose["bones"].items():
            got = fresh_body["local"][bone]
            for i in range(3):
                assert abs(got["rotation_euler"][i] - expected["rotation_euler"][i]) < 1e-5
                assert abs(got["location"][i] - expected["location"][i]) < 1e-5
    finally:
        try:
            run_env(fresh_env, "--session", fresh_session, "session", "close")
        except Exception:
            pass

    # OUTPUT_EXISTS without overwrite, overwrite=true replaces, invalid names write nothing.
    srun(session, "pose", "apply", json.dumps({"pose": second_pose(), "mode": "override"}))
    import hashlib

    old_hash = hashlib.sha256(pose_file.read_bytes()).hexdigest()
    existed = srun(
        session, "pose", "library_save",
        json.dumps({"name": "hero_pose", "library": str(library)}),
        error="OUTPUT_EXISTS",
    )
    assert existed["error"]["code"] == "OUTPUT_EXISTS"
    assert hashlib.sha256(pose_file.read_bytes()).hexdigest() == old_hash
    overwritten = result_of(
        srun(
            session, "pose", "library_save",
            json.dumps({"name": "hero_pose", "library": str(library), "overwrite": True}),
        )
    )
    assert overwritten["ok"] is True and overwritten["saved"] is True
    new_hash = hashlib.sha256(pose_file.read_bytes()).hexdigest()
    assert new_hash != old_hash
    second_doc = json.loads(pose_file.read_text())
    assert abs(second_doc["pose"]["bones"]["upper_arm.L"]["rotation_euler"][2] - 0.2) < 1e-6
    for bad_name in ("../evil", "", "bad/name", ".hidden"):
        fail = srun(
            session, "pose", "library_save",
            json.dumps({"name": bad_name, "library": str(library)}),
            error="INVALID_ARGUMENT",
        )
        assert fail["error"]["code"] == "INVALID_ARGUMENT"
    assert sorted(p.name for p in library.iterdir()) == ["hero_pose.pose.json"]
    assert not (root / "evil.pose.json").exists()
    missing = srun(
        session, "pose", "library_load",
        json.dumps({"name": "does_not_exist", "library": str(library)}),
        error="POSE_NOT_FOUND",
    )
    assert missing["error"]["code"] == "POSE_NOT_FOUND" and missing["error"]["exit_code"] == 3
    srun(session, "session", "close")


def check_facial_blend_and_keyframes(root):
    session = "face_main"
    srun(session, "session", "reset")
    built = srun(session, "run", str(FIXTURE))["data"]["result"]
    assert built["face_shape_keys"] == ["Smile", "MouthOpen", "Blink"]

    # Static body pose for every facial measurement (body itself is not under test here).
    srun(session, "pose", "apply", json.dumps({"pose": body_pose_fixture(), "mode": "override"}))
    # Clean facial baseline (unbinds shape-key action and zeroes shape keys/gaze).
    srun(session, "pose", "reset_expression")

    def read_blend():
        return script_query(session, BLEND_READ_SCRIPT)

    base = read_blend()
    for name in ("Smile", "MouthOpen", "Blink"):
        assert abs(base["sk"][name]) < 1e-6

    srun(session, "keyframe", "blend", json.dumps({"weights": {"Smile": 1.0}, "zero_others": True}))
    smile = read_blend()
    srun(session, "keyframe", "blend", json.dumps({"weights": {"MouthOpen": 1.0}, "zero_others": True}))
    mouth = read_blend()
    blended = result_of(
        srun(session, "keyframe", "blend", json.dumps({"weights": {"Smile": 0.5, "MouthOpen": 0.25}}))
    )
    assert blended["ok"] is True and blended["operation"] == "blend"
    assert abs(blended["weights"]["Smile"] - 0.5) < 1e-6
    assert abs(blended["weights"]["MouthOpen"] - 0.25) < 1e-6
    assert abs(blended["weights"]["Blink"]) < 1e-6
    mix = read_blend()
    assert abs(mix["sk"]["Smile"] - 0.5) < 1e-6
    assert abs(mix["sk"]["MouthOpen"] - 0.25) < 1e-6
    assert abs(mix["sk"]["Blink"]) < 1e-6
    linear_err, max_single = linear_blend_max_error(
        base["verts"], smile["verts"], mouth["verts"], mix["verts"], 0.5, 0.25
    )
    assert max_single > 0.01, max_single
    assert linear_err < 1e-5, linear_err

    gaze_mouth = {
        "clip": "Walk",
        "gaze": {"keys": GAZE_KEYS},
        "mouth": {"shape_key": "MouthOpen", "keys": MOUTH_KEYS},
    }
    gm = result_of(srun(session, "keyframe", "gaze_mouth", json.dumps(gaze_mouth)))
    assert gm["ok"] is True and gm["clip"] == "Walk"
    assert gm["gaze_action"] == "Walk.Gaze" and gm["mouth_action"] == "Walk.Face"
    assert gm["mouth_shape_key"] == "MouthOpen"
    assert gm["gaze_keys"] == 3 and gm["mouth_keys"] == 3

    inspect_before = result_of(
        srun(session, "keyframe", "inspect", json.dumps({"sample_frames": WALK_FRAMES}))
    )
    face_curves = inspect_before["shape_keys"]["SynthBody"]["curves"]
    mouth_curve = next(c for c in face_curves if c["data_path"] == 'key_blocks["MouthOpen"].value')
    assert mouth_curve["key_count"] == 3 and mouth_curve["first_frame"] == 1 and mouth_curve["last_frame"] == 25
    for f, got in zip(WALK_FRAMES, mouth_curve["values_at_sample_frames"]):
        exp = linear_value(MOUTH_KEYS, f)
        assert abs(got - exp) < 1e-4, (f, got, exp)
    smile_curve = next(c for c in face_curves if c["data_path"] == 'key_blocks["Smile"].value')
    assert smile_curve["key_count"] == 5 and abs(smile_curve["values_at_sample_frames"][0] - 0.15) < 1e-4
    gaze_curves = {c["array_index"]: c for c in inspect_before["gaze"]["curves"] if c["data_path"] == "location"}
    for f, val in zip(WALK_FRAMES, gaze_curves[0]["values_at_sample_frames"]):
        exp = linear_value([(k[0], k[1][0]) for k in GAZE_KEYS], f)
        assert abs(val - exp) < 1e-4, (f, val, exp)
    for axis, constant in ((1, -0.8), (2, 1.55)):
        for val in gaze_curves[axis]["values_at_sample_frames"]:
            assert abs(val - constant) < 1e-4

    face_motion = read_face(session, [1, 13, 25])
    mouth_values = [face_motion[str(f)]["sk"]["MouthOpen"] for f in (1, 13, 25)]
    for got, exp in zip(mouth_values, (0.1, 0.9, 0.1)):
        assert abs(got - exp) < 1e-4, got
    max_jaw_move = max(
        math.dist(a, b)
        for a, b in zip(face_motion["1"]["jaw"], face_motion["13"]["jaw"])
    )
    assert max_jaw_move > 0.01, max_jaw_move
    for eye in ("eye.L", "eye.R"):
        delta = angle_deg(face_motion["1"]["dirs"][eye], face_motion["13"]["dirs"][eye])
        assert delta > 3.0, (eye, delta)

    meta = script_query(session, CLIP_META_SCRIPT)
    walk_meta = meta["walk"]
    assert walk_meta["face_action"] == "Walk.Face" and walk_meta["bone_action"] == "Walk.Body"
    assert {"object": "GazeTarget", "action": "Walk.Gaze"} in walk_meta["aux_actions"]
    assert all(meta["fake"].values()), meta["fake"]
    assert all(meta["exists"].values()), meta["exists"]
    assert meta["shape_action"] == "Walk.Face" and meta["gaze_action"] == "Walk.Gaze"

    blend_path = root / "facial.blend"
    srun(session, "session", "save", str(blend_path))
    srun(session, "session", "close")
    srun(session, "session", "open", str(blend_path))
    inspect_after = result_of(
        srun(session, "keyframe", "inspect", json.dumps({"sample_frames": WALK_FRAMES}))
    )
    assert curve_max_delta(curve_snapshot(inspect_before), curve_snapshot(inspect_after)) < 1e-5
    face_after = read_face(session, [1, 13, 25])
    for got, exp in zip([face_after[str(f)]["sk"]["MouthOpen"] for f in (1, 13, 25)], (0.1, 0.9, 0.1)):
        assert abs(got - exp) < 1e-4, got
    for eye in ("eye.L", "eye.R"):
        assert angle_deg(face_after["1"]["dirs"][eye], face_after["13"]["dirs"][eye]) > 3.0

    glb_path = root / "facial_walk.glb"
    srun(session, "export", str(glb_path))
    doc, bin_data = load_glb(glb_path)
    anims = [a for a in doc["animations"] if a.get("name") == "Walk"]
    assert len(anims) == 1
    anim = anims[0]
    channels = {
        (doc["nodes"][c["target"]["node"]].get("name"), c["target"]["path"]): c
        for c in anim["channels"]
    }
    for key in (("GazeTarget", "translation"), ("SynthBody", "weights")):
        assert key in channels, sorted(channels)
        sampler = anim["samplers"][channels[key]["sampler"]]
        count = doc["accessors"][sampler["input"]]["count"]
        assert count == 25, (key, count)
    extras = doc["scenes"][doc["scene"]]["extras"]
    walk_export = next(c for c in extras["bk_clips"] if c["name"] == "Walk")
    assert walk_export["face_action"] == "Walk.Face"
    assert {"object": "GazeTarget", "action": "Walk.Gaze"} in walk_export["aux_actions"]
    expected = {(t["node"], t["path"]) for t in walk_export["expected_tracks"]}
    assert ("GazeTarget", "translation") in expected and ("SynthBody", "weights") in expected
    srun(session, "session", "close")


def check_reset_isolation(root):
    session = "iso_main"
    srun(session, "session", "reset")
    srun(session, "run", str(FIXTURE))
    srun(session, "pose", "apply", json.dumps({"pose": body_pose_fixture(), "mode": "override"}))
    gaze_mouth = {
        "clip": "Walk",
        "gaze": {"keys": GAZE_KEYS},
        "mouth": {"shape_key": "MouthOpen", "keys": MOUTH_KEYS},
    }
    srun(session, "keyframe", "gaze_mouth", json.dumps(gaze_mouth))

    body_ref = read_body(session, WALK_FRAMES)["frames"]
    face_ref_report = result_of(
        srun(session, "keyframe", "inspect", json.dumps({"sample_frames": WALK_FRAMES}))
    )
    face_ref = curve_snapshot(face_ref_report)
    face_ref_values = read_face(session, WALK_FRAMES)
    assert face_ref_values["1"]["sk"]["MouthOpen"] < 0.2
    assert face_ref_values["13"]["sk"]["MouthOpen"] > 0.8

    # Step B: reset expression must not move the body or touch rig animation.
    pose_before = result_of(srun(session, "pose", "inspect"))
    reset_exp = result_of(srun(session, "pose", "reset_expression"))
    assert reset_exp["ok"] is True and reset_exp["reset_gaze"] is True
    assert set(reset_exp["reset_shape_keys"]) == {"Smile", "MouthOpen", "Blink"}
    body_after_exp = read_body(session, WALK_FRAMES)["frames"]
    assert max_body_delta(body_ref, body_after_exp) < 1e-4
    face_after_exp = read_face(session, WALK_FRAMES)
    for f in WALK_FRAMES:
        for name in ("Smile", "MouthOpen", "Blink"):
            assert abs(face_after_exp[str(f)]["sk"][name]) < 1e-5, (f, name, face_after_exp[str(f)]["sk"])
        assert abs(face_after_exp[str(f)]["gaze"][0]) < 1e-5
    pose_after_exp = result_of(srun(session, "pose", "inspect"))
    assert pose_after_exp["shape_key_actions"]["SynthBody"]["action"] is None
    assert all(tr["mute"] for tr in pose_after_exp["shape_key_actions"]["SynthBody"]["nla_tracks"])
    assert pose_after_exp["gaze"]["action_name"] is None
    assert abs(pose_after_exp["gaze"]["location"][0]) < 1e-5
    assert pose_after_exp["rig_action"]["name"] == pose_before["rig_action"]["name"]
    assert pose_after_exp["rig_action"]["nla_tracks"] == pose_before["rig_action"]["nla_tracks"]
    for bone in pose_before["body_bones"]:
        assert max(
            abs(a - b)
            for a, b in zip(pose_after_exp["body_bones"][bone]["location"], pose_before["body_bones"][bone]["location"])
        ) < 1e-6
        assert max(
            abs(a - b)
            for a, b in zip(pose_after_exp["body_bones"][bone]["rotation_euler"], pose_before["body_bones"][bone]["rotation_euler"])
        ) < 1e-6
    exp_actions = result_of(srun(session, "keyframe", "inspect"))["actions"]
    assert exp_actions["Walk.Face"]["shape_key_curve_count"] >= 2
    assert exp_actions["Walk.Gaze"]["location_curve_count"] >= 3

    # Step C: re-key gaze and mouth so facial animation exists again.
    srun(session, "keyframe", "gaze_mouth", json.dumps(gaze_mouth))
    face_rekey_report = result_of(
        srun(session, "keyframe", "inspect", json.dumps({"sample_frames": WALK_FRAMES}))
    )
    assert curve_max_delta(face_ref, curve_snapshot(face_rekey_report)) < 1e-5
    face_rekey_values = read_face(session, WALK_FRAMES)
    assert abs(face_rekey_values["13"]["sk"]["MouthOpen"] - 0.9) < 1e-4

    # Step D: reset body must not damage facial/gaze animation or curves.
    reset_body = result_of(srun(session, "pose", "reset_body"))
    assert reset_body["ok"] is True
    assert reset_body["preserved"]["shape_key_curves_present"] is True
    assert reset_body["preserved"]["gaze_action"] == "Walk.Gaze"
    assert set(reset_body["preserved"]["face_shape_keys"]) == {"Smile", "MouthOpen", "Blink"}
    pose_reset = result_of(srun(session, "pose", "inspect"))
    assert pose_reset["rig_action"]["name"] is None
    for bone, data in pose_reset["body_bones"].items():
        for v in data["location"]:
            assert abs(v) < 1e-5, (bone, data["location"])
        for v in data["rotation_euler"]:
            assert abs(v) < 1e-5, (bone, data["rotation_euler"])
        for got, exp in zip(data["rotation_quaternion"], (1, 0, 0, 0)):
            assert abs(got - exp) < 1e-5, (bone, data["rotation_quaternion"])
        for v in data["scale"]:
            assert abs(v - 1.0) < 1e-5, (bone, data["scale"])
    body_reset_frames = read_body(session, [1, 7, 13])["frames"]
    rest_ref_frames = {"0": body_reset_frames["1"]}
    for f in ("1", "7", "13"):
        assert max_body_delta(rest_ref_frames, {"0": body_reset_frames[f]}) < 1e-5

    face_after_reset_report = result_of(
        srun(session, "keyframe", "inspect", json.dumps({"sample_frames": WALK_FRAMES}))
    )
    assert curve_max_delta(face_ref, curve_snapshot(face_after_reset_report)) < 1e-5
    face_after_reset = read_face(session, WALK_FRAMES)
    for f in WALK_FRAMES:
        exp = linear_value(MOUTH_KEYS, f)
        assert abs(face_after_reset[str(f)]["sk"]["MouthOpen"] - exp) < 1e-4, (f, exp)
    assert max(face_after_reset[str(f)]["sk"]["MouthOpen"] for f in WALK_FRAMES) - min(
        face_after_reset[str(f)]["sk"]["MouthOpen"] for f in WALK_FRAMES
    ) > 0.7
    for f in WALK_FRAMES:
        exp_x = linear_value([(k[0], k[1][0]) for k in GAZE_KEYS], f)
        assert abs(face_after_reset[str(f)]["gaze"][0] - exp_x) < 1e-4, (f, exp_x)
    for eye in ("eye.L", "eye.R"):
        assert angle_deg(face_after_reset["1"]["dirs"][eye], face_after_reset["13"]["dirs"][eye]) > 3.0
    meta = script_query(session, CLIP_META_SCRIPT)
    assert meta["shape_action"] == "Walk.Face" and meta["gaze_action"] == "Walk.Gaze"

    # Step E: save, reopen, body stays at rest and facial curves/values remain.
    blend_path = root / "isolation.blend"
    srun(session, "session", "save", str(blend_path))
    srun(session, "session", "close")
    srun(session, "session", "open", str(blend_path))
    pose_reopen = result_of(srun(session, "pose", "inspect"))
    for bone, data in pose_reopen["body_bones"].items():
        assert all(abs(v) < 1e-5 for v in data["rotation_euler"]), (bone, data["rotation_euler"])
        assert all(abs(v) < 1e-5 for v in data["location"]), (bone, data["location"])
    reopen_report = result_of(
        srun(session, "keyframe", "inspect", json.dumps({"sample_frames": WALK_FRAMES}))
    )
    assert curve_max_delta(face_ref, curve_snapshot(reopen_report)) < 1e-5
    face_reopen = read_face(session, WALK_FRAMES)
    for f in WALK_FRAMES:
        exp = linear_value(MOUTH_KEYS, f)
        assert abs(face_reopen[str(f)]["sk"]["MouthOpen"] - exp) < 1e-4, (f, exp)

    # Second mode: reset_expression while an animated body action (Walk.Body) is active.
    srun(
        session, "keyframe", "bones",
        json.dumps(
            {
                "clip": "Walk",
                "tracks": [
                    {
                        "bone": "thigh.L", "channel": "rotation_euler", "index": 0,
                        "keys": [[1, 0.05], [13, 0.5], [25, 0.05]],
                    }
                ],
            }
        ),
    )
    anim_before_report = result_of(srun(session, "keyframe", "inspect"))
    assert anim_before_report["rigs"][0]["bone_action"] == "Walk.Body"
    anim_body_ref = read_body(session, [1, 7, 13])["frames"]
    assert math.dist(anim_body_ref["1"]["thigh.L"]["tail"], anim_body_ref["13"]["thigh.L"]["tail"]) > 0.05
    pose_anim_before = result_of(srun(session, "pose", "inspect"))
    srun(session, "pose", "reset_expression")
    anim_body_after = read_body(session, [1, 7, 13])["frames"]
    assert max_body_delta(anim_body_ref, anim_body_after) < 1e-4
    pose_anim_after = result_of(srun(session, "pose", "inspect"))
    assert pose_anim_after["rig_action"]["name"] == "Walk.Body"
    assert pose_anim_after["rig_action"]["nla_tracks"] == pose_anim_before["rig_action"]["nla_tracks"]
    anim_face = read_face(session, [1, 7, 13])
    for f in (1, 7, 13):
        for name in ("Smile", "MouthOpen", "Blink"):
            assert abs(anim_face[str(f)]["sk"][name]) < 1e-5
    srun(session, "session", "close")


def check_face_bone_gaze_isolation(root):
    session = "eyebone_main"
    srun(session, "session", "reset")
    srun(session, "run", str(FIXTURE))
    # Mute eye constraints so evaluated bone direction reflects the eye rotation curves.
    script_query(
        session,
        r"""
const rig = D.objects.get("SynthRig");
for (const bn of ["eye.L", "eye.R"]) {
  const pb = rig.pose.bones.get(bn);
  for (const c of pb.constraints) c.influence = 0;
}
C.view_layer.update();
return true;
""",
    )
    frames = [1, 7, 13, 19, 25]
    expected_x = {1: 0.1, 7: 0.225, 13: 0.35, 19: 0.475, 25: 0.6}
    gaze_payload = {"gaze": {"bone": "eye.L", "keys": [[1, [0.1, 0, 0]], [25, [0.6, 0, 0]]]}}
    gm = result_of(srun(session, "keyframe", "gaze_mouth", json.dumps(gaze_payload)))
    assert gm["ok"] is True and gm["gaze_target"] == "eye.L"

    before = read_eye(session, frames)
    for f, val in expected_x.items():
        assert abs(before[str(f)]["eye"]["eye.L"]["rot"][0] - val) < 1e-4, (f, before[str(f)]["eye"]["eye.L"]["rot"])
    assert abs(angle_rad(before["1"]["eye"]["eye.L"]["dir"], before["25"]["eye"]["eye.L"]["dir"]) - 0.5) < 1e-3

    # reset_body must restore body rest while keeping the eye-bone curves playing.
    rb = result_of(srun(session, "pose", "reset_body"))
    assert rb["ok"] is True
    preserved = rb["preserved"]
    assert preserved["face_bone_curves_present"] is True
    assert preserved["face_bone_action"] == "Walk.Body.FaceOnly"
    assert preserved["rig_action_before"] == "Walk.Body"
    assert preserved["rig_action_after"] == "Walk.Body.FaceOnly"
    after_body = read_eye(session, frames)
    for f, val in expected_x.items():
        rot = after_body[str(f)]["eye"]["eye.L"]["rot"]
        assert abs(rot[0] - val) < 1e-4, (f, rot)
        expected_sin = math.sin(val)
        assert abs(after_body[str(f)]["eye"]["eye.L"]["dir"][2] - expected_sin) < 1e-3, (
            f, after_body[str(f)]["eye"]["eye.L"]["dir"]
        )
        if f == 25:
            assert after_body["25"]["eye"]["eye.L"]["dir"][2] - after_body["1"]["eye"]["eye.L"]["dir"][2] > 0.4
        for bone, data in after_body[str(f)]["body"].items():
            assert all(abs(v) < 1e-5 for v in data["location"]), (f, bone, data["location"])
            assert all(abs(v) < 1e-5 for v in data["rotation_euler"]), (f, bone, data["rotation_euler"])
            assert all(abs(got - exp) < 1e-5 for got, exp in zip(data["rotation_quaternion"], (1, 0, 0, 0))), (
                f, bone, data["rotation_quaternion"]
            )
            assert all(abs(v - 1.0) < 1e-5 for v in data["scale"]), (f, bone, data["scale"])
    assert abs(angle_rad(after_body["1"]["eye"]["eye.L"]["dir"], after_body["25"]["eye"]["eye.L"]["dir"]) - 0.5) < 1e-3
    acts_after_body = result_of(srun(session, "keyframe", "inspect"))["actions"]
    assert acts_after_body["Walk.Body"]["curve_count"] == 39
    assert acts_after_body["Walk.Body.FaceOnly"]["curve_count"] == 3
    assert acts_after_body["Walk.Body.FaceOnly"]["use_fake_user"] is True

    # Save/reopen after reset_body: split face action must survive and keep playing.
    body_blend = root / "eye_reset_body.blend"
    srun(session, "session", "save", str(body_blend))
    srun(session, "session", "close")
    srun(session, "session", "open", str(body_blend))
    reopened_pose = result_of(srun(session, "pose", "inspect"))
    assert reopened_pose["rig_action"]["name"] == "Walk.Body.FaceOnly"
    reopened_body = read_eye(session, frames)
    for f, val in expected_x.items():
        assert abs(reopened_body[str(f)]["eye"]["eye.L"]["rot"][0] - val) < 1e-4
        assert abs(reopened_body[str(f)]["eye"]["eye.L"]["dir"][2] - math.sin(val)) < 1e-3
        for bone, data in reopened_body[str(f)]["body"].items():
            assert all(abs(v) < 1e-5 for v in data["rotation_euler"]), (f, bone)
            assert all(abs(v) < 1e-5 for v in data["location"]), (f, bone)

    # Re-key eye-bone animation and verify reset_expression clears it without touching body curves.
    gm2 = result_of(srun(session, "keyframe", "gaze_mouth", json.dumps(gaze_payload)))
    assert gm2["ok"] is True and gm2["gaze_action"] == "Walk.Body"
    rekeyed = read_eye(session, frames)
    for f, val in expected_x.items():
        assert abs(rekeyed[str(f)]["eye"]["eye.L"]["rot"][0] - val) < 1e-4
    body_before_expr = read_body(session, frames)["frames"]
    body_spread = max(
        math.dist(body_before_expr["1"][bone]["head"], body_before_expr["13"][bone]["head"])
        for bone in body_before_expr["1"]
    )
    assert body_spread > 0.05, body_spread
    preserved_before = read_action_eye_curves(session, {"Walk.Body": frames})

    re = result_of(srun(session, "pose", "reset_expression"))
    assert re["ok"] is True
    assert re["face_bone_curves_present"] is True
    assert re["rig_action_before"] == "Walk.Body"
    assert re["rig_action_after"] == "Walk.Body.NoFace"
    assert re["face_bone_action"] == "Walk.Body.NoFace"
    after_expr = read_eye(session, frames)
    for f in frames:
        rot = after_expr[str(f)]["eye"]["eye.L"]["rot"]
        assert all(abs(v) < 1e-5 for v in rot), (f, rot)
    z_values = [after_expr[str(f)]["eye"]["eye.L"]["dir"][2] for f in frames]
    assert max(z_values) - min(z_values) < 1e-3, z_values
    max_angle = max(
        angle_rad(after_expr["1"]["eye"]["eye.L"]["dir"], after_expr[str(f)]["eye"]["eye.L"]["dir"])
        for f in frames
    )
    assert max_angle < 0.05, max_angle
    body_after_expr = read_body(session, frames)["frames"]
    assert max_body_delta(body_before_expr, body_after_expr) < 1e-4
    acts_after_expr = result_of(srun(session, "keyframe", "inspect"))["actions"]
    assert acts_after_expr["Walk.Body"]["curve_count"] == 39
    assert acts_after_expr["Walk.Body.NoFace"]["curve_count"] == 36
    assert acts_after_expr["Walk.Body.NoFace"]["use_fake_user"] is True
    assert acts_after_expr["Walk.Body.FaceOnly"]["curve_count"] == 3
    assert_action_curves_preserved(preserved_before, read_action_eye_curves(session, {"Walk.Body": frames}))
    pose_after_expr = result_of(srun(session, "pose", "inspect"))
    assert pose_after_expr["rig_action"]["name"] == "Walk.Body.NoFace"

    # Save/reopen after reset_expression: eyes stay rest and body animation remains.
    expr_blend = root / "eye_reset_expression.blend"
    srun(session, "session", "save", str(expr_blend))
    srun(session, "session", "close")
    srun(session, "session", "open", str(expr_blend))
    reopen_pose = result_of(srun(session, "pose", "inspect"))
    assert reopen_pose["rig_action"]["name"] == "Walk.Body.NoFace"
    reopen_expr = read_eye(session, frames)
    for f in frames:
        rot = reopen_expr[str(f)]["eye"]["eye.L"]["rot"]
        assert all(abs(v) < 1e-5 for v in rot), (f, rot)
    reopen_z = [reopen_expr[str(f)]["eye"]["eye.L"]["dir"][2] for f in frames]
    assert max(reopen_z) - min(reopen_z) < 1e-3, reopen_z
    reopen_max_angle = max(
        angle_rad(reopen_expr["1"]["eye"]["eye.L"]["dir"], reopen_expr[str(f)]["eye"]["eye.L"]["dir"])
        for f in frames
    )
    assert reopen_max_angle < 0.05, reopen_max_angle
    reopen_body = read_body(session, frames)["frames"]
    assert max_body_delta(body_before_expr, reopen_body) < 1e-4
    reopen_acts = result_of(srun(session, "keyframe", "inspect"))["actions"]
    assert reopen_acts["Walk.Body"]["curve_count"] == 39
    assert reopen_acts["Walk.Body.NoFace"]["curve_count"] == 36
    assert reopen_acts["Walk.Body.FaceOnly"]["curve_count"] == 3
    assert_action_curves_preserved(preserved_before, read_action_eye_curves(session, {"Walk.Body": frames}))
    srun(session, "session", "close")


def check_two_clip_eye_isolation(root):
    session = "eyebone_wave"
    srun(session, "session", "reset")
    srun(session, "run", str(FIXTURE))
    script_query(
        session,
        r"""
const rig = D.objects.get("SynthRig");
for (const bn of ["eye.L", "eye.R"]) {
  const pb = rig.pose.bones.get(bn);
  for (const c of pb.constraints) c.influence = 0;
}
C.view_layer.update();
return true;
""",
    )
    walk_frames = [1, 7, 13, 19, 25]
    wave_frames = [1, 5, 9, 13, 17]
    walk_expected = {f: linear_value([[1, 0.1], [25, 0.6]], f) for f in walk_frames}
    wave_expected = {f: linear_value([[1, -0.34], [17, 0.21]], f) for f in wave_frames}
    walk_payload = {
        "clip": "Walk",
        "gaze": {"bone": "eye.L", "keys": [[1, [0.1, 0, 0]], [25, [0.6, 0, 0]]]},
    }
    wave_payload = {
        "clip": "Wave",
        "gaze": {"bone": "eye.L", "keys": [[1, [-0.34, 0, 0]], [17, [0.21, 0, 0]]]},
    }
    gmw = result_of(srun(session, "keyframe", "gaze_mouth", json.dumps(walk_payload)))
    assert gmw["ok"] is True and gmw["gaze_action"] == "Walk.Body"
    gmv = result_of(srun(session, "keyframe", "gaze_mouth", json.dumps(wave_payload)))
    assert gmv["ok"] is True and gmv["gaze_action"] == "Wave.Body" and gmv["activated"] is False

    active_eye = read_eye(session, walk_frames)
    for f, val in walk_expected.items():
        assert abs(active_eye[str(f)]["eye"]["eye.L"]["rot"][0] - val) < 1e-4
    orig_before = read_action_eye_curves(session, {"Walk.Body": walk_frames, "Wave.Body": wave_frames})
    assert orig_before["Walk.Body"]["total_curves"] == 39
    assert orig_before["Wave.Body"]["total_curves"] == 12
    for f, val in zip(walk_frames, orig_before["Walk.Body"]["face_eye_x"]):
        assert abs(val - walk_expected[f]) < 1e-4
    for f, val in zip(wave_frames, orig_before["Wave.Body"]["face_eye_x"]):
        assert abs(val - wave_expected[f]) < 1e-4

    body_before_expr = read_body(session, walk_frames)["frames"]
    body_spread = max(
        math.dist(body_before_expr["1"][bone]["head"], body_before_expr["13"][bone]["head"])
        for bone in body_before_expr["1"]
    )
    assert body_spread > 0.05, body_spread

    re = result_of(srun(session, "pose", "reset_expression"))
    assert re["ok"] is True
    assert re["face_bone_curves_present"] is True
    assert re["rig_action_before"] == "Walk.Body"
    assert re["rig_action_after"] == "Walk.Body.NoFace"
    assert re["face_bone_action"] == "Walk.Body.NoFace"
    after_expr = read_eye(session, walk_frames)
    for f in walk_frames:
        rot = after_expr[str(f)]["eye"]["eye.L"]["rot"]
        assert all(abs(v) < 1e-5 for v in rot), (f, rot)
    z_values = [after_expr[str(f)]["eye"]["eye.L"]["dir"][2] for f in walk_frames]
    assert max(z_values) - min(z_values) < 1e-3, z_values
    max_angle = max(
        angle_rad(after_expr["1"]["eye"]["eye.L"]["dir"], after_expr[str(f)]["eye"]["eye.L"]["dir"])
        for f in walk_frames
    )
    assert max_angle < 0.05, max_angle
    body_after_expr = read_body(session, walk_frames)["frames"]
    assert max_body_delta(body_before_expr, body_after_expr) < 1e-4
    # Non-destructive: both clip Actions keep every curve and original eye samples.
    orig_after = read_action_eye_curves(session, {"Walk.Body": walk_frames, "Wave.Body": wave_frames})
    assert_action_curves_preserved(orig_before, orig_after)
    acts_after = result_of(srun(session, "keyframe", "inspect"))["actions"]
    assert acts_after["Walk.Body"]["curve_count"] == 39
    assert acts_after["Wave.Body"]["curve_count"] == 12
    assert acts_after["Walk.Body.NoFace"]["curve_count"] == 36
    assert acts_after["Walk.Body.NoFace"]["use_fake_user"] is True
    pose_after_expr = result_of(srun(session, "pose", "inspect"))
    assert pose_after_expr["rig_action"]["name"] == "Walk.Body.NoFace"

    # Save/reopen: active filtered copy persists, original clip actions survive intact.
    two_blend = root / "two_clip_eye.blend"
    srun(session, "session", "save", str(two_blend))
    srun(session, "session", "close")
    srun(session, "session", "open", str(two_blend))
    pose_reopen = result_of(srun(session, "pose", "inspect"))
    assert pose_reopen["rig_action"]["name"] == "Walk.Body.NoFace"
    reopen_walk = read_eye(session, walk_frames)
    for f in walk_frames:
        rot = reopen_walk[str(f)]["eye"]["eye.L"]["rot"]
        assert all(abs(v) < 1e-5 for v in rot), (f, rot)
    reopen_body = read_body(session, walk_frames)["frames"]
    assert max_body_delta(body_before_expr, reopen_body) < 1e-4
    reopen_orig = read_action_eye_curves(session, {"Walk.Body": walk_frames, "Wave.Body": wave_frames})
    assert_action_curves_preserved(orig_before, reopen_orig)
    reopen_acts = result_of(srun(session, "keyframe", "inspect"))["actions"]
    assert reopen_acts["Walk.Body"]["curve_count"] == 39
    assert reopen_acts["Wave.Body"]["curve_count"] == 12

    # Rebind Wave after reopen: its full eye animation must play (-0.34 -> 0.21).
    switch_clip(session, "Wave")
    wave_eye = read_eye(session, wave_frames)
    for f, val in wave_expected.items():
        assert abs(wave_eye[str(f)]["eye"]["eye.L"]["rot"][0] - val) < 1e-4, (
            f, wave_eye[str(f)]["eye"]["eye.L"]["rot"], val
        )
    assert abs(wave_eye["1"]["eye"]["eye.L"]["rot"][0] - (-0.34)) < 1e-4
    assert abs(wave_eye["17"]["eye"]["eye.L"]["rot"][0] - 0.21) < 1e-4
    wave_span = abs(angle_rad(wave_eye["1"]["eye"]["eye.L"]["dir"], wave_eye["17"]["eye"]["eye.L"]["dir"]) - 0.55)
    assert wave_span < 1e-3, wave_span

    # Rebinding the original Walk clip also restores its preserved eye animation.
    switch_clip(session, "Walk")
    walk_eye = read_eye(session, walk_frames)
    for f, val in walk_expected.items():
        assert abs(walk_eye[str(f)]["eye"]["eye.L"]["rot"][0] - val) < 1e-4
    srun(session, "session", "close")


def check_negative_inputs(root):
    session = "neg_main"
    srun(session, "session", "reset")
    srun(session, "run", str(FIXTURE))
    seq_before = srun(session, "history")["data"]["sequence"]
    pose_before = result_of(srun(session, "pose", "inspect"))

    cases = [
        ("keyframe", ("shape_keys", {"tracks": [{"shape_key": "Nope", "keys": [[1, 0.5]]}]}), "SHAPE_KEY_NOT_FOUND"),
        ("keyframe", ("shape_keys", {"tracks": [{"shape_key": "Smile", "keys": [[1, 1.5]]}]}), "INVALID_VALUE"),
        ("keyframe", ("shape_keys", {"tracks": [{"shape_key": "Smile", "keys": [[5, 0.2], [3, 0.4]]}]}), "INVALID_KEYFRAME"),
        ("keyframe", ("shape_keys", {"tracks": [{"shape_key": "Smile", "keys": [[1, 0.2], [30, 0.4]]}]}), "INVALID_KEYFRAME"),
        ("keyframe", ("shape_keys", {"tracks": [{"shape_key": "Basis", "keys": [[1, 0.2]]}]}), "INVALID_SHAPE_KEY"),
        ("keyframe", ("blend", {"weights": {"Nope": 0.5}}), "SHAPE_KEY_NOT_FOUND"),
        ("keyframe", ("blend", {"weights": {"Smile": -0.2}}), "INVALID_VALUE"),
        ("keyframe", ("gaze_mouth", {"gaze": {"keys": [[1, [0, -0.8, 1.55]], [26, [0, -0.8, 1.55]]]}}), "INVALID_KEYFRAME"),
        ("keyframe", ("gaze_mouth", {"mouth": {"shape_key": "Missing", "keys": [[1, 0.2]]}}), "SHAPE_KEY_NOT_FOUND"),
        ("pose", ("apply", {"pose": {"bones": {"ghost.L": {"location": [0, 0, 0]}}}}), "BONE_NOT_FOUND"),
        ("pose", ("apply", {"pose": {"bones": {"hips": {"location": ["bad", 0, 0]}}}}), "INVALID_POSE"),
        ("pose", ("apply", {"pose": {"bones": {"hips": {"rotation_euler": [0, 0]}}}}), "INVALID_POSE"),
        ("pose", ("apply", {"pose": {"bones": {"hips": {"rotation_mode": "NOPE"}}}}), "INVALID_POSE"),
        ("pose", ("apply", {"mode": "override"}), "INVALID_POSE"),
        ("pose", ("apply", {"pose": {"bones": {"hips": {"location": [0, 0, 0]}}}, "mode": "bogus"}), "INVALID_ARGUMENT"),
        ("pose", ("reset_body", {"bones": ["ghost.L"]}), "BONE_NOT_FOUND"),
        ("pose", ("reset_expression", {"shape_keys": ["Nope"]}), "SHAPE_KEY_NOT_FOUND"),
        ("pose", ("reset_expression", {"value": 2.0}), "INVALID_VALUE"),
    ]
    for kind, (act, payload), code in cases:
        srun(session, kind, act, json.dumps(payload), error=code)
    assert srun(session, "history")["data"]["sequence"] == seq_before
    pose_after = result_of(srun(session, "pose", "inspect"))
    for bone, data in pose_before["body_bones"].items():
        assert max(
            abs(a - b)
            for a, b in zip(pose_after["body_bones"][bone]["location"], data["location"])
        ) < 1e-6
        assert max(
            abs(a - b)
            for a, b in zip(pose_after["body_bones"][bone]["rotation_euler"], data["rotation_euler"])
        ) < 1e-6
    for key in ("Smile", "MouthOpen", "Blink"):
        assert abs(pose_after["shape_keys"]["SynthBody"][key]["value"] - pose_before["shape_keys"]["SynthBody"][key]["value"]) < 1e-6
    assert max(
        abs(a - b) for a, b in zip(pose_after["gaze"]["location"], pose_before["gaze"]["location"])
    ) < 1e-6
    assert pose_after["gaze"]["action_name"] == pose_before["gaze"]["action_name"]
    assert pose_after["rig_action"]["name"] == pose_before["rig_action"]["name"]
    assert pose_after["shape_key_actions"] == pose_before["shape_key_actions"]
    srun(session, "session", "close")


def workflow(root):
    self_check_detectors()
    check_pose_library(root)
    check_facial_blend_and_keyframes(root)
    check_reset_isolation(root)
    check_face_bone_gaze_isolation(root)
    check_two_clip_eye_isolation(root)
    check_negative_inputs(root)


if __name__ == "__main__":
    with TemporaryDirectory(prefix="bk-poses-face-") as home:
        os.environ.update(BK_HOME=home, BAKU_GPU="0", PYTHONDONTWRITEBYTECODE="1")
        try:
            workflow(Path(home))
        finally:
            for sess in ("pose_main", "pose_fresh", "face_main", "iso_main", "eyebone_main", "eyebone_wave", "neg_main"):
                try:
                    subprocess.run(
                        [os.getenv("BK", "bk"), "--json", "--session", sess, "session", "close"],
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
                    )
                except Exception:
                    pass
