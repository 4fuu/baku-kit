use serde_json::{json, Value};
use std::env;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use self::adapter::BaAdapter;
use self::protocol::{BkError, EXIT_ERROR, EXIT_NOT_FOUND};

pub mod adapter;
pub mod commands;
pub mod protocol;

pub const DEFAULT_SESSION: &str = "default";
pub const EXPECTED_BA_VERSION: &str = "0.7.5";
const MAX_STDIN_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Config {
    pub home: PathBuf,
    pub runtime_dir: PathBuf,
    pub scenes_dir: PathBuf,
    pub locks_dir: PathBuf,
    pub session_file: PathBuf,
    pub session_override: Option<String>,
    pub force_no_start: bool,
}

#[derive(Debug, Clone)]
pub struct SessionChoice {
    pub name: String,
    pub source: &'static str,
}

#[derive(Debug, Clone)]
pub struct BaLocation {
    pub path: Option<PathBuf>,
    pub requested: Option<String>,
    pub source: &'static str,
}

pub fn absolute_path(path: &Path) -> Result<PathBuf, BkError> {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()
            .map_err(|err| {
                BkError::new(
                    "IO_ERROR",
                    format!("Could not read current directory: {err}"),
                    EXIT_ERROR,
                )
            })?
            .join(path)
    };
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    if out.as_os_str().is_empty() {
        out.push("/");
    }
    Ok(out)
}

fn home_dir() -> Result<PathBuf, BkError> {
    if let Some(home) = env::var_os("BK_HOME").filter(|value| !value.is_empty()) {
        return absolute_path(Path::new(&home));
    }
    if let Some(home) = env::var_os("HOME").filter(|value| !value.is_empty()) {
        return absolute_path(&Path::new(&home).join(".baku-kit"));
    }
    let cwd = env::current_dir().map_err(|err| {
        BkError::new(
            "IO_ERROR",
            format!("Could not resolve BK_HOME: {err}"),
            EXIT_ERROR,
        )
    })?;
    Ok(cwd.join(".baku-kit"))
}

impl Config {
    pub fn from_globals(
        session_override: Option<String>,
        force_no_start: bool,
    ) -> Result<Self, BkError> {
        let home = home_dir()?;
        let runtime_dir = home.join("runtime");
        let scenes_dir = home.join("scenes");
        let locks_dir = home.join("locks");
        let session_file = home.join("session");
        if let Some(name) = &session_override {
            validate_session_name(name)?;
        }
        Ok(Self {
            home,
            runtime_dir,
            scenes_dir,
            locks_dir,
            session_file,
            session_override,
            force_no_start,
        })
    }

    pub fn adapter(&self) -> Result<BaAdapter, BkError> {
        let location = locate_ba();
        match location.path {
            Some(path) => Ok(BaAdapter::new(path, self.runtime_dir.clone())),
            None => {
                let requested = location.requested.unwrap_or_else(|| "ba".to_string());
                let mut err = BkError::new(
                    "BA_NOT_FOUND",
                    format!(
                        "Baku executable not found ({requested}; source: {}).",
                        location.source
                    ),
                    EXIT_NOT_FOUND,
                );
                err.fix_hint = Some(
                    "Install Baku v0.7.5 or set BK_BA to the absolute path of its ba executable."
                        .to_string(),
                );
                err.details = Some(json!({
                    "requested": requested,
                    "source": location.source,
                    "home": self.home,
                    "runtime_dir": self.runtime_dir,
                }));
                Err(err)
            }
        }
    }
}

pub fn find_in_path(name: &str) -> Option<PathBuf> {
    if name.contains('/') || name.contains('\\') {
        let path = Path::new(name);
        return if path.is_file() {
            absolute_path(path).ok()
        } else {
            None
        };
    }
    let paths = env::var_os("PATH")?;
    for dir in env::split_paths(&paths) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return absolute_path(&candidate).ok();
        }
    }
    None
}

pub fn locate_ba() -> BaLocation {
    if let Some(raw) = env::var_os("BK_BA").filter(|value| !value.is_empty()) {
        let requested = raw.to_string_lossy().into_owned();
        let path = if requested.contains('/') || requested.contains('\\') {
            let path = Path::new(&raw);
            if path.is_file() {
                absolute_path(path).ok()
            } else {
                None
            }
        } else {
            find_in_path(&requested)
        };
        return BaLocation {
            path,
            requested: Some(requested),
            source: "BK_BA",
        };
    }
    let path = find_in_path("ba");
    BaLocation {
        path,
        requested: None,
        source: if env::var_os("BK_BA").is_some() {
            "BK_BA"
        } else {
            "PATH"
        },
    }
}

pub fn validate_session_name(name: &str) -> Result<(), BkError> {
    let valid = !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'));
    if valid {
        return Ok(());
    }
    let mut err = BkError::usage("INVALID_SESSION", format!("Invalid session name '{name}'."));
    err.fix_hint = Some(
        "Use 1-64 ASCII letters, digits, '.', '_' or '-', starting with a letter or digit."
            .to_string(),
    );
    err.details = Some(json!({ "session": name }));
    Err(err)
}

pub fn read_persisted_session(config: &Config) -> Result<Option<String>, BkError> {
    let text = match fs::read_to_string(&config.session_file) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            let mut error = BkError::new(
                "IO_ERROR",
                format!(
                    "Could not read session selection {}: {err}",
                    config.session_file.display()
                ),
                EXIT_ERROR,
            );
            error.fix_hint = Some(format!(
                "Run `bk session use NAME` to replace {}.",
                config.session_file.display()
            ));
            return Err(error);
        }
    };
    let name = text.trim();
    if name.is_empty() {
        return Ok(None);
    }
    validate_session_name(name).map_err(|mut err| {
        err.fix_hint = Some(format!(
            "The selection in {} is invalid. Run `bk session use NAME` to replace it.",
            config.session_file.display()
        ));
        err
    })?;
    Ok(Some(name.to_string()))
}

pub fn resolve_session(config: &Config) -> Result<SessionChoice, BkError> {
    if let Some(name) = &config.session_override {
        validate_session_name(name)?;
        return Ok(SessionChoice {
            name: name.clone(),
            source: "flag",
        });
    }
    if let Some(name) = read_persisted_session(config)? {
        return Ok(SessionChoice {
            name,
            source: "persisted",
        });
    }
    Ok(SessionChoice {
        name: DEFAULT_SESSION.to_string(),
        source: "default",
    })
}

pub fn write_persisted_session(config: &Config, name: &str) -> Result<PathBuf, BkError> {
    validate_session_name(name)?;
    fs::create_dir_all(&config.home).map_err(|err| {
        BkError::new(
            "IO_ERROR",
            format!("Could not create BK_HOME {}: {err}", config.home.display()),
            EXIT_ERROR,
        )
    })?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temp_path = config
        .home
        .join(format!(".session.tmp-{}-{nanos}", std::process::id()));
    {
        let mut file = File::create(&temp_path).map_err(|err| {
            BkError::new(
                "IO_ERROR",
                format!("Could not write {}: {err}", temp_path.display()),
                EXIT_ERROR,
            )
        })?;
        writeln!(file, "{name}").map_err(|err| {
            BkError::new(
                "IO_ERROR",
                format!("Could not write {}: {err}", temp_path.display()),
                EXIT_ERROR,
            )
        })?;
        file.flush().map_err(|err| {
            BkError::new(
                "IO_ERROR",
                format!("Could not flush {}: {err}", temp_path.display()),
                EXIT_ERROR,
            )
        })?;
    }
    if let Err(err) = fs::rename(&temp_path, &config.session_file) {
        let _ = fs::remove_file(&temp_path);
        return Err(BkError::new(
            "IO_ERROR",
            format!(
                "Could not replace session selection {}: {err}",
                config.session_file.display()
            ),
            EXIT_ERROR,
        ));
    }
    Ok(config.session_file.clone())
}

pub struct WriterLock {
    file: File,
    #[allow(dead_code)]
    path: PathBuf,
}

impl Drop for WriterLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

fn lock_timeout_from_env() -> Option<u64> {
    env::var("BK_LOCK_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
}

pub fn acquire_writer_lock(
    config: &Config,
    session: &str,
    timeout_override_ms: Option<u64>,
) -> Result<WriterLock, BkError> {
    validate_session_name(session)?;
    fs::create_dir_all(&config.locks_dir).map_err(|err| {
        BkError::new(
            "IO_ERROR",
            format!(
                "Could not create lock directory {}: {err}",
                config.locks_dir.display()
            ),
            EXIT_ERROR,
        )
    })?;
    let path = config.locks_dir.join(format!("{session}.lock"));
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|err| {
            BkError::new(
                "IO_ERROR",
                format!("Could not open writer lock {}: {err}", path.display()),
                EXIT_ERROR,
            )
        })?;
    let timeout_ms = timeout_override_ms
        .or_else(lock_timeout_from_env)
        .unwrap_or(5_000);
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(WriterLock { file, path }),
            Err(TryLockError::WouldBlock) => {
                if started.elapsed() >= Duration::from_millis(timeout_ms) {
                    let mut err = BkError::state(
                        "SESSION_BUSY",
                        format!("Another bk writer holds the lock for session '{session}'."),
                    );
                    err.fix_hint = Some(
                        "Wait for the active write to finish and retry. `bk job status`, `job wait` and `job cancel` do not take the writer lock."
                            .to_string(),
                    );
                    err.details = Some(json!({
                        "session": session,
                        "lock": path,
                        "timeout_ms": timeout_ms,
                    }));
                    return Err(err);
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(TryLockError::Error(err)) => {
                return Err(BkError::new(
                    "LOCK_ERROR",
                    format!("Could not lock {}: {err}", path.display()),
                    EXIT_ERROR,
                ));
            }
        }
    }
}

pub fn read_stdin_bounded(limit: usize, what: &str) -> Result<String, BkError> {
    let mut bytes = Vec::new();
    let mut handle = std::io::stdin().lock().take((limit + 1) as u64);
    handle.read_to_end(&mut bytes).map_err(|err| {
        BkError::new(
            "IO_ERROR",
            format!("Could not read {what} from stdin: {err}"),
            EXIT_ERROR,
        )
    })?;
    if bytes.len() > limit {
        let mut err = BkError::usage(
            "INPUT_TOO_LARGE",
            format!("{what} from stdin exceeds {limit} bytes."),
        );
        err.fix_hint =
            Some("Send a smaller JSON object or a script file path instead.".to_string());
        return Err(err);
    }
    String::from_utf8(bytes).map_err(|err| {
        BkError::usage(
            "INVALID_INPUT",
            format!("{what} from stdin is not valid UTF-8: {err}"),
        )
    })
}

pub struct ParsedJson {
    pub value: Value,
    pub from_stdin: bool,
}

pub fn parse_json_arg(spec: &str, what: &str, stdin_allowed: bool) -> Result<ParsedJson, BkError> {
    let (text, from_stdin) = if spec == "-" {
        if !stdin_allowed {
            let mut err = BkError::usage(
                "STDIN_CONFLICT",
                format!("{what} cannot read from stdin because stdin is already in use."),
            );
            err.fix_hint =
                Some("Pass the JSON inline or as @FILE instead of reading both from stdin.".into());
            return Err(err);
        }
        (read_stdin_bounded(MAX_STDIN_BYTES, what)?, true)
    } else if let Some(path) = spec.strip_prefix('@') {
        if path.is_empty() {
            return Err(BkError::usage(
                "INVALID_ARGUMENT",
                format!("{what} @FILE requires a file path after '@'."),
            ));
        }
        let bytes = fs::read(path).map_err(|err| {
            let mut error = BkError::usage(
                "JSON_FILE_ERROR",
                format!("Could not read {what} from {path}: {err}"),
            );
            error.fix_hint = Some("Check that the JSON file exists and is readable.".to_string());
            error
        })?;
        if bytes.len() > MAX_STDIN_BYTES {
            return Err(BkError::usage(
                "INPUT_TOO_LARGE",
                format!("{what} in {path} exceeds {MAX_STDIN_BYTES} bytes."),
            ));
        }
        let text = String::from_utf8(bytes).map_err(|err| {
            BkError::usage(
                "INVALID_INPUT",
                format!("{what} in {path} is not valid UTF-8: {err}"),
            )
        })?;
        (text, false)
    } else {
        (spec.to_string(), false)
    };
    let value: Value = serde_json::from_str(&text).map_err(|err| {
        let mut error = BkError::usage("INVALID_JSON", format!("{what} is not valid JSON: {err}"));
        error.fix_hint =
            Some("Pass a JSON object, @FILE, or '-' to read JSON from stdin.".to_string());
        error
    })?;
    Ok(ParsedJson { value, from_stdin })
}

pub fn parse_json_object_arg(
    spec: &str,
    what: &str,
    stdin_allowed: bool,
) -> Result<ParsedJson, BkError> {
    let parsed = parse_json_arg(spec, what, stdin_allowed)?;
    if !parsed.value.is_object() {
        let mut err = BkError::usage("INVALID_JSON", format!("{what} must be a JSON object."));
        err.fix_hint = Some(format!(
            "Pass {what} as an object such as {{\"name\":\"value\"}}."
        ));
        return Err(err);
    }
    Ok(parsed)
}

pub fn object_from_value(
    value: Value,
    what: &str,
) -> Result<serde_json::Map<String, Value>, BkError> {
    match value {
        Value::Object(map) => Ok(map),
        _ => Err(BkError::usage(
            "INVALID_JSON",
            format!("{what} must be a JSON object."),
        )),
    }
}
