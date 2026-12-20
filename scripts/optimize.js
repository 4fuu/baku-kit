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
//             maximum world-bounds deviation, expressed against the scene
//             diagonal globally and each mesh part's own diagonal per part.
//     max_surface_error_ratio?: finite number in (0, 1], default 0.05
//             maximum bidirectional sampled surface distance (vertices plus four
//             interior barycentric points per triangle on each side), expressed
//             against the scene diagonal globally and each part's own diagonal.
//     max_collision_hit_mismatch_ratio?: finite number in [0, 1], default 0.05
//             maximum per-part ray hit/miss mismatch category ratio for static
//             simplified collision triangle-mesh candidates.
//
//   Result: schema "bk.optimize.derive/1" with parent digest/bytes, normalized
//   parameters, tool versions, source and artifact scene measurements (parts,
//   triangle/vertex counts, per-part diagonal and own tolerance inputs, bounds,
//   area, degenerate triangles, materials/PBR/assignment/UV readback, image
//   inventory, canonical geometry fingerprint), complete part_mapping, per-part
//   and global bounds/surface errors, collision hit checks separate from
//   part_coverage, collision_scope (static_simplified_triangle_mesh only),
//   image_fidelity (inventory only; decoded pixels are not verified here), and
//   checks. Every failure before commit returns {ok:false, changed:false,
//   error:{code,message,hint,details?}} and leaves the scene unchanged.
//   Commit/post-check failures throw so script.run rolls back. A scene with no
//   reducible part returns NO_REDUCTION (minimal assets are explicitly
//   rejected, never reported as reduced).
//
// verify
//   Read-only check of a freshly imported artifact GLB in a fresh isolated
//   runtime. params:
//     action: "verify"
//     kind: "lod" | "collision"
//     expected: the derive result object (schema bk.optimize.derive/1)
//     artifact: { sha256: 64 lowercase hex, bytes?: positive int, path?: string }
//               caller/delivery supplied digest identity of the staged artifact
//     previous_triangles?: positive int for kind "lod" chain checks. Required
//               for LOD level 2+ (delivery reads the real previous artifact);
//               optional for LOD 1, where the LOD 0 source baseline is used.
//   It rejects unsupported content, empty/degenerate shells, missing or extra
//   parts, hierarchy/label/ID changes, material/PBR/assignment/UV/image-link
//   loss or drift, unchanged or increased triangle budgets, parent duplicates,
//   global or own-part bounds outside tolerance, geometry that differs from the
//   derived artifact (including an alien shape with the same bounds and
//   triangle count), collision occupancy changes, missing/non-decreasing LOD
//   chains, and forged/incomplete expected evidence.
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
const DEFAULT_COLLISION_HIT_MISMATCH_RATIO = 0.05;
const COLLISION_RAY_GRID = 20;
const COLLISION_PROMISE = "static_simplified_triangle_mesh";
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

function unitIntervalOption(raw, key, fallback, hint) {
  if (raw[key] === undefined || raw[key] === null) return fallback;
  const value = raw[key];
  if (!finiteNumber(value) || value < 0 || value > 1) {
    throw optError("INVALID_OPTION", key + " must be a finite number in [0, 1]",
      hint || ("Pass a ratio such as 0.05 for " + key),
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
    "max_collision_hit_mismatch_ratio",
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
    max_collision_hit_mismatch_ratio: unitIntervalOption(
      raw, "max_collision_hit_mismatch_ratio", DEFAULT_COLLISION_HIT_MISMATCH_RATIO,
      "Pass the maximum sampled collision hit/miss mismatch ratio per part"),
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

function canonicalTriangleInfo(world, triVerts, offset) {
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
  return {
    key: ordered[0].join(",") + "|" + ordered[1].join(",") + "|" + ordered[2].join(","),
    start: start,
  };
}

function canonicalTriangleKey(world, triVerts, offset) {
  return canonicalTriangleInfo(world, triVerts, offset).key;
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
  const triLoops = new Int32Array(triCount * 3);
  if (triCount > 0) mesh.loop_triangles.foreach_get("loops", triLoops);
  const triPoly = new Int32Array(triCount);
  if (triCount > 0) mesh.loop_triangles.foreach_get("polygon_index", triPoly);
  const polyCount = mesh.polygons.length;
  const polyMat = new Int32Array(polyCount);
  if (polyCount > 0) mesh.polygons.foreach_get("material_index", polyMat);
  const uvLayers = [];
  const loopCount = mesh.loops.length;
  try {
    for (const layer of mesh.uv_layers) {
      const data = new Float32Array(loopCount * 2);
      if (loopCount > 0) layer.data.foreach_get("uv", data);
      uvLayers.push({ name: String(layer.name), data: data });
    }
  } catch (err) {
    // Blender API access to UV layers may be unavailable on exotic meshes.
  }
  return {
    coords: coords,
    vertexCount: vertexCount,
    triVerts: triVerts,
    triCount: triCount,
    triLoops: triLoops,
    triPoly: triPoly,
    polyMat: polyMat,
    uvLayers: uvLayers,
  };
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

function meshMaterialSlots(mesh) {
  const slots = [];
  try {
    const mats = mesh && mesh.materials ? Array.from(mesh.materials) : [];
    for (let i = 0; i < mats.length; i++) {
      const mat = mats[i];
      slots.push(mat && typeof mat.name === "string" ? String(mat.name) : null);
    }
  } catch (err) {
    // Keep empty slots.
  }
  return slots;
}

function cleanQuantized(value) {
  return value === 0 ? 0 : value;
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
  const diagonal = dimensions
    ? Math.sqrt(dimensions[0] * dimensions[0] + dimensions[1] * dimensions[1] + dimensions[2] * dimensions[2])
    : 0;
  const triGeomKeys = new Array(geo.triCount);
  const triStarts = new Int32Array(geo.triCount);
  for (let t = 0; t < geo.triCount; t++) {
    const info = canonicalTriangleInfo(world, geo.triVerts, 3 * t);
    triGeomKeys[t] = info.key;
    triStarts[t] = info.start;
  }
  const sortedGeomKeys = triGeomKeys.slice().sort();
  const fingerprint = geo.triCount > 0 ? hashStrings(sortedGeomKeys) : null;
  const materialSlots = meshMaterialSlots(mesh);
  const slotName = (idx) => {
    if (idx >= 0 && idx < materialSlots.length && materialSlots[idx] !== null) return materialSlots[idx];
    return "<slot_" + idx + ">";
  };
  const faceCountMap = new Map();
  for (let p = 0; p < geo.polyMat.length; p++) {
    const idx = geo.polyMat[p];
    faceCountMap.set(idx, (faceCountMap.get(idx) || 0) + 1);
  }
  const materialFaceCounts = Array.from(faceCountMap.entries())
    .sort((a, b) => a[0] - b[0])
    .map((entry) => ({ slot: entry[0], material: slotName(entry[0]), faces: entry[1] }));
  const assignmentKeys = new Array(geo.triCount);
  for (let t = 0; t < geo.triCount; t++) {
    const polyIdx = geo.triPoly[t];
    const matIdx = polyIdx >= 0 && polyIdx < geo.polyMat.length ? geo.polyMat[polyIdx] : 0;
    assignmentKeys[t] = triGeomKeys[t] + "|mat:" + slotName(matIdx);
  }
  const materialAssignmentFingerprint = geo.triCount > 0 ? hashStrings(assignmentKeys.sort()) : null;
  const uvBindings = [];
  for (const layer of geo.uvLayers) {
    const keys = new Array(geo.triCount);
    for (let t = 0; t < geo.triCount; t++) {
      const start = triStarts[t];
      const uvParts = [];
      for (let c = 0; c < 3; c++) {
        const corner = (start + c) % 3;
        const loopIdx = geo.triLoops[3 * t + corner];
        const u = layer.data[2 * loopIdx];
        const v = layer.data[2 * loopIdx + 1];
        if (!finiteNumber(u) || !finiteNumber(v)) {
          throw optError("INVALID_GEOMETRY",
            "part " + JSON.stringify(ob.name) + " has non-finite UV coordinates",
            "Repair UV data before optimizing",
            { part: ob.name, uv_layer: layer.name, triangle: t });
        }
        // glTF export/import performs a float32 V flip (1 - v) rounded on each side;
        // normalize V through that idempotent roundtrip so workMesh bindings match readback.
        const vNormalized = Math.fround(1 - Math.fround(1 - v));
        const qu = cleanQuantized(Math.round(u * 100000));
        const qv = cleanQuantized(Math.round(vNormalized * 100000));
        uvParts.push(qu + "," + qv);
      }
      keys[t] = triGeomKeys[t] + "|uv:" + uvParts.join(";");
    }
    keys.sort();
    uvBindings.push({
      name: layer.name,
      fingerprint: hashStrings(keys),
      quantization_uv: 1e-5,
      loops: geo.triCount * 3,
    });
  }
  const uvBindingFingerprint = hashStrings(uvBindings.map((layer) => layer.name + ":" + layer.fingerprint));
  return {
    stats: {
      triangles: geo.triCount,
      vertices: geo.vertexCount,
      bounds: bounds,
      dimensions: dimensions,
      diagonal_m: clean(diagonal),
      surface_area_m2: clean(area),
      degenerate_triangles: degenerate,
      materials: materialNames(ob, mesh),
      material_slots: materialSlots,
      material_face_counts: materialFaceCounts,
      material_assignment_fingerprint: materialAssignmentFingerprint,
      uv_layers: uvLayerNames(mesh),
      uv_bindings: uvBindings,
      uv_binding_fingerprint: uvBindingFingerprint,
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
    diagonal_m: 0,
    surface_area_m2: 0,
    degenerate_triangles: 0,
    materials: [],
    material_slots: [],
    material_face_counts: [],
    material_assignment_fingerprint: null,
    uv_layers: [],
    uv_bindings: [],
    uv_binding_fingerprint: null,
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
    diagonal_m: measured.stats.diagonal_m,
    surface_area_m2: measured.stats.surface_area_m2,
    degenerate_triangles: measured.stats.degenerate_triangles,
    materials: measured.stats.materials,
    material_slots: measured.stats.material_slots,
    material_face_counts: measured.stats.material_face_counts,
    material_assignment_fingerprint: measured.stats.material_assignment_fingerprint,
    uv_layers: measured.stats.uv_layers,
    uv_bindings: measured.stats.uv_bindings,
    uv_binding_fingerprint: measured.stats.uv_binding_fingerprint,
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

function partDiagonalFromBounds(bounds) {
  if (!bounds || !Array.isArray(bounds.min) || !Array.isArray(bounds.max)) return 0;
  let sum = 0;
  for (let i = 0; i < 3; i++) {
    const d = bounds.max[i] - bounds.min[i];
    sum += d * d;
  }
  return Math.sqrt(sum);
}

function collisionRayDefs(bounds, gridN) {
  const axes = [0, 1, 2];
  const axisNames = ["X", "Y", "Z"];
  const margin = Math.max(1e-4, partDiagonalFromBounds(bounds) * 0.01);
  const rays = [];
  for (const axis of axes) {
    const u = (axis + 1) % 3;
    const v = (axis + 2) % 3;
    const du = bounds.max[u] - bounds.min[u];
    const dv = bounds.max[v] - bounds.min[v];
    for (let i = 0; i < gridN; i++) {
      const cu = du > 0 ? bounds.min[u] + du * ((i + 0.5) / gridN) : bounds.min[u];
      for (let j = 0; j < gridN; j++) {
        const cv = dv > 0 ? bounds.min[v] + dv * ((j + 0.5) / gridN) : bounds.min[v];
        const origin = [0, 0, 0];
        origin[u] = cu;
        origin[v] = cv;
        origin[axis] = bounds.max[axis] + margin;
        rays.push({ axis: axis, origin: origin, label: axisNames[axis] + ":" + i + ":" + j });
      }
    }
  }
  return rays;
}

function buildTriangleCoords(world, triVerts, triCount) {
  const coords = new Float64Array(triCount * 9);
  for (let t = 0; t < triCount; t++) {
    for (let c = 0; c < 3; c++) {
      const vi = triVerts[3 * t + c];
      const out = 9 * t + 3 * c;
      coords[out] = world[3 * vi];
      coords[out + 1] = world[3 * vi + 1];
      coords[out + 2] = world[3 * vi + 2];
    }
  }
  return coords;
}

function rayNearestHit(triCoords, triCount, ox, oy, oz, axis) {
  const dx = axis === 0 ? -1 : 0;
  const dy = axis === 1 ? -1 : 0;
  const dz = axis === 2 ? -1 : 0;
  let best = Infinity;
  const eps = 1e-9;
  for (let t = 0; t < triCount; t++) {
    const off = 9 * t;
    const ax = triCoords[off], ay = triCoords[off + 1], az = triCoords[off + 2];
    const bx = triCoords[off + 3], by = triCoords[off + 4], bz = triCoords[off + 5];
    const cx = triCoords[off + 6], cy = triCoords[off + 7], cz = triCoords[off + 8];
    const e1x = bx - ax, e1y = by - ay, e1z = bz - az;
    const e2x = cx - ax, e2y = cy - ay, e2z = cz - az;
    const hx = dy * e2z - dz * e2y;
    const hy = dz * e2x - dx * e2z;
    const hz = dx * e2y - dy * e2x;
    const det = e1x * hx + e1y * hy + e1z * hz;
    if (Math.abs(det) < 1e-14) continue;
    const inv = 1 / det;
    const sx = ox - ax, sy = oy - ay, sz = oz - az;
    const u = inv * (sx * hx + sy * hy + sz * hz);
    if (u < -eps || u > 1 + eps) continue;
    const qx = sy * e1z - sz * e1y;
    const qy = sz * e1x - sx * e1z;
    const qz = sx * e1y - sy * e1x;
    const v = inv * (dx * qx + dy * qy + dz * qz);
    if (v < -eps || u + v > 1 + eps) continue;
    const tt = inv * (e2x * qx + e2y * qy + e2z * qz);
    if (tt > 1e-8 && tt < best) best = tt;
  }
  return best;
}

function collisionOccupancy(bounds, measured, gridN) {
  const rays = collisionRayDefs(bounds, gridN);
  const triCoords = buildTriangleCoords(measured.world, measured.geo.triVerts, measured.geo.triCount);
  const hits = new Uint8Array(rays.length);
  const distances = new Float64Array(rays.length);
  const keys = new Array(rays.length);
  for (let i = 0; i < rays.length; i++) {
    const ray = rays[i];
    const t = rayNearestHit(triCoords, measured.geo.triCount,
      ray.origin[0], ray.origin[1], ray.origin[2], ray.axis);
    if (t < Infinity) {
      hits[i] = 1;
      distances[i] = t;
      keys[i] = ray.label + ":1:" + Math.round(t * 10000);
    } else {
      distances[i] = Infinity;
      keys[i] = ray.label + ":0";
    }
  }
  return { rays: rays, hits: hits, distances: distances, fingerprint: hashStrings(keys) };
}

function collisionRatio(numerator, denominator) {
  return denominator > 0 ? clean(numerator / denominator) : null;
}

function collisionRatioWithin(ratio, applicable, threshold) {
  return !applicable || (ratio !== null && ratio <= threshold + 1e-12);
}

function compareCollisionOccupancy(sourcePart, artifactPart, sourceOcc, artifactOcc, threshold, depthToleranceM) {
  const total = sourceOcc.rays.length;
  let sourceHits = 0;
  let artifactHits = 0;
  let solidMisses = 0;
  let holeFalseHits = 0;
  let depthMismatches = 0;
  for (let i = 0; i < total; i++) {
    const sh = sourceOcc.hits[i] === 1;
    const ah = artifactOcc.hits[i] === 1;
    if (sh) sourceHits++;
    if (ah) artifactHits++;
    if (sh && !ah) solidMisses++;
    else if (!sh && ah) holeFalseHits++;
    else if (sh && ah && Math.abs(sourceOcc.distances[i] - artifactOcc.distances[i]) > depthToleranceM) {
      depthMismatches++;
    }
  }
  const holeRays = total - sourceHits;
  const commonHits = sourceHits - solidMisses;
  const mismatchRatio = collisionRatio(solidMisses + holeFalseHits, total);
  const holeFalseHitRatio = collisionRatio(holeFalseHits, holeRays);
  const solidMissRatio = collisionRatio(solidMisses, sourceHits);
  const depthMismatchRatio = collisionRatio(depthMismatches, commonHits);
  const applicable = {
    mismatch: total > 0,
    hole_false_hit: holeRays > 0,
    solid_miss: sourceHits > 0,
    depth_mismatch: commonHits > 0,
  };
  const unprovenReasons = [];
  if (total <= 0) unprovenReasons.push("no_rays");
  if (sourceHits <= 0) unprovenReasons.push("no_solid_rays");
  if (commonHits <= 0) unprovenReasons.push("no_common_hits");
  const proven = unprovenReasons.length === 0;
  const passed = proven &&
    collisionRatioWithin(mismatchRatio, applicable.mismatch, threshold) &&
    collisionRatioWithin(holeFalseHitRatio, applicable.hole_false_hit, threshold) &&
    collisionRatioWithin(solidMissRatio, applicable.solid_miss, threshold) &&
    collisionRatioWithin(depthMismatchRatio, applicable.depth_mismatch, threshold);
  return {
    source_id: sourcePart.id,
    output_id: artifactPart.id,
    source_name: sourcePart.name,
    output_name: artifactPart.name,
    type: sourcePart.type,
    source_triangles: sourcePart.triangles,
    artifact_triangles: artifactPart.triangles,
    ray_grid: COLLISION_RAY_GRID,
    axes: ["X", "Y", "Z"],
    rays: total,
    source_hits: sourceHits,
    artifact_hits: artifactHits,
    solid_rays: sourceHits,
    hole_rays: holeRays,
    common_hits: commonHits,
    solid_misses: solidMisses,
    hole_false_hits: holeFalseHits,
    depth_mismatches: depthMismatches,
    depth_tolerance_m: clean(depthToleranceM),
    mismatch_denominator: total,
    hole_false_hit_denominator: holeRays,
    solid_miss_denominator: sourceHits,
    depth_mismatch_denominator: commonHits,
    mismatch_ratio: mismatchRatio,
    hole_false_hit_ratio: holeFalseHitRatio,
    solid_miss_ratio: solidMissRatio,
    depth_mismatch_ratio: depthMismatchRatio,
    applicable: applicable,
    proven: proven,
    proof_status: proven ? "proven" : unprovenReasons[0],
    unproven_reasons: unprovenReasons,
    tolerance_ratio: threshold,
    source_occupancy_fingerprint: sourceOcc.fingerprint,
    artifact_occupancy_fingerprint: artifactOcc.fingerprint,
    passed: passed,
  };
}

function surfaceSamplePoints(measured) {
  const vertexSamples = measured.geo.vertexCount;
  const triSamples = measured.geo.triCount;
  const interiorPerTriangle = 4;
  const interiorSamples = triSamples * interiorPerTriangle;
  const total = vertexSamples + interiorSamples;
  const positions = new Float32Array(total * 3);
  positions.set(measured.rawWorld.subarray(0, vertexSamples * 3), 0);
  const raw = measured.rawWorld;
  const triVerts = measured.geo.triVerts;
  const bary = [
    [1 / 3, 1 / 3, 1 / 3],
    [0.5, 0.25, 0.25],
    [0.25, 0.5, 0.25],
    [0.25, 0.25, 0.5],
  ];
  let outVertex = vertexSamples;
  for (let t = 0; t < triSamples; t++) {
    const ia = triVerts[3 * t];
    const ib = triVerts[3 * t + 1];
    const ic = triVerts[3 * t + 2];
    const ax = raw[3 * ia], ay = raw[3 * ia + 1], az = raw[3 * ia + 2];
    const bx = raw[3 * ib], by = raw[3 * ib + 1], bz = raw[3 * ib + 2];
    const cx = raw[3 * ic], cy = raw[3 * ic + 1], cz = raw[3 * ic + 2];
    for (let s = 0; s < bary.length; s++) {
      const w = bary[s];
      const out = 3 * outVertex++;
      positions[out] = w[0] * ax + w[1] * bx + w[2] * cx;
      positions[out + 1] = w[0] * ay + w[1] * by + w[2] * cy;
      positions[out + 2] = w[0] * az + w[1] * bz + w[2] * cz;
    }
  }
  return {
    positions: positions,
    vertex_samples: vertexSamples,
    interior_samples: interiorSamples,
    interior_samples_per_triangle: interiorPerTriangle,
    total_samples: total,
  };
}

function surfaceSampleCounts(measured) {
  const vertexSamples = measured.geo.vertexCount;
  const interiorSamples = measured.geo.triCount * 4;
  return {
    vertex_samples: vertexSamples,
    interior_samples: interiorSamples,
    interior_samples_per_triangle: 4,
    total_samples: vertexSamples + interiorSamples,
  };
}

function distanceStats(distances, label) {
  let maxError = 0;
  let sumSq = 0;
  const n = distances.length;
  for (let i = 0; i < n; i++) {
    const d = Math.abs(Number(distances[i]));
    if (!Number.isFinite(d)) {
      throw optError("MEASUREMENT_FAILED",
        "surface distance measurement returned a non-finite value for part " + JSON.stringify(label),
        "Verify the decimated mesh has valid finite triangles", { part: label, sample: i });
    }
    if (d > maxError) maxError = d;
    sumSq += d * d;
  }
  const rms = n > 0 ? Math.sqrt(sumSq / n) : 0;
  return { maxError: clean(maxError), rms: clean(rms), samples: n, sumSq: sumSq };
}

function zeroSurfaceDirection(samples) {
  return {
    max_error_m: 0,
    rms_error_m: 0,
    samples: samples.total_samples,
    vertex_samples: samples.vertex_samples,
    interior_samples: samples.interior_samples,
  };
}

function ratioNullableEqual(actual, expected) {
  if (expected === null) return actual === null;
  return finiteNumber(actual) && Math.abs(actual - expected) <= 1e-12;
}

function collisionPartCountCheck(entry, threshold, label, multiPart) {
  const errors = [];
  const push = (message) => errors.push((label || "collision_hit") + ": " + message);
  const intFields = [
    "rays", "source_hits", "artifact_hits", "solid_rays", "hole_rays", "common_hits",
    "solid_misses", "hole_false_hits", "depth_mismatches",
    "mismatch_denominator", "hole_false_hit_denominator", "solid_miss_denominator",
    "depth_mismatch_denominator",
  ];
  for (const field of intFields) {
    if (!Number.isInteger(entry[field]) || entry[field] < 0) {
      push(field + " must be a non-negative integer");
    }
  }
  if (errors.length > 0) return { errors: errors, computedPass: false, proven: false };
  if (!multiPart && entry.rays !== 3 * COLLISION_RAY_GRID * COLLISION_RAY_GRID) {
    push("rays must equal 3 * grid^2 for a mesh part");
  }
  if (multiPart && entry.rays % (3 * COLLISION_RAY_GRID * COLLISION_RAY_GRID) !== 0) {
    push("summary rays must be a sum of full per-part ray grids");
  }
  if (entry.source_hits + entry.hole_rays !== entry.rays) push("source_hits + hole_rays must equal rays");
  if (entry.solid_rays !== entry.source_hits) push("solid_rays must equal source_hits");
  if (entry.solid_misses > entry.solid_rays) push("solid_misses cannot exceed solid_rays");
  if (entry.hole_false_hits > entry.hole_rays) push("hole_false_hits cannot exceed hole_rays");
  if (entry.common_hits !== entry.solid_rays - entry.solid_misses) {
    push("common_hits must equal solid_rays - solid_misses");
  }
  if (entry.artifact_hits !== entry.common_hits + entry.hole_false_hits) {
    push("artifact_hits must equal common_hits + hole_false_hits");
  }
  if (entry.depth_mismatches > entry.common_hits) push("depth_mismatches cannot exceed common_hits");
  if (entry.mismatch_denominator !== entry.rays) push("mismatch_denominator must equal rays");
  if (entry.hole_false_hit_denominator !== entry.hole_rays) {
    push("hole_false_hit_denominator must equal hole_rays");
  }
  if (entry.solid_miss_denominator !== entry.solid_rays) {
    push("solid_miss_denominator must equal solid_rays");
  }
  if (entry.depth_mismatch_denominator !== entry.common_hits) {
    push("depth_mismatch_denominator must equal common_hits");
  }
  const expectedRatios = {
    mismatch: collisionRatio(entry.solid_misses + entry.hole_false_hits, entry.rays),
    hole_false_hit: collisionRatio(entry.hole_false_hits, entry.hole_rays),
    solid_miss: collisionRatio(entry.solid_misses, entry.solid_rays),
    depth_mismatch: collisionRatio(entry.depth_mismatches, entry.common_hits),
  };
  if (!ratioNullableEqual(entry.mismatch_ratio, expectedRatios.mismatch)) {
    push("mismatch_ratio does not equal (solid_misses + hole_false_hits) / rays");
  }
  if (!ratioNullableEqual(entry.hole_false_hit_ratio, expectedRatios.hole_false_hit)) {
    push("hole_false_hit_ratio does not equal hole_false_hits / hole_rays");
  }
  if (!ratioNullableEqual(entry.solid_miss_ratio, expectedRatios.solid_miss)) {
    push("solid_miss_ratio does not equal solid_misses / solid_rays");
  }
  if (!ratioNullableEqual(entry.depth_mismatch_ratio, expectedRatios.depth_mismatch)) {
    push("depth_mismatch_ratio does not equal depth_mismatches / (solid_rays - solid_misses)");
  }
  const expectedApplicable = {
    mismatch: entry.rays > 0,
    hole_false_hit: entry.hole_rays > 0,
    solid_miss: entry.solid_rays > 0,
    depth_mismatch: entry.common_hits > 0,
  };
  if (!isObject(entry.applicable)) {
    push("applicable must be an object");
  } else {
    for (const key of Object.keys(expectedApplicable)) {
      if (entry.applicable[key] !== expectedApplicable[key]) {
        push("applicable." + key + " is inconsistent with its denominator");
      }
    }
  }
  const proven = entry.rays > 0 && entry.solid_rays > 0 && entry.common_hits > 0;
  if (entry.proven !== proven) push("proven must be true only with rays, solid_rays and common_hits");
  const computedPass = proven &&
    collisionRatioWithin(expectedRatios.mismatch, expectedApplicable.mismatch, threshold) &&
    collisionRatioWithin(expectedRatios.hole_false_hit, expectedApplicable.hole_false_hit, threshold) &&
    collisionRatioWithin(expectedRatios.solid_miss, expectedApplicable.solid_miss, threshold) &&
    collisionRatioWithin(expectedRatios.depth_mismatch, expectedApplicable.depth_mismatch, threshold);
  return { errors: errors, computedPass: computedPass, proven: proven, ratios: expectedRatios };
}

function collisionScope() {
  return {
    promise: COLLISION_PROMISE,
    solid_body: false,
    watertight_required: false,
    convex_required: false,
    rigid_body_physics: false,
    note: "Collision artifacts are reduced static triangle mesh candidates only; the script does not promise a solid, watertight, convex or rigid-body-ready proxy. Part coverage and ray hit/miss checks are reported separately.",
  };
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
    let colorspace = null;
    try {
      colorspace = img.colorspace_settings && img.colorspace_settings.name
        ? String(img.colorspace_settings.name) : null;
    } catch (err) {
      colorspace = null;
    }
    out.push({ name: String(img.name), size: [size[0], size[1]], packed: packed, colorspace: colorspace });
  }
  out.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  return out;
}

function normalizeMaterialInputValue(value) {
  if (typeof value === "number") return finiteNumber(value) ? clean(value) : null;
  if (typeof value === "boolean" || typeof value === "string") return value;
  try {
    if (value !== null && value !== undefined && typeof value.length === "number") {
      const arr = [];
      for (let i = 0; i < value.length; i++) {
        const n = Number(value[i]);
        if (!finiteNumber(n)) return null;
        arr.push(clean(n));
      }
      return arr;
    }
  } catch (err) {
    return null;
  }
  return null;
}

function materialPrincipledInput(node, inputName) {
  try {
    const input = node.inputs[inputName];
    if (!input) return null;
    return normalizeMaterialInputValue(input.default_value);
  } catch (err) {
    return null;
  }
}

function materialDetailsForScene() {
  const used = new Set();
  try {
    for (const ob of C.scene.objects) {
      if (ob.type !== "MESH") continue;
      for (const name of materialNames(ob, ob.data)) used.add(name);
    }
  } catch (err) {
    // Fall back to all datablock materials if scene access fails.
  }
  let materials = [];
  try {
    materials = Array.from(D.materials || []);
  } catch (err) {
    materials = [];
  }
  const out = [];
  for (const mat of materials) {
    const name = mat && typeof mat.name === "string" ? mat.name : null;
    if (!name || !used.has(name)) continue;
    let useNodes = false;
    let pbr = null;
    const imageLinks = [];
    try {
      useNodes = !!mat.use_nodes;
      const nodeTree = mat.node_tree;
      if (nodeTree && nodeTree.nodes) {
        const nodes = Array.from(nodeTree.nodes);
        let principled = null;
        for (const node of nodes) {
          let nodeType = null;
          try { nodeType = String(node.type); } catch (err) { nodeType = null; }
          if (nodeType === "BSDF_PRINCIPLED") {
            principled = node;
            break;
          }
        }
        if (principled) {
          pbr = {
            base_color: materialPrincipledInput(principled, "Base Color"),
            metallic: materialPrincipledInput(principled, "Metallic"),
            roughness: materialPrincipledInput(principled, "Roughness"),
            ior: materialPrincipledInput(principled, "IOR"),
            alpha: materialPrincipledInput(principled, "Alpha"),
            emission_color: materialPrincipledInput(principled, "Emission Color"),
            emission_strength: materialPrincipledInput(principled, "Emission Strength"),
            specular_ior_level: materialPrincipledInput(principled, "Specular IOR Level"),
          };
        }
        let links = [];
        try { links = Array.from(nodeTree.links || []); } catch (err) { links = []; }
        const principledName = principled ? String(principled.name) : null;
        for (const node of nodes) {
          let nodeType = null;
          try { nodeType = String(node.type); } catch (err) { nodeType = null; }
          if (nodeType !== "TEX_IMAGE" || !node.image) continue;
          const imageName = String(node.image.name);
          const startName = String(node.name);
          const queue = [{ name: startName, depth: 0 }];
          const visited = new Set();
          const channels = new Set();
          while (queue.length > 0) {
            const current = queue.shift();
            if (visited.has(current.name)) continue;
            visited.add(current.name);
            for (const link of links) {
              let fromName = null;
              let toName = null;
              let toSocketName = null;
              try {
                fromName = link.from_node ? String(link.from_node.name) : null;
                toName = link.to_node ? String(link.to_node.name) : null;
                toSocketName = link.to_socket ? String(link.to_socket.name) : null;
              } catch (err) {
                fromName = null;
              }
              if (fromName !== current.name) continue;
              if (principledName !== null && toName === principledName) {
                channels.add(toSocketName || "unknown");
              } else if (toName && current.depth < 8) {
                queue.push({ name: toName, depth: current.depth + 1 });
              }
            }
          }
          for (const channel of Array.from(channels).sort()) {
            imageLinks.push({ image: imageName, channel: channel, node: startName });
          }
        }
      }
    } catch (err) {
      pbr = pbr || null;
    }
    imageLinks.sort((a, b) => {
      if (a.image !== b.image) return a.image < b.image ? -1 : 1;
      if (a.channel !== b.channel) return a.channel < b.channel ? -1 : 1;
      return a.node < b.node ? -1 : a.node > b.node ? 1 : 0;
    });
    out.push({
      name: name,
      use_nodes: useNodes,
      pbr: pbr,
      image_links: imageLinks,
    });
  }
  out.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  return out;
}

function materialValueEqual(a, b, tolerance) {
  if (a === null || a === undefined || b === null || b === undefined) {
    return (a === null || a === undefined) && (b === null || b === undefined);
  }
  if (typeof a === "number" && typeof b === "number") {
    return finiteNumber(a) && finiteNumber(b) && Math.abs(a - b) <= tolerance;
  }
  if (Array.isArray(a) && Array.isArray(b)) {
    if (a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) {
      if (typeof a[i] === "number" && typeof b[i] === "number") {
        if (Math.abs(a[i] - b[i]) > tolerance) return false;
      } else if (a[i] !== b[i]) {
        return false;
      }
    }
    return true;
  }
  return a === b;
}

function compareMaterialDetails(expectedDetails, actualDetails) {
  const issues = [];
  const listA = Array.isArray(expectedDetails) ? expectedDetails : [];
  const listB = Array.isArray(actualDetails) ? actualDetails : [];
  const namesA = listA.map((item) => item.name);
  const namesB = listB.map((item) => item.name);
  const namesPreserved = sameList(namesA, namesB);
  if (!namesPreserved) {
    issues.push({ kind: "material_names", expected: namesA, actual: namesB });
  }
  const mapB = new Map(listB.map((item) => [item.name, item]));
  let pbrPreserved = true;
  let linksPreserved = true;
  const fields = ["base_color", "metallic", "roughness", "ior", "alpha",
    "emission_color", "emission_strength", "specular_ior_level"];
  for (const matA of listA) {
    const matB = mapB.get(matA.name);
    if (!matB) continue;
    const pbrA = isObject(matA.pbr) ? matA.pbr : null;
    const pbrB = isObject(matB.pbr) ? matB.pbr : null;
    if ((pbrA === null) !== (pbrB === null)) {
      pbrPreserved = false;
      issues.push({ kind: "pbr_presence", material: matA.name, expected: pbrA, actual: pbrB });
      continue;
    }
    if (pbrA !== null) {
      for (const field of fields) {
        if (!materialValueEqual(pbrA[field], pbrB[field], 1e-5)) {
          pbrPreserved = false;
          issues.push({
            kind: "pbr_value",
            material: matA.name,
            field: field,
            expected: pbrA[field],
            actual: pbrB[field],
            tolerance: 1e-5,
          });
        }
      }
    }
    const linkSig = (links) => (Array.isArray(links) ? links : [])
      .map((link) => String(link.image) + "|" + String(link.channel))
      .sort();
    const linksA = linkSig(matA.image_links);
    const linksB = linkSig(matB.image_links);
    if (!sameList(linksA, linksB)) {
      linksPreserved = false;
      issues.push({ kind: "image_links", material: matA.name, expected: matA.image_links, actual: matB.image_links });
    }
  }
  return {
    names_preserved: namesPreserved,
    pbr_preserved: pbrPreserved,
    image_links_preserved: linksPreserved,
    preserved: namesPreserved && pbrPreserved && linksPreserved,
    issues: issues,
  };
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
    materials_detail: materialDetailsForScene(),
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
    if ((a[i].colorspace || null) !== (b[i].colorspace || null)) return false;
  }
  return true;
}

function sameUvBindings(a, b) {
  if (!Array.isArray(a) || !Array.isArray(b)) return false;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (!isObject(a[i]) || !isObject(b[i])) return false;
    if (String(a[i].name) !== String(b[i].name)) return false;
    if (String(a[i].fingerprint) !== String(b[i].fingerprint)) return false;
  }
  return true;
}

function imageFidelityReport(imagesPreserved) {
  return {
    inventory_checked: true,
    inventory_matches: imagesPreserved,
    scope: "image inventory metadata only (name, dimensions, packed state, colorspace)",
    decoded_pixels_checked: false,
    decoded_pixels_verified: false,
    decoded_pixels_status: "not_verified_by_script",
    note: "Inventory metadata is not decoded pixel fidelity. This script does not decode or compare texture pixels; Rust delivery verification must decode embedded images and compare decoded pixels or frozen image bytes/digests.",
  };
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
      let forwardDistances;
      let reverseDistances;
      const sourceSamples = surfaceSamplePoints(meshData.measured);
      const artifactSamples = surfaceSamplePoints(measured);
      try {
        const forwardResult = await ba.bulk.mesh_distance({
          object: workOb.name,
          positions: sourceSamples.positions,
        });
        forwardDistances = forwardResult.distances;
        const reverseResult = await ba.bulk.mesh_distance({
          object: ob.name,
          positions: artifactSamples.positions,
        });
        reverseDistances = reverseResult.distances;
      } catch (err) {
        removeObjectAndOwnedMesh(workOb, workMesh, false);
        throw optError("MEASUREMENT_FAILED",
          "could not measure bidirectional surface error for part " + JSON.stringify(ob.name) + ": " +
            String(err && err.message ? err.message : err),
          "Verify the decimated mesh is a valid non-empty surface",
          { part: item.part.id, name: ob.name });
      }
      let forwardStats;
      let reverseStats;
      try {
        forwardStats = distanceStats(forwardDistances, ob.name + " source_to_artifact");
        reverseStats = distanceStats(reverseDistances, ob.name + " artifact_to_source");
      } catch (err) {
        removeObjectAndOwnedMesh(workOb, workMesh, false);
        if (err && err.bkOptimize) {
          err.details = Object.assign({}, err.details, { part: item.part.id, name: ob.name });
        }
        throw err;
      }
      const combinedMax = Math.max(forwardStats.maxError, reverseStats.maxError);
      const combinedSamples = forwardStats.samples + reverseStats.samples;
      const combinedRms = combinedSamples > 0
        ? Math.sqrt((forwardStats.sumSq + reverseStats.sumSq) / combinedSamples) : 0;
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
        surfaceForward: {
          max_error_m: clean(forwardStats.maxError),
          rms_error_m: clean(forwardStats.rms),
          samples: forwardStats.samples,
          vertex_samples: sourceSamples.vertex_samples,
          interior_samples: sourceSamples.interior_samples,
          interior_samples_per_triangle: sourceSamples.interior_samples_per_triangle,
        },
        surfaceReverse: {
          max_error_m: clean(reverseStats.maxError),
          rms_error_m: clean(reverseStats.rms),
          samples: reverseStats.samples,
          vertex_samples: artifactSamples.vertex_samples,
          interior_samples: artifactSamples.interior_samples,
          interior_samples_per_triangle: artifactSamples.interior_samples_per_triangle,
        },
        surfaceForwardSumSq: forwardStats.sumSq,
        surfaceReverseSumSq: reverseStats.sumSq,
        surfaceMaxM: clean(combinedMax),
        surfaceRmsM: clean(combinedRms),
        surfaceSamples: combinedSamples,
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
    let maxPartOwnBoundsErrorRatio = 0;
    let partsOwnBoundsOk = true;
    const boundsFailingParts = [];
    let maxPartSurfaceError = 0;
    let maxPartOwnSurfaceErrorRatio = 0;
    let partsOwnSurfaceOk = true;
    const surfaceFailingParts = [];
    let totalSurfaceSamples = 0;
    let totalSurfaceSq = 0;
    let totalSourceToArtifactSamples = 0;
    let totalSourceToArtifactSq = 0;
    let totalArtifactToSourceSamples = 0;
    let totalArtifactToSourceSq = 0;
    let maxSourceToArtifact = 0;
    let maxArtifactToSource = 0;
    let totalSourceVertexSamples = 0;
    let totalSourceInteriorSamples = 0;
    let totalArtifactVertexSamples = 0;
    let totalArtifactInteriorSamples = 0;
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
          source_diagonal_m: 0,
          bounds_delta_m: 0,
          bounds_tolerance_m: 0,
          bounds_error_ratio: 0,
          bounds_within_tolerance: true,
          surface_error_m: 0,
          surface_rms_error_m: 0,
          surface_error_ratio: 0,
          surface_tolerance_m: 0,
          surface_within_tolerance: true,
          surface_samples: {
            source_to_artifact: { max_error_m: 0, rms_error_m: 0, samples: 0, vertex_samples: 0, interior_samples: 0 },
            artifact_to_source: { max_error_m: 0, rms_error_m: 0, samples: 0, vertex_samples: 0, interior_samples: 0 },
            total_samples: 0,
            includes_triangle_interiors: true,
            barycentric_interior_samples_per_triangle: 4,
          },
          materials_before: [],
          materials_after: [],
          material_slots_before: [],
          material_slots_after: [],
          material_face_counts_before: [],
          material_face_counts_after: [],
          material_assignment_fingerprint_before: null,
          material_assignment_fingerprint_after: null,
          uv_layers_before: [],
          uv_layers_after: [],
          uv_bindings_before: [],
          uv_bindings_after: [],
          uv_binding_fingerprint_before: null,
          uv_binding_fingerprint_after: null,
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
      let surfaceForwardDetail;
      let surfaceReverseDetail;
      let forwardSq = 0;
      let reverseSq = 0;
      let forwardSamples = 0;
      let reverseSamples = 0;
      let weldBefore = sourcePart.vertices;
      let weldAfter = sourcePart.vertices;
      let weldedVertices = 0;
      if (entry) {
        outputStats = meshPartStats(entry.ob, entry.measured);
        surfaceMax = entry.surfaceMaxM;
        surfaceRms = entry.surfaceRmsM;
        surfaceForwardDetail = entry.surfaceForward;
        surfaceReverseDetail = entry.surfaceReverse;
        forwardSq = entry.surfaceForwardSumSq;
        reverseSq = entry.surfaceReverseSumSq;
        forwardSamples = entry.surfaceForward.samples;
        reverseSamples = entry.surfaceReverse.samples;
        weldBefore = entry.weldBefore;
        weldAfter = entry.weldAfter;
        weldedVertices = entry.weldedVertices;
        totalSurfaceSamples += entry.surfaceSamples;
        totalSurfaceSq += entry.surfaceForwardSumSq + entry.surfaceReverseSumSq;
        totalSourceToArtifactSamples += forwardSamples;
        totalSourceToArtifactSq += forwardSq;
        totalArtifactToSourceSamples += reverseSamples;
        totalArtifactToSourceSq += reverseSq;
        if (surfaceForwardDetail.max_error_m > maxSourceToArtifact) maxSourceToArtifact = surfaceForwardDetail.max_error_m;
        if (surfaceReverseDetail.max_error_m > maxArtifactToSource) maxArtifactToSource = surfaceReverseDetail.max_error_m;
        totalSourceVertexSamples += surfaceForwardDetail.vertex_samples;
        totalSourceInteriorSamples += surfaceForwardDetail.interior_samples;
        totalArtifactVertexSamples += surfaceReverseDetail.vertex_samples;
        totalArtifactInteriorSamples += surfaceReverseDetail.interior_samples;
        reducedCount++;
      } else {
        outputStats = Object.assign({}, sourcePart);
        if (policy !== "preserved_constrained" && policy !== "preserved_minimal") {
          policy = "preserved_minimal";
        }
        const counts = surfaceSampleCounts(meshData.measured);
        const sameCounts = surfaceSampleCounts(meshData.measured);
        surfaceForwardDetail = zeroSurfaceDirection(counts);
        surfaceReverseDetail = zeroSurfaceDirection(sameCounts);
        forwardSamples = surfaceForwardDetail.samples;
        reverseSamples = surfaceReverseDetail.samples;
        totalSurfaceSamples += forwardSamples + reverseSamples;
        totalSourceToArtifactSamples += forwardSamples;
        totalArtifactToSourceSamples += reverseSamples;
        totalSourceVertexSamples += counts.vertex_samples;
        totalSourceInteriorSamples += counts.interior_samples;
        totalArtifactVertexSamples += sameCounts.vertex_samples;
        totalArtifactInteriorSamples += sameCounts.interior_samples;
      }
      const partBoundsDelta = boundsDelta(sourcePart.bounds, outputStats.bounds);
      if (partBoundsDelta > maxPartBoundsDelta) maxPartBoundsDelta = partBoundsDelta;
      if (surfaceMax > maxPartSurfaceError) maxPartSurfaceError = surfaceMax;
      const sourcePartDiagonal = finiteNumber(sourcePart.diagonal_m) && sourcePart.diagonal_m > 0
        ? sourcePart.diagonal_m
        : partDiagonalFromBounds(sourcePart.bounds);
      const partBoundsTolerance = parameterValues.max_bounds_error_ratio * sourcePartDiagonal;
      const partBoundsRatio = sourcePartDiagonal > 0 ? partBoundsDelta / sourcePartDiagonal : 0;
      const partBoundsOk = sourcePartDiagonal > 0
        ? partBoundsDelta <= partBoundsTolerance + 1e-12
        : partBoundsDelta === 0;
      if (!partBoundsOk) {
        partsOwnBoundsOk = false;
        boundsFailingParts.push({
          source_id: sourcePart.id,
          name: sourcePart.name,
          diagonal_m: clean(sourcePartDiagonal),
          bounds_delta_m: partBoundsDelta,
          bounds_tolerance_m: clean(partBoundsTolerance),
          bounds_error_ratio: clean(partBoundsRatio),
        });
      }
      if (partBoundsRatio > maxPartOwnBoundsErrorRatio) maxPartOwnBoundsErrorRatio = partBoundsRatio;
      const partSurfaceTolerance = parameterValues.max_surface_error_ratio * sourcePartDiagonal;
      const partSurfaceRatio = sourcePartDiagonal > 0 ? surfaceMax / sourcePartDiagonal : 0;
      const partSurfaceOk = sourcePartDiagonal > 0
        ? surfaceMax <= partSurfaceTolerance + 1e-12
        : surfaceMax === 0;
      if (!partSurfaceOk) {
        partsOwnSurfaceOk = false;
        surfaceFailingParts.push({
          source_id: sourcePart.id,
          name: sourcePart.name,
          diagonal_m: clean(sourcePartDiagonal),
          surface_error_m: clean(surfaceMax),
          surface_tolerance_m: clean(partSurfaceTolerance),
          surface_error_ratio: clean(partSurfaceRatio),
          directions: {
            source_to_artifact_max_error_m: surfaceForwardDetail.max_error_m,
            artifact_to_source_max_error_m: surfaceReverseDetail.max_error_m,
          },
        });
      }
      if (partSurfaceRatio > maxPartOwnSurfaceErrorRatio) maxPartOwnSurfaceErrorRatio = partSurfaceRatio;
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
        source_diagonal_m: clean(sourcePartDiagonal),
        bounds_delta_m: partBoundsDelta,
        bounds_tolerance_m: clean(partBoundsTolerance),
        bounds_error_ratio: clean(partBoundsRatio),
        bounds_within_tolerance: partBoundsOk,
        surface_error_m: clean(surfaceMax),
        surface_rms_error_m: clean(surfaceRms),
        surface_error_ratio: clean(partSurfaceRatio),
        surface_tolerance_m: clean(partSurfaceTolerance),
        surface_within_tolerance: partSurfaceOk,
        surface_samples: {
          source_to_artifact: surfaceForwardDetail,
          artifact_to_source: surfaceReverseDetail,
          total_samples: forwardSamples + reverseSamples,
          includes_triangle_interiors: true,
          barycentric_interior_samples_per_triangle: 4,
          method: "deterministic_vertices_plus_four_interior_barycentric_samples_per_triangle",
        },
        weld_before_vertices: weldBefore,
        weld_after_vertices: weldAfter,
        welded_vertices: weldedVertices,
        materials_before: sourcePart.materials,
        materials_after: outputStats.materials,
        material_slots_before: sourcePart.material_slots,
        material_slots_after: outputStats.material_slots,
        material_face_counts_before: sourcePart.material_face_counts,
        material_face_counts_after: outputStats.material_face_counts,
        material_assignment_fingerprint_before: sourcePart.material_assignment_fingerprint,
        material_assignment_fingerprint_after: outputStats.material_assignment_fingerprint,
        uv_layers_before: sourcePart.uv_layers,
        uv_layers_after: outputStats.uv_layers,
        uv_bindings_before: sourcePart.uv_bindings,
        uv_bindings_after: outputStats.uv_bindings,
        uv_binding_fingerprint_before: sourcePart.uv_binding_fingerprint,
        uv_binding_fingerprint_after: outputStats.uv_binding_fingerprint,
        fingerprint_before: sourcePart.fingerprint,
        fingerprint_after: outputStats.fingerprint,
      });
    }
    const artifactBase = sceneSummary(artifactParts, source.images);
    const globalBoundsDelta = boundsDelta(source.bounds, artifactBase.bounds);
    const maxBoundsDelta = Math.max(globalBoundsDelta, maxPartBoundsDelta);
    const boundsToleranceM = parameterValues.max_bounds_error_ratio * diagonal;
    const sceneBoundsWithin = globalBoundsDelta <= boundsToleranceM + 1e-12;
    const boundsErrorRatio = clean(globalBoundsDelta / diagonal);
    const boundsOk = sceneBoundsWithin && partsOwnBoundsOk;
    const maxPartBoundsOwnRatio = clean(maxPartOwnBoundsErrorRatio);
    const surfaceMaxM = clean(maxPartSurfaceError);
    const surfaceRmsM = totalSurfaceSamples > 0 ? clean(Math.sqrt(totalSurfaceSq / totalSurfaceSamples)) : 0;
    const surfaceToleranceM = parameterValues.max_surface_error_ratio * diagonal;
    const sceneSurfaceWithin = surfaceMaxM <= surfaceToleranceM + 1e-12;
    const surfaceErrorRatio = clean(surfaceMaxM / diagonal);
    const surfaceOk = sceneSurfaceWithin && partsOwnSurfaceOk;
    const maxPartSurfaceOwnRatio = clean(maxPartOwnSurfaceErrorRatio);
    const noPartIncrease = mapping.every((item) => item.output_triangles <= item.source_triangles);
    const triangleReduction = artifactBase.triangles < source.triangles && reducedCount > 0 && noPartIncrease;
    const geometryChanged = artifactBase.fingerprint !== source.fingerprint;
    const materialDetailCompare = compareMaterialDetails(source.materials_detail, artifactBase.materials_detail);
    const materialNamesPreserved = sameList(source.materials, artifactBase.materials) &&
      materialDetailCompare.names_preserved &&
      mapping.every((item) => sameList(item.materials_before, item.materials_after));
    const materialSlotsPreserved = mapping.every((item) =>
      item.source_type !== "MESH"
        ? item.material_slots_before.length === 0 && item.material_slots_after.length === 0
        : sameList(item.material_slots_before, item.material_slots_after));
    const materialAssignmentsPreserved = materialNamesPreserved && materialSlotsPreserved &&
      mapping.filter((item) => item.source_type === "MESH").every((item) =>
        typeof item.material_assignment_fingerprint_after === "string" &&
        item.material_assignment_fingerprint_after.length > 0 &&
        item.material_face_counts_after.every((fc) => {
          const slotIdx = fc.slot;
          const expectedName = slotIdx >= 0 && slotIdx < item.material_slots_after.length &&
            item.material_slots_after[slotIdx] !== null
            ? item.material_slots_after[slotIdx] : "<slot_" + slotIdx + ">";
          return fc.material === expectedName;
        }));
    const uvBindingsPreserved = mapping.filter((item) => item.source_type === "MESH").every((item) =>
      sameList(item.uv_layers_before, item.uv_layers_after) &&
      item.uv_bindings_after.length === item.uv_layers_after.length &&
      item.uv_bindings_after.every((layer, idx) =>
        layer.name === item.uv_layers_after[idx] &&
        typeof layer.fingerprint === "string" && layer.fingerprint.length > 0));
    const materialPbrPreserved = materialDetailCompare.pbr_preserved;
    const imageLinksPreserved = materialDetailCompare.image_links_preserved;
    const imagesPreserved = sameImageInventory(source.images, artifactBase.images);
    const materialsPreserved = materialNamesPreserved && materialAssignmentsPreserved &&
      uvBindingsPreserved && materialPbrPreserved && imageLinksPreserved && imagesPreserved;
    let collisionHit = null;
    let collisionHitOk = null;
    if (params.kind === "collision") {
      const hitParts = [];
      const artifactById = new Map(artifactParts.map((part) => [part.id, part]));
      let totalRays = 0, totalSourceHits = 0, totalArtifactHits = 0;
      let totalSolidMisses = 0, totalHoleFalseHits = 0, totalDepthMismatches = 0;
      let hitPassed = true;
      for (const sourcePart of source.parts) {
        if (sourcePart.type !== "MESH") continue;
        const sourceMeasured = snapshot.meshData.get(sourcePart.id).measured;
        const artifactMeasured = artifactMeshData.get(sourcePart.id).measured;
        const sourceOcc = collisionOccupancy(sourcePart.bounds, sourceMeasured, COLLISION_RAY_GRID);
        const artifactOcc = collisionOccupancy(sourcePart.bounds, artifactMeasured, COLLISION_RAY_GRID);
        const depthTol = parameterValues.max_surface_error_ratio * sourcePart.diagonal_m;
        const partCheck = compareCollisionOccupancy(sourcePart, artifactById.get(sourcePart.id),
          sourceOcc, artifactOcc, parameterValues.max_collision_hit_mismatch_ratio, depthTol);
        hitParts.push(partCheck);
        totalRays += partCheck.rays;
        totalSourceHits += partCheck.source_hits;
        totalArtifactHits += partCheck.artifact_hits;
        totalSolidMisses += partCheck.solid_misses;
        totalHoleFalseHits += partCheck.hole_false_hits;
        totalDepthMismatches += partCheck.depth_mismatches;
        if (!partCheck.passed) hitPassed = false;
      }
      const totalHoleRays = totalRays - totalSourceHits;
      const totalCommonHits = totalSourceHits - totalSolidMisses;
      const threshold = parameterValues.max_collision_hit_mismatch_ratio;
      const mismatchRatio = collisionRatio(totalSolidMisses + totalHoleFalseHits, totalRays);
      const holeFalseHitRatio = collisionRatio(totalHoleFalseHits, totalHoleRays);
      const solidMissRatio = collisionRatio(totalSolidMisses, totalSourceHits);
      const depthMismatchRatio = collisionRatio(totalDepthMismatches, totalCommonHits);
      const applicable = {
        mismatch: totalRays > 0,
        hole_false_hit: totalHoleRays > 0,
        solid_miss: totalSourceHits > 0,
        depth_mismatch: totalCommonHits > 0,
      };
      const unprovenReasons = [];
      if (totalRays <= 0) unprovenReasons.push("no_rays");
      if (totalSourceHits <= 0) unprovenReasons.push("no_solid_rays");
      if (totalCommonHits <= 0) unprovenReasons.push("no_common_hits");
      const proven = unprovenReasons.length === 0;
      const ratiosOk = collisionRatioWithin(mismatchRatio, applicable.mismatch, threshold) &&
        collisionRatioWithin(holeFalseHitRatio, applicable.hole_false_hit, threshold) &&
        collisionRatioWithin(solidMissRatio, applicable.solid_miss, threshold) &&
        collisionRatioWithin(depthMismatchRatio, applicable.depth_mismatch, threshold);
      collisionHit = {
        method: "axis_ray_triangle_hit_comparison",
        promise: COLLISION_PROMISE,
        grid_resolution: COLLISION_RAY_GRID,
        axes: ["X", "Y", "Z"],
        tolerance_ratio: threshold,
        depth_tolerance_basis: "max_surface_error_ratio times each part's own diagonal",
        parts: hitParts,
        totals: {
          rays: totalRays,
          source_hits: totalSourceHits,
          artifact_hits: totalArtifactHits,
          solid_rays: totalSourceHits,
          hole_rays: totalHoleRays,
          common_hits: totalCommonHits,
          solid_misses: totalSolidMisses,
          hole_false_hits: totalHoleFalseHits,
          depth_mismatches: totalDepthMismatches,
        },
        denominators: {
          mismatch: totalRays,
          hole_false_hit: totalHoleRays,
          solid_miss: totalSourceHits,
          depth_mismatch: totalCommonHits,
        },
        mismatch_denominator: totalRays,
        hole_false_hit_denominator: totalHoleRays,
        solid_miss_denominator: totalSourceHits,
        depth_mismatch_denominator: totalCommonHits,
        mismatch_ratio: mismatchRatio,
        hole_false_hit_ratio: holeFalseHitRatio,
        solid_miss_ratio: solidMissRatio,
        depth_mismatch_ratio: depthMismatchRatio,
        applicable: applicable,
        proven: proven,
        proof_status: proven ? "proven" : unprovenReasons[0],
        unproven_reasons: unprovenReasons,
        passed: hitPassed && proven && ratiosOk,
        notes: "Per-part ray hit/miss comparison separate from part coverage; static simplified triangle mesh candidate only, no solid/watertight/convex/rigid-body promise. Ratios use class denominators; null means that class has no samples, and collision is unproven without solid rays and common hits.",
      };
      collisionHitOk = collisionHit.passed;
    }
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
      material_pbr_preserved: materialPbrPreserved,
      material_assignments_preserved: materialAssignmentsPreserved,
      uv_bindings_preserved: uvBindingsPreserved,
      image_links_preserved: imageLinksPreserved,
      images_preserved: imagesPreserved,
      triangle_reduction: triangleReduction,
      no_part_increase: noPartIncrease,
      bounds_within_tolerance: boundsOk,
      surface_error_within_tolerance: surfaceOk,
      geometry_changed: geometryChanged,
      alignment: boundsOk,
      part_coverage: mapping.length === source.parts.length &&
        mapping.every((item) => item.source_id === item.output_id && item.source_type === item.output_type),
      collision_hit_checks: collisionHitOk,
      complexity: triangleReduction,
      not_duplicate_of_base_glb: triangleReduction && geometryChanged,
    };
    checks.all_ok = Object.keys(checks).every((key) =>
      checks[key] === true || (key === "collision_hit_checks" && checks[key] === null));

    if (!boundsOk) {
      for (const entry of reduced) removeObjectAndOwnedMesh(entry.workOb, entry.workMesh, false);
      return failure("BOUNDS_MISALIGNED",
        "derived geometry bounds exceed the configured tolerance",
        "Raise ratio, lower min_part_triangles constraints or raise max_bounds_error_ratio after reviewing the geometry",
        {
          kind: params.kind,
          max_bounds_delta_m: maxBoundsDelta,
          max_part_bounds_delta_m: maxPartBoundsDelta,
          max_global_bounds_delta_m: globalBoundsDelta,
          tolerance_m: boundsToleranceM,
          tolerance_ratio: parameterValues.max_bounds_error_ratio,
          diagonal_m: diagonal,
          scene_within_tolerance: sceneBoundsWithin,
          parts_within_tolerance: partsOwnBoundsOk,
          max_part_error_ratio: maxPartBoundsOwnRatio,
          failing_parts: boundsFailingParts,
        });
    }
    if (!surfaceOk) {
      for (const entry of reduced) removeObjectAndOwnedMesh(entry.workOb, entry.workMesh, false);
      return failure("SURFACE_ERROR_EXCEEDED",
        "derived geometry surface error exceeds the configured tolerance",
        "Use a higher ratio or disable preservation constraints that prevent collapse; review the measured error and per-part own tolerances",
        {
          kind: params.kind,
          max_surface_error_m: surfaceMaxM,
          tolerance_m: surfaceToleranceM,
          tolerance_ratio: parameterValues.max_surface_error_ratio,
          diagonal_m: diagonal,
          scene_within_tolerance: sceneSurfaceWithin,
          parts_within_tolerance: partsOwnSurfaceOk,
          max_part_error_ratio: maxPartSurfaceOwnRatio,
          failing_parts: surfaceFailingParts,
        });
    }
    if (params.kind === "collision" && !collisionHitOk) {
      for (const entry of reduced) removeObjectAndOwnedMesh(entry.workOb, entry.workMesh, false);
      return failure("COLLISION_HIT_CHECK_FAILED",
        "collision hit/miss check failed against source ray occupancy",
        "Use a higher ratio or review the failing part's hole/solid ray controls; never treat part coverage alone as collision hit fidelity",
        { kind: params.kind, collision_hit: collisionHit });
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
      materials_detail: artifactBase.materials_detail,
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
      collision_scope: params.kind === "collision" ? collisionScope() : null,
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
          max_part_error_ratio: maxPartBoundsOwnRatio,
          tolerance_ratio: parameterValues.max_bounds_error_ratio,
          tolerance_m: clean(boundsToleranceM),
          tolerance_basis: "scene diagonal for global bounds plus each mesh part's own bounding-box diagonal for per-part bounds",
          own_part_tolerances_enforced: true,
          diagonal_m: diagonal,
          scene_within_tolerance: sceneBoundsWithin,
          parts_within_tolerance: partsOwnBoundsOk,
          within_tolerance: boundsOk,
        },
        collision_hit: collisionHit,
        image_fidelity: imageFidelityReport(imagesPreserved),
        material_readback: {
          checked: true,
          material_names_preserved: materialNamesPreserved,
          material_pbr_preserved: materialPbrPreserved,
          material_assignments_preserved: materialAssignmentsPreserved,
          uv_bindings_preserved: uvBindingsPreserved,
          image_links_preserved: imageLinksPreserved,
          issues: materialDetailCompare.issues,
          note: "Source geometry to derived geometry changes triangle geometry keys, so UV and material assignment bindings are recorded on the artifact and verify must match the reopened artifact readback against these derived bindings.",
        },
        surface: {
          method: "bidirectional_surface_samples_to_surface",
          sample_method: "deterministic_vertices_plus_four_interior_barycentric_samples_per_triangle",
          distance_source: "ba.bulk.mesh_distance",
          units: "meters",
          includes_triangle_interiors: true,
          barycentric_interior_samples_per_triangle: 4,
          directions: {
            source_to_artifact: {
              max_error_m: clean(maxSourceToArtifact),
              rms_error_m: totalSourceToArtifactSamples > 0
                ? clean(Math.sqrt(totalSourceToArtifactSq / totalSourceToArtifactSamples)) : 0,
              samples: totalSourceToArtifactSamples,
              vertex_samples: totalSourceVertexSamples,
              interior_samples: totalSourceInteriorSamples,
            },
            artifact_to_source: {
              max_error_m: clean(maxArtifactToSource),
              rms_error_m: totalArtifactToSourceSamples > 0
                ? clean(Math.sqrt(totalArtifactToSourceSq / totalArtifactToSourceSamples)) : 0,
              samples: totalArtifactToSourceSamples,
              vertex_samples: totalArtifactVertexSamples,
              interior_samples: totalArtifactInteriorSamples,
            },
          },
          sample_count: totalSurfaceSamples,
          vertex_samples: totalSourceVertexSamples + totalArtifactVertexSamples,
          interior_samples: totalSourceInteriorSamples + totalArtifactInteriorSamples,
          max_error_m: surfaceMaxM,
          rms_error_m: surfaceRmsM,
          error_ratio: surfaceErrorRatio,
          max_part_error_ratio: maxPartSurfaceOwnRatio,
          tolerance_ratio: parameterValues.max_surface_error_ratio,
          tolerance_m: clean(surfaceToleranceM),
          tolerance_basis: "scene diagonal for global bounds plus each mesh part's own bounding-box diagonal for per-part surface error",
          own_part_tolerances_enforced: true,
          diagonal_m: diagonal,
          scene_within_tolerance: sceneSurfaceWithin,
          parts_within_tolerance: partsOwnSurfaceOk,
          within_tolerance: surfaceOk,
          sampling_note: "Deterministic vertex plus four interior barycentric samples per triangle in both directions against the opposite surface; a sampled measurement, not a continuous Hausdorff proof.",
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
    if (!finiteNumber(p.max_collision_hit_mismatch_ratio) || p.max_collision_hit_mismatch_ratio < 0 ||
        p.max_collision_hit_mismatch_ratio > 1) {
      fail("expected.parameters.max_collision_hit_mismatch_ratio is invalid");
    }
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
      if (expected.measurements.bounds.own_part_tolerances_enforced !== true ||
          expected.measurements.bounds.scene_within_tolerance !== true ||
          expected.measurements.bounds.parts_within_tolerance !== true) {
        fail("expected bounds measurement does not enforce own-part and scene tolerances");
      }
      if (expected.measurements.surface.within_tolerance !== true) fail("expected surface measurement is not within tolerance");
      if (expected.measurements.surface.method !== "bidirectional_surface_samples_to_surface" ||
          expected.measurements.surface.includes_triangle_interiors !== true ||
          expected.measurements.surface.barycentric_interior_samples_per_triangle !== 4 ||
          !isObject(expected.measurements.surface.directions) ||
          !isObject(expected.measurements.surface.directions.source_to_artifact) ||
          !isObject(expected.measurements.surface.directions.artifact_to_source) ||
          expected.measurements.surface.own_part_tolerances_enforced !== true ||
          expected.measurements.surface.scene_within_tolerance !== true ||
          expected.measurements.surface.parts_within_tolerance !== true) {
        fail("expected surface measurement must be bidirectional with triangle-interior sampling and own-part tolerances");
      }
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
        if (!finiteNumber(expected.measurements.bounds.max_part_error_ratio) ||
            expected.measurements.bounds.max_part_error_ratio > p.max_bounds_error_ratio + 1e-12) {
          fail("expected per-part bounds error exceeds expected tolerance");
        }
        const tolS = p.max_surface_error_ratio * source.diagonal_m;
        if (expected.measurements.surface.max_error_m > tolS + 1e-12) {
          fail("expected surface error exceeds expected tolerance");
        }
        if (!finiteNumber(expected.measurements.surface.max_part_error_ratio) ||
            expected.measurements.surface.max_part_error_ratio > p.max_surface_error_ratio + 1e-12) {
          fail("expected per-part surface error exceeds expected tolerance");
        }
      }
    }
    if (kind === "collision") {
      if (!isObject(expected.collision_scope) || expected.collision_scope.promise !== COLLISION_PROMISE ||
          expected.collision_scope.solid_body !== false ||
          expected.collision_scope.watertight_required !== false ||
          expected.collision_scope.convex_required !== false ||
          expected.collision_scope.rigid_body_physics !== false) {
        fail("expected.collision_scope must state the static simplified triangle mesh promise only");
      }
      const hit = expected.measurements && expected.measurements.collision_hit;
      if (!isObject(hit) || hit.method !== "axis_ray_triangle_hit_comparison" ||
          hit.promise !== COLLISION_PROMISE || hit.grid_resolution !== COLLISION_RAY_GRID ||
          hit.passed !== true || !Array.isArray(hit.parts) || !isObject(hit.totals)) {
        fail("expected.measurements.collision_hit is missing or not passed");
      } else if (isObject(p)) {
        if (hit.tolerance_ratio !== p.max_collision_hit_mismatch_ratio) {
          fail("expected collision_hit tolerance does not match parameters");
        }
        const threshold = p.max_collision_hit_mismatch_ratio;
        const meshSourceIds = source.parts.filter((part) => part.type === "MESH").map((part) => part.id);
        const seenHitIds = new Set();
        const totals = {
          rays: 0, source_hits: 0, artifact_hits: 0, solid_rays: 0, hole_rays: 0,
          common_hits: 0, solid_misses: 0, hole_false_hits: 0, depth_mismatches: 0,
        };
        for (const hitPart of hit.parts) {
          if (!isObject(hitPart) || typeof hitPart.source_id !== "string" ||
              typeof hitPart.source_occupancy_fingerprint !== "string" ||
              typeof hitPart.artifact_occupancy_fingerprint !== "string" ||
              hitPart.passed !== true) {
            fail("expected collision_hit part entry is invalid for " + (isObject(hitPart) ? String(hitPart.source_id) : "?"));
            continue;
          }
          if (seenHitIds.has(hitPart.source_id)) fail("expected collision_hit has duplicate part " + hitPart.source_id);
          seenHitIds.add(hitPart.source_id);
          const countCheck = collisionPartCountCheck(hitPart, threshold, "hit part " + hitPart.source_id, false);
          for (const message of countCheck.errors) fail("expected " + message);
          if (!countCheck.computedPass) {
            fail("expected collision_hit part " + hitPart.source_id + " counts are unproven or exceed tolerance");
          }
          if (hitPart.proof_status !== undefined && hitPart.proof_status !== "proven") {
            fail("expected collision_hit part " + hitPart.source_id + " must be proven");
          }
          if (hitPart.hole_false_hit_ratio === null && hitPart.hole_rays !== 0) {
            fail("expected collision_hit part " + hitPart.source_id + " null hole ratio requires zero hole_rays");
          }
          if (hitPart.depth_mismatch_ratio === null && hitPart.common_hits !== 0) {
            fail("expected collision_hit part " + hitPart.source_id + " null depth ratio requires zero common_hits");
          }
          for (const field of ["rays", "source_hits", "artifact_hits", "solid_rays", "hole_rays",
            "common_hits", "solid_misses", "hole_false_hits", "depth_mismatches"]) {
            totals[field] += hitPart[field];
          }
        }
        if (seenHitIds.size !== meshSourceIds.length ||
            !meshSourceIds.every((id) => seenHitIds.has(id))) {
          fail("expected collision_hit parts must cover every source MESH part exactly once");
        }
        for (const field of Object.keys(totals)) {
          if (hit.totals[field] !== totals[field]) {
            fail("expected collision_hit totals." + field + " must equal the sum of part counts");
          }
        }
        const expectedDenominators = {
          mismatch: totals.rays,
          hole_false_hit: totals.hole_rays,
          solid_miss: totals.solid_rays,
          depth_mismatch: totals.common_hits,
        };
        if (!isObject(hit.denominators)) {
          fail("expected collision_hit.denominators is missing");
        } else {
          for (const key of Object.keys(expectedDenominators)) {
            if (hit.denominators[key] !== expectedDenominators[key]) {
              fail("expected collision_hit.denominators." + key + " is inconsistent with totals");
            }
          }
        }
        const summaryEntry = {
          rays: totals.rays,
          source_hits: totals.source_hits,
          artifact_hits: totals.artifact_hits,
          solid_rays: totals.solid_rays,
          hole_rays: totals.hole_rays,
          common_hits: totals.common_hits,
          solid_misses: totals.solid_misses,
          hole_false_hits: totals.hole_false_hits,
          depth_mismatches: totals.depth_mismatches,
          mismatch_denominator: hit.mismatch_denominator,
          hole_false_hit_denominator: hit.hole_false_hit_denominator,
          solid_miss_denominator: hit.solid_miss_denominator,
          depth_mismatch_denominator: hit.depth_mismatch_denominator,
          mismatch_ratio: hit.mismatch_ratio,
          hole_false_hit_ratio: hit.hole_false_hit_ratio,
          solid_miss_ratio: hit.solid_miss_ratio,
          depth_mismatch_ratio: hit.depth_mismatch_ratio,
          applicable: hit.applicable,
          proven: hit.proven,
          passed: hit.passed,
        };
        const summaryCheck = collisionPartCountCheck(summaryEntry, threshold, "hit summary", true);
        for (const message of summaryCheck.errors) fail("expected " + message);
        if (!summaryCheck.computedPass || hit.passed !== true) {
          fail("expected collision_hit summary counts are unproven or exceed tolerance");
        }
        if (hit.proof_status !== undefined && hit.proof_status !== "proven") {
          fail("expected collision_hit summary must be proven");
        }
        for (const field of ["mismatch_denominator", "hole_false_hit_denominator",
          "solid_miss_denominator", "depth_mismatch_denominator"]) {
          if (hit[field] !== expectedDenominators[field.replace("_denominator", "")]) {
            fail("expected collision_hit." + field + " is inconsistent with totals");
          }
        }
      }
    } else {
      if (expected.collision_scope !== null && expected.collision_scope !== undefined) {
        fail("expected.collision_scope must be null for kind lod");
      }
      if (expected.measurements && expected.measurements.collision_hit !== null &&
          expected.measurements.collision_hit !== undefined) {
        fail("expected.measurements.collision_hit must be null for kind lod");
      }
    }
    if (!isObject(expected.checks) || expected.checks.all_ok !== true) {
      fail("expected.checks.all_ok must be true");
    } else {
      for (const key of ["supported_content", "non_empty", "part_mapping_complete", "triangle_reduction",
        "bounds_within_tolerance", "surface_error_within_tolerance", "part_coverage"]) {
        if (expected.checks[key] !== true) fail("expected.checks." + key + " must be true");
      }
      if (kind === "collision") {
        if (expected.checks.collision_hit_checks !== true) fail("expected.checks.collision_hit_checks must be true for collision");
      } else if (expected.checks.collision_hit_checks !== null) {
        fail("expected.checks.collision_hit_checks must be null for kind lod");
      }
      for (const key of ["hierarchy_preserved", "materials_preserved", "material_pbr_preserved",
        "material_assignments_preserved", "uv_bindings_preserved", "image_links_preserved",
        "images_preserved"]) {
        if (expected.checks[key] !== true) fail("expected.checks." + key + " must be true");
      }
    }
    if (!Array.isArray(source.materials_detail) || !Array.isArray(artifact.materials_detail)) {
      fail("expected source/artifact materials_detail are missing");
    } else {
      for (const detail of source.materials_detail.concat(artifact.materials_detail)) {
        if (!isObject(detail) || typeof detail.name !== "string" ||
            !Array.isArray(detail.image_links) ||
            (detail.pbr !== null && !isObject(detail.pbr))) {
          fail("expected materials_detail entry is invalid");
        }
      }
      if (!compareMaterialDetails(source.materials_detail, artifact.materials_detail).preserved) {
        fail("expected artifact materials_detail differs from source");
      }
    }
    if (!Array.isArray(source.images) || !Array.isArray(artifact.images) ||
        !sameImageInventory(source.images, artifact.images)) {
      fail("expected source/artifact image inventory must match");
    }
    if (!isObject(expected.measurements.image_fidelity) ||
        expected.measurements.image_fidelity.inventory_checked !== true ||
        expected.measurements.image_fidelity.decoded_pixels_checked !== false ||
        expected.measurements.image_fidelity.decoded_pixels_verified !== false ||
        expected.measurements.image_fidelity.decoded_pixels_status !== "not_verified_by_script") {
      fail("expected.measurements.image_fidelity must distinguish inventory from unverified decoded pixels");
    }
    if (!isObject(expected.measurements.material_readback) ||
        expected.measurements.material_readback.checked !== true ||
        expected.measurements.material_readback.material_pbr_preserved !== true ||
        expected.measurements.material_readback.material_assignments_preserved !== true ||
        expected.measurements.material_readback.uv_bindings_preserved !== true ||
        expected.measurements.material_readback.image_links_preserved !== true) {
      fail("expected.measurements.material_readback must record preserved PBR, assignments, UV bindings and image links");
    }
    const sourceById = new Map();
    for (const part of source.parts) {
      if (!isObject(part) || typeof part.id !== "string" || part.id.length === 0) {
        fail("expected source part has no id");
        continue;
      }
      if (sourceById.has(part.id)) fail("expected source has duplicate part id " + part.id);
      if (part.type === "MESH") {
        if (!finiteNumber(part.diagonal_m) || !(part.diagonal_m > 0)) {
          fail("expected source mesh part " + part.id + " has invalid diagonal_m");
        }
        if (!Array.isArray(part.material_slots) || !Array.isArray(part.material_face_counts) ||
            typeof part.material_assignment_fingerprint !== "string" || part.material_assignment_fingerprint.length === 0 ||
            !Array.isArray(part.uv_bindings) || !Array.isArray(part.uv_layers) ||
            typeof part.uv_binding_fingerprint !== "string") {
          fail("expected source mesh part " + part.id + " has invalid material/UV readback fields");
        }
      } else {
        if (part.diagonal_m !== 0) fail("expected source empty part " + part.id + " must have diagonal_m 0");
        if (!Array.isArray(part.material_slots) || !Array.isArray(part.uv_bindings)) {
          fail("expected source empty part " + part.id + " has invalid material/UV fields");
        }
      }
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
        if (!finiteNumber(part.diagonal_m) || !(part.diagonal_m > 0)) {
          fail("expected artifact mesh part " + part.id + " has invalid diagonal_m");
        }
        if (!Array.isArray(part.material_slots) || !Array.isArray(part.material_face_counts) ||
            typeof part.material_assignment_fingerprint !== "string" || part.material_assignment_fingerprint.length === 0 ||
            !Array.isArray(part.uv_bindings) || !Array.isArray(part.uv_layers) ||
            typeof part.uv_binding_fingerprint !== "string" ||
            !part.uv_bindings.every((layer) => isObject(layer) && typeof layer.name === "string" &&
              typeof layer.fingerprint === "string")) {
          fail("expected artifact mesh part " + part.id + " has invalid material/UV readback fields");
        }
      } else {
        if (part.diagonal_m !== 0) fail("expected artifact empty part " + part.id + " must have diagonal_m 0");
        if (!Array.isArray(part.material_slots) || !Array.isArray(part.uv_bindings)) {
          fail("expected artifact empty part " + part.id + " has invalid material/UV fields");
        }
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
      const sourcePart = sourceById.get(entry.source_id);
      if (sourcePart && sourcePart.type === "MESH" && isObject(p)) {
        if (!finiteNumber(entry.source_diagonal_m) || !(entry.source_diagonal_m > 0) ||
            !finiteNumber(entry.bounds_tolerance_m) || !finiteNumber(entry.bounds_error_ratio) ||
            entry.bounds_within_tolerance !== true) {
          fail("expected.part_mapping has invalid per-part bounds tolerance fields for " + entry.source_id);
        } else {
          const tol = p.max_bounds_error_ratio * sourcePart.diagonal_m;
          if (Math.abs(entry.bounds_tolerance_m - tol) > Math.max(1e-12, tol * 1e-9) ||
              Math.abs(entry.source_diagonal_m - sourcePart.diagonal_m) > Math.max(1e-12, sourcePart.diagonal_m * 1e-9) ||
              !finiteNumber(entry.bounds_delta_m) || entry.bounds_delta_m > tol + 1e-12 ||
              entry.bounds_error_ratio > p.max_bounds_error_ratio + 1e-12) {
            fail("expected.part_mapping bounds tolerance is inconsistent or exceeded for " + entry.source_id);
          }
        }
        const surfaceTol = p.max_surface_error_ratio * sourcePart.diagonal_m;
        if (!finiteNumber(entry.surface_error_m) || !finiteNumber(entry.surface_error_ratio) ||
            !finiteNumber(entry.surface_tolerance_m) || entry.surface_within_tolerance !== true ||
            !isObject(entry.surface_samples) || entry.surface_samples.includes_triangle_interiors !== true ||
            !isObject(entry.surface_samples.source_to_artifact) ||
            !isObject(entry.surface_samples.artifact_to_source)) {
          fail("expected.part_mapping has invalid per-part surface tolerance fields for " + entry.source_id);
        } else if (Math.abs(entry.surface_tolerance_m - surfaceTol) > Math.max(1e-12, surfaceTol * 1e-9) ||
            entry.surface_error_m > surfaceTol + 1e-12 ||
            entry.surface_error_ratio > p.max_surface_error_ratio + 1e-12 ||
            entry.surface_samples.source_to_artifact.max_error_m > entry.surface_error_m + 1e-12 ||
            entry.surface_samples.artifact_to_source.max_error_m > entry.surface_error_m + 1e-12) {
          fail("expected.part_mapping surface tolerance is inconsistent or exceeded for " + entry.source_id);
        }
        if (!Array.isArray(entry.material_slots_before) || !Array.isArray(entry.material_slots_after) ||
            !Array.isArray(entry.uv_layers_before) || !Array.isArray(entry.uv_layers_after) ||
            !Array.isArray(entry.uv_bindings_after) ||
            typeof entry.material_assignment_fingerprint_after !== "string" ||
            entry.material_assignment_fingerprint_after.length === 0 ||
            typeof entry.uv_binding_fingerprint_after !== "string" ||
            entry.uv_bindings_after.length !== entry.uv_layers_after.length) {
          fail("expected.part_mapping has invalid material/UV binding fields for " + entry.source_id);
        }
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
  const expected = params.expected;
  if (params.kind === "lod" && expected.level >= 2 && params.previous_triangles === null) {
    return failure("MISSING_PREVIOUS_LOD",
      "LOD level " + expected.level + " verification requires previous_triangles from the real previous artifact",
      "Pass previous_triangles measured by the delivery layer from the real previous LOD file; missing predecessor fails",
      { kind: params.kind, level: expected.level, missing: "previous_triangles" });
  }
  const info = await ba.session.info();
  const tool = toolVersions(info);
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
  let materialNamesPreserved = true;
  let materialPbrPreserved = true;
  let materialAssignmentPreserved = true;
  let uvBindingsPreserved = true;
  let imageLinksPreserved = true;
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
        materialNamesPreserved = false;
        failures.push({
          code: "MATERIAL_LOSS",
          message: "material slots changed on part " + JSON.stringify(sourcePart.name),
          details: { part: sourcePart.id, expected: sourcePart.materials, actual: actualPart.materials },
        });
      }
      if (!sameList(sourcePart.material_slots, actualPart.material_slots) ||
          !sameList(expectedPart.material_slots, actualPart.material_slots) ||
          actualPart.material_assignment_fingerprint !== expectedPart.material_assignment_fingerprint) {
        materialAssignmentPreserved = false;
        failures.push({
          code: "MATERIAL_ASSIGNMENT_MISMATCH",
          message: "material assignment readback differs on part " + JSON.stringify(sourcePart.name),
          details: {
            part: sourcePart.id,
            source_material_slots: sourcePart.material_slots,
            expected_material_slots: expectedPart.material_slots,
            actual_material_slots: actualPart.material_slots,
            expected_assignment_fingerprint: expectedPart.material_assignment_fingerprint,
            actual_assignment_fingerprint: actualPart.material_assignment_fingerprint,
          },
        });
      }
      if (!sameList(sourcePart.uv_layers, actualPart.uv_layers) ||
          !sameList(expectedPart.uv_layers, actualPart.uv_layers) ||
          actualPart.uv_binding_fingerprint !== expectedPart.uv_binding_fingerprint ||
          !sameUvBindings(expectedPart.uv_bindings, actualPart.uv_bindings)) {
        uvBindingsPreserved = false;
        failures.push({
          code: "UV_BINDING_MISMATCH",
          message: "UV binding readback differs on part " + JSON.stringify(sourcePart.name),
          details: {
            part: sourcePart.id,
            source_uv_layers: sourcePart.uv_layers,
            expected_uv_layers: expectedPart.uv_layers,
            actual_uv_layers: actualPart.uv_layers,
            expected_uv_binding_fingerprint: expectedPart.uv_binding_fingerprint,
            actual_uv_binding_fingerprint: actualPart.uv_binding_fingerprint,
            expected_uv_bindings: expectedPart.uv_bindings,
            actual_uv_bindings: actualPart.uv_bindings,
          },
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
  let partsOwnBoundsOk = true;
  let maxPartOwnBoundsRatio = 0;
  const boundsFailingParts = [];
  for (const sourcePart of source.parts) {
    if (sourcePart.type !== "MESH") continue;
    const actualPart = actualById.get(sourcePart.id) || actualByName.get(sourcePart.name);
    if (!actualPart || !actualPart.bounds || !sourcePart.bounds) continue;
    const partDelta = boundsDelta(sourcePart.bounds, actualPart.bounds);
    const sourceDiagonal = finiteNumber(sourcePart.diagonal_m) && sourcePart.diagonal_m > 0
      ? sourcePart.diagonal_m : partDiagonalFromBounds(sourcePart.bounds);
    const partTol = expected.parameters.max_bounds_error_ratio * sourceDiagonal;
    const partRatio = sourceDiagonal > 0 ? partDelta / sourceDiagonal : 0;
    if (partRatio > maxPartOwnBoundsRatio) maxPartOwnBoundsRatio = partRatio;
    if (!(sourceDiagonal > 0 ? partDelta <= partTol + 1e-12 : partDelta === 0)) {
      partsOwnBoundsOk = false;
      boundsFailingParts.push({
        source_id: sourcePart.id,
        name: sourcePart.name,
        diagonal_m: clean(sourceDiagonal),
        bounds_delta_m: partDelta,
        bounds_tolerance_m: clean(partTol),
        bounds_error_ratio: clean(partRatio),
      });
    }
  }
  const sceneBoundsWithin = globalBoundsDelta <= boundsToleranceM + 1e-12;
  const boundsOk = sceneBoundsWithin && partsOwnBoundsOk;
  if (!boundsOk) {
    failures.push({
      code: "BOUNDS_MISALIGNED",
      message: "artifact bounds deviate from source beyond tolerance",
      details: { max_delta_m: maxBoundsDelta, max_global_delta_m: globalBoundsDelta,
        max_part_delta_m: maxPartBoundsDelta, tolerance_m: boundsToleranceM,
        tolerance_ratio: expected.parameters.max_bounds_error_ratio,
        scene_within_tolerance: sceneBoundsWithin, parts_within_tolerance: partsOwnBoundsOk,
        max_part_error_ratio: clean(maxPartOwnBoundsRatio), failing_parts: boundsFailingParts },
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
    materialNamesPreserved = false;
    failures.push({
      code: "MATERIAL_LOSS",
      message: "artifact material inventory differs from source",
      details: { expected: source.materials, actual: actual.materials },
    });
  }
  const materialDetailCompare = compareMaterialDetails(source.materials_detail, actual.materials_detail);
  if (!materialDetailCompare.names_preserved) {
    materialNamesPreserved = false;
    failures.push({
      code: "MATERIAL_LOSS",
      message: "artifact material PBR material list differs from source",
      details: { issues: materialDetailCompare.issues },
    });
  }
  materialPbrPreserved = materialDetailCompare.pbr_preserved;
  imageLinksPreserved = materialDetailCompare.image_links_preserved;
  if (!materialPbrPreserved) {
    failures.push({
      code: "MATERIAL_PBR_MISMATCH",
      message: "artifact material PBR values differ from source",
      details: {
        issues: materialDetailCompare.issues.filter((issue) =>
          issue.kind === "pbr_value" || issue.kind === "pbr_presence"),
        expected_materials_detail: source.materials_detail,
        actual_materials_detail: actual.materials_detail,
      },
    });
  }
  if (!imageLinksPreserved) {
    failures.push({
      code: "MATERIAL_LINK_MISMATCH",
      message: "artifact material image links differ from source",
      details: {
        issues: materialDetailCompare.issues.filter((issue) => issue.kind === "image_links"),
        expected_materials_detail: source.materials_detail,
        actual_materials_detail: actual.materials_detail,
      },
    });
  }
  materialsPreserved = materialsPreserved && materialNamesPreserved && materialPbrPreserved &&
    materialAssignmentPreserved && uvBindingsPreserved && imageLinksPreserved && imagesPreserved;
  if (!actualScene.summary.bounds || actual.surface_area_m2 <= 0 ||
      actual.degenerate_triangles === actual.triangles) {
    failures.push({
      code: "EMPTY_MESH",
      message: "artifact has no non-degenerate surface",
      details: { triangles: actual.triangles, surface_area_m2: actual.surface_area_m2 },
    });
  }
  let chainOk = null;
  let chainReport = null;
  if (params.kind === "lod") {
    const baselineTriangles = sourceTriangles;
    if (expected.level === 1) {
      const prior = params.previous_triangles === null ? baselineTriangles : params.previous_triangles;
      if (prior !== baselineTriangles) {
        chainOk = false;
        failures.push({
          code: "CHAIN_NOT_DECREASING",
          message: "LOD1 previous_triangles must match the LOD0 source baseline " + baselineTriangles,
          details: { level: 1, previous_triangles: prior, baseline_triangles: baselineTriangles },
        });
      } else {
        chainOk = actualTriangles < prior;
        if (!chainOk) {
          failures.push({
            code: "CHAIN_NOT_DECREASING",
            message: "artifact triangles " + actualTriangles + " are not below LOD0 baseline " + prior,
            details: { level: 1, previous_triangles: prior, actual_triangles: actualTriangles },
          });
        }
      }
      chainReport = {
        baseline_triangles: baselineTriangles,
        previous_triangles: prior,
        previous_source: params.previous_triangles === null ? "expected_source_baseline" : "caller_supplied_previous",
        artifact_triangles: actualTriangles,
        decreasing: chainOk,
      };
    } else {
      const prior = params.previous_triangles;
      if (!(prior < baselineTriangles)) {
        chainOk = false;
        failures.push({
          code: "CHAIN_NOT_DECREASING",
          message: "previous_triangles " + prior + " must be strictly below the LOD0 baseline " + baselineTriangles,
          details: { level: expected.level, previous_triangles: prior, baseline_triangles: baselineTriangles },
        });
      } else {
        chainOk = actualTriangles < prior;
        if (!chainOk) {
          failures.push({
            code: "CHAIN_NOT_DECREASING",
            message: "artifact triangles " + actualTriangles + " are not below previous LOD " + prior,
            details: { level: expected.level, previous_triangles: prior, actual_triangles: actualTriangles },
          });
        }
      }
      chainReport = {
        baseline_triangles: baselineTriangles,
        previous_triangles: prior,
        previous_source: "caller_supplied_real_previous_artifact",
        artifact_triangles: actualTriangles,
        decreasing: chainOk,
      };
    }
  }
  let expectedSurfaceOk = expected.measurements.surface.within_tolerance === true &&
    expected.measurements.surface.method === "bidirectional_surface_samples_to_surface" &&
    expected.measurements.surface.includes_triangle_interiors === true &&
    expected.measurements.surface.max_error_m <= expected.parameters.max_surface_error_ratio * diagonal + 1e-12 &&
    isObject(expected.measurements.surface.directions) &&
    isObject(expected.measurements.surface.directions.source_to_artifact) &&
    isObject(expected.measurements.surface.directions.artifact_to_source);
  let partsExpectedSurfaceOk = true;
  let maxExpectedPartSurfaceRatio = 0;
  const surfaceFailingParts = [];
  for (const sourcePart of source.parts) {
    if (sourcePart.type !== "MESH") continue;
    const mapping = expectedMappingById.get(sourcePart.id);
    if (!mapping) {
      partsExpectedSurfaceOk = false;
      continue;
    }
    const sourceDiagonal = finiteNumber(sourcePart.diagonal_m) && sourcePart.diagonal_m > 0
      ? sourcePart.diagonal_m : partDiagonalFromBounds(sourcePart.bounds);
    const partTol = expected.parameters.max_surface_error_ratio * sourceDiagonal;
    const partError = mapping.surface_error_m;
    const partRatio = sourceDiagonal > 0 && finiteNumber(partError) ? partError / sourceDiagonal : Infinity;
    if (partRatio > maxExpectedPartSurfaceRatio) maxExpectedPartSurfaceRatio = partRatio;
    const ok = mapping.surface_within_tolerance === true &&
      finiteNumber(partError) && partError <= partTol + 1e-12 &&
      finiteNumber(mapping.surface_error_ratio) &&
      mapping.surface_error_ratio <= expected.parameters.max_surface_error_ratio + 1e-12 &&
      isObject(mapping.surface_samples) &&
      mapping.surface_samples.includes_triangle_interiors === true &&
      isObject(mapping.surface_samples.source_to_artifact) &&
      isObject(mapping.surface_samples.artifact_to_source);
    if (!ok) {
      partsExpectedSurfaceOk = false;
      surfaceFailingParts.push({
        source_id: sourcePart.id,
        name: sourcePart.name,
        diagonal_m: clean(sourceDiagonal),
        surface_error_m: mapping.surface_error_m,
        surface_tolerance_m: clean(partTol),
        surface_error_ratio: mapping.surface_error_ratio,
      });
    }
  }
  expectedSurfaceOk = expectedSurfaceOk && partsExpectedSurfaceOk;
  if (!expectedSurfaceOk) {
    failures.push({
      code: "SURFACE_ERROR_EXCEEDED",
      message: "expected measurement surface error exceeds tolerance or is not marked within tolerance",
      details: {
        surface: expected.measurements.surface,
        parts_within_tolerance: partsExpectedSurfaceOk,
        max_part_error_ratio: clean(maxExpectedPartSurfaceRatio),
        failing_parts: surfaceFailingParts,
      },
    });
  }
  let collisionHitChecks = null;
  let collisionHitReport = null;
  if (params.kind === "collision") {
    const expectedHit = expected.measurements.collision_hit;
    const expectedHitParts = new Map();
    for (const part of expectedHit.parts) expectedHitParts.set(part.source_id, part);
    const actualHitParts = [];
    let occupancyMatch = true;
    let countMatch = true;
    let summaryPassed = expectedHit.passed === true &&
      expectedHit.tolerance_ratio === expected.parameters.max_collision_hit_mismatch_ratio;
    const summaryTotals = {
      rays: 0, source_hits: 0, artifact_hits: 0, solid_rays: 0, hole_rays: 0,
      common_hits: 0, solid_misses: 0, hole_false_hits: 0, depth_mismatches: 0,
    };
    let actualArtifactHitsTotal = 0;
    for (const sourcePart of source.parts) {
      if (sourcePart.type !== "MESH") continue;
      const actualMeshData = actualScene.meshData.get(sourcePart.id);
      const actualMeasured = actualMeshData ? actualMeshData.measured : null;
      const expectedPartHit = expectedHitParts.get(sourcePart.id);
      if (!actualMeasured || !expectedPartHit) {
        occupancyMatch = false;
        countMatch = false;
        failures.push({
          code: "COLLISION_HIT_MISMATCH",
          message: "cannot recompute collision occupancy for part " + JSON.stringify(sourcePart.name),
          details: { part: sourcePart.id },
        });
        continue;
      }
      const occ = collisionOccupancy(sourcePart.bounds, actualMeasured, COLLISION_RAY_GRID);
      let actualArtifactHits = 0;
      for (let i = 0; i < occ.hits.length; i++) if (occ.hits[i] === 1) actualArtifactHits++;
      actualArtifactHitsTotal += actualArtifactHits;
      const fingerprintMatchPart = occ.fingerprint === expectedPartHit.artifact_occupancy_fingerprint;
      const artifactHitsMatch = actualArtifactHits === expectedPartHit.artifact_hits;
      const partCountCheck = collisionPartCountCheck(expectedPartHit,
        expected.parameters.max_collision_hit_mismatch_ratio, "hit part " + sourcePart.id, false);
      if (!fingerprintMatchPart) occupancyMatch = false;
      if (!artifactHitsMatch || !partCountCheck.computedPass || partCountCheck.errors.length > 0) {
        countMatch = false;
      }
      if (!fingerprintMatchPart || !artifactHitsMatch) {
        failures.push({
          code: "COLLISION_HIT_MISMATCH",
          message: "artifact collision ray occupancy or counts differ from the derived collision evidence for part " + JSON.stringify(sourcePart.name),
          details: {
            part: sourcePart.id,
            expected_artifact_occupancy_fingerprint: expectedPartHit.artifact_occupancy_fingerprint,
            actual_occupancy_fingerprint: occ.fingerprint,
            source_occupancy_fingerprint: expectedPartHit.source_occupancy_fingerprint,
            rays: expectedPartHit.rays,
            expected_artifact_hits: expectedPartHit.artifact_hits,
            actual_artifact_hits: actualArtifactHits,
            hole_false_hits: expectedPartHit.hole_false_hits,
            solid_misses: expectedPartHit.solid_misses,
            count_check_errors: partCountCheck.errors,
          },
        });
      }
      if (expectedPartHit.passed !== true) summaryPassed = false;
      for (const field of Object.keys(summaryTotals)) summaryTotals[field] += expectedPartHit[field];
      actualHitParts.push({
        source_id: sourcePart.id,
        output_id: expectedPartHit.output_id,
        name: sourcePart.name,
        rays: expectedPartHit.rays,
        expected_artifact_occupancy_fingerprint: expectedPartHit.artifact_occupancy_fingerprint,
        actual_occupancy_fingerprint: occ.fingerprint,
        occupancy_match: fingerprintMatchPart,
        expected_artifact_hits: expectedPartHit.artifact_hits,
        actual_artifact_hits: actualArtifactHits,
        artifact_hits_match: artifactHitsMatch,
        solid_rays: expectedPartHit.solid_rays,
        hole_rays: expectedPartHit.hole_rays,
        common_hits: expectedPartHit.common_hits,
        source_hits: expectedPartHit.source_hits,
        hole_false_hits: expectedPartHit.hole_false_hits,
        solid_misses: expectedPartHit.solid_misses,
        depth_mismatches: expectedPartHit.depth_mismatches,
        mismatch_ratio: expectedPartHit.mismatch_ratio,
        hole_false_hit_ratio: expectedPartHit.hole_false_hit_ratio,
        solid_miss_ratio: expectedPartHit.solid_miss_ratio,
        depth_mismatch_ratio: expectedPartHit.depth_mismatch_ratio,
        mismatch_denominator: expectedPartHit.mismatch_denominator,
        hole_false_hit_denominator: expectedPartHit.hole_false_hit_denominator,
        solid_miss_denominator: expectedPartHit.solid_miss_denominator,
        depth_mismatch_denominator: expectedPartHit.depth_mismatch_denominator,
        applicable: expectedPartHit.applicable,
        proven: expectedPartHit.proven,
        counts_recheck_passed: partCountCheck.computedPass && artifactHitsMatch,
        passed_in_derive: expectedPartHit.passed,
      });
    }
    const summaryEntry = {
      rays: summaryTotals.rays,
      source_hits: summaryTotals.source_hits,
      artifact_hits: summaryTotals.artifact_hits,
      solid_rays: summaryTotals.solid_rays,
      hole_rays: summaryTotals.hole_rays,
      common_hits: summaryTotals.common_hits,
      solid_misses: summaryTotals.solid_misses,
      hole_false_hits: summaryTotals.hole_false_hits,
      depth_mismatches: summaryTotals.depth_mismatches,
      mismatch_denominator: expectedHit.mismatch_denominator,
      hole_false_hit_denominator: expectedHit.hole_false_hit_denominator,
      solid_miss_denominator: expectedHit.solid_miss_denominator,
      depth_mismatch_denominator: expectedHit.depth_mismatch_denominator,
      mismatch_ratio: expectedHit.mismatch_ratio,
      hole_false_hit_ratio: expectedHit.hole_false_hit_ratio,
      solid_miss_ratio: expectedHit.solid_miss_ratio,
      depth_mismatch_ratio: expectedHit.depth_mismatch_ratio,
      applicable: expectedHit.applicable,
      proven: expectedHit.proven,
      passed: expectedHit.passed,
    };
    const summaryCountCheck = collisionPartCountCheck(summaryEntry,
      expected.parameters.max_collision_hit_mismatch_ratio, "hit summary", true);
    if (!summaryCountCheck.computedPass || summaryCountCheck.errors.length > 0 ||
        expectedHit.proven !== true || expectedHit.totals.artifact_hits !== actualArtifactHitsTotal) {
      summaryPassed = false;
      countMatch = false;
      failures.push({
        code: "COLLISION_HIT_CHECK_FAILED",
        message: "expected collision hit counts do not recheck or actual artifact hit count differs from derived totals",
        details: {
          expected_passed: expectedHit.passed,
          tolerance_ratio: expectedHit.tolerance_ratio,
          summary_count_check_errors: summaryCountCheck.errors,
          expected_artifact_hits_total: expectedHit.totals.artifact_hits,
          actual_artifact_hits_total: actualArtifactHitsTotal,
        },
      });
    } else if (!summaryPassed) {
      failures.push({
        code: "COLLISION_HIT_CHECK_FAILED",
        message: "expected collision hit check is not marked passed or uses a mismatched tolerance",
        details: { expected_passed: expectedHit.passed, tolerance_ratio: expectedHit.tolerance_ratio },
      });
    }
    collisionHitChecks = occupancyMatch && countMatch && summaryPassed;
    collisionHitReport = {
      source: "expected_derived_hit_check_bound_to_actual_artifact_occupancy_fingerprint",
      promise: COLLISION_PROMISE,
      grid_resolution: COLLISION_RAY_GRID,
      axes: ["X", "Y", "Z"],
      tolerance_ratio: expectedHit.tolerance_ratio,
      ratios_rechecked_from_counts: true,
      expected: expectedHit,
      parts: actualHitParts,
      totals_recheck: {
        expected_artifact_hits: expectedHit.totals.artifact_hits,
        actual_artifact_hits: actualArtifactHitsTotal,
        artifact_hits_match: expectedHit.totals.artifact_hits === actualArtifactHitsTotal,
        summary_counts_valid: summaryCountCheck.computedPass && summaryCountCheck.errors.length === 0,
      },
      actual_occupancy_match: occupancyMatch,
      actual_counts_match: countMatch,
      passed: collisionHitChecks,
    };
  }
  const checks = {
    supported_content: true,
    non_empty: actual.triangles > 0 && actual.surface_area_m2 > 0 &&
      actual.parts.filter((p) => p.type === "MESH").every((p) => p.triangles > 0),
    part_mapping_complete: partMappingComplete,
    hierarchy_preserved: hierarchyPreserved,
    materials_preserved: materialsPreserved,
    material_pbr_preserved: materialPbrPreserved,
    material_assignments_preserved: materialAssignmentPreserved,
    uv_bindings_preserved: uvBindingsPreserved,
    image_links_preserved: imageLinksPreserved,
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
    part_coverage: partMappingComplete && hierarchyPreserved,
    collision_hit_checks: collisionHitChecks,
    complexity: trianglesReduced && noPartIncrease && actual.triangles > 0,
    all_ok: true,
  };
  checks.all_ok = failures.length === 0 &&
    ["supported_content", "non_empty", "part_mapping_complete", "hierarchy_preserved",
      "materials_preserved", "material_pbr_preserved", "material_assignments_preserved",
      "uv_bindings_preserved", "image_links_preserved", "images_preserved",
      "triangle_reduction", "no_part_increase",
      "geometry_changed", "not_duplicate_of_base_glb", "bounds_within_tolerance",
      "geometry_matches_derive", "surface_error_within_tolerance", "alignment", "part_coverage",
      "complexity"].every((key) => checks[key] === true) &&
    (params.kind === "lod" ? chainOk === true : chainOk === null) &&
    (params.kind === "collision" ? collisionHitChecks === true : collisionHitChecks === null);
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
      materials_detail: source.materials_detail,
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
      materials_detail: actual.materials_detail,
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
        error_ratio: clean(globalBoundsDelta / diagonal),
        max_part_error_ratio: clean(maxPartOwnBoundsRatio),
        tolerance_ratio: expected.parameters.max_bounds_error_ratio,
        tolerance_m: clean(boundsToleranceM),
        own_part_tolerances_enforced: true,
        scene_within_tolerance: sceneBoundsWithin,
        parts_within_tolerance: partsOwnBoundsOk,
        within_tolerance: boundsOk,
      },
      surface: {
        source: "expected_derived_measurement_bound_to_geometry_fingerprint",
        method: expected.measurements.surface.method,
        sample_method: expected.measurements.surface.sample_method,
        includes_triangle_interiors: expected.measurements.surface.includes_triangle_interiors,
        barycentric_interior_samples_per_triangle: expected.measurements.surface.barycentric_interior_samples_per_triangle,
        directions: expected.measurements.surface.directions,
        sample_count: expected.measurements.surface.sample_count,
        vertex_samples: expected.measurements.surface.vertex_samples,
        interior_samples: expected.measurements.surface.interior_samples,
        max_error_m: expected.measurements.surface.max_error_m,
        rms_error_m: expected.measurements.surface.rms_error_m,
        error_ratio: expected.measurements.surface.error_ratio,
        max_part_error_ratio: clean(maxExpectedPartSurfaceRatio),
        tolerance_ratio: expected.parameters.max_surface_error_ratio,
        tolerance_m: clean(expected.parameters.max_surface_error_ratio * diagonal),
        tolerance_basis: expected.measurements.surface.tolerance_basis,
        own_part_tolerances_enforced: true,
        diagonal_m: diagonal,
        scene_within_tolerance: expected.measurements.surface.scene_within_tolerance === true,
        parts_within_tolerance: partsExpectedSurfaceOk,
        within_tolerance: expectedSurfaceOk,
        sampling_note: expected.measurements.surface.sampling_note,
      },
      collision_hit: collisionHitReport,
      image_fidelity: imageFidelityReport(imagesPreserved),
      material_readback: {
        checked: true,
        material_names_preserved: materialNamesPreserved,
        material_pbr_preserved: materialPbrPreserved,
        material_assignments_preserved: materialAssignmentPreserved,
        uv_bindings_preserved: uvBindingsPreserved,
        image_links_preserved: imageLinksPreserved,
        issues: materialDetailCompare.issues,
      },
      readback: {
        matches_expected_geometry: fingerprintMatch,
        bounds_max_delta_vs_expected_m: readbackBoundsMaxDelta,
        bounds_tolerance_m: readbackBoundsToleranceM,
      },
      chain: chainReport,
    },
    part_mapping: expected.part_mapping,
    collision_scope: params.kind === "collision" ? collisionScope() : null,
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
