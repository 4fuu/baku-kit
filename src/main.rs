#![allow(clippy::result_large_err)]

mod runtime;

use clap::error::ErrorKind;
use clap::{ArgAction, Parser, Subcommand};
use serde_json::{json, Map, Value};
use std::ffi::OsString;

use runtime::commands::{self, RenderOptions, ScriptOptions};
use runtime::protocol::{BkError, CommandResult, Meta};
use runtime::{object_from_value, parse_json_object_arg, Config};

const AFTER_HELP: &str = "\
Global flags may appear before or after the subcommand (before '--').

JSON input and output:
  --json                 Emit exactly one versioned JSON result (bk.result/1),
                         including structured errors for usage failures.
  --json -               Also read the command's params object as JSON from stdin.
  --json @FILE           Also read the command's params object from FILE.
  --json '{\"...\"}'       Also use an inline JSON params object.
  Command-line flags override keys from that params object.

Reconnect commands never create a session: they always run Baku with --no-start.
Only `session open` and `session reset` start a session (unless --no-start is given).
BK_HOME defaults to ~/.baku-kit; its runtime root is $BK_HOME/runtime.
BK_BA overrides the Baku executable path.

Exit codes: 0 ok, 1 failure, 2 usage, 3 not found, 5 state/conflict,
6 post step failed after commit, 7 timeout or uncertain write outcome.";

#[derive(Parser, Debug)]
#[command(
    name = "bk",
    version,
    about = "Baku Kit command-line runtime for Baku",
    after_help = AFTER_HELP
)]
struct Cli {
    /// Named session (defaults to the session saved by `bk session use`, else "default")
    #[arg(long, global = true, value_name = "NAME")]
    session: Option<String>,

    /// Emit one versioned JSON result, including structured usage errors
    #[arg(long, global = true, action = ArgAction::SetTrue)]
    json: bool,

    /// JSON params object, @FILE, or '-' for stdin (normally via `--json -`)
    #[arg(
        long = "input-json",
        global = true,
        value_name = "JSON|@FILE|-",
        hide = true
    )]
    input_json: Option<String>,

    /// Never auto-start a session, even for `session open` or `session reset`
    #[arg(long = "no-start", global = true, action = ArgAction::SetTrue)]
    no_start: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Report the Baku executable, version, devices, disk space and missing capabilities
    Doctor,

    /// List, switch, open, save, reset, close and inspect named sessions
    Session {
        #[command(subcommand)]
        action: SessionAction,
    },

    /// Run a Psychoscript file (or '-' for stdin) in a session
    Script {
        /// Script file path, or '-' to read the program from stdin
        file: Option<String>,

        /// Params object passed to the program (JSON, @FILE, or '-')
        #[arg(long, value_name = "JSON|@FILE|-")]
        params: Option<String>,

        /// Post steps object run after commit (JSON, @FILE, or '-')
        #[arg(long, value_name = "JSON|@FILE|-")]
        post: Option<String>,

        /// Work directory for fs reads/writes
        #[arg(long, value_name = "DIR")]
        root: Option<String>,

        /// Additional module root (repeatable)
        #[arg(long = "module-path", value_name = "DIR")]
        module_path: Vec<String>,

        /// Module roots: JSON array or path-separated list
        #[arg(long = "module-paths", value_name = "DIRS")]
        module_paths: Option<String>,

        /// Script work budget in milliseconds (Baku default 600000)
        #[arg(long = "timeout-ms", value_name = "MS")]
        timeout_ms: Option<u64>,
    },

    /// Save, diff and restore temporary in-session snapshots
    Snapshot {
        #[command(subcommand)]
        action: SnapshotAction,
    },

    /// Render a frame on the CPU (Cycles CPU by default; user lighting is untouched)
    Render {
        /// Output image path
        #[arg(long, short = 'o', value_name = "PATH")]
        path: Option<String>,

        /// Output width in pixels
        #[arg(long)]
        width: Option<u64>,

        /// Output height in pixels
        #[arg(long)]
        height: Option<u64>,

        /// Render samples
        #[arg(long)]
        samples: Option<u64>,

        /// Scene frame number
        #[arg(long)]
        frame: Option<i64>,

        /// Camera name
        #[arg(long)]
        camera: Option<String>,

        /// Render engine (defaults to CYCLES)
        #[arg(long)]
        engine: Option<String>,

        /// Render device (defaults to CPU for Cycles)
        #[arg(long)]
        device: Option<String>,

        /// Render preset (defaults to scene)
        #[arg(long)]
        preset: Option<String>,

        /// Preview attachment mode (defaults to none to keep image data out of output)
        #[arg(long)]
        attach: Option<String>,

        /// Submit a background job and return its session and job ID immediately
        #[arg(long, conflicts_with = "wait")]
        background: bool,

        /// Alias for --background
        #[arg(long = "no-wait", conflicts_with = "wait")]
        no_wait: bool,

        /// Wait for the submitted render job to reach a terminal state (default)
        #[arg(long)]
        wait: bool,

        /// Maximum wait time in milliseconds for --wait (a timeout is not terminal)
        #[arg(long = "timeout-ms", value_name = "MS")]
        timeout_ms: Option<u64>,
    },

    /// Inspect, wait for, or cancel background jobs
    Job {
        #[command(subcommand)]
        action: JobAction,
    },
}

#[derive(Subcommand, Debug)]
enum SessionAction {
    /// List sessions in this runtime root (starts none)
    List,

    /// Show the current selection, or persist a new session selection under BK_HOME
    Use { name: Option<String> },

    /// Start or replace a named session with a clean scene
    Reset {
        #[arg(long)]
        width: Option<u64>,
        #[arg(long)]
        height: Option<u64>,
        #[arg(long)]
        samples: Option<u64>,
        #[arg(long)]
        fps: Option<u64>,
    },

    /// Open an existing .blend in a named session (starts the session if needed)
    Open {
        path: Option<String>,
        /// Run the file's registered Psychoscript text blocks
        #[arg(long)]
        run_scripts: bool,
    },

    /// Save the live session to a durable .blend file
    Save {
        path: Option<String>,
        /// Compress the .blend with zstd
        #[arg(long)]
        compress: bool,
        /// Write a copy without changing the active file path
        #[arg(long)]
        copy: bool,
    },

    /// Stop the named session and discard its temporary snapshots
    Close,

    /// Inspect the live named session (never starts a session)
    Info {
        /// Also compute the scene content digest
        #[arg(long)]
        digest: bool,
        /// Also compute the producer fingerprint
        #[arg(long)]
        producer: bool,
    },
}

#[derive(Subcommand, Debug)]
enum SnapshotAction {
    /// Save a temporary snapshot of the live scene
    Save {
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        note: Option<String>,
    },
    /// Diff the live scene against a snapshot
    Diff {
        #[arg(long)]
        name: Option<String>,
    },
    /// Restore an in-memory snapshot (defaults to the current snapshot)
    Restore {
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        steps: Option<i64>,
    },
}

#[derive(Subcommand, Debug)]
enum JobAction {
    /// Read a job record
    Status { job_id: Option<String> },
    /// Wait for a job; a timeout does not establish a terminal state
    Wait {
        job_id: Option<String>,
        #[arg(long = "timeout-ms", value_name = "MS")]
        timeout_ms: Option<u64>,
    },
    /// Request cancellation; acknowledgment does not establish a terminal state
    Cancel { job_id: Option<String> },
}

fn command_name(command: &Command) -> String {
    match command {
        Command::Doctor => "doctor".to_string(),
        Command::Session { action } => match action {
            SessionAction::List => "session.list".to_string(),
            SessionAction::Use { .. } => "session.use".to_string(),
            SessionAction::Reset { .. } => "session.reset".to_string(),
            SessionAction::Open { .. } => "session.open".to_string(),
            SessionAction::Save { .. } => "session.save".to_string(),
            SessionAction::Close => "session.close".to_string(),
            SessionAction::Info { .. } => "session.info".to_string(),
        },
        Command::Script { .. } => "script".to_string(),
        Command::Snapshot { action } => match action {
            SnapshotAction::Save { .. } => "snapshot.save".to_string(),
            SnapshotAction::Diff { .. } => "snapshot.diff".to_string(),
            SnapshotAction::Restore { .. } => "snapshot.restore".to_string(),
        },
        Command::Render { .. } => "render".to_string(),
        Command::Job { action } => match action {
            JobAction::Status { .. } => "job.status".to_string(),
            JobAction::Wait { .. } => "job.wait".to_string(),
            JobAction::Cancel { .. } => "job.cancel".to_string(),
        },
    }
}

fn preprocess_args() -> (Vec<OsString>, bool) {
    let raw: Vec<OsString> = std::env::args_os().collect();
    let mut out: Vec<OsString> = Vec::with_capacity(raw.len() + 2);
    if let Some(first) = raw.first() {
        out.push(first.clone());
    }
    let mut json_mode = false;
    let mut after_dashdash = false;
    let mut index = 1;
    while index < raw.len() {
        let arg = &raw[index];
        let text = arg.to_string_lossy();
        if after_dashdash {
            out.push(arg.clone());
            index += 1;
            continue;
        }
        if text == "--" {
            after_dashdash = true;
            out.push(arg.clone());
            index += 1;
            continue;
        }
        if text == "--json" {
            json_mode = true;
            if index + 1 < raw.len() {
                let next = raw[index + 1].to_string_lossy();
                if next == "-"
                    || next.starts_with('@')
                    || next.starts_with('{')
                    || next.starts_with('[')
                {
                    out.push(OsString::from("--json"));
                    out.push(OsString::from("--input-json"));
                    out.push(raw[index + 1].clone());
                    index += 2;
                    continue;
                }
            }
            out.push(arg.clone());
            index += 1;
            continue;
        }
        if let Some(rest) = text.strip_prefix("--json=") {
            json_mode = true;
            out.push(OsString::from("--json"));
            if !rest.is_empty() {
                out.push(OsString::from("--input-json"));
                out.push(OsString::from(rest));
            }
            index += 1;
            continue;
        }
        out.push(arg.clone());
        index += 1;
    }
    (out, json_mode)
}

fn emit(result: CommandResult, json_mode: bool) -> i32 {
    let exit_code = if result.ok {
        0
    } else {
        result.exit_code.max(1)
    };
    if json_mode {
        let envelope = result.to_envelope();
        match serde_json::to_string(&envelope) {
            Ok(text) => println!("{text}"),
            Err(err) => {
                let fallback = json!({
                    "schema": "bk.result/1",
                    "ok": false,
                    "command": result.command,
                    "session": result.session,
                    "job_id": result.job_id,
                    "exit_code": 1,
                    "data": {},
                    "commit": { "state": "none" },
                    "preview": { "status": "not_requested" },
                    "warnings": [],
                    "error": {
                        "code": "SERIALIZATION_ERROR",
                        "message": format!("Could not serialize result: {err}"),
                        "fix_hint": null,
                        "retryable": false,
                        "uncertain": false,
                        "exit_code": 1
                    }
                });
                println!("{fallback}");
                return 1;
            }
        }
    } else if result.ok {
        print_human_success(&result);
    } else {
        print_human_error(&result);
    }
    exit_code
}

fn print_human_error(result: &CommandResult) {
    if let Some(error) = &result.error {
        eprintln!("error [{}]: {}", error.code, error.message);
        if let Some(hint) = &error.fix_hint {
            eprintln!("fix: {hint}");
        }
        if let Some(details) = &error.details {
            if let Ok(text) = serde_json::to_string(details) {
                if text != "{}" && text != "null" {
                    eprintln!("details: {text}");
                }
            }
        }
    }
    let commit_state = result
        .commit
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("none");
    let preview_status = result
        .preview
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("not_requested");
    if commit_state != "none" || preview_status != "not_requested" {
        eprintln!("commit: {commit_state}; preview: {preview_status}");
    }
    eprintln!("exit_code: {}", result.exit_code);
}

fn print_human_success(result: &CommandResult) {
    let data = &result.data;
    match result.command.as_str() {
        "doctor" => {
            println!("home: {}", display_value(&data["home"]));
            println!("runtime: {}", display_value(&data["runtime_dir"]));
            let ba = &data["ba"];
            println!(
                "ba: {} (source: {}, available: {})",
                display_value(&ba["path"]),
                display_value(&ba["source"]),
                display_value(&ba["available"])
            );
            let version = &data["version"];
            println!(
                "version: {} (expected {}, matches: {})",
                display_value(&version["version"]),
                display_value(&version["expected"]),
                display_value(&version["matches"])
            );
            let devices = &data["devices"];
            println!(
                "cpu: {} ({} cores)",
                display_value(&devices["cpu"]["arch"]),
                display_value(&devices["cpu"]["logical_cores"])
            );
            println!(
                "gpu: available={} reason={}",
                display_value(&devices["gpu"]["available"]),
                display_value(&devices["gpu"]["reason"])
            );
            if let Some(disk) = data.get("disk").filter(|disk| disk.is_object()) {
                println!(
                    "disk: {} available of {} bytes at {} ({}% used)",
                    display_value(&disk["available_bytes"]),
                    display_value(&disk["total_bytes"]),
                    display_value(&disk["path"]),
                    display_value(&disk["used_percent"])
                );
            } else {
                println!("disk: unavailable");
            }
            if let Some(sessions) = data.get("sessions").and_then(Value::as_array) {
                println!("sessions: {}", Value::Array(sessions.clone()));
            }
            if let Some(missing) = data.get("missing_capabilities").and_then(Value::as_array) {
                if missing.is_empty() {
                    println!("missing capabilities: none");
                } else {
                    for item in missing {
                        println!(
                            "missing capability: {} ({})",
                            display_value(&item["name"]),
                            display_value(&item["reason"])
                        );
                    }
                }
            }
        }
        "session.list" => {
            println!(
                "selected: {} ({})",
                display_value(&data["selected"]),
                display_value(&data["selected_source"])
            );
            if let Some(sessions) = data.get("sessions").and_then(Value::as_array) {
                if sessions.is_empty() {
                    println!("sessions: none");
                } else {
                    for session in sessions {
                        println!("session: {}", display_value(session));
                    }
                }
            }
            if let Some(entries) = data.get("entries").and_then(Value::as_array) {
                for entry in entries {
                    println!(
                        "  {} state={} pid={}",
                        display_value(&entry["session"]),
                        display_value(&entry["state"]),
                        display_value(&entry["pid"])
                    );
                }
            }
        }
        "session.use" => {
            println!("session: {}", display_value(&data["session"]));
            println!("source: {}", display_value(&data["source"]));
            println!("persisted: {}", display_value(&data["persisted"]));
            if let Some(previous) = data.get("previous").filter(|value| !value.is_null()) {
                println!("previous: {}", display_value(previous));
            }
            println!("started: {}", display_value(&data["started"]));
        }
        "session.info" => {
            println!(
                "session: {} pid={} blender={} running={}",
                display_opt(&result.session),
                display_value(&data["pid"]),
                display_value(&data["blender_version"]),
                display_value(&data["running"])
            );
            println!("filepath: {}", display_value(&data["filepath"]));
            println!(
                "dirty: {} snapshots: {}",
                display_value(&data["dirty"]),
                display_value(&data["snapshots_count"])
            );
            let gpu = &data["gpu"];
            println!(
                "gpu: enabled={} backend={} device={} reason={}",
                display_value(&gpu["enabled"]),
                display_value(&gpu["backend"]),
                display_value(&gpu["cycles_device"]),
                display_value(&gpu["reason"])
            );
        }
        "session.reset" => {
            println!(
                "reset session {}: engine={} resolution={} fps={}",
                display_opt(&result.session),
                display_value(&data["engine"]),
                display_value(&data["resolution"]),
                display_value(&data["fps"])
            );
        }
        "session.open" => {
            println!(
                "opened {} in session {} (objects: {})",
                display_value(&data["path"]),
                display_opt(&result.session),
                display_value(&data["object_count"])
            );
        }
        "session.save" => {
            println!(
                "saved durable .blend: {} ({} bytes) session={}",
                display_value(&data["path"]),
                display_value(&data["bytes"]),
                display_opt(&result.session)
            );
        }
        "session.close" => {
            println!(
                "closed session {} (pid={}, exited={})",
                display_opt(&result.session),
                display_value(&data["pid"]),
                display_value(&data["exited"])
            );
        }
        "snapshot.save" => {
            println!(
                "saved temporary snapshot {} in session {}: {} (durable=false; use session save for a .blend)",
                display_value(&data["name"]),
                display_opt(&result.session),
                display_value(&data["path"])
            );
        }
        "snapshot.diff" => {
            if let Some(summary) = data.get("summary") {
                println!(
                    "snapshot {}: added={} changed={} removed={} unchanged={}",
                    display_value(&data["snapshot"]),
                    display_value(&summary["added"]),
                    display_value(&summary["changed"]),
                    display_value(&summary["removed"]),
                    display_value(&summary["unchanged"])
                );
            } else {
                print_pretty(data);
            }
        }
        "snapshot.restore" => {
            println!(
                "restored snapshot {} in session {} (objects: {})",
                display_value(&data["name"]),
                display_opt(&result.session),
                display_value(&data["object_count"])
            );
        }
        "script" => {
            if let Some(result_value) = data.get("result") {
                if !result_value.is_null() {
                    println!("result: {}", pretty_compact(result_value));
                }
            }
            if result.preview.get("status").and_then(Value::as_str) == Some("succeeded") {
                if let Some(paths) = result.preview.get("paths").and_then(Value::as_array) {
                    for path in paths {
                        println!("preview: {}", display_value(path));
                    }
                }
            }
            if let Some(saved) = data
                .get("post")
                .and_then(|post| post.get("save"))
                .and_then(|save| save.get("path").or(Some(save)))
            {
                println!("saved: {}", display_value(saved));
            }
            if let Some(files) = data.get("files").and_then(Value::as_array) {
                for file in files {
                    println!("file: {}", display_value(file));
                }
            }
            if data.get("result").map(Value::is_null).unwrap_or(true)
                && data.get("result_file").is_some()
            {
                println!("result_file: {}", display_value(&data["result_file"]));
            }
        }
        "render" => {
            let status = result
                .preview
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("not_requested");
            if let Some(path) = result.preview.get("path").and_then(Value::as_str) {
                if status == "succeeded" {
                    println!(
                        "rendered {} ({}x{}, {} bytes) session={} job={}",
                        path,
                        display_value(&result.preview["width"]),
                        display_value(&result.preview["height"]),
                        display_value(&result.preview["bytes"]),
                        display_opt(&result.session),
                        display_opt(&result.job_id)
                    );
                } else {
                    println!(
                        "render job {} state={} preview={} path={} session={}",
                        display_opt(&result.job_id),
                        display_value(&data["state"]),
                        status,
                        path,
                        display_opt(&result.session)
                    );
                }
            } else {
                println!(
                    "render job {} state={} preview={} session={}",
                    display_opt(&result.job_id),
                    display_value(&data["state"]),
                    status,
                    display_opt(&result.session)
                );
            }
            if data.get("timed_out").and_then(Value::as_bool) == Some(true) {
                println!("timed_out: true (terminal: false)");
            }
        }
        "job.status" | "job.wait" | "job.cancel" => {
            println!(
                "job {} state={} terminal={} session={}",
                display_opt(&result.job_id),
                display_value(&data["state"]),
                display_value(&data["terminal"]),
                display_opt(&result.session)
            );
            if data.get("timed_out").and_then(Value::as_bool) == Some(true) {
                println!("timed_out: true (terminal: false)");
            }
            if let Some(acknowledged) = data.get("acknowledged") {
                println!("acknowledged: {}", display_value(acknowledged));
            }
            if let Some(error) = data.get("error").filter(|error| !error.is_null()) {
                println!(
                    "job error: [{}] {}",
                    display_value(&error["code"]),
                    display_value(&error["message"])
                );
            }
        }
        _ => print_pretty(data),
    }
    if !result.warnings.is_empty() {
        for warning in &result.warnings {
            eprintln!("warning: {}", pretty_compact(warning));
        }
    }
}

fn display_value(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn display_opt(value: &Option<String>) -> String {
    value.clone().unwrap_or_else(|| "null".to_string())
}

fn pretty_compact(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

fn print_pretty(value: &Value) {
    println!("{}", pretty_compact(value));
}

fn run(
    cli: Cli,
    input: Option<Map<String, Value>>,
    input_from_stdin: bool,
    json_mode: bool,
) -> i32 {
    let config = match Config::from_globals(cli.session.clone(), cli.no_start) {
        Ok(config) => config,
        Err(err) => {
            return emit(
                CommandResult::failure(
                    Meta::new(command_name(&cli.command), cli.session.clone()),
                    err,
                ),
                json_mode,
            );
        }
    };
    let input_map = input.unwrap_or_default();

    let result = match cli.command {
        Command::Doctor => commands::doctor(&config),
        Command::Session { action } => match action {
            SessionAction::List => commands::session_list(&config),
            SessionAction::Use { name } => commands::session_use(&config, name),
            SessionAction::Reset {
                width,
                height,
                samples,
                fps,
            } => {
                let mut params = input_map;
                if let Some(width) = width {
                    params.insert("width".to_string(), json!(width));
                }
                if let Some(height) = height {
                    params.insert("height".to_string(), json!(height));
                }
                if let Some(samples) = samples {
                    params.insert("samples".to_string(), json!(samples));
                }
                if let Some(fps) = fps {
                    params.insert("fps".to_string(), json!(fps));
                }
                commands::session_reset(&config, params)
            }
            SessionAction::Open { path, run_scripts } => {
                let mut params = input_map;
                if let Some(path) = &path {
                    params.insert("path".to_string(), Value::String(path.clone()));
                }
                commands::session_open(&config, path, params, run_scripts)
            }
            SessionAction::Save {
                path,
                compress,
                copy,
            } => {
                let mut params = input_map;
                if let Some(path) = &path {
                    params.insert("path".to_string(), Value::String(path.clone()));
                }
                commands::session_save(&config, path, params, compress, copy)
            }
            SessionAction::Close => commands::session_close(&config),
            SessionAction::Info { digest, producer } => {
                commands::session_info(&config, input_map, digest, producer)
            }
        },
        Command::Script {
            file,
            params,
            post,
            root,
            module_path,
            module_paths,
            timeout_ms,
        } => commands::script(
            &config,
            input_map,
            input_from_stdin,
            ScriptOptions {
                file,
                params,
                post,
                root,
                module_path_args: module_path,
                module_paths,
                timeout_ms,
            },
        ),
        Command::Snapshot { action } => match action {
            SnapshotAction::Save { name, note } => {
                let mut params = input_map;
                if let Some(name) = &name {
                    params.insert("name".to_string(), Value::String(name.clone()));
                }
                if let Some(note) = &note {
                    params.insert("note".to_string(), Value::String(note.clone()));
                }
                commands::snapshot_save(&config, params, name, note)
            }
            SnapshotAction::Diff { name } => {
                let mut params = input_map;
                if let Some(name) = &name {
                    params.insert("name".to_string(), Value::String(name.clone()));
                }
                commands::snapshot_diff(&config, params, name)
            }
            SnapshotAction::Restore { name, steps } => {
                let mut params = input_map;
                if let Some(name) = &name {
                    params.insert("name".to_string(), Value::String(name.clone()));
                }
                if let Some(steps) = steps {
                    params.insert("steps".to_string(), json!(steps));
                }
                commands::snapshot_restore(&config, params, name, steps)
            }
        },
        Command::Render {
            path,
            width,
            height,
            samples,
            frame,
            camera,
            engine,
            device,
            preset,
            attach,
            background,
            no_wait,
            wait,
            timeout_ms,
        } => {
            let opts = RenderOptions {
                path,
                width,
                height,
                samples,
                frame,
                camera,
                engine,
                device,
                preset,
                attach,
                background,
                no_wait,
                wait,
                timeout_ms,
            };
            commands::render(&config, input_map, opts)
        }
        Command::Job { action } => match action {
            JobAction::Status { job_id } => {
                let mut params = input_map;
                if let Some(job_id) = &job_id {
                    params.insert("job_id".to_string(), Value::String(job_id.clone()));
                }
                commands::job_status(&config, job_id, params)
            }
            JobAction::Wait { job_id, timeout_ms } => {
                let mut params = input_map;
                if let Some(job_id) = &job_id {
                    params.insert("job_id".to_string(), Value::String(job_id.clone()));
                }
                if let Some(timeout_ms) = timeout_ms {
                    params.insert("timeout_ms".to_string(), json!(timeout_ms));
                }
                commands::job_wait(&config, job_id, timeout_ms, params)
            }
            JobAction::Cancel { job_id } => {
                let mut params = input_map;
                if let Some(job_id) = &job_id {
                    params.insert("job_id".to_string(), Value::String(job_id.clone()));
                }
                commands::job_cancel(&config, job_id, params)
            }
        },
    };
    emit(result, json_mode)
}

fn main() {
    let (args, preprocessed_json) = preprocess_args();
    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(err)
            if matches!(
                err.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) =>
        {
            let _ = err.print();
            std::process::exit(err.exit_code());
        }
        Err(err) => {
            if preprocessed_json {
                let result = CommandResult::failure(
                    Meta::new("cli", None),
                    BkError::usage("USAGE_ERROR", err.to_string().trim().to_string())
                        .with_fix_hint("Run `bk --help` or `bk <command> --help`."),
                );
                let exit = emit(result, true);
                std::process::exit(exit);
            }
            let _ = err.print();
            std::process::exit(err.exit_code().max(1));
        }
    };

    let json_mode = cli.json || preprocessed_json;
    let command = command_name(&cli.command);

    let (input, input_from_stdin) = if let Some(spec) = &cli.input_json {
        match parse_json_object_arg(spec, "--json input", true) {
            Ok(parsed) => {
                let from_stdin = parsed.from_stdin;
                match object_from_value(parsed.value, "--json input") {
                    Ok(map) => (Some(map), from_stdin),
                    Err(err) => {
                        let result =
                            CommandResult::failure(Meta::new(command, cli.session.clone()), err);
                        std::process::exit(emit(result, json_mode));
                    }
                }
            }
            Err(err) => {
                let result = CommandResult::failure(Meta::new(command, cli.session.clone()), err);
                std::process::exit(emit(result, json_mode));
            }
        }
    } else {
        (None, false)
    };

    let exit_code = run(cli, input, input_from_stdin, json_mode);
    std::process::exit(exit_code);
}
