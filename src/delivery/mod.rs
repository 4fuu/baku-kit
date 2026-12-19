//! Phase 3 delivery core: lock-scoped freezing, dependency capture, format
//! export/readback verification, bound internal check gating and new-directory
//! package publishing.
//!
//! CLI wiring contract (owned by the shared CLI module):
//!   - add `mod delivery;` (or `pub mod delivery;`)
//!   - add a `Deliver(delivery::DeliverArgs)` subcommand arm and dispatch it to
//!     `delivery::run(config, args, expected)`; allow the global
//!     `--expect-sequence` flag for `Command::Deliver(_)` instead of rejecting
//!     it as model-only.
//!
//! Public reusable APIs:
//!   - `freeze_scene(&Config, session, &FreezeRequest, dest)` writes a
//!     self-contained freeze directory (source.blend, dependencies/, manifest)
//!     and never overwrites an existing destination.
//!   - `deliver(&Config, session, &DeliverRequest)` stages, verifies and
//!     publishes a web GLB + print STL package to a new directory only using
//!     a platform no-replace directory rename. It never overwrites, moves or
//!     deletes existing paths and retains diagnostics on blocked or failed runs.
//!   - `scripts/delivery.js` exposes inspect, relocate, verify, export_stl and
//!     import_stl actions to Baku scripts.
//!   - `evaluate_checks` with `CheckContext` implements the internal required
//!     check gate bound to one freeze package and its staged outputs. External
//!     check reports are not accepted.

mod checks;
mod common;
mod formats;
mod freeze;
mod pipeline;
mod sha256;

#[allow(unused_imports)]
pub use checks::{
    evaluate_checks, gate_json, CheckContext, CheckCounts, CheckMeasurement, CheckRecord,
    CheckStatus, GateReport, Severity, CHECK_SCHEMA, POLICY_VERSION, REQUIRED_RULES,
};
#[allow(unused_imports)]
pub use freeze::{freeze_scene, FreezePackage, FreezeRequest, FreezeSource, FREEZE_SCHEMA};
#[allow(unused_imports)]
pub use pipeline::{deliver, DeliverRequest, DELIVERY_SCHEMA};

use crate::runtime::commands::with_session;
use crate::runtime::protocol::CommandResult;
use crate::runtime::Config;
use clap::Args;
use std::path::PathBuf;

#[derive(Args, Debug, Clone)]
pub struct DeliverArgs {
    /// New output delivery package directory; existing paths are refused
    pub out: PathBuf,
    /// Freeze the tip of this committed branch instead of the live session
    #[arg(long, conflicts_with = "revision")]
    pub branch: Option<String>,
    /// Freeze this committed revision instead of the live session
    #[arg(long, conflicts_with = "branch")]
    pub revision: Option<String>,
}

pub fn run(config: &Config, args: DeliverArgs, expected_sequence: Option<u64>) -> CommandResult {
    let source = if let Some(branch) = args.branch {
        FreezeSource::branch(branch)
    } else if let Some(revision) = args.revision {
        FreezeSource::revision(revision)
    } else {
        FreezeSource::Live
    };
    let request = DeliverRequest {
        out: args.out,
        source,
        expected_sequence,
    };
    with_session(config, "deliver", move |_adapter, session, meta| {
        let data = deliver(config, session, &request)?;
        Ok(CommandResult::success(meta, data))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn internal_gate_rejects_skipped_rule() {
        let binding = json!({
            "policy_version": POLICY_VERSION,
            "freeze": {"source_blend_sha256": "a".repeat(64)},
            "outputs": {"glb": {"sha256": "b".repeat(64)}, "stl": {"sha256": "c".repeat(64)}},
        });
        let records = vec![CheckRecord {
            stage: "print".into(),
            rule: "print.single_shell".into(),
            part: Some("shell".into()),
            location: None,
            measured: Some(json!(1)),
            unit: Some("shells".into()),
            threshold: Some(json!(1)),
            evidence: json!({"binding": binding, "why": "skipped"}),
            status: CheckStatus::Skipped,
            severity: Severity::Required,
            message: None,
        }];
        let parts = vec!["shell".to_string()];
        let context = CheckContext {
            binding: &binding,
            allowed_parts: &parts,
        };
        let gate = evaluate_checks(&records, &["print.single_shell".to_string()], &context);
        assert!(!gate.passed);
        assert_eq!(gate.blocking.len(), 1);
        assert_eq!(gate.blocking[0].status, "skipped");
    }
}
