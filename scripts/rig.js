"use strict";

const p = params, scene = C.scene, action = p.action;
const axes = [0, 1, 2], rad = Math.PI / 180;
const vec = v => Array.isArray(v) && v.length === 3 && v.every(Number.isFinite);
const record = v => v && typeof v === "object" && !Array.isArray(v);
const validName = n => typeof n === "string" && n.trim() && !n.includes("\0") && encodeURIComponent(n).replace(/%../g, "x").length <= 63;
const dist = (a, b) => Math.hypot(...axes.map(i => a[i] - b[i]));
const point = (m, v) => axes.map(i => m[i][3] + axes.reduce((s, j) => s + m[i][j] * v[j], 0));
const rows = m => [0, 1, 2, 3].map(i => [0, 1, 2, 3].map(j => m[i][j]));
const validFrame = f => Number.isInteger(f) && Math.abs(f) <= 1048574;
const fail = message => ({ok: false, changed: false, error: {code: "INVALID_RIG", message, hint: "Check the rig and bone names with bk rig inspect."}});
const result = data => ({ok: true, changed: !["inspect", "measure"].includes(action), action, ...data});
const arms = Array.from(scene.objects).filter(o => o.type === "ARMATURE");
const selector = action === "template" ? p.target : p.rig;
const matches = arms.filter(o => selector === undefined || typeof selector === "string" && selector.length && (o.name === selector || o["bk_id"] === selector));
const arm = action === "template" && selector === undefined ? null : matches.length === 1 ? matches[0] : null;

function createObject(name, data) {
  const ob = D.objects.new(name, data);
  scene.collection.objects.link(ob);
  const base = "baku-kit/rig/v1/" + ob.name;
  const ids = new Set(Array.from(D.objects, o => o["bk_id"]));
  let id = base;
  for (let i = 2; ids.has(id); i++) id = base + "/" + i;
  ob["bk_id"] = id;
  return ob;
}

function rest(b) {
  const m = b.matrix_local;
  // Blender's zero-roll frame is the shortest rotation from +Y to the bone.
  const x = m[0][1], y = m[1][1], z = m[2][1];
  const k = y < 0 ? (1 - y) / (x*x + z*z) : 1 / (1 + y);
  const ref = y < 0 && x*x + z*z < 1e-12 ? [-1, 0, 0] : [1 - x*x*k, -x, -x*z*k];
  const dot = j => axes.reduce((s, i) => s + ref[i] * m[i][j], 0);
  return {name: b.name, parent: b.parent?.name ?? null, head: Array.from(b.head_local), tail: Array.from(b.tail_local),
    length: b.length, use_connect: b.use_connect, roll: Math.atan2(dot(2), dot(0)), matrix_local: rows(m)};
}

function template() {
  const name = p.name ?? "ArmRig", mirror = p.mirror ?? true;
  if (!validName(name) || (!arm && D.objects.get(name)) || typeof mirror !== "boolean" || (p.mirror_axis ?? "X") !== "X")
    return fail("Expected a free object name and mirror axis X");
  if (arm && rows(arm.matrix_world).some((row, i) => row.some((v, j) => v !== Number(i === j))))
    return fail("Apply target transforms before adding a template");
  const specs = p.bones ?? [
    {name: "shoulder.L", head: [0.04,0,1.35], tail: [0.18,0,1.35]},
    {name: "upper_arm.L", parent: "shoulder.L", head: [0.18,0,1.35], tail: [0.48,0.06,1.35]},
    {name: "forearm.L", parent: "upper_arm.L", head: [0.48,0.06,1.35], tail: [0.76,0,1.35]},
    {name: "hand.L", parent: "forearm.L", head: [0.76,0,1.35], tail: [0.86,0,1.35]},
    {name: "index.L", parent: "hand.L", head: [0.86,-0.02,1.35], tail: [0.95,-0.02,1.35]},
    {name: "middle.L", parent: "hand.L", head: [0.86,0.02,1.35], tail: [0.96,0.02,1.35]},
  ];
  if (!Array.isArray(specs) || !specs.length) return fail("Expected a nonempty bones array");
  const bones = new Map();
  for (const b of specs) {
    if (!record(b) || !validName(b.name) || bones.has(b.name) || !vec(b.head) || !vec(b.tail) ||
        (mirror && (!b.name.endsWith(".L") || b.head[0] < 0 || b.tail[0] < 0 || (b.parent != null && !validName(b.parent)))))
      return fail("Expected unique bone specs; supply the positive .L side when mirroring");
    bones.set(b.name, {parent: null, roll: 0, use_connect: false, ...b});
    if (mirror) {
      const right = n => n.slice(0, -2) + ".R";
      const reflect = ([x,y,z]) => [-x,y,z];
      const r = right(b.name);
      bones.set(r, {...bones.get(b.name), name: r, parent: b.parent == null ? null : right(b.parent),
        head: reflect(b.head), tail: reflect(b.tail), roll: -(b.roll ?? 0)});
    }
  }
  const additions = Array.from(bones.values());
  if (arm) for (const b of arm.data.bones) {
    if (bones.has(b.name)) return fail("Bone already exists: " + b.name);
    bones.set(b.name, rest(b));
  }
  return writeBones(bones, additions, {}, name);
}

function editBones() {
  const renames = p.renames ?? {}, joints = p.joints ?? {}, pose = p.rest_pose ?? {};
  const space = p.space ?? "armature";
  if (![renames,joints,pose].every(record) || !["world", "armature"].includes(space) || !Object.keys({...renames,...joints,...pose}).length)
    return fail("Provide renames, joints or rest_pose and a valid space");
  const bones = new Map(Array.from(arm.data.bones, b => [b.name, rest(b)]));
  const used = new Set(bones.keys());
  for (const [old, name] of Object.entries(renames)) {
    if (!bones.has(old) || !validName(name) || used.has(name)) return fail("Missing bone or occupied name: " + old);
    used.add(name);
  }
  const inverse = space === "world" ? arm.matrix_world.inverted() : null;
  for (const edits of [joints, pose]) for (const [name, fields] of Object.entries(edits)) {
    if (!bones.has(name) || !record(fields) || !Object.keys(fields).length) return fail("Invalid edit for " + name);
    for (const [key, v] of Object.entries(fields)) {
      if (!["head","tail","parent","roll","use_connect"].includes(key)) return fail("Unknown bone field: " + key);
      const coord = key === "head" || key === "tail";
      if (coord && !vec(v)) return fail("Expected three finite coordinates");
      bones.get(name)[key] = coord && inverse ? point(inverse, v) : v;
    }
  }
  return writeBones(bones, Object.keys({...joints,...pose}).map(n => bones.get(n)), renames);
}

function writeBones(bones, edits, renames, name) {
  for (const b of bones.values()) {
    if (!Number.isFinite(b.roll) || typeof b.use_connect !== "boolean" || !(dist(b.head,b.tail) > 1e-5))
      return fail("Invalid roll, connection or length: " + b.name);
    const seen = new Set([b.name]);
    for (let n = b.parent; n !== null; n = bones.get(n).parent) {
      if (!bones.has(n) || seen.has(n)) return fail("Missing or cyclic parent: " + b.name);
      seen.add(n);
    }
    if (b.use_connect && (!b.parent || dist(b.head,bones.get(b.parent).tail) > 1e-6)) return fail("Connected joints must coincide: " + b.name);
  }
  const groups = [];
  if (arm) for (const ob of scene.objects) {
    if (ob.type !== "MESH" || !Array.from(ob.modifiers).some(m => m.type === "ARMATURE" && m.object?.name === arm.name)) continue;
    for (const [old, next] of Object.entries(renames)) if (ob.vertex_groups.get(old)) {
      if (ob.vertex_groups.get(next)) return fail("Vertex group collision on " + ob.name);
      groups.push({ob,old,next});
    }
  }
  const ob = arm ?? createObject(name, D.armatures.new(name));
  const renamed = n => n !== null && Object.hasOwn(renames,n) ? renames[n] : n;
  const character = scene["bk_clips"] && JSON.parse(scene["bk_bones"] ?? "[]").some(b => ob.data.bones.get(b.name)) &&
    (scene["bk_rig_node"] ? scene["bk_rig_node"] === ob.name : arms.length === 1 || ob.animation_data?.action);
  bpy.ops.object.select_all({action: "DESELECT"});
  C.view_layer.objects.active = ob;
  ob.select_set(true);
  bpy.ops.object.mode_set({mode: "EDIT"});
  const edit = ob.data.edit_bones;
  for (const b of edits) {
    const eb = edit.get(b.name) ?? edit.new(b.name);
    eb.use_connect = false;
    eb.parent = null;
  }
  for (const b of edits) {
    const eb = edit.get(b.name);
    eb.head = b.head;
    eb.tail = b.tail;
    eb.roll = b.roll;
    if (b.parent) eb.parent = edit.get(b.parent);
  }
  for (const b of edits) if (b.use_connect) edit.get(b.name).use_connect = true;
  for (const [old,next] of Object.entries(renames)) edit.get(old).name = next;
  bpy.ops.object.mode_set({mode: "OBJECT"});
  for (const {ob,old,next} of groups) if (ob.vertex_groups.get(old)) ob.vertex_groups.get(old).name = next;
  const state = JSON.parse(ob["bk_ik_state"] ?? "[]");
  for (const entry of state) entry.chain = entry.chain.map(renamed);
  if (state.length) ob["bk_ik_state"] = JSON.stringify(state);
  C.view_layer.update();
  const actual = Array.from(ob.data.bones, rest);
  for (const b of actual) {
    const spec = bones.get(Object.keys(renames).find(n => renames[n] === b.name) ?? b.name);
    if (!spec || dist(b.head,spec.head) > 1e-5 || dist(b.tail,spec.tail) > 1e-5 || b.parent !== renamed(spec.parent) ||
        Math.abs(Math.sin((b.roll - spec.roll) / 2)) > 1e-5 || Math.abs(b.length-dist(spec.head,spec.tail)) > 1e-5)
      throw new Error("Rest pose mismatch: " + b.name);
  }
  if (actual.length !== bones.size) throw new Error("Bone count changed unexpectedly");
  if (character) {
    scene["bk_bones"] = JSON.stringify(actual.map(({name,parent,head,tail,length}) => ({name,parent,head,tail,length})));
    const face = JSON.parse(scene["bk_face_bones"] ?? "[]").map(renamed);
    scene["bk_face_bones"] = JSON.stringify(face);
    scene["bk_body_bones"] = JSON.stringify(actual.map(b => b.name).filter(n => !face.includes(n)));
  }
  if (action === "template") scene["bk_rig_template"] = JSON.stringify({rig: ob.name, mirror: p.mirror ?? true, axis: "X"});
  return result({rig: ob.name, bk_id: ob["bk_id"], bones: actual, renames});
}

function basis(pb, pose = pb.matrix) {
  const inv = pb.bone.matrix_local.inverted();
  return pb.parent ? inv.matmul(pb.parent.bone.matrix_local).matmul(pb.parent.matrix.inverted()).matmul(pose) : inv.matmul(pose);
}

function sample(ev, name) {
  const pb = ev.pose.bones.get(name), world = ev.matrix_world;
  return {name, head: point(world,pb.head), tail: point(world,pb.tail), world: rows(world.matmul(pb.matrix)),
    pose: rows(pb.matrix), local: rows(basis(pb)), rotation_mode: pb.rotation_mode};
}

function inspect(ob) {
  const ev = ob.evaluated_get(C.evaluated_depsgraph_get());
  const pose = Array.from(ev.pose.bones, pb => ({...sample(ev,pb.name), constraints: Array.from(pb.constraints, c => ({
    name: c.name, type: c.type, influence: c.influence, mute: c.mute, target: c.target?.name ?? null, subtarget: c.subtarget,
    owner_space: c.owner_space, limits: c.type === "LIMIT_ROTATION" ? ["x","y","z"].map(a => c["use_limit_"+a] ? [c["min_"+a], c["max_"+a]] : null) : undefined,
  }))}));
  const drivers = Array.from(ob.animation_data?.drivers ?? [], fc => ({path: fc.data_path, index: fc.array_index,
    type: fc.driver.type, expression: fc.driver.expression, variables: Array.from(fc.driver.variables, v => ({
      name: v.name, type: v.type, targets: Array.from(v.targets, t => ({id: t.id?.name, path: t.data_path, bone: t.bone_target}))}))}));
  return {name: ob.name, bk_id: ob["bk_id"], bones: Array.from(ob.data.bones,rest), pose, drivers, ik_state: JSON.parse(ob["bk_ik_state"] ?? "[]")};
}

function evaluated() {
  C.view_layer.update();
  return arm.evaluated_get(C.evaluated_depsgraph_get());
}

function ikFk() {
  const chain = p.chain ?? ["upper_arm.L", "forearm.L", "hand.L"];
  if (!Array.isArray(chain) || chain.length !== 3 || !chain.every(n => validName(n) && arm.pose.bones.get(n)))
    return fail("Specify upper arm, forearm and hand");
  const [upper, lower, hand] = chain.map(n => arm.pose.bones.get(n));
  if (lower.parent?.name !== upper.name || hand.parent?.name !== lower.name ||
      dist(lower.bone.tail_local,hand.bone.head_local) > 1e-5 || dist(upper.bone.tail_local,lower.bone.head_local) > 1e-5)
    return fail("Expected a contiguous arm chain");
  const states = JSON.parse(arm["bk_ik_state"] ?? "[]");
  let state = states.find(s => s.chain.every((n,i) => n === chain[i]));
  let ik = lower.constraints.get("BK IK"), orient = hand.constraints.get("BK Wrist");
  let target = state && scene.objects.get(state.target);
  if (state ? !target || ik?.target?.name !== state.target || orient?.target?.name !== state.target : ik || orient)
    return fail("Conflicting or missing IK controls");
  const previous = state?.mode ?? "fk";
  const mode = (p.mode ?? "toggle") === "toggle" ? (previous === "fk" ? "ik" : "fk") : p.mode;
  const pos = p.target_location ?? p.pos;
  if (!["ik","fk"].includes(mode) || (p.frame !== undefined && !validFrame(p.frame)) ||
      (pos !== undefined && (!vec(pos) || previous !== "ik"))) return fail("Move a target only in IK; use mode ik, fk or toggle and an integer frame");
  if (p.frame !== undefined) scene.frame_set(p.frame);
  if (pos) target.location = pos;
  const ev = evaluated();
  const before = sample(ev,hand.name);
  const matrices = chain.map(n => ev.pose.bones.get(n).matrix.copy());
  const wrist = ev.matrix_world.matmul(matrices[2]);
  if (!state) {
    target = createObject(arm.name + ".IK." + hand.name, null);
    target.empty_display_size = 0.06;
    ik = lower.constraints.new("IK");
    ik.name = "BK IK";
    ik.chain_count = 2;
    ik.use_stretch = false;
    ik.target = target;
    orient = hand.constraints.new("COPY_ROTATION");
    orient.name = "BK Wrist";
    orient.target = target;
    state = {chain, target: target.name};
    states.push(state);
  }
  if (state.mode !== mode) {
    if (previous === "fk") target.matrix_world = wrist;
    ik.influence = orient.influence = mode === "ik" ? 1 : 0;
    state.mode = mode;
    arm["bk_ik_state"] = JSON.stringify(states);
  }
  if (previous === "ik" && mode === "fk") {
    for (const [i,pb] of [upper,lower,hand].entries()) {
      const current = evaluated().pose.bones.get(pb.name);
      const local = basis(current, matrices[i]);
      pb.rotation_mode = "QUATERNION";
      pb.matrix_basis = local;
    }
  }
  const after = sample(evaluated(),hand.name);
  const position_error = Math.max(dist(before.head,after.head),dist(before.tail,after.tail));
  const column = (m,j) => {
    const v = axes.map(i => m[i][j]);
    return v.map(x => x / Math.hypot(...v));
  };
  const delta = Math.hypot(...axes.map(j => dist(column(before.world,j),column(after.world,j))));
  const rotation_error_deg = 2 * Math.asin(Math.min(1,delta / Math.sqrt(8))) / rad;
  if (!(position_error < 1e-4 && rotation_error_deg < 0.01))
    throw new Error(`Wrist jump: ${position_error} m, ${rotation_error_deg} degrees`);
  return result({rig: arm.name, ...state, previous, frame: scene.frame_current, before, after, position_error, rotation_error_deg});
}

function gripDriver() {
  const fingers = p.fingers ?? ["index.L","middle.L"], axis = p.axis ?? "X";
  const name = p.grip_object ?? "GripControl", index = ["X","Y","Z"].indexOf(axis);
  const custom = p.finger_limits ?? {}, value = p.value ?? 0;
  if (!Array.isArray(fingers) || fingers.length !== 2 || new Set(fingers).size !== 2 ||
      !fingers.every(n => validName(n) && arm.pose.bones.get(n)) || !validName(name) || index < 0 ||
      !record(custom) || !Object.keys(custom).every(n => fingers.includes(n)) || !Number.isFinite(value))
    return fail("Expected two different fingers, a control name, axis X/Y/Z and finite value");
  const limits = fingers.map((n,i) => Object.hasOwn(custom,n) ? custom[n] : p.limits_deg ?? [0, i ? 90 : 75]);
  if (!limits.every(l => Array.isArray(l) && l.length === 2 && l.every(Number.isFinite) && -180 < l[0] && l[0] < l[1] && l[1] < 180))
    return fail("Expected increasing limits inside (-180,180) degrees");
  const gain = p.gain ?? 1;
  if (!Number.isFinite(gain) || gain <= 0 || limits.some(([lo,hi]) => lo + gain * (hi-lo) >= 180))
    return fail("Gain must be positive and keep the driven channel below 180 degrees");
  const existing = D.objects.get(name);
  if (existing && (existing.type !== "EMPTY" || !scene.objects.get(name))) return fail("Expected a scene Empty");
  const bones = fingers.map(n => arm.pose.bones.get(n));
  if (bones.some(pb => pb.constraints.get("BK Grip") || Array.from(arm.animation_data?.drivers ?? []).some(fc =>
      fc.data_path === pb.path_from_id("rotation_euler") && fc.array_index === index))) return fail("Finger is already driven");
  const control = existing ?? createObject(name,null);
  control["grip"] = value;
  const a = axis.toLowerCase();
  for (const [i,pb] of bones.entries()) {
    const [lo, hi] = limits[i].map(d => d * rad);
    pb.rotation_mode = "XYZ";
    const driver = pb.driver_add("rotation_euler",index).driver;
    driver.type = "SCRIPTED";
    const variable = driver.variables.new();
    variable.name = "g";
    variable.type = "SINGLE_PROP";
    variable.targets[0].id = control;
    variable.targets[0].data_path = '["grip"]';
    driver.expression = `${lo}+min(max(g,0.0),1.0)*${gain * (hi-lo)}`;
    const limit = pb.constraints.new("LIMIT_ROTATION");
    limit.name = "BK Grip";
    limit.owner_space = "LOCAL";
    limit["use_limit_"+a] = true;
    limit["min_"+a] = lo;
    limit["max_"+a] = hi;
  }
  const samples = [-3,0,0.25,0.5,0.75,1,5,value].map(grip => {
    control["grip"] = grip;
    control.update_tag();
    const ev = evaluated();
    const angles_deg = fingers.map(n => {
      const m = basis(ev.pose.bones.get(n)), j = (index + 1) % 3;
      return Math.atan2(m[(index + 2) % 3][j],m[j][j]) / rad;
    });
    return {grip, angles_deg};
  });
  return result({rig: arm.name, grip_object: name, fingers, axis, gain, limits, samples});
}

if (action === "inspect" && selector === undefined) return result({armatures: arms.map(inspect)});
if (!arm && !(action === "template" && selector === undefined)) return fail("Expected one matching armature");
if (action === "inspect") return result({armatures: [inspect(arm)]});
if (action === "template") return template();
if (action === "edit_bones") return editBones();
if (action === "ik_fk") return ikFk();
if (action === "grip_driver") return gripDriver();
if (action === "measure") {
  const names = p.bones ?? Array.from(arm.data.bones, b => b.name), frames = p.frames ?? [scene.frame_current];
  if (!Array.isArray(names) || !names.length || !names.every(n => validName(n) && arm.data.bones.get(n)) ||
      !Array.isArray(frames) || !frames.length || !frames.every(validFrame)) return fail("Expected bone names and integer frames");
  const original = scene.frame_current;
  const samples = frames.map(frame => {
    scene.frame_set(frame);
    const ev = arm.evaluated_get(C.evaluated_depsgraph_get());
    return {frame, bones: names.map(n => sample(ev,n))};
  });
  scene.frame_set(original);
  return result({rig: arm.name, frames: samples});
}
return fail("Unknown rig action: " + action);
