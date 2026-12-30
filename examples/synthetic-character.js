// Minimal synthetic biped fixture for Phase 4 rigging, skinning, pose/facial,
// clip and animation-delivery tests. NOT a character generator (Phase 5 is out of scope).
// Run on an empty metric scene: bk run examples/synthetic-character.js [--set leg_scale=1.2] [--set name_suffix=B]
"use strict";

const req = typeof params !== "undefined" && params !== null ? params : {};
const allowed = ["leg_scale", "name_suffix", "fps"];
for (const k of Object.keys(req)) {
  if (!allowed.includes(k)) throw new Error("synthetic-character: unknown parameter " + k);
}
const legScale = req.leg_scale === undefined ? 1.0 : Number(req.leg_scale);
const suffix = req.name_suffix === undefined ? "" : String(req.name_suffix);
const fps = req.fps === undefined ? 24 : Number(req.fps);
if (!Number.isFinite(legScale) || legScale < 0.7 || legScale > 1.4) {
  throw new Error("synthetic-character: leg_scale must be in 0.7..1.4");
}
if (!/^[A-Za-z0-9]{0,8}$/.test(suffix)) throw new Error("synthetic-character: name_suffix must be alphanumeric (max 8)");
if (!Number.isInteger(fps) || fps < 1 || fps > 120) throw new Error("synthetic-character: fps must be integer in 1..120");
const scene = C.scene;
if (scene.unit_settings.system !== "METRIC") scene.unit_settings.system = "METRIC";
if (Math.abs(scene.unit_settings.scale_length - 1) > 1e-9) scene.unit_settings.scale_length = 1;
if (scene.objects.length !== 0) throw new Error("synthetic-character: requires an empty scene (run `bk session reset` first)");

const rigName = "SynthRig" + suffix;
const meshName = "SynthBody" + suffix;
const gazeName = "GazeTarget" + suffix;

const zHip = 0.90 * legScale;
const zWaist = zHip + 0.10;
const zChest = zHip + 0.25;
const zShoulder = zHip + 0.45;
const zNeck = zShoulder + 0.08;
const zHeadTop = zNeck + 0.22;
const zEye = zNeck + 0.12;
const kneeZ = (zHip + 0.12) * 0.5;

const boneDefs = [
  { name: "root", head: [0, 0, 0], tail: [0, 0, 0.1], parent: null },
  { name: "hips", head: [0, 0, zHip], tail: [0, 0, zWaist], parent: "root" },
  { name: "spine", head: [0, 0, zWaist], tail: [0, 0, zChest], parent: "hips" },
  { name: "chest", head: [0, 0, zChest], tail: [0, 0, zShoulder], parent: "spine" },
  { name: "neck", head: [0, 0, zShoulder], tail: [0, 0, zNeck], parent: "chest" },
  { name: "head", head: [0, 0, zNeck], tail: [0, 0, zHeadTop], parent: "neck" },
  { name: "eye.L", head: [0.04, -0.07, zEye], tail: [0.04, -0.12, zEye], parent: "head" },
  { name: "eye.R", head: [-0.04, -0.07, zEye], tail: [-0.04, -0.12, zEye], parent: "head" },
];
for (const side of ["L", "R"]) {
  const s = side === "L" ? 1 : -1;
  boneDefs.push(
    { name: `upper_arm.${side}`, head: [s * 0.18, 0, zShoulder], tail: [s * 0.48, 0, zShoulder], parent: "chest" },
    { name: `forearm.${side}`, head: [s * 0.48, 0, zShoulder], tail: [s * 0.76, 0, zShoulder], parent: `upper_arm.${side}` },
    { name: `hand.${side}`, head: [s * 0.76, 0, zShoulder], tail: [s * 0.86, 0, zShoulder], parent: `forearm.${side}` },
    { name: `thigh.${side}`, head: [s * 0.10, 0, zHip], tail: [s * 0.10, 0, kneeZ], parent: "hips" },
    { name: `shin.${side}`, head: [s * 0.10, 0, kneeZ], tail: [s * 0.10, 0, 0.12], parent: `thigh.${side}` },
    { name: `foot.${side}`, head: [s * 0.10, 0, 0.12], tail: [s * 0.10, -0.16, 0.03], parent: `shin.${side}` },
  );
}
const faceBoneNames = ["eye.L", "eye.R"];
const bodyBoneNames = boneDefs.map(b => b.name).filter(n => !faceBoneNames.includes(n));

const armData = D.armatures.new("SynthArmData" + suffix);
const rig = D.objects.new(rigName, armData);
scene.collection.objects.link(rig);
rig["bk_id"] = "baku-kit/fixtures/v1/character-rig" + (suffix ? "/" + suffix.toLowerCase() : "");
C.view_layer.objects.active = rig;
rig.select_set(true);
bpy.ops.object.mode_set({ mode: "EDIT" });
for (const b of boneDefs) {
  const eb = armData.edit_bones.new(b.name);
  eb.head = b.head;
  eb.tail = b.tail;
  eb.roll = 0;
  if (b.parent) eb.parent = armData.edit_bones.get(b.parent);
}
bpy.ops.object.mode_set({ mode: "OBJECT" });
rig.select_set(false);

const verts = [];
const faces = [];
const weights = [];
function pushVert(p, w) {
  const idx = verts.length;
  verts.push(p);
  weights.push(w || {});
  return idx;
}
function addTubeZ(cx, cy, z0, z1, rx, ry, nRings, weightAt) {
  const n = 8;
  const rings = [];
  for (let r = 0; r < nRings; r++) {
    const t = nRings === 1 ? 0 : r / (nRings - 1);
    const z = z0 + (z1 - z0) * t;
    const ring = [];
    for (let k = 0; k < n; k++) {
      const a = (2 * Math.PI * k) / n;
      ring.push(pushVert([cx + rx * Math.cos(a), cy + ry * Math.sin(a), z], weightAt(z, k)));
    }
    rings.push(ring);
  }
  for (let r = 0; r < nRings - 1; r++) {
    for (let k = 0; k < n; k++) {
      const k2 = (k + 1) % n;
      faces.push([rings[r][k], rings[r][k2], rings[r + 1][k2], rings[r + 1][k]]);
    }
  }
  faces.push(rings[0].slice().reverse());
  faces.push(rings[nRings - 1].slice());
}
function addTubeX(x0, x1, cy, cz, radius, nRings, weightAt) {
  const n = 8;
  const rings = [];
  for (let r = 0; r < nRings; r++) {
    const t = nRings === 1 ? 0 : r / (nRings - 1);
    const x = x0 + (x1 - x0) * t;
    const ring = [];
    for (let k = 0; k < n; k++) {
      const a = (2 * Math.PI * k) / n;
      ring.push(pushVert([x, cy + radius * Math.cos(a), cz + radius * Math.sin(a)], weightAt(x, k)));
    }
    rings.push(ring);
  }
  for (let r = 0; r < nRings - 1; r++) {
    for (let k = 0; k < n; k++) {
      const k2 = (k + 1) % n;
      faces.push([rings[r][k], rings[r][k2], rings[r + 1][k2], rings[r + 1][k]]);
    }
  }
  faces.push(rings[0].slice().reverse());
  faces.push(rings[nRings - 1].slice());
}
function addQuad(p0, p1, p2, p3, w) {
  const i0 = pushVert(p0, w);
  const i1 = pushVert(p1, w);
  const i2 = pushVert(p2, w);
  const i3 = pushVert(p3, w);
  faces.push([i0, i1, i2, i3]);
  return [i0, i1, i2, i3];
}
function blend2(a, b, t) {
  const out = {};
  if (1 - t > 1e-6) out[a] = 1 - t;
  if (t > 1e-6) out[b] = t;
  return out;
}

// Torso
addTubeZ(0, 0, zHip - 0.03, zShoulder, 0.12, 0.075, 6, (z) => {
  if (z < zWaist) return blend2("hips", "spine", Math.min(1, Math.max(0, (z - zHip) / (zWaist - zHip))));
  return blend2("spine", "chest", Math.min(1, Math.max(0, (z - zWaist) / (zShoulder - zWaist))));
});
// Neck and head
addTubeZ(0, 0, zShoulder, zHeadTop - 0.02, 0.06, 0.06, 5, (z) =>
  blend2("neck", "head", Math.min(1, Math.max(0, (z - zShoulder) / Math.max(0.01, zNeck - zShoulder)))));
// Limbs
for (const side of ["L", "R"]) {
  const s = side === "L" ? 1 : -1;
  addTubeX(s * 0.17, s * 0.86, 0, zShoulder, 0.034, 12, (x) => {
    const ax = Math.abs(x);
    if (ax < 0.48) return blend2(`upper_arm.${side}`, `forearm.${side}`, Math.min(1, Math.max(0, (ax - 0.38) / 0.2)));
    return blend2(`forearm.${side}`, `hand.${side}`, Math.min(1, Math.max(0, (ax - 0.66) / 0.2)));
  });
  addTubeZ(s * 0.10, 0, 0.03, zHip, 0.044, 0.044, 12, (z) => {
    if (z < 0.12) return { [`foot.${side}`]: 1.0 };
    if (z < kneeZ) return blend2(`shin.${side}`, `thigh.${side}`, Math.min(1, Math.max(0, (z - (kneeZ - 0.1)) / 0.2)));
    return { [`thigh.${side}`]: 1.0 };
  });
}

// Facial feature patches (disjoint vertex sets so linear shape-key blending is exact):
// Smile corners (2 quads), MouthOpen jaw (1 quad), Blink eyelids (2 quads).
const smileIdx = [];
for (const sx of [-1, 1]) {
  const cx = sx * 0.03, cz = zNeck + 0.05;
  const quad = addQuad(
    [cx - 0.008, -0.078, cz - 0.005], [cx + 0.008, -0.078, cz - 0.005],
    [cx + 0.008, -0.078, cz + 0.005], [cx - 0.008, -0.078, cz + 0.005],
    { head: 1.0 },
  );
  for (const vi of quad) smileIdx.push(vi);
}
const jawQuad = addQuad(
  [-0.015, -0.08, zNeck + 0.03], [0.015, -0.08, zNeck + 0.03],
  [0.015, -0.08, zNeck + 0.04], [-0.015, -0.08, zNeck + 0.04],
  { head: 1.0 },
);
const blinkIdx = [];
for (const ex of [-0.04, 0.04]) {
  const quad = addQuad(
    [ex - 0.012, -0.076, zEye + 0.014], [ex + 0.012, -0.076, zEye + 0.014],
    [ex + 0.012, -0.076, zEye + 0.024], [ex - 0.012, -0.076, zEye + 0.024],
    { head: 1.0 },
  );
  for (const vi of quad) blinkIdx.push(vi);
}
const eyeLMids = addQuad([0.025, -0.078, zEye - 0.006], [0.055, -0.078, zEye - 0.006], [0.055, -0.078, zEye + 0.006], [0.025, -0.078, zEye + 0.006], { "eye.L": 1.0 });
const eyeRMids = addQuad([-0.055, -0.078, zEye - 0.006], [-0.025, -0.078, zEye - 0.006], [-0.025, -0.078, zEye + 0.006], [-0.055, -0.078, zEye + 0.006], { "eye.R": 1.0 });

const me = D.meshes.new("SynthBodyMesh" + suffix);
me.from_pydata(verts, [], faces);
const body = D.objects.new(meshName, me);
scene.collection.objects.link(body);
body["bk_id"] = "baku-kit/fixtures/v1/character-body" + (suffix ? "/" + suffix.toLowerCase() : "");

const groupNames = Array.from(new Set(boneDefs.map(b => b.name)));
const groups = new Map();
for (const name of groupNames) groups.set(name, body.vertex_groups.new({ name }));
for (let vi = 0; vi < weights.length; vi++) {
  for (const [bn, w] of Object.entries(weights[vi])) {
    if (w > 1e-6) groups.get(bn).add({ index: [vi], weight: w, type: "REPLACE" });
  }
}

const mat = D.materials.new("SynthBodyMat" + suffix);
mat.use_nodes = true;
const bsdf = mat.node_tree.nodes.get("Principled BSDF");
if (bsdf) {
  bsdf.inputs["Base Color"].default_value = [0.32, 0.52, 0.68, 1.0];
  bsdf.inputs["Roughness"].default_value = 0.65;
}
mat.diffuse_color = [0.32, 0.52, 0.68, 1.0];
me.materials.append(mat);

const armMod = body.modifiers.new("Armature", "ARMATURE");
armMod.object = rig;
body.parent = rig;

// Shape keys: Basis + Smile, MouthOpen, Blink with disjoint displacements
body.shape_key_add({ name: "Basis" });
const keysData = me.shape_keys;
function newShape(name) {
  const sk = body.shape_key_add({ name });
  sk.value = 0.0;
  return sk;
}
const skSmile = newShape("Smile");
for (const vi of smileIdx) {
  const co = skSmile.data[vi].co;
  const sign = co[0] >= 0 ? 1 : -1;
  skSmile.data[vi].co = [co[0] + sign * 0.006, co[1], co[2] + 0.025];
}
const skJaw = newShape("MouthOpen");
for (const vi of jawQuad) {
  const co = skJaw.data[vi].co;
  skJaw.data[vi].co = [co[0], co[1] - 0.004, co[2] - 0.03];
}
const skBlink = newShape("Blink");
for (const vi of blinkIdx) {
  const co = skBlink.data[vi].co;
  skBlink.data[vi].co = [co[0], co[1], co[2] - 0.012];
}
void eyeLMids; void eyeRMids;

// Gaze target object and DAMPED_TRACK constraints on eye bones
const gaze = D.objects.new(gazeName, null);
scene.collection.objects.link(gaze);
gaze["bk_id"] = "baku-kit/fixtures/v1/gaze-target" + (suffix ? "/" + suffix.toLowerCase() : "");
const gazeNeutral = [0, -0.8, zEye];
gaze.location = gazeNeutral;
for (const bn of faceBoneNames) {
  const pb = rig.pose.bones.get(bn);
  const dt = pb.constraints.new("DAMPED_TRACK");
  dt.target = gaze;
  dt.track_axis = "TRACK_Y";
}

// Keyframe helper: ensure curve spans 1..frames, LINEAR or BEZIER
function keyCurve(action, idblock, path, index, pairs, interpolation) {
  const fc = action.fcurve_ensure_for_datablock(idblock, path, { index });
  fc.keyframe_points.add(pairs.length);
  for (let i = 0; i < pairs.length; i++) {
    const kp = fc.keyframe_points[i];
    kp.co = [pairs[i][0], pairs[i][1]];
    kp.interpolation = interpolation || "LINEAR";
    if (kp.interpolation === "BEZIER") kp.handle_left_type = kp.handle_right_type = "AUTO_CLAMPED";
  }
  fc.update();
}

for (const pb of rig.pose.bones) {
  pb.rotation_mode = "XYZ";
  pb.rotation_euler = [0, 0, 0];
  pb.location = [0, 0, 0];
  pb.scale = [1, 1, 1];
}

const bodyLocs = bodyBoneNames.map(bn => `pose.bones["${bn}"].rotation_euler`);

// Walk: 25 frames (24-frame cycle) at fps, local pose at frame 25 == frame 1; root travel via rig.location Y.
function buildWalk() {
  const frames = 25;
  rig.animation_data_create();
  keysData.animation_data_create();
  gaze.animation_data_create();

  const bodyAct = D.actions.new("Walk.Body");
  bodyAct.use_fake_user = true;
  rig.animation_data.action = bodyAct;
  if (bodyAct.slots.length) rig.animation_data.action_slot = bodyAct.slots[0];

  const eulerTracks = {
    "thigh.L": f => [0.45 * Math.sin(2 * Math.PI * (f - 1) / 24), 0, 0],
    "shin.L": f => [0.35 * (1 + Math.cos(2 * Math.PI * (f - 1) / 24 - 0.6)) * 0.5 + 0.05, 0, 0],
    "foot.L": f => [-0.12 * Math.sin(2 * Math.PI * (f - 1) / 24), 0, 0],
    "thigh.R": f => [-0.45 * Math.sin(2 * Math.PI * (f - 1) / 24), 0, 0],
    "shin.R": f => [0.35 * (1 + Math.cos(2 * Math.PI * (f - 1) / 24 + Math.PI - 0.6)) * 0.5 + 0.05, 0, 0],
    "foot.R": f => [0.12 * Math.sin(2 * Math.PI * (f - 1) / 24), 0, 0],
    "upper_arm.L": f => [-0.38 * Math.sin(2 * Math.PI * (f - 1) / 24), 0, 0],
    "forearm.L": f => [0.25 + 0.1 * Math.sin(2 * Math.PI * (f - 1) / 24), 0, 0],
    "upper_arm.R": f => [0.38 * Math.sin(2 * Math.PI * (f - 1) / 24), 0, 0],
    "forearm.R": f => [0.25 - 0.1 * Math.sin(2 * Math.PI * (f - 1) / 24), 0, 0],
    "spine": f => [0.04, 0.03 * Math.sin(2 * Math.PI * (f - 1) / 24), 0.03 * Math.cos(2 * Math.PI * (f - 1) / 24)],
  };
  const keyFrames = [1, 4, 7, 10, 13, 16, 19, 22, 25];
  for (const [bn, fn] of Object.entries(eulerTracks)) {
    for (let ax = 0; ax < 3; ax++) {
      const pairs = keyFrames.map(f => [f, fn(f)[ax]]);
      keyCurve(bodyAct, rig, `pose.bones["${bn}"].rotation_euler`, ax, pairs, "BEZIER");
    }
  }
  // Object-level root travel along world Y: from 0 to -0.8 m over 24 frames.
  keyCurve(bodyAct, rig, "location", 0, [[1, 0], [25, 0]], "LINEAR");
  keyCurve(bodyAct, rig, "location", 1, [[1, 0], [25, -0.8]], "LINEAR");
  keyCurve(bodyAct, rig, "location", 2, [[1, 0], [25, 0]], "LINEAR");

  const faceAct = D.actions.new("Walk.Face");
  faceAct.use_fake_user = true;
  keysData.animation_data.action = faceAct;
  if (faceAct.slots.length) keysData.animation_data.action_slot = faceAct.slots[0];
  keyCurve(faceAct, keysData, 'key_blocks["Smile"].value', 0, [[1, 0.15], [7, 0.65], [13, 0.2], [19, 0.75], [25, 0.15]], "LINEAR");
  keyCurve(faceAct, keysData, 'key_blocks["MouthOpen"].value', 0, [[1, 0.0], [13, 0.45], [25, 0.0]], "LINEAR");

  const gazeAct = D.actions.new("Walk.Gaze");
  gazeAct.use_fake_user = true;
  gaze.animation_data.action = gazeAct;
  if (gazeAct.slots.length) gaze.animation_data.action_slot = gazeAct.slots[0];
  keyCurve(gazeAct, gaze, "location", 0, [[1, -0.12], [13, 0.12], [25, -0.12]], "BEZIER");
  keyCurve(gazeAct, gaze, "location", 1, [[1, gazeNeutral[1]], [25, gazeNeutral[1]]], "LINEAR");
  keyCurve(gazeAct, gaze, "location", 2, [[1, gazeNeutral[2]], [25, gazeNeutral[2]]], "LINEAR");

  rig.animation_data.action = null;
  keysData.animation_data.action = null;
  gaze.animation_data.action = null;
  return {
    name: "Walk", bone_action: bodyAct.name, face_action: faceAct.name,
    aux_actions: [{ object: gaze.name, action: gazeAct.name }], fps, frames,
  };
}

function buildWave() {
  const frames = 17;
  const bodyAct = D.actions.new("Wave.Body");
  bodyAct.use_fake_user = true;
  rig.animation_data.action = bodyAct;
  if (bodyAct.slots.length) rig.animation_data.action_slot = bodyAct.slots[0];
  for (let ax = 0; ax < 3; ax++) {
    keyCurve(bodyAct, rig, 'pose.bones["upper_arm.R"].rotation_euler', ax,
      ax === 2 ? [[1, 0.0], [5, 1.1], [9, 0.9], [13, 1.1], [17, 0.0]] : [[1, 0], [17, 0]], "BEZIER");
    keyCurve(bodyAct, rig, 'pose.bones["forearm.R"].rotation_euler', ax,
      ax === 0 ? [[1, 0.1], [9, 0.5], [17, 0.1]] : [[1, 0], [17, 0]], "BEZIER");
  }
  keyCurve(bodyAct, rig, "location", 0, [[1, 0], [17, 0]], "LINEAR");
  keyCurve(bodyAct, rig, "location", 1, [[1, 0], [17, 0]], "LINEAR");
  keyCurve(bodyAct, rig, "location", 2, [[1, 0], [17, 0]], "LINEAR");

  const faceAct = D.actions.new("Wave.Face");
  faceAct.use_fake_user = true;
  keysData.animation_data.action = faceAct;
  if (faceAct.slots.length) keysData.animation_data.action_slot = faceAct.slots[0];
  keyCurve(faceAct, keysData, 'key_blocks["Smile"].value', 0, [[1, 0.5], [9, 1.0], [17, 0.5]], "LINEAR");
  keyCurve(faceAct, keysData, 'key_blocks["MouthOpen"].value', 0, [[1, 0.1], [9, 0.35], [17, 0.1]], "LINEAR");

  const gazeAct = D.actions.new("Wave.Gaze");
  gazeAct.use_fake_user = true;
  gaze.animation_data.action = gazeAct;
  if (gazeAct.slots.length) gaze.animation_data.action_slot = gazeAct.slots[0];
  keyCurve(gazeAct, gaze, "location", 0, [[1, 0.1], [17, 0.1]], "LINEAR");
  keyCurve(gazeAct, gaze, "location", 1, [[1, gazeNeutral[1]], [17, gazeNeutral[1]]], "LINEAR");
  keyCurve(gazeAct, gaze, "location", 2, [[1, gazeNeutral[2]], [17, gazeNeutral[2]]], "LINEAR");

  rig.animation_data.action = null;
  keysData.animation_data.action = null;
  gaze.animation_data.action = null;
  return {
    name: "Wave", bone_action: bodyAct.name, face_action: faceAct.name,
    aux_actions: [{ object: gaze.name, action: gazeAct.name }], fps, frames,
  };
}

const clips = [buildWalk(), buildWave()];

// Park every clip action into a muted NLA track for durable storage and library lookup.
for (const c of clips) {
  c.source_tracks = [];
  for (const name of [c.bone_action, c.face_action, c.aux_actions[0].action]) {
    const act = D.actions.get(name);
    for (const fc of act.layers[0].strips[0].channelbag(act.slots[0]).fcurves) {
      c.source_tracks.push({ action: name, data_path: fc.data_path, array_index: fc.array_index });
    }
  }
  const adR = rig.animation_data;
  const tb = adR.nla_tracks.new();
  tb.name = c.name;
  tb.mute = true;
  const sb = tb.strips.new(c.bone_action, 1, D.actions.get(c.bone_action));
  sb.action_frame_start = 1; sb.action_frame_end = c.frames;
  sb.frame_start = 1; sb.frame_end = c.frames;

  const adK = keysData.animation_data;
  const tf = adK.nla_tracks.new();
  tf.name = c.name;
  tf.mute = true;
  const sf = tf.strips.new(c.face_action, 1, D.actions.get(c.face_action));
  sf.action_frame_start = 1; sf.action_frame_end = c.frames;
  sf.frame_start = 1; sf.frame_end = c.frames;

  const adG = gaze.animation_data;
  const tg = adG.nla_tracks.new();
  tg.name = c.name;
  tg.mute = true;
  const sg = tg.strips.new(c.aux_actions[0].action, 1, D.actions.get(c.aux_actions[0].action));
  sg.action_frame_start = 1; sg.action_frame_end = c.frames;
  sg.frame_start = 1; sg.frame_end = c.frames;
}

// Activate Walk cleanly via active actions (all NLA tracks muted).
for (const ad of [rig.animation_data, keysData.animation_data, gaze.animation_data]) {
  for (const tr of ad.nla_tracks) tr.mute = true;
  ad.action = null;
}
const first = clips[0];
const walkBody = D.actions.get(first.bone_action);
const walkFace = D.actions.get(first.face_action);
const walkGaze = D.actions.get(first.aux_actions[0].action);
rig.animation_data.action = walkBody;
if (walkBody.slots.length) rig.animation_data.action_slot = walkBody.slots[0];
keysData.animation_data.action = walkFace;
if (walkFace.slots.length) keysData.animation_data.action_slot = walkFace.slots[0];
gaze.animation_data.action = walkGaze;
if (walkGaze.slots.length) gaze.animation_data.action_slot = walkGaze.slots[0];

scene.render.fps = fps;
scene.render.fps_base = 1;
scene.render.frame_map_old = scene.render.frame_map_new;
scene.frame_start = 1;
scene.frame_end = first.frames;
scene.frame_step = 1;
scene["bk_clip_kind"] = "character";
scene["bk_fps"] = fps;
scene["bk_frames"] = first.frames;
scene["bk_active_clip"] = first.name;
scene["bk_clips"] = JSON.stringify(clips);
scene["bk_bones"] = JSON.stringify(boneDefs.map(b => {
  const db = armData.bones.get(b.name);
  return {
    name: db.name, parent: db.parent ? db.parent.name : null,
    head: Array.from(db.head_local), tail: Array.from(db.tail_local), length: db.length,
  };
}));
scene["bk_face_shape_keys"] = JSON.stringify(["Smile", "MouthOpen", "Blink"]);
scene["bk_face_bones"] = JSON.stringify(faceBoneNames);
scene["bk_body_bones"] = JSON.stringify(bodyBoneNames);
scene["bk_gaze_target"] = gaze.name;

// Reset bone local values to zero before evaluating first frame so action curves drive cleanly.
for (const pb of rig.pose.bones) {
  pb.rotation_euler = [0, 0, 0];
  pb.location = [0, 0, 0];
  pb.scale = [1, 1, 1];
}
scene.frame_set(1);
C.view_layer.update();

return {
  ok: true,
  rig: rig.name,
  rig_id: rig["bk_id"],
  mesh: body.name,
  mesh_id: body["bk_id"],
  gaze: gaze.name,
  bones: bodyBoneNames.length + faceBoneNames.length,
  body_bones: bodyBoneNames,
  face_bones: faceBoneNames,
  face_shape_keys: ["Smile", "MouthOpen", "Blink"],
  vertices: me.vertices.length,
  fps,
  clips: clips.map(c => ({ name: c.name, frames: c.frames, fps: c.fps, bone_action: c.bone_action, face_action: c.face_action })),
};
