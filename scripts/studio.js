// Baku Kit controlled studio capture (Psychoscript, runs inside Baku 0.7.5).
//
// Contract: run in a fresh, disposable session that reopened the final GLB
// through scripts/glb.js import (or in a disposable copy of that scene). The
// script never saves the scene. It locks a deterministic studio rig on one
// target part, renders a product close-up, controlled material A/B pair and
// same-material control, renders a target visibility mask, then restores the
// source scene state and removes every helper datablock it created.
//
// params:
//   action: "capture" (required)
//   glb: path to the raw reopened GLB under the script.run root (required;
//        used to verify original node ids, primitive/material references,
//        dependency URIs, triangle winding and doubleSided culling)
//   out_dir: existing absolute directory for the seven PNG renders (required;
//            must be writable through script.run root for fresh-file checks)
//   target?: non-empty string bk_id of one visible MESH part. Required when
//            the reopened scene has more than one visible MESH; omitted only
//            when exactly one visible MESH part exists.
//   resolution?: integer 16..8192, default 1024 (square output)
//   samples?: integer 1..65535, default 16 (Cycles CPU, no denoise, no adaptive)
//   seed?: integer 0..2147483647, default 20261219 (Cycles fixed seed)
//
// Outputs (fresh files, existing paths fail before scene changes):
//   product-closeup.png                  source material, locked studio rig
//   product-closeup-mask.png             visible target / black occluders
//   product-closeup-target-only-mask.png isolated target, same camera
//   product-closeup-no-target.png        target hidden, same camera and light
//   material-a.png                       controlled material A on target only
//   material-b.png                       controlled material B on target only
//   material-control.png                 material A again (same-material control)
//
// All physical lengths are metres; scene unit_settings METRIC scale_length is
// honoured like preview.js/inspect.js. Camera, framing, world, three-point
// SUN rig, Cycles CPU settings, exposure, color management, resolution, seed
// and target are fixed before any material override and returned as identical
// per-variant `locked` snapshots.

function fail(message) {
  throw new Error("studio: " + message);
}

const clean = (value) => (value === 0 ? 0 : value);

function isObj(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function finiteNumber(value, name, positive) {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    fail(name + " must be a finite number");
  }
  if (positive && !(value > 0)) fail(name + " must be greater than zero");
  return value;
}

function normalize(v) {
  const l = Math.sqrt(v[0] * v[0] + v[1] * v[1] + v[2] * v[2]);
  if (!(l > 0)) fail("internal zero-length vector");
  return [v[0] / l, v[1] / l, v[2] / l];
}

function cross(a, b) {
  return [
    a[1] * b[2] - a[2] * b[1],
    a[2] * b[0] - a[0] * b[2],
    a[0] * b[1] - a[1] * b[0],
  ];
}

function scaleAdd(base, ...terms) {
  const out = [base[0], base[1], base[2]];
  for (const term of terms) {
    const k = term[0];
    const v = term[1];
    out[0] += k * v[0];
    out[1] += k * v[1];
    out[2] += k * v[2];
  }
  return out;
}

function vecArray(value, length) {
  const out = [];
  for (let i = 0; i < length; i++) out.push(clean(value[i]));
  return out;
}

const req = (typeof params === "object" && params !== null) ? params : {};
if (!isObj(req)) fail("params must be a JSON object with action \"capture\"");
const ALLOWED = ["action", "glb", "out_dir", "target", "resolution", "samples", "seed"];
for (const key of Object.keys(req)) {
  if (!ALLOWED.includes(key)) {
    fail("unknown parameter " + JSON.stringify(key) + "; accepted: " + ALLOWED.join(", "));
  }
}
if (req.action !== "capture") fail("params.action must be \"capture\"");
if (typeof req.glb !== "string" || req.glb.length === 0) {
  fail("params.glb must be a non-empty path to the reopened GLB under the script.run root");
}

if (typeof req.out_dir !== "string" || req.out_dir.length === 0) {
  fail("params.out_dir must be a non-empty directory path");
}
const outDir = req.out_dir.replace(/\/+$/, "");
if (outDir.length === 0) fail("params.out_dir must name a directory");
const pathJoin = (dir, name) => (dir.endsWith("/") ? dir + name : dir + "/" + name);

let targetParam = null;
if (req.target !== undefined && req.target !== null) {
  if (typeof req.target !== "string" || req.target.trim().length === 0) {
    fail("params.target must be a non-empty string bk_id");
  }
  targetParam = req.target;
}

let resolution = 1024;
if (req.resolution !== undefined && req.resolution !== null) {
  if (typeof req.resolution !== "number" || !Number.isInteger(req.resolution) ||
      req.resolution < 16 || req.resolution > 8192) {
    fail("params.resolution must be an integer from 16 through 8192");
  }
  resolution = req.resolution;
}
let samples = 16;
if (req.samples !== undefined && req.samples !== null) {
  if (typeof req.samples !== "number" || !Number.isInteger(req.samples) ||
      req.samples < 1 || req.samples > 65535) {
    fail("params.samples must be an integer from 1 through 65535");
  }
  samples = req.samples;
}
let seed = 20261219;
if (req.seed !== undefined && req.seed !== null) {
  if (typeof req.seed !== "number" || !Number.isInteger(req.seed) ||
      req.seed < 0 || req.seed > 2147483647) {
    fail("params.seed must be an integer from 0 through 2147483647");
  }
  seed = req.seed;
}

const OUTPUT_FILES = {
  primary: "product-closeup.png",
  mask: "product-closeup-mask.png",
  target_only_mask: "product-closeup-target-only-mask.png",
  no_target: "product-closeup-no-target.png",
  material_a: "material-a.png",
  material_b: "material-b.png",
  material_control: "material-control.png",
};
const outputPaths = {};
for (const key of Object.keys(OUTPUT_FILES)) {
  outputPaths[key] = pathJoin(outDir, OUTPUT_FILES[key]);
}

// Output directory must exist and expected files must be new; never reuse stale renders.
try {
  fs.list(outDir);
} catch (err) {
  fail("params.out_dir must be an existing directory inside the script.run root (" + String(err) + ")");
}
for (const key of Object.keys(outputPaths)) {
  const path = outputPaths[key];
  let exists = false;
  try {
    exists = !!fs.exists(path);
  } catch (err) {
    fail("could not check output path " + JSON.stringify(path) + " under script.run root: " + String(err));
  }
  if (exists) {
    fail("output already exists, refusing stale or overwritten render: " + path);
  }
}

// ---------------------------------------------------------------------------
// Raw GLB contract: original node ids, dependency URIs, primitive/material
// references, triangle counts and doubleSided flags. Nothing here trusts the
// importer to add bk_ids, rename materials or apply backface culling.
// ---------------------------------------------------------------------------
function decodeUtf8(bytes) {
  let out = "";
  let i = 0;
  while (i < bytes.length) {
    const b0 = bytes[i++];
    if (b0 < 0x80) {
      out += String.fromCharCode(b0);
      continue;
    }
    let cp = 0;
    let extra = 0;
    if ((b0 & 0xe0) === 0xc0) { cp = b0 & 0x1f; extra = 1; }
    else if ((b0 & 0xf0) === 0xe0) { cp = b0 & 0x0f; extra = 2; }
    else if ((b0 & 0xf8) === 0xf0) { cp = b0 & 0x07; extra = 3; }
    else fail("GLB JSON chunk contains invalid UTF-8");
    if (i + extra > bytes.length) fail("GLB JSON chunk contains truncated UTF-8");
    for (let j = 0; j < extra; j++) {
      const next = bytes[i++];
      if ((next & 0xc0) !== 0x80) fail("GLB JSON chunk contains invalid UTF-8");
      cp = (cp << 6) | (next & 0x3f);
    }
    if (cp <= 0xffff) {
      out += String.fromCharCode(cp);
    } else {
      cp -= 0x10000;
      out += String.fromCharCode(0xd800 + (cp >> 10), 0xdc00 + (cp & 0x3ff));
    }
  }
  return out;
}

function parseGlbContract(path) {
  let bytes;
  try {
    bytes = fs.read_bytes(path);
  } catch (err) {
    fail("could not read params.glb " + JSON.stringify(path) + " under the script.run root: " + String(err));
  }
  if (!bytes || typeof bytes.length !== "number" || bytes.length < 20) {
    fail("GLB input is shorter than its header and first chunk");
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const magic = view.getUint32(0, true);
  const version = view.getUint32(4, true);
  const total = view.getUint32(8, true);
  if (magic !== 0x46546c67 || version !== 2 || total !== bytes.length) {
    fail("GLB header magic, version or declared length is invalid");
  }
  const jsonLength = view.getUint32(12, true);
  const jsonType = view.getUint32(16, true);
  const jsonEnd = 20 + jsonLength;
  if (jsonType !== 0x4e4f534a || jsonEnd > bytes.length) {
    fail("GLB first chunk is not a complete JSON chunk");
  }
  let jsonBytes = bytes.subarray(20, jsonEnd);
  while (jsonBytes.length > 0 && jsonBytes[jsonBytes.length - 1] === 0) {
    jsonBytes = jsonBytes.subarray(0, jsonBytes.length - 1);
  }
  let doc;
  try {
    doc = JSON.parse(decodeUtf8(jsonBytes));
  } catch (err) {
    fail("could not parse GLB JSON chunk: " + String(err));
  }
  if (!isObj(doc)) fail("GLB JSON root is not an object");

  for (const key of ["buffers", "images"]) {
    if (doc[key] === undefined) continue;
    if (!Array.isArray(doc[key])) fail("GLB " + key + " must be an array");
    for (let index = 0; index < doc[key].length; index++) {
      const item = doc[key][index];
      if (!isObj(item)) fail("GLB " + key + "[" + index + "] must be an object");
      if (Object.prototype.hasOwnProperty.call(item, "uri")) {
        const uri = item.uri;
        if (typeof uri !== "string" || !uri.startsWith("data:")) {
          fail("GLB " + key + "[" + index + "] references external URI " + JSON.stringify(uri) +
            "; external dependencies are rejected, embed resources as data URIs or GLB buffer views");
        }
      }
    }
  }

  const scenes = doc.scenes;
  if (!Array.isArray(scenes) || scenes.length === 0) fail("GLB has no scenes");
  let activeScene = doc.scene;
  if (activeScene === undefined || activeScene === null) activeScene = 0;
  if (!Number.isInteger(activeScene) || activeScene < 0 || activeScene >= scenes.length) {
    fail("GLB active scene index is invalid");
  }
  const sceneDef = scenes[activeScene];
  if (!isObj(sceneDef)) fail("GLB active scene is not an object");
  const nodes = doc.nodes;
  if (!Array.isArray(nodes)) fail("GLB nodes are missing");
  const roots = sceneDef.nodes === undefined ? [] : sceneDef.nodes;
  if (!Array.isArray(roots)) fail("GLB active scene nodes must be an array");
  const visited = new Set();
  const activeIndices = [];
  function visitNode(rawIndex) {
    if (!Number.isInteger(rawIndex) || rawIndex < 0 || rawIndex >= nodes.length) {
      fail("GLB active scene references invalid node index " + JSON.stringify(rawIndex));
    }
    if (visited.has(rawIndex)) {
      fail("GLB active scene reuses node " + rawIndex + "; instancing or cycles are not supported");
    }
    visited.add(rawIndex);
    const node = nodes[rawIndex];
    if (!isObj(node)) fail("GLB node " + rawIndex + " is not an object");
    if (node.skin !== undefined && node.skin !== null) {
      fail("GLB active node " + rawIndex + " uses skinning; cannot preserve winding and culling fidelity");
    }
    if (Array.isArray(node.weights) && node.weights.length > 0) {
      fail("GLB active node " + rawIndex + " uses morph weights; cannot preserve winding and culling fidelity");
    }
    if (node.children !== undefined) {
      if (!Array.isArray(node.children)) fail("GLB node " + rawIndex + " children must be an array");
      for (const child of node.children) visitNode(child);
    }
    activeIndices.push(rawIndex);
  }
  for (const root of roots) visitNode(root);
  activeIndices.sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));

  if (doc.animations !== undefined) {
    if (!Array.isArray(doc.animations)) fail("GLB animations must be an array");
    for (let ai = 0; ai < doc.animations.length; ai++) {
      const anim = doc.animations[ai];
      if (!isObj(anim) || !Array.isArray(anim.channels)) continue;
      for (const channel of anim.channels) {
        const target = isObj(channel) && isObj(channel.target) ? channel.target : null;
        if (target && Number.isInteger(target.node) && visited.has(target.node)) {
          fail("GLB animation " + ai + " targets active node " + target.node +
            "; static winding and transforms are required");
        }
      }
    }
  }

  const meshList = doc.meshes === undefined ? [] : doc.meshes;
  if (!Array.isArray(meshList)) fail("GLB meshes must be an array");
  const materials = doc.materials === undefined ? [] : doc.materials;
  if (!Array.isArray(materials)) fail("GLB materials must be an array");
  const accessors = doc.accessors === undefined ? [] : doc.accessors;
  if (!Array.isArray(accessors)) fail("GLB accessors must be an array");

  function accessorCount(index, label) {
    if (!Number.isInteger(index) || index < 0 || index >= accessors.length) {
      fail("GLB " + label + " references invalid accessor " + JSON.stringify(index));
    }
    const accessor = accessors[index];
    if (!isObj(accessor)) fail("GLB accessor " + index + " is not an object");
    if (!Number.isInteger(accessor.count) || accessor.count < 0) {
      fail("GLB accessor " + index + " has an invalid count");
    }
    return accessor.count;
  }
  function materialDoubleSided(mat, label) {
    if (!Object.prototype.hasOwnProperty.call(mat, "doubleSided")) return false;
    if (typeof mat.doubleSided !== "boolean") {
      fail("GLB " + label + " doubleSided must be a boolean");
    }
    return mat.doubleSided;
  }

  const seenIds = new Set();
  const contractNodes = [];
  for (const nodeIndex of activeIndices) {
    const node = nodes[nodeIndex];
    const extras = isObj(node.extras) ? node.extras : null;
    const hasId = extras !== null && Object.prototype.hasOwnProperty.call(extras, "bk_id") &&
      extras.bk_id !== undefined && extras.bk_id !== null;
    const hasMesh = Object.prototype.hasOwnProperty.call(node, "mesh") &&
      node.mesh !== undefined && node.mesh !== null;
    if (hasMesh) {
      if (!hasId || typeof extras.bk_id !== "string" || extras.bk_id.trim().length === 0) {
        fail("GLB active mesh node " + nodeIndex +
          " must have a non-empty string extras.bk_id; importer-generated ids are not accepted");
      }
    } else if (hasId) {
      if (typeof extras.bk_id !== "string" || extras.bk_id.trim().length === 0) {
        fail("GLB active node " + nodeIndex + " has an invalid extras.bk_id");
      }
    }
    let bkId = null;
    if (hasId) {
      bkId = extras.bk_id;
      if (seenIds.has(bkId)) {
        fail("GLB active nodes repeat bk_id " + JSON.stringify(bkId) +
          "; unique original bk_id is required before import");
      }
      seenIds.add(bkId);
    }
    if (!hasMesh) continue;
    const meshIndex = node.mesh;
    if (!Number.isInteger(meshIndex) || meshIndex < 0 || meshIndex >= meshList.length) {
      fail("GLB active node " + nodeIndex + " references invalid mesh " + JSON.stringify(meshIndex));
    }
    const mesh = meshList[meshIndex];
    if (!isObj(mesh)) fail("GLB mesh " + meshIndex + " is not an object");
    const primitives = mesh.primitives;
    if (!Array.isArray(primitives) || primitives.length === 0) {
      fail("GLB mesh " + meshIndex + " has no primitives");
    }
    const rawPrimitives = [];
    for (let primitiveIndex = 0; primitiveIndex < primitives.length; primitiveIndex++) {
      const primitive = primitives[primitiveIndex];
      if (!isObj(primitive)) {
        fail("GLB primitive " + primitiveIndex + " on mesh " + meshIndex + " is not an object");
      }
      const mode = primitive.mode === undefined ? 4 : primitive.mode;
      if (!Number.isInteger(mode) || mode !== 4) {
        fail("GLB primitive " + primitiveIndex + " on mesh " + meshIndex + " uses mode " +
          JSON.stringify(mode) + "; only TRIANGLES (4) can preserve raw winding");
      }
      if (Array.isArray(primitive.targets) && primitive.targets.length > 0) {
        fail("GLB primitive " + primitiveIndex + " on mesh " + meshIndex +
          " uses morph targets; cannot preserve static winding and culling fidelity");
      }
      if (isObj(primitive.extensions) &&
          (primitive.extensions.KHR_draco_mesh_compression !== undefined ||
           primitive.extensions.EXT_meshopt_compression !== undefined)) {
        fail("GLB primitive " + primitiveIndex + " on mesh " + meshIndex +
          " uses compressed geometry; cannot verify raw winding fidelity");
      }
      const attributes = primitive.attributes;
      if (!isObj(attributes) || !Number.isInteger(attributes.POSITION)) {
        fail("GLB primitive " + primitiveIndex + " on mesh " + meshIndex + " has no POSITION accessor");
      }
      const positionCount = accessorCount(attributes.POSITION, "primitive POSITION");
      if (positionCount <= 0) {
        fail("GLB primitive " + primitiveIndex + " on mesh " + meshIndex + " has no vertices");
      }
      let triangleCount = 0;
      if (primitive.indices !== undefined && primitive.indices !== null) {
        const indexCount = accessorCount(primitive.indices, "primitive indices");
        if (indexCount < 3 || indexCount % 3 !== 0) {
          fail("GLB primitive indices count " + indexCount + " is not divisible by 3");
        }
        triangleCount = indexCount / 3;
      } else {
        if (positionCount < 3 || positionCount % 3 !== 0) {
          fail("GLB non-indexed POSITION count " + positionCount + " is not divisible by 3");
        }
        triangleCount = positionCount / 3;
      }
      let materialIndex = null;
      let doubleSided = false;
      if (primitive.material !== undefined && primitive.material !== null) {
        if (!Number.isInteger(primitive.material) || primitive.material < 0 ||
            primitive.material >= materials.length) {
          fail("GLB primitive " + primitiveIndex + " on mesh " + meshIndex +
            " references invalid material index " + JSON.stringify(primitive.material));
        }
        materialIndex = primitive.material;
        const material = materials[materialIndex];
        if (!isObj(material)) fail("GLB material " + materialIndex + " is not an object");
        doubleSided = materialDoubleSided(material, "material " + materialIndex);
      }
      rawPrimitives.push({
        primitive: primitiveIndex,
        mode: 4,
        material_index: materialIndex,
        double_sided: doubleSided,
        triangles: triangleCount,
      });
    }
    const anyNamed = rawPrimitives.some((prim) => prim.material_index !== null);
    const slots = [];
    if (anyNamed) {
      const slotByKey = new Map();
      for (const primitive of rawPrimitives) {
        const key = primitive.material_index === null ? "default" : "m:" + primitive.material_index;
        let slotIndex = slotByKey.get(key);
        if (slotIndex === undefined) {
          slotIndex = slots.length;
          slotByKey.set(key, slotIndex);
          slots.push({
            slot: slotIndex,
            material_index: primitive.material_index,
            double_sided: primitive.double_sided,
            triangles: 0,
          });
        }
        slots[slotIndex].triangles += primitive.triangles;
        primitive.slot_index = slotIndex;
      }
    } else {
      for (const primitive of rawPrimitives) primitive.slot_index = null;
    }
    contractNodes.push({
      node_index: nodeIndex,
      mesh_index: meshIndex,
      bk_id: bkId,
      slots: slots,
      primitives: rawPrimitives,
    });
  }
  return {
    contract: { schema: "bk.glb.contract/1", active_scene: activeScene, nodes: contractNodes },
    materials: materials.map((material, index) => ({
      index: index,
      name: isObj(material) && typeof material.name === "string" ? material.name : null,
      double_sided: isObj(material) ? materialDoubleSided(material, "material " + index) : false,
    })),
  };
}

const glbSource = parseGlbContract(req.glb);
const assetContract = glbSource.contract;
const rawGlbMaterials = glbSource.materials;
const assetContractById = new Map();
for (const node of assetContract.nodes) assetContractById.set(node.bk_id, node);

// Locked studio rig constants.
const STUDIO_SCHEMA = "bk.studio.capture/1";
const HELPER_TAG = "_bk_studio_generated";
const HELPER_TAG_VALUE = "studio-v1";
const CAMERA_NAME = "BK_Studio_Camera";
const WORLD_NAME = "BK_Studio_World";
const LIGHT_SPECS = [
  { name: "BK_Studio_Key", energy: 1.5, angle: 0.05, offset: [-0.85, 1.15, 1.25] },
  { name: "BK_Studio_Fill", energy: 0.55, angle: 0.10, offset: [1.15, -0.15, 1.10] },
  { name: "BK_Studio_Rim", energy: 0.9, angle: 0.04, offset: [0.50, 0.90, -1.50] },
];
const MATERIAL_A_NAME = "BK_Studio_Material_A";
const MATERIAL_B_NAME = "BK_Studio_Material_B";
const MATERIAL_A_CULLED_NAME = "BK_Studio_Material_A_Culled";
const MATERIAL_B_CULLED_NAME = "BK_Studio_Material_B_Culled";
const MASK_TARGET_NAME = "BK_Studio_Mask_Target";
const MASK_OCCLUDER_NAME = "BK_Studio_Mask_Occluder";
const MASK_TARGET_CULLED_NAME = "BK_Studio_Mask_Target_Culled";
const MASK_OCCLUDER_CULLED_NAME = "BK_Studio_Mask_Occluder_Culled";
const MATERIAL_A_SPEC = {
  base_color: [0.72, 0.16, 0.08, 1.0],
  metallic: 0.0,
  roughness: 0.82,
  ior: 1.45,
  specular_ior_level: 0.5,
};
const MATERIAL_B_SPEC = {
  base_color: [0.06, 0.28, 0.78, 1.0],
  metallic: 0.0,
  roughness: 0.16,
  ior: 1.45,
  specular_ior_level: 0.5,
};
const LOCKED_CAMERA = {
  view_direction: [1 / Math.sqrt(3), -1 / Math.sqrt(3), 1 / Math.sqrt(3)],
  lens_mm: 50.0,
  sensor_width_mm: 36.0,
  sensor_fit: "HORIZONTAL",
  margin_factor: 1.35,
};
const LOCKED_WORLD = { color: [0.13, 0.145, 0.17], strength: 1.0 };
const LOCKED_COLOR = {
  display_device: "sRGB",
  view_transform: "Standard",
  look: "None",
  exposure: 0.0,
  gamma: 1.0,
  use_curve_mapping: false,
};

function preflightName(coll, name, kind) {
  const existing = coll.get(name);
  if (existing) {
    fail("source " + kind + " named " + JSON.stringify(name) + " conflicts with a studio helper; rename it before capture");
  }
}

preflightName(D.objects, CAMERA_NAME, "object");
preflightName(D.cameras, CAMERA_NAME, "camera data");
preflightName(D.worlds, WORLD_NAME, "world");
for (const light of LIGHT_SPECS) {
  preflightName(D.objects, light.name, "object");
  preflightName(D.lights, light.name, "light data");
}
for (const name of [
  MATERIAL_A_NAME, MATERIAL_B_NAME, MATERIAL_A_CULLED_NAME, MATERIAL_B_CULLED_NAME,
  MASK_TARGET_NAME, MASK_OCCLUDER_NAME, MASK_TARGET_CULLED_NAME, MASK_OCCLUDER_CULLED_NAME,
]) {
  preflightName(D.materials, name, "material");
}

const sc = C.scene;
if (!sc) fail("no active scene");
const unitSettings = sc.unit_settings;
let unitScale = 1;
if (unitSettings !== null && unitSettings !== undefined &&
    unitSettings.system === "METRIC" &&
    Number.isFinite(unitSettings.scale_length) && unitSettings.scale_length > 0) {
  unitScale = unitSettings.scale_length;
}
const metersToBu = 1.0 / unitScale;

C.view_layer.update();
const depsgraph = C.evaluated_depsgraph_get();
const sceneObjects = Array.from(sc.objects);
if (sceneObjects.length === 0) {
  fail("active scene has no objects; reopen the final GLB in a fresh session before capture");
}

const meshes = [];
const sourceLights = [];
const sourceCameras = [];
const empties = [];
for (const ob of sceneObjects) {
  if (ob.type === "MESH") {
    meshes.push(ob);
  } else if (ob.type === "LIGHT") {
    sourceLights.push(ob);
  } else if (ob.type === "CAMERA") {
    sourceCameras.push(ob);
  } else if (ob.type === "EMPTY") {
    empties.push(ob);
  } else {
    fail("unsupported active-scene object type " + ob.type + " on " + JSON.stringify(ob.name) +
      "; studio capture supports static MESH/EMPTY geometry with optional LIGHT/CAMERA objects");
  }
}
if (meshes.length === 0) {
  fail("active scene has no MESH geometry; reopen the final GLB in a fresh session before capture");
}

function objectId(ob) {
  const raw = ob["bk_id"];
  if (typeof raw !== "string" || raw.trim().length === 0) return null;
  return raw;
}

function idList(objects) {
  const ids = [];
  for (const ob of objects) {
    const id = objectId(ob);
    if (id !== null && !ids.includes(id)) ids.push(id);
  }
  ids.sort();
  return ids;
}

// Verify that the reopened scene preserves the raw GLB mesh identity,
// primitive-to-slot order, triangle counts and doubleSided flags. Importer
// generated ids, renamed/suffixed material guesses and geometry rewrites are
// not accepted as proof.
const objectSlotDoubleSided = new Map();
(function verifyImportedContract() {
  const rawNodes = assetContract.nodes;
  if (meshes.length !== rawNodes.length) {
    fail("reopened scene has " + meshes.length + " MESH objects but raw GLB contract has " + rawNodes.length +
      "; importer-generated or extra meshes are not accepted");
  }
  const byId = new Map();
  for (const ob of meshes) {
    const id = objectId(ob);
    if (id === null) {
      fail("reopened MESH " + JSON.stringify(ob.name) +
        " has no original bk_id; importer-generated ids are not accepted");
    }
    if (byId.has(id)) fail("reopened MESH objects repeat bk_id " + JSON.stringify(id));
    byId.set(id, ob);
  }
  for (const rawNode of rawNodes) {
    const ob = byId.get(rawNode.bk_id);
    if (!ob) {
      fail("raw GLB mesh node " + JSON.stringify(rawNode.bk_id) +
        " is missing from the reopened scene; importer-generated ids are not accepted");
    }
    const rawSlots = rawNode.slots;
    const slots = ob.material_slots;
    if (rawSlots.length === 0) {
      if (slots.length !== 0) {
        fail("reopened MESH " + JSON.stringify(rawNode.bk_id) + " has " + slots.length +
          " material slots but raw primitives reference no material");
      }
    } else if (slots.length !== rawSlots.length) {
      fail("reopened MESH " + JSON.stringify(rawNode.bk_id) + " has " + slots.length +
        " material slots but raw primitive order requires " + rawSlots.length);
    }
    const doubleSided = [];
    for (let slotIndex = 0; slotIndex < slots.length; slotIndex++) {
      const rawSlot = rawSlots[slotIndex];
      const slot = slots[slotIndex];
      doubleSided.push(rawSlot.double_sided);
      if (rawSlot.material_index === null) {
        if (slot.material !== null) {
          fail("reopened MESH " + JSON.stringify(rawNode.bk_id) + " default material slot " + slotIndex +
            " is unexpectedly bound to " + JSON.stringify(slot.material.name));
        }
      } else {
        if (!slot.material) {
          fail("reopened MESH " + JSON.stringify(rawNode.bk_id) + " material slot " + slotIndex +
            " is unassigned but raw primitive references material " + rawSlot.material_index);
        }
        const flag = safeMaterialProp(slot.material, "use_backface_culling");
        if (typeof flag !== "boolean" || flag !== !rawSlot.double_sided) {
          fail("reopened MESH " + JSON.stringify(rawNode.bk_id) + " material slot " + slotIndex +
            " backface flag " + String(flag) + " does not match raw GLB doubleSided=" +
            rawSlot.double_sided + "; cannot preserve culling fidelity");
        }
      }
    }
    const polygons = ob.data && ob.data.polygons ? ob.data.polygons : null;
    if (!polygons) fail("reopened MESH " + JSON.stringify(rawNode.bk_id) + " has no polygon data");
    const polygonCounts = new Array(slots.length).fill(0);
    for (const poly of polygons) {
      if (Number(poly.loop_total) !== 3) {
        fail("reopened MESH " + JSON.stringify(rawNode.bk_id) +
          " has a non-triangle polygon; cannot preserve GLB winding and culling");
      }
      const materialIndex = Number(poly.material_index);
      if (!Number.isInteger(materialIndex) || materialIndex < 0) {
        fail("reopened MESH " + JSON.stringify(rawNode.bk_id) + " has an invalid polygon material_index");
      }
      if (slots.length === 0) {
        if (materialIndex !== 0) {
          fail("reopened MESH " + JSON.stringify(rawNode.bk_id) +
            " has material_index " + materialIndex + " without material slots");
        }
      } else {
        if (materialIndex >= slots.length) {
          fail("reopened MESH " + JSON.stringify(rawNode.bk_id) + " polygon material_index " +
            materialIndex + " exceeds slot count " + slots.length);
        }
        polygonCounts[materialIndex] += 1;
      }
    }
    let expectedTriangles = 0;
    for (const primitive of rawNode.primitives) expectedTriangles += primitive.triangles;
    if (polygons.length !== expectedTriangles) {
      fail("reopened MESH " + JSON.stringify(rawNode.bk_id) + " has " + polygons.length +
        " polygons but raw GLB primitives have " + expectedTriangles +
        " triangles; importer changed topology or winding");
    }
    if (slots.length > 0) {
      for (let slotIndex = 0; slotIndex < slots.length; slotIndex++) {
        if (polygonCounts[slotIndex] !== rawSlots[slotIndex].triangles) {
          fail("reopened MESH " + JSON.stringify(rawNode.bk_id) + " material slot " + slotIndex +
            " has " + polygonCounts[slotIndex] + " polygons but raw primitive material index " +
            rawSlots[slotIndex].material_index + " has " + rawSlots[slotIndex].triangles + " triangles");
        }
      }
    }
    objectSlotDoubleSided.set(ob, doubleSided);
  }
})();

function rawNodeFor(ob) {
  const id = objectId(ob);
  return id === null ? null : (assetContractById.get(id) || null);
}

function slotDoubleSidedFor(ob, slotIndex) {
  const flags = objectSlotDoubleSided.get(ob);
  if (!flags || flags.length === 0) return false;
  return !!flags[slotIndex];
}

function rawSlotFor(ob, slotIndex) {
  const rawNode = rawNodeFor(ob);
  if (!rawNode) return null;
  if (rawNode.slots.length === 0) {
    return { slot: null, material_index: null, double_sided: false, default_surface: true };
  }
  const rawSlot = rawNode.slots[slotIndex];
  if (!rawSlot) return null;
  return {
    slot: rawSlot.slot,
    material_index: rawSlot.material_index,
    double_sided: rawSlot.double_sided,
    default_surface: rawSlot.material_index === null,
  };
}

function rawMaterialName(index) {
  if (index === null || index === undefined) return null;
  const mat = rawGlbMaterials[index];
  return mat ? mat.name : null;
}

let targetOb = null;
let targetSelection = null;
if (targetParam !== null) {
  const matches = meshes.filter((ob) => objectId(ob) === targetParam);
  if (matches.length === 0) {
    fail("no MESH with bk_id " + JSON.stringify(targetParam) + "; available MESH bk_ids: " + idList(meshes).join(", "));
  }
  if (matches.length > 1) {
    fail("ambiguous target bk_id " + JSON.stringify(targetParam) + "; duplicate MESH ids in the reopened scene");
  }
  targetOb = matches[0];
  targetSelection = "explicit";
  if (targetOb.hide_render) {
    fail("target MESH " + JSON.stringify(targetParam) + " is hidden (hide_render) in the reopened scene");
  }
} else {
  const visible = meshes.filter((ob) => !ob.hide_render);
  if (visible.length === 0) fail("all MESH parts are hidden (hide_render); no visible target");
  if (visible.length > 1) {
    fail("params.target is required when the reopened scene has multiple visible MESH parts; visible bk_ids: " + idList(visible).join(", "));
  }
  targetOb = visible[0];
  targetSelection = "single_visible_mesh";
  if (objectId(targetOb) === null) {
    fail("target MESH " + JSON.stringify(targetOb.name) + " has no non-empty string bk_id; reimport the GLB with scripts/glb.js");
  }
}
const targetId = objectId(targetOb);
if (targetId === null) fail("target MESH has no non-empty string bk_id");

// Evaluated target bounds in metres and triangle count.
function evaluatedGeometry(ob) {
  const ev = ob.evaluated_get(depsgraph);
  const mesh = ev.to_mesh();
  try {
    const nv = mesh.vertices.length;
    if (nv === 0) return { vertices: 0, triangles: 0, min: null, max: null };
    const coords = new Float32Array(nv * 3);
    mesh.vertices.foreach_get("co", coords);
    const mw = ev.matrix_world;
    let minX = Infinity, minY = Infinity, minZ = Infinity;
    let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
    for (let i = 0; i < nv; i++) {
      const x = coords[3 * i], y = coords[3 * i + 1], z = coords[3 * i + 2];
      const wx = unitScale * (mw[0][0] * x + mw[0][1] * y + mw[0][2] * z + mw[0][3]);
      const wy = unitScale * (mw[1][0] * x + mw[1][1] * y + mw[1][2] * z + mw[1][3]);
      const wz = unitScale * (mw[2][0] * x + mw[2][1] * y + mw[2][2] * z + mw[2][3]);
      if (!Number.isFinite(wx) || !Number.isFinite(wy) || !Number.isFinite(wz)) {
        fail("target geometry has non-finite world coordinates");
      }
      if (wx < minX) minX = wx;
      if (wy < minY) minY = wy;
      if (wz < minZ) minZ = wz;
      if (wx > maxX) maxX = wx;
      if (wy > maxY) maxY = wy;
      if (wz > maxZ) maxZ = wz;
    }
    mesh.calc_loop_triangles();
    const triangles = mesh.loop_triangles.length;
    return {
      vertices: nv,
      triangles: triangles,
      min: [clean(minX), clean(minY), clean(minZ)],
      max: [clean(maxX), clean(maxY), clean(maxZ)],
    };
  } finally {
    ev.to_mesh_clear();
  }
}

const targetGeometry = evaluatedGeometry(targetOb);
if (targetGeometry.vertices === 0 || targetGeometry.triangles === 0 || targetGeometry.min === null) {
  fail("target MESH " + JSON.stringify(targetId) + " has no evaluated triangles");
}
const targetMin = targetGeometry.min;
const targetMax = targetGeometry.max;
const targetCenter = [
  clean((targetMin[0] + targetMax[0]) / 2),
  clean((targetMin[1] + targetMax[1]) / 2),
  clean((targetMin[2] + targetMax[2]) / 2),
];
const targetSpan = [
  clean(targetMax[0] - targetMin[0]),
  clean(targetMax[1] - targetMin[1]),
  clean(targetMax[2] - targetMin[2]),
];
const targetRadius = 0.5 * Math.sqrt(
  targetSpan[0] * targetSpan[0] + targetSpan[1] * targetSpan[1] + targetSpan[2] * targetSpan[2]
);
if (!Number.isFinite(targetRadius) || !(targetRadius > 1e-9)) {
  fail("target MESH " + JSON.stringify(targetId) + " has zero-size bounds");
}

const visibleMeshes = meshes.filter((ob) => !ob.hide_render);
const visibleMeshNames = visibleMeshes.map((ob) => ob.name).sort();

// Opaque-only studio policy: only materials actually used by target/scene
// polygons are inspected. Transparent, cutout/clipped or transmissive
// surfaces cannot prove target contribution and are rejected before renders.
function usedMaterialIndices(ob) {
  const seen = new Set();
  const used = [];
  if (ob.data && ob.data.polygons) {
    for (const poly of ob.data.polygons) {
      const index = Number(poly.material_index);
      if (!Number.isInteger(index) || index < 0) {
        fail("MESH " + JSON.stringify(ob.name) + " has an invalid polygon material_index");
      }
      if (!seen.has(index)) {
        seen.add(index);
        used.push(index);
      }
    }
  }
  used.sort((a, b) => a - b);
  return used;
}

function materialForSlotIndex(ob, index) {
  if (ob.material_slots && index >= 0 && index < ob.material_slots.length) {
    const slot = ob.material_slots[index];
    return slot.material || null;
  }
  return null;
}

function safeMaterialProp(mat, key) {
  try {
    return mat[key];
  } catch (err) {
    return undefined;
  }
}

function inspectMaterialOpacity(mat) {
  if (mat === null || mat === undefined) {
    return {
      name: null,
      opaque: true,
      default_surface: true,
      reasons: [],
      nodes: [],
      output_source: null,
      alpha: null,
      transmission_weight: null,
    };
  }
  const name = String(mat.name);
  const reasons = [];
  const blendProp = safeMaterialProp(mat, "blend_method");
  const surfaceProp = safeMaterialProp(mat, "surface_render_method");
  const detail = {
    name: name,
    opaque: false,
    default_surface: false,
    reasons: reasons,
    use_nodes: !!safeMaterialProp(mat, "use_nodes"),
    blend_method: blendProp === undefined || blendProp === null ? null : String(blendProp),
    surface_render_method: surfaceProp === undefined || surfaceProp === null ? null : String(surfaceProp),
    use_raytrace_refraction: !!safeMaterialProp(mat, "use_raytrace_refraction"),
    use_screen_refraction: !!safeMaterialProp(mat, "use_screen_refraction"),
    alpha: null,
    transmission_weight: null,
    output_source: null,
    nodes: [],
  };
  if (detail.blend_method === "BLEND" || detail.blend_method === "CLIP") {
    reasons.push("blend_method=" + detail.blend_method);
  }
  if (detail.surface_render_method === "BLENDED") {
    reasons.push("surface_render_method=BLENDED");
  }
  if (detail.use_raytrace_refraction || detail.use_screen_refraction) {
    reasons.push("refraction enabled");
  }
  if (!detail.use_nodes) {
    reasons.push("nodes disabled; opacity not provable");
    return detail;
  }
  const nt = mat.node_tree;
  if (!nt) {
    reasons.push("missing node_tree");
    return detail;
  }
  const nodes = Array.from(nt.nodes);
  const links = Array.from(nt.links);
  const forbidden = [];
  for (const node of nodes) {
    const type = String(node.type);
    detail.nodes.push({ name: String(node.name), type: type });
    if (["BSDF_TRANSPARENT", "BSDF_GLASS", "BSDF_REFRACTION", "HOLDOUT"].includes(type)) {
      forbidden.push(String(node.name) + ":" + type);
    }
  }
  if (forbidden.length > 0) {
    reasons.push("transparent/refractive nodes: " + forbidden.join(", "));
  }
  const inputLinked = (node, socketName) => {
    const nodeName = String(node.name);
    for (const link of links) {
      if (String(link.to_node.name) === nodeName && String(link.to_socket.name) === socketName) {
        return true;
      }
    }
    return false;
  };
  const outputs = nodes.filter((node) => String(node.type) === "OUTPUT_MATERIAL");
  if (outputs.length === 0) reasons.push("no Material Output node");
  for (const outputNode of outputs) {
    const outputName = String(outputNode.name);
    const surfaceLinks = links.filter((link) =>
      String(link.to_node.name) === outputName && String(link.to_socket.name) === "Surface");
    if (surfaceLinks.length !== 1) {
      reasons.push("Material Output has " + surfaceLinks.length + " surface links");
      continue;
    }
    const source = surfaceLinks[0].from_node;
    detail.output_source = { name: String(source.name), type: String(source.type) };
    if (String(source.type) !== "BSDF_PRINCIPLED") {
      reasons.push("surface is driven by " + String(source.type) + ", not Principled BSDF");
    }
  }
  const principled = nodes.filter((node) => String(node.type) === "BSDF_PRINCIPLED");
  if (principled.length === 0) {
    reasons.push("no Principled BSDF node");
  } else {
    for (const node of principled) {
      const nodeName = String(node.name);
      const alphaSocket = node.inputs.get("Alpha");
      if (!alphaSocket) {
        reasons.push("Principled BSDF " + nodeName + " missing Alpha input");
      } else {
        const linked = inputLinked(node, "Alpha");
        const value = Number(alphaSocket.default_value);
        detail.alpha = { value: value, linked: linked };
        if (linked) reasons.push("Principled Alpha input is linked");
        else if (!Number.isFinite(value) || Math.abs(value - 1.0) > 1e-6) {
          reasons.push("Principled Alpha=" + value);
        }
      }
      const transSocket = node.inputs.get("Transmission Weight");
      if (!transSocket) {
        reasons.push("Principled BSDF " + nodeName + " missing Transmission Weight input");
      } else {
        const linked = inputLinked(node, "Transmission Weight");
        const value = Number(transSocket.default_value);
        detail.transmission_weight = { value: value, linked: linked };
        if (linked) reasons.push("Principled Transmission Weight input is linked");
        else if (!Number.isFinite(value) || Math.abs(value) > 1e-6) {
          reasons.push("Principled Transmission Weight=" + value);
        }
      }
    }
  }
  detail.opaque = reasons.length === 0;
  return detail;
}

function rawMaterialFields(ob, slotIndex) {
  const raw = rawSlotFor(ob, slotIndex);
  if (!raw) {
    return {
      raw_material_index: null,
      raw_material_name: null,
      double_sided: false,
      default_surface: true,
    };
  }
  return {
    raw_material_index: raw.material_index,
    raw_material_name: rawMaterialName(raw.material_index),
    double_sided: raw.double_sided,
    default_surface: raw.material_index === null,
  };
}

const opacityFindings = [];
let visibleMaterialsChecked = 0;
for (const ob of visibleMeshes) {
  for (const index of usedMaterialIndices(ob)) {
    const mat = materialForSlotIndex(ob, index);
    const detail = inspectMaterialOpacity(mat);
    opacityFindings.push({
      object: ob.name,
      object_id: objectId(ob),
      material_index: index,
      ...rawMaterialFields(ob, index),
      ...detail,
    });
    if (!detail.opaque) {
      const scope = ob === targetOb ? "target MESH" : "visible MESH";
      fail(scope + " " + JSON.stringify(ob.name) + " uses non-opaque material " +
        JSON.stringify(detail.name) + " at slot " + index + " (" + detail.reasons.join("; ") +
        "); opaque-only studio capture rejects transparent, cutout/clipped or transmissive materials");
    }
    visibleMaterialsChecked++;
  }
}

function usedMaterialReport(ob) {
  const out = [];
  for (const index of usedMaterialIndices(ob)) {
    const detail = inspectMaterialOpacity(materialForSlotIndex(ob, index));
    out.push({ material_index: index, ...rawMaterialFields(ob, index), ...detail });
  }
  return out;
}

const targetUsedMaterials = usedMaterialReport(targetOb);

const allMeshSummary = meshes.map((ob) => ({
  id: objectId(ob),
  name: ob.name,
  hide_render: !!ob.hide_render,
  type: String(ob.type),
})).sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));

function slotSnapshot(ob) {
  const slots = [];
  for (let i = 0; i < ob.material_slots.length; i++) {
    const slot = ob.material_slots[i];
    slots.push({
      index: i,
      link: String(slot.link),
      material: slot.material ? slot.material.name : null,
    });
  }
  const dataMaterials = [];
  if (ob.data && ob.data.materials) {
    for (const mat of ob.data.materials) dataMaterials.push(mat ? mat.name : null);
  }
  return {
    slot_count: ob.material_slots.length,
    slots: slots,
    data_materials: dataMaterials,
    data_name: ob.data ? ob.data.name : null,
  };
}

const baselineTargetSlots = slotSnapshot(targetOb);
const baselineSlotRefs = [];
for (let i = 0; i < targetOb.material_slots.length; i++) {
  const slot = targetOb.material_slots[i];
  baselineSlotRefs.push({ slot: slot, link: String(slot.link), material: slot.material });
}
const baselineTargetData = targetOb.data;

// Capture original scene state so a successful capture leaves the reopened scene clean.
const RENDER_FIELDS = [
  "engine", "resolution_x", "resolution_y", "resolution_percentage",
  "pixel_aspect_x", "pixel_aspect_y", "film_transparent", "use_freestyle",
  "use_compositing", "use_sequencer", "dither_intensity", "use_persistent_data",
];
const IMAGE_FIELDS = ["file_format", "color_mode", "color_depth"];
const VIEW_FIELDS = ["view_transform", "look", "exposure", "gamma", "use_curve_mapping"];
const CYCLES_FIELDS = [
  "device", "samples", "seed", "use_animated_seed", "use_denoising",
  "use_adaptive_sampling",
];

function captureFields(obj, keys) {
  const out = {};
  for (const key of keys) out[key] = obj[key];
  return out;
}

function applyFields(obj, values) {
  for (const key of Object.keys(values)) obj[key] = values[key];
}

function equalFields(obj, values) {
  for (const key of Object.keys(values)) {
    const a = obj[key], b = values[key];
    if (typeof a === "number" && typeof b === "number") {
      if (Math.abs(a - b) > 1e-9) return false;
    } else if (a !== b) {
      return false;
    }
  }
  return true;
}

const originalState = {
  camera: sc.camera || null,
  world: sc.world || null,
  frame: sc.frame_current,
  render: captureFields(sc.render, RENDER_FIELDS),
  image: captureFields(sc.render.image_settings, IMAGE_FIELDS),
  view: captureFields(sc.view_settings, VIEW_FIELDS),
  display_device: sc.display_settings ? sc.display_settings.display_device : null,
  cycles: captureFields(sc.cycles, CYCLES_FIELDS),
  view_layer_freestyle: C.view_layer ? !!C.view_layer.use_freestyle : null,
  lights: sourceLights.map((ob) => ({ ob: ob, hide_render: !!ob.hide_render })),
  object_count: sceneObjects.length,
  mesh_data_names: Array.from(D.meshes).map((m) => m.name).sort(),
};
const originalObjectNames = sceneObjects.map((ob) => ob.name).sort();

// Camera basis and framing from target bounds, computed once before any material work.
const viewDir = normalize(LOCKED_CAMERA.view_direction);
const upHint = [0, 0, 1];
const forward = [-viewDir[0], -viewDir[1], -viewDir[2]];
const right = normalize(cross(forward, upHint));
const up = normalize(cross(right, forward));
const halfFovTan = (LOCKED_CAMERA.sensor_width_mm / 2.0) / LOCKED_CAMERA.lens_mm;
const cameraDistanceM = targetRadius * LOCKED_CAMERA.margin_factor / halfFovTan;
const frameWidthM = cameraDistanceM * LOCKED_CAMERA.sensor_width_mm / LOCKED_CAMERA.lens_mm;
const pixelsPerMeter = resolution / frameWidthM;
const clipStartM = Math.max(0.001, cameraDistanceM * 0.001);
const clipEndM = cameraDistanceM * 100.0 + 1000.0;
const cameraLocationM = [
  clean(targetCenter[0] + viewDir[0] * cameraDistanceM),
  clean(targetCenter[1] + viewDir[1] * cameraDistanceM),
  clean(targetCenter[2] + viewDir[2] * cameraDistanceM),
];
const cameraLocationBu = [
  clean(cameraLocationM[0] * metersToBu),
  clean(cameraLocationM[1] * metersToBu),
  clean(cameraLocationM[2] * metersToBu),
];
const targetCenterBu = [
  clean(targetCenter[0] * metersToBu),
  clean(targetCenter[1] * metersToBu),
  clean(targetCenter[2] * metersToBu),
];
const cameraRotation = Matrix([
  [right[0], up[0], viewDir[0]],
  [right[1], up[1], viewDir[1]],
  [right[2], up[2], viewDir[2]],
]).to_euler("XYZ").toArray();

// Reject a single-sided target that has no camera-facing triangle under the raw
// GLB doubleSided/winding contract before any render file can be written.
function targetHasCameraFacingTriangle() {
  const mw = targetOb.matrix_world;
  const vertices = targetOb.data.vertices;
  const worldVertex = (index) => {
    const co = vertices[index].co;
    return [
      mw[0][0] * co[0] + mw[0][1] * co[1] + mw[0][2] * co[2] + mw[0][3],
      mw[1][0] * co[0] + mw[1][1] * co[1] + mw[1][2] * co[2] + mw[1][3],
      mw[2][0] * co[0] + mw[2][1] * co[1] + mw[2][2] * co[2] + mw[2][3],
    ];
  };
  for (const poly of targetOb.data.polygons) {
    const materialIndex = Number(poly.material_index);
    if (slotDoubleSidedFor(targetOb, materialIndex)) return true;
    const a = worldVertex(poly.vertices[0]);
    const b = worldVertex(poly.vertices[1]);
    const c = worldVertex(poly.vertices[2]);
    const ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    const ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    const normal = cross(ab, ac);
    const center = [(a[0] + b[0] + c[0]) / 3, (a[1] + b[1] + c[1]) / 3, (a[2] + b[2] + c[2]) / 3];
    const toCamera = [
      cameraLocationBu[0] - center[0],
      cameraLocationBu[1] - center[1],
      cameraLocationBu[2] - center[2],
    ];
    const facing = normal[0] * toCamera[0] + normal[1] * toCamera[1] + normal[2] * toCamera[2];
    if (facing > 1e-12) return true;
  }
  return false;
}
if (!targetHasCameraFacingTriangle()) {
  fail("target MESH " + JSON.stringify(targetId) +
    " has no camera-facing triangles under raw GLB winding and doubleSided; backface culling leaves the target blank");
}

function tag(block) {
  block[HELPER_TAG] = HELPER_TAG_VALUE;
  return block;
}

const helperObjects = [];
const helperMaterials = [];
const helperLightDatas = [];
const copiedMeshes = [];
let studioWorld = null;
let studioCameraOb = null;
let studioCameraData = null;
const studioLights = [];

// Keep a narrow scope for cleanup if any later step throws (Baku also rolls back).
// Build world.
studioWorld = tag(D.worlds.new(WORLD_NAME));
studioWorld.use_nodes = true;
const worldNodes = studioWorld.node_tree;
worldNodes.nodes.clear();
const worldOut = worldNodes.nodes.new("ShaderNodeOutputWorld");
const worldBg = worldNodes.nodes.new("ShaderNodeBackground");
worldBg.inputs.get("Color").default_value = [
  LOCKED_WORLD.color[0], LOCKED_WORLD.color[1], LOCKED_WORLD.color[2], 1.0,
];
worldBg.inputs.get("Strength").default_value = LOCKED_WORLD.strength;
worldNodes.links.new(worldBg.outputs.get("Background"), worldOut.inputs.get("Surface"));
sc.world = studioWorld;

// Build camera.
studioCameraData = tag(D.cameras.new(CAMERA_NAME));
studioCameraData.type = "PERSP";
studioCameraData.sensor_fit = LOCKED_CAMERA.sensor_fit;
studioCameraData.sensor_width = LOCKED_CAMERA.sensor_width_mm;
studioCameraData.lens = LOCKED_CAMERA.lens_mm;
studioCameraData.shift_x = 0.0;
studioCameraData.shift_y = 0.0;
studioCameraData.clip_start = clipStartM * metersToBu;
studioCameraData.clip_end = clipEndM * metersToBu;
studioCameraOb = tag(D.objects.new(CAMERA_NAME, studioCameraData));
sc.collection.objects.link(studioCameraOb);
studioCameraOb.location = cameraLocationBu;
studioCameraOb.rotation_euler = cameraRotation;
sc.camera = studioCameraOb;
helperObjects.push(studioCameraOb);

// Mute source lights and build the locked three-point SUN rig;
const sourceLightState = [];
for (const ob of sourceLights) {
  sourceLightState.push({ ob: ob, hide_render: !!ob.hide_render });
  ob.hide_render = true;
}
const lightReport = [];
const frameSpanBu = frameWidthM * metersToBu;
for (const spec of LIGHT_SPECS) {
  const lightData = tag(D.lights.new(spec.name, "SUN"));
  lightData.type = "SUN";
  lightData.energy = spec.energy;
  lightData.angle = spec.angle;
  lightData.color = [1.0, 1.0, 1.0];
  const lightOb = tag(D.objects.new(spec.name, lightData));
  sc.collection.objects.link(lightOb);
  helperObjects.push(lightOb);
  helperLightDatas.push(lightData);
  const toLight = normalize(scaleAdd([0, 0, 0],
    [spec.offset[0], right],
    [spec.offset[1], up],
    [spec.offset[2], viewDir]));
  const travel = [-toLight[0], -toLight[1], -toLight[2]];
  lightOb.location = [
    clean(targetCenterBu[0] + toLight[0] * frameSpanBu),
    clean(targetCenterBu[1] + toLight[1] * frameSpanBu),
    clean(targetCenterBu[2] + toLight[2] * frameSpanBu),
  ];
  lightOb.rotation_euler = Vector(travel).to_track_quat("-Z", "Y").to_euler();
  studioLights.push(lightOb);
  lightReport.push({
    name: spec.name,
    type: "SUN",
    energy: spec.energy,
    angle: spec.angle,
    color: [1.0, 1.0, 1.0],
    direction_from_target: [clean(toLight[0]), clean(toLight[1]), clean(toLight[2])],
  });
}

// Apply locked render, color-management and sampling settings.
function setChecked(obj, key, value) {
  try {
    obj[key] = value;
  } catch (err) {
    fail("could not set " + key + ": " + String(err));
  }
}
setChecked(sc.render, "engine", "CYCLES");
setChecked(sc.cycles, "device", "CPU");
setChecked(sc.cycles, "samples", samples);
setChecked(sc.cycles, "seed", seed);
setChecked(sc.cycles, "use_animated_seed", false);
setChecked(sc.cycles, "use_adaptive_sampling", false);
setChecked(sc.cycles, "use_denoising", false);
setChecked(sc.render, "resolution_x", resolution);
setChecked(sc.render, "resolution_y", resolution);
setChecked(sc.render, "resolution_percentage", 100);
setChecked(sc.render, "pixel_aspect_x", 1.0);
setChecked(sc.render, "pixel_aspect_y", 1.0);
setChecked(sc.render, "film_transparent", false);
setChecked(sc.render, "use_freestyle", false);
if (C.view_layer) C.view_layer.use_freestyle = false;
setChecked(sc.render, "use_compositing", false);
setChecked(sc.render, "use_sequencer", false);
setChecked(sc.render, "dither_intensity", 0);
setChecked(sc.render.image_settings, "file_format", "PNG");
setChecked(sc.render.image_settings, "color_mode", "RGB");
setChecked(sc.render.image_settings, "color_depth", "8");
setChecked(sc.view_settings, "view_transform", LOCKED_COLOR.view_transform);
setChecked(sc.view_settings, "look", LOCKED_COLOR.look);
setChecked(sc.view_settings, "exposure", LOCKED_COLOR.exposure);
setChecked(sc.view_settings, "gamma", LOCKED_COLOR.gamma);
setChecked(sc.view_settings, "use_curve_mapping", LOCKED_COLOR.use_curve_mapping);
if (sc.display_settings) setChecked(sc.display_settings, "display_device", LOCKED_COLOR.display_device);
setChecked(sc, "frame_current", 1);
C.view_layer.update();

const culledMaterialCache = new Map();
const DEFAULT_SURFACE_KEY = "__bk_studio_default_surface__";

function wrapBackfaceTransparentMix(nt, label) {
  const outputs = Array.from(nt.nodes).filter((node) => String(node.type) === "OUTPUT_MATERIAL");
  if (outputs.length !== 1) {
    fail(label + " has " + outputs.length + " Material Output nodes; cannot preserve backface culling");
  }
  const out = outputs[0];
  const surfaceLinks = Array.from(nt.links).filter((link) =>
    String(link.to_node.name) === String(out.name) && String(link.to_socket.name) === "Surface");
  if (surfaceLinks.length !== 1) {
    fail(label + " Material Output has " + surfaceLinks.length + " Surface links; cannot preserve backface culling");
  }
  const sourceNode = surfaceLinks[0].from_node;
  const sourceOutName = String(surfaceLinks[0].from_socket.name);
  const sourceOutIndex = Number(surfaceLinks[0].from_socket.index);
  nt.links.remove(surfaceLinks[0]);
  const geom = nt.nodes.new("ShaderNodeNewGeometry");
  const transparent = nt.nodes.new("ShaderNodeBsdfTransparent");
  const mix = nt.nodes.new("ShaderNodeMixShader");
  let sourceSocket = sourceOutName ? sourceNode.outputs.get(sourceOutName) : null;
  if (!sourceSocket) sourceSocket = sourceNode.outputs[sourceOutIndex];
  if (!sourceSocket) fail(label + " source output socket disappeared during culling setup");
  nt.links.new(sourceSocket, mix.inputs[1]);
  nt.links.new(transparent.outputs.get("BSDF") || transparent.outputs[0], mix.inputs[2]);
  nt.links.new(geom.outputs.get("Backfacing"), mix.inputs[0]);
  nt.links.new(mix.outputs[0], out.inputs.get("Surface"));
}

function backfaceCulledCopy(sourceMaterial, explicitName) {
  const key = sourceMaterial === null || sourceMaterial === undefined ? DEFAULT_SURFACE_KEY : sourceMaterial;
  if (culledMaterialCache.has(key)) return culledMaterialCache.get(key);
  let copy;
  if (sourceMaterial === null || sourceMaterial === undefined) {
    copy = tag(D.materials.new(explicitName || "BK_Studio_Default_Culled"));
    copy.use_nodes = true;
    helperMaterials.push(copy);
  } else {
    copy = sourceMaterial.copy();
    copy.name = explicitName || (String(sourceMaterial.name) + "_Culled");
    tag(copy);
    helperMaterials.push(copy);
  }
  if (!copy.node_tree) fail("cannot create backface-culling material copy without a node_tree");
  wrapBackfaceTransparentMix(copy.node_tree, JSON.stringify(String(copy.name)));
  culledMaterialCache.set(key, copy);
  return copy;
}

function makePrincipledMaterial(name, spec) {
  const mat = tag(D.materials.new(name));
  mat.use_nodes = true;
  const nt = mat.node_tree;
  const bsdf = nt.nodes.get("Principled BSDF");
  if (!bsdf) fail("Principled BSDF node missing for " + name);
  bsdf.inputs.get("Base Color").default_value = [
    spec.base_color[0], spec.base_color[1], spec.base_color[2], spec.base_color[3],
  ];
  bsdf.inputs.get("Metallic").default_value = spec.metallic;
  bsdf.inputs.get("Roughness").default_value = spec.roughness;
  bsdf.inputs.get("IOR").default_value = spec.ior;
  bsdf.inputs.get("Specular IOR Level").default_value = spec.specular_ior_level;
  helperMaterials.push(mat);
  const base = bsdf.inputs.get("Base Color").default_value;
  return {
    material: mat,
    info: {
      name: name,
      node: "Principled BSDF",
      spec: {
        base_color: [
          clean(base[0]), clean(base[1]), clean(base[2]), clean(base[3]),
        ],
        metallic: clean(bsdf.inputs.get("Metallic").default_value),
        roughness: clean(bsdf.inputs.get("Roughness").default_value),
        ior: clean(bsdf.inputs.get("IOR").default_value),
        specular_ior_level: clean(bsdf.inputs.get("Specular IOR Level").default_value),
      },
    },
  };
}

function makeEmissionMaterial(name, color, strength, culled) {
  const mat = tag(D.materials.new(name));
  mat.use_nodes = true;
  const nt = mat.node_tree;
  nt.nodes.clear();
  const out = nt.nodes.new("ShaderNodeOutputMaterial");
  const em = nt.nodes.new("ShaderNodeEmission");
  em.inputs.get("Color").default_value = [color[0], color[1], color[2], 1.0];
  em.inputs.get("Strength").default_value = strength;
  if (!culled) {
    nt.links.new(em.outputs.get("Emission"), out.inputs.get("Surface"));
  } else {
    const geom = nt.nodes.new("ShaderNodeNewGeometry");
    const transparent = nt.nodes.new("ShaderNodeBsdfTransparent");
    const mix = nt.nodes.new("ShaderNodeMixShader");
    nt.links.new(em.outputs.get("Emission"), mix.inputs[1]);
    nt.links.new(transparent.outputs.get("BSDF") || transparent.outputs[0], mix.inputs[2]);
    nt.links.new(geom.outputs.get("Backfacing"), mix.inputs[0]);
    nt.links.new(mix.outputs[0], out.inputs.get("Surface"));
  }
  helperMaterials.push(mat);
  return mat;
}

const materialA = makePrincipledMaterial(MATERIAL_A_NAME, MATERIAL_A_SPEC);
const materialB = makePrincipledMaterial(MATERIAL_B_NAME, MATERIAL_B_SPEC);
materialA.culledMaterial = backfaceCulledCopy(materialA.material, MATERIAL_A_CULLED_NAME);
materialB.culledMaterial = backfaceCulledCopy(materialB.material, MATERIAL_B_CULLED_NAME);
materialA.info.culled_name = MATERIAL_A_CULLED_NAME;
materialB.info.culled_name = MATERIAL_B_CULLED_NAME;
const maskTargetMat = makeEmissionMaterial(MASK_TARGET_NAME, [1.0, 1.0, 1.0], 1.0, false);
const maskTargetCulledMat = makeEmissionMaterial(MASK_TARGET_CULLED_NAME, [1.0, 1.0, 1.0], 1.0, true);
const maskOccluderMat = makeEmissionMaterial(MASK_OCCLUDER_NAME, [0.0, 0.0, 0.0], 0.0, false);
const maskOccluderCulledMat = makeEmissionMaterial(MASK_OCCLUDER_CULLED_NAME, [0.0, 0.0, 0.0], 0.0, true);

function captureLocked() {
  C.view_layer.update();
  const cam = sc.camera;
  const mw = cam.matrix_world;
  const matrix = [];
  for (let r = 0; r < 4; r++) {
    for (let c = 0; c < 4; c++) matrix.push(clean(mw[r][c]));
  }
  const lightsNow = [];
  for (const lo of studioLights) {
    const ld = lo.data;
    const dir = normalize([
      lo.location[0] - targetCenterBu[0],
      lo.location[1] - targetCenterBu[1],
      lo.location[2] - targetCenterBu[2],
    ]);
    lightsNow.push({
      name: lo.name,
      type: String(ld.type),
      energy: ld.energy,
      angle: ld.angle,
      color: vecArray(ld.color, 3),
      direction_from_target: vecArray(dir, 3),
      hide_render: !!lo.hide_render,
    });
  }
  const ws = captureFields(sc.view_settings, VIEW_FIELDS);
  return {
    target: { id: targetId, name: targetOb.name },
    scene: {
      name: sc.name,
      unit_system: String(unitSettings.system),
      unit_scale_length: unitScale,
      frame: sc.frame_current,
    },
    camera: {
      name: cam.name,
      type: String(cam.data.type),
      lens_mm: cam.data.lens,
      sensor_width_mm: cam.data.sensor_width,
      sensor_fit: String(cam.data.sensor_fit),
      shift_x: cam.data.shift_x,
      shift_y: cam.data.shift_y,
      clip_start_bu: cam.data.clip_start,
      clip_end_bu: cam.data.clip_end,
      clip_start_m: clipStartM,
      clip_end_m: clipEndM,
      location_bu: vecArray(cam.location, 3),
      location_m: cameraLocationM,
      rotation_euler: vecArray(cam.rotation_euler, 3),
      matrix_world: matrix,
      target_m: targetCenter,
      view_direction: vecArray(viewDir, 3),
      distance_m: cameraDistanceM,
      frame_width_m: frameWidthM,
      pixels_per_meter: pixelsPerMeter,
      margin_factor: LOCKED_CAMERA.margin_factor,
    },
    lights: lightsNow,
    world: {
      name: sc.world ? sc.world.name : null,
      color: vecArray(worldBg.inputs.get("Color").default_value, 3),
      strength: worldBg.inputs.get("Strength").default_value,
    },
    render: {
      engine: String(sc.render.engine),
      device: String(sc.cycles.device),
      samples: sc.cycles.samples,
      seed: sc.cycles.seed,
      use_animated_seed: !!sc.cycles.use_animated_seed,
      use_adaptive_sampling: !!sc.cycles.use_adaptive_sampling,
      use_denoising: !!sc.cycles.use_denoising,
      resolution_x: sc.render.resolution_x,
      resolution_y: sc.render.resolution_y,
      resolution_percentage: sc.render.resolution_percentage,
      pixel_aspect_x: sc.render.pixel_aspect_x,
      pixel_aspect_y: sc.render.pixel_aspect_y,
      film_transparent: !!sc.render.film_transparent,
      use_compositing: !!sc.render.use_compositing,
      use_sequencer: !!sc.render.use_sequencer,
      use_freestyle: !!sc.render.use_freestyle,
      dither_intensity: sc.render.dither_intensity,
      frame: sc.frame_current,
      format: String(sc.render.image_settings.file_format),
      color_mode: String(sc.render.image_settings.color_mode),
      color_depth: String(sc.render.image_settings.color_depth),
    },
    color_management: {
      display_device: sc.display_settings ? String(sc.display_settings.display_device) : null,
      view_transform: String(ws.view_transform),
      look: String(ws.look),
      exposure: ws.exposure,
      gamma: ws.gamma,
      use_curve_mapping: !!ws.use_curve_mapping,
    },
    visible_objects: visibleMeshNames,
  };
}

async function renderLocked(path, label, options) {
  const allowBlank = !!(options && options.allowBlank);
  const reply = await ba.render.frame({
    path: path,
    camera: CAMERA_NAME,
    preset: "scene",
    engine: "CYCLES",
    device: "CPU",
    samples: samples,
    attach: "none",
  });
  if (!reply || typeof reply !== "object") fail("render " + label + " returned no reply");
  if (reply.engine !== "CYCLES") fail("render " + label + " used engine " + String(reply.engine) + ", expected CYCLES");
  if (reply.device !== "CPU") fail("render " + label + " used device " + String(reply.device) + ", expected CPU");
  if (reply.width !== resolution || reply.height !== resolution) {
    fail("render " + label + " returned " + String(reply.width) + "x" + String(reply.height) + ", expected " + resolution + "x" + resolution);
  }
  if (reply.samples !== samples) fail("render " + label + " used " + String(reply.samples) + " samples, expected " + samples);
  if (!allowBlank && (!reply.stats || reply.stats.is_blank !== false)) {
    fail("render " + label + " reported blank or missing stats");
  }
  if (!fs.exists(path)) fail("render " + label + " did not create " + path);
  return {
    engine: reply.engine,
    device: reply.device,
    width: reply.width,
    height: reply.height,
    samples: reply.samples,
    frame: reply.frame,
    bytes: reply.bytes,
    stats: reply.stats,
  };
}

function setTargetMaterial(matPlain, matCulled) {
  if (targetOb.material_slots.length === 0) {
    const copied = targetOb.data.copy();
    copiedMeshes.push(copied);
    targetOb.data = copied;
    targetOb.data.materials.append(matCulled);
  }
  for (let i = 0; i < targetOb.material_slots.length; i++) {
    const slot = targetOb.material_slots[i];
    slot.link = "OBJECT";
    slot.material = slotDoubleSidedFor(targetOb, i) ? matPlain : matCulled;
  }
}

function restoreTargetBaseline() {
  if (targetOb.data !== baselineTargetData) {
    targetOb.data = baselineTargetData;
  }
  if (baselineSlotRefs.length > 0) {
    for (const saved of baselineSlotRefs) {
      saved.slot.link = saved.link;
      saved.slot.material = saved.material;
    }
  }
}

function applySourceCulling(ob) {
  if (ob.material_slots.length === 0) {
    const originalData = ob.data;
    const copied = originalData.copy();
    copiedMeshes.push(copied);
    ob.data = copied;
    ob.data.materials.append(backfaceCulledCopy(null, "BK_Studio_Default_Culled"));
    return { kind: "data", ob: ob, originalData: originalData };
  }
  let needsCulling = false;
  for (let i = 0; i < ob.material_slots.length; i++) {
    if (!slotDoubleSidedFor(ob, i)) {
      needsCulling = true;
      break;
    }
  }
  if (!needsCulling) return { kind: "none", ob: ob };
  const saved = [];
  for (let i = 0; i < ob.material_slots.length; i++) {
    const slot = ob.material_slots[i];
    const originalMaterial = slot.material;
    saved.push({ slot: slot, link: String(slot.link), material: originalMaterial });
    slot.link = "OBJECT";
    slot.material = slotDoubleSidedFor(ob, i)
      ? originalMaterial
      : backfaceCulledCopy(originalMaterial);
  }
  return { kind: "slots", ob: ob, saved: saved };
}

function applyEmissionOverride(ob, role) {
  const plain = role === "target" ? maskTargetMat : maskOccluderMat;
  const culled = role === "target" ? maskTargetCulledMat : maskOccluderCulledMat;
  if (ob.material_slots.length === 0) {
    const originalData = ob.data;
    const copied = originalData.copy();
    copiedMeshes.push(copied);
    ob.data = copied;
    ob.data.materials.append(culled);
    return { kind: "data", ob: ob, originalData: originalData };
  }
  const saved = [];
  for (let i = 0; i < ob.material_slots.length; i++) {
    const slot = ob.material_slots[i];
    saved.push({ slot: slot, link: String(slot.link), material: slot.material });
    slot.link = "OBJECT";
    slot.material = slotDoubleSidedFor(ob, i) ? plain : culled;
  }
  return { kind: "slots", ob: ob, saved: saved };
}

function restoreObjectOverride(state) {
  if (!state || state.kind === "none") return;
  if (state.kind === "slots") {
    for (const saved of state.saved) {
      saved.slot.link = saved.link;
      saved.slot.material = saved.material;
    }
  } else if (state.kind === "data") {
    state.ob.data = state.originalData;
  }
}

function sameMaskLock(a, b) {
  return JSON.stringify(a.camera) === JSON.stringify(b.camera) &&
    JSON.stringify(a.color_management) === JSON.stringify(b.color_management) &&
    JSON.stringify(a.target) === JSON.stringify(b.target) &&
    a.render.seed === b.render.seed &&
    a.render.samples === b.render.samples &&
    a.render.resolution_x === b.render.resolution_x &&
    a.render.resolution_y === b.render.resolution_y &&
    a.render.engine === b.render.engine &&
    a.render.device === b.render.device;
}

const variants = [];
function recordVariant(name, materialInfo, path, render, locked) {
  variants.push({
    name: name,
    path: path,
    material: materialInfo,
    target_material_state: slotSnapshot(targetOb),
    locked: locked,
    render: render,
  });
}

// Primary: reopened GLB source material with raw-primitive doubleSided culling.
const sourceCullStates = new Map();
for (const ob of visibleMeshes) sourceCullStates.set(ob, applySourceCulling(ob));
C.view_layer.update();
const primaryLock = captureLocked();
const primaryRender = await renderLocked(outputPaths.primary, "primary");
recordVariant("primary", {
  mode: "source",
  name: baselineTargetSlots.slots.length > 0 ? (baselineTargetSlots.slots[0].material || "unassigned") : "unassigned",
  slots: baselineTargetSlots.slots,
}, outputPaths.primary, primaryRender, primaryLock);
restoreObjectOverride(sourceCullStates.get(targetOb));
sourceCullStates.delete(targetOb);
C.view_layer.update();

// Controlled material A.
setTargetMaterial(materialA.material, materialA.culledMaterial);
const lockA = captureLocked();
const renderA = await renderLocked(outputPaths.material_a, "material_a");
recordVariant("material_a", {
  mode: "controlled",
  name: materialA.info.name,
  culled_name: materialA.info.culled_name,
  spec: materialA.info.spec,
}, outputPaths.material_a, renderA, lockA);

// Controlled material B.
setTargetMaterial(materialB.material, materialB.culledMaterial);
const lockB = captureLocked();
const renderB = await renderLocked(outputPaths.material_b, "material_b");
recordVariant("material_b", {
  mode: "controlled",
  name: materialB.info.name,
  culled_name: materialB.info.culled_name,
  spec: materialB.info.spec,
}, outputPaths.material_b, renderB, lockB);

// Same-material control: material A again after B.
setTargetMaterial(materialA.material, materialA.culledMaterial);
const lockControl = captureLocked();
const renderControl = await renderLocked(outputPaths.material_control, "material_control");
recordVariant("material_control", {
  mode: "controlled_control",
  name: materialA.info.name,
  culled_name: materialA.info.culled_name,
  spec: materialA.info.spec,
}, outputPaths.material_control, renderControl, lockControl);

// Restore target material baseline before target-mask passes.
restoreTargetBaseline();
const restoredSlots = slotSnapshot(targetOb);
if (JSON.stringify(restoredSlots.slots) !== JSON.stringify(baselineTargetSlots.slots) ||
    JSON.stringify(restoredSlots.data_materials) !== JSON.stringify(baselineTargetSlots.data_materials)) {
  fail("target material slots did not restore to the reopened baseline");
}

const lockStrings = [primaryLock, lockA, lockB, lockControl].map((v) => JSON.stringify(v));
const lockedIdentical = lockStrings.every((v) => v === lockStrings[0]);
if (!lockedIdentical) fail("locked studio parameters changed between material variants");

// Target visibility mask: white target emission, black occluder emission,
// per-slot culling from raw doubleSided, black world, lights hidden.
const savedWorldColorRaw = worldBg.inputs.get("Color").default_value;
const savedWorldColor = [
  savedWorldColorRaw[0], savedWorldColorRaw[1], savedWorldColorRaw[2], savedWorldColorRaw[3],
];
const savedWorldStrength = worldBg.inputs.get("Strength").default_value;
const savedLightVisibility = studioLights.map((lo) => ({ ob: lo, hide_render: !!lo.hide_render }));
worldBg.inputs.get("Color").default_value = [0.0, 0.0, 0.0, 1.0];
worldBg.inputs.get("Strength").default_value = 0.0;
for (const lo of studioLights) lo.hide_render = true;
const maskStates = [];
for (const ob of visibleMeshes) {
  maskStates.push({
    ob: ob,
    state: applyEmissionOverride(ob, ob === targetOb ? "target" : "occluder"),
  });
}
C.view_layer.update();
const maskLock = captureLocked();
const maskRender = await renderLocked(outputPaths.mask, "target_mask");
for (let i = maskStates.length - 1; i >= 0; i--) {
  restoreObjectOverride(maskStates[i].state);
}
C.view_layer.update();

// Isolated target mask: identical locked camera and emission setup, with all
// non-target visible meshes hidden to measure the full unoccluded silhouette.
const targetOnlyHiddenStates = [];
for (const ob of visibleMeshes) {
  if (ob === targetOb) continue;
  targetOnlyHiddenStates.push({ ob: ob, hide: !!ob.hide_render });
  ob.hide_render = true;
}
const targetOnlyState = applyEmissionOverride(targetOb, "target");
C.view_layer.update();
const targetOnlyMaskLock = captureLocked();
const targetOnlyMaskRender = await renderLocked(outputPaths.target_only_mask, "target_only_mask");
restoreObjectOverride(targetOnlyState);
for (let i = targetOnlyHiddenStates.length - 1; i >= 0; i--) {
  targetOnlyHiddenStates[i].ob.hide_render = targetOnlyHiddenStates[i].hide;
}
worldBg.inputs.get("Color").default_value = [
  savedWorldColor[0], savedWorldColor[1], savedWorldColor[2], savedWorldColor[3],
];
worldBg.inputs.get("Strength").default_value = savedWorldStrength;
for (const saved of savedLightVisibility) saved.ob.hide_render = saved.hide_render;
C.view_layer.update();

if (!sameMaskLock(maskLock, primaryLock)) {
  fail("target mask changed locked camera or render parameters");
}
if (!sameMaskLock(targetOnlyMaskLock, primaryLock)) {
  fail("target-only mask changed locked camera or render parameters");
}

// Target-removed reference: same locked camera, lights, world and occluder
// culling, with the target hidden. This reference may legitimately be flat.
const targetWasHidden = !!targetOb.hide_render;
targetOb.hide_render = true;
C.view_layer.update();
const noTargetLock = captureLocked();
const noTargetRender = await renderLocked(outputPaths.no_target, "no_target_reference", { allowBlank: true });
targetOb.hide_render = targetWasHidden;
C.view_layer.update();
if (JSON.stringify(noTargetLock) !== JSON.stringify(primaryLock)) {
  fail("target-removed reference changed locked camera, light or render parameters");
}

// Restore source culling overrides for non-target visible meshes.
for (const [, state] of sourceCullStates) restoreObjectOverride(state);
sourceCullStates.clear();
C.view_layer.update();

const finalTargetSlots = slotSnapshot(targetOb);
if (JSON.stringify(finalTargetSlots.slots) !== JSON.stringify(baselineTargetSlots.slots) ||
    JSON.stringify(finalTargetSlots.data_materials) !== JSON.stringify(baselineTargetSlots.data_materials)) {
  fail("target materials are not at baseline after mask passes");
}

// Restore original scene state and remove all studio helpers.
restoreTargetBaseline();
if (targetOb.data !== baselineTargetData) fail("target mesh datablock did not restore");
if (sc.camera === studioCameraOb) sc.camera = originalState.camera;
if (sc.world === studioWorld) sc.world = originalState.world;
for (const saved of sourceLightState) saved.ob.hide_render = saved.hide_render;
applyFields(sc.render, originalState.render);
applyFields(sc.render.image_settings, originalState.image);
applyFields(sc.view_settings, originalState.view);
if (sc.display_settings && originalState.display_device !== null) {
  sc.display_settings.display_device = originalState.display_device;
}
applyFields(sc.cycles, originalState.cycles);
if (C.view_layer && originalState.view_layer_freestyle !== null) {
  C.view_layer.use_freestyle = originalState.view_layer_freestyle;
}
sc.frame_current = originalState.frame;
sc.camera = originalState.camera;
sc.world = originalState.world;

for (const ob of helperObjects) D.objects.remove(ob, { do_unlink: true });
for (const mat of helperMaterials) D.materials.remove(mat);
for (const ld of helperLightDatas) D.lights.remove(ld);
D.cameras.remove(studioCameraData);
D.worlds.remove(studioWorld);
for (const mesh of copiedMeshes) {
  try { D.meshes.remove(mesh); } catch (err) { /* restored target no longer references it */ }
}
C.view_layer.update();

// Verify in-session restoration.
const finalObjectNames = Array.from(sc.objects).map((ob) => ob.name).sort();
const helperNamesRemain = [];
for (const name of [CAMERA_NAME, WORLD_NAME].concat(LIGHT_SPECS.map((l) => l.name))) {
  if (D.objects.get(name)) helperNamesRemain.push(name);
}
for (const name of [
  MATERIAL_A_NAME, MATERIAL_B_NAME, MATERIAL_A_CULLED_NAME, MATERIAL_B_CULLED_NAME,
  MASK_TARGET_NAME, MASK_OCCLUDER_NAME, MASK_TARGET_CULLED_NAME, MASK_OCCLUDER_CULLED_NAME,
]) {
  if (D.materials.get(name)) helperNamesRemain.push(name);
}
if (D.worlds.get(WORLD_NAME)) helperNamesRemain.push(WORLD_NAME);
for (const light of LIGHT_SPECS) if (D.lights.get(light.name)) helperNamesRemain.push(light.name);
if (D.cameras.get(CAMERA_NAME)) helperNamesRemain.push(CAMERA_NAME);
if (helperNamesRemain.length > 0) {
  fail("studio helpers remained after cleanup: " + helperNamesRemain.join(", "));
}
if (JSON.stringify(finalObjectNames) !== JSON.stringify(originalObjectNames)) {
  fail("scene objects changed after studio cleanup");
}
const restoredCheckSlots = slotSnapshot(targetOb);
if (JSON.stringify(restoredCheckSlots.slots) !== JSON.stringify(baselineTargetSlots.slots) ||
    JSON.stringify(restoredCheckSlots.data_materials) !== JSON.stringify(baselineTargetSlots.data_materials) ||
    (targetOb.data ? targetOb.data.name : null) !== baselineTargetSlots.data_name) {
  fail("target material or mesh state is not restored after cleanup");
}
if ((sc.camera || null) !== originalState.camera || (sc.world || null) !== originalState.world) {
  fail("scene camera or world is not restored after cleanup");
}
const lightsRestored = sourceLights.every((ob, index) => !!ob.hide_render === originalState.lights[index].hide_render);
if (!lightsRestored) fail("source light visibility is not restored after cleanup");
const renderRestored = equalFields(sc.render, originalState.render) &&
  equalFields(sc.render.image_settings, originalState.image) &&
  equalFields(sc.view_settings, originalState.view) &&
  equalFields(sc.cycles, originalState.cycles) &&
  (sc.display_settings ? sc.display_settings.display_device === originalState.display_device : true) &&
  sc.frame_current === originalState.frame;
if (!renderRestored) fail("scene render or color settings are not restored after cleanup");

const cleanup = {
  target_materials_restored: true,
  source_lights_restored: true,
  scene_camera_world_restored: true,
  render_settings_restored: true,
  backface_culling_restored: true,
  helpers_removed: true,
  original_objects: originalObjectNames.length,
  final_objects: finalObjectNames.length,
};

return {
  schema: STUDIO_SCHEMA,
  action: "capture",
  out_dir: outDir,
  asset_contract: assetContract,
  culling: {
    policy: "raw_primitive_double_sided_default_false",
    method: "backfacing_transparent_mix",
    importer_slot_mapping_verified: true,
    primary_a_b_control_and_masks_consistent: true,
  },
  target: {
    id: targetId,
    name: targetOb.name,
    type: String(targetOb.type),
    selection: targetSelection,
    opaque: true,
    opacity_policy: "opaque_only",
    used_materials: targetUsedMaterials,
    bounds_m: { min: targetMin, max: targetMax },
    dimensions_m: targetSpan,
    center_m: targetCenter,
    radius_m: targetRadius,
    vertices: targetGeometry.vertices,
    triangles: targetGeometry.triangles,
    material_slots: baselineTargetSlots,
    material_slots_restored: restoredCheckSlots,
  },
  opacity: {
    policy: "opaque_only",
    target_materials: targetUsedMaterials,
    visible_materials_checked: visibleMaterialsChecked,
    visible_materials: opacityFindings,
    target_opaque: true,
    scene_visible_opaque: true,
  },
  scene: {
    name: sc.name,
    unit_system: String(unitSettings.system),
    unit_scale_length: unitScale,
    frame: originalState.frame,
    objects: allMeshSummary,
    visible_mesh_objects: visibleMeshNames,
    source_lights: sourceLights.map((ob) => ob.name).sort(),
    source_cameras: sourceCameras.map((ob) => ob.name).sort(),
    empties: empties.map((ob) => ob.name).sort(),
    mesh_count: meshes.length,
    light_count: sourceLights.length,
    camera_count: sourceCameras.length,
  },
  locked_spec: {
    view_direction: LOCKED_CAMERA.view_direction,
    lens_mm: LOCKED_CAMERA.lens_mm,
    sensor_width_mm: LOCKED_CAMERA.sensor_width_mm,
    sensor_fit: LOCKED_CAMERA.sensor_fit,
    margin_factor: LOCKED_CAMERA.margin_factor,
    resolution: resolution,
    samples: samples,
    seed: seed,
    world: LOCKED_WORLD,
    color_management: LOCKED_COLOR,
    lights: lightReport,
  },
  materials: {
    source: {
      baseline: baselineTargetSlots,
      restored: restoredCheckSlots,
    },
    a: materialA.info,
    b: materialB.info,
    mask: {
      target: MASK_TARGET_NAME,
      target_culled: MASK_TARGET_CULLED_NAME,
      occluder: MASK_OCCLUDER_NAME,
      occluder_culled: MASK_OCCLUDER_CULLED_NAME,
    },
  },
  variants: variants,
  locked_identical: lockedIdentical,
  mask: {
    path: outputPaths.mask,
    locked: maskLock,
    render: maskRender,
    note: "white target emission, black occluder emission, raw doubleSided culling, black world, lights hidden",
  },
  target_only_mask: {
    path: outputPaths.target_only_mask,
    locked: targetOnlyMaskLock,
    render: targetOnlyMaskRender,
    note: "isolated target white emission, non-target meshes hidden, raw doubleSided culling, same camera, black world, lights hidden",
  },
  no_target: {
    path: outputPaths.no_target,
    locked: noTargetLock,
    render: noTargetRender,
    note: "target hidden, source materials and raw doubleSided culling on other meshes, same camera, locked lights and world",
  },
  cleanup: cleanup,
};
