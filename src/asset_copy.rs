//! Independent optimized copy helpers for Phase 3.
//!
//! First-sample operations are split by responsibility into `common`, `merge`,
//! `png` and `basis` submodules. The module is pure Rust and uses only the
//! existing `image` and `serde_json` dependencies. It contains no SHA-256
//! implementation: delivery computes and binds file digests and bytes, while
//! this module validates caller-supplied identity formats and reads real files.
//!
//! Both `derive` and `verify` accept only embedded self-contained GLBs with no
//! external buffers/images and no extensions. `verify` consumes only the
//! authorized operation parameters and the actual parent/child files; it never
//! consumes a full derive report as proof and recomputes all published facts.

#[path = "asset_copy/basis.rs"]
mod basis;
#[path = "asset_copy/common.rs"]
pub(crate) mod common;
#[path = "asset_copy/merge.rs"]
mod merge;
#[path = "asset_copy/png.rs"]
mod png;

use common::*;
pub use common::{Error, COORDINATE_MANIFEST_SCHEMA, DERIVE_SCHEMA, MESH_SCHEMA, VERIFY_SCHEMA};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

fn authorized_json(kind: Kind, obj: &serde_json::Map<String, Value>) -> Value {
    match kind {
        Kind::MergeMaterials => json!({
            "kind": "merge_materials",
            "closed_asset": true,
            "merge_groups": obj.get("merge_groups").cloned().unwrap_or(Value::Null)
        }),
        Kind::RepackPng => json!({
            "kind": "repack_png",
            "targets": obj.get("targets").cloned().unwrap_or(Value::Null)
        }),
        Kind::ConvertBasis => json!({
            "kind": "convert_basis",
            "target": obj.get("target").cloned().unwrap_or(Value::Null)
        }),
    }
}

fn finish_output(
    parent_path: &Path,
    parent_bytes: &[u8],
    out_path: &Path,
    output: Option<Vec<u8>>,
) -> Result<()> {
    let Some(bytes) = output else {
        return Ok(());
    };
    write_fresh(out_path, &bytes)?;
    let after = match fs::read(parent_path) {
        Ok(bytes) => bytes,
        Err(err) => {
            let _ = fs::remove_file(out_path);
            return Err(Error::new(
                "PARENT_READ_FAILED",
                format!("cannot reread parent after write: {err}"),
                "Keep the parent path readable; outputs are removed when parent preservation cannot be checked.",
            ));
        }
    };
    if after != parent_bytes {
        let _ = fs::remove_file(out_path);
        return Err(Error::new(
            "PARENT_CHANGED",
            "parent file changed during asset-copy operation",
            "Never modify or alias the direct parent; use fresh output paths.",
        ));
    }
    Ok(())
}

/// Derive one independent optimized copy from a direct embedded self-contained parent.
pub fn derive(params: &Value) -> Result<Value> {
    let obj = require_object(params, "derive params")?;
    check_action(obj, "derive")?;
    let kind = Kind::parse(
        obj.get("kind")
            .ok_or_else(|| invalid_params("kind is required"))?,
    )?;
    match kind {
        Kind::MergeMaterials => merge::allowed_derive_keys(obj)?,
        Kind::RepackPng => png::allowed_derive_keys(obj)?,
        Kind::ConvertBasis => basis::allowed_derive_keys(obj)?,
    }
    let parent_spec = parse_identity(
        obj.get("parent")
            .ok_or_else(|| invalid_params("parent is required"))?,
        "parent",
    )?;
    let out_str = obj
        .get("out")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_params("out is required"))?;
    let (parent_path, parent_bytes) = read_file(&parent_spec, "parent")?;
    let out_path = fresh_output_path(out_str, &parent_path)?;
    let (report, output) = match kind {
        Kind::MergeMaterials => {
            merge::derive(obj, &parent_spec, &parent_path, &parent_bytes, out_str)?
        }
        Kind::RepackPng => png::derive(obj, &parent_spec, &parent_path, &parent_bytes, out_str)?,
        Kind::ConvertBasis => {
            basis::derive(obj, &parent_spec, &parent_path, &parent_bytes, out_str)?
        }
    };
    finish_output(&parent_path, &parent_bytes, &out_path, output)?;
    Ok(report)
}

/// Independently verify one parent/artifact pair from authorized operation parameters.
pub fn verify(params: &Value) -> Result<Value> {
    let obj = require_object(params, "verify params")?;
    check_action(obj, "verify")?;
    let kind = Kind::parse(
        obj.get("kind")
            .ok_or_else(|| invalid_params("kind is required"))?,
    )?;
    match kind {
        Kind::MergeMaterials => merge::allowed_verify_keys(obj)?,
        Kind::RepackPng => png::allowed_verify_keys(obj)?,
        Kind::ConvertBasis => basis::allowed_verify_keys(obj)?,
    }
    let parent_spec = parse_identity(
        obj.get("parent")
            .ok_or_else(|| invalid_params("parent is required"))?,
        "parent",
    )?;
    let artifact_spec = parse_identity(
        obj.get("artifact")
            .ok_or_else(|| invalid_params("artifact is required"))?,
        "artifact",
    )?;
    let (parent_path, parent_bytes) = read_file(&parent_spec, "parent")?;
    let (artifact_path, artifact_bytes) = read_file(&artifact_spec, "artifact")?;
    let canonical_parent = fs::canonicalize(&parent_path).ok();
    let canonical_artifact = fs::canonicalize(&artifact_path).ok();
    if canonical_parent.is_some() && canonical_parent == canonical_artifact {
        return Err(Error::new(
            "INVALID_OPTION",
            "parent and artifact paths alias the same file",
            "Verify a fresh output copy against its direct parent.",
        ));
    }
    let (checks, measurements, mapping) = match kind {
        Kind::MergeMaterials => {
            let verified = merge::verify_merge_bytes(&parent_bytes, &artifact_bytes, obj)?;
            (verified.checks, verified.measurements, verified.mapping)
        }
        Kind::RepackPng => {
            let verified = png::verify_png_bytes(&parent_bytes, &artifact_bytes, obj)?;
            (verified.checks, verified.measurements, verified.mapping)
        }
        Kind::ConvertBasis => {
            let verified = basis::verify_basis_bytes(&parent_bytes, &artifact_bytes, obj)?;
            (verified.checks, verified.measurements, verified.mapping)
        }
    };
    Ok(json!({
        "schema": VERIFY_SCHEMA,
        "ok": true,
        "action": "verify",
        "read_only": true,
        "changed": false,
        "kind": kind.as_str(),
        "status": "verified",
        "parent": file_summary(&parent_spec, &parent_path, parent_bytes.len()),
        "artifact": file_summary(&artifact_spec, &artifact_path, artifact_bytes.len()),
        "authorized": authorized_json(kind, obj),
        "tool_versions": tool_versions(),
        "mapping": mapping,
        "checks": checks,
        "measurements": measurements
    }))
}
