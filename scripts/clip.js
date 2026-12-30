"use strict";

const scene = C.scene,
  req = params,
  action = req.action;
const finite = Number.isFinite;
const count = n => Number.isInteger(n) && n >= 2 && n <= 100000;
const vector = (v, n) => Array.isArray(v) && v.length === n && v.every(finite);
const range = n => Array.from({ length: n }, (_, i) => i + 1);
const mix = (a, b, t) => a + (b - a) * t;
const minus = (a, b) => a.map((x, i) => x - b[i]);
const norm = a => Math.hypot(...a);
const dot = (a, b) => a.reduce((s, x, i) => s + x * b[i], 0);
const bonePath = name => `pose.bones[${JSON.stringify(name)}].`;
const shapePath = name => `key_blocks[${JSON.stringify(name)}].value`;
function check(ok, message, code = "INVALID_CLIP") {
  if (!ok) throw { code, message, hint: "Check bk clip inspect and docs/clips.md" };
}

function readClipMeta(s) {
  let list;
  try {
    list = JSON.parse(s["bk_clips"]);
  } catch (_) {
    list = null;
  }
  check(
    Array.isArray(list) &&
      list.length &&
      list.every(
        c =>
          c &&
          typeof c.name === "string" &&
          count(c.frames) &&
          c.fps === s.render.fps &&
          typeof c.bone_action === "string" &&
          Array.isArray(c.aux_actions) &&
          c.aux_actions.every(x => x && typeof x.object === "string" && typeof x.action === "string"),
      ) &&
      new Set(list.map(c => c.name)).size === list.length,
    "Invalid character clips",
  );
  return list;
}
function writeClipMeta(s, list) {
  s["bk_clips"] = JSON.stringify(list);
}

function armature(id) {
  const matches = Array.from(scene.objects).filter(
    o => o.type === "ARMATURE" && (id === undefined || o.name === id || o["bk_id"] === id),
  );
  check(matches.length, "Armature not found");
  check(matches.length === 1, "Specify a unique rig", "AMBIGUOUS_TARGET");
  return matches[0];
}

function getActionCurves(a) {
  check(a && a.slots.length === 1, "Expected a single-owner character action");
  const curves = new Map();
  for (const layer of a.layers)
    for (const strip of layer.strips) {
      const bag = strip.channelbag(a.slots[0]);
      if (!bag) continue;
      for (const fc of bag.fcurves) {
        const key = fc.data_path + ":" + fc.array_index;
        check(!curves.has(key) && fc.keyframe_points.length, "Expected unique keyed channels");
        curves.set(key, fc);
      }
    }
  check(curves.size, "Empty action");
  return curves;
}

function tracks(c, obj) {
  const entries = [[obj, c.bone_action, "Body"]];
  if (c.face_action) {
    const meshes = Array.from(scene.objects).filter(
      o => o.type === "MESH" && o.data.shape_keys && (!req.mesh || o.name === req.mesh || o["bk_id"] === req.mesh),
    );
    check(meshes.length === 1, "Specify the shape key mesh");
    entries.push([meshes[0].data.shape_keys, c.face_action, "Face"]);
  }
  c.aux_actions.forEach((item, i) => entries.push([scene.objects.get(item.object), item.action, i ? "Aux" + i : "Gaze"]));
  return entries.map(([owner, name, role]) => {
    check(owner && typeof name === "string", "Missing action owner");
    const a = D.actions.get(name);
    return { owner, role, a, curves: getActionCurves(a), edits: new Map() };
  });
}

function bind(owner, a, slot) {
  const ad = owner.animation_data;
  ad.action = a;
  if (slot) ad.action_slot = slot;
}

function resetPose(body) {
  for (const p of body.pose.bones) {
    p.location = [0, 0, 0];
    if (p.rotation_mode === "QUATERNION") p.rotation_quaternion = [1, 0, 0, 0];
    else p.rotation_euler = [0, 0, 0];
    p.scale = [1, 1, 1];
  }
}

function sampleClipBonePose(c, ts, frames, names) {
  const original = scene.frame_current;
  const saved = ts.map(({ owner }) => {
    const ad = owner.animation_data;
    check(ad, "Missing animation data");
    return { owner, a: ad.action, slot: ad.action_slot, tracks: Array.from(ad.nla_tracks, t => [t, t.mute]) };
  });
  const body = ts[0].owner,
    face = ts.find(t => t.role === "Face")?.owner;
  const basis = Array.from(body.pose.bones, p => [p, p.matrix_basis.copy()]);
  try {
    resetPose(body);
    for (const { owner, a } of ts) {
      for (const tr of owner.animation_data.nla_tracks) tr.mute = true;
      bind(owner, a, a.slots[0]);
    }
    return frames.map(frame => {
      scene.frame_set(frame);
      C.view_layer.update();
      const dg = C.evaluated_depsgraph_get(),
        ev = body.evaluated_get(dg),
        mw = ev.matrix_world;
      const bones = Object.create(null),
        shape_keys = Object.create(null);
      for (const name of names) {
        const pb = ev.pose.bones.get(name),
          m = mw.matmul(pb.matrix);
        const head = [m[0][3], m[1][3], m[2][3]];
        const tail = head.map((x, i) => x + m[i][1] * pb.bone.length);
        bones[name] = {
          head,
          tail,
          world_matrix: Array.from({ length: 16 }, (_, i) => m[i >> 2][i % 4]),
          rotation_quaternion: Array.from(pb.matrix_basis.to_quaternion()),
          location: Array.from(pb.location),
          scale: Array.from(pb.scale),
        };
      }
      if (face) for (const k of face.key_blocks) shape_keys[k.name] = k.value;
      const aux_locations = c.aux_actions.map(x => Array.from(scene.objects.get(x.object).evaluated_get(dg).location));
      return {
        frame,
        time: (frame - 1) / c.fps,
        rig_location: Array.from(ev.location),
        root_world: [mw[0][3], mw[1][3], mw[2][3]],
        bones,
        shape_keys,
        aux_locations,
      };
    });
  } finally {
    for (const [p, m] of basis) p.matrix_basis = m;
    for (const { owner, a, slot, tracks } of saved) {
      bind(owner, a, slot);
      for (const [tr, mute] of tracks) tr.mute = mute;
    }
    scene.frame_set(original);
    C.view_layer.update();
  }
}

function boundary(samples) {
  const first = samples[0],
    last = samples[samples.length - 1];
  let pose_jump_m = 0,
    rotation_jump_deg = 0,
    position_velocity_jump = 0;
  for (const name of Object.keys(first.bones)) {
    const q = s => s.bones[name].rotation_quaternion;
    rotation_jump_deg = Math.max(
      rotation_jump_deg,
      (360 / Math.PI) * Math.acos(Math.min(1, Math.abs(dot(q(first), q(last))) / (norm(q(first)) * norm(q(last))))),
    );
    for (const p of ["head", "tail"]) {
      const v = s => minus(s.bones[name][p], s.root_world);
      pose_jump_m = Math.max(pose_jump_m, norm(minus(v(first), v(last))));
      const left = minus(v(last), v(samples[samples.length - 2])),
        right = minus(v(samples[1]), v(first));
      position_velocity_jump = Math.max(position_velocity_jump, norm(minus(left, right)));
    }
  }
  return { pose_jump_m, rotation_jump_deg, position_velocity_jump };
}

function slide(c, ts, names) {
  const { point = "tail", height_threshold = 0.03, vel_threshold = 0.15, threshold_m = 0.05, min_contact_frames = 2 } = req;
  check(
    ["head", "tail"].includes(point) &&
      [height_threshold, vel_threshold, threshold_m].every(x => finite(x) && x >= 0) &&
      count(min_contact_frames) &&
      (req.ground_z === undefined || finite(req.ground_z)),
    "Invalid contact parameters",
  );
  const samples = sampleClipBonePose(c, ts, range(c.frames), names),
    feet = Object.create(null);
  const distance = (a, b) => Math.hypot(a[0] - b[0], a[1] - b[1]);
  let max_slide_m = 0,
    no_contact_intervals = false;
  for (const name of names) {
    const positions = samples.map(s => s.bones[name][point]);
    const ground_z = req.ground_z ?? positions.reduce((z, p) => Math.min(z, p[2]), Infinity);
    const frames_data = positions.map((pos, i) => {
      const a = Math.max(0, i - 1),
        b = Math.min(i + 1, c.frames - 1);
      const vz = ((positions[b][2] - positions[a][2]) * c.fps) / (b - a);
      return {
        frame: i + 1,
        time: i / c.fps,
        pos,
        vz,
        contact:
          Math.abs(pos[2] - ground_z) <= height_threshold &&
          (req.use_vertical_speed === false || Math.abs(vz) <= vel_threshold),
      };
    });
    const intervals = [];
    let slide_distance_m = 0;
    for (let i = 0; i < c.frames; ) {
      if (!frames_data[i].contact) {
        i++;
        continue;
      }
      const s = i++;
      let path_length_m = 0,
        max_excursion_m = 0;
      while (i < c.frames && frames_data[i].contact) {
        path_length_m += distance(positions[i - 1], positions[i]);
        max_excursion_m = Math.max(max_excursion_m, distance(positions[s], positions[i++]));
      }
      if (i - s < min_contact_frames) continue;
      intervals.push({
        start_frame: s + 1,
        end_frame: i,
        frames_count: i - s,
        max_excursion_m,
        path_length_m,
        net_drift_m: distance(positions[s], positions[i - 1]),
      });
      slide_distance_m = Math.max(slide_distance_m, max_excursion_m);
    }
    if (!intervals.length) no_contact_intervals = true;
    max_slide_m = Math.max(max_slide_m, slide_distance_m);
    feet[name] = { ground_z, intervals, slide_distance_m, frames_data };
  }
  return {
    point,
    ground_z: req.ground_z ?? null,
    height_threshold,
    vel_threshold,
    threshold_m,
    min_contact_frames,
    feet,
    max_slide_m,
    no_contact_intervals,
    passed: !no_contact_intervals && max_slide_m <= threshold_m,
  };
}

function run() {
  const obj = armature(action === "retarget" ? req.target : req.rig);
  const clips = readClipMeta(scene),
    active_clip = scene["bk_active_clip"];
  function lookup(name) {
    const clip = clips.find(x => x.name === name);
    check(clip, "Unknown clip: " + name);
    return clip;
  }
  const c = lookup(req.target_clip ?? req.clip ?? active_clip),
    ts = tracks(c, obj);
  const bones = Array.from(obj.data.bones, b => ({
    name: b.name,
    parent: b.parent?.name ?? null,
    head_local: Array.from(b.head_local),
    tail_local: Array.from(b.tail_local),
    length: b.length,
  }));
  const report = { ok: true, changed: false, clip: c.name, fps: c.fps, frames: c.frames };
  if (action === "inspect") {
    return {
      ...report,
      active_clip,
      frame_start: scene.frame_start,
      frame_end: scene.frame_end,
      frame_current: scene.frame_current,
      bones,
      clips: clips.map(x => {
        const list = tracks(x, obj),
          curves = list[0].curves;
        const loc = f => [0, 1, 2].map(i => curves.get("location:" + i)?.evaluate(f) ?? obj.location[i]);
        const start_location = loc(1),
          end_location = loc(x.frames),
          axis_displacement = minus(end_location, start_location);
        return {
          ...x,
          duration: (x.frames - 1) / x.fps,
          bone_curve_count: curves.size,
          face_curve_count: list.find(t => t.role === "Face")?.curves.size ?? 0,
          root_motion: { start_location, end_location, axis_displacement, travel_distance: norm(axis_displacement) },
        };
      }),
    };
  }
  if (action === "measure" || action === "foot_slide") {
    const names =
      action === "measure"
        ? (req.bones ?? bones.map(b => b.name))
        : (req.feet ?? bones.map(b => b.name).filter(n => /^foot/i.test(n)));
    check(
      Array.isArray(names) && names.length && names.every(n => typeof n === "string" && obj.data.bones.get(n)),
      "Unknown or empty bone selection",
    );
    if (action === "foot_slide") return { ...report, ...slide(c, ts, names) };
    const step = req.step ?? 1;
    check(Number.isInteger(step) && step > 0, "Invalid step");
    const frames = req.frames ?? range(c.frames).filter(f => (f - 1) % step === 0 || f === c.frames);
    check(
      Array.isArray(frames) && frames.length && frames.every(f => Number.isInteger(f) && f >= 1 && f <= c.frames),
      "Invalid frames",
    );
    const samples = sampleClipBonePose(c, ts, frames, names);
    const result = { ...report, samples, hips_height: obj.data.bones.get("hips")?.head_local[2] };
    if (req.check_loop) result.boundary = boundary(sampleClipBonePose(c, ts, [1, 2, c.frames - 1, c.frames], names));
    return result;
  }
  return edit(obj, clips, c, ts);
}

function stage(t, path, index, keys, interpolation = "LINEAR") {
  check(["LINEAR", "BEZIER"].includes(interpolation), "Invalid interpolation");
  t.edits.set(path + ":" + index, { path, index, keys, interpolation });
}

function rewriteCurve(a, owner, { path, index, keys, interpolation }) {
  const fc = a.fcurve_ensure_for_datablock(owner, path, { index });
  fc.keyframe_points.clear();
  fc.keyframe_points.add(keys.length);
  keys.forEach((pair, i) => {
    const kp = fc.keyframe_points[i];
    kp.co = pair;
    kp.interpolation = interpolation;
    if (interpolation === "BEZIER") kp.handle_left_type = kp.handle_right_type = "AUTO_CLAMPED";
  });
  fc.update();
}

function loadKeys(t) {
  for (const fc of t.curves.values()) {
    stage(
      t,
      fc.data_path,
      fc.array_index,
      Array.from(fc.keyframe_points, p => Array.from(p.co)),
      fc.keyframe_points[0].interpolation,
    );
    t.edits.get(fc.data_path + ":" + fc.array_index).original = true;
  }
}

function validPairs(keys, n) {
  return (
    Array.isArray(keys) &&
    keys.length &&
    keys.every((p, i) => vector(p, 2) && p[0] >= 1 && p[0] <= n && (!i || p[0] - keys[i - 1][0] >= 1e-4))
  );
}

function editKeys(ts, frames, ops) {
  check(Array.isArray(ops) && ops.length, "Expected ops");
  for (const op of ops) {
    check(op && typeof op === "object", "Invalid operation");
    if (op.op === "retime") {
      const n = op.target_frames ?? (finite(op.factor) ? Math.round((frames - 1) * op.factor) + 1 : 0);
      check(count(n), "Invalid duration");
      for (const t of ts)
        for (const edit of t.edits.values()) {
          stage(
            t,
            edit.path,
            edit.index,
            edit.keys.map(([f, v]) => [1 + ((f - 1) * (n - 1)) / (frames - 1), v]),
            op.interpolation ?? edit.interpolation,
          );
        }
      frames = n;
      continue;
    }
    const { name, space, channel, index = 0, frame, value } = op;
    check(typeof name === "string" && name.length, "Missing channel name");
    let t = ts[0],
      path;
    if (space === "shape_key") {
      t = ts.find(x => x.role === "Face");
      check(t && t.owner.key_blocks.get(name) && index === 0, "Invalid shape key");
      path = shapePath(name);
    } else {
      if (space === "object") t = ts.find(x => x.role !== "Face" && x.owner.name === name);
      check(
        t &&
          ["bone", "object"].includes(space) &&
          ["location", "scale", "rotation_euler", "rotation_quaternion"].includes(channel) &&
          Number.isInteger(index) &&
          index >= 0 &&
          index < (channel === "rotation_quaternion" ? 4 : 3),
        "Invalid channel",
      );
      const target = space === "bone" ? t.owner.pose.bones.get(name) : t.owner;
      check(
        target && (!channel.startsWith("rotation") || channel === rotationChannel(target)),
        "Unknown bone or incompatible rotation mode",
      );
      path = (space === "bone" ? bonePath(name) : "") + channel;
    }
    const old = t.edits.get(path + ":" + index),
      fallback = channel === "scale" || (channel === "rotation_quaternion" && !index) ? 1 : 0;
    let keys = old?.keys ?? [
      [1, fallback],
      [frames, fallback],
    ];
    const start = keys[0][1],
      end = keys[keys.length - 1][1];
    if (op.op === "set_keys") keys = op.keys;
    else {
      check(finite(frame) && frame >= 1 && frame <= frames, "Invalid frame");
      const i = keys.findIndex(p => Math.abs(p[0] - frame) < 1e-4);
      if (op.op === "insert_key") {
        if (i >= 0) keys[i][1] = value;
        else {
          keys.push([frame, value]);
          keys.sort((a, b) => a[0] - b[0]);
        }
      } else if (op.op === "move_key" && old && i >= 0) {
        keys[i] = [op.new_frame, value === undefined ? keys[i][1] : value];
      } else if (op.op === "delete_key" && old && i >= 0 && keys.length > 2) keys.splice(i, 1);
      else check(false, "Invalid key operation or missing key");
    }
    check(validPairs(keys, frames), "Expected ordered, finite keys within clip");
    if (keys[0][0] > 1) keys.unshift([1, start]);
    if (keys[keys.length - 1][0] < frames) keys.push([frames, end]);
    stage(t, path, index, keys, op.interpolation ?? (op.op === "set_keys" ? "LINEAR" : old?.interpolation));
  }
  return frames;
}

function rotationChannel(pb) {
  check(["XYZ", "QUATERNION"].includes(pb.rotation_mode), "Expected XYZ or quaternion rotation");
  return pb.rotation_mode === "XYZ" ? "rotation_euler" : "rotation_quaternion";
}

function stageVector(t, path, values) {
  for (let i = 0; i < values[0].length; i++)
    stage(
      t,
      path,
      i,
      values.map((v, k) => [k + 1, v[i]]),
    );
}

function blend(ts, c, other, frames) {
  const b = tracks(other, ts[0].owner),
    keys = req.weight_keys ?? [[1, req.weight ?? 0.5]];
  check(
    validPairs(keys, frames) && keys.every(p => p[1] >= 0 && p[1] <= 1) && (req.space ?? "local") === "local",
    "Invalid blend weights or space",
  );
  check(b.length === ts.length && b.every((t, i) => t.owner.name === ts[i].owner.name), "Incompatible clip owners");
  let next = 0;
  const weights = range(frames).map(f => {
    while (next < keys.length && keys[next][0] < f) next++;
    if (!next || next === keys.length) return keys[next ? next - 1 : 0][1];
    const [x, u] = keys[next - 1],
      [y, v] = keys[next];
    return mix(u, v, (f - x) / (y - x));
  });
  const sample = (t, key, i, n, base) => t.curves.get(key)?.evaluate(1 + (i * (n - 1)) / (frames - 1)) ?? base;
  for (let j = 0; j < ts.length; j++) {
    const t = ts[j],
      u = b[j];
    for (const [key, fc] of new Map([...t.curves, ...u.curves])) {
      const path = fc.data_path,
        base = path.endsWith("scale") ? 1 : 0;
      if (path.endsWith("rotation_euler") || path.endsWith("rotation_quaternion")) {
        if (t.edits.has(key)) continue;
        const xyz = path.endsWith("rotation_euler");
        function rotation(src, i, n) {
          const v = (xyz ? [0, 0, 0] : [1, 0, 0, 0]).map((x, k) => sample(src, path + ":" + k, i, n, x));
          return xyz ? Euler(v).to_quaternion() : Quaternion(v).normalized();
        }
        stageVector(
          t,
          path,
          weights.map((w, i) => {
            const q = rotation(t, i, c.frames).slerp(rotation(u, i, other.frames), w);
            return Array.from(xyz ? q.to_euler() : q);
          }),
        );
      } else
        stage(
          t,
          path,
          fc.array_index,
          weights.map((w, i) => [i + 1, mix(sample(t, key, i, c.frames, base), sample(u, key, i, other.frames, base), w)]),
        );
    }
  }
  return { source_a: c.name, source_b: other.name, weight_range: [Math.min(...weights), Math.max(...weights)] };
}

function loop(ts, c, cycles, frames) {
  const period = (frames - 1) / cycles,
    mode = req.root_motion ?? (req.in_place ? "in_place" : "preserve");
  const width = req.blend_frames ?? Math.max(2, Math.floor(period * 0.2));
  check(
    Number.isInteger(cycles) &&
      cycles > 0 &&
      Number.isInteger(period) &&
      period >= 2 &&
      Number.isInteger(width) &&
      width >= 0 &&
      width <= period &&
      ["in_place", "preserve"].includes(mode) &&
      (req.mode ?? "close") === "close",
    "Invalid loop period or transition",
  );
  for (const t of ts)
    for (const fc of t.curves.values()) {
      const path = fc.data_path,
        axis = fc.array_index;
      const root = path === "location" ? ts[0].curves.get("location:" + axis) : null;
      const delta = root ? root.evaluate(c.frames) - root.evaluate(1) : 0;
      const travel = mode === "preserve" ? delta : 0;
      const values = range(period + 1).map(
        f => fc.evaluate(1 + ((f - 1) * (c.frames - 1)) / period) - (delta * (f - 1)) / period,
      );
      const tangent = period === 2 ? 0 : (values[1] - values[0] + values[period] - values[period - 1]) / 2;
      for (let k = 1; k < width; k++) {
        const w = k / width;
        values[period - width + k] = mix(values[period - width + k], values[0] - (width - k) * tangent, w * w * (3 - 2 * w));
      }
      values[period] = values[0];
      values[1] = values[0] + tangent;
      values[period - 1] = values[0] - tangent;
      stage(
        t,
        path,
        axis,
        range(frames).map(f => [f, values[(f - 1) % period] + (travel * (f - 1)) / period]),
      );
    }
  return { cycles, root_motion: mode, blend_frames: width };
}

function block(ts, fps) {
  check(Array.isArray(req.poses) && req.poses.length >= 2, "Provide ordered poses");
  const channels = new Map();
  let frames = 0;
  function add(t, path, v) {
    const key = t.role + ":" + path;
    if (!channels.has(key)) channels.set(key, { t, path, keys: [] });
    channels.get(key).keys.push([frames, v]);
  }
  const face = ts.find(t => t.role === "Face");
  for (const pose of req.poses) {
    check(pose && (pose.frame === undefined) !== (pose.time === undefined), "Specify frame or time");
    const f = pose.frame ?? (finite(pose.time) && pose.time >= 0 ? Math.round(1 + pose.time * fps) : 0);
    check(Number.isInteger(f) && f > frames && f <= 100000, "Invalid pose time");
    frames = f;
    for (const [name, p] of Object.entries(pose.bones ?? {})) {
      const pb = ts[0].owner.pose.bones.get(name);
      check(pb && p && typeof p === "object", "Invalid pose bone");
      const path = bonePath(name);
      for (const [channel, v] of Object.entries(p)) {
        if (["location", "scale"].includes(channel)) {
          check(vector(v, 3), "Invalid pose vector");
          add(ts[0], path + channel, v);
        } else {
          const xyz = channel === "rotation_euler";
          check(
            (xyz || channel === "rotation_quaternion") &&
              !(p.rotation_euler && p.rotation_quaternion) &&
              vector(v, xyz ? 3 : 4) &&
              (xyz || norm(v) > 0),
            "Invalid pose rotation",
          );
          const dest = rotationChannel(pb);
          add(
            ts[0],
            path + dest,
            dest === channel ? v : Array.from(xyz ? Euler(v).to_quaternion() : Quaternion(v).to_euler()),
          );
        }
      }
    }
    if (pose.rig_location !== undefined) {
      check(vector(pose.rig_location, 3), "Invalid rig location");
      add(ts[0], "location", pose.rig_location);
    }
    for (const [name, v] of Object.entries(pose.shape_keys ?? {})) {
      check(face && face.owner.key_blocks.get(name) && finite(v), "Invalid pose shape");
      add(face, shapePath(name), [v]);
    }
  }
  check(channels.size, "No pose channels");
  for (const { t, path, keys } of channels.values()) {
    if (keys[0][0] > 1) keys.unshift([1, keys[0][1]]);
    if (keys[keys.length - 1][0] < frames) keys.push([frames, keys[keys.length - 1][1]]);
    keys[0][1].forEach((_, i) =>
      stage(
        t,
        path,
        i,
        keys.map(([f, v]) => [f, v[i]]),
        req.interpolation,
      ),
    );
  }
  return frames;
}

function retarget(ts, clips, fps) {
  check(req.target && !!req.source !== !!req.clip_data, "Provide target and one source");
  const body = ts[0],
    obj = body.owner;
  let data = req.clip_data;
  if (req.source) {
    const src = armature(req.source),
      c = clips.find(x => x.name === (req.source_clip ?? scene["bk_active_clip"]));
    check(c && src.name !== obj.name && src.animation_data && !req.target_clip, "Use a distinct source rig and new clip");
    const source = tracks(c, src),
      face = source.find(t => t.role === "Face");
    const aux = source.filter(t => t.role !== "Body" && t.role !== "Face");
    const samples = range(c.frames).map(frame => {
      const read = (t, path, base = [0, 0, 0]) => base.map((x, i) => t.curves.get(path + ":" + i)?.evaluate(frame) ?? x);
      const bones = Object.create(null),
        shape_keys = Object.create(null);
      for (const p of src.pose.bones) {
        const path = bonePath(p.name),
          channel = rotationChannel(p);
        bones[p.name] = {
          location: read(source[0], path + "location"),
          scale: read(source[0], path + "scale", [1, 1, 1]),
          rotation_quaternion:
            channel === "rotation_euler"
              ? Array.from(Euler(read(source[0], path + channel)).to_quaternion())
              : read(source[0], path + channel, [1, 0, 0, 0]),
        };
      }
      if (face) for (const k of face.owner.key_blocks) shape_keys[k.name] = read(face, shapePath(k.name), [0])[0];
      return {
        frame,
        bones,
        shape_keys,
        rig_location: read(source[0], "location"),
        aux_locations: aux.map(t => read(t, "location")),
      };
    });
    data = { fps: c.fps, frames: c.frames, hips_height: src.data.bones.get("hips")?.head_local[2], samples };
  }
  const { samples, frames } = data;
  check(
    data.fps === fps &&
      count(frames) &&
      Array.isArray(samples) &&
      samples.length === frames &&
      samples.every((s, i) => s && s.frame === i + 1 && vector(s.rig_location, 3) && s.bones),
    "Expected full-rate measure at target fps",
  );
  const bone_map =
    req.bone_map ??
    Object.fromEntries(
      Object.keys(samples[0].bones)
        .filter(n => obj.pose.bones.get(n))
        .map(n => [n, n]),
    );
  const entries = Object.entries(bone_map);
  check(
    entries.length &&
      entries.every(([, dst]) => typeof dst === "string") &&
      new Set(Object.values(bone_map)).size === entries.length,
    "Expected one-to-one mapping",
  );
  const scale_factor = req.scale_factor ?? obj.data.bones.get(bone_map.hips ?? "hips")?.head_local[2] / data.hips_height;
  check(finite(scale_factor) && scale_factor > 0, "Provide a positive scale_factor or hips heights");
  for (const [src, dst] of entries) {
    const pb = typeof dst === "string" && obj.pose.bones.get(dst),
      values = samples.map(s => s.bones[src]);
    check(
      pb &&
        values.every(
          v =>
            v &&
            vector(v.rotation_quaternion, 4) &&
            norm(v.rotation_quaternion) > 0 &&
            vector(v.location, 3) &&
            vector(v.scale, 3),
        ),
      "Invalid bone mapping: " + src,
    );
    // Blender renames the target's F-Curves, but not paths stored in scene JSON.
    if (req.clip_data && req.bone_map && !obj.pose.bones.get(src)) {
      const old = bonePath(src);
      for (const clip of clips) {
        for (const t of clip.source_tracks ?? []) {
          if (t.action === clip.bone_action && t.data_path.startsWith(old)) {
            t.data_path = bonePath(dst) + t.data_path.slice(old.length);
          }
        }
        for (const t of clip.expected_tracks ?? []) if (t.node === src) t.node = dst;
      }
    }
    const path = bonePath(dst),
      channel = rotationChannel(pb);
    stageVector(
      body,
      path + channel,
      values.map(v =>
        channel === "rotation_euler" ? Array.from(Quaternion(v.rotation_quaternion).to_euler()) : v.rotation_quaternion,
      ),
    );
    stageVector(
      body,
      path + "location",
      values.map(v => v.location.map(x => x * scale_factor)),
    );
    stageVector(
      body,
      path + "scale",
      values.map(v => v.scale),
    );
  }
  stageVector(
    body,
    "location",
    samples.map(s => s.rig_location.map(x => x * scale_factor)),
  );
  const face = ts.find(t => t.role === "Face");
  if (face)
    for (const k of face.owner.key_blocks) {
      if (k.name === "Basis" || samples[0].shape_keys?.[k.name] === undefined) continue;
      stage(
        face,
        shapePath(k.name),
        0,
        samples.map((s, i) => [i + 1, s.shape_keys?.[k.name]]),
      );
    }
  ts.filter(t => t.role !== "Body" && t.role !== "Face").forEach((t, i) => {
    check(
      samples.every(s => vector(s.aux_locations?.[i], 3)),
      "Missing auxiliary locations",
    );
    stageVector(
      t,
      "location",
      samples.map(s => s.aux_locations[i].map(x => x * scale_factor)),
    );
  });
  return { frames, bone_map, scale_factor };
}

function edit(obj, clips, c, ts) {
  const fps = req.fps ?? c.fps;
  check(
    Number.isInteger(fps) && fps > 0 && fps <= 32767 && (req.activate === undefined || typeof req.activate === "boolean"),
    "Invalid clock or activation",
  );
  let frames = c.frames,
    extra = {};
  const dest = req.target_name ?? (action === "retarget" && !req.target_clip ? (req.name ?? "RetargetWalk") : undefined);
  if (dest !== undefined)
    check(
      typeof dest === "string" &&
        dest.trim() &&
        !clips.some(x => x.name === dest) &&
        ts.every(t => !D.actions.get(dest + "." + t.role)),
      "Invalid or duplicate target name",
    );
  if (action === "curves") {
    ts.forEach(loadKeys);
    frames = editKeys(ts, frames, req.ops);
    extra.applied_ops = req.ops.length;
  } else if (action === "trim") {
    const { start_frame, end_frame } = req;
    frames = req.new_frames ?? end_frame - start_frame + 1;
    check(
      count(start_frame) && Number.isInteger(end_frame) && start_frame < end_frame && end_frame <= c.frames && count(frames),
      "Invalid trim range",
    );
    for (const t of ts)
      for (const fc of t.curves.values())
        stage(
          t,
          fc.data_path,
          fc.array_index,
          range(frames).map(f => [f, fc.evaluate(mix(start_frame, end_frame, (f - 1) / (frames - 1)))]),
          req.interpolation,
        );
    extra = { start_frame, end_frame };
  } else if (action === "loop") {
    const cycles = req.cycles ?? 1;
    frames = req.target_frames ?? cycles * (c.frames - 1) + 1;
    check(count(frames), "Invalid loop length");
    extra = loop(ts, c, cycles, frames);
  } else if (action === "blend") {
    const other = clips.find(x => x.name === (req.into_clip ?? req.other_clip ?? req.from_clip));
    frames = req.out_frames ?? c.frames;
    check(other && count(frames), "Invalid blend clip or duration");
    extra = blend(ts, c, other, frames);
  } else if (action === "block_poses" || action === "retarget") {
    if (action === "block_poses") frames = block(ts, fps);
    else {
      extra = retarget(ts, clips, fps);
      frames = extra.frames;
    }
    for (const t of ts)
      for (const [key, fc] of t.curves) {
        if (t.edits.has(key)) continue;
        const path = fc.data_path;
        const base =
          t.role !== "Body"
            ? fc.evaluate(1)
            : path.endsWith("scale") || (path.endsWith("rotation_quaternion") && !fc.array_index)
              ? 1
              : 0;
        stage(t, path, fc.array_index, [
          [1, base],
          [frames, base],
        ]);
      }
  } else check(false, "Unknown clip action");

  for (const track of c.source_tracks ?? []) {
    const owner = ts.find(t => t.a.name === track.action);
    const key = track.data_path + ":" + track.array_index;
    check(owner?.curves.has(key), "Missing track: " + track.action + " " + key);
  }
  const curves_touched = [];
  for (const t of ts)
    for (const [key, e] of t.edits) {
      if (!dest && e.original) {
        t.edits.delete(key);
        continue;
      }
      check(
        validPairs(e.keys, frames) && e.keys[0][0] === 1 && e.keys[e.keys.length - 1][0] === frames,
        "Invalid channel span: " + key,
      );
      curves_touched.push(t.role + ":" + key);
    }
  const target = dest ? { ...c, name: dest, aux_actions: [], source_tracks: [] } : c;
  target.frames = frames;
  target.source_tracks ??= [];
  const activate = req.activate !== false || target.name === scene["bk_active_clip"];
  for (const t of ts) {
    const owner = t.owner;
    owner.animation_data_create();
    const ad = owner.animation_data,
      previous = ad.action,
      slot = ad.action_slot;
    const a = dest ? D.actions.new(dest + "." + t.role) : t.a;
    if (dest) {
      if (t.role === "Body") target.bone_action = a.name;
      else if (t.role === "Face") target.face_action = a.name;
      else target.aux_actions.push({ object: owner.name, action: a.name });
    }
    a.use_fake_user = true;
    bind(owner, a, a.slots.length ? a.slots[0] : null);
    const declared = new Set(target.source_tracks.filter(x => x.action === a.name).map(x => x.data_path + ":" + x.array_index));
    for (const [key, e] of t.edits) {
      rewriteCurve(a, owner, e);
      if (!declared.has(key)) target.source_tracks.push({ action: a.name, data_path: e.path, array_index: e.index });
    }
    ad.action_slot = a.slots[0];
    let track = Array.from(ad.nla_tracks).find(x => x.name === target.name);
    if (!track) {
      track = ad.nla_tracks.new();
      track.name = target.name;
      track.strips.new(a.name, 1, a);
    }
    track.mute = true;
    const strip = track.strips[0];
    strip.action_frame_start = 1;
    strip.action_frame_end = frames;
    strip.frame_start = 1;
    strip.frame_end = frames;
    if (!activate) bind(owner, previous, slot);
    else for (const tr of ad.nla_tracks) tr.mute = true;
    t.a = a;
  }
  if (dest) clips.push(target);
  // The character exporter takes the playback clock and default clip from entry zero.
  if (activate) clips.unshift(...clips.splice(clips.indexOf(target), 1));
  for (const clip of clips) clip.fps = fps;
  writeClipMeta(scene, clips);
  scene.render.fps = fps;
  scene.render.fps_base = 1;
  scene["bk_fps"] = fps;
  if (activate) {
    resetPose(obj);
    scene["bk_active_clip"] = target.name;
    scene["bk_frames"] = frames;
    scene.frame_start = 1;
    scene.frame_end = frames;
  }
  scene.frame_set(activate ? 1 : scene.frame_current);
  C.view_layer.update();
  if (action === "loop")
    extra.boundary = boundary(
      sampleClipBonePose(
        target,
        ts,
        [1, 2, frames - 1, frames],
        Array.from(obj.data.bones, b => b.name),
      ),
    );
  return {
    ok: true,
    changed: true,
    clip: target.name,
    target_clip: target.name,
    frames,
    fps,
    duration: (frames - 1) / fps,
    clips,
    curves_touched,
    ...extra,
  };
}

try {
  return run();
} catch (error) {
  if (error.code === "INVALID_CLIP" || error.code === "AMBIGUOUS_TARGET") return { ok: false, changed: false, error };
  throw error;
}
