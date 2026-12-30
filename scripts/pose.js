// Pose Phase 4 script for Baku 0.7.5 (Psychoscript, no Python).
// Contract: params.action selects the action. Expected validation failures return
// { ok: false, changed: false, error: { code, message, hint } } BEFORE any scene write.
// Once writing starts, throw on unexpected errors so Baku atomic rollback restores the scene.
// Read-only actions (inspect/capture_pose) run under script.run rollback:true:
// they must not call bpy.ops, ba.* commands, session APIs or write files.
"use strict";

const req = typeof params !== "undefined" && params !== null && typeof params === "object" ? params : {};
const action = req.action;

function fail(code, message, hint) {
  return {
    ok: false,
    changed: false,
    error: {
      code: code || "INVALID_POSE",
      message: message || "Invalid request",
      hint: hint || "",
    },
  };
}

const VALID_ROTATION_MODES = ["XYZ", "XZY", "YXZ", "YZX", "ZXY", "ZYX", "AXIS_ANGLE", "QUATERNION"];

function parseJsonProp(prop, fallback) {
  if (prop === undefined || prop === null) return fallback;
  try {
    return JSON.parse(prop);
  } catch (e) {
    return fallback;
  }
}

function isFiniteNumber(v) {
  return typeof v === "number" && Number.isFinite(v);
}

function isNumberArray(v, len) {
  if (!Array.isArray(v) || v.length !== len) return false;
  for (let i = 0; i < len; i++) {
    if (!isFiniteNumber(v[i])) return false;
  }
  return true;
}

function vec3(v) {
  return [Number(v[0]), Number(v[1]), Number(v[2])];
}

function vec4(v) {
  return [Number(v[0]), Number(v[1]), Number(v[2]), Number(v[3])];
}

function slotLabel(slot) {
  if (!slot) return null;
  if (typeof slot.name === "string" && slot.name.length) return slot.name;
  if (typeof slot.identifier === "string" && slot.identifier.length) return slot.identifier;
  return String(slot);
}

function actionNameOf(ad) {
  return ad && ad.action ? ad.action.name : null;
}

function nlaSummary(ad) {
  const out = [];
  if (!ad) return out;
  for (let i = 0; i < ad.nla_tracks.length; i++) {
    const tr = ad.nla_tracks[i];
    out.push({ name: tr.name, mute: !!tr.mute, strip_count: tr.strips.length });
  }
  return out;
}

function actionCurves(act) {
  const curves = [];
  if (!act) return curves;
  for (let li = 0; li < act.layers.length; li++) {
    const strips = act.layers[li].strips;
    for (let si = 0; si < strips.length; si++) {
      const bags = strips[si].channelbags;
      for (let bi = 0; bi < bags.length; bi++) {
        const fcs = bags[bi].fcurves;
        for (let ci = 0; ci < fcs.length; ci++) curves.push(fcs[ci]);
      }
    }
  }
  return curves;
}

function countCurvesForPath(act, dataPath) {
  const curves = actionCurves(act);
  let n = 0;
  for (let i = 0; i < curves.length; i++) {
    if (curves[i].data_path === dataPath) n++;
  }
  return n;
}

function actionBags(act) {
  const bags = [];
  if (!act) return bags;
  for (let li = 0; li < act.layers.length; li++) {
    const strips = act.layers[li].strips;
    for (let si = 0; si < strips.length; si++) {
      const cbags = strips[si].channelbags;
      for (let bi = 0; bi < cbags.length; bi++) bags.push(cbags[bi]);
    }
  }
  return bags;
}

function uniqueActionName(base) {
  if (!D.actions.get(base)) return base;
  let n = 2;
  while (D.actions.get(base + "." + n)) n++;
  return base + "." + n;
}

function faceBoneSet(scene, rigObj) {
  const set = new Set();
  for (const name of faceBoneList(scene, rigObj)) set.add(name);
  if (rigObj) {
    for (const b of rigObj.data.bones) {
      if (b.name.toLowerCase().indexOf("eye") >= 0) set.add(b.name);
    }
  }
  return set;
}

function curveBoneName(fc) {
  const m = /^pose\.bones\["([^"]+)"\]\./.exec(fc.data_path);
  return m ? m[1] : null;
}

function classifyActionCurves(act, faceSet) {
  const faceEntries = [];
  let otherCount = 0;
  if (!act) return { faceEntries: faceEntries, faceCount: 0, otherCount: 0 };
  const bags = actionBags(act);
  for (let bi = 0; bi < bags.length; bi++) {
    const fcs = bags[bi].fcurves;
    for (let ci = 0; ci < fcs.length; ci++) {
      const fc = fcs[ci];
      const bone = curveBoneName(fc);
      if (bone !== null && faceSet.has(bone)) {
        faceEntries.push({ bag: bags[bi], fc: fc });
      } else {
        otherCount++;
      }
    }
  }
  return { faceEntries: faceEntries, faceCount: faceEntries.length, otherCount: otherCount };
}

function copyFaceCurvesToNewAction(rigObj, originalAction, faceEntries) {
  const saved = [];
  for (let i = 0; i < faceEntries.length; i++) {
    const fc = faceEntries[i].fc;
    const pts = [];
    for (let j = 0; j < fc.keyframe_points.length; j++) {
      const kp = fc.keyframe_points[j];
      let hl = null;
      let hr = null;
      try {
        hl = [kp.handle_left[0], kp.handle_left[1]];
        hr = [kp.handle_right[0], kp.handle_right[1]];
      } catch (e) {
        hl = null;
        hr = null;
      }
      pts.push({
        co: [kp.co[0], kp.co[1]],
        interpolation: kp.interpolation,
        hlt: kp.handle_left_type,
        hrt: kp.handle_right_type,
        hl: hl,
        hr: hr,
      });
    }
    saved.push({ path: fc.data_path, index: fc.array_index, pts: pts });
  }
  const name = uniqueActionName(originalAction.name + ".FaceOnly");
  const newAct = D.actions.new(name);
  newAct.use_fake_user = true;
  originalAction.use_fake_user = true;
  const ad = rigObj.animation_data ? rigObj.animation_data : rigObj.animation_data_create();
  ad.action = newAct;
  for (let i = 0; i < saved.length; i++) {
    const s = saved[i];
    const nfc = newAct.fcurve_ensure_for_datablock(rigObj, s.path, { index: s.index });
    nfc.keyframe_points.clear();
    nfc.keyframe_points.add(s.pts.length);
    for (let j = 0; j < s.pts.length; j++) {
      const pt = s.pts[j];
      const kp = nfc.keyframe_points[j];
      kp.co = [pt.co[0], pt.co[1]];
      kp.interpolation = pt.interpolation;
      if (pt.hlt) kp.handle_left_type = pt.hlt;
      if (pt.hrt) kp.handle_right_type = pt.hrt;
      try {
        if (pt.hl) kp.handle_left = [pt.hl[0], pt.hl[1]];
        if (pt.hr) kp.handle_right = [pt.hr[0], pt.hr[1]];
      } catch (e) {
        // handle coordinates are optional on some curve types
      }
    }
    nfc.update();
  }
  if (newAct.slots && newAct.slots.length > 0) ad.action_slot = newAct.slots[0];
  newAct.use_fake_user = true;
  return newAct;
}

function scrubFaceBoneCurves(rigObj, faceSet) {
  const result = { removed: 0, actions: [] };
  if (!rigObj || !rigObj.animation_data) return result;
  const ad = rigObj.animation_data;
  const actions = [];
  const seen = new Set();
  function addAction(act) {
    if (act && !seen.has(act.name)) {
      seen.add(act.name);
      actions.push(act);
    }
  }
  addAction(ad.action);
  for (const tr of ad.nla_tracks) {
    for (const st of tr.strips) addAction(st.action);
  }
  for (const act of D.actions) {
    if (!act || !act.name || act.name.indexOf(".FaceOnly") < 0) continue;
    if (!act.slots) continue;
    let ownedByRig = false;
    for (let si = 0; si < act.slots.length; si++) {
      const sl = act.slots[si];
      if (!sl) continue;
      if (sl.identifier === "OB" + rigObj.name || sl.name === rigObj.name) ownedByRig = true;
    }
    if (ownedByRig) addAction(act);
  }
  for (let ai = 0; ai < actions.length; ai++) {
    const act = actions[ai];
    let removedHere = 0;
    const bags = actionBags(act);
    for (let bi = 0; bi < bags.length; bi++) {
      const bag = bags[bi];
      const toRemove = [];
      for (let ci = 0; ci < bag.fcurves.length; ci++) {
        const fc = bag.fcurves[ci];
        const bone = curveBoneName(fc);
        if (bone !== null && faceSet.has(bone)) toRemove.push(fc);
      }
      for (let ri = 0; ri < toRemove.length; ri++) {
        bag.fcurves.remove(toRemove[ri]);
        removedHere++;
      }
    }
    if (removedHere > 0) {
      result.removed += removedHere;
      result.actions.push({ action: act.name, removed: removedHere });
    }
  }
  return result;
}

function sceneRigs(scene) {
  const out = [];
  for (const ob of scene.objects) {
    if (ob.type === "ARMATURE") out.push(ob);
  }
  return out;
}

function resolveRig(scene, selector, allowFallback) {
  const rigs = sceneRigs(scene);
  if (selector !== undefined && selector !== null && selector !== "") {
    if (typeof selector !== "string") {
      return { error: fail("INVALID_ARGUMENT", "rig must be an object name or bk_id string", "") };
    }
    const matches = [];
    for (const r of rigs) {
      if (r.name === selector || (r["bk_id"] !== undefined && r["bk_id"] === selector)) matches.push(r);
    }
    if (matches.length === 0) {
      return { error: fail("RIG_NOT_FOUND", "No armature matches rig " + JSON.stringify(selector), "List armatures with `bk rig inspect`") };
    }
    if (matches.length > 1) {
      return { error: fail("AMBIGUOUS_RIG", "Multiple armatures match rig " + JSON.stringify(selector), "Pass the armature object name") };
    }
    return { rig: matches[0] };
  }
  if (rigs.length === 0) {
    return { error: fail("RIG_NOT_FOUND", "Scene has no armature object", "Run a rig or fixture command first") };
  }
  if (rigs.length > 1 && !allowFallback) {
    return { error: fail("AMBIGUOUS_RIG", "Scene has " + rigs.length + " armatures; pass params.rig", "Use the armature object name or bk_id") };
  }
  return { rig: rigs[0] };
}

function faceBoneList(scene, rigObj) {
  const listed = parseJsonProp(scene["bk_face_bones"], null);
  const out = [];
  const seen = new Set();
  if (Array.isArray(listed)) {
    for (const raw of listed) {
      if (typeof raw !== "string") continue;
      if (rigObj && !rigObj.data.bones.get(raw)) continue;
      if (!seen.has(raw)) {
        seen.add(raw);
        out.push(raw);
      }
    }
    return out;
  }
  if (rigObj) {
    for (const b of rigObj.data.bones) {
      if (b.name.toLowerCase().indexOf("eye") >= 0 && !seen.has(b.name)) {
        seen.add(b.name);
        out.push(b.name);
      }
    }
  }
  return out;
}

function bodyBoneList(scene, rigObj) {
  const listed = parseJsonProp(scene["bk_body_bones"], null);
  const face = new Set(faceBoneList(scene, rigObj));
  const out = [];
  const seen = new Set();
  if (Array.isArray(listed)) {
    for (const raw of listed) {
      if (typeof raw !== "string") continue;
      if (rigObj && !rigObj.data.bones.get(raw)) continue;
      if (face.has(raw)) continue;
      if (!seen.has(raw)) {
        seen.add(raw);
        out.push(raw);
      }
    }
    return out;
  }
  if (rigObj) {
    for (const b of rigObj.data.bones) {
      if (face.has(b.name)) continue;
      if (!seen.has(b.name)) {
        seen.add(b.name);
        out.push(b.name);
      }
    }
  }
  return out;
}

function boneChannelSnapshot(pb) {
  return {
    location: [pb.location[0], pb.location[1], pb.location[2]],
    rotation_mode: pb.rotation_mode,
    rotation_euler: [pb.rotation_euler[0], pb.rotation_euler[1], pb.rotation_euler[2]],
    rotation_quaternion: [pb.rotation_quaternion[0], pb.rotation_quaternion[1], pb.rotation_quaternion[2], pb.rotation_quaternion[3]],
    rotation_axis_angle: [pb.rotation_axis_angle[0], pb.rotation_axis_angle[1], pb.rotation_axis_angle[2], pb.rotation_axis_angle[3]],
    scale: [pb.scale[0], pb.scale[1], pb.scale[2]],
  };
}

function transformPoint(m, v) {
  return [
    m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2] + m[0][3],
    m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2] + m[1][3],
    m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2] + m[2][3],
  ];
}

function findGazeObject(scene, explicitName) {
  if (explicitName !== undefined && explicitName !== null && explicitName !== "") {
    if (typeof explicitName !== "string") return { error: fail("INVALID_ARGUMENT", "gaze target name must be a string", "") };
    const ob = D.objects.get(explicitName);
    if (!ob) return { error: fail("GAZE_TARGET_NOT_FOUND", "No object named " + JSON.stringify(explicitName), "") };
    return { gaze: ob, explicit: true };
  }
  const sceneName = scene["bk_gaze_target"];
  if (typeof sceneName === "string" && sceneName.length) {
    const ob = D.objects.get(sceneName);
    if (ob) return { gaze: ob };
  }
  const matches = [];
  for (const ob of scene.objects) {
    if (ob.type === "EMPTY" && ob.name.indexOf("GazeTarget") === 0) matches.push(ob);
  }
  if (matches.length === 1) return { gaze: matches[0] };
  if (matches.length > 1) {
    return { error: fail("AMBIGUOUS_GAZE_TARGET", "Multiple GazeTarget empties in scene", "Pass params.gaze_target") };
  }
  return { gaze: null };
}

function meshShapeKeyItems(scene) {
  const out = [];
  for (const ob of scene.objects) {
    if (ob.type === "MESH" && ob.data && ob.data.shape_keys) out.push(ob);
  }
  return out;
}

function resolveMesh(scene, selector) {
  if (selector !== undefined && selector !== null && selector !== "") {
    if (typeof selector !== "string") return { error: fail("INVALID_ARGUMENT", "mesh must be a mesh object name or bk_id string", "") };
    const matches = [];
    for (const ob of scene.objects) {
      if (ob.type !== "MESH") continue;
      if (ob.name === selector || (ob["bk_id"] !== undefined && ob["bk_id"] === selector)) matches.push(ob);
    }
    if (matches.length === 0) return { error: fail("MESH_NOT_FOUND", "No mesh matches " + JSON.stringify(selector), "") };
    if (matches.length > 1) return { error: fail("AMBIGUOUS_MESH", "Multiple meshes match " + JSON.stringify(selector), "Pass the mesh object name") };
    if (!matches[0].data || !matches[0].data.shape_keys) {
      return { error: fail("NO_SHAPE_KEYS", "Mesh " + matches[0].name + " has no shape keys", "") };
    }
    return { mesh: matches[0] };
  }
  const withKeys = meshShapeKeyItems(scene);
  if (!withKeys.length) {
    return { error: fail("NO_SHAPE_KEYS", "Scene has no mesh with shape keys", "") };
  }
  if (withKeys.length === 1) return { mesh: withKeys[0] };
  const faceList = parseJsonProp(scene["bk_face_shape_keys"], null);
  if (Array.isArray(faceList)) {
    for (const ob of withKeys) {
      const kd = ob.data.shape_keys;
      let found = false;
      for (const n of faceList) {
        if (kd.key_blocks.get(n)) { found = true; break; }
      }
      if (found) return { mesh: ob };
    }
  }
  return { mesh: withKeys[0] };
}

function validatePoseObject(pose, rigObj, whitelist) {
  if (!pose || typeof pose !== "object" || Array.isArray(pose)) {
    return { error: fail("INVALID_POSE", "params.pose must be a pose object", "") };
  }
  if (!pose.bones || typeof pose.bones !== "object" || Array.isArray(pose.bones)) {
    return { error: fail("INVALID_POSE", "params.pose.bones must be an object keyed by bone name", "") };
  }
  let names = Object.keys(pose.bones);
  if (whitelist !== undefined && whitelist !== null) {
    if (!Array.isArray(whitelist) || whitelist.length === 0) {
      return { error: fail("INVALID_ARGUMENT", "params.bones must be a nonempty array of bone names", "") };
    }
    const chosen = [];
    for (const raw of whitelist) {
      if (typeof raw !== "string" || raw.length === 0) {
        return { error: fail("INVALID_ARGUMENT", "params.bones entries must be bone name strings", "") };
      }
      if (!Object.prototype.hasOwnProperty.call(pose.bones, raw)) {
        return { error: fail("POSE_MISSING_BONE", "Pose has no channel data for bone " + JSON.stringify(raw), "") };
      }
      if (!rigObj.pose.bones.get(raw)) {
        return { error: fail("BONE_NOT_FOUND", "Rig " + rigObj.name + " has no pose bone " + JSON.stringify(raw), "") };
      }
      chosen.push(raw);
    }
    names = chosen;
  }
  if (names.length === 0) {
    return { error: fail("INVALID_POSE", "Pose contains no bones to apply", "") };
  }
  const entries = [];
  for (const name of names) {
    const pb = rigObj.pose.bones.get(name);
    if (!pb) {
      return { error: fail("BONE_NOT_FOUND", "Rig " + rigObj.name + " has no pose bone " + JSON.stringify(name), "") };
    }
    const data = pose.bones[name];
    if (!data || typeof data !== "object" || Array.isArray(data)) {
      return { error: fail("INVALID_POSE", "Pose entry for bone " + name + " must be an object", "") };
    }
    const entry = { name: name, data: data, rotation_mode: null };
    if (data.rotation_mode !== undefined) {
      if (typeof data.rotation_mode !== "string" || VALID_ROTATION_MODES.indexOf(data.rotation_mode) < 0) {
        return { error: fail("INVALID_POSE", "Bone " + name + " has invalid rotation_mode " + String(data.rotation_mode), "Use one of " + VALID_ROTATION_MODES.join(", ")) };
      }
      entry.rotation_mode = data.rotation_mode;
    }
    const checks = [
      ["location", 3],
      ["scale", 3],
      ["rotation_euler", 3],
      ["rotation_quaternion", 4],
      ["rotation_axis_angle", 4],
    ];
    for (const [field, len] of checks) {
      if (data[field] !== undefined) {
        if (!isNumberArray(data[field], len)) {
          return { error: fail("INVALID_POSE", "Bone " + name + " field " + field + " must be " + len + " finite numbers", "") };
        }
      }
    }
    entries.push(entry);
  }
  return { entries: entries };
}

function writeCurveKey(actionObj, idblock, dataPath, index, frame, value, interpolation) {
  const ad = idblock.animation_data ? idblock.animation_data : idblock.animation_data_create();
  ad.action = actionObj;
  if (actionObj.slots && actionObj.slots.length > 0) ad.action_slot = actionObj.slots[0];
  const fc = actionObj.fcurve_ensure_for_datablock(idblock, dataPath, { index: index });
  const pairs = [];
  for (let i = 0; i < fc.keyframe_points.length; i++) {
    const kp = fc.keyframe_points[i];
    if (Math.abs(kp.co[0] - frame) < 1e-6) continue;
    pairs.push([kp.co[0], kp.co[1]]);
  }
  pairs.push([frame, value]);
  pairs.sort(function (a, b) { return a[0] - b[0]; });
  fc.keyframe_points.clear();
  fc.keyframe_points.add(pairs.length);
  for (let i = 0; i < pairs.length; i++) {
    fc.keyframe_points[i].co = [pairs[i][0], pairs[i][1]];
    fc.keyframe_points[i].interpolation = interpolation || "LINEAR";
    if (fc.keyframe_points[i].interpolation === "BEZIER") {
      fc.keyframe_points[i].handle_left_type = "AUTO_CLAMPED";
      fc.keyframe_points[i].handle_right_type = "AUTO_CLAMPED";
    }
  }
  fc.update();
  return fc;
}

function applyPoseEntries(rigObj, entries, mode, frame, scene) {
  const ad = rigObj.animation_data;
  if (mode === "override") {
    if (ad) {
      ad.action = null;
      for (const tr of ad.nla_tracks) tr.mute = true;
    }
  } else if (mode === "keyframe") {
    let targetAction = ad && ad.action ? ad.action : null;
    if (!targetAction) {
      if (!rigObj.animation_data) rigObj.animation_data_create();
      const base = rigObj.name + ".Pose";
      let name = base;
      let n = 2;
      while (D.actions.get(name)) {
        name = base + "." + n;
        n++;
      }
      targetAction = D.actions.new(name);
    }
    targetAction.use_fake_user = true;
    rigObj.animation_data.action = targetAction;
    if (targetAction.slots && targetAction.slots.length > 0) {
      rigObj.animation_data.action_slot = targetAction.slots[0];
    }
    for (const entry of entries) {
      const pb = rigObj.pose.bones.get(entry.name);
      const data = entry.data;
      const path = 'pose.bones["' + entry.name + '"]';
      if (data.location !== undefined) {
        for (let i = 0; i < 3; i++) {
          writeCurveKey(targetAction, rigObj, path + ".location", i, frame, Number(data.location[i]), "LINEAR");
        }
      }
      if (data.scale !== undefined) {
        for (let i = 0; i < 3; i++) {
          writeCurveKey(targetAction, rigObj, path + ".scale", i, frame, Number(data.scale[i]), "LINEAR");
        }
      }
      const modeName = entry.rotation_mode || pb.rotation_mode;
      if (modeName === "QUATERNION") {
        if (data.rotation_quaternion !== undefined) {
          for (let i = 0; i < 4; i++) {
            writeCurveKey(targetAction, rigObj, path + ".rotation_quaternion", i, frame, Number(data.rotation_quaternion[i]), "LINEAR");
          }
        }
      } else {
        if (data.rotation_euler !== undefined) {
          for (let i = 0; i < 3; i++) {
            writeCurveKey(targetAction, rigObj, path + ".rotation_euler", i, frame, Number(data.rotation_euler[i]), "LINEAR");
          }
        }
      }
    }
    if (targetAction.slots && targetAction.slots.length > 0) {
      rigObj.animation_data.action_slot = targetAction.slots[0];
    }
  }
  for (const entry of entries) {
    const pb = rigObj.pose.bones.get(entry.name);
    const data = entry.data;
    if (entry.rotation_mode !== null) pb.rotation_mode = entry.rotation_mode;
    if (data.location !== undefined) pb.location = vec3(data.location);
    if (data.scale !== undefined) pb.scale = vec3(data.scale);
    if (data.rotation_euler !== undefined) pb.rotation_euler = vec3(data.rotation_euler);
    if (data.rotation_quaternion !== undefined) pb.rotation_quaternion = vec4(data.rotation_quaternion);
    if (data.rotation_axis_angle !== undefined) pb.rotation_axis_angle = vec4(data.rotation_axis_angle);
  }
  C.view_layer.update();
}

function capturePose(scene) {
  let rigSel = req.rig;
  if (rigSel === undefined && req.pose && typeof req.pose === "object" && typeof req.pose.rig === "string") {
    rigSel = req.pose.rig;
  }
  const resolved = resolveRig(scene, rigSel, true);
  if (resolved.error) return resolved.error;
  const rigObj = resolved.rig;
  const face = faceBoneList(scene, rigObj);
  const faceSet = new Set(face);
  let bones;
  if (req.bones !== undefined && req.bones !== null) {
    if (!Array.isArray(req.bones) || req.bones.length === 0) {
      return fail("INVALID_ARGUMENT", "params.bones must be a nonempty array of bone names", "");
    }
    bones = [];
    for (const raw of req.bones) {
      if (typeof raw !== "string" || raw.length === 0) {
        return fail("INVALID_ARGUMENT", "params.bones entries must be bone name strings", "");
      }
      if (!rigObj.pose.bones.get(raw)) {
        return fail("BONE_NOT_FOUND", "Rig " + rigObj.name + " has no pose bone " + JSON.stringify(raw), "");
      }
      bones.push(raw);
    }
  } else {
    bones = bodyBoneList(scene, rigObj);
  }
  const outBones = {};
  const excluded = [];
  for (const name of bones) {
    if (faceSet.has(name)) {
      excluded.push(name);
      continue;
    }
    const pb = rigObj.pose.bones.get(name);
    outBones[name] = boneChannelSnapshot(pb);
  }
  return {
    ok: true,
    changed: false,
    action: "capture_pose",
    frame: scene.frame_current,
    pose: {
      rig: rigObj.name,
      bones: outBones,
      face_bones_excluded: face,
    },
  };
}

function applyOrLoadPose(scene, actionName) {
  const pose = req.pose;
  if (!pose || typeof pose !== "object" || Array.isArray(pose)) {
    return fail("INVALID_POSE", "params.pose is required for " + actionName, "Pass a pose object or use library_load");
  }
  let rigSel = req.rig;
  if ((rigSel === undefined || rigSel === null || rigSel === "") && typeof pose.rig === "string") rigSel = pose.rig;
  const resolved = resolveRig(scene, rigSel, false);
  if (resolved.error) return resolved.error;
  const rigObj = resolved.rig;
  const checked = validatePoseObject(pose, rigObj, req.bones);
  if (checked.error) return checked.error;
  let frame = scene.frame_current;
  if (req.frame !== undefined && req.frame !== null) {
    if (!Number.isInteger(req.frame) || req.frame < 1 || req.frame > 1048574) {
      return fail("INVALID_ARGUMENT", "params.frame must be an integer in 1..1048574", "");
    }
    frame = req.frame;
  }
  let mode = req.mode;
  if (req.keyframe === true) mode = "keyframe";
  if (mode === undefined || mode === null) mode = "override";
  if (mode !== "override" && mode !== "keyframe") {
    return fail("INVALID_ARGUMENT", "params.mode must be \"override\" or \"keyframe\"", "");
  }
  const appliedNames = checked.entries.map(function (e) { return e.name; });
  if (frame !== scene.frame_current) scene.frame_set(frame);
  applyPoseEntries(rigObj, checked.entries, mode, frame, scene);
  return {
    ok: true,
    changed: true,
    action: actionName,
    rig: rigObj.name,
    mode: mode,
    applied_bones: appliedNames,
    frame: scene.frame_current,
    animation_suspended: mode === "override",
  };
}

function resetBody(scene) {
  const resolved = resolveRig(scene, req.rig, false);
  if (resolved.error) return resolved.error;
  const rigObj = resolved.rig;
  let bones;
  if (req.bones !== undefined && req.bones !== null) {
    if (!Array.isArray(req.bones) || req.bones.length === 0) {
      return fail("INVALID_ARGUMENT", "params.bones must be a nonempty array of bone names", "");
    }
    bones = [];
    const seen = new Set();
    for (const raw of req.bones) {
      if (typeof raw !== "string" || raw.length === 0) {
        return fail("INVALID_ARGUMENT", "params.bones entries must be bone name strings", "");
      }
      if (!rigObj.pose.bones.get(raw)) {
        return fail("BONE_NOT_FOUND", "Rig " + rigObj.name + " has no pose bone " + JSON.stringify(raw), "");
      }
      if (!seen.has(raw)) {
        seen.add(raw);
        bones.push(raw);
      }
    }
  } else {
    bones = bodyBoneList(scene, rigObj);
  }
  if (!bones.length) {
    return fail("NO_BODY_BONES", "No body bones to reset", "Pass params.bones or set scene[\"bk_body_bones\"]");
  }
  const includeObject = req.include_object === true || req.include_root_motion === true;
  const muteAnimation = req.mute_animation !== false;
  let faceBoneCurvesPresent = false;
  let faceBoneActionName = null;
  let rigActionBefore = null;
  if (rigObj.animation_data && rigObj.animation_data.action) {
    rigActionBefore = rigObj.animation_data.action.name;
  }
  if (muteAnimation && rigObj.animation_data) {
    const ad = rigObj.animation_data;
    const faceSet = faceBoneSet(scene, rigObj);
    const cls = classifyActionCurves(ad.action, faceSet);
    for (const tr of ad.nla_tracks) tr.mute = true;
    if (cls.faceEntries.length > 0) {
      faceBoneCurvesPresent = true;
      if (cls.otherCount > 0) {
        const faceAct = copyFaceCurvesToNewAction(rigObj, ad.action, cls.faceEntries);
        ad.action = faceAct;
        if (faceAct.slots && faceAct.slots.length > 0) ad.action_slot = faceAct.slots[0];
        faceBoneActionName = faceAct.name;
      } else {
        faceBoneActionName = ad.action.name;
        if (ad.action.slots && ad.action.slots.length > 0) ad.action_slot = ad.action.slots[0];
      }
    } else {
      ad.action = null;
    }
  }
  if (includeObject) {
    rigObj.location = [0, 0, 0];
    rigObj.rotation_euler = [0, 0, 0];
    rigObj.rotation_quaternion = [1, 0, 0, 0];
    rigObj.scale = [1, 1, 1];
  }
  for (const name of bones) {
    const pb = rigObj.pose.bones.get(name);
    pb.location = [0, 0, 0];
    pb.rotation_euler = [0, 0, 0];
    pb.rotation_quaternion = [1, 0, 0, 0];
    pb.rotation_axis_angle = [0, 0, 1, 0];
    pb.scale = [1, 1, 1];
  }
  if (faceBoneCurvesPresent) {
    scene.frame_set(scene.frame_current);
    C.view_layer.update();
  } else {
    C.view_layer.update();
  }
  const rigActionAfter = rigObj.animation_data && rigObj.animation_data.action ? rigObj.animation_data.action.name : null;
  const meshes = meshShapeKeyItems(scene);
  const shapeKeyNames = [];
  let shapeKeyCurvesPresent = false;
  let shapeKeyActionName = null;
  let shapeKeyActionBound = false;
  for (const mesh of meshes) {
    const kd = mesh.data.shape_keys;
    for (let i = 1; i < kd.key_blocks.length; i++) {
      const nm = kd.key_blocks[i].name;
      if (shapeKeyNames.indexOf(nm) < 0) shapeKeyNames.push(nm);
    }
    if (kd.animation_data) {
      if (kd.animation_data.action) {
        shapeKeyActionBound = true;
        shapeKeyActionName = kd.animation_data.action.name;
        if (actionCurves(kd.animation_data.action).length > 0) shapeKeyCurvesPresent = true;
      }
      for (const tr of kd.animation_data.nla_tracks) {
        for (const st of tr.strips) {
          if (st.action && actionCurves(st.action).length > 0) shapeKeyCurvesPresent = true;
        }
      }
    }
  }
  const gazeInfo = findGazeObject(scene, null);
  const gazeObj = gazeInfo.gaze || null;
  const gazeActionName = gazeObj && gazeObj.animation_data && gazeObj.animation_data.action ? gazeObj.animation_data.action.name : null;
  return {
    ok: true,
    changed: true,
    action: "reset_body",
    rig: rigObj.name,
    reset_bones: bones,
    included_object: includeObject,
    animation_suspended: muteAnimation,
    preserved: {
      face_shape_keys: shapeKeyNames,
      shape_key_curves_present: shapeKeyCurvesPresent,
      shape_key_action: shapeKeyActionName,
      shape_key_action_bound: shapeKeyActionBound,
      gaze_action: gazeActionName,
      face_bones: faceBoneList(scene, rigObj),
      face_bone_curves_present: faceBoneCurvesPresent,
      face_bone_action: faceBoneActionName,
      rig_action_before: rigActionBefore,
      rig_action_after: rigActionAfter,
    },
  };
}

function resetExpression(scene) {
  if (req.shape_keys !== undefined && req.shape_keys !== null) {
    if (!Array.isArray(req.shape_keys) || req.shape_keys.length === 0) {
      return fail("INVALID_ARGUMENT", "params.shape_keys must be a nonempty array of shape key names", "");
    }
    for (const raw of req.shape_keys) {
      if (typeof raw !== "string" || raw.length === 0) {
        return fail("INVALID_ARGUMENT", "params.shape_keys entries must be strings", "");
      }
    }
  }
  const resetValue = req.value === undefined || req.value === null ? 0 : req.value;
  if (!isFiniteNumber(resetValue)) {
    return fail("INVALID_ARGUMENT", "params.value must be a finite number", "");
  }
  const includeGaze = req.include_gaze !== false;
  if (req.gaze_neutral !== undefined && req.gaze_neutral !== null && !isNumberArray(req.gaze_neutral, 3)) {
    return fail("INVALID_ARGUMENT", "params.gaze_neutral must be 3 finite numbers", "");
  }
  const targets = [];
  if (req.mesh !== undefined && req.mesh !== null) {
    const mr = resolveMesh(scene, req.mesh);
    if (mr.error) return mr.error;
    targets.push(mr.mesh);
  } else {
    const allMeshes = meshShapeKeyItems(scene);
    const sceneKeys = parseJsonProp(scene["bk_face_shape_keys"], null);
    let matched = [];
    if (Array.isArray(sceneKeys) && sceneKeys.length) {
      for (const mesh of allMeshes) {
        const kd = mesh.data.shape_keys;
        let okMesh = false;
        for (const n of sceneKeys) {
          if (kd.key_blocks.get(n)) { okMesh = true; break; }
        }
        if (okMesh) matched.push(mesh);
      }
    }
    if (!matched.length) matched = allMeshes;
    if (!matched.length) {
      return fail("NO_SHAPE_KEYS", "Scene has no mesh with shape keys", "");
    }
    for (const m of matched) targets.push(m);
  }
  const plan = [];
  const allResetNames = [];
  for (const mesh of targets) {
    const kd = mesh.data.shape_keys;
    let names = [];
    if (req.shape_keys !== undefined && req.shape_keys !== null) {
      for (const raw of req.shape_keys) {
        let foundIndex = -1;
        for (let i = 0; i < kd.key_blocks.length; i++) {
          if (kd.key_blocks[i].name === raw) { foundIndex = i; break; }
        }
        if (foundIndex < 0) {
          return fail("SHAPE_KEY_NOT_FOUND", "Mesh " + mesh.name + " has no shape key " + JSON.stringify(raw), "");
        }
        if (foundIndex === 0) {
          return fail("INVALID_SHAPE_KEY", "Refusing to reset Basis shape key on " + mesh.name, "");
        }
        names.push(raw);
      }
    } else {
      const sceneKeys = parseJsonProp(scene["bk_face_shape_keys"], null);
      if (Array.isArray(sceneKeys) && sceneKeys.length) {
        for (const raw of sceneKeys) {
          if (typeof raw !== "string") continue;
          for (let i = 1; i < kd.key_blocks.length; i++) {
            if (kd.key_blocks[i].name === raw) { names.push(raw); break; }
          }
        }
      }
      if (!names.length) {
        for (let i = 1; i < kd.key_blocks.length; i++) names.push(kd.key_blocks[i].name);
      }
    }
    for (const name of names) {
      const kb = kd.key_blocks.get(name);
      if (!kb) {
        return fail("SHAPE_KEY_NOT_FOUND", "Mesh " + mesh.name + " has no shape key " + JSON.stringify(name), "");
      }
      const smin = kb.slider_min !== undefined ? kb.slider_min : 0;
      const smax = kb.slider_max !== undefined ? kb.slider_max : 1;
      if (resetValue < Math.min(smin, smax) || resetValue > Math.max(smin, smax)) {
        return fail("INVALID_VALUE", "Reset value " + resetValue + " is outside shape key " + name + " slider range " + smin + ".." + smax, "");
      }
      if (allResetNames.indexOf(name) < 0) allResetNames.push(name);
    }
    plan.push({ mesh: mesh, names: names });
  }
  const resolvedRig = resolveRig(scene, req.rig, true);
  let rigObj = null;
  if (!resolvedRig.error) rigObj = resolvedRig.rig;
  else if (sceneRigs(scene).length > 0) return resolvedRig.error;
  let gazeObj = null;
  if (includeGaze) {
    const gr = findGazeObject(scene, req.gaze_target);
    if (gr.error) return gr.error;
    gazeObj = gr.gaze;
  }
  let faceNames = [];
  if (rigObj) {
    const fset = faceBoneSet(scene, rigObj);
    for (const n of faceBoneList(scene, rigObj)) faceNames.push(n);
    for (const b of rigObj.data.bones) {
      if (fset.has(b.name) && faceNames.indexOf(b.name) < 0) faceNames.push(b.name);
    }
  }
  for (const mesh of targets) {
    const kd = mesh.data.shape_keys;
    for (const name of plan.find(function (p) { return p.mesh === mesh; }).names) {
      kd.key_blocks.get(name).value = resetValue;
    }
    if (req.keep_curves !== true && kd.animation_data) {
      kd.animation_data.action = null;
      for (const tr of kd.animation_data.nla_tracks) tr.mute = true;
    }
  }
  for (const mesh of targets) {
    const kd = mesh.data.shape_keys;
    for (const name of plan.find(function (p) { return p.mesh === mesh; }).names) {
      kd.key_blocks.get(name).value = resetValue;
    }
  }
  let resetGaze = false;
  let gazeNeutral = null;
  if (gazeObj) {
    if (gazeObj.animation_data) {
      gazeObj.animation_data.action = null;
      for (const tr of gazeObj.animation_data.nla_tracks) tr.mute = true;
    }
    if (req.gaze_neutral !== undefined && req.gaze_neutral !== null) {
      gazeNeutral = vec3(req.gaze_neutral);
    } else {
      gazeNeutral = [0, gazeObj.location[1], gazeObj.location[2]];
    }
    gazeObj.location = gazeNeutral;
    resetGaze = true;
  }
  const resetFaceBones = [];
  let scrubbedFaceCurves = { removed: 0, actions: [] };
  if (rigObj) {
    scrubbedFaceCurves = scrubFaceBoneCurves(rigObj, faceBoneSet(scene, rigObj));
    for (const name of faceNames) {
      const pb = rigObj.pose.bones.get(name);
      if (!pb) continue;
      pb.location = [0, 0, 0];
      pb.rotation_euler = [0, 0, 0];
      pb.rotation_quaternion = [1, 0, 0, 0];
      pb.rotation_axis_angle = [0, 0, 1, 0];
      pb.scale = [1, 1, 1];
      resetFaceBones.push(name);
    }
  }
  C.view_layer.update();
  return {
    ok: true,
    changed: true,
    action: "reset_expression",
    reset_shape_keys: allResetNames,
    reset_gaze: resetGaze,
    gaze_neutral: gazeNeutral,
    reset_face_bones: resetFaceBones,
    scrubbed_face_bone_curves: scrubbedFaceCurves.removed,
    scrubbed_actions: scrubbedFaceCurves.actions,
    value: resetValue,
  };
}

function inspectPose(scene) {
  const resolved = resolveRig(scene, req.rig, true);
  let rigObj = null;
  if (!resolved.error) rigObj = resolved.rig;
  else if (sceneRigs(scene).length > 0) return resolved.error;
  const dg = C.evaluated_depsgraph_get();
  const out = {
    ok: true,
    changed: false,
    action: "inspect",
    frame: scene.frame_current,
    rigs: [],
    body_bones: {},
    face_bones: {},
    shape_keys: {},
    shape_key_actions: {},
    rig_action: { name: null, slot: null, nla_tracks: [] },
    gaze: null,
  };
  for (const r of sceneRigs(scene)) {
    out.rigs.push({ name: r.name, bk_id: r["bk_id"] !== undefined ? r["bk_id"] : null, bone_count: r.data.bones.length });
  }
  if (rigObj) {
    const rEv = rigObj.evaluated_get(dg);
    const rwm = rEv.matrix_world;
    function snap(ob, name) {
      const pb = ob.pose.bones.get(name);
      if (!pb) return null;
      const evpb = rEv.pose.bones.get(name);
      const ch = boneChannelSnapshot(pb);
      const out2 = {
        location: ch.location,
        rotation_mode: ch.rotation_mode,
        rotation_euler: ch.rotation_euler,
        rotation_quaternion: ch.rotation_quaternion,
        scale: ch.scale,
      };
      if (evpb) {
        out2.world_head = transformPoint(rwm, [evpb.head[0], evpb.head[1], evpb.head[2]]);
        out2.world_tail = transformPoint(rwm, [evpb.tail[0], evpb.tail[1], evpb.tail[2]]);
      }
      return out2;
    }
    const face = faceBoneList(scene, rigObj);
    const faceSet = new Set(face);
    const body = bodyBoneList(scene, rigObj);
    for (const name of body) {
      if (faceSet.has(name)) continue;
      const s = snap(rigObj, name);
      if (s) out.body_bones[name] = s;
    }
    for (const name of face) {
      const s = snap(rigObj, name);
      if (s) out.face_bones[name] = s;
    }
    const ad = rigObj.animation_data;
    out.rig_action = {
      name: actionNameOf(ad),
      slot: ad ? slotLabel(ad.action_slot) : null,
      nla_tracks: nlaSummary(ad),
      curve_count: ad && ad.action ? actionCurves(ad.action).length : 0,
    };
  }
  for (const mesh of meshShapeKeyItems(scene)) {
    const kd = mesh.data.shape_keys;
    const ad = kd.animation_data;
    const actName = actionNameOf(ad);
    const actObj = ad && ad.action ? ad.action : null;
    const map = {};
    for (const kb of kd.key_blocks) {
      map[kb.name] = {
        value: kb.value,
        has_action: !!actObj,
        action_name: actName,
        curve_key_count: actObj ? countCurvesForPath(actObj, 'key_blocks["' + kb.name + '"].value') : 0,
      };
    }
    out.shape_keys[mesh.name] = map;
    let nlaCurveCount = 0;
    if (ad) {
      for (const tr of ad.nla_tracks) {
        for (const st of tr.strips) {
          if (st.action) nlaCurveCount += actionCurves(st.action).length;
        }
      }
    }
    out.shape_key_actions[mesh.name] = {
      action: actName,
      slot: ad ? slotLabel(ad.action_slot) : null,
      nla_tracks: nlaSummary(ad),
      nla_curve_count: nlaCurveCount,
    };
  }
  const gr = findGazeObject(scene, null);
  if (gr.gaze) {
    const g = gr.gaze;
    const gad = g.animation_data;
    out.gaze = {
      name: g.name,
      location: [g.location[0], g.location[1], g.location[2]],
      action_name: actionNameOf(gad),
      action_slot: gad ? slotLabel(gad.action_slot) : null,
      nla_tracks: nlaSummary(gad),
    };
  }
  return out;
}

if (action === "inspect") return inspectPose(C.scene);
if (action === "capture_pose") return capturePose(C.scene);
if (action === "apply" || action === "library_load") return applyOrLoadPose(C.scene, action);
if (action === "reset_body") return resetBody(C.scene);
if (action === "reset_expression") return resetExpression(C.scene);
return fail("NOT_IMPLEMENTED", "Pose action is not implemented yet: " + String(action), "");
