// Baku Kit Phase 3 optimization sample for Baku 0.7.5 CPU
// (Psychoscript, no imports, no Node.js required).
//
// Contract: params.action is "derive" or "verify".
//
// derive
//   Run in a fresh isolated runtime on an opened disposable .blend copy that
//   was produced by importing the final GLB (scripts/glb.js import). The script
//   never saves or edits the source file. It decimates every eligible MESH part
//   with ba.mesh.decimate and leaves all EMPTY hierarchy, object names, bk_id,
//   bk_label, transforms, materials and UV layers intact. The caller exports the
//   mutated disposable copy to a new GLB path with scripts/glb.js export and
//   computes file digests (this script intentionally contains no SHA-256).
//
//   params:
//     action: "derive"
//     kind: "lod" | "collision"
//     ratio: finite number in (0, 1) - decimation fraction for eligible parts
//     level: positive integer for kind "lod" (LOD 1, 2, ...); omitted for collision
//     parent: { sha256: 64 lowercase hex, bytes?: positive int, path?: string }
//             caller/delivery supplied digest identity of the final GLB
//     min_part_triangles?: int >= 1, default 16. MESH parts with at most this
//             count, or whose rounded target would be below it, are preserved
//             unchanged and reported as preserved_minimal (never claimed reduced).
//     preserve_boundaries?: bool, default true
//     preserve_sharp?: bool, default true
//     preserve_uv_seams?: bool, default true
//     weld_duplicate_vertices?: bool, default true. Final GLB import commonly
//             splits vertices per face/normal/UV; exact duplicate positions are
//             welded on the disposable work mesh (copying materials, material
//             indices, polygon smooth flags and per-loop UV layers) before
//             ba.mesh.decimate. Triangle count is unchanged and the source mesh
//             stays untouched until commit.
//     max_bounds_error_ratio?: finite number in (0, 1], default 0.02
//             maximum world-bounds deviation, as a fraction of the source
//             bounding-box diagonal, for global and per-part bounds.
//     max_surface_error_ratio?: finite number in (0, 1], default 0.05
//             maximum source-vertex-to-artifact-surface distance, as a fraction
//             of the source bounding-box diagonal.
//
//   Result: schema "bk.optimize.derive/1" with parent digest/bytes, normalized
//   parameters, tool_versions, source and artifact scene measurements (parts,
//   triangle/vertex counts, bounds, dimensions, area, degenerate triangles,
//   materials, images, canonical geometry fingerprints), complete part_mapping,
//   bounds/surface errors and checks. Every failure before commit returns
//   {ok:false, changed:false, error:{code,message,hint,details?}} and leaves the
//   scene unchanged. Commit/post-check failures throw so script.run rolls back.
//   A scene with no reducible part returns NO_REDUCTION (minimal assets are
//   explicitly rejected, never reported as reduced).
//
// verify
//   Read-only check of a freshly imported artifact GLB in a fresh isolated
//   runtime. params:
//     action: "verify"
//     kind: "lod" | "collision"
//     expected: the derive result object (schema bk.optimize.derive/1)
//     artifact: { sha256: 64 lowercase hex, bytes?: positive int, path?: string }
//               caller/delivery supplied digest identity of the staged artifact
//     previous_triangles?: positive int for kind "lod" chain checks; actual
//               total triangles must be strictly below it.
//   It rejects unsupported content, empty/degenerate shells, missing or extra
//   parts, hierarchy/label/ID changes, material/image loss, unchanged or
//   increased triangle budgets, parent duplicates, bounds outside tolerance,
//   geometry that differs from the derived artifact (including an alien shape
//   with the same bounds and triangle count), and non-decreasing LOD chains.
//   Result: schema "bk.optimize.verify/1". Failures return the structured
//   failure envelope with details.failures.

const OPT_SCHEMA = "bk.optimize/1";
const DERIVE_SCHEMA = "bk.optimize.derive/1";
const VERIFY_SCHEMA = "bk.optimize.verify/1";
const OPT_SCRIPT = "baku-kit/optimize/1";

const DEFAULT_MIN_PART_TRIANGLES = 16;
const DEFAULT_BOUNDS_ERROR_RATIO = 0.02;
const DEFAULT_SURFACE_ERROR_RATIO = 0.05;
const DEFAULT_PRESERVE_BOUNDARIES = true;
const DEFAULT_PRESERVE_SHARP = true;
const DEFAULT_PRESERVE_UV_SEAMS = true;
const DEGENERATE_AREA_M2 = 1e-14;
const FINGERPRINT_QUANTUM_PER_M = 100000; // 10 micrometres in metres
const READBACK_BOUNDS_EPS_M = 1e-6;
const SHA256_PATTERN = /^[0-9a-f]{64}$/;

const clean = (value) => (value === 0 ? 0 : value);

function isObject(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function finiteNumber(value) {
  return typeof value === "number" && Number.isFinite(value);
}

function optError(code, message, hint, details) {
  const err = new Error("optimize: " + message);
  err.bkOptimize = true;
  err.bkCode = code;
  err.bkMessage = message;
  err.bkHint = hint || "Check docs/optimize.md for parameters and integration.";
  err.bkDetails = details;
  return err;
}

function failEnvelope(err) {
  const out = {
    ok: false,
    changed: false,
    error: {
      code: err.bkCode || "INTERNAL_ERROR",
      message: err.bkMessage || String(err.message || err),
      hint: err.bkHint || "Check docs/optimize.md for parameters and integration.",
    },
  };
  if (err.bkDetails !== undefined) out.error.details = err.bkDetails;
  return out;
}

function failure(code, message, hint, details) {
  return failEnvelope(optError(code, message, hint, details));
}

function assertObjectKeys(raw, allowed, where) {
  if (!isObject(raw)) {
    throw optError("INVALID_PARAMS", where + " must be a JSON object",
      "Pass a params object with action and its documented fields");
  }
  for (const key of Object.keys(raw)) {
    if (allowed.indexOf(key) < 0) {
      throw optError("INVALID_PARAMS",
        "unknown parameter '" + key + "' in " + where,
        "Accepted fields: " + allowed.join(", "),
        { key: key, accepted: allowed });
    }
  }
}

function boolOption(raw, key, fallback) {
  if (raw[key] === undefined || raw[key] === null) return fallback;
  if (typeof raw[key] !== "boolean") {
    throw optError("INVALID_OPTION", key + " must be a boolean",
      "Pass true or false for " + key, { option: key });
  }
  return raw[key];
}

function boundedRatioOption(raw, key, fallback, hint) {
  if (raw[key] === undefined || raw[key] === null) return fallback;
  const value = raw[key];
  if (!finiteNumber(value) || !(value > 0) || !(value <= 1)) {
    throw optError("INVALID_OPTION", key + " must be a finite number in (0, 1]",
      hint || ("Pass a fraction such as 0.5 for " + key),
      { option: key, value: typeof value === "number" ? clean(value) : String(value) });
  }
  return clean(value);
}

function parseDigestObject(raw, name) {
  if (!isObject(raw)) {
    throw optError("INVALID_OPTION", name + " must be an object with sha256",
      "Pass {" + '"sha256"' + ': "<64 lowercase hex>", bytes?, path?}');
  }
  const allowed = ["sha256", "bytes", "path"];
  for (const key of Object.keys(raw)) {
    if (allowed.indexOf(key) < 0) {
      throw optError("INVALID_OPTION", name + " has unknown field '" + key + "'",
        "Accepted fields: sha256, bytes, path", { field: key });
    }
  }
  if (typeof raw.sha256 !== "string" || !SHA256_PATTERN.test(raw.sha256)) {
    throw optError("INVALID_OPTION", name + ".sha256 must be 64 lowercase hex characters",
      "Compute the file digest in the delivery layer and pass it here",
      { field: name + ".sha256" });
  }
  const out = { sha256: raw.sha256, digest_source: "caller_supplied" };
  if (raw.bytes !== undefined && raw.bytes !== null) {
    if (!Number.isInteger(raw.bytes) || raw.bytes <= 0) {
      throw optError("INVALID_OPTION", name + ".bytes must be a positive integer",
        "Pass the exact file byte count from the delivery layer",
        { field: name + ".bytes" });
    }
    out.bytes = raw.bytes;
  }
  if (raw.path !== undefined && raw.path !== null) {
    if (typeof raw.path !== "string" || raw.path.length === 0) {
      throw optError("INVALID_OPTION", name + ".path must be a non-empty string",
        "Pass the staged artifact path or omit it", { field: name + ".path" });
    }
    out.path = raw.path;
  }
  return out;
}

function parseDeriveParams(raw) {
  const allowed = [
    "action", "kind", "ratio", "level", "parent", "min_part_triangles",
    "preserve_boundaries", "preserve_sharp", "preserve_uv_seams",
    "weld_duplicate_vertices", "max_bounds_error_ratio", "max_surface_error_ratio",
  ];
  assertObjectKeys(raw, allowed, "derive params");
  if (raw.kind !== "lod" && raw.kind !== "collision") {
    throw optError("INVALID_OPTION", "kind must be 'lod' or 'collision'",
      "Use kind:\"lod\" for a reduced LOD GLB or kind:\"collision\" for a collision proxy",
      { option: "kind" });
  }
  if (!finiteNumber(raw.ratio) || !(raw.ratio > 0) || !(raw.ratio < 1)) {
    throw optError("INVALID_OPTION", "ratio must be a finite number strictly between 0 and 1",
      "Pass ratio:0.5 for half the triangles or ratio:0.25 for a quarter",
      { option: "ratio" });
  }
  let level = null;
  if (raw.kind === "lod") {
    if (!Number.isInteger(raw.level) || raw.level < 1 || raw.level > 64) {
      throw optError("INVALID_OPTION", "level must be an integer from 1 through 64 for kind lod",
        "Pass level:1 for LOD1, level:2 for LOD2", { option: "level" });
    }
    level = raw.level;
  } else if (raw.level !== undefined && raw.level !== null) {
    throw optError("INVALID_OPTION", "level is only valid for kind lod",
      "Omit level for a collision proxy", { option: "level" });
  }
  if (!isObject(raw.parent)) {
    throw optError("INVALID_OPTION", "parent is required for derive",
      "Pass parent:{sha256, bytes?, path?} computed by the delivery layer");
  }
  const parent = parseDigestObject(raw.parent, "parent");
  let minPartTriangles = DEFAULT_MIN_PART_TRIANGLES;
  if (raw.min_part_triangles !== undefined && raw.min_part_triangles !== null) {
    if (!Number.isInteger(raw.min_part_triangles) || raw.min_part_triangles < 1 ||
        raw.min_part_triangles > 1000000) {
      throw optError("INVALID_OPTION",
        "min_part_triangles must be an integer from 1 through 1000000",
        "Keep small parts unchanged with a minimum triangle floor",
        { option: "min_part_triangles" });
    }
    minPartTriangles = raw.min_part_triangles;
  }
  const parameters = {
    action: "derive",
    kind: raw.kind,
    ratio: clean(raw.ratio),
    level: level,
    min_part_triangles: minPartTriangles,
    preserve_boundaries: boolOption(raw, "preserve_boundaries", DEFAULT_PRESERVE_BOUNDARIES),
    preserve_sharp: boolOption(raw, "preserve_sharp", DEFAULT_PRESERVE_SHARP),
    preserve_uv_seams: boolOption(raw, "preserve_uv_seams", DEFAULT_PRESERVE_UV_SEAMS),
    weld_duplicate_vertices: boolOption(raw, "weld_duplicate_vertices", true),
    max_bounds_error_ratio: boundedRatioOption(
      raw, "max_bounds_error_ratio", DEFAULT_BOUNDS_ERROR_RATIO,
      "Pass the maximum bounds deviation as a fraction of the source diagonal"),
    max_surface_error_ratio: boundedRatioOption(
      raw, "max_surface_error_ratio", DEFAULT_SURFACE_ERROR_RATIO,
      "Pass the maximum surface deviation as a fraction of the source diagonal"),
    units: "meters",
    axes: { up: "Z", width: "X", front: "-Y" },
    method: "ba.mesh.decimate",
    decimate_type: "COLLAPSE",
    device: "CPU",
  };
  return { kind: raw.kind, level: level, ratio: clean(raw.ratio), parent: parent, parameters: parameters };
}

function parseVerifyParams(raw) {
  const allowed = ["action", "kind", "expected", "artifact", "previous_triangles"];
  assertObjectKeys(raw, allowed, "verify params");
  if (raw.kind !== "lod" && raw.kind !== "collision") {
    throw optError("INVALID_OPTION", "kind must be 'lod' or 'collision'",
      "Use the kind that produced the expected derive result",
      { option: "kind" });
  }
  if (!isObject(raw.expected)) {
    throw optError("INVALID_OPTION", "expected is required and must be the derive result object",
      "Pass the exact derive result produced in the isolated copy",
      { option: "expected" });
  }
  if (!isObject(raw.artifact)) {
    throw optError("INVALID_OPTION", "artifact is required",
      "Pass artifact:{sha256, bytes?, path?} computed by the delivery layer");
  }
  const artifact = parseDigestObject(raw.artifact, "artifact");
  let previousTriangles = null;
  if (raw.previous_triangles !== undefined && raw.previous_triangles !== null) {
    if (raw.kind !== "lod") {
      throw optError("INVALID_OPTION", "previous_triangles is only valid for kind lod",
        "Omit previous_triangles for a collision proxy", { option: "previous_triangles" });
    }
    if (!Number.isInteger(raw.previous_triangles) || raw.previous_triangles <= 0) {
      throw optError("INVALID_OPTION", "previous_triangles must be a positive integer",
        "Pass the previous LOD's measured total triangle count",
        { option: "previous_triangles" });
    }
    previousTriangles = raw.previous_triangles;
  }
  return {
    kind: raw.kind,
    expected: raw.expected,
    artifact: artifact,
    previous_triangles: previousTriangles,
  };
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

function sceneWorldScale() {
  const settings = C.scene.unit_settings;
  if (
    settings !== null &&
    settings !== undefined &&
    settings.system === "METRIC" &&
    finiteNumber(settings.scale_length) &&
    settings.scale_length > 0
  ) {
    return settings.scale_length;
  }
  return 1;
}

function listCount(value) {
  if (!value) return 0;
  try {
    return Number(value.length) || 0;
  } catch (err) {
    return 0;
  }
}

function validateSupportedScene() {
  if (!C || !C.scene) {
    throw optError("UNSUPPORTED_CONTENT", "no active Blender scene",
      "Open the disposable copy in a fresh isolated session");
  }
  const scene = C.scene;
  const objects = Array.from(scene.objects);
  let meshCount = 0;
  for (let i = 0; i < objects.length; i++) {
    const ob = objects[i];
    const type = String(ob.type);
    if (type !== "MESH" && type !== "EMPTY") {
      throw optError("UNSUPPORTED_CONTENT",
        "unsupported active-scene object type " + type + " on " + JSON.stringify(ob.name),
        "Optimization supports only static MESH and EMPTY objects from the final GLB",
        { part: ob.name, type: type });
    }
    if (type === "EMPTY") {
      const instance = ob.instance_type === undefined || ob.instance_type === null
        ? null
        : String(ob.instance_type);
      if (instance && instance !== "NONE") {
        throw optError("UNSUPPORTED_CONTENT",
          "instanced EMPTY object " + JSON.stringify(ob.name) + " is unsupported",
          "Bake instances into static meshes before optimization",
          { part: ob.name, type: type, instance_type: instance });
      }
      continue;
    }
    meshCount++;
    if (!ob.data) {
      throw optError("UNSUPPORTED_CONTENT", "MESH part " + JSON.stringify(ob.name) + " has no mesh data",
        "Reimport the final GLB before optimizing", { part: ob.name });
    }
    let modifiers = 0;
    try {
      modifiers = listCount(ob.modifiers);
    } catch (err) {
      modifiers = 0;
    }
    if (modifiers > 0) {
      throw optError("UNSUPPORTED_CONTENT",
        "MESH part " + JSON.stringify(ob.name) + " still has modifiers",
        "Import the final static GLB instead of an un-applied source blend",
        { part: ob.name, modifiers: modifiers });
    }
    let constraints = 0;
    try {
      constraints = listCount(ob.constraints);
    } catch (err) {
      constraints = 0;
    }
    if (constraints > 0) {
      throw optError("UNSUPPORTED_CONTENT",
        "MESH part " + JSON.stringify(ob.name) + " has constraints",
        "Optimization supports static geometry only",
        { part: ob.name, constraints: constraints });
    }
    if (ob.data.shape_keys) {
      throw optError("UNSUPPORTED_CONTENT",
        "MESH part " + JSON.stringify(ob.name) + " has shape keys",
        "Bake shape keys into static geometry before optimization",
        { part: ob.name, shape_keys: true });
    }
    if (ob.vertex_groups && listCount(ob.vertex_groups) > 0) {
      throw optError("UNSUPPORTED_CONTENT",
        "MESH part " + JSON.stringify(ob.name) + " has vertex groups (rig/skin content)",
        "Optimization supports unrigged static GLB geometry only",
        { part: ob.name, vertex_groups: listCount(ob.vertex_groups) });
    }
    let library = null;
    try {
      library = ob.library && ob.library.name ? String(ob.library.name) : null;
    } catch (err) {
      library = null;
    }
    if (!library && ob.data) {
      try {
        library = ob.data.library && ob.data.library.name ? String(ob.data.library.name) : null;
      } catch (err) {
        library = null;
      }
    }
    if (library) {
      throw optError("UNSUPPORTED_CONTENT",
        "MESH part " + JSON.stringify(ob.name) + " comes from linked library " + JSON.stringify(library),
        "Make all geometry local before optimizing",
        { part: ob.name, library: library });
    }
  }
  if (meshCount === 0) {
    throw optError("EMPTY_SCENE", "active scene has no MESH geometry",
      "Import the final GLB into a fresh empty session before optimizing");
  }
  const actions = listCount(typeof D !== "undefined" ? D.actions : null);
  if (actions > 0) {
    throw optError("UNSUPPORTED_CONTENT", "scene contains " + actions + " action(s) (animation)",
      "Optimization supports static GLB geometry without animation",
      { actions: actions });
  }
  const armatures = listCount(typeof D !== "undefined" ? D.armatures : null);
  if (armatures > 0) {
    throw optError("UNSUPPORTED_CONTENT", "scene contains " + armatures + " armature(s)",
      "Optimization supports static unrigged GLB geometry only",
      { armatures: armatures });
  }
  let images = [];
  try {
    images = Array.from(D.images || []);
  } catch (err) {
    images = [];
  }
  for (let i = 0; i < images.length; i++) {
    const img = images[i];
    let missing = false;
    let hasData = true;
    let packed = false;
    try {
      missing = !!img.missing;
      packed = !!img.packed_file;
      hasData = img.has_data === undefined || img.has_data === null ? true : !!img.has_data;
    } catch (err) {
      missing = true;
    }
    if (missing || (!packed && !hasData)) {
      throw optError("UNSUPPORTED_CONTENT",
        "image " + JSON.stringify(img.name) + " is missing or has no pixel data",
        "Pack every texture into the final GLB before optimization",
        { image: String(img.name), packed: packed, has_data: hasData });
    }
  }
}

function collectParts() {
  const scene = C.scene;
  const seen = new Set();
  const objects = [];
  const add = (ob) => {
    if (ob === null || ob === undefined || seen.has(ob.name)) return;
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

function partIdentity(ob) {
  const parent = ob.parent;
  return {
    id: idValue(ob["bk_id"]),
    label: labelValue(ob, ob["bk_label"]),
    name: String(ob.name),
    parent: parent ? idValue(parent["bk_id"]) : null,
    type: String(ob.type),
  };
}

function partIdentities(parts) {
  const byName = new Map();
  for (const ob of parts) byName.set(ob.name, partIdentity(ob));
  const ids = new Set();
  const out = [];
  for (const ob of parts) {
    const info = partIdentity(ob);
    if (typeof info.id !== "string" || info.id.trim().length === 0) {
      throw optError("UNSUPPORTED_CONTENT",
        "part " + JSON.stringify(info.name) + " has no non-empty string bk_id",
        "Reimport the final GLB through scripts/glb.js so every part has a stable id",
        { part: info.name, type: info.type });
    }
    if (ids.has(info.id)) {
      throw optError("UNSUPPORTED_CONTENT",
        "duplicate part bk_id " + JSON.stringify(info.id),
        "Resolve duplicate ids in the final GLB before optimization",
        { id: info.id, part: info.name });
    }
    ids.add(info.id);
    if (info.parent !== null) {
      if (typeof info.parent !== "string" || info.parent.trim().length === 0) {
        throw optError("UNSUPPORTED_CONTENT",
          "part " + JSON.stringify(info.name) + " has an ancestor without a valid bk_id",
          "Reimport the final GLB through scripts/glb.js", { part: info.name });
      }
    }
    out.push(info);
  }
  return out;
}

function canonicalTriangleKey(world, triVerts, offset) {
  const p = [];
  for (let c = 0; c < 3; c++) {
    const vi = triVerts[offset + c];
    const x = Math.round(world[3 * vi] * FINGERPRINT_QUANTUM_PER_M);
    const y = Math.round(world[3 * vi + 1] * FINGERPRINT_QUANTUM_PER_M);
    const z = Math.round(world[3 * vi + 2] * FINGERPRINT_QUANTUM_PER_M);
    p.push([x === 0 ? 0 : x, y === 0 ? 0 : y, z === 0 ? 0 : z]);
  }
  const cmp = (a, b) => {
    if (a[0] !== b[0]) return a[0] < b[0] ? -1 : 1;
    if (a[1] !== b[1]) return a[1] < b[1] ? -1 : 1;
    if (a[2] !== b[2]) return a[2] < b[2] ? -1 : 1;
    return 0;
  };
  let start = 0;
  for (let i = 1; i < 3; i++) if (cmp(p[i], p[start]) < 0) start = i;
  const ordered = [p[start], p[(start + 1) % 3], p[(start + 2) % 3]];
  return ordered[0].join(",") + "|" + ordered[1].join(",") + "|" + ordered[2].join(",");
}

function hashStrings(strings) {
  let h1 = 0x9e3779b9 >>> 0;
  let h2 = 0x85ebca6b >>> 0;
  const mix = (x) => {
    const v = x >>> 0;
    h1 = Math.imul(h1 ^ v, 0x01000193) >>> 0;
    let k = Math.imul(v ^ (v >>> 16), 0x85ebca6b) >>> 0;
    k = Math.imul(k ^ (k >>> 13), 0xc2b2ae35) >>> 0;
    h2 = Math.imul(h2 ^ k, 0x27d4eb2d) >>> 0;
    h2 = ((h2 << 15) | (h2 >>> 17)) >>> 0;
  };
  mix(strings.length);
  for (let i = 0; i < strings.length; i++) {
    const text = strings[i];
    mix(text.length);
    for (let j = 0; j < text.length; j++) mix(text.charCodeAt(j));
  }
  const hex = (value) => ("00000000" + (value >>> 0).toString(16)).slice(-8);
  return hex(h1) + hex(h2);
}

function meshGeometryFingerprint(world, triVerts, triCount) {
  const keys = new Array(triCount);
  for (let t = 0; t < triCount; t++) {
    keys[t] = canonicalTriangleKey(world, triVerts, 3 * t);
  }
  keys.sort();
  return hashStrings(keys);
}

function readMeshGeometry(mesh) {
  const vertexCount = mesh.vertices.length;
  const coords = new Float32Array(vertexCount * 3);
  if (vertexCount > 0) mesh.vertices.foreach_get("co", coords);
  mesh.calc_loop_triangles();
  const triCount = mesh.loop_triangles.length;
  const triVerts = new Int32Array(triCount * 3);
  if (triCount > 0) mesh.loop_triangles.foreach_get("vertices", triVerts);
  return { coords: coords, vertexCount: vertexCount, triVerts: triVerts, triCount: triCount };
}

function matrixWorldArray(ob) {
  const mw = ob.matrix_world;
  const out = [];
  for (let r = 0; r < 4; r++) {
    for (let c = 0; c < 4; c++) {
      const value = mw[r][c];
      if (!finiteNumber(value)) return null;
      out.push(value);
    }
  }
  return out;
}

function materialNames(ob, meshOverride) {
  const names = new Set();
  const mesh = meshOverride || (ob ? ob.data : null);
  if (mesh && mesh.materials) {
    for (const mat of mesh.materials) if (mat && typeof mat.name === "string") names.add(mat.name);
  }
  let slots = [];
  try {
    slots = Array.from((ob && ob.material_slots) || []);
  } catch (err) {
    slots = [];
  }
  for (const slot of slots) {
    if (slot && slot.material && typeof slot.material.name === "string") names.add(slot.material.name);
  }
  return Array.from(names).sort();
}

function uvLayerNames(mesh) {
  const names = [];
  try {
    for (const layer of mesh.uv_layers) names.push(String(layer.name));
  } catch (err) {
    // No UV layers.
  }
  return names;
}

function measureMeshGeometry(ob, worldScale, meshOverride) {
  const mesh = meshOverride || ob.data;
  const mw = matrixWorldArray(ob);
  if (mw === null) {
    throw optError("INVALID_GEOMETRY",
      "part " + JSON.stringify(ob.name) + " has a non-finite world matrix",
      "Fix invalid transforms before optimizing", { part: ob.name });
  }
  const geo = readMeshGeometry(mesh);
  const world = new Float64Array(geo.vertexCount * 3);
  const rawWorld = new Float32Array(geo.vertexCount * 3);
  let minX = Infinity, minY = Infinity, minZ = Infinity;
  let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
  for (let i = 0; i < geo.vertexCount; i++) {
    const x = geo.coords[3 * i];
    const y = geo.coords[3 * i + 1];
    const z = geo.coords[3 * i + 2];
    const rx = mw[0] * x + mw[1] * y + mw[2] * z + mw[3];
    const ry = mw[4] * x + mw[5] * y + mw[6] * z + mw[7];
    const rz = mw[8] * x + mw[9] * y + mw[10] * z + mw[11];
    if (!Number.isFinite(rx) || !Number.isFinite(ry) || !Number.isFinite(rz)) {
      throw optError("INVALID_GEOMETRY",
        "part " + JSON.stringify(ob.name) + " has non-finite world coordinates",
        "Repair the final GLB geometry before optimizing", { part: ob.name, vertex: i });
    }
    rawWorld[3 * i] = rx;
    rawWorld[3 * i + 1] = ry;
    rawWorld[3 * i + 2] = rz;
    const wx = rx * worldScale;
    const wy = ry * worldScale;
    const wz = rz * worldScale;
    world[3 * i] = wx;
    world[3 * i + 1] = wy;
    world[3 * i + 2] = wz;
    if (wx < minX) minX = wx;
    if (wy < minY) minY = wy;
    if (wz < minZ) minZ = wz;
    if (wx > maxX) maxX = wx;
    if (wy > maxY) maxY = wy;
    if (wz > maxZ) maxZ = wz;
  }
  let area = 0;
  let degenerate = 0;
  for (let t = 0; t < geo.triCount; t++) {
    const ia = geo.triVerts[3 * t];
    const ib = geo.triVerts[3 * t + 1];
    const ic = geo.triVerts[3 * t + 2];
    const ax = world[3 * ia], ay = world[3 * ia + 1], az = world[3 * ia + 2];
    const bx = world[3 * ib], by = world[3 * ib + 1], bz = world[3 * ib + 2];
    const cx = world[3 * ic], cy = world[3 * ic + 1], cz = world[3 * ic + 2];
    const ux = bx - ax, uy = by - ay, uz = bz - az;
    const vx = cx - ax, vy = cy - ay, vz = cz - az;
    const nx = uy * vz - uz * vy;
    const ny = uz * vx - ux * vz;
    const nz = ux * vy - uy * vx;
    const triArea = 0.5 * Math.sqrt(nx * nx + ny * ny + nz * nz);
    if (triArea <= DEGENERATE_AREA_M2) degenerate++;
    area += triArea;
  }
  const bounds = geo.vertexCount > 0
    ? { min: [clean(minX), clean(minY), clean(minZ)], max: [clean(maxX), clean(maxY), clean(maxZ)] }
    : null;
  const dimensions = bounds
    ? [clean(maxX - minX), clean(maxY - minY), clean(maxZ - minZ)]
    : null;
  const fingerprint = geo.triCount > 0 ? meshGeometryFingerprint(world, geo.triVerts, geo.triCount) : null;
  return {
    stats: {
      triangles: geo.triCount,
      vertices: geo.vertexCount,
      bounds: bounds,
      dimensions: dimensions,
      surface_area_m2: clean(area),
      degenerate_triangles: degenerate,
      materials: materialNames(ob, mesh),
      uv_layers: uvLayerNames(mesh),
      fingerprint: fingerprint,
    },
    rawWorld: rawWorld,
    geo: geo,
    mw: mw,
    world: world,
  };
}

function emptyPartStats(ob) {
  const identity = partIdentity(ob);
  return {
    id: identity.id,
    label: identity.label,
    name: identity.name,
    parent: identity.parent,
    type: identity.type,
    triangles: 0,
    vertices: 0,
    bounds: null,
    dimensions: null,
    surface_area_m2: 0,
    degenerate_triangles: 0,
    materials: [],
    uv_layers: [],
    fingerprint: null,
  };
}

function meshPartStats(ob, measured) {
  const identity = partIdentity(ob);
  return {
    id: identity.id,
    label: identity.label,
    name: identity.name,
    parent: identity.parent,
    type: identity.type,
    triangles: measured.stats.triangles,
    vertices: measured.stats.vertices,
    bounds: measured.stats.bounds,
    dimensions: measured.stats.dimensions,
    surface_area_m2: measured.stats.surface_area_m2,
    degenerate_triangles: measured.stats.degenerate_triangles,
    materials: measured.stats.materials,
    uv_layers: measured.stats.uv_layers,
    fingerprint: measured.stats.fingerprint,
  };
}

function unionBounds(parts) {
  let minX = Infinity, minY = Infinity, minZ = Infinity;
  let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
  let any = false;
  for (const part of parts) {
    if (part.type !== "MESH" || !part.bounds) continue;
    any = true;
    for (let i = 0; i < 3; i++) {
      if (part.bounds.min[i] < (i === 0 ? minX : i === 1 ? minY : minZ)) {
        if (i === 0) minX = part.bounds.min[i];
        else if (i === 1) minY = part.bounds.min[i];
        else minZ = part.bounds.min[i];
      }
      if (part.bounds.max[i] > (i === 0 ? maxX : i === 1 ? maxY : maxZ)) {
        if (i === 0) maxX = part.bounds.max[i];
        else if (i === 1) maxY = part.bounds.max[i];
        else maxZ = part.bounds.max[i];
      }
    }
  }
  if (!any) return null;
  return {
    min: [clean(minX), clean(minY), clean(minZ)],
    max: [clean(maxX), clean(maxY), clean(maxZ)],
  };
}

function boundsDelta(a, b) {
  if (!a || !b) return 0;
  let delta = 0;
  for (let i = 0; i < 3; i++) {
    delta = Math.max(delta, Math.abs(a.min[i] - b.min[i]));
    delta = Math.max(delta, Math.abs(a.max[i] - b.max[i]));
  }
  return clean(delta);
}

function sceneImages() {
  const out = [];
  let images = [];
  try {
    images = Array.from(D.images || []);
  } catch (err) {
    images = [];
  }
  for (const img of images) {
    let size = [0, 0];
    try {
      if (img.size) size = [Number(img.size[0]) || 0, Number(img.size[1]) || 0];
    } catch (err) {
      size = [0, 0];
    }
    let packed = false;
    try {
      packed = !!img.packed_file;
    } catch (err) {
      packed = false;
    }
    out.push({ name: String(img.name), size: [size[0], size[1]], packed: packed });
  }
  out.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  return out;
}

function globalFingerprint(parts) {
  const keys = [];
  for (const part of parts) {
    if (part.type !== "MESH") {
      keys.push(part.type + ":" + part.id + ":empty");
    } else {
      keys.push("MESH:" + part.id + ":" + part.fingerprint);
    }
  }
  keys.sort();
  return hashStrings(keys);
}

function sceneSummary(parts, images) {
  const meshParts = parts.filter((part) => part.type === "MESH");
  let triangles = 0;
  let vertices = 0;
  let area = 0;
  let degenerate = 0;
  const materials = new Set();
  for (const part of meshParts) {
    triangles += part.triangles;
    vertices += part.vertices;
    area += part.surface_area_m2;
    degenerate += part.degenerate_triangles;
    for (const name of part.materials) materials.add(name);
  }
  const bounds = unionBounds(parts);
  const dimensions = bounds
    ? [clean(bounds.max[0] - bounds.min[0]), clean(bounds.max[1] - bounds.min[1]), clean(bounds.max[2] - bounds.min[2])]
    : null;
  const diagonal = dimensions
    ? Math.sqrt(dimensions[0] * dimensions[0] + dimensions[1] * dimensions[1] + dimensions[2] * dimensions[2])
    : 0;
  return {
    parts: parts,
    mesh_count: meshParts.length,
    empty_count: parts.length - meshParts.length,
    triangles: triangles,
    vertices: vertices,
    bounds: bounds,
    dimensions: dimensions,
    diagonal_m: clean(diagonal),
    surface_area_m2: clean(area),
    degenerate_triangles: degenerate,
    materials: Array.from(materials).sort(),
    images: images,
    fingerprint: globalFingerprint(parts),
  };
}

function meshSnapshotForScene() {
  const objects = collectParts();
  const identities = partIdentities(objects);
  const worldScale = sceneWorldScale();
  const parts = [];
  const meshData = new Map();
  for (let i = 0; i < objects.length; i++) {
    const ob = objects[i];
    const identity = identities[i];
    if (identity.type === "EMPTY") {
      parts.push(emptyPartStats(ob));
      continue;
    }
    const measured = measureMeshGeometry(ob, worldScale, null);
    if (measured.stats.triangles === 0 || measured.stats.vertices === 0) {
      throw optError("EMPTY_MESH",
        "part " + JSON.stringify(identity.name) + " has no triangles",
        "Remove empty parts or reimport the final GLB before optimizing",
        { part: identity.name, id: identity.id });
    }
    if (measured.stats.surface_area_m2 <= 0 ||
        measured.stats.degenerate_triangles === measured.stats.triangles) {
      throw optError("EMPTY_MESH",
        "part " + JSON.stringify(identity.name) + " has no surface area",
        "Repair degenerate/zero-area geometry before optimizing",
        { part: identity.name, id: identity.id, degenerate_triangles: measured.stats.degenerate_triangles });
    }
    const stats = meshPartStats(ob, measured);
    parts.push(stats);
    meshData.set(identity.id, { ob: ob, identity: identity, measured: measured, stats: stats });
  }
  const summary = sceneSummary(parts, sceneImages());
  if (!(summary.diagonal_m > 0)) {
    throw optError("INVALID_GEOMETRY", "scene bounds have zero diagonal",
      "The asset must have non-zero extent in metres");
  }
  return { objects: objects, identities: identities, parts: parts, summary: summary, meshData: meshData, worldScale: worldScale };
}

function toolVersions(info) {
  const build = info && isObject(info.build) ? info.build : {};
  let blender = null;
  try {
    blender = bpy.app && bpy.app.version_string ? String(bpy.app.version_string) : null;
  } catch (err) {
    blender = null;
  }
  let gpu = null;
  if (info && isObject(info.gpu)) {
    gpu = {
      enabled: !!info.gpu.enabled,
      backend: info.gpu.backend === undefined || info.gpu.backend === null ? null : String(info.gpu.backend),
      cycles_device: info.gpu.cycles_device === undefined || info.gpu.cycles_device === null
        ? null
        : String(info.gpu.cycles_device),
    };
  }
  return {
    script: OPT_SCRIPT,
    schema: OPT_SCHEMA,
    baku: {
      version: build.version === undefined || build.version === null ? null : String(build.version),
      commit: build.commit === undefined || build.commit === null ? null : String(build.commit),
      date: build.date === undefined || build.date === null ? null : String(build.date),
    },
    blender: blender,
    device: "CPU",
    gpu: gpu,
  };
}

function duplicateVertexScan(mesh) {
  const vertexCount = mesh.vertices.length;
  const coords = new Float32Array(vertexCount * 3);
  if (vertexCount > 0) mesh.vertices.foreach_get("co", coords);
  const seen = new Map();
  let unique = 0;
  for (let i = 0; i < vertexCount; i++) {
    let x = coords[3 * i];
    let y = coords[3 * i + 1];
    let z = coords[3 * i + 2];
    if (x === 0) x = 0;
    if (y === 0) y = 0;
    if (z === 0) z = 0;
    const key = x + "," + y + "," + z;
    if (!seen.has(key)) {
      seen.set(key, unique);
      unique++;
    }
  }
  return { unique: unique, duplicates: vertexCount - unique };
}

function weldDuplicateVertices(oldMesh, suffix) {
  const vertexCount = oldMesh.vertices.length;
  const coords = new Float32Array(vertexCount * 3);
  if (vertexCount > 0) oldMesh.vertices.foreach_get("co", coords);
  const polyCount = oldMesh.polygons.length;
  const polyStart = new Int32Array(polyCount);
  const polyTotal = new Int32Array(polyCount);
  const materialIndex = new Int32Array(polyCount);
  if (polyCount > 0) {
    oldMesh.polygons.foreach_get("loop_start", polyStart);
    oldMesh.polygons.foreach_get("loop_total", polyTotal);
    oldMesh.polygons.foreach_get("material_index", materialIndex);
  }
  const loopCount = oldMesh.loops.length;
  const loopVert = new Int32Array(loopCount);
  if (loopCount > 0) oldMesh.loops.foreach_get("vertex_index", loopVert);

  const mapOldToNew = new Int32Array(vertexCount);
  mapOldToNew.fill(-1);
  const seen = new Map();
  const verts = [];
  for (let i = 0; i < vertexCount; i++) {
    let x = coords[3 * i];
    let y = coords[3 * i + 1];
    let z = coords[3 * i + 2];
    if (x === 0) x = 0;
    if (y === 0) y = 0;
    if (z === 0) z = 0;
    const key = x + "," + y + "," + z;
    let index = seen.get(key);
    if (index === undefined) {
      index = verts.length;
      seen.set(key, index);
      verts.push([x, y, z]);
    }
    mapOldToNew[i] = index;
  }
  const faces = [];
  const faceMat = [];
  const faceSmooth = [];
  for (let fi = 0; fi < polyCount; fi++) {
    const start = polyStart[fi];
    const total = polyTotal[fi];
    const face = [];
    for (let k = 0; k < total; k++) face.push(mapOldToNew[loopVert[start + k]]);
    const distinct = new Set(face);
    if (distinct.size !== face.length) {
      throw optError("WELD_FAILED",
        "welding duplicate vertices collapsed a face in " + JSON.stringify(oldMesh.name),
        "Repair degenerate faces before optimization",
        { mesh: String(oldMesh.name), face: fi });
    }
    faces.push(face);
    faceMat.push(materialIndex[fi]);
    faceSmooth.push(!!oldMesh.polygons[fi].use_smooth);
  }
  const uvLayers = [];
  for (let li = 0; li < oldMesh.uv_layers.length; li++) {
    const layer = oldMesh.uv_layers[li];
    const data = new Float32Array(loopCount * 2);
    if (loopCount > 0) layer.data.foreach_get("uv", data);
    uvLayers.push({ name: String(layer.name), data: data });
  }
  const newMesh = D.meshes.new(String(oldMesh.name) + suffix);
  newMesh.from_pydata(verts, [], faces);
  newMesh.update();
  for (const mat of oldMesh.materials) newMesh.materials.append(mat);
  if (polyCount > 0) newMesh.polygons.foreach_set("material_index", new Int32Array(faceMat));
  for (let fi = 0; fi < newMesh.polygons.length && fi < faceSmooth.length; fi++) {
    newMesh.polygons[fi].use_smooth = faceSmooth[fi];
  }
  for (let li = 0; li < uvLayers.length; li++) {
    const layer = uvLayers[li];
    const target = newMesh.uv_layers.new({ name: layer.name });
    for (let fi = 0; fi < newMesh.polygons.length; fi++) {
      const srcStart = polyStart[fi];
      const dstStart = newMesh.polygons[fi].loop_start;
      const total = newMesh.polygons[fi].loop_total;
      for (let k = 0; k < total; k++) {
        const srcLoop = srcStart + k;
        const dstLoop = dstStart + k;
        target.data[dstLoop].uv.x = layer.data[2 * srcLoop];
        target.data[dstLoop].uv.y = layer.data[2 * srcLoop + 1];
      }
    }
  }
  newMesh.update();
  newMesh.calc_loop_triangles();
  oldMesh.calc_loop_triangles();
  if (newMesh.loop_triangles.length !== oldMesh.loop_triangles.length) {
    D.meshes.remove(newMesh);
    throw optError("WELD_FAILED",
      "welding duplicate vertices changed the triangle count of " + JSON.stringify(oldMesh.name),
      "Repair non-manifold/degenerate faces before optimization",
      { mesh: String(oldMesh.name), before: oldMesh.loop_triangles.length, after: newMesh.loop_triangles.length });
  }
  return {
    mesh: newMesh,
    before: vertexCount,
    after: newMesh.vertices.length,
    welded: vertexCount - newMesh.vertices.length,
  };
}

function prepareWorkMesh(oldMesh, suffix, weldDuplicates) {
  if (!weldDuplicates) {
    return { mesh: oldMesh.copy(), before: oldMesh.vertices.length, after: oldMesh.vertices.length, welded: 0 };
  }
  const scan = duplicateVertexScan(oldMesh);
  if (scan.duplicates === 0) {
    return { mesh: oldMesh.copy(), before: oldMesh.vertices.length, after: oldMesh.vertices.length, welded: 0 };
  }
  return weldDuplicateVertices(oldMesh, suffix);
}

function uniqueTempName(base) {
  let name = base;
  let n = 2;
  while (typeof D !== "undefined" && D.objects && D.objects.get && D.objects.get(name)) {
    name = base + "_" + n;
    n++;
  }
  return name;
}

function removeObjectAndOwnedMesh(ob, mesh, keepMesh) {
  if (!ob) return;
  try {
    D.objects.remove(ob, { do_unlink: true });
  } catch (err) {
    // Already removed.
  }
  if (!keepMesh && mesh) {
    let used = false;
    try {
      for (const other of D.objects) {
        if (other && other.data === mesh) {
          used = true;
          break;
        }
      }
    } catch (err) {
      used = true;
    }
    if (!used) {
      try {
        D.meshes.remove(mesh);
      } catch (err) {
        // Already removed.
      }
    }
  }
}

function removeUnusedOldMesh(mesh) {
  if (!mesh) return;
  let used = false;
  try {
    for (const other of D.objects) {
      if (other && other.data === mesh) {
        used = true;
        break;
      }
    }
  } catch (err) {
    used = true;
  }
  if (!used) {
    try {
      D.meshes.remove(mesh);
    } catch (err) {
      // Already removed.
    }
  }
}

function sameList(a, b) {
  if (!Array.isArray(a) || !Array.isArray(b)) return false;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

function sameImageInventory(a, b) {
  if (!Array.isArray(a) || !Array.isArray(b)) return false;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i].name !== b[i].name) return false;
    if (a[i].size[0] !== b[i].size[0] || a[i].size[1] !== b[i].size[1]) return false;
    if (a[i].packed !== b[i].packed) return false;
  }
  return true;
}

async function runDerive(raw) {
  let params;
  try {
    if (!C || !C.scene) {
      throw optError("UNSUPPORTED_CONTENT", "no active Blender scene",
        "Open the disposable copy in a fresh isolated session");
    }
    if (!D.filepath) {
      throw optError("NOT_DISPOSABLE_COPY",
        "derive requires an open disposable .blend copy (D.filepath is empty)",
        "Import the final GLB in a fresh isolated runtime, save a work copy and session.open it");
    }
    params = parseDeriveParams(raw);
    validateSupportedScene();
  } catch (err) {
    if (err && err.bkOptimize) return failEnvelope(err);
    throw err;
  }

  const info = await ba.session.info();
  const tool = toolVersions(info);
  let snapshot;
  try {
    snapshot = meshSnapshotForScene();
  } catch (err) {
    if (err && err.bkOptimize) return failEnvelope(err);
    throw err;
  }
  const source = snapshot.summary;
  const parameterValues = params.parameters;
  const diagonal = source.diagonal_m;

  const eligible = [];
  const preservedPolicies = new Map();
  for (const part of source.parts) {
    if (part.type !== "MESH") {
      preservedPolicies.set(part.id, "preserved_empty");
      continue;
    }
    const target = Math.round(part.triangles * params.ratio);
    if (part.triangles <= parameterValues.min_part_triangles) {
      preservedPolicies.set(part.id, "preserved_minimal");
      continue;
    }
    if (target < parameterValues.min_part_triangles) {
      preservedPolicies.set(part.id, "preserved_minimal");
      continue;
    }
    if (target >= part.triangles) {
      preservedPolicies.set(part.id, "preserved_minimal");
      continue;
    }
    eligible.push({ part: part, target: target });
  }
  if (eligible.length === 0) {
    const detail = {
      kind: params.kind,
      ratio: params.ratio,
      min_part_triangles: parameterValues.min_part_triangles,
      source_triangles: source.triangles,
      eligible_parts: 0,
      policies: Array.from(preservedPolicies.entries()).map((entry) => ({
        source_id: entry[0],
        policy: entry[1],
      })),
    };
    return failure("NO_REDUCTION",
      "no source part can be reduced under the requested ratio/minimum floor",
      "A minimal asset cannot produce a reduced LOD or collision proxy; use a higher-resolution source, lower min_part_triangles or lower ratio. Never report an unreduced copy as simplified.",
      detail);
  }

  const staged = [];
  let commitStarted = false;
  try {
    for (const item of eligible) {
      const meshData = snapshot.meshData.get(item.part.id);
      const ob = meshData.ob;
      let workMesh;
      let weldInfo;
      try {
        weldInfo = prepareWorkMesh(ob.data, "_bk_opt", parameterValues.weld_duplicate_vertices);
        workMesh = weldInfo.mesh;
      } catch (err) {
        if (err && err.bkOptimize) throw err;
        throw optError("WELD_FAILED",
          "could not prepare a weldable work mesh for " + JSON.stringify(ob.name) + ": " +
            String(err && err.message ? err.message : err),
          "Repair the source mesh before optimizing", { part: item.part.id, name: ob.name });
      }
      const tempName = uniqueTempName("BK_Optimize_Work_" + snapSafeName(ob.name));
      const workOb = D.objects.new(tempName, workMesh);
      C.scene.collection.objects.link(workOb);
      workOb.matrix_world = ob.matrix_world.copy();
      C.view_layer.update();
      let result;
      try {
        result = await ba.mesh.decimate({
          object: workOb.name,
          ratio: params.ratio,
          preserve_boundaries: parameterValues.preserve_boundaries,
          preserve_sharp: parameterValues.preserve_sharp,
          preserve_uv_seams: parameterValues.preserve_uv_seams,
        });
      } catch (err) {
        removeObjectAndOwnedMesh(workOb, workMesh, false);
        throw optError("DECIMATION_FAILED",
          "ba.mesh.decimate failed for part " + JSON.stringify(ob.name) + ": " + String(err && err.message ? err.message : err),
          "Check unsupported geometry or try different preserve flags/ratio",
          { part: item.part.id, name: ob.name, target_triangles: item.target });
      }
      const measured = measureMeshGeometry(ob, snapshot.worldScale, workMesh);
      if (measured.stats.triangles <= 0 ||
          measured.stats.degenerate_triangles === measured.stats.triangles ||
          measured.stats.surface_area_m2 <= 0) {
        removeObjectAndOwnedMesh(workOb, workMesh, false);
        throw optError("EMPTY_MESH",
          "decimation produced an empty or zero-area mesh for part " + JSON.stringify(ob.name),
          "Use a higher ratio or disable constraints that block collapse",
          { part: item.part.id, name: ob.name, result_triangles: measured.stats.triangles });
      }
      if (measured.stats.triangles >= item.part.triangles) {
        removeObjectAndOwnedMesh(workOb, workMesh, false);
        preservedPolicies.set(item.part.id, "preserved_constrained");
        continue;
      }
      let distances;
      try {
        const resultDistance = await ba.bulk.mesh_distance({
          object: workOb.name,
          positions: meshData.measured.rawWorld,
        });
        distances = resultDistance.distances;
      } catch (err) {
        removeObjectAndOwnedMesh(workOb, workMesh, false);
        throw optError("MEASUREMENT_FAILED",
          "could not measure surface error for part " + JSON.stringify(ob.name) + ": " +
            String(err && err.message ? err.message : err),
          "Verify the decimated mesh is a valid non-empty surface",
          { part: item.part.id, name: ob.name });
      }
      let maxError = 0;
      let sumSq = 0;
      const n = distances.length;
      for (let i = 0; i < n; i++) {
        const d = Math.abs(Number(distances[i]));
        if (!Number.isFinite(d)) {
          removeObjectAndOwnedMesh(workOb, workMesh, false);
          throw optError("MEASUREMENT_FAILED",
            "surface distance measurement returned a non-finite value for part " + JSON.stringify(ob.name),
            "Verify the decimated mesh has valid finite triangles",
            { part: item.part.id, name: ob.name, sample: i });
        }
        if (d > maxError) maxError = d;
        sumSq += d * d;
      }
      const rms = n > 0 ? Math.sqrt(sumSq / n) : 0;
      staged.push({
        item: item,
        meshData: meshData,
        ob: ob,
        workOb: workOb,
        workMesh: workMesh,
        measured: measured,
        weldBefore: weldInfo.before,
        weldAfter: weldInfo.after,
        weldedVertices: weldInfo.welded,
        resultTriangles: result && Number.isInteger(result.triangles) ? result.triangles : measured.stats.triangles,
        surfaceMaxM: clean(maxError),
        surfaceRmsM: clean(rms),
        surfaceSamples: n,
      });
      preservedPolicies.set(item.part.id, "decimated");
    }

    const reduced = staged.filter((entry) => preservedPolicies.get(entry.item.part.id) === "decimated");
    if (reduced.length === 0) {
      for (const entry of staged) removeObjectAndOwnedMesh(entry.workOb, entry.workMesh, false);
      throw optError("NO_REDUCTION",
        "decimation did not reduce any part under the active preservation constraints",
        "Disable preserve_sharp/preserve_uv_seams for collision proxies or raise the ratio; never report unchanged geometry as simplified",
        { kind: params.kind, ratio: params.ratio, source_triangles: source.triangles });
    }

    const stagedById = new Map();
    for (const entry of reduced) stagedById.set(entry.item.part.id, entry);

    const artifactParts = [];
    const artifactMeshData = new Map();
    const mapping = [];
    let reducedCount = 0;
    let maxPartBoundsDelta = 0;
    let maxPartSurfaceError = 0;
    let totalSurfaceSamples = 0;
    let totalSurfaceSq = 0;
    for (const sourcePart of source.parts) {
      if (sourcePart.type !== "MESH") {
        const ob = snapshot.objects.find((item) => idValue(item["bk_id"]) === sourcePart.id);
        const emptyStats = emptyPartStats(ob);
        artifactParts.push(emptyStats);
        mapping.push({
          source_id: sourcePart.id,
          output_id: emptyStats.id,
          source_name: sourcePart.name,
          output_name: emptyStats.name,
          source_label: sourcePart.label,
          output_label: emptyStats.label,
          source_parent: sourcePart.parent,
          output_parent: emptyStats.parent,
          source_type: sourcePart.type,
          output_type: emptyStats.type,
          source_triangles: 0,
          output_triangles: 0,
          policy: "preserved_empty",
          reduced: false,
          status: "preserved",
          bounds_before: null,
          bounds_after: null,
          bounds_delta_m: 0,
          bounds_error_ratio: 0,
          surface_error_m: 0,
          surface_rms_error_m: 0,
          materials_before: [],
          materials_after: [],
          fingerprint_before: null,
          fingerprint_after: null,
        });
        continue;
      }
      const entry = stagedById.get(sourcePart.id);
      const meshData = snapshot.meshData.get(sourcePart.id);
      let outputStats;
      let policy = preservedPolicies.get(sourcePart.id) || "preserved_minimal";
      let surfaceMax = 0;
      let surfaceRms = 0;
      let weldBefore = sourcePart.vertices;
      let weldAfter = sourcePart.vertices;
      let weldedVertices = 0;
      if (entry) {
        outputStats = meshPartStats(entry.ob, entry.measured);
        surfaceMax = entry.surfaceMaxM;
        surfaceRms = entry.surfaceRmsM;
        weldBefore = entry.weldBefore;
        weldAfter = entry.weldAfter;
        weldedVertices = entry.weldedVertices;
        totalSurfaceSamples += entry.surfaceSamples;
        totalSurfaceSq += entry.surfaceRmsM * entry.surfaceRmsM * entry.surfaceSamples;
        reducedCount++;
      } else {
        outputStats = Object.assign({}, sourcePart);
        if (policy !== "preserved_constrained" && policy !== "preserved_minimal") {
          policy = "preserved_minimal";
        }
        totalSurfaceSamples += sourcePart.vertices;
      }
      const partBoundsDelta = boundsDelta(sourcePart.bounds, outputStats.bounds);
      if (partBoundsDelta > maxPartBoundsDelta) maxPartBoundsDelta = partBoundsDelta;
      if (surfaceMax > maxPartSurfaceError) maxPartSurfaceError = surfaceMax;
      artifactParts.push(outputStats);
      artifactMeshData.set(sourcePart.id, {
        ob: meshData.ob,
        identity: meshData.identity,
        measured: entry ? entry.measured : meshData.measured,
      });
      mapping.push({
        source_id: sourcePart.id,
        output_id: outputStats.id,
        source_name: sourcePart.name,
        output_name: outputStats.name,
        source_label: sourcePart.label,
        output_label: outputStats.label,
        source_parent: sourcePart.parent,
        output_parent: outputStats.parent,
        source_type: sourcePart.type,
        output_type: outputStats.type,
        source_triangles: sourcePart.triangles,
        output_triangles: outputStats.triangles,
        policy: policy,
        reduced: policy === "decimated",
        status: "preserved",
        bounds_before: sourcePart.bounds,
        bounds_after: outputStats.bounds,
        bounds_delta_m: partBoundsDelta,
        bounds_error_ratio: clean(partBoundsDelta / diagonal),
        surface_error_m: clean(surfaceMax),
        surface_rms_error_m: clean(surfaceRms),
        weld_before_vertices: weldBefore,
        weld_after_vertices: weldAfter,
        welded_vertices: weldedVertices,
        materials_before: sourcePart.materials,
        materials_after: outputStats.materials,
        fingerprint_before: sourcePart.fingerprint,
        fingerprint_after: outputStats.fingerprint,
      });
    }
    const artifactBase = sceneSummary(artifactParts, source.images);
    const globalBoundsDelta = boundsDelta(source.bounds, artifactBase.bounds);
    const maxBoundsDelta = Math.max(globalBoundsDelta, maxPartBoundsDelta);
    const boundsToleranceM = parameterValues.max_bounds_error_ratio * diagonal;
    const boundsErrorRatio = clean(maxBoundsDelta / diagonal);
    const boundsOk = maxBoundsDelta <= boundsToleranceM;
    const surfaceMaxM = clean(maxPartSurfaceError);
    const surfaceRmsM = totalSurfaceSamples > 0 ? clean(Math.sqrt(totalSurfaceSq / totalSurfaceSamples)) : 0;
    const surfaceToleranceM = parameterValues.max_surface_error_ratio * diagonal;
    const surfaceErrorRatio = clean(surfaceMaxM / diagonal);
    const surfaceOk = surfaceMaxM <= surfaceToleranceM;
    const noPartIncrease = mapping.every((item) => item.output_triangles <= item.source_triangles);
    const triangleReduction = artifactBase.triangles < source.triangles && reducedCount > 0 && noPartIncrease;
    const geometryChanged = artifactBase.fingerprint !== source.fingerprint;
    const materialsPreserved = mapping.every((item) => sameList(item.materials_before, item.materials_after)) &&
      sameList(source.materials, artifactBase.materials);
    const imagesPreserved = sameImageInventory(source.images, artifactBase.images);
    const checks = {
      supported_content: true,
      non_empty: artifactBase.triangles > 0 && artifactBase.surface_area_m2 > 0 &&
        artifactBase.parts.filter((p) => p.type === "MESH").every((p) => p.triangles > 0),
      part_mapping_complete: mapping.length === source.parts.length &&
        mapping.every((item) => item.source_id === item.output_id),
      hierarchy_preserved: mapping.every((item) =>
        item.source_parent === item.output_parent && item.source_type === item.output_type &&
        item.source_name === item.output_name && item.source_label === item.output_label),
      materials_preserved: materialsPreserved,
      images_preserved: imagesPreserved,
      triangle_reduction: triangleReduction,
      no_part_increase: noPartIncrease,
      bounds_within_tolerance: boundsOk,
      surface_error_within_tolerance: surfaceOk,
      geometry_changed: geometryChanged,
      alignment: boundsOk,
      coverage: mapping.length === source.parts.length &&
        mapping.every((item) => item.source_id === item.output_id && item.source_type === item.output_type),
      complexity: triangleReduction,
      not_duplicate_of_base_glb: triangleReduction && geometryChanged,
    };
    checks.all_ok = Object.keys(checks).every((key) => checks[key] === true);

    if (!boundsOk) {
      for (const entry of reduced) removeObjectAndOwnedMesh(entry.workOb, entry.workMesh, false);
      return failure("BOUNDS_MISALIGNED",
        "derived geometry bounds exceed the configured tolerance",
        "Raise ratio, lower min_part_triangles constraints or raise max_bounds_error_ratio after reviewing the geometry",
        {
          kind: params.kind,
          max_bounds_delta_m: maxBoundsDelta,
          max_part_bounds_delta_m: maxPartBoundsDelta,
          tolerance_m: boundsToleranceM,
          tolerance_ratio: parameterValues.max_bounds_error_ratio,
          diagonal_m: diagonal,
        });
    }
    if (!surfaceOk) {
      for (const entry of reduced) removeObjectAndOwnedMesh(entry.workOb, entry.workMesh, false);
      return failure("SURFACE_ERROR_EXCEEDED",
        "derived geometry surface error exceeds the configured tolerance",
        "Use a higher ratio or disable preservation constraints that prevent collapse; review the measured error",
        {
          kind: params.kind,
          max_surface_error_m: surfaceMaxM,
          tolerance_m: surfaceToleranceM,
          tolerance_ratio: parameterValues.max_surface_error_ratio,
          diagonal_m: diagonal,
        });
    }
    if (!checks.all_ok) {
      for (const entry of reduced) removeObjectAndOwnedMesh(entry.workOb, entry.workMesh, false);
      return failure("INVALID_DERIVATION",
        "derived result failed an internal invariant",
        "Inspect checks for the failed condition",
        { checks: checks });
    }

    // Commit: replace only reduced part mesh data, then remove helper objects.
    commitStarted = true;
    const oldMeshes = [];
    for (const entry of reduced) {
      const oldMesh = entry.ob.data;
      entry.ob.data = entry.workMesh;
      oldMeshes.push(oldMesh);
      removeObjectAndOwnedMesh(entry.workOb, entry.workMesh, true);
    }
    for (const mesh of oldMeshes) removeUnusedOldMesh(mesh);
    C.view_layer.update();

    // Post-commit verification; throw so script.run rolls back on any mismatch.
    const actualObjects = collectParts();
    const actualIdentities = partIdentities(actualObjects);
    if (actualIdentities.length !== snapshot.identities.length) {
      throw optError("COMMIT_MISMATCH", "part count changed during optimization commit",
        "Report this as an optimizer defect");
    }
    for (let i = 0; i < actualIdentities.length; i++) {
      const expectedIdentity = snapshot.identities[i];
      const actualIdentity = actualIdentities[i];
      if (actualIdentity.id !== expectedIdentity.id ||
          actualIdentity.name !== expectedIdentity.name ||
          actualIdentity.label !== expectedIdentity.label ||
          actualIdentity.parent !== expectedIdentity.parent ||
          actualIdentity.type !== expectedIdentity.type) {
        throw optError("COMMIT_MISMATCH",
          "part identity changed during optimization commit for " + JSON.stringify(expectedIdentity.name),
          "Report this as an optimizer defect");
      }
    }
    for (const name of D.objects ? Array.from(D.objects).map((ob) => String(ob.name)) : []) {
      if (name.indexOf("BK_Optimize_Work_") === 0) {
        throw optError("COMMIT_MISMATCH", "temporary optimizer object leaked into the scene",
          "Report this as an optimizer defect", { leaked: name });
      }
    }
    for (const entry of reduced) {
      const checkGeo = readMeshGeometry(entry.ob.data);
      if (checkGeo.triCount !== entry.measured.stats.triangles) {
        throw optError("COMMIT_MISMATCH",
          "triangle count changed during optimization commit for " + JSON.stringify(entry.ob.name),
          "Report this as an optimizer defect",
          { part: entry.item.part.id, expected: entry.measured.stats.triangles, actual: checkGeo.triCount });
      }
    }

    const artifact = {
      parts: artifactParts,
      mesh_count: artifactBase.mesh_count,
      empty_count: artifactBase.empty_count,
      triangles: artifactBase.triangles,
      vertices: artifactBase.vertices,
      bounds: artifactBase.bounds,
      dimensions: artifactBase.dimensions,
      diagonal_m: artifactBase.diagonal_m,
      surface_area_m2: artifactBase.surface_area_m2,
      degenerate_triangles: artifactBase.degenerate_triangles,
      materials: artifactBase.materials,
      images: artifactBase.images,
      fingerprint: artifactBase.fingerprint,
    };

    return {
      schema: DERIVE_SCHEMA,
      ok: true,
      action: "derive",
      kind: params.kind,
      level: params.level,
      changed: true,
      reduced: true,
      policy: "decimated",
      parent: params.parent,
      parameters: parameterValues,
      tool_versions: tool,
      source: source,
      artifact: artifact,
      part_mapping: mapping,
      measurements: {
        triangles: {
          source: source.triangles,
          artifact: artifact.triangles,
          removed: source.triangles - artifact.triangles,
          kept_ratio: clean(artifact.triangles / source.triangles),
          reduced: true,
        },
        bounds: {
          source: source.bounds,
          artifact: artifact.bounds,
          max_global_delta_m: globalBoundsDelta,
          max_part_delta_m: maxPartBoundsDelta,
          max_delta_m: maxBoundsDelta,
          error_ratio: boundsErrorRatio,
          tolerance_ratio: parameterValues.max_bounds_error_ratio,
          tolerance_m: clean(boundsToleranceM),
          tolerance_basis: "fraction of source bounding-box diagonal",
          diagonal_m: diagonal,
          within_tolerance: boundsOk,
        },
        surface: {
          method: "source_world_vertices_to_artifact_surface",
          distance_source: "ba.bulk.mesh_distance",
          units: "meters",
          vertex_samples: totalSurfaceSamples,
          max_error_m: surfaceMaxM,
          rms_error_m: surfaceRmsM,
          error_ratio: surfaceErrorRatio,
          tolerance_ratio: parameterValues.max_surface_error_ratio,
          tolerance_m: clean(surfaceToleranceM),
          diagonal_m: diagonal,
          within_tolerance: surfaceOk,
        },
        parts: {
          total: source.parts.length,
          meshes: source.mesh_count,
          empties: source.empty_count,
          reduced_meshes: reducedCount,
          preserved_meshes: source.mesh_count - reducedCount,
        },
      },
      checks: checks,
    };
  } catch (err) {
    if (commitStarted) throw err;
    for (const entry of staged) {
      if (entry && entry.workOb) removeObjectAndOwnedMesh(entry.workOb, entry.workMesh, false);
    }
    if (err && err.bkOptimize) return failEnvelope(err);
    throw err;
  }
}

function snapSafeName(name) {
  let out = "";
  const text = String(name);
  for (let i = 0; i < text.length; i++) {
    const c = text.charCodeAt(i);
    if ((c >= 48 && c <= 57) || (c >= 65 && c <= 90) || (c >= 97 && c <= 122)) out += text[i];
    else out += "_";
  }
  return out.length > 0 ? out : "part";
}

function requireExpectedShape(expected, kind) {
  const errors = [];
  const fail = (message, details) => errors.push({ code: "INVALID_EXPECTED", message: message, details: details });
  if (!isObject(expected)) {
    return [{ code: "INVALID_EXPECTED", message: "expected must be the derive result object" }];
  }
  if (expected.schema !== DERIVE_SCHEMA) fail("expected.schema must be " + DERIVE_SCHEMA);
  if (expected.ok !== true) fail("expected.ok must be true");
  if (expected.action !== "derive") fail("expected.action must be derive");
  if (expected.kind !== kind) fail("expected.kind does not match verify kind");
  if (expected.reduced !== true) fail("expected.reduced must be true; unreduced copies cannot verify as reduced");
  if (expected.changed !== true) fail("expected.changed must be true");
  if (kind === "lod") {
    if (!Number.isInteger(expected.level) || expected.level < 1) {
      fail("expected.level must be a positive integer for kind lod");
    }
  } else if (expected.level !== null && expected.level !== undefined) {
    fail("expected.level must be null for kind collision");
  }
  if (!isObject(expected.parent) || typeof expected.parent.sha256 !== "string" ||
      !SHA256_PATTERN.test(expected.parent.sha256)) {
    fail("expected.parent.sha256 must be 64 lowercase hex characters");
  }
  const p = expected.parameters;
  if (!isObject(p)) {
    fail("expected.parameters must be an object");
  } else {
    if (!finiteNumber(p.ratio) || !(p.ratio > 0) || !(p.ratio < 1)) fail("expected.parameters.ratio is invalid");
    if (!Number.isInteger(p.min_part_triangles) || p.min_part_triangles < 1) fail("expected.parameters.min_part_triangles is invalid");
    if (!finiteNumber(p.max_bounds_error_ratio) || !(p.max_bounds_error_ratio > 0)) fail("expected.parameters.max_bounds_error_ratio is invalid");
    if (!finiteNumber(p.max_surface_error_ratio) || !(p.max_surface_error_ratio > 0)) fail("expected.parameters.max_surface_error_ratio is invalid");
    if (p.kind !== kind) fail("expected.parameters.kind does not match");
  }
  const source = expected.source;
  const artifact = expected.artifact;
  if (!isObject(source) || !Array.isArray(source.parts) || !Array.isArray(artifact && artifact.parts)) {
    fail("expected.source/artifact parts are missing");
  } else {
    if (!finiteNumber(source.diagonal_m) || !(source.diagonal_m > 0)) fail("expected.source.diagonal_m is invalid");
    if (!Number.isInteger(source.triangles) || source.triangles <= 0) fail("expected.source.triangles is invalid");
    if (!Number.isInteger(artifact.triangles) || artifact.triangles <= 0) fail("expected.artifact.triangles is invalid");
    if (!(artifact.triangles < source.triangles)) fail("expected artifact must have fewer triangles than its source");
    if (typeof source.fingerprint !== "string" || typeof artifact.fingerprint !== "string") {
      fail("expected source/artifact fingerprints are missing");
    } else if (source.fingerprint === artifact.fingerprint) {
      fail("expected artifact fingerprint equals source fingerprint");
    }
    if (artifact.fingerprint === source.fingerprint) fail("expected artifact duplicates the source geometry");
    if (!Array.isArray(expected.part_mapping) || expected.part_mapping.length !== source.parts.length) {
      fail("expected.part_mapping must cover every source part once");
    }
    if (!isObject(expected.measurements) || !isObject(expected.measurements.bounds) ||
        !isObject(expected.measurements.surface)) {
      fail("expected.measurements bounds/surface are missing");
    } else {
      if (expected.measurements.bounds.within_tolerance !== true) fail("expected bounds measurement is not within tolerance");
      if (expected.measurements.surface.within_tolerance !== true) fail("expected surface measurement is not within tolerance");
      if (!finiteNumber(expected.measurements.surface.max_error_m) ||
          expected.measurements.surface.max_error_m < 0) {
        fail("expected.measurements.surface.max_error_m is invalid");
      }
      if (!finiteNumber(expected.measurements.bounds.max_delta_m) ||
          expected.measurements.bounds.max_delta_m < 0) {
        fail("expected.measurements.bounds.max_delta_m is invalid");
      }
      if (isObject(p)) {
        const tolB = p.max_bounds_error_ratio * source.diagonal_m;
        if (expected.measurements.bounds.max_delta_m > tolB + 1e-12) {
          fail("expected bounds error exceeds expected tolerance");
        }
        const tolS = p.max_surface_error_ratio * source.diagonal_m;
        if (expected.measurements.surface.max_error_m > tolS + 1e-12) {
          fail("expected surface error exceeds expected tolerance");
        }
      }
    }
    if (!isObject(expected.checks) || expected.checks.all_ok !== true) {
      fail("expected.checks.all_ok must be true");
    } else {
      for (const key of ["supported_content", "non_empty", "part_mapping_complete", "triangle_reduction",
        "bounds_within_tolerance", "surface_error_within_tolerance"]) {
        if (expected.checks[key] !== true) fail("expected.checks." + key + " must be true");
      }
    }
    const sourceById = new Map();
    for (const part of source.parts) {
      if (!isObject(part) || typeof part.id !== "string" || part.id.length === 0) {
        fail("expected source part has no id");
        continue;
      }
      if (sourceById.has(part.id)) fail("expected source has duplicate part id " + part.id);
      sourceById.set(part.id, part);
    }
    for (const part of artifact.parts) {
      if (!isObject(part) || typeof part.id !== "string" || !sourceById.has(part.id)) {
        fail("expected artifact part is not in source: " + (isObject(part) ? String(part.id) : "?"));
        continue;
      }
      if (part.type === "MESH") {
        if (!Number.isInteger(part.triangles) || part.triangles <= 0) fail("expected artifact part has invalid triangles");
        if (typeof part.fingerprint !== "string" || part.fingerprint.length === 0) fail("expected artifact part has no fingerprint");
      }
    }
    for (const entry of expected.part_mapping || []) {
      if (!isObject(entry) || typeof entry.source_id !== "string" || typeof entry.output_id !== "string" ||
          entry.source_id !== entry.output_id) {
        fail("expected.part_mapping has an invalid entry");
        continue;
      }
      if (entry.policy !== "decimated" && entry.policy !== "preserved_minimal" &&
          entry.policy !== "preserved_constrained" && entry.policy !== "preserved_empty") {
        fail("expected.part_mapping policy is invalid for " + entry.source_id);
      }
    }
  }
  return errors;
}

function compareIdentity(expectedPart, actualPart, field, failures) {
  if (expectedPart[field] !== actualPart[field]) {
    failures.push({
      code: "PART_MAPPING_MISMATCH",
      message: "part " + JSON.stringify(expectedPart.id || expectedPart.name) + " changed " + field,
      details: { part: expectedPart.id, field: field, expected: expectedPart[field], actual: actualPart[field] },
    });
    return false;
  }
  return true;
}

async function runVerify(raw) {
  let params;
  try {
    params = parseVerifyParams(raw);
  } catch (err) {
    if (err && err.bkOptimize) return failEnvelope(err);
    throw err;
  }
  const expectedErrors = requireExpectedShape(params.expected, params.kind);
  if (expectedErrors.length > 0) {
    return failure(expectedErrors[0].code, expectedErrors[0].message,
      "Pass the unmodified derive result as expected and inspect details.failures",
      { kind: params.kind, failures: expectedErrors });
  }
  const info = await ba.session.info();
  const tool = toolVersions(info);
  const expected = params.expected;
  const source = expected.source;
  const expectedArtifact = expected.artifact;
  const sourcePartsById = new Map();
  const sourcePartsByName = new Map();
  for (const part of source.parts) {
    sourcePartsById.set(part.id, part);
    sourcePartsByName.set(part.name, part);
  }
  const expectedArtifactById = new Map();
  for (const part of expectedArtifact.parts) expectedArtifactById.set(part.id, part);
  const expectedMappingById = new Map();
  for (const entry of expected.part_mapping) expectedMappingById.set(entry.source_id, entry);

  const failures = [];
  let actualScene;
  try {
    validateSupportedScene();
    actualScene = meshSnapshotForScene();
  } catch (err) {
    if (err && err.bkOptimize) return failEnvelope(err);
    throw err;
  }
  const actual = actualScene.summary;
  const actualById = new Map();
  const actualByName = new Map();
  for (const part of actual.parts) {
    actualById.set(part.id, part);
    actualByName.set(part.name, part);
  }

  // Part mapping and identity.
  let partMappingComplete = true;
  let hierarchyPreserved = true;
  let materialsPreserved = true;
  let fingerprintMatch = true;
  let readbackBoundsMaxDelta = 0;
  const readbackBoundsToleranceM = Math.max(READBACK_BOUNDS_EPS_M, source.diagonal_m * 1e-5);
  if (actual.parts.length !== source.parts.length) {
    partMappingComplete = false;
    failures.push({
      code: "PART_MAPPING_MISMATCH",
      message: "artifact part count " + actual.parts.length + " does not match source " + source.parts.length,
      details: { expected: source.parts.length, actual: actual.parts.length },
    });
  }
  for (const sourcePart of source.parts) {
    const actualPart = actualById.get(sourcePart.id) || actualByName.get(sourcePart.name);
    if (!actualPart) {
      partMappingComplete = false;
      failures.push({
        code: "PART_MAPPING_MISMATCH",
        message: "artifact is missing part " + JSON.stringify(sourcePart.name),
        details: { part: sourcePart.id, name: sourcePart.name, kind: "missing_part" },
      });
      continue;
    }
    if (!compareIdentity(sourcePart, actualPart, "type", failures)) partMappingComplete = false;
    if (!compareIdentity(sourcePart, actualPart, "name", failures)) partMappingComplete = false;
    if (!compareIdentity(sourcePart, actualPart, "label", failures)) {
      hierarchyPreserved = false;
    }
    if (!compareIdentity(sourcePart, actualPart, "parent", failures)) {
      hierarchyPreserved = false;
      partMappingComplete = false;
    }
    if (actualPart.id !== sourcePart.id) {
      partMappingComplete = false;
      failures.push({
        code: "PART_MAPPING_MISMATCH",
        message: "artifact part id mismatch for " + JSON.stringify(sourcePart.name),
        details: { part: sourcePart.id, actual: actualPart.id },
      });
    }
    if (sourcePart.type !== "MESH") continue;
    const expectedPart = expectedArtifactById.get(sourcePart.id);
    if (!expectedPart) {
      partMappingComplete = false;
      failures.push({
        code: "PART_MAPPING_MISMATCH",
        message: "expected artifact is missing part " + JSON.stringify(sourcePart.name),
        details: { part: sourcePart.id },
      });
      continue;
    }
    const mapping = expectedMappingById.get(sourcePart.id);
    if (!mapping) {
      partMappingComplete = false;
      failures.push({
        code: "PART_MAPPING_MISMATCH",
        message: "expected part mapping is missing " + JSON.stringify(sourcePart.name),
        details: { part: sourcePart.id },
      });
    }
    if (actualPart.type === "MESH") {
      if (actualPart.triangles <= 0 || actualPart.surface_area_m2 <= 0 ||
          actualPart.degenerate_triangles === actualPart.triangles) {
        partMappingComplete = false;
        failures.push({
          code: "EMPTY_MESH",
          message: "artifact part " + JSON.stringify(sourcePart.name) + " is an empty or zero-area shell",
          details: { part: sourcePart.id, triangles: actualPart.triangles,
            area_m2: actualPart.surface_area_m2, degenerate: actualPart.degenerate_triangles },
        });
      }
      if (actualPart.triangles !== expectedPart.triangles) {
        fingerprintMatch = false;
        failures.push({
          code: "GEOMETRY_MISMATCH",
          message: "artifact part " + JSON.stringify(sourcePart.name) + " triangle count differs from the derived artifact",
          details: { part: sourcePart.id, expected_triangles: expectedPart.triangles, actual_triangles: actualPart.triangles },
        });
      }
      if (actualPart.fingerprint !== expectedPart.fingerprint) {
        fingerprintMatch = false;
        failures.push({
          code: "GEOMETRY_MISMATCH",
          message: "artifact part " + JSON.stringify(sourcePart.name) + " geometry differs from the derived artifact",
          details: { part: sourcePart.id, kind: "fingerprint_mismatch",
            expected_fingerprint: expectedPart.fingerprint, actual_fingerprint: actualPart.fingerprint },
        });
      }
      if (actualPart.triangles > sourcePart.triangles) {
        failures.push({
          code: "NO_REDUCTION",
          message: "artifact part " + JSON.stringify(sourcePart.name) + " has more triangles than the source",
          details: { part: sourcePart.id, source_triangles: sourcePart.triangles, actual_triangles: actualPart.triangles },
        });
      }
      if (mapping) {
        if (mapping.policy === "decimated") {
          if (!(actualPart.triangles < sourcePart.triangles)) {
            failures.push({
              code: "NO_REDUCTION",
              message: "part " + JSON.stringify(sourcePart.name) + " was not reduced",
              details: { part: sourcePart.id, source_triangles: sourcePart.triangles, actual_triangles: actualPart.triangles },
            });
          }
        } else if (mapping.policy === "preserved_minimal" || mapping.policy === "preserved_constrained") {
          if (actualPart.triangles !== sourcePart.triangles) {
            failures.push({
              code: "GEOMETRY_MISMATCH",
              message: "expected-preserved part " + JSON.stringify(sourcePart.name) + " changed triangle count",
              details: { part: sourcePart.id, source_triangles: sourcePart.triangles, actual_triangles: actualPart.triangles },
            });
          }
        } else {
          failures.push({
            code: "PART_MAPPING_MISMATCH",
            message: "expected mapping policy for " + JSON.stringify(sourcePart.name) + " is invalid for a MESH part",
            details: { part: sourcePart.id, policy: mapping.policy },
          });
        }
      }
      if (actualPart.bounds && expectedPart.bounds) {
        const d = boundsDelta(actualPart.bounds, expectedPart.bounds);
        if (d > readbackBoundsMaxDelta) readbackBoundsMaxDelta = d;
        if (d > readbackBoundsToleranceM) {
          fingerprintMatch = false;
          failures.push({
            code: "GEOMETRY_MISMATCH",
            message: "artifact part " + JSON.stringify(sourcePart.name) + " bounds differ from the derived artifact",
            details: { part: sourcePart.id, delta_m: d, tolerance_m: readbackBoundsToleranceM },
          });
        }
      }
      if (!sameList(sourcePart.materials, actualPart.materials)) {
        materialsPreserved = false;
        failures.push({
          code: "MATERIAL_LOSS",
          message: "material slots changed on part " + JSON.stringify(sourcePart.name),
          details: { part: sourcePart.id, expected: sourcePart.materials, actual: actualPart.materials },
        });
      }
    } else {
      partMappingComplete = false;
      failures.push({
        code: "PART_MAPPING_MISMATCH",
        message: "source MESH part " + JSON.stringify(sourcePart.name) + " became " + actualPart.type,
        details: { part: sourcePart.id, actual_type: actualPart.type },
      });
    }
  }
  for (const actualPart of actual.parts) {
    if (!sourcePartsById.has(actualPart.id) && !sourcePartsByName.has(actualPart.name)) {
      partMappingComplete = false;
      failures.push({
        code: "PART_MAPPING_MISMATCH",
        message: "artifact contains unexpected part " + JSON.stringify(actualPart.name),
        details: { part: actualPart.id, name: actualPart.name, kind: "unexpected_part" },
      });
    }
  }

  // Global triangle budget, duplicate and bounds checks.
  const sourceTriangles = source.triangles;
  const actualTriangles = actual.triangles;
  const trianglesReduced = actualTriangles < sourceTriangles;
  if (!trianglesReduced) {
    failures.push({
      code: "NO_REDUCTION",
      message: "artifact total triangles " + actualTriangles + " are not below source " + sourceTriangles,
      details: { source_triangles: sourceTriangles, artifact_triangles: actualTriangles },
    });
  }
  const noPartIncrease = actual.parts.filter((p) => p.type === "MESH").every((actualPart) => {
    const sourcePart = sourcePartsById.get(actualPart.id) || sourcePartsByName.get(actualPart.name);
    return !sourcePart || actualPart.triangles <= sourcePart.triangles;
  });
  if (!noPartIncrease) {
    failures.push({
      code: "NO_REDUCTION",
      message: "artifact has a part with more triangles than its source",
      details: { source_triangles: sourceTriangles, artifact_triangles: actualTriangles },
    });
  }
  const actualGlobalFingerprint = actual.fingerprint;
  if (actualGlobalFingerprint !== expectedArtifact.fingerprint) {
    fingerprintMatch = false;
    failures.push({
      code: "GEOMETRY_MISMATCH",
      message: "artifact global geometry fingerprint differs from the derived artifact",
      details: { expected_fingerprint: expectedArtifact.fingerprint, actual_fingerprint: actualGlobalFingerprint },
    });
  }
  const geometryChanged = actualGlobalFingerprint !== source.fingerprint;
  if (!geometryChanged || actualTriangles >= sourceTriangles) {
    failures.push({
      code: "DUPLICATE_OF_PARENT",
      message: "artifact duplicates the base geometry or triangle budget",
      details: { source_fingerprint: source.fingerprint, actual_fingerprint: actualGlobalFingerprint,
        source_triangles: sourceTriangles, artifact_triangles: actualTriangles },
    });
  }
  if (params.artifact.sha256 === expected.parent.sha256) {
    failures.push({
      code: "DUPLICATE_OF_PARENT",
      message: "artifact digest equals parent digest; a copied base GLB is not a simplification",
      details: { sha256: params.artifact.sha256 },
    });
  }
  const maxPartBoundsDelta = (() => {
    let max = 0;
    for (const sourcePart of source.parts) {
      if (sourcePart.type !== "MESH") continue;
      const actualPart = actualById.get(sourcePart.id) || actualByName.get(sourcePart.name);
      if (!actualPart || !actualPart.bounds || !sourcePart.bounds) continue;
      max = Math.max(max, boundsDelta(sourcePart.bounds, actualPart.bounds));
    }
    return clean(max);
  })();
  const globalBoundsDelta = boundsDelta(source.bounds, actual.bounds);
  const maxBoundsDelta = Math.max(globalBoundsDelta, maxPartBoundsDelta);
  const diagonal = source.diagonal_m;
  const boundsToleranceM = expected.parameters.max_bounds_error_ratio * diagonal;
  const boundsOk = maxBoundsDelta <= boundsToleranceM;
  if (!boundsOk) {
    failures.push({
      code: "BOUNDS_MISALIGNED",
      message: "artifact bounds deviate from source beyond tolerance",
      details: { max_delta_m: maxBoundsDelta, max_global_delta_m: globalBoundsDelta,
        max_part_delta_m: maxPartBoundsDelta, tolerance_m: boundsToleranceM,
        tolerance_ratio: expected.parameters.max_bounds_error_ratio },
    });
  }
  const imagesPreserved = sameImageInventory(source.images, actual.images);
  if (!imagesPreserved) {
    failures.push({
      code: "ASSET_LOSS",
      message: "artifact image inventory differs from source",
      details: { expected: source.images, actual: actual.images },
    });
  }
  if (!sameList(source.materials, actual.materials)) {
    materialsPreserved = false;
    failures.push({
      code: "MATERIAL_LOSS",
      message: "artifact material inventory differs from source",
      details: { expected: source.materials, actual: actual.materials },
    });
  }
  if (!actualScene.summary.bounds || actual.surface_area_m2 <= 0 ||
      actual.degenerate_triangles === actual.triangles) {
    failures.push({
      code: "EMPTY_MESH",
      message: "artifact has no non-degenerate surface",
      details: { triangles: actual.triangles, surface_area_m2: actual.surface_area_m2 },
    });
  }
  let chainOk = null;
  if (params.previous_triangles !== null) {
    if (params.previous_triangles > sourceTriangles) {
      failures.push({
        code: "CHAIN_NOT_DECREASING",
        message: "previous_triangles " + params.previous_triangles + " exceeds source triangles " + sourceTriangles,
        details: { previous_triangles: params.previous_triangles, source_triangles: sourceTriangles },
      });
    }
    chainOk = actualTriangles < params.previous_triangles;
    if (!chainOk) {
      failures.push({
        code: "CHAIN_NOT_DECREASING",
        message: "artifact triangles " + actualTriangles + " are not below previous LOD " + params.previous_triangles,
        details: { previous_triangles: params.previous_triangles, actual_triangles: actualTriangles },
      });
    }
  }
  const expectedSurfaceOk = expected.measurements.surface.within_tolerance === true &&
    expected.measurements.surface.max_error_m <= expected.parameters.max_surface_error_ratio * diagonal;
  if (!expectedSurfaceOk) {
    failures.push({
      code: "SURFACE_ERROR_EXCEEDED",
      message: "expected measurement surface error exceeds tolerance or is not marked within tolerance",
      details: { surface: expected.measurements.surface },
    });
  }
  const checks = {
    supported_content: true,
    non_empty: actual.triangles > 0 && actual.surface_area_m2 > 0 &&
      actual.parts.filter((p) => p.type === "MESH").every((p) => p.triangles > 0),
    part_mapping_complete: partMappingComplete,
    hierarchy_preserved: hierarchyPreserved,
    materials_preserved: materialsPreserved,
    images_preserved: imagesPreserved,
    triangle_reduction: trianglesReduced && noPartIncrease,
    no_part_increase: noPartIncrease,
    geometry_changed: geometryChanged,
    not_duplicate_of_base_glb: trianglesReduced && geometryChanged && params.artifact.sha256 !== expected.parent.sha256,
    bounds_within_tolerance: boundsOk,
    geometry_matches_derive: fingerprintMatch,
    surface_error_within_tolerance: expectedSurfaceOk,
    chain_decreasing: chainOk,
    alignment: boundsOk,
    coverage: partMappingComplete && hierarchyPreserved,
    complexity: trianglesReduced && noPartIncrease && actual.triangles > 0,
    all_ok: true,
  };
  checks.all_ok = failures.length === 0 &&
    ["supported_content", "non_empty", "part_mapping_complete", "hierarchy_preserved",
      "materials_preserved", "images_preserved", "triangle_reduction", "no_part_increase",
      "geometry_changed", "not_duplicate_of_base_glb", "bounds_within_tolerance",
      "geometry_matches_derive", "surface_error_within_tolerance", "alignment", "coverage",
      "complexity"].every((key) => checks[key] === true) &&
    (chainOk === null || chainOk === true);
  if (failures.length > 0 || !checks.all_ok) {
    return failure(failures.length > 0 ? failures[0].code : "INVALID_DERIVATION",
      failures.length > 0 ? failures[0].message : "artifact failed verification",
      "Reopen the staged GLB in a fresh isolated runtime and inspect details.failures",
      { kind: params.kind, failures: failures, checks: checks });
  }

  return {
    schema: VERIFY_SCHEMA,
    ok: true,
    action: "verify",
    read_only: true,
    changed: false,
    kind: params.kind,
    level: expected.level,
    parent: expected.parent,
    artifact: params.artifact,
    tool_versions: tool,
    parameters: expected.parameters,
    source: {
      triangles: source.triangles,
      bounds: source.bounds,
      dimensions: source.dimensions,
      diagonal_m: source.diagonal_m,
      parts: source.parts.length,
      materials: source.materials,
      images: source.images,
      fingerprint: source.fingerprint,
    },
    artifact_scene: {
      parts: actual.parts,
      mesh_count: actual.mesh_count,
      empty_count: actual.empty_count,
      triangles: actual.triangles,
      vertices: actual.vertices,
      bounds: actual.bounds,
      dimensions: actual.dimensions,
      diagonal_m: actual.diagonal_m,
      surface_area_m2: actual.surface_area_m2,
      degenerate_triangles: actual.degenerate_triangles,
      materials: actual.materials,
      images: actual.images,
      fingerprint: actual.fingerprint,
    },
    measurements: {
      triangles: {
        source: sourceTriangles,
        artifact: actualTriangles,
        removed: sourceTriangles - actualTriangles,
        kept_ratio: clean(actualTriangles / sourceTriangles),
        reduced: true,
      },
      bounds: {
        max_global_delta_m: globalBoundsDelta,
        max_part_delta_m: maxPartBoundsDelta,
        max_delta_m: maxBoundsDelta,
        error_ratio: clean(maxBoundsDelta / diagonal),
        tolerance_ratio: expected.parameters.max_bounds_error_ratio,
        tolerance_m: clean(boundsToleranceM),
        within_tolerance: boundsOk,
      },
      surface: {
        source: "expected_derived_measurement_bound_to_geometry_fingerprint",
        method: expected.measurements.surface.method,
        max_error_m: expected.measurements.surface.max_error_m,
        rms_error_m: expected.measurements.surface.rms_error_m,
        error_ratio: expected.measurements.surface.error_ratio,
        tolerance_ratio: expected.parameters.max_surface_error_ratio,
        tolerance_m: clean(expected.parameters.max_surface_error_ratio * diagonal),
        within_tolerance: expectedSurfaceOk,
      },
      readback: {
        matches_expected_geometry: fingerprintMatch,
        bounds_max_delta_vs_expected_m: readbackBoundsMaxDelta,
        bounds_tolerance_m: readbackBoundsToleranceM,
      },
      chain: params.previous_triangles === null
        ? null
        : {
          previous_triangles: params.previous_triangles,
          artifact_triangles: actualTriangles,
          decreasing: chainOk,
        },
    },
    part_mapping: expected.part_mapping,
    checks: checks,
  };
}

const req = typeof params !== "undefined" && params !== null && typeof params === "object" &&
  !Array.isArray(params) ? params : null;
if (req === null) {
  return failure("INVALID_PARAMS", "params must be a JSON object",
    "Pass {action:\"derive\", ...} or {action:\"verify\", ...}");
}
if (req.action === "derive") return await runDerive(req);
if (req.action === "verify") return await runVerify(req);
return failure("INVALID_PARAMS", "action must be \"derive\" or \"verify\"",
  "Pass action:\"derive\" to reduce geometry or action:\"verify\" to check a reopened artifact GLB",
  { action: req.action === undefined ? null : String(req.action) });
