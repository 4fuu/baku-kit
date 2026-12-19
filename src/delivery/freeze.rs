use crate::history::{HistorySource, HistoryStore};
use crate::runtime::commands::{sync_mutation, sync_read};
use crate::runtime::protocol::BkError;
use crate::runtime::{acquire_writer_lock, io_error, Config};
use crate::scene::save_copy;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use super::common::{
    delivery_action, now_unix_ms, open_blend, scene_inspection, with_isolated, write_json,
};
use super::sha256::{self, Sha256};

pub const FREEZE_SCHEMA: &str = "bk.freeze/1";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum FreezeSource {
    #[default]
    Live,
    Branch(String),
    Revision(String),
}

impl FreezeSource {
    pub fn branch(name: impl Into<String>) -> Self {
        Self::Branch(name.into())
    }
    pub fn revision(revision: impl Into<String>) -> Self {
        Self::Revision(revision.into())
    }
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Branch(_) => "branch",
            Self::Revision(_) => "revision",
        }
    }
    pub fn selected_name(&self) -> Option<&str> {
        match self {
            Self::Live => None,
            Self::Branch(name) | Self::Revision(name) => Some(name),
        }
    }
    fn history_source(&self) -> Option<HistorySource> {
        match self {
            Self::Live => None,
            Self::Branch(name) => Some(HistorySource::branch(name.clone())),
            Self::Revision(revision) => Some(HistorySource::revision(revision.clone())),
        }
    }
}

#[derive(Debug, Clone)]
pub struct FreezeRequest {
    pub source: FreezeSource,
    pub expected_sequence: Option<u64>,
}

impl FreezeRequest {
    pub fn new(source: FreezeSource) -> Self {
        Self {
            source,
            expected_sequence: None,
        }
    }
    pub fn expect_sequence(mut self, sequence: Option<u64>) -> Self {
        self.expected_sequence = sequence;
        self
    }
}

impl Default for FreezeRequest {
    fn default() -> Self {
        Self::new(FreezeSource::Live)
    }
}

#[derive(Debug, Clone)]
pub struct FreezePackage {
    pub dir: PathBuf,
    pub manifest_path: PathBuf,
    pub source_blend: PathBuf,
    pub manifest: Value,
}

pub fn freeze_scene(
    config: &Config,
    session: &str,
    request: &FreezeRequest,
    dest: &Path,
) -> Result<FreezePackage, BkError> {
    HistoryStore::open(config, session)?;
    let parent = dest
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|err| {
        io_error(format!(
            "Could not create freeze parent {}: {err}",
            parent.display()
        ))
    })?;
    if dest.exists() {
        return Err(BkError::state(
            "OUTPUT_EXISTS",
            format!("Freeze destination {} already exists.", dest.display()),
        )
        .fix_hint(
            "Choose a new directory for each freeze; existing destinations are never overwritten.",
        ));
    }
    let staging = tempfile::Builder::new()
        .prefix(".bk-freeze-")
        .tempdir_in(parent)
        .map_err(|err| io_error(format!("Could not create freeze staging directory: {err}")))?;
    let manifest = freeze_into(config, session, request, staging.path())?;
    let staged_path = staging.keep();
    if let Err(err) = fs::rename(&staged_path, dest) {
        let _ = fs::remove_dir_all(&staged_path);
        return Err(io_error(format!(
            "Could not publish freeze package {}: {err}",
            dest.display()
        )));
    }
    Ok(FreezePackage {
        dir: dest.to_path_buf(),
        manifest_path: dest.join("manifest.json"),
        source_blend: dest.join("source.blend"),
        manifest,
    })
}

fn pending_error(store: &HistoryStore) -> Result<(), BkError> {
    let pending = store.pending_requests()?;
    if let Some(intent) = pending.first() {
        return Err(BkError::state(
            "REQUEST_PENDING",
            format!(
                "Cannot freeze while request '{}' is pending.",
                intent.request_id
            ),
        )
        .fix_hint(
            "Resolve the pending request with `bk sync --reconcile <request_id>` or discard it before freezing.",
        )
        .details(json!({
            "request_id": intent.request_id,
            "pending": pending
                .iter()
                .map(|item| json!({
                    "request_id": item.request_id,
                    "operation": item.operation,
                }))
                .collect::<Vec<_>>(),
        })));
    }
    Ok(())
}

fn check_expected_sequence(
    expected: Option<u64>,
    head: &crate::history::Head,
) -> Result<(), BkError> {
    if let Some(sequence) = expected {
        if sequence != head.sequence {
            return Err(BkError::state(
                "STALE_HEAD",
                format!(
                    "Expected publication sequence {sequence}, but the workspace is at sequence {}.",
                    head.sequence
                ),
            )
            .fix_hint("Check `bk history` and retry with the current sequence.")
            .details(json!({
                "expected_sequence": sequence,
                "sequence": head.sequence,
                "branch": head.branch,
                "head": head.head,
                "branches": head.branches,
            })));
        }
    }
    Ok(())
}

fn runtime_identity_report(runtime_version: &str, inventory: &Value) -> Value {
    let text = runtime_version.trim();
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let baku_version = tokens.get(1).copied().unwrap_or("");
    let mut baku_commit = "";
    let mut baku_date = "";
    if let Some(open) = tokens.iter().position(|token| token.starts_with('(')) {
        let inline = tokens[open].trim_start_matches('(');
        if inline.is_empty() {
            baku_commit = tokens.get(open + 1).copied().unwrap_or("");
            baku_date = tokens
                .get(open + 2)
                .map(|token| token.trim_end_matches(')'))
                .unwrap_or("");
        } else {
            baku_commit = inline;
            baku_date = tokens
                .get(open + 1)
                .map(|token| token.trim_end_matches(')'))
                .unwrap_or("");
        }
    }
    let blender_version = inventory["runtime"]["blender_version"]
        .as_str()
        .unwrap_or("");
    json!({
        "baku_version": baku_version,
        "baku_commit": baku_commit,
        "baku_date": baku_date,
        "baku_version_output": text,
        "blender_version": blender_version,
    })
}

fn freeze_into(
    config: &Config,
    session: &str,
    request: &FreezeRequest,
    dest: &Path,
) -> Result<Value, BkError> {
    let store = HistoryStore::open(config, session)?;
    let lock = acquire_writer_lock(config, session, None)?;
    pending_error(&store)?;
    let head = store.head()?;
    check_expected_sequence(request.expected_sequence, &head)?;
    let adapter = config.adapter()?;
    let runtime_version = adapter
        .version()
        .map_err(|message| BkError::new("BA_VERSION_ERROR", message, 1))?;
    fs::create_dir_all(dest.join("dependencies"))
        .map_err(|err| io_error(format!("Could not create dependency directory: {err}")))?;
    let source_blend = dest.join("source.blend");

    let (source_json, inventory, pre_geometry, base_dir) = match &request.source {
        FreezeSource::Live => {
            let info = sync_read(&adapter, session, "session.info", json!({}))?;
            let inventory =
                delivery_action(&adapter, session, json!({ "action": "inspect" }), false)?;
            let pre_geometry = scene_inspection(&adapter, session)?;
            save_copy(&adapter, session, &source_blend)?;
            let consistency = live_consistency(
                &adapter,
                session,
                &store,
                &head,
                &source_blend,
                &pre_geometry,
            )?;
            let base_dir = inventory["filepath"]
                .as_str()
                .filter(|path| !path.trim().is_empty())
                .and_then(|path| {
                    let path = Path::new(path);
                    let absolute = if path.is_absolute() {
                        path.to_path_buf()
                    } else {
                        std::env::current_dir().ok()?.join(path)
                    };
                    absolute.parent().map(Path::to_path_buf)
                });
            let source_json = json!({
                "kind": "live",
                "session": session,
                "workspace_branch": head.branch,
                "tip": head.head,
                "sequence": head.sequence,
                "expected_sequence": request.expected_sequence,
                "expected_sequence_matched": true,
                "tip_consistency": consistency,
                "live_session_info": {
                    "dirty": info.get("dirty").cloned().unwrap_or(Value::Null),
                    "filepath": info.get("filepath").cloned().unwrap_or(Value::Null),
                },
            });
            (source_json, inventory, pre_geometry, base_dir)
        }
        FreezeSource::Branch(_) | FreezeSource::Revision(_) => {
            let history_source = request
                .source
                .history_source()
                .expect("explicit source has history selector");
            let resolved = store.resolve_history(&lock, history_source)?;
            let blend = store.blend_path(&resolved.tip)?;
            fs::copy(&blend, &source_blend).map_err(|err| {
                io_error(format!(
                    "Could not copy revision blend {}: {err}",
                    blend.display()
                ))
            })?;
            let (inventory, pre_geometry) = with_isolated(&adapter.path, |isolated| {
                open_blend(isolated, &source_blend)?;
                let inventory =
                    delivery_action(isolated, "x", json!({ "action": "inspect" }), false)?;
                let geometry = scene_inspection(isolated, "x")?;
                Ok((inventory, geometry))
            })?;
            let record = resolved
                .records
                .last()
                .ok_or_else(|| BkError::state("INVALID_HISTORY", "Resolved history is empty"))?;
            let source_json = json!({
                "kind": request.source.kind(),
                "session": session,
                "selected_name": request.source.selected_name(),
                "explicit_selection": true,
                "workspace_branch": head.branch,
                "workspace_sequence": head.sequence,
                "expected_sequence": request.expected_sequence,
                "expected_sequence_matched": true,
                "branch": resolved.branch,
                "tip": resolved.tip,
                "selected_revision": {
                    "revision": record.revision,
                    "parent": record.parent,
                    "branch": record.branch,
                    "sequence": record.sequence,
                    "operation": record.operation,
                    "gaps": record.gaps,
                },
                "tip_consistency": {
                    "status": "selected_snapshot",
                    "matches_tip": Value::Null,
                    "proof": "explicit branch or revision selection reads only the committed snapshot",
                },
            });
            (source_json, inventory, pre_geometry, None)
        }
    };

    let (input_sha256, input_bytes) = sha256::hash_file(&source_blend)
        .map_err(|err| io_error(format!("Could not hash {}: {err}", source_blend.display())))?;
    let (dependencies, moves) =
        freeze_dependencies(dest, &inventory, base_dir.as_deref(), request.source.kind())?;
    if !moves.is_empty() {
        let moves_value = Value::Array(moves);
        with_isolated(&adapter.path, |isolated| {
            open_blend(isolated, &source_blend)?;
            let report = delivery_action(
                isolated,
                "x",
                json!({
                    "action": "relocate",
                    "moves": moves_value,
                    "save": true,
                }),
                true,
            )?;
            if report["action"] != "relocate" {
                return Err(BkError::state(
                    "FREEZE_VERIFY_FAILED",
                    "Relocation script returned an unexpected action",
                ));
            }
            Ok(())
        })?;
    }
    let expected: Vec<Value> = dependencies["images"]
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
        .collect();
    let post_geometry = with_isolated(&adapter.path, |isolated| {
        open_blend(isolated, &source_blend)?;
        delivery_action(
            isolated,
            "x",
            json!({ "action": "verify", "expected": expected }),
            false,
        )?;
        scene_inspection(isolated, "x")
    })?;
    if post_geometry != pre_geometry {
        return Err(BkError::state(
            "FREEZE_VERIFY_FAILED",
            "Scene geometry or bounds changed while freezing dependencies.",
        )
        .fix_hint("Keep the source scene idle and retry the freeze.")
        .details(json!({
            "before": {
                "bounds": pre_geometry["bounds"],
                "triangles": pre_geometry["triangles"],
                "parts": pre_geometry["parts"],
            },
            "after": {
                "bounds": post_geometry["bounds"],
                "triangles": post_geometry["triangles"],
                "parts": post_geometry["parts"],
            },
        })));
    }
    let (sha256_hex, bytes) = sha256::hash_file(&source_blend)
        .map_err(|err| io_error(format!("Could not hash frozen source: {err}")))?;
    let runtime_identity = runtime_identity_report(&runtime_version, &inventory);
    let manifest = json!({
        "schema": FREEZE_SCHEMA,
        "created_at_unix_ms": now_unix_ms(),
        "runtime_version": runtime_version,
        "runtime_identity": runtime_identity,
        "session": session,
        "source": source_json,
        "frame": {
            "current": inventory["frame"],
            "subframe": inventory["subframe"],
            "start": inventory["frame_start"],
            "end": inventory["frame_end"],
            "fps": inventory["fps"],
        },
        "units": inventory["unit"],
        "source_blend": {
            "path": "source.blend",
            "sha256": sha256_hex,
            "bytes": bytes,
            "input_sha256": input_sha256,
            "input_bytes": input_bytes,
        },
        "dependencies": dependencies,
        "scene": {
            "scene_name": inventory["scene_name"],
            "filepath": inventory["filepath"],
            "counts": inventory["counts"],
            "actions": inventory["actions"],
            "armatures": inventory["armatures"],
            "non_static_objects": inventory["non_static_objects"],
        },
        "inventory": inventory,
        "geometry": pre_geometry,
    });
    write_json(&dest.join("manifest.json"), &manifest)?;
    Ok(manifest)
}

fn resolve_dependency_path(
    name: &str,
    raw: &str,
    base_dir: Option<&Path>,
    source_kind: &str,
) -> Result<PathBuf, BkError> {
    if raw.trim().is_empty() {
        return Err(BkError::state(
            "DEPENDENCY_MISSING",
            format!("Image '{name}' has an empty file path."),
        )
        .details(json!({ "image": name, "raw": raw })));
    }
    if raw.contains("<UDIM>") || raw.contains("<UVTILE>") || raw.contains("<UDIMSET>") {
        return Err(BkError::state(
            "DEPENDENCY_UNSUPPORTED",
            format!("Image '{name}' uses an unsupported UDIM or tile pattern '{raw}'."),
        )
        .details(json!({ "image": name, "raw": raw, "source": "FILE" })));
    }
    let path = Path::new(raw);
    let candidate = if let Some(relative) = raw.strip_prefix("//") {
        match base_dir {
            Some(base) => base.join(relative),
            None => {
                return Err(BkError::state(
                    "DEPENDENCY_BASE_UNAVAILABLE",
                    format!(
                        "Image '{name}' references relative path '{raw}', but a {source_kind} freeze has no original .blend base directory."
                    ),
                )
                .fix_hint(
                    "Use an absolute or packed texture, or freeze the live session whose blend filepath provides the base.",
                )
                .details(json!({
                    "image": name,
                    "raw": raw,
                    "source_kind": source_kind,
                })))
            }
        }
    } else if path.is_absolute() {
        path.to_path_buf()
    } else if let Some(base) = base_dir {
        base.join(raw)
    } else {
        return Err(BkError::state(
            "DEPENDENCY_BASE_UNAVAILABLE",
            format!(
                "Image '{name}' references relative path '{raw}', but a {source_kind} freeze has no original .blend base directory."
            ),
        )
        .fix_hint(
            "Use an absolute or packed texture, or freeze the live session whose blend filepath provides the base.",
        )
        .details(json!({
            "image": name,
            "raw": raw,
            "source_kind": source_kind,
        })));
    };
    if !candidate.is_file() {
        return Err(BkError::state(
            "DEPENDENCY_MISSING",
            format!(
                "External image '{name}' is missing at {}.",
                candidate.display()
            ),
        )
        .fix_hint("Restore the texture file or pack it into the .blend before freezing.")
        .details(json!({
            "image": name,
            "raw": raw,
            "base": base_dir.map(|p| p.display().to_string()),
            "resolved": candidate.display().to_string(),
        })));
    }
    fs::canonicalize(&candidate).map_err(|err| {
        BkError::state(
            "DEPENDENCY_MISSING",
            format!(
                "External image '{name}' could not be resolved at {}: {err}",
                candidate.display()
            ),
        )
    })
}

fn dependency_dirty_error(name: &str, raw: &str) -> BkError {
    BkError::state(
        "DEPENDENCY_DIRTY",
        format!("Image '{name}' has unsaved pixel changes and cannot be frozen from disk."),
    )
    .fix_hint("Save or pack the image in the source session before freezing; old disk bytes are never substituted.")
    .details(json!({ "image": name, "raw": raw }))
}

fn dependency_unsupported(name: &str, source: &str, raw: &str, reason: &str) -> BkError {
    BkError::state(
        "DEPENDENCY_UNSUPPORTED",
        format!("Image '{name}' ({source}) is not supported: {reason}."),
    )
    .details(json!({ "image": name, "source": source, "raw": raw, "reason": reason }))
}

struct FrozenFile {
    package_name: String,
    sha256: String,
    bytes: u64,
}

fn copy_dependency(src: &Path, dependencies_dir: &Path) -> Result<FrozenFile, BkError> {
    let metadata_before = fs::metadata(src).map_err(|err| {
        io_error(format!(
            "Could not inspect dependency {}: {err}",
            src.display()
        ))
    })?;
    let len_before = metadata_before.len();
    let modified_before = metadata_before.modified().ok();
    let mut input = fs::File::open(src).map_err(|err| {
        io_error(format!(
            "Could not open dependency {}: {err}",
            src.display()
        ))
    })?;
    let mut temp = tempfile::NamedTempFile::new_in(dependencies_dir)
        .map_err(|err| io_error(format!("Could not create dependency staging file: {err}")))?;
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = input.read(&mut buffer).map_err(|err| {
            io_error(format!(
                "Could not read dependency {}: {err}",
                src.display()
            ))
        })?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        temp.as_file_mut()
            .write_all(&buffer[..read])
            .map_err(|err| io_error(format!("Could not stage dependency: {err}")))?;
        total += read as u64;
    }
    temp.as_file_mut()
        .flush()
        .map_err(|err| io_error(format!("Could not flush staged dependency: {err}")))?;
    drop(input);
    let metadata_after = fs::metadata(src).map_err(|err| {
        io_error(format!(
            "Could not re-inspect dependency {}: {err}",
            src.display()
        ))
    })?;
    let hash = sha256::hex(&hasher.finalize());
    let (hash_again, total_again) = sha256::hash_file(src).map_err(|err| {
        io_error(format!(
            "Could not re-hash dependency {}: {err}",
            src.display()
        ))
    })?;
    if metadata_after.len() != len_before
        || metadata_after.modified().ok() != modified_before
        || hash_again != hash
        || total_again != total
        || total != len_before
    {
        return Err(BkError::state(
            "DEPENDENCY_CHANGED",
            format!(
                "Dependency {} changed while it was being frozen.",
                src.display()
            ),
        )
        .fix_hint("Keep external texture files unchanged while a freeze runs and retry.")
        .details(json!({
            "path": src.display().to_string(),
            "bytes_before": len_before,
            "bytes_after": metadata_after.len(),
            "sha256_first": hash,
            "sha256_second": hash_again,
        })));
    }
    let raw_name = src
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "dependency".to_string());
    let mut safe: String = raw_name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    while safe.starts_with('.') {
        safe.remove(0);
    }
    if safe.is_empty() {
        safe = "dependency".into();
    }
    if safe.len() > 80 {
        safe.truncate(80);
    }
    let mut package_name = format!("{}-{}", &hash[..16], safe);
    let mut suffix = 2;
    while dependencies_dir.join(&package_name).exists() {
        package_name = format!("{}-{}-{}", &hash[..16], suffix, safe);
        suffix += 1;
    }
    let final_path = dependencies_dir.join(&package_name);
    temp.persist(&final_path).map_err(|err| {
        io_error(format!(
            "Could not store dependency {}: {err}",
            final_path.display()
        ))
    })?;
    Ok(FrozenFile {
        package_name,
        sha256: hash,
        bytes: total,
    })
}

fn invalid_cache_inventory(message: impl Into<String>, details: Value) -> BkError {
    BkError::state("INVALID_SCENE_INVENTORY", message.into())
        .fix_hint("Fix the scene or delivery inspection; unreadable cache structures are never treated as empty.")
        .details(details)
}

fn require_inventory_array<'a>(value: &'a Value, field: &str) -> Result<&'a Vec<Value>, BkError> {
    value.as_array().ok_or_else(|| {
        invalid_cache_inventory(
            format!(
                "Scene inventory field '{field}' is missing or unreadable; refusing to treat external cache structures as empty."
            ),
            json!({ "field": field }),
        )
    })
}

struct CacheCheckContext<'a> {
    inventory: &'a Value,
    base_dir: Option<&'a Path>,
    source_kind: &'a str,
}

fn cache_failure(
    entry: &Value,
    code: &'static str,
    reason: &str,
    raw: Option<&str>,
    resolved: Option<String>,
    context: &CacheCheckContext<'_>,
    extra: Value,
) -> Value {
    let kind = entry["kind"].as_str().unwrap_or("cache");
    let owner = entry["object"]
        .as_str()
        .or_else(|| entry["datablock"].as_str())
        .unwrap_or("scene");
    let mut details = json!({
        "cache": entry,
        "kind": kind,
        "owner": owner,
        "raw": raw,
        "resolved": resolved,
        "base": context.base_dir.map(|path| path.display().to_string()),
        "source_kind": context.source_kind,
        "reason": reason,
    });
    if let (Some(map), Some(extra_map)) = (details.as_object_mut(), extra.as_object()) {
        for (key, value) in extra_map {
            map.insert(key.clone(), value.clone());
        }
    }
    json!({
        "code": code,
        "entry": entry,
        "raw": raw,
        "resolved": details["resolved"],
        "base_unavailable": extra["base_unavailable"].as_bool().unwrap_or(false),
        "missing": code == "DEPENDENCY_MISSING",
        "reason": reason,
        "details": details,
    })
}

fn classify_cache_reference(
    entry: &Value,
    context: &CacheCheckContext<'_>,
) -> Result<Value, BkError> {
    let inventory = context.inventory;
    let base_dir = context.base_dir;
    let kind = entry["kind"]
        .as_str()
        .filter(|kind| !kind.trim().is_empty())
        .ok_or_else(|| {
            invalid_cache_inventory(
                "External cache entry has no readable kind.",
                json!({ "entry": entry }),
            )
        })?;
    let raw = match entry.get("filepath") {
        Some(Value::String(path)) => Some(path.as_str()),
        Some(Value::Null) | None => None,
        Some(other) => {
            return Err(invalid_cache_inventory(
                "External cache entry filepath is not a string or null.",
                json!({ "entry": entry, "filepath": other }),
            ))
        }
    };
    let path_kind = entry
        .get("path_kind")
        .and_then(Value::as_str)
        .unwrap_or_else(|| {
            if kind.contains("point_cache") || kind.contains("fluid") {
                "directory"
            } else {
                "file"
            }
        });
    let extra = json!({
        "cache_files": inventory["cache_files"],
        "external_caches": inventory["external_caches"],
    });
    let raw_text = raw.map(str::trim).filter(|path| !path.is_empty());
    let Some(raw_text) = raw_text else {
        let failure = cache_failure(
            entry,
            "DEPENDENCY_UNSUPPORTED",
            "external cache has no readable filepath",
            raw,
            None,
            context,
            extra.clone(),
        );
        return Ok(failure);
    };
    let sequence_pattern = entry
        .get("is_sequence")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || raw_text.contains('#')
        || raw_text.contains('%')
        || raw_text.contains('*')
        || raw_text.contains('?')
        || raw_text.contains('<');
    if sequence_pattern {
        let failure = cache_failure(
            entry,
            "DEPENDENCY_UNSUPPORTED",
            "cache sequences and pattern paths are not supported",
            Some(raw_text),
            None,
            context,
            extra.clone(),
        );
        return Ok(failure);
    }
    let relative = raw_text.strip_prefix("//");
    let candidate = if let Some(relative) = relative {
        match base_dir {
            Some(base) => base.join(relative),
            None => {
                let failure = cache_failure(
                    entry,
                    "DEPENDENCY_UNSUPPORTED",
                    "relative external cache path cannot resolve without a blend base and external caches are unsupported",
                    Some(raw_text),
                    None,
                    context,
                    json!({
                        "cache_files": inventory["cache_files"],
                        "external_caches": inventory["external_caches"],
                        "base_unavailable": true,
                        "path_kind": path_kind,
                    }),
                );
                return Ok(failure);
            }
        }
    } else {
        let path = Path::new(raw_text);
        if path.is_absolute() {
            path.to_path_buf()
        } else if let Some(base) = base_dir {
            base.join(raw_text)
        } else {
            let failure = cache_failure(
                entry,
                "DEPENDENCY_UNSUPPORTED",
                "relative external cache path cannot resolve without a blend base and external caches are unsupported",
                Some(raw_text),
                None,
                context,
                json!({
                    "cache_files": inventory["cache_files"],
                    "external_caches": inventory["external_caches"],
                    "base_unavailable": true,
                    "path_kind": path_kind,
                }),
            );
            return Ok(failure);
        }
    };
    let resolved = candidate.display().to_string();
    let exists = candidate.exists();
    let (code, reason) = if exists {
        (
            "DEPENDENCY_UNSUPPORTED",
            "external cache dependencies cannot be frozen or relocated",
        )
    } else {
        ("DEPENDENCY_MISSING", "external cache dependency is missing")
    };
    Ok(cache_failure(
        entry,
        code,
        reason,
        Some(raw_text),
        Some(resolved),
        context,
        json!({
            "cache_files": inventory["cache_files"],
            "external_caches": inventory["external_caches"],
            "path_kind": path_kind,
            "path_exists": exists,
        }),
    ))
}

fn reject_unsupported_caches(
    inventory: &Value,
    base_dir: Option<&Path>,
    source_kind: &str,
) -> Result<(), BkError> {
    let objects = require_inventory_array(&inventory["objects"], "objects")?;
    for object in objects {
        let name = object["name"].as_str().unwrap_or("<unnamed>");
        if !object.get("modifiers").is_some_and(Value::is_array) {
            return Err(invalid_cache_inventory(
                "Object modifiers could not be read from the scene inventory.",
                json!({ "object": name, "field": "objects[].modifiers" }),
            ));
        }
        if !object.get("constraints").is_some_and(Value::is_array) {
            return Err(invalid_cache_inventory(
                "Object constraints could not be read from the scene inventory.",
                json!({ "object": name, "field": "objects[].constraints" }),
            ));
        }
    }
    let cache_files = require_inventory_array(&inventory["cache_files"], "cache_files")?;
    let external_caches =
        require_inventory_array(&inventory["external_caches"], "external_caches")?;
    let mut entries: Vec<Value> = external_caches.clone();
    for cache_file in cache_files {
        let filepath = cache_file
            .get("filepath")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                invalid_cache_inventory(
                    "CacheFile datablock filepath is missing or unreadable.",
                    json!({ "cache_file": cache_file }),
                )
            })?;
        let name = cache_file
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                invalid_cache_inventory(
                    "CacheFile datablock name is missing or unreadable.",
                    json!({ "cache_file": cache_file }),
                )
            })?;
        let represented = external_caches.iter().any(|entry| {
            entry["kind"].as_str() == Some("cache_file")
                && entry["datablock"].as_str() == Some(name)
                && entry["filepath"].as_str() == Some(filepath)
        });
        if !represented {
            entries.push(json!({
                "kind": "cache_file",
                "datablock": name,
                "filepath": filepath,
                "path_kind": "file",
                "is_sequence": cache_file["is_sequence"],
                "library": cache_file["library"],
            }));
        }
    }
    if entries.is_empty() {
        return Ok(());
    }
    let mut failures = Vec::new();
    let context = CacheCheckContext {
        inventory,
        base_dir,
        source_kind,
    };
    for entry in &entries {
        failures.push(classify_cache_reference(entry, &context)?);
    }
    let failure = failures
        .iter()
        .find(|failure| failure["code"] == "DEPENDENCY_MISSING")
        .unwrap_or(&failures[0]);
    let code = failure["code"]
        .as_str()
        .unwrap_or("DEPENDENCY_UNSUPPORTED")
        .to_string();
    let entry = &failure["entry"];
    let kind = entry["kind"].as_str().unwrap_or("cache");
    let raw = failure["raw"].as_str().unwrap_or("");
    let message = if code == "DEPENDENCY_MISSING" {
        format!(
            "External {kind} cache dependency '{}' is missing or unreadable; external caches are not supported by delivery freeze.",
            raw
        )
    } else {
        format!(
            "External {kind} cache '{}' is not supported by delivery freeze.",
            raw
        )
    };
    let mut details = failure["details"].as_object().cloned().unwrap_or_default();
    details.insert("missing".into(), failure["missing"].clone());
    details.insert(
        "base_unavailable".into(),
        failure["base_unavailable"].clone(),
    );
    details.insert("checked_caches".into(), Value::Array(failures));
    Err(BkError::state(code, message)
        .fix_hint("Remove or bake/apply external cache modifiers and CacheFile datablocks, and keep generated cache data out of the editable film source before freezing.")
        .details(Value::Object(details)))
}

fn freeze_dependencies(
    dest: &Path,
    inventory: &Value,
    base_dir: Option<&Path>,
    source_kind: &str,
) -> Result<(Value, Vec<Value>), BkError> {
    let libraries = inventory["libraries"].as_array().map(Vec::len).unwrap_or(0);
    let linked = inventory["linked_items"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(0);
    if libraries > 0 || linked > 0 {
        return Err(BkError::state(
            "DEPENDENCY_UNSUPPORTED",
            "Linked libraries are not supported by delivery freeze.",
        )
        .fix_hint("Make linked library data local and save/pack it, then freeze again.")
        .details(json!({
            "libraries": inventory["libraries"],
            "linked_items": inventory["linked_items"],
        })));
    }
    reject_unsupported_caches(inventory, base_dir, source_kind)?;
    let dependencies_dir = dest.join("dependencies");
    let mut image_entries = Vec::new();
    let mut moves = Vec::new();
    let mut files_by_resolved: BTreeMap<String, Value> = BTreeMap::new();
    for image in inventory["images"].as_array().into_iter().flatten() {
        let name = image["name"].as_str().unwrap_or("").to_string();
        let source = image["source"].as_str().unwrap_or("").to_string();
        let raw = {
            let raw = image["filepath_raw"].as_str().unwrap_or("");
            if raw.is_empty() {
                image["filepath"].as_str().unwrap_or("").to_string()
            } else {
                raw.to_string()
            }
        };
        let dirty = image["dirty"].as_bool().unwrap_or(false);
        let packed = image["packed"].as_bool().unwrap_or(false);
        let packed_files = image["packed_files"].as_u64().unwrap_or(0);
        let mut entry = Map::new();
        entry.insert("kind".into(), json!("image"));
        entry.insert("name".into(), json!(name));
        entry.insert("source".into(), json!(source));
        entry.insert(
            "original".into(),
            json!({
                "raw": raw,
                "base": base_dir.map(|path| path.display().to_string()),
            }),
        );
        entry.insert("colorspace".into(), image["colorspace"].clone());
        entry.insert("size".into(), image["size"].clone());
        entry.insert("packed".into(), json!(packed));
        entry.insert("missing".into(), image["missing"].clone());
        entry.insert("dirty".into(), json!(dirty));
        entry.insert("usages".into(), image["usages"].clone());
        entry.insert("package_path".into(), Value::Null);
        entry.insert("blend_path".into(), Value::Null);
        entry.insert("sha256".into(), Value::Null);
        entry.insert("bytes".into(), Value::Null);

        if source == "GENERATED" {
            if dirty {
                return Err(dependency_dirty_error(&name, &raw));
            }
            entry.insert("storage".into(), json!("generated"));
        } else if packed {
            if dirty {
                return Err(dependency_dirty_error(&name, &raw));
            }
            if source != "FILE" {
                return Err(dependency_unsupported(
                    &name,
                    &source,
                    &raw,
                    "only FILE images can be packed by the freeze layer",
                ));
            }
            if packed_files > 1 {
                return Err(dependency_unsupported(
                    &name,
                    &source,
                    &raw,
                    "multi-file packed images are not supported",
                ));
            }
            entry.insert("storage".into(), json!("packed"));
            entry.insert("packed_bytes".into(), image["packed_bytes"].clone());
        } else if source == "FILE" {
            if dirty {
                return Err(dependency_dirty_error(&name, &raw));
            }
            if raw.contains("<UDIM>") || raw.contains("<UVTILE>") || raw.contains("<UDIMSET>") {
                return Err(dependency_unsupported(
                    &name,
                    &source,
                    &raw,
                    "UDIM and tile patterns are not supported",
                ));
            }
            let resolved = resolve_dependency_path(&name, &raw, base_dir, source_kind)?;
            let canonical_key = resolved.display().to_string();
            let frozen = if let Some(existing) = files_by_resolved.get(&canonical_key) {
                FrozenFile {
                    package_name: existing["package_path"]
                        .as_str()
                        .unwrap_or("")
                        .trim_start_matches("dependencies/")
                        .to_string(),
                    sha256: existing["sha256"].as_str().unwrap_or("").to_string(),
                    bytes: existing["bytes"].as_u64().unwrap_or(0),
                }
            } else {
                let frozen = copy_dependency(&resolved, &dependencies_dir)?;
                let package_path = format!("dependencies/{}", frozen.package_name);
                let blend_path = format!("//dependencies/{}", frozen.package_name);
                files_by_resolved.insert(
                    canonical_key.clone(),
                    json!({
                        "package_path": package_path,
                        "blend_path": blend_path,
                        "sha256": frozen.sha256,
                        "bytes": frozen.bytes,
                        "original": {
                            "resolved": canonical_key,
                        },
                    }),
                );
                frozen
            };
            let package_path = format!("dependencies/{}", frozen.package_name);
            let blend_path = format!("//dependencies/{}", frozen.package_name);
            entry.insert("storage".into(), json!("file"));
            entry.insert("package_path".into(), json!(package_path));
            entry.insert("blend_path".into(), json!(blend_path));
            entry.insert("sha256".into(), json!(frozen.sha256));
            entry.insert("bytes".into(), json!(frozen.bytes));
            entry.insert(
                "original".into(),
                json!({
                    "raw": raw,
                    "base": base_dir.map(|path| path.display().to_string()),
                    "resolved": canonical_key,
                }),
            );
            moves.push(json!({ "name": name, "path": blend_path }));
        } else {
            let reason = if source.is_empty() {
                "image has no supported source type"
            } else {
                "only FILE, packed FILE and GENERATED images are supported"
            };
            return Err(dependency_unsupported(&name, &source, &raw, reason));
        }
        image_entries.push(Value::Object(entry));
    }
    let files: Vec<Value> = files_by_resolved.into_values().collect();
    let dependencies = json!({
        "images": image_entries,
        "files": files,
        "libraries": [],
        "unsupported": [],
        "cache_files": inventory["cache_files"],
        "external_caches": inventory["external_caches"],
    });
    Ok((dependencies, moves))
}

fn live_consistency(
    adapter: &crate::runtime::adapter::BaAdapter,
    session: &str,
    store: &HistoryStore,
    head: &crate::history::Head,
    live_copy: &Path,
    live_geometry: &Value,
) -> Result<Value, BkError> {
    let Some(tip) = &head.head else {
        return Ok(json!({
            "status": "no_tip",
            "matches_tip": Value::Null,
            "proof": "no_committed_revision",
            "tip": Value::Null,
            "sequence": head.sequence,
        }));
    };
    let record = store.revision(tip)?;
    if record.inspection != *live_geometry {
        return Ok(json!({
            "status": "differs_from_tip",
            "matches_tip": false,
            "proof": "inspection_mismatch",
            "tip": tip,
            "sequence": head.sequence,
            "reason": "live inspection differs from the published revision inspection",
        }));
    }
    let info = sync_read(adapter, session, "session.info", json!({}))?;
    let has_snapshot = info["snapshots"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|snapshot| snapshot["name"] == record.request_id);
    let diff = if has_snapshot {
        sync_read(
            adapter,
            session,
            "snapshot.diff",
            json!({ "name": record.request_id }),
        )?
    } else {
        let published = store.blend_path(tip)?;
        with_isolated(&adapter.path, |isolated| {
            open_blend(isolated, &published)?;
            sync_mutation(
                isolated,
                "x",
                "snapshot.save",
                json!({ "name": record.request_id }),
                true,
            )?;
            open_blend(isolated, live_copy)?;
            sync_read(
                isolated,
                "x",
                "snapshot.diff",
                json!({ "name": record.request_id }),
            )
        })?
    };
    let added = diff["summary"]["added"].as_u64().unwrap_or(u64::MAX);
    let changed = diff["summary"]["changed"].as_u64().unwrap_or(u64::MAX);
    let removed = diff["summary"]["removed"].as_u64().unwrap_or(u64::MAX);
    let matches = added == 0 && changed == 0 && removed == 0;
    Ok(json!({
        "status": if matches { "matches_tip" } else { "differs_from_tip" },
        "matches_tip": matches,
        "proof": "inspection_and_snapshot_diff",
        "tip": tip,
        "sequence": head.sequence,
        "snapshot_diff": {
            "added": added,
            "changed": changed,
            "removed": removed,
        },
        "note": "snapshot diff covers scene datablocks, not external dependency bytes; dependency digests are recorded separately",
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inventory_with(external_caches: Value) -> Value {
        json!({
            "objects": [],
            "cache_files": [],
            "external_caches": external_caches,
        })
    }

    #[test]
    fn unreadable_cache_inventory_is_not_treated_as_empty() {
        let err = reject_unsupported_caches(&json!({}), None, "live").unwrap_err();
        assert_eq!(err.code, "INVALID_SCENE_INVENTORY");

        let mut inventory = inventory_with(json!([]));
        inventory["objects"] = json!([{"name": "Shell"}]);
        let err = reject_unsupported_caches(&inventory, None, "live").unwrap_err();
        assert_eq!(err.code, "INVALID_SCENE_INVENTORY");

        let mut inventory = inventory_with(json!([]));
        inventory.as_object_mut().unwrap().remove("external_caches");
        let err = reject_unsupported_caches(&inventory, None, "live").unwrap_err();
        assert_eq!(err.code, "INVALID_SCENE_INVENTORY");
    }

    #[test]
    fn missing_and_existing_external_caches_are_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        fs::write(base.join("present.pc2"), b"cache").unwrap();

        let missing = inventory_with(json!([{
            "kind": "mesh_cache_modifier",
            "object": "Shell",
            "modifier": "Missing Cache",
            "modifier_type": "MESH_CACHE",
            "filepath": "//never-here.pc2",
            "path_kind": "file",
            "cache_format": "PC2",
        }]));
        let err = reject_unsupported_caches(&missing, Some(base), "live").unwrap_err();
        assert_eq!(err.code, "DEPENDENCY_MISSING");
        assert_eq!(err.details.unwrap()["source_kind"], "live");

        let existing = inventory_with(json!([{
            "kind": "mesh_cache_modifier",
            "object": "Shell",
            "modifier": "Existing Cache",
            "modifier_type": "MESH_CACHE",
            "filepath": "//present.pc2",
            "path_kind": "file",
            "cache_format": "PC2",
        }]));
        let err = reject_unsupported_caches(&existing, Some(base), "live").unwrap_err();
        assert_eq!(err.code, "DEPENDENCY_UNSUPPORTED");

        let cache_files_only = json!({
            "objects": [],
            "cache_files": [{"name": "Archive", "filepath": "//missing.abc"}],
            "external_caches": [],
        });
        let err = reject_unsupported_caches(&cache_files_only, Some(base), "live").unwrap_err();
        assert_eq!(err.code, "DEPENDENCY_MISSING");

        let point_cache = inventory_with(json!([{
            "kind": "point_cache_modifier",
            "object": "Shell",
            "modifier": "Cloth",
            "modifier_type": "CLOTH",
            "filepath": "//cloth-cache",
            "path_kind": "directory",
            "use_disk_cache": true,
            "use_external": true,
        }]));
        let err = reject_unsupported_caches(&point_cache, Some(base), "live").unwrap_err();
        assert_eq!(err.code, "DEPENDENCY_MISSING");

        let no_base = inventory_with(json!([{
            "kind": "mesh_cache_modifier",
            "filepath": "//never-here.pc2",
            "path_kind": "file",
        }]));
        let err = reject_unsupported_caches(&no_base, None, "live").unwrap_err();
        assert_eq!(err.code, "DEPENDENCY_UNSUPPORTED");
    }

    #[test]
    fn runtime_identity_parses_version_commit_and_blender() {
        let inventory = json!({"runtime": {"blender_version": "5.3.0"}});
        let identity = runtime_identity_report("ba 0.7.5 (9664773 2026-12-18)", &inventory);
        assert_eq!(identity["baku_version"], json!("0.7.5"));
        assert_eq!(identity["baku_commit"], json!("9664773"));
        assert_eq!(identity["baku_date"], json!("2026-12-18"));
        assert_eq!(
            identity["baku_version_output"],
            json!("ba 0.7.5 (9664773 2026-12-18)")
        );
        assert_eq!(identity["blender_version"], json!("5.3.0"));
        let spaced = runtime_identity_report("ba 0.7.5 ( 9664773 2026-12-18 )", &inventory);
        assert_eq!(spaced["baku_commit"], json!("9664773"));
        assert_eq!(spaced["baku_date"], json!("2026-12-18"));
    }

    #[test]
    fn empty_cache_inventory_is_allowed() {
        let inventory = inventory_with(json!([]));
        reject_unsupported_caches(&inventory, None, "live").unwrap();
    }
}
