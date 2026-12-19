// Baku Kit general studio render (Psychoscript, runs inside Baku 0.7.5).
//
// Contract: run in a fresh, disposable session that reopened a final GLB
// through scripts/glb.js import (or an equivalent disposable copy). The script
// never saves the scene. It builds a deterministic Cycles CPU rig, verifies
// the raw GLB contract and imported winding/culling, renders one or more
// views and/or turntable frames, reads back the real files through the render
// replies, restores the source scene state and removes every helper datablock.
//
// params:
//   action: "render" (required)
//   glb: path to the raw reopened GLB under the script.run root (required)
//   out_dir: existing absolute directory for the PNG renders (required)
//   mode: "review" (defaults 512 px / 8 samples, max 1024 / 16) or
//         "final" (defaults 1024 px / 32 samples, min 1024 / 16) (required)
//   resolution?: integer square output size with the mode limits above
//   samples?: integer Cycles CPU samples with the mode limits above
//   seed?: integer 0..2147483647, default 20261219
//   views?: array of view names (front, back, left, right, top, bottom,
//           isometric). Defaults to [isometric] unless turntable is set, in
//           which case an omitted views list renders turntable frames only.
//   turntable?: integer 2..72 full-turn frames around +Z at 15 degrees elevation
//   target?: non-empty string bk_id used for framing bounds (and default DOF
//            focus); all visible MESH parts render, and omission frames all
//            visible MESH bounds.
//   lens_mm?: focal length 12..300, default 50
//   dof_fstop?: aperture f-stop 0.1..64; omitted disables depth of field
//   focus?: non-empty string bk_id of a visible MESH focus target; requires
//           dof_fstop and overrides the framing-center focus point
//   lighting?: "three_point" (default) or "studio"
//   hdri?: path under the script.run root to a .hdr or .exr environment map
//   transparent_background?: boolean, default false (PNG RGBA vs RGB)
//
// Output: fresh PNGs in out_dir (no pre-existing files accepted) and a
// bk.studio.render.capture/1 result for the Rust evidence writer.

function fail(message) {
  throw new Error("render: " + message);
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

function dot(a, b) {
  return a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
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

function validString(value) {
  return typeof value === "string" && value.trim().length > 0;
}

const req = (typeof params === "object" && params !== null) ? params : {};
if (!isObj(req)) fail("params must be a JSON object with action \"render\"");
const ALLOWED = [
  "action", "glb", "out_dir", "mode", "resolution", "samples", "seed",
  "views", "turntable", "target", "lens_mm", "dof_fstop", "focus",
  "lighting", "hdri", "transparent_background",
];
for (const key of Object.keys(req)) {
  if (!ALLOWED.includes(key)) {
    fail("unknown parameter " + JSON.stringify(key) + "; accepted: " + ALLOWED.join(", "));
  }
}
if (req.action !== "render") fail("params.action must be \"render\"");
if (!validString(req.glb)) {
  fail("params.glb must be a non-empty path to the reopened GLB under the script.run root");
}
if (!validString(req.out_dir)) fail("params.out_dir must be a non-empty directory path");
const outDir = req.out_dir.replace(/\/+$/, "");
if (outDir.length === 0) fail("params.out_dir must name a directory");
const pathJoin = (dir, name) => (dir.endsWith("/") ? dir + name : dir + "/" + name);

const MODE = req.mode;
if (MODE !== "review" && MODE !== "final") {
  fail("params.mode must be \"review\" or \"final\"");
}

let resolution = MODE === "review" ? 512 : 1024;
if (req.resolution !== undefined && req.resolution !== null) {
  if (typeof req.resolution !== "number" || !Number.isInteger(req.resolution)) {
    fail("params.resolution must be an integer");
  }
  resolution = req.resolution;
}
if (MODE === "review") {
  if (resolution < 16 || resolution > 1024) {
    fail("review params.resolution must be an integer from 16 through 1024");
  }
} else if (resolution < 1024 || resolution > 8192) {
  fail("final params.resolution must be an integer from 1024 through 8192");
}

let samples = MODE === "review" ? 8 : 32;
if (req.samples !== undefined && req.samples !== null) {
  if (typeof req.samples !== "number" || !Number.isInteger(req.samples)) {
    fail("params.samples must be an integer");
  }
  samples = req.samples;
}
if (MODE === "review") {
  if (samples < 1 || samples > 16) fail("review params.samples must be an integer from 1 through 16");
} else if (samples < 16 || samples > 65535) {
  fail("final params.samples must be an integer from 16 through 65535");
}

let seed = 20261219;
if (req.seed !== undefined && req.seed !== null) {
  if (typeof req.seed !== "number" || !Number.isInteger(req.seed) ||
      req.seed < 0 || req.seed > 2147483647) {
    fail("params.seed must be an integer from 0 through 2147483647");
  }
  seed = req.seed;
}

let lensMm = 50.0;
if (req.lens_mm !== undefined && req.lens_mm !== null) {
  lensMm = finiteNumber(req.lens_mm, "params.lens_mm", true);
}
if (!(lensMm >= 12.0 && lensMm <= 300.0)) {
  fail("params.lens_mm must be between 12 and 300 mm");
}

let dofFstop = null;
if (req.dof_fstop !== undefined && req.dof_fstop !== null) {
  dofFstop = finiteNumber(req.dof_fstop, "params.dof_fstop", true);
  if (!(dofFstop >= 0.1 && dofFstop <= 64.0)) {
    fail("params.dof_fstop must be between 0.1 and 64");
  }
}
let focusId = null;
if (req.focus !== undefined && req.focus !== null) {
  if (!validString(req.focus)) fail("params.focus must be a non-empty string bk_id");
  if (dofFstop === null) fail("params.focus requires params.dof_fstop");
  focusId = req.focus;
}

let targetParam = null;
if (req.target !== undefined && req.target !== null) {
  if (!validString(req.target)) fail("params.target must be a non-empty string bk_id");
  targetParam = req.target;
}

const LIGHTING = (req.lighting === undefined || req.lighting === null) ? "three_point" : req.lighting;
if (LIGHTING !== "three_point" && LIGHTING !== "studio") {
  fail("params.lighting must be \"three_point\" or \"studio\"");
}

let transparentBackground = false;
if (req.transparent_background !== undefined && req.transparent_background !== null) {
  if (typeof req.transparent_background !== "boolean") {
    fail("params.transparent_background must be a boolean");
  }
  transparentBackground = req.transparent_background;
}

let hdriPath = null;
if (req.hdri !== undefined && req.hdri !== null) {
  if (!validString(req.hdri)) fail("params.hdri must be a non-empty path under the script.run root");
  hdriPath = req.hdri;
  const lower = hdriPath.toLowerCase();
  if (!(lower.endsWith(".hdr") || lower.endsWith(".exr"))) {
    fail("params.hdri must be a .hdr or .exr file");
  }
}

let turntable = null;
if (req.turntable !== undefined && req.turntable !== null) {
  if (typeof req.turntable !== "number" || !Number.isInteger(req.turntable) ||
      req.turntable < 2 || req.turntable > 72) {
    fail("params.turntable must be an integer from 2 through 72 frames");
  }
  turntable = req.turntable;
}

const VIEW_NAMES = ["front", "back", "left", "right", "top", "bottom", "isometric"];
let views;
if (req.views === undefined || req.views === null) {
  views = turntable === null ? ["isometric"] : [];
} else {
  if (!Array.isArray(req.views)) fail("params.views must be an array of view names");
  views = [];
  for (const name of req.views) {
    if (typeof name !== "string" || !VIEW_NAMES.includes(name)) {
      fail("params.views contains unsupported view " + JSON.stringify(name) +
        "; accepted: " + VIEW_NAMES.join(", "));
    }
    if (views.includes(name)) fail("params.views repeats view " + JSON.stringify(name));
    views.push(name);
  }
}
if (views.length === 0 && turntable === null) {
  fail("provide at least one view or turntable frames");
}

const shotsSpec = [];
for (const view of views) {
  shotsSpec.push({ name: view, kind: "view", view: view, angle_deg: null });
}
if (turntable !== null) {
  for (let i = 0; i < turntable; i++) {
    let idx = String(i);
    while (idx.length < 2) idx = "0" + idx;
    shotsSpec.push({
      name: "turntable-" + idx,
      kind: "turntable",
      view: null,
      angle_deg: clean(i * 360.0 / turntable),
    });
  }
}

const outputPaths = {};
for (const shot of shotsSpec) {
  const file = shot.name + ".png";
  outputPaths[shot.name] = pathJoin(outDir, file);
  shot.file = file;
  shot.path = outputPaths[shot.name];
}

// Output directory must exist and expected files must be new; never reuse stale renders.
try {
  fs.list(outDir);
} catch (err) {
  fail("params.out_dir must be an existing directory inside the script.run root (" + String(err) + ")");
}
for (const shot of shotsSpec) {
  const path = shot.path;
  let exists = false;
  try {
    exists = !!fs.exists(path);
  } catch (err) {
    fail("could not check output path " + JSON.stringify(path) + " under script.run root: " + String(err));
  }
  if (exists) fail("output already exists, refusing stale or overwritten render: " + path);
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
const assetContractById = new Map();
for (const node of assetContract.nodes) assetContractById.set(node.bk_id, node);

const STUDIO_SCHEMA = "bk.studio.render.capture/1";
const HELPER_TAG = "_bk_studio_render_generated";
const HELPER_TAG_VALUE = "studio-render-v1";
const CAMERA_NAME = "BK_Studio_Render_Camera";
const WORLD_NAME = "BK_Studio_Render_World";
const HDRI_IMAGE_NAME = "BK_Studio_Render_HDRI";
const LIGHT_SPECS = LIGHTING === "three_point" ? [
  { role: "key", name: "BK_Studio_Render_Key", type: "SUN", energy: 1.5, angle: 0.05, color: [1.0, 1.0, 1.0], offset: [-0.85, 1.15, 1.25] },
  { role: "fill", name: "BK_Studio_Render_Fill", type: "SUN", energy: 0.55, angle: 0.10, color: [1.0, 1.0, 1.0], offset: [1.15, -0.15, 1.10] },
  { role: "rim", name: "BK_Studio_Render_Rim", type: "SUN", energy: 0.90, angle: 0.04, color: [1.0, 1.0, 1.0], offset: [0.50, 0.90, -1.50] },
] : [
  { role: "key", name: "BK_Studio_Render_Key", type: "AREA", energy_per_m2: 30.0, shape: "RECTANGLE", size_factor: [0.90, 0.60], color: [1.0, 0.96, 0.90], offset: [-0.90, 1.20, 1.30] },
  { role: "fill", name: "BK_Studio_Render_Fill", type: "AREA", energy_per_m2: 10.0, shape: "RECTANGLE", size_factor: [1.10, 1.10], color: [0.90, 0.95, 1.0], offset: [1.20, -0.20, 1.00] },
  { role: "rim", name: "BK_Studio_Render_Rim", type: "AREA", energy_per_m2: 18.0, shape: "RECTANGLE", size_factor: [0.50, 0.25], color: [1.0, 1.0, 1.0], offset: [0.45, 1.00, -1.50] },
];
const SENSOR_WIDTH_MM = 36.0;
const SENSOR_FIT = "HORIZONTAL";
const FRAMING_MARGIN_NDC = 0.88;
const TURNTABLE_ELEVATION_DEG = 15.0;
const WORLD_COLOR = [0.13, 0.145, 0.17];
const WORLD_STRENGTH = 1.0;
const COLOR_SETTINGS = {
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
    fail("source " + kind + " named " + JSON.stringify(name) +
      " conflicts with a studio render helper; rename it before rendering");
  }
}
preflightName(D.objects, CAMERA_NAME, "object");
preflightName(D.cameras, CAMERA_NAME, "camera data");
preflightName(D.worlds, WORLD_NAME, "world");
for (const spec of LIGHT_SPECS) {
  preflightName(D.objects, spec.name, "object");
  preflightName(D.lights, spec.name, "light data");
}
if (hdriPath !== null) {
  preflightName(D.images, HDRI_IMAGE_NAME, "image");
}

function safeMaterialProp(mat, key) {
  try {
    return mat ? mat[key] : undefined;
  } catch (err) {
    return undefined;
  }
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
  fail("active scene has no objects; reopen the final GLB in a fresh session before rendering");
}
const meshes = [];
const sourceLights = [];
const sourceCameras = [];
const empties = [];
for (const ob of sceneObjects) {
  if (ob.type === "MESH") meshes.push(ob);
  else if (ob.type === "LIGHT") sourceLights.push(ob);
  else if (ob.type === "CAMERA") sourceCameras.push(ob);
  else if (ob.type === "EMPTY") empties.push(ob);
  else {
    fail("unsupported active-scene object type " + ob.type + " on " + JSON.stringify(ob.name) +
      "; studio render supports static MESH/EMPTY geometry with optional LIGHT/CAMERA objects");
  }
}
if (meshes.length === 0) {
  fail("active scene has no MESH geometry; reopen the final GLB in a fresh session before rendering");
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
// primitive-to-slot order, triangle counts and doubleSided flags.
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

function slotDoubleSidedFor(ob, slotIndex) {
  const flags = objectSlotDoubleSided.get(ob);
  if (!flags || flags.length === 0) return false;
  return !!flags[slotIndex];
}

const visibleMeshes = [];
for (const ob of meshes) {
  if (!ob.hide_render) visibleMeshes.push(ob);
}
if (visibleMeshes.length === 0) fail("all MESH parts are hidden (hide_render); no visible geometry");
const visibleMeshNames = visibleMeshes.map((ob) => ob.name).sort();

let targetOb = null;
if (targetParam !== null) {
  const matches = meshes.filter((ob) => objectId(ob) === targetParam);
  if (matches.length === 0) {
    fail("no MESH with bk_id " + JSON.stringify(targetParam) + "; available MESH bk_ids: " + idList(meshes).join(", "));
  }
  if (matches.length > 1) {
    fail("ambiguous target bk_id " + JSON.stringify(targetParam) + "; duplicate MESH ids in the reopened scene");
  }
  targetOb = matches[0];
  if (targetOb.hide_render) {
    fail("target MESH " + JSON.stringify(targetParam) + " is hidden (hide_render) in the reopened scene");
  }
}

function evaluatedGeometry(ob, label) {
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
        fail(label + " geometry has non-finite world coordinates");
      }
      if (wx < minX) minX = wx;
      if (wy < minY) minY = wy;
      if (wz < minZ) minZ = wz;
      if (wx > maxX) maxX = wx;
      if (wy > maxY) maxY = wy;
      if (wz > maxZ) maxZ = wz;
    }
    mesh.calc_loop_triangles();
    return {
      vertices: nv,
      triangles: mesh.loop_triangles.length,
      min: [clean(minX), clean(minY), clean(minZ)],
      max: [clean(maxX), clean(maxY), clean(maxZ)],
    };
  } finally {
    ev.to_mesh_clear();
  }
}

const framingObjects = targetOb === null ? visibleMeshes : [targetOb];
let frameMin = null;
let frameMax = null;
let frameVertices = 0;
let frameTriangles = 0;
for (const ob of framingObjects) {
  const geom = evaluatedGeometry(ob, "framing " + JSON.stringify(ob.name));
  if (geom.vertices === 0 || geom.triangles === 0 || geom.min === null) {
    fail("framing MESH " + JSON.stringify(objectId(ob) || ob.name) + " has no evaluated triangles");
  }
  frameVertices += geom.vertices;
  frameTriangles += geom.triangles;
  if (frameMin === null) {
    frameMin = geom.min.slice();
    frameMax = geom.max.slice();
  } else {
    for (let i = 0; i < 3; i++) {
      frameMin[i] = Math.min(frameMin[i], geom.min[i]);
      frameMax[i] = Math.max(frameMax[i], geom.max[i]);
    }
  }
}
const framingBounds = {
  min: frameMin,
  max: frameMax,
  vertices: frameVertices,
  triangles: frameTriangles,
};
const frameCenter = [
  clean((frameMin[0] + frameMax[0]) / 2),
  clean((frameMin[1] + frameMax[1]) / 2),
  clean((frameMin[2] + frameMax[2]) / 2),
];
const frameSpan = [
  clean(frameMax[0] - frameMin[0]),
  clean(frameMax[1] - frameMin[1]),
  clean(frameMax[2] - frameMin[2]),
];
const frameRadius = 0.5 * Math.sqrt(
  frameSpan[0] * frameSpan[0] + frameSpan[1] * frameSpan[1] + frameSpan[2] * frameSpan[2]
);
if (!Number.isFinite(frameRadius) || !(frameRadius > 1e-9)) {
  fail("framing bounds have zero size");
}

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
};
const originalObjectNames = sceneObjects.map((ob) => ob.name).sort();
const originalMeshNames = Array.from(D.meshes).map((m) => m.name).sort();
const originalImageNames = Array.from(D.images).map((im) => im.name).sort();
const baselineSlots = new Map();
for (const ob of meshes) baselineSlots.set(ob, JSON.stringify(slotSnapshot(ob)));

function tag(block) {
  block[HELPER_TAG] = HELPER_TAG_VALUE;
  return block;
}

const helperObjects = [];
const helperMaterials = [];
const helperLightDatas = [];
const copiedMeshes = [];
const helperNames = [];
let studioWorld = null;
let studioCameraOb = null;
let studioCameraData = null;
let worldOut = null;
let worldBg = null;
let worldEnv = null;
let hdriImage = null;
let hdriInfo = null;
const studioLights = [];

function setChecked(obj, key, value) {
  try {
    obj[key] = value;
  } catch (err) {
    fail("could not set " + key + ": " + String(err));
  }
}

// Build the deterministic studio world: flat colour or loaded HDRI environment.
studioWorld = tag(D.worlds.new(WORLD_NAME));
studioWorld.use_nodes = true;
const worldNodes = studioWorld.node_tree;
worldNodes.nodes.clear();
worldOut = worldNodes.nodes.new("ShaderNodeOutputWorld");
worldBg = worldNodes.nodes.new("ShaderNodeBackground");
if (hdriPath !== null) {
  hdriImage = D.images.load(hdriPath);
  hdriImage.name = HDRI_IMAGE_NAME;
  hdriInfo = {
    loaded: true,
    name: String(hdriImage.name),
    filepath: String(hdriImage.filepath),
    size: [hdriImage.size[0], hdriImage.size[1]],
    colorspace: String(hdriImage.colorspace_settings.name),
    source: String(hdriImage.source),
  };
  if (hdriInfo.size[0] <= 0 || hdriInfo.size[1] <= 0) {
    fail("HDRI environment image has no readable pixels");
  }
  worldEnv = worldNodes.nodes.new("ShaderNodeTexEnvironment");
  worldEnv.image = hdriImage;
  worldNodes.links.new(worldEnv.outputs.get("Color"), worldBg.inputs.get("Color"));
  worldBg.inputs.get("Strength").default_value = WORLD_STRENGTH;
} else {
  worldBg.inputs.get("Color").default_value = [
    WORLD_COLOR[0], WORLD_COLOR[1], WORLD_COLOR[2], 1.0,
  ];
  worldBg.inputs.get("Strength").default_value = WORLD_STRENGTH;
}
worldNodes.links.new(worldBg.outputs.get("Background"), worldOut.inputs.get("Surface"));
sc.world = studioWorld;

// Build the camera object; per-shot framing updates its transform and DOF.
studioCameraData = tag(D.cameras.new(CAMERA_NAME));
setChecked(studioCameraData, "type", "PERSP");
setChecked(studioCameraData, "sensor_fit", SENSOR_FIT);
setChecked(studioCameraData, "sensor_width", SENSOR_WIDTH_MM);
setChecked(studioCameraData, "lens", lensMm);
setChecked(studioCameraData, "shift_x", 0.0);
setChecked(studioCameraData, "shift_y", 0.0);
setChecked(studioCameraData.dof, "use_dof", false);
studioCameraOb = tag(D.objects.new(CAMERA_NAME, studioCameraData));
sc.collection.objects.link(studioCameraOb);
helperObjects.push(studioCameraOb);
sc.camera = studioCameraOb;

// Mute source lights and build the three-light rig for the selected preset.
const sourceLightState = [];
for (const ob of sourceLights) {
  sourceLightState.push({ ob: ob, before: !!ob.hide_render });
  ob.hide_render = true;
}
for (const spec of LIGHT_SPECS) {
  const lightData = tag(D.lights.new(spec.name, spec.type));
  setChecked(lightData, "type", spec.type);
  if (spec.type === "SUN") {
    setChecked(lightData, "energy", spec.energy);
    setChecked(lightData, "angle", spec.angle);
  } else {
    setChecked(lightData, "shape", spec.shape);
    setChecked(lightData, "energy", 0.0);
    setChecked(lightData, "size", 1.0);
    setChecked(lightData, "size_y", 1.0);
  }
  setChecked(lightData, "color", [spec.color[0], spec.color[1], spec.color[2]]);
  const lightOb = tag(D.objects.new(spec.name, lightData));
  sc.collection.objects.link(lightOb);
  helperObjects.push(lightOb);
  helperLightDatas.push(lightData);
  studioLights.push({ spec: spec, ob: lightOb, data: lightData });
}

// Apply the controlled render, color and sampling settings before rendering.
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
setChecked(sc.render, "film_transparent", transparentBackground);
setChecked(sc.render, "use_freestyle", false);
if (C.view_layer) C.view_layer.use_freestyle = false;
setChecked(sc.render, "use_compositing", false);
setChecked(sc.render, "use_sequencer", false);
setChecked(sc.render, "dither_intensity", 0);
setChecked(sc.render.image_settings, "file_format", "PNG");
setChecked(sc.render.image_settings, "color_mode", transparentBackground ? "RGBA" : "RGB");
setChecked(sc.render.image_settings, "color_depth", "8");
setChecked(sc.view_settings, "view_transform", COLOR_SETTINGS.view_transform);
setChecked(sc.view_settings, "look", COLOR_SETTINGS.look);
setChecked(sc.view_settings, "exposure", COLOR_SETTINGS.exposure);
setChecked(sc.view_settings, "gamma", COLOR_SETTINGS.gamma);
setChecked(sc.view_settings, "use_curve_mapping", COLOR_SETTINGS.use_curve_mapping);
if (sc.display_settings) setChecked(sc.display_settings, "display_device", COLOR_SETTINGS.display_device);
setChecked(sc, "frame_current", 1);
C.view_layer.update();

// Raw-primitive doubleSided culling for Cycles, applied to every source mesh
// and restored after all renders.
const culledMaterialCache = new Map();
const DEFAULT_SURFACE_KEY = "__bk_studio_render_default_surface__";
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
    copy = tag(D.materials.new(explicitName || "BK_Studio_Render_Default_Culled"));
    copy.use_nodes = true;
    helperMaterials.push(copy);
    helperNames.push(copy.name);
  } else {
    copy = sourceMaterial.copy();
    copy.name = explicitName || (String(sourceMaterial.name) + "_Culled");
    tag(copy);
    helperMaterials.push(copy);
    helperNames.push(copy.name);
  }
  if (!copy.node_tree) fail("cannot create backface-culling material copy without a node_tree");
  wrapBackfaceTransparentMix(copy.node_tree, JSON.stringify(String(copy.name)));
  culledMaterialCache.set(key, copy);
  return copy;
}

function applySourceCulling(ob) {
  if (ob.material_slots.length === 0) {
    const originalData = ob.data;
    const copied = originalData.copy();
    copiedMeshes.push(copied);
    ob.data = copied;
    ob.data.materials.append(backfaceCulledCopy(null, "BK_Studio_Render_Default_Culled"));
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

const sourceCullStates = new Map();
for (const ob of visibleMeshes) sourceCullStates.set(ob, applySourceCulling(ob));
C.view_layer.update();

const VIEW_DIRECTIONS = {
  front: [0.0, -1.0, 0.0],
  back: [0.0, 1.0, 0.0],
  left: [-1.0, 0.0, 0.0],
  right: [1.0, 0.0, 0.0],
  top: [0.0, 0.0, 1.0],
  bottom: [0.0, 0.0, -1.0],
  isometric: normalize([1.0, -1.0, 1.0]),
};
const VIEW_UP_HINTS = {
  front: [0.0, 0.0, 1.0],
  back: [0.0, 0.0, 1.0],
  left: [0.0, 0.0, 1.0],
  right: [0.0, 0.0, 1.0],
  top: [0.0, 1.0, 0.0],
  bottom: [0.0, 1.0, 0.0],
  isometric: [0.0, 0.0, 1.0],
};
const TURN_ELEVATION_RAD = TURNTABLE_ELEVATION_DEG * Math.PI / 180.0;

function turntableDirection(angleDeg) {
  const az = angleDeg * Math.PI / 180.0;
  return normalize([
    Math.sin(az) * Math.cos(TURN_ELEVATION_RAD),
    -Math.cos(az) * Math.cos(TURN_ELEVATION_RAD),
    Math.sin(TURN_ELEVATION_RAD),
  ]);
}
function shotBasis(shot) {
  let viewDir, upHint;
  if (shot.kind === "view") {
    viewDir = VIEW_DIRECTIONS[shot.view];
    upHint = VIEW_UP_HINTS[shot.view];
  } else {
    viewDir = turntableDirection(shot.angle_deg);
    upHint = [0.0, 0.0, 1.0];
  }
  viewDir = normalize(viewDir);
  const forward = [-viewDir[0], -viewDir[1], -viewDir[2]];
  const right = normalize(cross(forward, upHint));
  const up = normalize(cross(right, forward));
  return { viewDir: viewDir, forward: forward, right: right, up: up };
}

function framingDistance(basis, marginNdc) {
  const tanHalf = (SENSOR_WIDTH_MM * 0.5) / lensMm;
  let distance = 0.0;
  let maxZ = -Infinity;
  for (let mask = 0; mask < 8; mask++) {
    const corner = [
      (mask & 1) ? frameMax[0] : frameMin[0],
      (mask & 2) ? frameMax[1] : frameMin[1],
      (mask & 4) ? frameMax[2] : frameMin[2],
    ];
    const rel = [
      corner[0] - frameCenter[0],
      corner[1] - frameCenter[1],
      corner[2] - frameCenter[2],
    ];
    const x = dot(rel, basis.right);
    const y = dot(rel, basis.up);
    const z = dot(rel, basis.viewDir);
    if (z > maxZ) maxZ = z;
    const need = z + Math.max(Math.abs(x), Math.abs(y)) / (marginNdc * tanHalf);
    if (need > distance) distance = need;
  }
  return Math.max(distance, maxZ + 0.001) + 1e-6;
}

let turntableOrbitDistanceM = null;
if (turntable !== null) {
  let orbit = 0.0;
  for (const shot of shotsSpec) {
    if (shot.kind !== "turntable") continue;
    const basis = shotBasis(shot);
    const d = framingDistance(basis, FRAMING_MARGIN_NDC);
    if (d > orbit) orbit = d;
  }
  turntableOrbitDistanceM = orbit;
}

function focusObjectFor(id) {
  if (id === null) return null;
  const matches = visibleMeshes.filter((ob) => objectId(ob) === id);
  if (matches.length === 0) {
    fail("no visible MESH with bk_id " + JSON.stringify(id) + "; visible bk_ids: " + idList(visibleMeshes).join(", "));
  }
  if (matches.length > 1) {
    fail("ambiguous focus bk_id " + JSON.stringify(id) + "; duplicate visible MESH ids");
  }
  return matches[0];
}
const focusOb = focusObjectFor(focusId);
let focusObjectCenterM = null;
if (focusOb !== null) {
  const geom = evaluatedGeometry(focusOb, "focus " + JSON.stringify(focusId));
  focusObjectCenterM = [
    clean((geom.min[0] + geom.max[0]) / 2),
    clean((geom.min[1] + geom.max[1]) / 2),
    clean((geom.min[2] + geom.max[2]) / 2),
  ];
}

function cameraState(shot, basis, distanceM, frameWidthM, pixelsPerMeter, focusCenterM, focusDistanceM) {
  const mw = studioCameraOb.matrix_world;
  const matrix = [];
  for (let r = 0; r < 4; r++) {
    for (let c = 0; c < 4; c++) matrix.push(clean(mw[r][c]));
  }
  const localX = [mw[0][0], mw[1][0], mw[2][0]];
  const localY = [mw[0][1], mw[1][1], mw[2][1]];
  const localZ = normalize([mw[0][2], mw[1][2], mw[2][2]]);
  const camLocBu = [mw[0][3], mw[1][3], mw[2][3]];
  const camLocM = [clean(camLocBu[0] * unitScale), clean(camLocBu[1] * unitScale), clean(camLocBu[2] * unitScale)];
  const tanHalf = (SENSOR_WIDTH_MM * 0.5) / lensMm;
  let minU = Infinity, minV = Infinity, maxU = -Infinity, maxV = -Infinity;
  let minDepth = Infinity, maxDepth = -Infinity;
  for (let mask = 0; mask < 8; mask++) {
    const corner = [
      ((mask & 1) ? frameMax[0] : frameMin[0]) * metersToBu,
      ((mask & 2) ? frameMax[1] : frameMin[1]) * metersToBu,
      ((mask & 4) ? frameMax[2] : frameMin[2]) * metersToBu,
    ];
    const rel = [corner[0] - camLocBu[0], corner[1] - camLocBu[1], corner[2] - camLocBu[2]];
    const x = dot(rel, localX);
    const y = dot(rel, localY);
    const depth = -dot(rel, localZ);
    if (!(depth > 0.0)) fail("auto-framing placed geometry behind the camera for " + shot.name);
    if (depth < minDepth) minDepth = depth;
    if (depth > maxDepth) maxDepth = depth;
    const u = x / (depth * tanHalf);
    const v = y / (depth * tanHalf);
    if (u < minU) minU = u;
    if (v < minV) minV = v;
    if (u > maxU) maxU = u;
    if (v > maxV) maxV = v;
  }
  const maxAbs = Math.max(Math.abs(minU), Math.abs(maxU), Math.abs(minV), Math.abs(maxV));
  const camData = studioCameraOb.data;
  const lights = [];
  for (const item of studioLights) {
    const lo = item.ob;
    const ld = item.data;
    const lmw = lo.matrix_world;
    const beam = normalize([-lmw[0][2], -lmw[1][2], -lmw[2][2]]);
    const lightType = String(ld.type);
    lights.push({
      role: item.spec.role,
      name: String(lo.name),
      type: lightType,
      energy: clean(ld.energy),
      angle: lightType === "SUN" ? clean(ld.angle) : null,
      shape: lightType === "AREA" ? String(ld.shape) : null,
      size: lightType === "AREA" ? clean(ld.size) : null,
      size_y: lightType === "AREA" ? clean(ld.size_y) : null,
      color: vecArray(ld.color, 3),
      location_bu: vecArray(lo.location, 3),
      location_m: [clean(lo.location[0] * unitScale), clean(lo.location[1] * unitScale), clean(lo.location[2] * unitScale)],
      beam_direction: vecArray(beam, 3),
      hide_render: !!lo.hide_render,
    });
  }
  const ws = captureFields(sc.view_settings, VIEW_FIELDS);
  const renderState = {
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
  };
  const colorManagement = {
    display_device: sc.display_settings ? String(sc.display_settings.display_device) : null,
    view_transform: String(ws.view_transform),
    look: String(ws.look),
    exposure: ws.exposure,
    gamma: ws.gamma,
    use_curve_mapping: !!ws.use_curve_mapping,
  };
  const envImage = (worldEnv && worldEnv.image)
    ? {
        name: String(worldEnv.image.name),
        filepath: String(worldEnv.image.filepath),
        size: [worldEnv.image.size[0], worldEnv.image.size[1]],
        colorspace: String(worldEnv.image.colorspace_settings.name),
        source: String(worldEnv.image.source),
      }
    : null;
  const worldState = {
    name: sc.world ? String(sc.world.name) : null,
    use_nodes: sc.world ? !!sc.world.use_nodes : false,
    node_types: sc.world && sc.world.node_tree
      ? Array.from(sc.world.node_tree.nodes).map((node) => String(node.type)).sort()
      : [],
    background_color: vecArray(worldBg.inputs.get("Color").default_value, 3),
    background_strength: clean(worldBg.inputs.get("Strength").default_value),
    environment_image: envImage,
  };
  return {
    camera: {
      name: String(studioCameraOb.name),
      type: String(camData.type),
      lens_mm: clean(camData.lens),
      sensor_width_mm: clean(camData.sensor_width),
      sensor_fit: String(camData.sensor_fit),
      shift_x: clean(camData.shift_x),
      shift_y: clean(camData.shift_y),
      clip_start_bu: clean(camData.clip_start),
      clip_start_m: clean(camData.clip_start * unitScale),
      clip_end_bu: clean(camData.clip_end),
      clip_end_m: clean(camData.clip_end * unitScale),
      location_bu: vecArray(camLocBu, 3),
      location_m: camLocM,
      rotation_euler: vecArray(studioCameraOb.rotation_euler, 3),
      matrix_world: matrix,
      view_direction: vecArray(localZ, 3),
      view_direction_expected: vecArray(basis.viewDir, 3),
      distance_m: clean(distanceM),
      frame_width_m: clean(frameWidthM),
      pixels_per_meter: clean(pixelsPerMeter),
      margin_ndc: FRAMING_MARGIN_NDC,
      dof: {
        use_dof: !!camData.dof.use_dof,
        focus_distance_bu: clean(camData.dof.focus_distance),
        focus_distance_m: clean(camData.dof.focus_distance * unitScale),
        aperture_fstop: clean(camData.dof.aperture_fstop),
        aperture_ratio: clean(camData.dof.aperture_ratio),
        aperture_blades: camData.dof.aperture_blades,
        focus_target: focusCenterM === null ? null : vecArray(focusCenterM, 3),
        focus_distance_expected_m: focusDistanceM === null ? null : clean(focusDistanceM),
      },
    },
    framing: {
      margin_ndc: FRAMING_MARGIN_NDC,
      bounds_m: { min: vecArray(frameMin, 3), max: vecArray(frameMax, 3) },
      center_m: vecArray(frameCenter, 3),
      distance_m: clean(distanceM),
      frame_width_m: clean(frameWidthM),
      pixels_per_meter: clean(pixelsPerMeter),
      projected_bounds_ndc: [minU, minV, maxU, maxV],
      max_abs_ndc: maxAbs,
      width_fraction: (maxU - minU) / 2.0,
      height_fraction: (maxV - minV) / 2.0,
      projected_inside_frame: maxAbs < 1.0,
      min_depth_bu: clean(minDepth),
      max_depth_bu: clean(maxDepth),
      shot_view_direction: vecArray(basis.viewDir, 3),
      shot_right: vecArray(basis.right, 3),
      shot_up: vecArray(basis.up, 3),
    },
    lights: lights,
    world: worldState,
    render_state: renderState,
    color_management: colorManagement,
    unit_scale_length: unitScale,
  };
}

function applyAndCapture(shot) {
  const basis = shotBasis(shot);
  const distanceM = shot.kind === "turntable" ? turntableOrbitDistanceM : framingDistance(basis, FRAMING_MARGIN_NDC);
  const tanHalf = (SENSOR_WIDTH_MM * 0.5) / lensMm;
  const frameWidthM = 2.0 * distanceM * tanHalf;
  const pixelsPerMeter = resolution / frameWidthM;
  const clipStartM = Math.max(0.001, distanceM * 0.001);
  const clipEndM = distanceM * 100.0 + 1000.0;
  const cameraLocationM = [
    clean(frameCenter[0] + basis.viewDir[0] * distanceM),
    clean(frameCenter[1] + basis.viewDir[1] * distanceM),
    clean(frameCenter[2] + basis.viewDir[2] * distanceM),
  ];
  const cameraLocationBu = [
    cameraLocationM[0] * metersToBu, cameraLocationM[1] * metersToBu, cameraLocationM[2] * metersToBu,
  ];
  const cameraRotation = Matrix([
    [basis.right[0], basis.up[0], basis.viewDir[0]],
    [basis.right[1], basis.up[1], basis.viewDir[1]],
    [basis.right[2], basis.up[2], basis.viewDir[2]],
  ]).to_euler("XYZ").toArray();
  studioCameraOb.location = cameraLocationBu;
  studioCameraOb.rotation_euler = cameraRotation;
  setChecked(studioCameraData, "lens", lensMm);
  setChecked(studioCameraData, "clip_start", clipStartM * metersToBu);
  setChecked(studioCameraData, "clip_end", clipEndM * metersToBu);
  let focusCenterM = frameCenter;
  if (focusObjectCenterM !== null) focusCenterM = focusObjectCenterM;
  let focusDistanceM = null;
  if (dofFstop !== null) {
    focusDistanceM = Math.sqrt(
      (cameraLocationM[0] - focusCenterM[0]) * (cameraLocationM[0] - focusCenterM[0]) +
      (cameraLocationM[1] - focusCenterM[1]) * (cameraLocationM[1] - focusCenterM[1]) +
      (cameraLocationM[2] - focusCenterM[2]) * (cameraLocationM[2] - focusCenterM[2])
    );
    if (!(focusDistanceM > 0.0) || !Number.isFinite(focusDistanceM)) {
      fail("focus distance is not positive and finite for " + shot.name);
    }
    setChecked(studioCameraData.dof, "use_dof", true);
    setChecked(studioCameraData.dof, "focus_distance", focusDistanceM * metersToBu);
    setChecked(studioCameraData.dof, "aperture_fstop", dofFstop);
    setChecked(studioCameraData.dof, "aperture_ratio", 1.0);
    setChecked(studioCameraData.dof, "aperture_blades", 0);
  } else {
    setChecked(studioCameraData.dof, "use_dof", false);
  }
  const centerBu = [frameCenter[0] * metersToBu, frameCenter[1] * metersToBu, frameCenter[2] * metersToBu];
  for (const item of studioLights) {
    const spec = item.spec;
    const toLight = normalize(scaleAdd([0.0, 0.0, 0.0],
      [spec.offset[0], basis.right],
      [spec.offset[1], basis.up],
      [spec.offset[2], basis.viewDir]));
    const travel = [-toLight[0], -toLight[1], -toLight[2]];
    item.ob.location = [
      clean(centerBu[0] + toLight[0] * frameWidthM * metersToBu),
      clean(centerBu[1] + toLight[1] * frameWidthM * metersToBu),
      clean(centerBu[2] + toLight[2] * frameWidthM * metersToBu),
    ];
    item.ob.rotation_euler = Vector(travel).to_track_quat("-Z", "Y").to_euler();
    if (spec.type === "SUN") {
      setChecked(item.data, "energy", spec.energy);
      setChecked(item.data, "angle", spec.angle);
    } else {
      setChecked(item.data, "energy", clean(spec.energy_per_m2 * frameWidthM * frameWidthM));
      setChecked(item.data, "shape", spec.shape);
      setChecked(item.data, "size", clean(spec.size_factor[0] * frameWidthM * metersToBu));
      setChecked(item.data, "size_y", clean(spec.size_factor[1] * frameWidthM * metersToBu));
    }
    setChecked(item.data, "color", [spec.color[0], spec.color[1], spec.color[2]]);
    item.ob.hide_render = false;
  }
  C.view_layer.update();
  return cameraState(shot, basis, distanceM, frameWidthM, pixelsPerMeter, focusCenterM, focusDistanceM);
}

async function renderShot(shot, path) {
  const reply = await ba.render.frame({
    path: path,
    camera: CAMERA_NAME,
    preset: "scene",
    engine: "CYCLES",
    device: "CPU",
    samples: samples,
    attach: "none",
  });
  if (!reply || typeof reply !== "object") fail("render " + shot.name + " returned no reply");
  if (reply.engine !== "CYCLES") fail("render " + shot.name + " used engine " + String(reply.engine) + ", expected CYCLES");
  if (reply.device !== "CPU") fail("render " + shot.name + " used device " + String(reply.device) + ", expected CPU");
  if (reply.width !== resolution || reply.height !== resolution) {
    fail("render " + shot.name + " returned " + String(reply.width) + "x" + String(reply.height) +
      ", expected " + resolution + "x" + resolution);
  }
  if (reply.samples !== samples) fail("render " + shot.name + " used " + String(reply.samples) +
    " samples, expected " + samples);
  if (!reply.stats || reply.stats.is_blank !== false) {
    fail("render " + shot.name + " reported a blank or missing render");
  }
  if (!fs.exists(path)) fail("render " + shot.name + " did not create " + path);
  return {
    engine: reply.engine,
    device: reply.device,
    width: reply.width,
    height: reply.height,
    samples: reply.samples,
    frame: reply.frame,
    bytes: reply.bytes,
    stats: reply.stats,
    path: path,
  };
}

const shots = [];
for (const spec of shotsSpec) {
  const snapshot = applyAndCapture(spec);
  const render = await renderShot(spec, spec.path);
  shots.push({
    name: spec.name,
    kind: spec.kind,
    view: spec.view,
    angle_deg: spec.angle_deg,
    file: spec.file,
    path: spec.path,
    camera: snapshot.camera,
    framing: snapshot.framing,
    lights: snapshot.lights,
    world: snapshot.world,
    render_state: snapshot.render_state,
    color_management: snapshot.color_management,
    unit_scale_length: snapshot.unit_scale_length,
    render: render,
  });
}

// Restore every source override, light, render setting and helper datablock.
for (const [, state] of sourceCullStates) restoreObjectOverride(state);
sourceCullStates.clear();
for (const saved of sourceLightState) saved.ob.hide_render = saved.before;
if (sc.camera === studioCameraOb) sc.camera = originalState.camera;
if (sc.world === studioWorld) sc.world = originalState.world;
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
if (studioCameraData) D.cameras.remove(studioCameraData);
if (studioWorld) D.worlds.remove(studioWorld);
for (const mesh of copiedMeshes) {
  try { D.meshes.remove(mesh); } catch (err) { /* restored mesh data no longer references it */ }
}
if (hdriImage) {
  try { D.images.remove(hdriImage); } catch (err) { fail("could not remove HDRI helper image: " + String(err)); }
}
C.view_layer.update();

const helperNamesRemain = [];
for (const name of [CAMERA_NAME, WORLD_NAME]) {
  if (D.objects.get(name)) helperNamesRemain.push(name);
  if (D.cameras.get(name)) helperNamesRemain.push(name);
  if (D.worlds.get(name)) helperNamesRemain.push(name);
}
for (const spec of LIGHT_SPECS) {
  if (D.objects.get(spec.name)) helperNamesRemain.push(spec.name);
  if (D.lights.get(spec.name)) helperNamesRemain.push(spec.name);
}
for (const name of helperNames) {
  if (D.materials.get(name)) helperNamesRemain.push(name);
}
if (hdriImage && D.images.get(HDRI_IMAGE_NAME)) helperNamesRemain.push(HDRI_IMAGE_NAME);
if (helperNamesRemain.length > 0) {
  fail("studio render helpers remained after cleanup: " + helperNamesRemain.join(", "));
}
const finalObjectNames = Array.from(sc.objects).map((ob) => ob.name).sort();
if (JSON.stringify(finalObjectNames) !== JSON.stringify(originalObjectNames)) {
  fail("scene objects changed after studio render cleanup");
}
const finalMeshNames = Array.from(D.meshes).map((m) => m.name).sort();
if (JSON.stringify(finalMeshNames) !== JSON.stringify(originalMeshNames)) {
  fail("mesh datablocks changed after studio render cleanup");
}
let sourceMaterialsRestored = true;
for (const ob of meshes) {
  if (JSON.stringify(slotSnapshot(ob)) !== baselineSlots.get(ob)) {
    sourceMaterialsRestored = false;
    break;
  }
}
if (!sourceMaterialsRestored) fail("source material slots are not restored after studio render cleanup");
if ((sc.camera || null) !== originalState.camera || (sc.world || null) !== originalState.world) {
  fail("scene camera or world is not restored after studio render cleanup");
}
const lightsRestored = sourceLightState.every((saved) => !!saved.ob.hide_render === saved.before);
if (!lightsRestored) fail("source light visibility is not restored after studio render cleanup");
const renderRestored = equalFields(sc.render, originalState.render) &&
  equalFields(sc.render.image_settings, originalState.image) &&
  equalFields(sc.view_settings, originalState.view) &&
  equalFields(sc.cycles, originalState.cycles) &&
  (sc.display_settings ? sc.display_settings.display_device === originalState.display_device : true) &&
  sc.frame_current === originalState.frame;
if (!renderRestored) fail("scene render or color settings are not restored after studio render cleanup");
const finalImageNames = Array.from(D.images).map((im) => im.name).sort();
const imagesRestored = JSON.stringify(finalImageNames) === JSON.stringify(originalImageNames);
if (!imagesRestored) fail("image datablocks changed after studio render cleanup");

const cleanup = {
  source_materials_restored: true,
  source_lights_restored: true,
  scene_camera_world_restored: true,
  render_settings_restored: true,
  backface_culling_restored: true,
  helpers_removed: true,
  images_restored: true,
  original_objects: originalObjectNames.length,
  final_objects: finalObjectNames.length,
};

return {
  schema: STUDIO_SCHEMA,
  action: "render",
  mode: MODE,
  out_dir: outDir,
  asset_contract: assetContract,
  culling: {
    policy: "raw_primitive_double_sided_default_false",
    method: "backfacing_transparent_mix",
    importer_slot_mapping_verified: true,
    applied_in_all_shots: true,
    source_materials_restored: true,
  },
  target: {
    id: targetParam,
    selection: targetParam === null ? "all_visible" : "explicit",
    framing_object_ids: framingObjects.map((ob) => objectId(ob)),
  },
  framing_bounds: framingBounds,
  frame_center_m: frameCenter,
  frame_radius_m: frameRadius,
  camera_settings: {
    lens_mm: lensMm,
    sensor_width_mm: SENSOR_WIDTH_MM,
    sensor_fit: SENSOR_FIT,
    margin_ndc: FRAMING_MARGIN_NDC,
    dof_fstop: dofFstop,
    focus: focusId,
    focus_object_center_m: focusObjectCenterM,
    turntable_elevation_deg: TURNTABLE_ELEVATION_DEG,
  },
  lighting: {
    preset: LIGHTING,
    specs: LIGHT_SPECS.map((spec) => ({
      role: spec.role,
      name: spec.name,
      type: spec.type,
      energy: spec.type === "SUN" ? spec.energy : null,
      energy_per_m2: spec.type === "AREA" ? spec.energy_per_m2 : null,
      angle: spec.type === "SUN" ? spec.angle : null,
      shape: spec.type === "AREA" ? spec.shape : null,
      size_factor: spec.type === "AREA" ? spec.size_factor : null,
      color: spec.color,
      offset: spec.offset,
    })),
  },
  hdri: hdriInfo,
  world_settings: {
    mode: hdriPath === null ? "flat" : "hdri",
    color: WORLD_COLOR,
    strength: WORLD_STRENGTH,
  },
  render_settings: {
    resolution: resolution,
    samples: samples,
    seed: seed,
    transparent_background: transparentBackground,
    color_mode: transparentBackground ? "RGBA" : "RGB",
    lighting: LIGHTING,
  },
  source_lights: sourceLightState.map((saved) => ({
    name: String(saved.ob.name),
    hide_before: saved.before,
    hide_during: true,
    hide_restored: !!saved.ob.hide_render === saved.before,
  })),
  shots: shots,
  cleanup: cleanup,
};

