// Baku Kit preview scene preparation (Psychoscript, runs inside ba script.run).
// Mutates only the currently open disposable copy of a .blend scene; never saves it.
//
// params:
//   view: "front"|"back"|"left"|"right"|"top"|"bottom"|"isometric"
//         (Z up; front looks +Y from -Y; isometric is at +X,-Y,+Z; top/bottom keep +Y up)
//   target: [x,y,z] meters
//   ortho_scale: positive meters (orthographic), OR lens (mm) + distance (m) (perspective)
//   resolution?: square pixel size, 16..8192 (default 1024)
//   focus?: bk_id string/number; only active-scene geometry objects with Object["bk_id"] matching render
//   wireframe?: boolean (default false)
// Physical inputs (target, ortho_scale, distance, resolution-independent lengths) are meters.
// Returns { camera: "BK_Preview_Camera", settings: {...} } in meters for the caller's render.frame.
// Requires an open disposable copy of a saved .blend; never saves the scene.
// Generated helpers are tagged with _bk_preview_generated; source name collisions fail explicitly.

function fail(message) {
  throw new Error("preview: " + message);
}

const VIEWS = {
  front: [0, -1, 0],
  back: [0, 1, 0],
  left: [-1, 0, 0],
  right: [1, 0, 0],
  top: [0, 0, 1],
  bottom: [0, 0, -1],
  isometric: [1, -1, 1],
};

function normalize(v) {
  const l = Math.sqrt(v[0] * v[0] + v[1] * v[1] + v[2] * v[2]);
  if (!(l > 0)) fail("internal zero-length vector");
  return [v[0] / l, v[1] / l, v[2] / l];
}

function cross(a, b) {
  return [
    a[1] * b[2] - a[2] * b[1],
    a[2] * b[0] - a[0] * b[2],
    a[0] * b[1] - a[1] * b[0],
  ];
}

function scaleAdd(base, ...terms) {
  const out = [base[0], base[1], base[2]];
  for (const term of terms) {
    const k = term[0];
    const v = term[1];
    out[0] += k * v[0];
    out[1] += k * v[1];
    out[2] += k * v[2];
  }
  return out;
}

function finiteNumber(value, name, positive) {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    fail(name + " must be a finite number");
  }
  if (positive && !(value > 0)) fail(name + " must be greater than zero");
  return value;
}

function vector3(value, name) {
  if (!Array.isArray(value) || value.length !== 3) {
    fail(name + " must be an array of three numbers");
  }
  const out = [];
  for (let i = 0; i < 3; i++) out.push(finiteNumber(value[i], name + "[" + i + "]", false));
  return out;
}

const p = (typeof params === "object" && params !== null) ? params : {};
const view = p.view;
if (typeof view !== "string" || !Object.prototype.hasOwnProperty.call(VIEWS, view)) {
  fail("params.view must be one of front, back, left, right, top, bottom, isometric (got " + JSON.stringify(view) + ")");
}
const target = vector3(p.target, "params.target");

const hasOrtho = p.ortho_scale !== undefined && p.ortho_scale !== null;
const hasLens = p.lens !== undefined && p.lens !== null;
const hasDistance = p.distance !== undefined && p.distance !== null;
let perspective = false;
let orthoScale = null;
let lens = null;
let distance = null;
if (hasLens || hasDistance) {
  if (!hasLens || !hasDistance) {
    fail("perspective framing requires both params.lens (mm) and params.distance (m)");
  }
  if (hasOrtho) {
    fail("pass either params.ortho_scale or params.lens + params.distance, not both");
  }
  lens = finiteNumber(p.lens, "params.lens", true);
  distance = finiteNumber(p.distance, "params.distance", true);
  perspective = true;
} else {
  if (!hasOrtho) fail("params.ortho_scale (m) is required unless lens + distance are supplied");
  orthoScale = finiteNumber(p.ortho_scale, "params.ortho_scale", true);
}

let resolution = 1024;
if (p.resolution !== undefined && p.resolution !== null) {
  if (typeof p.resolution !== "number" || !Number.isInteger(p.resolution) || p.resolution < 16 || p.resolution > 8192) {
    fail("params.resolution must be an integer from 16 through 8192");
  }
  resolution = p.resolution;
}

let wireframe = false;
if (p.wireframe !== undefined && p.wireframe !== null) {
  if (typeof p.wireframe !== "boolean") fail("params.wireframe must be a boolean");
  wireframe = p.wireframe;
}

let focus = null;
if (p.focus !== undefined && p.focus !== null) {
  if (typeof p.focus !== "string" && typeof p.focus !== "number") {
    fail("params.focus must be a string or number bk_id");
  }
  focus = p.focus;
  if (focus === "") fail("params.focus must not be empty");
}

const sc = C.scene;
if (!sc) fail("no open scene");
if (!D.filepath) fail("open a disposable copy of an existing .blend scene (session.open) before running preview preparation");
const unitScale = sc.unit_settings.system === "METRIC" ? sc.unit_settings.scale_length : 1;
if (!(unitScale > 0) || !Number.isFinite(unitScale)) {
  fail("scene unit_settings.scale_length must be a positive finite number");
}
const metersToBu = 1.0 / unitScale;

const GEOMETRY_TYPES = {
  MESH: true,
  CURVE: true,
  SURF: true,
  FONT: true,
  META: true,
  VOLUME: true,
  CURVES: true,
  POINTCLOUD: true,
  GPENCIL: true,
  GREASEPENCIL: true,
};

const HELPER_TAG = "_bk_preview_generated";
const HELPER_TAG_VALUE = "preview-v1";
function isGeneratedHelper(idBlock) {
  return idBlock.keys().includes(HELPER_TAG) && idBlock[HELPER_TAG] === HELPER_TAG_VALUE;
}
function tagGeneratedHelper(idBlock) {
  idBlock[HELPER_TAG] = HELPER_TAG_VALUE;
  return idBlock;
}

const HELPER_OBJECT_NAMES = ["BK_Preview_Camera", "BK_Preview_Key", "BK_Preview_Fill", "BK_Preview_Rim"];
const before = [...sc.objects];
if (before.length === 0) fail("open a disposable copy of an existing .blend scene before running preview preparation");

// Remove only tagged preview helpers generated by an earlier run in this scene.
for (const o of before) {
  if (isGeneratedHelper(o) && HELPER_OBJECT_NAMES.includes(o.name)) {
    D.objects.remove(o, { do_unlink: true });
  }
}

// Fail explicitly on source name collisions before changing visibility or materials.
const objectNamesNeeded = wireframe ? ["BK_Preview_Camera"] : HELPER_OBJECT_NAMES;
for (const name of objectNamesNeeded) {
  const existing = D.objects.get(name);
  if (existing) {
    if (isGeneratedHelper(existing)) {
      fail("preview helper name " + JSON.stringify(name) + " is already used outside the active scene");
    }
    fail("source object named " + JSON.stringify(name) + " conflicts with a preview helper; rename it before previewing");
  }
}
function preflightData(coll, name, kind) {
  const existing = coll.get(name);
  if (existing && !isGeneratedHelper(existing)) {
    fail("source " + kind + " datablock named " + JSON.stringify(name) + " conflicts with a preview helper; rename it before previewing");
  }
}
preflightData(D.cameras, "BK_Preview_Camera", "camera");
preflightData(D.worlds, "BK_Preview_World", "world");
if (wireframe) {
  preflightData(D.materials, "BK_Preview_Wire_Surface", "material");
  preflightData(D.materials, "BK_Preview_Wire_Edge", "material");
} else {
  for (const name of ["BK_Preview_Key", "BK_Preview_Fill", "BK_Preview_Rim"]) preflightData(D.lights, name, "light");
}
function helperData(coll, name, kind, create) {
  let block = coll.get(name);
  if (block) {
    if (!isGeneratedHelper(block)) {
      fail("source " + kind + " datablock named " + JSON.stringify(name) + " conflicts with a preview helper; rename it before previewing");
    }
    return block;
  }
  block = create();
  tagGeneratedHelper(block);
  return block;
}

const sceneObjects = [...sc.objects];
const allObjects = sceneObjects;
const geometry = sceneObjects.filter((o) => !!GEOMETRY_TYPES[o.type]);

function baseHidden(ob) {
  if (!ob.keys().includes("_bk_preview_base_hide")) {
    ob["_bk_preview_base_hide"] = ob.hide_render ? 1 : 0;
  }
  return !!ob["_bk_preview_base_hide"];
}

const baseHiddenMap = Object.create(null);
for (const o of geometry) baseHiddenMap[o.name] = baseHidden(o);

let matched = [];
let visible = [];
if (focus !== null) {
  matched = sceneObjects.filter((o) => o.keys().includes("bk_id") && o["bk_id"] === focus);
  if (matched.length > 1) fail("ambiguous bk_id " + JSON.stringify(focus));
  if (matched.length && !GEOMETRY_TYPES[matched[0].type]) fail("focus must identify geometry");
  if (matched.length === 0) {
    const ids = geometry.filter((o) => o.keys().includes("bk_id")).map((o) => String(o["bk_id"]));
    fail("no geometry with bk_id " + JSON.stringify(focus) + "; available bk_ids: " + (ids.length ? ids.join(", ") : "(none)"));
  }
  visible = matched.filter((o) => !baseHiddenMap[o.name]);
  if (visible.length === 0) fail("all geometry with bk_id " + JSON.stringify(focus) + " is hidden in the source scene");
} else {
  visible = geometry.filter((o) => !baseHiddenMap[o.name]);
}
if (visible.length === 0) fail("the scene has no visible geometry to preview");

const visibleSet = Object.create(null);
for (const o of visible) visibleSet[o.name] = true;
for (const o of geometry) o.hide_render = !visibleSet[o.name];

// Preview owns the lighting: mute source lights and replace the world.
const mutedLights = [];
for (const o of allObjects) {
  if (o.type === "LIGHT") {
    o.hide_render = true;
    mutedLights.push(o.name);
  }
}

function worldFor(color, strength) {
  const world = helperData(D.worlds, "BK_Preview_World", "world", () => D.worlds.new("BK_Preview_World"));
  world.use_nodes = true;
  const nt = world.node_tree;
  nt.nodes.clear();
  const out = nt.nodes.new("ShaderNodeOutputWorld");
  const bg = nt.nodes.new("ShaderNodeBackground");
  bg.inputs.get("Color").default_value = [color[0], color[1], color[2], 1.0];
  bg.inputs.get("Strength").default_value = strength;
  nt.links.new(bg.outputs.get("Background"), out.inputs.get("Surface"));
  sc.world = world;
  return world;
}

// Rotation basis: camera right, image up, and camera back (target -> camera).
const axis = VIEWS[view];
const dir = normalize(axis);
const upHint = (view === "top" || view === "bottom") ? [0, 1, 0] : [0, 0, 1];
const forward = [-dir[0], -dir[1], -dir[2]];
const right = normalize(cross(forward, upHint));
const up = normalize(cross(right, forward));

let camDistanceM;
if (perspective) {
  camDistanceM = distance;
} else {
  camDistanceM = Math.max(2.0, 10.0 * orthoScale);
}
const camLocationM = [
  target[0] + dir[0] * camDistanceM,
  target[1] + dir[1] * camDistanceM,
  target[2] + dir[2] * camDistanceM,
];
const targetBu = [target[0] * metersToBu, target[1] * metersToBu, target[2] * metersToBu];
const camLocationBu = [
  camLocationM[0] * metersToBu,
  camLocationM[1] * metersToBu,
  camLocationM[2] * metersToBu,
];
const clipStartM = Math.max(0.001, camDistanceM * 0.001);
const clipEndM = camDistanceM * 100.0 + 1000.0;

const camData = helperData(D.cameras, "BK_Preview_Camera", "camera", () => D.cameras.new("BK_Preview_Camera"));
camData.type = perspective ? "PERSP" : "ORTHO";
camData.sensor_fit = "HORIZONTAL";
camData.sensor_width = 36.0;
camData.clip_start = clipStartM * metersToBu;
camData.clip_end = clipEndM * metersToBu;
camData.shift_x = 0.0;
camData.shift_y = 0.0;
if (perspective) {
  camData.lens = lens;
} else {
  camData.ortho_scale = orthoScale * metersToBu;
}
const camOb = D.objects.new("BK_Preview_Camera", camData);
tagGeneratedHelper(camOb);
sc.collection.objects.link(camOb);
camOb.location = camLocationBu;
camOb.rotation_euler = Matrix([
  [right[0], up[0], dir[0]],
  [right[1], up[1], dir[1]],
  [right[2], up[2], dir[2]],
]).to_euler("XYZ").toArray();
sc.camera = camOb;

// Render/scene settings shared by all previews.
sc.render.engine = "CYCLES";
sc.cycles.device = "CPU";
sc.cycles.samples = 16;
sc.cycles.use_denoising = false;
sc.render.resolution_x = resolution;
sc.render.resolution_y = resolution;
sc.render.resolution_percentage = 100;
sc.render.pixel_aspect_x = 1.0;
sc.render.pixel_aspect_y = 1.0;
sc.render.film_transparent = false;
sc.render.image_settings.file_format = "PNG";
sc.render.image_settings.color_mode = "RGB";
sc.render.image_settings.color_depth = "8";
sc.render.use_freestyle = false;
if (C.view_layer) C.view_layer.use_freestyle = false;
sc.render.use_compositing = false;
sc.render.use_sequencer = false;
sc.render.dither_intensity = 0;
sc.view_settings.view_transform = "Standard";
sc.view_settings.look = "None";
sc.view_settings.exposure = 0.0;
sc.view_settings.gamma = 1.0;

const frameSpanM = perspective ? (distance * 36.0 / lens) : orthoScale;
const frameSpanBu = frameSpanM * metersToBu;
const worldPerPixelM = frameSpanM / resolution;
let wireThicknessPx = null;
let wireThicknessM = null;
const studioLights = [];
const worldInfo = {};

if (wireframe) {
  const visibleNonMesh = visible.filter((o) => o.type !== "MESH");
  if (visibleNonMesh.length > 0) {
    fail("wireframe preview supports visible mesh geometry only; found " + visibleNonMesh.map((o) => o.name + " (" + o.type + ")").join(", "));
  }
  worldFor([1.0, 1.0, 1.0], 1.0);
  worldInfo.color = [1.0, 1.0, 1.0];
  worldInfo.strength = 1.0;

  function emissionMaterial(name, color, strength) {
    const mat = helperData(D.materials, name, "material", () => D.materials.new(name));
    mat.use_nodes = true;
    const nt = mat.node_tree;
    nt.nodes.clear();
    const out = nt.nodes.new("ShaderNodeOutputMaterial");
    const em = nt.nodes.new("ShaderNodeEmission");
    em.inputs.get("Color").default_value = [color[0], color[1], color[2], 1.0];
    em.inputs.get("Strength").default_value = strength;
    nt.links.new(em.outputs.get("Emission"), out.inputs.get("Surface"));
    return mat;
  }
  const surfaceMat = emissionMaterial("BK_Preview_Wire_Surface", [1.0, 1.0, 1.0], 1.0);
  const edgeMat = emissionMaterial("BK_Preview_Wire_Edge", [0.0, 0.0, 0.0], 1.0);
  wireThicknessPx = 3.0;
  wireThicknessM = wireThicknessPx * worldPerPixelM;
  const wireThicknessBu = wireThicknessM * metersToBu;

  const seenMesh = {};
  for (const ob of visible) {
    const meshName = ob.data.name;
    if (!seenMesh[meshName]) {
      ob.data.materials.clear();
      ob.data.materials.append(surfaceMat);
      ob.data.materials.append(edgeMat);
      for (const poly of ob.data.polygons) poly.material_index = 0;
      seenMesh[meshName] = true;
    }
    for (const mod of [...ob.modifiers]) {
      if (mod.name === "BK_Preview_Wireframe") ob.modifiers.remove(mod);
    }
    const m = ob.matrix_world;
    const sx = Math.sqrt(m[0][0] * m[0][0] + m[1][0] * m[1][0] + m[2][0] * m[2][0]);
    const sy = Math.sqrt(m[0][1] * m[0][1] + m[1][1] * m[1][1] + m[2][1] * m[2][1]);
    const sz = Math.sqrt(m[0][2] * m[0][2] + m[1][2] * m[1][2] + m[2][2] * m[2][2]);
    const avgScale = Math.max(1e-9, (sx + sy + sz) / 3.0);
    const mod = ob.modifiers.new("BK_Preview_Wireframe", "WIREFRAME");
    mod.thickness = wireThicknessBu / avgScale;
    mod.use_replace = false;
    mod.use_even_offset = true;
    mod.use_relative_offset = false;
    mod.use_boundary = true;
    mod.offset = 1.0;
    mod.material_offset = 1;
  }
} else {
  const bgColor = [0.13, 0.145, 0.17];
  const bgStrength = 1.0;
  worldFor(bgColor, bgStrength);
  worldInfo.color = bgColor;
  worldInfo.strength = bgStrength;

  const rig = [
    { name: "BK_Preview_Key", energy: 1.5, angle: 0.05, dir: scaleAdd([0, 0, 0], [-0.85, right], [1.15, up], [1.25, dir]) },
    { name: "BK_Preview_Fill", energy: 0.55, angle: 0.10, dir: scaleAdd([0, 0, 0], [1.15, right], [-0.15, up], [1.10, dir]) },
    { name: "BK_Preview_Rim", energy: 0.9, angle: 0.04, dir: scaleAdd([0, 0, 0], [0.50, right], [0.90, up], [-1.50, dir]) },
  ];
  for (const item of rig) {
    const ld = helperData(D.lights, item.name, "light", () => D.lights.new(item.name, "SUN"));
    ld.type = "SUN";
    ld.energy = item.energy;
    ld.angle = item.angle;
    ld.color = [1.0, 1.0, 1.0];
    const lo = D.objects.new(item.name, ld);
    tagGeneratedHelper(lo);
    sc.collection.objects.link(lo);
    const toLight = normalize(item.dir);
    const travel = [-toLight[0], -toLight[1], -toLight[2]];
    lo.location = [
      targetBu[0] + toLight[0] * frameSpanBu,
      targetBu[1] + toLight[1] * frameSpanBu,
      targetBu[2] + toLight[2] * frameSpanBu,
    ];
    lo.rotation_euler = Vector(travel).to_track_quat("-Z", "Y").to_euler();
    studioLights.push({
      name: item.name,
      type: "SUN",
      energy: item.energy,
      angle: item.angle,
      direction: toLight,
    });
  }
}

return {
  camera: "BK_Preview_Camera",
  settings: {
    view: view,
    target: target,
    mode: perspective ? "perspective" : "orthographic",
    camera_type: perspective ? "PERSP" : "ORTHO",
    location: camLocationM,
    rotation_euler: Array.from(camOb.rotation_euler),
    ortho_scale: perspective ? null : orthoScale,
    lens_mm: perspective ? lens : null,
    distance: camDistanceM,
    sensor_width_mm: 36.0,
    clip_start: clipStartM,
    clip_end: clipEndM,
    resolution: resolution,
    resolution_x: resolution,
    resolution_y: resolution,
    frame_m: frameSpanM,
    pixels_per_meter: resolution / frameSpanM,
    unit_scale_length: unitScale,
    samples: sc.cycles.samples,
    engine: sc.render.engine,
    cycles_device: sc.cycles.device,
    film_transparent: false,
    wireframe: wireframe,
    wireframe_thickness_px: wireThicknessPx,
    wireframe_thickness_m: wireThicknessM,
    focus: focus,
    focused_objects: matched.map((o) => o.name),
    muted_lights: mutedLights,
    visible_objects: visible.map((o) => o.name),
    hidden_objects: geometry.filter((o) => !visibleSet[o.name]).map((o) => o.name),
    world: worldInfo,
    studio_lights: studioLights,
  },
};
