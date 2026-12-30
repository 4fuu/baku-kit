"use strict";

const scene = C.scene;
const {action, frame_start = 1, frame_end = 24, fps = 24, colliders = [], rigid_bodies = [],
  cloth, soft_body, wind = [], purpose = "render", device = "CPU", allow_live_cpu = false} = params;
const winds = Array.isArray(wind) ? wind : [wind];
const stale = "STALE_SIMULATION_CACHE", unbaked = "UNBAKED_SIMULATION";
const softFields = "mass friction pull push damping goal_default";
const modifier = (o, type) => Array.from(o.modifiers).find(m => m.type === type);
const pick = (o, fields) => Object.fromEntries(fields.split(" ").map(k => [k, o[k]]));
const matrix = o => Array.from({length:16}, (_, i) => o.matrix_world[i >> 2][i % 4]);
const rounded = x => Math.round(x * 1e5) / 1e5;

function check(condition, message, code = "INVALID_SIM") {
  if (!condition) throw {code, message, hint:"Check bk sim inspect and docs/simulation.md."};
}

function fields(value, names) {
  check(value && typeof value === "object" && !Array.isArray(value), "Expected an options object");
  for (const k of Object.keys(value)) check(names.split(" ").includes(k), `Unknown option: ${k}`);
}

function numbers(value, names, min = 0, max = Infinity) {
  for (const k of names.split(" ")) if (k in value)
    check(Number.isFinite(value[k]) && value[k] >= min && value[k] <= max, `Invalid ${k}`);
}

function vector(v) {
  return Array.isArray(v) && v.length === 3 && v.every(n => Number.isFinite(n) && Number.isFinite(Math.fround(n)));
}

function validateSetup() {
  fields(params, "action frame_start frame_end fps colliders rigid_bodies cloth soft_body wind");
  check([frame_start, frame_end, fps].every(Number.isInteger) && frame_start >= 1 && frame_end > frame_start &&
    frame_end <= 1048574 && fps >= 1 && fps <= 32767, "Invalid simulation frame range or fps", "INVALID_FRAME_RANGE");
  check(Array.isArray(colliders) && Array.isArray(rigid_bodies), "Expected arrays for colliders and rigid_bodies");
  const names = new Set();
  function target(spec, allowed) {
    fields(spec, "object " + allowed);
    check(typeof spec.object === "string" && spec.object.length, "Expected a mesh name", "SIM_OBJECT_NOT_FOUND");
    const o = scene.objects.get(spec.object);
    check(o?.type === "MESH", `Expected mesh: ${spec.object}`, "SIM_OBJECT_NOT_FOUND");
    return o;
  }
  for (const c of colliders) {
    target(c, "location dimensions thickness friction damping rigid_body");
    check(c.location === undefined || vector(c.location), "Invalid location");
    check(c.dimensions === undefined || (vector(c.dimensions) && c.dimensions.every(x => x > 0)), "Invalid dimensions");
    check(c.rigid_body === undefined || typeof c.rigid_body === "boolean", "Invalid rigid_body");
    numbers(c, "thickness", .001, 1);
    numbers(c, "friction damping", 0, 1);
    if (c.rigid_body) names.add(c.object);
  }
  for (const r of rigid_bodies) {
    const o = target(r, "type mass friction restitution collision_shape");
    check(r.type !== "ACTIVE" || (!modifier(o,"CLOTH") && !modifier(o,"SOFT_BODY")), "Use one solver per mesh");
    check(["ACTIVE","PASSIVE"].includes(r.type) && !names.has(r.object), "Invalid or conflicting rigid body type");
    names.add(r.object);
    numbers(r, "mass", .001);
    numbers(r, "friction restitution", 0, 1);
    if ("collision_shape" in r) check(["BOX","SPHERE","CAPSULE","CYLINDER","CONE","CONVEX_HULL","MESH","COMPOUND"].includes(r.collision_shape), "Invalid collision_shape");
  }
  function deform(spec, kind, allowed) {
    const o = target(spec, allowed);
    check(!names.has(o.name) && o.rigid_body?.type !== "ACTIVE" && !modifier(o, kind === "CLOTH" ? "SOFT_BODY" : "CLOTH"), "Use one solver per mesh");
    names.add(o.name);
    numbers(spec, "mass", .001);
    return o;
  }
  if (cloth !== undefined) {
    const o = deform(cloth, "CLOTH", "pin_group pin_vertices mass quality gravity_factor sewing collision");
    if ("pin_vertices" in cloth) check(!("pin_group" in cloth) && Array.isArray(cloth.pin_vertices) &&
      cloth.pin_vertices.every(i => Number.isInteger(i) && i >= 0 && i < o.data.vertices.length), "Invalid pin vertices", "INVALID_PIN_VERTICES");
    if ("pin_group" in cloth) check(typeof cloth.pin_group === "string" && o.vertex_groups.get(cloth.pin_group), "Unknown pin group");
    numbers(cloth, "quality", 1, 80);
    check(!("quality" in cloth) || Number.isInteger(cloth.quality), "Expected integer quality");
    numbers(cloth, "gravity_factor", -200, 200);
    if ("sewing" in cloth) {
      fields(cloth.sewing, "enabled force_max");
      check(typeof cloth.sewing.enabled === "boolean", "Expected sewing.enabled");
      numbers(cloth.sewing, "force_max");
    }
    if ("collision" in cloth) {
      fields(cloth.collision, "use_collision self_collision distance_min");
      numbers(cloth.collision, "distance_min", .001);
      for (const k of ["use_collision","self_collision"]) if (k in cloth.collision) check(typeof cloth.collision[k] === "boolean", `Expected boolean ${k}`);
    }
  }
  if (soft_body !== undefined) {
    const o = deform(soft_body, "SOFT_BODY", softFields + " goal_group");
    numbers(soft_body, "pull push goal_default", 0, 1);
    numbers(soft_body, "friction damping", 0, 50);
    if ("goal_group" in soft_body) check(typeof soft_body.goal_group === "string" && o.vertex_groups.get(soft_body.goal_group), "Unknown goal group");
  }
  for (const w of winds) {
    fields(w, "name location direction strength");
    const name = w.name ?? "Wind";
    check(typeof name === "string" && name.trim() && !names.has(name) && (!D.objects.get(name) || scene.objects.get(name)?.field?.type === "WIND"), "Invalid or conflicting wind name");
    names.add(name);
    check(Number.isFinite(w.strength) && (w.location === undefined || vector(w.location)) &&
      (w.direction === undefined || (vector(w.direction) && Math.hypot(...w.direction) > 0)), "Invalid wind");
  }
}

function inventory() {
  const simulations = [], colliders = [], forces = [], bodies = [];
  const world = scene.rigidbody_world;
  for (const o of Array.from(scene.objects).sort((a,b) => a.name < b.name ? -1 : 1)) {
    if (o.field && o.field.type !== "NONE") forces.push(o);
    if (modifier(o,"COLLISION") || o.rigid_body?.type === "PASSIVE") colliders.push(o);
    if (o.rigid_body) {
      bodies.push(o);
      if (o.rigid_body.type === "ACTIVE") simulations.push({o, kind:"RIGIDBODY", pc:world?.point_cache});
    }
    for (const m of o.modifiers) if (["CLOTH","SOFT_BODY"].includes(m.type) && (m.show_render || m.show_viewport))
      simulations.push({o, kind:m.type, m, pc:m.point_cache});
  }
  return {simulations, colliders, forces, bodies, world};
}

function assign(dest, source, keys) {
  for (const k of keys.split(" ")) if (k in source && dest[k] !== source[k]) dest[k] = source[k];
}

function setup() {
  scene.frame_start = frame_start;
  scene.frame_end = frame_end;
  scene.frame_step = 1;
  scene.render.fps = fps;
  scene.render.fps_base = 1;
  scene.render.frame_map_new = scene.render.frame_map_old;
  scene.gravity = [0,0,-9.81];
  scene.use_gravity = true;
  scene.frame_set(frame_start);
  const bodies = [...rigid_bodies];
  for (const c of colliders) {
    const o = scene.objects.get(c.object);
    assign(o, c, "location dimensions");
    const m = modifier(o,"COLLISION") || o.modifiers.new("Collision","COLLISION");
    m.show_render = m.show_viewport = true;
    o.collision.use = true;
    for (const [key, prop] of [["thickness","thickness_outer"],["friction","friction_factor"],["damping","damping_factor"]])
      if (key in c) o.collision[prop] = c[key];
    if (c.rigid_body) bodies.push({object:c.object,type:"PASSIVE"});
  }
  if (bodies.length && !scene.rigidbody_world) bpy.ops.rigidbody.world_add();
  for (const r of bodies) {
    const o = scene.objects.get(r.object);
    if (!o.rigid_body) {
      bpy.ops.object.select_all({action:"DESELECT"});
      C.view_layer.objects.active = o;
      o.select_set(true);
      bpy.ops.rigidbody.object_add({type:r.type});
    }
    assign(o.rigid_body, r, "type mass friction restitution collision_shape");
  }
  if (scene.rigidbody_world) {
    scene.rigidbody_world.substeps_per_frame = 10;
    scene.rigidbody_world.solver_iterations = 20;
  }
  if (cloth) {
    const o = scene.objects.get(cloth.object);
    const m = modifier(o,"CLOTH") || o.modifiers.new("Cloth","CLOTH");
    m.show_render = m.show_viewport = true;
    const s = m.settings;
    assign(s, cloth, "mass quality");
    if (cloth.pin_vertices) {
      const group = o.vertex_groups.get("BK.Pin") || o.vertex_groups.new({name:"BK.Pin"});
      group.remove({index:Array.from(o.data.vertices,v => v.index)});
      if (cloth.pin_vertices.length) group.add({index:cloth.pin_vertices, weight:1, type:"REPLACE"});
      s.vertex_group_mass = group.name;
    } else if (cloth.pin_group) s.vertex_group_mass = cloth.pin_group;
    if ("gravity_factor" in cloth) s.effector_weights.gravity = cloth.gravity_factor;
    if (cloth.sewing) {
      s.use_sewing_springs = cloth.sewing.enabled;
      if ("force_max" in cloth.sewing) s.sewing_force_max = cloth.sewing.force_max;
    }
    if (cloth.collision) {
      assign(m.collision_settings, cloth.collision, "use_collision distance_min");
      if ("self_collision" in cloth.collision) m.collision_settings.use_self_collision = cloth.collision.self_collision;
    }
  }
  if (soft_body) {
    const o = scene.objects.get(soft_body.object);
    const m = modifier(o,"SOFT_BODY") || o.modifiers.new("Soft Body","SOFT_BODY");
    m.show_render = m.show_viewport = true;
    const s = o.soft_body;
    assign(s, soft_body, softFields);
    s.use_stiff_quads = true;
    s.use_goal = !!soft_body.goal_group || "goal_default" in soft_body;
    s.vertex_group_goal = soft_body.goal_group || "";
  }
  for (const w of winds) {
    const name = w.name ?? "Wind";
    let o = scene.objects.get(name);
    if (!o) {
      bpy.ops.object.effector_add({type:"WIND", location:w.location || [0,0,0]});
      o = C.object;
      o.name = name;
    }
    if (w.location) o.location = w.location;
    o.field.strength = w.strength;
    if (w.direction) {
      const [x,y,z] = w.direction;
      o.rotation_mode = "XYZ";
      o.rotation_euler = [0,Math.atan2(Math.hypot(x,y),z),Math.atan2(y,x)];
    }
  }
  C.view_layer.update();
  const {simulations,world} = inventory();
  for (const pc of [...simulations.filter(s => s.m).map(s => s.pc), world?.point_cache])
    if (pc) assign(pc, {frame_start,frame_end,use_disk_cache:false}, "frame_start frame_end use_disk_cache");
}

function digest(input) {
  const text = JSON.stringify(input, (_, value) => {
    if (typeof value === "number") return Math.round(value * 1e6) / 1e6;
    if (value && typeof value === "object" && !Array.isArray(value))
      return Object.fromEntries(Object.keys(value).sort().map(k => [k,value[k]]));
    return value;
  });
  return [2166136261, 0x9e3779b9].map(seed => {
    for (let i=0; i<text.length; i++) seed = Math.imul(seed ^ text.charCodeAt(i), 16777619);
    return (seed >>> 0).toString(16).padStart(8,"0");
  }).join("");
}

function geometry(o) {
  const me = o.data;
  return {name:o.name, matrix:matrix(o).map(rounded), location:Array.from(o.location,rounded), scale:Array.from(o.scale),
    vertices:Array.from(me.vertices,v => Array.from(v.co,rounded)), edges:Array.from(me.edges,e => Array.from(e.vertices)),
    faces:Array.from(me.polygons,p => Array.from(p.vertices)), rigid:o.rigid_body && staticInputs(o.rigid_body)};
}

// Soft-body estimates are outputs even though Blender exposes writable RNA arrays.
const diagnostics = new Set(["location_mass_center","rotation_estimate","scale_estimate","use_diagnose","use_estimate_matrix"]);

function staticInputs(settings) {
  const values = {};
  for (const {identifier:key,is_readonly,array_length,type} of settings.rna_properties) {
    if (is_readonly || diagnostics.has(key) || !(key in settings)) continue;
    const value = settings[key];
    if (array_length) {
      values[key] = Array.from(value);
    } else if (type !== "POINTER" || !value) {
      values[key] = value;
    } else if (["collection","collision_collection","constraints"].includes(key)) {
      values[key] = [value.name, Array.from(value.all_objects,o => o.name).sort()];
    } else if (key === "rest_shape_key") {
      values[key] = [value.name, digest(Array.from(value.data,p => Array.from(p.co,rounded)))];
    } else {
      values[key] = value.name;
    }
  }
  if (settings.effector_weights) values.effectors = staticInputs(settings.effector_weights);
  return values;
}

function parameters({o,m,kind}) {
  if (!m) return staticInputs(o.rigid_body);
  const settings = staticInputs(kind === "CLOTH" ? m.settings : o.soft_body);
  const collision = m.collision_settings && staticInputs(m.collision_settings);
  const groups = new Map();
  for (const [key,name] of Object.entries({...settings,...collision})) {
    if (!key.startsWith("vertex_group_") || !name || groups.has(name)) continue;
    const group = o.vertex_groups.get(name);
    groups.set(name, group && Array.from(o.data.vertices,v => Array.from(v.groups).find(g => g.group === group.index)?.weight ?? 0));
  }
  const weights = groups.get(kind === "CLOTH" ? settings.vertex_group_mass : settings.vertex_group_goal) ?? null;
  return {...settings, ...pick(m,"show_render show_viewport"), collision, collection:collision?.collection,
    weights, group_weights:Object.fromEntries(groups)};
}

function cacheStatus(pc) {
  // Only read native info on isolated copies: it dirties soft-body snapshots.
  return {is_baked:!!pc?.is_baked, is_outdated:!!pc?.is_outdated,
    info:!pc ? "Missing cache" : action === "inspect" || action === "replay" ? pc.info : `Frames ${pc.frame_start}..${pc.frame_end}`};
}

function nativeStale(kind, outdated) {
  // Bullet sets this flag on ordinary frame evaluation in Baku 0.7.5.
  return kind !== "RIGIDBODY" && outdated;
}

function inputs(inv) {
  const clock = {...pick(scene,"frame_start frame_end use_gravity"), gravity:Array.from(scene.gravity),
    ...pick(scene.render,"fps fps_base frame_map_old frame_map_new")};
  const colliders = inv.colliders.map(o => {
    const m = modifier(o,"COLLISION");
    return {object:o.name, geometry:digest(geometry(o)), modifier:m && pick(m,"show_render show_viewport"),
      settings:o.collision && staticInputs(o.collision)};
  });
  const forces = inv.forces.map(o => ({object:o.name, matrix:matrix(o).map(rounded), location:Array.from(o.location,rounded),
    scale:Array.from(o.scale), ...staticInputs(o.field)}));
  const world = inv.world && {...staticInputs(inv.world), bodies:inv.bodies.map(geometry),
    joints:Array.from(inv.world.constraints?.all_objects ?? []).filter(o => o.rigid_body_constraint)
      .map(o => ({name:o.name, matrix:matrix(o).map(rounded), settings:staticInputs(o.rigid_body_constraint)}))
      .sort((a,b) => a.name < b.name ? -1 : 1)};
  const shared = digest({clock,colliders,forces,world});
  const simulations = inv.simulations.map(sim => {
    const {o,kind,pc} = sim;
    const settings = parameters(sim);
    const fingerprint = digest({kind,shared, mesh:sim.m && geometry(o), settings:sim.m && settings,
      cache:pc && pick(pc,"frame_start frame_end frame_step")});
    return {object:o.name,kind,settings,fingerprint,...cacheStatus(pc)};
  });
  return {clock, simulations, colliders, forces, winds:forces.filter(f => f.type === "WIND")};
}

function manifest() {
  try {
    const value = JSON.parse(scene["bk_sim_manifest"] || "{}");
    if (value && typeof value === "object" && !Array.isArray(value)) return value;
  } catch {}
  return {};
}

function verify(data, saved) {
  const issues = [];
  const simulations = data.simulations.map(({object,kind,fingerprint,is_baked,is_outdated}) => {
    const entry = saved[object];
    const baked = entry?.baked === true;
    const cached_fingerprint = entry?.fingerprint ?? null;
    const reasons = [];
    if (baked && (cached_fingerprint !== fingerprint || entry.kind !== kind)) reasons.push("input fingerprint changed");
    if (baked && nativeStale(kind,is_outdated)) reasons.push("native cache outdated");
    const code = reasons.length ? stale : unbaked;
    if (!baked) reasons.push("missing bake manifest entry");
    if (!is_baked) reasons.push("native cache not baked");
    if (reasons.length) issues.push({object,kind,code,reason:reasons.join("; "),expected_fingerprint:fingerprint,cached_fingerprint});
    return {object,kind,baked,fingerprint,cached_fingerprint,is_baked,is_outdated};
  });
  const remediation = ["Run bk sim bake before rendering or delivery."];
  if (!issues.some(i => i.code === stale)) remediation.push("For unbaked preview only, request --device CPU with allow_live_cpu: true.");
  return {ok:true,valid:!issues.length,simulations,issues,remediation};
}

function gate({issues,simulations,remediation}) {
  const code = issues.some(i => i.code === stale) ? stale : issues.length ? unbaked : null;
  const live = code === unbaked && purpose === "preview" && device === "CPU" && allow_live_cpu === true;
  const blocked = !!code && !live;
  return {ok:true,allowed:!blocked,blocked,live_cpu_fallback:live,issues,simulations,remediation:blocked ? remediation : [],
    ...(blocked ? {code} : {}), ...(live ? {warning:"Unbaked simulation is using live CPU evaluation for preview only; bake with bk sim bake before final render or delivery."} : {})};
}

function replay(selected) {
  const point_cache = Object.fromEntries(selected.map(({o,pc}) => [o.name,cacheStatus(pc)]));
  const requested = params.frames || Array.from({length:scene.frame_end-scene.frame_start+1},(_,i) => scene.frame_start+i);
  const frames = requested.map(frame => {
    scene.frame_set(frame);
    const dg = C.evaluated_depsgraph_get();
    const objects = Object.fromEntries(selected.map(({o,kind}) => {
      const ev = o.evaluated_get(dg), m = matrix(ev);
      if (kind === "RIGIDBODY") return [o.name,{matrix_world:m, translation:[m[3],m[7],m[11]]}];
      const me = ev.to_mesh();
      try {
        const vertices = Array.from(me.vertices, v => {
          const [x,y,z] = Array.from(v.co);
          return [0,4,8].map(i => m[i]*x + m[i+1]*y + m[i+2]*z + m[i+3]);
        });
        return [o.name,{vertices}];
      } finally { ev.to_mesh_clear(); }
    }));
    return {frame,objects};
  });
  return {ok:true,frames,point_cache};
}

let selected;
try {
  if (action === "setup") validateSetup();
  else if (action === "gate") {
    fields(params,"action purpose device allow_live_cpu");
    check(["CPU","GPU","AUTO"].includes(device) && ["render","preview","delivery"].includes(purpose) && typeof allow_live_cpu === "boolean", "Invalid gate parameters");
  } else if (["bake","bake_all","replay"].includes(action)) {
    fields(params,action === "replay" ? "action objects frames" : action === "bake" ? "action objects" : "action");
    const {simulations} = inventory();
    const names = params.objects;
    check(names === undefined || (Array.isArray(names) && names.length && names.every(n => simulations.some(s => s.o.name === n))), "Unknown simulation selection", "SIM_OBJECT_NOT_FOUND");
    selected = simulations.filter(s => !names || names.includes(s.o.name));
    check(selected.length && selected.every(s => s.pc), "No matching simulation caches", "NO_SIMULATION");
    if (action !== "replay") check(selected.every(s => !s.pc.use_disk_cache), "Use sim setup to configure embedded caches before baking");
    check(scene.frame_end > scene.frame_start, "Invalid scene range", "INVALID_FRAME_RANGE");
    if ("frames" in params) check(Array.isArray(params.frames) && params.frames.length && params.frames.every(f => Number.isInteger(f) && f >= scene.frame_start && f <= scene.frame_end), "Invalid replay frames", "INVALID_FRAME_RANGE");
  } else {
    check(["inspect","verify"].includes(action), `Unknown sim action: ${action}`);
    fields(params,"action");
  }
} catch (error) {
  if (!error.code) throw error;
  return {ok:false,changed:false,error};
}

const original = scene.frame_current;
if (action === "setup") setup();
const inv = inventory();
if (inv.simulations.length && scene.frame_current !== scene.frame_start) scene.frame_set(scene.frame_start);
const saved = manifest();
if (action === "bake" || action === "bake_all") {
  const kinds = new Set(selected.map(s => s.kind));
  for (const kind of ["RIGIDBODY","SOFT_BODY","CLOTH"]) {
    if (!kinds.has(kind)) continue;
    const rigid = kind === "RIGIDBODY";
    const objects = selected.filter(s => s.kind === kind).map(s => s.o.name);
    const result = await ba.bake.physics({kind,frame_start:scene.frame_start,frame_end:scene.frame_end,
      solver:rigid ? "BULLET" : "BLENDER",overwrite:true,to_keyframes:false,...(rigid ? {} : {objects})});
    if (result.errors.length || !(result.count > 0)) throw new Error(`Bake failed: ${JSON.stringify(result)}`);
  }
  scene.frame_set(scene.frame_start);
  const data = inputs(inventory());
  const entries = data.simulations.filter(s => (s.kind === "RIGIDBODY" && kinds.has(s.kind)) || selected.some(t => t.o.name === s.object));
  for (const s of entries) {
    if (!s.is_baked || nativeStale(s.kind,s.is_outdated)) throw new Error(`Invalid bake for ${s.object}`);
    Object.defineProperty(saved,s.object,{enumerable:true,configurable:true,value:{kind:s.kind,fingerprint:s.fingerprint,baked:true,
      ...pick(data.clock,"frame_start frame_end fps"),solver:s.kind === "RIGIDBODY" ? "BULLET" : "BLENDER"}});
  }
  scene["bk_sim_manifest"] = JSON.stringify(saved);
  return {ok:true,changed:true,manifest:saved,simulations:entries};
}
try {
  if (action === "replay") return replay(selected);
  const data = inputs(inv);
  if (action === "setup" || action === "inspect") return {ok:true,changed:action === "setup",...data,manifest:saved};
  const report = verify(data,saved);
  return action === "gate" ? gate(report) : report;
} finally {
  if (action !== "setup" && original !== scene.frame_current) scene.frame_set(original);
}
