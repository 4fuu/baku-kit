use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        loop {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("bk-{}-{id}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("creating {label} directory: {e}"),
            }
        }
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Run {
    fn json(&self) -> Value {
        serde_json::from_str(self.stdout.trim()).unwrap_or_else(|err| {
            panic!(
                "stdout is not one JSON result: {err}\nstdout={}\nstderr={}",
                self.stdout, self.stderr
            )
        })
    }
}

fn run_bk(home: &Path, args: &[&str], stdin: Option<&str>, envs: &[(&str, &str)]) -> Run {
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
    Run {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn ok(run: Run) -> Value {
    let json = run.json();
    assert_eq!(
        run.code, 0,
        "expected ok exit 0: json={json} stderr={}",
        run.stderr
    );
    assert_eq!(json["schema"], "bk.result/1");
    assert_eq!(json["ok"], true, "{json}");
    assert_eq!(json["exit_code"], 0);
    json
}

fn error(run: Run, exit: i32, code: &str) -> Value {
    assert_eq!(
        run.code, exit,
        "expected exit {exit}: stdout={} stderr={}",
        run.stdout, run.stderr
    );
    let json = run.json();
    assert_eq!(json["schema"], "bk.result/1");
    assert_eq!(json["ok"], false);
    assert_eq!(json["exit_code"], exit);
    assert_eq!(json["error"]["code"], code, "{json}");
    json
}

fn approx(actual: &Value, expected: &[f64]) {
    let array = actual.as_array().expect("array");
    assert_eq!(array.len(), expected.len());
    for (index, wanted) in expected.iter().enumerate() {
        let got = array[index].as_f64().unwrap();
        assert!((got - wanted).abs() < 1e-4, "[{index}] {got} != {wanted}");
    }
}

fn pinned_ba() -> &'static PathBuf {
    static BA: OnceLock<PathBuf> = OnceLock::new();
    BA.get_or_init(|| {
        let candidate = std::env::var_os("BK_BA")
            .map(PathBuf::from)
            .filter(|path| path.is_file())
            .or_else(|| {
                let paths = std::env::var_os("PATH")?;
                std::env::split_paths(&paths)
                    .map(|dir| dir.join("ba"))
                    .find(|path| path.is_file())
            });
        let Some(path) = candidate else {
            panic!(
                "release gate: Baku v0.7.5 is required via BK_BA or PATH; no ba executable found"
            );
        };
        let output = Command::new(&path)
            .arg("--version")
            .output()
            .unwrap_or_else(|err| panic!("release gate: could not run {}: {err}", path.display()));
        let text = String::from_utf8_lossy(&output.stdout);
        if !output.status.success() || text.split_whitespace().nth(1) != Some("0.7.5") {
            panic!(
                "release gate: requires pinned Baku v0.7.5, found {:?} (status {:?})",
                text.trim(),
                output.status.code()
            );
        }
        path
    })
}

fn real_run(home: &Path, args: &[&str], stdin: Option<&str>, extra: &[(&str, &str)]) -> Run {
    let ba = pinned_ba().to_string_lossy().into_owned();
    let mut envs: Vec<(&str, &str)> = vec![("BAKU_GPU", "0"), ("BK_BA", &ba)];
    envs.extend_from_slice(extra);
    run_bk(home, args, stdin, &envs)
}

fn real_ok(home: &Path, args: &[&str], stdin: Option<&str>) -> Value {
    ok(real_run(home, args, stdin, &[]))
}

fn real_err(home: &Path, args: &[&str], stdin: Option<&str>, exit: i32, code: &str) -> Value {
    error(real_run(home, args, stdin, &[]), exit, code)
}

fn real_session_run(
    home: &Path,
    session: &str,
    rest: &[&str],
    stdin: Option<&str>,
    extra: &[(&str, &str)],
) -> Run {
    let mut args = vec!["--json", "--session", session];
    args.extend_from_slice(rest);
    real_run(home, &args, stdin, extra)
}

fn real_session(home: &Path, session: &str, rest: &[&str]) -> Value {
    ok(real_session_run(home, session, rest, None, &[]))
}

fn real_session_err(home: &Path, session: &str, rest: &[&str], exit: i32, code: &str) -> Value {
    error(real_session_run(home, session, rest, None, &[]), exit, code)
}

struct Cleanup {
    home: PathBuf,
    ba: PathBuf,
    sessions: Vec<&'static str>,
}

impl Cleanup {
    fn new(home: &Path, sessions: &[&'static str]) -> Self {
        Self {
            home: home.to_path_buf(),
            ba: pinned_ba().clone(),
            sessions: sessions.to_vec(),
        }
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        for session in &self.sessions {
            let _ = Command::new(env!("CARGO_BIN_EXE_bk"))
                .args(["--session", session, "session", "close"])
                .env("BK_HOME", &self.home)
                .env("BK_BA", &self.ba)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

fn write_file(dir: &Path, name: &str, body: &str) -> String {
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    path.to_string_lossy().into_owned()
}

#[cfg(unix)]
fn fake_ba(dir: &Path, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!("fake-ba-{id}.sh"));
    fs::write(&path, format!("#!/bin/sh\nset -u\n{body}\n")).unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
    path.to_string_lossy().into_owned()
}

#[cfg(unix)]
fn fake_run(
    home: &Path,
    args: &[&str],
    stdin: Option<&str>,
    fake: &str,
    extra: &[(&str, &str)],
) -> Run {
    let mut envs: Vec<(&str, &str)> = vec![("BK_BA", fake)];
    envs.extend_from_slice(extra);
    run_bk(home, args, stdin, &envs)
}

#[cfg(unix)]
fn fake_ok(
    home: &Path,
    args: &[&str],
    stdin: Option<&str>,
    fake: &str,
    extra: &[(&str, &str)],
) -> Value {
    ok(fake_run(home, args, stdin, fake, extra))
}

#[cfg(unix)]
fn fake_err(
    home: &Path,
    args: &[&str],
    stdin: Option<&str>,
    fake: &str,
    extra: &[(&str, &str)],
    exit: i32,
    code: &str,
) -> Value {
    error(fake_run(home, args, stdin, fake, extra), exit, code)
}

#[test]
fn cli_reserves_json_for_output_requires_positionals_and_accepts_negative_steps() {
    let temp = TempDir::new("cli");
    let home = temp.path();
    for args in [
        &["--json"][..],
        &["--json", "script"],
        &["--json", "session", "open"],
        &["--json", "session", "save"],
        &["--json", "job", "status"],
        &["--json", "session", "use"],
    ] {
        let json = error(run_bk(home, args, None, &[]), 2, "USAGE_ERROR");
        assert_eq!(json["error"]["uncertain"], false);
    }
    let help = run_bk(home, &["--help"], None, &[]);
    assert_eq!(help.code, 0);
    assert!(help.stdout.contains("--json") && !help.stdout.contains("input-json"));

    #[cfg(unix)]
    {
        let log = temp.path().join("calls.log");
        let log_str = log.to_string_lossy().into_owned();
        let fake = fake_ba(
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
  *" snapshot.restore "*) printf '{"name":"base","object_count":1}\n' ;;
  *" session.save "*) printf '%s\n' '{"accepted":true,"background":true,"job_id":"job-queued-save","state":"queued"}' ;;
  *" script.run "*) printf '%s\n' '{"accepted":true,"background":true,"job_id":"job-queued-script","state":"queued"}' ;;
  *) printf '{"result":"ok"}\n' ;;
esac
"#,
        );
        let envs = [("FAKE_LOG", log_str.as_str())];

        let restored = fake_ok(
            home,
            &[
                "--json",
                "--session",
                "s",
                "snapshot",
                "restore",
                "--steps",
                "-1",
            ],
            None,
            &fake,
            &envs,
        );
        assert_eq!(restored["data"]["name"], "base");
        let log_text = fs::read_to_string(&log).unwrap();
        let restore_block = log_text
            .split("---END---")
            .find(|block| block.contains("snapshot.restore"))
            .unwrap();
        let stdin_json: Value = restore_block
            .split("STDIN:\n")
            .nth(1)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(stdin_json["steps"], -1);

        let save_path = temp.path().join("out.blend");
        let queued_save = fake_err(
            home,
            &[
                "--json",
                "--session",
                "s",
                "session",
                "save",
                save_path.to_str().unwrap(),
            ],
            None,
            &fake,
            &envs,
            5,
            "UNEXPECTED_QUEUED_RECEIPT",
        );
        assert_eq!(queued_save["commit"]["state"], "none");
        assert_ne!(queued_save["data"]["durable"], true);
        assert_eq!(queued_save["job_id"], "job-queued-save");

        let script_path = write_file(temp.path(), "probe.js", "return 1;");
        let queued_script = fake_err(
            home,
            &["--json", "--session", "s", "script", &script_path],
            None,
            &fake,
            &envs,
            5,
            "UNEXPECTED_QUEUED_RECEIPT",
        );
        assert_ne!(queued_script["commit"]["state"], "committed");
        assert_eq!(queued_script["job_id"], "job-queued-script");

        fake_err(
            home,
            &[
                "--json",
                "--session",
                "s",
                "script",
                &script_path,
                "--background",
            ],
            None,
            &fake,
            &envs,
            2,
            "USAGE_ERROR",
        );
        let conflict = fake_err(
            home,
            &["--json", "--session", "s", "script", "-", "--params", "-"],
            Some("return 1;"),
            &fake,
            &envs,
            2,
            "STDIN_CONFLICT",
        );
        assert_eq!(conflict["commit"]["state"], "none");
        fake_err(
            home,
            &[
                "--json",
                "--session",
                "s",
                "script",
                &script_path,
                "--params",
                "-",
                "--post",
                "-",
            ],
            Some("{}"),
            &fake,
            &envs,
            2,
            "STDIN_CONFLICT",
        );
    }
}

#[cfg(unix)]
#[test]
fn deadline_covers_pipes_and_mutation_replies_classify_lost_silent_and_rollback() {
    let temp = TempDir::new("limits");
    let home = temp.path();
    let script = write_file(temp.path(), "probe.js", "return 1;");
    let log = temp.path().join("calls.log");
    let log_str = log.to_string_lossy().into_owned();

    let slow = fake_ba(temp.path(), "echo call >> \"$FAKE_LOG\"\nexec sleep 5");
    let timeout = fake_err(
        home,
        &["--json", "--session", "s", "script", &script],
        None,
        &slow,
        &[("FAKE_LOG", &log_str), ("BK_BA_TIMEOUT_MS", "150")],
        7,
        "TIMEOUT_UNCERTAIN",
    );
    assert_eq!(timeout["error"]["uncertain"], true);
    assert_eq!(timeout["commit"]["state"], "uncertain");
    assert_eq!(fs::read_to_string(&log).unwrap().lines().count(), 1);

    let inherited = fake_ba(
        temp.path(),
        "(sleep 1) &\nprintf '{\"ok\":true}\\n'\nexit 0",
    );
    let started = Instant::now();
    let pipe_timeout = fake_err(
        home,
        &["--json", "--session", "s", "script", &script],
        None,
        &inherited,
        &[("BK_BA_TIMEOUT_MS", "50")],
        7,
        "TIMEOUT_UNCERTAIN",
    );
    assert!(
        started.elapsed() < Duration::from_millis(600),
        "deadline did not cover pipes: {:?}",
        started.elapsed()
    );
    assert_eq!(pipe_timeout["commit"]["state"], "uncertain");

    let noisy = fake_ba(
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
    let limit = fake_err(
        home,
        &["--json", "--session", "s", "script", &script],
        None,
        &noisy,
        &[("BK_BA_MAX_OUTPUT_BYTES", "512")],
        7,
        "OUTPUT_LIMIT_UNCERTAIN",
    );
    assert_eq!(limit["commit"]["state"], "uncertain");

    let cases: [(&str, i32, &str, bool, &str, bool); 6] = [
        (
            r#"cat >/dev/null
printf '%s\n' '{"error":{"code":"CONNECTION_ERROR","message":"daemon closed the socket before responding","details":{"session":"s","command":"script.run","retried":false},"retryable":false},"ok":false}' >&2
exit 1"#,
            7,
            "CONNECTION_ERROR",
            true,
            "uncertain",
            false,
        ),
        (
            r#"cat >/dev/null
printf '%s\n' '{"error":{"code":"CONNECTION_ERROR","message":"the daemon stopped responding: nothing for 30 s without a keepalive","details":{"session":"s","pid":1,"command":"script.run","silent_ms":30000},"retryable":false},"ok":false}' >&2
exit 1"#,
            7,
            "CONNECTION_ERROR",
            true,
            "uncertain",
            false,
        ),
        (
            r#"cat >/dev/null
printf '%s\n' '{"error":{"code":"CONNECTION_ERROR","details":{"session":"s"},"message":"session '\''s'\'' is not running (and --no-start was passed)","retryable":true},"ok":false}' >&2
exit 1"#,
            5,
            "SESSION_NOT_RUNNING",
            false,
            "none",
            false,
        ),
        (
            r#"cat >/dev/null
printf '%s\n' '{"error":{"code":"SCRIPT_ERROR","message":"boom","details":{"rolled_back":true},"retryable":false},"ok":false}' >&2
exit 1"#,
            1,
            "SCRIPT_ERROR",
            false,
            "rolled_back",
            false,
        ),
        (
            r#"cat >/dev/null
printf '%s\n' '{"error":{"code":"SCRIPT_ERROR","message":"boom","details":{},"retryable":false},"ok":false}' >&2
exit 1"#,
            7,
            "SCRIPT_ERROR",
            true,
            "uncertain",
            false,
        ),
        (
            "cat >/dev/null\nexit 0",
            7,
            "UPSTREAM_REPLY_UNCERTAIN",
            true,
            "uncertain",
            false,
        ),
    ];
    for (body, exit, code, uncertain, commit, retryable) in cases {
        let fake = fake_ba(temp.path(), body);
        let json = fake_err(
            home,
            &["--json", "--session", "s", "script", &script],
            None,
            &fake,
            &[],
            exit,
            code,
        );
        assert_eq!(json["error"]["uncertain"], uncertain);
        assert_eq!(json["commit"]["state"], commit);
        assert_eq!(json["error"]["retryable"], retryable);
    }

    let read_timeout = error(
        fake_run(
            home,
            &["--json", "--session", "s", "job", "status", "j1"],
            None,
            &slow,
            &[("FAKE_LOG", &log_str), ("BK_BA_TIMEOUT_MS", "150")],
        ),
        7,
        "ADAPTER_TIMEOUT",
    );
    assert_eq!(read_timeout["error"]["uncertain"], false);
    assert_eq!(read_timeout["commit"]["state"], "none");
}

#[cfg(unix)]
#[test]
fn job_wait_and_cancel_contract_and_writer_lock_bypass() {
    let temp = TempDir::new("jobs");
    let home = temp.path();
    let log = temp.path().join("calls.log");
    let log_str = log.to_string_lossy().into_owned();
    let fake = fake_ba(
        temp.path(),
        r#"
echo call >> "$FAKE_LOG"
case " $* " in
  *" job.wait "*) printf '{"job_id":"j1","state":"running","timed_out":true}\n' ;;
  *" job.cancel "*) printf '{"job_id":"j1","cancelled":true,"state":"running"}\n' ;;
  *" job.status "*) printf '{"job_id":"j1","state":"running","frames_done":1}\n' ;;
  *) printf '{"result":"ok"}\n' ;;
esac
"#,
    );
    let envs = [("FAKE_LOG", log_str.as_str())];
    let wait_running = fake_ok(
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
        &fake,
        &envs,
    );
    assert_eq!(wait_running["data"]["timed_out"], true);
    assert_eq!(wait_running["data"]["terminal"], false);
    let cancel = fake_ok(
        home,
        &["--json", "--session", "s", "job", "cancel", "j1"],
        None,
        &fake,
        &envs,
    );
    assert_eq!(cancel["data"]["acknowledged"], true);
    assert_eq!(cancel["data"]["terminal"], false);

    let failed_wait_fake = fake_ba(
        temp.path(),
        r#"printf '%s\n' '{"job_id":"j1","state":"failed","timed_out":false,"error":{"code":"INVALID_STATE","message":"The scene has no camera"}}'"#,
    );
    let failed_wait = fake_err(
        home,
        &["--json", "--session", "s", "job", "wait", "j1"],
        None,
        &failed_wait_fake,
        &[],
        5,
        "INVALID_STATE",
    );
    assert_eq!(failed_wait["data"]["state"], "failed");
    assert_eq!(failed_wait["data"]["terminal"], true);
    assert_eq!(failed_wait["data"]["success"], false);
    assert_eq!(failed_wait["commit"]["state"], "none");

    fs::create_dir_all(home.join("locks")).unwrap();
    let lock_file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(home.join("locks").join("locked.lock"))
        .unwrap();
    lock_file.lock().unwrap();
    let before = fs::read_to_string(&log).unwrap().lines().count();
    let locked_envs = [
        ("FAKE_LOG", log_str.as_str()),
        ("BK_LOCK_TIMEOUT_MS", "100"),
    ];
    let status = fake_ok(
        home,
        &["--json", "--session", "locked", "job", "status", "j1"],
        None,
        &fake,
        &locked_envs,
    );
    assert_eq!(status["data"]["state"], "running");
    let script = write_file(temp.path(), "probe.js", "return 1;");
    let blocked = fake_err(
        home,
        &["--json", "--session", "locked", "script", &script],
        None,
        &fake,
        &locked_envs,
        5,
        "SESSION_BUSY",
    );
    assert_eq!(blocked["commit"]["state"], "none");
    assert_eq!(
        fs::read_to_string(&log).unwrap().lines().count(),
        before + 1
    );
    lock_file.unlock().unwrap();
}

#[cfg(unix)]
#[test]
fn doctor_reports_unknown_until_pinned_version_is_verified() {
    let temp = TempDir::new("doctor");
    let home = temp.path();
    let broken = fake_ba(temp.path(), "exit 1");
    let broken_json = fake_err(
        home,
        &["--json", "doctor"],
        None,
        &broken,
        &[],
        1,
        "BA_VERSION_FAILED",
    );
    assert_eq!(broken_json["data"]["executable"]["found"], true);
    assert_eq!(broken_json["data"]["version"]["verified"], false);
    assert_eq!(broken_json["data"]["capabilities"]["status"], "unverified");
    assert_eq!(
        broken_json["data"]["capabilities"]["cpu_cycles"],
        Value::Null
    );

    let mismatch = fake_ba(
        temp.path(),
        r#"
if [ "${1:-}" = "--version" ]; then printf 'ba 0.6.0 (deadbeef 2026-01-01)\n'; exit 0; fi
printf '{"sessions":[],"entries":[]}\n'
"#,
    );
    let mismatch_json = fake_ok(home, &["--json", "doctor"], None, &mismatch, &[]);
    let long_home = home.join("a".repeat(100));
    let long = fake_ok(&long_home, &["--json", "doctor"], None, &mismatch, &[]);
    assert!(long["data"]["missing_capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["name"] == "session_socket"
            && item["reason"].as_str().unwrap().contains("BK_HOME")));
    assert_eq!(mismatch_json["data"]["version"]["verified"], true);
    assert_eq!(mismatch_json["data"]["version"]["matches"], false);
    assert_eq!(mismatch_json["data"]["release_gate"]["satisfied"], false);
    assert_eq!(
        mismatch_json["data"]["capabilities"]["status"],
        "unverified"
    );
    assert_eq!(
        mismatch_json["data"]["capabilities"]["cpu_cycles"],
        Value::Null
    );
    assert!(mismatch_json["data"]["missing_capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["name"] == "pinned_baku_version"));
    assert!(mismatch_json["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["code"] == "BA_VERSION_MISMATCH"));

    let missing = error(
        run_bk(
            home,
            &["--json", "doctor"],
            None,
            &[("BK_BA", "/nonexistent/bk-release-gate-ba")],
        ),
        3,
        "BA_NOT_FOUND",
    );
    assert_eq!(missing["data"]["executable"]["found"], false);
    assert_eq!(missing["data"]["capabilities"]["cpu_cycles"], Value::Null);
    assert!(missing["data"]["missing_capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["name"] == "baku_executable"));
}

const LIT_SETUP: &str = r#"
bpy.ops.mesh.primitive_cube_add({location:[0,0,0]});
const ob = D.objects["Cube"];
ob.name = "Seat_01";
ob["bk_id"] = "seat";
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

const INSPECT: &str = r#"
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
    let frame =
        image::load_from_memory_with_format(&fs::read(path).unwrap(), image::ImageFormat::Png)
            .expect("PNG frame")
            .into_rgb8();
    assert_eq!(frame.dimensions(), (160, 120));
    let (mut max_channel, mut min_channel, mut bright) = (0u8, 255u8, 0usize);
    let mut colors = std::collections::BTreeSet::new();
    for image::Rgb(rgb) in frame.pixels() {
        let high = *rgb.iter().max().unwrap();
        let low = *rgb.iter().min().unwrap();
        max_channel = max_channel.max(high);
        min_channel = min_channel.min(low);
        bright += usize::from(high >= 32);
        colors.insert(*rgb);
    }
    assert!(
        max_channel >= 64 && max_channel - min_channel >= 32 && bright >= 100 && colors.len() >= 4,
        "lit render lacks RGB contrast: max={max_channel} min={min_channel} bright={bright} colors={}",
        colors.len()
    );
}

#[test]
fn chair_branches_preserve_the_baseline_and_exclude_undone_edits() {
    let temp = TempDir::new("history");
    let home = temp.path();
    let _cleanup = Cleanup::new(home, &["a", "b"]);
    let run = |args: &[&str]| real_session(home, "a", args)["data"].clone();
    let inspect = || run(&["inspect"]);
    let part = |report: &Value, suffix: &str| {
        report["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == format!("baku-kit/chair/v1/object/{suffix}"))
            .unwrap()
            .clone()
    };
    run(&["session", "reset"]);
    let base = run(&["branch", "narrow"]);
    assert_eq!(base["sequence"], 2);
    let baseline = home.join("scenes/a/blends/rev-000001.blend");
    let contents = fs::read(&baseline).unwrap();
    real_session_err(
        home,
        "a",
        &["session", "save", baseline.to_str().unwrap()],
        2,
        "RESERVED_PATH",
    );
    let chair = run(&["chair", "--seat-width", "0.4"]);
    assert_eq!(chair["branch"], "narrow");
    let original = inspect();
    run(&["backrest", "26"]);
    let reclined = inspect();
    for id in ["leg.fl", "leg.fr", "leg.rl", "leg.rr"] {
        assert_eq!(part(&original, id), part(&reclined, id));
    }
    assert_ne!(
        part(&original, "backrest.shell"),
        part(&reclined, "backrest.shell")
    );
    run(&["undo"]);
    assert_eq!(original, inspect());
    real_session_err(
        home,
        "a",
        &[
            "backrest",
            "15",
            "--expect-sequence",
            &chair["sequence"].to_string(),
        ],
        5,
        "STALE_HEAD",
    );
    let log = run(&["history"]);
    assert_eq!(log["ancestry"].as_array().unwrap().len(), 2);
    assert_ne!(real_session_run(home, "a", &["chair"], None, &[]).code, 0);
    assert_eq!(run(&["history"]), log);
    run(&["branch", "wide", "--from", base["head"].as_str().unwrap()]);
    run(&["chair", "--seat-width", "0.5"]);
    let wide = inspect();
    for (scene, width) in [(&original, 0.4), (&wide, 0.5)] {
        assert!(
            (part(scene, "seat.cushion")["dimensions"][0]
                .as_f64()
                .unwrap()
                - width)
                .abs()
                < 1e-5
        );
    }
    run(&["switch", "narrow"]);
    assert_eq!(original, inspect());
    assert_eq!(fs::read(baseline).unwrap(), contents);
    assert!(run(&["session", "info"])["filepath"]
        .as_str()
        .unwrap()
        .ends_with("working.blend"));
    let path = home.join("seat.glb");
    let file = path.to_str().unwrap();
    run(&["export", file]);
    real_session(home, "b", &["session", "reset"]);
    real_session(
        home,
        "b",
        &[
            "import",
            file,
            "--labels",
            r#"{"baku-kit/chair/v1/object/seat.cushion":"Cushion"}"#,
        ],
    );
    let imported = real_session(home, "b", &["inspect"]);
    let seat = part(&imported["data"], "seat.cushion");
    assert_eq!(seat["label"], "Cushion");
    assert!((seat["dimensions"][0].as_f64().unwrap() - 0.4).abs() < 1e-5);
    ok(real_session_run(
        home,
        "a",
        &["script", "-"],
        Some(r#"D.objects.get("BK_Chair_Leg_FL").location[0] += 0.1; return true;"#),
        &[],
    ));
    real_session_err(home, "a", &["switch", "wide"], 5, "UNTRACKED_CHANGES");
    run(&["sync"]);
    let edited = inspect();
    assert_ne!(part(&original, "leg.fl"), part(&edited, "leg.fl"));
    run(&["backrest", "23"]);
    assert_eq!(part(&edited, "leg.fl"), part(&inspect(), "leg.fl"));
    let history = run(&["history"]);
    assert_eq!(history["ancestry"][2]["recorded"], false);
    assert_eq!(
        history["ancestry"][3]["changed"].as_array().unwrap().len(),
        3
    );
    let hand_edited = inspect();
    let rebuilt = run(&["chair", "--rebuild-as", "metal", "--material", "metal"]);
    assert_eq!(rebuilt["branch"], "metal");
    assert_eq!(rebuilt["result"]["params"]["backrest_angle"], 23);
    assert_eq!(rebuilt["result"]["params"]["seat_width"], 0.4);
    assert_ne!(part(&inspect(), "leg.fl"), part(&edited, "leg.fl"));
    run(&["switch", "narrow"]);
    assert_eq!(inspect(), hand_edited);
}

#[cfg(unix)]
#[test]
fn interrupted_mesh_edit_requires_reconciliation_without_replay() {
    let temp = TempDir::new("recovery");
    let home = temp.path();
    let _cleanup = Cleanup::new(home, &["edit"]);
    let run = |args: &[&str]| real_session(home, "edit", args)["data"].clone();
    run(&["session", "reset"]);
    run(&["chair"]);
    let target = "baku-kit/chair/v1/object/seat.cushion";
    let before = run(&["history"]);
    let selected = run(&["select", target]);
    assert_eq!(selected["sequence"], before["sequence"]);
    real_session_err(
        home,
        "edit",
        &["edit", "transform", target, r#"{"scale":0}"#],
        2,
        "INVALID_OPTION",
    );
    assert_eq!(run(&["history"]), before);
    let wrapper = fake_ba(
        home,
        r#"for arg do
        if [ "$arg" = snapshot.save ]; then exit 1; fi
    done
    exec "$REAL_BA" "$@""#,
    );
    let edit = ["edit", "transform", target, r#"{"translate":[0,0,0.1]}"#];
    error(
        real_session_run(
            home,
            "edit",
            &edit,
            None,
            &[
                ("BK_BA", &wrapper),
                ("REAL_BA", pinned_ba().to_str().unwrap()),
            ],
        ),
        7,
        "PUBLICATION_UNCERTAIN",
    );
    let interrupted = run(&["history"]);
    assert_eq!(interrupted["head"], before["head"]);
    real_session_err(home, "edit", &edit, 5, "REQUEST_PENDING");
    let request = interrupted["pending"][0]["request_id"].as_str().unwrap();
    run(&["sync", "--reconcile", request]);
    let current = run(&["select", target]);
    let top = |r: &Value| r["summary"]["bounds"]["max"][2].as_f64().unwrap();
    assert!((top(&current) - top(&selected) - 0.1).abs() < 1e-5);
    assert_eq!(run(&["history"])["pending"], serde_json::json!([]));
    run(&["undo"]);
    assert_eq!(top(&run(&["select", target])), top(&selected));
}

#[test]
fn export_isolates_unit_conversion_and_preserves_the_last_good_asset() {
    let temp = TempDir::new("export");
    let home = temp.path();
    let _cleanup = Cleanup::new(home, &["live"]);
    let run = |args: &[&str]| real_session(home, "live", args);
    run(&["session", "reset"]);
    let script = |code| {
        ok(real_session_run(
            home,
            "live",
            &["script", "-"],
            Some(code),
            &[],
        ))
    };
    script(
        r#"C.scene.unit_settings.system="METRIC"; C.scene.unit_settings.scale_length=0.01;
        bpy.ops.mesh.primitive_cube_add({size:20}); C.active_object.delta_scale=[2,1,1];
        C.active_object["bk_id"]="seat"; C.active_object["private_note"]="internal-only"; return true;"#,
    );
    let before = run(&["inspect"]);
    let path = home.join("chair seat.glb");
    let args = ["export", path.to_str().unwrap()];
    let exported = run(&args);
    assert_eq!(exported["data"]["parts"][0]["id"], "seat");
    assert_eq!(before, run(&["inspect"]));
    assert_eq!(
        script(r#"return [D.filepath,D.objects.get("Cube")["private_note"]];"#)["data"]["result"],
        serde_json::json!(["", "internal-only"])
    );
    let asset = fs::read(&path).unwrap();
    assert!(asset.starts_with(b"glTF"));
    assert!(!String::from_utf8_lossy(&asset).contains("internal-only"));
    script(
        r#"C.scene.collection.objects.link(D.objects.new("Bad",D.curves.new("Bad","CURVE"))); return true;"#,
    );
    assert_ne!(real_session_run(home, "live", &args, None, &[]).code, 0);
    assert_eq!(fs::read(path).unwrap(), asset);
}

#[test]
fn release_gate_real_cpu_workflow_reconnect_snapshots_render_and_symlink_save() {
    let temp = TempDir::new("real-flow");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let _cleanup = Cleanup::new(&home, &["flow"]);

    let doctor = real_ok(&home, &["--json", "doctor"], None);
    assert_eq!(doctor["data"]["version"]["found"], "0.7.5");
    assert_eq!(doctor["data"]["release_gate"]["satisfied"], true);
    assert_eq!(doctor["data"]["capabilities"]["status"], "verified");
    assert_eq!(doctor["data"]["capabilities"]["cpu_cycles"], true);
    assert!(
        doctor["data"]["disk"]["available_bytes"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );

    real_ok(&home, &["--json", "session", "use", "flow"], None);
    let listed = real_ok(&home, &["--json", "session", "list"], None);
    assert_eq!(listed["data"]["selected"], "flow");
    assert_eq!(listed["data"]["selected_source"], "persisted");
    assert_eq!(listed["data"]["sessions"], serde_json::json!([]));
    error(
        real_run(
            &home,
            &["--json", "session", "open", "/nonexistent/bk.blend"],
            None,
            &[],
        ),
        3,
        "NOT_FOUND",
    );
    real_ok(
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
    );

    assert_eq!(
        real_ok(&home, &["script", "--json", "-"], Some("return 42;"))["data"]["result"],
        42
    );
    assert_eq!(
        real_ok(&home, &["--json", "script", "-"], Some("return 43;"))["data"]["result"],
        43
    );
    assert_eq!(
        real_ok(
            &home,
            &["--json", "script", "-", "--params", "{\"n\":41}"],
            Some("return params.n + 1;")
        )["data"]["result"],
        42
    );

    let setup_path = write_file(temp.path(), "setup.js", LIT_SETUP);
    let setup = real_ok(&home, &["--json", "script", &setup_path], None);
    approx(&setup["data"]["result"]["dims"], &[1.5, 0.8, 0.25]);
    assert_eq!(setup["data"]["result"]["light_energy"], 5.0);
    let names = setup["data"]["result"]["names"].clone();

    let base = real_session(
        &home,
        "flow",
        &["snapshot", "save", "--name", "base", "--note", "start"],
    );
    assert_eq!(base["data"]["kind"], "temporary_snapshot");
    assert_eq!(base["data"]["durable"], false);
    let base_path = PathBuf::from(base["data"]["path"].as_str().unwrap());
    assert!(base_path.starts_with(home.join("runtime").join("scratch")));
    assert!(base_path.is_file());

    let edit_path = write_file(
        temp.path(),
        "edit.js",
        "D.objects[\"Seat_01\"].location=[1,0,0]; return 1;",
    );
    real_session(&home, "flow", &["script", &edit_path]);
    let duplicate = real_session_err(
        &home,
        "flow",
        &["snapshot", "save", "--name", "base"],
        5,
        "SNAPSHOT_EXISTS",
    );
    assert_eq!(duplicate["commit"]["state"], "none");
    real_session(&home, "flow", &["snapshot", "restore", "--name", "base"]);
    let inspect_path = write_file(temp.path(), "inspect.js", INSPECT);
    let after_base = real_session(&home, "flow", &["script", &inspect_path]);
    approx(&after_base["data"]["result"]["location"], &[0.0, 0.0, 0.0]);

    real_session(&home, "flow", &["script", &edit_path]);
    real_session(&home, "flow", &["snapshot", "save", "--name", "second"]);
    write_file(
        temp.path(),
        "edit.js",
        "D.objects[\"Seat_01\"].location=[2,0,0]; return 1;",
    );
    real_session(&home, "flow", &["script", &edit_path]);
    let steps = real_session(&home, "flow", &["snapshot", "restore", "--steps", "-1"]);
    assert_eq!(steps["data"]["name"], "base");
    let after_steps = real_session(&home, "flow", &["script", &inspect_path]);
    approx(&after_steps["data"]["result"]["location"], &[0.0, 0.0, 0.0]);

    real_session(&home, "flow", &["script", &edit_path]);
    let render_path = temp.path().join("lit.png");
    let render = real_session(
        &home,
        "flow",
        &[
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
    );
    assert_eq!(render["preview"]["status"], "succeeded");
    assert_eq!(render["preview"]["path"], render_path.display().to_string());
    assert_eq!(render["data"]["engine"], "CYCLES");
    assert_eq!(render["data"]["device"], "CPU");
    assert!(render["job_id"].as_str().is_some_and(|id| !id.is_empty()));
    assert_lit_png_contrast(&render_path);
    let after_render = real_session(&home, "flow", &["script", &inspect_path]);
    assert_eq!(after_render["data"]["result"]["light_energy"], 5.0);
    approx(
        &after_render["data"]["result"]["light_rotation"],
        &[0.5, 0.2, 0.1],
    );
    assert_eq!(after_render["data"]["result"]["engine"], "BLENDER_EEVEE");

    fs::create_dir_all(temp.path().join("review").join("part")).unwrap();
    std::os::unix::fs::symlink("review/part", temp.path().join("link")).unwrap();
    let sentinel = temp.path().join("placed.blend");
    fs::write(&sentinel, b"sentinel").unwrap();
    let link_save = format!("{}/missing/../link/../placed.blend", temp.path().display());
    let saved = real_session(&home, "flow", &["session", "save", &link_save]);
    let intended = fs::canonicalize(temp.path().join("review").join("placed.blend")).unwrap();
    assert_eq!(saved["data"]["path"], intended.display().to_string());
    assert_eq!(saved["data"]["durable"], true);
    assert_eq!(fs::read(&sentinel).unwrap(), b"sentinel");
    assert!(intended.is_file());

    real_session(&home, "flow", &["session", "close"]);
    let after_close = real_ok(&home, &["--json", "session", "list"], None);
    assert_eq!(after_close["data"]["sessions"], serde_json::json!([]));
    real_session_err(
        &home,
        "flow",
        &["session", "info"],
        5,
        "SESSION_NOT_RUNNING",
    );
    real_session_err(
        &home,
        "flow",
        &["script", &setup_path],
        5,
        "SESSION_NOT_RUNNING",
    );
    let still_closed = real_ok(&home, &["--json", "session", "list"], None);
    assert_eq!(still_closed["data"]["sessions"], serde_json::json!([]));

    real_session(
        &home,
        "flow",
        &["session", "open", intended.to_str().unwrap()],
    );
    let reopened = real_session(&home, "flow", &["script", &inspect_path]);
    approx(&reopened["data"]["result"]["dims"], &[1.5, 0.8, 0.25]);
    approx(&reopened["data"]["result"]["location"], &[2.0, 0.0, 0.0]);
    assert_eq!(reopened["data"]["result"]["light_energy"], 5.0);
    assert_eq!(reopened["data"]["result"]["names"], names);
    let report = real_session(&home, "flow", &["inspect"]);
    assert_eq!(report["commit"]["state"], "none");
    let scene = &report["data"];
    assert_eq!(scene["complete"], true);
    assert_eq!(scene["triangles"], 12);
    approx(&scene["dimensions"], &[1.5, 0.8, 0.25]);
    let seat = scene["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "seat")
        .unwrap();
    approx(&seat["dimensions"], &[1.5, 0.8, 0.25]);
    approx(&seat["bounds"]["min"], &[1.25, -0.4, -0.125]);
    real_session(&home, "flow", &["session", "close"]);
}

#[test]
fn release_gate_real_post_error_compact_spill_and_rollback() {
    let temp = TempDir::new("real-script");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let _cleanup = Cleanup::new(&home, &["p"]);
    real_ok(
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
    );
    let move_path = write_file(
        temp.path(),
        "move.js",
        r#"bpy.ops.mesh.primitive_cube_add({location:[0,0,0]});
const ob = D.objects["Cube"]; ob.name = "Mover"; ob.location = [0,0,0];
ob.location[0] = ob.location[0] + 1; return "moved";"#,
    );
    let preview_path = temp.path().join("no-camera.png");
    let post = real_session_err(
        &home,
        "p",
        &[
            "script",
            &move_path,
            "--post",
            &format!(
                "{{\"preview\":{{\"path\":\"{}\"}}}}",
                preview_path.display()
            ),
        ],
        6,
        "POST_ERROR",
    );
    assert_eq!(post["error"]["details"]["failed"], "preview");
    assert_eq!(post["error"]["details"]["retry_only_failed_step"], true);
    assert_eq!(post["commit"]["state"], "committed");
    assert_eq!(post["preview"]["status"], "failed");
    assert_eq!(post["preview"]["error"]["code"], "INVALID_STATE");
    assert_eq!(post["data"]["result"], "moved");
    assert!(!preview_path.exists());
    let once = real_ok(
        &home,
        &["--json", "--session", "p", "script", "-", "--params", "{}"],
        Some("return D.objects[\"Mover\"].location[0];"),
    );
    assert_eq!(once["data"]["result"], 1.0);

    let spill_path = write_file(
        temp.path(),
        "spill.js",
        "const a=[]; for (let i=0;i<50000;i++) a.push(i); return a;",
    );
    let spill_run = real_run(
        &home,
        &["--json", "--session", "p", "script", &spill_path],
        None,
        &[],
    );
    assert!(
        spill_run.stdout.len() < 4096,
        "spilled result dumped into stdout: {} bytes",
        spill_run.stdout.len()
    );
    let spill = ok(spill_run);
    assert!(spill["data"]["result"].is_null());
    assert_eq!(spill["data"]["spilled"], true);
    assert_eq!(spill["data"]["truncated"], false);
    let file = PathBuf::from(spill["data"]["result_file"].as_str().unwrap());
    let bytes = spill["data"]["result_bytes"].as_u64().unwrap();
    assert!(bytes > 100_000);
    assert!(file.is_file() && file.starts_with(home.join("runtime").join("scratch")));
    let array: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let array = array.as_array().unwrap();
    assert_eq!(
        (array.len(), &array[0], &array[49_999]),
        (50_000, &Value::from(0), &Value::from(49_999))
    );

    let fail_path = write_file(
        temp.path(),
        "fail.js",
        "D.objects[\"Mover\"].location=[9,0,0];\nthrow new Error(\"boom\");",
    );
    let failed = real_err(
        &home,
        &["--json", "--session", "p", "script", &fail_path],
        None,
        1,
        "SCRIPT_ERROR",
    );
    assert_eq!(failed["commit"]["state"], "rolled_back");
    assert_eq!(failed["error"]["details"]["rolled_back"], true);
    let after = real_ok(
        &home,
        &["--json", "--session", "p", "script", "-", "--params", "{}"],
        Some("return D.objects[\"Mover\"].location[0];"),
    );
    assert_eq!(after["data"]["result"], 1.0);
    real_session(&home, "p", &["session", "close"]);
}

#[test]
fn release_gate_real_background_jobs_timeout_cancel_isolation_and_lock() {
    let temp = TempDir::new("real-jobs");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let _cleanup = Cleanup::new(&home, &["jobs", "other"]);
    real_session(
        &home,
        "jobs",
        &[
            "session",
            "reset",
            "--width",
            "320",
            "--height",
            "240",
            "--samples",
            "4",
        ],
    );
    let setup_path = write_file(temp.path(), "setup.js", LIT_SETUP);
    real_session(&home, "jobs", &["script", &setup_path]);
    let bg_path = temp.path().join("jobs.png");
    let bg = real_session(
        &home,
        "jobs",
        &[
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
    );
    let job_id = bg["job_id"].as_str().unwrap().to_string();
    assert_eq!(bg["preview"]["status"], "pending");
    assert!(bg["data"]["state"] == "queued" || bg["data"]["state"] == "running");

    let mut running = false;
    for _ in 0..100 {
        let probe = real_session(&home, "jobs", &["job", "status", &job_id]);
        if probe["data"]["state"] == "running" {
            running = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(running, "background job never reached running");

    fs::create_dir_all(home.join("locks")).unwrap();
    let lock_file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(home.join("locks").join("jobs.lock"))
        .unwrap();
    lock_file.lock().unwrap();
    let locked = [("BK_LOCK_TIMEOUT_MS", "100")];
    let status = ok(real_session_run(
        &home,
        "jobs",
        &["job", "status", &job_id],
        None,
        &locked,
    ));
    assert_eq!(status["data"]["terminal"], false);
    let wait_zero = ok(real_session_run(
        &home,
        "jobs",
        &["job", "wait", &job_id, "--timeout-ms", "0"],
        None,
        &locked,
    ));
    assert_eq!(
        (
            &wait_zero["data"]["timed_out"],
            &wait_zero["data"]["terminal"]
        ),
        (&Value::Bool(true), &Value::Bool(false))
    );

    real_session(
        &home,
        "other",
        &[
            "session",
            "reset",
            "--width",
            "64",
            "--height",
            "64",
            "--samples",
            "1",
        ],
    );
    let other_script = ok(real_run(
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
        &[],
    ));
    assert_eq!(other_script["data"]["result"], "Cube");

    let cancel = ok(real_session_run(
        &home,
        "jobs",
        &["job", "cancel", &job_id],
        None,
        &locked,
    ));
    assert_eq!(cancel["data"]["acknowledged"], true);
    assert_eq!(cancel["data"]["terminal"], false);
    error(
        real_session_run(
            &home,
            "jobs",
            &["snapshot", "save", "--name", "blocked"],
            None,
            &locked,
        ),
        5,
        "SESSION_BUSY",
    );
    lock_file.unlock().unwrap();

    let cancelled = real_err(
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
        5,
        "JOB_CANCELLED",
    );
    assert_eq!(cancelled["data"]["state"], "cancelled");
    assert_eq!(cancelled["data"]["terminal"], true);
    assert_eq!(cancelled["data"]["success"], false);
    let final_status = real_session(&home, "jobs", &["job", "status", &job_id]);
    assert_eq!(final_status["data"]["state"], "cancelled");
    assert_eq!(final_status["data"]["terminal"], true);

    let no_camera_path = temp.path().join("no-camera.png");
    let failed_render = real_session_err(
        &home,
        "other",
        &[
            "render",
            "--path",
            no_camera_path.to_str().unwrap(),
            "--width",
            "64",
            "--height",
            "64",
            "--samples",
            "1",
        ],
        5,
        "INVALID_STATE",
    );
    assert_eq!(failed_render["preview"]["status"], "failed");
    let hint = failed_render["error"]["fix_hint"].as_str().unwrap();
    assert!(hint.contains("bk preview") && !hint.contains("view:"));
    assert_eq!(failed_render["commit"]["state"], "none");
    assert!(failed_render["job_id"]
        .as_str()
        .is_some_and(|id| !id.is_empty()));
    assert!(!no_camera_path.exists());
    real_session(&home, "jobs", &["session", "close"]);
    real_session(&home, "other", &["session", "close"]);
}

#[cfg(unix)]
#[test]
fn history_selection_and_empty_start_evidence_with_fake_baku() {
    let temp = TempDir::new("history-fake");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let snaps = temp.path().join("snaps");
    fs::create_dir_all(&snaps).unwrap();
    let fake = fake_ba(
        temp.path(),
        r#"
case " $* " in
  *" snapshot.save "*)
    mkdir -p "$FAKE_SNAP"
    f="$FAKE_SNAP/snap-$(date +%s%N)-$$.blend"
    printf 'fake-blend' > "$f"
    printf '{"path":"%s"}\n' "$f"
    ;;
  *" session.info "*)
    printf '%s\n' '{"dirty":false,"filepath":"","snapshots":[],"digest":{"cameras":{},"scene":"fake-digest"}}'
    ;;
  *" script.run "*)
    printf '%s\n' '{"result":{"parts":[],"bounds":null,"triangles":0,"complete":true,"scale":1.0,"duplicate_ids":[]}}'
    ;;
  *)
    printf '{}\n'
    ;;
esac
"#,
    );
    let envs = [("FAKE_SNAP", snaps.to_str().unwrap())];

    fake_ok(
        &home,
        &["--json", "--session", "fresh", "session", "reset"],
        None,
        &fake,
        &envs,
    );
    let branched = fake_ok(
        &home,
        &["--json", "--session", "fresh", "branch", "alt"],
        None,
        &fake,
        &envs,
    );
    assert_eq!(branched["data"]["branch"], "alt");
    assert_eq!(branched["data"]["sequence"], 2);

    let history = fake_ok(
        &home,
        &["--json", "--session", "fresh", "history"],
        None,
        &fake,
        &envs,
    );
    assert_eq!(history["data"]["empty_start"], true);
    assert_eq!(history["data"]["start"]["kind"], "empty");
    assert_eq!(history["data"]["start"]["source"], "session.reset");
    assert_eq!(
        history["data"]["start"]["inspection"]["parts"],
        serde_json::json!([])
    );
    assert_eq!(
        history["data"]["ancestry"][0]["operation"]["kind"],
        "baseline"
    );
    assert_eq!(history["data"]["ancestry"][0]["recorded"], true);

    let selected = fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "fresh",
            "history",
            "--branch",
            "main",
        ],
        None,
        &fake,
        &envs,
    );
    assert_eq!(selected["data"]["source"]["kind"], "branch");
    assert_eq!(selected["data"]["source"]["name"], "main");
    assert_eq!(selected["data"]["tip"], "rev-000001");
    assert_eq!(selected["data"]["branch"], "main");
    assert_eq!(selected["data"]["empty_start"], true);
    assert_eq!(selected["data"]["ancestry"].as_array().unwrap().len(), 1);
    assert_eq!(selected["data"]["workspace"]["branch"], "alt");
    assert_eq!(selected["data"]["workspace"]["sequence"], 2);

    let selected_revision = fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "fresh",
            "history",
            "--revision",
            "rev-000001",
        ],
        None,
        &fake,
        &envs,
    );
    assert_eq!(selected_revision["data"]["source"]["kind"], "revision");
    assert_eq!(selected_revision["data"]["tip"], "rev-000001");
    assert_eq!(selected_revision["data"]["branch"], Value::Null);
    assert_eq!(selected_revision["data"]["workspace"]["branch"], "alt");

    fake_err(
        &home,
        &[
            "--json",
            "--session",
            "fresh",
            "history",
            "--branch",
            "missing",
        ],
        None,
        &fake,
        &envs,
        3,
        "BRANCH_NOT_FOUND",
    );

    let external_blend = temp.path().join("external.blend");
    fs::write(&external_blend, b"external").unwrap();
    fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "external",
            "session",
            "open",
            external_blend.to_str().unwrap(),
        ],
        None,
        &fake,
        &envs,
    );
    fake_ok(
        &home,
        &["--json", "--session", "external", "branch", "alt"],
        None,
        &fake,
        &envs,
    );
    let external = fake_ok(
        &home,
        &["--json", "--session", "external", "history"],
        None,
        &fake,
        &envs,
    );
    assert_eq!(external["data"]["empty_start"], false);
    assert_eq!(external["data"]["start"]["kind"], "external");
    assert_eq!(external["data"]["ancestry"][0]["recorded"], false);
    assert_eq!(
        external["data"]["ancestry"][0]["gaps"][0]["kind"],
        "external"
    );

    fake_ok(
        &home,
        &["--json", "--session", "scripted", "session", "reset"],
        None,
        &fake,
        &envs,
    );
    let noop = write_file(temp.path(), "noop.js", "return 1;");
    fake_ok(
        &home,
        &["--json", "--session", "scripted", "script", &noop],
        None,
        &fake,
        &envs,
    );
    fake_ok(
        &home,
        &["--json", "--session", "scripted", "branch", "alt"],
        None,
        &fake,
        &envs,
    );
    let scripted = fake_ok(
        &home,
        &["--json", "--session", "scripted", "history"],
        None,
        &fake,
        &envs,
    );
    assert_eq!(scripted["data"]["empty_start"], false);
    assert_eq!(scripted["data"]["start"]["kind"], "insufficient");
}

#[cfg(unix)]
#[test]
fn reset_scene_claim_rejects_native_edit_and_other_empty_blend() {
    let temp = TempDir::new("claim-real");
    let home = temp.path();
    let _cleanup = Cleanup::new(
        home,
        &[
            "claim-normal",
            "claim-native",
            "claim-render",
            "claim-opened",
            "claim-source",
        ],
    );
    let ba = pinned_ba();
    let runtime = home.join("runtime");
    let raw_ba = |session: &str, args: &[&str]| -> Value {
        let output = Command::new(ba)
            .arg("--runtime-dir")
            .arg(&runtime)
            .arg("--session")
            .arg(session)
            .args(args)
            .env("BAKU_GPU", "0")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "raw ba {session} {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
            panic!(
                "raw ba {session} {args:?} returned non-JSON ({err}): {}",
                String::from_utf8_lossy(&output.stdout)
            )
        })
    };

    real_session(home, "claim-normal", &["session", "reset"]);
    let reset_info = raw_ba("claim-normal", &["session.info"]);
    assert_eq!(reset_info["snapshots"], serde_json::json!([]));
    assert_eq!(reset_info["current_snapshot"], Value::Null);
    real_session(home, "claim-normal", &["branch", "fresh"]);
    let normal = real_session(home, "claim-normal", &["history"]);
    let normal = &normal["data"];
    assert_eq!(normal["start"]["kind"], "empty");
    assert_eq!(normal["empty_start"], true);
    assert_eq!(normal["ancestry"][0]["recorded"], true);

    real_session(home, "claim-native", &["session", "reset"]);
    assert_eq!(
        real_session(home, "claim-native", &["inspect"])["data"]["parts"],
        serde_json::json!([])
    );
    raw_ba(
        "claim-native",
        &[
            "script.run",
            "--code",
            r#"C.scene["bk_unrecorded"] = 1; return {};"#,
        ],
    );
    real_session(home, "claim-native", &["branch", "from-native"]);
    let native = real_session(home, "claim-native", &["history"]);
    let native = &native["data"];
    assert_eq!(native["start"]["kind"], "insufficient");
    assert_eq!(native["empty_start"], false);
    assert_eq!(native["ancestry"][0]["recorded"], false);
    assert_eq!(native["ancestry"][0]["gaps"][0]["kind"], "external");

    real_session(home, "claim-render", &["session", "reset"]);
    raw_ba("claim-render", &["snapshot.save", "--name", "base"]);
    raw_ba(
        "claim-render",
        &[
            "script.run",
            "--code",
            r#"C.scene.render.resolution_x = 777; return {};"#,
        ],
    );
    let diff = raw_ba("claim-render", &["snapshot.diff", "--name", "base"]);
    assert!(
        diff["summary"]["changed"].as_u64().unwrap_or(0) >= 1,
        "native render setting change was not visible to Baku diff: {diff}"
    );
    real_session(home, "claim-render", &["chair"]);
    let render = real_session(home, "claim-render", &["history"]);
    assert_eq!(render["data"]["start"]["kind"], "insufficient");
    assert_eq!(render["data"]["empty_start"], false);
    assert_eq!(
        render["data"]["ancestry"][0]["operation"]["kind"],
        "baseline"
    );
    assert_eq!(render["data"]["ancestry"][0]["recorded"], false);

    raw_ba(
        "claim-source",
        &["session.reset", "--width", "64", "--height", "64"],
    );
    let other_empty = temp.path().join("other-empty.blend");
    raw_ba(
        "claim-source",
        &["session.save", "--path", other_empty.to_str().unwrap()],
    );
    real_session(home, "claim-opened", &["session", "reset"]);
    raw_ba(
        "claim-opened",
        &["session.open", "--path", other_empty.to_str().unwrap()],
    );
    real_session(home, "claim-opened", &["branch", "from-opened"]);
    let opened = real_session(home, "claim-opened", &["history"]);
    let opened = &opened["data"];
    assert_eq!(opened["start"]["kind"], "insufficient");
    assert_eq!(opened["empty_start"], false);
    assert_eq!(opened["ancestry"][0]["recorded"], false);
    assert_eq!(opened["ancestry"][0]["gaps"][0]["kind"], "external");
}

#[cfg(unix)]
#[test]
fn sync_reconcile_keeps_pending_across_failed_capture_and_recovers_with_fake_baku() {
    let temp = TempDir::new("reconcile-fake");
    let home = temp.path().join("home");
    let store = home.join("scenes").join("rec");
    fs::create_dir_all(store.join("blends")).unwrap();
    fs::create_dir_all(store.join("records")).unwrap();
    fs::create_dir_all(store.join("intents")).unwrap();
    fs::write(store.join("blends/rev-000001.blend"), b"seed!").unwrap();
    let head = serde_json::json!({
        "schema": "bk.history.head/1",
        "session": "rec",
        "branch": "main",
        "head": "rev-000001",
        "sequence": 1,
        "branches": { "main": "rev-000001" },
        "requests": { "req-base": "rev-000001" }
    });
    fs::write(
        store.join("head.json"),
        serde_json::to_vec_pretty(&head).unwrap(),
    )
    .unwrap();
    let record = serde_json::json!({
        "schema": "bk.history.revision/1",
        "session": "rec",
        "revision": "rev-000001",
        "parent": null,
        "branch": "main",
        "sequence": 1,
        "request_id": "req-base",
        "base": { "branch": "main", "head": null, "sequence": 0 },
        "blend": "blends/rev-000001.blend",
        "blend_bytes": 5,
        "operation": { "kind": "baseline" },
        "inspection": {
            "parts": [{ "id": "seat" }],
            "bounds": { "min": [0, 0, 0], "max": [1, 1, 1] },
            "dimensions": [1, 1, 1],
            "triangles": 12,
            "complete": true,
            "scale": 1.0,
            "duplicate_ids": []
        },
        "gaps": [],
        "recorded_at_unix_ms": 1
    });
    fs::write(
        store.join("records/rev-000001.json"),
        serde_json::to_vec_pretty(&record).unwrap(),
    )
    .unwrap();
    let intent_path = store.join("intents/req-edit.json");
    let intent = serde_json::json!({
        "schema": "bk.history.intent/1",
        "session": "rec",
        "request_id": "req-edit",
        "expected": { "branch": "main", "head": "rev-000001", "sequence": 1 },
        "operation": { "kind": "edit", "version": 1, "params": {} },
        "gaps": [],
        "started_at_unix_ms": 1
    });
    fs::write(&intent_path, serde_json::to_vec_pretty(&intent).unwrap()).unwrap();
    let intent_bytes = fs::read(&intent_path).unwrap();
    let snaps = temp.path().join("snaps");
    fs::create_dir_all(&snaps).unwrap();
    let fake = fake_ba(
        temp.path(),
        r#"
case " $* " in
  *" script.run "*)
    printf '%s\n' '{"result":{"parts":[],"bounds":null,"triangles":0,"complete":true,"scale":1.0,"duplicate_ids":[]}}'
    ;;
  *" snapshot.save "*)
    case "${SNAP_MODE:-ok}" in
      fail)
        printf '%s\n' '{"ok":false,"error":{"code":"SNAPSHOT_FAILED","message":"injected snapshot failure","details":{"rolled_back":false},"retryable":false}}'
        exit 1
        ;;
      uncertain)
        printf '%s\n' '{"ok":false,"error":{"code":"CONNECTION_ERROR","message":"daemon closed the socket before responding","details":{"session":"rec","command":"snapshot.save","retried":false},"retryable":false}}'
        exit 1
        ;;
      ok)
        mkdir -p "$FAKE_SNAP"
        f="$FAKE_SNAP/snap-$(date +%s%N)-$$.blend"
        printf 'snapshot-bytes' > "$f"
        printf '{"path":"%s"}\n' "$f"
        ;;
    esac
    ;;
  *)
    printf '{}\n'
    ;;
esac
"#,
    );
    let snap_envs = [
        ("FAKE_SNAP", snaps.to_str().unwrap()),
        ("SNAP_MODE", "fail"),
    ];
    let failed = fake_err(
        &home,
        &[
            "--json",
            "--session",
            "rec",
            "sync",
            "--reconcile",
            "req-edit",
        ],
        None,
        &fake,
        &snap_envs,
        1,
        "SNAPSHOT_FAILED",
    );
    assert_eq!(failed["commit"]["state"], "none");
    assert!(failed["error"]["fix_hint"]
        .as_str()
        .unwrap()
        .contains("pending request 'req-edit' was kept"));
    assert_eq!(fs::read(&intent_path).unwrap(), intent_bytes);
    let pending_history = fake_ok(
        &home,
        &["--json", "--session", "rec", "history"],
        None,
        &fake,
        &[],
    );
    assert_eq!(
        pending_history["data"]["pending"][0]["request_id"],
        "req-edit"
    );

    let uncertain = fake_err(
        &home,
        &[
            "--json",
            "--session",
            "rec",
            "sync",
            "--reconcile",
            "req-edit",
        ],
        None,
        &fake,
        &[
            ("FAKE_SNAP", snaps.to_str().unwrap()),
            ("SNAP_MODE", "uncertain"),
        ],
        7,
        "CONNECTION_ERROR",
    );
    assert_eq!(uncertain["error"]["uncertain"], true);
    assert_eq!(uncertain["commit"]["state"], "uncertain");
    assert_eq!(fs::read(&intent_path).unwrap(), intent_bytes);

    let unknown = fake_err(
        &home,
        &[
            "--json",
            "--session",
            "rec",
            "sync",
            "--reconcile",
            "not-pending",
        ],
        None,
        &fake,
        &[
            ("FAKE_SNAP", snaps.to_str().unwrap()),
            ("SNAP_MODE", "fail"),
        ],
        5,
        "NOT_PENDING",
    );
    assert_eq!(
        unknown["error"]["message"],
        "Check `bk history` for the pending request ID"
    );
    assert_eq!(unknown["error"]["details"]["request_id"], "not-pending");

    let recovered = fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "rec",
            "sync",
            "--reconcile",
            "req-edit",
        ],
        None,
        &fake,
        &[("FAKE_SNAP", snaps.to_str().unwrap()), ("SNAP_MODE", "ok")],
    );
    assert_eq!(recovered["data"]["head"], "rev-000002");
    assert_eq!(recovered["data"]["sequence"], 2);
    assert_eq!(
        recovered["data"]["missing_ids"],
        serde_json::json!(["seat"])
    );
    assert_eq!(recovered["data"]["duplicate_ids"], serde_json::json!([]));
    assert!(!intent_path.exists());
    let history = fake_ok(
        &home,
        &["--json", "--session", "rec", "history"],
        None,
        &fake,
        &[],
    );
    assert_eq!(history["data"]["pending"], serde_json::json!([]));
    assert_eq!(history["data"]["ancestry"].as_array().unwrap().len(), 2);
    assert_eq!(history["data"]["ancestry"][1]["operation"]["kind"], "sync");
    assert_eq!(history["data"]["ancestry"][1]["parent"], "rev-000001");
    assert_eq!(history["data"]["ancestry"][1]["recorded"], false);

    fake_err(
        &home,
        &[
            "--json",
            "--session",
            "rec",
            "sync",
            "--reconcile",
            "req-edit",
        ],
        None,
        &fake,
        &[
            ("FAKE_SNAP", snaps.to_str().unwrap()),
            ("SNAP_MODE", "fail"),
        ],
        5,
        "NOT_PENDING",
    );
}

#[cfg(unix)]
#[test]
fn reset_claim_downgrades_missing_or_malformed_digest_without_blocking() {
    let temp = TempDir::new("digest-fake");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let snaps = temp.path().join("snaps");
    fs::create_dir_all(&snaps).unwrap();
    let fake = fake_ba(
        temp.path(),
        r#"
case " $* " in
  *" snapshot.save "*)
    mkdir -p "$FAKE_SNAP"
    f="$FAKE_SNAP/snap-$(date +%s%N)-$$.blend"
    printf 'fake-blend' > "$f"
    printf '{"path":"%s"}\n' "$f"
    ;;
  *" session.info "*)
    case "${FAKE_DIGEST_MODE:-valid}" in
      missing) printf '{"filepath":"","snapshots":[]}\n' ;;
      empty) printf '{"filepath":"","snapshots":[],"digest":{}}\n' ;;
      empty_scene) printf '{"filepath":"","snapshots":[],"digest":{"scene":"","cameras":{}}}\n' ;;
      bad_cameras) printf '{"filepath":"","snapshots":[],"digest":{"scene":"abc","cameras":[]}}\n' ;;
      *) printf '{"filepath":"","snapshots":[],"digest":{"scene":"fake-digest","cameras":{}}}\n' ;;
    esac
    ;;
  *" script.run "*)
    printf '%s\n' '{"result":{"parts":[],"bounds":null,"triangles":0,"complete":true,"scale":1.0,"duplicate_ids":[]}}'
    ;;
  *)
    printf '{}\n'
    ;;
esac
"#,
    );
    let snap = snaps.to_str().unwrap();
    for (mode, trusted) in [
        ("valid", true),
        ("missing", false),
        ("empty", false),
        ("empty_scene", false),
        ("bad_cameras", false),
    ] {
        let session = format!("digest-{mode}");
        let envs = [("FAKE_SNAP", snap), ("FAKE_DIGEST_MODE", mode)];
        let reset = fake_ok(
            &home,
            &["--json", "--session", &session, "session", "reset"],
            None,
            &fake,
            &envs,
        );
        if trusted {
            assert_eq!(reset["warnings"], serde_json::json!([]));
        } else {
            assert!(
                reset["warnings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|warning| { warning["code"] == "EMPTY_START_NOT_RECORDED" }),
                "malformed digest mode {mode} should warn: {reset}"
            );
        }
        let branched = fake_ok(
            &home,
            &["--json", "--session", &session, "branch", "alt"],
            None,
            &fake,
            &envs,
        );
        assert_eq!(branched["data"]["sequence"], 2, "mode {mode} was blocked");
        let history = fake_ok(
            &home,
            &["--json", "--session", &session, "history"],
            None,
            &fake,
            &envs,
        );
        assert_eq!(
            history["data"]["ancestry"][0]["operation"]["kind"],
            "baseline"
        );
        assert_eq!(history["data"]["ancestry"][0]["recorded"], trusted);
        if trusted {
            assert_eq!(
                history["data"]["ancestry"][0]["gaps"],
                serde_json::json!([])
            );
            assert_eq!(history["data"]["start"]["kind"], "empty");
            assert_eq!(history["data"]["empty_start"], true);
        } else {
            assert_eq!(
                history["data"]["ancestry"][0]["gaps"][0]["kind"],
                "external"
            );
            assert_eq!(history["data"]["start"]["kind"], "insufficient");
            assert_eq!(history["data"]["empty_start"], false);
        }
    }
}
