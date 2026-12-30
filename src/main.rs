#![allow(clippy::result_large_err)]

mod anim_delivery;
pub mod asset_copy;
mod bake_readback;
mod codegen;
mod compare;
mod copy_command;
mod delivery;
pub mod history;
pub mod images;
mod live;
mod modeling;
mod runtime;
mod scene;
pub mod sim_gate;
pub mod studio;
mod viewer;

use clap::{error::ErrorKind, ArgAction, Args, Parser, Subcommand};
use serde_json::{json, Map, Value};
use std::ffi::OsString;
use std::io::Write;

use runtime::commands;
use runtime::protocol::{BkError, CommandResult, Meta};
use runtime::{insert_some, Config};

const AFTER_HELP: &str = "\
Global flags may appear before or after the subcommand (before '--').
--json emits one versioned bk.result/1 JSON object, including structured usage errors.
Only session open/reset start working sessions. Export uses a separate disposable session.
BK_HOME defaults to ~/.baku-kit with runtime root $BK_HOME/runtime. BK_BA overrides the ba executable.
Exit codes: 0 ok, 1 failure, 2 usage, 3 not found, 5 state/conflict, 6 post step failed after commit, 7 timeout or uncertain write.

Job semantics: job status/cancel ok describes the request; check data.state and data.success for the job.
job wait returns ok=false when a job ends failed or cancelled; timed_out=true returns ok=true with terminal=false.
render --background ok means the job was accepted, not completed; use job wait for the result.";

#[derive(Parser, Debug)]
#[command(
    name = "bk",
    version,
    about = "Baku Kit command-line runtime for Baku",
    after_help = AFTER_HELP
)]
struct Cli {
    /// Named session (defaults to the persisted selection, else "default")
    #[arg(long, global = true, value_name = "NAME")]
    session: Option<String>,

    /// Emit one versioned JSON result, including structured usage errors
    #[arg(long, global = true, action = ArgAction::SetTrue)]
    json: bool,

    /// Never auto-start a session, even for session open/reset
    #[arg(long = "no-start", global = true, action = ArgAction::SetTrue)]
    no_start: bool,

    /// Require this publication sequence for modeling, bake or deliver (see bk history)
    #[arg(long, global = true)]
    expect_sequence: Option<u64>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Report executable discovery, version verification, devices, disk and capabilities
    Doctor,
    /// Report part IDs, evaluated geometry, bounds and dimensions in meters
    Inspect,
    /// Freeze and verify a delivery package in a new directory
    Deliver(delivery::DeliverArgs),
    /// Bake constraints and simulations on a copy, render a sequence and deliver animation clips
    AnimDeliver(anim_delivery::AnimDeliverArgs),
    /// Bake a base color, tangent normal or self-occlusion map in a new package
    Bake(delivery::bake::BakeArgs),
    /// Serve a read-only 3D viewer on loopback, refreshing after published edits
    Viewer {
        #[arg(long, default_value_t = 7400)]
        port: u16,
        /// Retry publishing the current frame without starting a server or repeating an edit
        #[arg(long)]
        refresh: bool,
    },
    /// Render CPU views and a contact sheet from a copy of the live scene
    Preview(compare::CompareArgs),
    /// Render review or final views and turntables from a GLB on CPU
    Studio(studio::StudioArgs),
    /// Compare with an image, repeat the saved reference, or compare two variants
    Compare {
        /// A reference image, or two branch, revision or snapshot names
        #[arg(num_args = 0..=2)]
        inputs: Vec<String>,
        #[command(flatten)]
        options: compare::CompareArgs,
    },
    #[command(flatten)]
    Model(modeling::Model),
    /// Export a static model, mechanical motion or single-armature character clips as a GLB in meters
    Export { path: std::path::PathBuf },
    /// Derive and verify a separate copy of a self-contained GLB
    AssetCopy(copy_command::CopyArgs),
    /// List, switch, open, save, reset, close and inspect named sessions
    Session {
        #[command(subcommand)]
        action: SessionAction,
    },
    /// Run a Psychoscript file (or '-' for stdin)
    Script(ScriptCmd),
    /// Save, diff and restore temporary in-session snapshots
    Snapshot {
        #[command(subcommand)]
        action: SnapshotAction,
    },
    /// Render a frame on CPU (Cycles CPU by default; user lighting is untouched)
    Render(RenderCmd),
    /// Inspect, wait for, or cancel background jobs
    Job {
        #[command(subcommand)]
        action: JobAction,
    },
}

#[derive(Args, Debug)]
struct ScriptCmd {
    /// Script file path, or '-' to read the program from stdin
    file: String,
    /// Program params object (JSON, @FILE, or '-' for stdin)
    #[arg(long)]
    params: Option<String>,
    /// Post steps object run after commit (JSON, @FILE, or '-' for stdin)
    #[arg(long)]
    post: Option<String>,
    /// Work directory for fs reads/writes
    #[arg(long)]
    root: Option<String>,
    /// Module roots as a JSON array or path-separated list
    #[arg(long = "module-paths")]
    module_paths: Option<String>,
    /// Script work budget in milliseconds (Baku default 600000)
    #[arg(long = "timeout-ms")]
    timeout_ms: Option<u64>,
}

#[derive(Args, Debug)]
struct RenderCmd {
    /// Output image path
    #[arg(long)]
    path: Option<String>,
    #[arg(long)]
    width: Option<u64>,
    #[arg(long)]
    height: Option<u64>,
    #[arg(long)]
    samples: Option<u64>,
    #[arg(long)]
    frame: Option<i64>,
    /// Render engine (default CYCLES)
    #[arg(long)]
    engine: Option<String>,
    /// Render device (default CPU for Cycles)
    #[arg(long)]
    device: Option<String>,
    /// Submit a background job and return its session and job ID immediately
    #[arg(long)]
    background: bool,
    /// Maximum wait in milliseconds for the default wait mode
    #[arg(long = "timeout-ms")]
    timeout_ms: Option<u64>,
}

#[derive(Subcommand, Debug)]
enum SessionAction {
    /// List sessions in this runtime root (starts none)
    List,
    /// Persist the selected session name under BK_HOME
    Use { name: String },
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
    /// Open an existing .blend in a named session
    Open { path: String },
    /// Save the live session to a durable .blend file
    Save { path: String },
    /// Stop the named session and discard its temporary snapshots
    Close,
    /// Inspect the live named session (never starts a session)
    Info,
}

#[derive(Subcommand, Debug)]
enum SnapshotAction {
    /// Save a temporary snapshot (duplicate names are rejected)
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
        #[arg(long, allow_negative_numbers = true)]
        steps: Option<i64>,
    },
}

#[derive(Subcommand, Debug)]
enum JobAction {
    /// Read a job record (ok describes the query; check data.state)
    Status { job_id: String },
    /// Wait for a job (failed/cancelled returns ok=false; timeout is not terminal)
    Wait {
        job_id: String,
        #[arg(long = "timeout-ms")]
        timeout_ms: Option<u64>,
    },
    /// Request cancellation (acknowledgment does not establish terminal state)
    Cancel { job_id: String },
}

fn command_name(command: &Command) -> &'static str {
    match command {
        Command::Doctor => "doctor",
        Command::Inspect => "inspect",
        Command::Deliver(_) => "deliver",
        Command::AnimDeliver(_) => "anim-deliver",
        Command::Bake(_) => "bake",
        Command::Viewer { .. } => "viewer",
        Command::Preview(_) => "preview",
        Command::Studio(_) => "studio",
        Command::Compare { .. } => "compare",
        Command::Model(command) => command.name(),
        Command::Export { .. } => "export",
        Command::AssetCopy(_) => "asset-copy",
        Command::Session { action } => match action {
            SessionAction::List => "session.list",
            SessionAction::Use { .. } => "session.use",
            SessionAction::Reset { .. } => "session.reset",
            SessionAction::Open { .. } => "session.open",
            SessionAction::Save { .. } => "session.save",
            SessionAction::Close => "session.close",
            SessionAction::Info => "session.info",
        },
        Command::Script(_) => "script",
        Command::Snapshot { action } => match action {
            SnapshotAction::Save { .. } => "snapshot.save",
            SnapshotAction::Diff { .. } => "snapshot.diff",
            SnapshotAction::Restore { .. } => "snapshot.restore",
        },
        Command::Render(_) => "render",
        Command::Job { action } => match action {
            JobAction::Status { .. } => "job.status",
            JobAction::Wait { .. } => "job.wait",
            JobAction::Cancel { .. } => "job.cancel",
        },
    }
}

fn json_requested(raw: &[OsString]) -> bool {
    raw.iter()
        .skip(1)
        .take_while(|arg| arg.to_string_lossy() != "--")
        .any(|arg| arg.to_string_lossy() == "--json")
}

fn display(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn compact(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| value.to_string())
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

fn human_success(result: &CommandResult) -> String {
    let data = &result.data;
    let mut lines: Vec<String> = match result.command.as_str() {
        "doctor" => {
            let mut out = vec![
                format!(
                    "executable: {} (found={}, source={})",
                    display(&data["executable"]["path"]),
                    display(&data["executable"]["found"]),
                    display(&data["executable"]["source"])
                ),
                format!(
                    "version: {} (expected {}, verified={}, matches={})",
                    display(&data["version"]["found"]),
                    display(&data["version"]["expected"]),
                    display(&data["version"]["verified"]),
                    display(&data["version"]["matches"])
                ),
                format!("release_gate: {}", compact(&data["release_gate"])),
                format!("capabilities: {}", compact(&data["capabilities"])),
                format!(
                    "gpu: available={} reason={}",
                    display(&data["devices"]["gpu"]["available"]),
                    display(&data["devices"]["gpu"]["reason"])
                ),
            ];
            if data["disk"].is_object() {
                out.push(format!(
                    "disk: {} available of {} bytes at {}",
                    display(&data["disk"]["available_bytes"]),
                    display(&data["disk"]["total_bytes"]),
                    display(&data["disk"]["path"])
                ));
            }
            if data["missing_capabilities"]
                .as_array()
                .is_some_and(Vec::is_empty)
            {
                out.push("missing capabilities: none".into());
            } else {
                for item in data["missing_capabilities"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    out.push(format!(
                        "missing capability: {} ({})",
                        display(&item["name"]),
                        display(&item["reason"])
                    ));
                }
            }
            out
        }
        "script" => {
            let mut out = Vec::new();
            if let Some(value) = data.get("result").filter(|value| !value.is_null()) {
                out.push(format!("result: {}", pretty(value)));
            }
            if let Some(path) = data.get("result_file").and_then(Value::as_str) {
                out.push(format!(
                    "result_file: {path} ({} bytes; spilled, not inlined)",
                    display(&data["result_bytes"])
                ));
            }
            for path in result.preview["paths"].as_array().into_iter().flatten() {
                out.push(format!("preview: {}", display(path)));
            }
            for file in data["files"].as_array().into_iter().flatten() {
                out.push(format!("file: {}", display(file)));
            }
            if let Some(save) = data
                .get("post")
                .and_then(|post| post.get("save"))
                .filter(|save| !save.is_null())
            {
                out.push(format!(
                    "saved: {}",
                    display(save.get("path").unwrap_or(save))
                ));
            }
            if out.is_empty() {
                out.push(pretty(data));
            }
            out
        }
        "render" => {
            let mut out = if result.preview["status"] == "succeeded" {
                vec![format!(
                    "rendered {} ({}x{}, {} bytes) session={} job={}",
                    display(&result.preview["path"]),
                    display(&result.preview["width"]),
                    display(&result.preview["height"]),
                    display(&result.preview["bytes"]),
                    result.session.as_deref().unwrap_or("null"),
                    result.job_id.as_deref().unwrap_or("null")
                )]
            } else {
                vec![format!(
                    "render job {} state={} preview={} session={}",
                    result.job_id.as_deref().unwrap_or("null"),
                    display(&data["state"]),
                    display(&result.preview["status"]),
                    result.session.as_deref().unwrap_or("null")
                )]
            };
            if data["timed_out"] == true {
                out.push("timed_out: true (terminal: false)".into());
            }
            out
        }
        "job.status" | "job.wait" | "job.cancel" => {
            let mut out = vec![format!(
                "job {} state={} terminal={} success={} session={}",
                result.job_id.as_deref().unwrap_or("null"),
                display(&data["state"]),
                display(&data["terminal"]),
                display(&data["success"]),
                result.session.as_deref().unwrap_or("null")
            )];
            if data["timed_out"] == true {
                out.push("timed_out: true".into());
            }
            if let Some(acknowledged) = data.get("acknowledged") {
                out.push(format!("acknowledged: {}", display(acknowledged)));
            }
            if let Some(error) = data.get("error").filter(|error| !error.is_null()) {
                out.push(format!(
                    "job error: [{}] {}",
                    display(&error["code"]),
                    display(&error["message"])
                ));
            }
            out
        }
        "preview" | "compare" => {
            let mut lines = vec![format!(
                "{}: {}",
                display(&data["kind"]),
                display(&data["settings"]["views"])
            )];
            for key in [
                "render",
                "contact_sheet",
                "side_by_side",
                "overlay",
                "difference",
                "manifest",
            ] {
                if let Some(path) = data["paths"][key].as_str() {
                    lines.push(format!("{key}: {path}"));
                }
            }
            lines
        }
        "viewer" if data["url"].is_string() => vec![format!(
            "Viewer: {} (refresh after edit)",
            display(&data["url"])
        )],
        _ => vec![pretty(data)],
    };
    for warning in &result.warnings {
        lines.push(format!("warning: {}", compact(warning)));
    }
    lines.join("\n")
}

fn human_error(result: &CommandResult) -> String {
    let mut lines = Vec::new();
    if let Some(error) = &result.error {
        lines.push(format!("error [{}]: {}", error.code, error.message));
        if let Some(hint) = &error.fix_hint {
            lines.push(format!("fix: {hint}"));
        }
        if let Some(details) = &error.details {
            if !details.is_null() {
                lines.push(format!("details: {}", compact(details)));
            }
        }
    }
    let commit = result.commit["state"].as_str().unwrap_or("none");
    let preview = result.preview["status"].as_str().unwrap_or("not_requested");
    if commit != "none" || preview != "not_requested" {
        lines.push(format!("commit: {commit}; preview: {preview}"));
    }
    for warning in &result.warnings {
        lines.push(format!("warning: {}", compact(warning)));
    }
    lines.push(format!("exit_code: {}", result.exit_code));
    lines.join("\n")
}

fn emit(result: CommandResult, json_mode: bool) -> i32 {
    let exit_code = if result.ok {
        0
    } else {
        result.exit_code.max(1)
    };
    let text = if json_mode {
        serde_json::to_string(&result.to_envelope()).unwrap_or_else(|err| {
            json!({
                "schema": runtime::protocol::SCHEMA,
                "ok": false,
                "command": "cli",
                "session": Value::Null,
                "job_id": Value::Null,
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
            })
            .to_string()
        })
    } else if result.ok {
        human_success(&result)
    } else {
        human_error(&result)
    };
    if !json_mode && !result.ok {
        let _ = writeln!(std::io::stderr(), "{text}");
    } else {
        let _ = writeln!(std::io::stdout(), "{text}");
    }
    exit_code
}

fn dispatch(
    config: &Config,
    command: Command,
    expected: Option<u64>,
    json_mode: bool,
) -> CommandResult {
    if expected.is_some()
        && !matches!(
            command,
            Command::Model(_) | Command::Deliver(_) | Command::Bake(_)
        )
    {
        return CommandResult::failure(
            Meta::new(command_name(&command), config.session_override.clone()),
            BkError::usage(
                "INVALID_ARGUMENT",
                "--expect-sequence applies only to versioned modeling commands, bake and delivery",
            ),
        );
    }
    match command {
        Command::Doctor => commands::doctor(config),
        Command::Inspect => commands::inspect(config),
        Command::Deliver(args) => delivery::run(config, args, expected),
        Command::AnimDeliver(args) => anim_delivery::run(config, args),
        Command::Bake(args) => delivery::bake::run(config, args, expected),
        Command::Viewer { port, refresh } => live::run(config, port, refresh, json_mode),
        Command::Preview(options) => scene::review(config, None, &options),
        Command::Studio(args) => studio::run_studio(config, args),
        Command::Compare { inputs, options } => scene::review(config, Some(&inputs), &options),
        Command::Model(command) => modeling::run(config, command, expected),
        Command::Export { path } => scene::export(config, &path),
        Command::AssetCopy(args) => copy_command::run(config, args),
        Command::Session { action } => match action {
            SessionAction::List => commands::session_list(config),
            SessionAction::Use { name } => commands::session_use(config, name),
            SessionAction::Reset {
                width,
                height,
                samples,
                fps,
            } => {
                let mut params = Map::new();
                insert_some(&mut params, "width", width);
                insert_some(&mut params, "height", height);
                insert_some(&mut params, "samples", samples);
                insert_some(&mut params, "fps", fps);
                commands::session_reset(config, params)
            }
            SessionAction::Open { path } => commands::session_open(config, path),
            SessionAction::Save { path } => commands::session_save(config, path),
            SessionAction::Close => commands::session_close(config),
            SessionAction::Info => commands::session_info(config),
        },
        Command::Script(cmd) => commands::script(config, cmd),
        Command::Snapshot { action } => match action {
            SnapshotAction::Save { name, note } => commands::snapshot_save(config, name, note),
            SnapshotAction::Diff { name } => commands::snapshot_diff(config, name),
            SnapshotAction::Restore { name, steps } => {
                commands::snapshot_restore(config, name, steps)
            }
        },
        Command::Render(cmd) => commands::render(config, cmd),
        Command::Job { action } => match action {
            JobAction::Status { job_id } => commands::job_status(config, job_id),
            JobAction::Wait { job_id, timeout_ms } => {
                commands::job_wait(config, job_id, timeout_ms)
            }
            JobAction::Cancel { job_id } => commands::job_cancel(config, job_id),
        },
    }
}

fn main() {
    let raw: Vec<OsString> = std::env::args_os().collect();
    let cli = match Cli::try_parse_from(&raw) {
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
            if json_requested(&raw) {
                let result = CommandResult::failure(
                    Meta::new("cli", None),
                    BkError::usage("USAGE_ERROR", err.to_string().trim().to_string())
                        .fix_hint("Run `bk --help` or `bk <command> --help`."),
                );
                std::process::exit(emit(result, true));
            }
            let _ = err.print();
            std::process::exit(err.exit_code().max(1));
        }
    };
    let json_mode = cli.json;
    let config = match Config::from_globals(cli.session.clone(), cli.no_start) {
        Ok(config) => config,
        Err(err) => {
            let result = CommandResult::failure(
                Meta::new(command_name(&cli.command), cli.session.clone()),
                err,
            );
            std::process::exit(emit(result, json_mode));
        }
    };
    let result = dispatch(&config, cli.command, cli.expect_sequence, json_mode);
    std::process::exit(emit(result, json_mode));
}
