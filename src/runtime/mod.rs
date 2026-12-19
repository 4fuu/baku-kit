use serde_json::{Map, Value};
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
const MAX_JSON_BYTES: usize = 4 * 1024 * 1024;

pub fn insert_some<T: Into<Value>>(map: &mut Map<String, Value>, key: &str, value: Option<T>) {
    if let Some(value) = value {
        map.insert(key.into(), value.into());
    }
}

pub fn io_error(message: impl Into<String>) -> BkError {
    BkError::new("IO_ERROR", message, EXIT_ERROR)
}

#[derive(Debug, Clone)]
pub struct Config {
    pub home: PathBuf,
    pub runtime_dir: PathBuf,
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

fn raw_absolute(path: &Path) -> Result<PathBuf, BkError> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        let cwd = env::current_dir()
            .map_err(|err| io_error(format!("Could not read current directory: {err}")))?;
        Ok(cwd.join(path))
    }
}

pub fn resolve_existing_path(path: &Path) -> Result<PathBuf, BkError> {
    let abs = raw_absolute(path)?;
    fs::canonicalize(&abs).map_err(|err| {
        let mut error = BkError::new(
            "NOT_FOUND",
            format!("Path not found: {} ({err})", path.display()),
            EXIT_NOT_FOUND,
        );
        error.fix_hint = Some("Check the path and retry.".to_string());
        error
    })
}

fn normalized_absolute(path: &Path) -> Result<PathBuf, BkError> {
    let abs = raw_absolute(path)?;
    let mut resolved = PathBuf::new();
    for component in abs.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => resolved.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(part) => {
                let candidate = resolved.join(part);
                if candidate.try_exists().map_err(|err| {
                    io_error(format!("Could not inspect {}: {err}", candidate.display()))
                })? {
                    resolved = fs::canonicalize(&candidate).map_err(|err| {
                        io_error(format!("Could not resolve {}: {err}", candidate.display()))
                    })?;
                } else {
                    resolved = candidate;
                }
            }
        }
    }
    Ok(resolved)
}

fn internal_state_roots(config: &Config) -> Result<Vec<PathBuf>, BkError> {
    [
        config.home.join("scenes"),
        config.runtime_dir.clone(),
        config.locks_dir.clone(),
        config.session_file.clone(),
    ]
    .iter()
    .map(|path| normalized_absolute(path))
    .collect()
}

fn path_in_internal_state(config: &Config, resolved: &Path) -> Result<bool, BkError> {
    Ok(internal_state_roots(config)?
        .iter()
        .any(|root| resolved == *root || resolved.starts_with(root)))
}

pub fn is_internal_state_path(config: &Config, path: &Path) -> Result<bool, BkError> {
    path_in_internal_state(config, &normalized_absolute(path)?)
}

pub fn resolve_output_path(config: &Config, path: &Path) -> Result<PathBuf, BkError> {
    let resolved = normalized_absolute(path)?;
    if path_in_internal_state(config, &resolved)? {
        return Err(BkError::usage(
            "RESERVED_PATH",
            "Choose an output outside the Baku Kit scene store and internal state",
        )
        .fix_hint(
            "Use a path outside $BK_HOME/scenes, $BK_HOME/runtime, $BK_HOME/locks and $BK_HOME/session.",
        ));
    }
    Ok(resolved)
}

fn home_dir() -> Result<PathBuf, BkError> {
    if let Some(home) = env::var_os("BK_HOME").filter(|value| !value.is_empty()) {
        return resolve_or_raw(Path::new(&home));
    }
    if let Some(home) = env::var_os("HOME").filter(|value| !value.is_empty()) {
        return resolve_or_raw(&Path::new(&home).join(".baku-kit"));
    }
    let cwd =
        env::current_dir().map_err(|err| io_error(format!("Could not resolve BK_HOME: {err}")))?;
    Ok(cwd.join(".baku-kit"))
}

fn resolve_or_raw(path: &Path) -> Result<PathBuf, BkError> {
    let abs = raw_absolute(path)?;
    if abs.exists() {
        fs::canonicalize(&abs)
            .map_err(|err| io_error(format!("Could not resolve {}: {err}", abs.display())))
    } else {
        Ok(abs)
    }
}

impl Config {
    pub fn from_globals(
        session_override: Option<String>,
        force_no_start: bool,
    ) -> Result<Self, BkError> {
        let home = home_dir()?;
        if let Some(name) = &session_override {
            validate_session_name(name)?;
        }
        Ok(Self {
            runtime_dir: home.join("runtime"),
            locks_dir: home.join("locks"),
            session_file: home.join("session"),
            home,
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
                err.details = Some(serde_json::json!({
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
        return path.is_file().then(|| raw_absolute(path).ok()).flatten();
    }
    let paths = env::var_os("PATH")?;
    for dir in env::split_paths(&paths) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return raw_absolute(&candidate).ok();
        }
    }
    None
}

pub fn locate_ba() -> BaLocation {
    if let Some(raw) = env::var_os("BK_BA").filter(|value| !value.is_empty()) {
        let requested = raw.to_string_lossy().into_owned();
        let path = if requested.contains('/') || requested.contains('\\') {
            let path = Path::new(&raw);
            path.is_file().then(|| raw_absolute(path).ok()).flatten()
        } else {
            find_in_path(&requested)
        };
        return BaLocation {
            path,
            requested: Some(requested),
            source: "BK_BA",
        };
    }
    BaLocation {
        path: find_in_path("ba"),
        requested: None,
        source: "PATH",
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
    Err(
        BkError::usage("INVALID_SESSION", format!("Invalid session name '{name}'.")).fix_hint(
            "Use 1-64 ASCII letters, digits, '.', '_' or '-', starting with a letter or digit.",
        ),
    )
}

pub fn read_persisted_session(config: &Config) -> Result<Option<String>, BkError> {
    let text = match fs::read_to_string(&config.session_file) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(io_error(format!(
                "Could not read session selection {}: {err}",
                config.session_file.display()
            ))
            .fix_hint(format!(
                "Run `bk session use NAME` to replace {}.",
                config.session_file.display()
            )))
        }
    };
    let name = text.trim();
    if name.is_empty() {
        return Ok(None);
    }
    validate_session_name(name).map_err(|err| {
        err.fix_hint(format!(
            "The selection in {} is invalid. Run `bk session use NAME` to replace it.",
            config.session_file.display()
        ))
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
        io_error(format!(
            "Could not create BK_HOME {}: {err}",
            config.home.display()
        ))
    })?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temp = config
        .home
        .join(format!(".session.tmp-{}-{nanos}", std::process::id()));
    {
        let mut file = File::create(&temp)
            .map_err(|err| io_error(format!("Could not write {}: {err}", temp.display())))?;
        writeln!(file, "{name}")
            .map_err(|err| io_error(format!("Could not write {}: {err}", temp.display())))?;
    }
    if let Err(err) = fs::rename(&temp, &config.session_file) {
        let _ = fs::remove_file(&temp);
        return Err(io_error(format!(
            "Could not replace session selection {}: {err}",
            config.session_file.display()
        )));
    }
    Ok(config.session_file.clone())
}

pub struct WriterLock {
    file: File,
}

impl Drop for WriterLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

pub fn acquire_writer_lock(
    config: &Config,
    session: &str,
    timeout_override_ms: Option<u64>,
) -> Result<WriterLock, BkError> {
    validate_session_name(session)?;
    fs::create_dir_all(&config.locks_dir).map_err(|err| {
        io_error(format!(
            "Could not create lock directory {}: {err}",
            config.locks_dir.display()
        ))
    })?;
    let path = config.locks_dir.join(format!("{session}.lock"));
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|err| {
            io_error(format!(
                "Could not open writer lock {}: {err}",
                path.display()
            ))
        })?;
    let timeout_ms = timeout_override_ms
        .or_else(|| {
            env::var("BK_LOCK_TIMEOUT_MS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
        })
        .unwrap_or(5_000);
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(WriterLock { file }),
            Err(TryLockError::WouldBlock) => {
                if started.elapsed() >= Duration::from_millis(timeout_ms) {
                    return Err(BkError::state(
                        "SESSION_BUSY",
                        format!("Another bk writer holds the lock for session '{session}'."),
                    )
                    .fix_hint("Wait for the active write to finish and retry. job status, wait and cancel do not take the writer lock.")
                    .details(serde_json::json!({
                        "session": session,
                        "lock": path,
                        "timeout_ms": timeout_ms,
                    })));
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
    std::io::stdin()
        .lock()
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|err| io_error(format!("Could not read {what} from stdin: {err}")))?;
    if bytes.len() > limit {
        return Err(BkError::usage(
            "INPUT_TOO_LARGE",
            format!("{what} from stdin exceeds {limit} bytes."),
        ));
    }
    String::from_utf8(bytes).map_err(|err| {
        BkError::usage(
            "INVALID_INPUT",
            format!("{what} from stdin is not valid UTF-8: {err}"),
        )
    })
}

pub fn parse_json_object(spec: &str, what: &str, stdin_used: &mut bool) -> Result<Value, BkError> {
    let text = if spec == "-" {
        if *stdin_used {
            return Err(BkError::usage(
                "STDIN_CONFLICT",
                format!("{what} cannot read from stdin because stdin is already in use."),
            )
            .fix_hint("Only one of the script file, --params, or --post may read from stdin."));
        }
        *stdin_used = true;
        read_stdin_bounded(MAX_JSON_BYTES, what)?
    } else if let Some(path) = spec.strip_prefix('@') {
        if path.is_empty() {
            return Err(BkError::usage(
                "INVALID_ARGUMENT",
                format!("{what} @FILE requires a file path."),
            ));
        }
        let bytes = fs::read(path).map_err(|err| {
            BkError::usage(
                "JSON_FILE_ERROR",
                format!("Could not read {what} from {path}: {err}"),
            )
            .fix_hint("Check that the JSON file exists and is readable.")
        })?;
        if bytes.len() > MAX_JSON_BYTES {
            return Err(BkError::usage(
                "INPUT_TOO_LARGE",
                format!("{what} in {path} exceeds {MAX_JSON_BYTES} bytes."),
            ));
        }
        String::from_utf8(bytes).map_err(|err| {
            BkError::usage(
                "INVALID_INPUT",
                format!("{what} in {path} is not valid UTF-8: {err}"),
            )
        })?
    } else {
        spec.to_string()
    };
    let value: Value = serde_json::from_str(&text).map_err(|err| {
        BkError::usage("INVALID_JSON", format!("{what} is not valid JSON: {err}"))
            .fix_hint("Pass a JSON object, @FILE, or '-' to read JSON from stdin.")
    })?;
    if !value.is_object() {
        return Err(BkError::usage(
            "INVALID_JSON",
            format!("{what} must be a JSON object."),
        ));
    }
    Ok(value)
}

pub fn resolve_module_paths(raw: &str) -> Result<Vec<Value>, BkError> {
    let mut entries: Vec<String> = Vec::new();
    let trimmed = raw.trim();
    if trimmed.starts_with('[') {
        let value: Value = serde_json::from_str(trimmed).map_err(|err| {
            BkError::usage(
                "INVALID_ARGUMENT",
                format!("--module-paths is not valid JSON: {err}"),
            )
        })?;
        for entry in value.as_array().ok_or_else(|| {
            BkError::usage("INVALID_ARGUMENT", "--module-paths JSON must be an array")
        })? {
            entries.push(
                entry
                    .as_str()
                    .ok_or_else(|| {
                        BkError::usage("INVALID_ARGUMENT", "--module-paths entries must be strings")
                    })?
                    .to_string(),
            );
        }
    } else if !trimmed.is_empty() {
        entries.extend(env::split_paths(raw).map(|path| path.to_string_lossy().into_owned()));
    }
    let mut resolved = Vec::new();
    for entry in entries {
        if entry.is_empty() {
            continue;
        }
        let path = resolve_existing_path(Path::new(&entry))?;
        if !path.is_dir() {
            return Err(BkError::not_found_path(&path, "module path"));
        }
        resolved.push(Value::String(path.display().to_string()));
    }
    Ok(resolved)
}

impl BkError {
    pub fn not_found_path(path: &Path, label: &str) -> Self {
        BkError::new(
            "NOT_FOUND",
            format!("{label} is not a directory: {}", path.display()),
            EXIT_NOT_FOUND,
        )
        .fix_hint("Pass an existing directory and retry.")
    }
}
