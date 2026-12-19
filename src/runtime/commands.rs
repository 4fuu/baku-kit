use serde_json::{json, Map, Value};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use super::adapter::{run_process, BaAdapter, BaRequest, CallError, CallSuccess};
use super::protocol::{
    commit_none, commit_state, map_upstream_error, preview_failed, preview_not_requested,
    preview_pending, preview_succeeded, stderr_warning, terminal_state, BkError, CommandResult,
    Meta, EXIT_ERROR, EXIT_NOT_FOUND, EXIT_PARTIAL, EXIT_UNCERTAIN,
};
use super::{
    absolute_path, acquire_writer_lock, find_in_path, locate_ba, parse_json_object_arg,
    read_persisted_session, read_stdin_bounded, resolve_session, validate_session_name,
    write_persisted_session, Config, EXPECTED_BA_VERSION,
};

const SCRIPT_DEFAULT_TIMEOUT_MS: u64 = 600_000;
const DEFAULT_CALL_TIMEOUT_MS: u64 = 120_000;
const DEFAULT_WAIT_TIMEOUT_MS: u64 = 660_000;
const MAX_RESULT_READ_BYTES: u64 = 16 * 1024 * 1024;

fn body_object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => {
            let mut map = Map::new();
            map.insert("result".to_string(), other);
            map
        }
    }
}

fn warnings_from_stderr(stderr: &str) -> Vec<Value> {
    stderr_warning(stderr).into_iter().collect()
}

fn call_ba(
    adapter: &BaAdapter,
    session: &str,
    command: &str,
    params: Value,
    no_start: bool,
    timeout_ms: u64,
    mutation: bool,
) -> Result<CallSuccess, BkError> {
    adapter
        .call(BaRequest {
            session: session.to_string(),
            command: command.to_string(),
            params,
            no_start,
            timeout_ms,
        })
        .map_err(|err| map_call_error(err, session, mutation, command))
}

fn map_call_error(err: CallError, session: &str, mutation: bool, command: &str) -> BkError {
    match err {
        CallError::Spawn(message) => {
            let mut error = BkError::new(
                "BA_EXEC_ERROR",
                format!("Could not execute ba for '{command}': {message}"),
                EXIT_ERROR,
            );
            error.fix_hint =
                Some("Check BK_BA and that Baku's binaries and libraries are intact.".to_string());
            error
        }
        CallError::Upstream {
            error, exit_code, ..
        } => {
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
                .with_details(details)
                .with_commit(commit_state("uncertain"))
            } else {
                let mut error = BkError::new(
                    "ADAPTER_TIMEOUT",
                    format!("Command '{command}' did not finish within {timeout_ms} ms."),
                    EXIT_UNCERTAIN,
                );
                error.fix_hint =
                    Some("Retry the read-only operation or raise BK_BA_TIMEOUT_MS.".to_string());
                error.details = Some(details);
                error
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
                .with_details(details)
                .with_commit(commit_state("uncertain"))
            } else {
                let mut error = BkError::new(
                    "OUTPUT_LIMIT",
                    format!("ba {stream} for '{command}' exceeded {limit} bytes."),
                    EXIT_ERROR,
                );
                error.fix_hint = Some(
                    "Raise BK_BA_MAX_OUTPUT_BYTES or return less data from the command."
                        .to_string(),
                );
                error.details = Some(details);
                error
            }
        }
        CallError::Protocol {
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
                        "Could not read Baku's reply for '{command}' ({message}); the write outcome is uncertain."
                    ),
                )
                .with_details(details)
                .with_commit(commit_state("uncertain"))
            } else {
                let mut error = BkError::new(
                    "UPSTREAM_PROTOCOL_ERROR",
                    format!("Could not read Baku's reply for '{command}': {message}"),
                    EXIT_ERROR,
                );
                error.details = Some(details);
                error
            }
        }
        CallError::ExitWithoutJson {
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
                        "ba exited with code {exit_code} without a JSON result for '{command}'; the write outcome is uncertain."
                    ),
                )
                .with_details(details)
                .with_commit(commit_state("uncertain"))
            } else {
                let mut error = BkError::new(
                    "UPSTREAM_FAILURE",
                    format!("ba exited with code {exit_code} without a JSON result."),
                    EXIT_ERROR,
                );
                error.details = Some(details);
                error
            }
        }
    }
}

fn with_session<F>(config: &Config, command: &str, f: F) -> CommandResult
where
    F: FnOnce(&BaAdapter, &str, Meta) -> Result<CommandResult, BkError>,
{
    let fallback_meta = Meta::new(command, config.session_override.clone());
    let choice = match resolve_session(config) {
        Ok(choice) => choice,
        Err(err) => return CommandResult::failure(fallback_meta, err),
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
    let success = match adapter.list_sessions() {
        Ok(success) => success,
        Err(err) => {
            return CommandResult::failure(
                meta,
                map_call_error(err, &choice.name, false, "session.list"),
            );
        }
    };
    let mut body = body_object(success.body);
    let entries = body
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let selected_running = entries.iter().any(|entry| {
        entry.get("session").and_then(Value::as_str) == Some(choice.name.as_str())
            && entry.get("state").and_then(Value::as_str) == Some("running")
    });
    body.insert("selected".to_string(), Value::String(choice.name.clone()));
    body.insert(
        "selected_source".to_string(),
        Value::String(choice.source.to_string()),
    );
    body.insert(
        "selected_running".to_string(),
        Value::Bool(selected_running),
    );
    body.insert(
        "home".to_string(),
        Value::String(config.home.display().to_string()),
    );
    body.insert(
        "runtime_dir".to_string(),
        Value::String(config.runtime_dir.display().to_string()),
    );
    CommandResult::success(meta, Value::Object(body))
        .with_warnings(warnings_from_stderr(&success.stderr))
}

pub fn session_use(config: &Config, name: Option<String>) -> CommandResult {
    let command = "session.use";
    match name {
        None => {
            let selection = match resolve_session(config) {
                Ok(selection) => selection,
                Err(err) => {
                    return CommandResult::failure(
                        Meta::new(command, config.session_override.clone()),
                        err,
                    );
                }
            };
            let meta = Meta::new(command, Some(selection.name.clone()));
            let data = json!({
                "session": selection.name,
                "source": selection.source,
                "persisted": selection.source == "persisted",
                "home": config.home,
                "session_file": config.session_file,
                "started": false,
            });
            CommandResult::success(meta, data)
        }
        Some(name) => {
            let previous = read_persisted_session(config).ok().flatten();
            if let Err(err) = validate_session_name(&name) {
                return CommandResult::failure(Meta::new(command, Some(name)), err);
            }
            let meta = Meta::new(command, Some(name.clone()));
            match write_persisted_session(config, &name) {
                Ok(path) => {
                    let data = json!({
                        "session": name,
                        "previous": previous,
                        "source": "persisted",
                        "persisted": true,
                        "path": path,
                        "home": config.home,
                        "started": false,
                    });
                    CommandResult::success(meta, data)
                }
                Err(err) => CommandResult::failure(meta, err),
            }
        }
    }
}

pub fn session_reset(config: &Config, mut params: Map<String, Value>) -> CommandResult {
    with_session(config, "session.reset", move |adapter, session, meta| {
        params.remove("session");
        let _lock = acquire_writer_lock(config, session, None)?;
        let success = call_ba(
            adapter,
            session,
            "session.reset",
            Value::Object(params),
            config.force_no_start,
            DEFAULT_CALL_TIMEOUT_MS,
            true,
        )?;
        let data = Value::Object(body_object(success.body));
        Ok(CommandResult::success(meta, data)
            .with_commit(commit_state("committed"))
            .with_warnings(warnings_from_stderr(&success.stderr)))
    })
}

pub fn session_open(
    config: &Config,
    path_arg: Option<String>,
    mut params: Map<String, Value>,
    run_scripts: bool,
) -> CommandResult {
    with_session(config, "session.open", move |adapter, session, meta| {
        let raw_path = path_arg
            .or_else(|| {
                params
                    .get("path")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .ok_or_else(|| {
                BkError::usage(
                    "MISSING_ARGUMENT",
                    "session open requires a .blend file path.",
                )
                .with_fix_hint("Run `bk --session NAME session open PATH`.")
            })?;
        let path = absolute_path(Path::new(&raw_path))?;
        if !path.is_file() {
            let mut err = BkError::not_found(format!("Blend file not found: {}", path.display()));
            err.fix_hint = Some(
                "Check the path; session open requires an existing .blend file and never creates a scene on a missing path."
                    .to_string(),
            );
            err.details = Some(json!({ "path": path }));
            return Err(err);
        }
        params.insert(
            "path".to_string(),
            Value::String(path.display().to_string()),
        );
        if run_scripts {
            params.insert("run_scripts".to_string(), Value::Bool(true));
        }
        let _lock = acquire_writer_lock(config, session, None)?;
        let success = call_ba(
            adapter,
            session,
            "session.open",
            Value::Object(params),
            config.force_no_start,
            DEFAULT_CALL_TIMEOUT_MS,
            true,
        )?;
        let mut data = body_object(success.body);
        data.insert(
            "path".to_string(),
            Value::String(path.display().to_string()),
        );
        Ok(CommandResult::success(meta, Value::Object(data))
            .with_commit(commit_state("committed"))
            .with_warnings(warnings_from_stderr(&success.stderr)))
    })
}

pub fn session_save(
    config: &Config,
    path_arg: Option<String>,
    mut params: Map<String, Value>,
    compress: bool,
    copy: bool,
) -> CommandResult {
    with_session(config, "session.save", move |adapter, session, meta| {
        let _lock = acquire_writer_lock(config, session, None)?;
        let path = if let Some(raw) = path_arg.or_else(|| {
            params
                .get("path")
                .and_then(Value::as_str)
                .map(str::to_string)
        }) {
            absolute_path(Path::new(&raw))?
        } else {
            let info = call_ba(
                adapter,
                session,
                "session.info",
                json!({}),
                true,
                DEFAULT_CALL_TIMEOUT_MS,
                false,
            )?;
            let filepath = info
                .body
                .get("filepath")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !filepath.is_empty() {
                absolute_path(Path::new(filepath))?
            } else {
                config.scenes_dir.join(format!("{session}.blend"))
            }
        };
        params.insert(
            "path".to_string(),
            Value::String(path.display().to_string()),
        );
        if compress {
            params.insert("compress".to_string(), Value::Bool(true));
        }
        if copy {
            params.insert("copy".to_string(), Value::Bool(true));
        }
        let success = call_ba(
            adapter,
            session,
            "session.save",
            Value::Object(params),
            true,
            DEFAULT_CALL_TIMEOUT_MS,
            true,
        )?;
        let mut data = body_object(success.body);
        data.insert(
            "path".to_string(),
            Value::String(path.display().to_string()),
        );
        data.insert(
            "kind".to_string(),
            Value::String("durable_blend".to_string()),
        );
        data.insert("durable".to_string(), Value::Bool(true));
        data.insert("temporary".to_string(), Value::Bool(false));
        Ok(CommandResult::success(meta, Value::Object(data))
            .with_warnings(warnings_from_stderr(&success.stderr)))
    })
}

pub fn session_close(config: &Config) -> CommandResult {
    with_session(config, "session.close", |adapter, session, meta| {
        let _lock = acquire_writer_lock(config, session, None)?;
        let success = call_ba(
            adapter,
            session,
            "session.shutdown",
            json!({}),
            true,
            DEFAULT_CALL_TIMEOUT_MS,
            true,
        )?;
        let mut data = body_object(success.body);
        data.insert("closed".to_string(), Value::Bool(true));
        Ok(CommandResult::success(meta, Value::Object(data))
            .with_warnings(warnings_from_stderr(&success.stderr)))
    })
}

pub fn session_info(
    config: &Config,
    mut params: Map<String, Value>,
    digest: bool,
    producer: bool,
) -> CommandResult {
    with_session(config, "session.info", move |adapter, session, meta| {
        params.remove("session");
        if digest {
            params.insert("digest".to_string(), Value::Bool(true));
        }
        if producer {
            params.insert("producer".to_string(), Value::Bool(true));
        }
        let success = call_ba(
            adapter,
            session,
            "session.info",
            Value::Object(params),
            true,
            DEFAULT_CALL_TIMEOUT_MS,
            false,
        )?;
        let mut data = body_object(success.body);
        data.insert("session".to_string(), Value::String(session.to_string()));
        data.insert("running".to_string(), Value::Bool(true));
        Ok(CommandResult::success(meta, Value::Object(data))
            .with_warnings(warnings_from_stderr(&success.stderr)))
    })
}

pub fn snapshot_save(
    config: &Config,
    mut params: Map<String, Value>,
    name: Option<String>,
    note: Option<String>,
) -> CommandResult {
    with_session(config, "snapshot.save", move |adapter, session, meta| {
        params.remove("session");
        if let Some(name) = name {
            params.insert("name".to_string(), Value::String(name));
        }
        if let Some(note) = note {
            params.insert("note".to_string(), Value::String(note));
        }
        let _lock = acquire_writer_lock(config, session, None)?;
        let success = call_ba(
            adapter,
            session,
            "snapshot.save",
            Value::Object(params),
            true,
            DEFAULT_CALL_TIMEOUT_MS,
            true,
        )?;
        let mut data = body_object(success.body);
        data.insert(
            "kind".to_string(),
            Value::String("temporary_snapshot".to_string()),
        );
        data.insert("durable".to_string(), Value::Bool(false));
        data.insert("temporary".to_string(), Value::Bool(true));
        Ok(CommandResult::success(meta, Value::Object(data))
            .with_warnings(warnings_from_stderr(&success.stderr)))
    })
}

pub fn snapshot_diff(
    config: &Config,
    mut params: Map<String, Value>,
    name: Option<String>,
) -> CommandResult {
    with_session(config, "snapshot.diff", move |adapter, session, meta| {
        params.remove("session");
        if let Some(name) = name {
            params.insert("name".to_string(), Value::String(name));
        }
        let success = call_ba(
            adapter,
            session,
            "snapshot.diff",
            Value::Object(params),
            true,
            DEFAULT_CALL_TIMEOUT_MS,
            false,
        )?;
        let data = Value::Object(body_object(success.body));
        Ok(CommandResult::success(meta, data).with_warnings(warnings_from_stderr(&success.stderr)))
    })
}

pub fn snapshot_restore(
    config: &Config,
    mut params: Map<String, Value>,
    name: Option<String>,
    steps: Option<i64>,
) -> CommandResult {
    with_session(config, "snapshot.restore", move |adapter, session, meta| {
        params.remove("session");
        if name.is_some() && steps.is_some() {
            return Err(BkError::usage(
                "CONFLICTING_ARGUMENTS",
                "snapshot restore accepts either --name or --steps, not both.",
            ));
        }
        if let Some(name) = name {
            params.insert("name".to_string(), Value::String(name));
        }
        if let Some(steps) = steps {
            params.insert("steps".to_string(), json!(steps));
        }
        let _lock = acquire_writer_lock(config, session, None)?;
        let success = call_ba(
            adapter,
            session,
            "snapshot.restore",
            Value::Object(params),
            true,
            DEFAULT_CALL_TIMEOUT_MS,
            true,
        )?;
        let mut data = body_object(success.body);
        data.insert(
            "kind".to_string(),
            Value::String("temporary_snapshot".to_string()),
        );
        Ok(CommandResult::success(meta, Value::Object(data))
            .with_commit(commit_state("committed"))
            .with_warnings(warnings_from_stderr(&success.stderr)))
    })
}

pub struct ScriptOptions {
    pub file: Option<String>,
    pub params: Option<String>,
    pub post: Option<String>,
    pub root: Option<String>,
    pub module_path_args: Vec<String>,
    pub module_paths: Option<String>,
    pub timeout_ms: Option<u64>,
}

fn parse_module_paths(opts: &ScriptOptions) -> Result<Vec<String>, BkError> {
    let mut raw_paths: Vec<String> = Vec::new();
    if let Some(raw) = &opts.module_paths {
        let trimmed = raw.trim();
        if trimmed.starts_with('[') {
            let parsed: Value = serde_json::from_str(trimmed).map_err(|err| {
                BkError::usage(
                    "INVALID_ARGUMENT",
                    format!("--module-paths is not valid JSON: {err}"),
                )
            })?;
            let array = parsed.as_array().ok_or_else(|| {
                BkError::usage("INVALID_ARGUMENT", "--module-paths JSON must be an array")
            })?;
            for value in array {
                let item = value.as_str().ok_or_else(|| {
                    BkError::usage(
                        "INVALID_ARGUMENT",
                        "--module-paths JSON array entries must be strings",
                    )
                })?;
                raw_paths.push(item.to_string());
            }
        } else if !trimmed.is_empty() {
            for path in std::env::split_paths(raw) {
                raw_paths.push(path.to_string_lossy().into_owned());
            }
        }
    }
    raw_paths.extend(opts.module_path_args.iter().cloned());
    let mut resolved = Vec::new();
    for raw in raw_paths {
        if raw.is_empty() {
            continue;
        }
        let path = absolute_path(Path::new(&raw))?;
        resolved.push(path.display().to_string());
    }
    Ok(resolved)
}

fn preview_requested(request: &Map<String, Value>) -> bool {
    request
        .get("post")
        .and_then(Value::as_object)
        .is_some_and(|post| post.contains_key("preview"))
}

fn preview_paths_from_body(body: &Value) -> Vec<Value> {
    let mut paths: Vec<Value> = Vec::new();
    if let Some(array) = body.get("previews").and_then(Value::as_array) {
        for value in array {
            if let Some(path) = value.as_str() {
                let path_value = Value::String(path.to_string());
                if !paths.contains(&path_value) {
                    paths.push(path_value);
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
        let path_value = Value::String(path.to_string());
        if !paths.contains(&path_value) {
            paths.push(path_value);
        }
    }
    paths
}

fn preview_success_from_body(body: &Value, requested: bool) -> Value {
    let paths = preview_paths_from_body(body);
    let post_preview = body
        .get("post")
        .and_then(|post| post.get("preview"))
        .filter(|value| !value.is_null())
        .is_some();
    if requested || !paths.is_empty() || post_preview {
        let mut obj = Map::new();
        obj.insert("status".to_string(), Value::String("succeeded".to_string()));
        if let Some(first) = paths.first().and_then(Value::as_str) {
            obj.insert("path".to_string(), Value::String(first.to_string()));
        }
        obj.insert("paths".to_string(), Value::Array(paths));
        Value::Object(obj)
    } else {
        preview_not_requested()
    }
}

fn preview_on_post_error(body: &Value, requested: bool, failed: &str, post_error: &Value) -> Value {
    let paths = preview_paths_from_body(body);
    if failed == "preview" {
        return preview_failed(post_error, paths);
    }
    let post_preview = body
        .get("post")
        .and_then(|post| post.get("preview"))
        .filter(|value| !value.is_null())
        .is_some();
    if requested || post_preview {
        if post_preview || !paths.is_empty() {
            let mut obj = Map::new();
            obj.insert("status".to_string(), Value::String("succeeded".to_string()));
            if let Some(first) = paths.first().and_then(Value::as_str) {
                obj.insert("path".to_string(), Value::String(first.to_string()));
            }
            obj.insert("paths".to_string(), Value::Array(paths));
            Value::Object(obj)
        } else {
            json!({ "status": "not_run", "paths": paths })
        }
    } else {
        preview_not_requested()
    }
}

fn map_script_upstream_error(error: &Value, session: &str, preview_was_requested: bool) -> BkError {
    let mut mapped = map_upstream_error(error, Some(session));
    let rolled_back = error
        .get("details")
        .and_then(|details| details.get("rolled_back"))
        .and_then(Value::as_bool);
    let commit = match rolled_back {
        Some(true) => "rolled_back",
        Some(false) => "partial",
        None => {
            if mapped.code == "TIMEOUT" {
                "rolled_back"
            } else {
                "none"
            }
        }
    };
    mapped.context.commit = Some(commit_state(commit));
    mapped.context.preview = Some(if preview_was_requested {
        json!({ "status": "not_run" })
    } else {
        preview_not_requested()
    });
    mapped
}

fn result_file_error(path: &str, reason: &str, data: &Map<String, Value>) -> BkError {
    let body = Value::Object(data.clone());
    let mut err = BkError::new(
        "RESULT_FILE_ERROR",
        format!("Could not read spilled script result {path}: {reason}"),
        EXIT_ERROR,
    );
    err.fix_hint = Some(
        "Read result_file from the session scratch directory before shutting the session down."
            .to_string(),
    );
    err.details = Some(json!({ "result_file": path }));
    err.context.commit = Some(commit_state("committed"));
    err.context.preview = Some(preview_success_from_body(&body, false));
    err.context.data = Value::Object(data.clone());
    err
}

pub fn script(
    config: &Config,
    input: Map<String, Value>,
    input_from_stdin: bool,
    opts: ScriptOptions,
) -> CommandResult {
    with_session(config, "script", move |adapter, session, meta| {
        let mut request = input;
        let mut stdin_used = input_from_stdin;

        if let Some(file) = opts.file.clone() {
            if file == "-" {
                if stdin_used {
                    return Err(BkError::usage(
                        "STDIN_CONFLICT",
                        "Cannot read both --json - params and the script program from stdin.",
                    )
                    .with_fix_hint(
                        "Pass the script as a file path, or supply params inline with --params.",
                    ));
                }
                let source = read_stdin_bounded(4 * 1024 * 1024, "script source")?;
                stdin_used = true;
                request.remove("path");
                request.remove("text");
                request.insert("code".to_string(), Value::String(source));
            } else {
                let path = absolute_path(Path::new(&file))?;
                if !path.is_file() {
                    let mut err =
                        BkError::not_found(format!("Script file not found: {}", path.display()));
                    err.fix_hint = Some("Check the script path and retry.".to_string());
                    err.details = Some(json!({ "path": path }));
                    return Err(err);
                }
                request.remove("code");
                request.remove("text");
                request.insert(
                    "path".to_string(),
                    Value::String(path.display().to_string()),
                );
            }
        } else if let Some(path_value) = request
            .get("path")
            .and_then(Value::as_str)
            .map(str::to_string)
        {
            let path = absolute_path(Path::new(&path_value))?;
            if !path.is_file() {
                let mut err =
                    BkError::not_found(format!("Script file not found: {}", path.display()));
                err.fix_hint = Some("Check the script path and retry.".to_string());
                err.details = Some(json!({ "path": path }));
                return Err(err);
            }
            request.insert(
                "path".to_string(),
                Value::String(path.display().to_string()),
            );
        } else if request.get("code").is_none() && request.get("text").is_none() {
            return Err(BkError::usage(
                "MISSING_ARGUMENT",
                "script requires a FILE (or `-`), or `path`/`code` in --json input.",
            )
            .with_fix_hint(
                "Run `bk --session NAME script FILE` or `bk script - --params '{...}'`.",
            ));
        }

        if let Some(spec) = opts.params.clone() {
            let parsed = parse_json_object_arg(&spec, "script --params", !stdin_used)?;
            if parsed.from_stdin {
                stdin_used = true;
            }
            request.insert("params".to_string(), parsed.value);
        }
        if let Some(spec) = opts.post.clone() {
            let parsed = parse_json_object_arg(&spec, "script --post", !stdin_used)?;
            request.insert("post".to_string(), parsed.value);
        }
        if let Some(raw_root) = opts.root.clone() {
            let root = absolute_path(Path::new(&raw_root))?;
            if !root.is_dir() {
                let mut err = BkError::not_found(format!(
                    "Script root directory not found: {}",
                    root.display()
                ));
                err.fix_hint =
                    Some("Create the directory or pass an existing --root DIRECTORY.".to_string());
                err.details = Some(json!({ "root": root }));
                return Err(err);
            }
            request.insert(
                "root".to_string(),
                Value::String(root.display().to_string()),
            );
        }
        if opts.module_paths.is_some() || !opts.module_path_args.is_empty() {
            let paths = parse_module_paths(&opts)?;
            request.insert(
                "module_paths".to_string(),
                Value::Array(paths.into_iter().map(Value::String).collect()),
            );
        }
        if let Some(timeout_ms) = opts.timeout_ms {
            if timeout_ms == 0 {
                return Err(BkError::usage(
                    "INVALID_ARGUMENT",
                    "--timeout-ms must be greater than zero.",
                ));
            }
            request.insert("timeout_ms".to_string(), json!(timeout_ms));
        }

        let preview_was_requested = preview_requested(&request);
        let script_budget_ms = request
            .get("timeout_ms")
            .and_then(Value::as_u64)
            .unwrap_or(SCRIPT_DEFAULT_TIMEOUT_MS);
        let adapter_timeout_ms = script_budget_ms.saturating_add(30_000);

        let _lock = acquire_writer_lock(config, session, None)?;
        let result = adapter.call(BaRequest {
            session: session.to_string(),
            command: "script.run".to_string(),
            params: Value::Object(request),
            no_start: true,
            timeout_ms: adapter_timeout_ms,
        });

        let success = match result {
            Ok(success) => success,
            Err(CallError::Upstream { error, .. }) => {
                return Err(map_script_upstream_error(
                    &error,
                    session,
                    preview_was_requested,
                ));
            }
            Err(other) => {
                let mut mapped = map_call_error(other, session, true, "script.run");
                if mapped.context.preview.is_none() {
                    mapped.context.preview = Some(if preview_was_requested {
                        json!({ "status": "unknown" })
                    } else {
                        preview_not_requested()
                    });
                }
                return Err(mapped);
            }
        };

        let mut warnings = warnings_from_stderr(&success.stderr);
        let mut data = body_object(success.body);
        if let Some(result_file) = data
            .get("result_file")
            .and_then(Value::as_str)
            .map(str::to_string)
        {
            if data.get("result").map(Value::is_null).unwrap_or(true) {
                let path = Path::new(&result_file);
                match fs::metadata(path) {
                    Ok(meta) if meta.len() > MAX_RESULT_READ_BYTES => {
                        warnings.push(json!({
                            "code": "RESULT_FILE_NOT_LOADED",
                            "message": format!(
                                "Spilled result at {result_file} is {} bytes, above the {} byte inline limit; read result_file directly.",
                                meta.len(),
                                MAX_RESULT_READ_BYTES
                            ),
                            "path": result_file,
                            "bytes": meta.len(),
                        }));
                        data.insert("result_loaded".to_string(), Value::Bool(false));
                        data.insert("result_omitted".to_string(), Value::Bool(true));
                    }
                    Ok(_) => match fs::read(path) {
                        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
                            Ok(loaded) => {
                                data.insert("result".to_string(), loaded);
                                data.insert("result_loaded".to_string(), Value::Bool(true));
                            }
                            Err(err) => {
                                return Err(result_file_error(
                                    &result_file,
                                    &format!("invalid JSON: {err}"),
                                    &data,
                                ));
                            }
                        },
                        Err(err) => {
                            return Err(result_file_error(&result_file, &err.to_string(), &data));
                        }
                    },
                    Err(err) => {
                        return Err(result_file_error(&result_file, &err.to_string(), &data));
                    }
                }
            }
        }

        let body = Value::Object(data);
        if let Some(post_error) = body
            .get("post")
            .and_then(|post| post.get("error"))
            .filter(|error| !error.is_null())
            .cloned()
        {
            let failed = post_error
                .get("failed")
                .and_then(Value::as_str)
                .unwrap_or("post")
                .to_string();
            let preview = preview_on_post_error(&body, preview_was_requested, &failed, &post_error);
            let message = post_error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("A post step failed after the script edit was committed.")
                .to_string();
            let mut err = BkError::new("POST_ERROR", message, EXIT_PARTIAL);
            err.fix_hint = Some(
                "The script edit is committed. Retry only the failed post step (for example the preview) without rerunning the edit."
                    .to_string(),
            );
            err.details = Some(json!({
                "failed": failed,
                "post_error": post_error,
                "retry_only_failed_step": true,
            }));
            err.context.commit = Some(commit_state("committed"));
            err.context.preview = Some(preview);
            err.context.data = body;
            err.context.warnings = warnings;
            return Err(err);
        }

        if body.get("truncated").and_then(Value::as_bool) == Some(true) {
            warnings.push(json!({
                "code": "TRUNCATED",
                "message": "Baku truncated script logs/output; return less data or inspect result_file."
            }));
        }
        let preview = preview_success_from_body(&body, preview_was_requested);
        Ok(CommandResult::success(meta, body)
            .with_commit(commit_state("committed"))
            .with_preview(preview)
            .with_warnings(warnings))
    })
}

pub struct RenderOptions {
    pub path: Option<String>,
    pub width: Option<u64>,
    pub height: Option<u64>,
    pub samples: Option<u64>,
    pub frame: Option<i64>,
    pub camera: Option<String>,
    pub engine: Option<String>,
    pub device: Option<String>,
    pub preset: Option<String>,
    pub attach: Option<String>,
    pub background: bool,
    pub no_wait: bool,
    pub wait: bool,
    pub timeout_ms: Option<u64>,
}

fn render_result_preview(data: &Map<String, Value>, requested_path: Option<&str>) -> Value {
    let path = data.get("path").and_then(Value::as_str).or(requested_path);
    let width = data.get("width").and_then(Value::as_u64);
    let height = data.get("height").and_then(Value::as_u64);
    let bytes = data.get("bytes").and_then(Value::as_u64);
    preview_succeeded(path, width, height, bytes)
}

pub fn render(config: &Config, input: Map<String, Value>, opts: RenderOptions) -> CommandResult {
    with_session(config, "render", move |adapter, session, meta| {
        if opts.wait && (opts.background || opts.no_wait) {
            return Err(BkError::usage(
                "CONFLICTING_ARGUMENTS",
                "--wait cannot be combined with --background or --no-wait.",
            ));
        }
        let mut params = input;
        params.remove("session");

        if let Some(raw_path) = opts.path.clone() {
            let path = absolute_path(Path::new(&raw_path))?;
            params.insert(
                "path".to_string(),
                Value::String(path.display().to_string()),
            );
        } else if let Some(raw_path) = params
            .get("path")
            .and_then(Value::as_str)
            .map(str::to_string)
        {
            let path = absolute_path(Path::new(&raw_path))?;
            params.insert(
                "path".to_string(),
                Value::String(path.display().to_string()),
            );
        }
        if let Some(path) = params.get("path").and_then(Value::as_str) {
            let path = Path::new(path);
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|err| {
                        BkError::new(
                            "IO_ERROR",
                            format!(
                                "Could not create render output directory {}: {err}",
                                parent.display()
                            ),
                            EXIT_ERROR,
                        )
                    })?;
                }
            }
        }
        if let Some(width) = opts.width {
            params.insert("width".to_string(), json!(width));
        }
        if let Some(height) = opts.height {
            params.insert("height".to_string(), json!(height));
        }
        if let Some(samples) = opts.samples {
            params.insert("samples".to_string(), json!(samples));
        }
        if let Some(frame) = opts.frame {
            params.insert("frame".to_string(), json!(frame));
        }
        if let Some(camera) = opts.camera.clone() {
            params.insert("camera".to_string(), Value::String(camera));
        }
        if let Some(engine) = opts.engine.clone() {
            params.insert("engine".to_string(), Value::String(engine));
        }
        if let Some(device) = opts.device.clone() {
            params.insert("device".to_string(), Value::String(device));
        }
        if let Some(preset) = opts.preset.clone() {
            params.insert("preset".to_string(), Value::String(preset));
        }
        if let Some(attach) = opts.attach.clone() {
            params.insert("attach".to_string(), Value::String(attach));
        }

        let wait_timeout_ms = opts
            .timeout_ms
            .or_else(|| params.remove("timeout_ms").and_then(|value| value.as_u64()));

        let background = if opts.background || opts.no_wait {
            true
        } else if opts.wait {
            false
        } else {
            params
                .get("background")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        };
        params.insert("background".to_string(), Value::Bool(true));

        let preset_is_scene = params
            .get("preset")
            .and_then(Value::as_str)
            .map(|preset| preset == "scene")
            .unwrap_or(true);
        if !params.contains_key("engine") && preset_is_scene {
            params.insert("engine".to_string(), Value::String("CYCLES".to_string()));
        }
        let effective_engine = params
            .get("engine")
            .and_then(Value::as_str)
            .unwrap_or("CYCLES");
        if !params.contains_key("device") && effective_engine == "CYCLES" {
            params.insert("device".to_string(), Value::String("CPU".to_string()));
        }
        if !params.contains_key("attach") {
            params.insert("attach".to_string(), Value::String("none".to_string()));
        }

        let requested_path = params
            .get("path")
            .and_then(Value::as_str)
            .map(str::to_string);

        let submission = {
            let _lock = acquire_writer_lock(config, session, None)?;
            call_ba(
                adapter,
                session,
                "render.frame",
                Value::Object(params),
                true,
                DEFAULT_CALL_TIMEOUT_MS,
                true,
            )?
        };
        let submission_body = body_object(submission.body);
        let job_id = submission_body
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
        let mut warnings = warnings_from_stderr(&submission.stderr);

        if background {
            let mut data = submission_body;
            data.insert("session".to_string(), Value::String(session.to_string()));
            data.insert("job_id".to_string(), Value::String(job_id.clone()));
            return Ok(
                CommandResult::success(meta.with_job_id(job_id), Value::Object(data))
                    .with_preview(preview_pending(requested_path.as_deref()))
                    .with_warnings(warnings),
            );
        }

        let mut wait_params = Map::new();
        wait_params.insert("job_id".to_string(), Value::String(job_id.clone()));
        if let Some(timeout_ms) = wait_timeout_ms {
            wait_params.insert("timeout_ms".to_string(), json!(timeout_ms));
        }
        let adapter_timeout_ms = match wait_timeout_ms {
            Some(timeout_ms) => timeout_ms.saturating_add(30_000).min(86_430_000),
            None => DEFAULT_WAIT_TIMEOUT_MS,
        };
        let wait_result = adapter.call(BaRequest {
            session: session.to_string(),
            command: "job.wait".to_string(),
            params: Value::Object(wait_params),
            no_start: true,
            timeout_ms: adapter_timeout_ms,
        });
        let wait_success = match wait_result {
            Ok(success) => success,
            Err(CallError::Timeout { timeout_ms, .. }) => {
                let mut err = BkError::new(
                    "ADAPTER_TIMEOUT",
                    format!(
                        "Waiting for render job '{job_id}' was interrupted after {timeout_ms} ms; the job may still be running."
                    ),
                    EXIT_UNCERTAIN,
                );
                err.fix_hint = Some(format!(
                    "Run `bk --session {session} job status {job_id}` or `bk --session {session} job wait {job_id}`; a wait timeout does not establish terminal state."
                ));
                err.details = Some(json!({
                    "job_id": job_id,
                    "session": session,
                    "timeout_ms": timeout_ms,
                    "timed_out": true
                }));
                err.context.job_id = Some(job_id.clone());
                err.context.data = json!({
                    "job_id": job_id,
                    "session": session,
                    "state": "unknown",
                    "terminal": false,
                    "timed_out": true
                });
                err.context.preview = Some(preview_pending(requested_path.as_deref()));
                return Err(err);
            }
            Err(other) => {
                let mut mapped = map_call_error(other, session, false, "job.wait");
                mapped.context.job_id = Some(job_id.clone());
                mapped.context.preview = Some(preview_pending(requested_path.as_deref()));
                return Err(mapped);
            }
        };
        warnings.extend(warnings_from_stderr(&wait_success.stderr));
        let mut record = body_object(wait_success.body);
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
            let mut data = body_object(result);
            data.insert("job_id".to_string(), Value::String(job_id.clone()));
            data.insert("session".to_string(), Value::String(session.to_string()));
            data.insert("state".to_string(), Value::String("succeeded".to_string()));
            data.insert("terminal".to_string(), Value::Bool(true));
            data.insert("timed_out".to_string(), Value::Bool(false));
            if let Some(path) = data.get("path").and_then(Value::as_str).map(str::to_string) {
                let absolute = absolute_path(Path::new(&path))?;
                data.insert(
                    "path".to_string(),
                    Value::String(absolute.display().to_string()),
                );
            }
            if let Some(render_warnings) = data.get("warnings").and_then(Value::as_array) {
                for warning in render_warnings {
                    if let Some(message) = warning.as_str() {
                        warnings.push(json!({ "code": "RENDER_WARNING", "message": message }));
                    }
                }
            }
            let preview = render_result_preview(&data, requested_path.as_deref());
            return Ok(
                CommandResult::success(meta.with_job_id(job_id), Value::Object(data))
                    .with_preview(preview)
                    .with_warnings(warnings),
            );
        }

        if timed_out && !terminal {
            record.insert("terminal".to_string(), Value::Bool(false));
            record.insert("timed_out".to_string(), Value::Bool(true));
            record.insert("job_id".to_string(), Value::String(job_id.clone()));
            record.insert("session".to_string(), Value::String(session.to_string()));
            return Ok(
                CommandResult::success(meta.with_job_id(job_id), Value::Object(record))
                    .with_preview(preview_pending(requested_path.as_deref()))
                    .with_warnings(warnings),
            );
        }

        if !terminal {
            record.insert("terminal".to_string(), Value::Bool(false));
            record.insert("timed_out".to_string(), Value::Bool(false));
            record.insert("job_id".to_string(), Value::String(job_id.clone()));
            record.insert("session".to_string(), Value::String(session.to_string()));
            warnings.push(json!({
                "code": "NONTERMINAL_WAIT",
                "message": format!("job.wait returned state '{state}' without terminal completion; the job's terminal state is not established.")
            }));
            return Ok(
                CommandResult::success(meta.with_job_id(job_id), Value::Object(record))
                    .with_preview(preview_pending(requested_path.as_deref()))
                    .with_warnings(warnings),
            );
        }

        let job_error = record.get("error").cloned().unwrap_or_else(|| {
            json!({
                "code": if state == "cancelled" { "JOB_CANCELLED" } else { "JOB_FAILED" },
                "message": format!("Render job ended with state '{state}'."),
                "retryable": false
            })
        });
        let mut err = map_upstream_error(&job_error, Some(session));
        err.context.job_id = Some(job_id.clone());
        record.insert("terminal".to_string(), Value::Bool(true));
        record.insert("job_id".to_string(), Value::String(job_id));
        record.insert("session".to_string(), Value::String(session.to_string()));
        err.context.data = Value::Object(record);
        let preview_paths = requested_path
            .as_deref()
            .map(|path| vec![Value::String(path.to_string())])
            .unwrap_or_default();
        err.context.preview = Some(preview_failed(&job_error, preview_paths));
        err.context.warnings = warnings;
        Err(err)
    })
}

fn resolve_job_id(job_id: Option<String>, params: &Map<String, Value>) -> Result<String, BkError> {
    let id = job_id
        .or_else(|| {
            params
                .get("job_id")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();
    if id.trim().is_empty() {
        let mut err = BkError::usage("MISSING_ARGUMENT", "job command requires a JOB_ID.");
        err.fix_hint = Some(
            "Run `bk --session NAME job status|wait|cancel JOB_ID` or pass `--json -` with job_id."
                .to_string(),
        );
        return Err(err);
    }
    Ok(id)
}

pub fn job_status(
    config: &Config,
    job_id: Option<String>,
    mut params: Map<String, Value>,
) -> CommandResult {
    with_session(config, "job.status", move |adapter, session, meta| {
        params.remove("session");
        let id = resolve_job_id(job_id, &params)?;
        params.insert("job_id".to_string(), Value::String(id.clone()));
        let success = call_ba(
            adapter,
            session,
            "job.status",
            Value::Object(params),
            true,
            30_000,
            false,
        )?;
        let mut data = body_object(success.body);
        let state = data
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        data.insert("job_id".to_string(), Value::String(id.clone()));
        data.insert("terminal".to_string(), Value::Bool(terminal_state(&state)));
        data.insert("success".to_string(), Value::Bool(state == "succeeded"));
        Ok(
            CommandResult::success(meta.with_job_id(id), Value::Object(data))
                .with_warnings(warnings_from_stderr(&success.stderr)),
        )
    })
}

pub fn job_wait(
    config: &Config,
    job_id: Option<String>,
    timeout_ms: Option<u64>,
    mut params: Map<String, Value>,
) -> CommandResult {
    with_session(config, "job.wait", move |adapter, session, meta| {
        params.remove("session");
        let id = resolve_job_id(job_id, &params)?;
        params.insert("job_id".to_string(), Value::String(id.clone()));
        if let Some(timeout_ms) = timeout_ms {
            params.insert("timeout_ms".to_string(), json!(timeout_ms));
        }
        let requested_timeout = params.get("timeout_ms").and_then(Value::as_u64);
        let adapter_timeout_ms = match requested_timeout {
            Some(timeout_ms) => timeout_ms.saturating_add(30_000).min(86_430_000),
            None => DEFAULT_WAIT_TIMEOUT_MS,
        };
        let result = adapter.call(BaRequest {
            session: session.to_string(),
            command: "job.wait".to_string(),
            params: Value::Object(params),
            no_start: true,
            timeout_ms: adapter_timeout_ms,
        });
        let success = match result {
            Ok(success) => success,
            Err(CallError::Timeout { timeout_ms, .. }) => {
                let mut err = BkError::new(
                    "WAIT_TIMEOUT",
                    format!(
                        "Waiting for job '{id}' was interrupted after {timeout_ms} ms; its state is unknown and not proven terminal."
                    ),
                    EXIT_UNCERTAIN,
                );
                err.retryable = true;
                err.fix_hint = Some(format!(
                    "Run `bk --session {session} job status {id}` or wait again; a timeout does not establish terminal state."
                ));
                err.details = Some(json!({
                    "job_id": id,
                    "session": session,
                    "timeout_ms": timeout_ms,
                    "timed_out": true
                }));
                err.context.job_id = Some(id.clone());
                err.context.data = json!({
                    "job_id": id,
                    "state": "unknown",
                    "terminal": false,
                    "timed_out": true
                });
                return Err(err);
            }
            Err(other) => {
                let mut mapped = map_call_error(other, session, false, "job.wait");
                mapped.context.job_id = Some(id);
                return Err(mapped);
            }
        };
        let mut data = body_object(success.body);
        let state = data
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let timed_out = data
            .get("timed_out")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        data.insert("job_id".to_string(), Value::String(id.clone()));
        data.insert("terminal".to_string(), Value::Bool(terminal_state(&state)));
        data.insert("timed_out".to_string(), Value::Bool(timed_out));
        data.insert("success".to_string(), Value::Bool(state == "succeeded"));
        Ok(
            CommandResult::success(meta.with_job_id(id), Value::Object(data))
                .with_warnings(warnings_from_stderr(&success.stderr)),
        )
    })
}

pub fn job_cancel(
    config: &Config,
    job_id: Option<String>,
    mut params: Map<String, Value>,
) -> CommandResult {
    with_session(config, "job.cancel", move |adapter, session, meta| {
        params.remove("session");
        let id = resolve_job_id(job_id, &params)?;
        params.insert("job_id".to_string(), Value::String(id.clone()));
        let result = adapter.call(BaRequest {
            session: session.to_string(),
            command: "job.cancel".to_string(),
            params: Value::Object(params),
            no_start: true,
            timeout_ms: 30_000,
        });
        let success = match result {
            Ok(success) => success,
            Err(CallError::Timeout { timeout_ms, .. }) => {
                let mut err = BkError::uncertain(
                    "CANCEL_TIMEOUT_UNCERTAIN",
                    format!(
                        "Cancellation for job '{id}' was not acknowledged within {timeout_ms} ms; the job may still be queued or running."
                    ),
                );
                err.retryable = false;
                err.fix_hint = Some(format!(
                    "Check `bk --session {session} job status {id}` or wait before retrying cancellation; no terminal state is established."
                ));
                err.details = Some(json!({
                    "job_id": id,
                    "session": session,
                    "timeout_ms": timeout_ms,
                    "timed_out": true
                }));
                err.context.job_id = Some(id.clone());
                err.context.data = json!({
                    "job_id": id,
                    "state": "unknown",
                    "terminal": false,
                    "cancel_acknowledged": false,
                    "timed_out": true
                });
                err.context.commit = Some(commit_none());
                return Err(err);
            }
            Err(other) => {
                let mut mapped = map_call_error(other, session, true, "job.cancel");
                mapped.context.job_id = Some(id);
                return Err(mapped);
            }
        };
        let mut data = body_object(success.body);
        let state = data
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let acknowledged = data
            .get("cancelled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        data.insert("job_id".to_string(), Value::String(id.clone()));
        data.insert("terminal".to_string(), Value::Bool(terminal_state(&state)));
        data.insert("acknowledged".to_string(), Value::Bool(acknowledged));
        Ok(
            CommandResult::success(meta.with_job_id(id), Value::Object(data))
                .with_warnings(warnings_from_stderr(&success.stderr)),
        )
    })
}

fn nearest_existing(path: &Path) -> PathBuf {
    let mut current = path.to_path_buf();
    loop {
        if current.exists() {
            return current;
        }
        match current.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => current = parent.to_path_buf(),
            _ => return current,
        }
    }
}

fn writable_candidate(path: &Path) -> bool {
    let existing = nearest_existing(path);
    fs::metadata(&existing)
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
    let args = vec![OsString::from("-Pk"), target.as_os_str().to_owned()];
    let output = run_process(&df, &args, None, 3_000, 256 * 1024).ok()?;
    if !output.success || output.stdout_overflow {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().nth(1)?;
    let fields: Vec<&str> = line.split_whitespace().collect();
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
            (total > 0).then(|| (used as f64) * 100.0 / (total as f64))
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
    let mut gpus: Vec<Value> = Vec::new();
    if let Some(smi) = find_in_path("nvidia-smi") {
        let args = vec![OsString::from("-L")];
        if let Ok(output) = run_process(&smi, &args, None, 2_000, 256 * 1024) {
            if output.success && !output.stdout_overflow {
                let text = String::from_utf8_lossy(&output.stdout);
                for line in text.lines() {
                    let line = line.trim();
                    if !line.is_empty() {
                        gpus.push(json!({ "kind": "nvidia", "name": line }));
                    }
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if gpus.is_empty() && Path::new("/dev/nvidia0").exists() {
            gpus.push(json!({
                "kind": "nvidia",
                "name": "NVIDIA GPU (/dev/nvidia0)",
            }));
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
    {
        if std::env::consts::ARCH == "aarch64" {
            gpus.push(json!({ "kind": "metal", "name": "Apple Silicon GPU" }));
        }
    }
    gpus
}

fn parse_version_report(raw: &str) -> Value {
    let mut tokens = raw.split_whitespace();
    let _program = tokens.next();
    let version = tokens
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
        "version": version,
        "commit": commit,
        "date": date,
        "expected": EXPECTED_BA_VERSION,
        "matches": version == EXPECTED_BA_VERSION,
    })
}

pub fn doctor(config: &Config) -> CommandResult {
    let meta = Meta::new("doctor", None);
    let location = locate_ba();
    let mut warnings: Vec<Value> = Vec::new();
    let mut missing: Vec<Value> = Vec::new();

    let cpu = json!({
        "available": true,
        "arch": std::env::consts::ARCH,
        "logical_cores": std::thread::available_parallelism().map(|value| value.get()).unwrap_or(0),
    });
    let gpus = detect_gpus();
    let baku_gpu_env = std::env::var("BAKU_GPU").ok();

    let ba_available = location.path.is_some();
    let mut version = Value::Null;
    let mut version_failed: Option<String> = None;
    let mut sessions = Value::Null;
    let mut baku_gpu = Value::Null;

    if let Some(path) = location.path.clone() {
        let adapter = BaAdapter::new(path, config.runtime_dir.clone());
        match adapter.version() {
            Ok(raw) => {
                let parsed = parse_version_report(&raw);
                if parsed.get("matches").and_then(Value::as_bool) != Some(true) {
                    let found = parsed
                        .get("version")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown");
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
                    "raw": null,
                    "version": null,
                    "commit": null,
                    "date": null,
                    "expected": EXPECTED_BA_VERSION,
                    "matches": false,
                    "error": err,
                });
                missing.push(json!({
                    "name": "baku_version",
                    "reason": "ba --version failed",
                }));
            }
        }

        match adapter.list_sessions() {
            Ok(success) => {
                let body = body_object(success.body);
                let selected_running = resolve_session(config).ok().and_then(|choice| {
                    body.get("entries")
                        .and_then(Value::as_array)
                        .and_then(|entries| {
                            entries.iter().find(|entry| {
                                entry.get("session").and_then(Value::as_str)
                                    == Some(choice.name.as_str())
                                    && entry.get("state").and_then(Value::as_str) == Some("running")
                            })
                        })
                        .map(|_| choice.name)
                });
                sessions = Value::Object(body);
                if let Some(selected) = selected_running {
                    if let Ok(info) = adapter.call(BaRequest {
                        session: selected,
                        command: "session.info".to_string(),
                        params: json!({}),
                        no_start: true,
                        timeout_ms: 15_000,
                    }) {
                        baku_gpu = info.body.get("gpu").cloned().unwrap_or(Value::Null);
                    }
                }
            }
            Err(err) => {
                warnings.push(json!({
                    "code": "SESSIONS_UNAVAILABLE",
                    "message": format!("Could not list sessions: {err:?}"),
                }));
            }
        }
    }

    let disabled_by_env = baku_gpu_env.as_deref() == Some("0");
    let baku_gpu_enabled = baku_gpu
        .as_object()
        .and_then(|gpu| gpu.get("enabled"))
        .and_then(Value::as_bool);
    let baku_gpu_reason = baku_gpu
        .as_object()
        .and_then(|gpu| gpu.get("reason"))
        .and_then(Value::as_str)
        .map(str::to_string);

    let gpu_available = if let Some(enabled) = baku_gpu_enabled {
        enabled
    } else {
        !disabled_by_env && !gpus.is_empty()
    };
    let gpu_reason = if gpu_available {
        None
    } else if disabled_by_env {
        Some("disabled by BAKU_GPU=0".to_string())
    } else if let Some(reason) = baku_gpu_reason {
        Some(reason)
    } else if gpus.is_empty() {
        Some("no usable GPU device detected (CPU Cycles only)".to_string())
    } else {
        Some("GPU device present but Baku did not enable GPU rendering".to_string())
    };

    if !gpu_available {
        let reason = gpu_reason
            .clone()
            .unwrap_or_else(|| "no usable GPU backend".to_string());
        missing.push(json!({ "name": "gpu_rendering", "reason": reason }));
        missing.push(json!({
            "name": "eevee",
            "reason": "EEVEE requires a usable GPU backend",
        }));
        missing.push(json!({
            "name": "workbench",
            "reason": "Workbench requires a usable GPU backend",
        }));
    }
    if !ba_available {
        missing.push(json!({
            "name": "baku_executable",
            "reason": "ba was not found in BK_BA or PATH",
        }));
    }
    let runtime_writable = writable_candidate(&config.runtime_dir);
    if !runtime_writable {
        missing.push(json!({
            "name": "writable_runtime",
            "reason": format!("{} is not writable", config.runtime_dir.display()),
        }));
    }
    let disk = disk_report(&config.runtime_dir);
    if disk.is_none() {
        warnings.push(json!({
            "code": "DISK_UNAVAILABLE",
            "message": "Could not measure disk space with df.",
        }));
    }

    let capabilities = json!({
        "baku_executable": ba_available,
        "cpu_cycles": ba_available,
        "gpu_rendering": gpu_available,
        "eevee": gpu_available,
        "workbench": gpu_available,
        "runtime_writable": runtime_writable,
    });
    let report = json!({
        "home": config.home,
        "runtime_dir": config.runtime_dir,
        "expected_ba_version": EXPECTED_BA_VERSION,
        "ba": {
            "available": ba_available,
            "path": location.path,
            "source": location.source,
            "requested": location.requested,
        },
        "version": version,
        "devices": {
            "cpu": cpu,
            "gpus": gpus,
            "gpu": {
                "available": gpu_available,
                "reason": gpu_reason,
            },
            "baku": baku_gpu,
        },
        "disk": disk,
        "sessions": sessions,
        "capabilities": capabilities,
        "missing_capabilities": missing,
    });

    if !ba_available {
        let mut err = BkError::new(
            "BA_NOT_FOUND",
            "Baku executable not found; doctor cannot inspect runtime capabilities.",
            EXIT_NOT_FOUND,
        );
        err.fix_hint = Some(
            "Install Baku v0.7.5 or set BK_BA to the absolute path of its ba executable."
                .to_string(),
        );
        err.details = Some(json!({
            "source": location.source,
            "requested": location.requested,
        }));
        err.context.data = report;
        err.context.warnings = warnings;
        return CommandResult::failure(meta, err);
    }
    if let Some(reason) = version_failed {
        let mut err = BkError::new(
            "BA_VERSION_FAILED",
            format!("Could not run `ba --version`: {reason}"),
            EXIT_ERROR,
        );
        err.fix_hint =
            Some("Check BK_BA and that Baku's binaries and libraries are intact.".to_string());
        err.context.data = report;
        err.context.warnings = warnings;
        return CommandResult::failure(meta, err);
    }
    CommandResult::success(meta, report).with_warnings(warnings)
}
