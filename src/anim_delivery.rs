//! Phase 4H animation delivery: bake constraints and simulations on a copy, render a
//! frame sequence, export verified character/mechanical clips and publish a package
//! whose manifest separates editable controls, baked motion and render-only effects.
//! The source scene and any source `.blend` on disk are never modified.

use crate::asset_copy::common::{encode_glb, parse_glb};
use crate::runtime::adapter::BaAdapter;
use crate::runtime::commands::{script_result, sync_mutation, with_session};
use crate::runtime::protocol::{BkError, CommandResult};
use crate::runtime::{io_error, resolve_output_path, Config};
use crate::scene::{save_copy, sim_gate_error, with_copy, SIM_SCRIPT};
use clap::Args;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;

const GLB_SCRIPT: &str = include_str!("../scripts/glb.js");

#[derive(Args, Debug)]
pub struct AnimDeliverArgs {
    /// New output animation delivery directory (must not already exist)
    pub out: PathBuf,
    /// Comma-separated clip names to export (default: all clips in scene bk_clips, or active mechanical clip)
    #[arg(long, value_name = "NAMES")]
    pub clips: Option<String>,
    /// Number of preview sequence frames to render on CPU Cycles (2..=16, default 4)
    #[arg(long, default_value_t = 4)]
    pub sequence_frames: u32,
    /// Rendered frame width in pixels (default 192)
    #[arg(long, default_value_t = 192)]
    pub width: u32,
    /// Rendered frame height in pixels (default 144)
    #[arg(long, default_value_t = 144)]
    pub height: u32,
    /// Cycles CPU samples per pixel (default 2)
    #[arg(long, default_value_t = 2)]
    pub samples: u32,
}

fn gate_or_state(message: impl Into<String>) -> BkError {
    BkError::state("ANIM_DELIVERY_FAILED", message)
}

fn has_preview_contrast(rgb: &image::RgbImage) -> bool {
    let mut histograms = [[0u32; 256]; 3];
    for pixel in rgb.pixels() {
        for (histogram, value) in histograms.iter_mut().zip(pixel.0) {
            histogram[value as usize] += 1;
        }
    }
    // Ignore isolated hot pixels and the 0/1 dither Cycles produces even in total darkness.
    let pixels = rgb.width() * rgb.height();
    let trim = pixels / 1000;
    histograms.iter().any(|histogram| {
        let value_at = |rank| {
            let mut count = 0;
            histogram
                .iter()
                .position(|&n| {
                    count += n;
                    count > rank
                })
                .unwrap()
        };
        value_at(pixels - 1 - trim) - value_at(trim) >= 12
    })
}

pub fn run(config: &Config, args: AnimDeliverArgs) -> CommandResult {
    with_session(config, "anim-deliver", |adapter, session, meta| {
        if config.force_no_start {
            return Err(BkError::state(
                "NO_START",
                "Animation delivery requires starting a disposable session",
            ));
        }
        if !(2..=16).contains(&args.sequence_frames)
            || !(32..=1024).contains(&args.width)
            || !(32..=1024).contains(&args.height)
            || !(1..=64).contains(&args.samples)
        {
            return Err(BkError::usage(
                "INVALID_ARGUMENT",
                "sequence_frames must be in 2..=16, width/height in 32..=1024, samples in 1..=64",
            ));
        }
        if args.out.exists() || fs::symlink_metadata(&args.out).is_ok() {
            return Err(BkError::usage(
                "OUTPUT_EXISTS",
                format!("Output directory already exists: {}", args.out.display()),
            ));
        }
        let dest = resolve_output_path(config, &args.out)?;
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| io_error(e.to_string()))?;
        }

        // Capture a disposable copy of the source scene under the writer lock.
        let work = tempfile::tempdir().map_err(|e| io_error(e.to_string()))?;
        let source_copy = work.path().join("source_copy.blend");
        let source_info = {
            let _lock = crate::runtime::acquire_writer_lock(config, session, None)?;
            let info =
                crate::runtime::commands::sync_read(adapter, session, "session.info", json!({}))?;
            save_copy(adapter, session, &source_copy)?;
            info
        };

        let copy_bytes = fs::read(&source_copy).map_err(|e| io_error(e.to_string()))?;
        let source_sha = crate::delivery::sha256::hash_bytes(&copy_bytes);

        // Stage inside dest's parent so final rename is atomic and never clobbers an existing path.
        let parent = dest.parent().unwrap().to_path_buf();
        let staging = tempfile::Builder::new()
            .prefix(".bk-anim-stage-")
            .tempdir_in(&parent)
            .map_err(|e| io_error(e.to_string()))?;
        let stage_root = staging.path().to_path_buf();
        fs::create_dir_all(stage_root.join("sequence")).map_err(|e| io_error(e.to_string()))?;
        fs::create_dir_all(stage_root.join("web")).map_err(|e| io_error(e.to_string()))?;
        fs::create_dir_all(stage_root.join("baked")).map_err(|e| io_error(e.to_string()))?;

        let bake_out = stage_root.join("baked").join("source.blend");
        let glb_out = stage_root.join("web").join("clips.glb");
        let script = |copy: &BaAdapter, session: &str, code: &str, params: Value| {
            let result = script_result(sync_mutation(
                copy,
                session,
                "script.run",
                json!({"code": code, "root": stage_root, "timeout_ms": 600_000, "params": params}),
                true,
            )?)?;
            if result["ok"] == false {
                let err = &result["error"];
                return Err(BkError::state(
                    err["code"].as_str().unwrap_or("ANIM_DELIVERY_FAILED"),
                    err["message"]
                        .as_str()
                        .unwrap_or("Animation delivery failed"),
                ));
            }
            Ok(result)
        };
        let verify = |copy: &BaAdapter, session: &str, allow_unbaked: bool| {
            let report = script(copy, session, SIM_SCRIPT, json!({"action":"verify"}))?;
            let gate = crate::sim_gate::evaluate_gate_report(&report, "delivery", "CPU", false);
            let can_bake = allow_unbaked && gate.code.as_deref() == Some("UNBAKED_SIMULATION");
            if !gate.allowed && !can_bake {
                return Err(sim_gate_error(&gate));
            }
            report["simulations"]
                .as_array()
                .map(|sims| sims.iter().map(|s| s["object"].clone()).collect::<Vec<_>>())
                .ok_or_else(|| gate_or_state("Missing simulation inventory"))
        };

        let (bake, objects) = with_copy(adapter, &source_copy, |copy, session| {
            let objects = verify(copy, session, true)?;
            let clips = args
                .clips
                .as_deref()
                .map(|names| names.split(',').map(str::trim).collect::<Vec<_>>());
            let selection = json!({"action":"validate_tracks", "clips":clips});
            script(copy, session, GLB_SCRIPT, selection.clone())?;
            let bake = script(copy, session, BAKE_JS, selection)?;
            if !objects.is_empty() {
                script(copy, session, SIM_SCRIPT, json!({"action":"bake_all"}))?;
            }
            save_copy(copy, session, &bake_out)?;
            Ok((bake, objects))
        })?;

        let (report, mut export_report) = with_copy(adapter, &bake_out, |copy, session| {
            if verify(copy, session, false)? != objects {
                return Err(gate_or_state(
                    "Simulation inventory changed after reopening",
                ));
            }
            let report = script(
                copy,
                session,
                RENDER_JS,
                json!({
                    "sequence_frames": args.sequence_frames, "width": args.width,
                    "height": args.height, "samples": args.samples,
                    "render_root": stage_root, "objects": objects,
                }),
            )?;
            let export = script(
                copy,
                session,
                GLB_SCRIPT,
                json!({"action":"export", "path":glb_out}),
            )?;
            Ok((report, export))
        })?;

        // Verify rendered PNG sequence independently with the image crate.
        let frames = report["sequence_frames_list"]
            .as_array()
            .filter(|frames| frames.len() == args.sequence_frames as usize)
            .ok_or_else(|| gate_or_state("Incomplete rendered sequence"))?;
        let mut sequence_evidence = Vec::new();
        for entry in frames {
            let rel = entry["path"].as_str().unwrap_or_default().to_owned();
            let full = stage_root.join(&rel);
            let img = image::open(&full).map_err(|e| {
                gate_or_state(format!(
                    "Rendered sequence frame {} is unreadable: {e}",
                    rel
                ))
            })?;
            let (w, h) = (img.width(), img.height());
            if w != args.width || h != args.height {
                return Err(gate_or_state(format!(
                    "Rendered frame {rel} has size {w}x{h}, expected {}x{}",
                    args.width, args.height
                )));
            }
            if !has_preview_contrast(&img.to_rgb8()) {
                return Err(gate_or_state(format!(
                    "Rendered sequence frame {rel} has insufficient contrast; check scene lighting and framing"
                )));
            }
            sequence_evidence.push(json!({
                "frame": entry["frame"],
                "time": entry["time"],
                "path": rel,
                "width": w,
                "height": h,
            }));
        }

        if !glb_out.is_file() {
            return Err(gate_or_state("Character/motion GLB was not produced"));
        }
        crate::scene::finish_export_glb(&glb_out, &mut export_report)?;

        let manifest = json!({
            "schema": "bk.anim-delivery/1",
            "source": {
                "filepath": source_info["filepath"],
                "scene_copy_sha256": source_sha,
                "source_untouched": true,
            },
            "clock": {
                "fps": report["fps"],
                "frame_start": 1,
                "active_clip": report["active_clip"],
                "frames": report["active_frames"],
                "duration": report["active_duration"],
            },
            "editable_controls": bake["editable_controls"],
            "baked_motion": {
                "clips": bake["baked_clips"],
                "constraint_bake_applied": bake["constraint_bake_applied"],
                "simulation_baked": !objects.is_empty(),
                "baked_blend": "baked/source.blend",
                "glb": "web/clips.glb",
                "simulation_replay_file": if !objects.is_empty() {
                    json!("simulation-replay.json")
                } else {
                    Value::Null
                },
                "simulation_replay": report["simulation_replay"],
            },
            "render_only": report["render_only"],
            "sequence": {
                "engine": "CYCLES",
                "device": "CPU",
                "samples": args.samples,
                "frames": sequence_evidence,
            },
        });
        fs::write(
            stage_root.join("manifest.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .map_err(|e| io_error(e.to_string()))?;
        // Save simulation replay full vertex data if simulation objects existed.
        if let Some(sim_full) = report.get("simulation_replay_full") {
            if !sim_full.is_null() {
                fs::write(
                    stage_root.join("simulation-replay.json"),
                    serde_json::to_vec_pretty(sim_full).unwrap(),
                )
                .map_err(|e| io_error(e.to_string()))?;
            }
        }

        // Embed a compact manifest pointer into the GLB scene extras for self-describing delivery.
        let glb_bytes = fs::read(&glb_out).map_err(|e| io_error(e.to_string()))?;
        let mut glb = parse_glb(&glb_bytes, "animation delivery GLB")
            .map_err(|e| gate_or_state(e.to_string()))?;
        if let Some(scene_idx) = glb.doc["scene"].as_u64() {
            let extras = &mut glb.doc["scenes"][scene_idx as usize]["extras"];
            if !extras.is_object() {
                *extras = json!({});
            }
            extras["bk_delivery_manifest"] = json!({
                "schema": "bk.anim-delivery/1",
                "editable_controls": manifest["editable_controls"],
                "baked_motion": {
                    "clips": manifest["baked_motion"]["clips"],
                    "constraint_bake_applied": manifest["baked_motion"]["constraint_bake_applied"],
                    "simulation_baked": manifest["baked_motion"]["simulation_baked"],
                },
                "render_only": manifest["render_only"],
            });
            let reencoded =
                encode_glb(&glb.doc, Some(&glb.bin)).map_err(|e| gate_or_state(e.to_string()))?;
            fs::write(&glb_out, reencoded).map_err(|e| io_error(e.to_string()))?;
        }

        if fs::symlink_metadata(&dest).is_ok() {
            return Err(BkError::usage(
                "OUTPUT_EXISTS",
                format!("Destination appeared during delivery: {}", dest.display()),
            ));
        }
        let staging_path = staging.keep();
        fs::rename(&staging_path, &dest)
            .map_err(|e| io_error(format!("Could not publish {}: {e}", dest.display())))?;

        let mut out = manifest;
        out["published"] = json!(true);
        out["output"] = json!(dest.display().to_string());
        Ok(CommandResult::success(meta, out))
    })
}

const BAKE_JS: &str = r#"
"use strict";
const scene = C.scene;
const reqParams = params;

function fail(code, message) {
  return { ok: false, changed: false, error: { code, message, hint: "Check the source clip actions and tracks before delivery." } };
}

function parseProp(name, fallback) {
  const raw = scene[name];
  if (raw === undefined || raw === null) return fallback;
  try { return JSON.parse(raw); } catch (e) { return fallback; }
}

function collectControls() {
  const controls = [];
  const seen = new Set();
  const push = (kind, name, extra) => {
    const key = kind + ":" + name;
    if (seen.has(key)) return;
    seen.add(key);
    controls.push(Object.assign({ kind, name }, extra || {}));
  };
  for (const ob of scene.objects) {
    if (ob.animation_data && ob.animation_data.drivers) {
      for (const drv of ob.animation_data.drivers) {
        const d = drv.driver;
        if (!d) continue;
        for (const v of d.variables) {
          for (const t of v.targets) {
            if (t.id) push("driver_control", t.id.name, { property: drv.data_path });
          }
        }
      }
    }
    if (ob.type === "ARMATURE") {
      for (const pb of ob.pose.bones) {
        for (const c of pb.constraints) {
          if ((c.type === "IK" || c.type === "DAMPED_TRACK" || c.type === "COPY_LOCATION" || c.type === "COPY_ROTATION") && c.target) {
            const kind = c.type === "IK" ? "ik_target" : (pb.name.startsWith("eye") ? "gaze_target" : "constraint_target");
            push(kind, c.target.name, { bone: pb.name, constraint: c.type });
          }
        }
      }
    }
    if (ob.type === "MESH" && ob.data && ob.data.shape_keys) {
      for (const kb of ob.data.shape_keys.key_blocks) {
        if (kb === ob.data.shape_keys.key_blocks[0]) continue;
        push("face_shape_key", kb.name, { mesh: ob.name });
      }
    }
  }
  const gazeProp = scene["bk_gaze_target"];
  if (typeof gazeProp === "string" && gazeProp) {
    const g = D.objects.get(gazeProp);
    if (g) push("gaze_target", g.name, {});
  }
  return controls;
}

const editableControls = collectControls();
const isCharacter = scene["bk_clip_kind"] === "character" || scene["bk_clips"] != null;
const isMechanical = scene["bk_tracks"] != null && !isCharacter;

if (!isCharacter && !isMechanical) {
  return fail("ANIM_DELIVERY_NO_CLIPS", "Scene has neither character bk_clips nor mechanical bk_tracks to deliver");
}

const selectedNames = reqParams.clips;
const bakedClips = [];
let constraintBakeApplied = false;

if (isCharacter) {
  const rigs = Array.from(scene.objects).filter(o => o.type === "ARMATURE");
  if (rigs.length !== 1) return fail("ANIM_DELIVERY_RIG_AMBIGUOUS", "Expected one armature for animation delivery");
  const rigObj = rigs[0];
  const allClips = parseProp("bk_clips", []);
  const targetClips = selectedNames
    ? allClips.filter(c => selectedNames.includes(c.name))
    : allClips;
  const missing = selectedNames?.filter(name => !targetClips.some(c => c.name === name));
  if (missing?.length) return fail("INVALID_CLIPS", "Unknown clip names: " + missing.join(", "));

  // Bake constrained pose bones into each selected clip's bone action on this copy.
  const mul4 = (a, b) => {
    const o = new Array(16).fill(0);
    for (let r = 0; r < 4; r++) for (let c = 0; c < 4; c++) for (let k = 0; k < 4; k++) o[4*r+c] += a[4*r+k]*b[4*k+c];
    return o;
  };
  const invRigid = (m) => {
    const o = [0,0,0,0, 0,0,0,0, 0,0,0,0, 0,0,0,1];
    for (let r = 0; r < 3; r++) for (let c = 0; c < 3; c++) o[4*r+c] = m[4*c+r];
    for (let r = 0; r < 3; r++) o[4*r+3] = -(o[4*r]*m[3] + o[4*r+1]*m[7] + o[4*r+2]*m[11]);
    return o;
  };
  const flatRow = (m) => [m[0][0],m[0][1],m[0][2],m[0][3], m[1][0],m[1][1],m[1][2],m[1][3], m[2][0],m[2][1],m[2][2],m[2][3], 0,0,0,1];
  const quatFromMat = (m) => {
    const m00=m[0], m01=m[1], m02=m[2], m10=m[4], m11=m[5], m12=m[6], m20=m[8], m21=m[9], m22=m[10];
    const tr = m00 + m11 + m22;
    let qw, qx, qy, qz;
    if (tr > 0) { const s = Math.sqrt(tr + 1) * 2; qw = 0.25*s; qx = (m21-m12)/s; qy = (m02-m20)/s; qz = (m10-m01)/s; }
    else if (m00 > m11 && m00 > m22) { const s = Math.sqrt(1+m00-m11-m22)*2; qw = (m21-m12)/s; qx = 0.25*s; qy = (m01+m10)/s; qz = (m02+m20)/s; }
    else if (m11 > m22) { const s = Math.sqrt(1+m11-m00-m22)*2; qw = (m02-m20)/s; qx = (m01+m10)/s; qy = 0.25*s; qz = (m12+m21)/s; }
    else { const s = Math.sqrt(1+m22-m00-m11)*2; qw = (m10-m01)/s; qx = (m02+m20)/s; qy = (m12+m21)/s; qz = 0.25*s; }
    const n = Math.hypot(qw,qx,qy,qz) || 1;
    return [qw/n, qx/n, qy/n, qz/n];
  };
  const restLocal = new Map();
  for (const b of rigObj.data.bones) restLocal.set(b.name, flatRow(b.matrix_local));
  const faceMeshes = Array.from(scene.objects).filter(o => o.type === "MESH" && o.data && o.data.shape_keys);
  const allPoseBones = Array.from(rigObj.pose.bones);

  // Activate each selected clip and sample all pose bones into local basis matrices.
  const samplesByClip = new Map();
  const bindings = new Map();
  const owners = new Set();
  for (const tc of targetClips) {
    const tracks = [];
    const bind = (owner, name) => {
      const ad = owner.animation_data;
      if (!ad || !name) return;
      const add = source => {
        if (source.action?.name !== name || !source.action_slot) return false;
        tracks.push({owner, action:source.action, slot:source.action_slot});
        owners.add(owner);
        return true;
      };
      if (add(ad)) return;
      for (const tr of ad.nla_tracks) for (const st of tr.strips) if (add(st)) return;
    };
    bind(rigObj, tc.bone_action);
    for (const fm of faceMeshes) bind(fm.data.shape_keys, tc.face_action);
    for (const aux of tc.aux_actions || []) bind(scene.objects.get(aux.object), aux.action);
    bindings.set(tc.name, tracks);
  }
  const activate = tc => {
    for (const owner of owners) {
      owner.animation_data.action = null;
      for (const tr of owner.animation_data.nla_tracks) tr.mute = true;
    }
    for (const {owner, action, slot} of bindings.get(tc.name)) {
      owner.animation_data.action = action;
      owner.animation_data.action_slot = slot;
    }
  };

  for (const tc of targetClips) {
    activate(tc);
    const frameSamples = [];
    for (let f = 1; f <= tc.frames; f++) {
      scene.frame_set(f);
      C.view_layer.update();
      const rEv = rigObj.evaluated_get(C.evaluated_depsgraph_get());
      const basisByBone = {};
      for (const pb of allPoseBones) {
        const pbEv = rEv.pose.bones.get(pb.name);
        const poseM = flatRow(pbEv.matrix);
        let basis;
        if (pbEv.parent) {
          const parentPose = flatRow(rEv.pose.bones.get(pbEv.parent.name).matrix);
          const relRest = mul4(invRigid(restLocal.get(pbEv.parent.name)), restLocal.get(pb.name));
          basis = mul4(invRigid(relRest), mul4(invRigid(parentPose), poseM));
        } else {
          basis = mul4(invRigid(restLocal.get(pb.name)), poseM);
        }
        basisByBone[pb.name] = basis;
      }
      frameSamples.push({ frame: f, basis: basisByBone });
    }
    samplesByClip.set(tc.name, frameSamples);
  }

  // Mute all pose constraints on the copy and write full baked rotation curves into each clip's bone action.
  for (const pb of allPoseBones) {
    for (const c of pb.constraints) c.mute = true;
  }
  constraintBakeApplied = true;

  for (const tc of targetClips) {
    activate(tc);
    let ba = rigObj.animation_data?.action;
    if (!tc.bone_action) {
      ba = D.actions.new(tc.name + ".BakedBody");
      ba.use_fake_user = true;
      rigObj.animation_data_create();
      rigObj.animation_data.action = ba;
    }
    const samples = samplesByClip.get(tc.name);
    for (const pb of allPoseBones) {
      pb.rotation_mode = "QUATERNION";
      for (let ax = 0; ax < 4; ax++) {
        const path = `pose.bones["${pb.name}"].rotation_quaternion`;
        const fc = ba.fcurve_ensure_for_datablock(rigObj, path, { index: ax });
        fc.keyframe_points.clear();
        fc.keyframe_points.add(tc.frames);
        for (let k = 0; k < tc.frames; k++) {
          const pair = samples[k];
          fc.keyframe_points[k].co = [pair.frame, quatFromMat(pair.basis[pb.name])[ax]];
          fc.keyframe_points[k].interpolation = "LINEAR";
        }
        fc.update();
      }
    }
    if (!tc.bone_action) {
      tc.bone_action = ba.name;
      owners.add(rigObj);
      bindings.get(tc.name).push({owner:rigObj, action:ba, slot:rigObj.animation_data.action_slot});
    }
    bakedClips.push({ name: tc.name, bone_action: ba.name, face_action: tc.face_action || null, aux_actions: tc.aux_actions || [], fps: tc.fps, frames: tc.frames });
  }
  scene["bk_clips"] = JSON.stringify(targetClips);
  const firstC = targetClips[0];
  activate(firstC);
  scene["bk_active_clip"] = firstC.name;
  scene["bk_frames"] = firstC.frames;
  scene["bk_fps"] = firstC.fps;
  scene.frame_start = 1;
  scene.frame_end = firstC.frames;
  scene.render.fps = firstC.fps;
  scene.render.fps_base = 1;
} else {
  // Mechanical scene: existing motion finish handles clip baking into GLB channels.
  if (selectedNames?.some(name => name !== "Motion")) return fail("INVALID_CLIPS", "Mechanical scenes only support Motion");
  for (const t of parseProp("bk_tracks", [])) {
    bakedClips.push({ name: t.name, path: t.path, frames: scene["bk_frames"], fps: scene["bk_fps"] });
  }
}

scene.frame_set(scene.frame_start);
return {ok:true, editable_controls:editableControls, baked_clips:bakedClips, constraint_bake_applied:constraintBakeApplied};
"#;

const RENDER_JS: &str = r#"
"use strict";
const scene = C.scene;
const reqParams = params;
const fs1 = scene.frame_start, fe1 = scene.frame_end;

const simReplay = [];
for (const name of reqParams.objects) {
  const ob = scene.objects.get(name);
  const framesData = [];
  for (let f = fs1; f <= fe1; f++) {
    scene.frame_set(f);
    const ev = ob.evaluated_get(C.evaluated_depsgraph_get());
    const m = ev.to_mesh();
    const vc = m.vertices.length;
    const mw = ev.matrix_world;
    const verts = [];
    for (let i = 0; i < vc; i++) {
      const co = m.vertices[i].co;
      verts.push([
        mw[0][0]*co[0]+mw[0][1]*co[1]+mw[0][2]*co[2]+mw[0][3],
        mw[1][0]*co[0]+mw[1][1]*co[1]+mw[1][2]*co[2]+mw[1][3],
        mw[2][0]*co[0]+mw[2][1]*co[1]+mw[2][2]*co[2]+mw[2][3],
      ]);
    }
    ev.to_mesh_clear();
    framesData.push({ frame: f, vertices: verts });
  }
  simReplay.push({ object: ob.name, frames: framesData });
}
scene.frame_set(1);

// Render preview sequence on CPU Cycles using external view points (no scene camera required).
const boundsObjs = Array.from(scene.objects).filter(o => o.type === "MESH");
let center = [0, 0, 1], radius = 1.5;
if (boundsObjs.length) {
  let minX = Infinity, minY = Infinity, minZ = Infinity, maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
  for (const ob of boundsObjs) {
    for (const corner of ob.bound_box) {
      const p = ob.matrix_world;
      const wx = p[0][0]*corner[0]+p[0][1]*corner[1]+p[0][2]*corner[2]+p[0][3];
      const wy = p[1][0]*corner[0]+p[1][1]*corner[1]+p[1][2]*corner[2]+p[1][3];
      const wz = p[2][0]*corner[0]+p[2][1]*corner[1]+p[2][2]*corner[2]+p[2][3];
      minX = Math.min(minX, wx); maxX = Math.max(maxX, wx);
      minY = Math.min(minY, wy); maxY = Math.max(maxY, wy);
      minZ = Math.min(minZ, wz); maxZ = Math.max(maxZ, wz);
    }
  }
  center = [(minX+maxX)/2, (minY+maxY)/2, (minZ+maxZ)/2];
  radius = Math.max(0.5, Math.hypot(maxX-minX, maxY-minY, maxZ-minZ) * 0.75);
}
const viewOffset = [1.4, -2.4, 1.1];
const location = center.map((v, i) => v + radius * viewOffset[i]);
const previewLights = [];
if (!Array.from(scene.objects).some(o => o.type === "LIGHT")) {
  // Use the camera-relative SUN rig from scripts/preview.js without replacing the scene world.
  const unit = v => v.map(c => c / Math.hypot(...v));
  const back = unit(viewOffset);
  const right = unit([-back[1], back[0], 0]);
  const up = [-back[2]*right[1], back[2]*right[0], back[0]*right[1]-back[1]*right[0]];
  for (const [role, energy, angle, x, y, z] of [
    ["Key", 1.5, 0.05, -0.85, 1.15, 1.25],
    ["Fill", 0.55, 0.10, 1.15, -0.15, 1.10],
    ["Rim", 0.9, 0.04, 0.50, 0.90, -1.50],
  ]) {
    const direction = unit(back.map((v, i) => x*right[i] + y*up[i] + z*v));
    const data = D.lights.new("BK_Preview_" + role, "SUN");
    data.energy = energy;
    data.angle = angle;
    const light = D.objects.new(data.name, data);
    scene.collection.objects.link(light);
    light.rotation_euler = Vector(direction.map(v => -v)).to_track_quat("-Z", "Y").to_euler();
    previewLights.push({name:light.name, type:data.type, energy, angle, direction});
  }
}
const renderFramesList = [];
const totalF = scene.frame_end;
const count = reqParams.sequence_frames;
for (let i = 0; i < count; i++) {
  const f = count === 1 ? 1 : Math.round(1 + (totalF - 1) * (i / (count - 1)));
  const rel = `sequence/frame_${String(f).padStart(4, "0")}.png`;
  const destPath = String(reqParams.render_root) + "/" + rel;
  await ba.render.frame({
    path: destPath,
    frame: f,
    width: reqParams.width,
    height: reqParams.height,
    samples: reqParams.samples,
    engine: "CYCLES",
    device: "CPU",
    view: { location, target: center },
    attach: "none",
  });
  renderFramesList.push({ frame: f, time: (f - 1) / scene.render.fps, path: rel });
}
scene.frame_set(1);

for (const {name} of previewLights) {
  const light = scene.objects.get(name);
  const data = light.data;
  D.objects.remove(light, {do_unlink:true});
  D.lights.remove(data);
}
const excludedRenderObjects = [];
for (const ob of Array.from(scene.objects)) {
  if (ob.type === "CAMERA" || ob.type === "LIGHT") {
    excludedRenderObjects.push(ob.name);
    D.objects.remove(ob, {do_unlink:true});
  }
}
const renderOnly = {
  render_engine: "CYCLES",
  render_device: "CPU",
  sequence_width: reqParams.width,
  sequence_height: reqParams.height,
  sequence_samples: reqParams.samples,
  lighting_and_cameras: excludedRenderObjects,
  preview_lights: previewLights,
  note: "Source lights and cameras stay in the baked scene. Temporary preview lights only illuminate the PNG sequence. Neither is exported as GLB nodes.",
};

return {
  ok: true,
  changed: true,
  simulation_replay: simReplay.map(r => ({ object: r.object, frames: r.frames.length })),
  simulation_replay_full: simReplay.length ? simReplay : null,
  render_only: renderOnly,
  sequence_frames_list: renderFramesList,
  fps: scene["bk_fps"] || scene.render.fps,
  active_clip: scene["bk_active_clip"] || "Motion",
  active_frames: scene["bk_frames"] || totalF,
  active_duration: ((scene["bk_frames"] || totalF) - 1) / (scene["bk_fps"] || scene.render.fps),
};
"#;
