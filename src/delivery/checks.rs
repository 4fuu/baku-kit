use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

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
        _ => None,
    }
}

fn unintegrated_derived_role(role: &str) -> bool {
    matches!(role, "lod" | "collision" | "render")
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
                if role == "glb" && output_id != source_id {
                    return Err((
                        "invalid_part_mapping",
                        format!(
                            "part_mapping for GLB changed source_id '{source_id}' to '{output_id}'"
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
        for (role, output) in context.binding["outputs"].as_object().into_iter().flatten() {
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
            if output
                .get("lod")
                .and_then(Value::as_u64)
                .is_none_or(|lod| lod > u32::MAX as u64)
            {
                block(
                    &mut blocking,
                    "delivery.binding",
                    "wrong_binding_lod",
                    format!("binding output '{}' has no valid LOD", role),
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
