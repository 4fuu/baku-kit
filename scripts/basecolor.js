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
const BK_TRANSFORM_TOL = 1e-5;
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
  if (!surface || !surface.is_linked || !surface.links || surface.links.length !== 1) {
    throw bkFail("UNSUPPORTED_MATERIAL",
      "material '" + mat.name + "' in slot " + slotIndex + " has no single Surface link",
      "Connect the active Material Output Surface directly to a Principled BSDF",
      { slot: slotIndex, material: mat.name, reason: "surface_not_linked" });
  }
  const surfaceLink = surface.links[0];
  const principled = surfaceLink.from_node;
  if (!principled || principled.bl_idname !== "ShaderNodeBsdfPrincipled") {
    throw bkFail("UNSUPPORTED_MATERIAL",
      "material '" + mat.name + "' in slot " + slotIndex + " Surface is linked from " +
        (principled ? principled.bl_idname : "null") + ", not a Principled BSDF",
      "Use a direct Principled BSDF Surface connection; mix shaders and other shaders are unsupported",
      { slot: slotIndex, material: mat.name, reason: "non_principled_surface",
        source_type: principled ? principled.bl_idname : null });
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
  if (links.length === 0) {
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
      image_resolved_path: null
    };
  } else {
    if (links.length !== 1) {
      throw bkFail("UNSUPPORTED_MATERIAL",
        "material '" + mat.name + "' Base Color has multiple links",
        "Use one unambiguous Base Color source",
        { slot: slotIndex, material: mat.name, reason: "multiple_base_color_links" });
    }
    const srcNode = links[0].from_node;
    const srcSocket = links[0].from_socket;
    if (!srcNode || srcNode.bl_idname !== "ShaderNodeTexImage" || !srcSocket || srcSocket.name !== "Color") {
      throw bkFail("UNSUPPORTED_MATERIAL",
        "material '" + mat.name + "' Base Color is linked from " +
          (srcNode ? srcNode.bl_idname : "null") + " (unsupported for the first sample)",
        "Connect Base Color directly to an Image Texture Color output or use a constant Base Color",
        { slot: slotIndex, material: mat.name, reason: "unsupported_base_color_node",
          source_type: srcNode ? srcNode.bl_idname : null,
          source_socket: srcSocket ? srcSocket.name : null });
    }
    const img = srcNode.image;
    if (!img) {
      throw bkFail("UNSUPPORTED_MATERIAL",
        "material '" + mat.name + "' Base Color Image Texture has no image",
        "Load the source texture into the live image datablock",
        { slot: slotIndex, material: mat.name, reason: "missing_image" });
    }
    let width = 0, height = 0;
    try { width = Number(img.size[0]); height = Number(img.size[1]); } catch (err) {}
    let resolvedPath = img.filepath;
    try { resolvedPath = bpy.path.abspath(img.filepath); } catch (err) {}
    if (!(width > 0) || !(height > 0)) {
      throw bkFail("MISSING_TEXTURE",
        "material '" + mat.name + "' Base Color image '" + img.name + "' has no readable pixels",
        "Repair or copy the texture into the delivery directory before baking",
        { slot: slotIndex, material: mat.name, image: img.name,
          filepath: img.filepath, resolved_path: resolvedPath });
    }
    const vectorIn = srcNode.inputs.get("Vector");
    if (!vectorIn || !vectorIn.is_linked || !vectorIn.links || vectorIn.links.length !== 1) {
      throw bkFail("AMBIGUOUS_SOURCE_UV",
        "material '" + mat.name + "' image texture '" + srcNode.name + "' uses an implicit texture coordinate",
        "Connect its Vector input to an explicit ShaderNodeUVMap source layer",
        { slot: slotIndex, material: mat.name, node: srcNode.name, reason: "implicit_source_uv" });
    }
    const vecNode = vectorIn.links[0].from_node;
    if (!vecNode || vecNode.bl_idname !== "ShaderNodeUVMap") {
      throw bkFail("UNSUPPORTED_MATERIAL",
        "material '" + mat.name + "' image texture Vector is driven by " +
          (vecNode ? vecNode.bl_idname : "null"),
        "Connect the Image Texture Vector directly from a UV Map node",
        { slot: slotIndex, material: mat.name, reason: "unsupported_uv_source",
          source_type: vecNode ? vecNode.bl_idname : null });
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
    base = {
      kind: "image_texture",
      default_value: null,
      source_uv: uvName,
      texture_node: srcNode.name,
      uv_node: vecNode.name,
      image_name: img.name,
      image_size: [width, height],
      image_filepath: img.filepath,
      image_resolved_path: resolvedPath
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

function bkTriangleSampleCenters(tr, resolution, scale, maxCount) {
  const verts = bkCcwUvVerts(tr);
  const minY = Math.min(verts[1], verts[3], verts[5]);
  const maxY = Math.max(verts[1], verts[3], verts[5]);
  let j0 = Math.floor(minY * resolution - 0.5) - 1;
  let j1 = Math.ceil(maxY * resolution - 0.5) + 1;
  if (j0 < 0) j0 = 0;
  if (j1 >= resolution) j1 = resolution - 1;
  const rows = [];
  const span = j1 - j0;
  if (span >= 0) {
    const fractions = [0.25, 0.5, 0.75];
    for (let fi = 0; fi < fractions.length; fi++) {
      const j = Math.round(j0 + span * fractions[fi]);
      if (j >= j0 && j <= j1 && rows.indexOf(j) === -1) rows.push(j);
    }
    if (rows.indexOf(j0) === -1) rows.push(j0);
    if (rows.indexOf(j1) === -1) rows.push(j1);
    rows.sort((a, b) => a - b);
  }
  const out = [];
  const padPx = 1e-6;
  for (let ri = 0; ri < rows.length && out.length < maxCount; ri++) {
    const j = rows[ri];
    const y = (j + 0.5) / resolution;
    const interval = bkRowInterval(verts, y);
    if (interval === null) continue;
    const L = interval[0], U = interval[1];
    if (L > U + 1e-12) continue;
    let i0 = Math.floor(L * resolution - 0.5 - padPx) + 1;
    if (i0 < 0) i0 = 0;
    let i1 = Math.ceil(U * resolution - 0.5 + padPx) - 1;
    if (i1 >= resolution) i1 = resolution - 1;
    const candidates = [];
    if (i0 <= i1) {
      candidates.push(i0);
      if (i1 !== i0) candidates.push(i1);
      const mid = Math.floor((i0 + i1) / 2);
      if (candidates.indexOf(mid) === -1) candidates.push(mid);
    }
    for (let ci = 0; ci < candidates.length && out.length < maxCount; ci++) {
      const i = candidates[ci];
      if (!bkExactPointStrictInTri(tr.exX, tr.exY, tr.exSign, i, j, resolution, scale)) continue;
      out.push({
        triangle: tr.ti,
        face: tr.poly,
        pixel: [i, j],
        uv: [(i + 0.5) / resolution, (j + 0.5) / resolution]
      });
    }
  }
  return out;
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

function bkValidateTargetUv(me, targetUv, resolution, marginPx) {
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
  lt.foreach_get("loops", triLoops);
  lt.foreach_get("polygon_index", triPoly);
  const tris = new Array(ntri);
  const degenerateFaces = new Set();
  let degCount = 0;
  for (let ti = 0; ti < ntri; ti++) {
    const l0 = triLoops[3 * ti], l1 = triLoops[3 * ti + 1], l2 = triLoops[3 * ti + 2];
    const poly = triPoly[ti];
    if (l0 < 0 || l1 < 0 || l2 < 0 || l0 >= topo.nl || l1 >= topo.nl || l2 >= topo.nl ||
        poly < 0 || poly >= topo.nf) {
      throw bkFail("UV_CHECK_INCOMPLETE",
        "loop triangle " + ti + " has invalid loop or polygon indices",
        "Repair the mesh before base-color baking",
        { triangle: ti, loops: [l0, l1, l2], polygon: poly });
    }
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
    tris[ti] = {
      ti: ti, poly: poly,
      u0: u0, v0: v0, u1: u1, v1: v1, u2: u2, v2: v2,
      signedArea: signedUv, ua: uvA,
      exX: exX, exY: exY, exSign: exSign,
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
      minU: Infinity, maxU: -Infinity, minV: Infinity, maxV: -Infinity,
      samples: []
    };
  }
  for (let fi = 0; fi < topo.nf; fi++) {
    const isl = islands[islandOfFace[fi]];
    isl.faces++;
    const start = topo.polyStart[fi], total = topo.polyTotal[fi];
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
  const candidates = [];
  for (let ti = 0; ti < ntri; ti++) {
    const tr = tris[ti];
    if (tr === null) continue;
    const isl = islands[islandOfFace[tr.poly]];
    isl.triangles++;
    islandSegments[isl.index].push([tr.u0, tr.v0, tr.u1, tr.v1]);
    islandSegments[isl.index].push([tr.u1, tr.v1, tr.u2, tr.v2]);
    islandSegments[isl.index].push([tr.u2, tr.v2, tr.u0, tr.v0]);
    candidates.push(tr);
    const local = bkTriangleSampleCenters(tr, resolution, exactScale, BK_MAX_ISLAND_SAMPLES);
    for (let si = 0; si < local.length && isl.samples.length < BK_MAX_ISLAND_SAMPLES; si++) {
      const p = local[si];
      let dup = false;
      for (let k = 0; k < isl.samples.length; k++) {
        if (isl.samples[k].pixel[0] === p.pixel[0] && isl.samples[k].pixel[1] === p.pixel[1]) {
          dup = true;
          break;
        }
      }
      if (!dup) isl.samples.push(p);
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
  const emptyIslands = [];
  for (let i = 0; i < islandCount; i++) {
    if (islands[i].samples.length === 0) emptyIslands.push(i);
  }
  const checks = {
    complete: true,
    no_degenerate_uv: degCount === 0,
    in_bounds: oobFaces.size === 0,
    no_overlap: overlapPairs === 0,
    margin_ok: marginOk,
    no_empty_islands: emptyIslands.length === 0
  };
  const report = {
    layer: targetUv,
    resolution: resolution,
    triangles: ntri,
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
      items: islands.map((isl) => ({
        index: isl.index,
        faces: isl.faces,
        triangles: isl.triangles,
        bounds: {
          min: [bkClean(isl.minU), bkClean(isl.minV)],
          max: [bkClean(isl.maxU), bkClean(isl.maxV)]
        },
        samples: isl.samples.map((s) => ({
          triangle: s.triangle, face: s.face,
          pixel: s.pixel, uv: [bkClean(s.uv[0]), bkClean(s.uv[1])]
        }))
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
    checks: checks
  };
  return { report: report, topo: topo, islands: islands, tris: tris, candidateCount: candidates.length, scale: exactScale };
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

function bkOutputExists(path) {
  try {
    return { checked: true, exists: !!fs.exists(path) };
  } catch (err) {
    return { checked: false, exists: false };
  }
}

async function bkRunBaseColor(rawParams) {
  const p = bkResolveBaseColorParams(rawParams);
  const target = bkResolveMeshPart(p.part);
  const me = target.data;
  if (!me || me.polygons.length === 0 || me.loops.length === 0) {
    throw bkFail("EMPTY_MESH", "target part '" + p.part + "' has no faces or loops",
      "Choose a MESH part with faces");
  }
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
  const uvReport = bkValidateTargetUv(me, p.target_uv, p.resolution, p.margin_px);
  const failures = [];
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
  if (uvReport.report.islands.empty_count > 0) failures.push({
    code: "UV_EMPTY_ISLAND",
    message: uvReport.report.islands.empty_count + " target UV island(s) have no strict pixel center",
    details: { empty: uvReport.report.islands.empty, islands: uvReport.report.islands.count }
  });
  if (!uvReport.report.checks.complete) failures.push({
    code: "UV_CHECK_INCOMPLETE",
    message: "target UV validation did not complete",
    details: uvReport.report.checks
  });
  if (failures.length > 0) {
    const primary = failures[0];
    throw bkFail(primary.code, primary.message,
      "Repair the target UV layer before base-color baking",
      {
        violations: failures,
        checks: uvReport.report.checks,
        uv: uvReport.report,
        target_uv: p.target_uv,
        slots: slotPlans
      });
  }
  const exists = bkOutputExists(p.output);
  if (exists.checked && exists.exists) {
    throw bkFail("OUTPUT_EXISTS",
      "output PNG already exists: " + p.output,
      "Use a new external PNG path in a new output directory; failures never overwrite an existing PNG",
      { output: p.output });
  }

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
      slotTargetSummary.push({
        slot: plan.slot,
        material: plan.material,
        base_color_kind: plan.base.kind,
        source_uv: plan.base.source_uv,
        image: plan.base.image_name,
        image_size: plan.base.image_size,
        image_filepath: plan.base.image_filepath,
        image_resolved_path: plan.base.image_resolved_path,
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
    const operatorResult = bpy.ops.object.bake({
      type: "EMIT",
      margin: p.margin_px,
      use_clear: true,
      target: "IMAGE_TEXTURES",
      use_selected_to_active: false
    });
    const resultList = Array.from(operatorResult || []);
    if (resultList.indexOf("FINISHED") === -1) {
      throw bkFail("BAKE_FAILED",
        "Cycles CPU EMIT bake did not return FINISHED (got " + bkFormatValue(resultList) + ")",
        "Check the temporary emission material graph and Cycles CPU availability",
        { operator_result: resultList });
    }
    const pixelCount = p.resolution * p.resolution;
    const linear = new Float32Array(bakeImg.pixels);
    const readbackSamples = [];
    for (let i = 0; i < uvReport.report.islands.items.length && readbackSamples.length < BK_MAX_READBACK_SAMPLES; i++) {
      const item = uvReport.report.islands.items[i];
      for (let si = 0; si < item.samples.length && readbackSamples.length < BK_MAX_READBACK_SAMPLES; si++) {
        const s = item.samples[si];
        const x = s.pixel[0], y = s.pixel[1];
        const idx = (y * p.resolution + x) * 4;
        const a = linear[idx + 3];
        if (!(a > 0.5)) {
          throw bkFail("BAKE_FAILED",
            "baked image is empty at island " + item.index + " sample " + x + "," + y,
            "Check material support and that every island contains covered texels",
            { island: item.index, pixel: s.pixel, alpha: a });
        }
        const lr = linear[idx], lg = linear[idx + 1], lb = linear[idx + 2];
        readbackSamples.push({
          island: item.index,
          face: s.face,
          pixel: s.pixel,
          uv: s.uv,
          linear: [bkClean(lr), bkClean(lg), bkClean(lb)],
          srgb8: [
            Math.round(bkLinearToSrgb(lr) * 255),
            Math.round(bkLinearToSrgb(lg) * 255),
            Math.round(bkLinearToSrgb(lb) * 255)
          ]
        });
      }
    }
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

    const result = {
      report: {
        transform: transformReport,
        materials: {
          slots: slotTargetSummary,
          source_uvs: sourceUvs,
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
          background: "black"
        },
        samples: readbackSamples,
        checks: {
          complete: true,
          supported_materials: true,
          source_uvs_locked: true,
          transform_ok: true,
          uv_complete: true,
          no_degenerate_uv: uvReport.report.checks.no_degenerate_uv,
          in_bounds: uvReport.report.checks.in_bounds,
          no_overlap: uvReport.report.checks.no_overlap,
          margin_ok: uvReport.report.checks.margin_ok,
          no_empty_islands: uvReport.report.checks.no_empty_islands,
          all_ok: true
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
      slots: slotTargetSummary,
      transform: transformReport,
      bake: {
        engine: "CYCLES",
        device: "CPU",
        type: "EMIT",
        resolution: p.resolution,
        margin_px: p.margin_px,
        operator_result: resultList,
        target_image: bakeImg.name,
        source_graph_restored: true
      },
      output: {
        path: save.path,
        bytes: save.bytes,
        format: save.format,
        elapsed_ms: save.elapsed_ms
      }
    };
    return result;
  } finally {
    try { if (prevActive) C.view_layer.objects.active = prevActive; } catch (err) {}
    try {
      for (const ob of C.scene.objects) {
        let should = prevSelected.indexOf(ob) !== -1;
        try { ob.select_set(should); } catch (err) {}
      }
      if (prevActive) {
        try { prevActive.select_set(prevSelected.indexOf(prevActive) !== -1 || prevSelected.length === 0); } catch (err) {}
      }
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
