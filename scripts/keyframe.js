// Keyframe Phase 4 script for Baku 0.7.5 (Psychoscript, no Python).
// Contract: params.action selects the action. Expected validation failures return
// { ok: false, changed: false, error: { code, message, hint } } BEFORE any scene write.
// Once writing starts, throw on unexpected errors so Baku atomic rollback restores the scene.
// Read-only actions (inspect) run under script.run rollback:true:
// they must not call bpy.ops, ba.* commands, session APIs or write files.
"use strict";

const req = typeof params !== "undefined" && params !== null && typeof params === "object" ? params : {};
const action = req.action;
const scene = C.scene;

function fail(code, message, hint) {
  return {
    ok: false,
    changed: false,
    error: {
      code: code || "INVALID_KEYFRAME",
      message: message || "Invalid request",
      hint: hint || "",
    },
  };
}

const MAX_FRAME = 1048574;
const VALID_CHANNELS = ["rotation_euler", "rotation_quaternion", "location", "scale"];
const CHANNEL_WIDTH = { rotation_euler: 3, rotation_quaternion: 4, location: 3, scale: 3 };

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

let clipsCache = null;
let clipsLoaded = false;

function loadClips() {
  if (!clipsLoaded) {
    clipsLoaded = true;
    const raw = scene["bk_clips"];
    if (raw === undefined || raw === null) {
      clipsCache = null;
    } else {
      const parsed = parseJsonProp(raw, null);
      clipsCache = Array.isArray(parsed) ? parsed : null;
    }
  }
  return clipsCache;
}

function persistClips() {
  if (clipsCache) scene["bk_clips"] = JSON.stringify(clipsCache);
}

function resolveClipInfo(opts) {
  const list = loadClips();
  const out = {
    clips: list,
    clip: null,
    clipIndex: -1,
    name: null,
    isCharacter: false,
    isActive: false,
    frames: null,
    fps: null,
    framesChanged: false,
    fpsChanged: false,
  };
  if (!list) {
    if (opts.clip !== undefined && opts.clip !== null && opts.clip !== "") {
      return { error: fail("CLIP_NOT_FOUND", "Scene has no character bk_clips", "Omit params.clip for a non-character scene") };
    }
    const fps = opts.fps !== undefined && opts.fps !== null ? opts.fps : scene.render.fps;
    if (!Number.isInteger(fps) || fps < 1 || fps > 32767) {
      return { error: fail("INVALID_ARGUMENT", "fps must be an integer in 1..32767", "") };
    }
    let frames = null;
    if (opts.frames !== undefined && opts.frames !== null) {
      frames = opts.frames;
      if (!Number.isInteger(frames) || frames < 1 || frames > MAX_FRAME) {
        return { error: fail("INVALID_ARGUMENT", "frames must be an integer in 1.." + MAX_FRAME, "") };
      }
    }
    out.fps = fps;
    out.frames = frames;
    return out;
  }
  let name = opts.clip;
  if (name === undefined || name === null || name === "") {
    const activeName = scene["bk_active_clip"];
    if (typeof activeName === "string" && activeName.length) name = activeName;
    else name = list[0].name;
  }
  if (typeof name !== "string" || !name.length) {
    return { error: fail("INVALID_ARGUMENT", "clip must be a nonempty string", "") };
  }
  let idx = -1;
  for (let i = 0; i < list.length; i++) {
    if (list[i].name === name) { idx = i; break; }
  }
  if (idx < 0) {
    const names = list.map(function (c) { return c.name; });
    return { error: fail("CLIP_NOT_FOUND", "No character clip named " + JSON.stringify(name), "Available clips: " + names.join(", ")) };
  }
  const clip = list[idx];
  let frames = clip.frames;
  if (opts.frames !== undefined && opts.frames !== null) frames = opts.frames;
  if (!Number.isInteger(frames) || frames < 1 || frames > MAX_FRAME) {
    return { error: fail("INVALID_ARGUMENT", "frames must be an integer in 1.." + MAX_FRAME, "") };
  }
  let fps = clip.fps !== undefined && clip.fps !== null ? clip.fps : scene.render.fps;
  if (opts.fps !== undefined && opts.fps !== null) fps = opts.fps;
  if (!Number.isInteger(fps) || fps < 1 || fps > 32767) {
    return { error: fail("INVALID_ARGUMENT", "fps must be an integer in 1..32767", "") };
  }
  const activeName2 = scene["bk_active_clip"];
  out.clips = list;
  out.clip = clip;
  out.clipIndex = idx;
  out.name = clip.name;
  out.isCharacter = true;
  out.isActive = !activeName2 || activeName2 === clip.name;
  out.frames = frames;
  out.fps = fps;
  out.framesChanged = opts.frames !== undefined && opts.frames !== null && opts.frames !== clip.frames;
  out.fpsChanged = opts.fps !== undefined && opts.fps !== null && opts.fps !== clip.fps;
  return out;
}

function applyClipClock(info) {
  if (!info.isCharacter) return;
  let dirty = false;
  if (info.framesChanged) {
    info.clip.frames = info.frames;
    dirty = true;
    if (info.isActive) {
      scene.frame_start = 1;
      scene.frame_end = info.frames;
      scene.frame_step = 1;
      scene["bk_frames"] = info.frames;
    }
  }
  if (info.fpsChanged) {
    info.clip.fps = info.fps;
    dirty = true;
    if (info.isActive) {
      scene.render.fps = info.fps;
      scene.render.fps_base = 1;
      scene["bk_fps"] = info.fps;
    }
  }
  if (dirty) persistClips();
}

function frameBounds(info) {
  if (info.isCharacter) return { min: 1, max: info.frames, pad: info.frames };
  if (req.frames !== undefined && req.frames !== null) return { min: 1, max: info.frames, pad: info.frames };
  return { min: 1, max: MAX_FRAME, pad: null };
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

function findCurve(act, dataPath, index) {
  const curves = actionCurves(act);
  for (let i = 0; i < curves.length; i++) {
    const fc = curves[i];
    if (fc.data_path === dataPath && fc.array_index === index) return fc;
  }
  return null;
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

function uniqueActionName(base) {
  if (!D.actions.get(base)) return base;
  let n = 2;
  while (D.actions.get(base + "." + n)) n++;
  return base + "." + n;
}

function planClipAction(info, field, owner, fallbackBase) {
  if (info.isCharacter) {
    const clip = info.clip;
    const listed = clip[field];
    if (typeof listed === "string" && listed.length) {
      const act = D.actions.get(listed);
      return { name: listed, action: act || null, create: !act, updateClip: false };
    }
    const base = clip.name + fallbackBase;
    const name = uniqueActionName(base);
    return { name: name, action: null, create: true, updateClip: true };
  }
  const ad = owner.animation_data;
  if (ad && ad.action) {
    return { name: ad.action.name, action: ad.action, create: false, updateClip: false };
  }
  const name = uniqueActionName((owner && owner.name ? owner.name : "Object") + fallbackBase);
  return { name: name, action: null, create: true, updateClip: false };
}

function planGazeAuxAction(info, gazeObj) {
  if (info.isCharacter) {
    const clip = info.clip;
    const auxList = Array.isArray(clip.aux_actions) ? clip.aux_actions : [];
    let matchedIndex = -1;
    for (let i = 0; i < auxList.length; i++) {
      if (auxList[i] && auxList[i].object === gazeObj.name) { matchedIndex = i; break; }
    }
    if (matchedIndex >= 0) {
      const entry = auxList[matchedIndex];
      if (typeof entry.action === "string" && entry.action.length) {
        const act = D.actions.get(entry.action);
        if (act) {
          return { name: entry.action, action: act, create: false, updateClip: false, addAux: false, auxIndex: matchedIndex };
        }
        const name = uniqueActionName(entry.action);
        return { name: name, action: null, create: true, updateClip: true, addAux: false, auxIndex: matchedIndex, oldName: entry.action };
      }
    }
    const base = clip.name + ".Gaze";
    const name = uniqueActionName(base);
    return { name: name, action: null, create: true, updateClip: true, addAux: true, auxIndex: -1 };
  }
  const ad = gazeObj.animation_data;
  if (ad && ad.action) {
    return { name: ad.action.name, action: ad.action, create: false, updateClip: false, addAux: false, auxIndex: -1 };
  }
  const name = uniqueActionName(gazeObj.name + ".Gaze");
  return { name: name, action: null, create: true, updateClip: false, addAux: false, auxIndex: -1 };
}

function ensureAnimData(owner) {
  if (!owner.animation_data) owner.animation_data_create();
  return owner.animation_data;
}

function captureActive(owner) {
  const ad = owner.animation_data;
  return { action: ad ? ad.action : null, slot: ad ? ad.action_slot : null };
}

function restoreActive(owner, snap) {
  const ad = owner.animation_data;
  if (!ad) return;
  ad.action = snap.action ? snap.action : null;
  if (snap.action && snap.slot) ad.action_slot = snap.slot;
}

function ensureMutedStrip(owner, actionObj, trackName, frames) {
  const ad = ensureAnimData(owner);
  for (const tr of ad.nla_tracks) {
    for (const st of tr.strips) {
      if (st.action && st.action.name === actionObj.name) return;
    }
  }
  const tr = ad.nla_tracks.new();
  tr.name = trackName || actionObj.name;
  tr.mute = true;
  const st = tr.strips.new(actionObj.name, 1, actionObj);
  const end = frames && frames >= 2 ? frames : 250;
  st.action_frame_start = 1;
  st.action_frame_end = end;
  st.frame_start = 1;
  st.frame_end = end;
}

function materializeAction(plan) {
  let act = plan.action;
  if (!act) act = D.actions.get(plan.name);
  if (!act) act = D.actions.new(plan.name);
  act.use_fake_user = true;
  return act;
}

function getCurve(actionObj, owner, dataPath, index) {
  const ad = ensureAnimData(owner);
  ad.action = actionObj;
  if (actionObj.slots && actionObj.slots.length > 0) ad.action_slot = actionObj.slots[0];
  const fc = actionObj.fcurve_ensure_for_datablock(owner, dataPath, { index: index });
  actionObj.use_fake_user = true;
  return fc;
}

function readKeyPoints(fc) {
  const out = [];
  for (let i = 0; i < fc.keyframe_points.length; i++) {
    const kp = fc.keyframe_points[i];
    out.push({ frame: kp.co[0], value: kp.co[1], interpolation: kp.interpolation });
  }
  return out;
}

function writeKeyPoints(fc, points) {
  fc.keyframe_points.clear();
  fc.keyframe_points.add(points.length);
  for (let i = 0; i < points.length; i++) {
    const kp = fc.keyframe_points[i];
    kp.co = [points[i].frame, points[i].value];
    const interp = points[i].interpolation || "LINEAR";
    kp.interpolation = interp;
    if (interp === "BEZIER") {
      kp.handle_left_type = "AUTO_CLAMPED";
      kp.handle_right_type = "AUTO_CLAMPED";
    }
  }
  fc.update();
}

function padPoints(points, padFrames) {
  if (!padFrames || padFrames < 1 || points.length === 0) return points;
  const out = points.slice();
  if (out[0].frame > 1) {
    out.unshift({ frame: 1, value: out[0].value, interpolation: out[0].interpolation || "LINEAR" });
  }
  const last = out[out.length - 1];
  if (last.frame < padFrames) {
    out.push({ frame: padFrames, value: last.value, interpolation: last.interpolation || "LINEAR" });
  }
  return out;
}

function writeCurvePoints(actionObj, owner, dataPath, index, frames, values, interpolation, padFrames) {
  const points = [];
  for (let i = 0; i < frames.length; i++) {
    points.push({ frame: frames[i], value: values[i], interpolation: interpolation });
  }
  const padded = padPoints(points, padFrames);
  const fc = getCurve(actionObj, owner, dataPath, index);
  writeKeyPoints(fc, padded);
  return padded.length;
}

function insertCurvePoint(actionObj, owner, dataPath, index, frame, value, interpolation, padFrames) {
  const fc = getCurve(actionObj, owner, dataPath, index);
  const existing = readKeyPoints(fc);
  const kept = [];
  for (let i = 0; i < existing.length; i++) {
    if (Math.abs(existing[i].frame - frame) < 1e-6) continue;
    kept.push(existing[i]);
  }
  kept.push({ frame: frame, value: value, interpolation: interpolation });
  kept.sort(function (a, b) { return a.frame - b.frame; });
  const padded = padPoints(kept, padFrames);
  writeKeyPoints(fc, padded);
  return padded.length;
}

function validateInterpolation(raw, label) {
  if (raw === undefined || raw === null) return { interpolation: "LINEAR" };
  if (raw !== "LINEAR" && raw !== "BEZIER") {
    return { error: fail("INVALID_ARGUMENT", label + " interpolation must be \"LINEAR\" or \"BEZIER\"", "") };
  }
  return { interpolation: raw };
}

function validateFrameList(frames, bounds, label) {
  if (!Array.isArray(frames) || frames.length === 0) {
    return { error: fail("INVALID_KEYFRAME", label + " keys must be a nonempty array", "") };
  }
  let prev = -Infinity;
  const out = [];
  for (let i = 0; i < frames.length; i++) {
    if (!Array.isArray(frames[i]) || frames[i].length !== 2) {
      return { error: fail("INVALID_KEYFRAME", label + " key " + i + " must be [frame, value]", "") };
    }
    const f = frames[i][0];
    if (!Number.isInteger(f) || f < 1 || f > MAX_FRAME) {
      return { error: fail("INVALID_KEYFRAME", label + " key " + i + " frame must be an integer in 1.." + MAX_FRAME, "") };
    }
    if (f < bounds.min || f > bounds.max) {
      return { error: fail("INVALID_KEYFRAME", label + " key frame " + f + " is outside 1.." + bounds.max, "Keep key frames inside the clip range") };
    }
    if (f <= prev) {
      return { error: fail("INVALID_KEYFRAME", label + " keys must have strictly increasing integer frames (got " + f + " after " + prev + ")", "Sort keys and remove duplicate frames") };
    }
    prev = f;
    out.push(f);
  }
  return { frames: out };
}

function nonBasisKeyNames(kd) {
  const names = [];
  for (let i = 1; i < kd.key_blocks.length; i++) names.push(kd.key_blocks[i].name);
  return names;
}

function findKeyBlock(kd, name) {
  for (let i = 0; i < kd.key_blocks.length; i++) {
    if (kd.key_blocks[i].name === name) return { kb: kd.key_blocks[i], index: i };
  }
  return null;
}

function keyRangeError(kd, name) {
  const avail = nonBasisKeyNames(kd).join(", ");
  return fail("SHAPE_KEY_NOT_FOUND", "Shape key " + JSON.stringify(name) + " does not exist", "Available shape keys: " + (avail || "(none)"));
}

function validateShapeValue(kb, name, value) {
  if (!isFiniteNumber(value)) {
    return fail("INVALID_VALUE", "Shape key " + name + " value must be a finite number", "");
  }
  const smin = kb.slider_min !== undefined ? kb.slider_min : 0;
  const smax = kb.slider_max !== undefined ? kb.slider_max : 1;
  const lo = Math.min(smin, smax);
  const hi = Math.max(smin, smax);
  if (value < lo || value > hi) {
    return fail("INVALID_VALUE", "Shape key " + name + " value " + value + " is outside slider range " + smin + ".." + smax, "Use a value within [" + lo + ", " + hi + "]");
  }
  return null;
}

function resolveMeshForKeys(selector) {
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
  const withKeys = [];
  for (const ob of scene.objects) {
    if (ob.type === "MESH" && ob.data && ob.data.shape_keys) withKeys.push(ob);
  }
  if (!withKeys.length) return { error: fail("NO_SHAPE_KEYS", "Scene has no mesh with shape keys", "") };
  if (withKeys.length === 1) return { mesh: withKeys[0] };
  const faceList = parseJsonProp(scene["bk_face_shape_keys"], null);
  if (Array.isArray(faceList)) {
    for (const ob of withKeys) {
      const kd = ob.data.shape_keys;
      for (const n of faceList) {
        if (kd.key_blocks.get(n)) return { mesh: ob };
      }
    }
  }
  return { mesh: withKeys[0] };
}

function resolveRig(selector, allowFallback) {
  const rigs = [];
  for (const ob of scene.objects) {
    if (ob.type === "ARMATURE") rigs.push(ob);
  }
  if (selector !== undefined && selector !== null && selector !== "") {
    if (typeof selector !== "string") return { error: fail("INVALID_ARGUMENT", "rig must be an armature object name or bk_id string", "") };
    const matches = [];
    for (const r of rigs) {
      if (r.name === selector || (r["bk_id"] !== undefined && r["bk_id"] === selector)) matches.push(r);
    }
    if (matches.length === 0) return { error: fail("RIG_NOT_FOUND", "No armature matches rig " + JSON.stringify(selector), "") };
    if (matches.length > 1) return { error: fail("AMBIGUOUS_RIG", "Multiple armatures match rig " + JSON.stringify(selector), "") };
    return { rig: matches[0] };
  }
  if (!rigs.length) return { error: fail("RIG_NOT_FOUND", "Scene has no armature object", "") };
  if (rigs.length > 1 && !allowFallback) return { error: fail("AMBIGUOUS_RIG", "Scene has " + rigs.length + " armatures; pass params.rig", "") };
  return { rig: rigs[0] };
}

function findGazeObject(explicitName) {
  if (explicitName !== undefined && explicitName !== null && explicitName !== "") {
    if (typeof explicitName !== "string") return { error: fail("INVALID_ARGUMENT", "gaze target name must be a string", "") };
    const ob = D.objects.get(explicitName);
    if (!ob) return { error: fail("GAZE_TARGET_NOT_FOUND", "No object named " + JSON.stringify(explicitName), "") };
    return { gaze: ob };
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
  if (matches.length > 1) return { error: fail("AMBIGUOUS_GAZE_TARGET", "Multiple GazeTarget empties in scene", "Pass params.gaze.target") };
  return { gaze: null };
}

function finalizeBinding(owner, actionObj, shouldActivate, snap, info, activateFrames) {
  const ad = ensureAnimData(owner);
  if (shouldActivate) {
    ad.action = actionObj;
    if (actionObj.slots && actionObj.slots.length > 0) ad.action_slot = actionObj.slots[0];
  } else {
    restoreActive(owner, snap);
  }
  if (info.isCharacter) {
    ensureMutedStrip(owner, actionObj, info.name, activateFrames || info.frames);
    const tracks = info.clip.source_tracks ??= [];
    const declared = new Set(tracks.filter(t => t.action === actionObj.name).map(t => t.data_path + ":" + t.array_index));
    for (const { data_path, array_index } of actionCurves(actionObj)) {
      if (!declared.has(data_path + ":" + array_index)) {
        tracks.push({ action: actionObj.name, data_path, array_index });
      }
    }
    persistClips();
  }
}

function validateShapeKeyTracks(rawTracks, mesh, kd, bounds, label) {
  if (!Array.isArray(rawTracks) || rawTracks.length === 0) {
    return { error: fail("INVALID_ARGUMENT", label + " must be a nonempty array", "") };
  }
  const tracks = [];
  for (let ti = 0; ti < rawTracks.length; ti++) {
    const raw = rawTracks[ti];
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      return { error: fail("INVALID_ARGUMENT", label + "[" + ti + "] must be an object", "") };
    }
    if (typeof raw.shape_key !== "string" || !raw.shape_key.length) {
      return { error: fail("INVALID_ARGUMENT", label + "[" + ti + "].shape_key must be a nonempty string", "") };
    }
    const found = findKeyBlock(kd, raw.shape_key);
    if (!found) return { error: keyRangeError(kd, raw.shape_key) };
    if (found.index === 0) {
      return { error: fail("INVALID_SHAPE_KEY", "Cannot key the Basis shape key", "Use a non-Basis shape key name") };
    }
    const interp = validateInterpolation(raw.interpolation, "track " + raw.shape_key);
    if (interp.error) return { error: interp.error };
    const fl = validateFrameList(raw.keys, bounds, "shape key " + raw.shape_key);
    if (fl.error) return { error: fl.error };
    const values = [];
    for (let ki = 0; ki < raw.keys.length; ki++) {
      const v = raw.keys[ki][1];
      const ve = validateShapeValue(found.kb, raw.shape_key, v);
      if (ve) return { error: ve };
      values.push(Number(v));
    }
    tracks.push({ shape_key: raw.shape_key, frames: fl.frames, values: values, interpolation: interp.interpolation });
  }
  return { tracks: tracks };
}

function writeShapeKeyTracks(actionObj, kd, tracks, padFrames) {
  for (let i = 0; i < tracks.length; i++) {
    const t = tracks[i];
    writeCurvePoints(actionObj, kd, 'key_blocks["' + t.shape_key + '"].value', 0, t.frames, t.values, t.interpolation, padFrames);
  }
}

function shapeKeyValues(kd) {
  const out = {};
  for (let i = 1; i < kd.key_blocks.length; i++) {
    const kb = kd.key_blocks[i];
    out[kb.name] = kb.value;
  }
  return out;
}

function doShapeKeys() {
  const info = resolveClipInfo(req);
  if (info.error) return info.error;
  const bounds = frameBounds(info);
  const mr = resolveMeshForKeys(req.mesh);
  if (mr.error) return mr.error;
  const mesh = mr.mesh;
  const kd = mesh.data.shape_keys;

  let directValues = null;
  if (req.shape_keys !== undefined && req.shape_keys !== null) {
    if (typeof req.shape_keys !== "object" || Array.isArray(req.shape_keys)) {
      return fail("INVALID_ARGUMENT", "params.shape_keys must be an object mapping shape key names to values", "");
    }
    directValues = {};
    for (const name of Object.keys(req.shape_keys)) {
      const found = findKeyBlock(kd, name);
      if (!found) return keyRangeError(kd, name);
      if (found.index === 0) return fail("INVALID_SHAPE_KEY", "Cannot set the Basis shape key", "");
      const ve = validateShapeValue(found.kb, name, req.shape_keys[name]);
      if (ve) return ve;
      directValues[name] = Number(req.shape_keys[name]);
    }
  }

  let rawTracks = [];
  if (req.tracks !== undefined && req.tracks !== null && req.keys !== undefined && req.keys !== null) {
    return fail("INVALID_ARGUMENT", "Pass either params.tracks or params.keys, not both", "");
  }
  if (req.tracks !== undefined && req.tracks !== null) {
    rawTracks = req.tracks;
  } else if (req.keys !== undefined && req.keys !== null) {
    if (typeof req.keys !== "object" || Array.isArray(req.keys) || Object.keys(req.keys).length === 0) {
      return fail("INVALID_ARGUMENT", "params.keys must be a nonempty object mapping shape key names to [frame, value] lists", "");
    }
    for (const name of Object.keys(req.keys)) {
      rawTracks.push({ shape_key: name, keys: req.keys[name] });
    }
  }
  if (!rawTracks.length && !directValues) {
    return fail("INVALID_ARGUMENT", "Pass params.shape_keys values or params.tracks / params.keys", "");
  }

  let tracks = [];
  if (rawTracks.length) {
    const tr = validateShapeKeyTracks(rawTracks, mesh, kd, bounds, "tracks");
    if (tr.error) return tr.error;
    tracks = tr.tracks;
  }

  applyClipClock(info);
  let faceObj = null;
  let faceActionName = actionNameOf(kd.animation_data);
  const shouldActivate = !info.isCharacter || info.isActive;
  if (tracks.length) {
    const plan = planClipAction(info, "face_action", kd, ".Face");
    const actionObj = materializeAction(plan);
    faceActionName = actionObj.name;
    if (info.isCharacter) info.clip.face_action = plan.name;
    const snap = captureActive(kd);
    const ad = ensureAnimData(kd);
    ad.action = actionObj;
    if (actionObj.slots && actionObj.slots.length > 0) ad.action_slot = actionObj.slots[0];
    writeShapeKeyTracks(actionObj, kd, tracks, bounds.pad);
    finalizeBinding(kd, actionObj, shouldActivate, snap, info, info.frames);
  }
  const currentFrame = scene.frame_current;
  if (shouldActivate && tracks.length) {
    scene.frame_set(currentFrame);
    C.view_layer.update();
  }
  if (directValues) {
    for (const name of Object.keys(directValues)) {
      kd.key_blocks.get(name).value = directValues[name];
    }
  }
  C.view_layer.update();
  const keyed = [];
  for (let i = 0; i < tracks.length; i++) keyed.push(tracks[i].shape_key);
  if (directValues) {
    for (const name of Object.keys(directValues)) {
      if (keyed.indexOf(name) < 0) keyed.push(name);
    }
  }
  return {
    ok: true,
    changed: true,
    operation: "shape_keys",
    action: faceActionName,
    mesh: mesh.name,
    keyed: keyed,
    values: shapeKeyValues(kd),
    clip: info.isCharacter ? info.name : null,
  };
}

function doBlend() {
  const info = resolveClipInfo(req);
  if (info.error) return info.error;
  const bounds = frameBounds(info);
  const mr = resolveMeshForKeys(req.mesh);
  if (mr.error) return mr.error;
  const mesh = mr.mesh;
  const kd = mesh.data.shape_keys;

  const rawWeights = req.weights !== undefined && req.weights !== null ? req.weights : req.key_weights;
  const hasWeights = rawWeights !== undefined && rawWeights !== null;
  if (hasWeights && (typeof rawWeights !== "object" || Array.isArray(rawWeights))) {
    return fail("INVALID_ARGUMENT", "params.weights must be an object mapping shape key names to numbers", "");
  }
  const weights = {};
  if (hasWeights) {
    for (const name of Object.keys(rawWeights)) {
      const found = findKeyBlock(kd, name);
      if (!found) return keyRangeError(kd, name);
      if (found.index === 0) return fail("INVALID_SHAPE_KEY", "Cannot blend the Basis shape key", "");
      const ve = validateShapeValue(found.kb, name, rawWeights[name]);
      if (ve) return ve;
      weights[name] = Number(rawWeights[name]);
    }
  }

  let extraTracks = [];
  if (req.keys !== undefined && req.keys !== null) {
    if (typeof req.keys !== "object" || Array.isArray(req.keys) || Object.keys(req.keys).length === 0) {
      return fail("INVALID_ARGUMENT", "params.keys must be a nonempty object mapping shape key names to [frame, value] lists", "");
    }
    const rawTracks = [];
    for (const name of Object.keys(req.keys)) rawTracks.push({ shape_key: name, keys: req.keys[name] });
    const tr = validateShapeKeyTracks(rawTracks, mesh, kd, bounds, "keys");
    if (tr.error) return tr.error;
    extraTracks = tr.tracks;
  }
  if (!hasWeights && !extraTracks.length) {
    return fail("INVALID_ARGUMENT", "blend requires params.weights (or params.keys)", "");
  }
  if (hasWeights && Object.keys(weights).length === 0 && !extraTracks.length) {
    return fail("INVALID_ARGUMENT", "params.weights must contain at least one shape key", "");
  }

  const keyframe = req.keyframe === true;
  const interp = validateInterpolation(req.interpolation, "blend");
  if (interp.error) return interp.error;
  const zf = validateInterpolation(req.keyframe_interpolation, "blend");
  if (zf.error) return zf.error;
  const keyInterp = req.keyframe_interpolation !== undefined && req.keyframe_interpolation !== null ? zf.interpolation : interp.interpolation;
  let frame = scene.frame_current;
  if (req.frame !== undefined && req.frame !== null) {
    if (!Number.isInteger(req.frame) || req.frame < 1 || req.frame > MAX_FRAME) {
      return fail("INVALID_ARGUMENT", "params.frame must be an integer in 1.." + MAX_FRAME, "");
    }
    if (req.frame < bounds.min || req.frame > bounds.max) {
      return fail("INVALID_KEYFRAME", "params.frame " + req.frame + " is outside 1.." + bounds.max, "");
    }
    frame = req.frame;
  }
  const zeroOthers = req.zero_others !== false;
  const apply = req.apply !== false;
  if (apply && (typeof req.apply !== "undefined" && typeof req.apply !== "boolean")) {
    return fail("INVALID_ARGUMENT", "params.apply must be a boolean", "");
  }
  const needsAction = keyframe || extraTracks.length > 0;
  const weightNames = Object.keys(weights);
  const keepNames = new Set(weightNames);
  for (const t of extraTracks) keepNames.add(t.shape_key);

  if (req.frame !== undefined && req.frame !== null && req.frame !== scene.frame_current) {
    scene.frame_set(frame);
  }
  applyClipClock(info);
  let faceActionName = actionNameOf(kd.animation_data);
  const shouldActivate = !info.isCharacter || info.isActive;
  if (needsAction) {
    const plan = planClipAction(info, "face_action", kd, ".Face");
    const actionObj = materializeAction(plan);
    faceActionName = actionObj.name;
    if (info.isCharacter) info.clip.face_action = plan.name;
    const snap = captureActive(kd);
    const ad = ensureAnimData(kd);
    ad.action = actionObj;
    if (actionObj.slots && actionObj.slots.length > 0) ad.action_slot = actionObj.slots[0];
    if (extraTracks.length) writeShapeKeyTracks(actionObj, kd, extraTracks, bounds.pad);
    if (keyframe) {
      for (let i = 0; i < weightNames.length; i++) {
        const name = weightNames[i];
        insertCurvePoint(actionObj, kd, 'key_blocks["' + name + '"].value', 0, frame, weights[name], keyInterp, bounds.pad);
      }
    }
    finalizeBinding(kd, actionObj, shouldActivate, snap, info, info.frames);
    if (shouldActivate) {
      scene.frame_set(scene.frame_current);
      C.view_layer.update();
    }
  }
  const zeroed = [];
  if (apply) {
    for (let i = 1; i < kd.key_blocks.length; i++) {
      const kb = kd.key_blocks[i];
      if (Object.prototype.hasOwnProperty.call(weights, kb.name)) {
        kb.value = weights[kb.name];
      } else if (zeroOthers && !keepNames.has(kb.name)) {
        kb.value = 0;
        zeroed.push(kb.name);
      }
    }
  }
  C.view_layer.update();
  return {
    ok: true,
    changed: true,
    operation: "blend",
    action: faceActionName,
    mesh: mesh.name,
    weights: shapeKeyValues(kd),
    applied_weights: weights,
    keyed: weightNames,
    zeroed: zeroed,
    frame: scene.frame_current,
    clip: info.isCharacter ? info.name : null,
  };
}

function validateGazeSpec(raw, bounds, label) {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return { error: fail("INVALID_ARGUMENT", label + " must be an object", "") };
  }
  const interp = validateInterpolation(raw.interpolation, label);
  if (interp.error) return { error: interp.error };
  if (raw.keys !== undefined && raw.x_keys !== undefined) {
    return { error: fail("INVALID_ARGUMENT", label + " takes either keys or x_keys, not both", "") };
  }
  if (raw.keys !== undefined) {
    const fl = validateFrameList(raw.keys, bounds, label + ".keys");
    if (fl.error) return { error: fl.error };
    const frames = fl.frames;
    let kind = null;
    let axisIndex = null;
    const vecs = [];
    for (let i = 0; i < raw.keys.length; i++) {
      const val = raw.keys[i][1];
      if (typeof val === "number") {
        if (kind === null) kind = "scalar";
        if (kind !== "scalar") return { error: fail("INVALID_KEYFRAME", label + ".keys values must all be [x,y,z] vectors or all scalars", "") };
        if (!isFiniteNumber(val)) return { error: fail("INVALID_VALUE", label + ".keys[" + i + "] value must be finite", "") };
        vecs.push([val]);
      } else if (Array.isArray(val) && val.length === 3) {
        if (kind === null) kind = "vector";
        if (kind !== "vector") return { error: fail("INVALID_KEYFRAME", label + ".keys values must all be [x,y,z] vectors or all scalars", "") };
        if (!isNumberArray(val, 3)) return { error: fail("INVALID_VALUE", label + ".keys[" + i + "] value must be 3 finite numbers", "") };
        vecs.push([Number(val[0]), Number(val[1]), Number(val[2])]);
      } else {
        return { error: fail("INVALID_KEYFRAME", label + ".keys[" + i + "] value must be [x,y,z] or a number", "") };
      }
    }
    if (kind === "scalar") {
      let axis = raw.axis;
      if (typeof axis === "string") {
        const up = axis.toUpperCase();
        if (up === "X") axisIndex = 0;
        else if (up === "Y") axisIndex = 1;
        else if (up === "Z") axisIndex = 2;
        else return { error: fail("INVALID_ARGUMENT", label + ".axis must be X, Y or Z", "") };
      } else if (axis === undefined || axis === null) {
        return { error: fail("INVALID_ARGUMENT", label + " scalar keys require axis \"X\", \"Y\" or \"Z\"", "") };
      } else if (Number.isInteger(axis) && axis >= 0 && axis <= 2) {
        axisIndex = axis;
      } else {
        return { error: fail("INVALID_ARGUMENT", label + ".axis must be X, Y or Z", "") };
      }
      const values = [];
      for (const v of vecs) values.push(v[0]);
      return { error: null, kind: "scalar", frames: frames, axisIndex: axisIndex, values: values, interpolation: interp.interpolation };
    }
    return { error: null, kind: "vector", frames: frames, values: vecs, interpolation: interp.interpolation };
  }
  if (raw.x_keys !== undefined) {
    if (!raw.x_keys || typeof raw.x_keys !== "object" || Array.isArray(raw.x_keys)) {
      return { error: fail("INVALID_ARGUMENT", label + ".x_keys must be an object with x/y/z key lists", "") };
    }
    const axes = [];
    const keyMap = { x: 0, y: 1, z: 2, "0": 0, "1": 1, "2": 2, X: 0, Y: 1, Z: 2 };
    for (const key of Object.keys(raw.x_keys)) {
      if (!Object.prototype.hasOwnProperty.call(keyMap, key)) {
        return { error: fail("INVALID_ARGUMENT", label + ".x_keys only accepts x, y and z axes", "") };
      }
      const axisIndex = keyMap[key];
      const fl = validateFrameList(raw.x_keys[key], bounds, label + ".x_keys." + key);
      if (fl.error) return { error: fl.error };
      const values = [];
      for (let i = 0; i < raw.x_keys[key].length; i++) {
        const v = raw.x_keys[key][i][1];
        if (!isFiniteNumber(v)) return { error: fail("INVALID_VALUE", label + ".x_keys." + key + "[" + i + "] value must be finite", "") };
        values.push(Number(v));
      }
      let dup = false;
      for (const a of axes) if (a.axisIndex === axisIndex) dup = true;
      if (dup) return { error: fail("INVALID_ARGUMENT", label + ".x_keys repeats axis " + key, "") };
      axes.push({ axisIndex: axisIndex, frames: fl.frames, values: values });
    }
    if (!axes.length) return { error: fail("INVALID_ARGUMENT", label + ".x_keys must contain at least one axis", "") };
    return { error: null, kind: "axes", axes: axes, interpolation: interp.interpolation };
  }
  return { error: fail("INVALID_ARGUMENT", label + " requires keys or x_keys", "") };
}

function validateMouthSpec(raw, mesh, kd, bounds) {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return { error: fail("INVALID_ARGUMENT", "params.mouth must be an object", "") };
  }
  const shapeName = raw.shape_key === undefined || raw.shape_key === null ? "MouthOpen" : raw.shape_key;
  if (typeof shapeName !== "string" || !shapeName.length) {
    return { error: fail("INVALID_ARGUMENT", "mouth.shape_key must be a nonempty string", "") };
  }
  const found = findKeyBlock(kd, shapeName);
  if (!found) return { error: keyRangeError(kd, shapeName) };
  if (found.index === 0) return { error: fail("INVALID_SHAPE_KEY", "Cannot key the Basis shape key", "") };
  const interp = validateInterpolation(raw.interpolation, "mouth");
  if (interp.error) return { error: interp.error };
  const fl = validateFrameList(raw.keys, bounds, "mouth " + shapeName);
  if (fl.error) return { error: fl.error };
  const values = [];
  for (let i = 0; i < raw.keys.length; i++) {
    const v = raw.keys[i][1];
    const ve = validateShapeValue(found.kb, shapeName, v);
    if (ve) return { error: ve };
    values.push(Number(v));
  }
  return {
    error: null,
    shape_key: shapeName,
    frames: fl.frames,
    values: values,
    interpolation: interp.interpolation,
  };
}

function doGazeMouth() {
  const info = resolveClipInfo(req);
  if (info.error) return info.error;
  const bounds = frameBounds(info);
  const gazeRaw = req.gaze;
  const mouthRaw = req.mouth;
  if (gazeRaw === undefined && mouthRaw === undefined) {
    return fail("INVALID_ARGUMENT", "gaze_mouth requires params.gaze and/or params.mouth", "");
  }
  const plan = { gaze: null, mouth: null };

  if (gazeRaw !== undefined && gazeRaw !== null) {
    if (typeof gazeRaw !== "object" || Array.isArray(gazeRaw)) {
      return fail("INVALID_ARGUMENT", "params.gaze must be an object", "");
    }
    const gv = validateGazeSpec(gazeRaw, bounds, "gaze");
    if (gv.error) return gv.error;
    if (typeof gazeRaw.bone === "string" && gazeRaw.bone.length) {
      const rr = resolveRig(req.rig, false);
      if (rr.error) return rr.error;
      const rigObj = rr.rig;
      if (!rigObj.pose.bones.get(gazeRaw.bone)) {
        return fail("BONE_NOT_FOUND", "Rig " + rigObj.name + " has no pose bone " + JSON.stringify(gazeRaw.bone), "");
      }
      const boneTracks = [];
      if (gv.kind === "vector") {
        for (let ax = 0; ax < 3; ax++) {
          const vals = [];
          for (const v of gv.values) vals.push(v[ax]);
          boneTracks.push({ bone: gazeRaw.bone, channel: "rotation_euler", index: ax, frames: gv.frames, values: vals, interpolation: gv.interpolation });
        }
      } else if (gv.kind === "scalar") {
        const vals = gv.values.slice();
        boneTracks.push({ bone: gazeRaw.bone, channel: "rotation_euler", index: gv.axisIndex, frames: gv.frames, values: vals, interpolation: gv.interpolation });
      } else {
        for (const a of gv.axes) {
          boneTracks.push({ bone: gazeRaw.bone, channel: "rotation_euler", index: a.axisIndex, frames: a.frames, values: a.values, interpolation: gv.interpolation });
        }
      }
      plan.gaze = { mode: "bone", rig: rigObj, tracks: boneTracks, frames: gv.frames };
    } else {
      const gr = findGazeObject(gazeRaw.target);
      if (gr.error) return gr.error;
      if (!gr.gaze) return fail("GAZE_TARGET_NOT_FOUND", "No gaze target empty found", "Pass params.gaze.target or set scene[\"bk_gaze_target\"]");
      const gazeObj = gr.gaze;
      plan.gaze = { mode: "object", target: gazeObj, spec: gv, raw: gazeRaw };
      plan.gaze.actionPlan = planGazeAuxAction(info, gazeObj);
    }
  }

  if (mouthRaw !== undefined && mouthRaw !== null) {
    const mr = resolveMeshForKeys(req.mesh);
    if (mr.error) return mr.error;
    const mesh = mr.mesh;
    const kd = mesh.data.shape_keys;
    const mv = validateMouthSpec(mouthRaw, mesh, kd, bounds);
    if (mv.error) return mv.error;
    plan.mouth = { mesh: mesh, kd: kd, spec: mv, actionPlan: planClipAction(info, "face_action", kd, ".Face") };
  }

  // Validation complete; start writing.
  applyClipClock(info);
  let gazeActionName = null;
  let gazeTargetName = null;
  let gazeKeyCount = 0;
  let anyActivated = false;
  const currentFrame = scene.frame_current;
  let shouldFrameSet = false;

  if (plan.gaze) {
    if (plan.gaze.mode === "object") {
      const target = plan.gaze.target;
      const gPlan = plan.gaze.actionPlan;
      const actionObj = materializeAction(gPlan);
      gazeActionName = actionObj.name;
      gazeTargetName = target.name;
      if (info.isCharacter) {
        const clip = info.clip;
        if (!Array.isArray(clip.aux_actions)) clip.aux_actions = [];
        if (gPlan.addAux || gPlan.auxIndex < 0) {
          clip.aux_actions.push({ object: target.name, action: gPlan.name });
        } else if (clip.aux_actions[gPlan.auxIndex]) {
          clip.aux_actions[gPlan.auxIndex].action = gPlan.name;
        } else {
          clip.aux_actions.push({ object: target.name, action: gPlan.name });
        }
      }
      const shouldActivate = !info.isCharacter || info.isActive;
      const snap = captureActive(target);
      const ad = ensureAnimData(target);
      ad.action = actionObj;
      if (actionObj.slots && actionObj.slots.length > 0) ad.action_slot = actionObj.slots[0];
      const spec = plan.gaze.spec;
      if (spec.kind === "vector") {
        for (let ax = 0; ax < 3; ax++) {
          const vals = [];
          for (const v of spec.values) vals.push(v[ax]);
          writeCurvePoints(actionObj, target, "location", ax, spec.frames, vals, spec.interpolation, bounds.pad);
        }
        gazeKeyCount = spec.frames.length;
      } else if (spec.kind === "scalar") {
        writeCurvePoints(actionObj, target, "location", spec.axisIndex, spec.frames, spec.values, spec.interpolation, bounds.pad);
        gazeKeyCount = spec.frames.length;
      } else {
        for (const a of spec.axes) {
          writeCurvePoints(actionObj, target, "location", a.axisIndex, a.frames, a.values, spec.interpolation, bounds.pad);
          gazeKeyCount += a.frames.length;
        }
      }
      finalizeBinding(target, actionObj, shouldActivate, snap, info, info.frames);
      if (shouldActivate) { shouldFrameSet = true; anyActivated = true; }
    } else {
      const rigObj = plan.gaze.rig;
      const bPlan = planClipAction(info, "bone_action", rigObj, ".Body");
      const actionObj = materializeAction(bPlan);
      gazeActionName = actionObj.name;
      gazeTargetName = plan.gaze.tracks.length ? plan.gaze.tracks[0].bone : null;
      if (info.isCharacter) info.clip.bone_action = bPlan.name;
      const shouldActivate = !info.isCharacter || info.isActive;
      const snap = captureActive(rigObj);
      const ad = ensureAnimData(rigObj);
      ad.action = actionObj;
      if (actionObj.slots && actionObj.slots.length > 0) ad.action_slot = actionObj.slots[0];
      for (const tr of plan.gaze.tracks) {
        const pb = rigObj.pose.bones.get(tr.bone);
        if (pb) pb.rotation_mode = "XYZ";
        writeCurvePoints(actionObj, rigObj, 'pose.bones["' + tr.bone + '"].' + tr.channel, tr.index, tr.frames, tr.values, tr.interpolation, bounds.pad);
        gazeKeyCount += tr.frames.length;
      }
      finalizeBinding(rigObj, actionObj, shouldActivate, snap, info, info.frames);
      if (shouldActivate) { shouldFrameSet = true; anyActivated = true; }
    }
  }

  let mouthActionName = null;
  let mouthShapeKey = null;
  let mouthKeyCount = 0;
  if (plan.mouth) {
    const mesh = plan.mouth.mesh;
    const kd = plan.mouth.kd;
    const spec = plan.mouth.spec;
    const mPlan = plan.mouth.actionPlan;
    const actionObj = materializeAction(mPlan);
    mouthActionName = actionObj.name;
    mouthShapeKey = spec.shape_key;
    if (info.isCharacter) info.clip.face_action = mPlan.name;
    const shouldActivate = !info.isCharacter || info.isActive;
    const snap = captureActive(kd);
    const ad = ensureAnimData(kd);
    ad.action = actionObj;
    if (actionObj.slots && actionObj.slots.length > 0) ad.action_slot = actionObj.slots[0];
    writeCurvePoints(actionObj, kd, 'key_blocks["' + spec.shape_key + '"].value', 0, spec.frames, spec.values, spec.interpolation, bounds.pad);
    mouthKeyCount = spec.frames.length;
    finalizeBinding(kd, actionObj, shouldActivate, snap, info, info.frames);
    if (shouldActivate) { shouldFrameSet = true; anyActivated = true; }
  }

  if (shouldFrameSet) {
    scene.frame_set(currentFrame);
    C.view_layer.update();
  }
  return {
    ok: true,
    changed: true,
    operation: "gaze_mouth",
    action: "gaze_mouth",
    gaze_action: gazeActionName,
    mouth_action: mouthActionName,
    mouth_shape_key: mouthShapeKey,
    gaze_target: gazeTargetName,
    gaze_keys: gazeKeyCount,
    mouth_keys: mouthKeyCount,
    clip: info.isCharacter ? info.name : null,
    activated: anyActivated,
  };
}

function validateBoneTracks(rawTracks, rigObj, bounds) {
  if (!Array.isArray(rawTracks) || rawTracks.length === 0) {
    return { error: fail("INVALID_ARGUMENT", "tracks must be a nonempty array", "") };
  }
  const tracks = [];
  for (let ti = 0; ti < rawTracks.length; ti++) {
    const raw = rawTracks[ti];
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      return { error: fail("INVALID_ARGUMENT", "tracks[" + ti + "] must be an object", "") };
    }
    if (typeof raw.bone !== "string" || !raw.bone.length) {
      return { error: fail("INVALID_ARGUMENT", "tracks[" + ti + "].bone must be a nonempty string", "") };
    }
    if (!rigObj.pose.bones.get(raw.bone)) {
      return { error: fail("BONE_NOT_FOUND", "Rig " + rigObj.name + " has no pose bone " + JSON.stringify(raw.bone), "") };
    }
    const channel = raw.channel === undefined || raw.channel === null ? "rotation_euler" : raw.channel;
    if (VALID_CHANNELS.indexOf(channel) < 0) {
      return { error: fail("INVALID_ARGUMENT", "tracks[" + ti + "].channel must be one of " + VALID_CHANNELS.join(", "), "") };
    }
    const width = CHANNEL_WIDTH[channel];
    let index = raw.index === undefined || raw.index === null ? 0 : raw.index;
    if (!Number.isInteger(index) || index < 0 || index >= width) {
      return { error: fail("INVALID_ARGUMENT", "tracks[" + ti + "].index must be an integer in 0.." + (width - 1) + " for " + channel, "") };
    }
    const interp = validateInterpolation(raw.interpolation, "track " + raw.bone);
    if (interp.error) return { error: interp.error };
    const fl = validateFrameList(raw.keys, bounds, raw.bone + "." + channel);
    if (fl.error) return { error: fl.error };
    const values = [];
    for (let i = 0; i < raw.keys.length; i++) {
      const v = raw.keys[i][1];
      if (!isFiniteNumber(v)) {
        return { error: fail("INVALID_VALUE", "tracks[" + ti + "] key " + i + " value must be a finite number", "") };
      }
      values.push(Number(v));
    }
    tracks.push({ bone: raw.bone, channel: channel, index: index, frames: fl.frames, values: values, interpolation: interp.interpolation });
  }
  return { tracks: tracks };
}

function doBones() {
  const info = resolveClipInfo(req);
  if (info.error) return info.error;
  const bounds = frameBounds(info);
  const rr = resolveRig(req.rig, false);
  if (rr.error) return rr.error;
  const rigObj = rr.rig;
  const validated = validateBoneTracks(req.tracks, rigObj, bounds);
  if (validated.error) return validated.error;
  const tracks = validated.tracks;
  applyClipClock(info);
  const plan = planClipAction(info, "bone_action", rigObj, ".Body");
  const actionObj = materializeAction(plan);
  if (info.isCharacter) info.clip.bone_action = plan.name;
  const shouldActivate = !info.isCharacter || info.isActive;
  const snap = captureActive(rigObj);
  const ad = ensureAnimData(rigObj);
  ad.action = actionObj;
  if (actionObj.slots && actionObj.slots.length > 0) ad.action_slot = actionObj.slots[0];
  for (const tr of tracks) {
    const pb = rigObj.pose.bones.get(tr.bone);
    if (tr.channel === "rotation_euler") pb.rotation_mode = "XYZ";
    else if (tr.channel === "rotation_quaternion") pb.rotation_mode = "QUATERNION";
    writeCurvePoints(actionObj, rigObj, 'pose.bones["' + tr.bone + '"].' + tr.channel, tr.index, tr.frames, tr.values, tr.interpolation, bounds.pad);
  }
  finalizeBinding(rigObj, actionObj, shouldActivate, snap, info, info.frames);
  if (shouldActivate) {
    scene.frame_set(scene.frame_current);
    C.view_layer.update();
  }
  return {
    ok: true,
    changed: true,
    operation: "bones",
    action: actionObj.name,
    rig: rigObj.name,
    tracks_written: tracks.length,
    clip: info.isCharacter ? info.name : null,
  };
}

function curveSummary(fc, sampleFrames) {
  let first = null;
  let last = null;
  const n = fc.keyframe_points.length;
  for (let i = 0; i < n; i++) {
    const f = fc.keyframe_points[i].co[0];
    if (first === null || f < first) first = f;
    if (last === null || f > last) last = f;
  }
  const entry = {
    data_path: fc.data_path,
    array_index: fc.array_index,
    key_count: n,
    first_frame: first,
    last_frame: last,
  };
  if (sampleFrames) {
    const vals = [];
    for (let i = 0; i < sampleFrames.length; i++) vals.push(fc.evaluate(sampleFrames[i]));
    entry.values_at_sample_frames = vals;
    entry.values_at_frames = vals;
  }
  return entry;
}

function doInspect() {
  const info = resolveClipInfo(req);
  if (info.error) return info.error;
  let sampleFrames = null;
  if (req.sample_frames !== undefined && req.sample_frames !== null) {
    if (!Array.isArray(req.sample_frames) || req.sample_frames.length === 0) {
      return fail("INVALID_ARGUMENT", "params.sample_frames must be a nonempty array of numbers", "");
    }
    sampleFrames = [];
    for (const raw of req.sample_frames) {
      if (!isFiniteNumber(raw)) return fail("INVALID_ARGUMENT", "params.sample_frames entries must be finite numbers", "");
      sampleFrames.push(Number(raw));
    }
  }
  let requestedMeshName = null;
  if (req.mesh !== undefined && req.mesh !== null) {
    const mr = resolveMeshForKeys(req.mesh);
    if (mr.error) return mr.error;
    requestedMeshName = mr.mesh.name;
  }
  const out = {
    ok: true,
    changed: false,
    action: "inspect",
    frame: scene.frame_current,
    clip: info.isCharacter
      ? { name: info.name, active: scene["bk_active_clip"] !== undefined ? scene["bk_active_clip"] : null, frames: info.frames, fps: info.fps, is_active: info.isActive }
      : { name: null, active: null, frames: null, fps: info.fps, is_active: false },
    mesh: requestedMeshName,
    sample_frames: sampleFrames,
    shape_keys: {},
    gaze: null,
    rigs: [],
    actions: {},
  };
  for (const ob of scene.objects) {
    if (ob.type !== "MESH" || !ob.data || !ob.data.shape_keys) continue;
    if (requestedMeshName && ob.name !== requestedMeshName) continue;
    const kd = ob.data.shape_keys;
    const ad = kd.animation_data;
    const act = ad ? ad.action : null;
    const keys = {};
    for (const kb of kd.key_blocks) {
      keys[kb.name] = {
        value: kb.value,
        slider_min: kb.slider_min !== undefined ? kb.slider_min : 0,
        slider_max: kb.slider_max !== undefined ? kb.slider_max : 1,
      };
    }
    const curves = [];
    if (act) {
      for (const fc of actionCurves(act)) curves.push(curveSummary(fc, sampleFrames));
    }
    out.shape_keys[ob.name] = {
      action: act ? act.name : null,
      action_slot: ad ? slotLabel(ad.action_slot) : null,
      nla_tracks: nlaSummary(ad),
      keys: keys,
      curves: curves,
    };
  }
  const gr = findGazeObject(req.gaze_target);
  if (gr.error) {
    if (req.gaze_target !== undefined && req.gaze_target !== null) return gr.error;
  } else if (gr.gaze) {
    const g = gr.gaze;
    const gad = g.animation_data;
    const act = gad ? gad.action : null;
    const curves = [];
    if (act) {
      for (const fc of actionCurves(act)) curves.push(curveSummary(fc, sampleFrames));
    }
    out.gaze = {
      name: g.name,
      location: [g.location[0], g.location[1], g.location[2]],
      action: act ? act.name : null,
      action_name: act ? act.name : null,
      action_slot: gad ? slotLabel(gad.action_slot) : null,
      nla_tracks: nlaSummary(gad),
      curves: curves,
    };
  }
  for (const ob of scene.objects) {
    if (ob.type !== "ARMATURE") continue;
    const ad = ob.animation_data;
    const act = ad ? ad.action : null;
    let boneCurveCount = 0;
    let objectCurveCount = 0;
    if (act) {
      for (const fc of actionCurves(act)) {
        if (fc.data_path.indexOf("pose.bones[") === 0) boneCurveCount++;
        else objectCurveCount++;
      }
    }
    out.rigs.push({
      name: ob.name,
      bone_action: act ? act.name : null,
      action_name: act ? act.name : null,
      action_slot: ad ? slotLabel(ad.action_slot) : null,
      nla_tracks: nlaSummary(ad),
      bone_curve_count: boneCurveCount,
      object_curve_count: objectCurveCount,
    });
  }
  for (const act of D.actions) {
    if (!act) continue;
    let n = 0;
    let shapeCurves = 0;
    let gazeLocationCurves = 0;
    for (const fc of actionCurves(act)) {
      n++;
      if (fc.data_path.indexOf("key_blocks[") === 0) shapeCurves++;
      if (fc.data_path === "location") gazeLocationCurves++;
    }
    out.actions[act.name] = {
      curve_count: n,
      shape_key_curve_count: shapeCurves,
      location_curve_count: gazeLocationCurves,
      use_fake_user: !!act.use_fake_user,
    };
  }
  return out;
}

if (action === "inspect") return doInspect();
if (action === "shape_keys") return doShapeKeys();
if (action === "blend") return doBlend();
if (action === "gaze_mouth") return doGazeMouth();
if (action === "bones") return doBones();
return fail("NOT_IMPLEMENTED", "Keyframe action is not implemented yet: " + String(action), "");
