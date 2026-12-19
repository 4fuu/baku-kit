use crate::runtime::protocol::BkError;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

pub const CHECK_SCHEMA: &str = "bk.checks/1";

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
        measured: Value,
        unit: impl Into<String>,
        threshold: Value,
        evidence: Value,
        passed: bool,
        message: impl Into<String>,
    ) -> Self {
        Self {
            stage: stage.into(),
            rule: rule.into(),
            part: None,
            location: None,
            measured: Some(measured),
            unit: Some(unit.into()),
            threshold: Some(threshold),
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

    pub fn validate(&self, index: usize) -> Result<(), BkError> {
        let bad = |message: String| {
            BkError::usage(
                "INVALID_CHECK_REPORT",
                format!("check record {index}: {message}"),
            )
        };
        if self.stage.trim().is_empty() {
            return Err(bad("stage must not be empty".into()));
        }
        if self.rule.trim().is_empty() {
            return Err(bad("rule must not be empty".into()));
        }
        if self.evidence.is_null() {
            return Err(bad("evidence must be present and not null".into()));
        }
        if let Some(measured) = &self.measured {
            if !(measured.is_number() || measured.is_string() || measured.is_array() || measured.is_object()) {
                return Err(bad("measured must be a number, string, array or object".into()));
            }
        }
        Ok(())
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
pub struct ExternalChecks {
    pub records: Vec<CheckRecord>,
    pub required_rules: Vec<String>,
}

pub fn load_external_checks(path: &Path) -> Result<ExternalChecks, BkError> {
    let bytes = fs::read(path).map_err(|err| {
        BkError::new(
            "CHECK_REPORT_NOT_FOUND",
            format!("Could not read check report {}: {err}", path.display()),
            crate::runtime::protocol::EXIT_NOT_FOUND,
        )
    })?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|err| {
        BkError::usage(
            "INVALID_CHECK_REPORT",
            format!("Check report {} is not valid JSON: {err}", path.display()),
        )
    })?;
    let (items, required_rules) = match value {
        Value::Array(items) => (items, Vec::new()),
        Value::Object(map) => {
            if let Some(schema) = map.get("schema").and_then(Value::as_str) {
                if schema != CHECK_SCHEMA {
                    return Err(BkError::usage(
                        "INVALID_CHECK_REPORT",
                        format!(
                            "Check report {} uses schema '{schema}', expected '{CHECK_SCHEMA}'",
                            path.display()
                        ),
                    ));
                }
            }
            let items = map
                .get("checks")
                .and_then(Value::as_array)
                .cloned()
                .ok_or_else(|| {
                    BkError::usage(
                        "INVALID_CHECK_REPORT",
                        format!("Check report {} must contain a checks array", path.display()),
                    )
                })?;
            let mut rules = Vec::new();
            if let Some(raw) = map.get("required_rules") {
                let list = raw.as_array().ok_or_else(|| {
                    BkError::usage(
                        "INVALID_CHECK_REPORT",
                        format!("Check report {} required_rules must be an array", path.display()),
                    )
                })?;
                for item in list {
                    let rule = item.as_str().filter(|rule| !rule.trim().is_empty()).ok_or_else(|| {
                        BkError::usage(
                            "INVALID_CHECK_REPORT",
                            format!(
                                "Check report {} required_rules entries must be nonempty strings",
                                path.display()
                            ),
                        )
                    })?;
                    rules.push(rule.to_string());
                }
            }
            (items, rules)
        }
        _ => {
            return Err(BkError::usage(
                "INVALID_CHECK_REPORT",
                format!(
                    "Check report {} must be an object with checks or an array of check records",
                    path.display()
                ),
            ))
        }
    };
    let mut records = Vec::with_capacity(items.len());
    for (index, item) in items.into_iter().enumerate() {
        let record: CheckRecord = serde_json::from_value(item).map_err(|err| {
            BkError::usage(
                "INVALID_CHECK_REPORT",
                format!("check record {index} in {} is invalid: {err}", path.display()),
            )
        })?;
        record.validate(index)?;
        records.push(record);
    }
    Ok(ExternalChecks {
        records,
        required_rules,
    })
}

pub fn evaluate_checks(records: &[CheckRecord], required_rules: &[String]) -> GateReport {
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
            message: record
                .message
                .clone()
                .unwrap_or_else(|| format!("{} check '{}' is {}", record.severity.as_str(), record.rule, record.status.as_str())),
        };
        match (record.severity, record.status) {
            (Severity::Required, CheckStatus::Pass) => {}
            (Severity::Required, _) => blocking.push(entry),
            (Severity::Advisory, CheckStatus::Pass) => {}
            (Severity::Advisory, _) => advisory.push(entry),
        }
    }
    let mut unique_rules = Vec::new();
    for rule in required_rules {
        if !unique_rules.contains(rule) {
            unique_rules.push(rule.clone());
        }
    }
    for rule in &unique_rules {
        let matching: Vec<&CheckRecord> = records.iter().filter(|r| &r.rule == rule).collect();
        let required: Vec<&&CheckRecord> = matching
            .iter()
            .filter(|r| r.severity == Severity::Required)
            .collect();
        if required.is_empty() {
            let message = if matching.is_empty() {
                format!("required check '{rule}' is missing")
            } else {
                format!("required check '{rule}' is only advisory")
            };
            if !blocking.iter().any(|b| &b.rule == rule && b.status == "missing") {
                blocking.push(BlockingCheck {
                    rule: rule.clone(),
                    severity: Severity::Required,
                    status: "missing".into(),
                    message,
                });
            }
        } else if !required.iter().any(|r| r.status == CheckStatus::Pass) {
            let already = blocking.iter().any(|b| &b.rule == rule);
            if !already {
                blocking.push(BlockingCheck {
                    rule: rule.clone(),
                    severity: Severity::Required,
                    status: "not_passed".into(),
                    message: format!("required check '{rule}' has no pass record"),
                });
            }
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

pub fn gate_json(records: &[CheckRecord], gate: &GateReport) -> Value {
    json!({
        "schema": CHECK_SCHEMA,
        "records": records,
        "gate": gate,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(rule: &str, status: CheckStatus, severity: Severity) -> CheckRecord {
        CheckRecord {
            stage: "test".into(),
            rule: rule.into(),
            part: None,
            location: None,
            measured: Some(json!(1)),
            unit: Some("count".into()),
            threshold: Some(json!(1)),
            evidence: json!({"case": rule}),
            status,
            severity,
            message: None,
        }
    }

    #[test]
    fn required_fail_and_skipped_block_but_advisory_does_not() {
        let rules = vec!["r.ok".to_string(), "r.rule".to_string()];
        let pass = evaluate_checks(
            &[track("r.ok", CheckStatus::Pass, Severity::Required)],
            &rules,
        );
        assert!(!pass.passed);
        assert_eq!(pass.blocking.len(), 1);
        assert_eq!(pass.blocking[0].rule, "r.rule");
        assert_eq!(pass.blocking[0].status, "missing");

        for status in [CheckStatus::Fail, CheckStatus::Skipped] {
            let gate = evaluate_checks(
                &[
                    track("r.ok", CheckStatus::Pass, Severity::Required),
                    track("r.rule", status, Severity::Required),
                ],
                &rules,
            );
            assert!(!gate.passed);
            assert_eq!(gate.blocking.len(), 1);
            assert_eq!(gate.blocking[0].status, status.as_str());
        }

        let advisory = evaluate_checks(
            &[
                track("r.ok", CheckStatus::Pass, Severity::Required),
                track("r.rule", CheckStatus::Skipped, Severity::Required),
                track("extra", CheckStatus::Fail, Severity::Advisory),
            ],
            &rules,
        );
        assert!(!advisory.passed);
        assert_eq!(advisory.advisory.len(), 1);

        let all_pass = evaluate_checks(
            &[
                track("r.ok", CheckStatus::Pass, Severity::Required),
                track("r.rule", CheckStatus::Pass, Severity::Required),
                track("extra", CheckStatus::Fail, Severity::Advisory),
            ],
            &rules,
        );
        assert!(all_pass.passed);
        assert_eq!(all_pass.blocking.len(), 0);
        assert_eq!(all_pass.advisory.len(), 1);
    }

    #[test]
    fn advisory_pass_does_not_satisfy_a_required_rule() {
        let gate = evaluate_checks(
            &[track("r.rule", CheckStatus::Pass, Severity::Advisory)],
            &["r.rule".to_string()],
        );
        assert!(!gate.passed);
        assert!(gate.blocking[0].message.contains("only advisory"));
    }
}
