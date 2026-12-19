#![allow(dead_code)]

use crate::runtime::protocol::{BkError, EXIT_ERROR, EXIT_NOT_FOUND};
use crate::runtime::{
    acquire_writer_lock, io_error, validate_session_name, Config, WriterLock,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const SCHEMA_HEAD: &str = "bk.history.head/1";
pub const SCHEMA_REVISION: &str = "bk.history.revision/1";
pub const SCHEMA_INTENT: &str = "bk.history.intent/1";
pub const DEFAULT_BRANCH: &str = "main";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedHead {
    pub branch: String,
    pub head: Option<String>,
    pub sequence: u64,
}

impl ExpectedHead {
    pub fn new(branch: impl Into<String>, head: Option<String>, sequence: u64) -> Self {
        Self {
            branch: branch.into(),
            head,
            sequence,
        }
    }

    pub fn initial() -> Self {
        Self {
            branch: DEFAULT_BRANCH.to_string(),
            head: None,
            sequence: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    pub session: String,
    pub branch: String,
    pub head: Option<String>,
    pub sequence: u64,
    pub branches: BTreeMap<String, String>,
}

impl Head {
    pub fn expected(&self) -> ExpectedHead {
        ExpectedHead {
            branch: self.branch.clone(),
            head: self.head.clone(),
            sequence: self.sequence,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GapKind {
    /// The revision depends on external input (for example an imported .blend or asset) that bk cannot replay.
    External,
    /// The revision includes an out-of-band native edit that requires explicit reconciliation.
    Native,
}

impl GapKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::External => "external",
            Self::Native => "native",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "external" => Some(Self::External),
            "native" => Some(Self::Native),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gap {
    pub kind: GapKind,
    pub detail: Option<String>,
}

impl Gap {
    pub fn new(kind: GapKind, detail: Option<String>) -> Self {
        Self { kind, detail }
    }

    pub fn external(detail: impl Into<String>) -> Self {
        Self::new(GapKind::External, Some(detail.into()))
    }

    pub fn native(detail: impl Into<String>) -> Self {
        Self::new(GapKind::Native, Some(detail.into()))
    }

    fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("kind".into(), Value::String(self.kind.as_str().to_string()));
        if let Some(detail) = &self.detail {
            map.insert("detail".into(), Value::String(detail.clone()));
        }
        Value::Object(map)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RevisionRecord {
    pub schema: String,
    pub session: String,
    pub revision: String,
    pub parent: Option<String>,
    pub branch: String,
    pub sequence: u64,
    pub request_id: String,
    pub base: ExpectedHead,
    pub blend: String,
    pub blend_bytes: u64,
    pub operation: Value,
    pub inspection: Value,
    pub gaps: Vec<Gap>,
    pub recorded_at_unix_ms: u64,
}

impl RevisionRecord {
    fn to_value(&self) -> Value {
        json!({
            "schema": &self.schema,
            "session": &self.session,
            "revision": &self.revision,
            "parent": &self.parent,
            "branch": &self.branch,
            "sequence": self.sequence,
            "request_id": &self.request_id,
            "base": expected_to_json(&self.base),
            "blend": &self.blend,
            "blend_bytes": self.blend_bytes,
            "operation": &self.operation,
            "inspection": &self.inspection,
            "gaps": gaps_to_json(&self.gaps),
            "recorded_at_unix_ms": self.recorded_at_unix_ms,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RequestIntent {
    pub request_id: String,
    pub expected: ExpectedHead,
    pub operation: Value,
    pub gaps: Vec<Gap>,
    pub started_at_unix_ms: u64,
}

impl RequestIntent {
    fn to_value(&self, session: &str) -> Value {
        json!({
            "schema": SCHEMA_INTENT,
            "session": session,
            "request_id": &self.request_id,
            "expected": expected_to_json(&self.expected),
            "operation": &self.operation,
            "gaps": gaps_to_json(&self.gaps),
            "started_at_unix_ms": self.started_at_unix_ms,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PublishRequest {
    pub request_id: String,
    pub expected: ExpectedHead,
    pub staged_blend: PathBuf,
    pub operation: Value,
    pub inspection: Value,
    pub gaps: Vec<Gap>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BeginRequest {
    pub request_id: String,
    pub expected: ExpectedHead,
    pub operation: Value,
    pub gaps: Vec<Gap>,
}

impl BeginRequest {
    pub fn new(
        request_id: impl Into<String>,
        expected: ExpectedHead,
        operation: Value,
    ) -> Self {
        Self {
            request_id: request_id.into(),
            expected,
            operation,
            gaps: Vec::new(),
        }
    }
}

impl PublishRequest {
    pub fn new(
        request_id: impl Into<String>,
        expected: ExpectedHead,
        staged_blend: impl Into<PathBuf>,
        operation: Value,
        inspection: Value,
    ) -> Self {
        Self {
            request_id: request_id.into(),
            expected,
            staged_blend: staged_blend.into(),
            operation,
            inspection,
            gaps: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PublishedRevision {
    pub revision: RevisionRecord,
    pub head: Head,
    pub deduplicated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreRequest {
    pub expected: ExpectedHead,
    pub revision: String,
}

impl RestoreRequest {
    pub fn new(expected: ExpectedHead, revision: impl Into<String>) -> Self {
        Self {
            expected,
            revision: revision.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateBranchRequest {
    pub expected: ExpectedHead,
    pub name: String,
    pub from: Option<String>,
}

impl CreateBranchRequest {
    pub fn new(expected: ExpectedHead, name: impl Into<String>) -> Self {
        Self {
            expected,
            name: name.into(),
            from: None,
        }
    }

    pub fn from_revision(
        expected: ExpectedHead,
        name: impl Into<String>,
        revision: impl Into<String>,
    ) -> Self {
        Self {
            expected,
            name: name.into(),
            from: Some(revision.into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchBranchRequest {
    pub expected: ExpectedHead,
    pub branch: String,
}

impl SwitchBranchRequest {
    pub fn new(expected: ExpectedHead, branch: impl Into<String>) -> Self {
        Self {
            expected,
            branch: branch.into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct HistoryStore {
    config: Config,
    session: String,
    root: PathBuf,
}

impl HistoryStore {
    pub fn open(config: &Config, session: &str) -> Result<Self, BkError> {
        validate_session_name(session)?;
        Ok(Self {
            config: config.clone(),
            session: session.to_string(),
            root: config.home.join("scenes").join(session),
        })
    }

    pub fn session(&self) -> &str {
        &self.session
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn head_path(&self) -> PathBuf {
        self.root.join("head.json")
    }

    pub fn head(&self) -> Result<Head, BkError> {
        Ok(self.read_head()?.to_head(&self.session))
    }

    pub fn revision(&self, revision: &str) -> Result<RevisionRecord, BkError> {
        let stored = self.read_head()?;
        self.committed_record(&stored, revision)
    }

    pub fn blend_path(&self, revision: &str) -> Result<PathBuf, BkError> {
        let stored = self.read_head()?;
        let record = self.committed_record(&stored, revision)?;
        Ok(self.root.join(record.blend))
    }

    pub fn request_revision(&self, request_id: &str) -> Result<Option<RevisionRecord>, BkError> {
        validate_request_id(request_id)?;
        let stored = self.read_head()?;
        self.find_committed_request(&stored, request_id)
    }

    pub fn pending_requests(&self) -> Result<Vec<RequestIntent>, BkError> {
        let stored = self.read_head()?;
        self.pending_requests_for_head(&stored)
    }

    fn pending_requests_for_head(
        &self,
        stored: &StoredHead,
    ) -> Result<Vec<RequestIntent>, BkError> {
        let dir = self.intents_dir();
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => {
                return Err(io_error(format!(
                    "Could not read history intents {}: {err}",
                    dir.display()
                )))
            }
        };
        let mut intents = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|err| {
                io_error(format!("Could not read history intents {}: {err}", dir.display()))
            })?;
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if name.starts_with('.') || !name.ends_with(".json") {
                continue;
            }
            let request_id = &name[..name.len() - ".json".len()];
            if !valid_request_id(request_id) {
                continue;
            }
            let intent = self.read_intent_file(&path, request_id)?;
            if self
                .find_committed_request(stored, request_id)?
                .is_some()
            {
                continue;
            }
            intents.push(intent);
        }
        intents.sort_by(|left, right| {
            left.started_at_unix_ms
                .cmp(&right.started_at_unix_ms)
                .then_with(|| left.request_id.cmp(&right.request_id))
        });
        Ok(intents)
    }

    fn ensure_idle(
        &self,
        stored: &StoredHead,
        allowed_request: Option<&str>,
    ) -> Result<(), BkError> {
        let pending = self.pending_requests_for_head(stored)?;
        let blocking: Vec<_> = pending
            .into_iter()
            .filter(|intent| Some(intent.request_id.as_str()) != allowed_request)
            .collect();
        if blocking.is_empty() {
            return Ok(());
        }
        Err(BkError::state(
            "REQUEST_PENDING",
            format!(
                "Session has {} unresolved interrupted request(s); reconcile or discard before continuing.",
                blocking.len()
            ),
        )
        .fix_hint("Retry the interrupted request against the head, or discard its intent after reconciling the session.")
        .details(json!({
            "pending": blocking
                .iter()
                .map(|intent| json!({
                    "request_id": &intent.request_id,
                    "base": expected_to_json(&intent.expected),
                }))
                .collect::<Vec<_>>(),
            "head": head_summary_json(stored),
        })))
    }

    pub fn begin_request(
        &self,
        _lock: &WriterLock,
        request: BeginRequest,
    ) -> Result<RequestIntent, BkError> {
        validate_request_id(&request.request_id)?;
        validate_expected_input(&request.expected)?;
        if !request.operation.is_object() {
            return Err(BkError::usage(
                "INVALID_OPERATION",
                "Operation must be a JSON object.",
            ));
        }
        let stored = self.read_head()?;
        if let Some(existing) = self.find_committed_request(&stored, &request.request_id)? {
            if existing.base != request.expected
                || existing.operation != request.operation
                || existing.gaps != request.gaps
            {
                return Err(request_conflict(
                    &request.request_id,
                    format!(
                        "Request '{}' conflicts with committed revision '{}'.",
                        request.request_id, existing.revision
                    ),
                ));
            }
            return Err(BkError::state(
                "REQUEST_COMMITTED",
                format!(
                    "Request '{}' is already committed as revision '{}'.",
                    request.request_id, existing.revision
                ),
            )
            .fix_hint("Use the committed revision; start a new operation with a new request ID for further edits.")
            .details(json!({
                "request_id": &request.request_id,
                "revision": &existing.revision,
            })));
        }
        if let Some(existing) = self.read_intent_if_exists(&request.request_id)? {
            if existing.expected != request.expected
                || existing.operation != request.operation
                || existing.gaps != request.gaps
            {
                return Err(request_conflict(
                    &request.request_id,
                    format!(
                        "Pending intent for request '{}' has a different base, operation or gaps.",
                        request.request_id
                    ),
                ));
            }
            if !stored.matches(&existing.expected) {
                return Err(interrupted_error(&request.request_id, &existing, &stored));
            }
            self.ensure_idle(&stored, Some(&request.request_id))?;
            return Ok(existing);
        }
        self.ensure_idle(&stored, Some(&request.request_id))?;
        self.check_expected(&stored, &request.expected)?;
        let intent = RequestIntent {
            request_id: request.request_id,
            expected: request.expected,
            operation: request.operation,
            gaps: request.gaps,
            started_at_unix_ms: now_unix_ms(),
        };
        self.write_intent(&intent)?;
        Ok(intent)
    }

    pub fn discard_intent(
        &self,
        _lock: &WriterLock,
        request_id: &str,
    ) -> Result<bool, BkError> {
        validate_request_id(request_id)?;
        let stored = self.read_head()?;
        if self.find_committed_request(&stored, request_id)?.is_some() {
            self.remove_intent_if_exists(request_id);
            return Ok(false);
        }
        let path = self.intent_path(request_id);
        match fs::remove_file(&path) {
            Ok(()) => {
                sync_dir(&self.intents_dir())?;
                Ok(true)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(io_error(format!(
                "Could not remove history intent {}: {err}",
                path.display()
            ))),
        }
    }

    pub fn active_ancestry(&self) -> Result<Vec<RevisionRecord>, BkError> {
        let stored = self.read_head()?;
        let Some(head) = &stored.head else {
            return Ok(Vec::new());
        };
        self.collect_ancestry(&stored, head)
    }

    pub fn ancestry_of(&self, revision: &str) -> Result<Vec<RevisionRecord>, BkError> {
        let stored = self.read_head()?;
        let record = self.committed_record(&stored, revision)?;
        self.collect_ancestry(&stored, &record.revision)
    }

    pub fn publish(
        &self,
        _lock: &WriterLock,
        request: PublishRequest,
    ) -> Result<PublishedRevision, BkError> {
        validate_request_id(&request.request_id)?;
        validate_expected_input(&request.expected)?;
        if !request.operation.is_object() {
            return Err(BkError::usage(
                "INVALID_OPERATION",
                "Operation must be a JSON object.",
            ));
        }
        if !request.inspection.is_object() {
            return Err(BkError::usage(
                "INVALID_INSPECTION",
                "Inspection evidence must be a JSON object.",
            ));
        }
        let stored = self.read_head()?;
        if let Some(existing) = self.find_committed_request(&stored, &request.request_id)? {
            if existing.base != request.expected
                || existing.operation != request.operation
                || existing.gaps != request.gaps
            {
                return Err(request_conflict(
                    &request.request_id,
                    format!(
                        "Request '{}' was already committed as revision '{}' with different base, operation or gaps.",
                        request.request_id, existing.revision
                    ),
                ));
            }
            self.remove_intent_if_exists(&request.request_id);
            return Ok(PublishedRevision {
                revision: existing,
                head: stored.to_head(&self.session),
                deduplicated: true,
            });
        }
        let mut intent = self.read_intent_if_exists(&request.request_id)?;
        if let Some(existing) = &intent {
            if existing.expected != request.expected
                || existing.operation != request.operation
                || existing.gaps != request.gaps
            {
                return Err(request_conflict(
                    &request.request_id,
                    format!(
                        "Pending intent for request '{}' has a different base, operation or gaps.",
                        request.request_id
                    ),
                ));
            }
            if !stored.matches(&existing.expected) {
                return Err(interrupted_error(
                    &request.request_id,
                    existing,
                    &stored,
                ));
            }
        }
        self.ensure_idle(&stored, Some(&request.request_id))?;
        self.check_expected(&stored, &request.expected)?;
        let staged = fs::metadata(&request.staged_blend).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                BkError::new(
                    "NOT_FOUND",
                    format!(
                        "Staged blend file not found: {}",
                        request.staged_blend.display()
                    ),
                    EXIT_NOT_FOUND,
                )
                .fix_hint("Save and validate a fresh staged .blend before publishing.")
            } else {
                io_error(format!(
                    "Could not inspect staged blend {}: {err}",
                    request.staged_blend.display()
                ))
            }
        })?;
        if !staged.is_file() {
            return Err(BkError::usage(
                "INVALID_STAGED_FILE",
                format!(
                    "Staged blend is not a regular file: {}",
                    request.staged_blend.display()
                ),
            ));
        }
        if intent.is_none() {
            let new_intent = RequestIntent {
                request_id: request.request_id.clone(),
                expected: request.expected.clone(),
                operation: request.operation.clone(),
                gaps: request.gaps.clone(),
                started_at_unix_ms: now_unix_ms(),
            };
            self.write_intent(&new_intent)?;
            intent = Some(new_intent);
        }
        let _ = intent;
        let sequence = next_sequence(stored.sequence)?;
        let revision = self.next_revision_id(sequence, &stored);
        let blend_rel = format!("blends/{revision}.blend");
        let blend_path = self.root.join(&blend_rel);
        fs::create_dir_all(self.blends_dir()).map_err(|err| {
            io_error(format!(
                "Could not create history blends directory {}: {err}",
                self.blends_dir().display()
            ))
        })?;
        let blend_bytes = copy_blend_immutable(&request.staged_blend, &blend_path)?;
        let record = RevisionRecord {
            schema: SCHEMA_REVISION.to_string(),
            session: self.session.clone(),
            revision: revision.clone(),
            parent: stored.head.clone(),
            branch: request.expected.branch.clone(),
            sequence,
            request_id: request.request_id.clone(),
            base: request.expected.clone(),
            blend: blend_rel,
            blend_bytes,
            operation: request.operation.clone(),
            inspection: request.inspection.clone(),
            gaps: request.gaps.clone(),
            recorded_at_unix_ms: now_unix_ms(),
        };
        let record_bytes = pretty_json(&record.to_value())?;
        fs::create_dir_all(self.records_dir()).map_err(|err| {
            io_error(format!(
                "Could not create history records directory {}: {err}",
                self.records_dir().display()
            ))
        })?;
        write_new_file(&self.record_path(&revision), &record_bytes)?;
        sync_dir(&self.records_dir())?;
        let mut next = stored.clone();
        next.branch = request.expected.branch.clone();
        next.head = Some(revision.clone());
        next.sequence = sequence;
        next.branches
            .insert(request.expected.branch.clone(), revision.clone());
        next.committed.push(revision.clone());
        self.write_head(&next)?;
        self.remove_intent_if_exists(&request.request_id);
        Ok(PublishedRevision {
            revision: record,
            head: next.to_head(&self.session),
            deduplicated: false,
        })
    }

    pub fn publish_with_lock(&self, request: PublishRequest) -> Result<PublishedRevision, BkError> {
        let lock = acquire_writer_lock(&self.config, &self.session, None)?;
        self.publish(&lock, request)
    }

    pub fn restore(
        &self,
        _lock: &WriterLock,
        request: RestoreRequest,
    ) -> Result<Head, BkError> {
        validate_expected_input(&request.expected)?;
        let stored = self.read_head()?;
        self.ensure_idle(&stored, None)?;
        self.check_expected(&stored, &request.expected)?;
        let target = request.revision.as_str();
        if !valid_revision_id(target) || !stored.committed.iter().any(|rev| rev == target) {
            return Err(revision_not_found(target));
        }
        let Some(current_head) = stored.head.clone() else {
            return Err(BkError::state(
                "INVALID_RESTORE",
                "Cannot restore before the first publication.",
            ));
        };
        if current_head == target {
            return Err(BkError::state(
                "INVALID_RESTORE",
                format!("Revision '{target}' is already the current head."),
            )
            .fix_hint("Choose an older revision in the active ancestry."));
        }
        let ancestry = self.collect_ancestry(&stored, &current_head)?;
        if !ancestry.iter().any(|record| record.revision == target) {
            return Err(BkError::state(
                "INVALID_RESTORE",
                format!(
                    "Revision '{target}' is not in the active ancestry of head '{current_head}'."
                ),
            )
            .fix_hint("Restore only an ancestor of the current head.")
            .details(json!({
                "head": &current_head,
                "revision": target,
            })));
        }
        let sequence = next_sequence(stored.sequence)?;
        let mut next = stored.clone();
        next.head = Some(target.to_string());
        next.sequence = sequence;
        next.branches.insert(next.branch.clone(), target.to_string());
        self.write_head(&next)?;
        Ok(next.to_head(&self.session))
    }

    pub fn restore_with_lock(&self, request: RestoreRequest) -> Result<Head, BkError> {
        let lock = acquire_writer_lock(&self.config, &self.session, None)?;
        self.restore(&lock, request)
    }

    pub fn create_branch(
        &self,
        _lock: &WriterLock,
        request: CreateBranchRequest,
    ) -> Result<Head, BkError> {
        validate_expected_input(&request.expected)?;
        validate_branch_name(&request.name)?;
        let stored = self.read_head()?;
        self.ensure_idle(&stored, None)?;
        self.check_expected(&stored, &request.expected)?;
        if stored.branches.contains_key(&request.name) {
            return Err(BkError::state(
                "BRANCH_EXISTS",
                format!("Branch '{}' already exists.", request.name),
            )
            .details(json!({ "branch": &request.name })));
        }
        let base_revision = match &request.from {
            Some(revision) => {
                if !valid_revision_id(revision)
                    || !stored.committed.iter().any(|rev| rev == revision)
                {
                    return Err(revision_not_found(revision));
                }
                revision.clone()
            }
            None => stored.head.clone().ok_or_else(|| {
                BkError::state(
                    "NO_REVISION",
                    "Cannot create a branch before the first publication.",
                )
                .fix_hint("Publish a revision first.")
            })?,
        };
        let _ = self.load_record_file(&base_revision)?;
        let sequence = next_sequence(stored.sequence)?;
        let mut next = stored.clone();
        next.branches
            .insert(request.name.clone(), base_revision.clone());
        next.sequence = sequence;
        self.write_head(&next)?;
        Ok(next.to_head(&self.session))
    }

    pub fn create_branch_with_lock(
        &self,
        request: CreateBranchRequest,
    ) -> Result<Head, BkError> {
        let lock = acquire_writer_lock(&self.config, &self.session, None)?;
        self.create_branch(&lock, request)
    }

    pub fn switch_branch(
        &self,
        _lock: &WriterLock,
        request: SwitchBranchRequest,
    ) -> Result<Head, BkError> {
        validate_expected_input(&request.expected)?;
        validate_branch_name(&request.branch)?;
        let stored = self.read_head()?;
        self.ensure_idle(&stored, None)?;
        self.check_expected(&stored, &request.expected)?;
        let target = stored
            .branches
            .get(&request.branch)
            .cloned()
            .ok_or_else(|| {
                BkError::new(
                    "BRANCH_NOT_FOUND",
                    format!("Branch '{}' does not exist.", request.branch),
                    EXIT_NOT_FOUND,
                )
                .details(json!({
                    "branch": &request.branch,
                    "branches": stored.branches.keys().collect::<Vec<_>>(),
                }))
            })?;
        if stored.branch == request.branch && stored.head.as_deref() == Some(target.as_str()) {
            return Ok(stored.to_head(&self.session));
        }
        let _ = self.load_record_file(&target)?;
        let sequence = next_sequence(stored.sequence)?;
        let mut next = stored.clone();
        next.branch = request.branch.clone();
        next.head = Some(target);
        next.sequence = sequence;
        self.write_head(&next)?;
        Ok(next.to_head(&self.session))
    }

    pub fn switch_branch_with_lock(
        &self,
        request: SwitchBranchRequest,
    ) -> Result<Head, BkError> {
        let lock = acquire_writer_lock(&self.config, &self.session, None)?;
        self.switch_branch(&lock, request)
    }

    fn intents_dir(&self) -> PathBuf {
        self.root.join("intents")
    }

    fn blends_dir(&self) -> PathBuf {
        self.root.join("blends")
    }

    fn records_dir(&self) -> PathBuf {
        self.root.join("records")
    }

    fn intent_path(&self, request_id: &str) -> PathBuf {
        self.intents_dir().join(format!("{request_id}.json"))
    }

    fn record_path(&self, revision: &str) -> PathBuf {
        self.records_dir().join(format!("{revision}.json"))
    }

    fn blend_file_path(&self, revision: &str) -> PathBuf {
        self.blends_dir().join(format!("{revision}.blend"))
    }

    fn read_head(&self) -> Result<StoredHead, BkError> {
        let path = self.head_path();
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(StoredHead::empty())
            }
            Err(err) => {
                return Err(io_error(format!(
                    "Could not read history head {}: {err}",
                    path.display()
                )))
            }
        };
        let value: Value = serde_json::from_slice(&bytes).map_err(|err| {
            corrupt(format!(
                "Could not parse history head {}: {err}",
                path.display()
            ))
        })?;
        self.parse_head(&value, &path)
    }

    fn parse_head(&self, value: &Value, path: &Path) -> Result<StoredHead, BkError> {
        let context = format!("history head {}", path.display());
        let map = map_of(value, &context)?;
        if string_field(map, "schema", &context)? != SCHEMA_HEAD {
            return Err(corrupt(format!(
                "{context} has unsupported schema; expected {SCHEMA_HEAD}"
            )));
        }
        if string_field(map, "session", &context)? != self.session {
            return Err(corrupt(format!(
                "{context} belongs to a different session"
            )));
        }
        let branch = string_field(map, "branch", &context)?.to_string();
        if !valid_branch_name(&branch) {
            return Err(corrupt(format!("{context} has an invalid branch name")));
        }
        let head = opt_string_field(map, "head", &context)?;
        if let Some(revision) = &head {
            if !valid_revision_id(revision) {
                return Err(corrupt(format!("{context} has an invalid head revision")));
            }
        }
        let sequence = u64_field(map, "sequence", &context)?;
        let committed = parse_string_array(map, "committed", &context)?;
        let mut seen = BTreeSet::new();
        for revision in &committed {
            if !valid_revision_id(revision) || !seen.insert(revision.clone()) {
                return Err(corrupt(format!(
                    "{context} has an invalid committed revision list"
                )));
            }
        }
        let branches_value = map
            .get("branches")
            .ok_or_else(|| corrupt(format!("{context} is missing field 'branches'")))?;
        let branches_map = map_of(branches_value, &format!("{context} branches"))?;
        let mut branches = BTreeMap::new();
        for (name, value) in branches_map {
            if !valid_branch_name(name) {
                return Err(corrupt(format!(
                    "{context} has an invalid branch name '{name}'"
                )));
            }
            let revision = value
                .as_str()
                .ok_or_else(|| corrupt(format!("{context} branch '{name}' must be a string")))?;
            if !valid_revision_id(revision) || !seen.contains(revision) {
                return Err(corrupt(format!(
                    "{context} branch '{name}' does not point to a committed revision"
                )));
            }
            branches.insert(name.clone(), revision.to_string());
        }
        if let Some(revision) = &head {
            if branches.get(&branch) != Some(revision) {
                return Err(corrupt(format!(
                    "{context} head does not match branch '{branch}'"
                )));
            }
        }
        Ok(StoredHead {
            branch,
            head,
            sequence,
            branches,
            committed,
        })
    }

    fn head_to_value(&self, stored: &StoredHead) -> Value {
        json!({
            "schema": SCHEMA_HEAD,
            "session": &self.session,
            "branch": &stored.branch,
            "head": &stored.head,
            "sequence": stored.sequence,
            "branches": &stored.branches,
            "committed": &stored.committed,
        })
    }

    fn write_head(&self, stored: &StoredHead) -> Result<(), BkError> {
        let bytes = pretty_json(&self.head_to_value(stored))?;
        write_atomic(&self.root, &self.head_path(), &bytes)
    }

    fn check_expected(&self, stored: &StoredHead, expected: &ExpectedHead) -> Result<(), BkError> {
        if stored.matches(expected) {
            return Ok(());
        }
        Err(BkError::state(
            "STALE_HEAD",
            format!(
                "Expected branch '{}' at head {} sequence {}, but the store head is branch '{}' at head {} sequence {}.",
                expected.branch,
                display_head(expected.head.as_deref()),
                expected.sequence,
                stored.branch,
                display_head(stored.head.as_deref()),
                stored.sequence
            ),
        )
        .fix_hint("Reload the current head and reconcile before retrying; never retry an uncertain mutation blindly.")
        .details(json!({
            "expected": expected_to_json(expected),
            "actual": head_summary_json(stored),
        })))
    }

    fn committed_record(
        &self,
        stored: &StoredHead,
        revision: &str,
    ) -> Result<RevisionRecord, BkError> {
        if !valid_revision_id(revision) || !stored.committed.iter().any(|rev| rev == revision) {
            return Err(revision_not_found(revision));
        }
        self.load_record_file(revision)
    }

    fn load_record_file(&self, revision: &str) -> Result<RevisionRecord, BkError> {
        let path = self.record_path(revision);
        let bytes = fs::read(&path).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                corrupt(format!(
                    "Committed revision '{revision}' is missing record {}",
                    path.display()
                ))
            } else {
                io_error(format!(
                    "Could not read revision record {}: {err}",
                    path.display()
                ))
            }
        })?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|err| {
            corrupt(format!(
                "Could not parse revision record {}: {err}",
                path.display()
            ))
        })?;
        record_from_value(&value, &self.session, revision, &path)
    }

    fn find_committed_request(
        &self,
        stored: &StoredHead,
        request_id: &str,
    ) -> Result<Option<RevisionRecord>, BkError> {
        for revision in &stored.committed {
            let record = self.load_record_file(revision)?;
            if record.request_id == request_id {
                return Ok(Some(record));
            }
        }
        Ok(None)
    }

    fn collect_ancestry(
        &self,
        stored: &StoredHead,
        tip: &str,
    ) -> Result<Vec<RevisionRecord>, BkError> {
        let mut records = Vec::new();
        let mut seen = BTreeSet::new();
        let mut current = Some(tip.to_string());
        while let Some(revision) = current {
            if !seen.insert(revision.clone()) {
                return Err(corrupt(format!(
                    "Revision ancestry contains a cycle at '{revision}'"
                )));
            }
            if !valid_revision_id(&revision) || !stored.committed.iter().any(|rev| rev == &revision)
            {
                return Err(corrupt(format!(
                    "Revision ancestry references uncommitted revision '{revision}'"
                )));
            }
            let record = self.load_record_file(&revision)?;
            current = record.parent.clone();
            records.push(record);
        }
        records.reverse();
        Ok(records)
    }

    fn read_intent_if_exists(&self, request_id: &str) -> Result<Option<RequestIntent>, BkError> {
        let path = self.intent_path(request_id);
        match fs::read(&path) {
            Ok(bytes) => {
                let value: Value = serde_json::from_slice(&bytes).map_err(|err| {
                    corrupt(format!(
                        "Could not parse history intent {}: {err}",
                        path.display()
                    ))
                })?;
                parse_intent_value(&value, &self.session, request_id, &path).map(Some)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(io_error(format!(
                "Could not read history intent {}: {err}",
                path.display()
            ))),
        }
    }

    fn read_intent_file(&self, path: &Path, request_id: &str) -> Result<RequestIntent, BkError> {
        let bytes = fs::read(path).map_err(|err| {
            io_error(format!(
                "Could not read history intent {}: {err}",
                path.display()
            ))
        })?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|err| {
            corrupt(format!(
                "Could not parse history intent {}: {err}",
                path.display()
            ))
        })?;
        parse_intent_value(&value, &self.session, request_id, path)
    }

    fn write_intent(&self, intent: &RequestIntent) -> Result<(), BkError> {
        let bytes = pretty_json(&intent.to_value(&self.session))?;
        write_atomic(
            &self.intents_dir(),
            &self.intent_path(&intent.request_id),
            &bytes,
        )
    }

    fn remove_intent_if_exists(&self, request_id: &str) {
        if fs::remove_file(self.intent_path(request_id)).is_ok() {
            let _ = sync_dir(&self.intents_dir());
        }
    }

    fn next_revision_id(&self, sequence: u64, stored: &StoredHead) -> String {
        let base = format!("rev-{sequence:06}");
        let mut suffix = 1u64;
        loop {
            let candidate = if suffix == 1 {
                base.clone()
            } else {
                format!("{base}-{suffix}")
            };
            let referenced = stored.committed.iter().any(|rev| rev == &candidate)
                || stored.head.as_deref() == Some(candidate.as_str())
                || stored.branches.values().any(|rev| rev == &candidate);
            if !referenced
                && !self.blend_file_path(&candidate).exists()
                && !self.record_path(&candidate).exists()
            {
                return candidate;
            }
            suffix += 1;
        }
    }
}

#[derive(Debug, Clone)]
struct StoredHead {
    branch: String,
    head: Option<String>,
    sequence: u64,
    branches: BTreeMap<String, String>,
    committed: Vec<String>,
}

impl StoredHead {
    fn empty() -> Self {
        Self {
            branch: DEFAULT_BRANCH.to_string(),
            head: None,
            sequence: 0,
            branches: BTreeMap::new(),
            committed: Vec::new(),
        }
    }

    fn matches(&self, expected: &ExpectedHead) -> bool {
        self.branch == expected.branch
            && self.head == expected.head
            && self.sequence == expected.sequence
    }

    fn to_head(&self, session: &str) -> Head {
        Head {
            session: session.to_string(),
            branch: self.branch.clone(),
            head: self.head.clone(),
            sequence: self.sequence,
            branches: self.branches.clone(),
        }
    }
}

fn record_from_value(
    value: &Value,
    session: &str,
    revision: &str,
    path: &Path,
) -> Result<RevisionRecord, BkError> {
    let context = format!("revision record {}", path.display());
    let map = map_of(value, &context)?;
    if string_field(map, "schema", &context)? != SCHEMA_REVISION {
        return Err(corrupt(format!(
            "{context} has unsupported schema; expected {SCHEMA_REVISION}"
        )));
    }
    if string_field(map, "session", &context)? != session {
        return Err(corrupt(format!(
            "{context} belongs to a different session"
        )));
    }
    if string_field(map, "revision", &context)? != revision {
        return Err(corrupt(format!("{context} has a mismatched revision id")));
    }
    let parent = opt_string_field(map, "parent", &context)?;
    if let Some(parent) = &parent {
        if !valid_revision_id(parent) {
            return Err(corrupt(format!("{context} has an invalid parent revision")));
        }
    }
    let branch = string_field(map, "branch", &context)?.to_string();
    if !valid_branch_name(&branch) {
        return Err(corrupt(format!("{context} has an invalid branch name")));
    }
    let sequence = u64_field(map, "sequence", &context)?;
    let request_id = string_field(map, "request_id", &context)?.to_string();
    if !valid_request_id(&request_id) {
        return Err(corrupt(format!("{context} has an invalid request id")));
    }
    let base_value = map
        .get("base")
        .ok_or_else(|| corrupt(format!("{context} is missing field 'base'")))?;
    let base = parse_expected_value(base_value, &format!("{context} base"))?;
    if parent != base.head
        || branch != base.branch
        || sequence != base.sequence.saturating_add(1)
    {
        return Err(corrupt(format!(
            "{context} does not match its recorded base state"
        )));
    }
    let blend = string_field(map, "blend", &context)?.to_string();
    if !valid_blend_rel(&blend) {
        return Err(corrupt(format!("{context} has an invalid blend path")));
    }
    let blend_bytes = u64_field(map, "blend_bytes", &context)?;
    let operation = map
        .get("operation")
        .filter(|value| value.is_object())
        .cloned()
        .ok_or_else(|| corrupt(format!("{context} is missing object field 'operation'")))?;
    let inspection = map
        .get("inspection")
        .filter(|value| value.is_object())
        .cloned()
        .ok_or_else(|| corrupt(format!("{context} is missing object field 'inspection'")))?;
    let gaps_value = map
        .get("gaps")
        .ok_or_else(|| corrupt(format!("{context} is missing field 'gaps'")))?;
    let gaps = parse_gaps_value(gaps_value, &format!("{context} gaps"))?;
    let recorded_at_unix_ms = u64_field(map, "recorded_at_unix_ms", &context)?;
    Ok(RevisionRecord {
        schema: SCHEMA_REVISION.to_string(),
        session: session.to_string(),
        revision: revision.to_string(),
        parent,
        branch,
        sequence,
        request_id,
        base,
        blend,
        blend_bytes,
        operation,
        inspection,
        gaps,
        recorded_at_unix_ms,
    })
}

fn parse_intent_value(
    value: &Value,
    session: &str,
    request_id: &str,
    path: &Path,
) -> Result<RequestIntent, BkError> {
    let context = format!("history intent {}", path.display());
    let map = map_of(value, &context)?;
    if string_field(map, "schema", &context)? != SCHEMA_INTENT {
        return Err(corrupt(format!(
            "{context} has unsupported schema; expected {SCHEMA_INTENT}"
        )));
    }
    if string_field(map, "session", &context)? != session {
        return Err(corrupt(format!(
            "{context} belongs to a different session"
        )));
    }
    if string_field(map, "request_id", &context)? != request_id {
        return Err(corrupt(format!("{context} has a mismatched request id")));
    }
    let expected_value = map
        .get("expected")
        .ok_or_else(|| corrupt(format!("{context} is missing field 'expected'")))?;
    let expected = parse_expected_value(expected_value, &format!("{context} expected"))?;
    let operation = map
        .get("operation")
        .filter(|value| value.is_object())
        .cloned()
        .ok_or_else(|| corrupt(format!("{context} is missing object field 'operation'")))?;
    let gaps_value = map
        .get("gaps")
        .ok_or_else(|| corrupt(format!("{context} is missing field 'gaps'")))?;
    let gaps = parse_gaps_value(gaps_value, &format!("{context} gaps"))?;
    let started_at_unix_ms = u64_field(map, "started_at_unix_ms", &context)?;
    Ok(RequestIntent {
        request_id: request_id.to_string(),
        expected,
        operation,
        gaps,
        started_at_unix_ms,
    })
}

fn parse_expected_value(value: &Value, context: &str) -> Result<ExpectedHead, BkError> {
    let map = map_of(value, context)?;
    let branch = string_field(map, "branch", context)?.to_string();
    if !valid_branch_name(&branch) {
        return Err(corrupt(format!("{context} has an invalid branch name")));
    }
    let head = opt_string_field(map, "head", context)?;
    if let Some(revision) = &head {
        if !valid_revision_id(revision) {
            return Err(corrupt(format!("{context} has an invalid head revision")));
        }
    }
    let sequence = u64_field(map, "sequence", context)?;
    Ok(ExpectedHead {
        branch,
        head,
        sequence,
    })
}

fn parse_gaps_value(value: &Value, context: &str) -> Result<Vec<Gap>, BkError> {
    let items = value
        .as_array()
        .ok_or_else(|| corrupt(format!("{context} must be an array")))?;
    let mut gaps = Vec::with_capacity(items.len());
    for item in items {
        let map = map_of(item, context)?;
        let kind_text = string_field(map, "kind", context)?;
        let kind = GapKind::parse(kind_text)
            .ok_or_else(|| corrupt(format!("{context} has unknown gap kind '{kind_text}'")))?;
        let detail = match map.get("detail") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => Some(text.clone()),
            Some(_) => return Err(corrupt(format!("{context} gap detail must be a string"))),
        };
        gaps.push(Gap { kind, detail });
    }
    Ok(gaps)
}

fn parse_string_array(
    map: &Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<Vec<String>, BkError> {
    let items = map
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| corrupt(format!("{context} field '{key}' must be an array")))?;
    let mut values = Vec::with_capacity(items.len());
    for item in items {
        let text = item
            .as_str()
            .ok_or_else(|| corrupt(format!("{context} field '{key}' must contain strings")))?;
        values.push(text.to_string());
    }
    Ok(values)
}

fn map_of<'a>(value: &'a Value, context: &str) -> Result<&'a Map<String, Value>, BkError> {
    value
        .as_object()
        .ok_or_else(|| corrupt(format!("{context} must be a JSON object")))
}

fn string_field<'a>(
    map: &'a Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<&'a str, BkError> {
    map.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| corrupt(format!("{context} field '{key}' must be a string")))
}

fn opt_string_field(
    map: &Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<Option<String>, BkError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(corrupt(format!(
            "{context} field '{key}' must be a string or null"
        ))),
    }
}

fn u64_field(map: &Map<String, Value>, key: &str, context: &str) -> Result<u64, BkError> {
    map.get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| corrupt(format!("{context} field '{key}' must be an unsigned integer")))
}

fn expected_to_json(expected: &ExpectedHead) -> Value {
    json!({
        "branch": &expected.branch,
        "head": &expected.head,
        "sequence": expected.sequence,
    })
}

fn gaps_to_json(gaps: &[Gap]) -> Value {
    Value::Array(gaps.iter().map(Gap::to_value).collect())
}

fn head_summary_json(stored: &StoredHead) -> Value {
    json!({
        "branch": &stored.branch,
        "head": &stored.head,
        "sequence": stored.sequence,
    })
}

fn valid_name(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn valid_branch_name(name: &str) -> bool {
    valid_name(name, 64)
}

fn valid_request_id(request_id: &str) -> bool {
    valid_name(request_id, 128)
}

fn valid_revision_id(revision: &str) -> bool {
    valid_name(revision, 128)
}

fn valid_blend_rel(path: &str) -> bool {
    path.starts_with("blends/")
        && path.ends_with(".blend")
        && !path.contains('\\')
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

fn validate_branch_name(name: &str) -> Result<(), BkError> {
    if valid_branch_name(name) {
        return Ok(());
    }
    Err(BkError::usage(
        "INVALID_BRANCH",
        format!("Invalid branch name '{name}'."),
    )
    .fix_hint("Use 1-64 ASCII letters, digits, '.', '_' or '-', starting with a letter or digit."))
}

fn validate_request_id(request_id: &str) -> Result<(), BkError> {
    if valid_request_id(request_id) {
        return Ok(());
    }
    Err(BkError::usage(
        "INVALID_REQUEST",
        format!("Invalid request ID '{request_id}'."),
    )
    .fix_hint("Use 1-128 ASCII letters, digits, '.', '_' or '-', starting with a letter or digit."))
}

fn validate_expected_input(expected: &ExpectedHead) -> Result<(), BkError> {
    validate_branch_name(&expected.branch)?;
    if let Some(revision) = &expected.head {
        if !valid_revision_id(revision) {
            return Err(BkError::usage(
                "INVALID_ARGUMENT",
                format!("Invalid expected head revision '{revision}'."),
            ));
        }
    }
    Ok(())
}

fn request_conflict(request_id: &str, message: String) -> BkError {
    BkError::state("REQUEST_CONFLICT", message)
        .fix_hint("Use a new request ID for a different operation, or resend the original request unchanged.")
        .details(json!({ "request_id": request_id }))
}

fn interrupted_error(
    request_id: &str,
    intent: &RequestIntent,
    stored: &StoredHead,
) -> BkError {
    BkError::uncertain(
        "REQUEST_INTERRUPTED",
        format!(
            "Request '{request_id}' was interrupted and the head moved before publication; reconcile the session before retrying."
        ),
    )
    .details(json!({
        "request_id": request_id,
        "interrupted_base": expected_to_json(&intent.expected),
        "head": head_summary_json(stored),
    }))
}

fn revision_not_found(revision: &str) -> BkError {
    BkError::new(
        "REVISION_NOT_FOUND",
        format!("Revision not found: '{revision}'."),
        EXIT_NOT_FOUND,
    )
    .fix_hint("Use a committed revision ID from the session's head or records.")
}

fn corrupt(message: impl Into<String>) -> BkError {
    BkError::new("HISTORY_CORRUPT", message, EXIT_ERROR)
}

fn next_sequence(current: u64) -> Result<u64, BkError> {
    current
        .checked_add(1)
        .ok_or_else(|| BkError::new("SEQUENCE_OVERFLOW", "History sequence overflowed.", EXIT_ERROR))
}

fn display_head(head: Option<&str>) -> String {
    head.map(|value| format!("'{value}'"))
        .unwrap_or_else(|| "none".to_string())
}

fn pretty_json(value: &Value) -> Result<Vec<u8>, BkError> {
    let mut bytes = serde_json::to_vec_pretty(value)
        .map_err(|err| io_error(format!("Could not encode history JSON: {err}")))?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn now_unix_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

fn write_new_file(path: &Path, bytes: &[u8]) -> Result<(), BkError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|err| {
            io_error(format!(
                "Could not create immutable history file {}: {err}",
                path.display()
            ))
        })?;
    if let Err(err) = file.write_all(bytes).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(io_error(format!(
            "Could not write immutable history file {}: {err}",
            path.display()
        )));
    }
    Ok(())
}

fn copy_blend_immutable(source_path: &Path, dest_path: &Path) -> Result<u64, BkError> {
    let mut source = File::open(source_path).map_err(|err| {
        io_error(format!(
            "Could not open staged blend {}: {err}",
            source_path.display()
        ))
    })?;
    let metadata = source.metadata().map_err(|err| {
        io_error(format!(
            "Could not inspect staged blend {}: {err}",
            source_path.display()
        ))
    })?;
    if !metadata.is_file() {
        return Err(BkError::usage(
            "INVALID_STAGED_FILE",
            format!(
                "Staged blend is not a regular file: {}",
                source_path.display()
            ),
        ));
    }
    let parent = dest_path.parent().ok_or_else(|| {
        io_error(format!(
            "History blend path has no parent: {}",
            dest_path.display()
        ))
    })?;
    fs::create_dir_all(parent).map_err(|err| {
        io_error(format!(
            "Could not create history blends directory {}: {err}",
            parent.display()
        ))
    })?;
    let mut target = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest_path)
        .map_err(|err| {
            io_error(format!(
                "Could not create immutable blend {}: {err}",
                dest_path.display()
            ))
        })?;
    let mut buffer = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let read = match source.read(&mut buffer) {
            Ok(read) => read,
            Err(err) => {
                drop(target);
                let _ = fs::remove_file(dest_path);
                return Err(io_error(format!(
                    "Could not read staged blend {}: {err}",
                    source_path.display()
                )));
            }
        };
        if read == 0 {
            break;
        }
        if let Err(err) = target.write_all(&buffer[..read]) {
            drop(target);
            let _ = fs::remove_file(dest_path);
            return Err(io_error(format!(
                "Could not write immutable blend {}: {err}",
                dest_path.display()
            )));
        }
        total += read as u64;
    }
    if let Err(err) = target.sync_all() {
        drop(target);
        let _ = fs::remove_file(dest_path);
        return Err(io_error(format!(
            "Could not sync immutable blend {}: {err}",
            dest_path.display()
        )));
    }
    sync_dir(parent)?;
    Ok(total)
}

fn write_atomic(dir: &Path, target: &Path, bytes: &[u8]) -> Result<(), BkError> {
    fs::create_dir_all(dir).map_err(|err| {
        io_error(format!(
            "Could not create history directory {}: {err}",
            dir.display()
        ))
    })?;
    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("history");
    let mut attempt = 0u64;
    let (temp_path, mut file) = loop {
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let name = format!(
            ".{file_name}.tmp-{}-{}-{counter}",
            std::process::id(),
            now_unix_nanos()
        );
        let path = dir.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => break (path, file),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                attempt += 1;
                if attempt > 32 {
                    return Err(io_error(format!(
                        "Could not allocate a temporary file in {}",
                        dir.display()
                    )));
                }
            }
            Err(err) => {
                return Err(io_error(format!(
                    "Could not create a temporary file in {}: {err}",
                    dir.display()
                )))
            }
        }
    };
    let written = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    if let Err(err) = written {
        let _ = fs::remove_file(&temp_path);
        return Err(io_error(format!(
            "Could not write history file {}: {err}",
            target.display()
        )));
    }
    if let Err(err) = fs::rename(&temp_path, target) {
        let _ = fs::remove_file(&temp_path);
        return Err(io_error(format!(
            "Could not replace history file {}: {err}",
            target.display()
        )));
    }
    sync_dir(dir)
}

fn sync_dir(dir: &Path) -> Result<(), BkError> {
    match File::open(dir).and_then(|file| file.sync_all()) {
        Ok(()) => Ok(()),
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::InvalidInput
                    | std::io::ErrorKind::Unsupported
                    | std::io::ErrorKind::PermissionDenied
            ) =>
        {
            Ok(())
        }
        Err(err) => Err(io_error(format!(
            "Could not sync history directory {}: {err}",
            dir.display()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::protocol::{EXIT_STATE, EXIT_USAGE, EXIT_UNCERTAIN};
    use std::sync::atomic::{AtomicU64 as TestCounter, Ordering as TestOrdering};
    use std::thread;

    static TEST_DIR_COUNTER: TestCounter = TestCounter::new(0);

    struct TempHome {
        path: PathBuf,
    }

    impl TempHome {
        fn new(label: &str) -> Self {
            let id = TEST_DIR_COUNTER.fetch_add(1, TestOrdering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "bk-history-test-{label}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn config(&self) -> Config {
            Config {
                home: self.path.clone(),
                runtime_dir: self.path.join("runtime"),
                locks_dir: self.path.join("locks"),
                session_file: self.path.join("session"),
                session_override: None,
                force_no_start: false,
            }
        }

        fn stage(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let dir = self.path.join("staging");
            fs::create_dir_all(&dir).unwrap();
            let path = dir.join(name);
            fs::write(&path, bytes).unwrap();
            path
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn publish(
        config: &Config,
        store: &HistoryStore,
        request: PublishRequest,
    ) -> Result<PublishedRevision, BkError> {
        let lock = acquire_writer_lock(config, store.session(), Some(10_000)).unwrap();
        store.publish(&lock, request)
    }

    fn restore(
        config: &Config,
        store: &HistoryStore,
        request: RestoreRequest,
    ) -> Result<Head, BkError> {
        let lock = acquire_writer_lock(config, store.session(), Some(10_000)).unwrap();
        store.restore(&lock, request)
    }

    fn create_branch(
        config: &Config,
        store: &HistoryStore,
        request: CreateBranchRequest,
    ) -> Result<Head, BkError> {
        let lock = acquire_writer_lock(config, store.session(), Some(10_000)).unwrap();
        store.create_branch(&lock, request)
    }

    fn switch_branch(
        config: &Config,
        store: &HistoryStore,
        request: SwitchBranchRequest,
    ) -> Result<Head, BkError> {
        let lock = acquire_writer_lock(config, store.session(), Some(10_000)).unwrap();
        store.switch_branch(&lock, request)
    }

    fn ids(records: &[RevisionRecord]) -> Vec<String> {
        records.iter().map(|record| record.revision.clone()).collect()
    }

    #[test]
    fn publishes_immutable_blends_and_parent_linked_records() {
        let home = TempHome::new("basic");
        let config = home.config();
        let store = HistoryStore::open(&config, "chair").unwrap();
        assert_eq!(store.root(), config.home.join("scenes").join("chair"));
        let initial = store.head().unwrap();
        assert_eq!(initial.branch, "main");
        assert_eq!(initial.head, None);
        assert_eq!(initial.sequence, 0);
        assert!(initial.branches.is_empty());
        assert!(store.active_ancestry().unwrap().is_empty());

        let stage1 = home.stage("one.blend", b"blend-one");
        let op1 = json!({ "kind": "chair.seat", "width_m": 0.4 });
        let insp1 = json!({ "parts": ["seat"], "triangles": 12 });
        let first = publish(
            &config,
            &store,
            PublishRequest::new("req-1", initial.expected(), stage1.clone(), op1.clone(), insp1.clone()),
        )
        .unwrap();
        assert!(!first.deduplicated);
        assert_eq!(first.revision.revision, "rev-000001");
        assert_eq!(first.revision.parent, None);
        assert_eq!(first.revision.branch, "main");
        assert_eq!(first.revision.sequence, 1);
        assert_eq!(first.revision.base, initial.expected());
        assert_eq!(first.revision.blend_bytes, 9);
        assert_eq!(first.head.head.as_deref(), Some("rev-000001"));
        assert_eq!(first.head.sequence, 1);
        assert_eq!(
            first.head.branches.get("main").map(String::as_str),
            Some("rev-000001")
        );
        assert_eq!(
            fs::read(store.blend_path(&first.revision.revision).unwrap()).unwrap(),
            b"blend-one"
        );
        let first_record_bytes = fs::read(store.record_path("rev-000001")).unwrap();

        fs::write(&stage1, b"changed-after-publish").unwrap();
        assert_eq!(
            fs::read(store.blend_path(&first.revision.revision).unwrap()).unwrap(),
            b"blend-one"
        );

        let second_stage = home.stage("two.blend", b"blend-two-longer");
        let second = store
            .publish_with_lock(PublishRequest::new(
                "req-2",
                first.head.expected(),
                second_stage,
                json!({ "kind": "chair.backrest" }),
                json!({ "parts": ["backrest"] }),
            ))
            .unwrap();
        assert_eq!(second.revision.revision, "rev-000002");
        assert_eq!(second.revision.parent.as_deref(), Some("rev-000001"));
        assert_eq!(second.revision.sequence, 2);
        assert_eq!(second.head.sequence, 2);
        assert_eq!(fs::read(store.record_path("rev-000001")).unwrap(), first_record_bytes);

        let ancestry = store.active_ancestry().unwrap();
        assert_eq!(ids(&ancestry), vec!["rev-000001", "rev-000002"]);
        let loaded = store.revision("rev-000001").unwrap();
        assert_eq!(loaded.operation, op1);
        assert_eq!(loaded.inspection, insp1);
        assert_eq!(
            store.revision("rev-000002").unwrap().parent.as_deref(),
            Some("rev-000001")
        );
        assert_eq!(
            store.request_revision("req-1").unwrap().unwrap().revision,
            "rev-000001"
        );
        assert!(store.request_revision("missing").unwrap().is_none());
        assert!(store.pending_requests().unwrap().is_empty());

        let other = HistoryStore::open(&config, "other").unwrap();
        assert_eq!(other.head().unwrap().head, None);
        assert_eq!(other.head().unwrap().sequence, 0);
        assert_eq!(store.head().unwrap().head.as_deref(), Some("rev-000002"));

        let head_json: Value = serde_json::from_slice(&fs::read(store.head_path()).unwrap()).unwrap();
        assert_eq!(head_json["schema"], SCHEMA_HEAD);
        assert_eq!(head_json["session"], "chair");
        assert_eq!(head_json["head"], "rev-000002");
        assert_eq!(head_json["sequence"], 2);
    }

    #[test]
    fn request_retries_deduplicate_and_conflicts_are_rejected() {
        let home = TempHome::new("retry");
        let config = home.config();
        let store = HistoryStore::open(&config, "default").unwrap();
        let stage1 = home.stage("one.blend", b"one");
        let make_req = |staged: &Path| {
            PublishRequest::new(
                "req-dup",
                ExpectedHead::initial(),
                staged.to_path_buf(),
                json!({ "kind": "seat" }),
                json!({ "triangles": 1 }),
            )
        };
        let first = publish(&config, &store, make_req(&stage1)).unwrap();
        assert!(!first.deduplicated);
        fs::remove_file(&stage1).unwrap();
        let retry = publish(&config, &store, make_req(&stage1)).unwrap();
        assert!(retry.deduplicated);
        assert_eq!(retry.revision, first.revision);
        assert_eq!(retry.head.sequence, 1);

        let stage2 = home.stage("two.blend", b"two");
        let mut bad_operation = make_req(&stage2);
        bad_operation.operation = json!({ "kind": "other" });
        let err = publish(&config, &store, bad_operation).unwrap_err();
        assert_eq!(err.code, "REQUEST_CONFLICT");
        let mut bad_base = make_req(&stage2);
        bad_base.expected.sequence = 99;
        let err = publish(&config, &store, bad_base).unwrap_err();
        assert_eq!(err.code, "REQUEST_CONFLICT");
        let mut bad_gaps = make_req(&stage2);
        bad_gaps.gaps = vec![Gap::native("unrecorded edit")];
        let err = publish(&config, &store, bad_gaps).unwrap_err();
        assert_eq!(err.code, "REQUEST_CONFLICT");

        let second = publish(
            &config,
            &store,
            PublishRequest::new(
                "req-2",
                first.head.expected(),
                stage2,
                json!({ "kind": "backrest" }),
                json!({ "triangles": 2 }),
            ),
        )
        .unwrap();
        assert_eq!(second.head.sequence, 2);

        fs::write(&stage1, b"one-again").unwrap();
        let late_retry = publish(&config, &store, make_req(&stage1)).unwrap();
        assert!(late_retry.deduplicated);
        assert_eq!(late_retry.revision.revision, "rev-000001");
        assert_eq!(late_retry.head.sequence, 2);
        assert_eq!(late_retry.head.head.as_deref(), Some("rev-000002"));
        assert_eq!(fs::read_dir(store.root().join("records")).unwrap().count(), 2);
        assert_eq!(fs::read_dir(store.root().join("blends")).unwrap().count(), 2);
    }

    #[test]
    fn rollback_advances_sequence_and_excludes_abandoned_ancestry() {
        let home = TempHome::new("rollback");
        let config = home.config();
        let store = HistoryStore::open(&config, "default").unwrap();
        let mut expected = ExpectedHead::initial();
        let mut published = Vec::new();
        for index in 1..=3 {
            let stage = home.stage(&format!("step-{index}.blend"), format!("step-{index}").as_bytes());
            let result = publish(
                &config,
                &store,
                PublishRequest::new(
                    format!("req-{index}"),
                    expected.clone(),
                    stage,
                    json!({ "kind": "chair.edit", "step": index }),
                    json!({ "parts": ["seat"], "step": index }),
                ),
            )
            .unwrap();
            expected = result.head.expected();
            published.push(result);
        }
        assert_eq!(expected.head.as_deref(), Some("rev-000003"));
        assert_eq!(expected.sequence, 3);
        assert_eq!(published[2].revision.revision, "rev-000003");
        let stale_expected = published[2].head.expected();

        let restored = restore(
            &config,
            &store,
            RestoreRequest::new(stale_expected.clone(), "rev-000001"),
        )
        .unwrap();
        assert_eq!(restored.head.as_deref(), Some("rev-000001"));
        assert_eq!(restored.branch, "main");
        assert_eq!(restored.sequence, 4);
        assert_eq!(restored.branches.get("main").map(String::as_str), Some("rev-000001"));
        assert_eq!(ids(&store.active_ancestry().unwrap()), vec!["rev-000001"]);
        assert_eq!(
            ids(&store.ancestry_of("rev-000003").unwrap()),
            vec!["rev-000001", "rev-000002", "rev-000003"]
        );
        assert_eq!(store.revision("rev-000002").unwrap().operation["step"], 2);
        assert_eq!(store.revision("rev-000003").unwrap().operation["step"], 3);

        let stale_stage = home.stage("stale.blend", b"stale");
        let err = publish(
            &config,
            &store,
            PublishRequest::new(
                "req-stale",
                stale_expected,
                stale_stage.clone(),
                json!({ "kind": "stale" }),
                json!({ "parts": [] }),
            ),
        )
        .unwrap_err();
        assert_eq!(err.code, "STALE_HEAD");
        assert_eq!(err.exit_code, EXIT_STATE);
        let details = err.details.unwrap();
        assert_eq!(details["expected"]["head"], "rev-000003");
        assert_eq!(details["expected"]["sequence"], 3);
        assert_eq!(details["actual"]["head"], "rev-000001");
        assert_eq!(details["actual"]["sequence"], 4);

        let err = store
            .restore_with_lock(RestoreRequest::new(restored.expected(), "rev-000002"))
            .unwrap_err();
        assert_eq!(err.code, "INVALID_RESTORE");
        let err = restore(
            &config,
            &store,
            RestoreRequest::new(restored.expected(), "rev-000001"),
        )
        .unwrap_err();
        assert_eq!(err.code, "INVALID_RESTORE");
        let err = restore(
            &config,
            &store,
            RestoreRequest::new(restored.expected(), "rev-999999"),
        )
        .unwrap_err();
        assert_eq!(err.code, "REVISION_NOT_FOUND");

        let after_stage = home.stage("after.blend", b"after-rollback");
        let after = publish(
            &config,
            &store,
            PublishRequest::new(
                "req-after",
                restored.expected(),
                after_stage,
                json!({ "kind": "chair.edit", "step": 4 }),
                json!({ "parts": ["seat"], "step": 4 }),
            ),
        )
        .unwrap();
        assert_eq!(after.revision.sequence, 5);
        assert_eq!(after.revision.revision, "rev-000005");
        assert_eq!(after.revision.parent.as_deref(), Some("rev-000001"));
        assert_eq!(
            ids(&store.active_ancestry().unwrap()),
            vec!["rev-000001", "rev-000005"]
        );
        assert_eq!(after.head.sequence, 5);
    }

    #[test]
    fn named_branches_preserve_sequences_and_isolated_ancestry() {
        let home = TempHome::new("branches");
        let config = home.config();
        let store = HistoryStore::open(&config, "default").unwrap();
        let empty_store = HistoryStore::open(&config, "empty").unwrap();
        let err = create_branch(
            &config,
            &empty_store,
            CreateBranchRequest::new(ExpectedHead::initial(), "alt"),
        )
        .unwrap_err();
        assert_eq!(err.code, "NO_REVISION");

        let first = publish(
            &config,
            &store,
            PublishRequest::new(
                "req-1",
                ExpectedHead::initial(),
                home.stage("base.blend", b"base"),
                json!({ "kind": "chair.base" }),
                json!({ "parts": ["seat"] }),
            ),
        )
        .unwrap();
        let created = create_branch(
            &config,
            &store,
            CreateBranchRequest::new(first.head.expected(), "alt"),
        )
        .unwrap();
        assert_eq!(created.sequence, 2);
        assert_eq!(created.branch, "main");
        assert_eq!(created.head.as_deref(), Some("rev-000001"));
        assert_eq!(created.branches.get("alt").map(String::as_str), Some("rev-000001"));
        let err = create_branch(
            &config,
            &store,
            CreateBranchRequest::new(created.expected(), "alt"),
        )
        .unwrap_err();
        assert_eq!(err.code, "BRANCH_EXISTS");

        let main_second = publish(
            &config,
            &store,
            PublishRequest::new(
                "req-main-2",
                created.expected(),
                home.stage("main-2.blend", b"main-2"),
                json!({ "kind": "chair.main", "step": 2 }),
                json!({ "parts": ["seat"] }),
            ),
        )
        .unwrap();
        assert_eq!(main_second.revision.revision, "rev-000003");
        assert_eq!(main_second.revision.parent.as_deref(), Some("rev-000001"));
        assert_eq!(main_second.revision.sequence, 3);
        assert_eq!(main_second.head.sequence, 3);

        let switched = switch_branch(
            &config,
            &store,
            SwitchBranchRequest::new(main_second.head.expected(), "alt"),
        )
        .unwrap();
        assert_eq!(switched.branch, "alt");
        assert_eq!(switched.head.as_deref(), Some("rev-000001"));
        assert_eq!(switched.sequence, 4);
        assert_eq!(switched.branches.get("main").map(String::as_str), Some("rev-000003"));
        assert_eq!(switched.branches.get("alt").map(String::as_str), Some("rev-000001"));
        assert_eq!(ids(&store.active_ancestry().unwrap()), vec!["rev-000001"]);

        let same = store
            .switch_branch_with_lock(SwitchBranchRequest::new(switched.expected(), "alt"))
            .unwrap();
        assert_eq!(same.sequence, 4);

        let err = publish(
            &config,
            &store,
            PublishRequest::new(
                "req-stale-main",
                main_second.head.expected(),
                home.stage("stale-main.blend", b"stale-main"),
                json!({ "kind": "stale" }),
                json!({ "parts": [] }),
            ),
        )
        .unwrap_err();
        assert_eq!(err.code, "STALE_HEAD");
        let details = err.details.unwrap();
        assert_eq!(details["expected"]["branch"], "main");
        assert_eq!(details["actual"]["branch"], "alt");
        assert_eq!(details["actual"]["sequence"], 4);

        let alt_second = publish(
            &config,
            &store,
            PublishRequest::new(
                "req-alt-2",
                switched.expected(),
                home.stage("alt-2.blend", b"alt-2"),
                json!({ "kind": "chair.alt", "step": 2 }),
                json!({ "parts": ["seat"] }),
            ),
        )
        .unwrap();
        assert_eq!(alt_second.revision.parent.as_deref(), Some("rev-000001"));
        assert_eq!(alt_second.revision.branch, "alt");
        assert_eq!(alt_second.revision.sequence, 5);
        assert_eq!(alt_second.revision.revision, "rev-000005");
        assert_eq!(alt_second.head.sequence, 5);
        assert_eq!(
            ids(&store.active_ancestry().unwrap()),
            vec!["rev-000001", "rev-000005"]
        );

        let main_back = switch_branch(
            &config,
            &store,
            SwitchBranchRequest::new(alt_second.head.expected(), "main"),
        )
        .unwrap();
        assert_eq!(main_back.branch, "main");
        assert_eq!(main_back.head.as_deref(), Some("rev-000003"));
        assert_eq!(main_back.sequence, 6);
        assert_eq!(
            ids(&store.active_ancestry().unwrap()),
            vec!["rev-000001", "rev-000003"]
        );
        assert_eq!(
            ids(&store.ancestry_of("rev-000005").unwrap()),
            vec!["rev-000001", "rev-000005"]
        );

        let alt_back = switch_branch(
            &config,
            &store,
            SwitchBranchRequest::new(main_back.expected(), "alt"),
        )
        .unwrap();
        assert_eq!(alt_back.head.as_deref(), Some("rev-000005"));
        assert_eq!(alt_back.sequence, 7);

        let extra = store
            .create_branch_with_lock(CreateBranchRequest::from_revision(
                alt_back.expected(),
                "variant",
                "rev-000003",
            ))
            .unwrap();
        assert_eq!(extra.sequence, 8);
        assert_eq!(extra.branch, "alt");
        assert_eq!(extra.branches.get("variant").map(String::as_str), Some("rev-000003"));

        let err = switch_branch(
            &config,
            &store,
            SwitchBranchRequest::new(extra.expected(), "missing"),
        )
        .unwrap_err();
        assert_eq!(err.code, "BRANCH_NOT_FOUND");
        assert_eq!(err.exit_code, EXIT_NOT_FOUND);
    }

    #[test]
    fn rejects_invalid_session_branch_request_and_expected_names() {
        let home = TempHome::new("names");
        let config = home.config();
        let long_session = "x".repeat(65);
        for bad in [
            "",
            "../escape",
            "a/b",
            ".hidden",
            "-dash",
            "has space",
            "é",
            long_session.as_str(),
        ] {
            let err = HistoryStore::open(&config, bad).unwrap_err();
            assert_eq!(err.code, "INVALID_SESSION", "session {bad:?}");
            assert_eq!(err.exit_code, EXIT_USAGE);
        }
        let max_session = "x".repeat(64);
        for good in ["default", "A1._-z", max_session.as_str()] {
            assert!(HistoryStore::open(&config, good).is_ok(), "session {good:?}");
        }

        let store = HistoryStore::open(&config, "valid").unwrap();
        let staged = home.stage("names.blend", b"names");
        let first = publish(
            &config,
            &store,
            PublishRequest::new(
                "req-base",
                ExpectedHead::initial(),
                staged.clone(),
                json!({ "kind": "base" }),
                json!({ "parts": [] }),
            ),
        )
        .unwrap();

        let long_branch = "b".repeat(65);
        for bad in [
            "",
            "../escape",
            "a/b",
            ".hidden",
            "-dash",
            "has space",
            long_branch.as_str(),
        ] {
            let err = create_branch(
                &config,
                &store,
                CreateBranchRequest::new(first.head.expected(), bad),
            )
            .unwrap_err();
            assert_eq!(err.code, "INVALID_BRANCH", "branch {bad:?}");
            assert_eq!(err.exit_code, EXIT_USAGE);
        }

        let long_request = "r".repeat(129);
        for bad in [
            "",
            "../escape",
            "a/b",
            ".hidden",
            "-dash",
            "has space",
            "with:colon",
            long_request.as_str(),
        ] {
            let err = publish(
                &config,
                &store,
                PublishRequest::new(
                    bad,
                    first.head.expected(),
                    staged.clone(),
                    json!({ "kind": "x" }),
                    json!({ "parts": [] }),
                ),
            )
            .unwrap_err();
            assert_eq!(err.code, "INVALID_REQUEST", "request {bad:?}");
            assert_eq!(err.exit_code, EXIT_USAGE);
        }

        let outside = home.path.join("scenes").join("outside.json");
        fs::create_dir_all(outside.parent().unwrap()).unwrap();
        fs::write(&outside, b"{}").unwrap();
        let err = store.revision("../outside").unwrap_err();
        assert_eq!(err.code, "REVISION_NOT_FOUND");
        assert_eq!(err.exit_code, EXIT_NOT_FOUND);

        let mut bad_branch = first.head.expected();
        bad_branch.branch = "../escape".into();
        let err = publish(
            &config,
            &store,
            PublishRequest::new(
                "req-bad-branch",
                bad_branch,
                staged.clone(),
                json!({ "kind": "x" }),
                json!({ "parts": [] }),
            ),
        )
        .unwrap_err();
        assert_eq!(err.code, "INVALID_BRANCH");

        let mut bad_head = first.head.expected();
        bad_head.head = Some("../outside".into());
        let err = publish(
            &config,
            &store,
            PublishRequest::new(
                "req-bad-head",
                bad_head,
                staged.clone(),
                json!({ "kind": "x" }),
                json!({ "parts": [] }),
            ),
        )
        .unwrap_err();
        assert_eq!(err.code, "INVALID_ARGUMENT");
        assert!(!home.path.join("scenes").join("escape").exists());
        assert!(!store.root().parent().unwrap().join("escape").exists());
    }

    #[test]
    fn concurrent_writers_from_one_head_have_one_winner() {
        let home = TempHome::new("race");
        let config = home.config();
        let store = HistoryStore::open(&config, "race").unwrap();
        let expected = ExpectedHead::initial();
        let thread_count = 8u64;
        let mut handles = Vec::new();
        for index in 0..thread_count {
            let home_path = home.path.clone();
            let thread_config = home.config();
            let thread_expected = expected.clone();
            handles.push(thread::spawn(move || {
                let store = HistoryStore::open(&thread_config, "race").unwrap();
                let staged = home_path.join(format!("staging/race-{index}.blend"));
                fs::create_dir_all(staged.parent().unwrap()).unwrap();
                fs::write(&staged, format!("race-blend-{index}")).unwrap();
                let request = PublishRequest::new(
                    format!("race-req-{index}"),
                    thread_expected,
                    staged,
                    json!({ "kind": "race", "index": index }),
                    json!({ "complete": true }),
                );
                let lock = acquire_writer_lock(&thread_config, "race", Some(10_000)).unwrap();
                let result = store.publish(&lock, request);
                drop(lock);
                (index, result)
            }));
        }
        let mut successes = Vec::new();
        let mut stale = 0;
        for handle in handles {
            let (index, result) = handle.join().unwrap();
            match result {
                Ok(published) => successes.push((index, published)),
                Err(err) => {
                    assert_eq!(err.code, "STALE_HEAD", "unexpected error: {:?}", err);
                    assert_eq!(err.exit_code, EXIT_STATE);
                    stale += 1;
                }
            }
        }
        assert_eq!(successes.len(), 1);
        assert_eq!(stale, thread_count - 1);
        let (winner, published) = &successes[0];
        assert_eq!(published.revision.revision, "rev-000001");
        assert_eq!(published.revision.operation["index"], *winner);
        let head = store.head().unwrap();
        assert_eq!(head.sequence, 1);
        assert_eq!(head.head.as_deref(), Some("rev-000001"));
        let ancestry = store.active_ancestry().unwrap();
        assert_eq!(ancestry.len(), 1);
        assert_eq!(ancestry[0].operation["index"], *winner);
        assert_eq!(fs::read_dir(store.root().join("records")).unwrap().count(), 1);
        assert_eq!(fs::read_dir(store.root().join("blends")).unwrap().count(), 1);
        assert!(store.pending_requests().unwrap().is_empty());
    }

    #[test]
    fn concurrent_same_request_returns_one_revision_and_deduplicates() {
        let home = TempHome::new("same-race");
        let config = home.config();
        let store = HistoryStore::open(&config, "race").unwrap();
        let mut handles = Vec::new();
        for index in 0..4u64 {
            let thread_config = home.config();
            let staged = home.stage(&format!("same-{index}.blend"), b"same-blend");
            handles.push(thread::spawn(move || {
                let store = HistoryStore::open(&thread_config, "race").unwrap();
                let request = PublishRequest::new(
                    "same-request",
                    ExpectedHead::initial(),
                    staged,
                    json!({ "kind": "same" }),
                    json!({ "complete": true }),
                );
                let lock = acquire_writer_lock(&thread_config, "race", Some(10_000)).unwrap();
                store.publish(&lock, request)
            }));
        }
        let mut results = Vec::new();
        for handle in handles {
            results.push(handle.join().unwrap().unwrap());
        }
        assert_eq!(
            results.iter().filter(|result| result.deduplicated).count(),
            3
        );
        assert_eq!(
            results.iter().filter(|result| !result.deduplicated).count(),
            1
        );
        for result in &results {
            assert_eq!(result.revision.revision, "rev-000001");
            assert_eq!(result.revision.sequence, 1);
        }
        assert_eq!(store.head().unwrap().sequence, 1);
        assert_eq!(fs::read_dir(store.root().join("records")).unwrap().count(), 1);
        assert_eq!(fs::read_dir(store.root().join("blends")).unwrap().count(), 1);
        assert!(store.pending_requests().unwrap().is_empty());
    }

    #[test]
    fn interrupted_publication_never_promotes_orphans_and_retries_cleanly() {
        let home = TempHome::new("crash");
        let config = home.config();
        let store = HistoryStore::open(&config, "default").unwrap();
        let expected = ExpectedHead::initial();
        let operation = json!({ "kind": "crash.before_head" });
        let inspection = json!({ "parts": [], "complete": true });
        let gaps = Vec::new();
        let intent = RequestIntent {
            request_id: "req-crash".into(),
            expected: expected.clone(),
            operation: operation.clone(),
            gaps: gaps.clone(),
            started_at_unix_ms: 1,
        };
        store.write_intent(&intent).unwrap();
        let orphan_revision = "rev-000001";
        fs::create_dir_all(store.blends_dir()).unwrap();
        fs::create_dir_all(store.records_dir()).unwrap();
        fs::write(store.blend_file_path(orphan_revision), b"orphan-blend").unwrap();
        let orphan_record = RevisionRecord {
            schema: SCHEMA_REVISION.into(),
            session: "default".into(),
            revision: orphan_revision.into(),
            parent: None,
            branch: "main".into(),
            sequence: 1,
            request_id: "req-crash".into(),
            base: expected.clone(),
            blend: format!("blends/{orphan_revision}.blend"),
            blend_bytes: 12,
            operation: operation.clone(),
            inspection: inspection.clone(),
            gaps: gaps.clone(),
            recorded_at_unix_ms: 1,
        };
        write_new_file(
            &store.record_path(orphan_revision),
            &pretty_json(&orphan_record.to_value()).unwrap(),
        )
        .unwrap();
        fs::write(store.root().join(".head.json.tmp-abandoned"), b"{broken").unwrap();

        assert_eq!(store.head().unwrap().head, None);
        assert_eq!(store.revision(orphan_revision).unwrap_err().code, "REVISION_NOT_FOUND");
        let pending = store.pending_requests().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].request_id, "req-crash");

        let staged = home.stage("fresh.blend", b"fresh-bytes");
        let published = publish(
            &config,
            &store,
            PublishRequest::new("req-crash", expected.clone(), staged.clone(), operation.clone(), inspection.clone()),
        )
        .unwrap();
        assert!(!published.deduplicated);
        assert_eq!(published.revision.revision, "rev-000001-2");
        assert_ne!(published.revision.revision, orphan_revision);
        assert_eq!(published.head.sequence, 1);
        assert_eq!(
            fs::read(store.blend_path(&published.revision.revision).unwrap()).unwrap(),
            b"fresh-bytes"
        );
        assert_eq!(
            fs::read(store.blend_file_path(orphan_revision)).unwrap(),
            b"orphan-blend"
        );
        assert_eq!(store.revision(orphan_revision).unwrap_err().code, "REVISION_NOT_FOUND");
        let ancestry = store.active_ancestry().unwrap();
        assert_eq!(ids(&ancestry), vec![published.revision.revision.clone()]);
        assert!(store.pending_requests().unwrap().is_empty());

        store.write_intent(&intent).unwrap();
        let record_count = fs::read_dir(store.records_dir()).unwrap().count();
        let blend_count = fs::read_dir(store.blends_dir()).unwrap().count();
        let retry = publish(
            &config,
            &store,
            PublishRequest::new("req-crash", expected.clone(), staged.clone(), operation.clone(), inspection.clone()),
        )
        .unwrap();
        assert!(retry.deduplicated);
        assert_eq!(retry.revision, published.revision);
        assert_eq!(retry.head.sequence, 1);
        assert_eq!(fs::read_dir(store.records_dir()).unwrap().count(), record_count);
        assert_eq!(fs::read_dir(store.blends_dir()).unwrap().count(), blend_count);
        assert!(store.pending_requests().unwrap().is_empty());

        let moved = HistoryStore::open(&config, "moved").unwrap();
        let moved_expected = ExpectedHead::initial();
        moved
            .write_intent(&RequestIntent {
                request_id: "req-old".into(),
                expected: moved_expected.clone(),
                operation: json!({ "kind": "old" }),
                gaps: vec![],
                started_at_unix_ms: 1,
            })
            .unwrap();
        let err = publish(
            &config,
            &moved,
            PublishRequest::new(
                "req-new",
                moved_expected.clone(),
                home.stage("moved-1.blend", b"moved-1"),
                json!({ "kind": "new" }),
                json!({ "parts": [] }),
            ),
        )
        .unwrap_err();
        assert_eq!(err.code, "REQUEST_PENDING");
        assert_eq!(err.exit_code, EXIT_STATE);
        assert_eq!(moved.head().unwrap().sequence, 0);
        let discarded = {
            let lock = acquire_writer_lock(&config, "moved", Some(10_000)).unwrap();
            moved.discard_intent(&lock, "req-old").unwrap()
        };
        assert!(discarded);
        assert!(moved.pending_requests().unwrap().is_empty());
        let first = publish(
            &config,
            &moved,
            PublishRequest::new(
                "req-new",
                moved_expected.clone(),
                home.stage("moved-1.blend", b"moved-1"),
                json!({ "kind": "new" }),
                json!({ "parts": [] }),
            ),
        )
        .unwrap();
        assert_eq!(first.head.sequence, 1);

        moved
            .write_intent(&RequestIntent {
                request_id: "req-old".into(),
                expected: moved_expected.clone(),
                operation: json!({ "kind": "old" }),
                gaps: vec![],
                started_at_unix_ms: 1,
            })
            .unwrap();
        let err = publish(
            &config,
            &moved,
            PublishRequest::new(
                "req-old",
                moved_expected,
                home.stage("moved-old.blend", b"moved-old"),
                json!({ "kind": "old" }),
                json!({ "parts": [] }),
            ),
        )
        .unwrap_err();
        assert_eq!(err.code, "REQUEST_INTERRUPTED");
        assert!(err.uncertain);
        assert_eq!(err.exit_code, EXIT_UNCERTAIN);
        assert_eq!(moved.head().unwrap().sequence, 1);
        assert_eq!(moved.head().unwrap().head.as_deref(), Some("rev-000001"));
        let err = publish(
            &config,
            &moved,
            PublishRequest::new(
                "req-next",
                first.head.expected(),
                home.stage("moved-next.blend", b"moved-next"),
                json!({ "kind": "next" }),
                json!({ "parts": [] }),
            ),
        )
        .unwrap_err();
        assert_eq!(err.code, "REQUEST_PENDING");
        let next = moved
            .publish_with_lock(PublishRequest::new(
                "req-next",
                first.head.expected(),
                home.stage("moved-next.blend", b"moved-next"),
                json!({ "kind": "next" }),
                json!({ "parts": [] }),
            ))
            .unwrap_err();
        assert_eq!(next.code, "REQUEST_PENDING");
        let lock = acquire_writer_lock(&config, "moved", Some(10_000)).unwrap();
        assert!(moved.discard_intent(&lock, "req-old").unwrap());
        let published = moved
            .publish(
                &lock,
                PublishRequest::new(
                    "req-next",
                    first.head.expected(),
                    home.stage("moved-next.blend", b"moved-next"),
                    json!({ "kind": "next" }),
                    json!({ "parts": [] }),
                ),
            )
            .unwrap();
        assert_eq!(published.head.sequence, 2);
    }

    #[test]
    fn begin_request_persists_intent_before_mutation_and_discard_reconciles() {
        let home = TempHome::new("begin");
        let config = home.config();
        let store = HistoryStore::open(&config, "default").unwrap();
        assert_eq!(ExpectedHead::new("main", None, 0), ExpectedHead::initial());
        let lock = acquire_writer_lock(&config, "default", Some(10_000)).unwrap();
        let intent = store
            .begin_request(
                &lock,
                BeginRequest::new(
                    "req-edit",
                    ExpectedHead::initial(),
                    json!({ "kind": "chair.edit" }),
                ),
            )
            .unwrap();
        assert_eq!(intent.request_id, "req-edit");
        assert_eq!(intent.expected, ExpectedHead::initial());
        assert!(store.head().unwrap().head.is_none());
        let pending = store.pending_requests().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].request_id, "req-edit");

        let again = store
            .begin_request(
                &lock,
                BeginRequest::new(
                    "req-edit",
                    ExpectedHead::initial(),
                    json!({ "kind": "chair.edit" }),
                ),
            )
            .unwrap();
        assert_eq!(again, intent);
        let err = store
            .begin_request(
                &lock,
                BeginRequest::new(
                    "req-edit",
                    ExpectedHead::initial(),
                    json!({ "kind": "other" }),
                ),
            )
            .unwrap_err();
        assert_eq!(err.code, "REQUEST_CONFLICT");
        let err = store
            .begin_request(
                &lock,
                BeginRequest::new(
                    "req-other",
                    ExpectedHead::initial(),
                    json!({ "kind": "other" }),
                ),
            )
            .unwrap_err();
        assert_eq!(err.code, "REQUEST_PENDING");

        let staged = home.stage("edited.blend", b"edited");
        let published = store
            .publish(
                &lock,
                PublishRequest::new(
                    "req-edit",
                    ExpectedHead::initial(),
                    staged,
                    json!({ "kind": "chair.edit" }),
                    json!({ "parts": ["seat"] }),
                ),
            )
            .unwrap();
        assert!(!published.deduplicated);
        assert_eq!(published.head.sequence, 1);
        assert!(store.pending_requests().unwrap().is_empty());

        let err = store
            .begin_request(
                &lock,
                BeginRequest::new(
                    "req-edit",
                    ExpectedHead::initial(),
                    json!({ "kind": "chair.edit" }),
                ),
            )
            .unwrap_err();
        assert_eq!(err.code, "REQUEST_COMMITTED");
        assert_eq!(
            err.details.unwrap()["revision"],
            published.revision.revision
        );

        store
            .write_intent(&RequestIntent {
                request_id: "req-stale".into(),
                expected: published.head.expected(),
                operation: json!({ "kind": "x" }),
                gaps: vec![],
                started_at_unix_ms: 1,
            })
            .unwrap();
        assert_eq!(store.pending_requests().unwrap().len(), 1);
        assert!(store.discard_intent(&lock, "req-stale").unwrap());
        assert!(!store.discard_intent(&lock, "req-stale").unwrap());
        assert!(store.pending_requests().unwrap().is_empty());

        store
            .write_intent(&RequestIntent {
                request_id: "req-edit".into(),
                expected: ExpectedHead::initial(),
                operation: json!({ "kind": "chair.edit" }),
                gaps: vec![],
                started_at_unix_ms: 1,
            })
            .unwrap();
        assert!(!store.discard_intent(&lock, "req-edit").unwrap());
        assert!(!store.intent_path("req-edit").exists());
    }

    #[test]
    fn gaps_distinguish_external_and_native_sources() {
        let home = TempHome::new("gaps");
        let config = home.config();
        let store = HistoryStore::open(&config, "default").unwrap();
        let mut import = PublishRequest::new(
            "req-import",
            ExpectedHead::initial(),
            home.stage("import.blend", b"external-blend"),
            json!({ "kind": "import", "path": "chair.blend" }),
            json!({ "parts": ["seat"], "complete": true }),
        );
        import.gaps = vec![Gap::external("scene imported from chair.blend")];
        let base = publish(&config, &store, import).unwrap();
        let raw: Value =
            serde_json::from_slice(&fs::read(store.record_path(&base.revision.revision)).unwrap())
                .unwrap();
        assert_eq!(raw["schema"], SCHEMA_REVISION);
        assert_eq!(raw["gaps"][0]["kind"], "external");
        assert_eq!(raw["parent"], Value::Null);
        assert_eq!(raw["base"]["sequence"], 0);

        let mut native = PublishRequest::new(
            "req-native",
            base.head.expected(),
            home.stage("native.blend", b"native-blend"),
            json!({ "kind": "native.edit", "outside_bk": true }),
            json!({ "parts": ["seat"], "complete": true }),
        );
        native.gaps = vec![Gap::new(GapKind::Native, None)];
        let edited = publish(&config, &store, native).unwrap();
        let raw_native: Value = serde_json::from_slice(
            &fs::read(store.record_path(&edited.revision.revision)).unwrap(),
        )
        .unwrap();
        assert_eq!(raw_native["gaps"][0]["kind"], "native");
        assert!(raw_native["gaps"][0].get("detail").is_none());

        let ancestry = store.active_ancestry().unwrap();
        assert_eq!(ancestry.len(), 2);
        assert_eq!(ancestry[0].gaps[0].kind, GapKind::External);
        assert_eq!(
            ancestry[0].gaps[0].detail.as_deref(),
            Some("scene imported from chair.blend")
        );
        assert_eq!(ancestry[1].gaps, vec![Gap::new(GapKind::Native, None)]);
        assert_eq!(
            store.revision(&edited.revision.revision).unwrap().inspection,
            json!({ "parts": ["seat"], "complete": true })
        );
        assert_eq!(
            store.revision(&edited.revision.revision).unwrap().operation,
            json!({ "kind": "native.edit", "outside_bk": true })
        );
    }

    #[test]
    fn validates_inputs_staged_files_and_stale_components() {
        let home = TempHome::new("inputs");
        let config = home.config();
        let store = HistoryStore::open(&config, "default").unwrap();
        let expected = ExpectedHead::initial();
        let staged = home.stage("valid.blend", b"blend");

        let err = publish(
            &config,
            &store,
            PublishRequest::new("req-op", expected.clone(), staged.clone(), json!([1, 2]), json!({})),
        )
        .unwrap_err();
        assert_eq!(err.code, "INVALID_OPERATION");
        assert_eq!(err.exit_code, EXIT_USAGE);
        let err = publish(
            &config,
            &store,
            PublishRequest::new(
                "req-insp",
                expected.clone(),
                staged.clone(),
                json!({ "kind": "x" }),
                json!("not-object"),
            ),
        )
        .unwrap_err();
        assert_eq!(err.code, "INVALID_INSPECTION");

        let missing = home.path.join("missing.blend");
        let err = publish(
            &config,
            &store,
            PublishRequest::new("req-missing", expected.clone(), missing, json!({ "kind": "x" }), json!({})),
        )
        .unwrap_err();
        assert_eq!(err.code, "NOT_FOUND");
        assert_eq!(err.exit_code, EXIT_NOT_FOUND);
        let directory = home.path.join("blend-dir");
        fs::create_dir_all(&directory).unwrap();
        let err = publish(
            &config,
            &store,
            PublishRequest::new("req-dir", expected.clone(), directory, json!({ "kind": "x" }), json!({})),
        )
        .unwrap_err();
        assert_eq!(err.code, "INVALID_STAGED_FILE");
        assert_eq!(store.head().unwrap().sequence, 0);
        assert!(!store.root().join("records").exists());
        assert!(!store.root().join("blends").exists());
        assert!(store.pending_requests().unwrap().is_empty());

        assert_eq!(store.revision("rev-999999").unwrap_err().code, "REVISION_NOT_FOUND");
        assert_eq!(store.blend_path("rev-999999").unwrap_err().code, "REVISION_NOT_FOUND");
        let mut bad_head = expected.clone();
        bad_head.head = Some("../escape".into());
        let err = publish(
            &config,
            &store,
            PublishRequest::new("req-bad-head", bad_head, staged.clone(), json!({ "kind": "x" }), json!({})),
        )
        .unwrap_err();
        assert_eq!(err.code, "INVALID_ARGUMENT");

        let published = publish(
            &config,
            &store,
            PublishRequest::new("req-ok", expected, staged.clone(), json!({ "kind": "x" }), json!({})),
        )
        .unwrap();
        let mut wrong_branch = published.head.expected();
        wrong_branch.branch = "missing".into();
        let err = publish(
            &config,
            &store,
            PublishRequest::new("req-wrong-branch", wrong_branch, staged.clone(), json!({ "kind": "x" }), json!({})),
        )
        .unwrap_err();
        assert_eq!(err.code, "STALE_HEAD");
        assert_eq!(err.exit_code, EXIT_STATE);
        let mut wrong_head = published.head.expected();
        wrong_head.head = Some("rev-000000".into());
        let err = publish(
            &config,
            &store,
            PublishRequest::new("req-wrong-head", wrong_head, staged.clone(), json!({ "kind": "x" }), json!({})),
        )
        .unwrap_err();
        assert_eq!(err.code, "STALE_HEAD");
        let mut wrong_sequence = published.head.expected();
        wrong_sequence.sequence = 0;
        let err = publish(
            &config,
            &store,
            PublishRequest::new("req-wrong-seq", wrong_sequence, staged, json!({ "kind": "x" }), json!({})),
        )
        .unwrap_err();
        assert_eq!(err.code, "STALE_HEAD");
        assert_eq!(store.head().unwrap().sequence, 1);
    }
}
