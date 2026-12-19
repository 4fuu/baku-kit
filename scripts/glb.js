// GLB import/export and manual part labeling for `ba script.run` (Psychoscript, no imports).
// Params (global `params` object):
//   { action: "import", path: string, labels?: { <id|name|baseName>: string } }
//   { action: "export", path: string }
//   { action: "label", labels: { <id|name>: string } }
// Returns { action, path?, scale, parts, bounds }.
// `parts` is sorted by name: { id, label, name, parent, type, bounds, pivot }.
// IDs and labels match scripts/inspect.js: bk_id/bk_label custom properties,
// label falls back to the object name, and bounds/pivot are world-space metres
// using METRIC unit_settings.scale_length. pivot is the world object origin.
// Import scales roots once by 1/scale so GLB metres match inspect.js metres.
// Import manages unique nonempty string bk_id values on imported parts only;
// valid unique ids are kept, duplicates/missing/invalid ids get deterministic
// ids (first sorted valid id kept, later duplicates suffix -2, -3, ...), and
// pre-existing scene parts are never modified. `labels` on import only target
// imported parts. `label` targets scene parts by unique bk_id, then name.
// Export runs native glTF export_extras from a disposable scene copy, applies
// scale once at copy roots, manages copy ids, and strips every custom property
// except public bk_id/bk_label part metadata (objects, mesh data, materials,
// scene, nested/flattened extras). The live scene is left unchanged.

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

function measurePart(ob, dg, unitScale, nameById) {
  const ev = ob.evaluated_get(dg);
  const mw = ev.matrix_world;
  const pivot = [
    clean(mw[0][3] * unitScale),
    clean(mw[1][3] * unitScale),
    clean(mw[2][3] * unitScale),
  ];
  let bounds = null;
  if (ob.type === "MESH") {
    const mesh = ev.to_mesh();
    try {
      const count = mesh.vertices.length;
      if (count > 0) {
        const coords = new Float32Array(count * 3);
        mesh.vertices.foreach_get("co", coords);
        const m00 = mw[0][0], m01 = mw[0][1], m02 = mw[0][2], m03 = mw[0][3];
        const m10 = mw[1][0], m11 = mw[1][1], m12 = mw[1][2], m13 = mw[1][3];
        const m20 = mw[2][0], m21 = mw[2][1], m22 = mw[2][2], m23 = mw[2][3];
        let minX = Infinity, minY = Infinity, minZ = Infinity;
        let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
        let finite = 0;
        for (let i = 0; i < count; i++) {
          const x = coords[3 * i], y = coords[3 * i + 1], z = coords[3 * i + 2];
          const wx = unitScale * (m00 * x + m01 * y + m02 * z + m03);
          const wy = unitScale * (m10 * x + m11 * y + m12 * z + m13);
          const wz = unitScale * (m20 * x + m21 * y + m22 * z + m23);
          if (!Number.isFinite(wx) || !Number.isFinite(wy) || !Number.isFinite(wz)) continue;
          finite++;
          if (wx < minX) minX = wx;
          if (wy < minY) minY = wy;
          if (wz < minZ) minZ = wz;
          if (wx > maxX) maxX = wx;
          if (wy > maxY) maxY = wy;
          if (wz > maxZ) maxZ = wz;
        }
        if (finite > 0) {
          bounds = {
            min: [clean(minX), clean(minY), clean(minZ)],
            max: [clean(maxX), clean(maxY), clean(maxZ)],
          };
        }
      }
    } finally {
      ev.to_mesh_clear();
    }
  }
  const parent = ob.parent;
  return {
    id: idValue(ob["bk_id"]),
    label: labelValue(ob, ob["bk_label"]),
    name: ob.name,
    parent: parent ? idValue(parent["bk_id"]) : null,
    type: ob.type,
    bounds: bounds,
    pivot: pivot,
  };
}

function unionBounds(parts) {
  let minX = Infinity, minY = Infinity, minZ = Infinity;
  let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
  let have = false;
  for (let i = 0; i < parts.length; i++) {
    const b = parts[i].bounds;
    if (b === null) continue;
    have = true;
    if (b.min[0] < minX) minX = b.min[0];
    if (b.min[1] < minY) minY = b.min[1];
    if (b.min[2] < minZ) minZ = b.min[2];
    if (b.max[0] > maxX) maxX = b.max[0];
    if (b.max[1] > maxY) maxY = b.max[1];
    if (b.max[2] > maxZ) maxZ = b.max[2];
  }
  return have
    ? {
        min: [clean(minX), clean(minY), clean(minZ)],
        max: [clean(maxX), clean(maxY), clean(maxZ)],
      }
    : null;
}

function collectParts(objects, dg, unitScale) {
  const parts = [];
  for (let i = 0; i < objects.length; i++) {
    parts.push(measurePart(objects[i], dg, unitScale));
  }
  return parts;
}

function scaleRoot(ob, factor) {
  if (factor === 1) return;
  if (ob.parent === null || ob.parent === undefined) {
    const loc = ob.location;
    ob.location = [loc[0] * factor, loc[1] * factor, loc[2] * factor];
    const scale = ob.scale;
    ob.scale = [scale[0] * factor, scale[1] * factor, scale[2] * factor];
    const dl = ob.delta_location;
    if (dl && (dl[0] !== 0 || dl[1] !== 0 || dl[2] !== 0)) {
      ob.delta_location = [dl[0] * factor, dl[1] * factor, dl[2] * factor];
    }
    const ds = ob.delta_scale;
    if (ds && (ds[0] !== 1 || ds[1] !== 1 || ds[2] !== 1)) {
      ob.delta_scale = [ds[0] * factor, ds[1] * factor, ds[2] * factor];
    }
    return;
  }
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

function assignScaledWorld(ob, sourceMatrix, factor) {
  const flat = [];
  for (let c = 0; c < 4; c++) {
    for (let r = 0; r < 4; r++) {
      const value = sourceMatrix[r][c];
      flat.push(r < 3 ? value * factor : value);
    }
  }
  ob.matrix_world = flat;
}

function uniquePlaceholder(base, used) {
  let name = base;
  let n = 0;
  while (used.has(name)) {
    n++;
    name = base + "_" + n;
  }
  used.add(name);
  return name;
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
  if (unitScale !== 1) {
    const inv = 1 / unitScale;
    for (let i = 0; i < newObjects.length; i++) {
      const ob = newObjects[i];
      if (ob.parent === null || ob.parent === undefined || !newSet.has(ob.parent)) {
        scaleRoot(ob, inv);
      }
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

  for (let i = 0; i < records.length; i++) {
    records[i].ob["bk_id"] = records[i].id;
  }
  for (let i = 0; i < resolvedLabels.length; i++) {
    resolvedLabels[i].target.ob["bk_label"] = resolvedLabels[i].value;
  }
  C.view_layer.update();
  const dg = C.evaluated_depsgraph_get();
  const parts = [];
  for (let i = 0; i < records.length; i++) {
    parts.push(measurePart(records[i].ob, dg, unitScale, null));
  }
  parts.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  return {
    action: "import",
    path: source,
    scale: clean(unitScale),
    parts: parts,
    bounds: unionBounds(parts),
  };
}

if (action === "export") {
  const dest = req.path;
  if (typeof dest !== "string" || dest.length === 0) fail("export requires params.path");
  const originalScene = C.scene;
  const originalSceneName = originalScene.name;
  const unitScale = sceneWorldScale();
  const originalObjects = Array.from(originalScene.objects);
  const objectNames = new Set();
  for (const ob of D.objects) objectNames.add(ob.name);
  const meshNames = new Set();
  for (const mesh of D.meshes) meshNames.add(mesh.name);
  const materialNames = new Set();
  for (const mat of D.materials) materialNames.add(mat.name);
  const sceneNames = new Set();
  for (const sc of D.scenes) sceneNames.add(sc.name);

  const objRecords = originalObjects.map((ob, index) => ({
    orig: ob,
    name: ob.name,
    copy: null,
    placeholder: "",
  }));
  const originalMeshes = [];
  const seenMeshes = new Set();
  const originalMats = [];
  const seenMats = new Set();
  for (let i = 0; i < originalObjects.length; i++) {
    const orig = originalObjects[i];
    if (orig.type !== "MESH" || !orig.data) continue;
    if (!seenMeshes.has(orig.data)) {
      seenMeshes.add(orig.data);
      originalMeshes.push(orig.data);
    }
    const slots = orig.data.materials;
    for (let s = 0; s < slots.length; s++) {
      const mat = slots[s];
      if (mat && !seenMats.has(mat)) {
        seenMats.add(mat);
        originalMats.push(mat);
      }
    }
  }
  const meshRecords = originalMeshes.map((mesh) => ({
    orig: mesh,
    name: mesh.name,
    placeholder: "",
  }));
  const matRecords = originalMats.map((mat) => ({
    orig: mat,
    name: mat.name,
    placeholder: "",
  }));
  const meshRecordByOrig = new Map();
  for (const rec of meshRecords) meshRecordByOrig.set(rec.orig, rec);
  const matRecordByOrig = new Map();
  for (const rec of matRecords) matRecordByOrig.set(rec.orig, rec);

  const scenePlaceholder = uniquePlaceholder("__bk_export_source", sceneNames);
  const tempSceneName = uniquePlaceholder("__bk_export_target", sceneNames);
  let tempScene = null;
  let switched = false;
  const tempObjects = [];
  const tempMeshes = [];
  const tempMats = [];
  const copyByOrig = new Map();
  const origByCopy = new Map();
  const meshCopyByOrig = new Map();
  const matCopyByOrig = new Map();

  try {
    tempScene = D.scenes.new(tempSceneName);
    originalScene.name = scenePlaceholder;
    tempScene.name = originalSceneName;
    for (let i = 0; i < objRecords.length; i++) {
      const rec = objRecords[i];
      rec.placeholder = uniquePlaceholder("__bk_export_obj_" + i, objectNames);
      rec.orig.name = rec.placeholder;
    }
    for (let i = 0; i < meshRecords.length; i++) {
      const rec = meshRecords[i];
      rec.placeholder = uniquePlaceholder("__bk_export_mesh_" + i, meshNames);
      rec.orig.name = rec.placeholder;
    }
    for (let i = 0; i < matRecords.length; i++) {
      const rec = matRecords[i];
      rec.placeholder = uniquePlaceholder("__bk_export_mat_" + i, materialNames);
      rec.orig.name = rec.placeholder;
    }

    const copyMeshFor = (origMesh) => {
      if (meshCopyByOrig.has(origMesh)) return meshCopyByOrig.get(origMesh);
      const rec = meshRecordByOrig.get(origMesh);
      if (!rec) fail("missing mesh record for " + origMesh.name);
      const copy = origMesh.copy();
      copy.name = rec.name;
      clearProps(copy);
      for (let s = 0; s < copy.materials.length; s++) {
        const mat = copy.materials[s];
        if (!mat) continue;
        let matCopy;
        if (matCopyByOrig.has(mat)) {
          matCopy = matCopyByOrig.get(mat);
        } else {
          const matRec = matRecordByOrig.get(mat);
          if (!matRec) fail("missing material record for " + mat.name);
          matCopy = mat.copy();
          matCopy.name = matRec.name;
          clearProps(matCopy);
          matCopyByOrig.set(mat, matCopy);
          tempMats.push(matCopy);
        }
        copy.materials[s] = matCopy;
      }
      meshCopyByOrig.set(origMesh, copy);
      tempMeshes.push(copy);
      return copy;
    };

    for (let i = 0; i < objRecords.length; i++) {
      const rec = objRecords[i];
      const orig = rec.orig;
      const copy = orig.copy();
      copy.name = rec.name;
      copy.parent = null;
      if (orig.type === "MESH" && orig.data) copy.data = copyMeshFor(orig.data);
      tempScene.collection.objects.link(copy);
      rec.copy = copy;
      tempObjects.push(copy);
      copyByOrig.set(orig, copy);
      origByCopy.set(copy, orig);
    }

    for (let i = 0; i < objRecords.length; i++) {
      const rec = objRecords[i];
      const origParent = rec.orig.parent;
      if (origParent && copyByOrig.has(origParent)) {
        rec.copy.parent = copyByOrig.get(origParent);
        rec.copy.matrix_parent_inverse = rec.orig.matrix_parent_inverse;
      } else {
        rec.copy.parent = null;
      }
    }

    for (let i = 0; i < objRecords.length; i++) {
      const rec = objRecords[i];
      if (rec.copy.parent) continue;
      if (unitScale === 1) continue;
      if (rec.orig.parent && !copyByOrig.has(rec.orig.parent)) {
        assignScaledWorld(rec.copy, rec.orig.matrix_world, unitScale);
      } else {
        scaleRoot(rec.copy, unitScale);
      }
    }

    C.window.scene = tempScene;
    switched = true;
    C.view_layer.update();

    const partsObjs = sceneParts(tempScene);
    const partIds = planIds(
      partsObjs,
      [],
      (ob) => ob.name,
      (ob) => origByCopy.get(ob)["bk_id"]
    );
    for (let i = 0; i < tempObjects.length; i++) {
      clearProps(tempObjects[i]);
    }
    for (let i = 0; i < partsObjs.length; i++) {
      const ob = partsObjs[i];
      const orig = origByCopy.get(ob);
      ob["bk_id"] = partIds.get(ob);
      const rawLabel = orig["bk_label"];
      if (rawLabel !== undefined && rawLabel !== null) {
        ob["bk_label"] = labelValue(orig, rawLabel);
      }
    }

    C.view_layer.update();
    const status = await bpy.ops.export_scene.gltf({
      filepath: dest,
      export_format: "GLB",
      export_extras: true,
      export_apply: true,
    });
    if (!Array.isArray(status) || !status.includes("FINISHED")) {
      fail("glTF export did not finish: " + String(status));
    }
    C.view_layer.update();
    const dg = C.evaluated_depsgraph_get();
    const parts = collectParts(partsObjs, dg, 1);
    return {
      action: "export",
      path: dest,
      scale: clean(unitScale),
      parts: parts,
      bounds: unionBounds(parts),
    };
  } finally {
    if (switched) {
      try {
        C.window.scene = originalScene;
      } catch (e) {}
    }
    for (let i = tempObjects.length - 1; i >= 0; i--) {
      try {
        D.objects.remove(tempObjects[i], { do_unlink: true });
      } catch (e) {}
    }
    if (tempScene) {
      try {
        D.scenes.remove(tempScene);
      } catch (e) {}
    }
    for (let i = tempMeshes.length - 1; i >= 0; i--) {
      try {
        D.meshes.remove(tempMeshes[i], { do_unlink: true });
      } catch (e) {}
    }
    for (let i = tempMats.length - 1; i >= 0; i--) {
      try {
        D.materials.remove(tempMats[i], { do_unlink: true });
      } catch (e) {}
    }
    for (let i = 0; i < objRecords.length; i++) {
      try {
        objRecords[i].orig.name = objRecords[i].name;
      } catch (e) {}
    }
    for (let i = 0; i < meshRecords.length; i++) {
      try {
        meshRecords[i].orig.name = meshRecords[i].name;
      } catch (e) {}
    }
    for (let i = 0; i < matRecords.length; i++) {
      try {
        matRecords[i].orig.name = matRecords[i].name;
      } catch (e) {}
    }
    try {
      originalScene.name = originalSceneName;
    } catch (e) {}
  }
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
  const dg = C.evaluated_depsgraph_get();
  const parts = collectParts(affected, dg, unitScale);
  return {
    action: "label",
    scale: clean(unitScale),
    parts: parts,
    bounds: unionBounds(parts),
  };
}

fail('params.action must be "import", "export" or "label"');
