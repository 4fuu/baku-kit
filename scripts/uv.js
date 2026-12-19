"use strict";

// Baku Kit UV inspection and authoring for Baku 0.7.5 (Psychoscript, no imports).
//
// Contract: params = {op, part, ...options}.
//   op: "seams" | "unwrap" | "pack" | "report"
//   part: unique non-empty string bk_id of an active-scene MESH part.
//
// Units are metres in world space, +Z up, +X width, front -Y. UV coordinates
// are raw layer values with the standard [0,1] x [0,1] canvas; resolution is
// the square texture size in pixels used for absolute px/m and pixel margins.
// Working on the base mesh, as scripts/edit.js does. Shared mesh data is copied
// before authoring writes so non-target users keep their geometry, UVs and
// seams. Authoring operations make the target UV layer active.
//
// Pre-write validation returns {ok:false, changed:false, error:{code,message,
// hint,details?}}. Once commit starts, failures throw so Baku script.run rolls
// the scene back. Exposes bkPlanUv, bkPreflightUv, bkCommitUvPlan and bkRunUv.
//
// Baking is intentionally not implemented in this first UV sample; see
// docs/uv.md for the delivery-copy baking boundary and open coordination items.

const BK_GENERATOR = "baku-kit/uv";
const BK_SCHEMA = 1;
const BK_OPS = ["seams", "unwrap", "pack", "report"];
const BK_OP_KEYS = {
  seams: ["op", "part", "edges", "selection", "mode"],
  unwrap: ["op", "part", "uv_layer", "method", "resolution", "margin_px", "angle_limit_deg"],
  pack: ["op", "part", "uv_layer", "resolution", "margin_px", "rotate", "scale"],
  report: ["op", "part", "uv_layer", "resolution", "min_margin_px", "min_px_per_m"]
};
const BK_METHODS = ["ANGLE_BASED", "CONFORMAL", "MINIMUM_STRETCH", "smart_project"];
const BK_SEAMS_MODES = ["mark", "clear"];
const BK_DEFAULT_UV_LAYER = "UVMap";
const BK_DEFAULT_RESOLUTION = 1024;
const BK_MAX_RESOLUTION = 16384;
const BK_DEFAULT_PACK_MARGIN_PX = 8;
const BK_DEFAULT_SMART_ANGLE_DEG = 66;
const BK_MAX_UV_LAYER_LENGTH = 63;
const BK_MAX_SEAM_SAMPLES = 8;
const BK_MAX_ISLAND_ITEMS = 64;
const BK_MAX_REPORT_SAMPLES = 8;
const BK_EPSILON = 1e-12;
const BK_WORLD_EPSILON = 1e-12;
const BK_UV_BOUNDS_EPS = 1e-6;
const BK_UV_AREA_EPS = 1e-14;
const BK_ISLAND_UV_TOL = 1e-5;
const bkFloat32Scratch = new Float32Array(1);
const bkFloat32BitScratch = new Uint32Array(bkFloat32Scratch.buffer);

// ---------------------------------------------------------------------------
// Errors, coercion and option validation
// ---------------------------------------------------------------------------

function bkFail(code, message, hint, details) {
  const err = new Error("uv: " + message);
  err.bkUv = true;
  err.bkCode = code;
  err.bkMessage = message;
  err.bkHint = hint;
  err.bkDetails = details;
  return err;
}

function bkFailure(err) {
  const out = {
    ok: false,
    changed: false,
    error: {
      code: err.bkCode || "INTERNAL_ERROR",
      message: err.bkMessage || String(err.message || err),
      hint: err.bkHint || "Check docs/uv.md for UV operations, options and part ids"
    }
  };
  if (err.bkDetails !== undefined) out.error.details = err.bkDetails;
  return out;
}

function bkIsObject(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function bkIsFiniteNumber(value) {
  return typeof value === "number" && value === value && value !== Infinity && value !== -Infinity;
}

function bkClean(value) {
  return value === 0 ? 0 : value;
}

function bkFloat32(value) {
  bkFloat32Scratch[0] = value;
  return bkFloat32Scratch[0];
}

function bkFloat32Parts(value) {
  bkFloat32Scratch[0] = value;
  const bits = bkFloat32BitScratch[0];
  const exponent = (bits >>> 23) & 0xff;
  const fraction = bits & 0x7fffff;
  if (exponent === 0) {
    if (fraction === 0) return [0, 0];
    return [(bits >>> 31) ? -fraction : fraction, -149];
  }
  if (exponent === 0xff) return [0, 0];
  const mantissa = 0x800000 | fraction;
  return [(bits >>> 31) ? -mantissa : mantissa, exponent - 150];
}

function bkExactUvScale(uvData) {
  let minExp = Infinity;
  for (let i = 0; i < uvData.length; i++) {
    if (uvData[i] === 0) continue;
    const parts = bkFloat32Parts(uvData[i]);
    if (parts[0] !== 0 && parts[1] < minExp) minExp = parts[1];
  }
  return Number.isFinite(minExp) && minExp < 0 ? -minExp : 0;
}

function bkExactUvInt(value, scale) {
  if (value === 0) return 0n;
  const parts = bkFloat32Parts(value);
  return BigInt(parts[0]) << BigInt(parts[1] + scale);
}

function bkFormatValue(value) {
  if (value === undefined) return "undefined";
  let text;
  try {
    text = JSON.stringify(value);
  } catch (err) {
    text = undefined;
  }
  return text === undefined ? String(value) : text;
}

function bkHasControlChars(text) {
  for (let i = 0; i < text.length; i++) {
    const c = text.charCodeAt(i);
    if (c < 32 || c === 127) return true;
  }
  return false;
}

function bkResolveBoolean(source, key, fallback, hint) {
  if (source[key] === undefined || source[key] === null) return fallback;
  if (typeof source[key] !== "boolean") {
    throw bkFail("INVALID_OPTION",
      key + " must be a boolean (got " + bkFormatValue(source[key]) + ")",
      hint || ("Pass true or false for " + key),
      { option: key });
  }
  return source[key];
}

function bkResolveResolution(source) {
  let raw = source.resolution;
  if (raw === undefined || raw === null) raw = BK_DEFAULT_RESOLUTION;
  if (!bkIsFiniteNumber(raw) || !Number.isInteger(raw) || raw < 1 || raw > BK_MAX_RESOLUTION) {
    throw bkFail("INVALID_OPTION",
      "resolution must be an integer from 1 to " + BK_MAX_RESOLUTION + " (got " + bkFormatValue(raw) + ")",
      "Pass the square texture resolution in pixels, for example 1024 or 256",
      { option: "resolution" });
  }
  return raw;
}

function bkResolveMarginPx(source, key, resolution, fallback) {
  let raw = source[key];
  const maxMargin = resolution / 2;
  if (raw === undefined || raw === null) raw = Math.min(fallback, Math.floor(maxMargin));
  if (!bkIsFiniteNumber(raw) || raw < 0 || raw > maxMargin + 1e-9) {
    throw bkFail("INVALID_OPTION",
      key + " must be a finite number from 0 to resolution/2 (" + maxMargin + ") (got " + bkFormatValue(raw) + ")",
      "Pass the pixel margin for the declared texture resolution, for example 16 with resolution 1024",
      { option: key });
  }
  return bkClean(raw);
}

function bkResolveNonNegative(source, key, fallback) {
  let raw = source[key];
  if (raw === undefined || raw === null) return fallback;
  if (!bkIsFiniteNumber(raw) || raw < 0) {
    throw bkFail("INVALID_OPTION",
      key + " must be a non-negative finite number (got " + bkFormatValue(raw) + ")",
      "Pass 0 or a positive threshold",
      { option: key });
  }
  return bkClean(raw);
}

function bkResolveUvLayerName(source) {
  const raw = source.uv_layer;
  if (raw === undefined || raw === null) return null;
  if (typeof raw !== "string" || raw.length < 1 || raw.length > BK_MAX_UV_LAYER_LENGTH || bkHasControlChars(raw)) {
    throw bkFail("INVALID_OPTION",
      "uv_layer must be a nonempty string of at most " + BK_MAX_UV_LAYER_LENGTH + " characters without control characters (got " + bkFormatValue(raw) + ")",
      "Pass an existing UV layer name or omit uv_layer to use the active layer",
      { option: "uv_layer" });
  }
  return raw;
}

function bkValidateEdgeIndexList(raw, field, code) {
  if (!Array.isArray(raw)) {
    throw bkFail(code, field + " must be an array of integer base-mesh edge indices (got " + bkFormatValue(raw) + ")",
      "Pass base-mesh edge indices from an inspect/probe script, for example [0, 1, 2]", { option: field });
  }
  const seen = new Set();
  const out = [];
  for (let i = 0; i < raw.length; i++) {
    const value = raw[i];
    if (!bkIsFiniteNumber(value) || !Number.isInteger(value) || value < 0) {
      throw bkFail(code, field + "[" + i + "] must be a non-negative integer edge index (got " + bkFormatValue(value) + ")",
        "Pass base-mesh edge indices starting at 0", { option: field, index: i });
    }
    if (!seen.has(value)) {
      seen.add(value);
      out.push(value);
    }
  }
  out.sort((a, b) => a - b);
  return out;
}

function bkValidateVec3(raw, field, code) {
  if (!Array.isArray(raw) || raw.length !== 3 ||
      !bkIsFiniteNumber(raw[0]) || !bkIsFiniteNumber(raw[1]) || !bkIsFiniteNumber(raw[2])) {
    throw bkFail(code, field + " must be a finite [x,y,z] vector in metres (got " + bkFormatValue(raw) + ")",
      "Pass three finite numbers such as [0, 0, 0]", { field: field });
  }
  return [bkClean(raw[0]), bkClean(raw[1]), bkClean(raw[2])];
}

function bkValidateSelection(raw) {
  if (!bkIsObject(raw)) {
    throw bkFail("INVALID_SELECTION", "selection must be an object with a string by field",
      "Use {by:'edge_angle',min_degrees:60}, {by:'boundary'}, {by:'edges',edges:[...]} or {by:'region',min:[...],max:[...]}");
  }
  const kinds = ["edge_angle", "boundary", "edges", "region"];
  const by = raw.by;
  if (typeof by !== "string" || kinds.indexOf(by) === -1) {
    throw bkFail("INVALID_SELECTION", "unknown seam selection kind '" + String(by) + "'",
      "Use by: edge_angle, boundary, edges or region");
  }
  const fields = {
    edge_angle: ["by", "min_degrees"],
    boundary: ["by"],
    edges: ["by", "edges"],
    region: ["by", "min", "max", "space"]
  };
  const allowed = fields[by];
  const keys = Object.keys(raw);
  for (let i = 0; i < keys.length; i++) {
    if (allowed.indexOf(keys[i]) === -1) {
      throw bkFail("INVALID_SELECTION",
        "unknown selection parameter '" + keys[i] + "'; accepted: " + allowed.join(", "),
        "Remove the unknown selector field", { selection: by });
    }
  }
  if (by === "boundary") return { by: "boundary" };
  if (by === "edge_angle") {
    if (!bkIsFiniteNumber(raw.min_degrees) || raw.min_degrees <= 0 || raw.min_degrees > 180) {
      throw bkFail("INVALID_SELECTION",
        "edge_angle selection min_degrees must be a finite number in (0, 180] (got " + bkFormatValue(raw.min_degrees) + ")",
        "Pass a dihedral threshold such as 60", { selection: by });
    }
    return { by: "edge_angle", min_degrees: bkClean(raw.min_degrees) };
  }
  if (by === "edges") {
    return { by: "edges", edges: bkValidateEdgeIndexList(raw.edges, "selection.edges", "INVALID_SELECTION") };
  }
  const min = bkValidateVec3(raw.min, "selection.min", "INVALID_SELECTION");
  const max = bkValidateVec3(raw.max, "selection.max", "INVALID_SELECTION");
  for (let i = 0; i < 3; i++) {
    if (min[i] > max[i]) {
      throw bkFail("INVALID_SELECTION", "selection.min exceeds selection.max on axis " + i,
        "Ensure min[i] <= max[i] on all three axes");
    }
  }
  let space = raw.space;
  if (space === undefined || space === null) space = "world";
  if (space !== "world" && space !== "local") {
    throw bkFail("INVALID_SELECTION", "selection space must be 'world' or 'local'",
      "Omit space for world coordinates in metres, or pass 'local'");
  }
  return { by: "region", min: min, max: max, space: space };
}

function bkResolveParams(raw) {
  let source = raw;
  if (source === null || source === undefined) source = {};
  if (!bkIsObject(source)) {
    throw bkFail("INVALID_PARAMS", "params must be a JSON object",
      "Pass op, part and options in the params object");
  }
  const opRaw = source.op;
  if (opRaw === undefined || opRaw === null) {
    throw bkFail("INVALID_PARAMS", "op is required; supported: " + BK_OPS.join(", "),
      "Pass op as one of: " + BK_OPS.join(", "));
  }
  if (typeof opRaw !== "string") {
    throw bkFail("INVALID_OPTION", "op must be a string (got " + bkFormatValue(opRaw) + ")",
      "Pass op as one of: " + BK_OPS.join(", "));
  }
  if (BK_OPS.indexOf(opRaw) === -1) {
    throw bkFail("UNSUPPORTED_OPERATION", "unsupported op '" + opRaw + "'; supported: " + BK_OPS.join(", "),
      "Use one of: " + BK_OPS.join(", "));
  }
  const allowed = BK_OP_KEYS[opRaw];
  const keys = Object.keys(source);
  for (let i = 0; i < keys.length; i++) {
    if (allowed.indexOf(keys[i]) === -1) {
      throw bkFail("INVALID_PARAMS",
        "unknown parameter '" + keys[i] + "'; accepted: " + allowed.join(", "),
        "Remove the unknown key or check docs/uv.md for " + opRaw + " options");
    }
  }
  const part = source.part;
  if (typeof part !== "string" || part.length === 0) {
    throw bkFail("INVALID_TARGET", "part must be a nonempty string bk_id",
      "Pass the unique string bk_id of a MESH part; list ids with scripts/inspect.js");
  }
  const p = { op: opRaw, part: part };

  if (opRaw === "seams") {
    let mode = source.mode;
    if (mode === undefined || mode === null) mode = "mark";
    if (typeof mode !== "string" || BK_SEAMS_MODES.indexOf(mode) === -1) {
      throw bkFail("INVALID_OPTION", "mode must be 'mark' or 'clear' (got " + bkFormatValue(mode) + ")",
        "Pass mode:'mark' to set seams or mode:'clear' to remove them");
    }
    p.mode = mode;
    const hasEdges = source.edges !== undefined && source.edges !== null;
    const hasSelection = source.selection !== undefined && source.selection !== null;
    if (hasEdges && hasSelection) {
      throw bkFail("INVALID_PARAMS", "seams accepts either edges or selection, not both",
        "Pass edges as an explicit index array or selection as a selector object");
    }
    if (!hasEdges && !hasSelection) {
      throw bkFail("INVALID_PARAMS", "seams requires edges or selection",
        "Pass edges:[...] or selection:{by:'edge_angle',min_degrees:...}");
    }
    if (hasEdges) {
      p.edges = bkValidateEdgeIndexList(source.edges, "edges", "INVALID_OPTION");
    } else {
      p.selection = bkValidateSelection(source.selection);
    }
    return p;
  }

  if (opRaw === "unwrap") {
    p.uv_layer = bkResolveUvLayerName(source);
    let method = source.method;
    if (method === undefined || method === null) method = "ANGLE_BASED";
    if (typeof method !== "string" || BK_METHODS.indexOf(method) === -1) {
      throw bkFail("INVALID_OPTION", "method must be one of " + BK_METHODS.join(", ") + " (got " + bkFormatValue(method) + ")",
        "Pass method:'ANGLE_BASED' or 'smart_project'");
    }
    p.method = method;
    p.resolution = bkResolveResolution(source);
    p.margin_px = bkResolveMarginPx(source, "margin_px", p.resolution, 0);
    if (method === "smart_project") {
      let angle = source.angle_limit_deg;
      if (angle === undefined || angle === null) angle = BK_DEFAULT_SMART_ANGLE_DEG;
      if (!bkIsFiniteNumber(angle) || angle <= 0 || angle > 89) {
        throw bkFail("INVALID_OPTION",
          "angle_limit_deg must be a finite number in (0, 89] for smart_project (got " + bkFormatValue(angle) + ")",
          "Pass 66 for the default 66 degree projection angle limit");
      }
      p.angle_limit_deg = bkClean(angle);
    } else if (source.angle_limit_deg !== undefined && source.angle_limit_deg !== null) {
      throw bkFail("INVALID_OPTION", "angle_limit_deg is only valid with method 'smart_project'",
        "Remove angle_limit_deg or switch method to smart_project");
    }
    return p;
  }

  if (opRaw === "pack") {
    p.uv_layer = bkResolveUvLayerName(source);
    p.resolution = bkResolveResolution(source);
    p.margin_px = bkResolveMarginPx(source, "margin_px", p.resolution, BK_DEFAULT_PACK_MARGIN_PX);
    p.rotate = bkResolveBoolean(source, "rotate", true,
      "Pass rotate:true to allow island rotation while packing");
    p.scale = bkResolveBoolean(source, "scale", true,
      "Pass scale:true to scale islands into the 0-1 canvas");
    return p;
  }

  p.uv_layer = bkResolveUvLayerName(source);
  p.resolution = bkResolveResolution(source);
  p.min_margin_px = bkResolveNonNegative(source, "min_margin_px", 0);
  p.min_px_per_m = bkResolveNonNegative(source, "min_px_per_m", 0);
  return p;
}

// ---------------------------------------------------------------------------
// Scene, target and shared-mesh helpers
// ---------------------------------------------------------------------------

function bkIdValue(raw) {
  if (raw === undefined || raw === null) return null;
  if (typeof raw === "string" || typeof raw === "boolean") return raw;
  if (typeof raw === "number") return Number.isFinite(raw) ? bkClean(raw) : String(raw);
  if (typeof raw === "object" && raw !== null && typeof raw.name === "string") return raw.name;
  return String(raw);
}

function bkLabelValue(ob, raw) {
  if (raw === undefined || raw === null) return ob.name;
  if (typeof raw === "string") return raw;
  if (typeof raw === "number" || typeof raw === "boolean") return String(raw);
  if (typeof raw === "object" && raw !== null && typeof raw.name === "string") return raw.name;
  return String(raw);
}

function bkUnitScale() {
  const settings = C.scene.unit_settings;
  if (
    settings !== null &&
    settings !== undefined &&
    settings.system === "METRIC" &&
    bkIsFiniteNumber(settings.scale_length) &&
    settings.scale_length > 0
  ) {
    return settings.scale_length;
  }
  return 1;
}

function bkSceneObjects() {
  const objects = [];
  const seen = new Set();
  const add = (ob) => {
    if (ob === null || ob === undefined || seen.has(ob.name)) return;
    seen.add(ob.name);
    objects.push(ob);
  };
  for (const ob of C.scene.objects) {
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

function bkResolveMeshPart(rawId, field) {
  const objects = bkSceneObjects();
  const matches = [];
  for (let i = 0; i < objects.length; i++) {
    const id = bkIdValue(objects[i]["bk_id"]);
    if (typeof id === "string" && id === rawId) matches.push(objects[i]);
  }
  if (matches.length === 0) {
    throw bkFail("TARGET_NOT_FOUND",
      field + " bk_id '" + rawId + "' did not match any scene part",
      "Use scripts/inspect.js to list part ids; managed ids are nonempty strings on bk_id");
  }
  if (matches.length > 1) {
    const names = matches.slice(0, 8).map((ob) => ob.name);
    throw bkFail("DUPLICATE_TARGET_ID",
      field + " bk_id '" + rawId + "' matches " + matches.length + " parts: " + names.join(", "),
      "Make bk_id unique before UV operations; duplicated single-part matches are rejected",
      { names: names, count: matches.length });
  }
  const target = matches[0];
  if (target.type !== "MESH") {
    throw bkFail("TARGET_NOT_MESH",
      field + " bk_id '" + rawId + "' names " + target.type + " '" + target.name + "', not a mesh",
      "Choose a MESH part; empties have no UV layer");
  }
  return target;
}

function bkMeshMaterialNames(me) {
  const names = [];
  if (!me || !me.materials) return names;
  for (let i = 0; i < me.materials.length; i++) {
    const mat = me.materials[i];
    names.push(mat ? mat.name : null);
  }
  return names;
}

function bkPartInfo(ob, id) {
  const me = ob.data;
  let label = bkLabelValue(ob, ob["bk_label"]);
  if (typeof label !== "string" || label.length === 0) label = ob.name;
  return {
    id: id,
    name: ob.name,
    label: label,
    type: "MESH",
    mesh_name: me.name,
    mesh_id: bkSimpleProp(me, "bk_id"),
    materials: bkMeshMaterialNames(me)
  };
}

function bkSimpleProp(datablock, key) {
  if (!datablock || typeof datablock.keys !== "function") return null;
  let keys;
  try {
    keys = datablock.keys();
  } catch (err) {
    return null;
  }
  if (!keys) return null;
  let found = false;
  for (let i = 0; i < keys.length; i++) {
    if (keys[i] === key) {
      found = true;
      break;
    }
  }
  if (!found) return null;
  const raw = datablock[key];
  if (raw === null || raw === undefined) return null;
  if (typeof raw === "string" || typeof raw === "boolean") return raw;
  if (typeof raw === "number" && bkIsFiniteNumber(raw)) return bkClean(raw);
  return null;
}

function bkHasProp(datablock, key) {
  if (!datablock || typeof datablock.keys !== "function") return false;
  let keys;
  try {
    keys = datablock.keys();
  } catch (err) {
    return false;
  }
  if (!keys) return false;
  for (let i = 0; i < keys.length; i++) {
    if (keys[i] === key) return true;
  }
  return false;
}

function bkCustomString(value) {
  if (typeof value === "string" && value.length > 0) return value;
  if (typeof value === "number" && bkIsFiniteNumber(value)) return String(value);
  if (typeof value === "boolean") return String(value);
  return null;
}

function bkCollectOccupiedBkIds() {
  const ids = new Set();
  const stores = [D.objects, D.meshes, D.materials, D.collections];
  for (let s = 0; s < stores.length; s++) {
    for (const item of stores[s]) {
      if (!bkHasProp(item, "bk_id")) continue;
      const id = bkCustomString(item["bk_id"]);
      if (id !== null) ids.add(id);
    }
  }
  return ids;
}

function bkAssignUniqueMeshBkId(datablock, base, occupied) {
  let candidate = base;
  if (occupied.has(candidate)) {
    let n = 2;
    while (occupied.has(base + "-" + n)) n++;
    candidate = base + "-" + n;
  }
  datablock["bk_id"] = candidate;
  occupied.add(candidate);
  return candidate;
}

function bkOtherMeshUsers(me, target) {
  const users = [];
  for (const ob of D.objects) {
    if (ob === target || ob.name === target.name) continue;
    if (ob.type === "MESH" && ob.data === me) users.push(ob);
  }
  users.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  return users;
}

function bkNeedsMeshCopy(me, target) {
  return bkOtherMeshUsers(me, target).length > 0 || me.users > 1;
}

function bkDetachCopiedMeshIdentity(target, oldMe, newMe) {
  const oldIdPresent = bkHasProp(oldMe, "bk_id");
  const oldObjectPresent = bkHasProp(oldMe, "bk_object_id");
  const newIdPresent = bkHasProp(newMe, "bk_id");
  const newObjectPresent = bkHasProp(newMe, "bk_object_id");
  if (!oldIdPresent && !oldObjectPresent && !newIdPresent && !newObjectPresent) return;
  const oldMeshId = bkCustomString(oldIdPresent ? oldMe["bk_id"] : null);
  const oldObjectId = bkCustomString(oldObjectPresent ? oldMe["bk_object_id"] : null);
  const targetId = bkCustomString(bkHasProp(target, "bk_id") ? target["bk_id"] : null);
  const remaining = bkOtherMeshUsers(oldMe, target);
  const oldRemains = remaining.length > 0 || (oldMe.users > 1 && !!oldMe.use_fake_user);
  if (!oldRemains) return;
  const targetOwnsOld =
    targetId !== null &&
    (oldObjectId === targetId || (oldObjectId === null && oldMeshId === targetId + "/mesh"));
  const occupied = bkCollectOccupiedBkIds();
  if (targetOwnsOld) {
    if (newObjectPresent) newMe["bk_object_id"] = targetId;
    const chosen = remaining.length > 0 ? remaining[0] : null;
    const chosenId = chosen !== null
      ? bkCustomString(bkHasProp(chosen, "bk_id") ? chosen["bk_id"] : null)
      : null;
    if (oldIdPresent) {
      const base = chosenId !== null
        ? chosenId + "/mesh"
        : (oldMeshId !== null ? oldMeshId + "__detached" : "bk-mesh");
      bkAssignUniqueMeshBkId(oldMe, base, occupied);
    }
    if (oldObjectPresent) {
      if (chosenId !== null) oldMe["bk_object_id"] = chosenId;
      else delete oldMe["bk_object_id"];
    }
    return;
  }
  if (newIdPresent) {
    const base = targetId !== null
      ? targetId + "/mesh"
      : (oldMeshId !== null ? oldMeshId + "__copy" : "bk-mesh");
    bkAssignUniqueMeshBkId(newMe, base, occupied);
  }
  if (newObjectPresent) {
    if (targetId !== null) newMe["bk_object_id"] = targetId;
    else delete newMe["bk_object_id"];
  }
}

function bkCopyMeshOnWrite(target) {
  const oldMe = target.data;
  const newMe = oldMe.copy();
  bkDetachCopiedMeshIdentity(target, oldMe, newMe);
  target.data = newMe;
  C.view_layer.update();
  return { oldMesh: oldMe, newMesh: newMe };
}

function bkCaptureMeshBefore(target) {
  const me = target.data;
  const otherUsers = bkOtherMeshUsers(me, target);
  return {
    meshName: me.name,
    meshId: bkSimpleProp(me, "bk_id"),
    users: me.users,
    sharedUsers: otherUsers.map((ob) => ob.name),
    shared: otherUsers.length > 0 || me.users > 1
  };
}

function bkMeshMeta(before, target, copied) {
  const me = target.data;
  return {
    copied: copied,
    shared_before: before.shared,
    users_before: before.users,
    users_after: me.users,
    shared_users_before: before.sharedUsers,
    mesh_name_before: before.meshName,
    mesh_name_after: me.name,
    mesh_id_before: before.meshId,
    mesh_id_after: bkSimpleProp(me, "bk_id")
  };
}

// ---------------------------------------------------------------------------
// World transforms, topology and UV layers
// ---------------------------------------------------------------------------

function bkWorldMatrixMetric(ob, scale) {
  const mw = ob.matrix_world;
  const m = new Array(16);
  for (let r = 0; r < 3; r++) {
    for (let c = 0; c < 4; c++) {
      const value = mw[r][c] * scale;
      if (!bkIsFiniteNumber(value)) {
        throw bkFail("INVALID_TARGET", "target world transform contains non-finite values",
          "Repair the target object's transform before UV operations");
      }
      m[r * 4 + c] = value;
    }
  }
  m[12] = 0;
  m[13] = 0;
  m[14] = 0;
  m[15] = 1;
  return m;
}

function bkValidateWorldMatrix(m, partId) {
  if (!m || m.length !== 16) {
    throw bkFail("INVALID_TARGET", "target '" + partId + "' world matrix is missing",
      "Repair the target object's transform before UV operations");
  }
  for (let i = 0; i < 16; i++) {
    if (!bkIsFiniteNumber(m[i])) {
      throw bkFail("INVALID_TARGET", "target '" + partId + "' world transform contains non-finite values",
        "Repair the target object's transform before UV operations");
    }
  }
  const c0 = [m[0], m[4], m[8]];
  const c1 = [m[1], m[5], m[9]];
  const c2 = [m[2], m[6], m[10]];
  const l0 = Math.sqrt(c0[0] * c0[0] + c0[1] * c0[1] + c0[2] * c0[2]);
  const l1 = Math.sqrt(c1[0] * c1[0] + c1[1] * c1[1] + c1[2] * c1[2]);
  const l2 = Math.sqrt(c2[0] * c2[0] + c2[1] * c2[1] + c2[2] * c2[2]);
  const zeroAxes = [];
  if (l0 <= BK_WORLD_EPSILON) zeroAxes.push("X");
  if (l1 <= BK_WORLD_EPSILON) zeroAxes.push("Y");
  if (l2 <= BK_WORLD_EPSILON) zeroAxes.push("Z");
  const det =
    c0[0] * (c1[1] * c2[2] - c1[2] * c2[1]) -
    c0[1] * (c1[0] * c2[2] - c1[2] * c2[0]) +
    c0[2] * (c1[0] * c2[1] - c1[1] * c2[0]);
  const product = l0 * l1 * l2;
  if (zeroAxes.length > 0 || !bkIsFiniteNumber(det) || Math.abs(det) <= product * 1e-12 + 1e-24) {
    throw bkFail("INVALID_TARGET",
      "target '" + partId + "' world transform is singular or has zero scale" +
      (zeroAxes.length > 0 ? " on axes " + zeroAxes.join(", ") : ""),
      "Restore nonzero scale on every target axis before UV operations",
      { zero_scale_axes: zeroAxes, singular: true });
  }
}

function bkWorldPoint(m, x, y, z) {
  return [
    m[0] * x + m[1] * y + m[2] * z + m[3],
    m[4] * x + m[5] * y + m[6] * z + m[7],
    m[8] * x + m[9] * y + m[10] * z + m[11]
  ];
}

function bkValidateWorldGeometry(topo, worldMatrix, partId) {
  for (let vi = 0; vi < topo.nv; vi++) {
    const wp = bkWorldPoint(worldMatrix, topo.co[3 * vi], topo.co[3 * vi + 1], topo.co[3 * vi + 2]);
    if (!bkIsFiniteNumber(wp[0]) || !bkIsFiniteNumber(wp[1]) || !bkIsFiniteNumber(wp[2])) {
      throw bkFail("INVALID_GEOMETRY", "target '" + partId + "' world coordinates exceed the finite range",
        "Use smaller coordinates or repair the target transform", { vertex: vi });
    }
  }
}

function bkReadTopology(me) {
  const nv = me.vertices.length;
  const ne = me.edges.length;
  const nf = me.polygons.length;
  const nl = me.loops.length;
  const co = new Float32Array(nv * 3);
  if (nv > 0) me.vertices.foreach_get("co", co);
  for (let i = 0; i < co.length; i++) {
    if (!bkIsFiniteNumber(co[i])) {
      throw bkFail("INVALID_GEOMETRY", "target mesh contains non-finite vertex coordinates",
        "Repair vertex positions before UV operations", { component: i });
    }
  }
  const edgeVerts = new Int32Array(ne * 2);
  if (ne > 0) me.edges.foreach_get("vertices", edgeVerts);
  const seamFlags = new Uint8Array(ne);
  if (ne > 0) me.edges.foreach_get("use_seam", seamFlags);
  const loopVert = new Int32Array(nl);
  if (nl > 0) me.loops.foreach_get("vertex_index", loopVert);
  const loopEdge = new Int32Array(nl);
  if (nl > 0) me.loops.foreach_get("edge_index", loopEdge);
  const polyStart = new Int32Array(nf);
  const polyTotal = new Int32Array(nf);
  if (nf > 0) {
    me.polygons.foreach_get("loop_start", polyStart);
    me.polygons.foreach_get("loop_total", polyTotal);
  }
  const loopPoly = new Int32Array(nl);
  for (let i = 0; i < nl; i++) loopPoly[i] = -1;
  const edgeFaces = new Array(ne);
  for (let i = 0; i < ne; i++) edgeFaces[i] = [];
  for (let fi = 0; fi < nf; fi++) {
    const start = polyStart[fi];
    const total = polyTotal[fi];
    if (start < 0 || total <= 0 || start + total > nl) continue;
    for (let k = 0; k < total; k++) {
      const l = start + k;
      const next = start + ((k + 1) % total);
      loopPoly[l] = fi;
      const e = loopEdge[l];
      if (e >= 0 && e < ne) edgeFaces[e].push({ face: fi, loop: l, next: next });
    }
  }
  return {
    nv: nv,
    ne: ne,
    nf: nf,
    nl: nl,
    co: co,
    edgeVerts: edgeVerts,
    seamFlags: seamFlags,
    loopVert: loopVert,
    loopEdge: loopEdge,
    polyStart: polyStart,
    polyTotal: polyTotal,
    loopPoly: loopPoly,
    edgeFaces: edgeFaces
  };
}

function bkUvLayerNames(me) {
  const names = [];
  const count = me.uv_layers.length;
  for (let i = 0; i < count; i++) names.push(String(me.uv_layers[i].name));
  return names;
}

function bkFindUvLayer(me, name) {
  const count = me.uv_layers.length;
  for (let i = 0; i < count; i++) {
    if (String(me.uv_layers[i].name) === name) return i;
  }
  return -1;
}

function bkActiveUvLayerIndex(me) {
  const count = me.uv_layers.length;
  if (count <= 0) return -1;
  let idx = me.uv_layers.active_index;
  if (!Number.isInteger(idx) || idx < 0 || idx >= count) idx = 0;
  return idx;
}

function bkReadUvLayerData(me, layerIndex) {
  const nl = me.loops.length;
  const data = new Float32Array(nl * 2);
  if (nl > 0) me.uv_layers[layerIndex].data.foreach_get("uv", data);
  return data;
}

function bkAssertFiniteUv(data, layerName) {
  for (let i = 0; i < data.length; i++) {
    if (!bkIsFiniteNumber(data[i])) {
      throw bkFail("INVALID_UV",
        "UV layer '" + layerName + "' contains non-finite coordinates",
        "Re-unwrap or repair the UV layer before packing, reporting or editing",
        { component: i });
    }
  }
}

// ---------------------------------------------------------------------------
// UV metric helpers (geometry, overlap, islands, distance)
// ---------------------------------------------------------------------------

const BK_WORLD_AREA_EPS = 1e-18;

function bkFaceNormals(topo) {
  const normals = new Array(topo.nf);
  for (let fi = 0; fi < topo.nf; fi++) {
    const start = topo.polyStart[fi];
    const total = topo.polyTotal[fi];
    if (start < 0 || total < 3 || start + total > topo.nl) {
      normals[fi] = null;
      continue;
    }
    let nx = 0, ny = 0, nz = 0;
    for (let k = 0; k < total; k++) {
      const l0 = start + k;
      const l1 = start + ((k + 1) % total);
      const v0 = topo.loopVert[l0];
      const v1 = topo.loopVert[l1];
      const x0 = topo.co[3 * v0], y0 = topo.co[3 * v0 + 1], z0 = topo.co[3 * v0 + 2];
      const x1 = topo.co[3 * v1], y1 = topo.co[3 * v1 + 1], z1 = topo.co[3 * v1 + 2];
      nx += (y0 - y1) * (z0 + z1);
      ny += (z0 - z1) * (x0 + x1);
      nz += (x0 - x1) * (y0 + y1);
    }
    const len = Math.sqrt(nx * nx + ny * ny + nz * nz);
    if (!bkIsFiniteNumber(len) || len <= 1e-15) {
      normals[fi] = null;
    } else {
      normals[fi] = [nx / len, ny / len, nz / len];
    }
  }
  return normals;
}

function bkResolveSeamSelection(p, topo, worldMatrix, unitScale) {
  function explicitEdges(list) {
    for (let i = 0; i < list.length; i++) {
      if (list[i] >= topo.ne) {
        throw bkFail("INVALID_OPTION",
          "edge index " + list[i] + " is out of range 0.." + (topo.ne - 1),
          "Pass base-mesh edge indices within the target mesh",
          { edge: list[i], total_edges: topo.ne });
      }
    }
    if (list.length === 0) {
      throw bkFail("EMPTY_SELECTION", "seam selection matched no edges on target '" + p.part + "'",
        "Pass at least one base-mesh edge index");
    }
    return list.slice();
  }
  if (p.edges !== undefined) {
    return {
      selected: explicitEdges(p.edges),
      selector: { by: "edges", count: p.edges.length }
    };
  }
  const sel = p.selection;
  let selected = [];
  if (sel.by === "edges") {
    return { selected: explicitEdges(sel.edges), selector: { by: "edges", count: sel.edges.length } };
  }
  if (topo.ne === 0) {
    throw bkFail("EMPTY_MESH", "target part '" + p.part + "' has no mesh edges",
      "Choose a MESH part with edges");
  }
  if (sel.by === "boundary") {
    for (let e = 0; e < topo.ne; e++) {
      if (topo.edgeFaces[e].length === 1) selected.push(e);
    }
  } else if (sel.by === "edge_angle") {
    const normals = bkFaceNormals(topo);
    for (let e = 0; e < topo.ne; e++) {
      const faces = topo.edgeFaces[e];
      if (faces.length !== 2) continue;
      const n0 = normals[faces[0].face];
      const n1 = normals[faces[1].face];
      if (n0 === null || n1 === null) continue;
      let dot = n0[0] * n1[0] + n0[1] * n1[1] + n0[2] * n1[2];
      if (dot > 1) dot = 1;
      if (dot < -1) dot = -1;
      const angle = Math.acos(dot) * 180 / Math.PI;
      if (angle >= sel.min_degrees - 1e-6) selected.push(e);
    }
  } else if (sel.by === "region") {
    const inside = new Uint8Array(topo.nv);
    for (let vi = 0; vi < topo.nv; vi++) {
      let x, y, z;
      if (sel.space === "world") {
        const p3 = bkWorldPoint(worldMatrix, topo.co[3 * vi], topo.co[3 * vi + 1], topo.co[3 * vi + 2]);
        x = p3[0]; y = p3[1]; z = p3[2];
      } else {
        x = topo.co[3 * vi] * unitScale;
        y = topo.co[3 * vi + 1] * unitScale;
        z = topo.co[3 * vi + 2] * unitScale;
      }
      if (
        x >= sel.min[0] - 1e-9 && x <= sel.max[0] + 1e-9 &&
        y >= sel.min[1] - 1e-9 && y <= sel.max[1] + 1e-9 &&
        z >= sel.min[2] - 1e-9 && z <= sel.max[2] + 1e-9
      ) inside[vi] = 1;
    }
    for (let e = 0; e < topo.ne; e++) {
      const a = topo.edgeVerts[2 * e];
      const b = topo.edgeVerts[2 * e + 1];
      if (a >= 0 && b >= 0 && a < topo.nv && b < topo.nv && inside[a] && inside[b]) selected.push(e);
    }
  }
  if (selected.length === 0) {
    throw bkFail("EMPTY_SELECTION",
      "seam selection " + bkFormatValue(sel) + " matched no edges on target '" + p.part + "'",
      "Widen the angle or region, or verify base-mesh topology",
      { selection: sel });
  }
  return { selected: selected, selector: sel };
}

function bkTriangleOverlapArea(ta, tb) {
  let a0u = ta.u0, a0v = ta.v0, a1u = ta.u1, a1v = ta.v1, a2u = ta.u2, a2v = ta.v2;
  if (ta.signedArea < 0) {
    const tu = a1u, tv = a1v; a1u = a2u; a1v = a2v; a2u = tu; a2v = tv;
  }
  let b0u = tb.u0, b0v = tb.v0, b1u = tb.u1, b1v = tb.v1, b2u = tb.u2, b2v = tb.v2;
  if (tb.signedArea < 0) {
    const tu = b1u, tv = b1v; b1u = b2u; b1v = b2v; b2u = tu; b2v = tv;
  }
  let poly = [[a0u, a0v], [a1u, a1v], [a2u, a2v]];
  const edges = [[b0u, b0v, b1u, b1v], [b1u, b1v, b2u, b2v], [b2u, b2v, b0u, b0v]];
  for (let ei = 0; ei < 3; ei++) {
    if (poly.length === 0) return 0;
    const ax = edges[ei][0], ay = edges[ei][1], bx = edges[ei][2], by = edges[ei][3];
    const input = poly;
    poly = [];
    let prev = input[input.length - 1];
    let prevSide = (bx - ax) * (prev[1] - ay) - (by - ay) * (prev[0] - ax);
    let prevIn = prevSide >= 0;
    for (let i = 0; i < input.length; i++) {
      const cur = input[i];
      const side = (bx - ax) * (cur[1] - ay) - (by - ay) * (cur[0] - ax);
      const curIn = side >= 0;
      if (curIn !== prevIn) {
        const denom = prevSide - side;
        if (denom !== 0) {
          const t = prevSide / denom;
          poly.push([prev[0] + (cur[0] - prev[0]) * t, prev[1] + (cur[1] - prev[1]) * t]);
        }
      }
      if (curIn) poly.push([cur[0], cur[1]]);
      prev = cur;
      prevSide = side;
      prevIn = curIn;
    }
  }
  if (poly.length < 3) return 0;
  const ox = poly[0][0], oy = poly[0][1];
  let sum = 0;
  for (let i = 0; i < poly.length; i++) {
    const p0 = poly[i];
    const p1 = poly[(i + 1) % poly.length];
    const x0 = p0[0] - ox, y0 = p0[1] - oy;
    const x1 = p1[0] - ox, y1 = p1[1] - oy;
    sum += x0 * y1 - x1 * y0;
  }
  const area = Math.abs(sum) * 0.5;
  return bkIsFiniteNumber(area) && area > 0 ? area : 0;
}

// Exact SAT for two non-degenerate float32 UV triangles. Projection intervals
// are compared as BigInts, so shared edges, shared vertices and touching
// islands are distinguished from any positive-area intersection without a
// tolerance. Same-island and same-side folded pairs are not skipped.
function bkExactAxesSeparateOrTouch(xa, ya, xb, yb) {
  for (let ei = 0; ei < 3; ei++) {
    const ej = (ei + 1) % 3;
    const dx = xa[ej] - xa[ei];
    const dy = ya[ej] - ya[ei];
    if (dx === 0n && dy === 0n) return true;
    let a0 = dx * ya[0] - dy * xa[0];
    let a1 = dx * ya[1] - dy * xa[1];
    let a2 = dx * ya[2] - dy * xa[2];
    let amin = a0 < a1 ? a0 : a1;
    if (a2 < amin) amin = a2;
    let amax = a0 > a1 ? a0 : a1;
    if (a2 > amax) amax = a2;
    let b0 = dx * yb[0] - dy * xb[0];
    let b1 = dx * yb[1] - dy * xb[1];
    let b2 = dx * yb[2] - dy * xb[2];
    let bmin = b0 < b1 ? b0 : b1;
    if (b2 < bmin) bmin = b2;
    let bmax = b0 > b1 ? b0 : b1;
    if (b2 > bmax) bmax = b2;
    const lo = amin > bmin ? amin : bmin;
    const hi = amax < bmax ? amax : bmax;
    if (lo >= hi) return true;
  }
  return false;
}

function bkExactPositiveArea(ta, tb) {
  if (bkExactAxesSeparateOrTouch(ta.exX, ta.exY, tb.exX, tb.exY)) return false;
  if (bkExactAxesSeparateOrTouch(tb.exX, tb.exY, ta.exX, ta.exY)) return false;
  return true;
}

function bkCcwUvVerts(ta) {
  const v = [ta.u0, ta.v0, ta.u1, ta.v1, ta.u2, ta.v2];
  if (ta.exSign < 0) {
    const tu = v[2], tv = v[3];
    v[2] = v[4]; v[3] = v[5];
    v[4] = tu; v[5] = tv;
  }
  return v;
}

function bkRowInterval(verts, y) {
  let lo = -Infinity;
  let hi = Infinity;
  for (let ei = 0; ei < 3; ei++) {
    const ej = (ei + 1) % 3;
    const ax = verts[2 * ei], ay = verts[2 * ei + 1];
    const bx = verts[2 * ej], by = verts[2 * ej + 1];
    const dx = bx - ax;
    const dy = by - ay;
    const c = dx * (y - ay) + dy * ax;
    if (dy === 0) {
      if (!(c > 0)) return null;
    } else {
      const bound = c / dy;
      if (dy > 0) {
        if (bound < hi) hi = bound;
      } else {
        if (bound > lo) lo = bound;
      }
    }
  }
  return lo < hi ? [lo, hi] : null;
}

function bkExactPointStrictInTri(exX, exY, exSign, i, j, resolution, scale) {
  const twoScale = 1n << BigInt(scale);
  const twoRes = BigInt(2 * resolution);
  const px = BigInt(2 * i + 1) * twoScale;
  const py = BigInt(2 * j + 1) * twoScale;
  for (let ei = 0; ei < 3; ei++) {
    const ej = (ei + 1) % 3;
    const dx = exX[ej] - exX[ei];
    const dy = exY[ej] - exY[ei];
    const nx = px - twoRes * exX[ei];
    const ny = py - twoRes * exY[ei];
    const cross = dx * ny - dy * nx;
    if (exSign > 0) {
      if (cross <= 0n) return false;
    } else if (cross >= 0n) {
      return false;
    }
  }
  return true;
}

function bkIntersectionCenterHit(ta, tb, resolution, scale) {
  const a = bkCcwUvVerts(ta);
  const b = bkCcwUvVerts(tb);
  const minY = Math.max(Math.min(a[1], a[3], a[5]), Math.min(b[1], b[3], b[5]));
  const maxY = Math.min(Math.max(a[1], a[3], a[5]), Math.max(b[1], b[3], b[5]));
  if (!(minY < maxY)) return { hit: false, pixel: null, uv: null };
  let j0 = Math.floor(minY * resolution - 0.5) - 1;
  let j1 = Math.ceil(maxY * resolution - 0.5) + 1;
  if (j0 < 0) j0 = 0;
  if (j1 >= resolution) j1 = resolution - 1;
  const padPx = 1e-6;
  for (let j = j0; j <= j1; j++) {
    const y = (j + 0.5) / resolution;
    const ia = bkRowInterval(a, y);
    if (ia === null) continue;
    const ib = bkRowInterval(b, y);
    if (ib === null) continue;
    const L = ia[0] > ib[0] ? ia[0] : ib[0];
    const U = ia[1] < ib[1] ? ia[1] : ib[1];
    if (L > U + 1e-12) continue;
    let i0 = Math.floor(L * resolution - 0.5 - padPx) + 1;
    if (i0 < 0) i0 = 0;
    let i1 = Math.ceil(U * resolution - 0.5 + padPx) - 1;
    if (i1 >= resolution) i1 = resolution - 1;
    for (let i = i0; i <= i1; i++) {
      if (!bkExactPointStrictInTri(ta.exX, ta.exY, ta.exSign, i, j, resolution, scale)) continue;
      if (!bkExactPointStrictInTri(tb.exX, tb.exY, tb.exSign, i, j, resolution, scale)) continue;
      return { hit: true, pixel: [i, j], uv: [(i + 0.5) / resolution, (j + 0.5) / resolution] };
    }
  }
  return { hit: false, pixel: null, uv: null };
}

function bkOrient2D(ax, ay, bx, by, cx, cy) {
  return (bx - ax) * (cy - ay) - (by - ay) * (cx - ax);
}

function bkOnSegment2D(ax, ay, bx, by, px, py) {
  return px >= Math.min(ax, bx) - 1e-12 && px <= Math.max(ax, bx) + 1e-12 &&
    py >= Math.min(ay, by) - 1e-12 && py <= Math.max(ay, by) + 1e-12;
}

function bkSegmentsTouch(a, b) {
  const o1 = bkOrient2D(a[0], a[1], a[2], a[3], b[0], b[1]);
  const o2 = bkOrient2D(a[0], a[1], a[2], a[3], b[2], b[3]);
  const o3 = bkOrient2D(b[0], b[1], b[2], b[3], a[0], a[1]);
  const o4 = bkOrient2D(b[0], b[1], b[2], b[3], a[2], a[3]);
  const eps = 1e-12;
  if (((o1 > eps && o2 < -eps) || (o1 < -eps && o2 > eps)) &&
      ((o3 > eps && o4 < -eps) || (o3 < -eps && o4 > eps))) return true;
  if (Math.abs(o1) <= eps && bkOnSegment2D(a[0], a[1], a[2], a[3], b[0], b[1])) return true;
  if (Math.abs(o2) <= eps && bkOnSegment2D(a[0], a[1], a[2], a[3], b[2], b[3])) return true;
  if (Math.abs(o3) <= eps && bkOnSegment2D(b[0], b[1], b[2], b[3], a[0], a[1])) return true;
  if (Math.abs(o4) <= eps && bkOnSegment2D(b[0], b[1], b[2], b[3], a[2], a[3])) return true;
  return false;
}

function bkPointSegmentDist2(px, py, ax, ay, bx, by) {
  const dx = bx - ax;
  const dy = by - ay;
  const len2 = dx * dx + dy * dy;
  let t = 0;
  if (len2 > 1e-30) {
    t = ((px - ax) * dx + (py - ay) * dy) / len2;
    if (t < 0) t = 0;
    else if (t > 1) t = 1;
  }
  const qx = ax + dx * t;
  const qy = ay + dy * t;
  const ex = px - qx;
  const ey = py - qy;
  return ex * ex + ey * ey;
}

function bkSegmentDist2(a, b) {
  if (bkSegmentsTouch(a, b)) return 0;
  const d1 = bkPointSegmentDist2(a[0], a[1], b[0], b[1], b[2], b[3]);
  const d2 = bkPointSegmentDist2(a[2], a[3], b[0], b[1], b[2], b[3]);
  const d3 = bkPointSegmentDist2(b[0], b[1], a[0], a[1], a[2], a[3]);
  const d4 = bkPointSegmentDist2(b[2], b[3], a[0], a[1], a[2], a[3]);
  return Math.min(d1, d2, d3, d4);
}

function bkBuildUvReport(target, layerName, resolution, thresholds) {
  const scale = bkUnitScale();
  const worldMatrix = bkWorldMatrixMetric(target, scale);
  bkValidateWorldMatrix(worldMatrix, target.name);
  const me = target.data;
  const layerIndex = bkFindUvLayer(me, layerName);
  if (layerIndex < 0) {
    throw bkFail("UV_LAYER_NOT_FOUND",
      "target mesh '" + me.name + "' has no UV layer '" + layerName + "'",
      "Run unwrap first or pass an existing uv_layer name",
      { uv_layer: layerName, uv_layers: bkUvLayerNames(me) });
  }
  const topo = bkReadTopology(me);
  if (topo.nf === 0 || topo.nl === 0) {
    throw bkFail("EMPTY_MESH", "target part has no faces or loops to measure",
      "Choose a MESH part with faces and UV coordinates");
  }
  const uvData = bkReadUvLayerData(me, layerIndex);
  bkAssertFiniteUv(uvData, layerName);
  const exactScale = bkExactUvScale(uvData);
  const R = resolution;

  const wco = new Float64Array(topo.nv * 3);
  for (let vi = 0; vi < topo.nv; vi++) {
    const wp = bkWorldPoint(worldMatrix, topo.co[3 * vi], topo.co[3 * vi + 1], topo.co[3 * vi + 2]);
    if (!bkIsFiniteNumber(wp[0]) || !bkIsFiniteNumber(wp[1]) || !bkIsFiniteNumber(wp[2])) {
      throw bkFail("INVALID_GEOMETRY", "target world coordinates exceed the finite range",
        "Use smaller coordinates or repair the target transform", { vertex: vi });
    }
    wco[3 * vi] = wp[0];
    wco[3 * vi + 1] = wp[1];
    wco[3 * vi + 2] = wp[2];
  }

  let minU = Infinity, maxU = -Infinity, minV = Infinity, maxV = -Infinity;
  let borderUv = Infinity;
  for (let l = 0; l < topo.nl; l++) {
    const u = uvData[2 * l];
    const v = uvData[2 * l + 1];
    if (u < minU) minU = u;
    if (u > maxU) maxU = u;
    if (v < minV) minV = v;
    if (v > maxV) maxV = v;
    const d = Math.min(u, 1 - u, v, 1 - v);
    if (d < borderUv) borderUv = d;
  }

  me.calc_loop_triangles();
  const lt = me.loop_triangles;
  const ntri = lt.length;
  const triLoops = new Int32Array(ntri * 3);
  const triPoly = new Int32Array(ntri);
  if (ntri > 0) {
    lt.foreach_get("loops", triLoops);
    lt.foreach_get("polygon_index", triPoly);
  }
  const tris = new Array(ntri);
  let worldArea = 0;
  let uvArea = 0;
  let degUv = 0;
  let zeroWorld = 0;
  const degUvFaces = new Set();
  const zeroWorldFaces = new Set();
  for (let ti = 0; ti < ntri; ti++) {
    const l0 = triLoops[3 * ti], l1 = triLoops[3 * ti + 1], l2 = triLoops[3 * ti + 2];
    const poly = triPoly[ti];
    if (l0 < 0 || l1 < 0 || l2 < 0 || l0 >= topo.nl || l1 >= topo.nl || l2 >= topo.nl) {
      tris[ti] = null;
      continue;
    }
    const u0 = uvData[2 * l0], v0 = uvData[2 * l0 + 1];
    const u1 = uvData[2 * l1], v1 = uvData[2 * l1 + 1];
    const u2 = uvData[2 * l2], v2 = uvData[2 * l2 + 1];
    const signedUv = 0.5 * ((u1 - u0) * (v2 - v0) - (u2 - u0) * (v1 - v0));
    const uvA = Math.abs(signedUv);
    const iv0 = topo.loopVert[l0], iv1 = topo.loopVert[l1], iv2 = topo.loopVert[l2];
    if (iv0 < 0 || iv1 < 0 || iv2 < 0 || iv0 >= topo.nv || iv1 >= topo.nv || iv2 >= topo.nv) {
      tris[ti] = null;
      continue;
    }
    const wx0 = wco[3 * iv0], wy0 = wco[3 * iv0 + 1], wz0 = wco[3 * iv0 + 2];
    const wx1 = wco[3 * iv1], wy1 = wco[3 * iv1 + 1], wz1 = wco[3 * iv1 + 2];
    const wx2 = wco[3 * iv2], wy2 = wco[3 * iv2 + 1], wz2 = wco[3 * iv2 + 2];
    const ex1 = wx1 - wx0, ey1 = wy1 - wy0, ez1 = wz1 - wz0;
    const ex2 = wx2 - wx0, ey2 = wy2 - wy0, ez2 = wz2 - wz0;
    const cx = ey1 * ez2 - ez1 * ey2;
    const cy = ez1 * ex2 - ex1 * ez2;
    const cz = ex1 * ey2 - ey1 * ex2;
    const wA = 0.5 * Math.sqrt(cx * cx + cy * cy + cz * cz);
    if (!bkIsFiniteNumber(wA)) {
      throw bkFail("INVALID_GEOMETRY", "target triangle world area is not finite",
        "Repair vertex coordinates or object scale", { triangle: ti });
    }
    const exX = [bkExactUvInt(u0, exactScale), bkExactUvInt(u1, exactScale), bkExactUvInt(u2, exactScale)];
    const exY = [bkExactUvInt(v0, exactScale), bkExactUvInt(v1, exactScale), bkExactUvInt(v2, exactScale)];
    const exArea = (exX[1] - exX[0]) * (exY[2] - exY[0]) - (exY[1] - exY[0]) * (exX[2] - exX[0]);
    const rec = {
      l0: l0, l1: l1, l2: l2, poly: poly,
      u0: u0, v0: v0, u1: u1, v1: v1, u2: u2, v2: v2,
      signedArea: signedUv, ua: uvA, wa: wA,
      exX: exX, exY: exY, exSign: exArea > 0n ? 1 : (exArea < 0n ? -1 : 0),
      minU: Math.min(u0, u1, u2), maxU: Math.max(u0, u1, u2),
      minV: Math.min(v0, v1, v2), maxV: Math.max(v0, v1, v2)
    };
    tris[ti] = rec;
    worldArea += wA;
    uvArea += uvA;
    if (uvA <= BK_UV_AREA_EPS) {
      degUv++;
      if (poly >= 0) degUvFaces.add(poly);
    }
    if (wA <= BK_WORLD_AREA_EPS) {
      zeroWorld++;
      if (poly >= 0) zeroWorldFaces.add(poly);
    }
  }
  const pxPerM = uvArea > 0 && worldArea > 0
    ? R * Math.sqrt(uvArea / worldArea)
    : 0;

  // UV islands: faces connected across shared mesh edges whose loop UVs match.
  const parent = new Int32Array(topo.nf);
  for (let i = 0; i < topo.nf; i++) parent[i] = i;
  function find(i) {
    let r = i;
    while (parent[r] !== r) r = parent[r];
    while (parent[i] !== r) {
      const nxt = parent[i];
      parent[i] = r;
      i = nxt;
    }
    return r;
  }
  function union(a, b) {
    const ra = find(a), rb = find(b);
    if (ra !== rb) parent[rb] = ra;
  }
  for (let e = 0; e < topo.ne; e++) {
    const faces = topo.edgeFaces[e];
    if (faces.length !== 2) continue;
    const ea = faces[0], eb = faces[1];
    let a0 = ea.loop, a1 = ea.next, b0, b1;
    const va0 = topo.loopVert[a0], va1 = topo.loopVert[a1];
    const vb0 = topo.loopVert[eb.loop], vb1 = topo.loopVert[eb.next];
    if (va0 === vb0 && va1 === vb1) {
      b0 = eb.loop; b1 = eb.next;
    } else if (va0 === vb1 && va1 === vb0) {
      b0 = eb.next; b1 = eb.loop;
    } else {
      continue;
    }
    if (
      Math.abs(uvData[2 * a0] - uvData[2 * b0]) <= BK_ISLAND_UV_TOL &&
      Math.abs(uvData[2 * a0 + 1] - uvData[2 * b0 + 1]) <= BK_ISLAND_UV_TOL &&
      Math.abs(uvData[2 * a1] - uvData[2 * b1]) <= BK_ISLAND_UV_TOL &&
      Math.abs(uvData[2 * a1 + 1] - uvData[2 * b1 + 1]) <= BK_ISLAND_UV_TOL
    ) union(ea.face, eb.face);
  }
  const rootToIsland = new Map();
  const islandOfFace = new Int32Array(topo.nf);
  let islandCount = 0;
  for (let fi = 0; fi < topo.nf; fi++) {
    const root = find(fi);
    let id = rootToIsland.get(root);
    if (id === undefined) {
      id = islandCount++;
      rootToIsland.set(root, id);
    }
    islandOfFace[fi] = id;
  }
  const islands = new Array(islandCount);
  for (let i = 0; i < islandCount; i++) {
    islands[i] = {
      index: i, faces: 0, triangles: 0, worldArea: 0, uvArea: 0,
      minU: Infinity, maxU: -Infinity, minV: Infinity, maxV: -Infinity
    };
  }
  for (let fi = 0; fi < topo.nf; fi++) {
    const id = islandOfFace[fi];
    const isl = islands[id];
    isl.faces++;
    const start = topo.polyStart[fi], total = topo.polyTotal[fi];
    if (start < 0 || total <= 0 || start + total > topo.nl) continue;
    for (let k = 0; k < total; k++) {
      const u = uvData[2 * (start + k)], v = uvData[2 * (start + k) + 1];
      if (u < isl.minU) isl.minU = u;
      if (u > isl.maxU) isl.maxU = u;
      if (v < isl.minV) isl.minV = v;
      if (v > isl.maxV) isl.maxV = v;
    }
  }
  const islandSegments = new Array(islandCount);
  for (let i = 0; i < islandCount; i++) islandSegments[i] = [];
  for (let ti = 0; ti < ntri; ti++) {
    const tr = tris[ti];
    if (tr === null) continue;
    const poly = tr.poly;
    if (poly < 0 || poly >= topo.nf) continue;
    const id = islandOfFace[poly];
    if (id < 0 || id >= islandCount) continue;
    const isl = islands[id];
    isl.triangles++;
    isl.worldArea += tr.wa;
    isl.uvArea += tr.ua;
    const segs = islandSegments[id];
    segs.push([tr.u0, tr.v0, tr.u1, tr.v1]);
    segs.push([tr.u1, tr.v1, tr.u2, tr.v2]);
    segs.push([tr.u2, tr.v2, tr.u0, tr.v0]);
  }
  const islandItems = [];
  let islandMinDensity = Infinity;
  let islandMaxDensity = -Infinity;
  for (let i = 0; i < islandCount; i++) {
    const isl = islands[i];
    const density = isl.worldArea > 0 && isl.uvArea > 0
      ? R * Math.sqrt(isl.uvArea / isl.worldArea)
      : 0;
    isl.density = density;
    if (density < islandMinDensity) islandMinDensity = density;
    if (density > islandMaxDensity) islandMaxDensity = density;
  }
  const islandMinPxPerM = islandCount > 0 && bkIsFiniteNumber(islandMinDensity) ? islandMinDensity : 0;
  const islandMaxPxPerM = islandCount > 0 && bkIsFiniteNumber(islandMaxDensity) ? islandMaxDensity : 0;
  const itemLimit = Math.min(islandCount, BK_MAX_ISLAND_ITEMS);
  for (let i = 0; i < itemLimit; i++) {
    const isl = islands[i];
    const density = isl.density;
    const bminU = bkIsFiniteNumber(isl.minU) ? isl.minU : 0;
    const bmaxU = bkIsFiniteNumber(isl.maxU) ? isl.maxU : 0;
    const bminV = bkIsFiniteNumber(isl.minV) ? isl.minV : 0;
    const bmaxV = bkIsFiniteNumber(isl.maxV) ? isl.maxV : 0;
    islandItems.push({
      index: i,
      faces: isl.faces,
      triangles: isl.triangles,
      world_area_m2: bkClean(isl.worldArea),
      uv_area: bkClean(isl.uvArea),
      px_per_m: bkClean(density),
      bounds: {
        min: [bkClean(bminU), bkClean(bminV)],
        max: [bkClean(bmaxU), bkClean(bmaxV)],
        size: [bkClean(bmaxU - bminU), bkClean(bmaxV - bminV)]
      }
    });
  }

  // Minimum gap between distinct UV islands, measured in UV units.
  let islandGapPx = null;
  let islandGapPair = null;
  if (islandCount > 1) {
    let best2 = Infinity;
    for (let a = 0; a < islandCount; a++) {
      const A = islands[a];
      for (let b = a + 1; b < islandCount; b++) {
        if (best2 === 0) break;
        const B = islands[b];
        const bdx = Math.max(0, A.minU - B.maxU, B.minU - A.maxU);
        const bdy = Math.max(0, A.minV - B.maxV, B.minV - A.maxV);
        if (bdx * bdx + bdy * bdy >= best2) continue;
        const segsA = islandSegments[a];
        const segsB = islandSegments[b];
        for (let i = 0; i < segsA.length && best2 > 0; i++) {
          const sa = segsA[i];
          const saMinU = Math.min(sa[0], sa[2]), saMaxU = Math.max(sa[0], sa[2]);
          const saMinV = Math.min(sa[1], sa[3]), saMaxV = Math.max(sa[1], sa[3]);
          for (let j = 0; j < segsB.length; j++) {
            const sb = segsB[j];
            const sbMinU = Math.min(sb[0], sb[2]), sbMaxU = Math.max(sb[0], sb[2]);
            const sbMinV = Math.min(sb[1], sb[3]), sbMaxV = Math.max(sb[1], sb[3]);
            const sdx = Math.max(0, saMinU - sbMaxU, sbMinU - saMaxU);
            const sdy = Math.max(0, saMinV - sbMaxV, sbMinV - saMaxV);
            if (sdx * sdx + sdy * sdy >= best2) continue;
            const d2 = bkSegmentDist2(sa, sb);
            if (d2 < best2) {
              best2 = d2;
              islandGapPair = [a, b];
              if (best2 === 0) break;
            }
          }
        }
      }
      if (best2 === 0) break;
    }
    if (best2 !== Infinity) islandGapPx = bkClean(Math.sqrt(best2) * R);
  }
  const borderUvReport = (borderUv < 0 && borderUv >= -BK_UV_BOUNDS_EPS) ? 0 : borderUv;
  const borderPx = bkClean(borderUvReport * R);
  const marginMinPx = islandGapPx === null ? borderPx : bkClean(Math.min(borderPx, islandGapPx));

  // UV corners outside the [0,1] canvas beyond a float32-noise tolerance.
  const oobFaces = new Set();
  let oobLoops = 0;
  let maxOverflowUv = 0;
  const oobSamples = [];
  for (let l = 0; l < topo.nl; l++) {
    const u = uvData[2 * l];
    const v = uvData[2 * l + 1];
    const ov = Math.max(0, -u, u - 1, -v, v - 1);
    if (ov > BK_UV_BOUNDS_EPS) {
      oobLoops++;
      const fi = topo.loopPoly[l];
      if (fi >= 0) oobFaces.add(fi);
      if (ov > maxOverflowUv) maxOverflowUv = ov;
      if (oobSamples.length < BK_MAX_REPORT_SAMPLES) {
        oobSamples.push({
          loop: l,
          face: fi,
          u: bkClean(u),
          v: bkClean(v),
          overflow_px: bkClean(ov * R)
        });
      }
    }
  }

  // Triangle-pair overlap: every exact positive-area intersection is reported
  // and blocks by default, with no area or tolerance exemption. Shared edges,
  // vertices and touching islands are excluded by exact SAT. Strict common pixel
  // centers at the declared resolution are recorded as sampling evidence only.
  const candidates = [];
  for (let ti = 0; ti < ntri; ti++) {
    const tr = tris[ti];
    if (tr !== null && tr.ua > BK_UV_AREA_EPS) candidates.push(ti);
  }
  candidates.sort((a, b) => (tris[a].minU - tris[b].minU) || (a - b));
  let overlapPairs = 0;
  let centerHitPairs = 0;
  let overlapTotalArea = 0;
  let maxOverlapArea = 0;
  const overlapFaces = new Set();
  const overlapIslandPairs = new Set();
  const overlapSamples = [];
  for (let i = 0; i < candidates.length; i++) {
    const ta = tris[candidates[i]];
    for (let j = i + 1; j < candidates.length; j++) {
      const tb = tris[candidates[j]];
      if (tb.minU >= ta.maxU) break;
      if (tb.maxU <= ta.minU) continue;
      if (tb.minV >= ta.maxV || tb.maxV <= ta.minV) continue;
      if (!bkExactPositiveArea(ta, tb)) continue;
      const area = bkTriangleOverlapArea(ta, tb);
      const center = bkIntersectionCenterHit(ta, tb, R, exactScale);
      overlapPairs++;
      if (center.hit) centerHitPairs++;
      overlapTotalArea += area;
      if (area > maxOverlapArea) maxOverlapArea = area;
      const polyA = ta.poly;
      const polyB = tb.poly;
      if (polyA >= 0) overlapFaces.add(polyA);
      if (polyB >= 0) overlapFaces.add(polyB);
      const ia = (polyA >= 0 && polyA < topo.nf) ? islandOfFace[polyA] : -1;
      const ib = (polyB >= 0 && polyB < topo.nf) ? islandOfFace[polyB] : -1;
      if (ia >= 0 && ib >= 0) {
        const lo = ia < ib ? ia : ib;
        const hi = ia < ib ? ib : ia;
        overlapIslandPairs.add(lo + ":" + hi);
      }
      if (overlapSamples.length < BK_MAX_REPORT_SAMPLES) {
        overlapSamples.push({
          triangle_a: candidates[i],
          triangle_b: candidates[j],
          face_a: polyA,
          face_b: polyB,
          island_a: ia,
          island_b: ib,
          area_uv: bkClean(area),
          area_px: bkClean(area * R * R),
          center_hit: center.hit,
          center_pixel: center.hit ? center.pixel : null,
          center_uv: center.hit ? [bkClean(center.uv[0]), bkClean(center.uv[1])] : null
        });
      }
    }
  }

  const minMarginPx = thresholds && bkIsFiniteNumber(thresholds.min_margin_px) ? thresholds.min_margin_px : 0;
  const minPxPerM = thresholds && bkIsFiniteNumber(thresholds.min_px_per_m) ? thresholds.min_px_per_m : 0;
  const marginTolPx = Math.max(0.01, BK_UV_BOUNDS_EPS * R);
  const inBounds = oobFaces.size === 0;
  const noOverlap = overlapPairs === 0;
  const noDegenerateUv = degUv === 0;
  const noZeroWorldArea = zeroWorld === 0;
  const marginOk = marginMinPx >= minMarginPx - marginTolPx;
  const densityRmsOk = uvArea > 0 && worldArea > 0 && pxPerM >= minPxPerM - 1e-9;
  const densityMinIslandOk = islandCount > 0 && islandMinPxPerM >= minPxPerM - 1e-9;
  const densityOk = densityRmsOk && densityMinIslandOk;
  return {
    uv_layer: layerName,
    uv_layers: bkUvLayerNames(me),
    resolution: R,
    units: "meters",
    mesh: {
      name: me.name,
      id: bkSimpleProp(me, "bk_id"),
      vertices: topo.nv,
      edges: topo.ne,
      faces: topo.nf,
      loops: topo.nl,
      triangles: ntri
    },
    bounds: {
      min: [bkClean(minU), bkClean(minV)],
      max: [bkClean(maxU), bkClean(maxV)],
      size: [bkClean(maxU - minU), bkClean(maxV - minV)]
    },
    world_area_m2: bkClean(worldArea),
    uv_area: bkClean(uvArea),
    px_per_m: bkClean(pxPerM),
    triangles: {
      total: ntri,
      degenerate_uv: degUv,
      degenerate_uv_faces: Array.from(degUvFaces).sort((a, b) => a - b),
      zero_world_area: zeroWorld,
      zero_world_area_faces: Array.from(zeroWorldFaces).sort((a, b) => a - b)
    },
    islands: {
      count: islandCount,
      truncated: islandCount > BK_MAX_ISLAND_ITEMS,
      min_px_per_m: bkClean(islandMinPxPerM),
      max_px_per_m: bkClean(islandMaxPxPerM),
      items: islandItems
    },
    margin: {
      border_px: borderPx,
      island_gap_px: islandGapPx,
      min_px: marginMinPx,
      island_gap_pair: islandGapPair
    },
    out_of_bounds: {
      face_count: oobFaces.size,
      loop_count: oobLoops,
      min_u: bkClean(minU),
      max_u: bkClean(maxU),
      min_v: bkClean(minV),
      max_v: bkClean(maxV),
      max_overflow_px: bkClean(maxOverflowUv * R),
      tolerance_uv: BK_UV_BOUNDS_EPS,
      samples: oobSamples
    },
    overlap: {
      pair_count: overlapPairs,
      face_count: overlapFaces.size,
      island_pair_count: overlapIslandPairs.size,
      total_area_uv: bkClean(overlapTotalArea),
      total_area_px: bkClean(overlapTotalArea * R * R),
      max_area_uv: bkClean(maxOverlapArea),
      center_hit_pairs: centerHitPairs,
      center_miss_pairs: overlapPairs - centerHitPairs,
      center_is_sampler_guarantee: false,
      samples: overlapSamples
    },
    checks: {
      in_bounds: inBounds,
      no_overlap: noOverlap,
      no_degenerate_uv: noDegenerateUv,
      no_zero_world_area: noZeroWorldArea,
      margin_ok: marginOk,
      density_rms_ok: densityRmsOk,
      density_min_island_ok: densityMinIslandOk,
      density_ok: densityOk,
      all_ok: inBounds && noOverlap && marginOk && densityOk && noDegenerateUv && noZeroWorldArea,
      thresholds: {
        min_margin_px: bkClean(minMarginPx),
        min_px_per_m: bkClean(minPxPerM)
      },
      margin_tolerance_px: bkClean(marginTolPx)
    }
  };
}

function bkPlanUv(rawParams) {
  const p = bkResolveParams(rawParams);
  const target = bkResolveMeshPart(p.part, "part");
  const unitScale = bkUnitScale();
  const worldMatrix = bkWorldMatrixMetric(target, unitScale);
  bkValidateWorldMatrix(worldMatrix, target.name);
  const me = target.data;
  if (!me) {
    throw bkFail("INVALID_TARGET", "target part '" + p.part + "' has no mesh data",
      "Choose a MESH part with mesh data");
  }
  const topo = bkReadTopology(me);
  if (topo.nf === 0 || topo.nl === 0) {
    throw bkFail("EMPTY_MESH", "target part '" + p.part + "' has no faces or loops",
      "Choose a MESH part with faces and loops; rebuild empty geometry first",
      { vertices: topo.nv, edges: topo.ne, faces: topo.nf, loops: topo.nl });
  }
  const plan = {
    params: p,
    targetOb: target,
    unitScale: unitScale,
    part: bkPartInfo(target, p.part),
    meshBefore: bkCaptureMeshBefore(target)
  };
  bkValidateWorldGeometry(topo, worldMatrix, p.part);

  if (p.op === "seams") {
    const resolved = bkResolveSeamSelection(p, topo, worldMatrix, unitScale);
    const selected = resolved.selected;
    let seamCountBefore = 0;
    for (let e = 0; e < topo.ne; e++) if (topo.seamFlags[e]) seamCountBefore++;
    const changes = [];
    for (let i = 0; i < selected.length; i++) {
      const e = selected[i];
      const isSeam = !!topo.seamFlags[e];
      if ((p.mode === "mark" && !isSeam) || (p.mode === "clear" && isSeam)) changes.push(e);
    }
    let reportLayerName = null;
    if (me.uv_layers.length > 0) {
      const idx = bkActiveUvLayerIndex(me);
      if (idx >= 0) {
        reportLayerName = String(me.uv_layers[idx].name);
        bkAssertFiniteUv(bkReadUvLayerData(me, idx), reportLayerName);
      }
    }
    plan.changes = changes;
    plan.reportLayerName = reportLayerName;
    plan.derived = {
      mode: p.mode,
      selector: resolved.selector,
      selected_count: selected.length,
      selected_samples: selected.slice(0, BK_MAX_SEAM_SAMPLES),
      changed_count: changes.length,
      seam_count_before: seamCountBefore,
      seam_count_after: p.mode === "mark" ? seamCountBefore + changes.length : seamCountBefore - changes.length,
      total_edges: topo.ne
    };
    return plan;
  }

  if (p.op === "unwrap") {
    let layerName = p.uv_layer;
    let layerIndex = -1;
    let createLayer = false;
    if (layerName === null) {
      if (me.uv_layers.length > 0) {
        layerIndex = bkActiveUvLayerIndex(me);
        layerName = String(me.uv_layers[layerIndex].name);
      } else {
        layerName = BK_DEFAULT_UV_LAYER;
        createLayer = true;
      }
    } else {
      layerIndex = bkFindUvLayer(me, layerName);
      if (layerIndex < 0) createLayer = true;
    }
    plan.layerName = layerName;
    plan.createLayer = createLayer;
    plan.layerIndexBefore = layerIndex;
    plan.derived = {
      method: p.method,
      resolution: p.resolution,
      margin_px: p.margin_px,
      margin_uv: bkClean(p.margin_px / p.resolution),
      uv_layer: layerName,
      created_layer: createLayer
    };
    if (p.method === "smart_project") plan.derived.angle_limit_deg = p.angle_limit_deg;
    return plan;
  }

  if (p.op === "pack") {
    let layerName = p.uv_layer;
    let layerIndex = -1;
    if (layerName === null) {
      if (me.uv_layers.length === 0) {
        throw bkFail("UV_LAYER_NOT_FOUND", "target part '" + p.part + "' has no UV layer to pack",
          "Run unwrap first or pass an existing uv_layer name",
          { uv_layers: bkUvLayerNames(me) });
      }
      layerIndex = bkActiveUvLayerIndex(me);
      layerName = String(me.uv_layers[layerIndex].name);
    } else {
      layerIndex = bkFindUvLayer(me, layerName);
      if (layerIndex < 0) {
        throw bkFail("UV_LAYER_NOT_FOUND", "target part '" + p.part + "' has no UV layer '" + layerName + "'",
          "Run unwrap first or pass an existing uv_layer name",
          { uv_layer: layerName, uv_layers: bkUvLayerNames(me) });
      }
    }
    bkAssertFiniteUv(bkReadUvLayerData(me, layerIndex), layerName);
    plan.layerName = layerName;
    plan.createLayer = false;
    plan.layerIndexBefore = layerIndex;
    plan.derived = {
      uv_layer: layerName,
      resolution: p.resolution,
      margin_px: p.margin_px,
      margin_uv: bkClean(p.margin_px / p.resolution),
      rotate: p.rotate,
      scale: p.scale
    };
    return plan;
  }

  let layerName = p.uv_layer;
  let layerIndex = -1;
  if (layerName === null) {
    if (me.uv_layers.length === 0) {
      throw bkFail("UV_LAYER_NOT_FOUND", "target part '" + p.part + "' has no UV layer to report",
        "Run unwrap first or pass an existing uv_layer name",
        { uv_layers: bkUvLayerNames(me) });
    }
    layerIndex = bkActiveUvLayerIndex(me);
    layerName = String(me.uv_layers[layerIndex].name);
  } else {
    layerIndex = bkFindUvLayer(me, layerName);
    if (layerIndex < 0) {
      throw bkFail("UV_LAYER_NOT_FOUND", "target part '" + p.part + "' has no UV layer '" + layerName + "'",
        "Run unwrap first or pass an existing uv_layer name",
        { uv_layer: layerName, uv_layers: bkUvLayerNames(me) });
    }
  }
  bkAssertFiniteUv(bkReadUvLayerData(me, layerIndex), layerName);
  plan.layerName = layerName;
  plan.createLayer = false;
  plan.layerIndexBefore = layerIndex;
  plan.derived = {
    uv_layer: layerName,
    resolution: p.resolution,
    min_margin_px: p.min_margin_px,
    min_px_per_m: p.min_px_per_m
  };
  return plan;
}

function bkRunUvOperator(target, plan, layerIndex) {
  const p = plan.params;
  const me = target.data;
  const sceneObjects = [];
  for (const ob of C.scene.objects) sceneObjects.push(ob);
  const selStates = [];
  for (let i = 0; i < sceneObjects.length; i++) {
    let selected = false;
    try {
      selected = !!sceneObjects[i].select_get();
    } catch (err) {
      selected = false;
    }
    selStates.push(selected);
  }
  const prevActive = C.view_layer.objects.active;
  const prevActiveIndex = me.uv_layers.active_index;
  let opResult = null;
  let opError = null;
  try {
    for (let i = 0; i < sceneObjects.length; i++) {
      try {
        if (sceneObjects[i].select_get()) sceneObjects[i].select_set(false);
      } catch (err) {}
    }
    target.select_set(true);
    C.view_layer.objects.active = target;
    me.uv_layers.active_index = layerIndex;
    bpy.ops.object.mode_set({mode: "EDIT"});
    bpy.ops.mesh.select_all({action: "SELECT"});
    if (p.op === "unwrap") {
      if (p.method === "smart_project") {
        opResult = bpy.ops.uv.smart_project({
          angle_limit: p.angle_limit_deg * Math.PI / 180,
          island_margin: p.margin_px / p.resolution,
          correct_aspect: false,
          scale_to_bounds: false
        });
      } else {
        opResult = bpy.ops.uv.unwrap({
          method: p.method,
          margin: p.margin_px / p.resolution
        });
      }
    } else if (p.op === "pack") {
      opResult = bpy.ops.uv.pack_islands({
        rotate: p.rotate,
        scale: p.scale,
        margin: p.margin_px / p.resolution,
        margin_method: "FRACTION"
      });
    } else {
      throw bkFail("INTERNAL_ERROR", "unsupported UV operator op '" + p.op + "'",
        "Report this as a uv.js bug");
    }
    bpy.ops.object.mode_set({mode: "OBJECT"});
  } catch (err) {
    opError = err;
    try {
      if (target.mode !== "OBJECT") bpy.ops.object.mode_set({mode: "OBJECT"});
    } catch (err2) {}
    try {
      me.uv_layers.active_index = prevActiveIndex;
    } catch (err3) {}
  } finally {
    try {
      if (target.mode !== "OBJECT") bpy.ops.object.mode_set({mode: "OBJECT"});
    } catch (err4) {}
    for (let i = 0; i < sceneObjects.length; i++) {
      try {
        if (!!sceneObjects[i].select_get() !== selStates[i]) sceneObjects[i].select_set(selStates[i]);
      } catch (err5) {}
    }
    try {
      C.view_layer.objects.active = prevActive;
    } catch (err6) {}
  }
  if (opError !== null) {
    if (opError && opError.bkUv) throw opError;
    const text = String(opError && (opError.bkMessage || opError.message || opError));
    throw bkFail("OPERATOR_FAILED", "uv " + p.op + " operator failed: " + text,
      "Check mesh topology, seams and UV layer state, then retry on a fresh copy",
      { cause: text });
  }
  return opResult;
}

function bkUvSuccess(plan, changed, readOnly, derived, report, meshMeta) {
  const target = plan.targetOb;
  const me = target.data;
  let label = bkLabelValue(target, target["bk_label"]);
  if (typeof label !== "string" || label.length === 0) label = target.name;
  return {
    ok: true,
    changed: changed,
    read_only: readOnly,
    generator: BK_GENERATOR,
    schema: BK_SCHEMA,
    operation: plan.params.op,
    params: plan.params,
    units: "meters",
    axes: { up: "Z", width: "X", front: "-Y" },
    part: {
      id: plan.params.part,
      name: target.name,
      label: label,
      type: "MESH",
      mesh_name: me.name,
      materials: bkMeshMaterialNames(me)
    },
    mesh: meshMeta,
    derived: derived,
    report: report
  };
}

function bkCommitUvPlan(plan) {
  if (!plan || !plan.params || !plan.targetOb || !plan.derived || !plan.meshBefore) {
    throw bkFail("INTERNAL_ERROR",
      "bkCommitUvPlan requires a plan from bkPlanUv or bkPreflightUv",
      "Report this as a uv.js bug");
  }
  const p = plan.params;
  const target = bkResolveMeshPart(p.part, "part");
  if (target !== plan.targetOb) {
    throw bkFail("TARGET_CHANGED", "target part '" + p.part + "' changed identity after UV preflight",
      "Re-run the operation on the current scene target");
  }
  const scale = bkUnitScale();
  if (Math.abs(scale - plan.unitScale) > 1e-12) {
    throw bkFail("INVALID_TARGET", "scene unit scale changed after UV preflight",
      "Re-run the operation without changing scene units in between");
  }
  const worldMatrix = bkWorldMatrixMetric(target, scale);
  bkValidateWorldMatrix(worldMatrix, target.name);
  let me = target.data;
  if (!me) {
    throw bkFail("INVALID_TARGET", "target part '" + p.part + "' has no mesh data",
      "Choose a MESH part with mesh data");
  }

  if (p.op === "report") {
    const report = bkBuildUvReport(target, plan.layerName, p.resolution, {
      min_margin_px: p.min_margin_px,
      min_px_per_m: p.min_px_per_m
    });
    return bkUvSuccess(plan, false, true, plan.derived,
      report, bkMeshMeta(plan.meshBefore, target, false));
  }

  if (p.op === "seams") {
    const changes = plan.changes || [];
    let copied = false;
    if (changes.length > 0) {
      me = target.data;
      if (bkNeedsMeshCopy(me, target)) {
        bkCopyMeshOnWrite(target);
        copied = true;
        me = target.data;
      }
      for (let i = 0; i < changes.length; i++) {
        const e = changes[i];
        if (e < 0 || e >= me.edges.length) {
          throw bkFail("TARGET_CHANGED", "target mesh edge layout changed after UV preflight",
            "Re-run the seams operation on the current mesh");
        }
        me.edges[e].use_seam = p.mode === "mark";
      }
      me.update();
      C.view_layer.update();
    }
    let actualSeams = 0;
    for (let e = 0; e < me.edges.length; e++) if (me.edges[e].use_seam) actualSeams++;
    let report = null;
    if (plan.reportLayerName !== null && plan.reportLayerName !== undefined) {
      report = bkBuildUvReport(target, plan.reportLayerName, BK_DEFAULT_RESOLUTION, {
        min_margin_px: 0,
        min_px_per_m: 0
      });
    }
    const derived = {
      mode: plan.derived.mode,
      selector: plan.derived.selector,
      selected_count: plan.derived.selected_count,
      selected_samples: plan.derived.selected_samples.slice(),
      changed_count: plan.derived.changed_count,
      seam_count_before: plan.derived.seam_count_before,
      seam_count_after: actualSeams,
      total_edges: plan.derived.total_edges
    };
    return bkUvSuccess(plan, changes.length > 0, false, derived, report,
      bkMeshMeta(plan.meshBefore, target, copied));
  }

  let copied = false;
  me = target.data;
  if (bkNeedsMeshCopy(me, target)) {
    bkCopyMeshOnWrite(target);
    copied = true;
    me = target.data;
  }
  let layerIndex = bkFindUvLayer(me, plan.layerName);
  let createdLayer = false;
  if (plan.createLayer) {
    if (layerIndex >= 0) {
      throw bkFail("TARGET_CHANGED", "UV layer '" + plan.layerName + "' already exists after UV preflight",
        "Re-run the operation on the current scene");
    }
    const layer = me.uv_layers.new({ name: plan.layerName });
    if (!layer || String(layer.name) !== plan.layerName) {
      throw bkFail("COLLISION",
        "UV layer name '" + plan.layerName + "' was reassigned to '" + (layer ? String(layer.name) : "") + "'",
        "Choose a different uv_layer name",
        { requested: plan.layerName, actual: layer ? String(layer.name) : null });
    }
    layerIndex = bkFindUvLayer(me, plan.layerName);
    if (layerIndex < 0) {
      throw bkFail("INTERNAL_ERROR", "created UV layer '" + plan.layerName + "' is missing",
        "Report this as a uv.js bug");
    }
    createdLayer = true;
  } else if (layerIndex < 0) {
    throw bkFail("UV_LAYER_NOT_FOUND",
      "target mesh '" + me.name + "' has no UV layer '" + plan.layerName + "'",
      "Run unwrap first or pass an existing uv_layer name",
      { uv_layer: plan.layerName, uv_layers: bkUvLayerNames(me) });
  }
  const opResult = bkRunUvOperator(target, plan, layerIndex);
  if (String(opResult) !== "FINISHED") {
    throw bkFail("OPERATOR_FAILED",
      "uv " + p.op + " operator returned " + String(opResult),
      "Check mesh topology and UV layer state, then retry on a fresh copy",
      { result: String(opResult) });
  }
  me = target.data;
  me.uv_layers.active_index = layerIndex;
  me.update();
  C.view_layer.update();
  const report = bkBuildUvReport(target, plan.layerName, p.resolution, {
    min_margin_px: 0,
    min_px_per_m: 0
  });
  const derived = {
    resolution: plan.derived.resolution,
    margin_px: plan.derived.margin_px,
    margin_uv: plan.derived.margin_uv,
    uv_layer: plan.layerName,
    created_layer: createdLayer,
    operator: String(opResult)
  };
  if (p.op === "unwrap") {
    derived.method = plan.derived.method;
    if (plan.derived.method === "smart_project") derived.angle_limit_deg = plan.derived.angle_limit_deg;
  }
  if (p.op === "pack") {
    derived.rotate = p.rotate;
    derived.scale = p.scale;
  }
  return bkUvSuccess(plan, true, false, derived, report,
    bkMeshMeta(plan.meshBefore, target, copied));
}

function bkPreflightUv(rawParams) {
  try {
    const plan = bkPlanUv(rawParams);
    return {
      ok: true,
      changed: false,
      operation: plan.params.op,
      plan: plan
    };
  } catch (err) {
    if (err && err.bkUv) return bkFailure(err);
    throw err;
  }
}

function bkRunUv(rawParams) {
  const preflight = bkPreflightUv(rawParams);
  if (!preflight.ok) return preflight;
  return bkCommitUvPlan(preflight.plan);
}

return bkRunUv(params);
