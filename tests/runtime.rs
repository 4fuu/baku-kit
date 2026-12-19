use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "bk-test-{label}-{}-{id}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct RunResult {
    code: i32,
    stdout: String,
    stderr: String,
}

impl RunResult {
    fn json(&self) -> Value {
        serde_json::from_str(self.stdout.trim()).unwrap_or_else(|err| {
            panic!(
                "stdout is not exactly one JSON result: {err}\nstdout={}\nstderr={}",
                self.stdout, self.stderr
            )
        })
    }
}

fn run_bk(home: &Path, args: &[&str], stdin: Option<&str>, envs: &[(&str, &str)]) -> RunResult {
    let mut command = Command::new(env!("CARGO_BIN_EXE_bk"));
    command
        .args(args)
        .env("BK_HOME", home)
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
    let mut child = command.spawn().expect("spawn bk");
    if let Some(input) = stdin {
        if let Some(mut pipe) = child.stdin.take() {
            let _ = pipe.write_all(input.as_bytes());
        }
    }
    let output = child.wait_with_output().expect("wait for bk");
    RunResult {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn assert_ok(result: &RunResult, context: &str) -> Value {
    let json = result.json();
    assert_eq!(
        json["schema"], "bk.result/1",
        "{context}: missing schema; stdout={} stderr={}",
        result.stdout, result.stderr
    );
    if result.code != 0 || json["ok"] != Value::Bool(true) {
        panic!(
            "{context}: expected ok exit 0, got code={} json={}\nstderr={}",
            result.code, json, result.stderr
        );
    }
    assert_eq!(json["exit_code"], 0, "{context}: exit_code");
    json
}

fn approx(actual: &Value, expected: &[f64], label: &str) {
    let array = actual
        .as_array()
        .unwrap_or_else(|| panic!("{label}: expected array, got {actual}"));
    assert_eq!(array.len(), expected.len(), "{label}: length");
    for (index, expected_value) in expected.iter().enumerate() {
        let actual_value = array[index]
            .as_f64()
            .unwrap_or_else(|| panic!("{label}: non-number at {index}: {}", array[index]));
        assert!(
            (actual_value - expected_value).abs() < 1e-4,
            "{label}: index {index} expected {expected_value}, got {actual_value}"
        );
    }
}

fn real_ba() -> Option<PathBuf> {
    if let Some(raw) = std::env::var_os("BK_BA") {
        let path = PathBuf::from(raw);
        if path.is_file() {
            return Some(path);
        }
    }
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join("ba");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

struct SessionCleanup {
    home: PathBuf,
    sessions: Vec<String>,
}

impl Drop for SessionCleanup {
    fn drop(&mut self) {
        for session in &self.sessions {
            let _ = Command::new(env!("CARGO_BIN_EXE_bk"))
                .args(["--session", session, "session", "close"])
                .env("BK_HOME", &self.home)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

#[cfg(unix)]
fn write_fake_ba(dir: &Path, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("fake-ba.sh");
    fs::write(&path, format!("#!/bin/sh\nset -u\n{body}\n")).unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
    path
}

#[test]
fn usage_errors_are_structured_json_and_stdin_params_route_to_ba() {
    let temp = TempDir::new("usage");
    let home = temp.path();

    let usage = run_bk(home, &["--json", "nonsense"], None, &[]);
    assert_eq!(usage.code, 2, "usage exit; stdout={}", usage.stdout);
    let usage_json = usage.json();
    assert_eq!(usage_json["schema"], "bk.result/1");
    assert_eq!(usage_json["ok"], false);
    assert_eq!(usage_json["exit_code"], 2);
    assert_eq!(usage_json["error"]["code"], "USAGE_ERROR");
    assert_eq!(usage_json["commit"]["state"], "none");
    assert_eq!(usage_json["preview"]["status"], "not_requested");

    let bad_session = run_bk(
        home,
        &["--json", "--session", "../escape", "session", "list"],
        None,
        &[],
    );
    assert_eq!(bad_session.code, 2);
    let bad_json = bad_session.json();
    assert_eq!(bad_json["error"]["code"], "INVALID_SESSION");

    let invalid_stdin = run_bk(
        home,
        &["--json", "-", "--session", "s", "session", "reset"],
        Some("{not-json"),
        &[],
    );
    assert_eq!(invalid_stdin.code, 2);
    assert_eq!(invalid_stdin.json()["error"]["code"], "INVALID_JSON");

    #[cfg(unix)]
    {
        let log = temp.path().join("ba.log");
        let log_str = log.to_string_lossy().into_owned();
        let fake = write_fake_ba(
            temp.path(),
            r#"
{
  echo "ARGS:"
  for a in "$@"; do printf '%s\n' "$a"; done
  echo "STDIN:"
  cat
  echo "---END---"
} >> "$FAKE_LOG"
case " $* " in
  *" session.save "*) printf '{"path":"ignored","bytes":12}\n' ;;
  *" session.reset "*) printf '{"engine":"CYCLES","fps":24,"object_count":0,"resolution":[64,64,100]}\n' ;;
  *" session.list "*) printf '{"sessions":[],"entries":[]}\n' ;;
  *) printf '{"result":"ok"}\n' ;;
esac
"#,
        );
        let fake_str = fake.to_string_lossy().into_owned();

        let save_path = temp.path().join("saved.blend");
        let save_input = serde_json::json!({
            "path": save_path.display().to_string(),
            "copy": true
        })
        .to_string();
        let save = run_bk(
            home,
            &["--json", "-", "--session", "s", "session", "save"],
            Some(&save_input),
            &[("BK_BA", fake_str.as_str()), ("FAKE_LOG", log_str.as_str())],
        );
        let save_json = assert_ok(&save, "session save stdin params");
        assert_eq!(save_json["data"]["path"], save_path.display().to_string());
        assert_eq!(save_json["data"]["kind"], "durable_blend");
        assert_eq!(save_json["data"]["durable"], true);
        assert_eq!(save_json["data"]["temporary"], false);

        let script_path = temp.path().join("probe.js");
        fs::write(&script_path, "return 1;").unwrap();
        let script = run_bk(
            home,
            &[
                "--json",
                "-",
                "--session",
                "s",
                "script",
                script_path.to_str().unwrap(),
            ],
            Some("{\"params\":{\"n\":3},\"post\":{\"inspect\":{\"limit\":1}}}"),
            &[("BK_BA", fake_str.as_str()), ("FAKE_LOG", log_str.as_str())],
        );
        assert_ok(&script, "script routing");

        let reset = run_bk(
            home,
            &["--session", "s", "--json", "-", "session", "reset"],
            Some("{\"width\":64,\"height\":48}"),
            &[("BK_BA", fake_str.as_str()), ("FAKE_LOG", log_str.as_str())],
        );
        assert_ok(&reset, "session reset stdin routing");

        let list = run_bk(
            home,
            &["--json", "session", "list"],
            None,
            &[("BK_BA", fake_str.as_str()), ("FAKE_LOG", log_str.as_str())],
        );
        assert_ok(&list, "session list routing");

        let log_text = fs::read_to_string(&log).unwrap();
        let blocks: Vec<&str> = log_text.split("---END---").collect();
        assert!(blocks.len() >= 5, "expected 4 logged calls, got {log_text}");

        let save_block = blocks
            .iter()
            .find(|block| block.contains("session.save"))
            .expect("session.save call");
        assert!(save_block.contains("ARGS:\n--session\ns\n"));
        assert!(save_block.contains(&format!(
            "--runtime-dir\n{}\n",
            home.join("runtime").display()
        )));
        assert!(save_block.contains("--no-start\n"));
        assert!(save_block.contains("--json\n-\n"));
        let save_stdin = save_block
            .split("STDIN:\n")
            .nth(1)
            .and_then(|rest| rest.trim().parse::<Value>().ok())
            .expect("logged session.save stdin JSON");
        assert_eq!(save_stdin["path"], save_path.display().to_string());
        assert_eq!(save_stdin["copy"], true);

        let reset_block = blocks
            .iter()
            .find(|block| block.contains("session.reset"))
            .expect("session.reset call");
        assert!(!reset_block.contains("--no-start\n"));
        let reset_stdin = reset_block
            .split("STDIN:\n")
            .nth(1)
            .and_then(|rest| rest.trim().parse::<Value>().ok())
            .expect("logged session.reset stdin JSON");
        assert_eq!(reset_stdin["width"], 64);
        assert_eq!(reset_stdin["height"], 48);

        let script_block = blocks
            .iter()
            .find(|block| block.contains("script.run"))
            .expect("script.run call");
        assert!(script_block.contains("--no-start\n"));
        let script_stdin = script_block
            .split("STDIN:\n")
            .nth(1)
            .and_then(|rest| rest.trim().parse::<Value>().ok())
            .expect("logged script.run stdin JSON");
        assert_eq!(script_stdin["path"], script_path.display().to_string());
        assert_eq!(script_stdin["params"]["n"], 3);
        assert_eq!(script_stdin["post"]["inspect"]["limit"], 1);

        let list_block = blocks
            .iter()
            .find(|block| block.contains("session.list"))
            .expect("session.list call");
        assert!(list_block.contains(&format!(
            "--runtime-dir\n{}\n",
            home.join("runtime").display()
        )));
        assert!(!list_block.contains("--session\n"));

        let missing_doctor = run_bk(
            home,
            &["--json", "doctor"],
            None,
            &[("BK_BA", "/nonexistent/baku-kit-test-ba")],
        );
        assert_eq!(missing_doctor.code, 3, "stdout={}", missing_doctor.stdout);
        let missing_json = missing_doctor.json();
        assert_eq!(missing_json["ok"], false);
        assert_eq!(missing_json["error"]["code"], "BA_NOT_FOUND");
        assert_eq!(missing_json["data"]["ba"]["available"], false);
        assert!(missing_json["data"]["missing_capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["name"] == "baku_executable"));
    }
}

#[test]
fn session_use_persists_selection_under_bk_home() {
    let temp = TempDir::new("use");
    let home = temp.path();

    let first = run_bk(home, &["--json", "session", "use", "chair-a"], None, &[]);
    let first_json = assert_ok(&first, "session use");
    assert_eq!(first_json["session"], "chair-a");
    assert_eq!(first_json["data"]["persisted"], true);
    assert_eq!(first_json["data"]["started"], false);
    assert_eq!(
        fs::read_to_string(home.join("session")).unwrap().trim(),
        "chair-a"
    );

    let show = run_bk(home, &["--json", "session", "use"], None, &[]);
    let show_json = assert_ok(&show, "session use show");
    assert_eq!(show_json["data"]["session"], "chair-a");
    assert_eq!(show_json["data"]["source"], "persisted");

    let override_show = run_bk(
        home,
        &["--json", "--session", "chair-b", "session", "use"],
        None,
        &[],
    );
    let override_json = assert_ok(&override_show, "session use override show");
    assert_eq!(override_json["data"]["session"], "chair-b");
    assert_eq!(override_json["data"]["source"], "flag");
    assert_eq!(
        fs::read_to_string(home.join("session")).unwrap().trim(),
        "chair-a"
    );

    let invalid = run_bk(home, &["--json", "session", "use", "bad/name"], None, &[]);
    assert_eq!(invalid.code, 2);
    assert_eq!(invalid.json()["error"]["code"], "INVALID_SESSION");

    let default_home_parent = temp.path().join("default-home");
    fs::create_dir_all(&default_home_parent).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_bk"))
        .args(["--json", "session", "use", "via-default-home"])
        .env("HOME", &default_home_parent)
        .env_remove("BK_HOME")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        fs::read_to_string(default_home_parent.join(".baku-kit").join("session"))
            .unwrap()
            .trim(),
        "via-default-home"
    );
}

#[cfg(unix)]
#[test]
fn bounded_output_and_timeouts_are_structured_and_uncertain_for_writes() {
    let temp = TempDir::new("limits");
    let home = temp.path();
    let script_path = temp.path().join("probe.js");
    fs::write(&script_path, "return 1;").unwrap();

    let noisy = write_fake_ba(
        temp.path(),
        r#"
i=0
while [ "$i" -lt 200 ]; do
  printf 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'
  printf 'BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB' >&2
  i=$((i + 1))
done
"#,
    );
    let noisy_str = noisy.to_string_lossy().into_owned();
    let output_limit = run_bk(
        home,
        &[
            "--json",
            "--session",
            "s",
            "script",
            script_path.to_str().unwrap(),
        ],
        None,
        &[
            ("BK_BA", noisy_str.as_str()),
            ("BK_BA_MAX_OUTPUT_BYTES", "512"),
        ],
    );
    assert_eq!(output_limit.code, 7, "stdout={}", output_limit.stdout);
    let limit_json = output_limit.json();
    assert_eq!(limit_json["ok"], false);
    assert_eq!(limit_json["error"]["code"], "OUTPUT_LIMIT_UNCERTAIN");
    assert_eq!(limit_json["error"]["uncertain"], true);
    assert_eq!(limit_json["error"]["retryable"], false);
    assert_eq!(limit_json["commit"]["state"], "uncertain");

    let log = temp.path().join("timeout.log");
    let log_str = log.to_string_lossy().into_owned();
    let slow = write_fake_ba(
        temp.path(),
        r#"
echo call >> "$FAKE_LOG"
exec sleep 5
"#,
    );
    let slow_str = slow.to_string_lossy().into_owned();
    let timeout = run_bk(
        home,
        &[
            "--json",
            "--session",
            "s",
            "script",
            script_path.to_str().unwrap(),
        ],
        None,
        &[
            ("BK_BA", slow_str.as_str()),
            ("FAKE_LOG", log_str.as_str()),
            ("BK_BA_TIMEOUT_MS", "150"),
        ],
    );
    assert_eq!(timeout.code, 7, "stdout={}", timeout.stdout);
    let timeout_json = timeout.json();
    assert_eq!(timeout_json["error"]["code"], "TIMEOUT_UNCERTAIN");
    assert_eq!(timeout_json["error"]["uncertain"], true);
    assert_eq!(timeout_json["error"]["retryable"], false);
    assert_eq!(timeout_json["commit"]["state"], "uncertain");
    assert_eq!(
        fs::read_to_string(&log).unwrap().lines().count(),
        1,
        "uncertain write must not be retried automatically"
    );

    let read_timeout = run_bk(
        home,
        &["--json", "--session", "s", "job", "status", "j1"],
        None,
        &[
            ("BK_BA", slow_str.as_str()),
            ("FAKE_LOG", log_str.as_str()),
            ("BK_BA_TIMEOUT_MS", "150"),
        ],
    );
    assert_eq!(read_timeout.code, 7, "stdout={}", read_timeout.stdout);
    let read_json = read_timeout.json();
    assert_eq!(read_json["error"]["code"], "ADAPTER_TIMEOUT");
    assert_eq!(read_json["error"]["uncertain"], false);
    assert_eq!(read_json["commit"]["state"], "none");

    let wait_timeout = run_bk(
        home,
        &["--json", "--session", "s", "job", "wait", "j1"],
        None,
        &[
            ("BK_BA", slow_str.as_str()),
            ("FAKE_LOG", log_str.as_str()),
            ("BK_BA_TIMEOUT_MS", "150"),
        ],
    );
    assert_eq!(wait_timeout.code, 7, "stdout={}", wait_timeout.stdout);
    let wait_json = wait_timeout.json();
    assert_eq!(wait_json["error"]["code"], "WAIT_TIMEOUT");
    assert_eq!(wait_json["error"]["uncertain"], false);
    assert_eq!(wait_json["job_id"], "j1");
    assert_eq!(wait_json["data"]["terminal"], false);
    assert_eq!(wait_json["data"]["timed_out"], true);

    let lost_reply = write_fake_ba(
        temp.path(),
        r#"
printf 'not-json' >&2
exit 1
"#,
    );
    let lost_str = lost_reply.to_string_lossy().into_owned();
    let lost = run_bk(
        home,
        &[
            "--json",
            "--session",
            "s",
            "script",
            script_path.to_str().unwrap(),
        ],
        None,
        &[("BK_BA", lost_str.as_str())],
    );
    assert_eq!(lost.code, 7, "stdout={}", lost.stdout);
    let lost_json = lost.json();
    assert_eq!(lost_json["error"]["code"], "UPSTREAM_REPLY_UNCERTAIN");
    assert_eq!(lost_json["error"]["uncertain"], true);
    assert_eq!(lost_json["commit"]["state"], "uncertain");
}

#[cfg(unix)]
#[test]
fn post_error_result_file_and_job_timeout_semantics_are_preserved() {
    let temp = TempDir::new("mapping");
    let home = temp.path();
    let log = temp.path().join("calls.log");
    let log_str = log.to_string_lossy().into_owned();
    let result_file = temp.path().join("result.json");
    fs::write(&result_file, "\"spilled-value\"").unwrap();
    let result_file_str = result_file.to_string_lossy().into_owned();
    let fake = write_fake_ba(
        temp.path(),
        r#"
echo call >> "$FAKE_LOG"
cat >/dev/null
case " ${FAKE_MODE:-} " in
  *" post_error "*)
    printf '%s\n' '{"result":"moved","summary":{"elapsed_ms":1},"truncated":false,"post":{"error":{"code":"INVALID_STATE","message":"The scene has no camera","failed":"preview"}}}'
    ;;
  *" spill "*)
    printf '{"result":null,"result_file":"%s","result_bytes":18,"truncated":false}\n' "$FAKE_RESULT_FILE"
    ;;
  *" job_wait_running "*)
    printf '{"job_id":"j1","state":"running","timed_out":true,"frames_done":0}\n'
    ;;
  *" job_wait_cancelled "*)
    printf '%s\n' '{"job_id":"j1","state":"cancelled","timed_out":false,"error":{"code":"JOB_CANCELLED","message":"The render was cancelled"}}'
    ;;
  *" job_cancel "*)
    printf '{"job_id":"j1","cancelled":true,"state":"running"}\n'
    ;;
  *" job_status "*)
    printf '{"job_id":"j1","state":"running","frames_done":1}\n'
    ;;
  *)
    printf '{"result":"ok"}\n'
    ;;
esac
"#,
    );
    let fake_str = fake.to_string_lossy().into_owned();
    let script_path = temp.path().join("probe.js");
    fs::write(&script_path, "return 1;").unwrap();

    let post_error = run_bk(
        home,
        &[
            "--json",
            "--session",
            "s",
            "script",
            script_path.to_str().unwrap(),
            "--post",
            "{\"preview\":{\"path\":\"/tmp/never.png\"}}",
        ],
        None,
        &[
            ("BK_BA", fake_str.as_str()),
            ("FAKE_LOG", log_str.as_str()),
            ("FAKE_MODE", "post_error"),
        ],
    );
    assert_eq!(post_error.code, 6, "stdout={}", post_error.stdout);
    let post_json = post_error.json();
    assert_eq!(post_json["ok"], false);
    assert_eq!(post_json["exit_code"], 6);
    assert_eq!(post_json["error"]["code"], "POST_ERROR");
    assert_eq!(
        post_json["error"]["details"]["retry_only_failed_step"],
        true
    );
    assert_eq!(post_json["commit"]["state"], "committed");
    assert_eq!(post_json["preview"]["status"], "failed");
    assert_eq!(post_json["preview"]["error"]["code"], "INVALID_STATE");
    assert_eq!(post_json["data"]["result"], "moved");
    assert_eq!(fs::read_to_string(&log).unwrap().lines().count(), 1);

    let spill = run_bk(
        home,
        &[
            "--json",
            "--session",
            "s",
            "script",
            script_path.to_str().unwrap(),
        ],
        None,
        &[
            ("BK_BA", fake_str.as_str()),
            ("FAKE_LOG", log_str.as_str()),
            ("FAKE_MODE", "spill"),
            ("FAKE_RESULT_FILE", result_file_str.as_str()),
        ],
    );
    let spill_json = assert_ok(&spill, "spilled result");
    assert_eq!(spill_json["data"]["result"], "spilled-value");
    assert_eq!(spill_json["data"]["result_loaded"], true);
    assert_eq!(
        spill_json["data"]["result_file"],
        result_file.display().to_string()
    );

    let wait_running = run_bk(
        home,
        &[
            "--json",
            "--session",
            "s",
            "job",
            "wait",
            "j1",
            "--timeout-ms",
            "0",
        ],
        None,
        &[
            ("BK_BA", fake_str.as_str()),
            ("FAKE_LOG", log_str.as_str()),
            ("FAKE_MODE", "job_wait_running"),
        ],
    );
    let running_json = assert_ok(&wait_running, "job wait timeout");
    assert_eq!(running_json["data"]["timed_out"], true);
    assert_eq!(running_json["data"]["terminal"], false);
    assert_eq!(running_json["data"]["state"], "running");
    assert_eq!(running_json["job_id"], "j1");

    let wait_cancelled = run_bk(
        home,
        &["--json", "--session", "s", "job", "wait", "j1"],
        None,
        &[
            ("BK_BA", fake_str.as_str()),
            ("FAKE_LOG", log_str.as_str()),
            ("FAKE_MODE", "job_wait_cancelled"),
        ],
    );
    let cancelled_json = assert_ok(&wait_cancelled, "job wait cancelled record");
    assert_eq!(cancelled_json["data"]["state"], "cancelled");
    assert_eq!(cancelled_json["data"]["terminal"], true);
    assert_eq!(cancelled_json["data"]["success"], false);
    assert_eq!(cancelled_json["data"]["error"]["code"], "JOB_CANCELLED");

    let cancel = run_bk(
        home,
        &["--json", "--session", "s", "job", "cancel", "j1"],
        None,
        &[
            ("BK_BA", fake_str.as_str()),
            ("FAKE_LOG", log_str.as_str()),
            ("FAKE_MODE", "job_cancel"),
        ],
    );
    let cancel_json = assert_ok(&cancel, "job cancel ack");
    assert_eq!(cancel_json["data"]["acknowledged"], true);
    assert_eq!(cancel_json["data"]["state"], "running");
    assert_eq!(cancel_json["data"]["terminal"], false);
}

#[cfg(unix)]
#[test]
fn job_controls_bypass_writer_lock_and_writers_observe_it() {
    let temp = TempDir::new("lock");
    let home = temp.path();
    let log = temp.path().join("calls.log");
    let log_str = log.to_string_lossy().into_owned();
    let fake = write_fake_ba(
        temp.path(),
        r#"
echo call >> "$FAKE_LOG"
cat >/dev/null
case " $* " in
  *" job.status "*) printf '{"job_id":"j1","state":"running","frames_done":1}\n' ;;
  *) printf '{"result":"ok"}\n' ;;
esac
"#,
    );
    let fake_str = fake.to_string_lossy().into_owned();
    let script_path = temp.path().join("probe.js");
    fs::write(&script_path, "return 1;").unwrap();
    fs::create_dir_all(home.join("locks")).unwrap();
    let lock_path = home.join("locks").join("locked.lock");
    let lock_file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .unwrap();
    lock_file.lock().unwrap();

    let status = run_bk(
        home,
        &["--json", "--session", "locked", "job", "status", "j1"],
        None,
        &[
            ("BK_BA", fake_str.as_str()),
            ("FAKE_LOG", log_str.as_str()),
            ("BK_LOCK_TIMEOUT_MS", "100"),
        ],
    );
    let status_json = assert_ok(&status, "job status bypasses lock");
    assert_eq!(status_json["data"]["state"], "running");

    let blocked = run_bk(
        home,
        &[
            "--json",
            "--session",
            "locked",
            "script",
            script_path.to_str().unwrap(),
        ],
        None,
        &[
            ("BK_BA", fake_str.as_str()),
            ("FAKE_LOG", log_str.as_str()),
            ("BK_LOCK_TIMEOUT_MS", "100"),
        ],
    );
    assert_eq!(blocked.code, 5, "stdout={}", blocked.stdout);
    let blocked_json = blocked.json();
    assert_eq!(blocked_json["error"]["code"], "SESSION_BUSY");
    assert_eq!(
        fs::read_to_string(&log).unwrap().lines().count(),
        1,
        "blocked writer must not call ba"
    );

    lock_file.unlock().unwrap();
}

const LIT_SETUP_SCRIPT: &str = r#"
bpy.ops.mesh.primitive_cube_add({location:[0,0,0]});
const ob = D.objects["Cube"];
ob.name = "Seat_01";
ob.dimensions = [1.5, 0.8, 0.25];
C.view_layer.update();
const mat = D.materials.new("SeatMat");
mat.use_nodes = true;
const bsdf = mat.node_tree.nodes.get("Principled BSDF");
bsdf.inputs.get("Base Color").default_value = [0.8, 0.2, 0.1, 1.0];
ob.data.materials.append(mat);
const cam_data = D.cameras.new("Camera");
const cam = D.objects.new("Camera", cam_data);
C.scene.collection.objects.link(cam);
cam.location = [4,-4,3]; cam.rotation_euler=[1.1,0,0.785]; C.scene.camera = cam;
const ld = D.lights.new("Sun","SUN");
ld.energy = 5;
const light = D.objects.new("Sun", ld);
C.scene.collection.objects.link(light);
light.rotation_euler = [0.5, 0.2, 0.1];
C.view_layer.update();
return {
  dims: [ob.dimensions[0], ob.dimensions[1], ob.dimensions[2]],
  names: (await ba.scene.inspect({})).objects.map(o => o.name),
  light_energy: light.data.energy
};
"#;

const INSPECT_SCRIPT: &str = r#"
const ob = D.objects["Seat_01"];
const sun = D.objects["Sun"];
return {
  names: (await ba.scene.inspect({})).objects.map(o => o.name),
  dims: [ob.dimensions[0], ob.dimensions[1], ob.dimensions[2]],
  location: [ob.location[0], ob.location[1], ob.location[2]],
  light_energy: sun.data.energy,
  light_rotation: [sun.rotation_euler[0], sun.rotation_euler[1], sun.rotation_euler[2]],
  engine: C.scene.render.engine
};
"#;

fn assert_lit_png_contrast(path: &Path) {
    let file = fs::File::open(path).unwrap();
    let decoder = png::Decoder::new(file);
    let mut reader = decoder.read_info().expect("read PNG header");
    let mut buffer = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buffer).expect("decode PNG frame");
    assert_eq!(info.width, 160);
    assert_eq!(info.height, 120);
    let channels = match info.color_type {
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        other => panic!("unexpected PNG color type: {other:?}"),
    };
    let pixels = &buffer[..info.buffer_size()];
    let mut max_channel = 0u8;
    let mut min_channel = 255u8;
    let mut bright_pixels = 0usize;
    let mut unique_colors = std::collections::BTreeSet::new();
    for pixel in pixels.chunks_exact(channels) {
        let rgb = &pixel[..channels.min(3)];
        let pixel_max = *rgb.iter().max().unwrap();
        let pixel_min = *rgb.iter().min().unwrap();
        max_channel = max_channel.max(pixel_max);
        min_channel = min_channel.min(pixel_min);
        if pixel_max >= 32 {
            bright_pixels += 1;
        }
        unique_colors.insert(rgb.to_vec());
    }
    assert!(
        max_channel >= 64,
        "lit CPU render is too dark: max channel {max_channel}/255 at {}",
        path.display()
    );
    assert!(
        max_channel.saturating_sub(min_channel) >= 32,
        "lit CPU render lacks RGB contrast: max={max_channel}, min={min_channel}"
    );
    assert!(
        bright_pixels >= 100,
        "lit CPU render has too few pixels above 32/255: {bright_pixels}"
    );
    assert!(
        unique_colors.len() >= 4,
        "lit CPU render has too few distinct colors: {}",
        unique_colors.len()
    );
}

#[test]
fn real_cpu_workflow_across_shells_with_lighting_and_reopen() {
    if real_ba().is_none() {
        eprintln!("skipping real Baku test: set BK_BA or put ba on PATH");
        return;
    }
    let temp = TempDir::new("real-flow");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let mut cleanup = SessionCleanup {
        home: home.clone(),
        sessions: vec!["flow".to_string()],
    };
    let envs = [("BAKU_GPU", "0")];

    let doctor = run_bk(&home, &["--json", "doctor"], None, &envs);
    let doctor_json = assert_ok(&doctor, "doctor");
    assert_eq!(doctor_json["data"]["ba"]["available"], true);
    assert_eq!(doctor_json["data"]["version"]["version"], "0.7.5");
    assert_eq!(doctor_json["data"]["version"]["matches"], true);
    assert_eq!(doctor_json["data"]["devices"]["cpu"]["available"], true);
    assert!(
        doctor_json["data"]["disk"]["available_bytes"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );
    assert!(doctor_json["data"]["missing_capabilities"].is_array());
    if doctor_json["data"]["devices"]["gpu"]["available"] == Value::Bool(false) {
        let missing = doctor_json["data"]["missing_capabilities"]
            .as_array()
            .unwrap();
        assert!(missing.iter().any(|item| item["name"] == "gpu_rendering"));
    }

    let use_session = run_bk(&home, &["--json", "session", "use", "flow"], None, &envs);
    assert_ok(&use_session, "session use flow");
    let before = run_bk(&home, &["--json", "session", "list"], None, &envs);
    let before_json = assert_ok(&before, "session list before start");
    assert_eq!(before_json["data"]["selected"], "flow");
    assert_eq!(before_json["data"]["selected_source"], "persisted");
    assert_eq!(before_json["data"]["sessions"], serde_json::json!([]));

    let reset = run_bk(
        &home,
        &[
            "--json",
            "session",
            "reset",
            "--width",
            "160",
            "--height",
            "120",
            "--samples",
            "2",
        ],
        None,
        &envs,
    );
    let reset_json = assert_ok(&reset, "session reset via persisted selection");
    assert_eq!(reset_json["session"], "flow");
    assert_eq!(reset_json["data"]["resolution"][0], 160);
    assert_eq!(reset_json["data"]["resolution"][1], 120);

    let setup_path = temp.path().join("setup.js");
    fs::write(&setup_path, LIT_SETUP_SCRIPT).unwrap();
    let setup = run_bk(
        &home,
        &["--json", "script", setup_path.to_str().unwrap()],
        None,
        &envs,
    );
    let setup_json = assert_ok(&setup, "setup script");
    approx(
        &setup_json["data"]["result"]["dims"],
        &[1.5, 0.8, 0.25],
        "setup dims",
    );
    assert_eq!(setup_json["data"]["result"]["light_energy"], 5.0);
    let names = setup_json["data"]["result"]["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert!(names.contains(&"Seat_01".to_string()));
    assert!(names.contains(&"Camera".to_string()));
    assert!(names.contains(&"Sun".to_string()));

    let snapshot = run_bk(
        &home,
        &[
            "--json",
            "snapshot",
            "save",
            "--name",
            "base",
            "--note",
            "before move",
        ],
        None,
        &envs,
    );
    let snapshot_json = assert_ok(&snapshot, "snapshot save");
    assert_eq!(snapshot_json["data"]["name"], "base");
    assert_eq!(snapshot_json["data"]["kind"], "temporary_snapshot");
    assert_eq!(snapshot_json["data"]["durable"], false);
    assert_eq!(snapshot_json["data"]["temporary"], true);
    let snapshot_path = PathBuf::from(snapshot_json["data"]["path"].as_str().unwrap());
    assert!(snapshot_path.is_file());
    assert!(snapshot_path.starts_with(home.join("runtime").join("scratch")));

    let edit_path = temp.path().join("edit.js");
    fs::write(
        &edit_path,
        "D.objects[\"Seat_01\"].location=[2,0,0]; return [D.objects[\"Seat_01\"].location[0], D.objects[\"Seat_01\"].location[1], D.objects[\"Seat_01\"].location[2]];",
    )
    .unwrap();
    let edit = run_bk(
        &home,
        &["--json", "script", edit_path.to_str().unwrap()],
        None,
        &envs,
    );
    let edit_json = assert_ok(&edit, "edit script");
    approx(
        &edit_json["data"]["result"],
        &[2.0, 0.0, 0.0],
        "edit location",
    );

    let diff = run_bk(
        &home,
        &["--json", "snapshot", "diff", "--name", "base"],
        None,
        &envs,
    );
    let diff_json = assert_ok(&diff, "snapshot diff");
    let changed_objects = diff_json["data"]["objects"]["changed"].as_array().unwrap();
    assert!(changed_objects.iter().any(|value| value == "Seat_01"));

    let restore = run_bk(
        &home,
        &["--json", "snapshot", "restore", "--name", "base"],
        None,
        &envs,
    );
    let restore_json = assert_ok(&restore, "snapshot restore");
    assert_eq!(restore_json["commit"]["state"], "committed");

    let inspect_path = temp.path().join("inspect.js");
    fs::write(&inspect_path, INSPECT_SCRIPT).unwrap();
    let inspect = run_bk(
        &home,
        &["--json", "script", inspect_path.to_str().unwrap()],
        None,
        &envs,
    );
    let inspect_json = assert_ok(&inspect, "inspect after restore (fresh shell)");
    approx(
        &inspect_json["data"]["result"]["dims"],
        &[1.5, 0.8, 0.25],
        "restored dims",
    );
    approx(
        &inspect_json["data"]["result"]["location"],
        &[0.0, 0.0, 0.0],
        "restored location",
    );
    let inspected_names = inspect_json["data"]["result"]["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert!(inspected_names.contains(&"Seat_01".to_string()));
    assert!(inspected_names.contains(&"Sun".to_string()));
    assert_eq!(inspect_json["data"]["result"]["light_energy"], 5.0);

    let edit = run_bk(
        &home,
        &["--json", "script", edit_path.to_str().unwrap()],
        None,
        &envs,
    );
    assert_ok(&edit, "edit again before render");

    let render_path = temp.path().join("lit-render.png");
    let render = run_bk(
        &home,
        &[
            "--json",
            "render",
            "--path",
            render_path.to_str().unwrap(),
            "--width",
            "160",
            "--height",
            "120",
            "--samples",
            "8",
        ],
        None,
        &envs,
    );
    let render_json = assert_ok(&render, "CPU render");
    assert_eq!(render_json["preview"]["status"], "succeeded");
    assert_eq!(
        render_json["preview"]["path"],
        render_path.display().to_string()
    );
    assert_eq!(render_json["preview"]["width"], 160);
    assert_eq!(render_json["preview"]["height"], 120);
    assert_eq!(render_json["data"]["engine"], "CYCLES");
    assert_eq!(render_json["data"]["device"], "CPU");
    assert_eq!(render_json["data"]["state"], "succeeded");
    assert!(render_json["job_id"]
        .as_str()
        .is_some_and(|id| !id.is_empty()));
    assert!(render_path.is_file());
    assert_lit_png_contrast(&render_path);

    let after_render = run_bk(
        &home,
        &["--json", "script", inspect_path.to_str().unwrap()],
        None,
        &envs,
    );
    let after_json = assert_ok(&after_render, "inspect after render");
    assert_eq!(
        after_json["data"]["result"]["light_energy"], 5.0,
        "render must not change user lighting"
    );
    approx(
        &after_json["data"]["result"]["light_rotation"],
        &[0.5, 0.2, 0.1],
        "light rotation after render",
    );
    assert_eq!(
        after_json["data"]["result"]["engine"], "BLENDER_EEVEE",
        "render overrides must be restored"
    );

    let blend_path = temp.path().join("flow.blend");
    let save = run_bk(
        &home,
        &["--json", "session", "save", blend_path.to_str().unwrap()],
        None,
        &envs,
    );
    let save_json = assert_ok(&save, "session save");
    assert_eq!(save_json["data"]["path"], blend_path.display().to_string());
    assert_eq!(save_json["data"]["kind"], "durable_blend");
    assert_eq!(save_json["data"]["durable"], true);
    assert_eq!(save_json["data"]["temporary"], false);
    assert!(save_json["data"]["bytes"].as_u64().unwrap_or(0) > 0);
    assert!(blend_path.is_file());

    let info = run_bk(&home, &["--json", "session", "info"], None, &envs);
    let info_json = assert_ok(&info, "session info");
    assert_eq!(
        info_json["data"]["filepath"],
        blend_path.display().to_string()
    );
    assert_eq!(info_json["data"]["dirty"], false);

    let close = run_bk(&home, &["--json", "session", "close"], None, &envs);
    let close_json = assert_ok(&close, "session close");
    assert_eq!(close_json["data"]["closed"], true);
    assert_eq!(close_json["data"]["bye"], true);
    cleanup.sessions.clear();

    let list_closed = run_bk(&home, &["--json", "session", "list"], None, &envs);
    let list_closed_json = assert_ok(&list_closed, "session list after close");
    assert_eq!(list_closed_json["data"]["sessions"], serde_json::json!([]));

    let info_closed = run_bk(&home, &["--json", "session", "info"], None, &envs);
    assert_eq!(info_closed.code, 5, "reconnect must not start");
    let info_closed_json = info_closed.json();
    assert_eq!(info_closed_json["error"]["code"], "SESSION_NOT_RUNNING");
    assert_eq!(info_closed_json["commit"]["state"], "none");

    let script_closed = run_bk(
        &home,
        &["--json", "script", setup_path.to_str().unwrap()],
        None,
        &envs,
    );
    assert_eq!(script_closed.code, 5, "script reconnect must not start");
    assert_eq!(script_closed.json()["error"]["code"], "SESSION_NOT_RUNNING");
    let list_after_failed_reconnect = run_bk(&home, &["--json", "session", "list"], None, &envs);
    assert_eq!(
        assert_ok(&list_after_failed_reconnect, "list after failed reconnect")["data"]["sessions"],
        serde_json::json!([])
    );

    let open = run_bk(
        &home,
        &["--json", "session", "open", blend_path.to_str().unwrap()],
        None,
        &envs,
    );
    let open_json = assert_ok(&open, "session open");
    assert_eq!(open_json["data"]["path"], blend_path.display().to_string());
    cleanup.sessions.push("flow".to_string());

    let reopened = run_bk(
        &home,
        &["--json", "script", inspect_path.to_str().unwrap()],
        None,
        &envs,
    );
    let reopened_json = assert_ok(&reopened, "inspect after reopen");
    approx(
        &reopened_json["data"]["result"]["dims"],
        &[1.5, 0.8, 0.25],
        "reopened dims",
    );
    approx(
        &reopened_json["data"]["result"]["location"],
        &[2.0, 0.0, 0.0],
        "reopened location",
    );
    assert_eq!(reopened_json["data"]["result"]["light_energy"], 5.0);
    let reopened_names = reopened_json["data"]["result"]["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert!(reopened_names.contains(&"Seat_01".to_string()));
    assert_eq!(
        reopened_json["data"]["result"]["names"],
        setup_json["data"]["result"]["names"]
    );

    let close = run_bk(&home, &["--json", "session", "close"], None, &envs);
    assert_ok(&close, "final close");
    cleanup.sessions.clear();
}

#[test]
fn real_post_error_spill_and_rollback_failure_controls() {
    if real_ba().is_none() {
        eprintln!("skipping real Baku test: set BK_BA or put ba on PATH");
        return;
    }
    let temp = TempDir::new("real-errors");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let cleanup = SessionCleanup {
        home: home.clone(),
        sessions: vec!["p".to_string()],
    };
    let envs = [("BAKU_GPU", "0")];

    let reset = run_bk(
        &home,
        &[
            "--json",
            "--session",
            "p",
            "session",
            "reset",
            "--width",
            "64",
            "--height",
            "64",
            "--samples",
            "1",
        ],
        None,
        &envs,
    );
    assert_ok(&reset, "reset p");

    let move_path = temp.path().join("move.js");
    fs::write(
        &move_path,
        r#"
bpy.ops.mesh.primitive_cube_add({location:[0,0,0]});
const ob = D.objects["Cube"];
ob.name = "Mover";
ob.location = [0,0,0];
ob.location[0] = ob.location[0] + 1;
return "moved";
"#,
    )
    .unwrap();
    let preview_path = temp.path().join("missing-camera.png");
    let post = run_bk(
        &home,
        &[
            "--json",
            "--session",
            "p",
            "script",
            move_path.to_str().unwrap(),
            "--post",
            &format!(
                "{{\"preview\":{{\"path\":\"{}\"}}}}",
                preview_path.display()
            ),
        ],
        None,
        &envs,
    );
    assert_eq!(post.code, 6, "stdout={}", post.stdout);
    let post_json = post.json();
    assert_eq!(post_json["ok"], false);
    assert_eq!(post_json["exit_code"], 6);
    assert_eq!(post_json["error"]["code"], "POST_ERROR");
    assert_eq!(post_json["error"]["details"]["failed"], "preview");
    assert_eq!(
        post_json["error"]["details"]["retry_only_failed_step"],
        true
    );
    assert_eq!(post_json["commit"]["state"], "committed");
    assert_eq!(post_json["preview"]["status"], "failed");
    assert_eq!(post_json["preview"]["error"]["code"], "INVALID_STATE");
    assert_eq!(post_json["data"]["result"], "moved");
    assert!(!preview_path.exists());

    let inline = run_bk(
        &home,
        &["--json", "--session", "p", "script", "-", "--params", "{}"],
        Some("return D.objects[\"Mover\"].location[0];"),
        &envs,
    );
    let inline_json = assert_ok(&inline, "read after post.error");
    assert_eq!(
        inline_json["data"]["result"], 1.0,
        "edit ran once, not twice"
    );

    let spill_path = temp.path().join("spill.js");
    fs::write(&spill_path, "return \"x\".repeat(40000);").unwrap();
    let spill = run_bk(
        &home,
        &[
            "--json",
            "--session",
            "p",
            "script",
            spill_path.to_str().unwrap(),
        ],
        None,
        &envs,
    );
    let spill_json = assert_ok(&spill, "real spilled result");
    assert_eq!(spill_json["data"]["result"].as_str().unwrap().len(), 40000);
    assert_eq!(spill_json["data"]["result_loaded"], true);
    assert_eq!(spill_json["data"]["truncated"], false);
    let result_file = spill_json["data"]["result_file"].as_str().unwrap();
    assert!(Path::new(result_file).is_file());
    assert!(Path::new(result_file).starts_with(home.join("runtime").join("scratch")));

    let fail_path = temp.path().join("fail.js");
    fs::write(
        &fail_path,
        "D.objects[\"Mover\"].location=[9,0,0];\nthrow new Error(\"boom\");",
    )
    .unwrap();
    let fail = run_bk(
        &home,
        &[
            "--json",
            "--session",
            "p",
            "script",
            fail_path.to_str().unwrap(),
        ],
        None,
        &envs,
    );
    assert_eq!(fail.code, 1, "stdout={}", fail.stdout);
    let fail_json = fail.json();
    assert_eq!(fail_json["ok"], false);
    assert_eq!(fail_json["error"]["code"], "SCRIPT_ERROR");
    assert_eq!(fail_json["commit"]["state"], "rolled_back");
    assert_eq!(fail_json["error"]["details"]["rolled_back"], true);

    let after_fail = run_bk(
        &home,
        &["--json", "--session", "p", "script", "-", "--params", "{}"],
        Some("return D.objects[\"Mover\"].location[0];"),
        &envs,
    );
    let after_json = assert_ok(&after_fail, "read after rollback");
    assert_eq!(after_json["data"]["result"], 1.0);

    let close = run_bk(
        &home,
        &["--json", "--session", "p", "session", "close"],
        None,
        &envs,
    );
    assert_ok(&close, "close p");
    let _ = cleanup;
}

#[test]
fn real_background_job_timeout_cancel_isolation_and_lock_bypass() {
    if real_ba().is_none() {
        eprintln!("skipping real Baku test: set BK_BA or put ba on PATH");
        return;
    }
    let temp = TempDir::new("real-jobs");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let cleanup = SessionCleanup {
        home: home.clone(),
        sessions: vec!["jobs".to_string(), "other".to_string()],
    };
    let envs = [("BAKU_GPU", "0")];

    let reset = run_bk(
        &home,
        &[
            "--json",
            "--session",
            "jobs",
            "session",
            "reset",
            "--width",
            "320",
            "--height",
            "240",
            "--samples",
            "4",
        ],
        None,
        &envs,
    );
    assert_ok(&reset, "reset jobs");
    let setup_path = temp.path().join("setup.js");
    fs::write(&setup_path, LIT_SETUP_SCRIPT).unwrap();
    let setup = run_bk(
        &home,
        &[
            "--json",
            "--session",
            "jobs",
            "script",
            setup_path.to_str().unwrap(),
        ],
        None,
        &envs,
    );
    assert_ok(&setup, "setup jobs");

    let bg_path = temp.path().join("jobs.png");
    let bg = run_bk(
        &home,
        &[
            "--json",
            "--session",
            "jobs",
            "render",
            "--background",
            "--path",
            bg_path.to_str().unwrap(),
            "--width",
            "320",
            "--height",
            "240",
            "--samples",
            "1024",
        ],
        None,
        &envs,
    );
    let bg_json = assert_ok(&bg, "background render submit");
    let job_id = bg_json["job_id"].as_str().unwrap().to_string();
    assert!(!job_id.is_empty());
    assert_eq!(bg_json["session"], "jobs");
    assert_eq!(bg_json["preview"]["status"], "pending");
    assert!(bg_json["data"]["state"] == "queued" || bg_json["data"]["state"] == "running");

    let mut running_seen = false;
    for _ in 0..100 {
        let probe = run_bk(
            &home,
            &["--json", "--session", "jobs", "job", "status", &job_id],
            None,
            &envs,
        );
        let probe_json = assert_ok(&probe, "poll job until running");
        if probe_json["data"]["state"] == "running" {
            running_seen = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(running_seen, "background job did not reach running state");

    fs::create_dir_all(home.join("locks")).unwrap();
    let lock_file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(home.join("locks").join("jobs.lock"))
        .unwrap();
    lock_file.lock().unwrap();

    let status = run_bk(
        &home,
        &["--json", "--session", "jobs", "job", "status", &job_id],
        None,
        &[("BAKU_GPU", "0"), ("BK_LOCK_TIMEOUT_MS", "100")],
    );
    let status_json = assert_ok(&status, "job status while writer lock held");
    assert_eq!(status_json["job_id"], job_id);
    assert_eq!(status_json["data"]["terminal"], false);
    assert!(status_json["data"]["state"] == "queued" || status_json["data"]["state"] == "running");

    let wait_zero = run_bk(
        &home,
        &[
            "--json",
            "--session",
            "jobs",
            "job",
            "wait",
            &job_id,
            "--timeout-ms",
            "0",
        ],
        None,
        &[("BAKU_GPU", "0"), ("BK_LOCK_TIMEOUT_MS", "100")],
    );
    let wait_zero_json = assert_ok(&wait_zero, "job wait timeout 0");
    assert_eq!(wait_zero_json["data"]["timed_out"], true);
    assert_eq!(wait_zero_json["data"]["terminal"], false);
    assert!(
        wait_zero_json["data"]["state"] == "queued" || wait_zero_json["data"]["state"] == "running"
    );

    let other_reset = run_bk(
        &home,
        &[
            "--json",
            "--session",
            "other",
            "session",
            "reset",
            "--width",
            "64",
            "--height",
            "64",
            "--samples",
            "1",
        ],
        None,
        &envs,
    );
    assert_ok(&other_reset, "other session works while job runs");
    let other_cube = run_bk(
        &home,
        &[
            "--json",
            "--session",
            "other",
            "script",
            "-",
            "--params",
            "{}",
        ],
        Some(
            "bpy.ops.mesh.primitive_cube_add({location:[0,0,0]}); return D.objects[\"Cube\"].name;",
        ),
        &envs,
    );
    let other_cube_json = assert_ok(&other_cube, "script in other session while job runs");
    assert_eq!(other_cube_json["data"]["result"], "Cube");

    let cancel = run_bk(
        &home,
        &["--json", "--session", "jobs", "job", "cancel", &job_id],
        None,
        &[("BAKU_GPU", "0"), ("BK_LOCK_TIMEOUT_MS", "100")],
    );
    let cancel_json = assert_ok(&cancel, "job cancel while writer lock held");
    assert_eq!(cancel_json["job_id"], job_id);
    assert_eq!(cancel_json["data"]["acknowledged"], true);
    assert_eq!(cancel_json["data"]["terminal"], false);

    let blocked = run_bk(
        &home,
        &[
            "--json",
            "--session",
            "jobs",
            "snapshot",
            "save",
            "--name",
            "blocked",
        ],
        None,
        &[("BAKU_GPU", "0"), ("BK_LOCK_TIMEOUT_MS", "100")],
    );
    assert_eq!(blocked.code, 5, "stdout={}", blocked.stdout);
    assert_eq!(blocked.json()["error"]["code"], "SESSION_BUSY");
    lock_file.unlock().unwrap();

    let terminal_wait = run_bk(
        &home,
        &[
            "--json",
            "--session",
            "jobs",
            "job",
            "wait",
            &job_id,
            "--timeout-ms",
            "10000",
        ],
        None,
        &envs,
    );
    let terminal_json = assert_ok(&terminal_wait, "job wait after cancel");
    assert_eq!(terminal_json["data"]["terminal"], true);
    assert_eq!(terminal_json["data"]["state"], "cancelled");
    assert_eq!(terminal_json["data"]["success"], false);
    assert_eq!(terminal_json["data"]["error"]["code"], "JOB_CANCELLED");

    let status_after = run_bk(
        &home,
        &["--json", "--session", "jobs", "job", "status", &job_id],
        None,
        &envs,
    );
    let status_after_json = assert_ok(&status_after, "job status terminal");
    assert_eq!(status_after_json["data"]["terminal"], true);
    assert_eq!(status_after_json["data"]["state"], "cancelled");

    let failed_render_path = temp.path().join("no-camera.png");
    let failed_render = run_bk(
        &home,
        &[
            "--json",
            "--session",
            "other",
            "render",
            "--path",
            failed_render_path.to_str().unwrap(),
            "--width",
            "64",
            "--height",
            "64",
            "--samples",
            "1",
        ],
        None,
        &envs,
    );
    assert_eq!(failed_render.code, 5, "stdout={}", failed_render.stdout);
    let failed_json = failed_render.json();
    assert_eq!(failed_json["ok"], false);
    assert_eq!(failed_json["error"]["code"], "INVALID_STATE");
    assert_eq!(failed_json["commit"]["state"], "none");
    assert_eq!(failed_json["preview"]["status"], "failed");
    assert!(failed_json["job_id"]
        .as_str()
        .is_some_and(|id| !id.is_empty()));
    assert!(!failed_render_path.exists());

    let close_jobs = run_bk(
        &home,
        &["--json", "--session", "jobs", "session", "close"],
        None,
        &envs,
    );
    assert_ok(&close_jobs, "close jobs");
    let close_other = run_bk(
        &home,
        &["--json", "--session", "other", "session", "close"],
        None,
        &envs,
    );
    assert_ok(&close_other, "close other");
    let _ = cleanup;
}
