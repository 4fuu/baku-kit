use serde_json::Value;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use super::protocol::truncate_text;

const DEFAULT_MAX_OUTPUT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug)]
pub struct ProcessOutput {
    pub exit_code: Option<i32>,
    pub success: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub stdout_overflow: bool,
    pub stderr_overflow: bool,
}

#[derive(Debug)]
pub enum ProcessFailure {
    Spawn(String),
    Timeout {
        timeout_ms: u64,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    Wait(String),
}

struct DrainResult {
    bytes: Vec<u8>,
    overflow: bool,
}

fn drain_bounded<R: Read>(mut reader: R, cap: usize) -> DrainResult {
    let mut bytes = Vec::new();
    let mut overflow = false;
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if bytes.len() < cap {
                    let take = (cap - bytes.len()).min(n);
                    bytes.extend_from_slice(&buf[..take]);
                    if take < n {
                        overflow = true;
                    }
                } else {
                    overflow = true;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    DrainResult { bytes, overflow }
}

pub fn run_process(
    program: &Path,
    args: &[OsString],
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

    let mut child = command
        .spawn()
        .map_err(|err| ProcessFailure::Spawn(format!("{}: {err}", program.display())))?;

    let stdin_handle = match (stdin, child.stdin.take()) {
        (Some(bytes), Some(mut pipe)) => Some(thread::spawn(move || {
            let _ = pipe.write_all(&bytes);
            let _ = pipe.flush();
        })),
        _ => None,
    };
    let stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| ProcessFailure::Wait("ba stdout pipe was unavailable".to_string()))?;
    let stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| ProcessFailure::Wait("ba stderr pipe was unavailable".to_string()))?;
    let stdout_thread = thread::spawn(move || drain_bounded(stdout_pipe, cap));
    let stderr_thread = thread::spawn(move || drain_bounded(stderr_pipe, cap));

    let started = Instant::now();
    let timeout = Duration::from_millis(timeout_ms.max(1));
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if started.elapsed() >= timeout {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ProcessFailure::Wait(format!(
                    "waiting for ba failed: {err}"
                )));
            }
        }
    };

    if let Some(handle) = stdin_handle {
        let _ = handle.join();
    }
    let stdout = stdout_thread.join().unwrap_or(DrainResult {
        bytes: Vec::new(),
        overflow: false,
    });
    let stderr = stderr_thread.join().unwrap_or(DrainResult {
        bytes: Vec::new(),
        overflow: false,
    });

    if timed_out {
        return Err(ProcessFailure::Timeout {
            timeout_ms,
            stdout: stdout.bytes,
            stderr: stderr.bytes,
        });
    }

    let status = status.expect("status exists when not timed out");
    Ok(ProcessOutput {
        exit_code: status.code(),
        success: status.success(),
        stdout: stdout.bytes,
        stderr: stderr.bytes,
        stdout_overflow: stdout.overflow,
        stderr_overflow: stderr.overflow,
    })
}

#[derive(Debug, Clone)]
pub struct BaRequest {
    pub session: String,
    pub command: String,
    pub params: Value,
    pub no_start: bool,
    pub timeout_ms: u64,
}

#[derive(Debug)]
pub struct CallSuccess {
    pub body: Value,
    pub stderr: String,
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
    Protocol {
        message: String,
        exit_code: Option<i32>,
        stdout: String,
        stderr: String,
    },
    ExitWithoutJson {
        exit_code: i32,
        stdout: String,
        stderr: String,
    },
}

#[derive(Debug, Clone)]
pub struct BaAdapter {
    pub path: PathBuf,
    pub runtime_dir: PathBuf,
    pub max_output_bytes: usize,
    hard_timeout_ms: Option<u64>,
}

fn env_u64(name: &str) -> Option<u64> {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
}

fn env_usize(name: &str) -> Option<usize> {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
}

fn lossy_snippet(bytes: &[u8], limit: usize) -> String {
    truncate_text(&String::from_utf8_lossy(bytes), limit)
}

impl BaAdapter {
    pub fn new(path: PathBuf, runtime_dir: PathBuf) -> Self {
        let max_output_bytes =
            env_usize("BK_BA_MAX_OUTPUT_BYTES").unwrap_or(DEFAULT_MAX_OUTPUT_BYTES);
        Self {
            path,
            runtime_dir,
            max_output_bytes,
            hard_timeout_ms: env_u64("BK_BA_TIMEOUT_MS"),
        }
    }

    fn effective_timeout(&self, requested_ms: u64) -> u64 {
        self.hard_timeout_ms.unwrap_or(requested_ms).max(1)
    }

    fn base_args(&self) -> Vec<OsString> {
        vec![
            OsString::from("--runtime-dir"),
            self.runtime_dir.as_os_str().to_owned(),
        ]
    }

    fn parse_process_output(
        &self,
        output: ProcessOutput,
        timeout_ms: u64,
    ) -> Result<CallSuccess, CallError> {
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
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let exit_code = output
            .exit_code
            .unwrap_or(if output.success { 0 } else { 1 });

        let stdout_trimmed = stdout.trim();
        let stderr_trimmed = stderr.trim();
        let mut parsed: Option<Value> = None;
        let mut parse_error: Option<String> = None;
        if !stdout_trimmed.is_empty() {
            match serde_json::from_str::<Value>(stdout_trimmed) {
                Ok(value) => parsed = Some(value),
                Err(err) => parse_error = Some(format!("stdout: {err}")),
            }
        }
        if parsed.is_none() && !stderr_trimmed.is_empty() {
            if let Ok(value) = serde_json::from_str::<Value>(stderr_trimmed) {
                let is_error_envelope = value
                    .as_object()
                    .map(|map| {
                        map.get("error").is_some_and(|error| !error.is_null())
                            || map.get("ok").and_then(Value::as_bool) == Some(false)
                    })
                    .unwrap_or(false);
                if is_error_envelope || stdout_trimmed.is_empty() {
                    parsed = Some(value);
                }
            }
        }
        let parsed = match parsed {
            Some(value) => value,
            None => {
                let message = if let Some(err) = parse_error {
                    format!(
                        "ba returned invalid JSON ({err}); exit_code={exit_code}, stdout={}, stderr={}",
                        truncate_text(stdout_trimmed, 1024),
                        truncate_text(stderr_trimmed, 1024)
                    )
                } else if stdout_trimmed.is_empty() && stderr_trimmed.is_empty() {
                    format!("ba exited with code {exit_code} without JSON output")
                } else {
                    format!(
                        "ba exited with code {exit_code} without a JSON result; stdout={}, stderr={}",
                        truncate_text(stdout_trimmed, 1024),
                        truncate_text(stderr_trimmed, 1024)
                    )
                };
                return Err(CallError::Protocol {
                    message,
                    exit_code: Some(exit_code),
                    stdout: truncate_text(stdout_trimmed, 4096),
                    stderr: truncate_text(stderr_trimmed, 4096),
                });
            }
        };
        if let Value::Object(map) = &parsed {
            let ok_false = map.get("ok").and_then(Value::as_bool) == Some(false);
            let has_job_record = map.get("job_id").is_some() && map.get("state").is_some();
            if let Some(error) = map.get("error") {
                if !error.is_null() && (ok_false || !has_job_record) {
                    return Err(CallError::Upstream {
                        error: error.clone(),
                        exit_code: Some(exit_code),
                    });
                }
            }
            if ok_false {
                return Err(CallError::Upstream {
                    error: serde_json::json!({
                        "code": "UPSTREAM_ERROR",
                        "message": "Baku reported failure without an error object",
                        "retryable": false
                    }),
                    exit_code: Some(exit_code),
                });
            }
        }
        if !output.success {
            return Err(CallError::ExitWithoutJson {
                exit_code,
                stdout: truncate_text(stdout_trimmed, 4096),
                stderr: truncate_text(stderr_trimmed, 4096),
            });
        }
        let _ = timeout_ms;
        Ok(CallSuccess {
            body: parsed,
            stderr,
        })
    }

    pub fn version(&self) -> Result<String, String> {
        let args = vec![OsString::from("--version")];
        let output = run_process(
            &self.path,
            &args,
            None,
            self.effective_timeout(15_000),
            self.max_output_bytes.min(1024 * 1024),
        )
        .map_err(|err| format!("{err:?}"))?;
        if output.stdout_overflow || output.stderr_overflow {
            return Err("ba --version output exceeded the configured limit".to_string());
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

    pub fn list_sessions(&self) -> Result<CallSuccess, CallError> {
        let mut args = self.base_args();
        args.push(OsString::from("session.list"));
        args.push(OsString::from("--json"));
        let timeout_ms = self.effective_timeout(30_000);
        let result = run_process(&self.path, &args, None, timeout_ms, self.max_output_bytes);
        let output = match result {
            Ok(output) => output,
            Err(ProcessFailure::Spawn(err)) => return Err(CallError::Spawn(err)),
            Err(ProcessFailure::Timeout {
                timeout_ms,
                stdout,
                stderr,
            }) => {
                return Err(CallError::Timeout {
                    timeout_ms,
                    stdout: lossy_snippet(&stdout, 4096),
                    stderr: lossy_snippet(&stderr, 4096),
                });
            }
            Err(ProcessFailure::Wait(err)) => {
                return Err(CallError::Protocol {
                    message: err,
                    exit_code: None,
                    stdout: String::new(),
                    stderr: String::new(),
                });
            }
        };
        self.parse_process_output(output, timeout_ms)
    }

    pub fn call(&self, request: BaRequest) -> Result<CallSuccess, CallError> {
        let mut args = Vec::new();
        args.push(OsString::from("--session"));
        args.push(OsString::from(&request.session));
        args.extend(self.base_args());
        if request.no_start {
            args.push(OsString::from("--no-start"));
        }
        args.push(OsString::from(&request.command));
        args.push(OsString::from("--json"));
        args.push(OsString::from("-"));

        let mut stdin = serde_json::to_vec(&request.params).unwrap_or_else(|_| b"{}".to_vec());
        stdin.push(b'\n');
        let timeout_ms = self.effective_timeout(request.timeout_ms);

        let mut command = Command::new(&self.path);
        command
            .args(&args)
            .env("BAKU_RUNTIME_DIR", &self.runtime_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|err| CallError::Spawn(format!("{}: {err}", self.path.display())))?;

        let stdin_handle = child.stdin.take().map(|mut pipe| {
            thread::spawn(move || {
                let _ = pipe.write_all(&stdin);
                let _ = pipe.flush();
            })
        });
        let stdout_pipe = child.stdout.take().ok_or_else(|| CallError::Protocol {
            message: "ba stdout pipe was unavailable".to_string(),
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
        })?;
        let stderr_pipe = child.stderr.take().ok_or_else(|| CallError::Protocol {
            message: "ba stderr pipe was unavailable".to_string(),
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
        })?;
        let cap = self.max_output_bytes;
        let stdout_thread = thread::spawn(move || drain_bounded(stdout_pipe, cap));
        let stderr_thread = thread::spawn(move || drain_bounded(stderr_pipe, cap));

        let started = Instant::now();
        let timeout = Duration::from_millis(timeout_ms);
        let mut timed_out = false;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) => {
                    if started.elapsed() >= timeout {
                        timed_out = true;
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(CallError::Protocol {
                        message: format!("waiting for ba failed: {err}"),
                        exit_code: None,
                        stdout: String::new(),
                        stderr: String::new(),
                    });
                }
            }
        };

        if let Some(handle) = stdin_handle {
            let _ = handle.join();
        }
        let stdout = stdout_thread.join().unwrap_or(DrainResult {
            bytes: Vec::new(),
            overflow: false,
        });
        let stderr = stderr_thread.join().unwrap_or(DrainResult {
            bytes: Vec::new(),
            overflow: false,
        });

        if timed_out {
            return Err(CallError::Timeout {
                timeout_ms,
                stdout: lossy_snippet(&stdout.bytes, 4096),
                stderr: lossy_snippet(&stderr.bytes, 4096),
            });
        }

        let status = status.expect("status exists when not timed out");
        let output = ProcessOutput {
            exit_code: status.code(),
            success: status.success(),
            stdout: stdout.bytes,
            stderr: stderr.bytes,
            stdout_overflow: stdout.overflow,
            stderr_overflow: stderr.overflow,
        };
        self.parse_process_output(output, timeout_ms)
    }
}
