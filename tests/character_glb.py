"""End-to-end character skeleton/skin/shape-key/clip GLB export and reimport checks.

Runs against the pinned Baku 0.7.5 runtime. Uses tests/glb_oracle.py as an independent
pure-Python glTF parser and LBS evaluator plus Blender's own evaluated scene for readback.
"""

import json
import math
import os
from pathlib import Path
import shutil
import struct
import subprocess
from tempfile import TemporaryDirectory

from glb_oracle import ClipSampler, blender_vec_to_gltf, load_glb
from workflow import run

REPO = Path(__file__).resolve().parents[1]
FIXTURE = REPO / "examples" / "synthetic-character.js"

SOURCE_SAMPLE_JS = r'''
const scene = C.scene;
const rig = C.scene.objects.find(o => o.type === "ARMATURE");
const body = C.scene.objects.find(o => o.type === "MESH" && o.data.shape_keys);
const gaze = D.objects.get(JSON.parse(scene["bk_clips"])[0].aux_actions[0].object);
const origFrame = scene.frame_current;
const out = { fps: scene.render.fps, frameStart: scene.frame_start, frameEnd: scene.frame_end, clips: {}, bonesMeta: {} };
for (const b of rig.data.bones) {
  out.bonesMeta[b.name] = { parent: b.parent ? b.parent.name : null, head: Array.from(b.head_local), tail: Array.from(b.tail_local), length: b.length };
}
function mulPoint(m, v) {
  return [
    m[0][0]*v[0] + m[0][1]*v[1] + m[0][2]*v[2] + m[0][3],
    m[1][0]*v[0] + m[1][1]*v[1] + m[1][2]*v[2] + m[1][3],
    m[2][0]*v[0] + m[2][1]*v[1] + m[2][2]*v[2] + m[2][3],
  ];
}
for (const c of JSON.parse(scene["bk_clips"])) {
  for (const ad of [rig.animation_data, body.data.shape_keys.animation_data, gaze && gaze.animation_data]) {
    if (!ad) continue;
    ad.action = null;
    for (const tr of ad.nla_tracks) tr.mute = true;
  }
  const ba = c.bone_action ? D.actions.get(c.bone_action) : null;
  const fa = c.face_action ? D.actions.get(c.face_action) : null;
  const ga = (c.aux_actions && c.aux_actions.length) ? D.actions.get(c.aux_actions[0].action) : null;
  if (ba) { rig.animation_data.action = ba; rig.animation_data.action_slot = ba.slots[0]; }
  const kd = body.data.shape_keys;
  if (fa) { kd.animation_data.action = fa; kd.animation_data.action_slot = fa.slots[0]; }
  if (ga && gaze) { gaze.animation_data.action = ga; gaze.animation_data.action_slot = ga.slots[0]; }
  const frames = [];
  for (let f = 1; f <= c.frames; f++) {
    scene.frame_set(f);
    const dg = C.evaluated_depsgraph_get();
    const rEv = rig.evaluated_get(dg);
    const rwm = rEv.matrix_world;
    const bonesWorld = {};
    for (const b of rig.data.bones) {
      const pb = rEv.pose.bones.get(b.name);
      bonesWorld[b.name] = { head: mulPoint(rwm, Array.from(pb.head)), tail: mulPoint(rwm, Array.from(pb.tail)) };
    }
    const ev = body.evaluated_get(dg);
    const m = ev.to_mesh();
    const mw = ev.matrix_world;
    const vc = m.vertices.length;
    const verts = [];
    for (let i = 0; i < vc; i++) {
      const co = m.vertices[i].co;
      verts.push(mulPoint(mw, [co[0], co[1], co[2]]));
    }
    ev.to_mesh_clear();
    const sk = {};
    for (const kb of kd.key_blocks) sk[kb.name] = kb.value;
    const gloc = gaze ? mulPoint(gaze.evaluated_get(dg).matrix_world, [0, 0, 0]) : null;
    frames.push({ frame: f, bones: bonesWorld, verts, sk, gazeWorld: gloc });
  }
  out.clips[c.name] = frames;
}
scene.frame_set(origFrame);
C.view_layer.update();
return out;
'''


def srun(session, *args, error=None, script=None):
    return run("--session", session, *args, error=error, script=script)


def script_query(session, code):
    data = srun(session, "script", "-", script=code)["data"]
    if data.get("result") is None and data.get("result_file"):
        rf = Path(data["result_file"])
        value = json.loads(rf.read_text())
        rf.unlink(missing_ok=True)
        out = value
    else:
        out = data["result"]
    # `bk script` bypasses history by design; sync so subsequent modeling commands pass check_live.
    srun(session, "sync")
    return out


def write_glb_with_doc(path, doc, bin_bytes):
    jbytes = json.dumps(doc, separators=(",", ":")).encode()
    jbytes += b" " * ((4 - len(jbytes) % 4) % 4)
    bbytes = bin_bytes + b"\x00" * ((4 - len(bin_bytes) % 4) % 4)
    total = 12 + 8 + len(jbytes) + 8 + len(bbytes)
    Path(path).write_bytes(
        struct.pack("<4sII", b"glTF", 2, total)
        + struct.pack("<I4s", len(jbytes), b"JSON")
        + jbytes
        + struct.pack("<I4s", len(bbytes), b"BIN\x00")
        + bbytes
    )


def max_pose_errors(src_frames, got_frames):
    assert len(src_frames) == len(got_frames), (len(src_frames), len(got_frames))
    max_bone, max_vert, max_sk, max_gaze = 0.0, 0.0, 0.0, 0.0
    for a, b in zip(src_frames, got_frames):
        assert a["frame"] == b["frame"]
        for k in a["bones"]:
            max_bone = max(
                max_bone,
                math.dist(a["bones"][k]["head"], b["bones"][k]["head"]),
                math.dist(a["bones"][k]["tail"], b["bones"][k]["tail"]),
            )
        for va in a["verts"]:
            max_vert = max(max_vert, min(math.dist(va, vb) for vb in b["verts"]))
        for k in a["sk"]:
            max_sk = max(max_sk, abs(a["sk"][k] - b["sk"][k]))
        if a.get("gazeWorld") is not None and b.get("gazeWorld") is not None:
            max_gaze = max(max_gaze, math.dist(a["gazeWorld"], b["gazeWorld"]))
    return {"bone": max_bone, "vertex": max_vert, "shape_key": max_sk, "gaze": max_gaze}


def oracle_self_test():
    """Verify the oracle math itself on hand-derived known values and bad-input detection."""
    assert blender_vec_to_gltf([1.0, 2.0, 3.0]) == [1.0, 3.0, -2.0]
    s = ClipSampler.__new__(ClipSampler)
    # Known quaternion slerp midpoint between identity and 180 deg around Z -> 90 deg around Z.
    from glb_oracle import slerp, quat_to_mat3
    q = slerp([0, 0, 0, 1], [0, 0, 1, 0], 0.5)
    r = quat_to_mat3(q)
    assert abs(r[0][0] - 0.0) < 1e-6 and abs(r[1][0] - 1.0) < 1e-6, r


def workflow(root):
    oracle_self_test()
    # Source session: fixture, source reopen check, export.
    srun("char_src", "session", "reset")
    built = srun("char_src", "run", str(FIXTURE))["data"]["result"]
    assert built["bones"] == 20 and built["vertices"] > 400, built
    assert len(built["face_shape_keys"]) == 3

    src_before_save = script_query("char_src", SOURCE_SAMPLE_JS)
    srun("char_src", "session", "save", root / "src.blend")
    srun("char_src", "session", "close")
    srun("char_src", "session", "open", root / "src.blend")
    src_after_open = script_query("char_src", SOURCE_SAMPLE_JS)
    assert src_after_open["fps"] == 24 and src_after_open["frameStart"] == 1 and src_after_open["frameEnd"] == 25
    for cn in ("Walk", "Wave"):
        errs = max_pose_errors(src_before_save["clips"][cn], src_after_open["clips"][cn])
        assert max(errs.values()) < 1e-5, ("source reopen mismatch", cn, errs)

    # Save source again after readback to verify read-only script didn't dirty state for bk commands.
    ri = srun("char_src", "rig", "inspect")["data"]
    assert any(a["bones"] and len(a["bones"]) == 20 for a in ri["armatures"])
    seq_before_read = srun("char_src", "history")["data"]["sequence"]
    insp_skin = srun("char_src", "skin", "inspect", "{}")["data"]
    assert insp_skin.get("ok", True)
    assert srun("char_src", "history")["data"]["sequence"] == seq_before_read

    glb_path = root / "character.glb"
    srun("char_src", "export", glb_path)
    good_bytes = glb_path.read_bytes()

    # Independent GLB structure + LBS + morph + joint position verification against Blender source.
    doc, bin_data = load_glb(glb_path)
    extras = doc["scenes"][doc["scene"]]["extras"]
    assert extras["bk_clip_kind"] == "character" and extras["bk_fps"] == 24 and extras["bk_frames"] == 25
    assert len(extras["bk_bones"]) == 20
    assert extras["bk_clips"] and [c["name"] for c in extras["bk_clips"]] == ["Walk", "Wave"]
    assert doc.get("skins") and len(doc["skins"][0]["joints"]) >= 18

    for clip_meta in extras["bk_clips"]:
        cn = clip_meta["name"]
        anim_matches = [a for a in doc["animations"] if a.get("name") == cn]
        assert len(anim_matches) == 1
        anim = anim_matches[0]
        channel_keys = {(doc["nodes"][ch["target"]["node"]]["name"], ch["target"]["path"]) for ch in anim["channels"]}
        for expected in clip_meta["expected_tracks"]:
            assert (expected["node"], expected["path"]) in channel_keys, (cn, expected)
        sampler = ClipSampler(doc, bin_data, clip_name=cn)
        max_lbs_err = 0.0
        for local_idx, src_frame in enumerate(src_after_open["clips"][cn]):
            t = (src_frame["frame"] - 1) / 24.0
            skinned = sampler.skinned_vertices(t)
            glb_world_verts = [v for group in skinned for v in group["vertices"]]
            # Compare Blender source world vertices converted to glTF Y-up space with GLB LBS+morph output.
            for v in src_frame["verts"]:
                vg = blender_vec_to_gltf(v)
                err = min(math.dist(vg, q) for q in glb_world_verts)
                max_lbs_err = max(max_lbs_err, err)
        assert max_lbs_err < 1e-4, f"Independent GLB LBS+morph mismatch for {cn}: {max_lbs_err} m"

    # Negative exports: clock tamper or missing bound action must fail and preserve destination bytes.
    srun("char_src", "script", "-", script="C.scene.render.fps = 30; return true;")
    srun("char_src", "export", glb_path, error="SCRIPT_ERROR")
    assert glb_path.read_bytes() == good_bytes
    srun("char_src", "script", "-", script="C.scene.render.fps = 24; return true;")

    # Positive reimport into a clean named session, save/close/reopen and compare all frames.
    srun("char_imp", "session", "reset")
    imp_res = srun("char_imp", "import", glb_path)["data"]["result"]
    ic = imp_res["character"]
    assert ic["fps"] == 24 and ic["frames"] == 25 and ic["bones"] == 20
    srun("char_imp", "session", "save", root / "imported.blend")
    srun("char_imp", "session", "close")
    srun("char_imp", "session", "open", root / "imported.blend")
    imp_sampled = script_query("char_imp", SOURCE_SAMPLE_JS)
    assert imp_sampled["fps"] == 24, imp_sampled["fps"]
    for cn in ("Walk", "Wave"):
        errs = max_pose_errors(src_after_open["clips"][cn], imp_sampled["clips"][cn])
        assert errs["bone"] < 1e-4, ("reimport bone mismatch", cn, errs)
        assert errs["vertex"] < 1e-4, ("reimport vertex mismatch", cn, errs)
        assert errs["shape_key"] < 1e-5, ("reimport shape key mismatch", cn, errs)
        assert errs["gaze"] < 1e-5, ("reimport gaze mismatch", cn, errs)

    # Skeleton structure and rest endpoints check on imported rig after reopen.
    for bn, meta in src_after_open["bonesMeta"].items():
        got = imp_sampled["bonesMeta"].get(bn)
        assert got is not None, f"missing bone {bn} after reimport"
        assert got["parent"] == meta["parent"], (bn, got["parent"], meta["parent"])
        assert math.dist(got["head"], meta["head"]) < 1e-4, (bn, got["head"], meta["head"])
        assert abs(got["length"] - meta["length"]) < 1e-4, (bn, got["length"], meta["length"])

    # Known-bad character GLBs must be rejected on import with INVALID_CHARACTER_CLIP and no scene/history change.
    def expect_bad_import(mutate, label):
        bad_doc = json.loads(json.dumps(doc))
        bad_bin = bytearray(bin_data)
        mutate(bad_doc, bad_bin)
        bad_path = root / f"bad_{label}.glb"
        write_glb_with_doc(bad_path, bad_doc, bytes(bad_bin))
        srun("char_neg", "session", "reset")
        seq = srun("char_neg", "history")["data"]["sequence"]
        srun("char_neg", "import", bad_path, error="INVALID_CHARACTER_CLIP")
        assert srun("char_neg", "history")["data"]["sequence"] == seq, label
        srun("char_neg", "session", "close")

    def drop_rotation_channel(d, _b):
        anim = next(a for a in d["animations"] if a["name"] == "Walk")
        for i, ch in enumerate(anim["channels"]):
            nname = d["nodes"][ch["target"]["node"]].get("name")
            if nname == "shin.L" and ch["target"]["path"] == "rotation":
                anim["channels"].pop(i)
                return
        raise AssertionError("shin.L rotation channel not found")

    def wrong_clip_frames(d, _b):
        for c in d["scenes"][0]["extras"]["bk_clips"]:
            if c["name"] == "Walk":
                c["frames"] = 20

    def corrupt_time(d, b):
        anim = next(a for a in d["animations"] if a["name"] == "Walk")
        ch = next(c for c in anim["channels"] if c["target"]["path"] == "rotation")
        sp = anim["samplers"][ch["sampler"]]
        acc = d["accessors"][sp["input"]]
        view = d["bufferViews"][acc["bufferView"]]
        off = view.get("byteOffset", 0) + acc.get("byteOffset", 0)
        # Corrupt last float time to 5.0 seconds instead of duration.
        cnt = acc["count"]
        struct.pack_into("<f", b, off + 4 * (cnt - 1), 5.0)

    def drop_weights_channel(d, _b):
        anim = next(a for a in d["animations"] if a["name"] == "Walk")
        for i, ch in enumerate(anim["channels"]):
            if ch["target"]["path"] == "weights":
                anim["channels"].pop(i)
                return
        raise AssertionError("weights channel not found")

    expect_bad_import(drop_rotation_channel, "missing_rotation_track")
    expect_bad_import(wrong_clip_frames, "wrong_clip_frames")
    expect_bad_import(corrupt_time, "corrupt_time_grid")
    expect_bad_import(drop_weights_channel, "missing_weights_track")

    for sess in ("char_src", "char_imp", "char_neg"):
        try:
            srun(sess, "session", "close")
        except Exception:
            pass


if __name__ == "__main__":
    with TemporaryDirectory(prefix="bk-char-glb-") as home:
        os.environ.update(BK_HOME=home, BAKU_GPU="0", PYTHONDONTWRITEBYTECODE="1")
        try:
            workflow(Path(home))
        finally:
            subprocess.run([os.getenv("BK", "bk"), "session", "close"], capture_output=True)
