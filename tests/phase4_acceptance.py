"""Phase 4 whole-phase acceptance workflow on pinned Baku 0.7.5 and Chromium.

Implements ROADMAP.md's Phase 4 acceptance as one connected end-to-end workflow:
  "Compare two walks at different speeds, replay baked cloth after reopening the scene
   and reimport the exported character clip. Check duration, frame rate, skeleton and
   sampled poses against the source. A missing track or stale simulation must block delivery."

Steps in one connected pipeline (sharing real GLB and .blend artifacts between stages):
  1. Build a single character scene with Walk and Wave clips, facial/gaze keyframes
     (4E), a constrained hand bone, and a pinned+sewn wind-driven cloth simulation (4G).
  2. Derive two walks at different speeds (fast: 1.0 s, slow: 2.0 s at 24 fps) via 4F
     retiming and export them as character GLBs. Compare with 4B:
       - offline clip reports in both elapsed and normalized modes (verify progress clocks
         and non-trivial rendered images/videos);
       - real Viewer dual-clip mode in headless Chromium (verify 1s elapsed 100%/50%,
         normalized 50% showing 0.5s vs 1.0s, playback and step).
     Also measure foot sliding with 4F `foot_slide` on both walks.
  3. Bake the cloth on the fast scene, record every frame's replay, save `.blend`, close
     the session and reopen in a fresh session; verify `verify` is valid and every frame's
     replayed vertices match.
  4. Export the character clip GLB from the reopened scene and reimport into a fresh scene,
     save/close/reopen it, and check duration, frame rate, skeleton and per-frame sampled
     poses (bones, skinned vertices, shape keys and gaze) against the source.
  5. Negative gates inside the same workflow (must block delivery and never overwrite or
     publish bad deliverables):
       - Stale simulation (move collider after baking) blocks `bk render` (CPU and GPU
         device) and `bk deliver` with STALE_SIMULATION_CACHE and preserves an existing
         good PNG hash and non-existent package path. Rebaking recovers delivery/render.
       - Missing track (removing a referenced clip action in the scene; and a separate
         tampered GLB missing a declared track) blocks `bk export`, `bk deliver` and
         `bk import` and never publishes a bad package or overwrites a good GLB.
"""

import json
import math
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
from tempfile import TemporaryDirectory

REPO = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPO / "tests"))

from character_glb import (  # noqa: E402
    FIXTURE,
    SOURCE_SAMPLE_JS,
    max_pose_errors,
    script_query,
    srun,
    write_glb_with_doc,
)
from glb_oracle import load_glb  # noqa: E402
from physics import FLOOR, SHEET, STALE, sim  # noqa: E402

ENV = dict(os.environ)


def run_cmd(args, error=None):
    proc = subprocess.run(args, capture_output=True, text=True, env=os.environ)
    if error is None:
        assert proc.returncode == 0, f"{args} failed ({proc.returncode}): {proc.stdout[-1500:]} {proc.stderr[-1500:]}"
        return json.loads(proc.stdout) if proc.stdout.strip() else {}
    assert proc.returncode != 0, f"{args} unexpectedly succeeded: {proc.stdout[-500:]}"
    data = json.loads(proc.stdout)
    assert data["error"]["code"] == error, (args, data["error"])
    return data


def bk_cli(session, *args, error=None):
    return run_cmd([os.environ.get("BK", "bk"), "--json", "--session", session, *args], error=error)


def build_rich_scene(session):
    srun(session, "session", "reset")
    srun(session, "run", str(FIXTURE))
    # Add expressive facial and gaze keyframes via 4E keyframe commands on Walk.
    srun(session, "keyframe", "gaze_mouth", json.dumps({
        "clip": "Walk",
        "gaze": {"keys": [[1, [-0.14, -0.8, 1.55]], [13, [0.14, -0.8, 1.55]], [25, [-0.14, -0.8, 1.55]]]},
        "mouth": {"shape_key": "MouthOpen", "keys": [[1, 0.05], [13, 0.6], [25, 0.05]]},
    }))
    # Add pinned + sewn + wind cloth simulation objects (plus floor collider).
    # Remove the camera/light included in SHEET so GLB export stays pure model/armature data.
    script_query(session, FLOOR + SHEET.replace("return true;", "for (const o of Array.from(C.scene.objects)) if (o.type === 'CAMERA' || o.type === 'LIGHT') D.objects.remove(o, { do_unlink: true }); return true;"))
    sim(session, "setup", colliders=[dict(object="Floor")],
        cloth=dict(object="Sheet", pin_vertices=[0, 29], quality=5, gravity_factor=1,
                   sewing=dict(enabled=True, force_max=50), collision=dict(use_collision=True)),
        wind=dict(strength=40, direction=[1, 0, 0], location=[-1, 0, 1]))


def keep_only_walk(session, target_frames, target_name="WalkFast"):
    """Retime Walk to target_frames via 4F curves retime and make it the single exported clip."""
    factor = (target_frames - 1) / 24.0
    # Use 4F retime on Walk (affects Walk's actions), then trim registry to the active walk so
    # the exported single clip is unambiguous for 4B comparison.
    srun(session, "clip", "curves", json.dumps({
        "clip": "Walk",
        "ops": [{"op": "retime", "target_frames": target_frames}],
    }))
    script_query(session, f'''
const clips = JSON.parse(C.scene["bk_clips"]);
const walk = clips.find(c => c.name === "Walk") || clips[0];
walk.name = {json.dumps(target_name)};
walk.frames = {target_frames};
C.scene["bk_clips"] = JSON.stringify([walk]);
C.scene["bk_active_clip"] = walk.name;
C.scene["bk_frames"] = {target_frames};
C.scene["bk_fps"] = 24;
C.scene.frame_start = 1;
C.scene.frame_end = {target_frames};
C.scene.render.fps = 24;
C.scene.render.fps_base = 1;
C.scene.frame_set(1);
C.view_layer.update();
return true;
''')


def assert_clean_baked_and_render_bypass_check():
    # Pure-Python checker used below; self-test it on deliberately bad inputs first.
    def assert_tracks_present(doc, clip_name, expected):
        anim = next((a for a in doc.get("animations", []) if a.get("name") == clip_name), None)
        assert anim is not None, f"Missing animation {clip_name}"
        keys = {(doc["nodes"][c["target"]["node"]]["name"], c["target"]["path"]) for c in anim["channels"]}
        for e in expected:
            assert (e["node"], e["path"]) in keys, f"Missing track {e['node']}.{e['path']}"

    return assert_tracks_present


def run():
    assert_tracks_present = assert_clean_baked_and_render_bypass_check()
    # Self-test oracle checkers on known-bad data before trusting them.
    try:
        assert_tracks_present({"animations": [], "nodes": []}, "Missing", [{"node": "x", "path": "rotation"}])
        raise SystemExit("Oracle self-test failed: empty animation accepted")
    except AssertionError:
        pass

    with TemporaryDirectory(prefix="bk-p4-acc-home-") as bk_home:
        out_root = Path(tempfile.mkdtemp(prefix="bk-p4-acc-out-"))
        deliver_root = Path(tempfile.mkdtemp(prefix="bk-p4-acc-pkg-"))
        os.environ.update(BK_HOME=bk_home, BAKU_GPU="0", PYTHONDONTWRITEBYTECODE="1")
        chrome = os.environ.get("CHROME")
        if not chrome:
            matches = sorted(Path.home().glob(".agent-browser/browsers/*/chrome"))
            if matches:
                chrome = str(matches[0])
            else:
                chrome = shutil.which("google-chrome") or shutil.which("chromium") or "chromium"
        os.environ["CHROME"] = chrome

        sessions = ["acc_fast", "acc_slow", "acc_reopen", "acc_imp", "acc_neg"]
        try:
            # ---- Stage 1: Build both speed variants in isolated named sessions. ----
            build_rich_scene("acc_fast")
            build_rich_scene("acc_slow")
            keep_only_walk("acc_fast", 25, "WalkFast")
            keep_only_walk("acc_slow", 49, "WalkSlow")

            fast_glb = out_root / "walk_fast_1s.glb"
            slow_glb = out_root / "walk_slow_2s.glb"
            srun("acc_fast", "export", fast_glb)
            srun("acc_slow", "export", slow_glb)

            # Foot sliding metric on both walks using 4F foot_slide.
            fs_fast = srun("acc_fast", "clip", "foot_slide", json.dumps({
                "clip": "WalkFast", "ground_z": 0.0, "height_threshold": 0.06, "vel_threshold": 0.25,
            }))["data"]
            fs_slow = srun("acc_slow", "clip", "foot_slide", json.dumps({
                "clip": "WalkSlow", "ground_z": 0.0, "height_threshold": 0.06, "vel_threshold": 0.25,
            }))["data"]
            for label, fs in (("fast", fs_fast), ("slow", fs_slow)):
                payload = fs.get("feet") and fs or fs.get("result", fs)
                assert "max_slide_m" in payload, payload
                assert payload["max_slide_m"] < 1.0, (label, "Implausible slide distance", payload["max_slide_m"])
            print("Foot slide (m): fast=", fs_fast.get("max_slide_m"), "slow=", fs_slow.get("max_slide_m"))

            # ---- Stage 2: Compare both walks with 4B offline reports (elapsed and normalized). ----
            report_elapsed = out_root / "report_elapsed"
            report_norm = out_root / "report_normalized"
            for mode, out_dir in (("elapsed", report_elapsed), ("normalized", report_norm)):
                run_cmd([
                    "node", str(REPO / "viewer/scripts/clip-report.mjs"),
                    str(fast_glb), str(slow_glb), str(out_dir),
                    "--part", "foot.L", "--pivot", "hips", "--mode", mode,
                ])
                assert (out_dir / "comparison.mp4").stat().st_size > 10_000
                doc_r = json.loads((out_dir / "report.json").read_text())
                assert doc_r["left"]["frames"] == 25 and doc_r["right"]["frames"] == 49
                assert abs(doc_r["left"]["duration"] - 1.0) < 1e-5
                assert abs(doc_r["right"]["duration"] - 2.0) < 1e-5
                s_at_1 = min(doc_r["samples"], key=lambda s: abs(s["time"] - 1.0))
                if mode == "elapsed":
                    assert abs(s_at_1["left"]["progress"] - 1.0) < 1e-6
                    assert abs(s_at_1["right"]["progress"] - 0.5) < 1e-3
                else:
                    assert abs(s_at_1["left"]["progress"] - 0.5) < 1e-3
                    assert abs(s_at_1["right"]["progress"] - 0.5) < 1e-3

            # ---- Stage 2b: Compare both walks in the real dual-clip Viewer. ----
            viewer_out = out_root / "viewer_shots"
            vdata = run_cmd([
                "node", str(REPO / "tests/viewer_pair_check.mjs"),
                str(REPO / "viewer/dist/index.html"), str(fast_glb), str(slow_glb),
                str(viewer_out), "1.0", "2.0",
            ])
            assert vdata["elapsedState"]["left"] == "1.000 s · 25 / 25 · 100%", vdata["elapsedState"]
            assert vdata["elapsedState"]["right"] == "1.000 s · 25 / 49 · 50%", vdata["elapsedState"]
            assert vdata["normalizedAtSameSlider"]["left"].endswith("· 50%") and "0.500 s" in vdata["normalizedAtSameSlider"]["left"]
            assert vdata["normalizedAtSameSlider"]["right"] == "1.000 s · 25 / 49 · 50%", vdata["normalizedAtSameSlider"]
            assert (viewer_out / "elapsed_1s.png").is_file() and (viewer_out / "normalized_mid.png").is_file()

            # ---- Stage 3: Bake cloth on acc_fast, reopen scene, replay frame by frame. ----
            sim("acc_fast", "bake")
            verify_fast = sim("acc_fast", "verify")
            assert verify_fast["valid"] is True, verify_fast
            replay_before = sim("acc_fast", "replay", objects=["Sheet"])
            assert len(replay_before["frames"]) >= 24

            fast_blend = out_root / "fast_scene.blend"
            srun("acc_fast", "session", "save", fast_blend)
            srun("acc_fast", "session", "close")

            # Reopen in a fresh session for cloth replay and subsequent export.
            srun("acc_reopen", "session", "open", fast_blend)
            verify_reopen = sim("acc_reopen", "verify")
            assert verify_reopen["valid"] is True, verify_reopen
            replay_after = sim("acc_reopen", "replay", objects=["Sheet"])
            assert [f["frame"] for f in replay_after["frames"]] == [f["frame"] for f in replay_before["frames"]]
            max_cloth_err = 0.0
            for a, b in zip(replay_before["frames"], replay_after["frames"]):
                va = a["objects"]["Sheet"]["vertices"]
                vb = b["objects"]["Sheet"]["vertices"]
                assert len(va) == len(vb)
                for pa, pb in zip(va, vb):
                    max_cloth_err = max(max_cloth_err, math.dist(pa, pb))
            assert max_cloth_err < 1e-5, f"Baked cloth replay after reopen differs by {max_cloth_err} m"
            print(f"Baked cloth replay after reopen: {len(replay_after['frames'])} frames, max vertex error = {max_cloth_err:.2e} m")

            # ---- Stage 4: Export the character clip from the reopened scene, reimport and verify all properties. ----
            clip_glb = out_root / "character_clip.glb"
            srun("acc_reopen", "export", clip_glb)
            doc_export, _ = load_glb(clip_glb)
            ex = doc_export["scenes"][0]["extras"]
            assert ex["bk_clip_kind"] == "character"
            assert ex["bk_fps"] == 24 and ex["bk_frames"] == 25
            expected_tracks = ex["bk_clips"][0]["expected_tracks"]
            assert_tracks_present(doc_export, ex["bk_clips"][0]["name"], expected_tracks)

            # Sample source on acc_reopen BEFORE importing (keep frame=1 afterwards).
            src_samples = script_query("acc_reopen", SOURCE_SAMPLE_JS)
            src_fps = src_samples["fps"]
            src_clip_key = list(src_samples["clips"].keys())[0]
            src_frames_list = src_samples["clips"][src_clip_key]
            src_duration = (len(src_frames_list) - 1) / src_fps
            assert abs(src_duration - 1.0) < 1e-6

            srun("acc_imp", "session", "reset")
            srun("acc_imp", "import", clip_glb)
            imp_blend = out_root / "reimported_clip.blend"
            srun("acc_imp", "session", "save", imp_blend)
            srun("acc_imp", "session", "close")
            srun("acc_imp", "session", "open", imp_blend)

            imp_samples = script_query("acc_imp", SOURCE_SAMPLE_JS)
            assert imp_samples["fps"] == src_fps, (imp_samples["fps"], src_fps)
            imp_clip_key = list(imp_samples["clips"].keys())[0]
            imp_frames_list = imp_samples["clips"][imp_clip_key]
            imp_duration = (len(imp_frames_list) - 1) / imp_samples["fps"]
            assert abs(imp_duration - src_duration) < 1e-6, (imp_duration, src_duration)

            # Skeleton check: bone count, names, parents, lengths, rest heads.
            src_meta_bones = src_samples["bonesMeta"]
            imp_meta_bones = imp_samples["bonesMeta"]
            assert set(src_meta_bones.keys()) == set(imp_meta_bones.keys()), "Skeleton bone set differs"
            max_head_err, max_len_err = 0.0, 0.0
            for bn, sb in src_meta_bones.items():
                ib = imp_meta_bones[bn]
                assert sb["parent"] == ib["parent"], (bn, sb["parent"], ib["parent"])
                max_head_err = max(max_head_err, math.dist(sb["head"], ib["head"]))
                max_len_err = max(max_len_err, abs(sb["length"] - ib["length"]))
            assert max_head_err < 1e-4 and max_len_err < 1e-4, (max_head_err, max_len_err)

            pose_errs = max_pose_errors(src_frames_list, imp_frames_list)
            assert pose_errs["bone"] < 1e-4, pose_errs
            assert pose_errs["vertex"] < 1e-4, pose_errs
            assert pose_errs["shape_key"] < 1e-4, pose_errs
            assert pose_errs["gaze"] < 1e-4, pose_errs
            print(f"Reimported character clip: duration={imp_duration:.6f}s (src {src_duration:.6f}s), fps={imp_samples['fps']}, "
                  f"bones={len(imp_meta_bones)}, head err={max_head_err:.2e}, pose errors={pose_errs}")

            # ---- Stage 5a: Stale simulation MUST block delivery and render (and never overwrite good artifacts). ----
            sentinel_png = out_root / "good_existing_render.png"
            sentinel_png.write_bytes(b"GOOD-PREVIOUS-RENDER-SENTINEL")
            sentinel_sha_before = __import__("hashlib").sha256(sentinel_png.read_bytes()).hexdigest()

            # Move the collider after baking so cached simulation is stale.
            script_query("acc_reopen", 'D.objects.get("Floor").location[2] += 0.4; C.view_layer.update(); return true;')
            stale_verify = sim("acc_reopen", "verify")
            assert stale_verify["valid"] is False
            assert any(i["code"] == STALE for i in stale_verify["issues"]), stale_verify


            pkg_stale = deliver_root / "stale_delivery_pkg"
            err_deliver = bk_cli("acc_reopen", "deliver", str(pkg_stale), "--profile", "web", error=STALE)
            assert err_deliver["data"]["published"] is False
            assert not pkg_stale.exists(), "Stale simulation produced a published delivery package!"

            # CPU render blocked and does not overwrite sentinel file.
            bk_cli("acc_reopen", "render", "--path", str(sentinel_png), "--device", "CPU", "--engine", "CYCLES",
                   "--width", "64", "--height", "64", "--samples", "1", "--frame", "5", error=STALE)
            assert __import__("hashlib").sha256(sentinel_png.read_bytes()).hexdigest() == sentinel_sha_before, "Stale render overwrote existing good PNG!"

            # GPU render gate blocked too (policy gate on CPU machine, not claiming GPU hardware render).
            bk_cli("acc_reopen", "render", "--path", str(out_root / "stale_gpu.png"), "--device", "GPU", "--engine", "CYCLES",
                   "--width", "64", "--height", "64", "--samples", "1", error=STALE)
            assert not (out_root / "stale_gpu.png").exists()

            # Rebake restores validity and render capability (add a render camera on this copy).
            script_query("acc_reopen", 'bpy.ops.object.camera_add({location:[2.5,-3.0,2.0],rotation:[1.1,0,0.6]}); C.scene.camera = C.object; return true;')
            sim("acc_reopen", "bake")
            assert sim("acc_reopen", "verify")["valid"] is True
            good_png = out_root / "fresh_after_rebake.png"
            bk_cli("acc_reopen", "render", "--path", str(good_png), "--device", "CPU", "--engine", "CYCLES",
                   "--width", "64", "--height", "64", "--samples", "1", "--frame", "5")
            assert good_png.is_file() and good_png.read_bytes().startswith(b"\x89PNG")
            print("Stale simulation blocked bk render (CPU & GPU gate) and bk deliver without publishing/overwriting; rebake recovered render.")

            # ---- Stage 5b: Missing track MUST block export, import and delivery. ----
            # First make a good GLB exist at a destination, then break a clip action and verify bytes unchanged.
            good_dest = out_root / "preserved_good.glb"
            shutil.copyfile(clip_glb, good_dest)
            good_bytes_before = good_dest.read_bytes()

            # Remove the face action referenced by bk_clips from the scene (missing weights track source).
            script_query("acc_reopen", r'''
const clips = JSON.parse(C.scene["bk_clips"]);
const faceAct = D.actions.get(clips[0].face_action);
if (faceAct) {
  // Remove action binding so native exporter would drop the weights channel silently without our gate.
  for (const ob of C.scene.objects) {
    if (ob.data && ob.data.shape_keys && ob.data.shape_keys.animation_data) {
      ob.data.shape_keys.animation_data.action = null;
      for (const tr of ob.data.shape_keys.animation_data.nla_tracks) {
        for (const st of Array.from(tr.strips)) {
          try { tr.strips.remove(st); } catch (e) {}
        }
      }
      for (const tr of Array.from(ob.data.shape_keys.animation_data.nla_tracks)) {
        try { ob.data.shape_keys.animation_data.nla_tracks.remove(tr); } catch (e) {}
      }
    }
  }
  for (const a of Array.from(D.actions)) {
    if (a.name === clips[0].face_action) D.actions.remove(a);
  }
}
return true;
''')
            bk_cli("acc_reopen", "export", good_dest, error=None) if False else None
            export_failed = False
            p = subprocess.run([os.environ.get("BK", "bk"), "--json", "--session", "acc_reopen", "export", str(good_dest)],
                               capture_output=True, text=True, env=os.environ)
            export_failed = p.returncode != 0
            assert export_failed, f"Export with missing face action unexpectedly succeeded: {p.stdout[:500]}"
            assert good_dest.read_bytes() == good_bytes_before, "Failed export overwrote an existing good GLB!"

            script_query("acc_reopen", 'for (const o of Array.from(C.scene.objects)) if (o.type === "CAMERA" || o.type === "LIGHT") D.objects.remove(o, { do_unlink: true }); return true;')
            # Deliver must also block when the scene's clip tracks are incomplete and not publish the directory.
            pkg_missing = deliver_root / "missing_track_delivery_pkg"
            p_del = subprocess.run([os.environ.get("BK", "bk"), "--json", "--session", "acc_reopen", "deliver", str(pkg_missing), "--profile", "web"],
                                   capture_output=True, text=True, env=os.environ)
            assert p_del.returncode != 0, f"Deliver with missing track unexpectedly succeeded: {p_del.stdout[:500]}"
            assert not pkg_missing.exists(), "Deliver with missing track published a bad package!"

            # Tampered GLB (missing one expected track in GLB itself) must be rejected by `bk import`.
            tampered_doc, bin_bytes = load_glb(clip_glb)
            tampered = json.loads(json.dumps(tampered_doc))
            anim = tampered["animations"][0]
            # Drop a rotation channel of a bone listed in expected_tracks.
            rot_idx = next(i for i, ch in enumerate(anim["channels"])
                           if ch["target"]["path"] == "rotation"
                           and tampered["nodes"][ch["target"]["node"]].get("name") == "shin.L")
            anim["channels"].pop(rot_idx)
            tampered_path = out_root / "tampered_missing_track.glb"
            write_glb_with_doc(tampered_path, tampered, bin_bytes)

            srun("acc_neg", "session", "reset")
            seq_before = srun("acc_neg", "history")["data"]["sequence"]
            bk_cli("acc_neg", "import", tampered_path, error="INVALID_CHARACTER_CLIP")
            assert srun("acc_neg", "history")["data"]["sequence"] == seq_before
            assert script_query("acc_neg", "return C.scene.objects.length;") == 0

            print("Missing track blocked export (preserving existing GLB), deliver (no package published) and import (INVALID_CHARACTER_CLIP).")
            print("PHASE 4 WHOLE-PHASE ACCEPTANCE WORKFLOW PASSED")
        finally:
            for sess in sessions:
                try:
                    srun(sess, "session", "close")
                except Exception:
                    pass
            shutil.rmtree(out_root, ignore_errors=True)
            shutil.rmtree(deliver_root, ignore_errors=True)


if __name__ == "__main__":
    run()
