"use strict";

// Baku Kit geometry generators (Baku Psychoscript, run with ba script.run).
//
// Operations: revolve, rounded_box, extrude, sweep, loft, curve_mesh.
// See docs/geometry.md for parameters, results and batch preflight.
//
// Units and axes: metres, +Z up, +X width, front toward -Y.
// Every operation accepts op, part, label (default part) and location [x,y,z].
// Stable IDs: baku-kit/geometry/v1/{collection,root,object,mesh}/<part>.
// Names: BK_Geometry_<part> (collection/object), BK_Geometry_<part>_Root,
//        BK_Geometry_<part>_Mesh.
//
// All validation, mesh construction and float32 precision checks run before a
// scene write. Single operations return {ok:false, changed:false, error} before
// writing; commit failures throw so script.run's atomic rollback removes partial
// datablocks. Multi-plan preflight and batch helpers share the same planner.

const BK_GENERATOR = "baku-kit/geometry";
const BK_SCHEMA = 1;
const BK_ID_BASE = "baku-kit/geometry/v1";

// ---------------------------------------------------------------------------
// --- BEGIN pure geometry kernel (no Baku globals; reusable by codegen) ---
// ---------------------------------------------------------------------------

const BK_DEFAULT_SEGMENTS = 64;
const BK_MIN_SEGMENTS = 3;
const BK_MAX_SEGMENTS = 256;
const BK_MAX_PROFILE_POINTS = 512;
const BK_MAX_PATH_POINTS = 512;
const BK_MAX_LOFT_SECTIONS = 64;
const BK_MAX_CURVES = 64;
const BK_DEFAULT_BOX_SEGMENTS = 8;
const BK_MIN_BOX_SEGMENTS = 2;
const BK_MAX_BOX_SEGMENTS = 32;
const BK_DEFAULT_TUBE_SIDES = 12;
const BK_MIN_TUBE_SIDES = 3;
const BK_MAX_TUBE_SIDES = 64;
const BK_AXIS_EPSILON = 1e-9;
const BK_GEOMETRY_EPSILON = 1e-12;
const bkFloat32Scratch = new Float32Array(1);

function bkFloat32(value) {
  bkFloat32Scratch[0] = value;
  return bkFloat32Scratch[0];
}

function bkFail(code, message, hint, details) {
  const err = new Error("geometry: " + message);
  err.bkGeometry = true;
  err.bkCode = code;
  err.bkMessage = message;
  err.bkHint = hint;
  err.bkDetails = details;
  return err;
}

function bkIsFiniteNumber(value) {
  return typeof value === "number" && value === value && value !== Infinity && value !== -Infinity;
}

function bkClean(value) {
  return value === 0 ? 0 : value;
}

function bkNewGeo() {
  return { vertices: [], faces: [], faceMaterials: [] };
}

// Shoelace doubled area of a profile in the (r,z) plane. Open profiles close
// along r=0, whose terms vanish, so the same formula applies to both modes.
function bkProfileArea2(points) {
  const n = points.length;
  let sum = 0;
  for (let i = 0; i < n; i++) {
    const a = points[i];
    const b = points[(i + 1) % n];
    sum += a[0] * b[1] - b[0] * a[1];
  }
  return sum;
}

function bkOrient2(a, b, c) {
  return (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
}

function bkPointOnSegment(a, b, p) {
  const minR = Math.min(a[0], b[0]) - BK_GEOMETRY_EPSILON;
  const maxR = Math.max(a[0], b[0]) + BK_GEOMETRY_EPSILON;
  const minZ = Math.min(a[1], b[1]) - BK_GEOMETRY_EPSILON;
  const maxZ = Math.max(a[1], b[1]) + BK_GEOMETRY_EPSILON;
  return p[0] >= minR && p[0] <= maxR && p[1] >= minZ && p[1] <= maxZ;
}

function bkSegmentsIntersect(a, b, c, d) {
  const eps = BK_GEOMETRY_EPSILON;
  const o1 = bkOrient2(a, b, c);
  const o2 = bkOrient2(a, b, d);
  const o3 = bkOrient2(c, d, a);
  const o4 = bkOrient2(c, d, b);
  const opposite = (p, q) => (p > eps && q < -eps) || (p < -eps && q > eps);
  if (opposite(o1, o2) && opposite(o3, o4)) return true;
  if (Math.abs(o1) <= eps && bkPointOnSegment(a, b, c)) return true;
  if (Math.abs(o2) <= eps && bkPointOnSegment(a, b, d)) return true;
  if (Math.abs(o3) <= eps && bkPointOnSegment(c, d, a)) return true;
  if (Math.abs(o4) <= eps && bkPointOnSegment(c, d, b)) return true;
  return false;
}

function bkValidateProfile(rawProfile, closed) {
  if (!Array.isArray(rawProfile)) {
    throw bkFail("INVALID_PROFILE", "profile is required and must be an array of [r,z] pairs",
      "Pass profile as [[r,z], ...] in metres; r >= 0, for example [[0,0],[0.05,0],[0.05,0.2],[0,0.2]]");
  }
  const minPoints = closed ? 3 : 2;
  if (rawProfile.length < minPoints) {
    throw bkFail("INVALID_PROFILE",
      "profile must contain at least " + minPoints + " points for " + (closed ? "a closed" : "an open") + " revolve (got " + rawProfile.length + ")",
      "Open solids need axis endpoints and at least one interior radius; closed loops need at least 3 points");
  }
  if (rawProfile.length > BK_MAX_PROFILE_POINTS) {
    throw bkFail("INVALID_PROFILE",
      "profile has " + rawProfile.length + " points; maximum is " + BK_MAX_PROFILE_POINTS,
      "Simplify the profile or split the part into multiple revolve operations");
  }

  const points = [];
  for (let i = 0; i < rawProfile.length; i++) {
    const raw = rawProfile[i];
    if (!Array.isArray(raw) || raw.length !== 2 || !bkIsFiniteNumber(raw[0]) || !bkIsFiniteNumber(raw[1])) {
      throw bkFail("INVALID_PROFILE",
        "profile point " + i + " must be a finite [r,z] pair (got " + String(raw) + ")",
        "Every profile point needs two finite numbers in metres",
        { index: i });
    }
    let r = raw[0];
    const z = raw[1];
    if (r < 0) {
      throw bkFail("INVALID_PROFILE",
        "profile point " + i + " has negative radius " + r + "; radii are in metres and must be >= 0",
        "Check whether the profile was written in millimetres or centimetres instead of metres; profiles are [r,z] in metres",
        { index: i, radius: r });
    }
    if (Math.abs(r) <= BK_AXIS_EPSILON) r = 0;
    if (closed && r === 0) {
      throw bkFail("INVALID_PROFILE",
        "closed profile point " + i + " lies on the axis (r=0)",
        "Closed profiles must stay off the axis (r > 0) to form a ring; use closed:false with axis endpoints for a solid vessel",
        { index: i });
    }
    if (!closed && r === 0 && i !== 0 && i !== rawProfile.length - 1) {
      throw bkFail("INVALID_PROFILE",
        "open profile point " + i + " lies on the axis (r=0)",
        "Only the first and last open-profile points may sit on the axis; keep interior radii > 0",
        { index: i });
    }
    if (i > 0) {
      const prev = points[i - 1];
      if (Math.abs(r - prev[0]) <= BK_GEOMETRY_EPSILON && Math.abs(z - prev[1]) <= BK_GEOMETRY_EPSILON) {
        throw bkFail("INVALID_PROFILE",
          "profile points " + (i - 1) + " and " + i + " are duplicates",
          "Remove repeated points; consecutive points must be at least 1e-12 m apart",
          { index: i });
      }
    }
    points.push([r, z]);
  }

  if (!closed) {
    if (points[0][0] !== 0 || points[points.length - 1][0] !== 0) {
      throw bkFail("INVALID_PROFILE",
        "open profile must start and end on the axis (r=0); got r=" + points[0][0] + " and r=" + points[points.length - 1][0],
        "Start and finish an open solid profile on r=0, or set closed:true for a loop that stays off the axis");
    }
  } else {
    const first = points[0];
    const last = points[points.length - 1];
    if (Math.abs(first[0] - last[0]) <= BK_GEOMETRY_EPSILON && Math.abs(first[1] - last[1]) <= BK_GEOMETRY_EPSILON) {
      throw bkFail("INVALID_PROFILE",
        "closed profile repeats its first point at the end",
        "Omit the repeated closing point; closed:true joins the last point back to the first");
    }
  }

  const segmentCount = closed ? points.length : points.length - 1;
  for (let i = 0; i < segmentCount; i++) {
    const a = points[i];
    const b = points[(i + 1) % points.length];
    if (Math.hypot(b[0] - a[0], b[1] - a[1]) <= BK_GEOMETRY_EPSILON) {
      throw bkFail("INVALID_PROFILE", "profile segment " + i + " has zero length",
        "Remove duplicate or coincident consecutive profile points", { segment: i });
    }
    if (bkFloat32(a[0]) === bkFloat32(b[0]) && bkFloat32(a[1]) === bkFloat32(b[1])) {
      throw bkFail("INVALID_PROFILE",
        "profile points " + i + " and " + ((i + 1) % points.length) + " coincide at float32 mesh precision",
        "Baku stores mesh vertices as float32; increase point separation or use larger metre dimensions",
        { segment: i });
    }
  }

  for (let i = 0; i < segmentCount; i++) {
    const a = points[i];
    const b = points[(i + 1) % points.length];
    for (let j = i + 2; j < segmentCount; j++) {
      if (closed && i === 0 && j === segmentCount - 1) continue;
      const c = points[j];
      const d = points[(j + 1) % points.length];
      if (bkSegmentsIntersect(a, b, c, d)) {
        throw bkFail("INVALID_PROFILE",
          "profile segments " + i + " and " + j + " intersect",
          "Make the profile a simple curve without crossings; check the point order in the [r,z] plane",
          { segments: [i, j] });
      }
    }
  }

  for (let i = 0; i < segmentCount; i++) {
    const prev = points[(i - 1 + points.length) % points.length];
    const cur = points[i];
    const next = points[(i + 1) % points.length];
    if (!closed && (i === 0 || i === points.length - 1)) continue;
    const ax = cur[0] - prev[0];
    const az = cur[1] - prev[1];
    const bx = next[0] - cur[0];
    const bz = next[1] - cur[1];
    const cross = ax * bz - az * bx;
    const dot = ax * bx + az * bz;
    if (Math.abs(cross) <= BK_GEOMETRY_EPSILON && dot < 0) {
      throw bkFail("INVALID_PROFILE",
        "profile doubles back on itself at point " + i,
        "Keep consecutive segments distinct; a 180-degree reversal would create overlapping surfaces",
        { index: i });
    }
  }

  let area2 = bkProfileArea2(points);
  if (Math.abs(area2) <= BK_GEOMETRY_EPSILON) {
    throw bkFail("INVALID_PROFILE",
      "profile encloses zero area in the [r,z] plane",
      "Give the profile non-zero radial and axial extent",
      { area2: area2 });
  }
  if (area2 < 0) {
    points.reverse();
    area2 = -area2;
  }
  return { points: points, area2: area2, closed: closed };
}

function bkValidateSegments(segments) {
  if (!bkIsFiniteNumber(segments) || !Number.isInteger(segments)) {
    throw bkFail("INVALID_OPTION", "segments must be an integer from " + BK_MIN_SEGMENTS + " to " + BK_MAX_SEGMENTS + " (got " + String(segments) + ")",
      "Pass a whole number of radial steps, for example 64");
  }
  if (segments < BK_MIN_SEGMENTS || segments > BK_MAX_SEGMENTS) {
    throw bkFail("INVALID_OPTION", "segments must be between " + BK_MIN_SEGMENTS + " and " + BK_MAX_SEGMENTS + " (got " + segments + ")",
      "Use 64 for smooth curved surfaces or fewer for faceted parts");
  }
  return segments;
}

function bkVAdd(a, b) { return [a[0] + b[0], a[1] + b[1], a[2] + b[2]]; }
function bkVSub(a, b) { return [a[0] - b[0], a[1] - b[1], a[2] - b[2]]; }
function bkVScale(a, s) { return [a[0] * s, a[1] * s, a[2] * s]; }
function bkVCross(a, b) {
  return [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
}
function bkVLen(a) { return Math.sqrt(a[0] * a[0] + a[1] * a[1] + a[2] * a[2]); }
function bkVNorm(a) {
  const len = bkVLen(a);
  if (!Number.isFinite(len) || len <= BK_GEOMETRY_EPSILON) return null;
  return [a[0] / len, a[1] / len, a[2] / len];
}

function bkValidateMeshPrecision(geo) {
  if (!geo || !Array.isArray(geo.vertices) || !Array.isArray(geo.faces) || !Array.isArray(geo.faceMaterials)) {
    throw bkFail("INTERNAL_ERROR", "malformed geometry buffer", "Report this as a geometry.js bug");
  }
  if (geo.faces.length !== geo.faceMaterials.length) {
    throw bkFail("INTERNAL_ERROR", "mesh material count mismatch", "Report this as a geometry.js bug");
  }
  const nv = geo.vertices.length;
  const coords = new Float32Array(nv * 3);
  for (let i = 0; i < nv; i++) {
    const p = geo.vertices[i];
    if (!Array.isArray(p) || p.length !== 3 || !bkIsFiniteNumber(p[0]) || !bkIsFiniteNumber(p[1]) || !bkIsFiniteNumber(p[2])) {
      throw bkFail("INVALID_GEOMETRY", "mesh vertex " + i + " is not a finite [x,y,z] triple",
        "Check geometry dimensions and coordinates; they must be finite metres", { vertex: i });
    }
    coords[3 * i] = p[0];
    coords[3 * i + 1] = p[1];
    coords[3 * i + 2] = p[2];
    if (!Number.isFinite(coords[3 * i]) || !Number.isFinite(coords[3 * i + 1]) || !Number.isFinite(coords[3 * i + 2])) {
      throw bkFail("INVALID_GEOMETRY", "mesh vertex " + i + " is outside the float32 range",
        "Use coordinates that fit Baku's float32 mesh storage", { vertex: i });
    }
  }
  const degenerateThreshold = 64 * Number.EPSILON;
  for (let fi = 0; fi < geo.faces.length; fi++) {
    const face = geo.faces[fi];
    if (!Array.isArray(face) || face.length < 3) {
      throw bkFail("INVALID_GEOMETRY", "mesh face " + fi + " has fewer than 3 vertices",
        "Report this as a geometry.js bug", { face: fi });
    }
    for (let k = 0; k < face.length; k++) {
      const vi = face[k];
      if (!Number.isInteger(vi) || vi < 0 || vi >= nv) {
        throw bkFail("INVALID_GEOMETRY", "mesh face " + fi + " references invalid vertex " + String(vi),
          "Report this as a geometry.js bug", { face: fi });
      }
    }
    const first = face[0];
    const x0 = coords[3 * first], y0 = coords[3 * first + 1], z0 = coords[3 * first + 2];
    let prevX = x0, prevY = y0, prevZ = z0;
    let nx = 0, ny = 0, nz = 0;
    let maxEdge2 = 0;
    for (let k = 1; k < face.length; k++) {
      const vi = face[k];
      const x = coords[3 * vi], y = coords[3 * vi + 1], z = coords[3 * vi + 2];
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
    const closeX = x0 - prevX, closeY = y0 - prevY, closeZ = z0 - prevZ;
    const closeD2 = closeX * closeX + closeY * closeY + closeZ * closeZ;
    if (closeD2 > maxEdge2) maxEdge2 = closeD2;
    const area2 = Math.sqrt(nx * nx + ny * ny + nz * nz);
    if (!Number.isFinite(area2) || !(maxEdge2 > 0) || !(area2 > degenerateThreshold * maxEdge2)) {
      throw bkFail("INVALID_GEOMETRY",
        "mesh face " + fi + " would be degenerate at float32 mesh precision; separate input points or scale the part in metres",
        "Baku stores mesh vertices as float32; increase point spacing or use larger metre dimensions",
        { face: fi, area2: area2, max_edge2: maxEdge2 });
    }
  }
  return true;
}

function bkCheckClosed2D(points, code, label) {
  const n = points.length;
  for (let i = 0; i < n; i++) {
    const a = points[i];
    const b = points[(i + 1) % n];
    if (Math.hypot(b[0] - a[0], b[1] - a[1]) <= BK_GEOMETRY_EPSILON) {
      throw bkFail(code, label + " segment " + i + " has zero length",
        "Remove duplicate or coincident consecutive points", { segment: i });
    }
  }
  for (let i = 0; i < n; i++) {
    const a = points[i];
    const b = points[(i + 1) % n];
    for (let j = i + 2; j < n; j++) {
      if (i === 0 && j === n - 1) continue;
      const c = points[j];
      const d = points[(j + 1) % n];
      if (bkSegmentsIntersect(a, b, c, d)) {
        throw bkFail(code, label + " segments " + i + " and " + j + " intersect",
          "Make the polygon a simple closed loop without crossings; check its point order",
          { segments: [i, j] });
      }
    }
  }
  for (let i = 0; i < n; i++) {
    const prev = points[(i - 1 + n) % n];
    const cur = points[i];
    const next = points[(i + 1) % n];
    const ax = cur[0] - prev[0];
    const ay = cur[1] - prev[1];
    const bx = next[0] - cur[0];
    const by = next[1] - cur[1];
    const cross = ax * by - ay * bx;
    const dot = ax * bx + ay * by;
    if (Math.abs(cross) <= BK_GEOMETRY_EPSILON && dot < 0) {
      throw bkFail(code, label + " doubles back on itself at point " + i,
        "Keep consecutive segments distinct; a 180-degree reversal would create overlapping surfaces",
        { index: i });
    }
  }
  const area2 = bkProfileArea2(points);
  if (Math.abs(area2) <= BK_GEOMETRY_EPSILON) {
    throw bkFail(code, label + " encloses zero area", "Give the polygon non-zero width and height", { area2: area2 });
  }
  return area2;
}

function bkValidatePolygon2D(raw, label, code) {
  if (!Array.isArray(raw)) {
    throw bkFail(code, label + " is required and must be an array of [x,y] pairs",
      "Pass " + label + " as [[x,y], ...] in metres with at least 3 points");
  }
  if (raw.length < 3) {
    throw bkFail(code, label + " must contain at least 3 points for a closed polygon (got " + raw.length + ")",
      "Closed profiles need at least 3 non-collinear points");
  }
  if (raw.length > BK_MAX_PROFILE_POINTS) {
    throw bkFail(code, label + " has " + raw.length + " points; maximum is " + BK_MAX_PROFILE_POINTS,
      "Simplify the profile or split the part into multiple operations");
  }
  const points = [];
  for (let i = 0; i < raw.length; i++) {
    const p = raw[i];
    if (!Array.isArray(p) || p.length !== 2 || !bkIsFiniteNumber(p[0]) || !bkIsFiniteNumber(p[1])) {
      throw bkFail(code, label + " point " + i + " must be a finite [x,y] pair (got " + String(p) + ")",
        "Every " + label + " point needs two finite numbers in metres", { index: i });
    }
    points.push([bkClean(p[0]), bkClean(p[1])]);
  }
  const n = points.length;
  const first = points[0];
  const last = points[n - 1];
  if (Math.abs(first[0] - last[0]) <= BK_GEOMETRY_EPSILON && Math.abs(first[1] - last[1]) <= BK_GEOMETRY_EPSILON) {
    throw bkFail(code, label + " repeats its first point at the end",
      "Omit the repeated closing point; closed loops join the last point back to the first");
  }
  for (let i = 0; i < n; i++) {
    const a = points[i];
    const b = points[(i + 1) % n];
    if (bkFloat32(a[0]) === bkFloat32(b[0]) && bkFloat32(a[1]) === bkFloat32(b[1])) {
      throw bkFail(code,
        label + " points " + i + " and " + ((i + 1) % n) + " coincide at float32 mesh precision",
        "Baku stores mesh vertices as float32; increase point separation or use larger metre dimensions",
        { segment: i });
    }
  }
  let area2 = bkCheckClosed2D(points, code, label);
  if (area2 < 0) {
    points.reverse();
    area2 = -area2;
  }
  return { points: points, area2: area2 };
}

function bkPointInTriangle2D(a, b, c, p) {
  const eps = BK_GEOMETRY_EPSILON;
  return bkOrient2(a, b, p) >= -eps && bkOrient2(b, c, p) >= -eps && bkOrient2(c, a, p) >= -eps;
}

function bkTriangulatePolygon2D(points) {
  const n = points.length;
  if (n < 3) throw bkFail("INVALID_GEOMETRY", "polygon has fewer than 3 points for triangulation", "Report this as a geometry.js bug");
  if (n === 3) return [[0, 1, 2]];
  const remaining = [];
  for (let i = 0; i < n; i++) remaining.push(i);
  const triangles = [];
  let guard = 0;
  while (remaining.length > 3) {
    guard++;
    if (guard > n * n * 4 + 100) {
      throw bkFail("INVALID_GEOMETRY", "polygon triangulation did not converge",
        "Simplify the polygon; remove duplicate or nearly collinear points");
    }
    let clipped = false;
    for (let k = 0; k < remaining.length; k++) {
      const len = remaining.length;
      const ia = remaining[(k - 1 + len) % len];
      const ib = remaining[k];
      const ic = remaining[(k + 1) % len];
      const a = points[ia], b = points[ib], c = points[ic];
      if (bkOrient2(a, b, c) <= BK_GEOMETRY_EPSILON) continue;
      let blocked = false;
      for (let m = 0; m < len; m++) {
        const im = remaining[m];
        if (im === ia || im === ib || im === ic) continue;
        if (bkPointInTriangle2D(a, b, c, points[im])) { blocked = true; break; }
      }
      if (blocked) continue;
      triangles.push([ia, ib, ic]);
      remaining.splice(k, 1);
      clipped = true;
      break;
    }
    if (!clipped) {
      throw bkFail("INVALID_GEOMETRY", "polygon could not be triangulated; simplify collinear or near-degenerate edges",
        "Remove redundant collinear points or split the profile into simpler polygons");
    }
  }
  const ia = remaining[0], ib = remaining[1], ic = remaining[2];
  if (bkOrient2(points[ia], points[ib], points[ic]) <= BK_GEOMETRY_EPSILON) {
    throw bkFail("INVALID_GEOMETRY", "polygon triangulation ended with a degenerate triangle",
      "Remove redundant collinear points or split the profile into simpler polygons");
  }
  triangles.push([ia, ib, ic]);
  return triangles;
}

function bkLoopCentroid3D(points) {
  const c = [0, 0, 0];
  for (let i = 0; i < points.length; i++) {
    c[0] += points[i][0];
    c[1] += points[i][1];
    c[2] += points[i][2];
  }
  const inv = 1 / points.length;
  return [c[0] * inv, c[1] * inv, c[2] * inv];
}

function bkLoopNormal3D(points) {
  let nx = 0, ny = 0, nz = 0;
  for (let i = 0; i < points.length; i++) {
    const a = points[i];
    const b = points[(i + 1) % points.length];
    nx += (a[1] - b[1]) * (a[2] + b[2]);
    ny += (a[2] - b[2]) * (a[0] + b[0]);
    nz += (a[0] - b[0]) * (a[1] + b[1]);
  }
  return [nx, ny, nz];
}

function bkReverseLoopPreserveStart(points) {
  const out = [points[0]];
  for (let i = points.length - 1; i >= 1; i--) out.push(points[i]);
  return out;
}

function bkProjectLoop3D(points, normal) {
  const nNorm = bkVNorm(normal);
  if (nNorm === null) {
    throw bkFail("INVALID_SECTIONS", "loft section has zero area or collinear points",
      "Each section must be a non-degenerate closed loop");
  }
  const ref = Math.abs(nNorm[2]) < 0.9 ? [0, 0, 1] : [0, 1, 0];
  const U = bkVNorm(bkVCross(ref, nNorm));
  const V = bkVCross(nNorm, U);
  const centroid = bkLoopCentroid3D(points);
  const projected = [];
  for (let i = 0; i < points.length; i++) {
    const d = bkVSub(points[i], centroid);
    projected.push([d[0] * U[0] + d[1] * U[1] + d[2] * U[2], d[0] * V[0] + d[1] * V[1] + d[2] * V[2]]);
  }
  return { normal: nNorm, centroid: centroid, projected: projected };
}

function bkValidatePath3D(raw, closed, code, label) {
  if (!Array.isArray(raw)) {
    throw bkFail(code, label + " is required and must be an array of [x,y,z] points",
      "Pass " + label + " as [[x,y,z], ...] in metres");
  }
  const minPoints = closed ? 3 : 2;
  if (raw.length < minPoints) {
    throw bkFail(code, label + " must contain at least " + minPoints + " points for " + (closed ? "a closed" : "an open") + " path (got " + raw.length + ")",
      "Provide distinct path points in metres");
  }
  if (raw.length > BK_MAX_PATH_POINTS) {
    throw bkFail(code, label + " has " + raw.length + " points; maximum is " + BK_MAX_PATH_POINTS,
      "Simplify the path or split it into multiple operations");
  }
  const points = [];
  for (let i = 0; i < raw.length; i++) {
    const p = raw[i];
    if (!Array.isArray(p) || p.length !== 3 || !bkIsFiniteNumber(p[0]) || !bkIsFiniteNumber(p[1]) || !bkIsFiniteNumber(p[2])) {
      throw bkFail(code, label + " point " + i + " must be a finite [x,y,z] triple (got " + String(p) + ")",
        "Every " + label + " point needs three finite numbers in metres", { index: i });
    }
    points.push([bkClean(p[0]), bkClean(p[1]), bkClean(p[2])]);
  }
  const n = points.length;
  if (closed) {
    const first = points[0], last = points[n - 1];
    if (Math.abs(first[0] - last[0]) <= BK_GEOMETRY_EPSILON &&
        Math.abs(first[1] - last[1]) <= BK_GEOMETRY_EPSILON &&
        Math.abs(first[2] - last[2]) <= BK_GEOMETRY_EPSILON) {
      throw bkFail(code, label + " repeats its first point at the end",
        "Omit the repeated closing point; closed paths join the last point back to the first");
    }
  }
  const segmentCount = closed ? n : n - 1;
  for (let i = 0; i < segmentCount; i++) {
    const a = points[i];
    const b = points[(i + 1) % n];
    const dx = b[0] - a[0], dy = b[1] - a[1], dz = b[2] - a[2];
    if (Math.sqrt(dx * dx + dy * dy + dz * dz) <= BK_GEOMETRY_EPSILON) {
      throw bkFail(code, label + " segment " + i + " has zero length",
        "Remove duplicate or coincident consecutive path points", { segment: i });
    }
    if (bkFloat32(a[0]) === bkFloat32(b[0]) &&
        bkFloat32(a[1]) === bkFloat32(b[1]) &&
        bkFloat32(a[2]) === bkFloat32(b[2])) {
      throw bkFail(code,
        label + " points " + i + " and " + ((i + 1) % n) + " coincide at float32 mesh precision",
        "Baku stores mesh vertices as float32; increase point separation or use larger metre dimensions",
        { segment: i });
    }
  }
  const firstTurn = closed ? 0 : 1;
  const lastTurn = closed ? n - 1 : n - 2;
  for (let i = firstTurn; i <= lastTurn; i++) {
    const prev = points[closed ? (i - 1 + n) % n : i - 1];
    const cur = points[i];
    const next = points[closed ? (i + 1) % n : i + 1];
    const ax = cur[0] - prev[0], ay = cur[1] - prev[1], az = cur[2] - prev[2];
    const bx = next[0] - cur[0], by = next[1] - cur[1], bz = next[2] - cur[2];
    const la = Math.sqrt(ax * ax + ay * ay + az * az);
    const lb = Math.sqrt(bx * bx + by * by + bz * bz);
    const cx = ay * bz - az * by;
    const cy = az * bx - ax * bz;
    const cz = ax * by - ay * bx;
    const crossLen = Math.sqrt(cx * cx + cy * cy + cz * cz);
    const dot = ax * bx + ay * by + az * bz;
    if (dot < 0 && crossLen <= 1e-9 * la * lb) {
      throw bkFail(code, label + " reverses direction at point " + i + " (180-degree turn)",
        "Keep path turns below 180 degrees; split or reorder the path so it does not fold back onto itself",
        { index: i });
    }
  }
  return points;
}

function bkPathFrames(points, closed) {
  const n = points.length;
  const tangents = [];
  for (let i = 0; i < n; i++) {
    const prev = closed ? points[(i - 1 + n) % n] : points[i === 0 ? 0 : i - 1];
    const next = closed ? points[(i + 1) % n] : points[i === n - 1 ? n - 1 : i + 1];
    const tangent = bkVNorm(bkVSub(next, prev));
    if (tangent === null) {
      throw bkFail("INVALID_PATH", "path tangent at point " + i + " is zero",
        "Keep path points distinct and avoid 180-degree reversals", { index: i });
    }
    tangents.push(tangent);
  }
  const normals = [];
  const binormals = [];
  const t0 = tangents[0];
  const ref0 = Math.abs(t0[2]) < 0.9 ? [0, 0, 1] : [0, 1, 0];
  const n0 = bkVNorm(bkVCross(t0, ref0));
  if (n0 === null) {
    throw bkFail("INVALID_PATH", "cannot build a stable frame for the first path tangent",
      "Use a path with a clear direction");
  }
  let prevNormal = n0;
  for (let i = 0; i < n; i++) {
    let normal = null;
    if (i === 0) {
      normal = n0;
    } else {
      const t = tangents[i];
      const dot = prevNormal[0] * t[0] + prevNormal[1] * t[1] + prevNormal[2] * t[2];
      normal = bkVNorm([prevNormal[0] - t[0] * dot, prevNormal[1] - t[1] * dot, prevNormal[2] - t[2] * dot]);
      if (normal === null) {
        const ref = Math.abs(t[2]) < 0.9 ? [0, 0, 1] : [0, 1, 0];
        normal = bkVNorm(bkVCross(t, ref));
      }
    }
    const binormal = bkVCross(tangents[i], normal);
    normals.push(normal);
    binormals.push(binormal);
    prevNormal = normal;
  }
  if (closed && n > 2) {
    const lastNormal = normals[n - 1];
    const dot0 = lastNormal[0] * t0[0] + lastNormal[1] * t0[1] + lastNormal[2] * t0[2];
    let wrap = bkVNorm([lastNormal[0] - t0[0] * dot0, lastNormal[1] - t0[1] * dot0, lastNormal[2] - t0[2] * dot0]);
    if (wrap === null) wrap = normals[0];
    const cross = bkVCross(wrap, normals[0]);
    const angle = Math.atan2(cross[0] * t0[0] + cross[1] * t0[1] + cross[2] * t0[2], wrap[0] * normals[0][0] + wrap[1] * normals[0][1] + wrap[2] * normals[0][2]);
    if (Math.abs(angle) > 1e-9) {
      for (let i = 1; i < n; i++) {
        const a = angle * i / (n - 1);
        const ca = Math.cos(a), sa = Math.sin(a);
        const N = normals[i], B = binormals[i];
        normals[i] = [N[0] * ca + B[0] * sa, N[1] * ca + B[1] * sa, N[2] * ca + B[2] * sa];
        binormals[i] = [B[0] * ca - N[0] * sa, B[1] * ca - N[1] * sa, B[2] * ca - N[2] * sa];
      }
    }
  }
  return { tangents: tangents, normals: normals, binormals: binormals };
}

function bkBuildSweepGeometry(profilePoints, pathPoints, closed) {
  const n = pathPoints.length;
  const m = profilePoints.length;
  const frames = bkPathFrames(pathPoints, closed);
  const geo = bkNewGeo();
  const rings = [];
  for (let i = 0; i < n; i++) {
    const P = pathPoints[i];
    const N = frames.normals[i];
    const B = frames.binormals[i];
    const base = geo.vertices.length;
    for (let j = 0; j < m; j++) {
      const u = profilePoints[j][0];
      const v = profilePoints[j][1];
      geo.vertices.push([
        bkClean(P[0] + u * N[0] + v * B[0]),
        bkClean(P[1] + u * N[1] + v * B[1]),
        bkClean(P[2] + u * N[2] + v * B[2])
      ]);
    }
    rings.push(base);
  }
  const segmentCount = closed ? n : n - 1;
  for (let i = 0; i < segmentCount; i++) {
    const a = rings[i];
    const b = rings[(i + 1) % n];
    for (let j = 0; j < m; j++) {
      const j1 = (j + 1) % m;
      geo.faces.push([a + j, a + j1, b + j1, b + j]);
      geo.faceMaterials.push(0);
    }
  }
  if (!closed) {
    const triangles = bkTriangulatePolygon2D(profilePoints);
    const start = rings[0];
    const end = rings[n - 1];
    for (let t = 0; t < triangles.length; t++) {
      const tri = triangles[t];
      geo.faces.push([start + tri[0], start + tri[2], start + tri[1]]);
      geo.faceMaterials.push(0);
      geo.faces.push([end + tri[0], end + tri[1], end + tri[2]]);
      geo.faceMaterials.push(0);
    }
  }
  return geo;
}

// Revolve an [r,z] profile around +Z. Returns {vertices, faces, faceMaterials}
// in metres with outward-facing consistent winding, merged axis poles and no
// degenerate faces. `profile` is normalized to counter-clockwise in the (r,z)
// plane; open profiles require both endpoints at r=0.
function bkRevolveGeometry(rawProfile, options) {
  const opts = options === null || options === undefined ? {} : options;
  const closed = opts.closed === true;
  const segments = bkValidateSegments(opts.segments === undefined ? BK_DEFAULT_SEGMENTS : opts.segments);
  const normalized = bkValidateProfile(rawProfile, closed);
  const points = normalized.points;
  const n = points.length;
  const geo = bkNewGeo();

  const cos = new Array(segments);
  const sin = new Array(segments);
  for (let j = 0; j < segments; j++) {
    const angle = 2 * Math.PI * j / segments;
    cos[j] = Math.cos(angle);
    sin[j] = Math.sin(angle);
  }

  function addRing(r, z) {
    const start = geo.vertices.length;
    for (let j = 0; j < segments; j++) {
      geo.vertices.push([bkClean(r * cos[j]), bkClean(r * sin[j]), bkClean(z)]);
    }
    return start;
  }

  function ringIndex(i) {
    if (i < 0 || i >= rings.length) return -1;
    return rings[i];
  }

  const rings = new Array(n);
  for (let i = 0; i < n; i++) rings[i] = -1;

  if (closed) {
    for (let i = 0; i < n; i++) rings[i] = addRing(points[i][0], points[i][1]);
    for (let i = 0; i < n; i++) {
      const a = rings[i];
      const b = rings[(i + 1) % n];
      for (let j = 0; j < segments; j++) {
        const j1 = (j + 1) % segments;
        geo.faces.push([a + j, a + j1, b + j1, b + j]);
        geo.faceMaterials.push(0);
      }
    }
  } else {
    const startPole = geo.vertices.length;
    geo.vertices.push([0, 0, bkClean(points[0][1])]);
    for (let i = 1; i < n - 1; i++) rings[i] = addRing(points[i][0], points[i][1]);
    const endPole = geo.vertices.length;
    geo.vertices.push([0, 0, bkClean(points[n - 1][1])]);

    for (let i = 0; i < n - 1; i++) {
      const jStart = (i === 0) ? startPole : ringIndex(i);
      const jEnd = (i === n - 2) ? endPole : ringIndex(i + 1);
      if (i === 0) {
        const ring = ringIndex(1);
        for (let j = 0; j < segments; j++) {
          const j1 = (j + 1) % segments;
          geo.faces.push([jStart, ring + j1, ring + j]);
          geo.faceMaterials.push(0);
        }
      } else if (i === n - 2) {
        const ring = ringIndex(n - 2);
        for (let j = 0; j < segments; j++) {
          const j1 = (j + 1) % segments;
          geo.faces.push([ring + j, ring + j1, jEnd]);
          geo.faceMaterials.push(0);
        }
      } else {
        const a = jStart;
        const b = jEnd;
        for (let j = 0; j < segments; j++) {
          const j1 = (j + 1) % segments;
          geo.faces.push([a + j, a + j1, b + j1, b + j]);
          geo.faceMaterials.push(0);
        }
      }
    }
  }

  bkValidateMeshPrecision(geo);
  return geo;
}

function bkGeometryBounds(geo) {
  const min = [Infinity, Infinity, Infinity];
  const max = [-Infinity, -Infinity, -Infinity];
  for (let i = 0; i < geo.vertices.length; i++) {
    const p = geo.vertices[i];
    for (let a = 0; a < 3; a++) {
      if (p[a] < min[a]) min[a] = p[a];
      if (p[a] > max[a]) max[a] = p[a];
    }
  }
  const size = [max[0] - min[0], max[1] - min[1], max[2] - min[2]];
  return {
    min: [bkClean(min[0]), bkClean(min[1]), bkClean(min[2])],
    max: [bkClean(max[0]), bkClean(max[1]), bkClean(max[2])],
    size: [bkClean(size[0]), bkClean(size[1]), bkClean(size[2])]
  };
}

function bkGeometryTriangles(geo) {
  let triangles = 0;
  for (let i = 0; i < geo.faces.length; i++) triangles += geo.faces[i].length - 2;
  return triangles;
}

function bkPrepareRoundedBox(rawSize, options) {
  const opts = options === null || options === undefined ? {} : options;
  if (!Array.isArray(rawSize) || rawSize.length !== 3 ||
      !bkIsFiniteNumber(rawSize[0]) || !bkIsFiniteNumber(rawSize[1]) || !bkIsFiniteNumber(rawSize[2])) {
    throw bkFail("INVALID_OPTION", "size must be a finite [x,y,z] vector in metres (got " + String(rawSize) + ")",
      "Pass three positive dimensions in metres, for example [0.4, 0.3, 0.2]");
  }
  const size = [bkClean(rawSize[0]), bkClean(rawSize[1]), bkClean(rawSize[2])];
  if (size[0] <= 0 || size[1] <= 0 || size[2] <= 0) {
    throw bkFail("INVALID_OPTION", "size dimensions must all be greater than zero (got " + size.join(", ") + ")",
      "Pass full box extents [x,y,z] in metres");
  }
  const rawRadius = opts.radius === undefined || opts.radius === null ? 0 : opts.radius;
  if (!bkIsFiniteNumber(rawRadius) || rawRadius < 0) {
    throw bkFail("INVALID_OPTION", "radius must be a non-negative number in metres (got " + String(rawRadius) + ")",
      "Use 0 for a sharp box or a positive corner radius up to half the smallest dimension");
  }
  const minHalf = Math.min(size[0], size[1], size[2]) / 2;
  if (rawRadius > minHalf + BK_GEOMETRY_EPSILON) {
    throw bkFail("INVALID_OPTION", "radius " + rawRadius + " exceeds half the smallest box dimension " + minHalf,
      "Keep radius between 0 and half of min(size)");
  }
  const radius = Math.min(rawRadius, minHalf);
  const rawSegments = opts.segments === undefined || opts.segments === null ? BK_DEFAULT_BOX_SEGMENTS : opts.segments;
  if (!bkIsFiniteNumber(rawSegments) || !Number.isInteger(rawSegments)) {
    throw bkFail("INVALID_OPTION", "segments must be an integer from " + BK_MIN_BOX_SEGMENTS + " to " + BK_MAX_BOX_SEGMENTS + " (got " + String(rawSegments) + ")",
      "Use 8 for rounded corners or 2-4 for coarse facets");
  }
  if (rawSegments < BK_MIN_BOX_SEGMENTS || rawSegments > BK_MAX_BOX_SEGMENTS) {
    throw bkFail("INVALID_OPTION", "segments must be between " + BK_MIN_BOX_SEGMENTS + " and " + BK_MAX_BOX_SEGMENTS + " (got " + rawSegments + ")",
      "Use 8 for rounded corners or 2-4 for coarse facets");
  }
  return { size: size, radius: radius, segments: rawSegments };
}

function bkRoundedBoxAxisCoordinates(half, radius, segments) {
  const a = half - radius;
  const values = [];
  for (let k = 0; k <= segments; k++) {
    let offset;
    if (k === 0) offset = a;
    else if (k === segments) offset = half;
    else offset = a + radius * Math.tan(k * Math.PI / (4 * segments));
    values.push(bkClean(-offset));
    values.push(bkClean(offset));
  }
  values.push(0);
  values.sort((p, q) => p - q);
  const out = [];
  for (let i = 0; i < values.length; i++) {
    if (out.length === 0 || values[i] !== out[out.length - 1]) out.push(values[i]);
  }
  return out;
}

function bkRoundedBoxGeometry(rawSize, options) {
  const spec = bkPrepareRoundedBox(rawSize, options);
  const hx = spec.size[0] / 2;
  const hy = spec.size[1] / 2;
  const hz = spec.size[2] / 2;
  const r = spec.radius;
  const ax = hx - r, ay = hy - r, az = hz - r;
  const seg = spec.segments;
  const xs = bkRoundedBoxAxisCoordinates(hx, r, seg);
  const ys = bkRoundedBoxAxisCoordinates(hy, r, seg);
  const zs = bkRoundedBoxAxisCoordinates(hz, r, seg);
  const ix = xs.length - 1;
  const iy = ys.length - 1;
  const iz = zs.length - 1;
  const geo = bkNewGeo();
  const points = [];
  const lookup = new Map();
  function clamp(value, lo, hi) { return Math.max(lo, Math.min(hi, value)); }
  function vert(i, j, k) {
    const key = i + "," + j + "," + k;
    const hit = lookup.get(key);
    if (hit !== undefined) return hit;
    const raw = [xs[i], ys[j], zs[k]];
    const core = [clamp(raw[0], -ax, ax), clamp(raw[1], -ay, ay), clamp(raw[2], -az, az)];
    const dx = raw[0] - core[0], dy = raw[1] - core[1], dz = raw[2] - core[2];
    const len = Math.hypot(dx, dy, dz);
    let p;
    if (len > BK_GEOMETRY_EPSILON) {
      const scale = r / len;
      p = [core[0] + dx * scale, core[1] + dy * scale, core[2] + dz * scale];
    } else {
      p = core;
    }
    const idx = points.length;
    points.push([bkClean(p[0]), bkClean(p[1]), bkClean(p[2])]);
    lookup.set(key, idx);
    return idx;
  }
  function quad(a, b, c, d) {
    geo.faces.push([a, b, c, d]);
    geo.faceMaterials.push(0);
  }
  for (let a = 0; a < iy; a++) {
    for (let b = 0; b < iz; b++) {
      quad(vert(ix, a, b), vert(ix, a + 1, b), vert(ix, a + 1, b + 1), vert(ix, a, b + 1));
      quad(vert(0, a, b), vert(0, a, b + 1), vert(0, a + 1, b + 1), vert(0, a + 1, b));
    }
  }
  for (let a = 0; a < ix; a++) {
    for (let b = 0; b < iz; b++) {
      quad(vert(a, iy, b), vert(a, iy, b + 1), vert(a + 1, iy, b + 1), vert(a + 1, iy, b));
      quad(vert(a, 0, b), vert(a + 1, 0, b), vert(a + 1, 0, b + 1), vert(a, 0, b + 1));
    }
  }
  for (let a = 0; a < ix; a++) {
    for (let b = 0; b < iy; b++) {
      quad(vert(a, b, iz), vert(a + 1, b, iz), vert(a + 1, b + 1, iz), vert(a, b + 1, iz));
      quad(vert(a, b, 0), vert(a, b + 1, 0), vert(a + 1, b + 1, 0), vert(a + 1, b, 0));
    }
  }
  geo.vertices = points;
  bkValidateMeshPrecision(geo);
  return geo;
}

function bkExtrudeGeometry(rawProfile, options) {
  const opts = options === null || options === undefined ? {} : options;
  if (!bkIsFiniteNumber(opts.height) || opts.height <= 0) {
    throw bkFail("INVALID_OPTION", "height must be a positive finite number in metres (got " + String(opts.height) + ")",
      "Pass the extrusion height along +Z in metres");
  }
  const height = bkClean(opts.height);
  if (!(bkFloat32(height) > 0)) {
    throw bkFail("INVALID_OPTION", "height " + height + " is too small for float32 mesh precision",
      "Use a larger extrusion height in metres");
  }
  const prof = bkValidatePolygon2D(rawProfile, "profile", "INVALID_PROFILE");
  const points = prof.points;
  const n = points.length;
  const triangles = bkTriangulatePolygon2D(points);
  const geo = bkNewGeo();
  for (let i = 0; i < n; i++) geo.vertices.push([bkClean(points[i][0]), bkClean(points[i][1]), 0]);
  for (let i = 0; i < n; i++) geo.vertices.push([bkClean(points[i][0]), bkClean(points[i][1]), bkClean(height)]);
  for (let i = 0; i < n; i++) {
    const j = (i + 1) % n;
    geo.faces.push([i, j, n + j, n + i]);
    geo.faceMaterials.push(0);
  }
  for (let t = 0; t < triangles.length; t++) {
    const tri = triangles[t];
    geo.faces.push([tri[0], tri[2], tri[1]]);
    geo.faceMaterials.push(0);
    geo.faces.push([n + tri[0], n + tri[1], n + tri[2]]);
    geo.faceMaterials.push(0);
  }
  bkValidateMeshPrecision(geo);
  return geo;
}

function bkSweepGeometry(rawProfile, rawPath, options) {
  const opts = options === null || options === undefined ? {} : options;
  const closed = opts.closed === true;
  const prof = bkValidatePolygon2D(rawProfile, "profile", "INVALID_PROFILE");
  const path = bkValidatePath3D(rawPath, closed, "INVALID_PATH", "path");
  const geo = bkBuildSweepGeometry(prof.points, path, closed);
  bkValidateMeshPrecision(geo);
  return geo;
}

function bkPrepareLoft(rawSections) {
  if (!Array.isArray(rawSections)) {
    throw bkFail("INVALID_SECTIONS", "sections is required and must be an array of [x,y,z] loops",
      "Pass at least two closed loops with the same point count, for example [[[x,y,z],...], ...]");
  }
  if (rawSections.length < 2) {
    throw bkFail("INVALID_SECTIONS", "sections must contain at least 2 loops (got " + rawSections.length + ")",
      "A loft needs at least two cross-sections");
  }
  if (rawSections.length > BK_MAX_LOFT_SECTIONS) {
    throw bkFail("INVALID_SECTIONS", "sections has " + rawSections.length + " loops; maximum is " + BK_MAX_LOFT_SECTIONS,
      "Split the loft into multiple operations");
  }
  let pointCount = null;
  const sections = [];
  const centroids = [];
  for (let si = 0; si < rawSections.length; si++) {
    const raw = rawSections[si];
    if (!Array.isArray(raw)) {
      throw bkFail("INVALID_SECTIONS", "sections[" + si + "] must be an array of [x,y,z] points",
        "Each loft section is a closed loop of 3D points", { section: si });
    }
    if (raw.length < 3) {
      throw bkFail("INVALID_SECTIONS", "sections[" + si + "] must contain at least 3 points (got " + raw.length + ")",
        "Each loft section is a closed loop of at least 3 points", { section: si });
    }
    if (raw.length > BK_MAX_PROFILE_POINTS) {
      throw bkFail("INVALID_SECTIONS", "sections[" + si + "] has " + raw.length + " points; maximum is " + BK_MAX_PROFILE_POINTS,
        "Simplify the section loop", { section: si });
    }
    if (pointCount === null) pointCount = raw.length;
    else if (raw.length !== pointCount) {
      throw bkFail("INVALID_SECTIONS", "sections[" + si + "] has " + raw.length + " points; all loft sections must share the same point count (" + pointCount + ")",
        "Use the same number and ordering of points in every section", { section: si, expected: pointCount, got: raw.length });
    }
    const points = [];
    for (let j = 0; j < raw.length; j++) {
      const p = raw[j];
      if (!Array.isArray(p) || p.length !== 3 || !bkIsFiniteNumber(p[0]) || !bkIsFiniteNumber(p[1]) || !bkIsFiniteNumber(p[2])) {
        throw bkFail("INVALID_SECTIONS", "sections[" + si + "] point " + j + " must be a finite [x,y,z] triple (got " + String(p) + ")",
          "Every loft section point needs three finite numbers in metres", { section: si, index: j });
      }
      points.push([bkClean(p[0]), bkClean(p[1]), bkClean(p[2])]);
    }
    const first = points[0], last = points[points.length - 1];
    if (Math.abs(first[0] - last[0]) <= BK_GEOMETRY_EPSILON &&
        Math.abs(first[1] - last[1]) <= BK_GEOMETRY_EPSILON &&
        Math.abs(first[2] - last[2]) <= BK_GEOMETRY_EPSILON) {
      throw bkFail("INVALID_SECTIONS", "sections[" + si + "] repeats its first point at the end",
        "Omit the repeated closing point; loft loops close automatically", { section: si });
    }
    for (let j = 0; j < points.length; j++) {
      const a = points[j];
      const b = points[(j + 1) % points.length];
      const dx = b[0] - a[0], dy = b[1] - a[1], dz = b[2] - a[2];
      if (Math.sqrt(dx * dx + dy * dy + dz * dz) <= BK_GEOMETRY_EPSILON) {
        throw bkFail("INVALID_SECTIONS", "sections[" + si + "] segment " + j + " has zero length",
          "Remove duplicate or coincident consecutive section points", { section: si, segment: j });
      }
      if (bkFloat32(a[0]) === bkFloat32(b[0]) &&
          bkFloat32(a[1]) === bkFloat32(b[1]) &&
          bkFloat32(a[2]) === bkFloat32(b[2])) {
        throw bkFail("INVALID_SECTIONS",
          "sections[" + si + "] points " + j + " and " + ((j + 1) % points.length) + " coincide at float32 mesh precision",
          "Baku stores mesh vertices as float32; increase point separation or use larger metre dimensions",
          { section: si, segment: j });
      }
    }
    const normal = bkLoopNormal3D(points);
    if (bkVLen(normal) <= BK_GEOMETRY_EPSILON) {
      throw bkFail("INVALID_SECTIONS", "sections[" + si + "] has zero area or collinear points",
        "Each loft section must be a non-degenerate closed loop", { section: si });
    }
    sections.push(points);
    centroids.push(bkLoopCentroid3D(points));
  }
  let direction = [0, 0, 0];
  for (let i = 0; i < centroids.length - 1; i++) {
    direction = bkVAdd(direction, bkVSub(centroids[i + 1], centroids[i]));
  }
  const axis = bkVNorm(direction);
  if (axis === null) {
    throw bkFail("INVALID_SECTIONS", "loft sections do not advance along a consistent direction",
      "Order sections sequentially along the loft axis; a zero net centroid advance is ambiguous");
  }
  const oriented = [];
  for (let si = 0; si < sections.length; si++) {
    let points = sections[si];
    let normal = bkLoopNormal3D(points);
    const nLen = bkVLen(normal);
    const dot = (normal[0] * axis[0] + normal[1] * axis[1] + normal[2] * axis[2]) / nLen;
    if (Math.abs(dot) < 1e-6) {
      throw bkFail("INVALID_SECTIONS", "sections[" + si + "] is edge-on to the loft direction",
        "Keep each section roughly facing the direction in which the sections advance", { section: si });
    }
    if (dot < 0) {
      points = bkReverseLoopPreserveStart(points);
      normal = bkVScale(normal, -1);
    }
    const proj = bkProjectLoop3D(points, normal);
    const area2 = bkCheckClosed2D(proj.projected, "INVALID_SECTIONS", "sections[" + si + "]");
    if (area2 <= BK_GEOMETRY_EPSILON) {
      throw bkFail("INVALID_SECTIONS", "sections[" + si + "] projects to a non-positive loop",
        "Check section point order and planarity", { section: si });
    }
    oriented.push(points);
  }
  return { sections: oriented, count: oriented.length, section_points: pointCount, axis: axis };
}

function bkLoftGeometry(rawSections) {
  const prep = bkPrepareLoft(rawSections);
  const sections = prep.sections;
  const n = prep.section_points;
  const k = sections.length;
  const geo = bkNewGeo();
  const bases = [];
  for (let si = 0; si < k; si++) {
    const base = geo.vertices.length;
    bases.push(base);
    for (let j = 0; j < n; j++) {
      const p = sections[si][j];
      geo.vertices.push([bkClean(p[0]), bkClean(p[1]), bkClean(p[2])]);
    }
  }
  for (let si = 0; si < k - 1; si++) {
    const aBase = bases[si];
    const bBase = bases[si + 1];
    for (let j = 0; j < n; j++) {
      const j1 = (j + 1) % n;
      geo.faces.push([aBase + j, aBase + j1, bBase + j1, bBase + j]);
      geo.faceMaterials.push(0);
    }
  }
  function addCap(si, reverse) {
    const pts = sections[si];
    const normal = bkLoopNormal3D(pts);
    const proj = bkProjectLoop3D(pts, normal);
    const area2 = bkCheckClosed2D(proj.projected, "INVALID_SECTIONS", "sections[" + si + "]");
    if (area2 <= BK_GEOMETRY_EPSILON) {
      throw bkFail("INVALID_SECTIONS", "sections[" + si + "] projects to a non-positive cap loop",
        "Check section point order and planarity", { section: si });
    }
    const triangles = bkTriangulatePolygon2D(proj.projected);
    const base = bases[si];
    for (let t = 0; t < triangles.length; t++) {
      const tri = triangles[t];
      if (reverse) geo.faces.push([base + tri[0], base + tri[2], base + tri[1]]);
      else geo.faces.push([base + tri[0], base + tri[1], base + tri[2]]);
      geo.faceMaterials.push(0);
    }
  }
  addCap(0, true);
  addCap(k - 1, false);
  bkValidateMeshPrecision(geo);
  return geo;
}

function bkPrepareCurveMesh(rawCurves, options) {
  const opts = options === null || options === undefined ? {} : options;
  const closed = opts.closed === true;
  if (opts.closed !== undefined && opts.closed !== null && typeof opts.closed !== "boolean") {
    throw bkFail("INVALID_OPTION", "closed must be a boolean (got " + JSON.stringify(opts.closed) + ")",
      "Pass true for closed curves that return to their first point, otherwise false");
  }
  if (!bkIsFiniteNumber(opts.radius) || opts.radius <= 0) {
    throw bkFail("INVALID_OPTION", "radius must be a positive finite number in metres (got " + String(opts.radius) + ")",
      "Pass the tube radius in metres, for example 0.01");
  }
  const radius = bkClean(opts.radius);
  if (!(bkFloat32(radius) > 0)) {
    throw bkFail("INVALID_OPTION", "radius " + radius + " is too small for float32 mesh precision",
      "Use a larger radius in metres");
  }
  const rawSides = opts.sides === undefined || opts.sides === null ? BK_DEFAULT_TUBE_SIDES : opts.sides;
  if (!bkIsFiniteNumber(rawSides) || !Number.isInteger(rawSides)) {
    throw bkFail("INVALID_OPTION", "sides must be an integer from " + BK_MIN_TUBE_SIDES + " to " + BK_MAX_TUBE_SIDES + " (got " + String(rawSides) + ")",
      "Use 12 sides for round cables or fewer for faceted tubes");
  }
  if (rawSides < BK_MIN_TUBE_SIDES || rawSides > BK_MAX_TUBE_SIDES) {
    throw bkFail("INVALID_OPTION", "sides must be between " + BK_MIN_TUBE_SIDES + " and " + BK_MAX_TUBE_SIDES + " (got " + rawSides + ")",
      "Use 12 sides for round cables or fewer for faceted tubes");
  }
  if (!Array.isArray(rawCurves)) {
    throw bkFail("INVALID_OPTION", "curves must be an array of 3D paths",
      "Pass curves as [[[x,y,z], ...], ...] in metres");
  }
  if (rawCurves.length < 1 || rawCurves.length > BK_MAX_CURVES) {
    throw bkFail("INVALID_OPTION", "curves must contain 1 to " + BK_MAX_CURVES + " paths (got " + rawCurves.length + ")",
      "Pass at least one 3D polyline in metres");
  }
  const curves = [];
  for (let i = 0; i < rawCurves.length; i++) {
    curves.push(bkValidatePath3D(rawCurves[i], closed, "INVALID_PATH", "curves[" + i + "]"));
  }
  return { curves: curves, radius: radius, sides: rawSides, closed: closed };
}

function bkAppendGeometry(dst, src) {
  const offset = dst.vertices.length;
  for (let i = 0; i < src.vertices.length; i++) {
    const v = src.vertices[i];
    dst.vertices.push([v[0], v[1], v[2]]);
  }
  for (let i = 0; i < src.faces.length; i++) {
    const face = src.faces[i];
    const copy = [];
    for (let k = 0; k < face.length; k++) copy.push(face[k] + offset);
    dst.faces.push(copy);
    dst.faceMaterials.push(src.faceMaterials[i]);
  }
}

function bkCurveMeshGeometry(rawCurves, options) {
  const prep = bkPrepareCurveMesh(rawCurves, options);
  const profile = [];
  for (let j = 0; j < prep.sides; j++) {
    const angle = 2 * Math.PI * j / prep.sides;
    profile.push([bkClean(prep.radius * Math.cos(angle)), bkClean(prep.radius * Math.sin(angle))]);
  }
  const merged = bkNewGeo();
  for (let i = 0; i < prep.curves.length; i++) {
    const tube = bkBuildSweepGeometry(profile, prep.curves[i], prep.closed);
    bkAppendGeometry(merged, tube);
  }
  bkValidateMeshPrecision(merged);
  return merged;
}

function bkPathLength3D(points, closed) {
  let total = 0;
  const segments = closed ? points.length : points.length - 1;
  for (let i = 0; i < segments; i++) {
    total += bkVLen(bkVSub(points[(i + 1) % points.length], points[i]));
  }
  return total;
}

// --- END pure geometry kernel ---

const BK_OPERATIONS = ["revolve", "rounded_box", "extrude", "sweep", "loft", "curve_mesh"];
const BK_COMMON_KEYS = ["op", "part", "label", "location"];
const BK_OP_KEYS = {
  revolve: ["profile", "closed", "segments"],
  rounded_box: ["size", "radius", "segments"],
  extrude: ["profile", "height"],
  sweep: ["profile", "path", "closed"],
  loft: ["sections"],
  curve_mesh: ["curves", "radius", "sides", "closed"]
};

function bkIsObject(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

// ---------------------------------------------------------------------------
// Parameter validation and planning
// ---------------------------------------------------------------------------

function bkValidPartKey(value) {
  if (typeof value !== "string" || value.length < 1 || value.length > 64) return false;
  const code = (i) => value.charCodeAt(i);
  const first = code(0);
  const firstOk = (first >= 48 && first <= 57) || (first >= 65 && first <= 90) || (first >= 97 && first <= 122);
  if (!firstOk) return false;
  for (let i = 1; i < value.length; i++) {
    const c = code(i);
    const ok = (c >= 48 && c <= 57) || (c >= 65 && c <= 90) || (c >= 97 && c <= 122) ||
      c === 46 || c === 95 || c === 45;
    if (!ok) return false;
  }
  return true;
}

function bkResolveBoolean(source, key, fallback, hint) {
  if (source[key] === undefined || source[key] === null) return fallback;
  if (typeof source[key] !== "boolean") {
    throw bkFail("INVALID_OPTION", key + " must be a boolean (got " + JSON.stringify(source[key]) + ")", hint);
  }
  return source[key];
}

function bkResolveCommon(source, op) {
  const part = source.part;
  if (part === undefined || part === null) {
    throw bkFail("INVALID_PARAMS", "part is required",
      "Pass a stable part key such as \"vase\" or \"pulley.body\"");
  }
  if (!bkValidPartKey(part)) {
    throw bkFail("INVALID_OPTION",
      "part must match [A-Za-z0-9][A-Za-z0-9._-]{0,63} (got " + JSON.stringify(part) + ")",
      "Use letters, digits, '.', '_' or '-', starting with a letter or digit, up to 64 characters");
  }
  let label = part;
  if (source.label !== undefined && source.label !== null) {
    if (typeof source.label !== "string") {
      throw bkFail("INVALID_OPTION", "label must be a string (got " + JSON.stringify(source.label) + ")",
        "Pass a short display label or omit it to use the part key");
    }
    if (source.label.length < 1 || source.label.length > 120) {
      throw bkFail("INVALID_OPTION", "label must be 1 to 120 characters (got " + source.label.length + ")",
        "Pass a short display label or omit it to use the part key");
    }
    label = source.label;
  }
  let location = [0, 0, 0];
  if (source.location !== undefined && source.location !== null) {
    const rawLocation = source.location;
    if (!Array.isArray(rawLocation) || rawLocation.length !== 3 ||
        !bkIsFiniteNumber(rawLocation[0]) || !bkIsFiniteNumber(rawLocation[1]) || !bkIsFiniteNumber(rawLocation[2])) {
      throw bkFail("INVALID_OPTION", "location must be a finite [x,y,z] vector in metres (got " + String(rawLocation) + ")",
        "Pass three finite numbers such as [0, 0, 0]");
    }
    location = [bkClean(rawLocation[0]), bkClean(rawLocation[1]), bkClean(rawLocation[2])];
  }
  return { op: op, part: part, label: label, location: location };
}

function bkResolveRevolve(source, base) {
  const closed = bkResolveBoolean(source, "closed", false,
    "Pass true for a closed profile loop that stays off the axis, otherwise false");
  let segments = BK_DEFAULT_SEGMENTS;
  if (source.segments !== undefined && source.segments !== null) segments = bkValidateSegments(source.segments);
  if (source.profile === undefined || source.profile === null) {
    throw bkFail("INVALID_PARAMS", "profile is required", "Pass profile as [[r,z], ...] in metres");
  }
  const normalized = bkValidateProfile(source.profile, closed);
  return {
    op: "revolve",
    part: base.part,
    label: base.label,
    profile: normalized.points,
    closed: closed,
    segments: segments,
    location: base.location
  };
}

function bkResolveRoundedBox(source, base) {
  if (source.size === undefined || source.size === null) {
    throw bkFail("INVALID_PARAMS", "size is required", "Pass size as [x,y,z] full extents in metres");
  }
  const prep = bkPrepareRoundedBox(source.size, { radius: source.radius, segments: source.segments });
  return {
    op: "rounded_box",
    part: base.part,
    label: base.label,
    size: prep.size,
    radius: prep.radius,
    segments: prep.segments,
    location: base.location
  };
}

function bkResolveExtrude(source, base) {
  if (source.profile === undefined || source.profile === null) {
    throw bkFail("INVALID_PARAMS", "profile is required", "Pass profile as [[x,y], ...] in metres");
  }
  if (source.height === undefined || source.height === null) {
    throw bkFail("INVALID_PARAMS", "height is required", "Pass the extrusion height along +Z in metres");
  }
  if (!bkIsFiniteNumber(source.height) || source.height <= 0) {
    throw bkFail("INVALID_OPTION", "height must be a positive finite number in metres (got " + String(source.height) + ")",
      "Pass the extrusion height along +Z in metres");
  }
  const height = bkClean(source.height);
  if (!(bkFloat32(height) > 0)) {
    throw bkFail("INVALID_OPTION", "height " + height + " is too small for float32 mesh precision",
      "Use a larger extrusion height in metres");
  }
  const prof = bkValidatePolygon2D(source.profile, "profile", "INVALID_PROFILE");
  return {
    op: "extrude",
    part: base.part,
    label: base.label,
    profile: prof.points,
    height: height,
    location: base.location
  };
}

function bkResolveSweep(source, base) {
  const closed = bkResolveBoolean(source, "closed", false,
    "Pass true only when the path loop closes on itself");
  if (source.profile === undefined || source.profile === null) {
    throw bkFail("INVALID_PARAMS", "profile is required", "Pass a closed 2D cross-section profile [[u,v], ...] in metres");
  }
  if (source.path === undefined || source.path === null) {
    throw bkFail("INVALID_PARAMS", "path is required", "Pass path as [[x,y,z], ...] in metres");
  }
  const prof = bkValidatePolygon2D(source.profile, "profile", "INVALID_PROFILE");
  const path = bkValidatePath3D(source.path, closed, "INVALID_PATH", "path");
  return {
    op: "sweep",
    part: base.part,
    label: base.label,
    profile: prof.points,
    path: path,
    closed: closed,
    location: base.location
  };
}

function bkResolveLoft(source, base) {
  if (source.sections === undefined || source.sections === null) {
    throw bkFail("INVALID_PARAMS", "sections is required", "Pass at least two closed 3D loops with the same point count");
  }
  const prep = bkPrepareLoft(source.sections);
  return {
    op: "loft",
    part: base.part,
    label: base.label,
    sections: prep.sections,
    location: base.location
  };
}

function bkResolveCurveMesh(source, base) {
  if (source.curves === undefined || source.curves === null) {
    throw bkFail("INVALID_PARAMS", "curves is required", "Pass curves as [[[x,y,z], ...], ...] in metres");
  }
  if (source.radius === undefined || source.radius === null) {
    throw bkFail("INVALID_PARAMS", "radius is required", "Pass the tube radius in metres");
  }
  const prep = bkPrepareCurveMesh(source.curves, {
    radius: source.radius,
    sides: source.sides,
    closed: source.closed
  });
  return {
    op: "curve_mesh",
    part: base.part,
    label: base.label,
    curves: prep.curves,
    radius: prep.radius,
    sides: prep.sides,
    closed: prep.closed,
    location: base.location
  };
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
    throw bkFail("INVALID_PARAMS", "op is required; supported: " + BK_OPERATIONS.join(", "),
      "Pass op as one of: " + BK_OPERATIONS.join(", "));
  }
  if (typeof opRaw !== "string") {
    throw bkFail("INVALID_OPTION", "op must be a string (got " + JSON.stringify(opRaw) + ")",
      "Pass op as one of: " + BK_OPERATIONS.join(", "));
  }
  if (BK_OPERATIONS.indexOf(opRaw) === -1) {
    throw bkFail("UNSUPPORTED_OPERATION", "unsupported op '" + opRaw + "'; supported: " + BK_OPERATIONS.join(", "),
      "Use one of: " + BK_OPERATIONS.join(", "));
  }
  const allowed = BK_COMMON_KEYS.concat(BK_OP_KEYS[opRaw]);
  const keys = Object.keys(source);
  for (let i = 0; i < keys.length; i++) {
    const key = keys[i];
    if (allowed.indexOf(key) === -1) {
      throw bkFail("INVALID_PARAMS",
        "unknown parameter '" + key + "'; accepted: " + allowed.join(", "),
        "Remove the unknown key or check docs/geometry.md for " + opRaw + " parameters");
    }
  }
  const base = bkResolveCommon(source, opRaw);
  if (opRaw === "revolve") return bkResolveRevolve(source, base);
  if (opRaw === "rounded_box") return bkResolveRoundedBox(source, base);
  if (opRaw === "extrude") return bkResolveExtrude(source, base);
  if (opRaw === "sweep") return bkResolveSweep(source, base);
  if (opRaw === "loft") return bkResolveLoft(source, base);
  return bkResolveCurveMesh(source, base);
}

function bkExistingBkId(datablock) {
  if (!datablock || typeof datablock.keys !== "function") return null;
  let keys;
  try {
    keys = datablock.keys();
  } catch (e) {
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

function bkBuildOpGeometry(p) {
  if (p.op === "revolve") return bkRevolveGeometry(p.profile, { closed: p.closed, segments: p.segments });
  if (p.op === "rounded_box") return bkRoundedBoxGeometry(p.size, { radius: p.radius, segments: p.segments });
  if (p.op === "extrude") return bkExtrudeGeometry(p.profile, { height: p.height });
  if (p.op === "sweep") return bkSweepGeometry(p.profile, p.path, { closed: p.closed });
  if (p.op === "loft") return bkLoftGeometry(p.sections);
  if (p.op === "curve_mesh") return bkCurveMeshGeometry(p.curves, { radius: p.radius, sides: p.sides, closed: p.closed });
  throw bkFail("UNSUPPORTED_OPERATION", "unsupported op '" + p.op + "'", "Use one of: " + BK_OPERATIONS.join(", "));
}

function bkDerivedForPlan(p, geo, localBounds, bounds) {
  const derived = {
    bounds: bounds,
    dimensions: localBounds.size,
    vertices: geo.vertices.length,
    faces: geo.faces.length,
    triangles: bkGeometryTriangles(geo)
  };
  if (p.op === "revolve") {
    let maxRadius = 0;
    let minZ = Infinity;
    let maxZ = -Infinity;
    for (let i = 0; i < p.profile.length; i++) {
      const pt = p.profile[i];
      if (pt[0] > maxRadius) maxRadius = pt[0];
      if (pt[1] < minZ) minZ = pt[1];
      if (pt[1] > maxZ) maxZ = pt[1];
    }
    derived.max_radius = maxRadius;
    derived.height = maxZ - minZ;
    derived.profile_points = p.profile.length;
    derived.profile_closed = p.closed;
    derived.segments = p.segments;
  } else if (p.op === "rounded_box") {
    derived.size = [p.size[0], p.size[1], p.size[2]];
    derived.radius = p.radius;
    derived.segments = p.segments;
  } else if (p.op === "extrude") {
    derived.profile_points = p.profile.length;
    derived.height = p.height;
  } else if (p.op === "sweep") {
    derived.profile_points = p.profile.length;
    derived.path_points = p.path.length;
    derived.closed = p.closed;
    derived.path_length = bkPathLength3D(p.path, p.closed);
  } else if (p.op === "loft") {
    derived.sections = p.sections.length;
    derived.section_points = p.sections[0].length;
  } else if (p.op === "curve_mesh") {
    derived.curves = p.curves.length;
    derived.sides = p.sides;
    derived.radius = p.radius;
    derived.closed = p.closed;
  }
  return derived;
}

function bkPlanGeometry(rawParams) {
  const p = bkResolveParams(rawParams);
  const geo = bkBuildOpGeometry(p);
  const collectionName = "BK_Geometry_" + p.part;
  const rootName = "BK_Geometry_" + p.part + "_Root";
  const objectName = "BK_Geometry_" + p.part;
  const meshName = "BK_Geometry_" + p.part + "_Mesh";
  const ids = {
    collection: BK_ID_BASE + "/collection/" + p.part,
    root: BK_ID_BASE + "/root/" + p.part,
    object: BK_ID_BASE + "/object/" + p.part,
    mesh: BK_ID_BASE + "/mesh/" + p.part
  };
  const localBounds = bkGeometryBounds(geo);
  const loc = p.location;
  const bounds = {
    min: [
      bkClean(localBounds.min[0] + loc[0]),
      bkClean(localBounds.min[1] + loc[1]),
      bkClean(localBounds.min[2] + loc[2])
    ],
    max: [
      bkClean(localBounds.max[0] + loc[0]),
      bkClean(localBounds.max[1] + loc[1]),
      bkClean(localBounds.max[2] + loc[2])
    ],
    size: localBounds.size
  };
  return {
    params: p,
    geo: geo,
    names: { collection: collectionName, root: rootName, object: objectName, mesh: meshName },
    ids: ids,
    bounds: bounds,
    derived: bkDerivedForPlan(p, geo, localBounds, bounds)
  };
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
  return {
    objects: [plan.names.root, plan.names.object],
    meshes: [plan.names.mesh],
    materials: [],
    collections: [plan.names.collection],
    ids: [plan.ids.collection, plan.ids.root, plan.ids.object, plan.ids.mesh]
  };
}

function bkPreflightPlansInternal(plansRaw) {
  if (!Array.isArray(plansRaw)) {
    throw bkFail("INVALID_PARAMS", "plans must be an array of geometry plan parameter objects",
      "Pass an array where each entry is an op params object");
  }
  if (plansRaw.length < 1) {
    throw bkFail("INVALID_PARAMS", "plans must contain at least one geometry plan",
      "Pass at least one op params object");
  }
  const plans = [];
  for (let i = 0; i < plansRaw.length; i++) {
    try {
      plans.push(bkPlanGeometry(plansRaw[i]));
    } catch (err) {
      if (err && err.bkGeometry) err.bkPlanIndex = i;
      throw err;
    }
  }
  const occ = bkSceneOccupancy();
  const claimed = {
    objects: new Map(),
    meshes: new Map(),
    materials: new Map(),
    collections: new Map(),
    ids: new Map()
  };
  const groups = [
    ["objects", "object"],
    ["meshes", "mesh"],
    ["materials", "material"],
    ["collections", "collection"]
  ];
  const problems = [];
  const seenProblems = new Set();
  let plannedConflict = false;
  function addProblem(text) {
    if (!seenProblems.has(text)) {
      seenProblems.add(text);
      problems.push(text);
    }
  }
  for (let pi = 0; pi < plans.length; pi++) {
    const plan = plans[pi];
    const part = plan.params.part;
    const claims = bkPlanClaimGroups(plan);
    for (let g = 0; g < groups.length; g++) {
      const group = groups[g][0];
      const label = groups[g][1];
      for (let n = 0; n < claims[group].length; n++) {
        const name = claims[group][n];
        if (occ[group].has(name)) addProblem(label + " '" + name + "'");
        if (claimed[group].has(name)) {
          const prev = claimed[group].get(name);
          plannedConflict = true;
          addProblem(label + " '" + name + "' is claimed by both '" + prev + "' and '" + part + "'");
        } else {
          claimed[group].set(name, part);
        }
      }
    }
    for (let idIndex = 0; idIndex < claims.ids.length; idIndex++) {
      const id = claims.ids[idIndex];
      if (occ.ids.has(id)) addProblem("bk_id '" + id + "'");
      if (claimed.ids.has(id)) {
        const prev = claimed.ids.get(id);
        plannedConflict = true;
        addProblem("bk_id '" + id + "' is claimed by both '" + prev + "' and '" + part + "'");
      } else {
        claimed.ids.set(id, part);
      }
    }
  }
  if (problems.length > 0) {
    const prefix = plannedConflict
      ? "refusing collision with existing Blender data or planned parts: "
      : "refusing collision with existing Blender data: ";
    throw bkFail("COLLISION", prefix + problems.join("; "),
      "Choose a different part key or build in a clean scene", { problems: problems });
  }
  return plans;
}

function bkPreflightGeometry(plansRaw) {
  try {
    const plans = bkPreflightPlansInternal(plansRaw);
    return { ok: true, changed: false, count: plans.length, plans: plans };
  } catch (err) {
    if (err && err.bkGeometry) return bkFailure(err);
    throw err;
  }
}

// ---------------------------------------------------------------------------
// Baku scene commit
// ---------------------------------------------------------------------------

function bkSceneScale() {
  const unitSettings = C.scene.unit_settings;
  if (
    unitSettings !== null &&
    unitSettings !== undefined &&
    unitSettings.system === "METRIC" &&
    bkIsFiniteNumber(unitSettings.scale_length) &&
    unitSettings.scale_length > 0
  ) {
    return unitSettings.scale_length;
  }
  return 1;
}

function bkAttachGeometryObject(spec, collection, root) {
  const mesh = D.meshes.new(spec.names.mesh);
  mesh.from_pydata(spec.geo.vertices, [], spec.geo.faces);
  if (spec.geo.faceMaterials.length !== spec.geo.faces.length) {
    throw bkFail("INTERNAL_ERROR", "mesh material count mismatch", "Report this as a geometry.js bug");
  }
  mesh.shade_smooth();
  mesh.update();
  mesh["bk_id"] = spec.ids.mesh;
  mesh["bk_label"] = spec.params.label + " Mesh";
  mesh["bk_object_id"] = spec.ids.object;

  const ob = D.objects.new(spec.names.object, mesh);
  collection.objects.link(ob);
  ob.parent = root;
  ob.location = spec.params.location;
  ob["bk_id"] = spec.ids.object;
  ob["bk_label"] = spec.params.label;
  ob["bk_role"] = "geometry." + spec.params.op;
  ob["bk_part"] = spec.params.part;
  ob["bk_operation"] = spec.params.op;
  return ob;
}

function bkCommitGeometryPlan(plan) {
  if (!plan || !plan.params || !plan.geo || !plan.names || !plan.ids) {
    throw bkFail("INTERNAL_ERROR", "bkCommitGeometryPlan requires a plan from bkPlanGeometry or bkPreflightGeometry",
      "Report this as a geometry.js bug");
  }
  const occ = bkSceneOccupancy();
  const claims = bkPlanClaimGroups(plan);
  const groups = [
    ["objects", "object"],
    ["meshes", "mesh"],
    ["materials", "material"],
    ["collections", "collection"]
  ];
  const problems = [];
  for (let g = 0; g < groups.length; g++) {
    const group = groups[g][0];
    const label = groups[g][1];
    for (let n = 0; n < claims[group].length; n++) {
      const name = claims[group][n];
      if (occ[group].has(name)) problems.push(label + " '" + name + "'");
    }
  }
  for (let i = 0; i < claims.ids.length; i++) {
    if (occ.ids.has(claims.ids[i])) problems.push("bk_id '" + claims.ids[i] + "'");
  }
  if (problems.length > 0) {
    throw bkFail("COLLISION",
      "refusing collision with existing Blender data: " + problems.join("; "),
      "Choose a different part key or build in a clean scene",
      { problems: problems });
  }

  const p = plan.params;
  const worldScale = bkSceneScale();
  const rootScale = 1 / worldScale;
  const collection = D.collections.new(plan.names.collection);
  collection["bk_id"] = plan.ids.collection;
  collection["bk_label"] = p.label + " Collection";
  collection["bk_part"] = p.part;
  C.scene.collection.children.link(collection);

  const root = D.objects.new(plan.names.root, null);
  collection.objects.link(root);
  root.empty_display_type = "PLAIN_AXES";
  root.empty_display_size = 0.08;
  root.location = [0, 0, 0];
  root.scale = [rootScale, rootScale, rootScale];
  root["bk_id"] = plan.ids.root;
  root["bk_label"] = p.label;
  root["bk_role"] = "root";
  root["bk_kind"] = "geometry";
  root["bk_operation"] = p.op;
  root["bk_part"] = p.part;
  root["bk_generator"] = BK_GENERATOR;
  root["bk_schema"] = BK_SCHEMA;
  root["bk_units"] = "meters";
  root["bk_up_axis"] = "Z";
  root["bk_width_axis"] = "X";
  root["bk_front_axis"] = "-Y";
  root["bk_params"] = JSON.stringify(p);
  root["bk_param_op"] = p.op;
  root["bk_param_part"] = p.part;
  const scalarKeys = ["closed", "segments", "sides", "radius", "height"];
  for (let i = 0; i < scalarKeys.length; i++) {
    const key = scalarKeys[i];
    if (typeof p[key] === "boolean" || bkIsFiniteNumber(p[key])) root["bk_param_" + key] = p[key];
  }

  bkAttachGeometryObject(plan, collection, root);
  C.view_layer.update();

  return {
    ok: true,
    changed: true,
    generator: BK_GENERATOR,
    schema: BK_SCHEMA,
    operation: p.op,
    params: p,
    units: "meters",
    axes: { up: "Z", width: "X", front: "-Y" },
    derived: plan.derived,
    collection: plan.names.collection,
    roots: [plan.names.root],
    objects: [
      {
        name: plan.names.root,
        bk_id: plan.ids.root,
        label: p.label,
        role: "root",
        type: "EMPTY",
        parent: null,
        materials: [],
        vertices: 0,
        faces: 0
      },
      {
        name: plan.names.object,
        bk_id: plan.ids.object,
        label: p.label,
        role: "geometry." + p.op,
        type: "MESH",
        parent: plan.names.root,
        materials: [],
        vertices: plan.geo.vertices.length,
        faces: plan.geo.faces.length
      }
    ],
    counts: {
      objects: 2,
      meshes: 1,
      materials: 0
    }
  };
}

function bkFailure(err) {
  const out = {
    ok: false,
    changed: false,
    error: {
      code: err.bkCode || "INTERNAL_ERROR",
      message: err.bkMessage || String(err.message || err),
      hint: err.bkHint || "Check docs/geometry.md for geometry parameters"
    }
  };
  let details = err.bkDetails;
  if (err.bkPlanIndex !== undefined) {
    if (details && typeof details === "object" && !Array.isArray(details)) {
      const copy = {};
      const keys = Object.keys(details);
      for (let i = 0; i < keys.length; i++) copy[keys[i]] = details[keys[i]];
      if (copy.plan_index === undefined) copy.plan_index = err.bkPlanIndex;
      details = copy;
    } else {
      details = { plan_index: err.bkPlanIndex };
    }
  }
  if (details !== undefined) out.error.details = details;
  return out;
}

function bkRunGeometry(rawParams) {
  const preflight = bkPreflightGeometry([rawParams]);
  if (!preflight.ok) return preflight;
  return bkCommitGeometryPlan(preflight.plans[0]);
}

function bkRunGeometryBatch(plansRaw) {
  const preflight = bkPreflightGeometry(plansRaw);
  if (!preflight.ok) return preflight;
  const results = [];
  for (let i = 0; i < preflight.plans.length; i++) {
    results.push(bkCommitGeometryPlan(preflight.plans[i]));
  }
  const objects = [];
  const roots = [];
  const collections = [];
  const counts = { operations: results.length, objects: 0, meshes: 0, materials: 0 };
  for (let i = 0; i < results.length; i++) {
    const result = results[i];
    for (let j = 0; j < result.objects.length; j++) objects.push(result.objects[j]);
    for (let j = 0; j < result.roots.length; j++) roots.push(result.roots[j]);
    collections.push(result.collection);
    counts.objects += result.counts.objects;
    counts.meshes += result.counts.meshes;
    counts.materials += result.counts.materials;
  }
  return {
    ok: true,
    changed: true,
    generator: BK_GENERATOR,
    schema: BK_SCHEMA,
    operation: "batch",
    results: results,
    objects: objects,
    roots: roots,
    collections: collections,
    counts: counts
  };
}

return bkRunGeometry(params);
