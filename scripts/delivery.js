// Delivery scene inspection, dependency relocation and STL import/export for
// `ba script.run` (Psychoscript, no imports).
//
// Actions (params.action):
//   inspect     Read-only scene inventory: units, frame, objects, materials,
//               images, node-tree image channels, usages, libraries, actions.
//   relocate    Point external images at relocated package paths and verify
//               every image loads. Requires an open disposable .blend copy.
//   verify      Reopen verification: check expected image storage, paths and
//               dimensions after reload, and report every image state.
//   export_stl  Write binary STL in millimetres, Z-up, preserving world axes.
//               Requires an open disposable .blend copy.
//   import_stl  Import binary STL into a fresh scene with global_scale 0.001
//               so millimetres become metres in the readback session.
//
// Units: coordinates are metres where inspect.js converts with METRIC
// scale_length. STL export writes world raw units * 1000 * scale_length, with
// forward_axis Y and up_axis Z, so a Z-up metre scene exports Z-up millimetres.

function fail(message) {
  throw new Error("delivery.js: " + message);
}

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

function safeScalar(value) {
  if (typeof value === "number") return Number.isFinite(value) ? clean(value) : null;
  if (typeof value === "string" || typeof value === "boolean") return value;
  if (value && typeof value === "object") {
    if (typeof value.name === "string") return value.name;
    try {
      if (Array.isArray(value) || typeof value.length === "number") {
        const out = [];
        for (let i = 0; i < value.length; i++) out.push(safeScalar(value[i]));
        return out;
      }
    } catch (err) {
      return null;
    }
  }
  return null;
}

function readFields(object, fields) {
  const out = {};
  if (!object || fields.length === 0) return out;
  for (const key of fields) {
    try {
      const value = safeScalar(object[key]);
      if (value !== null) out[key] = value;
    } catch (err) {
      // Missing optional properties stay absent.
    }
  }
  return out;
}

function modifierInfo(mod, type) {
  const keys = ["show_viewport", "show_render"];
  if (type === "ARRAY") {
    keys.push("count", "fit_type", "use_relative_offset", "relative_offset_displace",
      "use_constant_offset", "constant_offset_displace", "use_object_offset", "curve");
  } else if (type === "MIRROR") {
    keys.push("use_axis", "use_bisect_axis", "use_bisect_flip_axis", "use_mirror_merge",
      "merge_threshold", "mirror_object");
  } else if (type === "SUBSURF") {
    keys.push("levels", "render_levels", "subdivision_type", "quality");
  } else if (type === "BEVEL") {
    keys.push("width", "segments", "limit_method", "angle_limit", "use_clamp_overlap");
  } else if (type === "SOLIDIFY") {
    keys.push("thickness", "offset", "use_even_offset", "use_rim");
  } else if (type === "BOOLEAN") {
    keys.push("operation", "solver", "object");
  } else if (type === "DECIMATE") {
    keys.push("decimate_type", "ratio", "iterations", "angle_limit", "vertex_group");
  } else if (type === "MESH_CACHE") {
    keys.push("filepath", "cache_format", "interpolation", "time_mode", "play_mode",
      "deform_mode", "factor", "vertex_group", "forward_axis", "up_axis", "frame_start",
      "frame_scale");
  } else if (type === "MESH_SEQUENCE_CACHE") {
    keys.push("cache_file", "object_path", "read_data", "use_vertex_interpolation", "velocity_scale");
  }
  return {
    name: String(mod.name),
    type: type,
    settings: readFields(mod, keys),
  };
}

function requiredCollection(value, label) {
  if (value === null || value === undefined) fail("inspect could not read " + label);
  try {
    return Array.from(value);
  } catch (err) {
    fail("inspect could not read " + label + ": " + String(err));
  }
}

function propertyOf(object, key, label) {
  try {
    return object[key];
  } catch (err) {
    fail("inspect could not read " + label + "." + key + ": " + String(err));
  }
}

function cacheString(object, key, label) {
  const value = propertyOf(object, key, label);
  if (typeof value !== "string") fail("inspect could not read " + label + "." + key + " as a string");
  return value;
}

function optionalCacheBool(object, key, label) {
  const value = propertyOf(object, key, label);
  if (value === null || value === undefined) return null;
  if (typeof value !== "boolean") fail("inspect could not read " + label + "." + key + " as a boolean");
  return value;
}

function cacheFileInfo(cf) {
  const label = "cache file '" + String(cf.name) + "'";
  const layers = [];
  for (const layer of requiredCollection(propertyOf(cf, "layers", label), label + ".layers")) {
    layers.push({ filepath: cacheString(layer, "filepath", label + ".layers[]") });
  }
  const objectPaths = requiredCollection(propertyOf(cf, "object_paths", label), label + ".object_paths")
    .map((path) => cacheString(path, "path", label + ".object_paths[]"));
  return {
    name: String(cf.name),
    filepath: cacheString(cf, "filepath", label),
    is_sequence: optionalCacheBool(cf, "is_sequence", label),
    forward_axis: cacheString(cf, "forward_axis", label),
    up_axis: cacheString(cf, "up_axis", label),
    object_paths: objectPaths,
    layers: layers,
    library: libraryName(cf),
  };
}

function cacheFilePointer(owner, key, label) {
  const cf = propertyOf(owner, key, label);
  if (cf === null || cf === undefined) return null;
  const cfLabel = label + "." + key;
  return {
    name: cacheString(cf, "name", cfLabel),
    filepath: cacheString(cf, "filepath", cfLabel),
    is_sequence: optionalCacheBool(cf, "is_sequence", cfLabel),
  };
}

function appendPointCacheCaches(cache, label, base, externalCaches) {
  if (cache === null || cache === undefined) fail("inspect could not read " + label + " pointer");
  const filepath = cacheString(cache, "filepath", label);
  const name = cacheString(cache, "name", label);
  const disk = optionalCacheBool(cache, "use_disk_cache", label);
  const external = optionalCacheBool(cache, "use_external", label);
  const baked = optionalCacheBool(cache, "is_baked", label);
  const baking = optionalCacheBool(cache, "is_baking", label);
  const itemValues = requiredCollection(propertyOf(cache, "point_caches", label), label + ".point_caches");
  const items = [];
  for (const item of itemValues) {
    const itemLabel = label + ".point_caches[]";
    items.push({
      name: cacheString(item, "name", itemLabel),
      filepath: cacheString(item, "filepath", itemLabel),
      use_disk_cache: optionalCacheBool(item, "use_disk_cache", itemLabel),
      use_external: optionalCacheBool(item, "use_external", itemLabel),
      is_baked: optionalCacheBool(item, "is_baked", itemLabel),
      is_baking: optionalCacheBool(item, "is_baking", itemLabel),
    });
  }
  const rootActive = filepath.trim() !== "" || disk === true || external === true;
  if (rootActive) {
    externalCaches.push(Object.assign({}, base, {
      kind: base.kind,
      filepath: filepath,
      path_kind: "directory",
      cache_name: name,
      use_disk_cache: disk,
      use_external: external,
      is_baked: baked,
      is_baking: baking,
      is_sequence: /[#%*?<>]/.test(filepath),
      items: items,
    }));
  }
  for (const item of items) {
    const itemActive = item.filepath.trim() !== "" || item.use_disk_cache === true || item.use_external === true;
    if (!itemActive) continue;
    if (rootActive && item.filepath === filepath) continue;
    externalCaches.push(Object.assign({}, base, {
      kind: base.kind + "_item",
      filepath: item.filepath,
      path_kind: "directory",
      cache_name: item.name,
      use_disk_cache: item.use_disk_cache,
      use_external: item.use_external,
      is_baked: item.is_baked,
      is_baking: item.is_baking,
      is_sequence: /[#%*?<>]/.test(item.filepath),
    }));
  }
}

function collectExternalCaches(ob, modifiers, constraints, externalCaches) {
  for (let mi = 0; mi < modifiers.length; mi++) {
    const mod = modifiers[mi];
    const type = String(mod.type);
    const name = String(mod.name);
    const label = "modifier '" + name + "' on object '" + ob.name + "'";
    const base = { object: String(ob.name), modifier: name, modifier_type: type };
    if (type === "MESH_CACHE") {
      const filepath = cacheString(mod, "filepath", label);
      const format = cacheString(mod, "cache_format", label);
      externalCaches.push(Object.assign({}, base, {
        kind: "mesh_cache_modifier",
        filepath: filepath,
        path_kind: "file",
        cache_format: format,
        is_sequence: /[#%*?<>]/.test(filepath),
      }));
    } else if (type === "MESH_SEQUENCE_CACHE") {
      const pointer = cacheFilePointer(mod, "cache_file", label);
      const objectPath = cacheString(mod, "object_path", label);
      externalCaches.push(Object.assign({}, base, {
        kind: "mesh_sequence_cache_modifier",
        filepath: pointer ? pointer.filepath : null,
        path_kind: "file",
        cache_file: pointer ? pointer.name : null,
        object_path: objectPath,
        is_sequence: pointer ? pointer.is_sequence : false,
      }));
    } else if (type === "CLOTH" || type === "SOFT_BODY") {
      appendPointCacheCaches(
        propertyOf(mod, "point_cache", label),
        label + ".point_cache",
        Object.assign({}, base, { kind: "point_cache_modifier" }),
        externalCaches
      );
    } else if (type === "PARTICLE_SYSTEM") {
      const system = propertyOf(mod, "particle_system", label);
      if (system === null || system === undefined) {
        fail("inspect could not read " + label + ".particle_system pointer");
      }
      const psLabel = label + ".particle_system";
      appendPointCacheCaches(
        propertyOf(system, "point_cache", psLabel),
        psLabel + ".point_cache",
        Object.assign({}, base, {
          kind: "particle_point_cache_modifier",
          particle_system: cacheString(system, "name", psLabel),
        }),
        externalCaches
      );
    } else if (type === "FLUID") {
      const fluidType = cacheString(mod, "fluid_type", label);
      if (fluidType === "DOMAIN") {
        const domain = propertyOf(mod, "domain_settings", label);
        if (domain === null || domain === undefined) {
          fail("inspect could not read " + label + ".domain_settings pointer");
        }
        const domainLabel = label + ".domain_settings";
        const directory = cacheString(domain, "cache_directory", domainLabel);
        const cacheType = cacheString(domain, "cache_type", domainLabel);
        externalCaches.push(Object.assign({}, base, {
          kind: "fluid_domain_cache_modifier",
          filepath: directory,
          path_kind: "directory",
          cache_format: cacheType,
          is_sequence: /[#%*?<>]/.test(directory),
        }));
      }
    }
  }
  for (let ci = 0; ci < constraints.length; ci++) {
    const con = constraints[ci];
    const type = String(con.type);
    if (type !== "TRANSFORM_CACHE") continue;
    const label = "constraint '" + String(con.name) + "' on object '" + ob.name + "'";
    const pointer = cacheFilePointer(con, "cache_file", label);
    const objectPath = cacheString(con, "object_path", label);
    externalCaches.push({
      kind: "transform_cache_constraint",
      object: String(ob.name),
      constraint: String(con.name),
      constraint_type: type,
      filepath: pointer ? pointer.filepath : null,
      path_kind: "file",
      cache_file: pointer ? pointer.name : null,
      object_path: objectPath,
      is_sequence: pointer ? pointer.is_sequence : false,
    });
  }
}

function meshTopology(me) {
  const nv = me.vertices.length;
  const ne = me.edges.length;
  const nl = me.loops.length;
  const nf = me.polygons.length;
  const out = { vertices: nv, edges: ne, loops: nl, polygons: nf, material_indices: null, fingerprint: null };
  try {
    const coords = new Float32Array(nv * 3);
    const edgeVerts = new Int32Array(ne * 2);
    const loopVert = new Int32Array(nl);
    const polyStart = new Int32Array(nf);
    const polyTotal = new Int32Array(nf);
    const materialIndex = new Int32Array(nf);
    if (nv > 0) me.vertices.foreach_get("co", coords);
    if (ne > 0) me.edges.foreach_get("vertices", edgeVerts);
    if (nl > 0) me.loops.foreach_get("vertex_index", loopVert);
    if (nf > 0) {
      me.polygons.foreach_get("loop_start", polyStart);
      me.polygons.foreach_get("loop_total", polyTotal);
      me.polygons.foreach_get("material_index", materialIndex);
    }
    let h1 = 0x9e3779b9 >>> 0;
    let h2 = 0x85ebca6b >>> 0;
    const mix = (value) => {
      const x = value >>> 0;
      h1 = Math.imul(h1 ^ x, 0x01000193) >>> 0;
      let k = Math.imul(x ^ (x >>> 16), 0x85ebca6b) >>> 0;
      k = Math.imul(k ^ (k >>> 13), 0xc2b2ae35) >>> 0;
      h2 = Math.imul(h2 ^ k, 0x27d4eb2d) >>> 0;
    };
    const mixTyped = (typed) => {
      mix(typed.length);
      const words = new Uint32Array(typed.buffer, typed.byteOffset, typed.length);
      for (let i = 0; i < words.length; i++) mix(words[i]);
    };
    mix(0x45444954);
    mixTyped(coords);
    mixTyped(edgeVerts);
    mixTyped(loopVert);
    mixTyped(polyStart);
    mixTyped(polyTotal);
    mixTyped(materialIndex);
    const hex = (value) => ("00000000" + (value >>> 0).toString(16)).slice(-8);
    out.material_indices = Array.from(materialIndex);
    out.fingerprint = hex(h1) + hex(h2);
  } catch (err) {
    out.error = String(err);
  }
  return out;
}

function armatureInfo(ob) {
  const data = ob.data;
  const bones = [];
  try {
    if (data && data.bones) {
      for (const bone of data.bones) bones.push({ name: String(bone.name) });
    }
  } catch (err) {
    // Keep object-level armature evidence if bone collection is unavailable.
  }
  return {
    name: ob.name,
    id: idValue(ob["bk_id"]),
    data_name: data && typeof data.name === "string" ? data.name : null,
    bones: bones,
  };
}

function sceneWorldScale() {
  const settings = C.scene.unit_settings;
  if (
    settings !== null &&
    settings !== undefined &&
    settings.system === "METRIC" &&
    Number.isFinite(settings.scale_length) &&
    settings.scale_length > 0
  ) {
    return settings.scale_length;
  }
  return 1;
}

function libraryName(item) {
  if (!item) return null;
  try {
    const lib = item.library;
    return lib && typeof lib.name === "string" ? lib.name : null;
  } catch (err) {
    return null;
  }
}

function imageInfo(img, usages) {
  const size = img.size ? [clean(Number(img.size[0])), clean(Number(img.size[1]))] : [0, 0];
  let packedBytes = 0;
  let packedFiles = 0;
  try {
    if (img.packed_file) packedBytes = Number(img.packed_file.size) || 0;
    if (img.packed_files) packedFiles = img.packed_files.length;
  } catch (err) {
    packedBytes = 0;
  }
  return {
    name: img.name,
    filepath: typeof img.filepath === "string" ? img.filepath : "",
    filepath_raw: typeof img.filepath_raw === "string" ? img.filepath_raw : "",
    source: img.source === undefined || img.source === null ? null : String(img.source),
    packed: !!img.packed_file,
    packed_bytes: clean(packedBytes),
    packed_files: packedFiles,
    dirty: !!img.is_dirty,
    missing: !!img.is_missing,
    has_data: !!img.has_data,
    size: size,
    colorspace: img.colorspace_settings && img.colorspace_settings.name
      ? String(img.colorspace_settings.name)
      : null,
    alpha_mode: img.alpha_mode === undefined || img.alpha_mode === null ? null : String(img.alpha_mode),
    file_format: img.file_format === undefined || img.file_format === null ? null : String(img.file_format),
    library: libraryName(img),
    usages: usages || [],
  };
}

function nodeUsable(node) {
  if (!node) return false;
  try {
    if (node.mute === true) return false;
  } catch (err) {
    return false;
  }
  try {
    const type = node.type === undefined || node.type === null ? null : String(node.type);
    return type !== null && type !== "" && type !== "INVALID";
  } catch (err) {
    return false;
  }
}

function linkUsable(link) {
  if (!link) return false;
  let fromNode = null;
  let toNode = null;
  try {
    fromNode = link.from_node;
    toNode = link.to_node;
    if (!link.from_socket || !link.to_socket) return false;
  } catch (err) {
    return false;
  }
  if (!fromNode || !toNode) return false;
  try {
    if (link.is_valid === false) return false;
  } catch (err) {
    return false;
  }
  try {
    if (link.is_muted === true || link.mute === true) return false;
  } catch (err) {
    return false;
  }
  return nodeUsable(fromNode) && nodeUsable(toNode);
}

function linkedTo(tree, node, socket) {
  for (const link of tree.links) {
    if (!linkUsable(link)) continue;
    if (link.to_node === node && link.to_socket === socket) return link;
  }
  return null;
}

function upstreamGraphUsable(tree, node, visiting, visited) {
  if (!node) return false;
  const key = String(node.name);
  if (visiting.has(key)) return false;
  if (visited.has(key)) return true;
  visiting.add(key);
  for (const link of tree.links) {
    let targets = false;
    try { targets = link.to_node === node; } catch (err) { targets = false; }
    if (!targets) continue;
    if (!linkUsable(link)) {
      visiting.delete(key);
      return false;
    }
    if (!upstreamGraphUsable(tree, link.from_node, visiting, visited)) {
      visiting.delete(key);
      return false;
    }
  }
  visiting.delete(key);
  visited.add(key);
  return true;
}

function activePrincipled(tree) {
  if (!tree) return null;
  let output = null;
  for (const node of tree.nodes) {
    const type = node.type === undefined || node.type === null ? null : String(node.type);
    if (type !== "OUTPUT_MATERIAL") continue;
    let active = false;
    try { active = node.is_active_output === true; } catch (err) { active = false; }
    if (!active) continue;
    if (output !== null) return null;
    output = node;
  }
  if (!output || !nodeUsable(output)) return null;
  const surface = output.inputs.get("Surface");
  if (!surface) return null;
  let chosen = null;
  for (const link of tree.links) {
    let targets = false;
    try {
      targets = link.to_node === output && link.to_socket === surface;
    } catch (err) {
      return null;
    }
    if (!targets) continue;
    if (!linkUsable(link) || chosen !== null) return null;
    chosen = link;
  }
  if (!chosen || !chosen.from_node) return null;
  const principled = chosen.from_node;
  let type = null;
  try {
    type = principled.type === undefined || principled.type === null
      ? null
      : String(principled.type);
  } catch (err) {
    type = null;
  }
  if (type !== "BSDF_PRINCIPLED" || !nodeUsable(principled)) return null;
  return principled;
}

function socketValue(socket) {
  try {
    const value = socket.default_value;
    if (typeof value === "number") return Number.isFinite(value) ? clean(value) : null;
    if (typeof value === "boolean") return value;
    if (value !== null && value !== undefined && typeof value !== "string") {
      const length = Number(value.length);
      if (Number.isFinite(length) && length > 0 && length <= 16) {
        const out = [];
        for (let i = 0; i < length; i++) {
          const item = Number(value[i]);
          if (!Number.isFinite(item)) return null;
          out.push(clean(item));
        }
        return out;
      }
    }
  } catch (err) {
    return null;
  }
  return null;
}

function principledReport(tree) {
  const node = activePrincipled(tree);
  if (!node) return null;
  if (!upstreamGraphUsable(tree, node, new Set(), new Set())) return null;
  const inputs = {};
  for (const socket of Array.from(node.inputs)) {
    const name = socket && typeof socket.name === "string" ? socket.name : null;
    if (!name) continue;
    inputs[name] = {
      linked: !!linkedTo(tree, node, socket),
      value: socketValue(socket),
    };
  }
  return { name: String(node.name), inputs: inputs };
}

function nodeTreeReport(treeName, tree, objectsByMaterial) {
  const result = {
    tree: treeName,
    nodes: [],
    image_links: [],
  };
  if (!tree) return result;
  if (treeName === "material") result.principled = principledReport(tree);
  const nodes = Array.from(tree.nodes);
  const links = Array.from(tree.links);
  for (const node of nodes) {
    const type = node.type === undefined || node.type === null ? null : String(node.type);
    const imageName = node.image && typeof node.image.name === "string" ? node.image.name : null;
    const properties = readFields(node, ["label", "mute", "hide", "operation", "blend_type",
      "noise_dimensions", "distortion", "interpolation", "extension", "projection"]);
    if (node.image && typeof node.image === "object") {
      properties.image_colorspace = node.image.colorspace_settings && node.image.colorspace_settings.name
        ? String(node.image.colorspace_settings.name)
        : null;
      properties.image_source = node.image.source === undefined || node.image.source === null
        ? null
        : String(node.image.source);
    }
    result.nodes.push({
      name: node.name,
      type: type,
      image: imageName,
      properties: properties,
    });
    if (!imageName) continue;
    const channels = [];
    const seen = new Set([node.name]);
    const queue = [{ node: node, depth: 0 }];
    while (queue.length > 0) {
      const current = queue.shift();
      if (current.depth > 12) continue;
      for (const link of links) {
        if (!link.from_node || link.from_node.name !== current.node.name) continue;
        const target = link.to_node;
        if (!target) continue;
        const targetType = target.type === undefined || target.type === null ? null : String(target.type);
        const inputName = link.to_socket && link.to_socket.name ? String(link.to_socket.name) : null;
        if (targetType === "BSDF_PRINCIPLED") {
          channels.push(inputName || "BSDF");
          continue;
        }
        if (treeName === "world" && (targetType === "BACKGROUND" || targetType === "OUTPUT_WORLD")) {
          channels.push(inputName ? targetType + "." + inputName : targetType);
          continue;
        }
        if (!seen.has(target.name)) {
          seen.add(target.name);
          queue.push({ node: target, depth: current.depth + 1 });
        }
      }
    }
    if (channels.length === 0) channels.push("unlinked");
    const unique = [];
    for (const channel of channels) {
      if (unique.indexOf(channel) < 0) unique.push(channel);
    }
    for (const channel of unique) {
      result.image_links.push({
        image: imageName,
        node: node.name,
        channel: channel,
      });
    }
  }
  return result;
}

function gatherInspect() {
  const settings = C.scene.unit_settings;
  const worldScale = sceneWorldScale();
  const cacheFiles = [];
  const externalCaches = [];
  for (const cf of requiredCollection(D.cache_files, "D.cache_files")) {
    const info = cacheFileInfo(cf);
    cacheFiles.push(info);
    externalCaches.push({
      kind: "cache_file",
      datablock: info.name,
      filepath: info.filepath,
      path_kind: "file",
      is_sequence: info.is_sequence,
      layers: info.layers,
      library: info.library,
    });
  }
  cacheFiles.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  const objects = [];
  let modifierCount = 0;
  for (const ob of C.scene.objects) {
    const parent = ob.parent;
    const data = ob.data && typeof ob.data === "object" ? ob.data : null;
    const modifiers = [];
    const modifierObjects = [];
    const constraints = [];
    const constraintObjects = [];
    for (const mod of requiredCollection(ob.modifiers, "modifiers of object '" + ob.name + "'")) {
      const type = String(mod.type);
      modifierObjects.push({ mod: mod, type: type });
      modifiers.push(modifierInfo(mod, type));
      modifierCount += 1;
    }
    for (const con of requiredCollection(ob.constraints, "constraints of object '" + ob.name + "'")) {
      const conType = con.type === undefined || con.type === null ? null : String(con.type);
      constraintObjects.push({ con: con, type: conType });
      constraints.push({
        name: String(con.name),
        type: conType,
        settings: readFields(con, ["influence", "mute", "target", "subtarget", "cache_file", "object_path"]),
      });
    }
    collectExternalCaches(ob, modifierObjects.map((item) => item.mod), constraintObjects.map((item) => item.con), externalCaches);
    const objectInfo = {
      name: ob.name,
      type: String(ob.type),
      id: idValue(ob["bk_id"]),
      label: labelValue(ob, ob["bk_label"]),
      parent: parent ? parent.name : null,
      parent_id: parent ? idValue(parent["bk_id"]) : null,
      library: libraryName(ob),
      instance_type: ob.instance_type === undefined || ob.instance_type === null
        ? null
        : String(ob.instance_type),
      data_name: data && typeof data.name === "string" ? data.name : null,
      data_library: data ? libraryName(data) : null,
      modifiers: modifiers,
      constraints: constraints,
      topology: ob.type === "MESH" && data ? meshTopology(data) : null,
      vertex_groups: null,
      shape_keys: null,
      material_slots: [],
      data_materials: [],
      face_material_counts: [],
    };
    if (ob.type === "MESH" && data) {
      try {
        objectInfo.vertex_groups = Array.from(ob.vertex_groups, (group) => String(group.name));
      } catch (err) {
        objectInfo.vertex_groups = [];
      }
      try {
        const keyBlocks = data.shape_keys && data.shape_keys.key_blocks
          ? Array.from(data.shape_keys.key_blocks, (key) => String(key.name))
          : [];
        objectInfo.shape_keys = keyBlocks;
      } catch (err) {
        objectInfo.shape_keys = [];
      }
      try {
        const slots = Array.from(ob.material_slots);
        for (let i = 0; i < slots.length; i++) {
          const slot = slots[i];
          objectInfo.material_slots.push({
            index: i,
            name: slot.material && typeof slot.material.name === "string" ? slot.material.name : null,
            link: slot.link === undefined || slot.link === null ? null : String(slot.link),
          });
        }
      } catch (err) {
        // no material slots
      }
      try {
        const mats = Array.from(data.materials);
        for (let i = 0; i < mats.length; i++) {
          objectInfo.data_materials.push(mats[i] && typeof mats[i].name === "string" ? mats[i].name : null);
        }
      } catch (err) {
        // no data materials
      }
      try {
        const counts = {};
        for (const poly of data.polygons) {
          const idx = Number(poly.material_index);
          const key = String(Number.isFinite(idx) ? idx : 0);
          counts[key] = (counts[key] || 0) + 1;
        }
        objectInfo.face_material_counts = Object.keys(counts)
          .map((key) => ({ slot: Number(key), faces: counts[key] }))
          .sort((a, b) => a.slot - b.slot);
      } catch (err) {
        // no polygons
      }
    }
    objects.push(objectInfo);
  }
  objects.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));

  const materialObjects = {};
  for (const ob of objects) {
    if (ob.type !== "MESH") continue;
    const names = new Set();
    for (const slot of ob.material_slots) if (slot.name) names.add(slot.name);
    for (const name of ob.data_materials) if (name) names.add(name);
    for (const name of names) {
      if (!materialObjects[name]) materialObjects[name] = [];
      const slots = ob.material_slots.filter((slot) => slot.name === name).map((slot) => slot.index);
      const dataSlots = [];
      for (let i = 0; i < ob.data_materials.length; i++) {
        if (ob.data_materials[i] === name) dataSlots.push(i);
      }
      materialObjects[name].push({
        part: ob.id,
        object_name: ob.name,
        slots: slots,
        data_slots: dataSlots,
      });
    }
  }

  const usageMap = {};
  const addUsage = (imageName, usage) => {
    if (!imageName) return;
    if (!usageMap[imageName]) usageMap[imageName] = [];
    usageMap[imageName].push(usage);
  };

  const materials = [];
  for (const mat of D.materials) {
    const treeReport = mat.use_nodes && mat.node_tree
      ? nodeTreeReport("material", mat.node_tree, materialObjects)
      : { tree: "material", nodes: [], image_links: [] };
    const users = materialObjects[mat.name] || [];
    for (const link of treeReport.image_links) {
      if (users.length === 0) {
        addUsage(link.image, {
          scope: "material",
          material: mat.name,
          part: null,
          object_name: null,
          slot: null,
          slot_link: null,
          channel: link.channel,
          node: link.node,
        });
      } else {
        for (const user of users) {
          addUsage(link.image, {
            scope: "material",
            material: mat.name,
            part: user.part,
            object_name: user.object_name,
            slot: user.slots.length > 0 ? user.slots[0] : (user.data_slots.length > 0 ? user.data_slots[0] : null),
            slots: user.slots,
            data_slots: user.data_slots,
            channel: link.channel,
            node: link.node,
          });
        }
      }
    }
    let useBackfaceCulling = null;
    try { useBackfaceCulling = !!mat.use_backface_culling; } catch (err) { useBackfaceCulling = null; }
    materials.push({
      name: mat.name,
      library: libraryName(mat),
      use_nodes: !!mat.use_nodes,
      use_backface_culling: useBackfaceCulling,
      principled: treeReport.principled || null,
      nodes: treeReport.nodes,
      image_links: treeReport.image_links,
      objects: users,
    });
  }
  materials.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));

  const worlds = [];
  if (D.worlds) {
    for (const world of D.worlds) {
      const treeReport = world.use_nodes && world.node_tree
        ? nodeTreeReport("world", world.node_tree, null)
        : { tree: "world", nodes: [], image_links: [] };
      for (const link of treeReport.image_links) {
        addUsage(link.image, {
          scope: "world",
          world: world.name,
          material: null,
          part: null,
          object_name: null,
          slot: null,
          channel: link.channel,
          node: link.node,
        });
      }
      worlds.push({
        name: world.name,
        library: libraryName(world),
        use_nodes: !!world.use_nodes,
        nodes: treeReport.nodes,
        image_links: treeReport.image_links,
      });
    }
  }
  worlds.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));

  const images = [];
  for (const img of D.images) {
    const usages = usageMap[img.name] || [];
    if (usages.length === 0) {
      usages.push({
        scope: "unreferenced",
        material: null,
        part: null,
        object_name: null,
        slot: null,
        channel: null,
        node: null,
      });
    }
    images.push(imageInfo(img, usages));
  }
  images.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));

  const libraries = [];
  if (D.libraries) {
    for (const lib of D.libraries) {
      libraries.push({
        name: lib.name,
        filepath: typeof lib.filepath === "string" ? lib.filepath : "",
      });
    }
  }
  const linkedItems = [];
  for (const ob of objects) if (ob.library) linkedItems.push("object:" + ob.name + ":" + ob.library);
  for (const mat of materials) if (mat.library) linkedItems.push("material:" + mat.name + ":" + mat.library);
  for (const img of images) if (img.library) linkedItems.push("image:" + img.name + ":" + img.library);

  const actions = [];
  const actionDetails = [];
  if (D.actions) {
    for (const action of D.actions) {
      actions.push(action.name);
      const detail = {
        name: String(action.name),
        settings: readFields(action, ["frame_start", "frame_end", "use_frame_range", "curve_frame_range"]),
      };
      try {
        if (action.frame_range && typeof action.frame_range.length === "number") {
          detail.frame_range = Array.from(action.frame_range, (value) => safeScalar(value));
        }
      } catch (err) {
        // Optional range property.
      }
      actionDetails.push(detail);
    }
  }
  actions.sort();
  actionDetails.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  const armatures = objects.filter((ob) => ob.type === "ARMATURE").map((ob) => ({
    name: ob.name,
    id: ob.id,
  }));
  const armatureDetails = [];
  for (const ob of C.scene.objects) {
    if (ob.type === "ARMATURE") armatureDetails.push(armatureInfo(ob));
  }
  armatureDetails.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  const nonStatic = objects
    .filter((ob) => (ob.type !== "MESH" && ob.type !== "EMPTY") || (ob.type === "EMPTY" && ob.instance_type && ob.instance_type !== "NONE"))
    .map((ob) => ({ name: ob.name, type: ob.type, instance_type: ob.instance_type }));
  let blenderVersion = null;
  try {
    if (bpy && bpy.app && typeof bpy.app.version_string === "string") {
      blenderVersion = bpy.app.version_string;
    }
  } catch (err) {
    blenderVersion = null;
  }

  return {
    action: "inspect",
    runtime: {
      blender_version: blenderVersion,
    },
    filepath: typeof D.filepath === "string" ? D.filepath : "",
    scene_name: C.scene.name,
    frame: clean(Number(C.scene.frame_current)),
    subframe: clean(Number(C.scene.frame_subframe)),
    frame_start: clean(Number(C.scene.frame_start)),
    frame_end: clean(Number(C.scene.frame_end)),
    fps: clean(Number(C.scene.render.fps)),
    unit: {
      system: settings ? String(settings.system) : null,
      scale_length: settings ? clean(Number(settings.scale_length)) : null,
      world_scale: clean(worldScale),
    },
    objects: objects,
    materials: materials,
    worlds: worlds,
    images: images,
    cache_files: cacheFiles,
    external_caches: externalCaches,
    libraries: libraries,
    linked_items: linkedItems,
    actions: actions,
    action_details: actionDetails,
    armatures: armatures,
    armature_details: armatureDetails,
    non_static_objects: nonStatic,
    counts: {
      objects: objects.length,
      meshes: objects.filter((ob) => ob.type === "MESH").length,
      materials: materials.length,
      images: images.length,
      worlds: worlds.length,
      actions: actions.length,
      armatures: armatures.length,
      modifiers: modifierCount,
      cache_files: cacheFiles.length,
      external_caches: externalCaches.length,
    },
  };
}

const req = typeof params !== "undefined" && params !== null && typeof params === "object" ? params : {};
const action = req.action;

if (action === "inspect") {
  return gatherInspect();
}

if (action === "relocate") {
  const moves = req.moves;
  if (!Array.isArray(moves)) fail("relocate requires params.moves array");
  const plan = new Map();
  for (const move of moves) {
    if (!move || typeof move.name !== "string" || move.name.length === 0) {
      fail("relocate move requires a nonempty image name");
    }
    if (typeof move.path !== "string" || move.path.length === 0) {
      fail("relocate move for '" + move.name + "' requires a package path");
    }
    if (plan.has(move.name)) fail("relocate has duplicate image '" + move.name + "'");
    if (move.path.indexOf("//") !== 0) {
      fail("relocate path for '" + move.name + "' must be package-relative starting with //");
    }
    plan.set(move.name, move.path);
  }
  const report = [];
  const seen = new Set();
  for (const img of D.images) {
    const movePath = plan.get(img.name);
    const source = img.source === undefined || img.source === null ? null : String(img.source);
    const packed = !!img.packed_file;
    const entry = { name: img.name, source: source, packed: packed, path: null, size: [0, 0] };
    if (movePath) {
      if (packed) fail("relocate refusing to move packed image '" + img.name + "'");
      if (source !== "FILE") fail("relocate refuses non-FILE image '" + img.name + "' (source " + String(source) + ")");
      img.filepath = movePath;
      img.filepath_raw = movePath;
      try {
        img.reload();
      } catch (err) {
        fail("relocate could not reload image '" + img.name + "' from " + movePath + ": " + String(err));
      }
      if (img.is_dirty) fail("relocate image '" + img.name + "' is dirty after reload");
      const sx = Number(img.size[0]);
      const sy = Number(img.size[1]);
      if (!(sx > 0) || !(sy > 0)) {
        fail("relocate image '" + img.name + "' has no readable pixels at " + movePath);
      }
      if (img.filepath !== movePath) {
        fail("relocate image '" + img.name + "' path changed to " + String(img.filepath));
      }
      entry.path = String(img.filepath);
      entry.size = [clean(sx), clean(sy)];
      seen.add(img.name);
    } else if (packed) {
      if (img.is_dirty) fail("packed image '" + img.name + "' has unsaved changes");
      const sx = Number(img.size[0]);
      const sy = Number(img.size[1]);
      if (!(sx > 0) || !(sy > 0)) fail("packed image '" + img.name + "' has no image size");
      entry.path = String(img.filepath || "");
      entry.size = [clean(sx), clean(sy)];
      seen.add(img.name);
    } else if (source === "GENERATED") {
      if (img.is_dirty) fail("generated image '" + img.name + "' has unsaved changes");
      const sx = Number(img.size[0]);
      const sy = Number(img.size[1]);
      entry.path = "";
      entry.size = [clean(sx), clean(sy)];
      seen.add(img.name);
    } else if (source === "FILE") {
      fail("external image '" + img.name + "' has no relocation target");
    } else {
      fail("unsupported image source '" + String(source) + "' on '" + img.name + "'");
    }
    report.push(entry);
  }
  for (const name of plan.keys()) {
    if (!seen.has(name)) fail("relocate target image '" + name + "' was not found");
  }
  let saved = null;
  if (req.save === true) {
    if (!D.filepath) fail("relocate save requires an open .blend copy");
    saved = await ba.session.save({ path: D.filepath });
  }
  return { action: "relocate", images: report, saved: saved };
}

if (action === "verify") {
  const expected = req.expected;
  if (!Array.isArray(expected)) fail("verify requires params.expected array");
  const byName = new Map();
  for (const img of D.images) byName.set(img.name, img);
  const expectedNames = new Set();
  for (const item of expected) {
    if (!item || typeof item.name !== "string" || item.name.length === 0) {
      fail("verify expected entry requires a name");
    }
    if (expectedNames.has(item.name)) fail("verify has duplicate expected image '" + item.name + "'");
    expectedNames.add(item.name);
  }
  for (const img of D.images) {
    if (!expectedNames.has(img.name)) {
      fail("verify found unexpected image '" + img.name + "' not present in the freeze manifest");
    }
  }
  const images = [];
  for (const item of expected) {
    const img = byName.get(item.name);
    if (!img) fail("verify expected image '" + item.name + "' is missing from the scene");
    const storage = item.storage;
    if (storage === "file") {
      if (item.blend_path && img.filepath !== item.blend_path) {
        fail("image '" + item.name + "' path is " + String(img.filepath) + ", expected " + item.blend_path);
      }
      if (img.packed_file) fail("image '" + item.name + "' unexpectedly became packed");
      try {
        img.reload();
      } catch (err) {
        fail("verify could not reload image '" + item.name + "': " + String(err));
      }
      const sx = Number(img.size[0]);
      const sy = Number(img.size[1]);
      if (!(sx > 0) || !(sy > 0)) {
        fail("verify image '" + item.name + "' cannot load from " + String(img.filepath));
      }
      if (Array.isArray(item.size) && item.size.length === 2) {
        if (Number(item.size[0]) !== sx || Number(item.size[1]) !== sy) {
          fail("verify image '" + item.name + "' size changed from " + item.size.join("x") + " to " + sx + "x" + sy);
        }
      }
      if (img.is_dirty) fail("verify image '" + item.name + "' is dirty");
    } else if (storage === "packed") {
      if (!img.packed_file) fail("image '" + item.name + "' lost its packed data");
      const sx = Number(img.size[0]);
      const sy = Number(img.size[1]);
      if (!(sx > 0) || !(sy > 0)) fail("packed image '" + item.name + "' has no image size");
      if (Array.isArray(item.size) && item.size.length === 2) {
        if (Number(item.size[0]) !== sx || Number(item.size[1]) !== sy) {
          fail("packed image '" + item.name + "' size changed");
        }
      }
      if (img.is_dirty) fail("verify packed image '" + item.name + "' is dirty");
    } else if (storage === "generated") {
      if (img.source !== "GENERATED") {
        fail("generated image '" + item.name + "' source is " + String(img.source));
      }
      const sx = Number(img.size[0]);
      const sy = Number(img.size[1]);
      if (Array.isArray(item.size) && item.size.length === 2) {
        if (Number(item.size[0]) !== sx || Number(item.size[1]) !== sy) {
          fail("generated image '" + item.name + "' size changed");
        }
      }
      if (img.is_dirty) fail("verify generated image '" + item.name + "' is dirty");
    } else {
      fail("verify unknown storage '" + String(storage) + "' for '" + item.name + "'");
    }
    images.push(imageInfo(img, null));
  }
  return { action: "verify", images: images };
}

if (action === "export_stl") {
  const dest = req.path;
  if (typeof dest !== "string" || dest.length === 0) fail("export_stl requires params.path");
  if (!D.filepath) {
    fail("export_stl requires an open disposable .blend copy (session.open); open a copy before exporting");
  }
  const objects = Array.from(C.scene.objects);
  let meshCount = 0;
  for (const ob of objects) {
    if (ob.type === "MESH") {
      meshCount++;
      continue;
    }
    if (ob.type === "EMPTY") {
      const instance = ob.instance_type;
      if (instance && instance !== "NONE") {
        fail("export_stl does not support instanced EMPTY object '" + ob.name + "' (" + String(instance) + ")");
      }
      continue;
    }
    fail(
      "export_stl supports only static MESH and EMPTY objects in the active scene; found " +
        String(ob.type) +
        " object '" +
        ob.name +
        "'"
    );
  }
  if (meshCount === 0) fail("export_stl requires at least one MESH object");
  const unitScale = sceneWorldScale();
  const globalScale = 1000 * unitScale;
  const status = await bpy.ops.wm.stl_export({
    filepath: dest,
    use_scene_unit: false,
    global_scale: globalScale,
    forward_axis: "Y",
    up_axis: "Z",
  });
  if (!Array.isArray(status) || !status.includes("FINISHED")) {
    fail("STL export did not finish: " + String(status));
  }
  return {
    action: "export_stl",
    path: dest,
    scale: clean(unitScale),
    global_scale: clean(globalScale),
    units: "millimeters",
    forward_axis: "Y",
    up_axis: "Z",
    mesh_objects: meshCount,
  };
}

if (action === "import_stl") {
  const source = req.path;
  if (typeof source !== "string" || source.length === 0) fail("import_stl requires params.path");
  const status = await bpy.ops.wm.stl_import({
    filepath: source,
    global_scale: 0.001,
  });
  if (!Array.isArray(status) || !status.includes("FINISHED")) {
    fail("STL import did not finish: " + String(status));
  }
  const objects = Array.from(C.scene.objects).map((ob) => ({
    name: ob.name,
    type: String(ob.type),
    data_name: ob.data && typeof ob.data.name === "string" ? ob.data.name : null,
  }));
  return {
    action: "import_stl",
    path: source,
    global_scale: 0.001,
    objects: objects,
  };
}

fail('params.action must be "inspect", "relocate", "verify", "export_stl", or "import_stl"');
