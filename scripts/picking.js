// Baku Kit picking and preview passes (Psychoscript, run with ba script.run --params JSON).
//
// Coordinates: metres, Z up, front looks +Y from -Y. Camera framing, view
// basis, focus matching, METRIC scale_length conversion and part identity
// reuse scripts/preview.js and scripts/inspect.js. Only evaluated visible MESH
// parts are included. Nothing here mutates the scene, selection flags or files
// other than requested preview PNGs written from temporary Image datablocks.
//
// action: "preview" | "pick" | "box" | "selection"
// preview params: view, target, ortho_scale OR lens + distance, optional
//   resolution (16..8192, default 1024), focus (string|number bk_id), passes
//   (ordinary subset of id, depth, normal, silhouette; or section alone),
//   out_dir (required when passes is non-empty), prefix (default "picking"),
//   section ({plane:{origin,normal}|axis+value, keep:"negative"|"positive"}
//   required and only allowed for the section pass).
// pick params: state from preview, optional complete camera override
//   (view,target,ortho_scale OR lens+distance,resolution?,focus?), point [x,y]
//   in top-left continuous pixel coordinates.
// box params: state, optional camera override, rect [x0,y0,x1,y1] top-left
//   half-open pixel rectangle, sampled at pixel centres.
// selection params: state, optional camera override, and either point or rect;
//   returns world region selector(s) only when the region provably selects the
//   exact picked/visible base faces, their edges and vertices, and is accepted
//   by scripts/edit.js / `bk select`. Modifier-deformed geometry rejects with
//   UNMAPPABLE_BASE_SELECTION; approximate region matches reject with
//   INEXACT_REGION_SELECTION.
//
// Preview returns state {schema, preview_kind, pickable, section,
// section_token, token, frame, subframe, resolution, projection_token,
// geometry_token, camera_token, camera, geometry}. Section previews are never
// pickable and bind plane plus keep in their tokens. Pick, box and selection
// verify state integrity and staleness before use.

const STATE_SCHEMA = "bk-picking-state/2";
const PASS_NAMES = ["id", "depth", "normal", "silhouette", "section"];
const ACTIONS = ["preview", "pick", "box", "selection"];
const CAMERA_KEYS = ["view", "target", "ortho_scale", "lens", "distance", "resolution", "focus"];
const ALLOWED_KEYS = {
  preview: ["action", "view", "target", "ortho_scale", "lens", "distance", "resolution", "focus", "passes", "out_dir", "prefix", "section"],
  pick: ["action", "state", "point", "view", "target", "ortho_scale", "lens", "distance", "resolution", "focus"],
  box: ["action", "state", "rect", "view", "target", "ortho_scale", "lens", "distance", "resolution", "focus"],
  selection: ["action", "state", "point", "rect", "view", "target", "ortho_scale", "lens", "distance", "resolution", "focus"],
};
const VIEWS = {
  front: [0, -1, 0],
  back: [0, 1, 0],
  left: [-1, 0, 0],
  right: [1, 0, 0],
  top: [0, 0, 1],
  bottom: [0, 0, -1],
  isometric: [1, -1, 1],
};
let imageCounter = 0;

const isObj = (value) => value !== null && typeof value === "object" && !Array.isArray(value);
const isNum = (value) => typeof value === "number" && Number.isFinite(value);
const isVec3 = (value) => Array.isArray(value) && value.length === 3 && isNum(value[0]) && isNum(value[1]) && isNum(value[2]);
const clean = (value) => (value === 0 ? 0 : value);

function errorResult(action, code, message, hint, details, extra) {
  const out = {
    ok: false,
    action: typeof action === "string" ? action : null,
    read_only: action === "preview" || action === "pick" || action === "box" || action === "selection",
    changed: false,
    error: { code, message, hint },
  };
  if (details !== undefined) out.error.details = details;
  if (extra) {
    for (const key of Object.keys(extra)) out[key] = extra[key];
  }
  return out;
}

function checkKeys(object, allowed, label, hint, action) {
  for (const key of Object.keys(object)) {
    if (allowed.indexOf(key) === -1) {
      return errorResult(action || null, "INVALID_PARAMS", "unknown " + label + " parameter '" + key + "'", hint + "; allowed keys: " + allowed.join(", "));
    }
  }
  return null;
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

function hasKey(block, key) {
  try {
    return block !== null && block !== undefined && typeof block.keys === "function" && block.keys().includes(key);
  } catch (error) {
    return false;
  }
}

function rawProp(block, key) {
  return hasKey(block, key) ? block[key] : undefined;
}

function edgeKey(a, b) {
  return a < b ? a + "," + b : b + "," + a;
}

function hex8(value) {
  return ("00000000" + (value >>> 0).toString(16)).slice(-8);
}

function hashString(text) {
  let h1 = 0x9e3779b9 >>> 0;
  let h2 = 0x85ebca6b >>> 0;
  for (let i = 0; i < text.length; i++) {
    const c = text.charCodeAt(i);
    h1 = Math.imul(h1 ^ c, 0x01000193) >>> 0;
    h2 = Math.imul(h2 ^ c, 0x27d4eb2d) >>> 0;
    h2 = ((h2 << 13) | (h2 >>> 19)) >>> 0;
  }
  h1 = Math.imul(h1 ^ (h1 >>> 16), 0x85ebca6b) >>> 0;
  h2 = Math.imul(h2 ^ (h2 >>> 13), 0xc2b2ae35) >>> 0;
  return hex8(h1) + hex8(h2);
}

function canonNum(value) {
  if (!isNum(value)) return "null";
  let rounded = Math.round(value * 1e9) / 1e9;
  if (rounded === 0) rounded = 0;
  return String(rounded);
}

function canonVec(value) {
  return "[" + canonNum(value[0]) + "," + canonNum(value[1]) + "," + canonNum(value[2]) + "]";
}

const CAMERA_SETTING_KEYS = [
  "view", "target", "mode", "camera_type", "location", "rotation_euler",
  "ortho_scale", "lens_mm", "distance", "sensor_width_mm", "shift_x", "shift_y",
  "clip_start", "clip_end", "resolution", "resolution_x", "resolution_y",
  "frame_m", "pixels_per_meter", "focus",
];
const GEOMETRY_SUMMARY_KEYS = ["unit_scale_length", "focus", "parts", "triangles", "visible_objects"];

function hasOwn(object, key) {
  return Object.prototype.hasOwnProperty.call(object, key);
}

function hasExactKeys(object, keys) {
  if (!isObj(object)) return false;
  const own = Object.keys(object);
  if (own.length !== keys.length) return false;
  for (const key of keys) {
    if (!hasOwn(object, key)) return false;
  }
  return true;
}

function focusKeyForHash(focus) {
  if (focus === null) return "null";
  if (typeof focus === "string") return "s:" + focus;
  return "n:" + canonNum(focus);
}

function canonicalCameraSettings(settings) {
  if (!hasExactKeys(settings, CAMERA_SETTING_KEYS)) return null;
  if (typeof settings.view !== "string" || typeof settings.mode !== "string" || typeof settings.camera_type !== "string") return null;
  if (!isVec3(settings.target) || !isVec3(settings.location) || !isVec3(settings.rotation_euler)) return null;
  if (settings.ortho_scale !== null && !isNum(settings.ortho_scale)) return null;
  if (settings.lens_mm !== null && !isNum(settings.lens_mm)) return null;
  for (const key of ["distance", "sensor_width_mm", "shift_x", "shift_y", "clip_start", "clip_end", "frame_m", "pixels_per_meter"]) {
    if (!isNum(settings[key])) return null;
  }
  if (!(settings.clip_start > 0) || !(settings.clip_end > settings.clip_start)) return null;
  if (!(settings.frame_m > 0) || !(settings.pixels_per_meter > 0)) return null;
  for (const key of ["resolution", "resolution_x", "resolution_y"]) {
    if (!Number.isInteger(settings[key]) || settings[key] < 1) return null;
  }
  if (settings.focus !== null && typeof settings.focus !== "string" && !isNum(settings.focus)) return null;
  const numOrNull = (value) => (value === null ? null : canonNum(value));
  return JSON.stringify([
    settings.view,
    settings.mode,
    settings.camera_type,
    canonVec(settings.target),
    canonVec(settings.location),
    canonVec(settings.rotation_euler),
    numOrNull(settings.ortho_scale),
    numOrNull(settings.lens_mm),
    canonNum(settings.distance),
    canonNum(settings.sensor_width_mm),
    canonNum(settings.shift_x),
    canonNum(settings.shift_y),
    canonNum(settings.clip_start),
    canonNum(settings.clip_end),
    settings.resolution,
    settings.resolution_x,
    settings.resolution_y,
    canonNum(settings.frame_m),
    canonNum(settings.pixels_per_meter),
    focusKeyForHash(settings.focus),
  ]);
}

function canonicalGeometrySummary(geometry) {
  if (!hasExactKeys(geometry, GEOMETRY_SUMMARY_KEYS)) return null;
  if (!isNum(geometry.unit_scale_length) || !(geometry.unit_scale_length > 0)) return null;
  if (geometry.focus !== null && typeof geometry.focus !== "string" && !isNum(geometry.focus)) return null;
  if (!Number.isInteger(geometry.parts) || geometry.parts < 0) return null;
  if (!Number.isInteger(geometry.triangles) || geometry.triangles < 0) return null;
  if (!Array.isArray(geometry.visible_objects) || !geometry.visible_objects.every((name) => typeof name === "string")) return null;
  return JSON.stringify([
    canonNum(geometry.unit_scale_length),
    focusKeyForHash(geometry.focus),
    geometry.parts,
    geometry.triangles,
    geometry.visible_objects,
  ]);
}

function canonicalSectionState(previewKind, pickable, section) {
  if (previewKind === "geometry") {
    if (pickable !== true || section !== null) return null;
    return "geometry";
  }
  if (previewKind !== "section") return null;
  if (pickable !== false || !isObj(section)) return null;
  if (!hasExactKeys(section, ["plane", "keep"])) return null;
  if (!hasExactKeys(section.plane, ["origin", "normal"])) return null;
  if (!isVec3(section.plane.origin) || !isVec3(section.plane.normal)) return null;
  const len = Math.sqrt(
    section.plane.normal[0] * section.plane.normal[0] +
    section.plane.normal[1] * section.plane.normal[1] +
    section.plane.normal[2] * section.plane.normal[2]
  );
  if (!Number.isFinite(len) || Math.abs(len - 1) > 1e-5) return null;
  if (section.keep !== "negative" && section.keep !== "positive") return null;
  return JSON.stringify(["section", canonVec(section.plane.origin), canonVec(section.plane.normal), section.keep]);
}

function sectionStateFromInput(section) {
  return {
    plane: {
      origin: [clean(section.origin[0]), clean(section.origin[1]), clean(section.origin[2])],
      normal: [clean(section.normal[0]), clean(section.normal[1]), clean(section.normal[2])],
    },
    keep: section.keep,
  };
}

function geometryFingerprint(coords, edgeVerts, loopVert, polyStart, polyTotal) {
  let h1 = 0x9e3779b9 >>> 0;
  let h2 = 0x85ebca6b >>> 0;
  const mix = (value) => {
    const x = value >>> 0;
    h1 = Math.imul(h1 ^ x, 0x01000193) >>> 0;
    let k = Math.imul(x ^ (x >>> 16), 0x85ebca6b) >>> 0;
    k = Math.imul(k ^ (k >>> 13), 0xc2b2ae35) >>> 0;
    h2 = Math.imul(h2 ^ k, 0x27d4eb2d) >>> 0;
    h2 = ((h2 << 15) | (h2 >>> 17)) >>> 0;
  };
  const mixTyped = (typed) => {
    mix(typed.length);
    const words = new Uint32Array(typed.buffer, typed.byteOffset, typed.length);
    for (let i = 0; i < words.length; i++) mix(words[i]);
  };
  mix(0x47454f4d);
  mix(coords.length);
  mixTyped(coords);
  mixTyped(edgeVerts);
  mixTyped(loopVert);
  mixTyped(polyStart);
  mixTyped(polyTotal);
  return hex8(h1) + hex8(h2);
}

function vecDot(a, b) { return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]; }
function vecCross(a, b) {
  return [
    a[1] * b[2] - a[2] * b[1],
    a[2] * b[0] - a[0] * b[2],
    a[0] * b[1] - a[1] * b[0],
  ];
}
function vecLen(a) { return Math.sqrt(vecDot(a, a)); }
function vecNormalize(a, label) {
  const length = vecLen(a);
  if (!Number.isFinite(length) || length <= 1e-12) return null;
  return [a[0] / length, a[1] / length, a[2] / length];
}

function sceneUnitScale() {
  const settings = C.scene.unit_settings;
  let scale = 1;
  if (settings !== null && settings !== undefined && settings.system === "METRIC") {
    scale = settings.scale_length;
  }
  if (!isNum(scale) || !(scale > 0)) {
    return { error: errorResult(null, "INVALID_SCENE", "scene unit_settings.scale_length must be a positive finite number", "Fix the scene unit settings before using picking or previews") };
  }
  return { scale };
}

function readMatrixWorld(matrixWorld) {
  const out = new Array(16);
  for (let r = 0; r < 4; r++) {
    for (let c = 0; c < 4; c++) out[r * 4 + c] = clean(matrixWorld[r][c]);
  }
  return out;
}

function worldPoint(matrix, x, y, z, scale) {
  return [
    scale * (matrix[0] * x + matrix[1] * y + matrix[2] * z + matrix[3]),
    scale * (matrix[4] * x + matrix[5] * y + matrix[6] * z + matrix[7]),
    scale * (matrix[8] * x + matrix[9] * y + matrix[10] * z + matrix[11]),
  ];
}

function readMeshFingerprint(me) {
  const nv = me.vertices.length;
  const ne = me.edges.length;
  const nl = me.loops.length;
  const nf = me.polygons.length;
  const coords = new Float32Array(nv * 3);
  if (nv > 0) me.vertices.foreach_get("co", coords);
  const edgeVerts = new Int32Array(ne * 2);
  if (ne > 0) me.edges.foreach_get("vertices", edgeVerts);
  const loopVert = new Int32Array(nl);
  if (nl > 0) me.loops.foreach_get("vertex_index", loopVert);
  const polyStart = new Int32Array(nf);
  if (nf > 0) me.polygons.foreach_get("loop_start", polyStart);
  const polyTotal = new Int32Array(nf);
  if (nf > 0) me.polygons.foreach_get("loop_total", polyTotal);
  return {
    coords, edgeVerts, loopVert, polyStart, polyTotal,
    fingerprint: geometryFingerprint(coords, edgeVerts, loopVert, polyStart, polyTotal),
  };
}

function activeSceneMeshCandidates() {
  const objects = [];
  for (const ob of C.scene.objects) {
    if (ob.type === "MESH") objects.push(ob);
  }
  objects.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  return objects;
}

function resolveFocus(focus) {
  const geometry = activeSceneMeshCandidates();
  if (focus === null) {
    const visible = geometry.filter((ob) => !ob.hide_render);
    if (visible.length === 0) {
      return { error: errorResult(null, "EMPTY_SCENE", "the scene has no visible mesh geometry to pick or preview", "Unhide a MESH object or open a scene with visible mesh parts") };
    }
    return { focus: null, visible };
  }
  const all = Array.from(C.scene.objects);
  const matched = all.filter((ob) => hasKey(ob, "bk_id") && ob["bk_id"] === focus);
  if (matched.length === 0) {
    return { error: errorResult(null, "FOCUS_NOT_FOUND", "no object has bk_id " + JSON.stringify(focus), "Pass a bk_id value that exists on an active-scene object") };
  }
  if (matched.length > 1) {
    return { error: errorResult(null, "AMBIGUOUS_FOCUS", "bk_id " + JSON.stringify(focus) + " matches " + matched.length + " active-scene objects", "Make bk_id unique or omit focus") };
  }
  const ob = matched[0];
  if (ob.type !== "MESH") {
    return { error: errorResult(null, "FOCUS_NOT_MESH", "bk_id " + JSON.stringify(focus) + " names " + ob.type + " '" + ob.name + "', not a supported MESH part", "Focus a MESH part; picking supports evaluated MESH geometry") };
  }
  if (ob.hide_render) {
    return { error: errorResult(null, "FOCUS_HIDDEN", "all geometry with bk_id " + JSON.stringify(focus) + " is hidden from render", "Unhide the part or choose another focus") };
  }
  return { focus, visible: [ob] };
}

function extractScene(camera) {
  const scaleInfo = sceneUnitScale();
  if (scaleInfo.error) return scaleInfo;
  const scale = scaleInfo.scale;
  const focusInfo = resolveFocus(camera.focus);
  if (focusInfo.error) return focusInfo;
  C.view_layer.update();
  const depsgraph = C.evaluated_depsgraph_get();

  const parts = [];
  let totalTriangles = 0;
  let skippedUnevaluated = 0;
  for (const ob of focusInfo.visible) {
    if (!depsgraph.objects.get(ob.name)) {
      skippedUnevaluated++;
      continue;
    }
    const ev = ob.evaluated_get(depsgraph);
    if (!ev) {
      skippedUnevaluated++;
      continue;
    }
    const mesh = ev.to_mesh();
    if (!mesh) {
      skippedUnevaluated++;
      continue;
    }
    let data;
    try {
      data = readMeshFingerprint(mesh);
      const ntri = mesh.polygons.length > 0 ? (mesh.calc_loop_triangles(), mesh.loop_triangles.length) : 0;
      const triVerts = new Int32Array(ntri * 3);
      const triPoly = new Int32Array(ntri);
      if (ntri > 0) {
        mesh.loop_triangles.foreach_get("vertices", triVerts);
        mesh.loop_triangles.foreach_get("polygon_index", triPoly);
      }
      data.triVerts = triVerts;
      data.triPoly = triPoly;
      data.ntri = ntri;
    } finally {
      ev.to_mesh_clear();
    }
    const baseFp = readMeshFingerprint(ob.data).fingerprint;
    const matrix = readMatrixWorld(ev.matrix_world);
    const nv = data.coords.length / 3;
    const world = new Float64Array(nv * 3);
    let minX = Infinity, minY = Infinity, minZ = Infinity;
    let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
    let finite = 0;
    for (let i = 0; i < nv; i++) {
      const w = worldPoint(matrix, data.coords[3 * i], data.coords[3 * i + 1], data.coords[3 * i + 2], scale);
      world[3 * i] = w[0];
      world[3 * i + 1] = w[1];
      world[3 * i + 2] = w[2];
      if (Number.isFinite(w[0]) && Number.isFinite(w[1]) && Number.isFinite(w[2])) {
        finite++;
        if (w[0] < minX) minX = w[0];
        if (w[1] < minY) minY = w[1];
        if (w[2] < minZ) minZ = w[2];
        if (w[0] > maxX) maxX = w[0];
        if (w[1] > maxY) maxY = w[1];
        if (w[2] > maxZ) maxZ = w[2];
      }
    }
    const parent = ob.parent;
    const part = {
      ob: ob,
      name: ob.name,
      id: idValue(rawProp(ob, "bk_id")),
      rawId: rawProp(ob, "bk_id"),
      hasRawId: hasKey(ob, "bk_id"),
      label: labelValue(ob, rawProp(ob, "bk_label")),
      parent: parent ? idValue(rawProp(parent, "bk_id")) : null,
      type: ob.type,
      modifiers: Array.from(ob.modifiers, (mod) => mod.name),
      evaluated: true,
      geometry: data.fingerprint,
      base_mesh_mappable: baseFp === data.fingerprint,
      triangles: data.ntri,
      matrix: matrix,
      world: world,
      polyStart: data.polyStart,
      polyTotal: data.polyTotal,
      loopVert: data.loopVert,
      triVerts: data.triVerts,
      triPoly: data.triPoly,
      edgeVerts: data.edgeVerts,
      bounds: finite > 0 ? { min: [clean(minX), clean(minY), clean(minZ)], max: [clean(maxX), clean(maxY), clean(maxZ)] } : null,
    };
    parts.push(part);
    totalTriangles += data.ntri;
  }
  if (parts.length === 0) {
    return { error: errorResult(null, "EMPTY_SCENE", "the scene has no evaluated visible MESH geometry", "Unhide or include an evaluated mesh part; empty/excluded collections are skipped") };
  }

  let flatCount = 0;
  for (const part of parts) {
    for (let ti = 0; ti < part.triangles; ti++) {
      const a = part.triVerts[3 * ti], b = part.triVerts[3 * ti + 1], c = part.triVerts[3 * ti + 2];
      if (a < 0 || b < 0 || c < 0 || 3 * a + 2 >= part.world.length || 3 * b + 2 >= part.world.length || 3 * c + 2 >= part.world.length) continue;
      const ax = part.world[3 * a], ay = part.world[3 * a + 1], az = part.world[3 * a + 2];
      const bx = part.world[3 * b], by = part.world[3 * b + 1], bz = part.world[3 * b + 2];
      const cx = part.world[3 * c], cy = part.world[3 * c + 1], cz = part.world[3 * c + 2];
      if (!Number.isFinite(ax + ay + az + bx + by + bz + cx + cy + cz)) continue;
      const e1x = bx - ax, e1y = by - ay, e1z = bz - az;
      const e2x = cx - ax, e2y = cy - ay, e2z = cz - az;
      const nx = e1y * e2z - e1z * e2y;
      const ny = e1z * e2x - e1x * e2z;
      const nz = e1x * e2y - e1y * e2x;
      const len = Math.sqrt(nx * nx + ny * ny + nz * nz);
      if (Number.isFinite(len) && len > 1e-18) flatCount++;
    }
  }
  const triP = new Float64Array(flatCount * 9);
  const triNormal = new Float64Array(flatCount * 3);
  const triPart = new Int32Array(flatCount);
  const triPolygon = new Int32Array(flatCount);
  const triLocal = new Int32Array(flatCount);
  let g = 0;
  for (let pi = 0; pi < parts.length; pi++) {
    const part = parts[pi];
    for (let ti = 0; ti < part.triangles; ti++) {
      const a = part.triVerts[3 * ti], b = part.triVerts[3 * ti + 1], c = part.triVerts[3 * ti + 2];
      if (a < 0 || b < 0 || c < 0 || 3 * a + 2 >= part.world.length || 3 * b + 2 >= part.world.length || 3 * c + 2 >= part.world.length) continue;
      const ax = part.world[3 * a], ay = part.world[3 * a + 1], az = part.world[3 * a + 2];
      const bx = part.world[3 * b], by = part.world[3 * b + 1], bz = part.world[3 * b + 2];
      const cx = part.world[3 * c], cy = part.world[3 * c + 1], cz = part.world[3 * c + 2];
      if (!Number.isFinite(ax + ay + az + bx + by + bz + cx + cy + cz)) continue;
      const e1x = bx - ax, e1y = by - ay, e1z = bz - az;
      const e2x = cx - ax, e2y = cy - ay, e2z = cz - az;
      const nx = e1y * e2z - e1z * e2y;
      const ny = e1z * e2x - e1x * e2z;
      const nz = e1x * e2y - e1y * e2x;
      const len = Math.sqrt(nx * nx + ny * ny + nz * nz);
      if (!Number.isFinite(len) || !(len > 1e-18)) continue;
      triP[9 * g] = ax; triP[9 * g + 1] = ay; triP[9 * g + 2] = az;
      triP[9 * g + 3] = bx; triP[9 * g + 4] = by; triP[9 * g + 5] = bz;
      triP[9 * g + 6] = cx; triP[9 * g + 7] = cy; triP[9 * g + 8] = cz;
      triNormal[3 * g] = nx / len; triNormal[3 * g + 1] = ny / len; triNormal[3 * g + 2] = nz / len;
      triPart[g] = pi;
      triPolygon[g] = part.triPoly[ti];
      triLocal[g] = ti;
      g++;
    }
  }
  return {
    scale,
    focus: focusInfo.focus,
    parts,
    triP,
    triNormal,
    triPart,
    triPolygon,
    triLocal,
    flatTriangles: flatCount,
    totalTriangles,
    skippedUnevaluated,
  };
}

function normalize3(value) {
  const length = Math.sqrt(value[0] * value[0] + value[1] * value[1] + value[2] * value[2]);
  if (!Number.isFinite(length) || length <= 1e-12) return null;
  return [value[0] / length, value[1] / length, value[2] / length];
}

function cross3(a, b) {
  return [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
}

function buildCamera(input, action) {
  const view = input.view;
  if (typeof view !== "string" || !Object.prototype.hasOwnProperty.call(VIEWS, view)) {
    return { error: errorResult(action, "INVALID_PARAMS", "view must be one of front, back, left, right, top, bottom, isometric (got " + JSON.stringify(view) + ")", "Pass a supported preview view name") };
  }
  if (!isVec3(input.target)) {
    return { error: errorResult(action, "INVALID_PARAMS", "target must be a finite [x,y,z] vector in metres", "Pass target as three finite numbers in metres") };
  }
  const target = [clean(input.target[0]), clean(input.target[1]), clean(input.target[2])];
  const hasOrtho = input.ortho_scale !== undefined && input.ortho_scale !== null;
  const hasLens = input.lens !== undefined && input.lens !== null;
  const hasDistance = input.distance !== undefined && input.distance !== null;
  let perspective = false;
  let orthoScale = null;
  let lens = null;
  let distance = null;
  if (hasLens || hasDistance) {
    if (!hasLens || !hasDistance) {
      return { error: errorResult(action, "INVALID_PARAMS", "perspective framing requires both lens (mm) and distance (m)", "Pass both lens and distance, or pass ortho_scale") };
    }
    if (hasOrtho) {
      return { error: errorResult(action, "INVALID_PARAMS", "pass either ortho_scale or lens + distance, not both", "Choose orthographic or perspective framing") };
    }
    if (!isNum(input.lens) || !(input.lens > 0)) {
      return { error: errorResult(action, "INVALID_PARAMS", "lens must be a positive finite number in millimetres", "Pass a lens such as 50") };
    }
    if (!isNum(input.distance) || !(input.distance > 0)) {
      return { error: errorResult(action, "INVALID_PARAMS", "distance must be a positive finite number in metres", "Pass the camera distance from target in metres") };
    }
    lens = input.lens;
    distance = input.distance;
    perspective = true;
  } else {
    if (!hasOrtho) {
      return { error: errorResult(action, "INVALID_PARAMS", "ortho_scale (m) is required unless lens + distance are supplied", "Pass ortho_scale in metres or lens + distance") };
    }
    if (!isNum(input.ortho_scale) || !(input.ortho_scale > 0)) {
      return { error: errorResult(action, "INVALID_PARAMS", "ortho_scale must be a positive finite number in metres", "Pass the orthographic frame width in metres") };
    }
    orthoScale = input.ortho_scale;
  }
  let resolution = 1024;
  if (input.resolution !== undefined && input.resolution !== null) {
    if (typeof input.resolution !== "number" || !Number.isInteger(input.resolution) || input.resolution < 16 || input.resolution > 8192) {
      return { error: errorResult(action, "INVALID_PARAMS", "resolution must be an integer from 16 through 8192", "Pass a square pixel resolution between 16 and 8192") };
    }
    resolution = input.resolution;
  }
  let focus = null;
  if (input.focus !== undefined && input.focus !== null) {
    if (typeof input.focus !== "string" && typeof input.focus !== "number") {
      return { error: errorResult(action, "INVALID_PARAMS", "focus must be a string or number bk_id", "Pass a bk_id value or omit focus") };
    }
    if (typeof input.focus === "number" && !Number.isFinite(input.focus)) {
      return { error: errorResult(action, "INVALID_PARAMS", "focus must be a finite number or string bk_id", "Pass a bk_id value or omit focus") };
    }
    if (typeof input.focus === "string" && input.focus.length === 0) {
      return { error: errorResult(action, "INVALID_PARAMS", "focus must not be empty", "Pass a nonempty bk_id or omit focus") };
    }
    focus = input.focus;
  }

  const axis = VIEWS[view];
  const dir = normalize3(axis);
  const upHint = view === "top" || view === "bottom" ? [0, 1, 0] : [0, 0, 1];
  const forward = [-dir[0], -dir[1], -dir[2]];
  const right = normalize3(cross3(forward, upHint));
  const up = normalize3(cross3(right, forward));
  const camDistanceM = perspective ? distance : Math.max(2.0, 10.0 * orthoScale);
  const location = [
    clean(target[0] + dir[0] * camDistanceM),
    clean(target[1] + dir[1] * camDistanceM),
    clean(target[2] + dir[2] * camDistanceM),
  ];
  const clipStartM = Math.max(0.001, camDistanceM * 0.001);
  const clipEndM = camDistanceM * 100.0 + 1000.0;
  const frameSpanM = perspective ? (distance * 36.0 / lens) : orthoScale;
  const pixelsPerMeter = resolution / frameSpanM;
  const rotation = Matrix([
    [right[0], up[0], dir[0]],
    [right[1], up[1], dir[1]],
    [right[2], up[2], dir[2]],
  ]).to_euler("XYZ").toArray();
  const settings = {
    view,
    target,
    mode: perspective ? "perspective" : "orthographic",
    camera_type: perspective ? "PERSP" : "ORTHO",
    location,
    rotation_euler: [clean(rotation[0]), clean(rotation[1]), clean(rotation[2])],
    ortho_scale: perspective ? null : orthoScale,
    lens_mm: perspective ? lens : null,
    distance: camDistanceM,
    sensor_width_mm: 36.0,
    shift_x: 0.0,
    shift_y: 0.0,
    clip_start: clipStartM,
    clip_end: clipEndM,
    resolution,
    resolution_x: resolution,
    resolution_y: resolution,
    frame_m: frameSpanM,
    pixels_per_meter: pixelsPerMeter,
    focus,
  };
  const cam = {
    settings,
    view,
    target,
    resolution,
    perspective,
    ortho_scale: orthoScale,
    lens_mm: lens,
    distance: camDistanceM,
    clip_start: clipStartM,
    clip_end: clipEndM,
    frame_m: frameSpanM,
    pixels_per_meter: pixelsPerMeter,
    location,
    forward,
    right,
    up,
    focus,
  };
  return { camera: cam };
}

function cameraInputFromStateCamera(cam) {
  if (!isObj(cam)) return null;
  const input = { view: cam.view, target: cam.target, resolution: cam.resolution, focus: cam.focus };
  if (cam.mode === "orthographic") {
    input.ortho_scale = cam.ortho_scale;
  } else if (cam.mode === "perspective") {
    input.lens = cam.lens_mm;
    input.distance = cam.distance;
  } else {
    return null;
  }
  return input;
}

function projectPoint(cam, p) {
  const dx = p[0] - cam.location[0];
  const dy = p[1] - cam.location[1];
  const dz = p[2] - cam.location[2];
  const rx = dx * cam.right[0] + dy * cam.right[1] + dz * cam.right[2];
  const uy = dx * cam.up[0] + dy * cam.up[1] + dz * cam.up[2];
  const fz = dx * cam.forward[0] + dy * cam.forward[1] + dz * cam.forward[2];
  if (cam.perspective) {
    if (!(fz > 1e-12)) return null;
    const k = cam.lens_mm / 18.0;
    const xn = (rx / fz) * k;
    const yn = (uy / fz) * k;
    return [(xn + 1.0) * 0.5 * cam.resolution, (1.0 - yn) * 0.5 * cam.resolution, fz];
  }
  const xn = rx / (cam.ortho_scale * 0.5);
  const yn = uy / (cam.ortho_scale * 0.5);
  return [(xn + 1.0) * 0.5 * cam.resolution, (1.0 - yn) * 0.5 * cam.resolution, fz];
}

function pixelRay(cam, px, py) {
  const xn = (px / cam.resolution) * 2.0 - 1.0;
  const yn = 1.0 - (py / cam.resolution) * 2.0;
  if (cam.perspective) {
    const k = 18.0 / cam.lens_mm;
    const direction = normalize3([
      cam.forward[0] + cam.right[0] * xn * k + cam.up[0] * yn * k,
      cam.forward[1] + cam.right[1] * xn * k + cam.up[1] * yn * k,
      cam.forward[2] + cam.right[2] * xn * k + cam.up[2] * yn * k,
    ]);
    return { origin: cam.location, direction };
  }
  const origin = [
    cam.location[0] + cam.right[0] * xn * cam.ortho_scale * 0.5 + cam.up[0] * yn * cam.ortho_scale * 0.5,
    cam.location[1] + cam.right[1] * xn * cam.ortho_scale * 0.5 + cam.up[1] * yn * cam.ortho_scale * 0.5,
    cam.location[2] + cam.right[2] * xn * cam.ortho_scale * 0.5 + cam.up[2] * yn * cam.ortho_scale * 0.5,
  ];
  return { origin, direction: cam.forward };
}

function frameState() {
  const frame = C.scene.frame_current;
  const subframe = isNum(C.scene.frame_subframe) ? C.scene.frame_subframe : 0.0;
  return { frame, subframe: clean(subframe) };
}

function computeTokens(scene, cam, sectionInfo) {
  const frameInfo = frameState();
  const projectionParts = [
    "camera-v1",
    cam.view,
    cam.settings.target[0], cam.settings.target[1], cam.settings.target[2],
    cam.settings.mode,
    cam.settings.ortho_scale === null ? "null" : canonNum(cam.settings.ortho_scale),
    cam.settings.lens_mm === null ? "null" : canonNum(cam.settings.lens_mm),
    canonNum(cam.settings.distance),
    canonNum(cam.settings.sensor_width_mm),
    canonNum(cam.settings.shift_x),
    canonNum(cam.settings.shift_y),
    canonNum(cam.settings.clip_start),
    canonNum(cam.settings.clip_end),
    canonNum(cam.settings.frame_m),
    canonNum(cam.settings.location[0]), canonNum(cam.settings.location[1]), canonNum(cam.settings.location[2]),
    canonNum(cam.settings.rotation_euler[0]), canonNum(cam.settings.rotation_euler[1]), canonNum(cam.settings.rotation_euler[2]),
  ].map((value) => (typeof value === "number" ? canonNum(value) : String(value))).join("|");
  const projectionToken = hashString(projectionParts);
  const focusKey = scene.focus === null ? "null" : (typeof scene.focus === "string" ? "s:" + scene.focus : "n:" + canonNum(scene.focus));
  const geoParts = ["geometry-v1", canonNum(scene.scale), focusKey];
  for (const part of scene.parts) {
    const idType = part.id === null ? "null" : typeof part.id;
    geoParts.push(
      part.name,
      idType + ":" + String(part.id),
      part.label,
      part.parent === null ? "null" : String(part.parent),
      part.type,
      part.geometry,
      part.modifiers.join(","),
      part.base_mesh_mappable ? "base=1" : "base=0",
      canonVec([part.matrix[0], part.matrix[1], part.matrix[2]]),
      canonVec([part.matrix[4], part.matrix[5], part.matrix[6]]),
      canonVec([part.matrix[8], part.matrix[9], part.matrix[10]]),
      canonVec([part.matrix[3], part.matrix[7], part.matrix[11]])
    );
  }
  const geometryToken = hashString(geoParts.join("|"));

  const stateSection = sectionInfo ? sectionStateFromInput(sectionInfo) : null;
  const previewKind = sectionInfo ? "section" : "geometry";
  const pickable = previewKind === "geometry";
  const sectionCanon = canonicalSectionState(previewKind, pickable, stateSection);
  if (sectionCanon === null) throw new Error("picking: invalid internal section state");
  const sectionToken = hashString(sectionCanon);
  const cameraCanon = canonicalCameraSettings(cam.settings);
  if (cameraCanon === null) throw new Error("picking: invalid internal camera settings");
  const cameraToken = hashString(JSON.stringify([
    canonNum(frameInfo.frame),
    canonNum(frameInfo.subframe),
    String(cam.resolution),
    projectionToken,
    sectionToken,
    hashString(cameraCanon),
  ]));
  const geometrySummary = {
    unit_scale_length: scene.scale,
    focus: scene.focus,
    parts: scene.parts.length,
    triangles: scene.totalTriangles,
    visible_objects: scene.parts.map((part) => part.name),
  };
  const geometryCanon = canonicalGeometrySummary(geometrySummary);
  if (geometryCanon === null) throw new Error("picking: invalid internal geometry summary");
  const token = hashString(JSON.stringify([
    STATE_SCHEMA,
    cameraToken,
    geometryToken,
    hashString(geometryCanon),
  ]));
  return {
    state: {
      schema: STATE_SCHEMA,
      preview_kind: previewKind,
      pickable,
      section: stateSection,
      section_token: sectionToken,
      token,
      frame: frameInfo.frame,
      subframe: frameInfo.subframe,
      resolution: cam.resolution,
      projection_token: projectionToken,
      geometry_token: geometryToken,
      camera_token: cameraToken,
      camera: cam.settings,
      geometry: geometrySummary,
    },
    frameInfo,
    projectionToken,
    geometryToken,
    cameraToken,
    sectionToken,
  };
}

function validateStoredState(state, action) {
  const invalid = (message, hint) => ({ error: errorResult(action, "INVALID_STATE", message, hint || "Pass the state object returned by preview unchanged") });
  if (!isObj(state)) {
    return invalid("state must be the object returned by action preview", "Run preview first and pass its state object unchanged");
  }
  if (state.schema !== STATE_SCHEMA) {
    return invalid("state schema must be " + JSON.stringify(STATE_SCHEMA), "Regenerate preview state with this script version");
  }
  if (!Number.isInteger(state.frame) || !isNum(state.subframe) || !Number.isInteger(state.resolution) || state.resolution < 16 || state.resolution > 8192) {
    return invalid("state frame, subframe or resolution is malformed");
  }
  for (const key of ["token", "section_token", "projection_token", "geometry_token", "camera_token"]) {
    if (typeof state[key] !== "string" || !/^[0-9a-f]{16}$/.test(state[key])) {
      return invalid("state." + key + " must be a 16-character lowercase hex token");
    }
  }
  if (state.preview_kind !== "geometry" && state.preview_kind !== "section") {
    return invalid("state.preview_kind must be 'geometry' or 'section'", "Regenerate preview state; do not edit state fields");
  }
  if (typeof state.pickable !== "boolean") {
    return invalid("state.pickable must be a boolean", "Regenerate preview state; do not edit state fields");
  }
  if (!hasOwn(state, "section")) {
    return invalid("state.section is missing", "Regenerate preview state; do not edit state fields");
  }
  const sectionCanon = canonicalSectionState(state.preview_kind, state.pickable, state.section);
  if (sectionCanon === null) {
    return invalid("state.preview_kind, state.pickable or state.section is malformed", "Regenerate preview state; do not edit state fields");
  }
  const expectedSectionToken = hashString(sectionCanon);
  if (state.section_token !== expectedSectionToken) {
    return invalid("state.section fields do not match state.section_token", "Regenerate preview state; do not edit section fields");
  }
  const cameraCanon = canonicalCameraSettings(state.camera);
  if (cameraCanon === null) {
    return invalid("state.camera is malformed", "Regenerate preview state; do not edit camera fields");
  }
  const expectedCameraToken = hashString(JSON.stringify([
    canonNum(state.frame),
    canonNum(state.subframe),
    String(state.resolution),
    state.projection_token,
    state.section_token,
    hashString(cameraCanon),
  ]));
  if (state.camera_token !== expectedCameraToken) {
    return invalid("state.camera fields do not match state.camera_token", "Regenerate preview state; do not edit camera fields such as clip_start or clip_end");
  }
  const geometryCanon = canonicalGeometrySummary(state.geometry);
  if (geometryCanon === null) {
    return invalid("state.geometry is malformed", "Regenerate preview state; do not edit geometry fields");
  }
  const expectedToken = hashString(JSON.stringify([
    STATE_SCHEMA,
    state.camera_token,
    state.geometry_token,
    hashString(geometryCanon),
  ]));
  if (state.token !== expectedToken) {
    return invalid("state.geometry fields or tokens do not match state.token", "Regenerate preview state; do not edit geometry fields or tokens");
  }
  const camInput = cameraInputFromStateCamera(state.camera);
  if (!camInput) {
    return invalid("state.camera cannot be reconstructed", "Regenerate preview state without editing state.camera");
  }
  return { cameraInput: camInput };
}

function cameraParamsProvided(params) {
  for (const key of CAMERA_KEYS) {
    if (Object.prototype.hasOwnProperty.call(params, key)) return true;
  }
  return false;
}

function validatePickState(params, action) {
  if (!Object.prototype.hasOwnProperty.call(params, "state")) {
    return { error: errorResult(action, "INVALID_STATE", action + " requires the state object returned by preview", "Run preview and pass its state, or regenerate it when the camera, frame or geometry changes") };
  }
  const stateInfo = validateStoredState(params.state, action);
  if (stateInfo.error) return { error: stateInfo.error };
  if (params.state.preview_kind !== "geometry" || params.state.pickable !== true) {
    return {
      error: errorResult(
        action,
        "SECTION_PICK_UNSUPPORTED",
        "section previews are not pickable",
        "Render an ordinary preview without the section pass and pass that state to pick, box or selection; section views clip geometry and cannot share a pick state",
        { preview_kind: params.state.preview_kind, pickable: params.state.pickable, section: params.state.section }
      ),
    };
  }
  let camResult;
  if (cameraParamsProvided(params)) {
    camResult = buildCamera(params, action);
  } else {
    camResult = buildCamera(stateInfo.cameraInput, action);
  }
  if (camResult.error) return { error: camResult.error };
  const cam = camResult.camera;
  const scene = extractScene(cam);
  if (scene.error) {
    scene.error.action = action;
    scene.error.read_only = true;
    return { error: scene.error };
  }
  const current = computeTokens(scene, cam, null);
  const expected = params.state;
  const changed = [];
  if (expected.frame !== current.state.frame || canonNum(expected.subframe) !== canonNum(current.state.subframe)) changed.push("frame");
  if (expected.resolution !== current.state.resolution) changed.push("resolution");
  if (expected.projection_token !== current.projectionToken) changed.push("projection");
  if (expected.section_token !== current.sectionToken) changed.push("section");
  if (expected.geometry_token !== current.geometryToken) changed.push("geometry");
  if (changed.length > 0) {
    return {
      error: errorResult(
        action,
        "STALE_PICK",
        action + " state is stale (" + changed.join(", ") + " changed since preview)",
        "Regenerate the preview and state, then pick against the new result",
        {
          changed,
          expected: {
            frame: expected.frame,
            subframe: expected.subframe,
            resolution: expected.resolution,
            projection_token: expected.projection_token,
            section_token: expected.section_token,
            geometry_token: expected.geometry_token,
          },
          current: {
            frame: current.state.frame,
            subframe: current.state.subframe,
            resolution: current.state.resolution,
            projection_token: current.projectionToken,
            section_token: current.sectionToken,
            geometry_token: current.geometryToken,
          },
        }
      ),
      stale: true,
    };
  }
  return { camera: cam, scene, state: current.state };
}

function validateSection(raw) {
  if (!isObj(raw)) {
    return { error: errorResult("preview", "INVALID_PARAMS", "section must be an object with plane or axis + value", "Pass section:{axis:'z',value:0.1} or section:{plane:{origin,normal}}") };
  }
  const allowed = ["plane", "axis", "value", "keep"];
  const unknown = checkKeys(raw, allowed, "section", "for section", "preview");
  if (unknown) return { error: unknown };
  let origin;
  let normal;
  let mode;
  if (raw.plane !== undefined) {
    if (raw.axis !== undefined || raw.value !== undefined) {
      return { error: errorResult("preview", "INVALID_PARAMS", "section accepts either plane or axis+value, not both", "Choose one plane specification") };
    }
    if (!isObj(raw.plane)) {
      return { error: errorResult("preview", "INVALID_PARAMS", "section.plane must be an object with origin and normal", "Pass plane:{origin:[x,y,z],normal:[x,y,z]} in metres") };
    }
    const planeUnknown = checkKeys(raw.plane, ["origin", "normal"], "section.plane", "for section plane", "preview");
    if (planeUnknown) return { error: planeUnknown };
    if (!isVec3(raw.plane.origin)) {
      return { error: errorResult("preview", "INVALID_PARAMS", "section.plane.origin must be a finite [x,y,z] vector in metres", "Pass a world-space point on the plane") };
    }
    if (!isVec3(raw.plane.normal)) {
      return { error: errorResult("preview", "INVALID_PARAMS", "section.plane.normal must be a finite [x,y,z] vector", "Pass a nonzero world-space plane normal") };
    }
    const unit = vecNormalize(raw.plane.normal, "section normal");
    if (!unit) {
      return { error: errorResult("preview", "INVALID_PARAMS", "section.plane.normal must be nonzero", "Pass a nonzero world-space plane normal") };
    }
    origin = [clean(raw.plane.origin[0]), clean(raw.plane.origin[1]), clean(raw.plane.origin[2])];
    normal = unit;
    mode = { plane: { origin, normal } };
  } else {
    const axis = raw.axis;
    if (axis !== "x" && axis !== "y" && axis !== "z") {
      return { error: errorResult("preview", "INVALID_PARAMS", "section.axis must be x, y or z when section.plane is omitted", "Pass section.axis and section.value in metres") };
    }
    if (!isNum(raw.value)) {
      return { error: errorResult("preview", "INVALID_PARAMS", "section.value must be a finite number in metres", "Pass the world-space axis coordinate of the cut") };
    }
    origin = [0.0, 0.0, 0.0];
    normal = [0.0, 0.0, 0.0];
    origin[axis === "x" ? 0 : axis === "y" ? 1 : 2] = clean(raw.value);
    normal[axis === "x" ? 0 : axis === "y" ? 1 : 2] = 1.0;
    mode = { axis, value: clean(raw.value), plane: { origin, normal } };
  }
  let keep = "negative";
  if (raw.keep !== undefined && raw.keep !== null) {
    if (raw.keep !== "negative" && raw.keep !== "positive") {
      return { error: errorResult("preview", "INVALID_PARAMS", "section.keep must be 'negative' or 'positive'", "Keep the side with dot(point-origin,normal) <= 0 (negative, default) or >= 0 (positive)") };
    }
    keep = raw.keep;
  }
  return { section: { ...mode, keep, normal, origin } };
}

function clipPolygon(poly, planeFn) {
  if (poly.length === 0) return [];
  const out = [];
  let prev = poly[poly.length - 1];
  let prevD = planeFn(prev);
  let prevIn = prevD <= 0;
  for (let i = 0; i < poly.length; i++) {
    const cur = poly[i];
    const curD = planeFn(cur);
    const curIn = curD <= 0;
    if (prevIn !== curIn) {
      const denom = prevD - curD;
      const t = Math.abs(denom) > 1e-15 ? prevD / denom : 0;
      out.push([
        prev[0] + (cur[0] - prev[0]) * t,
        prev[1] + (cur[1] - prev[1]) * t,
        prev[2] + (cur[2] - prev[2]) * t,
      ]);
    }
    if (curIn) out.push(cur);
    prev = cur;
    prevD = curD;
    prevIn = curIn;
  }
  return out;
}

function edge2(ax, ay, bx, by, px, py) {
  return (bx - ax) * (py - ay) - (by - ay) * (px - ax);
}

function makeBuffers(width, height, x0, y0) {
  const count = width * height;
  const depth = new Float64Array(count);
  for (let i = 0; i < count; i++) depth[i] = Infinity;
  const id = new Int32Array(count);
  for (let i = 0; i < count; i++) id[i] = -1;
  return { width, height, x0, y0, depth, id };
}

function rasterizeTriangleWorld(scene, cam, buffers, gid, poly, sectionClip) {
  const nearClip = (p) => cam.clip_start - (p[0] * cam.forward[0] + p[1] * cam.forward[1] + p[2] * cam.forward[2] - vecDot(cam.location, cam.forward));
  const farClip = (p) => (p[0] * cam.forward[0] + p[1] * cam.forward[1] + p[2] * cam.forward[2] - vecDot(cam.location, cam.forward)) - cam.clip_end;
  let poly2 = poly;
  poly2 = clipPolygon(poly2, nearClip);
  if (poly2.length < 3) return;
  poly2 = clipPolygon(poly2, farClip);
  if (poly2.length < 3) return;
  if (sectionClip) {
    poly2 = clipPolygon(poly2, sectionClip);
    if (poly2.length < 3) return;
  }
  const projected = new Array(poly2.length);
  for (let i = 0; i < poly2.length; i++) {
    const pr = projectPoint(cam, poly2[i]);
    if (!pr) return;
    projected[i] = [pr[0] - buffers.x0, pr[1] - buffers.y0, pr[2]];
  }
  for (let i = 1; i + 1 < projected.length; i++) {
    const v0 = projected[0], v1 = projected[i], v2 = projected[i + 1];
    const area2 = edge2(v0[0], v0[1], v1[0], v1[1], v2[0], v2[1]);
    if (!Number.isFinite(area2) || Math.abs(area2) <= 1e-12) continue;
    const minX = Math.min(v0[0], v1[0], v2[0]);
    const maxX = Math.max(v0[0], v1[0], v2[0]);
    const minY = Math.min(v0[1], v1[1], v2[1]);
    const maxY = Math.max(v0[1], v1[1], v2[1]);
    let c0 = Math.max(0, Math.floor(minX - 0.5) - 1);
    let c1 = Math.min(buffers.width - 1, Math.ceil(maxX - 0.5) + 1);
    let r0 = Math.max(0, Math.floor(minY - 0.5) - 1);
    let r1 = Math.min(buffers.height - 1, Math.ceil(maxY - 0.5) + 1);
    if (c0 > c1 || r0 > r1) continue;
    const d0 = v0[2], d1 = v1[2], d2 = v2[2];
    for (let row = r0; row <= r1; row++) {
      const py = row + 0.5;
      for (let col = c0; col <= c1; col++) {
        const px = col + 0.5;
        const w0 = edge2(v1[0], v1[1], v2[0], v2[1], px, py) / area2;
        const w1 = edge2(v2[0], v2[1], v0[0], v0[1], px, py) / area2;
        const w2 = edge2(v0[0], v0[1], v1[0], v1[1], px, py) / area2;
        if (w0 < -1e-9 || w1 < -1e-9 || w2 < -1e-9) continue;
        let depth;
        if (cam.perspective) {
          const inv = w0 / d0 + w1 / d1 + w2 / d2;
          if (!(inv > 0)) continue;
          depth = 1.0 / inv;
        } else {
          depth = w0 * d0 + w1 * d1 + w2 * d2;
        }
        if (!(depth >= cam.clip_start && depth <= cam.clip_end)) continue;
        if (depth < buffers.depth[row * buffers.width + col]) {
          buffers.depth[row * buffers.width + col] = depth;
          buffers.id[row * buffers.width + col] = gid;
        }
      }
    }
  }
}

function rasterizeScene(scene, cam, buffers, sectionClip) {
  const nT = scene.flatTriangles;
  const triP = scene.triP;
  for (let g = 0; g < nT; g++) {
    const base = 9 * g;
    const poly = [
      [triP[base], triP[base + 1], triP[base + 2]],
      [triP[base + 3], triP[base + 4], triP[base + 5]],
      [triP[base + 6], triP[base + 7], triP[base + 8]],
    ];
    rasterizeTriangleWorld(scene, cam, buffers, g, poly, sectionClip);
  }
}

function makeRgba(width, height) {
  const pixels = new Float32Array(width * height * 4);
  for (let i = 3; i < pixels.length; i += 4) pixels[i] = 1.0;
  return pixels;
}
function putRgba(buf, width, height, x, y, r, g, b) {
  const row = height - 1 - y;
  const i = (row * width + x) * 4;
  buf[i] = r;
  buf[i + 1] = g;
  buf[i + 2] = b;
  buf[i + 3] = 1.0;
}

function hsvToRgbBytes(h, s, v) {
  const c = v * s;
  const hp = (h % 1 + 1) % 1 * 6;
  const x = c * (1 - Math.abs((hp % 2) - 1));
  let r = 0, g = 0, b = 0;
  if (hp < 1) { r = c; g = x; }
  else if (hp < 2) { r = x; g = c; }
  else if (hp < 3) { g = c; b = x; }
  else if (hp < 4) { g = x; b = c; }
  else if (hp < 5) { r = x; b = c; }
  else { r = c; b = x; }
  const m = v - c;
  return [
    Math.max(1, Math.min(255, Math.round((r + m) * 255))),
    Math.max(1, Math.min(255, Math.round((g + m) * 255))),
    Math.max(1, Math.min(255, Math.round((b + m) * 255))),
  ];
}

function assignLegendColors(parts) {
  const used = new Set();
  const legend = [];
  for (let i = 0; i < parts.length; i++) {
    let hue = (i * 0.6180339887498949 + 0.07) % 1;
    let rgb = null;
    for (let attempt = 0; attempt < 256; attempt++) {
      const candidate = hsvToRgbBytes(hue, 0.68, 0.92);
      const key = candidate[0] + "," + candidate[1] + "," + candidate[2];
      if (!used.has(key)) {
        rgb = candidate;
        used.add(key);
        break;
      }
      hue = (hue + 0.137) % 1;
    }
    if (!rgb) rgb = hsvToRgbBytes((i * 0.6180339887498949) % 1, 0.7, 0.9);
    legend.push({ partIndex: i, part: parts[i], rgb });
  }
  return legend;
}

async function saveRgbaPng(pngName, width, height, rgba, path) {
  let img = null;
  try {
    let base = "BK_Picking_" + pngName;
    let name = base;
    let suffix = 1;
    while (D.images.get(name)) {
      name = base + "_" + suffix;
      suffix++;
    }
    img = D.images.new(name, width, height, { alpha: false });
    img.pixels = rgba;
    const saved = await ba.image.save({ image: img.name, path, raw: true });
    return { bytes: saved.bytes, path: saved.path, format: saved.format };
  } catch (error) {
    return { error: String(error) };
  } finally {
    if (img !== null) {
      try { D.images.remove(img); } catch (error) { /* image was already removed by failed save */ }
    }
  }
}

function imagePassPath(outDir, prefix, pass) {
  const dir = outDir.replace(/\/+$/, "");
  return dir + "/" + prefix + "-" + pass + ".png";
}

async function buildAndSavePass(name, scene, cam, buffers, legend, extra, outDir, prefix) {
  const width = cam.resolution;
  const height = cam.resolution;
  const rgba = makeRgba(width, height);
  const meta = { width, height };
  if (name === "id") {
    const colors = new Array(scene.parts.length);
    for (const item of legend) colors[item.partIndex] = item.rgb;
    for (let i = 0; i < buffers.id.length; i++) {
      const gid = buffers.id[i];
      if (gid < 0) continue;
      const color = colors[scene.triPart[gid]];
      const x = i % width;
      const y = Math.floor(i / width);
      putRgba(rgba, width, height, x, y, color[0] / 255, color[1] / 255, color[2] / 255);
    }
    meta.encoding = "RGB8 part colour, background #000000, raw sRGB values without colour management";
    meta.legend = legend.map((item) => ({
      part: { id: item.part.id, label: item.part.label, name: item.part.name },
      color: item.rgb,
    }));
    meta.background = [0, 0, 0];
  } else if (name === "depth") {
    let minDepth = Infinity;
    let maxDepth = -Infinity;
    for (let i = 0; i < buffers.id.length; i++) {
      if (buffers.id[i] < 0) continue;
      const d = buffers.depth[i];
      if (d < minDepth) minDepth = d;
      if (d > maxDepth) maxDepth = d;
    }
    for (let i = 0; i < buffers.id.length; i++) {
      if (buffers.id[i] < 0) continue;
      const d = buffers.depth[i];
      const v = maxDepth > minDepth ? Math.max(1, Math.min(255, Math.round(255 - 254 * (d - minDepth) / (maxDepth - minDepth)))) : 255;
      const x = i % width;
      const y = Math.floor(i / width);
      putRgba(rgba, width, height, x, y, v / 255, v / 255, v / 255);
    }
    meta.encoding = "gray8 along camera forward depth: near=255, far=1, background=0";
    meta.depth_range = {
      near_m: Number.isFinite(minDepth) ? clean(minDepth) : null,
      far_m: Number.isFinite(maxDepth) ? clean(maxDepth) : null,
    };
    meta.background = [0, 0, 0];
  } else if (name === "normal") {
    for (let i = 0; i < buffers.id.length; i++) {
      const gid = buffers.id[i];
      if (gid < 0) continue;
      const n = scene.triNormal;
      const nx = n[3 * gid], ny = n[3 * gid + 1], nz = n[3 * gid + 2];
      const r = Math.max(0, Math.min(255, Math.round((nx * 0.5 + 0.5) * 255)));
      const g = Math.max(0, Math.min(255, Math.round((ny * 0.5 + 0.5) * 255)));
      const b = Math.max(0, Math.min(255, Math.round((nz * 0.5 + 0.5) * 255)));
      const x = i % width;
      const y = Math.floor(i / width);
      putRgba(rgba, width, height, x, y, r / 255, g / 255, b / 255);
    }
    meta.encoding = "world-space unit geometric normal * 0.5 + 0.5, RGB8, background #000000";
    meta.background = [0, 0, 0];
  } else if (name === "silhouette") {
    let visible = 0;
    for (let i = 0; i < buffers.id.length; i++) {
      if (buffers.id[i] < 0) continue;
      visible++;
      const x = i % width;
      const y = Math.floor(i / width);
      putRgba(rgba, width, height, x, y, 1, 1, 1);
    }
    meta.encoding = "binary visibility mask: visible=#FFFFFF, background=#000000";
    meta.visible_pixels = visible;
    meta.coverage = visible / (width * height);
    meta.background = [0, 0, 0];
  } else if (name === "section") {
    const section = extra.section;
    const keepSign = section.keep === "negative" ? 1 : -1;
    const sectionClip = (p) => {
      const side = (p[0] - section.origin[0]) * section.normal[0] + (p[1] - section.origin[1]) * section.normal[1] + (p[2] - section.origin[2]) * section.normal[2];
      return keepSign * side;
    };
    const secBuffers = makeBuffers(width, height, 0, 0);
    rasterizeScene(scene, cam, secBuffers, sectionClip);
    const light = normalize3([0.25, -0.55, 0.8]);
    let keptPixels = 0;
    for (let i = 0; i < secBuffers.id.length; i++) {
      const gid = secBuffers.id[i];
      if (gid < 0) continue;
      keptPixels++;
      const n = scene.triNormal;
      const dot = Math.abs(n[3 * gid] * light[0] + n[3 * gid + 1] * light[1] + n[3 * gid + 2] * light[2]);
      const level = Math.max(0, Math.min(255, Math.round(72 + 150 * Math.min(1, dot))));
      const x = i % width;
      const y = Math.floor(i / width);
      putRgba(rgba, width, height, x, y, level / 255, level / 255, level / 255);
    }
    const segments = [];
    let contourLength = 0;
    for (let g = 0; g < scene.flatTriangles; g++) {
      const base = 9 * g;
      const pts = [
        [scene.triP[base], scene.triP[base + 1], scene.triP[base + 2]],
        [scene.triP[base + 3], scene.triP[base + 4], scene.triP[base + 5]],
        [scene.triP[base + 6], scene.triP[base + 7], scene.triP[base + 8]],
      ];
      const dist = pts.map((p) => (p[0] - section.origin[0]) * section.normal[0] + (p[1] - section.origin[1]) * section.normal[1] + (p[2] - section.origin[2]) * section.normal[2]);
      const onPlane = dist.map((d) => Math.abs(d) <= 1e-12);
      if (onPlane[0] && onPlane[1] && onPlane[2]) continue;
      const crossings = [];
      const addCrossing = (p) => {
        for (const q of crossings) {
          if (Math.abs(p[0] - q[0]) + Math.abs(p[1] - q[1]) + Math.abs(p[2] - q[2]) < 1e-12) return;
        }
        crossings.push(p);
      };
      for (let k = 0; k < 3; k++) {
        if (onPlane[k]) addCrossing(pts[k]);
      }
      for (let k = 0; k < 3; k++) {
        const j = (k + 1) % 3;
        if ((dist[k] < 0 && dist[j] > 0) || (dist[k] > 0 && dist[j] < 0)) {
          const t = dist[k] / (dist[k] - dist[j]);
          addCrossing([
            pts[k][0] + (pts[j][0] - pts[k][0]) * t,
            pts[k][1] + (pts[j][1] - pts[k][1]) * t,
            pts[k][2] + (pts[j][2] - pts[k][2]) * t,
          ]);
        }
      }
      if (crossings.length < 2) continue;
      let bestA = crossings[0], bestB = crossings[1], bestLen = -1;
      for (let a = 0; a < crossings.length; a++) {
        for (let b = a + 1; b < crossings.length; b++) {
          const ddx = crossings[b][0] - crossings[a][0];
          const ddy = crossings[b][1] - crossings[a][1];
          const ddz = crossings[b][2] - crossings[a][2];
          const dlen = Math.sqrt(ddx * ddx + ddy * ddy + ddz * ddz);
          if (dlen > bestLen) { bestLen = dlen; bestA = crossings[a]; bestB = crossings[b]; }
        }
      }
      if (!(bestLen > 1e-12)) continue;
      segments.push([bestA, bestB]);
      contourLength += bestLen;
    }
    let contourPixels = 0;
    const contourSeen = new Uint8Array(width * height);
    const contourColor = [255, 136, 48];
    const tolerance = 1e-4 * Math.max(1.0, cam.distance);
    for (const seg of segments) {
      const pa = projectPoint(cam, seg[0]);
      const pb = projectPoint(cam, seg[1]);
      if (!pa || !pb) continue;
      const stepCount = Math.max(1, Math.ceil(Math.max(Math.abs(pb[0] - pa[0]), Math.abs(pb[1] - pa[1])) * 2.0));
      for (let s = 0; s <= stepCount; s++) {
        const t = s / stepCount;
        const wx = seg[0][0] + (seg[1][0] - seg[0][0]) * t;
        const wy = seg[0][1] + (seg[1][1] - seg[0][1]) * t;
        const wz = seg[0][2] + (seg[1][2] - seg[0][2]) * t;
        const depth = (wx - cam.location[0]) * cam.forward[0] + (wy - cam.location[1]) * cam.forward[1] + (wz - cam.location[2]) * cam.forward[2];
        if (!(depth >= cam.clip_start && depth <= cam.clip_end)) continue;
        const pr = projectPoint(cam, [wx, wy, wz]);
        if (!pr) continue;
        const x = Math.floor(pr[0]);
        const y = Math.floor(pr[1]);
        if (x < 0 || y < 0 || x >= width || y >= height) continue;
        const idx = y * width + x;
        const occluder = secBuffers.depth[idx];
        if (depth <= occluder + tolerance) {
          putRgba(rgba, width, height, x, y, contourColor[0] / 255, contourColor[1] / 255, contourColor[2] / 255);
          if (!contourSeen[idx]) {
            contourSeen[idx] = 1;
            contourPixels++;
          }
        }
      }
    }
    meta.encoding = "clipped kept-side geometry grayscale + cut contour RGB(255,136,48), background #000000";
    meta.plane = { origin: section.origin, normal: section.normal };
    if (section.axis !== undefined) {
      meta.axis = section.axis;
      meta.value = section.value;
    }
    meta.keep = section.keep;
    meta.contour_segments = segments.length;
    meta.contour_length_m = clean(contourLength);
    meta.contour_pixels = contourPixels;
    meta.kept_pixels = keptPixels;
    meta.contour_color = contourColor;
    meta.background = [0, 0, 0];
  }
  const path = imagePassPath(outDir, prefix, name);
  const saved = await saveRgbaPng(name, width, height, rgba, path);
  if (saved.error) {
    return { error: errorResult("preview", "WRITE_FAILED", "could not write " + name + " preview to " + path + ": " + saved.error, "Ensure out_dir exists and is writable, then retry preview") };
  }
  meta.path = saved.path || path;
  meta.bytes = saved.bytes;
  return { meta };
}

async function actionPreview(params) {
  const unknown = checkKeys(params, ALLOWED_KEYS.preview, "preview", "for action preview", "preview");
  if (unknown) return unknown;
  const camResult = buildCamera(params, "preview");
  if (camResult.error) return camResult.error;
  const cam = camResult.camera;
  let passes = ["id", "depth", "normal", "silhouette"];
  if (params.passes !== undefined && params.passes !== null) {
    if (!Array.isArray(params.passes) || params.passes.some((name) => typeof name !== "string")) {
      return errorResult("preview", "INVALID_PARAMS", "passes must be an array of pass names", "Use a subset of id, depth, normal, silhouette, section");
    }
    const seen = new Set();
    for (const name of params.passes) {
      if (PASS_NAMES.indexOf(name) === -1) {
        return errorResult("preview", "INVALID_PARAMS", "unknown preview pass " + JSON.stringify(name), "Use a subset of id, depth, normal, silhouette, section");
      }
      if (seen.has(name)) {
        return errorResult("preview", "INVALID_PARAMS", "duplicate preview pass " + JSON.stringify(name), "List each pass once");
      }
      seen.add(name);
    }
    passes = params.passes.slice();
  }
  const hasSection = passes.indexOf("section") !== -1;
  if (hasSection && passes.length > 1) {
    return errorResult(
      "preview",
      "INVALID_PARAMS",
      "the section pass must be requested alone and cannot be mixed with ordinary passes",
      "Request passes:['section'] for a non-pickable section view, then request ordinary passes separately for a pickable state"
    );
  }
  let section = null;
  if (hasSection) {
    if (params.section === undefined || params.section === null) {
      return errorResult("preview", "INVALID_PARAMS", "the section pass requires params.section", "Pass section:{axis:'z',value:0.1} or section:{plane:{origin,normal}}");
    }
    const sec = validateSection(params.section);
    if (sec.error) return sec.error;
    section = sec.section;
  } else if (params.section !== undefined && params.section !== null) {
    return errorResult("preview", "INVALID_PARAMS", "section was supplied without requesting the section pass", "Request passes:['section'] with section, or omit section for ordinary previews");
  }
  let outDir = null;
  let prefix = "picking";
  if (passes.length > 0) {
    if (typeof params.out_dir !== "string" || params.out_dir.length === 0) {
      return errorResult("preview", "INVALID_PARAMS", "out_dir is required when passes is non-empty", "Pass an existing writable directory path in out_dir");
    }
    outDir = params.out_dir;
    if (params.prefix !== undefined && params.prefix !== null) {
      if (typeof params.prefix !== "string" || !/^[A-Za-z0-9._-]+$/.test(params.prefix)) {
        return errorResult("preview", "INVALID_PARAMS", "prefix must be a nonempty string of letters, digits, dot, underscore or hyphen", "Omit prefix or pass a simple file-name prefix such as picking");
      }
      prefix = params.prefix;
    }
  } else if (params.out_dir !== undefined && params.out_dir !== null) {
    if (typeof params.out_dir !== "string" || params.out_dir.length === 0) {
      return errorResult("preview", "INVALID_PARAMS", "out_dir must be a nonempty string when supplied", "Pass a directory path or omit out_dir");
    }
  }
  const scene = extractScene(cam);
  if (scene.error) {
    scene.error.action = "preview";
    scene.error.read_only = true;
    return scene.error;
  }
  const tokens = computeTokens(scene, cam, section);
  const legend = assignLegendColors(scene.parts);
  let buffers = null;
  if (!hasSection && passes.length > 0) {
    buffers = makeBuffers(cam.resolution, cam.resolution, 0, 0);
    rasterizeScene(scene, cam, buffers, null);
  }
  const passResults = {};
  for (const name of passes) {
    const built = await buildAndSavePass(name, scene, cam, buffers, legend, { section }, outDir, prefix);
    if (built.error) return built.error;
    passResults[name] = built.meta;
  }
  return {
    ok: true,
    action: "preview",
    read_only: true,
    changed: false,
    camera: cam.settings,
    state: tokens.state,
    passes: passResults,
  };
}

function rayTriangle(origin, dir, p0x, p0y, p0z, p1x, p1y, p1z, p2x, p2y, p2z, eps) {
  const e1x = p1x - p0x, e1y = p1y - p0y, e1z = p1z - p0z;
  const e2x = p2x - p0x, e2y = p2y - p0y, e2z = p2z - p0z;
  const px = dir[1] * e2z - dir[2] * e2y;
  const py = dir[2] * e2x - dir[0] * e2z;
  const pz = dir[0] * e2y - dir[1] * e2x;
  const det = e1x * px + e1y * py + e1z * pz;
  if (Math.abs(det) < 1e-12) return null;
  const inv = 1.0 / det;
  const tx = origin[0] - p0x, ty = origin[1] - p0y, tz = origin[2] - p0z;
  const u = (tx * px + ty * py + tz * pz) * inv;
  if (u < -eps || u > 1.0 + eps) return null;
  const qx = ty * e1z - tz * e1y;
  const qy = tz * e1x - tx * e1z;
  const qz = tx * e1y - ty * e1x;
  const v = (dir[0] * qx + dir[1] * qy + dir[2] * qz) * inv;
  if (v < -eps || u + v > 1.0 + eps) return null;
  const t = (e2x * qx + e2y * qy + e2z * qz) * inv;
  if (!(t > 1e-9)) return null;
  return { t, u, v };
}

function partInfo(part) {
  return {
    id: part.id,
    label: part.label,
    name: part.name,
    parent: part.parent,
    type: part.type,
    evaluated: true,
    geometry: part.geometry,
    modifiers: part.modifiers.slice(),
    base_mesh_mappable: part.base_mesh_mappable,
  };
}

function pickPoint(scene, cam, point) {
  if (!Array.isArray(point) || point.length !== 2 || !isNum(point[0]) || !isNum(point[1])) {
    return { error: errorResult("pick", "INVALID_PARAMS", "point must be a finite [x,y] pixel coordinate", "Pass point as two finite numbers in top-left pixel coordinates") };
  }
  const px = point[0], py = point[1];
  if (px < 0 || py < 0 || px >= cam.resolution || py >= cam.resolution) {
    return { error: errorResult("pick", "INVALID_PARAMS", "point must satisfy 0 <= x < resolution and 0 <= y < resolution (resolution " + cam.resolution + ")", "Pass a pixel coordinate inside the preview frame; pixel centers are at col+0.5,row+0.5") };
  }
  const ray = pixelRay(cam, px, py);
  let bestT = Infinity;
  let bestGid = -1;
  const eps = 1e-9;
  for (let g = 0; g < scene.flatTriangles; g++) {
    const base = 9 * g;
    const hit = rayTriangle(
      ray.origin, ray.direction,
      scene.triP[base], scene.triP[base + 1], scene.triP[base + 2],
      scene.triP[base + 3], scene.triP[base + 4], scene.triP[base + 5],
      scene.triP[base + 6], scene.triP[base + 7], scene.triP[base + 8],
      eps
    );
    if (!hit) continue;
    if (hit.t >= bestT) continue;
    const hx = ray.origin[0] + ray.direction[0] * hit.t;
    const hy = ray.origin[1] + ray.direction[1] * hit.t;
    const hz = ray.origin[2] + ray.direction[2] * hit.t;
    const depth = (hx - cam.location[0]) * cam.forward[0] + (hy - cam.location[1]) * cam.forward[1] + (hz - cam.location[2]) * cam.forward[2];
    if (!(depth >= cam.clip_start && depth <= cam.clip_end)) continue;
    bestT = hit.t;
    bestGid = g;
  }
  if (bestGid < 0) {
    return { hit: false, point: [clean(px), clean(py)], ray: ray };
  }
  const base = 9 * bestGid;
  const origin = ray.origin, direction = ray.direction;
  const hx = origin[0] + direction[0] * bestT;
  const hy = origin[1] + direction[1] * bestT;
  const hz = origin[2] + direction[2] * bestT;
  const depth = (hx - cam.location[0]) * cam.forward[0] + (hy - cam.location[1]) * cam.forward[1] + (hz - cam.location[2]) * cam.forward[2];
  const part = scene.parts[scene.triPart[bestGid]];
  return {
    hit: true,
    point: [clean(px), clean(py)],
    gid: bestGid,
    part: part,
    face: {
      polygon: scene.triPolygon[bestGid],
      triangle: scene.triLocal[bestGid],
    },
    point_m: [clean(hx), clean(hy), clean(hz)],
    normal: [clean(scene.triNormal[3 * bestGid]), clean(scene.triNormal[3 * bestGid + 1]), clean(scene.triNormal[3 * bestGid + 2])],
    depth_m: clean(depth),
    ray_distance_m: clean(bestT),
  };
}

function boxPixelBounds(rect, resolution) {
  if (!Array.isArray(rect) || rect.length !== 4 || !rect.every(isNum)) {
    return { error: "rect must be four finite pixel coordinates [x0,y0,x1,y1]" };
  }
  const x0 = rect[0], y0 = rect[1], x1 = rect[2], y1 = rect[3];
  if (!(x1 > x0) || !(y1 > y0)) {
    return { error: "rect must satisfy x1 > x0 and y1 > y0" };
  }
  const cx0 = Math.max(0, Math.ceil(x0 - 0.5));
  const cx1 = Math.min(resolution, Math.ceil(x1 - 0.5));
  const cy0 = Math.max(0, Math.ceil(y0 - 0.5));
  const cy1 = Math.min(resolution, Math.ceil(y1 - 0.5));
  if (cx1 <= cx0 || cy1 <= cy0) {
    return { error: "rect selects no pixel centres inside the preview frame" };
  }
  return { x0: cx0, y0: cy0, x1: cx1, y1: cy1, width: cx1 - cx0, height: cy1 - cy0 };
}

function collectPartPolygons(buffers, scene) {
  const partStats = new Map();
  for (let i = 0; i < buffers.id.length; i++) {
    const gid = buffers.id[i];
    if (gid < 0) continue;
    const partIndex = scene.triPart[gid];
    let stat = partStats.get(partIndex);
    if (!stat) {
      stat = { pixels: 0, polygons: new Set() };
      partStats.set(partIndex, stat);
    }
    stat.pixels++;
    stat.polygons.add(scene.triPolygon[gid]);
  }
  return partStats;
}

function boxPick(scene, cam, rect) {
  const bounds = boxPixelBounds(rect, cam.resolution);
  if (bounds.error) {
    return { error: errorResult("box", "INVALID_PARAMS", bounds.error, "Pass rect [x0,y0,x1,y1] with x1>x0, y1>y0 overlapping preview pixel centres") };
  }
  const buffers = makeBuffers(bounds.width, bounds.height, bounds.x0, bounds.y0);
  rasterizeScene(scene, cam, buffers, null);
  const stats = collectPartPolygons(buffers, scene);
  const totalPixels = bounds.width * bounds.height;
  const parts = [];
  let visiblePixels = 0;
  for (let pi = 0; pi < scene.parts.length; pi++) {
    const stat = stats.get(pi);
    if (!stat) continue;
    visiblePixels += stat.pixels;
    const polygons = Array.from(stat.polygons).sort((a, b) => a - b);
    parts.push({
      part: partInfo(scene.parts[pi]),
      visible_pixels: stat.pixels,
      coverage: stat.pixels / totalPixels,
      faces: {
        count: polygons.length,
        samples: polygons.slice(0, 8),
      },
    });
  }
  return {
    hit: visiblePixels > 0,
    rect: [clean(rect[0]), clean(rect[1]), clean(rect[2]), clean(rect[3])],
    pixel_rect: [bounds.x0, bounds.y0, bounds.x1, bounds.y1],
    pixels: { width: bounds.width, height: bounds.height, count: totalPixels },
    visible_pixels: visiblePixels,
    coverage: visiblePixels / totalPixels,
    parts: parts,
    stats: stats,
  };
}

function pickResultData(base, picked) {
  if (!picked.hit) {
    return { ...base, hit: false, part: null, face: null, point_m: null, normal: null, depth_m: null, ray_distance_m: null };
  }
  return {
    ...base,
    hit: true,
    part: partInfo(picked.part),
    face: picked.face,
    point_m: picked.point_m,
    normal: picked.normal,
    depth_m: picked.depth_m,
    ray_distance_m: picked.ray_distance_m,
  };
}

function actionPick(params) {
  const unknown = checkKeys(params, ALLOWED_KEYS.pick, "pick", "for action pick", "pick");
  if (unknown) return unknown;
  const validated = validatePickState(params, "pick");
  if (validated.error) return validated.error;
  const cam = validated.camera;
  const picked = pickPoint(validated.scene, cam, params.point);
  if (picked.error) return picked.error;
  return pickResultData(
    {
      ok: true,
      action: "pick",
      read_only: true,
      changed: false,
      state_token: validated.state.token,
    },
    picked
  );
}

function actionBox(params) {
  const unknown = checkKeys(params, ALLOWED_KEYS.box, "box", "for action box", "box");
  if (unknown) return unknown;
  const validated = validatePickState(params, "box");
  if (validated.error) return validated.error;
  const cam = validated.camera;
  const boxed = boxPick(validated.scene, cam, params.rect);
  if (boxed.error) return boxed.error;
  const parts = boxed.parts.map((item) => ({
    part: item.part,
    visible_pixels: item.visible_pixels,
    coverage: item.coverage,
    faces: item.faces,
  }));
  return {
    ok: true,
    action: "box",
    read_only: true,
    changed: false,
    state_token: validated.state.token,
    hit: boxed.hit,
    rect: boxed.rect,
    pixel_rect: boxed.pixel_rect,
    pixels: boxed.pixels,
    visible_pixels: boxed.visible_pixels,
    coverage: boxed.coverage,
    parts: parts,
  };
}

function editTargetObjects() {
  const objects = [];
  const seen = new Set();
  const add = (ob) => {
    if (!ob || seen.has(ob.name)) return;
    seen.add(ob.name);
    objects.push(ob);
  };
  for (const ob of C.scene.objects) {
    if (ob.type !== "MESH") continue;
    add(ob);
    let parent = ob.parent;
    while (parent) {
      if (parent.type === "EMPTY") add(parent);
      parent = parent.parent;
    }
  }
  return objects;
}

function selectionTargetForPart(part) {
  if (!part.hasRawId || typeof part.rawId !== "string" || part.rawId.length === 0) {
    return { error: "INVALID_TARGET_ID", message: "part '" + part.name + "' has no nonempty string bk_id; existing selection targets require a unique string bk_id" };
  }
  const matches = [];
  for (const ob of editTargetObjects()) {
    const id = idValue(rawProp(ob, "bk_id"));
    if (typeof id === "string" && id === part.rawId) matches.push(ob);
  }
  if (matches.length === 0) {
    return { error: "INVALID_TARGET_ID", message: "string bk_id '" + part.rawId + "' does not resolve in the active scene" };
  }
  if (matches.length > 1) {
    return { error: "DUPLICATE_TARGET_ID", message: "string bk_id '" + part.rawId + "' matches " + matches.length + " scene parts; existing selection targets must be unique" };
  }
  if (matches[0].name !== part.name || matches[0].type !== "MESH") {
    return { error: "INVALID_TARGET_ID", message: "part '" + part.name + "' does not own the unique MESH target for bk_id '" + part.rawId + "'" };
  }
  return { target: part.rawId };
}

function polygonSetBounds(part, polygons) {
  let minX = Infinity, minY = Infinity, minZ = Infinity;
  let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
  let found = false;
  for (const poly of polygons) {
    const start = part.polyStart[poly];
    const total = part.polyTotal[poly];
    if (start === undefined || total === undefined || start < 0 || total <= 0) continue;
    for (let k = 0; k < total; k++) {
      const vi = part.loopVert[start + k];
      if (vi === undefined || 3 * vi + 2 >= part.world.length) continue;
      const x = part.world[3 * vi], y = part.world[3 * vi + 1], z = part.world[3 * vi + 2];
      if (!Number.isFinite(x + y + z)) continue;
      found = true;
      if (x < minX) minX = x;
      if (y < minY) minY = y;
      if (z < minZ) minZ = z;
      if (x > maxX) maxX = x;
      if (y > maxY) maxY = y;
      if (z > maxZ) maxZ = z;
    }
  }
  if (!found) return null;
  const pad = 1e-6;
  return {
    min: [clean(minX - pad), clean(minY - pad), clean(minZ - pad)],
    max: [clean(maxX + pad), clean(maxY + pad), clean(maxZ + pad)],
  };
}


function sameIndexList(a, b) {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}

function listDifference(expected, actual) {
  const expectedSet = new Set(expected);
  const actualSet = new Set(actual);
  const extra = actual.filter((value) => !expectedSet.has(value));
  const missing = expected.filter((value) => !actualSet.has(value));
  return {
    extra_count: extra.length,
    missing_count: missing.length,
    extra_samples: extra.slice(0, 8),
    missing_samples: missing.slice(0, 8),
  };
}

function verifyExactRegionSelection(part, polygons, bounds) {
  const EPSILON = 1e-9;
  const nv = Math.floor(part.world.length / 3);
  const selected = new Uint8Array(nv);
  const actualVertices = [];
  for (let i = 0; i < nv; i++) {
    const x = part.world[3 * i], y = part.world[3 * i + 1], z = part.world[3 * i + 2];
    if (
      x >= bounds.min[0] - EPSILON && x <= bounds.max[0] + EPSILON &&
      y >= bounds.min[1] - EPSILON && y <= bounds.max[1] + EPSILON &&
      z >= bounds.min[2] - EPSILON && z <= bounds.max[2] + EPSILON
    ) {
      selected[i] = 1;
      actualVertices.push(i);
    }
  }
  const edgeVerts = part.edgeVerts;
  const ne = Math.floor(edgeVerts.length / 2);
  const actualEdges = [];
  const edgeMap = new Map();
  for (let ei = 0; ei < ne; ei++) {
    const a = edgeVerts[2 * ei], b = edgeVerts[2 * ei + 1];
    if (a < 0 || b < 0 || a >= nv || b >= nv) continue;
    const key = edgeKey(a, b);
    if (!edgeMap.has(key)) edgeMap.set(key, ei);
    if (selected[a] && selected[b]) actualEdges.push(ei);
  }
  const nf = part.polyStart.length;
  const actualFaces = [];
  for (let fi = 0; fi < nf; fi++) {
    const start = part.polyStart[fi];
    const total = part.polyTotal[fi];
    if (!(start >= 0 && total > 0 && start + total <= part.loopVert.length)) continue;
    let inside = true;
    for (let k = 0; k < total; k++) {
      const vi = part.loopVert[start + k];
      if (vi < 0 || vi >= nv || !selected[vi]) { inside = false; break; }
    }
    if (inside) actualFaces.push(fi);
  }

  const expectedVertexSet = new Set();
  const expectedEdgeSet = new Set();
  const expectedFaceSet = new Set();
  let missingEdge = null;
  for (const poly of polygons) {
    const start = part.polyStart[poly];
    const total = part.polyTotal[poly];
    if (start === undefined || total === undefined || start < 0 || total <= 0 || start + total > part.loopVert.length) {
      return { exact: false, reason: "invalid visible polygon index " + poly };
    }
    expectedFaceSet.add(poly);
    for (let k = 0; k < total; k++) expectedVertexSet.add(part.loopVert[start + k]);
    for (let k = 0; k < total; k++) {
      const a = part.loopVert[start + k];
      const b = part.loopVert[start + ((k + 1) % total)];
      if (a === b) continue;
      const ei = edgeMap.get(edgeKey(a, b));
      if (ei === undefined) {
        missingEdge = { polygon: poly, vertices: [a, b] };
        break;
      }
      expectedEdgeSet.add(ei);
    }
    if (missingEdge) break;
  }
  const expectedVertices = Array.from(expectedVertexSet).sort((a, b) => a - b);
  const expectedEdges = Array.from(expectedEdgeSet).sort((a, b) => a - b);
  const expectedFaces = Array.from(expectedFaceSet).sort((a, b) => a - b);
  const exact =
    missingEdge === null &&
    sameIndexList(actualVertices, expectedVertices) &&
    sameIndexList(actualEdges, expectedEdges) &&
    sameIndexList(actualFaces, expectedFaces);
  if (exact) return { exact: true };
  return {
    exact: false,
    details: {
      expected: {
        vertices: expectedVertices.length,
        edges: expectedEdges.length,
        faces: expectedFaces.length,
      },
      actual: {
        vertices: actualVertices.length,
        edges: actualEdges.length,
        faces: actualFaces.length,
      },
      differences: {
        vertices: listDifference(expectedVertices, actualVertices),
        edges: listDifference(expectedEdges, actualEdges),
        faces: listDifference(expectedFaces, actualFaces),
      },
      reason: missingEdge !== null
        ? "a visible face boundary edge is missing from the base mesh edge list"
        : "the world region box selects different base vertices, edges or faces than the visible polygons",
    },
  };
}

function actionSelection(params) {
  const unknown = checkKeys(params, ALLOWED_KEYS.selection, "selection", "for action selection", "selection");
  if (unknown) return unknown;
  const hasPoint = params.point !== undefined && params.point !== null;
  const hasRect = params.rect !== undefined && params.rect !== null;
  if (hasPoint === hasRect) {
    return errorResult("selection", "INVALID_PARAMS", "selection requires exactly one of point or rect", "Pass point [x,y] for a single face or rect [x0,y0,x1,y1] for a visible rectangle");
  }
  const validated = validatePickState(params, "selection");
  if (validated.error) return validated.error;
  const cam = validated.camera;
  const scene = validated.scene;

  let kind;
  let source;
  let selected = [];
  if (hasPoint) {
    kind = "point";
    const picked = pickPoint(scene, cam, params.point);
    if (picked.error) {
      picked.error.action = "selection";
      return picked.error;
    }
    source = { point: picked.point };
    if (!picked.hit) {
      return errorResult("selection", "EMPTY_SELECTION", "point matched no visible geometry", "Pick a point on visible geometry or use one-shot action pick", { point: picked.point });
    }
    selected.push({ part: picked.part, polygons: new Set([picked.face.polygon]) });
  } else {
    kind = "box";
    const boxed = boxPick(scene, cam, params.rect);
    if (boxed.error) {
      boxed.error.action = "selection";
      return boxed.error;
    }
    source = { rect: boxed.rect, pixel_rect: boxed.pixel_rect };
    if (!boxed.hit) {
      return errorResult("selection", "EMPTY_SELECTION", "rect matched no visible geometry", "Draw a rectangle over visible geometry or use one-shot action box", { rect: boxed.rect });
    }
    for (let pi = 0; pi < scene.parts.length; pi++) {
      const stat = boxed.stats.get(pi);
      if (stat) selected.push({ part: scene.parts[pi], polygons: stat.polygons });
    }
  }

  const unmappable = selected.filter((item) => !item.part.base_mesh_mappable);
  if (unmappable.length > 0) {
    return errorResult(
      "selection",
      "UNMAPPABLE_BASE_SELECTION",
      "cannot map picked evaluated face(s) to the base mesh for part(s): " + unmappable.map((item) => item.part.name).join(", "),
      "Use one-shot pick/box for evaluated geometry, or apply/remove modifiers or edit the base mesh before creating a saved semantic selection",
      {
        parts: unmappable.map((item) => ({
          id: item.part.id,
          name: item.part.name,
          label: item.part.label,
          modifiers: item.part.modifiers.slice(),
          base_mesh_mappable: false,
        })),
        reason: "evaluated geometry differs from the base mesh, so face indices and vertices cannot be mapped reliably",
      },
      { kind, ...source }
    );
  }

  const targetErrors = [];
  const inexactErrors = [];
  const mapped = [];
  for (const item of selected) {
    const target = selectionTargetForPart(item.part);
    if (target.error) {
      targetErrors.push({ code: target.error, message: target.message, part: { id: item.part.id, name: item.part.name, label: item.part.label } });
      continue;
    }
    const bounds = polygonSetBounds(item.part, item.polygons);
    if (!bounds) {
      targetErrors.push({ code: "EMPTY_SELECTION", message: "visible polygons on part '" + item.part.name + "' have no usable vertices", part: { id: item.part.id, name: item.part.name, label: item.part.label } });
      continue;
    }
    const exactness = verifyExactRegionSelection(item.part, item.polygons, bounds);
    if (!exactness.exact) {
      const detail = exactness.details || { reason: exactness.reason };
      inexactErrors.push({
        target: target.target,
        name: item.part.name,
        label: item.part.label,
        bounds: { min: bounds.min, max: bounds.max },
        ...detail,
      });
      continue;
    }
    mapped.push({
      target: target.target,
      selection: { by: "region", min: bounds.min, max: bounds.max, space: "world" },
      part: partInfo(item.part),
      polygons: {
        count: item.polygons.size,
        samples: Array.from(item.polygons).sort((a, b) => a - b).slice(0, 8),
      },
    });
  }
  if (targetErrors.length > 0) {
    const first = targetErrors[0];
    return errorResult(
      "selection",
      first.code,
      first.message,
      "Existing semantic selection targets need one unique nonempty string bk_id on the base-mesh MESH part",
      { parts: targetErrors },
      { kind, ...source }
    );
  }
  if (inexactErrors.length > 0) {
    return errorResult(
      "selection",
      "INEXACT_REGION_SELECTION",
      "the world region box does not exactly match the picked base faces, edges and vertices for part(s): " + inexactErrors.map((item) => item.name).join(", "),
      "Use one-shot pick/box results, or choose a face set whose world region box selects exactly those base vertices, edges and faces; approximate region selections are rejected",
      { parts: inexactErrors, reason: "region selection must match all selected faces, edges and vertices exactly" },
      { kind, ...source }
    );
  }
  mapped.sort((a, b) => (a.target < b.target ? -1 : a.target > b.target ? 1 : 0));
  return {
    ok: true,
    action: "selection",
    read_only: true,
    changed: false,
    state_token: validated.state.token,
    kind,
    ...source,
    selections: mapped,
  };
}

async function run() {
  const input = typeof params === "undefined" || params === null ? {} : params;
  if (!isObj(input)) {
    return errorResult(null, "INVALID_PARAMS", "params must be a JSON object with an action", "Pass action preview, pick, box or selection");
  }
  const action = input.action;
  if (typeof action !== "string" || ACTIONS.indexOf(action) === -1) {
    return errorResult(typeof action === "string" ? action : null, "INVALID_PARAMS", "action must be preview, pick, box or selection (got " + JSON.stringify(action) + ")", "Use action preview, pick, box or selection");
  }
  if (action === "preview") return await actionPreview(input);
  if (action === "pick") return actionPick(input);
  if (action === "box") return actionBox(input);
  return actionSelection(input);
}

return await run();
