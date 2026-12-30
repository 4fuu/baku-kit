//! Dedicated codegen tests. Real Baku 0.7.5 execution tests live in codegen_baku.rs
//! behind the same codegen module so this file stays fast and deterministic.

#![allow(dead_code)]

use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[path = "../src/runtime/protocol.rs"]
mod protocol;

mod runtime {
    pub mod protocol {
        pub use crate::protocol::*;
    }
}

mod history {
    use serde::Deserialize;
    use serde_json::Value;

    #[allow(dead_code)]
    #[derive(Debug, Clone, Deserialize)]
    pub struct RevisionRecord {
        pub schema: String,
        pub session: String,
        pub revision: String,
        pub parent: Option<String>,
        pub branch: String,
        pub sequence: u64,
        pub request_id: String,
        pub base: Value,
        pub blend: String,
        pub blend_bytes: u64,
        pub operation: Value,
        pub inspection: Value,
        pub gaps: Vec<Value>,
        pub recorded_at_unix_ms: u64,
    }
}

#[allow(clippy::result_large_err)]
#[path = "../src/codegen.rs"]
mod codegen;

use codegen::{generate_with_context, parse_overrides, parse_run_overrides, write_script};
use history::RevisionRecord;

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        loop {
            let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("bk-codegen-test-{}-{id}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("create temp dir: {err}"),
            }
        }
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn record(sequence: u64, revision: &str, branch: &str, operation: Value) -> RevisionRecord {
    let value = json!({
        "schema": "bk.history.revision/1",
        "session": "codegen-test",
        "revision": revision,
        "parent": if sequence == 1 { Value::Null } else { json!(format!("rev-{:06}", sequence - 1)) },
        "branch": branch,
        "sequence": sequence,
        "request_id": format!("req-{sequence}"),
        "base": {
            "branch": branch,
            "head": if sequence == 1 { Value::Null } else { json!(format!("rev-{:06}", sequence - 1)) },
            "sequence": sequence - 1
        },
        "blend": format!("blends/{revision}.blend"),
        "blend_bytes": 1024,
        "operation": operation,
        "inspection": { "parts": [], "dimensions": [0,0,0] },
        "gaps": [],
        "recorded_at_unix_ms": 1,
        "start": Value::Null
    });
    serde_json::from_value(value).expect("revision record fixture")
}

fn baseline(sequence: u64, revision: &str) -> RevisionRecord {
    record(sequence, revision, "main", json!({"kind": "baseline"}))
}

const VASE_PROFILE: [[f64; 2]; 8] = [
    [0.0, 0.0],
    [0.055, 0.0],
    [0.06, 0.012],
    [0.08, 0.10],
    [0.07, 0.19],
    [0.048, 0.245],
    [0.052, 0.27],
    [0.0, 0.27],
];

fn geometry_operation(params: Value) -> Value {
    json!({"kind": "geometry", "version": 1, "params": params})
}

fn vase_params() -> Value {
    json!({
        "op": "revolve",
        "part": "vase",
        "label": "Sample Vessel",
        "profile": VASE_PROFILE,
        "segments": 64
    })
}

fn vase_operation() -> Value {
    geometry_operation(vase_params())
}

fn chair_operation(width: f64) -> Value {
    json!({
        "kind": "chair",
        "version": 1,
        "params": {
            "seat_width": width,
            "seat_height": 0.46,
            "backrest_angle": 12,
            "leg_style": "splayed",
            "material": "wood"
        }
    })
}

fn backrest_operation(angle: f64) -> Value {
    json!({"kind": "backrest", "version": 1, "params": {"backrest_angle": angle}})
}

fn edit_operation(params: Value) -> Value {
    json!({"kind": "edit", "version": 1, "params": params})
}

fn label_operation(labels: Value) -> Value {
    json!({"kind": "label", "version": 1, "params": {"action": "label", "labels": labels}})
}

fn import_operation(path: &str) -> Value {
    json!({"kind": "import", "version": 1, "params": {"action": "import", "path": path}})
}

fn sync_record(sequence: u64, revision: &str) -> RevisionRecord {
    record(sequence, revision, "main", json!({"kind": "sync"}))
}

fn geometry_part(part: &str) -> Value {
    json!({
        "op": "rounded_box",
        "part": part,
        "size": [0.1, 0.1, 0.1],
        "radius": 0.01,
        "segments": 2
    })
}

fn top_level_return_lines(script: &str) -> Vec<&str> {
    script
        .lines()
        .filter(|line| line.starts_with("return "))
        .collect()
}

fn count_occurrences(haystack: &str, needle: &str) -> usize {
    haystack.match_indices(needle).count()
}

fn main_call_order(script: &str) -> Vec<String> {
    let start = script.find("async function bkMain()").expect("bkMain");
    let end = script[start..]
        .find("\nreturn await bkMain();")
        .map(|offset| start + offset)
        .expect("main end");
    script[start..end]
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let rest = line.strip_prefix("results.push(await ")?;
            Some(rest.split('(').next()?.to_string())
        })
        .collect()
}

fn recipe(operations: Vec<Value>) -> codegen::CodegenOutcome {
    let mut records = vec![baseline(1, "start")];
    for (i, op) in operations.into_iter().enumerate() {
        records.push(record(i as u64 + 2, &format!("op{i}"), "main", op));
    }
    generate_with_context(&records, true, None)
}

fn template(name: &str) -> Value {
    json!({"kind":"rig","version":1,"params":{"action":"template","name":name}})
}

fn bone_keys(rig: &str, bone: &str) -> Value {
    json!({"kind":"keyframe","version":1,"params":{"action":"bones","rig":rig,"tracks":[{"bone":bone,"keys":[[1,0],[10,0.43],[20,-0.2]]}]}})
}

#[test]
fn animation_uses_emitted_ids_and_tracks_renamed_and_appended_bones() {
    let id = "baku-kit/rig/v1/ArmRig";
    let result = recipe(vec![
        template("ArmRig"),
        json!({"kind":"rig","version":1,"params":{"action":"template","target":id,"bones":[{"name":"tip.L","parent":"hand.L","head":[1,0,0],"tail":[1,0,1]}]}}),
        json!({"kind":"rig","version":1,"params":{"action":"edit_bones","renames":{"tip.R":"pointer"},"joints":{"tip.R":{"parent":null}},"rest_pose":{"tip.R":{"roll":0.2}}}}),
        bone_keys("ArmRig", "pointer"),
        bone_keys(id, "tip.R"),
        bone_keys("ArmRig", "tip.L"),
    ]);
    let emitted = result.report.emitted;
    assert_eq!(emitted.len(), 4);
    assert!(emitted[0].reads.is_empty());
    assert_eq!(emitted[0].writes, [id]);
    for step in &emitted[1..] {
        assert_eq!(step.reads, [id]);
        assert_eq!(step.writes, [id]);
    }
    assert_eq!(emitted[2].action.as_deref(), Some("edit_bones"));
    assert_eq!(emitted[3].action.as_deref(), Some("bones"));
    assert_eq!(result.report.omitted[0].reason_code, "invalid_params");
    assert_eq!(result.report.omitted[1].blocked_by, ["op4"]);
    let script = result.script.unwrap();
    assert_eq!(script.matches("function bkImplRig(").count(), 1);
    assert_eq!(top_level_return_lines(&script), ["return await bkMain();"]);
}

#[test]
fn mixed_gaze_selectors_block_the_bone_owner() {
    let result = recipe(vec![
        template("A"),
        geometry_operation(geometry_part("focus")),
        json!({"kind":"keyframe","version":1,"params":{"action":"gaze_mouth","rig":"A","gaze":{"bone":"hand.L","target":"BK_Geometry_focus_Root","keys":[[1,[0,0,0]]]}}}),
        bone_keys("A", "hand.L"),
    ]);
    assert_eq!(result.report.omitted[0].reason_code, "invalid_params");
    assert_eq!(result.report.omitted[1].blocked_by, ["op2"]);
}

#[test]
fn omitted_controls_block_their_rig_and_not_an_independent_rig() {
    for action in ["ik_fk", "grip_driver"] {
        let result = recipe(vec![
            template("A"),
            template("B"),
            json!({"kind":"rig","version":1,"params":{"action":action,"rig":"A"}}),
            bone_keys("baku-kit/rig/v1/A", "hand.L"),
            bone_keys("B", "hand.R"),
        ]);
        assert_eq!(result.report.omitted[0].reason_code, "unsupported_action");
        assert_eq!(result.report.omitted[1].reason_code, "dependency_blocked");
        assert_eq!(result.report.omitted[1].blocked_by, ["op2"]);
        assert_eq!(result.report.emitted.last().unwrap().revision, "op4");
    }
}

#[test]
fn animation_requires_an_untainted_creator_even_with_a_valid_name() {
    let edit = json!({"kind":"rig","version":1,"params":{"action":"edit_bones","rig":"A","rest_pose":{"index.L":{"roll":0.7}}}});
    let keys = bone_keys("A", "hand.L");
    let imported = recipe(vec![import_operation("a.glb"), edit.clone(), keys.clone()]);
    assert!(imported.script.is_none());
    for omitted in &imported.report.omitted[1..] {
        assert_eq!(omitted.reason_code, "dependency_blocked");
        assert!(omitted.blocked_by.contains(&"op0".into()));
    }
    for op in [edit.clone(), keys.clone()] {
        let mut gap = record(3, "gap", "main", op);
        gap.gaps.push(json!({"kind":"native"}));
        let result = generate_with_context(
            &[
                baseline(1, "start"),
                record(2, "rig", "main", template("A")),
                gap,
                record(4, "read", "main", keys.clone()),
            ],
            true,
            None,
        );
        assert_eq!(
            result.report.omitted[0].reason_code,
            "unexpected_native_gap"
        );
        assert_eq!(result.report.omitted[1].blocked_by, ["gap"]);
    }
    for kind in ["sync", "script", "pose", "clip", "skin"] {
        let result = recipe(vec![
            template("A"),
            json!({"kind":kind,"version":1}),
            edit.clone(),
            keys.clone(),
        ]);
        for omitted in &result.report.omitted[1..] {
            assert_eq!(omitted.reason_code, "dependency_blocked");
            assert!(omitted.blocked_by.contains(&"op1".into()));
        }
    }
}

#[test]
fn malformed_rig_and_keyframe_params_are_not_reconstructed() {
    for bad in [
        json!({"mirror_axis":"Y"}),
        json!({"name":"bad\nname"}),
        json!({"bones":[]}),
        json!({"bones":[{"name":"x.L","head":[0,0,0],"tail":[1,0,0],"parent":"x.L"}]}),
        json!({"other":1}),
    ] {
        let mut op = template("A");
        op["params"]
            .as_object_mut()
            .unwrap()
            .extend(bad.as_object().unwrap().clone());
        let result = recipe(vec![op, bone_keys("A", "hand.L")]);
        assert!(result.script.is_none(), "{bad}");
        assert_eq!(result.report.omitted[1].reason_code, "dependency_blocked");
    }
    for bad in [
        json!({"keys":[[2,0],[1,0]]}),
        json!({"keys":[[1,"bad"]]}),
        json!({"keys":[[0,1]]}),
        json!({"index":3}),
        json!({"channel":"custom"}),
        json!({"other":1}),
    ] {
        let mut op = bone_keys("A", "hand.L");
        op["params"]["tracks"][0]
            .as_object_mut()
            .unwrap()
            .extend(bad.as_object().unwrap().clone());
        let result = recipe(vec![template("A"), op, bone_keys("A", "hand.R")]);
        assert_eq!(
            result.report.omitted[0].reason_code, "invalid_params",
            "{bad}"
        );
        assert_eq!(result.report.omitted[1].blocked_by, ["op1"]);
        assert!(!result.script.unwrap().contains("function bkImplKeyframe("));
    }
}

fn paint() -> Value {
    json!({"kind":"material","version":1,"params":{"op":"create","part":"baku-kit/geometry/v1/object/door","slot":0,"faces":"all","base_color":"#2d7fb8"}})
}

fn slide() -> Value {
    json!({"kind":"motion","version":1,"params":{"fps":24,"frames":25,"tracks":[{"part":"BK_Geometry_door_Root","kind":"rail","axis":"Y","limits":[0,1],"keys":[[1,0],[25,1]]}]}})
}

#[test]
fn material_omissions_block_only_dependent_parts() {
    let mut unsupported = paint();
    unsupported["params"]["slot"] = json!(1);
    unsupported["params"]["pattern"] = json!({"type":"checker"});
    unsupported["params"]["name"] = json!("NeverPaint");
    let mut update = paint();
    update["params"]["op"] = json!("update");
    let mut independent = paint();
    independent["params"]["part"] = json!("BK_Geometry_other");
    let result = recipe(vec![
        geometry_operation(geometry_part("door")),
        geometry_operation(geometry_part("other")),
        paint(),
        unsupported,
        update,
        slide(),
        independent,
    ]);
    let emitted = &result.report.emitted;
    assert_eq!(emitted.len(), 4);
    assert_eq!(emitted[2].kind, "material");
    assert_eq!(emitted[2].action.as_deref(), Some("create"));
    assert_eq!(emitted[3].writes, ["baku-kit/geometry/v1/object/other"]);
    assert_eq!(emitted[3].reads, emitted[3].writes);
    let omitted = result.report.omitted;
    assert_eq!(omitted.len(), 3);
    assert_eq!(omitted[0].reason_code, "unsupported_material_params");
    for op in &omitted[1..] {
        assert_eq!(op.reason_code, "dependency_blocked");
        assert!(op.blocked_by.contains(&"op3".to_string()));
    }
    let script = result.script.unwrap();
    assert!(!script.contains("NeverPaint"));
    assert_eq!(script.matches("function bkImplMaterial(").count(), 1);
}

#[test]
fn malformed_or_external_materials_never_emit_replacements() {
    for fields in [
        json!({"textures":{"base_color":"/tmp/external.png"}}),
        json!({"pattern":{}}),
        json!({"effects":[]}),
        json!({"preset":"wood"}),
        json!({"unknown":1}),
        json!({"slot":-1}),
        json!({"slot":0.5}),
        json!({"faces":{"by":"region"}}),
        json!({"faces":"none"}),
        json!({"faces":[2,2]}),
        json!({"faces":[]}),
        json!({"faces":{"by":"indices","indices":[0],"extra":true}}),
        json!({"base_color":[1,2,0]}),
        json!({"roughness":-0.1}),
        json!({"ior":3.01}),
        json!({"op":"assign"}),
        json!({"op":"inspect"}),
    ] {
        let mut op = paint();
        op["params"]["name"] = json!("NeverPaint");
        op["params"]
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let result = recipe(vec![geometry_operation(geometry_part("door")), op]);
        assert_eq!(result.report.status, "partial", "{fields}");
        assert!(!result.report.complete);
        let script = result.script.unwrap();
        assert!(!script.contains("NeverPaint") && !script.contains("bkImplMaterial"));
    }
}

#[test]
fn motion_blocks_rebinding_and_static_descendant_edits_but_not_other_parts() {
    let mut clip = slide();
    clip["params"]["tracks"].as_array_mut().unwrap().push(json!({"part":"baku-kit/geometry/v1/root/panel","followers":["BK_Geometry_knob_Root"],"axis":"Z","kind":"hinge","pivot":[1,0,0],"limits":[0,180],"keys":[[1,0],[25,90]]}));
    let mut ops: Vec<_> = ["door", "panel", "knob", "stand"]
        .map(|name| geometry_operation(geometry_part(name)))
        .into();
    ops.extend([clip, slide()]);
    for part in ["panel", "knob", "stand"] {
        ops.push(edit_operation(json!({"action":"transform","target":format!("baku-kit/geometry/v1/object/{part}"),"translate":[0.12,0,0]})));
    }
    let result = recipe(ops);
    assert_eq!(result.report.emitted[4].kind, "motion");
    assert_eq!(result.report.emitted[5].revision, "op8");
    assert_eq!(result.report.omitted.len(), 3);
    for op in result.report.omitted {
        assert_eq!(op.reason_code, "dependency_blocked");
        assert_eq!(op.blocked_by, ["op4"]);
    }
}

#[test]
fn motion_rejects_invalid_tracks_and_duplicate_aliases() {
    for fields in [
        json!({"pivot":[0,0,0]}),
        json!({"kind":"hinge"}),
        json!({"kind":"hinge","pivot":[0,0,0],"limits":[0,181]}),
        json!({"axis":"Q"}),
        json!({"keys":[[1,0],[1,1]]}),
        json!({"keys":[[1,0],[26,1]]}),
        json!({"keys":[[1,0],[25,1.1]]}),
        json!({"interpolation":"CUSTOM"}),
        json!({"extra":1}),
        json!({"followers":["baku-kit/geometry/v1/root/door"]}),
    ] {
        let mut op = slide();
        op["params"]["tracks"][0]
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let result = recipe(vec![geometry_operation(geometry_part("door")), op]);
        assert_eq!(
            result.report.omitted[0].reason_code, "invalid_params",
            "{fields}"
        );
        assert!(!result.script.unwrap().contains("bkImplMotion"));
    }
}

#[test]
fn material_and_motion_respect_versions_native_gaps_and_unknown_writes() {
    for op in [paint(), slide()] {
        let creator = geometry_operation(geometry_part("door"));
        let mut future = op.clone();
        future["version"] = json!(2);
        let result = recipe(vec![creator.clone(), future]);
        assert_eq!(result.report.omitted[0].reason_code, "unsupported_version");
        assert_eq!(result.report.status, "partial");
        let mut gap = record(3, "gap", "main", op.clone());
        gap.gaps.push(json!({"kind":"native"}));
        let result = generate_with_context(
            &[
                baseline(1, "start"),
                record(2, "creator", "main", creator.clone()),
                gap,
                record(4, "read", "main", op.clone()),
            ],
            true,
            None,
        );
        assert_eq!(
            result.report.omitted[0].reason_code,
            "unexpected_native_gap"
        );
        assert_eq!(result.report.omitted[1].blocked_by, ["gap"]);
        for unknown in [
            json!({"kind":"sync"}),
            json!({"kind":"script"}),
            json!({"kind":"parts"}),
            json!({"kind":"pattern"}),
            edit_operation(json!({"action":"bend","target":"baku-kit/geometry/v1/object/door"})),
        ] {
            let result = recipe(vec![creator.clone(), unknown, op.clone()]);
            assert_eq!(result.report.omitted[1].reason_code, "dependency_blocked");
            assert_eq!(result.report.omitted[1].blocked_by, ["op1"]);
        }
        let result = recipe(vec![import_operation("door.glb"), op]);
        assert!(result.script.is_none());
        assert_eq!(result.report.omitted[1].blocked_by, ["op0"]);
    }
}

#[test]
fn smoke_vase_generates_complete_script() {
    let records = vec![
        baseline(1, "rev-000001"),
        record(2, "rev-000002", "main", vase_operation()),
    ];
    let outcome = generate_with_context(&records, true, None);
    assert_eq!(outcome.report.status, "complete");
    assert!(outcome.report.complete);
    assert!(outcome.report.omitted.is_empty());
    let script = outcome.script.expect("script");
    assert!(script.contains("function bkGeometrySpec_0001()"));
    assert!(script.contains("function bkBuildVase_0001(plan)"));
    assert!(script.contains("bkImplGeometry.preflight([spec_0001])"));
    assert!(script.contains("return await bkMain();"));
    assert!(script.contains("Direct native Psychoscript execution bypasses Baku Kit history"));
    assert!(script.contains("`bk run` records the run in the current live session"));
    assert!(script.contains("`recorded:false`, native gap"));
    assert!(script.contains("fresh session for reconstruction"));
    assert!(!script.contains("does not create Baku Kit history records"));
    assert!(script.contains("// bk-codegen-unit-contract: "));
    assert!(script.contains("\"vase_segments\":\"unitless\""));
    assert_eq!(
        top_level_return_lines(&script),
        vec!["return await bkMain();"]
    );
    assert_eq!(
        count_occurrences(&script, "function bkRunGeometry(rawParams)"),
        1
    );
    assert_eq!(count_occurrences(&script, "const bkImplGeometry"), 1);
    assert_eq!(
        count_occurrences(&script, "return bkRunGeometry(params);"),
        0
    );
    assert!(!script.contains("function bkBuild(rawParams)"));
    assert!(!script.contains("async function run()"));
    assert_eq!(outcome.report.branch.as_deref(), Some("main"));
    assert_eq!(outcome.report.tip_branch.as_deref(), Some("main"));
    assert_eq!(outcome.report.tip.as_deref(), Some("rev-000002"));
    let names: Vec<&str> = outcome
        .report
        .parameters
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(
        names,
        vec![
            "vase_label",
            "vase_profile",
            "vase_closed",
            "vase_segments",
            "vase_location"
        ]
    );
    let profile = outcome
        .report
        .parameters
        .iter()
        .find(|p| p.name == "vase_profile")
        .unwrap();
    assert_eq!(profile.kind, "profile");
    assert_eq!(profile.operation, "geometry/revolve");
    let segments = outcome
        .report
        .parameters
        .iter()
        .find(|p| p.name == "vase_segments")
        .unwrap();
    assert_eq!(segments.min, Some(3.0));
    assert_eq!(segments.max, Some(256.0));
    assert_eq!(segments.default, json!(64));
}

#[test]
fn mixed_history_groups_parts_keeps_order_and_embeds_each_implementation_once() {
    let cushion = "baku-kit/chair/v1/object/seat.cushion";
    let records = vec![
        baseline(1, "rev-000001"),
        record(2, "rev-000002", "main", chair_operation(0.44)),
        record(3, "rev-000003", "main", backrest_operation(24.0)),
        record(
            4,
            "rev-000004",
            "main",
            edit_operation(
                json!({"action": "transform", "target": cushion, "translate": [0, 0, 0.02]}),
            ),
        ),
        record(5, "rev-000005", "main", vase_operation()),
        record(
            6,
            "rev-000006",
            "main",
            label_operation(json!({"BK_Geometry_vase": "Vessel", cushion: "Cushion"})),
        ),
    ];
    let outcome = generate_with_context(&records, true, None);
    assert_eq!(outcome.report.status, "complete", "{:?}", outcome.report);
    assert!(outcome.report.complete);
    assert!(outcome.report.omitted.is_empty());
    assert_eq!(outcome.report.emitted.len(), 5);
    let functions: Vec<&str> = outcome
        .report
        .emitted
        .iter()
        .map(|entry| entry.function.as_str())
        .collect();
    let unique: std::collections::BTreeSet<_> = functions.iter().copied().collect();
    assert_eq!(
        unique.len(),
        functions.len(),
        "function names must be unique"
    );
    for function in &functions {
        assert!(script_contains_fn(
            outcome.script.as_deref().unwrap(),
            function
        ));
    }
    let script = outcome.script.clone().unwrap();
    assert!(script.contains("// --- Chair (baku-kit/chair/v1/object/root) ---"));
    assert!(script.contains("// --- Chair backrest (baku-kit/chair/v1/object/backrest.pivot) ---"));
    assert!(script.contains("// --- Chair seat (baku-kit/chair/v1/object/seat.cushion) ---"));
    assert!(script.contains("// --- Part: vase (baku-kit/geometry/v1/object/vase) ---"));
    assert!(script.contains("// --- Part labels ---"));
    assert_eq!(count_occurrences(&script, "function bkBuild(rawParams)"), 1);
    assert_eq!(count_occurrences(&script, "function bkEdit(rawParams)"), 1);
    assert_eq!(
        count_occurrences(&script, "function bkRunGeometry(rawParams)"),
        1
    );
    assert_eq!(count_occurrences(&script, "async function run()"), 1);
    assert_eq!(count_occurrences(&script, "const bkImplChair"), 1);
    assert_eq!(count_occurrences(&script, "const bkImplBackrest"), 1);
    assert_eq!(count_occurrences(&script, "const bkImplGeometry"), 1);
    assert_eq!(count_occurrences(&script, "const bkImplEdit"), 1);
    assert_eq!(count_occurrences(&script, "return bkBuild(params);"), 0);
    assert_eq!(count_occurrences(&script, "return bkEdit(params);"), 0);
    assert_eq!(
        count_occurrences(&script, "return bkRunGeometry(params);"),
        0
    );
    assert_eq!(count_occurrences(&script, "\nreturn await run();\n"), 0);
    assert_eq!(
        top_level_return_lines(&script),
        vec!["return await bkMain();"]
    );
    let order = main_call_order(&script);
    let expected: Vec<String> = outcome
        .report
        .emitted
        .iter()
        .map(|entry| entry.function.clone())
        .collect();
    assert_eq!(order, expected, "calls must follow recorded history order");
    assert_eq!(order[0], "bkBuildChair_0001");
    assert_eq!(order[1], "bkSetChairBackrest_0002");
    assert_eq!(order[2], "bkEditSeatCushion_0003");
    assert_eq!(order[3], "bkBuildVase_0004");
    assert_eq!(order[4], "bkLabelLabels_0005");
    let parameters: Vec<&str> = outcome
        .report
        .parameters
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    assert!(parameters.contains(&"backrest_angle"));
    assert!(parameters.contains(&"backrest_angle_2"));
    assert!(script.contains("backrest_angle: 12"));
    assert!(script.contains("backrest_angle_2: 24"));
    let label_step = outcome
        .report
        .emitted
        .iter()
        .find(|entry| entry.kind == "label")
        .unwrap();
    assert_eq!(label_step.reads.len(), 2);
    assert!(label_step
        .reads
        .contains(&"baku-kit/geometry/v1/object/vase".to_string()));
    assert!(label_step
        .reads
        .contains(&"baku-kit/chair/v1/object/seat.cushion".to_string()));
}

fn script_contains_fn(script: &str, function: &str) -> bool {
    script.contains(&format!("function {function}("))
        || script.contains(&format!("async function {function}("))
}

#[test]
fn boolean_then_move_operand_preserves_chronological_call_order() {
    let plate = "baku-kit/geometry/v1/object/plate";
    let cutter = "baku-kit/geometry/v1/object/cutter";
    let records = vec![
        baseline(1, "rev-000001"),
        record(
            2,
            "rev-000002",
            "main",
            geometry_operation(geometry_part("plate")),
        ),
        record(
            3,
            "rev-000003",
            "main",
            geometry_operation(geometry_part("cutter")),
        ),
        record(
            4,
            "rev-000004",
            "main",
            edit_operation(json!({
                "action": "boolean",
                "target": plate,
                "operand": cutter,
                "operation": "difference"
            })),
        ),
        record(
            5,
            "rev-000005",
            "main",
            edit_operation(json!({
                "action": "transform",
                "target": cutter,
                "translate": [0.2, 0, 0]
            })),
        ),
    ];
    let outcome = generate_with_context(&records, true, None);
    assert_eq!(outcome.report.status, "complete", "{:?}", outcome.report);
    let emitted = &outcome.report.emitted;
    assert_eq!(emitted[2].kind, "edit");
    assert_eq!(emitted[2].action.as_deref(), Some("boolean"));
    assert_eq!(
        emitted[2].reads,
        vec![
            "baku-kit/geometry/v1/object/cutter".to_string(),
            "baku-kit/geometry/v1/object/plate".to_string()
        ]
    );
    assert_eq!(emitted[2].writes, vec![plate.to_string()]);
    let script = outcome.script.unwrap();
    let order = main_call_order(&script);
    assert_eq!(order.len(), 4);
    assert!(order[2].starts_with("bkEditPlate_"));
    assert!(order[3].starts_with("bkEditCutter_"));
    assert!(
        script.find("function bkEditPlate_0003").unwrap()
            < script.find("function bkEditCutter_0004").unwrap()
    );
    assert_eq!(
        count_occurrences(&script, "function bkRunGeometry(rawParams)"),
        1
    );
}

#[test]
fn unknown_edit_or_sync_blocks_dependents_but_allows_independent_new_parts() {
    let cushion = "baku-kit/chair/v1/object/seat.cushion";
    let vase_id = "baku-kit/geometry/v1/object/vase";
    let records = vec![
        baseline(1, "rev-000001"),
        record(2, "rev-000002", "main", chair_operation(0.44)),
        record(
            3,
            "rev-000003",
            "main",
            edit_operation(
                json!({"action": "transform", "target": cushion, "translate": [0, 0, 0.02]}),
            ),
        ),
        sync_record(4, "rev-000004"),
        record(
            5,
            "rev-000005",
            "main",
            edit_operation(
                json!({"action": "transform", "target": cushion, "translate": [0, 0, 0.05]}),
            ),
        ),
        record(6, "rev-000006", "main", vase_operation()),
        record(
            7,
            "rev-000007",
            "main",
            edit_operation(
                json!({"action": "transform", "target": vase_id, "translate": [0, 0, 0.1]}),
            ),
        ),
        record(
            8,
            "rev-000008",
            "main",
            json!({"kind": "sculpt", "version": 1, "params": {"target": vase_id}}),
        ),
        record(
            9,
            "rev-000009",
            "main",
            edit_operation(
                json!({"action": "transform", "target": vase_id, "translate": [0, 0, 0.02]}),
            ),
        ),
        record(
            10,
            "rev-000010",
            "main",
            geometry_operation(geometry_part("fresh")),
        ),
        record(
            11,
            "rev-000011",
            "main",
            edit_operation(
                json!({"action": "transform", "target": "baku-kit/geometry/v1/object/fresh", "translate": [0, 0, 0.03]}),
            ),
        ),
    ];
    let outcome = generate_with_context(&records, true, None);
    assert_eq!(outcome.report.status, "partial");
    assert!(!outcome.report.complete);
    let emitted_functions: Vec<&str> = outcome
        .report
        .emitted
        .iter()
        .map(|entry| entry.function.as_str())
        .collect();
    assert!(outcome
        .report
        .emitted
        .iter()
        .any(|entry| entry.revision == "rev-000002"));
    assert!(outcome
        .report
        .emitted
        .iter()
        .any(|entry| entry.revision == "rev-000003"));
    assert!(outcome
        .report
        .emitted
        .iter()
        .any(|entry| entry.revision == "rev-000006"));
    assert!(outcome
        .report
        .emitted
        .iter()
        .any(|entry| entry.revision == "rev-000007"));
    assert!(outcome
        .report
        .emitted
        .iter()
        .any(|entry| entry.revision == "rev-000010"));
    assert!(outcome
        .report
        .emitted
        .iter()
        .any(|entry| entry.revision == "rev-000011"));
    for blocked in ["rev-000005", "rev-000009"] {
        assert!(
            !outcome
                .report
                .emitted
                .iter()
                .any(|entry| entry.revision == blocked),
            "{blocked} should be blocked"
        );
        let omitted = outcome
            .report
            .omitted
            .iter()
            .find(|entry| entry.revision == blocked)
            .unwrap_or_else(|| panic!("{blocked} should be omitted"));
        assert_eq!(omitted.reason_code, "dependency_blocked", "{omitted:?}");
        assert!(!omitted.blocked_by.is_empty());
        assert!(
            omitted.parts.contains(&cushion.to_string())
                || omitted.parts.contains(&vase_id.to_string())
        );
    }
    assert!(!outcome
        .report
        .emitted
        .iter()
        .any(|entry| entry.revision == "rev-000008"));
    let sync = outcome
        .report
        .omitted
        .iter()
        .find(|entry| entry.revision == "rev-000004")
        .unwrap();
    assert_eq!(sync.reason_code, "unsupported_native_sync");
    let sculpt = outcome
        .report
        .omitted
        .iter()
        .find(|entry| entry.revision == "rev-000008")
        .unwrap();
    assert_eq!(sculpt.reason_code, "unsupported_kind");
    assert_eq!(sculpt.parts, vec![vase_id.to_string()]);
    let blocked_5 = outcome
        .report
        .omitted
        .iter()
        .find(|entry| entry.revision == "rev-000005")
        .unwrap();
    assert!(blocked_5.blocked_by.contains(&"rev-000004".to_string()));
    let script = outcome.script.unwrap();
    for function in emitted_functions {
        assert!(script_contains_fn(&script, function));
    }
    assert_eq!(main_call_order(&script).len(), 6);
}

#[test]
fn closed_boundary_import_only_emits_no_script_and_dependent_edits_are_omitted() {
    let records = vec![
        baseline(1, "rev-000001"),
        record(2, "rev-000002", "main", import_operation("model.glb")),
    ];
    let outcome = generate_with_context(&records, true, None);
    assert!(outcome.script.is_none());
    assert_eq!(outcome.report.status, "nothing");
    assert!(!outcome.report.complete);
    assert!(outcome.report.emitted.is_empty());
    assert_eq!(outcome.report.omitted.len(), 1);
    assert_eq!(outcome.report.omitted[0].reason_code, "external_import");
    assert!(outcome.report.parameters.is_empty());

    let mixed = vec![
        baseline(1, "rev-000001"),
        record(2, "rev-000002", "main", import_operation("model.glb")),
        record(
            3,
            "rev-000003",
            "main",
            edit_operation(
                json!({"action": "transform", "target": "imported-part", "translate": [0, 0, 1]}),
            ),
        ),
    ];
    let outcome = generate_with_context(&mixed, true, None);
    assert!(outcome.script.is_none());
    assert_eq!(outcome.report.status, "nothing");
    let edit = outcome
        .report
        .omitted
        .iter()
        .find(|entry| entry.revision == "rev-000003")
        .unwrap();
    assert_eq!(edit.reason_code, "dependency_blocked");
    assert_eq!(edit.parts, vec!["imported-part".to_string()]);
    assert!(edit.blocked_by.contains(&"rev-000002".to_string()));

    let independent = vec![
        baseline(1, "rev-000001"),
        record(2, "rev-000002", "main", import_operation("model.glb")),
        record(3, "rev-000003", "main", chair_operation(0.44)),
        record(
            4,
            "rev-000004",
            "main",
            edit_operation(
                json!({"action": "transform", "target": "baku-kit/chair/v1/object/seat.cushion", "translate": [0, 0, 0.01]}),
            ),
        ),
    ];
    let outcome = generate_with_context(&independent, true, None);
    assert_eq!(outcome.report.status, "partial");
    assert!(!outcome.report.complete);
    assert_eq!(outcome.report.emitted.len(), 2);
    let script = outcome.script.unwrap();
    assert!(script_contains_fn(&script, "bkBuildChair_0001"));
    assert!(script_contains_fn(&script, "bkEditSeatCushion_0002"));
}

#[test]
fn empty_baseline_and_old_records_never_claim_complete() {
    let empty_records: Vec<RevisionRecord> = vec![];
    let outcome = generate_with_context(&empty_records, true, None);
    assert!(outcome.script.is_none());
    assert_eq!(outcome.report.status, "nothing");
    assert!(!outcome.report.complete);
    assert!(outcome.report.start.proven_empty);
    assert!(outcome.report.omitted.is_empty());

    let only_baseline = vec![baseline(1, "rev-000001")];
    let outcome = generate_with_context(&only_baseline, true, None);
    assert!(outcome.script.is_none());
    assert_eq!(outcome.report.status, "nothing");
    assert!(!outcome.report.complete);
    assert_eq!(outcome.report.start.revision.as_deref(), Some("rev-000001"));
    assert!(outcome.report.omitted.is_empty());
    assert!(!outcome.report.warnings.is_empty());

    let old = vec![
        baseline(1, "rev-000001"),
        record(2, "rev-000002", "main", vase_operation()),
    ];
    let outcome = generate_with_context(&old, false, None);
    assert_eq!(outcome.report.status, "partial");
    assert!(!outcome.report.complete);
    assert!(!outcome.report.start.proven_empty);
    assert_eq!(outcome.report.start.revision.as_deref(), Some("rev-000001"));
    assert_eq!(outcome.report.omitted.len(), 1);
    assert_eq!(outcome.report.omitted[0].revision, "rev-000001");
    assert_eq!(outcome.report.omitted[0].reason_code, "unproven_start");
    assert_eq!(outcome.report.emitted.len(), 1);
    assert!(outcome.script.is_some());
    assert!(outcome
        .report
        .warnings
        .iter()
        .any(|warning| warning.contains("not a proven empty scene")));

    let no_baseline = vec![record(1, "rev-000001", "main", vase_operation())];
    let outcome = generate_with_context(&no_baseline, false, None);
    assert_eq!(outcome.report.status, "partial");
    assert!(!outcome.report.complete);
    assert!(outcome.report.omitted.is_empty());
    assert!(outcome.script.is_some());

    let branch_records = vec![
        baseline(1, "rev-000001"),
        record(2, "rev-000002", "feature", vase_operation()),
    ];
    let outcome = generate_with_context(&branch_records, true, Some("main"));
    assert_eq!(outcome.report.branch.as_deref(), Some("main"));
    assert_eq!(outcome.report.tip_branch.as_deref(), Some("feature"));
    let script = outcome.script.unwrap();
    assert!(script.contains("// Selected branch: main"));
    assert!(script.contains("// Tip: rev-000002 (tip branch: feature)"));
}

#[test]
fn geometry_all_operations_and_name_conflicts_are_handled() {
    let loft = json!({
        "op": "loft",
        "part": "neck",
        "sections": [
            [[-0.03,-0.02,0],[0.03,-0.02,0],[0.03,0.02,0],[-0.03,0.02,0]],
            [[-0.05,-0.03,0.1],[0.05,-0.03,0.1],[0.05,0.03,0.1],[-0.05,0.03,0.1]]
        ]
    });
    let sweep = json!({
        "op": "sweep",
        "part": "rail",
        "profile": [[-0.01,-0.01],[0.01,-0.01],[0.01,0.01],[-0.01,0.01]],
        "path": [[0,0,0],[0,0,0.2]]
    });
    let records = vec![
        baseline(1, "rev-000001"),
        record(2, "rev-000002", "main", vase_operation()),
        record(
            3,
            "rev-000003",
            "main",
            geometry_operation(
                json!({"op":"rounded_box","part":"body","size":[0.4,0.3,0.2],"radius":0.03,"segments":8}),
            ),
        ),
        record(
            4,
            "rev-000004",
            "main",
            geometry_operation(
                json!({"op":"extrude","part":"bracket","profile":[[0,0],[0.1,0],[0.1,0.03],[0.03,0.03],[0.03,0.1],[0,0.1]],"height":0.05}),
            ),
        ),
        record(5, "rev-000005", "main", geometry_operation(sweep)),
        record(6, "rev-000006", "main", geometry_operation(loft)),
        record(
            7,
            "rev-000007",
            "main",
            geometry_operation(
                json!({"op":"curve_mesh","part":"cable","curves":[[[0,0,0],[0,0,0.2]]],"radius":0.005,"sides":8}),
            ),
        ),
    ];
    let outcome = generate_with_context(&records, true, None);
    assert_eq!(outcome.report.status, "complete", "{:?}", outcome.report);
    assert_eq!(outcome.report.emitted.len(), 6);
    let script = outcome.script.unwrap();
    for marker in [
        "\"revolve\"",
        "\"rounded_box\"",
        "\"extrude\"",
        "\"sweep\"",
        "\"loft\"",
        "\"curve_mesh\"",
    ] {
        assert!(script.contains(marker), "missing geometry op {marker}");
    }
    assert_eq!(
        count_occurrences(&script, "function bkRunGeometry(rawParams)"),
        1
    );
    assert_eq!(
        count_occurrences(&script, "function bkPreflightGeometry(plansRaw)"),
        1
    );
    assert_eq!(
        top_level_return_lines(&script),
        vec!["return await bkMain();"]
    );
    let names: Vec<&str> = outcome
        .report
        .parameters
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    for expected in [
        "vase_profile",
        "body_size",
        "bracket_height",
        "rail_path",
        "neck_sections",
        "cable_curves",
    ] {
        assert!(
            names.contains(&expected),
            "missing parameter {expected} in {names:?}"
        );
    }
    assert!(script.contains("bkImplGeometry.preflight([spec_0001, spec_0002, spec_0003, spec_0004, spec_0005, spec_0006])"));

    let conflict = vec![
        baseline(1, "rev-000001"),
        record(
            2,
            "rev-000002",
            "main",
            geometry_operation(
                json!({"op":"revolve","part":"vase","profile":[[0,0],[0.05,0],[0.05,0.2],[0,0.2]],"segments":16}),
            ),
        ),
        record(
            3,
            "rev-000003",
            "main",
            geometry_operation(
                json!({"op":"revolve","part":"vase_Root","profile":[[0,0],[0.04,0],[0.04,0.1],[0,0.1]],"segments":16}),
            ),
        ),
    ];
    let outcome = generate_with_context(&conflict, true, None);
    assert_eq!(outcome.report.status, "partial");
    assert_eq!(outcome.report.emitted.len(), 1);
    assert_eq!(outcome.report.omitted.len(), 1);
    assert_eq!(outcome.report.omitted[0].revision, "rev-000003");
    assert_eq!(outcome.report.omitted[0].reason_code, "write_conflict");
    assert!(outcome.report.omitted[0]
        .parts
        .iter()
        .any(|part| part.contains("BK_Geometry_vase_Root")));
}

#[test]
fn unsupported_versions_operations_actions_and_targets_are_conservative() {
    let records = vec![
        baseline(1, "rev-000001"),
        record(2, "rev-000002", "main", geometry_operation(vase_params())),
        record(
            3,
            "rev-000003",
            "main",
            json!({"kind":"geometry","version":2,"params":vase_params()}),
        ),
        record(
            4,
            "rev-000004",
            "main",
            json!({"kind":"geometry","version":1,"params":{"op":"lathe","part":"x"}}),
        ),
        record(
            5,
            "rev-000005",
            "main",
            json!({"kind":"edit","version":1,"params":{"action":"subdivide","target":"baku-kit/geometry/v1/object/vase"}}),
        ),
        record(
            6,
            "rev-000006",
            "main",
            json!({"kind":"backrest","version":1,"params":{"backrest_angle":45}}),
        ),
        record(
            7,
            "rev-000007",
            "main",
            json!({"kind":"chair","version":1,"params":{"seat_width":9}}),
        ),
        record(
            8,
            "rev-000008",
            "main",
            json!({"kind":"edit","version":1,"params":{"action":"transform","target":"baku-kit/geometry/v1/object/vase","translate":[0,0,1]}}),
        ),
    ];
    let outcome = generate_with_context(&records, true, None);
    assert_eq!(outcome.report.status, "partial");
    assert!(!outcome.report.complete);
    let codes: Vec<&str> = outcome
        .report
        .omitted
        .iter()
        .map(|entry| entry.reason_code.as_str())
        .collect();
    assert_eq!(
        codes,
        vec![
            "unsupported_version",
            "unsupported_operation",
            "unsupported_action",
            "invalid_params",
            "invalid_params",
            "dependency_blocked"
        ]
    );
    assert_eq!(outcome.report.emitted.len(), 1);
}

#[test]
fn label_and_edit_edge_cases_are_reported() {
    let root = "baku-kit/chair/v1/object/root";
    let cushion = "baku-kit/chair/v1/object/seat.cushion";
    let records = vec![
        baseline(1, "rev-000001"),
        record(2, "rev-000002", "main", chair_operation(0.44)),
        record(
            3,
            "rev-000003",
            "main",
            edit_operation(json!({"action":"transform","target":root,"translate":[0,0,1]})),
        ),
        record(
            4,
            "rev-000004",
            "main",
            label_operation(json!({"missing-part":"X"})),
        ),
        record(
            5,
            "rev-000005",
            "main",
            label_operation(json!({"BK_Chair_Seat_Cushion":"Seat", cushion:"Seat"})),
        ),
        record(
            6,
            "rev-000006",
            "main",
            label_operation(json!({"BK_Chair_Seat_Cushion":"A", cushion:"B"})),
        ),
    ];
    let outcome = generate_with_context(&records, true, None);
    assert_eq!(outcome.report.status, "partial");
    let invalid_target = outcome
        .report
        .omitted
        .iter()
        .find(|entry| entry.revision == "rev-000003")
        .unwrap();
    assert_eq!(invalid_target.reason_code, "invalid_target");
    let unresolved = outcome
        .report
        .omitted
        .iter()
        .find(|entry| entry.revision == "rev-000004")
        .unwrap();
    assert_eq!(unresolved.reason_code, "unresolved_label_target");
    let ambiguous = outcome
        .report
        .omitted
        .iter()
        .find(|entry| entry.revision == "rev-000006")
        .unwrap();
    assert_eq!(ambiguous.reason_code, "ambiguous_label_target");
    assert!(outcome
        .report
        .emitted
        .iter()
        .any(|entry| entry.revision == "rev-000005"));
    let script = outcome.script.unwrap();
    assert!(script.contains("bkLabelSeatCushion_0002"));
}

#[test]
fn parse_overrides_handles_units_json_and_errors() {
    let map = parse_overrides(&[
        "seat_width=50cm".to_string(),
        "depth=400mm".to_string(),
        "height=1.2m".to_string(),
        "backrest_angle=24deg".to_string(),
        "segments=48".to_string(),
        "smooth=true".to_string(),
        "size=[0.4,0.3,0.2]".to_string(),
        "material=metal".to_string(),
        "label=My Vase".to_string(),
        "negative=-0.5".to_string(),
        "zero=-0cm".to_string(),
    ])
    .unwrap();
    assert_eq!(map["seat_width"], json!(0.5));
    assert_eq!(map["depth"], json!(0.4));
    assert_eq!(map["height"], json!(1.2));
    assert_eq!(map["backrest_angle"], json!(24));
    assert_eq!(map["segments"], json!(48));
    assert_eq!(map["smooth"], json!(true));
    assert_eq!(map["size"], json!([0.4, 0.3, 0.2]));
    assert_eq!(map["material"], json!("metal"));
    assert_eq!(map["label"], json!("My Vase"));
    assert_eq!(map["negative"], json!(-0.5));
    assert_eq!(map["zero"], json!(0));

    for bad in [
        vec!["missing-equals".to_string()],
        vec!["=1".to_string()],
        vec!["width=5furlong".to_string()],
        vec!["width=1".to_string(), "width=2".to_string()],
        vec!["width=1e999".to_string()],
    ] {
        let error = parse_overrides(&bad).unwrap_err();
        assert_eq!(error.code, "INVALID_OVERRIDE", "{bad:?}");
    }
}

#[test]
fn write_script_protects_existing_files_and_creates_nested_directories() {
    let temp = TempDir::new();
    let nested = temp.path().join("a/b/chair.js");
    write_script(&nested, "first", false).unwrap();
    assert_eq!(fs::read_to_string(&nested).unwrap(), "first");
    let error = write_script(&nested, "second", false).unwrap_err();
    assert_eq!(error.code, "OUTPUT_EXISTS");
    assert_eq!(fs::read_to_string(&nested).unwrap(), "first");
    write_script(&nested, "second", true).unwrap();
    assert_eq!(fs::read_to_string(&nested).unwrap(), "second");
    let dir_error = write_script(temp.path(), "x", true).unwrap_err();
    assert_eq!(dir_error.code, "INVALID_PATH");
    let leftovers: Vec<_> = fs::read_dir(nested.parent().unwrap())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
        .collect();
    assert!(leftovers.is_empty());
}

#[test]
fn label_name_lookup_is_omitted_after_import_but_exact_ids_remain() {
    let records = vec![
        baseline(1, "rev-000001"),
        record(2, "rev-000002", "main", vase_operation()),
        record(3, "rev-000003", "main", import_operation("alien.glb")),
        record(
            4,
            "rev-000004",
            "main",
            label_operation(json!({"BK_Geometry_vase": "Only alien"})),
        ),
        record(
            5,
            "rev-000005",
            "main",
            geometry_operation(geometry_part("cup")),
        ),
        record(
            6,
            "rev-000006",
            "main",
            label_operation(json!({
                "baku-kit/geometry/v1/object/vase": "Exact Vase 1",
                "BK_Geometry_cup": "Name Cup"
            })),
        ),
        record(
            7,
            "rev-000007",
            "main",
            label_operation(json!({
                "baku-kit/geometry/v1/object/vase": "Exact Vase 2",
                "baku-kit/geometry/v1/object/cup": "Exact Cup"
            })),
        ),
    ];
    let outcome = generate_with_context(&records, true, None);
    assert_eq!(outcome.report.status, "partial");
    assert!(!outcome.report.complete);
    let omitted = |revision: &str| {
        outcome
            .report
            .omitted
            .iter()
            .find(|entry| entry.revision == revision)
            .unwrap_or_else(|| panic!("missing omitted {revision}: {:?}", outcome.report))
    };
    assert_eq!(omitted("rev-000003").reason_code, "external_import");
    let name_only = omitted("rev-000004");
    assert_eq!(name_only.reason_code, "untrusted_label_name");
    assert_eq!(name_only.blocked_by, vec!["rev-000003".to_string()]);
    assert_eq!(name_only.parts, vec!["BK_Geometry_vase".to_string()]);
    let mixed = omitted("rev-000006");
    assert_eq!(mixed.reason_code, "untrusted_label_name");
    assert_eq!(mixed.blocked_by, vec!["rev-000003".to_string()]);
    assert_eq!(mixed.parts, vec!["BK_Geometry_cup".to_string()]);
    let emitted: Vec<&str> = outcome
        .report
        .emitted
        .iter()
        .map(|entry| entry.revision.as_str())
        .collect();
    assert_eq!(emitted, vec!["rev-000002", "rev-000005", "rev-000007"]);
    let script = outcome.script.unwrap();
    assert!(!script.contains("Only alien"));
    assert!(!script.contains("Exact Vase 1"));
    assert!(!script.contains("Name Cup"));
    assert!(script.contains("Exact Vase 2"));
    assert!(script.contains("Exact Cup"));
}

#[test]
fn label_name_lookup_blocks_after_untrusted_start_or_unknown_write() {
    let exact_vase = "baku-kit/geometry/v1/object/vase";
    let untrusted_start = vec![
        baseline(1, "rev-000001"),
        record(2, "rev-000002", "main", vase_operation()),
        record(
            3,
            "rev-000003",
            "main",
            label_operation(json!({"BK_Geometry_vase": "By name old"})),
        ),
        record(
            4,
            "rev-000004",
            "main",
            label_operation(json!({exact_vase: "By exact old"})),
        ),
    ];
    let outcome = generate_with_context(&untrusted_start, false, None);
    assert_eq!(outcome.report.status, "partial");
    let by_name = outcome
        .report
        .omitted
        .iter()
        .find(|entry| entry.revision == "rev-000003")
        .unwrap();
    assert_eq!(by_name.reason_code, "untrusted_label_name");
    assert!(by_name.blocked_by.contains(&"history start".to_string()));
    assert!(by_name.blocked_by.contains(&"rev-000001".to_string()));
    assert_eq!(by_name.parts, vec!["BK_Geometry_vase".to_string()]);
    assert!(outcome
        .report
        .emitted
        .iter()
        .any(|entry| entry.revision == "rev-000004"));
    let script = outcome.script.unwrap();
    assert!(!script.contains("By name old"));
    assert!(script.contains("By exact old"));

    let unknown_write = vec![
        baseline(1, "rev-000001"),
        record(2, "rev-000002", "main", vase_operation()),
        sync_record(3, "rev-000003"),
        record(
            4,
            "rev-000004",
            "main",
            geometry_operation(geometry_part("cup")),
        ),
        record(
            5,
            "rev-000005",
            "main",
            label_operation(json!({"BK_Geometry_cup": "Name after sync"})),
        ),
        record(
            6,
            "rev-000006",
            "main",
            label_operation(json!({
                "baku-kit/geometry/v1/object/cup": "Exact after sync"
            })),
        ),
    ];
    let outcome = generate_with_context(&unknown_write, true, None);
    assert_eq!(outcome.report.status, "partial");
    let by_name = outcome
        .report
        .omitted
        .iter()
        .find(|entry| entry.revision == "rev-000005")
        .unwrap();
    assert_eq!(by_name.reason_code, "untrusted_label_name");
    assert_eq!(by_name.blocked_by, vec!["rev-000003".to_string()]);
    assert_eq!(by_name.parts, vec!["BK_Geometry_cup".to_string()]);
    assert!(outcome
        .report
        .emitted
        .iter()
        .any(|entry| entry.revision == "rev-000006"));
    let script = outcome.script.unwrap();
    assert!(!script.contains("Name after sync"));
    assert!(script.contains("Exact after sync"));
}

#[test]
fn non_root_native_gap_precedes_whitelist_and_taints_dependent_parts() {
    let mut gap_a = record(
        2,
        "rev-000002",
        "main",
        geometry_operation(geometry_part("a")),
    );
    gap_a.gaps = vec![json!({"kind": "native", "detail": "unknown write"})];
    let records = vec![
        baseline(1, "rev-000001"),
        gap_a,
        record(
            3,
            "rev-000003",
            "main",
            geometry_operation(geometry_part("b")),
        ),
        record(
            4,
            "rev-000004",
            "main",
            edit_operation(json!({
                "action": "boolean",
                "target": "baku-kit/geometry/v1/object/b",
                "operand": "baku-kit/geometry/v1/object/a",
                "operation": "difference"
            })),
        ),
        record(
            5,
            "rev-000005",
            "main",
            edit_operation(json!({
                "action": "transform",
                "target": "baku-kit/geometry/v1/object/b",
                "translate": [0, 0, 0.1]
            })),
        ),
        record(
            6,
            "rev-000006",
            "main",
            geometry_operation(geometry_part("c")),
        ),
    ];
    let outcome = generate_with_context(&records, true, None);
    assert_eq!(outcome.report.status, "partial");
    assert!(!outcome.report.complete);
    let omitted = |revision: &str| {
        outcome
            .report
            .omitted
            .iter()
            .find(|entry| entry.revision == revision)
            .unwrap_or_else(|| panic!("missing omitted {revision}: {:?}", outcome.report))
    };
    let gap = omitted("rev-000002");
    assert_eq!(gap.reason_code, "unexpected_native_gap");
    assert!(
        gap.reason.contains("native: unknown write"),
        "{}",
        gap.reason
    );
    assert_eq!(gap.parts, vec!["baku-kit/geometry/v1/object/a".to_string()]);
    let boolean = omitted("rev-000004");
    assert_eq!(boolean.reason_code, "dependency_blocked");
    assert_eq!(boolean.blocked_by, vec!["rev-000002".to_string()]);
    let move_b = omitted("rev-000005");
    assert_eq!(move_b.reason_code, "dependency_blocked");
    assert_eq!(move_b.blocked_by, vec!["rev-000004".to_string()]);
    let emitted: Vec<&str> = outcome
        .report
        .emitted
        .iter()
        .map(|entry| entry.revision.as_str())
        .collect();
    assert_eq!(emitted, vec!["rev-000003", "rev-000006"]);
    let script = outcome.script.unwrap();
    assert!(!script.contains("bkBuildA"));
    assert!(script.contains("bkBuildB_0001"));
    assert!(script.contains("bkBuildC_0002"));
}

#[test]
fn parse_run_overrides_enforces_generated_contract_and_preserves_handwritten_scripts() {
    let temp = TempDir::new();
    let records = vec![
        baseline(1, "rev-000001"),
        record(2, "rev-000002", "main", chair_operation(0.46)),
        record(
            3,
            "rev-000003",
            "main",
            geometry_operation(geometry_part("box")),
        ),
    ];
    let outcome = generate_with_context(&records, true, None);
    assert_eq!(outcome.report.status, "complete");
    let script = outcome.script.unwrap();
    assert!(script.contains("// bk-codegen-unit-contract: "));
    assert!(script.contains("\"seat_width\":\"length\""));
    assert!(script.contains("\"backrest_angle\":\"angle\""));
    assert!(script.contains("\"box_radius\":\"length\""));
    assert!(script.contains("\"box_segments\":\"unitless\""));
    let generated = temp.path().join("generated.js");
    write_script(&generated, &script, false).unwrap();

    let valid = parse_run_overrides(
        &generated,
        &[
            "seat_width=50cm".to_string(),
            "box_radius=400mm".to_string(),
            "backrest_angle=24deg".to_string(),
            "box_segments=8".to_string(),
        ],
    )
    .unwrap();
    assert_eq!(
        Value::Object(valid),
        json!({
            "seat_width": 0.5,
            "box_radius": 0.4,
            "backrest_angle": 24,
            "box_segments": 8
        })
    );

    for bad in [
        "box_segments=8deg",
        "box_segments=8m",
        "box_segments=8cm",
        "seat_width=50deg",
        "box_radius=50deg",
        "backrest_angle=24m",
        "backrest_angle=24cm",
        "backrest_angle=24mm",
    ] {
        let error = parse_run_overrides(&generated, &[bad.to_string()]).unwrap_err();
        assert_eq!(error.code, "INVALID_OVERRIDE", "{bad}: {error:?}");
        assert!(
            error.message.contains("expects"),
            "{bad}: {}",
            error.message
        );
    }

    let handwritten = temp.path().join("handwritten.js");
    write_script(&handwritten, "return { ok: true };\n", false).unwrap();
    let plain = parse_run_overrides(&handwritten, &["box_segments=8deg".to_string()]).unwrap();
    assert_eq!(Value::Object(plain), json!({"box_segments": 8}));

    for (index, damaged) in [
        "return {};\n// bk-codegen-unit-contract: {\"box_segments\":\"unitless\"\n",
        "// bk-codegen-unit-contract: []\nreturn {};\n",
        "// bk-codegen-unit-contract: {\"box_segments\":\"bogus\"}\nreturn {};\n",
        "// bk-codegen-unit-contract: {\"box_segments\":\"unitless\"}\n// bk-codegen-unit-contract: {}\nreturn {};\n",
        "// bk-codegen-unit-contract {\"box_segments\":\"unitless\"}\nreturn {};\n",
    ]
    .into_iter()
    .enumerate()
    {
        let path = temp.path().join(format!("damaged-{index}.js"));
        write_script(&path, damaged, false).unwrap();
        let error = parse_run_overrides(&path, &[]).unwrap_err();
        assert_eq!(error.code, "INVALID_SCRIPT", "{damaged}: {error:?}");
        assert!(error.message.contains("unit contract"), "{}", error.message);
    }
}
