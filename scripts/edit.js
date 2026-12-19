// Stateless Phase 1/2 selection preview and mesh editing for `ba script.run --params`.
// action: preview | transform | bevel | extrude | mirror | boolean | inset.
// target: nonempty string matched strictly to inspect.js part id (ob["bk_id"] string);
//   numeric ids never match string ids and duplicate string ids are rejected.
// selection (optional for preview/transform/bevel/mirror/inset, required for extrude,
//   omitted or {by:"part"} for boolean):
//   {by:"part"}
//   {by:"region", min:[x,y,z], max:[x,y,z], space?:"world"|"local"}
//   {by:"normal", normal:[x,y,z], min_dot?:number, space?:"world"|"local"}
//   {by:"edge_angle", min_degrees:number}
//   {by:"connectivity", seed:[x,y,z], space?:"world"|"local", max_seed_distance?:number}
//   {by:"material", material:"Slot Name"|slotIndex}
// Coordinates, distances, bounds and locations are metres using inspect.js METRIC
// scale_length conversion; local space uses mesh coordinates times scale_length.
// edge_angle compares mesh-local dihedral angles of two-face edges.
// material matches polygon material_index against object material slots: a nonempty
//   string matches slot material names, an integer matches a nonempty slot index;
//   matching faces bring their vertices and edges, never connected islands.
// transform: translate?[xyz], rotate?{axis:[xyz],angle_deg}, scale?number|[xyz], pivot?[xyz];
//   scale, then rotation about pivot, then translation, all in world metres.
//   No selection or {by:"part"} transforms the whole object (descendants follow);
//   any geometric selector transforms only selected vertices. Object transforms that
//   would need shear in the local basis are rejected without changes.
// bevel: width metres, segments 1..32, affect "edges"|"vertices"; requires a uniform,
//   unsheared world transform so the local offset matches the requested world width.
// extrude: explicit face selection, offset[xyz] metres, scale? > 0.
// mirror: plane{point?[xyz],normal:[xyz]}, duplicate? default true; rejects targets with
//   vertex groups, shape keys, user mesh attributes or custom normals it would discard.
// boolean: operand bk_id string, operation union|difference|intersect (whole parts).
// inset: face selection (default part), thickness > 0 metres, depth? metres default 0,
//   individual? boolean default false; requires a uniform, unsheared world transform
//   so requested thickness and depth are exact world metres.
// Success: {ok:true,action,read_only,changed,target,selection,summary,samples,result?};
// summary holds selected/total counts, world-metre bounds and vertex-centroid location;
// samples.vertices is capped at 8. Errors return {ok:false,changed:false,error:{code,message,hint}}.
// Previews and rejected inputs never mutate the scene or selection state.

const MAX_SAMPLES = 8;
const MAX_SELECTION_DEPTH = 32;
const EPSILON = 1e-9;
const ACTIONS = ["preview", "transform", "bevel", "extrude", "mirror", "boolean", "inset", "save_selection"];
const ALLOWED_KEYS = {
  preview: ["action", "target", "selection"],
  transform: ["action", "target", "selection", "translate", "rotate", "scale", "pivot"],
  bevel: ["action", "target", "selection", "width", "segments", "affect"],
  extrude: ["action", "target", "selection", "offset", "scale"],
  mirror: ["action", "target", "selection", "plane", "duplicate"],
  boolean: ["action", "target", "selection", "operand", "operation"],
  inset: ["action", "target", "selection", "thickness", "depth", "individual"],
  save_selection: ["action", "target", "name", "selection"],
};

const clean = (value) => (value === 0 ? 0 : value);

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

const isObj = (value) => value !== null && typeof value === "object" && !Array.isArray(value);
const isNum = (value) => typeof value === "number" && Number.isFinite(value);
const isVec3 = (value) =>
  Array.isArray(value) && value.length === 3 && isNum(value[0]) && isNum(value[1]) && isNum(value[2]);
const copyVec3 = (value) => [clean(value[0]), clean(value[1]), clean(value[2])];

function fail(action, code, message, hint, details, target) {
  const out = {
    ok: false,
    action: typeof action === "string" ? action : null,
    read_only: action === "preview",
    changed: false,
    error: { code, message, hint },
  };
  if (details !== undefined) out.error.details = details;
  if (target !== undefined) out.target = target;
  return out;
}

function targetInfo(ob) {
  return {
    id: idValue(ob["bk_id"]),
    label: labelValue(ob, ob["bk_label"]),
    name: ob.name,
    type: ob.type,
  };
}

function unitScale() {
  const unitSettings = C.scene.unit_settings;
  if (
    unitSettings !== null &&
    unitSettings !== undefined &&
    unitSettings.system === "METRIC" &&
    Number.isFinite(unitSettings.scale_length) &&
    unitSettings.scale_length > 0
  ) {
    return unitSettings.scale_length;
  }
  return 1;
}

function sceneObjects() {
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

function resolveTarget(objects, rawId, field) {
  if (typeof rawId !== "string" || rawId.length === 0) {
    return {
      error: {
        code: "INVALID_TARGET",
        message: field + " must be a nonempty string bk_id",
        hint: "Set a nonempty string custom property bk_id on the target and pass that string as " + field,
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
        hint: "Use scripts/inspect.js to list part ids; managed ids are nonempty strings on bk_id",
      },
    };
  }
  if (matches.length > 1) {
    const names = matches.slice(0, 8).map((ob) => ob.name).join(", ");
    return {
      error: {
        code: "DUPLICATE_TARGET_ID",
        message: field + " bk_id '" + rawId + "' matches " + matches.length + " parts: " + names,
        hint: "Make bk_id unique before selecting or editing; duplicated single-part matches are rejected",
        details: { names: matches.slice(0, 8).map((ob) => ob.name), count: matches.length },
      },
    };
  }
  const ob = matches[0];
  if (ob.type !== "MESH") {
    return {
      error: {
        code: "TARGET_NOT_MESH",
        message: field + " bk_id '" + rawId + "' names " + ob.type + " '" + ob.name + "', not a mesh",
        hint: "Choose a mesh part id; empties have no editable geometry",
      },
    };
  }
  return { ob: ob };
}

function readMatrixProperty(mw) {
  const m = new Array(16);
  for (let r = 0; r < 4; r++) {
    for (let c = 0; c < 4; c++) m[r * 4 + c] = mw[r][c];
  }
  return m;
}

function readMatrix4(ob) {
  return readMatrixProperty(ob.matrix_world);
}

function zeroScaleAxes(rawM) {
  const cols = [
    [rawM[0], rawM[4], rawM[8]],
    [rawM[1], rawM[5], rawM[9]],
    [rawM[2], rawM[6], rawM[10]],
  ];
  const axes = [];
  for (let i = 0; i < 3; i++) {
    const len = Math.sqrt(cols[i][0] * cols[i][0] + cols[i][1] * cols[i][1] + cols[i][2] * cols[i][2]);
    if (!(len > 1e-12)) axes.push("XYZ"[i]);
  }
  return axes;
}

function faceRegionHasBoundary(g, adjacency, faceIndices) {
  const selected = new Uint8Array(g.nf);
  for (const fi of faceIndices) selected[fi] = 1;
  for (let ei = 0; ei < g.ne; ei++) {
    let count = 0;
    for (const fi of adjacency.edgeFaces[ei]) if (selected[fi]) count++;
    if (count === 1) return true;
  }
  return false;
}

function isTrsLinear(m) {
  const c0 = [m[0], m[4], m[8]];
  const c1 = [m[1], m[5], m[9]];
  const c2 = [m[2], m[6], m[10]];
  const len = (c) => Math.sqrt(c[0] * c[0] + c[1] * c[1] + c[2] * c[2]);
  const l0 = len(c0), l1 = len(c1), l2 = len(c2);
  if (![l0, l1, l2].every((value) => Number.isFinite(value))) return false;
  const tolerance = 1e-5;
  const orthogonal = (a, b, la, lb) => {
    if (la < 1e-12 || lb < 1e-12) return true;
    const dot = (a[0] * b[0] + a[1] * b[1] + a[2] * b[2]) / (la * lb);
    return Math.abs(dot) <= tolerance;
  };
  return orthogonal(c0, c1, l0, l1) && orthogonal(c0, c2, l0, l2) && orthogonal(c1, c2, l1, l2);
}

function matricesNear(a, b) {
  for (let i = 0; i < 16; i++) {
    const scale = Math.max(1, Math.abs(a[i]), Math.abs(b[i]));
    if (Math.abs(a[i] - b[i]) > 1e-5 * scale) return false;
  }
  return true;
}

function worldPointM(m, x, y, z, scale) {
  return [
    scale * (m[0] * x + m[1] * y + m[2] * z + m[3]),
    scale * (m[4] * x + m[5] * y + m[6] * z + m[7]),
    scale * (m[8] * x + m[9] * y + m[10] * z + m[11]),
  ];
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

function nested4(m) {
  return [
    [m[0], m[1], m[2], m[3]],
    [m[4], m[5], m[6], m[7]],
    [m[8], m[9], m[10], m[11]],
    [m[12], m[13], m[14], m[15]],
  ];
}

function translation4(x, y, z) {
  return [1, 0, 0, x, 0, 1, 0, y, 0, 0, 1, z, 0, 0, 0, 1];
}

function scale4(x, y, z) {
  return [x, 0, 0, 0, 0, y, 0, 0, 0, 0, z, 0, 0, 0, 0, 1];
}

function rotation4(axis, degrees) {
  const len = Math.sqrt(axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]);
  const x = axis[0] / len, y = axis[1] / len, z = axis[2] / len;
  const angle = (degrees * Math.PI) / 180;
  const c = Math.cos(angle), s = Math.sin(angle), t = 1 - c;
  return [
    t * x * x + c, t * x * y - s * z, t * x * z + s * y, 0,
    t * x * y + s * z, t * y * y + c, t * y * z - s * x, 0,
    t * x * z - s * y, t * y * z + s * x, t * z * z + c, 0,
    0, 0, 0, 1,
  ];
}

function readGeometry(me) {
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
  if (nf > 0) me.polygons.foreach_get("loop_start", polyStart);
  const polyTotal = new Int32Array(nf);
  if (nf > 0) me.polygons.foreach_get("loop_total", polyTotal);
  const materialIndex = new Int32Array(nf);
  if (nf > 0) me.polygons.foreach_get("material_index", materialIndex);
  return {
    me: me,
    nv: nv,
    ne: ne,
    nl: nl,
    nf: nf,
    co: co,
    edgeVerts: edgeVerts,
    loopVert: loopVert,
    polyStart: polyStart,
    polyTotal: polyTotal,
    materialIndex: materialIndex,
  };
}

function edgeKey(a, b) {
  return a < b ? a + "," + b : b + "," + a;
}

function buildEdgeMapAndAdjacency(g) {
  const edgeMap = new Map();
  for (let ei = 0; ei < g.ne; ei++) {
    const key = edgeKey(g.edgeVerts[2 * ei], g.edgeVerts[2 * ei + 1]);
    if (!edgeMap.has(key)) edgeMap.set(key, ei);
  }
  const edgeFaces = new Array(g.ne);
  for (let ei = 0; ei < g.ne; ei++) edgeFaces[ei] = [];
  for (let fi = 0; fi < g.nf; fi++) {
    const start = g.polyStart[fi];
    const total = g.polyTotal[fi];
    if (start < 0 || total <= 0 || start + total > g.nl) continue;
    for (let k = 0; k < total; k++) {
      const a = g.loopVert[start + k];
      const b = g.loopVert[start + ((k + 1) % total)];
      if (a === b) continue;
      const ei = edgeMap.get(edgeKey(a, b));
      if (ei === undefined) continue;
      const faces = edgeFaces[ei];
      let seen = false;
      for (let j = 0; j < faces.length; j++) if (faces[j] === fi) seen = true;
      if (!seen) faces.push(fi);
    }
  }
  return { edgeMap: edgeMap, edgeFaces: edgeFaces };
}

function faceNormals(g) {
  const normals = new Array(g.nf);
  for (let fi = 0; fi < g.nf; fi++) {
    normals[fi] = null;
    const start = g.polyStart[fi];
    const total = g.polyTotal[fi];
    if (start < 0 || total < 3 || start + total > g.nl) continue;
    const first = g.loopVert[start];
    const x0 = g.co[3 * first], y0 = g.co[3 * first + 1], z0 = g.co[3 * first + 2];
    let prevX = x0, prevY = y0, prevZ = z0;
    let nx = 0, ny = 0, nz = 0;
    let maxEdge2 = 0;
    for (let k = 1; k < total; k++) {
      const vi = g.loopVert[start + k];
      const x = g.co[3 * vi], y = g.co[3 * vi + 1], z = g.co[3 * vi + 2];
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

function worldPoints(g, rawM, scale) {
  const pts = new Float64Array(g.nv * 3);
  for (let i = 0; i < g.nv; i++) {
    const w = worldPointM(rawM, g.co[3 * i], g.co[3 * i + 1], g.co[3 * i + 2], scale);
    pts[3 * i] = w[0];
    pts[3 * i + 1] = w[1];
    pts[3 * i + 2] = w[2];
  }
  return pts;
}

function checkKeys(object, allowed, label, hint) {
  for (const key of Object.keys(object)) {
    if (allowed.indexOf(key) === -1) {
      return {
        code: "INVALID_PARAMS",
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
  return { error: { code: "INVALID_SELECTION", message: "selection space must be 'world' or 'local'", hint: "Omit space for world coordinates in metres, or pass 'local'" } };
}

function validateSelectionName(raw, label) {
  if (typeof raw !== "string" || raw.length === 0 || raw.length > 64 || /[\u0000-\u001f]/.test(raw)) {
    return {
      error: {
        code: "INVALID_SELECTION",
        message: label + " must be a nonempty string of at most 64 characters without control characters",
        hint: "Pass a short selection name such as 'non-steel'",
      },
    };
  }
  return { name: raw };
}

function validateThresholdSelector(raw) {
  const hasMin = raw.min !== undefined;
  const hasMax = raw.max !== undefined;
  if (!hasMin && !hasMax) {
    return {
      error: {
        code: "INVALID_SELECTION",
        message: raw.by + " selection requires min and/or max",
        hint: "Pass a nonnegative min, max, or both",
      },
    };
  }
  if (hasMin && (!isNum(raw.min) || raw.min < 0)) {
    return { error: { code: "INVALID_SELECTION", message: raw.by + " selection min must be a nonnegative finite number", hint: "Use world units for the threshold, or omit min" } };
  }
  if (hasMax && (!isNum(raw.max) || raw.max < 0)) {
    return { error: { code: "INVALID_SELECTION", message: raw.by + " selection max must be a nonnegative finite number", hint: "Use world units for the threshold, or omit max" } };
  }
  if (hasMin && hasMax && raw.min > raw.max) {
    return { error: { code: "INVALID_SELECTION", message: raw.by + " selection min exceeds max", hint: "Ensure min <= max" } };
  }
  const desc = { by: raw.by };
  if (hasMin) desc.min = raw.min;
  if (hasMax) desc.max = raw.max;
  return { desc: desc };
}

function validateSelection(raw, depth) {
  const level = depth === undefined ? 0 : depth;
  if (level > MAX_SELECTION_DEPTH) {
    return { error: { code: "INVALID_SELECTION", message: "selection nesting exceeds " + MAX_SELECTION_DEPTH + " levels", hint: "Flatten the combined or saved selections" } };
  }
  if (!isObj(raw)) {
    return { error: { code: "INVALID_SELECTION", message: "selection must be an object with a string by field", hint: "Use {by:'part'}, region, normal, edge_angle, connectivity, material, boundary, curvature, length, area, edge_ring, combine, invert or saved" } };
  }
  const kinds = [
    "part", "region", "normal", "edge_angle", "connectivity", "material",
    "boundary", "curvature", "length", "area", "edge_ring", "combine", "invert", "saved",
  ];
  const by = raw.by;
  if (typeof by !== "string" || kinds.indexOf(by) === -1) {
    return { error: { code: "INVALID_SELECTION", message: "unknown selection kind '" + String(by) + "'", hint: "Use by: part, region, normal, edge_angle, connectivity, material, boundary, curvature, length, area, edge_ring, combine, invert or saved" } };
  }
  const fields = {
    part: ["by"],
    region: ["by", "min", "max", "space"],
    normal: ["by", "normal", "min_dot", "space"],
    edge_angle: ["by", "min_degrees"],
    connectivity: ["by", "seed", "space", "max_seed_distance"],
    material: ["by", "material"],
    boundary: ["by"],
    curvature: ["by", "min", "max"],
    length: ["by", "min", "max"],
    area: ["by", "min", "max"],
    edge_ring: ["by", "seed", "space", "max_seed_distance"],
    combine: ["by", "op", "selections"],
    invert: ["by", "selection"],
    saved: ["by", "name"],
  };
  const unknown = checkKeys(raw, fields[by], "selection", "for " + by + " selection");
  if (unknown) return { error: unknown };

  if (by === "part" || by === "boundary") return { desc: { by: by } };

  if (by === "region") {
    if (!isVec3(raw.min) || !isVec3(raw.max)) {
      return { error: { code: "INVALID_SELECTION", message: "region selection requires finite min and max [x,y,z] vectors", hint: "Pass min and max arrays of three numbers in the selected space" } };
    }
    for (let i = 0; i < 3; i++) {
      if (raw.min[i] > raw.max[i]) {
        return { error: { code: "INVALID_SELECTION", message: "region min exceeds max on axis " + i, hint: "Ensure min[i] <= max[i] on all three axes" } };
      }
    }
    const sp = validateSpace(raw.space);
    if (sp.error) return sp;
    return { desc: { by: "region", min: copyVec3(raw.min), max: copyVec3(raw.max), space: sp.space } };
  }

  if (by === "normal") {
    if (!isVec3(raw.normal)) {
      return { error: { code: "INVALID_SELECTION", message: "normal selection requires a finite normal [x,y,z] vector", hint: "Pass a nonzero direction and optional min_dot in [-1, 1]" } };
    }
    const len = Math.sqrt(raw.normal[0] * raw.normal[0] + raw.normal[1] * raw.normal[1] + raw.normal[2] * raw.normal[2]);
    if (!Number.isFinite(len) || len < 1e-12) {
      return { error: { code: "INVALID_SELECTION", message: "normal selection direction must be nonzero", hint: "Pass a unit-like face direction such as [0,0,1]" } };
    }
    const minDot = raw.min_dot === undefined ? 0.7 : raw.min_dot;
    if (!isNum(minDot) || minDot < -1 || minDot > 1) {
      return { error: { code: "INVALID_SELECTION", message: "normal selection min_dot must be a number in [-1, 1]", hint: "Use 0.7 for a cone around the direction or 0.99 for near-aligned faces" } };
    }
    const sp = validateSpace(raw.space);
    if (sp.error) return sp;
    return { desc: { by: "normal", normal: [clean(raw.normal[0] / len), clean(raw.normal[1] / len), clean(raw.normal[2] / len)], min_dot: minDot, space: sp.space } };
  }

  if (by === "edge_angle") {
    if (!isNum(raw.min_degrees) || raw.min_degrees <= 0 || raw.min_degrees > 180) {
      return { error: { code: "INVALID_SELECTION", message: "edge_angle selection requires min_degrees in (0, 180]", hint: "Pass the minimum dihedral angle in degrees, for example 30" } };
    }
    return { desc: { by: "edge_angle", min_degrees: raw.min_degrees } };
  }

  if (by === "material") {
    if (typeof raw.material === "string") {
      if (raw.material.length === 0) {
        return { error: { code: "INVALID_SELECTION", message: "material selection requires a nonempty material slot name or integer slot index", hint: "Pass material:'Copper' for a slot name or material:1 for a zero-based slot index" } };
      }
      return { desc: { by: "material", material: raw.material } };
    }
    if (typeof raw.material === "number") {
      if (!Number.isInteger(raw.material) || raw.material < 0) {
        return { error: { code: "INVALID_SELECTION", message: "material slot index must be a nonnegative integer", hint: "Use a zero-based material slot index or a nonempty slot name" } };
      }
      return { desc: { by: "material", material: clean(raw.material) } };
    }
    return { error: { code: "INVALID_SELECTION", message: "material selection requires a nonempty material slot name or integer slot index", hint: "Pass material:'Copper' for a slot name or material:1 for a zero-based slot index" } };
  }

  if (by === "curvature" || by === "length" || by === "area") {
    return validateThresholdSelector(raw);
  }

  if (by === "connectivity" || by === "edge_ring") {
    if (!isVec3(raw.seed)) {
      return { error: { code: "INVALID_SELECTION", message: by + " selection requires a finite seed [x,y,z] vector", hint: "Pass a point near a vertex or edge of the selection to select" } };
    }
    const sp = validateSpace(raw.space);
    if (sp.error) return sp;
    let maxSeedDistance = null;
    if (raw.max_seed_distance !== undefined) {
      if (!isNum(raw.max_seed_distance) || raw.max_seed_distance <= 0) {
        return { error: { code: "INVALID_SELECTION", message: by + " max_seed_distance must be a positive number", hint: "Omit max_seed_distance or pass a positive distance in metres" } };
      }
      maxSeedDistance = raw.max_seed_distance;
    }
    const desc = { by: by, seed: copyVec3(raw.seed), space: sp.space };
    if (maxSeedDistance !== null) desc.max_seed_distance = maxSeedDistance;
    return { desc: desc };
  }

  if (by === "combine") {
    if (raw.op !== "union" && raw.op !== "intersect" && raw.op !== "difference") {
      return { error: { code: "INVALID_SELECTION", message: "combine op must be union, intersect or difference", hint: "Use difference for first-minus-rest or union/intersect" } };
    }
    if (!Array.isArray(raw.selections) || raw.selections.length < 2 || raw.selections.length > 32) {
      return { error: { code: "INVALID_SELECTION", message: "combine selections must be an array of 2 to 32 selectors", hint: "Pass selectors of one explicit domain (faces, edges or vertices)" } };
    }
    const selections = [];
    for (const item of raw.selections) {
      const checked = validateSelection(item, level + 1);
      if (checked.error) return checked;
      selections.push(checked.desc);
    }
    return { desc: { by: "combine", op: raw.op, selections: selections } };
  }

  if (by === "invert") {
    const checked = validateSelection(raw.selection, level + 1);
    if (checked.error) return checked;
    return { desc: { by: "invert", selection: checked.desc } };
  }

  const name = validateSelectionName(raw.name, "saved selection name");
  if (name.error) return name;
  return { desc: { by: "saved", name: name.name } };
}

function materialSlotNames(ob) {
  const names = [];
  const slots = ob.material_slots;
  if (slots !== null && slots !== undefined) {
    for (const slot of slots) {
      const material = slot === null || slot === undefined ? null : slot.material;
      names.push(material !== null && material !== undefined && typeof material.name === "string" ? material.name : null);
    }
    return names;
  }
  const materials = ob.data.materials;
  for (const material of materials) {
    names.push(material !== null && material !== undefined && typeof material.name === "string" ? material.name : null);
  }
  return names;
}

function faceWorldArea(g, fi, worldPts) {
  const start = g.polyStart[fi], total = g.polyTotal[fi];
  if (start < 0 || total < 3 || start + total > g.nl) return 0;
  const first = g.loopVert[start];
  const ax = worldPts[3 * first], ay = worldPts[3 * first + 1], az = worldPts[3 * first + 2];
  let area = 0;
  for (let k = 1; k < total - 1; k++) {
    const vi = g.loopVert[start + k], wi = g.loopVert[start + k + 1];
    const ux = worldPts[3 * vi] - ax, uy = worldPts[3 * vi + 1] - ay, uz = worldPts[3 * vi + 2] - az;
    const vx = worldPts[3 * wi] - ax, vy = worldPts[3 * wi + 1] - ay, vz = worldPts[3 * wi + 2] - az;
    const cx = uy * vz - uz * vy;
    const cy = uz * vx - ux * vz;
    const cz = ux * vy - uy * vx;
    area += 0.5 * Math.sqrt(cx * cx + cy * cy + cz * cz);
  }
  return area;
}

function edgeWorldLength(g, ei, worldPts) {
  const a = g.edgeVerts[2 * ei], b = g.edgeVerts[2 * ei + 1];
  const dx = worldPts[3 * b] - worldPts[3 * a];
  const dy = worldPts[3 * b + 1] - worldPts[3 * a + 1];
  const dz = worldPts[3 * b + 2] - worldPts[3 * a + 2];
  return Math.sqrt(dx * dx + dy * dy + dz * dz);
}

function domainCount(g, domain) {
  return domain === "faces" ? g.nf : domain === "edges" ? g.ne : g.nv;
}

function selectionInRange(value, desc) {
  if (desc.min !== undefined && value < desc.min - EPSILON) return false;
  if (desc.max !== undefined && value > desc.max + EPSILON) return false;
  return true;
}

function vertexAdjacency(g) {
  const adj = new Array(g.nv);
  for (let i = 0; i < g.nv; i++) adj[i] = [];
  for (let ei = 0; ei < g.ne; ei++) {
    const a = g.edgeVerts[2 * ei], b = g.edgeVerts[2 * ei + 1];
    adj[a].push(b);
    adj[b].push(a);
  }
  return adj;
}

function vertexCurvatures(ctx) {
  if (ctx.curvature !== null) return ctx.curvature;
  const g = ctx.g, worldPts = ctx.worldPts, adjacency = ctx.adjacency;
  const angleSum = new Float64Array(g.nv);
  const areaWeighted = new Float64Array(g.nv);
  const faceCount = new Int32Array(g.nv);
  const ineligible = new Uint8Array(g.nv);
  for (let fi = 0; fi < g.nf; fi++) {
    const start = g.polyStart[fi], total = g.polyTotal[fi];
    if (start < 0 || total < 3 || start + total > g.nl) continue;
    const area = faceWorldArea(g, fi, worldPts);
    if (!(area > 1e-18)) {
      for (let k = 0; k < total; k++) ineligible[g.loopVert[start + k]] = 1;
      continue;
    }
    for (let k = 0; k < total; k++) {
      const vi = g.loopVert[start + k];
      const pi = g.loopVert[start + ((k + total - 1) % total)];
      const ni = g.loopVert[start + ((k + 1) % total)];
      faceCount[vi]++;
      const ax = worldPts[3 * pi] - worldPts[3 * vi];
      const ay = worldPts[3 * pi + 1] - worldPts[3 * vi + 1];
      const az = worldPts[3 * pi + 2] - worldPts[3 * vi + 2];
      const bx = worldPts[3 * ni] - worldPts[3 * vi];
      const by = worldPts[3 * ni + 1] - worldPts[3 * vi + 1];
      const bz = worldPts[3 * ni + 2] - worldPts[3 * vi + 2];
      const la = Math.sqrt(ax * ax + ay * ay + az * az);
      const lb = Math.sqrt(bx * bx + by * by + bz * bz);
      if (!(la > 1e-12) || !(lb > 1e-12)) {
        ineligible[vi] = 1;
        continue;
      }
      let cos = (ax * bx + ay * by + az * bz) / (la * lb);
      if (cos > 1) cos = 1;
      if (cos < -1) cos = -1;
      const angle = Math.acos(cos);
      angleSum[vi] += angle;
      areaWeighted[vi] += (area * angle) / (2 * Math.PI);
    }
  }
  for (let ei = 0; ei < g.ne; ei++) {
    if (adjacency.edgeFaces[ei].length === 2) continue;
    ineligible[g.edgeVerts[2 * ei]] = 1;
    ineligible[g.edgeVerts[2 * ei + 1]] = 1;
  }
  const curvature = new Float64Array(g.nv);
  for (let i = 0; i < g.nv; i++) {
    if (ineligible[i] || faceCount[i] < 3 || !(areaWeighted[i] > 1e-18)) {
      curvature[i] = -1;
      continue;
    }
    curvature[i] = Math.abs(2 * Math.PI - angleSum[i]) / areaWeighted[i];
  }
  ctx.curvature = curvature;
  return curvature;
}

function readSavedSelections(target) {
  const raw = target["bk_selections"];
  if (raw === undefined || raw === null || raw === "") return { selections: {} };
  if (typeof raw !== "string") {
    return { error: { code: "INVALID_TARGET", message: "saved selection data on target is not a JSON string", hint: "Re-save named selections on this part" } };
  }
  try {
    const parsed = JSON.parse(raw);
    if (!isObj(parsed)) throw new Error("not an object");
    return { selections: parsed };
  } catch (error) {
    return { error: { code: "INVALID_TARGET", message: "saved selection data on target is not valid JSON", hint: "Re-save named selections on this part" } };
  }
}

function faceOppositeEdge(g, adjacency, fi, ei) {
  const start = g.polyStart[fi], total = g.polyTotal[fi];
  if (start < 0 || total !== 4 || start + total > g.nl) return null;
  for (let k = 0; k < 4; k++) {
    const a = g.loopVert[start + k];
    const b = g.loopVert[start + ((k + 1) % 4)];
    if (adjacency.edgeMap.get(edgeKey(a, b)) !== ei) continue;
    const c = g.loopVert[start + ((k + 2) % 4)];
    const d = g.loopVert[start + ((k + 3) % 4)];
    const opposite = adjacency.edgeMap.get(edgeKey(c, d));
    return opposite === undefined ? null : opposite;
  }
  return null;
}

function nearestEdgeToSeed(ctx, desc) {
  const g = ctx.g;
  if (g.ne === 0) return { note: "target mesh has no edges" };
  let best = -1, bestD2 = Infinity;
  for (let ei = 0; ei < g.ne; ei++) {
    const a = g.edgeVerts[2 * ei], b = g.edgeVerts[2 * ei + 1];
    let ax, ay, az, bx, by, bz;
    if (desc.space === "world") {
      ax = ctx.worldPts[3 * a]; ay = ctx.worldPts[3 * a + 1]; az = ctx.worldPts[3 * a + 2];
      bx = ctx.worldPts[3 * b]; by = ctx.worldPts[3 * b + 1]; bz = ctx.worldPts[3 * b + 2];
    } else {
      ax = g.co[3 * a] * ctx.scale; ay = g.co[3 * a + 1] * ctx.scale; az = g.co[3 * a + 2] * ctx.scale;
      bx = g.co[3 * b] * ctx.scale; by = g.co[3 * b + 1] * ctx.scale; bz = g.co[3 * b + 2] * ctx.scale;
    }
    const dx = bx - ax, dy = by - ay, dz = bz - az;
    const len2 = dx * dx + dy * dy + dz * dz;
    let t = 0;
    if (len2 > 1e-24) {
      t = ((desc.seed[0] - ax) * dx + (desc.seed[1] - ay) * dy + (desc.seed[2] - az) * dz) / len2;
      if (t < 0) t = 0;
      else if (t > 1) t = 1;
    }
    const px = ax + dx * t - desc.seed[0];
    const py = ay + dy * t - desc.seed[1];
    const pz = az + dz * t - desc.seed[2];
    const d2 = px * px + py * py + pz * pz;
    if (d2 < bestD2) { bestD2 = d2; best = ei; }
  }
  if (desc.max_seed_distance !== undefined && Math.sqrt(bestD2) > desc.max_seed_distance + EPSILON) {
    return { note: "nearest edge " + best + " is " + Math.sqrt(bestD2) + " m from the seed" };
  }
  return { edge: best };
}

function resolveExplicitSelection(ctx, desc, stack) {
  const g = ctx.g;
  const empty = (domain, note) => ({ domain: domain, indices: [], note: note === undefined ? null : note });
  let domain, indices, note;

  if (desc.by === "part") {
    domain = g.nf > 0 ? "faces" : g.ne > 0 ? "edges" : "verts";
    indices = [];
    for (let i = 0; i < domainCount(g, domain); i++) indices.push(i);
    return { domain: domain, indices: indices, note: null };
  }

  if (desc.by === "region") {
    indices = [];
    for (let i = 0; i < g.nv; i++) {
      let px, py, pz;
      if (desc.space === "world") {
        px = ctx.worldPts[3 * i]; py = ctx.worldPts[3 * i + 1]; pz = ctx.worldPts[3 * i + 2];
      } else {
        px = g.co[3 * i] * ctx.scale; py = g.co[3 * i + 1] * ctx.scale; pz = g.co[3 * i + 2] * ctx.scale;
      }
      if (
        px >= desc.min[0] - EPSILON && px <= desc.max[0] + EPSILON &&
        py >= desc.min[1] - EPSILON && py <= desc.max[1] + EPSILON &&
        pz >= desc.min[2] - EPSILON && pz <= desc.max[2] + EPSILON
      ) indices.push(i);
    }
    return { domain: "verts", indices: indices, note: null };
  }

  if (desc.by === "normal") {
    indices = [];
    for (let fi = 0; fi < g.nf; fi++) {
      const n = ctx.normals[fi];
      if (n === null) continue;
      let nx = n[0], ny = n[1], nz = n[2];
      if (desc.space === "world") {
        if (ctx.invRawM === null) continue;
        const m = ctx.invRawM;
        const tx = m[0] * nx + m[4] * ny + m[8] * nz;
        const ty = m[1] * nx + m[5] * ny + m[9] * nz;
        const tz = m[2] * nx + m[6] * ny + m[10] * nz;
        const len = Math.sqrt(tx * tx + ty * ty + tz * tz);
        if (!Number.isFinite(len) || len < 1e-12) continue;
        nx = tx / len; ny = ty / len; nz = tz / len;
      }
      const dot = nx * desc.normal[0] + ny * desc.normal[1] + nz * desc.normal[2];
      if (dot >= desc.min_dot - EPSILON) indices.push(fi);
    }
    return { domain: "faces", indices: indices, note: null };
  }

  if (desc.by === "edge_angle") {
    indices = [];
    for (let ei = 0; ei < g.ne; ei++) {
      const adj = ctx.adjacency.edgeFaces[ei];
      if (adj.length !== 2) continue;
      const n1 = ctx.normals[adj[0]], n2 = ctx.normals[adj[1]];
      if (n1 === null || n2 === null) continue;
      let dot = n1[0] * n2[0] + n1[1] * n2[1] + n1[2] * n2[2];
      if (dot > 1) dot = 1;
      if (dot < -1) dot = -1;
      const angle = (Math.acos(dot) * 180) / Math.PI;
      if (angle >= desc.min_degrees - 1e-6) indices.push(ei);
    }
    return { domain: "edges", indices: indices, note: null };
  }

  if (desc.by === "material") {
    const matchedSlots = new Uint8Array(ctx.slotNames.length);
    let foundSlot = false;
    for (let slot = 0; slot < ctx.slotNames.length; slot++) {
      const name = ctx.slotNames[slot];
      if (name === null) continue;
      if ((typeof desc.material === "number" && desc.material === slot) || (typeof desc.material === "string" && desc.material === name)) {
        matchedSlots[slot] = 1;
        foundSlot = true;
      }
    }
    if (!foundSlot) {
      note = typeof desc.material === "number"
        ? "material slot " + desc.material + " is missing or has no material"
        : "no material slot uses '" + desc.material + "'";
      return empty("faces", note);
    }
    indices = [];
    for (let fi = 0; fi < g.nf; fi++) {
      const slot = g.materialIndex[fi];
      if (slot >= 0 && slot < matchedSlots.length && matchedSlots[slot] !== 0) indices.push(fi);
    }
    return { domain: "faces", indices: indices, note: null };
  }

  if (desc.by === "boundary") {
    indices = [];
    for (let ei = 0; ei < g.ne; ei++) {
      if (ctx.adjacency.edgeFaces[ei].length === 1) indices.push(ei);
    }
    return { domain: "edges", indices: indices, note: null };
  }

  if (desc.by === "length") {
    indices = [];
    for (let ei = 0; ei < g.ne; ei++) {
      if (selectionInRange(edgeWorldLength(g, ei, ctx.worldPts), desc)) indices.push(ei);
    }
    return { domain: "edges", indices: indices, note: null };
  }

  if (desc.by === "area") {
    indices = [];
    for (let fi = 0; fi < g.nf; fi++) {
      if (selectionInRange(faceWorldArea(g, fi, ctx.worldPts), desc)) indices.push(fi);
    }
    return { domain: "faces", indices: indices, note: null };
  }

  if (desc.by === "curvature") {
    const curvature = vertexCurvatures(ctx);
    indices = [];
    for (let i = 0; i < g.nv; i++) {
      if (curvature[i] < 0) continue;
      if (selectionInRange(curvature[i], desc)) indices.push(i);
    }
    return { domain: "verts", indices: indices, note: null };
  }

  if (desc.by === "connectivity") {
    if (g.nv === 0) return empty("verts", "target mesh has no vertices");
    let best = 0, bestD2 = Infinity;
    for (let i = 0; i < g.nv; i++) {
      let px, py, pz;
      if (desc.space === "world") {
        px = ctx.worldPts[3 * i]; py = ctx.worldPts[3 * i + 1]; pz = ctx.worldPts[3 * i + 2];
      } else {
        px = g.co[3 * i] * ctx.scale; py = g.co[3 * i + 1] * ctx.scale; pz = g.co[3 * i + 2] * ctx.scale;
      }
      const dx = px - desc.seed[0], dy = py - desc.seed[1], dz = pz - desc.seed[2];
      const d2 = dx * dx + dy * dy + dz * dz;
      if (d2 < bestD2) { bestD2 = d2; best = i; }
    }
    if (desc.max_seed_distance !== undefined && Math.sqrt(bestD2) > desc.max_seed_distance + EPSILON) {
      return empty("verts", "nearest vertex " + best + " is " + Math.sqrt(bestD2) + " m from the seed");
    }
    if (ctx.vertexAdj === null) ctx.vertexAdj = vertexAdjacency(g);
    const adj = ctx.vertexAdj;
    const visited = new Uint8Array(g.nv);
    const queue = new Int32Array(g.nv);
    let head = 0, tail = 0;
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
    indices = [];
    for (let i = 0; i < g.nv; i++) if (visited[i]) indices.push(i);
    return { domain: "verts", indices: indices, note: null };
  }

  if (desc.by === "edge_ring") {
    const seedFound = nearestEdgeToSeed(ctx, desc);
    if (seedFound.note) return empty("edges", seedFound.note);
    const visited = new Uint8Array(g.ne);
    const queue = new Int32Array(g.ne);
    let head = 0, tail = 0;
    queue[tail++] = seedFound.edge;
    visited[seedFound.edge] = 1;
    while (head < tail) {
      const ei = queue[head++];
      for (const fi of ctx.adjacency.edgeFaces[ei]) {
        const opposite = faceOppositeEdge(g, ctx.adjacency, fi, ei);
        if (opposite !== null && !visited[opposite]) {
          visited[opposite] = 1;
          queue[tail++] = opposite;
        }
      }
    }
    indices = [];
    for (let ei = 0; ei < g.ne; ei++) if (visited[ei]) indices.push(ei);
    return { domain: "edges", indices: indices, note: null };
  }

  if (desc.by === "combine") {
    const parts = [];
    let common = null;
    for (const child of desc.selections) {
      const resolved = resolveExplicitSelection(ctx, child, stack);
      if (resolved.error) return resolved;
      if (common === null) common = resolved.domain;
      else if (resolved.domain !== common) {
        return {
          error: {
            code: "INVALID_SELECTION",
            message: "combine " + desc.op + " requires all selections to share one explicit domain; got " + common + " and " + resolved.domain,
            hint: "Combine faces with faces, edges with edges, or vertices with vertices before deriving lower-dimensional geometry",
          },
        };
      }
      parts.push(resolved.indices);
    }
    const bits = new Uint8Array(domainCount(g, common));
    const first = parts[0];
    if (desc.op === "union") {
      for (const part of parts) for (const index of part) bits[index] = 1;
    } else if (desc.op === "intersect") {
      for (const index of first) bits[index] = 1;
      for (let p = 1; p < parts.length; p++) {
        const keep = new Uint8Array(bits.length);
        for (const index of parts[p]) if (bits[index]) keep[index] = 1;
        bits.set(keep);
      }
    } else {
      for (const index of first) bits[index] = 1;
      for (let p = 1; p < parts.length; p++) for (const index of parts[p]) bits[index] = 0;
    }
    indices = [];
    for (let i = 0; i < bits.length; i++) if (bits[i]) indices.push(i);
    return { domain: common, indices: indices, note: null };
  }

  if (desc.by === "invert") {
    const child = resolveExplicitSelection(ctx, desc.selection, stack);
    if (child.error) return child;
    const bits = new Uint8Array(domainCount(g, child.domain));
    bits.fill(1);
    for (const index of child.indices) bits[index] = 0;
    indices = [];
    for (let i = 0; i < bits.length; i++) if (bits[i]) indices.push(i);
    return { domain: child.domain, indices: indices, note: null };
  }

  if (desc.by === "saved") {
    const saved = readSavedSelections(ctx.target);
    if (saved.error) return saved;
    if (!Object.prototype.hasOwnProperty.call(saved.selections, desc.name)) {
      return {
        error: {
          code: "SAVED_SELECTION_NOT_FOUND",
          message: "saved selection '" + desc.name + "' does not exist on target '" + ctx.target.name + "'",
          hint: "Save it with action save_selection or use another name",
        },
      };
    }
    if (stack.indexOf(desc.name) !== -1) {
      return {
        error: {
          code: "INVALID_SELECTION",
          message: "saved selection cycle detected at '" + desc.name + "'",
          hint: "Re-save the selection without referring back to itself",
        },
      };
    }
    const checked = validateSelection(saved.selections[desc.name]);
    if (checked.error) {
      return {
        error: {
          code: "INVALID_SELECTION",
          message: "saved selection '" + desc.name + "' is invalid: " + checked.error.message,
          hint: "Re-save '" + desc.name + "' with a valid selection",
        },
      };
    }
    return resolveExplicitSelection(ctx, checked.desc, stack.concat([desc.name]));
  }

  return { error: { code: "INVALID_SELECTION", message: "unhandled selection kind", hint: "Use a supported selection" } };
}

function expandExplicitSelection(g, domain, indices, adjacency) {
  const verts = [], edges = [], faces = [];
  if (domain === "faces") {
    const vset = new Uint8Array(g.nv), eset = new Uint8Array(g.ne);
    for (const fi of indices) {
      faces.push(fi);
      const start = g.polyStart[fi], total = g.polyTotal[fi];
      if (start < 0 || total <= 0 || start + total > g.nl) continue;
      for (let k = 0; k < total; k++) {
        const a = g.loopVert[start + k];
        const b = g.loopVert[start + ((k + 1) % total)];
        vset[a] = 1;
        if (a !== b) {
          const ei = adjacency.edgeMap.get(edgeKey(a, b));
          if (ei !== undefined) eset[ei] = 1;
        }
      }
    }
    for (let i = 0; i < g.nv; i++) if (vset[i]) verts.push(i);
    for (let i = 0; i < g.ne; i++) if (eset[i]) edges.push(i);
    return { verts: verts, edges: edges, faces: faces };
  }
  if (domain === "edges") {
    const vset = new Uint8Array(g.nv);
    for (const ei of indices) {
      edges.push(ei);
      vset[g.edgeVerts[2 * ei]] = 1;
      vset[g.edgeVerts[2 * ei + 1]] = 1;
    }
    for (let i = 0; i < g.nv; i++) if (vset[i]) verts.push(i);
    return { verts: verts, edges: edges, faces: faces };
  }
  const vset = new Uint8Array(g.nv);
  for (const vi of indices) {
    verts.push(vi);
    vset[vi] = 1;
  }
  for (let ei = 0; ei < g.ne; ei++) {
    if (vset[g.edgeVerts[2 * ei]] && vset[g.edgeVerts[2 * ei + 1]]) edges.push(ei);
  }
  for (let fi = 0; fi < g.nf; fi++) {
    const start = g.polyStart[fi], total = g.polyTotal[fi];
    if (start < 0 || total <= 0 || start + total > g.nl) continue;
    let ok = true;
    for (let k = 0; k < total; k++) {
      if (!vset[g.loopVert[start + k]]) { ok = false; break; }
    }
    if (ok) faces.push(fi);
  }
  return { verts: verts, edges: edges, faces: faces };
}

function resolveSelection(g, rawM, scale, desc, worldPts, normals, adjacency, slotNames, invRawM, target) {
  const ctx = {
    g: g,
    rawM: rawM,
    scale: scale,
    worldPts: worldPts,
    normals: normals,
    adjacency: adjacency,
    slotNames: slotNames,
    invRawM: invRawM,
    target: target,
    vertexAdj: null,
    curvature: null,
  };
  const explicit = resolveExplicitSelection(ctx, desc, []);
  if (explicit.error) return explicit;
  const expanded = expandExplicitSelection(g, explicit.domain, explicit.indices, adjacency);
  return {
    verts: expanded.verts,
    edges: expanded.edges,
    faces: expanded.faces,
    domain: explicit.domain,
    note: explicit.note === undefined ? null : explicit.note,
  };
}

function emptySelectionHint(desc, note) {
  if (note) {
    if (desc.by === "connectivity" || desc.by === "edge_ring") return note + "; move the seed closer or increase max_seed_distance";
    if (desc.by === "material") return note + "; check the part's material slot names or zero-based slot indices";
    return note;
  }
  if (desc.by === "region") return "Widen min/max, check space, or use world bounds from scripts/inspect.js in metres";
  if (desc.by === "normal") return "Lower min_dot, adjust normal/space, or check that faces have valid normals";
  if (desc.by === "edge_angle") return "Lower min_degrees or choose a mesh with two-face edges at that angle";
  if (desc.by === "material") return "Check the part's material slot names or zero-based slot indices and ensure matching faces use that slot";
  if (desc.by === "boundary") return "Mesh has no open boundary edges; boundary matches edges used by exactly one face";
  if (desc.by === "length") return "Adjust min/max edge length thresholds in world metres or choose a mesh with longer edges";
  if (desc.by === "area") return "Adjust min/max face area thresholds in world square metres or choose a mesh with larger faces";
  if (desc.by === "curvature") return "Adjust min/max curvature thresholds in 1/m^2; boundary and non-manifold vertices are excluded";
  if (desc.by === "edge_ring") return "Move the seed nearer an edge on a quad mesh, or increase max_seed_distance";
  if (desc.by === "connectivity") return "Move seed nearer a vertex of the island to select";
  if (desc.by === "combine") return "Check each operand and the combine op; intersection or difference can produce an empty set";
  if (desc.by === "invert") return "The inverted selection contains every element of its explicit domain";
  if (desc.by === "saved") return "Check the saved selector and the current mesh";
  return "Target mesh is empty; choose a mesh with vertices";
}

function summarize(g, resolved, worldPts) {
  const n = resolved.verts.length;
  let minX = Infinity, minY = Infinity, minZ = Infinity;
  let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
  let sx = 0, sy = 0, sz = 0;
  for (const vi of resolved.verts) {
    const x = worldPts[3 * vi], y = worldPts[3 * vi + 1], z = worldPts[3 * vi + 2];
    if (x < minX) minX = x;
    if (y < minY) minY = y;
    if (z < minZ) minZ = z;
    if (x > maxX) maxX = x;
    if (y > maxY) maxY = y;
    if (z > maxZ) maxZ = z;
    sx += x; sy += y; sz += z;
  }
  const samples = [];
  const limit = Math.min(MAX_SAMPLES, n);
  for (let k = 0; k < limit; k++) {
    const vi = resolved.verts[k];
    samples.push({
      index: vi,
      location: [clean(worldPts[3 * vi]), clean(worldPts[3 * vi + 1]), clean(worldPts[3 * vi + 2])],
    });
  }
  return {
    summary: {
      vertices: { selected: resolved.verts.length, total: g.nv },
      edges: { selected: resolved.edges.length, total: g.ne },
      faces: { selected: resolved.faces.length, total: g.nf },
      bounds: n > 0 ? { min: [clean(minX), clean(minY), clean(minZ)], max: [clean(maxX), clean(maxY), clean(maxZ)] } : null,
      location: n > 0 ? [clean(sx / n), clean(sy / n), clean(sz / n)] : null,
      scale: clean(unitScale()),
    },
    samples: { vertices: samples },
  };
}

function captureFlags(me) {
  return {
    v: Array.from(me.vertices, (el) => !!el.select),
    e: Array.from(me.edges, (el) => !!el.select),
    f: Array.from(me.polygons, (el) => !!el.select),
  };
}

function restoreFlags(me, flags) {
  for (let i = 0; i < me.vertices.length; i++) me.vertices[i].select = i < flags.v.length ? flags.v[i] : false;
  for (let i = 0; i < me.edges.length; i++) me.edges[i].select = i < flags.e.length ? flags.e[i] : false;
  for (let i = 0; i < me.polygons.length; i++) me.polygons[i].select = i < flags.f.length ? flags.f[i] : false;
}

function ensureSingleUser(ob) {
  if (ob.data.users > 1) ob.data = ob.data.copy();
}

function removeUnusedMesh(oldMesh, newMesh) {
  if (oldMesh !== null && oldMesh !== undefined && oldMesh !== newMesh && oldMesh.users === 0 && !oldMesh.use_fake_user) {
    D.meshes.remove(oldMesh);
  }
}

function objectStats(ob, scale) {
  C.view_layer.update();
  const me = ob.data;
  const rawM = readMatrix4(ob);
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
    vertices: nv,
    edges: me.edges.length,
    faces: me.polygons.length,
    bounds: have ? { min: [clean(minX), clean(minY), clean(minZ)], max: [clean(maxX), clean(maxY), clean(maxZ)] } : null,
  };
}

function success(action, target, desc, summary, samples, result) {
  const out = {
    ok: true,
    action: action,
    read_only: action === "preview",
    changed: action !== "preview",
    target: targetInfo(target),
    selection: desc,
    summary: summary,
    samples: samples,
  };
  if (result !== undefined) out.result = result;
  return out;
}

function validateTransform(input) {
  if (input.translate === undefined && input.rotate === undefined && input.scale === undefined) {
    return { error: { code: "INVALID_OPTION", message: "transform requires at least one of translate, rotate, scale", hint: "Pass translate [x,y,z], rotate {axis,angle_deg}, or scale number/[x,y,z]" } };
  }
  let translate = [0, 0, 0];
  if (input.translate !== undefined) {
    if (!isVec3(input.translate)) return { error: { code: "INVALID_OPTION", message: "translate must be a finite [x,y,z] vector in metres", hint: "Use three finite numbers" } };
    translate = copyVec3(input.translate);
  }
  let rotate = null;
  if (input.rotate !== undefined) {
    if (!isObj(input.rotate)) return { error: { code: "INVALID_OPTION", message: "rotate must be an object with axis and angle_deg", hint: "Use {axis:[x,y,z], angle_deg: degrees}" } };
    const unknown = checkKeys(input.rotate, ["axis", "angle_deg"], "rotate", "rotate object");
    if (unknown) return { error: unknown };
    if (!isVec3(input.rotate.axis)) return { error: { code: "INVALID_OPTION", message: "rotate.axis must be a finite nonzero [x,y,z] vector", hint: "Pass a world-space rotation axis" } };
    const len = Math.sqrt(input.rotate.axis[0] * input.rotate.axis[0] + input.rotate.axis[1] * input.rotate.axis[1] + input.rotate.axis[2] * input.rotate.axis[2]);
    if (!Number.isFinite(len) || len < 1e-12) return { error: { code: "INVALID_OPTION", message: "rotate.axis must be nonzero", hint: "Pass a unit-like axis such as [1,0,0]" } };
    if (!isNum(input.rotate.angle_deg)) return { error: { code: "INVALID_OPTION", message: "rotate.angle_deg must be a finite number", hint: "Pass degrees, for example 15" } };
    rotate = { axis: [input.rotate.axis[0] / len, input.rotate.axis[1] / len, input.rotate.axis[2] / len], angle_deg: input.rotate.angle_deg };
  }
  let scale = [1, 1, 1];
  if (input.scale !== undefined) {
    if (isNum(input.scale)) {
      if (input.scale <= 0) return { error: { code: "INVALID_OPTION", message: "scale must be positive", hint: "Use positive scale factors or the mirror action for reflection" } };
      scale = [input.scale, input.scale, input.scale];
    } else if (isVec3(input.scale)) {
      for (let i = 0; i < 3; i++) {
        if (input.scale[i] <= 0) return { error: { code: "INVALID_OPTION", message: "scale factors must be positive", hint: "Use positive scale factors or the mirror action for reflection" } };
      }
      scale = [input.scale[0], input.scale[1], input.scale[2]];
    } else {
      return { error: { code: "INVALID_OPTION", message: "scale must be a positive number or [x,y,z] vector", hint: "Scale factors are dimensionless and must be positive" } };
    }
  }
  let pivot = null;
  if (input.pivot !== undefined) {
    if (!isVec3(input.pivot)) return { error: { code: "INVALID_OPTION", message: "pivot must be a finite [x,y,z] vector in metres", hint: "Pass the world-space pivot point for rotation and scale" } };
    pivot = copyVec3(input.pivot);
  }
  return { options: { translate: translate, rotate: rotate, scale: scale, pivot: pivot } };
}

function validateBevel(input) {
  if (!isNum(input.width) || input.width <= 0) {
    return { error: { code: "INVALID_OPTION", message: "bevel width must be a positive number in metres", hint: "Pass width > 0, scaled to the target's world size" } };
  }
  const segments = input.segments === undefined ? 1 : input.segments;
  if (!Number.isInteger(segments) || segments < 1 || segments > 32) {
    return { error: { code: "INVALID_OPTION", message: "bevel segments must be an integer from 1 to 32", hint: "Use 1 for a single chamfer or 2-4 for rounded edges" } };
  }
  const affect = input.affect === undefined ? "edges" : input.affect;
  if (affect !== "edges" && affect !== "vertices") {
    return { error: { code: "INVALID_OPTION", message: "bevel affect must be 'edges' or 'vertices'", hint: "Use edges (default) or vertices" } };
  }
  return { options: { width: input.width, segments: segments, affect: affect } };
}

function validateInset(input) {
  if (!isNum(input.thickness) || input.thickness <= 0) {
    return { error: { code: "INVALID_OPTION", message: "inset thickness must be a positive number in metres", hint: "Pass thickness > 0, scaled to the target's world size" } };
  }
  const depth = input.depth === undefined ? 0 : input.depth;
  if (!isNum(depth)) {
    return { error: { code: "INVALID_OPTION", message: "inset depth must be a finite number in metres", hint: "Omit depth for a flat inset or pass positive/negative metres along the face normal" } };
  }
  const individual = input.individual === undefined ? false : input.individual;
  if (typeof individual !== "boolean") {
    return { error: { code: "INVALID_OPTION", message: "inset individual must be a boolean", hint: "Use false to inset the selected face region as one or true for each face separately" } };
  }
  return { options: { thickness: input.thickness, depth: depth, individual: individual } };
}

function validateExtrude(input, selectionRaw) {
  if (selectionRaw === undefined) {
    return { error: { code: "INVALID_SELECTION", message: "extrude requires an explicit face selection", hint: "Pass selection with by region, normal or connectivity covering at least one face" } };
  }
  if (!isVec3(input.offset)) {
    return { error: { code: "INVALID_OPTION", message: "extrude offset must be a finite [x,y,z] vector in metres", hint: "Pass the world-space extrusion displacement" } };
  }
  const len = Math.sqrt(input.offset[0] * input.offset[0] + input.offset[1] * input.offset[1] + input.offset[2] * input.offset[2]);
  if (!Number.isFinite(len) || len < 1e-12) {
    return { error: { code: "INVALID_OPTION", message: "extrude offset must be nonzero", hint: "Pass a nonzero displacement vector in metres" } };
  }
  const scale = input.scale === undefined ? 1 : input.scale;
  if (!isNum(scale) || scale <= 0) {
    return { error: { code: "INVALID_OPTION", message: "extrude scale must be a positive number", hint: "Omit scale or pass a value greater than zero" } };
  }
  return { options: { offset: copyVec3(input.offset), scale: scale } };
}

function validateMirror(input) {
  if (!isObj(input.plane)) {
    return { error: { code: "INVALID_OPTION", message: "mirror plane must be an object with normal and optional point", hint: "Use plane:{point:[x,y,z], normal:[x,y,z]} in world metres" } };
  }
  const unknown = checkKeys(input.plane, ["point", "normal"], "plane", "mirror plane");
  if (unknown) return { error: unknown };
  if (!isVec3(input.plane.normal)) {
    return { error: { code: "INVALID_OPTION", message: "mirror plane normal must be a finite [x,y,z] vector", hint: "Pass a nonzero world-space plane normal" } };
  }
  const len = Math.sqrt(input.plane.normal[0] * input.plane.normal[0] + input.plane.normal[1] * input.plane.normal[1] + input.plane.normal[2] * input.plane.normal[2]);
  if (!Number.isFinite(len) || len < 1e-12) {
    return { error: { code: "INVALID_OPTION", message: "mirror plane normal must be nonzero", hint: "Use a plane normal such as [1,0,0]" } };
  }
  let point = [0, 0, 0];
  if (input.plane.point !== undefined) {
    if (!isVec3(input.plane.point)) return { error: { code: "INVALID_OPTION", message: "mirror plane point must be a finite [x,y,z] vector in metres", hint: "Omit point for the world origin or pass a point on the mirror plane" } };
    point = copyVec3(input.plane.point);
  }
  const duplicate = input.duplicate === undefined ? true : input.duplicate;
  if (typeof duplicate !== "boolean") {
    return { error: { code: "INVALID_OPTION", message: "mirror duplicate must be a boolean", hint: "Use true to add a mirrored copy or false to reflect selected vertices in place" } };
  }
  return { options: { point: point, normal: [clean(input.plane.normal[0] / len), clean(input.plane.normal[1] / len), clean(input.plane.normal[2] / len)], duplicate: duplicate } };
}

function validateBoolean(input, objects, target) {
  if (typeof input.operand !== "string" || input.operand.length === 0) {
    return { error: { code: "INVALID_OPTION", message: "boolean operand must be a nonempty string bk_id", hint: "Pass operand as the unique string bk_id of the second mesh" } };
  }
  if (input.operation !== "union" && input.operation !== "difference" && input.operation !== "intersect") {
    return { error: { code: "INVALID_OPTION", message: "boolean operation must be union, difference or intersect", hint: "Pass operation: union, difference or intersect" } };
  }
  const found = resolveTarget(objects, input.operand, "operand");
  if (found.error) return found;
  if (found.ob === target) {
    return { error: { code: "INVALID_OPTION", message: "boolean operand must be a different mesh from target", hint: "Use two distinct part ids" } };
  }
  return { options: { operand: found.ob, operation: input.operation } };
}

function mirrorDataLoss(target, me) {
  const groups = [];
  if (target.vertex_groups !== null && target.vertex_groups !== undefined && target.vertex_groups.length > 0) {
    for (const group of target.vertex_groups) groups.push(group.name);
  }
  const shapeKeys = [];
  if (me.shape_keys !== null && me.shape_keys !== undefined) {
    for (const block of me.shape_keys.key_blocks) shapeKeys.push(block.name);
    if (shapeKeys.length === 0) shapeKeys.push("shape_keys");
  }
  const uvNames = new Set();
  for (const layer of me.uv_layers) uvNames.add(layer.name);
  const attributes = [];
  for (const attr of me.attributes) {
    const name = attr.name;
    if (typeof name !== "string") continue;
    if (attr.is_internal || attr.is_required) continue;
    if (name === "sharp_face" || name === "material_index" || uvNames.has(name)) continue;
    attributes.push(name);
  }
  const customNormals = !!me.has_custom_normals;
  if (groups.length === 0 && shapeKeys.length === 0 && attributes.length === 0 && !customNormals) return null;
  const found = [];
  if (groups.length > 0) found.push("vertex groups [" + groups.join(", ") + "]");
  if (shapeKeys.length > 0) found.push("shape keys [" + shapeKeys.join(", ") + "]");
  if (attributes.length > 0) found.push("attributes [" + attributes.join(", ") + "]");
  if (customNormals) found.push("custom normals");
  const details = {};
  if (groups.length > 0) details.vertex_groups = groups;
  if (shapeKeys.length > 0) details.shape_keys = shapeKeys;
  if (attributes.length > 0) details.attributes = attributes;
  if (customNormals) details.custom_normals = true;
  return {
    message: "mirror rebuild would discard unsupported target data on '" + target.name + "': " + found.join(", "),
    hint: "Remove vertex groups, shape keys, user attributes or custom normals before mirroring, or mirror a plain copy; the rebuild preserves geometry, face material assignments, smooth flags, UV layers and mesh custom properties.",
    details: details,
  };
}

function bevelWorldScale(rawM, scale, actionName) {
  const label = actionName === undefined ? "bevel" : actionName;
  const lx = Math.sqrt(rawM[0] * rawM[0] + rawM[4] * rawM[4] + rawM[8] * rawM[8]);
  const ly = Math.sqrt(rawM[1] * rawM[1] + rawM[5] * rawM[5] + rawM[9] * rawM[9]);
  const lz = Math.sqrt(rawM[2] * rawM[2] + rawM[6] * rawM[6] + rawM[10] * rawM[10]);
  const meanRaw = (lx + ly + lz) / 3;
  if (!Number.isFinite(meanRaw) || meanRaw < 1e-12) return { error: "no_scale" };
  const widthScale = meanRaw * scale;
  if (!Number.isFinite(widthScale) || widthScale < 1e-12) return { error: "no_scale" };
  const tolerance = 1e-5;
  const nonUniform =
    Math.abs(lx - ly) > tolerance * meanRaw ||
    Math.abs(ly - lz) > tolerance * meanRaw ||
    Math.abs(lx - lz) > tolerance * meanRaw;
  const dot01 = (rawM[0] * rawM[1] + rawM[4] * rawM[5] + rawM[8] * rawM[9]) / (lx * ly);
  const dot02 = (rawM[0] * rawM[2] + rawM[4] * rawM[6] + rawM[8] * rawM[10]) / (lx * lz);
  const dot12 = (rawM[1] * rawM[2] + rawM[5] * rawM[6] + rawM[9] * rawM[10]) / (ly * lz);
  const sheared = Math.abs(dot01) > tolerance || Math.abs(dot02) > tolerance || Math.abs(dot12) > tolerance;
  if (nonUniform || sheared) {
    const kinds = [];
    if (nonUniform) kinds.push("nonuniform");
    if (sheared) kinds.push("sheared");
    const scales = [lx * scale, ly * scale, lz * scale].map((value) => clean(Number(value.toFixed(6))));
    return {
      error: "transform",
      kinds: kinds,
      message: label + " requires a uniform, unsheared world transform; target transform is " + kinds.join(" and ") + " (world scale per local axis " + scales.join(", ") + ", axis dots " + [dot01, dot02, dot12].map((value) => clean(Number(value.toFixed(6)))).join(", ") + ")",
    };
  }
  return { widthScale: widthScale };
}

function rebuildMirror(target, g, rawM, scale, resolved, options, flags) {
  const oldMe = target.data;
  const inv = invertAffine(rawM);
  const normal = options.normal;
  const point = options.point;
  const oldVerts = new Array(g.nv);
  for (let i = 0; i < g.nv; i++) oldVerts[i] = [g.co[3 * i], g.co[3 * i + 1], g.co[3 * i + 2]];
  const reflectLocal = (x, y, z) => {
    const w = worldPointM(rawM, x, y, z, scale);
    const d = (w[0] - point[0]) * normal[0] + (w[1] - point[1]) * normal[1] + (w[2] - point[2]) * normal[2];
    const rx = (w[0] - 2 * d * normal[0]) / scale;
    const ry = (w[1] - 2 * d * normal[1]) / scale;
    const rz = (w[2] - 2 * d * normal[2]) / scale;
    return [
      inv[0] * rx + inv[1] * ry + inv[2] * rz + inv[3],
      inv[4] * rx + inv[5] * ry + inv[6] * rz + inv[7],
      inv[8] * rx + inv[9] * ry + inv[10] * rz + inv[11],
    ];
  };

  const oldFaces = [];
  const matIndex = [];
  const smooth = [];
  for (let fi = 0; fi < g.nf; fi++) {
    const start = g.polyStart[fi], total = g.polyTotal[fi];
    const face = [];
    if (start >= 0 && total > 0 && start + total <= g.nl) {
      for (let k = 0; k < total; k++) face.push(g.loopVert[start + k]);
    }
    oldFaces.push(face);
    matIndex.push(oldMe.polygons[fi].material_index);
    smooth.push(!!oldMe.polygons[fi].use_smooth);
  }
  const oldUv = [];
  for (let li = 0; li < oldMe.uv_layers.length; li++) {
    const layer = oldMe.uv_layers[li];
    const data = new Float32Array(g.nl * 2);
    if (g.nl > 0) layer.data.foreach_get("uv", data);
    oldUv.push({ name: layer.name, data: data });
  }

  const verts = oldVerts.map((v) => [v[0], v[1], v[2]]);
  const faces = [];
  const faceMat = [];
  const faceSmooth = [];
  const faceSource = [];
  let mirroredVertices = 0;

  if (options.duplicate) {
    for (let fi = 0; fi < g.nf; fi++) {
      faces.push(oldFaces[fi].slice());
      faceMat.push(matIndex[fi]);
      faceSmooth.push(smooth[fi]);
      faceSource.push({ fi: fi, reverse: false });
    }
    const mapping = new Map();
    const sortedFaces = resolved.faces.slice().sort((a, b) => a - b);
    for (const fi of sortedFaces) {
      for (const vi of oldFaces[fi]) {
        if (!mapping.has(vi)) {
          mapping.set(vi, verts.length);
          const p = reflectLocal(oldVerts[vi][0], oldVerts[vi][1], oldVerts[vi][2]);
          verts.push(p);
        }
      }
    }
    mirroredVertices = mapping.size;
    for (const fi of sortedFaces) {
      const src = oldFaces[fi];
      const mirrored = [];
      for (let k = src.length - 1; k >= 0; k--) mirrored.push(mapping.get(src[k]));
      faces.push(mirrored);
      faceMat.push(matIndex[fi]);
      faceSmooth.push(smooth[fi]);
      faceSource.push({ fi: fi, reverse: true });
    }
  } else {
    for (const vi of resolved.verts) {
      const p = reflectLocal(oldVerts[vi][0], oldVerts[vi][1], oldVerts[vi][2]);
      verts[vi] = p;
    }
    mirroredVertices = resolved.verts.length;
    const selectedFaces = new Set(resolved.faces);
    for (let fi = 0; fi < g.nf; fi++) {
      const reverse = selectedFaces.has(fi);
      const src = oldFaces[fi];
      const face = reverse ? src.slice().reverse() : src.slice();
      faces.push(face);
      faceMat.push(matIndex[fi]);
      faceSmooth.push(smooth[fi]);
      faceSource.push({ fi: fi, reverse: reverse });
    }
  }

  const edgeList = [];
  const edgeSeen = new Map();
  const addEdge = (a, b) => {
    if (a === b) return;
    const key = edgeKey(a, b);
    if (edgeSeen.has(key)) return;
    const pair = a < b ? [a, b] : [b, a];
    edgeSeen.set(key, pair);
    edgeList.push(pair);
  };
  for (let ei = 0; ei < g.ne; ei++) addEdge(g.edgeVerts[2 * ei], g.edgeVerts[2 * ei + 1]);
  for (const face of faces) {
    for (let k = 0; k < face.length; k++) addEdge(face[k], face[(k + 1) % face.length]);
  }

  const newMe = D.meshes.new(oldMe.name + "_bk_mirror");
  newMe.from_pydata(verts, edgeList, faces);
  newMe.update();
  for (const mat of oldMe.materials) newMe.materials.append(mat);
  const materialIndices = new Int32Array(faceMat);
  newMe.polygons.foreach_set("material_index", materialIndices);
  for (let fi = 0; fi < newMe.polygons.length && fi < faceSmooth.length; fi++) {
    newMe.polygons[fi].use_smooth = faceSmooth[fi];
  }
  for (const layer of oldUv) {
    const targetLayer = newMe.uv_layers.new({ name: layer.name });
    for (let fi = 0; fi < newMe.polygons.length && fi < faceSource.length; fi++) {
      const source = faceSource[fi];
      const srcStart = g.polyStart[source.fi];
      const dstStart = newMe.polygons[fi].loop_start;
      const total = newMe.polygons[fi].loop_total;
      for (let k = 0; k < total; k++) {
        const srcK = source.reverse ? total - 1 - k : k;
        const srcLoop = srcStart + srcK;
        const dstLoop = dstStart + k;
        targetLayer.data[dstLoop].uv.x = layer.data[2 * srcLoop];
        targetLayer.data[dstLoop].uv.y = layer.data[2 * srcLoop + 1];
      }
    }
  }
  if (typeof oldMe.keys === "function") {
    const keys = oldMe.keys();
    for (let i = 0; i < keys.length; i++) newMe[keys[i]] = oldMe[keys[i]];
  }
  target.data = newMe;
  removeUnusedMesh(oldMe, newMe);
  restoreFlags(newMe, flags);
  newMe.update();
  C.view_layer.update();
  return { mirroredVertices: mirroredVertices, mirroredFaces: resolved.faces.length };
}

async function run() {
  const input = typeof params === "undefined" || params === null ? {} : params;
  if (!isObj(input)) {
    return fail(null, "INVALID_PARAMS", "params must be a JSON object", "Pass action, target and selection as params to script.run");
  }
  const action = input.action;
  if (typeof action !== "string" || ACTIONS.indexOf(action) === -1) {
    return fail(typeof action === "string" ? action : null, "INVALID_PARAMS", "unknown or missing action '" + String(action) + "'", "Use action: preview, transform, bevel, extrude, mirror, boolean, inset or save_selection");
  }
  const unknown = checkKeys(input, ALLOWED_KEYS[action], "top-level", "for action " + action);
  if (unknown) return fail(action, unknown.code, unknown.message, unknown.hint);

  C.view_layer.update();
  const scale = unitScale();
  const objects = sceneObjects();

  const targetFound = resolveTarget(objects, input.target, "target");
  if (targetFound.error) return fail(action, targetFound.error.code, targetFound.error.message, targetFound.error.hint, targetFound.error.details);
  const target = targetFound.ob;
  const meta = targetInfo(target);
  const rawM = readMatrix4(target);
  const zeroAxes = zeroScaleAxes(rawM);
  if (zeroAxes.length > 0) {
    return fail(
      action,
      "INVALID_TARGET",
      "target world transform has zero scale on local axis " + zeroAxes.join(", ") + "; selections and edits require nonzero scale on every local axis",
      "Restore nonzero object and parent scale on X, Y and Z before selecting or editing",
      { zero_scale_axes: zeroAxes },
      meta
    );
  }

  let selDesc;
  const selectionProvided = input.selection !== undefined;
  if ((action === "extrude" || action === "save_selection") && !selectionProvided) {
    return fail(action, "INVALID_SELECTION", action + " requires an explicit selection", "Pass selection with a selector such as material, normal, region or part", undefined, meta);
  }
  if (action === "boolean") {
    if (selectionProvided) {
      const validated = validateSelection(input.selection);
      if (validated.error) return fail(action, validated.error.code, validated.error.message, validated.error.hint, undefined, meta);
      if (validated.desc.by !== "part") {
        return fail(action, "SELECTION_NOT_APPLICABLE", "boolean acts on whole meshes, not a vertex/face selection", "Omit selection or use {by:'part'}; use transform, bevel, extrude or mirror for selections", undefined, meta);
      }
      selDesc = validated.desc;
    } else {
      selDesc = { by: "part" };
    }
  } else {
    if (!selectionProvided && action !== "extrude") {
      selDesc = { by: "part" };
    } else {
      const validated = validateSelection(input.selection);
      if (validated.error) return fail(action, validated.error.code, validated.error.message, validated.error.hint, undefined, meta);
      selDesc = validated.desc;
    }
  }
  if (action === "extrude" && selDesc.by === "part") {
    return fail(action, "SELECTION_NOT_APPLICABLE", "extrude requires a face selection, not the whole part", "Pass selection by region, normal or connectivity covering faces", undefined, meta);
  }

  let options;
  if (action === "transform") {
    const v = validateTransform(input);
    if (v.error) return fail(action, v.error.code, v.error.message, v.error.hint, undefined, meta);
    options = v.options;
  } else if (action === "bevel") {
    const v = validateBevel(input);
    if (v.error) return fail(action, v.error.code, v.error.message, v.error.hint, undefined, meta);
    options = v.options;
  } else if (action === "extrude") {
    const v = validateExtrude(input, input.selection);
    if (v.error) return fail(action, v.error.code, v.error.message, v.error.hint, undefined, meta);
    options = v.options;
  } else if (action === "mirror") {
    const v = validateMirror(input);
    if (v.error) return fail(action, v.error.code, v.error.message, v.error.hint, undefined, meta);
    options = v.options;
  } else if (action === "boolean") {
    const v = validateBoolean(input, objects, target);
    if (v.error) return fail(action, v.error.code, v.error.message, v.error.hint, undefined, meta);
    options = v.options;
  } else if (action === "inset") {
    const v = validateInset(input);
    if (v.error) return fail(action, v.error.code, v.error.message, v.error.hint, undefined, meta);
    options = v.options;
  } else if (action === "save_selection") {
    const v = validateSelectionName(input.name, "save_selection name");
    if (v.error) return fail(action, "INVALID_OPTION", v.error.message, v.error.hint, undefined, meta);
    options = { name: v.name };
  }

  const invRawM = invertAffine(rawM);
  const g = readGeometry(target.data);
  const pts = worldPoints(g, rawM, scale);
  const adj = buildEdgeMapAndAdjacency(g);
  const normals = faceNormals(g);
  const resolved = resolveSelection(g, rawM, scale, selDesc, pts, normals, adj, materialSlotNames(target), invRawM, target);
  if (resolved.error) return fail(action, resolved.error.code, resolved.error.message, resolved.error.hint, undefined, meta);
  const selectedTotal = resolved.verts.length + resolved.edges.length + resolved.faces.length;
  if (selectedTotal === 0) {
    return fail(action, "EMPTY_SELECTION", "selection " + selDesc.by + " matched no geometry on target '" + input.target + "'", emptySelectionHint(selDesc, resolved.note), undefined, meta);
  }
  const built = summarize(g, resolved, pts);
  const summary = built.summary;
  const samples = built.samples;

  if (action === "preview") {
    return success(action, target, selDesc, summary, samples, undefined);
  }

  if (action === "save_selection") {
    const saved = readSavedSelections(target);
    if (saved.error) return fail(action, saved.error.code, saved.error.message, saved.error.hint, undefined, meta);
    const next = {};
    for (const key of Object.keys(saved.selections)) next[key] = saved.selections[key];
    next[options.name] = selDesc;
    target["bk_selections"] = JSON.stringify(next);
    C.view_layer.update();
    return success(action, target, selDesc, summary, samples, {
      name: options.name,
      selection: selDesc,
      saved: Object.keys(next).sort(),
    });
  }

  if (action === "transform") {
    const scope = selectionProvided && selDesc.by !== "part" ? "vertices" : "object";
    const pivot = options.pivot !== null
      ? options.pivot
      : [
          clean((summary.bounds.min[0] + summary.bounds.max[0]) / 2),
          clean((summary.bounds.min[1] + summary.bounds.max[1]) / 2),
          clean((summary.bounds.min[2] + summary.bounds.max[2]) / 2),
        ];
    if (scope === "vertices" && invRawM === null) {
      return fail(action, "INVALID_TARGET", "target world matrix is singular and cannot map vertex transforms", "Apply object scale or fix the parent transform before editing vertices", undefined, meta);
    }
    const pivotBu = [pivot[0] / scale, pivot[1] / scale, pivot[2] / scale];
    const translateBu = [options.translate[0] / scale, options.translate[1] / scale, options.translate[2] / scale];
    let t = translation4(translateBu[0], translateBu[1], translateBu[2]);
    t = mul4(t, translation4(pivotBu[0], pivotBu[1], pivotBu[2]));
    if (options.rotate !== null) t = mul4(t, rotation4(options.rotate.axis, options.rotate.angle_deg));
    t = mul4(t, scale4(options.scale[0], options.scale[1], options.scale[2]));
    t = mul4(t, translation4(-pivotBu[0], -pivotBu[1], -pivotBu[2]));
    let moved;
    if (scope === "object") {
      const newWorld = mul4(t, rawM);
      const oldBasis = readMatrixProperty(target.matrix_basis);
      const invOldBasis = invertAffine(oldBasis);
      let prefixInverse = null;
      if (invOldBasis !== null) {
        const prefix = mul4(rawM, invOldBasis);
        prefixInverse = invertAffine(prefix);
      }
      if (prefixInverse !== null && !isTrsLinear(mul4(prefixInverse, newWorld))) {
        return fail(
          action,
          "UNREPRESENTABLE_TRANSFORM",
          "transform would require shear in the target local basis, which Baku object transforms cannot represent",
          "Use a vertex selection to apply the transform to geometry, align object/parent/local axes, or split the scale and rotation so the local basis stays orthogonal",
          undefined,
          meta
        );
      }
      target.matrix_world = Matrix(nested4(newWorld));
      C.view_layer.update();
      if (!matricesNear(readMatrix4(target), newWorld)) {
        throw new Error("edit.js: transform cannot be represented by Baku object transforms (matrix changed after update); use a vertex selection or align axes and parent scale");
      }
      moved = g.nv;
    } else {
      const localDelta = mul4(invRawM, mul4(t, rawM));
      ensureSingleUser(target);
      const me = target.data;
      const co = new Float32Array(g.nv * 3);
      me.vertices.foreach_get("co", co);
      for (const vi of resolved.verts) {
        const x = co[3 * vi], y = co[3 * vi + 1], z = co[3 * vi + 2];
        co[3 * vi] = localDelta[0] * x + localDelta[1] * y + localDelta[2] * z + localDelta[3];
        co[3 * vi + 1] = localDelta[4] * x + localDelta[5] * y + localDelta[6] * z + localDelta[7];
        co[3 * vi + 2] = localDelta[8] * x + localDelta[9] * y + localDelta[10] * z + localDelta[11];
      }
      me.vertices.foreach_set("co", co);
      me.update();
      C.view_layer.update();
      moved = resolved.verts.length;
    }
    return success(action, target, selDesc, summary, samples, {
      scope: scope,
      moved_vertices: moved,
      pivot: copyVec3(pivot),
      after: objectStats(target, scale),
    });
  }

  if (action === "bevel") {
    const useEdges = options.affect === "edges";
    const selection = useEdges ? resolved.edges : resolved.verts;
    if (selection.length === 0) {
      return fail(
        action,
        "SELECTION_NOT_APPLICABLE",
        "bevel " + options.affect + " matched no " + options.affect + " on target '" + input.target + "'",
        useEdges ? "Choose a selection with edges (edge_angle, region, normal, connectivity or part) or set affect:'vertices'" : "Choose a selection with vertices",
        undefined,
        meta
      );
    }
    const worldScale = bevelWorldScale(rawM, scale);
    if (worldScale.error === "no_scale") {
      return fail(action, "INVALID_TARGET", "target world matrix has no usable length scale for bevel width", "Fix object/parent scale before beveling", undefined, meta);
    }
    if (worldScale.error === "transform") {
      return fail(
        action,
        "UNSUPPORTED_BEVEL_TRANSFORM",
        worldScale.message,
        "Apply nonuniform object/parent scale or remove the sheared local/parent rotation before beveling so the requested width is exact in metres; alternatively use a uniformly scaled target",
        undefined,
        meta
      );
    }
    const widthLocal = options.width / worldScale.widthScale;
    const flags = captureFlags(target.data);
    ensureSingleUser(target);
    const op = {
      op: "bevel",
      offset: widthLocal,
      segments: options.segments,
      affect: useEdges ? "EDGES" : "VERTICES",
      selection: useEdges ? { edges: resolved.edges } : { verts: resolved.verts },
    };
    const applied = await ba.mesh.bmesh_ops({ object: target.name, ops: [op] });
    restoreFlags(target.data, flags);
    C.view_layer.update();
    return success(action, target, selDesc, summary, samples, {
      width: options.width,
      segments: options.segments,
      affect: options.affect,
      after: {
        vertices: applied.vertices,
        edges: applied.edges,
        faces: applied.polygons,
        bounds: objectStats(target, scale).bounds,
      },
    });
  }

  if (action === "extrude") {
    if (resolved.faces.length === 0) {
      return fail(
        action,
        "SELECTION_NOT_APPLICABLE",
        "extrude selection matched " + resolved.verts.length + " vertices and 0 faces on target '" + input.target + "'",
        "Use a face-producing selection: a region enclosing all face vertices, a normal selection, or connectivity of a face island",
        undefined,
        meta
      );
    }
    if (invRawM === null) {
      return fail(action, "INVALID_TARGET", "target world matrix is singular and cannot map extrusion offset", "Fix object/parent scale before extruding", undefined, meta);
    }
    const vx = options.offset[0] / scale, vy = options.offset[1] / scale, vz = options.offset[2] / scale;
    const localOffset = [
      invRawM[0] * vx + invRawM[1] * vy + invRawM[2] * vz,
      invRawM[4] * vx + invRawM[5] * vy + invRawM[6] * vz,
      invRawM[8] * vx + invRawM[9] * vy + invRawM[10] * vz,
    ];
    const flags = captureFlags(target.data);
    ensureSingleUser(target);
    const applied = await ba.mesh.bmesh_ops({
      object: target.name,
      ops: [{ op: "extrude", offset: localOffset, scale: options.scale, selection: { faces: resolved.faces } }],
    });
    restoreFlags(target.data, flags);
    C.view_layer.update();
    return success(action, target, selDesc, summary, samples, {
      offset: options.offset,
      scale: options.scale,
      after: {
        vertices: applied.vertices,
        edges: applied.edges,
        faces: applied.polygons,
        bounds: objectStats(target, scale).bounds,
      },
    });
  }

  if (action === "mirror") {
    if (options.duplicate && resolved.faces.length === 0) {
      return fail(
        action,
        "SELECTION_NOT_APPLICABLE",
        "mirror duplicate selection matched 0 faces on target '" + input.target + "'",
        "Use a face-producing selection or set duplicate:false to reflect selected vertices in place",
        undefined,
        meta
      );
    }
    if (!options.duplicate && resolved.verts.length === 0) {
      return fail(action, "EMPTY_SELECTION", "mirror selection matched no vertices", "Select vertices to reflect in place", undefined, meta);
    }
    if (invRawM === null) {
      return fail(action, "INVALID_TARGET", "target world matrix is singular and cannot mirror geometry", "Fix object/parent scale before mirroring", undefined, meta);
    }
    const dataLoss = mirrorDataLoss(target, target.data);
    if (dataLoss !== null) {
      return fail(action, "UNSUPPORTED_MIRROR_DATA", dataLoss.message, dataLoss.hint, dataLoss.details, meta);
    }
    const flags = captureFlags(target.data);
    const mirrored = rebuildMirror(target, g, rawM, scale, resolved, options, flags);
    return success(action, target, selDesc, summary, samples, {
      plane: { point: options.point, normal: options.normal },
      duplicate: options.duplicate,
      mirrored_vertices: mirrored.mirroredVertices,
      mirrored_faces: mirrored.mirroredFaces,
      after: objectStats(target, scale),
    });
  }

  if (action === "boolean") {
    const operand = options.operand;
    if (g.nv === 0 || g.nf === 0) {
      return fail(action, "EMPTY_SELECTION", "target '" + input.target + "' has no faces for boolean", "Use a closed mesh target with vertices and faces", undefined, meta);
    }
    const operandGeom = readGeometry(operand.data);
    if (operandGeom.nv === 0 || operandGeom.nf === 0) {
      return fail(action, "SELECTION_NOT_APPLICABLE", "boolean operand '" + input.operand + "' has no faces", "Choose a second mesh with geometry for the boolean", undefined, meta);
    }
    const flags = captureFlags(target.data);
    ensureSingleUser(target);
    const workData = target.data;
    const priorModifiers = [];
    for (const mod of Array.from(target.modifiers)) {
      priorModifiers.push({ mod: mod, show: mod.show_viewport });
      mod.show_viewport = false;
    }
    let tempMod = null;
    let newMesh = null;
    let counts = null;
    try {
      tempMod = target.modifiers.new("BakuKitBoolean", "BOOLEAN");
      tempMod.operation = options.operation.toUpperCase();
      tempMod.object = operand;
      tempMod.solver = "EXACT";
      C.view_layer.update();
      const evaluated = target.evaluated_get(C.evaluated_depsgraph_get());
      const tempMesh = evaluated.to_mesh();
      try {
        newMesh = tempMesh.copy();
        counts = { vertices: tempMesh.vertices.length, faces: tempMesh.polygons.length };
      } finally {
        evaluated.to_mesh_clear();
      }
    } finally {
      if (tempMod !== null) target.modifiers.remove(tempMod);
      for (const prior of priorModifiers) prior.mod.show_viewport = prior.show;
      C.view_layer.update();
    }
    target.data = newMesh;
    removeUnusedMesh(workData, newMesh);
    restoreFlags(newMesh, flags);
    newMesh.update();
    C.view_layer.update();
    return success(action, target, selDesc, summary, samples, {
      operation: options.operation,
      operand: targetInfo(operand),
      after: {
        vertices: counts.vertices,
        edges: newMesh.edges.length,
        faces: counts.faces,
        bounds: objectStats(target, scale).bounds,
      },
    });
  }

  if (action === "inset") {
    if (resolved.faces.length === 0) {
      return fail(
        action,
        "SELECTION_NOT_APPLICABLE",
        "inset selection matched " + resolved.verts.length + " vertices, " + resolved.edges.length + " edges and 0 faces on target '" + input.target + "'",
        "Choose a face-producing selection such as material, normal, connectivity or region",
        undefined,
        meta
      );
    }
    if (!options.individual && options.depth === 0 && !faceRegionHasBoundary(g, adj, resolved.faces)) {
      return fail(
        action,
        "INVALID_OPTION",
        "inset with individual:false and depth 0 cannot change a face region with no boundary edges",
        "Set individual:true to inset each face separately, or pass a nonzero depth; the target was not modified",
        undefined,
        meta
      );
    }
    const worldScale = bevelWorldScale(rawM, scale, "inset");
    if (worldScale.error === "no_scale") {
      return fail(action, "INVALID_TARGET", "target world matrix has no usable length scale for inset thickness", "Fix object/parent scale before insetting", undefined, meta);
    }
    if (worldScale.error === "transform") {
      return fail(
        action,
        "UNSUPPORTED_INSET_TRANSFORM",
        worldScale.message,
        "Apply nonuniform object/parent scale or remove the sheared local/parent rotation before insetting so the requested thickness and depth are exact in metres; alternatively use a uniformly scaled target",
        undefined,
        meta
      );
    }
    const thicknessLocal = options.thickness / worldScale.widthScale;
    const depthLocal = options.depth / worldScale.widthScale;
    const flags = captureFlags(target.data);
    ensureSingleUser(target);
    const applied = await ba.mesh.bmesh_ops({
      object: target.name,
      ops: [{
        op: "inset",
        selection: { faces: resolved.faces },
        thickness: thicknessLocal,
        depth: depthLocal,
        individual: options.individual,
      }],
    });
    restoreFlags(target.data, flags);
    C.view_layer.update();
    return success(action, target, selDesc, summary, samples, {
      thickness: options.thickness,
      depth: options.depth,
      individual: options.individual,
      selected_faces: resolved.faces.length,
      after: {
        vertices: applied.vertices,
        edges: applied.edges,
        faces: applied.polygons,
        bounds: objectStats(target, scale).bounds,
      },
    });
  }

  return fail(action, "INVALID_PARAMS", "unhandled action", "Use a supported action");
}

return await run();
