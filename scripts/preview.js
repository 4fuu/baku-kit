// Baku Kit preview scene preparation (Psychoscript, runs inside ba script.run).
// Mutates only the currently open disposable copy of a .blend scene; never saves it.
//
// params:
//   view: "front"|"back"|"left"|"right"|"top"|"bottom"|"isometric"
//         (Z up; front looks +Y from -Y; isometric is at +X,-Y,+Z; top/bottom keep +Y up)
//   target: [x,y,z] meters
//   ortho_scale: positive meters (orthographic), OR lens (mm) + distance (m) (perspective)
//   resolution?: square pixel size, 16..8192 (default 1024)
//   focus?: bk_id string/number; only geometry objects with Object["bk_id"] matching are rendered
//   wireframe?: boolean (default false)
// Returns { camera: "BK_Preview_Camera", settings: {...} } for the caller's render.frame.
// Requires an open disposable copy of a saved .blend; never saves the scene.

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

function dot(a, b) {
  return a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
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
  focus = String(p.focus);
  if (focus.length === 0) fail("params.focus must not be empty");
}

const sc = C.scene;
if (!sc) fail("no open scene");
if (!D.filepath) fail("open a disposable copy of an existing .blend scene (session.open) before running preview preparation");
if (D.objects.length === 0) fail("open a disposable copy of an existing .blend scene before running preview preparation");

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

// Remove preview-owned helper objects from an earlier run, if any.
for (const name of ["BK_Preview_Key", "BK_Preview_Fill", "BK_Preview_Rim", "BK_Preview_Camera"]) {
  const old = D.objects.get(name);
  if (old) D.objects.remove(old, { do_unlink: true });
}

const allObjects = [...D.objects];
const geometry = allObjects.filter((o) => !!GEOMETRY_TYPES[o.type]);

function baseHidden(ob) {
  if (!ob.keys().includes("_bk_preview_base_hide")) {
    ob["_bk_preview_base_hide"] = ob.hide_render ? 1 : 0;
  }
  return !!ob["_bk_preview_base_hide"];
}

const baseHiddenMap = {};
for (const o of geometry) baseHiddenMap[o.name] = baseHidden(o);

let matched = [];
let visible = [];
if (focus !== null) {
  matched = geometry.filter((o) => o.keys().includes("bk_id") && String(o["bk_id"]) === focus);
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

const visibleSet = {};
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
  let world = D.worlds.get("BK_Preview_World");
  if (!world) world = D.worlds.new("BK_Preview_World");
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

let camDistance;
if (perspective) {
  camDistance = distance;
} else {
  camDistance = Math.max(2.0, 10.0 * orthoScale);
}
const camLocation = [
  target[0] + dir[0] * camDistance,
  target[1] + dir[1] * camDistance,
  target[2] + dir[2] * camDistance,
];
const clipStart = Math.max(0.001, camDistance * 0.001);
const clipEnd = camDistance * 100.0 + 1000.0;

let camData = D.cameras.get("BK_Preview_Camera");
if (!camData) camData = D.cameras.new("BK_Preview_Camera");
camData.type = perspective ? "PERSP" : "ORTHO";
camData.sensor_fit = "HORIZONTAL";
camData.sensor_width = 36.0;
camData.clip_start = clipStart;
camData.clip_end = clipEnd;
camData.shift_x = 0.0;
camData.shift_y = 0.0;
if (perspective) {
  camData.lens = lens;
} else {
  camData.ortho_scale = orthoScale;
}
const camOb = D.objects.new("BK_Preview_Camera", camData);
sc.collection.objects.link(camOb);
camOb.location = camLocation;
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

const frameSpan = perspective ? (distance * 36.0 / lens) : orthoScale;
const worldPerPixel = frameSpan / resolution;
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
    let mat = D.materials.get(name);
    if (!mat) mat = D.materials.new(name);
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
  wireThicknessM = wireThicknessPx * worldPerPixel;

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
    mod.thickness = wireThicknessM / avgScale;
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
    const ld = D.lights.get(item.name) || D.lights.new(item.name, "SUN");
    ld.type = "SUN";
    ld.energy = item.energy;
    ld.angle = item.angle;
    ld.color = [1.0, 1.0, 1.0];
    const lo = D.objects.new(item.name, ld);
    sc.collection.objects.link(lo);
    const toLight = normalize(item.dir);
    const travel = [-toLight[0], -toLight[1], -toLight[2]];
    lo.location = [
      target[0] + toLight[0] * frameSpan,
      target[1] + toLight[1] * frameSpan,
      target[2] + toLight[2] * frameSpan,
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
    location: camLocation,
    rotation_euler: Array.from(camOb.rotation_euler),
    ortho_scale: orthoScale,
    lens: lens,
    distance: camDistance,
    sensor_width: 36.0,
    clip_start: clipStart,
    clip_end: clipEnd,
    resolution: resolution,
    resolution_x: resolution,
    resolution_y: resolution,
    frame_m: frameSpan,
    pixels_per_meter: resolution / frameSpan,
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
