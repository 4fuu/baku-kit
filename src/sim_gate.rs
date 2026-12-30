use serde_json::Value;

#[derive(Debug)]
pub struct SimGateDecision {
    pub allowed: bool,
    pub code: Option<String>,
    pub live_cpu_fallback: bool,
    pub message: String,
    pub remediation: Vec<String>,
}

pub fn evaluate_gate_report(
    report: &Value,
    purpose: &str,
    device: &str,
    allow_live_cpu: bool,
) -> SimGateDecision {
    let deny = |code: &str, message: &str| SimGateDecision {
        allowed: false,
        code: Some(code.into()),
        live_cpu_fallback: false,
        message: message.into(),
        remediation: if code == "UNBAKED_SIMULATION" {
            vec![
                "Run bk sim bake before rendering or delivery.".into(),
                "For preview only, request --device CPU with allow_live_cpu: true.".into(),
            ]
        } else {
            vec!["Check bk sim verify and rebake with bk sim bake.".into()]
        },
    };
    let invalid = || {
        deny(
            "INVALID_SIM_GATE",
            "Simulation check failed or was incomplete.",
        )
    };
    let Some(issues) = report["issues"].as_array() else {
        return invalid();
    };
    if issues.iter().any(|i| i["code"] == "STALE_SIMULATION_CACHE") {
        return deny(
            "STALE_SIMULATION_CACHE",
            "Simulation inputs or caches changed.",
        );
    }
    if report["ok"] != true || issues.iter().any(|i| i["code"] != "UNBAKED_SIMULATION") {
        return invalid();
    }
    let live = !issues.is_empty();
    if live && !(device == "CPU" && purpose == "preview" && allow_live_cpu) {
        return deny("UNBAKED_SIMULATION", "Simulation needs a baked cache.");
    }
    if report["blocked"] == true
        || report["allowed"] == false
        || (!live && report["valid"] == false)
    {
        return invalid();
    }
    SimGateDecision {
        allowed: true,
        code: None,
        live_cpu_fallback: live,
        message: if live {
            "Unbaked simulation is using live CPU evaluation for preview only; bake with bk sim bake before final render or delivery."
        } else {
            "Simulation caches verified."
        }.into(),
        remediation: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn clean() {
        let d = evaluate_gate_report(&json!({"ok":true,"issues":[]}), "render", "GPU", false);
        assert!(d.allowed && !d.live_cpu_fallback && d.code.is_none());
    }

    #[test]
    fn unbaked_requires_explicit_cpu_preview() {
        let report = json!({"ok":true,"allowed":true,"issues":[{"code":"UNBAKED_SIMULATION"}]});
        for (purpose, device, live) in [
            ("preview", "GPU", true),
            ("preview", "AUTO", true),
            ("preview", "CPU", false),
            ("render", "CPU", true),
            ("delivery", "CPU", true),
        ] {
            let d = evaluate_gate_report(&report, purpose, device, live);
            assert!(!d.allowed && !d.live_cpu_fallback);
            assert_eq!(d.code.as_deref(), Some("UNBAKED_SIMULATION"));
            for path in ["bk sim bake", "CPU"] {
                assert!(d.remediation.iter().any(|s| s.contains(path)));
            }
        }
        let d = evaluate_gate_report(&report, "preview", "CPU", true);
        assert!(d.allowed && d.live_cpu_fallback && d.message.contains("preview only"));
    }

    #[test]
    fn stale_overrides_forged_permission_and_unbaked() {
        let report = json!({"ok":true,"allowed":true,"issues":[{"code":"UNBAKED_SIMULATION"},{"code":"STALE_SIMULATION_CACHE"}]});
        for purpose in ["delivery", "preview", "render"] {
            let d = evaluate_gate_report(&report, purpose, "CPU", true);
            assert!(!d.allowed && !d.live_cpu_fallback);
            assert_eq!(d.code.as_deref(), Some("STALE_SIMULATION_CACHE"));
        }
    }

    #[test]
    fn failed_or_incomplete_checks_never_allow_output() {
        for report in [
            json!({"ok":false,"issues":[]}),
            json!({"ok":true}),
            json!({"ok":true,"issues":[{}]}),
            json!({"ok":true,"blocked":true,"issues":[]}),
        ] {
            assert!(!evaluate_gate_report(&report, "preview", "CPU", true).allowed);
        }
    }
}
