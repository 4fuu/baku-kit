"use strict";

// Baku Kit supported absolute backrest angle edit (Baku Psychoscript, run with ba script.run).
//
// params:
//   backrest_angle  number  degrees from vertical, 0..30, required (absolute; positive reclines backward)
//
// The chair root, backrest hinge and backrest parts are resolved by exact typed bk_id, so
// renamed objects are still found. The generated hierarchy and root metadata are validated
// before anything changes. On success only the hinge rotation, root bk_params and
// root bk_param_backrest_angle change; geometry, IDs, material slots, unrelated objects and
// all other metadata are left untouched.

const BK_GENERATOR = "baku-kit/chair";
const BK_SCHEMA = 1;
const BK_ID_BASE = "baku-kit/chair/v1";
const BK_ROOT_ID = BK_ID_BASE + "/object/root";
const BK_HINGE_ID = BK_ID_BASE + "/object/backrest.pivot";
const BK_SHELL_ID = BK_ID_BASE + "/object/backrest.shell";
const BK_FRAME_ID = BK_ID_BASE + "/object/backrest.frame";
const BK_PARAM_NAMES = ["seat_width", "seat_height", "backrest_angle", "leg_style", "material"];
const BK_LEG_STYLES = ["splayed", "straight", "sled"];
const BK_MATERIALS = ["wood", "metal", "solid"];

function bkFail(message) {
  throw new Error("backrest: " + message);
}

function bkIsFiniteNumber(value) {
  return typeof value === "number" && Number.isFinite(value);
}

function bkIsPlainObject(value) {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function bkNear(a, b, tolerance) {
  return Math.abs(a - b) <= tolerance;
}

function bkResolveAngle(raw) {
  let source = raw;
  if (source === null || source === undefined) source = {};
  if (!bkIsPlainObject(source)) bkFail("params must be a JSON object");
  const keys = Object.keys(source);
  for (const key of keys) {
    if (key !== "backrest_angle") {
      bkFail("unknown parameter '" + key + "'; accepted: backrest_angle");
    }
  }
  if (!Object.prototype.hasOwnProperty.call(source, "backrest_angle") ||
      source.backrest_angle === undefined || source.backrest_angle === null) {
    bkFail("backrest_angle is required in degrees from vertical (0..30)");
  }
  const angle = source.backrest_angle;
  if (!bkIsFiniteNumber(angle)) {
    bkFail("backrest_angle must be a finite number in degrees (got " + String(angle) + ")");
  }
  if (angle < 0 || angle > 30) {
    bkFail("backrest_angle must be between 0 and 30 degrees (got " + angle + ")");
  }
  return angle;
}

function bkHasProp(block, key) {
  if (!block || typeof block.keys !== "function") return false;
  try {
    return block.keys().includes(key);
  } catch (e) {
    return false;
  }
}

function bkProp(block, key) {
  if (!bkHasProp(block, key)) return undefined;
  return block[key];
}

function bkRequireStringProp(block, key, what) {
  const value = bkProp(block, key);
  if (typeof value !== "string" || value.length === 0) {
    bkFail("broken metadata: " + what + " " + key + " must be a non-empty string");
  }
  return value;
}

function bkRequireExactProp(block, key, expected, what) {
  const value = bkProp(block, key);
  if (value !== expected) {
    bkFail("broken metadata: " + what + " " + key + " must be " + JSON.stringify(expected) +
      " (got " + JSON.stringify(value) + ")");
  }
  return value;
}

function bkRequireNumberProp(block, key, what) {
  const value = bkProp(block, key);
  if (!bkIsFiniteNumber(value)) {
    bkFail("broken metadata: " + what + " " + key + " must be a finite number");
  }
  return value;
}

function bkRequireVector3(value, what) {
  if (typeof value !== "object" || value === null) {
    bkFail("broken hierarchy: " + what + " must have three finite components");
  }
  let components;
  try {
    components = Array.from(value);
  } catch (e) {
    bkFail("broken hierarchy: " + what + " must have three finite components");
  }
  if (components.length !== 3) {
    bkFail("broken hierarchy: " + what + " must have three finite components");
  }
  for (const component of components) {
    if (!bkIsFiniteNumber(component)) {
      bkFail("broken hierarchy: " + what + " must have three finite components");
    }
  }
  return components;
}

function bkFindUniqueObject(targetId) {
  const matches = [];
  const sites = [];
  const collections = [
    ["object", D.objects],
    ["mesh", D.meshes],
    ["material", D.materials],
    ["collection", D.collections]
  ];
  for (const pair of collections) {
    for (const block of pair[1].values()) {
      if (!bkHasProp(block, "bk_id")) continue;
      if (block["bk_id"] === targetId) {
        matches.push({ kind: pair[0], block: block });
        sites.push(pair[0] + ":" + block.name);
      }
    }
  }
  if (matches.length === 0) {
    bkFail("missing generated object with bk_id " + JSON.stringify(targetId));
  }
  if (matches.length > 1) {
    sites.sort();
    bkFail("ambiguous bk_id " + JSON.stringify(targetId) + " (" + matches.length +
      " datablocks: " + sites.join(", ") + ")");
  }
  if (matches[0].kind !== "object") {
    bkFail("broken reference: bk_id " + JSON.stringify(targetId) + " belongs to " +
      matches[0].kind + " " + JSON.stringify(matches[0].block.name) + ", not an object");
  }
  return matches[0].block;
}

function bkSceneObjectNames() {
  const names = new Set();
  for (const object of C.scene.objects.values()) names.add(object.name);
  return names;
}

function bkRequireInScene(object, sceneNames, what) {
  if (!sceneNames.has(object.name)) {
    bkFail("broken hierarchy: " + what + " " + JSON.stringify(object.name) +
      " is not linked to the active scene");
  }
}

function bkRequireParent(object, expectedParent, what) {
  const parent = object.parent;
  if (!parent || parent.name !== expectedParent.name) {
    const got = parent ? JSON.stringify(parent.name) : "none";
    bkFail("broken hierarchy: " + what + " " + JSON.stringify(object.name) +
      " must be parented to " + JSON.stringify(expectedParent.name) +
      " (got " + got + ")");
  }
}

function bkParseChairParams(root) {
  const raw = bkProp(root, "bk_params");
  if (typeof raw !== "string") {
    bkFail("broken metadata: root bk_params must be a JSON string");
  }
  let parsed;
  try {
    parsed = JSON.parse(raw);
  } catch (e) {
    bkFail("broken metadata: root bk_params is not valid JSON");
  }
  if (!bkIsPlainObject(parsed)) {
    bkFail("broken metadata: root bk_params must decode to a JSON object");
  }
  const keys = Object.keys(parsed);
  if (keys.length !== BK_PARAM_NAMES.length) {
    bkFail("broken metadata: root bk_params must contain exactly " + BK_PARAM_NAMES.join(", "));
  }
  for (const key of keys) {
    if (!BK_PARAM_NAMES.includes(key)) {
      bkFail("broken metadata: root bk_params has unknown parameter '" + key + "'");
    }
  }
  for (const name of BK_PARAM_NAMES) {
    if (!Object.prototype.hasOwnProperty.call(parsed, name)) {
      bkFail("broken metadata: root bk_params is missing '" + name + "'");
    }
  }
  if (!bkIsFiniteNumber(parsed.seat_width) || parsed.seat_width < 0.34 || parsed.seat_width > 0.62) {
    bkFail("broken metadata: bk_params.seat_width must be a finite number in 0.34..0.62 metres");
  }
  if (!bkIsFiniteNumber(parsed.seat_height) || parsed.seat_height < 0.36 || parsed.seat_height > 0.56) {
    bkFail("broken metadata: bk_params.seat_height must be a finite number in 0.36..0.56 metres");
  }
  if (!bkIsFiniteNumber(parsed.backrest_angle) || parsed.backrest_angle < 0 || parsed.backrest_angle > 30) {
    bkFail("broken metadata: bk_params.backrest_angle must be a finite number in 0..30 degrees");
  }
  if (typeof parsed.leg_style !== "string" || !BK_LEG_STYLES.includes(parsed.leg_style)) {
    bkFail("broken metadata: bk_params.leg_style must be one of " + BK_LEG_STYLES.join(", "));
  }
  if (typeof parsed.material !== "string" || !BK_MATERIALS.includes(parsed.material)) {
    bkFail("broken metadata: bk_params.material must be one of " + BK_MATERIALS.join(", "));
  }
  return parsed;
}

function bkValidateRootMetadata(root, parsed) {
  bkRequireExactProp(root, "bk_role", "root", "root");
  bkRequireExactProp(root, "bk_kind", "chair", "root");
  bkRequireExactProp(root, "bk_generator", BK_GENERATOR, "root");
  bkRequireExactProp(root, "bk_schema", BK_SCHEMA, "root");
  bkRequireExactProp(root, "bk_units", "meters", "root");
  bkRequireExactProp(root, "bk_up_axis", "Z", "root");
  bkRequireExactProp(root, "bk_width_axis", "X", "root");
  bkRequireExactProp(root, "bk_front_axis", "-Y", "root");
  bkRequireStringProp(root, "bk_label", "root");

  const width = bkRequireNumberProp(root, "bk_param_seat_width", "root");
  if (!bkNear(width, parsed.seat_width, 1e-6)) {
    bkFail("broken metadata: root bk_param_seat_width does not match bk_params.seat_width");
  }
  const height = bkRequireNumberProp(root, "bk_param_seat_height", "root");
  if (!bkNear(height, parsed.seat_height, 1e-6)) {
    bkFail("broken metadata: root bk_param_seat_height does not match bk_params.seat_height");
  }
  const angle = bkRequireNumberProp(root, "bk_param_backrest_angle", "root");
  if (angle < 0 || angle > 30) {
    bkFail("broken metadata: root bk_param_backrest_angle must be between 0 and 30 degrees");
  }
  if (!bkNear(angle, parsed.backrest_angle, 1e-6)) {
    bkFail("broken metadata: root bk_param_backrest_angle does not match bk_params.backrest_angle");
  }
  const legStyle = bkRequireStringProp(root, "bk_param_leg_style", "root");
  if (legStyle !== parsed.leg_style) {
    bkFail("broken metadata: root bk_param_leg_style does not match bk_params.leg_style");
  }
  const material = bkRequireStringProp(root, "bk_param_material", "root");
  if (material !== parsed.material) {
    bkFail("broken metadata: root bk_param_material does not match bk_params.material");
  }
  const rootLegStyle = bkRequireStringProp(root, "bk_leg_style", "root");
  if (rootLegStyle !== parsed.leg_style) {
    bkFail("broken metadata: root bk_leg_style does not match bk_params.leg_style");
  }
  const rootMaterial = bkRequireStringProp(root, "bk_material", "root");
  if (rootMaterial !== parsed.material) {
    bkFail("broken metadata: root bk_material does not match bk_params.material");
  }
  const seatDepth = bkRequireNumberProp(root, "bk_seat_depth", "root");
  if (!bkNear(seatDepth, parsed.seat_width * 0.96, 1e-6)) {
    bkFail("broken metadata: root bk_seat_depth does not match bk_params.seat_width");
  }
}

function bkEditBackrest(rawParams) {
  const angle = bkResolveAngle(rawParams);

  const sceneNames = bkSceneObjectNames();
  const root = bkFindUniqueObject(BK_ROOT_ID);
  const hinge = bkFindUniqueObject(BK_HINGE_ID);
  const shell = bkFindUniqueObject(BK_SHELL_ID);
  const frame = bkFindUniqueObject(BK_FRAME_ID);

  bkRequireInScene(root, sceneNames, "root");
  bkRequireInScene(hinge, sceneNames, "hinge");
  bkRequireInScene(shell, sceneNames, "backrest shell");
  bkRequireInScene(frame, sceneNames, "backrest frame");

  if (root.type !== "EMPTY") {
    bkFail("broken hierarchy: root " + JSON.stringify(root.name) +
      " must be an EMPTY (got " + JSON.stringify(root.type) + ")");
  }
  if (root.parent !== null && root.parent !== undefined) {
    bkFail("broken hierarchy: root " + JSON.stringify(root.name) + " must not have a parent");
  }
  if (hinge.type !== "EMPTY") {
    bkFail("broken hierarchy: hinge " + JSON.stringify(hinge.name) +
      " must be an EMPTY (got " + JSON.stringify(hinge.type) + ")");
  }
  bkRequireParent(hinge, root, "hinge");
  if (shell.type !== "MESH") {
    bkFail("broken hierarchy: backrest shell " + JSON.stringify(shell.name) +
      " must be a MESH (got " + JSON.stringify(shell.type) + ")");
  }
  if (frame.type !== "MESH") {
    bkFail("broken hierarchy: backrest frame " + JSON.stringify(frame.name) +
      " must be a MESH (got " + JSON.stringify(frame.type) + ")");
  }
  bkRequireParent(shell, hinge, "backrest shell");
  bkRequireParent(frame, hinge, "backrest frame");

  bkRequireExactProp(hinge, "bk_role", "backrest.pivot", "hinge");
  bkRequireStringProp(hinge, "bk_label", "hinge");
  bkRequireExactProp(shell, "bk_role", "backrest.shell", "backrest shell");
  bkRequireStringProp(shell, "bk_label", "backrest shell");
  bkRequireExactProp(frame, "bk_role", "backrest.frame", "backrest frame");
  bkRequireStringProp(frame, "bk_label", "backrest frame");

  if (hinge.rotation_mode !== "XYZ") {
    bkFail("broken hierarchy: hinge " + JSON.stringify(hinge.name) +
      " must use XYZ rotation mode (got " + JSON.stringify(hinge.rotation_mode) + ")");
  }
  bkRequireVector3(hinge.location, "hinge location");
  bkRequireVector3(hinge.rotation_euler, "hinge rotation_euler");
  bkRequireVector3(hinge.scale, "hinge scale");

  const parsed = bkParseChairParams(root);
  bkValidateRootMetadata(root, parsed);

  const previousAngle = parsed.backrest_angle;
  const updated = {};
  for (const key of Object.keys(parsed)) updated[key] = parsed[key];
  updated.backrest_angle = angle;
  const updatedJson = JSON.stringify(updated);
  const angleRad = angle * Math.PI / 180;

  // Commit only after every parameter, reference, hierarchy and metadata check passed.
  hinge.rotation_euler = [-angleRad, 0, 0];
  root["bk_params"] = updatedJson;
  root["bk_param_backrest_angle"] = angle;
  C.view_layer.update();

  return {
    ok: true,
    generator: BK_GENERATOR,
    operation: "backrest_angle",
    root: root.name,
    root_bk_id: BK_ROOT_ID,
    hinge: hinge.name,
    hinge_bk_id: BK_HINGE_ID,
    previous_backrest_angle: previousAngle,
    backrest_angle: angle,
    rotation_euler: [-angleRad, 0, 0],
    params: updated
  };
}

return bkEditBackrest(params);
