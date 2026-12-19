use serde_json::{json, Value};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const DEFAULT_MAX_OUTPUT_BYTES: usize = 8 * 1024 * 1024;
const PIPE_GRACE_MS: u64 = 500;

fn env_usize(name: &str) -> Option<usize> {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
}

fn env_u64(name: &str) -> Option<u64> {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
}

fn lossy_snippet(bytes: &[u8], limit: usize) -> String {
    let text = String::from_utf8_lossy(bytes);
    if text.len() <= limit {
        return text.into_owned();
    }
    let cut = (0..=limit)
        .rev()
        .find(|index| text.is_char_boundary(*index))
        .unwrap_or(0);
    format!("{}... [{} bytes truncated]", &text[..cut], text.len() - cut)
}

struct Capture {
    bytes: Mutex<Vec<u8>>,
    overflow: AtomicBool,
}

struct Captured {
    bytes: Vec<u8>,
    overflow: bool,
}

impl Capture {
    fn new() -> Self {
        Self {
            bytes: Mutex::new(Vec::new()),
            overflow: AtomicBool::new(false),
        }
    }

    fn take(&self) -> Captured {
        Captured {
            bytes: self.bytes.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            overflow: self.overflow.load(Ordering::Acquire),
        }
    }
}

fn drain<R: Read>(mut reader: R, capture: Arc<Capture>, done: Arc<AtomicUsize>, cap: usize) {
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let mut bytes = capture.bytes.lock().unwrap_or_else(|e| e.into_inner());
                if bytes.len() < cap {
                    let take = (cap - bytes.len()).min(n);
                    bytes.extend_from_slice(&buf[..take]);
                    if take < n {
                        capture.overflow.store(true, Ordering::Release);
                    }
                } else {
                    capture.overflow.store(true, Ordering::Release);
                }
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    done.fetch_add(1, Ordering::Release);
}

#[derive(Debug)]
pub struct ProcessOutput {
    pub exit_code: Option<i32>,
    pub success: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub stdout_overflow: bool,
    pub stderr_overflow: bool,
    pub pipes_complete: bool,
}

#[derive(Debug)]
pub enum ProcessFailure {
    Spawn(String),
    Timeout {
        timeout_ms: u64,
        stdout: String,
        stderr: String,
    },
    Wait(String),
}

impl fmt::Display for ProcessFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(message) => write!(formatter, "could not execute: {message}"),
            Self::Timeout { timeout_ms, .. } => {
                write!(formatter, "timed out after {timeout_ms} ms")
            }
            Self::Wait(message) => write!(formatter, "{message}"),
        }
    }
}

pub fn run_process(
    program: &Path,
    args: &[OsString],
    envs: &[(&str, &OsStr)],
    stdin: Option<Vec<u8>>,
    timeout_ms: u64,
    cap: usize,
) -> Result<ProcessOutput, ProcessFailure> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in envs {
        command.env(key, value);
    }
    let mut child = command
        .spawn()
        .map_err(|err| ProcessFailure::Spawn(format!("{}: {err}", program.display())))?;

    if let (Some(bytes), Some(mut pipe)) = (stdin, child.stdin.take()) {
        let _ = thread::spawn(move || {
            let _ = pipe.write_all(&bytes);
            let _ = pipe.flush();
        });
    }
    let stdout_pipe = match child.stdout.take() {
        Some(pipe) => pipe,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ProcessFailure::Wait("stdout pipe was unavailable".into()));
        }
    };
    let stderr_pipe = match child.stderr.take() {
        Some(pipe) => pipe,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ProcessFailure::Wait("stderr pipe was unavailable".into()));
        }
    };

    let stdout_capture = Arc::new(Capture::new());
    let stderr_capture = Arc::new(Capture::new());
    let done = Arc::new(AtomicUsize::new(0));
    let _stdout_reader = {
        let capture = Arc::clone(&stdout_capture);
        let done = Arc::clone(&done);
        thread::spawn(move || drain(stdout_pipe, capture, done, cap))
    };
    let _stderr_reader = {
        let capture = Arc::clone(&stderr_capture);
        let done = Arc::clone(&done);
        thread::spawn(move || drain(stderr_pipe, capture, done, cap))
    };

    let timeout = Duration::from_millis(timeout_ms.max(1));
    let deadline = Instant::now() + timeout;
    let mut status = None;
    let mut exited_at = None;
    let mut timed_out = false;
    let mut pipes_complete = false;
    loop {
        if status.is_none() {
            match child.try_wait() {
                Ok(Some(value)) => {
                    status = Some(value);
                    exited_at = Some(Instant::now());
                }
                Ok(None) => {}
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(ProcessFailure::Wait(format!(
                        "waiting for {} failed: {err}",
                        program.display()
                    )));
                }
            }
        }
        if status.is_some() && done.load(Ordering::Acquire) >= 2 {
            pipes_complete = true;
            break;
        }
        let now = Instant::now();
        if now >= deadline {
            timed_out = true;
            if status.is_none() {
                let _ = child.kill();
                let _ = child.wait();
            }
            break;
        }
        if let Some(exit_time) = exited_at {
            if now >= exit_time + Duration::from_millis(PIPE_GRACE_MS) {
                break;
            }
        }
        thread::sleep(Duration::from_millis(5));
    }

    let stdout = stdout_capture.take();
    let stderr = stderr_capture.take();
    if timed_out {
        return Err(ProcessFailure::Timeout {
            timeout_ms,
            stdout: lossy_snippet(&stdout.bytes, 2048),
            stderr: lossy_snippet(&stderr.bytes, 2048),
        });
    }
    let status = status.ok_or_else(|| ProcessFailure::Wait("missing child status".into()))?;
    Ok(ProcessOutput {
        exit_code: status.code(),
        success: status.success(),
        stdout: stdout.bytes,
        stderr: stderr.bytes,
        stdout_overflow: stdout.overflow,
        stderr_overflow: stderr.overflow,
        pipes_complete,
    })
}

#[derive(Debug)]
pub enum CallError {
    Spawn(String),
    Timeout {
        timeout_ms: u64,
        stdout: String,
        stderr: String,
    },
    OutputLimit {
        stream: &'static str,
        limit: usize,
    },
    Upstream {
        error: Value,
        exit_code: Option<i32>,
    },
    Invalid {
        message: String,
        exit_code: Option<i32>,
        stdout: String,
        stderr: String,
    },
}

#[derive(Debug, Clone)]
pub struct BaAdapter {
    pub path: PathBuf,
    pub runtime_dir: PathBuf,
    max_output_bytes: usize,
    hard_timeout_ms: Option<u64>,
}

impl BaAdapter {
    pub fn new(path: PathBuf, runtime_dir: PathBuf) -> Self {
        Self {
            path,
            runtime_dir,
            max_output_bytes: env_usize("BK_BA_MAX_OUTPUT_BYTES")
                .unwrap_or(DEFAULT_MAX_OUTPUT_BYTES),
            hard_timeout_ms: env_u64("BK_BA_TIMEOUT_MS"),
        }
    }

    fn timeout(&self, requested_ms: u64) -> u64 {
        self.hard_timeout_ms.unwrap_or(requested_ms).max(1)
    }

    fn parse_output(&self, output: ProcessOutput) -> Result<Value, CallError> {
        let exit_code = output
            .exit_code
            .unwrap_or(if output.success { 0 } else { 1 });
        let invalid = |message: String| CallError::Invalid {
            message,
            exit_code: Some(exit_code),
            stdout: lossy_snippet(&output.stdout, 2048),
            stderr: lossy_snippet(&output.stderr, 2048),
        };
        if !output.pipes_complete {
            return Err(invalid(format!(
                "ba exited with code {exit_code} but its output pipes stayed open (another process may inherit them)"
            )));
        }
        if output.stdout_overflow || output.stderr_overflow {
            return Err(CallError::OutputLimit {
                stream: if output.stdout_overflow {
                    "stdout"
                } else {
                    "stderr"
                },
                limit: self.max_output_bytes,
            });
        }
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout_text = stdout.trim();
        let stderr_text = stderr.trim();
        let mut parsed = if stdout_text.is_empty() {
            None
        } else {
            serde_json::from_str::<Value>(stdout_text).ok()
        };
        if parsed.is_none() && !stderr_text.is_empty() {
            if let Ok(value) = serde_json::from_str::<Value>(stderr_text) {
                let is_error_envelope = value.as_object().is_some_and(|map| {
                    map.get("ok").and_then(Value::as_bool) == Some(false)
                        && map.get("error").is_some_and(|error| !error.is_null())
                });
                if is_error_envelope || stdout_text.is_empty() {
                    parsed = Some(value);
                }
            }
        }
        let parsed = match parsed {
            Some(value) => value,
            None => {
                let message = if stdout_text.is_empty() && stderr_text.is_empty() {
                    format!("ba exited with code {exit_code} without JSON output")
                } else {
                    format!(
                        "ba returned no JSON result (exit {exit_code}): stdout={} stderr={}",
                        lossy_snippet(stdout_text.as_bytes(), 512),
                        lossy_snippet(stderr_text.as_bytes(), 512)
                    )
                };
                return Err(invalid(message));
            }
        };
        if let Value::Object(map) = &parsed {
            let ok_false = map.get("ok").and_then(Value::as_bool) == Some(false);
            let job_record = map.contains_key("job_id") && map.contains_key("state");
            if let Some(error) = map.get("error") {
                if !error.is_null() && (ok_false || !job_record) {
                    return Err(CallError::Upstream {
                        error: error.clone(),
                        exit_code: Some(exit_code),
                    });
                }
            }
            if ok_false {
                return Err(CallError::Upstream {
                    error: json!({
                        "code": "UPSTREAM_ERROR",
                        "message": "Baku reported failure without an error object",
                        "retryable": false
                    }),
                    exit_code: Some(exit_code),
                });
            }
        }
        if !output.success {
            return Err(invalid(format!(
                "ba exited with code {exit_code} without a usable result"
            )));
        }
        Ok(parsed)
    }

    fn finish(result: Result<ProcessOutput, ProcessFailure>) -> Result<ProcessOutput, CallError> {
        match result {
            Ok(output) => Ok(output),
            Err(ProcessFailure::Spawn(message)) => Err(CallError::Spawn(message)),
            Err(ProcessFailure::Timeout {
                timeout_ms,
                stdout,
                stderr,
            }) => Err(CallError::Timeout {
                timeout_ms,
                stdout,
                stderr,
            }),
            Err(ProcessFailure::Wait(message)) => Err(CallError::Invalid {
                message,
                exit_code: None,
                stdout: String::new(),
                stderr: String::new(),
            }),
        }
    }

    pub fn call(
        &self,
        session: &str,
        command: &str,
        params: Value,
        no_start: bool,
        timeout_ms: u64,
    ) -> Result<Value, CallError> {
        let mut args = vec![
            OsString::from("--session"),
            OsString::from(session),
            OsString::from("--runtime-dir"),
            self.runtime_dir.as_os_str().to_owned(),
        ];
        if no_start {
            args.push(OsString::from("--no-start"));
        }
        args.push(OsString::from(command));
        args.push(OsString::from("--json"));
        args.push(OsString::from("-"));
        let mut stdin = serde_json::to_vec(&params).unwrap_or_else(|_| b"{}".to_vec());
        stdin.push(b'\n');
        let envs = [("BAKU_RUNTIME_DIR", self.runtime_dir.as_os_str())];
        let output = run_process(
            &self.path,
            &args,
            &envs,
            Some(stdin),
            self.timeout(timeout_ms),
            self.max_output_bytes,
        );
        let reply = Self::finish(output)?;
        self.parse_output(reply)
    }

    pub fn list_sessions(&self) -> Result<Value, CallError> {
        let args = vec![
            OsString::from("--runtime-dir"),
            self.runtime_dir.as_os_str().to_owned(),
            OsString::from("session.list"),
            OsString::from("--json"),
        ];
        let envs = [("BAKU_RUNTIME_DIR", self.runtime_dir.as_os_str())];
        let output = run_process(
            &self.path,
            &args,
            &envs,
            None,
            self.timeout(30_000),
            self.max_output_bytes,
        );
        let reply = Self::finish(output)?;
        self.parse_output(reply)
    }

    pub fn version(&self) -> Result<String, String> {
        let args = [OsString::from("--version")];
        let output = run_process(
            &self.path,
            &args,
            &[],
            None,
            self.timeout(15_000),
            self.max_output_bytes.min(1024 * 1024),
        )
        .map_err(|err| err.to_string())?;
        if !output.pipes_complete {
            return Err("ba --version pipes stayed open".into());
        }
        if output.stdout_overflow || output.stderr_overflow {
            return Err("ba --version output exceeded the configured limit".into());
        }
        if !output.success {
            return Err(format!(
                "ba --version exited with code {:?}: {}",
                output.exit_code,
                lossy_snippet(&output.stderr, 512)
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }
}
