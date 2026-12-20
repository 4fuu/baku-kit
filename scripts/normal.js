// Tangent-space normal/high-to-low projection and static self-baked ambient
// occlusion first samples for Baku 0.7.5. Shared preflight validates static
// evaluated meshes, target UV layout and unexpanded occupancy; channel checks
// separately verify tangent normals, source projection rays and AO values.

const BK_OP = "normal";
const BK_GENERATOR = "baku-kit/normal";
const BK_AO_OP = "ao";
const BK_AO_GENERATOR = "baku-kit/ao";
const BK_SCHEMA = 1;
const BK_DEFAULT_RESOLUTION = 1024;
const BK_MAX_RESOLUTION = 4096;
const BK_DEFAULT_MARGIN_PX = 0;
const BK_MAX_MARGIN_PX = 64;
const BK_UV_AREA_EPS = 1e-14;
const BK_UV_BOUNDS_EPS = 1e-6;
const BK_ISLAND_UV_TOL = 1e-5;
const BK_MAX_MARGIN_SAMPLES = 8;
const BK_MAX_GEOMETRY_SAMPLES = 16;
const BK_MAX_MISSING_SAMPLES = 8;
const BK_MAX_PROJECTION_SAMPLES = 8;
const BK_TRANSFORM_TOL = 1e-5;
const BK_GEOMETRY_REL_AREA_EPS = 1e-12;
const BK_MAX_ISLAND_SAMPLES = 4;
const BK_MAX_READBACK_SAMPLES = 24;
const BK_RAY_EPS = 1e-7;
const BK_NORMAL_TOLERANCE = 0.0005;
const BK_TRANSMIT_COLOR = [0.2, 0.4, 0.8];
const BK_TRANSMIT_TOLERANCE = 0.0005;
const BK_NEIGHBOR_RISK_EPS = 1e-9;
const BK_RAY_TIE_EPS = 1e-12;
const BK_BVH_LEAF_SIZE = 8;
const BK_AO_MAX_SAMPLES = 256;
const BK_AO_MAX_SEED = 2147483647;
const BK_AO_CHANNEL_TOLERANCE = 0.0005;
const BK_AO_RANGE_TOLERANCE = 0.0005;
const BK_AO_REPRO_LINEAR_TOLERANCE = 0.004;
const BK_AO_REPRO_BYTE_TOLERANCE = 1;
const bkBvhStack = [];
const bkFloat32Scratch = new Float32Array(1);
const bkFloat32BitScratch = new Uint32Array(bkFloat32Scratch.buffer);

function bkFail(code, message, hint, details) {
  const err = new Error("normal: " + message);
  err.bkNormal = true;
  err.bkCode = code;
  err.bkMessage = message;
  err.bkHint = hint;
  err.bkDetails = details;
  return err;
}

function bkFailAo(code, message, hint, details) {
  const err = new Error("ao: " + message);
  err.bkAo = true;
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
      hint: err.bkHint || (err.bkAo
        ? "Check docs/ao.md for supported static self-bake AO options"
        : "Check docs/normal.md for supported transforms, UV, projection and normal options")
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

function bkPixelChecksum(encoded) {
  let sum = 2166136261;
  for (let i = 0; i < encoded.length; i++) {
    sum = Math.imul(sum ^ Math.round(encoded[i] * 255), 16777619);
  }
  return sum >>> 0;
}

function bkClean(value) {
  return value === 0 ? 0 : value;
}

function bkSceneUnitInfo() {
  let system = null;
  let scaleLength = null;
  try {
    const settings = C.scene.unit_settings;
    if (settings !== null && settings !== undefined) {
      system = typeof settings.system === "string" ? settings.system : settings.system;
      scaleLength = settings.scale_length;
    }
  } catch (err) {}
  const systemName = typeof system === "string" ? system : (system === null || system === undefined ? null : String(system));
  const finiteScale = bkIsFiniteNumber(scaleLength) ? scaleLength : null;
  const usesMetric = systemName === "METRIC" && finiteScale !== null && finiteScale > 0;
  const metersPerBu = usesMetric ? finiteScale : 1;
  return {
    system: systemName,
    scale_length: finiteScale === null ? null : bkClean(finiteScale),
    meters_per_bu: bkClean(metersPerBu),
    uses_metric_scale_length: usesMetric,
    convention: "METRIC scale_length is metres per Blender unit (BU), matching scripts/glb.js and scripts/inspect.js; other unit systems use factor 1"
  };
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
  try {
    const raw = datablock[key];
    if (typeof raw === "string" || typeof raw === "boolean") return raw;
    if (typeof raw === "number") return bkIsFiniteNumber(raw) ? bkClean(raw) : String(raw);
    if (raw !== null && typeof raw === "object" && typeof raw.name === "string") return raw.name;
    return String(raw);
  } catch (err) {
    return null;
  }
}

function bkIdValue(raw) {
  if (raw === undefined || raw === null) return null;
  if (typeof raw === "string" || typeof raw === "boolean") return raw;
  if (typeof raw === "number") return bkIsFiniteNumber(raw) ? bkClean(raw) : String(raw);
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

function bkResolveNormalParams(rawParams) {
  const source = rawParams === undefined || rawParams === null ? {} : rawParams;
  if (!bkIsObject(source)) {
    throw bkFail("INVALID_PARAMS", "params must be an object",
      "Pass {op:'normal', part, source_part, target_uv, output, cage_extrusion, max_ray_distance, ...options}");
  }
  const allowed = [
    "op", "part", "source_part", "target_uv", "resolution", "margin_px", "output",
    "encoding", "green_channel", "cage_extrusion", "max_ray_distance", "projection_engine"
  ];
  const keys = Object.keys(source);
  for (let i = 0; i < keys.length; i++) {
    if (allowed.indexOf(keys[i]) === -1) {
      throw bkFail("INVALID_PARAMS",
        "unknown parameter '" + keys[i] + "'; accepted: " + allowed.join(", "),
        "Check docs/normal.md for supported normal/projection options");
    }
  }
  if (source.op === undefined || source.op === null) {
    throw bkFail("INVALID_PARAMS", "op is required; supported: normal", "Pass op:'normal'");
  }
  if (typeof source.op !== "string") {
    throw bkFail("INVALID_OPTION", "op must be a string (got " + bkFormatValue(source.op) + ")",
      "Pass op:'normal'");
  }
  if (source.op !== BK_OP) {
    throw bkFail("UNSUPPORTED_OPERATION", "unsupported op '" + source.op + "'; supported: normal",
      "Use op:'normal'");
  }
  const part = source.part;
  if (typeof part !== "string" || part.length === 0) {
    throw bkFail("INVALID_TARGET", "part must be a nonempty string bk_id",
      "Pass the unique string bk_id of the target low-poly MESH part");
  }
  const sourcePart = source.source_part;
  if (typeof sourcePart !== "string" || sourcePart.length === 0) {
    throw bkFail("INVALID_OPTION", "source_part must be a nonempty string bk_id",
      "Pass the unique string bk_id of the high-poly projection source part");
  }
  if (sourcePart === part) {
    throw bkFail("SOURCE_IS_TARGET", "part and source_part must name different scene parts",
      "Bind distinct low-poly target and high-poly source parts", { part: part, source_part: sourcePart });
  }
  const targetUv = source.target_uv;
  if (typeof targetUv !== "string" || targetUv.length === 0) {
    throw bkFail("INVALID_OPTION", "target_uv must be a nonempty UV layer name",
      "Pass target_uv naming the existing target UV layer");
  }
  let resolution = source.resolution;
  if (resolution === undefined || resolution === null) resolution = BK_DEFAULT_RESOLUTION;
  if (!Number.isInteger(resolution) || resolution < 1 || resolution > BK_MAX_RESOLUTION) {
    throw bkFail("INVALID_OPTION",
      "resolution must be an integer in 1.." + BK_MAX_RESOLUTION + " (got " + bkFormatValue(resolution) + ")",
      "Pass a square output resolution in pixels");
  }
  let marginPx = source.margin_px;
  if (marginPx === undefined || marginPx === null) marginPx = BK_DEFAULT_MARGIN_PX;
  if (!Number.isInteger(marginPx) || marginPx < 0 || marginPx > BK_MAX_MARGIN_PX) {
    throw bkFail("INVALID_OPTION",
      "margin_px must be an integer in 0.." + BK_MAX_MARGIN_PX + " (got " + bkFormatValue(marginPx) + ")",
      "Pass a nonnegative integer bake and UV margin");
  }
  const output = source.output;
  if (typeof output !== "string" || output.length === 0) {
    throw bkFail("INVALID_OPTION", "output must be a nonempty .png path",
      "Pass a new external PNG path in a new delivery output directory");
  }
  if (!/\.png$/i.test(output)) {
    throw bkFail("INVALID_OPTION", "output must end in .png (got " + bkFormatValue(output) + ")",
      "This first sample writes an external PNG only");
  }
  let encoding = source.encoding;
  if (encoding === undefined || encoding === null) encoding = "noncolor";
  if (encoding !== "noncolor") {
    throw bkFail("INVALID_OPTION", "encoding must be 'noncolor' (got " + bkFormatValue(encoding) + ")",
      "Normal output is raw 8-bit Non-Color RGBA with linear encoded vector bytes and no sRGB transfer");
  }
  let greenChannel = source.green_channel;
  if (greenChannel === undefined || greenChannel === null) greenChannel = "pos_y";
  if (greenChannel !== "pos_y" && greenChannel !== "neg_y") {
    throw bkFail("INVALID_OPTION",
      "green_channel must be 'pos_y' or 'neg_y' (got " + bkFormatValue(greenChannel) + ")",
      "Use pos_y for OpenGL/+Y green or neg_y for DirectX/-Y green");
  }
  const cageExtrusion = source.cage_extrusion;
  if (!bkIsFiniteNumber(cageExtrusion) || cageExtrusion <= 0 || cageExtrusion > 1000) {
    throw bkFail("INVALID_OPTION",
      "cage_extrusion must be a finite metre length greater than 0 and at most 1000 (got " + bkFormatValue(cageExtrusion) + ")",
      "Bind the implicit cage offset explicitly in metres; this first sample rejects zero/unset cage offsets");
  }
  const maxRayDistance = source.max_ray_distance;
  if (!bkIsFiniteNumber(maxRayDistance) || maxRayDistance <= 0 || maxRayDistance > 1000) {
    throw bkFail("INVALID_OPTION",
      "max_ray_distance must be a finite metre length greater than 0 and at most 1000 (got " + bkFormatValue(maxRayDistance) + ")",
      "Bind a positive maximum inward ray distance from the cage origin in metres; 0/unlimited is rejected in this first sample");
  }
  let projectionEngine = source.projection_engine;
  if (projectionEngine === undefined || projectionEngine === null) projectionEngine = "bvh";
  if (projectionEngine !== "bvh" && projectionEngine !== "naive") {
    throw bkFail("INVALID_OPTION",
      "projection_engine must be 'bvh' or 'naive' (got " + bkFormatValue(projectionEngine) + ")",
      "Use bvh (default); naive is retained for regression comparison against the same ray set");
  }
  return {
    op: BK_OP,
    part: part,
    source_part: sourcePart,
    target_uv: targetUv,
    resolution: resolution,
    margin_px: marginPx,
    output: output,
    encoding: encoding,
    green_channel: greenChannel,
    cage_extrusion: bkClean(cageExtrusion),
    max_ray_distance: bkClean(maxRayDistance),
    projection_engine: projectionEngine
  };
}

function bkResolveAoParams(rawParams) {
  const source = rawParams === undefined || rawParams === null ? {} : rawParams;
  if (!bkIsObject(source)) {
    throw bkFailAo("INVALID_PARAMS", "params must be an object",
      "Pass {op:'ao', part, target_uv, output, distance, samples, seed, ...options}");
  }
  const allowed = [
    "op", "part", "target_uv", "resolution", "margin_px", "output",
    "encoding", "distance", "samples", "seed"
  ];
  const keys = Object.keys(source);
  for (let i = 0; i < keys.length; i++) {
    if (allowed.indexOf(keys[i]) === -1) {
      throw bkFailAo("INVALID_PARAMS",
        "unknown parameter '" + keys[i] + "'; accepted: " + allowed.join(", "),
        "Check docs/ao.md for supported static self-bake AO options");
    }
  }
  if (source.op !== BK_AO_OP) {
    throw bkFailAo("INVALID_OPTION", "op must be 'ao' for this operation (got " + bkFormatValue(source.op) + ")",
      "Pass op:'ao'");
  }
  const part = source.part;
  if (typeof part !== "string" || part.length === 0) {
    throw bkFailAo("INVALID_TARGET", "part must be a nonempty string bk_id",
      "Pass the unique string bk_id of the target low-poly MESH part");
  }
  const targetUv = source.target_uv;
  if (typeof targetUv !== "string" || targetUv.length === 0) {
    throw bkFailAo("INVALID_OPTION", "target_uv must be a nonempty UV layer name",
      "Pass target_uv naming the existing target UV layer");
  }
  let resolution = source.resolution;
  if (resolution === undefined || resolution === null) resolution = BK_DEFAULT_RESOLUTION;
  if (!Number.isInteger(resolution) || resolution < 1 || resolution > BK_MAX_RESOLUTION) {
    throw bkFailAo("INVALID_OPTION",
      "resolution must be an integer in 1.." + BK_MAX_RESOLUTION + " (got " + bkFormatValue(resolution) + ")",
      "Pass a square output resolution in pixels");
  }
  let marginPx = source.margin_px;
  if (marginPx === undefined || marginPx === null) marginPx = BK_DEFAULT_MARGIN_PX;
  if (!Number.isInteger(marginPx) || marginPx < 0 || marginPx > BK_MAX_MARGIN_PX) {
    throw bkFailAo("INVALID_OPTION",
      "margin_px must be an integer in 0.." + BK_MAX_MARGIN_PX + " (got " + bkFormatValue(marginPx) + ")",
      "Pass a nonnegative integer bake and UV margin");
  }
  const output = source.output;
  if (typeof output !== "string" || output.length === 0) {
    throw bkFailAo("INVALID_OPTION", "output must be a nonempty .png path",
      "Pass a new external PNG path in a new delivery output directory");
  }
  if (!/\.png$/i.test(output)) {
    throw bkFailAo("INVALID_OPTION", "output must end in .png (got " + bkFormatValue(output) + ")",
      "This first AO sample writes an external PNG only");
  }
  let encoding = source.encoding;
  if (encoding === undefined || encoding === null) encoding = "noncolor";
  if (encoding !== "noncolor") {
    throw bkFailAo("INVALID_OPTION", "encoding must be 'noncolor' (got " + bkFormatValue(encoding) + ")",
      "AO output is raw 8-bit linear Non-Color RGBA with no sRGB transfer");
  }
  const distance = source.distance;
  if (!bkIsFiniteNumber(distance) || distance <= 0 || distance > 1000) {
    throw bkFailAo("INVALID_OPTION",
      "distance must be a finite metre length greater than 0 and at most 1000 (got " + bkFormatValue(distance) + ")",
      "Pass the fixed Cycles AO distance in metres; it is converted to world BU using the METRIC scale_length");
  }
  const samples = source.samples;
  if (!Number.isInteger(samples) || samples < 1 || samples > BK_AO_MAX_SAMPLES) {
    throw bkFailAo("INVALID_OPTION",
      "samples must be an integer in 1.." + BK_AO_MAX_SAMPLES + " (got " + bkFormatValue(samples) + ")",
      "Pass a fixed Cycles AO sample count");
  }
  const seed = source.seed;
  if (!Number.isInteger(seed) || seed < 0 || seed > BK_AO_MAX_SEED) {
    throw bkFailAo("INVALID_OPTION",
      "seed must be an integer in 0.." + BK_AO_MAX_SEED + " (got " + bkFormatValue(seed) + ")",
      "Pass a fixed Cycles seed for reproducible AO bakes");
  }
  return {
    op: BK_AO_OP,
    part: part,
    target_uv: targetUv,
    resolution: resolution,
    margin_px: marginPx,
    output: output,
    encoding: encoding,
    distance: bkClean(distance),
    samples: samples,
    seed: seed
  };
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

function bkResolvePart(rawId, role) {
  const objects = bkSceneObjects();
  const matches = [];
  for (let i = 0; i < objects.length; i++) {
    const id = bkIdValue(objects[i]["bk_id"]);
    if (typeof id === "string" && id === rawId) matches.push(objects[i]);
  }
  const prefix = role === "target" ? "TARGET" : "SOURCE";
  if (matches.length === 0) {
    throw bkFail(prefix + "_NOT_FOUND",
      role + " part bk_id '" + rawId + "' did not match any scene part",
      "Use scripts/inspect.js to list part ids", { role: role, id: rawId });
  }
  if (matches.length > 1) {
    const names = matches.slice(0, 8).map((ob) => ob.name);
    throw bkFail("DUPLICATE_" + prefix + "_ID",
      role + " part bk_id '" + rawId + "' matches " + matches.length + " parts: " + names.join(", "),
      "Make bk_id unique before normal baking", { role: role, names: names, count: matches.length });
  }
  const ob = matches[0];
  if (ob.type !== "MESH") {
    throw bkFail(prefix + "_NOT_MESH",
      role + " part bk_id '" + rawId + "' names " + ob.type + " '" + ob.name + "', not a mesh",
      "Choose a MESH part", { role: role, id: rawId, type: ob.type, name: ob.name });
  }
  return ob;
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
    mesh_id: bkSimpleProp(me, "bk_id")
  };
}

function bkReadVectors(value, length) {
  const out = [];
  if (value === undefined || value === null) return out;
  try {
    if (typeof value.length === "number") {
      for (let i = 0; i < Math.min(value.length, length); i++) out.push(Number(value[i]));
      return out;
    }
  } catch (err) {}
  return out;
}

function bkMatrixWorldArray(ob) {
  const m = new Array(16);
  for (let r = 0; r < 4; r++) {
    for (let c = 0; c < 4; c++) m[r * 4 + c] = Number(ob.matrix_world[r][c]);
  }
  return m;
}

function bkEvalMatrixWorld(ob) {
  const dg = C.evaluated_depsgraph_get();
  const evalOb = ob.evaluated_get(dg);
  const m = new Array(16);
  for (let r = 0; r < 4; r++) {
    for (let c = 0; c < 4; c++) m[r * 4 + c] = Number(evalOb.matrix_world[r][c]);
  }
  return m;
}

function bkCheckWorldMatrix(m, label) {
  const reasons = [];
  let finite = true;
  for (let i = 0; i < 16; i++) if (!bkIsFiniteNumber(m[i])) finite = false;
  if (!finite) return { label: label, finite: false, reasons: ["NON_FINITE_TRANSFORM"] };
  const c0 = [m[0], m[4], m[8]];
  const c1 = [m[1], m[5], m[9]];
  const c2 = [m[2], m[6], m[10]];
  const lengths = [0, 1, 2].map((i) => {
    const c = [c0, c1, c2][i];
    return Math.sqrt(c[0] * c[0] + c[1] * c[1] + c[2] * c[2]);
  });
  const maxLen = Math.max(lengths[0], lengths[1], lengths[2]);
  const minLen = Math.min(lengths[0], lengths[1], lengths[2]);
  if (minLen <= 1e-12) reasons.push("SINGULAR_TRANSFORM");
  const det =
    c0[0] * (c1[1] * c2[2] - c1[2] * c2[1]) -
    c0[1] * (c1[0] * c2[2] - c1[2] * c2[0]) +
    c0[2] * (c1[0] * c2[1] - c1[1] * c2[0]);
  if (!bkIsFiniteNumber(det) || Math.abs(det) <= 1e-18) reasons.push("SINGULAR_TRANSFORM");
  if (det < 0) reasons.push("NEGATIVE_ORIENTATION");
  const orthogonal =
    Math.abs(c0[0] * c1[0] + c0[1] * c1[1] + c0[2] * c1[2]) <= BK_TRANSFORM_TOL * lengths[0] * lengths[1] &&
    Math.abs(c0[0] * c2[0] + c0[1] * c2[1] + c0[2] * c2[2]) <= BK_TRANSFORM_TOL * lengths[0] * lengths[2] &&
    Math.abs(c1[0] * c2[0] + c1[1] * c2[1] + c1[2] * c2[2]) <= BK_TRANSFORM_TOL * lengths[1] * lengths[2];
  if (!orthogonal) reasons.push("SHEAR_TRANSFORM");
  const uniform = minLen > 0 && maxLen / minLen <= 1 + BK_TRANSFORM_TOL;
  if (!uniform) reasons.push("NON_UNIFORM_SCALE");
  return {
    label: label,
    finite: true,
    matrix: m.map((v) => bkClean(v)),
    column_lengths: lengths.map((v) => bkClean(v)),
    determinant: bkClean(det),
    orthogonal: orthogonal,
    uniform_columns: uniform,
    reasons: reasons
  };
}

function bkValidateTransform(ob, partId, role) {
  const reasons = [];
  const chain = [];
  let cur = ob;
  while (cur !== null && cur !== undefined) {
    chain.push(cur);
    cur = cur.parent;
  }
  const localScales = [];
  for (let i = chain.length - 1; i >= 0; i--) {
    const node = chain[i];
    const scale = bkReadVectors(node.scale, 3);
    const delta = bkReadVectors(node.delta_scale, 3);
    while (delta.length < 3) delta.push(1);
    while (scale.length < 3) scale.push(1);
    const eff = [scale[0] * delta[0], scale[1] * delta[1], scale[2] * delta[2]];
    const row = {
      name: node.name,
      scale: scale.map((v) => bkClean(v)),
      delta_scale: delta.map((v) => bkClean(v)),
      effective_scale: eff.map((v) => bkClean(v)),
      negative: false,
      uniform: false,
      singular: false
    };
    if (eff.some((v) => !bkIsFiniteNumber(v))) {
      reasons.push("NON_FINITE_TRANSFORM");
      row.singular = true;
    } else {
      if (eff.some((v) => v < 0)) {
        reasons.push("NEGATIVE_SCALE");
        row.negative = true;
      }
      if (eff.some((v) => Math.abs(v) <= 1e-12)) {
        reasons.push("SINGULAR_TRANSFORM");
        row.singular = true;
      }
      const abs = eff.map((v) => Math.abs(v));
      const maxS = Math.max(abs[0], abs[1], abs[2]);
      const minS = Math.min(abs[0], abs[1], abs[2]);
      row.uniform = minS > 0 && maxS / minS <= 1 + BK_TRANSFORM_TOL;
      if (!row.uniform && maxS > 0) reasons.push("NON_UNIFORM_SCALE");
    }
    localScales.push(row);
  }
  const worldChecks = [];
  for (let i = chain.length - 1; i >= 0; i--) {
    const node = chain[i];
    const wm = bkCheckWorldMatrix(bkEvalMatrixWorld(node), node.name);
    worldChecks.push(wm);
    for (let r = 0; r < wm.reasons.length; r++) reasons.push(wm.reasons[r]);
  }
  const worldMatrix = bkMatrixWorldArray(ob);
  const evalWorld = bkCheckWorldMatrix(bkEvalMatrixWorld(ob), ob.name);
  const uniqueReasons = [];
  for (let i = 0; i < reasons.length; i++) {
    if (uniqueReasons.indexOf(reasons[i]) === -1) uniqueReasons.push(reasons[i]);
  }
  const report = {
    role: role,
    object: ob.name,
    parent_chain: chain.slice().reverse().map((node) => node.name),
    local_scales: localScales,
    world_matrix: worldMatrix.map((v) => bkClean(v)),
    target_world: evalWorld,
    parent_world_checks: worldChecks,
    uniform: !uniqueReasons.some((r) => r === "NON_UNIFORM_SCALE" || r === "SHEAR_TRANSFORM"),
    positive: !uniqueReasons.some((r) => r === "NEGATIVE_SCALE" || r === "NEGATIVE_ORIENTATION"),
    reasons: uniqueReasons
  };
  if (uniqueReasons.length > 0) {
    throw bkFail("UNSUPPORTED_TRANSFORM",
      role + " '" + partId + "' has a transform rejected by the normal sample: " + uniqueReasons.join(", "),
      "Use only uniform positive scales without shear on target/source and their parent chains; bake a normalized copy",
      { role: role, reasons: uniqueReasons, transform: report });
  }
  return report;
}

function bkValidateModifiers(ob, partId, role) {
  const modifiers = [];
  for (const mod of ob.modifiers) {
    modifiers.push({
      name: String(mod.name || ""),
      type: String(mod.type || ""),
      show_viewport: (() => { try { return !!mod.show_viewport; } catch (err) { return null; } })(),
      show_render: (() => { try { return !!mod.show_render; } catch (err) { return null; } })()
    });
  }
  if (modifiers.length > 0) {
    throw bkFail("UNSUPPORTED_MODIFIER",
      role + " '" + partId + "' has " + modifiers.length + " modifier(s); the normal sample bakes only unmodified static meshes",
      "Apply or remove modifiers on a copy before normal baking",
      { role: role, part: partId, count: modifiers.length, modifiers: modifiers });
  }
  return modifiers;
}

function bkValidateNoShapeKeys(ob, partId, role) {
  let shapeKeys = null;
  try {
    shapeKeys = ob.data.shape_keys;
  } catch (err) {
    throw bkFail("UNSUPPORTED_SHAPE_KEYS",
      role + " '" + partId + "' shape-key state could not be read; the normal sample requires inspectable static meshes without shape keys",
      "Remove shape-key data or freeze a clean evaluated static mesh before normal baking",
      {
        role: role, part: partId, count: null, key_blocks: [], shape_keys_present: null,
        reason: "shape_keys_read_failed", read_error: String(err && err.message ? err.message : err)
      });
  }
  if (shapeKeys === null || shapeKeys === undefined) return { count: 0, key_blocks: [] };
  const blocks = [];
  try {
    for (const block of shapeKeys.key_blocks) {
      blocks.push({
        name: String(block.name || ""),
        value: typeof block.value === "number" && bkIsFiniteNumber(block.value) ? bkClean(block.value) : null
      });
    }
  } catch (err) {
    throw bkFail("UNSUPPORTED_SHAPE_KEYS",
      role + " '" + partId + "' shape-key blocks could not be read; the normal sample requires inspectable static meshes without shape keys",
      "Remove shape-key data or freeze a clean evaluated static mesh before normal baking",
      {
        role: role, part: partId, count: blocks.length, key_blocks: blocks, shape_keys_present: true,
        reason: "shape_key_blocks_read_failed", read_error: String(err && err.message ? err.message : err)
      });
  }
  throw bkFail("UNSUPPORTED_SHAPE_KEYS",
    role + " '" + partId + "' has " + (blocks.length > 0 ? blocks.length : 1) +
      " shape key(s); the normal sample bakes only static meshes without shape keys",
    "Remove shape keys or freeze a clean evaluated static mesh before normal baking",
    { role: role, part: partId, count: blocks.length, key_blocks: blocks, shape_keys_present: true, reason: "shape_keys_present" });
}

function bkValidateShading(ob, partId, role) {
  const me = ob.data;
  const reasons = [];
  let smoothCount = 0;
  let sharpEdgeCount = 0;
  let customNormals = false;
  let customNormalError = null;
  for (let i = 0; i < me.polygons.length; i++) {
    let smooth = false;
    try { smooth = me.polygons[i].use_smooth === true; } catch (err) { smooth = false; }
    if (smooth) smoothCount++;
  }
  for (let i = 0; i < me.edges.length; i++) {
    let sharp = false;
    try { sharp = me.edges[i].use_edge_sharp === true; } catch (err) { sharp = false; }
    if (sharp) sharpEdgeCount++;
  }
  try {
    customNormals = me.has_custom_normals === true;
  } catch (err) {
    customNormalError = String(err && err.message ? err.message : err);
  }
  if (smoothCount > 0) reasons.push("smooth_shading");
  if (sharpEdgeCount > 0) reasons.push("sharp_edges");
  if (customNormals) reasons.push("custom_normals");
  if (customNormalError !== null) reasons.push("custom_normals_unreadable");
  const report = {
    role: role,
    part: partId,
    object: ob.name,
    supported: reasons.length === 0,
    flat_shaded_only: true,
    smooth_face_count: smoothCount,
    sharp_edge_count: sharpEdgeCount,
    custom_normals: customNormalError !== null ? null : customNormals,
    custom_normals_error: customNormalError,
    reasons: reasons
  };
  if (reasons.length > 0) {
    throw bkFail("UNSUPPORTED_SHADING",
      role + " '" + partId + "' cannot be modeled accurately by the first normal sample: " + reasons.join(", "),
      "Use flat-shaded static target and source meshes with no sharp edges, split normals or custom normals; the first version rejects smooth/split/custom shading",
      report);
  }
  return report;
}

// ---------------------------------------------------------------------------
// Shared target UV topology, exact overlap and exact pixel-cell coverage
// ---------------------------------------------------------------------------

function bkReadUvLayerData(me, layerIndex) {
  const layer = me.uv_layers[layerIndex];
  const count = me.loops.length;
  const data = new Float32Array(count * 2);
  if (count > 0) layer.uv.foreach_get("vector", data);
  return data;
}

function bkFindUvLayer(me, name) {
  const layers = me.uv_layers;
  for (let i = 0; i < layers.length; i++) {
    if (layers[i].name === name) return i;
  }
  return -1;
}

function bkUvLayerNames(me) {
  const names = [];
  for (let i = 0; i < me.uv_layers.length; i++) names.push(String(me.uv_layers[i].name));
  return names;
}

function bkReadUvTopology(me) {
  const nl = me.loops.length;
  const nf = me.polygons.length;
  const ne = me.edges.length;
  if (nf === 0 || nl === 0) {
    throw bkFail("EMPTY_MESH", "mesh has no faces or loops", "Choose a MESH part with faces");
  }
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
  const edgeVerts = new Int32Array(ne * 2);
  if (ne > 0) me.edges.foreach_get("vertices", edgeVerts);
  const loopPoly = new Int32Array(nl);
  for (let i = 0; i < nl; i++) loopPoly[i] = -1;
  const edgeFaces = new Array(ne);
  for (let i = 0; i < ne; i++) edgeFaces[i] = [];
  for (let fi = 0; fi < nf; fi++) {
    const start = polyStart[fi];
    const total = polyTotal[fi];
    if (start < 0 || total < 3 || start + total > nl) {
      throw bkFail("UV_CHECK_INCOMPLETE", "polygon " + fi + " has an invalid loop range",
        "Repair mesh topology before normal baking",
        { polygon: fi, loop_start: start, loop_total: total, loops: nl });
    }
    for (let k = 0; k < total; k++) {
      const l = start + k;
      const next = start + ((k + 1) % total);
      loopPoly[l] = fi;
      const e = loopEdge[l];
      if (e >= 0 && e < ne) edgeFaces[e].push({ face: fi, loop: l, next: next });
    }
  }
  return {
    nf: nf, nl: nl, ne: ne,
    loopVert: loopVert, loopEdge: loopEdge,
    polyStart: polyStart, polyTotal: polyTotal,
    edgeVerts: edgeVerts, edgeFaces: edgeFaces, loopPoly: loopPoly
  };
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

function bkExactAxesSeparateOrTouch(xa, ya, xb, yb) {
  for (let ei = 0; ei < 3; ei++) {
    const ej = (ei + 1) % 3;
    const dx = xa[ej] - xa[ei];
    const dy = ya[ej] - ya[ei];
    if (dx === 0n && dy === 0n) return true;
    const a0 = dx * ya[0] - dy * xa[0];
    const a1 = dx * ya[1] - dy * xa[1];
    const a2 = dx * ya[2] - dy * xa[2];
    let amin = a0 < a1 ? a0 : a1;
    if (a2 < amin) amin = a2;
    let amax = a0 > a1 ? a0 : a1;
    if (a2 > amax) amax = a2;
    const b0 = dx * yb[0] - dy * xb[0];
    const b1 = dx * yb[1] - dy * xb[1];
    const b2 = dx * yb[2] - dy * xb[2];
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

function bkBigFloorDiv(a, b) {
  let q = a / b;
  const r = a % b;
  if (r < 0n) q -= 1n;
  return q;
}

function bkBigCeilDiv(a, b) {
  return -bkBigFloorDiv(-a, b);
}

function bkTriangleExactRowRange(tr, j, resolution, scale) {
  const S = 1n << BigInt(scale);
  const D = BigInt(2 * resolution);
  const Y = BigInt(2 * j + 1) * S;
  let low = 0n;
  let high = BigInt(resolution - 1);
  for (let ei = 0; ei < 3; ei++) {
    const ej = (ei + 1) % 3;
    const XA = tr.ccwX[ei], YA = tr.ccwY[ei];
    const XB = tr.ccwX[ej], YB = tr.ccwY[ej];
    const dx = XB - XA;
    const dy = YB - YA;
    const A = dx * (Y - D * YA) - dy * (S - D * XA);
    const B = -2n * S * dy;
    if (B === 0n) {
      if (A <= 0n) return null;
    } else if (B > 0n) {
      const bound = bkBigFloorDiv(-A, B) + 1n;
      if (bound > low) low = bound;
    } else {
      const bound = bkBigCeilDiv(A, -B) - 1n;
      if (bound < high) high = bound;
    }
    if (low > high) return null;
  }
  if (low < 0n) low = 0n;
  const maxI = BigInt(resolution - 1);
  if (high > maxI) high = maxI;
  if (low > high) return null;
  return [Number(low), Number(high)];
}

function bkTriangleExactCellRowRange(tr, j, resolution, scale) {
  const S = 1n << BigInt(scale);
  const D = BigInt(2 * resolution);
  const Y = BigInt(2 * j + 1) * S;
  const minX = tr.exX[0] < tr.exX[1] ? (tr.exX[0] < tr.exX[2] ? tr.exX[0] : tr.exX[2]) : (tr.exX[1] < tr.exX[2] ? tr.exX[1] : tr.exX[2]);
  const maxX = tr.exX[0] > tr.exX[1] ? (tr.exX[0] > tr.exX[2] ? tr.exX[0] : tr.exX[2]) : (tr.exX[1] > tr.exX[2] ? tr.exX[1] : tr.exX[2]);
  const minY = tr.exY[0] < tr.exY[1] ? (tr.exY[0] < tr.exY[2] ? tr.exY[0] : tr.exY[2]) : (tr.exY[1] < tr.exY[2] ? tr.exY[1] : tr.exY[2]);
  const maxY = tr.exY[0] > tr.exY[1] ? (tr.exY[0] > tr.exY[2] ? tr.exY[0] : tr.exY[2]) : (tr.exY[1] > tr.exY[2] ? tr.exY[1] : tr.exY[2]);
  if (!(BigInt(2 * j + 2) * S > D * minY) || !(BigInt(2 * j) * S < D * maxY)) return null;
  let low = 0n;
  let high = BigInt(resolution - 1);
  function apply(A, B) {
    if (B === 0n) {
      if (A <= 0n) return false;
    } else if (B > 0n) {
      const bound = bkBigFloorDiv(-A, B) + 1n;
      if (bound > low) low = bound;
    } else {
      const bound = bkBigCeilDiv(A, -B) - 1n;
      if (bound < high) high = bound;
    }
    return low <= high;
  }
  if (!apply(2n * S - D * minX, 2n * S)) return null;
  if (!apply(D * maxX, -2n * S)) return null;
  for (let ei = 0; ei < 3; ei++) {
    const ej = (ei + 1) % 3;
    const XA = tr.ccwX[ei], YA = tr.ccwY[ei];
    const XB = tr.ccwX[ej], YB = tr.ccwY[ej];
    const dx = XB - XA;
    const dy = YB - YA;
    const absSum = (dx < 0n ? -dx : dx) + (dy < 0n ? -dy : dy);
    const A = dx * (Y - D * YA) - dy * (S - D * XA) + S * absSum;
    const B = -2n * S * dy;
    if (!apply(A, B)) return null;
  }
  if (low < 0n) low = 0n;
  const maxI = BigInt(resolution - 1);
  if (high > maxI) high = maxI;
  if (low > high) return null;
  return [Number(low), Number(high)];
}

function bkBuildCoverageReport(plan) {
  const groups = plan.groups;
  const groupReports = [];
  const islandReports = [];
  for (let i = 0; i < plan.islandCount; i++) {
    islandReports.push({
      index: i, expected_pixels: 0, strict_center_pixels: 0,
      actual_hit_pixels: null, missing_hit_pixels: null,
      slots: [], groups: [], expected_equals_actual: null
    });
  }
  const slotMap = new Map();
  let totalExpected = 0;
  let totalStrict = 0;
  let totalSamples = 0;
  for (let gi = 0; gi < groups.length; gi++) {
    const g = groups[gi];
    totalExpected += g.expected_pixels;
    totalStrict += g.strict_center_pixels;
    totalSamples += g._samples.length;
    const isl = islandReports[g.island];
    isl.expected_pixels += g.expected_pixels;
    isl.strict_center_pixels += g.strict_center_pixels;
    if (isl.slots.indexOf(g.slot) === -1) isl.slots.push(g.slot);
    isl.groups.push(gi);
    let slotRow = slotMap.get(g.slot);
    if (!slotRow) {
      slotRow = {
        slot: g.slot, expected_pixels: 0, strict_center_pixels: 0,
        groups: [], islands: []
      };
      slotMap.set(g.slot, slotRow);
    }
    slotRow.expected_pixels += g.expected_pixels;
    slotRow.strict_center_pixels += g.strict_center_pixels;
    slotRow.groups.push(gi);
    if (slotRow.islands.indexOf(g.island) === -1) slotRow.islands.push(g.island);
    let candidatePoolPoints = 0;
    for (let fk = 0; fk < g._selectedFaces.length; fk++) {
      const poolForFace = g._pools.get(g._selectedFaces[fk]);
      if (poolForFace) candidatePoolPoints += poolForFace.length;
    }
    const faceCandidates = g._faceCandidates || [];
    groupReports.push({
      island: g.island,
      slot: g.slot,
      faces: g.faces,
      triangles: g.triangles,
      expected_pixels: g.expected_pixels,
      strict_center_pixels: g.strict_center_pixels,
      actual_hit_pixels: g._actualHits === undefined ? null : g._actualHits,
      missing_hit_pixels: g._missingHits === undefined ? null : g._missingHits,
      expected_equals_actual: g._actualHits === undefined ? null : (g._actualHits === g.expected_pixels && g._missingHits === 0),
      samples_displayed: g._samples.length,
      sample: g._samples.length > 0 ? g._samples[0] : null,
      verification_samples: g._samples.slice(),
      verification_sampling: {
        policy: "per island-slot group; strict interior canvas pixel centers only; distinct faces selected first, samples allocated round-robin across selected faces, then farthest-point spatial selection within each selected face's bounded candidate_pool",
        strict_center_range: "all strict interior canvas pixel centers belonging to this island/slot group (full range counted for emptiness and coverage; not enumerated as the selection pool)",
        candidate_pool: {
          description: "bounded representative pool generated for the selected faces; not all strict interior pixel centers",
          per_triangle_max_rows: 12,
          row_selection: "up to 12 evenly spaced strict interior rows per triangle",
          per_row_max_points: 5,
          row_points: "leftmost, rightmost, middle, and left/right quarter positions from each triangle's exact strict interior row range",
          max_points_per_triangle: 60,
          deduplicated: true,
          selected_face_count: g._selectedFaces.length,
          generated_candidate_points: candidatePoolPoints
        },
        candidate_bounds: g.strict_center_pixels > 0 ? {
          min_pixel: [g._strictMinI, g._strictMinJ],
          max_pixel: [g._strictMaxI, g._strictMaxJ]
        } : null,
        max_samples_per_group: BK_MAX_ISLAND_SAMPLES,
        selected_samples: g._samples.length,
        strict_center_pixels: g.strict_center_pixels,
        faces_with_strict_centers: faceCandidates.length,
        faces_covered: g._facesCovered,
        all_faces_with_strict_centers_covered: faceCandidates.length === g._facesCovered.length,
        distinct_triangles: g._distinctTriangles,
        selected_pixel_bounds: g._selectedBounds,
        color_proof_scope: "stratified verification subset only, not full-group proof; full source-ray projection audit and coverage verdict separately check all strict centers/cells"
      }
    });
  }
  const slotReports = Array.from(slotMap.values()).sort((a, b) => a.slot - b.slot);
  for (let i = 0; i < islandReports.length; i++) islandReports[i].slots.sort((a, b) => a - b);
  const referenceSamples = plan.referenceSamples;
  const displayTruncated = totalExpected > referenceSamples.length;
  return {
    policy: {
      geometric_coverage: "exact positive-area float32 target-UV triangle/pixel-cell coverage via integer half-plane ranges",
      strict_centers: "exact float32 pixel centers are reported separately for emptiness and verification samples",
      hit_mask: "unexpanded margin=0 CPU Cycles EMIT alpha > 0.5 (shared target occupancy only; never source-hit proof and never normal-bake alpha)",
      dilation_excluded: true,
      all_covered_pixels_checked: true,
      display_only: "global reference_samples and missing_examples are capped display lists; verdicts cover every pixel, island and slot"
    },
    verification_sample_policy: {
      grouped_by: "island and slot (one verification_samples array per island/slot group)",
      max_samples_per_group: BK_MAX_ISLAND_SAMPLES,
      global_display_cap_applies_to_group_verification_samples: false,
      global_display_cap_only_for: "coverage.reference_samples",
      strict_center_range: "full strict-interior canvas pixel center range of the island/slot group; its count is exact and coverage/hit checks cover every canvas pixel",
      candidate_pool: {
        description: "bounded representative pool generated from selected faces; not all strict interior pixel centers",
        per_triangle_max_rows: 12,
        row_selection: "up to 12 evenly spaced strict interior rows per triangle",
        per_row_max_points: 5,
        row_points: "leftmost, rightmost, middle, and left/right quarter positions from each triangle's exact strict interior row range",
        max_points_per_triangle: 60,
        deduplicated: true
      },
      selection: "distinct faces selected first, samples allocated round-robin across selected faces, then farthest-point spatial selection inside each selected face's bounded candidate_pool",
      color_proof_scope: "a stratified verification subset per group; full projection audit checks all strict centers separately"
    },
    resolution: plan.resolution,
    display_limits: {
      per_island_slot: BK_MAX_ISLAND_SAMPLES,
      total_reference_samples: BK_MAX_READBACK_SAMPLES,
      missing_examples: BK_MAX_MISSING_SAMPLES,
      verification_samples_per_group: BK_MAX_ISLAND_SAMPLES,
      verification_samples_global_cap: null
    },
    display_truncated: displayTruncated,
    reference_samples_truncated: displayTruncated,
    reference_samples: referenceSamples,
    totals: {
      canvas_pixels: plan.resolution * plan.resolution,
      expected_pixels: totalExpected,
      strict_center_pixels: totalStrict,
      verification_sample_count: totalSamples,
      actual_hit_pixels: null,
      missing_hit_pixels: null,
      raw_alpha_hit_pixels: null,
      boundary_hit_pixels: null,
      unexpected_hit_pixels: null,
      island_count: plan.islandCount,
      group_count: groups.length,
      slot_count: slotReports.length
    },
    islands: islandReports,
    slots: slotReports,
    groups: groupReports,
    checks: {
      complete: true,
      verified: false,
      expected_equals_actual: false,
      unexpanded_hits: false,
      dilation_excluded: true
    },
    hit_mask: null,
    missing_examples: [],
    missing_examples_truncated: false,
    unexpected_hit_examples: []
  };
}

function bkValidateTargetUv(me, targetUv, resolution, marginPx, evaluatedWorldMatrix) {
  const layerIndex = bkFindUvLayer(me, targetUv);
  if (layerIndex < 0) {
    throw bkFail("UV_LAYER_NOT_FOUND",
      "target mesh '" + me.name + "' has no target UV layer '" + targetUv + "'",
      "Add or name the target UV layer before normal baking",
      { target_uv: targetUv, uv_layers: bkUvLayerNames(me) });
  }
  const topo = bkReadUvTopology(me);
  const uvData = bkReadUvLayerData(me, layerIndex);
  for (let i = 0; i < uvData.length; i++) {
    if (!bkIsFiniteNumber(uvData[i])) {
      throw bkFail("INVALID_UV", "target UV layer contains non-finite coordinates",
        "Repair the target UV layer", { component: i });
    }
  }
  const exactScale = bkExactUvScale(uvData);
  me.calc_loop_triangles();
  const lt = me.loop_triangles;
  const ntri = lt.length;
  if (ntri === 0) {
    throw bkFail("UV_CHECK_INCOMPLETE", "target mesh has no loop triangles",
      "Triangulate/repair the mesh before normal baking");
  }
  const triLoops = new Int32Array(ntri * 3);
  const triPoly = new Int32Array(ntri);
  const triVerts = new Int32Array(ntri * 3);
  lt.foreach_get("loops", triLoops);
  lt.foreach_get("polygon_index", triPoly);
  lt.foreach_get("vertices", triVerts);
  const nv = me.vertices.length;
  const localCoords = new Float64Array(nv * 3);
  if (nv > 0) me.vertices.foreach_get("co", localCoords);
  const cornerNormals = new Float64Array(topo.nl * 3);
  let hasCornerNormals = false;
  try {
    const cn = me.corner_normals;
    if (cn && cn.length === topo.nl) {
      for (let i = 0; i < topo.nl; i++) {
        const v = cn[i].vector;
        cornerNormals[3 * i] = Number(v[0]);
        cornerNormals[3 * i + 1] = Number(v[1]);
        cornerNormals[3 * i + 2] = Number(v[2]);
      }
      hasCornerNormals = true;
    }
  } catch (err) {}

  function worldPoint(vi) {
    const x = localCoords[3 * vi], y = localCoords[3 * vi + 1], z = localCoords[3 * vi + 2];
    const m = evaluatedWorldMatrix;
    return [
      m[0] * x + m[1] * y + m[2] * z + m[3],
      m[4] * x + m[5] * y + m[6] * z + m[7],
      m[8] * x + m[9] * y + m[10] * z + m[11]
    ];
  }
  function worldNormalFromLocal(nx, ny, nz) {
    const m = evaluatedWorldMatrix;
    const x = m[0] * nx + m[1] * ny + m[2] * nz;
    const y = m[4] * nx + m[5] * ny + m[6] * nz;
    const z = m[8] * nx + m[9] * ny + m[10] * nz;
    const len = Math.sqrt(x * x + y * y + z * z) || 1;
    return [x / len, y / len, z / len];
  }

  const tris = new Array(ntri);
  const geomDegenerate = new Uint8Array(ntri);
  const geomTwiceArea = new Float64Array(ntri);
  const geomMaxEdge2 = new Float64Array(ntri);
  const degenerateFaces = new Set();
  let degCount = 0;
  for (let ti = 0; ti < ntri; ti++) {
    const l0 = triLoops[3 * ti], l1 = triLoops[3 * ti + 1], l2 = triLoops[3 * ti + 2];
    const poly = triPoly[ti];
    const v0i = triVerts[3 * ti], v1i = triVerts[3 * ti + 1], v2i = triVerts[3 * ti + 2];
    if (l0 < 0 || l1 < 0 || l2 < 0 || l0 >= topo.nl || l1 >= topo.nl || l2 >= topo.nl ||
        poly < 0 || poly >= topo.nf || v0i < 0 || v1i < 0 || v2i < 0 ||
        v0i >= nv || v1i >= nv || v2i >= nv) {
      throw bkFail("UV_CHECK_INCOMPLETE",
        "loop triangle " + ti + " has invalid loop, vertex or polygon indices",
        "Repair the mesh before normal baking",
        { triangle: ti, loops: [l0, l1, l2], vertices: [v0i, v1i, v2i], polygon: poly });
    }
    const ax = localCoords[3 * v0i], ay = localCoords[3 * v0i + 1], az = localCoords[3 * v0i + 2];
    const bx = localCoords[3 * v1i], by = localCoords[3 * v1i + 1], bz = localCoords[3 * v1i + 2];
    const cx = localCoords[3 * v2i], cy = localCoords[3 * v2i + 1], cz = localCoords[3 * v2i + 2];
    const e1x = bx - ax, e1y = by - ay, e1z = bz - az;
    const e2x = cx - ax, e2y = cy - ay, e2z = cz - az;
    const e3x = cx - bx, e3y = cy - by, e3z = cz - bz;
    const crossX = e1y * e2z - e1z * e2y;
    const crossY = e1z * e2x - e1x * e2z;
    const crossZ = e1x * e2y - e1y * e2x;
    const twiceArea = Math.sqrt(crossX * crossX + crossY * crossY + crossZ * crossZ);
    const e1sq = e1x * e1x + e1y * e1y + e1z * e1z;
    const e2sq = e2x * e2x + e2y * e2y + e2z * e2z;
    const e3sq = e3x * e3x + e3y * e3y + e3z * e3z;
    const maxEdge2 = Math.max(e1sq, e2sq, e3sq);
    const geomBad = !bkIsFiniteNumber(maxEdge2) || !bkIsFiniteNumber(twiceArea) ||
      !(maxEdge2 > 0) || !(twiceArea > BK_GEOMETRY_REL_AREA_EPS * maxEdge2);
    if (geomBad) geomDegenerate[ti] = 1;
    geomTwiceArea[ti] = twiceArea;
    geomMaxEdge2[ti] = maxEdge2;

    const u0 = uvData[2 * l0], v0 = uvData[2 * l0 + 1];
    const u1 = uvData[2 * l1], v1 = uvData[2 * l1 + 1];
    const u2 = uvData[2 * l2], v2 = uvData[2 * l2 + 1];
    const signedUv = 0.5 * ((u1 - u0) * (v2 - v0) - (u2 - u0) * (v1 - v0));
    const uvA = Math.abs(signedUv);
    const exX = [bkExactUvInt(u0, exactScale), bkExactUvInt(u1, exactScale), bkExactUvInt(u2, exactScale)];
    const exY = [bkExactUvInt(v0, exactScale), bkExactUvInt(v1, exactScale), bkExactUvInt(v2, exactScale)];
    const exArea = (exX[1] - exX[0]) * (exY[2] - exY[0]) - (exY[1] - exY[0]) * (exX[2] - exX[0]);
    const exSign = exArea > 0n ? 1 : (exArea < 0n ? -1 : 0);
    if (uvA <= BK_UV_AREA_EPS || exSign === 0) {
      degCount++;
      if (poly >= 0) degenerateFaces.add(poly);
      tris[ti] = null;
      continue;
    }
    const ccwX = exSign > 0 ? exX : [exX[0], exX[2], exX[1]];
    const ccwY = exSign > 0 ? exY : [exY[0], exY[2], exY[1]];
    const p0 = worldPoint(v0i), p1 = worldPoint(v1i), p2 = worldPoint(v2i);
    const gx = p1[0] - p0[0], gy = p1[1] - p0[1], gz = p1[2] - p0[2];
    const hx = p2[0] - p0[0], hy = p2[1] - p0[1], hz = p2[2] - p0[2];
    let gnx = gy * hz - gz * hy;
    let gny = gz * hx - gx * hz;
    let gnz = gx * hy - gy * hx;
    const gl = Math.sqrt(gnx * gnx + gny * gny + gnz * gnz) || 1;
    const gn = [gnx / gl, gny / gl, gnz / gl];
    let n0 = gn, n1 = gn, n2 = gn;
    if (hasCornerNormals) {
      n0 = worldNormalFromLocal(cornerNormals[3 * l0], cornerNormals[3 * l0 + 1], cornerNormals[3 * l0 + 2]);
      n1 = worldNormalFromLocal(cornerNormals[3 * l1], cornerNormals[3 * l1 + 1], cornerNormals[3 * l1 + 2]);
      n2 = worldNormalFromLocal(cornerNormals[3 * l2], cornerNormals[3 * l2 + 1], cornerNormals[3 * l2 + 2]);
    }
    tris[ti] = {
      ti: ti, poly: poly, l0: l0, l1: l1, l2: l2,
      v0: v0i, v1: v1i, v2: v2i,
      p0: p0, p1: p1, p2: p2,
      n0: n0, n1: n1, n2: n2,
      u0: u0, v0uv: v0, u1: u1, v1uv: v1, u2: u2, v2uv: v2,
      signedArea: signedUv, ua: uvA,
      exX: exX, exY: exY, exSign: exSign, ccwX: ccwX, ccwY: ccwY,
      minU: Math.min(u0, u1, u2), maxU: Math.max(u0, u1, u2),
      minV: Math.min(v0, v1, v2), maxV: Math.max(v0, v1, v2)
    };
  }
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
    const a0 = ea.loop, a1 = ea.next;
    const va0 = topo.loopVert[a0], va1 = topo.loopVert[a1];
    const vb0 = topo.loopVert[eb.loop], vb1 = topo.loopVert[eb.next];
    let b0, b1;
    if (va0 === vb0 && va1 === vb1) { b0 = eb.loop; b1 = eb.next; }
    else if (va0 === vb1 && va1 === vb0) { b0 = eb.next; b1 = eb.loop; }
    else continue;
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
    if (id === undefined) { id = islandCount++; rootToIsland.set(root, id); }
    islandOfFace[fi] = id;
  }
  const islands = new Array(islandCount);
  for (let i = 0; i < islandCount; i++) {
    islands[i] = { index: i, faces: 0, triangles: 0, minU: Infinity, maxU: -Infinity, minV: Infinity, maxV: -Infinity };
  }
  const faceSlot = new Int32Array(topo.nf);
  for (let fi = 0; fi < topo.nf; fi++) {
    const isl = islands[islandOfFace[fi]];
    isl.faces++;
    const mi = me.polygons[fi].material_index;
    if (!Number.isInteger(mi) || mi < 0) {
      throw bkFail("UV_CHECK_INCOMPLETE", "polygon " + fi + " has invalid material index " + bkFormatValue(mi),
        "Repair material slots before normal baking", { polygon: fi, material_index: mi });
    }
    faceSlot[fi] = mi;
    const start = topo.polyStart[fi], total = topo.polyTotal[fi];
    for (let k = 0; k < total; k++) {
      const u = uvData[2 * (start + k)], v = uvData[2 * (start + k) + 1];
      if (u < isl.minU) isl.minU = u;
      if (u > isl.maxU) isl.maxU = u;
      if (v < isl.minV) isl.minV = v;
      if (v > isl.maxV) isl.maxV = v;
    }
  }
  const groupMap = new Map();
  const groups = [];
  function ensureGroup(islandIndex, slotIndex) {
    const key = islandIndex + ":" + slotIndex;
    let gid = groupMap.get(key);
    if (gid === undefined) {
      gid = groups.length;
      groupMap.set(key, gid);
      groups.push({
        island: islandIndex, slot: slotIndex, faces: 0, triangles: 0,
        expected_pixels: 0, strict_center_pixels: 0,
        _faces: [], _samples: [], _selectedFaces: [], _pools: new Map(),
        _faceCandidates: [], _facesCovered: [], _distinctTriangles: 0, _selectedBounds: null,
        _strictMinI: resolution, _strictMaxI: -1, _strictMinJ: resolution, _strictMaxJ: -1
      });
    }
    return gid;
  }
  for (let fi = 0; fi < topo.nf; fi++) {
    const gid = ensureGroup(islandOfFace[fi], faceSlot[fi]);
    groups[gid].faces++;
    groups[gid]._faces.push(fi);
  }
  const faceTris = new Array(topo.nf);
  for (let fi = 0; fi < topo.nf; fi++) faceTris[fi] = [];
  let geomCount = 0;
  const geomFaceSet = new Set();
  const geomIslandSet = new Set();
  const geomSamples = [];
  for (let ti = 0; ti < ntri; ti++) {
    if (!geomDegenerate[ti]) continue;
    geomCount++;
    const poly = triPoly[ti];
    const islandIndex = islandOfFace[poly];
    const slotIndex = faceSlot[poly];
    geomFaceSet.add(poly);
    geomIslandSet.add(islandIndex);
    if (geomSamples.length < BK_MAX_GEOMETRY_SAMPLES) {
      geomSamples.push({
        triangle: ti, face: poly, island: islandIndex, slot: slotIndex,
        twice_area: bkClean(geomTwiceArea[ti]), max_edge_squared: bkClean(geomMaxEdge2[ti])
      });
    }
  }
  const islandSegments = new Array(islandCount);
  for (let i = 0; i < islandCount; i++) islandSegments[i] = [];
  const candidates = [];
  const triGroup = new Int32Array(ntri);
  triGroup.fill(-1);
  for (let ti = 0; ti < ntri; ti++) {
    const tr = tris[ti];
    if (tr === null) continue;
    const isl = islands[islandOfFace[tr.poly]];
    isl.triangles++;
    islandSegments[isl.index].push([tr.u0, tr.v0uv, tr.u1, tr.v1uv]);
    islandSegments[isl.index].push([tr.u1, tr.v1uv, tr.u2, tr.v2uv]);
    islandSegments[isl.index].push([tr.u2, tr.v2uv, tr.u0, tr.v0uv]);
    candidates.push(tr);
    const gid = ensureGroup(islandOfFace[tr.poly], faceSlot[tr.poly]);
    triGroup[ti] = gid;
    groups[gid].triangles++;
    faceTris[tr.poly].push(ti);
  }
  const strictFacePixels = new Int32Array(topo.nf);
  const strictFaceMinI = new Int32Array(topo.nf);
  const strictFaceMaxI = new Int32Array(topo.nf);
  const strictFaceMinJ = new Int32Array(topo.nf);
  const strictFaceMaxJ = new Int32Array(topo.nf);
  for (let fi = 0; fi < topo.nf; fi++) {
    strictFacePixels[fi] = 0;
    strictFaceMinI[fi] = resolution;
    strictFaceMaxI[fi] = -1;
    strictFaceMinJ[fi] = resolution;
    strictFaceMaxJ[fi] = -1;
  }
  for (let ti = 0; ti < ntri; ti++) {
    const tr = tris[ti];
    if (tr === null) continue;
    const gid = triGroup[ti];
    if (gid < 0) continue;
    const g = groups[gid];
    const face = tr.poly;
    const minJ = Math.max(0, Math.floor(tr.minV * resolution - 0.5) - 1);
    const maxJ = Math.min(resolution - 1, Math.ceil(tr.maxV * resolution - 0.5) + 1);
    for (let j = minJ; j <= maxJ; j++) {
      const range = bkTriangleExactRowRange(tr, j, resolution, exactScale);
      if (!range) continue;
      const count = range[1] - range[0] + 1;
      g.strict_center_pixels += count;
      strictFacePixels[face] += count;
      if (range[0] < strictFaceMinI[face]) strictFaceMinI[face] = range[0];
      if (range[1] > strictFaceMaxI[face]) strictFaceMaxI[face] = range[1];
      if (j < strictFaceMinJ[face]) strictFaceMinJ[face] = j;
      if (j > strictFaceMaxJ[face]) strictFaceMaxJ[face] = j;
      if (range[0] < g._strictMinI) g._strictMinI = range[0];
      if (range[1] > g._strictMaxI) g._strictMaxI = range[1];
      if (j < g._strictMinJ) g._strictMinJ = j;
      if (j > g._strictMaxJ) g._strictMaxJ = j;
    }
  }
  const pixelCount = resolution * resolution;
  const expectedTri = new Int32Array(pixelCount);
  expectedTri.fill(-1);
  let conflictCount = 0;
  for (let ti = 0; ti < ntri; ti++) {
    const tr = tris[ti];
    if (tr === null) continue;
    const minJ = Math.max(0, Math.floor(tr.minV * resolution) - 1);
    const maxJ = Math.min(resolution - 1, Math.ceil(tr.maxV * resolution) + 1);
    for (let j = minJ; j <= maxJ; j++) {
      const range = bkTriangleExactCellRowRange(tr, j, resolution, exactScale);
      if (!range) continue;
      for (let i = range[0]; i <= range[1]; i++) {
        const idx = j * resolution + i;
        const existing = expectedTri[idx];
        if (existing !== -1) {
          if (triGroup[existing] !== triGroup[ti]) conflictCount++;
        } else expectedTri[idx] = ti;
      }
    }
  }
  for (let idx = 0; idx < pixelCount; idx++) {
    const ti = expectedTri[idx];
    if (ti < 0) continue;
    const gid = triGroup[ti];
    if (gid >= 0) groups[gid].expected_pixels++;
  }

  function faceSamplePool(fi) {
    const pool = [];
    const seen = new Set();
    const list = faceTris[fi] || [];
    for (let ti = 0; ti < list.length; ti++) {
      const tr = tris[list[ti]];
      if (!tr) continue;
      const jMin = Math.max(0, Math.floor(tr.minV * resolution - 0.5) - 1);
      const jMax = Math.min(resolution - 1, Math.ceil(tr.maxV * resolution - 0.5) + 1);
      const rows = [];
      for (let j = jMin; j <= jMax; j++) {
        const range = bkTriangleExactRowRange(tr, j, resolution, exactScale);
        if (range) rows.push({ j: j, i0: range[0], i1: range[1] });
      }
      if (rows.length === 0) continue;
      const rowTake = Math.min(12, rows.length);
      for (let k = 0; k < rowTake; k++) {
        const idx = rows.length === 1 ? 0 : Math.round(k * (rows.length - 1) / (rowTake - 1));
        const rr = rows[idx];
        const mid = Math.floor((rr.i0 + rr.i1) / 2);
        const iVals = [rr.i0, rr.i1, mid, Math.floor((rr.i0 + mid) / 2), Math.floor((mid + rr.i1) / 2)];
        for (let vi = 0; vi < iVals.length; vi++) {
          const i = iVals[vi];
          const key = rr.j * resolution + i;
          if (seen.has(key)) continue;
          const assigned = expectedTri[key];
          if (assigned < 0 || triGroup[assigned] !== triGroup[list[ti]]) continue;
          seen.add(key);
          pool.push({ pixel: [i, rr.j], triangle: list[ti], face: fi });
        }
      }
    }
    return pool;
  }
  function selectFaces(faceCandidates) {
    if (faceCandidates.length <= BK_MAX_ISLAND_SAMPLES) return faceCandidates.slice();
    const centers = new Map();
    for (let i = 0; i < faceCandidates.length; i++) {
      const fi = faceCandidates[i];
      centers.set(fi, [(strictFaceMinI[fi] + strictFaceMaxI[fi]) / 2, (strictFaceMinJ[fi] + strictFaceMaxJ[fi]) / 2]);
    }
    const selected = [faceCandidates[0]];
    while (selected.length < BK_MAX_ISLAND_SAMPLES) {
      let bestFace = -1, bestScore = -1;
      for (let i = 0; i < faceCandidates.length; i++) {
        const fi = faceCandidates[i];
        if (selected.indexOf(fi) !== -1) continue;
        const c = centers.get(fi);
        let minD = Infinity;
        for (let k = 0; k < selected.length; k++) {
          const sc = centers.get(selected[k]);
          const dx = c[0] - sc[0], dy = c[1] - sc[1];
          const d = dx * dx + dy * dy;
          if (d < minD) minD = d;
        }
        if (bestFace === -1 || minD > bestScore) { bestFace = fi; bestScore = minD; }
      }
      if (bestFace === -1) break;
      selected.push(bestFace);
    }
    return selected;
  }
  function pickFromPool(pool, need, g, selectedKeys) {
    let added = 0;
    while (added < need) {
      let best = null, bestScore = -1;
      for (let ci = 0; ci < pool.length; ci++) {
        const c = pool[ci];
        const key = c.pixel[1] * resolution + c.pixel[0];
        if (selectedKeys.has(key)) continue;
        let score = 0;
        if (g._samples.length === 0) {
          const fi = c.face;
          const cx = (strictFaceMinI[fi] + strictFaceMaxI[fi]) / 2;
          const cy = (strictFaceMinJ[fi] + strictFaceMaxJ[fi]) / 2;
          const dx = c.pixel[0] - cx, dy = c.pixel[1] - cy;
          score = dx * dx + dy * dy;
        } else {
          let minD = Infinity;
          for (let si = 0; si < g._samples.length; si++) {
            const q = g._samples[si];
            const dx = c.pixel[0] - q.pixel[0], dy = c.pixel[1] - q.pixel[1];
            const d = dx * dx + dy * dy;
            if (d < minD) minD = d;
          }
          score = minD;
        }
        if (best === null || score > bestScore) { best = c; bestScore = score; }
      }
      if (!best) break;
      const key = best.pixel[1] * resolution + best.pixel[0];
      selectedKeys.add(key);
      g._samples.push({ pixel: [best.pixel[0], best.pixel[1]], triangle: best.triangle, face: best.face });
      added++;
    }
    return added;
  }
  for (let gi = 0; gi < groups.length; gi++) {
    const g = groups[gi];
    if (g.strict_center_pixels === 0) continue;
    const faceCandidates = g._faces.filter((fi) => strictFacePixels[fi] > 0);
    g._faceCandidates = faceCandidates;
    if (faceCandidates.length === 0) continue;
    const selectedFaces = selectFaces(faceCandidates);
    g._selectedFaces = selectedFaces;
    const quotas = new Array(selectedFaces.length);
    for (let k = 0; k < quotas.length; k++) quotas[k] = 0;
    let remaining = BK_MAX_ISLAND_SAMPLES;
    while (remaining > 0) {
      for (let k = 0; k < selectedFaces.length && remaining > 0; k++) {
        quotas[k]++; remaining--;
      }
    }
    for (let k = 0; k < selectedFaces.length; k++) g._pools.set(selectedFaces[k], faceSamplePool(selectedFaces[k]));
    const selectedKeys = new Set();
    for (let k = 0; k < selectedFaces.length; k++) {
      pickFromPool(g._pools.get(selectedFaces[k]), quotas[k], g, selectedKeys);
    }
    const targetSamples = Math.min(BK_MAX_ISLAND_SAMPLES, g.strict_center_pixels);
    let progressed = true;
    while (g._samples.length < targetSamples && progressed) {
      progressed = false;
      for (let k = 0; k < selectedFaces.length && g._samples.length < targetSamples; k++) {
        if (pickFromPool(g._pools.get(selectedFaces[k]), 1, g, selectedKeys) > 0) progressed = true;
      }
    }
  }
  const samplesByGroup = [];
  for (let gi = 0; gi < groups.length; gi++) {
    const g = groups[gi];
    const out = [];
    const coveredFaces = [];
    const triSet = new Set();
    let minI = resolution, maxI = -1, minJ = resolution, maxJ = -1;
    for (let si = 0; si < g._samples.length; si++) {
      const entry = g._samples[si];
      const tr = tris[entry.triangle];
      const i = entry.pixel[0], j = entry.pixel[1];
      const pu = (i + 0.5) / resolution, pv = (j + 0.5) / resolution;
      const sample = {
        island: g.island, slot: g.slot, face: tr.poly, triangle: tr.ti,
        pixel: [i, j], target_uv: [bkClean(pu), bkClean(pv)]
      };
      out.push(sample);
      if (coveredFaces.indexOf(sample.face) === -1) coveredFaces.push(sample.face);
      triSet.add(sample.triangle);
      if (i < minI) minI = i;
      if (i > maxI) maxI = i;
      if (j < minJ) minJ = j;
      if (j > maxJ) maxJ = j;
    }
    coveredFaces.sort((a, b) => a - b);
    g._samples = out;
    g._facesCovered = coveredFaces;
    g._distinctTriangles = triSet.size;
    g._selectedBounds = out.length > 0 ? { min_pixel: [minI, minJ], max_pixel: [maxI, maxJ] } : null;
    samplesByGroup.push(out);
  }
  const referenceSamples = [];
  for (let round = 0; round < BK_MAX_ISLAND_SAMPLES && referenceSamples.length < BK_MAX_READBACK_SAMPLES; round++) {
    for (let gi = 0; gi < groups.length && referenceSamples.length < BK_MAX_READBACK_SAMPLES; gi++) {
      const g = groups[gi];
      if (g._samples.length > round) referenceSamples.push(g._samples[round]);
    }
  }
  let borderUv = Infinity;
  const oobSamples = [];
  let oobLoops = 0;
  const oobFaces = new Set();
  for (let l = 0; l < topo.nl; l++) {
    const u = uvData[2 * l], v = uvData[2 * l + 1];
    const d = Math.min(u, 1 - u, v, 1 - v);
    if (d < borderUv) borderUv = d;
    const ov = Math.max(0, -u, u - 1, -v, v - 1);
    if (ov > BK_UV_BOUNDS_EPS) {
      oobLoops++;
      const fi = topo.loopPoly[l];
      if (fi >= 0) oobFaces.add(fi);
      if (oobSamples.length < BK_MAX_MARGIN_SAMPLES) {
        oobSamples.push({ loop: l, face: fi, u: bkClean(u), v: bkClean(v), overflow_px: bkClean(ov * resolution) });
      }
    }
  }
  const borderUvClamped = (borderUv < 0 && borderUv >= -BK_UV_BOUNDS_EPS) ? 0 : borderUv;
  const borderPx = bkClean(borderUvClamped * resolution);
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
        const segsA = islandSegments[a], segsB = islandSegments[b];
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
    if (best2 !== Infinity) islandGapPx = bkClean(Math.sqrt(best2) * resolution);
  }
  const marginMinPx = islandGapPx === null ? borderPx : bkClean(Math.min(borderPx, islandGapPx));
  const marginTolPx = Math.max(0.01, BK_UV_BOUNDS_EPS * resolution);
  const marginOk = marginMinPx >= marginPx - marginTolPx;
  const overlapSamples = [];
  let overlapPairs = 0;
  let overlapFacesCount = 0;
  let overlapIslandPairs = 0;
  let totalAreaUv = 0;
  let maxAreaUv = 0;
  const overlapFaceSet = new Set();
  const overlapIslandSet = new Set();
  candidates.sort((a, b) => (a.minU - b.minU) || (a.ti - b.ti));
  for (let i = 0; i < candidates.length; i++) {
    const ta = candidates[i];
    for (let j = i + 1; j < candidates.length; j++) {
      const tb = candidates[j];
      if (tb.minU >= ta.maxU) break;
      if (tb.maxU <= ta.minU) continue;
      if (tb.minV >= ta.maxV || tb.maxV <= ta.minV) continue;
      if (!bkExactPositiveArea(ta, tb)) continue;
      const area = bkTriangleOverlapArea(ta, tb);
      overlapPairs++;
      totalAreaUv += area;
      if (area > maxAreaUv) maxAreaUv = area;
      overlapFaceSet.add(ta.poly);
      overlapFaceSet.add(tb.poly);
      const ia = islandOfFace[ta.poly], ib = islandOfFace[tb.poly];
      const lo = ia < ib ? ia : ib, hi = ia < ib ? ib : ia;
      overlapIslandSet.add(lo + ":" + hi);
      if (overlapSamples.length < BK_MAX_MARGIN_SAMPLES) {
        overlapSamples.push({
          triangle_a: ta.ti, triangle_b: tb.ti, face_a: ta.poly, face_b: tb.poly,
          island_a: ia, island_b: ib,
          area_uv: bkClean(area), area_px: bkClean(area * resolution * resolution)
        });
      }
    }
  }
  overlapFacesCount = overlapFaceSet.size;
  overlapIslandPairs = overlapIslandSet.size;
  const islandExpected = new Int32Array(islandCount);
  const islandStrict = new Int32Array(islandCount);
  const emptyGroups = [];
  for (let gi = 0; gi < groups.length; gi++) {
    const g = groups[gi];
    islandExpected[g.island] += g.expected_pixels;
    islandStrict[g.island] += g.strict_center_pixels;
    if (g.strict_center_pixels === 0) emptyGroups.push({ island: g.island, slot: g.slot });
  }
  const emptyIslands = [];
  for (let i = 0; i < islandCount; i++) if (islandStrict[i] === 0) emptyIslands.push(i);
  const plan = {
    resolution: resolution, islandCount: islandCount, groups: groups,
    referenceSamples: referenceSamples, triGroup: triGroup,
    expectedTri: expectedTri, conflictCount: conflictCount
  };
  const coverageReport = bkBuildCoverageReport(plan);
  const checks = {
    complete: conflictCount === 0,
    nondegenerate_geometry: geomCount === 0,
    no_degenerate_uv: degCount === 0,
    in_bounds: oobFaces.size === 0,
    no_overlap: overlapPairs === 0,
    margin_ok: marginOk,
    no_empty_islands: emptyIslands.length === 0 && emptyGroups.length === 0,
    coverage_planned: conflictCount === 0,
    coverage_ok: false
  };
  const report = {
    layer: targetUv,
    resolution: resolution,
    triangles: ntri,
    geometry: {
      degenerate_3d: {
        triangle_count: geomCount, face_count: geomFaceSet.size, island_count: geomIslandSet.size,
        faces: Array.from(geomFaceSet).sort((a, b) => a - b),
        islands: Array.from(geomIslandSet).sort((a, b) => a - b),
        samples: geomSamples, samples_truncated: geomCount > geomSamples.length,
        relative_area_epsilon: BK_GEOMETRY_REL_AREA_EPS
      }
    },
    degenerate_uv: degCount,
    degenerate_uv_faces: Array.from(degenerateFaces).sort((a, b) => a - b),
    out_of_bounds: {
      face_count: oobFaces.size, loop_count: oobLoops,
      max_overflow_px: oobSamples.length ? Math.max(...oobSamples.map((s) => s.overflow_px)) : 0,
      samples: oobSamples
    },
    overlap: {
      pair_count: overlapPairs, face_count: overlapFacesCount, island_pair_count: overlapIslandPairs,
      total_area_uv: bkClean(totalAreaUv), total_area_px: bkClean(totalAreaUv * resolution * resolution),
      max_area_uv: bkClean(maxAreaUv), samples: overlapSamples
    },
    islands: {
      count: islandCount, empty_count: emptyIslands.length, empty: emptyIslands,
      empty_groups: emptyGroups,
      items: islands.map((isl) => ({
        index: isl.index, faces: isl.faces, triangles: isl.triangles,
        expected_pixels: islandExpected[isl.index], strict_center_pixels: islandStrict[isl.index],
        slots: groups.filter((g) => g.island === isl.index).map((g) => g.slot).sort((a, b) => a - b),
        bounds: { min: [bkClean(isl.minU), bkClean(isl.minV)], max: [bkClean(isl.maxU), bkClean(isl.maxV)] }
      }))
    },
    margin: {
      border_px: borderPx, island_gap_px: islandGapPx, island_gap_pair: islandGapPair,
      min_px: marginMinPx, required_px: marginPx, tolerance_px: bkClean(marginTolPx)
    },
    coverage: coverageReport,
    checks: checks
  };
  return {
    report: report, topo: topo, islands: islands, tris: tris,
    candidateCount: candidates.length, scale: exactScale,
    coveragePlan: plan, faceSlot: faceSlot, islandOfFace: islandOfFace,
    resolution: resolution, samplesByGroup: samplesByGroup
  };
}

function bkTriangleCellOverlapMode(tr, i, j, resolution, scale) {
  const S = 1n << BigInt(scale);
  const R = BigInt(resolution);
  const tx = [tr.exX[0] * R, tr.exX[1] * R, tr.exX[2] * R];
  const ty = [tr.exY[0] * R, tr.exY[1] * R, tr.exY[2] * R];
  const x0 = BigInt(i) * S, x1 = BigInt(i + 1) * S;
  const y0 = BigInt(j) * S, y1 = BigInt(j + 1) * S;
  const corners = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
  let touching = false;
  function separated(aMin, aMax, bMin, bMax) {
    if (aMax < bMin || bMax < aMin) return true;
    if (aMax === bMin || bMax === aMin) touching = true;
    return false;
  }
  let minTx = tx[0], maxTx = tx[0], minTy = ty[0], maxTy = ty[0];
  for (let k = 1; k < 3; k++) {
    if (tx[k] < minTx) minTx = tx[k];
    if (tx[k] > maxTx) maxTx = tx[k];
    if (ty[k] < minTy) minTy = ty[k];
    if (ty[k] > maxTy) maxTy = ty[k];
  }
  if (separated(minTx, maxTx, x0, x1)) return 0;
  if (separated(minTy, maxTy, y0, y1)) return 0;
  for (let ei = 0; ei < 3; ei++) {
    const ej = (ei + 1) % 3;
    const dx = tx[ej] - tx[ei];
    const dy = ty[ej] - ty[ei];
    const t0 = dx * ty[0] - dy * tx[0];
    const t1 = dx * ty[1] - dy * tx[1];
    const t2 = dx * ty[2] - dy * tx[2];
    let tMin = t0 < t1 ? t0 : t1;
    let tMax = t0 > t1 ? t0 : t1;
    if (t2 < tMin) tMin = t2;
    if (t2 > tMax) tMax = t2;
    const c0 = dx * corners[0][1] - dy * corners[0][0];
    const c1 = dx * corners[1][1] - dy * corners[1][0];
    const c2 = dx * corners[2][1] - dy * corners[2][0];
    const c3 = dx * corners[3][1] - dy * corners[3][0];
    let cMin = c0 < c1 ? c0 : c1;
    let cMax = c0 > c1 ? c0 : c1;
    if (c2 < cMin) cMin = c2;
    if (c2 > cMax) cMax = c2;
    if (c3 < cMin) cMin = c3;
    if (c3 > cMax) cMax = c3;
    if (separated(tMin, tMax, cMin, cMax)) return 0;
  }
  return touching ? 2 : 1;
}

function bkVerifyBakeCoverage(uvReport, hitMask) {
  const plan = uvReport.coveragePlan;
  const resolution = plan.resolution;
  const pixelCount = resolution * resolution;
  const groups = plan.groups;
  const groupActual = new Int32Array(groups.length);
  const groupMissing = new Int32Array(groups.length);
  const missingExamples = [];
  const unexpectedExamples = [];
  let rawHits = 0, actualTotal = 0, missingTotal = 0, boundaryHits = 0, unexpected = 0;
  for (let idx = 0; idx < pixelCount; idx++) {
    const hit = hitMask[idx] === 1;
    if (hit) rawHits++;
    const ti = plan.expectedTri[idx];
    if (ti >= 0) {
      const gid = plan.triGroup[ti];
      if (hit) {
        groupActual[gid]++;
        actualTotal++;
      } else {
        groupMissing[gid]++;
        missingTotal++;
        if (missingExamples.length < BK_MAX_MISSING_SAMPLES) {
          const tr = uvReport.tris[ti];
          const i = idx % resolution, j = Math.floor(idx / resolution);
          missingExamples.push({
            pixel: [i, j],
            island: groups[gid].island,
            slot: groups[gid].slot,
            face: tr.poly,
            triangle: ti,
            target_uv: [bkClean((i + 0.5) / resolution), bkClean((j + 0.5) / resolution)]
          });
        }
      }
      continue;
    }
    if (!hit) continue;
    const i = idx % resolution, j = Math.floor(idx / resolution);
    const cellMinU = i / resolution, cellMaxU = (i + 1) / resolution;
    const cellMinV = j / resolution, cellMaxV = (j + 1) / resolution;
    let positiveTri = -1, boundaryTri = -1;
    for (let t = 0; t < uvReport.tris.length; t++) {
      const tr = uvReport.tris[t];
      if (tr === null) continue;
      if (cellMaxU < tr.minU - 1e-9 || cellMinU > tr.maxU + 1e-9 ||
          cellMaxV < tr.minV - 1e-9 || cellMinV > tr.maxV + 1e-9) continue;
      const mode = bkTriangleCellOverlapMode(tr, i, j, resolution, uvReport.scale);
      if (mode === 1) { positiveTri = tr.ti; break; }
      if (mode === 2 && boundaryTri < 0) boundaryTri = tr.ti;
    }
    if (positiveTri < 0 && boundaryTri >= 0) {
      boundaryHits++;
    } else {
      unexpected++;
      if (unexpectedExamples.length < BK_MAX_MISSING_SAMPLES) {
        unexpectedExamples.push({
          pixel: [i, j],
          target_uv: [bkClean((i + 0.5) / resolution), bkClean((j + 0.5) / resolution)],
          positive_triangle: positiveTri >= 0 ? positiveTri : null,
          boundary_touch_triangle: boundaryTri >= 0 ? boundaryTri : null
        });
      }
    }
  }
  const cov = uvReport.report.coverage;
  cov.totals.actual_hit_pixels = actualTotal;
  cov.totals.missing_hit_pixels = missingTotal;
  cov.totals.raw_alpha_hit_pixels = rawHits;
  cov.totals.boundary_hit_pixels = boundaryHits;
  cov.totals.unexpected_hit_pixels = unexpected;
  cov.missing_examples = missingExamples;
  cov.missing_examples_truncated = missingTotal > missingExamples.length;
  cov.unexpected_hit_examples = unexpectedExamples;
  cov.hit_mask = { type: "EMIT", device: "CPU", margin_px: 0, criterion: "alpha > 0.5", dilation_excluded: true };
  for (let gi = 0; gi < groups.length; gi++) {
    groups[gi]._actualHits = groupActual[gi];
    groups[gi]._missingHits = groupMissing[gi];
    const row = cov.groups[gi];
    row.actual_hit_pixels = groupActual[gi];
    row.missing_hit_pixels = groupMissing[gi];
    row.expected_equals_actual = groupActual[gi] === groups[gi].expected_pixels && groupMissing[gi] === 0;
  }
  for (let ii = 0; ii < cov.islands.length; ii++) {
    const isl = cov.islands[ii];
    isl.actual_hit_pixels = 0;
    isl.missing_hit_pixels = 0;
    isl.expected_equals_actual = true;
    for (let gk = 0; gk < isl.groups.length; gk++) {
      const gi = isl.groups[gk];
      isl.actual_hit_pixels += groupActual[gi];
      isl.missing_hit_pixels += groupMissing[gi];
      if (groupActual[gi] !== groups[gi].expected_pixels || groupMissing[gi] !== 0) isl.expected_equals_actual = false;
    }
  }
  for (let si = 0; si < cov.slots.length; si++) {
    const slot = cov.slots[si];
    slot.actual_hit_pixels = 0;
    slot.missing_hit_pixels = 0;
    slot.expected_equals_actual = true;
    for (let gk = 0; gk < slot.groups.length; gk++) {
      const gi = slot.groups[gk];
      slot.actual_hit_pixels += groupActual[gi];
      slot.missing_hit_pixels += groupMissing[gi];
      if (groupActual[gi] !== groups[gi].expected_pixels || groupMissing[gi] !== 0) slot.expected_equals_actual = false;
    }
  }
  const ok = missingTotal === 0 && unexpected === 0 && plan.conflictCount === 0;
  cov.checks.verified = true;
  cov.checks.unexpanded_hits = ok;
  cov.checks.expected_equals_actual = ok;
  return {
    ok: ok,
    actual_hit_pixels: actualTotal,
    missing_hit_pixels: missingTotal,
    raw_alpha_hit_pixels: rawHits,
    boundary_hit_pixels: boundaryHits,
    unexpected_hit_pixels: unexpected,
    report: cov
  };
}

// ---------------------------------------------------------------------------
// Channel-specific tangent basis, projection ray audit and normal verification
// ---------------------------------------------------------------------------

function bkVAdd(a, b) { return [a[0] + b[0], a[1] + b[1], a[2] + b[2]]; }
function bkVSub(a, b) { return [a[0] - b[0], a[1] - b[1], a[2] - b[2]]; }
function bkVScale(a, s) { return [a[0] * s, a[1] * s, a[2] * s]; }
function bkVAddScaled(a, b, s) { return [a[0] + b[0] * s, a[1] + b[1] * s, a[2] + b[2] * s]; }
function bkVComb3(w0, a, w1, b, w2, c) {
  return [w0 * a[0] + w1 * b[0] + w2 * c[0], w0 * a[1] + w1 * b[1] + w2 * c[1], w0 * a[2] + w1 * b[2] + w2 * c[2]];
}
function bkVCross(a, b) {
  return [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
}
function bVVDot(a, b) { return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]; }
function bkVLen(a) { return Math.sqrt(a[0] * a[0] + a[1] * a[1] + a[2] * a[2]); }
function bkVNorm(a) {
  const l = bkVLen(a);
  return l > 1e-20 ? [a[0] / l, a[1] / l, a[2] / l] : [0, 0, 0];
}
function bkVWorldPoint(m, x, y, z) {
  return [
    m[0] * x + m[1] * y + m[2] * z + m[3],
    m[4] * x + m[5] * y + m[6] * z + m[7],
    m[8] * x + m[9] * y + m[10] * z + m[11]
  ];
}
function bkVWorldDir(m, x, y, z) {
  return bkVNorm([
    m[0] * x + m[1] * y + m[2] * z,
    m[4] * x + m[5] * y + m[6] * z,
    m[8] * x + m[9] * y + m[10] * z
  ]);
}

function bkGetEvaluatedStaticMesh(ob, partId, role) {
  const baseMe = ob.data;
  const dg = C.evaluated_depsgraph_get();
  const evalOb = ob.evaluated_get(dg);
  const evalMe = evalOb ? evalOb.data : null;
  if (!evalMe) {
    throw bkFail("UNSUPPORTED_EVALUATED_GEOMETRY",
      role + " '" + partId + "' has no evaluated mesh data",
      "Use a static MESH object without unsupported procedural geometry",
      { role: role, part: partId });
  }
  const baseCounts = {
    vertices: baseMe.vertices.length, edges: baseMe.edges.length,
    loops: baseMe.loops.length, polygons: baseMe.polygons.length
  };
  const evalCounts = {
    vertices: evalMe.vertices.length, edges: evalMe.edges.length,
    loops: evalMe.loops.length, polygons: evalMe.polygons.length
  };
  const matches =
    baseCounts.vertices === evalCounts.vertices &&
    baseCounts.edges === evalCounts.edges &&
    baseCounts.loops === evalCounts.loops &&
    baseCounts.polygons === evalCounts.polygons;
  if (!matches) {
    throw bkFail("UNSUPPORTED_EVALUATED_GEOMETRY",
      role + " '" + partId + "' evaluated topology differs from its accepted static base mesh",
      "Apply modifiers/shape keys on a copy before normal baking",
      { role: role, part: partId, base_counts: baseCounts, evaluated_counts: evalCounts });
  }
  return {
    evalOb: evalOb,
    evalMe: evalMe,
    baseMe: baseMe,
    matrixWorld: bkMatrixWorldArray(evalOb),
    report: {
      role: role,
      part: partId,
      object: ob.name,
      evaluated: true,
      static_evaluation: true,
      evaluated_data_same_as_base: evalMe === baseMe,
      base_counts: baseCounts,
      evaluated_counts: evalCounts,
      matches_base_counts: true
    }
  };
}

function bkReadWorldMeshTriangles(evalInfo, partId, role, strict) {
  const me = evalInfo.evalMe;
  const m = evalInfo.matrixWorld;
  me.calc_loop_triangles();
  const lt = me.loop_triangles;
  const ntri = lt.length;
  const nl = me.loops.length;
  const nv = me.vertices.length;
  if (ntri === 0) {
    if (strict) {
      throw bkFail("EMPTY_MESH", role + " '" + partId + "' has no loop triangles",
        "Choose a mesh with faces", { role: role, part: partId });
    }
    return { triangles: [], degenerate_triangles: 0, triangles_source: 0 };
  }
  const triLoops = new Int32Array(ntri * 3);
  const triVerts = new Int32Array(ntri * 3);
  const triPoly = new Int32Array(ntri);
  lt.foreach_get("loops", triLoops);
  lt.foreach_get("vertices", triVerts);
  lt.foreach_get("polygon_index", triPoly);
  const verts = new Float64Array(nv * 3);
  if (nv > 0) me.vertices.foreach_get("co", verts);
  const cornerNormals = new Float64Array(nl * 3);
  let hasCornerNormals = false;
  try {
    const cn = me.corner_normals;
    if (cn && cn.length === nl) {
      for (let i = 0; i < nl; i++) {
        const v = cn[i].vector;
        cornerNormals[3 * i] = Number(v[0]);
        cornerNormals[3 * i + 1] = Number(v[1]);
        cornerNormals[3 * i + 2] = Number(v[2]);
      }
      hasCornerNormals = true;
    }
  } catch (err) {}
  const triangles = [];
  let degenerate = 0;
  for (let ti = 0; ti < ntri; ti++) {
    const v0 = triVerts[3 * ti], v1 = triVerts[3 * ti + 1], v2 = triVerts[3 * ti + 2];
    const l0 = triLoops[3 * ti], l1 = triLoops[3 * ti + 1], l2 = triLoops[3 * ti + 2];
    if (v0 < 0 || v1 < 0 || v2 < 0 || v0 >= nv || v1 >= nv || v2 >= nv) {
      if (strict) {
        throw bkFail("SOURCE_GEOMETRY_DEGENERATE", role + " triangle " + ti + " has invalid vertex indices",
          "Repair the mesh before normal baking", { triangle: ti });
      }
      continue;
    }
    const p0 = bkVWorldPoint(m, verts[3 * v0], verts[3 * v0 + 1], verts[3 * v0 + 2]);
    const p1 = bkVWorldPoint(m, verts[3 * v1], verts[3 * v1 + 1], verts[3 * v1 + 2]);
    const p2 = bkVWorldPoint(m, verts[3 * v2], verts[3 * v2 + 1], verts[3 * v2 + 2]);
    const e1 = bkVSub(p1, p0);
    const e2 = bkVSub(p2, p0);
    const ngRaw = bkVCross(e1, e2);
    const ngLen = bkVLen(ngRaw);
    if (!(ngLen > 1e-16)) {
      degenerate++;
      if (strict) {
        throw bkFail("SOURCE_GEOMETRY_DEGENERATE", role + " triangle " + ti + " has zero area",
          "Repair the mesh before normal baking", { role: role, part: partId, triangle: ti });
      }
      continue;
    }
    const ng = bkVScale(ngRaw, 1 / ngLen);
    let n0 = ng, n1 = ng, n2 = ng;
    if (hasCornerNormals && l0 >= 0 && l1 >= 0 && l2 >= 0 && l0 < nl && l1 < nl && l2 < nl) {
      n0 = bkVWorldDir(m, cornerNormals[3 * l0], cornerNormals[3 * l0 + 1], cornerNormals[3 * l0 + 2]);
      n1 = bkVWorldDir(m, cornerNormals[3 * l1], cornerNormals[3 * l1 + 1], cornerNormals[3 * l1 + 2]);
      n2 = bkVWorldDir(m, cornerNormals[3 * l2], cornerNormals[3 * l2 + 1], cornerNormals[3 * l2 + 2]);
      if (bkVLen(n0) < 0.5) n0 = ng;
      if (bkVLen(n1) < 0.5) n1 = ng;
      if (bkVLen(n2) < 0.5) n2 = ng;
    }
    triangles.push({
      p0: p0, p1: p1, p2: p2, e1: e1, e2: e2,
      n0: n0, n1: n1, n2: n2, ng: ng,
      poly: triPoly[ti], triangle: ti
    });
  }
  return {
    triangles: triangles,
    degenerate_triangles: degenerate,
    triangles_source: ntri,
    part: partId,
    role: role,
    object: evalInfo.evalOb.name
  };
}

function bkRayTriangle(origin, dir, tri) {
  const e1x = tri.e1[0], e1y = tri.e1[1], e1z = tri.e1[2];
  const e2x = tri.e2[0], e2y = tri.e2[1], e2z = tri.e2[2];
  const px = dir[1] * e2z - dir[2] * e2y;
  const py = dir[2] * e2x - dir[0] * e2z;
  const pz = dir[0] * e2y - dir[1] * e2x;
  const det = e1x * px + e1y * py + e1z * pz;
  if (det > -1e-14 && det < 1e-14) return null;
  const inv = 1 / det;
  const tx = origin[0] - tri.p0[0], ty = origin[1] - tri.p0[1], tz = origin[2] - tri.p0[2];
  const u = (tx * px + ty * py + tz * pz) * inv;
  if (u < -BK_RAY_EPS || u > 1 + BK_RAY_EPS) return null;
  const qx = ty * e1z - tz * e1y;
  const qy = tz * e1x - tx * e1z;
  const qz = tx * e1y - ty * e1x;
  const v = (dir[0] * qx + dir[1] * qy + dir[2] * qz) * inv;
  if (v < -BK_RAY_EPS || u + v > 1 + BK_RAY_EPS) return null;
  const t = (e2x * qx + e2y * qy + e2z * qz) * inv;
  if (t <= BK_RAY_EPS) return null;
  return { t: t, u: u, v: v };
}

function bkComputeTangentBasis(tr) {
  const p0 = tr.p0, p1 = tr.p1, p2 = tr.p2;
  const e1 = bkVSub(p1, p0);
  const e2 = bkVSub(p2, p0);
  const ngRaw = bkVCross(e1, e2);
  const ng = bkVNorm(ngRaw);
  const du1 = tr.u1 - tr.u0, dv1 = tr.v1uv - tr.v0uv;
  const du2 = tr.u2 - tr.u0, dv2 = tr.v2uv - tr.v0uv;
  const r = du1 * dv2 - dv1 * du2;
  if (Math.abs(r) <= 1e-20) return null;
  const tRaw = bkVScale(bkVSub(bkVScale(e1, dv2), bkVScale(e2, dv1)), 1 / r);
  const bRaw = bkVScale(bkVSub(bkVScale(e2, du1), bkVScale(e1, du2)), 1 / r);
  const tProj = bkVSub(tRaw, bkVScale(ng, bVVDot(ng, tRaw)));
  if (bkVLen(tProj) <= 1e-20) return null;
  const T = bkVNorm(tProj);
  const crossNT = bkVCross(ng, T);
  const handedness = bVVDot(crossNT, bRaw) < 0 ? -1 : 1;
  const B = bkVScale(crossNT, handedness);
  return {
    tangent: T, bitangent: B, normal: ng,
    handedness: handedness,
    tangent_raw_length: bkVLen(tRaw),
    bitangent_raw_length: bkVLen(bRaw)
  };
}

function bkEncodeNormal(nt, greenChannel) {
  return [
    0.5 + 0.5 * nt[0],
    greenChannel === "neg_y" ? 0.5 - 0.5 * nt[1] : 0.5 + 0.5 * nt[1],
    0.5 + 0.5 * nt[2]
  ];
}

function bkHitBetter(t, key, bestT, bestKey) {
  if (bestT === null) return true;
  if (t < bestT - BK_RAY_TIE_EPS) return true;
  if (Math.abs(t - bestT) <= BK_RAY_TIE_EPS && key < bestKey) return true;
  return false;
}

function bkBuildBVH(tris) {
  const n = tris.length;
  if (n === 0) return null;
  const triMinX = new Float64Array(n), triMinY = new Float64Array(n), triMinZ = new Float64Array(n);
  const triMaxX = new Float64Array(n), triMaxY = new Float64Array(n), triMaxZ = new Float64Array(n);
  const cenX = new Float64Array(n), cenY = new Float64Array(n), cenZ = new Float64Array(n);
  const ids = [];
  for (let i = 0; i < n; i++) {
    const tri = tris[i];
    if (!tri || !tri.p0 || !tri.p1 || !tri.p2) continue;
    let minX = tri.p0[0], maxX = tri.p0[0];
    let minY = tri.p0[1], maxY = tri.p0[1];
    let minZ = tri.p0[2], maxZ = tri.p0[2];
    const pts = [tri.p0, tri.p1, tri.p2];
    for (let k = 0; k < 3; k++) {
      const p = pts[k];
      if (p[0] < minX) minX = p[0];
      if (p[0] > maxX) maxX = p[0];
      if (p[1] < minY) minY = p[1];
      if (p[1] > maxY) maxY = p[1];
      if (p[2] < minZ) minZ = p[2];
      if (p[2] > maxZ) maxZ = p[2];
    }
    triMinX[i] = minX; triMinY[i] = minY; triMinZ[i] = minZ;
    triMaxX[i] = maxX; triMaxY[i] = maxY; triMaxZ[i] = maxZ;
    cenX[i] = (minX + maxX) * 0.5;
    cenY[i] = (minY + maxY) * 0.5;
    cenZ[i] = (minZ + maxZ) * 0.5;
    ids.push(i);
  }
  if (ids.length === 0) return null;
  function build(list) {
    let minX = Infinity, minY = Infinity, minZ = Infinity;
    let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
    let cminX = Infinity, cminY = Infinity, cminZ = Infinity;
    let cmaxX = -Infinity, cmaxY = -Infinity, cmaxZ = -Infinity;
    for (let k = 0; k < list.length; k++) {
      const ti = list[k];
      if (triMinX[ti] < minX) minX = triMinX[ti];
      if (triMinY[ti] < minY) minY = triMinY[ti];
      if (triMinZ[ti] < minZ) minZ = triMinZ[ti];
      if (triMaxX[ti] > maxX) maxX = triMaxX[ti];
      if (triMaxY[ti] > maxY) maxY = triMaxY[ti];
      if (triMaxZ[ti] > maxZ) maxZ = triMaxZ[ti];
      if (cenX[ti] < cminX) cminX = cenX[ti];
      if (cenY[ti] < cminY) cminY = cenY[ti];
      if (cenZ[ti] < cminZ) cminZ = cenZ[ti];
      if (cenX[ti] > cmaxX) cmaxX = cenX[ti];
      if (cenY[ti] > cmaxY) cmaxY = cenY[ti];
      if (cenZ[ti] > cmaxZ) cmaxZ = cenZ[ti];
    }
    // Pad node bounds so a ray accepted by the triangle barycentric tolerance
    // (or a ray grazing a shared edge/vertex) is never pruned before the
    // triangle test; naive and BVH must return the exact same nearest hit.
    const padX = 2 * BK_RAY_EPS * (maxX - minX) + 1e-9 * (1 + Math.abs(minX) + Math.abs(maxX));
    const padY = 2 * BK_RAY_EPS * (maxY - minY) + 1e-9 * (1 + Math.abs(minY) + Math.abs(maxY));
    const padZ = 2 * BK_RAY_EPS * (maxZ - minZ) + 1e-9 * (1 + Math.abs(minZ) + Math.abs(maxZ));
    const node = {
      min0: minX - padX, min1: minY - padY, min2: minZ - padZ,
      max0: maxX + padX, max1: maxY + padY, max2: maxZ + padZ,
      leaf: false, left: null, right: null, indices: null
    };
    if (list.length <= BK_BVH_LEAF_SIZE) {
      node.leaf = true;
      node.indices = list;
      return node;
    }
    const sx = cmaxX - cminX, sy = cmaxY - cminY, sz = cmaxZ - cminZ;
    const axis = sx >= sy && sx >= sz ? 0 : (sy >= sz ? 1 : 2);
    const sorted = list.slice();
    sorted.sort((a, b) => {
      const va = axis === 0 ? cenX[a] : (axis === 1 ? cenY[a] : cenZ[a]);
      const vb = axis === 0 ? cenX[b] : (axis === 1 ? cenY[b] : cenZ[b]);
      return va < vb ? -1 : (va > vb ? 1 : (a < b ? -1 : (a > b ? 1 : 0)));
    });
    const mid = sorted.length >> 1;
    node.left = build(sorted.slice(0, mid));
    node.right = build(sorted.slice(mid));
    return node;
  }
  return build(ids);
}

function bkBoxEntryNode(node, ox, oy, oz, dx, dy, dz, maxT) {
  let tmin = 0;
  let tmax = maxT;
  if (Math.abs(dx) < 1e-15) {
    if (ox < node.min0 || ox > node.max0) return Infinity;
  } else {
    let a = (node.min0 - ox) / dx;
    let b = (node.max0 - ox) / dx;
    if (a > b) { const tmp = a; a = b; b = tmp; }
    if (a > tmin) tmin = a;
    if (b < tmax) tmax = b;
    if (tmin > tmax) return Infinity;
  }
  if (Math.abs(dy) < 1e-15) {
    if (oy < node.min1 || oy > node.max1) return Infinity;
  } else {
    let a = (node.min1 - oy) / dy;
    let b = (node.max1 - oy) / dy;
    if (a > b) { const tmp = a; a = b; b = tmp; }
    if (a > tmin) tmin = a;
    if (b < tmax) tmax = b;
    if (tmin > tmax) return Infinity;
  }
  if (Math.abs(dz) < 1e-15) {
    if (oz < node.min2 || oz > node.max2) return Infinity;
  } else {
    let a = (node.min2 - oz) / dz;
    let b = (node.max2 - oz) / dz;
    if (a > b) { const tmp = a; a = b; b = tmp; }
    if (a > tmin) tmin = a;
    if (b < tmax) tmax = b;
    if (tmin > tmax) return Infinity;
  }
  return tmin;
}

// Nearest any-hit BVH cast. Orientation is intentionally not filtered here:
// the non-opposite/front-facing rule differs from the validation print check,
// and prediction must return the nearest source hit (front or backface) so
// classification matches the naive traversal exactly.
function bkCastBVH(tris, bvh, origin, dir, maxT) {
  if (bvh === null || bvh === undefined) return null;
  const ox = origin[0], oy = origin[1], oz = origin[2];
  const dx = dir[0], dy = dir[1], dz = dir[2];
  let best = null;
  let bestKey = 0;
  const stack = bkBvhStack;
  stack.length = 0;
  stack.push(bvh);
  while (stack.length > 0) {
    const node = stack.pop();
    const limit = best !== null ? best.t + BK_RAY_TIE_EPS + 1e-9 : maxT + 2e-9;
    if (bkBoxEntryNode(node, ox, oy, oz, dx, dy, dz, limit) === Infinity) continue;
    if (node.leaf) {
      const list = node.indices;
      for (let k = 0; k < list.length; k++) {
        const idx = list[k];
        const hit = bkRayTriangle(origin, dir, tris[idx]);
        if (!hit || hit.t > maxT + 1e-9) continue;
        if (bkHitBetter(hit.t, idx, best ? best.t : null, bestKey)) {
          best = { t: hit.t, u: hit.u, v: hit.v, index: idx };
          bestKey = idx;
        }
      }
    } else {
      const lEntry = bkBoxEntryNode(node.left, ox, oy, oz, dx, dy, dz, limit);
      const rEntry = bkBoxEntryNode(node.right, ox, oy, oz, dx, dy, dz, limit);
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
  return best;
}

function bkProjectPixel(uvReport, tr, i, j, ctx) {
  const resolution = uvReport.resolution;
  const pu = (i + 0.5) / resolution, pv = (j + 0.5) / resolution;
  const u0 = tr.u0, v0 = tr.v0uv, u1 = tr.u1, v1 = tr.v1uv, u2 = tr.u2, v2 = tr.v2uv;
  const denom = (v1 - v2) * (u0 - u2) + (u2 - u1) * (v0 - v2);
  const gid = uvReport.coveragePlan.triGroup[tr.ti];
  const group = gid >= 0 ? uvReport.coveragePlan.groups[gid] : null;
  const base = {
    pixel: [i, j], target_uv: [bkClean(pu), bkClean(pv)],
    island: group ? group.island : null, slot: group ? group.slot : null,
    face: tr.poly, triangle: tr.ti
  };
  if (Math.abs(denom) <= 1e-20) {
    return { category: "invalid_target_barycentric", base: base, neighbor_risk: null };
  }
  const w0 = ((v1 - v2) * (pu - u2) + (u2 - u1) * (pv - v2)) / denom;
  const w1 = ((v2 - v0) * (pu - u2) + (u0 - u2) * (pv - v2)) / denom;
  const w2 = 1 - w0 - w1;
  const P = bkVComb3(w0, tr.p0, w1, tr.p1, w2, tr.p2);
  let N = bkVNorm(bkVComb3(w0, tr.n0, w1, tr.n1, w2, tr.n2));
  if (bkVLen(N) < 0.5) {
    N = bkVNorm(bkVCross(bkVSub(tr.p1, tr.p0), bkVSub(tr.p2, tr.p0)));
  }
  const O = bkVAddScaled(P, N, ctx.cageExtrusion);
  const D = bkVScale(N, -1);
  const maxD = ctx.maxRayDistance;
  let bestSource = null;
  let bestSourceKey = 0;
  if (ctx.sourceBvh !== null && ctx.sourceBvh !== undefined) {
    const bvhHit = bkCastBVH(ctx.sourceTriangles, ctx.sourceBvh, O, D, maxD);
    if (bvhHit !== null) {
      bestSource = { t: bvhHit.t, u: bvhHit.u, v: bvhHit.v, tri: ctx.sourceTriangles[bvhHit.index] };
      bestSourceKey = bvhHit.index;
    }
  } else {
    for (let st = 0; st < ctx.sourceTriangles.length; st++) {
      const tri = ctx.sourceTriangles[st];
      const hit = bkRayTriangle(O, D, tri);
      if (!hit || hit.t > maxD + 1e-9) continue;
      if (bkHitBetter(hit.t, st, bestSource ? bestSource.t : null, bestSourceKey)) {
        bestSource = { t: hit.t, u: hit.u, v: hit.v, tri: tri };
        bestSourceKey = st;
      }
    }
  }
  let bestNeighbor = null;
  let bestNeighborKey = 0;
  if (ctx.neighborBvh !== null && ctx.neighborBvh !== undefined) {
    const bvhNeighbor = bkCastBVH(ctx.neighborTris, ctx.neighborBvh, O, D, maxD);
    if (bvhNeighbor !== null) {
      const item = ctx.neighborTriangles[bvhNeighbor.index];
      bestNeighbor = { t: bvhNeighbor.t, u: bvhNeighbor.u, v: bvhNeighbor.v, tri: item.tri, item: item };
      bestNeighborKey = bvhNeighbor.index;
    }
  } else {
    for (let nt = 0; nt < ctx.neighborTriangles.length; nt++) {
      const item = ctx.neighborTriangles[nt];
      const hit = bkRayTriangle(O, D, item.tri);
      if (!hit || hit.t > maxD + 1e-9) continue;
      if (bkHitBetter(hit.t, nt, bestNeighbor ? bestNeighbor.t : null, bestNeighborKey)) {
        bestNeighbor = { t: hit.t, u: hit.u, v: hit.v, tri: item.tri, item: item };
        bestNeighborKey = nt;
      }
    }
  }
  let neighborRisk = null;
  if (bestNeighbor !== null && (bestSource === null || bestNeighbor.t < bestSource.t - BK_NEIGHBOR_RISK_EPS)) {
    neighborRisk = {
      risk: true,
      neighbor_part: bestNeighbor.item.part,
      neighbor_object: bestNeighbor.item.object,
      neighbor_triangle: bestNeighbor.tri.triangle,
      neighbor_hit_distance: bkClean(bestNeighbor.t),
      source_hit_distance: bestSource ? bkClean(bestSource.t) : null
    };
  }
  if (bestSource === null) {
    return {
      category: "empty_ray", base: base,
      origin: O, direction: D, max_ray_distance: maxD,
      target_world_point: P, target_ray_normal: N,
      neighbor_risk: neighborRisk
    };
  }
  const src = bestSource.tri;
  const facingDot = bVVDot(src.ng, D);
  const hitPoint = bkVAdd(src.p0, bkVAdd(bkVScale(bkVSub(src.p1, src.p0), bestSource.u), bkVScale(bkVSub(src.p2, src.p0), bestSource.v)));
  const wS0 = 1 - bestSource.u - bestSource.v;
  const shading = bkVNorm(bkVComb3(wS0, src.n0, bestSource.u, src.n1, bestSource.v, src.n2));
  if (facingDot >= 0) {
    return {
      category: "source_backface_hit", base: base,
      origin: O, direction: D, max_ray_distance: maxD,
      hit_distance: bestSource.t,
      source_triangle: src.triangle,
      source_geometric_normal: src.ng,
      ray_direction: D,
      facing_dot: facingDot,
      target_world_point: P, target_ray_normal: N,
      neighbor_risk: neighborRisk
    };
  }
  const basis = bkComputeTangentBasis(tr);
  if (!basis) {
    return {
      category: "invalid_target_tangent_basis", base: base,
      hit_distance: bestSource.t,
      neighbor_risk: neighborRisk
    };
  }
  const ntWorld = [bVVDot(shading, basis.tangent), bVVDot(shading, basis.bitangent), bVVDot(shading, basis.normal)];
  const ntNorm = bkVNorm(ntWorld);
  const encoded = bkEncodeNormal(ntNorm, ctx.greenChannel);
  return {
    category: "valid_source_hit", base: base,
    origin: O, direction: D, max_ray_distance: maxD,
    hit_distance: bestSource.t,
    hit_point: hitPoint,
    source_triangle: src.triangle,
    source_shading_normal_world: shading,
    target_world_point: P, target_ray_normal: N,
    tangent_basis: {
      tangent: basis.tangent, bitangent: basis.bitangent, normal: basis.normal,
      handedness: basis.handedness
    },
    tangent_normal: ntNorm,
    encoded: encoded,
    neighbor_risk: neighborRisk
  };
}

function bkIsTransmitHit(linear, pixelIndex) {
  if (!linear) return false;
  const o = pixelIndex * 4;
  return Math.abs(linear[o] - BK_TRANSMIT_COLOR[0]) <= BK_TRANSMIT_TOLERANCE &&
    Math.abs(linear[o + 1] - BK_TRANSMIT_COLOR[1]) <= BK_TRANSMIT_TOLERANCE &&
    Math.abs(linear[o + 2] - BK_TRANSMIT_COLOR[2]) <= BK_TRANSMIT_TOLERANCE;
}

function bkAuditProjection(uvReport, sourceWorld, neighborWorld, p, actualInput) {
  const resolution = uvReport.resolution;
  const pixelCount = resolution * resolution;
  const strictExpected = uvReport.report.coverage.totals.strict_center_pixels;
  const predData = {
    strictPixels: new Int32Array(strictExpected),
    strictCount: 0,
    predValid: new Uint8Array(pixelCount),
    predEncoded: new Float32Array(pixelCount * 3)
  };
  const groups = uvReport.coveragePlan.groups;
  const groupRows = [];
  for (let gi = 0; gi < groups.length; gi++) {
    groupRows.push({
      island: groups[gi].island, slot: groups[gi].slot,
      total_rays: 0, valid_source_hits: 0, empty_rays: 0,
      source_backface_hits: 0, invalid_predictions: 0,
      neighbor_risk_rays: 0,
      actual_hits: 0, actual_misses: 0, actual_mismatch_count: 0
    });
  }
  const totals = {
    total_rays: 0, valid_source_hits: 0, empty_rays: 0,
    source_backface_hits: 0, invalid_predictions: 0
  };
  const examples = {
    empty_rays: [], source_backface_hits: [], invalid_predictions: [],
    neighbor_risks: [], actual_mismatches: []
  };
  const neighborRiskCounts = {
    total_rays: 0, rays_with_risk: 0
  };
  const actualTotals = {
    criterion: "linear RGB at strict center is within tolerance of the constant transmission color; alpha is not used",
    constant_linear: [BK_TRANSMIT_COLOR[0], BK_TRANSMIT_COLOR[1], BK_TRANSMIT_COLOR[2]],
    tolerance: BK_TRANSMIT_TOLERANCE,
    strict_interior_expected: strictExpected,
    strict_interior_actual_hits: 0,
    strict_interior_actual_misses: 0,
    strict_interior_actual_hits_matching_predicted_valid: 0,
    mismatch_count: 0,
    selected_objects: actualInput.selected_objects.slice(),
    operator_error: actualInput.operator_error,
    operator_cage_extrusion: actualInput.operator_cage_extrusion,
    operator_max_ray_distance: actualInput.max_ray_distance_world_bu
  };
  let sourceBvh = null;
  let neighborBvh = null;
  const neighborTris = [];
  if (p.projection_engine === "bvh") {
    sourceBvh = bkBuildBVH(sourceWorld.triangles);
    for (let ni = 0; ni < neighborWorld.triangles.length; ni++) neighborTris.push(neighborWorld.triangles[ni].tri);
    neighborBvh = bkBuildBVH(neighborTris);
  }
  const ctx = {
    cageExtrusion: actualInput.cage_extrusion_world_bu,
    maxRayDistance: actualInput.max_ray_distance_world_bu,
    greenChannel: p.green_channel,
    sourceTriangles: sourceWorld.triangles,
    neighborTriangles: neighborWorld.triangles,
    neighborTris: neighborTris,
    sourceBvh: sourceBvh,
    neighborBvh: neighborBvh
  };
  let digestA = 7;
  let digestB = 13;
  function bkDigestMix(value) {
    const x = value | 0;
    digestA = ((digestA * 31) + x) | 0;
    digestB = ((digestB * 37) ^ x) | 0;
  }
  function bkDigestDistance(value) {
    const q = Math.round(value * 1e9);
    bkDigestMix(q | 0);
    bkDigestMix((q / 4294967296) | 0);
  }
  function bkDigestString(text) {
    let h = 0;
    for (let i = 0; i < text.length; i++) h = (h * 131 + text.charCodeAt(i)) | 0;
    return h;
  }
  for (let ti = 0; ti < uvReport.tris.length; ti++) {
    const tr = uvReport.tris[ti];
    if (!tr) continue;
    const gid = uvReport.coveragePlan.triGroup[ti];
    if (gid < 0) continue;
    const gRow = groupRows[gid];
    const minJ = Math.max(0, Math.floor(tr.minV * resolution - 0.5) - 1);
    const maxJ = Math.min(resolution - 1, Math.ceil(tr.maxV * resolution - 0.5) + 1);
    for (let j = minJ; j <= maxJ; j++) {
      const range = bkTriangleExactRowRange(tr, j, resolution, uvReport.scale);
      if (!range) continue;
      for (let i = range[0]; i <= range[1]; i++) {
        const idx = j * resolution + i;
        if (predData.strictCount < predData.strictPixels.length) predData.strictPixels[predData.strictCount++] = idx;
        const res = bkProjectPixel(uvReport, tr, i, j, ctx);
        const cat = res.category;
        totals.total_rays++;
        gRow.total_rays++;
        if (res.neighbor_risk && res.neighbor_risk.risk) {
          neighborRiskCounts.rays_with_risk++;
          gRow.neighbor_risk_rays++;
          if (examples.neighbor_risks.length < BK_MAX_PROJECTION_SAMPLES) {
            examples.neighbor_risks.push({
              base: res.base,
              neighbor_part: res.neighbor_risk.neighbor_part,
              neighbor_object: res.neighbor_risk.neighbor_object,
              neighbor_triangle: res.neighbor_risk.neighbor_triangle,
              neighbor_hit_distance: res.neighbor_risk.neighbor_hit_distance,
              source_hit_distance: res.neighbor_risk.source_hit_distance
            });
          }
        }
        if (cat === "valid_source_hit") {
          totals.valid_source_hits++;
          gRow.valid_source_hits++;
          predData.predValid[idx] = 1;
          const eo = idx * 3;
          predData.predEncoded[eo] = res.encoded[0];
          predData.predEncoded[eo + 1] = res.encoded[1];
          predData.predEncoded[eo + 2] = res.encoded[2];
        } else if (cat === "empty_ray") {
          totals.empty_rays++;
          gRow.empty_rays++;
          if (examples.empty_rays.length < BK_MAX_PROJECTION_SAMPLES) examples.empty_rays.push(res);
        } else if (cat === "source_backface_hit") {
          totals.source_backface_hits++;
          gRow.source_backface_hits++;
          if (examples.source_backface_hits.length < BK_MAX_PROJECTION_SAMPLES) examples.source_backface_hits.push(res);
        } else {
          totals.invalid_predictions++;
          gRow.invalid_predictions++;
          if (examples.invalid_predictions.length < BK_MAX_PROJECTION_SAMPLES) examples.invalid_predictions.push(res);
        }
        const predictedValid = cat === "valid_source_hit";
        let catCode = 4;
        if (cat === "valid_source_hit") catCode = 1;
        else if (cat === "source_backface_hit") catCode = 2;
        else if (cat === "empty_ray") catCode = 3;
        bkDigestMix(catCode);
        bkDigestMix(res.source_triangle === undefined ? -1 : res.source_triangle);
        bkDigestDistance(res.hit_distance === undefined ? 0 : res.hit_distance);
        if (res.encoded) {
          bkDigestMix(Math.round(res.encoded[0] * 1e6));
          bkDigestMix(Math.round(res.encoded[1] * 1e6));
          bkDigestMix(Math.round(res.encoded[2] * 1e6));
        } else {
          bkDigestMix(0); bkDigestMix(0); bkDigestMix(0);
        }
        const hasRisk = res.neighbor_risk && res.neighbor_risk.risk ? 1 : 0;
        bkDigestMix(hasRisk);
        if (hasRisk) {
          bkDigestMix(bkDigestString(String(res.neighbor_risk.neighbor_part || "")));
          bkDigestMix(res.neighbor_risk.neighbor_triangle);
          bkDigestDistance(res.neighbor_risk.neighbor_hit_distance);
        } else {
          bkDigestMix(0); bkDigestMix(0); bkDigestMix(0); bkDigestMix(0);
        }
        const actualHit = bkIsTransmitHit(actualInput.linear, idx);
        if (actualHit) {
          actualTotals.strict_interior_actual_hits++;
          gRow.actual_hits++;
        } else {
          actualTotals.strict_interior_actual_misses++;
          gRow.actual_misses++;
        }
        if (actualHit === predictedValid) {
          if (actualHit) actualTotals.strict_interior_actual_hits_matching_predicted_valid++;
        } else {
          actualTotals.mismatch_count++;
          gRow.actual_mismatch_count++;
          if (examples.actual_mismatches.length < BK_MAX_PROJECTION_SAMPLES) {
            const o = idx * 4;
            examples.actual_mismatches.push({
              base: res.base,
              predicted_category: cat,
              predicted_valid_source_hit: predictedValid,
              actual_transmission_hit: actualHit,
              actual_rgb: actualInput.linear ? [actualInput.linear[o], actualInput.linear[o + 1], actualInput.linear[o + 2]] : null
            });
          }
        }
      }
    }
  }
  neighborRiskCounts.total_rays = totals.total_rays;
  const rayPassed = totals.total_rays > 0 &&
    totals.valid_source_hits === totals.total_rays &&
    totals.empty_rays === 0 &&
    totals.source_backface_hits === 0 &&
    totals.invalid_predictions === 0 &&
    totals.total_rays === strictExpected;
  const actualPassed = actualTotals.operator_error === null &&
    actualTotals.strict_interior_actual_hits === strictExpected &&
    actualTotals.strict_interior_actual_misses === 0 &&
    actualTotals.mismatch_count === 0 &&
    actualTotals.strict_interior_actual_hits_matching_predicted_valid === totals.valid_source_hits;
  return {
    report: {
      engine: p.projection_engine,
      bvh: {
        source_triangles: sourceWorld.triangles.length,
        neighbor_triangles: neighborWorld.triangles.length,
        leaf_size: BK_BVH_LEAF_SIZE,
        orientation_rule: "nearest any-hit only; front/back classification happens after the cast; no validation-style opposite-face filtering or skipping",
        world_distance_preserved: true,
        ray_length_units: "world Blender units (BU)"
      },
      binding: {
        target_part: p.part,
        source_part: p.source_part,
        scene_unit_system: actualInput.scene_units.system,
        scene_unit_scale_length: actualInput.scene_units.scale_length,
        scene_meters_per_bu: actualInput.scene_units.meters_per_bu,
        scene_unit_convention: actualInput.scene_units.convention,
        cage_extrusion_m: p.cage_extrusion,
        cage_extrusion_world_bu: actualInput.cage_extrusion_world_bu,
        max_ray_distance_m: p.max_ray_distance,
        max_ray_distance_world_bu: actualInput.max_ray_distance_world_bu,
        target_effective_world_uniform_scale: actualInput.target_world_scale,
        operator_cage_extrusion: actualInput.operator_cage_extrusion,
        operator_max_ray_distance: actualInput.max_ray_distance_world_bu,
        cage_range_units: "inputs are metres; METRIC scene scale_length converts metres to world BU (world_bu = m / scene_meters_per_bu); operator cage_extrusion = world BU / target effective world uniform scale (target local BU); operator max_ray_distance = world BU"
      },
      ray_length_units: "world Blender units (BU); ray origin, hit_distance, max_ray_distance examples and neighbor risk distances are BU",
      input_length_units: "metres for cage_extrusion and max_ray_distance params",
      ray_model: "origin = flat-shaded evaluated target surface point + target geometric face normal * cage_extrusion_world_bu; direction = -target geometric face normal; positive max_ray_distance_world_bu is measured from origin; prediction, BVH and nearest-hit distances are in world Blender units (BU) after metres / scene_meters_per_bu conversion; source prediction considers only the bound source; every other evaluated scene MESH is evaluated separately as unselected neighbor risk; the target low mesh is excluded",
      audit_scope: "every strict interior target pixel center of every target UV triangle (not a sample); target occupancy alpha and normal-bake alpha are never used as source-hit evidence",
      ray_prediction: {
        counts: totals,
        passed: rayPassed,
        groups: groupRows,
        source_triangles: sourceWorld.triangles.length,
        prediction_digest: {
          engine: p.projection_engine,
          rays: totals.total_rays,
          hash_a: digestA,
          hash_b: digestB,
          fields: "category, source_triangle, hit_distance*1e9, encoded normal*1e6, neighbor risk flag/part/triangle/distance*1e9"
        },
        examples: {
          empty_rays: examples.empty_rays,
          source_backface_hits: examples.source_backface_hits,
          invalid_predictions: examples.invalid_predictions
        },
        examples_capped_per_category: BK_MAX_PROJECTION_SAMPLES
      },
      unselected_neighbor_risk: {
        risk_only: true,
        neighbors_selected: false,
        note: "other scene meshes are not selected in the Cycles transmission or normal bakes; this risk is reported independently and is not treated as an actual hit",
        selected_objects: actualInput.selected_objects.slice(),
        counts: neighborRiskCounts,
        neighbor_objects: neighborWorld.objects,
        neighbor_triangles: neighborWorld.triangles.length,
        examples: examples.neighbor_risks,
        examples_capped: BK_MAX_PROJECTION_SAMPLES
      },
      actual_hit_transmission: {
        source_selected_set: actualInput.selected_objects.slice(),
        neighbors_selected: false,
        selected_set_matches_normal_bake: null,
        ...actualTotals,
        passed: actualPassed,
        examples: examples.actual_mismatches,
        examples_capped: BK_MAX_PROJECTION_SAMPLES
      },
      alpha_evidence: {
        used_for_source_hits: false,
        note: "unexpanded occupancy alpha measures target UV occupancy only; actual source hits come from the constant-color transmission pass and never from alpha"
      }
    },
    predData: predData,
    rayPredictionPassed: rayPassed,
    actualHitsPassed: actualPassed
  };
}

function bkOutputDirname(path) {
  const s = String(path);
  const slash = s.lastIndexOf("/");
  if (slash < 0) return ".";
  if (slash === 0) return "/";
  return s.slice(0, slash);
}

function bkValidateNewOutput(outputPath, phase) {
  let outStat = null;
  try {
    outStat = fs.stat(outputPath);
  } catch (err) {
    if (!(err && err.code === "NOT_FOUND")) {
      throw bkFail("OUTPUT_UNCHECKABLE",
        "cannot inspect output path '" + outputPath + "': " + String(err && err.message ? err.message : err),
        "Pass a script fs root that covers the new output path and its existing parent directory",
        { output: outputPath, phase: phase, reason: "stat_error",
          error_code: err && err.code ? err.code : null,
          error: String(err && err.message ? err.message : err) });
    }
    outStat = null;
  }
  if (outStat) {
    if (String(outStat.kind) !== "file") {
      throw bkFail("OUTPUT_INVALID",
        "output path exists but is not a regular file: " + outputPath,
        "Use a new external .png file path", { output: outputPath, phase: phase, stat: outStat });
    }
    throw bkFail("OUTPUT_EXISTS", "output PNG already exists: " + outputPath,
      "Use a new external PNG path in a new output directory; failures never overwrite an existing PNG",
      { output: outputPath, phase: phase });
  }
  const parent = bkOutputDirname(outputPath);
  let parentStat = null;
  try {
    parentStat = fs.stat(parent);
  } catch (err) {
    throw bkFail("OUTPUT_UNCHECKABLE",
      "cannot inspect output directory '" + parent + "': " + String(err && err.message ? err.message : err),
      "Create the parent directory inside the script fs root before baking; output existence must be checkable",
      { output: outputPath, parent: parent, phase: phase, reason: "parent_stat_error",
        error_code: err && err.code ? err.code : null,
        error: String(err && err.message ? err.message : err) });
  }
  if (!parentStat || String(parentStat.kind) !== "dir") {
    throw bkFail("OUTPUT_UNCHECKABLE",
      "output parent is not an inspectable directory: " + parent,
      "Create the parent directory inside the script fs root before baking",
      { output: outputPath, parent: parent, phase: phase, reason: "parent_not_directory", stat: parentStat });
  }
  return {
    output: outputPath, parent: String(parentStat.path || parent), checked: true, exists: false, phase: phase
  };
}

function bkSelectedNames() {
  const names = [];
  for (const ob of C.scene.objects) {
    try { if (ob.select_get()) names.push(ob.name); } catch (err) {}
  }
  names.sort();
  return names;
}

function bkCollectNeighborTriangles(target, source) {
  const objects = [];
  const triangles = [];
  const dg = C.evaluated_depsgraph_get();
  for (const ob of C.scene.objects) {
    if (ob.type !== "MESH" || ob === target || ob === source) continue;
    const evalOb = ob.evaluated_get(dg);
    const evalMe = evalOb ? evalOb.data : null;
    if (!evalMe || evalMe.loops.length === 0) continue;
    const id = bkIdValue(ob["bk_id"]);
    const part = typeof id === "string" && id.length > 0 ? id : ob.name;
    const info = {
      id: typeof id === "string" ? id : null,
      name: ob.name,
      role: "neighbor",
      evaluated: true
    };
    objects.push(info);
    const world = bkReadWorldMeshTriangles({
      evalOb: evalOb, evalMe: evalMe, baseMe: evalMe,
      matrixWorld: bkMatrixWorldArray(evalOb)
    }, part, "neighbor", false);
    for (let i = 0; i < world.triangles.length; i++) {
      triangles.push({ tri: world.triangles[i], part: part, object: ob.name });
    }
  }
  return { objects: objects, triangles: triangles };
}

function bkVerifyAllStrictNormals(uvReport, predData, p, linearPixels) {
  const strictExpected = uvReport.report.coverage.totals.strict_center_pixels;
  let checked = 0;
  let matched = 0;
  let mismatches = 0;
  let maxErr = 0;
  const examples = [];
  for (let k = 0; k < predData.strictCount; k++) {
    const idx = predData.strictPixels[k];
    checked++;
    if (!predData.predValid[idx]) {
      mismatches++;
      if (examples.length < BK_MAX_MISSING_SAMPLES) {
        examples.push({ pixel: [idx % uvReport.resolution, Math.floor(idx / uvReport.resolution)], reason: "no_valid_prediction" });
      }
      continue;
    }
    const eo = idx * 3;
    const expected = [predData.predEncoded[eo], predData.predEncoded[eo + 1], predData.predEncoded[eo + 2]];
    const o = idx * 4;
    const baked = [linearPixels[o], linearPixels[o + 1], linearPixels[o + 2]];
    const err = Math.max(
      Math.abs(baked[0] - expected[0]),
      Math.abs(baked[1] - expected[1]),
      Math.abs(baked[2] - expected[2])
    );
    if (err > maxErr) maxErr = err;
    if (err <= BK_NORMAL_TOLERANCE) {
      matched++;
    } else {
      mismatches++;
      if (examples.length < BK_MAX_MISSING_SAMPLES) {
        examples.push({
          pixel: [idx % uvReport.resolution, Math.floor(idx / uvReport.resolution)],
          expected_encoded: expected,
          baked_rgb: baked,
          max_channel_error: err
        });
      }
    }
  }
  return {
    scope: "all strict interior target pixel centers, not per-group verification samples",
    tolerance: BK_NORMAL_TOLERANCE,
    strict_interior_expected: strictExpected,
    strict_interior_checked: checked,
    matched_count: matched,
    mismatch_count: mismatches,
    max_abs_channel_error: bkClean(maxErr),
    passed: checked === strictExpected && checked > 0 && mismatches === 0 && maxErr <= BK_NORMAL_TOLERANCE,
    examples: examples,
    examples_capped: BK_MAX_MISSING_SAMPLES,
    decoded_within_script: false,
    external_png_decode_required: true
  };
}

function bkCollectStrictCenters(uvReport) {
  const resolution = uvReport.resolution;
  const strictMask = new Uint8Array(resolution * resolution);
  const strictPixels = [];
  for (let ti = 0; ti < uvReport.tris.length; ti++) {
    const tr = uvReport.tris[ti];
    if (!tr) continue;
    const gid = uvReport.coveragePlan.triGroup[ti];
    if (gid < 0) continue;
    const minJ = Math.max(0, Math.floor(tr.minV * resolution - 0.5) - 1);
    const maxJ = Math.min(resolution - 1, Math.ceil(tr.maxV * resolution - 0.5) + 1);
    for (let j = minJ; j <= maxJ; j++) {
      const range = bkTriangleExactRowRange(tr, j, resolution, uvReport.scale);
      if (!range) continue;
      for (let i = range[0]; i <= range[1]; i++) {
        const idx = j * resolution + i;
        if (strictMask[idx] === 0) {
          strictMask[idx] = 1;
          strictPixels.push(idx);
        }
      }
    }
  }
  return { mask: strictMask, pixels: strictPixels };
}

function bkVerifyStrictAo(uvReport, linearPixels, strictCenters) {
  const resolution = uvReport.resolution;
  const strictExpected = uvReport.report.coverage.totals.strict_center_pixels;
  let checked = 0;
  let finiteCount = 0;
  let inRangeCount = 0;
  let channelConsistentCount = 0;
  let mismatches = 0;
  let minValue = Infinity;
  let maxValue = -Infinity;
  let sum = 0;
  const examples = [];
  for (let k = 0; k < strictCenters.pixels.length; k++) {
    const idx = strictCenters.pixels[k];
    checked++;
    const o = idx * 4;
    const r = linearPixels[o];
    const g = linearPixels[o + 1];
    const b = linearPixels[o + 2];
    const a = linearPixels[o + 3];
    const finite = bkIsFiniteNumber(r) && bkIsFiniteNumber(g) && bkIsFiniteNumber(b) && bkIsFiniteNumber(a);
    if (finite) finiteCount++;
    const inRange = finite &&
      r >= -BK_AO_RANGE_TOLERANCE && r <= 1 + BK_AO_RANGE_TOLERANCE &&
      g >= -BK_AO_RANGE_TOLERANCE && g <= 1 + BK_AO_RANGE_TOLERANCE &&
      b >= -BK_AO_RANGE_TOLERANCE && b <= 1 + BK_AO_RANGE_TOLERANCE;
    if (inRange) inRangeCount++;
    const spread = finite ? Math.max(Math.abs(r - g), Math.abs(r - b), Math.abs(g - b)) : Infinity;
    const channelConsistent = finite && spread <= BK_AO_CHANNEL_TOLERANCE;
    if (channelConsistent) channelConsistentCount++;
    if (finite) {
      const v = Math.min(1, Math.max(0, r));
      if (v < minValue) minValue = v;
      if (v > maxValue) maxValue = v;
      sum += v;
    }
    if (!finite || !inRange || !channelConsistent) {
      mismatches++;
      if (examples.length < BK_MAX_MISSING_SAMPLES) {
        examples.push({
          pixel: [idx % resolution, Math.floor(idx / resolution)],
          baked_rgba: [r, g, b, a],
          finite: finite, in_range: inRange, channel_spread: spread
        });
      }
    }
  }
  const mean = checked > 0 && finiteCount > 0 ? sum / finiteCount : null;
  return {
    scope: "all strict interior target pixel centers (full count, not verification points)",
    strict_interior_expected: strictExpected,
    strict_interior_checked: checked,
    finite_count: finiteCount,
    in_range_count: inRangeCount,
    channel_consistent_count: channelConsistentCount,
    mismatch_count: mismatches,
    range_tolerance: BK_AO_RANGE_TOLERANCE,
    channel_tolerance: BK_AO_CHANNEL_TOLERANCE,
    linear_min: finiteCount > 0 ? bkClean(minValue) : null,
    linear_max: finiteCount > 0 ? bkClean(maxValue) : null,
    linear_mean: mean === null ? null : bkClean(mean),
    examples: examples,
    examples_capped: BK_MAX_MISSING_SAMPLES,
    passed: checked === strictExpected && checked > 0 && mismatches === 0,
    decoded_within_script: false,
    external_png_decode_required: true
  };
}

async function bkRunAo(rawParams) {
  const p = bkResolveAoParams(rawParams);
  const sceneUnits = bkSceneUnitInfo();
  const distanceWorldBu = p.distance / sceneUnits.meters_per_bu;
  if (!bkIsFiniteNumber(distanceWorldBu) || distanceWorldBu <= 0) {
    throw bkFailAo("INVALID_OPTION", "distance in metres could not be converted to a valid world BU length",
      "Use a METRIC scene with finite positive scale_length and a finite positive distance",
      { distance_m: p.distance, scene_units: sceneUnits });
  }
  const target = bkResolvePart(p.part, "target");
  const targetMe = target.data;
  if (!targetMe || targetMe.polygons.length === 0 || targetMe.loops.length === 0) {
    throw bkFailAo("EMPTY_MESH", "target part '" + p.part + "' has no faces or loops",
      "Choose a target MESH part with faces", { role: "target", part: p.part });
  }
  const targetModifiers = bkValidateModifiers(target, p.part, "target");
  const targetShapeKeys = bkValidateNoShapeKeys(target, p.part, "target");
  const targetShading = bkValidateShading(target, p.part, "target");
  const targetTransform = bkValidateTransform(target, p.part, "target");
  const targetEvalInfo = bkGetEvaluatedStaticMesh(target, p.part, "target");
  const targetWorldScale = Math.sqrt(
    targetEvalInfo.matrixWorld[0] * targetEvalInfo.matrixWorld[0] +
    targetEvalInfo.matrixWorld[1] * targetEvalInfo.matrixWorld[1] +
    targetEvalInfo.matrixWorld[2] * targetEvalInfo.matrixWorld[2]
  );
  if (!(targetWorldScale > 1e-12) || !bkIsFiniteNumber(targetWorldScale)) {
    throw bkFailAo("UNSUPPORTED_TRANSFORM", "target effective world uniform scale is invalid",
      "Use a uniform positive target world transform",
      { target_world_scale: targetWorldScale, transform: targetTransform });
  }
  const targetEvalMe = targetEvalInfo.evalMe;
  if (bkFindUvLayer(targetEvalMe, p.target_uv) < 0) {
    throw bkFailAo("UV_LAYER_NOT_FOUND",
      "target mesh '" + targetEvalMe.name + "' has no target UV layer '" + p.target_uv + "'",
      "Add or name the target UV layer before AO baking",
      { target_uv: p.target_uv, uv_layers: bkUvLayerNames(targetEvalMe) });
  }
  const uvReport = bkValidateTargetUv(targetEvalMe, p.target_uv, p.resolution, p.margin_px, targetEvalInfo.matrixWorld);
  const failures = [];
  if (!uvReport.report.checks.nondegenerate_geometry) failures.push({
    code: "GEOMETRY_DEGENERATE",
    message: uvReport.report.geometry.degenerate_3d.triangle_count + " degenerate 3D mesh-space triangle(s)",
    details: uvReport.report.geometry.degenerate_3d
  });
  if (uvReport.report.degenerate_uv > 0) failures.push({
    code: "UV_DEGENERATE",
    message: uvReport.report.degenerate_uv + " degenerate target UV triangle(s)",
    details: { faces: uvReport.report.degenerate_uv_faces }
  });
  if (uvReport.report.out_of_bounds.face_count > 0) failures.push({
    code: "UV_OUT_OF_BOUNDS",
    message: uvReport.report.out_of_bounds.face_count + " target UV face(s) leave [0,1]",
    details: uvReport.report.out_of_bounds
  });
  if (uvReport.report.overlap.pair_count > 0) failures.push({
    code: "UV_OVERLAP",
    message: uvReport.report.overlap.pair_count + " positive-area target UV triangle overlap pair(s)",
    details: uvReport.report.overlap
  });
  if (!uvReport.report.checks.margin_ok) failures.push({
    code: "UV_MARGIN_TOO_SMALL",
    message: "target UV minimum margin " + uvReport.report.margin.min_px + "px is below required " + p.margin_px + "px",
    details: uvReport.report.margin
  });
  if (!uvReport.report.checks.no_empty_islands) failures.push({
    code: "UV_EMPTY_ISLAND",
    message: uvReport.report.islands.empty_count + " target UV island(s) and " +
      uvReport.report.islands.empty_groups.length + " island/slot group(s) have no strict pixel center",
    details: {
      empty: uvReport.report.islands.empty,
      empty_groups: uvReport.report.islands.empty_groups,
      islands: uvReport.report.islands.count
    }
  });
  if (!uvReport.report.checks.complete) failures.push({
    code: "UV_CHECK_INCOMPLETE",
    message: "target UV/geometry validation did not complete",
    details: uvReport.report.checks
  });
  if (failures.length > 0) {
    const primary = failures[0];
    throw bkFailAo(primary.code, primary.message,
      "Repair the target geometry/UV layer before AO baking",
      {
        violations: failures,
        checks: uvReport.report.checks,
        uv: uvReport.report,
        target_uv: p.target_uv,
        modifiers: { target: targetModifiers },
        shape_keys: { target: targetShapeKeys },
        shading: { target: targetShading },
        static_evaluation: { target: targetEvalInfo.report }
      });
  }
  const outputPreflight = bkValidateNewOutput(p.output, "preflight");
  const targetUvIndex = bkFindUvLayer(targetEvalMe, p.target_uv);
  const strictCenters = bkCollectStrictCenters(uvReport);
  const created = { objects: [], meshes: [], materials: [], images: [], worlds: [] };
  let prevActive = null;
  let prevSelected = [];
  let prevEngine = null;
  let prevDevice = null;
  let prevSamples = null;
  let prevDenoise = null;
  let prevSeed = null;
  let prevAdaptive = null;
  let prevAnimatedSeed = null;
  let prevMode = null;
  let prevWorld = null;
  let prevAoDistance = null;
  let prevAoFactor = null;
  let visibility = [];
  try {
    prevActive = C.view_layer.objects.active;
    prevSelected = [];
    for (const ob of C.scene.objects) {
      try { if (ob.select_get()) prevSelected.push(ob); } catch (err) {}
    }
    prevEngine = C.scene.render.engine;
    prevDevice = C.scene.cycles.device;
    prevSamples = C.scene.cycles.samples;
    try { prevDenoise = C.scene.cycles.use_denoising; } catch (err) {}
    try { prevSeed = C.scene.cycles.seed; } catch (err) {}
    try { prevAdaptive = C.scene.cycles.use_adaptive_sampling; } catch (err) {}
    try { prevAnimatedSeed = C.scene.cycles.use_animated_seed; } catch (err) {}
    try { prevMode = C.object ? C.object.mode : null; } catch (err) {}
    prevWorld = C.scene.world || null;
    if (prevWorld) {
      try { prevAoDistance = prevWorld.light_settings.distance; } catch (err) {}
      try { prevAoFactor = prevWorld.light_settings.ao_factor; } catch (err) {}
    } else {
      const tempWorld = D.worlds.new("BK_AoTempWorld");
      created.worlds.push(tempWorld);
      C.scene.world = tempWorld;
    }
    try { C.scene.world.light_settings.distance = distanceWorldBu; } catch (err) {}
    try { C.scene.world.light_settings.ao_factor = 1.0; } catch (err) {}

    const tempMesh = targetEvalInfo.baseMe.copy();
    created.meshes.push(tempMesh);
    const maskImg = D.images.new("BK_AoOccupancyMask", p.resolution, p.resolution, { alpha: true, float_buffer: true });
    maskImg.colorspace_settings.name = "Non-Color";
    created.images.push(maskImg);
    const bakeImg = D.images.new("BK_AoLinear", p.resolution, p.resolution, { alpha: true, float_buffer: true });
    bakeImg.colorspace_settings.name = "Non-Color";
    created.images.push(bakeImg);
    const tempMat = D.materials.new("BK_AoTargetMat");
    tempMat.use_nodes = true;
    created.materials.push(tempMat);
    const nt = tempMat.node_tree;
    let outputNode = null;
    for (const node of nt.nodes) {
      if (node.bl_idname === "ShaderNodeOutputMaterial") { outputNode = node; break; }
    }
    if (!outputNode) outputNode = nt.nodes.new("ShaderNodeOutputMaterial");
    const emissionNode = nt.nodes.new("ShaderNodeEmission");
    emissionNode.inputs.get("Strength").default_value = 1.0;
    emissionNode.inputs.get("Color").default_value = [1, 1, 1, 1];
    const surfaceSocket = outputNode.inputs.get("Surface");
    for (const link of Array.from(surfaceSocket.links)) nt.links.remove(link);
    nt.links.new(emissionNode.outputs.get("Emission"), surfaceSocket);
    const tex = nt.nodes.new("ShaderNodeTexImage");
    tex.image = maskImg;
    for (const node of nt.nodes) {
      try { node.select = false; } catch (err) {}
    }
    try { tex.select = true; } catch (err) {}
    nt.nodes.active = tex;
    let maxSlot = 0;
    for (let pi = 0; pi < tempMesh.polygons.length; pi++) {
      const mi = tempMesh.polygons[pi].material_index;
      if (mi > maxSlot) maxSlot = mi;
    }
    while (tempMesh.materials.length <= maxSlot) tempMesh.materials.append(tempMat);
    for (let i = 0; i <= maxSlot; i++) tempMesh.materials[i] = tempMat;
    tempMesh.uv_layers.active_index = targetUvIndex;
    for (let i = 0; i < tempMesh.uv_layers.length; i++) {
      tempMesh.uv_layers[i].active_render = (i === targetUvIndex);
    }
    const tempObj = D.objects.new("BK_AoTargetTemp", tempMesh);
    tempObj.matrix_world = targetEvalInfo.evalOb.matrix_world;
    C.scene.collection.objects.link(tempObj);
    created.objects.push(tempObj);

    const hiddenObjects = [];
    for (const ob of C.scene.objects) {
      let hideRender = false;
      let hideViewport = false;
      try { hideRender = ob.hide_render === true; } catch (err) {}
      try { hideViewport = ob.hide_viewport === true; } catch (err) {}
      visibility.push({ ob: ob, hideRender: hideRender, hideViewport: hideViewport });
      if (ob !== tempObj) {
        hiddenObjects.push(ob.name);
        try { ob.hide_render = true; } catch (err) {
          throw bkFailAo("OCCLUDER_ISOLATION_FAILED",
            "could not hide scene object '" + ob.name + "' from AO rays",
            "Ensure all non-target scene objects can be hidden before self-bake AO");
        }
        try { ob.hide_viewport = true; } catch (err) {}
      } else {
        try { ob.hide_render = false; } catch (err) {}
        try { ob.hide_viewport = false; } catch (err) {}
      }
    }
    const visibleRenderObjects = [];
    for (const ob of C.scene.objects) {
      let hidden = false;
      try { hidden = ob.hide_render === true; } catch (err) {}
      if (!hidden) visibleRenderObjects.push(ob.name);
    }
    if (visibleRenderObjects.length !== 1 || visibleRenderObjects[0] !== tempObj.name) {
      throw bkFailAo("OCCLUDER_ISOLATION_FAILED",
        "AO bake must see only the temporary target copy, found visible objects: " + visibleRenderObjects.join(", "),
        "Isolate original target, temporary source copies and unrelated scene objects before AO bake",
        { visible_render_objects: visibleRenderObjects, expected: [tempObj.name] });
    }

    for (const ob of C.scene.objects) {
      try { ob.select_set(ob === tempObj); } catch (err) {}
    }
    C.view_layer.objects.active = tempObj;
    C.scene.render.engine = "CYCLES";
    C.scene.cycles.device = "CPU";
    C.scene.cycles.samples = 1;
    try { C.scene.cycles.use_denoising = false; } catch (err) {}
    try { C.scene.cycles.use_adaptive_sampling = false; } catch (err) {}
    if (prevMode && prevMode !== "OBJECT") {
      try { bpy.ops.object.mode_set({ mode: "OBJECT" }); } catch (err) {}
    }
    C.view_layer.update();

    let occupancyResult = null;
    try {
      occupancyResult = bpy.ops.object.bake({
        type: "EMIT", margin: 0, use_clear: true, target: "IMAGE_TEXTURES", use_selected_to_active: false
      });
    } catch (err) {
      throw bkFailAo("BAKE_FAILED",
        "Cycles CPU EMIT unexpanded occupancy bake threw: " + String(err && err.message ? err.message : err),
        "Check the temporary occupancy material graph and Cycles CPU availability",
        { phase: "unexpanded_occupancy_mask", error: String(err && err.message ? err.message : err) });
    }
    const occupancyResultList = Array.from(occupancyResult || []);
    if (occupancyResultList.indexOf("FINISHED") === -1) {
      throw bkFailAo("BAKE_FAILED",
        "Cycles CPU EMIT unexpanded occupancy bake did not return FINISHED (got " + bkFormatValue(occupancyResultList) + ")",
        "Check the temporary occupancy material graph and Cycles CPU availability",
        { operator_result: occupancyResultList, phase: "unexpanded_occupancy_mask" });
    }
    const hitLinear = new Float32Array(maskImg.pixels);
    const pixelCount = p.resolution * p.resolution;
    const hitMask = new Uint8Array(pixelCount);
    for (let i = 0; i < pixelCount; i++) hitMask[i] = hitLinear[4 * i + 3] > 0.5 ? 1 : 0;
    const coverageResult = bkVerifyBakeCoverage(uvReport, hitMask);
    uvReport.report.checks.coverage_ok = coverageResult.ok;
    if (!coverageResult.ok) {
      throw bkFailAo("BAKE_COVERAGE_FAILED",
        "unexpanded CPU EMIT occupancy hits do not match exact target geometric coverage",
        "Check target geometry/UV and inspect coverage.missing_examples/unexpected_hit_examples",
        {
          checks: coverageResult.report.checks,
          totals: coverageResult.report.totals,
          coverage: coverageResult.report,
          target_uv: uvReport.report
        });
    }

    C.scene.cycles.samples = p.samples;
    C.scene.cycles.seed = p.seed;
    try { C.scene.cycles.use_denoising = false; } catch (err) {}
    try { C.scene.cycles.use_adaptive_sampling = false; } catch (err) {}
    try { C.scene.cycles.use_animated_seed = false; } catch (err) {}
    C.scene.world.light_settings.distance = distanceWorldBu;
    try { C.scene.world.light_settings.ao_factor = 1.0; } catch (err) {}
    tex.image = bakeImg;
    for (const node of nt.nodes) {
      try { node.select = false; } catch (err) {}
    }
    try { tex.select = true; } catch (err) {}
    nt.nodes.active = tex;
    bakeImg.pixels.foreach_set(new Float32Array(pixelCount * 4));
    C.view_layer.update();

    const aoBaseParams = {
      type: "AO",
      margin: 0,
      use_clear: true,
      target: "IMAGE_TEXTURES",
      use_selected_to_active: false
    };
    let hitOperatorResult = null;
    try {
      hitOperatorResult = bpy.ops.object.bake(aoBaseParams);
    } catch (err) {
      throw bkFailAo("BAKE_FAILED",
        "Cycles CPU AO unexpanded bake threw: " + String(err && err.message ? err.message : err),
        "Check the isolated temporary target, Cycles CPU, world AO distance and sampling settings",
        { phase: "ao_unexpanded_bake", baku_flags: aoBaseParams, error: String(err && err.message ? err.message : err) });
    }
    const hitResultList = Array.from(hitOperatorResult || []);
    if (hitResultList.indexOf("FINISHED") === -1) {
      throw bkFailAo("BAKE_FAILED",
        "Cycles CPU AO unexpanded bake did not return FINISHED (got " + bkFormatValue(hitResultList) + ")",
        "Check the isolated temporary target and Cycles CPU availability",
        { operator_result: hitResultList, phase: "ao_unexpanded_bake", baku_flags: aoBaseParams });
    }
    let finalResultList = hitResultList;
    let finalParams = aoBaseParams;
    if (p.margin_px > 0) {
      finalParams = Object.assign({}, aoBaseParams, { margin: p.margin_px });
      let finalOperatorResult = null;
      try {
        finalOperatorResult = bpy.ops.object.bake(finalParams);
      } catch (err) {
        throw bkFailAo("BAKE_FAILED",
          "Cycles CPU AO dilated bake threw: " + String(err && err.message ? err.message : err),
          "Check the isolated temporary target, margin and Cycles CPU availability",
          { phase: "ao_margin_bake", margin_px: p.margin_px, baku_flags: finalParams, error: String(err && err.message ? err.message : err) });
      }
      finalResultList = Array.from(finalOperatorResult || []);
      if (finalResultList.indexOf("FINISHED") === -1) {
        throw bkFailAo("BAKE_FAILED",
          "Cycles CPU AO dilated bake did not return FINISHED (got " + bkFormatValue(finalResultList) + ")",
          "Check the isolated temporary target, margin and Cycles CPU availability",
          { operator_result: finalResultList, phase: "ao_margin_bake", margin_px: p.margin_px, baku_flags: finalParams });
      }
    }

    const linear = new Float32Array(bakeImg.pixels);
    const aoVerify = bkVerifyStrictAo(uvReport, linear, strictCenters);
    if (!aoVerify.passed) {
      throw bkFailAo("AO_NUMERIC_MISMATCH",
        "baked AO linear values are invalid or incomplete at strict interior centers",
        "Inspect details.ao_verification; AO acceptance uses linear RGB values over all strict centers, never occupancy alpha",
        { ao_verification: aoVerify, target_uv: uvReport.report });
    }
    const outputPostBake = bkValidateNewOutput(p.output, "post_bake");
    const encoded = new Float32Array(pixelCount * 4);
    const strictEncoding = {
      rule: "strict interior centers keep checked linear AO values even when final bake alpha <= 0.5; white background is only for non-strict pixels outside occupied coverage",
      checked_strict_centers: 0,
      alpha_below_opaque_centers: 0,
      encoded_recheck_mismatches: 0,
      examples: [],
      passed: false
    };
    for (let i = 0; i < pixelCount; i++) {
      const idx = 4 * i;
      const strict = strictCenters.mask[i] === 1;
      const rawValue = linear[idx];
      const clampedValue = bkIsFiniteNumber(rawValue) ? Math.min(1, Math.max(0, rawValue)) : 1.0;
      if (strict || linear[idx + 3] > 0.5) {
        encoded[idx] = clampedValue;
        encoded[idx + 1] = clampedValue;
        encoded[idx + 2] = clampedValue;
      } else {
        encoded[idx] = 1.0;
        encoded[idx + 1] = 1.0;
        encoded[idx + 2] = 1.0;
      }
      encoded[idx + 3] = 1.0;
      if (strict) {
        strictEncoding.checked_strict_centers++;
        if (linear[idx + 3] <= 0.5) strictEncoding.alpha_below_opaque_centers++;
        if (encoded[idx] !== clampedValue || encoded[idx + 1] !== clampedValue || encoded[idx + 2] !== clampedValue) {
          strictEncoding.encoded_recheck_mismatches++;
          if (strictEncoding.examples.length < BK_MAX_MISSING_SAMPLES) {
            strictEncoding.examples.push({
              pixel: [i % p.resolution, Math.floor(i / p.resolution)],
              encoded_rgb: [encoded[idx], encoded[idx + 1], encoded[idx + 2]],
              checked_linear_value: clampedValue,
              bake_alpha: linear[idx + 3]
            });
          }
        }
      }
    }
    strictEncoding.passed =
      strictEncoding.checked_strict_centers === uvReport.report.coverage.totals.strict_center_pixels &&
      strictEncoding.encoded_recheck_mismatches === 0;
    if (!strictEncoding.passed) {
      throw bkFailAo("AO_NUMERIC_MISMATCH",
        "final encoded buffer overwrote checked strict interior AO values",
        "Inspect strict_encoding; strict interior centers must keep checked linear AO RGB regardless of bake alpha",
        { strict_encoding: strictEncoding, ao_verification: aoVerify });
    }
    const outImg = D.images.new("BK_AoEncoded", p.resolution, p.resolution, { alpha: true });
    outImg.colorspace_settings.name = "Non-Color";
    outImg.pixels.foreach_set(encoded);
    created.images.push(outImg);
    const coverageTotals = uvReport.report.coverage.totals;
    const occlusionSet = {
      policy: "static self-bake of the target only",
      only_target_occludes: true,
      temporary_target_only: true,
      higher_low_source_used: false,
      unrelated_neighbors_used: false,
      original_target_isolated: true,
      all_other_scene_objects_isolated: true,
      visible_render_objects: visibleRenderObjects.slice(),
      baked_objects: [tempObj.name],
      selected_objects: bkSelectedNames(),
      isolated_object_count: hiddenObjects.length,
      isolated_objects: hiddenObjects.slice(0, 64),
      isolated_objects_truncated: hiddenObjects.length > 64,
      note: "the original target and every unrelated scene object are hidden from Cycles render rays during the AO bake"
    };
    const occupancy = {
      source: "unexpanded margin=0 CPU EMIT occupancy alpha > 0.5 (shared target coverage only)",
      used_for_ao_values: false,
      expected_pixels: coverageTotals.expected_pixels,
      actual_hit_pixels: coverageTotals.actual_hit_pixels,
      raw_alpha_hit_pixels: coverageTotals.raw_alpha_hit_pixels,
      boundary_hit_pixels: coverageTotals.boundary_hit_pixels,
      missing_hit_pixels: coverageTotals.missing_hit_pixels,
      strict_center_pixels: coverageTotals.strict_center_pixels,
      all_expected_cells_have_alpha: coverageTotals.actual_hit_pixels === coverageTotals.expected_pixels &&
        coverageTotals.missing_hit_pixels === 0
    };
    const sampling = {
      engine: "CYCLES",
      device: "CPU",
      bake_type: "AO",
      samples: p.samples,
      seed: p.seed,
      adaptive_sampling: false,
      denoising: false,
      animated_seed: false,
      ao_distance_m: p.distance,
      ao_distance_world_bu: bkClean(distanceWorldBu),
      ao_factor: 1.0,
      operator_parameters: aoBaseParams,
      final_operator_parameters: finalParams,
      restored_external_check_required: true
    };
    const reproducibility = {
      fixed_distance_m: p.distance,
      fixed_distance_world_bu: bkClean(distanceWorldBu),
      fixed_scene_meters_per_bu: sceneUnits.meters_per_bu,
      fixed_samples: p.samples,
      fixed_seed: p.seed,
      fixed_adaptive_sampling: false,
      fixed_denoising: false,
      linear_tolerance: BK_AO_REPRO_LINEAR_TOLERANCE,
      byte_tolerance: BK_AO_REPRO_BYTE_TOLERANCE,
      note: "same scene, params, samples, seed and Baku 0.7.5 CPU settings must reproduce decoded linear values within the reported tolerance"
    };
    const allOk =
      coverageResult.ok &&
      aoVerify.passed &&
      strictEncoding.passed &&
      uvReport.report.checks.nondegenerate_geometry &&
      uvReport.report.checks.complete &&
      uvReport.report.checks.no_degenerate_uv &&
      uvReport.report.checks.in_bounds &&
      uvReport.report.checks.no_overlap &&
      uvReport.report.checks.margin_ok &&
      uvReport.report.checks.no_empty_islands &&
      targetModifiers.length === 0 &&
      targetShapeKeys.count === 0 &&
      targetShading.supported;
    const result = {
      report: {
        static_evaluation: { target: targetEvalInfo.report },
        transform: { target: targetTransform },
        modifiers: { target: { count: targetModifiers.length, items: targetModifiers } },
        shape_keys: { target: targetShapeKeys },
        shading: { target: targetShading },
        target_effective_world_uniform_scale: targetWorldScale,
        target_uv: uvReport.report,
        ao: {
          mode: "static_self_bake",
          occlusion_set: occlusionSet,
          scene_units: sceneUnits,
          distance_m: p.distance,
          distance_world_bu: bkClean(distanceWorldBu),
          distance_units: "input distance is in metres; world BU = distance_m / scene_meters_per_bu (METRIC scale_length, otherwise factor 1); Cycles world.light_settings.distance receives world BU and target/parent scale does not change AO distance",
          sampling: sampling,
          encoding: {
            color_space: "Non-Color",
            transfer: "none (raw linear values; no sRGB transfer)",
            bit_depth: 8,
            channels: "RGBA",
            value: "scalar linear AO replicated to R,G,B and saved as round(255 * clamp(value, 0, 1))",
            alpha: "opaque 255",
            background: "white (1.0) outside strict interior centers and outside occupied bake coverage",
            strict_interior_priority: strictEncoding,
            clamp_linear_0_1: true
          },
          reproducibility: reproducibility,
          verification: aoVerify,
          occupancy: occupancy,
          alpha_evidence: {
            used_for_ao_values: false,
            note: "occupancy alpha is shared target coverage evidence only; AO acceptance uses linear RGB values over all strict interior centers and external region decoding"
          }
        },
        output: {
          path: p.output,
          width: p.resolution,
          height: p.resolution,
          bit_depth: 8,
          encoding: "noncolor",
          color_space: "Non-Color",
          transfer: "none",
          channels: "RGBA",
          alpha: "opaque",
          background: "white_1.0",
          clamp_policy: "clamp_linear_0_1",
          external_decode_required: true,
          decoded_within_script: false,
          output_check_preflight: outputPreflight,
          output_check_post_bake: outputPostBake
        },
        verification: {
          final_png: {
            decoded_within_script: false,
            external_decode_required: true,
            note: "ao.verification checks every strict center in the pre-save linear bake; decode the saved 8-bit Non-Color PNG independently and verify open face, concave corner and near/far controls with region statistics and same-shape scaling, never four points or alpha"
          },
          occluder_set: occlusionSet,
          sampling: sampling,
          reproducibility: reproducibility,
          scene_restore: {
            checked_within_script: false,
            external_snapshot_required: true
          },
          coverage: {
            geometric: "exact positive-area float32 target-UV pixel cells",
            actual_hits: "margin=0 CPU Cycles EMIT alpha > 0.5 shared target occupancy only; AO alpha ignored for AO values",
            dilation_excluded: true,
            all_covered_pixels_checked: true
          }
        },
        checks: {
          complete: true,
          modifiers_ok: targetModifiers.length === 0,
          shape_keys_ok: targetShapeKeys.count === 0,
          shading_ok: targetShading.supported,
          static_evaluation_ok: true,
          transform_ok: true,
          target_uv_complete: uvReport.report.checks.complete,
          nondegenerate_geometry: uvReport.report.checks.nondegenerate_geometry,
          no_degenerate_uv: uvReport.report.checks.no_degenerate_uv,
          in_bounds: uvReport.report.checks.in_bounds,
          no_overlap: uvReport.report.checks.no_overlap,
          margin_ok: uvReport.report.checks.margin_ok,
          no_empty_islands: uvReport.report.checks.no_empty_islands,
          coverage_complete: coverageResult.ok,
          coverage_expected_actual_match: uvReport.report.coverage.checks.expected_equals_actual,
          ao_values_valid: aoVerify.passed,
          ao_encoding_valid: strictEncoding.passed,
          strict_interior_expected: aoVerify.strict_interior_expected,
          strict_interior_checked: aoVerify.strict_interior_checked,
          all_ok: allOk
        }
      }
    };
    result.report.output.rgba8_bottom_up_fnv1a = bkPixelChecksum(encoded);
    const save = await ba.image.save({
      image: outImg.name,
      path: p.output,
      raw: true,
      bit_depth: 8
    });
    result.ok = true;
    result.changed = false;
    result.read_only = false;
    result.generator = BK_AO_GENERATOR;
    result.schema = BK_SCHEMA;
    result.operation = BK_AO_OP;
    result.params = p;
    result.units = "meters";
    result.axes = { up: "Z", width: "X", front: "-Y" };
    result.part = bkPartInfo(target, p.part);
    result.mesh = {
      name: targetMe.name,
      id: bkSimpleProp(targetMe, "bk_id"),
      vertices: targetMe.vertices.length,
      loops: targetMe.loops.length,
      faces: targetMe.polygons.length,
      triangles: uvReport.report.triangles,
      users_before: targetMe.users,
      users_after: targetMe.users
    };
    result.derived = {
      target_part: p.part,
      target_uv: p.target_uv,
      static_evaluation: { target: targetEvalInfo.report },
      modifiers: { target: targetModifiers },
      shape_keys: { target: targetShapeKeys },
      shading: { target: targetShading },
      transform: { target: targetTransform },
      target_effective_world_uniform_scale: targetWorldScale,
      ao: {
        mode: "static_self_bake",
        occlusion_set: occlusionSet,
        scene_units: sceneUnits,
        distance_m: p.distance,
        distance_world_bu: bkClean(distanceWorldBu),
        sampling: sampling,
        encoding: result.report.ao.encoding,
        reproducibility: reproducibility,
        verification: {
          passed: aoVerify.passed,
          strict_interior_expected: aoVerify.strict_interior_expected,
          strict_interior_checked: aoVerify.strict_interior_checked,
          mismatch_count: aoVerify.mismatch_count,
          linear_min: aoVerify.linear_min,
          linear_max: aoVerify.linear_max,
          linear_mean: aoVerify.linear_mean
        },
        occupancy: occupancy
      },
      bake: {
        engine: "CYCLES",
        device: "CPU",
        type: "AO",
        resolution: p.resolution,
        margin_px: p.margin_px,
        hit_mask_margin_px: 0,
        occupancy_bake_type: "EMIT",
        occupancy_operator_result: occupancyResultList,
        hit_mask_operator_result: hitResultList,
        operator_result: finalResultList,
        target_image: bakeImg.name,
        occupancy_image: maskImg.name,
        scene_unit_system: sceneUnits.system,
        scene_unit_scale_length: sceneUnits.scale_length,
        scene_meters_per_bu: sceneUnits.meters_per_bu,
        distance_m: p.distance,
        distance_world_bu: bkClean(distanceWorldBu),
        samples: p.samples,
        seed: p.seed,
        occluder_objects: [tempObj.name],
        dilation_excluded_from_coverage: true,
        occupancy_alpha_not_used_for_ao_values: true,
        scene_restore_external_check_required: true
      },
      output: {
        path: save.path,
        bytes: save.bytes,
        format: save.format,
        elapsed_ms: save.elapsed_ms,
        check_preflight: outputPreflight,
        check_post_bake: outputPostBake,
        final_png_decode_required: true
      }
    };
    return result;
  } finally {
    try {
      for (const item of visibility) {
        try { item.ob.hide_render = item.hideRender; } catch (err) {}
        try { item.ob.hide_viewport = item.hideViewport; } catch (err) {}
      }
      for (const ob of C.scene.objects) {
        const should = prevSelected.indexOf(ob) !== -1;
        try { ob.select_set(should); } catch (err) {}
      }
      try { C.view_layer.objects.active = prevActive ? prevActive : null; } catch (err) {}
    } catch (err) {}
    for (let i = created.objects.length - 1; i >= 0; i--) {
      try { D.objects.remove(created.objects[i], true); } catch (err) {}
    }
    for (let i = created.materials.length - 1; i >= 0; i--) {
      try { D.materials.remove(created.materials[i], true); } catch (err) {}
    }
    for (let i = created.meshes.length - 1; i >= 0; i--) {
      try { D.meshes.remove(created.meshes[i], true); } catch (err) {}
    }
    for (let i = created.images.length - 1; i >= 0; i--) {
      try { D.images.remove(created.images[i], true); } catch (err) {}
    }
    try { C.scene.world = prevWorld; } catch (err) {}
    if (prevWorld) {
      try { if (prevAoDistance !== null) prevWorld.light_settings.distance = prevAoDistance; } catch (err) {}
      try { if (prevAoFactor !== null) prevWorld.light_settings.ao_factor = prevAoFactor; } catch (err) {}
    }
    for (let i = created.worlds.length - 1; i >= 0; i--) {
      try { D.worlds.remove(created.worlds[i], true); } catch (err) {}
    }
    try { if (prevEngine !== null) C.scene.render.engine = prevEngine; } catch (err) {}
    try { if (prevDevice !== null) C.scene.cycles.device = prevDevice; } catch (err) {}
    try { if (prevSamples !== null) C.scene.cycles.samples = prevSamples; } catch (err) {}
    try { if (prevDenoise !== null) C.scene.cycles.use_denoising = prevDenoise; } catch (err) {}
    try { if (prevSeed !== null) C.scene.cycles.seed = prevSeed; } catch (err) {}
    try { if (prevAdaptive !== null) C.scene.cycles.use_adaptive_sampling = prevAdaptive; } catch (err) {}
    try { if (prevAnimatedSeed !== null) C.scene.cycles.use_animated_seed = prevAnimatedSeed; } catch (err) {}
    try { if (prevMode && prevMode !== "OBJECT") bpy.ops.object.mode_set({ mode: prevMode }); } catch (err) {}
  }
}

async function bkRunNormal(rawParams) {
  const p = bkResolveNormalParams(rawParams);
  const target = bkResolvePart(p.part, "target");
  const source = bkResolvePart(p.source_part, "source");
  if (target === source) {
    throw bkFail("SOURCE_IS_TARGET", "part and source_part resolve to the same object",
      "Bind distinct low-poly target and high-poly source parts",
      { part: p.part, source_part: p.source_part });
  }
  const targetMe = target.data;
  const sourceMe = source.data;
  if (!targetMe || targetMe.polygons.length === 0 || targetMe.loops.length === 0) {
    throw bkFail("EMPTY_MESH", "target part '" + p.part + "' has no faces or loops",
      "Choose a target MESH part with faces", { role: "target", part: p.part });
  }
  if (!sourceMe || sourceMe.polygons.length === 0 || sourceMe.loops.length === 0) {
    throw bkFail("EMPTY_MESH", "source part '" + p.source_part + "' has no faces or loops",
      "Choose a source MESH part with faces", { role: "source", part: p.source_part });
  }
  const targetModifiers = bkValidateModifiers(target, p.part, "target");
  const sourceModifiers = bkValidateModifiers(source, p.source_part, "source");
  const targetShapeKeys = bkValidateNoShapeKeys(target, p.part, "target");
  const sourceShapeKeys = bkValidateNoShapeKeys(source, p.source_part, "source");
  const targetShading = bkValidateShading(target, p.part, "target");
  const sourceShading = bkValidateShading(source, p.source_part, "source");
  const targetTransform = bkValidateTransform(target, p.part, "target");
  const sourceTransform = bkValidateTransform(source, p.source_part, "source");
  const targetEvalInfo = bkGetEvaluatedStaticMesh(target, p.part, "target");
  const sourceEvalInfo = bkGetEvaluatedStaticMesh(source, p.source_part, "source");
  const targetWorldScale = Math.sqrt(
    targetEvalInfo.matrixWorld[0] * targetEvalInfo.matrixWorld[0] +
    targetEvalInfo.matrixWorld[1] * targetEvalInfo.matrixWorld[1] +
    targetEvalInfo.matrixWorld[2] * targetEvalInfo.matrixWorld[2]
  );
  if (!(targetWorldScale > 1e-12) || !bkIsFiniteNumber(targetWorldScale)) {
    throw bkFail("UNSUPPORTED_TRANSFORM", "target effective world uniform scale is invalid",
      "Use a uniform positive target world transform",
      { target_world_scale: targetWorldScale, transform: targetTransform });
  }
  const sceneUnits = bkSceneUnitInfo();
  const cageExtrusionWorldBu = p.cage_extrusion / sceneUnits.meters_per_bu;
  const maxRayDistanceWorldBu = p.max_ray_distance / sceneUnits.meters_per_bu;
  if (!bkIsFiniteNumber(cageExtrusionWorldBu) || cageExtrusionWorldBu <= 0 ||
      !bkIsFiniteNumber(maxRayDistanceWorldBu) || maxRayDistanceWorldBu <= 0) {
    throw bkFail("INVALID_OPTION", "metre cage/range could not be converted to valid world BU lengths",
      "Use a METRIC scene with finite positive scale_length and finite positive cage_extrusion/max_ray_distance",
      {
        cage_extrusion_m: p.cage_extrusion,
        max_ray_distance_m: p.max_ray_distance,
        scene_units: sceneUnits
      });
  }
  const operatorCageExtrusion = cageExtrusionWorldBu / targetWorldScale;
  const targetEvalMe = targetEvalInfo.evalMe;
  if (bkFindUvLayer(targetEvalMe, p.target_uv) < 0) {
    throw bkFail("UV_LAYER_NOT_FOUND",
      "target mesh '" + targetEvalMe.name + "' has no target UV layer '" + p.target_uv + "'",
      "Add or name the target UV layer before normal baking",
      { target_uv: p.target_uv, uv_layers: bkUvLayerNames(targetEvalMe) });
  }
  const uvReport = bkValidateTargetUv(targetEvalMe, p.target_uv, p.resolution, p.margin_px, targetEvalInfo.matrixWorld);
  const failures = [];
  if (!uvReport.report.checks.nondegenerate_geometry) failures.push({
    code: "GEOMETRY_DEGENERATE",
    message: uvReport.report.geometry.degenerate_3d.triangle_count + " degenerate 3D mesh-space triangle(s)",
    details: uvReport.report.geometry.degenerate_3d
  });
  if (uvReport.report.degenerate_uv > 0) failures.push({
    code: "UV_DEGENERATE",
    message: uvReport.report.degenerate_uv + " degenerate target UV triangle(s)",
    details: { faces: uvReport.report.degenerate_uv_faces }
  });
  if (uvReport.report.out_of_bounds.face_count > 0) failures.push({
    code: "UV_OUT_OF_BOUNDS",
    message: uvReport.report.out_of_bounds.face_count + " target UV face(s) leave [0,1]",
    details: uvReport.report.out_of_bounds
  });
  if (uvReport.report.overlap.pair_count > 0) failures.push({
    code: "UV_OVERLAP",
    message: uvReport.report.overlap.pair_count + " positive-area target UV triangle overlap pair(s)",
    details: uvReport.report.overlap
  });
  if (!uvReport.report.checks.margin_ok) failures.push({
    code: "UV_MARGIN_TOO_SMALL",
    message: "target UV minimum margin " + uvReport.report.margin.min_px + "px is below required " + p.margin_px + "px",
    details: uvReport.report.margin
  });
  if (!uvReport.report.checks.no_empty_islands) failures.push({
    code: "UV_EMPTY_ISLAND",
    message: uvReport.report.islands.empty_count + " target UV island(s) and " +
      uvReport.report.islands.empty_groups.length + " island/slot group(s) have no strict pixel center",
    details: {
      empty: uvReport.report.islands.empty,
      empty_groups: uvReport.report.islands.empty_groups,
      islands: uvReport.report.islands.count
    }
  });
  if (!uvReport.report.checks.complete) failures.push({
    code: "UV_CHECK_INCOMPLETE",
    message: "target UV/geometry validation did not complete",
    details: uvReport.report.checks
  });
  if (failures.length > 0) {
    const primary = failures[0];
    throw bkFail(primary.code, primary.message,
      "Repair the target geometry/UV layer before normal baking",
      {
        violations: failures,
        checks: uvReport.report.checks,
        uv: uvReport.report,
        target_uv: p.target_uv,
        modifiers: { target: targetModifiers, source: sourceModifiers },
        shape_keys: { target: targetShapeKeys, source: sourceShapeKeys },
        shading: { target: targetShading, source: sourceShading },
        static_evaluation: { target: targetEvalInfo.report, source: sourceEvalInfo.report }
      });
  }
  const outputPreflight = bkValidateNewOutput(p.output, "preflight");
  const sourceWorld = bkReadWorldMeshTriangles(sourceEvalInfo, p.source_part, "source", true);
  const neighborWorld = bkCollectNeighborTriangles(target, source);
  const sourceWorldReport = {
    part: p.source_part,
    object: source.name,
    mesh_name: sourceMe.name,
    triangles: sourceWorld.triangles.length,
    degenerate_triangles: 0,
    evaluated: true
  };
  const sourceUvIndex = bkFindUvLayer(targetEvalMe, p.target_uv);
  const created = { objects: [], meshes: [], materials: [], images: [] };
  let prevActive = null;
  let prevSelected = [];
  let prevEngine = null;
  let prevDevice = null;
  let prevSamples = null;
  let prevDenoise = null;
  let prevMode = null;
  try {
    prevActive = C.view_layer.objects.active;
    prevSelected = [];
    for (const ob of C.scene.objects) {
      try { if (ob.select_get()) prevSelected.push(ob); } catch (err) {}
    }
    prevEngine = C.scene.render.engine;
    prevDevice = C.scene.cycles.device;
    prevSamples = C.scene.cycles.samples;
    try { prevDenoise = C.scene.cycles.use_denoising; } catch (err) {}
    try { prevMode = C.object ? C.object.mode : null; } catch (err) {}

    const tempMesh = targetEvalInfo.baseMe.copy();
    created.meshes.push(tempMesh);
    const maskImg = D.images.new("BK_NormalOccupancyMask", p.resolution, p.resolution, { alpha: true, float_buffer: true });
    maskImg.colorspace_settings.name = "Non-Color";
    created.images.push(maskImg);
    const transmitImg = D.images.new("BK_NormalTransmit", p.resolution, p.resolution, { alpha: true, float_buffer: true });
    transmitImg.colorspace_settings.name = "Non-Color";
    created.images.push(transmitImg);
    const bakeImg = D.images.new("BK_NormalLinear", p.resolution, p.resolution, { alpha: true, float_buffer: true });
    bakeImg.colorspace_settings.name = "Non-Color";
    created.images.push(bakeImg);
    const tempMat = D.materials.new("BK_NormalTargetMat");
    tempMat.use_nodes = true;
    created.materials.push(tempMat);
    const nt = tempMat.node_tree;
    let outputNode = null;
    for (const node of nt.nodes) {
      if (node.bl_idname === "ShaderNodeOutputMaterial") { outputNode = node; break; }
    }
    if (!outputNode) outputNode = nt.nodes.new("ShaderNodeOutputMaterial");
    const emissionNode = nt.nodes.new("ShaderNodeEmission");
    emissionNode.inputs.get("Strength").default_value = 1.0;
    emissionNode.inputs.get("Color").default_value = [1, 1, 1, 1];
    const surfaceSocket = outputNode.inputs.get("Surface");
    for (const link of Array.from(surfaceSocket.links)) nt.links.remove(link);
    nt.links.new(emissionNode.outputs.get("Emission"), surfaceSocket);
    const tex = nt.nodes.new("ShaderNodeTexImage");
    tex.image = maskImg;
    for (const node of nt.nodes) {
      try { node.select = false; } catch (err) {}
    }
    try { tex.select = true; } catch (err) {}
    nt.nodes.active = tex;
    let maxSlot = 0;
    for (let pi = 0; pi < tempMesh.polygons.length; pi++) {
      const mi = tempMesh.polygons[pi].material_index;
      if (mi > maxSlot) maxSlot = mi;
    }
    while (tempMesh.materials.length <= maxSlot) tempMesh.materials.append(tempMat);
    for (let i = 0; i <= maxSlot; i++) tempMesh.materials[i] = tempMat;
    tempMesh.uv_layers.active_index = sourceUvIndex;
    for (let i = 0; i < tempMesh.uv_layers.length; i++) {
      tempMesh.uv_layers[i].active_render = (i === sourceUvIndex);
    }
    const tempObj = D.objects.new("BK_NormalTargetTemp", tempMesh);
    tempObj.matrix_world = targetEvalInfo.evalOb.matrix_world;
    C.scene.collection.objects.link(tempObj);
    created.objects.push(tempObj);

    const tempSourceMesh = sourceEvalInfo.baseMe.copy();
    created.meshes.push(tempSourceMesh);
    const sourceMat = D.materials.new("BK_NormalSourceEmission");
    sourceMat.use_nodes = true;
    created.materials.push(sourceMat);
    const snt = sourceMat.node_tree;
    let sOut = null;
    for (const node of snt.nodes) {
      if (node.bl_idname === "ShaderNodeOutputMaterial") { sOut = node; break; }
    }
    if (!sOut) sOut = snt.nodes.new("ShaderNodeOutputMaterial");
    const sEmit = snt.nodes.new("ShaderNodeEmission");
    sEmit.inputs.get("Strength").default_value = 1.0;
    sEmit.inputs.get("Color").default_value = [BK_TRANSMIT_COLOR[0], BK_TRANSMIT_COLOR[1], BK_TRANSMIT_COLOR[2], 1.0];
    const sSurface = sOut.inputs.get("Surface");
    for (const link of Array.from(sSurface.links)) snt.links.remove(link);
    snt.links.new(sEmit.outputs.get("Emission"), sSurface);
    let srcMaxSlot = 0;
    for (let pi = 0; pi < tempSourceMesh.polygons.length; pi++) {
      const mi = tempSourceMesh.polygons[pi].material_index;
      if (mi > srcMaxSlot) srcMaxSlot = mi;
    }
    if (tempSourceMesh.materials.length === 0) tempSourceMesh.materials.append(sourceMat);
    for (let i = 0; i < tempSourceMesh.materials.length; i++) tempSourceMesh.materials[i] = sourceMat;
    while (tempSourceMesh.materials.length <= srcMaxSlot) tempSourceMesh.materials.append(sourceMat);
    for (let i = 0; i <= srcMaxSlot; i++) tempSourceMesh.materials[i] = sourceMat;
    const tempSourceObj = D.objects.new("BK_NormalSourceTemp", tempSourceMesh);
    tempSourceObj.matrix_world = sourceEvalInfo.evalOb.matrix_world;
    C.scene.collection.objects.link(tempSourceObj);
    created.objects.push(tempSourceObj);

    for (const ob of C.scene.objects) {
      try { ob.select_set(ob === tempObj); } catch (err) {}
    }
    C.view_layer.objects.active = tempObj;
    C.scene.render.engine = "CYCLES";
    C.scene.cycles.device = "CPU";
    C.scene.cycles.samples = 1;
    try { C.scene.cycles.use_denoising = false; } catch (err) {}
    if (prevMode && prevMode !== "OBJECT") {
      try { bpy.ops.object.mode_set({ mode: "OBJECT" }); } catch (err) {}
    }
    C.view_layer.update();

    let occupancyResult = null;
    try {
      occupancyResult = bpy.ops.object.bake({
        type: "EMIT", margin: 0, use_clear: true, target: "IMAGE_TEXTURES", use_selected_to_active: false
      });
    } catch (err) {
      throw bkFail("BAKE_FAILED",
        "Cycles CPU EMIT unexpanded occupancy bake threw: " + String(err && err.message ? err.message : err),
        "Check the temporary occupancy material graph and Cycles CPU availability",
        { phase: "unexpanded_occupancy_mask", error: String(err && err.message ? err.message : err) });
    }
    const occupancyResultList = Array.from(occupancyResult || []);
    if (occupancyResultList.indexOf("FINISHED") === -1) {
      throw bkFail("BAKE_FAILED",
        "Cycles CPU EMIT unexpanded occupancy bake did not return FINISHED (got " + bkFormatValue(occupancyResultList) + ")",
        "Check the temporary occupancy material graph and Cycles CPU availability",
        { operator_result: occupancyResultList, phase: "unexpanded_occupancy_mask" });
    }
    const hitLinear = new Float32Array(maskImg.pixels);
    const pixelCount = p.resolution * p.resolution;
    const hitMask = new Uint8Array(pixelCount);
    for (let i = 0; i < pixelCount; i++) hitMask[i] = hitLinear[4 * i + 3] > 0.5 ? 1 : 0;
    const coverageResult = bkVerifyBakeCoverage(uvReport, hitMask);
    uvReport.report.checks.coverage_ok = coverageResult.ok;
    if (!coverageResult.ok) {
      throw bkFail("BAKE_COVERAGE_FAILED",
        "unexpanded CPU EMIT occupancy hits do not match exact target geometric coverage",
        "Check target geometry/UV and inspect coverage.missing_examples/unexpected_hit_examples",
        {
          checks: coverageResult.report.checks,
          totals: coverageResult.report.totals,
          coverage: coverageResult.report,
          target_uv: uvReport.report
        });
    }

    const normalG = p.green_channel === "neg_y" ? "NEG_Y" : "POS_Y";
    const bakeBaseParams = {
      type: "NORMAL",
      normal_space: "TANGENT",
      normal_r: "POS_X",
      normal_g: normalG,
      normal_b: "POS_Z",
      use_clear: true,
      target: "IMAGE_TEXTURES",
      use_selected_to_active: true,
      cage_extrusion: operatorCageExtrusion,
      max_ray_distance: maxRayDistanceWorldBu
    };

    // Actual source-hit transmission with a non-neutral constant emission
    // color, using the same selected source set and world cage/range as the
    // normal bake. Alpha is never used as hit evidence.
    tex.image = transmitImg;
    for (const node of nt.nodes) {
      try { node.select = false; } catch (err) {}
    }
    try { tex.select = true; } catch (err) {}
    nt.nodes.active = tex;
    for (const ob of C.scene.objects) {
      try { ob.select_set(ob === tempObj || ob === tempSourceObj); } catch (err) {}
    }
    C.view_layer.objects.active = tempObj;
    const transmitSelectedObjects = bkSelectedNames();
    transmitImg.pixels.foreach_set(new Float32Array(pixelCount * 4));
    let transmitError = null;
    let transmitOperatorResult = null;
    try {
      transmitOperatorResult = bpy.ops.object.bake({
        type: "EMIT",
        margin: 0,
        use_clear: true,
        target: "IMAGE_TEXTURES",
        use_selected_to_active: true,
        cage_extrusion: operatorCageExtrusion,
        max_ray_distance: maxRayDistanceWorldBu
      });
    } catch (err) {
      transmitError = String(err && err.message ? err.message : err);
    }
    if (transmitError === null) {
      const transmitResultList = Array.from(transmitOperatorResult || []);
      if (transmitResultList.indexOf("FINISHED") === -1) {
        throw bkFail("BAKE_FAILED",
          "Cycles CPU EMIT actual-hit transmission bake did not return FINISHED (got " + bkFormatValue(transmitResultList) + ")",
          "Check the temporary source emission material, selection and cage/range",
          { phase: "actual_hit_transmission", operator_result: transmitResultList, cage_extrusion: operatorCageExtrusion, max_ray_distance: maxRayDistanceWorldBu });
      }
    } else if (transmitError.toLowerCase().indexOf("wrote 0 texels") === -1) {
      throw bkFail("BAKE_FAILED",
        "Cycles CPU EMIT actual-hit transmission bake threw: " + transmitError,
        "Check the temporary source emission material, selection and cage/range",
        { phase: "actual_hit_transmission", error: transmitError, cage_extrusion: operatorCageExtrusion, max_ray_distance: maxRayDistanceWorldBu });
    }
    let transmitLinear = new Float32Array(transmitImg.pixels);
    if (transmitError !== null) transmitLinear = new Float32Array(pixelCount * 4);
    const actualInput = {
      linear: transmitLinear,
      operator_error: transmitError,
      selected_objects: transmitSelectedObjects,
      scene_units: sceneUnits,
      cage_extrusion_world_bu: cageExtrusionWorldBu,
      max_ray_distance_world_bu: maxRayDistanceWorldBu,
      target_world_scale: targetWorldScale,
      operator_cage_extrusion: operatorCageExtrusion
    };
    const audit = bkAuditProjection(uvReport, sourceWorld, neighborWorld, p, actualInput);
    const projection = audit.report;
    projection.alpha_occupancy = {
      source: "unexpanded margin=0 CPU EMIT occupancy bake alpha > 0.5 (normal bake alpha is not used)",
      expected_pixels: uvReport.report.coverage.totals.expected_pixels,
      actual_hit_pixels: uvReport.report.coverage.totals.actual_hit_pixels,
      raw_alpha_hit_pixels: uvReport.report.coverage.totals.raw_alpha_hit_pixels,
      boundary_hit_pixels: uvReport.report.coverage.totals.boundary_hit_pixels,
      all_expected_cells_have_alpha: uvReport.report.coverage.totals.actual_hit_pixels === uvReport.report.coverage.totals.expected_pixels &&
        uvReport.report.coverage.totals.missing_hit_pixels === 0,
      used_for_source_hits: false
    };
    const bindingUnits = {
      scene_unit_system: sceneUnits.system,
      scene_unit_scale_length: sceneUnits.scale_length,
      scene_meters_per_bu: sceneUnits.meters_per_bu,
      scene_unit_convention: sceneUnits.convention,
      cage_extrusion_m: p.cage_extrusion,
      cage_extrusion_world_bu: bkClean(cageExtrusionWorldBu),
      max_ray_distance_m: p.max_ray_distance,
      max_ray_distance_world_bu: bkClean(maxRayDistanceWorldBu),
      target_effective_world_uniform_scale: targetWorldScale,
      operator_cage_extrusion: operatorCageExtrusion,
      operator_max_ray_distance: bkClean(maxRayDistanceWorldBu),
      cage_range_units: "inputs are metres; METRIC scene scale_length converts metres to world BU (world_bu = m / scene_meters_per_bu); operator cage_extrusion = world BU / target effective world uniform scale (target local BU); operator max_ray_distance = world BU"
    };
    if (!audit.rayPredictionPassed) {
      const c = projection.ray_prediction.counts;
      let code = "PROJECTION_INVALID";
      let message = "independent source projection audit failed";
      if (c.empty_rays > 0 && c.source_backface_hits === 0) {
        code = "PROJECTION_EMPTY_RAYS";
        message = c.empty_rays + " predicted ray(s) did not hit the bound source within world cage/range";
      } else if (c.source_backface_hits > 0 && c.empty_rays === 0) {
        code = "PROJECTION_BACKFACE_HITS";
        message = c.source_backface_hits + " predicted ray(s) first hit a backface of the bound source";
      }
      throw bkFail(code, message,
        "Inspect error.details.projection ray_prediction and actual_hit_transmission; target occupancy alpha is not source-hit evidence",
        {
          projection: projection,
          binding_units: bindingUnits,
          source_geometry: sourceWorldReport,
          coverage_totals: uvReport.report.coverage.totals,
          bake_alpha_occupancy: projection.alpha_occupancy,
          transmission_operator_result: transmitOperatorResult,
          transmission_error: transmitError,
          baku_flags: bakeBaseParams,
          target_uv: uvReport.report,
          modifiers: { target: targetModifiers, source: sourceModifiers },
          shape_keys: { target: targetShapeKeys, source: sourceShapeKeys },
          shading: { target: targetShading, source: sourceShading },
          static_evaluation: { target: targetEvalInfo.report, source: sourceEvalInfo.report }
        });
    }
    if (!audit.actualHitsPassed) {
      throw bkFail("ACTUAL_HIT_MISMATCH",
        "actual constant-color transmission hits disagree with predicted valid source hits at all strict interior centers",
        "Inspect details.projection.actual_hit_transmission; alpha is not used as source-hit evidence",
        {
          projection: projection,
          binding_units: bindingUnits,
          source_geometry: sourceWorldReport,
          coverage_totals: uvReport.report.coverage.totals,
          bake_alpha_occupancy: projection.alpha_occupancy,
          transmission_operator_result: transmitOperatorResult,
          transmission_error: transmitError,
          baku_flags: bakeBaseParams,
          target_uv: uvReport.report,
          modifiers: { target: targetModifiers, source: sourceModifiers },
          shape_keys: { target: targetShapeKeys, source: sourceShapeKeys },
          shading: { target: targetShading, source: sourceShading },
          static_evaluation: { target: targetEvalInfo.report, source: sourceEvalInfo.report }
        });
    }
    tex.image = bakeImg;
    for (const node of nt.nodes) {
      try { node.select = false; } catch (err) {}
    }
    try { tex.select = true; } catch (err) {}
    nt.nodes.active = tex;
    for (const ob of C.scene.objects) {
      try { ob.select_set(ob === tempObj || ob === tempSourceObj); } catch (err) {}
    }
    C.view_layer.objects.active = tempObj;
    const normalSelectedObjects = bkSelectedNames();
    projection.actual_hit_transmission.normal_selected_set = normalSelectedObjects;
    projection.actual_hit_transmission.selected_set_matches_normal_bake =
      transmitSelectedObjects.length === normalSelectedObjects.length &&
      transmitSelectedObjects.every((name, index) => name === normalSelectedObjects[index]);
    if (!projection.actual_hit_transmission.selected_set_matches_normal_bake) {
      throw bkFail("SELECTION_SET_MISMATCH",
        "normal bake selected object set differs from actual-hit transmission selection",
        "Inspect selected object lists; refuse to bake or save output when the selected sets differ",
        {
          projection: projection,
          binding_units: bindingUnits,
          transmit_selected_set: transmitSelectedObjects.slice(),
          normal_selected_set: normalSelectedObjects.slice(),
          selected_set_matches_normal_bake: false,
          baku_flags: bakeBaseParams,
          target_uv: uvReport.report
        });
    }
    const hitParams = Object.assign({}, bakeBaseParams, { margin: 0 });
    let hitOperatorResult = null;
    try {
      hitOperatorResult = bpy.ops.object.bake(hitParams);
    } catch (err) {
      throw bkFail("BAKE_FAILED",
        "Cycles CPU NORMAL unexpanded bake threw: " + String(err && err.message ? err.message : err),
        "Check the temporary normal material graph, source selection and cage/range",
        { phase: "normal_unexpanded_bake", baku_flags: bakeBaseParams, error: String(err && err.message ? err.message : err) });
    }
    const hitResultList = Array.from(hitOperatorResult || []);
    if (hitResultList.indexOf("FINISHED") === -1) {
      throw bkFail("BAKE_FAILED",
        "Cycles CPU NORMAL unexpanded hit bake did not return FINISHED (got " + bkFormatValue(hitResultList) + ")",
        "Check the temporary normal material graph and Cycles CPU availability",
        { operator_result: hitResultList, phase: "normal_unexpanded_bake", baku_flags: bakeBaseParams });
    }
    let finalResultList = hitResultList;
    if (p.margin_px > 0) {
      const finalParams = Object.assign({}, bakeBaseParams, { margin: p.margin_px });
      let finalOperatorResult = null;
      try {
        finalOperatorResult = bpy.ops.object.bake(finalParams);
      } catch (err) {
        throw bkFail("BAKE_FAILED",
          "Cycles CPU NORMAL dilated bake threw: " + String(err && err.message ? err.message : err),
          "Check the temporary normal material graph and Cycles CPU availability",
          { phase: "final_margin_bake", margin_px: p.margin_px, baku_flags: finalParams, error: String(err && err.message ? err.message : err) });
      }
      finalResultList = Array.from(finalOperatorResult || []);
      if (finalResultList.indexOf("FINISHED") === -1) {
        throw bkFail("BAKE_FAILED",
          "Cycles CPU NORMAL dilated bake did not return FINISHED (got " + bkFormatValue(finalResultList) + ")",
          "Check the temporary normal material graph and Cycles CPU availability",
          { operator_result: finalResultList, phase: "final_margin_bake", margin_px: p.margin_px, baku_flags: finalParams });
      }
    }
    const linear = new Float32Array(bakeImg.pixels);
    const normalVerify = bkVerifyAllStrictNormals(uvReport, audit.predData, p, linear);
    if (!normalVerify.passed) {
      throw bkFail("NORMAL_NUMERIC_MISMATCH",
        "baked tangent-space normal values disagree with independent source-hit tangent normals at strict interior centers",
        "Inspect details.actual_normal_check; check tangent basis, green-channel convention, cage scale and projection",
        {
          actual_normal_check: normalVerify,
          normal_verification: normalVerify,
          projection: projection,
          binding_units: bindingUnits,
          baku_flags: bakeBaseParams,
          target_uv: uvReport.report
        });
    }
    const outputPostBake = bkValidateNewOutput(p.output, "post_bake");
    const encoded = new Float32Array(pixelCount * 4);
    const strictEncoding = {
      rule: "strict interior centers keep checked baked RGB even when final bake alpha <= 0.5; neutral is only for uncovered/dilated-excluded pixels outside strict centers",
      checked_strict_centers: 0,
      alpha_below_opaque_centers: 0,
      encoded_recheck_mismatches: 0,
      examples: [],
      passed: false
    };
    for (let i = 0; i < pixelCount; i++) {
      const idx = 4 * i;
      const strict = audit.predData.predValid[i] === 1;
      const clampedR = Math.min(1, Math.max(0, linear[idx]));
      const clampedG = Math.min(1, Math.max(0, linear[idx + 1]));
      const clampedB = Math.min(1, Math.max(0, linear[idx + 2]));
      if (strict || linear[idx + 3] > 0.5) {
        encoded[idx] = clampedR;
        encoded[idx + 1] = clampedG;
        encoded[idx + 2] = clampedB;
      } else {
        encoded[idx] = 0.5;
        encoded[idx + 1] = 0.5;
        encoded[idx + 2] = 1.0;
      }
      encoded[idx + 3] = 1.0;
      if (strict) {
        strictEncoding.checked_strict_centers++;
        if (linear[idx + 3] <= 0.5) strictEncoding.alpha_below_opaque_centers++;
        if (encoded[idx] !== clampedR || encoded[idx + 1] !== clampedG || encoded[idx + 2] !== clampedB) {
          strictEncoding.encoded_recheck_mismatches++;
          if (strictEncoding.examples.length < BK_MAX_MISSING_SAMPLES) {
            strictEncoding.examples.push({
              pixel: [i % p.resolution, Math.floor(i / p.resolution)],
              encoded_rgb: [encoded[idx], encoded[idx + 1], encoded[idx + 2]],
              checked_clamped_rgb: [clampedR, clampedG, clampedB],
              bake_alpha: linear[idx + 3]
            });
          }
        }
      }
    }
    strictEncoding.passed =
      strictEncoding.checked_strict_centers === uvReport.report.coverage.totals.strict_center_pixels &&
      strictEncoding.encoded_recheck_mismatches === 0;
    if (!strictEncoding.passed) {
      throw bkFail("NORMAL_NUMERIC_MISMATCH",
        "final encoded pixel buffer overwrote checked strict interior normal RGB",
        "Inspect strict_encoding; strict interior centers must keep their checked baked RGB regardless of bake alpha",
        { strict_encoding: strictEncoding, actual_normal_check: normalVerify, projection: projection });
    }
    const outImg = D.images.new("BK_NormalEncoded", p.resolution, p.resolution, { alpha: true });
    outImg.colorspace_settings.name = "Non-Color";
    outImg.pixels.foreach_set(encoded);
    created.images.push(outImg);
    const allOk =
      coverageResult.ok &&
      audit.rayPredictionPassed &&
      audit.actualHitsPassed &&
      normalVerify.passed &&
      uvReport.report.checks.nondegenerate_geometry &&
      uvReport.report.checks.complete &&
      uvReport.report.checks.no_degenerate_uv &&
      uvReport.report.checks.in_bounds &&
      uvReport.report.checks.no_overlap &&
      uvReport.report.checks.margin_ok &&
      uvReport.report.checks.no_empty_islands &&
      targetModifiers.length === 0 && sourceModifiers.length === 0 &&
      targetShapeKeys.count === 0 && sourceShapeKeys.count === 0 &&
      targetShading.supported && sourceShading.supported &&
      projection.actual_hit_transmission.selected_set_matches_normal_bake;
    const result = {
      report: {
        static_evaluation: { target: targetEvalInfo.report, source: sourceEvalInfo.report },
        transform: { target: targetTransform, source: sourceTransform },
        modifiers: { target: { count: targetModifiers.length, items: targetModifiers }, source: { count: sourceModifiers.length, items: sourceModifiers } },
        shape_keys: { target: targetShapeKeys, source: sourceShapeKeys },
        shading: { target: targetShading, source: sourceShading },
        binding_units: bindingUnits,
        target_uv: uvReport.report,
        source_geometry: sourceWorldReport,
        projection: projection,
        normal: {
          normal_space: "TANGENT",
          green_channel: p.green_channel,
          green_axis_convention: p.green_channel === "neg_y"
            ? "neg_y (DirectX-style green decreases with +Y tangent normal)"
            : "pos_y (OpenGL-style green increases with +Y tangent normal)",
          baku_flags: {
            normal_space: "TANGENT",
            normal_r: "POS_X",
            normal_g: normalG,
            normal_b: "POS_Z"
          },
          tangent_basis: {
            space: "TANGENT",
            target_normal: "flat-shaded geometric normal of each evaluated target UV triangle, normalized",
            tangent_source: "linear target UV derivative dP/du projected into the triangle plane",
            bitangent_source: "signed cross(N,T) whose sign matches dot(cross(N,T), dP/dv), reported per sample as handedness",
            ray_axis: "flat-shaded target geometric face normal at the strict pixel center",
            source_normal: "flat-shaded bound-source geometric face normal at the ray hit",
            note: "first version supports flat-shaded static target/source only; smooth shading, sharp edges and split/custom normals are rejected before baking"
          },
          encoding: {
            color_space: "Non-Color",
            transfer: "none (raw linear encoded values; no sRGB transfer)",
            bit_depth: 8,
            channels: "RGBA",
            alpha: "opaque 255",
            background: "neutral (0.5,0.5,1.0,1.0) outside strict interior centers wherever final bake alpha <= 0.5; strict interior centers always encode checked baked RGB",
            strict_interior_priority: strictEncoding,
            red: "0.5 + 0.5 * dot(N_world, T)",
            green: p.green_channel === "neg_y" ? "0.5 - 0.5 * dot(N_world, B)" : "0.5 + 0.5 * dot(N_world, B)",
            blue: "0.5 + 0.5 * dot(N_world, N_target_geometric)",
            vector_decode: "dot components = 2*byte/255 - 1 (with green sign undone for neg_y), then normalize; bytes are round(255*encoded)"
          },
          actual_normal_check: normalVerify,
          external_decode_required: true,
          decoded_within_script: false
        },
        output: {
          path: p.output,
          width: p.resolution,
          height: p.resolution,
          bit_depth: 8,
          encoding: "noncolor",
          color_space: "Non-Color",
          transfer: "none",
          channels: "RGBA",
          alpha: "opaque",
          background: "neutral_normal",
          external_decode_required: true,
          decoded_within_script: false,
          output_check_preflight: outputPreflight,
          output_check_post_bake: outputPostBake
        },
        verification: {
          final_png: {
            decoded_within_script: false,
            external_decode_required: true,
            note: "actual_normal_check compares the pre-save float bake against independent ray-derived tangent normals at every strict interior center; decode the saved 8-bit Non-Color PNG independently and verify normalized directions"
          },
          projection: {
            alpha_not_used_as_source_hit_evidence: true,
            full_strict_center_ray_audit: true,
            ray_prediction_passed: audit.rayPredictionPassed,
            actual_hit_transmission_passed: audit.actualHitsPassed,
            selected_set_matches_normal_bake: projection.actual_hit_transmission.selected_set_matches_normal_bake,
            neighbor_risk_rays: projection.unselected_neighbor_risk.counts.rays_with_risk,
            neighbor_risk_is_reported_separately: true,
            neighbor_scope: "all other evaluated scene MESH objects; not selected in Cycles bakes"
          },
          scene_restore: {
            checked_within_script: false,
            external_snapshot_required: true
          },
          coverage: {
            geometric: "exact positive-area float32 target-UV pixel cells",
            actual_hits: "margin=0 CPU Cycles EMIT alpha > 0.5 shared target occupancy only; normal bake alpha ignored",
            dilation_excluded: true,
            all_covered_pixels_checked: true
          }
        },
        checks: {
          complete: true,
          modifiers_ok: targetModifiers.length === 0 && sourceModifiers.length === 0,
          shape_keys_ok: targetShapeKeys.count === 0 && sourceShapeKeys.count === 0,
          shading_ok: targetShading.supported && sourceShading.supported,
          static_evaluation_ok: true,
          transform_ok: true,
          target_uv_complete: uvReport.report.checks.complete,
          nondegenerate_geometry: uvReport.report.checks.nondegenerate_geometry,
          no_degenerate_uv: uvReport.report.checks.no_degenerate_uv,
          in_bounds: uvReport.report.checks.in_bounds,
          no_overlap: uvReport.report.checks.no_overlap,
          margin_ok: uvReport.report.checks.margin_ok,
          no_empty_islands: uvReport.report.checks.no_empty_islands,
          coverage_complete: coverageResult.ok,
          coverage_expected_actual_match: uvReport.report.coverage.checks.expected_equals_actual,
          ray_prediction_passed: audit.rayPredictionPassed,
          actual_hit_transmission_passed: audit.actualHitsPassed,
          actual_hits_selected_set_matches_normal_bake: projection.actual_hit_transmission.selected_set_matches_normal_bake,
          neighbor_risk_rays: projection.unselected_neighbor_risk.counts.rays_with_risk,
          projection_passed: audit.rayPredictionPassed && audit.actualHitsPassed,
          projection_valid_source_hits: projection.ray_prediction.counts.valid_source_hits,
          normal_numeric_passed: normalVerify.passed,
          all_ok: allOk
        }
      }
    };
    result.report.output.rgba8_bottom_up_fnv1a = bkPixelChecksum(encoded);
    const save = await ba.image.save({
      image: outImg.name,
      path: p.output,
      raw: true,
      bit_depth: 8
    });
    result.ok = true;
    result.changed = false;
    result.read_only = false;
    result.generator = BK_GENERATOR;
    result.schema = BK_SCHEMA;
    result.operation = BK_OP;
    result.params = p;
    result.units = "meters";
    result.axes = { up: "Z", width: "X", front: "-Y" };
    result.part = bkPartInfo(target, p.part);
    result.source_part = bkPartInfo(source, p.source_part);
    result.mesh = {
      name: targetMe.name,
      id: bkSimpleProp(targetMe, "bk_id"),
      vertices: targetMe.vertices.length,
      loops: targetMe.loops.length,
      faces: targetMe.polygons.length,
      triangles: uvReport.report.triangles,
      users_before: targetMe.users,
      users_after: targetMe.users
    };
    result.derived = {
      target_part: p.part,
      source_part: p.source_part,
      target_uv: p.target_uv,
      static_evaluation: { target: targetEvalInfo.report, source: sourceEvalInfo.report },
      modifiers: { target: targetModifiers, source: sourceModifiers },
      shape_keys: { target: targetShapeKeys, source: sourceShapeKeys },
      shading: { target: targetShading, source: sourceShading },
      transform: { target: targetTransform, source: sourceTransform },
      binding_units: bindingUnits,
      source_geometry: sourceWorldReport,
      neighbors: neighborWorld.objects,
      projection: {
        binding: projection.binding,
        ray_model: projection.ray_model,
        audit_scope: projection.audit_scope,
        ray_prediction: {
          counts: projection.ray_prediction.counts,
          passed: audit.rayPredictionPassed
        },
        unselected_neighbor_risk: {
          risk_only: true,
          neighbors_selected: false,
          counts: projection.unselected_neighbor_risk.counts
        },
        actual_hit_transmission: {
          passed: audit.actualHitsPassed,
          strict_interior_expected: projection.actual_hit_transmission.strict_interior_expected,
          strict_interior_actual_hits: projection.actual_hit_transmission.strict_interior_actual_hits,
          strict_interior_actual_misses: projection.actual_hit_transmission.strict_interior_actual_misses,
          mismatch_count: projection.actual_hit_transmission.mismatch_count,
          constant_linear: projection.actual_hit_transmission.constant_linear,
          tolerance: projection.actual_hit_transmission.tolerance,
          source_selected_set: projection.actual_hit_transmission.source_selected_set,
          normal_selected_set: projection.actual_hit_transmission.normal_selected_set,
          selected_set_matches_normal_bake: projection.actual_hit_transmission.selected_set_matches_normal_bake,
          operator_error: projection.actual_hit_transmission.operator_error
        },
        alpha_occupancy: projection.alpha_occupancy
      },
      normal: {
        normal_space: "TANGENT",
        green_channel: p.green_channel,
        baku_flags: {
          normal_space: "TANGENT", normal_r: "POS_X", normal_g: normalG, normal_b: "POS_Z"
        },
        actual_normal_check_passed: normalVerify.passed,
        strict_interior_checked: normalVerify.strict_interior_checked,
        strict_interior_expected: normalVerify.strict_interior_expected,
        mismatch_count: normalVerify.mismatch_count,
        max_abs_channel_error: normalVerify.max_abs_channel_error,
        tolerance: normalVerify.tolerance
      },
      bake: {
        engine: "CYCLES",
        device: "CPU",
        type: "NORMAL",
        normal_space: "TANGENT",
        resolution: p.resolution,
        margin_px: p.margin_px,
        hit_mask_margin_px: 0,
        occupancy_bake_type: "EMIT",
        occupancy_operator_result: occupancyResultList,
        transmission_bake_type: "EMIT_SELECTED_TO_ACTIVE",
        transmission_operator_result: transmitOperatorResult,
        transmission_error: transmitError,
        hit_mask_operator_result: hitResultList,
        operator_result: finalResultList,
        target_image: bakeImg.name,
        occupancy_image: maskImg.name,
        transmission_image: transmitImg.name,
        scene_unit_system: sceneUnits.system,
        scene_unit_scale_length: sceneUnits.scale_length,
        scene_meters_per_bu: sceneUnits.meters_per_bu,
        cage_extrusion_m: p.cage_extrusion,
        cage_extrusion_world_bu: bkClean(cageExtrusionWorldBu),
        max_ray_distance_m: p.max_ray_distance,
        max_ray_distance_world_bu: bkClean(maxRayDistanceWorldBu),
        target_effective_world_uniform_scale: targetWorldScale,
        operator_cage_extrusion: operatorCageExtrusion,
        operator_max_ray_distance: bkClean(maxRayDistanceWorldBu),
        dilation_excluded_from_coverage: true,
        alpha_not_used_for_source_hits: true,
        scene_restore_external_check_required: true
      },
      output: {
        path: save.path,
        bytes: save.bytes,
        format: save.format,
        elapsed_ms: save.elapsed_ms,
        check_preflight: outputPreflight,
        check_post_bake: outputPostBake,
        final_png_decode_required: true
      }
    };
    return result;
  } finally {
    try {
      for (const ob of C.scene.objects) {
        const should = prevSelected.indexOf(ob) !== -1;
        try { ob.select_set(should); } catch (err) {}
      }
      try { C.view_layer.objects.active = prevActive ? prevActive : null; } catch (err) {}
    } catch (err) {}
    for (let i = created.objects.length - 1; i >= 0; i--) {
      try { D.objects.remove(created.objects[i], true); } catch (err) {}
    }
    for (let i = created.materials.length - 1; i >= 0; i--) {
      try { D.materials.remove(created.materials[i], true); } catch (err) {}
    }
    for (let i = created.meshes.length - 1; i >= 0; i--) {
      try { D.meshes.remove(created.meshes[i], true); } catch (err) {}
    }
    for (let i = created.images.length - 1; i >= 0; i--) {
      try { D.images.remove(created.images[i], true); } catch (err) {}
    }
    try { if (prevEngine !== null) C.scene.render.engine = prevEngine; } catch (err) {}
    try { if (prevDevice !== null) C.scene.cycles.device = prevDevice; } catch (err) {}
    try { if (prevSamples !== null) C.scene.cycles.samples = prevSamples; } catch (err) {}
    try { if (prevDenoise !== null) C.scene.cycles.use_denoising = prevDenoise; } catch (err) {}
    try { if (prevMode && prevMode !== "OBJECT") bpy.ops.object.mode_set({ mode: prevMode }); } catch (err) {}
  }
}

try {
  const __rawParams = params === undefined ? {} : params;
  if (__rawParams && typeof __rawParams === "object" && __rawParams.op === "ao") {
    return await bkRunAo(__rawParams);
  }
  return await bkRunNormal(__rawParams);
} catch (err) {
  if (err && (err.bkNormal || err.bkAo)) return bkFailure(err);
  throw err;
}




