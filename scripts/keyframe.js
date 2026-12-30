// Keyframe Phase 4 script for Baku 0.7.5 (Psychoscript, no Python).
// Contract: params.action selects the action. Expected validation failures return
// { ok: false, changed: false, error: { code, message, hint } } BEFORE any scene write.
// Once writing starts, throw on unexpected errors so Baku atomic rollback restores the scene.
// Read-only actions (inspect/audit/measure/verify/capture_pose) run under script.run rollback:true:
// they must not call bpy.ops, ba.* commands, session APIs or write files.
"use strict";

const req = typeof params !== "undefined" && params !== null && typeof params === "object" ? params : {};
const action = req.action;

function fail(code, message, hint) {
  return { ok: false, changed: false, error: { code: code || "INVALID_KEYFRAME", message: message || "Invalid request", hint: hint || "" } };
}

if (action === "inspect") return { ok: true, changed: false, action: "inspect" };
return fail("NOT_IMPLEMENTED", "Keyframe action is not implemented yet: " + String(action), "");
