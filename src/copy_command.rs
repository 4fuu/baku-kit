use crate::asset_copy;
use crate::runtime::protocol::{BkError, CommandResult, Meta};
use crate::runtime::{
    io_error, parse_json_object, resolve_existing_path, resolve_output_path, Config,
};
use crate::studio::hash_file;
use clap::Args;
use serde_json::{json, Value};
use std::{fs, path::PathBuf};

#[derive(Args, Debug)]
pub struct CopyArgs {
    /// Self-contained, extension-free source GLB
    glb: PathBuf,
    /// New .glb file, or .json for convert_basis
    #[arg(long)]
    out: PathBuf,
    /// JSON object, @FILE or - with kind repack_png, merge_materials or convert_basis and its options
    #[arg(long)]
    params: String,
}

pub fn run(config: &Config, args: CopyArgs) -> CommandResult {
    let meta = Meta::new("asset-copy", config.session_override.clone());
    match copy(config, args) {
        Ok(data) => CommandResult::success(meta, data),
        Err(err) => CommandResult::failure(meta, err),
    }
}

fn copy_error(err: asset_copy::Error) -> BkError {
    let mut error = match err.code() {
        "INVALID_PARAMS" | "INVALID_OPTION" | "CLOSED_ASSET_REQUIRED" => {
            BkError::usage(err.code(), err.message())
        }
        _ => BkError::state(err.code(), err.message()),
    }
    .fix_hint(err.hint());
    error.details = err.details().cloned();
    error
}

fn copy(config: &Config, args: CopyArgs) -> Result<Value, BkError> {
    let mut params = parse_json_object(&args.params, "--params", &mut false)?;
    for key in ["parent", "artifact", "out", "action"] {
        if params.get(key).is_some() {
            return Err(BkError::usage(
                "INVALID_OPTION",
                format!("{key} is not an operation option"),
            ));
        }
    }
    let ext = if params["kind"] == "convert_basis" {
        "json"
    } else {
        "glb"
    };
    if args
        .out
        .extension()
        .is_none_or(|s| !s.eq_ignore_ascii_case(ext))
    {
        return Err(BkError::usage(
            "INVALID_PATH",
            format!("Choose a new .{ext} output file"),
        ));
    }
    let exists = || {
        BkError::state(
            "OUTPUT_EXISTS",
            format!("{} already exists", args.out.display()),
        )
    };
    if fs::symlink_metadata(&args.out).is_ok() {
        return Err(exists());
    }
    let out = resolve_output_path(config, &args.out)?;
    let parent = resolve_existing_path(&args.glb)?;
    if !parent.is_file() {
        return Err(BkError::usage(
            "INVALID_PATH",
            "Expected a regular GLB file",
        ));
    }
    let identity = hash_file(&parent)?;
    params["parent"] = json!({"path": parent, "sha256": identity.0, "bytes": identity.1});
    let dir = out
        .parent()
        .ok_or_else(|| BkError::usage("INVALID_PATH", "Missing output directory"))?;
    let work = tempfile::tempdir_in(dir)
        .map_err(|e| io_error(format!("Cannot stage a copy in {}: {e}", dir.display())))?;
    let staged = work.path().join(format!("copy.{ext}"));
    params["out"] = json!(staged);
    let mut report = asset_copy::derive(&params).map_err(copy_error)?;
    if report["status"] == "applied" {
        let (sha, bytes) = hash_file(&staged)?;
        params.as_object_mut().unwrap().remove("out");
        params["artifact"] = json!({"path": staged, "sha256": sha, "bytes": bytes});
        let mut verified = asset_copy::verify(&params).map_err(copy_error)?;
        for key in ["artifact", "checks", "measurements", "mapping"] {
            report[key] = verified[key].take();
        }
        report["artifact"]["path"] = json!(out);
        report["artifact"]["digest_source"] = json!("file");
    }
    if hash_file(&parent)? != identity {
        return Err(BkError::state(
            "PARENT_CHANGED",
            "Source changed during verification",
        ));
    }
    report["parent"]["digest_source"] = json!("file");
    if report["status"] == "applied" {
        fs::hard_link(&staged, &out).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => exists(),
            _ => io_error(format!("Cannot publish {}: {e}", out.display())),
        })?;
    }
    Ok(report)
}
