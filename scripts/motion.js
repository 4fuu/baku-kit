// Replace one mechanical clip. Hinges use world pivots and degrees; rails use metres.
"use strict";

const scene = C.scene;
const objects = Array.from(scene.objects);
const axes = ["X", "Y", "Z"];
const previous = new Map();
const used = new Set();

function check(valid, message) {
  if (!valid) throw new Error(message);
}

function fields(value, allowed, label) {
  check(value && typeof value === "object" && !Array.isArray(value), `Expected an object for ${label}`);
  for (const key of Object.keys(value)) check(allowed.includes(key), `Unknown ${label} field: ${key}`);
}

function vector(value, size) {
  return Array.isArray(value) && value.length === size && value.every(n => Number.isFinite(n) && Number.isFinite(Math.fround(n)));
}

function readRig(rig) {
  const message = `Cannot replace modified motion rig: ${rig.name}`;
  const { pivot, axis, members } = JSON.parse(rig["bk_motion"]);
  const data = rig.animation_data;
  const action = data && data.action;
  check(rig.type === "EMPTY" && !rig.parent && rig.users_scene.length === 1 && vector(pivot, 3) && axes.includes(axis), message);
  check(action && action["bk_motion"] === rig.name && action.users === 1 && !data.drivers.length && !data.nla_tracks.length, message);
  check(action.layers.length === 1 && action.slots.length === 1 && action.layers[0].strips.length === 1, message);
  const bags = action.layers[0].strips[0].channelbags;
  check(bags.length === 1 && bags[0].fcurves.length === 1 && rig.constraints.length === 1, message);
  const curve = bags[0].fcurves[0];
  const hinge = rig.constraints[0].type === "LIMIT_ROTATION";
  check((hinge || rig.constraints[0].type === "LIMIT_LOCATION") && curve.data_path === (hinge ? "rotation_euler" : "location") &&
    curve.array_index === axes.indexOf(axis) && !curve.modifiers.length, message);
  const children = Array.from(rig.children);
  check(children.length === members.length && children.every(o => members.includes(o.name) && objects.includes(o)), message);
  previous.set(rig.name, { rig, action, children, pivot, primary: members[0], path: hinge ? "rotation" : "translation" });
}

function resolve(id) {
  check(typeof id === "string" && id.trim(), "Expected a nonempty part ID or name");
  const matches = objects.filter(o => o["bk_id"] === id || o.name === id);
  check(matches.length === 1, `Missing or ambiguous part: ${id}`);
  const o = matches[0];
  check(!used.has(o.name), `Repeated part or follower: ${id}`);
  used.add(o.name);
  return o;
}

function plan(track, i) {
  const label = `tracks[${i}]`;
  fields(track, ["part", "kind", "axis", "pivot", "limits", "keys", "followers", "interpolation"], label);
  const { part, kind, axis, pivot, limits, keys, followers = [], interpolation = "LINEAR" } = track;
  const hinge = kind === "hinge";
  check(hinge || kind === "rail", `${label}: expected hinge or rail`);
  check(axes.includes(axis), `${label}: expected axis X, Y or Z`);
  check(hinge ? vector(pivot, 3) : pivot === undefined, `${label}: only hinges require a world pivot [x,y,z]`);
  check(vector(limits, 2) && limits[0] < limits[1], `${label}: expected increasing limits`);
  check(!hinge || (limits[0] >= -180 && limits[1] <= 180), `${label}: hinge limits must be within -180..180 degrees`);
  check(["LINEAR", "BEZIER"].includes(interpolation), `${label}: expected LINEAR or BEZIER`);
  check(Array.isArray(keys) && keys.length >= 2, `${label}: expected at least two [frame,value] keys`);
  let last = 0;
  for (const key of keys) {
    check(vector(key, 2) && Number.isInteger(key[0]) && last < key[0] && key[0] <= params.frames,
      `${label}: expected increasing integer key frames in 1..${params.frames}`);
    check(key[1] >= limits[0] && key[1] <= limits[1], `${label}: frame ${key[0]} exceeds limits`);
    last = key[0];
  }
  check(Array.isArray(followers), `${label}: expected a followers array`);
  return { hinge, axis, pivot: pivot || [0, 0, 0], limits, keys, interpolation, children: [part, ...followers].map(resolve) };
}

function preflight() {
  fields(params, ["fps", "frames", "tracks"], "clip");
  check(scene.unit_settings.system === "METRIC" && scene.unit_settings.scale_length === 1, "Use a metric scene with one unit per metre");
  check(scene.render.frame_map_old === scene.render.frame_map_new, "Disable scene time remapping before applying motion");
  check(Number.isInteger(params.fps) && params.fps >= 1 && params.fps <= 32767, "Expected integer fps in 1..32767");
  check(Number.isInteger(params.frames) && params.frames >= 2 && params.frames <= 1048574, "Expected integer frames in 2..1048574");
  check(Array.isArray(params.tracks) && params.tracks.length, "Expected a nonempty tracks array");
  for (const o of objects) if (o["bk_motion"] != null) readRig(o);
  if (previous.size || scene["bk_tracks"] != null) {
    const tracks = JSON.parse(scene["bk_tracks"]);
    check(Array.isArray(tracks) && tracks.length === previous.size && new Set(tracks.map(t => t.name)).size === previous.size &&
      tracks.every(t => previous.has(t.name) && previous.get(t.name).path === t.path), "Existing tracks do not match motion rigs");
  }
  const plans = params.tracks.map(plan);
  const occupied = new Set();
  for (const o of D.objects) {
    occupied.add(o.name);
    if (!previous.has(o.name)) occupied.add(o["bk_id"]);
  }
  for (const track of plans) {
    const part = track.children[0];
    const old = part.parent && previous.get(part.parent.name);
    const prior = old && old.primary === part.name && old.rig["bk_id"];
    if (typeof prior === "string" && prior && !occupied.has(prior)) {
      track.id = prior;
      occupied.add(prior);
    }
  }
  for (const track of plans) {
    if (track.id) continue;
    const part = track.children[0];
    const base = `baku-kit/motion/v1/${part["bk_id"] || part.name}`;
    track.id = base;
    for (let i = 1; occupied.has(track.id); i++) track.id = `${base}/${i}`;
    occupied.add(track.id);
  }
  for (const o of objects) {
    const bound = o.parent && previous.has(o.parent.name);
    if (!bound && !used.has(o.name)) continue;
    check(!previous.has(o.name) && (!o.parent || bound), `${o.name}: bind only the top-level part`);
    const pending = [o];
    while (pending.length) {
      const node = pending.pop();
      check(["MESH", "EMPTY"].includes(node.type) && !node.animation_data && !node.constraints.length &&
        node.users_scene.length === 1 && objects.includes(node), `${node.name}: expected a static part without animation or constraints`);
      for (const child of node.children) pending.push(child);
    }
    check(o.rotation_mode === "XYZ" && axes.every((_, i) => o.rotation_euler[i] === 0 && o.delta_rotation_euler[i] === 0 &&
      o.scale[i] === 1 && o.delta_scale[i] === 1 && o.delta_location[i] === 0),
      `${o.name}: apply rotation and scale and reset delta transforms first`);
  }
  return plans;
}

function bind({ id, hinge, axis, pivot, limits, keys, interpolation, children }) {
  const rig = D.objects.new(`Motion.${children[0].name}`, null);
  scene.collection.objects.link(rig);
  rig.location = pivot;
  rig["bk_id"] = id;
  rig["bk_motion"] = JSON.stringify({ pivot, axis, members: children.map(o => o.name) });
  for (const o of children) {
    o.location = pivot.map((v, i) => o.location[i] - v);
    o.parent = rig;
  }

  const factor = hinge ? Math.PI / 180 : 1;
  const limit = rig.constraints.new(hinge ? "LIMIT_ROTATION" : "LIMIT_LOCATION");
  limit.owner_space = hinge ? "WORLD" : "LOCAL";
  const suffix = axis.toLowerCase();
  if (hinge) limit[`use_limit_${suffix}`] = true;
  else limit[`use_min_${suffix}`] = limit[`use_max_${suffix}`] = true;
  limit[`min_${suffix}`] = limits[0] * factor;
  limit[`max_${suffix}`] = limits[1] * factor;

  rig.animation_data_create();
  const action = D.actions.new(rig.name);
  rig.animation_data.action = action;
  action["bk_motion"] = rig.name;
  const curve = action.fcurve_ensure_for_datablock(rig, hinge ? "rotation_euler" : "location", { index: axes.indexOf(axis) });
  curve.keyframe_points.add(keys.length);
  for (let i = 0; i < keys.length; i++) {
    const point = curve.keyframe_points[i];
    point.co = [keys[i][0], keys[i][1] * factor];
    point.interpolation = interpolation;
    if (interpolation === "BEZIER") point.handle_left_type = point.handle_right_type = "AUTO_CLAMPED";
  }
  curve.update();
  return { name: rig.name, path: hinge ? "rotation" : "translation" };
}

let plans;
try {
  plans = preflight();
} catch (error) {
  return { ok: false, changed: false, error: { code: "INVALID_MOTION", message: error.message, hint: "Check the clip and part bindings with bk inspect." } };
}

// Restore rest coordinates independently of the current frame before replacing the clip.
for (const { rig, action, children, pivot } of previous.values()) {
  for (const o of children) {
    o.parent = null;
    o.location = pivot.map((v, i) => o.location[i] + v);
  }
  D.objects.remove(rig, { do_unlink: true });
  D.actions.remove(action);
}
const tracks = plans.map(bind);
scene.render.fps = params.fps;
scene.render.fps_base = 1;
scene.frame_start = 1;
scene.frame_end = params.frames;
scene.frame_step = 1;
scene["bk_fps"] = params.fps;
scene["bk_frames"] = params.frames;
scene["bk_tracks"] = JSON.stringify(tracks);
scene.frame_set(1);
return { ok: true, changed: true, fps: params.fps, frames: params.frames, tracks };
