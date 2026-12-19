use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

use crate::runtime::EXPECTED_BA_VERSION;

use super::profiles::{
    GAME_MAX_TEXTURE_PX, GAME_MAX_TRIANGLES, PINNED_BAKU_COMMIT, PINNED_BLENDER_VERSION,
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
        _ => None,
    }
}

fn integrated_derived_role(role: &str) -> bool {
    matches!(role, "lod" | "collision")
}

fn unintegrated_derived_role(role: &str) -> bool {
    matches!(role, "render")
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

    const PARAMETERS: &str = "wrong_derivation_parameters";
    let parameters = required_object(
        derivation.get("parameters").unwrap_or(&Value::Null),
        PARAMETERS,
        "derivation.parameters",
    )?;
    if parameters.get("action").and_then(Value::as_str) != Some("derive")
        || parameters.get("kind").and_then(Value::as_str) != Some(role)
        || parameters.get("method").and_then(Value::as_str) != Some("ba.mesh.decimate")
        || parameters.get("decimate_type").and_then(Value::as_str) != Some("COLLAPSE")
        || parameters.get("device").and_then(Value::as_str) != Some("CPU")
        || parameters.get("units").and_then(Value::as_str) != Some("meters")
    {
        return Err((
            PARAMETERS,
            format!("derived role '{role}' parameters do not match the optimizer contract"),
        ));
    }
    let ratio = required_f64(parameters, "ratio", PARAMETERS, "parameters")?;
    if ratio <= 0.0 || ratio >= 1.0 {
        return Err((PARAMETERS, "parameters.ratio must be in (0, 1)".into()));
    }
    if required_u64(parameters, "min_part_triangles", PARAMETERS, "parameters")? < 1 {
        return Err((
            PARAMETERS,
            "parameters.min_part_triangles must be positive".into(),
        ));
    }
    for flag in [
        "preserve_boundaries",
        "preserve_sharp",
        "preserve_uv_seams",
        "weld_duplicate_vertices",
    ] {
        if parameters.get(flag).and_then(Value::as_bool).is_none() {
            return Err((PARAMETERS, format!("parameters.{flag} must be boolean")));
        }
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
    if bounds_ratio <= 0.0 || bounds_ratio > 1.0 || surface_ratio <= 0.0 || surface_ratio > 1.0 {
        return Err((PARAMETERS, "derived error ratios must be in (0, 1]".into()));
    }
    if role == "lod" {
        if parameters.get("level").and_then(Value::as_u64) != Some(1) {
            return Err((PARAMETERS, "LOD parameters.level must be 1".into()));
        }
    } else if parameters
        .get("level")
        .is_some_and(|value| !value.is_null())
    {
        return Err((
            PARAMETERS,
            "collision parameters.level must be absent or null".into(),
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
    let tool_blender = required_str(tool, "blender", TOOL, "derivation.tool")?;
    if tool_version != identity_version
        || tool_commit != identity_commit
        || tool_blender != identity_blender
    {
        return Err((
            TOOL,
            format!(
                "derivation.tool must match the actual freeze runtime identity (Baku {identity_version}/{identity_commit}, Blender {identity_blender})"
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
    if actual_texture_px > max_texture_px || !texture_budget_met || !texture_count_matches_edge {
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
    let bounds = required_object(
        errors.get("bounds").unwrap_or(&Value::Null),
        ERROR,
        "derivation.errors.bounds",
    )?;
    let bounds_max = required_f64(bounds, "max_error_m", ERROR, "derivation.errors.bounds")?;
    let bounds_tolerance = required_f64(bounds, "tolerance_m", ERROR, "derivation.errors.bounds")?;
    if bounds_max < 0.0
        || bounds_tolerance <= 0.0
        || !close_enough(bounds_tolerance, bounds_ratio * source_diagonal, 1e-6)
        || bounds_max > bounds_tolerance
        || bounds.get("within_tolerance").and_then(Value::as_bool) != Some(true)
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
    if surface_max < 0.0
        || surface_rms < 0.0
        || surface_rms > surface_max + 1e-12
        || surface_tolerance <= 0.0
        || !close_enough(surface_tolerance, surface_ratio * source_diagonal, 1e-6)
        || surface_max > surface_tolerance
        || surface.get("within_tolerance").and_then(Value::as_bool) != Some(true)
    {
        return Err((
            ERROR,
            "derivation surface error exceeds or misstates the bound tolerance".into(),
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
        } else if unintegrated_derived_role(&check.role) {
            if !check
                .parent_role
                .as_deref()
                .is_some_and(|parent| plan.outputs.contains(&parent.to_string()))
            {
                return Err(format!(
                    "planned derived check '{}' must have a planned output parent role",
                    check.rule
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
                if matches!(role, "glb" | "lod" | "collision") && output_id != source_id {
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
            let valid_lod = if role == "collision" {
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

        if unintegrated_derived_role(&check.role) {
            block(
                &mut blocking,
                &record.rule,
                "unsupported_derived_role",
                format!(
                    "derived role '{}' is not integrated in delivery and cannot pass",
                    check.role
                ),
            );
            counts.fail += 1;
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

    #[test]
    fn unintegrated_render_role_cannot_pass_with_reused_glb_artifact() {
        let binding = binding_with_outputs(json!({
            "glb": {
                "format": "glb", "lod": 0, "path": "web/asset.glb",
                "sha256": "c".repeat(64), "bytes": 30,
                "parent_role": "freeze", "parent_sha256": "b".repeat(64),
            },
        }));
        let parts = vec!["A".to_string(), "B".to_string()];
        let mut plan = CheckPlan {
            schema: CHECK_PLAN_SCHEMA.into(),
            policy_version: POLICY_VERSION.into(),
            profile: "product".into(),
            outputs: vec!["glb".into()],
            target_parts: parts.clone(),
            checks: vec![check!(
                "product.fixed_closeup",
                "product",
                "render",
                None,
                CheckScope::Artifact,
                "renders",
                json!(1),
                CheckComparison::GreaterOrEqual,
                Some("glb"),
                "render_from_reopened_glb",
            )],
        };
        let glb = &binding["outputs"]["glb"];
        let artifact = json!({
            "role": "render",
            "lod": Value::Null,
            "path": glb["path"],
            "sha256": glb["sha256"],
            "bytes": glb["bytes"],
            "parent_sha256": glb["sha256"],
            "transform": {
                "kind": "render_from_reopened_glb",
                "runtime_version": "ba test",
            },
            "part_mapping": parts.iter().map(|part| json!({
                "source_id": part,
                "output_id": part,
            })).collect::<Vec<_>>(),
        });
        let mut record = CheckRecord::required(
            "product",
            "product.fixed_closeup",
            CheckMeasurement::new(json!(1), "renders", json!(1)),
            json!({
                "binding": binding,
                "part_scope": {"parts": parts, "complete": true},
                "measurement": {
                    "role": "render",
                    "lod": Value::Null,
                    "artifact": artifact,
                },
            }),
            true,
            "forged render count reusing GLB artifact",
        );
        record.role = Some("render".into());
        record.scope = Some("artifact".into());
        let gate = evaluate_checks(&[record.clone()], &plan, &context(&binding, &parts));
        assert!(!gate.passed);
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "unsupported_derived_role"));

        plan.outputs = vec!["glb".into(), "render".into()];
        let mut fake_binding = binding;
        fake_binding["outputs"]["render"] = json!({
            "format": "glb",
            "lod": 0,
            "path": "web/asset.glb",
            "sha256": "c".repeat(64),
            "bytes": 30,
        });
        record.evidence["binding"] = fake_binding.clone();
        let gate = evaluate_checks(&[record], &plan, &context(&fake_binding, &parts));
        assert!(!gate.passed);
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "invalid_plan"));
        assert!(gate
            .blocking
            .iter()
            .any(|item| item.status == "unsupported_output_role"));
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
        let mut parameters = json!({
            "action": "derive",
            "kind": kind,
            "ratio": if kind == "lod" { 0.5 } else { 0.2 },
            "min_part_triangles": 16,
            "preserve_boundaries": true,
            "preserve_sharp": true,
            "preserve_uv_seams": true,
            "weld_duplicate_vertices": true,
            "max_bounds_error_ratio": bounds_ratio,
            "max_surface_error_ratio": surface_ratio,
            "method": "ba.mesh.decimate",
            "decimate_type": "COLLAPSE",
            "device": "CPU",
            "units": "meters",
        });
        if kind == "lod" {
            parameters["level"] = json!(1);
        }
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
            "parameters": parameters,
            "tool": {
                "script": "baku-kit/optimize/1",
                "schema": "bk.optimize/1",
                "runtime_version": "0.7.5",
                "runtime_commit": "9664773",
                "blender": "5.3.0",
                "device": "CPU",
                "gpu_enabled": false,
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
                "max_surface_error_ratio": surface_ratio,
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
                "missing": [],
            },
            "errors": {
                "triangles_removed": removed,
                "kept_ratio": kept_ratio,
                "geometry_changed": true,
                "duplicate_of_parent": false,
                "bounds": {
                    "max_error_m": 0.00016484,
                    "tolerance_m": bounds_ratio * diagonal,
                    "within_tolerance": true,
                },
                "surface": {
                    "max_error_m": 0.0012692,
                    "rms_error_m": 0.00028084,
                    "tolerance_m": surface_ratio * diagonal,
                    "within_tolerance": true,
                },
            },
        });
        if kind == "lod" {
            derivation["chain"] = json!([
                {
                    "role": "glb",
                    "lod": 0,
                    "path": "web/asset.glb",
                    "sha256": base_sha,
                    "bytes": 146_904,
                    "triangles": source_triangles,
                },
                {
                    "role": "lod",
                    "lod": 1,
                    "path": artifact_path,
                    "sha256": artifact_sha,
                    "bytes": artifact_bytes,
                    "triangles": artifact_triangles,
                },
            ]);
        }
        derivation
    }

    fn game_binding() -> Value {
        let base_sha = "c".repeat(64);
        let lod_sha = "d".repeat(64);
        let collision_sha = "e".repeat(64);
        let lod_derivation = valid_derivation(
            "lod",
            &base_sha,
            &lod_sha,
            "game/lod1.glb",
            27_980,
            1_036,
            2_060,
        );
        let collision_derivation = valid_derivation(
            "collision",
            &base_sha,
            &collision_sha,
            "game/collision.glb",
            14_472,
            422,
            2_060,
        );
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
            "lod": {
                "format": "glb",
                "lod": 1,
                "path": "game/lod1.glb",
                "sha256": lod_sha,
                "bytes": 27_980,
                "units": "meters",
                "parent_role": "glb",
                "parent_sha256": base_sha,
                "derivation": lod_derivation,
            },
            "collision": {
                "format": "glb",
                "lod": Value::Null,
                "path": "game/collision.glb",
                "sha256": collision_sha,
                "bytes": 14_472,
                "units": "meters",
                "parent_role": "glb",
                "parent_sha256": base_sha,
                "derivation": collision_derivation,
            },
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

    #[test]
    fn game_derived_texture_budget_requires_measured_edge_verdict_and_verified_zero() {
        let mut zero_textures = game_binding();
        for role in ["lod", "collision"] {
            zero_textures["outputs"][role]["derivation"]["budget"]["actual_texture_px"] = json!(0);
            zero_textures["outputs"][role]["derivation"]["budget"]["texture_count"] = json!(0);
            zero_textures["outputs"][role]["derivation"]["budget"]["texture_budget_met"] =
                json!(true);
        }
        let gate = game_gate(&zero_textures);
        assert!(
            gate.passed,
            "verified zero texture evidence blocked: {:?}",
            gate.blocking
        );

        let mut at_limit = game_binding();
        for role in ["lod", "collision"] {
            at_limit["outputs"][role]["derivation"]["budget"]["actual_texture_px"] =
                json!(GAME_MAX_TEXTURE_PX);
            at_limit["outputs"][role]["derivation"]["budget"]["texture_count"] = json!(2);
            at_limit["outputs"][role]["derivation"]["budget"]["texture_budget_met"] = json!(true);
        }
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
