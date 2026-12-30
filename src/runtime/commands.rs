use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};

use super::adapter::{run_process, BaAdapter, CallError};
use super::protocol::{
    commit_none, commit_state, is_lost_reply, is_session_not_running, map_upstream_error,
    preview_failed, preview_not_requested, preview_pending, preview_succeeded, terminal_state,
    BkError, CommandResult, Meta, EXIT_ERROR, EXIT_NOT_FOUND, EXIT_PARTIAL, EXIT_UNCERTAIN,
    EXPECTED_BA_VERSION,
};
use super::{
    acquire_writer_lock, find_in_path, insert_some, io_error, locate_ba, parse_json_object,
    read_persisted_session, read_stdin_bounded, resolve_existing_path, resolve_module_paths,
    resolve_output_path, resolve_session, validate_session_name, write_persisted_session, Config,
};
use crate::{history::HistoryStore, RenderCmd, ScriptCmd};

const SCRIPT_TIMEOUT_MS: u64 = 600_000;
const CALL_TIMEOUT_MS: u64 = 120_000;
const WAIT_TIMEOUT_MS: u64 = 660_000;

fn body_map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => {
            let mut map = Map::new();
            map.insert("result".into(), other);
            map
        }
    }
}

fn uncertain_upstream(error: &Value, preview: Option<Value>) -> BkError {
    let code = error["code"].as_str().unwrap_or("UPSTREAM_ERROR");
    let message = error["message"]
        .as_str()
        .unwrap_or("The mutation outcome is uncertain.");
    let mut err = BkError::uncertain(code, message);
    if let Some(hint) = error["fix_hint"].as_str() {
        err.fix_hint = Some(hint.to_string());
    }
    err.retryable = false;
    err.details = error.get("details").cloned();
    err.commit = Some(commit_state("uncertain"));
    err.preview = Some(preview.unwrap_or_else(preview_not_requested));
    err
}

fn map_call_error(err: CallError, session: &str, mutation: bool, command: &str) -> BkError {
    match err {
        CallError::Spawn(message) => BkError::new(
            "BA_EXEC_ERROR",
            format!("Could not execute ba for '{command}': {message}"),
            EXIT_ERROR,
        )
        .fix_hint("Check BK_BA and that Baku's binaries and libraries are intact."),
        CallError::Upstream { error, exit_code } => {
            if is_session_not_running(&error) {
                return map_upstream_error(&error, Some(session));
            }
            if mutation && is_lost_reply(&error) {
                return uncertain_upstream(&error, None);
            }
            let mut mapped = map_upstream_error(&error, Some(session));
            if exit_code == Some(EXIT_PARTIAL) {
                mapped.exit_code = EXIT_PARTIAL;
            }
            mapped
        }
        CallError::Timeout {
            timeout_ms,
            stdout,
            stderr,
        } => {
            let details = json!({
                "session": session,
                "command": command,
                "timeout_ms": timeout_ms,
                "stdout": stdout,
                "stderr": stderr,
            });
            if mutation {
                BkError::uncertain(
                    "TIMEOUT_UNCERTAIN",
                    format!(
                        "Command '{command}' did not finish within {timeout_ms} ms; the write outcome is uncertain."
                    ),
                )
                .details(details)
                .with_commit(commit_state("uncertain"))
            } else {
                BkError::new(
                    "ADAPTER_TIMEOUT",
                    format!("Command '{command}' did not finish within {timeout_ms} ms."),
                    EXIT_UNCERTAIN,
                )
                .fix_hint("Retry the read-only operation or raise BK_BA_TIMEOUT_MS.")
                .details(details)
            }
        }
        CallError::OutputLimit { stream, limit } => {
            let details = json!({
                "session": session,
                "command": command,
                "stream": stream,
                "limit_bytes": limit,
            });
            if mutation {
                BkError::uncertain(
                    "OUTPUT_LIMIT_UNCERTAIN",
                    format!(
                        "ba {stream} for '{command}' exceeded {limit} bytes; the write outcome is uncertain."
                    ),
                )
                .details(details)
                .with_commit(commit_state("uncertain"))
            } else {
                BkError::new(
                    "OUTPUT_LIMIT",
                    format!("ba {stream} for '{command}' exceeded {limit} bytes."),
                    EXIT_ERROR,
                )
                .fix_hint("Raise BK_BA_MAX_OUTPUT_BYTES or return less data.")
                .details(details)
            }
        }
        CallError::Invalid {
            message,
            exit_code,
            stdout,
            stderr,
        } => {
            let details = json!({
                "session": session,
                "command": command,
                "exit_code": exit_code,
                "stdout": stdout,
                "stderr": stderr,
            });
            if mutation {
                BkError::uncertain(
                    "UPSTREAM_REPLY_UNCERTAIN",
                    format!(
                        "Could not read Baku's reply for '{command}': {message}; the write outcome is uncertain."
                    ),
                )
                .details(details)
                .with_commit(commit_state("uncertain"))
            } else {
                BkError::new(
                    "UPSTREAM_PROTOCOL_ERROR",
                    format!("Could not read Baku's reply for '{command}': {message}"),
                    EXIT_ERROR,
                )
                .details(details)
            }
        }
    }
}

fn preview_flag(requested: bool, status: &str) -> Value {
    if requested {
        json!({ "status": status })
    } else {
        preview_not_requested()
    }
}

fn map_script_upstream(error: &Value, session: &str, preview_requested: bool) -> BkError {
    if is_session_not_running(error) {
        let mut mapped = map_upstream_error(error, Some(session));
        mapped.commit = Some(commit_none());
        mapped.preview = Some(preview_flag(preview_requested, "not_run"));
        return mapped;
    }
    if is_lost_reply(error) {
        return uncertain_upstream(error, Some(preview_flag(preview_requested, "unknown")));
    }
    let code = error["code"].as_str().unwrap_or("");
    if matches!(
        code,
        "VALIDATION_ERROR" | "PARSE_ERROR" | "UNKNOWN_COMMAND" | "NOT_FOUND"
    ) {
        let mut mapped = map_upstream_error(error, Some(session));
        mapped.commit = Some(commit_none());
        mapped.preview = Some(preview_flag(preview_requested, "not_run"));
        return mapped;
    }
    let rolled_back = error
        .get("details")
        .and_then(|details| details.get("rolled_back"))
        .and_then(Value::as_bool);
    match rolled_back {
        Some(true) => {
            let mut mapped = map_upstream_error(error, Some(session));
            mapped.commit = Some(commit_state("rolled_back"));
            mapped.preview = Some(preview_flag(preview_requested, "not_run"));
            mapped
        }
        Some(false) => {
            let mut mapped = map_upstream_error(error, Some(session));
            mapped.commit = Some(commit_state("partial"));
            mapped.preview = Some(preview_flag(preview_requested, "not_run"));
            mapped
        }
        None => {
            // No explicit rollback evidence: the mutation may still have applied.
            uncertain_upstream(error, Some(preview_flag(preview_requested, "unknown")))
        }
    }
}

fn reject_queued(body: &Value, command: &str) -> Result<(), BkError> {
    let Some(map) = body.as_object() else {
        return Ok(());
    };
    let receipt = map.get("accepted").and_then(Value::as_bool) == Some(true)
        || map.get("background").and_then(Value::as_bool) == Some(true)
        || map.get("job_id").is_some_and(|value| !value.is_null())
        || map.get("state").and_then(Value::as_str) == Some("queued");
    if !receipt {
        return Ok(());
    }
    let mut err = BkError::state(
        "UNEXPECTED_QUEUED_RECEIPT",
        format!(
            "Baku returned an asynchronous job receipt for synchronous command '{command}'; no edit or durable save is assumed."
        ),
    );
    err.fix_hint = Some(
        "Only `bk render --background` submits background work. Inspect the session and reconcile before retrying."
            .to_string(),
    );
    err.details = Some(body.clone());
    err.data = body.clone();
    err.job_id = map
        .get("job_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    Err(err)
}

fn ba_call(
    adapter: &BaAdapter,
    session: &str,
    command: &str,
    params: Value,
    no_start: bool,
    timeout_ms: u64,
    mutation: bool,
) -> Result<Value, BkError> {
    adapter
        .call(session, command, params, no_start, timeout_ms)
        .map_err(|err| map_call_error(err, session, mutation, command))
}

fn sync_call(
    adapter: &BaAdapter,
    session: &str,
    command: &str,
    params: Value,
    no_start: bool,
    timeout_ms: u64,
    mutation: bool,
) -> Result<Value, BkError> {
    let body = ba_call(
        adapter, session, command, params, no_start, timeout_ms, mutation,
    )?;
    reject_queued(&body, command)?;
    Ok(body)
}

pub(crate) fn sync_mutation(
    adapter: &BaAdapter,
    session: &str,
    command: &str,
    params: Value,
    no_start: bool,
) -> Result<Value, BkError> {
    sync_call(
        adapter,
        session,
        command,
        params,
        no_start,
        CALL_TIMEOUT_MS,
        true,
    )
}

pub(crate) fn sync_read(
    adapter: &BaAdapter,
    session: &str,
    command: &str,
    params: Value,
) -> Result<Value, BkError> {
    sync_call(
        adapter,
        session,
        command,
        params,
        true,
        CALL_TIMEOUT_MS,
        false,
    )
}

pub(crate) fn with_session<F>(config: &Config, command: &str, f: F) -> CommandResult
where
    F: FnOnce(&BaAdapter, &str, Meta) -> Result<CommandResult, BkError>,
{
    let choice = match resolve_session(config) {
        Ok(choice) => choice,
        Err(err) => {
            return CommandResult::failure(Meta::new(command, config.session_override.clone()), err)
        }
    };
    let meta = Meta::new(command, Some(choice.name.clone()));
    let adapter = match config.adapter() {
        Ok(adapter) => adapter,
        Err(err) => return CommandResult::failure(meta, err),
    };
    match f(&adapter, &choice.name, meta.clone()) {
        Ok(result) => result,
        Err(err) => CommandResult::failure(meta, err),
    }
}

pub fn session_list(config: &Config) -> CommandResult {
    let command = "session.list";
    let choice = match resolve_session(config) {
        Ok(choice) => choice,
        Err(err) => {
            return CommandResult::failure(Meta::new(command, config.session_override.clone()), err)
        }
    };
    let meta = Meta::new(command, Some(choice.name.clone()));
    let adapter = match config.adapter() {
        Ok(adapter) => adapter,
        Err(err) => return CommandResult::failure(meta, err),
    };
    let reply = match adapter.list_sessions() {
        Ok(reply) => reply,
        Err(err) => {
            return CommandResult::failure(
                meta,
                map_call_error(err, &choice.name, false, "session.list"),
            )
        }
    };
    let mut data = body_map(reply);
    let selected_running = data
        .get("entries")
        .and_then(Value::as_array)
        .is_some_and(|entries| {
            entries
                .iter()
                .any(|entry| entry["session"] == choice.name && entry["state"] == "running")
        });
    data.insert("selected".into(), choice.name.clone().into());
    data.insert("selected_source".into(), choice.source.into());
    data.insert("selected_running".into(), selected_running.into());
    data.insert("home".into(), config.home.display().to_string().into());
    data.insert(
        "runtime_dir".into(),
        config.runtime_dir.display().to_string().into(),
    );
    CommandResult::success(meta, Value::Object(data))
}

pub fn session_use(config: &Config, name: String) -> CommandResult {
    let meta = Meta::new("session.use", Some(name.clone()));
    let previous = read_persisted_session(config).ok().flatten();
    if let Err(err) = validate_session_name(&name) {
        return CommandResult::failure(meta, err);
    }
    match write_persisted_session(config, &name) {
        Ok(path) => CommandResult::success(
            meta,
            json!({
                "session": name,
                "previous": previous,
                "path": path,
                "home": config.home,
                "persisted": true,
                "started": false,
            }),
        ),
        Err(err) => CommandResult::failure(meta, err),
    }
}

pub fn session_reset(config: &Config, mut params: Map<String, Value>) -> CommandResult {
    with_session(config, "session.reset", move |adapter, session, meta| {
        params.remove("session");
        let lock = acquire_writer_lock(config, session, None)?;
        let mut warnings = Vec::new();
        if let Err(err) =
            HistoryStore::open(config, session).and_then(|store| store.clear_scene_claim(&lock))
        {
            warnings.push(json!({
                "code": "SCENE_CLAIM_NOT_CLEARED",
                "message": format!("Could not clear the previous scene claim: {}", err.message),
            }));
        }
        let call = sync_mutation(
            adapter,
            session,
            "session.reset",
            Value::Object(params),
            config.force_no_start,
        )?;
        let claim = (|| -> Result<(), BkError> {
            let inspection = inspect_scene(adapter, session)?;
            let fingerprint = start_fingerprint(adapter, session, &inspection)?;
            HistoryStore::open(config, session)?.mark_fresh_empty(&lock, &fingerprint)
        })();
        if let Err(err) = claim {
            warnings.push(json!({
                "code": "EMPTY_START_NOT_RECORDED",
                "message": format!(
                    "Scene reset succeeded, but fresh empty-start evidence was not saved: {}",
                    err.message
                ),
            }));
        }
        warnings.extend(crate::live::native(config, adapter, session));
        Ok(CommandResult::success(meta, Value::Object(body_map(call)))
            .with_warnings(warnings)
            .with_commit(commit_state("committed")))
    })
}

pub fn session_open(config: &Config, raw_path: String) -> CommandResult {
    with_session(config, "session.open", move |adapter, session, meta| {
        let path = resolve_existing_path(Path::new(&raw_path))?;
        if !path.is_file() {
            return Err(BkError::new(
                "NOT_FOUND",
                format!("Blend file not found: {}", path.display()),
                EXIT_NOT_FOUND,
            )
            .fix_hint("Check the path; session open requires an existing .blend file."));
        }
        let lock = acquire_writer_lock(config, session, None)?;
        HistoryStore::open(config, session)?
            .mark_external_scene(&lock, format!("Opened {}", path.display()))?;
        let call = sync_mutation(
            adapter,
            session,
            "session.open",
            json!({ "path": path.display().to_string() }),
            config.force_no_start,
        )?;
        let mut data = body_map(call);
        data.insert("path".into(), path.display().to_string().into());
        Ok(CommandResult::success(meta, Value::Object(data))
            .with_warnings(crate::live::native(config, adapter, session))
            .with_commit(commit_state("committed")))
    })
}

pub fn session_save(config: &Config, raw_path: String) -> CommandResult {
    with_session(config, "session.save", move |adapter, session, meta| {
        let path = resolve_output_path(config, Path::new(&raw_path))?;
        let _lock = acquire_writer_lock(config, session, None)?;
        let call = sync_mutation(
            adapter,
            session,
            "session.save",
            json!({ "path": path.display().to_string() }),
            true,
        )?;
        let mut data = body_map(call);
        data.insert("path".into(), path.display().to_string().into());
        data.insert("kind".into(), "durable_blend".into());
        data.insert("durable".into(), true.into());
        data.insert("temporary".into(), false.into());
        Ok(CommandResult::success(meta, Value::Object(data)))
    })
}

pub fn session_close(config: &Config) -> CommandResult {
    with_session(config, "session.close", |adapter, session, meta| {
        let lock = acquire_writer_lock(config, session, None)?;
        HistoryStore::open(config, session)?.clear_scene_claim(&lock)?;
        let call = sync_mutation(adapter, session, "session.shutdown", json!({}), true)?;
        let mut data = body_map(call);
        data.insert("closed".into(), true.into());
        Ok(CommandResult::success(meta, Value::Object(data)))
    })
}

pub fn session_info(config: &Config) -> CommandResult {
    with_session(config, "session.info", |adapter, session, meta| {
        let call = sync_read(adapter, session, "session.info", json!({}))?;
        let mut data = body_map(call);
        data.insert("session".into(), session.into());
        data.insert("running".into(), true.into());
        Ok(CommandResult::success(meta, Value::Object(data)))
    })
}

pub fn snapshot_save(config: &Config, name: Option<String>, note: Option<String>) -> CommandResult {
    with_session(config, "snapshot.save", move |adapter, session, meta| {
        let _lock = acquire_writer_lock(config, session, None)?;
        if let Some(name) = name.as_deref() {
            let info = sync_read(adapter, session, "session.info", json!({}))?;
            let exists = info
                .get("snapshots")
                .and_then(Value::as_array)
                .is_some_and(|snapshots| snapshots.iter().any(|snapshot| snapshot["name"] == name));
            if exists {
                return Err(BkError::state(
                        "SNAPSHOT_EXISTS",
                        format!("Snapshot '{name}' already exists in session '{session}'."),
                    )
                    .fix_hint("Choose a new snapshot name; recovery points are not overwritten automatically.")
                    .details(json!({ "session": session, "name": name })));
            }
        }
        let mut params = Map::new();
        insert_some(&mut params, "name", name);
        insert_some(&mut params, "note", note);
        let call = sync_mutation(
            adapter,
            session,
            "snapshot.save",
            Value::Object(params),
            true,
        )?;
        let indexed = crate::scene::index_snapshot(config, session, &call);
        let mut data = body_map(call);
        data.insert("kind".into(), "temporary_snapshot".into());
        data.insert("durable".into(), false.into());
        data.insert("temporary".into(), true.into());
        let mut result = CommandResult::success(meta, Value::Object(data));
        if let Err(err) = indexed {
            result = result.with_warnings(vec![json!({"code":"SNAPSHOT_NOT_INDEXED","message":format!("Snapshot saved but unavailable to compare: {}",err.message)})]);
        }
        Ok(result)
    })
}

pub fn snapshot_diff(config: &Config, name: Option<String>) -> CommandResult {
    with_session(config, "snapshot.diff", move |adapter, session, meta| {
        let mut params = Map::new();
        insert_some(&mut params, "name", name);
        let call = sync_read(adapter, session, "snapshot.diff", Value::Object(params))?;
        Ok(CommandResult::success(meta, Value::Object(body_map(call))))
    })
}

pub fn snapshot_restore(
    config: &Config,
    name: Option<String>,
    steps: Option<i64>,
) -> CommandResult {
    with_session(config, "snapshot.restore", move |adapter, session, meta| {
        if name.is_some() && steps.is_some() {
            return Err(BkError::usage(
                "CONFLICTING_ARGUMENTS",
                "snapshot restore accepts either --name or --steps, not both.",
            ));
        }
        let mut params = Map::new();
        insert_some(&mut params, "name", name);
        insert_some(&mut params, "steps", steps);
        let lock = acquire_writer_lock(config, session, None)?;
        HistoryStore::open(config, session)?.clear_scene_claim(&lock)?;
        let call = sync_mutation(
            adapter,
            session,
            "snapshot.restore",
            Value::Object(params),
            true,
        )?;
        let mut data = body_map(call);
        data.insert("kind".into(), "temporary_snapshot".into());
        Ok(CommandResult::success(meta, Value::Object(data))
            .with_warnings(crate::live::native(config, adapter, session))
            .with_commit(commit_state("committed")))
    })
}

fn preview_paths(body: &Value) -> Vec<Value> {
    let mut paths: Vec<Value> = Vec::new();
    if let Some(array) = body.get("previews").and_then(Value::as_array) {
        for value in array {
            if let Some(path) = value.as_str() {
                let entry = Value::String(path.to_string());
                if !paths.contains(&entry) {
                    paths.push(entry);
                }
            }
        }
    }
    if let Some(path) = body
        .get("post")
        .and_then(|post| post.get("preview"))
        .and_then(|preview| preview.get("path"))
        .and_then(Value::as_str)
    {
        let entry = Value::String(path.to_string());
        if !paths.contains(&entry) {
            paths.push(entry);
        }
    }
    paths
}

fn preview_object(status: &str, paths: Vec<Value>) -> Value {
    let mut obj = Map::new();
    obj.insert("status".into(), status.into());
    if let Some(first) = paths.first().and_then(Value::as_str) {
        obj.insert("path".into(), first.into());
    }
    obj.insert("paths".into(), Value::Array(paths));
    Value::Object(obj)
}

fn preview_success(body: &Value, requested: bool) -> Value {
    let paths = preview_paths(body);
    let post_preview = body
        .get("post")
        .and_then(|post| post.get("preview"))
        .is_some_and(|value| !value.is_null());
    if requested || !paths.is_empty() || post_preview {
        preview_object("succeeded", paths)
    } else {
        preview_not_requested()
    }
}

fn preview_post_error(body: &Value, requested: bool, failed: &str, error: &Value) -> Value {
    let paths = preview_paths(body);
    if failed == "preview" {
        return preview_failed(error, paths);
    }
    let post_preview = body
        .get("post")
        .and_then(|post| post.get("preview"))
        .is_some_and(|value| !value.is_null());
    if requested || post_preview {
        if post_preview || !paths.is_empty() {
            preview_object("succeeded", paths)
        } else {
            json!({ "status": "not_run", "paths": paths })
        }
    } else {
        preview_not_requested()
    }
}

pub(crate) fn script_result(mut reply: Value) -> Result<Value, BkError> {
    if let Some(path) = reply["result_file"].as_str() {
        let file = fs::File::open(path)
            .map_err(|err| io_error(format!("Could not read script result {path}: {err}")))?;
        serde_json::from_reader(std::io::BufReader::new(file))
            .map_err(|err| io_error(format!("Invalid script result {path}: {err}")))
    } else {
        Ok(reply["result"].take())
    }
}

pub fn inspect_scene(adapter: &BaAdapter, session: &str) -> Result<Value, BkError> {
    let mut scene = script_result(sync_read(
        adapter,
        session,
        "script.run",
        json!({"code": include_str!("../../scripts/inspect.js")}),
    )?)?;
    let invalid = || BkError::state("INVALID_INSPECTION", "Missing scene geometry report");
    scene["complete"].as_bool().ok_or_else(invalid)?;
    let parts = scene
        .get_mut("parts")
        .and_then(Value::as_array_mut)
        .ok_or_else(invalid)?;
    for part in parts {
        part["dimensions"] = dimensions(part.get("bounds").ok_or_else(invalid)?)?;
    }
    scene["dimensions"] = dimensions(&scene["bounds"])?;
    Ok(scene)
}

const START_FINGERPRINT_SCRIPT: &str = r#"
// BK_START_FINGERPRINT
const valueOf = (value) => {
  if (Array.isArray(value)) return value.map(valueOf);
  if (value === null || typeof value === "number" || typeof value === "string" || typeof value === "boolean") return value;
  if (typeof value === "object" && typeof value.name === "string") return { name: value.name };
  return String(value);
};
const sortedNames = (collection) => {
  const names = [];
  if (collection === null || collection === undefined) return names;
  for (const item of collection) names.push(item.name);
  names.sort();
  return names;
};
const props = {};
for (const key of C.scene.keys()) props[key] = valueOf(C.scene[key]);
const objects = [];
for (const ob of D.objects) objects.push({ name: ob.name, type: ob.type });
objects.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : a.type < b.type ? -1 : a.type > b.type ? 1 : 0));
return {
  scene_name: C.scene.name,
  frame: C.scene.frame_current,
  subframe: C.scene.frame_subframe,
  unit_system: C.scene.unit_settings.system,
  unit_scale: C.scene.unit_settings.scale_length,
  scene_props: props,
  objects,
  scenes: sortedNames(D.scenes),
  collections: sortedNames(D.collections),
  meshes: sortedNames(D.meshes),
  materials: sortedNames(D.materials),
  cameras: sortedNames(D.cameras),
  lights: sortedNames(D.lights),
  worlds: sortedNames(D.worlds),
  images: sortedNames(D.images),
  curves: sortedNames(D.curves),
  actions: sortedNames(D.actions),
  texts: sortedNames(D.texts),
  node_groups: sortedNames(D.node_groups),
};
"#;

pub(crate) fn start_fingerprint(
    adapter: &BaAdapter,
    session: &str,
    inspection: &Value,
) -> Result<Value, BkError> {
    let info = sync_read(adapter, session, "session.info", json!({"digest": true}))?;
    let filepath = info.get("filepath").cloned().unwrap_or(Value::Null);
    let digest = info.get("digest").cloned().unwrap_or(Value::Null);
    let scene = script_result(sync_read(
        adapter,
        session,
        "script.run",
        json!({"code": START_FINGERPRINT_SCRIPT}),
    )?)?;
    if !scene.is_object() {
        return Err(BkError::state(
            "INVALID_INSPECTION",
            "Scene fingerprint script returned a non-object result",
        ));
    }
    Ok(json!({
        "inspection": inspection,
        "session": {"filepath": filepath, "digest": digest},
        "scene": scene,
    }))
}

fn dimensions(bounds: &Value) -> Result<Value, BkError> {
    if bounds.is_null() {
        return Ok(Value::Null);
    }
    let vector = |key: &str| {
        serde_json::from_value::<[f64; 3]>(bounds[key].clone()).map_err(|_| {
            BkError::state("INVALID_INSPECTION", "Expected three coordinates per bound")
        })
    };
    let min = vector("min")?;
    let max = vector("max")?;
    Ok(json!([0, 1, 2].map(|axis| max[axis] - min[axis])))
}

pub fn inspect(config: &Config) -> CommandResult {
    with_session(config, "inspect", |adapter, session, meta| {
        let _lock = acquire_writer_lock(config, session, None)?;
        let scene = inspect_scene(adapter, session)?;
        Ok(CommandResult::success(meta, scene))
    })
}

pub fn script(config: &Config, command: ScriptCmd) -> CommandResult {
    with_session(config, "script", move |adapter, session, meta| {
        let mut request = Map::new();
        let mut stdin_used = false;
        if command.file == "-" {
            let source = read_stdin_bounded(4 * 1024 * 1024, "script source")?;
            stdin_used = true;
            request.insert("code".into(), source.into());
        } else {
            let path = resolve_existing_path(Path::new(&command.file))?;
            if !path.is_file() {
                return Err(BkError::new(
                    "NOT_FOUND",
                    format!("Script file not found: {}", path.display()),
                    EXIT_NOT_FOUND,
                )
                .fix_hint("Check the script path and retry."));
            }
            request.insert("path".into(), path.display().to_string().into());
        }
        if let Some(spec) = command.params {
            let value = parse_json_object(&spec, "script --params", &mut stdin_used)?;
            request.insert("params".into(), value);
        }
        if let Some(spec) = command.post {
            let value = parse_json_object(&spec, "script --post", &mut stdin_used)?;
            request.insert("post".into(), value);
        }
        if let Some(raw) = command.root {
            let path = resolve_existing_path(Path::new(&raw))?;
            if !path.is_dir() {
                return Err(BkError::new(
                    "NOT_FOUND",
                    format!("Script root is not a directory: {}", path.display()),
                    EXIT_NOT_FOUND,
                ));
            }
            request.insert("root".into(), path.display().to_string().into());
        }
        if let Some(raw) = command.module_paths {
            request.insert(
                "module_paths".into(),
                Value::Array(resolve_module_paths(&raw)?),
            );
        }
        if command.timeout_ms == Some(0) {
            return Err(BkError::usage(
                "INVALID_ARGUMENT",
                "--timeout-ms must be greater than zero.",
            ));
        }
        insert_some(&mut request, "timeout_ms", command.timeout_ms);

        let preview_requested = request
            .get("post")
            .and_then(Value::as_object)
            .is_some_and(|post| post.contains_key("preview"));
        let budget = request
            .get("timeout_ms")
            .and_then(Value::as_u64)
            .unwrap_or(SCRIPT_TIMEOUT_MS);
        let lock = acquire_writer_lock(config, session, None)?;
        HistoryStore::open(config, session)?.clear_scene_claim(&lock)?;
        let result = adapter.call(
            session,
            "script.run",
            Value::Object(request),
            true,
            budget.saturating_add(30_000),
        );
        let reply = match result {
            Ok(reply) => reply,
            Err(CallError::Upstream { error, .. }) => {
                return Err(map_script_upstream(&error, session, preview_requested));
            }
            Err(other) => {
                let mut mapped = map_call_error(other, session, true, "script.run");
                mapped.preview = Some(preview_flag(preview_requested, "unknown"));
                return Err(mapped);
            }
        };
        reject_queued(&reply, "script.run")?;
        let mut warnings = crate::live::native(config, adapter, session);
        let mut data = body_map(reply);
        if data
            .get("result_file")
            .is_some_and(|value| !value.is_null())
        {
            data.insert("spilled".into(), true.into());
            data.insert("result".into(), Value::Null);
        }
        let body = Value::Object(data);
        if let Some(post_error) = body
            .get("post")
            .and_then(|post| post.get("error"))
            .filter(|error| !error.is_null())
            .cloned()
        {
            let failed = post_error["failed"].as_str().unwrap_or("post");
            let preview = preview_post_error(&body, preview_requested, failed, &post_error);
            let mut err = BkError::new(
                "POST_ERROR",
                post_error["message"]
                    .as_str()
                    .unwrap_or("A post step failed after the script edit was committed."),
                EXIT_PARTIAL,
            )
            .fix_hint("The script edit is committed. Retry only the failed post step without rerunning the edit.")
            .details(json!({
                "failed": failed,
                "post_error": post_error,
                "retry_only_failed_step": true,
            }));
            err.commit = Some(commit_state("committed"));
            err.preview = Some(preview);
            err.data = body;
            err.warnings = warnings;
            return Err(err);
        }
        if body["truncated"].as_bool() == Some(true) {
            warnings.push(json!({
                "code": "TRUNCATED",
                "message": "Baku truncated script logs/output; return less data or inspect result_file."
            }));
        }
        let preview = preview_success(&body, preview_requested);
        Ok(CommandResult::success(meta, body)
            .with_commit(commit_state("committed"))
            .with_preview(preview)
            .with_warnings(warnings))
    })
}

fn wait_job(
    adapter: &BaAdapter,
    session: &str,
    job_id: &str,
    timeout_ms: Option<u64>,
) -> Result<Value, BkError> {
    let mut params = Map::new();
    params.insert("job_id".into(), job_id.into());
    insert_some(&mut params, "timeout_ms", timeout_ms);
    let adapter_timeout = match timeout_ms {
        Some(timeout_ms) => timeout_ms.saturating_add(30_000).min(86_430_000),
        None => WAIT_TIMEOUT_MS,
    };
    match adapter.call(
        session,
        "job.wait",
        Value::Object(params),
        true,
        adapter_timeout,
    ) {
        Ok(body) => Ok(body),
        Err(CallError::Timeout { timeout_ms, .. }) => {
            let mut err = BkError::new(
                "WAIT_TIMEOUT",
                format!(
                    "Waiting for job '{job_id}' was interrupted after {timeout_ms} ms; its state is unknown and not proven terminal."
                ),
                EXIT_UNCERTAIN,
            )
            .fix_hint(format!(
                "Run `bk --session {session} job status {job_id}` or wait again; a timeout does not establish terminal state."
            ))
            .details(json!({
                "job_id": job_id,
                "session": session,
                "timeout_ms": timeout_ms,
                "timed_out": true,
            }));
            err.retryable = true;
            err.job_id = Some(job_id.to_string());
            err.data = json!({
                "job_id": job_id,
                "state": "unknown",
                "terminal": false,
                "timed_out": true,
            });
            Err(err)
        }
        Err(other) => {
            let mut mapped = map_call_error(other, session, false, "job.wait");
            mapped.job_id = Some(job_id.to_string());
            Err(mapped)
        }
    }
}

fn job_record_error(
    record: &Map<String, Value>,
    session: &str,
    job_id: &str,
    preview: Option<Value>,
) -> BkError {
    let state = record
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let job_error = record
        .get("error")
        .filter(|error| !error.is_null())
        .cloned()
        .unwrap_or_else(|| {
            json!({
                "code": if state == "cancelled" { "JOB_CANCELLED" } else { "JOB_FAILED" },
                "message": format!("Job '{job_id}' ended with state '{state}'."),
                "retryable": false,
            })
        });
    let mut err = map_upstream_error(&job_error, Some(session));
    err.commit = Some(commit_none());
    err.job_id = Some(job_id.to_string());
    err.data = Value::Object(record.clone());
    err.preview = Some(preview.unwrap_or_else(preview_not_requested));
    err
}

pub fn render(config: &Config, command: RenderCmd) -> CommandResult {
    with_session(config, "render", move |adapter, session, meta| {
        let mut params = Map::new();
        let mut requested_path = None;
        if let Some(raw) = command.path.as_deref() {
            let path = resolve_output_path(config, Path::new(raw))?;
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|err| {
                        io_error(format!(
                            "Could not create render output directory {}: {err}",
                            parent.display()
                        ))
                    })?;
                }
            }
            requested_path = Some(path.display().to_string());
            params.insert("path".into(), path.display().to_string().into());
        }
        insert_some(&mut params, "width", command.width);
        insert_some(&mut params, "height", command.height);
        insert_some(&mut params, "samples", command.samples);
        insert_some(&mut params, "frame", command.frame);
        let engine = command
            .engine
            .clone()
            .unwrap_or_else(|| "CYCLES".to_string());
        params.insert("engine".into(), engine.clone().into());
        let device = command.device.clone().unwrap_or_else(|| {
            if engine == "CYCLES" {
                "CPU".to_string()
            } else {
                "AUTO".to_string()
            }
        });
        params.insert("device".into(), device.clone().into());
        params.insert("attach".into(), "none".into());
        params.insert("background".into(), true.into());

        let submission = {
            let _lock = acquire_writer_lock(config, session, None)?;
            if !config.force_no_start {
                let temp = tempfile::tempdir().map_err(|e| io_error(e.to_string()))?;
                let blend = temp.path().join("render_scene.blend");
                crate::scene::save_copy(adapter, session, &blend)?;
                let decision =
                    crate::scene::run_sim_gate_on_blend(adapter, &blend, "render", &device, false)?;
                if !decision.allowed {
                    return Err(crate::scene::sim_gate_error(&decision));
                }
            }
            ba_call(
                adapter,
                session,
                "render.frame",
                Value::Object(params),
                true,
                CALL_TIMEOUT_MS,
                true,
            )?
        };
        let mut submit_data = body_map(submission);
        let job_id = submit_data
            .get("job_id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| {
                BkError::new(
                    "UPSTREAM_PROTOCOL_ERROR",
                    "Baku accepted render.frame without returning a job_id.",
                    EXIT_ERROR,
                )
            })?;
        if command.background {
            submit_data.insert("session".into(), session.into());
            submit_data.insert("job_id".into(), job_id.clone().into());
            return Ok(CommandResult::success(
                meta.with_job_id(job_id),
                Value::Object(submit_data),
            )
            .with_preview(preview_pending(requested_path.as_deref())));
        }

        let body = match wait_job(adapter, session, &job_id, command.timeout_ms) {
            Ok(value) => value,
            Err(mut err) => {
                err.preview = Some(preview_pending(requested_path.as_deref()));
                if err.job_id.is_none() {
                    err.job_id = Some(job_id);
                }
                return Err(err);
            }
        };
        let mut record = body_map(body);
        let state = record
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let terminal = terminal_state(&state);
        let timed_out = record
            .get("timed_out")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        if state == "succeeded" {
            let result = record.remove("result").unwrap_or(Value::Null);
            let mut data = body_map(result);
            data.insert("job_id".into(), job_id.clone().into());
            data.insert("session".into(), session.into());
            data.insert("state".into(), "succeeded".into());
            data.insert("terminal".into(), true.into());
            data.insert("timed_out".into(), false.into());
            if let Some(path) = data.get("path").and_then(Value::as_str).map(str::to_string) {
                let absolute = resolve_output_path(config, Path::new(&path))?;
                data.insert("path".into(), absolute.display().to_string().into());
            }
            let path = data
                .get("path")
                .and_then(Value::as_str)
                .or(requested_path.as_deref());
            let preview = preview_succeeded(
                path,
                data.get("width").and_then(Value::as_u64),
                data.get("height").and_then(Value::as_u64),
                data.get("bytes").and_then(Value::as_u64),
            );
            return Ok(
                CommandResult::success(meta.with_job_id(job_id), Value::Object(data))
                    .with_preview(preview),
            );
        }

        record.insert("job_id".into(), job_id.clone().into());
        record.insert("session".into(), session.into());
        record.insert("terminal".into(), terminal.into());
        record.insert("timed_out".into(), timed_out.into());
        if !terminal {
            return Ok(
                CommandResult::success(meta.with_job_id(job_id), Value::Object(record))
                    .with_preview(preview_pending(requested_path.as_deref())),
            );
        }
        let preview = preview_failed(
            record.get("error").unwrap_or(&Value::Null),
            requested_path
                .as_deref()
                .map(|path| vec![Value::String(path.to_string())])
                .unwrap_or_default(),
        );
        Err(job_record_error(&record, session, &job_id, Some(preview)))
    })
}

pub fn job_status(config: &Config, job_id: String) -> CommandResult {
    with_session(config, "job.status", move |adapter, session, meta| {
        let body = ba_call(
            adapter,
            session,
            "job.status",
            json!({ "job_id": job_id }),
            true,
            30_000,
            false,
        )?;
        let mut data = body_map(body);
        let state = data
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let terminal = terminal_state(&state);
        data.insert("job_id".into(), job_id.clone().into());
        data.insert("terminal".into(), terminal.into());
        data.insert("success".into(), (state == "succeeded").into());
        Ok(CommandResult::success(
            meta.with_job_id(job_id),
            Value::Object(data),
        ))
    })
}

pub fn job_wait(config: &Config, job_id: String, timeout_ms: Option<u64>) -> CommandResult {
    with_session(config, "job.wait", move |adapter, session, meta| {
        let body = wait_job(adapter, session, &job_id, timeout_ms)?;
        let mut data = body_map(body);
        let state = data
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let terminal = terminal_state(&state);
        let timed_out = data
            .get("timed_out")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        data.insert("job_id".into(), job_id.clone().into());
        data.insert("terminal".into(), terminal.into());
        data.insert("timed_out".into(), timed_out.into());
        data.insert("success".into(), (state == "succeeded").into());
        if terminal && state != "succeeded" {
            return Err(job_record_error(&data, session, &job_id, None));
        }
        Ok(CommandResult::success(
            meta.with_job_id(job_id),
            Value::Object(data),
        ))
    })
}

pub fn job_cancel(config: &Config, job_id: String) -> CommandResult {
    with_session(config, "job.cancel", move |adapter, session, meta| {
        let reply = match adapter.call(
            session,
            "job.cancel",
            json!({ "job_id": job_id }),
            true,
            30_000,
        ) {
            Ok(reply) => reply,
            Err(CallError::Timeout { timeout_ms, .. }) => {
                let mut err = BkError::uncertain(
                    "CANCEL_TIMEOUT_UNCERTAIN",
                    format!(
                        "Cancellation for job '{job_id}' was not acknowledged within {timeout_ms} ms; the job may still be queued or running."
                    ),
                )
                .fix_hint(format!(
                    "Check `bk --session {session} job status {job_id}` before retrying; no terminal state is established."
                ))
                .details(json!({
                    "job_id": job_id,
                    "session": session,
                    "timeout_ms": timeout_ms,
                    "timed_out": true,
                }));
                err.job_id = Some(job_id.clone());
                err.data = json!({
                    "job_id": job_id,
                    "state": "unknown",
                    "terminal": false,
                    "cancel_acknowledged": false,
                    "timed_out": true,
                });
                err.commit = Some(commit_none());
                return Err(err);
            }
            Err(other) => {
                let mut mapped = map_call_error(other, session, true, "job.cancel");
                mapped.commit = Some(commit_none());
                mapped.job_id = Some(job_id);
                return Err(mapped);
            }
        };
        let mut data = body_map(reply);
        let state = data
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let acknowledged = data
            .get("cancelled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let terminal = terminal_state(state);
        data.insert("job_id".into(), job_id.clone().into());
        data.insert("terminal".into(), terminal.into());
        data.insert("acknowledged".into(), acknowledged.into());
        Ok(CommandResult::success(
            meta.with_job_id(job_id),
            Value::Object(data),
        ))
    })
}

fn nearest_existing(path: &Path) -> PathBuf {
    let mut current = path.to_path_buf();
    while !current.exists() {
        match current.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => current = parent.to_path_buf(),
            _ => break,
        }
    }
    current
}

fn writable_candidate(path: &Path) -> bool {
    fs::metadata(nearest_existing(path))
        .map(|meta| meta.is_dir() && !meta.permissions().readonly())
        .unwrap_or(false)
}

fn disk_report(path: &Path) -> Option<Value> {
    let df = find_in_path("df").or_else(|| {
        ["/bin/df", "/usr/bin/df"]
            .into_iter()
            .map(PathBuf::from)
            .find(|candidate| candidate.is_file())
    })?;
    let target = nearest_existing(path);
    let args = vec![
        std::ffi::OsString::from("-Pk"),
        target.as_os_str().to_owned(),
    ];
    let output = run_process(&df, &args, &[], None, 3_000, 256 * 1024).ok()?;
    if !output.success || output.stdout_overflow || !output.pipes_complete {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let fields: Vec<&str> = text.lines().nth(1)?.split_whitespace().collect();
    if fields.len() < 6 {
        return None;
    }
    let blocks: u64 = fields[1].parse().ok()?;
    let used: u64 = fields[2].parse().ok()?;
    let available: u64 = fields[3].parse().ok()?;
    let used_percent = fields[4]
        .trim_end_matches('%')
        .parse::<f64>()
        .ok()
        .or_else(|| {
            let total = blocks.saturating_add(available);
            (total > 0).then_some((used as f64) * 100.0 / (total as f64))
        });
    Some(json!({
        "path": target.display().to_string(),
        "filesystem": fields[0],
        "total_bytes": blocks.saturating_mul(1024),
        "used_bytes": used.saturating_mul(1024),
        "available_bytes": available.saturating_mul(1024),
        "used_percent": used_percent,
        "mounted_on": fields[5..].join(" "),
    }))
}

fn detect_gpus() -> Vec<Value> {
    let mut gpus = Vec::new();
    if let Some(smi) = find_in_path("nvidia-smi") {
        if let Ok(output) = run_process(
            &smi,
            &[std::ffi::OsString::from("-L")],
            &[],
            None,
            2_000,
            256 * 1024,
        ) {
            if output.success && output.pipes_complete && !output.stdout_overflow {
                for line in String::from_utf8_lossy(&output.stdout).lines() {
                    if !line.trim().is_empty() {
                        gpus.push(json!({ "kind": "nvidia", "name": line.trim() }));
                    }
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if gpus.is_empty() && Path::new("/dev/nvidia0").exists() {
            gpus.push(json!({ "kind": "nvidia", "name": "NVIDIA GPU (/dev/nvidia0)" }));
        }
        if let Ok(entries) = fs::read_dir("/dev/dri") {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with("card") || name.starts_with("renderD") {
                    gpus.push(json!({
                        "kind": "dri",
                        "name": name,
                        "path": entry.path().display().to_string(),
                    }));
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    if std::env::consts::ARCH == "aarch64" {
        gpus.push(json!({ "kind": "metal", "name": "Apple Silicon GPU" }));
    }
    gpus
}

fn parse_version(raw: &str) -> Value {
    let mut tokens = raw.split_whitespace();
    let _program = tokens.next();
    let found = tokens
        .next()
        .unwrap_or("")
        .trim_start_matches('v')
        .to_string();
    let commit = tokens
        .next()
        .map(|token| token.trim_matches(|ch| ch == '(' || ch == ')').to_string());
    let date = tokens
        .next()
        .map(|token| token.trim_matches(|ch| ch == '(' || ch == ')').to_string());
    json!({
        "raw": raw.trim(),
        "verified": !found.is_empty(),
        "found": if found.is_empty() { Value::Null } else { Value::String(found.clone()) },
        "expected": EXPECTED_BA_VERSION,
        "matches": found == EXPECTED_BA_VERSION,
        "commit": commit,
        "date": date,
    })
}

pub fn doctor(config: &Config) -> CommandResult {
    let meta = Meta::new("doctor", None);
    let location = locate_ba();
    let mut warnings = Vec::new();
    let mut missing = Vec::new();
    let cpu = json!({
        "available": true,
        "arch": std::env::consts::ARCH,
        "logical_cores": std::thread::available_parallelism().map(|value| value.get()).unwrap_or(0),
    });
    let gpus = detect_gpus();
    let baku_gpu_env = std::env::var("BAKU_GPU").ok();
    let executable_found = location.path.is_some();
    let mut version = json!({
        "expected": EXPECTED_BA_VERSION,
        "verified": false,
        "matches": false,
        "found": null,
        "raw": null,
        "commit": null,
        "date": null,
    });
    let mut verified = false;
    let mut version_failed = None;

    if let Some(path) = location.path.clone() {
        let adapter = BaAdapter::new(path, config.runtime_dir.clone());
        match adapter.version() {
            Ok(raw) => {
                let parsed = parse_version(&raw);
                let matches = parsed["matches"].as_bool().unwrap_or(false);
                if matches {
                    verified = true;
                } else {
                    let found = parsed["found"].as_str().unwrap_or("unknown").to_string();
                    warnings.push(json!({
                        "code": "BA_VERSION_MISMATCH",
                        "message": format!("Baku version {found} differs from pinned {EXPECTED_BA_VERSION}."),
                    }));
                    missing.push(json!({
                        "name": "pinned_baku_version",
                        "reason": format!("found {found}, expected {EXPECTED_BA_VERSION}"),
                    }));
                }
                version = parsed;
            }
            Err(err) => {
                version_failed = Some(err.clone());
                version = json!({
                    "expected": EXPECTED_BA_VERSION,
                    "verified": false,
                    "matches": false,
                    "found": null,
                    "raw": null,
                    "commit": null,
                    "date": null,
                    "error": err,
                });
                missing.push(json!({
                    "name": "baku_version",
                    "reason": "ba --version failed",
                }));
            }
        }
    }

    let (capabilities, gpu_available, gpu_reason) = if verified {
        let disabled = baku_gpu_env.as_deref() == Some("0");
        let available = !disabled && !gpus.is_empty();
        let reason = if available {
            None
        } else if disabled {
            Some("disabled by BAKU_GPU=0".to_string())
        } else {
            Some("no usable GPU device detected (CPU Cycles only)".to_string())
        };
        if !available {
            let why = reason.clone().unwrap();
            missing.push(json!({ "name": "gpu_rendering", "reason": why }));
            missing.push(json!({
                "name": "eevee",
                "reason": "EEVEE requires a usable GPU backend",
            }));
            missing.push(json!({
                "name": "workbench",
                "reason": "Workbench requires a usable GPU backend",
            }));
        }
        (
            json!({
                "status": "verified",
                "cpu_cycles": true,
                "gpu_rendering": available,
                "eevee": available,
                "workbench": available,
            }),
            Value::from(available),
            reason.map(Value::String).unwrap_or(Value::Null),
        )
    } else {
        let reason = if version_failed.is_some() {
            "Baku version could not be verified"
        } else {
            "pinned Baku version was not verified"
        };
        (
            json!({
                "status": "unverified",
                "cpu_cycles": null,
                "gpu_rendering": null,
                "eevee": null,
                "workbench": null,
            }),
            Value::Null,
            Value::String(reason.to_string()),
        )
    };
    if !executable_found {
        missing.push(json!({
            "name": "baku_executable",
            "reason": "ba was not found via BK_BA or PATH",
        }));
    }
    let runtime_writable = writable_candidate(&config.runtime_dir);
    if !runtime_writable {
        missing.push(json!({
            "name": "writable_runtime",
            "reason": format!("{} is not writable", config.runtime_dir.display()),
        }));
    }
    let socket_bytes = config.runtime_dir.as_os_str().len() + "/s/0000000000000000.sock".len();
    if cfg!(unix) && socket_bytes > 100 {
        missing.push(json!({
            "name": "session_socket",
            "reason": format!("Baku 0.7.5 needs a socket path of at most 100 bytes; this path needs {socket_bytes}. {}", super::protocol::SHORT_HOME_HINT),
        }));
    }
    let disk = disk_report(&config.runtime_dir);
    if disk.is_none() {
        warnings.push(json!({
            "code": "DISK_UNAVAILABLE",
            "message": "Could not measure disk space with df.",
        }));
    }
    let report = json!({
        "home": config.home,
        "runtime_dir": config.runtime_dir,
        "expected_ba_version": EXPECTED_BA_VERSION,
        "executable": {
            "found": executable_found,
            "path": location.path,
            "source": location.source,
            "requested": location.requested,
        },
        "version": version,
        "release_gate": {
            "required": EXPECTED_BA_VERSION,
            "satisfied": verified,
        },
        "capabilities": capabilities,
        "devices": {
            "cpu": cpu,
            "gpus": gpus,
            "gpu": { "available": gpu_available, "reason": gpu_reason },
        },
        "disk": disk,
        "runtime_writable": runtime_writable,
        "missing_capabilities": missing,
    });

    if !executable_found {
        let mut err = BkError::new(
            "BA_NOT_FOUND",
            "Baku executable not found; doctor cannot inspect runtime capabilities.",
            EXIT_NOT_FOUND,
        )
        .fix_hint("Install Baku v0.7.5 or set BK_BA to the absolute path of its ba executable.")
        .details(json!({ "source": location.source, "requested": location.requested }));
        err.data = report;
        err.warnings = warnings;
        return CommandResult::failure(meta, err);
    }
    if let Some(reason) = version_failed {
        let mut err = BkError::new(
            "BA_VERSION_FAILED",
            format!("Could not run `ba --version`: {reason}"),
            EXIT_ERROR,
        )
        .fix_hint("Check BK_BA and that Baku's binaries and libraries are intact.");
        err.data = report;
        err.warnings = warnings;
        return CommandResult::failure(meta, err);
    }
    CommandResult::success(meta, report).with_warnings(warnings)
}
