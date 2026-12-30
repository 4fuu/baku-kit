use crate::history::{
    BeginRequest, CreateBranchRequest, Gap, Head, HistorySource, HistoryStore, PublishRequest,
    RestoreRequest, RevisionRecord, StartEvidence, SwitchBranchRequest,
};
use crate::runtime::{
    acquire_writer_lock,
    adapter::BaAdapter,
    commands::{inspect_scene, script_result, sync_mutation, sync_read, with_session},
    io_error, is_internal_state_path, parse_json_object,
    protocol::{commit_state, BkError, CommandResult, EXIT_NOT_FOUND, EXIT_UNCERTAIN},
    resolve_existing_path, resolve_output_path, Config, WriterLock,
};
use clap::Subcommand;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

const EDIT: &str = include_str!("../scripts/edit.js");
const GEOMETRY: &str = include_str!("../scripts/geometry.js");
const PARTS: &str = include_str!("../scripts/parts.js");
const PATTERN: &str = include_str!("../scripts/pattern.js");
const PICKING: &str = include_str!("../scripts/picking.js");
const UV: &str = include_str!("../scripts/uv.js");
const VALIDATION: &str = include_str!("../scripts/validation.js");
const MATERIAL: &str = include_str!("../scripts/material.js");
const RIG_JS: &str = include_str!("../scripts/rig.js");
const SKIN_JS: &str = include_str!("../scripts/skin.js");
const POSE_JS: &str = include_str!("../scripts/pose.js");
const KEYFRAME_JS: &str = include_str!("../scripts/keyframe.js");
const CLIP_JS: &str = include_str!("../scripts/clip.js");
const SIM_JS: &str = include_str!("../scripts/sim.js");

#[derive(Debug, Subcommand)]
pub enum Model {
    /// Add an editable chair, or regenerate it on a separate branch
    Chair {
        /// Reuse recorded parameters on a new branch. Freeform edits stay on the original.
        #[arg(long, value_name = "BRANCH")]
        rebuild_as: Option<String>,
        /// Cushion width in meters (0.34–0.62; default 0.46)
        #[arg(long)]
        seat_width: Option<f64>,
        /// Height to top of cushion in meters (0.36–0.56; default 0.46)
        #[arg(long)]
        seat_height: Option<f64>,
        /// Degrees from vertical (0–30; default 12)
        #[arg(long)]
        backrest_angle: Option<f64>,
        #[arg(long,value_parser=["splayed","straight","sled"])]
        leg_style: Option<String>,
        #[arg(long,value_parser=["wood","metal","solid"])]
        material: Option<String>,
    },
    /// Set the generated chair backrest angle in degrees from vertical (0–30)
    Backrest { angle: f64 },
    /// Apply a mechanical clip with keyed hinges and sliding rails
    Motion {
        /// JSON object with fps, frames and tracks, @FILE or - for stdin
        clip: String,
    },
    /// Build, edit and control skeletons (IK/FK, constraints, drivers, limits)
    Rig {
        /// Rig action (template, edit_bones, ik_fk, grip_driver, inspect, measure)
        action: String,
        /// JSON object with action options, @FILE or - for stdin
        #[arg(default_value = "{}")]
        options: String,
    },
    /// Generate, mirror, transfer, audit and correct skin weights
    Skin {
        /// Skin action (generate, mirror, transfer, inspect, audit, set_weights, normalize, limit)
        action: String,
        /// JSON object with action options, @FILE or - for stdin
        #[arg(default_value = "{}")]
        options: String,
    },
    /// Save, load and apply body poses or reset body/expression state
    Pose {
        /// Pose action (library_save, library_list, library_load, capture_pose, apply, reset_body, reset_expression, inspect)
        action: String,
        /// JSON object with action options, @FILE or - for stdin
        #[arg(default_value = "{}")]
        options: String,
    },
    /// Keyframe bones or facial shape keys and blend facial shape keys
    Keyframe {
        /// Keyframe action (bones, shape_keys, blend, gaze_mouth, inspect)
        action: String,
        /// JSON object with action options, @FILE or - for stdin
        #[arg(default_value = "{}")]
        options: String,
    },
    /// Edit and retarget motion clips or measure foot sliding during ground contact
    Clip {
        /// Clip action (inspect, measure, foot_slide, curves, trim, loop, blend, retarget, block_poses)
        action: String,
        /// JSON object, @FILE or - for stdin. For retarget, map source to target names with bone_map
        #[arg(default_value = "{}")]
        options: String,
    },
    /// Configure, bake, replay and verify rigid, soft-body and cloth simulations
    Sim {
        /// Simulation action (setup, bake, bake_all, inspect, verify, replay, gate)
        action: String,
        /// JSON object with action options, @FILE or - for stdin
        #[arg(default_value = "{}")]
        options: String,
    },
    /// Generate a procedural geometry part with stable names and IDs
    #[command(
        after_help = "Operations: revolve, rounded_box, extrude, sweep, loft, curve_mesh.\nOptions are passed as {op, part, ...options}; op and part must not appear in the options object.\nExamples:\n  bk geometry revolve vase '{\"profile\":[[0,0],[0.05,0],[0.05,0.2],[0,0.2]]}'\n  bk geometry rounded_box housing '{\"size\":[0.4,0.3,0.2],\"radius\":0.03}'"
    )]
    Geometry {
        /// Geometry operation, for example revolve
        op: String,
        /// Stable part key used in names and baku-kit/geometry/v1 object IDs
        part: String,
        /// JSON object with generation options, @FILE or - for stdin
        options: String,
    },
    /// Build radial, path or scatter pattern copies from a source mesh part
    #[command(
        after_help = "Operations: radial, path, scatter.\nOptions are passed as {op, part, ...options}; op and part must not appear in the options object.\nExamples:\n  bk pattern radial fixture/radial_src '{\"count\":5,\"axis\":[0,0,1],\"angle_deg\":360}'\n  bk pattern path fixture/path_src '{\"count\":5,\"path\":[[0,0,0],[1,0,0]],\"align\":true}'\n  bk pattern scatter fixture/screw_src '{\"surface\":\"fixture/panel_surface\",\"count\":24,\"seed\":7,\"align\":true}'"
    )]
    Pattern {
        /// Pattern operation: radial, path or scatter
        op: String,
        /// Unique source mesh bk_id
        part: String,
        /// JSON object with pattern options, @FILE or - for stdin
        options: String,
    },
    /// Duplicate, instance, split, merge or replace parts, or use the parts library
    #[command(
        after_help = "Operations: duplicate, instance, split, merge, replace, library.\nOptions are passed as {op, part, ...options}; op and part must not appear in the options object. Options may be omitted for `library list`.\nLibrary: `list` is a read-only catalog; hinge, handle, gear, screw, cable and railing create components.\nExamples:\n  bk parts library list\n  bk parts library hinge '{\"name\":\"cabinet-hinge\"}'\n  bk parts duplicate baku-kit/geometry/v1/object/box '{\"offset\":[0.3,0,0]}'"
    )]
    Parts {
        /// Parts operation: duplicate, instance, split, merge, replace or library
        op: String,
        /// Target part id, or library list/component selector
        part: String,
        /// Optional JSON object with parts options, @FILE or - for stdin
        options: Option<String>,
    },
    /// Check the live scene or preview a repair without changing it or its history
    Validate {
        #[arg(default_value = "all", value_parser = ["all", "intersections", "clearance", "wall_thickness", "symmetry", "missing_textures", "naming", "transforms", "budgets", "preview_repair"])]
        check: String,
        /// JSON options such as {"part":"shell"}, @FILE or - for stdin
        #[arg(default_value = "{}")]
        options: String,
    },
    /// Inspect or edit a mesh's material slots and face assignments
    Material {
        #[arg(value_parser = ["inspect", "create", "update", "assign"])]
        op: String,
        /// Unique mesh bk_id from bk inspect
        part: String,
        /// JSON options including slot and faces for writes, @FILE or - for stdin
        options: Option<String>,
    },
    /// Mark seams, unwrap, pack or measure a mesh's UV layout
    Uv {
        #[arg(value_parser = ["seams", "unwrap", "pack", "report"])]
        op: String,
        /// Unique mesh bk_id from bk inspect
        part: String,
        /// JSON object with UV options, @FILE or - for stdin
        options: Option<String>,
    },
    /// Run read-only diagnostic previews and visible picking against the live scene
    #[command(
        after_help = "Actions: preview, pick, box or selection.\nOptions are passed as {action, ...options}; action must not appear in the options object.\nExamples:\n  bk picking preview '{\"view\":\"front\",\"target\":[0,0,0],\"ortho_scale\":1,\"passes\":[]}'\n  bk picking pick '{\"state\":{...},\"point\":[100.5,120.5]}'\n  bk picking box '{\"state\":{...},\"rect\":[40,40,120,120]}'\n  bk picking selection '{\"state\":{...},\"point\":[100.5,120.5]}'"
    )]
    Picking {
        #[arg(value_parser = ["preview", "pick", "box", "selection"])]
        action: String,
        /// JSON object with picking options, @FILE or - for stdin
        options: String,
    },
    /// Preview a base-mesh selection without changing the scene or its history
    #[command(
        after_help = "Selectors (--selection JSON):\n  {\"by\":\"part\"}\n  {\"by\":\"region\",\"min\":[x,y,z],\"max\":[x,y,z],\"space\":\"world\"|\"local\"}\n  {\"by\":\"normal\",\"normal\":[x,y,z],\"min_dot\":0.7,\"space\":\"world\"|\"local\"}\n  {\"by\":\"edge_angle\",\"min_degrees\":30}\n  {\"by\":\"connectivity\",\"seed\":[x,y,z],\"space\":\"world\"|\"local\",\"max_seed_distance\":0.5}\n  {\"by\":\"material\",\"material\":\"Slot Name\"|\"slotIndex\"}\n  {\"by\":\"boundary\"}\n  {\"by\":\"curvature\",\"min\":0,\"max\":1}\n  {\"by\":\"length\",\"min\":0,\"max\":1}\n  {\"by\":\"area\",\"min\":0,\"max\":1}\n  {\"by\":\"edge_ring\",\"seed\":[x,y,z],\"space\":\"world\"|\"local\",\"max_seed_distance\":0.5}\n  {\"by\":\"combine\",\"op\":\"union\"|\"intersect\"|\"difference\",\"selections\":[selector, selector]}\n  {\"by\":\"invert\",\"selection\":selector}\n  {\"by\":\"saved\",\"name\":\"selection-name\"}\nWorld coordinates are meters; local coordinates are multiplied by scene scale."
    )]
    Select {
        /// Unique part ID from bk inspect
        target: String,
        /// JSON selector: part, region, normal, edge_angle, connectivity, material, boundary, curvature, length, area, edge_ring, combine, invert or saved
        #[arg(long, default_value = r#"{"by":"part"}"#)]
        selection: String,
    },
    /// Edit a mesh by part ID. Options use meters, degrees and world coordinates.
    #[command(
        after_help = "Actions: transform, bevel, extrude, mirror, boolean, inset, save_selection, bridge, bend, twist, taper, lattice, conform, loop_cut, subdivide, smooth, weld, remesh, sculpt.\nExamples:\n  bk edit transform seat '{\"translate\":[0,0,0.02]}'\n  bk edit bevel seat '{\"width\":0.003,\"segments\":3}'\n  bk edit extrude seat '{\"selection\":{\"by\":\"normal\",\"normal\":[0,0,1]},\"offset\":[0,0,0.01]}'\n  bk edit mirror leg '{\"plane\":{\"normal\":[1,0,0]}}'\n  bk edit boolean seat '{\"operand\":\"cut\",\"operation\":\"difference\"}'\n  bk edit inset seat '{\"selection\":{\"by\":\"material\",\"material\":\"Copper\"},\"thickness\":0.003,\"depth\":-0.002}'\n  bk edit save_selection seat '{\"name\":\"top\",\"selection\":{\"by\":\"normal\",\"normal\":[0,0,1],\"min_dot\":0.9}}'\n  bk edit subdivide seat '{\"selection\":{\"by\":\"normal\",\"normal\":[0,0,1],\"min_dot\":0.9},\"cuts\":1}'"
    )]
    Edit {
        #[arg(value_parser = ["transform", "bevel", "extrude", "mirror", "boolean", "inset", "save_selection", "bridge", "bend", "twist", "taper", "lattice", "conform", "loop_cut", "subdivide", "smooth", "weld", "remesh", "sculpt"])]
        action: String,
        target: String,
        /// JSON object including optional selection, @FILE or - for stdin
        options: String,
    },
    /// Import a GLB, assigning unique IDs and optional labels by ID or name
    Import {
        path: PathBuf,
        /// Label map as JSON, @FILE or - for stdin
        #[arg(long)]
        labels: Option<String>,
    },
    /// Set part labels by ID or object name (JSON map, @FILE or - for stdin)
    Label { labels: String },
    /// Show active history and named branches without starting a session
    History {
        /// Resolve a named branch tip and its ancestry without switching workspace
        #[arg(long, conflicts_with = "revision")]
        branch: Option<String>,
        /// Resolve a committed revision and its ancestry without switching workspace
        #[arg(long, conflicts_with = "branch")]
        revision: Option<String>,
    },
    /// Capture unrecorded changes as a non-replayable revision
    Sync {
        /// Acknowledge an interrupted request after checking the idle session and its geometry
        #[arg(long)]
        reconcile: Option<String>,
    },
    /// Generate a standalone Psychoscript from a committed branch or revision
    #[command(
        after_help = "Resolve the branch or revision under the writer lock without switching workspace or opening the scene. Writes no file when there is no script to generate. Examples:\n  bk codegen main --out chair.js\n  bk codegen rev-000003 --out vase.js --force"
    )]
    Codegen {
        /// Branch name or committed revision ID to resolve
        variant: String,
        /// Script output path (refuses existing files unless --force)
        #[arg(long, value_name = "PATH")]
        out: PathBuf,
        /// Replace an existing output file deliberately
        #[arg(long)]
        force: bool,
    },
    /// Run a trusted Psychoscript file against the live scene as one non-replayable revision
    #[command(
        after_help = "The script's directory is its root and --set values are passed as params for this run only. Running a script is trusted execution and is recorded as an unsupported, non-replayable revision. Examples:\n  bk run chair.js\n  bk run chair.js --set seat_width=50cm"
    )]
    Run {
        /// Psychoscript file path
        path: PathBuf,
        /// Parameter override as name=value; repeat for several parameters
        #[arg(long = "set", value_name = "NAME=VALUE")]
        set: Vec<String>,
    },
    /// Create and switch to an editable branch from a revision (default: current)
    Branch {
        name: String,
        #[arg(long)]
        from: Option<String>,
    },
    /// Switch to a named branch
    Switch { name: String },
    /// Return to an ancestor revision, defaulting to the previous one
    Undo { revision: Option<String> },
}

impl Model {
    pub fn is_read_only(&self) -> bool {
        match self {
            Self::History { .. }
            | Self::Validate { .. }
            | Self::Select { .. }
            | Self::Picking { .. }
            | Self::Codegen { .. } => true,
            Self::Parts { op, part, .. } => op == "library" && part == "list",
            Self::Uv { op, .. } => op == "report",
            Self::Material { op, .. } => op == "inspect",
            Self::Rig { action, .. } => matches!(action.as_str(), "inspect" | "measure"),
            Self::Skin { action, .. } => matches!(action.as_str(), "inspect" | "audit"),
            Self::Pose { action, .. } => matches!(
                action.as_str(),
                "inspect" | "library_list" | "library_save" | "capture_pose"
            ),
            Self::Keyframe { action, .. } => action == "inspect",
            Self::Clip { action, .. } => {
                matches!(action.as_str(), "inspect" | "measure" | "foot_slide")
            }
            Self::Sim { action, .. } => {
                matches!(action.as_str(), "inspect" | "verify" | "replay" | "gate")
            }
            _ => false,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Chair { .. } => "chair",
            Self::Backrest { .. } => "backrest",
            Self::Motion { .. } => "motion",
            Self::Rig { .. } => "rig",
            Self::Skin { .. } => "skin",
            Self::Pose { .. } => "pose",
            Self::Keyframe { .. } => "keyframe",
            Self::Clip { .. } => "clip",
            Self::Sim { .. } => "sim",
            Self::Geometry { .. } => "geometry",
            Self::Parts { .. } => "parts",
            Self::Pattern { .. } => "pattern",
            Self::Uv { .. } => "uv",
            Self::Material { .. } => "material",
            Self::Validate { .. } => "validate",
            Self::Picking { .. } => "picking",
            Self::Select { .. } => "select",
            Self::Edit { .. } => "edit",
            Self::Import { .. } => "import",
            Self::Label { .. } => "label",
            Self::History { .. } => "history",
            Self::Sync { .. } => "sync",
            Self::Codegen { .. } => "codegen",
            Self::Run { .. } => "run",
            Self::Branch { .. } => "branch",
            Self::Switch { .. } => "switch",
            Self::Undo { .. } => "undo",
        }
    }
}

fn status(head: &Head) -> Value {
    json!({"head":head.head,"sequence":head.sequence,"branch":head.branch,"branches":head.branches})
}

fn ancestry_entries(records: &[RevisionRecord]) -> Vec<Value> {
    let mut ancestry = Vec::new();
    let mut previous = std::collections::BTreeMap::new();
    for record in records {
        let mut current = std::collections::BTreeMap::new();
        for part in record.inspection["parts"].as_array().into_iter().flatten() {
            if let Some(id) = part["id"].as_str() {
                current.insert(id.to_owned(), part.clone());
            }
        }
        let changed: Vec<_> = current
            .iter()
            .filter(|(id, part)| previous.get(*id) != Some(*part))
            .map(|(id, _)| id)
            .collect();
        let removed: Vec<_> = previous
            .keys()
            .filter(|id| !current.contains_key(*id))
            .collect();
        ancestry.push(json!({
            "revision": record.revision,
            "parent": record.parent,
            "branch": record.branch,
            "operation": record.operation,
            "recorded": record.gaps.is_empty(),
            "gaps": record.gaps,
            "dimensions": record.inspection["dimensions"],
            "changed": changed,
            "removed": removed,
        }));
        previous = current;
    }
    ancestry
}

const PICKING_STATE_SCHEMA: &str = "bk-picking-state/2";
const PICKING_PASSES: [&str; 5] = ["id", "depth", "normal", "silhouette", "section"];
const PICKING_CAMERA_KEYS: [&str; 20] = [
    "view",
    "target",
    "mode",
    "camera_type",
    "location",
    "rotation_euler",
    "ortho_scale",
    "lens_mm",
    "distance",
    "sensor_width_mm",
    "shift_x",
    "shift_y",
    "clip_start",
    "clip_end",
    "resolution",
    "resolution_x",
    "resolution_y",
    "frame_m",
    "pixels_per_meter",
    "focus",
];
const PICKING_GEOMETRY_KEYS: [&str; 5] = [
    "unit_scale_length",
    "focus",
    "parts",
    "triangles",
    "visible_objects",
];

fn requested_picking_passes(params: &Value) -> Vec<&'static str> {
    match params.get("passes") {
        None | Some(Value::Null) => vec!["id", "depth", "normal", "silhouette"],
        Some(Value::Array(items)) => {
            let mut passes = Vec::new();
            for item in items {
                let Some(name) = item.as_str() else {
                    continue;
                };
                if let Some(pass) = PICKING_PASSES.iter().find(|pass| **pass == name) {
                    if !passes.contains(pass) {
                        passes.push(*pass);
                    }
                }
            }
            passes
        }
        Some(_) => Vec::new(),
    }
}

fn valid_picking_prefix(prefix: &str) -> bool {
    !prefix.is_empty()
        && prefix
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn is_picking_hex16(value: Option<&Value>) -> bool {
    value.and_then(Value::as_str).is_some_and(|text| {
        text.len() == 16
            && text
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

fn picking_hash_string(text: &str) -> String {
    let mut h1: u32 = 0x9e37_79b9;
    let mut h2: u32 = 0x85eb_ca6b;
    for code in text.encode_utf16() {
        h1 = (h1 ^ u32::from(code)).wrapping_mul(0x0100_0193);
        h2 = (h2 ^ u32::from(code)).wrapping_mul(0x27d4_eb2d);
        h2 = h2.rotate_left(13);
    }
    h1 = (h1 ^ (h1 >> 16)).wrapping_mul(0x85eb_ca6b);
    h2 = (h2 ^ (h2 >> 13)).wrapping_mul(0xc2b2_ae35);
    format!("{h1:08x}{h2:08x}")
}

fn picking_number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|number| number.is_finite())
}

fn picking_integer(value: &Value) -> Option<i64> {
    if let Some(number) = value.as_i64() {
        return Some(number);
    }
    if let Some(number) = value.as_u64() {
        return i64::try_from(number).ok();
    }
    let number = picking_number(value)?;
    if number.fract() != 0.0 || number < i64::MIN as f64 || number > 9_007_199_254_740_992.0 {
        return None;
    }
    Some(number as i64)
}

fn js_math_round(value: f64) -> f64 {
    if !value.is_finite() || value == 0.0 || value.fract() == 0.0 {
        return value;
    }
    let floor = value.floor();
    if value - floor < 0.5 {
        floor
    } else {
        floor + 1.0
    }
}

fn js_number_string(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    let Some(number) = serde_json::Number::from_f64(value) else {
        return "null".to_string();
    };
    let raw = number.to_string();
    let (negative, unsigned) = match raw.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, raw.as_str()),
    };
    let (mantissa, explicit_exponent) = match unsigned.find(['e', 'E']) {
        Some(index) => (
            &unsigned[..index],
            unsigned[index + 1..].parse::<i32>().unwrap_or(0),
        ),
        None => (unsigned, 0),
    };
    let (integer_part, fraction_part) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let all_digits = format!("{integer_part}{fraction_part}");
    let Some(first_nonzero) = all_digits.bytes().position(|byte| byte != b'0') else {
        return "0".to_string();
    };
    let exponent = explicit_exponent + integer_part.len() as i32 - 1 - first_nonzero as i32;
    let digits = all_digits[first_nonzero..].trim_end_matches('0');
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if (-6..21).contains(&exponent) {
        if exponent < 0 {
            out.push_str("0.");
            for _ in 0..(-exponent - 1) {
                out.push('0');
            }
            out.push_str(digits);
        } else {
            let integer_digits = exponent as usize + 1;
            if digits.len() <= integer_digits {
                out.push_str(digits);
                for _ in 0..(integer_digits - digits.len()) {
                    out.push('0');
                }
            } else {
                out.push_str(&digits[..integer_digits]);
                out.push('.');
                out.push_str(&digits[integer_digits..]);
            }
        }
    } else {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        if exponent >= 0 {
            out.push('+');
        }
        out.push_str(&exponent.to_string());
    }
    out
}

fn js_canon_number(value: f64) -> String {
    if !value.is_finite() {
        return "null".to_string();
    }
    let rounded = js_math_round(value * 1e9) / 1e9;
    js_number_string(if rounded == 0.0 { 0.0 } else { rounded })
}

fn picking_vec3(value: &Value) -> Option<[f64; 3]> {
    let items = value.as_array()?;
    if items.len() != 3 {
        return None;
    }
    let x = picking_number(items.first()?)?;
    let y = picking_number(items.get(1)?)?;
    let z = picking_number(items.get(2)?)?;
    Some([x, y, z])
}

fn picking_canon_vec(vector: [f64; 3]) -> String {
    format!(
        "[{},{},{}]",
        js_canon_number(vector[0]),
        js_canon_number(vector[1]),
        js_canon_number(vector[2])
    )
}

fn picking_has_exact_keys(object: &serde_json::Map<String, Value>, keys: &[&str]) -> bool {
    object.len() == keys.len() && keys.iter().all(|key| object.contains_key(*key))
}

fn picking_focus_key(focus: &Value) -> Option<String> {
    match focus {
        Value::Null => Some("null".to_string()),
        Value::String(text) => Some(format!("s:{text}")),
        _ => picking_number(focus).map(|number| format!("n:{}", js_canon_number(number))),
    }
}

fn canonical_picking_camera(camera: &Value) -> Option<String> {
    let object = camera.as_object()?;
    if !picking_has_exact_keys(object, &PICKING_CAMERA_KEYS) {
        return None;
    }
    let view = object.get("view")?.as_str()?;
    let mode = object.get("mode")?.as_str()?;
    let camera_type = object.get("camera_type")?.as_str()?;
    let target = picking_canon_vec(picking_vec3(object.get("target")?)?);
    let location = picking_canon_vec(picking_vec3(object.get("location")?)?);
    let rotation = picking_canon_vec(picking_vec3(object.get("rotation_euler")?)?);
    let ortho_scale = match object.get("ortho_scale")? {
        Value::Null => Value::Null,
        value => Value::String(js_canon_number(picking_number(value)?)),
    };
    let lens_mm = match object.get("lens_mm")? {
        Value::Null => Value::Null,
        value => Value::String(js_canon_number(picking_number(value)?)),
    };
    let number = |key: &str| -> Option<f64> { picking_number(object.get(key)?) };
    let distance = number("distance")?;
    let sensor = number("sensor_width_mm")?;
    let shift_x = number("shift_x")?;
    let shift_y = number("shift_y")?;
    let clip_start = number("clip_start")?;
    let clip_end = number("clip_end")?;
    let frame_m = number("frame_m")?;
    let pixels_per_meter = number("pixels_per_meter")?;
    if !(clip_start > 0.0 && clip_end > clip_start && frame_m > 0.0 && pixels_per_meter > 0.0) {
        return None;
    }
    let mut integers = Vec::new();
    for key in ["resolution", "resolution_x", "resolution_y"] {
        let value = picking_integer(object.get(key)?)?;
        if value < 1 {
            return None;
        }
        integers.push(value);
    }
    let focus = picking_focus_key(object.get("focus")?)?;
    let values = vec![
        json!(view),
        json!(mode),
        json!(camera_type),
        json!(target),
        json!(location),
        json!(rotation),
        ortho_scale,
        lens_mm,
        json!(js_canon_number(distance)),
        json!(js_canon_number(sensor)),
        json!(js_canon_number(shift_x)),
        json!(js_canon_number(shift_y)),
        json!(js_canon_number(clip_start)),
        json!(js_canon_number(clip_end)),
        json!(integers[0]),
        json!(integers[1]),
        json!(integers[2]),
        json!(js_canon_number(frame_m)),
        json!(js_canon_number(pixels_per_meter)),
        json!(focus),
    ];
    serde_json::to_string(&values).ok()
}

fn canonical_picking_geometry(geometry: &Value) -> Option<String> {
    let object = geometry.as_object()?;
    if !picking_has_exact_keys(object, &PICKING_GEOMETRY_KEYS) {
        return None;
    }
    let unit_scale = picking_number(object.get("unit_scale_length")?)?;
    if unit_scale <= 0.0 {
        return None;
    }
    let focus = picking_focus_key(object.get("focus")?)?;
    let parts = picking_integer(object.get("parts")?)?;
    let triangles = picking_integer(object.get("triangles")?)?;
    if parts < 0 || triangles < 0 {
        return None;
    }
    let visible = object.get("visible_objects")?.as_array()?;
    if visible.iter().any(|name| name.as_str().is_none()) {
        return None;
    }
    let values = vec![
        json!(js_canon_number(unit_scale)),
        json!(focus),
        json!(parts),
        json!(triangles),
        Value::Array(visible.clone()),
    ];
    serde_json::to_string(&values).ok()
}

fn canonical_picking_section(
    preview_kind: &str,
    pickable: bool,
    section: &Value,
) -> Option<String> {
    if preview_kind == "geometry" {
        if !pickable || !section.is_null() {
            return None;
        }
        return Some("geometry".to_string());
    }
    if preview_kind != "section" || pickable {
        return None;
    }
    let object = section.as_object()?;
    if !picking_has_exact_keys(object, &["plane", "keep"]) {
        return None;
    }
    let keep = object.get("keep")?.as_str()?;
    if keep != "negative" && keep != "positive" {
        return None;
    }
    let plane = object.get("plane")?.as_object()?;
    if !picking_has_exact_keys(plane, &["origin", "normal"]) {
        return None;
    }
    let origin = picking_vec3(plane.get("origin")?)?;
    let normal = picking_vec3(plane.get("normal")?)?;
    let length = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
    if !length.is_finite() || (length - 1.0).abs() > 1e-5 {
        return None;
    }
    let values = vec![
        json!("section"),
        json!(picking_canon_vec(origin)),
        json!(picking_canon_vec(normal)),
        json!(keep),
    ];
    serde_json::to_string(&values).ok()
}

fn picking_json_string_array(values: Vec<String>) -> Option<String> {
    let values: Vec<Value> = values.into_iter().map(Value::String).collect();
    serde_json::to_string(&values).ok()
}

fn picking_state_well_formed(state: &Value) -> bool {
    let Some(object) = state.as_object() else {
        return false;
    };
    if object.get("schema").and_then(Value::as_str) != Some(PICKING_STATE_SCHEMA) {
        return false;
    }
    let Some(frame) = object.get("frame").and_then(picking_integer) else {
        return false;
    };
    let Some(subframe) = object.get("subframe").and_then(picking_number) else {
        return false;
    };
    let Some(resolution) = object.get("resolution").and_then(picking_integer) else {
        return false;
    };
    if !(16..=8192).contains(&resolution) {
        return false;
    }
    for key in [
        "token",
        "section_token",
        "projection_token",
        "geometry_token",
        "camera_token",
    ] {
        if !is_picking_hex16(object.get(key)) {
            return false;
        }
    }
    let Some(preview_kind) = object.get("preview_kind").and_then(Value::as_str) else {
        return false;
    };
    let Some(pickable) = object.get("pickable").and_then(Value::as_bool) else {
        return false;
    };
    let Some(section) = object.get("section") else {
        return false;
    };
    let Some(section_canon) = canonical_picking_section(preview_kind, pickable, section) else {
        return false;
    };
    let section_token = object["section_token"].as_str().unwrap_or("");
    if section_token != picking_hash_string(&section_canon) {
        return false;
    }
    let Some(camera) = object.get("camera") else {
        return false;
    };
    let Some(camera_canon) = canonical_picking_camera(camera) else {
        return false;
    };
    let projection_token = object["projection_token"].as_str().unwrap_or("");
    let Some(camera_payload) = picking_json_string_array(vec![
        js_canon_number(frame as f64),
        js_canon_number(subframe),
        resolution.to_string(),
        projection_token.to_string(),
        section_token.to_string(),
        picking_hash_string(&camera_canon),
    ]) else {
        return false;
    };
    if object["camera_token"].as_str() != Some(picking_hash_string(&camera_payload).as_str()) {
        return false;
    }
    let Some(geometry) = object.get("geometry") else {
        return false;
    };
    let Some(geometry_canon) = canonical_picking_geometry(geometry) else {
        return false;
    };
    let camera_token = object["camera_token"].as_str().unwrap_or("");
    let geometry_token = object["geometry_token"].as_str().unwrap_or("");
    let Some(token_payload) = picking_json_string_array(vec![
        PICKING_STATE_SCHEMA.to_string(),
        camera_token.to_string(),
        geometry_token.to_string(),
        picking_hash_string(&geometry_canon),
    ]) else {
        return false;
    };
    object["token"].as_str() == Some(picking_hash_string(&token_payload).as_str())
}

fn invalid_picking_state(action: &str) -> BkError {
    BkError::usage(
        "INVALID_STATE",
        format!("{action} requires the state object returned by preview"),
    )
    .fix_hint("Run `bk picking preview` first and pass its state object unchanged.")
}

fn picking_state_summary(state: Option<&Value>) -> Value {
    let Some(state) = state else {
        return Value::Null;
    };
    json!({
        "preview_kind": state.get("preview_kind").cloned().unwrap_or(Value::Null),
        "pickable": state.get("pickable").cloned().unwrap_or(Value::Null),
        "frame": state.get("frame").cloned().unwrap_or(Value::Null),
        "subframe": state.get("subframe").cloned().unwrap_or(Value::Null),
        "resolution": state.get("resolution").cloned().unwrap_or(Value::Null),
        "projection_token": state.get("projection_token").cloned().unwrap_or(Value::Null),
        "section_token": state.get("section_token").cloned().unwrap_or(Value::Null),
        "geometry_token": state.get("geometry_token").cloned().unwrap_or(Value::Null),
    })
}

fn json_numbers_equal(left: &Value, right: &Value) -> bool {
    match (left.as_f64(), right.as_f64()) {
        (Some(left), Some(right)) => left == right,
        _ => left == right,
    }
}

fn stale_picking_state(action: &str, requested: &Value, latest: Option<&Value>) -> BkError {
    let (changed, details) = match latest {
        Some(latest) => {
            let mut changed = Vec::new();
            if !json_numbers_equal(&requested["frame"], &latest["frame"])
                || !json_numbers_equal(&requested["subframe"], &latest["subframe"])
            {
                changed.push("frame");
            }
            if !json_numbers_equal(&requested["resolution"], &latest["resolution"]) {
                changed.push("resolution");
            }
            if requested["projection_token"] != latest["projection_token"] {
                changed.push("projection");
            }
            if requested["section_token"] != latest["section_token"] {
                changed.push("section");
            }
            if requested["geometry_token"] != latest["geometry_token"] {
                changed.push("geometry");
            }
            if changed.is_empty() {
                changed.push("state");
            }
            let details = json!({
                "changed": changed,
                "expected": picking_state_summary(Some(requested)),
                "current": picking_state_summary(Some(latest)),
            });
            (changed, details)
        }
        None => {
            let changed = vec!["preview"];
            let details = json!({
                "changed": changed,
                "expected": picking_state_summary(Some(requested)),
                "current": Value::Null,
                "reason": "no successful diagnostic preview is recorded for this session",
            });
            (changed, details)
        }
    };
    BkError::state(
        "STALE_PICK",
        format!(
            "{action} state does not match the latest successful diagnostic preview for this session ({} changed)",
            changed.join(", ")
        ),
    )
    .fix_hint("Run `bk picking preview` again and use the new state unchanged.")
    .details(details)
}

fn picking_report_error(report: &Value) -> BkError {
    let error = &report["error"];
    let code = error["code"].as_str().unwrap_or("INVALID_PARAMS");
    let message = error["message"].as_str().unwrap_or("Picking failed");
    let mut mapped = if code == "STALE_PICK" {
        BkError::state(code, message)
    } else {
        BkError::usage(code, message)
    };
    if let Some(hint) = error["hint"].as_str() {
        mapped = mapped.fix_hint(hint);
    }
    if let Some(details) = error.get("details").filter(|value| !value.is_null()) {
        mapped = mapped.details(details.clone());
    }
    mapped
}

fn check_script_report(
    report: &Value,
    fallback_code: &str,
    fallback_message: &str,
) -> Result<(), BkError> {
    if report["ok"] == false {
        let error = &report["error"];
        return Err(BkError::usage(
            error["code"].as_str().unwrap_or(fallback_code),
            error["message"].as_str().unwrap_or(fallback_message),
        )
        .fix_hint(
            error["hint"]
                .as_str()
                .unwrap_or("Check `bk inspect` for valid IDs."),
        )
        .details(error["details"].clone()));
    }
    Ok(())
}

fn check_selection(report: &Value) -> Result<(), BkError> {
    check_script_report(report, "INVALID_EDIT", "Selection failed")
}

fn motion_timing(path: &Path) -> Option<Value> {
    use std::io::{BufReader, Read};

    // Blender imports actions, but drops the scene extras that describe their clock.
    #[derive(serde::Deserialize)]
    struct Document {
        #[serde(default)]
        scene: usize,
        scenes: Vec<Value>,
    }
    let mut file = fs::File::open(path).ok()?;
    let mut header = [0; 20];
    file.read_exact(&mut header).ok()?;
    if &header[..4] != b"glTF" || &header[16..] != b"JSON" {
        return None;
    }
    let len = u32::from_le_bytes(header[12..16].try_into().ok()?);
    let doc: Document = serde_json::from_reader(BufReader::new(file.take(len.into()))).ok()?;
    let extras = &doc.scenes.get(doc.scene)?["extras"];
    if extras.get("bk_clip_kind").and_then(Value::as_str) == Some("character") {
        return None;
    }
    let fps = extras.get("bk_fps")?;
    let frames = extras.get("bk_frames")?;
    Some(json!({"fps": fps, "frames": frames}))
}

fn part_params(kind: &str, op: &str, part: &str, options: Option<&str>) -> Result<Value, BkError> {
    let mut params = match options {
        Some(spec) => parse_json_object(spec, &format!("{kind} options"), &mut false)?,
        None => json!({}),
    };
    if params.get("op").is_some() || params.get("part").is_some() {
        return Err(BkError::usage(
            "INVALID_ARGUMENT",
            "Pass op and part as positional arguments only",
        ));
    }
    params["op"] = json!(op);
    params["part"] = json!(part);
    Ok(params)
}

fn phase4_params(kind: &str, action: &str, options: &str) -> Result<Value, BkError> {
    let mut params = parse_json_object(options, &format!("{kind} options"), &mut false)?;
    if params.get("action").is_some() {
        return Err(BkError::usage(
            "INVALID_ARGUMENT",
            "Pass action as the positional argument only",
        ));
    }
    params["action"] = json!(action);
    Ok(params)
}

fn valid_pose_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn pose_library_dir(config: &Config, params: &Value) -> Result<PathBuf, BkError> {
    let dir = match params.get("library").and_then(Value::as_str) {
        Some(raw) => {
            if raw.trim().is_empty() {
                return Err(BkError::usage(
                    "INVALID_PATH",
                    "library directory must be nonempty",
                ));
            }
            PathBuf::from(raw)
        }
        None => config.home.join("pose-library"),
    };
    resolve_output_path(config, &dir)
}

fn pose_library_file(config: &Config, params: &Value, name: &str) -> Result<PathBuf, BkError> {
    if !valid_pose_name(name) {
        return Err(BkError::usage(
            "INVALID_ARGUMENT",
            format!("Pose name {name:?} must match [A-Za-z0-9][A-Za-z0-9._-]{{0,63}}"),
        ));
    }
    let dir = pose_library_dir(config, params)?;
    let file = dir.join(format!("{name}.pose.json"));
    if let Ok(meta) = fs::symlink_metadata(&file) {
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(BkError::usage(
                "INVALID_PATH",
                format!("Refusing non-regular pose library file {}", file.display()),
            ));
        }
    }
    resolve_output_path(config, &file)
}

fn write_pose_library_entry(
    config: &Config,
    params: &Value,
    name: &str,
    pose: Value,
) -> Result<PathBuf, BkError> {
    let file = pose_library_file(config, params, name)?;
    let dir = file.parent().unwrap().to_path_buf();
    fs::create_dir_all(&dir)
        .map_err(|e| io_error(format!("Could not create pose library: {e}")))?;
    let mut temp = tempfile::NamedTempFile::new_in(&dir)
        .map_err(|e| io_error(format!("Could not stage pose file: {e}")))?;
    let payload = json!({"schema": "bk.pose/1", "name": name, "pose": pose});
    serde_json::to_writer(&mut temp, &payload)
        .map_err(|e| io_error(format!("Could not serialize pose: {e}")))?;
    let overwrite = params
        .get("overwrite")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if overwrite {
        temp.persist(&file)
    } else {
        temp.persist_noclobber(&file)
    }
    .map_err(|e| {
        if !overwrite && e.error.kind() == std::io::ErrorKind::AlreadyExists {
            BkError::usage(
                "OUTPUT_EXISTS",
                format!(
                    "Pose library entry {name:?} already exists; pass overwrite=true to replace it"
                ),
            )
        } else {
            io_error(format!("Could not publish pose library entry: {}", e.error))
        }
    })?;
    Ok(file)
}

fn validate_codegen_output(config: &Config, path: &Path) -> Result<PathBuf, BkError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(BkError::usage(
                "INVALID_PATH",
                format!("Refusing to write codegen output through symlink {}", path.display()),
            )
            .fix_hint(
                "Choose a non-symlink .js output path; source files and imported assets are never overwritten.",
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(io_error(format!(
                "Could not inspect codegen output {}: {error}",
                path.display()
            )))
        }
    }
    let resolved = resolve_output_path(config, path)?;
    match fs::symlink_metadata(&resolved) {
        Ok(metadata) if !metadata.is_file() => {
            return Err(BkError::usage(
                "INVALID_PATH",
                format!("Codegen output must be a regular file: {}", path.display()),
            )
            .fix_hint("Choose a new or existing .js script output path."));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(io_error(format!(
                "Could not inspect codegen output {}: {error}",
                path.display()
            )))
        }
    }
    if resolved
        .extension()
        .and_then(|extension| extension.to_str())
        .is_none_or(|extension| !extension.eq_ignore_ascii_case("js"))
    {
        return Err(BkError::usage(
            "INVALID_PATH",
            format!("Codegen output must be a .js script file: {}", path.display()),
        )
        .fix_hint(
            "Choose a .js output path; source .blend files, imported assets and internal state are never overwritten.",
        ));
    }
    Ok(resolved)
}

fn validate_run_script(config: &Config, path: &Path) -> Result<PathBuf, BkError> {
    let script_path = resolve_existing_path(path)?;
    if !script_path.is_file() {
        return Err(BkError::new(
            "NOT_FOUND",
            format!("Script file not found: {}", path.display()),
            EXIT_NOT_FOUND,
        )
        .fix_hint("Check the script path and retry."));
    }
    if is_internal_state_path(config, &script_path)? {
        return Err(BkError::usage(
            "RESERVED_PATH",
            format!(
                "Refusing to run a script from Baku Kit internal state: {}",
                script_path.display()
            ),
        )
        .fix_hint(
            "Copy the Psychoscript outside $BK_HOME/scenes, $BK_HOME/runtime, $BK_HOME/locks and $BK_HOME/session before running it.",
        ));
    }
    Ok(script_path)
}

struct Scene<'a> {
    config: &'a Config,
    adapter: &'a BaAdapter,
    session: &'a str,
    no_start: bool,
    store: HistoryStore,
    lock: WriterLock,
}

impl Scene<'_> {
    fn capture(
        &self,
        head: &Head,
        operation: Value,
        inspection: Value,
        gaps: Vec<Gap>,
        start: Option<StartEvidence>,
        id: &str,
    ) -> Result<Head, BkError> {
        let snapshot = sync_mutation(
            self.adapter,
            self.session,
            "snapshot.save",
            json!({"name":id,"note":"Baku Kit revision"}),
            true,
        )?;
        let path = snapshot["path"]
            .as_str()
            .ok_or_else(|| BkError::state("INVALID_SNAPSHOT", "Missing snapshot file path"))?;
        let mut request = PublishRequest::new(id, head.expected(), path, operation, inspection);
        request.gaps = gaps;
        request.start = start;
        Ok(self.store.publish(&self.lock, request)?.head)
    }

    fn capture_reconciled(
        &self,
        head: &Head,
        reconcile_id: &str,
        operation: Value,
        inspection: Value,
        gaps: Vec<Gap>,
    ) -> Result<Head, BkError> {
        let snapshot = sync_mutation(
            self.adapter,
            self.session,
            "snapshot.save",
            json!({"name":reconcile_id,"note":"Baku Kit reconciliation"}),
            true,
        )
        .map_err(|mut error| {
            error.fix_hint = Some(format!(
                "No revision was published and pending request '{reconcile_id}' was kept. Confirm the session is idle, then retry `bk sync --reconcile {reconcile_id}`."
            ));
            error
        })?;
        let path = snapshot["path"].as_str().ok_or_else(|| {
            BkError::state("INVALID_SNAPSHOT", "Missing snapshot file path").fix_hint(format!(
                "No revision was published and pending request '{reconcile_id}' was kept. Confirm the session is idle, then retry `bk sync --reconcile {reconcile_id}`."
            ))
        })?;
        let mut request =
            PublishRequest::new(reconcile_id, head.expected(), path, operation, inspection);
        request.gaps = gaps;
        Ok(self.store.reconcile(&self.lock, request)?.head)
    }

    fn picking(&self, action: &str, options: &str, sequence: u64) -> Result<Value, BkError> {
        let mut params = parse_json_object(options, "picking options", &mut false)?;
        if params.get("action").is_some() {
            return Err(BkError::usage(
                "INVALID_ARGUMENT",
                "Pass action as a positional argument only",
            ));
        }
        params["action"] = json!(action);
        let input_path = options
            .strip_prefix('@')
            .filter(|path| !path.is_empty())
            .and_then(|path| fs::canonicalize(path).ok());
        if action == "preview" {
            self.prepare_picking_outputs(&mut params, input_path.as_deref())?;
        } else {
            let state = params
                .get("state")
                .filter(|state| state.is_object())
                .ok_or_else(|| invalid_picking_state(action))?;
            if !picking_state_well_formed(state) {
                return Err(invalid_picking_state(action));
            }
            match self.store.read_picking_state()? {
                Some(latest) if latest == *state => {}
                Some(latest) => {
                    return Err(stale_picking_state(action, state, Some(&latest)));
                }
                None => return Err(stale_picking_state(action, state, None)),
            }
        }
        let reply = sync_read(
            self.adapter,
            self.session,
            "script.run",
            json!({"code":PICKING,"params":params}),
        )?;
        let mut report = script_result(reply)?;
        if !report.is_object() {
            return Err(BkError::state(
                "INVALID_PICKING_STATE",
                "Picking script returned a non-object result",
            ));
        }
        if report.get("ok").and_then(Value::as_bool) == Some(false) {
            return Err(picking_report_error(&report));
        }
        if action == "preview" {
            let state = report
                .get("state")
                .filter(|state| state.is_object())
                .ok_or_else(|| {
                    BkError::state(
                        "INVALID_PICKING_STATE",
                        "Preview succeeded without returning a state object",
                    )
                })?;
            if !picking_state_well_formed(state) {
                return Err(BkError::state(
                    "INVALID_PICKING_STATE",
                    "Preview returned a malformed picking state object",
                ));
            }
            self.store.write_picking_state(&self.lock, state)?;
        }
        report["sequence"] = json!(sequence);
        Ok(report)
    }

    fn prepare_picking_outputs(
        &self,
        params: &mut Value,
        input_path: Option<&Path>,
    ) -> Result<(), BkError> {
        let Some(raw) = params.get("out_dir").and_then(Value::as_str) else {
            return Ok(());
        };
        if raw.is_empty() {
            return Ok(());
        }
        let resolved = resolve_output_path(self.config, Path::new(raw))?;
        if resolved.exists() && !resolved.is_dir() {
            return Err(BkError::usage(
                "INVALID_PATH",
                format!("Picking output directory is a file: {}", resolved.display()),
            )
            .fix_hint("Pass an output directory path; source files are never overwritten."));
        }
        let passes = requested_picking_passes(params);
        if passes.is_empty() {
            if let Ok(canonical) = fs::canonicalize(&resolved) {
                params["out_dir"] = json!(canonical.display().to_string());
            } else {
                params["out_dir"] = json!(resolved.display().to_string());
            }
            return Ok(());
        }
        fs::create_dir_all(&resolved).map_err(|error| {
            io_error(format!(
                "Could not create picking output directory {}: {error}",
                resolved.display()
            ))
        })?;
        let canonical = fs::canonicalize(&resolved).map_err(|error| {
            io_error(format!(
                "Could not resolve picking output directory {}: {error}",
                resolved.display()
            ))
        })?;
        let prefix = params
            .get("prefix")
            .and_then(Value::as_str)
            .unwrap_or("picking");
        if valid_picking_prefix(prefix) {
            for pass in passes {
                let candidate = canonical.join(format!("{prefix}-{pass}.png"));
                if let Ok(metadata) = fs::symlink_metadata(&candidate) {
                    if metadata.file_type().is_symlink() {
                        return Err(BkError::usage(
                            "INVALID_PATH",
                            format!(
                                "Refusing to write picking preview through symlink {}",
                                candidate.display()
                            ),
                        )
                        .fix_hint("Choose a different output directory or prefix."));
                    }
                    if metadata.is_dir() {
                        return Err(BkError::usage(
                            "INVALID_PATH",
                            format!(
                                "Picking preview output path is a directory: {}",
                                candidate.display()
                            ),
                        ));
                    }
                }
                let target = resolve_output_path(self.config, &candidate)?;
                if input_path.is_some_and(|input| input == target) {
                    return Err(BkError::usage(
                        "INVALID_PATH",
                        format!(
                            "Refusing to overwrite the picking options source file {}",
                            target.display()
                        ),
                    )
                    .fix_hint("Choose a different output directory or prefix."));
                }
            }
        }
        params["out_dir"] = json!(canonical.display().to_string());
        Ok(())
    }

    fn edit(&self, head: &Head, kind: &str, code: &str, params: Value) -> Result<Value, BkError> {
        let operation = json!({"kind":kind,"version":1,"params":params});
        let id = request_id();
        self.store.begin_request(
            &self.lock,
            BeginRequest::new(&id, head.expected(), operation.clone()),
        )?;
        let reply = match sync_mutation(
            self.adapter,
            self.session,
            "script.run",
            json!({"code":code,"params":params}),
            true,
        ) {
            Ok(value) => value,
            Err(error) => {
                if !error.uncertain {
                    self.store.discard_intent(&self.lock, &id)?;
                }
                return Err(error);
            }
        };
        let uncertain = |err: BkError| {
            BkError::uncertain("PUBLICATION_UNCERTAIN", format!("The live edit ran but publication could not be confirmed: {}",err.message))
                .with_commit(commit_state("uncertain"))
                .fix_hint(format!("Do not repeat the edit. Check `bk history` and `bk inspect`. If pending, run `bk sync --reconcile {id}` to keep the live scene."))
        };
        let report = script_result(reply).map_err(uncertain)?;
        if let Err(error) = check_selection(&report) {
            self.store.discard_intent(&self.lock, &id)?;
            return Err(error);
        }
        let (dimensions, next) = (|| {
            let inspection = inspect_scene(self.adapter, self.session)?;
            let dimensions = inspection["dimensions"].clone();
            let next = self.capture(head, operation, inspection, Vec::new(), None, &id)?;
            Ok((dimensions, next))
        })()
        .map_err(uncertain)?;
        let mut out = status(&next);
        out["result"] = report;
        out["dimensions"] = dimensions;
        Ok(out)
    }

    fn run_script(&self, head: &Head, script_path: &Path, params: Value) -> Result<Value, BkError> {
        let root = script_path
            .parent()
            .ok_or_else(|| BkError::usage("INVALID_PATH", "Script path has no parent directory"))?;
        let operation = json!({
            "kind": "script",
            "version": 1,
            "params": {
                "path": script_path.display().to_string(),
                "overrides": params.clone(),
            },
        });
        let gaps = vec![Gap::native(
            "Trusted Psychoscript execution is not a replayable modeling operation",
        )];
        let id = request_id();
        let mut begin = BeginRequest::new(&id, head.expected(), operation.clone());
        begin.gaps = gaps.clone();
        self.store.begin_request(&self.lock, begin)?;
        let reply = match sync_mutation(
            self.adapter,
            self.session,
            "script.run",
            json!({
                "path": script_path.display().to_string(),
                "root": root.display().to_string(),
                "params": params,
            }),
            true,
        ) {
            Ok(value) => value,
            Err(mut error) => {
                if matches!(
                    error.code.as_str(),
                    "VALIDATION_ERROR"
                        | "PARSE_ERROR"
                        | "UNKNOWN_COMMAND"
                        | "NOT_FOUND"
                        | "SESSION_NOT_RUNNING"
                ) {
                    self.store.discard_intent(&self.lock, &id)?;
                    if error.commit.is_none() {
                        error.commit = Some(commit_state("none"));
                    }
                    return Err(error);
                }
                let rolled_back = error
                    .details
                    .as_ref()
                    .and_then(|details| details.get("rolled_back"))
                    .and_then(Value::as_bool);
                if rolled_back == Some(true) {
                    self.store.discard_intent(&self.lock, &id)?;
                    error.commit = Some(commit_state("rolled_back"));
                    return Err(error);
                }
                if rolled_back == Some(false) {
                    error.commit = Some(commit_state("partial"));
                } else {
                    error.uncertain = true;
                    error.exit_code = EXIT_UNCERTAIN;
                    error.commit = Some(commit_state("uncertain"));
                }
                error.fix_hint = Some(format!(
                    "Do not repeat the script run. Check `bk history` and `bk inspect`; if pending, confirm the session is idle and run `bk sync --reconcile {id}`."
                ));
                return Err(error);
            }
        };
        let uncertain = |err: BkError| {
            BkError::uncertain(
                "PUBLICATION_UNCERTAIN",
                format!(
                    "The script ran but publication could not be confirmed: {}",
                    err.message
                ),
            )
            .with_commit(commit_state("uncertain"))
            .fix_hint(format!(
                "Do not repeat the script run. Check `bk history` and `bk inspect`. If pending, run `bk sync --reconcile {id}` to keep the live scene."
            ))
        };
        let result = script_result(reply).map_err(uncertain)?;
        let (dimensions, next) = (|| {
            let inspection = inspect_scene(self.adapter, self.session)?;
            let dimensions = inspection["dimensions"].clone();
            let next = self.capture(head, operation, inspection, gaps, None, &id)?;
            Ok((dimensions, next))
        })()
        .map_err(uncertain)?;
        let mut out = status(&next);
        out["result"] = result;
        out["dimensions"] = dimensions;
        Ok(out)
    }

    fn check_out(&self, head: &Head, command: Model) -> Result<Value, BkError> {
        let expected = head.expected();
        let next = match command {
            Model::Branch { name, from } => {
                let request = match from {
                    Some(id) => CreateBranchRequest::from_revision(expected, name, id),
                    None => CreateBranchRequest::new(expected, name),
                };
                self.store.create_branch(&self.lock, request)?
            }
            Model::Switch { name } => self
                .store
                .switch_branch(&self.lock, SwitchBranchRequest::new(expected, name))?,
            Model::Undo { revision } => {
                let revision = match revision {
                    Some(id) => id,
                    None => self
                        .store
                        .revision(head.head.as_deref().unwrap())?
                        .parent
                        .ok_or_else(|| {
                            BkError::state("NO_PARENT", "Already at the initial revision")
                        })?,
                };
                self.store
                    .restore(&self.lock, RestoreRequest::new(expected, revision))?
            }
            _ => unreachable!(),
        };
        let mut out = status(&next);
        if next.head != head.head {
            let path = self.store.blend_path(next.head.as_deref().unwrap())?;
            let working = self.store.root().join("working.blend");
            std::fs::copy(&path, &working)
                .map_err(|e| io_error(format!("Could not stage revision: {e}")))
                .and_then(|_| {
                    sync_mutation(
                        self.adapter,
                        self.session,
                        "session.open",
                        json!({"path":working}),
                        true,
                    )
                })
                .map_err(|mut e| {
                    e.commit = Some(commit_state("committed"));
                    e.fix_hint = Some(format!(
                        "History changed. Reopen {} before editing.",
                        path.display()
                    ));
                    e.data = out.clone();
                    e
                })?;
        }
        out["dimensions"] = self
            .store
            .revision(next.head.as_deref().unwrap())?
            .inspection["dimensions"]
            .clone();
        Ok(out)
    }

    fn read_report(&self, code: &str, params: Value, sequence: u64) -> Result<Value, BkError> {
        let mut report = script_result(sync_read(
            self.adapter,
            self.session,
            "script.run",
            json!({"code": code, "params": params}),
        )?)?;
        check_script_report(&report, "INVALID_PARAMS", "Scene query failed")?;
        report["sequence"] = json!(sequence);
        Ok(report)
    }

    fn read_report_isolated(
        &self,
        code: &str,
        params: Value,
        sequence: u64,
    ) -> Result<Value, BkError> {
        if self.config.force_no_start {
            return Err(BkError::state(
                "NO_START",
                "Isolated read-only queries require starting a disposable session",
            ));
        }
        let temp = tempfile::tempdir().map_err(|e| io_error(e.to_string()))?;
        let blend = temp.path().join("query.blend");
        crate::scene::save_copy(self.adapter, self.session, &blend)?;
        let mut report = crate::scene::with_copy(self.adapter, &blend, |isolated, session| {
            script_result(sync_mutation(
                isolated,
                session,
                "script.run",
                json!({"code": code, "params": params}),
                true,
            )?)
        })?;
        check_script_report(&report, "INVALID_PARAMS", "Scene query failed")?;
        if let Some(obj) = report.as_object_mut() {
            obj.insert("sequence".to_string(), json!(sequence));
        }
        Ok(report)
    }

    fn phase4_read_only(&self, command: &Model, sequence: u64) -> Result<Option<Value>, BkError> {
        let params = match command {
            Model::Rig { action, options } => {
                if !matches!(action.as_str(), "inspect" | "measure") {
                    return Ok(None);
                }
                Some((RIG_JS, phase4_params(command.name(), action, options)?))
            }
            Model::Skin { action, options } => {
                if !matches!(action.as_str(), "inspect" | "audit") {
                    return Ok(None);
                }
                Some((SKIN_JS, phase4_params(command.name(), action, options)?))
            }
            Model::Pose { action, options } => {
                if !command.is_read_only() {
                    return Ok(None);
                }
                match action.as_str() {
                    "library_list" => {
                        let params = phase4_params(command.name(), action, options)?;
                        let dir = pose_library_dir(self.config, &params)?;
                        let mut names = Vec::new();
                        if dir.is_dir() {
                            for entry in fs::read_dir(&dir).map_err(|e| {
                                io_error(format!("Could not list pose library: {e}"))
                            })? {
                                let entry = entry
                                    .map_err(|e| io_error(format!("Pose library read: {e}")))?;
                                let fname = entry.file_name().to_string_lossy().into_owned();
                                if let Some(base) = fname.strip_suffix(".pose.json") {
                                    if valid_pose_name(base) && entry.path().is_file() {
                                        names.push(base.to_owned());
                                    }
                                }
                            }
                        }
                        names.sort();
                        return Ok(Some(json!({
                            "ok": true, "action": "library_list",
                            "library": dir.display().to_string(),
                            "poses": names, "sequence": sequence,
                        })));
                    }
                    "library_save" => {
                        let params = phase4_params(command.name(), action, options)?;
                        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                        pose_library_file(self.config, &params, name)?;
                        let mut capture = params.clone();
                        capture["action"] = json!("capture_pose");
                        let report = self.read_report_isolated(POSE_JS, capture, sequence)?;
                        let pose = report.get("pose").cloned().ok_or_else(|| {
                            BkError::state(
                                "INVALID_POSE",
                                "Pose capture script did not return a pose object",
                            )
                        })?;
                        let path = write_pose_library_entry(self.config, &params, name, pose)?;
                        return Ok(Some(json!({
                            "ok": true, "action": "library_save", "name": name,
                            "library": pose_library_dir(self.config, &params)?.display().to_string(),
                            "path": path.display().to_string(), "saved": true,
                            "sequence": sequence,
                        })));
                    }
                    _ => Some((POSE_JS, phase4_params(command.name(), action, options)?)),
                }
            }
            Model::Keyframe { action, options } => {
                if action != "inspect" {
                    return Ok(None);
                }
                Some((KEYFRAME_JS, phase4_params(command.name(), action, options)?))
            }
            Model::Clip { action, options } => {
                if !matches!(action.as_str(), "inspect" | "measure" | "foot_slide") {
                    return Ok(None);
                }
                Some((CLIP_JS, phase4_params(command.name(), action, options)?))
            }
            Model::Sim { action, options } => {
                if !matches!(action.as_str(), "inspect" | "verify" | "replay" | "gate") {
                    return Ok(None);
                }
                Some((SIM_JS, phase4_params(command.name(), action, options)?))
            }
            _ => None,
        };
        match params {
            Some((code, params)) => self.read_report_isolated(code, params, sequence).map(Some),
            None => Ok(None),
        }
    }

    fn apply(&self, command: Model, expected: Option<u64>) -> Result<Value, BkError> {
        let mut head = self.store.head()?;
        if expected.is_some_and(|n| n != head.sequence) {
            return Err(
                BkError::state("STALE_HEAD", "The selected revision changed")
                    .details(status(&head))
                    .fix_hint("Check `bk history` and review the latest scene."),
            );
        }
        if let Model::Validate { check, options } = &command {
            let mut params = parse_json_object(options, "validation options", &mut false)?;
            if params.get("op").is_some() {
                return Err(BkError::usage(
                    "INVALID_ARGUMENT",
                    "Pass the check as a positional argument only",
                ));
            }
            params["op"] = json!(if check == "all" { "validate" } else { check });
            return self.read_report(VALIDATION, params, head.sequence);
        }
        if let Model::Select { target, selection } = &command {
            let selector = parse_json_object(selection, "selection", &mut false)?;
            let params = json!({"action":"preview","target":target,"selection":selector});
            let mut report = script_result(sync_read(
                self.adapter,
                self.session,
                "script.run",
                json!({"code":EDIT,"params":params}),
            )?)?;
            check_selection(&report)?;
            report["sequence"] = json!(head.sequence);
            return Ok(report);
        }
        if let Model::Picking { action, options } = &command {
            return self.picking(action, options, head.sequence);
        }
        if let Some(value) = self.phase4_read_only(&command, head.sequence)? {
            return Ok(value);
        }
        if let Model::Codegen {
            variant,
            out,
            force,
        } = &command
        {
            let resolved = self.store.resolve_history_name(&self.lock, variant)?;
            let outcome = crate::codegen::generate_with_context(
                &resolved.records,
                resolved.empty_start,
                resolved.branch.as_deref(),
            );
            let out_path = validate_codegen_output(self.config, out)?;
            let written = outcome.script.is_some();
            if let Some(script) = outcome.script.as_deref() {
                crate::codegen::write_script(&out_path, script, *force)?;
            }
            return Ok(json!({
                "variant": variant,
                "source": {"kind": resolved.source.kind(), "name": resolved.source.name()},
                "branch": resolved.branch,
                "tip": resolved.tip,
                "empty_start": resolved.empty_start,
                "out": if written { json!(out_path.display().to_string()) } else { Value::Null },
                "written": written,
                "report": outcome.report,
            }));
        }
        let part_operation = match &command {
            Model::Parts { op, part, options } => Some((PARTS, op, part, options)),
            Model::Uv { op, part, options } => Some((UV, op, part, options)),
            Model::Material { op, part, options } => Some((MATERIAL, op, part, options)),
            _ => None,
        };
        if let Some((code, op, part, options)) = part_operation {
            if command.is_read_only() {
                let params = part_params(command.name(), op, part, options.as_deref())?;
                return self.read_report(code, params, head.sequence);
            }
        }
        let pending = self.store.pending_requests()?;
        if !matches!(
            command,
            Model::History { .. } | Model::Sync { reconcile: Some(_) }
        ) {
            if let Some(intent) = pending.first() {
                return Err(BkError::state("REQUEST_PENDING", "An interrupted edit needs review before further modeling")
                    .fix_hint(format!("After confirming the session is idle, inspect it and run `bk sync --reconcile {}` to preserve its current state.",intent.request_id)));
            }
        }
        if let Model::History { branch, revision } = &command {
            let selected = match (branch, revision) {
                (Some(_), Some(_)) => {
                    return Err(BkError::usage(
                        "CONFLICTING_ARGUMENTS",
                        "history accepts either --branch or --revision, not both",
                    ))
                }
                (Some(name), None) => Some(
                    self.store
                        .resolve_history(&self.lock, HistorySource::Branch(name.clone()))?,
                ),
                (None, Some(id)) => Some(
                    self.store
                        .resolve_history(&self.lock, HistorySource::Revision(id.clone()))?,
                ),
                (None, None) => None,
            };
            if let Some(resolved) = selected {
                return Ok(json!({
                    "source": {"kind": resolved.source.kind(), "name": resolved.source.name()},
                    "branch": resolved.branch,
                    "tip": resolved.tip,
                    "start": resolved.start,
                    "empty_start": resolved.empty_start,
                    "ancestry": ancestry_entries(&resolved.records),
                    "workspace": status(&head),
                }));
            }
            let records = self.store.active_ancestry()?;
            let start = records.first().and_then(|record| record.start.clone());
            let mut out = status(&head);
            out["pending"] = Value::Array(
                pending
                    .into_iter()
                    .map(|p| json!({"request_id":p.request_id,"operation":p.operation}))
                    .collect(),
            );
            out["start"] = json!(start);
            out["empty_start"] = json!(start.as_ref().is_some_and(StartEvidence::is_empty));
            out["ancestry"] = Value::Array(ancestry_entries(&records));
            return Ok(out);
        }
        let live = inspect_scene(self.adapter, self.session)?;
        if let Model::Sync { reconcile } = &command {
            let mut missing = Vec::new();
            if let Some(rev) = &head.head {
                let old = self.store.revision(rev)?;
                let current: std::collections::HashSet<_> = live["parts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|part| &part["id"])
                    .collect();
                for part in old.inspection["parts"].as_array().into_iter().flatten() {
                    if !part["id"].is_null() && !current.contains(&part["id"]) {
                        missing.push(part["id"].clone());
                    }
                }
            }
            let duplicates = live["duplicate_ids"].clone();
            let next = if let Some(id) = reconcile {
                self.store
                    .check_reconcile(&self.lock, id, &head.expected())?;
                self.capture_reconciled(
                    &head,
                    id,
                    json!({"kind":"sync"}),
                    live,
                    vec![Gap::native("Unrecorded session changes")],
                )?
            } else {
                self.capture(
                    &head,
                    json!({"kind":"sync"}),
                    live,
                    vec![Gap::native("Unrecorded session changes")],
                    None,
                    &request_id(),
                )?
            };
            let mut out = status(&next);
            out["missing_ids"] = json!(missing);
            out["duplicate_ids"] = duplicates;
            return Ok(out);
        }
        if let Some(rev) = &head.head {
            let record = self.store.revision(rev)?;
            check_live(
                self.adapter,
                self.session,
                self.no_start,
                &self.store,
                &record,
                &live,
            )?;
        }
        let baseline = |head: &Head| {
            if head.head.is_some() {
                return Ok(head.clone());
            }
            let start = self.store.baseline_start(
                &self.lock,
                &live,
                &crate::runtime::commands::start_fingerprint(self.adapter, self.session, &live)?,
            )?;
            self.capture(
                head,
                json!({"kind":"baseline"}),
                live.clone(),
                start.gaps,
                Some(start.evidence),
                &request_id(),
            )
        };
        let kind = command.name();
        let labels = |spec: &str| parse_json_object(spec, "labels", &mut false);
        let glb = include_str!("../scripts/glb.js");
        match command {
            Model::Chair {
                rebuild_as,
                seat_width,
                seat_height,
                backrest_angle,
                leg_style,
                material,
            } => {
                let mut params = json!({
                    "seat_width":0.46, "seat_height":0.46, "backrest_angle":12,
                    "leg_style":"splayed", "material":"wood"
                });
                let mut from = None;
                if rebuild_as.is_some() {
                    for record in self.store.active_ancestry()? {
                        match record.operation["kind"].as_str() {
                            Some("chair") => {
                                from = record.parent;
                                params = record.operation["params"].clone();
                            }
                            Some("backrest") => {
                                params["backrest_angle"] =
                                    record.operation["params"]["backrest_angle"].clone()
                            }
                            _ => {}
                        }
                    }
                    if from.is_none() {
                        return Err(BkError::state(
                            "NO_CHAIR",
                            "This branch has no recorded chair to rebuild",
                        ));
                    }
                }
                for (key, value, range) in [
                    ("seat_width", seat_width, 0.34..=0.62),
                    ("seat_height", seat_height, 0.36..=0.56),
                    ("backrest_angle", backrest_angle, 0.0..=30.0),
                ] {
                    if let Some(value) = value {
                        if !range.contains(&value) {
                            return Err(BkError::usage(
                                "INVALID_ARGUMENT",
                                format!("{key} must be in {range:?}; use meters and degrees"),
                            ));
                        }
                        params[key] = json!(value);
                    }
                }
                if let Some(style) = leg_style {
                    params["leg_style"] = style.into();
                }
                if let Some(preset) = material {
                    params["material"] = preset.into();
                }
                if let Some(name) = rebuild_as {
                    self.check_out(&head, Model::Branch { name, from })?;
                    head = self.store.head()?;
                }
                self.edit(
                    &baseline(&head)?,
                    kind,
                    include_str!("../scripts/chair.js"),
                    params,
                )
            }
            Model::Backrest { angle } => self.edit(
                &baseline(&head)?,
                kind,
                include_str!("../scripts/backrest.js"),
                json!({"backrest_angle":angle}),
            ),
            Model::Motion { clip } => {
                let params = parse_json_object(&clip, "motion clip", &mut false)?;
                self.edit(
                    &baseline(&head)?,
                    kind,
                    include_str!("../scripts/motion.js"),
                    params,
                )
            }
            Model::Rig { action, options } => {
                let params = phase4_params(kind, &action, &options)?;
                self.edit(&baseline(&head)?, kind, RIG_JS, params)
            }
            Model::Skin { action, options } => {
                let params = phase4_params(kind, &action, &options)?;
                self.edit(&baseline(&head)?, kind, SKIN_JS, params)
            }
            Model::Pose { action, options } => {
                let mut params = phase4_params(kind, &action, &options)?;
                if action == "library_load" {
                    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                    let path = pose_library_file(self.config, &params, name)?;
                    let bytes = fs::read(&path).map_err(|e| {
                        if e.kind() == std::io::ErrorKind::NotFound {
                            BkError::new(
                                "POSE_NOT_FOUND",
                                format!("Pose library entry {name:?} does not exist"),
                                EXIT_NOT_FOUND,
                            )
                        } else {
                            io_error(format!("Could not read pose library entry: {e}"))
                        }
                    })?;
                    let doc: Value = serde_json::from_slice(&bytes).map_err(|e| {
                        BkError::state(
                            "INVALID_POSE",
                            format!("Corrupt pose library file {}: {e}", path.display()),
                        )
                    })?;
                    let pose = doc.get("pose").cloned().unwrap_or(doc);
                    if !pose.is_object() {
                        return Err(BkError::state(
                            "INVALID_POSE",
                            format!("Pose library entry {name:?} has no pose object"),
                        ));
                    }
                    params["pose"] = pose;
                }
                self.edit(&baseline(&head)?, kind, POSE_JS, params)
            }
            Model::Keyframe { action, options } => {
                let params = phase4_params(kind, &action, &options)?;
                self.edit(&baseline(&head)?, kind, KEYFRAME_JS, params)
            }
            Model::Clip { action, options } => {
                let params = phase4_params(kind, &action, &options)?;
                self.edit(&baseline(&head)?, kind, CLIP_JS, params)
            }
            Model::Sim { action, options } => {
                let params = phase4_params(kind, &action, &options)?;
                self.edit(&baseline(&head)?, kind, SIM_JS, params)
            }
            Model::Geometry { op, part, options } => {
                let params = part_params(kind, &op, &part, Some(&options))?;
                self.edit(&baseline(&head)?, kind, GEOMETRY, params)
            }
            Model::Pattern { op, part, options } => {
                let params = part_params(kind, &op, &part, Some(&options))?;
                self.edit(&baseline(&head)?, kind, PATTERN, params)
            }
            Model::Parts { op, part, options } => {
                let params = part_params(kind, &op, &part, options.as_deref())?;
                self.edit(&baseline(&head)?, kind, PARTS, params)
            }
            Model::Material { op, part, options } => {
                let params = part_params(kind, &op, &part, options.as_deref())?;
                self.edit(&baseline(&head)?, kind, MATERIAL, params)
            }
            Model::Uv { op, part, options } => {
                let params = part_params(kind, &op, &part, options.as_deref())?;
                self.edit(&baseline(&head)?, kind, UV, params)
            }
            Model::Edit {
                action,
                target,
                options,
            } => {
                let mut params = parse_json_object(&options, "edit options", &mut false)?;
                if params.get("target").is_some() || params.get("action").is_some() {
                    return Err(BkError::usage(
                        "INVALID_ARGUMENT",
                        "Pass the action and target as positional arguments only",
                    ));
                }
                params["action"] = action.into();
                params["target"] = target.into();
                self.edit(&baseline(&head)?, kind, EDIT, params)
            }
            Model::Import { path, labels: spec } => {
                let path = resolve_existing_path(&path)?;
                if !path.is_file()
                    || path
                        .extension()
                        .is_none_or(|ext| !ext.eq_ignore_ascii_case("glb"))
                {
                    return Err(BkError::usage("INVALID_PATH", "Expected a .glb file"));
                }
                let labels = spec.as_deref().map(labels).transpose()?;
                if let Some(prepared) = crate::scene::prepare_character_import(&path)? {
                    let import_path = prepared.import_path.display().to_string();
                    let params = json!({
                        "action": "import",
                        "path": path,
                        "import_path": import_path,
                        "character": prepared.params.clone(),
                        "labels": labels,
                    });
                    let outcome = self.edit(&baseline(&head)?, kind, glb, params);
                    drop(prepared);
                    return outcome;
                }
                let mut params = json!({"action":"import","path":path,"labels":labels});
                if let Some(timing) = motion_timing(&path) {
                    params["timing"] = timing;
                }
                self.edit(&baseline(&head)?, kind, glb, params)
            }
            Model::Label { labels: spec } => {
                let params = json!({"action":"label","labels":labels(&spec)?});
                self.edit(&baseline(&head)?, kind, glb, params)
            }
            Model::Run { path, set } => {
                let script_path = validate_run_script(self.config, &path)?;
                let overrides = crate::codegen::parse_run_overrides(&script_path, &set)?;
                self.run_script(&baseline(&head)?, &script_path, Value::Object(overrides))
            }
            Model::Switch { .. } | Model::Branch { .. } | Model::Undo { .. } => {
                self.check_out(&baseline(&head)?, command)
            }
            Model::History { .. }
            | Model::Sync { .. }
            | Model::Select { .. }
            | Model::Validate { .. }
            | Model::Picking { .. }
            | Model::Codegen { .. } => {
                unreachable!()
            }
        }
    }
}

pub(crate) fn check_live(
    adapter: &BaAdapter,
    session: &str,
    no_start: bool,
    store: &HistoryStore,
    record: &crate::history::RevisionRecord,
    live: &Value,
) -> Result<(), BkError> {
    let changed = || -> Result<bool, BkError> {
        let id = &record.request_id;
        let info = sync_read(adapter, session, "session.info", json!({}))?;
        let diff = if info["snapshots"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["name"] == *id))
        {
            sync_read(adapter, session, "snapshot.diff", json!({"name":id}))?
        } else {
            if no_start {
                return Err(BkError::state("NO_START", "Checking a reopened scene requires a disposable session. Retry without --no-start."));
            }
            let temp = tempfile::tempdir().map_err(|e| io_error(e.to_string()))?;
            let copy = temp.path().join("live.blend");
            crate::scene::save_copy(adapter, session, &copy)?;
            let published = store.blend_path(&record.revision)?;
            crate::scene::with_copy(adapter, &published, |isolated, name| {
                sync_mutation(isolated, name, "snapshot.save", json!({"name":id}), true)?;
                sync_mutation(isolated, name, "session.open", json!({"path":copy}), true)?;
                sync_read(isolated, name, "snapshot.diff", json!({"name":id}))
            })?
        };
        Ok(["added", "changed", "removed"]
            .iter()
            .any(|key| diff["summary"][*key] != 0))
    };
    if record.inspection != *live || changed()? {
        return Err(BkError::state("UNTRACKED_CHANGES", "Live scene differs from its published revision. Inspect it and run `bk sync` to preserve changes.")
            .fix_hint("Inspect the scene and run `bk sync` to preserve the changes before editing."));
    }
    Ok(())
}

pub fn run(config: &Config, command: Model, expected: Option<u64>) -> CommandResult {
    with_session(config, command.name(), |adapter, session, meta| {
        let scene = Scene {
            config,
            adapter,
            session,
            no_start: config.force_no_start,
            lock: acquire_writer_lock(config, session, None)?,
            store: HistoryStore::open(config, session)?,
        };
        let read = command.is_read_only();
        let mut result = CommandResult::success(meta, scene.apply(command, expected)?);
        if !read {
            result.commit = commit_state("committed");
            crate::live::refresh(config, adapter, session, &mut result);
        }
        Ok(result)
    })
}

fn request_id() -> String {
    format!(
        "bk-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_canon_number_matches_js_number_formatting() {
        for (value, expected) in [
            (0.0, "0"),
            (-0.0, "0"),
            (1e-7, "1e-7"),
            (-1e-7, "-1e-7"),
            (1e-6, "0.000001"),
            (-1e-6, "-0.000001"),
            (1e-9, "1e-9"),
            (0.000000123456789, "1.23e-7"),
            (-0.000000123456789, "-1.23e-7"),
            (0.000001234, "0.000001234"),
            (1.5707963705062866, "1.570796371"),
            (4.999999999999999e-10, "0"),
            (-4.999999999999999e-10, "0"),
            (5e-10, "1e-9"),
            (-5e-10, "0"),
            (1.0000000005, "1.000000001"),
            (-1.0000000005, "-1"),
            (0.49999999999999994, "0.5"),
            (20001573445170.562, "20001573445170.562"),
            (784123763260120.2, "784123763260120.2"),
            (1e20, "99999999999999980000"),
            (-1e20, "-99999999999999980000"),
            (1e21, "1e+21"),
            (-1e21, "-1e+21"),
        ] {
            assert_eq!(js_canon_number(value), expected, "value={value:?}");
        }
    }
}
