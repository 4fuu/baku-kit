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

#[test]
fn cli_help_lists_phase_two_selection_and_edit_actions() {
    let temp = TempDir::new("help");
    let home = temp.path();
    let select_help = run_bk(home, &["select", "--help"], None, &[]);
    assert_eq!(select_help.code, 0, "stderr={}", select_help.stderr);
    for kind in [
        "material",
        "boundary",
        "curvature",
        "length",
        "area",
        "edge_ring",
        "combine",
        "invert",
        "saved",
    ] {
        assert!(
            select_help.stdout.contains(kind),
            "select help missing {kind}: {}",
            select_help.stdout
        );
    }
    let edit_help = run_bk(home, &["edit", "--help"], None, &[]);
    assert_eq!(edit_help.code, 0, "stderr={}", edit_help.stderr);
    for action in [
        "inset",
        "save_selection",
        "bridge",
        "bend",
        "twist",
        "taper",
        "lattice",
        "conform",
        "loop_cut",
        "subdivide",
        "smooth",
        "weld",
        "remesh",
        "sculpt",
    ] {
        assert!(
            edit_help.stdout.contains(action),
            "edit help missing {action}: {}",
            edit_help.stdout
        );
    }
    let geometry_help = run_bk(home, &["geometry", "--help"], None, &[]);
    assert_eq!(geometry_help.code, 0, "stderr={}", geometry_help.stderr);
    for op in [
        "revolve",
        "rounded_box",
        "extrude",
        "sweep",
        "loft",
        "curve_mesh",
    ] {
        assert!(
            geometry_help.stdout.contains(op),
            "geometry help missing {op}: {}",
            geometry_help.stdout
        );
    }
    assert!(
        geometry_help.stdout.contains("<OP>"),
        "{}",
        geometry_help.stdout
    );
    assert!(
        geometry_help.stdout.contains("<PART>"),
        "{}",
        geometry_help.stdout
    );
    let pattern_help = run_bk(home, &["pattern", "--help"], None, &[]);
    assert_eq!(pattern_help.code, 0, "stderr={}", pattern_help.stderr);
    for op in ["radial", "path", "scatter"] {
        assert!(
            pattern_help.stdout.contains(op),
            "pattern help missing {op}: {}",
            pattern_help.stdout
        );
    }
    let parts_help = run_bk(home, &["parts", "--help"], None, &[]);
    assert_eq!(parts_help.code, 0, "stderr={}", parts_help.stderr);
    for value in [
        "duplicate",
        "instance",
        "split",
        "merge",
        "replace",
        "library",
        "list",
        "hinge",
        "handle",
        "gear",
        "screw",
        "cable",
        "railing",
    ] {
        assert!(
            parts_help.stdout.contains(value),
            "parts help missing {value}: {}",
            parts_help.stdout
        );
    }
    let picking_help = run_bk(home, &["picking", "--help"], None, &[]);
    assert_eq!(picking_help.code, 0, "stderr={}", picking_help.stderr);
    for value in ["preview", "pick", "box", "selection"] {
        assert!(
            picking_help.stdout.contains(value),
            "picking help missing {value}: {}",
            picking_help.stdout
        );
    }
    let codegen_help = run_bk(home, &["codegen", "--help"], None, &[]);
    assert_eq!(codegen_help.code, 0, "stderr={}", codegen_help.stderr);
    for value in ["--out", "--force"] {
        assert!(
            codegen_help.stdout.contains(value),
            "codegen help missing {value}: {}",
            codegen_help.stdout
        );
    }
    let run_help = run_bk(home, &["run", "--help"], None, &[]);
    assert_eq!(run_help.code, 0, "stderr={}", run_help.stderr);
    for value in ["--set", "Psychoscript", "Parameter"] {
        assert!(
            run_help.stdout.contains(value),
            "run help missing {value}: {}",
            run_help.stdout
        );
    }
}

#[cfg(unix)]
#[test]
fn edit_whitelist_and_select_preview_preserve_history_on_rejection() {
    let temp = TempDir::new("commands-fake");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let snaps = temp.path().join("snaps");
    fs::create_dir_all(&snaps).unwrap();
    let log = temp.path().join("params.log");
    let fake = fake_ba(
        temp.path(),
        r#"
body=$(cat)
case " $* " in
  *" snapshot.save "*)
    mkdir -p "$FAKE_SNAP"
    f="$FAKE_SNAP/snap-$(date +%s%N)-$$.blend"
    printf 'fake-blend' > "$f"
    printf '{"path":"%s"}\n' "$f"
    ;;
  *" snapshot.diff "*)
    printf '%s\n' '{"summary":{"added":0,"changed":0,"removed":0}}'
    ;;
  *" session.info "*)
    printf '%s\n' '{"dirty":false,"filepath":"","snapshots":[],"digest":{"cameras":{},"scene":"fake-digest"}}'
    ;;
  *" script.run "*)
    case "$body" in
      *'"params":'*)
        if [ -n "${FAKE_EDIT_LOG:-}" ]; then printf '%s\n' "$body" >> "$FAKE_EDIT_LOG"; fi
        case "${FAKE_MODE:-preview}" in
          reject)
            printf '%s\n' '{"result":{"ok":false,"action":"inset","changed":false,"error":{"code":"INVALID_OPTION","message":"inset rejects a closed zero-depth region","hint":"Use a nonzero depth for a closed region"}}}'
            ;;
          edit)
            printf '%s\n' '{"result":{"ok":true,"changed":true,"read_only":false}}'
            ;;
          *)
            printf '%s\n' '{"result":{"ok":true,"action":"preview","changed":false,"read_only":true}}'
            ;;
        esac
        ;;
      *)
        printf '%s\n' '{"result":{"parts":[],"bounds":null,"triangles":0,"complete":true,"scale":1.0,"duplicate_ids":[]}}'
        ;;
    esac
    ;;
  *)
    printf '{}\n'
    ;;
esac
"#,
    );
    let snap_str = snaps.to_str().unwrap();
    let log_str = log.to_str().unwrap();
    let base_envs = [("FAKE_SNAP", snap_str)];
    fake_ok(
        &home,
        &["--json", "--session", "cmds", "session", "reset"],
        None,
        &fake,
        &base_envs,
    );
    fake_ok(
        &home,
        &["--json", "--session", "cmds", "branch", "alt"],
        None,
        &fake,
        &base_envs,
    );
    let before = fake_ok(
        &home,
        &["--json", "--session", "cmds", "history"],
        None,
        &fake,
        &base_envs,
    );
    assert_eq!(before["data"]["sequence"], 2);
    let head_path = home.join("scenes/cmds/head.json");
    let head_before = fs::read(&head_path).unwrap();
    let records_before = fs::read_dir(home.join("scenes/cmds/records"))
        .unwrap()
        .count();
    let target = "baku-kit/chair/v1/object/seat.cushion";

    let preview_envs = [
        ("FAKE_SNAP", snap_str),
        ("FAKE_MODE", "preview"),
        ("FAKE_EDIT_LOG", log_str),
    ];
    let preview = fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "cmds",
            "select",
            target,
            "--selection",
            r#"{"by":"material","material":"Copper"}"#,
        ],
        None,
        &fake,
        &preview_envs,
    );
    assert_eq!(preview["data"]["sequence"], 2);
    assert_eq!(fs::read(&head_path).unwrap(), head_before);
    assert_eq!(
        fs::read_dir(home.join("scenes/cmds/records"))
            .unwrap()
            .count(),
        records_before
    );
    let after_preview = fake_ok(
        &home,
        &["--json", "--session", "cmds", "history"],
        None,
        &fake,
        &base_envs,
    );
    assert_eq!(after_preview, before);
    let preview_log = fs::read_to_string(&log).unwrap();
    assert!(
        preview_log.contains(r#""material":"Copper""#),
        "selection not passed through: {preview_log}"
    );

    let reject_envs = [
        ("FAKE_SNAP", snap_str),
        ("FAKE_MODE", "reject"),
        ("FAKE_EDIT_LOG", log_str),
    ];
    let rejected = fake_err(
        &home,
        &[
            "--json",
            "--session",
            "cmds",
            "edit",
            "inset",
            target,
            r#"{"selection":{"by":"material","material":"Copper"},"thickness":0.02,"depth":0}"#,
        ],
        None,
        &fake,
        &reject_envs,
        2,
        "INVALID_OPTION",
    );
    assert_eq!(rejected["commit"]["state"], "none");
    assert!(rejected["error"]["message"]
        .as_str()
        .unwrap()
        .contains("zero-depth"));
    assert_eq!(
        rejected["error"]["fix_hint"],
        "Use a nonzero depth for a closed region"
    );
    assert_eq!(fs::read(&head_path).unwrap(), head_before);
    assert_eq!(
        fs::read_dir(home.join("scenes/cmds/records"))
            .unwrap()
            .count(),
        records_before
    );
    let after_reject = fake_ok(
        &home,
        &["--json", "--session", "cmds", "history"],
        None,
        &fake,
        &base_envs,
    );
    assert_eq!(after_reject, before);
    assert_eq!(
        fs::read_dir(home.join("scenes/cmds/intents"))
            .map(|entries| entries.count())
            .unwrap_or(0),
        0
    );
    let reject_log = fs::read_to_string(&log).unwrap();
    assert!(reject_log.contains(r#""action":"inset""#));
    assert!(reject_log.contains(r#""thickness":0.02"#));
    assert!(reject_log.contains(r#""depth":0"#));

    let edit_envs = [
        ("FAKE_SNAP", snap_str),
        ("FAKE_MODE", "edit"),
        ("FAKE_EDIT_LOG", log_str),
    ];
    let saved = fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "cmds",
            "edit",
            "save_selection",
            target,
            r#"{"name":"non-steel","selection":{"by":"invert","selection":{"by":"material","material":"Steel"}}}"#,
        ],
        None,
        &fake,
        &edit_envs,
    );
    assert_eq!(saved["data"]["sequence"], 3);
    assert_eq!(saved["data"]["result"]["ok"], true);
    let after_saved = fake_ok(
        &home,
        &["--json", "--session", "cmds", "history"],
        None,
        &fake,
        &base_envs,
    );
    assert_eq!(after_saved["data"]["sequence"], 3);
    assert_eq!(after_saved["data"]["ancestry"].as_array().unwrap().len(), 2);
    let operation = &after_saved["data"]["ancestry"][1]["operation"];
    assert_eq!(operation["kind"], "edit");
    assert_eq!(operation["params"]["action"], "save_selection");
    assert_eq!(operation["params"]["name"], "non-steel");
    assert_eq!(operation["params"]["selection"]["by"], "invert");
    let edit_log = fs::read_to_string(&log).unwrap();
    assert!(edit_log.contains(r#""name":"non-steel""#));
    assert!(edit_log.contains(r#""material":"Steel""#));

    for action in [
        "bridge",
        "bend",
        "twist",
        "taper",
        "lattice",
        "conform",
        "loop_cut",
        "subdivide",
        "smooth",
        "weld",
        "remesh",
        "sculpt",
    ] {
        let accepted = fake_ok(
            &home,
            &[
                "--json",
                "--session",
                "cmds",
                "edit",
                action,
                target,
                r#"{"selection":{"by":"part"}}"#,
            ],
            None,
            &fake,
            &edit_envs,
        );
        assert_eq!(accepted["data"]["result"]["ok"], true, "action {action}");
    }
    let edited_log = fs::read_to_string(&log).unwrap();
    for action in [
        "bridge",
        "bend",
        "twist",
        "taper",
        "lattice",
        "conform",
        "loop_cut",
        "subdivide",
        "smooth",
        "weld",
        "remesh",
        "sculpt",
    ] {
        assert!(
            edited_log.contains(&format!(r#""action":"{action}""#)),
            "action {action} not forwarded: {edited_log}"
        );
    }
}

#[cfg(unix)]
#[test]
fn geometry_command_assembles_params_rejects_overrides_and_records_kind() {
    let temp = TempDir::new("geometry-fake");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let snaps = temp.path().join("snaps");
    fs::create_dir_all(&snaps).unwrap();
    let log = temp.path().join("geometry-params.log");
    let fake = fake_ba(
        temp.path(),
        r#"
body=$(cat)
case " $* " in
  *" snapshot.save "*)
    mkdir -p "$FAKE_SNAP"
    f="$FAKE_SNAP/snap-$(date +%s%N)-$$.blend"
    printf 'fake-blend' > "$f"
    printf '{"path":"%s"}\n' "$f"
    ;;
  *" snapshot.diff "*)
    printf '%s\n' '{"summary":{"added":0,"changed":0,"removed":0}}'
    ;;
  *" session.info "*)
    printf '%s\n' '{"dirty":false,"filepath":"","snapshots":[],"digest":{"cameras":{},"scene":"fake-digest"}}'
    ;;
  *" script.run "*)
    case "$body" in
      *'"params":'*)
        if [ -n "${FAKE_GEOMETRY_LOG:-}" ]; then printf '%s\n' "$body" >> "$FAKE_GEOMETRY_LOG"; fi
        printf '%s\n' '{"result":{"ok":true,"changed":true,"generator":"baku-kit/geometry","schema":1,"operation":"revolve"}}'
        ;;
      *)
        printf '%s\n' '{"result":{"parts":[],"bounds":null,"triangles":0,"complete":true,"scale":1.0,"duplicate_ids":[]}}'
        ;;
    esac
    ;;
  *)
    printf '{}\n'
    ;;
esac
"#,
    );
    let snap_str = snaps.to_str().unwrap();
    let log_str = log.to_str().unwrap();
    let envs = [("FAKE_SNAP", snap_str), ("FAKE_GEOMETRY_LOG", log_str)];
    fake_ok(
        &home,
        &["--json", "--session", "geom", "session", "reset"],
        None,
        &fake,
        &envs,
    );
    let created = fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "geom",
            "geometry",
            "revolve",
            "probe-vase",
            r#"{"label":"Unique Geometry Label 123","profile":[[0,0],[0.05,0],[0.05,0.2],[0,0.2]],"segments":24}"#,
        ],
        None,
        &fake,
        &envs,
    );
    assert_eq!(created["data"]["sequence"], 2);
    assert_eq!(created["data"]["result"]["generator"], "baku-kit/geometry");
    let history = fake_ok(
        &home,
        &["--json", "--session", "geom", "history"],
        None,
        &fake,
        &envs,
    );
    assert_eq!(history["data"]["ancestry"].as_array().unwrap().len(), 2);
    let geometry_operation = &history["data"]["ancestry"][1]["operation"];
    assert_eq!(geometry_operation["kind"], "geometry");
    assert_eq!(geometry_operation["params"]["op"], "revolve");
    assert_eq!(geometry_operation["params"]["part"], "probe-vase");
    assert_eq!(
        geometry_operation["params"]["label"],
        "Unique Geometry Label 123"
    );
    assert_eq!(
        geometry_operation["params"]["profile"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert_eq!(geometry_operation["params"]["segments"], 24);
    let logged = fs::read_to_string(&log).unwrap();
    assert!(logged.contains(r#""op":"revolve""#));
    assert!(logged.contains(r#""part":"probe-vase""#));
    assert!(logged.contains(r#""label":"Unique Geometry Label 123""#));

    let options_file = write_file(
        temp.path(),
        "cup.json",
        r#"{"label":"Unique Geometry Label 456","profile":[[0,0],[0.04,0],[0.04,0.1],[0,0.1]]}"#,
    );
    let options_arg = format!("@{options_file}");
    let cup = fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "geom",
            "geometry",
            "revolve",
            "probe-cup",
            &options_arg,
        ],
        None,
        &fake,
        &envs,
    );
    assert_eq!(cup["data"]["sequence"], 3);
    let history = fake_ok(
        &home,
        &["--json", "--session", "geom", "history"],
        None,
        &fake,
        &envs,
    );
    let cup_operation = &history["data"]["ancestry"][2]["operation"];
    assert_eq!(cup_operation["kind"], "geometry");
    assert_eq!(cup_operation["params"]["op"], "revolve");
    assert_eq!(cup_operation["params"]["part"], "probe-cup");
    assert_eq!(
        cup_operation["params"]["label"],
        "Unique Geometry Label 456"
    );
    let logged = fs::read_to_string(&log).unwrap();
    assert!(logged.contains(r#""part":"probe-cup""#));

    fake_ok(
        &home,
        &["--json", "--session", "guard", "session", "reset"],
        None,
        &fake,
        &envs,
    );
    let before = fake_ok(
        &home,
        &["--json", "--session", "guard", "history"],
        None,
        &fake,
        &envs,
    );
    assert_eq!(before["data"]["sequence"], 0);
    let log_before = fs::read_to_string(&log).unwrap();
    let part_override = fake_err(
        &home,
        &[
            "--json",
            "--session",
            "guard",
            "geometry",
            "revolve",
            "probe-vase",
            r#"{"part":"other","profile":[[0,0],[0.05,0],[0,0.1]]}"#,
        ],
        None,
        &fake,
        &envs,
        2,
        "INVALID_ARGUMENT",
    );
    assert!(part_override["error"]["message"]
        .as_str()
        .unwrap()
        .contains("Pass op and part as positional arguments only"));
    let op_override = fake_err(
        &home,
        &[
            "--json",
            "--session",
            "guard",
            "geometry",
            "revolve",
            "probe-vase",
            r#"{"op":"sweep","profile":[[0,0],[0.05,0],[0,0.1]]}"#,
        ],
        None,
        &fake,
        &envs,
        2,
        "INVALID_ARGUMENT",
    );
    assert_eq!(op_override["error"]["code"], "INVALID_ARGUMENT");
    let after = fake_ok(
        &home,
        &["--json", "--session", "guard", "history"],
        None,
        &fake,
        &envs,
    );
    assert_eq!(after, before);
    assert_eq!(after["data"]["sequence"], 0);
    assert_eq!(fs::read_to_string(&log).unwrap(), log_before);

    for (op, part) in [
        ("revolve", "op-revolve"),
        ("rounded_box", "op-rounded-box"),
        ("extrude", "op-extrude"),
        ("sweep", "op-sweep"),
        ("loft", "op-loft"),
        ("curve_mesh", "op-curve-mesh"),
    ] {
        let options = format!(r#"{{"label":"{op} geometry"}}"#);
        let result = fake_ok(
            &home,
            &[
                "--json",
                "--session",
                "guard",
                "geometry",
                op,
                part,
                &options,
            ],
            None,
            &fake,
            &envs,
        );
        assert_eq!(result["data"]["result"]["ok"], true, "op {op}");
        let history = fake_ok(
            &home,
            &["--json", "--session", "guard", "history"],
            None,
            &fake,
            &envs,
        );
        let record = history["data"]["ancestry"]
            .as_array()
            .unwrap()
            .last()
            .unwrap();
        assert_eq!(record["operation"]["kind"], "geometry", "op {op}");
        assert_eq!(record["operation"]["params"]["op"], op);
        assert_eq!(record["operation"]["params"]["part"], part);
        assert_eq!(
            record["operation"]["params"]["label"],
            format!("{op} geometry")
        );
    }
}

#[cfg(unix)]
#[test]
fn pattern_command_assembles_flat_params_rejects_overrides_and_records_kind() {
    let temp = TempDir::new("pattern-fake");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let snaps = temp.path().join("snaps");
    fs::create_dir_all(&snaps).unwrap();
    let log = temp.path().join("pattern-params.log");
    let fake = fake_ba(
        temp.path(),
        r#"
body=$(cat)
case " $* " in
  *" snapshot.save "*)
    mkdir -p "$FAKE_SNAP"
    f="$FAKE_SNAP/snap-$(date +%s%N)-$$.blend"
    printf 'fake-blend' > "$f"
    printf '{"path":"%s"}\n' "$f"
    ;;
  *" snapshot.diff "*)
    printf '%s\n' '{"summary":{"added":0,"changed":0,"removed":0}}'
    ;;
  *" session.info "*)
    printf '%s\n' '{"dirty":false,"filepath":"","snapshots":[],"digest":{"cameras":{},"scene":"fake-digest"}}'
    ;;
  *" script.run "*)
    case "$body" in
      *'"params":'*)
        if [ -n "${FAKE_PATTERN_LOG:-}" ]; then printf '%s\n' "$body" >> "$FAKE_PATTERN_LOG"; fi
        printf '%s\n' '{"result":{"ok":true,"changed":true,"generator":"baku-kit/pattern","schema":1,"operation":"radial"}}'
        ;;
      *)
        printf '%s\n' '{"result":{"parts":[],"bounds":null,"triangles":0,"complete":true,"scale":1.0,"duplicate_ids":[]}}'
        ;;
    esac
    ;;
  *)
    printf '{}\n'
    ;;
esac
"#,
    );
    let envs = [
        ("FAKE_SNAP", snaps.to_str().unwrap()),
        ("FAKE_PATTERN_LOG", log.to_str().unwrap()),
    ];
    fake_ok(
        &home,
        &["--json", "--session", "pat", "session", "reset"],
        None,
        &fake,
        &envs,
    );
    let radial = fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "pat",
            "pattern",
            "radial",
            "fixture/radial_src",
            r#"{"label":"Radial Array","count":4,"angle_deg":360}"#,
        ],
        None,
        &fake,
        &envs,
    );
    assert_eq!(radial["data"]["sequence"], 2);
    let history = fake_ok(
        &home,
        &["--json", "--session", "pat", "history"],
        None,
        &fake,
        &envs,
    );
    let record = &history["data"]["ancestry"][1]["operation"];
    assert_eq!(record["kind"], "pattern");
    assert_eq!(record["version"], 1);
    assert_eq!(record["params"]["op"], "radial");
    assert_eq!(record["params"]["part"], "fixture/radial_src");
    assert_eq!(record["params"]["label"], "Radial Array");
    assert_eq!(record["params"]["count"], 4);

    let options_file = write_file(
        temp.path(),
        "path.json",
        r#"{"count":3,"path":[[0,0,0],[0.2,0,0]],"align":true}"#,
    );
    let options_arg = format!("@{options_file}");
    let path_result = fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "pat",
            "pattern",
            "path",
            "fixture/path_src",
            &options_arg,
        ],
        None,
        &fake,
        &envs,
    );
    assert_eq!(path_result["data"]["sequence"], 3);
    let scatter = fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "pat",
            "pattern",
            "scatter",
            "fixture/scatter_src",
            r#"{"surface":"fixture/panel_surface","count":12,"seed":7,"align":true,"offset":0.01}"#,
        ],
        None,
        &fake,
        &envs,
    );
    assert_eq!(scatter["data"]["sequence"], 4);
    let history = fake_ok(
        &home,
        &["--json", "--session", "pat", "history"],
        None,
        &fake,
        &envs,
    );
    let ancestry = history["data"]["ancestry"].as_array().unwrap();
    assert_eq!(ancestry.len(), 4);
    assert_eq!(ancestry[2]["operation"]["kind"], "pattern");
    assert_eq!(ancestry[2]["operation"]["version"], 1);
    assert_eq!(ancestry[2]["operation"]["params"]["op"], "path");
    assert_eq!(
        ancestry[2]["operation"]["params"]["part"],
        "fixture/path_src"
    );
    assert_eq!(ancestry[3]["operation"]["params"]["op"], "scatter");
    assert_eq!(
        ancestry[3]["operation"]["params"]["part"],
        "fixture/scatter_src"
    );
    assert_eq!(
        ancestry[3]["operation"]["params"]["surface"],
        "fixture/panel_surface"
    );
    assert_eq!(ancestry[3]["operation"]["params"]["seed"], 7);
    let logged = fs::read_to_string(&log).unwrap();
    assert!(logged.contains(r#""op":"radial""#));
    assert!(logged.contains(r#""op":"path""#));
    assert!(logged.contains(r#""op":"scatter""#));

    let log_before = logged;
    let part_override = fake_err(
        &home,
        &[
            "--json",
            "--session",
            "pat",
            "pattern",
            "radial",
            "fixture/radial_src",
            r#"{"part":"other","count":2}"#,
        ],
        None,
        &fake,
        &envs,
        2,
        "INVALID_ARGUMENT",
    );
    assert!(part_override["error"]["message"]
        .as_str()
        .unwrap()
        .contains("Pass op and part as positional arguments only"));
    let op_override = fake_err(
        &home,
        &[
            "--json",
            "--session",
            "pat",
            "pattern",
            "radial",
            "fixture/radial_src",
            r#"{"op":"path","count":2}"#,
        ],
        None,
        &fake,
        &envs,
        2,
        "INVALID_ARGUMENT",
    );
    assert_eq!(op_override["error"]["code"], "INVALID_ARGUMENT");
    let after = fake_ok(
        &home,
        &["--json", "--session", "pat", "history"],
        None,
        &fake,
        &envs,
    );
    assert_eq!(after["data"]["sequence"], 4);
    assert_eq!(fs::read_to_string(&log).unwrap(), log_before);
}

#[cfg(unix)]
#[test]
fn parts_library_list_is_read_only_and_writes_use_transactions() {
    let temp = TempDir::new("parts-fake");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let snaps = temp.path().join("snaps");
    fs::create_dir_all(&snaps).unwrap();
    let parts_log = temp.path().join("parts.log");
    let snapshot_log = temp.path().join("snapshot.log");
    let fake = fake_ba(
        temp.path(),
        r#"
body=$(cat)
case " $* " in
  *" snapshot.save "*)
    if [ -n "${FAKE_SNAPSHOT_LOG:-}" ]; then printf 'save\n' >> "$FAKE_SNAPSHOT_LOG"; fi
    mkdir -p "$FAKE_SNAP"
    f="$FAKE_SNAP/snap-$(date +%s%N)-$$.blend"
    printf 'fake-blend' > "$f"
    printf '{"path":"%s"}\n' "$f"
    ;;
  *" snapshot.diff "*)
    printf '%s\n' '{"summary":{"added":0,"changed":0,"removed":0}}'
    ;;
  *" session.info "*)
    printf '%s\n' '{"dirty":false,"filepath":"","snapshots":[],"digest":{"cameras":{},"scene":"fake-digest"}}'
    ;;
  *" script.run "*)
    case "$body" in
      *'"params":'*)
        if [ -n "${FAKE_PARTS_LOG:-}" ]; then printf '%s\n' "$body" >> "$FAKE_PARTS_LOG"; fi
        case "$body" in
          *'"op":"library"'*'"part":"list"'*)
            printf '%s\n' '{"result":{"ok":true,"op":"library","read_only":true,"changed":false,"part":null,"result":{"components":["cable","gear","handle","hinge","railing","screw"]}}}'
            ;;
          *)
            if [ "${FAKE_PARTS_MODE:-ok}" = "reject" ]; then
              printf '%s\n' '{"result":{"ok":false,"op":"duplicate","read_only":false,"changed":false,"part":"box","error":{"code":"TARGET_NOT_FOUND","message":"missing box","hint":"check ids","details":{"id":"box"}}}}'
            else
              printf '%s\n' '{"result":{"ok":true,"op":"parts","read_only":false,"changed":true,"part":"box","result":{"done":true}}}'
            fi
            ;;
        esac
        ;;
      *)
        printf '%s\n' '{"result":{"parts":[],"bounds":null,"triangles":0,"complete":true,"scale":1.0,"duplicate_ids":[]}}'
        ;;
    esac
    ;;
  *)
    printf '{}\n'
    ;;
esac
"#,
    );
    let envs = [
        ("FAKE_SNAP", snaps.to_str().unwrap()),
        ("FAKE_PARTS_LOG", parts_log.to_str().unwrap()),
        ("FAKE_SNAPSHOT_LOG", snapshot_log.to_str().unwrap()),
    ];
    fake_ok(
        &home,
        &["--json", "--session", "parts", "session", "reset"],
        None,
        &fake,
        &envs,
    );
    let history_path = home.join("scenes/parts/head.json");
    let records_dir = home.join("scenes/parts/records");
    assert!(!history_path.exists());
    let list = fake_ok(
        &home,
        &["--json", "--session", "parts", "parts", "library", "list"],
        None,
        &fake,
        &envs,
    );
    assert_eq!(list["data"]["ok"], true);
    assert_eq!(list["data"]["op"], "library");
    assert_eq!(list["data"]["read_only"], true);
    assert_eq!(list["data"]["changed"], false);
    assert_eq!(list["data"]["part"], Value::Null);
    assert_eq!(
        list["data"]["result"]["components"],
        serde_json::json!(["cable", "gear", "handle", "hinge", "railing", "screw"])
    );
    assert_eq!(list["commit"]["state"], "none");
    assert!(!history_path.exists());
    assert_eq!(
        fs::read_dir(&records_dir)
            .map(|entries| entries.count())
            .unwrap_or(0),
        0
    );
    assert!(!snapshot_log.exists() || fs::read_to_string(&snapshot_log).unwrap().is_empty());
    let list_log = fs::read_to_string(&parts_log).unwrap();
    assert!(list_log.contains(r#""op":"library""#));
    assert!(list_log.contains(r#""part":"list""#));
    assert!(!list_log.contains(r#""options""#));

    fake_ok(
        &home,
        &["--json", "--session", "parts", "branch", "alt"],
        None,
        &fake,
        &envs,
    );
    let baseline = fake_ok(
        &home,
        &["--json", "--session", "parts", "history"],
        None,
        &fake,
        &envs,
    );
    assert_eq!(baseline["data"]["sequence"], 2);

    let hinge = fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "parts",
            "parts",
            "library",
            "hinge",
            r#"{"name":"cabinet-hinge"}"#,
        ],
        None,
        &fake,
        &envs,
    );
    assert_eq!(hinge["data"]["sequence"], 3);
    assert_eq!(hinge["data"]["result"]["ok"], true);
    let history = fake_ok(
        &home,
        &["--json", "--session", "parts", "history"],
        None,
        &fake,
        &envs,
    );
    let operation = &history["data"]["ancestry"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["operation"];
    assert_eq!(operation["kind"], "parts");
    assert_eq!(operation["version"], 1);
    assert_eq!(operation["params"]["op"], "library");
    assert_eq!(operation["params"]["part"], "hinge");
    assert_eq!(operation["params"]["name"], "cabinet-hinge");

    let options_file = write_file(temp.path(), "duplicate.json", r#"{"offset":[0.3,0,0]}"#);
    let options_arg = format!("@{options_file}");
    for (op, part, options) in [
        ("duplicate", "box", options_arg.as_str()),
        ("instance", "box", r#"{"count":2}"#),
        ("split", "box", r#"{"plane":0}"#),
        ("merge", "box", r#"{"parts":["other"]}"#),
        ("replace", "box", r#"{"source":"source-id"}"#),
    ] {
        let done = fake_ok(
            &home,
            &["--json", "--session", "parts", "parts", op, part, options],
            None,
            &fake,
            &envs,
        );
        assert_eq!(done["data"]["result"]["ok"], true, "op {op}");
        let history = fake_ok(
            &home,
            &["--json", "--session", "parts", "history"],
            None,
            &fake,
            &envs,
        );
        let record = history["data"]["ancestry"]
            .as_array()
            .unwrap()
            .last()
            .unwrap();
        assert_eq!(record["operation"]["kind"], "parts", "op {op}");
        assert_eq!(record["operation"]["version"], 1, "op {op}");
        assert_eq!(record["operation"]["params"]["op"], op);
        assert_eq!(record["operation"]["params"]["part"], part);
    }
    let logged = fs::read_to_string(&parts_log).unwrap();
    for (op, part) in [
        ("duplicate", "box"),
        ("instance", "box"),
        ("split", "box"),
        ("merge", "box"),
        ("replace", "box"),
    ] {
        assert!(logged.contains(&format!(r#""op":"{op}""#)), "{op}");
        assert!(logged.contains(&format!(r#""part":"{part}""#)), "{part}");
    }

    let before_reject = fake_ok(
        &home,
        &["--json", "--session", "parts", "history"],
        None,
        &fake,
        &envs,
    );
    let head_before = fs::read(&history_path).unwrap();
    let records_before = fs::read_dir(&records_dir).unwrap().count();
    let log_before = fs::read_to_string(&parts_log).unwrap();
    let rejected = fake_err(
        &home,
        &[
            "--json",
            "--session",
            "parts",
            "parts",
            "duplicate",
            "box",
            "{}",
        ],
        None,
        &fake,
        &[
            ("FAKE_SNAP", snaps.to_str().unwrap()),
            ("FAKE_PARTS_LOG", parts_log.to_str().unwrap()),
            ("FAKE_SNAPSHOT_LOG", snapshot_log.to_str().unwrap()),
            ("FAKE_PARTS_MODE", "reject"),
        ],
        2,
        "TARGET_NOT_FOUND",
    );
    assert_eq!(rejected["error"]["message"], "missing box");
    assert_eq!(rejected["error"]["fix_hint"], "check ids");
    assert_eq!(rejected["error"]["details"]["id"], "box");
    assert_eq!(fs::read(&history_path).unwrap(), head_before);
    assert_eq!(fs::read_dir(&records_dir).unwrap().count(), records_before);
    assert_eq!(
        fs::read_dir(home.join("scenes/parts/intents"))
            .map(|entries| entries.count())
            .unwrap_or(0),
        0
    );
    let after_reject = fake_ok(
        &home,
        &["--json", "--session", "parts", "history"],
        None,
        &fake,
        &envs,
    );
    assert_eq!(after_reject, before_reject);
    assert!(fs::read_to_string(&parts_log)
        .unwrap()
        .starts_with(&log_before));

    let log_before_override = fs::read_to_string(&parts_log).unwrap();
    for options in [r#"{"part":"other"}"#, r#"{"op":"instance"}"#] {
        let override_error = fake_err(
            &home,
            &[
                "--json",
                "--session",
                "parts",
                "parts",
                "duplicate",
                "box",
                options,
            ],
            None,
            &fake,
            &envs,
            2,
            "INVALID_ARGUMENT",
        );
        assert!(override_error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Pass op and part as positional arguments only"));
    }
    assert_eq!(fs::read_to_string(&parts_log).unwrap(), log_before_override);
    let after_override = fake_ok(
        &home,
        &["--json", "--session", "parts", "history"],
        None,
        &fake,
        &envs,
    );
    assert_eq!(after_override, before_reject);

    let snapshots_before_list = fs::read_to_string(&snapshot_log).unwrap().lines().count();

    let list_again = fake_ok(
        &home,
        &["--json", "--session", "parts", "parts", "library", "list"],
        None,
        &fake,
        &envs,
    );
    assert_eq!(list_again["data"]["read_only"], true);
    assert_eq!(
        fs::read_to_string(&snapshot_log).unwrap().lines().count(),
        snapshots_before_list,
        "library list must not write snapshots"
    );
    let after_list = fake_ok(
        &home,
        &["--json", "--session", "parts", "history"],
        None,
        &fake,
        &envs,
    );
    assert_eq!(after_list, before_reject);
}

#[cfg(unix)]
#[test]
fn codegen_cli_preserves_selected_branch_and_only_writes_when_script_exists() {
    let temp = TempDir::new("codegen-fake");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let snaps = temp.path().join("snaps");
    fs::create_dir_all(&snaps).unwrap();
    let log = temp.path().join("codegen-ba.log");
    let fake = fake_ba(
        temp.path(),
        r#"
body=$(cat)
case " $* " in
  *" snapshot.save "*)
    mkdir -p "$FAKE_SNAP"
    f="$FAKE_SNAP/snap-$(date +%s%N)-$$.blend"
    printf 'fake-blend' > "$f"
    printf '{"path":"%s"}\n' "$f"
    ;;
  *" snapshot.diff "*)
    printf '%s\n' '{"summary":{"added":0,"changed":0,"removed":0}}'
    ;;
  *" session.info "*)
    printf '%s\n' '{"dirty":false,"filepath":"","snapshots":[],"digest":{"cameras":{},"scene":"fake-digest"}}'
    ;;
  *" script.run "*)
    if [ -n "${FAKE_LOG:-}" ]; then printf '%s\n' "$body" >> "$FAKE_LOG"; fi
    case "$body" in
      *'"op":"rounded_box"'*)
        printf '%s\n' '{"result":{"ok":true,"changed":true}}'
        ;;
      *)
        printf '%s\n' '{"result":{"parts":[],"bounds":null,"triangles":0,"complete":true,"scale":1.0,"duplicate_ids":[]}}'
        ;;
    esac
    ;;
  *)
    printf '{}\n'
    ;;
esac
"#,
    );
    let envs = [
        ("FAKE_SNAP", snaps.to_str().unwrap()),
        ("FAKE_LOG", log.to_str().unwrap()),
    ];
    fake_ok(
        &home,
        &["--json", "--session", "cg", "session", "reset"],
        None,
        &fake,
        &envs,
    );
    fake_ok(
        &home,
        &["--json", "--session", "cg", "branch", "empty-alt"],
        None,
        &fake,
        &envs,
    );

    let no_script_out = temp.path().join("none.js");
    fs::write(&no_script_out, "// keep existing content\n").unwrap();
    let log_before_empty = fs::read_to_string(&log).unwrap_or_default();
    let empty = fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "cg",
            "codegen",
            "empty-alt",
            "--out",
            no_script_out.to_str().unwrap(),
        ],
        None,
        &fake,
        &envs,
    );
    assert_eq!(empty["commit"]["state"], "none");
    assert_eq!(empty["data"]["written"], false);
    assert_eq!(empty["data"]["out"], Value::Null);
    assert_eq!(empty["data"]["branch"], "empty-alt");
    assert_eq!(empty["data"]["report"]["schema"], "bk.codegen.report/1");
    assert_eq!(empty["data"]["report"]["status"], "nothing");
    assert_eq!(empty["data"]["report"]["complete"], false);
    assert_eq!(empty["data"]["report"]["empty_start"], true);
    assert_eq!(empty["data"]["report"]["branch"], "empty-alt");
    assert_eq!(empty["data"]["report"]["tip_branch"], "main");
    assert_eq!(
        fs::read_to_string(&no_script_out).unwrap(),
        "// keep existing content\n"
    );
    assert_eq!(
        fs::read_to_string(&log).unwrap_or_default(),
        log_before_empty
    );

    fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "cg",
            "geometry",
            "rounded_box",
            "box",
            r#"{"size":[0.2,0.2,0.2]}"#,
        ],
        None,
        &fake,
        &envs,
    );
    fake_ok(
        &home,
        &["--json", "--session", "cg", "branch", "feature"],
        None,
        &fake,
        &envs,
    );
    let history_before = fake_ok(
        &home,
        &["--json", "--session", "cg", "history"],
        None,
        &fake,
        &envs,
    );
    let head_path = home.join("scenes/cg/head.json");
    let head_before = fs::read(&head_path).unwrap();
    let records_before = fs::read_dir(home.join("scenes/cg/records"))
        .unwrap()
        .count();
    let log_before_codegen = fs::read_to_string(&log).unwrap();
    let out = temp.path().join("generated.js");
    let generated = fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "cg",
            "codegen",
            "feature",
            "--out",
            out.to_str().unwrap(),
        ],
        None,
        &fake,
        &envs,
    );
    assert_eq!(generated["commit"]["state"], "none");
    assert_eq!(generated["data"]["written"], true);
    assert_eq!(
        generated["data"]["out"],
        fs::canonicalize(temp.path())
            .unwrap()
            .join("generated.js")
            .display()
            .to_string()
    );
    assert_eq!(generated["data"]["branch"], "feature");
    assert_eq!(generated["data"]["report"]["branch"], "feature");
    assert_eq!(generated["data"]["report"]["tip_branch"], "empty-alt");
    assert_eq!(generated["data"]["report"]["status"], "complete");
    assert_eq!(generated["data"]["report"]["complete"], true);
    assert_eq!(
        generated["data"]["report"]["emitted"][0]["kind"],
        "geometry"
    );
    let script = fs::read_to_string(&out).unwrap();
    assert!(script.contains("return await bkMain();"));
    assert_eq!(fs::read(&head_path).unwrap(), head_before);
    assert_eq!(
        fs::read_dir(home.join("scenes/cg/records"))
            .unwrap()
            .count(),
        records_before
    );
    assert_eq!(fs::read_to_string(&log).unwrap(), log_before_codegen);
    let history_after = fake_ok(
        &home,
        &["--json", "--session", "cg", "history"],
        None,
        &fake,
        &envs,
    );
    assert_eq!(history_after, history_before);

    fs::write(&out, "// hand edited\n").unwrap();
    let refused = fake_err(
        &home,
        &[
            "--json",
            "--session",
            "cg",
            "codegen",
            "feature",
            "--out",
            out.to_str().unwrap(),
        ],
        None,
        &fake,
        &envs,
        2,
        "OUTPUT_EXISTS",
    );
    assert_eq!(refused["commit"]["state"], "none");
    assert_eq!(fs::read_to_string(&out).unwrap(), "// hand edited\n");
    let forced = fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "cg",
            "codegen",
            "feature",
            "--out",
            out.to_str().unwrap(),
            "--force",
        ],
        None,
        &fake,
        &envs,
    );
    assert_eq!(forced["data"]["written"], true);
    assert_ne!(fs::read_to_string(&out).unwrap(), "// hand edited\n");

    let missing_out = temp.path().join("missing.js");
    fake_err(
        &home,
        &[
            "--json",
            "--session",
            "cg",
            "codegen",
            "missing-source",
            "--out",
            missing_out.to_str().unwrap(),
        ],
        None,
        &fake,
        &envs,
        3,
        "SOURCE_NOT_FOUND",
    );
    assert!(!missing_out.exists());

    let revision = history_after["data"]["head"].as_str().unwrap().to_string();
    let revision_out = temp.path().join("revision.js");
    let selected = fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "cg",
            "codegen",
            &revision,
            "--out",
            revision_out.to_str().unwrap(),
        ],
        None,
        &fake,
        &envs,
    );
    assert_eq!(selected["data"]["source"]["kind"], "revision");
    assert_eq!(selected["data"]["source"]["name"], revision);
    assert_eq!(selected["data"]["branch"], Value::Null);
    assert_eq!(selected["data"]["report"]["branch"], "empty-alt");
    assert_eq!(selected["data"]["report"]["tip_branch"], "empty-alt");
    assert!(revision_out.is_file());

    let source_blend = temp.path().join("source.blend");
    fs::write(&source_blend, b"BLENDER-source-scene").unwrap();
    fake_err(
        &home,
        &[
            "--json",
            "--session",
            "cg",
            "codegen",
            "feature",
            "--out",
            source_blend.to_str().unwrap(),
            "--force",
        ],
        None,
        &fake,
        &envs,
        2,
        "INVALID_PATH",
    );
    assert_eq!(fs::read(&source_blend).unwrap(), b"BLENDER-source-scene");

    let source_import = temp.path().join("imported.glb");
    fs::write(&source_import, b"glTF-imported-source").unwrap();
    fake_err(
        &home,
        &[
            "--json",
            "--session",
            "cg",
            "codegen",
            "feature",
            "--out",
            source_import.to_str().unwrap(),
            "--force",
        ],
        None,
        &fake,
        &envs,
        2,
        "INVALID_PATH",
    );
    assert_eq!(fs::read(&source_import).unwrap(), b"glTF-imported-source");

    let source_script = temp.path().join("source-script.js");
    fs::write(&source_script, b"// source script\n").unwrap();
    let linked_output = temp.path().join("linked-output.js");
    std::os::unix::fs::symlink(&source_script, &linked_output).unwrap();
    fake_err(
        &home,
        &[
            "--json",
            "--session",
            "cg",
            "codegen",
            "feature",
            "--out",
            linked_output.to_str().unwrap(),
            "--force",
        ],
        None,
        &fake,
        &envs,
        2,
        "INVALID_PATH",
    );
    assert_eq!(fs::read(&source_script).unwrap(), b"// source script\n");
    assert!(fs::symlink_metadata(&linked_output)
        .unwrap()
        .file_type()
        .is_symlink());

    let internal_paths = [
        (
            "scene blend",
            home.join("scenes/cg/blends/rev-000001.blend"),
        ),
        ("head", home.join("scenes/cg/head.json")),
        ("runtime", home.join("runtime/evil.js")),
        ("locks", home.join("locks/evil.js")),
        ("session", home.join("session")),
    ];
    for (label, path) in &internal_paths {
        let before = fs::read(path).ok();
        fake_err(
            &home,
            &[
                "--json",
                "--session",
                "cg",
                "codegen",
                "feature",
                "--out",
                path.to_str().unwrap(),
                "--force",
            ],
            None,
            &fake,
            &envs,
            2,
            "RESERVED_PATH",
        );
        assert_eq!(fs::read(path).ok(), before, "{label}");
    }

    let escape_dir = temp.path().join("escape");
    std::os::unix::fs::symlink(home.join("scenes/cg"), &escape_dir).unwrap();
    let escaped_output = escape_dir.join("escaped.js");
    fake_err(
        &home,
        &[
            "--json",
            "--session",
            "cg",
            "codegen",
            "feature",
            "--out",
            escaped_output.to_str().unwrap(),
            "--force",
        ],
        None,
        &fake,
        &envs,
        2,
        "RESERVED_PATH",
    );
    assert!(!home.join("scenes/cg/escaped.js").exists());
}

#[cfg(unix)]
#[test]
fn run_cli_uses_script_directory_params_and_pending_transaction() {
    let temp = TempDir::new("run-fake");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let snaps = temp.path().join("snaps");
    fs::create_dir_all(&snaps).unwrap();
    let log = temp.path().join("run-requests.log");
    let fake = fake_ba(
        temp.path(),
        r#"
body=$(cat)
case " $* " in
  *" snapshot.save "*)
    mkdir -p "$FAKE_SNAP"
    f="$FAKE_SNAP/snap-$(date +%s%N)-$$.blend"
    printf 'fake-blend' > "$f"
    printf '{"path":"%s"}\n' "$f"
    ;;
  *" snapshot.diff "*)
    printf '%s\n' '{"summary":{"added":0,"changed":0,"removed":0}}'
    ;;
  *" session.info "*)
    printf '%s\n' '{"dirty":false,"filepath":"","snapshots":[],"digest":{"cameras":{},"scene":"fake-digest"}}'
    ;;
  *" script.run "*)
    case "$body" in
      *'"path":'*)
        printf '%s\n' "$body" >> "$FAKE_RUN_LOG"
        case "${FAKE_RUN_MODE:-ok}" in
          uncertain)
            printf '%s\n' '{"error":{"code":"CONNECTION_ERROR","message":"daemon closed the socket before responding","details":{"session":"run","command":"script.run","retried":false},"retryable":false},"ok":false}' >&2
            exit 1
            ;;
          fail)
            printf '%s\n' '{"error":{"code":"SCRIPT_ERROR","message":"boom","details":{"rolled_back":true},"retryable":false},"ok":false}' >&2
            exit 1
            ;;
          *)
            printf '%s\n' '{"result":{"ran":true}}'
            ;;
        esac
        ;;
      *)
        printf '%s\n' '{"result":{"parts":[],"bounds":null,"triangles":0,"complete":true,"scale":1.0,"duplicate_ids":[]}}'
        ;;
    esac
    ;;
  *)
    printf '{}\n'
    ;;
esac
"#,
    );
    let script_dir = temp.path().join("scripts");
    fs::create_dir_all(&script_dir).unwrap();
    let script = write_file(&script_dir, "demo.js", "return params;\n");
    let script_bytes = fs::read(&script).unwrap();
    let canonical_script = fs::canonicalize(&script).unwrap();
    let canonical_root = canonical_script.parent().unwrap().to_path_buf();
    let envs = [
        ("FAKE_SNAP", snaps.to_str().unwrap()),
        ("FAKE_RUN_LOG", log.to_str().unwrap()),
    ];
    fake_ok(
        &home,
        &["--json", "--session", "run", "session", "reset"],
        None,
        &fake,
        &envs,
    );
    let history_before = fake_ok(
        &home,
        &["--json", "--session", "run", "history"],
        None,
        &fake,
        &envs,
    );

    fake_err(
        &home,
        &["--json", "--session", "run", "run", "missing.js"],
        None,
        &fake,
        &envs,
        3,
        "NOT_FOUND",
    );
    fake_err(
        &home,
        &["--json", "--session", "run", "run", &script, "--set", "bad"],
        None,
        &fake,
        &envs,
        2,
        "INVALID_OVERRIDE",
    );
    let history_after_invalid = fake_ok(
        &home,
        &["--json", "--session", "run", "history"],
        None,
        &fake,
        &envs,
    );
    assert_eq!(history_after_invalid, history_before);
    assert!(!log.exists());
    assert_eq!(
        fs::read_dir(home.join("scenes/run/intents"))
            .map(|entries| entries.count())
            .unwrap_or(0),
        0
    );

    let internal_dir = home.join("runtime");
    fs::create_dir_all(&internal_dir).unwrap();
    let internal_script = internal_dir.join("internal.js");
    fs::write(&internal_script, "return 1;\n").unwrap();
    fake_err(
        &home,
        &[
            "--json",
            "--session",
            "run",
            "run",
            internal_script.to_str().unwrap(),
        ],
        None,
        &fake,
        &envs,
        2,
        "RESERVED_PATH",
    );
    let linked_script = temp.path().join("linked-internal.js");
    std::os::unix::fs::symlink(&internal_script, &linked_script).unwrap();
    fake_err(
        &home,
        &[
            "--json",
            "--session",
            "run",
            "run",
            linked_script.to_str().unwrap(),
        ],
        None,
        &fake,
        &envs,
        2,
        "RESERVED_PATH",
    );
    assert_eq!(fs::read_to_string(&internal_script).unwrap(), "return 1;\n");
    let history_after_internal = fake_ok(
        &home,
        &["--json", "--session", "run", "history"],
        None,
        &fake,
        &envs,
    );
    assert_eq!(history_after_internal, history_before);
    assert!(!log.exists());

    let failed = fake_err(
        &home,
        &["--json", "--session", "run", "run", &script],
        None,
        &fake,
        &[envs[0], envs[1], ("FAKE_RUN_MODE", "fail")],
        1,
        "SCRIPT_ERROR",
    );
    assert_eq!(failed["commit"]["state"], "rolled_back");
    assert_eq!(failed["error"]["details"]["rolled_back"], true);
    let after_failed = fake_ok(
        &home,
        &["--json", "--session", "run", "history"],
        None,
        &fake,
        &envs,
    );
    assert_eq!(after_failed["data"]["sequence"], 1);
    assert_eq!(
        after_failed["data"]["ancestry"][0]["operation"]["kind"],
        "baseline"
    );
    assert_eq!(
        fs::read_dir(home.join("scenes/run/intents"))
            .map(|entries| entries.count())
            .unwrap_or(0),
        0
    );

    let succeeded = fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "run",
            "run",
            &script,
            "--set",
            "label=hello",
            "--set",
            "width=50cm",
            "--set",
            "angle=30deg",
            "--set",
            "flag=true",
            "--set",
            "point=[1,2]",
        ],
        None,
        &fake,
        &envs,
    );
    assert_eq!(succeeded["data"]["sequence"], 2);
    assert_eq!(succeeded["data"]["result"]["ran"], true);
    assert_eq!(succeeded["data"]["dimensions"], Value::Null);
    let logged = fs::read_to_string(&log).unwrap();
    let request: Value = serde_json::from_str(logged.lines().last().unwrap()).unwrap();
    assert_eq!(request["path"], canonical_script.display().to_string());
    assert_eq!(request["root"], canonical_root.display().to_string());
    assert_eq!(
        request["params"],
        serde_json::json!({
            "label": "hello",
            "width": 0.5,
            "angle": 30,
            "flag": true,
            "point": [1, 2],
        })
    );
    assert!(request.get("code").is_none());
    let history = fake_ok(
        &home,
        &["--json", "--session", "run", "history"],
        None,
        &fake,
        &envs,
    );
    assert_eq!(history["data"]["empty_start"], true);
    assert_eq!(history["data"]["ancestry"].as_array().unwrap().len(), 2);
    let script_revision = &history["data"]["ancestry"][1];
    assert_eq!(script_revision["operation"]["kind"], "script");
    assert_eq!(script_revision["operation"]["version"], 1);
    assert_eq!(
        script_revision["operation"]["params"]["path"],
        canonical_script.display().to_string()
    );
    assert_eq!(
        script_revision["operation"]["params"]["overrides"],
        request["params"]
    );
    assert_eq!(script_revision["recorded"], false);
    assert_eq!(script_revision["gaps"][0]["kind"], "native");

    let replay_out = temp.path().join("after-run.js");
    let replay = fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "run",
            "codegen",
            "main",
            "--out",
            replay_out.to_str().unwrap(),
        ],
        None,
        &fake,
        &envs,
    );
    assert_eq!(replay["data"]["written"], false);
    assert_eq!(replay["data"]["out"], Value::Null);
    assert_eq!(replay["data"]["report"]["status"], "nothing");
    assert_eq!(replay["data"]["report"]["omitted"][0]["kind"], "script");
    assert_eq!(
        replay["data"]["report"]["omitted"][0]["reason_code"],
        "unsupported_kind"
    );
    assert!(!replay_out.exists());

    let uncertain = fake_err(
        &home,
        &["--json", "--session", "run", "run", &script],
        None,
        &fake,
        &[envs[0], envs[1], ("FAKE_RUN_MODE", "uncertain")],
        7,
        "CONNECTION_ERROR",
    );
    assert_eq!(uncertain["commit"]["state"], "uncertain");
    assert_eq!(uncertain["error"]["uncertain"], true);
    assert!(uncertain["error"]["fix_hint"]
        .as_str()
        .unwrap()
        .contains("bk sync --reconcile"));
    let pending_history = fake_ok(
        &home,
        &["--json", "--session", "run", "history"],
        None,
        &fake,
        &envs,
    );
    assert_eq!(pending_history["data"]["sequence"], 2);
    assert_eq!(
        pending_history["data"]["pending"].as_array().unwrap().len(),
        1
    );
    let pending = &pending_history["data"]["pending"][0];
    assert_eq!(pending["operation"]["kind"], "script");
    let pending_id = pending["request_id"].as_str().unwrap().to_string();
    assert_eq!(
        fs::read_dir(home.join("scenes/run/intents"))
            .unwrap()
            .count(),
        1
    );
    let log_before_pending = fs::read_to_string(&log).unwrap();
    let blocked = fake_err(
        &home,
        &["--json", "--session", "run", "run", &script],
        None,
        &fake,
        &envs,
        5,
        "REQUEST_PENDING",
    );
    assert!(blocked["error"]["fix_hint"]
        .as_str()
        .unwrap()
        .contains(&pending_id));
    assert_eq!(fs::read_to_string(&log).unwrap(), log_before_pending);
    let blocked_codegen_out = temp.path().join("pending-codegen.js");
    fake_err(
        &home,
        &[
            "--json",
            "--session",
            "run",
            "codegen",
            "main",
            "--out",
            blocked_codegen_out.to_str().unwrap(),
        ],
        None,
        &fake,
        &envs,
        5,
        "REQUEST_PENDING",
    );
    assert!(!blocked_codegen_out.exists());

    let recovered = fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "run",
            "sync",
            "--reconcile",
            &pending_id,
        ],
        None,
        &fake,
        &envs,
    );
    assert_eq!(recovered["data"]["sequence"], 3);
    let final_history = fake_ok(
        &home,
        &["--json", "--session", "run", "history"],
        None,
        &fake,
        &envs,
    );
    assert_eq!(
        final_history["data"]["ancestry"].as_array().unwrap().len(),
        3
    );
    assert_eq!(
        final_history["data"]["ancestry"][2]["operation"]["kind"],
        "sync"
    );
    assert_eq!(final_history["data"]["pending"], serde_json::json!([]));
    assert_eq!(
        fs::read_dir(home.join("scenes/run/intents"))
            .unwrap()
            .count(),
        0
    );
    assert_eq!(fs::read(&script).unwrap(), script_bytes);
}

#[test]
fn real_codegen_and_run_round_trip() {
    let temp = TempDir::new("real-codegen");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let _cleanup = Cleanup::new(&home, &["cg-source", "cg-target", "cg-default"]);
    real_session(
        &home,
        "cg-source",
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
    real_session(
        &home,
        "cg-source",
        &[
            "geometry",
            "rounded_box",
            "box",
            r#"{"size":[0.2,0.2,0.2]}"#,
        ],
    );
    real_session(&home, "cg-source", &["branch", "feature"]);
    let source_history_before = real_session(&home, "cg-source", &["history"]);
    let generated_path = temp.path().join("generated.js");
    let generated = real_session(
        &home,
        "cg-source",
        &[
            "codegen",
            "feature",
            "--out",
            generated_path.to_str().unwrap(),
        ],
    );
    assert_eq!(generated["commit"]["state"], "none");
    assert_eq!(generated["data"]["written"], true);
    assert_eq!(generated["data"]["branch"], "feature");
    assert_eq!(generated["data"]["report"]["branch"], "feature");
    assert_eq!(generated["data"]["report"]["tip_branch"], "main");
    assert_eq!(generated["data"]["report"]["status"], "complete");
    assert_eq!(generated["data"]["report"]["complete"], true);
    assert_eq!(
        generated["data"]["report"]["emitted"][0]["kind"],
        "geometry"
    );
    assert!(generated_path.is_file());
    let generated_bytes = fs::read(&generated_path).unwrap();
    let source_history_after = real_session(&home, "cg-source", &["history"]);
    assert_eq!(source_history_after, source_history_before);
    real_session_err(
        &home,
        "cg-source",
        &[
            "codegen",
            "feature",
            "--out",
            generated_path.to_str().unwrap(),
        ],
        2,
        "OUTPUT_EXISTS",
    );

    real_session(
        &home,
        "cg-target",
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
    let first = real_session(
        &home,
        "cg-target",
        &[
            "run",
            generated_path.to_str().unwrap(),
            "--set",
            "box_size=[0.3,0.3,0.3]",
        ],
    );
    assert_eq!(first["data"]["sequence"], 2);
    assert_eq!(first["data"]["result"]["generated"], true);
    assert_eq!(first["data"]["result"]["steps"], 1);
    approx(&first["data"]["dimensions"], &[0.3, 0.3, 0.3]);
    let target_history = real_session(&home, "cg-target", &["history"]);
    assert_eq!(target_history["data"]["empty_start"], true);
    assert_eq!(
        target_history["data"]["ancestry"][1]["operation"]["kind"],
        "script"
    );
    assert_eq!(
        target_history["data"]["ancestry"][1]["operation"]["params"]["overrides"]["box_size"],
        serde_json::json!([0.3, 0.3, 0.3])
    );
    assert_eq!(target_history["data"]["ancestry"][1]["recorded"], false);
    let target_inspect = real_session(&home, "cg-target", &["inspect"]);
    let target_parts = target_inspect["data"]["parts"].as_array().unwrap();
    assert_eq!(target_parts.len(), 2);
    assert!(target_parts
        .iter()
        .any(|part| part["id"] == "baku-kit/geometry/v1/object/box"));
    approx(&target_inspect["data"]["dimensions"], &[0.3, 0.3, 0.3]);
    let source_inspect = real_session(&home, "cg-source", &["inspect"]);
    approx(&source_inspect["data"]["dimensions"], &[0.2, 0.2, 0.2]);

    real_session(
        &home,
        "cg-default",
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
    let default_run = real_session(
        &home,
        "cg-default",
        &["run", generated_path.to_str().unwrap()],
    );
    assert_eq!(default_run["data"]["sequence"], 2);
    approx(&default_run["data"]["dimensions"], &[0.2, 0.2, 0.2]);
    let source_history_final = real_session(&home, "cg-source", &["history"]);
    assert_eq!(source_history_final, source_history_before);
    let after_run_out = temp.path().join("after-run.js");
    let replay = real_session(
        &home,
        "cg-target",
        &["codegen", "main", "--out", after_run_out.to_str().unwrap()],
    );
    assert_eq!(replay["data"]["written"], false);
    assert_eq!(replay["data"]["out"], Value::Null);
    assert_eq!(replay["data"]["report"]["status"], "nothing");
    assert_eq!(replay["data"]["report"]["omitted"][0]["kind"], "script");
    assert_eq!(
        replay["data"]["report"]["omitted"][0]["reason_code"],
        "unsupported_kind"
    );
    assert!(!after_run_out.exists());
    assert_eq!(fs::read(&generated_path).unwrap(), generated_bytes);
}

#[test]
fn picking_preview_accepts_decimal_and_negative_targets_for_pick() {
    let temp = TempDir::new("picking-decimal");
    let home = temp.path();
    let session = "picking-decimal";
    let _cleanup = Cleanup::new(home, &[session]);
    real_session(home, session, &["session", "reset"]);
    real_session(
        home,
        session,
        &[
            "geometry",
            "rounded_box",
            "box",
            r#"{"size":[0.2,0.2,0.2]}"#,
        ],
    );
    let before = real_session(home, session, &["history"]);
    for target in [
        "0.0000001",
        "-0.0000001",
        "0.00001",
        "4.999999999999999e-10",
        "-4.999999999999999e-10",
    ] {
        let preview_options = format!(
            r#"{{"view":"front","target":[{target},0,0],"ortho_scale":1,"passes":[],"resolution":128}}"#
        );
        let preview = real_session(home, session, &["picking", "preview", &preview_options]);
        let state = &preview["data"]["state"];
        assert_eq!(
            state["schema"], "bk-picking-state/2",
            "target {target}: {preview}"
        );
        assert_eq!(state["preview_kind"], "geometry", "target {target}");
        assert_eq!(state["pickable"], true, "target {target}");
        let pick_options = serde_json::to_string(&serde_json::json!({
            "state": state,
            "point": [64.5, 64.5]
        }))
        .unwrap();
        let picked = real_session(home, session, &["picking", "pick", &pick_options]);
        assert_eq!(picked["data"]["ok"], true, "target {target}: {picked}");
        assert_eq!(picked["data"]["hit"], true, "target {target}: {picked}");
        assert_eq!(
            picked["data"]["part"]["id"], "baku-kit/geometry/v1/object/box",
            "target {target}: {picked}"
        );
        assert_eq!(
            picked["data"]["state_token"], state["token"],
            "target {target}"
        );
    }
    let after = real_session(home, session, &["history"]);
    assert_eq!(after["data"]["sequence"], before["data"]["sequence"]);
    assert_eq!(after["data"]["head"], before["data"]["head"]);
}

fn test_picking_hash(text: &str) -> String {
    let mut h1: u32 = 0x9e37_79b9;
    let mut h2: u32 = 0x85eb_ca6b;
    for code in text.encode_utf16() {
        h1 = (h1 ^ u32::from(code)).wrapping_mul(0x0100_0193);
        h2 = (h2 ^ u32::from(code)).wrapping_mul(0x27d4_eb2d);
        h2 = h2.rotate_left(13);
    }
    h1 = (h1 ^ (h1 >> 16)).wrapping_mul(0x85eb_ca6b);
    h2 = (h2 ^ (h2 >> 13)).wrapping_mul(0xc2b2_ae35);
    format!("{h1:08x}{h2:08x}")
}

fn test_picking_state_with_section(
    view: &str,
    projection: &str,
    geometry: &str,
    preview_kind: &str,
    pickable: bool,
    section: Value,
) -> Value {
    let frame = 1;
    let subframe = 0;
    let resolution = 256;
    let camera = serde_json::json!({
        "view": view,
        "target": [0, 0, 0],
        "mode": "orthographic",
        "camera_type": "ORTHO",
        "location": [0, -10, 0],
        "rotation_euler": [1.5707963705062866, 0, 0],
        "ortho_scale": 1.0,
        "lens_mm": null,
        "distance": 10.0,
        "sensor_width_mm": 36.0,
        "shift_x": 0.0,
        "shift_y": 0.0,
        "clip_start": 0.01,
        "clip_end": 2000.0,
        "resolution": resolution,
        "resolution_x": resolution,
        "resolution_y": resolution,
        "frame_m": 1.0,
        "pixels_per_meter": 256.0,
        "focus": null
    });
    let camera_canon = serde_json::to_string(&serde_json::json!([
        view,
        "orthographic",
        "ORTHO",
        "[0,0,0]",
        "[0,-10,0]",
        "[1.570796371,0,0]",
        "1",
        null,
        "10",
        "36",
        "0",
        "0",
        "0.01",
        "2000",
        256,
        256,
        256,
        "1",
        "256",
        "null"
    ]))
    .unwrap();
    let section_payload = if preview_kind == "geometry" {
        "geometry".to_string()
    } else {
        serde_json::to_string(&serde_json::json!([
            "section", "[0,0,1]", "[0,0,1]", "negative"
        ]))
        .unwrap()
    };
    let section_token = test_picking_hash(&section_payload);
    let camera_token = test_picking_hash(
        &serde_json::to_string(&serde_json::json!([
            "1",
            "0",
            "256",
            projection,
            section_token,
            test_picking_hash(&camera_canon)
        ]))
        .unwrap(),
    );
    let geometry_canon =
        serde_json::to_string(&serde_json::json!(["1", "null", 1, 12, ["Seat"]])).unwrap();
    let token = test_picking_hash(
        &serde_json::to_string(&serde_json::json!([
            "bk-picking-state/2",
            camera_token,
            geometry,
            test_picking_hash(&geometry_canon)
        ]))
        .unwrap(),
    );
    serde_json::json!({
        "schema": "bk-picking-state/2",
        "preview_kind": preview_kind,
        "pickable": pickable,
        "section": section,
        "section_token": section_token,
        "token": token,
        "frame": frame,
        "subframe": subframe,
        "resolution": resolution,
        "projection_token": projection,
        "geometry_token": geometry,
        "camera_token": camera_token,
        "camera": camera,
        "geometry": {
            "unit_scale_length": 1,
            "focus": null,
            "parts": 1,
            "triangles": 12,
            "visible_objects": ["Seat"]
        }
    })
}

fn test_picking_state(view: &str, projection: &str, geometry: &str) -> Value {
    test_picking_state_with_section(view, projection, geometry, "geometry", true, Value::Null)
}

fn test_picking_section_state(view: &str, projection: &str, geometry: &str) -> Value {
    test_picking_state_with_section(
        view,
        projection,
        geometry,
        "section",
        false,
        serde_json::json!({
            "plane": {"origin": [0, 0, 1], "normal": [0, 0, 1]},
            "keep": "negative"
        }),
    )
}

#[cfg(unix)]
#[test]
fn picking_cli_tracks_latest_preview_state_and_guards_outputs() {
    let temp = TempDir::new("picking-fake");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let state_a = test_picking_state("front", "1111111111111111", "2222222222222222");
    let state_b = test_picking_state("right", "3333333333333333", "2222222222222222");
    let state_a_path = temp.path().join("state-a.json");
    let state_b_path = temp.path().join("state-b.json");
    fs::write(&state_a_path, serde_json::to_vec(&state_a).unwrap()).unwrap();
    fs::write(&state_b_path, serde_json::to_vec(&state_b).unwrap()).unwrap();
    let preview_log = temp.path().join("preview.log");
    let pick_log = temp.path().join("pick.log");
    let preview_fake = fake_ba(
        temp.path(),
        r#"
body=$(cat)
if [ -n "${FAKE_PREVIEW_LOG:-}" ]; then printf '%s\n' "$body" >> "$FAKE_PREVIEW_LOG"; fi
state=$(cat "$FAKE_STATE_FILE")
printf '{"result":{"ok":true,"action":"preview","read_only":true,"changed":false,"state":%s}}\n' "$state"
"#,
    );
    let pick_fake = fake_ba(
        temp.path(),
        r#"
cat >/dev/null
if [ -n "${FAKE_PICK_LOG:-}" ]; then printf 'call\n' >> "$FAKE_PICK_LOG"; fi
if [ -n "${FAKE_PICK_ERROR:-}" ]; then
  printf '{"result":{"ok":false,"action":"pick","read_only":true,"changed":false,"error":{"code":"%s","message":"injected pick error","hint":"Fix selection","details":{"reason":"test-detail"}}}}\n' "$FAKE_PICK_ERROR"
  exit 0
fi
printf '%s\n' '{"result":{"ok":true,"action":"pick","read_only":true,"changed":false,"hit":true,"part":{"id":"seat"},"state_token":"aaaaaaaaaaaaaaaa"}}'
"#,
    );
    let state_a_file = state_a_path.to_str().unwrap();
    let state_b_file = state_b_path.to_str().unwrap();
    let preview_log_str = preview_log.to_str().unwrap();
    let pick_log_str = pick_log.to_str().unwrap();
    let preview_envs = [
        ("FAKE_STATE_FILE", state_a_file),
        ("FAKE_PREVIEW_LOG", preview_log_str),
    ];
    let first = fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "pick",
            "picking",
            "preview",
            r#"{"view":"front","target":[0,0,0],"ortho_scale":1,"resolution":256,"passes":[]}"#,
        ],
        None,
        &preview_fake,
        &preview_envs,
    );
    assert_eq!(first["data"]["state"]["token"], state_a["token"]);
    assert_eq!(first["data"]["sequence"], 0);
    let state_file = home.join("scenes/pick/picking_state.json");
    let stored: Value = serde_json::from_slice(&fs::read(&state_file).unwrap()).unwrap();
    assert_eq!(stored["schema"], "bk.history.picking_state/1");
    assert_eq!(stored["session"], "pick");
    assert_eq!(stored["state"], state_a);
    let history = fake_ok(
        &home,
        &["--json", "--session", "pick", "history"],
        None,
        &preview_fake,
        &preview_envs,
    );
    assert_eq!(history["data"]["sequence"], 0);
    assert_eq!(history["data"]["head"], Value::Null);

    let pick_a = serde_json::to_string(&serde_json::json!({
        "state": state_a,
        "point": [10.0, 10.0]
    }))
    .unwrap();
    let pick_a_envs = [("FAKE_PICK_LOG", pick_log_str)];
    let picked = fake_ok(
        &home,
        &["--json", "--session", "pick", "picking", "pick", &pick_a],
        None,
        &pick_fake,
        &pick_a_envs,
    );
    assert_eq!(picked["data"]["ok"], true);
    assert_eq!(picked["data"]["hit"], true);
    assert_eq!(fs::read_to_string(&pick_log).unwrap().lines().count(), 1);

    let preview_envs_b = [
        ("FAKE_STATE_FILE", state_b_file),
        ("FAKE_PREVIEW_LOG", preview_log_str),
    ];
    fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "pick",
            "picking",
            "preview",
            r#"{"view":"right","target":[0,0,0],"ortho_scale":1,"resolution":256,"passes":[]}"#,
        ],
        None,
        &preview_fake,
        &preview_envs_b,
    );
    let stored: Value = serde_json::from_slice(&fs::read(&state_file).unwrap()).unwrap();
    assert_eq!(stored["state"], state_b);
    let stale = fake_err(
        &home,
        &["--json", "--session", "pick", "picking", "pick", &pick_a],
        None,
        &pick_fake,
        &pick_a_envs,
        5,
        "STALE_PICK",
    );
    assert_eq!(
        stale["error"]["details"]["changed"],
        serde_json::json!(["projection"])
    );
    assert_eq!(
        fs::read_to_string(&pick_log).unwrap().lines().count(),
        1,
        "stale state must be rejected before calling the script"
    );
    let pick_b = serde_json::to_string(&serde_json::json!({
        "state": state_b,
        "point": [10.0, 10.0]
    }))
    .unwrap();
    fake_ok(
        &home,
        &["--json", "--session", "pick", "picking", "pick", &pick_b],
        None,
        &pick_fake,
        &pick_a_envs,
    );
    assert_eq!(fs::read_to_string(&pick_log).unwrap().lines().count(), 2);

    let inexact_options = serde_json::to_string(&serde_json::json!({
        "state": state_b,
        "point": [10.0, 10.0]
    }))
    .unwrap();
    let pick_error_envs = [
        ("FAKE_PICK_LOG", pick_log_str),
        ("FAKE_PICK_ERROR", "INEXACT_REGION_SELECTION"),
    ];
    let inexact = fake_err(
        &home,
        &[
            "--json",
            "--session",
            "pick",
            "picking",
            "selection",
            &inexact_options,
        ],
        None,
        &pick_fake,
        &pick_error_envs,
        2,
        "INEXACT_REGION_SELECTION",
    );
    assert_eq!(inexact["error"]["details"]["reason"], "test-detail");
    assert_eq!(fs::read_to_string(&pick_log).unwrap().lines().count(), 3);

    let other_session = fake_err(
        &home,
        &["--json", "--session", "pick2", "picking", "pick", &pick_b],
        None,
        &pick_fake,
        &pick_a_envs,
        5,
        "STALE_PICK",
    );
    assert_eq!(
        other_session["error"]["details"]["changed"],
        serde_json::json!(["preview"])
    );
    assert_eq!(
        fs::read_to_string(&pick_log).unwrap().lines().count(),
        3,
        "another session must not reuse a preview state"
    );

    let state_section = test_picking_section_state("front", "4444444444444444", "2222222222222222");
    let state_section_path = temp.path().join("state-section.json");
    fs::write(
        &state_section_path,
        serde_json::to_vec(&state_section).unwrap(),
    )
    .unwrap();
    let section_envs = [
        ("FAKE_STATE_FILE", state_section_path.to_str().unwrap()),
        ("FAKE_PREVIEW_LOG", preview_log_str),
    ];
    fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "pick",
            "picking",
            "preview",
            r#"{"view":"front","target":[0,0,0],"ortho_scale":1,"resolution":256,"passes":["section"],"section":{"axis":"z","value":1}}"#,
        ],
        None,
        &preview_fake,
        &section_envs,
    );
    let stored: Value = serde_json::from_slice(&fs::read(&state_file).unwrap()).unwrap();
    assert_eq!(stored["state"], state_section);
    let pick_section_options = serde_json::to_string(&serde_json::json!({
        "state": state_section,
        "point": [10.0, 10.0]
    }))
    .unwrap();
    let section_pick_envs = [
        ("FAKE_PICK_LOG", pick_log_str),
        ("FAKE_PICK_ERROR", "SECTION_PICK_UNSUPPORTED"),
    ];
    let section_pick = fake_err(
        &home,
        &[
            "--json",
            "--session",
            "pick",
            "picking",
            "pick",
            &pick_section_options,
        ],
        None,
        &pick_fake,
        &section_pick_envs,
        2,
        "SECTION_PICK_UNSUPPORTED",
    );
    assert_eq!(section_pick["error"]["details"]["reason"], "test-detail");
    assert_eq!(fs::read_to_string(&pick_log).unwrap().lines().count(), 4);

    let mut malformed = state_b.clone();
    malformed["token"] = Value::String("0".repeat(16));
    let malformed_options =
        serde_json::to_string(&serde_json::json!({"state": malformed, "point": [10.0, 10.0]}))
            .unwrap();
    fake_err(
        &home,
        &[
            "--json",
            "--session",
            "pick",
            "picking",
            "pick",
            &malformed_options,
        ],
        None,
        &pick_fake,
        &pick_a_envs,
        2,
        "INVALID_STATE",
    );
    assert_eq!(fs::read_to_string(&pick_log).unwrap().lines().count(), 4);

    fake_err(
        &home,
        &[
            "--json",
            "--session",
            "pick",
            "picking",
            "preview",
            r#"{"action":"pick","view":"front","target":[0,0,0],"ortho_scale":1,"passes":[]}"#,
        ],
        None,
        &preview_fake,
        &preview_envs_b,
        2,
        "INVALID_ARGUMENT",
    );

    let reserved = home.join("scenes/pick/out");
    let reserved_options = serde_json::json!({
        "view": "front",
        "target": [0, 0, 0],
        "ortho_scale": 1,
        "resolution": 64,
        "passes": ["id"],
        "out_dir": reserved,
    })
    .to_string();
    fake_err(
        &home,
        &[
            "--json",
            "--session",
            "pick",
            "picking",
            "preview",
            &reserved_options,
        ],
        None,
        &preview_fake,
        &preview_envs_b,
        2,
        "RESERVED_PATH",
    );

    let source_blend = temp.path().join("source.blend");
    fs::write(&source_blend, b"source-blend").unwrap();
    let source_options = serde_json::json!({
        "view": "front",
        "target": [0, 0, 0],
        "ortho_scale": 1,
        "resolution": 64,
        "passes": ["id"],
        "out_dir": source_blend,
    })
    .to_string();
    fake_err(
        &home,
        &[
            "--json",
            "--session",
            "pick",
            "picking",
            "preview",
            &source_options,
        ],
        None,
        &preview_fake,
        &preview_envs_b,
        2,
        "INVALID_PATH",
    );
    assert_eq!(fs::read(&source_blend).unwrap(), b"source-blend");

    let out_dir = temp.path().join("out");
    fs::create_dir_all(&out_dir).unwrap();
    let source_png = temp.path().join("source.png");
    fs::write(&source_png, b"source-png").unwrap();
    let symlink_path = out_dir.join("shot-id.png");
    std::os::unix::fs::symlink(&source_png, &symlink_path).unwrap();
    let symlink_options = serde_json::json!({
        "view": "front",
        "target": [0, 0, 0],
        "ortho_scale": 1,
        "resolution": 64,
        "passes": ["id"],
        "out_dir": out_dir,
        "prefix": "shot",
    })
    .to_string();
    fake_err(
        &home,
        &[
            "--json",
            "--session",
            "pick",
            "picking",
            "preview",
            &symlink_options,
        ],
        None,
        &preview_fake,
        &preview_envs_b,
        2,
        "INVALID_PATH",
    );
    assert_eq!(fs::read(&source_png).unwrap(), b"source-png");

    fs::remove_file(&symlink_path).unwrap();
    fs::write(&symlink_path, symlink_options.as_bytes()).unwrap();
    let options_arg = format!("@{}", symlink_path.to_str().unwrap());
    fake_err(
        &home,
        &[
            "--json",
            "--session",
            "pick",
            "picking",
            "preview",
            &options_arg,
        ],
        None,
        &preview_fake,
        &preview_envs_b,
        2,
        "INVALID_PATH",
    );
    assert_eq!(fs::read_to_string(&symlink_path).unwrap(), symlink_options);

    let good_dir = temp.path().join("good-out");
    let good_options = serde_json::json!({
        "view": "front",
        "target": [0, 0, 0],
        "ortho_scale": 1,
        "resolution": 64,
        "passes": ["id"],
        "out_dir": good_dir,
        "prefix": "shot",
    })
    .to_string();
    fake_ok(
        &home,
        &[
            "--json",
            "--session",
            "pick",
            "picking",
            "preview",
            &good_options,
        ],
        None,
        &preview_fake,
        &preview_envs_b,
    );
    let canonical_good = fs::canonicalize(&good_dir).unwrap();
    let body = fs::read_to_string(&preview_log).unwrap();
    assert!(body.contains(&format!(r#""out_dir":"{}""#, canonical_good.display())));
}
