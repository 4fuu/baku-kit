"use strict";

// Baku Kit pattern arrays and seeded surface scatter (Baku Psychoscript, ba script.run).
//
// Interface: params = options + op + part.
//   op: "radial" | "path" | "scatter"
//   part: unique nonempty string bk_id of an active-scene MESH source part
//   scatter surface: optional target MESH bk_id (default: part)
// See docs/pattern.md for options, results, naming and failure conventions.
//
// Units are metres in world space. Source geometry is read through its world
// matrix and METRIC unit scale; the source object and mesh are never modified.
// Stable IDs derive from op, source bk_id and a 1-based 4-digit index.
//
// All validation, sampling, transform building and name/ID collision preflight
// run before the first scene write. Those failures return
// {ok:false, changed:false, error:{code,message,hint,details?}}. Once commit
// starts, failures throw so script.run rolls the whole write batch back.

const BK_GENERATOR = "baku-kit/pattern";
const BK_SCHEMA = 1;
const BK_ID_BASE = "baku-kit/pattern/v1";
const BK_OPERATIONS = ["radial", "path", "scatter"];
const BK_COMMON_KEYS = ["op", "part", "label"];
const BK_OP_KEYS = {
  radial: ["count", "axis", "pivot", "angle_deg", "start_angle_deg", "rotate"],
  path: ["count", "path", "closed", "align", "up"],
  scatter: ["count", "seed", "align", "offset", "surface"]
};
const BK_MAX_COUNT = 1024;
const BK_MAX_PATH_POINTS = 1024;
const BK_EPSILON = 1e-12;
const BK_AXIS_EPSILON = 1e-9;
const BK_DEGENERATE_FACTOR = 64 * Number.EPSILON;
const bkFloat32Scratch = new Float32Array(1);

// ---------------------------------------------------------------------------
// Errors, coercion and validation
// ---------------------------------------------------------------------------

function bkFail(code, message, hint, details) {
  const err = new Error("pattern: " + message);
  err.bkPattern = true;
  err.bkCode = code;
  err.bkMessage = message;
  err.bkHint = hint;
  err.bkDetails = details;
  return err;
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

function bkResolveFiniteNumber(source, key, fallback, hint) {
  if (source[key] === undefined || source[key] === null) return fallback;
  if (!bkIsFiniteNumber(source[key])) {
    throw bkFail("INVALID_OPTION",
      key + " must be a finite number (got " + bkFormatValue(source[key]) + ")",
      hint || ("Pass a finite number for " + key),
      { option: key });
  }
  return bkClean(source[key]);
}

function bkResolveVec3(raw, key, hint, nonzero) {
  if (!Array.isArray(raw) || raw.length !== 3 ||
      !bkIsFiniteNumber(raw[0]) || !bkIsFiniteNumber(raw[1]) || !bkIsFiniteNumber(raw[2])) {
    throw bkFail("INVALID_OPTION",
      key + " must be a finite [x,y,z] vector in metres (got " + bkFormatValue(raw) + ")",
      hint || ("Pass three finite numbers for " + key),
      { option: key });
  }
  const out = [bkClean(raw[0]), bkClean(raw[1]), bkClean(raw[2])];
  if (nonzero) {
    const len = Math.sqrt(out[0] * out[0] + out[1] * out[1] + out[2] * out[2]);
    if (!Number.isFinite(len) || len < BK_AXIS_EPSILON) {
      throw bkFail("INVALID_OPTION",
        key + " must be a nonzero [x,y,z] vector (got " + bkFormatValue(raw) + ")",
        hint || ("Pass a nonzero direction for " + key),
        { option: key });
    }
  }
  return out;
}

function bkResolveCount(source) {
  if (source.count === undefined || source.count === null) {
    throw bkFail("INVALID_PARAMS", "count is required",
      "Pass the number of generated copies as an integer from 1 to " + BK_MAX_COUNT,
      { option: "count" });
  }
  if (!bkIsFiniteNumber(source.count) || !Number.isInteger(source.count) ||
      source.count < 1 || source.count > BK_MAX_COUNT) {
    throw bkFail("INVALID_OPTION",
      "count must be an integer from 1 to " + BK_MAX_COUNT + " (got " + bkFormatValue(source.count) + ")",
      "Pass a whole number of copies up to " + BK_MAX_COUNT,
      { option: "count" });
  }
  return source.count;
}

function bkResolveSeed(source) {
  if (source.seed === undefined || source.seed === null) return 0;
  if (!bkIsFiniteNumber(source.seed) || !Number.isInteger(source.seed) ||
      source.seed < 0 || source.seed > 4294967295) {
    throw bkFail("INVALID_OPTION",
      "seed must be an integer from 0 to 4294967295 (got " + bkFormatValue(source.seed) + ")",
      "Pass a non-negative 32-bit integer seed; the same seed reproduces the same sample points",
      { option: "seed" });
  }
  return source.seed;
}

function bkValidatePath(raw, closed) {
  if (!Array.isArray(raw)) {
    throw bkFail("INVALID_PATH", "path is required and must be an array of [x,y,z] points",
      "Pass path as [[x,y,z], ...] in world metres with at least " + (closed ? 3 : 2) + " points");
  }
  const minPoints = closed ? 3 : 2;
  if (raw.length < minPoints) {
    throw bkFail("INVALID_PATH",
      "path must contain at least " + minPoints + " points for " + (closed ? "a closed" : "an open") +
        " path (got " + raw.length + ")",
      "Provide distinct path points in world metres", { points: raw.length });
  }
  if (raw.length > BK_MAX_PATH_POINTS) {
    throw bkFail("INVALID_PATH",
      "path has " + raw.length + " points; maximum is " + BK_MAX_PATH_POINTS,
      "Simplify the path or split the array into multiple operations", { points: raw.length });
  }
  const points = [];
  for (let i = 0; i < raw.length; i++) {
    const p = raw[i];
    if (!Array.isArray(p) || p.length !== 3 ||
        !bkIsFiniteNumber(p[0]) || !bkIsFiniteNumber(p[1]) || !bkIsFiniteNumber(p[2])) {
      throw bkFail("INVALID_PATH",
        "path point " + i + " must be a finite [x,y,z] triple (got " + bkFormatValue(p) + ")",
        "Every path point needs three finite numbers in world metres", { index: i });
    }
    points.push([bkClean(p[0]), bkClean(p[1]), bkClean(p[2])]);
  }
  if (closed) {
    const first = points[0], last = points[points.length - 1];
    if (Math.hypot(last[0] - first[0], last[1] - first[1], last[2] - first[2]) <= BK_EPSILON) {
      throw bkFail("INVALID_PATH", "closed path repeats its first point at the end",
        "Omit the repeated closing point; closed:true joins the last point back to the first");
    }
  }
  const segmentCount = closed ? points.length : points.length - 1;
  for (let i = 0; i < segmentCount; i++) {
    const a = points[i], b = points[(i + 1) % points.length];
    const dx = b[0] - a[0], dy = b[1] - a[1], dz = b[2] - a[2];
    if (Math.sqrt(dx * dx + dy * dy + dz * dz) <= BK_EPSILON) {
      throw bkFail("INVALID_PATH", "path segment " + i + " has zero length",
        "Remove duplicate or coincident consecutive path points", { segment: i });
    }
    if (bkFloat32(a[0]) === bkFloat32(b[0]) &&
        bkFloat32(a[1]) === bkFloat32(b[1]) &&
        bkFloat32(a[2]) === bkFloat32(b[2])) {
      throw bkFail("INVALID_PATH",
        "path points " + i + " and " + ((i + 1) % points.length) + " coincide at float32 precision",
        "Increase the separation between consecutive path points in metres", { segment: i });
    }
  }
  return points;
}

function bkResolveParams(raw) {
  const source = raw === null || raw === undefined ? {} : raw;
  if (!bkIsObject(source)) {
    throw bkFail("INVALID_PARAMS", "params must be a JSON object",
      "Pass op, part and options in the params object");
  }
  const opRaw = source.op;
  if (opRaw === undefined || opRaw === null) {
    throw bkFail("INVALID_PARAMS", "op is required; supported: " + BK_OPERATIONS.join(", "),
      "Pass op as one of: " + BK_OPERATIONS.join(", "));
  }
  if (typeof opRaw !== "string") {
    throw bkFail("INVALID_OPTION", "op must be a string (got " + bkFormatValue(opRaw) + ")",
      "Pass op as one of: " + BK_OPERATIONS.join(", "));
  }
  if (BK_OPERATIONS.indexOf(opRaw) === -1) {
    throw bkFail("UNSUPPORTED_OPERATION",
      "unsupported op '" + opRaw + "'; supported: " + BK_OPERATIONS.join(", "),
      "Use one of: " + BK_OPERATIONS.join(", "));
  }
  const allowed = BK_COMMON_KEYS.concat(BK_OP_KEYS[opRaw]);
  const keys = Object.keys(source);
  for (let i = 0; i < keys.length; i++) {
    if (allowed.indexOf(keys[i]) === -1) {
      throw bkFail("INVALID_PARAMS",
        "unknown parameter '" + keys[i] + "'; accepted: " + allowed.join(", "),
        "Remove the unknown key or check docs/pattern.md for " + opRaw + " options");
    }
  }
  const part = source.part;
  if (typeof part !== "string" || part.length === 0) {
    throw bkFail("INVALID_TARGET", "part must be a nonempty string bk_id",
      "Pass the unique string bk_id of the source MESH part; list ids with scripts/inspect.js");
  }
  let label = null;
  if (source.label !== undefined && source.label !== null) {
    if (typeof source.label !== "string") {
      throw bkFail("INVALID_OPTION", "label must be a string (got " + bkFormatValue(source.label) + ")",
        "Pass a short display label or omit it to use the source label");
    }
    if (source.label.length < 1 || source.label.length > 120) {
      throw bkFail("INVALID_OPTION",
        "label must be 1 to 120 characters (got " + source.label.length + ")",
        "Pass a short display label or omit it to use the source label");
    }
    label = source.label;
  }

  if (opRaw === "radial") {
    const count = bkResolveCount(source);
    let axis = source.axis === undefined || source.axis === null ? [0, 0, 1] : bkResolveVec3(source.axis, "axis",
      "Pass a nonzero world-space rotation axis such as [0,0,1]", true);
    const axisLen = Math.sqrt(axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]);
    axis = [bkClean(axis[0] / axisLen), bkClean(axis[1] / axisLen), bkClean(axis[2] / axisLen)];
    const pivot = source.pivot === undefined || source.pivot === null ? [0, 0, 0] : bkResolveVec3(source.pivot, "pivot",
      "Pass the world-space pivot point in metres as [x,y,z]", false);
    const angleDeg = bkResolveFiniteNumber(source, "angle_deg", 360,
      "Pass the total sweep in degrees; 360 repeats evenly around a full turn");
    if (Math.abs(angleDeg) <= 1e-9) {
      throw bkFail("INVALID_OPTION", "angle_deg must be nonzero",
        "Pass a positive or negative sweep in degrees, for example 360", { option: "angle_deg" });
    }
    const startAngleDeg = bkResolveFiniteNumber(source, "start_angle_deg", 0,
      "Pass the first copy angle in degrees around the axis");
    const rotate = bkResolveBoolean(source, "rotate", true,
      "Pass true to rotate copies with the array or false to move origins only");
    return {
      op: "radial",
      part: part,
      label: label,
      count: count,
      axis: axis,
      pivot: pivot,
      angle_deg: angleDeg,
      start_angle_deg: startAngleDeg,
      rotate: rotate
    };
  }

  if (opRaw === "path") {
    const count = bkResolveCount(source);
    const closed = bkResolveBoolean(source, "closed", false,
      "Pass true only when the path loop joins the last point back to the first");
    if (source.path === undefined || source.path === null) {
      throw bkFail("INVALID_PARAMS", "path is required",
        "Pass path as [[x,y,z], ...] in world metres");
    }
    const path = bkValidatePath(source.path, closed);
    const align = bkResolveBoolean(source, "align", true,
      "Pass true to orient copies with the path tangent or false to preserve source orientation");
    let up = source.up === undefined || source.up === null ? [0, 0, 1] : bkResolveVec3(source.up, "up",
      "Pass a nonzero world-space up direction not parallel to the path", true);
    const upLen = Math.sqrt(up[0] * up[0] + up[1] * up[1] + up[2] * up[2]);
    up = [bkClean(up[0] / upLen), bkClean(up[1] / upLen), bkClean(up[2] / upLen)];
    return {
      op: "path",
      part: part,
      label: label,
      count: count,
      path: path,
      closed: closed,
      align: align,
      up: up
    };
  }

  const count = bkResolveCount(source);
  const seed = bkResolveSeed(source);
  const align = bkResolveBoolean(source, "align", true,
    "Pass true to align local +Z with the sampled surface normal or false to preserve source orientation");
  const offset = bkResolveFiniteNumber(source, "offset", 0,
    "Pass a signed distance in metres along the sampled surface normal");
  let surface = part;
  if (source.surface !== undefined && source.surface !== null) {
    if (typeof source.surface !== "string" || source.surface.length === 0) {
      throw bkFail("INVALID_TARGET", "surface must be a nonempty string bk_id",
        "Pass the target surface MESH bk_id or omit surface to use the source part as the surface",
        { option: "surface" });
    }
    surface = source.surface;
  }
  return {
    op: "scatter",
    part: part,
    label: label,
    count: count,
    seed: seed,
    align: align,
    offset: offset,
    surface: surface
  };
}

// ---------------------------------------------------------------------------
// Vector and affine matrix math (4x4 row-major arrays)
// ---------------------------------------------------------------------------

function bkVAdd(a, b) { return [a[0] + b[0], a[1] + b[1], a[2] + b[2]]; }
function bkVSub(a, b) { return [a[0] - b[0], a[1] - b[1], a[2] - b[2]]; }
function bkVScale(a, s) { return [a[0] * s, a[1] * s, a[2] * s]; }
function bkVCross(a, b) {
  return [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
}
function bkVLen(a) { return Math.sqrt(a[0] * a[0] + a[1] * a[1] + a[2] * a[2]); }
function bkVNorm(a) {
  const len = bkVLen(a);
  if (!Number.isFinite(len) || len <= BK_EPSILON) return null;
  return [a[0] / len, a[1] / len, a[2] / len];
}
function bkVScaleAdd(a, s, b) {
  return [a[0] + b[0] * s, a[1] + b[1] * s, a[2] + b[2] * s];
}

function bkIdentity4() {
  return [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
}

function bkTranslation4(t) {
  return [1, 0, 0, t[0], 0, 1, 0, t[1], 0, 0, 1, t[2], 0, 0, 0, 1];
}

function bkMul4(a, b) {
  const out = new Array(16);
  for (let row = 0; row < 4; row++) {
    for (let col = 0; col < 4; col++) {
      let sum = 0;
      for (let k = 0; k < 4; k++) sum += a[row * 4 + k] * b[k * 4 + col];
      out[row * 4 + col] = sum;
    }
  }
  return out;
}

function bkTransformPoint4(m, p) {
  return [
    m[0] * p[0] + m[1] * p[1] + m[2] * p[2] + m[3],
    m[4] * p[0] + m[5] * p[1] + m[6] * p[2] + m[7],
    m[8] * p[0] + m[9] * p[1] + m[10] * p[2] + m[11]
  ];
}

function bkApplyRotation4(r, p) {
  return [
    r[0] * p[0] + r[1] * p[1] + r[2] * p[2],
    r[4] * p[0] + r[5] * p[1] + r[6] * p[2],
    r[8] * p[0] + r[9] * p[1] + r[10] * p[2]
  ];
}

function bkRotationAxis4(rawAxis, radians) {
  const axis = bkVNorm(rawAxis);
  if (axis === null) throw bkFail("INVALID_OPTION", "rotation axis must be nonzero", "Pass a nonzero direction");
  const x = axis[0], y = axis[1], z = axis[2];
  const c = Math.cos(radians), s = Math.sin(radians), t = 1 - c;
  return [
    t * x * x + c, t * x * y - s * z, t * x * z + s * y, 0,
    t * x * y + s * z, t * y * y + c, t * y * z - s * x, 0,
    t * x * z - s * y, t * y * z + s * x, t * z * z + c, 0,
    0, 0, 0, 1
  ];
}

function bkRotationAboutPivot4(axis, radians, pivot) {
  const rot = bkRotationAxis4(axis, radians);
  const rp = bkApplyRotation4(rot, pivot);
  rot[3] = pivot[0] - rp[0];
  rot[7] = pivot[1] - rp[1];
  rot[11] = pivot[2] - rp[2];
  return rot;
}

function bkRotationBetween4(from, to) {
  const dotRaw = from[0] * to[0] + from[1] * to[1] + from[2] * to[2];
  const dot = Math.max(-1, Math.min(1, dotRaw));
  if (dot > 1 - 1e-12) return bkIdentity4();
  if (dot < -1 + 1e-12) {
    let ref = Math.abs(from[2]) < 0.9 ? [0, 0, 1] : [0, 1, 0];
    let axis = bkVNorm(bkVCross(from, ref));
    if (axis === null) {
      ref = [1, 0, 0];
      axis = bkVNorm(bkVCross(from, ref));
    }
    return bkRotationAxis4(axis, Math.PI);
  }
  const axis = bkVNorm(bkVCross(from, to));
  if (axis === null) return bkIdentity4();
  return bkRotationAxis4(axis, Math.acos(dot));
}

function bkLinearPart4(m) {
  return [m[0], m[1], m[2], 0, m[4], m[5], m[6], 0, m[8], m[9], m[10], 0, 0, 0, 0, 1];
}

function bkWithTranslation4(m, t) {
  const out = m.slice();
  out[3] = t[0];
  out[7] = t[1];
  out[11] = t[2];
  return out;
}

function bkFlatColumnMajor(m) {
  const out = new Array(16);
  for (let col = 0; col < 4; col++) {
    for (let row = 0; row < 4; row++) out[col * 4 + row] = m[row * 4 + col];
  }
  return out;
}

function bkSourceWorldOrientationTranspose(m) {
  const c0 = [m[0], m[4], m[8]];
  const c1 = [m[1], m[5], m[9]];
  const c2 = [m[2], m[6], m[10]];
  if (bkVLen(c0) <= BK_EPSILON || bkVLen(c1) <= BK_EPSILON || bkVLen(c2) <= BK_EPSILON) {
    throw bkFail("INVALID_TARGET", "source world transform is singular",
      "Restore nonzero scale on the source object before applying an aligned pattern");
  }
  const u0 = bkVNorm(c0);
  if (u0 === null) {
    throw bkFail("INVALID_TARGET", "source world transform is singular",
      "Restore nonzero scale on the source object before applying an aligned pattern");
  }
  let p1 = bkVScaleAdd(c1, -c1[0] * u0[0] - c1[1] * u0[1] - c1[2] * u0[2], u0);
  let u1 = bkVNorm(p1);
  if (u1 === null) {
    const ref = Math.abs(u0[2]) < 0.9 ? [0, 0, 1] : [0, 1, 0];
    u1 = bkVNorm(bkVCross(u0, ref));
    if (u1 === null) {
      throw bkFail("INVALID_TARGET", "source world transform is degenerate",
        "Restore a nondegenerate source transform before applying an aligned pattern");
    }
  }
  const u2 = bkVNorm(bkVCross(u0, u1));
  if (u2 === null) {
    throw bkFail("INVALID_TARGET", "source world transform is degenerate",
      "Restore a nondegenerate source transform before applying an aligned pattern");
  }
  return [
    u0[0], u0[1], u0[2], 0,
    u1[0], u1[1], u1[2], 0,
    u2[0], u2[1], u2[2], 0,
    0, 0, 0, 1
  ];
}

function bkFrameFromTangentUp(tangent, up, sampleIndex) {
  const zRaw = bkVScaleAdd(up, -(up[0] * tangent[0] + up[1] * tangent[1] + up[2] * tangent[2]), tangent);
  const z = bkVNorm(zRaw);
  if (z === null) {
    throw bkFail("INVALID_OPTION",
      "path tangent at sample " + (sampleIndex + 1) + " is parallel to up " + bkFormatValue(up),
      "Pass an up vector not parallel to the path, for example [0,1,0] for a vertical path",
      { sample: sampleIndex + 1, tangent: tangent, up: up });
  }
  const x = tangent;
  const y = bkVNorm(bkVCross(z, x));
  if (y === null) {
    throw bkFail("INVALID_OPTION", "cannot build a stable path orientation frame",
      "Check the path and up direction", { sample: sampleIndex + 1 });
  }
  return [
    x[0], y[0], z[0], 0,
    x[1], y[1], z[1], 0,
    x[2], y[2], z[2], 0,
    0, 0, 0, 1
  ];
}

function bkValidateMatrixFinite(m, what) {
  for (let i = 0; i < 16; i++) {
    if (!bkIsFiniteNumber(m[i])) {
      throw bkFail("INVALID_GEOMETRY", what + " contains a non-finite transform value",
        "Use finite metre coordinates and a nondegenerate source transform", { index: i });
    }
  }
  for (let i = 0; i < 16; i++) {
    if (!Number.isFinite(bkFloat32(m[i]))) {
      throw bkFail("INVALID_GEOMETRY", what + " exceeds float32 transform range",
        "Use smaller coordinates or a source transform that fits Baku's float32 storage", { index: i });
    }
  }
  return m;
}

// ---------------------------------------------------------------------------
// Scene, source and naming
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
      "Make bk_id unique before patterning; duplicated single-part matches are rejected",
      { names: names, count: matches.length });
  }
  const source = matches[0];
  if (source.type !== "MESH") {
    throw bkFail("TARGET_NOT_MESH",
      field + " bk_id '" + rawId + "' names " + source.type + " '" + source.name + "', not a mesh",
      "Choose a MESH part; empties have no geometry to copy or sample");
  }
  return source;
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
    vertices: me.vertices.length,
    faces: me.polygons.length,
    materials: bkMeshMaterialNames(me)
  };
}

function bkReadWorldMatrixMetric(ob, scale) {
  const mw = ob.matrix_world;
  const m = new Array(16);
  for (let r = 0; r < 3; r++) {
    for (let c = 0; c < 4; c++) {
      const value = mw[r][c] * scale;
      if (!bkIsFiniteNumber(value)) {
        throw bkFail("INVALID_TARGET", "source world transform contains non-finite values",
          "Repair the source object's transform before patterning");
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

function bkValidateSourceTransform(p, m) {
  const c0 = [m[0], m[4], m[8]];
  const c1 = [m[1], m[5], m[9]];
  const c2 = [m[2], m[6], m[10]];
  const l0 = bkVLen(c0), l1 = bkVLen(c1), l2 = bkVLen(c2);
  if (l0 <= BK_EPSILON || l1 <= BK_EPSILON || l2 <= BK_EPSILON) {
    throw bkFail("UNSUPPORTED_SOURCE_TRANSFORM",
      "source part '" + p.part + "' world transform is singular or has zero scale",
      "Restore nonzero scale on every source axis before patterning",
      { source: p.part });
  }
  const d01 = (c0[0] * c1[0] + c0[1] * c1[1] + c0[2] * c1[2]) / (l0 * l1);
  const d02 = (c0[0] * c2[0] + c0[1] * c2[1] + c0[2] * c2[2]) / (l0 * l2);
  const d12 = (c1[0] * c2[0] + c1[1] * c2[1] + c1[2] * c2[2]) / (l1 * l2);
  if (Math.abs(d01) > 1e-5 || Math.abs(d02) > 1e-5 || Math.abs(d12) > 1e-5) {
    throw bkFail("UNSUPPORTED_SOURCE_TRANSFORM",
      "source part '" + p.part + "' world transform contains shear and cannot be represented by editable object transforms",
      "Use a source whose world axes stay orthogonal (avoid a rotated child under a nonuniformly scaled parent), or bake/remove the shear before patterning",
      {
        source: p.part,
        axis_dots: [bkClean(d01), bkClean(d02), bkClean(d12)]
      });
  }
}

function bkReadVertexCoords(me) {
  const nv = me.vertices.length;
  const co = new Float32Array(nv * 3);
  if (nv > 0) me.vertices.foreach_get("co", co);
  return co;
}

function bkMeshMaterialNames(me) {
  const names = [];
  if (!me || !me.materials) return names;
  for (const mat of me.materials) names.push(mat ? mat.name : null);
  return names;
}

function bkHash8(text) {
  let h = 0x811c9dc5 >>> 0;
  for (let i = 0; i < text.length; i++) {
    h ^= text.charCodeAt(i);
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  let hex = (h >>> 0).toString(16);
  while (hex.length < 8) hex = "0" + hex;
  return hex;
}

function bkSlug(text) {
  let out = "";
  let lastUnderscore = false;
  for (let i = 0; i < text.length && out.length < 20; i++) {
    const ch = text.charCodeAt(i);
    const valid =
      (ch >= 48 && ch <= 57) ||
      (ch >= 65 && ch <= 90) ||
      (ch >= 97 && ch <= 122) ||
      ch === 46 || ch === 95 || ch === 45;
    if (valid) {
      out += String.fromCharCode(ch);
      lastUnderscore = false;
    } else if (!lastUnderscore && out.length > 0) {
      out += "_";
      lastUnderscore = true;
    }
  }
  while (out.length > 0 && out.charAt(out.length - 1) === "_") out = out.slice(0, out.length - 1);
  return out.length > 0 ? out.slice(0, 20) : "part";
}

function bkPatternToken(sourceId, op) {
  return "BK_Pattern_" + bkSlug(sourceId) + "_" + bkHash8(sourceId) + "_" + op;
}

function bkPad4(value) {
  let text = String(value);
  while (text.length < 4) text = "0" + text;
  return text;
}

// ---------------------------------------------------------------------------
// Geometry bounds and operation planning
// ---------------------------------------------------------------------------

function bkBoundsFromCoords(coords, matrix, what) {
  const nv = Math.floor(coords.length / 3);
  if (nv === 0) return null;
  let minX = Infinity, minY = Infinity, minZ = Infinity;
  let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
  for (let i = 0; i < nv; i++) {
    const p = [
      coords[3 * i],
      coords[3 * i + 1],
      coords[3 * i + 2]
    ];
    const w = bkTransformPoint4(matrix, p);
    if (!bkIsFiniteNumber(w[0]) || !bkIsFiniteNumber(w[1]) || !bkIsFiniteNumber(w[2])) {
      throw bkFail("INVALID_GEOMETRY", what + " produced a non-finite world coordinate",
        "Use finite metre coordinates and a nondegenerate source transform", { vertex: i });
    }
    if (w[0] < minX) minX = w[0];
    if (w[1] < minY) minY = w[1];
    if (w[2] < minZ) minZ = w[2];
    if (w[0] > maxX) maxX = w[0];
    if (w[1] > maxY) maxY = w[1];
    if (w[2] > maxZ) maxZ = w[2];
  }
  return {
    min: [bkClean(minX), bkClean(minY), bkClean(minZ)],
    max: [bkClean(maxX), bkClean(maxY), bkClean(maxZ)]
  };
}

function bkUnionBounds(a, b) {
  if (a === null) return b;
  if (b === null) return a;
  return {
    min: [Math.min(a.min[0], b.min[0]), Math.min(a.min[1], b.min[1]), Math.min(a.min[2], b.min[2])],
    max: [Math.max(a.max[0], b.max[0]), Math.max(a.max[1], b.max[1]), Math.max(a.max[2], b.max[2])]
  };
}

function bkBoundsSize(bounds) {
  if (bounds === null) return null;
  return [
    bkClean(bounds.max[0] - bounds.min[0]),
    bkClean(bounds.max[1] - bounds.min[1]),
    bkClean(bounds.max[2] - bounds.min[2])
  ];
}

function bkBuildPathSegments(path, closed) {
  const segments = [];
  let total = 0;
  const count = closed ? path.length : path.length - 1;
  for (let i = 0; i < count; i++) {
    const a = path[i];
    const b = path[(i + 1) % path.length];
    const delta = bkVSub(b, a);
    const len = bkVLen(delta);
    const dir = bkVScale(delta, 1 / len);
    segments.push({ a: a, b: b, delta: delta, dir: dir, len: len, start: total, end: total + len });
    total += len;
  }
  return { segments: segments, total: total };
}

function bkSamplePath(pathInfo, distance) {
  const segments = pathInfo.segments;
  let d = distance;
  if (d < 0) d = 0;
  if (d > pathInfo.total) d = pathInfo.total;
  let lo = 0, hi = segments.length - 1;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (d <= segments[mid].end + 1e-12) hi = mid;
    else lo = mid + 1;
  }
  const seg = segments[lo];
  let t = seg.len > 0 ? (d - seg.start) / seg.len : 0;
  if (t < 0) t = 0;
  if (t > 1) t = 1;
  return {
    position: bkVScaleAdd(seg.a, t, seg.delta),
    tangent: seg.dir,
    segment: lo,
    distance: d,
    t: t
  };
}

function bkMulberry32(seed) {
  let state = (seed ^ 0x9e3779b9) >>> 0;
  return function next() {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t = (t ^ (t + Math.imul(t ^ (t >>> 7), t | 61))) >>> 0;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function bkPickAreaTriangle(cumulative, target) {
  let lo = 0, hi = cumulative.length - 1;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (cumulative[mid] > target) hi = mid;
    else lo = mid + 1;
  }
  return lo;
}

function bkBuildRadialRecords(p, sourceMatrix, sourceOrigin) {
  const records = [];
  const closedTurn =
    Math.abs(p.angle_deg) >= 360 - 1e-9 &&
    Math.abs(p.angle_deg / 360 - Math.round(p.angle_deg / 360)) <= 1e-9;
  const step = closedTurn ? p.angle_deg / p.count : (p.count > 1 ? p.angle_deg / (p.count - 1) : 0);
  const angles = [];
  for (let i = 0; i < p.count; i++) {
    const angleDeg = p.start_angle_deg + i * step;
    angles.push(bkClean(angleDeg));
    const rotAboutPivot = bkRotationAboutPivot4(p.axis, (angleDeg * Math.PI) / 180, p.pivot);
    let matrix;
    if (p.rotate) {
      matrix = bkMul4(rotAboutPivot, sourceMatrix);
    } else {
      const movedOrigin = bkTransformPoint4(rotAboutPivot, sourceOrigin);
      const delta = bkVSub(movedOrigin, sourceOrigin);
      matrix = bkMul4(bkTranslation4(delta), sourceMatrix);
    }
    bkValidateMatrixFinite(matrix, "radial copy " + (i + 1) + " transform");
    records.push({
      matrix: matrix,
      extra: {
        angle_deg: angles[angles.length - 1]
      }
    });
  }
  return {
    records: records,
    derivedExtra: {
      axis: p.axis,
      pivot: p.pivot,
      angle_deg: p.angle_deg,
      start_angle_deg: p.start_angle_deg,
      rotate: p.rotate,
      step_deg: bkClean(step),
      angles_deg: angles
    }
  };
}

function bkBuildPathRecords(p, sourceMatrix) {
  const pathInfo = bkBuildPathSegments(p.path, p.closed);
  const sourceLinear = bkLinearPart4(sourceMatrix);
  let alignedBase = null;
  if (p.align) {
    const orientationT = bkSourceWorldOrientationTranspose(sourceMatrix);
    alignedBase = bkMul4(orientationT, sourceLinear);
  }
  const records = [];
  const distances = [];
  for (let i = 0; i < p.count; i++) {
    let distance;
    if (p.closed) distance = pathInfo.total * (i / p.count);
    else distance = p.count > 1 ? pathInfo.total * (i / (p.count - 1)) : 0;
    distance = bkClean(distance);
    distances.push(distance);
    const sample = bkSamplePath(pathInfo, distance);
    let matrix;
    if (p.align) {
      const frame = bkFrameFromTangentUp(sample.tangent, p.up, i);
      matrix = bkWithTranslation4(bkMul4(frame, alignedBase), sample.position);
    } else {
      matrix = bkWithTranslation4(sourceMatrix, sample.position);
    }
    bkValidateMatrixFinite(matrix, "path copy " + (i + 1) + " transform");
    records.push({
      matrix: matrix,
      extra: {
        path_distance: distance,
        path_tangent: [bkClean(sample.tangent[0]), bkClean(sample.tangent[1]), bkClean(sample.tangent[2])]
      }
    });
  }
  return {
    records: records,
    derivedExtra: {
      path: p.path,
      closed: p.closed,
      align: p.align,
      up: p.up,
      path_length: bkClean(pathInfo.total),
      sample_distances: distances
    }
  };
}

function bkBuildScatterRecords(p, sourceMatrix, surfaceMatrix, surfaceCoords, surfaceMe) {
  surfaceMe.calc_loop_triangles();
  const loopTris = surfaceMe.loop_triangles;
  const triangles = [];
  let totalArea = 0;
  for (let ti = 0; ti < loopTris.length; ti++) {
    const lt = loopTris[ti];
    const vids = lt.vertices;
    if (!vids || vids.length !== 3) continue;
    const i0 = vids[0], i1 = vids[1], i2 = vids[2];
    const p0 = bkTransformPoint4(surfaceMatrix, [surfaceCoords[3 * i0], surfaceCoords[3 * i0 + 1], surfaceCoords[3 * i0 + 2]]);
    const p1 = bkTransformPoint4(surfaceMatrix, [surfaceCoords[3 * i1], surfaceCoords[3 * i1 + 1], surfaceCoords[3 * i1 + 2]]);
    const p2 = bkTransformPoint4(surfaceMatrix, [surfaceCoords[3 * i2], surfaceCoords[3 * i2 + 1], surfaceCoords[3 * i2 + 2]]);
    const e1 = bkVSub(p1, p0);
    const e2 = bkVSub(p2, p0);
    const e3 = bkVSub(p2, p1);
    const cross = bkVCross(e1, e2);
    const crossLen = bkVLen(cross);
    const maxEdge2 = Math.max(
      e1[0] * e1[0] + e1[1] * e1[1] + e1[2] * e1[2],
      e2[0] * e2[0] + e2[1] * e2[1] + e2[2] * e2[2],
      e3[0] * e3[0] + e3[1] * e3[1] + e3[2] * e3[2]
    );
    if (!(maxEdge2 > 0) || !(crossLen > BK_DEGENERATE_FACTOR * maxEdge2)) continue;
    const normal = [cross[0] / crossLen, cross[1] / crossLen, cross[2] / crossLen];
    const area = 0.5 * crossLen;
    if (!Number.isFinite(area) || area <= 0) continue;
    triangles.push({
      source_triangle: ti,
      p0: p0,
      p1: p1,
      p2: p2,
      area: area,
      normal: normal
    });
    totalArea += area;
  }
  if (triangles.length === 0 || !(totalArea > 0)) {
    throw bkFail("EMPTY_SURFACE",
      "surface part '" + p.surface + "' has no non-degenerate triangles to scatter on",
      "Use a surface MESH with faces and nonzero world surface area; scatter samples surface triangles by area",
      { surface: p.surface });
  }
  const cumulative = [];
  let sum = 0;
  for (let i = 0; i < triangles.length; i++) {
    sum += triangles[i].area;
    cumulative.push(sum);
  }

  let sourceUp = null;
  if (p.align) {
    sourceUp = bkVNorm([sourceMatrix[2], sourceMatrix[6], sourceMatrix[10]]);
    if (sourceUp === null) {
      throw bkFail("INVALID_TARGET", "source world transform collapses its local Z axis",
        "Restore nonzero source scale on all axes or pass align:false");
    }
  }
  const sourceLinear = bkLinearPart4(sourceMatrix);
  const rng = bkMulberry32(p.seed);
  const records = [];
  for (let i = 0; i < p.count; i++) {
    const targetArea = rng() * totalArea;
    const triIndex = bkPickAreaTriangle(cumulative, targetArea);
    const tri = triangles[triIndex];
    const r1 = Math.sqrt(rng());
    const r2 = rng();
    const b0 = 1 - r1;
    const b1 = r1 * (1 - r2);
    const b2 = r1 * r2;
    const surfacePoint = [
      b0 * tri.p0[0] + b1 * tri.p1[0] + b2 * tri.p2[0],
      b0 * tri.p0[1] + b1 * tri.p1[1] + b2 * tri.p2[1],
      b0 * tri.p0[2] + b1 * tri.p1[2] + b2 * tri.p2[2]
    ];
    const targetPoint = bkVScaleAdd(surfacePoint, p.offset, tri.normal);
    let matrix;
    if (p.align) {
      const alignRotation = bkRotationBetween4(sourceUp, tri.normal);
      matrix = bkWithTranslation4(bkMul4(alignRotation, sourceLinear), targetPoint);
    } else {
      matrix = bkWithTranslation4(sourceMatrix, targetPoint);
    }
    bkValidateMatrixFinite(matrix, "scatter copy " + (i + 1) + " transform");
    records.push({
      matrix: matrix,
      extra: {
        surface_point: [bkClean(surfacePoint[0]), bkClean(surfacePoint[1]), bkClean(surfacePoint[2])],
        surface_normal: [bkClean(tri.normal[0]), bkClean(tri.normal[1]), bkClean(tri.normal[2])],
        source_triangle: tri.source_triangle,
        barycentric: [bkClean(b0), bkClean(b1), bkClean(b2)]
      }
    });
  }
  return {
    records: records,
    derivedExtra: {
      seed: p.seed,
      align: p.align,
      offset: p.offset,
      surface_area: bkClean(totalArea),
      triangles: triangles.length,
      triangles_total: loopTris.length
    }
  };
}

function bkPlanPattern(rawParams) {
  const p = bkResolveParams(rawParams);
  const sourceOb = bkResolveMeshPart(p.part, "part");
  const sourceInfo = bkPartInfo(sourceOb, p.part);
  if (p.label === null) p.label = sourceInfo.label;
  const scale = bkUnitScale();
  const sourceMatrix = bkReadWorldMatrixMetric(sourceOb, scale);
  const me = sourceOb.data;
  const coords = bkReadVertexCoords(me);
  const nv = me.vertices.length;
  if (nv === 0) {
    throw bkFail("EMPTY_SOURCE", "source part '" + p.part + "' has no vertices",
      "Choose a MESH part with geometry as the pattern source");
  }
  bkValidateSourceTransform(p, sourceMatrix);
  const sourceBounds = bkBoundsFromCoords(coords, sourceMatrix, "source geometry");
  const sourceOrigin = [sourceMatrix[3], sourceMatrix[7], sourceMatrix[11]];

  let surfaceOb = null;
  let surfaceInfo = null;
  let surfaceMatrix = null;
  let surfaceCoords = null;
  let surfaceMe = null;
  if (p.op === "scatter") {
    if (p.surface === p.part) {
      surfaceOb = sourceOb;
      surfaceMatrix = sourceMatrix;
      surfaceCoords = coords;
      surfaceMe = me;
    } else {
      surfaceOb = bkResolveMeshPart(p.surface, "surface");
      surfaceMatrix = bkReadWorldMatrixMetric(surfaceOb, scale);
      surfaceMe = surfaceOb.data;
      surfaceCoords = bkReadVertexCoords(surfaceMe);
    }
    surfaceInfo = bkPartInfo(surfaceOb, p.surface);
  }

  let built;
  if (p.op === "radial") built = bkBuildRadialRecords(p, sourceMatrix, sourceOrigin);
  else if (p.op === "path") built = bkBuildPathRecords(p, sourceMatrix);
  else built = bkBuildScatterRecords(p, sourceMatrix, surfaceMatrix, surfaceCoords, surfaceMe);

  const token = bkPatternToken(p.part, p.op);
  const collectionName = token;
  const rootName = token + "_Root";
  const collectionId = BK_ID_BASE + "/collection/" + p.op + "/" + p.part;
  const rootId = BK_ID_BASE + "/root/" + p.op + "/" + p.part;
  const rootLabel = p.label + " " + p.op + " Pattern";
  const collectionLabel = rootLabel + " Collection";

  const copies = [];
  let bounds = null;
  const objectNames = [];
  const meshNames = [];
  const objectIds = [];
  const meshIds = [];
  for (let i = 0; i < built.records.length; i++) {
    const record = built.records[i];
    const index = i + 1;
    const suffix = bkPad4(index);
    const name = token + "_" + suffix;
    const meshName = name + "_Mesh";
    const objectId = BK_ID_BASE + "/object/" + p.op + "/" + p.part + "/" + suffix;
    const meshId = BK_ID_BASE + "/mesh/" + p.op + "/" + p.part + "/" + suffix;
    const label = p.label + " " + p.op + " " + suffix;
    const location = [
      bkClean(record.matrix[3]),
      bkClean(record.matrix[7]),
      bkClean(record.matrix[11])
    ];
    const copy = {
      index: index,
      name: name,
      meshName: meshName,
      objectId: objectId,
      meshId: meshId,
      label: label,
      meshLabel: label + " Mesh",
      matrix: record.matrix,
      location: location
    };
    const extraKeys = Object.keys(record.extra);
    for (let k = 0; k < extraKeys.length; k++) copy[extraKeys[k]] = record.extra[extraKeys[k]];
    copies.push(copy);
    objectNames.push(name);
    meshNames.push(meshName);
    objectIds.push(objectId);
    meshIds.push(meshId);
    const copyBounds = bkBoundsFromCoords(coords, record.matrix, "pattern copy " + index + " geometry");
    bounds = bkUnionBounds(bounds, copyBounds);
  }

  const derived = {
    bounds: bounds,
    dimensions: bkBoundsSize(bounds),
    source_bounds: sourceBounds,
    source_dimensions: bkBoundsSize(sourceBounds),
    count: p.count
  };
  const extraDerivedKeys = Object.keys(built.derivedExtra);
  for (let k = 0; k < extraDerivedKeys.length; k++) {
    derived[extraDerivedKeys[k]] = built.derivedExtra[extraDerivedKeys[k]];
  }

  const plan = {
    params: p,
    unitScale: scale,
    sourceOb: sourceOb,
    surfaceOb: surfaceOb,
    source: sourceInfo,
    surface: surfaceInfo,
    names: {
      collection: collectionName,
      root: rootName,
      objects: objectNames,
      meshes: meshNames
    },
    ids: {
      collection: collectionId,
      root: rootId,
      objects: objectIds,
      meshes: meshIds
    },
    labels: {
      collection: collectionLabel,
      root: rootLabel
    },
    copies: copies,
    derived: derived
  };
  bkCheckCollisions(plan);
  return plan;
}

// ---------------------------------------------------------------------------
// Whole-batch name and ID preflight
// ---------------------------------------------------------------------------

function bkExistingBkId(datablock) {
  if (!datablock || typeof datablock.keys !== "function") return null;
  let keys;
  try {
    keys = datablock.keys();
  } catch (err) {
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

function bkSceneOccupancy() {
  const occ = {
    objects: new Map(),
    meshes: new Map(),
    materials: new Map(),
    collections: new Map(),
    ids: new Map()
  };
  function scan(kind, coll) {
    for (const item of coll.values()) {
      const name = String(item.name);
      if (!occ[kind].has(name)) occ[kind].set(name, "scene");
      const id = bkExistingBkId(item);
      if (id !== null && !occ.ids.has(id)) occ.ids.set(id, "scene " + kind + " '" + name + "'");
    }
  }
  scan("objects", D.objects);
  scan("meshes", D.meshes);
  scan("materials", D.materials);
  scan("collections", D.collections);
  return occ;
}

function bkPlanClaimGroups(plan) {
  const objects = [plan.names.root];
  const meshes = [];
  const ids = [plan.ids.root, plan.ids.collection];
  for (let i = 0; i < plan.names.objects.length; i++) objects.push(plan.names.objects[i]);
  for (let i = 0; i < plan.names.meshes.length; i++) meshes.push(plan.names.meshes[i]);
  for (let i = 0; i < plan.ids.objects.length; i++) ids.push(plan.ids.objects[i]);
  for (let i = 0; i < plan.ids.meshes.length; i++) ids.push(plan.ids.meshes[i]);
  return {
    objects: objects,
    meshes: meshes,
    materials: [],
    collections: [plan.names.collection],
    ids: ids
  };
}

function bkCheckCollisions(plan) {
  const occ = bkSceneOccupancy();
  const claims = bkPlanClaimGroups(plan);
  const groups = [
    ["objects", "object"],
    ["meshes", "mesh"],
    ["materials", "material"],
    ["collections", "collection"]
  ];
  const problems = [];
  const seenProblems = new Set();
  const claimedNames = {
    objects: new Map(),
    meshes: new Map(),
    materials: new Map(),
    collections: new Map()
  };
  let plannedConflict = false;
  function addProblem(text) {
    if (!seenProblems.has(text)) {
      seenProblems.add(text);
      problems.push(text);
    }
  }
  for (let g = 0; g < groups.length; g++) {
    const group = groups[g][0];
    const label = groups[g][1];
    const names = claims[group];
    for (let i = 0; i < names.length; i++) {
      const name = names[i];
      if (occ[group].has(name)) addProblem(label + " '" + name + "'");
      if (claimedNames[group].has(name)) {
        plannedConflict = true;
        addProblem(label + " '" + name + "' is claimed more than once");
      } else {
        claimedNames[group].set(name, true);
      }
    }
  }
  const claimedIds = new Set();
  for (let i = 0; i < claims.ids.length; i++) {
    const id = claims.ids[i];
    if (occ.ids.has(id)) addProblem("bk_id '" + id + "'");
    if (claimedIds.has(id)) {
      plannedConflict = true;
      addProblem("bk_id '" + id + "' is claimed more than once");
    } else {
      claimedIds.add(id);
    }
  }
  if (problems.length > 0) {
    const prefix = plannedConflict
      ? "refusing collision with existing Blender data or planned parts: "
      : "refusing collision with existing Blender data: ";
    throw bkFail("COLLISION", prefix + problems.join("; "),
      "Choose a different source part or op, remove the colliding datablocks, or build in a clean scene",
      { problems: problems });
  }
}

// ---------------------------------------------------------------------------
// Baku scene commit and result
// ---------------------------------------------------------------------------

function bkBuildResult(plan) {
  const p = plan.params;
  const objects = [{
    name: plan.names.root,
    bk_id: plan.ids.root,
    label: plan.labels.root,
    role: "pattern.root",
    type: "EMPTY",
    parent: null,
    materials: []
  }];
  for (let i = 0; i < plan.copies.length; i++) {
    const copy = plan.copies[i];
    const row = {
      index: copy.index,
      name: copy.name,
      bk_id: copy.objectId,
      label: copy.label,
      role: "pattern." + p.op,
      type: "MESH",
      parent: plan.names.root,
      mesh_name: copy.meshName,
      mesh_id: copy.meshId,
      vertices: plan.source.vertices,
      faces: plan.source.faces,
      materials: plan.source.materials.slice(),
      location: copy.location.slice()
    };
    if (p.op === "radial") {
      row.angle_deg = copy.angle_deg;
    } else if (p.op === "path") {
      row.path_distance = copy.path_distance;
      row.path_tangent = copy.path_tangent.slice();
    } else {
      row.surface_point = copy.surface_point.slice();
      row.surface_normal = copy.surface_normal.slice();
      row.source_triangle = copy.source_triangle;
      row.barycentric = copy.barycentric.slice();
    }
    objects.push(row);
  }
  const out = {
    ok: true,
    changed: true,
    generator: BK_GENERATOR,
    schema: BK_SCHEMA,
    operation: p.op,
    params: p,
    units: "meters",
    axes: { up: "Z", width: "X", front: "-Y" },
    source: {
      id: plan.source.id,
      name: plan.source.name,
      label: plan.source.label,
      type: plan.source.type,
      mesh_name: plan.source.mesh_name,
      vertices: plan.source.vertices,
      faces: plan.source.faces,
      materials: plan.source.materials.slice()
    },
    derived: plan.derived,
    collection: plan.names.collection,
    roots: [plan.names.root],
    objects: objects,
    counts: {
      objects: 1 + plan.copies.length,
      meshes: plan.copies.length,
      materials: 0,
      copies: plan.copies.length
    }
  };
  if (p.op === "scatter") {
    out.surface = {
      id: plan.surface.id,
      name: plan.surface.name,
      label: plan.surface.label,
      type: plan.surface.type,
      mesh_name: plan.surface.mesh_name,
      vertices: plan.surface.vertices,
      faces: plan.surface.faces,
      materials: plan.surface.materials.slice()
    };
  }
  return out;
}

function bkCommitPatternPlan(plan) {
  if (!plan || !plan.params || !plan.names || !plan.ids || !plan.copies || !plan.sourceOb || !plan.source || !plan.labels) {
    throw bkFail("INTERNAL_ERROR",
      "bkCommitPatternPlan requires a plan from bkPlanPattern or bkPreflightPattern",
      "Report this as a pattern.js bug");
  }
  const p = plan.params;
  const scale = plan.unitScale;
  if (Math.abs(bkUnitScale() - scale) > 1e-12) {
    throw bkFail("INVALID_TARGET", "scene unit scale changed after pattern preflight",
      "Run the pattern again without changing scene units in between");
  }
  if (!plan.sourceOb || plan.sourceOb.type !== "MESH") {
    throw bkFail("INVALID_TARGET", "source part is no longer a MESH",
      "Run the pattern again with a valid source mesh");
  }
  if (p.op === "scatter" && (!plan.surfaceOb || !plan.surface || plan.surfaceOb.type !== "MESH")) {
    throw bkFail("INVALID_TARGET", "surface part is no longer a MESH",
      "Run the pattern again with a valid surface mesh");
  }
  bkCheckCollisions(plan);

  const collection = D.collections.new(plan.names.collection);
  if (collection.name !== plan.names.collection) {
    throw bkFail("COLLISION", "collection name '" + plan.names.collection + "' was reassigned to '" + collection.name + "'",
      "Remove colliding datablocks and retry");
  }
  collection["bk_id"] = plan.ids.collection;
  collection["bk_label"] = plan.labels.collection;
  collection["bk_source_id"] = p.part;
  collection["bk_operation"] = p.op;
  if (p.op === "scatter") collection["bk_surface_id"] = p.surface;
  C.scene.collection.children.link(collection);

  const root = D.objects.new(plan.names.root, null);
  if (root.name !== plan.names.root) {
    throw bkFail("COLLISION", "root object name '" + plan.names.root + "' was reassigned to '" + root.name + "'",
      "Remove colliding datablocks and retry");
  }
  collection.objects.link(root);
  root.empty_display_type = "PLAIN_AXES";
  root.empty_display_size = 0.08;
  root.location = [0, 0, 0];
  root.scale = [1 / scale, 1 / scale, 1 / scale];
  root["bk_id"] = plan.ids.root;
  root["bk_label"] = plan.labels.root;
  root["bk_role"] = "root";
  root["bk_kind"] = "pattern";
  root["bk_operation"] = p.op;
  root["bk_part"] = p.part;
  root["bk_source_id"] = p.part;
  root["bk_source_name"] = plan.source.name;
  if (p.op === "scatter") {
    root["bk_surface_id"] = p.surface;
    root["bk_surface_name"] = plan.surface.name;
  }
  root["bk_generator"] = BK_GENERATOR;
  root["bk_schema"] = BK_SCHEMA;
  root["bk_units"] = "meters";
  root["bk_up_axis"] = "Z";
  root["bk_width_axis"] = "X";
  root["bk_front_axis"] = "-Y";
  root["bk_params"] = JSON.stringify(p);
  root["bk_param_count"] = p.count;
  if (p.op === "radial") root["bk_param_angle_deg"] = p.angle_deg;
  if (p.op === "path") root["bk_param_closed"] = p.closed;
  if (p.op === "scatter") root["bk_param_seed"] = p.seed;

  for (let i = 0; i < plan.copies.length; i++) {
    const copy = plan.copies[i];
    const mesh = plan.sourceOb.data.copy();
    mesh.name = copy.meshName;
    if (mesh.name !== copy.meshName) {
      throw bkFail("COLLISION", "mesh name '" + copy.meshName + "' was reassigned to '" + mesh.name + "'",
        "Remove colliding datablocks and retry");
    }
    mesh["bk_id"] = copy.meshId;
    mesh["bk_label"] = copy.meshLabel;
    mesh["bk_object_id"] = copy.objectId;
    mesh["bk_source_id"] = p.part;
    const ob = D.objects.new(copy.name, mesh);
    if (ob.name !== copy.name) {
      throw bkFail("COLLISION", "object name '" + copy.name + "' was reassigned to '" + ob.name + "'",
        "Remove colliding datablocks and retry");
    }
    collection.objects.link(ob);
    ob.parent = root;
    ob.matrix_basis = bkFlatColumnMajor(copy.matrix);
    ob["bk_id"] = copy.objectId;
    ob["bk_label"] = copy.label;
    ob["bk_role"] = "pattern." + p.op;
    ob["bk_part"] = p.part;
    ob["bk_source_id"] = p.part;
    ob["bk_operation"] = p.op;
    ob["bk_pattern_index"] = copy.index;
  }
  C.view_layer.update();
  return bkBuildResult(plan);
}

function bkFailure(err) {
  const out = {
    ok: false,
    changed: false,
    error: {
      code: err.bkCode || "INTERNAL_ERROR",
      message: err.bkMessage || String(err.message || err),
      hint: err.bkHint || "Check docs/pattern.md for pattern options and source ids"
    }
  };
  if (err.bkDetails !== undefined) out.error.details = err.bkDetails;
  return out;
}

function bkPreflightPattern(rawParams) {
  try {
    const plan = bkPlanPattern(rawParams);
    return {
      ok: true,
      changed: false,
      generator: BK_GENERATOR,
      schema: BK_SCHEMA,
      operation: plan.params.op,
      count: plan.params.count,
      plan: plan
    };
  } catch (err) {
    if (err && err.bkPattern) return bkFailure(err);
    throw err;
  }
}

function bkRunPattern(rawParams) {
  const preflight = bkPreflightPattern(rawParams);
  if (!preflight.ok) return preflight;
  return bkCommitPatternPlan(preflight.plan);
}

return bkRunPattern(params);
