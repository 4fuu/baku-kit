"use strict";

// Baku Kit read-only validation and isolated repair preview for Baku 0.7.5.
// Runs inside `ba script.run` as Psychoscript (no imports, no network).
//
// Interface: params = { op, part?, ...options }.
//   Scene ops:
//     intersections, clearance, wall_thickness, symmetry, missing_textures,
//     naming, transforms, budgets, validate (selected rules),
//     preview_repair (isolated, never writes to the live scene).
//   Independent artifact op:
//     print_wall_thickness reads a binary millimetre Z-up STL through fs
//     under the caller's --root (path + expected sha256), without touching
//     scene data. See docs/validation.md for the full option and result
//     contract.
//
// Coordinate units are world metres for scene checks (METRIC scale_length
// converts once; non-METRIC scenes report their unit source explicitly) and
// millimetres for print_wall_thickness. Part targets are unique non-empty
// string bk_id values; numeric or duplicate ids never resolve.
//
// Every scene check is read-only. preview_repair computes its proposal in
// memory (and may call read-only Baku queries) without mutating the scene,
// history, selection, viewer or presets.
//
// Check records are compatible with the Rust delivery check contract
// (bk.checks/1) but do not carry evidence.binding: the Rust delivery gate
// owns policy, artifact binding and publication gating, and must attach its
// own internal binding before evaluating them. Standalone output is not an
// authorization to publish.
//
// Wall thickness is a deterministic sampled screening measurement. It is
// never a global continuous lower bound on wall thickness.

const BK_VALIDATION_SCHEMA = "baku-kit/validation/1";
const BK_CHECK_SCHEMA = "bk.checks/1";
const BK_RULE_INTERSECTIONS = "validation.intersections";
const BK_RULE_CLEARANCE = "validation.clearance";
const BK_RULE_WALL_THICKNESS = "validation.wall_thickness";
const BK_RULE_SYMMETRY = "validation.symmetry";
const BK_RULE_MISSING_TEXTURES = "validation.missing_textures";
const BK_RULE_NAMING = "validation.naming";
const BK_RULE_TRANSFORMS = "validation.transforms";
const BK_RULE_BUDGETS = "validation.budgets";
const BK_RULE_PRINT_WALL_THICKNESS = "print.wall_thickness";
const BK_STAGE_SCENE = "validation";
const BK_STAGE_PRINT = "print-stl";

const BK_DEFAULT_THRESHOLD_M = 0.001;
const BK_DEFAULT_COVERAGE_REQUIRED = 1.0;
const BK_DEFAULT_TOLERANCE_M = 1e-7;
const BK_DEFAULT_TOLERANCE_MM = 1e-4;
const BK_DEFAULT_SYMMETRY_TOLERANCE_M = 0.001;
const BK_DEFAULT_CONTACT_MM = 0.5;
const BK_DEFAULT_NEAR_GAP_MM = 5.0;
const BK_DEFAULT_MAX_PAIRS = 4096;
const BK_DEFAULT_GRID_INITIAL_DIV = 4;
const BK_DEFAULT_GRID_MAX_DIV = 8;
const BK_DEFAULT_SAMPLE_LIMIT = 8;
const BK_WALL_METHOD = "deterministic_near_edge_adaptive_grid_inward_ray_v1";
const BK_WALL_SEED = 0;
const BK_WALL_OPPOSITE_NORMAL_DOT_MIN = 1e-6;
const BK_PRINT_THRESHOLD_MM = 1.0;

const BK_PROFILES = {
  mobile: { max_triangles: 50000, max_texture_px: 2048, max_bytes: 10 * 1024 * 1024, requirements: [] },
  web: { max_triangles: 100000, max_texture_px: 2048, max_bytes: 20 * 1024 * 1024, requirements: [] },
  game: { max_triangles: 200000, max_texture_px: 4096, max_bytes: null, requirements: ["lod", "collision"] },
  print: { max_triangles: null, max_texture_px: null, max_bytes: null, requirements: ["stl_mm_zup", "sampled_wall_thickness_1mm"] },
  film: { max_triangles: null, max_texture_px: null, max_bytes: null, requirements: ["editable_source", "complete_dependencies"] },
  product: { max_triangles: null, max_texture_px: null, max_bytes: null, requirements: ["material_fidelity", "fixed_closeups"] }
};

const bkFloat32Scratch = new Float32Array(1);

function bkFloat32(value) {
  bkFloat32Scratch[0] = value;
  return bkFloat32Scratch[0];
}

function bkClean(value) {
  return value === 0 ? 0 : value;
}

function bkIsObject(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function bkIsFiniteNumber(value) {
  return typeof value === "number" && value === value && value !== Infinity && value !== -Infinity;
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

function bkFail(code, message, hint, details) {
  const err = new Error("validation: " + message);
  err.bkValidation = true;
  err.bkCode = code;
  err.bkMessage = message;
  err.bkHint = hint || "";
  err.bkDetails = details;
  return err;
}

function bkReadParams() {
  if (typeof params === "undefined" || params === null) return {};
  if (!bkIsObject(params)) {
    throw bkFail("INVALID_PARAMS", "params must be a JSON object", "Pass a params object such as {\"op\":\"validate\"}");
  }
  return params;
}

function bkRejectUnknown(source, allowed, op) {
  const keys = Object.keys(source);
  for (let i = 0; i < keys.length; i++) {
    const key = keys[i];
    if (allowed.indexOf(key) < 0) {
      throw bkFail("INVALID_PARAMS",
        "unknown option '" + key + "' for op '" + op + "'",
        "Allowed options: " + allowed.join(", "),
        { option: key, op: op });
    }
  }
}

function bkRequireString(source, key, hint) {
  const value = source[key];
  if (typeof value !== "string" || value.length === 0) {
    throw bkFail("INVALID_OPTION",
      key + " must be a nonempty string (got " + bkFormatValue(value) + ")",
      hint || ("Pass a nonempty string for " + key), { option: key });
  }
  return value;
}

function bkOptionalString(source, key, fallback) {
  if (source[key] === undefined || source[key] === null) return fallback;
  if (typeof source[key] !== "string" || source[key].length === 0) {
    throw bkFail("INVALID_OPTION",
      key + " must be a nonempty string (got " + bkFormatValue(source[key]) + ")",
      "Pass a nonempty string for " + key, { option: key });
  }
  return source[key];
}

function bkOptionalBool(source, key, fallback) {
  if (source[key] === undefined || source[key] === null) return fallback;
  if (typeof source[key] !== "boolean") {
    throw bkFail("INVALID_OPTION",
      key + " must be a boolean (got " + bkFormatValue(source[key]) + ")",
      "Pass true or false for " + key, { option: key });
  }
  return source[key];
}

function bkOptionalNumber(source, key, fallback, opts) {
  const value = source[key];
  if (value === undefined || value === null) return fallback;
  const settings = opts || {};
  if (!bkIsFiniteNumber(value)) {
    throw bkFail("INVALID_OPTION",
      key + " must be a finite number (got " + bkFormatValue(value) + ")",
      settings.hint || ("Pass a finite number for " + key), { option: key });
  }
  if (settings.positive && !(value > 0)) {
    throw bkFail("INVALID_OPTION",
      key + " must be greater than zero (got " + bkFormatValue(value) + ")",
      settings.hint || ("Pass a positive number for " + key), { option: key });
  }
  if (settings.nonnegative && value < 0) {
    throw bkFail("INVALID_OPTION",
      key + " must be zero or greater (got " + bkFormatValue(value) + ")",
      settings.hint || ("Pass zero or a positive number for " + key), { option: key });
  }
  if (settings.unitRange && (value <= 0 || value > 1)) {
    throw bkFail("INVALID_OPTION",
      key + " must be greater than zero and at most 1 (got " + bkFormatValue(value) + ")",
      settings.hint || ("Pass a ratio in (0, 1] for " + key), { option: key });
  }
  return bkClean(value);
}

function bkOptionalVec3(source, key, fallback, hint) {
  const value = source[key];
  if (value === undefined || value === null) return fallback;
  if (!Array.isArray(value) || value.length !== 3 ||
      !bkIsFiniteNumber(value[0]) || !bkIsFiniteNumber(value[1]) || !bkIsFiniteNumber(value[2])) {
    throw bkFail("INVALID_OPTION",
      key + " must be a finite [x,y,z] array (got " + bkFormatValue(value) + ")",
      hint || ("Pass three finite numbers for " + key), { option: key });
  }
  return [bkClean(value[0]), bkClean(value[1]), bkClean(value[2])];
}

function bkOptionalInt(source, key, fallback, min, max) {
  const value = source[key];
  if (value === undefined || value === null) return fallback;
  if (!bkIsFiniteNumber(value) || !Number.isInteger(value) || value < min || value > max) {
    throw bkFail("INVALID_OPTION",
      key + " must be an integer from " + min + " to " + max + " (got " + bkFormatValue(value) + ")",
      "Pass an integer in range for " + key, { option: key });
  }
  return value;
}

function bkRound(value, digits) {
  if (!bkIsFiniteNumber(value)) return value;
  const factor = Math.pow(10, digits === undefined ? 9 : digits);
  return bkClean(Math.round(value * factor) / factor);
}

// ---------------------------------------------------------------------------
// SHA-256 (in-module, no dependencies) for STL byte identity
// ---------------------------------------------------------------------------

const BK_SHA256_K = [
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2
];

function bkSha256Hex(bytes) {
  const len = bytes.length;
  const paddedLen = Math.ceil((len + 9) / 64) * 64;
  const data = new Uint8Array(paddedLen);
  data.set(bytes);
  data[len] = 0x80;
  const bits = len * 8;
  const hi = Math.floor(bits / 4294967296) >>> 0;
  const lo = (bits % 4294967296) >>> 0;
  data[paddedLen - 8] = (hi >>> 24) & 0xff;
  data[paddedLen - 7] = (hi >>> 16) & 0xff;
  data[paddedLen - 6] = (hi >>> 8) & 0xff;
  data[paddedLen - 5] = hi & 0xff;
  data[paddedLen - 4] = (lo >>> 24) & 0xff;
  data[paddedLen - 3] = (lo >>> 16) & 0xff;
  data[paddedLen - 2] = (lo >>> 8) & 0xff;
  data[paddedLen - 1] = lo & 0xff;

  let h0 = 0x6a09e667 >>> 0;
  let h1 = 0xbb67ae85 >>> 0;
  let h2 = 0x3c6ef372 >>> 0;
  let h3 = 0xa54ff53a >>> 0;
  let h4 = 0x510e527f >>> 0;
  let h5 = 0x9b05688c >>> 0;
  let h6 = 0x1f83d9ab >>> 0;
  let h7 = 0x5be0cd19 >>> 0;
  const w = new Uint32Array(64);
  const rotr = (x, n) => ((x >>> n) | (x << (32 - n))) >>> 0;

  for (let offset = 0; offset < paddedLen; offset += 64) {
    for (let i = 0; i < 16; i++) {
      const p = offset + i * 4;
      w[i] = ((data[p] << 24) | (data[p + 1] << 16) | (data[p + 2] << 8) | data[p + 3]) >>> 0;
    }
    for (let i = 16; i < 64; i++) {
      const s0 = rotr(w[i - 15], 7) ^ rotr(w[i - 15], 18) ^ (w[i - 15] >>> 3);
      const s1 = rotr(w[i - 2], 17) ^ rotr(w[i - 2], 19) ^ (w[i - 2] >>> 10);
      w[i] = (w[i - 16] + s0 + w[i - 7] + s1) >>> 0;
    }
    let a = h0, b = h1, c = h2, d = h3, e = h4, f = h5, g = h6, h = h7;
    for (let i = 0; i < 64; i++) {
      const S1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25);
      const ch = (e & f) ^ ((~e) & g);
      const temp1 = (h + S1 + ch + BK_SHA256_K[i] + w[i]) >>> 0;
      const S0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22);
      const maj = (a & b) ^ (a & c) ^ (b & c);
      const temp2 = (S0 + maj) >>> 0;
      h = g; g = f; f = e; e = (d + temp1) >>> 0;
      d = c; c = b; b = a; a = (temp1 + temp2) >>> 0;
    }
    h0 = (h0 + a) >>> 0; h1 = (h1 + b) >>> 0; h2 = (h2 + c) >>> 0; h3 = (h3 + d) >>> 0;
    h4 = (h4 + e) >>> 0; h5 = (h5 + f) >>> 0; h6 = (h6 + g) >>> 0; h7 = (h7 + h) >>> 0;
  }
  const hex = (x) => ("00000000" + (x >>> 0).toString(16)).slice(-8);
  return hex(h0) + hex(h1) + hex(h2) + hex(h3) + hex(h4) + hex(h5) + hex(h6) + hex(h7);
}

// ---------------------------------------------------------------------------
// Small 3D math helpers
// ---------------------------------------------------------------------------

function bkVSub(a, b) {
  return [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
}

function bkVAdd(a, b) {
  return [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
}

function bkVScale(a, s) {
  return [a[0] * s, a[1] * s, a[2] * s];
}

function bkVDot(a, b) {
  return a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
}

function bkVCross(a, b) {
  return [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
}

function bkVLen(a) {
  return Math.sqrt(a[0] * a[0] + a[1] * a[1] + a[2] * a[2]);
}

function bkVNormalize(a) {
  const len = bkVLen(a);
  if (!(len > 0)) return [0, 0, 0];
  return [a[0] / len, a[1] / len, a[2] / len];
}

function bkVecArray(x, y, z) {
  return [bkClean(x), bkClean(y), bkClean(z)];
}

function bkBBoxFromPoints(points) {
  if (!points || points.length === 0) return null;
  let minX = Infinity, minY = Infinity, minZ = Infinity;
  let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
  let any = false;
  for (let i = 0; i < points.length; i++) {
    const p = points[i];
    if (!p || !bkIsFiniteNumber(p[0]) || !bkIsFiniteNumber(p[1]) || !bkIsFiniteNumber(p[2])) continue;
    any = true;
    if (p[0] < minX) minX = p[0];
    if (p[1] < minY) minY = p[1];
    if (p[2] < minZ) minZ = p[2];
    if (p[0] > maxX) maxX = p[0];
    if (p[1] > maxY) maxY = p[1];
    if (p[2] > maxZ) maxZ = p[2];
  }
  if (!any) return null;
  return {
    min: [bkClean(minX), bkClean(minY), bkClean(minZ)],
    max: [bkClean(maxX), bkClean(maxY), bkClean(maxZ)],
    size: [bkClean(maxX - minX), bkClean(maxY - minY), bkClean(maxZ - minZ)]
  };
}

// ---------------------------------------------------------------------------
// Triangle mesh representation, topology and BVH
// ---------------------------------------------------------------------------

function bkBuildTriMesh(triCoords) {
  const count = Math.floor(triCoords.length / 9);
  const normals = new Float64Array(count * 3);
  const bounds = new Float64Array(count * 6);
  const areas = new Float64Array(count);
  const maxEdges = new Float64Array(count);
  const centroids = new Float64Array(count * 3);
  const degenerate = new Uint8Array(count);
  let minX = Infinity, minY = Infinity, minZ = Infinity;
  let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
  let haveBounds = false;

  for (let i = 0; i < count; i++) {
    const o = i * 9;
    const ax = triCoords[o], ay = triCoords[o + 1], az = triCoords[o + 2];
    const bx = triCoords[o + 3], by = triCoords[o + 4], bz = triCoords[o + 5];
    const cx = triCoords[o + 6], cy = triCoords[o + 7], cz = triCoords[o + 8];
    const finite = Number.isFinite(ax) && Number.isFinite(ay) && Number.isFinite(az) &&
      Number.isFinite(bx) && Number.isFinite(by) && Number.isFinite(bz) &&
      Number.isFinite(cx) && Number.isFinite(cy) && Number.isFinite(cz);
    const tminX = Math.min(ax, bx, cx), tminY = Math.min(ay, by, cy), tminZ = Math.min(az, bz, cz);
    const tmaxX = Math.max(ax, bx, cx), tmaxY = Math.max(ay, by, cy), tmaxZ = Math.max(az, bz, cz);
    const b = i * 6;
    bounds[b] = finite ? bkClean(tminX) : NaN;
    bounds[b + 1] = finite ? bkClean(tminY) : NaN;
    bounds[b + 2] = finite ? bkClean(tminZ) : NaN;
    bounds[b + 3] = finite ? bkClean(tmaxX) : NaN;
    bounds[b + 4] = finite ? bkClean(tmaxY) : NaN;
    bounds[b + 5] = finite ? bkClean(tmaxZ) : NaN;
    const c3 = i * 3;
    centroids[c3] = (ax + bx + cx) / 3;
    centroids[c3 + 1] = (ay + by + cy) / 3;
    centroids[c3 + 2] = (az + bz + cz) / 3;

    const abx = bx - ax, aby = by - ay, abz = bz - az;
    const acx = cx - ax, acy = cy - ay, acz = cz - az;
    const nx = aby * acz - abz * acy;
    const ny = abz * acx - abx * acz;
    const nz = abx * acy - aby * acx;
    const nlen = Math.sqrt(nx * nx + ny * ny + nz * nz);
    const bcx = cx - bx, bcy = cy - by, bcz = cz - bz;
    const eab2 = abx * abx + aby * aby + abz * abz;
    const ebc2 = bcx * bcx + bcy * bcy + bcz * bcz;
    const eca2 = acx * acx + acy * acy + acz * acz;
    const maxEdge = Math.sqrt(Math.max(eab2, ebc2, eca2));
    maxEdges[i] = maxEdge;
    areas[i] = nlen / 2;
    if (!finite || !(maxEdge > 0) || !(nlen > 1e-12 * maxEdge * maxEdge)) {
      degenerate[i] = 1;
      normals[c3] = 0;
      normals[c3 + 1] = 0;
      normals[c3 + 2] = 0;
      continue;
    }
    normals[c3] = nx / nlen;
    normals[c3 + 1] = ny / nlen;
    normals[c3 + 2] = nz / nlen;
    if (tminX < minX) minX = tminX;
    if (tminY < minY) minY = tminY;
    if (tminZ < minZ) minZ = tminZ;
    if (tmaxX > maxX) maxX = tmaxX;
    if (tmaxY > maxY) maxY = tmaxY;
    if (tmaxZ > maxZ) maxZ = tmaxZ;
    haveBounds = true;
  }

  const modelBounds = haveBounds
    ? { min: [bkClean(minX), bkClean(minY), bkClean(minZ)], max: [bkClean(maxX), bkClean(maxY), bkClean(maxZ)] }
    : null;
  const diag = haveBounds
    ? Math.sqrt((maxX - minX) * (maxX - minX) + (maxY - minY) * (maxY - minY) + (maxZ - minZ) * (maxZ - minZ))
    : 1;
  return {
    count: count,
    coords: triCoords,
    normals: normals,
    bounds: bounds,
    areas: areas,
    maxEdges: maxEdges,
    centroids: centroids,
    degenerate: degenerate,
    modelBounds: modelBounds,
    diagonal: diag > 0 ? diag : 1
  };
}

// Weld STL vertices by coordinate quantization. STL repeats every vertex per
// triangle; shared float32 values map to one deterministic welded id.
function bkWeldTriVertices(mesh, tolerance) {
  const grid = Math.max(tolerance, 1e-9);
  const map = new Map();
  const cornerVerts = new Int32Array(mesh.count * 3);
  let nextId = 0;
  const c = mesh.coords;
  for (let i = 0; i < mesh.count; i++) {
    for (let k = 0; k < 3; k++) {
      const o = i * 9 + k * 3;
      const x = c[o], y = c[o + 1], z = c[o + 2];
      let id;
      if (!Number.isFinite(x) || !Number.isFinite(y) || !Number.isFinite(z)) {
        id = -1;
      } else {
        const key = Math.round(x / grid) + "," + Math.round(y / grid) + "," + Math.round(z / grid);
        id = map.get(key);
        if (id === undefined) {
          id = nextId++;
          map.set(key, id);
        }
      }
      cornerVerts[i * 3 + k] = id;
    }
  }
  return { cornerVerts: cornerVerts, uniqueVertices: nextId };
}

function bkComputeTopology(mesh, cornerVerts) {
  const edgeMap = new Map();
  let volume6 = 0;
  const c = mesh.coords;
  for (let i = 0; i < mesh.count; i++) {
    if (mesh.degenerate[i]) continue;
    const o = i * 9;
    const ax = c[o], ay = c[o + 1], az = c[o + 2];
    const bx = c[o + 3], by = c[o + 4], bz = c[o + 5];
    const cx = c[o + 6], cy = c[o + 7], cz = c[o + 8];
    volume6 += ax * (by * cz - bz * cy) + ay * (bz * cx - bx * cz) + az * (bx * cy - by * cx);
    const v0 = cornerVerts[i * 3], v1 = cornerVerts[i * 3 + 1], v2 = cornerVerts[i * 3 + 2];
    if (v0 >= 0 && v1 >= 0) {
      const reverse = v0 > v1;
      const key = reverse ? v1 + "," + v0 : v0 + "," + v1;
      let rec = edgeMap.get(key);
      if (rec === undefined) { rec = { uses: 0, dir: 0 }; edgeMap.set(key, rec); }
      rec.uses++;
      rec.dir += reverse ? -1 : 1;
    }
    if (v1 >= 0 && v2 >= 0) {
      const reverse = v1 > v2;
      const key = reverse ? v2 + "," + v1 : v1 + "," + v2;
      let rec = edgeMap.get(key);
      if (rec === undefined) { rec = { uses: 0, dir: 0 }; edgeMap.set(key, rec); }
      rec.uses++;
      rec.dir += reverse ? -1 : 1;
    }
    if (v2 >= 0 && v0 >= 0) {
      const reverse = v2 > v0;
      const key = reverse ? v0 + "," + v2 : v2 + "," + v0;
      let rec = edgeMap.get(key);
      if (rec === undefined) { rec = { uses: 0, dir: 0 }; edgeMap.set(key, rec); }
      rec.uses++;
      rec.dir += reverse ? -1 : 1;
    }
  }
  let boundaryEdges = 0;
  let nonManifoldEdges = 0;
  let inconsistentEdges = 0;
  edgeMap.forEach((rec) => {
    if (rec.uses === 1) boundaryEdges++;
    if (rec.uses !== 2) nonManifoldEdges++;
    if (rec.uses === 2 && rec.dir !== 0) inconsistentEdges++;
  });
  return {
    edges_total: edgeMap.size,
    boundary_edges: boundaryEdges,
    non_manifold_edges: nonManifoldEdges,
    inconsistent_edges: inconsistentEdges,
    signed_volume: volume6 / 6
  };
}

function bkBvhBuild(mesh) {
  const ids = [];
  for (let i = 0; i < mesh.count; i++) if (!mesh.degenerate[i]) ids.push(i);
  if (ids.length === 0) return null;
  const b = mesh.bounds;
  const c = mesh.centroids;

  function build(list) {
    let minX = Infinity, minY = Infinity, minZ = Infinity;
    let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
    let cminX = Infinity, cminY = Infinity, cminZ = Infinity;
    let cmaxX = -Infinity, cmaxY = -Infinity, cmaxZ = -Infinity;
    for (let k = 0; k < list.length; k++) {
      const ti = list[k];
      const bi = ti * 6;
      if (b[bi] < minX) minX = b[bi];
      if (b[bi + 1] < minY) minY = b[bi + 1];
      if (b[bi + 2] < minZ) minZ = b[bi + 2];
      if (b[bi + 3] > maxX) maxX = b[bi + 3];
      if (b[bi + 4] > maxY) maxY = b[bi + 4];
      if (b[bi + 5] > maxZ) maxZ = b[bi + 5];
      const ci = ti * 3;
      if (c[ci] < cminX) cminX = c[ci];
      if (c[ci + 1] < cminY) cminY = c[ci + 1];
      if (c[ci + 2] < cminZ) cminZ = c[ci + 2];
      if (c[ci] > cmaxX) cmaxX = c[ci];
      if (c[ci + 1] > cmaxY) cmaxY = c[ci + 1];
      if (c[ci + 2] > cmaxZ) cmaxZ = c[ci + 2];
    }
    const node = {
      min: [bkClean(minX), bkClean(minY), bkClean(minZ)],
      max: [bkClean(maxX), bkClean(maxY), bkClean(maxZ)],
      leaf: false,
      indices: null,
      left: null,
      right: null
    };
    if (list.length <= 8) {
      node.leaf = true;
      node.indices = list;
      return node;
    }
    const sx = cmaxX - cminX, sy = cmaxY - cminY, sz = cmaxZ - cminZ;
    const axis = sx >= sy && sx >= sz ? 0 : (sy >= sz ? 1 : 2);
    const sorted = list.slice();
    sorted.sort((a, bId) => {
      const va = c[a * 3 + axis];
      const vb = c[bId * 3 + axis];
      return va < vb ? -1 : (va > vb ? 1 : (a < bId ? -1 : (a > bId ? 1 : 0)));
    });
    const mid = sorted.length >> 1;
    node.left = build(sorted.slice(0, mid));
    node.right = build(sorted.slice(mid));
    return node;
  }
  return build(ids);
}

function bkBoxEntry(origin, dir, min, max, maxT) {
  let tmin = 0;
  let tmax = maxT;
  for (let a = 0; a < 3; a++) {
    const o = origin[a], d = dir[a];
    if (Math.abs(d) < 1e-15) {
      if (o < min[a] || o > max[a]) return Infinity;
    } else {
      let t1 = (min[a] - o) / d;
      let t2 = (max[a] - o) / d;
      if (t1 > t2) { const tmp = t1; t1 = t2; t2 = tmp; }
      if (t1 > tmin) tmin = t1;
      if (t2 < tmax) tmax = t2;
      if (tmin > tmax) return Infinity;
    }
  }
  return tmin;
}

function bkRayTriangle(origin, dir, mesh, triIndex, minT, maxT) {
  const c = mesh.coords;
  const o = triIndex * 9;
  const ax = c[o], ay = c[o + 1], az = c[o + 2];
  const bx = c[o + 3], by = c[o + 4], bz = c[o + 5];
  const cx = c[o + 6], cy = c[o + 7], cz = c[o + 8];
  const e1x = bx - ax, e1y = by - ay, e1z = bz - az;
  const e2x = cx - ax, e2y = cy - ay, e2z = cz - az;
  const px = dir[1] * e2z - dir[2] * e2y;
  const py = dir[2] * e2x - dir[0] * e2z;
  const pz = dir[0] * e2y - dir[1] * e2x;
  const det = e1x * px + e1y * py + e1z * pz;
  if (Math.abs(det) <= 1e-14) return null;
  const inv = 1 / det;
  const tx = origin[0] - ax, ty = origin[1] - ay, tz = origin[2] - az;
  const u = (tx * px + ty * py + tz * pz) * inv;
  if (u < -1e-9 || u > 1 + 1e-9) return null;
  const qx = ty * e1z - tz * e1y;
  const qy = tz * e1x - tx * e1z;
  const qz = tx * e1y - ty * e1x;
  const v = (dir[0] * qx + dir[1] * qy + dir[2] * qz) * inv;
  if (v < -1e-9 || u + v > 1 + 1e-9) return null;
  const t = (e2x * qx + e2y * qy + e2z * qz) * inv;
  if (!(t > minT && t < maxT)) return null;
  return { t: t, tri: triIndex, u: u, v: v };
}

// Find the nearest forward hit. The nearest hit is valid only when its outward
// normal points along the ray (an exit/opposite face). A nearest invalid hit is
// never skipped in favour of a farther face across an air gap.
function bkCastRay(mesh, bvh, origin, dir, minT, maxT, skipTri, oppositeDotMin, tieTol) {
  if (bvh === null) return { status: "missed", hit: null };
  let nearestAny = null;
  let nearestValid = null;
  let nearestAnyDot = 0;
  const stack = [bvh];
  while (stack.length > 0) {
    const node = stack.pop();
    const limit = nearestAny !== null ? nearestAny.t + tieTol : maxT;
    if (bkBoxEntry(origin, dir, node.min, node.max, limit) === Infinity) continue;
    if (node.leaf) {
      const list = node.indices;
      for (let k = 0; k < list.length; k++) {
        const ti = list[k];
        if (ti === skipTri) continue;
        const hit = bkRayTriangle(origin, dir, mesh, ti, minT, nearestAny !== null ? nearestAny.t + tieTol : maxT);
        if (hit === null) continue;
        const no = ti * 3;
        const dot = mesh.normals[no] * dir[0] + mesh.normals[no + 1] * dir[1] + mesh.normals[no + 2] * dir[2];
        const valid = dot > oppositeDotMin;
        if (nearestAny === null || hit.t < nearestAny.t - tieTol) {
          nearestAny = hit;
          nearestAnyDot = dot;
          nearestValid = valid ? hit : null;
        } else if (hit.t <= nearestAny.t + tieTol) {
          if (hit.t < nearestAny.t) {
            nearestAny = hit;
            nearestAnyDot = dot;
            if (nearestValid !== null && nearestValid.t > nearestAny.t + tieTol) nearestValid = null;
          }
          if (valid && (nearestValid === null || hit.t < nearestValid.t)) nearestValid = hit;
        }
      }
    } else {
      const lEntry = bkBoxEntry(origin, dir, node.left.min, node.left.max, limit);
      const rEntry = bkBoxEntry(origin, dir, node.right.min, node.right.max, limit);
      if (lEntry !== Infinity && rEntry !== Infinity) {
        if (lEntry <= rEntry) {
          stack.push(node.right);
          stack.push(node.left);
        } else {
          stack.push(node.left);
          stack.push(node.right);
        }
      } else if (lEntry !== Infinity) {
        stack.push(node.left);
      } else if (rEntry !== Infinity) {
        stack.push(node.right);
      }
    }
  }
  if (nearestAny === null) return { status: "missed", hit: null, dot: null };
  if (nearestValid !== null && nearestValid.t <= nearestAny.t + tieTol) {
    return { status: "valid", hit: nearestValid, dot: nearestAnyDot };
  }
  return { status: "non_opposite", hit: nearestAny, dot: nearestAnyDot };
}

// ---------------------------------------------------------------------------
// Self-intersection screening (non-adjacent triangle pairs)
// ---------------------------------------------------------------------------

function bkSegmentTriangle(p, q, triCoords, triIndex) {
  const o = triIndex * 9;
  const ax = triCoords[o], ay = triCoords[o + 1], az = triCoords[o + 2];
  const bx = triCoords[o + 3], by = triCoords[o + 4], bz = triCoords[o + 5];
  const cx = triCoords[o + 6], cy = triCoords[o + 7], cz = triCoords[o + 8];
  const dx = q[0] - p[0], dy = q[1] - p[1], dz = q[2] - p[2];
  const e1x = bx - ax, e1y = by - ay, e1z = bz - az;
  const e2x = cx - ax, e2y = cy - ay, e2z = cz - az;
  const px = dy * e2z - dz * e2y;
  const py = dz * e2x - dx * e2z;
  const pz = dx * e2y - dy * e2x;
  const det = e1x * px + e1y * py + e1z * pz;
  if (Math.abs(det) <= 1e-14) return null;
  const inv = 1 / det;
  const tx = p[0] - ax, ty = p[1] - ay, tz = p[2] - az;
  const u = (tx * px + ty * py + tz * pz) * inv;
  if (u < -1e-9 || u > 1 + 1e-9) return null;
  const qx = ty * e1z - tz * e1y;
  const qy = tz * e1x - tx * e1z;
  const qz = tx * e1y - ty * e1x;
  const v = (dx * qx + dy * qy + dz * qz) * inv;
  if (v < -1e-9 || u + v > 1 + 1e-9) return null;
  const t = (e2x * qx + e2y * qy + e2z * qz) * inv;
  if (t < -1e-9 || t > 1 + 1e-9) return null;
  return {
    t: t,
    u: u,
    v: v,
    point: [bkClean(p[0] + dx * t), bkClean(p[1] + dy * t), bkClean(p[2] + dz * t)]
  };
}

function bkTrianglesSelfIntersect(mesh, cornerVerts, a, b) {
  const va0 = cornerVerts[a * 3], va1 = cornerVerts[a * 3 + 1], va2 = cornerVerts[a * 3 + 2];
  const vb0 = cornerVerts[b * 3], vb1 = cornerVerts[b * 3 + 1], vb2 = cornerVerts[b * 3 + 2];
  if (va0 >= 0 && (va0 === vb0 || va0 === vb1 || va0 === vb2)) return null;
  if (va1 >= 0 && (va1 === vb0 || va1 === vb1 || va1 === vb2)) return null;
  if (va2 >= 0 && (va2 === vb0 || va2 === vb1 || va2 === vb2)) return null;
  const c = mesh.coords;
  const oa = a * 9, ob = b * 9;
  const pa0 = [c[oa], c[oa + 1], c[oa + 2]];
  const pa1 = [c[oa + 3], c[oa + 4], c[oa + 5]];
  const pa2 = [c[oa + 6], c[oa + 7], c[oa + 8]];
  const pb0 = [c[ob], c[ob + 1], c[ob + 2]];
  const pb1 = [c[ob + 3], c[ob + 4], c[ob + 5]];
  const pb2 = [c[ob + 6], c[ob + 7], c[ob + 8]];
  const hit = bkSegmentTriangle(pa0, pa1, c, b) || bkSegmentTriangle(pa1, pa2, c, b) ||
    bkSegmentTriangle(pa2, pa0, c, b) || bkSegmentTriangle(pb0, pb1, c, a) ||
    bkSegmentTriangle(pb1, pb2, c, a) || bkSegmentTriangle(pb2, pb0, c, a);
  return hit;
}

function bkDetectSelfIntersections(mesh, cornerVerts, bvh, maxPairs) {
  if (bvh === null) {
    return { count: 0, samples: [], complete: true, pairs_checked: 0 };
  }
  const limit = maxPairs || 500000;
  let checked = 0;
  let count = 0;
  let complete = true;
  const samples = [];
  // Traverse node pairs with left/right ordering so each leaf pair is visited once.
  function walk(na, nb) {
    if (!complete) return;
    if (na === nb) {
      if (na.leaf) {
        const l = na.indices;
        for (let i = 0; i < l.length; i++) {
          for (let j = i + 1; j < l.length; j++) {
            checked++;
            if (checked > limit) { complete = false; return; }
            const hit = bkTrianglesSelfIntersect(mesh, cornerVerts, l[i], l[j]);
            if (hit !== null) {
              count++;
              if (samples.length < BK_DEFAULT_SAMPLE_LIMIT) {
                samples.push({ triangle_a: l[i], triangle_b: l[j], point: hit.point });
              }
            }
          }
        }
        return;
      }
      walk(na.left, na.left);
      walk(na.right, na.right);
      walk(na.left, na.right);
      return;
    }
    const amin = na.min, amax = na.max, bmin = nb.min, bmax = nb.max;
    if (amax[0] < bmin[0] || bmax[0] < amin[0] ||
        amax[1] < bmin[1] || bmax[1] < amin[1] ||
        amax[2] < bmin[2] || bmax[2] < amin[2]) return;
    if (na.leaf && nb.leaf) {
      const la = na.indices, lb = nb.indices;
      for (let i = 0; i < la.length; i++) {
        for (let j = 0; j < lb.length; j++) {
          checked++;
          if (checked > limit) { complete = false; return; }
          const a = la[i], b = lb[j];
          const hit = bkTrianglesSelfIntersect(mesh, cornerVerts, a, b);
          if (hit !== null) {
            count++;
            if (samples.length < BK_DEFAULT_SAMPLE_LIMIT) {
              samples.push({ triangle_a: a, triangle_b: b, point: hit.point });
            }
          }
        }
      }
      return;
    }
    if (!na.leaf && !nb.leaf) {
      walk(na.left, nb.left);
      walk(na.left, nb.right);
      walk(na.right, nb.left);
      walk(na.right, nb.right);
    } else if (!na.leaf) {
      walk(na.left, nb);
      walk(na.right, nb);
    } else {
      walk(na, nb.left);
      walk(na, nb.right);
    }
  }
  walk(bvh, bvh);
  return { count: count, samples: samples, complete: complete, pairs_checked: checked };
}

// ---------------------------------------------------------------------------
// Deterministic wall-thickness sampling
// ---------------------------------------------------------------------------

function bkSampleKey(w0, w1, w2) {
  return Math.round(w0 * 1e9) + "," + Math.round(w1 * 1e9) + "," + Math.round(w2 * 1e9);
}

function bkAddSample(samples, seen, a, b, c, w0, w1, w2, kind) {
  const key = bkSampleKey(w0, w1, w2);
  if (seen.has(key)) return false;
  seen.add(key);
  samples.push({
    w: [w0, w1, w2],
    point: [
      a[0] * w0 + b[0] * w1 + c[0] * w2,
      a[1] * w0 + b[1] * w1 + c[1] * w2,
      a[2] * w0 + b[2] * w1 + c[2] * w2
    ],
    kind: kind
  });
  return true;
}

function bkAddBaseSamples(samples, seen, a, b, c, fNear) {
  bkAddSample(samples, seen, a, b, c, 1 / 3, 1 / 3, 1 / 3, "centroid");
  bkAddSample(samples, seen, a, b, c, 1 - 2 * fNear, fNear, fNear, "near_vertex_a");
  bkAddSample(samples, seen, a, b, c, fNear, 1 - 2 * fNear, fNear, "near_vertex_b");
  bkAddSample(samples, seen, a, b, c, fNear, fNear, 1 - 2 * fNear, "near_vertex_c");
  const ts = [0.25, 0.5, 0.75];
  for (let k = 0; k < ts.length; k++) {
    const t = ts[k];
    const u = (1 - t) * (1 - fNear);
    const v = t * (1 - fNear);
    bkAddSample(samples, seen, a, b, c, u, v, fNear, "near_edge_ab");
    bkAddSample(samples, seen, a, b, c, fNear, u, v, "near_edge_bc");
    bkAddSample(samples, seen, a, b, c, v, fNear, u, "near_edge_ca");
  }
}

function bkAddGridSamples(samples, seen, a, b, c, n) {
  if (n < 3) return;
  for (let i = 1; i <= n - 2; i++) {
    for (let j = 1; j <= n - i - 1; j++) {
      const k = n - i - j;
      if (k < 1) continue;
      bkAddSample(samples, seen, a, b, c, i / n, j / n, k / n, "grid_" + n);
    }
  }
}

function bkThinBetter(candidate, current) {
  if (current === null) return true;
  if (candidate.thickness < current.thickness - 1e-12) return true;
  if (Math.abs(candidate.thickness - current.thickness) <= 1e-12) {
    if (candidate.triangle_index < current.triangle_index) return true;
    if (candidate.triangle_index === current.triangle_index && candidate.sample_index < current.sample_index) return true;
  }
  return false;
}

// Analyze wall thickness by deterministic inward rays from every triangle.
// Every original triangle stays in total_triangles, including degenerate
// triangles and triangles with no valid opposite face. Coverage 1.0 is tested
// by integer equality of sampled_triangles and total_triangles. The result is
// a sampled screening measurement, not a global lower bound.
function bkAnalyzeWall(mesh, topology, opts) {
  const threshold = opts.threshold;
  const tolerance = opts.tolerance;
  const coverageRequired = opts.coverageRequired;
  const gridInitialMax = opts.gridInitialMax || BK_DEFAULT_GRID_INITIAL_DIV;
  const gridMaxDiv = Math.max(gridInitialMax, opts.gridMaxDiv || BK_DEFAULT_GRID_MAX_DIV);
  const bvh = opts.bvh !== undefined ? opts.bvh : bkBvhBuild(mesh);
  const maxSelfPairs = opts.maxSelfPairs || 500000;
  const diag = mesh.diagonal;
  const originEps = Math.max(tolerance * 0.5, diag * 1e-12);
  const minT = diag * 1e-12;
  const tieTol = Math.max(diag * 1e-9, tolerance * 0.01);
  const oppositeDotMin = BK_WALL_OPPOSITE_NORMAL_DOT_MIN;
  const grazingEpsilon = Math.min(
    Math.max(tolerance * 10, diag * 1e-9),
    threshold * 0.05
  );

  let sampledTriangles = 0;
  let degenerateTriangles = 0;
  let noHitTriangles = 0;
  let belowThresholdTriangles = 0;
  let raysCast = 0;
  let validRays = 0;
  let unresolvedRays = 0;
  let missedRays = 0;
  let oppositeRejectedRays = 0;
  let ambiguousDirectionRays = 0;
  let selfHitRays = 0;
  let grazingEdgeRays = 0;
  let adaptiveRefinements = 0;
  let samplesPerTriangleMin = null;
  let samplesPerTriangleMax = null;
  let thinnest = null;
  const missingSamples = [];

  for (let i = 0; i < mesh.count; i++) {
    const co = i * 9;
    const a = [mesh.coords[co], mesh.coords[co + 1], mesh.coords[co + 2]];
    const b = [mesh.coords[co + 3], mesh.coords[co + 4], mesh.coords[co + 5]];
    const c = [mesh.coords[co + 6], mesh.coords[co + 7], mesh.coords[co + 8]];
    if (mesh.degenerate[i]) {
      degenerateTriangles++;
      if (missingSamples.length < BK_DEFAULT_SAMPLE_LIMIT) {
        missingSamples.push({
          triangle_index: i,
          reason: "degenerate",
          point: [mesh.centroids[i * 3], mesh.centroids[i * 3 + 1], mesh.centroids[i * 3 + 2]],
          normal: null
        });
      }
      continue;
    }

    const no = i * 3;
    const normal = [mesh.normals[no], mesh.normals[no + 1], mesh.normals[no + 2]];
    const dir = [-normal[0], -normal[1], -normal[2]];
    const maxEdge = mesh.maxEdges[i];
    const fNear = Math.min(0.01, Math.max(1e-9, Math.max(tolerance, maxEdge * 1e-6) / Math.max(maxEdge, 1e-30)));
    const samples = [];
    const seen = new Set();
    bkAddBaseSamples(samples, seen, a, b, c, fNear);
    const gridInitial = Math.min(gridInitialMax,
      Math.max(1, Math.ceil(maxEdge / Math.max(threshold * 1.5, tolerance * 1000))));
    bkAddGridSamples(samples, seen, a, b, c, gridInitial);

    let triHasValid = false;
    let triMin = Infinity;
    let triMax = -Infinity;
    let triBelow = 0;
    let triMissed = 0;
    let triNonOpposite = 0;

    const castOne = (sample, sampleIndex) => {
      raysCast++;
      const point = sample.point;
      const origin = [
        point[0] + dir[0] * originEps,
        point[1] + dir[1] * originEps,
        point[2] + dir[2] * originEps
      ];
      const res = bkCastRay(mesh, bvh, origin, dir, minT, Infinity, i, oppositeDotMin, tieTol);
      if (res.status === "valid") {
        const thickness = originEps + res.hit.t;
        if (bkIsFiniteNumber(thickness) && thickness > grazingEpsilon) {
          validRays++;
          triHasValid = true;
          if (thickness < triMin) triMin = thickness;
          if (thickness > triMax) triMax = thickness;
          if (thickness + tolerance < threshold) triBelow++;
          const ht = res.hit.t;
          const candidate = {
            thickness: thickness,
            triangle_index: i,
            sample_index: sampleIndex,
            point: [bkClean(point[0]), bkClean(point[1]), bkClean(point[2])],
            normal: [bkClean(normal[0]), bkClean(normal[1]), bkClean(normal[2])],
            hit_triangle_index: res.hit.tri,
            hit_point: [
              bkClean(origin[0] + dir[0] * ht),
              bkClean(origin[1] + dir[1] * ht),
              bkClean(origin[2] + dir[2] * ht)
            ],
            barycentric: [bkClean(sample.w[0]), bkClean(sample.w[1]), bkClean(sample.w[2])],
            sample_kind: sample.kind
          };
          if (bkThinBetter(candidate, thinnest)) thinnest = candidate;
          return;
        }
        unresolvedRays++;
        grazingEdgeRays++;
        return;
      }
      unresolvedRays++;
      if (res.status === "missed") {
        missedRays++;
        triMissed++;
      } else if (res.status === "non_opposite") {
        triNonOpposite++;
        const dot = res.dot === null || res.dot === undefined ? 0 : res.dot;
        if (dot <= 1e-6) ambiguousDirectionRays++;
        else oppositeRejectedRays++;
      } else if (res.status === "self_hit") {
        selfHitRays++;
      } else {
        missedRays++;
        triMissed++;
      }
    };

    for (let s = 0; s < samples.length; s++) castOne(samples[s], s);
    if (triHasValid && gridInitial < gridMaxDiv) {
      const range = triMax - triMin;
      const refine = range > threshold * 0.25 || (range > tolerance * 100 && maxEdge > threshold * 2);
      if (refine) {
        const before = samples.length;
        bkAddGridSamples(samples, seen, a, b, c, gridMaxDiv);
        for (let s = before; s < samples.length; s++) castOne(samples[s], s);
        adaptiveRefinements++;
      }
    }

    if (samplesPerTriangleMin === null || samples.length < samplesPerTriangleMin) samplesPerTriangleMin = samples.length;
    if (samplesPerTriangleMax === null || samples.length > samplesPerTriangleMax) samplesPerTriangleMax = samples.length;
    if (triHasValid) {
      sampledTriangles++;
      if (triBelow > 0) belowThresholdTriangles++;
    } else {
      noHitTriangles++;
      if (missingSamples.length < BK_DEFAULT_SAMPLE_LIMIT) {
        missingSamples.push({
          triangle_index: i,
          reason: triNonOpposite > 0 && triMissed > 0
            ? "mixed_no_valid_opposite"
            : (triNonOpposite > 0 ? "no_valid_opposite" : "missed"),
          point: [mesh.centroids[i * 3], mesh.centroids[i * 3 + 1], mesh.centroids[i * 3 + 2]],
          normal: normal
        });
      }
    }
  }

  const totalTriangles = mesh.count;
  const unresolvedTriangles = totalTriangles - sampledTriangles;
  const coverageRatio = totalTriangles > 0 ? sampledTriangles / totalTriangles : 0;
  const coverageMet = totalTriangles > 0 && (coverageRequired === 1
    ? sampledTriangles === totalTriangles
    : coverageRatio >= coverageRequired);
  const minSampled = thinnest === null ? null : bkClean(thinnest.thickness);
  const thresholdMet = minSampled !== null && minSampled + tolerance >= threshold;
  const validRayRatio = raysCast > 0 ? validRays / raysCast : 0;
  const selfIntersections = bkDetectSelfIntersections(mesh, opts.cornerVerts, bvh, maxSelfPairs);

  return {
    total_triangles: totalTriangles,
    sampled_triangles: sampledTriangles,
    unresolved_triangles: unresolvedTriangles,
    unresolved_rays: unresolvedRays,
    unresolved: {
      triangles: unresolvedTriangles,
      rays: unresolvedRays,
      degenerate_triangles: degenerateTriangles,
      no_hit_triangles: noHitTriangles,
      missed_rays: missedRays,
      opposite_face_rejected_rays: oppositeRejectedRays,
      ambiguous_direction_rays: ambiguousDirectionRays,
      self_hit_rays: selfHitRays,
      grazing_edge_rays: grazingEdgeRays
    },
    degenerate_triangles: degenerateTriangles,
    no_hit_triangles: noHitTriangles,
    below_threshold_triangles: belowThresholdTriangles,
    coverage_ratio: coverageRatio,
    coverage_requirement_met: coverageMet,
    min_sampled: minSampled,
    threshold_met: thresholdMet,
    thinnest: thinnest,
    rays_cast: raysCast,
    valid_rays: validRays,
    unresolved_rays: unresolvedRays,
    valid_ray_ratio: validRayRatio,
    missed_rays: missedRays,
    opposite_face_rejected_rays: oppositeRejectedRays,
    ambiguous_direction_rays: ambiguousDirectionRays,
    self_hit_rays: selfHitRays,
    grazing_edge_rays: grazingEdgeRays,
    grazing_edge_epsilon: grazingEpsilon,
    adaptive_refinements: adaptiveRefinements,
    samples_per_triangle_min: samplesPerTriangleMin === null ? 0 : samplesPerTriangleMin,
    samples_per_triangle_max: samplesPerTriangleMax === null ? 0 : samplesPerTriangleMax,
    missing_triangles: missingSamples,
    missing_count: degenerateTriangles + noHitTriangles,
    self_intersections: selfIntersections,
    origin_epsilon: originEps,
    direction_tolerance: oppositeDotMin,
    ray_tie_tolerance: tieTol
  };
}

// ---------------------------------------------------------------------------
// Binary STL parsing (millimetres, Z-up; read-only bytes)
// ---------------------------------------------------------------------------

function bkParseBinaryStl(bytes) {
  if (!(bytes instanceof Uint8Array)) {
    try {
      bytes = new Uint8Array(bytes);
    } catch (err) {
      throw bkFail("INVALID_STL", "STL bytes are not a Uint8Array", "Pass a binary STL file");
    }
  }
  if (bytes.length < 84) {
    throw bkFail("INVALID_STL",
      "binary STL is shorter than the 84-byte header (got " + bytes.length + " bytes)",
      "Pass a binary STL exported with millimeter Z-up coordinates",
      { bytes: bytes.length });
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const count = view.getUint32(80, true);
  const expected = 84 + 50 * count;
  if (expected > bytes.length || expected !== bytes.length) {
    throw bkFail("INVALID_STL",
      "binary STL length does not match its triangle count (count " + count +
        ", expected " + expected + " bytes, got " + bytes.length + ")",
      "Only binary STL with an exact 84 + 50 * triangle_count byte length is accepted",
      { triangle_count: count, expected_bytes: expected, actual_bytes: bytes.length });
  }
  const triCoords = new Float64Array(count * 9);
  for (let i = 0; i < count; i++) {
    const base = 84 + i * 50 + 12;
    for (let k = 0; k < 9; k++) {
      triCoords[i * 9 + k] = view.getFloat32(base + k * 4, true);
    }
  }
  return { mesh: bkBuildTriMesh(triCoords), count: count };
}

// ---------------------------------------------------------------------------
// Scene context, part resolution, geometry extraction and native pair queries
// ---------------------------------------------------------------------------

function bkSceneContext() {
  C.view_layer.update();
  const settings = C.scene && C.scene.unit_settings ? C.scene.unit_settings : null;
  const system = settings && settings.system ? String(settings.system) : "NONE";
  let scale = 1;
  let scaleKnown = true;
  let scaleSource = "unscaled_default_meters";
  if (system === "METRIC") {
    if (settings && bkIsFiniteNumber(settings.scale_length) && settings.scale_length > 0) {
      scale = settings.scale_length;
      scaleSource = "metric_scale_length";
    } else {
      scale = null;
      scaleKnown = false;
      scaleSource = "invalid_metric_scale_length";
    }
  } else if (system === "NONE") {
    scale = 1;
    scaleSource = "unscaled_default_meters";
  } else {
    scale = 1;
    scaleKnown = false;
    scaleSource = system.toLowerCase() + "_units_unverified";
  }
  return {
    unit_system: system,
    scale: scale,
    scale_known: scaleKnown,
    scale_source: scaleSource,
    depsgraph: C.evaluated_depsgraph_get()
  };
}

function bkRequireSceneScale(ctx) {
  if (ctx.scale === null || !bkIsFiniteNumber(ctx.scale) || !(ctx.scale > 0)) {
    throw bkFail("UNSUPPORTED_UNITS",
      "scene unit scale is not a positive finite METRIC scale_length",
      "Set C.scene.unit_settings.system = \"METRIC\" and a positive scale_length before measuring in world metres",
      { unit_system: ctx.unit_system, scale_source: ctx.scale_source });
  }
  return ctx.scale;
}

function bkSceneObjectList() {
  const list = [];
  for (const ob of C.scene.objects) list.push(ob);
  list.sort((a, b) => (a.name < b.name ? -1 : (a.name > b.name ? 1 : 0)));
  return list;
}

function bkPartObjectList() {
  const byName = new Map();
  const add = (ob) => {
    if (!ob || byName.has(ob.name)) return;
    byName.set(ob.name, ob);
  };
  const all = bkSceneObjectList();
  for (let i = 0; i < all.length; i++) {
    const ob = all[i];
    if (ob.type !== "MESH") continue;
    add(ob);
    let parent = ob.parent;
    while (parent !== null && parent !== undefined) {
      if (parent.type === "EMPTY") add(parent);
      parent = parent.parent;
    }
  }
  const out = [];
  byName.forEach((ob) => out.push(ob));
  out.sort((a, b) => (a.name < b.name ? -1 : (a.name > b.name ? 1 : 0)));
  return out;
}

function bkMeshObjectList() {
  const out = [];
  const all = bkSceneObjectList();
  for (let i = 0; i < all.length; i++) if (all[i].type === "MESH") out.push(all[i]);
  return out;
}

function bkIdIndex() {
  const counts = new Map();
  const matches = new Map();
  for (const ob of C.scene.objects) {
    const raw = ob["bk_id"];
    if (typeof raw !== "string" || raw.length === 0) continue;
    counts.set(raw, (counts.get(raw) || 0) + 1);
    let list = matches.get(raw);
    if (list === undefined) { list = []; matches.set(raw, list); }
    list.push(ob);
  }
  return { counts: counts, matches: matches };
}

function bkUniqueObjectId(ob, idx) {
  const raw = ob["bk_id"];
  if (typeof raw !== "string" || raw.length === 0 || raw.trim().length === 0) return null;
  if (idx && idx.counts.get(raw) !== 1) return null;
  return raw;
}

function bkObjectIdEvidence(ob, idx) {
  const raw = ob["bk_id"];
  if (typeof raw !== "string" || raw.length === 0) return null;
  if (idx && idx.counts.get(raw) > 1) return raw;
  return raw;
}

function bkResolvePartId(raw, field, requireMesh, idx) {
  if (typeof raw !== "string" || raw.length === 0 || raw.trim().length === 0) {
    throw bkFail("INVALID_PART",
      field + " must be a unique nonempty string bk_id (got " + bkFormatValue(raw) + ")",
      "Pass part as the unique string bk_id of a part in the active scene",
      { field: field });
  }
  const matches = idx && idx.matches.has(raw)
    ? idx.matches.get(raw)
    : (() => { const a = []; for (const ob of C.scene.objects) if (typeof ob["bk_id"] === "string" && ob["bk_id"] === raw) a.push(ob); return a; })();
  if (matches.length === 0) {
    throw bkFail("TARGET_NOT_FOUND",
      field + " '" + raw + "' does not match any active-scene bk_id",
      "Read bk inspect or the scene inventory for a current unique string bk_id",
      { field: field, part: raw });
  }
  if (matches.length > 1) {
    throw bkFail("DUPLICATE_TARGET_ID",
      field + " '" + raw + "' matches " + matches.length + " active-scene objects",
      "Make every part bk_id unique; numeric or duplicate string ids are rejected",
      { field: field, part: raw, objects: matches.map((ob) => ob.name) });
  }
  const ob = matches[0];
  if (requireMesh && ob.type !== "MESH") {
    throw bkFail("TARGET_NOT_MESH",
      field + " '" + raw + "' resolves to a " + ob.type + " object, not a MESH part",
      "Choose the unique string bk_id of a MESH part",
      { field: field, part: raw, object: ob.name, type: ob.type });
  }
  return ob;
}

function bkResolveTargetOption(params, requireMesh, idx) {
  if (params.part === undefined || params.part === null) return null;
  return bkResolvePartId(params.part, "part", requireMesh, idx);
}

function bkResolveAgainstOption(params, requireMesh, idx) {
  if (params.against === undefined || params.against === null) return null;
  if (params.part === undefined || params.part === null) {
    throw bkFail("INVALID_PARAMS", "against requires part",
      "Pass part plus an optional against bk_id for a single pair", { option: "against" });
  }
  return bkResolvePartId(params.against, "against", requireMesh, idx);
}

function bkExtractPartGeometry(ob, ctx) {
  const dg = ctx.depsgraph;
  let entry = null;
  try {
    entry = dg.objects.get(ob.name);
  } catch (err) {
    entry = null;
  }
  if (!entry) {
    return { evaluated: false, reason: "not_in_evaluated_depsgraph", object_name: ob.name };
  }
  let ev = null;
  let mesh = null;
  try {
    ev = ob.evaluated_get(dg);
    mesh = ev.to_mesh();
    const nv = mesh.vertices.length;
    const co = new Float32Array(nv * 3);
    if (nv > 0) mesh.vertices.foreach_get("co", co);
    const nf = mesh.polygons.length;
    let nt = 0;
    let triVerts = null;
    let triPoly = null;
    if (nf > 0) {
      mesh.calc_loop_triangles();
      nt = mesh.loop_triangles.length;
      triVerts = new Int32Array(nt * 3);
      triPoly = new Int32Array(nt);
      if (nt > 0) {
        mesh.loop_triangles.foreach_get("vertices", triVerts);
        mesh.loop_triangles.foreach_get("polygon_index", triPoly);
      }
    }
    const mw = ev.matrix_world;
    const scale = ctx.scale === null ? 1 : ctx.scale;
    const m00 = mw[0][0], m01 = mw[0][1], m02 = mw[0][2], m03 = mw[0][3];
    const m10 = mw[1][0], m11 = mw[1][1], m12 = mw[1][2], m13 = mw[1][3];
    const m20 = mw[2][0], m21 = mw[2][1], m22 = mw[2][2], m23 = mw[2][3];
    const worldPoint = (x, y, z) => [
      scale * (m00 * x + m01 * y + m02 * z + m03),
      scale * (m10 * x + m11 * y + m12 * z + m13),
      scale * (m20 * x + m21 * y + m22 * z + m23)
    ];
    const vertices = new Array(nv);
    for (let i = 0; i < nv; i++) {
      const w = worldPoint(co[3 * i], co[3 * i + 1], co[3 * i + 2]);
      vertices[i] = [bkClean(w[0]), bkClean(w[1]), bkClean(w[2])];
    }
    const triCoords = new Float64Array(nt * 9);
    const cornerVerts = new Int32Array(nt * 3);
    for (let t = 0; t < nt; t++) {
      for (let k = 0; k < 3; k++) {
        const vi = triVerts[t * 3 + k];
        cornerVerts[t * 3 + k] = vi;
        const o = t * 9 + k * 3;
        if (vi >= 0 && vi < nv) {
          const w = vertices[vi];
          triCoords[o] = w[0];
          triCoords[o + 1] = w[1];
          triCoords[o + 2] = w[2];
        } else {
          triCoords[o] = NaN;
          triCoords[o + 1] = NaN;
          triCoords[o + 2] = NaN;
        }
      }
    }
    const triMesh = bkBuildTriMesh(triCoords);
    const topology = bkComputeTopology(triMesh, cornerVerts);
    return {
      evaluated: true,
      object_name: ob.name,
      vertices: vertices,
      vertex_count: nv,
      triangles: nt,
      tri_mesh: triMesh,
      corner_verts: cornerVerts,
      tri_polygon_index: triPoly,
      topology: topology,
      bounds: triMesh.modelBounds,
      scale: scale
    };
  } catch (err) {
    return {
      evaluated: false,
      reason: "evaluation_error: " + String(err && err.message ? err.message : err),
      object_name: ob.name
    };
  } finally {
    if (mesh !== null && ev !== null && typeof ev.to_mesh_clear === "function") {
      try { ev.to_mesh_clear(); } catch (err) { /* already cleared */ }
    }
  }
}

function bkScenePointM(point, scale) {
  const s = scale === null ? 1 : scale;
  return [bkClean(point[0] * s), bkClean(point[1] * s), bkClean(point[2] * s)];
}

function bkScenePointToEvidence(point, scale) {
  if (!Array.isArray(point) || point.length !== 3) return null;
  return bkScenePointM(point, scale);
}

function bkPairKey(a, b) {
  return a < b ? a + "\u0000" + b : b + "\u0000" + a;
}

function bkSelectPairs(params, idx) {
  const target = bkResolveTargetOption(params, true, idx);
  const against = bkResolveAgainstOption(params, true, idx);
  const meshes = bkMeshObjectList();
  const pairs = [];
  if (target !== null) {
    if (against !== null) {
      if (against === target) {
        throw bkFail("INVALID_PART", "against must differ from part",
          "Choose two different MESH part IDs", { part: target["bk_id"], against: against["bk_id"] });
      }
      pairs.push({ a: target, b: against, a_name: target.name, b_name: against.name });
    } else {
      for (let i = 0; i < meshes.length; i++) {
        const ob = meshes[i];
        if (ob === target) continue;
        pairs.push({ a: target, b: ob, a_name: target.name, b_name: ob.name });
      }
    }
  } else {
    for (let i = 0; i < meshes.length; i++) {
      for (let j = i + 1; j < meshes.length; j++) {
        pairs.push({ a: meshes[i], b: meshes[j], a_name: meshes[i].name, b_name: meshes[j].name });
      }
    }
  }
  return { target: target, against: against, pairs: pairs, meshes: meshes };
}

function bkPairRefs(pair, idx) {
  return {
    a: bkObjectIdEvidence(pair.a, idx),
    b: bkObjectIdEvidence(pair.b, idx),
    a_name: pair.a.name,
    b_name: pair.b.name
  };
}

async function bkCallClearancePairs(pairs, ctx, contactMm, nearGapMm) {
  const out = [];
  const chunkSize = 64;
  for (let start = 0; start < pairs.length; start += chunkSize) {
    const chunk = pairs.slice(start, start + chunkSize);
    const payload = { pairs: chunk.map((p) => ({ a: p.a_name, b: p.b_name })) };
    if (contactMm !== undefined && contactMm !== null) payload.contact_mm = contactMm;
    if (nearGapMm !== undefined && nearGapMm !== null) payload.near_gap_mm = nearGapMm;
    const resp = await ba.spatial.clearance(payload);
    let list = [];
    if (resp && Array.isArray(resp.results)) list = resp.results;
    else if (resp && typeof resp.state === "string") list = [resp];
    for (let k = 0; k < list.length; k++) {
      const item = list[k];
      const localIndex = item.pair !== undefined && item.pair !== null ? Number(item.pair) : k;
      const pair = chunk[localIndex];
      if (!pair) continue;
      out.push({
        pair: pair,
        frame: item.frame === undefined ? null : item.frame,
        state: item.state === undefined ? null : String(item.state),
        gap_mm: bkIsFiniteNumber(item.gap_mm) ? item.gap_mm : null,
        signed_distance_mm: bkIsFiniteNumber(item.signed_distance_mm) ? item.signed_distance_mm : null
      });
    }
  }
  return out;
}

async function bkCallClearanceSingle(pair, contactMm, nearGapMm) {
  const payload = { a: pair.a_name, b: pair.b_name };
  if (contactMm !== undefined && contactMm !== null) payload.contact_mm = contactMm;
  if (nearGapMm !== undefined && nearGapMm !== null) payload.near_gap_mm = nearGapMm;
  const resp = await ba.spatial.clearance(payload);
  const item = resp && resp.state ? resp : (resp && resp.result && resp.result.state ? resp.result : resp);
  return {
    state: item && item.state !== undefined ? String(item.state) : null,
    gap_mm: item && bkIsFiniteNumber(item.gap_mm) ? item.gap_mm : null,
    signed_distance_mm: item && bkIsFiniteNumber(item.signed_distance_mm) ? item.signed_distance_mm : null,
    closest_a: item && Array.isArray(item.closest_a) ? item.closest_a : null,
    closest_b: item && Array.isArray(item.closest_b) ? item.closest_b : null
  };
}

async function bkMeasurePairs(params, ctx, options) {
  const idx = bkIdIndex();
  const selection = bkSelectPairs(params, idx);
  const allPairs = selection.pairs;
  const maxPairs = options.max_pairs !== undefined ? options.max_pairs : BK_DEFAULT_MAX_PAIRS;
  const checkedPairs = allPairs.slice(0, maxPairs);
  const skippedPairs = allPairs.length - checkedPairs.length;
  const skipped = [];
  if (skippedPairs > 0) {
    skipped.push({
      reason: "max_pairs_exceeded",
      pairs_total: allPairs.length,
      max_pairs: maxPairs,
      pairs_skipped: skippedPairs
    });
  }
  const rawResults = checkedPairs.length > 0
    ? await bkCallClearancePairs(checkedPairs, ctx, options.contact_mm, options.near_gap_mm)
    : [];
  const resultByKey = new Map();
  for (let i = 0; i < rawResults.length; i++) {
    const item = rawResults[i];
    const pair = item.pair;
    const refs = bkPairRefs(pair, idx);
    const key = bkPairKey(pair.a_name, pair.b_name);
    const gapM = item.gap_mm === null ? null : bkClean(item.gap_mm / 1000);
    const signedM = item.signed_distance_mm === null ? null : bkClean(item.signed_distance_mm / 1000);
    resultByKey.set(key, {
      a: refs.a,
      b: refs.b,
      a_name: pair.a_name,
      b_name: pair.b_name,
      frame: item.frame,
      state: item.state,
      gap_m: gapM,
      gap_mm: item.gap_mm === null ? null : bkClean(item.gap_mm),
      signed_distance_m: signedM,
      signed_distance_mm: item.signed_distance_mm === null ? null : bkClean(item.signed_distance_mm),
      exact_overlap: null,
      location: null
    });
  }
  const results = [];
  for (let i = 0; i < checkedPairs.length; i++) {
    const pair = checkedPairs[i];
    const key = bkPairKey(pair.a_name, pair.b_name);
    if (resultByKey.has(key)) results.push(resultByKey.get(key));
    else {
      skipped.push({ reason: "clearance_result_missing", a_name: pair.a_name, b_name: pair.b_name });
    }
  }

  // Supplement with exact surface/containment overlap evidence when there are pairs.
  if (checkedPairs.length > 0) {
    let names = [];
    let against = null;
    if (selection.target !== null && selection.against !== null) {
      names = [selection.target.name];
      against = [selection.against.name];
    } else if (selection.target !== null) {
      names = [selection.target.name];
      const otherNames = [];
      const seenNames = new Set();
      for (let i = 0; i < checkedPairs.length; i++) {
        const o = checkedPairs[i].b;
        if (!seenNames.has(o.name)) { seenNames.add(o.name); otherNames.push(o.name); }
      }
      against = otherNames;
    } else {
      const seenNames = new Set();
      for (let i = 0; i < checkedPairs.length; i++) {
        if (!seenNames.has(checkedPairs[i].a_name)) { seenNames.add(checkedPairs[i].a_name); names.push(checkedPairs[i].a_name); }
        if (!seenNames.has(checkedPairs[i].b_name)) { seenNames.add(checkedPairs[i].b_name); names.push(checkedPairs[i].b_name); }
      }
    }
    if (names.length > 0 && (against === null || against.length > 0)) {
      const overlapPayload = { exact: true, objects: names };
      if (against !== null) overlapPayload.against = against;
      if (options.ignore_same_hierarchy === true) overlapPayload.ignore_same_hierarchy = true;
      const overlapResp = await ba.scene.overlaps(overlapPayload);
      const overlapPairs = overlapResp && Array.isArray(overlapResp.pairs) ? overlapResp.pairs : [];
      const overlapMap = new Map();
      for (let i = 0; i < overlapPairs.length; i++) {
        const op = overlapPairs[i];
        if (!op || typeof op.a !== "string" || typeof op.b !== "string") continue;
        const bounds = op.intersection && Array.isArray(op.intersection.min) && Array.isArray(op.intersection.max)
          ? {
              min: bkScenePointM(op.intersection.min, ctx.scale === null ? 1 : ctx.scale),
              max: bkScenePointM(op.intersection.max, ctx.scale === null ? 1 : ctx.scale)
            }
          : null;
        overlapMap.set(bkPairKey(op.a, op.b), {
          contained: op.contained === undefined || op.contained === null ? null : String(op.contained),
          intersecting_tris: bkIsFiniteNumber(op.intersecting_tris) ? op.intersecting_tris : 0,
          intersection_bounds_m: bounds,
          aabb_overlap_fraction: bkIsFiniteNumber(op.aabb_overlap_fraction) ? op.aabb_overlap_fraction : null,
          aabb_overlap_volume_scene_units3: bkIsFiniteNumber(op.aabb_overlap_volume) ? op.aabb_overlap_volume : null
        });
      }
      for (let i = 0; i < results.length; i++) {
        const item = results[i];
        const ov = overlapMap.get(bkPairKey(item.a_name, item.b_name));
        item.exact_overlap = ov !== undefined
          ? {
              reported: true,
              contained: ov.contained,
              intersecting_tris: ov.intersecting_tris,
              intersection_bounds_m: ov.intersection_bounds_m,
              aabb_overlap_fraction: ov.aabb_overlap_fraction
            }
          : { reported: false, contained: null, intersecting_tris: 0, intersection_bounds_m: null, aabb_overlap_fraction: null };
      }
    }
  }

  // Attach exact closest points for the most important pairs (up to 8) for locations.
  const attention = results.slice().sort((a, b) => {
    const sa = a.signed_distance_mm === null ? Infinity : a.signed_distance_mm;
    const sb = b.signed_distance_mm === null ? Infinity : b.signed_distance_mm;
    if (sa < sb) return -1;
    if (sa > sb) return 1;
    return 0;
  });
  const locationLimit = Math.min(8, attention.length);
  for (let i = 0; i < locationLimit; i++) {
    const item = attention[i];
    const wasInteresting = item.state === "INTERSECTING" ||
      (item.signed_distance_mm !== null && item.signed_distance_mm < 0) ||
      item.state === "CONTACT" ||
      (options.location_all === true) ||
      (options.min_gap_m !== undefined && item.gap_m !== null && item.gap_m + 1e-9 < options.min_gap_m);
    if (!wasInteresting && i > 0) continue;
    const single = await bkCallClearanceSingle({
      a_name: item.a_name,
      b_name: item.b_name
    }, options.contact_mm, options.near_gap_mm);
    const scale = ctx.scale === null ? 1 : ctx.scale;
    if (single.closest_a && single.closest_b) {
      const ca = bkScenePointM(single.closest_a, scale);
      const cb = bkScenePointM(single.closest_b, scale);
      item.closest_a_m = ca;
      item.closest_b_m = cb;
      item.location = {
        space: "world_m",
        closest_a_m: ca,
        closest_b_m: cb,
        midpoint_m: [
          bkClean((ca[0] + cb[0]) / 2),
          bkClean((ca[1] + cb[1]) / 2),
          bkClean((ca[2] + cb[2]) / 2)
        ]
      };
    }
    if (single.state !== null) item.state = single.state;
    if (single.gap_mm !== null) { item.gap_mm = bkClean(single.gap_mm); item.gap_m = bkClean(single.gap_mm / 1000); }
    if (single.signed_distance_mm !== null) {
      item.signed_distance_mm = bkClean(single.signed_distance_mm);
      item.signed_distance_m = bkClean(single.signed_distance_mm / 1000);
    }
  }

  const pairsChecked = results.length;
  const coverageRatio = allPairs.length > 0 ? pairsChecked / allPairs.length : 0;
  const coverageMet = allPairs.length > 0 && pairsChecked === allPairs.length;
  return {
    target: selection.target,
    against: selection.against,
    pairs_total: allPairs.length,
    pairs_checked: pairsChecked,
    coverage_ratio: coverageRatio,
    coverage_met: coverageMet,
    results: results,
    skipped: skipped
  };
}

// ---------------------------------------------------------------------------
// Check records
// ---------------------------------------------------------------------------

function bkCheckRecord(stage, rule, part, location, measured, unit, threshold, evidence, status, severity, message) {
  return {
    stage: stage,
    rule: rule,
    part: part === undefined ? null : part,
    location: location === undefined ? null : location,
    measured: measured === undefined ? null : measured,
    unit: unit === undefined ? null : unit,
    threshold: threshold === undefined ? null : threshold,
    evidence: evidence,
    status: status,
    severity: severity || "required",
    message: message || ""
  };
}

function bkPartIdForRecord(target, idx) {
  if (!target) return null;
  return bkUniqueObjectId(target, idx);
}

function bkPairTargetLabel(params) {
  return params && typeof params.part === "string" && params.part.length > 0 ? params.part : null;
}

function bkContextScopeEvidence(ctx) {
  return {
    unit_system: ctx.unit_system,
    scale: ctx.scale === null ? null : bkClean(ctx.scale),
    scale_source: ctx.scale_source,
    scale_known: ctx.scale_known
  };
}

// ---------------------------------------------------------------------------
// Rule: intersections
// ---------------------------------------------------------------------------

async function bkRuleIntersections(params, ctx) {
  const idx = bkIdIndex();
  const options = {
    ignore_same_hierarchy: bkOptionalBool(params, "ignore_same_hierarchy", false),
    max_pairs: bkOptionalInt(params, "max_pairs", BK_DEFAULT_MAX_PAIRS, 1, 1000000),
    contact_mm: bkOptionalNumber(params, "contact_mm", BK_DEFAULT_CONTACT_MM, { nonnegative: true }),
    near_gap_mm: bkOptionalNumber(params, "near_gap_mm", BK_DEFAULT_NEAR_GAP_MM, { nonnegative: true }),
    min_gap_m: 0
  };
  const measuredPairs = await bkMeasurePairs(params, ctx, options);
  const target = measuredPairs.target;
  const part = bkPartIdForRecord(target, idx);
  const scale = ctx.scale === null ? 1 : ctx.scale;
  const intersections = [];
  const contacts = [];
  const nearGaps = [];
  const missing = [];
  const skipped = measuredPairs.skipped.slice();
  const warnings = [];

  if (measuredPairs.pairs_total === 0) {
    skipped.push({ reason: "no_part_pairs", meshes: measuredPairs.results.length });
    const evidence = {
      schema: BK_CHECK_SCHEMA,
      rule: BK_RULE_INTERSECTIONS,
      method: "baku_spatial_clearance_and_scene_overlaps_exact",
      scope: bkContextScopeEvidence(ctx),
      pairs_total: 0,
      pairs_checked: 0,
      coverage_ratio: 0,
      coverage_requirement_met: false,
      overlapping_pairs: 0,
      intersections: [],
      contacts: [],
      near_gaps: [],
      missing: [],
      skipped: skipped,
      warnings: []
    };
    return bkCheckRecord(BK_STAGE_SCENE, BK_RULE_INTERSECTIONS, part, null, 0, "pairs", 0,
      evidence, "skipped", "required", "no MESH part pairs available to check intersections");
  }

  const intersectionToleranceMm = 1e-6;
  for (let i = 0; i < measuredPairs.results.length; i++) {
    const item = measuredPairs.results[i];
    const signedMm = item.signed_distance_mm;
    const exactInt = item.exact_overlap && item.exact_overlap.reported === true &&
      ((item.exact_overlap.intersecting_tris || 0) > 0 || item.exact_overlap.contained !== null);
    const stateInt = item.state === "INTERSECTING";
    const isIntersection = stateInt || exactInt || (signedMm !== null && signedMm < -intersectionToleranceMm);
    const summary = {
      a: item.a,
      b: item.b,
      a_name: item.a_name,
      b_name: item.b_name,
      state: item.state,
      gap_m: item.gap_m,
      signed_distance_m: item.signed_distance_m,
      signed_distance_mm: item.signed_distance_mm,
      exact_overlap: item.exact_overlap,
      location: item.location
    };
    if (isIntersection) {
      if (summary.location === null && item.exact_overlap && item.exact_overlap.intersection_bounds_m) {
        const bmin = item.exact_overlap.intersection_bounds_m.min;
        const bmax = item.exact_overlap.intersection_bounds_m.max;
        summary.location = {
          space: "world_m",
          midpoint_m: [
            bkClean((bmin[0] + bmax[0]) / 2),
            bkClean((bmin[1] + bmax[1]) / 2),
            bkClean((bmin[2] + bmax[2]) / 2)
          ],
          intersection_bounds_m: item.exact_overlap.intersection_bounds_m
        };
      }
      intersections.push(summary);
    } else if (item.state === "CONTACT" || (signedMm !== null && Math.abs(signedMm) <= options.contact_mm)) {
      contacts.push(summary);
    } else if (item.state === "NEAR_GAP" || (item.gap_m !== null && item.gap_mm <= options.near_gap_mm)) {
      nearGaps.push(summary);
    }
  }
  const overlapping = intersections.length;
  const coverageMet = measuredPairs.coverage_met;
  if (!coverageMet && skipped.length > 0) {
    for (let i = 0; i < skipped.length; i++) missing.push({ reason: skipped[i].reason });
  }
  let status;
  if (overlapping > 0) status = "fail";
  else if (!coverageMet) status = "skipped";
  else status = "pass";
  let location = null;
  if (intersections.length > 0) location = intersections[0].location || null;
  const evidence = {
    schema: BK_CHECK_SCHEMA,
    rule: BK_RULE_INTERSECTIONS,
    method: "baku_spatial_clearance_and_scene_overlaps_exact",
    scope: bkContextScopeEvidence(ctx),
    ignore_same_hierarchy: options.ignore_same_hierarchy,
    intersection_tolerance_mm: intersectionToleranceMm,
    pairs_total: measuredPairs.pairs_total,
    pairs_checked: measuredPairs.pairs_checked,
    coverage_ratio: measuredPairs.coverage_ratio,
    coverage_requirement_met: coverageMet,
    overlapping_pairs: overlapping,
    contact_pairs: contacts.length,
    near_gap_pairs: nearGaps.length,
    intersections: intersections,
    contacts: contacts.slice(0, 32),
    near_gaps: nearGaps.slice(0, 32),
    missing: missing,
    skipped: skipped,
    warnings: warnings,
    interpretation: "touching or coplanar contact is reported separately from intersecting solids"
  };
  return bkCheckRecord(BK_STAGE_SCENE, BK_RULE_INTERSECTIONS, part, location,
    overlapping, "pairs", 0, evidence, status, "required",
    overlapping > 0
      ? overlapping + " intersecting part pair(s) found"
      : (status === "skipped" ? "intersection coverage incomplete" : "no intersecting part pairs found"));
}

// ---------------------------------------------------------------------------
// Rule: clearance
// ---------------------------------------------------------------------------

async function bkRuleClearance(params, ctx) {
  const idx = bkIdIndex();
  const options = {
    ignore_same_hierarchy: bkOptionalBool(params, "ignore_same_hierarchy", false),
    max_pairs: bkOptionalInt(params, "max_pairs", BK_DEFAULT_MAX_PAIRS, 1, 1000000),
    contact_mm: bkOptionalNumber(params, "contact_mm", BK_DEFAULT_CONTACT_MM, { nonnegative: true }),
    near_gap_mm: bkOptionalNumber(params, "near_gap_mm", BK_DEFAULT_NEAR_GAP_MM, { nonnegative: true }),
    min_gap_m: bkOptionalNumber(params, "min_gap_m", 0, { nonnegative: true })
  };
  options.tolerance_m = bkOptionalNumber(params, "tolerance_m", 1e-7, { nonnegative: true });
  if (options.near_gap_mm < options.contact_mm) {
    throw bkFail("INVALID_OPTION", "near_gap_mm must be at least contact_mm",
      "Pass near_gap_mm >= contact_mm", { contact_mm: options.contact_mm, near_gap_mm: options.near_gap_mm });
  }
  const measuredPairs = await bkMeasurePairs(params, ctx, options);
  const target = measuredPairs.target;
  const part = bkPartIdForRecord(target, idx);
  const violations = [];
  const contacts = [];
  const nearGaps = [];
  const missing = [];
  const skipped = measuredPairs.skipped.slice();
  const warnings = [];
  const scale = ctx.scale === null ? 1 : ctx.scale;
  const minRequired = options.min_gap_m;
  const tolerance = options.tolerance_m;
  let minSignedM = null;
  let minGapM = null;
  let worstItem = null;

  if (measuredPairs.pairs_total === 0) {
    skipped.push({ reason: "no_part_pairs" });
    const evidence = {
      schema: BK_CHECK_SCHEMA,
      rule: BK_RULE_CLEARANCE,
      method: "baku_spatial_clearance",
      scope: bkContextScopeEvidence(ctx),
      pairs_total: 0,
      pairs_checked: 0,
      coverage_ratio: 0,
      coverage_requirement_met: false,
      min_signed_distance_m: null,
      min_gap_m: null,
      min_required_gap_m: minRequired,
      tolerance_m: tolerance,
      contact_mm: options.contact_mm,
      near_gap_mm: options.near_gap_mm,
      intersections: [],
      contacts: [],
      near_gaps: [],
      violations: [],
      pairs: [],
      missing: [],
      skipped: skipped,
      warnings: []
    };
    return bkCheckRecord(BK_STAGE_SCENE, BK_RULE_CLEARANCE, part, null, null, "m", minRequired,
      evidence, "skipped", "required", "no MESH part pairs available to check clearance");
  }

  for (let i = 0; i < measuredPairs.results.length; i++) {
    const item = measuredPairs.results[i];
    const signedM = item.signed_distance_m;
    if (signedM !== null) {
      if (minSignedM === null || signedM < minSignedM) { minSignedM = signedM; worstItem = item; }
    }
    if (item.gap_m !== null) {
      if (minGapM === null || item.gap_m < minGapM) minGapM = item.gap_m;
    }
    if (signedM === null) {
      missing.push({ reason: "missing_clearance_measurement", a_name: item.a_name, b_name: item.b_name });
      continue;
    }
    const isIntersection = item.state === "INTERSECTING" || signedM < -tolerance;
    const isContact = item.state === "CONTACT" || Math.abs(signedM) <= options.contact_mm / 1000;
    const belowRequired = minRequired > 0 && signedM + tolerance < minRequired;
    const summary = {
      a: item.a,
      b: item.b,
      a_name: item.a_name,
      b_name: item.b_name,
      state: item.state,
      gap_m: item.gap_m,
      signed_distance_m: item.signed_distance_m,
      signed_distance_mm: item.signed_distance_mm,
      exact_overlap: item.exact_overlap,
      location: item.location
    };
    if (isIntersection || belowRequired) {
      summary.violation = isIntersection ? "intersection" : "below_minimum_gap";
      violations.push(summary);
    } else if (isContact) {
      contacts.push(summary);
      if (minRequired === 0) {
        warnings.push({
          kind: "contact",
          a: item.a,
          b: item.b,
          a_name: item.a_name,
          b_name: item.b_name,
          gap_m: item.gap_m,
          location: item.location,
          message: "parts touch within contact tolerance"
        });
      }
    } else if (item.state === "NEAR_GAP" || (item.gap_m !== null && item.gap_mm <= options.near_gap_mm)) {
      nearGaps.push(summary);
    }
  }
  const coverageMet = measuredPairs.coverage_met;
  let status;
  if (violations.length > 0) status = "fail";
  else if (!coverageMet || missing.length > 0) status = "skipped";
  else status = "pass";
  const location = violations.length > 0
    ? (violations[0].location || null)
    : (worstItem !== null && worstItem.location ? worstItem.location : null);
  const pairsForEvidence = [];
  const pairList = measuredPairs.results.slice(0, 32);
  for (let i = 0; i < pairList.length; i++) {
    const item = pairList[i];
    pairsForEvidence.push({
      a: item.a,
      b: item.b,
      a_name: item.a_name,
      b_name: item.b_name,
      state: item.state,
      gap_m: item.gap_m,
      gap_mm: item.gap_mm,
      signed_distance_m: item.signed_distance_m,
      signed_distance_mm: item.signed_distance_mm,
      exact_overlap: item.exact_overlap,
      location: item.location
    });
  }
  const evidence = {
    schema: BK_CHECK_SCHEMA,
    rule: BK_RULE_CLEARANCE,
    method: "baku_spatial_clearance_with_exact_overlap_supplement",
    scope: bkContextScopeEvidence(ctx),
    ignore_same_hierarchy: options.ignore_same_hierarchy,
    min_required_gap_m: minRequired,
    tolerance_m: tolerance,
    contact_mm: options.contact_mm,
    near_gap_mm: options.near_gap_mm,
    pairs_total: measuredPairs.pairs_total,
    pairs_checked: measuredPairs.pairs_checked,
    coverage_ratio: measuredPairs.coverage_ratio,
    coverage_requirement_met: coverageMet,
    min_signed_distance_m: minSignedM,
    min_gap_m: minGapM,
    violations: violations,
    violation_count: violations.length,
    contacts: contacts.slice(0, 32),
    contact_count: contacts.length,
    near_gaps: nearGaps.slice(0, 32),
    near_gap_count: nearGaps.length,
    pairs: pairsForEvidence,
    pairs_truncated: measuredPairs.results.length > pairsForEvidence.length,
    missing: missing,
    skipped: skipped,
    warnings: warnings,
    interpretation: "gap_mm is already physical millimetres; coordinates are converted once by METRIC scale_length"
  };
  return bkCheckRecord(BK_STAGE_SCENE, BK_RULE_CLEARANCE, part, location,
    minSignedM, "m", minRequired, evidence, status, "required",
    violations.length > 0
      ? violations.length + " clearance violation(s)"
      : (status === "skipped" ? "clearance coverage incomplete" : (contacts.length > 0 ? "clearance met; contact reported" : "clearance met")));
}

// ---------------------------------------------------------------------------
// Rule: scene wall thickness
// ---------------------------------------------------------------------------

function bkRuleWallThickness(params, ctx) {
  const idx = bkIdIndex();
  const thresholdM = bkOptionalNumber(params, "threshold_m", BK_DEFAULT_THRESHOLD_M,
    { positive: true, hint: "Pass threshold_m in world metres (for example 0.001 for 1 mm)" });
  const coverageRequired = bkOptionalNumber(params, "coverage_required", BK_DEFAULT_COVERAGE_REQUIRED,
    { unitRange: true, hint: "Pass a coverage ratio in (0, 1]; 1.0 requires every triangle" });
  const toleranceM = bkOptionalNumber(params, "tolerance_m", BK_DEFAULT_TOLERANCE_M,
    { positive: true, hint: "Pass a positive ray/threshold tolerance in world metres" });
  bkRequireSceneScale(ctx);
  const target = bkResolveTargetOption(params, true, idx);
  const meshes = target !== null ? [target] : bkMeshObjectList();
  const part = bkPartIdForRecord(target, idx);
  if (meshes.length === 0) {
    const evidence = {
      schema: BK_CHECK_SCHEMA,
      rule: BK_RULE_WALL_THICKNESS,
      method: BK_WALL_METHOD,
      scope: bkContextScopeEvidence(ctx),
      units: "meters",
      threshold_m: thresholdM,
      coverage_required: coverageRequired,
      tolerance_m: toleranceM,
      tolerance: toleranceM,
      min_sampled_wall_m: null,
      coverage_ratio: 0,
      sampled_triangles: 0,
      total_triangles: 0,
      parts_total: 0,
      missing: [],
      skipped: [{ reason: "no_mesh_parts" }],
      warnings: [],
      global_lower_bound: false
    };
    return bkCheckRecord(BK_STAGE_SCENE, BK_RULE_WALL_THICKNESS, part, null, null, "m", thresholdM,
      evidence, "skipped", "required", "no MESH parts available for wall thickness screening");
  }

  const perPart = [];
  const missing = [];
  const skipped = [];
  const warnings = [];
  let totalTriangles = 0;
  let sampledTriangles = 0;
  let degenerateTriangles = 0;
  let noHitTriangles = 0;
  let unresolvedTriangles = 0;
  let belowThresholdTriangles = 0;
  let raysCast = 0;
  let validRays = 0;
  let unresolvedRays = 0;
  let missedRays = 0;
  let oppositeRejectedRays = 0;
  let ambiguousRays = 0;
  let selfHitRays = 0;
  let grazingEdgeRays = 0;
  let grazingEdgeEpsilonMax = 0;
  let adaptiveRefinements = 0;
  let boundaryEdges = 0;
  let nonManifoldEdges = 0;
  let inconsistentEdges = 0;
  let selfIntersections = 0;
  let selfIntersectionComplete = true;
  let allTopologyClosed = true;
  let allOutward = true;
  let partsEvaluated = 0;
  let partsSkipped = 0;
  let thinnest = null;
  let missingCount = 0;
  let samplesPerTriangleMin = null;
  let samplesPerTriangleMax = null;

  for (let pi = 0; pi < meshes.length; pi++) {
    const ob = meshes[pi];
    const geom = bkExtractPartGeometry(ob, ctx);
    const objectId = bkUniqueObjectId(ob, idx);
    if (!geom.evaluated) {
      partsSkipped++;
      const reason = geom.reason || "part_not_evaluated";
      skipped.push({ part: objectId, object_name: ob.name, reason: reason });
      perPart.push({ part: objectId, object_name: ob.name, evaluated: false, reason: reason });
      continue;
    }
    if (geom.triangles === 0) {
      partsSkipped++;
      skipped.push({ part: objectId, object_name: ob.name, reason: "empty_mesh" });
      perPart.push({ part: objectId, object_name: ob.name, evaluated: true, total_triangles: 0, reason: "empty_mesh" });
      continue;
    }
    partsEvaluated++;
    const analysis = bkAnalyzeWall(geom.tri_mesh, geom.topology, {
      threshold: thresholdM,
      tolerance: toleranceM,
      coverageRequired: coverageRequired,
      cornerVerts: geom.corner_verts,
      gridInitialMax: BK_DEFAULT_GRID_INITIAL_DIV,
      gridMaxDiv: BK_DEFAULT_GRID_MAX_DIV
    });
    const topo = geom.topology;
    const orientation = topo.signed_volume > 0 ? "outward" : (topo.signed_volume < 0 ? "inward" : "zero");
    const closedManifold = topo.boundary_edges === 0 && topo.non_manifold_edges === 0 &&
      topo.inconsistent_edges === 0 && topo.signed_volume > 0;
    if (!closedManifold) allTopologyClosed = false;
    if (!(topo.signed_volume > 0)) allOutward = false;
    totalTriangles += analysis.total_triangles;
    sampledTriangles += analysis.sampled_triangles;
    degenerateTriangles += analysis.degenerate_triangles;
    noHitTriangles += analysis.no_hit_triangles;
    unresolvedTriangles += analysis.unresolved_triangles;
    belowThresholdTriangles += analysis.below_threshold_triangles;
    raysCast += analysis.rays_cast;
    validRays += analysis.valid_rays;
    unresolvedRays += analysis.unresolved_rays;
    missedRays += analysis.missed_rays;
    oppositeRejectedRays += analysis.opposite_face_rejected_rays;
    ambiguousRays += analysis.ambiguous_direction_rays;
    selfHitRays += analysis.self_hit_rays;
    grazingEdgeRays += analysis.grazing_edge_rays;
    if (analysis.grazing_edge_epsilon > grazingEdgeEpsilonMax) grazingEdgeEpsilonMax = analysis.grazing_edge_epsilon;
    adaptiveRefinements += analysis.adaptive_refinements;
    boundaryEdges += topo.boundary_edges;
    nonManifoldEdges += topo.non_manifold_edges;
    inconsistentEdges += topo.inconsistent_edges;
    selfIntersections += analysis.self_intersections.count;
    if (!analysis.self_intersections.complete) selfIntersectionComplete = false;
    missingCount += analysis.missing_count;
    if (samplesPerTriangleMin === null || analysis.samples_per_triangle_min < samplesPerTriangleMin) {
      samplesPerTriangleMin = analysis.samples_per_triangle_min;
    }
    if (samplesPerTriangleMax === null || analysis.samples_per_triangle_max > samplesPerTriangleMax) {
      samplesPerTriangleMax = analysis.samples_per_triangle_max;
    }
    if (analysis.missing_triangles.length > 0 && missing.length < 16) {
      for (let mi = 0; mi < analysis.missing_triangles.length && missing.length < 16; mi++) {
        const m = analysis.missing_triangles[mi];
        missing.push({
          part: objectId,
          object_name: ob.name,
          triangle_index: m.triangle_index,
          reason: m.reason,
          point_m: [bkClean(m.point[0]), bkClean(m.point[1]), bkClean(m.point[2])],
          normal: m.normal
        });
      }
    }
    let partThinnest = null;
    if (analysis.thinnest !== null) {
      const t = analysis.thinnest;
      partThinnest = {
        triangle_index: t.triangle_index,
        sample_index: t.sample_index,
        point_m: [bkClean(t.point[0]), bkClean(t.point[1]), bkClean(t.point[2])],
        normal: [bkClean(t.normal[0]), bkClean(t.normal[1]), bkClean(t.normal[2])],
        thickness_m: bkClean(t.thickness),
        hit_triangle_index: t.hit_triangle_index,
        hit_point_m: [bkClean(t.hit_point[0]), bkClean(t.hit_point[1]), bkClean(t.hit_point[2])],
        barycentric: t.barycentric,
        sample_kind: t.sample_kind
      };
      if (thinnest === null || t.thickness < thinnest.thickness_m - 1e-12) {
        thinnest = {
          part: objectId,
          object_name: ob.name,
          thickness_m: bkClean(t.thickness),
          triangle_index: t.triangle_index,
          sample_index: t.sample_index,
          point_m: [bkClean(t.point[0]), bkClean(t.point[1]), bkClean(t.point[2])],
          normal: [bkClean(t.normal[0]), bkClean(t.normal[1]), bkClean(t.normal[2])],
          hit_triangle_index: t.hit_triangle_index,
          hit_point_m: [bkClean(t.hit_point[0]), bkClean(t.hit_point[1]), bkClean(t.hit_point[2])],
          barycentric: t.barycentric,
          sample_kind: t.sample_kind
        };
      }
    }
    perPart.push({
      part: objectId,
      object_name: ob.name,
      evaluated: true,
      total_triangles: analysis.total_triangles,
      sampled_triangles: analysis.sampled_triangles,
      unresolved_triangles: analysis.unresolved_triangles,
      degenerate_triangles: analysis.degenerate_triangles,
      no_hit_triangles: analysis.no_hit_triangles,
      below_threshold_triangles: analysis.below_threshold_triangles,
      coverage_ratio: analysis.coverage_ratio,
      coverage_requirement_met: analysis.coverage_requirement_met,
      min_sampled_wall_m: analysis.min_sampled,
      valid_ray_ratio: analysis.valid_ray_ratio,
      rays_cast: analysis.rays_cast,
      valid_rays: analysis.valid_rays,
      unresolved_rays: analysis.unresolved_rays,
      adaptive_refinements: analysis.adaptive_refinements,
      boundary_edges: topo.boundary_edges,
      non_manifold_edges: topo.non_manifold_edges,
      inconsistent_edges: topo.inconsistent_edges,
      signed_volume_m3: bkClean(topo.signed_volume),
      orientation: orientation,
      closed_manifold: closedManifold,
      self_intersections: analysis.self_intersections.count,
      self_intersection_check_complete: analysis.self_intersections.complete,
      self_intersection_samples: analysis.self_intersections.samples,
      thinnest: partThinnest
    });
  }

  if (!ctx.scale_known || ctx.unit_system !== "METRIC") {
    warnings.push({
      kind: "unit_scale_unverified",
      message: "scene unit_system/scale_length is not an explicit positive METRIC scale; measurements use declared world scale " + String(ctx.scale),
      unit_system: ctx.unit_system,
      scale_source: ctx.scale_source
    });
  }
  const coverageRatio = totalTriangles > 0 ? sampledTriangles / totalTriangles : 0;
  let allPartsCoverageMet = partsEvaluated > 0;
  for (let i = 0; i < perPart.length; i++) {
    if (perPart[i].evaluated && perPart[i].total_triangles > 0 && !perPart[i].coverage_requirement_met) {
      allPartsCoverageMet = false;
    }
  }
  const coverageMet = totalTriangles > 0 && (coverageRequired === 1
    ? sampledTriangles === totalTriangles && allPartsCoverageMet
    : coverageRatio >= coverageRequired && allPartsCoverageMet);
  const minSampled = thinnest === null ? null : bkClean(thinnest.thickness_m);
  const thresholdMet = minSampled !== null && minSampled + toleranceM >= thresholdM;
  const validRayRatio = raysCast > 0 ? validRays / raysCast : 0;
  const topologyOk = boundaryEdges === 0 && nonManifoldEdges === 0 && inconsistentEdges === 0 &&
    allTopologyClosed && allOutward;
  const selfOk = selfIntersections === 0 && selfIntersectionComplete;
  const violating = !thresholdMet || !coverageMet || degenerateTriangles > 0 || noHitTriangles > 0 ||
    !topologyOk || !selfOk;
  let status;
  if (totalTriangles === 0) status = "skipped";
  else if (violating) status = "fail";
  else if (partsSkipped > 0) status = "skipped";
  else status = "pass";
  const location = thinnest === null ? null : {
    space: "world_m",
    point_m: thinnest.point_m,
    normal: thinnest.normal,
    face_index: thinnest.triangle_index,
    triangle_index: thinnest.triangle_index,
    part: thinnest.part,
    object_name: thinnest.object_name
  };
  const evidence = {
    schema: BK_CHECK_SCHEMA,
    rule: BK_RULE_WALL_THICKNESS,
    method: BK_WALL_METHOD,
    deterministic: true,
    seed: BK_WALL_SEED,
    units: "meters",
    scope: bkContextScopeEvidence(ctx),
    threshold_m: thresholdM,
    threshold: thresholdM,
    tolerance_m: toleranceM,
    tolerance: toleranceM,
    coverage_required: coverageRequired,
    min_sampled_wall_m: minSampled,
    threshold_met: thresholdMet,
    coverage_ratio: coverageRatio,
    coverage_requirement_met: coverageMet,
    sampled_triangles: sampledTriangles,
    total_triangles: totalTriangles,
    unresolved_triangles: unresolvedTriangles,
    degenerate_triangles: degenerateTriangles,
    no_hit_triangles: noHitTriangles,
    below_threshold_triangles: belowThresholdTriangles,
    missing_count: missingCount,
    valid_ray_ratio: validRayRatio,
    valid_rays: validRays,
    rays_cast: raysCast,
    unresolved_rays: unresolvedRays,
    missed_rays: missedRays,
    opposite_face_rejected_rays: oppositeRejectedRays,
    ambiguous_direction_rays: ambiguousRays,
    self_hit_rays: selfHitRays,
    grazing_edge_rays: grazingEdgeRays,
    grazing_edge_epsilon_m: grazingEdgeEpsilonMax,
    adaptive_refinements: adaptiveRefinements,
    samples_per_triangle_min: samplesPerTriangleMin === null ? 0 : samplesPerTriangleMin,
    samples_per_triangle_max: samplesPerTriangleMax === null ? 0 : samplesPerTriangleMax,
    self_intersections: selfIntersections,
    self_intersection_check_complete: selfIntersectionComplete,
    boundary_edges: boundaryEdges,
    non_manifold_edges: nonManifoldEdges,
    inconsistent_edges: inconsistentEdges,
    topology_ok: topologyOk,
    orientation_outward: allOutward,
    topology: {
      boundary_edges: boundaryEdges,
      non_manifold_edges: nonManifoldEdges,
      inconsistent_edges: inconsistentEdges,
      closed_outward: topologyOk
    },
    thinnest: thinnest,
    thinnest_point_m: thinnest === null ? null : thinnest.point_m,
    thinnest_normal: thinnest === null ? null : thinnest.normal,
    thinnest_face_index: thinnest === null ? null : thinnest.triangle_index,
    parts_total: meshes.length,
    parts_evaluated: partsEvaluated,
    parts_skipped: partsSkipped,
    parts: perPart,
    missing: missing,
    skipped: skipped,
    warnings: warnings,
    global_lower_bound: false,
    interpretation: "deterministic near-edge and adaptive-grid inward-ray screening; sampled minimum is not a global lower bound"
  };
  let message;
  if (status === "pass") message = "sampled wall thickness met threshold with full triangle coverage";
  else if (minSampled !== null && minSampled + toleranceM < thresholdM) {
    message = "sampled wall thickness " + minSampled + " m is below threshold " + thresholdM + " m";
  } else if (!coverageMet || degenerateTriangles > 0 || noHitTriangles > 0) {
    message = "wall thickness coverage is incomplete (" + sampledTriangles + "/" + totalTriangles + " triangles)";
  } else if (!topologyOk) message = "wall thickness requires closed outward manifold geometry";
  else if (!selfOk) message = "wall thickness screening found self-intersection or an incomplete self-intersection check";
  else if (status === "skipped") message = "wall thickness screening skipped for empty or unavailable parts";
  else message = "wall thickness screening did not meet all requirements";
  return bkCheckRecord(BK_STAGE_SCENE, BK_RULE_WALL_THICKNESS, part, location,
    minSampled, "m", thresholdM, evidence, status, "required", message);
}

// ---------------------------------------------------------------------------
// Rule: symmetry
// ---------------------------------------------------------------------------

function bkRuleSymmetry(params, ctx) {
  const idx = bkIdIndex();
  const axisRaw = bkOptionalString(params, "axis", "x").toLowerCase();
  if (axisRaw !== "x" && axisRaw !== "y" && axisRaw !== "z") {
    throw bkFail("INVALID_OPTION", "axis must be x, y or z (got " + bkFormatValue(params.axis) + ")",
      "Pass axis as \"x\", \"y\" or \"z\"", { option: "axis" });
  }
  const axis = axisRaw === "x" ? 0 : (axisRaw === "y" ? 1 : 2);
  const offsetM = bkOptionalNumber(params, "offset_m", 0, {});
  const toleranceM = bkOptionalNumber(params, "tolerance_m", BK_DEFAULT_SYMMETRY_TOLERANCE_M,
    { positive: true, hint: "Pass a positive symmetry tolerance in world metres" });
  bkRequireSceneScale(ctx);
  const target = bkResolveTargetOption(params, true, idx);
  const meshes = target !== null ? [target] : bkMeshObjectList();
  const part = bkPartIdForRecord(target, idx);
  if (meshes.length === 0) {
    const evidence = {
      schema: BK_CHECK_SCHEMA,
      rule: BK_RULE_SYMMETRY,
      method: "mirrored_vertex_nearest_grid",
      scope: bkContextScopeEvidence(ctx),
      axis: axisRaw,
      plane_offset_m: offsetM,
      tolerance_m: toleranceM,
      tolerance: toleranceM,
      vertices_checked: 0,
      asymmetric_vertices: 0,
      coverage_ratio: 0,
      coverage_requirement_met: false,
      parts: [],
      missing: [],
      skipped: [{ reason: "no_mesh_parts" }],
      warnings: []
    };
    return bkCheckRecord(BK_STAGE_SCENE, BK_RULE_SYMMETRY, part, null, 0, "vertices", 0,
      evidence, "skipped", "required", "no MESH parts available for symmetry check");
  }

  const perPart = [];
  const asymmetricSamples = [];
  const missing = [];
  const skipped = [];
  let verticesChecked = 0;
  let verticesTotal = 0;
  let asymmetricVertices = 0;
  let maxMatchedMismatchM = 0;
  let partsEvaluated = 0;
  let partsSkipped = 0;

  for (let pi = 0; pi < meshes.length; pi++) {
    const ob = meshes[pi];
    const geom = bkExtractPartGeometry(ob, ctx);
    const objectId = bkUniqueObjectId(ob, idx);
    if (!geom.evaluated) {
      partsSkipped++;
      const reason = geom.reason || "part_not_evaluated";
      skipped.push({ part: objectId, object_name: ob.name, reason: reason });
      perPart.push({ part: objectId, object_name: ob.name, evaluated: false, reason: reason });
      continue;
    }
    partsEvaluated++;
    const verts = geom.vertices;
    const n = verts.length;
    verticesTotal += n;
    if (n === 0) {
      perPart.push({ part: objectId, object_name: ob.name, evaluated: true, vertices_total: 0, asymmetric_vertices: 0 });
      continue;
    }
    const cell = toleranceM;
    const grid = new Map();
    const gridKey = (x, y, z) => Math.floor(x / cell) + "," + Math.floor(y / cell) + "," + Math.floor(z / cell);
    for (let i = 0; i < n; i++) {
      const p = verts[i];
      if (!bkIsFiniteNumber(p[0]) || !bkIsFiniteNumber(p[1]) || !bkIsFiniteNumber(p[2])) continue;
      const key = gridKey(p[0], p[1], p[2]);
      let list = grid.get(key);
      if (list === undefined) { list = []; grid.set(key, list); }
      list.push(p);
    }
    let partAsym = 0;
    let partMaxMatched = 0;
    let partChecked = 0;
    for (let i = 0; i < n; i++) {
      const p = verts[i];
      if (!bkIsFiniteNumber(p[0]) || !bkIsFiniteNumber(p[1]) || !bkIsFiniteNumber(p[2])) {
        partAsym++;
        if (asymmetricSamples.length < 12) {
          asymmetricSamples.push({ part: objectId, object_name: ob.name, vertex: i, point_m: null, reason: "non_finite_vertex" });
        }
        continue;
      }
      partChecked++;
      const q = [p[0], p[1], p[2]];
      q[axis] = 2 * offsetM - q[axis];
      const baseX = Math.floor(q[0] / cell), baseY = Math.floor(q[1] / cell), baseZ = Math.floor(q[2] / cell);
      let best = Infinity;
      for (let dx = -1; dx <= 1; dx++) {
        for (let dy = -1; dy <= 1; dy++) {
          for (let dz = -1; dz <= 1; dz++) {
            const list = grid.get((baseX + dx) + "," + (baseY + dy) + "," + (baseZ + dz));
            if (list === undefined) continue;
            for (let k = 0; k < list.length; k++) {
              const r = list[k];
              const ddx = q[0] - r[0], ddy = q[1] - r[1], ddz = q[2] - r[2];
              const d = Math.sqrt(ddx * ddx + ddy * ddy + ddz * ddz);
              if (d < best) best = d;
            }
          }
        }
      }
      if (best <= toleranceM + 1e-12) {
        if (best > partMaxMatched) partMaxMatched = best;
      } else {
        partAsym++;
        if (asymmetricSamples.length < 12) {
          asymmetricSamples.push({
            part: objectId,
            object_name: ob.name,
            vertex: i,
            point_m: [bkClean(p[0]), bkClean(p[1]), bkClean(p[2])],
            mirrored_point_m: [bkClean(q[0]), bkClean(q[1]), bkClean(q[2])],
            nearest_mismatch_m: Number.isFinite(best) ? bkClean(best) : null,
            reason: "no_mirrored_vertex_within_tolerance"
          });
        }
      }
    }
    verticesChecked += partChecked;
    asymmetricVertices += partAsym;
    if (partMaxMatched > maxMatchedMismatchM) maxMatchedMismatchM = partMaxMatched;
    perPart.push({
      part: objectId,
      object_name: ob.name,
      evaluated: true,
      vertices_total: n,
      vertices_checked: partChecked,
      asymmetric_vertices: partAsym,
      max_matched_mismatch_m: partMaxMatched
    });
  }

  const coverageRatio = verticesTotal > 0 ? verticesChecked / verticesTotal : 0;
  const coverageMet = verticesTotal > 0 && verticesChecked === verticesTotal && partsSkipped === 0;
  let status;
  if (asymmetricVertices > 0) status = "fail";
  else if (!coverageMet) status = "skipped";
  else status = "pass";
  const location = asymmetricSamples.length > 0 && asymmetricSamples[0].point_m !== null
    ? {
        space: "world_m",
        point_m: asymmetricSamples[0].point_m,
        mirrored_point_m: asymmetricSamples[0].mirrored_point_m,
        part: asymmetricSamples[0].part,
        object_name: asymmetricSamples[0].object_name,
        vertex: asymmetricSamples[0].vertex
      }
    : null;
  const evidence = {
    schema: BK_CHECK_SCHEMA,
    rule: BK_RULE_SYMMETRY,
    method: "mirrored_vertex_nearest_grid",
    scope: bkContextScopeEvidence(ctx),
    axis: axisRaw,
    plane_offset_m: offsetM,
    tolerance_m: toleranceM,
    tolerance: toleranceM,
    vertices_total: verticesTotal,
    vertices_checked: verticesChecked,
    asymmetric_vertices: asymmetricVertices,
    max_matched_mismatch_m: maxMatchedMismatchM,
    coverage_ratio: coverageRatio,
    coverage_requirement_met: coverageMet,
    asymmetric_samples: asymmetricSamples,
    parts_total: meshes.length,
    parts_evaluated: partsEvaluated,
    parts_skipped: partsSkipped,
    parts: perPart,
    missing: missing,
    skipped: skipped,
    warnings: []
  };
  return bkCheckRecord(BK_STAGE_SCENE, BK_RULE_SYMMETRY, part, location,
    asymmetricVertices, "vertices", 0, evidence, status, "required",
    asymmetricVertices > 0
      ? asymmetricVertices + " vertices lack a mirrored counterpart within tolerance"
      : (status === "skipped" ? "symmetry coverage incomplete" : "all checked vertices have a mirrored counterpart within tolerance"));
}

// ---------------------------------------------------------------------------
// Texture inventory (shared by missing textures and budgets)
// ---------------------------------------------------------------------------

function bkImageInfo(image) {
  let width = 0, height = 0;
  try {
    if (image.size) {
      width = Number(image.size[0]) || 0;
      height = Number(image.size[1]) || 0;
    }
  } catch (err) { width = 0; height = 0; }
  let source = "";
  try { if (image.source !== undefined && image.source !== null) source = String(image.source); } catch (err) { source = ""; }
  let filepath = "";
  try { filepath = String(image.filepath || image.filepath_raw || ""); } catch (err) { filepath = ""; }
  let isMissing = false;
  try { isMissing = !!image.is_missing; } catch (err) { isMissing = false; }
  let hasData = false;
  try { hasData = !!image.has_data; } catch (err) { hasData = false; }
  let dirty = false;
  try { dirty = !!image.is_dirty; } catch (err) { dirty = false; }
  let packed = false;
  let packedBytes = 0;
  try {
    packed = !!image.packed_file;
    if (packed) packedBytes = Number(image.packed_file.size) || 0;
  } catch (err) { packed = false; packedBytes = 0; }
  let colorspace = null;
  try {
    if (image.colorspace_settings && image.colorspace_settings.name) colorspace = String(image.colorspace_settings.name);
  } catch (err) { colorspace = null; }
  if (packed && hasData && width > 0 && height > 0) isMissing = false;
  const missing = isMissing || !hasData || width <= 0 || height <= 0;
  let reason = null;
  if (isMissing) reason = "image_missing";
  else if (!hasData) reason = "image_no_data";
  else if (width <= 0 || height <= 0) reason = "image_zero_dimensions";
  return {
    name: typeof image.name === "string" ? image.name : null,
    filepath: filepath,
    source: source,
    packed: packed,
    packed_bytes: bkClean(packedBytes),
    dirty: dirty,
    is_missing: isMissing,
    has_data: hasData,
    width: width,
    height: height,
    colorspace: colorspace,
    missing: missing,
    reason: reason
  };
}

function bkTextureChannels(links, nodeName) {
  const channels = [];
  const seen = new Set([nodeName]);
  const queue = [nodeName];
  while (queue.length > 0) {
    const current = queue.shift();
    for (let i = 0; i < links.length; i++) {
      const link = links[i];
      const from = link.from_node;
      if (!from || from.name !== current) continue;
      const to = link.to_node;
      if (!to) continue;
      const toType = to.type === undefined || to.type === null ? "" : String(to.type);
      const socket = link.to_socket && link.to_socket.name ? String(link.to_socket.name) : null;
      if (toType === "BSDF_PRINCIPLED") {
        if (socket && channels.indexOf(socket) < 0) channels.push(socket);
        continue;
      }
      if (!seen.has(to.name)) {
        seen.add(to.name);
        queue.push(to.name);
      }
    }
  }
  if (channels.length === 0) channels.push("unlinked");
  return channels;
}

function bkPartsByMaterial(partObjects, idx) {
  const map = new Map();
  for (let i = 0; i < partObjects.length; i++) {
    const ob = partObjects[i];
    const names = new Set();
    try {
      if (ob.material_slots) {
        for (const slot of ob.material_slots) {
          if (slot && slot.material && typeof slot.material.name === "string") names.add(slot.material.name);
        }
      }
    } catch (err) { /* no slots */ }
    try {
      if (ob.data && ob.data.materials) {
        for (const mat of ob.data.materials) {
          if (mat && typeof mat.name === "string") names.add(mat.name);
        }
      }
    } catch (err) { /* no data materials */ }
    names.forEach((name) => {
      let list = map.get(name);
      if (list === undefined) { list = []; map.set(name, list); }
      list.push({ part: bkUniqueObjectId(ob, idx), object_name: ob.name });
    });
  }
  return map;
}

function bkGatherTextureInventory(target, ctx) {
  const idx = bkIdIndex();
  const partObjects = target !== null ? [target] : bkMeshObjectList();
  const materialParts = bkPartsByMaterial(partObjects, idx);
  const allowedMaterials = new Set();
  if (target !== null) {
    for (const name of materialParts.keys()) allowedMaterials.add(name);
  }
  const nodes = [];
  const missingNodes = [];
  const referenced = new Map();
  let materialsChecked = 0;
  let worldsChecked = 0;

  function scanTree(scope, matName, worldName, tree, parts) {
    if (!tree) return;
    const links = Array.from(tree.links || []);
    const treeNodes = Array.from(tree.nodes || []);
    for (let ni = 0; ni < treeNodes.length; ni++) {
      const node = treeNodes[ni];
      if (!node || String(node.type) !== "TEX_IMAGE") continue;
      const channels = bkTextureChannels(links, node.name);
      let image = null;
      try { image = node.image || null; } catch (err) { image = null; }
      const info = image !== null ? bkImageInfo(image) : null;
      const entry = {
        scope: scope,
        material: matName,
        world: worldName,
        node: node.name,
        channels: channels,
        part_ids: [],
        part_names: [],
        image: info === null ? null : info.name,
        filepath: info === null ? null : info.filepath,
        source: info === null ? null : info.source,
        packed: info === null ? false : info.packed,
        has_data: info === null ? false : info.has_data,
        width: info === null ? 0 : info.width,
        height: info === null ? 0 : info.height,
        colorspace: info === null ? null : info.colorspace,
        missing: true,
        reason: "empty_image_node"
      };
      for (let p = 0; p < parts.length; p++) {
        if (parts[p].part !== null) entry.part_ids.push(parts[p].part);
        entry.part_names.push(parts[p].object_name);
      }
      if (info !== null) {
        entry.missing = info.missing;
        entry.reason = info.reason;
        entry.packed_bytes = info.packed_bytes;
        entry.dirty = info.dirty;
        entry.is_missing = info.is_missing;
      }
      nodes.push(entry);
      if (entry.missing) missingNodes.push(entry);
      if (info !== null) {
        let agg = referenced.get(info.name);
        if (agg === undefined) {
          agg = {
            name: info.name,
            filepath: info.filepath,
            source: info.source,
            packed: info.packed,
            packed_bytes: info.packed_bytes,
            width: info.width,
            height: info.height,
            max_px: Math.max(info.width, info.height),
            colorspace: info.colorspace,
            missing: info.missing,
            materials: [],
            worlds: [],
            channels: [],
            part_ids: [],
            part_names: []
          };
          referenced.set(info.name, agg);
        }
        if (agg.materials.indexOf(matName || "") < 0) agg.materials.push(matName || "");
        if (worldName && agg.worlds.indexOf(worldName) < 0) agg.worlds.push(worldName);
        for (let c = 0; c < channels.length; c++) if (agg.channels.indexOf(channels[c]) < 0) agg.channels.push(channels[c]);
        for (let p = 0; p < entry.part_ids.length; p++) if (agg.part_ids.indexOf(entry.part_ids[p]) < 0) agg.part_ids.push(entry.part_ids[p]);
        for (let p = 0; p < entry.part_names.length; p++) if (agg.part_names.indexOf(entry.part_names[p]) < 0) agg.part_names.push(entry.part_names[p]);
      }
    }
  }

  for (const mat of D.materials) {
    if (target !== null && !allowedMaterials.has(mat.name)) continue;
    materialsChecked++;
    if (mat.use_nodes && mat.node_tree) {
      scanTree("material", mat.name, null, mat.node_tree, materialParts.get(mat.name) || []);
    }
  }
  if (target === null) {
    for (const world of D.worlds) {
      worldsChecked++;
      if (world.use_nodes && world.node_tree) {
        scanTree("world", null, world.name, world.node_tree, []);
      }
    }
  }
  const unreferencedWarnings = [];
  for (const img of D.images) {
    if (typeof img.name !== "string" || referenced.has(img.name)) continue;
    const info = bkImageInfo(img);
    if (info.missing) {
      unreferencedWarnings.push({
        kind: "unreferenced_missing_image",
        image: info.name,
        filepath: info.filepath,
        source: info.source,
        reason: info.reason
      });
    }
  }
  const images = [];
  let maxTexturePx = 0;
  let unknownSizeImages = 0;
  referenced.forEach((rec) => {
    images.push(rec);
    if (rec.max_px > maxTexturePx) maxTexturePx = rec.max_px;
    if (!(rec.width > 0 && rec.height > 0)) unknownSizeImages++;
  });
  images.sort((a, b) => (a.name < b.name ? -1 : (a.name > b.name ? 1 : 0)));
  nodes.sort((a, b) => {
    const ka = String(a.material || a.world || "") + ":" + String(a.node || "");
    const kb = String(b.material || b.world || "") + ":" + String(b.node || "");
    return ka < kb ? -1 : (ka > kb ? 1 : 0);
  });
  return {
    target: target,
    part_objects: partObjects,
    materials_checked: materialsChecked,
    worlds_checked: worldsChecked,
    image_nodes: nodes,
    image_nodes_total: nodes.length,
    missing_nodes: missingNodes,
    missing_nodes_count: missingNodes.length,
    images: images,
    max_texture_px: maxTexturePx,
    unknown_size_images: unknownSizeImages,
    warnings: unreferencedWarnings,
    parts_used: partObjects.length
  };
}

// ---------------------------------------------------------------------------
// Rule: missing textures
// ---------------------------------------------------------------------------

function bkRuleMissingTextures(params, ctx) {
  const idx = bkIdIndex();
  bkRequireSceneScale(ctx);
  const target = bkResolveTargetOption(params, true, idx);
  const part = bkPartIdForRecord(target, idx);
  const inventory = bkGatherTextureInventory(target, ctx);
  const missing = inventory.missing_nodes.slice(0, 64);
  const skipped = [];
  const warnings = inventory.warnings || [];
  if (inventory.image_nodes_total === 0) {
    skipped.push({ reason: "no_image_texture_nodes", materials_checked: inventory.materials_checked });
    const evidence = {
      schema: BK_CHECK_SCHEMA,
      rule: BK_RULE_MISSING_TEXTURES,
      method: "material_and_world_node_tree_scan",
      scope: bkContextScopeEvidence(ctx),
      materials_checked: inventory.materials_checked,
      worlds_checked: inventory.worlds_checked,
      image_nodes_total: 0,
      image_nodes_checked: 0,
      missing_count: 0,
      coverage_ratio: 0,
      coverage_requirement_met: false,
      image_nodes: [],
      images: inventory.images,
      missing: [],
      skipped: skipped,
      warnings: warnings
    };
    return bkCheckRecord(BK_STAGE_SCENE, BK_RULE_MISSING_TEXTURES, part, null, 0, "images", 0,
      evidence, "skipped", "required", "no image texture nodes found in the selected scene scope");
  }
  const status = inventory.missing_nodes_count > 0 ? "fail" : "pass";
  const evidence = {
    schema: BK_CHECK_SCHEMA,
    rule: BK_RULE_MISSING_TEXTURES,
    method: "material_and_world_node_tree_scan",
    scope: bkContextScopeEvidence(ctx),
    materials_checked: inventory.materials_checked,
    worlds_checked: inventory.worlds_checked,
    image_nodes_total: inventory.image_nodes_total,
    image_nodes_checked: inventory.image_nodes_total,
    missing_count: inventory.missing_nodes_count,
    coverage_ratio: 1,
    coverage_requirement_met: true,
    image_nodes: inventory.image_nodes.slice(0, 64),
    image_nodes_truncated: inventory.image_nodes.length > 64,
    images: inventory.images,
    missing: missing,
    skipped: skipped,
    warnings: warnings
  };
  return bkCheckRecord(BK_STAGE_SCENE, BK_RULE_MISSING_TEXTURES, part,
    null, inventory.missing_nodes_count, "images", 0, evidence, status, "required",
    inventory.missing_nodes_count > 0
      ? inventory.missing_nodes_count + " image texture node(s) are missing or unreadable"
      : "all image texture nodes have readable image data");
}

// ---------------------------------------------------------------------------
// Rule: naming
// ---------------------------------------------------------------------------

function bkObjectLocationM(ob, ctx) {
  try {
    const mw = ob.matrix_world;
    const s = ctx.scale === null ? 1 : ctx.scale;
    const p = [mw[0][3] * s, mw[1][3] * s, mw[2][3] * s];
    if (!bkIsFiniteNumber(p[0]) || !bkIsFiniteNumber(p[1]) || !bkIsFiniteNumber(p[2])) return null;
    return [bkClean(p[0]), bkClean(p[1]), bkClean(p[2])];
  } catch (err) {
    return null;
  }
}

function bkRuleNaming(params, ctx) {
  const idx = bkIdIndex();
  const target = bkResolveTargetOption(params, false, idx);
  const part = bkPartIdForRecord(target, idx);
  const objects = target !== null ? [target] : bkPartObjectList();
  const findings = [];
  const missing = [];
  const skipped = [];
  const warnings = [];
  const groups = new Map();
  let errors = 0;
  let partsChecked = 0;
  let firstErrorLocation = null;

  for (let i = 0; i < objects.length; i++) {
    const ob = objects[i];
    partsChecked++;
    const raw = ob["bk_id"];
    const loc = bkObjectLocationM(ob, ctx);
    if (typeof raw !== "string" || raw.length === 0 || raw.trim().length === 0) {
      errors++;
      const kind = raw === undefined || raw === null ? "missing_bk_id" : "invalid_bk_id";
      const finding = {
        kind: kind,
        severity: "error",
        part: null,
        object_name: ob.name,
        type: ob.type,
        raw_bk_id: raw === undefined ? null : raw,
        location_m: loc
      };
      findings.push(finding);
      missing.push({ kind: kind, object_name: ob.name, type: ob.type });
      if (firstErrorLocation === null && loc !== null) firstErrorLocation = loc;
      continue;
    }
    if (raw !== raw.trim()) {
      const w = {
        kind: "surrounding_whitespace_bk_id",
        severity: "warning",
        part: raw,
        object_name: ob.name,
        type: ob.type,
        raw_bk_id: raw,
        location_m: loc
      };
      findings.push(w);
      warnings.push(w);
    }
    if (/\.\d{3}$/.test(ob.name)) {
      const w = {
        kind: "auto_suffix_object_name",
        severity: "warning",
        part: raw,
        object_name: ob.name,
        type: ob.type,
        location_m: loc
      };
      findings.push(w);
      warnings.push(w);
    }
    let group = groups.get(raw);
    if (group === undefined) { group = []; groups.set(raw, group); }
    group.push({ object_name: ob.name, type: ob.type, location_m: loc });
  }

  const duplicateGroups = [];
  groups.forEach((list, id) => {
    if (list.length <= 1) return;
    errors++;
    const group = { kind: "duplicate_bk_id", severity: "error", part: id, count: list.length, objects: list };
    duplicateGroups.push(group);
    findings.push(group);
    missing.push({ kind: "duplicate_bk_id", part: id, count: list.length });
    if (firstErrorLocation === null) {
      for (let i = 0; i < list.length; i++) {
        if (list[i].location_m !== null) { firstErrorLocation = list[i].location_m; break; }
      }
    }
  });

  if (target === null) {
    const scanDatablocks = (label, collection) => {
      const map = new Map();
      let count = 0;
      for (const item of collection) {
        count++;
        const raw = item["bk_id"];
        if (typeof raw !== "string" || raw.length === 0) continue;
        let list = map.get(raw);
        if (list === undefined) { list = []; map.set(raw, list); }
        list.push(typeof item.name === "string" ? item.name : null);
      }
      map.forEach((names, id) => {
        if (names.length <= 1) return;
        errors++;
        const finding = {
          kind: "duplicate_" + label + "_bk_id",
          severity: "error",
          part: id,
          datablock_kind: label,
          count: names.length,
          names: names,
          location_m: null
        };
        findings.push(finding);
        missing.push({ kind: "duplicate_" + label + "_bk_id", id: id, count: names.length });
      });
      return count;
    };
    let datablocksChecked = 0;
    try { datablocksChecked += scanDatablocks("mesh", D.meshes); } catch (err) { /* absent */ }
    try { datablocksChecked += scanDatablocks("material", D.materials); } catch (err) { /* absent */ }
    try { datablocksChecked += scanDatablocks("collection", D.collections); } catch (err) { /* absent */ }
  }

  const coverageRatio = objects.length > 0 ? partsChecked / objects.length : 0;
  const coverageMet = objects.length > 0 && partsChecked === objects.length;
  let status;
  if (errors > 0) status = "fail";
  else if (!coverageMet) status = "skipped";
  else status = "pass";
  if (objects.length === 0 && errors === 0) {
    skipped.push({ reason: "no_part_objects" });
    status = "skipped";
  }
  const evidence = {
    schema: BK_CHECK_SCHEMA,
    rule: BK_RULE_NAMING,
    method: "part_object_and_datablock_id_scan",
    scope: bkContextScopeEvidence(ctx),
    part_objects_total: objects.length,
    part_objects_checked: partsChecked,
    coverage_ratio: coverageRatio,
    coverage_requirement_met: coverageMet,
    errors: errors,
    warning_count: warnings.length,
    duplicate_groups: duplicateGroups,
    findings: findings.slice(0, 128),
    findings_truncated: findings.length > 128,
    missing: missing,
    skipped: skipped,
    warnings: warnings,
    interpretation: "missing, non-string, whitespace-only and duplicate string bk_id values are errors; auto-suffixed names and surrounding whitespace are warnings"
  };
  return bkCheckRecord(BK_STAGE_SCENE, BK_RULE_NAMING, part, firstErrorLocation,
    errors, "errors", 0, evidence, status, "required",
    errors > 0
      ? errors + " naming error(s) found"
      : (status === "skipped" ? "no part objects available for naming check" : "part bk_id naming checks passed"));
}

// ---------------------------------------------------------------------------
// Rule: transforms
// ---------------------------------------------------------------------------

function bkRuleTransforms(params, ctx) {
  const idx = bkIdIndex();
  const tolerance = bkOptionalNumber(params, "tolerance", 1e-4,
    { positive: true, hint: "Pass a positive tolerance for scale uniformity and shear" });
  const target = bkResolveTargetOption(params, false, idx);
  const part = bkPartIdForRecord(target, idx);
  const objects = target !== null ? [target] : bkPartObjectList();
  const findings = [];
  const warnings = [];
  const missing = [];
  const skipped = [];
  let errors = 0;
  let partsChecked = 0;
  let firstErrorLocation = null;

  for (let i = 0; i < objects.length; i++) {
    const ob = objects[i];
    partsChecked++;
    const rawId = bkUniqueObjectId(ob, idx);
    let mw;
    try { mw = ob.matrix_world; } catch (err) { mw = null; }
    if (!mw) {
      errors++;
      const finding = { kind: "missing_matrix_world", severity: "error", part: rawId, object_name: ob.name, location_m: null };
      findings.push(finding);
      missing.push(finding);
      continue;
    }
    let finite = true;
    const m = [];
    for (let r = 0; r < 4; r++) {
      for (let c = 0; c < 4; c++) {
        let v;
        try { v = mw[r][c]; } catch (err) { v = NaN; }
        if (!bkIsFiniteNumber(v)) finite = false;
        m.push(v);
      }
    }
    const s = ctx.scale === null ? 1 : ctx.scale;
    const loc = finite ? [bkClean(m[3] * s), bkClean(m[7] * s), bkClean(m[11] * s)] : null;
    const c0 = [m[0], m[4], m[8]];
    const c1 = [m[1], m[5], m[9]];
    const c2 = [m[2], m[6], m[10]];
    const l0 = bkVLen(c0), l1 = bkVLen(c1), l2 = bkVLen(c2);
    const det = bkVDot(c0, bkVCross(c1, c2));
    if (!finite) {
      errors++;
      const finding = {
        kind: "non_finite_transform",
        severity: "error",
        part: rawId,
        object_name: ob.name,
        type: ob.type,
        location_m: loc,
        matrix: m
      };
      findings.push(finding);
      if (firstErrorLocation === null && loc !== null) firstErrorLocation = loc;
      continue;
    }
    if (!(l0 > 1e-12) || !(l1 > 1e-12) || !(l2 > 1e-12) || !(Math.abs(det) > 1e-18)) {
      errors++;
      const finding = {
        kind: "zero_scale_or_singular_transform",
        severity: "error",
        part: rawId,
        object_name: ob.name,
        type: ob.type,
        location_m: loc,
        column_lengths: [bkClean(l0), bkClean(l1), bkClean(l2)],
        determinant: bkClean(det)
      };
      findings.push(finding);
      if (firstErrorLocation === null) firstErrorLocation = loc;
      continue;
    }
    const maxLen = Math.max(l0, l1, l2);
    const minLen = Math.min(l0, l1, l2);
    const nonUniform = maxLen / minLen - 1 > tolerance;
    const n0 = bkVScale(c0, 1 / l0), n1 = bkVScale(c1, 1 / l1), n2 = bkVScale(c2, 1 / l2);
    const dot01 = Math.abs(bkVDot(n0, n1));
    const dot12 = Math.abs(bkVDot(n1, n2));
    const dot20 = Math.abs(bkVDot(n2, n0));
    const maxShear = Math.max(dot01, dot12, dot20);
    if (det < 0) {
      const w = {
        kind: "mirrored_transform",
        severity: "warning",
        part: rawId,
        object_name: ob.name,
        type: ob.type,
        location_m: loc,
        determinant: bkClean(det),
        column_lengths: [bkClean(l0), bkClean(l1), bkClean(l2)]
      };
      warnings.push(w);
      findings.push(w);
    }
    if (nonUniform) {
      const w = {
        kind: "non_uniform_scale",
        severity: "warning",
        part: rawId,
        object_name: ob.name,
        type: ob.type,
        location_m: loc,
        column_lengths: [bkClean(l0), bkClean(l1), bkClean(l2)],
        ratio: bkClean(maxLen / minLen)
      };
      warnings.push(w);
      findings.push(w);
    }
    if (maxShear > tolerance) {
      const w = {
        kind: "shear",
        severity: "warning",
        part: rawId,
        object_name: ob.name,
        type: ob.type,
        location_m: loc,
        max_column_dot: bkClean(maxShear),
        tolerance: tolerance
      };
      warnings.push(w);
      findings.push(w);
    }
  }

  const coverageRatio = objects.length > 0 ? partsChecked / objects.length : 0;
  const coverageMet = objects.length > 0 && partsChecked === objects.length;
  let status;
  if (errors > 0) status = "fail";
  else if (!coverageMet) status = "skipped";
  else status = "pass";
  if (objects.length === 0) skipped.push({ reason: "no_part_objects" });
  const evidence = {
    schema: BK_CHECK_SCHEMA,
    rule: BK_RULE_TRANSFORMS,
    method: "evaluated_world_matrix_check",
    scope: bkContextScopeEvidence(ctx),
    tolerance: tolerance,
    part_objects_total: objects.length,
    part_objects_checked: partsChecked,
    coverage_ratio: coverageRatio,
    coverage_requirement_met: coverageMet,
    errors: errors,
    warning_count: warnings.length,
    findings: findings.slice(0, 128),
    findings_truncated: findings.length > 128,
    missing: missing,
    skipped: skipped,
    warnings: warnings,
    interpretation: "singular or non-finite transforms are errors; reflection, non-uniform scale and shear are warnings"
  };
  return bkCheckRecord(BK_STAGE_SCENE, BK_RULE_TRANSFORMS, part, firstErrorLocation,
    errors, "errors", 0, evidence, status, "required",
    errors > 0
      ? errors + " transform error(s) found"
      : (status === "skipped" ? "no part objects available for transforms check" : "transform checks passed" + (warnings.length > 0 ? " with warnings" : "")));
}

// ---------------------------------------------------------------------------
// Rule: budgets
// ---------------------------------------------------------------------------

function bkCountMeshTriangles(ob, ctx) {
  const dg = ctx.depsgraph;
  let entry = null;
  try { entry = dg.objects.get(ob.name); } catch (err) { entry = null; }
  if (!entry) return { evaluated: false, triangles: 0, reason: "not_in_evaluated_depsgraph" };
  let ev = null;
  let mesh = null;
  try {
    ev = ob.evaluated_get(dg);
    mesh = ev.to_mesh();
    let triangles = 0;
    if (mesh.polygons.length > 0) {
      mesh.calc_loop_triangles();
      triangles = mesh.loop_triangles.length;
    }
    return { evaluated: true, triangles: triangles, reason: null };
  } catch (err) {
    return {
      evaluated: false,
      triangles: 0,
      reason: "evaluation_error: " + String(err && err.message ? err.message : err)
    };
  } finally {
    if (mesh !== null && ev !== null && typeof ev.to_mesh_clear === "function") {
      try { ev.to_mesh_clear(); } catch (err) { /* already cleared */ }
    }
  }
}

function bkRuleBudgets(params, ctx) {
  const idx = bkIdIndex();
  const profileName = bkOptionalString(params, "profile", "web");
  if (!Object.prototype.hasOwnProperty.call(BK_PROFILES, profileName)) {
    throw bkFail("INVALID_OPTION",
      "profile must be one of " + Object.keys(BK_PROFILES).join(", ") + " (got " + bkFormatValue(profileName) + ")",
      "Pass profile as mobile, web, game, print, film or product", { option: "profile", profile: profileName });
  }
  const baseProfile = BK_PROFILES[profileName];
  const maxTrianglesOverride = bkOptionalNumber(params, "max_triangles", null, { positive: true });
  const maxTextureOverride = bkOptionalNumber(params, "max_texture_px", null, { positive: true });
  const maxBytesOverride = bkOptionalNumber(params, "max_bytes", null, { positive: true });
  const packageBytes = bkOptionalNumber(params, "package_bytes", null, { nonnegative: true });
  const cfg = {
    max_triangles: maxTrianglesOverride !== null ? maxTrianglesOverride : baseProfile.max_triangles,
    max_texture_px: maxTextureOverride !== null ? maxTextureOverride : baseProfile.max_texture_px,
    max_bytes: maxBytesOverride !== null ? maxBytesOverride : baseProfile.max_bytes,
    requirements: baseProfile.requirements.slice()
  };
  const target = bkResolveTargetOption(params, true, idx);
  const part = bkPartIdForRecord(target, idx);
  const meshes = target !== null ? [target] : bkMeshObjectList();
  const subchecks = [];
  const skipped = [];
  const missing = [];
  const warnings = [];

  if (meshes.length === 0) {
    skipped.push({ reason: "no_mesh_parts" });
    const evidence = {
      schema: BK_CHECK_SCHEMA,
      rule: BK_RULE_BUDGETS,
      profile: profileName,
      profile_source: "baku-kit/project-defaults",
      method: "scene_triangle_texture_and_byte_budgets",
      scope: bkContextScopeEvidence(ctx),
      profile_limits: cfg,
      subchecks: [],
      measurements: { triangles: 0, max_texture_px: 0, package_bytes: packageBytes },
      parts_total: 0,
      parts_evaluated: 0,
      parts_skipped: 0,
      missing: missing,
      skipped: skipped,
      warnings: warnings,
      coverage_ratio: 0,
      coverage_requirement_met: false
    };
    return bkCheckRecord(BK_STAGE_SCENE, BK_RULE_BUDGETS, part, null,
      { triangles: 0, max_texture_px: 0, package_bytes: packageBytes },
      "mixed", { max_triangles: cfg.max_triangles, max_texture_px: cfg.max_texture_px, max_bytes: cfg.max_bytes },
      evidence, "skipped", "required", "no MESH parts available for budget checks");
  }

  let totalTriangles = 0;
  let partsEvaluated = 0;
  let partsSkipped = 0;
  const perPartTriangles = [];
  for (let i = 0; i < meshes.length; i++) {
    const ob = meshes[i];
    const res = bkCountMeshTriangles(ob, ctx);
    const objectId = bkUniqueObjectId(ob, idx);
    if (!res.evaluated) {
      partsSkipped++;
      skipped.push({ part: objectId, object_name: ob.name, reason: res.reason || "part_not_evaluated" });
      perPartTriangles.push({ part: objectId, object_name: ob.name, evaluated: false, reason: res.reason });
      continue;
    }
    partsEvaluated++;
    totalTriangles += res.triangles;
    perPartTriangles.push({ part: objectId, object_name: ob.name, evaluated: true, triangles: res.triangles });
  }
  const textures = bkGatherTextureInventory(target, ctx);
  const maxPx = textures.max_texture_px;
  const missingTextureNodes = textures.missing_nodes_count;
  if (textures.unknown_size_images > 0) {
    warnings.push({
      kind: "texture_dimensions_unknown",
      count: textures.unknown_size_images,
      message: "one or more referenced images have no readable dimensions"
    });
  }
  if (missingTextureNodes > 0) {
    warnings.push({
      kind: "missing_texture_nodes",
      count: missingTextureNodes,
      message: "budget measurements include missing texture nodes; missing_textures rule reports them as failures"
    });
  }
  if (contextScaleUnverified(ctx)) {
    warnings.push({
      kind: "unit_scale_unverified",
      unit_system: ctx.unit_system,
      scale_source: ctx.scale_source
    });
  }

  const addSubcheck = (name, unit, measured, threshold, status, message, details) => {
    const entry = {
      name: name,
      unit: unit,
      measured: measured,
      threshold: threshold,
      status: status,
      message: message
    };
    if (details) entry.details = details;
    subchecks.push(entry);
    if (status === "skipped") skipped.push({ subcheck: name, reason: message, threshold: threshold });
    if (status === "fail") missing.push({ subcheck: name, reason: message, measured: measured, threshold: threshold });
    return entry;
  };
  const addSkippedRequirement = (name, reason) => {
    subchecks.push({ name: name, status: "skipped", message: reason });
    skipped.push({ subcheck: name, reason: reason });
  };

  if (profileName === "mobile" || profileName === "web" || profileName === "game") {
    if (cfg.max_triangles !== null) {
      const ok = partsEvaluated > 0 && totalTriangles <= cfg.max_triangles;
      addSubcheck("triangles", "triangles", totalTriangles, cfg.max_triangles,
        partsEvaluated === 0 ? "skipped" : (ok ? "pass" : "fail"),
        ok ? "triangle budget met" : (partsEvaluated === 0 ? "no evaluated MESH parts" : "triangle budget exceeded"));
    }
    if (cfg.max_texture_px !== null) {
      if (textures.unknown_size_images > 0) {
        addSubcheck("max_texture_px", "pixels", maxPx, cfg.max_texture_px, "skipped",
          "one or more referenced images have unknown dimensions");
      } else {
        const ok = maxPx <= cfg.max_texture_px;
        addSubcheck("max_texture_px", "pixels", maxPx, cfg.max_texture_px, ok ? "pass" : "fail",
          ok ? "maximum texture edge budget met" : "maximum texture edge budget exceeded");
      }
    }
    if (cfg.max_bytes !== null) {
      if (packageBytes === null) {
        addSubcheck("max_bytes", "bytes", null, cfg.max_bytes, "skipped",
          "package_bytes_not_supplied: the caller must pass the staged package byte count");
      } else {
        const ok = packageBytes <= cfg.max_bytes;
        addSubcheck("max_bytes", "bytes", packageBytes, cfg.max_bytes, ok ? "pass" : "fail",
          ok ? "package byte budget met" : "package byte budget exceeded");
      }
    }
    for (let i = 0; i < cfg.requirements.length; i++) {
      const req = cfg.requirements[i];
      addSkippedRequirement(req, req + "_artifact_not_measured_in_scene_context");
    }
  } else if (profileName === "print") {
    addSkippedRequirement("stl_mm_zup", "artifact_required_use_print_wall_thickness_on_final_stl");
    addSkippedRequirement("sampled_wall_thickness_1mm", "artifact_required_use_print_wall_thickness_on_final_stl");
    if (ctx.unit_system === "METRIC" && ctx.scale_known) {
      addSubcheck("scene_metric_scale", "ratio", ctx.scale, 1, "pass",
        "scene declares METRIC units; final STL unit verification remains on the artifact path");
    } else {
      addSubcheck("scene_metric_scale", "ratio", null, 1, "skipped",
        "scene unit settings are not an explicit positive METRIC scale");
    }
    warnings.push({
      kind: "print_profile_requires_artifact",
      message: "print budgets are verified by the isolated print_wall_thickness and STL checks on the staged artifact, not from scene units"
    });
  } else if (profileName === "film") {
    const hasSource = typeof D.filepath === "string" && D.filepath.length > 0;
    addSubcheck("editable_source", "boolean", hasSource ? 1 : 0, 1, "skipped",
      "fresh-runtime reopen and edit probe are not run inside this scene script; source filepath " +
        (hasSource ? "is present" : "is absent"));
    if (missingTextureNodes > 0) {
      addSubcheck("complete_dependencies", "missing_images", missingTextureNodes, 0, "fail",
        "referenced image texture nodes are missing or unreadable");
    } else if (textures.unknown_size_images > 0) {
      addSubcheck("complete_dependencies", "unknown_images", textures.unknown_size_images, 0, "skipped",
        "one or more referenced images have no readable dimensions");
    } else {
      addSubcheck("complete_dependencies", "missing_images", 0, 0, "pass",
        "no missing referenced image texture nodes found (fresh reopen still required by delivery)");
    }
    addSkippedRequirement("fresh_runtime_reopen", "artifact_required_reopen_frozen_blend_in_fresh_runtime");
    addSkippedRequirement("edit_probe", "artifact_required_try_an_edit_on_a_temporary_copy");
  } else if (profileName === "product") {
    addSkippedRequirement("material_fidelity", "render_comparison_not_measured_in_scene_validation");
    addSkippedRequirement("fixed_closeups", "controlled_render_not_measured_in_scene_validation");
  }

  let failed = false;
  let anySkipped = false;
  for (let i = 0; i < subchecks.length; i++) {
    if (subchecks[i].status === "fail") failed = true;
    if (subchecks[i].status === "skipped") anySkipped = true;
  }
  if (partsSkipped > 0) anySkipped = true;
  const status = failed ? "fail" : (anySkipped ? "skipped" : "pass");
  const partsCoverageRatio = meshes.length > 0 ? partsEvaluated / meshes.length : 0;
  const evidence = {
    schema: BK_CHECK_SCHEMA,
    rule: BK_RULE_BUDGETS,
    profile: profileName,
    profile_source: "baku-kit/project-defaults",
    method: "scene_triangle_texture_and_byte_budgets",
    scope: bkContextScopeEvidence(ctx),
    profile_limits: {
      max_triangles: cfg.max_triangles,
      max_texture_px: cfg.max_texture_px,
      max_bytes: cfg.max_bytes,
      requirements: cfg.requirements
    },
    measurements: {
      triangles: totalTriangles,
      max_texture_px: maxPx,
      package_bytes: packageBytes,
      unknown_size_images: textures.unknown_size_images,
      missing_texture_nodes: missingTextureNodes
    },
    subchecks: subchecks,
    parts_total: meshes.length,
    parts_evaluated: partsEvaluated,
    parts_skipped: partsSkipped,
    parts: perPartTriangles,
    textures: textures.images,
    coverage_ratio: partsCoverageRatio,
    coverage_requirement_met: meshes.length > 0 && partsEvaluated === meshes.length,
    missing: missing,
    skipped: skipped,
    warnings: warnings,
    interpretation: "profiles are Baku Kit project defaults, not industry standards; unavailable artifact or feature checks remain skipped"
  };
  const measuredObj = {
    triangles: totalTriangles,
    max_texture_px: maxPx,
    package_bytes: packageBytes
  };
  const thresholdObj = {
    max_triangles: cfg.max_triangles,
    max_texture_px: cfg.max_texture_px,
    max_bytes: cfg.max_bytes
  };
  let message;
  if (status === "pass") message = "budgets met for profile '" + profileName + "'";
  else if (status === "fail") message = "budget exceeded or dependency failure for profile '" + profileName + "'";
  else message = "budget check for profile '" + profileName + "' has skipped or unavailable requirements";
  return bkCheckRecord(BK_STAGE_SCENE, BK_RULE_BUDGETS, part, null,
    measuredObj, "mixed", thresholdObj, evidence, status, "required", message);
}

function contextScaleUnverified(ctx) {
  return !ctx.scale_known || (ctx.unit_system !== "METRIC" && ctx.unit_system !== "NONE");
}

// ---------------------------------------------------------------------------
// Isolated print STL wall-thickness entry
// ---------------------------------------------------------------------------

function bkPrintWallThickness(params) {
  const path = bkRequireString(params, "path",
    "Pass the staging STL path readable under the script --root (relative or absolute inside root)");
  const thresholdMm = bkOptionalNumber(params, "threshold_mm", BK_PRINT_THRESHOLD_MM,
    { positive: true, hint: "Pass threshold_mm in millimeters (default 1)" });
  const coverageRequired = bkOptionalNumber(params, "coverage_required", BK_DEFAULT_COVERAGE_REQUIRED,
    { unitRange: true, hint: "Pass coverage_required in (0, 1]; 1.0 requires every triangle by integer equality" });
  const toleranceMm = bkOptionalNumber(params, "tolerance_mm", BK_DEFAULT_TOLERANCE_MM,
    { positive: true, hint: "Pass tolerance_mm in millimeters" });
  let expectedSha = null;
  if (params.sha256 !== undefined && params.sha256 !== null) {
    if (typeof params.sha256 !== "string" || !/^[0-9a-fA-F]{64}$/.test(params.sha256)) {
      throw bkFail("INVALID_OPTION",
        "sha256 must be a 64-character hexadecimal string (got " + bkFormatValue(params.sha256) + ")",
        "Pass the lowercase or uppercase SHA-256 of the exact STL bytes", { option: "sha256" });
    }
    expectedSha = params.sha256.toLowerCase();
  }

  let bytes;
  try {
    bytes = fs.read_bytes(path);
  } catch (err) {
    throw bkFail("STL_READ_FAILED",
      "cannot read STL path '" + path + "': " + String(err && err.message ? err.message : err),
      "Run the script with --root pointing at the staging directory and pass a readable path inside it",
      { path: path });
  }
  if (!(bytes instanceof Uint8Array)) bytes = new Uint8Array(bytes);
  const actualSha = bkSha256Hex(bytes);
  if (expectedSha !== null && actualSha !== expectedSha) {
    throw bkFail("STL_SHA256_MISMATCH",
      "STL sha256 mismatch: expected " + expectedSha + ", actual " + actualSha,
      "Verify the staged STL digest passed by delivery before measuring wall thickness",
      { path: path, expected_sha256: expectedSha, actual_sha256: actualSha, stl_bytes: bytes.length });
  }

  const parsed = bkParseBinaryStl(bytes);
  const mesh = parsed.mesh;
  const welded = bkWeldTriVertices(mesh, toleranceMm);
  const topology = bkComputeTopology(mesh, welded.cornerVerts);
  const bvh = bkBvhBuild(mesh);
  const analysis = bkAnalyzeWall(mesh, topology, {
    threshold: thresholdMm,
    tolerance: toleranceMm,
    coverageRequired: coverageRequired,
    cornerVerts: welded.cornerVerts,
    bvh: bvh,
    gridInitialMax: BK_DEFAULT_GRID_INITIAL_DIV,
    gridMaxDiv: BK_DEFAULT_GRID_MAX_DIV
  });

  const orientation = topology.signed_volume > 0 ? "outward" : (topology.signed_volume < 0 ? "inward" : "zero");
  const watertightTopology = topology.boundary_edges === 0 &&
    topology.non_manifold_edges === 0 && topology.inconsistent_edges === 0;
  const closedManifold = watertightTopology && topology.signed_volume > 0;
  const selfCount = analysis.self_intersections.count;
  const selfComplete = analysis.self_intersections.complete;
  const coverageMet = analysis.coverage_requirement_met;
  const thresholdMet = analysis.threshold_met;
  const degenerateOk = analysis.degenerate_triangles === 0;
  const missingOk = analysis.no_hit_triangles === 0 && analysis.unresolved_triangles === 0;
  const topologyOk = closedManifold;
  const selfOk = selfCount === 0 && selfComplete;
  const passed = analysis.total_triangles > 0 && coverageMet && thresholdMet &&
    degenerateOk && missingOk && topologyOk && selfOk;
  const status = passed ? "pass" : "fail";

  const thin = analysis.thinnest;
  const thinEvidence = thin === null ? null : {
    triangle_index: thin.triangle_index,
    face_index: thin.triangle_index,
    face_number: thin.triangle_index + 1,
    sample_index: thin.sample_index,
    point_mm: [
      bkClean(thin.point[0]), bkClean(thin.point[1]), bkClean(thin.point[2])
    ],
    normal: [
      bkClean(thin.normal[0]), bkClean(thin.normal[1]), bkClean(thin.normal[2])
    ],
    thickness_mm: bkClean(thin.thickness),
    hit_triangle_index: thin.hit_triangle_index,
    hit_point_mm: [
      bkClean(thin.hit_point[0]), bkClean(thin.hit_point[1]), bkClean(thin.hit_point[2])
    ],
    barycentric: thin.barycentric,
    sample_kind: thin.sample_kind
  };
  const missingTriangles = [];
  for (let i = 0; i < analysis.missing_triangles.length; i++) {
    const m = analysis.missing_triangles[i];
    missingTriangles.push({
      triangle_index: m.triangle_index,
      reason: m.reason,
      point_mm: m.point === null ? null : [bkClean(m.point[0]), bkClean(m.point[1]), bkClean(m.point[2])],
      normal: m.normal
    });
  }
  const skipped = [];
  if (!selfComplete) skipped.push({ reason: "self_intersection_check_truncated" });
  if (analysis.rays_cast === 0) skipped.push({ reason: "no_ray_samples_cast" });
  const warnings = [];
  if (analysis.valid_ray_ratio < 1 && analysis.valid_rays > 0) {
    warnings.push({
      kind: "partial_ray_result",
      valid_ray_ratio: analysis.valid_ray_ratio,
      unresolved_rays: analysis.unresolved_rays
    });
  }
    const location = thinEvidence === null ? null : {
    space: "stl_mm_zup",
    point_mm: thinEvidence.point_mm,
    normal: thinEvidence.normal,
    face_index: thinEvidence.face_index,
    face_number: thinEvidence.face_number,
    triangle_index: thinEvidence.triangle_index
  };
  const evidence = {
    schema: BK_CHECK_SCHEMA,
    rule: BK_RULE_PRINT_WALL_THICKNESS,
    method: BK_WALL_METHOD,
    deterministic: true,
    seed: BK_WALL_SEED,
    units: "millimeters",
    axes: "Z-up",
    format: "binary_stl",
    stl_sha256: actualSha,
    stl_bytes: bytes.length,
    stl_path: path,
    input_sha256_match: expectedSha === null ? null : true,
    min_sampled_wall_mm: analysis.min_sampled,
    threshold_mm: thresholdMm,
    threshold: thresholdMm,
    threshold_met: thresholdMet,
    coverage_ratio: analysis.coverage_ratio,
    coverage_required: coverageRequired,
    coverage_requirement_met: coverageMet,
    sampled_triangles: analysis.sampled_triangles,
    total_triangles: analysis.total_triangles,
    unresolved_triangles: analysis.unresolved_triangles,
    unresolved_rays: analysis.unresolved_rays,
    degenerate_triangles: analysis.degenerate_triangles,
    no_hit_triangles: analysis.no_hit_triangles,
    below_threshold_triangles: analysis.below_threshold_triangles,
    missing_count: analysis.missing_count,
    valid_ray_ratio: analysis.valid_ray_ratio,
    valid_rays: analysis.valid_rays,
    rays_cast: analysis.rays_cast,
    missed_rays: analysis.missed_rays,
    opposite_face_rejected_rays: analysis.opposite_face_rejected_rays,
    ambiguous_direction_rays: analysis.ambiguous_direction_rays,
    self_hit_rays: analysis.self_hit_rays,
    grazing_edge_rays: analysis.grazing_edge_rays,
    grazing_edge_epsilon_mm: bkClean(analysis.grazing_edge_epsilon),
    adaptive_refinements: analysis.adaptive_refinements,
    samples_per_triangle_min: analysis.samples_per_triangle_min,
    samples_per_triangle_max: analysis.samples_per_triangle_max,
    tolerance_mm: toleranceMm,
    tolerance: toleranceMm,
    origin_epsilon_mm: bkClean(analysis.origin_epsilon),
    direction_tolerance: analysis.direction_tolerance,
    opposite_normal_dot_min: BK_WALL_OPPOSITE_NORMAL_DOT_MIN,
    ray_tie_tolerance_mm: bkClean(analysis.ray_tie_tolerance),
    boundary_edges: topology.boundary_edges,
    non_manifold_edges: topology.non_manifold_edges,
    inconsistent_edges: topology.inconsistent_edges,
    signed_volume_mm3: bkClean(topology.signed_volume),
    orientation: orientation,
    watertight_topology: watertightTopology,
    closed_manifold: closedManifold,
    self_intersections: selfCount,
    self_intersection_check_complete: selfComplete,
    self_intersection_samples: analysis.self_intersections.samples,
    thinnest: thinEvidence,
    thinnest_point_mm: thinEvidence === null ? null : thinEvidence.point_mm,
    thinnest_normal: thinEvidence === null ? null : thinEvidence.normal,
    thinnest_face_index: thinEvidence === null ? null : thinEvidence.face_index,
    thinnest_face_number: thinEvidence === null ? null : thinEvidence.face_number,
    thinnest_triangle_index: thinEvidence === null ? null : thinEvidence.triangle_index,
    unresolved: analysis.unresolved,
    global_lower_bound: false,
    interpretation: "deterministic sampled wall-thickness screening on the actual binary millimeter Z-up STL; not a proof of global minimum wall thickness",
    sampling: {
      method: BK_WALL_METHOD,
      deterministic: true,
      seed: BK_WALL_SEED,
      near_edge_inset: "max(tolerance_mm, max_edge*1e-6) capped at 1% of edge length",
      grid_initial_max_divisions: BK_DEFAULT_GRID_INITIAL_DIV,
      grid_max_divisions: BK_DEFAULT_GRID_MAX_DIV,
      adaptive_rule: "refine when per-triangle sampled thickness range exceeds threshold_mm*0.25 or tolerance_mm*100 on long triangles"
    },
    missing: missingTriangles,
    skipped: skipped,
    warnings: warnings
  };

  const reasons = [];
  if (analysis.total_triangles === 0) reasons.push("empty triangle set cannot pass");
  if (analysis.degenerate_triangles > 0) reasons.push("degenerate triangles=" + analysis.degenerate_triangles);
  if (analysis.missing_count > 0) reasons.push("unresolved triangles=" + analysis.missing_count);
  if (!coverageMet) {
    reasons.push("coverage " + analysis.sampled_triangles + "/" + analysis.total_triangles +
      " below required " + coverageRequired);
  }
  if (!thresholdMet) {
    reasons.push("min_sampled_wall_mm=" + String(analysis.min_sampled) + " below threshold_mm=" + thresholdMm);
  }
  if (!topologyOk) {
    reasons.push("surface is not a closed outward manifold (boundary=" + topology.boundary_edges +
      ", non_manifold=" + topology.non_manifold_edges + ", inconsistent=" + topology.inconsistent_edges +
      ", signed_volume_mm3=" + bkClean(topology.signed_volume) + ")");
  }
  if (!selfOk) reasons.push("self-intersection check failed (count=" + selfCount + ", complete=" + String(selfComplete) + ")");
  const message = passed
    ? "sampled print wall thickness met threshold with full triangle coverage"
    : "print wall thickness screening failed: " + reasons.join("; ");

  return bkCheckRecord(BK_STAGE_PRINT, BK_RULE_PRINT_WALL_THICKNESS, null, location,
    analysis.min_sampled, "mm", thresholdMm, evidence, status, "required", message);
}

// ---------------------------------------------------------------------------
// Isolated repair preview
// ---------------------------------------------------------------------------

function bkTranslateBounds(bounds, delta) {
  if (bounds === null) return null;
  return {
    min: [
      bkClean(bounds.min[0] + delta[0]),
      bkClean(bounds.min[1] + delta[1]),
      bkClean(bounds.min[2] + delta[2])
    ],
    max: [
      bkClean(bounds.max[0] + delta[0]),
      bkClean(bounds.max[1] + delta[1]),
      bkClean(bounds.max[2] + delta[2])
    ]
  };
}

function bkUnionBounds(list) {
  let minX = Infinity, minY = Infinity, minZ = Infinity;
  let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
  let have = false;
  for (let i = 0; i < list.length; i++) {
    const b = list[i];
    if (!b) continue;
    have = true;
    if (b.min[0] < minX) minX = b.min[0];
    if (b.min[1] < minY) minY = b.min[1];
    if (b.min[2] < minZ) minZ = b.min[2];
    if (b.max[0] > maxX) maxX = b.max[0];
    if (b.max[1] > maxY) maxY = b.max[1];
    if (b.max[2] > maxZ) maxZ = b.max[2];
  }
  return have
    ? { min: [bkClean(minX), bkClean(minY), bkClean(minZ)], max: [bkClean(maxX), bkClean(maxY), bkClean(maxZ)] }
    : null;
}

function bkAabbRelation(a, b) {
  if (a === null || b === null) return null;
  let gapSq = 0;
  let overlapVolume = 1;
  let touching = true;
  for (let k = 0; k < 3; k++) {
    const gap = Math.max(b.min[k] - a.max[k], a.min[k] - b.max[k], 0);
    if (gap > 0) {
      gapSq += gap * gap;
      touching = false;
      overlapVolume = 0;
    } else {
      const ov = Math.min(a.max[k], b.max[k]) - Math.max(a.min[k], b.min[k]);
      if (ov > 0) {
        overlapVolume *= ov;
        touching = false;
      } else {
        overlapVolume = 0;
      }
    }
  }
  if (gapSq > 0) return { state: "disjoint", gap_m: bkClean(Math.sqrt(gapSq)), overlap_volume_m3: 0 };
  if (overlapVolume > 0) return { state: "overlap", gap_m: 0, overlap_volume_m3: bkClean(overlapVolume) };
  return { state: "touch", gap_m: 0, overlap_volume_m3: 0 };
}

function bkPreviewEnvelope(evidence, warnings) {
  return {
    schema: BK_VALIDATION_SCHEMA,
    ok: true,
    op: "preview_repair",
    read_only: true,
    changed: false,
    isolated: true,
    applied_to_live: false,
    checks: [],
    result: evidence,
    preview: evidence,
    coverage: {
      ratio: evidence.coverage_ratio === undefined ? null : evidence.coverage_ratio,
      requirement_met: evidence.coverage_requirement_met === undefined ? null : evidence.coverage_requirement_met
    },
    missing: evidence.missing || [],
    skipped: evidence.skipped || [],
    warnings: warnings || evidence.warnings || []
  };
}

async function bkPreviewRepair(params, ctx) {
  const idx = bkIdIndex();
  if (params.part === undefined || params.part === null) {
    throw bkFail("INVALID_PARAMS", "preview_repair requires part",
      "Pass the unique string bk_id of the part to preview", { option: "part" });
  }
  if (!bkIsObject(params.repair)) {
    throw bkFail("INVALID_PARAMS", "preview_repair requires repair object",
      "Pass repair as {\"kind\":\"translate\",\"translate\":[dx,dy,dz]} or {\"kind\":\"assign_id\",\"new_id\":\"...\"} or {\"kind\":\"remove\"}",
      { option: "repair" });
  }
  const repair = params.repair;
  const kind = repair.kind;
  if (kind !== "translate" && kind !== "assign_id" && kind !== "remove") {
    throw bkFail("INVALID_OPTION",
      "preview_repair.kind must be translate, assign_id or remove (got " + bkFormatValue(kind) + ")",
      "Supported isolated previews: translate, assign_id, remove", { option: "repair.kind" });
  }

  if (kind === "translate") {
    bkRejectUnknown(repair, ["kind", "translate"], "preview_repair.translate");
    if (repair.translate === undefined || repair.translate === null) {
      throw bkFail("INVALID_OPTION", "translate repair requires translate [x,y,z] in metres",
        "Pass a three-number world translation in metres", { option: "repair.translate" });
    }
    const delta = bkOptionalVec3(repair, "translate", null,
      "Pass [dx, dy, dz] in world metres for the proposed preview translation");
    bkRequireSceneScale(ctx);
    const target = bkResolvePartId(params.part, "part", true, idx);
    const targetId = bkUniqueObjectId(target, idx);
    const geom = bkExtractPartGeometry(target, ctx);
    if (!geom.evaluated || geom.bounds === null) {
      throw bkFail("TARGET_NOT_EVALUATED", "cannot preview translate for a part without evaluated bounds",
        "Make the part visible/evaluable in the active view layer", { part: targetId, object: target.name });
    }
    const beforeBounds = geom.bounds;
    const afterBounds = bkTranslateBounds(beforeBounds, delta);
    const meshes = bkMeshObjectList();
    const neighbors = [];
    let beforeOverlaps = 0;
    let afterOverlaps = 0;
    let beforeMinGap = null;
    let afterMinGap = null;
    let checked = 0;
    const skipped = [];
    for (let i = 0; i < meshes.length; i++) {
      const ob = meshes[i];
      if (ob === target) continue;
      const other = bkExtractPartGeometry(ob, ctx);
      if (!other.evaluated || other.bounds === null) {
        skipped.push({ part: bkUniqueObjectId(ob, idx), object_name: ob.name, reason: other.reason || "no_bounds" });
        continue;
      }
      checked++;
      const beforeRel = bkAabbRelation(beforeBounds, other.bounds);
      const afterRel = bkAabbRelation(afterBounds, other.bounds);
      if (beforeRel.state === "overlap") beforeOverlaps++;
      if (afterRel.state === "overlap") afterOverlaps++;
      if (beforeRel.gap_m > 0 && (beforeMinGap === null || beforeRel.gap_m < beforeMinGap)) beforeMinGap = beforeRel.gap_m;
      if (afterRel.gap_m > 0 && (afterMinGap === null || afterRel.gap_m < afterMinGap)) afterMinGap = afterRel.gap_m;
      neighbors.push({
        part: bkUniqueObjectId(ob, idx),
        object_name: ob.name,
        before: beforeRel,
        after: afterRel
      });
    }
    if (beforeMinGap === null && neighbors.length > 0) beforeMinGap = 0;
    if (afterMinGap === null && neighbors.length > 0) afterMinGap = 0;
    neighbors.sort((a, b) => {
      const ga = a.after.gap_m;
      const gb = b.after.gap_m;
      if (a.after.state !== "disjoint" && b.after.state !== "disjoint") return 0;
      if (a.after.state !== "disjoint") return 1;
      if (b.after.state !== "disjoint") return -1;
      return ga < gb ? -1 : (ga > gb ? 1 : 0);
    });
    const totalOthers = meshes.length - 1;
    const coverageRatio = totalOthers > 0 ? checked / totalOthers : 0;
    const evidence = {
      method: "world_aabb_conservative_preview",
      exact: false,
      isolated: true,
      applied_to_live: false,
      read_only: true,
      target: { part: targetId, object_name: target.name },
      repair: { kind: "translate", translate: delta },
      before: { bounds_m: beforeBounds },
      after: { bounds_m: afterBounds },
      neighbors: neighbors.slice(0, 64),
      neighbors_truncated: neighbors.length > 64,
      neighbors_total: totalOthers,
      neighbors_checked: checked,
      before_aabb_overlap_count: beforeOverlaps,
      after_aabb_overlap_count: afterOverlaps,
      before_min_aabb_gap_m: beforeMinGap,
      after_min_aabb_gap_m: afterMinGap,
      coverage_ratio: coverageRatio,
      coverage_requirement_met: totalOthers === 0 ? true : checked === totalOthers,
      missing: [],
      skipped: skipped,
      warnings: [{
        kind: "aabb_preview_only",
        message: "AABB relations are conservative; exact surface clearance and intersection are not recomputed for the proposal"
      }],
      interpretation: "read-only isolated preview; live scene, history, selection and viewer are unchanged"
    };
    return bkPreviewEnvelope(evidence, evidence.warnings);
  }

  if (kind === "assign_id") {
    bkRejectUnknown(repair, ["kind", "new_id"], "preview_repair.assign_id");
    const newId = repair.new_id;
    if (typeof newId !== "string" || newId.length === 0 || newId.trim().length === 0) {
      throw bkFail("INVALID_OPTION",
        "assign_id repair requires new_id as a nonempty string (got " + bkFormatValue(newId) + ")",
        "Pass a nonempty unique string bk_id for the proposed assignment", { option: "repair.new_id" });
    }
    const target = bkResolvePartId(params.part, "part", false, idx);
    const targetId = bkUniqueObjectId(target, idx);
    const conflicts = [];
    for (const ob of C.scene.objects) {
      if (ob === target) continue;
      if (typeof ob["bk_id"] === "string" && ob["bk_id"] === newId) {
        conflicts.push({ scope: "object", object_name: ob.name, type: ob.type });
      }
    }
    const currentDuplicateCount = idx.counts.get(params.part) || 0;
    const warnings = [];
    if (newId !== newId.trim()) {
      warnings.push({ kind: "surrounding_whitespace_bk_id", message: "new_id has surrounding whitespace" });
    }
    const wouldPass = conflicts.length === 0;
    const evidence = {
      method: "in_memory_identifier_preview",
      exact: true,
      isolated: true,
      applied_to_live: false,
      read_only: true,
      target: { part: targetId, object_name: target.name, type: target.type },
      repair: { kind: "assign_id", new_id: newId },
      before: {
        bk_id: typeof target["bk_id"] === "string" ? target["bk_id"] : null,
        same_id_object_count: currentDuplicateCount
      },
      after: {
        bk_id: newId,
        object_conflicts: conflicts,
        would_pass_naming: wouldPass
      },
      coverage_ratio: 1,
      coverage_requirement_met: true,
      missing: [],
      skipped: [],
      warnings: warnings,
      interpretation: "read-only isolated preview; no scene object or datablock is renamed"
    };
    return bkPreviewEnvelope(evidence, warnings);
  }

  bkRejectUnknown(repair, ["kind"], "preview_repair.remove");
  const target = bkResolvePartId(params.part, "part", true, idx);
  const targetId = bkUniqueObjectId(target, idx);
  const targetParams = { part: params.part };
  const measured = await bkMeasurePairs(targetParams, ctx, {
    contact_mm: BK_DEFAULT_CONTACT_MM,
    near_gap_mm: BK_DEFAULT_NEAR_GAP_MM,
    max_pairs: BK_DEFAULT_MAX_PAIRS,
    min_gap_m: 0
  });
  const removedPairs = [];
  let intersectionsRemoved = 0;
  let contactsRemoved = 0;
  for (let i = 0; i < measured.results.length; i++) {
    const item = measured.results[i];
    if (item.state === "INTERSECTING") intersectionsRemoved++;
    if (item.state === "CONTACT") contactsRemoved++;
    removedPairs.push({
      a: item.a,
      b: item.b,
      a_name: item.a_name,
      b_name: item.b_name,
      state: item.state,
      signed_distance_m: item.signed_distance_m
    });
  }
  const meshes = bkMeshObjectList();
  const beforeBoundsList = [];
  const afterBoundsList = [];
  let remaining = 0;
  const skipped = [];
  for (let i = 0; i < meshes.length; i++) {
    const ob = meshes[i];
    const geom = bkExtractPartGeometry(ob, ctx);
    if (!geom.evaluated || geom.bounds === null) {
      skipped.push({ part: bkUniqueObjectId(ob, idx), object_name: ob.name, reason: geom.reason || "no_bounds" });
      continue;
    }
    beforeBoundsList.push(geom.bounds);
    if (ob !== target) {
      afterBoundsList.push(geom.bounds);
      remaining++;
    }
  }
  skipped.push({ reason: "remaining_scene_rules_not_recomputed", message: "removal preview measures removed target pairs and bounds only" });
  const evidence = {
    method: "read_only_pair_measurement_and_bounds_inventory",
    exact: true,
    isolated: true,
    applied_to_live: false,
    read_only: true,
    target: { part: targetId, object_name: target.name },
    repair: { kind: "remove" },
    before: {
      mesh_parts: meshes.length,
      bounds_m: bkUnionBounds(beforeBoundsList),
      pairs_total: measured.pairs_total,
      intersections_involving_target: intersectionsRemoved,
      contacts_involving_target: contactsRemoved,
      removed_pairs: removedPairs.slice(0, 64)
    },
    after: {
      mesh_parts: remaining,
      bounds_m: bkUnionBounds(afterBoundsList),
      removed_pair_count: measured.pairs_total,
      remaining_pairs_unchecked: true
    },
    coverage_ratio: measured.pairs_checked,
    coverage_requirement_met: measured.coverage_met,
    missing: [],
    skipped: skipped,
    warnings: [],
    interpretation: "read-only isolated preview; the target part is not deleted from the live scene"
  };
  return bkPreviewEnvelope(evidence, []);
}

// ---------------------------------------------------------------------------
// Dispatcher and envelope
// ---------------------------------------------------------------------------

const BK_RULE_ORDER = [
  "intersections",
  "clearance",
  "wall_thickness",
  "symmetry",
  "missing_textures",
  "naming",
  "transforms",
  "budgets"
];

const BK_RULE_FUNCTIONS = {
  intersections: bkRuleIntersections,
  clearance: bkRuleClearance,
  wall_thickness: bkRuleWallThickness,
  symmetry: bkRuleSymmetry,
  missing_textures: bkRuleMissingTextures,
  naming: bkRuleNaming,
  transforms: bkRuleTransforms,
  budgets: bkRuleBudgets
};

function bkAllowedForOp(op) {
  if (op === "intersections") {
    return ["op", "part", "against", "ignore_same_hierarchy", "max_pairs", "contact_mm", "near_gap_mm"];
  }
  if (op === "clearance") {
    return ["op", "part", "against", "ignore_same_hierarchy", "max_pairs", "contact_mm", "near_gap_mm", "min_gap_m", "tolerance_m"];
  }
  if (op === "wall_thickness") {
    return ["op", "part", "threshold_m", "coverage_required", "tolerance_m"];
  }
  if (op === "symmetry") {
    return ["op", "part", "axis", "offset_m", "tolerance_m"];
  }
  if (op === "missing_textures") {
    return ["op", "part"];
  }
  if (op === "naming") {
    return ["op", "part"];
  }
  if (op === "transforms") {
    return ["op", "part", "tolerance"];
  }
  if (op === "budgets") {
    return ["op", "part", "profile", "package_bytes", "max_triangles", "max_texture_px", "max_bytes"];
  }
  if (op === "validate") {
    return ["op", "part", "rules", "profile", "package_bytes"];
  }
  if (op === "preview_repair") {
    return ["op", "part", "repair"];
  }
  if (op === "print_wall_thickness") {
    return ["op", "path", "sha256", "threshold_mm", "coverage_required", "tolerance_mm"];
  }
  return null;
}

function bkTagMissing(rule, entries) {
  const out = [];
  if (!Array.isArray(entries)) return out;
  for (let i = 0; i < entries.length; i++) {
    const entry = entries[i];
    if (bkIsObject(entry)) {
      const copy = { rule: rule };
      const keys = Object.keys(entry);
      for (let k = 0; k < keys.length; k++) copy[keys[k]] = entry[keys[k]];
      out.push(copy);
    } else {
      out.push({ rule: rule, detail: entry });
    }
  }
  return out;
}

function bkSingleEnvelope(op, record, ctx, extra) {
  const ev = record.evidence || {};
  const coverage = {
    ratio: ev.coverage_ratio === undefined ? null : ev.coverage_ratio,
    requirement_met: ev.coverage_requirement_met === undefined ? null : ev.coverage_requirement_met,
    sampled_triangles: ev.sampled_triangles === undefined ? null : ev.sampled_triangles,
    total_triangles: ev.total_triangles === undefined ? null : ev.total_triangles
  };
  if (op === "print_wall_thickness") {
    coverage.unresolved_triangles = ev.unresolved_triangles === undefined ? null : ev.unresolved_triangles;
    coverage.valid_ray_ratio = ev.valid_ray_ratio === undefined ? null : ev.valid_ray_ratio;
  }
  return {
    schema: BK_VALIDATION_SCHEMA,
    check_schema: BK_CHECK_SCHEMA,
    ok: true,
    op: op,
    read_only: true,
    changed: false,
    rule: record.rule,
    scope: op === "print_wall_thickness" && extra
      ? extra.scope
      : bkContextScopeEvidence(ctx),
    units: op === "print_wall_thickness"
      ? "millimeters"
      : (ev.units || (record.unit === "m" ? "meters" : null)),
    checks: [record],
    result: ev,
    coverage: coverage,
    missing: ev.missing || [],
    skipped: ev.skipped || [],
    warnings: ev.warnings || [],
    passed: record.status === "pass"
  };
}

function bkErrorEnvelope(op, err) {
  return {
    schema: BK_VALIDATION_SCHEMA,
    ok: false,
    op: op === undefined ? null : op,
    read_only: true,
    changed: false,
    error: {
      code: err.bkCode || "INTERNAL_ERROR",
      message: err.bkMessage || String(err.message || err),
      hint: err.bkHint || "",
      details: err.bkDetails === undefined ? null : err.bkDetails
    }
  };
}

async function bkMain(req) {
  const op = req.op;
  if (typeof op !== "string" || op.length === 0) {
    throw bkFail("INVALID_PARAMS", "op is required",
      "Pass op as validate, intersections, clearance, wall_thickness, symmetry, missing_textures, naming, transforms, budgets, preview_repair or print_wall_thickness",
      { option: "op" });
  }
  const allowed = bkAllowedForOp(op);
  if (allowed === null) {
    throw bkFail("INVALID_OP", "unknown validation op '" + op + "'",
      "Allowed ops: " + BK_RULE_ORDER.join(", ") + ", validate, preview_repair, print_wall_thickness",
      { op: op });
  }
  bkRejectUnknown(req, allowed, op);

  if (op === "print_wall_thickness") {
    const record = bkPrintWallThickness(req);
    return bkSingleEnvelope(op, record, null, {
      scope: {
        kind: "stl_file",
        path: req.path,
        format: "binary_stl",
        units: "millimeters",
        axes: "Z-up",
        stl_sha256: record.evidence.stl_sha256,
        stl_bytes: record.evidence.stl_bytes
      }
    });
  }

  const ctx = bkSceneContext();
  if (op === "preview_repair") {
    return await bkPreviewRepair(req, ctx);
  }
  if (op === "validate") {
    let rules;
    if (req.rules === undefined || req.rules === null) {
      rules = BK_RULE_ORDER.slice();
    } else {
      if (!Array.isArray(req.rules) || req.rules.length === 0) {
        throw bkFail("INVALID_OPTION", "rules must be a nonempty array of rule names",
          "Pass rules such as [\"intersections\",\"clearance\",\"wall_thickness\"]", { option: "rules" });
      }
      rules = [];
      for (let i = 0; i < req.rules.length; i++) {
        const name = req.rules[i];
        if (typeof name !== "string" || BK_RULE_ORDER.indexOf(name) < 0) {
          throw bkFail("INVALID_OPTION",
            "unknown rule '" + bkFormatValue(name) + "'",
            "Allowed rule names: " + BK_RULE_ORDER.join(", "), { option: "rules", index: i });
        }
        if (rules.indexOf(name) < 0) rules.push(name);
      }
    }
    const records = [];
    const results = {};
    const missing = [];
    const skipped = [];
    const warnings = [];
    const coverage = {};
    for (let i = 0; i < rules.length; i++) {
      const name = rules[i];
      const record = await BK_RULE_FUNCTIONS[name](req, ctx);
      records.push(record);
      results[name] = record.evidence;
      missing.push(...bkTagMissing(record.rule, record.evidence.missing || []));
      skipped.push(...bkTagMissing(record.rule, record.evidence.skipped || []));
      warnings.push(...bkTagMissing(record.rule, record.evidence.warnings || []));
      coverage[name] = {
        ratio: record.evidence.coverage_ratio === undefined ? null : record.evidence.coverage_ratio,
        requirement_met: record.evidence.coverage_requirement_met === undefined ? null : record.evidence.coverage_requirement_met
      };
    }
    let passCount = 0;
    let failCount = 0;
    let skippedCount = 0;
    for (let i = 0; i < records.length; i++) {
      if (records[i].status === "pass") passCount++;
      else if (records[i].status === "fail") failCount++;
      else skippedCount++;
    }
    return {
      schema: BK_VALIDATION_SCHEMA,
      check_schema: BK_CHECK_SCHEMA,
      ok: true,
      op: "validate",
      read_only: true,
      changed: false,
      scope: bkContextScopeEvidence(ctx),
      units: "meters",
      rules: rules,
      checks: records,
      results: results,
      counts: {
        total: records.length,
        pass: passCount,
        fail: failCount,
        skipped: skippedCount
      },
      coverage: coverage,
      missing: missing,
      skipped: skipped,
      warnings: warnings,
      passed: failCount === 0 && skippedCount === 0
    };
  }

  const record = await BK_RULE_FUNCTIONS[op](req, ctx);
  return bkSingleEnvelope(op, record, ctx);
}

let bkTopLevelOp = null;
try {
  const bkInput = bkReadParams();
  bkTopLevelOp = typeof bkInput.op === "string" ? bkInput.op : null;
  return await bkMain(bkInput);
} catch (err) {
  if (err && err.bkValidation) return bkErrorEnvelope(bkTopLevelOp, err);
  throw err;
}
