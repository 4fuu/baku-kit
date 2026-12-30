//! Phase 4H animation delivery: bake constraints and simulations on a copy, render a
//! frame sequence, export verified character/mechanical clips and publish a package
//! whose manifest separates editable controls, baked motion and render-only effects.
//! The source scene and any source `.blend` on disk are never modified.

use crate::asset_copy::common::{encode_glb, parse_glb};
use crate::runtime::adapter::BaAdapter;
use crate::runtime::commands::{script_result, sync_mutation, with_session};
use crate::runtime::protocol::{BkError, CommandResult};
use crate::runtime::{io_error, resolve_output_path, Config};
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

fn closed_ok(adapter: &BaAdapter, session: &str) -> Result<(), BkError> {
    sync_mutation(adapter, session, "session.shutdown", json!({}), true).map(|_| ())
}

fn gate_or_state(message: impl Into<String>) -> BkError {
    BkError::state("ANIM_DELIVERY_FAILED", message)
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
            crate::scene::save_copy(adapter, session, &source_copy)?;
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

        // Reject character scenes whose declared clip actions are missing BEFORE doing work.
        // Run bake/render/export inside an isolated session bound to a separate runtime dir.
        let isolated_runtime = tempfile::tempdir().map_err(|e| io_error(e.to_string()))?;
        let isolated_adapter =
            BaAdapter::new(adapter.path.clone(), isolated_runtime.path().to_path_buf());
        let session_name = "anim";
        let opened = sync_mutation(
            &isolated_adapter,
            session_name,
            "session.open",
            json!({"path": source_copy}),
            false,
        );
        if let Err(err) = opened {
            let _ = sync_mutation(
                &isolated_adapter,
                session_name,
                "session.shutdown",
                json!({}),
                true,
            );
            return Err(err);
        }
        let bake_out = stage_root.join("baked").join("source.blend");
        let glb_out = stage_root.join("web").join("clips.glb");
        let script_reply = sync_mutation(
            &isolated_adapter,
            session_name,
            "script.run",
            json!({
                "code": BAKE_AND_RENDER_JS,
                "root": stage_root,
                "timeout_ms": 600_000,
                "params": {
                    "sequence_frames": args.sequence_frames,
                    "width": args.width,
                    "height": args.height,
                    "samples": args.samples,
                    "clips": args.clips,
                    "bake_blend": bake_out,
                    "render_root": stage_root,
                    "glb_path": glb_out,
                }
            }),
            true,
        );
        let bake_report = match script_reply.and_then(script_result) {
            Ok(value) => value,
            Err(err) => {
                let _ = closed_ok(&isolated_adapter, session_name);
                return Err(err);
            }
        };
        if bake_report["ok"] == false {
            let _ = closed_ok(&isolated_adapter, session_name);
            let err = &bake_report["error"];
            let code = err["code"].as_str().unwrap_or("ANIM_DELIVERY_FAILED");
            return Err(BkError::state(
                code,
                err["message"]
                    .as_str()
                    .unwrap_or("Animation delivery failed"),
            ));
        }
        let glb_reply = sync_mutation(
            &isolated_adapter,
            session_name,
            "script.run",
            json!({
                "code": GLB_SCRIPT,
                "params": {"action": "export", "path": glb_out}
            }),
            true,
        );
        let close_res = closed_ok(&isolated_adapter, session_name);
        let mut export_report = script_result(glb_reply?)?;
        close_res?;

        let mut report = bake_report;
        // Verify rendered PNG sequence independently with the image crate.
        let frames = report["sequence_frames_list"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let mut sequence_evidence = Vec::new();
        for entry in &frames {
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
            let rgb = img.to_rgb8();
            let first = rgb.get_pixel(0, 0).0;
            let diverse = rgb.pixels().any(|p| p.0 != first);
            if !diverse {
                return Err(gate_or_state(format!(
                    "Rendered sequence frame {rel} is a uniform blank image"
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
        report["export_parts"] = export_report["parts"].clone();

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
            "editable_controls": report["editable_controls"],
            "baked_motion": {
                "clips": report["baked_clips"],
                "constraint_bake_applied": report["constraint_bake_applied"],
                "simulation_baked": report["simulation_baked"],
                "baked_blend": "baked/source.blend",
                "glb": "web/clips.glb",
                "simulation_replay_file": if report["simulation_object_count"].as_u64().unwrap_or(0) > 0 {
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

const BAKE_AND_RENDER_JS: &str = r#"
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

function boneCurvesOf(action) {
  const out = [], seen = new Set();
  if (!action) return out;
  for (const l of action.layers) for (const st of l.strips) {
    const slots = (action.slots && action.slots.length) ? action.slots : [null];
    for (const sl of slots) {
      const bag = st.channelbag(sl);
      if (!bag) continue;
      for (const fc of bag.fcurves) {
        if (!seen.has(fc)) { seen.add(fc); out.push(fc); }
      }
    }
  }
  return out;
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

let selectedNames = null;
if (typeof reqParams.clips === "string" && reqParams.clips.trim()) {
  selectedNames = reqParams.clips.split(",").map(s => s.trim()).filter(Boolean);
}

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
  if (!targetClips.length) return fail("INVALID_CLIPS", "Requested clips are not present in bk_clips");
  for (const tc of targetClips) {
    if (tc.bone_action && !D.actions.get(tc.bone_action)) {
      return fail("MISSING_ANIMATION_TRACK", "Missing bone action for clip " + tc.name);
    }
    if (tc.face_action && !D.actions.get(tc.face_action)) {
      return fail("MISSING_ANIMATION_TRACK", "Missing face action for clip " + tc.name);
    }
    for (const aux of (tc.aux_actions || [])) {
      if (aux.action && !D.actions.get(aux.action)) {
        return fail("MISSING_ANIMATION_TRACK", "Missing aux action for clip " + tc.name);
      }
    }
  }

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
  const nlaOwners = [rigObj];
  for (const fm of faceMeshes) nlaOwners.push(fm.data.shape_keys);
  for (const tc of targetClips) {
    for (const aux of (tc.aux_actions || [])) {
      const ob = scene.objects.find(o => o.name === aux.object);
      if (ob && !nlaOwners.includes(ob)) nlaOwners.push(ob);
    }
  }
  const origActions = new Map();
  for (const owner of nlaOwners) {
    if (!owner.animation_data) continue;
    origActions.set(owner, { action: owner.animation_data.action, slot: owner.animation_data.action_slot });
    owner.animation_data.action = null;
    for (const tr of owner.animation_data.nla_tracks) tr.mute = true;
  }

  for (const tc of targetClips) {
    if (tc.bone_action) {
      const ba = D.actions.get(tc.bone_action);
      rigObj.animation_data.action = ba;
      if (ba.slots.length) rigObj.animation_data.action_slot = ba.slots[0];
    }
    if (tc.face_action) {
      for (const fm of faceMeshes) {
        const fa = D.actions.get(tc.face_action);
        const kd = fm.data.shape_keys;
        kd.animation_data_create();
        kd.animation_data.action = fa;
        if (fa.slots.length) kd.animation_data.action_slot = fa.slots[0];
      }
    }
    for (const aux of (tc.aux_actions || [])) {
      const ob = scene.objects.find(o => o.name === aux.object);
      if (ob) {
        ob.animation_data_create();
        const aa = D.actions.get(aux.action);
        ob.animation_data.action = aa;
        if (aa.slots.length) ob.animation_data.action_slot = aa.slots[0];
      }
    }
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
    let ba = tc.bone_action ? D.actions.get(tc.bone_action) : null;
    if (!ba) {
      ba = D.actions.new(tc.name + ".BakedBody");
      ba.use_fake_user = true;
      tc.bone_action = ba.name;
    }
    // Keep existing object-level curves (root motion on rig.location) by sampling them on original action first.
    rigObj.animation_data.action = ba;
    if (ba.slots.length) rigObj.animation_data.action_slot = ba.slots[0];
    const objectKeys = new Map();
    for (const fc of boneCurvesOf(ba)) {
      if (!fc.data_path.startsWith("pose.bones[")) {
        const arr = [];
        for (let f = 1; f <= tc.frames; f++) arr.push([f, fc.evaluate(f)]);
        objectKeys.set(fc.data_path + "\n" + fc.array_index, { path: fc.data_path, index: fc.array_index, keys: arr });
      }
    }
    // Also evaluate pose curves on original Euler channels: our basis quats already include bone action rotations
    // plus constraint effects, so writing all bone rotations as quaternion basis is complete and exact.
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
    for (const item of objectKeys.values()) {
      const fc = ba.fcurve_ensure_for_datablock(rigObj, item.path, { index: item.index });
      fc.keyframe_points.clear();
      fc.keyframe_points.add(item.keys.length);
      for (let k = 0; k < item.keys.length; k++) {
        fc.keyframe_points[k].co = item.keys[k];
        fc.keyframe_points[k].interpolation = "LINEAR";
      }
      fc.update();
    }
    if (ba.slots.length) rigObj.animation_data.action_slot = ba.slots[0];

    // Update NLA track on rig if present so imported clips also reference updated action.
    const nt = rigObj.animation_data.nla_tracks.get(tc.name);
    if (nt) for (const st of nt.strips) st.action = ba;

    bakedClips.push({ name: tc.name, bone_action: ba.name, face_action: tc.face_action || null, aux_actions: tc.aux_actions || [], fps: tc.fps, frames: tc.frames });
  }
  scene["bk_clips"] = JSON.stringify(bakedClips.map(c => ({
    name: c.name, bone_action: c.bone_action, face_action: c.face_action, aux_actions: c.aux_actions, fps: c.fps, frames: c.frames,
  })));
  // Activate first selected clip on all owners.
  const firstC = bakedClips[0];
  for (const owner of nlaOwners) {
    if (!owner.animation_data) continue;
    owner.animation_data.action = null;
    for (const tr of owner.animation_data.nla_tracks) tr.mute = true;
  }
  rigObj.animation_data.action = D.actions.get(firstC.bone_action);
  if (rigObj.animation_data.action.slots.length) rigObj.animation_data.action_slot = rigObj.animation_data.action.slots[0];
  if (firstC.face_action) {
    for (const fm of faceMeshes) {
      const kd = fm.data.shape_keys;
      const fa = D.actions.get(firstC.face_action);
      kd.animation_data_create(); kd.animation_data.action = fa;
      if (fa.slots.length) kd.animation_data.action_slot = fa.slots[0];
    }
  }
  for (const aux of (firstC.aux_actions || [])) {
    const ob = scene.objects.find(o => o.name === aux.object);
    if (ob) {
      const aa = D.actions.get(aux.action);
      if (aa) { ob.animation_data_create(); ob.animation_data.action = aa; if (aa.slots.length) ob.animation_data.action_slot = aa.slots[0]; }
    }
  }
  scene["bk_active_clip"] = firstC.name;
  scene["bk_frames"] = firstC.frames;
  scene["bk_fps"] = firstC.fps;
  scene.frame_start = 1;
  scene.frame_end = firstC.frames;
  scene.render.fps = firstC.fps;
  scene.render.fps_base = 1;
} else {
  // Mechanical scene: existing motion finish handles clip baking into GLB channels.
  for (const t of parseProp("bk_tracks", [])) {
    bakedClips.push({ name: t.name, path: t.path, frames: scene["bk_frames"], fps: scene["bk_fps"] });
  }
}

// Bake physics simulations on this copy (if any).
const hasCloth = Array.from(scene.objects).some(o => Array.from(o.modifiers).some(m => m.type === "CLOTH" && m.show_viewport));
const hasSoft = Array.from(scene.objects).some(o => Array.from(o.modifiers).some(m => m.type === "SOFT_BODY" && m.show_viewport));
const hasRigid = Array.from(scene.objects).some(o => o.rigid_body && o.rigid_body.type === "ACTIVE");
const fs1 = scene.frame_start, fe1 = scene.frame_end;
let simBaked = false;
if (hasCloth) { await ba.bake.physics({ kind: "CLOTH", frame_start: fs1, frame_end: fe1, solver: "BLENDER", overwrite: true }); simBaked = true; }
if (hasSoft) { await ba.bake.physics({ kind: "SOFT_BODY", frame_start: fs1, frame_end: fe1, solver: "BLENDER", overwrite: true }); simBaked = true; }
if (hasRigid) { await ba.bake.physics({ kind: "RIGIDBODY", frame_start: fs1, frame_end: fe1, solver: "BULLET", overwrite: true, to_keyframes: false }); simBaked = true; }

const simReplay = [];
const simObjects = Array.from(scene.objects).filter(o =>
  Array.from(o.modifiers).some(m => (m.type === "CLOTH" || m.type === "SOFT_BODY") && m.show_viewport) ||
  (o.rigid_body && o.rigid_body.type === "ACTIVE"));
for (const ob of simObjects) {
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
    view: { location: [center[0] + radius * 1.4, center[1] - radius * 2.4, center[2] + radius * 1.1], target: center },
    attach: "none",
  });
  renderFramesList.push({ frame: f, time: (f - 1) / scene.render.fps, path: rel });
}
scene.frame_set(1);

// Save baked copy .blend inside package before stripping cameras/lights from the GLB export copy.
await ba.session.save({ path: String(reqParams.bake_blend), copy: true });

// Remove cameras/lights from scene membership so glb.js static type gate passes (GLBs never include cameras/lights).
const excludedRenderObjects = [];
for (const ob of Array.from(scene.objects)) {
  if (ob.type === "CAMERA" || ob.type === "LIGHT") {
    excludedRenderObjects.push(ob.name);
    scene.collection.objects.unlink(ob);
  }
}
const renderOnly = {
  render_engine: "CYCLES",
  render_device: "CPU",
  sequence_width: reqParams.width,
  sequence_height: reqParams.height,
  sequence_samples: reqParams.samples,
  lighting_and_cameras: excludedRenderObjects,
  note: "Render settings and cameras/lights belong only to rendered previews; they are not exported as character controls or baked actions.",
};

return {
  ok: true,
  changed: true,
  editable_controls: editableControls,
  baked_clips: bakedClips,
  constraint_bake_applied: constraintBakeApplied,
  simulation_baked: simBaked,
  simulation_object_count: simObjects.length,
  simulation_replay: simReplay.map(r => ({ object: r.object, frames: r.frames.length })),
  simulation_replay_full: simReplay.length ? simReplay : null,
  render_only: renderOnly,
  sequence_frames_list: renderFramesList,
  fps: scene["bk_fps"] || scene.render.fps,
  active_clip: scene["bk_active_clip"] || "Motion",
  active_frames: scene["bk_frames"] || totalF,
  active_duration: ((scene["bk_frames"] || totalF) - 1) / (scene["bk_fps"] || scene.render.fps),
  glb_path: String(reqParams.glb_path),
};
"#;
