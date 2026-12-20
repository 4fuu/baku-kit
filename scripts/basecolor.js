// Base-color CPU EMIT first sample for Baku 0.7.5.
// Reads the live material graph on the current delivery copy, traces the active
// Material Output to its directly connected Principled BSDF, and bakes only the
// original Base Color input through a temporary strength-1 Emission. No material
// rebuild/update path is called and the live scene graph is restored afterwards.

const BK_OP = "basecolor";
const BK_GENERATOR = "baku-kit/basecolor";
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
const BK_TRANSFORM_TOL = 1e-5;
const BK_GEOMETRY_REL_AREA_EPS = 1e-12;
const BK_MAX_ISLAND_SAMPLES = 4;
const BK_MAX_READBACK_SAMPLES = 24;
const bkFloat32Scratch = new Float32Array(1);
const bkFloat32BitScratch = new Uint32Array(bkFloat32Scratch.buffer);

// ---------------------------------------------------------------------------
// Errors, coercion and option validation
// ---------------------------------------------------------------------------

function bkFail(code, message, hint, details) {
  const err = new Error("basecolor: " + message);
  err.bkBaseColor = true;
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
      hint: err.bkHint || "Check docs/basecolor.md for supported materials, transforms and options"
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

function bkResolveBaseColorParams(rawParams) {
  const source = rawParams === undefined || rawParams === null ? {} : rawParams;
  if (!bkIsObject(source)) {
    throw bkFail("INVALID_PARAMS", "params must be an object",
      "Pass {op:'basecolor', part, target_uv, output, ...options}");
  }
  const allowed = ["op", "part", "target_uv", "resolution", "margin_px", "output", "encoding", "out_of_range"];
  const keys = Object.keys(source);
  for (let i = 0; i < keys.length; i++) {
    if (allowed.indexOf(keys[i]) === -1) {
      throw bkFail("INVALID_PARAMS",
        "unknown parameter '" + keys[i] + "'; accepted: " + allowed.join(", "),
        "Check docs/basecolor.md for supported base-color options");
    }
  }
  if (source.op === undefined || source.op === null) {
    throw bkFail("INVALID_PARAMS", "op is required; supported: basecolor",
      "Pass op:'basecolor'");
  }
  if (typeof source.op !== "string") {
    throw bkFail("INVALID_OPTION", "op must be a string (got " + bkFormatValue(source.op) + ")",
      "Pass op:'basecolor'");
  }
  if (source.op !== BK_OP) {
    throw bkFail("UNSUPPORTED_OPERATION", "unsupported op '" + source.op + "'; supported: basecolor",
      "Use op:'basecolor'");
  }
  const part = source.part;
  if (typeof part !== "string" || part.length === 0) {
    throw bkFail("INVALID_TARGET", "part must be a nonempty string bk_id",
      "Pass the unique string bk_id of a MESH part");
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
  if (encoding === undefined || encoding === null) encoding = "srgb";
  if (encoding !== "srgb") {
    throw bkFail("INVALID_OPTION", "encoding must be 'srgb' (got " + bkFormatValue(encoding) + ")",
      "The first sample writes 8-bit sRGB PNG only");
  }
  let outOfRange = source.out_of_range;
  if (outOfRange === undefined || outOfRange === null) outOfRange = "clamp";
  if (outOfRange !== "clamp") {
    throw bkFail("INVALID_OPTION", "out_of_range must be 'clamp' (got " + bkFormatValue(outOfRange) + ")",
      "Linear values are clamped to [0,1] before sRGB encoding");
  }
  return {
    op: BK_OP,
    part: part,
    target_uv: targetUv,
    resolution: resolution,
    margin_px: marginPx,
    output: output,
    encoding: encoding,
    out_of_range: outOfRange
  };
}

// ---------------------------------------------------------------------------
// Scene, target and live material inspection
// ---------------------------------------------------------------------------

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

function bkResolveMeshPart(rawId) {
  const objects = bkSceneObjects();
  const matches = [];
  for (let i = 0; i < objects.length; i++) {
    const id = bkIdValue(objects[i]["bk_id"]);
    if (typeof id === "string" && id === rawId) matches.push(objects[i]);
  }
  if (matches.length === 0) {
    throw bkFail("TARGET_NOT_FOUND",
      "part bk_id '" + rawId + "' did not match any scene part",
      "Use scripts/inspect.js to list part ids");
  }
  if (matches.length > 1) {
    const names = matches.slice(0, 8).map((ob) => ob.name);
    throw bkFail("DUPLICATE_TARGET_ID",
      "part bk_id '" + rawId + "' matches " + matches.length + " parts: " + names.join(", "),
      "Make bk_id unique before base-color baking",
      { names: names, count: matches.length });
  }
  const target = matches[0];
  if (target.type !== "MESH") {
    throw bkFail("TARGET_NOT_MESH",
      "part bk_id '" + rawId + "' names " + target.type + " '" + target.name + "', not a mesh",
      "Choose a MESH part");
  }
  return target;
}

function bkPartInfo(ob, id) {
  const me = ob.data;
  const matNames = [];
  for (let i = 0; i < me.materials.length; i++) matNames.push(me.materials[i] ? me.materials[i].name : null);
  let label = bkLabelValue(ob, ob["bk_label"]);
  if (typeof label !== "string" || label.length === 0) label = ob.name;
  return {
    id: id,
    name: ob.name,
    label: label,
    type: "MESH",
    mesh_name: me.name,
    mesh_id: bkSimpleProp(me, "bk_id"),
    materials: matNames
  };
}

function bkReadUvLayerData(me, layerIndex) {
  const nl = me.loops.length;
  const data = new Float32Array(nl * 2);
  if (nl > 0) me.uv_layers[layerIndex].data.foreach_get("uv", data);
  return data;
}

function bkFindUvLayer(me, name) {
  const count = me.uv_layers.length;
  for (let i = 0; i < count; i++) {
    if (String(me.uv_layers[i].name) === name) return i;
  }
  return -1;
}

function bkUvLayerNames(me) {
  const names = [];
  for (let i = 0; i < me.uv_layers.length; i++) names.push(String(me.uv_layers[i].name));
  return names;
}

function bkReadVectors(value, length) {
  const out = [];
  if (value === null || value === undefined) return out;
  let arr;
  try {
    arr = Array.from(value);
  } catch (err) {
    try {
      arr = [Number(value.x), Number(value.y), Number(value.z), Number(value.w)];
    } catch (err2) {
      return out;
    }
  }
  for (let i = 0; i < length && i < arr.length; i++) out.push(Number(arr[i]));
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
  for (let i = 0; i < 16; i++) {
    if (!bkIsFiniteNumber(m[i])) finite = false;
  }
  if (!finite) {
    return { label: label, finite: false, reasons: ["NON_FINITE_TRANSFORM"] };
  }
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

function bkValidateTransform(target, partId) {
  const reasons = [];
  const chain = [];
  let cur = target;
  while (cur !== null && cur !== undefined) {
    chain.push(cur);
    cur = cur.parent;
  }
  const localScales = [];
  for (let i = chain.length - 1; i >= 0; i--) {
    const ob = chain[i];
    const scale = bkReadVectors(ob.scale, 3);
    const delta = bkReadVectors(ob.delta_scale, 3);
    while (delta.length < 3) delta.push(1);
    while (scale.length < 3) scale.push(1);
    const eff = [scale[0] * delta[0], scale[1] * delta[1], scale[2] * delta[2]];
    const row = {
      name: ob.name,
      scale: scale.map((v) => bkClean(v)),
      delta_scale: delta.map((v) => bkClean(v)),
      effective_scale: eff.map((v) => bkClean(v)),
      negative: false,
      uniform: false,
      singular: false
    };
    if (eff.some((v) => !bkIsFiniteNumber(v))) {
      reasons.push("NON_FINITE_TRANSFORM");
      row.negative = false;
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
    const ob = chain[i];
    const wm = bkCheckWorldMatrix(bkEvalMatrixWorld(ob), ob.name);
    worldChecks.push(wm);
    for (let r = 0; r < wm.reasons.length; r++) reasons.push(wm.reasons[r]);
  }
  const worldMatrix = bkMatrixWorldArray(target);
  const targetEval = bkCheckWorldMatrix(bkEvalMatrixWorld(target), target.name);
  const uniqueReasons = [];
  for (let i = 0; i < reasons.length; i++) {
    if (uniqueReasons.indexOf(reasons[i]) === -1) uniqueReasons.push(reasons[i]);
  }
  const report = {
    object: target.name,
    parent_chain: chain.slice().reverse().map((ob) => ob.name),
    local_scales: localScales,
    world_matrix: worldMatrix.map((v) => bkClean(v)),
    target_world: targetEval,
    parent_world_checks: worldChecks,
    uniform: !uniqueReasons.some((r) => r === "NON_UNIFORM_SCALE" || r === "SHEAR_TRANSFORM"),
    positive: !uniqueReasons.some((r) => r === "NEGATIVE_SCALE" || r === "NEGATIVE_ORIENTATION"),
    reasons: uniqueReasons
  };
  if (uniqueReasons.length > 0) {
    throw bkFail("UNSUPPORTED_TRANSFORM",
      "target '" + partId + "' has a transform rejected by the first base-color sample: " + uniqueReasons.join(", "),
      "Use only uniform positive scales without shear on the target and its parent chain; bake a normalized copy",
      { reasons: uniqueReasons, transform: report });
  }
  return report;
}

function bkResolveSlotMaterial(ob, me, slotIndex) {
  if (ob.material_slots && slotIndex < ob.material_slots.length) {
    return ob.material_slots[slotIndex] ? ob.material_slots[slotIndex].material : null;
  }
  if (slotIndex < me.materials.length) return me.materials[slotIndex];
  return null;
}

function bkCollectUsedSlots(target) {
  const me = target.data;
  const used = new Set();
  for (let pi = 0; pi < me.polygons.length; pi++) {
    const mi = me.polygons[pi].material_index;
    if (!Number.isInteger(mi) || mi < 0) {
      throw bkFail("UNSUPPORTED_MATERIAL",
        "polygon " + pi + " has invalid material index " + bkFormatValue(mi),
        "Repair material slots before base-color baking",
        { polygon: pi, material_index: mi });
    }
    used.add(mi);
  }
  const indices = Array.from(used).sort((a, b) => a - b);
  const slots = [];
  for (let i = 0; i < indices.length; i++) {
    const index = indices[i];
    const mat = bkResolveSlotMaterial(target, me, index);
    if (!mat) {
      throw bkFail("UNSUPPORTED_MATERIAL",
        "used material slot " + index + " on '" + target.name + "' is empty",
        "Assign a supported material to every used slot",
        { slot: index });
    }
    slots.push({ index: index, material: mat });
  }
  return slots;
}

function bkValidateModifiers(target, partId) {
  const modifiers = [];
  for (const mod of target.modifiers) {
    modifiers.push({
      name: String(mod.name || ""),
      type: String(mod.type || ""),
      show_viewport: (() => { try { return !!mod.show_viewport; } catch (err) { return null; } })(),
      show_render: (() => { try { return !!mod.show_render; } catch (err) { return null; } })()
    });
  }
  if (modifiers.length > 0) {
    throw bkFail("UNSUPPORTED_MODIFIER",
      "target '" + partId + "' has " + modifiers.length + " modifier(s); the base-color sample bakes the unmodified base mesh only",
      "Apply or remove modifiers on a copy before base-color baking",
      { part: partId, count: modifiers.length, modifiers: modifiers });
  }
  return modifiers;
}

function bkValidateNoShapeKeys(target, partId) {
  let shapeKeys = null;
  try {
    shapeKeys = target.data.shape_keys;
  } catch (err) {
    throw bkFail("UNSUPPORTED_SHAPE_KEYS",
      "target '" + partId + "' shape-key state could not be read; the first base-color sample requires an inspectable static mesh without shape keys",
      "Remove shape-key data or apply/freeze a clean evaluated static mesh before base-color baking",
      {
        part: partId,
        count: null,
        key_blocks: [],
        shape_keys_present: null,
        reason: "shape_keys_read_failed",
        read_error: String(err && err.message ? err.message : err)
      });
  }
  if (shapeKeys === null || shapeKeys === undefined) {
    return { count: 0, key_blocks: [] };
  }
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
      "target '" + partId + "' shape-key blocks could not be read; the first base-color sample requires an inspectable static mesh without shape keys",
      "Remove shape-key data or apply/freeze a clean evaluated static mesh before base-color baking",
      {
        part: partId,
        count: blocks.length,
        key_blocks: blocks,
        shape_keys_present: true,
        reason: "shape_key_blocks_read_failed",
        read_error: String(err && err.message ? err.message : err)
      });
  }
  throw bkFail("UNSUPPORTED_SHAPE_KEYS",
    "target '" + partId + "' has " + (blocks.length > 0 ? blocks.length : 1) +
      " shape key(s); the first base-color sample bakes only static base meshes without shape keys",
    "Remove shape keys or apply/freeze an evaluated static mesh before base-color baking",
    {
      part: partId,
      count: blocks.length,
      key_blocks: blocks,
      shape_keys_present: true,
      reason: "shape_keys_present"
    });
}

function bkValidateLiveLinkState(link, spec, context) {
  const summary = {
    slot: context.slot,
    material: context.material,
    path: context.path
  };
  if (!link) {
    summary.reason = "missing_link";
    throw bkFail("UNSUPPORTED_MATERIAL",
      "material '" + context.material + "' slot " + context.slot + " is missing the " + context.path + " link",
      "Repair the live node link before baking", summary);
  }
  if (link.is_valid !== true) {
    summary.reason = "invalid_link";
    summary.is_valid = link.is_valid === undefined ? null : link.is_valid;
    throw bkFail("UNSUPPORTED_MATERIAL",
      "material '" + context.material + "' slot " + context.slot + " has an invalid " + context.path + " link",
      "Repair or reconnect the live node link before baking", summary);
  }
  if (link.is_muted === true) {
    summary.reason = "muted_link";
    summary.is_muted = true;
    throw bkFail("UNSUPPORTED_MATERIAL",
      "material '" + context.material + "' slot " + context.slot + " has a muted " + context.path + " link",
      "Unmute the live link or remove it explicitly; muted links are not silently bypassed", summary);
  }
  const fromNode = link.from_node;
  const fromSocket = link.from_socket;
  const toNode = link.to_node;
  const toSocket = link.to_socket;
  if (!fromNode || !fromSocket || !toNode || !toSocket) {
    summary.reason = "invalid_link";
    summary.endpoint_missing = true;
    throw bkFail("UNSUPPORTED_MATERIAL",
      "material '" + context.material + "' slot " + context.slot + " has a dangling " + context.path + " link",
      "Repair or reconnect the live node link before baking", summary);
  }
  summary.from_node = fromNode.name;
  summary.from_type = fromNode.bl_idname;
  summary.from_socket = fromSocket.name;
  summary.to_node = toNode.name;
  summary.to_socket = toSocket.name;
  if (fromNode.mute === true || toNode.mute === true) {
    summary.reason = "muted_node";
    summary.muted_nodes = [];
    if (fromNode.mute === true) summary.muted_nodes.push(fromNode.name);
    if (toNode.mute === true && toNode.name !== fromNode.name) summary.muted_nodes.push(toNode.name);
    throw bkFail("UNSUPPORTED_MATERIAL",
      "material '" + context.material + "' slot " + context.slot + " has a muted node on the " + context.path + " chain",
      "Unmute the shader nodes or remove them from the live chain", summary);
  }
  const endpointBad = [];
  if (spec.toNode && toNode.name !== spec.toNode.name) endpointBad.push("to_node");
  if (spec.toType && toNode.bl_idname !== spec.toType) endpointBad.push("to_node_type");
  if (spec.toSocket && toSocket.name !== spec.toSocket) endpointBad.push("to_socket");
  if (spec.fromSocket && fromSocket.name !== spec.fromSocket) endpointBad.push("from_socket");
  if (spec.fromType && fromNode.bl_idname !== spec.fromType) endpointBad.push("from_node_type");
  if (endpointBad.length > 0) {
    summary.reason = "invalid_link";
    summary.endpoint_errors = endpointBad;
    throw bkFail("UNSUPPORTED_MATERIAL",
      "material '" + context.material + "' slot " + context.slot + " has an invalid " + context.path + " link endpoint",
      "Reconnect the live node link to the documented Principled/Image Texture/UV Map sockets", summary);
  }
  return link;
}

function bkInspectImageFile(img, matName, slotIndex) {
  let source = "", packed = false, dirty = false, isFloat = false;
  let fileFormat = "", depth = 0, channels = 0, colorspace = "", tileCount = 0;
  try { source = String(img.source || ""); } catch (err) {}
  try { packed = !!img.packed_file; } catch (err) {}
  try { dirty = !!img.is_dirty; } catch (err) {}
  try { isFloat = !!img.is_float; } catch (err) {}
  try { fileFormat = String(img.file_format || ""); } catch (err) {}
  try { depth = Number(img.depth); } catch (err) {}
  try { channels = Number(img.channels); } catch (err) {}
  try { colorspace = String(img.colorspace_settings.name || ""); } catch (err) {}
  try { tileCount = img.tiles ? img.tiles.length : 0; } catch (err) {}

  let filepath = "";
  let resolvedPath = "";
  try { filepath = String(img.filepath || ""); } catch (err) {}
  try { resolvedPath = String(bpy.path.abspath(img.filepath)); } catch (err) { resolvedPath = filepath; }
  let width = 0, height = 0;
  try { width = Number(img.size[0]); height = Number(img.size[1]); } catch (err) {}

  const baseReasons = [];
  if (source !== "FILE") baseReasons.push("source_" + (source ? source.toLowerCase() : "unknown"));
  if (packed) baseReasons.push("packed");
  if (dirty) baseReasons.push("dirty");
  if (baseReasons.length > 0) {
    throw bkFail("UNSUPPORTED_IMAGE",
      "material '" + matName + "' slot " + slotIndex + " uses a non-ordinary image '" + img.name + "': " + baseReasons.join(", "),
      "Use a clean, external, non-packed 8-bit RGB/RGBA sRGB PNG with one tile; the delivery coordinator must freeze it",
      { slot: slotIndex, material: matName, image: img.name, reasons: baseReasons,
        source: source, packed: packed, dirty: dirty, file_format: fileFormat,
        depth: depth, channels: channels, is_float: isFloat,
        colorspace: colorspace, tiles: tileCount, filepath: filepath,
        resolved_path: resolvedPath, cached_size: [width, height] });
  }
  if (!filepath || !resolvedPath) {
    throw bkFail("MISSING_TEXTURE",
      "material '" + matName + "' slot " + slotIndex + " image '" + img.name + "' has no external file path",
      "Point the Image Texture at a frozen ordinary PNG file",
      { slot: slotIndex, material: matName, image: img.name, reason: "empty_filepath",
        filepath: filepath, resolved_path: resolvedPath, cached_size: [width, height] });
  }
  let stat = null;
  try {
    stat = fs.stat(resolvedPath);
  } catch (err) {
    if (err && err.code === "NOT_FOUND") {
      throw bkFail("MISSING_TEXTURE",
        "material '" + matName + "' slot " + slotIndex + " image file is missing: " + resolvedPath,
        "Restore the frozen texture at the resolved path before baking in a live session",
        { slot: slotIndex, material: matName, image: img.name, reason: "missing_file",
          filepath: filepath, resolved_path: resolvedPath, cached_size: [width, height] });
    }
    throw bkFail("TEXTURE_UNVERIFIABLE",
      "material '" + matName + "' slot " + slotIndex + " image file could not be inspected: " + resolvedPath,
      "Pass a script fs root that covers the frozen texture files and allows fs.stat",
      { slot: slotIndex, material: matName, image: img.name, reason: "stat_error",
        filepath: filepath, resolved_path: resolvedPath, error_code: err && err.code ? err.code : null,
        error: String(err && err.message ? err.message : err), cached_size: [width, height] });
  }
  if (!stat || stat.kind !== "file") {
    throw bkFail("UNSUPPORTED_IMAGE",
      "material '" + matName + "' slot " + slotIndex + " image path is not a regular file: " + resolvedPath,
      "Use an ordinary external PNG file, not a directory or special path",
      { slot: slotIndex, material: matName, image: img.name, reasons: ["not_regular_file"],
        filepath: filepath, resolved_path: resolvedPath, stat: stat });
  }
  if (!(Number(stat.bytes) > 0)) {
    throw bkFail("MISSING_TEXTURE",
      "material '" + matName + "' slot " + slotIndex + " image file is empty: " + resolvedPath,
      "Restore a complete frozen texture before baking",
      { slot: slotIndex, material: matName, image: img.name, reason: "empty_file",
        filepath: filepath, resolved_path: resolvedPath, stat: stat, cached_size: [width, height] });
  }
  const reasons = [];
  if (fileFormat !== "PNG") reasons.push("file_format_" + (fileFormat ? fileFormat.toLowerCase() : "unknown"));
  if (isFloat) reasons.push("float_buffer");
  if (depth !== 24 && depth !== 32) reasons.push("depth_" + String(depth));
  if (colorspace !== "sRGB") reasons.push("colorspace_" + (colorspace ? colorspace.toLowerCase() : "unknown"));
  if (tileCount !== 1) reasons.push("tiles_" + String(tileCount));
  if (reasons.length > 0) {
    throw bkFail("UNSUPPORTED_IMAGE",
      "material '" + matName + "' slot " + slotIndex + " uses a non-ordinary image '" + img.name + "': " + reasons.join(", "),
      "Use a clean, external, non-packed 8-bit RGB/RGBA sRGB PNG with one tile; the delivery coordinator must freeze it",
      { slot: slotIndex, material: matName, image: img.name, reasons: reasons,
        source: source, packed: packed, dirty: dirty, file_format: fileFormat,
        depth: depth, channels: channels, is_float: isFloat,
        colorspace: colorspace, tiles: tileCount, filepath: filepath,
        resolved_path: resolvedPath, stat: stat, cached_size: [width, height] });
  }
  if (!(width > 0) || !(height > 0)) {
    throw bkFail("MISSING_TEXTURE",
      "material '" + matName + "' slot " + slotIndex + " image '" + img.name + "' has no readable pixels",
      "Repair or reload the frozen texture before baking",
      { slot: slotIndex, material: matName, image: img.name, reason: "no_readable_pixels",
        filepath: filepath, resolved_path: resolvedPath, cached_size: [width, height] });
  }
  return {
    name: img.name,
    source: source,
    packed: packed,
    dirty: dirty,
    file_format: fileFormat,
    depth: depth,
    channels: channels,
    is_float: isFloat,
    colorspace: colorspace,
    tiles: tileCount,
    size: [width, height],
    filepath: filepath,
    resolved_path: resolvedPath,
    stat: {
      path: String(stat.path || resolvedPath),
      kind: String(stat.kind || ""),
      bytes: Number(stat.bytes),
      modified_at: Number(stat.modified_at)
    }
  };
}

function bkVerifyImageFileUnchanged(imageInfo, matName, slotIndex) {
  let stat = null;
  try {
    stat = fs.stat(imageInfo.resolved_path);
  } catch (err) {
    if (err && err.code === "NOT_FOUND") {
      throw bkFail("MISSING_TEXTURE",
        "texture for material '" + matName + "' slot " + slotIndex + " disappeared during baking: " + imageInfo.resolved_path,
        "Restore the frozen texture and bake again",
        { slot: slotIndex, material: matName, image: imageInfo.name, reason: "missing_after_bake",
          filepath: imageInfo.filepath, resolved_path: imageInfo.resolved_path,
          before: imageInfo.stat });
    }
    throw bkFail("TEXTURE_UNVERIFIABLE",
      "texture for material '" + matName + "' slot " + slotIndex + " could not be re-inspected after baking",
      "Keep the script fs root fixed and readable during the bake",
      { slot: slotIndex, material: matName, image: imageInfo.name, reason: "stat_error_after_bake",
        filepath: imageInfo.filepath, resolved_path: imageInfo.resolved_path,
        error_code: err && err.code ? err.code : null,
        error: String(err && err.message ? err.message : err), before: imageInfo.stat });
  }
  const before = imageInfo.stat;
  if (!stat || stat.kind !== "file" || !(Number(stat.bytes) > 0)) {
    throw bkFail("MISSING_TEXTURE",
      "texture for material '" + matName + "' slot " + slotIndex + " is not a readable file after baking",
      "Restore the frozen texture and bake again",
      { slot: slotIndex, material: matName, image: imageInfo.name, reason: "non_file_after_bake",
        filepath: imageInfo.filepath, resolved_path: imageInfo.resolved_path,
        before: before, after: stat });
  }
  const same =
    String(stat.path || imageInfo.resolved_path) === before.path &&
    String(stat.kind) === before.kind &&
    Number(stat.bytes) === before.bytes &&
    Number(stat.modified_at) === before.modified_at;
  if (!same) {
    throw bkFail("SOURCE_IMAGE_CHANGED",
      "texture for material '" + matName + "' slot " + slotIndex + " changed while baking: " + imageInfo.resolved_path,
      "Freeze source files during the bake and retry on a fresh delivery copy",
      { slot: slotIndex, material: matName, image: imageInfo.name, reason: "file_changed_during_bake",
        filepath: imageInfo.filepath, resolved_path: imageInfo.resolved_path,
        before: before, after: { path: String(stat.path || ""), kind: String(stat.kind || ""),
          bytes: Number(stat.bytes), modified_at: Number(stat.modified_at) } });
  }
  return { unchanged: true, path: String(stat.path || imageInfo.resolved_path),
    kind: String(stat.kind), bytes: Number(stat.bytes), modified_at: Number(stat.modified_at) };
}

function bkInspectMaterial(mat, slotIndex, meshUvNames) {
  if (!mat.use_nodes || !mat.node_tree) {
    throw bkFail("UNSUPPORTED_MATERIAL",
      "material '" + mat.name + "' in slot " + slotIndex + " does not use nodes",
      "Use a Principled BSDF material with an active Material Output",
      { slot: slotIndex, material: mat.name, reason: "no_node_tree" });
  }
  const nt = mat.node_tree;
  const outputNodes = [];
  for (const node of nt.nodes) {
    if (node.bl_idname === "ShaderNodeOutputMaterial") outputNodes.push(node);
  }
  const eligible = outputNodes.filter((n) => n.target === "ALL" || n.target === "CYCLES");
  if (eligible.length === 0) {
    throw bkFail("UNSUPPORTED_MATERIAL",
      "material '" + mat.name + "' in slot " + slotIndex + " has no Material Output for Cycles",
      "Add one active Material Output connected directly to a Principled BSDF",
      { slot: slotIndex, material: mat.name, reason: "no_cycles_output" });
  }
  if (eligible.length > 1) {
    throw bkFail("AMBIGUOUS_OUTPUT",
      "material '" + mat.name + "' in slot " + slotIndex + " has " + eligible.length + " Material Output nodes for Cycles",
      "Keep exactly one active Material Output for Cycles/All",
      { slot: slotIndex, material: mat.name, output_targets: eligible.map((n) => n.target) });
  }
  const outNode = eligible[0];
  if (!outNode.is_active_output) {
    throw bkFail("AMBIGUOUS_OUTPUT",
      "material '" + mat.name + "' in slot " + slotIndex + " has an inactive Material Output",
      "Mark the single Material Output active",
      { slot: slotIndex, material: mat.name, reason: "inactive_output" });
  }
  const surface = outNode.inputs.get("Surface");
  const surfaceLinks = surface && surface.links ? Array.from(surface.links) : [];
  if (!surface || !surface.is_linked || surfaceLinks.length === 0) {
    throw bkFail("UNSUPPORTED_MATERIAL",
      "material '" + mat.name + "' in slot " + slotIndex + " has no Surface link",
      "Connect the active Material Output Surface directly to a Principled BSDF",
      { slot: slotIndex, material: mat.name, reason: "surface_not_linked" });
  }
  if (surfaceLinks.length !== 1) {
    throw bkFail("UNSUPPORTED_MATERIAL",
      "material '" + mat.name + "' in slot " + slotIndex + " has multiple Surface links",
      "Keep one unambiguous Surface link to a Principled BSDF",
      { slot: slotIndex, material: mat.name, reason: "multiple_surface_links", link_count: surfaceLinks.length });
  }
  const surfaceLink = bkValidateLiveLinkState(surfaceLinks[0],
    { toNode: outNode, toSocket: "Surface" },
    { slot: slotIndex, material: mat.name, path: "surface" });
  const principled = surfaceLink.from_node;
  if (!principled || principled.bl_idname !== "ShaderNodeBsdfPrincipled") {
    throw bkFail("UNSUPPORTED_MATERIAL",
      "material '" + mat.name + "' in slot " + slotIndex + " Surface is linked from " +
        (principled ? principled.bl_idname : "null") + ", not a Principled BSDF",
      "Use a direct Principled BSDF Surface connection; mix shaders and other shaders are unsupported",
      { slot: slotIndex, material: mat.name, reason: "non_principled_surface",
        source_type: principled ? principled.bl_idname : null });
  }
  if (String(surfaceLink.from_socket.name) !== "BSDF") {
    throw bkFail("UNSUPPORTED_MATERIAL",
      "material '" + mat.name + "' in slot " + slotIndex + " Principled Surface link does not use the BSDF output",
      "Connect the Principled BSDF output to Material Output Surface",
      { slot: slotIndex, material: mat.name, reason: "invalid_link", path: "surface",
        from_socket: String(surfaceLink.from_socket.name) });
  }
  const baseInput = principled.inputs.get("Base Color");
  if (!baseInput) {
    throw bkFail("UNSUPPORTED_MATERIAL",
      "material '" + mat.name + "' Principled BSDF has no Base Color input",
      "Use a Principled BSDF with Base Color",
      { slot: slotIndex, material: mat.name, reason: "no_base_color" });
  }
  const links = baseInput.links ? Array.from(baseInput.links) : [];
  let base = null;
  if (links.length === 0 && !baseInput.is_linked) {
    const rgba = bkReadVectors(baseInput.default_value, 4);
    if (rgba.length < 3 || rgba.slice(0, 3).some((v) => !bkIsFiniteNumber(v))) {
      throw bkFail("UNSUPPORTED_MATERIAL",
        "material '" + mat.name + "' has a non-finite Base Color default",
        "Set a finite constant Base Color",
        { slot: slotIndex, material: mat.name, reason: "invalid_base_color_default" });
    }
    base = {
      kind: "constant",
      default_value: [rgba[0], rgba[1], rgba[2], rgba.length > 3 ? rgba[3] : 1],
      source_uv: null,
      texture_node: null,
      uv_node: null,
      image_name: null,
      image_size: null,
      image_filepath: null,
      image_resolved_path: null,
      image_info: null,
      image_ref: null,
      projection: null,
      interpolation: null,
      extension: null
    };
  } else if (links.length !== 1) {
    throw bkFail("UNSUPPORTED_MATERIAL",
      "material '" + mat.name + "' Base Color has " + links.length + " links and is " +
        (baseInput.is_linked ? "flagged linked" : "not linked") + "; expected exactly one live link",
      "Use one unambiguous live Base Color link, or remove the link and use a constant",
      { slot: slotIndex, material: mat.name, reason: "multiple_base_color_links",
        link_count: links.length, is_linked: !!baseInput.is_linked });
  } else {
    const baseLink = bkValidateLiveLinkState(links[0],
      { toNode: principled, toSocket: "Base Color" },
      { slot: slotIndex, material: mat.name, path: "base_color" });
    const srcNode = baseLink.from_node;
    const srcSocket = baseLink.from_socket;
    if (!srcNode || srcNode.bl_idname !== "ShaderNodeTexImage" || !srcSocket || srcSocket.name !== "Color") {
      throw bkFail("UNSUPPORTED_MATERIAL",
        "material '" + mat.name + "' Base Color is linked from " +
          (srcNode ? srcNode.bl_idname : "null") + " (unsupported for the first sample)",
        "Connect Base Color directly to an Image Texture Color output or use a constant Base Color",
        { slot: slotIndex, material: mat.name, reason: "unsupported_base_color_node",
          source_type: srcNode ? srcNode.bl_idname : null,
          source_socket: srcSocket ? srcSocket.name : null });
    }
    const projection = String(srcNode.projection || "");
    const interpolation = String(srcNode.interpolation || "");
    const extension = String(srcNode.extension || "");
    const img = srcNode.image;
    if (!img) {
      throw bkFail("UNSUPPORTED_MATERIAL",
        "material '" + mat.name + "' Base Color Image Texture has no image",
        "Load the source texture into the live image datablock",
        { slot: slotIndex, material: mat.name, reason: "missing_image" });
    }
    const imageInfo = bkInspectImageFile(img, mat.name, slotIndex);
    const vectorIn = srcNode.inputs.get("Vector");
    const vectorLinks = vectorIn && vectorIn.links ? Array.from(vectorIn.links) : [];
    if (!vectorIn || !vectorIn.is_linked || vectorLinks.length === 0) {
      throw bkFail("AMBIGUOUS_SOURCE_UV",
        "material '" + mat.name + "' image texture '" + srcNode.name + "' uses an implicit texture coordinate",
        "Connect its Vector input to an explicit ShaderNodeUVMap source layer",
        { slot: slotIndex, material: mat.name, node: srcNode.name, reason: "implicit_source_uv" });
    }
    if (vectorLinks.length !== 1) {
      throw bkFail("AMBIGUOUS_SOURCE_UV",
        "material '" + mat.name + "' image texture Vector has multiple links",
        "Connect exactly one explicit ShaderNodeUVMap to the Image Texture Vector input",
        { slot: slotIndex, material: mat.name, node: srcNode.name, reason: "multiple_source_uv_links",
          link_count: vectorLinks.length });
    }
    const vectorLink = bkValidateLiveLinkState(vectorLinks[0],
      { toNode: srcNode, toSocket: "Vector" },
      { slot: slotIndex, material: mat.name, path: "texture_vector" });
    const vecNode = vectorLink.from_node;
    if (!vecNode || vecNode.bl_idname !== "ShaderNodeUVMap") {
      throw bkFail("UNSUPPORTED_MATERIAL",
        "material '" + mat.name + "' image texture Vector is driven by " +
          (vecNode ? vecNode.bl_idname : "null"),
        "Connect the Image Texture Vector directly from a UV Map node",
        { slot: slotIndex, material: mat.name, reason: "unsupported_uv_source",
          source_type: vecNode ? vecNode.bl_idname : null });
    }
    if (String(vectorLink.from_socket.name) !== "UV") {
      throw bkFail("UNSUPPORTED_MATERIAL",
        "material '" + mat.name + "' image texture Vector link does not use the UV Map UV output",
        "Connect the UV Map UV output to the Image Texture Vector input",
        { slot: slotIndex, material: mat.name, reason: "invalid_link", path: "texture_vector",
          from_socket: String(vectorLink.from_socket.name) });
    }
    const uvName = String(vecNode.uv_map || "");
    if (uvName.length === 0) {
      throw bkFail("AMBIGUOUS_SOURCE_UV",
        "material '" + mat.name + "' UV Map node has an empty layer name",
        "Name the explicit source UV layer on the UV Map node",
        { slot: slotIndex, material: mat.name, node: vecNode.name });
    }
    if (meshUvNames.indexOf(uvName) === -1) {
      throw bkFail("SOURCE_UV_NOT_FOUND",
        "material '" + mat.name + "' source UV layer '" + uvName + "' does not exist on the target mesh",
        "Add the source UV layer or correct the UV Map node",
        { slot: slotIndex, material: mat.name, source_uv: uvName, uv_layers: meshUvNames });
    }
    if (projection !== "FLAT" || interpolation !== "Closest" || extension !== "REPEAT") {
      throw bkFail("UNSUPPORTED_MATERIAL",
        "material '" + mat.name + "' slot " + slotIndex + " Image Texture sampling is outside the provable first-sample range",
        "Use FLAT projection, Closest interpolation and REPEAT extension with source UVs in [0,1]",
        { slot: slotIndex, material: mat.name, reason: "unsupported_texture_sampling",
          projection: projection, interpolation: interpolation, extension: extension });
    }
    base = {
      kind: "image_texture",
      default_value: null,
      source_uv: uvName,
      texture_node: srcNode.name,
      uv_node: vecNode.name,
      image_name: img.name,
      image_size: imageInfo.size,
      image_filepath: img.filepath,
      image_resolved_path: imageInfo.resolved_path,
      image_info: imageInfo,
      image_ref: img,
      projection: projection,
      interpolation: interpolation,
      extension: extension
    };
  }
  return {
    slot: slotIndex,
    material: mat.name,
    output_node: outNode.name,
    principled_node: principled.name,
    base: base
  };
}

function bkValidateSourceUvRange(me, slotPlans) {
  const uvNames = [];
  for (let i = 0; i < slotPlans.length; i++) {
    const plan = slotPlans[i];
    if (plan.base.kind === "image_texture" && uvNames.indexOf(plan.base.source_uv) === -1) {
      uvNames.push(plan.base.source_uv);
    }
  }
  if (uvNames.length === 0) return { ok: true, layers: [] };
  const layerReports = [];
  const invalid = [];
  let invalidCount = 0;
  for (let ui = 0; ui < uvNames.length; ui++) {
    const uvName = uvNames[ui];
    const layerIndex = bkFindUvLayer(me, uvName);
    const uvData = bkReadUvLayerData(me, layerIndex);
    const slots = [];
    for (let i = 0; i < slotPlans.length; i++) {
      const plan = slotPlans[i];
      if (plan.base.kind === "image_texture" && plan.base.source_uv === uvName && slots.indexOf(plan.slot) === -1) {
        slots.push(plan.slot);
      }
    }
    let checkedLoops = 0;
    let usedFaces = 0;
    let minU = Infinity, maxU = -Infinity, minV = Infinity, maxV = -Infinity;
    for (let fi = 0; fi < me.polygons.length; fi++) {
      const slot = me.polygons[fi].material_index;
      if (slots.indexOf(slot) === -1) continue;
      usedFaces++;
      const start = me.polygons[fi].loop_start;
      const total = me.polygons[fi].loop_total;
      for (let k = 0; k < total; k++) {
        const l = start + k;
        const u = uvData[2 * l], v = uvData[2 * l + 1];
        checkedLoops++;
        if (bkIsFiniteNumber(u)) {
          if (u < minU) minU = u;
          if (u > maxU) maxU = u;
        }
        if (bkIsFiniteNumber(v)) {
          if (v < minV) minV = v;
          if (v > maxV) maxV = v;
        }
        const bad = !bkIsFiniteNumber(u) || !bkIsFiniteNumber(v) || u < 0 || u > 1 || v < 0 || v > 1;
        if (bad) {
          invalidCount++;
          if (invalid.length < BK_MAX_MARGIN_SAMPLES) {
            invalid.push({ layer: uvName, slot: slot, face: fi, loop: l,
              uv: [bkClean(u), bkClean(v)] });
          }
        }
      }
    }
    layerReports.push({
      layer: uvName,
      slots: slots,
      faces: usedFaces,
      checked_loops: checkedLoops,
      bounds: { min: [bkClean(minU), bkClean(minV)], max: [bkClean(maxU), bkClean(maxV)] },
      in_range: invalidCount === 0
    });
  }
  if (invalidCount > 0) {
    throw bkFail("SOURCE_UV_OUT_OF_RANGE",
      invalidCount + " used source UV coordinate(s) are non-finite or outside [0,1]",
      "Keep used source UVs finite inside [0,1] for Closest/REPEAT sampling; this first sample narrows the provable sampling range",
      { invalid_count: invalidCount, samples: invalid, layers: layerReports });
  }
  return { ok: true, layers: layerReports };
}

// ---------------------------------------------------------------------------
// UV topology, exact overlap, margins and sample centers
// ---------------------------------------------------------------------------

function bkReadUvTopology(me) {
  const nl = me.loops.length;
  const nf = me.polygons.length;
  const ne = me.edges.length;
  if (nf === 0 || nl === 0) {
    throw bkFail("EMPTY_MESH", "target mesh has no faces or loops",
      "Choose a MESH part with faces");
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
      throw bkFail("UV_CHECK_INCOMPLETE",
        "polygon " + fi + " has an invalid loop range",
        "Repair mesh topology before base-color baking",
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
    edgeVerts: edgeVerts, edgeFaces: edgeFaces,
    loopPoly: loopPoly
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

function bkTriangleRectOverlapMode(tx, ty, x0, x1, y0, y1) {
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

function bkTriangleCellOverlapMode(tr, i, j, resolution, scale) {
  const S = 1n << BigInt(scale);
  const R = BigInt(resolution);
  const tx = [tr.exX[0] * R, tr.exX[1] * R, tr.exX[2] * R];
  const ty = [tr.exY[0] * R, tr.exY[1] * R, tr.exY[2] * R];
  const x0 = BigInt(i) * S, x1 = BigInt(i + 1) * S;
  const y0 = BigInt(j) * S, y1 = BigInt(j + 1) * S;
  const exact = bkTriangleRectOverlapMode(tx, ty, x0, x1, y0, y1);
  if (exact !== 0) return exact;
  // Cycles rasterizes against cell boundaries offset by up to 0.002 px.
  const K = 500n;
  const bx0 = BigInt(i) * K * S - S, bx1 = BigInt(i + 1) * K * S + S;
  const by0 = BigInt(j) * K * S - S, by1 = BigInt(j + 1) * K * S + S;
  const btx = [tx[0] * K, tx[1] * K, tx[2] * K];
  const bty = [ty[0] * K, ty[1] * K, ty[2] * K];
  return bkTriangleRectOverlapMode(btx, bty, bx0, bx1, by0, by1) === 0 ? 0 : 2;
}

function bkTriangleCellInsetPositive(tr, i, j, resolution, scale) {
  const S = 1n << BigInt(scale);
  const R = BigInt(resolution);
  const K = 500n;
  const tx = [tr.exX[0] * R * K, tr.exX[1] * R * K, tr.exX[2] * R * K];
  const ty = [tr.exY[0] * R * K, tr.exY[1] * R * K, tr.exY[2] * R * K];
  const x0 = (BigInt(i) * K + 1n) * S, x1 = (BigInt(i + 1) * K - 1n) * S;
  const y0 = (BigInt(j) * K + 1n) * S, y1 = (BigInt(j + 1) * K - 1n) * S;
  if (x0 >= x1 || y0 >= y1) return false;
  return bkTriangleRectOverlapMode(tx, ty, x0, x1, y0, y1) === 1;
}

function bkCellHasInteriorOverlap(uvReport, i, j) {
  const resolution = uvReport.resolution;
  const u0 = i / resolution, u1 = (i + 1) / resolution;
  const v0 = j / resolution, v1 = (j + 1) / resolution;
  // Several triangles in one island can cover the same cell. The inset includes its center.
  for (let t = 0; t < uvReport.tris.length; t++) {
    const tr = uvReport.tris[t];
    if (!tr) continue;
    if (u1 <= tr.minU || u0 >= tr.maxU || v1 <= tr.minV || v0 >= tr.maxV) continue;
    if (bkTriangleCellInsetPositive(tr, i, j, resolution, uvReport.scale)) return true;
  }
  return false;
}

function bkBuildCoverageReport(plan, actual) {
  const groups = plan.groups;
  const expectedByGroup = actual && actual.groupExpected ? actual.groupExpected : null;
  const groupReports = [];
  const islandReports = [];
  for (let i = 0; i < plan.islandCount; i++) {
    islandReports.push({
      index: i,
      expected_pixels: 0,
      strict_center_pixels: 0,
      actual_hit_pixels: actual ? 0 : null,
      missing_hit_pixels: actual ? 0 : null,
      slots: [],
      groups: [],
      expected_equals_actual: actual ? true : null
    });
  }
  const slotMap = new Map();
  let totalExpected = 0;
  let totalStrict = 0;
  let totalVerificationSamples = 0;
  let totalActual = 0;
  let totalMissing = 0;
  for (let gi = 0; gi < groups.length; gi++) {
    const g = groups[gi];
    const expectedPixels = expectedByGroup ? expectedByGroup[gi] : g.expected_pixels;
    const actualHits = actual ? actual.groupActual[gi] : null;
    const missingHits = actual ? actual.groupMissing[gi] : null;
    totalExpected += expectedPixels;
    totalStrict += g.strict_center_pixels;
    totalVerificationSamples += g._samples.length;
    if (actual) {
      totalActual += actualHits;
      totalMissing += missingHits;
    }
    const islandRow = islandReports[g.island];
    islandRow.expected_pixels += expectedPixels;
    islandRow.strict_center_pixels += g.strict_center_pixels;
    if (islandRow.slots.indexOf(g.slot) === -1) islandRow.slots.push(g.slot);
    islandRow.groups.push(gi);
    if (actual) {
      islandRow.actual_hit_pixels += actualHits;
      islandRow.missing_hit_pixels += missingHits;
      if (actualHits !== expectedPixels || missingHits !== 0) islandRow.expected_equals_actual = false;
    }
    let slotRow = slotMap.get(g.slot);
    if (!slotRow) {
      slotRow = {
        slot: g.slot,
        expected_pixels: 0,
        strict_center_pixels: 0,
        actual_hit_pixels: actual ? 0 : null,
        missing_hit_pixels: actual ? 0 : null,
        groups: [],
        islands: [],
        expected_equals_actual: actual ? true : null
      };
      slotMap.set(g.slot, slotRow);
    }
    slotRow.expected_pixels += expectedPixels;
    slotRow.strict_center_pixels += g.strict_center_pixels;
    slotRow.groups.push(gi);
    if (slotRow.islands.indexOf(g.island) === -1) slotRow.islands.push(g.island);
    if (actual) {
      slotRow.actual_hit_pixels += actualHits;
      slotRow.missing_hit_pixels += missingHits;
      if (actualHits !== expectedPixels || missingHits !== 0) slotRow.expected_equals_actual = false;
    }
    groupReports.push({
      island: g.island,
      slot: g.slot,
      faces: g.faces,
      triangles: g.triangles,
      expected_pixels: expectedPixels,
      strict_center_pixels: g.strict_center_pixels,
      actual_hit_pixels: actualHits,
      missing_hit_pixels: missingHits,
      expected_equals_actual: actual ? (actualHits === expectedPixels && missingHits === 0) : null,
      samples_displayed: g._samples.length,
      samples_truncated: expectedPixels > g._samples.length,
      sample: g._samples.length > 0 ? g._samples[0] : null,
      verification_samples: g._samples.slice(),
      verification_sampling: g.verification_sampling
    });
  }
  const slotReports = Array.from(slotMap.values()).sort((a, b) => a.slot - b.slot);
  for (let i = 0; i < islandReports.length; i++) {
    islandReports[i].slots.sort((a, b) => a - b);
  }
  const referenceSamples = plan.referenceSamples;
  const displayTruncated = totalExpected > referenceSamples.length;
  return {
    policy: {
      geometric_coverage: "exact float32 target-UV positive-area triangle/pixel-cell coverage via integer half-plane ranges; a missing cell without a strict pixel center whose only overlap lies inside the 0.002 px Cycles raster boundary band is excluded from expected coverage",
      strict_centers: "exact float32 pixel centers are reported separately and use reference_samples",
      hit_mask: "unexpanded margin=0 CPU Cycles EMIT alpha > 0.5",
      boundary_hits: "margin=0 hits outside positive-area coverage within the 0.002 px Cycles raster boundary band are allowed and reported separately; dilation is never used for coverage",
      dilation_excluded: true,
      all_covered_pixels_checked: true,
      display_only: "global reference_samples and missing_examples are display lists capped for readability; verdict uses all pixels, islands and slots; groups[].verification_samples are unbounded by the global 24-point display cap and exist for Rust final-PNG color verification"
    },
    verification_sample_policy: {
      grouped_by: "island and slot (one verification_samples array per island/slot group)",
      max_samples_per_group: BK_MAX_ISLAND_SAMPLES,
      global_display_cap_applies_to_group_verification_samples: false,
      global_display_cap_only_for: "coverage.reference_samples",
      strict_center_range: "full strict-interior canvas pixel center range of the island/slot group; its count is reported exactly and full coverage/hit verdicts separately check every canvas pixel",
      candidate_pool: {
        description: "bounded representative pool generated from selected faces; not all strict interior pixel centers",
        per_triangle_max_rows: 12,
        row_selection: "up to 12 evenly spaced strict interior rows per triangle",
        per_row_max_points: 5,
        row_points: "leftmost, rightmost, middle, and left/right quarter positions from each triangle's exact strict interior row range",
        max_points_per_triangle: 60,
        deduplicated: true
      },
      selection: "distinct faces selected first (spatial farthest when more than the per-group cap), samples allocated round-robin across selected faces, then farthest-point spatial selection inside each selected face's bounded candidate_pool",
      color_proof_scope: "a stratified verification subset per group; not a claim that all pixels were externally decoded; full hit/coverage verdict separately checks every pixel"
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
      excluded_boundary_pixels: actual ? groups.reduce((n, g) => n + g.expected_pixels, 0) - totalExpected : null,
      strict_center_pixels: totalStrict,
      verification_sample_count: totalVerificationSamples,
      actual_hit_pixels: actual ? totalActual : null,
      missing_hit_pixels: actual ? totalMissing : null,
      raw_alpha_hit_pixels: actual ? actual.rawHits : null,
      boundary_hit_pixels: actual ? actual.boundaryHits : null,
      unexpected_hit_pixels: actual ? actual.unexpected : null,
      island_count: plan.islandCount,
      group_count: groups.length,
      slot_count: slotReports.length
    },
    islands: islandReports,
    slots: slotReports,
    groups: groupReports,
    checks: actual ? {
      complete: true,
      verified: true,
      expected_equals_actual: totalMissing === 0 && actual.unexpected === 0 && actual.conflicts === 0,
      unexpanded_hits: true,
      dilation_excluded: true
    } : {
      complete: true,
      verified: false,
      expected_equals_actual: false,
      unexpanded_hits: false,
      dilation_excluded: true
    },
    hit_mask: actual ? {
      type: "EMIT",
      device: "CPU",
      margin_px: 0,
      criterion: "alpha > 0.5",
      dilation_excluded: true
    } : null,
    missing_examples: actual ? actual.missingExamples : [],
    missing_examples_truncated: actual ? totalMissing > actual.missingExamples.length : false,
    unexpected_hit_examples: actual ? actual.unexpectedExamples : []
  };
}

function bkValidateTargetUv(me, targetUv, resolution, marginPx, slotPlans) {
  const layerIndex = bkFindUvLayer(me, targetUv);
  if (layerIndex < 0) {
    throw bkFail("UV_LAYER_NOT_FOUND",
      "target mesh '" + me.name + "' has no target UV layer '" + targetUv + "'",
      "Add or name the target UV layer before base-color baking",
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
      "Triangulate/repair the mesh before base-color baking");
  }
  const triLoops = new Int32Array(ntri * 3);
  const triPoly = new Int32Array(ntri);
  const triVerts = new Int32Array(ntri * 3);
  lt.foreach_get("loops", triLoops);
  lt.foreach_get("polygon_index", triPoly);
  lt.foreach_get("vertices", triVerts);
  const nv = me.vertices.length;
  const vertCoords = new Float64Array(nv * 3);
  if (nv > 0) me.vertices.foreach_get("co", vertCoords);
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
        "Repair the mesh before base-color baking",
        { triangle: ti, loops: [l0, l1, l2], vertices: [v0i, v1i, v2i], polygon: poly });
    }

    const ax = vertCoords[3 * v0i], ay = vertCoords[3 * v0i + 1], az = vertCoords[3 * v0i + 2];
    const bx = vertCoords[3 * v1i], by = vertCoords[3 * v1i + 1], bz = vertCoords[3 * v1i + 2];
    const cx = vertCoords[3 * v2i], cy = vertCoords[3 * v2i + 1], cz = vertCoords[3 * v2i + 2];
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
    tris[ti] = {
      ti: ti, poly: poly, l0: l0, l1: l1, l2: l2,
      u0: u0, v0: v0, u1: u1, v1: v1, u2: u2, v2: v2,
      signedArea: signedUv, ua: uvA,
      exX: exX, exY: exY, exSign: exSign, ccwX: ccwX, ccwY: ccwY,
      minU: Math.min(u0, u1, u2), maxU: Math.max(u0, u1, u2),
      minV: Math.min(v0, v1, v2), maxV: Math.max(v0, v1, v2)
    };
  }

  // Islands: faces connect across shared mesh edges with matching loop UVs.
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
      index: i, faces: 0, triangles: 0,
      minU: Infinity, maxU: -Infinity, minV: Infinity, maxV: -Infinity
    };
  }
  const faceSlot = new Int32Array(topo.nf);
  for (let fi = 0; fi < topo.nf; fi++) {
    const isl = islands[islandOfFace[fi]];
    isl.faces++;
    faceSlot[fi] = me.polygons[fi].material_index;
    const start = topo.polyStart[fi], total = topo.polyTotal[fi];
    for (let k = 0; k < total; k++) {
      const u = uvData[2 * (start + k)], v = uvData[2 * (start + k) + 1];
      if (u < isl.minU) isl.minU = u;
      if (u > isl.maxU) isl.maxU = u;
      if (v < isl.minV) isl.minV = v;
      if (v > isl.maxV) isl.maxV = v;
    }
  }

  const planBySlot = new Map();
  for (let i = 0; i < slotPlans.length; i++) planBySlot.set(slotPlans[i].slot, slotPlans[i]);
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
        _faces: [], _samples: [], _fallback: [],
        _strictMinI: resolution, _strictMaxI: -1,
        _strictMinJ: resolution, _strictMaxJ: -1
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
        twice_area: bkClean(geomTwiceArea[ti]),
        max_edge_squared: bkClean(geomMaxEdge2[ti])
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
    islandSegments[isl.index].push([tr.u0, tr.v0, tr.u1, tr.v1]);
    islandSegments[isl.index].push([tr.u1, tr.v1, tr.u2, tr.v2]);
    islandSegments[isl.index].push([tr.u2, tr.v2, tr.u0, tr.v0]);
    candidates.push(tr);
    const gid = ensureGroup(islandOfFace[tr.poly], faceSlot[tr.poly]);
    triGroup[ti] = gid;
    groups[gid].triangles++;
    faceTris[tr.poly].push(ti);
  }

  // Exact strict pixel-center coverage (UV center census and reference samples).
  for (let gi = 0; gi < groups.length; gi++) {
    groups[gi].expected_pixels = 0;
    groups[gi].strict_center_pixels = 0;
    groups[gi]._samples = [];
    groups[gi]._fallback = [];
    groups[gi]._strictMinI = resolution;
    groups[gi]._strictMaxI = -1;
    groups[gi]._strictMinJ = resolution;
    groups[gi]._strictMaxJ = -1;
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

  // Exact positive-area triangle/pixel-cell coverage matching CPU bake texel coverage.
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
        } else {
          expectedTri[idx] = ti;
        }
      }
    }
  }
  for (let idx = 0; idx < pixelCount; idx++) {
    const ti = expectedTri[idx];
    if (ti < 0) continue;
    const gid = triGroup[ti];
    if (gid < 0) continue;
    groups[gid].expected_pixels++;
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
        const iVals = [rr.i0, rr.i1, mid,
          Math.floor((rr.i0 + mid) / 2), Math.floor((mid + rr.i1) / 2)];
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

  function selectFacesForGroup(faceCandidates) {
    if (faceCandidates.length <= BK_MAX_ISLAND_SAMPLES) return faceCandidates.slice();
    const centers = new Map();
    for (let i = 0; i < faceCandidates.length; i++) {
      const fi = faceCandidates[i];
      centers.set(fi, [
        (strictFaceMinI[fi] + strictFaceMaxI[fi]) / 2,
        (strictFaceMinJ[fi] + strictFaceMaxJ[fi]) / 2
      ]);
    }
    const selected = [faceCandidates[0]];
    while (selected.length < BK_MAX_ISLAND_SAMPLES) {
      let bestFace = -1;
      let bestScore = -1;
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
        if (bestFace === -1 || minD > bestScore) {
          bestFace = fi;
          bestScore = minD;
        }
      }
      if (bestFace === -1) break;
      selected.push(bestFace);
    }
    return selected;
  }

  function pickGroupSamplesFromPool(pool, need, g, selectedKeys) {
    let added = 0;
    while (added < need) {
      let best = null;
      let bestScore = -1;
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
            const dx = c.pixel[0] - q.pixel[0];
            const dy = c.pixel[1] - q.pixel[1];
            const d = dx * dx + dy * dy;
            if (d < minD) minD = d;
          }
          score = minD;
        }
        if (best === null || score > bestScore) {
          best = c;
          bestScore = score;
        }
      }
      if (!best) break;
      const key = best.pixel[1] * resolution + best.pixel[0];
      selectedKeys.add(key);
      g._samples.push({ pixel: [best.pixel[0], best.pixel[1]], triangle: best.triangle });
      added++;
    }
    return added;
  }

  for (let gi = 0; gi < groups.length; gi++) {
    groups[gi]._selectedFaceCount = 0;
    groups[gi]._candidatePoolPoints = 0;
  }
  for (let gi = 0; gi < groups.length; gi++) {
    const g = groups[gi];
    if (g.strict_center_pixels === 0) continue;
    const faceCandidates = g._faces.filter((fi) => strictFacePixels[fi] > 0);
    if (faceCandidates.length === 0) continue;
    const selectedFaces = selectFacesForGroup(faceCandidates);
    const quotas = new Array(selectedFaces.length);
    for (let k = 0; k < quotas.length; k++) quotas[k] = 0;
    let remainingQuota = BK_MAX_ISLAND_SAMPLES;
    while (remainingQuota > 0) {
      let progressed = false;
      for (let k = 0; k < selectedFaces.length && remainingQuota > 0; k++) {
        quotas[k]++;
        remainingQuota--;
        progressed = true;
      }
      if (!progressed) break;
    }
    const pools = new Map();
    let poolPoints = 0;
    for (let k = 0; k < selectedFaces.length; k++) {
      const facePool = faceSamplePool(selectedFaces[k]);
      pools.set(selectedFaces[k], facePool);
      poolPoints += facePool.length;
    }
    g._selectedFaceCount = selectedFaces.length;
    g._candidatePoolPoints = poolPoints;
    const selectedKeys = new Set();
    for (let k = 0; k < selectedFaces.length; k++) {
      pickGroupSamplesFromPool(pools.get(selectedFaces[k]), quotas[k], g, selectedKeys);
    }
    const targetSamples = Math.min(BK_MAX_ISLAND_SAMPLES, g.strict_center_pixels);
    let progressed = true;
    while (g._samples.length < targetSamples && progressed) {
      progressed = false;
      for (let k = 0; k < selectedFaces.length && g._samples.length < targetSamples; k++) {
        if (pickGroupSamplesFromPool(pools.get(selectedFaces[k]), 1, g, selectedKeys) > 0) progressed = true;
      }
    }
  }

  const sourceUvCache = new Map();
  function getSourceUvData(name) {
    let data = sourceUvCache.get(name);
    if (!data) {
      const idx = bkFindUvLayer(me, name);
      data = idx >= 0 ? bkReadUvLayerData(me, idx) : null;
      sourceUvCache.set(name, data);
    }
    return data;
  }
  function makeCoverageSample(islandIndex, slotIndex, entry) {
    const tr = tris[entry.triangle];
    const i = entry.pixel[0], j = entry.pixel[1];
    const pu = (i + 0.5) / resolution, pv = (j + 0.5) / resolution;
    const plan = planBySlot.get(slotIndex) || null;
    let kind = null, material = null, imageName = null;
    let sourceLayer = null, sourceUv = null, constantLinear = null;
    if (plan) {
      kind = plan.base.kind;
      material = plan.material;
      if (kind === "constant") {
        const d = plan.base.default_value;
        constantLinear = [bkClean(d[0]), bkClean(d[1]), bkClean(d[2])];
      } else if (kind === "image_texture") {
        sourceLayer = plan.base.source_uv;
        imageName = plan.base.image_name;
        const srcData = getSourceUvData(sourceLayer);
        if (srcData) {
          const denom = (tr.v1 - tr.v2) * (tr.u0 - tr.u2) + (tr.u2 - tr.u1) * (tr.v0 - tr.v2);
          if (denom !== 0) {
            const w0 = ((tr.v1 - tr.v2) * (pu - tr.u2) + (tr.u2 - tr.u1) * (pv - tr.v2)) / denom;
            const w1 = ((tr.v2 - tr.v0) * (pu - tr.u2) + (tr.u0 - tr.u2) * (pv - tr.v2)) / denom;
            const w2 = 1 - w0 - w1;
            const su = w0 * srcData[2 * tr.l0] + w1 * srcData[2 * tr.l1] + w2 * srcData[2 * tr.l2];
            const sv = w0 * srcData[2 * tr.l0 + 1] + w1 * srcData[2 * tr.l1 + 1] + w2 * srcData[2 * tr.l2 + 1];
            sourceUv = [bkClean(su), bkClean(sv)];
          }
        }
      }
    }
    return {
      island: islandIndex,
      slot: slotIndex,
      face: tr.poly,
      triangle: tr.ti,
      pixel: [i, j],
      target_uv: [bkClean(pu), bkClean(pv)],
      base_color_kind: kind,
      source_uv_layer: sourceLayer,
      source_uv: sourceUv,
      constant_linear: constantLinear,
      material: material,
      image: imageName
    };
  }
  for (let gi = 0; gi < groups.length; gi++) {
    const g = groups[gi];
    const out = [];
    for (let si = 0; si < g._samples.length; si++) {
      out.push(makeCoverageSample(g.island, g.slot, g._samples[si]));
    }
    g._samples = out;
    const faceCandidates = g._faces.filter((fi) => strictFacePixels[fi] > 0);
    const coveredFaces = [];
    const triSet = new Set();
    let minI = resolution, maxI = -1, minJ = resolution, maxJ = -1;
    for (let si = 0; si < out.length; si++) {
      const s = out[si];
      if (coveredFaces.indexOf(s.face) === -1) coveredFaces.push(s.face);
      triSet.add(s.triangle);
      if (s.pixel[0] < minI) minI = s.pixel[0];
      if (s.pixel[0] > maxI) maxI = s.pixel[0];
      if (s.pixel[1] < minJ) minJ = s.pixel[1];
      if (s.pixel[1] > maxJ) maxJ = s.pixel[1];
    }
    coveredFaces.sort((a, b) => a - b);
    const candidateBounds = g.strict_center_pixels > 0 ? {
      min_pixel: [g._strictMinI, g._strictMinJ],
      max_pixel: [g._strictMaxI, g._strictMaxJ]
    } : null;
    g.verification_sampling = {
      policy: "per island-slot group; strict interior canvas pixel centers only; distinct faces selected first (spatially farthest when more than max), samples allocated round-robin across selected faces, then farthest-point spatial selection within each selected face's bounded candidate_pool",
      strict_center_range: "all strict interior canvas pixel centers belonging to this island/slot group (full range counted for emptiness and display/reference coverage; not enumerated as the selection pool)",
      candidate_pool: {
        description: "bounded representative pool generated for the selected faces; not all strict interior pixel centers",
        per_triangle_max_rows: 12,
        row_selection: "up to 12 evenly spaced strict interior rows per triangle",
        per_row_max_points: 5,
        row_points: "leftmost, rightmost, middle, and left/right quarter positions from each triangle's exact strict interior row range",
        max_points_per_triangle: 60,
        deduplicated: true,
        selected_face_count: g._selectedFaceCount,
        generated_candidate_points: g._candidatePoolPoints
      },
      candidate_bounds: candidateBounds,
      max_samples_per_group: BK_MAX_ISLAND_SAMPLES,
      selected_samples: out.length,
      strict_center_pixels: g.strict_center_pixels,
      faces_with_strict_centers: faceCandidates.length,
      faces_covered: coveredFaces,
      all_faces_with_strict_centers_covered: faceCandidates.length === coveredFaces.length,
      distinct_triangles: triSet.size,
      selected_pixel_bounds: out.length > 0 ? {
        min_pixel: [minI, minJ], max_pixel: [maxI, maxJ]
      } : null,
      color_proof_scope: "stratified verification subset only, not full-group color proof; full hit/coverage verdict separately checks every pixel"
    };
  }
  const referenceSamples = [];
  for (let round = 0; round < BK_MAX_ISLAND_SAMPLES && referenceSamples.length < BK_MAX_READBACK_SAMPLES; round++) {
    for (let gi = 0; gi < groups.length && referenceSamples.length < BK_MAX_READBACK_SAMPLES; gi++) {
      const g = groups[gi];
      if (g._samples.length > round) referenceSamples.push(g._samples[round]);
    }
  }

  // Out-of-bounds corners.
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

  // Island gap and minimum margin.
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

  // Exact positive-area overlap across all slots/faces.
  const overlapSamples = [];
  let overlapPairs = 0, overlapFacesCount = 0, overlapIslandPairs = 0;
  let totalAreaUv = 0, maxAreaUv = 0;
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
          triangle_a: ta.ti, triangle_b: tb.ti,
          face_a: ta.poly, face_b: tb.poly,
          island_a: ia, island_b: ib,
          area_uv: bkClean(area),
          area_px: bkClean(area * resolution * resolution)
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
  for (let i = 0; i < islandCount; i++) {
    if (islandStrict[i] === 0) emptyIslands.push(i);
  }
  const coveragePlan = {
    resolution: resolution,
    islandCount: islandCount,
    groups: groups,
    referenceSamples: referenceSamples,
    planBySlot: planBySlot,
    triGroup: triGroup,
    expectedTri: expectedTri,
    conflictCount: conflictCount
  };
  const coverageReport = bkBuildCoverageReport(coveragePlan, null);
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
        triangle_count: geomCount,
        face_count: geomFaceSet.size,
        island_count: geomIslandSet.size,
        faces: Array.from(geomFaceSet).sort((a, b) => a - b),
        islands: Array.from(geomIslandSet).sort((a, b) => a - b),
        samples: geomSamples,
        samples_truncated: geomCount > geomSamples.length,
        relative_area_epsilon: BK_GEOMETRY_REL_AREA_EPS
      }
    },
    degenerate_uv: degCount,
    degenerate_uv_faces: Array.from(degenerateFaces).sort((a, b) => a - b),
    out_of_bounds: {
      face_count: oobFaces.size,
      loop_count: oobLoops,
      max_overflow_px: oobSamples.length ? Math.max(...oobSamples.map((s) => s.overflow_px)) : 0,
      samples: oobSamples
    },
    overlap: {
      pair_count: overlapPairs,
      face_count: overlapFacesCount,
      island_pair_count: overlapIslandPairs,
      total_area_uv: bkClean(totalAreaUv),
      total_area_px: bkClean(totalAreaUv * resolution * resolution),
      max_area_uv: bkClean(maxAreaUv),
      samples: overlapSamples
    },
    islands: {
      count: islandCount,
      empty_count: emptyIslands.length,
      empty: emptyIslands,
      empty_groups: emptyGroups,
      items: islands.map((isl) => ({
        index: isl.index,
        faces: isl.faces,
        triangles: isl.triangles,
        expected_pixels: islandExpected[isl.index],
        strict_center_pixels: islandStrict[isl.index],
        slots: groups.filter((g) => g.island === isl.index).map((g) => g.slot).sort((a, b) => a - b),
        bounds: {
          min: [bkClean(isl.minU), bkClean(isl.minV)],
          max: [bkClean(isl.maxU), bkClean(isl.maxV)]
        }
      }))
    },
    margin: {
      border_px: borderPx,
      island_gap_px: islandGapPx,
      island_gap_pair: islandGapPair,
      min_px: marginMinPx,
      required_px: marginPx,
      tolerance_px: bkClean(marginTolPx)
    },
    coverage: coverageReport,
    checks: checks
  };
  return {
    report: report, topo: topo, islands: islands, tris: tris,
    candidateCount: candidates.length, scale: exactScale,
    coveragePlan: coveragePlan, faceSlot: faceSlot, islandOfFace: islandOfFace,
    resolution: resolution
  };
}

function bkVerifyBakeCoverage(uvReport, hitMask) {
  const plan = uvReport.coveragePlan;
  const resolution = plan.resolution;
  const pixelCount = resolution * resolution;
  const groups = plan.groups;
  const groupActual = new Int32Array(groups.length);
  const groupMissing = new Int32Array(groups.length);
  const groupExpected = new Int32Array(groups.length);
  for (let gi = 0; gi < groups.length; gi++) groupExpected[gi] = groups[gi].expected_pixels;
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
        const tr = uvReport.tris[ti];
        const i = idx % resolution, j = Math.floor(idx / resolution);
        if (!bkCellHasInteriorOverlap(uvReport, i, j)) {
          groupExpected[gid]--;
        } else {
          groupMissing[gid]++;
          missingTotal++;
          if (missingExamples.length < BK_MAX_MISSING_SAMPLES) {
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
      }
      continue;
    }
    if (!hit) continue;
    const i = idx % resolution, j = Math.floor(idx / resolution);
    const cellMinU = i / resolution, cellMaxU = (i + 1) / resolution;
    const cellMinV = j / resolution, cellMaxV = (j + 1) / resolution;
    const boundaryPadUv = 0.004 / resolution;
    let positiveTri = -1, boundaryTri = -1;
    for (let t = 0; t < uvReport.tris.length; t++) {
      const tr = uvReport.tris[t];
      if (tr === null) continue;
      if (cellMaxU < tr.minU - boundaryPadUv || cellMinU > tr.maxU + boundaryPadUv ||
          cellMaxV < tr.minV - boundaryPadUv || cellMinV > tr.maxV + boundaryPadUv) continue;
      const mode = bkTriangleCellOverlapMode(tr, i, j, resolution, uvReport.scale);
      if (mode === 1) {
        positiveTri = tr.ti;
        break;
      }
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
  const actual = {
    rawHits: rawHits,
    boundaryHits: boundaryHits,
    unexpected: unexpected,
    conflicts: plan.conflictCount,
    groupActual: groupActual,
    groupMissing: groupMissing,
    groupExpected: groupExpected,
    missingExamples: missingExamples,
    unexpectedExamples: unexpectedExamples
  };
  const report = bkBuildCoverageReport(plan, actual);
  if (uvReport.report && uvReport.report.islands && uvReport.report.islands.items) {
    for (let i = 0; i < report.islands.length && i < uvReport.report.islands.items.length; i++) {
      uvReport.report.islands.items[i].expected_pixels = report.islands[i].expected_pixels;
    }
  }
  const ok = missingTotal === 0 && unexpected === 0 && plan.conflictCount === 0 &&
    report.checks.expected_equals_actual;
  return {
    ok: ok,
    actual_hit_pixels: actualTotal,
    missing_hit_pixels: missingTotal,
    boundary_hit_pixels: boundaryHits,
    unexpected_hit_pixels: unexpected,
    raw_alpha_hit_pixels: rawHits,
    report: report
  };
}

// ---------------------------------------------------------------------------
// Temporary material rewrite, CPU EMIT bake and sRGB PNG output
// ---------------------------------------------------------------------------

function bkFindTempNodeByName(nt, name, typeId) {
  const node = nt.nodes.get(name);
  if (node && (!typeId || node.bl_idname === typeId)) return node;
  let match = null;
  for (const n of nt.nodes) {
    if ((!typeId || n.bl_idname === typeId) && (!match || n.name === name)) match = n;
  }
  return match;
}

function bkMakeTempMaterial(liveMat, plan, targetImage) {
  const temp = liveMat.copy();
  const nt = temp.node_tree;
  const output = bkFindTempNodeByName(nt, plan.output_node, "ShaderNodeOutputMaterial");
  const principled = bkFindTempNodeByName(nt, plan.principled_node, "ShaderNodeBsdfPrincipled");
  if (!output || !principled) {
    throw bkFail("UNSUPPORTED_MATERIAL", "could not copy live material '" + liveMat.name + "' graph",
      "Repair the material node tree", { material: liveMat.name });
  }
  const emission = nt.nodes.new("ShaderNodeEmission");
  emission.name = "BK_BaseColorEmission";
  emission.inputs.get("Strength").default_value = 1.0;
  const bc = principled.inputs.get("Base Color");
  if (plan.base.kind === "constant") {
    const def = plan.base.default_value;
    emission.inputs.get("Color").default_value = [def[0], def[1], def[2], 1];
  } else {
    if (!bc || !bc.links || bc.links.length !== 1) {
      throw bkFail("UNSUPPORTED_MATERIAL", "Base Color link changed while preparing material '" + liveMat.name + "'",
        "Keep the live graph stable during the bake", { material: liveMat.name });
    }
    nt.links.new(bc.links[0].from_socket, emission.inputs.get("Color"));
  }
  const surface = output.inputs.get("Surface");
  for (const link of Array.from(surface.links)) nt.links.remove(link);
  nt.links.new(emission.outputs.get("Emission"), surface);
  const targetNode = nt.nodes.new("ShaderNodeTexImage");
  targetNode.name = "BK_BaseColorTarget";
  targetNode.image = targetImage;
  for (const n of nt.nodes) n.select = false;
  targetNode.select = true;
  nt.nodes.active = targetNode;
  return temp;
}

function bkLinearToSrgb(v) {
  let c = v;
  if (!bkIsFiniteNumber(c)) c = 0;
  if (c < 0) c = 0;
  if (c > 1) c = 1;
  if (c <= 0.0031308) return 12.92 * c;
  return 1.055 * Math.pow(c, 1 / 2.4) - 0.055;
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
        "cannot inspect output path '" + outputPath + "': " +
          String(err && err.message ? err.message : err),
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
        "Use a new external .png file path",
        { output: outputPath, phase: phase, stat: outStat });
    }
    throw bkFail("OUTPUT_EXISTS",
      "output PNG already exists: " + outputPath,
      "Use a new external PNG path in a new output directory; failures never overwrite an existing PNG",
      { output: outputPath, phase: phase });
  }
  const parent = bkOutputDirname(outputPath);
  let parentStat = null;
  try {
    parentStat = fs.stat(parent);
  } catch (err) {
    throw bkFail("OUTPUT_UNCHECKABLE",
      "cannot inspect output directory '" + parent + "': " +
        String(err && err.message ? err.message : err),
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
    output: outputPath,
    parent: String(parentStat.path || parent),
    checked: true,
    exists: false,
    phase: phase
  };
}

async function bkRunBaseColor(rawParams) {
  const p = bkResolveBaseColorParams(rawParams);
  const target = bkResolveMeshPart(p.part);
  const me = target.data;
  if (!me || me.polygons.length === 0 || me.loops.length === 0) {
    throw bkFail("EMPTY_MESH", "target part '" + p.part + "' has no faces or loops",
      "Choose a MESH part with faces");
  }
  const modifierReport = bkValidateModifiers(target, p.part);
  const shapeKeyReport = bkValidateNoShapeKeys(target, p.part);
  const transformReport = bkValidateTransform(target, p.part);
  const uvNames = bkUvLayerNames(me);
  const targetUvIndex = bkFindUvLayer(me, p.target_uv);
  if (targetUvIndex < 0) {
    throw bkFail("UV_LAYER_NOT_FOUND",
      "target mesh '" + me.name + "' has no target UV layer '" + p.target_uv + "'",
      "Add or name the target UV layer before base-color baking",
      { target_uv: p.target_uv, uv_layers: uvNames });
  }
  const usedSlots = bkCollectUsedSlots(target);
  const slotPlans = [];
  for (let i = 0; i < usedSlots.length; i++) {
    const s = usedSlots[i];
    const plan = bkInspectMaterial(s.material, s.index, uvNames);
    slotPlans.push(plan);
  }
  const sourceUvRange = bkValidateSourceUvRange(me, slotPlans);
  const uvReport = bkValidateTargetUv(me, p.target_uv, p.resolution, p.margin_px, slotPlans);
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
    details: { empty: uvReport.report.islands.empty, empty_groups: uvReport.report.islands.empty_groups,
      islands: uvReport.report.islands.count }
  });
  if (!uvReport.report.checks.complete) failures.push({
    code: "UV_CHECK_INCOMPLETE",
    message: "target UV/geometry validation did not complete",
    details: uvReport.report.checks
  });
  if (failures.length > 0) {
    const primary = failures[0];
    throw bkFail(primary.code, primary.message,
      "Repair the target geometry/UV layer before base-color baking",
      {
        violations: failures,
        checks: uvReport.report.checks,
        uv: uvReport.report,
        target_uv: p.target_uv,
        slots: slotPlans,
        modifiers: modifierReport,
        shape_keys: shapeKeyReport,
        source_uv_range: sourceUvRange
      });
  }
  const outputPreflight = bkValidateNewOutput(p.output, "preflight");

  const sourceUvs = [];
  for (let i = 0; i < slotPlans.length; i++) {
    if (slotPlans[i].base.source_uv && sourceUvs.indexOf(slotPlans[i].base.source_uv) === -1) {
      sourceUvs.push(slotPlans[i].base.source_uv);
    }
  }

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

    const tempMesh = me.copy();
    created.meshes.push(tempMesh);
    let maxSlot = 0;
    for (let i = 0; i < slotPlans.length; i++) if (slotPlans[i].slot > maxSlot) maxSlot = slotPlans[i].slot;
    while (tempMesh.materials.length <= maxSlot) tempMesh.materials.append(null);
    const bakeImg = D.images.new("BK_BaseColorLinear", p.resolution, p.resolution, { alpha: true, float_buffer: true });
    bakeImg.colorspace_settings.name = "Non-Color";
    created.images.push(bakeImg);

    const slotTargetSummary = [];
    for (let i = 0; i < slotPlans.length; i++) {
      const plan = slotPlans[i];
      const liveMat = usedSlots[i].material;
      const tempMat = bkMakeTempMaterial(liveMat, plan, bakeImg);
      created.materials.push(tempMat);
      if (plan.slot < tempMesh.materials.length) tempMesh.materials[plan.slot] = tempMat;
      const info = plan.base.image_info;
      slotTargetSummary.push({
        slot: plan.slot,
        material: plan.material,
        base_color_kind: plan.base.kind,
        source_uv: plan.base.source_uv,
        image: plan.base.image_name,
        image_size: plan.base.image_size,
        image_filepath: plan.base.image_filepath,
        image_resolved_path: plan.base.image_resolved_path,
        image_checks: info ? {
          source: info.source,
          packed: info.packed,
          dirty: info.dirty,
          file_format: info.file_format,
          depth: info.depth,
          channels: info.channels,
          is_float: info.is_float,
          colorspace: info.colorspace,
          tiles: info.tiles,
          file_path: info.stat.path,
          file_kind: info.stat.kind,
          file_bytes: info.stat.bytes,
          file_modified_at: info.stat.modified_at
        } : null,
        texture_sampling: info ? {
          projection: plan.base.projection,
          interpolation: plan.base.interpolation,
          extension: plan.base.extension
        } : null,
        default_value: plan.base.default_value,
        target_image_node: "BK_BaseColorTarget",
        target_image: bakeImg.name
      });
    }
    if (p.target_uv) {
      tempMesh.uv_layers.active_index = targetUvIndex;
      for (let i = 0; i < tempMesh.uv_layers.length; i++) {
        tempMesh.uv_layers[i].active_render = (i === targetUvIndex);
      }
    }
    const tempObj = D.objects.new("BK_BaseColorTemp", tempMesh);
    tempObj.matrix_world = target.matrix_world;
    C.scene.collection.objects.link(tempObj);
    created.objects.push(tempObj);
    for (const ob of C.scene.objects) ob.select_set(ob === tempObj);
    C.view_layer.objects.active = tempObj;

    C.scene.render.engine = "CYCLES";
    C.scene.cycles.device = "CPU";
    C.scene.cycles.samples = 1;
    try { C.scene.cycles.use_denoising = false; } catch (err) {}
    if (prevMode && prevMode !== "OBJECT") {
      try { bpy.ops.object.mode_set({ mode: "OBJECT" }); } catch (err) {}
    }
    C.view_layer.update();
    const pixelCount = p.resolution * p.resolution;
    const hitOperatorResult = bpy.ops.object.bake({
      type: "EMIT",
      margin: 0,
      use_clear: true,
      target: "IMAGE_TEXTURES",
      use_selected_to_active: false
    });
    const hitResultList = Array.from(hitOperatorResult || []);
    if (hitResultList.indexOf("FINISHED") === -1) {
      throw bkFail("BAKE_FAILED",
        "Cycles CPU EMIT unexpanded hit bake did not return FINISHED (got " + bkFormatValue(hitResultList) + ")",
        "Check the temporary emission material graph and Cycles CPU availability",
        { operator_result: hitResultList, phase: "unexpanded_hit_mask" });
    }
    let hitLinear = new Float32Array(bakeImg.pixels);
    const hitMask = new Uint8Array(pixelCount);
    for (let i = 0; i < pixelCount; i++) {
      hitMask[i] = hitLinear[4 * i + 3] > 0.5 ? 1 : 0;
    }
    hitLinear = null;
    const coverageResult = bkVerifyBakeCoverage(uvReport, hitMask);
    uvReport.report.coverage = coverageResult.report;
    uvReport.report.checks.coverage_ok = coverageResult.ok;
    if (!coverageResult.ok) {
      throw bkFail("BAKE_COVERAGE_FAILED",
        "unexpanded CPU EMIT hits do not match exact geometric coverage",
        "Check unsupported geometry/material sampling and inspect coverage.missing_examples/unexpected_hit_examples",
        {
          checks: coverageResult.report.checks,
          totals: coverageResult.report.totals,
          coverage: coverageResult.report,
          target_uv: uvReport.report
        });
    }
    let finalResultList = hitResultList;
    if (p.margin_px > 0) {
      const finalOperatorResult = bpy.ops.object.bake({
        type: "EMIT",
        margin: p.margin_px,
        use_clear: true,
        target: "IMAGE_TEXTURES",
        use_selected_to_active: false
      });
      finalResultList = Array.from(finalOperatorResult || []);
      if (finalResultList.indexOf("FINISHED") === -1) {
        throw bkFail("BAKE_FAILED",
          "Cycles CPU EMIT dilated bake did not return FINISHED (got " + bkFormatValue(finalResultList) + ")",
          "Check the temporary emission material graph and Cycles CPU availability",
          { operator_result: finalResultList, phase: "final_margin_bake", margin_px: p.margin_px });
      }
    }
    for (let i = 0; i < slotPlans.length; i++) {
      const plan = slotPlans[i];
      if (plan.base.image_info) {
        bkVerifyImageFileUnchanged(plan.base.image_info, plan.material, plan.slot);
      }
    }
    const outputPostBake = bkValidateNewOutput(p.output, "post_bake");

    const linear = new Float32Array(bakeImg.pixels);
    const encoded = new Float32Array(pixelCount * 4);
    for (let i = 0; i < pixelCount; i++) {
      encoded[4 * i] = bkLinearToSrgb(linear[4 * i]);
      encoded[4 * i + 1] = bkLinearToSrgb(linear[4 * i + 1]);
      encoded[4 * i + 2] = bkLinearToSrgb(linear[4 * i + 2]);
      encoded[4 * i + 3] = 1.0;
    }
    const outImg = D.images.new("BK_BaseColorEncoded", p.resolution, p.resolution, { alpha: true });
    outImg.colorspace_settings.name = "sRGB";
    outImg.pixels.foreach_set(encoded);
    created.images.push(outImg);

    const sourceImages = [];
    for (let i = 0; i < slotTargetSummary.length; i++) {
      const row = slotTargetSummary[i];
      if (!row.image_checks) continue;
      sourceImages.push({
        slot: row.slot,
        material: row.material,
        source_uv: row.source_uv,
        image: row.image,
        file_path: row.image_checks.file_path,
        file_bytes: row.image_checks.file_bytes,
        file_modified_at: row.image_checks.file_modified_at,
        file_format: row.image_checks.file_format,
        depth: row.image_checks.depth,
        colorspace: row.image_checks.colorspace,
        sampling: row.texture_sampling,
        verified_after_bake: true
      });
    }
    const allOk =
      coverageResult.ok &&
      uvReport.report.checks.nondegenerate_geometry &&
      uvReport.report.checks.complete &&
      uvReport.report.checks.no_degenerate_uv &&
      uvReport.report.checks.in_bounds &&
      uvReport.report.checks.no_overlap &&
      uvReport.report.checks.margin_ok &&
      uvReport.report.checks.no_empty_islands &&
      sourceUvRange.ok &&
      modifierReport.length === 0 &&
      shapeKeyReport.count === 0 &&
      uvReport.report.coverage.checks.expected_equals_actual;
    const result = {
      report: {
        transform: transformReport,
        modifiers: { count: modifierReport.length, items: modifierReport },
        shape_keys: shapeKeyReport,
        materials: {
          slots: slotTargetSummary,
          source_uvs: sourceUvs,
          source_images: sourceImages,
          source_uv_sampling: sourceUvRange,
          supported: true,
          live_graph_read: true
        },
        target_uv: uvReport.report,
        output: {
          path: p.output,
          width: p.resolution,
          height: p.resolution,
          bit_depth: 8,
          encoding: "srgb",
          out_of_range: "clamp_linear_0_1",
          alpha: "opaque",
          channels: "RGBA",
          background: "black",
          external_decode_required: true,
          decoded_within_script: false,
          output_check_preflight: outputPreflight,
          output_check_post_bake: outputPostBake
        },
        verification: {
          final_png: {
            decoded_within_script: false,
            external_decode_required: true,
            note: "all_ok covers live graph, geometry, UV and unexpanded hit coverage; decode this PNG independently for constants and known source UVs"
          },
          scene_restore: {
            checked_within_script: false,
            external_snapshot_required: true
          },
          coverage: {
            geometric: "exact strict float32 target-UV pixel centers",
            actual_hits: "margin=0 CPU Cycles EMIT alpha > 0.5",
            dilation_excluded: true,
            all_covered_pixels_checked: true
          }
        },
        checks: {
          complete: true,
          supported_materials: true,
          supported_images: true,
          source_images_verified_after_bake: true,
          modifiers_ok: modifierReport.length === 0,
          shape_keys_ok: shapeKeyReport.count === 0,
          source_uvs_locked: true,
          source_uv_sampling_ok: sourceUvRange.ok,
          transform_ok: true,
          nondegenerate_geometry: uvReport.report.checks.nondegenerate_geometry,
          uv_complete: uvReport.report.checks.complete,
          no_degenerate_uv: uvReport.report.checks.no_degenerate_uv,
          in_bounds: uvReport.report.checks.in_bounds,
          no_overlap: uvReport.report.checks.no_overlap,
          margin_ok: uvReport.report.checks.margin_ok,
          no_empty_islands: uvReport.report.checks.no_empty_islands,
          coverage_complete: coverageResult.ok,
          coverage_expected_actual_match: uvReport.report.coverage.checks.expected_equals_actual,
          all_ok: allOk
        }
      }
    };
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
    result.mesh = {
      name: me.name,
      id: bkSimpleProp(me, "bk_id"),
      vertices: me.vertices.length,
      loops: me.loops.length,
      faces: me.polygons.length,
      triangles: uvReport.report.triangles,
      users_before: me.users,
      users_after: me.users
    };
    result.derived = {
      target_uv: p.target_uv,
      source_uvs: sourceUvs,
      source_uv_sampling: sourceUvRange,
      source_images: sourceImages,
      modifiers: modifierReport,
      shape_keys: shapeKeyReport,
      slots: slotTargetSummary,
      transform: transformReport,
      bake: {
        engine: "CYCLES",
        device: "CPU",
        type: "EMIT",
        resolution: p.resolution,
        margin_px: p.margin_px,
        hit_mask_margin_px: 0,
        hit_mask_operator_result: hitResultList,
        operator_result: finalResultList,
        target_image: bakeImg.name,
        dilation_excluded_from_coverage: true,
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
  return await bkRunBaseColor(params === undefined ? {} : params);
} catch (err) {
  if (err && err.bkBaseColor) return bkFailure(err);
  throw err;
}
