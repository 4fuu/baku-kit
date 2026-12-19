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
mod game;
mod pipeline;
mod profiles;
mod render;
mod sha256;

#[allow(unused_imports)]
pub use checks::{
    evaluate_checks, gate_json, CheckComparison, CheckContext, CheckCounts, CheckMeasurement,
    CheckPlan, CheckRecord, CheckScope, CheckStatus, GateReport, PlannedCheck, Severity,
    CHECK_PLAN_SCHEMA, CHECK_SCHEMA, POLICY_VERSION, REQUIRED_RULES,
};
#[allow(unused_imports)]
pub use freeze::{freeze_scene, FreezePackage, FreezeRequest, FreezeSource, FREEZE_SCHEMA};
#[allow(unused_imports)]
pub use pipeline::{deliver, DeliverRequest, DELIVERY_SCHEMA};
#[allow(unused_imports)]
pub use profiles::{
    output_formats, print_wall_effective_threshold_mm, profile_json, required_rules,
    DeliveryProfile, PrintValidationRequest, GAME_MAX_TEXTURE_PX, GAME_MAX_TRIANGLES,
    PINNED_BAKU_COMMIT, PINNED_BLENDER_VERSION, PRINT_WALL_EFFECTIVE_MIN_MM,
    PRINT_WALL_NOMINAL_MIN_MM, PRINT_WALL_NUMERIC_TOLERANCE_MM, PROFILE_SCHEMA,
};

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
    /// Phase 3 delivery profile; omitted means the default dual GLB + STL package
    #[arg(long, value_enum, value_name = "PROFILE")]
    pub profile: Option<DeliveryProfile>,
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
        profile: args.profile,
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
            "profile": "default",
            "freeze": {
                "source_path": "freeze/source.blend",
                "source_blend_sha256": "b".repeat(64),
                "source_blend_bytes": 10,
                "input_sha256": "a".repeat(64),
            },
            "outputs": {
                "glb": {"format": "glb", "sha256": "c".repeat(64), "path": "web/asset.glb", "bytes": 1, "lod": 0, "parent_role": "freeze", "parent_sha256": "b".repeat(64)},
                "stl": {"format": "stl", "sha256": "d".repeat(64), "path": "print/asset.stl", "bytes": 1, "lod": 0, "parent_role": "freeze", "parent_sha256": "b".repeat(64)},
            },
        });
        let plan = CheckPlan {
            schema: CHECK_PLAN_SCHEMA.into(),
            policy_version: POLICY_VERSION.into(),
            profile: "default".into(),
            outputs: vec!["glb".into(), "stl".into()],
            target_parts: vec!["shell".into()],
            checks: vec![PlannedCheck {
                rule: "print.single_shell".into(),
                stage: "raw-stl".into(),
                role: "stl".into(),
                lod: Some(0),
                scope: CheckScope::Artifact,
                unit: "connected shells".into(),
                threshold: json!(1),
                comparison: CheckComparison::Equal,
                parent_role: Some("freeze".into()),
                transform_kind: "stl_export".into(),
            }],
        };
        let mut record = CheckRecord::skipped(
            "raw-stl",
            "print.single_shell",
            Some("connected shells"),
            Some(json!(1)),
            json!({"binding": binding}),
            "not measured",
        );
        record.role = Some("stl".into());
        record.lod = Some(0);
        record.scope = Some("artifact".into());
        let records = vec![record];
        let parts = vec!["shell".to_string()];
        let context = CheckContext {
            binding: &binding,
            allowed_parts: &parts,
        };
        let gate = evaluate_checks(&records, &plan, &context);
        assert!(!gate.passed);
        assert_eq!(gate.blocking[0].status, "skipped");
    }
}
