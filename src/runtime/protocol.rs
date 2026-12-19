use serde_json::{json, Value};

pub const SCHEMA: &str = "bk.result/1";
pub const EXPECTED_BA_VERSION: &str = "0.7.5";

pub const EXIT_OK: i32 = 0;
pub const EXIT_ERROR: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_NOT_FOUND: i32 = 3;
pub const EXIT_STATE: i32 = 5;
pub const EXIT_PARTIAL: i32 = 6;
pub const EXIT_UNCERTAIN: i32 = 7;

#[derive(Debug, Clone)]
pub struct BkError {
    pub code: String,
    pub message: String,
    pub fix_hint: Option<String>,
    pub retryable: bool,
    pub uncertain: bool,
    pub exit_code: i32,
    pub details: Option<Value>,
    pub data: Value,
    pub commit: Option<Value>,
    pub preview: Option<Value>,
    pub job_id: Option<String>,
    pub warnings: Vec<Value>,
}

impl BkError {
    pub fn new(code: impl Into<String>, message: impl Into<String>, exit_code: i32) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            fix_hint: None,
            retryable: false,
            uncertain: false,
            exit_code,
            details: None,
            data: json!({}),
            commit: None,
            preview: None,
            job_id: None,
            warnings: Vec::new(),
        }
    }

    pub fn usage(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(code, message, EXIT_USAGE)
    }

    pub fn state(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(code, message, EXIT_STATE)
    }

    pub fn uncertain(code: impl Into<String>, message: impl Into<String>) -> Self {
        let mut err = Self::new(code, message, EXIT_UNCERTAIN);
        err.uncertain = true;
        err.fix_hint = Some(
            "The write may or may not have been applied. Inspect the session state before retrying; never retry an uncertain mutation blindly."
                .to_string(),
        );
        err
    }

    pub fn fix_hint(mut self, hint: impl Into<String>) -> Self {
        self.fix_hint = Some(hint.into());
        self
    }

    pub fn details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    pub fn with_commit(mut self, commit: Value) -> Self {
        self.commit = Some(commit);
        self
    }

    pub fn to_json(&self) -> Value {
        let mut value = json!({
            "code": &self.code,
            "message": &self.message,
            "fix_hint": &self.fix_hint,
            "retryable": self.retryable,
            "uncertain": self.uncertain,
            "exit_code": self.exit_code,
        });
        if let Some(details) = &self.details {
            value["details"] = details.clone();
        }
        value
    }
}

pub fn commit_none() -> Value {
    json!({ "state": "none" })
}

pub fn commit_state(state: &str) -> Value {
    json!({ "state": state })
}

pub fn preview_not_requested() -> Value {
    json!({ "status": "not_requested" })
}

pub fn preview_pending(path: Option<&str>) -> Value {
    let mut value = json!({ "status": "pending" });
    if let Some(path) = path {
        value["path"] = json!(path);
    }
    value
}

pub fn preview_succeeded(
    path: Option<&str>,
    width: Option<u64>,
    height: Option<u64>,
    bytes: Option<u64>,
) -> Value {
    let mut value = json!({ "status": "succeeded" });
    if let Some(path) = path {
        value["path"] = json!(path);
    }
    if let Some(width) = width {
        value["width"] = json!(width);
    }
    if let Some(height) = height {
        value["height"] = json!(height);
    }
    if let Some(bytes) = bytes {
        value["bytes"] = json!(bytes);
    }
    value
}

pub fn preview_failed(error: &Value, paths: Vec<Value>) -> Value {
    json!({ "status": "failed", "error": error, "paths": paths })
}

#[derive(Debug, Clone)]
pub struct Meta {
    pub command: String,
    pub session: Option<String>,
    pub job_id: Option<String>,
}

impl Meta {
    pub fn new(command: impl Into<String>, session: Option<String>) -> Self {
        Self {
            command: command.into(),
            session,
            job_id: None,
        }
    }

    pub fn with_job_id(mut self, job_id: impl Into<String>) -> Self {
        self.job_id = Some(job_id.into());
        self
    }
}

#[derive(Debug, Clone)]
pub struct CommandResult {
    pub ok: bool,
    pub command: String,
    pub session: Option<String>,
    pub job_id: Option<String>,
    pub exit_code: i32,
    pub data: Value,
    pub commit: Value,
    pub preview: Value,
    pub warnings: Vec<Value>,
    pub error: Option<BkError>,
}

impl CommandResult {
    pub fn success(meta: Meta, data: Value) -> Self {
        Self {
            ok: true,
            command: meta.command,
            session: meta.session,
            job_id: meta.job_id,
            exit_code: EXIT_OK,
            data,
            commit: commit_none(),
            preview: preview_not_requested(),
            warnings: Vec::new(),
            error: None,
        }
    }

    pub fn with_commit(mut self, commit: Value) -> Self {
        self.commit = commit;
        self
    }

    pub fn with_preview(mut self, preview: Value) -> Self {
        self.preview = preview;
        self
    }

    pub fn with_warnings(mut self, warnings: Vec<Value>) -> Self {
        self.warnings = warnings;
        self
    }

    pub fn failure(meta: Meta, err: BkError) -> Self {
        Self {
            ok: false,
            command: meta.command,
            session: meta.session,
            job_id: err.job_id.clone().or(meta.job_id),
            exit_code: err.exit_code,
            data: err.data.clone(),
            commit: err.commit.clone().unwrap_or_else(commit_none),
            preview: err.preview.clone().unwrap_or_else(preview_not_requested),
            warnings: err.warnings.clone(),
            error: Some(err),
        }
    }

    pub fn to_envelope(&self) -> Value {
        json!({
            "schema": SCHEMA,
            "ok": self.ok,
            "command": self.command,
            "session": self.session,
            "job_id": self.job_id,
            "exit_code": self.exit_code,
            "data": self.data,
            "commit": self.commit,
            "preview": self.preview,
            "warnings": self.warnings,
            "error": self.error.as_ref().map(BkError::to_json),
        })
    }
}

pub fn terminal_state(state: &str) -> bool {
    matches!(state, "succeeded" | "failed" | "cancelled")
}

pub fn is_session_not_running(error: &Value) -> bool {
    let code = error.get("code").and_then(Value::as_str).unwrap_or("");
    let message = error.get("message").and_then(Value::as_str).unwrap_or("");
    (code == "CONNECTION_ERROR" || code == "NOT_FOUND")
        && (message.contains("is not running") || message.contains("not live"))
}

pub fn is_lost_reply(error: &Value) -> bool {
    let code = error.get("code").and_then(Value::as_str).unwrap_or("");
    if code != "CONNECTION_ERROR" || is_session_not_running(error) {
        return false;
    }
    if let Some(details) = error.get("details").and_then(Value::as_object) {
        if details.contains_key("command")
            || details.contains_key("retried")
            || details.contains_key("silent_ms")
        {
            return true;
        }
    }
    let message = error.get("message").and_then(Value::as_str).unwrap_or("");
    message.contains("dropped") || message.contains("stopped responding")
}

pub const SHORT_HOME_HINT: &str = "Set BK_HOME to a short, private, writable directory in every shell. Changing BK_HOME selects a separate workspace.";

pub fn map_upstream_error(error: &Value, session: Option<&str>) -> BkError {
    let code = error
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("UPSTREAM_ERROR")
        .to_string();
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("Baku reported an error")
        .to_string();
    let fix_hint = match code.as_str() {
        "CONNECTION_ERROR" if message.contains("socket path limit") => Some(SHORT_HOME_HINT.to_owned()),
        "INVALID_STATE" if message.contains("scene has no camera") => Some(
            "Use `bk preview` for a model review, or add an active camera and lighting in a review copy before `bk render`. Keep cameras and lights out of GLB exports.".to_owned(),
        ),
        _ => error.get("fix_hint").and_then(Value::as_str).map(str::to_string),
    };
    let retryable = error
        .get("retryable")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let details = error.get("details").cloned();

    if is_session_not_running(error) {
        let name = session.unwrap_or("default");
        let mut err = BkError::state(
            "SESSION_NOT_RUNNING",
            format!("Session '{name}' is not running (reconnect never creates a session)."),
        );
        err.fix_hint = Some(format!(
            "Start it explicitly with `bk --session {name} session open PATH` or `bk --session {name} session reset`."
        ));
        err.details = details.or_else(|| Some(json!({ "session": name })));
        return err;
    }

    let exit_code = match code.as_str() {
        "VALIDATION_ERROR" | "PARSE_ERROR" | "UNKNOWN_COMMAND" | "INVALID_ARGUMENTS" => EXIT_USAGE,
        "NOT_FOUND" => EXIT_NOT_FOUND,
        "INVALID_STATE" | "CONFLICT" | "PERMISSION_DENIED" | "SESSION_STOPPING"
        | "JOB_CANCELLED" => EXIT_STATE,
        _ => EXIT_ERROR,
    };
    let mut err = BkError::new(code, message, exit_code);
    err.fix_hint = fix_hint;
    err.retryable = retryable;
    err.details = details;
    err
}
