use crate::runtime::protocol::{BkError, EXIT_STATE};
use crate::runtime::{io_error, resolve_output_path, Config};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::checks::{
    evaluate_checks, gate_json, CheckComparison, CheckContext, CheckMeasurement, CheckPlan,
    CheckRecord, CheckScope, CheckStatus, PlannedCheck, CHECK_PLAN_SCHEMA, POLICY_VERSION,
    PRINT_WALL_VALIDATION_RULE,
};
use super::common::{
    delivery_action, now_unix_ms, open_blend, run_script, scene_inspection, start_fresh,
    validation_action, with_isolated, write_json, GLB_SCRIPT,
};
use super::formats::{
    bounds_from_json, bounds_match, parse_glb, parse_stl, Bounds, GlbReport, StlReport,
};
use super::freeze::{freeze_scene, FreezeRequest, FreezeSource};
use super::game::{
    build_game_role, GameArtifact, GameRoleInput, GameRoleOutcome, GAME_OPTIMIZATION_SCHEMA,
};
use super::profiles::{
    output_formats, print_wall_effective_threshold_mm, profile_json, required_rules,
    DeliveryProfile, PrintValidationRequest, GAME_COLLISION_PROMISE, GAME_COLLISION_RATIO,
    GAME_LOD1_RATIO, MIB, PRINT_WALL_NOMINAL_MIN_MM, PRINT_WALL_NUMERIC_TOLERANCE_MM,
};
use super::render::{
    build_render_stage, render_transform, reverify_render_stage, RENDER_EVIDENCE_PATH,
    RENDER_PNG_COUNT,
};
use super::sha256;

pub mod bake;

pub const DELIVERY_SCHEMA: &str = "bk.delivery/1";
const GLB_TOLERANCE_M: f64 = 1e-5;
const STL_TOLERANCE_MM: f64 = 1e-3;
const STL_READBACK_TOLERANCE_M: f64 = 1e-5;
const OUTPUT_LOCK_TIMEOUT_MS: u64 = 30_000;

#[cfg(target_os = "linux")]
mod platform_rename {
    use std::ffi::CString;
    use std::io;
    use std::os::raw::{c_char, c_int, c_uint};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    extern "C" {
        fn renameat2(
            olddirfd: c_int,
            oldpath: *const c_char,
            newdirfd: c_int,
            newpath: *const c_char,
            flags: c_uint,
        ) -> c_int;
    }

    const AT_FDCWD: c_int = -100;
    const RENAME_NOREPLACE: c_uint = 1;

    pub(super) fn rename_noreplace(old: &Path, new: &Path) -> io::Result<()> {
        let old = CString::new(old.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
        let new = CString::new(new.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
        // SAFETY: both pointers reference valid NUL-terminated strings for this call.
        let result = unsafe {
            renameat2(
                AT_FDCWD,
                old.as_ptr(),
                AT_FDCWD,
                new.as_ptr(),
                RENAME_NOREPLACE,
            )
        };
        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

#[cfg(target_os = "macos")]
mod platform_rename {
    use std::ffi::CString;
    use std::io;
    use std::os::raw::{c_char, c_int, c_uint};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    extern "C" {
        fn renamex_np(old: *const c_char, new: *const c_char, flags: c_uint) -> c_int;
    }

    const RENAME_EXCL: c_uint = 0x0000_0004;

    pub(super) fn rename_noreplace(old: &Path, new: &Path) -> io::Result<()> {
        let old = CString::new(old.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
        let new = CString::new(new.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
        // SAFETY: both pointers reference valid NUL-terminated strings for this call.
        let result = unsafe { renamex_np(old.as_ptr(), new.as_ptr(), RENAME_EXCL) };
        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod platform_rename {
    use std::io;
    use std::path::Path;

    pub(super) fn rename_noreplace(_old: &Path, _new: &Path) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "atomic no-replace directory rename is not supported on this platform",
        ))
    }
}

#[derive(Debug, Clone)]
pub struct DeliverRequest {
    pub out: PathBuf,
    pub source: FreezeSource,
    pub expected_sequence: Option<u64>,
    pub profile: Option<DeliveryProfile>,
}

#[derive(Debug, Clone)]
struct ProtectedPath {
    kind: String,
    path: PathBuf,
    both_directions: bool,
}

struct OutputLock {
    file: File,
}

impl Drop for OutputLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

fn acquire_output_lock(config: &Config, out: &Path) -> Result<OutputLock, BkError> {
    fs::create_dir_all(&config.locks_dir).map_err(|err| {
        io_error(format!(
            "Could not create lock directory {}: {err}",
            config.locks_dir.display()
        ))
    })?;
    let key = sha256::hash_bytes(out.to_string_lossy().as_bytes());
    let path = config
        .locks_dir
        .join(format!("delivery-{}.lock", &key[..32]));
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|err| {
            io_error(format!(
                "Could not open output lock {}: {err}",
                path.display()
            ))
        })?;
    let timeout_ms = std::env::var("BK_LOCK_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(OUTPUT_LOCK_TIMEOUT_MS);
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(OutputLock { file }),
            Err(TryLockError::WouldBlock) => {
                if started.elapsed() >= Duration::from_millis(timeout_ms) {
                    return Err(BkError::state(
                        "OUTPUT_BUSY",
                        format!(
                            "Another delivery holds the output lock for {}.",
                            out.display()
                        ),
                    )
                    .fix_hint("Wait for the active delivery to finish and retry with a new output directory.")
                    .details(json!({ "output": out.display().to_string(), "lock": path.display().to_string(), "timeout_ms": timeout_ms })));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(TryLockError::Error(err)) => {
                return Err(io_error(format!(
                    "Could not lock output {}: {err}",
                    path.display()
                )))
            }
        }
    }
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

fn canonical_or_normalized(path: &Path) -> PathBuf {
    if let Ok(canonical) = fs::canonicalize(path) {
        return canonical;
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut current = absolute.as_path();
    let mut tail: Vec<OsString> = Vec::new();
    loop {
        if let Ok(canonical) = fs::canonicalize(current) {
            let mut out = canonical;
            for part in tail.iter().rev() {
                out.push(part);
            }
            return lexical_normalize(&out);
        }
        let Some(name) = current.file_name() else {
            break;
        };
        tail.push(name.to_os_string());
        match current.parent() {
            Some(parent) => current = parent,
            None => break,
        }
    }
    lexical_normalize(&absolute)
}

fn protected_from_inventory(inventory: &Value) -> Vec<ProtectedPath> {
    let mut protected = Vec::new();
    let filepath = inventory["filepath"].as_str().unwrap_or("").trim();
    let mut base_dir: Option<PathBuf> = None;
    if !filepath.is_empty() {
        let blend_path = canonical_or_normalized(Path::new(filepath));
        if let Some(parent) = blend_path.parent() {
            base_dir = Some(parent.to_path_buf());
            protected.push(ProtectedPath {
                kind: "source_directory".into(),
                path: parent.to_path_buf(),
                both_directions: true,
            });
        }
        protected.push(ProtectedPath {
            kind: "source_blend".into(),
            path: blend_path,
            both_directions: true,
        });
    }
    for image in inventory["images"].as_array().into_iter().flatten() {
        if image["source"].as_str() != Some("FILE") || image["packed"].as_bool() == Some(true) {
            continue;
        }
        let raw = {
            let raw = image["filepath_raw"].as_str().unwrap_or("");
            if raw.is_empty() {
                image["filepath"].as_str().unwrap_or("")
            } else {
                raw
            }
        };
        if raw.trim().is_empty() {
            continue;
        }
        let candidate = if let Some(relative) = raw.strip_prefix("//") {
            base_dir.as_ref().map(|base| base.join(relative))
        } else if Path::new(raw).is_absolute() {
            Some(PathBuf::from(raw))
        } else {
            base_dir.as_ref().map(|base| base.join(raw))
        };
        if let Some(candidate) = candidate {
            let resolved = canonical_or_normalized(&candidate);
            if let Some(parent) = resolved.parent() {
                protected.push(ProtectedPath {
                    kind: "source_dependency_directory".into(),
                    path: parent.to_path_buf(),
                    both_directions: true,
                });
            }
            protected.push(ProtectedPath {
                kind: "source_dependency".into(),
                path: resolved,
                both_directions: true,
            });
        }
    }
    protected
}

fn protected_from_freeze(manifest: &Value) -> Vec<ProtectedPath> {
    if manifest["source"]["kind"].as_str() != Some("live") {
        return Vec::new();
    }
    let mut protected = protected_from_inventory(&manifest["inventory"]);
    for image in manifest["dependencies"]["images"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if image["storage"].as_str() != Some("file") {
            continue;
        }
        if let Some(resolved) = image["original"]["resolved"].as_str() {
            let path = canonical_or_normalized(Path::new(resolved));
            if let Some(parent) = path.parent() {
                protected.push(ProtectedPath {
                    kind: "source_dependency_directory".into(),
                    path: parent.to_path_buf(),
                    both_directions: true,
                });
            }
            protected.push(ProtectedPath {
                kind: "source_dependency".into(),
                path,
                both_directions: true,
            });
        }
    }
    protected
}

fn collect_protected_paths(
    config: &Config,
    session: &str,
    source: &FreezeSource,
) -> Result<Vec<ProtectedPath>, BkError> {
    let mut protected = vec![
        ProtectedPath {
            kind: "current_working_directory".into(),
            path: canonical_or_normalized(
                &std::env::current_dir()
                    .map_err(|err| io_error(format!("Could not read current directory: {err}")))?,
            ),
            both_directions: false,
        },
        ProtectedPath {
            kind: "bk_home".into(),
            path: canonical_or_normalized(&config.home),
            both_directions: true,
        },
    ];
    if matches!(source, FreezeSource::Live) {
        let adapter = config.adapter()?;
        let inventory = delivery_action(&adapter, session, json!({ "action": "inspect" }), false)?;
        protected.extend(protected_from_inventory(&inventory));
    }
    Ok(protected)
}

fn check_output_path(out: &Path, protected: &[ProtectedPath]) -> Result<(), BkError> {
    if fs::symlink_metadata(out).is_ok() {
        return Err(BkError::state(
            "OUTPUT_EXISTS",
            format!(
                "Output path {} already exists; deliveries publish only to a new directory.",
                out.display()
            ),
        )
        .fix_hint("Choose a new output path; existing directories are never overwritten, moved or deleted.")
        .details(json!({ "output": out.display().to_string() })));
    }
    let normalized = canonical_or_normalized(out);
    let mut conflicts = Vec::new();
    for protected_path in protected {
        let other = canonical_or_normalized(&protected_path.path);
        let conflict = if protected_path.both_directions {
            normalized == other || normalized.starts_with(&other) || other.starts_with(&normalized)
        } else {
            normalized == other || other.starts_with(&normalized)
        };
        if conflict {
            conflicts.push(json!({
                "kind": protected_path.kind,
                "path": other.display().to_string(),
            }));
        }
    }
    if !conflicts.is_empty() {
        return Err(BkError::state(
            "OUTPUT_OVERLAP",
            format!(
                "Output path {} overlaps a protected source, dependency, workspace or BK_HOME path.",
                out.display()
            ),
        )
        .fix_hint("Choose a new directory outside the source, dependency, working, and BK_HOME paths.")
        .details(json!({
            "output": normalized.display().to_string(),
            "conflicts": conflicts,
        })));
    }
    Ok(())
}

fn reject_final_output_symlink(raw: &Path) -> Result<(), BkError> {
    let abs = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|err| io_error(format!("Could not read current directory: {err}")))?
            .join(raw)
    };
    let Some(name) = abs.file_name() else {
        return Ok(());
    };
    let Some(parent) = abs.parent() else {
        return Ok(());
    };
    let candidate = parent.join(name);
    match fs::symlink_metadata(&candidate) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(BkError::state(
            "OUTPUT_EXISTS",
            format!(
                "Output path {} is a symbolic link; deliveries publish only to a new directory.",
                candidate.display()
            ),
        )
        .fix_hint("Choose a new output path; symbolic links and existing paths are never used as delivery targets.")
        .details(json!({
            "output": candidate.display().to_string(),
            "symlink": true,
        }))),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(io_error(format!(
            "Could not inspect output path {}: {err}",
            candidate.display()
        ))),
    }
}

fn publish_new_directory(staging: &Path, out: &Path) -> Result<(), BkError> {
    match platform_rename::rename_noreplace(staging, out) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Err(BkError::state(
            "OUTPUT_EXISTS",
            format!(
                "Output path {} appeared before publication; deliveries publish only to a new directory.",
                out.display()
            ),
        )
        .fix_hint("Choose a new output path; existing directories are never overwritten, moved or deleted.")
        .details(json!({ "output": out.display().to_string() }))),
        Err(err)
            if err.kind() == std::io::ErrorKind::Unsupported
                || matches!(err.raw_os_error(), Some(22 | 38 | 95)) =>
        {
            Err(BkError::state(
                "PUBLISH_UNSUPPORTED",
                format!(
                    "Atomic no-replace publication is not supported for {}.",
                    out.display()
                ),
            )
            .fix_hint("Publish on Linux or macOS, where no-replace directory rename is available."))
        }
        Err(err) => Err(io_error(format!(
            "Could not publish package to new directory {}: {err}",
            out.display()
        ))),
    }
}

fn verify_bound_artifacts(staging: &Path, binding: &Value) -> Result<(), BkError> {
    let mut mismatches = Vec::new();
    let mut check = |label: &str, rel_path: &str, expected_sha: &str, expected_bytes: u64| {
        let path = staging.join(rel_path);
        let actual = sha256::hash_file(&path).ok();
        let ok = actual
            .as_ref()
            .is_some_and(|(sha, bytes)| sha == expected_sha && *bytes == expected_bytes);
        if !ok {
            mismatches.push(json!({
                "label": label,
                "path": rel_path,
                "expected_sha256": expected_sha,
                "expected_bytes": expected_bytes,
                "actual_sha256": actual.as_ref().map(|(sha, _)| sha.clone()),
                "actual_bytes": actual.as_ref().map(|(_, bytes)| *bytes),
            }));
        }
    };
    check(
        "freeze.manifest",
        binding["freeze"]["manifest_path"].as_str().unwrap_or(""),
        binding["freeze"]["manifest_sha256"].as_str().unwrap_or(""),
        binding["freeze"]["manifest_bytes"].as_u64().unwrap_or(0),
    );
    check(
        "freeze.source_blend",
        binding["freeze"]["source_path"].as_str().unwrap_or(""),
        binding["freeze"]["source_blend_sha256"]
            .as_str()
            .unwrap_or(""),
        binding["freeze"]["source_blend_bytes"]
            .as_u64()
            .unwrap_or(0),
    );
    for dependency in binding["freeze"]["dependencies"]
        .as_array()
        .into_iter()
        .flatten()
    {
        check(
            "freeze.dependency",
            dependency["path"].as_str().unwrap_or(""),
            dependency["sha256"].as_str().unwrap_or(""),
            dependency["bytes"].as_u64().unwrap_or(0),
        );
    }
    for (key, output) in binding["outputs"].as_object().into_iter().flatten() {
        check(
            &format!("output.{key}"),
            output["path"].as_str().unwrap_or(""),
            output["sha256"].as_str().unwrap_or(""),
            output["bytes"].as_u64().unwrap_or(0),
        );
        for (index, file) in output["files"].as_array().into_iter().flatten().enumerate() {
            let role = file["role"].as_str().unwrap_or("file");
            check(
                &format!("output.{key}.file[{index}].{role}"),
                file["path"].as_str().unwrap_or(""),
                file["sha256"].as_str().unwrap_or(""),
                file["bytes"].as_u64().unwrap_or(0),
            );
        }
    }
    if !mismatches.is_empty() {
        return Err(BkError::state(
            "DELIVERY_BINDING_MISMATCH",
            "Staged artifacts no longer match the internal check binding.",
        )
        .fix_hint("Retry the delivery; staged files must not change after verification.")
        .details(json!({ "mismatches": mismatches })));
    }
    Ok(())
}

fn verify_publish_bundle(
    staging: &Path,
    plan: &CheckPlan,
    binding: &Value,
    allowed_parts: &[String],
) -> Result<(), BkError> {
    let manifest = super::common::read_json(&staging.join("manifest.json")).map_err(|err| {
        BkError::state(
            "DELIVERY_BINDING_MISMATCH",
            format!(
                "Could not reread staged manifest before publication: {}",
                err.message
            ),
        )
    })?;
    let plan_value = serde_json::to_value(plan).map_err(|err| {
        BkError::state(
            "DELIVERY_BINDING_MISMATCH",
            format!("Could not serialize delivery plan for verification: {err}"),
        )
    })?;
    if manifest["plan"] != plan_value || manifest["binding"] != *binding {
        return Err(BkError::state(
            "DELIVERY_BINDING_MISMATCH",
            "Staged manifest plan or binding changed before publication",
        ));
    }
    let records: Vec<CheckRecord> = serde_json::from_value(manifest["checks"]["records"].clone())
        .map_err(|err| {
        BkError::state(
            "DELIVERY_BINDING_MISMATCH",
            format!("Staged check records cannot be parsed before publication: {err}"),
        )
    })?;
    let context = CheckContext {
        binding,
        allowed_parts,
    };
    let gate = evaluate_checks(&records, plan, &context);
    if !gate.passed {
        return Err(BkError::state(
            "DELIVERY_BINDING_MISMATCH",
            "Staged check plan no longer passes full pre-publish verification",
        )
        .details(json!({ "blocking": gate.blocking })));
    }
    let Some(manifest_outputs) = manifest["outputs"].as_object() else {
        return Err(BkError::state(
            "DELIVERY_BINDING_MISMATCH",
            "Staged manifest has no outputs object",
        ));
    };
    let mut output_keys: Vec<String> = manifest_outputs.keys().cloned().collect();
    output_keys.sort();
    let mut planned_outputs = plan.outputs.clone();
    planned_outputs.sort();
    if output_keys != planned_outputs {
        return Err(BkError::state(
            "DELIVERY_BINDING_MISMATCH",
            format!(
                "Staged outputs {:?} do not match planned outputs {:?}",
                output_keys, planned_outputs
            ),
        ));
    }
    for (key, output) in manifest_outputs {
        let Some(path) = output["path"].as_str() else {
            return Err(BkError::state(
                "DELIVERY_BINDING_MISMATCH",
                format!("Staged output '{key}' has no package path"),
            ));
        };
        let Some(bound) = binding["outputs"].get(key.as_str()) else {
            return Err(BkError::state(
                "DELIVERY_BINDING_MISMATCH",
                format!("Staged output '{key}' is missing from the check binding"),
            ));
        };
        for field in ["format", "path", "sha256", "bytes"] {
            if output[field] != bound[field] {
                return Err(BkError::state(
                    "DELIVERY_BINDING_MISMATCH",
                    format!("Staged output '{key}' field '{field}' differs from the check binding"),
                )
                .details(json!({
                    "output": key,
                    "field": field,
                    "manifest": output[field],
                    "binding": bound[field],
                })));
            }
        }
        if !staging.join(path).is_file() {
            return Err(BkError::state(
                "DELIVERY_BINDING_MISMATCH",
                format!("Staged output file '{path}' is missing before publication"),
            ));
        }
    }
    if !plan.outputs.contains(&"glb".to_string()) && staging.join("web").exists() {
        return Err(BkError::state(
            "DELIVERY_BINDING_MISMATCH",
            "GLB directory exists for a plan that does not produce GLB",
        ));
    }
    if !plan.outputs.contains(&"stl".to_string()) && staging.join("print").exists() {
        return Err(BkError::state(
            "DELIVERY_BINDING_MISMATCH",
            "STL directory exists for a plan that does not produce STL",
        ));
    }
    let has_derived_game_outputs = plan
        .outputs
        .iter()
        .any(|output| output == "lod" || output == "collision");
    if !has_derived_game_outputs && staging.join("game").exists() {
        return Err(BkError::state(
            "DELIVERY_BINDING_MISMATCH",
            "Game optimization directory exists for a plan without LOD/collision outputs",
        ));
    }
    if plan.outputs.iter().any(|output| output == "render") {
        let bound_render = binding["outputs"].get("render").ok_or_else(|| {
            BkError::state(
                "DELIVERY_BINDING_MISMATCH",
                "Plan declares render output but binding has no render artifact",
            )
        })?;
        if manifest_outputs.get("render") != Some(bound_render) {
            return Err(BkError::state(
                "DELIVERY_BINDING_MISMATCH",
                "Staged manifest render output differs from the internal check binding",
            ));
        }
        let bound_glb = binding["outputs"].get("glb").ok_or_else(|| {
            BkError::state(
                "DELIVERY_BINDING_MISMATCH",
                "Plan declares render output but binding has no final GLB",
            )
        })?;
        let glb_sha = bound_glb["sha256"].as_str().ok_or_else(|| {
            BkError::state(
                "DELIVERY_BINDING_MISMATCH",
                "Bound final GLB has no digest for render reverification",
            )
        })?;
        let glb_bytes = bound_glb["bytes"].as_u64().ok_or_else(|| {
            BkError::state(
                "DELIVERY_BINDING_MISMATCH",
                "Bound final GLB has no byte count for render reverification",
            )
        })?;
        reverify_render_stage(staging, bound_render, glb_sha, glb_bytes, allowed_parts)?;
    } else if staging.join("renders").exists() {
        return Err(BkError::state(
            "DELIVERY_BINDING_MISMATCH",
            "Rendered studio directory exists for a plan without a render output",
        ));
    }
    let reports = manifest["reports"].as_object().ok_or_else(|| {
        BkError::state(
            "DELIVERY_BINDING_MISMATCH",
            "Staged manifest has no reports map",
        )
    })?;
    for (label, path) in reports {
        let Some(path) = path.as_str() else {
            return Err(BkError::state(
                "DELIVERY_BINDING_MISMATCH",
                format!("Report '{label}' has no path"),
            ));
        };
        if !staging.join(path).is_file() {
            return Err(BkError::state(
                "DELIVERY_BINDING_MISMATCH",
                format!("Staged report file '{path}' is missing before publication"),
            ));
        }
    }
    let checks_report =
        super::common::read_json(&staging.join("reports/checks.json")).map_err(|err| {
            BkError::state(
                "DELIVERY_BINDING_MISMATCH",
                format!("Could not reread staged checks.json: {}", err.message),
            )
        })?;
    if checks_report["gate"]["passed"].as_bool() != Some(true)
        || checks_report["plan"] != plan_value
        || checks_report["binding"] != *binding
    {
        return Err(BkError::state(
            "DELIVERY_BINDING_MISMATCH",
            "Staged checks report no longer matches the passing plan and binding",
        ));
    }
    Ok(())
}

fn create_run_dir(parent: &Path, prefix: &str) -> Result<PathBuf, BkError> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    for attempt in 0..1000u32 {
        let path = parent.join(format!(
            "{}{}-{}-{}",
            prefix,
            std::process::id(),
            nanos,
            attempt
        ));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(io_error(format!(
                    "Could not create run directory {}: {err}",
                    path.display()
                )))
            }
        }
    }
    Err(io_error("Could not allocate a unique run directory"))
}

fn sanitized_name(raw: &str) -> String {
    let mut out: String = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if out.len() > 40 {
        out.truncate(40);
    }
    if out.is_empty() {
        out = "delivery".into();
    }
    out
}

fn copy_tree(src: &Path, dest: &Path) -> Result<(), BkError> {
    fs::create_dir_all(dest)
        .map_err(|err| io_error(format!("Could not create {}: {err}", dest.display())))?;
    if !src.is_dir() {
        return Ok(());
    }
    let entries = fs::read_dir(src)
        .map_err(|err| io_error(format!("Could not read {}: {err}", src.display())))?;
    for entry in entries {
        let entry =
            entry.map_err(|err| io_error(format!("Could not read directory entry: {err}")))?;
        let path = entry.path();
        let target = dest.join(entry.file_name());
        let metadata = entry
            .metadata()
            .map_err(|err| io_error(format!("Could not inspect {}: {err}", path.display())))?;
        if metadata.is_dir() {
            copy_tree(&path, &target)?;
        } else {
            fs::copy(&path, &target).map_err(|err| {
                io_error(format!(
                    "Could not copy {} to {}: {err}",
                    path.display(),
                    target.display()
                ))
            })?;
        }
    }
    Ok(())
}

fn prepare_work_copy(freeze_dir: &Path, work_dir: &Path) -> Result<PathBuf, BkError> {
    fs::create_dir_all(work_dir)
        .map_err(|err| io_error(format!("Could not create work directory: {err}")))?;
    let dependencies = freeze_dir.join("dependencies");
    if dependencies.is_dir() {
        copy_tree(&dependencies, &work_dir.join("dependencies"))?;
    }
    let work_blend = work_dir.join("source.blend");
    fs::copy(freeze_dir.join("source.blend"), &work_blend)
        .map_err(|err| io_error(format!("Could not copy frozen source for output: {err}")))?;
    Ok(work_blend)
}

fn export_glb(adapter_path: &Path, work_blend: &Path, out: &Path) -> Result<Value, BkError> {
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| io_error(format!("Could not create {}: {err}", parent.display())))?;
    }
    with_isolated(adapter_path, |isolated| {
        open_blend(isolated, work_blend)?;
        let mut report = run_script(
            isolated,
            "x",
            GLB_SCRIPT,
            json!({ "action": "export", "path": out }),
            true,
        )?;
        crate::scene::finish_export_glb(out, &mut report)?;
        if report["action"] != "export" {
            return Err(BkError::state(
                "GLB_EXPORT_FAILED",
                "GLB export script returned an unexpected action",
            ));
        }
        if !out.is_file() {
            return Err(BkError::state(
                "GLB_EXPORT_FAILED",
                format!("GLB export did not produce {}", out.display()),
            ));
        }
        Ok(report)
    })
}

fn export_stl(adapter_path: &Path, work_blend: &Path, out: &Path) -> Result<Value, BkError> {
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| io_error(format!("Could not create {}: {err}", parent.display())))?;
    }
    with_isolated(adapter_path, |isolated| {
        open_blend(isolated, work_blend)?;
        let report = delivery_action(
            isolated,
            "x",
            json!({ "action": "export_stl", "path": out }),
            true,
        )?;
        if report["action"] != "export_stl" {
            return Err(BkError::state(
                "STL_EXPORT_FAILED",
                "STL export script returned an unexpected action",
            ));
        }
        if !out.is_file() {
            return Err(BkError::state(
                "STL_EXPORT_FAILED",
                format!("STL export did not produce {}", out.display()),
            ));
        }
        Ok(report)
    })
}

fn readback_glb(adapter_path: &Path, glb: &Path) -> Result<(Value, Value, Value), BkError> {
    with_isolated(adapter_path, |isolated| {
        start_fresh(isolated)?;
        let import = crate::scene::run_glb_import(isolated, "x", glb, Value::Null)?;
        let geometry = scene_inspection(isolated, "x")?;
        let inventory = delivery_action(isolated, "x", json!({ "action": "inspect" }), false)?;
        Ok((import, geometry, inventory))
    })
}

fn readback_stl(adapter_path: &Path, stl: &Path) -> Result<(Value, Value), BkError> {
    with_isolated(adapter_path, |isolated| {
        start_fresh(isolated)?;
        let import = delivery_action(
            isolated,
            "x",
            json!({ "action": "import_stl", "path": stl }),
            true,
        )?;
        let geometry = scene_inspection(isolated, "x")?;
        Ok((import, geometry))
    })
}

fn raw_diagonal_m(report: &GlbReport) -> f64 {
    report
        .bounds_zup_meters
        .map(|bounds| {
            let dimensions = bounds.dimensions();
            (dimensions[0] * dimensions[0]
                + dimensions[1] * dimensions[1]
                + dimensions[2] * dimensions[2])
                .sqrt()
        })
        .unwrap_or(0.0)
}

fn bounds_difference(a: &Bounds, b: &Bounds) -> f64 {
    let mut diff = 0.0f64;
    for axis in 0..3 {
        diff = diff.max((a.min[axis] - b.min[axis]).abs());
        diff = diff.max((a.max[axis] - b.max[axis]).abs());
    }
    diff
}

fn scaled_bounds(bounds: &Bounds, factor: f64) -> Bounds {
    Bounds {
        min: [
            bounds.min[0] * factor,
            bounds.min[1] * factor,
            bounds.min[2] * factor,
        ],
        max: [
            bounds.max[0] * factor,
            bounds.max[1] * factor,
            bounds.max[2] * factor,
        ],
    }
}

fn parts_by_name(parts: &Value) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    for part in parts.as_array().into_iter().flatten() {
        if let Some(name) = part["name"].as_str() {
            out.insert(name.to_string(), part.clone());
        }
    }
    out
}

fn rewrite_prefix(value: &mut Value, from: &str, to: &str) {
    match value {
        Value::String(text) => {
            if let Some(rest) = text.strip_prefix(from) {
                *text = format!("{to}{rest}");
            }
        }
        Value::Array(items) => {
            for item in items {
                rewrite_prefix(item, from, to);
            }
        }
        Value::Object(map) => {
            for item in map.values_mut() {
                rewrite_prefix(item, from, to);
            }
        }
        _ => {}
    }
}

fn used_materials(inventory: &Value) -> BTreeSet<String> {
    let mut used = BTreeSet::new();
    for object in inventory["objects"].as_array().into_iter().flatten() {
        if object["type"] != "MESH" {
            continue;
        }
        for slot in object["material_slots"].as_array().into_iter().flatten() {
            if let Some(name) = slot["name"].as_str() {
                if !name.is_empty() {
                    used.insert(name.to_string());
                }
            }
        }
        for name in object["data_materials"].as_array().into_iter().flatten() {
            if let Some(name) = name.as_str() {
                if !name.is_empty() {
                    used.insert(name.to_string());
                }
            }
        }
    }
    used
}

fn material_channel_to_gltf(channel: &str) -> Option<&'static str> {
    match channel {
        "Base Color" | "Alpha" => Some("baseColorTexture"),
        "Normal" => Some("normalTexture"),
        "Roughness" | "Metallic" => Some("metallicRoughnessTexture"),
        "Emission Color" | "Emission" => Some("emissiveTexture"),
        _ => None,
    }
}

struct WebIdsAnalysis {
    issues: Vec<Value>,
    id_mismatches: usize,
    hierarchy_mismatches: usize,
    export_ids: Value,
    raw_ids: Value,
    readback_ids: Value,
}

fn analyze_web_ids(
    source_parts: &BTreeMap<String, Value>,
    export_parts: &BTreeMap<String, Value>,
    readback_parts: &BTreeMap<String, Value>,
    readback_geometry_parts: &BTreeMap<String, Value>,
    glb: &GlbReport,
) -> WebIdsAnalysis {
    let mut issues = Vec::new();
    let mut id_mismatches = 0usize;
    let mut hierarchy_mismatches = 0usize;
    let mut seen_ids: BTreeSet<String> = BTreeSet::new();
    let raw_nodes: BTreeMap<String, &super::formats::GlbNode> = glb
        .nodes
        .iter()
        .map(|node| (node.name.clone(), node))
        .collect();

    if export_parts.keys().collect::<Vec<_>>() != source_parts.keys().collect::<Vec<_>>() {
        id_mismatches += 1;
        issues.push(json!({
            "kind": "part_name_set",
            "export_parts": export_parts.keys().collect::<Vec<_>>(),
            "source_parts": source_parts.keys().collect::<Vec<_>>(),
        }));
    }
    for (name, part) in export_parts {
        let id = &part["id"];
        let valid = id.as_str().is_some_and(|text| !text.trim().is_empty());
        if !valid {
            id_mismatches += 1;
            issues.push(json!({ "kind": "invalid_export_id", "name": name, "id": id }));
        } else if !seen_ids.insert(id.as_str().unwrap_or("").to_string()) {
            id_mismatches += 1;
            issues.push(json!({ "kind": "duplicate_export_id", "name": name, "id": id }));
        }
        if let Some(source) = source_parts.get(name) {
            let source_id = &source["id"];
            if source_id.is_string()
                && !source_id.as_str().unwrap_or("").trim().is_empty()
                && source_id != id
            {
                id_mismatches += 1;
                issues.push(json!({
                    "kind": "source_id_changed",
                    "name": name,
                    "source_id": source_id,
                    "export_id": id,
                }));
            }
        }
        let expected_parent = &part["parent"];
        let raw = raw_nodes.get(name);
        match raw {
            Some(node) => {
                let raw_id = node.id.clone().unwrap_or(Value::Null);
                if &raw_id != id {
                    id_mismatches += 1;
                    issues.push(json!({
                        "kind": "raw_id_mismatch",
                        "name": name,
                        "export_id": id,
                        "raw_id": raw_id,
                    }));
                }
                let raw_parent_id = node
                    .parent
                    .as_ref()
                    .and_then(|parent_name| raw_nodes.get(parent_name))
                    .and_then(|parent| parent.id.clone())
                    .unwrap_or(Value::Null);
                if &raw_parent_id != expected_parent {
                    hierarchy_mismatches += 1;
                    issues.push(json!({
                        "kind": "raw_parent_mismatch",
                        "name": name,
                        "export_parent": expected_parent,
                        "raw_parent": raw_parent_id,
                    }));
                }
            }
            None => {
                id_mismatches += 1;
                issues.push(json!({ "kind": "raw_node_missing", "name": name, "id": id }));
            }
        }
        for (label, map) in [
            ("readback_import", readback_parts),
            ("readback_inspect", readback_geometry_parts),
        ] {
            match map.get(name) {
                Some(other) => {
                    if &other["id"] != id {
                        id_mismatches += 1;
                        issues.push(json!({
                            "kind": "readback_id_mismatch",
                            "source": label,
                            "name": name,
                            "export_id": id,
                            "readback_id": other["id"],
                        }));
                    }
                    if &other["parent"] != expected_parent {
                        hierarchy_mismatches += 1;
                        issues.push(json!({
                            "kind": "readback_parent_mismatch",
                            "source": label,
                            "name": name,
                            "export_parent": expected_parent,
                            "readback_parent": other["parent"],
                        }));
                    }
                }
                None => {
                    id_mismatches += 1;
                    issues.push(json!({
                        "kind": "readback_part_missing",
                        "source": label,
                        "name": name,
                    }));
                }
            }
        }
    }
    for duplicate in &glb.duplicate_ids {
        id_mismatches += 1;
        issues.push(json!({ "kind": "raw_duplicate_id", "id": duplicate }));
    }
    let export_ids: Value = export_parts
        .iter()
        .map(|(name, part)| json!({ "name": name, "id": part["id"], "parent": part["parent"] }))
        .collect();
    let raw_ids: Value = glb
        .nodes
        .iter()
        .map(|node| json!({ "name": node.name, "id": node.id, "parent": node.parent }))
        .collect();
    let readback_ids: Value = readback_parts
        .iter()
        .map(|(name, part)| json!({ "name": name, "id": part["id"], "parent": part["parent"] }))
        .collect();
    WebIdsAnalysis {
        issues,
        id_mismatches,
        hierarchy_mismatches,
        export_ids,
        raw_ids,
        readback_ids,
    }
}

struct MaterialAnalysis {
    issues: Vec<Value>,
    parameter_losses: Vec<Value>,
    inactive_parameter_changes: Vec<Value>,
    complex_materials: Vec<String>,
    expected_materials: Vec<String>,
    raw_materials: Vec<String>,
    readback_materials: Vec<String>,
}

fn principled_field_name(socket: &str) -> String {
    match socket {
        "Base Color" => "base_color".into(),
        "Metallic" => "metallic".into(),
        "Roughness" => "roughness".into(),
        "IOR" => "ior".into(),
        "Alpha" => "alpha".into(),
        "Normal" => "normal".into(),
        "Specular IOR Level" => "specular".into(),
        "Transmission Weight" => "transmission".into(),
        "Coat Weight" => "coat".into(),
        "Coat Roughness" => "coat_roughness".into(),
        "Sheen Weight" => "sheen".into(),
        "Sheen Roughness" => "sheen_roughness".into(),
        "Subsurface Weight" => "subsurface".into(),
        "Subsurface Scale" => "subsurface_scale_m".into(),
        "Subsurface Radius" => "subsurface_radius".into(),
        "Emission Color" => "emission_color".into(),
        "Emission Strength" => "emission_strength".into(),
        "Anisotropic" => "anisotropic".into(),
        other => other
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() {
                    ch.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .collect(),
    }
}

fn numeric_parameter_equal(before: f64, after: f64) -> bool {
    before.is_finite()
        && after.is_finite()
        && (before - after).abs() <= 1.0e-6 * before.abs().max(after.abs()).max(1.0)
}

fn comparable_parameter_value(value: &Value) -> bool {
    match value {
        Value::Number(number) => number.as_f64().is_some_and(f64::is_finite),
        Value::Bool(_) => true,
        Value::Array(items) => {
            !items.is_empty()
                && items.len() <= 16
                && items
                    .iter()
                    .all(|item| item.as_f64().is_some_and(f64::is_finite))
        }
        _ => false,
    }
}

fn parameter_values_equal(before: &Value, after: &Value) -> bool {
    if !comparable_parameter_value(before) || !comparable_parameter_value(after) {
        return false;
    }
    match (before, after) {
        (Value::Number(a), Value::Number(b)) => match (a.as_f64(), b.as_f64()) {
            (Some(a), Some(b)) => numeric_parameter_equal(a, b),
            _ => false,
        },
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| parameter_values_equal(x, y))
        }
        _ => false,
    }
}

fn inactive_weight_socket(socket: &str) -> Option<&'static str> {
    match socket {
        "Emission Color" => Some("Emission Strength"),
        "Subsurface Scale" | "Subsurface Radius" | "Subsurface IOR" | "Subsurface Anisotropy" => {
            Some("Subsurface Weight")
        }
        "Coat Roughness" | "Coat IOR" | "Coat Tint" | "Coat Normal" => Some("Coat Weight"),
        "Sheen Roughness" | "Sheen Tint" => Some("Sheen Weight"),
        "Transmission Dispersion Abbe Number" | "Transmission Dispersion Scale" => {
            Some("Transmission Weight")
        }
        "Thin Film IOR" => Some("Thin Film Thickness"),
        "Anisotropic Rotation" => Some("Anisotropic"),
        _ => None,
    }
}

fn parameter_weight_is_unlinked_zero(inputs: &Map<String, Value>, socket: &str) -> bool {
    let Some(entry) = inputs.get(socket) else {
        return false;
    };
    entry.get("linked").and_then(Value::as_bool) == Some(false)
        && entry
            .get("value")
            .and_then(Value::as_f64)
            .is_some_and(|value| value == 0.0)
}

fn compare_material_principled(
    name: &str,
    source_mat: &Value,
    readback_mat: &Value,
) -> (Vec<Value>, Vec<Value>) {
    let mut losses = Vec::new();
    let mut inactive_changes = Vec::new();
    match (
        source_mat
            .get("use_backface_culling")
            .and_then(Value::as_bool),
        readback_mat
            .get("use_backface_culling")
            .and_then(Value::as_bool),
    ) {
        (Some(before), Some(after)) if before != after => losses.push(json!({
            "kind": "material_setting_mismatch",
            "material": name,
            "field": "use_backface_culling",
            "before": before,
            "after": after,
        })),
        (Some(_), Some(_)) => {}
        _ => losses.push(json!({
            "kind": "material_parameters_unverified",
            "material": name,
            "field": "use_backface_culling",
            "before": source_mat["use_backface_culling"],
            "after": readback_mat["use_backface_culling"],
            "reason": "backface-culling state is unavailable in source or readback inventory",
        })),
    }
    let Some(source_inputs) = source_mat
        .get("principled")
        .and_then(|value| value.get("inputs"))
        .and_then(Value::as_object)
        .filter(|inputs| !inputs.is_empty())
    else {
        losses.push(json!({
            "kind": "material_parameters_unverified",
            "material": name,
            "field": "principled",
            "before": Value::Null,
            "after": Value::Null,
            "reason": "source material has no active unmuted Principled BSDF connected to the active Material Output",
        }));
        return (losses, inactive_changes);
    };
    let Some(readback_inputs) = readback_mat
        .get("principled")
        .and_then(|value| value.get("inputs"))
        .and_then(Value::as_object)
        .filter(|inputs| !inputs.is_empty())
    else {
        losses.push(json!({
            "kind": "material_parameters_unverified",
            "material": name,
            "field": "principled",
            "before": Value::Null,
            "after": Value::Null,
            "reason": "readback material has no active unmuted Principled BSDF inputs",
        }));
        return (losses, inactive_changes);
    };
    let mut sockets: Vec<&String> = source_inputs.keys().collect();
    sockets.sort();
    for socket in sockets {
        let source = &source_inputs[socket];
        let field = principled_field_name(socket);
        let Some(readback) = readback_inputs.get(socket) else {
            losses.push(json!({
                "kind": "material_parameter_missing_in_readback",
                "material": name,
                "field": field,
                "socket": socket,
                "before": source.get("value").cloned().unwrap_or(Value::Null),
                "after": Value::Null,
            }));
            continue;
        };
        let source_linked = source.get("linked").and_then(Value::as_bool);
        let readback_linked = readback.get("linked").and_then(Value::as_bool);
        let before = source.get("value").cloned().unwrap_or(Value::Null);
        let after = readback.get("value").cloned().unwrap_or(Value::Null);
        let (Some(source_linked), Some(readback_linked)) = (source_linked, readback_linked) else {
            losses.push(json!({
                "kind": "material_parameters_unverified",
                "material": name,
                "field": field,
                "socket": socket,
                "before": before,
                "after": after,
                "reason": "Principled input link state is missing from inventory",
            }));
            continue;
        };
        if source_linked != readback_linked {
            losses.push(json!({
                "kind": "material_parameter_link_mismatch",
                "material": name,
                "field": field,
                "socket": socket,
                "before": before,
                "after": after,
                "source_linked": source_linked,
                "readback_linked": readback_linked,
            }));
        } else if !source_linked {
            if !comparable_parameter_value(&before) || !comparable_parameter_value(&after) {
                losses.push(json!({
                    "kind": "material_parameters_unverified",
                    "material": name,
                    "field": field,
                    "socket": socket,
                    "before": before,
                    "after": after,
                    "reason": "Principled input value is not a comparable finite scalar or vector",
                }));
            } else if !parameter_values_equal(&before, &after) {
                let inactive_weight = inactive_weight_socket(socket).filter(|weight_socket| {
                    parameter_weight_is_unlinked_zero(source_inputs, weight_socket)
                        && parameter_weight_is_unlinked_zero(readback_inputs, weight_socket)
                });
                if let Some(weight_socket) = inactive_weight {
                    inactive_changes.push(json!({
                        "kind": "inactive_parameter_change",
                        "material": name,
                        "field": field,
                        "socket": socket,
                        "before": before,
                        "after": after,
                        "source_linked": false,
                        "readback_linked": false,
                        "weight_field": principled_field_name(weight_socket),
                        "weight_socket": weight_socket,
                        "weight_before": source_inputs[weight_socket].get("value").cloned().unwrap_or(Value::Null),
                        "weight_after": readback_inputs[weight_socket].get("value").cloned().unwrap_or(Value::Null),
                        "weight_source_linked": false,
                        "weight_readback_linked": false,
                    }));
                } else {
                    losses.push(json!({
                        "kind": "material_parameter_mismatch",
                        "material": name,
                        "field": field,
                        "socket": socket,
                        "before": before,
                        "after": after,
                    }));
                }
            }
        }
    }
    (losses, inactive_changes)
}

fn analyze_materials(
    inventory: &Value,
    dependencies: &Value,
    glb: &GlbReport,
    readback_inventory: &Value,
) -> MaterialAnalysis {
    let used = used_materials(inventory);
    let expected_materials: Vec<String> = used.iter().cloned().collect();
    let source_materials: BTreeMap<String, Value> = inventory["materials"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|mat| {
            mat["name"]
                .as_str()
                .map(|name| (name.to_string(), mat.clone()))
        })
        .collect();
    let source_images: BTreeMap<String, Value> = dependencies["images"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|img| {
            img["name"]
                .as_str()
                .map(|name| (name.to_string(), img.clone()))
        })
        .collect();
    let raw_materials: BTreeMap<String, &super::formats::GlbMaterial> = glb
        .materials
        .iter()
        .map(|mat| (mat.name.clone(), mat))
        .collect();
    let readback_materials: BTreeMap<String, Value> = readback_inventory["materials"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|mat| {
            mat["name"]
                .as_str()
                .map(|name| (name.to_string(), mat.clone()))
        })
        .collect();
    let readback_images: BTreeMap<String, Value> = readback_inventory["images"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|img| {
            img["name"]
                .as_str()
                .map(|name| (name.to_string(), img.clone()))
        })
        .collect();
    let mut issues = Vec::new();
    let mut parameter_losses = Vec::new();
    let mut inactive_parameter_changes = Vec::new();
    let mut complex_materials = Vec::new();
    for name in &expected_materials {
        if !raw_materials.contains_key(name) {
            issues.push(json!({
                "kind": "material_missing_in_glb",
                "material": name,
            }));
        }
        if !readback_materials.contains_key(name) {
            issues.push(json!({
                "kind": "material_missing_in_readback",
                "material": name,
            }));
        }
        let Some(source_mat) = source_materials.get(name) else {
            continue;
        };
        let nodes = source_mat["nodes"].as_array().cloned().unwrap_or_default();
        let complex = nodes.iter().any(|node| {
            let node_type = node["type"].as_str().unwrap_or("");
            !matches!(
                node_type,
                "BSDF_PRINCIPLED" | "OUTPUT_MATERIAL" | "TEX_IMAGE"
            )
        });
        if complex {
            complex_materials.push(name.clone());
        }
        if let Some(readback_mat) = readback_materials.get(name) {
            let (losses, inactive) = compare_material_principled(name, source_mat, readback_mat);
            parameter_losses.extend(losses);
            inactive_parameter_changes.extend(inactive);
        }
        for link in source_mat["image_links"].as_array().into_iter().flatten() {
            let image_name = link["image"].as_str().unwrap_or("");
            let channel = link["channel"].as_str().unwrap_or("");
            let Some(gltf_channel) = material_channel_to_gltf(channel) else {
                continue;
            };
            let Some(raw_mat) = raw_materials.get(name) else {
                continue;
            };
            let raw_texture = raw_mat
                .textures
                .iter()
                .find(|texture| texture.channel == gltf_channel);
            match raw_texture {
                Some(texture) => {
                    let source_img = source_images.get(image_name);
                    if let Some(source_img) = source_img {
                        if source_img["storage"] == "file" {
                            let expected_sha = source_img["sha256"].as_str().unwrap_or("");
                            if texture.image_sha256.as_deref() != Some(expected_sha) {
                                issues.push(json!({
                                    "kind": "texture_bytes_mismatch",
                                    "material": name,
                                    "channel": channel,
                                    "gltf_channel": gltf_channel,
                                    "image": image_name,
                                    "expected_sha256": expected_sha,
                                    "glb_sha256": texture.image_sha256,
                                }));
                            }
                        } else if texture.image_sha256.is_none() {
                            issues.push(json!({
                                "kind": "texture_missing_in_glb",
                                "material": name,
                                "channel": channel,
                                "gltf_channel": gltf_channel,
                                "image": image_name,
                            }));
                        }
                    }
                }
                None => issues.push(json!({
                    "kind": "material_texture_channel_missing",
                    "material": name,
                    "channel": channel,
                    "gltf_channel": gltf_channel,
                    "image": image_name,
                })),
            }
            let Some(readback_mat) = readback_materials.get(name) else {
                continue;
            };
            let linked = readback_mat["image_links"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|candidate| {
                    candidate["channel"].as_str() == Some(channel)
                        && candidate["image"]
                            .as_str()
                            .is_some_and(|linked_name| !linked_name.is_empty())
                });
            if !linked {
                issues.push(json!({
                    "kind": "readback_texture_link_missing",
                    "material": name,
                    "channel": channel,
                    "image": image_name,
                }));
            }
            let readback_image = readback_mat["image_links"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|candidate| candidate["channel"].as_str() == Some(channel))
                .and_then(|candidate| candidate["image"].as_str())
                .and_then(|image| readback_images.get(image));
            if let Some(readback_image) = readback_image {
                if !readback_image["packed"].as_bool().unwrap_or(false) {
                    issues.push(json!({
                        "kind": "readback_image_not_packed",
                        "material": name,
                        "image": image_name,
                    }));
                }
                if let Some(source_img) = source_images.get(image_name) {
                    let source_size = source_img["size"].as_array().cloned().unwrap_or_default();
                    let read_size = readback_image["size"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                    if !source_size.is_empty() && source_size != read_size {
                        issues.push(json!({
                            "kind": "readback_image_size_mismatch",
                            "material": name,
                            "image": image_name,
                            "source_size": source_size,
                            "readback_size": read_size,
                        }));
                    }
                }
            }
        }
    }
    MaterialAnalysis {
        issues,
        parameter_losses,
        inactive_parameter_changes,
        complex_materials,
        expected_materials,
        raw_materials: raw_materials.keys().cloned().collect(),
        readback_materials: readback_materials.keys().cloned().collect(),
    }
}

struct TextureAnalysis {
    expected_hashes: BTreeMap<String, String>,
    matched: Vec<Value>,
    missing_hashes: Vec<Value>,
    readback_packed: bool,
    raw_embedded_hashes: Vec<String>,
    readback_images: Value,
    source_material_images: usize,
}

fn analyze_textures(
    dependencies: &Value,
    glb: &GlbReport,
    readback_inventory: &Value,
) -> TextureAnalysis {
    let mut expected_hashes = BTreeMap::new();
    let mut source_material_images = 0usize;
    for image in dependencies["images"].as_array().into_iter().flatten() {
        let has_material_usage = image["usages"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|usage| usage["scope"].as_str() == Some("material"));
        if !has_material_usage {
            continue;
        }
        source_material_images += 1;
        if image["storage"].as_str() == Some("file") {
            if let (Some(name), Some(sha)) = (image["name"].as_str(), image["sha256"].as_str()) {
                expected_hashes.insert(name.to_string(), sha.to_string());
            }
        }
    }
    let raw_hashes: BTreeSet<String> = glb
        .images
        .iter()
        .filter_map(|image| image.sha256.clone())
        .collect();
    let mut matched = Vec::new();
    let mut missing_hashes = Vec::new();
    for (name, sha) in &expected_hashes {
        if raw_hashes.contains(sha) {
            matched.push(json!({ "image": name, "sha256": sha, "matched": true }));
        } else {
            missing_hashes.push(json!({ "image": name, "sha256": sha, "matched": false }));
        }
    }
    let readback_images: Vec<Value> = readback_inventory["images"]
        .as_array()
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    let readback_packed = readback_images.iter().all(|image| {
        image["packed"].as_bool().unwrap_or(false)
            && image["size"]
                .as_array()
                .is_some_and(|size| size.iter().any(|v| v.as_f64().unwrap_or(0.0) > 0.0))
    });
    TextureAnalysis {
        expected_hashes,
        matched,
        missing_hashes,
        readback_packed,
        raw_embedded_hashes: raw_hashes.into_iter().collect(),
        readback_images: Value::Array(readback_images),
        source_material_images,
    }
}

struct WebPreservationFlags {
    materials: bool,
    ids: bool,
    hierarchy: bool,
    textures: bool,
}

struct PreservationInputs<'a> {
    inventory: &'a Value,
    dependencies: &'a Value,
    materials: Option<&'a MaterialAnalysis>,
    textures: Option<&'a TextureAnalysis>,
    ids: Option<&'a WebIdsAnalysis>,
    web: Option<WebPreservationFlags>,
    include_glb: bool,
    include_stl: bool,
}

fn analyze_preservation(inputs: PreservationInputs<'_>) -> (Value, Vec<Value>) {
    let inventory = inputs.inventory;
    let dependencies = inputs.dependencies;
    let counts = &inventory["counts"];
    let armatures = counts["armatures"].as_u64().unwrap_or(0);
    let actions = counts["actions"].as_u64().unwrap_or(0);
    let source_material_names: Vec<Value> = match inputs.materials {
        Some(materials) => materials
            .expected_materials
            .iter()
            .cloned()
            .map(Value::String)
            .collect(),
        None => used_materials(inventory)
            .into_iter()
            .map(Value::String)
            .collect(),
    };
    let materials_present = !source_material_names.is_empty();
    let ids_present = inventory["objects"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|object| !object["id"].is_null());
    let hierarchy_present = inventory["objects"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|object| !object["parent"].is_null() || object["type"] != "MESH");
    let images = dependencies["images"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let textures_present = !images.is_empty();
    let mut losses = Vec::new();
    let mut preservation = Map::new();

    if inputs.include_glb {
        let materials = inputs.materials.expect("GLB preservation needs materials");
        let textures = inputs.textures.expect("GLB preservation needs textures");
        let ids = inputs.ids.expect("GLB preservation needs ids");
        let web = inputs.web.expect("GLB preservation needs web flags");
        let glb_materials = if !materials_present {
            "not_present"
        } else if !materials.complex_materials.is_empty()
            || !materials.parameter_losses.is_empty()
            || !web.materials
        {
            if materials.expected_materials.iter().all(|name| {
                materials.raw_materials.contains(name)
                    && materials.readback_materials.contains(name)
            }) {
                "partial"
            } else {
                "lost"
            }
        } else {
            "preserved"
        };
        let glb_hierarchy = if web.hierarchy { "preserved" } else { "lost" };
        let glb_ids = if web.ids { "preserved" } else { "lost" };
        let glb_textures = if !textures_present {
            "not_present"
        } else if web.textures {
            "preserved"
        } else if !textures.raw_embedded_hashes.is_empty() {
            "partial"
        } else {
            "lost"
        };
        let glb_skeleton = if armatures > 0 { "lost" } else { "not_present" };
        let glb_actions = if actions > 0 { "lost" } else { "not_present" };
        if !materials.complex_materials.is_empty() {
            losses.push(json!({
                "format": "glb",
                "kind": "material_nodes",
                "detail": "Procedural material node graphs are reduced to glTF PBR channels.",
                "items": materials.complex_materials,
            }));
        }
        if !materials.parameter_losses.is_empty() {
            losses.push(json!({
                "format": "glb",
                "kind": "material_parameters",
                "detail": "Simple Principled BSDF inputs or settings differ after GLB export and fresh-session readback or could not be verified.",
                "items": materials.parameter_losses,
            }));
        }
        if armatures > 0 {
            losses.push(json!({
                "format": "glb",
                "kind": "skeleton",
                "detail": "Static GLB delivery does not carry armatures.",
                "items": inventory["armatures"],
            }));
        }
        if actions > 0 {
            losses.push(json!({
                "format": "glb",
                "kind": "actions",
                "detail": "Static GLB delivery does not carry animation actions.",
                "items": inventory["actions"],
            }));
        }
        let material_dep_hashes: BTreeSet<&str> = textures
            .expected_hashes
            .values()
            .map(String::as_str)
            .collect();
        let mut glb_unembedded = Vec::new();
        for image in &images {
            if image["storage"] == "file" {
                if let Some(sha) = image["sha256"].as_str() {
                    if !material_dep_hashes.contains(sha) {
                        glb_unembedded.push(json!({
                            "name": image["name"],
                            "sha256": sha,
                            "usages": image["usages"],
                        }));
                    }
                }
            }
        }
        if !glb_unembedded.is_empty() {
            losses.push(json!({
                "format": "glb",
                "kind": "dependency_not_embedded",
                "detail": "Frozen dependencies without a material output channel are not exported into the static GLB.",
                "items": glb_unembedded,
            }));
        }
        preservation.insert(
            "glb".into(),
            json!({
                "materials": glb_materials,
                "hierarchy": glb_hierarchy,
                "ids": glb_ids,
                "skeleton": glb_skeleton,
                "actions": glb_actions,
                "textures": glb_textures,
            }),
        );
        preservation.insert(
            "notes".into(),
            json!({
                "glb_id_issues": ids.issues,
                "glb_textures": textures.matched,
            }),
        );
    }

    if inputs.include_stl {
        let stl_materials = if materials_present {
            "lost"
        } else {
            "not_present"
        };
        let stl_hierarchy = if hierarchy_present {
            "lost"
        } else {
            "not_present"
        };
        let stl_ids = if ids_present { "lost" } else { "not_present" };
        let stl_textures = if textures_present {
            "lost"
        } else {
            "not_present"
        };
        let stl_skeleton = if armatures > 0 { "lost" } else { "not_present" };
        let stl_actions = if actions > 0 { "lost" } else { "not_present" };
        if materials_present {
            losses.push(json!({
                "format": "stl",
                "kind": "materials",
                "detail": "STL stores triangles only; material names, slots and assignments are lost.",
                "items": source_material_names,
            }));
        }
        if textures_present {
            losses.push(json!({
                "format": "stl",
                "kind": "textures",
                "detail": "STL carries no textures, UVs or material links; frozen image bytes are not embedded.",
                "items": images.iter().map(|image| json!({
                    "name": image["name"],
                    "sha256": image["sha256"],
                    "storage": image["storage"],
                })).collect::<Vec<_>>(),
            }));
        }
        if ids_present {
            losses.push(json!({
                "format": "stl",
                "kind": "ids",
                "detail": "STL has no part identifiers; part identity is lost after export.",
                "items": inventory["objects"].as_array().into_iter().flatten()
                    .filter(|object| !object["id"].is_null())
                    .map(|object| json!({"name": object["name"], "id": object["id"]}))
                    .collect::<Vec<_>>(),
            }));
        }
        if hierarchy_present {
            losses.push(json!({
                "format": "stl",
                "kind": "hierarchy",
                "detail": "STL flattens evaluated geometry into triangles; object hierarchy is lost.",
                "items": inventory["objects"].as_array().into_iter().flatten()
                    .filter(|object| object["type"] != "MESH" || !object["parent"].is_null())
                    .map(|object| json!({"name": object["name"], "type": object["type"], "parent": object["parent"]}))
                    .collect::<Vec<_>>(),
            }));
        }
        if armatures > 0 {
            losses.push(json!({
                "format": "stl",
                "kind": "skeleton",
                "detail": "STL does not carry armatures.",
                "items": inventory["armatures"],
            }));
        }
        if actions > 0 {
            losses.push(json!({
                "format": "stl",
                "kind": "actions",
                "detail": "STL does not carry animation actions.",
                "items": inventory["actions"],
            }));
        }
        preservation.insert(
            "stl".into(),
            json!({
                "materials": stl_materials,
                "hierarchy": stl_hierarchy,
                "ids": stl_ids,
                "skeleton": stl_skeleton,
                "actions": stl_actions,
                "textures": stl_textures,
            }),
        );
    }

    (Value::Object(preservation), losses)
}

fn add_check(
    records: &mut Vec<CheckRecord>,
    plan: &CheckPlan,
    rule: &str,
    measured: Value,
    evidence: Value,
    passed: bool,
    message: &str,
) -> Result<(), BkError> {
    let planned = plan.planned(rule).ok_or_else(|| {
        BkError::state(
            "INVALID_CHECK_PLAN",
            format!("Internal check rule '{rule}' is missing from the delivery plan"),
        )
    })?;
    let mut record = CheckRecord::required(
        planned.stage.clone(),
        rule,
        CheckMeasurement::new(measured, planned.unit.clone(), planned.threshold.clone()),
        evidence,
        passed,
        message,
    );
    apply_planned_identity(&mut record, planned);
    records.push(record);
    Ok(())
}

fn add_skipped_check(
    records: &mut Vec<CheckRecord>,
    plan: &CheckPlan,
    rule: &str,
    evidence: Value,
    message: &str,
) -> Result<(), BkError> {
    let planned = plan.planned(rule).ok_or_else(|| {
        BkError::state(
            "INVALID_CHECK_PLAN",
            format!("Internal check rule '{rule}' is missing from the delivery plan"),
        )
    })?;
    let mut record = CheckRecord::skipped(
        planned.stage.clone(),
        rule,
        Some(planned.unit.as_str()),
        Some(planned.threshold.clone()),
        evidence,
        message,
    );
    apply_planned_identity(&mut record, planned);
    records.push(record);
    Ok(())
}

fn apply_planned_identity(record: &mut CheckRecord, planned: &PlannedCheck) {
    record.role = Some(planned.role.clone());
    record.lod = planned.lod;
    record.scope = Some(planned.scope.kind().to_string());
    if let CheckScope::Part { part } = &planned.scope {
        record.part = Some(part.clone());
    }
}

fn build_check_plan(
    profile: Option<DeliveryProfile>,
    freeze_manifest: &Value,
    allowed_parts: &[String],
) -> Result<CheckPlan, BkError> {
    let source_triangles = freeze_manifest["geometry"]["triangles"]
        .as_u64()
        .ok_or_else(|| BkError::state("FREEZE_VERIFY_FAILED", "Frozen source has no triangles"))?;
    let source_sha = freeze_manifest["source_blend"]["sha256"]
        .as_str()
        .filter(|text| !text.is_empty())
        .ok_or_else(|| BkError::state("FREEZE_VERIFY_FAILED", "Frozen source digest missing"))?
        .to_string();
    let dependency_count = freeze_manifest["dependencies"]["files"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(0);
    let (has_glb, has_stl) = output_formats(profile);
    let mut outputs = Vec::new();
    if has_glb {
        outputs.push("glb".to_string());
    }
    if has_stl {
        outputs.push("stl".to_string());
    }
    if profile == Some(DeliveryProfile::Game) {
        outputs = vec![
            "collision".to_string(),
            "glb".to_string(),
            "lod".to_string(),
        ];
    } else if profile == Some(DeliveryProfile::Product) {
        outputs = vec!["glb".to_string(), "render".to_string()];
    }
    let mut checks = Vec::new();
    macro_rules! planned {
        ($rule:expr, $stage:expr, $role:expr, $lod:expr, $scope:expr, $unit:expr, $threshold:expr, $comparison:expr, $parent:expr, $transform:expr) => {
            checks.push(PlannedCheck {
                rule: $rule.to_string(),
                stage: $stage.to_string(),
                role: $role.to_string(),
                lod: $lod,
                scope: $scope,
                unit: $unit.to_string(),
                threshold: $threshold,
                comparison: $comparison,
                parent_role: $parent.map(str::to_string),
                transform_kind: $transform.to_string(),
            });
        };
    }
    planned!(
        "freeze.source_integrity",
        "freeze",
        "freeze",
        None,
        CheckScope::Source,
        "sha256",
        json!(source_sha),
        CheckComparison::Equal,
        None::<&str>,
        "freeze_relocation"
    );
    planned!(
        "freeze.dependencies_complete",
        "freeze",
        "freeze",
        None,
        CheckScope::Source,
        "files",
        json!(dependency_count),
        CheckComparison::Equal,
        None::<&str>,
        "freeze_relocation"
    );
    let all_parts = CheckScope::AllParts {
        parts: allowed_parts.to_vec(),
    };
    if has_glb {
        planned!(
            "web.raw_bounds_m",
            "raw-glb",
            "glb",
            Some(0),
            CheckScope::Artifact,
            "m",
            json!(GLB_TOLERANCE_M),
            CheckComparison::LessOrEqual,
            Some("freeze"),
            "glb_export"
        );
        planned!(
            "web.raw_triangles",
            "raw-glb",
            "glb",
            Some(0),
            CheckScope::Artifact,
            "triangles",
            json!(source_triangles),
            CheckComparison::Equal,
            Some("freeze"),
            "glb_export"
        );
        planned!(
            "web.readback_bounds_m",
            "readback-glb",
            "glb",
            Some(0),
            CheckScope::Artifact,
            "m",
            json!(GLB_TOLERANCE_M),
            CheckComparison::LessOrEqual,
            Some("freeze"),
            "glb_export"
        );
        planned!(
            "web.readback_triangles",
            "readback-glb",
            "glb",
            Some(0),
            CheckScope::Artifact,
            "triangles",
            json!(source_triangles),
            CheckComparison::Equal,
            Some("freeze"),
            "glb_export"
        );
        planned!(
            "web.ids",
            "readback-glb",
            "glb",
            Some(0),
            all_parts.clone(),
            "mismatched ids",
            json!(0),
            CheckComparison::Equal,
            Some("freeze"),
            "glb_export"
        );
        planned!(
            "web.hierarchy",
            "readback-glb",
            "glb",
            Some(0),
            all_parts.clone(),
            "mismatched parent links",
            json!(0),
            CheckComparison::Equal,
            Some("freeze"),
            "glb_export"
        );
        planned!(
            "web.materials",
            "readback-glb",
            "glb",
            Some(0),
            CheckScope::Artifact,
            "material issues",
            json!(0),
            CheckComparison::Equal,
            Some("freeze"),
            "glb_export"
        );
        planned!(
            "web.textures",
            "readback-glb",
            "glb",
            Some(0),
            CheckScope::Artifact,
            "missing texture digests",
            json!(0),
            CheckComparison::Equal,
            Some("freeze"),
            "glb_export"
        );
        planned!(
            "web.no_external_uris",
            "raw-glb",
            "glb",
            Some(0),
            CheckScope::Artifact,
            "external URIs",
            json!(0),
            CheckComparison::Equal,
            Some("freeze"),
            "glb_export"
        );
    }
    if has_stl {
        planned!(
            "print.raw_bounds_mm_zup",
            "raw-stl",
            "stl",
            Some(0),
            CheckScope::Artifact,
            "mm",
            json!(STL_TOLERANCE_MM),
            CheckComparison::LessOrEqual,
            Some("freeze"),
            "stl_export"
        );
        planned!(
            "print.raw_triangles",
            "raw-stl",
            "stl",
            Some(0),
            CheckScope::Artifact,
            "triangles",
            json!(source_triangles),
            CheckComparison::Equal,
            Some("freeze"),
            "stl_export"
        );
        planned!(
            "print.single_shell",
            "raw-stl",
            "stl",
            Some(0),
            CheckScope::Artifact,
            "connected shells",
            json!(1),
            CheckComparison::Equal,
            Some("freeze"),
            "stl_export"
        );
        planned!(
            "print.closed_manifold",
            "raw-stl",
            "stl",
            Some(0),
            CheckScope::Artifact,
            "boolean",
            json!(true),
            CheckComparison::Equal,
            Some("freeze"),
            "stl_export"
        );
        planned!(
            "print.readback_bounds_m",
            "readback-stl",
            "stl",
            Some(0),
            CheckScope::Artifact,
            "m",
            json!(STL_READBACK_TOLERANCE_M),
            CheckComparison::LessOrEqual,
            Some("freeze"),
            "stl_export"
        );
        planned!(
            "print.readback_triangles",
            "readback-stl",
            "stl",
            Some(0),
            CheckScope::Artifact,
            "triangles",
            json!(source_triangles),
            CheckComparison::Equal,
            Some("freeze"),
            "stl_export"
        );
        planned!(
            "print.format_losses",
            "readback-stl",
            "stl",
            Some(0),
            CheckScope::Artifact,
            "boolean",
            json!(true),
            CheckComparison::Equal,
            Some("freeze"),
            "stl_export"
        );
    }
    if has_glb || has_stl {
        planned!(
            "preservation.reported",
            "preservation",
            "package",
            None,
            CheckScope::Package,
            "boolean",
            json!(true),
            CheckComparison::Equal,
            None::<&str>,
            "package_binding"
        );
    }
    if let Some(profile) = profile {
        match profile {
            DeliveryProfile::Mobile => {
                planned!(
                    "mobile.max_triangles",
                    "profile",
                    "glb",
                    Some(0),
                    CheckScope::Artifact,
                    "triangles",
                    json!(50_000u64),
                    CheckComparison::LessOrEqual,
                    Some("freeze"),
                    "glb_export"
                );
                planned!(
                    "mobile.texture_max_px",
                    "profile",
                    "glb",
                    Some(0),
                    CheckScope::Artifact,
                    "px",
                    json!(2048u64),
                    CheckComparison::LessOrEqual,
                    Some("freeze"),
                    "glb_export"
                );
                planned!(
                    "mobile.glb_bytes",
                    "profile",
                    "glb",
                    Some(0),
                    CheckScope::Artifact,
                    "bytes",
                    json!(10 * MIB),
                    CheckComparison::LessOrEqual,
                    Some("freeze"),
                    "glb_export"
                );
            }
            DeliveryProfile::Web => {
                planned!(
                    "web.max_triangles",
                    "profile",
                    "glb",
                    Some(0),
                    CheckScope::Artifact,
                    "triangles",
                    json!(100_000u64),
                    CheckComparison::LessOrEqual,
                    Some("freeze"),
                    "glb_export"
                );
                planned!(
                    "web.texture_max_px",
                    "profile",
                    "glb",
                    Some(0),
                    CheckScope::Artifact,
                    "px",
                    json!(2048u64),
                    CheckComparison::LessOrEqual,
                    Some("freeze"),
                    "glb_export"
                );
                planned!(
                    "web.glb_bytes",
                    "profile",
                    "glb",
                    Some(0),
                    CheckScope::Artifact,
                    "bytes",
                    json!(20 * MIB),
                    CheckComparison::LessOrEqual,
                    Some("freeze"),
                    "glb_export"
                );
            }
            DeliveryProfile::Game => {
                planned!(
                    "game.max_triangles",
                    "profile",
                    "glb",
                    Some(0),
                    CheckScope::Artifact,
                    "triangles",
                    json!(200_000u64),
                    CheckComparison::LessOrEqual,
                    Some("freeze"),
                    "glb_export"
                );
                planned!(
                    "game.texture_max_px",
                    "profile",
                    "glb",
                    Some(0),
                    CheckScope::Artifact,
                    "px",
                    json!(4096u64),
                    CheckComparison::LessOrEqual,
                    Some("freeze"),
                    "glb_export"
                );
                planned!(
                    "game.lod_chain",
                    "game",
                    "lod",
                    Some(1),
                    CheckScope::Artifact,
                    "LOD levels",
                    json!(2),
                    CheckComparison::GreaterOrEqual,
                    Some("glb"),
                    "optimization_lod"
                );
                planned!(
                    "game.collision_mesh",
                    "game",
                    "collision",
                    None,
                    CheckScope::Artifact,
                    "collision meshes",
                    json!(1),
                    CheckComparison::GreaterOrEqual,
                    Some("glb"),
                    "optimization_collision"
                );
            }
            DeliveryProfile::Print => {
                planned!(
                    "print.wall_thickness_min",
                    "print",
                    "stl",
                    Some(0),
                    CheckScope::Artifact,
                    "mm",
                    json!(print_wall_effective_threshold_mm()),
                    CheckComparison::GreaterOrEqual,
                    Some("freeze"),
                    "stl_export"
                );
                planned!(
                    "print.wall_thickness_coverage",
                    "print",
                    "stl",
                    Some(0),
                    CheckScope::Artifact,
                    "coverage ratio",
                    json!(1.0),
                    CheckComparison::GreaterOrEqual,
                    Some("freeze"),
                    "stl_export"
                );
            }
            DeliveryProfile::Film => {
                planned!(
                    "film.editable_source",
                    "film",
                    "freeze",
                    None,
                    CheckScope::Source,
                    "boolean",
                    json!(true),
                    CheckComparison::Equal,
                    None::<&str>,
                    "freeze_relocation"
                );
                planned!(
                    "film.dependencies",
                    "film",
                    "freeze",
                    None,
                    CheckScope::Source,
                    "boolean",
                    json!(true),
                    CheckComparison::Equal,
                    None::<&str>,
                    "freeze_relocation"
                );
                planned!(
                    "film.fresh_runtime_reopen",
                    "film",
                    "freeze",
                    None,
                    CheckScope::Source,
                    "boolean",
                    json!(true),
                    CheckComparison::Equal,
                    None::<&str>,
                    "freeze_relocation"
                );
            }
            DeliveryProfile::Product => {
                planned!(
                    "product.material",
                    "product",
                    "glb",
                    Some(0),
                    CheckScope::Artifact,
                    "materials",
                    json!(1),
                    CheckComparison::GreaterOrEqual,
                    Some("freeze"),
                    "glb_export"
                );
                planned!(
                    "product.fixed_closeup",
                    "product",
                    "render",
                    None,
                    CheckScope::Artifact,
                    "renders",
                    json!(RENDER_PNG_COUNT),
                    CheckComparison::GreaterOrEqual,
                    Some("glb"),
                    "render_from_reopened_glb"
                );
            }
        }
    }
    planned!(
        "delivery.binding",
        "delivery",
        "package",
        None,
        CheckScope::Package,
        "artifacts",
        json!(1 + outputs.len()),
        CheckComparison::Equal,
        None::<&str>,
        "package_binding"
    );
    let plan = CheckPlan {
        schema: CHECK_PLAN_SCHEMA.to_string(),
        policy_version: POLICY_VERSION.to_string(),
        profile: profile
            .map(|value| value.as_str().to_string())
            .unwrap_or_else(|| "default".to_string()),
        outputs,
        target_parts: allowed_parts.to_vec(),
        checks,
    };
    let actual_rules: Vec<String> = plan.checks.iter().map(|item| item.rule.clone()).collect();
    let expected_rules = required_rules(profile);
    if actual_rules != expected_rules {
        return Err(BkError::state(
            "INVALID_CHECK_PLAN",
            format!(
                "Internal profile rule list does not match planned checks: {:?} != {:?}",
                actual_rules, expected_rules
            ),
        ));
    }
    Ok(plan)
}

fn expected_freeze_images(freeze_manifest: &Value) -> Vec<Value> {
    freeze_manifest["dependencies"]["images"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[])
        .iter()
        .map(|image| {
            json!({
                "name": image["name"],
                "storage": image["storage"],
                "blend_path": image["blend_path"],
                "size": image["size"],
            })
        })
        .collect()
}

struct GlbStage {
    export: Value,
    raw: GlbReport,
    readback_import: Value,
    readback_geometry: Value,
    readback_inventory: Value,
    sha256: String,
    bytes: u64,
}

struct StlStage {
    path: PathBuf,
    export: Value,
    raw: StlReport,
    readback_import: Value,
    readback_geometry: Value,
    sha256: String,
    bytes: u64,
}

fn build_glb_stage(
    adapter_path: &Path,
    freeze_dir: &Path,
    work_dir: &Path,
    staging: &Path,
) -> Result<GlbStage, BkError> {
    let work = prepare_work_copy(freeze_dir, &work_dir.join("glb"))?;
    let path = staging.join("web").join("asset.glb");
    let export = export_glb(adapter_path, &work, &path)?;
    let (sha256, bytes) =
        sha256::hash_file(&path).map_err(|err| io_error(format!("Could not hash GLB: {err}")))?;
    let raw = parse_glb(&path)?;
    let (readback_import, readback_geometry, readback_inventory) =
        readback_glb(adapter_path, &path)?;
    Ok(GlbStage {
        export,
        raw,
        readback_import,
        readback_geometry,
        readback_inventory,
        sha256,
        bytes,
    })
}

fn build_stl_stage(
    adapter_path: &Path,
    freeze_dir: &Path,
    work_dir: &Path,
    staging: &Path,
) -> Result<StlStage, BkError> {
    let work = prepare_work_copy(freeze_dir, &work_dir.join("stl"))?;
    let path = staging.join("print").join("asset.stl");
    let export = export_stl(adapter_path, &work, &path)?;
    let (sha256, bytes) =
        sha256::hash_file(&path).map_err(|err| io_error(format!("Could not hash STL: {err}")))?;
    let raw = parse_stl(&path)?;
    let (readback_import, readback_geometry) = readback_stl(adapter_path, &path)?;
    Ok(StlStage {
        path,
        export,
        raw,
        readback_import,
        readback_geometry,
        sha256,
        bytes,
    })
}

struct FilmStage {
    verify: Value,
    inventory: Value,
    geometry: Value,
    source_sha256: String,
    source_bytes: u64,
}

fn build_film_stage(
    adapter_path: &Path,
    freeze_dir: &Path,
    freeze_manifest: &Value,
) -> Result<FilmStage, BkError> {
    let source_blend = freeze_dir.join("source.blend");
    let expected = expected_freeze_images(freeze_manifest);
    let (verify, inventory, geometry) = with_isolated(adapter_path, |isolated| {
        open_blend(isolated, &source_blend)?;
        let verify = delivery_action(
            isolated,
            "x",
            json!({ "action": "verify", "expected": expected }),
            false,
        )?;
        let inventory = delivery_action(isolated, "x", json!({ "action": "inspect" }), false)?;
        let geometry = scene_inspection(isolated, "x")?;
        Ok((verify, inventory, geometry))
    })?;
    let (source_sha256, source_bytes) = sha256::hash_file(&source_blend)
        .map_err(|err| io_error(format!("Could not hash film source: {err}")))?;
    Ok(FilmStage {
        verify,
        inventory,
        geometry,
        source_sha256,
        source_bytes,
    })
}

fn canonical_editable_structure(inventory: &Value) -> Value {
    let objects: Vec<Value> = inventory["objects"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|object| {
            json!({
                "name": object["name"],
                "type": object["type"],
                "id": object["id"],
                "label": object["label"],
                "parent": object["parent"],
                "library": object["library"],
                "instance_type": object["instance_type"],
                "data_name": object["data_name"],
                "modifiers": object["modifiers"],
                "constraints": object["constraints"],
                "material_slots": object["material_slots"],
                "data_materials": object["data_materials"],
                "face_material_counts": object["face_material_counts"],
                "topology": object["topology"],
                "vertex_groups": object["vertex_groups"],
                "shape_keys": object["shape_keys"],
            })
        })
        .collect();
    let materials: Vec<Value> = inventory["materials"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|material| {
            json!({
                "name": material["name"],
                "library": material["library"],
                "use_nodes": material["use_nodes"],
                "nodes": material["nodes"],
                "image_links": material["image_links"],
                "objects": material["objects"],
            })
        })
        .collect();
    let images: Vec<Value> = inventory["images"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|image| {
            json!({
                "name": image["name"],
                "source": image["source"],
                "packed": image["packed"],
                "packed_bytes": image["packed_bytes"],
                "packed_files": image["packed_files"],
                "size": image["size"],
                "colorspace": image["colorspace"],
                "alpha_mode": image["alpha_mode"],
                "file_format": image["file_format"],
                "library": image["library"],
                "usages": image["usages"],
            })
        })
        .collect();
    let worlds: Vec<Value> = inventory["worlds"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|world| {
            json!({
                "name": world["name"],
                "library": world["library"],
                "use_nodes": world["use_nodes"],
                "nodes": world["nodes"],
                "image_links": world["image_links"],
            })
        })
        .collect();
    json!({
        "scene_name": inventory["scene_name"],
        "unit": inventory["unit"],
        "frame": inventory["frame"],
        "objects": objects,
        "materials": materials,
        "images": images,
        "worlds": worlds,
        "cache_files": inventory["cache_files"],
        "external_caches": inventory["external_caches"],
        "armatures": inventory["armatures"],
        "armature_details": inventory["armature_details"],
        "actions": inventory["actions"],
        "action_details": inventory["action_details"],
        "libraries": inventory["libraries"],
        "linked_items": inventory["linked_items"],
        "non_static_objects": inventory["non_static_objects"],
        "counts": inventory["counts"],
    })
}

fn bound_reference<'a>(binding: &'a Value, role: &str) -> Option<(&'a str, &'a str, u64, &'a str)> {
    match role {
        "freeze" | "film" => {
            let freeze = &binding["freeze"];
            Some((
                freeze["source_path"].as_str()?,
                freeze["source_blend_sha256"].as_str()?,
                freeze["source_blend_bytes"].as_u64()?,
                freeze["input_sha256"].as_str()?,
            ))
        }
        other => {
            let output = binding["outputs"].get(other)?;
            let parent = if other == "glb" || other == "stl" {
                binding["freeze"]["source_blend_sha256"].as_str()?
            } else {
                binding["outputs"]["glb"]["sha256"].as_str()?
            };
            Some((
                output["path"].as_str()?,
                output["sha256"].as_str()?,
                output["bytes"].as_u64()?,
                parent,
            ))
        }
    }
}

fn game_binding_output(artifact: &GameArtifact, base_sha256: &str) -> Value {
    let mut raw_materials: Vec<String> = artifact
        .raw
        .materials
        .iter()
        .map(|material| material.name.clone())
        .collect();
    raw_materials.sort();
    raw_materials.dedup();
    json!({
        "format": "glb",
        "lod": artifact.lod.map(Value::from).unwrap_or(Value::Null),
        "path": artifact.relative_path,
        "sha256": artifact.sha256,
        "bytes": artifact.bytes,
        "units": "meters",
        "parent_role": "glb",
        "parent_sha256": base_sha256,
        "raw_triangles": artifact.raw.triangles,
        "raw_diagonal_m": raw_diagonal_m(&artifact.raw),
        "raw_texture_count": artifact.raw.images.len(),
        "raw_max_texture_px": artifact.raw.max_texture_edge_px(),
        "raw_materials": raw_materials,
        "raw_bounds_m": artifact.raw.bounds_zup_meters.map(Bounds::to_json),
        "derivation": artifact.derivation.clone(),
    })
}

fn artifact_entry(
    binding: &Value,
    role: &str,
    lod: Option<u32>,
    transform: &Value,
    part_mapping: &[Value],
) -> Result<Value, BkError> {
    let (path, sha256, bytes, parent) = bound_reference(binding, role).ok_or_else(|| {
        BkError::state(
            "DELIVERY_BINDING_MISMATCH",
            format!("Binding has no artifact entry for role '{role}'"),
        )
    })?;
    Ok(json!({
        "role": role,
        "lod": lod,
        "path": path,
        "sha256": sha256,
        "bytes": bytes,
        "parent_sha256": parent,
        "transform": transform,
        "part_mapping": part_mapping,
    }))
}

fn freeze_part_mapping(parts: &[String]) -> Vec<Value> {
    parts
        .iter()
        .map(|part| {
            json!({
                "source_id": part,
                "output_id": part,
                "status": "preserved",
            })
        })
        .collect()
}

fn stl_part_mapping(parts: &[String]) -> Vec<Value> {
    parts
        .iter()
        .map(|part| {
            json!({
                "source_id": part,
                "output_id": Value::Null,
                "status": "lost",
            })
        })
        .collect()
}

fn glb_part_mapping(
    parts: &[String],
    source_geometry: &Value,
    export_report: &Value,
) -> Vec<Value> {
    let source_parts = parts_by_name(&source_geometry["parts"]);
    let export_parts = parts_by_name(&export_report["parts"]);
    let mut id_to_name = BTreeMap::new();
    for source in source_parts.values() {
        if let (Some(id), Some(name)) = (source["id"].as_str(), source["name"].as_str()) {
            id_to_name.insert(id.to_string(), name.to_string());
        }
    }
    parts
        .iter()
        .map(|part| {
            let mapped = id_to_name
                .get(part)
                .and_then(|name| export_parts.get(name))
                .and_then(|export| export["id"].as_str())
                .filter(|id| *id == part)
                .map(str::to_string);
            json!({
                "source_id": part,
                "output_id": mapped.clone().map(Value::String).unwrap_or(Value::Null),
                "status": if mapped.is_some() { "preserved" } else { "lost" },
            })
        })
        .collect()
}

fn attach_check_evidence(
    records: &mut [CheckRecord],
    plan: &CheckPlan,
    binding: &Value,
    entries: &BTreeMap<String, Value>,
) -> Result<(), BkError> {
    for record in records {
        let planned = plan.planned(&record.rule).ok_or_else(|| {
            BkError::state(
                "INVALID_CHECK_PLAN",
                format!("Record rule '{}' is not in the check plan", record.rule),
            )
        })?;
        let Some(evidence) = record.evidence.as_object_mut() else {
            return Err(BkError::state(
                "INSUFFICIENT_EVIDENCE",
                format!("Rule '{}' evidence is not an object", record.rule),
            ));
        };
        evidence.insert("binding".into(), binding.clone());
        if matches!(planned.scope, CheckScope::AllParts { .. }) {
            evidence.insert(
                "part_scope".into(),
                json!({
                    "parts": plan.target_parts,
                    "complete": true,
                }),
            );
        }
        if record.status != CheckStatus::Skipped {
            let measurement = if planned.role == "package" {
                let artifacts: Vec<Value> = entries.values().cloned().collect();
                json!({
                    "role": "package",
                    "lod": Value::Null,
                    "artifacts": artifacts,
                })
            } else {
                let entry = entries.get(&planned.role).cloned().unwrap_or(Value::Null);
                json!({
                    "role": planned.role,
                    "lod": planned.lod,
                    "artifact": entry,
                })
            };
            evidence.insert("measurement".into(), measurement);
        }
    }
    Ok(())
}

fn add_realtime_budget_checks(
    records: &mut Vec<CheckRecord>,
    plan: &CheckPlan,
    profile: DeliveryProfile,
    glb: &GlbReport,
) -> Result<(), BkError> {
    let (max_triangles, max_texture_px, max_glb_bytes) = match profile {
        DeliveryProfile::Mobile => (50_000u64, 2048u64, Some(10 * MIB)),
        DeliveryProfile::Web => (100_000u64, 2048u64, Some(20 * MIB)),
        DeliveryProfile::Game => (200_000u64, 4096u64, None),
        _ => return Ok(()),
    };
    let prefix = profile.as_str();
    add_check(
        records,
        plan,
        &format!("{prefix}.max_triangles"),
        json!(glb.triangles),
        json!({
            "metric": "final_glb_triangles",
            "measured_triangles": glb.triangles,
            "limit_triangles": max_triangles,
        }),
        glb.triangles <= max_triangles,
        "final GLB triangle count is within the profile budget",
    )?;
    let mut max_px = 0u64;
    let mut unknown = Vec::new();
    let mut images = Vec::new();
    for image in &glb.images {
        match (image.width, image.height) {
            (Some(width), Some(height)) => {
                max_px = max_px.max(u64::from(width)).max(u64::from(height));
                images.push(json!({
                    "name": image.name,
                    "width": width,
                    "height": height,
                    "mime_type": image.mime_type,
                    "sha256": image.sha256,
                    "bytes": image.bytes,
                }));
            }
            _ => unknown.push(json!({
                "name": image.name,
                "mime_type": image.mime_type,
                "stored": image.stored,
            })),
        }
    }
    if unknown.is_empty() {
        add_check(
            records,
            plan,
            &format!("{prefix}.texture_max_px"),
            json!(max_px),
            json!({
                "metric": "max_embedded_texture_dimension_px",
                "max_px": max_px,
                "limit_px": max_texture_px,
                "images": images,
                "image_count": glb.images.len(),
            }),
            max_px <= max_texture_px,
            "embedded texture dimensions are within the profile budget",
        )?;
    } else {
        add_skipped_check(
            records,
            plan,
            &format!("{prefix}.texture_max_px"),
            json!({
                "available": false,
                "reason": "Embedded image dimensions could not be decoded for every texture",
                "unknown_images": unknown,
                "images": images,
                "limit_px": max_texture_px,
            }),
            "texture dimension evidence is incomplete",
        )?;
    }
    if let Some(max_bytes) = max_glb_bytes {
        add_check(
            records,
            plan,
            &format!("{prefix}.glb_bytes"),
            json!(glb.bytes),
            json!({
                "metric": "final_glb_file_bytes",
                "measured_bytes": glb.bytes,
                "limit_bytes": max_bytes,
                "note": "final GLB bytes; decoded texture memory and duplicate instances are not included",
            }),
            glb.bytes <= max_bytes,
            "final GLB bytes are within the profile budget",
        )?;
    }
    Ok(())
}

fn run_print_wall_validation(
    adapter_path: &Path,
    staging: &Path,
    request: &PrintValidationRequest,
) -> Result<Value, BkError> {
    let params = json!({
        "op": "print_wall_thickness",
        "path": request.stl_path,
        "sha256": request.stl_sha256,
        "threshold_mm": request.min_wall_mm,
        "coverage_required": request.min_coverage_ratio,
        "tolerance_mm": PRINT_WALL_NUMERIC_TOLERANCE_MM,
    });
    let validation = with_isolated(adapter_path, |isolated| {
        start_fresh(isolated)?;
        validation_action(isolated, "x", staging, params)
    })?;
    if !validation.is_object() {
        return Err(BkError::state(
            "PRINT_VALIDATION_INVALID",
            "validation.js print_wall_thickness returned a non-object result",
        )
        .details(json!({ "result": validation })));
    }
    Ok(validation)
}

fn validation_str(errors: &mut Vec<String>, value: &Value, expected: &str, label: &str) {
    if value.as_str() != Some(expected) {
        errors.push(format!("{label}: expected '{expected}', got {value}"));
    }
}

fn validation_bool(errors: &mut Vec<String>, value: &Value, expected: bool, label: &str) {
    if value.as_bool() != Some(expected) {
        errors.push(format!("{label}: expected {expected}, got {value}"));
    }
}

fn validation_u64(errors: &mut Vec<String>, value: &Value, label: &str) -> u64 {
    match value.as_u64() {
        Some(number) => number,
        None => {
            errors.push(format!("{label}: expected unsigned integer, got {value}"));
            0
        }
    }
}

fn validation_f64(errors: &mut Vec<String>, value: &Value, label: &str) -> Option<f64> {
    match value.as_f64() {
        Some(number) if number.is_finite() => Some(number),
        _ => {
            errors.push(format!("{label}: expected finite number, got {value}"));
            None
        }
    }
}

struct PrintWallAssessment {
    passed: bool,
    min_value: Value,
    coverage_value: Value,
    evidence: Value,
    identity_errors: Vec<String>,
    vetoes: Vec<String>,
}

fn assess_print_wall_validation(
    request: &PrintValidationRequest,
    raw_stl: &StlReport,
    validation: &Value,
    tolerance_mm: f64,
) -> PrintWallAssessment {
    let nominal = request.min_wall_mm;
    let effective = print_wall_effective_threshold_mm();
    let mut errors = Vec::new();
    let mut vetoes = Vec::new();
    if !validation.is_object() {
        errors.push("validation result is not an object".into());
    }
    validation_str(
        &mut errors,
        &validation["schema"],
        "baku-kit/validation/1",
        "validation.schema",
    );
    validation_bool(&mut errors, &validation["ok"], true, "validation.ok");
    validation_str(
        &mut errors,
        &validation["op"],
        "print_wall_thickness",
        "validation.op",
    );
    validation_bool(
        &mut errors,
        &validation["read_only"],
        true,
        "validation.read_only",
    );
    validation_bool(
        &mut errors,
        &validation["changed"],
        false,
        "validation.changed",
    );
    validation_str(
        &mut errors,
        &validation["rule"],
        PRINT_WALL_VALIDATION_RULE,
        "validation.rule",
    );
    validation_str(
        &mut errors,
        &validation["units"],
        "millimeters",
        "validation.units",
    );
    let js_passed_value = validation["passed"].as_bool();
    if js_passed_value.is_none() {
        errors.push("validation.passed: expected boolean".into());
    }
    let js_passed = js_passed_value.unwrap_or(false);
    let scope = &validation["scope"];
    validation_str(
        &mut errors,
        &scope["kind"],
        "stl_file",
        "validation.scope.kind",
    );
    validation_str(
        &mut errors,
        &scope["path"],
        &request.stl_path,
        "validation.scope.path",
    );
    validation_str(
        &mut errors,
        &scope["format"],
        "binary_stl",
        "validation.scope.format",
    );
    validation_str(
        &mut errors,
        &scope["units"],
        "millimeters",
        "validation.scope.units",
    );
    validation_str(&mut errors, &scope["axes"], "Z-up", "validation.scope.axes");
    validation_str(
        &mut errors,
        &scope["stl_sha256"],
        &request.stl_sha256,
        "validation.scope.stl_sha256",
    );
    validation_u64(
        &mut errors,
        &scope["stl_bytes"],
        "validation.scope.stl_bytes",
    );
    if scope["stl_bytes"].as_u64() != Some(request.stl_bytes) {
        errors.push(format!(
            "validation.scope.stl_bytes mismatch: expected {}",
            request.stl_bytes
        ));
    }
    let check = match validation["checks"].as_array() {
        Some(checks) if checks.len() == 1 => &checks[0],
        Some(checks) => {
            errors.push(format!(
                "validation.checks must contain exactly one record, got {}",
                checks.len()
            ));
            checks.first().unwrap_or(&Value::Null)
        }
        None => {
            errors.push("validation.checks is missing or not an array".into());
            &Value::Null
        }
    };
    validation_str(
        &mut errors,
        &check["rule"],
        PRINT_WALL_VALIDATION_RULE,
        "validation check.rule",
    );
    validation_str(
        &mut errors,
        &check["stage"],
        "print-stl",
        "validation check.stage",
    );
    if check.get("part").is_none_or(|part| !part.is_null()) {
        errors.push("validation check.part must be null".into());
    }
    validation_str(&mut errors, &check["unit"], "mm", "validation check.unit");
    validation_str(
        &mut errors,
        &check["severity"],
        "required",
        "validation check.severity",
    );
    if check["threshold"].as_f64() != Some(nominal) {
        errors.push(format!(
            "validation check.threshold mismatch: expected {nominal}"
        ));
    }
    let check_status = check["status"].as_str().unwrap_or("");
    if !matches!(check_status, "pass" | "fail") {
        errors.push(format!(
            "validation check.status must be pass or fail, got {check_status:?}"
        ));
    }
    if (check_status == "pass") != js_passed {
        errors.push("validation.passed disagrees with check.status".into());
    }
    let evidence = &check["evidence"];
    validation_str(
        &mut errors,
        &evidence["schema"],
        "bk.checks/1",
        "validation evidence.schema",
    );
    validation_str(
        &mut errors,
        &evidence["rule"],
        PRINT_WALL_VALIDATION_RULE,
        "validation evidence.rule",
    );
    validation_str(
        &mut errors,
        &evidence["method"],
        "deterministic_near_edge_adaptive_grid_inward_ray_v1",
        "validation evidence.method",
    );
    validation_bool(
        &mut errors,
        &evidence["deterministic"],
        true,
        "validation evidence.deterministic",
    );
    if evidence["seed"].as_u64() != Some(0) {
        errors.push("validation evidence.seed must be 0".into());
    }
    validation_str(
        &mut errors,
        &evidence["units"],
        "millimeters",
        "validation evidence.units",
    );
    validation_str(
        &mut errors,
        &evidence["axes"],
        "Z-up",
        "validation evidence.axes",
    );
    validation_str(
        &mut errors,
        &evidence["format"],
        "binary_stl",
        "validation evidence.format",
    );
    validation_str(
        &mut errors,
        &evidence["stl_sha256"],
        &request.stl_sha256,
        "validation evidence.stl_sha256",
    );
    if evidence["stl_bytes"].as_u64() != Some(request.stl_bytes) {
        errors.push(format!(
            "validation evidence.stl_bytes mismatch: expected {}",
            request.stl_bytes
        ));
    }
    validation_str(
        &mut errors,
        &evidence["stl_path"],
        &request.stl_path,
        "validation evidence.stl_path",
    );
    validation_bool(
        &mut errors,
        &evidence["input_sha256_match"],
        true,
        "validation evidence.input_sha256_match",
    );
    if evidence["threshold_mm"].as_f64() != Some(nominal)
        || evidence["threshold"].as_f64() != Some(nominal)
    {
        errors.push(format!(
            "validation evidence threshold mismatch: expected nominal {nominal}"
        ));
    }
    if evidence["tolerance_mm"].as_f64() != Some(tolerance_mm)
        || evidence["tolerance"].as_f64() != Some(tolerance_mm)
    {
        errors.push(format!(
            "validation evidence tolerance mismatch: expected {tolerance_mm}"
        ));
    }
    if evidence["coverage_required"].as_f64() != Some(request.min_coverage_ratio) {
        errors.push(format!(
            "validation evidence.coverage_required mismatch: expected {}",
            request.min_coverage_ratio
        ));
    }
    validation_bool(
        &mut errors,
        &evidence["global_lower_bound"],
        false,
        "validation evidence.global_lower_bound",
    );

    let total = validation_u64(
        &mut errors,
        &evidence["total_triangles"],
        "validation evidence.total_triangles",
    );
    let sampled = validation_u64(
        &mut errors,
        &evidence["sampled_triangles"],
        "validation evidence.sampled_triangles",
    );
    let unresolved = validation_u64(
        &mut errors,
        &evidence["unresolved_triangles"],
        "validation evidence.unresolved_triangles",
    );
    let degenerate = validation_u64(
        &mut errors,
        &evidence["degenerate_triangles"],
        "validation evidence.degenerate_triangles",
    );
    let no_hit = validation_u64(
        &mut errors,
        &evidence["no_hit_triangles"],
        "validation evidence.no_hit_triangles",
    );
    let missing_count = validation_u64(
        &mut errors,
        &evidence["missing_count"],
        "validation evidence.missing_count",
    );
    let boundary = validation_u64(
        &mut errors,
        &evidence["boundary_edges"],
        "validation evidence.boundary_edges",
    );
    let non_manifold = validation_u64(
        &mut errors,
        &evidence["non_manifold_edges"],
        "validation evidence.non_manifold_edges",
    );
    let inconsistent = validation_u64(
        &mut errors,
        &evidence["inconsistent_edges"],
        "validation evidence.inconsistent_edges",
    );
    let self_intersections = validation_u64(
        &mut errors,
        &evidence["self_intersections"],
        "validation evidence.self_intersections",
    );
    let self_complete = evidence["self_intersection_check_complete"]
        .as_bool()
        .unwrap_or_else(|| {
            errors
                .push("validation evidence.self_intersection_check_complete is not boolean".into());
            false
        });
    let topology_ok = evidence["closed_manifold"].as_bool().unwrap_or_else(|| {
        errors.push("validation evidence.closed_manifold is not boolean".into());
        false
    });
    let watertight = evidence["watertight_topology"]
        .as_bool()
        .unwrap_or_else(|| {
            errors.push("validation evidence.watertight_topology is not boolean".into());
            false
        });
    let coverage_met = evidence["coverage_requirement_met"]
        .as_bool()
        .unwrap_or_else(|| {
            errors.push("validation evidence.coverage_requirement_met is not boolean".into());
            false
        });
    let threshold_met = evidence["threshold_met"].as_bool().unwrap_or_else(|| {
        errors.push("validation evidence.threshold_met is not boolean".into());
        false
    });
    let signed_volume = validation_f64(
        &mut errors,
        &evidence["signed_volume_mm3"],
        "validation evidence.signed_volume_mm3",
    );
    let orientation = evidence["orientation"].as_str().unwrap_or("");
    if orientation.is_empty() {
        errors.push("validation evidence.orientation is missing".into());
    }
    let min_value = evidence
        .get("min_sampled_wall_mm")
        .cloned()
        .unwrap_or(Value::Null);
    let min = match &min_value {
        Value::Null => None,
        Value::Number(number) => number.as_f64().filter(|value| value.is_finite()),
        _ => None,
    };
    if !min_value.is_null() && min.is_none() {
        errors.push(format!(
            "validation evidence.min_sampled_wall_mm is not a finite number or null: {min_value}"
        ));
    }
    let coverage_value = evidence
        .get("coverage_ratio")
        .cloned()
        .unwrap_or(Value::Null);
    let coverage = match &coverage_value {
        Value::Number(number) => number.as_f64().filter(|value| value.is_finite()),
        _ => None,
    };
    if coverage.is_none() {
        errors.push(format!(
            "validation evidence.coverage_ratio is not a finite number: {coverage_value}"
        ));
    }
    if check["measured"] != min_value {
        errors.push(format!(
            "validation check.measured {} does not equal evidence.min_sampled_wall_mm {}",
            check["measured"], min_value
        ));
    }
    if total != request.total_triangles {
        errors.push(format!(
            "total_triangles mismatch: JS {total}, request {}",
            request.total_triangles
        ));
    }
    if total != raw_stl.triangles {
        errors.push(format!(
            "total_triangles mismatch: JS {total}, Rust STL parser {}",
            raw_stl.triangles
        ));
    }
    if degenerate != request.degenerate_triangles {
        errors.push(format!(
            "degenerate_triangles mismatch: JS {degenerate}, request {}",
            request.degenerate_triangles
        ));
    }
    if degenerate != raw_stl.degenerate_triangles {
        errors.push(format!(
            "degenerate_triangles mismatch: JS {degenerate}, Rust STL parser {}",
            raw_stl.degenerate_triangles
        ));
    }
    if request.stl_bytes != raw_stl.bytes {
        errors.push(format!(
            "request bytes {}, Rust STL parser {}",
            request.stl_bytes, raw_stl.bytes
        ));
    }
    if sampled > total {
        errors.push(format!("sampled_triangles {sampled} exceeds total {total}"));
    }
    if unresolved != total.saturating_sub(sampled) {
        errors.push(format!(
            "unresolved_triangles {unresolved} does not equal total - sampled ({})",
            total.saturating_sub(sampled)
        ));
    }
    if missing_count != degenerate.saturating_add(no_hit) {
        errors.push(format!(
            "missing_count {missing_count} does not equal degenerate + no_hit ({})",
            degenerate.saturating_add(no_hit)
        ));
    }
    let expected_coverage_ratio = if total > 0 {
        sampled as f64 / total as f64
    } else {
        0.0
    };
    if let Some(coverage) = coverage {
        if (coverage - expected_coverage_ratio).abs() > 1e-12 {
            errors.push(format!(
                "coverage_ratio {coverage} does not match sampled/total {expected_coverage_ratio}"
            ));
        }
    }
    let expected_coverage_met = total > 0
        && if request.min_coverage_ratio == 1.0 {
            sampled == total
        } else {
            coverage.is_some_and(|ratio| ratio >= request.min_coverage_ratio)
        };
    if coverage_met != expected_coverage_met {
        errors.push(format!(
            "coverage_requirement_met {coverage_met} disagrees with counts/ratio ({expected_coverage_met})"
        ));
    }
    let expected_threshold_met = min.is_some_and(|value| value + tolerance_mm >= nominal);
    if threshold_met != expected_threshold_met {
        errors.push(format!(
            "threshold_met {threshold_met} disagrees with min + tolerance >= nominal ({expected_threshold_met})"
        ));
    }
    let expected_watertight = boundary == 0 && non_manifold == 0 && inconsistent == 0;
    if watertight != expected_watertight {
        errors.push(format!(
            "watertight_topology {watertight} disagrees with edge counts"
        ));
    }
    let expected_closed = expected_watertight && signed_volume.is_some_and(|volume| volume > 0.0);
    if topology_ok != expected_closed {
        errors.push(format!(
            "closed_manifold {topology_ok} disagrees with topology and signed volume"
        ));
    }
    let expected_orientation = match signed_volume {
        Some(volume) if volume > 0.0 => "outward",
        Some(volume) if volume < 0.0 => "inward",
        Some(_) => "zero",
        None => "",
    };
    if orientation != expected_orientation {
        errors.push(format!(
            "orientation '{orientation}' disagrees with signed volume ({expected_orientation})"
        ));
    }
    let rust_watertight = raw_stl.open_edges == 0
        && raw_stl.non_manifold_edges == 0
        && raw_stl.orientation_consistent;
    let rust_closed = rust_watertight && raw_stl.signed_volume_mm3 > 0.0;
    if topology_ok != rust_closed {
        errors.push(format!(
            "closed_manifold {topology_ok} disagrees with Rust STL parser ({rust_closed})"
        ));
    }
    if !self_complete {
        vetoes.push(
            "self-intersection check incomplete; self_intersections=0 cannot prove absence".into(),
        );
    }
    if self_intersections > 0 {
        vetoes.push(format!("self-intersections found: {self_intersections}"));
    }
    if !topology_ok {
        vetoes.push("STL is not a closed outward manifold".into());
    }
    if degenerate > 0 {
        vetoes.push(format!("degenerate triangles: {degenerate}"));
    }
    if no_hit > 0 || unresolved > 0 || missing_count > 0 {
        vetoes.push(format!(
            "wall-thickness measurement incomplete: no_hit={no_hit}, unresolved={unresolved}, missing={missing_count}"
        ));
    }
    if !expected_threshold_met {
        vetoes.push(format!(
            "sampled wall thickness does not meet nominal {nominal} mm within tolerance {tolerance_mm} mm (effective {effective} mm)"
        ));
    }
    if !expected_coverage_met {
        vetoes.push(format!(
            "coverage incomplete: sampled {sampled}/{total} triangles (ratio {expected_coverage_ratio})"
        ));
    }
    if !js_passed {
        vetoes.push("JS validation passed=false".into());
    }
    let expected_passed = total > 0
        && degenerate == 0
        && no_hit == 0
        && unresolved == 0
        && missing_count == 0
        && expected_closed
        && self_complete
        && self_intersections == 0
        && expected_threshold_met
        && expected_coverage_met;
    if js_passed != expected_passed {
        errors.push(format!(
            "validation.passed {js_passed} disagrees with independent veto conditions ({expected_passed})"
        ));
    }
    let passed = errors.is_empty() && vetoes.is_empty() && js_passed && expected_passed;
    let self_verdict = if !self_complete {
        "incomplete_not_clear"
    } else if self_intersections == 0 {
        "clear"
    } else {
        "self_intersections_found"
    };
    let rust_independent = json!({
        "stl_sha256": request.stl_sha256,
        "stl_bytes": request.stl_bytes,
        "raw_parser_bytes": raw_stl.bytes,
        "total_triangles": request.total_triangles,
        "raw_parser_triangles": raw_stl.triangles,
        "degenerate_triangles": request.degenerate_triangles,
        "raw_parser_degenerate_triangles": raw_stl.degenerate_triangles,
        "raw_parser_open_edges": raw_stl.open_edges,
        "raw_parser_non_manifold_edges": raw_stl.non_manifold_edges,
        "raw_parser_orientation_consistent": raw_stl.orientation_consistent,
        "raw_parser_signed_volume_mm3": raw_stl.signed_volume_mm3,
        "raw_parser_closed_manifold": rust_closed,
    });
    let mut summary = json!({
        "available": true,
        "request": request,
        "validation": validation,
        "validation_passed": js_passed,
        "passed": passed,
        "identity_errors": errors,
        "vetoes": vetoes,
        "units": "millimeters",
        "axes": "Z-up",
        "format": "binary_stl",
        "method": evidence["method"],
        "stl_sha256": evidence["stl_sha256"],
        "stl_bytes": evidence["stl_bytes"],
        "stl_path": evidence["stl_path"],
        "min_sampled_wall_mm": min_value,
        "total_triangles": total,
        "sampled_triangles": sampled,
        "unresolved_triangles": unresolved,
        "degenerate_triangles": degenerate,
        "no_hit_triangles": no_hit,
        "missing_count": missing_count,
        "coverage_ratio": coverage_value,
        "coverage_requirement_met": coverage_met,
    });
    let rest = json!({
        "coverage_required": request.min_coverage_ratio,
        "threshold_mm": nominal,
        "nominal_threshold_mm": nominal,
        "tolerance_mm": tolerance_mm,
        "effective_threshold_mm": effective,
        "threshold_met": threshold_met,
        "comparison": "min_sampled_wall_mm + tolerance_mm >= threshold_mm",
        "closed_manifold": topology_ok,
        "topology_ok": topology_ok,
        "watertight_topology": watertight,
        "orientation": orientation,
        "signed_volume_mm3": signed_volume,
        "boundary_edges": boundary,
        "non_manifold_edges": non_manifold,
        "inconsistent_edges": inconsistent,
        "self_intersections": self_intersections,
        "self_intersection_check_complete": self_complete,
        "self_intersection_verdict": self_verdict,
        "rust_independent": rust_independent,
        "coverage_definition": "valid_measured_non_degenerate_triangles / total_triangles",
        "coverage_note": "triangle-level sampled coverage is not a global minimum-wall guarantee",
        "validator": "scripts/validation.js print_wall_thickness",
    });
    if let (Some(target), Some(extra)) = (summary.as_object_mut(), rest.as_object()) {
        for (key, value) in extra {
            target.insert(key.clone(), value.clone());
        }
    }
    PrintWallAssessment {
        passed,
        min_value,
        coverage_value,
        evidence: summary,
        identity_errors: errors,
        vetoes,
    }
}

fn add_print_wall_checks(
    records: &mut Vec<CheckRecord>,
    plan: &CheckPlan,
    request: &PrintValidationRequest,
    raw_stl: &StlReport,
    validation: Option<&Value>,
) -> Result<(), BkError> {
    let Some(validation) = validation else {
        let unavailable = json!({
            "available": false,
            "reason": "Print wall validation result is unavailable; no thickness measurement or self-intersection clearance was produced.",
            "request": request,
            "self_intersection_checked": false,
            "self_intersection_check_complete": null,
            "self_intersections": null,
            "self_intersection_verdict": "not_checked",
            "digest_independently_verified": true,
            "nominal_threshold_mm": PRINT_WALL_NOMINAL_MIN_MM,
            "tolerance_mm": PRINT_WALL_NUMERIC_TOLERANCE_MM,
            "effective_threshold_mm": print_wall_effective_threshold_mm(),
            "coverage_definition": "valid_measured_non_degenerate_triangles / total_triangles",
            "coverage_note": "triangle-level sample coverage is not a global minimum-wall guarantee",
            "min_samples_per_non_degenerate_triangle": request.min_samples_per_non_degenerate_triangle,
            "degenerate_triangles_allowed": 0,
        });
        add_skipped_check(
            records,
            plan,
            "print.wall_thickness_min",
            unavailable.clone(),
            "sampled wall thickness is unavailable because print validation did not produce a result",
        )?;
        add_skipped_check(
            records,
            plan,
            "print.wall_thickness_coverage",
            unavailable,
            "sampled wall-thickness coverage is unavailable because print validation did not produce a result",
        )?;
        return Ok(());
    };
    let assessment = assess_print_wall_validation(
        request,
        raw_stl,
        validation,
        PRINT_WALL_NUMERIC_TOLERANCE_MM,
    );
    let failed_summary = if assessment.identity_errors.is_empty() {
        assessment.vetoes.join("; ")
    } else if assessment.vetoes.is_empty() {
        assessment.identity_errors.join("; ")
    } else {
        format!(
            "{}; {}",
            assessment.identity_errors.join("; "),
            assessment.vetoes.join("; ")
        )
    };
    let message_min = if assessment.passed {
        "sampled wall thickness meets the nominal print threshold within the explicit numeric tolerance and every veto condition is clear".into()
    } else {
        format!("print wall thickness validation failed: {}", failed_summary)
    };
    let message_coverage = if assessment.passed {
        "every non-degenerate STL triangle has a valid wall-thickness measurement and every veto condition is clear".into()
    } else {
        format!(
            "print wall-thickness coverage validation failed: {}",
            failed_summary
        )
    };
    add_check(
        records,
        plan,
        "print.wall_thickness_min",
        assessment.min_value.clone(),
        assessment.evidence.clone(),
        assessment.passed,
        &message_min,
    )?;
    add_check(
        records,
        plan,
        "print.wall_thickness_coverage",
        assessment.coverage_value.clone(),
        assessment.evidence,
        assessment.passed,
        &message_coverage,
    )?;
    Ok(())
}

fn staging_failure_manifest(staging: &Path, out: &Path, error: &BkError) -> Result<(), BkError> {
    let manifest_path = staging.join("manifest.json");
    let mut manifest = if manifest_path.is_file() {
        super::common::read_json(&manifest_path).unwrap_or_else(|_| json!({}))
    } else {
        json!({ "schema": DELIVERY_SCHEMA, "created_at_unix_ms": now_unix_ms() })
    };
    let checks_passed = manifest["checks"]["gate"]["passed"]
        .as_bool()
        .unwrap_or(false);
    manifest["result"] = json!({
        "command_ok": false,
        "checks_passed": checks_passed,
        "allowed_to_publish": false,
        "published": false,
    });
    manifest["error"] = json!({
        "code": error.code,
        "message": error.message,
        "details": error.details,
    });
    manifest["output"] = json!(out.display().to_string());
    manifest["diagnostics"] = json!(true);
    write_json(&manifest_path, &manifest)?;
    write_json(
        &staging.join("error.json"),
        &json!({
            "schema": "bk.delivery.error/1",
            "created_at_unix_ms": now_unix_ms(),
            "error": {
                "code": error.code,
                "message": error.message,
                "fix_hint": error.fix_hint,
                "details": error.details,
            },
        }),
    )?;
    Ok(())
}

fn deliver_stage(
    config: &Config,
    session: &str,
    request: &DeliverRequest,
    out: &Path,
    staging: &Path,
    protected: &[ProtectedPath],
) -> Result<Value, BkError> {
    let adapter = config.adapter()?;
    let freeze_request =
        FreezeRequest::new(request.source.clone()).expect_sequence(request.expected_sequence);
    let freeze_dir = staging.join("freeze");
    let freeze = freeze_scene(config, session, &freeze_request, &freeze_dir)?;
    let freeze_manifest = super::common::read_json(&freeze.manifest_path)?;
    if freeze_manifest != freeze.manifest {
        return Err(BkError::state(
            "FREEZE_VERIFY_FAILED",
            "Freeze manifest on disk differs from the returned manifest",
        ));
    }
    let gate_decision = crate::scene::run_sim_gate_on_blend(
        &adapter,
        &freeze.source_blend,
        "delivery",
        "CPU",
        false,
    )?;
    if !gate_decision.allowed {
        return Err(crate::scene::sim_gate_error(&gate_decision));
    }
    let (freeze_manifest_sha256, freeze_manifest_bytes) = sha256::hash_file(&freeze.manifest_path)
        .map_err(|err| io_error(format!("Could not hash freeze manifest: {err}")))?;
    let mut all_protected = protected.to_vec();
    all_protected.extend(protected_from_freeze(&freeze_manifest));
    let freeze_dir = freeze.dir;
    let inventory = freeze_manifest["inventory"].clone();
    let source_geometry = freeze_manifest["geometry"].clone();
    let source_bounds = bounds_from_json(&source_geometry["bounds"]).ok_or_else(|| {
        BkError::state(
            "FREEZE_VERIFY_FAILED",
            "Frozen source inspection has no world bounds",
        )
    })?;
    let source_triangles = source_geometry["triangles"].as_u64().unwrap_or(0);
    let dependencies = freeze_manifest["dependencies"].clone();
    let freeze_source_sha = freeze_manifest["source_blend"]["sha256"]
        .as_str()
        .unwrap_or("")
        .to_string();
    let expected_stl_bounds = scaled_bounds(&source_bounds, 1000.0);
    let profile = request.profile;
    let (has_glb, has_stl) = output_formats(profile);
    let source_parts = parts_by_name(&source_geometry["parts"]);
    let mut allowed_parts: Vec<String> = Vec::new();
    for part in source_parts.values() {
        if let Some(id) = part["id"].as_str().filter(|id| !id.trim().is_empty()) {
            if !allowed_parts.iter().any(|item| item == id) {
                allowed_parts.push(id.to_string());
            }
        }
    }
    allowed_parts.sort();
    let plan = build_check_plan(profile, &freeze_manifest, &allowed_parts)?;

    let work_dir = staging.join(".work");
    let staging_prefix = staging.display().to_string();
    let output_prefix = out.display().to_string();
    let mut glb_stage = if has_glb {
        Some(build_glb_stage(
            &adapter.path,
            &freeze_dir,
            &work_dir,
            staging,
        )?)
    } else {
        None
    };
    let mut stl_stage = if has_stl {
        Some(build_stl_stage(
            &adapter.path,
            &freeze_dir,
            &work_dir,
            staging,
        )?)
    } else {
        None
    };
    if let Some(glb) = &mut glb_stage {
        rewrite_prefix(&mut glb.export, &staging_prefix, &output_prefix);
        rewrite_prefix(&mut glb.readback_import, &staging_prefix, &output_prefix);
    }
    if let Some(stl) = &mut stl_stage {
        rewrite_prefix(&mut stl.export, &staging_prefix, &output_prefix);
        rewrite_prefix(&mut stl.readback_import, &staging_prefix, &output_prefix);
    }
    let film_stage = if profile == Some(DeliveryProfile::Film) {
        Some(build_film_stage(
            &adapter.path,
            &freeze_dir,
            &freeze_manifest,
        )?)
    } else {
        None
    };
    let freeze_runtime_version = freeze_manifest["runtime_version"]
        .as_str()
        .filter(|version| !version.trim().is_empty())
        .ok_or_else(|| {
            BkError::state(
                "FREEZE_VERIFY_FAILED",
                "Frozen manifest has no runtime version for product rendering or game optimization",
            )
        })?
        .to_string();
    let mut render_stage: Option<Value> = None;
    if profile == Some(DeliveryProfile::Product) {
        let glb = glb_stage.as_ref().ok_or_else(|| {
            BkError::state(
                "INVALID_CHECK_PLAN",
                "Product profile has no final GLB output for rendering",
            )
        })?;
        let evidence = crate::studio::render_product(
            config,
            &crate::studio::StudioRequest::new(
                staging.join("web").join("asset.glb"),
                staging.to_path_buf(),
            ),
        )?;
        render_stage = Some(build_render_stage(
            staging,
            &evidence,
            &glb.sha256,
            glb.bytes,
            glb.raw.triangles,
            &freeze_runtime_version,
            &allowed_parts,
        )?);
    }
    let mut game_outcomes: BTreeMap<String, GameRoleOutcome> = BTreeMap::new();
    if profile == Some(DeliveryProfile::Game) {
        let glb = glb_stage.as_ref().ok_or_else(|| {
            BkError::state(
                "INVALID_CHECK_PLAN",
                "Game profile has no baseline GLB output",
            )
        })?;
        let base_glb_path = staging.join("web").join("asset.glb");
        let base_diagonal_m = raw_diagonal_m(&glb.raw);
        let runtime_identity = freeze_manifest["runtime_identity"].clone();
        for (role, lod, ratio, relative_path) in [
            ("lod", Some(1u32), GAME_LOD1_RATIO, "game/lod1.glb"),
            (
                "collision",
                None,
                GAME_COLLISION_RATIO,
                "game/collision.glb",
            ),
        ] {
            let artifact_path = staging.join(relative_path);
            let input = GameRoleInput {
                adapter_path: &adapter.path,
                base_glb_path: &base_glb_path,
                base_raw: &glb.raw,
                base_sha256: &glb.sha256,
                base_bytes: glb.bytes,
                base_relative_path: "web/asset.glb",
                base_diagonal_m,
                artifact_path: &artifact_path,
                artifact_relative_path: relative_path,
                work_dir: &work_dir,
                role,
                lod,
                ratio,
                target_parts: &allowed_parts,
                freeze_runtime_version: &freeze_runtime_version,
                runtime_identity: &runtime_identity,
            };
            let outcome = build_game_role(&input);
            game_outcomes.insert(role.to_string(), outcome);
        }
    }

    let (freeze_sha_after, _) = sha256::hash_file(&freeze.source_blend)
        .map_err(|err| io_error(format!("Could not hash frozen source: {err}")))?;
    let freeze_source_intact = freeze_sha_after == freeze_source_sha;
    let mut frozen_files_ok = true;
    let mut frozen_file_evidence = Vec::new();
    for file in dependencies["files"].as_array().into_iter().flatten() {
        let package_path = file["package_path"].as_str().unwrap_or("");
        let expected = file["sha256"].as_str().unwrap_or("");
        let path = freeze_dir.join(package_path);
        let actual = sha256::hash_file(&path).ok();
        let matched = actual.as_ref().is_some_and(|(sha, _)| sha == expected);
        if !matched {
            frozen_files_ok = false;
        }
        frozen_file_evidence.push(json!({
            "package_path": package_path,
            "expected_sha256": expected,
            "actual_sha256": actual.as_ref().map(|(sha, _)| sha.clone()),
            "matched": matched,
        }));
    }

    let dependency_binding: Vec<Value> = dependencies["files"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|file| {
            json!({
                "path": format!("freeze/{}", file["package_path"].as_str().unwrap_or("")),
                "package_path": file["package_path"],
                "sha256": file["sha256"],
                "bytes": file["bytes"],
            })
        })
        .collect();
    let mut binding_outputs = Map::new();
    if let Some(glb) = &glb_stage {
        let raw_diagonal_m = glb
            .raw
            .bounds_zup_meters
            .map(|bounds| {
                let dimensions = bounds.dimensions();
                (dimensions[0] * dimensions[0]
                    + dimensions[1] * dimensions[1]
                    + dimensions[2] * dimensions[2])
                    .sqrt()
            })
            .unwrap_or(0.0);
        binding_outputs.insert(
            "glb".into(),
            json!({
                "format": "glb",
                "lod": 0,
                "path": "web/asset.glb",
                "sha256": glb.sha256,
                "bytes": glb.bytes,
                "units": "meters",
                "parent_role": "freeze",
                "parent_sha256": freeze_source_sha,
                "raw_triangles": glb.raw.triangles,
                "raw_diagonal_m": raw_diagonal_m,
                "raw_texture_count": glb.raw.images.len(),
                "raw_max_texture_px": glb.raw.max_texture_edge_px(),
            }),
        );
    }
    if let Some(stl) = &stl_stage {
        binding_outputs.insert(
            "stl".into(),
            json!({
                "format": "stl",
                "lod": 0,
                "path": "print/asset.stl",
                "sha256": stl.sha256,
                "bytes": stl.bytes,
                "units": "millimeters",
                "parent_role": "freeze",
                "parent_sha256": freeze_source_sha,
            }),
        );
    }
    if let Some(glb) = &glb_stage {
        for (role, outcome) in &game_outcomes {
            if let Some(artifact) = &outcome.artifact {
                binding_outputs.insert(role.clone(), game_binding_output(artifact, &glb.sha256));
            }
        }
    }
    if let Some(render) = &render_stage {
        binding_outputs.insert("render".into(), render.clone());
    }
    let binding = json!({
        "policy_version": POLICY_VERSION,
        "profile": plan.profile,
        "freeze": {
            "manifest_path": "freeze/manifest.json",
            "manifest_sha256": freeze_manifest_sha256,
            "manifest_bytes": freeze_manifest_bytes,
            "source_path": "freeze/source.blend",
            "source_blend_sha256": freeze_source_sha,
            "source_blend_bytes": freeze_manifest["source_blend"]["bytes"],
            "input_sha256": freeze_manifest["source_blend"]["input_sha256"],
            "runtime_version": freeze_manifest["runtime_version"],
            "runtime_identity": freeze_manifest["runtime_identity"],
            "dependencies": dependency_binding,
            "source": freeze_manifest["source"],
        },
        "outputs": Value::Object(binding_outputs),
        "part_ids": allowed_parts,
    });

    let mut records: Vec<CheckRecord> = Vec::new();
    add_check(
        &mut records,
        &plan,
        "freeze.source_integrity",
        json!(freeze_sha_after),
        json!({
            "source": freeze_manifest["source"],
            "source_blend": freeze_manifest["source_blend"],
            "runtime_version": freeze_manifest["runtime_version"],
            "hash_before": freeze_source_sha,
            "hash_after": freeze_sha_after,
        }),
        freeze_source_intact,
        "frozen source blend matches its recorded digest before and after output copies",
    )?;
    add_check(
        &mut records,
        &plan,
        "freeze.dependencies_complete",
        json!(dependencies["files"].as_array().map(Vec::len).unwrap_or(0)),
        json!({
            "images": dependencies["images"],
            "files": frozen_file_evidence,
            "libraries": dependencies["libraries"],
            "unsupported": dependencies["unsupported"],
            "cache_files": dependencies["cache_files"],
            "external_caches": dependencies["external_caches"],
        }),
        frozen_files_ok
            && dependencies["libraries"]
                .as_array()
                .is_some_and(Vec::is_empty)
            && dependencies["unsupported"]
                .as_array()
                .is_some_and(Vec::is_empty)
            && dependencies["cache_files"]
                .as_array()
                .is_some_and(Vec::is_empty)
            && dependencies["external_caches"]
                .as_array()
                .is_some_and(Vec::is_empty),
        "external dependencies are frozen as package files and verified byte for byte",
    )?;

    let mut materials_analysis: Option<MaterialAnalysis> = None;
    let mut textures_analysis: Option<TextureAnalysis> = None;
    let mut ids_analysis: Option<WebIdsAnalysis> = None;
    let mut web_preservation_flags = None;
    if let Some(glb) = &glb_stage {
        let glb_raw = &glb.raw;
        let glb_export = &glb.export;
        let glb_import = &glb.readback_import;
        let glb_readback_geometry = &glb.readback_geometry;
        let glb_readback_inventory = &glb.readback_inventory;
        let raw_web_bounds = glb_raw.bounds_zup_meters;
        let web_raw_bounds_pass = raw_web_bounds
            .as_ref()
            .is_some_and(|bounds| bounds_match(bounds, &source_bounds, GLB_TOLERANCE_M));
        let web_raw_bounds_diff = raw_web_bounds
            .as_ref()
            .map(|bounds| bounds_difference(bounds, &source_bounds));
        add_check(
            &mut records,
            &plan,
            "web.raw_bounds_m",
            json!(web_raw_bounds_diff),
            json!({
                "raw_bounds_gltf_meters": glb_raw.bounds_gltf_meters.map(|b| b.to_json()),
                "raw_bounds_zup_meters": raw_web_bounds.as_ref().copied().map(Bounds::to_json),
                "raw_dimensions_meters": glb_raw.dimensions_meters,
                "source_bounds_meters": source_bounds.to_json(),
                "source_dimensions_meters": source_bounds.dimensions(),
                "axis_mapping": "glTF Y-up to Blender Z-up: (x, y, z) <- (x, -z_gltf, y_gltf)",
            }),
            web_raw_bounds_pass,
            "raw GLB world bounds in metres match the frozen source bounds",
        )?;
        add_check(
            &mut records,
            &plan,
            "web.raw_triangles",
            json!(glb_raw.triangles),
            json!({
                "raw_triangles": glb_raw.triangles,
                "source_triangles": source_triangles,
                "meshes": glb_raw.meshes,
            }),
            glb_raw.triangles == source_triangles,
            "raw GLB triangle count matches the frozen source",
        )?;
        let readback_web_bounds = bounds_from_json(&glb_readback_geometry["bounds"]);
        let web_readback_bounds_pass = readback_web_bounds
            .as_ref()
            .is_some_and(|bounds| bounds_match(bounds, &source_bounds, GLB_TOLERANCE_M));
        let web_readback_bounds_diff = readback_web_bounds
            .as_ref()
            .map(|bounds| bounds_difference(bounds, &source_bounds));
        let readback_web_triangles = glb_readback_geometry["triangles"].as_u64().unwrap_or(0);
        let readback_geometry_parts = parts_by_name(&glb_readback_geometry["parts"]);
        let readback_import_parts = parts_by_name(&glb_import["parts"]);
        let export_parts = parts_by_name(&glb_export["parts"]);
        let mut readback_part_mismatches = Vec::new();
        for (name, source) in &source_parts {
            match readback_geometry_parts.get(name) {
                Some(readback) => {
                    if source["triangles"] != readback["triangles"] {
                        readback_part_mismatches.push(json!({
                            "name": name,
                            "kind": "triangles",
                            "source": source["triangles"],
                            "readback": readback["triangles"],
                        }));
                    }
                    let a = bounds_from_json(&source["bounds"]);
                    let b = bounds_from_json(&readback["bounds"]);
                    if let (Some(a), Some(b)) = (a, b) {
                        if !bounds_match(&a, &b, GLB_TOLERANCE_M) {
                            readback_part_mismatches.push(json!({
                                "name": name,
                                "kind": "bounds",
                                "source": source["bounds"],
                                "readback": readback["bounds"],
                            }));
                        }
                    }
                }
                None => readback_part_mismatches.push(json!({
                    "name": name,
                    "kind": "missing_part",
                })),
            }
        }
        add_check(
            &mut records,
            &plan,
            "web.readback_bounds_m",
            json!(web_readback_bounds_diff),
            json!({
                "readback_bounds_meters": readback_web_bounds.as_ref().copied().map(Bounds::to_json),
                "readback_dimensions_meters": glb_readback_geometry["dimensions"],
                "source_bounds_meters": source_bounds.to_json(),
                "part_mismatches": readback_part_mismatches,
                "readback_session": "fresh isolated runtime with empty scene",
            }),
            web_readback_bounds_pass,
            "fresh-session GLB readback bounds in metres match the frozen source",
        )?;
        add_check(
            &mut records,
            &plan,
            "web.readback_triangles",
            json!(readback_web_triangles),
            json!({
                "readback_triangles": readback_web_triangles,
                "source_triangles": source_triangles,
                "readback_parts": glb_readback_geometry["parts"],
                "part_mismatches": readback_part_mismatches,
            }),
            readback_web_triangles == source_triangles && readback_part_mismatches.is_empty(),
            "fresh-session GLB readback triangle count matches the frozen source",
        )?;
        let ids = analyze_web_ids(
            &source_parts,
            &export_parts,
            &readback_import_parts,
            &readback_geometry_parts,
            glb_raw,
        );
        add_check(
            &mut records,
            &plan,
            "web.ids",
            json!(ids.id_mismatches),
            json!({
                "export_ids": ids.export_ids,
                "raw_ids": ids.raw_ids,
                "readback_ids": ids.readback_ids,
                "issues": ids.issues,
            }),
            ids.id_mismatches == 0,
            "part IDs survive raw GLB extras and fresh-session import",
        )?;
        add_check(
            &mut records,
            &plan,
            "web.hierarchy",
            json!(ids.hierarchy_mismatches),
            json!({
                "export_ids": ids.export_ids,
                "raw_ids": ids.raw_ids,
                "readback_ids": ids.readback_ids,
                "issues": ids.issues,
            }),
            ids.hierarchy_mismatches == 0,
            "parent hierarchy survives raw GLB nodes and fresh-session import",
        )?;
        let materials =
            analyze_materials(&inventory, &dependencies, glb_raw, glb_readback_inventory);
        add_check(
            &mut records,
            &plan,
            "web.materials",
            json!(materials.issues.len()),
            json!({
                "expected_materials": materials.expected_materials,
                "raw_materials": materials.raw_materials,
                "readback_materials": materials.readback_materials,
                "complex_node_materials": materials.complex_materials,
                "parameter_losses": materials.parameter_losses,
                "inactive_parameter_changes": materials.inactive_parameter_changes,
                "issues": materials.issues,
                "note": "complex node graphs and lost or unverified Principled inputs are reported as losses; inactive unlinked zero-weight parameter changes are recorded as non-blocking evidence",
            }),
            materials.issues.is_empty(),
            "material names and image-backed channels survive GLB export and readback",
        )?;
        let textures = analyze_textures(&dependencies, glb_raw, glb_readback_inventory);
        let web_textures_pass = textures.missing_hashes.is_empty()
            && textures.readback_packed
            && (textures.source_material_images == 0 || !glb_raw.images.is_empty());
        add_check(
            &mut records,
            &plan,
            "web.textures",
            json!(textures.missing_hashes.len()),
            json!({
                "expected_hashes": textures.expected_hashes,
                "matched": textures.matched,
                "missing": textures.missing_hashes,
                "raw_embedded_hashes": textures.raw_embedded_hashes,
                "raw_images": glb_raw.images,
                "readback_images": textures.readback_images,
                "readback_packed": textures.readback_packed,
                "source_material_images": textures.source_material_images,
            }),
            web_textures_pass,
            "material texture bytes are embedded in the GLB and present as packed images after readback",
        )?;
        add_check(
            &mut records,
            &plan,
            "web.no_external_uris",
            json!(glb_raw.external_uris.len()),
            json!({
                "external_uris": glb_raw.external_uris,
                "buffers": glb_raw.buffers,
                "images": glb_raw.images,
                "extensions_used": glb_raw.extensions_used,
                "extensions_required": glb_raw.extensions_required,
            }),
            glb_raw.external_uris.is_empty(),
            "GLB buffers and images are embedded without external URIs",
        )?;
        web_preservation_flags = Some(WebPreservationFlags {
            materials: materials.issues.is_empty(),
            ids: ids.id_mismatches == 0,
            hierarchy: ids.hierarchy_mismatches == 0,
            textures: web_textures_pass,
        });
        materials_analysis = Some(materials);
        textures_analysis = Some(textures);
        ids_analysis = Some(ids);
    }

    if let Some(stl) = &stl_stage {
        let stl_raw = &stl.raw;
        let stl_export = &stl.export;
        let stl_import = &stl.readback_import;
        let raw_print_bounds = stl_raw.bounds_mm;
        let print_raw_bounds_pass = raw_print_bounds
            .as_ref()
            .is_some_and(|bounds| bounds_match(bounds, &expected_stl_bounds, STL_TOLERANCE_MM));
        let print_raw_bounds_diff = raw_print_bounds
            .as_ref()
            .map(|bounds| bounds_difference(bounds, &expected_stl_bounds));
        add_check(
            &mut records,
            &plan,
            "print.raw_bounds_mm_zup",
            json!(print_raw_bounds_diff),
            json!({
                "raw_bounds_mm": raw_print_bounds.as_ref().copied().map(Bounds::to_json),
                "raw_dimensions_mm": stl_raw.dimensions_mm,
                "expected_bounds_mm": expected_stl_bounds.to_json(),
                "source_bounds_meters": source_bounds.to_json(),
                "axes": {"up": "Z", "forward": "Y", "units": "millimeters"},
                "export_report": stl_export,
            }),
            print_raw_bounds_pass,
            "raw binary STL bounds in millimetres match Z-up source bounds",
        )?;
        add_check(
            &mut records,
            &plan,
            "print.raw_triangles",
            json!(stl_raw.triangles),
            json!({
                "raw_triangles": stl_raw.triangles,
                "source_triangles": source_triangles,
                "unique_vertices": stl_raw.unique_vertices,
            }),
            stl_raw.triangles == source_triangles,
            "raw STL triangle count matches the frozen source",
        )?;
        add_check(
            &mut records,
            &plan,
            "print.single_shell",
            json!(stl_raw.shells),
            json!({
                "shells": stl_raw.shells,
                "shell_details": stl_raw.shell_details,
                "weld_tolerance_mm": stl_raw.weld_tolerance_mm,
                "profile_default": "print delivery defaults to exactly one connected shell",
            }),
            stl_raw.shells == 1,
            "print delivery defaults to exactly one connected shell",
        )?;
        let closed_manifold_pass = stl_raw.open_edges == 0
            && stl_raw.non_manifold_edges == 0
            && stl_raw.degenerate_triangles == 0
            && stl_raw.orientation_consistent
            && stl_raw.signed_volume_mm3 > 0.0;
        add_check(
            &mut records,
            &plan,
            "print.closed_manifold",
            json!(closed_manifold_pass),
            json!({
                "open_edges": stl_raw.open_edges,
                "non_manifold_edges": stl_raw.non_manifold_edges,
                "degenerate_triangles": stl_raw.degenerate_triangles,
                "orientation_consistent": stl_raw.orientation_consistent,
                "signed_volume_mm3": stl_raw.signed_volume_mm3,
                "weld_tolerance_mm": stl_raw.weld_tolerance_mm,
            }),
            closed_manifold_pass,
            "STL is closed, manifold, non-degenerate and consistently oriented outward",
        )?;
        let readback_stl_bounds = bounds_from_json(&stl.readback_geometry["bounds"]);
        let print_readback_bounds_pass = readback_stl_bounds
            .as_ref()
            .is_some_and(|bounds| bounds_match(bounds, &source_bounds, STL_READBACK_TOLERANCE_M));
        let print_readback_bounds_diff = readback_stl_bounds
            .as_ref()
            .map(|bounds| bounds_difference(bounds, &source_bounds));
        let readback_stl_triangles = stl.readback_geometry["triangles"].as_u64().unwrap_or(0);
        add_check(
            &mut records,
            &plan,
            "print.readback_bounds_m",
            json!(print_readback_bounds_diff),
            json!({
                "readback_bounds_meters": readback_stl_bounds.as_ref().copied().map(Bounds::to_json),
                "readback_dimensions_meters": stl.readback_geometry["dimensions"],
                "source_bounds_meters": source_bounds.to_json(),
                "import": stl_import,
                "import_scale": "wm.stl_import global_scale=0.001 converts millimetres to metres",
                "readback_session": "fresh isolated runtime with empty scene",
            }),
            print_readback_bounds_pass,
            "fresh-session STL readback bounds in metres match the frozen source",
        )?;
        add_check(
            &mut records,
            &plan,
            "print.readback_triangles",
            json!(readback_stl_triangles),
            json!({
                "readback_triangles": readback_stl_triangles,
                "source_triangles": source_triangles,
                "readback_parts": stl.readback_geometry["parts"],
                "import": stl_import,
            }),
            readback_stl_triangles == source_triangles,
            "fresh-session STL readback triangle count matches the frozen source",
        )?;
    }

    if let Some(film) = &film_stage {
        let expected_images = expected_freeze_images(&freeze_manifest);
        let verified_images = film.verify["images"].as_array().map(Vec::len).unwrap_or(0);
        let geometry_matches = film.geometry == freeze_manifest["geometry"];
        let dependencies_verified = film.verify["action"].as_str() == Some("verify")
            && verified_images == expected_images.len()
            && frozen_files_ok
            && dependencies["libraries"]
                .as_array()
                .is_some_and(Vec::is_empty)
            && dependencies["unsupported"]
                .as_array()
                .is_some_and(Vec::is_empty);
        let freeze_structure = canonical_editable_structure(&inventory);
        let fresh_structure = canonical_editable_structure(&film.inventory);
        let structure_matches = freeze_structure == fresh_structure;
        let fresh_counts = &film.inventory["counts"];
        let object_count = fresh_counts["objects"].as_u64().unwrap_or(0);
        let mesh_count = fresh_counts["meshes"].as_u64().unwrap_or(0);
        let modifier_count: u64 = film.inventory["objects"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|object| object["modifiers"].as_array().map(Vec::len).unwrap_or(0) as u64)
            .sum();
        let editable_ok = structure_matches
            && object_count > 0
            && mesh_count > 0
            && film.source_sha256 == freeze_source_sha;
        add_check(
            &mut records,
            &plan,
            "film.editable_source",
            json!(editable_ok),
            json!({
                "source_blend": {
                    "path": "freeze/source.blend",
                    "sha256": film.source_sha256,
                    "bytes": film.source_bytes,
                },
                "runtime_version": freeze_manifest["runtime_version"],
                "structure_matches_freeze_inventory": structure_matches,
                "objects": object_count,
                "meshes": mesh_count,
                "modifiers": modifier_count,
                "source_structure": freeze_structure,
                "reopened_structure": fresh_structure,
                "edited_structure_note": "objects, base mesh topology, modifier stack and settings, material nodes and images, worlds, armatures and actions are compared, not only evaluated bounds or triangle counts",
            }),
            editable_ok,
            "frozen blender source preserves editable objects, original topology, modifiers, materials and rig data",
        )?;
        add_check(
            &mut records,
            &plan,
            "film.dependencies",
            json!(dependencies_verified),
            json!({
                "expected_images": expected_images,
                "verified_image_count": verified_images,
                "verify_report": film.verify,
                "frozen_files": frozen_file_evidence,
                "libraries": dependencies["libraries"],
                "unsupported": dependencies["unsupported"],
                "cache_files": dependencies["cache_files"],
                "external_caches": dependencies["external_caches"],
            }),
            dependencies_verified
                && dependencies["cache_files"]
                    .as_array()
                    .is_some_and(Vec::is_empty)
                && dependencies["external_caches"]
                    .as_array()
                    .is_some_and(Vec::is_empty),
            "all frozen dependencies reopen from the delivered package without external paths",
        )?;
        let fresh_ok = geometry_matches
            && film.verify["action"].as_str() == Some("verify")
            && film.source_sha256 == freeze_source_sha;
        add_check(
            &mut records,
            &plan,
            "film.fresh_runtime_reopen",
            json!(fresh_ok),
            json!({
                "fresh_runtime_version": freeze_manifest["runtime_version"],
                "source_sha256_before": freeze_source_sha,
                "source_sha256_after_reopen": film.source_sha256,
                "geometry_matches_freeze": geometry_matches,
                "geometry": film.geometry,
                "inventory_counts": fresh_counts,
                "runtime_isolated": true,
            }),
            fresh_ok,
            "a fresh isolated runtime reopens the delivered blend and matches frozen geometry",
        )?;
    }

    if let Some(profile) = profile {
        match profile {
            DeliveryProfile::Mobile | DeliveryProfile::Web | DeliveryProfile::Game => {
                let glb = glb_stage.as_ref().ok_or_else(|| {
                    BkError::state("INVALID_CHECK_PLAN", "Realtime profile has no GLB output")
                })?;
                add_realtime_budget_checks(&mut records, &plan, profile, &glb.raw)?;
                if profile == DeliveryProfile::Game {
                    for (role, rule, measured, message) in [
                        (
                            "lod",
                            "game.lod_chain",
                            json!(2),
                            "game LOD1 artifact is derived from the final GLB and read back in a fresh runtime",
                        ),
                        (
                            "collision",
                            "game.collision_mesh",
                            json!(1),
                            "game collision artifact is derived independently and read back in a fresh runtime",
                        ),
                    ] {
                        match game_outcomes.get(role) {
                            Some(GameRoleOutcome {
                                artifact: Some(artifact),
                                ..
                            }) => {
                                add_check(
                                    &mut records,
                                    &plan,
                                    rule,
                                    measured,
                                    json!({
                                        "optimized": true,
                                        "role": role,
                                        "artifact": artifact.relative_path,
                                        "artifact_sha256": artifact.sha256,
                                        "artifact_bytes": artifact.bytes,
                                        "source_glb_sha256": glb.sha256,
                                        "source_triangles": glb.raw.triangles,
                                        "artifact_triangles": artifact.raw.triangles,
                                        "parameters": artifact.derivation["parameters"].clone(),
                                        "collision_scope": artifact.derivation["collision_scope"].clone(),
                                        "collision_hit": artifact.derivation["collision_hit"].clone(),
                                        "optimization": artifact.derivation.clone(),
                                        "optimizer_derive": artifact.derive_report.clone(),
                                        "optimizer_verify": artifact.verify_report.clone(),
                                    }),
                                    true,
                                    message,
                                )?;
                            }
                            Some(GameRoleOutcome {
                                failure: Some(failure),
                                ..
                            }) => {
                                let reason = failure
                                    .details
                                    .get("reason")
                                    .and_then(Value::as_str)
                                    .unwrap_or("OPTIMIZATION_FAILED")
                                    .to_string();
                                add_skipped_check(
                                    &mut records,
                                    &plan,
                                    rule,
                                    json!({
                                        "available": false,
                                        "role": role,
                                        "stage": failure.stage,
                                        "reason": reason,
                                        "failure_message": failure.message,
                                        "failure": failure.details.clone(),
                                        "base_glb_sha256": glb.sha256,
                                        "optimizer_derive": failure.derive_report.clone(),
                                        "optimizer_verify": failure.verify_report.clone(),
                                    }),
                                    &format!(
                                        "game {role} optimization evidence is unavailable ({}): {}",
                                        failure.stage, failure.message
                                    ),
                                )?;
                            }
                            _ => {
                                add_skipped_check(
                                    &mut records,
                                    &plan,
                                    rule,
                                    json!({
                                        "available": false,
                                        "role": role,
                                        "reason": "optimization outcome is missing",
                                        "base_glb_sha256": glb.sha256,
                                    }),
                                    &format!("game {role} optimization evidence is missing"),
                                )?;
                            }
                        }
                    }
                }
            }
            DeliveryProfile::Print => {
                let stl = stl_stage.as_ref().ok_or_else(|| {
                    BkError::state("INVALID_CHECK_PLAN", "Print profile has no STL output")
                })?;
                let (verified_sha, verified_bytes) =
                    sha256::hash_file(&stl.path).map_err(|err| {
                        io_error(format!("Could not reverify STL before validation: {err}"))
                    })?;
                if verified_sha != stl.sha256 || verified_bytes != stl.bytes {
                    return Err(BkError::state(
                        "DELIVERY_BINDING_MISMATCH",
                        "Staged STL changed before wall-thickness validation handoff",
                    ));
                }
                let relative_stl = stl
                    .path
                    .strip_prefix(staging)
                    .map_err(|_| {
                        BkError::state(
                            "DELIVERY_BINDING_MISMATCH",
                            "Staged STL path is outside the staging root",
                        )
                    })?
                    .to_string_lossy()
                    .replace('\\', "/");
                let request = PrintValidationRequest {
                    stl_path: relative_stl,
                    stl_sha256: verified_sha,
                    stl_bytes: verified_bytes,
                    total_triangles: stl.raw.triangles,
                    degenerate_triangles: stl.raw.degenerate_triangles,
                    min_wall_mm: PRINT_WALL_NOMINAL_MIN_MM,
                    min_samples_per_non_degenerate_triangle: 1,
                    min_coverage_ratio: 1.0,
                };
                let validation = run_print_wall_validation(&adapter.path, staging, &request)?;
                let (sha_after, bytes_after) = sha256::hash_file(&stl.path).map_err(|err| {
                    io_error(format!(
                        "Could not reverify STL after wall validation: {err}"
                    ))
                })?;
                if sha_after != request.stl_sha256 || bytes_after != request.stl_bytes {
                    return Err(BkError::state(
                        "DELIVERY_BINDING_MISMATCH",
                        "Staged STL changed during print wall-validation measurement",
                    ));
                }
                add_print_wall_checks(&mut records, &plan, &request, &stl.raw, Some(&validation))?;
            }
            DeliveryProfile::Product => {
                let materials = materials_analysis.as_ref().ok_or_else(|| {
                    BkError::state(
                        "INVALID_CHECK_PLAN",
                        "Product profile has no material analysis",
                    )
                })?;
                let matched = materials
                    .expected_materials
                    .iter()
                    .filter(|name| {
                        materials.raw_materials.contains(name)
                            && materials.readback_materials.contains(name)
                    })
                    .count();
                let material_ok = matched >= 1
                    && matched == materials.expected_materials.len()
                    && materials.issues.is_empty()
                    && materials.parameter_losses.is_empty();
                add_check(
                    &mut records,
                    &plan,
                    "product.material",
                    json!(matched),
                    json!({
                        "expected_materials": materials.expected_materials,
                        "raw_materials": materials.raw_materials,
                        "readback_materials": materials.readback_materials,
                        "parameter_losses": materials.parameter_losses,
                        "inactive_parameter_changes": materials.inactive_parameter_changes,
                        "issues": materials.issues,
                    }),
                    material_ok,
                    "product profile requires source material names, Principled parameters and PBR texture channels to survive raw GLB and readback",
                )?;
                if let Some(render) = &render_stage {
                    add_check(
                        &mut records,
                        &plan,
                        "product.fixed_closeup",
                        json!(RENDER_PNG_COUNT),
                        json!({
                            "available": true,
                            "input_glb": render["input_glb"],
                            "studio_evidence": {
                                "path": render["path"],
                                "sha256": render["sha256"],
                                "bytes": render["bytes"],
                            },
                            "files": render["files"],
                            "render": render["render"],
                            "effective_camera": render["effective_camera"],
                            "target": render["target"],
                            "checks": render["checks"],
                            "visibility": render["visibility"],
                            "material_comparison": render["material_comparison"],
                            "all_checks_passed": true,
                        }),
                        true,
                        "fixed isometric close-up rendered from the reopened final GLB with seven bound PNGs, studio JSON, effective camera and all checks",
                    )?;
                } else {
                    return Err(BkError::state(
                        "RENDER_VERIFICATION_FAILED",
                        "Product profile requires a rendered close-up but no studio evidence was staged",
                    ));
                }
            }
            _ => {}
        }
    }

    let mut preservation = json!({});
    let mut losses = Vec::new();
    let has_formats = has_glb || has_stl;
    if has_formats {
        let formats_count = usize::from(has_glb) + usize::from(has_stl);
        let (value, format_losses) = analyze_preservation(PreservationInputs {
            inventory: &inventory,
            dependencies: &dependencies,
            materials: if has_glb {
                materials_analysis.as_ref()
            } else {
                None
            },
            textures: if has_glb {
                textures_analysis.as_ref()
            } else {
                None
            },
            ids: if has_glb { ids_analysis.as_ref() } else { None },
            web: web_preservation_flags,
            include_glb: has_glb,
            include_stl: has_stl,
        });
        preservation = value;
        losses = format_losses;
        let preservation_pass = preservation.as_object().is_some_and(|map| {
            let format_keys: Vec<&String> = map
                .keys()
                .filter(|key| key.as_str() == "glb" || key.as_str() == "stl")
                .collect();
            format_keys.len() == formats_count
                && format_keys.iter().all(|format| {
                    [
                        "materials",
                        "hierarchy",
                        "ids",
                        "skeleton",
                        "actions",
                        "textures",
                    ]
                    .iter()
                    .all(|key| {
                        matches!(
                            preservation[format.as_str()][key].as_str(),
                            Some("preserved" | "partial" | "lost" | "not_present")
                        )
                    })
                })
        });
        add_check(
            &mut records,
            &plan,
            "preservation.reported",
            json!(preservation_pass),
            json!({
                "preservation": preservation,
                "losses": losses,
                "formats": if has_glb && has_stl { vec!["glb", "stl"] } else if has_glb { vec!["glb"] } else { vec!["stl"] },
            }),
            preservation_pass,
            "materials, hierarchy, IDs, skeleton, actions and textures are reported per produced format",
        )?;
        if has_stl {
            let stl_losses: Vec<&Value> = losses
                .iter()
                .filter(|loss| loss["format"].as_str() == Some("stl"))
                .collect();
            let stl_preservation = &preservation["stl"];
            let mut print_format_losses_pass = true;
            for key in [
                "materials",
                "hierarchy",
                "ids",
                "textures",
                "skeleton",
                "actions",
            ] {
                let status = stl_preservation[key].as_str().unwrap_or("unknown");
                if status == "lost" {
                    let recorded = stl_losses
                        .iter()
                        .any(|loss| loss["kind"].as_str() == Some(key));
                    if !recorded {
                        print_format_losses_pass = false;
                    }
                } else if status != "not_present" {
                    print_format_losses_pass = false;
                }
            }
            add_check(
                &mut records,
                &plan,
                "print.format_losses",
                json!(print_format_losses_pass),
                json!({
                    "preservation": preservation["stl"],
                    "losses": stl_losses,
                }),
                print_format_losses_pass,
                "STL format losses are explicitly recorded and never reported as preserved",
            )?;
        }
    }

    let binding_count = 1 + binding["outputs"].as_object().map(Map::len).unwrap_or(0);
    add_check(
        &mut records,
        &plan,
        "delivery.binding",
        json!(binding_count),
        json!({
            "policy_version": POLICY_VERSION,
            "profile": plan.profile,
            "freeze": binding["freeze"],
            "outputs": binding["outputs"],
            "part_ids": allowed_parts,
        }),
        true,
        "all required checks are bound to this freeze package and these staged outputs",
    )?;

    let freeze_transform = json!({
        "kind": "freeze_relocation",
        "runtime_version": freeze_manifest["runtime_version"],
        "source_kind": freeze_manifest["source"]["kind"],
        "input_sha256": freeze_manifest["source_blend"]["input_sha256"],
        "output_sha256": freeze_source_sha,
    });
    let freeze_mapping = freeze_part_mapping(&plan.target_parts);
    let mut entries = BTreeMap::new();
    entries.insert(
        "freeze".to_string(),
        artifact_entry(&binding, "freeze", None, &freeze_transform, &freeze_mapping)?,
    );
    if let Some(glb) = &glb_stage {
        let transform = json!({
            "kind": "glb_export",
            "runtime_version": freeze_manifest["runtime_version"],
            "export_report": glb.export,
        });
        let mapping = glb_part_mapping(&plan.target_parts, &source_geometry, &glb.export);
        entries.insert(
            "glb".to_string(),
            artifact_entry(&binding, "glb", Some(0), &transform, &mapping)?,
        );
    }
    if let Some(stl) = &stl_stage {
        let transform = json!({
            "kind": "stl_export",
            "runtime_version": freeze_manifest["runtime_version"],
            "export_report": stl.export,
        });
        let mapping = stl_part_mapping(&plan.target_parts);
        entries.insert(
            "stl".to_string(),
            artifact_entry(&binding, "stl", Some(0), &transform, &mapping)?,
        );
    }
    for (role, outcome) in &game_outcomes {
        let Some(artifact) = &outcome.artifact else {
            continue;
        };
        let transform_kind = if role == "lod" {
            "optimization_lod"
        } else {
            "optimization_collision"
        };
        let transform = json!({
            "kind": transform_kind,
            "runtime_version": artifact.derivation["tool"]["runtime_version"],
            "derivation": artifact.derivation,
        });
        entries.insert(
            role.clone(),
            artifact_entry(
                &binding,
                role,
                artifact.lod,
                &transform,
                &artifact.part_mapping,
            )?,
        );
    }
    if let Some(render) = &render_stage {
        let transform = render_transform(render);
        let mapping = entries
            .get("glb")
            .and_then(|entry| entry["part_mapping"].as_array())
            .cloned()
            .unwrap_or_default();
        entries.insert(
            "render".into(),
            artifact_entry(&binding, "render", None, &transform, &mapping)?,
        );
    }
    attach_check_evidence(&mut records, &plan, &binding, &entries)?;
    let context = CheckContext {
        binding: &binding,
        allowed_parts: &allowed_parts,
    };
    let gate = evaluate_checks(&records, &plan, &context);
    let reports_dir = staging.join("reports");
    fs::create_dir_all(&reports_dir)
        .map_err(|err| io_error(format!("Could not create reports directory: {err}")))?;
    write_json(
        &reports_dir.join("checks.json"),
        &gate_json(&records, &gate, &binding, &plan),
    )?;
    let mut report_paths = Map::new();
    report_paths.insert("checks".into(), json!("reports/checks.json"));
    if let Some(glb) = &glb_stage {
        write_json(
            &reports_dir.join("raw-glb.json"),
            &serde_json::to_value(&glb.raw).unwrap_or(Value::Null),
        )?;
        write_json(
            &reports_dir.join("readback-glb.json"),
            &json!({
                "import": glb.readback_import,
                "geometry": glb.readback_geometry,
                "inventory": glb.readback_inventory,
            }),
        )?;
        report_paths.insert("raw_glb".into(), json!("reports/raw-glb.json"));
        report_paths.insert("readback_glb".into(), json!("reports/readback-glb.json"));
    }
    if let Some(stl) = &stl_stage {
        write_json(
            &reports_dir.join("raw-stl.json"),
            &serde_json::to_value(&stl.raw).unwrap_or(Value::Null),
        )?;
        write_json(
            &reports_dir.join("readback-stl.json"),
            &json!({
                "import": stl.readback_import,
                "geometry": stl.readback_geometry,
            }),
        )?;
        report_paths.insert("raw_stl".into(), json!("reports/raw-stl.json"));
        report_paths.insert("readback_stl".into(), json!("reports/readback-stl.json"));
    }
    for (role, outcome) in &game_outcomes {
        let tag = if role == "lod" { "lod1" } else { role.as_str() };
        if let Some(artifact) = &outcome.artifact {
            let raw_rel = format!("reports/raw-{tag}.json");
            write_json(
                &reports_dir.join(format!("raw-{tag}.json")),
                &serde_json::to_value(&artifact.raw).unwrap_or(Value::Null),
            )?;
            report_paths.insert(format!("raw_{tag}"), json!(raw_rel));
            let derive_rel = format!("reports/optimize-{tag}-derive.json");
            write_json(
                &reports_dir.join(format!("optimize-{tag}-derive.json")),
                &artifact.derive_report,
            )?;
            report_paths.insert(format!("optimize_{tag}_derive"), json!(derive_rel));
            let verify_rel = format!("reports/optimize-{tag}-verify.json");
            write_json(
                &reports_dir.join(format!("optimize-{tag}-verify.json")),
                &artifact.verify_report,
            )?;
            report_paths.insert(format!("optimize_{tag}_verify"), json!(verify_rel));
        } else if let Some(failure) = &outcome.failure {
            if let Some(derive) = &failure.derive_report {
                let derive_rel = format!("reports/optimize-{tag}-derive.json");
                write_json(
                    &reports_dir.join(format!("optimize-{tag}-derive.json")),
                    derive,
                )?;
                report_paths.insert(format!("optimize_{tag}_derive"), json!(derive_rel));
            }
            if let Some(verify) = &failure.verify_report {
                let verify_rel = format!("reports/optimize-{tag}-verify.json");
                write_json(
                    &reports_dir.join(format!("optimize-{tag}-verify.json")),
                    verify,
                )?;
                report_paths.insert(format!("optimize_{tag}_verify"), json!(verify_rel));
            }
            let failure_rel = format!("reports/optimize-{tag}-failure.json");
            write_json(
                &reports_dir.join(format!("optimize-{tag}-failure.json")),
                &json!({
                    "role": role,
                    "lod": failure.lod,
                    "stage": failure.stage,
                    "message": failure.message,
                    "details": failure.details,
                    "derive_report": failure.derive_report,
                    "verify_report": failure.verify_report,
                }),
            )?;
            report_paths.insert(format!("optimize_{tag}_failure"), json!(failure_rel));
        }
    }
    if render_stage.is_some() {
        report_paths.insert("render_evidence".into(), json!(RENDER_EVIDENCE_PATH));
    }
    let mut outputs = Map::new();
    if let Some(glb) = &glb_stage {
        outputs.insert(
            "glb".into(),
            json!({
                "format": "glb",
                "path": "web/asset.glb",
                "sha256": glb.sha256,
                "bytes": glb.bytes,
                "units": "meters",
                "coordinate_system": "glTF 2.0 Y-up, converted to Blender Z-up on import",
                "preserves_part_ids": true,
                "export": glb.export,
                "raw": glb.raw,
                "readback": {
                    "import": glb.readback_import,
                    "geometry": glb.readback_geometry,
                    "inventory": glb.readback_inventory,
                },
            }),
        );
    }
    if let Some(stl) = &stl_stage {
        outputs.insert(
            "stl".into(),
            json!({
                "format": "stl",
                "path": "print/asset.stl",
                "sha256": stl.sha256,
                "bytes": stl.bytes,
                "units": "millimeters",
                "coordinate_system": "Z-up, forward Y",
                "export": stl.export,
                "raw": stl.raw,
                "readback": {
                    "import": stl.readback_import,
                    "geometry": stl.readback_geometry,
                },
            }),
        );
    }
    for (role, outcome) in &game_outcomes {
        if let Some(artifact) = &outcome.artifact {
            outputs.insert(
                role.clone(),
                json!({
                    "format": "glb",
                    "path": artifact.relative_path,
                    "sha256": artifact.sha256,
                    "bytes": artifact.bytes,
                    "units": "meters",
                    "coordinate_system": "glTF 2.0 Y-up, converted to Blender Z-up on import",
                    "preserves_part_ids": true,
                    "export": artifact.export_report,
                    "raw": artifact.raw,
                    "optimization": artifact.derivation,
                    "export_verify": artifact.verify_report,
                    "optimizer_derive": artifact.derive_report,
                }),
            );
        }
    }
    if let Some(render) = &render_stage {
        outputs.insert("render".into(), render.clone());
    }
    let optimization_report = if profile == Some(DeliveryProfile::Game) {
        let mut artifacts = Map::new();
        for (role, outcome) in &game_outcomes {
            if let Some(artifact) = &outcome.artifact {
                let byte_identity = artifact.derivation["image_pixels"]["images"]
                    .as_array()
                    .map(|images| {
                        images
                            .iter()
                            .all(|image| image["byte_identity"].as_bool() == Some(true))
                    })
                    .unwrap_or(true);
                artifacts.insert(
                    role.clone(),
                    json!({
                        "status": "verified",
                        "role": role,
                        "lod": artifact.lod,
                        "path": artifact.relative_path,
                        "sha256": artifact.sha256,
                        "bytes": artifact.bytes,
                        "source_glb": {
                            "path": "web/asset.glb",
                            "sha256": binding["outputs"]["glb"]["sha256"],
                            "bytes": binding["outputs"]["glb"]["bytes"],
                        },
                        "triangles": {
                            "source": artifact.derivation["source_triangles"],
                            "artifact": artifact.derivation["artifact_triangles"],
                        },
                        "bounds": artifact.derivation["errors"]["bounds"],
                        "surface": artifact.derivation["errors"]["surface"],
                        "parts": artifact.derivation["errors"]["parts"],
                        "parameters": artifact.derivation["parameters"],
                        "tool": artifact.derivation["tool"],
                        "budget": artifact.derivation["budget"],
                        "materials": artifact.derivation["materials"],
                        "image_pixels": artifact.derivation["image_pixels"],
                        "collision_scope": artifact.derivation["collision_scope"],
                        "collision_hit": artifact.derivation["collision_hit"],
                        "readback": artifact.derivation["readback"],
                        "dependency_report": {
                            "embedded_images": artifact.raw.images.len(),
                            "decoded_pixels_preserved": true,
                            "decoded_pixel_rule": "decoded_rgba8_pixel_equality",
                            "png_byte_identity_preserved": byte_identity,
                            "material_channel_links_preserved": true,
                            "material_pbr_preserved": true,
                            "uv_bindings_preserved": true,
                            "losses": [],
                        },
                    }),
                );
            } else if let Some(failure) = &outcome.failure {
                artifacts.insert(
                    role.clone(),
                    json!({
                        "status": "blocked",
                        "role": role,
                        "lod": failure.lod,
                        "stage": failure.stage,
                        "message": failure.message,
                        "details": failure.details,
                    }),
                );
            }
        }
        Some(json!({
            "schema": GAME_OPTIMIZATION_SCHEMA,
            "profile": "game",
            "artifacts": Value::Object(artifacts),
            "static_collision_approximation": {
                "promise": GAME_COLLISION_PROMISE,
                "solid_body": false,
                "watertight_required": false,
                "convex_required": false,
                "rigid_body_physics": false,
                "limits": "Deterministic 20x20 grid of axis rays per MESH part against source bounds; static simplified triangle mesh approximation only, not continuous collision or physics validation.",
            },
        }))
    } else {
        None
    };
    let unmeasured = match profile {
        None => json!({
            "wall_thickness": {
                "status": "not_measured",
                "rule": "print.wall_thickness_min",
                "reason": "The default dual package does not run sampled wall-thickness validation; explicit print profile checks are required.",
            }
        }),
        Some(DeliveryProfile::Print) => json!({
            "wall_thickness": {
                "status": "measured",
                "rule": crate::delivery::checks::PRINT_WALL_VALIDATION_RULE,
                "validation_script": "scripts/validation.js",
                "validation_op": "print_wall_thickness",
                "nominal_min_wall_mm": PRINT_WALL_NOMINAL_MIN_MM,
                "numeric_tolerance_mm": PRINT_WALL_NUMERIC_TOLERANCE_MM,
                "effective_min_wall_mm": print_wall_effective_threshold_mm(),
                "coverage_note": "triangle-level sampled coverage is not a global minimum-wall guarantee",
            }
        }),
        Some(DeliveryProfile::Film) => json!({
            "wall_thickness": {
                "status": "not_applicable",
                "reason": "Film profile delivers only the editable freeze package and dependencies.",
            }
        }),
        Some(_) => json!({
            "wall_thickness": {
                "status": "not_applicable",
                "reason": "Profile does not produce an STL output.",
            }
        }),
    };
    let mut manifest = json!({
        "schema": DELIVERY_SCHEMA,
        "policy_version": POLICY_VERSION,
        "binding": binding,
        "profile": profile_json(profile),
        "plan": plan,
        "unmeasured": unmeasured,
        "created_at_unix_ms": now_unix_ms(),
        "runtime_version": freeze_manifest["runtime_version"],
        "session": session,
        "freeze": {
            "path": "freeze/manifest.json",
            "source": freeze_manifest["source"],
            "source_blend": freeze_manifest["source_blend"],
            "runtime_identity": freeze_manifest["runtime_identity"],
            "dependencies": {
                "images": freeze_manifest["dependencies"]["images"],
                "files": freeze_manifest["dependencies"]["files"],
            },
            "units": freeze_manifest["units"],
            "frame": freeze_manifest["frame"],
        },
        "outputs": Value::Object(outputs),
        "preservation": preservation,
        "losses": losses,
        "checks": {
            "path": "reports/checks.json",
            "policy_version": POLICY_VERSION,
            "binding": binding,
            "records": records,
            "gate": gate,
        },
        "reports": Value::Object(report_paths),
        "result": {
            "command_ok": false,
            "checks_passed": gate.passed,
            "allowed_to_publish": gate.passed,
            "published": false,
        },
    });
    if let Some(report) = optimization_report {
        manifest["optimization"] = report;
    }
    if !gate.passed {
        write_json(&staging.join("manifest.json"), &manifest)?;
        let blocking: Vec<Value> = gate
            .blocking
            .iter()
            .map(|item| serde_json::to_value(item).unwrap_or(Value::Null))
            .collect();
        let mut err = BkError::new(
            "CHECKS_BLOCKED",
            format!(
                "Delivery blocked: {} required check(s) failed, were skipped, or are missing.",
                gate.blocking.len()
            ),
            EXIT_STATE,
        )
        .fix_hint("Review reports/checks.json in the retained diagnostics directory and fix the failing checks.")
        .details(json!({
            "blocking": blocking,
            "output": out.display().to_string(),
            "manifest": "manifest.json",
        }));
        err.data = json!({
            "status": "blocked",
            "output": out.display().to_string(),
            "command_ok": false,
            "checks_passed": false,
            "allowed_to_publish": false,
            "published": false,
            "blocking": blocking,
        });
        return Err(err);
    }
    let _ = fs::remove_dir_all(&work_dir);
    manifest["result"] = json!({
        "command_ok": true,
        "checks_passed": true,
        "allowed_to_publish": true,
        "published": true,
    });
    write_json(&staging.join("manifest.json"), &manifest)?;
    verify_bound_artifacts(staging, &binding)?;
    verify_publish_bundle(staging, &plan, &binding, &allowed_parts)?;
    check_output_path(out, &all_protected)?;
    publish_new_directory(staging, out)?;
    let mut published_outputs = Map::new();
    if has_glb {
        published_outputs.insert(
            "glb".into(),
            json!(out.join("web/asset.glb").display().to_string()),
        );
    }
    if has_stl {
        published_outputs.insert(
            "stl".into(),
            json!(out.join("print/asset.stl").display().to_string()),
        );
    }
    for (role, outcome) in &game_outcomes {
        if let Some(artifact) = &outcome.artifact {
            published_outputs.insert(
                role.clone(),
                json!(out.join(&artifact.relative_path).display().to_string()),
            );
        }
    }
    if render_stage.is_some() {
        published_outputs.insert(
            "render".into(),
            json!(out.join(RENDER_EVIDENCE_PATH).display().to_string()),
        );
    }
    published_outputs.insert(
        "freeze".into(),
        json!(out.join("freeze/manifest.json").display().to_string()),
    );
    published_outputs.insert(
        "checks".into(),
        json!(out.join("reports/checks.json").display().to_string()),
    );
    Ok(json!({
        "status": "published",
        "profile": profile_json(profile),
        "output": out.display().to_string(),
        "manifest": out.join("manifest.json").display().to_string(),
        "command_ok": true,
        "checks_passed": true,
        "allowed_to_publish": true,
        "published": true,
        "outputs": Value::Object(published_outputs),
        "freeze": {
            "source": freeze_manifest["source"],
            "source_blend": freeze_manifest["source_blend"],
        },
        "checks": {
            "total": gate.counts.total,
            "pass": gate.counts.pass,
            "fail": gate.counts.fail,
            "skipped": gate.counts.skipped,
            "blocking": gate.counts.blocking,
        },
        "preservation": preservation,
        "losses": losses,
        "unmeasured": manifest["unmeasured"],
    }))
}

pub fn deliver(config: &Config, session: &str, request: &DeliverRequest) -> Result<Value, BkError> {
    reject_final_output_symlink(&request.out)?;
    let out = resolve_output_path(config, &request.out)?;
    check_output_path(&out, &[])?;
    let _output_lock = acquire_output_lock(config, &out)?;
    check_output_path(&out, &[])?;
    let protected = collect_protected_paths(config, session, &request.source)?;
    check_output_path(&out, &protected)?;
    let parent = out
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    fs::create_dir_all(&parent).map_err(|err| {
        io_error(format!(
            "Could not create output parent {}: {err}",
            parent.display()
        ))
    })?;
    check_output_path(&out, &protected)?;
    let out_name = out
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "delivery".into());
    let safe_name = sanitized_name(&out_name);
    let staging = create_run_dir(&parent, ".bk-delivery-stage-")?;
    let result = deliver_stage(config, session, request, &out, &staging, &protected);
    match result {
        Ok(value) => Ok(value),
        Err(mut err) => {
            let diagnostics = if staging.is_dir() {
                let _ = staging_failure_manifest(&staging, &out, &err);
                let failed = create_run_dir(&parent, &format!(".{}-failed-", safe_name));
                match failed {
                    Ok(failed) => match fs::rename(&staging, &failed) {
                        Ok(()) => failed,
                        Err(_) => staging.clone(),
                    },
                    Err(_) => staging.clone(),
                }
            } else {
                staging.clone()
            };
            let mut details = match err.details.take() {
                Some(Value::Object(map)) => map,
                Some(other) => {
                    let mut map = Map::new();
                    map.insert("cause".into(), other);
                    map
                }
                None => Map::new(),
            };
            details.insert(
                "diagnostics".into(),
                json!(diagnostics.display().to_string()),
            );
            details.insert(
                "manifest".into(),
                json!(diagnostics.join("manifest.json").display().to_string()),
            );
            err.details = Some(Value::Object(details));
            let manifest_checks_passed =
                super::common::read_json(&diagnostics.join("manifest.json"))
                    .ok()
                    .and_then(|manifest| manifest["checks"]["gate"]["passed"].as_bool())
                    .unwrap_or(false);
            let checks_passed = err.data["checks_passed"]
                .as_bool()
                .unwrap_or(manifest_checks_passed);
            let data = json!({
                "status": if err.code == "CHECKS_BLOCKED" { "blocked" } else { "failed" },
                "output": out.display().to_string(),
                "diagnostics": diagnostics.display().to_string(),
                "manifest": diagnostics.join("manifest.json").display().to_string(),
                "command_ok": false,
                "checks_passed": checks_passed,
                "allowed_to_publish": false,
                "published": false,
                "blocking": err.data["blocking"].clone(),
                "error_code": err.code,
            });
            err.data = data;
            Err(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn publish_refuses_existing_empty_directory_without_replacing_it() {
        let temp = tempfile::tempdir().unwrap();
        let staging = temp.path().join("staging");
        let out = temp.path().join("out");
        fs::create_dir(&staging).unwrap();
        fs::write(staging.join("marker.txt"), b"staged").unwrap();
        fs::create_dir(&out).unwrap();

        let err = publish_new_directory(&staging, &out).unwrap_err();
        assert_eq!(err.code, "OUTPUT_EXISTS");
        assert_eq!(err.exit_code, EXIT_STATE);
        assert!(fs::symlink_metadata(&out).unwrap().is_dir());
        assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
        assert_eq!(fs::read(staging.join("marker.txt")).unwrap(), b"staged");
    }

    #[cfg(unix)]
    #[test]
    fn final_output_symlink_is_rejected_before_path_resolution() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("target");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("keep.txt"), b"keep").unwrap();
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let err = reject_final_output_symlink(&link).unwrap_err();
        assert_eq!(err.code, "OUTPUT_EXISTS");
        assert_eq!(err.exit_code, EXIT_STATE);
        let details = err.details.unwrap();
        assert_eq!(details["symlink"], json!(true));
        assert_eq!(details["output"], json!(link.display().to_string()));
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read(target.join("keep.txt")).unwrap(), b"keep");
    }

    fn print_wall_plan() -> CheckPlan {
        CheckPlan {
            schema: CHECK_PLAN_SCHEMA.into(),
            policy_version: POLICY_VERSION.into(),
            profile: "print".into(),
            outputs: vec!["stl".into()],
            target_parts: vec!["shell".into()],
            checks: vec![
                PlannedCheck {
                    rule: "print.wall_thickness_min".into(),
                    stage: "print".into(),
                    role: "stl".into(),
                    lod: Some(0),
                    scope: CheckScope::Artifact,
                    unit: "mm".into(),
                    threshold: json!(print_wall_effective_threshold_mm()),
                    comparison: CheckComparison::GreaterOrEqual,
                    parent_role: Some("freeze".into()),
                    transform_kind: "stl_export".into(),
                },
                PlannedCheck {
                    rule: "print.wall_thickness_coverage".into(),
                    stage: "print".into(),
                    role: "stl".into(),
                    lod: Some(0),
                    scope: CheckScope::Artifact,
                    unit: "coverage ratio".into(),
                    threshold: json!(1.0),
                    comparison: CheckComparison::GreaterOrEqual,
                    parent_role: Some("freeze".into()),
                    transform_kind: "stl_export".into(),
                },
            ],
        }
    }

    fn wall_request() -> PrintValidationRequest {
        PrintValidationRequest {
            stl_path: "print/asset.stl".into(),
            stl_sha256: "a".repeat(64),
            stl_bytes: 100,
            total_triangles: 12,
            degenerate_triangles: 0,
            min_wall_mm: PRINT_WALL_NOMINAL_MIN_MM,
            min_samples_per_non_degenerate_triangle: 1,
            min_coverage_ratio: 1.0,
        }
    }

    fn raw_stl_fixture(triangles: u64, degenerate: u64) -> StlReport {
        StlReport {
            format: "binary_stl".into(),
            bytes: 100,
            triangles,
            bounds_mm: None,
            dimensions_mm: None,
            unique_vertices: 8,
            shells: 1,
            shell_details: Vec::new(),
            open_edges: 0,
            non_manifold_edges: 0,
            degenerate_triangles: degenerate,
            orientation_consistent: true,
            signed_volume_mm3: 192000.0,
            weld_tolerance_mm: 0.001,
        }
    }

    fn print_validation_fixture(
        request: &PrintValidationRequest,
        min_mm: Option<f64>,
        sampled: u64,
        degenerate: u64,
        no_hit: u64,
        self_intersections: u64,
        self_complete: bool,
    ) -> Value {
        let total = request.total_triangles;
        let unresolved = total.saturating_sub(sampled);
        let missing = degenerate.saturating_add(no_hit);
        let coverage = if total > 0 {
            sampled as f64 / total as f64
        } else {
            0.0
        };
        let threshold_met = min_mm
            .is_some_and(|value| value + PRINT_WALL_NUMERIC_TOLERANCE_MM >= request.min_wall_mm);
        let coverage_met = total > 0 && sampled == total;
        let closed = true;
        let passed = total > 0
            && coverage_met
            && threshold_met
            && degenerate == 0
            && no_hit == 0
            && unresolved == 0
            && missing == 0
            && closed
            && self_intersections == 0
            && self_complete;
        let status = if passed { "pass" } else { "fail" };
        let min_value = min_mm.map(Value::from).unwrap_or(Value::Null);
        let evidence = json!({
            "schema": "bk.checks/1",
            "rule": "print.wall_thickness",
            "method": "deterministic_near_edge_adaptive_grid_inward_ray_v1",
            "deterministic": true,
            "seed": 0,
            "units": "millimeters",
            "axes": "Z-up",
            "format": "binary_stl",
            "stl_sha256": request.stl_sha256,
            "stl_bytes": request.stl_bytes,
            "stl_path": request.stl_path,
            "input_sha256_match": true,
            "min_sampled_wall_mm": min_value,
            "threshold_mm": request.min_wall_mm,
            "threshold": request.min_wall_mm,
            "tolerance_mm": PRINT_WALL_NUMERIC_TOLERANCE_MM,
            "tolerance": PRINT_WALL_NUMERIC_TOLERANCE_MM,
            "coverage_ratio": coverage,
            "coverage_required": request.min_coverage_ratio,
            "coverage_requirement_met": coverage_met,
            "threshold_met": threshold_met,
            "sampled_triangles": sampled,
            "total_triangles": total,
            "unresolved_triangles": unresolved,
            "degenerate_triangles": degenerate,
            "no_hit_triangles": no_hit,
            "missing_count": missing,
            "boundary_edges": 0,
            "non_manifold_edges": 0,
            "inconsistent_edges": 0,
            "signed_volume_mm3": 192000.0,
            "orientation": "outward",
            "watertight_topology": true,
            "closed_manifold": closed,
            "self_intersections": self_intersections,
            "self_intersection_check_complete": self_complete,
            "global_lower_bound": false,
            "missing": [],
            "skipped": [],
            "warnings": [],
        });
        json!({
            "schema": "baku-kit/validation/1",
            "ok": true,
            "op": "print_wall_thickness",
            "read_only": true,
            "changed": false,
            "rule": "print.wall_thickness",
            "units": "millimeters",
            "scope": {
                "kind": "stl_file",
                "path": request.stl_path,
                "format": "binary_stl",
                "units": "millimeters",
                "axes": "Z-up",
                "stl_sha256": request.stl_sha256,
                "stl_bytes": request.stl_bytes,
            },
            "checks": [{
                "schema": "bk.checks/1",
                "rule": "print.wall_thickness",
                "stage": "print-stl",
                "part": null,
                "measured": min_value,
                "unit": "mm",
                "threshold": request.min_wall_mm,
                "severity": "required",
                "status": status,
                "evidence": evidence,
                "message": "fixture",
            }],
            "passed": passed,
            "result": evidence,
            "coverage": {},
            "missing": [],
            "skipped": [],
            "warnings": [],
        })
    }

    #[test]
    fn print_wall_validation_preserves_raw_values_and_veto_conditions() {
        let plan = print_wall_plan();
        let request = wall_request();
        let raw = raw_stl_fixture(12, 0);
        let validation = print_validation_fixture(&request, Some(1.2), 12, 0, 0, 0, true);
        let mut records = Vec::new();
        add_print_wall_checks(&mut records, &plan, &request, &raw, Some(&validation))
            .expect("print wall checks");
        assert_eq!(records.len(), 2);
        assert!(records.iter().all(|r| r.status == CheckStatus::Pass));
        assert_eq!(records[0].measured, Some(json!(1.2)));
        assert_eq!(records[1].measured, Some(json!(1.0)));
        assert_eq!(records[0].evidence["validation_passed"], json!(true));
        assert_eq!(records[0].evidence["validation"], validation);
        assert_eq!(records[0].evidence["tolerance_mm"], json!(0.0001));
        assert_eq!(records[0].evidence["effective_threshold_mm"], json!(0.9999));
        assert_eq!(
            records[0].evidence["self_intersection_verdict"],
            json!("clear")
        );

        let tolerance_plate = print_validation_fixture(&request, Some(0.99995), 12, 0, 0, 0, true);
        let mut records = Vec::new();
        add_print_wall_checks(&mut records, &plan, &request, &raw, Some(&tolerance_plate))
            .expect("print wall checks");
        assert!(records.iter().all(|r| r.status == CheckStatus::Pass));
        assert_eq!(records[0].measured, Some(json!(0.99995)));

        let below_tolerance = print_validation_fixture(&request, Some(0.9998), 12, 0, 0, 0, true);
        let mut records = Vec::new();
        add_print_wall_checks(&mut records, &plan, &request, &raw, Some(&below_tolerance))
            .expect("print wall checks");
        assert!(records.iter().all(|r| r.status == CheckStatus::Fail));

        let missed = print_validation_fixture(&request, Some(1.2), 11, 0, 1, 0, true);
        let mut records = Vec::new();
        add_print_wall_checks(&mut records, &plan, &request, &raw, Some(&missed))
            .expect("print wall checks");
        assert!(records.iter().all(|r| r.status == CheckStatus::Fail));
        let coverage = records[1].measured.as_ref().unwrap().as_f64().unwrap();
        assert!((coverage - 11.0 / 12.0).abs() < 1e-12);
        assert_eq!(
            records[0].evidence["self_intersection_verdict"],
            json!("clear")
        );

        let degenerate = print_validation_fixture(&request, Some(1.2), 12, 1, 0, 0, true);
        let mut records = Vec::new();
        add_print_wall_checks(&mut records, &plan, &request, &raw, Some(&degenerate))
            .expect("print wall checks");
        assert!(records.iter().all(|r| r.status == CheckStatus::Fail));

        let mut wrong_digest = print_validation_fixture(&request, Some(1.2), 12, 0, 0, 0, true);
        wrong_digest["checks"][0]["evidence"]["stl_sha256"] = json!("b".repeat(64));
        let mut records = Vec::new();
        add_print_wall_checks(&mut records, &plan, &request, &raw, Some(&wrong_digest))
            .expect("print wall checks");
        assert!(records.iter().all(|r| r.status == CheckStatus::Fail));
        assert!(records[0].evidence["identity_errors"]
            .as_array()
            .is_some_and(|errors| !errors.is_empty()));

        let mut skipped = Vec::new();
        add_print_wall_checks(&mut skipped, &plan, &request, &raw, None)
            .expect("print wall checks");
        assert!(skipped
            .iter()
            .all(|r| r.status == CheckStatus::Skipped && r.measured.is_none()));
        assert_eq!(
            skipped[0].evidence["self_intersection_verdict"],
            json!("not_checked")
        );
        assert!(skipped[0].evidence["self_intersections"].is_null());
    }

    #[test]
    fn incomplete_self_intersection_and_tampered_pass_are_vetoed() {
        let plan = print_wall_plan();
        let mut request = wall_request();
        request.total_triangles = 3200;
        let raw = raw_stl_fixture(3200, 0);
        let incomplete = print_validation_fixture(&request, Some(5.0), 3200, 0, 0, 0, false);
        assert_eq!(incomplete["passed"], json!(false));
        let mut records = Vec::new();
        add_print_wall_checks(&mut records, &plan, &request, &raw, Some(&incomplete))
            .expect("print wall checks");
        assert!(records.iter().all(|r| r.status == CheckStatus::Fail));
        assert_eq!(records[0].evidence["self_intersections"], json!(0));
        assert_eq!(
            records[0].evidence["self_intersection_check_complete"],
            json!(false)
        );
        assert_eq!(
            records[0].evidence["self_intersection_verdict"],
            json!("incomplete_not_clear")
        );
        assert!(records[0].evidence["vetoes"]
            .as_array()
            .is_some_and(|vetoes| vetoes.iter().any(|value| value
                .as_str()
                .is_some_and(|text| text.contains("incomplete")))));

        let mut tampered = incomplete;
        tampered["passed"] = json!(true);
        tampered["checks"][0]["status"] = json!("pass");
        let mut records = Vec::new();
        add_print_wall_checks(&mut records, &plan, &request, &raw, Some(&tampered))
            .expect("print wall checks");
        assert!(records.iter().all(|r| r.status == CheckStatus::Fail));
        assert!(records[0].evidence["identity_errors"]
            .as_array()
            .is_some_and(|errors| !errors.is_empty()));

        let mut wrong_triangles =
            print_validation_fixture(&request, Some(5.0), 3200, 0, 0, 0, true);
        wrong_triangles["checks"][0]["evidence"]["total_triangles"] = json!(3199);
        let mut records = Vec::new();
        add_print_wall_checks(&mut records, &plan, &request, &raw, Some(&wrong_triangles))
            .expect("print wall checks");
        assert!(records.iter().all(|r| r.status == CheckStatus::Fail));
    }

    #[test]
    fn verify_bound_artifacts_rehashes_every_render_file_and_rejects_tamper() {
        let temp = tempfile::tempdir().unwrap();
        let staging = temp.path().join("staging");
        fs::create_dir_all(staging.join("freeze")).unwrap();
        fs::create_dir_all(staging.join("renders")).unwrap();
        let manifest = b"freeze-manifest";
        let source = b"freeze-source";
        let render_png = b"render-png-1";
        let evidence = b"studio-evidence";
        fs::write(staging.join("freeze/manifest.json"), manifest).unwrap();
        fs::write(staging.join("freeze/source.blend"), source).unwrap();
        fs::write(staging.join("renders/product-closeup.png"), render_png).unwrap();
        fs::write(staging.join("renders/product-closeup.json"), evidence).unwrap();
        let sha = |bytes: &[u8]| sha256::hash_bytes(bytes);
        let binding = json!({
            "freeze": {
                "manifest_path": "freeze/manifest.json",
                "manifest_sha256": sha(manifest),
                "manifest_bytes": manifest.len(),
                "source_path": "freeze/source.blend",
                "source_blend_sha256": sha(source),
                "source_blend_bytes": source.len(),
                "dependencies": []
            },
            "outputs": {
                "render": {
                    "format": "studio_render",
                    "path": "renders/product-closeup.json",
                    "sha256": sha(evidence),
                    "bytes": evidence.len(),
                    "files": [
                        {
                            "role": "primary",
                            "path": "renders/product-closeup.png",
                            "sha256": sha(render_png),
                            "bytes": render_png.len()
                        },
                        {
                            "role": "evidence",
                            "path": "renders/product-closeup.json",
                            "sha256": sha(evidence),
                            "bytes": evidence.len()
                        }
                    ]
                }
            }
        });
        verify_bound_artifacts(&staging, &binding).expect("untampered render files verify");
        fs::write(staging.join("renders/product-closeup.png"), b"tampered").unwrap();
        let err = verify_bound_artifacts(&staging, &binding).unwrap_err();
        assert_eq!(err.code, "DELIVERY_BINDING_MISMATCH");
        assert!(err
            .details
            .as_ref()
            .and_then(|details| details["mismatches"].as_array())
            .is_some_and(
                |mismatches| mismatches.iter().any(|mismatch| mismatch["label"]
                    .as_str()
                    .is_some_and(|label| label.contains("output.render.file[0].primary")))
            ));
    }

    #[test]
    fn film_editable_structure_detects_baked_substitute_with_same_shape() {
        let editable = json!({
            "scene_name": "Scene",
            "unit": {"system": "METRIC", "scale_length": 0.01, "world_scale": 0.01},
            "frame": 1,
            "objects": [{
                "name": "Shell", "type": "MESH", "id": "shell", "label": "Shell",
                "parent": null, "library": null, "instance_type": null,
                "data_name": "Mesh",
                "modifiers": [{"name": "ArrayX", "type": "ARRAY", "settings": {"count": 2}}],
                "constraints": [],
                "material_slots": [], "data_materials": [], "face_material_counts": [],
                "topology": {"vertices": 8, "edges": 12, "loops": 24, "polygons": 6, "fingerprint": "aaaa"},
                "vertex_groups": [], "shape_keys": []
            }],
            "materials": [], "images": [], "worlds": [],
            "cache_files": [], "external_caches": [],
            "armatures": [], "armature_details": [],
            "actions": [], "action_details": [],
            "libraries": [], "linked_items": [], "non_static_objects": [],
            "counts": {"objects": 1, "meshes": 1}
        });
        let mut baked = editable.clone();
        baked["objects"][0]["modifiers"] = json!([]);
        baked["objects"][0]["topology"] = json!({
            "vertices": 16, "edges": 24, "loops": 48, "polygons": 12, "fingerprint": "bbbb"
        });
        assert_ne!(
            canonical_editable_structure(&editable),
            canonical_editable_structure(&baked)
        );
    }

    #[test]
    fn principled_comparison_reports_exact_parameter_losses_generically() {
        let source = json!({
            "use_backface_culling": false,
            "principled": {
                "name": "Principled BSDF",
                "inputs": {
                    "Base Color": {"linked": false, "value": [1.0, 0.24620132670783548, 0.05780543019106723, 1.0]},
                    "Roughness": {"linked": false, "value": 0.4},
                    "Subsurface Weight": {"linked": false, "value": 0.8700000047683716},
                    "Coat Weight": {"linked": true, "value": 0.0},
                    "Thin Film IOR": {"linked": false, "value": 1.33}
                }
            }
        });
        let readback = json!({
            "use_backface_culling": false,
            "principled": {
                "name": "Principled BSDF",
                "inputs": {
                    "Base Color": {"linked": false, "value": [1.0, 0.246202, 0.0578054, 1.0]},
                    "Roughness": {"linked": false, "value": 0.4},
                    "Subsurface Weight": {"linked": false, "value": 0.0},
                    "Coat Weight": {"linked": false, "value": 0.0},
                    "Thin Film IOR": {"linked": false, "value": 1.5}
                }
            }
        });
        let (losses, inactive) = compare_material_principled("Wax", &source, &readback);
        assert!(inactive.is_empty(), "{inactive:?}");
        assert_eq!(losses.len(), 3, "{losses:?}");
        let subsurface = losses
            .iter()
            .find(|loss| loss["field"] == "subsurface")
            .expect("subsurface loss");
        assert_eq!(subsurface["kind"], "material_parameter_mismatch");
        assert_eq!(subsurface["material"], "Wax");
        assert_eq!(subsurface["socket"], "Subsurface Weight");
        assert_eq!(subsurface["before"], json!(0.8700000047683716));
        assert_eq!(subsurface["after"], json!(0.0));
        let coat = losses
            .iter()
            .find(|loss| loss["field"] == "coat")
            .expect("coat link loss");
        assert_eq!(coat["kind"], "material_parameter_link_mismatch");
        assert_eq!(coat["source_linked"], true);
        assert_eq!(coat["readback_linked"], false);
        let film = losses
            .iter()
            .find(|loss| loss["field"] == "thin_film_ior")
            .expect("generic Principled socket loss");
        assert_eq!(film["kind"], "material_parameter_mismatch");
        assert_eq!(film["socket"], "Thin Film IOR");
        assert_eq!(film["before"], json!(1.33));
        assert_eq!(film["after"], json!(1.5));

        let (roundtrip_losses, roundtrip_inactive) =
            compare_material_principled("Wax", &readback, &readback);
        assert!(roundtrip_losses.is_empty() && roundtrip_inactive.is_empty());
        let mut culled = readback.clone();
        culled["use_backface_culling"] = json!(true);
        let (setting, _) = compare_material_principled("Wax", &source, &culled);
        assert!(setting.iter().any(|loss| {
            loss["field"] == "use_backface_culling"
                && loss["before"] == false
                && loss["after"] == true
        }));

        let no_shader = json!({"use_backface_culling": false});
        let (unverified, _) = compare_material_principled("Plain", &no_shader, &readback);
        assert!(unverified.iter().any(|loss| {
            loss["kind"] == "material_parameters_unverified"
                && loss["material"] == "Plain"
                && loss["field"] == "principled"
        }));
    }

    fn material_parameters(inputs: Value) -> Value {
        json!({
            "use_backface_culling": false,
            "principled": {
                "name": "Principled BSDF",
                "inputs": inputs
            }
        })
    }

    #[test]
    fn inactive_weight_zero_differences_are_separated_and_strictly_gated() {
        let source = material_parameters(json!({
            "Emission Color": {"linked": false, "value": [0.0, 0.0, 0.0, 1.0]},
            "Emission Strength": {"linked": false, "value": 0.0},
            "Subsurface Scale": {"linked": false, "value": 0.001},
            "Subsurface Weight": {"linked": false, "value": 0.0}
        }));
        let readback = material_parameters(json!({
            "Emission Color": {"linked": false, "value": [1.0, 1.0, 1.0, 1.0]},
            "Emission Strength": {"linked": false, "value": 0.0},
            "Subsurface Scale": {"linked": false, "value": 0.005},
            "Subsurface Weight": {"linked": false, "value": 0.0}
        }));
        let (losses, inactive) = compare_material_principled("SolidClay", &source, &readback);
        assert!(losses.is_empty(), "{losses:?}");
        assert_eq!(inactive.len(), 2, "{inactive:?}");
        let emission = inactive
            .iter()
            .find(|item| item["field"] == "emission_color")
            .expect("inactive emission color");
        assert_eq!(emission["material"], "SolidClay");
        assert_eq!(emission["socket"], "Emission Color");
        assert_eq!(emission["before"], json!([0.0, 0.0, 0.0, 1.0]));
        assert_eq!(emission["after"], json!([1.0, 1.0, 1.0, 1.0]));
        assert_eq!(emission["weight_field"], "emission_strength");
        assert_eq!(emission["weight_before"], json!(0.0));
        assert_eq!(emission["weight_after"], json!(0.0));
        assert_eq!(emission["weight_source_linked"], false);
        assert_eq!(emission["weight_readback_linked"], false);
        let subsurface = inactive
            .iter()
            .find(|item| item["field"] == "subsurface_scale_m")
            .expect("inactive subsurface scale");
        assert_eq!(subsurface["before"], json!(0.001));
        assert_eq!(subsurface["after"], json!(0.005));
        assert_eq!(subsurface["weight_field"], "subsurface");
        assert_eq!(subsurface["weight_socket"], "Subsurface Weight");

        for (label, field, mutate) in [
            (
                "non-zero weight",
                "emission_color",
                (|value: &mut Value| {
                    value["principled"]["inputs"]["Emission Strength"]["value"] = json!(0.5)
                }) as fn(&mut Value),
            ),
            (
                "linked weight",
                "subsurface_scale_m",
                (|value: &mut Value| {
                    value["principled"]["inputs"]["Subsurface Weight"]["linked"] = json!(true)
                }) as fn(&mut Value),
            ),
            (
                "tiny non-zero weight",
                "subsurface_scale_m",
                (|value: &mut Value| {
                    value["principled"]["inputs"]["Subsurface Weight"]["value"] = json!(1.0e-12)
                }) as fn(&mut Value),
            ),
        ] {
            let mut modified = readback.clone();
            mutate(&mut modified);
            let (losses, inactive) = compare_material_principled("SolidClay", &source, &modified);
            assert!(
                losses.iter().any(|loss| loss["field"] == field),
                "{label} must remain a loss: {losses:?}"
            );
            assert!(
                inactive.iter().all(|item| item["field"] != field),
                "{label} must not be inactive: {inactive:?}"
            );
        }

        let mut source_weight_mismatch = source.clone();
        source_weight_mismatch["principled"]["inputs"]["Subsurface Weight"]["value"] = json!(0.87);
        let (losses, inactive) =
            compare_material_principled("Wax", &source_weight_mismatch, &readback);
        assert!(losses.iter().any(|loss| {
            loss["field"] == "subsurface" && loss["before"] == json!(0.87) && loss["after"] == 0.0
        }));
        assert!(losses
            .iter()
            .any(|loss| loss["field"] == "subsurface_scale_m"));
        assert!(inactive
            .iter()
            .any(|item| item["field"] == "emission_color"));
    }

    fn preservation_fixture(
        parameter_losses: Vec<Value>,
        inactive_parameter_changes: Vec<Value>,
    ) -> MaterialAnalysis {
        MaterialAnalysis {
            issues: Vec::new(),
            parameter_losses,
            inactive_parameter_changes,
            complex_materials: Vec::new(),
            expected_materials: vec!["Wax".into()],
            raw_materials: vec!["Wax".into()],
            readback_materials: vec!["Wax".into()],
        }
    }

    fn preservation_result(materials: &MaterialAnalysis) -> (Value, Vec<Value>) {
        let inventory = json!({
            "counts": {"armatures": 0, "actions": 0},
            "objects": []
        });
        let dependencies = json!({"images": []});
        let textures = TextureAnalysis {
            expected_hashes: BTreeMap::new(),
            matched: Vec::new(),
            missing_hashes: Vec::new(),
            readback_packed: true,
            raw_embedded_hashes: Vec::new(),
            readback_images: json!([]),
            source_material_images: 0,
        };
        let ids = WebIdsAnalysis {
            issues: Vec::new(),
            id_mismatches: 0,
            hierarchy_mismatches: 0,
            export_ids: json!([]),
            raw_ids: json!([]),
            readback_ids: json!([]),
        };
        analyze_preservation(PreservationInputs {
            inventory: &inventory,
            dependencies: &dependencies,
            materials: Some(materials),
            textures: Some(&textures),
            ids: Some(&ids),
            web: Some(WebPreservationFlags {
                materials: true,
                ids: true,
                hierarchy: true,
                textures: true,
            }),
            include_glb: true,
            include_stl: false,
        })
    }

    #[test]
    fn preservation_marks_material_parameters_partial_with_explicit_losses() {
        let loss = json!({
            "kind": "material_parameter_mismatch",
            "material": "Wax",
            "field": "subsurface",
            "socket": "Subsurface Weight",
            "before": 0.8700000047683716,
            "after": 0.0
        });
        let lossy = preservation_fixture(vec![loss], Vec::new());
        let (preservation, losses) = preservation_result(&lossy);
        assert_eq!(preservation["glb"]["materials"], "partial");
        assert_eq!(losses.len(), 1);
        assert_eq!(losses[0]["kind"], "material_parameters");
        assert_eq!(losses[0]["items"][0]["material"], "Wax");
        assert_eq!(losses[0]["items"][0]["field"], "subsurface");
        assert_eq!(losses[0]["items"][0]["before"], json!(0.8700000047683716));
        assert_eq!(losses[0]["items"][0]["after"], json!(0.0));

        let inactive = preservation_fixture(
            Vec::new(),
            vec![json!({
                "kind": "inactive_parameter_change",
                "material": "Wax",
                "field": "emission_color",
                "before": [0.0, 0.0, 0.0, 1.0],
                "after": [1.0, 1.0, 1.0, 1.0]
            })],
        );
        let (preservation, losses) = preservation_result(&inactive);
        assert_eq!(preservation["glb"]["materials"], "preserved");
        assert!(losses.is_empty());

        let lossless = preservation_fixture(Vec::new(), Vec::new());
        let (preservation, losses) = preservation_result(&lossless);
        assert_eq!(preservation["glb"]["materials"], "preserved");
        assert!(losses.is_empty());
    }
}
