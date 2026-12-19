use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

use crate::runtime::protocol::EXPECTED_BA_VERSION;

use super::profiles::{
    game_preserve_uv_seams, GAME_COLLISION_RATIO, GAME_LOD1_RATIO, GAME_MAX_BOUNDS_ERROR_RATIO,
    GAME_MAX_COLLISION_HIT_MISMATCH_RATIO, GAME_MAX_SURFACE_ERROR_RATIO, GAME_MAX_TEXTURE_PX,
    GAME_MAX_TRIANGLES, GAME_MIN_PART_TRIANGLES, GAME_PRESERVE_BOUNDARIES, GAME_PRESERVE_SHARP,
    GAME_WELD_DUPLICATE_VERTICES, PINNED_BAKU_COMMIT, PINNED_BLENDER_VERSION,
};
use super::render::{
    validate_render_output, validate_render_transform, RENDER_FORMAT, RENDER_PNG_COUNT,
};

pub const CHECK_SCHEMA: &str = "bk.checks/1";
pub const CHECK_PLAN_SCHEMA: &str = "bk.check-plan/1";
pub const POLICY_VERSION: &str = "bk.delivery.policy/1";
pub const PRINT_WALL_VALIDATION_RULE: &str = "print.wall_thickness";

pub const REQUIRED_RULES: &[&str] = &[
    "freeze.source_integrity",
    "freeze.dependencies_complete",
    "web.raw_bounds_m",
    "web.raw_triangles",
    "web.readback_bounds_m",
    "web.readback_triangles",
    "web.ids",
    "web.hierarchy",
    "web.materials",
    "web.textures",
    "web.no_external_uris",
    "print.raw_bounds_mm_zup",
    "print.raw_triangles",
    "print.single_shell",
    "print.closed_manifold",
    "print.readback_bounds_m",
    "print.readback_triangles",
    "print.format_losses",
    "preservation.reported",
    "delivery.binding",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Pass,
    Fail,
    Skipped,
}

impl CheckStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Skipped => "skipped",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Required,
    Advisory,
}

#[derive(Debug, Clone)]
pub struct CheckMeasurement {
    pub measured: Value,
    pub unit: String,
    pub threshold: Value,
}

impl CheckMeasurement {
    pub fn new(measured: Value, unit: impl Into<String>, threshold: Value) -> Self {
        Self {
            measured,
            unit: unit.into(),
            threshold,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CheckScope {
    Package,
    Source,
    Artifact,
    AllParts { parts: Vec<String> },
    Part { part: String },
}

impl CheckScope {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Package => "package",
            Self::Source => "source",
            Self::Artifact => "artifact",
            Self::AllParts { .. } => "all_parts",
            Self::Part { .. } => "part",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckComparison {
    Equal,
    LessOrEqual,
    GreaterOrEqual,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedCheck {
    pub rule: String,
    pub stage: String,
    pub role: String,
    pub lod: Option<u32>,
    pub scope: CheckScope,
    pub unit: String,
    pub threshold: Value,
    pub comparison: CheckComparison,
    pub parent_role: Option<String>,
    pub transform_kind: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckPlan {
    pub schema: String,
    pub policy_version: String,
    pub profile: String,
    pub outputs: Vec<String>,
    pub target_parts: Vec<String>,
    pub checks: Vec<PlannedCheck>,
}

impl CheckPlan {
    pub fn planned(&self, rule: &str) -> Option<&PlannedCheck> {
        self.checks.iter().find(|check| check.rule == rule)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckRecord {
    pub stage: String,
    pub rule: String,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub lod: Option<u32>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub part: Option<String>,
    #[serde(default)]
    pub location: Option<Value>,
    #[serde(default)]
    pub measured: Option<Value>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub threshold: Option<Value>,
    #[serde(default)]
    pub evidence: Value,
    pub status: CheckStatus,
    pub severity: Severity,
    #[serde(default)]
    pub message: Option<String>,
}

impl CheckRecord {
    pub fn required(
        stage: impl Into<String>,
        rule: impl Into<String>,
        measurement: CheckMeasurement,
        evidence: Value,
        passed: bool,
        message: impl Into<String>,
    ) -> Self {
        Self {
            stage: stage.into(),
            rule: rule.into(),
            role: None,
            lod: None,
            scope: None,
            part: None,
            location: None,
            measured: Some(measurement.measured),
            unit: Some(measurement.unit),
            threshold: Some(measurement.threshold),
            evidence,
            status: if passed {
                CheckStatus::Pass
            } else {
                CheckStatus::Fail
            },
            severity: Severity::Required,
            message: Some(message.into()),
        }
    }

    pub fn skipped(
        stage: impl Into<String>,
        rule: impl Into<String>,
        unit: Option<&str>,
        threshold: Option<Value>,
        evidence: Value,
        message: impl Into<String>,
    ) -> Self {
        Self {
            stage: stage.into(),
            rule: rule.into(),
            role: None,
            lod: None,
            scope: None,
            part: None,
            location: None,
            measured: None,
            unit: unit.map(str::to_string),
            threshold,
            evidence,
            status: CheckStatus::Skipped,
            severity: Severity::Required,
            message: Some(message.into()),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BlockingCheck {
    pub rule: String,
    pub severity: Severity,
    pub status: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckCounts {
    pub total: usize,
    pub pass: usize,
    pub fail: usize,
    pub skipped: usize,
    pub required: usize,
    pub advisory: usize,
    pub blocking: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct GateReport {
    pub passed: bool,
    pub required_rules: Vec<String>,
    pub counts: CheckCounts,
    pub blocking: Vec<BlockingCheck>,
    pub advisory: Vec<BlockingCheck>,
}

#[derive(Debug, Clone)]
pub struct CheckContext<'a> {
    pub binding: &'a Value,
    pub allowed_parts: &'a [String],
}

fn block(blocking: &mut Vec<BlockingCheck>, rule: &str, status: &str, message: String) {
    blocking.push(BlockingCheck {
        rule: rule.to_string(),
        severity: Severity::Required,
        status: status.to_string(),
        message,
    });
}

fn sha_ok(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|text| text.len() == 64 && text.chars().all(|ch| ch.is_ascii_hexdigit()))
}

fn output_spec(role: &str) -> Option<(&'static str, &'static str, &'static str, &'static str)> {
    match role {
        "glb" => Some(("glb", "web/asset.glb", "meters", "freeze")),
        "stl" => Some(("stl", "print/asset.stl", "millimeters", "freeze")),
        "lod" => Some(("glb", "game/lod1.glb", "meters", "glb")),
        "collision" => Some(("glb", "game/collision.glb", "meters", "glb")),
        "render" => Some((RENDER_FORMAT, "renders/product-closeup.json", "", "glb")),
        _ => None,
    }
}

fn integrated_derived_role(role: &str) -> bool {
    matches!(role, "lod" | "collision")
}

fn required_str<'a>(
    object: &'a serde_json::Map<String, Value>,
    key: &str,
    status: &'static str,
    label: &str,
) -> Result<&'a str, (&'static str, String)> {
    object
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| (status, format!("{label}.{key} must be a non-empty string")))
}

fn required_u64(
    object: &serde_json::Map<String, Value>,
    key: &str,
    status: &'static str,
    label: &str,
) -> Result<u64, (&'static str, String)> {
    object
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| (status, format!("{label}.{key} must be an unsigned integer")))
}

fn required_f64(
    object: &serde_json::Map<String, Value>,
    key: &str,
    status: &'static str,
    label: &str,
) -> Result<f64, (&'static str, String)> {
    object
        .get(key)
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
        .ok_or_else(|| (status, format!("{label}.{key} must be a finite number")))
}

fn required_bool(
    object: &serde_json::Map<String, Value>,
    key: &str,
    expected: bool,
    status: &'static str,
    label: &str,
) -> Result<(), (&'static str, String)> {
    if object.get(key).and_then(Value::as_bool) != Some(expected) {
        return Err((
            status,
            format!(
                "{label}.{key} must be {expected}, got {:?}",
                object.get(key)
            ),
        ));
    }
    Ok(())
}

fn required_object<'a>(
    value: &'a Value,
    status: &'static str,
    label: &str,
) -> Result<&'a serde_json::Map<String, Value>, (&'static str, String)> {
    value
        .as_object()
        .ok_or_else(|| (status, format!("{label} must be an object")))
}

fn sorted_string_list(
    value: &Value,
    status: &'static str,
    label: &str,
) -> Result<Vec<String>, (&'static str, String)> {
    let items = value
        .as_array()
        .ok_or_else(|| (status, format!("{label} must be an array of strings")))?;
    let mut strings = Vec::with_capacity(items.len());
    for item in items {
        let Some(text) = item.as_str().filter(|text| !text.trim().is_empty()) else {
            return Err((status, format!("{label} must contain non-empty strings")));
        };
        strings.push(text.to_string());
    }
    if !sorted_unique(&strings) {
        return Err((status, format!("{label} must be sorted and unique")));
    }
    Ok(strings)
}

fn close_enough(actual: f64, expected: f64, relative: f64) -> bool {
    actual.is_finite()
        && expected.is_finite()
        && (actual - expected).abs() <= relative * actual.abs().max(expected.abs()).max(1e-12)
}

fn checked_raw_bounds(
    value: &Value,
    status: &'static str,
    label: &str,
) -> Result<(Value, f64), (&'static str, String)> {
    let bounds = required_object(value, status, label)?;
    for key in ["min", "max"] {
        let coords = bounds
            .get(key)
            .and_then(Value::as_array)
            .ok_or_else(|| (status, format!("{label}.{key} must be an array")))?;
        if coords.len() != 3
            || coords
                .iter()
                .any(|coord| coord.as_f64().is_none_or(|value| !value.is_finite()))
        {
            return Err((
                status,
                format!("{label}.{key} must contain three finite numbers"),
            ));
        }
    }
    let min: Vec<f64> = bounds["min"]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .filter_map(Value::as_f64)
        .collect();
    let max: Vec<f64> = bounds["max"]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .filter_map(Value::as_f64)
        .collect();
    if (0..3).any(|axis| min[axis] > max[axis]) {
        return Err((status, format!("{label} min exceeds max")));
    }
    let dimensions = [max[0] - min[0], max[1] - min[1], max[2] - min[2]];
    let diagonal = (dimensions[0] * dimensions[0]
        + dimensions[1] * dimensions[1]
        + dimensions[2] * dimensions[2])
        .sqrt();
    Ok((value.clone(), diagonal))
}

type RawPartErrors = (BTreeMap<String, f64>, f64, f64);

fn validate_raw_part_errors(
    errors: &serde_json::Map<String, Value>,
    mesh_ids: &[String],
    bounds_ratio: f64,
    surface_ratio: f64,
    status: &'static str,
) -> Result<RawPartErrors, (&'static str, String)> {
    let items = errors
        .get("parts")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            (
                status,
                "derivation.errors.parts must be an array".to_string(),
            )
        })?;
    if items.len() != mesh_ids.len() {
        return Err((
            status,
            format!(
                "derivation.errors.parts has {} entries for {} MESH parts",
                items.len(),
                mesh_ids.len()
            ),
        ));
    }
    let expected: BTreeSet<&String> = mesh_ids.iter().collect();
    let mut seen = BTreeSet::new();
    let mut diagonals = BTreeMap::new();
    let mut max_bounds_ratio = 0.0f64;
    let mut max_surface_ratio = 0.0f64;
    for item in items {
        let part = required_object(item, status, "derivation.errors.parts[]")?;
        let source_id = required_str(part, "source_id", status, "derivation.errors.parts[]")?;
        if !expected.contains(&source_id.to_string()) || !seen.insert(source_id.to_string()) {
            return Err((
                status,
                format!("derivation.errors.parts has unknown or duplicate part '{source_id}'"),
            ));
        }
        if required_str(part, "output_id", status, "derivation.errors.parts[]")? != source_id {
            return Err((
                status,
                format!("derivation.errors.parts changed output_id for '{source_id}'"),
            ));
        }
        let policy = required_str(part, "policy", status, "derivation.errors.parts[]")?;
        let reduced = part
            .get("reduced")
            .and_then(Value::as_bool)
            .ok_or_else(|| {
                (
                    status,
                    "derivation.errors.parts.reduced must be boolean".to_string(),
                )
            })?;
        let source_triangles = required_u64(
            part,
            "source_triangles",
            status,
            "derivation.errors.parts[]",
        )?;
        let artifact_triangles = required_u64(
            part,
            "artifact_triangles",
            status,
            "derivation.errors.parts[]",
        )?;
        if source_triangles == 0
            || artifact_triangles == 0
            || artifact_triangles > source_triangles
            || !matches!(
                policy,
                "decimated" | "preserved_minimal" | "preserved_constrained"
            )
            || reduced != (artifact_triangles < source_triangles)
            || (policy == "decimated") != reduced
        {
            return Err((
                status,
                format!(
                    "derivation.errors.parts '{source_id}' triangle/policy evidence is invalid"
                ),
            ));
        }
        let diagonal = required_f64(
            part,
            "source_diagonal_m",
            status,
            "derivation.errors.parts[]",
        )?;
        if diagonal <= 0.0 {
            return Err((
                status,
                format!("derivation.errors.parts '{source_id}' diagonal must be positive"),
            ));
        }
        diagonals.insert(source_id.to_string(), diagonal);
        let bounds_delta =
            required_f64(part, "bounds_delta_m", status, "derivation.errors.parts[]")?;
        let bounds_tolerance = required_f64(
            part,
            "bounds_tolerance_m",
            status,
            "derivation.errors.parts[]",
        )?;
        let bounds_error_ratio = required_f64(
            part,
            "bounds_error_ratio",
            status,
            "derivation.errors.parts[]",
        )?;
        if bounds_delta < 0.0
            || bounds_tolerance <= 0.0
            || bounds_error_ratio < 0.0
            || !close_enough(bounds_tolerance, bounds_ratio * diagonal, 1e-6)
            || !close_enough(bounds_error_ratio, bounds_delta / diagonal, 1e-6)
            || bounds_delta > bounds_tolerance + 1e-12
            || bounds_error_ratio > bounds_ratio + 1e-12
            || part.get("bounds_within_tolerance").and_then(Value::as_bool) != Some(true)
        {
            return Err((
                status,
                format!("derivation.errors.parts '{source_id}' bounds error/tolerance is invalid"),
            ));
        }
        max_bounds_ratio = max_bounds_ratio.max(bounds_error_ratio);
        let surface_error =
            required_f64(part, "surface_error_m", status, "derivation.errors.parts[]")?;
        let surface_rms = required_f64(
            part,
            "surface_rms_error_m",
            status,
            "derivation.errors.parts[]",
        )?;
        let surface_tolerance = required_f64(
            part,
            "surface_tolerance_m",
            status,
            "derivation.errors.parts[]",
        )?;
        let surface_error_ratio = required_f64(
            part,
            "surface_error_ratio",
            status,
            "derivation.errors.parts[]",
        )?;
        if surface_error < 0.0
            || surface_rms < 0.0
            || surface_rms > surface_error + 1e-12
            || surface_tolerance <= 0.0
            || surface_error_ratio < 0.0
            || !close_enough(surface_tolerance, surface_ratio * diagonal, 1e-6)
            || !close_enough(surface_error_ratio, surface_error / diagonal, 1e-6)
            || surface_error > surface_tolerance + 1e-12
            || surface_error_ratio > surface_ratio + 1e-12
            || part
                .get("surface_within_tolerance")
                .and_then(Value::as_bool)
                != Some(true)
        {
            return Err((
                status,
                format!("derivation.errors.parts '{source_id}' surface error/tolerance is invalid"),
            ));
        }
        max_surface_ratio = max_surface_ratio.max(surface_error_ratio);
        let samples = required_object(
            part.get("surface_samples").unwrap_or(&Value::Null),
            status,
            "derivation.errors.parts[].surface_samples",
        )?;
        if samples
            .get("includes_triangle_interiors")
            .and_then(Value::as_bool)
            != Some(true)
            || samples
                .get("barycentric_interior_samples_per_triangle")
                .and_then(Value::as_u64)
                != Some(4)
            || samples.get("method").and_then(Value::as_str)
                != Some(
                    "deterministic_vertices_plus_four_interior_barycentric_samples_per_triangle",
                )
        {
            return Err((
                status,
                format!("derivation.errors.parts '{source_id}' surface sample rule is invalid"),
            ));
        }
        let mut total = 0u64;
        let mut direction_max = 0.0f64;
        for direction in ["source_to_artifact", "artifact_to_source"] {
            let detail = required_object(
                samples.get(direction).unwrap_or(&Value::Null),
                status,
                "surface_samples.direction",
            )?;
            let count = required_u64(detail, "samples", status, "surface_samples.direction")?;
            let vertex = required_u64(
                detail,
                "vertex_samples",
                status,
                "surface_samples.direction",
            )?;
            let interior = required_u64(
                detail,
                "interior_samples",
                status,
                "surface_samples.direction",
            )?;
            let max = required_f64(detail, "max_error_m", status, "surface_samples.direction")?;
            let rms = required_f64(detail, "rms_error_m", status, "surface_samples.direction")?;
            if count == 0
                || vertex == 0
                || interior == 0
                || count != vertex + interior
                || max < 0.0
                || rms < 0.0
                || rms > max + 1e-12
            {
                return Err((
                    status,
                    format!(
                        "derivation.errors.parts '{source_id}' surface sample direction '{direction}' is invalid"
                    ),
                ));
            }
            total += count;
            direction_max = direction_max.max(max);
        }
        if samples.get("total_samples").and_then(Value::as_u64) != Some(total)
            || !close_enough(direction_max, surface_error, 1e-6)
        {
            return Err((
                status,
                format!("derivation.errors.parts '{source_id}' surface sample totals are invalid"),
            ));
        }
    }
    if seen.len() != mesh_ids.len() {
        return Err((
            status,
            "derivation.errors.parts does not cover every MESH part".into(),
        ));
    }
    Ok((diagonals, max_bounds_ratio, max_surface_ratio))
}

fn part_errors_surface_max(errors: &serde_json::Map<String, Value>) -> Option<f64> {
    let parts = errors.get("parts")?.as_array()?;
    let mut maximum = 0.0f64;
    for part in parts {
        maximum = maximum.max(part.get("surface_error_m")?.as_f64()?);
    }
    Some(maximum)
}

fn validate_derived_materials(
    derivation: &serde_json::Map<String, Value>,
    raw_texture_count: u64,
    raw_max_texture_px: u64,
    raw_materials: &[String],
    mesh_ids: &[String],
    actual_texture_px: u64,
    status: &'static str,
) -> Result<(), (&'static str, String)> {
    let err = |message: String| (status, message);
    let materials = required_object(
        derivation.get("materials").unwrap_or(&Value::Null),
        status,
        "derivation.materials",
    )?;
    let source_materials = sorted_string_list(
        materials.get("source_materials").unwrap_or(&Value::Null),
        status,
        "derivation.materials.source_materials",
    )?;
    let artifact_materials = sorted_string_list(
        materials.get("artifact_materials").unwrap_or(&Value::Null),
        status,
        "derivation.materials.artifact_materials",
    )?;
    if source_materials != raw_materials || artifact_materials != raw_materials {
        return Err(err(
            "derivation.materials source/artifact names do not match raw GLB materials".into(),
        ));
    }
    let links = materials
        .get("channel_links")
        .and_then(Value::as_array)
        .ok_or_else(|| err("derivation.materials.channel_links must be an array".into()))?;
    let mut link_seen = BTreeSet::new();
    let mut link_images = BTreeSet::new();
    for link in links {
        let link = required_object(link, status, "derivation.materials.channel_links[]")?;
        let material = required_str(
            link,
            "material",
            status,
            "derivation.materials.channel_links[]",
        )?;
        let channel = required_str(
            link,
            "channel",
            status,
            "derivation.materials.channel_links[]",
        )?;
        let image = required_str(
            link,
            "image",
            status,
            "derivation.materials.channel_links[]",
        )?;
        if !raw_materials.iter().any(|name| name == material)
            || !link_seen.insert((material.to_string(), channel.to_string()))
        {
            return Err(err(format!(
                "derivation.materials.channel_links has unknown/duplicate material channel '{material}/{channel}'"
            )));
        }
        link_images.insert(image.to_string());
    }
    if raw_texture_count > 0 && links.is_empty() {
        return Err(err(
            "textured derived GLB lacks effective material channel links".into(),
        ));
    }
    if raw_texture_count == 0 && !links.is_empty() {
        return Err(err(
            "untextured derived GLB declares material channel links".into(),
        ));
    }
    let script_fidelity = super::game::validate_script_image_fidelity(
        materials
            .get("script_image_fidelity")
            .unwrap_or(&Value::Null),
        "derivation.materials.script_image_fidelity",
    )
    .map_err(err)?;
    if script_fidelity["decoded_pixels_status"] != "not_verified_by_script" {
        return Err(err("script image fidelity status is unsupported".into()));
    }
    let material_readback = super::game::validate_material_readback(
        materials.get("material_readback").unwrap_or(&Value::Null),
        "derivation.materials.material_readback",
    )
    .map_err(err)?;
    let verify_readback = super::game::validate_material_readback(
        materials
            .get("verify_material_readback")
            .unwrap_or(&Value::Null),
        "derivation.materials.verify_material_readback",
    )
    .map_err(err)?;
    if material_readback["checked"] != true || verify_readback["checked"] != true {
        return Err(err("material readback evidence is not checked".into()));
    }
    if materials
        .get("material_detail_preserved")
        .and_then(Value::as_bool)
        != Some(true)
        || materials
            .get("image_inventory_preserved")
            .and_then(Value::as_bool)
            != Some(true)
    {
        return Err(err(
            "derivation.materials must record preserved material details and image inventory"
                .into(),
        ));
    }
    let source_inventory = materials
        .get("source_image_inventory")
        .and_then(Value::as_array)
        .ok_or_else(|| err("derivation.materials.source_image_inventory is missing".into()))?;
    let artifact_inventory = materials
        .get("artifact_image_inventory")
        .and_then(Value::as_array)
        .ok_or_else(|| err("derivation.materials.artifact_image_inventory is missing".into()))?;
    if source_inventory != artifact_inventory
        || source_inventory.len() != raw_texture_count as usize
    {
        return Err(err(
            "derivation.materials image inventory does not match raw image count".into(),
        ));
    }
    let mut inventory_dimensions = BTreeMap::new();
    for image in source_inventory {
        let image = required_object(image, status, "source_image_inventory[]")?;
        let name = required_str(image, "name", status, "source_image_inventory[]")?;
        let size = image
            .get("size")
            .and_then(Value::as_array)
            .ok_or_else(|| err("source_image_inventory.size must be an array".into()))?;
        let width = size.first().and_then(Value::as_u64).unwrap_or(0);
        let height = size.get(1).and_then(Value::as_u64).unwrap_or(0);
        if size.len() != 2
            || width == 0
            || height == 0
            || image.get("packed").and_then(Value::as_bool) != Some(true)
            || image
                .get("colorspace")
                .and_then(Value::as_str)
                .is_none_or(|value| value.trim().is_empty())
            || inventory_dimensions
                .insert(name.to_string(), (width, height))
                .is_some()
        {
            return Err(err(format!(
                "source_image_inventory entry '{name}' is invalid"
            )));
        }
    }
    let part_bindings = materials
        .get("part_bindings")
        .and_then(Value::as_array)
        .ok_or_else(|| err("derivation.materials.part_bindings must be an array".into()))?;
    if part_bindings.len() != mesh_ids.len() {
        return Err(err(
            "derivation.materials.part_bindings must cover every MESH part".into(),
        ));
    }
    let expected_mesh: BTreeSet<&String> = mesh_ids.iter().collect();
    let mut binding_seen = BTreeSet::new();
    for binding in part_bindings {
        let binding = required_object(binding, status, "derivation.materials.part_bindings[]")?;
        let source_id = required_str(
            binding,
            "source_id",
            status,
            "derivation.materials.part_bindings[]",
        )?;
        if !expected_mesh.contains(&source_id.to_string())
            || !binding_seen.insert(source_id.to_string())
            || required_str(
                binding,
                "output_id",
                status,
                "derivation.materials.part_bindings[]",
            )? != source_id
        {
            return Err(err(format!(
                "derivation.materials.part_bindings has invalid part '{source_id}'"
            )));
        }
        let slots = binding
            .get("material_slots")
            .and_then(Value::as_array)
            .ok_or_else(|| err("material_slots must be an array".into()))?;
        for slot in slots {
            if !(slot.is_null() || slot.as_str().is_some_and(|name| !name.trim().is_empty())) {
                return Err(err("material_slots entries must be strings or null".into()));
            }
        }
        let face_counts = binding
            .get("material_face_counts")
            .and_then(Value::as_array)
            .ok_or_else(|| err("material_face_counts must be an array".into()))?;
        if face_counts.is_empty() {
            return Err(err("material_face_counts must not be empty".into()));
        }
        for entry in face_counts {
            let entry = required_object(entry, status, "material_face_counts[]")?;
            required_u64(entry, "slot", status, "material_face_counts[]")?;
            required_str(entry, "material", status, "material_face_counts[]")?;
            if required_u64(entry, "faces", status, "material_face_counts[]")? == 0 {
                return Err(err("material_face_counts.faces must be positive".into()));
            }
        }
        let assignment = required_str(
            binding,
            "material_assignment_fingerprint",
            status,
            "derivation.materials.part_bindings[]",
        )?;
        if assignment.len() < 8 {
            return Err(err("material_assignment_fingerprint is invalid".into()));
        }
        let uv_layers: Vec<String> = binding
            .get("uv_layers")
            .and_then(Value::as_array)
            .ok_or_else(|| err("uv_layers must be an array".into()))?
            .iter()
            .map(|layer| {
                layer
                    .as_str()
                    .filter(|name| !name.trim().is_empty())
                    .map(str::to_string)
                    .ok_or_else(|| err("uv_layers must contain strings".into()))
            })
            .collect::<Result<_, _>>()?;
        let uv_bindings = binding
            .get("uv_bindings")
            .and_then(Value::as_array)
            .ok_or_else(|| err("uv_bindings must be an array".into()))?;
        if uv_bindings.len() != uv_layers.len() {
            return Err(err("uv_bindings count does not match uv_layers".into()));
        }
        for (index, layer) in uv_bindings.iter().enumerate() {
            let layer = required_object(layer, status, "uv_bindings[]")?;
            if required_str(layer, "name", status, "uv_bindings[]")? != uv_layers[index]
                || required_str(layer, "fingerprint", status, "uv_bindings[]")?.len() < 8
            {
                return Err(err(
                    "uv_bindings entry does not bind the expected layer fingerprint".into(),
                ));
            }
        }
        if required_str(
            binding,
            "uv_binding_fingerprint",
            status,
            "derivation.materials.part_bindings[]",
        )?
        .len()
            < 8
            || binding
                .get("verify_matches_derived")
                .and_then(Value::as_bool)
                != Some(true)
        {
            return Err(err(
                "part UV binding or verify readback evidence is invalid".into(),
            ));
        }
    }
    if binding_seen.len() != mesh_ids.len() {
        return Err(err(
            "derivation.materials.part_bindings does not match MESH parts".into(),
        ));
    }
    let pixels = required_object(
        derivation.get("image_pixels").unwrap_or(&Value::Null),
        status,
        "derivation.image_pixels",
    )?;
    if pixels.get("decoded").and_then(Value::as_bool) != Some(true)
        || pixels.get("method").and_then(Value::as_str) != Some("decoded_rgba8_pixel_equality")
        || pixels.get("bit_depth_policy").and_then(Value::as_str)
            != Some("require_original_8_bit_source_and_artifact")
        || pixels
            .get("original_bit_depth_required")
            .and_then(Value::as_bool)
            != Some(true)
        || pixels
            .get("supported_bit_depths")
            .and_then(Value::as_array)
            .is_none_or(|depths| depths.len() != 1 || depths[0].as_u64() != Some(8))
        || pixels.get("byte_exact_required").and_then(Value::as_bool) != Some(false)
        || pixels.get("all_pixels_equal").and_then(Value::as_bool) != Some(true)
        || pixels.get("image_count").and_then(Value::as_u64) != Some(raw_texture_count)
    {
        return Err(err(
            "decoded pixel fidelity requires original 8-bit images and decoded_rgba8_pixel_equality with byte_exact_required=false"
                .into(),
        ));
    }
    let images = pixels
        .get("images")
        .and_then(Value::as_array)
        .ok_or_else(|| err("derivation.image_pixels.images must be an array".into()))?;
    if images.len() != raw_texture_count as usize {
        return Err(err(
            "derivation.image_pixels.images count does not match texture_count".into(),
        ));
    }
    let mut pixel_names = BTreeSet::new();
    let mut max_px = 0u64;
    for image in images {
        let image = required_object(image, status, "derivation.image_pixels.images[]")?;
        let name = required_str(image, "name", status, "derivation.image_pixels.images[]")?;
        let width = required_u64(image, "width", status, "image_pixels.images[]")?;
        let height = required_u64(image, "height", status, "image_pixels.images[]")?;
        let channels = required_u64(image, "channels", status, "image_pixels.images[]")?;
        let source_bit_depth =
            required_u64(image, "source_bit_depth", status, "image_pixels.images[]")?;
        let artifact_bit_depth =
            required_u64(image, "artifact_bit_depth", status, "image_pixels.images[]")?;
        let source_bytes = required_u64(image, "source_bytes", status, "image_pixels.images[]")?;
        let artifact_bytes =
            required_u64(image, "artifact_bytes", status, "image_pixels.images[]")?;
        let source_sha = required_str(image, "source_sha256", status, "image_pixels.images[]")?;
        let artifact_sha = required_str(image, "artifact_sha256", status, "image_pixels.images[]")?;
        let source_rgba =
            required_str(image, "source_rgba_sha256", status, "image_pixels.images[]")?;
        let artifact_rgba = required_str(
            image,
            "artifact_rgba_sha256",
            status,
            "image_pixels.images[]",
        )?;
        let byte_identity = image
            .get("byte_identity")
            .and_then(Value::as_bool)
            .ok_or_else(|| err("image_pixels.byte_identity must be boolean".into()))?;
        if width == 0
            || height == 0
            || channels != 4
            || source_bit_depth != 8
            || artifact_bit_depth != 8
            || source_bytes == 0
            || artifact_bytes == 0
            || !sha_ok(&Value::String(source_sha.to_string()))
            || !sha_ok(&Value::String(artifact_sha.to_string()))
            || !sha_ok(&Value::String(source_rgba.to_string()))
            || !sha_ok(&Value::String(artifact_rgba.to_string()))
            || source_rgba != artifact_rgba
            || image.get("decoded_pixels_checked").and_then(Value::as_bool) != Some(true)
            || image.get("pixels_equal").and_then(Value::as_bool) != Some(true)
            || (byte_identity && source_sha != artifact_sha)
            || !pixel_names.insert(name.to_string())
            || inventory_dimensions.get(name) != Some(&(width, height))
        {
            return Err(err(format!(
                "derivation.image_pixels image '{name}' evidence is invalid"
            )));
        }
        if matches!(
            image.get("source_format").and_then(Value::as_str),
            Some("Png" | "Jpeg")
        ) != matches!(
            image.get("artifact_format").and_then(Value::as_str),
            Some("Png" | "Jpeg")
        ) {
            return Err(err(format!(
                "derivation.image_pixels image '{name}' format is unsupported"
            )));
        }
        max_px = max_px.max(width).max(height);
    }
    if pixel_names.len() != inventory_dimensions.len()
        || !link_images.iter().all(|name| pixel_names.contains(name))
        || max_px != raw_max_texture_px
        || max_px != actual_texture_px
    {
        return Err(err(
            "derivation.image_pixels does not match material links or measured texture budget"
                .into(),
        ));
    }
    Ok(())
}

fn validate_derived_output(
    role: &str,
    output: &Value,
    outputs: &serde_json::Map<String, Value>,
    target_parts: &[String],
    binding: &Value,
) -> Result<(), (&'static str, String)> {
    const STRUCTURE: &str = "invalid_derived_binding";
    const PARENT: &str = "wrong_derivation_parent";
    const TRIANGLES: &str = "wrong_derivation_triangles";
    let out = required_object(output, STRUCTURE, "derived output")?;
    let base = outputs.get("glb").and_then(Value::as_object).ok_or((
        STRUCTURE,
        "derived output requires a bound baseline glb LOD0".to_string(),
    ))?;
    let base_sha = required_str(base, "sha256", STRUCTURE, "outputs.glb")?;
    let base_path = required_str(base, "path", STRUCTURE, "outputs.glb")?;
    let base_bytes = required_u64(base, "bytes", STRUCTURE, "outputs.glb")?;
    if base.get("lod").and_then(Value::as_u64) != Some(0) {
        return Err((STRUCTURE, "base glb must bind LOD 0".into()));
    }
    let base_triangles = required_u64(base, "raw_triangles", STRUCTURE, "outputs.glb")?;
    if base_triangles == 0 {
        return Err((STRUCTURE, "base glb raw_triangles must be positive".into()));
    }
    let base_diagonal = required_f64(base, "raw_diagonal_m", STRUCTURE, "outputs.glb")?;
    if base_diagonal <= 0.0 {
        return Err((STRUCTURE, "base glb raw_diagonal_m must be positive".into()));
    }
    let out_sha = required_str(out, "sha256", STRUCTURE, "derived output")?;
    let out_path = required_str(out, "path", STRUCTURE, "derived output")?;
    let out_bytes = required_u64(out, "bytes", STRUCTURE, "derived output")?;
    if out_bytes == 0 {
        return Err((STRUCTURE, "derived output bytes must be positive".into()));
    }
    if out_sha == base_sha || out_path == base_path {
        return Err((
            "duplicate_derived_artifact",
            format!("derived role '{role}' must not reuse the baseline GLB path or digest"),
        ));
    }
    if role == "collision" {
        if let Some(lod) = outputs.get("lod").and_then(Value::as_object) {
            let lod_sha = required_str(lod, "sha256", STRUCTURE, "outputs.lod")?;
            let lod_path = required_str(lod, "path", STRUCTURE, "outputs.lod")?;
            if out_sha == lod_sha || out_path == lod_path {
                return Err((
                    "collision_not_independent",
                    "collision output must not reuse the LOD1 artifact path or digest".into(),
                ));
            }
        }
    } else if role == "lod" {
        if let Some(collision) = outputs.get("collision").and_then(Value::as_object) {
            let collision_sha = required_str(collision, "sha256", STRUCTURE, "outputs.collision")?;
            let collision_path = required_str(collision, "path", STRUCTURE, "outputs.collision")?;
            if out_sha == collision_sha || out_path == collision_path {
                return Err((
                    "duplicate_derived_artifact",
                    "LOD1 output must not reuse the collision artifact path or digest".into(),
                ));
            }
        }
    } else {
        return Err((STRUCTURE, format!("unsupported derived role '{role}'")));
    }

    let parent_ok = out.get("parent_role").and_then(Value::as_str) == Some("glb")
        && out.get("parent_sha256").and_then(Value::as_str) == Some(base_sha);
    if !parent_ok {
        return Err((
            PARENT,
            format!("derived role '{role}' must bind parent glb with the baseline digest"),
        ));
    }
    let derivation = required_object(
        out.get("derivation").unwrap_or(&Value::Null),
        STRUCTURE,
        "derivation",
    )?;
    if required_str(derivation, "kind", STRUCTURE, "derivation")? != role {
        return Err((
            STRUCTURE,
            format!("derivation.kind must equal derived role '{role}'"),
        ));
    }
    if role == "lod" {
        if derivation.get("level").and_then(Value::as_u64) != Some(1) {
            return Err((STRUCTURE, "LOD derivation.level must be 1".into()));
        }
    } else if !derivation.get("level").is_some_and(Value::is_null) {
        return Err((STRUCTURE, "collision derivation.level must be null".into()));
    }
    if role == "collision" {
        if derivation.get("independent").and_then(Value::as_bool) != Some(true) {
            return Err((
                "collision_not_independent",
                "collision derivation must mark independent=true".into(),
            ));
        }
        if derivation
            .get("chain")
            .is_some_and(|value| !value.is_null())
        {
            return Err((
                "collision_not_independent",
                "collision derivation must not claim a visual LOD chain".into(),
            ));
        }
    } else if derivation.get("independent").and_then(Value::as_bool) != Some(true) {
        return Err((
            STRUCTURE,
            "LOD derivation must mark independent=true".into(),
        ));
    }

    let parent_fields_ok = derivation.get("parent_role").and_then(Value::as_str) == Some("glb")
        && derivation.get("parent_sha256").and_then(Value::as_str) == Some(base_sha)
        && derivation.get("parent_path").and_then(Value::as_str) == Some(base_path)
        && derivation.get("parent_lod").and_then(Value::as_u64) == Some(0)
        && derivation.get("parent_bytes").and_then(Value::as_u64) == Some(base_bytes);
    if !parent_fields_ok {
        return Err((
            PARENT,
            format!("derived role '{role}' derivation parent path/digest/bytes/LOD mismatch"),
        ));
    }

    let source_triangles = required_u64(derivation, "source_triangles", TRIANGLES, "derivation")?;
    if source_triangles != base_triangles {
        return Err((
            TRIANGLES,
            format!(
                "derived role '{role}' source_triangles {source_triangles} != baseline raw_triangles {base_triangles}"
            ),
        ));
    }
    let artifact_triangles =
        required_u64(derivation, "artifact_triangles", TRIANGLES, "derivation")?;
    if artifact_triangles == 0 || artifact_triangles >= source_triangles {
        return Err((
            TRIANGLES,
            format!(
                "derived role '{role}' must strictly reduce triangles: artifact {artifact_triangles} vs source {source_triangles}"
            ),
        ));
    }
    let source_diagonal = required_f64(derivation, "source_diagonal_m", TRIANGLES, "derivation")?;
    if source_diagonal <= 0.0 || !close_enough(source_diagonal, base_diagonal, 1e-6) {
        return Err((
            TRIANGLES,
            "derivation.source_diagonal_m must match the baseline GLB diagonal".into(),
        ));
    }
    let raw_triangles = required_u64(out, "raw_triangles", TRIANGLES, "derived output")?;
    if raw_triangles != artifact_triangles {
        return Err((
            TRIANGLES,
            "derived output raw_triangles does not match derivation artifact_triangles".into(),
        ));
    }
    let raw_diagonal = required_f64(out, "raw_diagonal_m", TRIANGLES, "derived output")?;
    let artifact_diagonal =
        required_f64(derivation, "artifact_diagonal_m", TRIANGLES, "derivation")?;
    if raw_diagonal <= 0.0
        || artifact_diagonal <= 0.0
        || !close_enough(raw_diagonal, artifact_diagonal, 1e-6)
    {
        return Err((
            TRIANGLES,
            "derived artifact raw diagonal does not match derivation.artifact_diagonal_m".into(),
        ));
    }
    let (artifact_bounds, raw_bounds_diagonal) = checked_raw_bounds(
        out.get("raw_bounds_m").unwrap_or(&Value::Null),
        TRIANGLES,
        "derived output.raw_bounds_m",
    )?;
    if derivation.get("artifact_bounds_m") != Some(&artifact_bounds)
        || !close_enough(raw_bounds_diagonal, raw_diagonal, 1e-6)
    {
        return Err((
            TRIANGLES,
            "derived output raw bounds do not match derivation.artifact_bounds_m".into(),
        ));
    }
    let (source_bounds, source_bounds_diagonal) = checked_raw_bounds(
        derivation.get("source_bounds_m").unwrap_or(&Value::Null),
        TRIANGLES,
        "derivation.source_bounds_m",
    )?;
    if !close_enough(source_bounds_diagonal, source_diagonal, 1e-6)
        || raw_bounds_diagonal >= source_bounds_diagonal
            && source_triangles > 0
            && artifact_triangles == source_triangles
        || source_bounds.as_object().is_none()
    {
        return Err((
            TRIANGLES,
            "derivation.source_bounds_m does not match the baseline diagonal".into(),
        ));
    }
    let raw_texture_count = required_u64(
        out,
        "raw_texture_count",
        "wrong_derivation_budget",
        "derived output",
    )?;
    let raw_max_texture_px = out
        .get("raw_max_texture_px")
        .and_then(Value::as_u64)
        .ok_or((
            "wrong_derivation_budget",
            "derived output raw_max_texture_px must be an unsigned integer".to_string(),
        ))?;
    let raw_materials = sorted_string_list(
        out.get("raw_materials").unwrap_or(&Value::Null),
        "wrong_derivation_budget",
        "derived output.raw_materials",
    )?;

    const PARAMETERS: &str = "wrong_derivation_parameters";
    let parameters = required_object(
        derivation.get("parameters").unwrap_or(&Value::Null),
        PARAMETERS,
        "derivation.parameters",
    )?;
    let allowed_parameter_keys: BTreeSet<&str> = [
        "action",
        "kind",
        "ratio",
        "level",
        "min_part_triangles",
        "preserve_boundaries",
        "preserve_sharp",
        "preserve_uv_seams",
        "weld_duplicate_vertices",
        "max_bounds_error_ratio",
        "max_surface_error_ratio",
        "max_collision_hit_mismatch_ratio",
        "units",
        "axes",
        "method",
        "decimate_type",
        "device",
    ]
    .into_iter()
    .collect();
    if parameters
        .keys()
        .any(|key| !allowed_parameter_keys.contains(key.as_str()))
        || allowed_parameter_keys
            .iter()
            .any(|key| !parameters.contains_key(*key))
    {
        return Err((
            PARAMETERS,
            format!("derived role '{role}' parameters must contain the complete fixed optimizer parameter set"),
        ));
    }
    if parameters.get("action").and_then(Value::as_str) != Some("derive")
        || parameters.get("kind").and_then(Value::as_str) != Some(role)
        || parameters.get("method").and_then(Value::as_str) != Some("ba.mesh.decimate")
        || parameters.get("decimate_type").and_then(Value::as_str) != Some("COLLAPSE")
        || parameters.get("device").and_then(Value::as_str) != Some("CPU")
        || parameters.get("units").and_then(Value::as_str) != Some("meters")
        || parameters.get("min_part_triangles").and_then(Value::as_u64)
            != Some(GAME_MIN_PART_TRIANGLES)
        || parameters
            .get("preserve_boundaries")
            .and_then(Value::as_bool)
            != Some(GAME_PRESERVE_BOUNDARIES)
        || parameters.get("preserve_sharp").and_then(Value::as_bool) != Some(GAME_PRESERVE_SHARP)
        || parameters.get("preserve_uv_seams").and_then(Value::as_bool)
            != Some(game_preserve_uv_seams(role))
        || parameters
            .get("weld_duplicate_vertices")
            .and_then(Value::as_bool)
            != Some(GAME_WELD_DUPLICATE_VERTICES)
        || parameters.get("axes") != Some(&json!({ "up": "Z", "width": "X", "front": "-Y" }))
    {
        return Err((
            PARAMETERS,
            format!("derived role '{role}' parameters do not match the fixed game config"),
        ));
    }
    let expected_ratio = if role == "lod" {
        GAME_LOD1_RATIO
    } else {
        GAME_COLLISION_RATIO
    };
    let ratio = required_f64(parameters, "ratio", PARAMETERS, "parameters")?;
    if !close_enough(ratio, expected_ratio, 1e-12) {
        return Err((
            PARAMETERS,
            format!("parameters.ratio must match fixed game config {expected_ratio}"),
        ));
    }
    if role == "lod" {
        if parameters.get("level").and_then(Value::as_u64) != Some(1) {
            return Err((PARAMETERS, "LOD parameters.level must be 1".into()));
        }
    } else if !parameters.get("level").is_some_and(Value::is_null) {
        return Err((
            PARAMETERS,
            "collision parameters.level must be present and null".into(),
        ));
    }
    let bounds_ratio = required_f64(
        parameters,
        "max_bounds_error_ratio",
        PARAMETERS,
        "parameters",
    )?;
    let surface_ratio = required_f64(
        parameters,
        "max_surface_error_ratio",
        PARAMETERS,
        "parameters",
    )?;
    let collision_ratio = required_f64(
        parameters,
        "max_collision_hit_mismatch_ratio",
        PARAMETERS,
        "parameters",
    )?;
    if !close_enough(bounds_ratio, GAME_MAX_BOUNDS_ERROR_RATIO, 1e-12)
        || !close_enough(surface_ratio, GAME_MAX_SURFACE_ERROR_RATIO, 1e-12)
        || !close_enough(
            collision_ratio,
            GAME_MAX_COLLISION_HIT_MISMATCH_RATIO,
            1e-12,
        )
    {
        return Err((
            PARAMETERS,
            "derived tolerance ratios must match the fixed game config".into(),
        ));
    }

    const TOOL: &str = "wrong_derivation_tool";
    let tool = required_object(
        derivation.get("tool").unwrap_or(&Value::Null),
        TOOL,
        "derivation.tool",
    )?;
    if tool.get("script").and_then(Value::as_str) != Some("baku-kit/optimize/1")
        || tool.get("schema").and_then(Value::as_str) != Some("bk.optimize/1")
        || tool.get("device").and_then(Value::as_str) != Some("CPU")
    {
        return Err((
            TOOL,
            "derivation.tool must identify baku-kit/optimize/1 and CPU".into(),
        ));
    }
    required_bool(tool, "gpu_enabled", false, TOOL, "derivation.tool")?;
    let runtime_identity = binding["freeze"]["runtime_identity"].as_object().ok_or((
        TOOL,
        "binding freeze runtime_identity is required for derived artifacts".to_string(),
    ))?;
    let identity_version = required_str(
        runtime_identity,
        "baku_version",
        TOOL,
        "freeze.runtime_identity",
    )?;
    let identity_commit = required_str(
        runtime_identity,
        "baku_commit",
        TOOL,
        "freeze.runtime_identity",
    )?;
    let identity_blender = required_str(
        runtime_identity,
        "blender_version",
        TOOL,
        "freeze.runtime_identity",
    )?;
    let identity_date = required_str(
        runtime_identity,
        "baku_date",
        TOOL,
        "freeze.runtime_identity",
    )?;
    let identity_output = required_str(
        runtime_identity,
        "baku_version_output",
        TOOL,
        "freeze.runtime_identity",
    )?;
    if binding["freeze"]["runtime_version"].as_str() != Some(identity_output) {
        return Err((
            TOOL,
            "freeze runtime_identity version output does not match freeze runtime_version".into(),
        ));
    }
    if identity_version != EXPECTED_BA_VERSION
        || identity_commit != PINNED_BAKU_COMMIT
        || identity_blender != PINNED_BLENDER_VERSION
    {
        return Err((
            TOOL,
            format!(
                "freeze runtime identity must match pinned Baku {EXPECTED_BA_VERSION} ({PINNED_BAKU_COMMIT}) and Blender {PINNED_BLENDER_VERSION}"
            ),
        ));
    }
    let tool_version = required_str(tool, "runtime_version", TOOL, "derivation.tool")?;
    let tool_commit = required_str(tool, "runtime_commit", TOOL, "derivation.tool")?;
    let tool_date = required_str(tool, "runtime_date", TOOL, "derivation.tool")?;
    let tool_blender = required_str(tool, "blender", TOOL, "derivation.tool")?;
    if tool_version != identity_version
        || tool_commit != identity_commit
        || tool_date != identity_date
        || tool_blender != identity_blender
    {
        return Err((
            TOOL,
            format!(
                "derivation.tool must match the actual freeze runtime identity (Baku {identity_version}/{identity_commit}/{identity_date}, Blender {identity_blender})"
            ),
        ));
    }

    const BUDGET: &str = "wrong_derivation_budget";
    let budget = required_object(
        derivation.get("budget").unwrap_or(&Value::Null),
        BUDGET,
        "derivation.budget",
    )?;
    let max_triangles = required_u64(budget, "max_triangles", BUDGET, "budget")?;
    let max_texture_px = required_u64(budget, "max_texture_px", BUDGET, "budget")?;
    if max_triangles != GAME_MAX_TRIANGLES || max_texture_px != GAME_MAX_TEXTURE_PX {
        return Err((
            BUDGET,
            format!(
                "derived budget must match game limits {GAME_MAX_TRIANGLES} triangles / {GAME_MAX_TEXTURE_PX} px"
            ),
        ));
    }
    if required_u64(budget, "actual_triangles", BUDGET, "budget")? != artifact_triangles
        || budget.get("triangle_budget_met").and_then(Value::as_bool) != Some(true)
        || artifact_triangles > max_triangles
    {
        return Err((
            BUDGET,
            "derived artifact triangle count must satisfy the bound game budget".into(),
        ));
    }
    let actual_texture_px = required_u64(budget, "actual_texture_px", BUDGET, "budget")?;
    let texture_count = required_u64(budget, "texture_count", BUDGET, "budget")?;
    let texture_budget_met = budget
        .get("texture_budget_met")
        .and_then(Value::as_bool)
        .ok_or((
            BUDGET,
            "derived budget.texture_budget_met must be boolean".to_string(),
        ))?;
    let texture_count_matches_edge = (texture_count == 0 && actual_texture_px == 0)
        || (texture_count > 0 && actual_texture_px > 0);
    if actual_texture_px != raw_max_texture_px
        || texture_count != raw_texture_count
        || raw_max_texture_px > max_texture_px
        || actual_texture_px > max_texture_px
        || !texture_budget_met
        || !texture_count_matches_edge
    {
        return Err((
            BUDGET,
            format!(
                "derived artifact texture evidence invalid: actual_texture_px {actual_texture_px}, texture_count {texture_count}, budget {max_texture_px} px, met {texture_budget_met}"
            ),
        ));
    }
    let budget_bounds_ratio = required_f64(budget, "max_bounds_error_ratio", BUDGET, "budget")?;
    let budget_surface_ratio = required_f64(budget, "max_surface_error_ratio", BUDGET, "budget")?;
    if !close_enough(budget_bounds_ratio, bounds_ratio, 1e-12)
        || !close_enough(budget_surface_ratio, surface_ratio, 1e-12)
    {
        return Err((
            BUDGET,
            "derived budget error ratios must match optimizer parameters".into(),
        ));
    }

    const PARTS: &str = "wrong_derivation_parts";
    let parts = required_object(
        derivation.get("parts").unwrap_or(&Value::Null),
        PARTS,
        "derivation.parts",
    )?;
    let source_ids = sorted_string_list(
        parts.get("source_ids").unwrap_or(&Value::Null),
        PARTS,
        "derivation.parts.source_ids",
    )?;
    let artifact_ids = sorted_string_list(
        parts.get("artifact_ids").unwrap_or(&Value::Null),
        PARTS,
        "derivation.parts.artifact_ids",
    )?;
    if source_ids != target_parts || artifact_ids != target_parts {
        return Err((
            PARTS,
            "derived source_ids and artifact_ids must cover all planned target parts".into(),
        ));
    }
    let missing = sorted_string_list(
        parts.get("missing").unwrap_or(&Value::Null),
        PARTS,
        "derivation.parts.missing",
    )?;
    if !missing.is_empty() {
        return Err((PARTS, "derived part mapping is missing parts".into()));
    }
    let source_count = required_u64(parts, "source_count", PARTS, "derivation.parts")?;
    let artifact_count = required_u64(parts, "artifact_count", PARTS, "derivation.parts")?;
    let mesh_count = required_u64(parts, "mesh_count", PARTS, "derivation.parts")?;
    let empty_count = required_u64(parts, "empty_count", PARTS, "derivation.parts")?;
    if source_count != target_parts.len() as u64
        || artifact_count != source_count
        || mesh_count == 0
        || mesh_count + empty_count != source_count
    {
        return Err((
            PARTS,
            "derived part counts do not match planned target parts".into(),
        ));
    }
    let reduced = sorted_string_list(
        parts.get("reduced_meshes").unwrap_or(&Value::Null),
        PARTS,
        "derivation.parts.reduced_meshes",
    )?;
    let preserved = sorted_string_list(
        parts.get("preserved_meshes").unwrap_or(&Value::Null),
        PARTS,
        "derivation.parts.preserved_meshes",
    )?;
    if reduced.is_empty()
        || reduced.iter().any(|id| !target_parts.contains(id))
        || preserved.iter().any(|id| !target_parts.contains(id))
        || reduced.iter().any(|id| preserved.contains(id))
    {
        return Err((
            PARTS,
            "derived reduced/preserved mesh lists must be disjoint subsets of planned parts with a reduced mesh"
                .into(),
        ));
    }
    let mut mesh_ids: Vec<String> = reduced.iter().chain(preserved.iter()).cloned().collect();
    mesh_ids.sort();
    if reduced.len() + preserved.len() != mesh_count as usize {
        return Err((
            PARTS,
            "derived reduced/preserved mesh lists must cover every MESH part".into(),
        ));
    }

    const ERROR: &str = "wrong_derivation_error";
    let errors = required_object(
        derivation.get("errors").unwrap_or(&Value::Null),
        ERROR,
        "derivation.errors",
    )?;
    if required_u64(errors, "triangles_removed", ERROR, "derivation.errors")?
        != source_triangles - artifact_triangles
    {
        return Err((
            ERROR,
            "derivation.errors.triangles_removed does not match source minus artifact".into(),
        ));
    }
    let kept_ratio = required_f64(errors, "kept_ratio", ERROR, "derivation.errors")?;
    let exact_kept = artifact_triangles as f64 / source_triangles as f64;
    if kept_ratio <= 0.0 || kept_ratio >= 1.0 || (kept_ratio - exact_kept).abs() > 1e-3 {
        return Err((
            ERROR,
            "derivation.errors.kept_ratio does not match artifact/source triangles".into(),
        ));
    }
    required_bool(errors, "geometry_changed", true, ERROR, "derivation.errors")?;
    required_bool(
        errors,
        "duplicate_of_parent",
        false,
        ERROR,
        "derivation.errors",
    )?;
    let (part_diagonals, max_part_bounds_ratio, max_part_surface_ratio) =
        validate_raw_part_errors(errors, &mesh_ids, bounds_ratio, surface_ratio, ERROR)?;
    let bounds = required_object(
        errors.get("bounds").unwrap_or(&Value::Null),
        ERROR,
        "derivation.errors.bounds",
    )?;
    let bounds_max = required_f64(bounds, "max_error_m", ERROR, "derivation.errors.bounds")?;
    let bounds_global = required_f64(
        bounds,
        "max_global_error_m",
        ERROR,
        "derivation.errors.bounds",
    )?;
    let bounds_part = required_f64(
        bounds,
        "max_part_error_m",
        ERROR,
        "derivation.errors.bounds",
    )?;
    let bounds_tolerance = required_f64(bounds, "tolerance_m", ERROR, "derivation.errors.bounds")?;
    let bounds_error_ratio =
        required_f64(bounds, "error_ratio", ERROR, "derivation.errors.bounds")?;
    let bounds_max_part_ratio = required_f64(
        bounds,
        "max_part_error_ratio",
        ERROR,
        "derivation.errors.bounds",
    )?;
    if bounds_max < 0.0
        || bounds_global < 0.0
        || bounds_part < 0.0
        || bounds_tolerance <= 0.0
        || !close_enough(bounds_tolerance, bounds_ratio * source_diagonal, 1e-6)
        || !close_enough(
            bounds
                .get("tolerance_ratio")
                .and_then(Value::as_f64)
                .unwrap_or(f64::NAN),
            bounds_ratio,
            1e-12,
        )
        || !close_enough(bounds_max, bounds_global.max(bounds_part), 1e-6)
        || !close_enough(bounds_error_ratio, bounds_global / source_diagonal, 1e-6)
        || !close_enough(bounds_max_part_ratio, max_part_bounds_ratio, 1e-6)
        || bounds_max > bounds_tolerance + 1e-12
        || bounds_global > bounds_tolerance + 1e-12
        || bounds_part > bounds_tolerance + 1e-12
        || bounds_error_ratio > bounds_ratio + 1e-12
        || bounds_max_part_ratio > bounds_ratio + 1e-12
        || bounds.get("within_tolerance").and_then(Value::as_bool) != Some(true)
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
    {
        return Err((
            ERROR,
            "derivation bounds error exceeds or misstates the bound tolerance".into(),
        ));
    }
    let surface = required_object(
        errors.get("surface").unwrap_or(&Value::Null),
        ERROR,
        "derivation.errors.surface",
    )?;
    let surface_max = required_f64(surface, "max_error_m", ERROR, "derivation.errors.surface")?;
    let surface_rms = required_f64(surface, "rms_error_m", ERROR, "derivation.errors.surface")?;
    let surface_tolerance =
        required_f64(surface, "tolerance_m", ERROR, "derivation.errors.surface")?;
    let surface_error_ratio =
        required_f64(surface, "error_ratio", ERROR, "derivation.errors.surface")?;
    let surface_max_part_ratio = required_f64(
        surface,
        "max_part_error_ratio",
        ERROR,
        "derivation.errors.surface",
    )?;
    let surface_source_vertices = required_u64(
        surface,
        "source_vertices",
        ERROR,
        "derivation.errors.surface",
    )?;
    let surface_artifact_vertices = required_u64(
        surface,
        "artifact_vertices",
        ERROR,
        "derivation.errors.surface",
    )?;
    if surface_max < 0.0
        || surface_rms < 0.0
        || surface_rms > surface_max + 1e-12
        || surface_tolerance <= 0.0
        || surface_source_vertices == 0
        || surface_artifact_vertices == 0
        || !close_enough(surface_tolerance, surface_ratio * source_diagonal, 1e-6)
        || !close_enough(surface_error_ratio, surface_max / source_diagonal, 1e-6)
        || !close_enough(surface_max_part_ratio, max_part_surface_ratio, 1e-6)
        || surface_max > surface_tolerance + 1e-12
        || surface_error_ratio > surface_ratio + 1e-12
        || surface_max_part_ratio > surface_ratio + 1e-12
        || surface.get("method").and_then(Value::as_str)
            != Some("bidirectional_surface_samples_to_surface")
        || surface.get("sample_method").and_then(Value::as_str)
            != Some("deterministic_vertices_plus_four_interior_barycentric_samples_per_triangle")
        || surface
            .get("includes_triangle_interiors")
            .and_then(Value::as_bool)
            != Some(true)
        || surface
            .get("barycentric_interior_samples_per_triangle")
            .and_then(Value::as_u64)
            != Some(4)
        || surface.get("units").and_then(Value::as_str) != Some("meters")
        || surface
            .get("distance_source")
            .and_then(Value::as_str)
            .is_none_or(|value| value.trim().is_empty())
        || surface
            .get("tolerance_basis")
            .and_then(Value::as_str)
            .is_none_or(|value| value.trim().is_empty())
        || !close_enough(
            surface
                .get("tolerance_ratio")
                .and_then(Value::as_f64)
                .unwrap_or(f64::NAN),
            surface_ratio,
            1e-12,
        )
        || surface.get("within_tolerance").and_then(Value::as_bool) != Some(true)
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
    {
        return Err((
            ERROR,
            "derivation surface error exceeds or misstates the bound tolerance".into(),
        ));
    }
    let directions = required_object(
        surface.get("directions").unwrap_or(&Value::Null),
        ERROR,
        "derivation.errors.surface.directions",
    )?;
    let mut total_samples = 0u64;
    let mut total_vertex_samples = 0u64;
    let mut total_interior_samples = 0u64;
    let mut direction_max = 0.0f64;
    for (direction, vertices, triangles) in [
        (
            "source_to_artifact",
            surface_source_vertices,
            source_triangles,
        ),
        (
            "artifact_to_source",
            surface_artifact_vertices,
            artifact_triangles,
        ),
    ] {
        let detail = required_object(
            directions.get(direction).unwrap_or(&Value::Null),
            ERROR,
            "derivation.errors.surface.directions",
        )?;
        let samples = required_u64(detail, "samples", ERROR, "surface.directions")?;
        let vertex_samples = required_u64(detail, "vertex_samples", ERROR, "surface.directions")?;
        let interior_samples =
            required_u64(detail, "interior_samples", ERROR, "surface.directions")?;
        let max = required_f64(detail, "max_error_m", ERROR, "surface.directions")?;
        let rms = required_f64(detail, "rms_error_m", ERROR, "surface.directions")?;
        if samples != vertices + triangles * 4
            || vertex_samples != vertices
            || interior_samples != triangles * 4
            || samples != vertex_samples + interior_samples
            || max < 0.0
            || rms < 0.0
            || rms > max + 1e-12
        {
            return Err((
                ERROR,
                format!("derivation surface direction '{direction}' sample evidence is invalid"),
            ));
        }
        total_samples += samples;
        total_vertex_samples += vertex_samples;
        total_interior_samples += interior_samples;
        direction_max = direction_max.max(max);
    }
    if surface.get("sample_count").and_then(Value::as_u64) != Some(total_samples)
        || surface.get("vertex_samples").and_then(Value::as_u64) != Some(total_vertex_samples)
        || surface.get("interior_samples").and_then(Value::as_u64) != Some(total_interior_samples)
        || !close_enough(direction_max, surface_max, 1e-6)
        || !close_enough(
            surface_max,
            part_errors_surface_max(errors).unwrap_or(f64::NAN),
            1e-6,
        )
    {
        return Err((
            ERROR,
            "derivation surface direction totals or per-part maximum is inconsistent".into(),
        ));
    }

    if role == "lod" {
        let chain = derivation.get("chain").and_then(Value::as_array).ok_or((
            TRIANGLES,
            "LOD derivation must bind the two-level visual chain".to_string(),
        ))?;
        if chain.len() != 2 {
            return Err((
                TRIANGLES,
                format!(
                    "LOD derivation chain must contain baseline LOD0 and LOD1, got {} levels",
                    chain.len()
                ),
            ));
        }
        let base_entry = required_object(&chain[0], TRIANGLES, "chain[0]")?;
        let base_entry_ok = base_entry.get("role").and_then(Value::as_str) == Some("glb")
            && base_entry.get("lod").and_then(Value::as_u64) == Some(0)
            && base_entry.get("path").and_then(Value::as_str) == Some(base_path)
            && base_entry.get("sha256").and_then(Value::as_str) == Some(base_sha)
            && base_entry.get("bytes").and_then(Value::as_u64) == Some(base_bytes)
            && base_entry.get("triangles").and_then(Value::as_u64) == Some(source_triangles);
        if !base_entry_ok {
            return Err((
                TRIANGLES,
                "LOD chain baseline entry must match the bound GLB LOD0 artifact".into(),
            ));
        }
        let lod_entry = required_object(&chain[1], TRIANGLES, "chain[1]")?;
        let lod_entry_ok = lod_entry.get("role").and_then(Value::as_str) == Some("lod")
            && lod_entry.get("lod").and_then(Value::as_u64) == Some(1)
            && lod_entry.get("path").and_then(Value::as_str) == Some(out_path)
            && lod_entry.get("sha256").and_then(Value::as_str) == Some(out_sha)
            && lod_entry.get("bytes").and_then(Value::as_u64) == Some(out_bytes)
            && lod_entry.get("triangles").and_then(Value::as_u64) == Some(artifact_triangles);
        if !lod_entry_ok {
            return Err((
                TRIANGLES,
                "LOD chain LOD1 entry must match the bound LOD1 artifact".into(),
            ));
        }
        if source_triangles <= artifact_triangles {
            return Err((
                TRIANGLES,
                "visual LOD chain triangles must strictly decrease from LOD0 to LOD1".into(),
            ));
        }
    }
    validate_derived_materials(
        derivation,
        raw_texture_count,
        raw_max_texture_px,
        &raw_materials,
        &mesh_ids,
        actual_texture_px,
        STRUCTURE,
    )?;
    super::game::validate_derive_checks(
        derivation.get("derive_checks").unwrap_or(&Value::Null),
        role,
    )
    .map_err(|message| ("wrong_derivation_checks", message))?;
    let verify_checks = super::game::validate_verify_checks(
        derivation.get("verify_checks").unwrap_or(&Value::Null),
        role,
    )
    .map_err(|message| ("wrong_derivation_checks", message))?;
    if derivation.get("verify_checks") != Some(&verify_checks) {
        return Err((
            "wrong_derivation_checks",
            "derivation.verify_checks is not canonical".into(),
        ));
    }
    if role == "collision" {
        super::game::validate_collision_scope(
            derivation.get("collision_scope").unwrap_or(&Value::Null),
        )
        .map_err(|message| ("wrong_collision_scope", message))?;
        super::game::validate_normalized_collision_hit(
            derivation.get("collision_hit").unwrap_or(&Value::Null),
            collision_ratio,
            &mesh_ids,
            &part_diagonals,
        )
        .map_err(|message| ("wrong_collision_hit", message))?;
    } else {
        if !derivation
            .get("collision_scope")
            .is_some_and(Value::is_null)
        {
            return Err((
                "wrong_collision_scope",
                "LOD derivation.collision_scope must be null".into(),
            ));
        }
        if !derivation.get("collision_hit").is_some_and(Value::is_null) {
            return Err((
                "wrong_collision_hit",
                "LOD derivation.collision_hit must be null".into(),
            ));
        }
    }
    let readback = required_object(
        derivation.get("readback").unwrap_or(&Value::Null),
        "wrong_derivation_readback",
        "derivation.readback",
    )?;
    let rb = "wrong_derivation_readback";
    let same_level = match role {
        "lod" => readback.get("level").and_then(Value::as_u64) == Some(1),
        _ => readback.get("level").is_some_and(Value::is_null),
    };
    if readback.get("schema").and_then(Value::as_str) != Some("bk.optimize.verify/1")
        || readback.get("verified").and_then(Value::as_bool) != Some(true)
        || readback.get("read_only").and_then(Value::as_bool) != Some(true)
        || readback.get("changed").and_then(Value::as_bool) != Some(false)
        || readback.get("kind").and_then(Value::as_str) != Some(role)
        || !same_level
        || readback.get("artifact_path").and_then(Value::as_str) != Some(out_path)
        || readback.get("artifact_sha256").and_then(Value::as_str) != Some(out_sha)
        || readback.get("artifact_bytes").and_then(Value::as_u64) != Some(out_bytes)
        || readback.get("parent_path").and_then(Value::as_str) != Some(base_path)
        || readback.get("parent_sha256").and_then(Value::as_str) != Some(base_sha)
        || readback.get("parent_bytes").and_then(Value::as_u64) != Some(base_bytes)
        || readback.get("all_checks_passed").and_then(Value::as_bool) != Some(true)
        || readback.get("geometry_matches").and_then(Value::as_bool) != Some(true)
        || readback
            .get("artifact_bounds_match_raw")
            .and_then(Value::as_bool)
            != Some(true)
        || readback.get("part_mapping_match").and_then(Value::as_bool) != Some(true)
        || readback.get("uv_binding_readback").and_then(Value::as_bool) != Some(true)
        || readback
            .get("material_detail_preserved")
            .and_then(Value::as_bool)
            != Some(true)
        || readback
            .get("image_inventory_match")
            .and_then(Value::as_bool)
            != Some(true)
        || readback
            .get("image_pixels_verified_by_rust")
            .and_then(Value::as_bool)
            != Some(true)
    {
        return Err((
            rb,
            "derivation.readback does not bind the verified artifact and parent".into(),
        ));
    }
    if role == "lod" {
        if readback.get("previous_triangles").and_then(Value::as_u64) != Some(source_triangles)
            || readback.get("chain_decreasing").and_then(Value::as_bool) != Some(true)
            || !readback
                .get("collision_occupancy_match")
                .is_some_and(Value::is_null)
        {
            return Err((
                rb,
                "LOD readback must bind the baseline previous triangle count and decreasing chain"
                    .into(),
            ));
        }
        let chain = required_object(
            readback.get("chain").unwrap_or(&Value::Null),
            rb,
            "derivation.readback.chain",
        )?;
        if chain.get("baseline_triangles").and_then(Value::as_u64) != Some(source_triangles)
            || chain.get("previous_triangles").and_then(Value::as_u64) != Some(source_triangles)
            || chain.get("artifact_triangles").and_then(Value::as_u64) != Some(artifact_triangles)
            || chain.get("previous_source").and_then(Value::as_str)
                != Some("expected_source_baseline")
            || chain.get("decreasing").and_then(Value::as_bool) != Some(true)
        {
            return Err((
                rb,
                "LOD readback chain evidence does not bind LOD0 and LOD1".into(),
            ));
        }
    } else {
        if !readback
            .get("previous_triangles")
            .is_some_and(Value::is_null)
            || !readback.get("chain_decreasing").is_some_and(Value::is_null)
            || readback
                .get("collision_occupancy_match")
                .and_then(Value::as_bool)
                != Some(true)
            || !readback.get("chain").is_some_and(Value::is_null)
        {
            return Err((
                rb,
                "collision readback must bind occupancy without a visual LOD chain".into(),
            ));
        }
    }
    let rb_checks =
        super::game::validate_verify_checks(readback.get("checks").unwrap_or(&Value::Null), role)
            .map_err(|message| (rb, message))?;
    if readback.get("checks") != Some(&rb_checks) || readback.get("checks") != Some(&verify_checks)
    {
        return Err((
            rb,
            "derivation.readback.checks does not match verified check evidence".into(),
        ));
    }
    let rb_material = readback.get("material_readback").unwrap_or(&Value::Null);
    super::game::validate_material_readback(rb_material, "derivation.readback.material_readback")
        .map_err(|message| (rb, message))?;
    Ok(())
}

fn validate_derived_transform(
    role: &str,
    transform: &serde_json::Map<String, Value>,
    binding: &Value,
) -> Result<(), (&'static str, String)> {
    let derivation = binding["outputs"][role].get("derivation").ok_or((
        "invalid_derived_binding",
        format!("binding output '{role}' has no derivation metadata"),
    ))?;
    if transform.get("derivation") != Some(derivation) {
        return Err((
            "wrong_transform",
            format!("derived role '{role}' transform derivation differs from the bound metadata"),
        ));
    }
    let tool_runtime = derivation["tool"]["runtime_version"].as_str();
    if transform.get("runtime_version").and_then(Value::as_str) != tool_runtime {
        return Err((
            "wrong_transform",
            format!(
                "derived role '{role}' transform runtime_version does not match derivation.tool"
            ),
        ));
    }
    Ok(())
}

fn expected_derived_measurement(role: &str, binding: &Value) -> Option<u64> {
    match role {
        "lod" => binding["outputs"]["lod"]["derivation"]["chain"]
            .as_array()
            .map(|chain| chain.len() as u64),
        "collision" => Some(1),
        _ => None,
    }
}

fn binding_valid(binding: &Value) -> bool {
    let Some(object) = binding.as_object() else {
        return false;
    };
    object.get("policy_version").and_then(Value::as_str) == Some(POLICY_VERSION)
        && object
            .get("profile")
            .and_then(Value::as_str)
            .is_some_and(|profile| !profile.trim().is_empty())
        && object
            .get("freeze")
            .is_some_and(|freeze| sha_ok(&freeze["source_blend_sha256"]))
        && object.get("outputs").is_some_and(|outputs| {
            outputs.as_object().is_some_and(|map| {
                map.iter()
                    .all(|(key, output)| !key.trim().is_empty() && sha_ok(&output["sha256"]))
            })
        })
}

fn plan_valid(plan: &CheckPlan) -> Result<(), String> {
    if plan.schema != CHECK_PLAN_SCHEMA {
        return Err("check plan schema mismatch".into());
    }
    if plan.policy_version != POLICY_VERSION {
        return Err("check plan policy version mismatch".into());
    }
    if plan.profile.trim().is_empty() {
        return Err("check plan profile is empty".into());
    }
    if plan.checks.is_empty() {
        return Err("check plan has no required checks".into());
    }
    if !sorted_unique(&plan.target_parts) {
        return Err("check plan target parts must be sorted and unique".into());
    }
    if !sorted_unique(&plan.outputs) {
        return Err("check plan outputs must be sorted and unique".into());
    }
    for output in &plan.outputs {
        if output_spec(output).is_none() {
            return Err(format!(
                "planned output role '{output}' is not integrated in delivery"
            ));
        }
    }
    let derived_declared = plan
        .outputs
        .iter()
        .any(|output| integrated_derived_role(output));
    if derived_declared {
        if plan.profile != "game" {
            return Err(
                "derived LOD/collision output roles are supported only for the game profile".into(),
            );
        }
        let expected = vec![
            "collision".to_string(),
            "glb".to_string(),
            "lod".to_string(),
        ];
        if plan.outputs != expected {
            return Err(
                "game derived outputs must declare baseline glb LOD0, one lod LOD1 and one collision"
                    .into(),
            );
        }
        for (role, lod, transform) in [
            ("lod", Some(1), "optimization_lod"),
            ("collision", None, "optimization_collision"),
        ] {
            let found = plan.checks.iter().any(|check| {
                check.role == role
                    && check.lod == lod
                    && check.parent_role.as_deref() == Some("glb")
                    && check.transform_kind == transform
            });
            if !found {
                return Err(format!(
                    "game derived output '{role}' requires its planned optimization check"
                ));
            }
        }
    }
    let render_declared = plan.outputs.iter().any(|output| output == "render");
    if render_declared {
        if plan.profile != "product" {
            return Err("render output role is supported only for the product profile".into());
        }
        let expected = vec!["glb".to_string(), "render".to_string()];
        if plan.outputs != expected {
            return Err("product outputs must declare baseline glb and render".into());
        }
        let found = plan.checks.iter().any(|check| {
            check.rule == "product.fixed_closeup"
                && check.role == "render"
                && check.lod.is_none()
                && check.parent_role.as_deref() == Some("glb")
                && check.transform_kind == "render_from_reopened_glb"
        });
        if !found {
            return Err(
                "product render output requires its planned fixed close-up check bound to glb"
                    .into(),
            );
        }
    } else if plan.profile == "product" {
        return Err("product profile requires glb and render outputs".into());
    }
    let mut seen_rules = BTreeSet::new();
    for check in &plan.checks {
        if check.rule.trim().is_empty()
            || check.stage.trim().is_empty()
            || check.role.trim().is_empty()
            || check.unit.trim().is_empty()
            || check.threshold.is_null()
            || check.transform_kind.trim().is_empty()
        {
            return Err(format!("planned check '{}' has empty fields", check.rule));
        }
        if !seen_rules.insert(check.rule.as_str()) {
            return Err(format!("planned check rule '{}' is duplicated", check.rule));
        }
        if let Some(parent) = &check.parent_role {
            if !plan.outputs.contains(parent) && parent != "freeze" {
                return Err(format!(
                    "planned check '{}' has unknown parent role '{}'",
                    check.rule, parent
                ));
            }
        }
        match &check.scope {
            CheckScope::AllParts { parts } => {
                let expected: BTreeSet<&String> = plan.target_parts.iter().collect();
                let actual: BTreeSet<&String> = parts.iter().collect();
                if actual.len() != parts.len() || expected != actual {
                    return Err(format!(
                        "planned check '{}' all_parts scope does not match plan target parts",
                        check.rule
                    ));
                }
            }
            CheckScope::Part { part } if !plan.target_parts.contains(part) => {
                return Err(format!(
                    "planned check '{}' references unknown part '{}'",
                    check.rule, part
                ));
            }
            _ => {}
        }
        if let Some(spec) = output_spec(&check.role) {
            if integrated_derived_role(&check.role) {
                if check.parent_role.as_deref() != Some("glb") {
                    return Err(format!(
                        "planned derived check '{}' parent role {:?} must be 'glb'",
                        check.rule, check.parent_role
                    ));
                }
                if check.role == "lod" {
                    if check.lod != Some(1) {
                        return Err(format!("planned check '{}' must target LOD 1", check.rule));
                    }
                    if plan.outputs.contains(&check.role)
                        && check.transform_kind != "optimization_lod"
                    {
                        return Err(format!(
                            "planned check '{}' must use optimization_lod transform",
                            check.rule
                        ));
                    }
                } else {
                    if check.lod.is_some() {
                        return Err(format!(
                            "planned collision check '{}' must not declare a LOD",
                            check.rule
                        ));
                    }
                    if plan.outputs.contains(&check.role)
                        && check.transform_kind != "optimization_collision"
                    {
                        return Err(format!(
                            "planned check '{}' must use optimization_collision transform",
                            check.rule
                        ));
                    }
                }
                if plan.outputs.contains(&check.role)
                    && !plan.outputs.iter().any(|output| output == "glb")
                {
                    return Err(format!(
                        "planned derived check '{}' requires baseline glb in plan outputs",
                        check.rule
                    ));
                }
            } else if check.role == "render" {
                if !plan.outputs.contains(&check.role) {
                    return Err(format!(
                        "planned check '{}' targets render output that is not in plan outputs",
                        check.rule
                    ));
                }
                if check.lod.is_some() {
                    return Err(format!(
                        "planned render check '{}' must not declare a LOD",
                        check.rule
                    ));
                }
                if check.parent_role.as_deref() != Some(spec.3) {
                    return Err(format!(
                        "planned render check '{}' parent role {:?} does not match '{}'",
                        check.rule, check.parent_role, spec.3
                    ));
                }
                if check.transform_kind != "render_from_reopened_glb" {
                    return Err(format!(
                        "planned render check '{}' must use render_from_reopened_glb transform",
                        check.rule
                    ));
                }
            } else {
                if !plan.outputs.contains(&check.role) {
                    return Err(format!(
                        "planned check '{}' targets output role '{}' that is not in plan outputs",
                        check.rule, check.role
                    ));
                }
                if check.lod.is_none() {
                    return Err(format!(
                        "planned check '{}' targets bound output '{}' without a LOD",
                        check.rule, check.role
                    ));
                }
                if check.parent_role.as_deref() != Some(spec.3) {
                    return Err(format!(
                        "planned check '{}' parent role {:?} does not match output parent '{}'",
                        check.rule, check.parent_role, spec.3
                    ));
                }
            }
        } else if matches!(check.role.as_str(), "freeze" | "film" | "package") {
            if check.lod.is_some() || check.parent_role.is_some() {
                return Err(format!(
                    "planned check '{}' for role '{}' cannot declare a bound LOD or parent",
                    check.rule, check.role
                ));
            }
        } else {
            return Err(format!(
                "planned check '{}' has unknown role '{}'",
                check.rule, check.role
            ));
        }
    }
    Ok(())
}

fn sorted_unique(values: &[String]) -> bool {
    let set: BTreeSet<&String> = values.iter().collect();
    set.len() == values.len() && values.windows(2).all(|pair| pair[0] <= pair[1])
}

fn validate_part_scope(
    record: &CheckRecord,
    check: &PlannedCheck,
) -> Result<(), (&'static str, String)> {
    let record_scope = record.scope.as_deref();
    if record_scope != Some(check.scope.kind()) {
        return Err((
            "wrong_scope",
            format!(
                "rule '{}' scope is {:?}, expected '{}'",
                record.rule,
                record_scope,
                check.scope.kind()
            ),
        ));
    }
    match &check.scope {
        CheckScope::Part { part } => {
            if record.part.as_deref() != Some(part.as_str()) {
                return Err((
                    "wrong_part",
                    format!(
                        "rule '{}' part is {:?}, expected '{}'",
                        record.rule, record.part, part
                    ),
                ));
            }
        }
        CheckScope::AllParts { parts } => {
            if record.part.is_some() {
                return Err((
                    "wrong_part",
                    format!(
                        "rule '{}' is an all-parts aggregate and cannot be restricted to part {:?}",
                        record.rule, record.part
                    ),
                ));
            }
            let Some(scope) = record.evidence.get("part_scope") else {
                return Err((
                    "insufficient_scope_coverage",
                    format!(
                        "rule '{}' all-parts aggregate lacks evidence.part_scope",
                        record.rule
                    ),
                ));
            };
            if scope.get("complete").and_then(Value::as_bool) != Some(true) {
                return Err((
                    "insufficient_scope_coverage",
                    format!(
                        "rule '{}' all-parts aggregate is not marked complete",
                        record.rule
                    ),
                ));
            }
            let actual: Vec<String> = scope
                .get("parts")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let mut expected = parts.clone();
            expected.sort();
            let mut got = actual.clone();
            got.sort();
            if !sorted_unique(&actual) || got != expected {
                return Err((
                    "insufficient_scope_coverage",
                    format!(
                        "rule '{}' all-parts coverage {:?} does not equal expected {:?}",
                        record.rule, actual, expected
                    ),
                ));
            }
        }
        CheckScope::Package | CheckScope::Source | CheckScope::Artifact => {
            if record.part.is_some() {
                return Err((
                    "wrong_part",
                    format!(
                        "rule '{}' scope '{}' must be an aggregate with no part",
                        record.rule,
                        check.scope.kind()
                    ),
                ));
            }
        }
    }
    Ok(())
}

fn expected_output_reference<'a>(
    binding: &'a Value,
    role: &str,
) -> Option<(&'a str, &'a str, u64)> {
    match role {
        "freeze" | "film" => {
            let freeze = &binding["freeze"];
            Some((
                freeze["source_path"].as_str()?,
                freeze["source_blend_sha256"].as_str()?,
                freeze["source_blend_bytes"].as_u64()?,
            ))
        }
        other => {
            let output = binding["outputs"].get(other)?;
            Some((
                output["path"].as_str()?,
                output["sha256"].as_str()?,
                output["bytes"].as_u64()?,
            ))
        }
    }
}

fn expected_parent_digest<'a>(
    binding: &'a Value,
    check: &PlannedCheck,
    role: &str,
) -> Option<&'a str> {
    match check.parent_role.as_deref() {
        None => match role {
            "freeze" | "film" => binding["freeze"]["input_sha256"].as_str(),
            _ => None,
        },
        Some("freeze") => binding["freeze"]["source_blend_sha256"].as_str(),
        Some(parent) => binding["outputs"][parent]["sha256"].as_str(),
    }
}

fn validate_part_mapping(
    mapping: &Value,
    target_parts: &[String],
    role: &str,
) -> Result<(), (&'static str, String)> {
    let Some(items) = mapping.as_array() else {
        return Err((
            "missing_part_mapping",
            "measurement artifact has no part_mapping array".into(),
        ));
    };
    let mut mapped = Vec::new();
    for item in items {
        let Some(source_id) = item.get("source_id").and_then(Value::as_str) else {
            return Err((
                "invalid_part_mapping",
                "part_mapping entry has no string source_id".into(),
            ));
        };
        if !target_parts.iter().any(|part| part == source_id) {
            return Err((
                "invalid_part_mapping",
                format!("part_mapping source_id '{source_id}' is outside the planned target parts"),
            ));
        }
        match item.get("output_id") {
            Some(Value::String(output_id)) if !output_id.trim().is_empty() => {
                if matches!(role, "glb" | "lod" | "collision" | "render") && output_id != source_id
                {
                    return Err((
                        "invalid_part_mapping",
                        format!(
                            "part_mapping for role '{role}' changed source_id '{source_id}' to '{output_id}'"
                        ),
                    ));
                }
            }
            Some(Value::Null) if role == "stl" => {}
            Some(Value::Null) => {
                return Err((
                    "invalid_part_mapping",
                    format!("part_mapping for role '{role}' lost source_id '{source_id}'"),
                ));
            }
            Some(_) => {
                return Err((
                    "invalid_part_mapping",
                    format!("part_mapping output_id for '{source_id}' must be a string"),
                ));
            }
            None => {
                return Err((
                    "invalid_part_mapping",
                    format!("part_mapping entry for '{source_id}' has no output_id"),
                ));
            }
        }
        mapped.push(source_id.to_string());
    }
    let expected: BTreeSet<&String> = target_parts.iter().collect();
    let actual: BTreeSet<String> = mapped.iter().cloned().collect();
    if actual.len() != mapped.len()
        || actual.len() != expected.len()
        || !expected.iter().all(|part| actual.contains(part.as_str()))
    {
        return Err((
            "incomplete_part_mapping",
            format!(
                "part_mapping {:?} does not cover planned target parts {:?}",
                mapped, target_parts
            ),
        ));
    }
    Ok(())
}

fn validate_measurement_entry(
    entry: &Value,
    check: &PlannedCheck,
    binding: &Value,
    target_parts: &[String],
) -> Result<(), (&'static str, String)> {
    let Some(entry) = entry.as_object() else {
        return Err((
            "missing_measurement_artifact",
            format!("rule '{}' has no artifact measurement object", check.rule),
        ));
    };
    let Some(role) = entry.get("role").and_then(Value::as_str) else {
        return Err((
            "missing_measurement_artifact",
            format!("rule '{}' measurement has no role", check.rule),
        ));
    };
    if role != check.role {
        return Err((
            "wrong_measurement_role",
            format!(
                "rule '{}' measured role '{}', expected '{}'",
                check.rule, role, check.role
            ),
        ));
    }
    let lod = entry.get("lod").cloned().unwrap_or(Value::Null);
    let expected_lod = check.lod.map(Value::from).unwrap_or(Value::Null);
    if lod != expected_lod {
        return Err((
            "wrong_measurement_lod",
            format!(
                "rule '{}' measured LOD {}, expected {}",
                check.rule, lod, expected_lod
            ),
        ));
    }
    let Some((expected_path, expected_sha, expected_bytes)) =
        expected_output_reference(binding, role)
    else {
        return Err((
            "missing_measurement_artifact",
            format!(
                "rule '{}' binding has no artifact for role '{}'",
                check.rule, role
            ),
        ));
    };
    if entry.get("path").and_then(Value::as_str) != Some(expected_path) {
        return Err((
            "wrong_measurement_artifact",
            format!(
                "rule '{}' measurement path {:?} does not match bound path '{}'",
                check.rule,
                entry.get("path"),
                expected_path
            ),
        ));
    }
    if entry.get("sha256").and_then(Value::as_str) != Some(expected_sha) {
        return Err((
            "wrong_measurement_artifact",
            format!(
                "rule '{}' measurement digest does not match bound artifact '{}'",
                check.rule, role
            ),
        ));
    }
    if entry.get("bytes").and_then(Value::as_u64) != Some(expected_bytes) {
        return Err((
            "wrong_measurement_artifact",
            format!(
                "rule '{}' measurement byte count does not match bound artifact '{}'",
                check.rule, role
            ),
        ));
    }
    let expected_parent = expected_parent_digest(binding, check, role);
    if let Some(expected_parent) = expected_parent {
        if entry.get("parent_sha256").and_then(Value::as_str) != Some(expected_parent) {
            return Err((
                "wrong_parent_digest",
                format!(
                    "rule '{}' measurement parent digest does not match bound parent for role '{}'",
                    check.rule, role
                ),
            ));
        }
    }
    let Some(transform) = entry.get("transform").and_then(Value::as_object) else {
        return Err((
            "missing_transform",
            format!(
                "rule '{}' measurement has no transform parameters",
                check.rule
            ),
        ));
    };
    if transform.get("kind").and_then(Value::as_str) != Some(check.transform_kind.as_str()) {
        return Err((
            "wrong_transform",
            format!(
                "rule '{}' transform kind {:?}, expected '{}'",
                check.rule,
                transform.get("kind"),
                check.transform_kind
            ),
        ));
    }
    if transform
        .get("runtime_version")
        .and_then(Value::as_str)
        .is_none_or(|version| version.trim().is_empty())
    {
        return Err((
            "wrong_transform",
            format!("rule '{}' transform has no runtime version", check.rule),
        ));
    }
    match role {
        "freeze" | "film" => {
            if transform.get("input_sha256").and_then(Value::as_str)
                != binding["freeze"]["input_sha256"].as_str()
                || transform.get("output_sha256").and_then(Value::as_str)
                    != binding["freeze"]["source_blend_sha256"].as_str()
            {
                return Err((
                    "wrong_transform",
                    format!(
                        "rule '{}' freeze transform digests do not bind input and output source",
                        check.rule
                    ),
                ));
            }
        }
        "glb" => {
            let report = transform.get("export_report");
            if report
                .and_then(|value| value.get("action"))
                .and_then(Value::as_str)
                != Some("export")
                || !report
                    .and_then(|value| value.get("parts"))
                    .is_some_and(Value::is_array)
            {
                return Err((
                    "wrong_transform",
                    format!(
                        "rule '{}' GLB transform has no valid export report",
                        check.rule
                    ),
                ));
            }
        }
        "lod" | "collision" => {
            validate_derived_transform(role, transform, binding)?;
        }
        "render" => {
            let render_output = binding["outputs"].get("render").ok_or_else(|| {
                (
                    "wrong_transform",
                    format!(
                        "rule '{}' render transform has no bound render output",
                        check.rule
                    ),
                )
            })?;
            validate_render_transform(transform, render_output)?;
        }
        "stl" => {
            let report = transform.get("export_report");
            let valid = report
                .and_then(|value| value.get("action"))
                .and_then(Value::as_str)
                == Some("export_stl")
                && report
                    .and_then(|value| value.get("units"))
                    .and_then(Value::as_str)
                    == Some("millimeters")
                && report
                    .and_then(|value| value.get("forward_axis"))
                    .and_then(Value::as_str)
                    == Some("Y")
                && report
                    .and_then(|value| value.get("up_axis"))
                    .and_then(Value::as_str)
                    == Some("Z")
                && report
                    .and_then(|value| value.get("global_scale"))
                    .and_then(Value::as_f64)
                    .is_some_and(|scale| scale.is_finite() && scale > 0.0)
                && report
                    .and_then(|value| value.get("mesh_objects"))
                    .and_then(Value::as_u64)
                    .is_some_and(|count| count > 0);
            if !valid {
                return Err((
                    "wrong_transform",
                    format!(
                        "rule '{}' STL transform has invalid units, axes or export report",
                        check.rule
                    ),
                ));
            }
        }
        _ => {}
    }
    let Some(mapping) = entry.get("part_mapping") else {
        return Err((
            "missing_part_mapping",
            format!("rule '{}' measurement has no part_mapping", check.rule),
        ));
    };
    validate_part_mapping(mapping, target_parts, role)
}

fn validate_measurement(
    record: &CheckRecord,
    check: &PlannedCheck,
    context: &CheckContext,
    plan: &CheckPlan,
) -> Result<(), (&'static str, String)> {
    let Some(evidence) = record.evidence.as_object() else {
        return Err((
            "insufficient_evidence",
            format!("rule '{}' evidence is not an object", record.rule),
        ));
    };
    let Some(binding) = evidence.get("binding") else {
        return Err((
            "unbound_evidence",
            format!("rule '{}' evidence has no binding", record.rule),
        ));
    };
    if binding != context.binding {
        return Err((
            "wrong_binding",
            format!(
                "rule '{}' evidence is bound to a different freeze or output package",
                record.rule
            ),
        ));
    }
    let Some(measurement) = evidence.get("measurement").and_then(Value::as_object) else {
        return Err((
            "missing_measurement_artifact",
            format!(
                "rule '{}' evidence has no measurement artifact",
                record.rule
            ),
        ));
    };
    if check.role == "package" {
        if measurement.get("role").and_then(Value::as_str) != Some("package") {
            return Err((
                "wrong_measurement_role",
                format!(
                    "rule '{}' measurement must identify the package role",
                    record.rule
                ),
            ));
        }
        let Some(artifacts) = measurement.get("artifacts").and_then(Value::as_array) else {
            return Err((
                "missing_measurement_artifact",
                format!(
                    "rule '{}' package measurement has no artifacts array",
                    record.rule
                ),
            ));
        };
        let mut expected_roles = vec!["freeze".to_string()];
        if let Some(outputs) = context.binding["outputs"].as_object() {
            expected_roles.extend(outputs.keys().cloned());
        }
        expected_roles.sort();
        let mut actual_roles = Vec::new();
        for artifact in artifacts {
            let Some(role) = artifact.get("role").and_then(Value::as_str) else {
                return Err((
                    "missing_measurement_artifact",
                    format!("rule '{}' package artifact has no role", record.rule),
                ));
            };
            let expected_lod = match role {
                "freeze" | "film" => None,
                other => context.binding["outputs"][other]["lod"]
                    .as_u64()
                    .map(|value| value as u32),
            };
            let role_check = PlannedCheck {
                role: role.to_string(),
                lod: expected_lod,
                parent_role: match role {
                    "freeze" | "film" => None,
                    "glb" | "stl" => Some("freeze".into()),
                    _ => Some("glb".into()),
                },
                transform_kind: match role {
                    "freeze" | "film" => "freeze_relocation".into(),
                    "glb" => "glb_export".into(),
                    "stl" => "stl_export".into(),
                    "lod" => "optimization_lod".into(),
                    "collision" => "optimization_collision".into(),
                    "render" => "render_from_reopened_glb".into(),
                    _ => "optimization".into(),
                },
                ..check.clone()
            };
            validate_measurement_entry(artifact, &role_check, context.binding, &plan.target_parts)?;
            actual_roles.push(role.to_string());
        }
        actual_roles.sort();
        if actual_roles != expected_roles {
            return Err((
                "missing_measurement_artifact",
                format!(
                    "rule '{}' package artifacts {:?} do not cover bound artifacts {:?}",
                    record.rule, actual_roles, expected_roles
                ),
            ));
        }
    } else {
        if measurement.get("role").and_then(Value::as_str) != Some(check.role.as_str()) {
            return Err((
                "wrong_measurement_role",
                format!(
                    "rule '{}' measurement role {:?} does not match planned role '{}'",
                    record.rule,
                    measurement.get("role"),
                    check.role
                ),
            ));
        }
        let measurement_lod = measurement.get("lod").cloned().unwrap_or(Value::Null);
        let expected_lod = check.lod.map(Value::from).unwrap_or(Value::Null);
        if measurement_lod != expected_lod {
            return Err((
                "wrong_measurement_lod",
                format!(
                    "rule '{}' measurement LOD {} does not match planned LOD {}",
                    record.rule, measurement_lod, expected_lod
                ),
            ));
        }
        let Some(artifact) = measurement.get("artifact") else {
            return Err((
                "missing_measurement_artifact",
                format!("rule '{}' measurement has no artifact", record.rule),
            ));
        };
        validate_measurement_entry(artifact, check, context.binding, &plan.target_parts)?;
        if integrated_derived_role(&check.role) {
            let Some(expected) = expected_derived_measurement(&check.role, context.binding) else {
                return Err((
                    "invalid_derived_binding",
                    format!(
                        "rule '{}' has no valid bound derived level count for role '{}'",
                        check.rule, check.role
                    ),
                ));
            };
            if record.measured != Some(json!(expected)) {
                return Err((
                    "wrong_derived_measurement",
                    format!(
                        "rule '{}' measured {:?} does not match bound derived '{}' count {}",
                        record.rule, record.measured, check.role, expected
                    ),
                ));
            }
        }
        if check.role == "render" {
            let bound = context.binding["outputs"].get("render").ok_or_else(|| {
                (
                    "invalid_render_binding",
                    format!("rule '{}' has no bound render output", check.rule),
                )
            })?;
            let png_count = bound["files"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|file| file["format"].as_str() == Some("PNG"))
                .count() as u64;
            if png_count != RENDER_PNG_COUNT || record.measured != Some(json!(png_count)) {
                return Err((
                    "invalid_render_measurement",
                    format!(
                        "rule '{}' measured {:?} does not match {} bound rendered PNGs",
                        record.rule, record.measured, RENDER_PNG_COUNT
                    ),
                ));
            }
            if evidence.get("all_checks_passed").and_then(Value::as_bool) != Some(true) {
                return Err((
                    "wrong_render_checks",
                    format!(
                        "rule '{}' does not bind all studio checks as passing",
                        check.rule
                    ),
                ));
            }
            for key in [
                "input_glb",
                "files",
                "render",
                "effective_camera",
                "target",
                "checks",
                "visibility",
                "material_comparison",
            ] {
                if evidence.get(key) != bound.get(key) {
                    return Err((
                        "wrong_render_evidence",
                        format!(
                            "rule '{}' evidence field '{key}' differs from the bound render output",
                            check.rule
                        ),
                    ));
                }
            }
            let studio = evidence.get("studio_evidence").and_then(Value::as_object);
            if studio.is_none_or(|studio| {
                studio.get("path") != bound.get("path")
                    || studio.get("sha256") != bound.get("sha256")
                    || studio.get("bytes") != bound.get("bytes")
            }) {
                return Err((
                    "wrong_render_evidence",
                    format!(
                        "rule '{}' studio evidence reference does not match the bound JSON file",
                        check.rule
                    ),
                ));
            }
        }
    }
    Ok(())
}

fn measurement_passes(check: &PlannedCheck, measured: &Value) -> bool {
    if measured.is_null() {
        return false;
    }
    match check.comparison {
        CheckComparison::Equal => measured == &check.threshold,
        CheckComparison::LessOrEqual => {
            let (Some(value), Some(limit)) = (measured.as_f64(), check.threshold.as_f64()) else {
                return false;
            };
            value.is_finite() && limit.is_finite() && value <= limit
        }
        CheckComparison::GreaterOrEqual => {
            let (Some(value), Some(limit)) = (measured.as_f64(), check.threshold.as_f64()) else {
                return false;
            };
            value.is_finite() && limit.is_finite() && value >= limit
        }
    }
}

pub fn evaluate_checks(
    records: &[CheckRecord],
    plan: &CheckPlan,
    context: &CheckContext,
) -> GateReport {
    let mut counts = CheckCounts {
        total: records.len(),
        pass: 0,
        fail: 0,
        skipped: 0,
        required: 0,
        advisory: 0,
        blocking: 0,
    };
    let mut blocking = Vec::new();
    let mut advisory = Vec::new();
    let mut plan_error = false;
    if let Err(message) = plan_valid(plan) {
        block(&mut blocking, "delivery.plan", "invalid_plan", message);
        plan_error = true;
    }
    if !binding_valid(context.binding) {
        block(
            &mut blocking,
            "delivery.binding",
            "invalid_binding",
            "internal check binding is missing policy version, profile, freeze digest or output digests"
                .into(),
        );
        plan_error = true;
    } else {
        if context.binding["policy_version"].as_str() != Some(plan.policy_version.as_str()) {
            block(
                &mut blocking,
                "delivery.plan",
                "wrong_policy_version",
                "binding policy version differs from the check plan".into(),
            );
            plan_error = true;
        }
        if context.binding["profile"].as_str() != Some(plan.profile.as_str()) {
            block(
                &mut blocking,
                "delivery.plan",
                "wrong_profile",
                "binding profile differs from the check plan".into(),
            );
            plan_error = true;
        }
        let binding_outputs_map = context.binding["outputs"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        for (role, output) in &binding_outputs_map {
            let Some((expected_format, expected_path, expected_units, expected_parent)) =
                output_spec(role)
            else {
                block(
                    &mut blocking,
                    "delivery.binding",
                    "unsupported_output_role",
                    format!(
                        "binding output role '{}' is not integrated in delivery",
                        role
                    ),
                );
                plan_error = true;
                continue;
            };
            if output.get("format").and_then(Value::as_str) != Some(expected_format) {
                block(
                    &mut blocking,
                    "delivery.binding",
                    "wrong_binding_format",
                    format!(
                        "binding output '{}' format {:?} does not match '{}'",
                        role,
                        output.get("format"),
                        expected_format
                    ),
                );
                plan_error = true;
            }
            if output.get("path").and_then(Value::as_str) != Some(expected_path) {
                block(
                    &mut blocking,
                    "delivery.binding",
                    "wrong_binding_path",
                    format!(
                        "binding output '{}' path {:?} does not match '{}'",
                        role,
                        output.get("path"),
                        expected_path
                    ),
                );
                plan_error = true;
            }
            let valid_lod = if role == "collision" || role == "render" {
                output.get("lod").is_some_and(Value::is_null)
            } else if role == "lod" {
                output.get("lod").and_then(Value::as_u64) == Some(1)
            } else {
                output
                    .get("lod")
                    .and_then(Value::as_u64)
                    .is_some_and(|lod| lod <= u32::MAX as u64)
            };
            if !valid_lod {
                block(
                    &mut blocking,
                    "delivery.binding",
                    "wrong_binding_lod",
                    format!(
                        "binding output '{}' has invalid LOD {:?}",
                        role,
                        output.get("lod")
                    ),
                );
                plan_error = true;
            }
            if output
                .get("bytes")
                .and_then(Value::as_u64)
                .is_none_or(|bytes| bytes == 0)
            {
                block(
                    &mut blocking,
                    "delivery.binding",
                    "invalid_binding",
                    format!("binding output '{}' has no positive byte count", role),
                );
                plan_error = true;
            }
            if let Some(units) = output.get("units") {
                if units.as_str() != Some(expected_units) {
                    block(
                        &mut blocking,
                        "delivery.binding",
                        "wrong_binding_units",
                        format!(
                            "binding output '{}' units {:?} do not match '{}'",
                            role, units, expected_units
                        ),
                    );
                    plan_error = true;
                }
            }
            if let Some(parent_role) = output.get("parent_role") {
                if parent_role.as_str() != Some(expected_parent) {
                    block(
                        &mut blocking,
                        "delivery.binding",
                        "wrong_binding_parent",
                        format!(
                            "binding output '{}' parent role {:?} does not match '{}'",
                            role, parent_role, expected_parent
                        ),
                    );
                    plan_error = true;
                }
            }
            if expected_parent == "freeze" {
                if let Some(parent_sha) = output.get("parent_sha256") {
                    let expected_sha = context.binding["freeze"]["source_blend_sha256"].as_str();
                    if parent_sha.as_str() != expected_sha {
                        block(
                            &mut blocking,
                            "delivery.binding",
                            "wrong_binding_parent",
                            format!(
                                "binding output '{}' parent digest does not match the frozen source",
                                role
                            ),
                        );
                        plan_error = true;
                    }
                }
            }
            if integrated_derived_role(role) {
                if let Err((status, message)) = validate_derived_output(
                    role,
                    output,
                    &binding_outputs_map,
                    &plan.target_parts,
                    context.binding,
                ) {
                    block(
                        &mut blocking,
                        "delivery.binding",
                        status,
                        format!("binding output '{role}': {message}"),
                    );
                    plan_error = true;
                }
            }
            if role == "render" {
                if let Some(glb_output) = binding_outputs_map.get("glb") {
                    if let Err((status, message)) =
                        validate_render_output(output, glb_output, &plan.target_parts)
                    {
                        block(
                            &mut blocking,
                            "delivery.binding",
                            status,
                            format!("binding output 'render': {message}"),
                        );
                        plan_error = true;
                    }
                } else {
                    block(
                        &mut blocking,
                        "delivery.binding",
                        "wrong_render_parent",
                        "binding output 'render' requires a bound glb parent".into(),
                    );
                    plan_error = true;
                }
            }
        }
        if let Some(part_ids) = context.binding.get("part_ids") {
            if part_ids != &json!(context.allowed_parts) {
                block(
                    &mut blocking,
                    "delivery.plan",
                    "plan_parts_mismatch",
                    "binding part_ids do not match allowed parts".into(),
                );
                plan_error = true;
            }
        }
        for check in &plan.checks {
            if let Some(output) = context.binding["outputs"].get(&check.role) {
                let bound_lod = output
                    .get("lod")
                    .and_then(Value::as_u64)
                    .and_then(|lod| u32::try_from(lod).ok());
                if check.lod != bound_lod {
                    block(
                        &mut blocking,
                        &check.rule,
                        "binding_lod_mismatch",
                        format!(
                            "rule '{}' planned LOD {:?} does not match bound '{}' LOD {:?}",
                            check.rule, check.lod, check.role, bound_lod
                        ),
                    );
                }
            }
        }
        let mut binding_outputs: Vec<String> = context.binding["outputs"]
            .as_object()
            .into_iter()
            .flat_map(|map| map.keys().cloned())
            .collect();
        binding_outputs.sort();
        let mut planned_outputs = plan.outputs.clone();
        planned_outputs.sort();
        if binding_outputs != planned_outputs {
            block(
                &mut blocking,
                "delivery.plan",
                "plan_outputs_mismatch",
                format!(
                    "binding outputs {:?} do not match planned outputs {:?}",
                    binding_outputs, planned_outputs
                ),
            );
            plan_error = true;
        }
        let mut allowed_sorted: Vec<String> = context.allowed_parts.to_vec();
        allowed_sorted.sort();
        if !sorted_unique(context.allowed_parts) || allowed_sorted != plan.target_parts {
            block(
                &mut blocking,
                "delivery.plan",
                "plan_parts_mismatch",
                format!(
                    "allowed parts {:?} do not match planned target parts {:?}",
                    context.allowed_parts, plan.target_parts
                ),
            );
            plan_error = true;
        }
        if let Some(binding) = context.binding["freeze"]["input_sha256"].as_str() {
            if binding.is_empty() {
                block(
                    &mut blocking,
                    "delivery.binding",
                    "invalid_binding",
                    "binding freeze input digest is empty".into(),
                );
                plan_error = true;
            }
        } else {
            block(
                &mut blocking,
                "delivery.binding",
                "invalid_binding",
                "binding freeze input digest is missing".into(),
            );
            plan_error = true;
        }
    }

    let planned_by_rule: BTreeMap<&str, &PlannedCheck> = plan
        .checks
        .iter()
        .map(|check| (check.rule.as_str(), check))
        .collect();
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();

    for record in records {
        match record.severity {
            Severity::Advisory => {
                counts.advisory += 1;
                match record.status {
                    CheckStatus::Pass => counts.pass += 1,
                    CheckStatus::Fail => counts.fail += 1,
                    CheckStatus::Skipped => counts.skipped += 1,
                }
                if record.status != CheckStatus::Pass {
                    advisory.push(BlockingCheck {
                        rule: record.rule.clone(),
                        severity: Severity::Advisory,
                        status: record.status.as_str().to_string(),
                        message: record.message.clone().unwrap_or_else(|| {
                            format!(
                                "advisory check '{}' is {}",
                                record.rule,
                                record.status.as_str()
                            )
                        }),
                    });
                }
                continue;
            }
            Severity::Required => counts.required += 1,
        }
        let Some(check) = planned_by_rule.get(record.rule.as_str()) else {
            block(
                &mut blocking,
                &record.rule,
                "unknown_rule",
                format!("required rule '{}' is not in the check plan", record.rule),
            );
            continue;
        };
        if let Some(previous) = seen.get(record.rule.as_str()) {
            block(
                &mut blocking,
                &record.rule,
                "duplicate_record",
                format!(
                    "required rule '{}' has multiple records (already covered {} time(s))",
                    record.rule, previous
                ),
            );
            counts.fail += 1;
            continue;
        }
        *seen.entry(record.rule.as_str()).or_insert(0) += 1;

        let mut mismatch = false;
        if record.stage != check.stage {
            mismatch = true;
            block(
                &mut blocking,
                &record.rule,
                "wrong_stage",
                format!(
                    "rule '{}' stage '{}' does not match planned stage '{}'",
                    record.rule, record.stage, check.stage
                ),
            );
        }
        if record.role.as_deref() != Some(check.role.as_str()) {
            mismatch = true;
            block(
                &mut blocking,
                &record.rule,
                "wrong_role",
                format!(
                    "rule '{}' role {:?} does not match planned role '{}'",
                    record.rule, record.role, check.role
                ),
            );
        }
        if record.lod != check.lod {
            mismatch = true;
            block(
                &mut blocking,
                &record.rule,
                "wrong_lod",
                format!(
                    "rule '{}' LOD {:?} does not match planned LOD {:?}",
                    record.rule, record.lod, check.lod
                ),
            );
        }
        if let Err((status, message)) = validate_part_scope(record, check) {
            mismatch = true;
            block(&mut blocking, &record.rule, status, message);
        }
        if record.unit.as_deref() != Some(check.unit.as_str()) {
            mismatch = true;
            block(
                &mut blocking,
                &record.rule,
                "wrong_unit",
                format!(
                    "rule '{}' unit {:?} does not match planned unit '{}'",
                    record.rule, record.unit, check.unit
                ),
            );
        }
        if record.threshold.as_ref() != Some(&check.threshold) {
            mismatch = true;
            block(
                &mut blocking,
                &record.rule,
                "wrong_threshold",
                format!(
                    "rule '{}' threshold {:?} does not match planned threshold {}",
                    record.rule, record.threshold, check.threshold
                ),
            );
        }
        if mismatch {
            counts.fail += 1;
            continue;
        }

        if record.status != CheckStatus::Pass {
            match record.status {
                CheckStatus::Skipped => counts.skipped += 1,
                _ => counts.fail += 1,
            }
            blocking.push(BlockingCheck {
                rule: record.rule.clone(),
                severity: Severity::Required,
                status: record.status.as_str().to_string(),
                message: record.message.clone().unwrap_or_else(|| {
                    format!(
                        "required check '{}' is {}",
                        record.rule,
                        record.status.as_str()
                    )
                }),
            });
            continue;
        }

        if let Err((status, message)) = validate_measurement(record, check, context, plan) {
            block(&mut blocking, &record.rule, status, message);
            counts.fail += 1;
            continue;
        }
        let Some(measured) = record.measured.as_ref() else {
            block(
                &mut blocking,
                &record.rule,
                "missing_measurement",
                format!("rule '{}' has no measured value", record.rule),
            );
            counts.fail += 1;
            continue;
        };
        if !measurement_passes(check, measured) {
            block(
                &mut blocking,
                &record.rule,
                "value_mismatch",
                format!(
                    "rule '{}' measured value {} does not satisfy planned threshold {} under {:?}",
                    record.rule, measured, check.threshold, check.comparison
                ),
            );
            counts.fail += 1;
            continue;
        }
        counts.pass += 1;
    }

    for check in &plan.checks {
        if !seen.contains_key(check.rule.as_str()) {
            block(
                &mut blocking,
                &check.rule,
                "missing",
                format!("required planned check '{}' is missing", check.rule),
            );
        }
    }

    let required_rules = if plan_error {
        Vec::new()
    } else {
        plan.checks.iter().map(|check| check.rule.clone()).collect()
    };
    counts.blocking = blocking.len();
    GateReport {
        passed: blocking.is_empty(),
        required_rules,
        counts,
        blocking,
        advisory,
    }
}

pub fn gate_json(
    records: &[CheckRecord],
    gate: &GateReport,
    binding: &Value,
    plan: &CheckPlan,
) -> Value {
    json!({
        "schema": CHECK_SCHEMA,
        "policy_version": POLICY_VERSION,
        "binding": binding,
        "plan": plan,
        "records": records,
        "gate": gate,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding_with_outputs(outputs: Value) -> Value {
        json!({
            "policy_version": POLICY_VERSION,
            "profile": "default",
            "freeze": {
                "manifest_path": "freeze/manifest.json",
                "manifest_sha256": "e".repeat(64),
                "manifest_bytes": 10,
                "source_path": "freeze/source.blend",
                "source_blend_sha256": "b".repeat(64),
                "source_blend_bytes": 20,
                "input_sha256": "a".repeat(64),
                "dependencies": [],
            },
            "outputs": outputs,
        })
    }

    fn binding() -> Value {
        binding_with_outputs(json!({
            "glb": {"format": "glb", "lod": 0, "path": "web/asset.glb", "sha256": "c".repeat(64), "bytes": 30},
            "stl": {"format": "stl", "lod": 0, "path": "print/asset.stl", "sha256": "d".repeat(64), "bytes": 40},
        }))
    }

    macro_rules! check {
        ($rule:expr, $stage:expr, $role:expr, $lod:expr, $scope:expr, $unit:expr, $threshold:expr, $comparison:expr, $parent:expr, $transform:expr $(,)?) => {
            PlannedCheck {
                rule: $rule.into(),
                stage: $stage.into(),
                role: $role.into(),
                lod: $lod,
                scope: $scope,
                unit: $unit.into(),
                threshold: $threshold,
                comparison: $comparison,
                parent_role: $parent.map(str::to_string),
                transform_kind: $transform.into(),
            }
        };
    }

    fn plan(checks: Vec<PlannedCheck>) -> CheckPlan {
        CheckPlan {
            schema: CHECK_PLAN_SCHEMA.into(),
            policy_version: POLICY_VERSION.into(),
            profile: "default".into(),
            outputs: vec!["glb".into(), "stl".into()],
            target_parts: vec!["A".into(), "B".into()],
            checks,
        }
    }

    fn context<'a>(binding: &'a Value, parts: &'a [String]) -> CheckContext<'a> {
        CheckContext {
            binding,
            allowed_parts: parts,
        }
    }

    fn triangle_plan() -> (CheckPlan, Value, Vec<String>) {
        let binding = binding();
        let parts = vec!["A".to_string(), "B".to_string()];
        let checks = vec![check!(
            "web.raw_triangles",
            "raw-glb",
            "glb",
            Some(0),
            CheckScope::Artifact,
            "triangles",
            json!(12),
            CheckComparison::Equal,
            Some("freeze"),
            "glb_export",
        )];
        (plan(checks), binding, parts)
    }

    fn make_valid_artifact(
        role: &str,
        lod: Option<u32>,
        binding: &Value,
        parts: &[String],
    ) -> Value {
        let (path, sha, bytes, parent) = match role {
            "freeze" | "film" => (
                binding["freeze"]["source_path"]
                    .as_str()
                    .unwrap()
                    .to_string(),
                binding["freeze"]["source_blend_sha256"]
                    .as_str()
                    .unwrap()
                    .to_string(),
                binding["freeze"]["source_blend_bytes"].as_u64().unwrap(),
                binding["freeze"]["input_sha256"]
                    .as_str()
                    .unwrap()
                    .to_string(),
            ),
            other => {
                let out = &binding["outputs"][other];
                let parent = if other == "glb" || other == "stl" {
                    binding["freeze"]["source_blend_sha256"].as_str().unwrap()
                } else {
                    binding["outputs"]["glb"]["sha256"].as_str().unwrap()
                };
                (
                    out["path"].as_str().unwrap().to_string(),
                    out["sha256"].as_str().unwrap().to_string(),
                    out["bytes"].as_u64().unwrap(),
                    parent.to_string(),
                )
            }
        };
        let transform = match role {
            "freeze" | "film" => json!({
                "kind": "freeze_relocation",
                "runtime_version": "ba test",
                "input_sha256": binding["freeze"]["input_sha256"],
                "output_sha256": binding["freeze"]["source_blend_sha256"],
            }),
            "glb" => json!({
                "kind": "glb_export",
                "runtime_version": "ba test",
                "export_report": {"action": "export", "parts": []},
            }),
            "stl" => json!({
                "kind": "stl_export",
                "runtime_version": "ba test",
                "export_report": {
                    "action": "export_stl",
                    "units": "millimeters",
                    "forward_axis": "Y",
                    "up_axis": "Z",
                    "global_scale": 1000.0,
                    "mesh_objects": 1,
                },
            }),
            _ => json!({
                "kind": "optimization",
                "runtime_version": "ba test",
            }),
        };
        json!({
            "role": role,
            "lod": lod,
            "path": path,
            "sha256": sha,
            "bytes": bytes,
            "parent_sha256": parent,
            "transform": transform,
            "part_mapping": parts.iter().map(|part| json!({
                "source_id": part,
                "output_id": if role == "stl" { Value::Null } else { json!(part) },
            })).collect::<Vec<_>>(),
        })
    }

    fn package_measurement(binding: &Value, parts: &[String]) -> Value {
        let mut artifacts = vec![make_valid_artifact("freeze", None, binding, parts)];
        let mut keys: Vec<String> = binding["outputs"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        keys.sort();
        for key in keys {
            let lod = binding["outputs"][&key]["lod"].as_u64().map(|v| v as u32);
            artifacts.push(make_valid_artifact(&key, lod, binding, parts));
        }
        json!({"role": "package", "lod": Value::Null, "artifacts": artifacts})
    }

    fn build_valid_record(
        planned: &PlannedCheck,
        measured: Value,
        binding: &Value,
        parts: &[String],
    ) -> CheckRecord {
        let measurement = if planned.role == "package" {
            package_measurement(binding, parts)
        } else {
            json!({
                "role": planned.role,
                "lod": planned.lod,
                "artifact": make_valid_artifact(&planned.role, planned.lod, binding, parts),
            })
        };
        let evidence = json!({
            "binding": binding,
            "part_scope": {"parts": parts, "complete": true},
            "measurement": measurement,
            "detail": "valid test evidence",
        });
        let mut record = CheckRecord::required(
            planned.stage.clone(),
            planned.rule.clone(),
            CheckMeasurement::new(measured, planned.unit.clone(), planned.threshold.clone()),
            evidence,
            true,
            "valid",
        );
        record.role = Some(planned.role.clone());
        record.lod = planned.lod;
        record.scope = Some(planned.scope.kind().to_string());
        if let CheckScope::Part { part } = &planned.scope {
            record.part = Some(part.clone());
        }
        record
    }

    #[test]
    fn counterexample_wrong_stage_unit_threshold_part_and_lod_is_rejected() {
        let binding = binding_with_outputs(json!({
            "glb": {"format": "glb", "lod": 0, "path": "web/asset.glb", "sha256": "c".repeat(64), "bytes": 30},
            "stl": {"format": "stl", "lod": 0, "path": "print/asset.stl", "sha256": "f".repeat(64), "bytes": 40},
        }));
        let parts = vec!["A".to_string(), "B".to_string()];
        let mut plan = plan(vec![check!(
            "web.raw_triangles",
            "raw-glb",
            "glb",
            Some(0),
            CheckScope::Artifact,
            "triangles",
            json!(12),
            CheckComparison::Equal,
            Some("freeze"),
            "glb_export",
        )]);
        plan.outputs = vec!["glb".into()];
        let ctx = context(&binding, &parts);
        let forged = CheckRecord {
            stage: "raw-stl".into(),
            rule: "web.raw_triangles".into(),
            role: Some("glb".into()),
            lod: Some(0),
            scope: Some("artifact".into()),
            part: Some("A".into()),
            location: None,
            measured: Some(json!(999)),
            unit: Some("mm".into()),
            threshold: Some(json!(10)),
            evidence: json!({
                "binding": binding,
                "part_scope": {"parts": parts, "complete": true},
                "measurement": {
                    "role": "glb",
                    "lod": 0,
                    "artifact": make_valid_artifact("glb", Some(0), &binding, &parts),
                },
                "detail": "forged",
            }),
            status: CheckStatus::Pass,
            severity: Severity::Required,
            message: None,
        };
        let gate = evaluate_checks(&[forged], &plan, &ctx);
        assert!(!gate.passed);
        let statuses: BTreeSet<&str> = gate
            .blocking
            .iter()
            .map(|item| item.status.as_str())
            .collect();
        assert!(statuses.contains("plan_outputs_mismatch"));
        assert!(statuses.contains("wrong_stage"));
        assert!(statuses.contains("wrong_part"));
        assert!(statuses.contains("wrong_unit"));
        assert!(statuses.contains("wrong_threshold"));
    }

    #[test]
    fn wrong_unit_and_threshold_are_rejected_and_valid_record_passes() {
        let (plan, binding, parts) = triangle_plan();
        let ctx = context(&binding, &parts);
        let planned = plan.planned("web.raw_triangles").unwrap();
        let mut broken = build_valid_record(planned, json!(999), &binding, &parts);
        broken.unit = Some("mm".into());
        broken.threshold = Some(json!(10));
        let gate = evaluate_checks(&[broken], &plan, &ctx);
        assert!(!gate.passed);
        assert!(gate.blocking.iter().any(|b| b.status == "wrong_unit"));

        let mut broken_threshold = build_valid_record(planned, json!(12), &binding, &parts);
        broken_threshold.threshold = Some(json!(999));
        let gate = evaluate_checks(&[broken_threshold], &plan, &ctx);
        assert!(!gate.passed);
        assert!(gate.blocking.iter().any(|b| b.status == "wrong_threshold"));

        let valid = build_valid_record(planned, json!(12), &binding, &parts);
        let gate = evaluate_checks(&[valid], &plan, &ctx);
        assert!(gate.passed, "{:?}", gate.blocking);
    }

    #[test]
    fn measured_value_is_rechecked_against_plan_comparator() {
        let binding = binding();
        let parts = vec!["A".to_string(), "B".to_string()];
        let plan = plan(vec![check!(
            "freeze.dependencies_complete",
            "freeze",
            "freeze",
            None,
            CheckScope::Source,
            "files",
            json!(1),
            CheckComparison::Equal,
            None,
            "freeze_relocation",
        )]);
        let ctx = context(&binding, &parts);
        let planned = plan.planned("freeze.dependencies_complete").unwrap();
        let mut forged = build_valid_record(planned, json!(2), &binding, &parts);
        forged.status = CheckStatus::Pass;
        let gate = evaluate_checks(&[forged], &plan, &ctx);
        assert!(!gate.passed);
        assert!(gate.blocking.iter().any(|b| b.status == "value_mismatch"));

        let mut altered = build_valid_record(planned, json!(1), &binding, &parts);
        altered.evidence["measurement"]["artifact"]["transform"]["output_sha256"] =
            json!("0".repeat(64));
        let gate = evaluate_checks(&[altered], &plan, &ctx);
        assert!(gate.blocking.iter().any(|b| b.status == "wrong_transform"));
    }

    #[test]
    fn duplicate_missing_unknown_cross_role_and_lod_block() {
        let (plan, binding, parts) = triangle_plan();
        let ctx = context(&binding, &parts);
        let planned = plan.planned("web.raw_triangles").unwrap();
        let valid = build_valid_record(planned, json!(12), &binding, &parts);
        let gate = evaluate_checks(&[valid.clone(), valid], &plan, &ctx);
        assert!(!gate.passed);
        assert!(gate.blocking.iter().any(|b| b.status == "duplicate_record"));

        let gate = evaluate_checks(&[], &plan, &ctx);
        assert!(!gate.passed);
        assert!(gate.blocking.iter().any(|b| b.status == "missing"));

        let mut unknown = build_valid_record(planned, json!(12), &binding, &parts);
        unknown.rule = "other.rule".into();
        let gate = evaluate_checks(&[unknown], &plan, &ctx);
        assert!(gate.blocking.iter().any(|b| b.status == "unknown_rule"));

        let mut wrong_role = build_valid_record(planned, json!(12), &binding, &parts);
        wrong_role.role = Some("stl".into());
        let gate = evaluate_checks(&[wrong_role], &plan, &ctx);
        assert!(gate.blocking.iter().any(|b| b.status == "wrong_role"));

        let mut wrong_lod = build_valid_record(planned, json!(12), &binding, &parts);
        wrong_lod.lod = Some(1);
        let gate = evaluate_checks(&[wrong_lod], &plan, &ctx);
        assert!(gate.blocking.iter().any(|b| b.status == "wrong_lod"));
    }

    #[test]
    fn missing_or_wrong_measurement_artifact_parent_transform_mapping_block() {
        let (plan, binding, parts) = triangle_plan();
        let ctx = context(&binding, &parts);
        let planned = plan.planned("web.raw_triangles").unwrap();
        let base = build_valid_record(planned, json!(12), &binding, &parts);

        let mut missing = base.clone();
        missing.evidence["measurement"] = Value::Null;
        let gate = evaluate_checks(&[missing], &plan, &ctx);
        assert!(gate
            .blocking
            .iter()
            .any(|b| b.status == "missing_measurement_artifact"));

        let mut wrong_digest = base.clone();
        wrong_digest.evidence["measurement"]["artifact"]["sha256"] = json!("0".repeat(64));
        let gate = evaluate_checks(&[wrong_digest], &plan, &ctx);
        assert!(gate
            .blocking
            .iter()
            .any(|b| b.status == "wrong_measurement_artifact"));

        let mut wrong_parent = base.clone();
        wrong_parent.evidence["measurement"]["artifact"]["parent_sha256"] = json!("1".repeat(64));
        let gate = evaluate_checks(&[wrong_parent], &plan, &ctx);
        assert!(gate
            .blocking
            .iter()
            .any(|b| b.status == "wrong_parent_digest"));

        let mut wrong_transform = base.clone();
        wrong_transform.evidence["measurement"]["artifact"]["transform"]["kind"] = json!("fake");
        let gate = evaluate_checks(&[wrong_transform], &plan, &ctx);
        assert!(gate.blocking.iter().any(|b| b.status == "wrong_transform"));

        let mut wrong_export = base.clone();
        wrong_export.evidence["measurement"]["artifact"]["transform"]["export_report"]["action"] =
            json!("preview");
        let gate = evaluate_checks(&[wrong_export], &plan, &ctx);
        assert!(gate.blocking.iter().any(|b| b.status == "wrong_transform"));

        let mut short_mapping = base;
        short_mapping.evidence["measurement"]["artifact"]["part_mapping"] =
            json!([{"source_id": "A", "output_id": "A"}]);
        let gate = evaluate_checks(&[short_mapping], &plan, &ctx);
        assert!(gate
            .blocking
            .iter()
            .any(|b| b.status == "incomplete_part_mapping"));
    }

    #[test]
    fn binding_lod_format_path_and_parent_must_match_plan() {
        let (plan, binding, parts) = triangle_plan();
        let planned = plan.planned("web.raw_triangles").unwrap();
        let valid = build_valid_record(planned, json!(12), &binding, &parts);
        assert!(evaluate_checks(&[valid], &plan, &context(&binding, &parts)).passed);

        let mut wrong_lod = binding.clone();
        wrong_lod["outputs"]["glb"]["lod"] = json!(7);
        let record = build_valid_record(planned, json!(12), &wrong_lod, &parts);
        let gate = evaluate_checks(&[record], &plan, &context(&wrong_lod, &parts));
        assert!(!gate.passed);
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "binding_lod_mismatch"));

        let mut wrong_format = binding.clone();
        wrong_format["outputs"]["glb"]["format"] = json!("png");
        let record = build_valid_record(planned, json!(12), &wrong_format, &parts);
        let gate = evaluate_checks(&[record], &plan, &context(&wrong_format, &parts));
        assert!(!gate.passed);
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "wrong_binding_format"));

        let mut wrong_path = binding.clone();
        wrong_path["outputs"]["glb"]["path"] = json!("web/other.glb");
        let record = build_valid_record(planned, json!(12), &wrong_path, &parts);
        let gate = evaluate_checks(&[record], &plan, &context(&wrong_path, &parts));
        assert!(!gate.passed);
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "wrong_binding_path"));

        let mut wrong_parent = binding;
        wrong_parent["outputs"]["glb"]["parent_role"] = json!("stl");
        let record = build_valid_record(planned, json!(12), &wrong_parent, &parts);
        let gate = evaluate_checks(&[record], &plan, &context(&wrong_parent, &parts));
        assert!(!gate.passed);
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "wrong_binding_parent"));
    }

    fn product_render_output(glb_sha: &str, glb_bytes: u64, glb_triangles: u64) -> Value {
        let sha = |digit: char| digit.to_string().repeat(64);
        let unit = 1.0 / 3.0_f64.sqrt();
        let glb_sha = glb_sha.to_string();
        let evidence_sha = sha('6');
        let material_a_sha = sha('4');
        let material_b_sha = sha('5');
        let lock_sha = sha('9');
        let mut files = vec![
            json!({"role": "primary", "path": "renders/product-closeup.png", "sha256": sha('1'), "bytes": 1001, "format": "PNG", "width": 1024, "height": 1024}),
            json!({"role": "target_mask", "path": "renders/product-closeup-mask.png", "sha256": sha('2'), "bytes": 1002, "format": "PNG", "width": 1024, "height": 1024}),
            json!({"role": "target_only_mask", "path": "renders/product-closeup-target-only-mask.png", "sha256": sha('2'), "bytes": 1002, "format": "PNG", "width": 1024, "height": 1024}),
            json!({"role": "no_target_reference", "path": "renders/product-closeup-no-target.png", "sha256": sha('3'), "bytes": 1003, "format": "PNG", "width": 1024, "height": 1024}),
            json!({"role": "material_a", "path": "renders/material-a.png", "sha256": material_a_sha, "bytes": 1004, "format": "PNG", "width": 1024, "height": 1024}),
            json!({"role": "material_b", "path": "renders/material-b.png", "sha256": material_b_sha, "bytes": 1005, "format": "PNG", "width": 1024, "height": 1024}),
            json!({"role": "material_control", "path": "renders/material-control.png", "sha256": material_a_sha, "bytes": 1004, "format": "PNG", "width": 1024, "height": 1024}),
        ];
        files.push(json!({"role": "evidence", "path": "renders/product-closeup.json", "sha256": evidence_sha, "bytes": 38_946, "format": "JSON"}));
        let inv_sqrt2 = std::f64::consts::FRAC_1_SQRT_2;
        let inv_sqrt6 = 1.0 / 6.0_f64.sqrt();
        let camera_location = [0.2 * unit, -0.2 * unit, 0.2 * unit];
        let camera_matrix = [
            inv_sqrt2,
            -inv_sqrt6,
            unit,
            camera_location[0],
            inv_sqrt2,
            inv_sqrt6,
            -unit,
            camera_location[1],
            0.0,
            2.0 * inv_sqrt6,
            unit,
            camera_location[2],
            0.0,
            0.0,
            0.0,
            1.0,
        ];
        let camera = json!({
            "name": "BK_Studio_Camera",
            "type": "PERSP",
            "view": "isometric",
            "direction_source": [1.0, -1.0, 1.0],
            "direction_normalized": [unit, -unit, unit],
            "view_direction": [unit, -unit, unit],
            "lens_mm": 50.0,
            "sensor_width_mm": 36.0,
            "sensor_fit": "HORIZONTAL",
            "shift_x": 0.0,
            "shift_y": 0.0,
            "margin_factor": 1.35,
            "target_m": [0.0, 0.0, 0.0],
            "location_m": camera_location,
            "rotation_euler": [(2.0_f64).sqrt().atan2(1.0), 0.0, std::f64::consts::FRAC_PI_4],
            "matrix_world": camera_matrix,
            "distance_m": 0.2,
            "frame_width_m": 0.144,
            "pixels_per_meter": 1024.0 / 0.144,
            "clip_start_m": 0.001,
            "clip_end_m": 1020.0,
            "locked_sha256": lock_sha,
        });
        let slots = json!({"data_materials": ["ShellPaint"], "data_name": "ShellMesh", "slot_count": 1, "slots": [{"index": 0, "link": "DATA", "material": "ShellPaint"}]});
        let checks = json!({
            "studio": {
                "input_digest_bound": true, "fresh_glb_reopen": true, "raw_glb_contract_verified": true,
                "backface_culling_faithful": true, "locked_camera_and_rig": true,
                "locked_params_identical_across_variants": true, "renders_non_empty": true,
                "target_visible": true, "target_visible_fraction": true, "target_contribution": true,
                "control_matches_material": true, "materials_differ": true,
                "target_and_scene_opaque": true, "material_change_on_target": true,
                "material_change_half_mask": true, "material_change_localized_to_target": true,
                "source_unchanged": true, "scene_restored": true, "outputs_fresh": true
            },
            "target_visibility": {
                "mask_valid": true, "mask_not_clipped": true, "mask_centered": true,
                "target_only_mask_valid": true, "target_only_mask_not_clipped": true,
                "target_only_mask_centered": true, "visible_ratio_met": true,
                "target_contribution_met": true, "primary_region_has_content": true
            },
            "material": {
                "params_identical_except_material": true, "same_material_control_identical": true,
                "same_material_control_sha256_equal": true, "material_a_vs_b_differs": true,
                "inside_target_mask_half_met": true, "inside_target_mask_significant_met": true,
                "material_change_localized_to_target": true, "non_empty_primary": true,
                "non_empty_target_mask": true, "non_empty_target_only_mask": true,
                "non_empty_material_a": true, "non_empty_material_b": true, "non_empty_material_control": true
            },
            "isolation": {
                "fresh_isolated_runtime": true, "fresh_session": true, "session_closed": true,
                "source_glb_read_only": true, "source_glb_unchanged": true, "scene_restored": true,
                "inspection_unchanged": true, "scene_fingerprint_unchanged": true, "outputs_fresh": true,
                "cleanup_target_materials_restored": true, "cleanup_source_lights_restored": true,
                "cleanup_scene_camera_world_restored": true, "cleanup_render_settings_restored": true,
                "cleanup_backface_culling_restored": true, "cleanup_helpers_removed": true,
                "cleanup_object_count_preserved": true
            },
            "locked": {
                "identical_across_variants": true, "mask_camera_render_and_color_equal": true,
                "target_only_mask_and_no_target_locks_verified": true, "view_is_isometric": true,
                "resolution_fixed_1024": true, "samples_fixed_16": true,
                "seed_fixed_20261219": true, "target_unique_visible_mesh": true
            },
            "culling": {
                "raw_glb_contract_verified": true, "backface_culling_faithful": true,
                "importer_slot_mapping_verified": true, "primary_a_b_control_and_masks_consistent": true
            },
            "opacity": {"policy_opaque_only": true, "target_opaque": true, "scene_visible_opaque": true},
        });
        let margins = json!({"left": 100, "top": 100, "right": 824, "bottom": 824});
        let visibility = json!({
            "visible": true, "decoded": true,
            "mask_pixels": 1000, "visible_pixels": 1000, "target_only_pixels": 1200,
            "visible_ratio": 1000.0 / 1200.0, "occlusion_ratio": 1.0 - 1000.0 / 1200.0,
            "minimum_visible_ratio": 0.5,
            "coverage_ratio": 1000.0 / 1_048_576.0,
            "target_only_coverage_ratio": 1200.0 / 1_048_576.0,
            "bbox_px": [100, 100, 200, 200], "target_only_bbox_px": [100, 100, 200, 200],
            "margins_px": margins, "target_only_margins_px": margins,
            "centroid_px": [150.0, 150.0], "target_only_centroid_px": [150.0, 150.0],
            "clipped": false, "centered": true, "target_only_clipped": false, "target_only_centered": true,
            "contribution": {
                "mask_pixels": 1000, "changed_pixels": 1000, "significant_pixels": 900,
                "significant_fraction": 0.9, "max_channel_delta": 100, "mean_channel_delta": 40.0,
                "minimum_significant_pixels": 250,
                "thresholds": {"foreground_channel_delta": 8, "significant_fraction": 0.5}
            },
            "primary_region": {
                "pixels": 1000, "differs_from_background_fraction": 0.9,
                "distinct_colors": 5, "mean_rgb": [1.0, 2.0, 3.0]
            }
        });
        let material = json!({
            "material_a_sha256": material_a_sha,
            "material_b_sha256": material_b_sha,
            "material_control_sha256": material_a_sha,
            "controlled_material_sha256": {"a": sha('7'), "b": sha('8')},
            "same_material_control_changed_pixels": 0,
            "material_a_vs_b_inside_changed": 600,
            "material_a_vs_b_inside_significant": 300,
            "material_a_vs_b_mean_channel_delta": 20.0,
            "material_a_vs_b_region_color_distance": 30.0,
            "material_a_vs_b_region_mean_rgb": {"a": [0.0, 0.0, 0.0], "b": [30.0, 0.0, 0.0]},
            "material_a_vs_b_outside_dilated_changed": 0,
            "material_a_vs_b_changed_pixels": 700,
            "material_a_vs_b_thresholds": {
                "inside_target_mask_changed_fraction": 0.5,
                "inside_target_mask_significant_pixels": 250,
                "global_significant_pixels": 250,
                "mean_channel_delta": 2.0,
                "region_color_distance": 20.0
            },
            "single_visible_mesh": true, "localized_to_target": true
        });
        let render = json!({
            "schema": "bk.studio/1",
            "method": "controlled_cycles_cpu_studio_capture",
            "resolution": 1024,
            "resolution_xy": [1024, 1024],
            "samples": 16,
            "seed": 20261219,
            "engine": "CYCLES",
            "device": "CPU",
            "exposure": 0.0,
            "color_management": {
                "display_device": "sRGB", "view_transform": "Standard", "look": "None",
                "exposure": 0.0, "gamma": 1.0, "use_curve_mapping": false
            },
            "lights": [
                {"name": "BK_Studio_Key", "type": "SUN", "energy": 1.5, "angle": 0.05, "color": [1.0, 1.0, 1.0], "direction_from_target": [0.0, 0.0, 1.0], "hide_render": false},
                {"name": "BK_Studio_Fill", "type": "SUN", "energy": 0.55, "angle": 0.10, "color": [1.0, 1.0, 1.0], "direction_from_target": [0.0, 1.0, 0.0], "hide_render": false},
                {"name": "BK_Studio_Rim", "type": "SUN", "energy": 0.9, "angle": 0.04, "color": [1.0, 1.0, 1.0], "direction_from_target": [1.0, 0.0, 0.0], "hide_render": false}
            ],
            "world": {"name": "BK_Studio_World", "strength": 1.0, "color": [0.13, 0.145, 0.17]},
            "scene_unit_scale_length": 1.0,
            "runtime_version": "ba 0.7.5 (9664773 2026-12-18)",
            "expected_version": "0.7.5",
            "locked_schema": "bk.studio.locked/1",
            "locked_sha256": lock_sha,
        });
        let radius = 0.5 * (0.04_f64 * 0.04 + 0.06 * 0.06 + 0.08 * 0.08).sqrt();
        let target = json!({
            "id": "shell", "name": "Shell", "type": "MESH", "selection": "single_visible_mesh",
            "opaque": true, "opacity_policy": "opaque_only",
            "bounds_m": {"min": [-0.02, -0.03, -0.04], "max": [0.02, 0.03, 0.04]},
            "dimensions_m": [0.04, 0.06, 0.08], "center_m": [0.0, 0.0, 0.0], "radius_m": radius,
            "vertices": 24, "triangles": glb_triangles,
            "material_slots": slots, "material_slots_restored": slots,
            "used_materials": [{
                "name": "ShellPaint", "opaque": true, "material_index": 0,
                "raw_material_index": 0, "raw_material_name": "ShellPaint",
                "double_sided": true, "default_surface": false
            }]
        });
        json!({
            "format": "studio_render",
            "lod": Value::Null,
            "path": "renders/product-closeup.json",
            "sha256": evidence_sha,
            "bytes": 38_946,
            "parent_role": "glb",
            "parent_sha256": glb_sha,
            "input_glb": {"role": "glb", "path": "web/asset.glb", "sha256": glb_sha, "bytes": glb_bytes, "triangles": glb_triangles},
            "files": files,
            "files_sha256": super::super::sha256::hash_bytes(
                serde_json::to_string(&json!(files)).unwrap().as_bytes()
            ),
            "render": render,
            "effective_camera": camera,
            "target": target,
            "checks": checks,
            "visibility": visibility,
            "material_comparison": material,
        })
    }

    fn product_binding() -> (Value, Vec<String>) {
        let glb_sha = "c".repeat(64);
        let mut binding = binding_with_outputs(json!({
            "glb": {
                "format": "glb", "lod": 0, "path": "web/asset.glb",
                "sha256": glb_sha, "bytes": 2896, "units": "meters",
                "parent_role": "freeze", "parent_sha256": "b".repeat(64),
                "raw_triangles": 12
            },
            "render": product_render_output(&glb_sha, 2896, 12),
        }));
        binding["profile"] = json!("product");
        binding["part_ids"] = json!(["shell"]);
        (binding, vec!["shell".to_string()])
    }

    fn product_plan(parts: &[String]) -> CheckPlan {
        CheckPlan {
            schema: CHECK_PLAN_SCHEMA.into(),
            policy_version: POLICY_VERSION.into(),
            profile: "product".into(),
            outputs: vec!["glb".into(), "render".into()],
            target_parts: parts.to_vec(),
            checks: vec![check!(
                "product.fixed_closeup",
                "product",
                "render",
                None,
                CheckScope::Artifact,
                "renders",
                json!(7),
                CheckComparison::GreaterOrEqual,
                Some("glb"),
                "render_from_reopened_glb",
            )],
        }
    }

    fn product_record(binding: &Value, parts: &[String]) -> CheckRecord {
        let render = &binding["outputs"]["render"];
        let artifact = json!({
            "role": "render",
            "lod": Value::Null,
            "path": render["path"],
            "sha256": render["sha256"],
            "bytes": render["bytes"],
            "parent_sha256": render["parent_sha256"],
            "transform": super::super::render::render_transform(render),
            "part_mapping": parts.iter().map(|part| json!({"source_id": part, "output_id": part})).collect::<Vec<_>>(),
        });
        let evidence = json!({
            "binding": binding,
            "measurement": {"role": "render", "lod": Value::Null, "artifact": artifact},
            "all_checks_passed": true,
            "input_glb": render["input_glb"],
            "files": render["files"],
            "render": render["render"],
            "effective_camera": render["effective_camera"],
            "target": render["target"],
            "checks": render["checks"],
            "visibility": render["visibility"],
            "material_comparison": render["material_comparison"],
            "studio_evidence": {
                "path": render["path"],
                "sha256": render["sha256"],
                "bytes": render["bytes"],
            },
        });
        let mut record = CheckRecord::required(
            "product",
            "product.fixed_closeup",
            CheckMeasurement::new(json!(7), "renders", json!(7)),
            evidence,
            true,
            "fixed close-up",
        );
        record.role = Some("render".into());
        record.scope = Some("artifact".into());
        record
    }

    fn product_gate(binding: &Value, parts: &[String]) -> GateReport {
        let plan = product_plan(parts);
        let record = product_record(binding, parts);
        evaluate_checks(&[record], &plan, &context(binding, parts))
    }

    fn assert_product_gate_rejects(binding: &Value, parts: &[String], status: &str) {
        let gate = product_gate(binding, parts);
        assert!(!gate.passed, "expected product rejection with {status}");
        assert!(
            gate.blocking.iter().any(|item| item.status == status),
            "expected blocking status '{status}', got {:?}",
            gate.blocking
        );
    }

    #[test]
    fn product_render_binding_binds_files_camera_checks_and_rejects_tamper() {
        let (binding, parts) = product_binding();
        assert!(plan_valid(&product_plan(&parts)).is_ok());
        let gate = product_gate(&binding, &parts);
        assert!(
            gate.passed,
            "valid product render binding blocked: {:?}",
            gate.blocking
        );
        assert_eq!(gate.counts.pass, 1);

        let mut wrong_path = binding.clone();
        wrong_path["outputs"]["render"]["path"] = json!("renders/other.json");
        assert_product_gate_rejects(&wrong_path, &parts, "wrong_binding_path");

        let mut wrong_format = binding.clone();
        wrong_format["outputs"]["render"]["format"] = json!("glb");
        assert_product_gate_rejects(&wrong_format, &parts, "wrong_binding_format");

        let mut wrong_parent = binding.clone();
        wrong_parent["outputs"]["render"]["parent_sha256"] = json!("f".repeat(64));
        assert_product_gate_rejects(&wrong_parent, &parts, "wrong_render_parent");

        for mutate in [
            |binding: &mut Value| {
                binding["outputs"]["render"]["files"][0]["sha256"] = json!("f".repeat(64));
            },
            |binding: &mut Value| {
                binding["outputs"]["render"]["files"][1]["path"] =
                    json!("renders/product-closeup.png");
            },
            |binding: &mut Value| {
                binding["outputs"]["render"]["files"]
                    .as_array_mut()
                    .unwrap()
                    .pop();
            },
            |binding: &mut Value| {
                binding["outputs"]["render"]["effective_camera"]["view_direction"] =
                    json!([0.0, 0.0, 1.0]);
            },
            |binding: &mut Value| {
                for index in [0usize, 1, 2, 4, 5, 6, 8, 9, 10] {
                    binding["outputs"]["render"]["effective_camera"]["matrix_world"][index] =
                        json!(0.0);
                }
            },
            |binding: &mut Value| {
                let matrix = binding["outputs"]["render"]["effective_camera"]["matrix_world"]
                    .as_array_mut()
                    .unwrap();
                let angle = 0.4_f64;
                let (sin, cos) = angle.sin_cos();
                for row in 0..3 {
                    let right = matrix[row * 4].as_f64().unwrap();
                    let up = matrix[row * 4 + 1].as_f64().unwrap();
                    matrix[row * 4] = json!(cos * right + sin * up);
                    matrix[row * 4 + 1] = json!(-sin * right + cos * up);
                }
            },
            |binding: &mut Value| {
                let slots = json!({
                    "data_materials": ["ShellPaint", "GhostPaint"],
                    "data_name": "ShellMesh",
                    "slot_count": 2,
                    "slots": [
                        {"index": 0, "link": "DATA", "material": "ShellPaint"},
                        {"index": 1, "link": "DATA", "material": "GhostPaint"}
                    ]
                });
                binding["outputs"]["render"]["target"]["material_slots"] = slots.clone();
                binding["outputs"]["render"]["target"]["material_slots_restored"] = slots;
            },
            |binding: &mut Value| {
                binding["outputs"]["render"]["effective_camera"]["direction_source"] =
                    json!([-1.0, 1.0, 1.0]);
            },
            |binding: &mut Value| {
                binding["outputs"]["render"]["effective_camera"]["locked_sha256"] =
                    json!("f".repeat(64));
            },
            |binding: &mut Value| {
                binding["outputs"]["render"]["render"]["resolution"] = json!(512);
            },
            |binding: &mut Value| {
                binding["outputs"]["render"]["render"]["samples"] = json!(8);
            },
            |binding: &mut Value| {
                binding["outputs"]["render"]["render"]["seed"] = json!(7);
            },
            |binding: &mut Value| {
                binding["outputs"]["render"]["checks"]["studio"]["target_visible"] = json!(false);
            },
            |binding: &mut Value| {
                binding["outputs"]["render"]["checks"]["studio"]["forged"] = json!(true);
            },
            |binding: &mut Value| {
                binding["outputs"]["render"]["checks"]["target_visibility"]["visible_ratio_met"] =
                    json!(false);
            },
            |binding: &mut Value| {
                binding["outputs"]["render"]
                    .as_object_mut()
                    .unwrap()
                    .remove("checks");
            },
            |binding: &mut Value| {
                binding["outputs"]["render"]["visibility"]["visible_ratio"] = json!(0.4);
                binding["outputs"]["render"]["visibility"]["occlusion_ratio"] = json!(0.6);
            },
            |binding: &mut Value| {
                binding["outputs"]["render"]["visibility"]["visible_ratio"] = json!(0.9);
            },
            |binding: &mut Value| {
                binding["outputs"]["render"]["material_comparison"]
                    ["material_a_vs_b_region_color_distance"] = json!(10.0);
            },
            |binding: &mut Value| {
                binding["outputs"]["render"]["material_comparison"]["material_b_sha256"] = binding
                    ["outputs"]["render"]["material_comparison"]["material_a_sha256"]
                    .clone();
            },
            |binding: &mut Value| {
                binding["outputs"]["render"]["target"]["id"] = json!("other");
            },
            |binding: &mut Value| {
                binding["outputs"]["render"]["target"]["selection"] = json!("guessed");
            },
        ] {
            let mut mutated = binding.clone();
            mutate(&mut mutated);
            let gate = product_gate(&mutated, &parts);
            assert!(
                !gate.passed,
                "tampered product binding unexpectedly passed: {:?}",
                mutated["outputs"]["render"]
            );
        }

        let mut zeroed_camera = binding.clone();
        for index in [0usize, 1, 2, 4, 5, 6, 8, 9, 10] {
            zeroed_camera["outputs"]["render"]["effective_camera"]["matrix_world"][index] =
                json!(0.0);
        }
        assert_product_gate_rejects(&zeroed_camera, &parts, "invalid_render_camera");

        let mut wrong_roll_camera = binding.clone();
        {
            let matrix = wrong_roll_camera["outputs"]["render"]["effective_camera"]["matrix_world"]
                .as_array_mut()
                .unwrap();
            let angle = 0.4_f64;
            let (sin, cos) = angle.sin_cos();
            for row in 0..3 {
                let right = matrix[row * 4].as_f64().unwrap();
                let up = matrix[row * 4 + 1].as_f64().unwrap();
                matrix[row * 4] = json!(cos * right + sin * up);
                matrix[row * 4 + 1] = json!(-sin * right + cos * up);
            }
        }
        assert_product_gate_rejects(&wrong_roll_camera, &parts, "invalid_render_camera");

        let mut unreferenced_slot = binding.clone();
        let two_slots = json!({
            "data_materials": ["ShellPaint", "GhostPaint"],
            "data_name": "ShellMesh",
            "slot_count": 2,
            "slots": [
                {"index": 0, "link": "DATA", "material": "ShellPaint"},
                {"index": 1, "link": "DATA", "material": "GhostPaint"}
            ]
        });
        unreferenced_slot["outputs"]["render"]["target"]["material_slots"] = two_slots.clone();
        unreferenced_slot["outputs"]["render"]["target"]["material_slots_restored"] = two_slots;
        assert_product_gate_rejects(&unreferenced_slot, &parts, "invalid_render_target");

        let mut wrong_measurement = product_record(&binding, &parts);
        wrong_measurement.measured = Some(json!(6));
        let gate = evaluate_checks(
            &[wrong_measurement],
            &product_plan(&parts),
            &context(&binding, &parts),
        );
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "invalid_render_measurement"));

        let mut forged_evidence = product_record(&binding, &parts);
        forged_evidence.evidence["effective_camera"]["view"] = json!("front");
        let gate = evaluate_checks(
            &[forged_evidence],
            &product_plan(&parts),
            &context(&binding, &parts),
        );
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "wrong_render_evidence"));

        let mut forged_transform = product_record(&binding, &parts);
        forged_transform.evidence["measurement"]["artifact"]["transform"]["effective_camera"]
            ["view"] = json!("front");
        let gate = evaluate_checks(
            &[forged_transform],
            &product_plan(&parts),
            &context(&binding, &parts),
        );
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "wrong_transform"));

        let mut wrong_role_plan = product_plan(&parts);
        wrong_role_plan.checks[0].role = "glb".into();
        assert!(plan_valid(&wrong_role_plan).is_err());

        let mut missing_render_plan = product_plan(&parts);
        missing_render_plan.outputs = vec!["glb".into()];
        assert!(plan_valid(&missing_render_plan).is_err());

        let mut wrong_output_binding = binding.clone();
        let glb_output = wrong_output_binding["outputs"]["glb"].clone();
        wrong_output_binding["outputs"]["render"] = glb_output;
        assert_product_gate_rejects(&wrong_output_binding, &parts, "wrong_binding_format");
    }

    #[test]
    fn plan_outputs_profile_and_scope_are_enforced() {
        let (plan, binding, parts) = triangle_plan();
        let planned = plan.planned("web.raw_triangles").unwrap();

        let mut extra_stl = build_valid_record(planned, json!(12), &binding, &parts);
        extra_stl.evidence = Value::Null;
        let mut extra_binding = binding.clone();
        extra_binding["outputs"]["stl"]["sha256"] = json!("f".repeat(64));
        let ctx = context(&extra_binding, &parts);
        let gate = evaluate_checks(&[extra_stl], &plan, &ctx);
        assert!(!gate.passed);

        let mut wrong_profile = binding.clone();
        wrong_profile["profile"] = json!("game");
        let mut valid = build_valid_record(planned, json!(12), &wrong_profile, &parts);
        valid.evidence["binding"] = wrong_profile.clone();
        let ctx = context(&wrong_profile, &parts);
        let gate = evaluate_checks(&[valid], &plan, &ctx);
        assert!(gate.blocking.iter().any(|b| b.status == "wrong_profile"));

        let all_parts_plan = self::plan(vec![check!(
            "web.ids",
            "readback-glb",
            "glb",
            Some(0),
            CheckScope::AllParts {
                parts: parts.clone(),
            },
            "mismatched ids",
            json!(0),
            CheckComparison::Equal,
            Some("freeze"),
            "glb_export",
        )]);
        let ctx = context(&binding, &parts);
        let p = all_parts_plan.planned("web.ids").unwrap();
        let mut restricted = build_valid_record(p, json!(0), &binding, &parts);
        restricted.part = Some("A".into());
        let gate = evaluate_checks(&[restricted], &all_parts_plan, &ctx);
        assert!(gate.blocking.iter().any(|b| b.status == "wrong_part"));

        let mut incomplete = build_valid_record(p, json!(0), &binding, &parts);
        incomplete.evidence["part_scope"] = json!({"parts": ["A"], "complete": true});
        let gate = evaluate_checks(&[incomplete], &all_parts_plan, &ctx);
        assert!(gate
            .blocking
            .iter()
            .any(|b| b.status == "insufficient_scope_coverage"));

        let valid = build_valid_record(p, json!(0), &binding, &parts);
        let gate = evaluate_checks(&[valid], &all_parts_plan, &ctx);
        assert!(gate.passed, "{:?}", gate.blocking);
    }

    #[test]
    fn skipped_and_unbound_records_block() {
        let binding = binding();
        let parts = vec!["A".to_string(), "B".to_string()];
        let plan = plan(vec![check!(
            "print.wall_thickness_min",
            "print",
            "stl",
            Some(0),
            CheckScope::Artifact,
            "mm",
            json!(1.0),
            CheckComparison::GreaterOrEqual,
            Some("freeze"),
            "stl_export",
        )]);
        let ctx = context(&binding, &parts);
        let mut wrong_units = build_valid_record(
            plan.planned("print.wall_thickness_min").unwrap(),
            json!(2.0),
            &binding,
            &parts,
        );
        wrong_units.evidence["measurement"]["artifact"]["transform"]["export_report"]["units"] =
            json!("centimeters");
        let gate = evaluate_checks(&[wrong_units], &plan, &ctx);
        assert!(!gate.passed);
        assert!(gate.blocking.iter().any(|b| b.status == "wrong_transform"));

        let mut skipped = build_valid_record(
            plan.planned("print.wall_thickness_min").unwrap(),
            json!(2.0),
            &binding,
            &parts,
        );
        skipped.status = CheckStatus::Skipped;
        skipped.measured = None;
        let gate = evaluate_checks(&[skipped], &plan, &ctx);
        assert!(!gate.passed);
        assert_eq!(gate.blocking[0].status, "skipped");

        let mut unbound = build_valid_record(
            plan.planned("print.wall_thickness_min").unwrap(),
            json!(2.0),
            &binding,
            &parts,
        );
        unbound.evidence.as_object_mut().unwrap().remove("binding");
        let gate = evaluate_checks(&[unbound], &plan, &ctx);
        assert!(!gate.passed);
        assert!(gate.blocking.iter().any(|b| b.status == "unbound_evidence"));
    }

    fn game_parts() -> Vec<String> {
        vec![
            "asset-root".to_string(),
            "bracket".to_string(),
            "shell".to_string(),
        ]
    }

    fn fixture_bounds() -> Value {
        json!({
            "min": [-0.2, 0.0, 0.11],
            "max": [0.4, 0.4, 0.25452536]
        })
    }

    fn fixture_checks(role: &str, verify: bool) -> Value {
        let mut checks = json!({
            "supported_content": true,
            "non_empty": true,
            "part_mapping_complete": true,
            "hierarchy_preserved": true,
            "materials_preserved": true,
            "material_pbr_preserved": true,
            "material_assignments_preserved": true,
            "uv_bindings_preserved": true,
            "image_links_preserved": true,
            "images_preserved": true,
            "triangle_reduction": true,
            "no_part_increase": true,
            "geometry_changed": true,
            "not_duplicate_of_base_glb": true,
            "bounds_within_tolerance": true,
            "surface_error_within_tolerance": true,
            "alignment": true,
            "part_coverage": true,
            "complexity": true,
            "all_ok": true,
            "collision_hit_checks": if role == "collision" { json!(true) } else { Value::Null },
        });
        if verify {
            checks["geometry_matches_derive"] = json!(true);
            checks["chain_decreasing"] = if role == "lod" {
                json!(true)
            } else {
                Value::Null
            };
        }
        checks
    }

    fn fixture_material_readback() -> Value {
        json!({
            "checked": true,
            "material_names_preserved": true,
            "material_pbr_preserved": true,
            "material_assignments_preserved": true,
            "uv_bindings_preserved": true,
            "image_links_preserved": true,
            "issues": []
        })
    }

    fn fixture_script_fidelity() -> Value {
        json!({
            "inventory_checked": true,
            "inventory_matches": true,
            "decoded_pixels_checked": false,
            "decoded_pixels_verified": false,
            "decoded_pixels_status": "not_verified_by_script"
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn fixture_part_surface_samples(
        source_vertices: u64,
        source_interior: u64,
        source_max: f64,
        source_rms: f64,
        artifact_vertices: u64,
        artifact_interior: u64,
        artifact_max: f64,
        artifact_rms: f64,
    ) -> Value {
        json!({
            "method": "deterministic_vertices_plus_four_interior_barycentric_samples_per_triangle",
            "includes_triangle_interiors": true,
            "barycentric_interior_samples_per_triangle": 4,
            "total_samples": source_vertices + source_interior + artifact_vertices + artifact_interior,
            "source_to_artifact": {
                "samples": source_vertices + source_interior,
                "vertex_samples": source_vertices,
                "interior_samples": source_interior,
                "max_error_m": source_max,
                "rms_error_m": source_rms
            },
            "artifact_to_source": {
                "samples": artifact_vertices + artifact_interior,
                "vertex_samples": artifact_vertices,
                "interior_samples": artifact_interior,
                "max_error_m": artifact_max,
                "rms_error_m": artifact_rms
            }
        })
    }

    fn fixture_collision_hit() -> Value {
        let parts: Value = json!([
            {
                "source_id": "bracket",
                "output_id": "bracket",
                "source_name": "Bracket",
                "output_name": "Bracket",
                "type": "MESH",
                "source_triangles": 12,
                "artifact_triangles": 12,
                "ray_grid": 20,
                "axes": ["X", "Y", "Z"],
                "rays": 1200,
                "source_hits": 1200,
                "artifact_hits": 1200,
                "solid_rays": 1200,
                "hole_rays": 0,
                "common_hits": 1200,
                "solid_misses": 0,
                "hole_false_hits": 0,
                "depth_mismatches": 0,
                "depth_tolerance_m": 0.005,
                "mismatch_denominator": 1200,
                "hole_false_hit_denominator": 0,
                "solid_miss_denominator": 1200,
                "depth_mismatch_denominator": 1200,
                "mismatch_ratio": 0.0,
                "hole_false_hit_ratio": Value::Null,
                "solid_miss_ratio": 0.0,
                "depth_mismatch_ratio": 0.0,
                "applicable": {"mismatch": true, "hole_false_hit": false, "solid_miss": true, "depth_mismatch": true},
                "proven": true,
                "proof_status": "proven",
                "unproven_reasons": [],
                "tolerance_ratio": 0.05,
                "source_occupancy_fingerprint": "0123456789abcdef",
                "artifact_occupancy_fingerprint": "0123456789abcdef",
                "passed": true
            },
            {
                "source_id": "shell",
                "output_id": "shell",
                "source_name": "Shell",
                "output_name": "Shell",
                "type": "MESH",
                "source_triangles": 2048,
                "artifact_triangles": 410,
                "ray_grid": 20,
                "axes": ["X", "Y", "Z"],
                "rays": 1200,
                "source_hits": 956,
                "artifact_hits": 946,
                "solid_rays": 956,
                "hole_rays": 244,
                "common_hits": 938,
                "solid_misses": 18,
                "hole_false_hits": 8,
                "depth_mismatches": 13,
                "depth_tolerance_m": 0.025,
                "mismatch_denominator": 1200,
                "hole_false_hit_denominator": 244,
                "solid_miss_denominator": 956,
                "depth_mismatch_denominator": 938,
                "mismatch_ratio": 26.0 / 1200.0,
                "hole_false_hit_ratio": 8.0 / 244.0,
                "solid_miss_ratio": 18.0 / 956.0,
                "depth_mismatch_ratio": 13.0 / 938.0,
                "applicable": {"mismatch": true, "hole_false_hit": true, "solid_miss": true, "depth_mismatch": true},
                "proven": true,
                "proof_status": "proven",
                "unproven_reasons": [],
                "tolerance_ratio": 0.05,
                "source_occupancy_fingerprint": "fedcba9876543210",
                "artifact_occupancy_fingerprint": "fedcba9876543210",
                "passed": true
            }
        ]);
        let totals = json!({
            "rays": 2400,
            "source_hits": 2156,
            "artifact_hits": 2146,
            "solid_rays": 2156,
            "hole_rays": 244,
            "common_hits": 2138,
            "solid_misses": 18,
            "hole_false_hits": 8,
            "depth_mismatches": 13
        });
        let denominators = json!({
            "mismatch": 2400,
            "hole_false_hit": 244,
            "solid_miss": 2156,
            "depth_mismatch": 2138
        });
        json!({
            "method": "axis_ray_triangle_hit_comparison",
            "promise": "static_simplified_triangle_mesh",
            "grid_resolution": 20,
            "axes": ["X", "Y", "Z"],
            "tolerance_ratio": 0.05,
            "depth_tolerance_basis": "max_surface_error_ratio times each part's own diagonal",
            "static_sampling_only": true,
            "solid_watertight_convex_physics_certified": false,
            "limitations": "Deterministic 20x20 ray grid per axis; static simplified sampling approximation only.",
            "parts": parts,
            "totals": totals,
            "denominators": denominators,
            "mismatch_denominator": 2400,
            "hole_false_hit_denominator": 244,
            "solid_miss_denominator": 2156,
            "depth_mismatch_denominator": 2138,
            "mismatch_ratio": 26.0 / 2400.0,
            "hole_false_hit_ratio": 8.0 / 244.0,
            "solid_miss_ratio": 18.0 / 2156.0,
            "depth_mismatch_ratio": 13.0 / 2138.0,
            "applicable": {"mismatch": true, "hole_false_hit": true, "solid_miss": true, "depth_mismatch": true},
            "proven": true,
            "proof_status": "proven",
            "unproven_reasons": [],
            "passed": true,
            "within_tolerance": true
        })
    }

    fn valid_derivation(
        kind: &str,
        base_sha: &str,
        artifact_sha: &str,
        artifact_path: &str,
        artifact_bytes: u64,
        artifact_triangles: u64,
        source_triangles: u64,
    ) -> Value {
        let removed = source_triangles - artifact_triangles;
        let kept_ratio = artifact_triangles as f64 / source_triangles as f64;
        let diagonal = 0.73545062_f64;
        let bounds_ratio = 0.02_f64;
        let surface_ratio = 0.05_f64;
        let collision_ratio = 0.05_f64;
        let shell_artifact_triangles = artifact_triangles - 12;
        let parameters = json!({
            "action": "derive",
            "kind": kind,
            "ratio": if kind == "lod" { 0.5 } else { 0.2 },
            "level": if kind == "lod" { json!(1) } else { Value::Null },
            "min_part_triangles": 16,
            "preserve_boundaries": true,
            "preserve_sharp": false,
            "preserve_uv_seams": kind == "lod",
            "weld_duplicate_vertices": true,
            "max_bounds_error_ratio": bounds_ratio,
            "max_surface_error_ratio": surface_ratio,
            "max_collision_hit_mismatch_ratio": collision_ratio,
            "units": "meters",
            "axes": {"up": "Z", "width": "X", "front": "-Y"},
            "method": "ba.mesh.decimate",
            "decimate_type": "COLLAPSE",
            "device": "CPU"
        });
        let source_vertices = 4096u64;
        let artifact_vertices = 2048u64;
        let global_bounds: f64 = 0.00016484;
        let part_bounds: f64 = 0.0001;
        let part_diagonals = [0.1_f64, 0.5_f64];
        let shell_bounds_delta: f64 = 0.0001;
        let shell_surface_error: f64 = 0.0015;
        let shell_surface_rms: f64 = 0.0002;
        let bounds_max = global_bounds.max(part_bounds);
        let bounds_tolerance = bounds_ratio * diagonal;
        let source_to_artifact_samples = source_vertices + source_triangles * 4;
        let artifact_to_source_samples = artifact_vertices + artifact_triangles * 4;
        let surface_tolerance = surface_ratio * diagonal;
        let surface_error = shell_surface_error;
        let surface_rms = shell_surface_rms;
        let surface_max_part_ratio = shell_surface_error / part_diagonals[1];
        let errors = json!({
            "triangles_removed": removed,
            "kept_ratio": kept_ratio,
            "geometry_changed": true,
            "duplicate_of_parent": false,
            "bounds": {
                "max_error_m": bounds_max,
                "max_global_error_m": global_bounds,
                "max_part_error_m": part_bounds,
                "tolerance_m": bounds_tolerance,
                "tolerance_ratio": bounds_ratio,
                "error_ratio": global_bounds / diagonal,
                "max_part_error_ratio": shell_bounds_delta / part_diagonals[1],
                "own_part_tolerances_enforced": true,
                "scene_within_tolerance": true,
                "parts_within_tolerance": true,
                "within_tolerance": true
            },
            "surface": {
                "method": "bidirectional_surface_samples_to_surface",
                "sample_method": "deterministic_vertices_plus_four_interior_barycentric_samples_per_triangle",
                "distance_source": "ba.bulk.mesh_distance",
                "units": "meters",
                "includes_triangle_interiors": true,
                "barycentric_interior_samples_per_triangle": 4,
                "directions": {
                    "source_to_artifact": {
                        "samples": source_to_artifact_samples,
                        "vertex_samples": source_vertices,
                        "interior_samples": source_triangles * 4,
                        "max_error_m": surface_error,
                        "rms_error_m": surface_rms
                    },
                    "artifact_to_source": {
                        "samples": artifact_to_source_samples,
                        "vertex_samples": artifact_vertices,
                        "interior_samples": artifact_triangles * 4,
                        "max_error_m": 0.0014,
                        "rms_error_m": 0.00019
                    }
                },
                "sample_count": source_to_artifact_samples + artifact_to_source_samples,
                "source_vertices": source_vertices,
                "artifact_vertices": artifact_vertices,
                "vertex_samples": source_vertices + artifact_vertices,
                "interior_samples": (source_triangles + artifact_triangles) * 4,
                "max_error_m": surface_error,
                "rms_error_m": surface_rms,
                "error_ratio": surface_error / diagonal,
                "max_part_error_ratio": surface_max_part_ratio,
                "tolerance_ratio": surface_ratio,
                "tolerance_m": surface_tolerance,
                "tolerance_basis": "scene diagonal plus each part's own diagonal",
                "own_part_tolerances_enforced": true,
                "scene_within_tolerance": true,
                "parts_within_tolerance": true,
                "within_tolerance": true
            },
            "parts": [
                {
                    "source_id": "bracket",
                    "output_id": "bracket",
                    "policy": "preserved_minimal",
                    "reduced": false,
                    "source_triangles": 12,
                    "artifact_triangles": 12,
                    "source_diagonal_m": part_diagonals[0],
                    "bounds_delta_m": 0.0,
                    "bounds_tolerance_m": bounds_ratio * part_diagonals[0],
                    "bounds_error_ratio": 0.0,
                    "bounds_within_tolerance": true,
                    "surface_error_m": 0.0,
                    "surface_rms_error_m": 0.0,
                    "surface_tolerance_m": surface_ratio * part_diagonals[0],
                    "surface_error_ratio": 0.0,
                    "surface_within_tolerance": true,
                    "surface_samples": fixture_part_surface_samples(24, 48, 0.0, 0.0, 24, 48, 0.0, 0.0)
                },
                {
                    "source_id": "shell",
                    "output_id": "shell",
                    "policy": "decimated",
                    "reduced": true,
                    "source_triangles": 2048,
                    "artifact_triangles": shell_artifact_triangles,
                    "source_diagonal_m": part_diagonals[1],
                    "bounds_delta_m": shell_bounds_delta,
                    "bounds_tolerance_m": bounds_ratio * part_diagonals[1],
                    "bounds_error_ratio": shell_bounds_delta / part_diagonals[1],
                    "bounds_within_tolerance": true,
                    "surface_error_m": shell_surface_error,
                    "surface_rms_error_m": shell_surface_rms,
                    "surface_tolerance_m": surface_ratio * part_diagonals[1],
                    "surface_error_ratio": shell_surface_error / part_diagonals[1],
                    "surface_within_tolerance": true,
                    "surface_samples": fixture_part_surface_samples(
                        1536,
                        2048 * 4,
                        shell_surface_error,
                        shell_surface_rms,
                        768,
                        shell_artifact_triangles * 4,
                        0.0014,
                        0.00019
                    )
                }
            ]
        });
        let source_inventory = json!([
            {"name": "tex", "size": [8, 8], "packed": true, "colorspace": "sRGB"}
        ]);
        let materials = json!({
            "source_materials": ["BracketMetal", "ShellPaint"],
            "artifact_materials": ["BracketMetal", "ShellPaint"],
            "channel_links": [
                {"material": "ShellPaint", "channel": "baseColorTexture", "image": "tex"}
            ],
            "material_readback": fixture_material_readback(),
            "verify_material_readback": fixture_material_readback(),
            "material_detail_preserved": true,
            "script_image_fidelity": fixture_script_fidelity(),
            "image_inventory_preserved": true,
            "source_image_inventory": source_inventory,
            "artifact_image_inventory": source_inventory,
            "part_bindings": [
                {
                    "source_id": "bracket",
                    "output_id": "bracket",
                    "material_slots": ["BracketMetal"],
                    "material_face_counts": [{"slot": 0, "material": "BracketMetal", "faces": 6}],
                    "material_assignment_fingerprint": "1111111111111111",
                    "uv_layers": [],
                    "uv_bindings": [],
                    "uv_binding_fingerprint": "2222222222222222",
                    "verify_matches_derived": true
                },
                {
                    "source_id": "shell",
                    "output_id": "shell",
                    "material_slots": ["ShellPaint"],
                    "material_face_counts": [{"slot": 0, "material": "ShellPaint", "faces": 2048}],
                    "material_assignment_fingerprint": "3333333333333333",
                    "uv_layers": ["UVMap"],
                    "uv_bindings": [{"name": "UVMap", "fingerprint": "4444444444444444", "quantization_uv": 0.00001, "loops": 6144}],
                    "uv_binding_fingerprint": "5555555555555555",
                    "verify_matches_derived": true
                }
            ]
        });
        let image_pixels = json!({
            "decoded": true,
            "method": "decoded_rgba8_pixel_equality",
            "bit_depth_policy": "require_original_8_bit_source_and_artifact",
            "supported_bit_depths": [8],
            "original_bit_depth_required": true,
            "byte_exact_required": false,
            "all_pixels_equal": true,
            "image_count": 1,
            "images": [{
                "name": "tex",
                "width": 8,
                "height": 8,
                "channels": 4,
                "source_bit_depth": 8,
                "artifact_bit_depth": 8,
                "source_format": "Png",
                "artifact_format": "Png",
                "source_bytes": 254,
                "artifact_bytes": 87,
                "source_sha256": "a".repeat(64),
                "artifact_sha256": "b".repeat(64),
                "byte_identity": false,
                "source_rgba_sha256": "c".repeat(64),
                "artifact_rgba_sha256": "c".repeat(64),
                "decoded_pixels_checked": true,
                "pixels_equal": true
            }]
        });
        let (collision_scope, collision_hit) = if kind == "collision" {
            (
                json!({
                    "promise": "static_simplified_triangle_mesh",
                    "solid_body": false,
                    "watertight_required": false,
                    "convex_required": false,
                    "rigid_body_physics": false,
                    "note": "Collision artifacts are reduced static triangle mesh candidates only."
                }),
                fixture_collision_hit(),
            )
        } else {
            (Value::Null, Value::Null)
        };
        let derive_checks = fixture_checks(kind, false);
        let verify_checks = fixture_checks(kind, true);
        let readback = json!({
            "schema": "bk.optimize.verify/1",
            "verified": true,
            "read_only": true,
            "changed": false,
            "kind": kind,
            "level": if kind == "lod" { json!(1) } else { Value::Null },
            "artifact_path": artifact_path,
            "artifact_sha256": artifact_sha,
            "artifact_bytes": artifact_bytes,
            "parent_path": "web/asset.glb",
            "parent_sha256": base_sha,
            "parent_bytes": 146_904,
            "previous_triangles": if kind == "lod" { json!(source_triangles) } else { Value::Null },
            "all_checks_passed": true,
            "geometry_matches": true,
            "artifact_bounds_match_raw": true,
            "part_mapping_match": true,
            "uv_binding_readback": true,
            "material_detail_preserved": true,
            "image_inventory_match": true,
            "image_pixels_verified_by_rust": true,
            "collision_occupancy_match": if kind == "collision" { json!(true) } else { Value::Null },
            "chain_decreasing": if kind == "lod" { json!(true) } else { Value::Null },
            "chain": if kind == "lod" {
                json!({
                    "baseline_triangles": source_triangles,
                    "previous_triangles": source_triangles,
                    "previous_source": "expected_source_baseline",
                    "artifact_triangles": artifact_triangles,
                    "decreasing": true
                })
            } else {
                Value::Null
            },
            "material_readback": fixture_material_readback(),
            "checks": verify_checks
        });
        let mut derivation = json!({
            "kind": kind,
            "level": if kind == "lod" { json!(1) } else { Value::Null },
            "independent": true,
            "parent_role": "glb",
            "parent_sha256": base_sha,
            "parent_path": "web/asset.glb",
            "parent_lod": 0,
            "parent_bytes": 146_904,
            "source_triangles": source_triangles,
            "artifact_triangles": artifact_triangles,
            "source_diagonal_m": diagonal,
            "artifact_diagonal_m": diagonal,
            "source_bounds_m": fixture_bounds(),
            "artifact_bounds_m": fixture_bounds(),
            "parameters": parameters,
            "tool": {
                "script": "baku-kit/optimize/1",
                "schema": "bk.optimize/1",
                "runtime_version": "0.7.5",
                "runtime_commit": "9664773",
                "runtime_date": "2026-12-18",
                "blender": "5.3.0",
                "device": "CPU",
                "gpu_enabled": false,
                "gpu_backend": "NONE",
                "cycles_device": "CPU"
            },
            "budget": {
                "max_triangles": GAME_MAX_TRIANGLES,
                "max_texture_px": GAME_MAX_TEXTURE_PX,
                "actual_triangles": artifact_triangles,
                "actual_texture_px": 8,
                "texture_count": 1,
                "triangle_budget_met": true,
                "texture_budget_met": true,
                "max_bounds_error_ratio": bounds_ratio,
                "max_surface_error_ratio": surface_ratio
            },
            "parts": {
                "source_ids": ["asset-root", "bracket", "shell"],
                "artifact_ids": ["asset-root", "bracket", "shell"],
                "source_count": 3,
                "artifact_count": 3,
                "mesh_count": 2,
                "empty_count": 1,
                "reduced_meshes": ["shell"],
                "preserved_meshes": ["bracket"],
                "missing": []
            },
            "errors": errors,
            "materials": materials,
            "image_pixels": image_pixels,
            "collision_scope": collision_scope,
            "collision_hit": collision_hit,
            "readback": readback,
            "derive_checks": derive_checks,
            "verify_checks": verify_checks
        });
        if kind == "lod" {
            derivation["chain"] = json!([
                {
                    "role": "glb",
                    "lod": 0,
                    "path": "web/asset.glb",
                    "sha256": base_sha,
                    "bytes": 146_904,
                    "triangles": source_triangles
                },
                {
                    "role": "lod",
                    "lod": 1,
                    "path": artifact_path,
                    "sha256": artifact_sha,
                    "bytes": artifact_bytes,
                    "triangles": artifact_triangles
                }
            ]);
        }
        derivation
    }

    fn fixture_output(
        role: &str,
        base_sha: &str,
        sha: &str,
        bytes: u64,
        path: &str,
        triangles: u64,
    ) -> Value {
        let derivation = valid_derivation(role, base_sha, sha, path, bytes, triangles, 2_060);
        json!({
            "format": "glb",
            "lod": if role == "lod" { json!(1) } else { Value::Null },
            "path": path,
            "sha256": sha,
            "bytes": bytes,
            "units": "meters",
            "parent_role": "glb",
            "parent_sha256": base_sha,
            "raw_triangles": triangles,
            "raw_diagonal_m": 0.73545062,
            "raw_texture_count": 1,
            "raw_max_texture_px": 8,
            "raw_materials": ["BracketMetal", "ShellPaint"],
            "raw_bounds_m": fixture_bounds(),
            "derivation": derivation
        })
    }

    fn game_binding() -> Value {
        let base_sha = "c".repeat(64);
        let lod_sha = "d".repeat(64);
        let collision_sha = "e".repeat(64);
        let mut binding = binding_with_outputs(json!({
            "glb": {
                "format": "glb",
                "lod": 0,
                "path": "web/asset.glb",
                "sha256": base_sha,
                "bytes": 146_904,
                "units": "meters",
                "parent_role": "freeze",
                "parent_sha256": "b".repeat(64),
                "raw_triangles": 2_060,
                "raw_diagonal_m": 0.73545062,
            },
            "lod": fixture_output("lod", &base_sha, &lod_sha, 27_980, "game/lod1.glb", 1_036),
            "collision": fixture_output("collision", &base_sha, &collision_sha, 14_472, "game/collision.glb", 422),
        }));
        binding["profile"] = json!("game");
        binding["freeze"]["runtime_version"] = json!("ba 0.7.5 (9664773 2026-12-18)");
        binding["freeze"]["runtime_identity"] = json!({
            "baku_version": "0.7.5",
            "baku_commit": "9664773",
            "baku_date": "2026-12-18",
            "baku_version_output": "ba 0.7.5 (9664773 2026-12-18)",
            "blender_version": "5.3.0",
        });
        binding
    }

    fn game_derived_plan() -> CheckPlan {
        let parts = game_parts();
        CheckPlan {
            schema: CHECK_PLAN_SCHEMA.into(),
            policy_version: POLICY_VERSION.into(),
            profile: "game".into(),
            outputs: vec!["collision".into(), "glb".into(), "lod".into()],
            target_parts: parts,
            checks: vec![
                check!(
                    "game.lod_chain",
                    "game",
                    "lod",
                    Some(1),
                    CheckScope::Artifact,
                    "LOD levels",
                    json!(2),
                    CheckComparison::GreaterOrEqual,
                    Some("glb"),
                    "optimization_lod",
                ),
                check!(
                    "game.collision_mesh",
                    "game",
                    "collision",
                    None,
                    CheckScope::Artifact,
                    "collision meshes",
                    json!(1),
                    CheckComparison::GreaterOrEqual,
                    Some("glb"),
                    "optimization_collision",
                ),
            ],
        }
    }

    fn game_artifact(binding: &Value, role: &str, parts: &[String]) -> Value {
        let out = &binding["outputs"][role];
        let transform_kind = if role == "lod" {
            "optimization_lod"
        } else {
            "optimization_collision"
        };
        json!({
            "role": role,
            "lod": out["lod"],
            "path": out["path"],
            "sha256": out["sha256"],
            "bytes": out["bytes"],
            "parent_sha256": binding["outputs"]["glb"]["sha256"],
            "transform": {
                "kind": transform_kind,
                "runtime_version": out["derivation"]["tool"]["runtime_version"],
                "derivation": out["derivation"],
            },
            "part_mapping": parts.iter().map(|part| json!({
                "source_id": part,
                "output_id": part,
            })).collect::<Vec<_>>(),
        })
    }

    fn game_record(
        planned: &PlannedCheck,
        measured: Value,
        binding: &Value,
        parts: &[String],
    ) -> CheckRecord {
        let artifact = game_artifact(binding, &planned.role, parts);
        let mut record = CheckRecord::required(
            planned.stage.clone(),
            planned.rule.clone(),
            CheckMeasurement::new(measured, planned.unit.clone(), planned.threshold.clone()),
            json!({
                "binding": binding,
                "measurement": {
                    "role": planned.role,
                    "lod": binding["outputs"][planned.role.as_str()]["lod"],
                    "artifact": artifact,
                },
            }),
            true,
            "derived fixture",
        );
        record.role = Some(planned.role.clone());
        record.lod = planned.lod;
        record.scope = Some("artifact".into());
        record
    }

    fn game_records(plan: &CheckPlan, binding: &Value, parts: &[String]) -> Vec<CheckRecord> {
        plan.checks
            .iter()
            .map(|planned| {
                let measured = if planned.role == "lod" {
                    json!(2)
                } else {
                    json!(1)
                };
                game_record(planned, measured, binding, parts)
            })
            .collect()
    }

    fn game_gate(binding: &Value) -> GateReport {
        let plan = game_derived_plan();
        let parts = game_parts();
        let records = game_records(&plan, binding, &parts);
        evaluate_checks(&records, &plan, &context(binding, &parts))
    }

    fn assert_game_gate_rejects(binding: &Value, status: &str) {
        let gate = game_gate(binding);
        assert!(!gate.passed, "expected rejection with {status}");
        assert!(
            gate.blocking.iter().any(|item| item.status == status),
            "expected blocking status '{status}', got {:?}",
            gate.blocking
        );
    }

    #[test]
    fn game_derived_binding_accepts_two_level_lod_and_independent_collision() {
        let binding = game_binding();
        let plan = game_derived_plan();
        let parts = game_parts();
        assert!(plan_valid(&plan).is_ok());
        let records = game_records(&plan, &binding, &parts);
        let gate = evaluate_checks(&records, &plan, &context(&binding, &parts));
        assert!(
            gate.passed,
            "valid game derived binding blocked: {:?}",
            gate.blocking
        );
        assert_eq!(gate.counts.pass, 2);
    }

    #[test]
    fn game_derived_binding_rejects_identity_chain_and_independence_counterexamples() {
        let mut wrong_binding_path = game_binding();
        wrong_binding_path["outputs"]["lod"]["path"] = json!("game/other.glb");
        assert_game_gate_rejects(&wrong_binding_path, "wrong_binding_path");

        let mut wrong_chain_digest = game_binding();
        wrong_chain_digest["outputs"]["lod"]["sha256"] = json!("f".repeat(64));
        assert_game_gate_rejects(&wrong_chain_digest, "wrong_derivation_triangles");

        let mut wrong_chain_bytes = game_binding();
        wrong_chain_bytes["outputs"]["lod"]["bytes"] = json!(1);
        assert_game_gate_rejects(&wrong_chain_bytes, "wrong_derivation_triangles");

        let mut wrong_parent = game_binding();
        wrong_parent["outputs"]["lod"]["parent_sha256"] = json!("f".repeat(64));
        assert_game_gate_rejects(&wrong_parent, "wrong_derivation_parent");

        let mut wrong_parent_path = game_binding();
        wrong_parent_path["outputs"]["lod"]["derivation"]["parent_path"] = json!("web/other.glb");
        assert_game_gate_rejects(&wrong_parent_path, "wrong_derivation_parent");

        let mut non_decreasing = game_binding();
        non_decreasing["outputs"]["lod"]["derivation"]["artifact_triangles"] = json!(2_060);
        assert_game_gate_rejects(&non_decreasing, "wrong_derivation_triangles");

        let mut forged_chain = game_binding();
        forged_chain["outputs"]["lod"]["derivation"]["chain"][0]["triangles"] = json!(1_036);
        assert_game_gate_rejects(&forged_chain, "wrong_derivation_triangles");

        let mut wrong_lod = game_binding();
        wrong_lod["outputs"]["lod"]["lod"] = json!(2);
        assert_game_gate_rejects(&wrong_lod, "wrong_binding_lod");

        let mut wrong_base_lod = game_binding();
        wrong_base_lod["outputs"]["glb"]["lod"] = json!(7);
        assert_game_gate_rejects(&wrong_base_lod, "invalid_derived_binding");

        let mut collision_alias = game_binding();
        collision_alias["outputs"]["collision"]["sha256"] =
            collision_alias["outputs"]["lod"]["sha256"].clone();
        assert_game_gate_rejects(&collision_alias, "collision_not_independent");

        let mut collision_base_alias = game_binding();
        collision_base_alias["outputs"]["collision"]["sha256"] =
            collision_base_alias["outputs"]["glb"]["sha256"].clone();
        assert_game_gate_rejects(&collision_base_alias, "duplicate_derived_artifact");

        let mut collision_claims_chain = game_binding();
        collision_claims_chain["outputs"]["collision"]["derivation"]["chain"] = json!([]);
        assert_game_gate_rejects(&collision_claims_chain, "collision_not_independent");

        let mut collision_not_independent = game_binding();
        collision_not_independent["outputs"]["collision"]["derivation"]["independent"] =
            json!(false);
        assert_game_gate_rejects(&collision_not_independent, "collision_not_independent");
    }

    #[test]
    fn game_derived_tool_identity_must_match_pinned_runtime_and_actual_freeze() {
        let mut forged_runtime_version = game_binding();
        forged_runtime_version["outputs"]["lod"]["derivation"]["tool"]["runtime_version"] =
            json!("0.0.1");
        assert_game_gate_rejects(&forged_runtime_version, "wrong_derivation_tool");

        let mut forged_runtime_all = game_binding();
        for role in ["lod", "collision"] {
            forged_runtime_all["outputs"][role]["derivation"]["tool"]["runtime_version"] =
                json!("0.0.1");
        }
        assert_game_gate_rejects(&forged_runtime_all, "wrong_derivation_tool");

        let mut consistent_fake_identity = game_binding();
        consistent_fake_identity["freeze"]["runtime_version"] =
            json!("ba 0.0.1 (0000000 2026-12-18)");
        consistent_fake_identity["freeze"]["runtime_identity"] = json!({
            "baku_version": "0.0.1",
            "baku_commit": "0000000",
            "baku_date": "2026-12-18",
            "baku_version_output": "ba 0.0.1 (0000000 2026-12-18)",
            "blender_version": "4.0.0",
        });
        for role in ["lod", "collision"] {
            consistent_fake_identity["outputs"][role]["derivation"]["tool"]["runtime_version"] =
                json!("0.0.1");
            consistent_fake_identity["outputs"][role]["derivation"]["tool"]["runtime_commit"] =
                json!("0000000");
            consistent_fake_identity["outputs"][role]["derivation"]["tool"]["blender"] =
                json!("4.0.0");
        }
        assert_game_gate_rejects(&consistent_fake_identity, "wrong_derivation_tool");

        let mut wrong_commit = game_binding();
        wrong_commit["outputs"]["collision"]["derivation"]["tool"]["runtime_commit"] =
            json!("0000000");
        assert_game_gate_rejects(&wrong_commit, "wrong_derivation_tool");

        let mut wrong_commit_consistent = game_binding();
        wrong_commit_consistent["freeze"]["runtime_identity"]["baku_commit"] = json!("0000000");
        for role in ["lod", "collision"] {
            wrong_commit_consistent["outputs"][role]["derivation"]["tool"]["runtime_commit"] =
                json!("0000000");
        }
        assert_game_gate_rejects(&wrong_commit_consistent, "wrong_derivation_tool");

        let mut wrong_blender = game_binding();
        wrong_blender["outputs"]["lod"]["derivation"]["tool"]["blender"] = json!("5.3.1");
        assert_game_gate_rejects(&wrong_blender, "wrong_derivation_tool");

        let mut wrong_blender_consistent = game_binding();
        wrong_blender_consistent["freeze"]["runtime_identity"]["blender_version"] = json!("5.3.1");
        for role in ["lod", "collision"] {
            wrong_blender_consistent["outputs"][role]["derivation"]["tool"]["blender"] =
                json!("5.3.1");
        }
        assert_game_gate_rejects(&wrong_blender_consistent, "wrong_derivation_tool");

        let mut wrong_identity_output = game_binding();
        wrong_identity_output["freeze"]["runtime_identity"]["baku_version_output"] =
            json!("ba 0.7.5 (9664773 2026-12-19)");
        assert_game_gate_rejects(&wrong_identity_output, "wrong_derivation_tool");

        let mut missing_runtime_identity = game_binding();
        missing_runtime_identity["freeze"]
            .as_object_mut()
            .unwrap()
            .remove("runtime_identity");
        assert_game_gate_rejects(&missing_runtime_identity, "wrong_derivation_tool");

        for field in ["runtime_version", "runtime_commit", "blender"] {
            let mut missing = game_binding();
            missing["outputs"]["lod"]["derivation"]["tool"]
                .as_object_mut()
                .unwrap()
                .remove(field);
            assert_game_gate_rejects(&missing, "wrong_derivation_tool");
        }

        let mut missing_tool = game_binding();
        missing_tool["outputs"]["lod"]["derivation"]
            .as_object_mut()
            .unwrap()
            .remove("tool");
        assert_game_gate_rejects(&missing_tool, "wrong_derivation_tool");
    }

    fn set_fixture_texture_size(binding: &mut Value, size: Option<u64>) {
        for role in ["lod", "collision"] {
            let output = &mut binding["outputs"][role];
            let (count, px) = match size {
                Some(value) => (1u64, value),
                None => (0u64, 0u64),
            };
            output["raw_texture_count"] = json!(count);
            output["raw_max_texture_px"] = json!(px);
            let derivation = &mut output["derivation"];
            derivation["budget"]["actual_texture_px"] = json!(px);
            derivation["budget"]["texture_count"] = json!(count);
            derivation["budget"]["texture_budget_met"] = json!(true);
            derivation["image_pixels"]["image_count"] = json!(count);
            derivation["image_pixels"]["all_pixels_equal"] = json!(true);
            let materials = &mut derivation["materials"];
            match size {
                Some(value) => {
                    materials["channel_links"] = json!([
                        {"material": "ShellPaint", "channel": "baseColorTexture", "image": "tex"}
                    ]);
                    materials["source_image_inventory"] = json!([
                        {"name": "tex", "size": [value, value], "packed": true, "colorspace": "sRGB"}
                    ]);
                    materials["artifact_image_inventory"] =
                        materials["source_image_inventory"].clone();
                    let mut image = derivation["image_pixels"]["images"][0].clone();
                    image["width"] = json!(value);
                    image["height"] = json!(value);
                    derivation["image_pixels"]["images"] = json!([image]);
                }
                None => {
                    materials["channel_links"] = json!([]);
                    materials["source_image_inventory"] = json!([]);
                    materials["artifact_image_inventory"] = json!([]);
                    derivation["image_pixels"]["images"] = json!([]);
                }
            }
        }
    }

    #[test]
    fn game_derived_texture_budget_requires_measured_edge_verdict_and_verified_zero() {
        let mut zero_textures = game_binding();
        set_fixture_texture_size(&mut zero_textures, None);
        let gate = game_gate(&zero_textures);
        assert!(
            gate.passed,
            "verified zero texture evidence blocked: {:?}",
            gate.blocking
        );

        let mut at_limit = game_binding();
        set_fixture_texture_size(&mut at_limit, Some(GAME_MAX_TEXTURE_PX));
        let gate = game_gate(&at_limit);
        assert!(
            gate.passed,
            "texture evidence at budget limit blocked: {:?}",
            gate.blocking
        );

        let mut over_budget = game_binding();
        over_budget["outputs"]["lod"]["derivation"]["budget"]["actual_texture_px"] = json!(8192);
        assert_game_gate_rejects(&over_budget, "wrong_derivation_budget");

        let mut over_budget_false_verdict = game_binding();
        over_budget_false_verdict["outputs"]["lod"]["derivation"]["budget"]["actual_texture_px"] =
            json!(8192);
        over_budget_false_verdict["outputs"]["lod"]["derivation"]["budget"]["texture_budget_met"] =
            json!(false);
        assert_game_gate_rejects(&over_budget_false_verdict, "wrong_derivation_budget");

        let mut forged_verdict = game_binding();
        forged_verdict["outputs"]["collision"]["derivation"]["budget"]["texture_budget_met"] =
            json!(false);
        assert_game_gate_rejects(&forged_verdict, "wrong_derivation_budget");

        for field in ["actual_texture_px", "texture_count", "texture_budget_met"] {
            let mut missing = game_binding();
            missing["outputs"]["lod"]["derivation"]["budget"]
                .as_object_mut()
                .unwrap()
                .remove(field);
            assert_game_gate_rejects(&missing, "wrong_derivation_budget");
        }

        let mut zero_edge_with_texture = game_binding();
        zero_edge_with_texture["outputs"]["lod"]["derivation"]["budget"]["actual_texture_px"] =
            json!(0);
        zero_edge_with_texture["outputs"]["lod"]["derivation"]["budget"]["texture_count"] =
            json!(1);
        assert_game_gate_rejects(&zero_edge_with_texture, "wrong_derivation_budget");

        let mut edge_without_texture = game_binding();
        edge_without_texture["outputs"]["collision"]["derivation"]["budget"]["texture_count"] =
            json!(0);
        assert_game_gate_rejects(&edge_without_texture, "wrong_derivation_budget");

        let mut string_edge = game_binding();
        string_edge["outputs"]["lod"]["derivation"]["budget"]["actual_texture_px"] = json!("8192");
        assert_game_gate_rejects(&string_edge, "wrong_derivation_budget");
    }

    #[test]
    fn game_derived_binding_rejects_parameter_tool_budget_part_and_error_counterexamples() {
        let mut wrong_parameters = game_binding();
        wrong_parameters["outputs"]["lod"]["derivation"]["parameters"]["ratio"] = json!(0.0);
        assert_game_gate_rejects(&wrong_parameters, "wrong_derivation_parameters");

        let mut wrong_parameters_kind = game_binding();
        wrong_parameters_kind["outputs"]["collision"]["derivation"]["parameters"]["kind"] =
            json!("lod");
        assert_game_gate_rejects(&wrong_parameters_kind, "wrong_derivation_parameters");

        let mut wrong_tool = game_binding();
        wrong_tool["outputs"]["lod"]["derivation"]["tool"]["device"] = json!("GPU");
        assert_game_gate_rejects(&wrong_tool, "wrong_derivation_tool");

        let mut wrong_tool_commit = game_binding();
        wrong_tool_commit["outputs"]["collision"]["derivation"]["tool"]["runtime_commit"] =
            json!("");
        assert_game_gate_rejects(&wrong_tool_commit, "wrong_derivation_tool");

        let mut wrong_budget = game_binding();
        wrong_budget["outputs"]["lod"]["derivation"]["budget"]["max_triangles"] = json!(100);
        assert_game_gate_rejects(&wrong_budget, "wrong_derivation_budget");

        let mut wrong_budget_actual = game_binding();
        wrong_budget_actual["outputs"]["collision"]["derivation"]["budget"]["actual_triangles"] =
            json!(999);
        assert_game_gate_rejects(&wrong_budget_actual, "wrong_derivation_budget");

        let mut wrong_parts = game_binding();
        wrong_parts["outputs"]["lod"]["derivation"]["parts"]["artifact_ids"] =
            json!(["asset-root", "shell"]);
        assert_game_gate_rejects(&wrong_parts, "wrong_derivation_parts");

        let mut wrong_parts_missing = game_binding();
        wrong_parts_missing["outputs"]["collision"]["derivation"]["parts"]["missing"] =
            json!(["shell"]);
        assert_game_gate_rejects(&wrong_parts_missing, "wrong_derivation_parts");

        let mut wrong_error_bounds = game_binding();
        wrong_error_bounds["outputs"]["lod"]["derivation"]["errors"]["bounds"]["max_error_m"] =
            json!(1.0);
        assert_game_gate_rejects(&wrong_error_bounds, "wrong_derivation_error");

        let mut wrong_error_surface = game_binding();
        wrong_error_surface["outputs"]["collision"]["derivation"]["errors"]["surface"]
            ["within_tolerance"] = json!(false);
        assert_game_gate_rejects(&wrong_error_surface, "wrong_derivation_error");

        let mut wrong_error_tolerance = game_binding();
        wrong_error_tolerance["outputs"]["lod"]["derivation"]["errors"]["bounds"]["tolerance_m"] =
            json!(0.5);
        assert_game_gate_rejects(&wrong_error_tolerance, "wrong_derivation_error");
    }

    #[test]
    fn game_derived_records_reject_forged_measurements_and_transform_metadata() {
        let binding = game_binding();
        let plan = game_derived_plan();
        let parts = game_parts();
        let ctx = context(&binding, &parts);

        let mut records = game_records(&plan, &binding, &parts);
        records[0].measured = Some(json!(3));
        let gate = evaluate_checks(&records, &plan, &ctx);
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "wrong_derived_measurement"));

        let mut records = game_records(&plan, &binding, &parts);
        records[1].measured = Some(json!(2));
        let gate = evaluate_checks(&records, &plan, &ctx);
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "wrong_derived_measurement"));

        let mut records = game_records(&plan, &binding, &parts);
        records[0].evidence["measurement"]["artifact"]["transform"]["runtime_version"] =
            json!("0.7.4");
        let gate = evaluate_checks(&records, &plan, &ctx);
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "wrong_transform"));

        let mut records = game_records(&plan, &binding, &parts);
        records[1].evidence["measurement"]["artifact"]["transform"]["derivation"]["parameters"]
            ["ratio"] = json!(0.25);
        let gate = evaluate_checks(&records, &plan, &ctx);
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "wrong_transform"));

        let mut records = game_records(&plan, &binding, &parts);
        records[0].evidence["measurement"]["artifact"]["sha256"] = json!("f".repeat(64));
        let gate = evaluate_checks(&records, &plan, &ctx);
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "wrong_measurement_artifact"));

        let mut records = game_records(&plan, &binding, &parts);
        records[1].evidence["measurement"]["artifact"]["bytes"] = json!(1);
        let gate = evaluate_checks(&records, &plan, &ctx);
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "wrong_measurement_artifact"));

        let mut records = game_records(&plan, &binding, &parts);
        records[0].evidence["measurement"]["artifact"]["parent_sha256"] = json!("f".repeat(64));
        let gate = evaluate_checks(&records, &plan, &ctx);
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "wrong_parent_digest"));

        let mut records = game_records(&plan, &binding, &parts);
        records[1].evidence["measurement"]["artifact"]["part_mapping"] = json!([
            {"source_id": "asset-root", "output_id": "asset-root"},
            {"source_id": "bracket", "output_id": "bracket"},
        ]);
        let gate = evaluate_checks(&records, &plan, &ctx);
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "incomplete_part_mapping"));

        let mut records = game_records(&plan, &binding, &parts);
        records[0].evidence["measurement"]["artifact"]["part_mapping"][0]["output_id"] =
            json!("renamed");
        let gate = evaluate_checks(&records, &plan, &ctx);
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "invalid_part_mapping"));
    }

    #[test]
    fn game_derived_plan_rejects_partial_derived_outputs_or_non_game_profiles() {
        let mut partial = game_derived_plan();
        partial.outputs = vec!["glb".into(), "lod".into()];
        let binding = game_binding();
        let parts = game_parts();
        let records = game_records(&game_derived_plan(), &binding, &parts);
        let gate = evaluate_checks(&records, &partial, &context(&binding, &parts));
        assert!(!gate.passed);
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "invalid_plan"));

        let mut non_game = game_derived_plan();
        non_game.profile = "web".into();
        let mut non_game_binding = binding;
        non_game_binding["profile"] = json!("web");
        let gate = evaluate_checks(&records, &non_game, &context(&non_game_binding, &parts));
        assert!(!gate.passed);
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "invalid_plan"));

        let full_binding = game_binding();
        let full_records = game_records(&game_derived_plan(), &full_binding, &parts);
        let mut missing_collision = full_binding;
        missing_collision["outputs"]
            .as_object_mut()
            .unwrap()
            .remove("collision");
        let gate = evaluate_checks(
            &full_records,
            &game_derived_plan(),
            &context(&missing_collision, &parts),
        );
        assert!(!gate.passed);
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "plan_outputs_mismatch"));
    }

    #[test]
    fn game_derived_rejects_pixel_uv_material_fidelity_and_cross_role_counterexamples() {
        let mut changed_pixels = game_binding();
        changed_pixels["outputs"]["lod"]["derivation"]["image_pixels"]["images"][0]
            ["artifact_rgba_sha256"] = json!("d".repeat(64));
        assert_game_gate_rejects(&changed_pixels, "invalid_derived_binding");

        let mut byte_exact_claim = game_binding();
        byte_exact_claim["outputs"]["collision"]["derivation"]["image_pixels"]
            ["byte_exact_required"] = json!(true);
        assert_game_gate_rejects(&byte_exact_claim, "invalid_derived_binding");

        let mut lost_bit_depth = game_binding();
        lost_bit_depth["outputs"]["lod"]["derivation"]["image_pixels"]["images"][0]
            ["artifact_bit_depth"] = json!(16);
        assert_game_gate_rejects(&lost_bit_depth, "invalid_derived_binding");

        let mut downconverted_source = game_binding();
        downconverted_source["outputs"]["collision"]["derivation"]["image_pixels"]["images"][0]
            ["source_bit_depth"] = json!(10);
        assert_game_gate_rejects(&downconverted_source, "invalid_derived_binding");

        let mut widened_low_bit = game_binding();
        widened_low_bit["outputs"]["lod"]["derivation"]["image_pixels"]["images"][0]
            ["artifact_rgba_sha256"] = json!("e".repeat(64));
        widened_low_bit["outputs"]["lod"]["derivation"]["image_pixels"]["images"][0]
            ["pixels_equal"] = json!(false);
        assert_game_gate_rejects(&widened_low_bit, "invalid_derived_binding");

        let mut allowed_16_bit = game_binding();
        allowed_16_bit["outputs"]["lod"]["derivation"]["image_pixels"]["supported_bit_depths"] =
            json!([8, 16]);
        assert_game_gate_rejects(&allowed_16_bit, "invalid_derived_binding");

        let mut missing_uv = game_binding();
        missing_uv["outputs"]["lod"]["derivation"]["materials"]["part_bindings"][1]
            ["uv_bindings"][0]["fingerprint"] = json!("short");
        assert_game_gate_rejects(&missing_uv, "invalid_derived_binding");

        let mut unknown_link_image = game_binding();
        unknown_link_image["outputs"]["collision"]["derivation"]["materials"]["channel_links"][0]
            ["image"] = json!("missing-image");
        assert_game_gate_rejects(&unknown_link_image, "invalid_derived_binding");

        let mut unknown_derive_check = game_binding();
        unknown_derive_check["outputs"]["lod"]["derivation"]["derive_checks"]["forged"] =
            json!(true);
        assert_game_gate_rejects(&unknown_derive_check, "wrong_derivation_checks");

        let mut unknown_verify_check = game_binding();
        unknown_verify_check["outputs"]["collision"]["derivation"]["verify_checks"]["forged"] =
            json!(true);
        assert_game_gate_rejects(&unknown_verify_check, "wrong_derivation_checks");

        let mut forged_readback = game_binding();
        forged_readback["outputs"]["collision"]["derivation"]["readback"]["artifact_sha256"] =
            json!("f".repeat(64));
        assert_game_gate_rejects(&forged_readback, "wrong_derivation_readback");

        let mut swapped_roles = game_binding();
        let lod_path = swapped_roles["outputs"]["lod"]["path"].clone();
        let collision_path = swapped_roles["outputs"]["collision"]["path"].clone();
        swapped_roles["outputs"]["lod"]["path"] = collision_path;
        swapped_roles["outputs"]["collision"]["path"] = lod_path;
        assert!(!game_gate(&swapped_roles).passed);
    }

    #[test]
    fn game_derived_collision_recomputes_class_denominators_and_requires_real_hits() {
        let valid = game_binding();
        assert!(game_gate(&valid).passed);

        let mut over_ring_holes = game_binding();
        let shell =
            &mut over_ring_holes["outputs"]["collision"]["derivation"]["collision_hit"]["parts"][1];
        shell["hole_false_hits"] = json!(23);
        shell["hole_false_hit_ratio"] = json!(23.0 / 244.0);
        let hit = &mut over_ring_holes["outputs"]["collision"]["derivation"]["collision_hit"];
        hit["totals"]["hole_false_hits"] = json!(23);
        hit["mismatch_ratio"] = json!((18.0 + 23.0) / 2400.0);
        hit["hole_false_hit_ratio"] = json!(23.0 / 244.0);
        let gate = game_gate(&over_ring_holes);
        assert!(!gate.passed);
        assert!(
            gate.blocking
                .iter()
                .any(|item| item.status == "wrong_collision_hit"),
            "23/244 ring hole false hits must fail despite 41/2400 summary mismatch: {:?}",
            gate.blocking
        );

        let mut zero_denominator_claim = game_binding();
        zero_denominator_claim["outputs"]["collision"]["derivation"]["collision_hit"]["parts"][0]
            ["hole_false_hit_ratio"] = json!(0.0);
        assert_game_gate_rejects(&zero_denominator_claim, "wrong_collision_hit");

        let mut no_solid_rays = game_binding();
        let parts = no_solid_rays["outputs"]["collision"]["derivation"]["collision_hit"]["parts"]
            .as_array_mut()
            .unwrap();
        for part in parts {
            part["source_hits"] = json!(0);
            part["solid_rays"] = json!(0);
        }
        let gate = game_gate(&no_solid_rays);
        assert!(!gate.passed);
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "wrong_collision_hit"
                && item.message.contains("no solid rays")));

        let mut no_common_hits = game_binding();
        no_common_hits["outputs"]["collision"]["derivation"]["collision_hit"]["parts"][0]
            ["common_hits"] = json!(0);
        let gate = game_gate(&no_common_hits);
        assert!(!gate.passed);
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "wrong_collision_hit"
                && item.message.contains("no common solid hits")));
    }

    #[test]
    fn invalid_plan_duplicate_rule_is_rejected() {
        let binding = binding();
        let parts = vec!["A".to_string(), "B".to_string()];
        let pc = check!(
            "web.raw_triangles",
            "raw-glb",
            "glb",
            Some(0),
            CheckScope::Artifact,
            "triangles",
            json!(12),
            CheckComparison::Equal,
            Some("freeze"),
            "glb_export",
        );
        let invalid = plan(vec![pc.clone(), pc]);
        let ctx = context(&binding, &parts);
        let gate = evaluate_checks(&[], &invalid, &ctx);
        assert!(!gate.passed);
        assert!(gate.blocking.iter().any(|b| b.status == "invalid_plan"));
    }
}
