//! Phase 3 delivery core: lock-scoped freezing, dependency capture, format
//! export/readback verification, check gating and atomic package publishing.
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
//!     publishes a web GLB + print STL package atomically, retaining
//!     diagnostics on blocked or failed runs without touching the old output.
//!   - `scripts/delivery.js` exposes inspect, relocate, verify, export_stl and
//!     import_stl actions to Baku scripts.
//!   - `evaluate_checks` / `load_external_checks` implement the shared check
//!     record schema and required-check gate used by later validation, UV,
//!     material and optimization scripts.

mod checks;
mod common;
mod formats;
mod freeze;
mod pipeline;
mod sha256;

#[allow(unused_imports)]
pub use checks::{
    evaluate_checks, gate_json, load_external_checks, CheckCounts, CheckRecord, CheckStatus,
    ExternalChecks, GateReport, Severity, CHECK_SCHEMA, REQUIRED_RULES,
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
    /// Output delivery package directory (replaced atomically only after all checks pass)
    pub out: PathBuf,
    /// Freeze the tip of this committed branch instead of the live session
    #[arg(long, conflicts_with = "revision")]
    pub branch: Option<String>,
    /// Freeze this committed revision instead of the live session
    #[arg(long, conflicts_with = "branch")]
    pub revision: Option<String>,
    /// Additional check report JSON files (bk.checks/1) from validation/UV/material scripts
    #[arg(long = "check-report")]
    pub check_reports: Vec<PathBuf>,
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
        check_reports: args.check_reports,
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
    fn required_gate_rejects_skipped_external_check() {
        let records = vec![CheckRecord {
            stage: "validation".into(),
            rule: "validation.wall_thickness".into(),
            part: Some("shell".into()),
            location: None,
            measured: None,
            unit: Some("mm".into()),
            threshold: Some(json!(2.0)),
            evidence: json!({"reason": "not implemented"}),
            status: CheckStatus::Skipped,
            severity: Severity::Required,
            message: None,
        }];
        let gate = evaluate_checks(&records, &[]);
        assert!(!gate.passed);
        assert_eq!(gate.blocking.len(), 1);
        assert_eq!(gate.blocking[0].status, "skipped");
    }
}
