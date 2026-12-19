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

function modifierInfo(mod) {
  const type = String(mod.type);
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
  }
  return {
    name: String(mod.name),
    type: type,
    settings: readFields(mod, keys),
  };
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

function nodeTreeReport(treeName, tree, objectsByMaterial) {
  const result = {
    tree: treeName,
    nodes: [],
    image_links: [],
  };
  if (!tree) return result;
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
  const objects = [];
  for (const ob of C.scene.objects) {
    const parent = ob.parent;
    const data = ob.data && typeof ob.data === "object" ? ob.data : null;
    const modifiers = [];
    const constraints = [];
    try {
      for (const mod of ob.modifiers) modifiers.push(modifierInfo(mod));
    } catch (err) {
      // EMPTY objects have no modifiers list.
    }
    try {
      for (const con of ob.constraints) {
        constraints.push({
          name: String(con.name),
          type: con.type === undefined || con.type === null ? null : String(con.type),
          settings: readFields(con, ["influence", "mute", "target", "subtarget"]),
        });
      }
    } catch (err) {
      // Objects without constraints have no constraint list.
    }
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
    materials.push({
      name: mat.name,
      library: libraryName(mat),
      use_nodes: !!mat.use_nodes,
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

  return {
    action: "inspect",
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
