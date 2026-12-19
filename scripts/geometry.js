"use strict";

// Baku Kit geometry generators (Baku Psychoscript, run with ba script.run).
//
// Prototype scope: op "revolve" only. See docs/geometry.md for the contract.
//
// Units and axes
//   metres, +Z up, +X width, front toward -Y. A revolve spins its [r,z] profile
//   around the local +Z axis at X=Y=0.
//
// Parameters (JSON object in the global `params`)
//   op        string   "revolve" (required)
//   part      string   stable key [A-Za-z0-9][A-Za-z0-9._-]{0,63} (required)
//   label     string   1..120 characters, default part
//   profile   array    [[r,z],...] metres, 2..512 points open, 3..512 closed
//                      r >= 0; open profiles start and end at r=0 with interior r > 0;
//                      closed loops stay off the axis (r > 0)
//   closed    boolean  default false
//   segments  integer  3..256 radial segments, default 64
//   location  [x,y,z]  metres, default [0,0,0]
//
// Result convention
//   Success: {ok:true, changed:true, generator, schema, operation, params, units,
//             axes, derived, collection, roots, objects, counts}. `params` is fully
//             resolved with defaults and a counter-clockwise normalized profile.
//   Failure: {ok:false, changed:false, error:{code, message, hint, details?}}.
//   All validation, geometry building and collision checks finish before the scene
//   is mutated. An unexpected Baku error during commit throws so script.run's atomic
//   rollback removes any partial datablocks.
//
// Stable IDs: baku-kit/geometry/v1/{collection,root,object,mesh}/<part>.
// Names: BK_Geometry_<part> (collection and object),
//        BK_Geometry_<part>_Root (root empty), BK_Geometry_<part>_Mesh (mesh).

const BK_GENERATOR = "baku-kit/geometry";
const BK_SCHEMA = 1;
const BK_ID_BASE = "baku-kit/geometry/v1";

const BK_PARAM_NAMES = ["op", "part", "label", "profile", "closed", "segments", "location"];

// ---------------------------------------------------------------------------
// --- BEGIN pure geometry kernel (no Baku globals; reusable by codegen) ---
// ---------------------------------------------------------------------------

const BK_DEFAULT_SEGMENTS = 64;
const BK_MIN_SEGMENTS = 3;
const BK_MAX_SEGMENTS = 256;
const BK_MAX_PROFILE_POINTS = 512;
const BK_AXIS_EPSILON = 1e-9;
const BK_GEOMETRY_EPSILON = 1e-12;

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
      "profile must contain at least " + minPoints + " points for a " + (closed ? "closed" : "open") + " revolve (got " + rawProfile.length + ")",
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

// --- END pure geometry kernel ---

const BK_DEFAULTS = {
  op: "revolve",
  closed: false,
  segments: BK_DEFAULT_SEGMENTS,
  location: [0, 0, 0]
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

function bkResolveParams(raw) {
  let source = raw;
  if (source === null || source === undefined) source = {};
  if (!bkIsObject(source)) {
    throw bkFail("INVALID_PARAMS", "params must be a JSON object",
      "Pass op, part and profile in the params object");
  }
  const keys = Object.keys(source);
  for (let i = 0; i < keys.length; i++) {
    const key = keys[i];
    if (BK_PARAM_NAMES.indexOf(key) === -1) {
      throw bkFail("INVALID_PARAMS",
        "unknown parameter '" + key + "'; accepted: " + BK_PARAM_NAMES.join(", "),
        "Remove the unknown key or check docs/geometry.md for the revolve schema");
    }
  }

  const opRaw = source.op;
  if (opRaw === undefined || opRaw === null) {
    throw bkFail("INVALID_PARAMS", "op is required; supported: revolve",
      "Pass op: \"revolve\"");
  }
  if (typeof opRaw !== "string") {
    throw bkFail("INVALID_OPTION", "op must be a string (got " + JSON.stringify(opRaw) + ")",
      "Pass op: \"revolve\"");
  }
  if (opRaw !== "revolve") {
    throw bkFail("UNSUPPORTED_OPERATION", "unsupported op '" + opRaw + "'; supported: revolve",
      "Only the revolve prototype is implemented in this phase sample");
  }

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

  let closed = BK_DEFAULTS.closed;
  if (source.closed !== undefined && source.closed !== null) {
    if (typeof source.closed !== "boolean") {
      throw bkFail("INVALID_OPTION", "closed must be a boolean (got " + JSON.stringify(source.closed) + ")",
        "Pass true for a closed profile loop that stays off the axis, otherwise false");
    }
    closed = source.closed;
  }

  let segments = BK_DEFAULTS.segments;
  if (source.segments !== undefined && source.segments !== null) {
    segments = bkValidateSegments(source.segments);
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

  if (source.profile === undefined || source.profile === null) {
    throw bkFail("INVALID_PARAMS", "profile is required",
      "Pass profile as [[r,z], ...] in metres");
  }
  const normalized = bkValidateProfile(source.profile, closed);
  return {
    op: "revolve",
    part: part,
    label: label,
    profile: normalized.points,
    closed: closed,
    segments: segments,
    location: location
  };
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

function bkScanExistingIds(intoSet, collection) {
  for (const item of collection.values()) {
    const id = bkExistingBkId(item);
    if (id !== null) intoSet.add(id);
  }
}

function bkPlanRevolve(rawParams) {
  const p = bkResolveParams(rawParams);
  const geo = bkRevolveGeometry(p.profile, { closed: p.closed, segments: p.segments });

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

  const problems = [];
  if (D.objects.get(rootName) !== null) problems.push("object '" + rootName + "'");
  if (D.objects.get(objectName) !== null) problems.push("object '" + objectName + "'");
  if (D.meshes.get(meshName) !== null) problems.push("mesh '" + meshName + "'");
  if (D.collections.get(collectionName) !== null) problems.push("collection '" + collectionName + "'");
  const existing = new Set();
  bkScanExistingIds(existing, D.objects);
  bkScanExistingIds(existing, D.meshes);
  bkScanExistingIds(existing, D.materials);
  bkScanExistingIds(existing, D.collections);
  for (const id of [ids.collection, ids.root, ids.object, ids.mesh]) {
    if (existing.has(id)) problems.push("bk_id '" + id + "'");
  }
  if (problems.length > 0) {
    throw bkFail("COLLISION",
      "refusing collision with existing Blender data: " + problems.join("; "),
      "Choose a different part key or build in a clean scene",
      { problems: problems });
  }

  const localBounds = bkGeometryBounds(geo);
  const loc = p.location;
  const bounds = {
    min: [localBounds.min[0] + loc[0], localBounds.min[1] + loc[1], localBounds.min[2] + loc[2]],
    max: [localBounds.max[0] + loc[0], localBounds.max[1] + loc[1], localBounds.max[2] + loc[2]],
    size: localBounds.size
  };
  bounds.min = bounds.min.map(bkClean);
  bounds.max = bounds.max.map(bkClean);

  let maxRadius = 0;
  let minZ = Infinity;
  let maxZ = -Infinity;
  for (let i = 0; i < p.profile.length; i++) {
    const pt = p.profile[i];
    if (pt[0] > maxRadius) maxRadius = pt[0];
    if (pt[1] < minZ) minZ = pt[1];
    if (pt[1] > maxZ) maxZ = pt[1];
  }

  return {
    params: p,
    geo: geo,
    names: {
      collection: collectionName,
      root: rootName,
      object: objectName,
      mesh: meshName
    },
    ids: ids,
    bounds: bounds,
    derived: {
      bounds: bounds,
      dimensions: localBounds.size,
      max_radius: maxRadius,
      height: maxZ - minZ,
      profile_points: p.profile.length,
      profile_closed: p.closed,
      segments: p.segments,
      vertices: geo.vertices.length,
      faces: geo.faces.length,
      triangles: bkGeometryTriangles(geo)
    }
  };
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
  ob["bk_role"] = "geometry.revolve";
  ob["bk_part"] = spec.params.part;
  ob["bk_operation"] = spec.params.op;
  return ob;
}

function bkCommitRevolve(plan) {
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
  root["bk_param_closed"] = p.closed;
  root["bk_param_segments"] = p.segments;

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
        role: "geometry.revolve",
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
      hint: err.bkHint || "Check docs/geometry.md for the revolve parameter schema"
    }
  };
  if (err.bkDetails !== undefined) out.error.details = err.bkDetails;
  return out;
}

function bkRunGeometry(rawParams) {
  let plan;
  try {
    plan = bkPlanRevolve(rawParams);
  } catch (err) {
    if (err && err.bkGeometry) return bkFailure(err);
    throw err;
  }
  return bkCommitRevolve(plan);
}

return bkRunGeometry(params);
