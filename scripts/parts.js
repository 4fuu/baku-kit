// Baku Kit part operations and reusable local component library for Baku 0.7.5.
//
// Invocation contract (Rust `bk parts <op> <part> <options-json>` merges these):
//   params = { op, part, ...options }
// `op` and `part` are positional in the CLI and must not be repeated inside options.
// Existing parts are addressed by their unique non-empty string `bk_id`; numeric
// IDs never match and duplicate string IDs are rejected.
//
// Operations (all options are metres, degrees and world coordinates):
//   duplicate <bk_id>  { id?, name?, label?, translate?, recursive? }
//       Deep copy of a MESH/EMPTY part and (default) its descendants. Each copied
//       mesh is independent data. Hierarchy, world transforms and material slots
//       are preserved; world translation `translate` is an optional offset.
//   instance <bk_id>   { id?, name?, label?, translate?, recursive? }
//       Same as duplicate, but every copied MESH shares its source mesh datablock.
//       `bk edit` detaches only the edited object on write (copy-on-write in edit.js).
//   split <bk_id>      { by?, selection?, id_prefix?, name_prefix?, label_prefix? }
//       Split one MESH part. by: "loose" (default connected face islands),
//       "material" (used material slots), or "selection" (the selector from
//       edit.js; selected faces form new parts, unselected faces stay on source).
//       The source keeps its ID, name, parent, transform and material slots.
//   merge <bk_id>      { parts:[bk_id...], remove_sources? }
//       Merge other MESH parts into target in target-local coordinates. Material
//       slots, smooth flags, UV layers, target identity, parent and world transform
//       are preserved. Donors without children are removed by default.
//   replace <bk_id>    { with? | component?, component_params?, material? }
//       Replace target geometry from another MESH part (local geometry) or from a
//       library component, keeping the target's ID, name, parent, world transform,
//       mesh custom properties and existing material slots at their indices.
//   library <kind>     { params?, id?, name?, label?, parent?, location?,
//                        rotation_deg?, material? }
//       Create one offline procedural component. kind is hinge, handle, gear,
//       screw, cable or railing. `part: "list"` returns the local catalog.
//
// Library components are built locally in this file (no network, no imports).
// Names and IDs are preflighted against every Blender datablock before writes.
// Validation and preflight errors return { ok:false, changed:false, error }.
// Failures after the first write throw, so script.run rolls the scene back.

"use strict";

const PART_SCHEMA = 1;
const LIBRARY_SCHEMA = "baku-kit/parts/library/v1";
const MAX_NAME_LENGTH = 63;
const MAX_SAMPLES = 8;
const EPS = 1e-9;

const OPS = ["duplicate", "instance", "split", "merge", "replace", "library"];

const OP_KEYS = {
  duplicate: ["op", "part", "id", "name", "label", "translate", "recursive"],
  instance: ["op", "part", "id", "name", "label", "translate", "recursive"],
  split: ["op", "part", "by", "selection", "id_prefix", "name_prefix", "label_prefix"],
  merge: ["op", "part", "parts", "remove_sources"],
  replace: ["op", "part", "with", "component", "component_params", "material"],
  library: [
    "op", "part", "params", "id", "name", "label", "parent",
    "location", "rotation_deg", "material"
  ],
};

const ANY_KEYS = ["op", "part"];

const clean = (value) => (value === 0 ? 0 : value);
const isObj = (value) => value !== null && typeof value === "object" && !Array.isArray(value);
const isNum = (value) => typeof value === "number" && Number.isFinite(value);
const isVec3 = (value) =>
  Array.isArray(value) && value.length === 3 &&
  isNum(value[0]) && isNum(value[1]) && isNum(value[2]);
const copyVec3 = (value) => [clean(value[0]), clean(value[1]), clean(value[2])];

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

function failResult(op, part, code, message, hint, details) {
  const out = {
    ok: false,
    op: typeof op === "string" ? op : null,
    read_only: false,
    changed: false,
    error: { code: String(code), message: String(message), hint: String(hint || "") },
  };
  if (typeof part === "string") out.part = part;
  if (details !== undefined) out.error.details = details;
  return out;
}

function successResult(op, partInfo, result) {
  return {
    ok: true,
    op: op,
    read_only: false,
    changed: true,
    part: partInfo,
    result: result,
  };
}

function checkKeys(input, allowed, label, hint) {
  const keys = Object.keys(input);
  for (let i = 0; i < keys.length; i++) {
    const key = keys[i];
    if (allowed.indexOf(key) === -1) {
      return {
        code: "INVALID_OPTION",
        message: "unknown " + label + " option '" + key + "'",
        hint: hint + "; allowed keys: " + allowed.join(", "),
      };
    }
  }
  return null;
}

function requireString(value, field, allowEmpty) {
  if (typeof value !== "string" || (!allowEmpty && value.length === 0)) {
    return {
      code: "INVALID_OPTION",
      message: field + " must be a " + (allowEmpty ? "string" : "nonempty string"),
      hint: "Pass " + field + " as a JSON string",
    };
  }
  return null;
}

function validateObjectName(value, field) {
  const err = requireString(value, field, false);
  if (err) return err;
  if (value.length > MAX_NAME_LENGTH) {
    return {
      code: "INVALID_OPTION",
      message: field + " exceeds " + MAX_NAME_LENGTH + " characters",
      hint: "Use a Blender object or mesh name of at most " + MAX_NAME_LENGTH + " characters",
    };
  }
  return null;
}

function unitScale() {
  const unitSettings = C.scene.unit_settings;
  if (
    unitSettings !== null && unitSettings !== undefined &&
    unitSettings.system === "METRIC" &&
    Number.isFinite(unitSettings.scale_length) &&
    unitSettings.scale_length > 0
  ) {
    return unitSettings.scale_length;
  }
  return 1;
}

function partInfo(ob) {
  const parent = ob.parent;
  return {
    id: idValue(ob["bk_id"]),
    label: labelValue(ob, ob["bk_label"]),
    name: ob.name,
    type: ob.type,
    parent: parent ? idValue(parent["bk_id"]) : null,
  };
}

function bkExistingBkId(datablock) {
  if (!datablock || typeof datablock.keys !== "function") return null;
  let keys;
  try {
    keys = datablock.keys();
  } catch (error) {
    return null;
  }
  if (!keys) return null;
  for (let i = 0; i < keys.length; i++) {
    if (keys[i] === "bk_id") {
      const value = datablock["bk_id"];
      return value === null || value === undefined ? null : String(value);
    }
  }
  return null;
}

function collectNames(collection) {
  const out = new Set();
  for (const item of collection) out.add(item.name);
  return out;
}

function collectAllNames() {
  return {
    objects: collectNames(D.objects),
    meshes: collectNames(D.meshes),
    materials: collectNames(D.materials),
    collections: collectNames(D.collections),
  };
}

function collectAllIds() {
  const out = new Set();
  for (const store of [D.objects, D.meshes, D.materials, D.collections]) {
    for (const item of store) {
      const id = bkExistingBkId(item);
      if (id !== null) out.add(id);
    }
  }
  return out;
}

function collectAllKeys() {
  return {
    names: collectAllNames(),
    ids: collectAllIds(),
  };
}

function uniqueName(base, used, maxLength) {
  let limit = maxLength || MAX_NAME_LENGTH;
  let trimmed = String(base);
  if (trimmed.length > limit) trimmed = trimmed.slice(0, limit);
  if (!used.has(trimmed)) {
    used.add(trimmed);
    return trimmed;
  }
  let n = 2;
  while (true) {
    const suffix = "_" + n;
    const candidate = trimmed.slice(0, Math.max(1, limit - suffix.length)) + suffix;
    if (!used.has(candidate)) {
      used.add(candidate);
      return candidate;
    }
    n++;
  }
}

function uniqueId(base, used) {
  let candidate = String(base);
  if (!used.has(candidate)) {
    used.add(candidate);
    return candidate;
  }
  let n = 2;
  while (used.has(candidate + "-" + n)) n++;
  candidate = candidate + "-" + n;
  used.add(candidate);
  return candidate;
}

function sceneObjectsSorted() {
  const out = [];
  const seen = new Set();
  for (const ob of C.scene.objects) {
    if (!seen.has(ob.name)) {
      seen.add(ob.name);
      out.push(ob);
    }
  }
  out.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  return out;
}

function resolvePart(objects, rawId, field, options) {
  if (typeof rawId !== "string" || rawId.length === 0) {
    return {
      error: {
        code: "INVALID_PART",
        message: field + " must be a nonempty string bk_id",
        hint: "Pass a unique nonempty string bk_id from scripts/inspect.js as " + field,
      },
    };
  }
  const matches = [];
  for (const ob of objects) {
    const id = idValue(ob["bk_id"]);
    if (typeof id === "string" && id === rawId) matches.push(ob);
  }
  if (matches.length === 0) {
    return {
      error: {
        code: "TARGET_NOT_FOUND",
        message: field + " bk_id '" + rawId + "' did not match any scene part",
        hint: "Inspect the scene to list part bk_id strings; numeric or non-string IDs never match",
      },
    };
  }
  if (matches.length > 1) {
    const names = matches.slice(0, MAX_SAMPLES).map((ob) => ob.name);
    return {
      error: {
        code: "DUPLICATE_TARGET_ID",
        message: field + " bk_id '" + rawId + "' matches " + matches.length + " parts: " + names.join(", "),
        hint: "Make bk_id unique on scene objects before referencing parts",
        details: { names: names, count: matches.length },
      },
    };
  }
  const ob = matches[0];
  const allowed = options && options.types ? options.types : null;
  if (allowed && allowed.indexOf(ob.type) === -1) {
    return {
      error: {
        code: "TARGET_NOT_MESH",
        message: field + " bk_id '" + rawId + "' names " + ob.type + " '" + ob.name + "'",
        hint: "Choose a " + allowed.join(" or ") + " part bk_id",
      },
    };
  }
  return { ob: ob };
}

function buildHierarchy(objects) {
  const children = new Map();
  for (const ob of objects) children.set(ob.name, []);
  for (const ob of objects) {
    const parent = ob.parent;
    if (parent && children.has(parent.name)) children.get(parent.name).push(ob);
  }
  for (const list of children.values()) {
    list.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  }
  return children;
}

function subtreePlannedOrder(root, children, recursive) {
  const out = [root];
  if (!recursive) return out;
  const visit = (ob) => {
    const kids = children.get(ob.name) || [];
    for (const kid of kids) {
      out.push(kid);
      visit(kid);
    }
  };
  visit(root);
  return out;
}

function flatMatrix(ob) {
  const m = ob.matrix_world;
  const out = new Array(16);
  for (let r = 0; r < 4; r++) {
    for (let c = 0; c < 4; c++) out[r * 4 + c] = m[r][c];
  }
  return out;
}

function matricesNear(a, b, tolerance) {
  const tol = tolerance === undefined ? 1e-4 : tolerance;
  for (let i = 0; i < 16; i++) {
    if (!Number.isFinite(a[i]) || !Number.isFinite(b[i])) return false;
    const scale = Math.max(1, Math.abs(a[i]), Math.abs(b[i]));
    if (Math.abs(a[i] - b[i]) > tol * scale) return false;
  }
  return true;
}

function translation4(x, y, z) {
  return [1, 0, 0, x, 0, 1, 0, y, 0, 0, 1, z, 0, 0, 0, 1];
}

function mul4(a, b) {
  const r = new Array(16);
  for (let row = 0; row < 4; row++) {
    for (let col = 0; col < 4; col++) {
      let sum = 0;
      for (let k = 0; k < 4; k++) sum += a[row * 4 + k] * b[k * 4 + col];
      r[row * 4 + col] = sum;
    }
  }
  return r;
}

function invertAffine(m) {
  const a = m[0], b = m[1], c = m[2];
  const d = m[4], e = m[5], f = m[6];
  const g = m[8], h = m[9], i = m[10];
  const c00 = e * i - f * h;
  const c10 = f * g - d * i;
  const c20 = d * h - e * g;
  const det = a * c00 + b * c10 + c * c20;
  if (!Number.isFinite(det) || Math.abs(det) < 1e-12) return null;
  const r0 = c00 / det;
  const r1 = (c * h - b * i) / det;
  const r2 = (b * f - c * e) / det;
  const r3 = c10 / det;
  const r4 = (a * i - c * g) / det;
  const r5 = (c * d - a * f) / det;
  const r6 = c20 / det;
  const r7 = (b * g - a * h) / det;
  const r8 = (a * e - b * d) / det;
  const tx = -(r0 * m[3] + r1 * m[7] + r2 * m[11]);
  const ty = -(r3 * m[3] + r4 * m[7] + r5 * m[11]);
  const tz = -(r6 * m[3] + r7 * m[7] + r8 * m[11]);
  return [r0, r1, r2, tx, r3, r4, r5, ty, r6, r7, r8, tz, 0, 0, 0, 1];
}

function linearDetSign(m) {
  const det =
    m[0] * (m[5] * m[10] - m[6] * m[9]) -
    m[1] * (m[4] * m[10] - m[6] * m[8]) +
    m[2] * (m[4] * m[9] - m[5] * m[8]);
  return det < 0 ? -1 : 1;
}

function transformLocalPoint(m, x, y, z) {
  return [
    m[0] * x + m[1] * y + m[2] * z + m[3],
    m[4] * x + m[5] * y + m[6] * z + m[7],
    m[8] * x + m[9] * y + m[10] * z + m[11],
  ];
}

function worldPointM(m, x, y, z, scale) {
  return [
    scale * (m[0] * x + m[1] * y + m[2] * z + m[3]),
    scale * (m[4] * x + m[5] * y + m[6] * z + m[7]),
    scale * (m[8] * x + m[9] * y + m[10] * z + m[11]),
  ];
}

function copyObjectProps(source, target, overrides) {
  const keys = source.keys();
  for (let i = 0; i < keys.length; i++) {
    const key = keys[i];
    if (overrides && Object.prototype.hasOwnProperty.call(overrides, key)) continue;
    target[key] = source[key];
  }
  if (overrides) {
    const names = Object.keys(overrides);
    for (let i = 0; i < names.length; i++) {
      const key = names[i];
      if (overrides[key] === undefined) continue;
      target[key] = overrides[key];
    }
  }
}

function copyMeshProps(mesh, overrides) {
  const props = {};
  const keys = mesh.keys();
  for (let i = 0; i < keys.length; i++) props[keys[i]] = mesh[keys[i]];
  const out = {};
  const names = Object.keys(props);
  for (let i = 0; i < names.length; i++) {
    const key = names[i];
    if (overrides && Object.prototype.hasOwnProperty.call(overrides, key)) continue;
    out[key] = props[key];
  }
  if (overrides) {
    const overridesNames = Object.keys(overrides);
    for (let i = 0; i < overridesNames.length; i++) {
      const key = overridesNames[i];
      if (overrides[key] === undefined) continue;
      out[key] = overrides[key];
    }
  }
  return out;
}

function materialNames(me) {
  const out = [];
  for (let i = 0; i < me.materials.length; i++) {
    const mat = me.materials[i];
    out.push(mat ? mat.name : null);
  }
  return out;
}

function readObjectStats(ob) {
  if (ob.type !== "MESH") {
    return {
      type: ob.type,
      vertices: 0,
      edges: 0,
      faces: 0,
      bounds: null,
      materials: [],
    };
  }
  C.view_layer.update();
  const scale = unitScale();
  const rawM = flatMatrix(ob);
  const me = ob.data;
  const nv = me.vertices.length;
  const co = new Float32Array(nv * 3);
  if (nv > 0) me.vertices.foreach_get("co", co);
  let minX = Infinity, minY = Infinity, minZ = Infinity;
  let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
  let have = false;
  for (let i = 0; i < nv; i++) {
    const w = worldPointM(rawM, co[3 * i], co[3 * i + 1], co[3 * i + 2], scale);
    if (!Number.isFinite(w[0]) || !Number.isFinite(w[1]) || !Number.isFinite(w[2])) continue;
    have = true;
    if (w[0] < minX) minX = w[0];
    if (w[1] < minY) minY = w[1];
    if (w[2] < minZ) minZ = w[2];
    if (w[0] > maxX) maxX = w[0];
    if (w[1] > maxY) maxY = w[1];
    if (w[2] > maxZ) maxZ = w[2];
  }
  return {
    type: ob.type,
    vertices: nv,
    edges: me.edges.length,
    faces: me.polygons.length,
    bounds: have
      ? { min: [clean(minX), clean(minY), clean(minZ)], max: [clean(maxX), clean(maxY), clean(maxZ)] }
      : null,
    materials: materialNames(me),
  };
}

function readMeshSource(ob) {
  const me = ob.data;
  const nv = me.vertices.length;
  const ne = me.edges.length;
  const nl = me.loops.length;
  const nf = me.polygons.length;
  const co = new Float32Array(nv * 3);
  if (nv > 0) me.vertices.foreach_get("co", co);
  const edgeVerts = new Int32Array(ne * 2);
  if (ne > 0) me.edges.foreach_get("vertices", edgeVerts);
  const loopVert = new Int32Array(nl);
  if (nl > 0) me.loops.foreach_get("vertex_index", loopVert);
  const polyStart = new Int32Array(nf);
  const polyTotal = new Int32Array(nf);
  const faceMaterial = new Int32Array(nf);
  if (nf > 0) {
    me.polygons.foreach_get("loop_start", polyStart);
    me.polygons.foreach_get("loop_total", polyTotal);
    me.polygons.foreach_get("material_index", faceMaterial);
  }
  const vertices = new Array(nv);
  for (let i = 0; i < nv; i++) vertices[i] = [co[3 * i], co[3 * i + 1], co[3 * i + 2]];
  const faces = new Array(nf);
  const faceSmooth = new Array(nf);
  const usedVerts = new Uint8Array(nv);
  for (let fi = 0; fi < nf; fi++) {
    const start = polyStart[fi];
    const total = polyTotal[fi];
    const face = [];
    if (start >= 0 && total > 0 && start + total <= nl) {
      for (let k = 0; k < total; k++) {
        const vi = loopVert[start + k];
        face.push(vi);
        if (vi >= 0 && vi < nv) usedVerts[vi] = 1;
      }
    }
    faces[fi] = face;
    faceSmooth[fi] = !!me.polygons[fi].use_smooth;
  }
  let looseVertices = 0;
  for (let vi = 0; vi < nv; vi++) if (!usedVerts[vi]) looseVertices++;
  const uvLayers = [];
  for (let li = 0; li < me.uv_layers.length; li++) {
    const layer = me.uv_layers[li];
    const data = new Float32Array(nl * 2);
    if (nl > 0) layer.data.foreach_get("uv", data);
    const perFace = new Array(nf);
    for (let fi = 0; fi < nf; fi++) {
      const start = polyStart[fi];
      const total = polyTotal[fi];
      const uvs = new Array(total);
      for (let k = 0; k < total; k++) {
        const offset = (start + k) * 2;
        uvs[k] = [data[offset], data[offset + 1]];
      }
      perFace[fi] = uvs;
    }
    uvLayers.push({ name: layer.name, perFace: perFace });
  }
  const materials = [];
  for (let i = 0; i < me.materials.length; i++) materials.push(me.materials[i]);
  const props = {};
  const keys = me.keys();
  for (let i = 0; i < keys.length; i++) props[keys[i]] = me[keys[i]];
  return {
    ob: ob,
    me: me,
    name: me.name,
    coords: co,
    vertices: vertices,
    faces: faces,
    faceMaterial: faceMaterial,
    faceSmooth: faceSmooth,
    uvLayers: uvLayers,
    materials: materials,
    materialNames: materialNames(me),
    props: props,
    nv: nv,
    ne: ne,
    nl: nl,
    nf: nf,
    edgeVerts: edgeVerts,
    loopVert: loopVert,
    polyStart: polyStart,
    polyTotal: polyTotal,
    usedVerts: usedVerts,
    looseVertices: looseVertices,
  };
}

function meshUnsupportedData(ob, src) {
  const groups = [];
  if (ob.vertex_groups !== null && ob.vertex_groups !== undefined && ob.vertex_groups.length > 0) {
    for (const group of ob.vertex_groups) groups.push(group.name);
  }
  const shapeKeys = [];
  if (src.me.shape_keys !== null && src.me.shape_keys !== undefined) {
    for (const block of src.me.shape_keys.key_blocks) shapeKeys.push(block.name);
    if (shapeKeys.length === 0) shapeKeys.push("shape_keys");
  }
  const uvNames = new Set();
  for (const layer of src.uvLayers) uvNames.add(layer.name);
  const attributes = [];
  for (const attr of src.me.attributes) {
    const name = attr.name;
    if (typeof name !== "string") continue;
    if (attr.is_internal || attr.is_required) continue;
    if (name === "sharp_face" || name === "material_index" || uvNames.has(name)) continue;
    attributes.push(name);
  }
  const customNormals = !!src.me.has_custom_normals;
  if (groups.length === 0 && shapeKeys.length === 0 && attributes.length === 0 && !customNormals) {
    return null;
  }
  const details = {};
  const parts = [];
  if (groups.length > 0) {
    details.vertex_groups = groups;
    parts.push("vertex groups [" + groups.join(", ") + "]");
  }
  if (shapeKeys.length > 0) {
    details.shape_keys = shapeKeys;
    parts.push("shape keys [" + shapeKeys.join(", ") + "]");
  }
  if (attributes.length > 0) {
    details.attributes = attributes;
    parts.push("attributes [" + attributes.join(", ") + "]");
  }
  if (customNormals) {
    details.custom_normals = true;
    parts.push("custom normals");
  }
  return {
    code: "UNSUPPORTED_MESH_DATA",
    message: "part '" + ob.name + "' carries unsupported data: " + parts.join(", "),
    hint: "Remove vertex groups, shape keys, custom attributes or custom normals before splitting, merging or replacing this mesh; material slots, smooth flags, UV layers and custom properties are preserved.",
    details: details,
  };
}

function looseGeometryError(ob, src) {
  if (src.looseVertices > 0) {
    return {
      code: "UNSUPPORTED_LOOSE_GEOMETRY",
      message: "part '" + ob.name + "' has " + src.looseVertices + " vertices not used by faces",
      hint: "Remove loose vertices (and wire-only edges) before splitting, merging or replacing; face geometry is rebuilt from polygons.",
      details: { loose_vertices: src.looseVertices },
    };
  }
  return null;
}

function createMeshFromSpec(spec) {
  const me = D.meshes.new(spec.name);
  me.from_pydata(spec.vertices, [], spec.faces);
  me.update();
  for (let i = 0; i < spec.materials.length; i++) {
    const mat = spec.materials[i];
    me.materials.append(mat === undefined ? null : mat);
  }
  const nf = spec.faces.length;
  if (nf > 0) {
    const indices = new Int32Array(nf);
    for (let fi = 0; fi < nf; fi++) {
      const raw = spec.faceMaterial && spec.faceMaterial[fi] !== undefined ? spec.faceMaterial[fi] : 0;
      indices[fi] = raw >= 0 && raw < me.materials.length ? raw : 0;
    }
    me.polygons.foreach_set("material_index", indices);
    for (let fi = 0; fi < nf; fi++) {
      me.polygons[fi].use_smooth = !!(spec.faceSmooth && spec.faceSmooth[fi]);
    }
  }
  const uvLayers = spec.uvLayers || [];
  for (let li = 0; li < uvLayers.length; li++) {
    const layerSpec = uvLayers[li];
    const layer = me.uv_layers.new({ name: layerSpec.name });
    for (let fi = 0; fi < nf; fi++) {
      const poly = me.polygons[fi];
      const start = poly.loop_start;
      const total = poly.loop_total;
      const uvs = layerSpec.perFace[fi] || [];
      for (let k = 0; k < total; k++) {
        const pair = uvs[k];
        const u = pair ? pair[0] : 0;
        const v = pair ? pair[1] : 0;
        layer.data[start + k].uv.x = Number.isFinite(u) ? u : 0;
        layer.data[start + k].uv.y = Number.isFinite(v) ? v : 0;
      }
    }
  }
  const props = spec.props || {};
  const keys = Object.keys(props);
  for (let i = 0; i < keys.length; i++) me[keys[i]] = props[keys[i]];
  me.update();
  return me;
}

function removeMeshIfUnused(me) {
  if (me === null || me === undefined) return;
  if (me.users === 0 && !me.use_fake_user) {
    D.meshes.remove(me);
  }
}

function linkObjectLikeSource(ob, source, collections) {
  if (collections && collections.length > 0) {
    for (const coll of collections) coll.objects.link(ob);
  } else {
    C.scene.collection.objects.link(ob);
  }
}

function collectionSnapshot(ob) {
  const out = [];
  for (const coll of ob.users_collection) out.push(coll);
  return out;
}

// ---------------------------------------------------------------------------
// Selection semantics shared with scripts/edit.js (for split by selection)
// ---------------------------------------------------------------------------

function edgeKey(a, b) {
  return a < b ? a + "," + b : b + "," + a;
}

function checkSelectionKeys(object, allowed, label, hint) {
  for (const key of Object.keys(object)) {
    if (allowed.indexOf(key) === -1) {
      return {
        code: "INVALID_SELECTION",
        message: "unknown " + label + " parameter '" + key + "'",
        hint: hint + "; allowed keys: " + allowed.join(", "),
      };
    }
  }
  return null;
}

function validateSpace(raw) {
  if (raw === undefined) return { space: "world" };
  if (raw === "world" || raw === "local") return { space: raw };
  return {
    error: {
      code: "INVALID_SELECTION",
      message: "selection space must be 'world' or 'local'",
      hint: "Omit space for world coordinates in metres, or pass 'local'",
    },
  };
}

function validateSelection(raw) {
  if (!isObj(raw)) {
    return {
      error: {
        code: "INVALID_SELECTION",
        message: "selection must be an object with a string by field",
        hint: "Use {by:'part'}, region, normal, edge_angle or connectivity",
      },
    };
  }
  const by = raw.by;
  if (
    typeof by !== "string" ||
    ["part", "region", "normal", "edge_angle", "connectivity"].indexOf(by) === -1
  ) {
    return {
      error: {
        code: "INVALID_SELECTION",
        message: "unknown selection kind '" + String(by) + "'",
        hint: "Use by: part, region, normal, edge_angle or connectivity",
      },
    };
  }
  const fields = {
    part: ["by"],
    region: ["by", "min", "max", "space"],
    normal: ["by", "normal", "min_dot", "space"],
    edge_angle: ["by", "min_degrees"],
    connectivity: ["by", "seed", "space", "max_seed_distance"],
  };
  const unknown = checkSelectionKeys(raw, fields[by], "selection", "for " + by + " selection");
  if (unknown) return { error: unknown };

  if (by === "part") return { desc: { by: "part" } };

  if (by === "region") {
    if (!isVec3(raw.min) || !isVec3(raw.max)) {
      return {
        error: {
          code: "INVALID_SELECTION",
          message: "region selection requires finite min and max [x,y,z] vectors",
          hint: "Pass min and max arrays of three numbers in the selected space",
        },
      };
    }
    for (let i = 0; i < 3; i++) {
      if (raw.min[i] > raw.max[i]) {
        return {
          error: {
            code: "INVALID_SELECTION",
            message: "region min exceeds max on axis " + i,
            hint: "Ensure min[i] <= max[i] on all three axes",
          },
        };
      }
    }
    const sp = validateSpace(raw.space);
    if (sp.error) return sp;
    return { desc: { by: "region", min: copyVec3(raw.min), max: copyVec3(raw.max), space: sp.space } };
  }

  if (by === "normal") {
    if (!isVec3(raw.normal)) {
      return {
        error: {
          code: "INVALID_SELECTION",
          message: "normal selection requires a finite normal [x,y,z] vector",
          hint: "Pass a nonzero direction and optional min_dot in [-1, 1]",
        },
      };
    }
    const len = Math.sqrt(
      raw.normal[0] * raw.normal[0] + raw.normal[1] * raw.normal[1] + raw.normal[2] * raw.normal[2]
    );
    if (!Number.isFinite(len) || len < 1e-12) {
      return {
        error: {
          code: "INVALID_SELECTION",
          message: "normal selection direction must be nonzero",
          hint: "Pass a face direction such as [0,0,1]",
        },
      };
    }
    const minDot = raw.min_dot === undefined ? 0.7 : raw.min_dot;
    if (!isNum(minDot) || minDot < -1 || minDot > 1) {
      return {
        error: {
          code: "INVALID_SELECTION",
          message: "normal selection min_dot must be a number in [-1, 1]",
          hint: "Use 0.7 for a cone around the direction or 0.99 for near-aligned faces",
        },
      };
    }
    const sp = validateSpace(raw.space);
    if (sp.error) return sp;
    return {
      desc: {
        by: "normal",
        normal: [clean(raw.normal[0] / len), clean(raw.normal[1] / len), clean(raw.normal[2] / len)],
        min_dot: minDot,
        space: sp.space,
      },
    };
  }

  if (by === "edge_angle") {
    if (!isNum(raw.min_degrees) || raw.min_degrees <= 0 || raw.min_degrees > 180) {
      return {
        error: {
          code: "INVALID_SELECTION",
          message: "edge_angle selection requires min_degrees in (0, 180]",
          hint: "Pass the minimum dihedral angle in degrees, for example 30",
        },
      };
    }
    return { desc: { by: "edge_angle", min_degrees: raw.min_degrees } };
  }

  if (!isVec3(raw.seed)) {
    return {
      error: {
        code: "INVALID_SELECTION",
        message: "connectivity selection requires a finite seed [x,y,z] vector",
        hint: "Pass a point near a vertex of the connected island to select",
      },
    };
  }
  const sp = validateSpace(raw.space);
  if (sp.error) return sp;
  let maxSeedDistance = null;
  if (raw.max_seed_distance !== undefined) {
    if (!isNum(raw.max_seed_distance) || raw.max_seed_distance <= 0) {
      return {
        error: {
          code: "INVALID_SELECTION",
          message: "connectivity max_seed_distance must be a positive number",
          hint: "Omit max_seed_distance or pass a positive distance in metres",
        },
      };
    }
    maxSeedDistance = raw.max_seed_distance;
  }
  const desc = { by: "connectivity", seed: copyVec3(raw.seed), space: sp.space };
  if (maxSeedDistance !== null) desc.max_seed_distance = maxSeedDistance;
  return { desc: desc };
}

function srcWorldPoints(src, rawM, scale) {
  const pts = new Float64Array(src.nv * 3);
  for (let i = 0; i < src.nv; i++) {
    const w = worldPointM(rawM, src.coords[3 * i], src.coords[3 * i + 1], src.coords[3 * i + 2], scale);
    pts[3 * i] = w[0];
    pts[3 * i + 1] = w[1];
    pts[3 * i + 2] = w[2];
  }
  return pts;
}

function srcFaceNormals(src) {
  const normals = new Array(src.nf);
  for (let fi = 0; fi < src.nf; fi++) {
    normals[fi] = null;
    const start = src.polyStart[fi];
    const total = src.polyTotal[fi];
    if (start < 0 || total < 3 || start + total > src.nl) continue;
    const first = src.loopVert[start];
    const x0 = src.coords[3 * first];
    const y0 = src.coords[3 * first + 1];
    const z0 = src.coords[3 * first + 2];
    let prevX = x0, prevY = y0, prevZ = z0;
    let nx = 0, ny = 0, nz = 0;
    let maxEdge2 = 0;
    for (let k = 1; k < total; k++) {
      const vi = src.loopVert[start + k];
      const x = src.coords[3 * vi];
      const y = src.coords[3 * vi + 1];
      const z = src.coords[3 * vi + 2];
      if (k >= 2) {
        const ax = prevX - x0, ay = prevY - y0, az = prevZ - z0;
        const bx = x - x0, by = y - y0, bz = z - z0;
        nx += ay * bz - az * by;
        ny += az * bx - ax * bz;
        nz += ax * by - ay * bx;
      }
      const dx = x - prevX, dy = y - prevY, dz = z - prevZ;
      const d2 = dx * dx + dy * dy + dz * dz;
      if (d2 > maxEdge2) maxEdge2 = d2;
      prevX = x; prevY = y; prevZ = z;
    }
    const cdx = x0 - prevX, cdy = y0 - prevY, cdz = z0 - prevZ;
    const cd2 = cdx * cdx + cdy * cdy + cdz * cdz;
    if (cd2 > maxEdge2) maxEdge2 = cd2;
    const area2 = Math.sqrt(nx * nx + ny * ny + nz * nz);
    if (Number.isFinite(area2) && maxEdge2 > 0 && area2 > 64 * Number.EPSILON * maxEdge2) {
      normals[fi] = [nx / area2, ny / area2, nz / area2];
    }
  }
  return normals;
}

function srcAdjacency(src) {
  const edgeMap = new Map();
  for (let ei = 0; ei < src.ne; ei++) {
    const key = edgeKey(src.edgeVerts[2 * ei], src.edgeVerts[2 * ei + 1]);
    if (!edgeMap.has(key)) edgeMap.set(key, ei);
  }
  const edgeFaces = new Array(src.ne);
  for (let ei = 0; ei < src.ne; ei++) edgeFaces[ei] = [];
  for (let fi = 0; fi < src.nf; fi++) {
    const start = src.polyStart[fi];
    const total = src.polyTotal[fi];
    if (start < 0 || total <= 0 || start + total > src.nl) continue;
    for (let k = 0; k < total; k++) {
      const a = src.loopVert[start + k];
      const b = src.loopVert[start + ((k + 1) % total)];
      if (a === b) continue;
      const ei = edgeMap.get(edgeKey(a, b));
      if (ei === undefined) continue;
      const list = edgeFaces[ei];
      let seen = false;
      for (let j = 0; j < list.length; j++) if (list[j] === fi) seen = true;
      if (!seen) list.push(fi);
    }
  }
  return { edgeMap: edgeMap, edgeFaces: edgeFaces };
}

function resolveSrcSelection(src, rawM, scale, desc, worldPts, normals, adjacency, invRawM) {
  const verts = [];
  const edges = [];
  const faces = [];
  let note = null;

  if (desc.by === "part") {
    for (let i = 0; i < src.nv; i++) verts.push(i);
    for (let i = 0; i < src.ne; i++) edges.push(i);
    for (let i = 0; i < src.nf; i++) faces.push(i);
    return { verts: verts, edges: edges, faces: faces, note: note };
  }

  if (desc.by === "region") {
    const selected = new Uint8Array(src.nv);
    for (let i = 0; i < src.nv; i++) {
      let px, py, pz;
      if (desc.space === "world") {
        px = worldPts[3 * i]; py = worldPts[3 * i + 1]; pz = worldPts[3 * i + 2];
      } else {
        px = src.coords[3 * i] * scale;
        py = src.coords[3 * i + 1] * scale;
        pz = src.coords[3 * i + 2] * scale;
      }
      if (
        px >= desc.min[0] - EPS && px <= desc.max[0] + EPS &&
        py >= desc.min[1] - EPS && py <= desc.max[1] + EPS &&
        pz >= desc.min[2] - EPS && pz <= desc.max[2] + EPS
      ) {
        selected[i] = 1;
        verts.push(i);
      }
    }
    for (let ei = 0; ei < src.ne; ei++) {
      if (selected[src.edgeVerts[2 * ei]] && selected[src.edgeVerts[2 * ei + 1]]) edges.push(ei);
    }
    for (let fi = 0; fi < src.nf; fi++) {
      const face = src.faces[fi];
      if (face.length === 0) continue;
      let ok = true;
      for (let k = 0; k < face.length; k++) {
        if (!selected[face[k]]) { ok = false; break; }
      }
      if (ok) faces.push(fi);
    }
    return { verts: verts, edges: edges, faces: faces, note: note };
  }

  if (desc.by === "normal") {
    const vset = new Uint8Array(src.nv);
    const eset = new Uint8Array(src.ne);
    for (let fi = 0; fi < src.nf; fi++) {
      const n = normals[fi];
      if (n === null) continue;
      let nx = n[0], ny = n[1], nz = n[2];
      if (desc.space === "world") {
        if (invRawM === null) continue;
        const tx = invRawM[0] * nx + invRawM[4] * ny + invRawM[8] * nz;
        const ty = invRawM[1] * nx + invRawM[5] * ny + invRawM[9] * nz;
        const tz = invRawM[2] * nx + invRawM[6] * ny + invRawM[10] * nz;
        const len = Math.sqrt(tx * tx + ty * ty + tz * tz);
        if (!Number.isFinite(len) || len < 1e-12) continue;
        nx = tx / len; ny = ty / len; nz = tz / len;
      }
      const dot = nx * desc.normal[0] + ny * desc.normal[1] + nz * desc.normal[2];
      if (dot < desc.min_dot - EPS) continue;
      faces.push(fi);
      const face = src.faces[fi];
      for (let k = 0; k < face.length; k++) {
        const a = face[k];
        const b = face[(k + 1) % face.length];
        vset[a] = 1;
        if (a !== b) {
          const ei = adjacency.edgeMap.get(edgeKey(a, b));
          if (ei !== undefined) eset[ei] = 1;
        }
      }
    }
    for (let i = 0; i < src.nv; i++) if (vset[i]) verts.push(i);
    for (let i = 0; i < src.ne; i++) if (eset[i]) edges.push(i);
    return { verts: verts, edges: edges, faces: faces, note: note };
  }

  if (desc.by === "edge_angle") {
    const vset = new Uint8Array(src.nv);
    for (let ei = 0; ei < src.ne; ei++) {
      const adj = adjacency.edgeFaces[ei];
      if (adj.length !== 2) continue;
      const n1 = normals[adj[0]];
      const n2 = normals[adj[1]];
      if (n1 === null || n2 === null) continue;
      let dot = n1[0] * n2[0] + n1[1] * n2[1] + n1[2] * n2[2];
      if (dot > 1) dot = 1;
      if (dot < -1) dot = -1;
      const angle = (Math.acos(dot) * 180) / Math.PI;
      if (angle < desc.min_degrees - 1e-6) continue;
      edges.push(ei);
      vset[src.edgeVerts[2 * ei]] = 1;
      vset[src.edgeVerts[2 * ei + 1]] = 1;
    }
    for (let i = 0; i < src.nv; i++) if (vset[i]) verts.push(i);
    return { verts: verts, edges: edges, faces: faces, note: note };
  }

  if (src.nv === 0) {
    note = "target mesh has no vertices";
    return { verts: verts, edges: edges, faces: faces, note: note };
  }
  let best = 0;
  let bestD2 = Infinity;
  for (let i = 0; i < src.nv; i++) {
    let px, py, pz;
    if (desc.space === "world") {
      px = worldPts[3 * i]; py = worldPts[3 * i + 1]; pz = worldPts[3 * i + 2];
    } else {
      px = src.coords[3 * i] * scale;
      py = src.coords[3 * i + 1] * scale;
      pz = src.coords[3 * i + 2] * scale;
    }
    const dx = px - desc.seed[0], dy = py - desc.seed[1], dz = pz - desc.seed[2];
    const d2 = dx * dx + dy * dy + dz * dz;
    if (d2 < bestD2) { bestD2 = d2; best = i; }
  }
  if (desc.max_seed_distance !== undefined && Math.sqrt(bestD2) > desc.max_seed_distance + EPS) {
    note = "nearest vertex " + best + " is " + Math.sqrt(bestD2) + " m from the seed";
    return { verts: verts, edges: edges, faces: faces, note: note };
  }
  const adj = new Array(src.nv);
  for (let i = 0; i < src.nv; i++) adj[i] = [];
  for (let ei = 0; ei < src.ne; ei++) {
    const a = src.edgeVerts[2 * ei];
    const b = src.edgeVerts[2 * ei + 1];
    adj[a].push(b);
    adj[b].push(a);
  }
  const visited = new Uint8Array(src.nv);
  const queue = new Int32Array(src.nv);
  let head = 0;
  let tail = 0;
  queue[tail++] = best;
  visited[best] = 1;
  while (head < tail) {
    const cur = queue[head++];
    for (const next of adj[cur]) {
      if (!visited[next]) {
        visited[next] = 1;
        queue[tail++] = next;
      }
    }
  }
  for (let i = 0; i < src.nv; i++) if (visited[i]) verts.push(i);
  for (let ei = 0; ei < src.ne; ei++) {
    if (visited[src.edgeVerts[2 * ei]] && visited[src.edgeVerts[2 * ei + 1]]) edges.push(ei);
  }
  for (let fi = 0; fi < src.nf; fi++) {
    const face = src.faces[fi];
    if (face.length === 0) continue;
    let ok = true;
    for (let k = 0; k < face.length; k++) {
      if (!visited[face[k]]) { ok = false; break; }
    }
    if (ok) faces.push(fi);
  }
  return { verts: verts, edges: edges, faces: faces, note: note };
}

function selectionHint(desc, note) {
  if (note) return note + "; move the seed closer or increase max_seed_distance";
  if (desc.by === "region") return "Widen min/max or check space; inspect world bounds in metres";
  if (desc.by === "normal") return "Lower min_dot, adjust normal/space, or check face normals";
  if (desc.by === "edge_angle") return "edge_angle selects edges, not faces; use region, normal or connectivity to split faces";
  if (desc.by === "connectivity") return "Move the seed nearer a vertex of the island to select";
  return "Choose a selection covering some but not all faces";
}

function splitFaceGroups(src, by, selectionRaw, rawM, scale) {
  if (src.nf === 0) {
    return {
      error: {
        code: "SPLIT_NOT_APPLICABLE",
        message: "part '" + src.ob.name + "' has no faces to split",
        hint: "Split a mesh part with at least two face groups",
      },
    };
  }
  if (by === "loose") {
    const parent = new Int32Array(src.nv);
    for (let i = 0; i < src.nv; i++) parent[i] = i;
    const find = (x) => {
      let r = x;
      while (parent[r] !== r) r = parent[r];
      while (parent[x] !== r) { const next = parent[x]; parent[x] = r; x = next; }
      return r;
    };
    const union = (a, b) => {
      const ra = find(a);
      const rb = find(b);
      if (ra !== rb) parent[rb] = ra;
    };
    for (let fi = 0; fi < src.nf; fi++) {
      const face = src.faces[fi];
      for (let k = 1; k < face.length; k++) union(face[0], face[k]);
    }
    const groupsByRoot = new Map();
    for (let fi = 0; fi < src.nf; fi++) {
      const face = src.faces[fi];
      if (face.length === 0) continue;
      const root = find(face[0]);
      let group = groupsByRoot.get(root);
      if (!group) { group = []; groupsByRoot.set(root, group); }
      group.push(fi);
    }
    const groups = [];
    for (const group of groupsByRoot.values()) groups.push(group);
    groups.sort((a, b) => a[0] - b[0]);
    if (groups.length < 2) {
      return {
        error: {
          code: "SPLIT_NOT_APPLICABLE",
          message: "part '" + src.ob.name + "' has one connected face island",
          hint: "Use by:'material', or by:'selection' with a face-producing selector",
        },
      };
    }
    return { groups: groups };
  }
  if (by === "material") {
    const map = new Map();
    for (let fi = 0; fi < src.nf; fi++) {
      const idx = src.faceMaterial[fi];
      if (!map.has(idx)) map.set(idx, []);
      map.get(idx).push(fi);
    }
    const keys = Array.from(map.keys()).sort((a, b) => a - b);
    if (keys.length < 2) {
      return {
        error: {
          code: "SPLIT_NOT_APPLICABLE",
          message: "part '" + src.ob.name + "' uses only one material slot",
          hint: "Assign at least two material indices to faces, or split by loose islands/selection",
        },
      };
    }
    const groups = keys.map((key) => map.get(key));
    return { groups: groups };
  }
  if (by === "selection") {
    if (selectionRaw === undefined) {
      return {
        error: {
          code: "INVALID_SELECTION",
          message: "split by selection requires a selection object",
          hint: "Pass selection with by region, normal or connectivity (edge_angle selects no faces)",
        },
      };
    }
    const validated = validateSelection(selectionRaw);
    if (validated.error) return { error: validated.error };
    const desc = validated.desc;
    const worldPts = srcWorldPoints(src, rawM, scale);
    const normals = srcFaceNormals(src);
    const adjacency = srcAdjacency(src);
    const invRawM = invertAffine(rawM);
    const resolved = resolveSrcSelection(src, rawM, scale, desc, worldPts, normals, adjacency, invRawM);
    if (resolved.faces.length === 0) {
      return {
        error: {
          code: "SELECTION_NOT_APPLICABLE",
          message: "selection " + desc.by + " matched no faces on target '" + src.ob.name + "'",
          hint: selectionHint(desc, resolved.note),
        },
      };
    }
    if (resolved.faces.length === src.nf) {
      return {
        error: {
          code: "SPLIT_NOT_APPLICABLE",
          message: "selection matched all " + src.nf + " faces; no remainder stays on source",
          hint: "Select a subset of faces so source keeps the unselected part",
        },
      };
    }
    const selected = new Set(resolved.faces);
    const unselectedFaces = [];
    const selectedFaces = [];
    for (let fi = 0; fi < src.nf; fi++) {
      if (selected.has(fi)) selectedFaces.push(fi);
      else unselectedFaces.push(fi);
    }
    return {
      groups: [unselectedFaces, selectedFaces],
      selection: desc,
      selected: {
        faces: selectedFaces.length,
        vertices: resolved.verts.length,
        edges: resolved.edges.length,
      },
    };
  }
  return {
    error: {
      code: "INVALID_OPTION",
      message: "split by must be 'loose', 'material' or 'selection'",
      hint: "Pass by: loose, material or selection",
    },
  };
}

function buildGroupGeometry(src, faceList) {
  const used = new Set();
  for (let i = 0; i < faceList.length; i++) {
    const face = src.faces[faceList[i]];
    for (let k = 0; k < face.length; k++) used.add(face[k]);
  }
  const oldIndices = Array.from(used).sort((a, b) => a - b);
  const map = new Map();
  const vertices = new Array(oldIndices.length);
  for (let i = 0; i < oldIndices.length; i++) {
    const oldIndex = oldIndices[i];
    map.set(oldIndex, i);
    const o = oldIndex * 3;
    vertices[i] = [
      clean(src.coords[o]),
      clean(src.coords[o + 1]),
      clean(src.coords[o + 2]),
    ];
  }
  const faces = new Array(faceList.length);
  const faceMaterial = new Array(faceList.length);
  const faceSmooth = new Array(faceList.length);
  const uvLayers = src.uvLayers.map((layer) => ({ name: layer.name, perFace: new Array(faceList.length) }));
  for (let fi = 0; fi < faceList.length; fi++) {
    const srcFi = faceList[fi];
    const srcFace = src.faces[srcFi];
    const face = new Array(srcFace.length);
    for (let k = 0; k < srcFace.length; k++) face[k] = map.get(srcFace[k]);
    faces[fi] = face;
    faceMaterial[fi] = src.faceMaterial[srcFi];
    faceSmooth[fi] = src.faceSmooth[srcFi];
    for (let li = 0; li < uvLayers.length; li++) {
      uvLayers[li].perFace[fi] = src.uvLayers[li].perFace[srcFi];
    }
  }
  return {
    vertices: vertices,
    faces: faces,
    faceMaterial: faceMaterial,
    faceSmooth: faceSmooth,
    uvLayers: uvLayers,
  };
}

// ---------------------------------------------------------------------------
// Local reusable component library (no network, no imports)
// ---------------------------------------------------------------------------

function vSub(a, b) { return [a[0] - b[0], a[1] - b[1], a[2] - b[2]]; }
function vScale(a, s) { return [a[0] * s, a[1] * s, a[2] * s]; }
function vCross(a, b) {
  return [
    a[1] * b[2] - a[2] * b[1],
    a[2] * b[0] - a[0] * b[2],
    a[0] * b[1] - a[1] * b[0],
  ];
}
function vLen(a) { return Math.sqrt(a[0] * a[0] + a[1] * a[1] + a[2] * a[2]); }
function vNorm(a) {
  const l = vLen(a);
  if (l < 1e-12) return [0, 0, 1];
  return [a[0] / l, a[1] / l, a[2] / l];
}

function newGeo() {
  return { vertices: [], faces: [], faceMaterials: [] };
}

function gFace(geo, indices, materialIndex) {
  geo.faces.push(indices);
  geo.faceMaterials.push(materialIndex === undefined ? 0 : materialIndex);
}

function gAddBox(geo, minX, minY, minZ, maxX, maxY, maxZ, materialIndex) {
  const base = geo.vertices.length;
  const verts = [
    [minX, minY, minZ], [maxX, minY, minZ], [maxX, maxY, minZ], [minX, maxY, minZ],
    [minX, minY, maxZ], [maxX, minY, maxZ], [maxX, maxY, maxZ], [minX, maxY, maxZ],
  ];
  for (let i = 0; i < 8; i++) geo.vertices.push(verts[i]);
  const faces = [
    [0, 3, 2, 1], [4, 5, 6, 7], [0, 1, 5, 4],
    [1, 2, 6, 5], [2, 3, 7, 6], [3, 0, 4, 7],
  ];
  for (let i = 0; i < faces.length; i++) {
    const f = faces[i];
    gFace(geo, [base + f[0], base + f[1], base + f[2], base + f[3]], materialIndex);
  }
}

function tubeRadiusAt(spec, i) {
  if (typeof spec === "number") return spec;
  if (Array.isArray(spec)) return spec[Math.min(i, spec.length - 1)];
  return 0.01;
}

function gAddTube(geo, path, radiusSpec, sides, closed, materialIndex, options) {
  const n = path.length;
  if (n < 2) throw new Error("parts: internal tube path is too short");
  if (closed && n < 3) throw new Error("parts: internal closed tube path needs 3 points");
  const opts = options || {};
  const capStartMat = opts.capStartMaterial === undefined ? materialIndex : opts.capStartMaterial;
  const capEndMat = opts.capEndMaterial === undefined ? materialIndex : opts.capEndMaterial;
  const tangents = [];
  for (let i = 0; i < n; i++) {
    let prev, next;
    if (closed) {
      prev = path[(i - 1 + n) % n];
      next = path[(i + 1) % n];
    } else {
      prev = path[i === 0 ? 0 : i - 1];
      next = path[i === n - 1 ? n - 1 : i + 1];
    }
    tangents.push(vNorm(vSub(next, prev)));
  }
  const normals = [];
  const binormals = [];
  let prevNormal = null;
  for (let i = 0; i < n; i++) {
    const t = tangents[i];
    let nrm;
    if (prevNormal === null) {
      const ref = Math.abs(t[2]) < 0.9 ? [0, 0, 1] : [0, 1, 0];
      nrm = vNorm(vCross(t, ref));
    } else {
      const dot = prevNormal[0] * t[0] + prevNormal[1] * t[1] + prevNormal[2] * t[2];
      const projected = vSub(prevNormal, vScale(t, dot));
      if (vLen(projected) < 1e-8) {
        const ref = Math.abs(t[2]) < 0.9 ? [0, 0, 1] : [0, 1, 0];
        nrm = vNorm(vCross(t, ref));
      } else {
        nrm = vNorm(projected);
      }
    }
    const bin = vNorm(vCross(t, nrm));
    normals.push(nrm);
    binormals.push(bin);
    prevNormal = nrm;
  }
  const base = geo.vertices.length;
  for (let i = 0; i < n; i++) {
    const p = path[i];
    const r = tubeRadiusAt(radiusSpec, i);
    const N = normals[i];
    const B = binormals[i];
    for (let k = 0; k < sides; k++) {
      const a = 2 * Math.PI * k / sides;
      const ca = Math.cos(a);
      const sa = Math.sin(a);
      geo.vertices.push([
        p[0] + r * (ca * N[0] + sa * B[0]),
        p[1] + r * (ca * N[1] + sa * B[1]),
        p[2] + r * (ca * N[2] + sa * B[2]),
      ]);
    }
  }
  const ringCount = closed ? n : n - 1;
  for (let i = 0; i < ringCount; i++) {
    const next = (i + 1) % n;
    for (let k = 0; k < sides; k++) {
      const k2 = (k + 1) % sides;
      const a = base + i * sides + k;
      const b = base + i * sides + k2;
      const c = base + next * sides + k2;
      const d = base + next * sides + k;
      gFace(geo, [a, b, c, d], materialIndex);
    }
  }
  if (!closed) {
    const startCap = [];
    for (let k = sides - 1; k >= 0; k--) startCap.push(base + k);
    gFace(geo, startCap, capStartMat);
    const endCap = [];
    for (let k = 0; k < sides; k++) endCap.push(base + (n - 1) * sides + k);
    gFace(geo, endCap, capEndMat);
  }
}

function gAddCylinder(geo, a, b, radiusA, radiusB, sides, materialIndex) {
  gAddTube(geo, [a, b], [radiusA, radiusB], sides, false, materialIndex);
}

function roundedPolyline2D(points, radius, steps) {
  const n = points.length;
  if (n < 3) return points.map((p) => [p[0], p[1]]);
  const stepCount = steps || 6;
  const out = [];
  out.push([points[0][0], points[0][1]]);
  for (let i = 1; i < n - 1; i++) {
    const prev = points[i - 1];
    const cur = points[i];
    const next = points[i + 1];
    const v1 = [prev[0] - cur[0], prev[1] - cur[1]];
    const v2 = [next[0] - cur[0], next[1] - cur[1]];
    const l1 = Math.hypot(v1[0], v1[1]);
    const l2 = Math.hypot(v2[0], v2[1]);
    const d = Math.min(radius, 0.45 * l1, 0.45 * l2);
    const a = [cur[0] + v1[0] / l1 * d, cur[1] + v1[1] / l1 * d];
    const b = [cur[0] + v2[0] / l2 * d, cur[1] + v2[1] / l2 * d];
    out.push(a);
    for (let s = 1; s < stepCount; s++) {
      const t = s / stepCount;
      const u = 1 - t;
      out.push([
        u * u * a[0] + 2 * u * t * cur[0] + t * t * b[0],
        u * u * a[1] + 2 * u * t * cur[1] + t * t * b[1],
      ]);
    }
    out.push(b);
  }
  out.push([points[n - 1][0], points[n - 1][1]]);
  return out;
}

function buildHinge(geo, p) {
  const halfWidth = p.width / 2;
  const leafInner = p.knuckle_radius * 0.55;
  gAddBox(geo, -halfWidth, -p.thickness / 2, 0, -leafInner, p.thickness / 2, p.height, 0);
  gAddBox(geo, leafInner, -p.thickness / 2, 0, halfWidth, p.thickness / 2, p.height, 0);
  gAddCylinder(geo, [0, 0, 0], [0, 0, p.height], p.knuckle_radius, p.knuckle_radius, 18, 0);
  gAddCylinder(
    geo,
    [0, 0, -p.pin_extension],
    [0, 0, p.height + p.pin_extension],
    p.pin_radius,
    p.pin_radius,
    12,
    0
  );
}

function buildHandle(geo, p) {
  const edgeReach = Math.max(p.bar_radius, p.mount_radius);
  const legX = p.width / 2 - edgeReach;
  const barY = p.projection - p.bar_radius;
  const path2 = roundedPolyline2D(
    [[-legX, 0], [-legX, barY], [legX, barY], [legX, 0]],
    p.corner_radius,
    6
  );
  const path3 = path2.map((pt) => [pt[0], pt[1], 0]);
  gAddTube(geo, path3, p.bar_radius, 10, false, 0);
  gAddCylinder(geo, [-legX, 0, 0], [-legX, p.mount_height, 0], p.mount_radius, p.mount_radius, 16, 0);
  gAddCylinder(geo, [legX, 0, 0], [legX, p.mount_height, 0], p.mount_radius, p.mount_radius, 16, 0);
}

function buildGear(geo, p) {
  const rootRadius = p.outer_radius - p.tooth_depth;
  const n = p.teeth * 4;
  const pitch = 2 * Math.PI / p.teeth;
  const outerAngles = new Array(n);
  const outerRadii = new Array(n);
  for (let t = 0; t < p.teeth; t++) {
    const center = t * pitch;
    const base = t * 4;
    outerAngles[base] = center - 0.25 * pitch;
    outerAngles[base + 1] = center - 0.15 * pitch;
    outerAngles[base + 2] = center + 0.15 * pitch;
    outerAngles[base + 3] = center + 0.25 * pitch;
    outerRadii[base] = rootRadius;
    outerRadii[base + 1] = p.outer_radius;
    outerRadii[base + 2] = p.outer_radius;
    outerRadii[base + 3] = rootRadius;
  }
  const z0 = -p.thickness / 2;
  const z1 = p.thickness / 2;
  const outerX = new Array(n);
  const outerY = new Array(n);
  for (let i = 0; i < n; i++) {
    outerX[i] = outerRadii[i] * Math.cos(outerAngles[i]);
    outerY[i] = outerRadii[i] * Math.sin(outerAngles[i]);
  }
  const base = geo.vertices.length;
  for (let i = 0; i < n; i++) geo.vertices.push([outerX[i], outerY[i], z0]);
  for (let i = 0; i < n; i++) geo.vertices.push([outerX[i], outerY[i], z1]);
  for (let i = 0; i < n; i++) {
    const j = (i + 1) % n;
    const bi = base + i;
    const bj = base + j;
    const ti = base + n + i;
    const tj = base + n + j;
    gFace(geo, [bi, bj, tj, ti], 0);
  }
  if (p.bore_radius <= 0) {
    const centerBottom = geo.vertices.length;
    geo.vertices.push([0, 0, z0]);
    const centerTop = geo.vertices.length;
    geo.vertices.push([0, 0, z1]);
    for (let i = 0; i < n; i++) {
      const j = (i + 1) % n;
      const bi = base + i;
      const bj = base + j;
      const ti = base + n + i;
      const tj = base + n + j;
      gFace(geo, [centerTop, ti, tj], 0);
      gFace(geo, [centerBottom, bj, bi], 0);
    }
  } else {
    const innerBase = geo.vertices.length;
    for (let i = 0; i < n; i++) {
      const x = p.bore_radius * Math.cos(outerAngles[i]);
      const y = p.bore_radius * Math.sin(outerAngles[i]);
      geo.vertices.push([x, y, z0]);
    }
    for (let i = 0; i < n; i++) {
      const x = p.bore_radius * Math.cos(outerAngles[i]);
      const y = p.bore_radius * Math.sin(outerAngles[i]);
      geo.vertices.push([x, y, z1]);
    }
    for (let i = 0; i < n; i++) {
      const j = (i + 1) % n;
      const bi = base + i;
      const bj = base + j;
      const ti = base + n + i;
      const tj = base + n + j;
      const ibi = innerBase + i;
      const ibj = innerBase + j;
      const iti = innerBase + n + i;
      const itj = innerBase + n + j;
      gFace(geo, [ibi, iti, itj, ibj], 0);
      gFace(geo, [ti, tj, itj, iti], 0);
      gFace(geo, [bi, ibi, ibj, bj], 0);
    }
  }
}

function buildScrew(geo, p) {
  const tipRadius = p.shaft_radius * 0.45;
  const headBottom = p.length - p.head_height;
  gAddCylinder(geo, [0, 0, 0], [0, 0, p.tip_length], tipRadius, p.shaft_radius, 12, 0);
  gAddCylinder(
    geo,
    [0, 0, p.tip_length],
    [0, 0, headBottom],
    p.shaft_radius,
    p.shaft_radius,
    12,
    0
  );
  const sides = p.head === "hex" ? 6 : 24;
  gAddCylinder(geo, [0, 0, headBottom], [0, 0, p.length], p.head_radius, p.head_radius, sides, 0);
}

function buildCable(geo, p) {
  const path = [];
  for (let i = 0; i <= p.segments; i++) {
    const t = i / p.segments;
    path.push([
      (t - 0.5) * p.length,
      0,
      -p.sag * 4 * t * (1 - t),
    ]);
  }
  gAddTube(geo, path, p.radius, p.sides, false, 0);
}

function buildRailing(geo, p) {
  const xStart = -(p.length / 2 - p.post_radius);
  const xEnd = p.length / 2 - p.post_radius;
  for (let i = 0; i < p.posts; i++) {
    const x = p.posts === 1 ? 0 : xStart + (xEnd - xStart) * i / (p.posts - 1);
    gAddCylinder(geo, [x, 0, 0], [x, 0, p.height], p.post_radius, p.post_radius, 12, 0);
  }
  const railTopZ = p.height - p.rail_radius;
  const railBottomZ = Math.max(p.rail_radius, p.height * 0.15);
  const railZs = [];
  if (p.rails === 1) {
    railZs.push(railTopZ);
  } else {
    for (let j = 0; j < p.rails; j++) {
      railZs.push(railTopZ - j * (railTopZ - railBottomZ) / (p.rails - 1));
    }
  }
  for (let j = 0; j < railZs.length; j++) {
    gAddCylinder(
      geo,
      [xStart, 0, railZs[j]],
      [xEnd, 0, railZs[j]],
      p.rail_radius,
      p.rail_radius,
      10,
      0
    );
  }
  if (p.balusters > 0) {
    const balusterRadius = p.rail_radius * 0.35;
    for (let k = 0; k < p.balusters; k++) {
      const x = xStart + (xEnd - xStart) * (k + 1) / (p.balusters + 1);
      gAddCylinder(
        geo,
        [x, 0, railBottomZ],
        [x, 0, railTopZ],
        balusterRadius,
        balusterRadius,
        8,
        0
      );
    }
  }
}

const COMPONENT_SPECS = {
  hinge: {
    label: "Hinge",
    axes: "pin along Z; leaves span X, thickness along Y; base Z=0",
    params: {
      height: { type: "number", default: 0.10, min: 0.01, max: 2 },
      width: { type: "number", default: 0.09, min: 0.01, max: 2 },
      thickness: { type: "number", default: 0.003, min: 0.0005, max: 0.2 },
      knuckle_radius: { type: "number", default: 0.006, min: 0.001, max: 0.1 },
      pin_radius: { type: "number", default: 0.003, min: 0.0005, max: 0.05 },
      pin_extension: { type: "number", default: 0.003, min: 0, max: 0.2 },
    },
    validate: (p) => {
      if (p.width <= 2 * p.knuckle_radius + 0.001) {
        return "hinge width must exceed 2 * knuckle_radius + 0.001";
      }
      if (p.pin_radius >= p.knuckle_radius) {
        return "hinge pin_radius must be smaller than knuckle_radius";
      }
      return null;
    },
    build: buildHinge,
  },
  handle: {
    label: "Handle",
    axes: "bar along X, projection along +Y from mounting plane Y=0, Z up",
    params: {
      width: { type: "number", default: 0.16, min: 0.02, max: 3 },
      projection: { type: "number", default: 0.045, min: 0.005, max: 0.5 },
      bar_radius: { type: "number", default: 0.008, min: 0.001, max: 0.1 },
      mount_radius: { type: "number", default: 0.014, min: 0.002, max: 0.2 },
      corner_radius: { type: "number", default: 0.01, min: 0.001, max: 0.2 },
      mount_height: { type: "number", default: 0.006, min: 0.001, max: 0.1 },
    },
    validate: (p) => {
      const edgeReach = Math.max(p.bar_radius, p.mount_radius);
      if (p.width <= 2 * edgeReach + 0.001) {
        return "handle width must exceed 2 * max(bar_radius, mount_radius) + 0.001";
      }
      if (p.projection <= p.bar_radius * 1.5) {
        return "handle projection must exceed 1.5 * bar_radius";
      }
      const maxCorner = Math.min(p.width / 4, p.projection / 3);
      if (p.corner_radius > maxCorner) {
        return "handle corner_radius must be <= min(width/4, projection/3) (" + maxCorner + ")";
      }
      if (p.mount_height >= p.projection - p.bar_radius) {
        return "handle mount_height must be smaller than projection - bar_radius";
      }
      return null;
    },
    build: buildHandle,
  },
  gear: {
    label: "Gear",
    axes: "axis along Z, centered at origin, thickness spans Z",
    params: {
      teeth: { type: "integer", default: 16, min: 6, max: 96 },
      outer_radius: { type: "number", default: 0.06, min: 0.005, max: 2 },
      tooth_depth: { type: "number", default: 0.008, min: 0.0005, max: 1 },
      thickness: { type: "number", default: 0.012, min: 0.001, max: 1 },
      bore_radius: { type: "number", default: 0.012, min: 0, max: 1 },
    },
    validate: (p) => {
      const rootRadius = p.outer_radius - p.tooth_depth;
      if (rootRadius <= 0) return "gear tooth_depth must be smaller than outer_radius";
      if (p.bore_radius >= rootRadius * 0.9) {
        return "gear bore_radius must be 0 or smaller than 0.9 * root radius (" + (rootRadius * 0.9) + ")";
      }
      return null;
    },
    build: buildGear,
  },
  screw: {
    label: "Screw",
    axes: "axis along Z from tip Z=0 to head top Z=length, centered X/Y",
    params: {
      shaft_radius: { type: "number", default: 0.0035, min: 0.0005, max: 0.2 },
      length: { type: "number", default: 0.035, min: 0.004, max: 1 },
      head_radius: { type: "number", default: 0.0075, min: 0.001, max: 0.5 },
      head_height: { type: "number", default: 0.004, min: 0.001, max: 0.5 },
      tip_length: { type: "number", default: 0.004, min: 0.0005, max: 0.5 },
      head: { type: "enum", default: "hex", values: ["hex", "round"] },
    },
    validate: (p) => {
      if (p.head_radius <= p.shaft_radius) return "screw head_radius must exceed shaft_radius";
      if (p.length <= p.head_height + p.tip_length) {
        return "screw length must exceed head_height + tip_length";
      }
      return null;
    },
    build: buildScrew,
  },
  cable: {
    label: "Cable",
    axes: "runs along X from -length/2 to +length/2, sags toward -Z, centered Y=0",
    params: {
      length: { type: "number", default: 0.30, min: 0.02, max: 10 },
      sag: { type: "number", default: 0.08, min: 0, max: 10 },
      radius: { type: "number", default: 0.006, min: 0.0005, max: 0.2 },
      segments: { type: "integer", default: 24, min: 4, max: 256 },
      sides: { type: "integer", default: 8, min: 3, max: 32 },
    },
    validate: () => null,
    build: buildCable,
  },
  railing: {
    label: "Railing",
    axes: "spans X centered at origin, base Z=0 to height, depth along Y",
    params: {
      length: { type: "number", default: 0.90, min: 0.05, max: 20 },
      height: { type: "number", default: 0.90, min: 0.05, max: 10 },
      post_radius: { type: "number", default: 0.02, min: 0.001, max: 0.2 },
      rail_radius: { type: "number", default: 0.016, min: 0.001, max: 0.2 },
      posts: { type: "integer", default: 2, min: 2, max: 64 },
      rails: { type: "integer", default: 2, min: 1, max: 4 },
      balusters: { type: "integer", default: 0, min: 0, max: 64 },
    },
    validate: (p) => {
      if (p.length <= 4 * p.post_radius) {
        return "railing length must exceed 4 * post_radius";
      }
      const spacing = (p.length - 2 * p.post_radius) / (p.posts - 1);
      if (spacing < 2 * p.post_radius) {
        return "railing posts too dense: spacing " + spacing + " is less than 2 * post_radius";
      }
      if (p.height <= 3 * p.rail_radius + 0.005) {
        return "railing height must exceed 3 * rail_radius + 0.005";
      }
      return null;
    },
    build: buildRailing,
  },
};

const COMPONENT_ORDER = ["hinge", "handle", "gear", "screw", "cable", "railing"];

function resolveComponentParams(kind, raw) {
  const def = COMPONENT_SPECS[kind];
  if (raw === undefined || raw === null) raw = {};
  if (!isObj(raw)) {
    return {
      error: {
        code: "INVALID_COMPONENT_PARAM",
        message: "component params must be a JSON object",
        hint: "Pass params such as {\"width\":0.16} or omit it for defaults",
      },
    };
  }
  const names = Object.keys(raw);
  for (let i = 0; i < names.length; i++) {
    if (!Object.prototype.hasOwnProperty.call(def.params, names[i])) {
      return {
        error: {
          code: "INVALID_COMPONENT_PARAM",
          message: "unknown " + kind + " parameter '" + names[i] + "'",
          hint: "Allowed " + kind + " params: " + Object.keys(def.params).join(", "),
        },
      };
    }
  }
  const out = {};
  const keys = Object.keys(def.params);
  for (let i = 0; i < keys.length; i++) {
    const key = keys[i];
    const spec = def.params[key];
    const value = Object.prototype.hasOwnProperty.call(raw, key) ? raw[key] : spec.default;
    if (spec.type === "number") {
      if (!isNum(value) || value < spec.min || value > spec.max) {
        return {
          error: {
            code: "INVALID_COMPONENT_PARAM",
            message: kind + " " + key + " must be a finite number in [" + spec.min + ", " + spec.max + "] (got " + String(value) + ")",
            hint: "All library dimensions are metres",
          },
        };
      }
      out[key] = value;
    } else if (spec.type === "integer") {
      if (!Number.isInteger(value) || value < spec.min || value > spec.max) {
        return {
          error: {
            code: "INVALID_COMPONENT_PARAM",
            message: kind + " " + key + " must be an integer in [" + spec.min + ", " + spec.max + "] (got " + String(value) + ")",
            hint: "Pass a whole number for " + key,
          },
        };
      }
      out[key] = value;
    } else if (spec.type === "enum") {
      if (typeof value !== "string" || spec.values.indexOf(value) === -1) {
        return {
          error: {
            code: "INVALID_COMPONENT_PARAM",
            message: kind + " " + key + " must be one of " + spec.values.join(", ") + " (got " + String(value) + ")",
            hint: "Pass one of the listed string values",
          },
        };
      }
      out[key] = value;
    }
  }
  const message = def.validate ? def.validate(out) : null;
  if (message) {
    return {
      error: {
        code: "INVALID_COMPONENT_PARAM",
        message: kind + ": " + message,
        hint: "Adjust the component params; all dimensions are metres",
      },
    };
  }
  return { params: out };
}

function buildComponentGeometry(kind, rawParams) {
  if (typeof kind !== "string" || !Object.prototype.hasOwnProperty.call(COMPONENT_SPECS, kind)) {
    return {
      error: {
        code: "COMPONENT_UNKNOWN",
        message: "unknown library component '" + String(kind) + "'",
        hint: "Use one of: " + COMPONENT_ORDER.join(", ") + "; pass part:'list' to inspect defaults",
      },
    };
  }
  const resolved = resolveComponentParams(kind, rawParams);
  if (resolved.error) return resolved;
  const def = COMPONENT_SPECS[kind];
  const geo = newGeo();
  def.build(geo, resolved.params);
  return { kind: kind, params: resolved.params, geo: geo };
}

function libraryCatalog() {
  return COMPONENT_ORDER.map((kind) => {
    const def = COMPONENT_SPECS[kind];
    const params = {};
    const keys = Object.keys(def.params);
    for (let i = 0; i < keys.length; i++) {
      const key = keys[i];
      const spec = def.params[key];
      const item = { type: spec.type, default: spec.default };
      if (spec.min !== undefined) item.min = spec.min;
      if (spec.max !== undefined) item.max = spec.max;
      if (spec.values !== undefined) item.values = spec.values.slice();
      params[key] = item;
    }
    return {
      kind: kind,
      label: def.label,
      axes: def.axes,
      params: params,
    };
  });
}

function geometryBounds(vertices) {
  let minX = Infinity, minY = Infinity, minZ = Infinity;
  let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
  for (let i = 0; i < vertices.length; i++) {
    const v = vertices[i];
    if (v[0] < minX) minX = v[0];
    if (v[1] < minY) minY = v[1];
    if (v[2] < minZ) minZ = v[2];
    if (v[0] > maxX) maxX = v[0];
    if (v[1] > maxY) maxY = v[1];
    if (v[2] > maxZ) maxZ = v[2];
  }
  return vertices.length > 0
    ? { min: [clean(minX), clean(minY), clean(minZ)], max: [clean(maxX), clean(maxY), clean(maxZ)] }
    : null;
}

function makeLibraryMaterial(kind, existingName, materialId) {
  const mat = D.materials.new(existingName);
  mat.use_nodes = true;
  mat["bk_id"] = materialId;
  mat["bk_label"] = "Library " + COMPONENT_SPECS[kind].label + " Material";
  mat["bk_role"] = "library.material." + kind;
  const bsdf = mat.node_tree.nodes.get("Principled BSDF");
  if (bsdf) {
    if (bsdf.inputs.get("Base Color")) {
      bsdf.inputs.get("Base Color").default_value = [0.58, 0.61, 0.66, 1];
    }
    if (bsdf.inputs.get("Metallic")) bsdf.inputs.get("Metallic").default_value = 0.75;
    if (bsdf.inputs.get("Roughness")) bsdf.inputs.get("Roughness").default_value = 0.38;
  }
  return mat;
}

// ---------------------------------------------------------------------------
// Shared operation helpers
// ---------------------------------------------------------------------------

function hasCustomProp(datablock, key) {
  if (!datablock || typeof datablock.keys !== "function") return false;
  const keys = datablock.keys();
  for (let i = 0; i < keys.length; i++) if (keys[i] === key) return true;
  return false;
}

function propsEqual(a, b) {
  const ka = Object.keys(a);
  const kb = Object.keys(b);
  if (ka.length !== kb.length) return false;
  for (let i = 0; i < ka.length; i++) {
    const key = ka[i];
    if (!Object.prototype.hasOwnProperty.call(b, key)) return false;
    if (a[key] !== b[key]) return false;
  }
  return true;
}

function parentName(ob) {
  return ob.parent ? ob.parent.name : null;
}

function worldAxisFactors(ob) {
  const m = flatMatrix(ob);
  const scale = unitScale();
  const out = [];
  for (let c = 0; c < 3; c++) {
    const len = Math.sqrt(m[c] * m[c] + m[4 + c] * m[4 + c] + m[8 + c] * m[8 + c]);
    out.push(scale * len);
  }
  return out;
}

function targetSlotIndex(slots, material) {
  if (!material) return -1;
  for (let i = 0; i < slots.length; i++) {
    if (slots[i] && slots[i].name === material.name) return i;
  }
  return -1;
}

function plannedSplitOutputs(target, idPrefixOpt, namePrefixOpt, labelPrefixOpt, newCount, used) {
  const sourceId = idValue(target["bk_id"]);
  const sourceLabel = labelValue(target, target["bk_label"]);
  const autoIdBase = sourceId + "/split";
  const autoNameBase = target.name + "_Split";
  const autoLabelBase = sourceLabel + " Split";

  const idsFree = (prefix) => {
    for (let k = 1; k <= newCount; k++) {
      const id = prefix + "." + k;
      if (used.ids.has(id) || used.ids.has(id + "/mesh")) return false;
    }
    return true;
  };
  const namesFree = (prefix) => {
    for (let k = 1; k <= newCount; k++) {
      const name = prefix + "_" + k;
      const meshName = name + "_Mesh";
      if (name.length > MAX_NAME_LENGTH || meshName.length > MAX_NAME_LENGTH) return false;
      if (used.objects.has(name) || used.meshes.has(meshName)) return false;
    }
    return true;
  };

  let idPrefix;
  if (idPrefixOpt !== undefined) {
    if (!idsFree(idPrefixOpt)) {
      return {
        error: {
          code: "ID_CONFLICT",
          message: "split id_prefix '" + idPrefixOpt + "' generates an existing or duplicate bk_id",
          hint: "Choose a prefix whose '<prefix>.<n>' IDs and '<id>/mesh' IDs are unused, or omit id_prefix for automatic IDs",
        },
      };
    }
    idPrefix = idPrefixOpt;
  } else {
    let attempt = 0;
    while (true) {
      const candidate = attempt === 0 ? autoIdBase : autoIdBase + "-" + attempt;
      if (idsFree(candidate)) { idPrefix = candidate; break; }
      attempt++;
    }
  }

  let namePrefix;
  if (namePrefixOpt !== undefined) {
    if (namePrefixOpt.length + 7 > MAX_NAME_LENGTH) {
      return {
        error: {
          code: "INVALID_OPTION",
          message: "split name_prefix is too long for generated object and mesh names",
          hint: "Keep name_prefix at most " + (MAX_NAME_LENGTH - 7) + " characters",
        },
      };
    }
    if (!namesFree(namePrefixOpt)) {
      return {
        error: {
          code: "NAME_CONFLICT",
          message: "split name_prefix '" + namePrefixOpt + "' generates an existing object or mesh name",
          hint: "Choose an unused prefix or omit name_prefix for automatic names",
          details: { name_prefix: namePrefixOpt },
        },
      };
    }
    namePrefix = namePrefixOpt;
  } else {
    let attempt = 0;
    while (true) {
      const candidate = attempt === 0 ? autoNameBase : autoNameBase + "_" + attempt;
      if (namesFree(candidate)) { namePrefix = candidate; break; }
      attempt++;
    }
  }

  const labelPrefix = labelPrefixOpt !== undefined ? labelPrefixOpt : autoLabelBase;
  const planned = [];
  for (let k = 1; k <= newCount; k++) {
    const id = idPrefix + "." + k;
    const name = namePrefix + "_" + k;
    const meshId = id + "/mesh";
    const meshName = name + "_Mesh";
    used.ids.add(id);
    used.ids.add(meshId);
    used.objects.add(name);
    used.meshes.add(meshName);
    planned.push({
      id: id,
      name: name,
      meshId: meshId,
      meshName: meshName,
      label: labelPrefix + " " + k,
    });
  }
  return { planned: planned, id_prefix: idPrefix, name_prefix: namePrefix, label_prefix: labelPrefix };
}

function customPropInfo(datablock, key) {
  if (datablock === null || datablock === undefined || typeof datablock.keys !== "function") {
    return { present: false, value: null };
  }
  let keys;
  try {
    keys = datablock.keys();
  } catch (error) {
    return { present: false, value: null };
  }
  for (let i = 0; i < keys.length; i++) {
    if (keys[i] === key) return { present: true, value: datablock[key] };
  }
  return { present: false, value: null };
}

function customStringValue(value) {
  if (typeof value === "string" && value.length > 0) return value;
  if (typeof value === "number" && Number.isFinite(value)) return String(value);
  if (typeof value === "boolean") return String(value);
  return null;
}

function meshIdentityInfo(mesh) {
  const idInfo = customPropInfo(mesh, "bk_id");
  const objectInfo = customPropInfo(mesh, "bk_object_id");
  return {
    hasId: idInfo.present,
    id: customStringValue(idInfo.value),
    hasObjectId: objectInfo.present,
    objectId: customStringValue(objectInfo.value),
  };
}

function meshUsersAfterExclusions(mesh, excludedNames) {
  const users = [];
  for (const ob of D.objects) {
    if (ob === null || ob === undefined || ob.type !== "MESH") continue;
    if (excludedNames && excludedNames.has(ob.name)) continue;
    if (ob.data === mesh) users.push(ob);
  }
  users.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  return users;
}

function pickMeshOwner(users) {
  if (users.length === 0) return null;
  for (let i = 0; i < users.length; i++) {
    if (customStringValue(customPropInfo(users[i], "bk_id").value) !== null) return users[i];
  }
  return users[0];
}

function excludedOwnerIds(excludedNames) {
  const ids = new Set();
  for (const ob of D.objects) {
    if (ob === null || ob === undefined || !excludedNames.has(ob.name)) continue;
    const id = customStringValue(customPropInfo(ob, "bk_id").value);
    if (id !== null) ids.add(id);
  }
  return ids;
}

function planMeshOwnerReassignment(identity, remainingUsers, removedIds, usedIds, force) {
  if (!identity.hasId && !identity.hasObjectId) return null;
  let needsReassign = force;
  if (!needsReassign) {
    if (identity.hasObjectId) {
      if (identity.objectId === null) {
        needsReassign = true;
      } else {
        let ownerRemains = false;
        for (let i = 0; i < remainingUsers.length; i++) {
          if (customStringValue(customPropInfo(remainingUsers[i], "bk_id").value) === identity.objectId) {
            ownerRemains = true;
            break;
          }
        }
        needsReassign = !ownerRemains;
      }
    } else if (identity.hasId && identity.id !== null) {
      for (const removedId of removedIds) {
        if (identity.id === removedId + "/mesh" || identity.id.indexOf(removedId + "/") === 0) {
          needsReassign = true;
          break;
        }
      }
    }
  }
  if (!needsReassign) return null;
  const chosen = pickMeshOwner(remainingUsers);
  const chosenId = chosen !== null ? customStringValue(customPropInfo(chosen, "bk_id").value) : null;
  const change = { hasId: identity.hasId, hasObjectId: identity.hasObjectId, deleteObjectId: false };
  if (identity.hasId) {
    const base = chosenId !== null ? chosenId + "/mesh" : (identity.id !== null ? identity.id + "__detached" : "bk-mesh");
    change.id = uniqueId(base, usedIds);
  }
  if (identity.hasObjectId) {
    if (chosenId !== null) change.objectId = chosenId;
    else change.deleteObjectId = true;
  }
  return change;
}

function planDetachedMeshIdentity(target, oldMesh, used, excludedNames) {
  const targetId = customStringValue(customPropInfo(target, "bk_id").value);
  const identity = meshIdentityInfo(oldMesh);
  const remaining = meshUsersAfterExclusions(oldMesh, excludedNames);
  const oldRemains = remaining.length > 0 || !!oldMesh.use_fake_user;
  const targetOwnsOld =
    targetId !== null &&
    (identity.objectId === targetId || (identity.objectId === null && identity.id === targetId + "/mesh"));
  const plan = {
    finalName: oldRemains ? uniqueName(oldMesh.name, used.meshes) : oldMesh.name,
    was_shared: oldRemains,
    meshIdOverride: undefined,
    meshObjectIdOverride: undefined,
    deleteMeshObjectId: false,
    oldIdentityChange: null,
  };
  if (!identity.hasId && !identity.hasObjectId) return plan;
  const removedIds = excludedOwnerIds(excludedNames);
  if (oldRemains) {
    if (targetOwnsOld) {
      plan.oldIdentityChange = planMeshOwnerReassignment(identity, remaining, removedIds, used.ids, true);
    } else {
      if (identity.hasId) {
        const base = targetId !== null ? targetId + "/mesh" : (identity.id !== null ? identity.id + "__detached" : "bk-mesh");
        plan.meshIdOverride = uniqueId(base, used.ids);
      }
      if (identity.hasObjectId) {
        if (targetId !== null) plan.meshObjectIdOverride = targetId;
        else plan.deleteMeshObjectId = true;
      }
      plan.oldIdentityChange = planMeshOwnerReassignment(identity, remaining, removedIds, used.ids, false);
    }
  } else if (identity.hasObjectId && identity.objectId !== targetId) {
    if (identity.hasId) {
      const base = targetId !== null ? targetId + "/mesh" : (identity.id !== null ? identity.id + "__detached" : "bk-mesh");
      plan.meshIdOverride = uniqueId(base, used.ids);
    }
    if (targetId !== null) plan.meshObjectIdOverride = targetId;
    else plan.deleteMeshObjectId = true;
  }
  return plan;
}

function applyMeshIdentityChange(mesh, change) {
  if (!change) return;
  if (change.hasId && change.id !== undefined) mesh["bk_id"] = change.id;
  if (change.hasObjectId) {
    if (change.deleteObjectId) delete mesh["bk_object_id"];
    else if (change.objectId !== undefined) mesh["bk_object_id"] = change.objectId;
  }
}

function verifyMeshIdentityChange(mesh, change, label) {
  if (!change) return;
  if (change.hasId && change.id !== undefined && idValue(mesh["bk_id"]) !== change.id) {
    throw new Error("parts: post-write " + label + " bk_id mismatch");
  }
  if (change.hasObjectId) {
    if (change.deleteObjectId) {
      if (customPropInfo(mesh, "bk_object_id").present) {
        throw new Error("parts: post-write " + label + " kept stale bk_object_id");
      }
    } else if (change.objectId !== undefined && idValue(mesh["bk_object_id"]) !== change.objectId) {
      throw new Error("parts: post-write " + label + " bk_object_id mismatch");
    }
  }
}

function applyTargetMeshIdentityOverrides(props, plan) {
  if (plan.meshIdOverride !== undefined) props.bk_id = plan.meshIdOverride;
  if (plan.deleteMeshObjectId) delete props.bk_object_id;
  else if (plan.meshObjectIdOverride !== undefined) props.bk_object_id = plan.meshObjectIdOverride;
  return props;
}

function verifyTargetMeshIdentity(mesh, plan, label) {
  if (plan.meshIdOverride !== undefined && idValue(mesh["bk_id"]) !== plan.meshIdOverride) {
    throw new Error("parts: post-write " + label + " bk_id mismatch");
  }
  if (plan.deleteMeshObjectId && customPropInfo(mesh, "bk_object_id").present) {
    throw new Error("parts: post-write " + label + " kept stale bk_object_id");
  }
  if (plan.meshObjectIdOverride !== undefined && idValue(mesh["bk_object_id"]) !== plan.meshObjectIdOverride) {
    throw new Error("parts: post-write " + label + " bk_object_id mismatch");
  }
}

function applyDuplicate(op, input, scene, keys) {
  const idOpt = input.id;
  const nameOpt = input.name;
  const labelOpt = input.label;
  if (idOpt !== undefined) {
    const err = requireString(idOpt, "id", false);
    if (err) return failResult(op, input.part, err.code, err.message, err.hint);
  }
  if (nameOpt !== undefined) {
    const err = validateObjectName(nameOpt, "name");
    if (err) return failResult(op, input.part, err.code, err.message, err.hint);
  }
  if (labelOpt !== undefined) {
    const err = requireString(labelOpt, "label", false);
    if (err) return failResult(op, input.part, err.code, err.message, err.hint);
  }
  let recursive = true;
  if (input.recursive !== undefined) {
    if (typeof input.recursive !== "boolean") {
      return failResult(op, input.part, "INVALID_OPTION", "recursive must be a boolean", "Pass true to clone descendants or false for only the target");
    }
    recursive = input.recursive;
  }
  let translateM = [0, 0, 0];
  if (input.translate !== undefined) {
    if (!isVec3(input.translate)) {
      return failResult(op, input.part, "INVALID_OPTION", "translate must be a finite [x,y,z] vector in metres", "Pass three numbers in metres");
    }
    translateM = copyVec3(input.translate);
  }
  const targetRes = resolvePart(scene, input.part, "part", { types: ["MESH", "EMPTY"] });
  if (targetRes.error) return failResult(op, input.part, targetRes.error.code, targetRes.error.message, targetRes.error.hint, targetRes.error.details);
  const root = targetRes.ob;
  const children = buildHierarchy(scene);
  const nodes = subtreePlannedOrder(root, children, recursive);
  for (let i = 0; i < nodes.length; i++) {
    if (nodes[i].type !== "MESH" && nodes[i].type !== "EMPTY") {
      return failResult(op, input.part, "UNSUPPORTED_PART_TYPE", "subtree contains unsupported " + nodes[i].type + " object '" + nodes[i].name + "'", "Duplicate/instance works on MESH and EMPTY parts only");
    }
  }
  const used = {
    objects: new Set(keys.names.objects),
    meshes: new Set(keys.names.meshes),
    ids: new Set(keys.ids),
  };
  if (idOpt !== undefined && used.ids.has(idOpt)) {
    return failResult(op, input.part, "ID_CONFLICT", "bk_id '" + idOpt + "' already exists", "Choose an unused bk_id or omit id to derive a unique one", { id: idOpt });
  }
  if (nameOpt !== undefined && used.objects.has(nameOpt)) {
    return failResult(op, input.part, "NAME_CONFLICT", "object name '" + nameOpt + "' already exists", "Choose an unused object name or omit name to derive one", { name: nameOpt });
  }
  const suffix = op === "duplicate" ? "Copy" : "Instance";
  const sourceRootId = idValue(root["bk_id"]);
  const scale = unitScale();
  const rawTranslate = [translateM[0] / scale, translateM[1] / scale, translateM[2] / scale];
  const translated = translateM[0] !== 0 || translateM[1] !== 0 || translateM[2] !== 0;

  let rootId;
  if (idOpt !== undefined) {
    rootId = idOpt;
    used.ids.add(rootId);
  } else {
    rootId = uniqueId(sourceRootId + (op === "duplicate" ? "/copy" : "/instance"), used.ids);
  }
  let rootName;
  if (nameOpt !== undefined) {
    rootName = nameOpt;
    used.objects.add(rootName);
  } else {
    rootName = uniqueName(root.name + "_" + suffix, used.objects);
  }
  const rootLabel = labelOpt !== undefined
    ? labelOpt
    : labelValue(root, root["bk_label"]) + " " + suffix;

  const entries = [{
    src: root,
    plannedId: rootId,
    plannedName: rootName,
    plannedLabel: rootLabel,
    plannedMeshName: null,
    plannedMeshId: null,
    isRoot: true,
    clone: null,
    collections: collectionSnapshot(root),
    srcWorld: flatMatrix(root),
  }];
  const bySourceName = new Map();
  bySourceName.set(root.name, entries[0]);

  for (let i = 1; i < nodes.length; i++) {
    const src = nodes[i];
    const parentEntry = bySourceName.get(src.parent.name);
    if (!parentEntry) {
      return failResult(op, input.part, "UNSUPPORTED_PART_TYPE", "part hierarchy is inconsistent at '" + src.name + "'", "Inspect the scene hierarchy and ensure parent parts have unique bk_id values");
    }
    const srcId = idValue(src["bk_id"]);
    let rel = src.name;
    if (typeof srcId === "string" && srcId.length > 0) {
      if (srcId.indexOf(sourceRootId + "/") === 0) {
        rel = srcId.slice(sourceRootId.length + 1);
      } else {
        const slash = srcId.lastIndexOf("/");
        rel = slash >= 0 ? srcId.slice(slash + 1) : srcId;
      }
    }
    if (!rel) rel = src.name;
    const plannedId = uniqueId(rootId + "/" + rel, used.ids);
    const plannedName = uniqueName(src.name + "_" + suffix, used.objects);
    const plannedLabel = labelValue(src, src["bk_label"]) + " " + suffix;
    const entry = {
      src: src,
      plannedId: plannedId,
      plannedName: plannedName,
      plannedLabel: plannedLabel,
      plannedMeshName: null,
      plannedMeshId: null,
      isRoot: false,
      clone: null,
      collections: collectionSnapshot(src),
      srcWorld: flatMatrix(src),
    };
    entries.push(entry);
    bySourceName.set(src.name, entry);
  }

  if (op === "duplicate") {
    for (let i = 0; i < entries.length; i++) {
      const entry = entries[i];
      if (entry.src.type !== "MESH") continue;
      entry.plannedMeshName = uniqueName(entry.plannedName + "_Mesh", used.meshes);
      entry.plannedMeshId = uniqueId(entry.plannedId + "/mesh", used.ids);
    }
  }

  for (let i = 0; i < entries.length; i++) {
    const entry = entries[i];
    const src = entry.src;
    const clone = src.copy();
    clone.name = entry.plannedName;
    clone["bk_id"] = entry.plannedId;
    clone["bk_label"] = entry.plannedLabel;
    if (src.type === "MESH" && op === "duplicate") {
      const srcMesh = src.data;
      const newMesh = srcMesh.copy();
      newMesh.name = entry.plannedMeshName;
      newMesh["bk_id"] = entry.plannedMeshId;
      newMesh["bk_label"] = entry.plannedLabel + " Mesh";
      if (hasCustomProp(srcMesh, "bk_object_id")) newMesh["bk_object_id"] = entry.plannedId;
      clone.data = newMesh;
    }
    entry.clone = clone;
    for (let c = 0; c < entry.collections.length; c++) {
      entry.collections[c].objects.link(clone);
    }
  }
  for (let i = 1; i < entries.length; i++) {
    const entry = entries[i];
    const parentEntry = bySourceName.get(entry.src.parent.name);
    entry.clone.parent = parentEntry.clone;
  }
  C.view_layer.update();
  if (translated) {
    const rootClone = entries[0].clone;
    const mw = rootClone.matrix_world.copy();
    mw[0][3] += rawTranslate[0];
    mw[1][3] += rawTranslate[1];
    mw[2][3] += rawTranslate[2];
    rootClone.matrix_world = mw;
    C.view_layer.update();
  }

  // Post-write verification: any failure throws so script.run rolls back.
  for (let i = 0; i < entries.length; i++) {
    const entry = entries[i];
    const clone = entry.clone;
    if (clone.name !== entry.plannedName) {
      throw new Error("parts: post-write name mismatch on " + entry.plannedName + " (got " + clone.name + ")");
    }
    if (idValue(clone["bk_id"]) !== entry.plannedId) {
      throw new Error("parts: post-write bk_id mismatch on " + clone.name);
    }
    const expectedParent = entry.isRoot ? entry.src.parent : bySourceName.get(entry.src.parent.name).clone;
    if (parentName(clone) !== (expectedParent ? expectedParent.name : null)) {
      throw new Error("parts: post-write parent mismatch on " + clone.name);
    }
    const expectedWorld = entry.srcWorld.slice();
    if (translated) {
      expectedWorld[3] += rawTranslate[0];
      expectedWorld[7] += rawTranslate[1];
      expectedWorld[11] += rawTranslate[2];
    }
    if (!matricesNear(flatMatrix(clone), expectedWorld)) {
      throw new Error("parts: post-write world transform mismatch on " + clone.name);
    }
    if (entry.src.type === "MESH") {
      if (op === "instance" && clone.data !== entry.src.data) {
        throw new Error("parts: post-write instance '" + clone.name + "' lost shared mesh data");
      }
      if (op === "duplicate") {
        if (clone.data === entry.src.data) {
          throw new Error("parts: post-write duplicate '" + clone.name + "' still shares source mesh data");
        }
        if (clone.data.vertices.length !== entry.src.data.vertices.length ||
            clone.data.polygons.length !== entry.src.data.polygons.length) {
          throw new Error("parts: post-write duplicate '" + clone.name + "' mesh counts changed");
        }
        if (materialNames(clone.data).join("|") !== materialNames(entry.src.data).join("|")) {
          throw new Error("parts: post-write duplicate '" + clone.name + "' materials changed");
        }
      }
    }
  }

  const created = entries.map((entry) => {
    const info = partInfo(entry.clone);
    const item = {
      id: info.id,
      label: info.label,
      name: info.name,
      type: info.type,
      parent: info.parent,
      source_id: idValue(entry.src["bk_id"]),
      mesh_shared: null,
      data_name: null,
      mesh_id: null,
    };
    if (entry.src.type === "MESH") {
      item.mesh_shared = entry.clone.data === entry.src.data;
      item.data_name = entry.clone.data.name;
      item.mesh_id = idValue(entry.clone.data["bk_id"]);
    }
    return item;
  });

  return successResult(op, partInfo(entries[0].clone), {
    mode: op === "duplicate" ? "copy" : "instance",
    data_sharing: op === "duplicate" ? "independent" : "shared",
    source: partInfo(root),
    recursive: recursive,
    translate_m: translateM,
    created: created,
    after: readObjectStats(entries[0].clone),
  });
}

function applySplit(op, input, scene, keys) {
  let by = "loose";
  if (input.by !== undefined) {
    if (typeof input.by !== "string" || ["loose", "material", "selection"].indexOf(input.by) === -1) {
      return failResult(op, input.part, "INVALID_OPTION", "split by must be 'loose', 'material' or 'selection'", "Use by: loose (default), material or selection");
    }
    by = input.by;
  }
  if (by !== "selection" && input.selection !== undefined) {
    return failResult(op, input.part, "INVALID_OPTION", "selection is only valid with by:'selection'", "Omit selection or set by:'selection'");
  }
  const prefixFields = ["id_prefix", "name_prefix", "label_prefix"];
  for (let i = 0; i < prefixFields.length; i++) {
    const field = prefixFields[i];
    if (input[field] !== undefined) {
      const err = requireString(input[field], field, false);
      if (err) return failResult(op, input.part, err.code, err.message, err.hint);
    }
  }
  const targetRes = resolvePart(scene, input.part, "part", { types: ["MESH"] });
  if (targetRes.error) return failResult(op, input.part, targetRes.error.code, targetRes.error.message, targetRes.error.hint, targetRes.error.details);
  const target = targetRes.ob;
  const src = readMeshSource(target);
  const unsupported = meshUnsupportedData(target, src);
  if (unsupported) return failResult(op, input.part, unsupported.code, unsupported.message, unsupported.hint, unsupported.details);
  const loose = looseGeometryError(target, src);
  if (loose) return failResult(op, input.part, loose.code, loose.message, loose.hint, loose.details);
  const scale = unitScale();
  const rawM = flatMatrix(target);
  const grouped = splitFaceGroups(src, by, input.selection, rawM, scale);
  if (grouped.error) return failResult(op, input.part, grouped.error.code, grouped.error.message, grouped.error.hint, grouped.error.details);
  const groups = grouped.groups;
  const newCount = groups.length - 1;
  const used = {
    objects: new Set(keys.names.objects),
    meshes: new Set(keys.names.meshes),
    ids: new Set(keys.ids),
  };
  const plannedPrefix = plannedSplitOutputs(target, input.id_prefix, input.name_prefix, input.label_prefix, newCount, used);
  if (plannedPrefix.error) return failResult(op, input.part, plannedPrefix.error.code, plannedPrefix.error.message, plannedPrefix.error.hint, plannedPrefix.error.details);
  const planned = plannedPrefix.planned;

  const oldMesh = target.data;
  const oldMeshName = oldMesh.name;
  const oldMeshInfo = planDetachedMeshIdentity(target, oldMesh, used, new Set([target.name]));
  const sourceMeshFinalName = oldMeshInfo.finalName;
  const tempMeshName = uniqueName(oldMeshName + "__bk_split", new Set(used.meshes));
  used.meshes.add(tempMeshName);
  const sourceWorld = flatMatrix(target);
  const sourceInfoBefore = partInfo(target);
  const sourceParentNameBefore = parentName(target);
  const sourceCollections = collectionSnapshot(target);
  const sourceParent = target.parent;
  const sourceMatNames = src.materialNames.slice();
  const sourceProps = {};
  const sourcePropKeys = Object.keys(src.props);
  for (let i = 0; i < sourcePropKeys.length; i++) sourceProps[sourcePropKeys[i]] = src.props[sourcePropKeys[i]];
  applyTargetMeshIdentityOverrides(sourceProps, oldMeshInfo);

  const geos = groups.map((group) => buildGroupGeometry(src, group));
  let totalFaces = 0;
  for (let i = 0; i < geos.length; i++) totalFaces += geos[i].faces.length;
  if (totalFaces !== src.nf) {
    throw new Error("parts: internal split face accounting mismatch");
  }

  const sourceSpec = {
    name: tempMeshName,
    vertices: geos[0].vertices,
    faces: geos[0].faces,
    faceMaterial: geos[0].faceMaterial,
    faceSmooth: geos[0].faceSmooth,
    uvLayers: geos[0].uvLayers,
    materials: src.materials.slice(),
    props: sourceProps,
  };
  const newSourceMesh = createMeshFromSpec(sourceSpec);
  const newObjects = [];
  for (let i = 0; i < planned.length; i++) {
    const plan = planned[i];
    const geo = geos[i + 1];
    const meshProps = {};
    for (let k = 0; k < sourcePropKeys.length; k++) {
      const key = sourcePropKeys[k];
      if (key === "bk_id" || key === "bk_label" || key === "bk_object_id") continue;
      meshProps[key] = src.props[key];
    }
    meshProps.bk_id = plan.meshId;
    meshProps.bk_label = plan.label + " Mesh";
    meshProps.bk_object_id = plan.id;
    const mesh = createMeshFromSpec({
      name: plan.meshName,
      vertices: geo.vertices,
      faces: geo.faces,
      faceMaterial: geo.faceMaterial,
      faceSmooth: geo.faceSmooth,
      uvLayers: geo.uvLayers,
      materials: src.materials.slice(),
      props: meshProps,
    });
    const ob = D.objects.new(plan.name, mesh);
    linkObjectLikeSource(ob, target, sourceCollections);
    if (sourceParent) ob.parent = sourceParent;
    ob.location = [target.location[0], target.location[1], target.location[2]];
    ob.rotation_mode = target.rotation_mode;
    ob.rotation_euler = [target.rotation_euler[0], target.rotation_euler[1], target.rotation_euler[2]];
    ob.scale = [target.scale[0], target.scale[1], target.scale[2]];
    ob.delta_location = [target.delta_location[0], target.delta_location[1], target.delta_location[2]];
    ob.delta_rotation_euler = [
      target.delta_rotation_euler[0],
      target.delta_rotation_euler[1],
      target.delta_rotation_euler[2],
    ];
    ob.delta_scale = [target.delta_scale[0], target.delta_scale[1], target.delta_scale[2]];
    ob.matrix_parent_inverse = target.matrix_parent_inverse;
    copyObjectProps(target, ob, { bk_id: plan.id, bk_label: plan.label });
    newObjects.push(ob);
  }

  target.data = newSourceMesh;
  removeMeshIfUnused(oldMesh);
  applyMeshIdentityChange(oldMesh, oldMeshInfo.oldIdentityChange);
  if (D.meshes.get(sourceMeshFinalName) === null) {
    newSourceMesh.name = sourceMeshFinalName;
  } else if (newSourceMesh.name !== sourceMeshFinalName) {
    newSourceMesh.name = uniqueName(sourceMeshFinalName, collectNames(D.meshes));
  }
  C.view_layer.update();

  // Post-write verification.
  if (partInfo(target).id !== sourceInfoBefore.id || target.name !== sourceInfoBefore.name ||
      parentName(target) !== sourceParentNameBefore) {
    throw new Error("parts: post-write split changed source identity or hierarchy");
  }
  verifyTargetMeshIdentity(target.data, oldMeshInfo, "split source mesh");
  verifyMeshIdentityChange(oldMesh, oldMeshInfo.oldIdentityChange, "split old mesh");
  if (!matricesNear(flatMatrix(target), sourceWorld)) {
    throw new Error("parts: post-write split changed source world transform");
  }
  if (target.data.vertices.length !== geos[0].vertices.length || target.data.polygons.length !== geos[0].faces.length) {
    throw new Error("parts: post-write split source geometry counts mismatch");
  }
  if (materialNames(target.data).join("|") !== sourceMatNames.join("|")) {
    throw new Error("parts: post-write split changed source materials");
  }
  for (let i = 0; i < planned.length; i++) {
    const ob = newObjects[i];
    const plan = planned[i];
    if (ob.name !== plan.name || idValue(ob["bk_id"]) !== plan.id ||
        parentName(ob) !== (sourceParent ? sourceParent.name : null)) {
      throw new Error("parts: post-write split part identity mismatch on " + plan.name);
    }
    if (!matricesNear(flatMatrix(ob), sourceWorld)) {
      throw new Error("parts: post-write split part world transform mismatch on " + plan.name);
    }
    if (ob.data.name !== plan.meshName || idValue(ob.data["bk_id"]) !== plan.meshId) {
      throw new Error("parts: post-write split part mesh naming mismatch on " + plan.name);
    }
    if (materialNames(ob.data).join("|") !== sourceMatNames.join("|")) {
      throw new Error("parts: post-write split part materials mismatch on " + plan.name);
    }
    if (ob.data.vertices.length !== geos[i + 1].vertices.length || ob.data.polygons.length !== geos[i + 1].faces.length) {
      throw new Error("parts: post-write split part geometry counts mismatch on " + plan.name);
    }
  }

  const created = planned.map((plan, i) => {
    const info = partInfo(newObjects[i]);
    return {
      id: info.id,
      label: info.label,
      name: info.name,
      type: info.type,
      parent: info.parent,
      mesh_name: newObjects[i].data.name,
      mesh_id: idValue(newObjects[i].data["bk_id"]),
      vertices: newObjects[i].data.vertices.length,
      faces: newObjects[i].data.polygons.length,
      source_faces: groups[i + 1].length,
      materials: materialNames(newObjects[i].data),
    };
  });
  const result = {
    by: by,
    source_id: idValue(target["bk_id"]),
    source_mesh_name: target.data.name,
    source_faces: target.data.polygons.length,
    created: created,
    created_count: created.length,
    material_slots: materialNames(target.data),
    after: readObjectStats(target),
    world_transform_preserved: true,
    hierarchy_preserved: true,
    materials_preserved: true,
  };
  if (by === "selection") {
    result.selection = grouped.selection;
    result.selected = grouped.selected;
  }
  return successResult(op, partInfo(target), result);
}

function applyMerge(op, input, scene, keys) {
  if (!Array.isArray(input.parts) || input.parts.length === 0) {
    return failResult(op, input.part, "INVALID_OPTION", "merge requires parts as a nonempty array of bk_id strings", "Pass parts: [\"part-id\", ...] with at least one donor MESH");
  }
  const donorIds = [];
  const seenDonor = new Set();
  for (let i = 0; i < input.parts.length; i++) {
    const id = input.parts[i];
    if (typeof id !== "string" || id.length === 0) {
      return failResult(op, input.part, "INVALID_OPTION", "merge parts[" + i + "] must be a nonempty string bk_id", "Pass donor bk_ids from scripts/inspect.js");
    }
    if (seenDonor.has(id)) {
      return failResult(op, input.part, "INVALID_OPTION", "merge parts repeats bk_id '" + id + "'", "List each donor part once");
    }
    seenDonor.add(id);
    donorIds.push(id);
  }
  let removeSources = true;
  if (input.remove_sources !== undefined) {
    if (typeof input.remove_sources !== "boolean") {
      return failResult(op, input.part, "INVALID_OPTION", "remove_sources must be a boolean", "Pass true (default) to remove donors or false to keep them");
    }
    removeSources = input.remove_sources;
  }
  const targetRes = resolvePart(scene, input.part, "part", { types: ["MESH"] });
  if (targetRes.error) return failResult(op, input.part, targetRes.error.code, targetRes.error.message, targetRes.error.hint, targetRes.error.details);
  const target = targetRes.ob;
  const children = buildHierarchy(scene);
  const donors = [];
  for (let i = 0; i < donorIds.length; i++) {
    const donorId = donorIds[i];
    const res = resolvePart(scene, donorId, "parts[" + i + "]", { types: ["MESH"] });
    if (res.error) return failResult(op, input.part, res.error.code, res.error.message, res.error.hint, res.error.details);
    const donor = res.ob;
    if (donor === target) {
      return failResult(op, input.part, "INVALID_OPTION", "merge donor '" + donorId + "' is the target part", "Merge other parts into the target; remove the target from parts");
    }
    if (removeSources) {
      const kids = children.get(donor.name) || [];
      if (kids.length > 0) {
        return failResult(op, input.part, "PART_HAS_CHILDREN", "donor '" + donorId + "' has " + kids.length + " child part(s)", "Merge leaf parts only or move/remove donor children before merging", { id: donorId, children: kids.slice(0, MAX_SAMPLES).map((k) => idValue(k["bk_id"])) });
      }
    }
    donors.push(donor);
  }

  const targetSrc = readMeshSource(target);
  const unsupportedTarget = meshUnsupportedData(target, targetSrc);
  if (unsupportedTarget) return failResult(op, input.part, unsupportedTarget.code, unsupportedTarget.message, unsupportedTarget.hint, unsupportedTarget.details);
  const looseTarget = looseGeometryError(target, targetSrc);
  if (looseTarget) return failResult(op, input.part, looseTarget.code, looseTarget.message, looseTarget.hint, looseTarget.details);
  const invTarget = invertAffine(flatMatrix(target));
  if (invTarget === null) {
    return failResult(op, input.part, "INVALID_TRANSFORM", "target world matrix is singular and cannot receive donor geometry", "Fix target object/parent scale or rotation before merging");
  }
  const donorSources = [];
  for (let i = 0; i < donors.length; i++) {
    const donor = donors[i];
    const src = readMeshSource(donor);
    const unsupported = meshUnsupportedData(donor, src);
    if (unsupported) return failResult(op, input.part, unsupported.code, "donor part '" + idValue(donor["bk_id"]) + "': " + unsupported.message, unsupported.hint, unsupported.details);
    const loose = looseGeometryError(donor, src);
    if (loose) return failResult(op, input.part, loose.code, loose.message, loose.hint, loose.details);
    const donorWorld = flatMatrix(donor);
    const a = mul4(invTarget, donorWorld);
    if (invertAffine(a) === null) {
      return failResult(op, input.part, "INVALID_TRANSFORM", "donor '" + idValue(donor["bk_id"]) + "' transform maps its geometry to a singular target-local space", "Give the donor an invertible world transform before merging");
    }
    donorSources.push({
      ob: donor,
      src: src,
      transform: a,
      reverse: linearDetSign(a) < 0,
      slotMap: [],
      uvMap: {},
      srcWorld: donorWorld,
    });
  }

  const slots = targetSrc.materials.slice();
  const slotNames = targetSrc.materialNames.slice();
  const targetMatNames = targetSrc.materialNames.slice();
  const uvNames = targetSrc.uvLayers.map((layer) => layer.name);
  for (let i = 0; i < donorSources.length; i++) {
    const d = donorSources[i];
    for (let j = 0; j < d.src.materials.length; j++) {
      const mat = d.src.materials[j];
      const slotName = mat ? mat.name : null;
      let idx = slotNames.indexOf(slotName);
      if (idx === -1) {
        idx = slots.length;
        slots.push(mat ? mat : null);
        slotNames.push(slotName);
      }
      d.slotMap.push(idx);
    }
    for (let li = 0; li < d.src.uvLayers.length; li++) {
      const name = d.src.uvLayers[li].name;
      d.uvMap[name] = d.src.uvLayers[li];
      if (uvNames.indexOf(name) === -1) uvNames.push(name);
    }
  }

  const vertices = [];
  for (let i = 0; i < targetSrc.nv; i++) {
    vertices.push([
      clean(targetSrc.coords[3 * i]),
      clean(targetSrc.coords[3 * i + 1]),
      clean(targetSrc.coords[3 * i + 2]),
    ]);
  }
  const uvOut = uvNames.map((name) => ({ name: name, perFace: [] }));
  const faces = [];
  const faceMaterial = [];
  const faceSmooth = [];
  const uvLookupTarget = {};
  for (let li = 0; li < targetSrc.uvLayers.length; li++) uvLookupTarget[targetSrc.uvLayers[li].name] = targetSrc.uvLayers[li];

  function emitFace(src, srcFi, offset, reverse, outMaterial, uvLookup) {
    const srcFace = src.faces[srcFi];
    const face = new Array(srcFace.length);
    for (let k = 0; k < srcFace.length; k++) {
      const srcK = reverse ? srcFace.length - 1 - k : k;
      face[k] = offset + srcFace[srcK];
    }
    faces.push(face);
    faceMaterial.push(outMaterial);
    faceSmooth.push(src.faceSmooth[srcFi]);
    for (let li = 0; li < uvOut.length; li++) {
      const layer = uvLookup[uvOut[li].name];
      const sourceUvs = layer ? layer.perFace[srcFi] : null;
      const arr = new Array(srcFace.length);
      for (let k = 0; k < srcFace.length; k++) {
        if (sourceUvs) {
          const srcK = reverse ? sourceUvs.length - 1 - k : k;
          const pair = sourceUvs[srcK] || [0, 0];
          arr[k] = [pair[0], pair[1]];
        } else {
          arr[k] = [0, 0];
        }
      }
      uvOut[li].perFace.push(arr);
    }
  }

  for (let fi = 0; fi < targetSrc.nf; fi++) {
    const mat = targetSrc.faceMaterial[fi];
    const normalized = mat >= 0 && mat < targetSrc.materials.length ? mat : 0;
    emitFace(targetSrc, fi, 0, false, normalized, uvLookupTarget);
  }
  for (let i = 0; i < donorSources.length; i++) {
    const d = donorSources[i];
    const offset = vertices.length;
    for (let vi = 0; vi < d.src.nv; vi++) {
      const p = transformLocalPoint(
        d.transform,
        d.src.coords[3 * vi],
        d.src.coords[3 * vi + 1],
        d.src.coords[3 * vi + 2]
      );
      if (!Number.isFinite(p[0]) || !Number.isFinite(p[1]) || !Number.isFinite(p[2])) {
        return failResult(op, input.part, "INVALID_TRANSFORM", "merged donor geometry transforms to non-finite coordinates", "Check target/donor world transforms and mesh coordinates before merging");
      }
      vertices.push([p[0], p[1], p[2]]);
    }
    for (let fi = 0; fi < d.src.nf; fi++) {
      const oldIdx = d.src.faceMaterial[fi];
      const outIdx = oldIdx >= 0 && oldIdx < d.slotMap.length ? d.slotMap[oldIdx] : 0;
      emitFace(d.src, fi, offset, d.reverse, outIdx, d.uvMap);
    }
  }
  const expectedVertices = vertices.length;
  const expectedFaces = faces.length;

  const used = {
    objects: new Set(keys.names.objects),
    meshes: new Set(keys.names.meshes),
    ids: new Set(keys.ids),
  };
  const oldMesh = target.data;
  const oldMeshName = oldMesh.name;
  const donorNames = donors.map((d) => d.name);
  const targetExcludedNames = new Set([target.name]);
  if (removeSources) {
    for (let i = 0; i < donorNames.length; i++) targetExcludedNames.add(donorNames[i]);
  }
  const naming = planDetachedMeshIdentity(target, oldMesh, used, targetExcludedNames);
  const donorMeshChanges = [];
  if (removeSources) {
    const removedDonorNames = new Set(donorNames);
    const removedDonorIds = excludedOwnerIds(removedDonorNames);
    const seenDonorMeshes = new Set([oldMesh.name]);
    const donorMeshes = [];
    for (let i = 0; i < donors.length; i++) {
      const donorMesh = donors[i].data;
      if (seenDonorMeshes.has(donorMesh.name)) continue;
      seenDonorMeshes.add(donorMesh.name);
      donorMeshes.push(donorMesh);
    }
    donorMeshes.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
    for (let i = 0; i < donorMeshes.length; i++) {
      const donorMesh = donorMeshes[i];
      const remaining = meshUsersAfterExclusions(donorMesh, removedDonorNames);
      if (remaining.length === 0 && !donorMesh.use_fake_user) continue;
      const identity = meshIdentityInfo(donorMesh);
      if (!identity.hasId && !identity.hasObjectId) continue;
      const change = planMeshOwnerReassignment(identity, remaining, removedDonorIds, used.ids, false);
      if (change) donorMeshChanges.push({ meshName: donorMesh.name, change: change });
    }
  }
  const tempMeshName = uniqueName(oldMeshName + "__bk_merge", new Set(used.meshes));
  used.meshes.add(tempMeshName);
  const targetProps = {};
  const targetPropKeys = Object.keys(targetSrc.props);
  for (let i = 0; i < targetPropKeys.length; i++) targetProps[targetPropKeys[i]] = targetSrc.props[targetPropKeys[i]];
  applyTargetMeshIdentityOverrides(targetProps, naming);
  const targetWorld = flatMatrix(target);
  const targetInfoBefore = partInfo(target);
  const targetParentBefore = parentName(target);

  const newMesh = createMeshFromSpec({
    name: tempMeshName,
    vertices: vertices,
    faces: faces,
    faceMaterial: faceMaterial,
    faceSmooth: faceSmooth,
    uvLayers: uvOut,
    materials: slots,
    props: targetProps,
  });
  target.data = newMesh;
  removeMeshIfUnused(oldMesh);
  applyMeshIdentityChange(oldMesh, naming.oldIdentityChange);
  if (D.meshes.get(naming.finalName) === null) {
    newMesh.name = naming.finalName;
  } else if (newMesh.name !== naming.finalName) {
    newMesh.name = uniqueName(naming.finalName, collectNames(D.meshes));
  }
  C.view_layer.update();
  if (removeSources) {
    for (let i = 0; i < donors.length; i++) {
      const donor = donors[i];
      const donorMesh = donor.data;
      D.objects.remove(donor, { do_unlink: true });
      removeMeshIfUnused(donorMesh);
    }
    for (let i = 0; i < donorMeshChanges.length; i++) {
      const entry = donorMeshChanges[i];
      const liveMesh = D.meshes.get(entry.meshName);
      if (liveMesh === null) {
        throw new Error("parts: post-write merge removed retained donor mesh '" + entry.meshName + "'");
      }
      applyMeshIdentityChange(liveMesh, entry.change);
    }
    C.view_layer.update();
  }

  // Post-write verification.
  if (partInfo(target).id !== targetInfoBefore.id || target.name !== targetInfoBefore.name ||
      parentName(target) !== targetParentBefore) {
    throw new Error("parts: post-write merge changed target identity or hierarchy");
  }
  verifyTargetMeshIdentity(target.data, naming, "merge target mesh");
  verifyMeshIdentityChange(oldMesh, naming.oldIdentityChange, "merge old target mesh");
  for (let i = 0; i < donorMeshChanges.length; i++) {
    const entry = donorMeshChanges[i];
    const liveMesh = D.meshes.get(entry.meshName);
    if (liveMesh === null) {
      throw new Error("parts: post-write merge lost retained donor mesh '" + entry.meshName + "'");
    }
    verifyMeshIdentityChange(liveMesh, entry.change, "merge retained donor mesh '" + entry.meshName + "'");
  }
  if (!matricesNear(flatMatrix(target), targetWorld)) {
    throw new Error("parts: post-write merge changed target world transform");
  }
  if (target.data.vertices.length !== expectedVertices || target.data.polygons.length !== expectedFaces) {
    throw new Error("parts: post-write merge geometry counts mismatch");
  }
  const afterMatNames = materialNames(target.data);
  if (afterMatNames.length < targetMatNames.length) {
    throw new Error("parts: post-write merge lost target material slots");
  }
  for (let i = 0; i < targetMatNames.length; i++) {
    if (afterMatNames[i] !== targetMatNames[i]) {
      throw new Error("parts: post-write merge reordered target material slots");
    }
  }
  if (afterMatNames.join("|") !== slotNames.join("|")) {
    throw new Error("parts: post-write merge merged material slots mismatch");
  }
  if (removeSources) {
    for (let i = 0; i < donorNames.length; i++) {
      if (D.objects.get(donorNames[i]) !== null) {
        throw new Error("parts: post-write merge left donor object '" + donorNames[i] + "' in the scene");
      }
    }
  }

  return successResult(op, partInfo(target), {
    merged_parts: donorIds.slice(),
    remove_sources: removeSources,
    removed: removeSources ? donorIds.slice() : [],
    vertices: target.data.vertices.length,
    faces: target.data.polygons.length,
    material_slots: afterMatNames,
    target_material_slots: targetMatNames,
    uv_layers: uvNames,
    after: readObjectStats(target),
    world_transform_preserved: true,
    hierarchy_preserved: true,
    materials_preserved: true,
  });
}

function applyReplace(op, input, scene, keys) {
  const hasWith = input.with !== undefined;
  const hasComponent = input.component !== undefined;
  if (hasWith === hasComponent) {
    return failResult(op, input.part, "INVALID_OPTION", "replace requires exactly one of with or component", "Pass with: '<part-bk_id>' or component: 'hinge'|'handle'|'gear'|'screw'|'cable'|'railing'");
  }
  if (hasWith && input.component_params !== undefined) {
    return failResult(op, input.part, "INVALID_OPTION", "component_params is only valid with component", "Omit component_params when replacing with an existing part");
  }
  let sourceId = null;
  let componentKind = null;
  let componentParamsRaw = null;
  let componentBuilt = null;
  if (hasWith) {
    if (typeof input.with !== "string" || input.with.length === 0) {
      return failResult(op, input.part, "INVALID_OPTION", "with must be a nonempty string bk_id", "Pass the unique bk_id of a donor MESH part");
    }
    sourceId = input.with;
  } else {
    if (typeof input.component === "string") {
      componentKind = input.component;
      componentParamsRaw = input.component_params !== undefined ? input.component_params : {};
    } else if (isObj(input.component)) {
      const unknown = checkKeys(input.component, ["kind", "params"], "component", "replace component object");
      if (unknown) return failResult(op, input.part, "INVALID_OPTION", unknown.message, unknown.hint);
      if (typeof input.component.kind !== "string" || input.component.kind.length === 0) {
        return failResult(op, input.part, "INVALID_OPTION", "component.kind must be a nonempty string", "Use {kind:'hinge', params:{...}}");
      }
      if (input.component_params !== undefined) {
        return failResult(op, input.part, "INVALID_OPTION", "pass component params either in component.params or component_params, not both", "Choose one location for component params");
      }
      componentKind = input.component.kind;
      componentParamsRaw = input.component.params !== undefined ? input.component.params : {};
    } else {
      return failResult(op, input.part, "INVALID_OPTION", "component must be a library component name or {kind, params} object", "Use component: 'hinge' or {kind:'hinge', params:{...}}");
    }
    componentBuilt = buildComponentGeometry(componentKind, componentParamsRaw);
    if (componentBuilt.error) {
      return failResult(op, input.part, componentBuilt.error.code, componentBuilt.error.message, componentBuilt.error.hint, componentBuilt.error.details);
    }
  }
  let materialObj = null;
  if (input.material !== undefined) {
    const err = requireString(input.material, "material", false);
    if (err) return failResult(op, input.part, err.code, err.message, err.hint);
    materialObj = D.materials.get(input.material);
    if (materialObj === null || materialObj === undefined) {
      return failResult(op, input.part, "MATERIAL_NOT_FOUND", "material '" + input.material + "' does not exist", "Pass an existing material datablock name or omit material to keep target slots", { material: input.material });
    }
  }
  const targetRes = resolvePart(scene, input.part, "part", { types: ["MESH"] });
  if (targetRes.error) return failResult(op, input.part, targetRes.error.code, targetRes.error.message, targetRes.error.hint, targetRes.error.details);
  const target = targetRes.ob;
  const targetSrc = readMeshSource(target);
  const targetUnsupported = meshUnsupportedData(target, targetSrc);
  if (targetUnsupported) return failResult(op, input.part, targetUnsupported.code, targetUnsupported.message, targetUnsupported.hint, targetUnsupported.details);

  let sourceOb = null;
  let sourceSrc = null;
  if (hasWith) {
    if (sourceId === idValue(target["bk_id"])) {
      return failResult(op, input.part, "INVALID_OPTION", "replace with must name a different part than the target", "Choose another MESH bk_id or use a library component");
    }
    const res = resolvePart(scene, sourceId, "with", { types: ["MESH"] });
    if (res.error) return failResult(op, input.part, res.error.code, res.error.message, res.error.hint, res.error.details);
    sourceOb = res.ob;
    sourceSrc = readMeshSource(sourceOb);
    const unsupported = meshUnsupportedData(sourceOb, sourceSrc);
    if (unsupported) return failResult(op, input.part, unsupported.code, "source part '" + sourceId + "': " + unsupported.message, unsupported.hint, unsupported.details);
    const loose = looseGeometryError(sourceOb, sourceSrc);
    if (loose) return failResult(op, input.part, loose.code, loose.message, loose.hint, loose.details);
    if (sourceSrc.nf === 0) {
      return failResult(op, input.part, "SPLIT_NOT_APPLICABLE", "source part '" + sourceId + "' has no faces", "Replace from a MESH part with geometry");
    }
  }

  const slots = targetSrc.materials.slice();
  const targetMatNames = targetSrc.materialNames.slice();
  const slotNames = targetMatNames.slice();
  let vertices;
  let faces;
  let faceMaterial;
  let faceSmooth;
  let uvLayers;
  let expectedVertices;
  let expectedFaces;
  let sourceInfo = null;
  let materialOverridden = false;

  if (hasWith) {
    vertices = sourceSrc.vertices.map((v) => [v[0], v[1], v[2]]);
    faces = sourceSrc.faces.map((face) => face.slice());
    faceSmooth = sourceSrc.faceSmooth.slice();
    uvLayers = sourceSrc.uvLayers;
    const srcSlotMap = [];
    for (let j = 0; j < sourceSrc.materials.length; j++) {
      const mat = sourceSrc.materials[j];
      const slotName = mat ? mat.name : null;
      let idx = slotNames.indexOf(slotName);
      if (idx === -1) {
        idx = slots.length;
        slots.push(mat ? mat : null);
        slotNames.push(slotName);
      }
      srcSlotMap.push(idx);
    }
    faceMaterial = sourceSrc.faceMaterial.map((idx) => (idx >= 0 && idx < srcSlotMap.length ? srcSlotMap[idx] : 0));
    expectedVertices = sourceSrc.nv;
    expectedFaces = sourceSrc.nf;
    sourceInfo = { kind: "part", id: idValue(sourceOb["bk_id"]), name: sourceOb.name };
  } else {
    const factors = worldAxisFactors(target);
    for (let i = 0; i < 3; i++) {
      if (!Number.isFinite(factors[i]) || factors[i] < 1e-12) {
        return failResult(op, input.part, "INVALID_TRANSFORM", "target world matrix has a zero-length or non-finite local axis", "Fix target scale/rotation before replacing with a library component");
      }
    }
    vertices = componentBuilt.geo.vertices.map((v) => [v[0] / factors[0], v[1] / factors[1], v[2] / factors[2]]);
    faces = componentBuilt.geo.faces.map((face) => face.slice());
    faceSmooth = faces.map(() => false);
    uvLayers = [];
    let slotIdx = 0;
    if (materialObj !== null) {
      let idx = slotNames.indexOf(materialObj.name);
      if (idx === -1) {
        idx = slots.length;
        slots.push(materialObj);
        slotNames.push(materialObj.name);
      }
      slotIdx = idx;
      materialOverridden = true;
    } else if (slots.length === 0) {
      slotIdx = 0;
    }
    faceMaterial = faces.map(() => slotIdx);
    expectedVertices = vertices.length;
    expectedFaces = faces.length;
    sourceInfo = {
      kind: "component",
      component: componentKind,
      params: componentBuilt.params,
    };
  }
  if (materialObj !== null && !materialOverridden) {
    let idx = slotNames.indexOf(materialObj.name);
    if (idx === -1) {
      idx = slots.length;
      slots.push(materialObj);
      slotNames.push(materialObj.name);
    }
    faceMaterial = faces.map(() => idx);
    materialOverridden = true;
  }

  const used = {
    objects: new Set(keys.names.objects),
    meshes: new Set(keys.names.meshes),
    ids: new Set(keys.ids),
  };
  const oldMesh = target.data;
  const oldMeshName = oldMesh.name;
  const naming = planDetachedMeshIdentity(target, oldMesh, used, new Set([target.name]));
  const tempMeshName = uniqueName(oldMeshName + "__bk_replace", new Set(used.meshes));
  used.meshes.add(tempMeshName);
  const targetProps = copyMeshProps(oldMesh);
  applyTargetMeshIdentityOverrides(targetProps, naming);
  const targetWorld = flatMatrix(target);
  const targetInfoBefore = partInfo(target);
  const targetParentBefore = parentName(target);
  const targetPropKeysBefore = Object.keys(targetProps);

  const newMesh = createMeshFromSpec({
    name: tempMeshName,
    vertices: vertices,
    faces: faces,
    faceMaterial: faceMaterial,
    faceSmooth: faceSmooth,
    uvLayers: uvLayers,
    materials: slots,
    props: targetProps,
  });
  target.data = newMesh;
  removeMeshIfUnused(oldMesh);
  applyMeshIdentityChange(oldMesh, naming.oldIdentityChange);
  if (D.meshes.get(naming.finalName) === null) {
    newMesh.name = naming.finalName;
  } else if (newMesh.name !== naming.finalName) {
    newMesh.name = uniqueName(naming.finalName, collectNames(D.meshes));
  }
  C.view_layer.update();

  // Post-write verification.
  if (partInfo(target).id !== targetInfoBefore.id || target.name !== targetInfoBefore.name ||
      parentName(target) !== targetParentBefore) {
    throw new Error("parts: post-write replace changed target identity or hierarchy");
  }
  verifyTargetMeshIdentity(target.data, naming, "replace target mesh");
  verifyMeshIdentityChange(oldMesh, naming.oldIdentityChange, "replace old mesh");
  if (!matricesNear(flatMatrix(target), targetWorld)) {
    throw new Error("parts: post-write replace changed target world transform");
  }
  if (target.data.vertices.length !== expectedVertices || target.data.polygons.length !== expectedFaces) {
    throw new Error("parts: post-write replace geometry counts mismatch");
  }
  const afterMatNames = materialNames(target.data);
  if (afterMatNames.join("|") !== slotNames.join("|")) {
    throw new Error("parts: post-write replace material slots mismatch");
  }
  for (let i = 0; i < targetMatNames.length; i++) {
    if (afterMatNames[i] !== targetMatNames[i]) {
      throw new Error("parts: post-write replace changed preserved target material slot " + i);
    }
  }
  const afterProps = copyMeshProps(target.data);
  for (let i = 0; i < targetPropKeysBefore.length; i++) {
    const key = targetPropKeysBefore[i];
    if (!Object.prototype.hasOwnProperty.call(afterProps, key) || afterProps[key] !== targetProps[key]) {
      throw new Error("parts: post-write replace changed target mesh property '" + key + "'");
    }
  }

  return successResult(op, partInfo(target), {
    source: sourceInfo,
    material_override: materialObj !== null ? materialObj.name : null,
    material_slots: afterMatNames,
    target_material_slots_preserved: true,
    world_transform_preserved: true,
    hierarchy_preserved: true,
    materials_preserved: true,
    after: readObjectStats(target),
  });
}

function applyLibrary(op, input, scene, keys) {
  const kind = input.part;
  const built = buildComponentGeometry(kind, input.params);
  if (built.error) {
    return failResult(op, input.part, built.error.code, built.error.message, built.error.hint, built.error.details);
  }
  if (input.id !== undefined) {
    const err = requireString(input.id, "id", false);
    if (err) return failResult(op, input.part, err.code, err.message, err.hint);
  }
  if (input.name !== undefined) {
    const err = validateObjectName(input.name, "name");
    if (err) return failResult(op, input.part, err.code, err.message, err.hint);
  }
  if (input.label !== undefined) {
    const err = requireString(input.label, "label", false);
    if (err) return failResult(op, input.part, err.code, err.message, err.hint);
  }
  if (input.parent !== undefined) {
    const err = requireString(input.parent, "parent", false);
    if (err) return failResult(op, input.part, err.code, err.message, err.hint);
  }
  let locationM = [0, 0, 0];
  if (input.location !== undefined) {
    if (!isVec3(input.location)) {
      return failResult(op, input.part, "INVALID_OPTION", "location must be a finite [x,y,z] vector in metres", "Pass local offset in metres relative to parent");
    }
    locationM = copyVec3(input.location);
  }
  let rotationDeg = [0, 0, 0];
  if (input.rotation_deg !== undefined) {
    if (!isVec3(input.rotation_deg)) {
      return failResult(op, input.part, "INVALID_OPTION", "rotation_deg must be a finite [x,y,z] degree vector", "Pass local XYZ Euler degrees");
    }
    rotationDeg = copyVec3(input.rotation_deg);
  }
  let parentOb = null;
  if (input.parent !== undefined) {
    const res = resolvePart(scene, input.parent, "parent", { types: ["MESH", "EMPTY"] });
    if (res.error) return failResult(op, input.part, res.error.code, res.error.message, res.error.hint, res.error.details);
    parentOb = res.ob;
  }
  let materialObj = null;
  if (input.material !== undefined) {
    const err = requireString(input.material, "material", false);
    if (err) return failResult(op, input.part, err.code, err.message, err.hint);
    materialObj = D.materials.get(input.material);
    if (materialObj === null || materialObj === undefined) {
      return failResult(op, input.part, "MATERIAL_NOT_FOUND", "material '" + input.material + "' does not exist", "Pass an existing material datablock name or omit material to create a library material", { material: input.material });
    }
  }
  const used = {
    objects: new Set(keys.names.objects),
    meshes: new Set(keys.names.meshes),
    materials: new Set(keys.names.materials),
    ids: new Set(keys.ids),
  };
  if (input.id !== undefined && used.ids.has(input.id)) {
    return failResult(op, input.part, "ID_CONFLICT", "bk_id '" + input.id + "' already exists", "Choose an unused bk_id or omit id to derive a unique one", { id: input.id });
  }
  if (input.name !== undefined && used.objects.has(input.name)) {
    return failResult(op, input.part, "NAME_CONFLICT", "object name '" + input.name + "' already exists", "Choose an unused object name or omit name to derive one", { name: input.name });
  }
  let objectId;
  let meshId;
  if (input.id !== undefined) {
    objectId = input.id;
    used.ids.add(objectId);
    meshId = objectId + "/mesh";
    if (used.ids.has(meshId)) {
      return failResult(op, input.part, "ID_CONFLICT", "derived mesh bk_id '" + meshId + "' already exists", "Choose a different id", { id: meshId });
    }
    used.ids.add(meshId);
  } else {
    objectId = uniqueId(LIBRARY_SCHEMA + "/object/" + kind, used.ids);
    meshId = uniqueId(objectId + "/mesh", used.ids);
  }
  let objectName;
  if (input.name !== undefined) {
    objectName = input.name;
    used.objects.add(objectName);
  } else {
    objectName = uniqueName("BK_Library_" + COMPONENT_SPECS[kind].label, used.objects);
  }
  const meshName = uniqueName(objectName + "_Mesh", used.meshes);
  const label = input.label !== undefined ? input.label : COMPONENT_SPECS[kind].label;
  let materialName;
  let materialId = null;
  let createMaterial = false;
  if (materialObj !== null) {
    materialName = materialObj.name;
  } else {
    createMaterial = true;
    materialName = uniqueName("BK_Library_" + COMPONENT_SPECS[kind].label + "_Material", used.materials);
    materialId = uniqueId(LIBRARY_SCHEMA + "/material/" + kind, used.ids);
  }
  let parentFactors = [unitScale(), unitScale(), unitScale()];
  if (parentOb !== null) {
    parentFactors = worldAxisFactors(parentOb);
    for (let i = 0; i < 3; i++) {
      if (!Number.isFinite(parentFactors[i]) || parentFactors[i] < 1e-12) {
        return failResult(op, input.part, "INVALID_TRANSFORM", "parent world matrix has a zero-length or non-finite local axis", "Choose a parent with an invertible transform");
      }
    }
  }
  const objectScale = [1 / parentFactors[0], 1 / parentFactors[1], 1 / parentFactors[2]];
  const rawLocation = [
    locationM[0] * objectScale[0],
    locationM[1] * objectScale[1],
    locationM[2] * objectScale[2],
  ];
  const rotationRad = [
    rotationDeg[0] * Math.PI / 180,
    rotationDeg[1] * Math.PI / 180,
    rotationDeg[2] * Math.PI / 180,
  ];
  const normalizedParams = built.params;
  const componentParamsJson = JSON.stringify(normalizedParams);
  const meshProps = {
    bk_id: meshId,
    bk_label: label + " Mesh",
    bk_object_id: objectId,
    bk_role: "library.mesh." + kind,
    bk_kind: "library",
    bk_component: kind,
    bk_component_params: componentParamsJson,
    bk_library: LIBRARY_SCHEMA,
    bk_units: "meters",
  };
  const objectProps = {
    bk_id: objectId,
    bk_label: label,
    bk_role: "library." + kind,
    bk_kind: "library",
    bk_component: kind,
    bk_component_params: componentParamsJson,
    bk_library: LIBRARY_SCHEMA,
    bk_library_axes: COMPONENT_SPECS[kind].axes,
    bk_units: "meters",
  };
  const parentCollections = parentOb !== null ? collectionSnapshot(parentOb) : [];

  let mat = materialObj;
  if (createMaterial) mat = makeLibraryMaterial(kind, materialName, materialId);
  const mesh = createMeshFromSpec({
    name: meshName,
    vertices: built.geo.vertices,
    faces: built.geo.faces,
    faceMaterial: built.geo.faces.map(() => 0),
    faceSmooth: built.geo.faces.map(() => false),
    uvLayers: [],
    materials: [mat],
    props: meshProps,
  });
  const ob = D.objects.new(objectName, mesh);
  if (parentOb !== null) {
    ob.parent = parentOb;
    linkObjectLikeSource(ob, parentOb, parentCollections);
  } else {
    C.scene.collection.objects.link(ob);
  }
  ob.location = [rawLocation[0], rawLocation[1], rawLocation[2]];
  ob.rotation_mode = "XYZ";
  ob.rotation_euler = [rotationRad[0], rotationRad[1], rotationRad[2]];
  ob.scale = [objectScale[0], objectScale[1], objectScale[2]];
  const propKeys = Object.keys(objectProps);
  for (let i = 0; i < propKeys.length; i++) ob[propKeys[i]] = objectProps[propKeys[i]];
  C.view_layer.update();

  // Post-write verification.
  if (ob.name !== objectName || idValue(ob["bk_id"]) !== objectId || ob.type !== "MESH") {
    throw new Error("parts: post-write library object identity mismatch on " + objectName);
  }
  if (parentName(ob) !== (parentOb ? parentOb.name : null)) {
    throw new Error("parts: post-write library parent mismatch on " + objectName);
  }
  if (ob.data.name !== meshName || idValue(ob.data["bk_id"]) !== meshId) {
    throw new Error("parts: post-write library mesh naming mismatch on " + objectName);
  }
  if (ob.data.vertices.length !== built.geo.vertices.length || ob.data.polygons.length !== built.geo.faces.length) {
    throw new Error("parts: post-write library geometry counts mismatch on " + objectName);
  }
  if (materialNames(ob.data).join("|") !== materialName) {
    throw new Error("parts: post-write library material mismatch on " + objectName);
  }
  for (let i = 0; i < propKeys.length; i++) {
    const key = propKeys[i];
    if (ob[key] !== objectProps[key]) {
      throw new Error("parts: post-write library property mismatch '" + key + "' on " + objectName);
    }
  }
  const stats = readObjectStats(ob);
  return successResult(op, partInfo(ob), {
    component: kind,
    params: normalizedParams,
    mesh: {
      name: ob.data.name,
      id: idValue(ob.data["bk_id"]),
      vertices: ob.data.vertices.length,
      faces: ob.data.polygons.length,
      local_bounds_m: geometryBounds(built.geo.vertices),
    },
    material: {
      name: materialName,
      id: mat ? idValue(mat["bk_id"]) : null,
      created: createMaterial,
    },
    scale: [objectScale[0], objectScale[1], objectScale[2]],
    location_m: locationM,
    rotation_deg: rotationDeg,
    bounds: stats.bounds,
    after: stats,
  });
}

async function runParts() {
  const input = typeof params === "undefined" || params === null ? {} : params;
  if (!isObj(input)) {
    return failResult(null, null, "INVALID_PARAMS", "params must be a JSON object", "Pass {op, part, ...options} as script params");
  }
  const op = input.op;
  if (typeof op !== "string" || OPS.indexOf(op) === -1) {
    return failResult(
      typeof op === "string" ? op : null,
      typeof input.part === "string" ? input.part : null,
      "INVALID_OP",
      "unknown or missing op '" + String(op) + "'",
      "Use op: " + OPS.join(", ")
    );
  }
  const part = input.part;
  if (typeof part !== "string" || part.length === 0) {
    return failResult(op, null, "INVALID_PART", "part must be a nonempty string", "Pass part as a unique bk_id (or a library component kind for op library)");
  }
  const allowed = op === "library" && part === "list" ? ANY_KEYS : OP_KEYS[op];
  const unknown = checkKeys(input, allowed, "parts", "for op " + op);
  if (unknown) return failResult(op, part, unknown.code, unknown.message, unknown.hint);
  C.view_layer.update();
  if (op === "library" && part === "list") {
    return {
      ok: true,
      op: op,
      read_only: true,
      changed: false,
      part: null,
      result: {
        schema: LIBRARY_SCHEMA,
        components: libraryCatalog(),
      },
    };
  }
  const scene = sceneObjectsSorted();
  const keys = collectAllKeys();
  if (op === "duplicate" || op === "instance") return applyDuplicate(op, input, scene, keys);
  if (op === "split") return applySplit(op, input, scene, keys);
  if (op === "merge") return applyMerge(op, input, scene, keys);
  if (op === "replace") return applyReplace(op, input, scene, keys);
  if (op === "library") return applyLibrary(op, input, scene, keys);
  return failResult(op, part, "INVALID_OP", "unhandled op '" + op + "'", "Use op: " + OPS.join(", "));
}

return await runParts();
