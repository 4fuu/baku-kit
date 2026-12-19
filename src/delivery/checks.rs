use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const CHECK_SCHEMA: &str = "bk.checks/1";
pub const POLICY_VERSION: &str = "bk.delivery.policy/1";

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

impl Severity {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Advisory => "advisory",
        }
    }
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckRecord {
    pub stage: String,
    pub rule: String,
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

    #[cfg(test)]
    pub fn with_part(mut self, part: impl Into<String>) -> Self {
        self.part = Some(part.into());
        self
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

fn binding_valid(binding: &Value) -> bool {
    let Some(object) = binding.as_object() else {
        return false;
    };
    let sha_ok = |value: &Value| {
        value
            .as_str()
            .is_some_and(|text| text.len() == 64 && text.chars().all(|ch| ch.is_ascii_hexdigit()))
    };
    object.get("policy_version").and_then(Value::as_str) == Some(POLICY_VERSION)
        && object
            .get("freeze")
            .is_some_and(|freeze| sha_ok(&freeze["source_blend_sha256"]))
        && object.get("outputs").is_some_and(|outputs| {
            sha_ok(&outputs["glb"]["sha256"]) && sha_ok(&outputs["stl"]["sha256"])
        })
}

pub fn evaluate_checks(
    records: &[CheckRecord],
    required_rules: &[String],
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
    if !binding_valid(context.binding) {
        block(
            &mut blocking,
            "delivery.binding",
            "invalid_binding",
            "internal check binding is missing policy version, freeze digest or output digests"
                .into(),
        );
    }
    for record in records {
        match record.status {
            CheckStatus::Pass => counts.pass += 1,
            CheckStatus::Fail => counts.fail += 1,
            CheckStatus::Skipped => counts.skipped += 1,
        }
        match record.severity {
            Severity::Required => counts.required += 1,
            Severity::Advisory => counts.advisory += 1,
        }
        let entry = BlockingCheck {
            rule: record.rule.clone(),
            severity: record.severity,
            status: record.status.as_str().to_string(),
            message: record.message.clone().unwrap_or_else(|| {
                format!(
                    "{} check '{}' is {}",
                    record.severity.as_str(),
                    record.rule,
                    record.status.as_str()
                )
            }),
        };
        if record.severity == Severity::Advisory {
            if record.status != CheckStatus::Pass {
                advisory.push(entry);
            }
            continue;
        }
        if !required_rules.contains(&record.rule) {
            block(
                &mut blocking,
                &record.rule,
                "unknown_rule",
                format!(
                    "required rule '{}' is not an internal delivery rule",
                    record.rule
                ),
            );
            continue;
        }
        if record.status != CheckStatus::Pass {
            blocking.push(entry);
            continue;
        }
        if record.stage.trim().is_empty() || record.rule.trim().is_empty() {
            block(
                &mut blocking,
                &record.rule,
                "insufficient_evidence",
                format!("rule '{}' has an empty stage or rule", record.rule),
            );
            continue;
        }
        if record.measured.as_ref().is_none_or(Value::is_null) {
            block(
                &mut blocking,
                &record.rule,
                "missing_measurement",
                format!("rule '{}' has no measured value", record.rule),
            );
        }
        if record
            .unit
            .as_deref()
            .is_none_or(|unit| unit.trim().is_empty())
        {
            block(
                &mut blocking,
                &record.rule,
                "missing_unit",
                format!("rule '{}' has no unit", record.rule),
            );
        }
        if record.threshold.as_ref().is_none_or(Value::is_null) {
            block(
                &mut blocking,
                &record.rule,
                "missing_threshold",
                format!("rule '{}' has no threshold", record.rule),
            );
        }
        if let Some(part) = &record.part {
            if part.trim().is_empty() || !context.allowed_parts.contains(part) {
                block(
                    &mut blocking,
                    &record.rule,
                    "wrong_part",
                    format!(
                        "rule '{}' references part '{}' outside the frozen scene",
                        record.rule, part
                    ),
                );
            }
        }
        let Some(evidence) = record.evidence.as_object() else {
            block(
                &mut blocking,
                &record.rule,
                "insufficient_evidence",
                format!("rule '{}' has no evidence object", record.rule),
            );
            continue;
        };
        let Some(bound) = evidence.get("binding") else {
            block(
                &mut blocking,
                &record.rule,
                "unbound_evidence",
                format!("rule '{}' evidence has no binding", record.rule),
            );
            continue;
        };
        if bound != context.binding {
            block(
                &mut blocking,
                &record.rule,
                "wrong_binding",
                format!(
                    "rule '{}' evidence is bound to a different freeze or output",
                    record.rule
                ),
            );
        }
        if evidence.len() <= 1 && !matches!(record.rule.as_str(), "delivery.binding") {
            block(
                &mut blocking,
                &record.rule,
                "insufficient_evidence",
                format!("rule '{}' evidence only contains a binding", record.rule),
            );
        }
    }
    let mut unique_rules = Vec::new();
    for rule in required_rules {
        if !unique_rules.contains(rule) {
            unique_rules.push(rule.clone());
        }
    }
    for rule in &unique_rules {
        let required: Vec<&CheckRecord> = records
            .iter()
            .filter(|r| &r.rule == rule && r.severity == Severity::Required)
            .collect();
        if required.is_empty() {
            if !blocking
                .iter()
                .any(|b| &b.rule == rule && b.status == "missing")
            {
                block(
                    &mut blocking,
                    rule,
                    "missing",
                    format!("required internal check '{rule}' is missing"),
                );
            }
        } else if !required.iter().any(|r| r.status == CheckStatus::Pass)
            && !blocking.iter().any(|b| &b.rule == rule)
        {
            block(
                &mut blocking,
                rule,
                "not_passed",
                format!("required internal check '{rule}' has no pass record"),
            );
        }
    }
    counts.blocking = blocking.len();
    GateReport {
        passed: blocking.is_empty(),
        required_rules: unique_rules,
        counts,
        blocking,
        advisory,
    }
}

pub fn gate_json(records: &[CheckRecord], gate: &GateReport, binding: &Value) -> Value {
    json!({
        "schema": CHECK_SCHEMA,
        "policy_version": POLICY_VERSION,
        "binding": binding,
        "records": records,
        "gate": gate,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding() -> Value {
        json!({
            "policy_version": POLICY_VERSION,
            "freeze": {
                "manifest_sha256": "a".repeat(64),
                "source_blend_sha256": "b".repeat(64),
                "dependencies": [],
            },
            "outputs": {
                "glb": {"format": "glb", "lod": 0, "sha256": "c".repeat(64), "bytes": 10},
                "stl": {"format": "stl", "lod": 0, "sha256": "d".repeat(64), "bytes": 20},
            },
        })
    }

    fn context<'a>(binding: &'a Value, parts: &'a [String]) -> CheckContext<'a> {
        CheckContext {
            binding,
            allowed_parts: parts,
        }
    }

    fn track(rule: &str, status: CheckStatus, severity: Severity, binding: &Value) -> CheckRecord {
        CheckRecord {
            stage: "test".into(),
            rule: rule.into(),
            part: None,
            location: None,
            measured: Some(json!(1)),
            unit: Some("count".into()),
            threshold: Some(json!(1)),
            evidence: json!({"case": rule, "binding": binding}),
            status,
            severity,
            message: None,
        }
    }

    #[test]
    fn required_fail_skipped_missing_and_unknown_block() {
        let binding = binding();
        let parts = vec!["shell".to_string()];
        let ctx = context(&binding, &parts);
        let rules = vec!["r.ok".to_string(), "r.rule".to_string()];
        let missing = evaluate_checks(
            &[track(
                "r.ok",
                CheckStatus::Pass,
                Severity::Required,
                &binding,
            )],
            &rules,
            &ctx,
        );
        assert!(!missing.passed);
        assert_eq!(missing.blocking[0].rule, "r.rule");
        assert_eq!(missing.blocking[0].status, "missing");

        for status in [CheckStatus::Fail, CheckStatus::Skipped] {
            let gate = evaluate_checks(
                &[
                    track("r.ok", CheckStatus::Pass, Severity::Required, &binding),
                    track("r.rule", status, Severity::Required, &binding),
                ],
                &rules,
                &ctx,
            );
            assert!(!gate.passed);
            assert!(gate.blocking.iter().any(|b| b.status == status.as_str()));
        }
        let unknown = evaluate_checks(
            &[
                track("r.ok", CheckStatus::Pass, Severity::Required, &binding),
                track("r.rule", CheckStatus::Pass, Severity::Required, &binding),
                track(
                    "foreign.rule",
                    CheckStatus::Pass,
                    Severity::Required,
                    &binding,
                ),
            ],
            &rules,
            &ctx,
        );
        assert!(!unknown.passed);
        assert!(unknown.blocking.iter().any(|b| b.status == "unknown_rule"));
    }

    #[test]
    fn wrong_part_unbound_and_insufficient_evidence_block() {
        let binding = binding();
        let parts = vec!["shell".to_string()];
        let ctx = context(&binding, &parts);
        let rules = vec!["r.ok".to_string()];
        let good = track("r.ok", CheckStatus::Pass, Severity::Required, &binding);
        assert!(evaluate_checks(std::slice::from_ref(&good), &rules, &ctx).passed);

        let wrong_part = good.clone().with_part("not-in-this-scene");
        let gate = evaluate_checks(&[wrong_part], &rules, &ctx);
        assert!(!gate.passed);
        assert!(gate.blocking.iter().any(|b| b.status == "wrong_part"));

        let mut unbound = good.clone();
        unbound.evidence = json!({"case": "r.ok"});
        let gate = evaluate_checks(&[unbound], &rules, &ctx);
        assert!(!gate.passed);
        assert!(gate.blocking.iter().any(|b| b.status == "unbound_evidence"));

        let mut wrong_binding = good.clone();
        let other = json!({"policy_version": POLICY_VERSION, "freeze": {"source_blend_sha256": "e".repeat(64)}, "outputs": {"glb": {"sha256": "f".repeat(64)}, "stl": {"sha256": "a".repeat(64)}}});
        wrong_binding.evidence = json!({"case": "r.ok", "binding": other});
        let gate = evaluate_checks(&[wrong_binding], &rules, &ctx);
        assert!(!gate.passed);
        assert!(gate.blocking.iter().any(|b| b.status == "wrong_binding"));

        let mut missing_measure = good.clone();
        missing_measure.measured = None;
        let gate = evaluate_checks(&[missing_measure], &rules, &ctx);
        assert!(!gate.passed);
        assert!(gate
            .blocking
            .iter()
            .any(|b| b.status == "missing_measurement"));

        let mut thin_evidence = good;
        thin_evidence.evidence = json!({"binding": binding});
        let gate = evaluate_checks(&[thin_evidence], &rules, &ctx);
        assert!(!gate.passed);
        assert!(gate
            .blocking
            .iter()
            .any(|b| b.status == "insufficient_evidence"));
    }

    #[test]
    fn invalid_binding_blocks_even_with_passing_records() {
        let bad = json!({"policy_version": POLICY_VERSION});
        let parts = vec!["shell".to_string()];
        let ctx = context(&bad, &parts);
        let gate = evaluate_checks(
            &[track("r.ok", CheckStatus::Pass, Severity::Required, &bad)],
            &["r.ok".to_string()],
            &ctx,
        );
        assert!(!gate.passed);
        assert!(gate.blocking.iter().any(|b| b.status == "invalid_binding"));
    }
}
