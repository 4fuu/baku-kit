// GLB import/export and manual part labeling for `ba script.run` (Psychoscript, no imports).
// Params (global `params` object):
//   { action: "import", path: string, labels?: { <id|name|baseName>: string } }
//   { action: "export", path: string }
//   { action: "label", labels: { <id|name>: string } }
// Returns { action, path?, scale, parts } with parts sorted by name:
//   { id, label, name, parent, type }.
// IDs and labels match scripts/inspect.js: bk_id/bk_label custom properties,
// label falls back to object name, and `scale` is inspect.js's METRIC
// unit_settings.scale_length factor. Geometry, bounds and pivots come from
// scripts/inspect.js; this script does not duplicate geometry reads.
//
// Import scales imported roots once by 1/scale, manages unique nonempty string
// bk_id values on imported parts only (first sorted valid id kept, duplicates
// and missing/invalid ids get deterministic -2/-3/slug ids; pre-existing scene
// ids are reserved), and applies labels only to imported parts. Existing scene
// parts are not modified.
//
// Export requires an open disposable copy of a .blend scene (D.filepath, as in
// preview.js). It mutates that copy in place: scales active-scene roots once
// (location/delta_location/scale; delta_scale multiplies scale and is left
// unchanged), manages unique ids/labels, removes every custom property except
// public bk_id/bk_label part metadata from active-scene objects, mesh data,
// mesh and object-linked materials, and the active scene, then runs native
// glTF export_extras for the active scene only. Active-scene objects must be
// MESH or EMPTY objects. For mechanical scenes, export_copy validates the
// private track list and publishes only the frame rate and last frame.
// The in-memory export copy is not restored; .blend files are never saved here.

const clean = (value) => (value === 0 ? 0 : value);

function fail(message) {
  throw new Error("glb.js: " + message);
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

function validId(raw) {
  return typeof raw === "string" && raw.trim().length > 0;
}

function slug(name) {
  const text = String(name);
  let out = "";
  let dash = false;
  for (let i = 0; i < text.length; i++) {
    const ch = text.charCodeAt(i);
    let c = "";
    if (ch >= 65 && ch <= 90) c = String.fromCharCode(ch + 32);
    else if ((ch >= 97 && ch <= 122) || (ch >= 48 && ch <= 57)) c = String.fromCharCode(ch);
    if (c.length === 0) {
      if (out.length > 0) dash = true;
    } else {
      if (dash && out.length > 0) out += "-";
      dash = false;
      out += c;
    }
  }
  return out.length > 0 ? out : "part";
}

function allocateId(base, used) {
  if (!used.has(base)) {
    used.add(base);
    return base;
  }
  let n = 2;
  while (used.has(base + "-" + n)) n++;
  const id = base + "-" + n;
  used.add(id);
  return id;
}

function baseObjectName(name) {
  const dot = name.lastIndexOf(".");
  if (dot <= 0 || dot === name.length - 1) return name;
  const suffix = name.slice(dot + 1);
  if (suffix.length < 3) return name;
  for (let i = 0; i < suffix.length; i++) {
    const ch = suffix.charCodeAt(i);
    if (ch < 48 || ch > 57) return name;
  }
  return name.slice(0, dot);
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

function labelEntries(raw) {
  if (raw === undefined || raw === null) return [];
  if (typeof raw !== "object" || Array.isArray(raw)) fail("params.labels must be an object");
  const entries = [];
  for (const key of Object.keys(raw)) {
    const value = raw[key];
    if (typeof key !== "string" || key.length === 0) fail("label target must be a nonempty string");
    if (typeof value !== "string") fail("label for '" + key + "' must be a string");
    entries.push({ key: key, value: value });
  }
  return entries;
}

function clearProps(id) {
  const keys = id.keys();
  for (let i = 0; i < keys.length; i++) delete id[keys[i]];
}

function sceneParts(scene) {
  const seen = new Set();
  const objects = [];
  const add = (ob) => {
    if (ob === null || ob === undefined) return;
    if (seen.has(ob.name)) return;
    seen.add(ob.name);
    objects.push(ob);
  };
  for (const ob of scene.objects) {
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

function partInfo(ob) {
  const parent = ob.parent;
  return {
    id: idValue(ob["bk_id"]),
    label: labelValue(ob, ob["bk_label"]),
    name: ob.name,
    parent: parent ? idValue(parent["bk_id"]) : null,
    type: ob.type,
  };
}

function partsInfo(objects) {
  const parts = [];
  for (let i = 0; i < objects.length; i++) parts.push(partInfo(objects[i]));
  parts.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  return parts;
}

function planIds(items, reserved, getName, getRaw) {
  const used = new Set();
  for (let i = 0; i < reserved.length; i++) {
    if (validId(reserved[i])) used.add(reserved[i]);
  }
  const plan = new Map();
  for (let i = 0; i < items.length; i++) {
    const item = items[i];
    const raw = getRaw(item);
    if (validId(raw) && !used.has(raw)) {
      used.add(raw);
      plan.set(item, raw);
    }
  }
  for (let i = 0; i < items.length; i++) {
    const item = items[i];
    if (plan.has(item)) continue;
    const raw = getRaw(item);
    const base = validId(raw) ? raw : slug(getName(item));
    plan.set(item, allocateId(base, used));
  }
  return plan;
}

// Apply a uniform world scale once to a root object. Blender multiplies scale
// by delta_scale, so delta_scale stays unchanged while location and
// delta_location are both scaled; delta_scale then contributes exactly once.
function scaleRoot(ob, factor) {
  if (factor === 1) return;
  const loc = ob.location;
  ob.location = [loc[0] * factor, loc[1] * factor, loc[2] * factor];
  const dl = ob.delta_location;
  ob.delta_location = [dl[0] * factor, dl[1] * factor, dl[2] * factor];
  const scale = ob.scale;
  ob.scale = [scale[0] * factor, scale[1] * factor, scale[2] * factor];
}

// Parent outside the active scene: scale the world matrix instead (Baku takes
// the 16 floats column-major here).
function scaleRootWorld(ob, factor) {
  if (factor === 1) return;
  const mw = ob.matrix_world;
  const flat = [];
  for (let c = 0; c < 4; c++) {
    for (let r = 0; r < 4; r++) {
      const value = mw[r][c];
      flat.push(r < 3 ? value * factor : value);
    }
  }
  ob.matrix_world = flat;
}

function scaleSceneRoots(sceneObjects, factor) {
  if (factor === 1) return;
  const inScene = new Set();
  for (let i = 0; i < sceneObjects.length; i++) inScene.add(sceneObjects[i]);
  for (let i = 0; i < sceneObjects.length; i++) {
    const ob = sceneObjects[i];
    const parent = ob.parent;
    if (parent === null || parent === undefined) scaleRoot(ob, factor);
    else if (!inScene.has(parent)) scaleRootWorld(ob, factor);
  }
}

const req = typeof params !== "undefined" && params !== null && typeof params === "object" ? params : {};
const action = req.action;

if (action === "import") {
  const source = req.path;
  if (typeof source !== "string" || source.length === 0) fail("import requires params.path");
  const labels = labelEntries(req.labels);
  const scene = C.scene;
  const unitScale = sceneWorldScale();
  const beforeNames = new Set();
  for (const ob of scene.objects) beforeNames.add(ob.name);

  const timing = req.timing;
  const charPlan = req.character || null;
  const importFilepath = req.import_path || source;
  if (timing) {
    if (beforeNames.size || unitScale !== 1) fail("import mechanical motion into an empty metre scene");
    if (!Number.isInteger(timing.fps) || timing.fps < 1 || timing.fps > 32767 ||
        !Number.isInteger(timing.frames) || timing.frames < 2 || timing.frames > 1048574) {
      fail("invalid mechanical clip timing");
    }
    scene.render.fps = timing.fps;
    scene.render.fps_base = 1;
    scene.render.frame_map_new = scene.render.frame_map_old;
  }
  if (charPlan) {
    if (beforeNames.size || unitScale !== 1) fail("import character clip into an empty metre scene");
    if (!Number.isInteger(charPlan.fps) || charPlan.fps < 1 || charPlan.fps > 32767) {
      fail("invalid character fps");
    }
    scene.render.fps = charPlan.fps;
    scene.render.fps_base = 1;
    scene.render.frame_map_new = scene.render.frame_map_old;
  }
  const beforeActionNames = new Set();
  for (const a of D.actions) beforeActionNames.add(a.name);
  const importOptions = { filepath: importFilepath };
  if (charPlan) importOptions.merge_vertices = true;
  const status = await bpy.ops.import_scene.gltf(importOptions);
  if (!Array.isArray(status) || !status.includes("FINISHED")) {
    fail("glTF import did not finish: " + String(status));
  }

  const newObjects = [];
  const newSet = new Set();
  for (const ob of scene.objects) {
    if (!beforeNames.has(ob.name)) {
      newObjects.push(ob);
      newSet.add(ob);
    }
  }
  if (timing) {
    const tracks = [];
    for (const ob of newObjects) {
      const data = ob.animation_data;
      if (!data || !data.action) continue;
      const strip = data.action.layers.get(0).strips.get(0);
      const paths = new Set();
      for (const curve of strip.channelbag(data.action_slot).fcurves) {
        if (curve.data_path === "location") paths.add("translation");
        else if (curve.data_path === "rotation_quaternion") paths.add("rotation");
        else fail("unsupported mechanical channel: " + curve.data_path);
        // glTF starts at zero seconds; bk motion starts at frame one.
        for (const key of curve.keyframe_points) key.co[0] += 1;
        curve.update();
      }
      for (const path of paths) tracks.push({name: ob.name, path});
    }
    if (!tracks.length) fail("missing mechanical animation tracks");
    scene.frame_start = 1;
    scene.frame_end = timing.frames;
    scene.frame_step = 1;
    scene["bk_fps"] = timing.fps;
    scene["bk_frames"] = timing.frames;
    scene["bk_tracks"] = JSON.stringify(tracks);
    scene.frame_set(1);
  }
  const writeCurvesSelect = (action, idblock) => {
    idblock.animation_data_create();
    idblock.animation_data.action = action;
    if (action.slots && action.slots.length) idblock.animation_data.action_slot = action.slots[0];
  };
  let importedCharacter = null;
  if (charPlan) {
    const fps = charPlan.fps;
    const newObjects = Array.from(scene.objects).filter(ob => !beforeNames.has(ob.name));
    const rigs = newObjects.filter(ob => ob.type === "ARMATURE");
    const rig = rigs.find(ob => ob.name === charPlan.rig_node) || rigs[0];
    if (!rig) fail("character import produced no ARMATURE object");

    const stripSuffix = (s) => String(s).replace(/\.\d{3}$/, "");
    const bagCurves = (action, slot) => {
      if (!action || !slot) return [];
      for (let li = 0; li < action.layers.length; li++) {
        const strips = action.layers[li].strips;
        for (let si = 0; si < strips.length; si++) {
          const bag = strips[si].channelbag(slot);
          if (bag) return Array.from(bag.fcurves);
        }
      }
      return [];
    };

    // Extract per-object, per-clip curves from the importer's own slot bindings (+1 frame shift).
    // Never assume slots[0]: one glTF animation creates one multi-slot Action shared by objects.
    const extracted = new Map(); // ob.name -> Map(clipName -> [{path, index, keys:[[frame,value]...]}])
    for (const ob of newObjects) {
      const ad = ob.animation_data;
      if (!ad) continue;
      const byClip = new Map();
      const addCandidate = (clipName, action, slot) => {
        if (!clipName || !action) return;
        const key = stripSuffix(clipName);
        const fcs = bagCurves(action, slot);
        if (!fcs.length) return;
        if (byClip.has(key)) return;
        const curves = [];
        for (const fc of fcs) {
          const keys = [];
          for (let ki = 0; ki < fc.keyframe_points.length; ki++) {
            const co = fc.keyframe_points[ki].co;
            keys.push([co[0] + 1, co[1]]);
          }
          curves.push({ path: fc.data_path, index: fc.array_index, keys });
        }
        byClip.set(key, curves);
      };
      if (ad.action && ad.action_slot) addCandidate(stripSuffix(ad.action.name), ad.action, ad.action_slot);
      for (const tr of ad.nla_tracks) {
        for (const st of tr.strips) {
          addCandidate(tr.name, st.action, st.action_slot);
        }
      }
      if (byClip.size) extracted.set(ob.name, byClip);
    }

    // Restore exact bone lengths from manifest (keeps bone rest orientation and head unchanged).
    C.view_layer.objects.active = rig;
    rig.select_set(true);
    bpy.ops.object.mode_set({ mode: "EDIT" });
    for (const b of charPlan.bones) {
      const eb = rig.data.edit_bones.get(b.name);
      if (eb && Number.isFinite(b.length) && b.length > 0) eb.length = b.length;
    }
    bpy.ops.object.mode_set({ mode: "OBJECT" });
    rig.select_set(false);
    C.view_layer.update();

    // Remove importer actions and NLA tracks so only clean single-ID actions remain.
    for (const ob of newObjects) {
      const ad = ob.animation_data;
      if (!ad) continue;
      for (const tr of Array.from(ad.nla_tracks)) {
        try { ad.nla_tracks.remove(tr); } catch (e) { tr.mute = true; }
      }
      ad.action = null;
    }
    for (const act of Array.from(D.actions)) {
      if (!beforeActionNames.has(act.name)) D.actions.remove(act);
    }

    const writeCurves = (action, idblock, curves) => {
      idblock.animation_data_create();
      idblock.animation_data.action = action;
      for (const c of curves) {
        const fc = action.fcurve_ensure_for_datablock(idblock, c.path, { index: c.index });
        fc.keyframe_points.add(c.keys.length);
        for (let i = 0; i < c.keys.length; i++) {
          fc.keyframe_points[i].co = [c.keys[i][0], c.keys[i][1]];
          fc.keyframe_points[i].interpolation = "LINEAR";
        }
        fc.update();
      }
      if (action.slots && action.slots.length) {
        // Use the slot bound on animation_data after fcurve creation when present.
        const curSlot = idblock.animation_data.action_slot;
        if (!curSlot || !bagCurves(action, curSlot).length) {
          for (const sl of action.slots) {
            if (bagCurves(action, sl).length) { idblock.animation_data.action_slot = sl; break; }
          }
        }
      }
      if (!bagCurves(action, idblock.animation_data.action_slot).length && curves.length) {
        fail("created action did not bind its channelbag slot for " + idblock.name);
      }
    };

    const lerpSample = (st, t, ti) => {
      if (t <= st.times[0]) return st.values[0][ti];
      for (let i = 1; i < st.times.length; i++) {
        if (t <= st.times[i]) {
          const a = st.times[i - 1], b = st.times[i];
          const u = b === a ? 0 : (t - a) / (b - a);
          return st.values[i - 1][ti] * (1 - u) + st.values[i][ti] * u;
        }
      }
      return st.values[st.values.length - 1][ti];
    };

    const resolvedClips = [];
    const faceActionsByMesh = new Map();
    for (const clip of charPlan.clips) {
      let boneAct = null;
      let faceAct = null;
      const rigCurves = extracted.get(rig.name) && extracted.get(rig.name).get(clip.name);
      if (clip.has_bone_action !== false || (rigCurves && rigCurves.length)) {
        if (!rigCurves || !rigCurves.length) fail("missing imported bone curves for clip " + clip.name);
        boneAct = D.actions.new(clip.name + ".Body");
        boneAct.use_fake_user = true;
        boneAct["bk_clip_name"] = clip.name;
        boneAct["bk_clip_role"] = "body";
        writeCurves(boneAct, rig, rigCurves);
        const track = rig.animation_data.nla_tracks.new();
        track.name = clip.name;
        track.mute = true;
        const strip = track.strips.new(clip.name + ".Body", 1, boneAct);
        strip.action_frame_start = 1;
        strip.action_frame_end = clip.frames;
        strip.frame_start = 1;
        strip.frame_end = clip.frames;
        rig.animation_data.action = null;
      }

      const tracksForClip = (charPlan.shape_tracks || []).filter(st => st.clip === clip.name);
      if (tracksForClip.length) {
        const meshNames = Array.from(new Set(tracksForClip.map(st => st.node)));
        for (const meshName of meshNames) {
          const meshObj = newObjects.find(ob => ob.type === "MESH" && ob.name === meshName && ob.data && ob.data.shape_keys) ||
            newObjects.find(ob => ob.type === "MESH" && ob.data && ob.data.shape_keys);
          if (!meshObj) fail("no shape-key mesh found for character weights on " + meshName);
          const keysData = meshObj.data.shape_keys;
          keysData.animation_data_create();
          const actName = meshNames.length > 1 ? clip.name + ".Face." + meshName : clip.name + ".Face";
          faceAct = D.actions.new(actName);
          faceAct.use_fake_user = true;
          faceAct["bk_clip_name"] = clip.name;
          faceAct["bk_clip_role"] = "face";
          const targetNamesSet = new Set();
          for (const st of tracksForClip.filter(s => s.node === meshName)) {
            for (const tn of st.target_names) targetNamesSet.add(tn);
          }
          const curves = [];
          for (const tn of targetNamesSet) {
            if (!keysData.key_blocks.get(tn)) continue;
            const keys = [];
            for (let i = 0; i < clip.frames; i++) {
              const t = i / fps;
              let val = 0;
              for (const st of tracksForClip) {
                const ti = st.target_names.indexOf(tn);
                if (ti >= 0) { val = lerpSample(st, t, ti); break; }
              }
              keys.push([1 + i, val]);
            }
            curves.push({ path: `key_blocks["${tn}"].value`, index: 0, keys });
          }
          writeCurves(faceAct, keysData, curves);
          if (!faceActionsByMesh.has(meshName)) faceActionsByMesh.set(meshName, []);
          faceActionsByMesh.get(meshName).push({ clip: clip.name, action: faceAct });
          const ft = keysData.animation_data.nla_tracks.new();
          ft.name = clip.name;
          ft.mute = true;
          const strip = ft.strips.new(actName, 1, faceAct);
          strip.action_frame_start = 1;
          strip.action_frame_end = clip.frames;
          strip.frame_start = 1;
          strip.frame_end = clip.frames;
          keysData.animation_data.action = null;
        }
      }

      const cleanAux = [];
      for (const aux of (clip.aux_actions || [])) {
        const ob = newObjects.find(o => o.name === aux.object && o.animation_data) ||
          newObjects.find(o => o.name && stripSuffix(o.name) === aux.object && o.animation_data);
        if (!ob) fail("missing imported aux object for " + aux.object);
        const auxMap = extracted.get(ob.name);
        let curves = auxMap ? auxMap.get(clip.name) : null;
        if (!curves || !curves.length) {
          // The importer may place the object action under the animation name even when shared action was renamed;
          // fall back to searching all extracted clip bags for this object's non-pose curves.
          for (const m of extracted.values()) {
            const cand = m.get(clip.name) || m.get(stripSuffix(clip.name));
            if (cand && cand.length && cand.every(c => c.path !== undefined)) { curves = cand; break; }
          }
        }
        if (!curves || !curves.length) fail("missing imported aux curves for " + aux.object + " in clip " + clip.name);
        curves = curves.filter(c => !c.path.startsWith("pose.bones["));
        if (!curves.length) fail("aux curves empty for " + aux.object);
        const actName = clip.name + ".Gaze";
        const auxAct = D.actions.new(actName);
        auxAct.use_fake_user = true;
        writeCurves(auxAct, ob, curves);
        ob.animation_data.action = null;
        cleanAux.push({ object: ob.name, action: auxAct.name });
      }

      resolvedClips.push({
        name: clip.name,
        bone_action: boneAct ? boneAct.name : null,
        face_action: faceAct ? faceAct.name : null,
        aux_actions: cleanAux,
        fps: fps,
        frames: clip.frames,
        expected_tracks: clip.expected_tracks,
      });
    }

    for (const tr of rig.animation_data.nla_tracks) tr.mute = true;
    const first = resolvedClips[0];
    if (first.bone_action) {
      const ba = D.actions.get(first.bone_action);
      writeCurvesSelect(ba, rig);
    } else {
      rig.animation_data.action = null;
    }
    for (const ob of newObjects) {
      if (ob.type === "ARMATURE") continue;
      if (ob.type === "MESH" && ob.data.shape_keys) {
        const kd = ob.data.shape_keys;
        if (!kd.animation_data) continue;
        for (const tr of kd.animation_data.nla_tracks) tr.mute = true;
        const entry = (faceActionsByMesh.get(ob.name) || []).find(e => e.clip === first.name);
        if (entry) writeCurvesSelect(entry.action, kd);
        else kd.animation_data.action = null;
      } else if (ob.animation_data) {
        const auxMatch = (first.aux_actions || []).find(a => a.object === ob.name);
        for (const tr of ob.animation_data.nla_tracks) tr.mute = true;
        if (auxMatch) writeCurvesSelect(D.actions.get(auxMatch.action), ob);
        else ob.animation_data.action = null;
      }
    }

    scene.frame_start = 1;
    scene.frame_end = first.frames;
    scene.frame_step = 1;
    scene["bk_fps"] = fps;
    scene["bk_frames"] = first.frames;
    scene["bk_clip_kind"] = "character";
    scene["bk_active_clip"] = first.name;
    scene["bk_clips"] = JSON.stringify(resolvedClips);
    scene["bk_bones"] = JSON.stringify(charPlan.bones);
    scene["bk_face_shape_keys"] = JSON.stringify(charPlan.face_shape_keys || []);
    scene["bk_face_bones"] = JSON.stringify(charPlan.face_bones || []);
    scene["bk_body_bones"] = JSON.stringify(charPlan.body_bones || []);
    scene.frame_set(1);
    C.view_layer.update();
    importedCharacter = {
      fps: fps,
      frames: first.frames,
      rig_node: rig.name,
      clips: resolvedClips,
      bones: charPlan.bones.length,
    };
  }
  if (unitScale !== 1) {
    const inv = 1 / unitScale;
    const inNew = new Set();
    for (let i = 0; i < newObjects.length; i++) inNew.add(newObjects[i]);
    for (let i = 0; i < newObjects.length; i++) {
      const ob = newObjects[i];
      const parent = ob.parent;
      if (parent === null || parent === undefined) scaleRoot(ob, inv);
      else if (!inNew.has(parent)) scaleRootWorld(ob, inv);
    }
  }
  C.view_layer.update();

  const newParts = sceneParts(scene).filter((ob) => newSet.has(ob));
  const reserved = [];
  for (const ob of scene.objects) {
    if (!newSet.has(ob)) {
      const raw = ob["bk_id"];
      if (validId(raw)) reserved.push(raw);
    }
  }
  const records = newParts.map((ob) => {
    const raw = ob["bk_id"];
    return {
      ob: ob,
      name: ob.name,
      baseName: baseObjectName(ob.name),
      rawId: validId(raw) ? raw : null,
      id: null,
    };
  });
  const idPlan = planIds(records, reserved, (r) => r.name, (r) => r.ob["bk_id"]);
  for (let i = 0; i < records.length; i++) records[i].id = idPlan.get(records[i]);

  const resolvedLabels = [];
  for (let i = 0; i < labels.length; i++) {
    const key = labels[i].key;
    let matches = records.filter((r) => r.id === key);
    if (matches.length > 1) fail("ambiguous label target '" + key + "' (multiple imported parts)");
    if (matches.length === 0) matches = records.filter((r) => r.name === key);
    if (matches.length > 1) fail("ambiguous label target '" + key + "' (multiple imported parts)");
    if (matches.length === 0) {
      matches = records.filter((r) => r.rawId !== null && r.rawId === key);
      if (matches.length > 1) fail("ambiguous label target '" + key + "' (duplicate source ids)");
    }
    if (matches.length === 0) {
      matches = records.filter((r) => r.baseName === key);
      if (matches.length > 1) fail("ambiguous label target '" + key + "' (multiple base names)");
    }
    if (matches.length === 0) fail("unmatched label target '" + key + "'");
    resolvedLabels.push({ target: matches[0], value: labels[i].value });
  }

  for (let i = 0; i < records.length; i++) records[i].ob["bk_id"] = records[i].id;
  for (let i = 0; i < resolvedLabels.length; i++) {
    resolvedLabels[i].target.ob["bk_label"] = resolvedLabels[i].value;
  }
  C.view_layer.update();
  const importReport = {
    action: "import",
    path: source,
    scale: clean(unitScale),
    parts: partsInfo(records.map((r) => r.ob)),
  };
  if (importedCharacter) importReport.character = importedCharacter;
  return importReport;
}

if (action === "export") {
  const dest = req.path;
  if (typeof dest !== "string" || dest.length === 0) fail("export requires params.path");
  if (!D.filepath) {
    fail("export requires an open disposable .blend copy (session.open); open a copy before exporting");
  }
  const scene = C.scene;
  const unitScale = sceneWorldScale();
  const tracks = scene["bk_tracks"];
  const sceneObjects = Array.from(scene.objects);
  const fps = scene["bk_fps"];
  const frames = scene["bk_frames"];
  const isCharacter = scene["bk_clip_kind"] === "character" || scene["bk_clips"] != null;
  if (!isCharacter && tracks == null && (fps != null || frames != null || sceneObjects.some(ob => ob["bk_motion"] != null))) {
    fail("mechanical track list is missing");
  }
  const options = {
    filepath: dest,
    export_format: "GLB",
    export_extras: true,
    export_apply: true,
  };
  let motion = null;
  let character = null;
  if (isCharacter) {
    if (tracks !== undefined && tracks !== null) {
      fail("character export does not mix with mechanical bk_tracks");
    }
    if (unitScale !== 1 || !Number.isInteger(fps) || fps < 1 || fps > 32767 || !Number.isInteger(frames) || frames < 2) {
      fail("character export requires meter units, positive bk_fps and bk_frames >= 2");
    }
    if (scene.frame_start !== 1 || scene.frame_end !== frames || scene.frame_step !== 1 ||
        scene.render.fps !== fps || scene.render.fps_base !== 1 || scene.render.frame_map_old !== scene.render.frame_map_new) {
      fail("scene timing differs from the character clock; restore the original clock before export");
    }
    const rigs = sceneObjects.filter(ob => ob.type === "ARMATURE");
    if (rigs.length !== 1) {
      fail("character export requires exactly one ARMATURE object in the active scene, found " + rigs.length);
    }
    const rig = rigs[0];
    const bones = [];
    const boneNames = new Set();
    for (const b of rig.data.bones) {
      bones.push({
        name: b.name,
        parent: b.parent ? b.parent.name : null,
        head: [clean(b.head_local[0]), clean(b.head_local[1]), clean(b.head_local[2])],
        tail: [clean(b.tail_local[0]), clean(b.tail_local[1]), clean(b.tail_local[2])],
        length: b.length,
      });
      boneNames.add(b.name);
    }
    const rawClips = JSON.parse(scene["bk_clips"]);
    if (!Array.isArray(rawClips) || !rawClips.length) fail("bk_clips must be a nonempty JSON array");

    const actionCurves = (action) => {
      const out = [];
      for (let li = 0; li < action.layers.length; li++) {
        const strips = action.layers[li].strips;
        for (let si = 0; si < strips.length; si++) {
          const bags = strips[si].channelbags;
          for (let bi = 0; bi < bags.length; bi++) {
            const fcs = bags[bi].fcurves;
            for (let ci = 0; ci < fcs.length; ci++) out.push(fcs[ci]);
          }
        }
      }
      return out;
    };
    const faceMeshes = sceneObjects.filter(ob => ob.type === "MESH" && ob.data && ob.data.shape_keys);
    const findActionOn = (dataOwner, actionName, expectedOwnerName) => {
      if (!actionName) return null;
      const act = D.actions.get(actionName);
      if (!act) fail("character action missing: " + actionName);
      if (dataOwner.animation_data) {
        if (dataOwner.animation_data.action && dataOwner.animation_data.action.name === act.name) return dataOwner;
        for (const tr of dataOwner.animation_data.nla_tracks) {
          for (const st of tr.strips) if (st.action && st.action.name === act.name) return dataOwner;
        }
      }
      fail("action " + act.name + " is not bound to expected owner " + expectedOwnerName);
    };

    const clipPlans = [];
    const clipNamesSeen = new Set();
    for (const c of rawClips) {
      if (!c || typeof c !== "object" || typeof c.name !== "string" || !c.name || clipNamesSeen.has(c.name)) {
        fail("bk_clips entries need unique nonempty names");
      }
      clipNamesSeen.add(c.name);
      if (!Number.isInteger(c.frames) || c.frames < 2 || (c.fps !== undefined && c.fps !== fps)) {
        fail("clip " + c.name + " has invalid frames or fps mismatch with scene fps " + fps);
      }
      const boneAction = c.bone_action || null;
      const faceAction = c.face_action || null;
      const auxActions = Array.isArray(c.aux_actions) ? c.aux_actions : [];
      if (!boneAction && !faceAction && !auxActions.length) fail("clip " + c.name + " needs at least one action");
      const expectedMap = new Map();
      if (boneAction) {
        const owner = findActionOn(rig, boneAction, rig.name);
        const act = D.actions.get(boneAction);
        for (const curve of actionCurves(act)) {
          const m = /^pose\.bones\["([^"]+)"\]\.(location|rotation_quaternion|rotation_euler|scale)$/.exec(curve.data_path);
          if (m && boneNames.has(m[1])) {
            const path = m[2] === "location" ? "translation" : m[2] === "scale" ? "scale" : "rotation";
            expectedMap.set(m[1] + "\n" + path, { node: m[1], path: path });
          } else if (curve.data_path === "location" || curve.data_path === "rotation_quaternion" || curve.data_path === "rotation_euler") {
            const path = curve.data_path === "location" ? "translation" : "rotation";
            expectedMap.set(rig.name + "\n" + path, { node: rig.name, path: path });
          }
        }
        void owner;
      }
      if (faceAction) {
        const act = D.actions.get(faceAction);
        for (const fm of faceMeshes) {
          const sk = fm.data.shape_keys;
          let bound = sk.animation_data && sk.animation_data.action && sk.animation_data.action.name === act.name;
          if (!bound && sk.animation_data) {
            for (const tr of sk.animation_data.nla_tracks) {
              for (const st of tr.strips) if (st.action && st.action.name === act.name) bound = true;
            }
          }
          if (bound && actionCurves(act).length) {
            expectedMap.set(fm.name + "\nweights", { node: fm.name, path: "weights" });
          }
        }
      }
      const cleanAux = [];
      for (const aux of auxActions) {
        if (!aux || typeof aux.object !== "string" || typeof aux.action !== "string") {
          fail("clip " + c.name + " aux_actions entries need object and action strings");
        }
        const ob = sceneObjects.find(o => o.name === aux.object);
        if (!ob) fail("aux action object missing from scene: " + aux.object);
        findActionOn(ob, aux.action, ob.name);
        const act = D.actions.get(aux.action);
        for (const curve of actionCurves(act)) {
          const path = curve.data_path === "location" ? "translation" :
            (curve.data_path === "rotation_quaternion" || curve.data_path === "rotation_euler") ? "rotation" :
            curve.data_path === "scale" ? "scale" : null;
          if (path) expectedMap.set(ob.name + "\n" + path, { node: ob.name, path: path });
        }
        cleanAux.push({ object: ob.name, action: aux.action });
      }
      const expectedTracks = Array.from(expectedMap.values()).sort((a, b) =>
        a.node < b.node ? -1 : a.node > b.node ? 1 : a.path < b.path ? -1 : a.path > b.path ? 1 : 0);
      if (!expectedTracks.length) fail("clip " + c.name + " has no exportable keyframe curves");
      clipPlans.push({
        name: c.name,
        bone_action: boneAction,
        face_action: faceAction,
        aux_actions: cleanAux,
        fps: fps,
        frames: c.frames,
        expected_tracks: expectedTracks,
      });
    }

    const parseListProp = (key, fallback) => {
      const raw = scene[key];
      if (raw === undefined || raw === null) return fallback;
      const parsed = JSON.parse(raw);
      if (!Array.isArray(parsed)) fail(key + " must be a JSON array");
      return parsed;
    };
    const defaultFaceKeys = faceMeshes.length
      ? Array.from(faceMeshes[0].data.shape_keys.key_blocks).map(k => k.name).filter(n => n !== "Basis")
      : [];
    const faceShapeKeys = parseListProp("bk_face_shape_keys", defaultFaceKeys);
    const faceBones = parseListProp("bk_face_bones", []);
    const bodyBones = parseListProp("bk_body_bones", Array.from(boneNames).filter(n => !faceBones.includes(n)));

    // Bake constrained pose bones into each clip's bone action on this disposable export copy.
    // Cross-object constraints (e.g. DAMPED_TRACK to GazeTarget) or IK constraints are evaluated
    // with all of the clip's actions active together so per-action glTF export bakes the true pose.
    const mul4 = (a, b) => {
      const o = new Array(16).fill(0);
      for (let r = 0; r < 4; r++) for (let c = 0; c < 4; c++) {
        let s = 0;
        for (let k = 0; k < 4; k++) s += a[4 * r + k] * b[4 * k + c];
        o[4 * r + c] = s;
      }
      return o;
    };
    const invRigid = (m) => {
      const o = [0,0,0,0, 0,0,0,0, 0,0,0,0, 0,0,0,1];
      for (let r = 0; r < 3; r++) for (let c = 0; c < 3; c++) o[4 * r + c] = m[4 * c + r];
      for (let r = 0; r < 3; r++) o[4 * r + 3] = -(o[4 * r + 0] * m[3] + o[4 * r + 1] * m[7] + o[4 * r + 2] * m[11]);
      return o;
    };
    const flatRow = (m) => [m[0][0],m[0][1],m[0][2],m[0][3], m[1][0],m[1][1],m[1][2],m[1][3], m[2][0],m[2][1],m[2][2],m[2][3], 0,0,0,1];
    const quatFromMat = (m) => {
      const m00=m[0], m01=m[1], m02=m[2], m10=m[4], m11=m[5], m12=m[6], m20=m[8], m21=m[9], m22=m[10];
      const tr = m00 + m11 + m22;
      let qw, qx, qy, qz;
      if (tr > 0) {
        const s = Math.sqrt(tr + 1) * 2;
        qw = 0.25 * s; qx = (m21 - m12) / s; qy = (m02 - m20) / s; qz = (m10 - m01) / s;
      } else if (m00 > m11 && m00 > m22) {
        const s = Math.sqrt(1 + m00 - m11 - m22) * 2;
        qw = (m21 - m12) / s; qx = 0.25 * s; qy = (m01 + m10) / s; qz = (m02 + m20) / s;
      } else if (m11 > m22) {
        const s = Math.sqrt(1 + m11 - m00 - m22) * 2;
        qw = (m02 - m20) / s; qx = (m01 + m10) / s; qy = 0.25 * s; qz = (m12 + m21) / s;
      } else {
        const s = Math.sqrt(1 + m22 - m00 - m11) * 2;
        qw = (m10 - m01) / s; qx = (m02 + m20) / s; qy = (m12 + m21) / s; qz = 0.25 * s;
      }
      const n = Math.hypot(qw, qx, qy, qz) || 1;
      return [qw / n, qx / n, qy / n, qz / n];
    };
    const restLocalFlat = new Map();
    for (const b of rig.data.bones) restLocalFlat.set(b.name, flatRow(b.matrix_local));

    const constrainedBones = [];
    for (const pb of rig.pose.bones) {
      let activeCons = false;
      for (const c of pb.constraints) if (!c.mute && c.influence !== 0) activeCons = true;
      if (activeCons) {
        constrainedBones.push(pb);
        if (boneNames.has(pb.name)) {
          for (const cp of clipPlans) {
            if (cp.bone_action && !cp.expected_tracks.some(t => t.node === pb.name && t.path === "rotation")) {
              cp.expected_tracks.push({ node: pb.name, path: "rotation" });
            }
          }
        }
      }
    }

    const bagCurvesForSlot = (action, slot) => {
      for (let li = 0; li < action.layers.length; li++) {
        const strips = action.layers[li].strips;
        for (let si = 0; si < strips.length; si++) {
          const bag = strips[si].channelbag(slot);
          if (bag) return Array.from(bag.fcurves);
        }
      }
      return [];
    };
    if (constrainedBones.length) {
      const nlaOwners = [rig];
      for (const fm of faceMeshes) nlaOwners.push(fm.data.shape_keys);
      for (const cp of clipPlans) {
        for (const aux of cp.aux_actions) {
          const ob = sceneObjects.find(o => o.name === aux.object);
          if (ob && !nlaOwners.includes(ob)) nlaOwners.push(ob);
        }
      }
      // Phase 1: sample every clip with all of its own actions active and constraints enabled.
      const samplesByClip = new Map();
      for (const cp of clipPlans) {
        for (const owner of nlaOwners) {
          if (!owner.animation_data) continue;
          owner.animation_data.action = null;
          for (const tr of owner.animation_data.nla_tracks) tr.mute = true;
        }
        if (cp.bone_action) {
          const ba = D.actions.get(cp.bone_action);
          rig.animation_data.action = ba;
          if (ba.slots && ba.slots.length) rig.animation_data.action_slot = ba.slots[0];
        }
        if (cp.face_action) {
          for (const fm of faceMeshes) {
            const kd = fm.data.shape_keys;
            const fa = D.actions.get(cp.face_action);
            const bag0 = fa.layers[0].strips[0];
            let matched = false;
            for (const sl of fa.slots) {
              const bag = bag0.channelbag(sl);
              if (!bag || !bag.fcurves.length) continue;
              const m0 = /^key_blocks\["([^"]+)"\]/.exec(bag.fcurves[0].data_path);
              if (m0 && kd.key_blocks.get(m0[1])) matched = true;
              break;
            }
            if (matched) {
              kd.animation_data_create();
              kd.animation_data.action = fa;
              if (fa.slots && fa.slots.length) kd.animation_data.action_slot = fa.slots[0];
            }
          }
        }
        for (const aux of cp.aux_actions) {
          const ob = sceneObjects.find(o => o.name === aux.object);
          if (ob) {
            ob.animation_data_create();
            const aa = D.actions.get(aux.action);
            ob.animation_data.action = aa;
            if (aa.slots && aa.slots.length) ob.animation_data.action_slot = aa.slots[0];
          }
        }
        const sampled = constrainedBones.map(() => []);
        for (let f = 1; f <= cp.frames; f++) {
          scene.frame_set(f);
          C.view_layer.update();
          const dgn = C.evaluated_depsgraph_get();
          const rEv = rig.evaluated_get(dgn);
          for (let bi = 0; bi < constrainedBones.length; bi++) {
            const name = constrainedBones[bi].name;
            const pbEv = rEv.pose.bones.get(name);
            const poseM = flatRow(pbEv.matrix);
            let basis;
            if (pbEv.parent) {
              const parentPose = flatRow(rEv.pose.bones.get(pbEv.parent.name).matrix);
              const restL = restLocalFlat.get(name);
              const restP = restLocalFlat.get(pbEv.parent.name);
              const relRest = mul4(invRigid(restP), restL);
              basis = mul4(invRigid(relRest), mul4(invRigid(parentPose), poseM));
            } else {
              basis = mul4(invRigid(restLocalFlat.get(name)), poseM);
            }
            sampled[bi].push([f, basis]);
          }
        }
        samplesByClip.set(cp.name, sampled);
      }

      // Phase 2: mute constraints once and write baked basis curves into each clip's bone action.
      for (const pb of constrainedBones) {
        pb.rotation_mode = "QUATERNION";
        for (const c of pb.constraints) c.mute = true;
      }
      for (const cp of clipPlans) {
        const targetBoneAct = cp.bone_action ? D.actions.get(cp.bone_action) : null;
        const sampled = samplesByClip.get(cp.name);
        if (!targetBoneAct || !sampled) continue;
        rig.animation_data.action = targetBoneAct;
        if (targetBoneAct.slots && targetBoneAct.slots.length) {
          rig.animation_data.action_slot = targetBoneAct.slots[0];
        }
        void bagCurvesForSlot;
        for (let bi = 0; bi < constrainedBones.length; bi++) {
          const bn = constrainedBones[bi].name;
          for (let ax = 0; ax < 4; ax++) {
            const path = `pose.bones["${bn}"].rotation_quaternion`;
            const fc = targetBoneAct.fcurve_ensure_for_datablock(rig, path, { index: ax });
            fc.keyframe_points.clear();
            fc.keyframe_points.add(cp.frames);
            for (let k = 0; k < cp.frames; k++) {
              const pair = sampled[bi][k];
              fc.keyframe_points[k].co = [pair[0], quatFromMat(pair[1])[ax]];
              fc.keyframe_points[k].interpolation = "LINEAR";
            }
            fc.update();
          }
        }
      }
      for (const owner of nlaOwners) {
        if (!owner.animation_data) continue;
        owner.animation_data.action = null;
        for (const tr of owner.animation_data.nla_tracks) tr.mute = true;
      }
      for (const cp of clipPlans) {
        if (cp.bone_action) D.actions.get(cp.bone_action).use_fake_user = true;
        if (cp.face_action) D.actions.get(cp.face_action).use_fake_user = true;
        for (const aux of cp.aux_actions) D.actions.get(aux.action).use_fake_user = true;
      }
      scene.frame_set(1);
      C.view_layer.update();
    }

    character = {
      fps: fps,
      frames: frames,
      rig_node: rig.name,
      bones: bones,
      clips: clipPlans,
      face_shape_keys: faceShapeKeys,
      face_bones: faceBones,
      body_bones: bodyBones,
    };
    options.export_apply = false;
    options.export_animations = true;
    options.export_animation_mode = "ACTIONS";
    options.export_anim_slide_to_zero = true;
    options.export_force_sampling = true;
    options.export_frame_step = 1;
    options.export_optimize_animation_size = false;
    options.export_influence_nb = 4;
    options.export_try_sparse_sk = false;
    options.export_try_omit_sparse_sk = false;
  } else if (tracks !== undefined && tracks !== null) {
    if (unitScale !== 1 || !Number.isInteger(fps) || fps < 1 || !Number.isInteger(frames) || frames < 2) {
      fail("mechanical export requires meter units, positive bk_fps and bk_frames >= 2");
    }
    if (scene.frame_start !== 1 || scene.frame_end !== frames || scene.frame_step !== 1 ||
        scene.render.fps !== fps || scene.render.fps_base !== 1 || scene.render.frame_map_old !== scene.render.frame_map_new) {
      fail("scene timing differs from the mechanical clip; restore the original clock before export");
    }
    motion = { fps, frames, tracks: JSON.parse(tracks) };
    options.export_animation_mode = "SCENE";
    options.export_frame_range = true;
    options.export_anim_slide_to_zero = true;
  }
  for (let i = 0; i < sceneObjects.length; i++) {
    const ob = sceneObjects[i];
    const allowedArmature = isCharacter && ob.type === "ARMATURE";
    if (ob.type !== "MESH" && ob.type !== "EMPTY" && !allowedArmature) {
      fail(
        "export supports only MESH and EMPTY objects in the active scene; found " +
          ob.type +
          " object '" +
          ob.name +
          "'"
      );
    }
    if (ob.type === "EMPTY") {
      const instance = ob.instance_type;
      if (instance && instance !== "NONE") {
        fail("export does not support instanced EMPTY object '" + ob.name + "' (" + instance + ")");
      }
    }
  }

  scaleSceneRoots(sceneObjects, unitScale);

  const parts = sceneParts(scene);
  const idTargets = isCharacter
    ? sceneObjects.filter(ob => ob.type === "MESH" || ob.type === "EMPTY" || ob.type === "ARMATURE")
    : parts;
  const records = [];
  for (let i = 0; i < idTargets.length; i++) {
    const ob = idTargets[i];
    const rawId = ob["bk_id"];
    const rawLabel = ob["bk_label"];
    records.push({
      ob: ob,
      rawId: rawId,
      label: rawLabel !== undefined && rawLabel !== null ? labelValue(ob, rawLabel) : null,
    });
  }
  const idPlan = planIds(records, [], (r) => r.ob.name, (r) => r.rawId);
  for (let i = 0; i < sceneObjects.length; i++) clearProps(sceneObjects[i]);
  for (let i = 0; i < records.length; i++) {
    const rec = records[i];
    rec.ob["bk_id"] = idPlan.get(rec);
    if (rec.label !== null) rec.ob["bk_label"] = rec.label;
  }
  for (let i = 0; i < sceneObjects.length; i++) {
    const ob = sceneObjects[i];
    if (ob.type === "MESH" && ob.data) clearProps(ob.data);
  }
  const seenMaterials = new Set();
  const clearMaterial = (mat) => {
    if (!mat || seenMaterials.has(mat)) return;
    seenMaterials.add(mat);
    clearProps(mat);
  };
  for (let i = 0; i < sceneObjects.length; i++) {
    const ob = sceneObjects[i];
    if (ob.type !== "MESH") continue;
    const data = ob.data;
    if (data && data.materials) {
      for (let s = 0; s < data.materials.length; s++) clearMaterial(data.materials[s]);
    }
    const slots = ob.material_slots;
    if (slots) {
      for (let s = 0; s < slots.length; s++) clearMaterial(slots[s].material);
    }
  }
  clearProps(scene);
  C.view_layer.update();

  const status = await bpy.ops.export_scene.gltf(options);
  if (!Array.isArray(status) || !status.includes("FINISHED")) {
    fail("glTF export did not finish: " + String(status));
  }
  const report = {
    action: "export",
    path: dest,
    scale: clean(unitScale),
    parts: partsInfo(parts),
  };
  if (motion) report.motion = motion;
  if (character) report.character = character;
  return report;
}

if (action === "label") {
  const labels = labelEntries(req.labels);
  if (labels.length === 0) fail("label requires params.labels");
  const scene = C.scene;
  const unitScale = sceneWorldScale();
  const allParts = sceneParts(scene);
  const resolved = [];
  for (let i = 0; i < labels.length; i++) {
    const key = labels[i].key;
    let matches = allParts.filter((ob) => typeof ob["bk_id"] === "string" && ob["bk_id"] === key);
    if (matches.length > 1) fail("ambiguous label target '" + key + "' (duplicate id)");
    if (matches.length === 0) matches = allParts.filter((ob) => ob.name === key);
    if (matches.length === 0) fail("unmatched label target '" + key + "'");
    resolved.push({ ob: matches[0], value: labels[i].value });
  }
  for (let i = 0; i < resolved.length; i++) {
    resolved[i].ob["bk_label"] = resolved[i].value;
  }
  C.view_layer.update();
  const touched = new Set();
  for (let i = 0; i < resolved.length; i++) touched.add(resolved[i].ob);
  const affected = allParts.filter((ob) => touched.has(ob));
  return {
    action: "label",
    scale: clean(unitScale),
    parts: partsInfo(affected),
  };
}

fail('params.action must be "import", "export", or "label"');
