use crate::runtime::protocol::{BkError, EXPECTED_BA_VERSION};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use super::common::{
    open_blend, optimize_action, run_script, save_blend, start_fresh, with_isolated, GLB_SCRIPT,
};
use super::formats::{parse_glb, GlbImage, GlbNode, GlbReport};
use super::profiles::{
    game_preserve_uv_seams, GAME_COLLISION_GRID_RESOLUTION, GAME_COLLISION_PROMISE,
    GAME_MAX_BOUNDS_ERROR_RATIO, GAME_MAX_COLLISION_HIT_MISMATCH_RATIO,
    GAME_MAX_SURFACE_ERROR_RATIO, GAME_MAX_TEXTURE_PX, GAME_MAX_TRIANGLES, GAME_MIN_PART_TRIANGLES,
    GAME_PRESERVE_BOUNDARIES, GAME_PRESERVE_SHARP, GAME_WELD_DUPLICATE_VERTICES,
    PINNED_BAKU_COMMIT, PINNED_BLENDER_VERSION,
};
use super::sha256;

pub const GAME_OPTIMIZATION_SCHEMA: &str = "bk.delivery.game/1";

pub struct GameRoleInput<'a> {
    pub adapter_path: &'a Path,
    pub base_glb_path: &'a Path,
    pub base_raw: &'a GlbReport,
    pub base_sha256: &'a str,
    pub base_bytes: u64,
    pub base_relative_path: &'a str,
    pub base_diagonal_m: f64,
    pub artifact_path: &'a Path,
    pub artifact_relative_path: &'a str,
    pub work_dir: &'a Path,
    pub role: &'a str,
    pub lod: Option<u32>,
    pub ratio: f64,
    pub target_parts: &'a [String],
    pub freeze_runtime_version: &'a str,
    pub runtime_identity: &'a Value,
}

pub struct GameArtifact {
    pub lod: Option<u32>,
    pub relative_path: String,
    pub sha256: String,
    pub bytes: u64,
    pub raw: GlbReport,
    pub export_report: Value,
    pub derive_report: Value,
    pub verify_report: Value,
    pub derivation: Value,
    pub part_mapping: Vec<Value>,
}

pub struct GameRoleFailure {
    pub lod: Option<u32>,
    pub stage: String,
    pub message: String,
    pub details: Value,
    pub derive_report: Option<Value>,
    pub verify_report: Option<Value>,
}

pub struct GameRoleOutcome {
    pub artifact: Option<GameArtifact>,
    pub failure: Option<GameRoleFailure>,
}

enum DeriveRun {
    Completed { report: Value, export: Value },
    Rejected(Value),
}

fn role_failure(
    input: &GameRoleInput<'_>,
    stage: &str,
    message: impl Into<String>,
    details: Value,
    derive_report: Option<Value>,
    verify_report: Option<Value>,
) -> GameRoleOutcome {
    GameRoleOutcome {
        artifact: None,
        failure: Some(GameRoleFailure {
            lod: input.lod,
            stage: stage.to_string(),
            message: message.into(),
            details,
            derive_report,
            verify_report,
        }),
    }
}

fn error_failure(
    input: &GameRoleInput<'_>,
    stage: &str,
    err: BkError,
    derive_report: Option<Value>,
    verify_report: Option<Value>,
) -> GameRoleOutcome {
    role_failure(
        input,
        stage,
        err.message.clone(),
        json!({
            "code": err.code,
            "fix_hint": err.fix_hint,
            "details": err.details,
        }),
        derive_report,
        verify_report,
    )
}

fn expected_parameters(input: &GameRoleInput<'_>) -> Value {
    json!({
        "action": "derive",
        "kind": input.role,
        "ratio": input.ratio,
        "level": input.lod.map(Value::from).unwrap_or(Value::Null),
        "min_part_triangles": GAME_MIN_PART_TRIANGLES,
        "preserve_boundaries": GAME_PRESERVE_BOUNDARIES,
        "preserve_sharp": GAME_PRESERVE_SHARP,
        "preserve_uv_seams": game_preserve_uv_seams(input.role),
        "weld_duplicate_vertices": GAME_WELD_DUPLICATE_VERTICES,
        "max_bounds_error_ratio": GAME_MAX_BOUNDS_ERROR_RATIO,
        "max_surface_error_ratio": GAME_MAX_SURFACE_ERROR_RATIO,
        "max_collision_hit_mismatch_ratio": GAME_MAX_COLLISION_HIT_MISMATCH_RATIO,
        "units": "meters",
        "axes": { "up": "Z", "width": "X", "front": "-Y" },
        "method": "ba.mesh.decimate",
        "decimate_type": "COLLAPSE",
        "device": "CPU",
    })
}

fn derive_script_params(input: &GameRoleInput<'_>) -> Value {
    json!({
        "action": "derive",
        "kind": input.role,
        "ratio": input.ratio,
        "level": input.lod.map(Value::from).unwrap_or(Value::Null),
        "parent": {
            "sha256": input.base_sha256,
            "bytes": input.base_bytes,
            "path": input.base_relative_path,
        },
        "min_part_triangles": GAME_MIN_PART_TRIANGLES,
        "preserve_boundaries": GAME_PRESERVE_BOUNDARIES,
        "preserve_sharp": GAME_PRESERVE_SHARP,
        "preserve_uv_seams": game_preserve_uv_seams(input.role),
        "weld_duplicate_vertices": GAME_WELD_DUPLICATE_VERTICES,
        "max_bounds_error_ratio": GAME_MAX_BOUNDS_ERROR_RATIO,
        "max_surface_error_ratio": GAME_MAX_SURFACE_ERROR_RATIO,
        "max_collision_hit_mismatch_ratio": GAME_MAX_COLLISION_HIT_MISMATCH_RATIO,
    })
}

fn verify_script_params(
    input: &GameRoleInput<'_>,
    expected: &Value,
    sha256: &str,
    bytes: u64,
) -> Value {
    json!({
        "action": "verify",
        "kind": input.role,
        "expected": expected,
        "artifact": {
            "sha256": sha256,
            "bytes": bytes,
            "path": input.artifact_relative_path,
        },
    })
}

pub fn build_game_role(input: &GameRoleInput<'_>) -> GameRoleOutcome {
    if input.artifact_path.exists() {
        return role_failure(
            input,
            "staging",
            "Staged optimizer artifact path already exists",
            json!({ "path": input.artifact_path.display().to_string() }),
            None,
            None,
        );
    }
    if let Some(parent) = input.artifact_path.parent() {
        if let Err(err) = fs::create_dir_all(parent) {
            return role_failure(
                input,
                "staging",
                format!("Could not create optimizer artifact directory: {err}"),
                json!({ "path": parent.display().to_string() }),
                None,
                None,
            );
        }
    }
    let tag = if input.role == "lod" {
        format!("lod{}", input.lod.unwrap_or(1))
    } else {
        input.role.to_string()
    };
    let role_work = input.work_dir.join(format!("opt-{tag}"));
    if let Err(err) = fs::create_dir_all(&role_work) {
        return role_failure(
            input,
            "staging",
            format!("Could not create optimizer work directory: {err}"),
            json!({ "path": role_work.display().to_string() }),
            None,
            None,
        );
    }
    let blend_path = role_work.join("import.blend");
    let derive_params = derive_script_params(input);
    let derive_run = with_isolated(input.adapter_path, |isolated| {
        start_fresh(isolated)?;
        let import = run_script(
            isolated,
            "x",
            GLB_SCRIPT,
            json!({ "action": "import", "path": input.base_glb_path }),
            true,
        )?;
        if import["action"].as_str() != Some("import") {
            return Err(BkError::state(
                "OPTIMIZE_IMPORT_FAILED",
                "GLB import did not return an import report",
            ));
        }
        save_blend(isolated, &blend_path)?;
        open_blend(isolated, &blend_path)?;
        let report = optimize_action(isolated, "x", derive_params, true)?;
        if report["ok"].as_bool() != Some(true) {
            return Ok(DeriveRun::Rejected(report));
        }
        let export = run_script(
            isolated,
            "x",
            GLB_SCRIPT,
            json!({ "action": "export", "path": input.artifact_path }),
            true,
        )?;
        if export["action"].as_str() != Some("export") {
            return Err(BkError::state(
                "OPTIMIZE_EXPORT_FAILED",
                "GLB export did not return an export report",
            ));
        }
        Ok(DeriveRun::Completed { report, export })
    });
    let (derive_report, export_report) = match derive_run {
        Ok(DeriveRun::Rejected(report)) => {
            let message = report["error"]["message"]
                .as_str()
                .filter(|text| !text.trim().is_empty())
                .unwrap_or("Optimizer rejected the derivation")
                .to_string();
            let reason = report["error"]["code"]
                .as_str()
                .unwrap_or("OPTIMIZATION_REJECTED")
                .to_string();
            let details = json!({
                "available": false,
                "reason": reason,
                "optimizer": report.clone(),
            });
            return role_failure(input, "derive", message, details, Some(report), None);
        }
        Ok(DeriveRun::Completed { report, export }) => (report, export),
        Err(err) => return error_failure(input, "derive", err, None, None),
    };
    if !input.artifact_path.is_file() {
        return role_failure(
            input,
            "export",
            "Optimizer export did not produce the staged artifact",
            json!({ "path": input.artifact_path.display().to_string() }),
            Some(derive_report),
            None,
        );
    }
    let (sha256, bytes) = match sha256::hash_file(input.artifact_path) {
        Ok(result) => result,
        Err(err) => {
            return role_failure(
                input,
                "binding",
                format!("Could not hash staged derived GLB: {err}"),
                json!({ "path": input.artifact_path.display().to_string() }),
                Some(derive_report),
                None,
            )
        }
    };
    let raw = match parse_glb(input.artifact_path) {
        Ok(raw) => raw,
        Err(err) => {
            return role_failure(
                input,
                "raw-parse",
                format!("Could not parse staged derived GLB: {}", err.message),
                json!({ "path": input.artifact_path.display().to_string() }),
                Some(derive_report),
                None,
            )
        }
    };
    let verify_params = verify_script_params(input, &derive_report, &sha256, bytes);
    let verify = with_isolated(input.adapter_path, |isolated| {
        start_fresh(isolated)?;
        let import = run_script(
            isolated,
            "x",
            GLB_SCRIPT,
            json!({ "action": "import", "path": input.artifact_path }),
            true,
        )?;
        if import["action"].as_str() != Some("import") {
            return Err(BkError::state(
                "OPTIMIZE_IMPORT_FAILED",
                "Fresh-session artifact import did not return an import report",
            ));
        }
        optimize_action(isolated, "x", verify_params, false)
    });
    let verify_report = match verify {
        Ok(report) => report,
        Err(err) => return error_failure(input, "verify", err, Some(derive_report), None),
    };
    if verify_report["ok"].as_bool() != Some(true) {
        let message = verify_report["error"]["message"]
            .as_str()
            .filter(|text| !text.trim().is_empty())
            .unwrap_or("Fresh-session optimizer verification failed")
            .to_string();
        let details = json!({
            "available": false,
            "reason": verify_report["error"]["code"].as_str().unwrap_or("OPTIMIZATION_VERIFY_FAILED"),
            "optimizer_verify": verify_report,
        });
        return role_failure(
            input,
            "verify",
            message,
            details,
            Some(derive_report),
            Some(verify_report),
        );
    }
    let (artifact_sha_after, artifact_bytes_after) = match sha256::hash_file(input.artifact_path) {
        Ok(result) => result,
        Err(err) => {
            return role_failure(
                input,
                "binding",
                format!("Could not rehash staged derived GLB: {err}"),
                json!({ "path": input.artifact_path.display().to_string() }),
                Some(derive_report),
                Some(verify_report),
            )
        }
    };
    let (base_sha_after, base_bytes_after) = match sha256::hash_file(input.base_glb_path) {
        Ok(result) => result,
        Err(err) => {
            return role_failure(
                input,
                "binding",
                format!("Could not rehash staged baseline GLB: {err}"),
                json!({ "path": input.base_glb_path.display().to_string() }),
                Some(derive_report),
                Some(verify_report),
            )
        }
    };
    if artifact_sha_after != sha256
        || artifact_bytes_after != bytes
        || base_sha_after != input.base_sha256
        || base_bytes_after != input.base_bytes
    {
        return role_failure(
            input,
            "binding",
            "Staged baseline or derived artifact changed during fresh-session verification",
            json!({
                "artifact_sha256_before": sha256,
                "artifact_sha256_after": artifact_sha_after,
                "artifact_bytes_before": bytes,
                "artifact_bytes_after": artifact_bytes_after,
                "base_sha256_before": input.base_sha256,
                "base_sha256_after": base_sha_after,
                "base_bytes_before": input.base_bytes,
                "base_bytes_after": base_bytes_after,
            }),
            Some(derive_report),
            Some(verify_report),
        );
    }
    match validate_and_normalize(input, &raw, &sha256, bytes, &derive_report, &verify_report) {
        Ok((derivation, part_mapping)) => GameRoleOutcome {
            artifact: Some(GameArtifact {
                lod: input.lod,
                relative_path: input.artifact_relative_path.to_string(),
                sha256,
                bytes,
                raw,
                export_report,
                derive_report,
                verify_report,
                derivation,
                part_mapping,
            }),
            failure: None,
        },
        Err(message) => role_failure(
            input,
            "validation",
            message.clone(),
            json!({
                "available": false,
                "reason": "OPTIMIZATION_EVIDENCE_INVALID",
                "validation_error": message,
                "optimizer_derive": derive_report,
                "optimizer_verify": verify_report,
            }),
            Some(derive_report),
            Some(verify_report),
        ),
    }
}

fn object<'a>(value: &'a Value, label: &str) -> Result<&'a Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{label} must be an object"))
}

fn child_object<'a>(
    map: &'a Map<String, Value>,
    key: &str,
    label: &str,
) -> Result<&'a Map<String, Value>, String> {
    map.get(key)
        .ok_or_else(|| format!("{label}.{key} is missing"))
        .and_then(|value| object(value, &format!("{label}.{key}")))
}

fn string<'a>(object: &'a Map<String, Value>, key: &str, label: &str) -> Result<&'a str, String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| format!("{label}.{key} must be a non-empty string"))
}

fn u64_value(object: &Map<String, Value>, key: &str, label: &str) -> Result<u64, String> {
    object
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("{label}.{key} must be an unsigned integer"))
}

fn f64_value(object: &Map<String, Value>, key: &str, label: &str) -> Result<f64, String> {
    object
        .get(key)
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
        .ok_or_else(|| format!("{label}.{key} must be a finite number"))
}

fn bool_value(
    object: &Map<String, Value>,
    key: &str,
    expected: bool,
    label: &str,
) -> Result<(), String> {
    if object.get(key).and_then(Value::as_bool) != Some(expected) {
        return Err(format!("{label}.{key} must be {expected}"));
    }
    Ok(())
}

fn array<'a>(value: &'a Value, label: &str) -> Result<&'a Vec<Value>, String> {
    value
        .as_array()
        .ok_or_else(|| format!("{label} must be an array"))
}

fn sort_unique_strings(value: &Value, label: &str) -> Result<Vec<String>, String> {
    let items = array(value, label)?;
    let mut strings = Vec::with_capacity(items.len());
    for item in items {
        let Some(text) = item.as_str().filter(|text| !text.trim().is_empty()) else {
            return Err(format!("{label} must contain non-empty strings"));
        };
        strings.push(text.to_string());
    }
    let mut sorted = strings.clone();
    sorted.sort();
    sorted.dedup();
    if sorted.len() != strings.len() {
        return Err(format!("{label} contains duplicate entries"));
    }
    Ok(sorted)
}

fn close_enough(actual: f64, expected: f64, tolerance: f64) -> bool {
    (actual - expected).abs() <= tolerance * actual.abs().max(expected.abs()).max(1.0)
}

fn json_values_close(actual: &Value, expected: &Value, tolerance: f64) -> bool {
    match (actual, expected) {
        (Value::Number(_), Value::Number(_)) => match (actual.as_f64(), expected.as_f64()) {
            (Some(left), Some(right)) => {
                left.is_finite() && right.is_finite() && close_enough(left, right, tolerance)
            }
            _ => false,
        },
        (Value::Array(left), Value::Array(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(a, b)| json_values_close(a, b, tolerance))
        }
        (Value::Object(left), Value::Object(right)) => {
            left.len() == right.len()
                && left.iter().all(|(key, value)| {
                    right
                        .get(key)
                        .is_some_and(|other| json_values_close(value, other, tolerance))
                })
        }
        _ => actual == expected,
    }
}

fn bounds_from_raw(bounds: &Option<super::formats::Bounds>, label: &str) -> Result<Value, String> {
    let bounds = bounds
        .as_ref()
        .ok_or_else(|| format!("{label} has no world bounds"))?;
    if bounds.min.iter().any(|value| !value.is_finite())
        || bounds.max.iter().any(|value| !value.is_finite())
    {
        return Err(format!("{label} has non-finite bounds"));
    }
    Ok(bounds.to_json())
}

fn raw_diagonal(bounds: &super::formats::Bounds) -> f64 {
    let dimensions = bounds.dimensions();
    (dimensions[0] * dimensions[0] + dimensions[1] * dimensions[1] + dimensions[2] * dimensions[2])
        .sqrt()
}

fn bounds_equal(
    actual: &Value,
    expected: &Value,
    tolerance: f64,
    label: &str,
) -> Result<(), String> {
    let actual = object(actual, label)?;
    let expected = object(expected, label)?;
    for key in ["min", "max"] {
        let a = array(
            actual
                .get(key)
                .ok_or_else(|| format!("{label}.{key} is missing"))?,
            label,
        )?;
        let b = array(
            expected
                .get(key)
                .ok_or_else(|| format!("{label}.{key} is missing"))?,
            label,
        )?;
        if a.len() != 3 || b.len() != 3 {
            return Err(format!("{label}.{key} must contain three coordinates"));
        }
        for (left, right) in a.iter().zip(b.iter()) {
            let left = left
                .as_f64()
                .filter(|value| value.is_finite())
                .ok_or_else(|| format!("{label}.{key} must contain finite numbers"))?;
            let right = right
                .as_f64()
                .filter(|value| value.is_finite())
                .ok_or_else(|| format!("{label}.{key} must contain finite numbers"))?;
            if (left - right).abs() > tolerance {
                return Err(format!("{label}.{key} differs from the raw GLB parse"));
            }
        }
    }
    Ok(())
}

fn bounds_delta(a: &Value, b: &Value, label: &str) -> Result<f64, String> {
    let a = object(a, label)?;
    let b = object(b, label)?;
    let mut delta = 0.0f64;
    for key in ["min", "max"] {
        let left = array(
            a.get(key)
                .ok_or_else(|| format!("{label}.{key} is missing"))?,
            label,
        )?;
        let right = array(
            b.get(key)
                .ok_or_else(|| format!("{label}.{key} is missing"))?,
            label,
        )?;
        if left.len() != 3 || right.len() != 3 {
            return Err(format!("{label}.{key} must contain three coordinates"));
        }
        for (l, r) in left.iter().zip(right.iter()) {
            let l = l
                .as_f64()
                .filter(|value| value.is_finite())
                .ok_or_else(|| format!("{label}.{key} must be finite"))?;
            let r = r
                .as_f64()
                .filter(|value| value.is_finite())
                .ok_or_else(|| format!("{label}.{key} must be finite"))?;
            delta = delta.max((l - r).abs());
        }
    }
    Ok(delta)
}

fn summary_images_match(
    summary_images: &Value,
    raw: &GlbReport,
    label: &str,
) -> Result<Vec<Value>, String> {
    let items = array(summary_images, &format!("{label}.images"))?;
    if items.len() != raw.images.len() {
        return Err(format!(
            "{label}.images count {} does not match raw GLB image count {}",
            items.len(),
            raw.images.len()
        ));
    }
    let mut by_name = BTreeMap::new();
    for item in items {
        let image = object(item, &format!("{label}.images[]"))?;
        let name = string(image, "name", &format!("{label}.images[]"))?.to_string();
        if by_name.insert(name.clone(), item.clone()).is_some() {
            return Err(format!("{label}.images contains duplicate image '{name}'"));
        }
        let size = array(
            image
                .get("size")
                .ok_or_else(|| format!("{label}.images[{name}].size is missing"))?,
            &format!("{label}.images[{name}].size"),
        )?;
        if size.len() != 2 {
            return Err(format!(
                "{label}.images[{name}].size must have two dimensions"
            ));
        }
        let width = size[0]
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| *value > 0)
            .ok_or_else(|| format!("{label}.images[{name}].size[0] must be positive"))?;
        let height = size[1]
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| *value > 0)
            .ok_or_else(|| format!("{label}.images[{name}].size[1] must be positive"))?;
        if image.get("packed").and_then(Value::as_bool) != Some(true) {
            return Err(format!("{label}.images[{name}].packed must be true"));
        }
        if image
            .get("colorspace")
            .and_then(Value::as_str)
            .is_none_or(|value| value.trim().is_empty())
        {
            return Err(format!(
                "{label}.images[{name}].colorspace must be a non-empty string"
            ));
        }
        let _ = (width, height);
    }
    let mut normalized = Vec::new();
    for image in &raw.images {
        if image.stored != "embedded" {
            return Err(format!("{label} raw image is not embedded"));
        }
        let name = image
            .name
            .clone()
            .filter(|name| !name.trim().is_empty())
            .ok_or_else(|| format!("{label} raw image has no name"))?;
        let summary = by_name
            .get(&name)
            .ok_or_else(|| format!("{label}.images is missing raw image '{name}'"))?;
        let (Some(width), Some(height)) = (image.width, image.height) else {
            return Err(format!("{label} raw image '{name}' has unknown dimensions"));
        };
        let size = summary["size"].as_array().cloned().unwrap_or_default();
        if size.first().and_then(Value::as_u64) != Some(u64::from(width))
            || size.get(1).and_then(Value::as_u64) != Some(u64::from(height))
        {
            return Err(format!("{label}.images[{name}].size differs from raw GLB"));
        }
        normalized.push(json!({
            "name": name,
            "size": [width, height],
            "packed": true,
            "colorspace": summary["colorspace"],
        }));
    }
    Ok(normalized)
}

fn raw_node_maps(raw: &GlbReport, label: &str) -> Result<BTreeMap<String, GlbNode>, String> {
    if !raw.duplicate_ids.is_empty() {
        return Err(format!(
            "{label} has duplicate part ids {:?}",
            raw.duplicate_ids
        ));
    }
    let mut by_id = BTreeMap::new();
    for node in &raw.nodes {
        let Some(id) = node.id.as_ref() else {
            continue;
        };
        let Some(id) = id.as_str().filter(|id| !id.trim().is_empty()) else {
            return Err(format!("{label} node '{}' has a non-string id", node.name));
        };
        if by_id.insert(id.to_string(), node.clone()).is_some() {
            return Err(format!("{label} has duplicate node id '{id}'"));
        }
    }
    Ok(by_id)
}

fn parent_id_for_name(raw: &GlbReport, parent_name: &str) -> Option<String> {
    raw.nodes
        .iter()
        .find(|node| node.name == parent_name)
        .and_then(|node| node.id.as_ref())
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn validate_summary_parts(
    summary: &Value,
    raw: &GlbReport,
    target_parts: &[String],
    label: &str,
) -> Result<BTreeMap<String, Value>, String> {
    let summary = object(summary, label)?;
    let parts = array(
        summary
            .get("parts")
            .ok_or_else(|| format!("{label}.parts is missing"))?,
        &format!("{label}.parts"),
    )?;
    let nodes = raw_node_maps(raw, label)?;
    let expected_ids: BTreeSet<String> = target_parts.iter().cloned().collect();
    let actual_ids: BTreeSet<String> = nodes.keys().cloned().collect();
    if actual_ids != expected_ids {
        return Err(format!(
            "{label} raw node ids {:?} do not match target parts {:?}",
            actual_ids, expected_ids
        ));
    }
    let mut map = BTreeMap::new();
    for part in parts {
        let part = object(part, &format!("{label}.parts[]"))?;
        let id = string(part, "id", &format!("{label}.parts[]"))?;
        if !expected_ids.contains(id) {
            return Err(format!("{label}.parts contains unexpected part '{id}'"));
        }
        if map
            .insert(id.to_string(), Value::Object(part.clone()))
            .is_some()
        {
            return Err(format!("{label}.parts contains duplicate part '{id}'"));
        }
        let node = nodes
            .get(id)
            .ok_or_else(|| format!("{label}.parts references missing raw node '{id}'"))?;
        let part_type = string(part, "type", &format!("{label}.parts[{id}]"))?;
        let expected_type = if node.has_mesh { "MESH" } else { "EMPTY" };
        if part_type != expected_type {
            return Err(format!(
                "{label}.parts[{id}].type '{part_type}' differs from raw node type '{expected_type}'"
            ));
        }
        if string(part, "name", &format!("{label}.parts[{id}]"))? != node.name {
            return Err(format!(
                "{label}.parts[{id}].name differs from raw node name"
            ));
        }
        let expected_label = node.label.as_deref().unwrap_or(&node.name);
        if string(part, "label", &format!("{label}.parts[{id}]"))? != expected_label {
            return Err(format!(
                "{label}.parts[{id}].label differs from raw node label"
            ));
        }
        let expected_parent = node
            .parent
            .as_deref()
            .and_then(|name| parent_id_for_name(raw, name));
        let actual_parent = part
            .get("parent")
            .and_then(Value::as_str)
            .map(str::to_string);
        if actual_parent != expected_parent {
            return Err(format!(
                "{label}.parts[{id}].parent differs from raw node parent"
            ));
        }
        let triangles = u64_value(part, "triangles", &format!("{label}.parts[{id}]"))?;
        if triangles != node.triangles {
            return Err(format!(
                "{label}.parts[{id}].triangles {triangles} differs from raw node triangles {}",
                node.triangles
            ));
        }
        if (part_type == "MESH") != (triangles > 0) {
            return Err(format!(
                "{label}.parts[{id}] has inconsistent mesh/triangle state"
            ));
        }
        let _ = sort_unique_strings(
            part.get("materials")
                .ok_or_else(|| format!("{label}.parts[{id}].materials is missing"))?,
            &format!("{label}.parts[{id}].materials"),
        )?;
        let uv_layers = array(
            part.get("uv_layers")
                .ok_or_else(|| format!("{label}.parts[{id}].uv_layers is missing"))?,
            &format!("{label}.parts[{id}].uv_layers"),
        )?;
        for layer in uv_layers {
            if layer.as_str().is_none_or(|name| name.trim().is_empty()) {
                return Err(format!(
                    "{label}.parts[{id}].uv_layers must contain strings"
                ));
            }
        }
        for key in ["fingerprint", "material_assignment_fingerprint"] {
            if part_type == "MESH" {
                let value = string(part, key, &format!("{label}.parts[{id}]"))?;
                if value.len() < 8 {
                    return Err(format!("{label}.parts[{id}].{key} is too short"));
                }
            } else if part.get(key).is_some_and(|value| !value.is_null()) {
                return Err(format!("{label}.parts[{id}].{key} must be null for EMPTY"));
            }
        }
    }
    if map.len() != target_parts.len() {
        return Err(format!("{label}.parts does not cover target parts exactly"));
    }
    Ok(map)
}

fn validate_summary(
    summary: &Value,
    raw: &GlbReport,
    target_parts: &[String],
    label: &str,
    expected_diagonal: Option<f64>,
) -> Result<Value, String> {
    let summary = object(summary, label)?;
    let debug = label.to_string();
    let triangles = u64_value(summary, "triangles", &debug)?;
    if triangles != raw.triangles {
        return Err(format!(
            "{label}.triangles {triangles} differs from raw GLB triangles {}",
            raw.triangles
        ));
    }
    let vertices = u64_value(summary, "vertices", &debug)?;
    if vertices == 0 && triangles > 0 {
        return Err(format!(
            "{label}.vertices must be positive for non-empty geometry"
        ));
    }
    let raw_bounds = bounds_from_raw(&raw.bounds_zup_meters, label)?;
    let summary_bounds = summary
        .get("bounds")
        .ok_or_else(|| format!("{label}.bounds is missing"))?;
    bounds_equal(
        summary_bounds,
        &raw_bounds,
        1e-5,
        &format!("{label}.bounds"),
    )?;
    let dimensions = summary
        .get("dimensions")
        .ok_or_else(|| format!("{label}.dimensions is missing"))?;
    let raw_dimensions = raw
        .dimensions_meters
        .ok_or_else(|| format!("{label} raw GLB has no dimensions"))?;
    bounds_equal(
        &json!({"min": [0.0, 0.0, 0.0], "max": dimensions}),
        &json!({"min": [0.0, 0.0, 0.0], "max": raw_dimensions}),
        1e-5,
        &format!("{label}.dimensions"),
    )?;
    let diagonal = f64_value(summary, "diagonal_m", &debug)?;
    let raw_diag = raw_diagonal(
        raw.bounds_zup_meters
            .as_ref()
            .ok_or_else(|| format!("{label} raw GLB has no bounds"))?,
    );
    if !close_enough(diagonal, raw_diag, 1e-5) {
        return Err(format!("{label}.diagonal_m differs from raw GLB bounds"));
    }
    if let Some(expected) = expected_diagonal {
        if !close_enough(diagonal, expected, 1e-5) {
            return Err(format!(
                "{label}.diagonal_m differs from frozen baseline diagonal"
            ));
        }
    }
    let area = f64_value(summary, "surface_area_m2", &debug)?;
    if triangles > 0 && (!area.is_finite() || area <= 0.0) {
        return Err(format!("{label}.surface_area_m2 must be positive"));
    }
    if !summary
        .get("degenerate_triangles")
        .and_then(Value::as_u64)
        .is_some()
    {
        return Err(format!(
            "{label}.degenerate_triangles must be an unsigned integer"
        ));
    }
    let raw_materials: Vec<String> = {
        let mut names: Vec<String> = raw.materials.iter().map(|m| m.name.clone()).collect();
        names.sort();
        names.dedup();
        names
    };
    let summary_materials = sort_unique_strings(
        summary
            .get("materials")
            .ok_or_else(|| format!("{label}.materials is missing"))?,
        &format!("{label}.materials"),
    )?;
    if summary_materials != raw_materials {
        return Err(format!(
            "{label}.materials {:?} differ from raw GLB materials {:?}",
            summary_materials, raw_materials
        ));
    }
    let mesh_count = u64_value(summary, "mesh_count", &debug)?;
    let empty_count = u64_value(summary, "empty_count", &debug)?;
    if mesh_count + empty_count != target_parts.len() as u64 || mesh_count == 0 {
        return Err(format!(
            "{label} mesh/empty counts do not match target parts"
        ));
    }
    let images = summary_images_match(
        summary
            .get("images")
            .ok_or_else(|| format!("{label}.images is missing"))?,
        raw,
        label,
    )?;
    let materials_detail = array(
        summary
            .get("materials_detail")
            .ok_or_else(|| format!("{label}.materials_detail is missing"))?,
        &format!("{label}.materials_detail"),
    )?;
    if materials_detail.len() != raw_materials.len() {
        return Err(format!(
            "{label}.materials_detail count differs from raw materials"
        ));
    }
    for entry in materials_detail {
        let entry = object(entry, &format!("{label}.materials_detail[]"))?;
        let name = string(entry, "name", &format!("{label}.materials_detail[]"))?;
        if !raw_materials.iter().any(|raw_name| raw_name == name) {
            return Err(format!(
                "{label}.materials_detail contains unknown material '{name}'"
            ));
        }
        if entry.get("use_nodes").and_then(Value::as_bool) != Some(true) {
            return Err(format!(
                "{label}.materials_detail[{name}].use_nodes must be true"
            ));
        }
        let pbr = child_object(entry, "pbr", &format!("{label}.materials_detail[{name}]"))?;
        for key in [
            "base_color",
            "metallic",
            "roughness",
            "ior",
            "alpha",
            "emission_color",
            "emission_strength",
            "specular_ior_level",
        ] {
            if !pbr.contains_key(key) {
                return Err(format!(
                    "{label}.materials_detail[{name}].pbr.{key} is missing"
                ));
            }
        }
        array(
            entry.get("image_links").ok_or_else(|| {
                format!("{label}.materials_detail[{name}].image_links is missing")
            })?,
            &format!("{label}.materials_detail[{name}].image_links"),
        )?;
    }
    let fingerprint = string(summary, "fingerprint", &debug)?;
    if fingerprint.len() < 8 {
        return Err(format!("{label}.fingerprint is invalid"));
    }
    let parts_value = json!({
        "parts": summary.get("parts").cloned().unwrap_or(Value::Null)
    });
    let parts = validate_summary_parts(&parts_value, raw, target_parts, label)?;
    Ok(json!({
        "triangles": triangles,
        "vertices": vertices,
        "bounds": raw_bounds,
        "dimensions": raw_dimensions,
        "diagonal_m": diagonal,
        "materials": raw_materials,
        "images": images,
        "materials_detail": materials_detail,
        "mesh_count": mesh_count,
        "empty_count": empty_count,
        "fingerprint": fingerprint,
        "parts": parts.into_values().collect::<Vec<_>>(),
    }))
}

fn validate_tool(tv: &Value, input: &GameRoleInput<'_>, label: &str) -> Result<Value, String> {
    let tv = object(tv, label)?;
    if string(tv, "script", label)? != "baku-kit/optimize/1"
        || string(tv, "schema", label)? != "bk.optimize/1"
        || string(tv, "device", label)? != "CPU"
    {
        return Err(format!(
            "{label} does not identify baku-kit/optimize/1 on CPU"
        ));
    }
    let baku = child_object(tv, "baku", label)?;
    let version = string(baku, "version", &format!("{label}.baku"))?;
    let commit = string(baku, "commit", &format!("{label}.baku"))?;
    let date = string(baku, "date", &format!("{label}.baku"))?;
    let blender = string(tv, "blender", label)?;
    let gpu = child_object(tv, "gpu", label)?;
    bool_value(gpu, "enabled", false, &format!("{label}.gpu"))?;
    let identity = object(input.runtime_identity, "freeze.runtime_identity")?;
    let id_version = string(identity, "baku_version", "freeze.runtime_identity")?;
    let id_commit = string(identity, "baku_commit", "freeze.runtime_identity")?;
    let id_date = string(identity, "baku_date", "freeze.runtime_identity")?;
    let id_blender = string(identity, "blender_version", "freeze.runtime_identity")?;
    let id_output = string(identity, "baku_version_output", "freeze.runtime_identity")?;
    if input.freeze_runtime_version != id_output {
        return Err("freeze runtime_version does not match runtime_identity version output".into());
    }
    if id_version != EXPECTED_BA_VERSION
        || id_commit != PINNED_BAKU_COMMIT
        || id_blender != PINNED_BLENDER_VERSION
    {
        return Err(format!(
            "freeze runtime identity must match pinned Baku {EXPECTED_BA_VERSION} ({PINNED_BAKU_COMMIT}) and Blender {PINNED_BLENDER_VERSION}"
        ));
    }
    if version != id_version || commit != id_commit || date != id_date || blender != id_blender {
        return Err(format!(
            "{label} differs from the captured freeze runtime identity"
        ));
    }
    Ok(json!({
        "script": "baku-kit/optimize/1",
        "schema": "bk.optimize/1",
        "runtime_version": version,
        "runtime_commit": commit,
        "runtime_date": date,
        "blender": blender,
        "device": "CPU",
        "gpu_enabled": false,
        "gpu_backend": gpu.get("backend").and_then(Value::as_str).unwrap_or("NONE"),
        "cycles_device": gpu.get("cycles_device").and_then(Value::as_str).unwrap_or("CPU"),
    }))
}

struct ParsedMapping {
    entries: Vec<Value>,
    part_errors: Vec<Value>,
    reduced_meshes: Vec<String>,
    preserved_meshes: Vec<String>,
    source_triangles: u64,
    artifact_triangles: u64,
}

fn validate_face_counts(value: &Value, label: &str) -> Result<Vec<Value>, String> {
    let items = array(value, label)?;
    if items.is_empty() {
        return Err(format!("{label} must not be empty for a MESH part"));
    }
    for item in items {
        let entry = object(item, label)?;
        u64_value(entry, "slot", label)?;
        string(entry, "material", label)?;
        if u64_value(entry, "faces", label)? == 0 {
            return Err(format!("{label}.faces must be positive"));
        }
    }
    Ok(items.clone())
}

fn validate_uv_bindings(
    value: &Value,
    uv_layers: &[String],
    label: &str,
) -> Result<Vec<Value>, String> {
    let items = array(value, label)?;
    if items.len() != uv_layers.len() {
        return Err(format!(
            "{label} count {} does not match UV layers {}",
            items.len(),
            uv_layers.len()
        ));
    }
    for (index, item) in items.iter().enumerate() {
        let entry = object(item, &format!("{label}[{index}]"))?;
        if string(entry, "name", &format!("{label}[{index}]"))? != uv_layers[index] {
            return Err(format!(
                "{label}[{index}].name does not match UV layer order"
            ));
        }
        string(entry, "fingerprint", &format!("{label}[{index}]"))?;
        if let Some(loops) = entry.get("loops") {
            if loops.as_u64().is_none() {
                return Err(format!(
                    "{label}[{index}].loops must be an unsigned integer"
                ));
            }
        }
    }
    Ok(items.clone())
}

fn validate_mapping(
    input: &GameRoleInput<'_>,
    source_parts: &BTreeMap<String, Value>,
    artifact_parts: &BTreeMap<String, Value>,
    mapping_value: &Value,
    source_summary: &Value,
    artifact_summary: &Value,
) -> Result<ParsedMapping, String> {
    let items = array(mapping_value, "derive.part_mapping")?;
    if items.len() != input.target_parts.len() {
        return Err(format!(
            "derive.part_mapping has {} entries for {} target parts",
            items.len(),
            input.target_parts.len()
        ));
    }
    let target: BTreeSet<&str> = input.target_parts.iter().map(String::as_str).collect();
    let mut seen = BTreeSet::new();
    let mut entries = Vec::new();
    let mut part_errors = Vec::new();
    let mut reduced_meshes = Vec::new();
    let mut preserved_meshes = Vec::new();
    let mut source_triangles = 0u64;
    let mut artifact_triangles = 0u64;
    for item in items {
        let entry = object(item, "derive.part_mapping[]")?;
        let source_id = string(entry, "source_id", "derive.part_mapping[]")?;
        if !target.contains(source_id) {
            return Err(format!(
                "derive.part_mapping source_id '{source_id}' is outside target parts"
            ));
        }
        if !seen.insert(source_id.to_string()) {
            return Err(format!("derive.part_mapping duplicates '{source_id}'"));
        }
        let output_id = string(entry, "output_id", "derive.part_mapping[]")?;
        if output_id != source_id {
            return Err(format!(
                "derive.part_mapping changed part id '{source_id}' to '{output_id}'"
            ));
        }
        let source_part = source_parts
            .get(source_id)
            .ok_or_else(|| format!("source summary is missing part '{source_id}'"))?;
        let artifact_part = artifact_parts
            .get(source_id)
            .ok_or_else(|| format!("artifact summary is missing part '{source_id}'"))?;
        let source_type = string(entry, "source_type", "derive.part_mapping[]")?;
        let output_type = string(entry, "output_type", "derive.part_mapping[]")?;
        if source_type != output_type {
            return Err(format!("part '{source_id}' changed type during derivation"));
        }
        if source_type != source_part["type"].as_str().unwrap_or("")
            || output_type != artifact_part["type"].as_str().unwrap_or("")
        {
            return Err(format!(
                "part '{source_id}' mapping type differs from summaries"
            ));
        }
        for (key, source_key, artifact_key) in [
            ("source_name", "name", "name"),
            ("output_name", "name", "name"),
            ("source_label", "label", "label"),
            ("output_label", "label", "label"),
        ] {
            let expected = if key.starts_with("source_") {
                source_part.get(source_key)
            } else {
                artifact_part.get(artifact_key)
            };
            if entry.get(key) != expected {
                return Err(format!(
                    "part '{source_id}' mapping field {key} differs from its summary"
                ));
            }
        }
        for (key, artifact_key) in [("source_parent", "source"), ("output_parent", "artifact")] {
            let expected = if artifact_key == "source" {
                source_part.get("parent").cloned().unwrap_or(Value::Null)
            } else {
                artifact_part.get("parent").cloned().unwrap_or(Value::Null)
            };
            if entry.get(key).cloned().unwrap_or(Value::Null) != expected {
                return Err(format!(
                    "part '{source_id}' mapping field {key} differs from its parent"
                ));
            }
        }
        let source_count = u64_value(entry, "source_triangles", "derive.part_mapping[]")?;
        let artifact_count = u64_value(entry, "output_triangles", "derive.part_mapping[]")?;
        if source_count != source_part["triangles"].as_u64().unwrap_or(u64::MAX)
            || artifact_count != artifact_part["triangles"].as_u64().unwrap_or(u64::MAX)
        {
            return Err(format!(
                "part '{source_id}' mapping triangle counts differ from summaries"
            ));
        }
        let policy = string(entry, "policy", "derive.part_mapping[]")?;
        let reduced = entry
            .get("reduced")
            .and_then(Value::as_bool)
            .ok_or_else(|| format!("part '{source_id}' reduced must be boolean"))?;
        if entry.get("status").and_then(Value::as_str) != Some("preserved") {
            return Err(format!(
                "part '{source_id}' mapping status must be preserved"
            ));
        }
        if source_type == "EMPTY" {
            if policy != "preserved_empty" || reduced || source_count != 0 || artifact_count != 0 {
                return Err(format!("EMPTY part '{source_id}' mapping is inconsistent"));
            }
        } else if source_type == "MESH" {
            if source_count == 0 || artifact_count == 0 || artifact_count > source_count {
                return Err(format!(
                    "MESH part '{source_id}' has invalid triangle counts"
                ));
            }
            let expected_reduced = artifact_count < source_count;
            if reduced != expected_reduced
                || (policy == "decimated") != expected_reduced
                || !matches!(
                    policy,
                    "decimated" | "preserved_minimal" | "preserved_constrained"
                )
            {
                return Err(format!(
                    "MESH part '{source_id}' mapping policy/reduction is inconsistent"
                ));
            }
            source_triangles += source_count;
            artifact_triangles += artifact_count;
            if reduced {
                reduced_meshes.push(source_id.to_string());
            } else {
                preserved_meshes.push(source_id.to_string());
            }
            for (key, artifact_key) in [("bounds_before", "source"), ("bounds_after", "artifact")] {
                let expected = if artifact_key == "source" {
                    source_part.get("bounds")
                } else {
                    artifact_part.get("bounds")
                };
                let expected =
                    expected.ok_or_else(|| format!("part '{source_id}' bounds missing"))?;
                let actual = entry
                    .get(key)
                    .ok_or_else(|| format!("mapping part '{source_id}' missing {key}"))?;
                if actual != expected {
                    return Err(format!(
                        "mapping part '{source_id}' {key} differs from its summary"
                    ));
                }
            }
            let source_fingerprint = string(entry, "fingerprint_before", "derive.part_mapping[]")?;
            let output_fingerprint = string(entry, "fingerprint_after", "derive.part_mapping[]")?;
            if source_part["fingerprint"].as_str() != Some(source_fingerprint)
                || artifact_part["fingerprint"].as_str() != Some(output_fingerprint)
                || reduced && source_fingerprint == output_fingerprint
            {
                return Err(format!(
                    "part '{source_id}' geometry fingerprint evidence is inconsistent"
                ));
            }
            let diagonal = f64_value(entry, "source_diagonal_m", "derive.part_mapping[]")?;
            if diagonal <= 0.0 {
                return Err(format!(
                    "part '{source_id}' source diagonal must be positive"
                ));
            }
            let bounds_delta = f64_value(entry, "bounds_delta_m", "derive.part_mapping[]")?;
            let bounds_tolerance = f64_value(entry, "bounds_tolerance_m", "derive.part_mapping[]")?;
            let bounds_ratio = f64_value(entry, "bounds_error_ratio", "derive.part_mapping[]")?;
            if bounds_delta < 0.0
                || bounds_tolerance <= 0.0
                || bounds_ratio < 0.0
                || !close_enough(
                    bounds_tolerance,
                    GAME_MAX_BOUNDS_ERROR_RATIO * diagonal,
                    1e-9,
                )
                || !close_enough(bounds_ratio, bounds_delta / diagonal, 1e-9)
                || bounds_delta > bounds_tolerance + 1e-12
                || bounds_ratio > GAME_MAX_BOUNDS_ERROR_RATIO + 1e-12
                || entry
                    .get("bounds_within_tolerance")
                    .and_then(Value::as_bool)
                    != Some(true)
            {
                return Err(format!(
                    "part '{source_id}' own bounds tolerance evidence is invalid"
                ));
            }
            let surface_error = f64_value(entry, "surface_error_m", "derive.part_mapping[]")?;
            let surface_rms = f64_value(entry, "surface_rms_error_m", "derive.part_mapping[]")?;
            let surface_tolerance =
                f64_value(entry, "surface_tolerance_m", "derive.part_mapping[]")?;
            let surface_ratio = f64_value(entry, "surface_error_ratio", "derive.part_mapping[]")?;
            if surface_error < 0.0
                || surface_rms < 0.0
                || surface_rms > surface_error + 1e-12
                || surface_tolerance <= 0.0
                || surface_ratio < 0.0
                || !close_enough(
                    surface_tolerance,
                    GAME_MAX_SURFACE_ERROR_RATIO * diagonal,
                    1e-9,
                )
                || !close_enough(surface_ratio, surface_error / diagonal, 1e-9)
                || surface_error > surface_tolerance + 1e-12
                || surface_ratio > GAME_MAX_SURFACE_ERROR_RATIO + 1e-12
                || entry
                    .get("surface_within_tolerance")
                    .and_then(Value::as_bool)
                    != Some(true)
            {
                return Err(format!(
                    "part '{source_id}' own surface tolerance evidence is invalid"
                ));
            }
            let samples = child_object(entry, "surface_samples", "derive.part_mapping[]")?;
            bool_value(
                samples,
                "includes_triangle_interiors",
                true,
                &format!("part '{source_id}' surface_samples"),
            )?;
            if samples
                .get("barycentric_interior_samples_per_triangle")
                .and_then(Value::as_u64)
                != Some(4)
            {
                return Err(format!(
                    "part '{source_id}' surface sampling lacks four interior samples"
                ));
            }
            let method = string(samples, "method", "surface_samples")?;
            if method
                != "deterministic_vertices_plus_four_interior_barycentric_samples_per_triangle"
            {
                return Err(format!(
                    "part '{source_id}' surface sampling method is unsupported"
                ));
            }
            let mut total_samples = 0u64;
            let mut max_direction_error = 0.0f64;
            for direction in ["source_to_artifact", "artifact_to_source"] {
                let detail = child_object(samples, direction, "surface_samples")?;
                let count = u64_value(detail, "samples", direction)?;
                let vertex = u64_value(detail, "vertex_samples", direction)?;
                let interior = u64_value(detail, "interior_samples", direction)?;
                let max = f64_value(detail, "max_error_m", direction)?;
                let rms = f64_value(detail, "rms_error_m", direction)?;
                if count == 0
                    || count != vertex + interior
                    || interior == 0
                    || max < 0.0
                    || rms < 0.0
                    || rms > max + 1e-12
                {
                    return Err(format!(
                        "part '{source_id}' surface direction '{direction}' evidence is invalid"
                    ));
                }
                total_samples += count;
                max_direction_error = max_direction_error.max(max);
            }
            if samples.get("total_samples").and_then(Value::as_u64) != Some(total_samples)
                || !close_enough(max_direction_error, surface_error, 1e-9)
            {
                return Err(format!(
                    "part '{source_id}' surface sample totals are inconsistent"
                ));
            }
            for (before_key, expected_before, after_key, expected_after) in [
                (
                    "materials_before",
                    source_part.get("materials"),
                    "materials_after",
                    artifact_part.get("materials"),
                ),
                (
                    "material_slots_before",
                    source_part.get("material_slots"),
                    "material_slots_after",
                    artifact_part.get("material_slots"),
                ),
                (
                    "material_face_counts_before",
                    source_part.get("material_face_counts"),
                    "material_face_counts_after",
                    artifact_part.get("material_face_counts"),
                ),
                (
                    "uv_layers_before",
                    source_part.get("uv_layers"),
                    "uv_layers_after",
                    artifact_part.get("uv_layers"),
                ),
            ] {
                if entry.get(before_key) != expected_before
                    || entry.get(after_key) != expected_after
                {
                    return Err(format!(
                        "part '{source_id}' material/UV snapshot differs from its summary"
                    ));
                }
            }
            let before_materials = sort_unique_strings(
                entry
                    .get("materials_before")
                    .ok_or_else(|| format!("part '{source_id}' materials_before missing"))?,
                "materials_before",
            )?;
            let after_materials = sort_unique_strings(
                entry
                    .get("materials_after")
                    .ok_or_else(|| format!("part '{source_id}' materials_after missing"))?,
                "materials_after",
            )?;
            if before_materials != after_materials {
                return Err(format!("part '{source_id}' changed material assignments"));
            }
            let slots_before = array(
                entry
                    .get("material_slots_before")
                    .ok_or_else(|| format!("part '{source_id}' material_slots_before missing"))?,
                "material_slots_before",
            )?;
            let slots_after = array(
                entry
                    .get("material_slots_after")
                    .ok_or_else(|| format!("part '{source_id}' material_slots_after missing"))?,
                "material_slots_after",
            )?;
            if slots_before != slots_after {
                return Err(format!("part '{source_id}' changed material slots"));
            }
            for (key, part) in [
                ("material_face_counts_before", source_part),
                ("material_face_counts_after", artifact_part),
            ] {
                let value = entry
                    .get(key)
                    .ok_or_else(|| format!("part '{source_id}' missing {key}"))?;
                validate_face_counts(value, key)?;
                if part.get("material_face_counts") != Some(value) {
                    return Err(format!("part '{source_id}' {key} differs from summary"));
                }
            }
            let uv_layers_before = sort_unique_strings(
                entry
                    .get("uv_layers_before")
                    .ok_or_else(|| format!("part '{source_id}' uv_layers_before missing"))?,
                "uv_layers_before",
            )?;
            let uv_layers_after_raw = array(
                entry
                    .get("uv_layers_after")
                    .ok_or_else(|| format!("part '{source_id}' uv_layers_after missing"))?,
                "uv_layers_after",
            )?;
            let mut uv_layers_after = Vec::new();
            for layer in uv_layers_after_raw {
                let Some(name) = layer.as_str().filter(|name| !name.trim().is_empty()) else {
                    return Err(format!(
                        "part '{source_id}' uv_layers_after must contain strings"
                    ));
                };
                uv_layers_after.push(name.to_string());
            }
            if uv_layers_before != uv_layers_after {
                return Err(format!(
                    "part '{source_id}' changed UV layer names or order"
                ));
            }
            let bindings_before = validate_uv_bindings(
                entry
                    .get("uv_bindings_before")
                    .ok_or_else(|| format!("part '{source_id}' uv_bindings_before missing"))?,
                &uv_layers_after,
                "uv_bindings_before",
            )?;
            let bindings_after = validate_uv_bindings(
                entry
                    .get("uv_bindings_after")
                    .ok_or_else(|| format!("part '{source_id}' uv_bindings_after missing"))?,
                &uv_layers_after,
                "uv_bindings_after",
            )?;
            if bindings_before.len() != bindings_after.len() {
                return Err(format!("part '{source_id}' changed UV binding count"));
            }
            let assignment_before = string(
                entry,
                "material_assignment_fingerprint_before",
                "derive.part_mapping[]",
            )?;
            let assignment_after = string(
                entry,
                "material_assignment_fingerprint_after",
                "derive.part_mapping[]",
            )?;
            if source_part["material_assignment_fingerprint"].as_str() != Some(assignment_before)
                || artifact_part["material_assignment_fingerprint"].as_str()
                    != Some(assignment_after)
                || reduced && assignment_before == assignment_after
            {
                return Err(format!(
                    "part '{source_id}' material assignment fingerprint evidence is inconsistent"
                ));
            }
            let uv_fingerprint_before = string(
                entry,
                "uv_binding_fingerprint_before",
                "derive.part_mapping[]",
            )?;
            let uv_fingerprint_after = string(
                entry,
                "uv_binding_fingerprint_after",
                "derive.part_mapping[]",
            )?;
            if source_part["uv_binding_fingerprint"].as_str() != Some(uv_fingerprint_before)
                || artifact_part["uv_binding_fingerprint"].as_str() != Some(uv_fingerprint_after)
            {
                return Err(format!(
                    "part '{source_id}' UV binding fingerprint evidence is inconsistent"
                ));
            }
            let source_summary = object(source_summary, "source")?;
            let artifact_summary = object(artifact_summary, "artifact")?;
            let _ = (source_summary, artifact_summary);
            part_errors.push(json!({
                "source_id": source_id,
                "output_id": output_id,
                "policy": policy,
                "reduced": reduced,
                "source_triangles": source_count,
                "artifact_triangles": artifact_count,
                "source_diagonal_m": diagonal,
                "bounds_delta_m": bounds_delta,
                "bounds_tolerance_m": bounds_tolerance,
                "bounds_error_ratio": bounds_ratio,
                "bounds_within_tolerance": true,
                "surface_error_m": surface_error,
                "surface_rms_error_m": surface_rms,
                "surface_tolerance_m": surface_tolerance,
                "surface_error_ratio": surface_ratio,
                "surface_within_tolerance": true,
                "surface_samples": {
                    "method": method,
                    "includes_triangle_interiors": true,
                    "barycentric_interior_samples_per_triangle": 4,
                    "total_samples": total_samples,
                    "source_to_artifact": samples["source_to_artifact"].clone(),
                    "artifact_to_source": samples["artifact_to_source"].clone(),
                },
            }));
        }
        entries.push(Value::Object(entry.clone()));
    }
    if seen.len() != target.len() {
        return Err("derive.part_mapping does not cover every target part exactly once".into());
    }
    if reduced_meshes.is_empty() {
        return Err("derive.part_mapping records no reduced MESH part".into());
    }
    if source_triangles != input.base_raw.triangles {
        return Err(format!(
            "derive.part_mapping source triangles {source_triangles} differ from raw baseline {}",
            input.base_raw.triangles
        ));
    }
    entries.sort_by(|a, b| a["source_id"].as_str().cmp(&b["source_id"].as_str()));
    part_errors.sort_by(|a, b| a["source_id"].as_str().cmp(&b["source_id"].as_str()));
    reduced_meshes.sort();
    preserved_meshes.sort();
    Ok(ParsedMapping {
        entries,
        part_errors,
        reduced_meshes,
        preserved_meshes,
        source_triangles,
        artifact_triangles,
    })
}

fn require_ratio(actual: &Value, expected: Option<f64>, label: &str) -> Result<(), String> {
    match expected {
        Some(value) => {
            let actual = actual
                .as_f64()
                .filter(|candidate| candidate.is_finite())
                .ok_or_else(|| format!("{label} must be a finite number"))?;
            if !close_enough(actual, value, 1e-12) {
                return Err(format!(
                    "{label} {actual} does not equal class-denominator ratio {value}"
                ));
            }
        }
        None => {
            if !actual.is_null() {
                return Err(format!(
                    "{label} must be null when its class has no samples"
                ));
            }
        }
    }
    Ok(())
}

type CollisionRatios = (Option<f64>, Option<f64>, Option<f64>, Option<f64>);

#[allow(clippy::too_many_arguments)]
fn collision_class_ratios(
    rays: u64,
    source_hits: u64,
    artifact_hits: u64,
    solid_rays: u64,
    hole_rays: u64,
    common_hits: u64,
    solid_misses: u64,
    hole_false_hits: u64,
    depth_mismatches: u64,
) -> Result<CollisionRatios, String> {
    if rays == 0 {
        return Err("collision evidence has zero rays".into());
    }
    if solid_rays == 0 || source_hits == 0 {
        return Err("collision evidence has no solid rays".into());
    }
    if solid_rays != source_hits || hole_rays != rays - source_hits {
        return Err("collision ray class counts are inconsistent".into());
    }
    if solid_misses > solid_rays || hole_false_hits > hole_rays {
        return Err("collision mismatch counts exceed their ray classes".into());
    }
    if common_hits != solid_rays - solid_misses || common_hits == 0 {
        return Err("collision evidence has no common solid hits".into());
    }
    if depth_mismatches > common_hits {
        return Err("depth mismatches exceed common solid hits".into());
    }
    if artifact_hits != common_hits + hole_false_hits {
        return Err("artifact hit count does not match common hits plus hole false hits".into());
    }
    let mismatch = Some((solid_misses + hole_false_hits) as f64 / rays as f64);
    let hole = (hole_rays > 0).then_some(hole_false_hits as f64 / hole_rays as f64);
    let solid_miss = Some(solid_misses as f64 / solid_rays as f64);
    let depth = Some(depth_mismatches as f64 / common_hits as f64);
    Ok((mismatch, hole, solid_miss, depth))
}

pub fn normalize_collision_hit(
    raw_hit: &Value,
    threshold: f64,
    mesh_ids: &[String],
    source_diagonals: &BTreeMap<String, f64>,
) -> Result<Value, String> {
    let hit = object(raw_hit, "measurements.collision_hit")?;
    if string(hit, "method", "collision_hit")? != "axis_ray_triangle_hit_comparison"
        || string(hit, "promise", "collision_hit")? != GAME_COLLISION_PROMISE
        || hit.get("grid_resolution").and_then(Value::as_u64)
            != Some(GAME_COLLISION_GRID_RESOLUTION)
    {
        return Err(
            "collision_hit method/promise/grid does not match the static sampling contract".into(),
        );
    }
    let axes = array(
        hit.get("axes")
            .ok_or_else(|| "collision_hit.axes is missing".to_string())?,
        "collision_hit.axes",
    )?;
    if axes != &vec![json!("X"), json!("Y"), json!("Z")] {
        return Err("collision_hit.axes must be X, Y, Z".into());
    }
    let recorded_threshold = f64_value(hit, "tolerance_ratio", "collision_hit")?;
    if !close_enough(recorded_threshold, threshold, 1e-12) {
        return Err("collision_hit.tolerance_ratio differs from the configured limit".into());
    }
    bool_value(hit, "proven", true, "collision_hit")?;
    if string(hit, "proof_status", "collision_hit")? != "proven" {
        return Err("collision_hit.proof_status must be proven".into());
    }
    if !array(
        hit.get("unproven_reasons")
            .ok_or_else(|| "collision_hit.unproven_reasons is missing".to_string())?,
        "collision_hit.unproven_reasons",
    )?
    .is_empty()
    {
        return Err("collision_hit lists unproven reasons".into());
    }
    bool_value(hit, "passed", true, "collision_hit")?;

    let parts = array(
        hit.get("parts")
            .ok_or_else(|| "collision_hit.parts is missing".to_string())?,
        "collision_hit.parts",
    )?;
    let mut expected_ids: Vec<String> = mesh_ids.to_vec();
    expected_ids.sort();
    let mut seen = BTreeSet::new();
    let mut normalized_parts = Vec::new();
    let mut total_rays = 0u64;
    let mut total_source_hits = 0u64;
    let mut total_artifact_hits = 0u64;
    let mut total_hole_rays = 0u64;
    let mut total_common_hits = 0u64;
    let mut total_solid_misses = 0u64;
    let mut total_hole_false_hits = 0u64;
    let mut total_depth_mismatches = 0u64;
    for raw_part in parts {
        let part = object(raw_part, "collision_hit.parts[]")?;
        let source_id = string(part, "source_id", "collision_hit.parts[]")?;
        if !expected_ids.iter().any(|id| id == source_id) {
            return Err(format!(
                "collision_hit contains unexpected part '{source_id}'"
            ));
        }
        if !seen.insert(source_id.to_string()) {
            return Err(format!("collision_hit duplicates part '{source_id}'"));
        }
        if string(part, "output_id", "collision_hit.parts[]")? != source_id
            || string(part, "type", "collision_hit.parts[]")? != "MESH"
        {
            return Err(format!(
                "collision_hit part '{source_id}' must preserve id/type as MESH"
            ));
        }
        if part.get("ray_grid").and_then(Value::as_u64) != Some(GAME_COLLISION_GRID_RESOLUTION) {
            return Err(format!(
                "collision_hit part '{source_id}' ray_grid mismatch"
            ));
        }
        let part_axes = array(
            part.get("axes")
                .ok_or_else(|| format!("collision_hit part '{source_id}' axes missing"))?,
            "collision_hit.part.axes",
        )?;
        if part_axes != &vec![json!("X"), json!("Y"), json!("Z")] {
            return Err(format!("collision_hit part '{source_id}' axes mismatch"));
        }
        let part_threshold = f64_value(part, "tolerance_ratio", "collision_hit.part")?;
        if !close_enough(part_threshold, threshold, 1e-12) {
            return Err(format!(
                "collision_hit part '{source_id}' tolerance differs from configured limit"
            ));
        }
        let rays = u64_value(part, "rays", "collision_hit.part")?;
        let source_hits = u64_value(part, "source_hits", "collision_hit.part")?;
        let artifact_hits = u64_value(part, "artifact_hits", "collision_hit.part")?;
        let solid_rays = u64_value(part, "solid_rays", "collision_hit.part")?;
        let hole_rays = u64_value(part, "hole_rays", "collision_hit.part")?;
        let common_hits = u64_value(part, "common_hits", "collision_hit.part")?;
        let solid_misses = u64_value(part, "solid_misses", "collision_hit.part")?;
        let hole_false_hits = u64_value(part, "hole_false_hits", "collision_hit.part")?;
        let depth_mismatches = u64_value(part, "depth_mismatches", "collision_hit.part")?;
        let (mismatch, hole, solid_miss, depth) = collision_class_ratios(
            rays,
            source_hits,
            artifact_hits,
            solid_rays,
            hole_rays,
            common_hits,
            solid_misses,
            hole_false_hits,
            depth_mismatches,
        )
        .map_err(|message| format!("collision_hit part '{source_id}': {message}"))?;
        for (field, expected, label) in [
            ("mismatch_ratio", mismatch, "mismatch_ratio"),
            ("hole_false_hit_ratio", hole, "hole_false_hit_ratio"),
            ("solid_miss_ratio", solid_miss, "solid_miss_ratio"),
            ("depth_mismatch_ratio", depth, "depth_mismatch_ratio"),
        ] {
            require_ratio(
                part.get(field)
                    .ok_or_else(|| format!("collision_hit part '{source_id}' missing {field}"))?,
                expected,
                &format!("collision_hit part '{source_id}' {label}"),
            )?;
        }
        for (field, expected) in [
            ("mismatch_denominator", rays),
            ("hole_false_hit_denominator", hole_rays),
            ("solid_miss_denominator", solid_rays),
            ("depth_mismatch_denominator", common_hits),
        ] {
            if part.get(field).and_then(Value::as_u64) != Some(expected) {
                return Err(format!(
                    "collision_hit part '{source_id}' {field} does not match its class denominator"
                ));
            }
        }
        let applicable = child_object(part, "applicable", "collision_hit.part")?;
        bool_value(applicable, "mismatch", true, "applicable")?;
        bool_value(applicable, "hole_false_hit", hole_rays > 0, "applicable")?;
        bool_value(applicable, "solid_miss", true, "applicable")?;
        bool_value(applicable, "depth_mismatch", true, "applicable")?;
        for (name, ratio) in [
            ("mismatch", mismatch),
            ("hole_false_hit", hole),
            ("solid_miss", solid_miss),
            ("depth_mismatch", depth),
        ] {
            if let Some(value) = ratio {
                if value > threshold + 1e-12 {
                    return Err(format!(
                        "collision_hit part '{source_id}' {name} ratio {value} exceeds {threshold}"
                    ));
                }
            }
        }
        let depth_tolerance = f64_value(part, "depth_tolerance_m", "collision_hit.part")?;
        let diagonal = source_diagonals
            .get(source_id)
            .ok_or_else(|| format!("collision_hit part '{source_id}' lacks a source diagonal"))?;
        let expected_depth_tolerance = GAME_MAX_SURFACE_ERROR_RATIO * *diagonal;
        if depth_tolerance < 0.0 || !close_enough(depth_tolerance, expected_depth_tolerance, 1e-6) {
            return Err(format!(
                "collision_hit part '{source_id}' depth tolerance does not match own-part surface tolerance"
            ));
        }
        for field in [
            "source_occupancy_fingerprint",
            "artifact_occupancy_fingerprint",
        ] {
            let value = string(part, field, "collision_hit.part")?;
            if value.len() < 8 {
                return Err(format!(
                    "collision_hit part '{source_id}' {field} is invalid"
                ));
            }
        }
        bool_value(part, "proven", true, "collision_hit.part")?;
        if string(part, "proof_status", "collision_hit.part")? != "proven" {
            return Err(format!("collision_hit part '{source_id}' is not proven"));
        }
        bool_value(part, "passed", true, "collision_hit.part")?;
        total_rays += rays;
        total_source_hits += source_hits;
        total_artifact_hits += artifact_hits;
        total_hole_rays += hole_rays;
        total_common_hits += common_hits;
        total_solid_misses += solid_misses;
        total_hole_false_hits += hole_false_hits;
        total_depth_mismatches += depth_mismatches;
        normalized_parts.push(json!({
            "source_id": source_id,
            "output_id": source_id,
            "source_name": part.get("source_name"),
            "output_name": part.get("output_name"),
            "type": "MESH",
            "source_triangles": part.get("source_triangles"),
            "artifact_triangles": part.get("artifact_triangles"),
            "ray_grid": GAME_COLLISION_GRID_RESOLUTION,
            "axes": ["X", "Y", "Z"],
            "rays": rays,
            "source_hits": source_hits,
            "artifact_hits": artifact_hits,
            "solid_rays": solid_rays,
            "hole_rays": hole_rays,
            "common_hits": common_hits,
            "solid_misses": solid_misses,
            "hole_false_hits": hole_false_hits,
            "depth_mismatches": depth_mismatches,
            "depth_tolerance_m": depth_tolerance,
            "mismatch_denominator": rays,
            "hole_false_hit_denominator": hole_rays,
            "solid_miss_denominator": solid_rays,
            "depth_mismatch_denominator": common_hits,
            "mismatch_ratio": mismatch,
            "hole_false_hit_ratio": hole,
            "solid_miss_ratio": solid_miss,
            "depth_mismatch_ratio": depth,
            "applicable": {
                "mismatch": true,
                "hole_false_hit": hole_rays > 0,
                "solid_miss": true,
                "depth_mismatch": true,
            },
            "proven": true,
            "proof_status": "proven",
            "unproven_reasons": [],
            "tolerance_ratio": threshold,
            "source_occupancy_fingerprint": part["source_occupancy_fingerprint"],
            "artifact_occupancy_fingerprint": part["artifact_occupancy_fingerprint"],
            "passed": true,
        }));
    }
    if seen.len() != expected_ids.len() || !expected_ids.iter().all(|id| seen.contains(id)) {
        return Err("collision_hit parts do not cover every MESH part exactly once".into());
    }
    let (summary_mismatch, summary_hole, summary_solid, summary_depth) = collision_class_ratios(
        total_rays,
        total_source_hits,
        total_artifact_hits,
        total_source_hits,
        total_hole_rays,
        total_common_hits,
        total_solid_misses,
        total_hole_false_hits,
        total_depth_mismatches,
    )
    .map_err(|message| format!("collision_hit summary: {message}"))?;
    let totals = child_object(hit, "totals", "collision_hit")?;
    for (field, expected) in [
        ("rays", total_rays),
        ("source_hits", total_source_hits),
        ("artifact_hits", total_artifact_hits),
        ("solid_rays", total_source_hits),
        ("hole_rays", total_hole_rays),
        ("common_hits", total_common_hits),
        ("solid_misses", total_solid_misses),
        ("hole_false_hits", total_hole_false_hits),
        ("depth_mismatches", total_depth_mismatches),
    ] {
        if totals.get(field).and_then(Value::as_u64) != Some(expected) {
            return Err(format!(
                "collision_hit totals.{field} does not equal the sum of part counts"
            ));
        }
    }
    let denominators = child_object(hit, "denominators", "collision_hit")?;
    for (field, expected) in [
        ("mismatch", total_rays),
        ("hole_false_hit", total_hole_rays),
        ("solid_miss", total_source_hits),
        ("depth_mismatch", total_common_hits),
    ] {
        if denominators.get(field).and_then(Value::as_u64) != Some(expected) {
            return Err(format!(
                "collision_hit.denominators.{field} does not match the summed class counts"
            ));
        }
    }
    for (field, expected) in [
        ("mismatch_denominator", total_rays),
        ("hole_false_hit_denominator", total_hole_rays),
        ("solid_miss_denominator", total_source_hits),
        ("depth_mismatch_denominator", total_common_hits),
    ] {
        if hit.get(field).and_then(Value::as_u64) != Some(expected) {
            return Err(format!(
                "collision_hit.{field} does not match the summed class denominator"
            ));
        }
    }
    for (field, expected) in [
        ("mismatch_ratio", summary_mismatch),
        ("hole_false_hit_ratio", summary_hole),
        ("solid_miss_ratio", summary_solid),
        ("depth_mismatch_ratio", summary_depth),
    ] {
        require_ratio(
            hit.get(field)
                .ok_or_else(|| format!("collision_hit missing {field}"))?,
            expected,
            &format!("collision_hit {field}"),
        )?;
    }
    let applicable = child_object(hit, "applicable", "collision_hit")?;
    bool_value(applicable, "mismatch", true, "collision_hit.applicable")?;
    bool_value(
        applicable,
        "hole_false_hit",
        total_hole_rays > 0,
        "collision_hit.applicable",
    )?;
    bool_value(applicable, "solid_miss", true, "collision_hit.applicable")?;
    bool_value(
        applicable,
        "depth_mismatch",
        true,
        "collision_hit.applicable",
    )?;
    for (name, ratio) in [
        ("mismatch", summary_mismatch),
        ("hole_false_hit", summary_hole),
        ("solid_miss", summary_solid),
        ("depth_mismatch", summary_depth),
    ] {
        if let Some(value) = ratio {
            if value > threshold + 1e-12 {
                return Err(format!(
                    "collision_hit summary {name} ratio {value} exceeds {threshold}"
                ));
            }
        }
    }
    Ok(json!({
        "method": "axis_ray_triangle_hit_comparison",
        "promise": GAME_COLLISION_PROMISE,
        "grid_resolution": GAME_COLLISION_GRID_RESOLUTION,
        "axes": ["X", "Y", "Z"],
        "tolerance_ratio": threshold,
        "depth_tolerance_basis": hit.get("depth_tolerance_basis"),
        "static_sampling_only": true,
        "solid_watertight_convex_physics_certified": false,
        "limitations": "Deterministic 20x20 ray grid per axis against source part bounds; only representative occupancy and nearest-hit depth are sampled. This is not a continuous collision, solid, watertight, convex or rigid-body validation.",
        "parts": normalized_parts,
        "totals": {
            "rays": total_rays,
            "source_hits": total_source_hits,
            "artifact_hits": total_artifact_hits,
            "solid_rays": total_source_hits,
            "hole_rays": total_hole_rays,
            "common_hits": total_common_hits,
            "solid_misses": total_solid_misses,
            "hole_false_hits": total_hole_false_hits,
            "depth_mismatches": total_depth_mismatches,
        },
        "denominators": {
            "mismatch": total_rays,
            "hole_false_hit": total_hole_rays,
            "solid_miss": total_source_hits,
            "depth_mismatch": total_common_hits,
        },
        "mismatch_denominator": total_rays,
        "hole_false_hit_denominator": total_hole_rays,
        "solid_miss_denominator": total_source_hits,
        "depth_mismatch_denominator": total_common_hits,
        "mismatch_ratio": summary_mismatch,
        "hole_false_hit_ratio": summary_hole,
        "solid_miss_ratio": summary_solid,
        "depth_mismatch_ratio": summary_depth,
        "applicable": {
            "mismatch": true,
            "hole_false_hit": total_hole_rays > 0,
            "solid_miss": true,
            "depth_mismatch": true,
        },
        "proven": true,
        "proof_status": "proven",
        "unproven_reasons": [],
        "passed": true,
        "within_tolerance": true,
    }))
}

pub(super) fn validate_collision_scope(value: &Value) -> Result<Value, String> {
    let scope = object(value, "collision_scope")?;
    if string(scope, "promise", "collision_scope")? != GAME_COLLISION_PROMISE {
        return Err("collision_scope.promise must be static_simplified_triangle_mesh".into());
    }
    for field in [
        "solid_body",
        "watertight_required",
        "convex_required",
        "rigid_body_physics",
    ] {
        bool_value(scope, field, false, "collision_scope")?;
    }
    let note = string(scope, "note", "collision_scope")?;
    Ok(json!({
        "promise": GAME_COLLISION_PROMISE,
        "solid_body": false,
        "watertight_required": false,
        "convex_required": false,
        "rigid_body_physics": false,
        "note": note,
    }))
}

fn image_bit_depth(data: &[u8], format: image::ImageFormat, label: &str) -> Result<u8, String> {
    let bit_depth = match format {
        image::ImageFormat::Png => {
            if data.len() < 29
                || data[..8] != [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]
                || data[12..16] != *b"IHDR"
            {
                return Err(format!("{label} PNG header/IHDR is invalid"));
            }
            let color_type = data[25];
            if !matches!(color_type, 0 | 2 | 3 | 4 | 6) {
                return Err(format!(
                    "{label} PNG color type {color_type} is unsupported"
                ));
            }
            data[24]
        }
        image::ImageFormat::Jpeg => {
            let mut index = 2usize;
            let mut precision = None;
            while index + 2 <= data.len() {
                if data[index] != 0xff {
                    return Err(format!("{label} JPEG segment marker is invalid"));
                }
                while index < data.len() && data[index] == 0xff {
                    index += 1;
                }
                if index >= data.len() {
                    break;
                }
                let marker = data[index];
                index += 1;
                if marker == 0xd8 || marker == 0xd9 || (0xd0..=0xd7).contains(&marker) {
                    continue;
                }
                if marker == 0xda {
                    break;
                }
                if index + 2 > data.len() {
                    break;
                }
                let length = u16::from_be_bytes([data[index], data[index + 1]]) as usize;
                if length < 2 || index + length > data.len() {
                    return Err(format!("{label} JPEG segment length is invalid"));
                }
                if matches!(
                    marker,
                    0xc0 | 0xc1
                        | 0xc2
                        | 0xc3
                        | 0xc5
                        | 0xc6
                        | 0xc7
                        | 0xc9
                        | 0xca
                        | 0xcb
                        | 0xcd
                        | 0xce
                        | 0xcf
                ) {
                    if length < 8 {
                        return Err(format!("{label} JPEG SOF segment is truncated"));
                    }
                    precision = Some(data[index + 2]);
                    break;
                }
                index += length;
            }
            precision.ok_or_else(|| format!("{label} JPEG has no SOF precision marker"))?
        }
        other => return Err(format!("{label} uses unsupported image format {other:?}")),
    };
    if bit_depth != 8 {
        return Err(format!(
            "{label} image bit depth {bit_depth} is unsupported; original 8-bit source and artifact images are required (no silent down-conversion)"
        ));
    }
    Ok(bit_depth)
}

fn decode_image(image: &GlbImage, label: &str) -> Result<(u32, u32, Vec<u8>, String, u8), String> {
    let format = match image.mime_type.as_deref() {
        Some("image/png") => image::ImageFormat::Png,
        Some("image/jpeg") => image::ImageFormat::Jpeg,
        Some(other) => return Err(format!("{label} uses unsupported image mime '{other}'")),
        None => image::guess_format(&image.data)
            .map_err(|err| format!("{label} image format is unsupported: {err}"))?,
    };
    if !matches!(format, image::ImageFormat::Png | image::ImageFormat::Jpeg) {
        return Err(format!("{label} uses unsupported image format {format:?}"));
    }
    let bit_depth = image_bit_depth(&image.data, format, label)?;
    let decoded = image::load_from_memory_with_format(&image.data, format)
        .map_err(|err| format!("{label} image could not be decoded: {err}"))?;
    let rgba = decoded.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return Err(format!("{label} decoded image has zero dimensions"));
    }
    Ok((
        width,
        height,
        rgba.into_raw(),
        format!("{format:?}"),
        bit_depth,
    ))
}

fn image_key(image: &GlbImage, index: usize, label: &str) -> Result<String, String> {
    if let Some(name) = image.name.as_deref() {
        if !name.trim().is_empty() {
            return Ok(name.to_string());
        }
    }
    if image.name.is_some() {
        return Err(format!("{label} image {index} has an empty name"));
    }
    Ok(format!("#{index}"))
}

fn compare_image_fidelity(base: &GlbReport, artifact: &GlbReport) -> Result<Value, String> {
    if !artifact.external_uris.is_empty() {
        return Err("derived GLB contains external URIs".into());
    }
    if base.images.len() != artifact.images.len() {
        return Err(format!(
            "derived GLB has {} images but baseline GLB has {}",
            artifact.images.len(),
            base.images.len()
        ));
    }
    let mut base_by_key = BTreeMap::new();
    for (index, image) in base.images.iter().enumerate() {
        let key = image_key(image, index, "baseline")?;
        if base_by_key.insert(key.clone(), image).is_some() {
            return Err(format!("baseline GLB has duplicate image identity '{key}'"));
        }
    }
    let mut artifact_by_key = BTreeMap::new();
    for (index, image) in artifact.images.iter().enumerate() {
        let key = image_key(image, index, "derived")?;
        if artifact_by_key.insert(key.clone(), image).is_some() {
            return Err(format!("derived GLB has duplicate image identity '{key}'"));
        }
    }
    if base_by_key.keys().collect::<Vec<_>>() != artifact_by_key.keys().collect::<Vec<_>>() {
        return Err("derived GLB image inventory identities differ from baseline".into());
    }
    let mut images = Vec::new();
    for (key, base_image) in &base_by_key {
        let artifact_image = artifact_by_key[key];
        let (base_w, base_h, base_rgba, base_format, base_bit_depth) =
            decode_image(base_image, &format!("baseline image '{key}'"))?;
        let (artifact_w, artifact_h, artifact_rgba, artifact_format, artifact_bit_depth) =
            decode_image(artifact_image, &format!("derived image '{key}'"))?;
        if (base_w, base_h) != (artifact_w, artifact_h) {
            return Err(format!(
                "decoded image dimensions differ for '{key}': {}x{} vs {}x{}",
                base_w, base_h, artifact_w, artifact_h
            ));
        }
        if base_bit_depth != 8 || artifact_bit_depth != 8 || base_bit_depth != artifact_bit_depth {
            return Err(format!(
                "image bit depth differs or is unsupported for '{key}': source {base_bit_depth}, artifact {artifact_bit_depth}; original 8-bit equality is required"
            ));
        }
        if base_image.width != Some(base_w) || base_image.height != Some(base_h) {
            return Err(format!(
                "baseline image '{key}' dimensions disagree with raw header"
            ));
        }
        if artifact_image.width != Some(artifact_w) || artifact_image.height != Some(artifact_h) {
            return Err(format!(
                "derived image '{key}' dimensions disagree with raw header"
            ));
        }
        if base_rgba != artifact_rgba {
            return Err(format!(
                "decoded RGBA pixels differ for image '{key}' despite matching inventory"
            ));
        }
        let base_rgba_sha = sha256::hash_bytes(&base_rgba);
        let artifact_rgba_sha = sha256::hash_bytes(&artifact_rgba);
        let base_sha = base_image
            .sha256
            .clone()
            .filter(|sha| sha.len() == 64)
            .ok_or_else(|| format!("baseline image '{key}' has no valid raw digest"))?;
        let artifact_sha = artifact_image
            .sha256
            .clone()
            .filter(|sha| sha.len() == 64)
            .ok_or_else(|| format!("derived image '{key}' has no valid raw digest"))?;
        images.push(json!({
            "name": key,
            "width": base_w,
            "height": base_h,
            "channels": 4,
            "source_bit_depth": base_bit_depth,
            "artifact_bit_depth": artifact_bit_depth,
            "source_format": base_format,
            "artifact_format": artifact_format,
            "source_bytes": base_image.data.len(),
            "artifact_bytes": artifact_image.data.len(),
            "source_sha256": base_sha,
            "artifact_sha256": artifact_sha,
            "byte_identity": base_sha == artifact_sha,
            "source_rgba_sha256": base_rgba_sha,
            "artifact_rgba_sha256": artifact_rgba_sha,
            "decoded_pixels_checked": true,
            "pixels_equal": true,
        }));
    }
    Ok(json!({
        "decoded": true,
        "method": "decoded_rgba8_pixel_equality",
        "bit_depth_policy": "require_original_8_bit_source_and_artifact",
        "supported_bit_depths": [8],
        "original_bit_depth_required": true,
        "byte_exact_required": false,
        "all_pixels_equal": true,
        "image_count": images.len(),
        "images": images,
    }))
}

fn raw_channel_links(raw: &GlbReport) -> Result<Vec<Value>, String> {
    let mut links = Vec::new();
    let mut seen = BTreeSet::new();
    for material in &raw.materials {
        for texture in &material.textures {
            let image = texture
                .image
                .clone()
                .filter(|name| !name.trim().is_empty())
                .ok_or_else(|| {
                    format!(
                        "material '{}' channel '{}' does not reference an embedded image",
                        material.name, texture.channel
                    )
                })?;
            if texture.image_sha256.is_none() {
                return Err(format!(
                    "material '{}' channel '{}' lacks embedded image bytes",
                    material.name, texture.channel
                ));
            }
            if !seen.insert((material.name.clone(), texture.channel.clone())) {
                return Err(format!(
                    "material '{}' has duplicate texture channel '{}'",
                    material.name, texture.channel
                ));
            }
            links.push(json!({
                "material": material.name,
                "channel": texture.channel,
                "image": image,
            }));
        }
    }
    links.sort_by(|a, b| {
        (a["material"].as_str(), a["channel"].as_str())
            .cmp(&(b["material"].as_str(), b["channel"].as_str()))
    });
    Ok(links)
}

pub(super) fn validate_script_image_fidelity(value: &Value, label: &str) -> Result<Value, String> {
    let fidelity = object(value, label)?;
    bool_value(fidelity, "inventory_checked", true, label)?;
    bool_value(fidelity, "inventory_matches", true, label)?;
    bool_value(fidelity, "decoded_pixels_checked", false, label)?;
    bool_value(fidelity, "decoded_pixels_verified", false, label)?;
    if string(fidelity, "decoded_pixels_status", label)? != "not_verified_by_script" {
        return Err(format!(
            "{label}.decoded_pixels_status must be not_verified_by_script"
        ));
    }
    Ok(json!({
        "inventory_checked": true,
        "inventory_matches": true,
        "decoded_pixels_checked": false,
        "decoded_pixels_verified": false,
        "decoded_pixels_status": "not_verified_by_script",
    }))
}

pub(super) fn validate_material_readback(value: &Value, label: &str) -> Result<Value, String> {
    let readback = object(value, label)?;
    bool_value(readback, "checked", true, label)?;
    for key in [
        "material_names_preserved",
        "material_pbr_preserved",
        "material_assignments_preserved",
        "uv_bindings_preserved",
        "image_links_preserved",
    ] {
        bool_value(readback, key, true, label)?;
    }
    if !array(
        readback
            .get("issues")
            .ok_or_else(|| format!("{label}.issues is missing"))?,
        &format!("{label}.issues"),
    )?
    .is_empty()
    {
        return Err(format!("{label}.issues must be empty"));
    }
    Ok(json!({
        "checked": true,
        "material_names_preserved": true,
        "material_pbr_preserved": true,
        "material_assignments_preserved": true,
        "uv_bindings_preserved": true,
        "image_links_preserved": true,
        "issues": [],
    }))
}

pub(super) fn validate_derive_checks(value: &Value, role: &str) -> Result<Value, String> {
    let checks = object(value, "derive.checks")?;
    let required_true = [
        "supported_content",
        "non_empty",
        "part_mapping_complete",
        "hierarchy_preserved",
        "materials_preserved",
        "material_pbr_preserved",
        "material_assignments_preserved",
        "uv_bindings_preserved",
        "image_links_preserved",
        "images_preserved",
        "triangle_reduction",
        "no_part_increase",
        "bounds_within_tolerance",
        "surface_error_within_tolerance",
        "geometry_changed",
        "alignment",
        "part_coverage",
        "complexity",
        "not_duplicate_of_base_glb",
        "all_ok",
    ];
    let allowed: BTreeSet<&str> = required_true
        .iter()
        .copied()
        .chain(std::iter::once("collision_hit_checks"))
        .collect();
    for key in checks.keys() {
        if !allowed.contains(key.as_str()) {
            return Err(format!(
                "derive.checks contains unknown fidelity check '{key}'"
            ));
        }
    }
    for key in required_true {
        bool_value(checks, key, true, "derive.checks")?;
    }
    if role == "collision" {
        bool_value(checks, "collision_hit_checks", true, "derive.checks")?;
    } else if !checks
        .get("collision_hit_checks")
        .is_some_and(Value::is_null)
    {
        return Err("derive.checks.collision_hit_checks must be null for lod".into());
    }
    Ok(Value::Object(checks.clone()))
}

pub(super) fn validate_verify_checks(value: &Value, role: &str) -> Result<Value, String> {
    let checks = object(value, "verify.checks")?;
    let required_true = [
        "supported_content",
        "non_empty",
        "part_mapping_complete",
        "hierarchy_preserved",
        "materials_preserved",
        "material_pbr_preserved",
        "material_assignments_preserved",
        "uv_bindings_preserved",
        "image_links_preserved",
        "images_preserved",
        "triangle_reduction",
        "no_part_increase",
        "geometry_changed",
        "not_duplicate_of_base_glb",
        "bounds_within_tolerance",
        "geometry_matches_derive",
        "surface_error_within_tolerance",
        "alignment",
        "part_coverage",
        "complexity",
        "all_ok",
    ];
    let allowed: BTreeSet<&str> = required_true
        .iter()
        .copied()
        .chain(["chain_decreasing", "collision_hit_checks"])
        .collect();
    for key in checks.keys() {
        if !allowed.contains(key.as_str()) {
            return Err(format!(
                "verify.checks contains unknown fidelity check '{key}'"
            ));
        }
    }
    for key in required_true {
        bool_value(checks, key, true, "verify.checks")?;
    }
    if role == "collision" {
        bool_value(checks, "collision_hit_checks", true, "verify.checks")?;
        if !checks.get("chain_decreasing").is_some_and(Value::is_null) {
            return Err("verify.checks.chain_decreasing must be null for collision".into());
        }
    } else {
        bool_value(checks, "chain_decreasing", true, "verify.checks")?;
        if !checks
            .get("collision_hit_checks")
            .is_some_and(Value::is_null)
        {
            return Err("verify.checks.collision_hit_checks must be null for lod".into());
        }
    }
    Ok(Value::Object(checks.clone()))
}

fn validate_summary_against_derive(
    verify_summary: &Value,
    derive_summary: &Value,
    label: &str,
) -> Result<(), String> {
    let verify_summary = object(verify_summary, label)?;
    let derive_summary = object(derive_summary, "derive.artifact")?;
    for key in ["triangles", "materials", "images", "fingerprint"] {
        if verify_summary.get(key) != derive_summary.get(key) {
            return Err(format!(
                "{label}.{key} differs from derive artifact summary"
            ));
        }
    }
    if !json_values_close(
        verify_summary
            .get("materials_detail")
            .unwrap_or(&Value::Null),
        derive_summary
            .get("materials_detail")
            .unwrap_or(&Value::Null),
        1e-9,
    ) {
        return Err(format!(
            "{label}.materials_detail differs from derive artifact summary"
        ));
    }
    let verify_parts = validate_placeholder_parts(
        verify_summary
            .get("parts")
            .ok_or_else(|| format!("{label}.parts is missing"))?,
        label,
    )?;
    let derive_parts = validate_placeholder_parts(
        derive_summary
            .get("parts")
            .ok_or_else(|| "derive.artifact.parts is missing".to_string())?,
        "derive.artifact",
    )?;
    if verify_parts.len() != derive_parts.len() {
        return Err(format!("{label}.parts count differs from derive artifact"));
    }
    for (id, derived_part) in derive_parts {
        let actual = verify_parts
            .get(&id)
            .ok_or_else(|| format!("{label}.parts is missing '{id}'"))?;
        let a = object(actual, label)?;
        let d = object(&derived_part, "derive.artifact.parts[]")?;
        for key in [
            "id",
            "label",
            "name",
            "parent",
            "type",
            "triangles",
            "materials",
            "material_slots",
            "material_face_counts",
            "material_assignment_fingerprint",
            "uv_layers",
            "uv_bindings",
            "uv_binding_fingerprint",
            "fingerprint",
        ] {
            if a.get(key) != d.get(key) {
                return Err(format!(
                    "{label}.parts[{id}].{key} differs from derive artifact readback"
                ));
            }
        }
        for key in ["bounds", "dimensions"] {
            match (d.get(key), a.get(key)) {
                (Some(Value::Null), Some(Value::Null)) | (None, None) => {}
                (Some(left), Some(right)) => {
                    if key == "bounds" {
                        if bounds_delta(left, right, label)? > 1e-5 {
                            return Err(format!(
                                "{label}.parts[{id}].bounds differs from derive artifact"
                            ));
                        }
                    } else {
                        let left = array(left, label)?;
                        let right = array(right, label)?;
                        let same = left.len() == right.len()
                            && left.len() == 3
                            && left.iter().zip(right).all(|(x, y)| {
                                matches!(
                                    (x.as_f64(), y.as_f64()),
                                    (Some(a), Some(b)) if a.is_finite()
                                        && b.is_finite()
                                        && (a - b).abs() <= 1e-5
                                )
                            });
                        if !same {
                            return Err(format!(
                                "{label}.parts[{id}].dimensions differs from derive artifact"
                            ));
                        }
                    }
                }
                _ => return Err(format!("{label}.parts[{id}].{key} presence differs")),
            }
        }
    }
    Ok(())
}

fn validate_placeholder_parts(
    parts: &Value,
    label: &str,
) -> Result<BTreeMap<String, Value>, String> {
    let items = array(parts, &format!("{label}.parts"))?;
    let mut map = BTreeMap::new();
    for item in items {
        let part = object(item, &format!("{label}.parts[]"))?;
        let id = string(part, "id", &format!("{label}.parts[]"))?;
        if map.insert(id.to_string(), item.clone()).is_some() {
            return Err(format!("{label}.parts duplicates '{id}'"));
        }
    }
    Ok(map)
}

fn validate_summary_measurements(
    derive: &Value,
    source_info: &Value,
    artifact_info: &Value,
    part_errors: &[Value],
    source_triangles: u64,
    artifact_triangles: u64,
    source_diagonal: f64,
) -> Result<(Value, Value, Value), String> {
    let measurements = child_object(object(derive, "derive")?, "measurements", "derive")?;
    let triangles = child_object(measurements, "triangles", "derive.measurements")?;
    if u64_value(triangles, "source", "measurements.triangles")? != source_triangles
        || u64_value(triangles, "artifact", "measurements.triangles")? != artifact_triangles
        || u64_value(triangles, "removed", "measurements.triangles")?
            != source_triangles - artifact_triangles
        || !close_enough(
            f64_value(triangles, "kept_ratio", "measurements.triangles")?,
            artifact_triangles as f64 / source_triangles as f64,
            1e-9,
        )
        || triangles.get("reduced").and_then(Value::as_bool) != Some(true)
    {
        return Err("derive.measurements.triangles is inconsistent with raw artifacts".into());
    }

    let bounds = child_object(measurements, "bounds", "derive.measurements")?;
    let bounds_ratio = f64_value(bounds, "tolerance_ratio", "measurements.bounds")?;
    let bounds_tolerance = f64_value(bounds, "tolerance_m", "measurements.bounds")?;
    let bounds_max = f64_value(bounds, "max_delta_m", "measurements.bounds")?;
    let bounds_global = f64_value(bounds, "max_global_delta_m", "measurements.bounds")?;
    let bounds_part = f64_value(bounds, "max_part_delta_m", "measurements.bounds")?;
    let bounds_max_ratio = f64_value(bounds, "max_part_error_ratio", "measurements.bounds")?;
    let bounds_global_ratio = f64_value(bounds, "error_ratio", "measurements.bounds")?;
    let expected_part_ratio = part_errors
        .iter()
        .filter_map(|part| part["bounds_error_ratio"].as_f64())
        .fold(0.0f64, f64::max);
    if !close_enough(bounds_ratio, GAME_MAX_BOUNDS_ERROR_RATIO, 1e-12)
        || !close_enough(bounds_tolerance, bounds_ratio * source_diagonal, 1e-9)
        || bounds_max < 0.0
        || bounds_global < 0.0
        || bounds_part < 0.0
        || bounds_max > bounds_tolerance + 1e-12
        || bounds_global > bounds_tolerance + 1e-12
        || bounds_part > bounds_tolerance + 1e-12
        || !close_enough(bounds_global_ratio, bounds_global / source_diagonal, 1e-9)
        || !close_enough(bounds_max_ratio, expected_part_ratio, 1e-9)
        || bounds_max_ratio > bounds_ratio + 1e-12
        || bounds
            .get("own_part_tolerances_enforced")
            .and_then(Value::as_bool)
            != Some(true)
        || bounds
            .get("scene_within_tolerance")
            .and_then(Value::as_bool)
            != Some(true)
        || bounds
            .get("parts_within_tolerance")
            .and_then(Value::as_bool)
            != Some(true)
        || bounds.get("within_tolerance").and_then(Value::as_bool) != Some(true)
    {
        return Err(
            "derive.measurements.bounds violates own-part or scene tolerance evidence".into(),
        );
    }

    let surface = child_object(measurements, "surface", "derive.measurements")?;
    let surface_ratio = f64_value(surface, "tolerance_ratio", "measurements.surface")?;
    let surface_tolerance = f64_value(surface, "tolerance_m", "measurements.surface")?;
    let surface_max = f64_value(surface, "max_error_m", "measurements.surface")?;
    let surface_rms = f64_value(surface, "rms_error_m", "measurements.surface")?;
    let surface_error_ratio = f64_value(surface, "error_ratio", "measurements.surface")?;
    let surface_max_part_ratio =
        f64_value(surface, "max_part_error_ratio", "measurements.surface")?;
    let expected_part_surface_ratio = part_errors
        .iter()
        .filter_map(|part| part["surface_error_ratio"].as_f64())
        .fold(0.0f64, f64::max);
    if string(surface, "method", "measurements.surface")?
        != "bidirectional_surface_samples_to_surface"
        || string(surface, "sample_method", "measurements.surface")?
            != "deterministic_vertices_plus_four_interior_barycentric_samples_per_triangle"
        || string(surface, "units", "measurements.surface")? != "meters"
        || surface
            .get("includes_triangle_interiors")
            .and_then(Value::as_bool)
            != Some(true)
        || surface
            .get("barycentric_interior_samples_per_triangle")
            .and_then(Value::as_u64)
            != Some(4)
        || !close_enough(surface_ratio, GAME_MAX_SURFACE_ERROR_RATIO, 1e-12)
        || !close_enough(surface_tolerance, surface_ratio * source_diagonal, 1e-9)
        || surface_max < 0.0
        || surface_rms < 0.0
        || surface_rms > surface_max + 1e-12
        || surface_max > surface_tolerance + 1e-12
        || !close_enough(surface_error_ratio, surface_max / source_diagonal, 1e-9)
        || !close_enough(surface_max_part_ratio, expected_part_surface_ratio, 1e-9)
        || surface_max_part_ratio > surface_ratio + 1e-12
        || !close_enough(
            surface_max,
            part_errors
                .iter()
                .filter_map(|part| part["surface_error_m"].as_f64())
                .fold(0.0f64, f64::max),
            1e-9,
        )
        || surface
            .get("own_part_tolerances_enforced")
            .and_then(Value::as_bool)
            != Some(true)
        || surface
            .get("scene_within_tolerance")
            .and_then(Value::as_bool)
            != Some(true)
        || surface
            .get("parts_within_tolerance")
            .and_then(Value::as_bool)
            != Some(true)
        || surface.get("within_tolerance").and_then(Value::as_bool) != Some(true)
    {
        return Err(
            "derive.measurements.surface violates bidirectional own-part tolerance evidence".into(),
        );
    }
    let directions = child_object(surface, "directions", "measurements.surface")?;
    let source_vertices = source_info["vertices"].as_u64().unwrap_or(0);
    let artifact_vertices = artifact_info["vertices"].as_u64().unwrap_or(0);
    let mut sample_count = 0u64;
    let mut vertex_samples = 0u64;
    let mut interior_samples = 0u64;
    let mut direction_max = 0.0f64;
    for (key, vertices, triangles) in [
        ("source_to_artifact", source_vertices, source_triangles),
        ("artifact_to_source", artifact_vertices, artifact_triangles),
    ] {
        let direction = child_object(directions, key, "measurements.surface.directions")?;
        let expected_samples = vertices + triangles * 4;
        let samples = u64_value(direction, "samples", key)?;
        let vertex = u64_value(direction, "vertex_samples", key)?;
        let interior = u64_value(direction, "interior_samples", key)?;
        let max = f64_value(direction, "max_error_m", key)?;
        let rms = f64_value(direction, "rms_error_m", key)?;
        if samples != expected_samples
            || vertex != vertices
            || interior != triangles * 4
            || samples != vertex + interior
            || max < 0.0
            || rms < 0.0
            || rms > max + 1e-12
        {
            return Err(format!(
                "derive.measurements.surface.directions.{key} sample/error evidence is invalid"
            ));
        }
        sample_count += samples;
        vertex_samples += vertex;
        interior_samples += interior;
        direction_max = direction_max.max(max);
    }
    if surface.get("sample_count").and_then(Value::as_u64) != Some(sample_count)
        || surface.get("vertex_samples").and_then(Value::as_u64) != Some(vertex_samples)
        || surface.get("interior_samples").and_then(Value::as_u64) != Some(interior_samples)
        || !close_enough(direction_max, surface_max, 1e-9)
    {
        return Err("derive.measurements.surface direction totals are inconsistent".into());
    }
    let image_fidelity = validate_script_image_fidelity(
        measurements
            .get("image_fidelity")
            .ok_or_else(|| "derive.measurements.image_fidelity is missing".to_string())?,
        "derive.measurements.image_fidelity",
    )?;
    let material_readback = validate_material_readback(
        measurements
            .get("material_readback")
            .ok_or_else(|| "derive.measurements.material_readback is missing".to_string())?,
        "derive.measurements.material_readback",
    )?;

    let bounds_normalized = json!({
        "max_error_m": bounds_max,
        "max_global_error_m": bounds_global,
        "max_part_error_m": bounds_part,
        "tolerance_m": bounds_tolerance,
        "tolerance_ratio": bounds_ratio,
        "error_ratio": bounds_global_ratio,
        "max_part_error_ratio": bounds_max_ratio,
        "own_part_tolerances_enforced": true,
        "scene_within_tolerance": true,
        "parts_within_tolerance": true,
        "within_tolerance": true,
    });
    let surface_normalized = json!({
        "method": "bidirectional_surface_samples_to_surface",
        "sample_method": "deterministic_vertices_plus_four_interior_barycentric_samples_per_triangle",
        "distance_source": surface.get("distance_source").cloned().unwrap_or(Value::Null),
        "units": "meters",
        "includes_triangle_interiors": true,
        "barycentric_interior_samples_per_triangle": 4,
        "directions": directions,
        "sample_count": sample_count,
        "source_vertices": source_vertices,
        "artifact_vertices": artifact_vertices,
        "vertex_samples": vertex_samples,
        "interior_samples": interior_samples,
        "max_error_m": surface_max,
        "rms_error_m": surface_rms,
        "error_ratio": surface_error_ratio,
        "max_part_error_ratio": surface_max_part_ratio,
        "tolerance_ratio": surface_ratio,
        "tolerance_m": surface_tolerance,
        "tolerance_basis": surface.get("tolerance_basis").cloned().unwrap_or(Value::Null),
        "own_part_tolerances_enforced": true,
        "scene_within_tolerance": true,
        "parts_within_tolerance": true,
        "within_tolerance": true,
    });
    let script_fidelity = json!({
        "image_fidelity": image_fidelity,
        "material_readback": material_readback,
    });
    Ok((bounds_normalized, surface_normalized, script_fidelity))
}

fn validate_and_normalize(
    input: &GameRoleInput<'_>,
    raw: &GlbReport,
    sha256: &str,
    bytes: u64,
    derive: &Value,
    verify: &Value,
) -> Result<(Value, Vec<Value>), String> {
    let derive_obj = object(derive, "derive")?;
    if derive_obj.get("ok").and_then(Value::as_bool) != Some(true)
        || string(derive_obj, "schema", "derive")? != "bk.optimize.derive/1"
        || string(derive_obj, "action", "derive")? != "derive"
        || string(derive_obj, "kind", "derive")? != input.role
        || derive_obj.get("changed").and_then(Value::as_bool) != Some(true)
        || derive_obj.get("reduced").and_then(Value::as_bool) != Some(true)
        || string(derive_obj, "policy", "derive")? != "decimated"
    {
        return Err("derive report is not a completed reduced derivation".into());
    }
    let expected_level = input.lod.map(Value::from).unwrap_or(Value::Null);
    if derive_obj.get("level").cloned().unwrap_or(Value::Null) != expected_level {
        return Err("derive.level does not match the requested LOD".into());
    }
    let expected_params = expected_parameters(input);
    if !derive_obj
        .get("parameters")
        .is_some_and(|value| json_values_close(value, &expected_params, 1e-12))
    {
        return Err("derive.parameters differs from the fixed game derivation config".into());
    }
    let tool = validate_tool(
        derive_obj
            .get("tool_versions")
            .ok_or_else(|| "derive.tool_versions is missing".to_string())?,
        input,
        "derive.tool_versions",
    )?;

    let parent = child_object(derive_obj, "parent", "derive")?;
    if string(parent, "sha256", "derive.parent")? != input.base_sha256
        || u64_value(parent, "bytes", "derive.parent")? != input.base_bytes
        || string(parent, "path", "derive.parent")? != input.base_relative_path
        || parent.get("digest_source").and_then(Value::as_str) != Some("caller_supplied")
    {
        return Err("derive.parent does not bind the staged baseline GLB".into());
    }

    let source_diagonal = input.base_diagonal_m;
    let source_info = validate_summary(
        derive_obj
            .get("source")
            .ok_or_else(|| "derive.source is missing".to_string())?,
        input.base_raw,
        input.target_parts,
        "derive.source",
        Some(source_diagonal),
    )?;
    let artifact_info = validate_summary(
        derive_obj
            .get("artifact")
            .ok_or_else(|| "derive.artifact is missing".to_string())?,
        raw,
        input.target_parts,
        "derive.artifact",
        None,
    )?;
    let artifact_triangle_count = artifact_info["triangles"].as_u64().unwrap_or(0);
    let source_triangle_count = source_info["triangles"].as_u64().unwrap_or(0);
    if artifact_triangle_count == 0 || artifact_triangle_count >= source_triangle_count {
        return Err("derived artifact does not strictly reduce triangles".into());
    }
    if source_info["materials"] != artifact_info["materials"] {
        return Err("derived artifact material names differ from source".into());
    }
    if !json_values_close(
        &source_info["materials_detail"],
        &artifact_info["materials_detail"],
        1e-9,
    ) {
        return Err("derived artifact material/PBR details differ from source".into());
    }
    if source_info["images"] != artifact_info["images"] {
        return Err("derived artifact image inventory differs from source".into());
    }
    if source_info["fingerprint"] == artifact_info["fingerprint"] {
        return Err("derived artifact geometry fingerprint equals source".into());
    }
    let source_parts = validate_placeholder_parts(
        source_info
            .get("parts")
            .ok_or_else(|| "derive.source.parts is missing".to_string())?,
        "derive.source",
    )?;
    let artifact_parts = validate_placeholder_parts(
        artifact_info
            .get("parts")
            .ok_or_else(|| "derive.artifact.parts is missing".to_string())?,
        "derive.artifact",
    )?;
    let mapping = validate_mapping(
        input,
        &source_parts,
        &artifact_parts,
        derive_obj
            .get("part_mapping")
            .ok_or_else(|| "derive.part_mapping is missing".to_string())?,
        &source_info,
        &artifact_info,
    )?;
    if mapping.source_triangles != input.base_raw.triangles
        || mapping.artifact_triangles != raw.triangles
    {
        return Err("derive part mapping triangle sums do not match raw GLBs".into());
    }
    let mut mesh_ids: Vec<String> = mapping
        .part_errors
        .iter()
        .filter_map(|part| part["source_id"].as_str().map(str::to_string))
        .collect();
    mesh_ids.sort();
    let mut beliefs: Vec<String> = mapping
        .reduced_meshes
        .iter()
        .chain(mapping.preserved_meshes.iter())
        .cloned()
        .collect();
    beliefs.sort();
    if beliefs != mesh_ids {
        return Err("derive reduced/preserved mesh lists do not cover every MESH part".into());
    }
    let derive_checks = validate_derive_checks(
        derive_obj
            .get("checks")
            .ok_or_else(|| "derive.checks is missing".to_string())?,
        input.role,
    )?;
    let (bounds_error, surface_error, script_evidence) = validate_summary_measurements(
        derive,
        &source_info,
        &artifact_info,
        &mapping.part_errors,
        source_info["triangles"].as_u64().unwrap_or(0),
        raw.triangles,
        source_diagonal,
    )?;
    let script_image_fidelity = script_evidence["image_fidelity"].clone();
    let material_readback = script_evidence["material_readback"].clone();
    let measurements = child_object(derive_obj, "measurements", "derive")?;
    let (collision_scope, collision_hit) = if input.role == "collision" {
        let scope = validate_collision_scope(
            derive_obj
                .get("collision_scope")
                .ok_or_else(|| "derive.collision_scope is missing".to_string())?,
        )?;
        let mut diagonals = BTreeMap::new();
        for part in &mapping.part_errors {
            let id = string(
                object(part, "derive.errors.parts[]")?,
                "source_id",
                "derive.errors.parts[]",
            )?;
            let diagonal = object(part, "derive.errors.parts[]")?
                .get("source_diagonal_m")
                .and_then(Value::as_f64)
                .ok_or_else(|| "derive per-part diagonal is missing".to_string())?;
            diagonals.insert(id.to_string(), diagonal);
        }
        let hit = normalize_collision_hit(
            measurements
                .get("collision_hit")
                .ok_or_else(|| "derive.measurements.collision_hit is missing".to_string())?,
            GAME_MAX_COLLISION_HIT_MISMATCH_RATIO,
            &mesh_ids,
            &diagonals,
        )?;
        (scope, hit)
    } else {
        if !derive_obj
            .get("collision_scope")
            .is_some_and(Value::is_null)
        {
            return Err("LOD derive.collision_scope must be null".into());
        }
        if !measurements
            .get("collision_hit")
            .is_some_and(Value::is_null)
        {
            return Err("LOD derive.measurements.collision_hit must be null".into());
        }
        (Value::Null, Value::Null)
    };

    // Verify report validation.
    let verify_obj = object(verify, "verify")?;
    if verify_obj.get("ok").and_then(Value::as_bool) != Some(true)
        || string(verify_obj, "schema", "verify")? != "bk.optimize.verify/1"
        || string(verify_obj, "action", "verify")? != "verify"
        || verify_obj.get("read_only").and_then(Value::as_bool) != Some(true)
        || verify_obj.get("changed").and_then(Value::as_bool) != Some(false)
        || string(verify_obj, "kind", "verify")? != input.role
        || verify_obj.get("level").cloned().unwrap_or(Value::Null) != expected_level
    {
        return Err("verify report is not a read-only successful verification".into());
    }
    if verify_obj.get("parent") != derive_obj.get("parent") {
        return Err("verify.parent differs from derive.parent".into());
    }
    let v_artifact = child_object(verify_obj, "artifact", "verify")?;
    if string(v_artifact, "sha256", "verify.artifact")? != sha256
        || u64_value(v_artifact, "bytes", "verify.artifact")? != bytes
        || string(v_artifact, "path", "verify.artifact")? != input.artifact_relative_path
        || v_artifact.get("digest_source").and_then(Value::as_str) != Some("caller_supplied")
    {
        return Err("verify.artifact does not bind the staged derived artifact".into());
    }
    if !verify_obj
        .get("parameters")
        .is_some_and(|value| json_values_close(value, &expected_params, 1e-12))
    {
        return Err("verify.parameters differs from the fixed game derivation config".into());
    }
    let verify_tool = validate_tool(
        verify_obj
            .get("tool_versions")
            .ok_or_else(|| "verify.tool_versions is missing".to_string())?,
        input,
        "verify.tool_versions",
    )?;
    if verify_tool != tool {
        return Err("verify.tool_versions differs from derive.tool_versions".into());
    }
    let v_source = child_object(verify_obj, "source", "verify")?;
    if v_source.get("triangles").and_then(Value::as_u64)
        != Some(source_info["triangles"].as_u64().unwrap_or(u64::MAX))
        || v_source
            .get("diagonal_m")
            .and_then(Value::as_f64)
            .is_none_or(|value| !close_enough(value, source_diagonal, 1e-5))
        || v_source.get("parts").and_then(Value::as_u64) != Some(input.target_parts.len() as u64)
        || v_source.get("materials") != source_info.get("materials")
        || !json_values_close(
            v_source.get("materials_detail").unwrap_or(&Value::Null),
            source_info.get("materials_detail").unwrap_or(&Value::Null),
            1e-9,
        )
        || v_source.get("images") != source_info.get("images")
        || v_source.get("fingerprint") != source_info.get("fingerprint")
    {
        return Err("verify.source summary differs from the derive source summary".into());
    }
    bounds_equal(
        v_source
            .get("bounds")
            .ok_or_else(|| "verify.source.bounds is missing".to_string())?,
        source_info
            .get("bounds")
            .ok_or_else(|| "derive.source.bounds is missing".to_string())?,
        1e-5,
        "verify.source.bounds",
    )?;
    if !json_values_close(
        v_source.get("dimensions").unwrap_or(&Value::Null),
        source_info.get("dimensions").unwrap_or(&Value::Null),
        1e-9,
    ) {
        return Err("verify.source.dimensions differs from derive source".into());
    }
    let verify_artifact_info = validate_summary(
        verify_obj
            .get("artifact_scene")
            .ok_or_else(|| "verify.artifact_scene is missing".to_string())?,
        raw,
        input.target_parts,
        "verify.artifact_scene",
        None,
    )?;
    validate_summary_against_derive(
        verify_obj
            .get("artifact_scene")
            .ok_or_else(|| "verify.artifact_scene is missing".to_string())?,
        derive_obj
            .get("artifact")
            .ok_or_else(|| "derive.artifact is missing".to_string())?,
        "verify.artifact_scene",
    )?;
    if !json_values_close(
        verify_obj["artifact_scene"]
            .get("materials_detail")
            .unwrap_or(&Value::Null),
        source_info.get("materials_detail").unwrap_or(&Value::Null),
        1e-9,
    ) {
        return Err("verify reopened material/PBR details differ from source".into());
    }
    let verify_checks = validate_verify_checks(
        verify_obj
            .get("checks")
            .ok_or_else(|| "verify.checks is missing".to_string())?,
        input.role,
    )?;
    if !json_values_close(
        verify_obj.get("part_mapping").unwrap_or(&Value::Null),
        derive_obj.get("part_mapping").unwrap_or(&Value::Null),
        1e-9,
    ) {
        return Err("verify.part_mapping differs from derive.part_mapping".into());
    }
    if verify_obj.get("collision_scope") != derive_obj.get("collision_scope") {
        return Err("verify.collision_scope differs from derive.collision_scope".into());
    }
    let v_measurements = child_object(verify_obj, "measurements", "verify")?;
    let v_triangles = child_object(v_measurements, "triangles", "verify.measurements")?;
    if u64_value(v_triangles, "source", "verify.measurements.triangles")?
        != source_info["triangles"].as_u64().unwrap_or(0)
        || u64_value(v_triangles, "artifact", "verify.measurements.triangles")? != raw.triangles
        || u64_value(v_triangles, "removed", "verify.measurements.triangles")?
            != source_info["triangles"].as_u64().unwrap_or(0) - raw.triangles
        || !close_enough(
            f64_value(v_triangles, "kept_ratio", "verify.measurements.triangles")?,
            raw.triangles as f64 / source_info["triangles"].as_u64().unwrap_or(1) as f64,
            1e-9,
        )
        || v_triangles.get("reduced").and_then(Value::as_bool) != Some(true)
    {
        return Err("verify.measurements.triangles is inconsistent with the raw artifact".into());
    }
    let v_bounds = child_object(v_measurements, "bounds", "verify.measurements")?;
    let max_delta = f64_value(v_bounds, "max_delta_m", "verify.measurements.bounds")?;
    let v_tolerance = f64_value(v_bounds, "tolerance_m", "verify.measurements.bounds")?;
    let v_ratio = f64_value(v_bounds, "tolerance_ratio", "verify.measurements.bounds")?;
    let v_part_ratio = f64_value(
        v_bounds,
        "max_part_error_ratio",
        "verify.measurements.bounds",
    )?;
    let d_bounds = object(&bounds_error, "derive.measurements.bounds")?;
    let d_bounds_max = f64_value(d_bounds, "max_error_m", "derive.measurements.bounds")?;
    if !close_enough(v_ratio, GAME_MAX_BOUNDS_ERROR_RATIO, 1e-12)
        || !close_enough(
            v_tolerance,
            GAME_MAX_BOUNDS_ERROR_RATIO * source_diagonal,
            1e-9,
        )
        || max_delta < 0.0
        || max_delta > v_tolerance + 1e-12
        || v_part_ratio < 0.0
        || v_part_ratio > v_ratio + 1e-12
        || v_bounds
            .get("own_part_tolerances_enforced")
            .and_then(Value::as_bool)
            != Some(true)
        || v_bounds
            .get("scene_within_tolerance")
            .and_then(Value::as_bool)
            != Some(true)
        || v_bounds
            .get("parts_within_tolerance")
            .and_then(Value::as_bool)
            != Some(true)
        || v_bounds.get("within_tolerance").and_then(Value::as_bool) != Some(true)
        || !close_enough(max_delta, d_bounds_max, 1e-9)
    {
        return Err("verify.measurements.bounds does not match the derive bounds evidence".into());
    }
    let v_surface = child_object(v_measurements, "surface", "verify.measurements")?;
    let d_surface = object(&surface_error, "surface")?;
    let v_surface_part_ratio = f64_value(
        v_surface,
        "max_part_error_ratio",
        "verify.measurements.surface",
    )?;
    let v_surface_max = f64_value(v_surface, "max_error_m", "verify.measurements.surface")?;
    let v_surface_rms = f64_value(v_surface, "rms_error_m", "verify.measurements.surface")?;
    let v_surface_error_ratio = f64_value(v_surface, "error_ratio", "verify.measurements.surface")?;
    let v_surface_tolerance = f64_value(v_surface, "tolerance_m", "verify.measurements.surface")?;
    let v_surface_tolerance_ratio =
        f64_value(v_surface, "tolerance_ratio", "verify.measurements.surface")?;
    if string(v_surface, "method", "verify.measurements.surface")?
        != "bidirectional_surface_samples_to_surface"
        || string(v_surface, "sample_method", "verify.measurements.surface")?
            != "deterministic_vertices_plus_four_interior_barycentric_samples_per_triangle"
        || v_surface
            .get("includes_triangle_interiors")
            .and_then(Value::as_bool)
            != Some(true)
        || v_surface
            .get("barycentric_interior_samples_per_triangle")
            .and_then(Value::as_u64)
            != Some(4)
        || !json_values_close(
            v_surface.get("directions").unwrap_or(&Value::Null),
            d_surface.get("directions").unwrap_or(&Value::Null),
            1e-9,
        )
        || !json_values_close(
            v_surface.get("sample_count").unwrap_or(&Value::Null),
            d_surface.get("sample_count").unwrap_or(&Value::Null),
            1e-9,
        )
        || !json_values_close(
            v_surface.get("vertex_samples").unwrap_or(&Value::Null),
            d_surface.get("vertex_samples").unwrap_or(&Value::Null),
            1e-9,
        )
        || !json_values_close(
            v_surface.get("interior_samples").unwrap_or(&Value::Null),
            d_surface.get("interior_samples").unwrap_or(&Value::Null),
            1e-9,
        )
        || !close_enough(
            v_surface_max,
            f64_value(d_surface, "max_error_m", "derive.measurements.surface")?,
            1e-9,
        )
        || !close_enough(
            v_surface_rms,
            f64_value(d_surface, "rms_error_m", "derive.measurements.surface")?,
            1e-9,
        )
        || !close_enough(
            v_surface_error_ratio,
            f64_value(d_surface, "error_ratio", "derive.measurements.surface")?,
            1e-9,
        )
        || !close_enough(
            v_surface_tolerance_ratio,
            f64_value(d_surface, "tolerance_ratio", "derive.measurements.surface")?,
            1e-9,
        )
        || !close_enough(
            v_surface_tolerance,
            f64_value(d_surface, "tolerance_m", "derive.measurements.surface")?,
            1e-9,
        )
        || !close_enough(
            v_surface_part_ratio,
            f64_value(
                d_surface,
                "max_part_error_ratio",
                "derive.measurements.surface",
            )?,
            1e-9,
        )
        || v_surface_max < 0.0
        || v_surface_rms < 0.0
        || v_surface_rms > v_surface_max + 1e-12
        || v_surface_max > v_surface_tolerance + 1e-12
        || v_surface_error_ratio < 0.0
        || v_surface_tolerance_ratio <= 0.0
        || (v_surface_tolerance_ratio - GAME_MAX_SURFACE_ERROR_RATIO).abs() > 1e-12
        || v_surface_part_ratio < 0.0
        || v_surface_part_ratio > v_surface_tolerance_ratio + 1e-12
        || v_surface
            .get("own_part_tolerances_enforced")
            .and_then(Value::as_bool)
            != Some(true)
        || v_surface
            .get("scene_within_tolerance")
            .and_then(Value::as_bool)
            != Some(true)
        || v_surface
            .get("parts_within_tolerance")
            .and_then(Value::as_bool)
            != Some(true)
        || v_surface.get("within_tolerance").and_then(Value::as_bool) != Some(true)
    {
        return Err("verify.measurements.surface differs from derive surface evidence".into());
    }
    let v_readback = child_object(v_measurements, "readback", "verify.measurements")?;
    bool_value(
        v_readback,
        "matches_expected_geometry",
        true,
        "verify.measurements.readback",
    )?;
    let readback_delta = f64_value(
        v_readback,
        "bounds_max_delta_vs_expected_m",
        "verify.measurements.readback",
    )?;
    let readback_tolerance = f64_value(
        v_readback,
        "bounds_tolerance_m",
        "verify.measurements.readback",
    )?;
    if readback_delta < 0.0
        || readback_tolerance <= 0.0
        || readback_delta > readback_tolerance + 1e-12
    {
        return Err("verify readback bounds delta exceeds tolerance".into());
    }
    let _ = validate_script_image_fidelity(
        v_measurements
            .get("image_fidelity")
            .ok_or_else(|| "verify.measurements.image_fidelity is missing".to_string())?,
        "verify.measurements.image_fidelity",
    )?;
    let verify_material_readback = validate_material_readback(
        v_measurements
            .get("material_readback")
            .ok_or_else(|| "verify.measurements.material_readback is missing".to_string())?,
        "verify.measurements.material_readback",
    )?;
    let verify_chain = if input.role == "lod" {
        let chain = child_object(v_measurements, "chain", "verify.measurements")?;
        if u64_value(chain, "baseline_triangles", "verify.measurements.chain")?
            != source_info["triangles"].as_u64().unwrap_or(0)
            || u64_value(chain, "previous_triangles", "verify.measurements.chain")?
                != source_info["triangles"].as_u64().unwrap_or(0)
            || string(chain, "previous_source", "verify.measurements.chain")?
                != "expected_source_baseline"
            || u64_value(chain, "artifact_triangles", "verify.measurements.chain")? != raw.triangles
            || chain.get("decreasing").and_then(Value::as_bool) != Some(true)
        {
            return Err("verify LOD1 chain does not bind baseline and artifact triangles".into());
        }
        Value::Object(chain.clone())
    } else {
        if !v_measurements.get("chain").is_some_and(Value::is_null) {
            return Err("collision verify.measurements.chain must be null".into());
        }
        Value::Null
    };
    if input.role == "collision" {
        let v_hit = object(
            v_measurements
                .get("collision_hit")
                .ok_or_else(|| "verify.measurements.collision_hit is missing".to_string())?,
            "verify.measurements.collision_hit",
        )?;
        if string(v_hit, "source", "verify.measurements.collision_hit")?
            != "expected_derived_hit_check_bound_to_actual_artifact_occupancy_fingerprint"
            || string(v_hit, "promise", "verify.measurements.collision_hit")?
                != GAME_COLLISION_PROMISE
            || v_hit.get("grid_resolution").and_then(Value::as_u64)
                != Some(GAME_COLLISION_GRID_RESOLUTION)
            || v_hit
                .get("tolerance_ratio")
                .and_then(Value::as_f64)
                .is_none_or(|value| {
                    !close_enough(value, GAME_MAX_COLLISION_HIT_MISMATCH_RATIO, 1e-12)
                })
            || v_hit
                .get("ratios_rechecked_from_counts")
                .and_then(Value::as_bool)
                != Some(true)
            || v_hit.get("passed").and_then(Value::as_bool) != Some(true)
            || v_hit.get("actual_occupancy_match").and_then(Value::as_bool) != Some(true)
            || v_hit.get("actual_counts_match").and_then(Value::as_bool) != Some(true)
            || !json_values_close(
                v_hit.get("expected").unwrap_or(&Value::Null),
                measurements.get("collision_hit").unwrap_or(&Value::Null),
                1e-9,
            )
        {
            return Err("verify collision occupancy evidence is incomplete or not passing".into());
        }
        let totals_recheck = child_object(v_hit, "totals_recheck", "verify.collision_hit")?;
        let expected_hits = collision_hit["totals"]["artifact_hits"]
            .as_u64()
            .unwrap_or(u64::MAX);
        if totals_recheck
            .get("expected_artifact_hits")
            .and_then(Value::as_u64)
            != Some(expected_hits)
            || totals_recheck
                .get("actual_artifact_hits")
                .and_then(Value::as_u64)
                != Some(expected_hits)
            || totals_recheck
                .get("artifact_hits_match")
                .and_then(Value::as_bool)
                != Some(true)
            || totals_recheck
                .get("summary_counts_valid")
                .and_then(Value::as_bool)
                != Some(true)
        {
            return Err("verify collision totals recheck does not match derived occupancy".into());
        }
        let hit_parts = array(
            v_hit
                .get("parts")
                .ok_or_else(|| "verify.collision_hit.parts is missing".to_string())?,
            "verify.collision_hit.parts",
        )?;
        if hit_parts.len() != mesh_ids.len() {
            return Err("verify collision parts do not cover MESH parts".into());
        }
        let normalized_parts: BTreeMap<String, &Value> = collision_hit["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|part| part["source_id"].as_str().map(|id| (id.to_string(), part)))
            .collect();
        let mut seen_parts = BTreeSet::new();
        for actual in hit_parts {
            let actual = object(actual, "verify.collision_hit.parts[]")?;
            let id = string(actual, "source_id", "verify.collision_hit.parts[]")?;
            if !seen_parts.insert(id.to_string()) {
                return Err(format!("verify collision parts duplicate '{id}'"));
            }
            let expected = normalized_parts
                .get(id)
                .ok_or_else(|| format!("verify collision parts unexpected '{id}'"))?;
            if actual.get("occupancy_match").and_then(Value::as_bool) != Some(true)
                || actual.get("artifact_hits_match").and_then(Value::as_bool) != Some(true)
                || actual.get("counts_recheck_passed").and_then(Value::as_bool) != Some(true)
                || actual.get("passed_in_derive").and_then(Value::as_bool) != Some(true)
                || actual.get("actual_occupancy_fingerprint")
                    != actual.get("expected_artifact_occupancy_fingerprint")
                || actual.get("actual_occupancy_fingerprint")
                    != expected.get("artifact_occupancy_fingerprint")
                || actual.get("actual_artifact_hits") != expected.get("artifact_hits")
                || actual.get("expected_artifact_hits") != expected.get("artifact_hits")
            {
                return Err(format!(
                    "verify collision part '{id}' occupancy readback is not passing"
                ));
            }
            for key in [
                "rays",
                "source_hits",
                "solid_rays",
                "hole_rays",
                "common_hits",
                "solid_misses",
                "hole_false_hits",
                "depth_mismatches",
                "mismatch_denominator",
                "hole_false_hit_denominator",
                "solid_miss_denominator",
                "depth_mismatch_denominator",
                "applicable",
                "proven",
            ] {
                if actual.get(key) != expected.get(key) {
                    return Err(format!(
                        "verify collision part '{id}' field {key} differs from derived evidence"
                    ));
                }
            }
            for key in [
                "mismatch_ratio",
                "hole_false_hit_ratio",
                "solid_miss_ratio",
                "depth_mismatch_ratio",
            ] {
                let same = match (actual.get(key), expected.get(key)) {
                    (Some(Value::Null), Some(Value::Null)) => true,
                    (Some(left), Some(right)) => match (left.as_f64(), right.as_f64()) {
                        (Some(left), Some(right)) => close_enough(left, right, 1e-12),
                        _ => false,
                    },
                    _ => false,
                };
                if !same {
                    return Err(format!(
                        "verify collision part '{id}' field {key} differs from derived evidence"
                    ));
                }
            }
        }
        if seen_parts.len() != mesh_ids.len() {
            return Err("verify collision parts do not match every MESH part".into());
        }
    } else {
        if !v_measurements
            .get("collision_hit")
            .is_some_and(Value::is_null)
        {
            return Err("LOD verify.measurements.collision_hit must be null".into());
        }
    }

    // Raw GLB, effective material channels and decoded pixel fidelity.
    let base_links = raw_channel_links(input.base_raw)?;
    let derived_links = raw_channel_links(raw)?;
    if base_links != derived_links {
        return Err("derived GLB effective material channel links differ from baseline".into());
    }
    let image_pixels = compare_image_fidelity(input.base_raw, raw)?;
    let pixel_count = image_pixels["image_count"].as_u64().unwrap_or(u64::MAX);
    if pixel_count != raw.images.len() as u64 || pixel_count != input.base_raw.images.len() as u64 {
        return Err("decoded pixel evidence count does not match raw embedded images".into());
    }
    let texture_count = raw.images.len() as u64;
    let actual_texture_px = raw
        .max_texture_edge_px()
        .ok_or_else(|| "derived GLB texture dimensions could not be verified".to_string())?;
    if texture_count == 0 && actual_texture_px != 0
        || texture_count > 0 && actual_texture_px == 0
        || actual_texture_px > GAME_MAX_TEXTURE_PX
        || raw.triangles > GAME_MAX_TRIANGLES
    {
        return Err("derived artifact exceeds the game triangle or texture budget".into());
    }
    if texture_count > 0 && base_links.is_empty() {
        return Err(
            "derived GLB has embedded images but no effective material channel link".into(),
        );
    }
    if texture_count == 0 && !base_links.is_empty() {
        return Err("derived GLB has material channel links but no images".into());
    }
    let pixel_names: BTreeSet<String> = image_pixels["images"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|image| image["name"].as_str().map(str::to_string))
        .collect();
    for link in &base_links {
        let image = link["image"].as_str().unwrap_or("");
        if !pixel_names.contains(image) {
            return Err(format!(
                "material channel link references image '{image}' without decoded pixel evidence"
            ));
        }
    }
    let part_bindings: Vec<Value> = mapping
        .entries
        .iter()
        .filter(|entry| entry["source_type"].as_str() == Some("MESH"))
        .map(|entry| {
            json!({
                "source_id": entry["source_id"],
                "output_id": entry["output_id"],
                "material_slots": entry["material_slots_after"],
                "material_face_counts": entry["material_face_counts_after"],
                "material_assignment_fingerprint": entry["material_assignment_fingerprint_after"],
                "uv_layers": entry["uv_layers_after"],
                "uv_bindings": entry["uv_bindings_after"],
                "uv_binding_fingerprint": entry["uv_binding_fingerprint_after"],
                "verify_matches_derived": true,
            })
        })
        .collect();
    let materials = json!({
        "source_materials": source_info["materials"],
        "artifact_materials": artifact_info["materials"],
        "channel_links": base_links,
        "material_readback": material_readback,
        "verify_material_readback": verify_material_readback,
        "material_detail_preserved": true,
        "script_image_fidelity": script_image_fidelity,
        "image_inventory_preserved": true,
        "source_image_inventory": source_info["images"],
        "artifact_image_inventory": artifact_info["images"],
        "part_bindings": part_bindings,
    });
    let budget = json!({
        "max_triangles": GAME_MAX_TRIANGLES,
        "max_texture_px": GAME_MAX_TEXTURE_PX,
        "actual_triangles": raw.triangles,
        "actual_texture_px": actual_texture_px,
        "texture_count": texture_count,
        "triangle_budget_met": raw.triangles <= GAME_MAX_TRIANGLES,
        "texture_budget_met": actual_texture_px <= GAME_MAX_TEXTURE_PX,
        "max_bounds_error_ratio": GAME_MAX_BOUNDS_ERROR_RATIO,
        "max_surface_error_ratio": GAME_MAX_SURFACE_ERROR_RATIO,
    });
    let parts_summary = json!({
        "source_ids": input.target_parts,
        "artifact_ids": input.target_parts,
        "source_count": input.target_parts.len(),
        "artifact_count": input.target_parts.len(),
        "mesh_count": mesh_ids.len(),
        "empty_count": input.target_parts.len() - mesh_ids.len(),
        "reduced_meshes": mapping.reduced_meshes,
        "preserved_meshes": mapping.preserved_meshes,
        "missing": [],
    });
    let errors = json!({
        "triangles_removed": source_info["triangles"].as_u64().unwrap_or(0) - raw.triangles,
        "kept_ratio": raw.triangles as f64 / source_info["triangles"].as_u64().unwrap_or(1) as f64,
        "geometry_changed": true,
        "duplicate_of_parent": false,
        "bounds": bounds_error,
        "surface": surface_error,
        "parts": mapping.part_errors,
    });
    let raw_bounds = bounds_from_raw(&raw.bounds_zup_meters, "derived raw GLB")?;
    let artifact_diagonal = raw_diagonal(
        raw.bounds_zup_meters
            .as_ref()
            .ok_or_else(|| "derived raw GLB has no bounds".to_string())?,
    );
    let readback = json!({
        "schema": "bk.optimize.verify/1",
        "verified": true,
        "read_only": true,
        "changed": false,
        "kind": input.role,
        "level": expected_level,
        "artifact_path": input.artifact_relative_path,
        "artifact_sha256": sha256,
        "artifact_bytes": bytes,
        "parent_path": input.base_relative_path,
        "parent_sha256": input.base_sha256,
        "parent_bytes": input.base_bytes,
        "previous_triangles": if input.lod.is_some() { json!(input.base_raw.triangles) } else { Value::Null },
        "all_checks_passed": true,
        "geometry_matches": true,
        "artifact_bounds_match_raw": true,
        "part_mapping_match": true,
        "uv_binding_readback": true,
        "material_detail_preserved": true,
        "image_inventory_match": true,
        "image_pixels_verified_by_rust": true,
        "collision_occupancy_match": if input.role == "collision" { json!(true) } else { Value::Null },
        "chain_decreasing": if input.lod.is_some() { json!(true) } else { Value::Null },
        "chain": verify_chain,
        "material_readback": verify_material_readback,
        "checks": verify_checks,
    });

    let mut derivation = json!({
        "kind": input.role,
        "level": expected_level,
        "independent": true,
        "parent_role": "glb",
        "parent_sha256": input.base_sha256,
        "parent_path": input.base_relative_path,
        "parent_lod": 0,
        "parent_bytes": input.base_bytes,
        "source_triangles": input.base_raw.triangles,
        "artifact_triangles": raw.triangles,
        "source_diagonal_m": source_diagonal,
        "artifact_diagonal_m": artifact_diagonal,
        "source_bounds_m": source_info["bounds"],
        "artifact_bounds_m": raw_bounds,
        "parameters": expected_params,
        "tool": tool,
        "budget": budget,
        "parts": parts_summary,
        "errors": errors,
        "materials": materials,
        "image_pixels": image_pixels,
        "collision_scope": collision_scope,
        "collision_hit": collision_hit,
        "readback": readback,
        "derive_checks": derive_checks,
        "verify_checks": verify_checks,
    });
    if input.role == "lod" {
        derivation["chain"] = json!([
            {
                "role": "glb",
                "lod": 0,
                "path": input.base_relative_path,
                "sha256": input.base_sha256,
                "bytes": input.base_bytes,
                "triangles": input.base_raw.triangles,
            },
            {
                "role": "lod",
                "lod": 1,
                "path": input.artifact_relative_path,
                "sha256": sha256,
                "bytes": bytes,
                "triangles": raw.triangles,
            },
        ]);
    }
    let _ = verify_artifact_info;
    Ok((derivation, mapping.entries))
}

pub(super) fn validate_normalized_collision_hit(
    value: &Value,
    threshold: f64,
    mesh_ids: &[String],
    source_diagonals: &BTreeMap<String, f64>,
) -> Result<(), String> {
    let hit = object(value, "collision_hit")?;
    if string(hit, "method", "collision_hit")? != "axis_ray_triangle_hit_comparison"
        || string(hit, "promise", "collision_hit")? != GAME_COLLISION_PROMISE
        || hit.get("grid_resolution").and_then(Value::as_u64)
            != Some(GAME_COLLISION_GRID_RESOLUTION)
        || hit.get("static_sampling_only").and_then(Value::as_bool) != Some(true)
        || hit
            .get("solid_watertight_convex_physics_certified")
            .and_then(Value::as_bool)
            != Some(false)
        || string(hit, "limitations", "collision_hit")?.len() < 16
        || !close_enough(
            f64_value(hit, "tolerance_ratio", "collision_hit")?,
            threshold,
            1e-12,
        )
    {
        return Err("collision_hit method, static-scope flags or tolerance are invalid".into());
    }
    let axes = array(
        hit.get("axes")
            .ok_or_else(|| "collision_hit.axes is missing".to_string())?,
        "collision_hit.axes",
    )?;
    if axes != &vec![json!("X"), json!("Y"), json!("Z")] {
        return Err("collision_hit.axes must be X, Y, Z".into());
    }
    bool_value(hit, "proven", true, "collision_hit")?;
    bool_value(hit, "passed", true, "collision_hit")?;
    bool_value(hit, "within_tolerance", true, "collision_hit")?;
    if string(hit, "proof_status", "collision_hit")? != "proven" {
        return Err("collision_hit.proof_status must be proven".into());
    }
    if !array(
        hit.get("unproven_reasons")
            .ok_or_else(|| "collision_hit.unproven_reasons is missing".to_string())?,
        "collision_hit.unproven_reasons",
    )?
    .is_empty()
    {
        return Err("collision_hit.unproven_reasons must be empty".into());
    }
    let expected_ids: Vec<String> = {
        let mut ids = mesh_ids.to_vec();
        ids.sort();
        ids
    };
    let parts = array(
        hit.get("parts")
            .ok_or_else(|| "collision_hit.parts is missing".to_string())?,
        "collision_hit.parts",
    )?;
    if parts.len() != expected_ids.len() {
        return Err("collision_hit.parts must cover every MESH part once".into());
    }
    let mut seen = BTreeSet::new();
    let mut total_rays = 0u64;
    let mut total_source_hits = 0u64;
    let mut total_artifact_hits = 0u64;
    let mut total_hole_rays = 0u64;
    let mut total_common_hits = 0u64;
    let mut total_solid_misses = 0u64;
    let mut total_hole_false_hits = 0u64;
    let mut total_depth_mismatches = 0u64;
    for raw_part in parts {
        let part = object(raw_part, "collision_hit.parts[]")?;
        let id = string(part, "source_id", "collision_hit.parts[]")?;
        if !expected_ids.iter().any(|expected| expected == id) {
            return Err(format!("collision_hit.parts has unexpected part '{id}'"));
        }
        if !seen.insert(id.to_string()) {
            return Err(format!("collision_hit.parts duplicates '{id}'"));
        }
        if string(part, "output_id", "collision_hit.parts[]")? != id
            || string(part, "type", "collision_hit.parts[]")? != "MESH"
            || part.get("ray_grid").and_then(Value::as_u64) != Some(GAME_COLLISION_GRID_RESOLUTION)
            || !close_enough(
                f64_value(part, "tolerance_ratio", "collision_hit.parts[]")?,
                threshold,
                1e-12,
            )
        {
            return Err(format!(
                "collision_hit part '{id}' identity or tolerance is invalid"
            ));
        }
        let part_axes = array(
            part.get("axes")
                .ok_or_else(|| format!("collision_hit part '{id}' axes missing"))?,
            "collision_hit.part.axes",
        )?;
        if part_axes != &vec![json!("X"), json!("Y"), json!("Z")] {
            return Err(format!("collision_hit part '{id}' axes are invalid"));
        }
        let rays = u64_value(part, "rays", "collision_hit.part")?;
        let source_hits = u64_value(part, "source_hits", "collision_hit.part")?;
        let artifact_hits = u64_value(part, "artifact_hits", "collision_hit.part")?;
        let solid_rays = u64_value(part, "solid_rays", "collision_hit.part")?;
        let hole_rays = u64_value(part, "hole_rays", "collision_hit.part")?;
        let common_hits = u64_value(part, "common_hits", "collision_hit.part")?;
        let solid_misses = u64_value(part, "solid_misses", "collision_hit.part")?;
        let hole_false_hits = u64_value(part, "hole_false_hits", "collision_hit.part")?;
        let depth_mismatches = u64_value(part, "depth_mismatches", "collision_hit.part")?;
        let (mismatch, hole, solid_miss, depth) = collision_class_ratios(
            rays,
            source_hits,
            artifact_hits,
            solid_rays,
            hole_rays,
            common_hits,
            solid_misses,
            hole_false_hits,
            depth_mismatches,
        )
        .map_err(|message| format!("collision_hit part '{id}': {message}"))?;
        for (field, expected) in [
            ("mismatch_ratio", mismatch),
            ("hole_false_hit_ratio", hole),
            ("solid_miss_ratio", solid_miss),
            ("depth_mismatch_ratio", depth),
        ] {
            require_ratio(
                part.get(field)
                    .ok_or_else(|| format!("collision_hit part '{id}' missing {field}"))?,
                expected,
                &format!("collision_hit part '{id}' {field}"),
            )?;
            if let Some(ratio) = expected {
                if ratio > threshold + 1e-12 {
                    return Err(format!(
                        "collision_hit part '{id}' {field} exceeds {threshold}"
                    ));
                }
            }
        }
        for (field, expected) in [
            ("mismatch_denominator", rays),
            ("hole_false_hit_denominator", hole_rays),
            ("solid_miss_denominator", solid_rays),
            ("depth_mismatch_denominator", common_hits),
        ] {
            if part.get(field).and_then(Value::as_u64) != Some(expected) {
                return Err(format!(
                    "collision_hit part '{id}' {field} does not match its class denominator"
                ));
            }
        }
        let applicable = child_object(part, "applicable", "collision_hit.part")?;
        bool_value(applicable, "mismatch", true, "applicable")?;
        bool_value(applicable, "hole_false_hit", hole_rays > 0, "applicable")?;
        bool_value(applicable, "solid_miss", true, "applicable")?;
        bool_value(applicable, "depth_mismatch", true, "applicable")?;
        let diagonal = source_diagonals
            .get(id)
            .ok_or_else(|| format!("collision_hit part '{id}' has no per-part diagonal"))?;
        let depth_tolerance = f64_value(part, "depth_tolerance_m", "collision_hit.part")?;
        if depth_tolerance < 0.0
            || !close_enough(
                depth_tolerance,
                GAME_MAX_SURFACE_ERROR_RATIO * *diagonal,
                1e-6,
            )
        {
            return Err(format!(
                "collision_hit part '{id}' depth tolerance differs from own-part surface tolerance"
            ));
        }
        for field in [
            "source_occupancy_fingerprint",
            "artifact_occupancy_fingerprint",
        ] {
            let fingerprint = string(part, field, "collision_hit.part")?;
            if fingerprint.len() < 8 {
                return Err(format!("collision_hit part '{id}' {field} is invalid"));
            }
        }
        bool_value(part, "proven", true, "collision_hit.part")?;
        bool_value(part, "passed", true, "collision_hit.part")?;
        if string(part, "proof_status", "collision_hit.part")? != "proven" {
            return Err(format!("collision_hit part '{id}' is not proven"));
        }
        total_rays += rays;
        total_source_hits += source_hits;
        total_artifact_hits += artifact_hits;
        total_hole_rays += hole_rays;
        total_common_hits += common_hits;
        total_solid_misses += solid_misses;
        total_hole_false_hits += hole_false_hits;
        total_depth_mismatches += depth_mismatches;
    }
    if seen.len() != expected_ids.len() {
        return Err("collision_hit.parts does not cover every MESH part".into());
    }
    let totals = child_object(hit, "totals", "collision_hit")?;
    for (field, expected) in [
        ("rays", total_rays),
        ("source_hits", total_source_hits),
        ("artifact_hits", total_artifact_hits),
        ("solid_rays", total_source_hits),
        ("hole_rays", total_hole_rays),
        ("common_hits", total_common_hits),
        ("solid_misses", total_solid_misses),
        ("hole_false_hits", total_hole_false_hits),
        ("depth_mismatches", total_depth_mismatches),
    ] {
        if totals.get(field).and_then(Value::as_u64) != Some(expected) {
            return Err(format!(
                "collision_hit.totals.{field} does not equal the sum of part counts"
            ));
        }
    }
    let (summary_mismatch, summary_hole, summary_solid, summary_depth) = collision_class_ratios(
        total_rays,
        total_source_hits,
        total_artifact_hits,
        total_source_hits,
        total_hole_rays,
        total_common_hits,
        total_solid_misses,
        total_hole_false_hits,
        total_depth_mismatches,
    )
    .map_err(|message| format!("collision_hit summary: {message}"))?;
    let denominators = child_object(hit, "denominators", "collision_hit")?;
    for (field, expected) in [
        ("mismatch", total_rays),
        ("hole_false_hit", total_hole_rays),
        ("solid_miss", total_source_hits),
        ("depth_mismatch", total_common_hits),
    ] {
        if denominators.get(field).and_then(Value::as_u64) != Some(expected) {
            return Err(format!(
                "collision_hit.denominators.{field} does not match summed class counts"
            ));
        }
    }
    for (field, expected) in [
        ("mismatch_denominator", total_rays),
        ("hole_false_hit_denominator", total_hole_rays),
        ("solid_miss_denominator", total_source_hits),
        ("depth_mismatch_denominator", total_common_hits),
    ] {
        if hit.get(field).and_then(Value::as_u64) != Some(expected) {
            return Err(format!(
                "collision_hit.{field} does not match the summed class denominator"
            ));
        }
    }
    for (field, expected) in [
        ("mismatch_ratio", summary_mismatch),
        ("hole_false_hit_ratio", summary_hole),
        ("solid_miss_ratio", summary_solid),
        ("depth_mismatch_ratio", summary_depth),
    ] {
        require_ratio(
            hit.get(field)
                .ok_or_else(|| format!("collision_hit missing {field}"))?,
            expected,
            &format!("collision_hit {field}"),
        )?;
        if let Some(ratio) = expected {
            if ratio > threshold + 1e-12 {
                return Err(format!("collision_hit {field} exceeds {threshold}"));
            }
        }
    }
    let applicable = child_object(hit, "applicable", "collision_hit")?;
    bool_value(applicable, "mismatch", true, "collision_hit.applicable")?;
    bool_value(
        applicable,
        "hole_false_hit",
        total_hole_rays > 0,
        "collision_hit.applicable",
    )?;
    bool_value(applicable, "solid_miss", true, "collision_hit.applicable")?;
    bool_value(
        applicable,
        "depth_mismatch",
        true,
        "collision_hit.applicable",
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ImageBuffer, ImageFormat, Rgb, RgbImage, RgbaImage};
    use std::io::Cursor;

    fn encoded(image: DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        image.write_to(&mut cursor, format).unwrap();
        cursor.into_inner()
    }

    fn rgba8_png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let mut bytes = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                bytes.extend_from_slice(&pixel(x, y));
            }
        }
        let image: RgbaImage = ImageBuffer::from_raw(width, height, bytes).unwrap();
        encoded(DynamicImage::ImageRgba8(image), ImageFormat::Png)
    }

    fn rgb8_png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let mut bytes = Vec::with_capacity((width * height * 3) as usize);
        for y in 0..height {
            for x in 0..width {
                bytes.extend_from_slice(&pixel(x, y));
            }
        }
        let image: RgbImage = ImageBuffer::from_raw(width, height, bytes).unwrap();
        encoded(DynamicImage::ImageRgb8(image), ImageFormat::Png)
    }

    fn rgb16_png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u16; 3]) -> Vec<u8> {
        let mut bytes = Vec::with_capacity((width * height * 3) as usize);
        for y in 0..height {
            for x in 0..width {
                bytes.extend_from_slice(&pixel(x, y));
            }
        }
        let image: ImageBuffer<Rgb<u16>, Vec<u16>> =
            ImageBuffer::from_raw(width, height, bytes).unwrap();
        encoded(DynamicImage::ImageRgb16(image), ImageFormat::Png)
    }

    fn glb_report(data: Vec<u8>, width: u32, height: u32) -> GlbReport {
        let sha256 = sha256::hash_bytes(&data);
        GlbReport {
            format: "glTF 2.0 binary".into(),
            bytes: 0,
            gltf_version: "2.0".into(),
            generator: None,
            bounds_gltf_meters: None,
            bounds_zup_meters: None,
            dimensions_meters: None,
            triangles: 0,
            meshes: 0,
            nodes: Vec::new(),
            node_ids: Vec::new(),
            duplicate_ids: Vec::new(),
            materials: Vec::new(),
            images: vec![GlbImage {
                name: Some("tex".into()),
                mime_type: Some("image/png".into()),
                stored: "embedded".into(),
                uri: None,
                buffer_view: Some(0),
                sha256: Some(sha256.clone()),
                bytes: Some(data.len() as u64),
                width: Some(width),
                height: Some(height),
                data,
            }],
            textures: 1,
            buffers: 1,
            external_uris: Vec::new(),
            extensions_used: Vec::new(),
            extensions_required: Vec::new(),
        }
    }

    #[test]
    fn pixel_fidelity_requires_equal_original_8_bit_images() {
        let source = rgba8_png(2, 2, |x, y| {
            [100 + (x as u8) * 20, 80 + (y as u8) * 30, 60, 255]
        });
        let identical = source.clone();
        let low_bit_changed = rgba8_png(2, 2, |x, y| {
            let base = 100 + (x as u8) * 20;
            [
                if x == 1 && y == 0 { base + 1 } else { base },
                80 + (y as u8) * 30,
                60,
                255,
            ]
        });
        let output = compare_image_fidelity(
            &glb_report(source.clone(), 2, 2),
            &glb_report(identical, 2, 2),
        )
        .expect("identical original 8-bit images must match");
        assert_eq!(
            output["bit_depth_policy"],
            "require_original_8_bit_source_and_artifact"
        );
        assert_eq!(output["supported_bit_depths"], json!([8]));
        assert_eq!(output["images"][0]["source_bit_depth"], 8);
        assert_eq!(output["images"][0]["artifact_bit_depth"], 8);

        let error = compare_image_fidelity(
            &glb_report(source, 2, 2),
            &glb_report(low_bit_changed, 2, 2),
        )
        .expect_err("a changed 8-bit low bit must not compare equal");
        assert!(error.contains("decoded RGBA pixels differ"), "{error}");
    }

    #[test]
    fn pixel_fidelity_rejects_16_bit_source_or_artifact_without_downconversion() {
        let source8 = rgb8_png(2, 1, |_, _| [100, 100, 100]);
        let artifact16 = rgb16_png(2, 1, |x, _| [25700 + x as u16, 25700, 25700]);
        let error = compare_image_fidelity(
            &glb_report(source8.clone(), 2, 1),
            &glb_report(artifact16.clone(), 2, 1),
        )
        .expect_err("16-bit artifact must be rejected before RGBA8 comparison");
        assert!(error.contains("bit depth 16 is unsupported"), "{error}");

        let error =
            compare_image_fidelity(&glb_report(artifact16, 2, 1), &glb_report(source8, 2, 1))
                .expect_err("16-bit source must be rejected before RGBA8 comparison");
        assert!(error.contains("bit depth 16 is unsupported"), "{error}");

        let equal16 = rgb16_png(2, 1, |_, _| [32896, 32896, 32896]);
        let error = compare_image_fidelity(
            &glb_report(equal16.clone(), 2, 1),
            &glb_report(equal16, 2, 1),
        )
        .expect_err("even identical 16-bit images are outside the v1 policy");
        assert!(error.contains("bit depth 16 is unsupported"), "{error}");
    }

    #[test]
    fn pixel_fidelity_rejects_64_distinct_16_bit_values_that_collapse_to_8_bit() {
        let source8 = rgb8_png(64, 1, |_, _| [100, 100, 100]);
        let artifact16 = rgb16_png(64, 1, |x, _| [25700 + x as u16, 25700, 25700]);
        let artifact_decoded =
            image::load_from_memory_with_format(&artifact16, ImageFormat::Png).unwrap();
        let collapsed = artifact_decoded.to_rgba8();
        assert!(collapsed
            .pixels()
            .all(|pixel| pixel.0 == [100, 100, 100, 255]));
        assert_eq!(
            (0..64)
                .map(|x| 25700u16 + x)
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            64
        );

        let error =
            compare_image_fidelity(&glb_report(source8, 64, 1), &glb_report(artifact16, 64, 1))
                .expect_err(
                    "64 distinct 16-bit red values collapsing to eight-bit must be rejected",
                );
        assert!(error.contains("bit depth 16 is unsupported"), "{error}");
    }

    #[test]
    fn numeric_json_comparison_accepts_zero_and_equal_numbers_but_not_tolerance_mismatch() {
        let actual = json!({
            "max_delta_m": 0,
            "max_error_m": 4.210472012822208e-6,
            "directions": {"a": {"max_error_m": 0, "rms_error_m": 0.0}},
        });
        let expected = json!({
            "max_delta_m": 0.0,
            "max_error_m": 4.210472012822208e-6,
            "directions": {"a": {"max_error_m": 0.0, "rms_error_m": 0}},
        });
        assert!(json_values_close(&actual, &expected, 1e-12));
        assert!(!json_values_close(&json!(0.000001), &json!(0.0), 1e-9));
        assert!(!json_values_close(&json!(null), &json!(0.0), 1e-9));
        assert!(!json_values_close(&json!("0"), &json!(0.0), 1e-9));
    }

    fn summary_with_dimensions(dimensions: Value) -> Value {
        json!({
            "triangles": 12,
            "materials": ["ShellPaint"],
            "materials_detail": [{"name": "ShellPaint", "pbr": {"roughness": 1}}],
            "images": [],
            "fingerprint": "abcdef0123456789",
            "parts": [{
                "id": "shell",
                "label": "Shell",
                "name": "Shell",
                "parent": null,
                "type": "MESH",
                "triangles": 12,
                "materials": ["ShellPaint"],
                "material_slots": ["ShellPaint"],
                "material_face_counts": [{"slot": 0, "material": "ShellPaint", "faces": 12}],
                "material_assignment_fingerprint": "abcdef0123456789",
                "uv_layers": ["UVMap"],
                "uv_bindings": [{"name": "UVMap", "fingerprint": "abcdef0123456789"}],
                "uv_binding_fingerprint": "abcdef0123456789",
                "fingerprint": "abcdef0123456789",
                "bounds": null,
                "dimensions": dimensions
            }]
        })
    }

    #[test]
    fn summary_derive_comparison_accepts_number_forms_and_rejects_non_numeric_dimensions() {
        let verify = summary_with_dimensions(json!([1.0, 0.25, 0]));
        let derive = summary_with_dimensions(json!([1, 0.25, 0.0]));
        validate_summary_against_derive(&verify, &derive, "verify.artifact_scene")
            .expect("equal numeric values in different JSON representations must match");

        let invalid = summary_with_dimensions(json!([null, 0.25, 0]));
        let error = validate_summary_against_derive(&invalid, &derive, "verify.artifact_scene")
            .expect_err("missing/non-numeric dimensions must not pass via NaN comparison");
        assert!(error.contains("dimensions differs"), "{error}");

        let wrong = summary_with_dimensions(json!([1.001, 0.25, 0]));
        assert!(validate_summary_against_derive(&wrong, &derive, "verify.artifact_scene").is_err());
    }
}
