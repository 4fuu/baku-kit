// GLB import/export and manual part labeling for `ba script.run` (Psychoscript, no imports).
// Params (global `params` object):
//   { action: "import", path: string, labels?: { <id|name|baseName>: string } }
//   { action: "export", path: string }
//   { action: "label", labels: { <id|name>: string } }
// Returns { action, path?, scale, parts } with parts sorted by name:
//   { id, label, name, parent, type }.
// IDs and labels match scripts/inspect.js: bk_id/bk_label custom properties,
// label falls back to object name, and `scale` is inspect.js's METRIC
// unit_settings.scale_length factor. Geometry, bounds and pivots come from
// scripts/inspect.js; this script does not duplicate geometry reads.
//
// Import scales imported roots once by 1/scale, manages unique nonempty string
// bk_id values on imported parts only (first sorted valid id kept, duplicates
// and missing/invalid ids get deterministic -2/-3/slug ids; pre-existing scene
// ids are reserved), and applies labels only to imported parts. Existing scene
// parts are not modified.
//
// Export requires an open disposable copy of a .blend scene (D.filepath, as in
// preview.js). It mutates that copy in place: scales active-scene roots once
// (location/delta_location/scale; delta_scale multiplies scale and is left
// unchanged), manages unique ids/labels, removes every custom property except
// public bk_id/bk_label part metadata from active-scene objects, mesh data,
// mesh and object-linked materials, and the active scene, then runs native
// glTF export_extras for the active scene only. Active-scene objects must be
// MESH or EMPTY objects. For mechanical scenes, export_copy validates the
// private track list and publishes only the frame rate and last frame.
// The in-memory export copy is not restored; .blend files are never saved here.

const clean = (value) => (value === 0 ? 0 : value);

function fail(message) {
  throw new Error("glb.js: " + message);
}

function idValue(raw) {
  if (raw === undefined || raw === null) return null;
  if (typeof raw === "string" || typeof raw === "boolean") return raw;
  if (typeof raw === "number") return Number.isFinite(raw) ? clean(raw) : String(raw);
  if (typeof raw === "object" && raw !== null && typeof raw.name === "string") return raw.name;
  return String(raw);
}

function labelValue(ob, raw) {
  if (raw === undefined || raw === null) return ob.name;
  if (typeof raw === "string") return raw;
  if (typeof raw === "number" || typeof raw === "boolean") return String(raw);
  if (typeof raw === "object" && raw !== null && typeof raw.name === "string") return raw.name;
  return String(raw);
}

function validId(raw) {
  return typeof raw === "string" && raw.trim().length > 0;
}

function slug(name) {
  const text = String(name);
  let out = "";
  let dash = false;
  for (let i = 0; i < text.length; i++) {
    const ch = text.charCodeAt(i);
    let c = "";
    if (ch >= 65 && ch <= 90) c = String.fromCharCode(ch + 32);
    else if ((ch >= 97 && ch <= 122) || (ch >= 48 && ch <= 57)) c = String.fromCharCode(ch);
    if (c.length === 0) {
      if (out.length > 0) dash = true;
    } else {
      if (dash && out.length > 0) out += "-";
      dash = false;
      out += c;
    }
  }
  return out.length > 0 ? out : "part";
}

function allocateId(base, used) {
  if (!used.has(base)) {
    used.add(base);
    return base;
  }
  let n = 2;
  while (used.has(base + "-" + n)) n++;
  const id = base + "-" + n;
  used.add(id);
  return id;
}

function baseObjectName(name) {
  const dot = name.lastIndexOf(".");
  if (dot <= 0 || dot === name.length - 1) return name;
  const suffix = name.slice(dot + 1);
  if (suffix.length < 3) return name;
  for (let i = 0; i < suffix.length; i++) {
    const ch = suffix.charCodeAt(i);
    if (ch < 48 || ch > 57) return name;
  }
  return name.slice(0, dot);
}

function sceneWorldScale() {
  const settings = C.scene.unit_settings;
  if (
    settings !== null &&
    settings !== undefined &&
    settings.system === "METRIC" &&
    Number.isFinite(settings.scale_length) &&
    settings.scale_length > 0
  ) {
    return settings.scale_length;
  }
  return 1;
}

function labelEntries(raw) {
  if (raw === undefined || raw === null) return [];
  if (typeof raw !== "object" || Array.isArray(raw)) fail("params.labels must be an object");
  const entries = [];
  for (const key of Object.keys(raw)) {
    const value = raw[key];
    if (typeof key !== "string" || key.length === 0) fail("label target must be a nonempty string");
    if (typeof value !== "string") fail("label for '" + key + "' must be a string");
    entries.push({ key: key, value: value });
  }
  return entries;
}

function clearProps(id) {
  const keys = id.keys();
  for (let i = 0; i < keys.length; i++) delete id[keys[i]];
}

function sceneParts(scene) {
  const seen = new Set();
  const objects = [];
  const add = (ob) => {
    if (ob === null || ob === undefined) return;
    if (seen.has(ob.name)) return;
    seen.add(ob.name);
    objects.push(ob);
  };
  for (const ob of scene.objects) {
    if (ob.type !== "MESH") continue;
    add(ob);
    let parent = ob.parent;
    while (parent !== null && parent !== undefined) {
      if (parent.type === "EMPTY") add(parent);
      parent = parent.parent;
    }
  }
  objects.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  return objects;
}

function partInfo(ob) {
  const parent = ob.parent;
  return {
    id: idValue(ob["bk_id"]),
    label: labelValue(ob, ob["bk_label"]),
    name: ob.name,
    parent: parent ? idValue(parent["bk_id"]) : null,
    type: ob.type,
  };
}

function partsInfo(objects) {
  const parts = [];
  for (let i = 0; i < objects.length; i++) parts.push(partInfo(objects[i]));
  parts.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  return parts;
}

function planIds(items, reserved, getName, getRaw) {
  const used = new Set();
  for (let i = 0; i < reserved.length; i++) {
    if (validId(reserved[i])) used.add(reserved[i]);
  }
  const plan = new Map();
  for (let i = 0; i < items.length; i++) {
    const item = items[i];
    const raw = getRaw(item);
    if (validId(raw) && !used.has(raw)) {
      used.add(raw);
      plan.set(item, raw);
    }
  }
  for (let i = 0; i < items.length; i++) {
    const item = items[i];
    if (plan.has(item)) continue;
    const raw = getRaw(item);
    const base = validId(raw) ? raw : slug(getName(item));
    plan.set(item, allocateId(base, used));
  }
  return plan;
}

// Apply a uniform world scale once to a root object. Blender multiplies scale
// by delta_scale, so delta_scale stays unchanged while location and
// delta_location are both scaled; delta_scale then contributes exactly once.
function scaleRoot(ob, factor) {
  if (factor === 1) return;
  const loc = ob.location;
  ob.location = [loc[0] * factor, loc[1] * factor, loc[2] * factor];
  const dl = ob.delta_location;
  ob.delta_location = [dl[0] * factor, dl[1] * factor, dl[2] * factor];
  const scale = ob.scale;
  ob.scale = [scale[0] * factor, scale[1] * factor, scale[2] * factor];
}

// Parent outside the active scene: scale the world matrix instead (Baku takes
// the 16 floats column-major here).
function scaleRootWorld(ob, factor) {
  if (factor === 1) return;
  const mw = ob.matrix_world;
  const flat = [];
  for (let c = 0; c < 4; c++) {
    for (let r = 0; r < 4; r++) {
      const value = mw[r][c];
      flat.push(r < 3 ? value * factor : value);
    }
  }
  ob.matrix_world = flat;
}

function scaleSceneRoots(sceneObjects, factor) {
  if (factor === 1) return;
  const inScene = new Set();
  for (let i = 0; i < sceneObjects.length; i++) inScene.add(sceneObjects[i]);
  for (let i = 0; i < sceneObjects.length; i++) {
    const ob = sceneObjects[i];
    const parent = ob.parent;
    if (parent === null || parent === undefined) scaleRoot(ob, factor);
    else if (!inScene.has(parent)) scaleRootWorld(ob, factor);
  }
}

const req = typeof params !== "undefined" && params !== null && typeof params === "object" ? params : {};
const action = req.action;

if (action === "import") {
  const source = req.path;
  if (typeof source !== "string" || source.length === 0) fail("import requires params.path");
  const labels = labelEntries(req.labels);
  const scene = C.scene;
  const unitScale = sceneWorldScale();
  const beforeNames = new Set();
  for (const ob of scene.objects) beforeNames.add(ob.name);

  const timing = req.timing;
  if (timing) {
    if (beforeNames.size || unitScale !== 1) fail("import mechanical motion into an empty metre scene");
    if (!Number.isInteger(timing.fps) || timing.fps < 1 || timing.fps > 32767 ||
        !Number.isInteger(timing.frames) || timing.frames < 2 || timing.frames > 1048574) {
      fail("invalid mechanical clip timing");
    }
    scene.render.fps = timing.fps;
    scene.render.fps_base = 1;
    scene.render.frame_map_new = scene.render.frame_map_old;
  }
  const status = await bpy.ops.import_scene.gltf({ filepath: source });
  if (!Array.isArray(status) || !status.includes("FINISHED")) {
    fail("glTF import did not finish: " + String(status));
  }

  const newObjects = [];
  const newSet = new Set();
  for (const ob of scene.objects) {
    if (!beforeNames.has(ob.name)) {
      newObjects.push(ob);
      newSet.add(ob);
    }
  }
  if (timing) {
    const tracks = [];
    for (const ob of newObjects) {
      const data = ob.animation_data;
      if (!data || !data.action) continue;
      const strip = data.action.layers.get(0).strips.get(0);
      const paths = new Set();
      for (const curve of strip.channelbag(data.action_slot).fcurves) {
        if (curve.data_path === "location") paths.add("translation");
        else if (curve.data_path === "rotation_quaternion") paths.add("rotation");
        else fail("unsupported mechanical channel: " + curve.data_path);
        // glTF starts at zero seconds; bk motion starts at frame one.
        for (const key of curve.keyframe_points) key.co[0] += 1;
        curve.update();
      }
      for (const path of paths) tracks.push({name: ob.name, path});
    }
    if (!tracks.length) fail("missing mechanical animation tracks");
    scene.frame_start = 1;
    scene.frame_end = timing.frames;
    scene.frame_step = 1;
    scene["bk_fps"] = timing.fps;
    scene["bk_frames"] = timing.frames;
    scene["bk_tracks"] = JSON.stringify(tracks);
    scene.frame_set(1);
  }
  if (unitScale !== 1) {
    const inv = 1 / unitScale;
    const inNew = new Set();
    for (let i = 0; i < newObjects.length; i++) inNew.add(newObjects[i]);
    for (let i = 0; i < newObjects.length; i++) {
      const ob = newObjects[i];
      const parent = ob.parent;
      if (parent === null || parent === undefined) scaleRoot(ob, inv);
      else if (!inNew.has(parent)) scaleRootWorld(ob, inv);
    }
  }
  C.view_layer.update();

  const newParts = sceneParts(scene).filter((ob) => newSet.has(ob));
  const reserved = [];
  for (const ob of scene.objects) {
    if (!newSet.has(ob)) {
      const raw = ob["bk_id"];
      if (validId(raw)) reserved.push(raw);
    }
  }
  const records = newParts.map((ob) => {
    const raw = ob["bk_id"];
    return {
      ob: ob,
      name: ob.name,
      baseName: baseObjectName(ob.name),
      rawId: validId(raw) ? raw : null,
      id: null,
    };
  });
  const idPlan = planIds(records, reserved, (r) => r.name, (r) => r.ob["bk_id"]);
  for (let i = 0; i < records.length; i++) records[i].id = idPlan.get(records[i]);

  const resolvedLabels = [];
  for (let i = 0; i < labels.length; i++) {
    const key = labels[i].key;
    let matches = records.filter((r) => r.id === key);
    if (matches.length > 1) fail("ambiguous label target '" + key + "' (multiple imported parts)");
    if (matches.length === 0) matches = records.filter((r) => r.name === key);
    if (matches.length > 1) fail("ambiguous label target '" + key + "' (multiple imported parts)");
    if (matches.length === 0) {
      matches = records.filter((r) => r.rawId !== null && r.rawId === key);
      if (matches.length > 1) fail("ambiguous label target '" + key + "' (duplicate source ids)");
    }
    if (matches.length === 0) {
      matches = records.filter((r) => r.baseName === key);
      if (matches.length > 1) fail("ambiguous label target '" + key + "' (multiple base names)");
    }
    if (matches.length === 0) fail("unmatched label target '" + key + "'");
    resolvedLabels.push({ target: matches[0], value: labels[i].value });
  }

  for (let i = 0; i < records.length; i++) records[i].ob["bk_id"] = records[i].id;
  for (let i = 0; i < resolvedLabels.length; i++) {
    resolvedLabels[i].target.ob["bk_label"] = resolvedLabels[i].value;
  }
  C.view_layer.update();
  return {
    action: "import",
    path: source,
    scale: clean(unitScale),
    parts: partsInfo(records.map((r) => r.ob)),
  };
}

if (action === "export") {
  const dest = req.path;
  if (typeof dest !== "string" || dest.length === 0) fail("export requires params.path");
  if (!D.filepath) {
    fail("export requires an open disposable .blend copy (session.open); open a copy before exporting");
  }
  const scene = C.scene;
  const unitScale = sceneWorldScale();
  const tracks = scene["bk_tracks"];
  const sceneObjects = Array.from(scene.objects);
  const fps = scene["bk_fps"];
  const frames = scene["bk_frames"];
  if (tracks == null && (fps != null || frames != null || sceneObjects.some(ob => ob["bk_motion"] != null))) {
    fail("mechanical track list is missing");
  }
  const options = {
    filepath: dest,
    export_format: "GLB",
    export_extras: true,
    export_apply: true,
  };
  let motion = null;
  if (tracks !== undefined && tracks !== null) {
    if (unitScale !== 1 || !Number.isInteger(fps) || fps < 1 || !Number.isInteger(frames) || frames < 2) {
      fail("mechanical export requires meter units, positive bk_fps and bk_frames >= 2");
    }
    if (scene.frame_start !== 1 || scene.frame_end !== frames || scene.frame_step !== 1 ||
        scene.render.fps !== fps || scene.render.fps_base !== 1 || scene.render.frame_map_old !== scene.render.frame_map_new) {
      fail("scene timing differs from the mechanical clip; restore the original clock before export");
    }
    motion = { fps, frames, tracks: JSON.parse(tracks) };
    options.export_animation_mode = "SCENE";
    options.export_frame_range = true;
    options.export_anim_slide_to_zero = true;
  }
  for (let i = 0; i < sceneObjects.length; i++) {
    const ob = sceneObjects[i];
    if (ob.type !== "MESH" && ob.type !== "EMPTY") {
      fail(
        "export supports only MESH and EMPTY objects in the active scene; found " +
          ob.type +
          " object '" +
          ob.name +
          "'"
      );
    }
    if (ob.type === "EMPTY") {
      const instance = ob.instance_type;
      if (instance && instance !== "NONE") {
        fail("export does not support instanced EMPTY object '" + ob.name + "' (" + instance + ")");
      }
    }
  }

  scaleSceneRoots(sceneObjects, unitScale);

  const parts = sceneParts(scene);
  const records = [];
  for (let i = 0; i < parts.length; i++) {
    const ob = parts[i];
    const rawId = ob["bk_id"];
    const rawLabel = ob["bk_label"];
    records.push({
      ob: ob,
      rawId: rawId,
      label: rawLabel !== undefined && rawLabel !== null ? labelValue(ob, rawLabel) : null,
    });
  }
  const idPlan = planIds(records, [], (r) => r.ob.name, (r) => r.rawId);
  for (let i = 0; i < sceneObjects.length; i++) clearProps(sceneObjects[i]);
  for (let i = 0; i < records.length; i++) {
    const rec = records[i];
    rec.ob["bk_id"] = idPlan.get(rec);
    if (rec.label !== null) rec.ob["bk_label"] = rec.label;
  }
  for (let i = 0; i < sceneObjects.length; i++) {
    const ob = sceneObjects[i];
    if (ob.type === "MESH" && ob.data) clearProps(ob.data);
  }
  const seenMaterials = new Set();
  const clearMaterial = (mat) => {
    if (!mat || seenMaterials.has(mat)) return;
    seenMaterials.add(mat);
    clearProps(mat);
  };
  for (let i = 0; i < sceneObjects.length; i++) {
    const ob = sceneObjects[i];
    if (ob.type !== "MESH") continue;
    const data = ob.data;
    if (data && data.materials) {
      for (let s = 0; s < data.materials.length; s++) clearMaterial(data.materials[s]);
    }
    const slots = ob.material_slots;
    if (slots) {
      for (let s = 0; s < slots.length; s++) clearMaterial(slots[s].material);
    }
  }
  clearProps(scene);
  C.view_layer.update();

  const status = await bpy.ops.export_scene.gltf(options);
  if (!Array.isArray(status) || !status.includes("FINISHED")) {
    fail("glTF export did not finish: " + String(status));
  }
  const report = {
    action: "export",
    path: dest,
    scale: clean(unitScale),
    parts: partsInfo(parts),
  };
  if (motion) report.motion = motion;
  return report;
}

if (action === "label") {
  const labels = labelEntries(req.labels);
  if (labels.length === 0) fail("label requires params.labels");
  const scene = C.scene;
  const unitScale = sceneWorldScale();
  const allParts = sceneParts(scene);
  const resolved = [];
  for (let i = 0; i < labels.length; i++) {
    const key = labels[i].key;
    let matches = allParts.filter((ob) => typeof ob["bk_id"] === "string" && ob["bk_id"] === key);
    if (matches.length > 1) fail("ambiguous label target '" + key + "' (duplicate id)");
    if (matches.length === 0) matches = allParts.filter((ob) => ob.name === key);
    if (matches.length === 0) fail("unmatched label target '" + key + "'");
    resolved.push({ ob: matches[0], value: labels[i].value });
  }
  for (let i = 0; i < resolved.length; i++) {
    resolved[i].ob["bk_label"] = resolved[i].value;
  }
  C.view_layer.update();
  const touched = new Set();
  for (let i = 0; i < resolved.length; i++) touched.add(resolved[i].ob);
  const affected = allParts.filter((ob) => touched.has(ob));
  return {
    action: "label",
    scale: clean(unitScale),
    parts: partsInfo(affected),
  };
}

fail('params.action must be "import", "export", or "label"');
