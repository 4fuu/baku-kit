"use strict";

// Baku Kit supported absolute backrest angle edit (Baku Psychoscript, run with ba script.run).
//
// params:
//   backrest_angle  number  degrees from vertical, 0..30, required (absolute; positive reclines backward)
//
// One pass resolves the generated root, hinge, shell and frame by exact typed bk_id, so
// renamed objects still resolve. Hierarchy, moving-assembly children, hinge rotation
// compatibility and angle metadata are validated before mutation. Only hinge X rotation,
// root bk_params and root bk_param_backrest_angle change.

const BK_GENERATOR = "baku-kit/chair";
const BK_SCHEMA = 1;
const BK_ID_BASE = "baku-kit/chair/v1";
const BK_IDS = {
  root: BK_ID_BASE + "/object/root",
  hinge: BK_ID_BASE + "/object/backrest.pivot",
  shell: BK_ID_BASE + "/object/backrest.shell",
  frame: BK_ID_BASE + "/object/backrest.frame"
};
const BK_ROLES = ["root", "hinge", "shell", "frame"];
const BK_ROLE_PROPS = {
  root: "root",
  hinge: "backrest.pivot",
  shell: "backrest.shell",
  frame: "backrest.frame"
};

function bkFail(message) { throw new Error("backrest: " + message); }
function bkNum(value) { return typeof value === "number" && Number.isFinite(value); }

function bkHasKey(block, key) {
  if (!block || typeof block.keys !== "function") return false;
  try { return block.keys().includes(key); } catch (e) { return false; }
}
function bkProp(block, key) { return bkHasKey(block, key) ? block[key] : undefined; }

function bkAngle(raw) {
  const source = raw === null || raw === undefined ? {} : raw;
  if (typeof source !== "object" || Array.isArray(source)) bkFail("params must be a JSON object");
  for (const key of Object.keys(source)) {
    if (key !== "backrest_angle") bkFail("unknown parameter '" + key + "'; accepted: backrest_angle");
  }
  const angle = source.backrest_angle;
  if (angle === undefined || angle === null) bkFail("backrest_angle is required in degrees from vertical (0..30)");
  if (!bkNum(angle)) bkFail("backrest_angle must be a finite number in degrees (got " + String(angle) + ")");
  if (angle < 0 || angle > 30) bkFail("backrest_angle must be between 0 and 30 degrees (got " + angle + ")");
  return angle;
}

function bkV3(value, what) {
  if (typeof value !== "object" || value === null) {
    bkFail("broken hierarchy: " + what + " must have three finite components");
  }
  let out;
  try { out = Array.from(value); } catch (e) {
    bkFail("broken hierarchy: " + what + " must have three finite components");
  }
  if (out.length !== 3) bkFail("broken hierarchy: " + what + " must have three finite components");
  for (const component of out) {
    if (!bkNum(component)) bkFail("broken hierarchy: " + what + " must have three finite components");
  }
  return out;
}

function bkResolveRefs() {
  const targets = new Map();
  for (const role of BK_ROLES) targets.set(BK_IDS[role], role);
  const found = { root: [], hinge: [], shell: [], frame: [] };
  const objects = [];
  const sources = [
    ["object", D.objects],
    ["mesh", D.meshes],
    ["material", D.materials],
    ["collection", D.collections]
  ];
  for (const source of sources) {
    for (const block of source[1].values()) {
      if (source[0] === "object") objects.push(block);
      if (!bkHasKey(block, "bk_id")) continue;
      const role = targets.get(block["bk_id"]);
      if (role) found[role].push({ kind: source[0], block: block });
    }
  }
  const refs = { objects: objects };
  for (const role of BK_ROLES) {
    const matches = found[role];
    const id = BK_IDS[role];
    if (matches.length === 0) bkFail("missing generated object with bk_id " + JSON.stringify(id));
    if (matches.length > 1) {
      const sites = [];
      for (const match of matches) sites.push(match.kind + ":" + match.block.name);
      sites.sort();
      bkFail("ambiguous bk_id " + JSON.stringify(id) + " (" + matches.length +
        " datablocks: " + sites.join(", ") + ")");
    }
    if (matches[0].kind !== "object") {
      bkFail("broken reference: bk_id " + JSON.stringify(id) + " belongs to " +
        matches[0].kind + " " + JSON.stringify(matches[0].block.name) + ", not an object");
    }
    refs[role] = matches[0].block;
  }
  return refs;
}

function bkParentIs(child, expected, label) {
  const parent = child.parent;
  if (!parent || parent.name !== expected.name) {
    bkFail("broken hierarchy: " + label + " " + JSON.stringify(child.name) +
      " must be parented to " + JSON.stringify(expected.name) +
      " (got " + (parent ? JSON.stringify(parent.name) : "none") + ")");
  }
}

function bkValidate(refs) {
  const root = refs.root, hinge = refs.hinge, shell = refs.shell, frame = refs.frame;
  const sceneNames = new Set();
  for (const ob of C.scene.objects.values()) sceneNames.add(ob.name);
  for (const role of BK_ROLES) {
    const ob = refs[role];
    if (!sceneNames.has(ob.name)) {
      bkFail("broken hierarchy: " + role + " " + JSON.stringify(ob.name) +
        " is not linked to the active scene");
    }
  }
  if (root.type !== "EMPTY" || root.parent) {
    bkFail("broken hierarchy: root " + JSON.stringify(root.name) + " must be an unparented EMPTY");
  }
  if (hinge.type !== "EMPTY") bkFail("broken hierarchy: hinge " + JSON.stringify(hinge.name) + " must be an EMPTY");
  if (shell.type !== "MESH") bkFail("broken hierarchy: backrest shell " + JSON.stringify(shell.name) + " must be a MESH");
  if (frame.type !== "MESH") bkFail("broken hierarchy: backrest frame " + JSON.stringify(frame.name) + " must be a MESH");
  bkParentIs(hinge, root, "hinge");
  bkParentIs(shell, hinge, "backrest shell");
  bkParentIs(frame, hinge, "backrest frame");

  for (const ob of refs.objects) {
    if (ob.name === hinge.name) continue;
    let parent = ob.parent;
    const seen = new Set();
    while (parent && !seen.has(parent.name)) {
      seen.add(parent.name);
      if (parent.name === hinge.name) {
        if (ob.name !== shell.name && ob.name !== frame.name) {
          bkFail("broken hierarchy: unexpected child " + JSON.stringify(ob.name) +
            " would move with hinge " + JSON.stringify(hinge.name));
        }
        break;
      }
      parent = parent.parent;
    }
  }

  for (const role of BK_ROLES) {
    const value = bkProp(refs[role], "bk_role");
    if (value !== BK_ROLE_PROPS[role]) {
      bkFail("broken metadata: " + role + " bk_role must be " +
        JSON.stringify(BK_ROLE_PROPS[role]) + " (got " + JSON.stringify(value) + ")");
    }
  }
  if (bkProp(root, "bk_generator") !== BK_GENERATOR) {
    bkFail("broken metadata: root bk_generator must be " + JSON.stringify(BK_GENERATOR));
  }
  if (bkProp(root, "bk_schema") !== BK_SCHEMA) {
    bkFail("broken metadata: root bk_schema must be " + BK_SCHEMA);
  }
  if (hinge.rotation_mode !== "XYZ") {
    bkFail("broken hierarchy: hinge " + JSON.stringify(hinge.name) +
      " must use XYZ rotation mode (got " + JSON.stringify(hinge.rotation_mode) + ")");
  }
  bkV3(hinge.location, "hinge location");
  const rot = bkV3(hinge.rotation_euler, "hinge rotation_euler");
  bkV3(hinge.scale, "hinge scale");
  if (Math.abs(rot[1]) > 1e-6 || Math.abs(rot[2]) > 1e-6) {
    bkFail("broken hierarchy: hinge " + JSON.stringify(hinge.name) +
      " has incompatible Y/Z rotation (only local X backrest recline is supported)");
  }
}

function bkParams(root) {
  const raw = bkProp(root, "bk_params");
  if (typeof raw !== "string") bkFail("broken metadata: root bk_params must be a JSON string");
  let parsed;
  try { parsed = JSON.parse(raw); } catch (e) {
    bkFail("broken metadata: root bk_params is not valid JSON");
  }
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    bkFail("broken metadata: root bk_params must decode to a JSON object");
  }
  const angle = parsed.backrest_angle;
  if (!bkNum(angle) || angle < 0 || angle > 30) {
    bkFail("broken metadata: bk_params.backrest_angle must be a finite number in 0..30 degrees");
  }
  const stored = bkProp(root, "bk_param_backrest_angle");
  if (!bkNum(stored) || stored < 0 || stored > 30) {
    bkFail("broken metadata: root bk_param_backrest_angle must be a finite number in 0..30 degrees");
  }
  if (Math.abs(stored - angle) > 1e-6) {
    bkFail("broken metadata: root bk_param_backrest_angle does not match bk_params.backrest_angle");
  }
  return parsed;
}

function bkEdit(rawParams) {
  const angle = bkAngle(rawParams);
  const refs = bkResolveRefs();
  bkValidate(refs);
  const parsed = bkParams(refs.root);
  const previous = parsed.backrest_angle;
  const updated = {};
  for (const key of Object.keys(parsed)) updated[key] = parsed[key];
  updated.backrest_angle = angle;
  const updatedJson = JSON.stringify(updated);
  const angleRad = angle * Math.PI / 180;

  refs.hinge.rotation_euler = [-angleRad, 0, 0];
  refs.root["bk_params"] = updatedJson;
  refs.root["bk_param_backrest_angle"] = angle;
  C.view_layer.update();

  return {
    ok: true,
    generator: BK_GENERATOR,
    operation: "backrest_angle",
    root: refs.root.name,
    root_bk_id: BK_IDS.root,
    hinge: refs.hinge.name,
    hinge_bk_id: BK_IDS.hinge,
    previous_backrest_angle: previous,
    backrest_angle: angle,
    rotation_euler: [-angleRad, 0, 0],
    params: updated
  };
}

return bkEdit(params);
