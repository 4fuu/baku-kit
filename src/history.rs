use crate::runtime::protocol::{BkError, EXIT_ERROR, EXIT_NOT_FOUND};
use crate::runtime::{io_error, validate_session_name, Config, WriterLock};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const SCHEMA_HEAD: &str = "bk.history.head/1";
pub const SCHEMA_REVISION: &str = "bk.history.revision/1";
pub const SCHEMA_INTENT: &str = "bk.history.intent/1";
pub const DEFAULT_BRANCH: &str = "main";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    #[cfg(test)]
    pub fn initial() -> Self {
        Self {
            branch: DEFAULT_BRANCH.to_string(),
            head: None,
            sequence: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    pub session: String,
    pub branch: String,
    pub head: Option<String>,
    pub sequence: u64,
    pub branches: BTreeMap<String, String>,
}

impl Head {
    pub fn expected(&self) -> ExpectedHead {
        ExpectedHead::new(&self.branch, self.head.clone(), self.sequence)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GapKind {
    /// External input such as an imported .blend or asset that bk cannot replay.
    External,
    /// An out-of-band native edit that requires explicit reconciliation.
    Native,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gap {
    pub kind: GapKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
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
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    fn validate(&self, session: &str, expected_revision: &str, path: &Path) -> Result<(), BkError> {
        let context = format!("revision record {}", path.display());
        let bad = |reason: &str| corrupt(format!("{context} {reason}"));
        if self.schema != SCHEMA_REVISION
            || self.session != session
            || self.revision != expected_revision
        {
            return Err(bad("has a mismatched schema, session or revision"));
        }
        if !valid_revision_id(&self.revision)
            || self
                .parent
                .as_deref()
                .is_some_and(|parent| !valid_revision_id(parent))
            || !valid_branch_name(&self.branch)
            || !valid_request_id(&self.request_id)
            || self.blend != format!("blends/{expected_revision}.blend")
        {
            return Err(bad("has an invalid identifier or blend path"));
        }
        if self.parent != self.base.head
            || self.branch != self.base.branch
            || self.base.sequence.checked_add(1) != Some(self.sequence)
        {
            return Err(bad("does not match its recorded base state"));
        }
        if !self.operation.is_object() || !self.inspection.is_object() {
            return Err(bad("has non-object operation or inspection evidence"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequestIntent {
    pub request_id: String,
    pub expected: ExpectedHead,
    pub operation: Value,
    pub gaps: Vec<Gap>,
    pub started_at_unix_ms: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct IntentFile {
    schema: String,
    session: String,
    #[serde(flatten)]
    intent: RequestIntent,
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
pub struct BeginRequest {
    pub request_id: String,
    pub expected: ExpectedHead,
    pub operation: Value,
    pub gaps: Vec<Gap>,
}

impl BeginRequest {
    pub fn new(request_id: impl Into<String>, expected: ExpectedHead, operation: Value) -> Self {
        Self {
            request_id: request_id.into(),
            expected,
            operation,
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
    session: String,
    root: PathBuf,
}

impl HistoryStore {
    pub fn open(config: &Config, session: &str) -> Result<Self, BkError> {
        validate_session_name(session)?;
        Ok(Self {
            session: session.to_string(),
            root: config.home.join("scenes").join(session),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn head_path(&self) -> PathBuf {
        self.root.join("head.json")
    }

    pub fn head(&self) -> Result<Head, BkError> {
        Ok(self.read_head()?.to_head())
    }

    pub fn revision(&self, revision: &str) -> Result<RevisionRecord, BkError> {
        let stored = self.read_head()?;
        self.committed_record(&stored, revision)
    }

    pub fn blend_path(&self, revision: &str) -> Result<PathBuf, BkError> {
        let record = self.committed_record(&self.read_head()?, revision)?;
        Ok(self.root.join(record.blend))
    }

    #[cfg(test)]
    fn request_revision(&self, request_id: &str) -> Result<Option<RevisionRecord>, BkError> {
        validate_request_id(request_id)?;
        let stored = self.read_head()?;
        match stored.requests.get(request_id) {
            Some(revision) => Ok(Some(self.load_record_file(revision)?)),
            None => Ok(None),
        }
    }

    pub fn pending_requests(&self) -> Result<Vec<RequestIntent>, BkError> {
        let stored = self.read_head()?;
        self.pending_for_head(&stored)
    }

    pub fn active_ancestry(&self) -> Result<Vec<RevisionRecord>, BkError> {
        let stored = self.read_head()?;
        match &stored.head {
            Some(head) => self.collect_ancestry(&stored, head),
            None => Ok(Vec::new()),
        }
    }

    #[cfg(test)]
    fn ancestry_of(&self, revision: &str) -> Result<Vec<RevisionRecord>, BkError> {
        let stored = self.read_head()?;
        let record = self.committed_record(&stored, revision)?;
        self.collect_ancestry(&stored, &record.revision)
    }

    pub fn begin_request(
        &self,
        _lock: &WriterLock,
        request: BeginRequest,
    ) -> Result<RequestIntent, BkError> {
        validate_request_id(&request.request_id)?;
        validate_expected_input(&request.expected)?;
        require_object("Operation", &request.operation, "INVALID_OPERATION")?;
        let stored = self.read_head()?;
        if let Some(revision) = stored.requests.get(&request.request_id) {
            let existing = self.load_record_file(revision)?;
            ensure_committed_matches(
                &existing,
                &request.request_id,
                &request.expected,
                &request.operation,
                &request.gaps,
            )?;
            return Err(BkError::state(
                "REQUEST_COMMITTED",
                format!("Request '{}' is already committed as revision '{}'.", request.request_id, existing.revision),
            )
            .fix_hint("Use the committed revision; start a new operation with a new request ID for further edits.")
            .details(json!({ "request_id": &request.request_id, "revision": &existing.revision })));
        }
        if let Some(intent) = self.read_intent_if_exists(&request.request_id)? {
            ensure_intent_matches(
                &intent,
                &request.request_id,
                &request.expected,
                &request.operation,
                &request.gaps,
            )?;
            if !stored.matches(&intent.expected) {
                return Err(interrupted_error(&request.request_id, &intent, &stored));
            }
            self.ensure_idle(&stored, Some(&request.request_id))?;
            return Ok(intent);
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

    pub fn discard_intent(&self, _lock: &WriterLock, request_id: &str) -> Result<bool, BkError> {
        validate_request_id(request_id)?;
        let stored = self.read_head()?;
        if stored.requests.contains_key(request_id) {
            self.remove_intent_if_exists(request_id);
            return Ok(false);
        }
        let path = self.intent_path(request_id);
        match fs::remove_file(&path) {
            Ok(()) => {
                sync_dir(&self.intents_dir())?;
                Ok(true)
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(io_context("remove history intent", &path, err)),
        }
    }

    pub fn publish(
        &self,
        _lock: &WriterLock,
        request: PublishRequest,
    ) -> Result<PublishedRevision, BkError> {
        validate_request_id(&request.request_id)?;
        validate_expected_input(&request.expected)?;
        require_object("Operation", &request.operation, "INVALID_OPERATION")?;
        require_object(
            "Inspection evidence",
            &request.inspection,
            "INVALID_INSPECTION",
        )?;
        let stored = self.read_head()?;
        if let Some(revision) = stored.requests.get(&request.request_id) {
            let existing = self.load_record_file(revision)?;
            ensure_committed_matches(
                &existing,
                &request.request_id,
                &request.expected,
                &request.operation,
                &request.gaps,
            )?;
            self.remove_intent_if_exists(&request.request_id);
            return Ok(PublishedRevision {
                revision: existing,
                head: stored.to_head(),
                deduplicated: true,
            });
        }
        let intent = self.read_intent_if_exists(&request.request_id)?;
        if let Some(intent) = &intent {
            ensure_intent_matches(
                intent,
                &request.request_id,
                &request.expected,
                &request.operation,
                &request.gaps,
            )?;
            if !stored.matches(&intent.expected) {
                return Err(interrupted_error(&request.request_id, intent, &stored));
            }
        }
        self.ensure_idle(&stored, Some(&request.request_id))?;
        self.check_expected(&stored, &request.expected)?;
        validate_staged(&request.staged_blend)?;
        if intent.is_none() {
            self.write_intent(&RequestIntent {
                request_id: request.request_id.clone(),
                expected: request.expected.clone(),
                operation: request.operation.clone(),
                gaps: request.gaps.clone(),
                started_at_unix_ms: now_unix_ms(),
            })?;
        }
        let sequence = next_sequence(stored.sequence)?;
        let revision = self.next_revision_id(sequence, &stored);
        let blends_dir = self.blends_dir();
        fs::create_dir_all(&blends_dir)
            .map_err(|err| io_context("create history blends directory", &blends_dir, err))?;
        let blend_rel = format!("blends/{revision}.blend");
        let blend_bytes = copy_blend_immutable(&request.staged_blend, &self.root.join(&blend_rel))?;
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
        let records_dir = self.records_dir();
        fs::create_dir_all(&records_dir)
            .map_err(|err| io_context("create history records directory", &records_dir, err))?;
        write_new_file(&self.record_path(&revision), &pretty_json(&record)?)?;
        let mut next = stored;
        next.branch = request.expected.branch;
        next.head = Some(revision.clone());
        next.sequence = sequence;
        next.branches.insert(next.branch.clone(), revision.clone());
        next.requests.insert(request.request_id.clone(), revision);
        self.write_head(&next)?;
        self.remove_intent_if_exists(&request.request_id);
        Ok(PublishedRevision {
            revision: record,
            head: next.to_head(),
            deduplicated: false,
        })
    }

    pub fn restore(&self, _lock: &WriterLock, request: RestoreRequest) -> Result<Head, BkError> {
        validate_expected_input(&request.expected)?;
        let stored = self.read_head()?;
        self.ensure_idle(&stored, None)?;
        self.check_expected(&stored, &request.expected)?;
        let target = request.revision.as_str();
        if !valid_revision_id(target) || !stored.is_committed_revision(target) {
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
        if !self
            .collect_ancestry(&stored, &current_head)?
            .iter()
            .any(|record| record.revision == target)
        {
            return Err(BkError::state(
                "INVALID_RESTORE",
                format!(
                    "Revision '{target}' is not in the active ancestry of head '{current_head}'."
                ),
            )
            .fix_hint("Restore only an ancestor of the current head.")
            .details(json!({ "head": &current_head, "revision": target })));
        }
        let mut next = stored;
        next.head = Some(target.to_string());
        next.sequence = next_sequence(next.sequence)?;
        next.branches
            .insert(next.branch.clone(), target.to_string());
        self.write_head(&next)?;
        Ok(next.to_head())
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
                if !valid_revision_id(revision) || !stored.is_committed_revision(revision) {
                    return Err(revision_not_found(revision));
                }
                let _ = self.load_record_file(revision)?;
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
        let mut next = stored;
        next.branch = request.name.clone();
        next.head = Some(base_revision.clone());
        next.sequence = next_sequence(next.sequence)?;
        next.branches.insert(request.name, base_revision);
        self.write_head(&next)?;
        Ok(next.to_head())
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
        let target = stored.branches.get(&request.branch).cloned().ok_or_else(|| {
            BkError::new("BRANCH_NOT_FOUND", format!("Branch '{}' does not exist.", request.branch), EXIT_NOT_FOUND)
                .details(json!({ "branch": &request.branch, "branches": stored.branches.keys().collect::<Vec<_>>() }))
        })?;
        if stored.branch == request.branch && stored.head.as_deref() == Some(target.as_str()) {
            return Ok(stored.to_head());
        }
        let _ = self.load_record_file(&target)?;
        let mut next = stored;
        next.branch = request.branch;
        next.head = Some(target);
        next.sequence = next_sequence(next.sequence)?;
        self.write_head(&next)?;
        Ok(next.to_head())
    }

    fn pending_for_head(&self, stored: &StoredHead) -> Result<Vec<RequestIntent>, BkError> {
        let dir = self.intents_dir();
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(io_context("read history intents", &dir, err)),
        };
        let mut intents = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|err| io_context("read history intents", &dir, err))?;
            let path = entry.path();
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if !path.is_file() || name.starts_with('.') || !name.ends_with(".json") {
                continue;
            }
            let request_id = &name[..name.len() - ".json".len()];
            if !valid_request_id(request_id) || stored.requests.contains_key(request_id) {
                continue;
            }
            intents.push(self.read_intent_file(&path, request_id)?);
        }
        intents.sort_by(|left, right| {
            (left.started_at_unix_ms, &left.request_id)
                .cmp(&(right.started_at_unix_ms, &right.request_id))
        });
        Ok(intents)
    }

    fn ensure_idle(
        &self,
        stored: &StoredHead,
        allowed_request: Option<&str>,
    ) -> Result<(), BkError> {
        let blocking: Vec<_> = self
            .pending_for_head(stored)?
            .into_iter()
            .filter(|intent| Some(intent.request_id.as_str()) != allowed_request)
            .collect();
        if blocking.is_empty() {
            return Ok(());
        }
        Err(BkError::state(
            "REQUEST_PENDING",
            format!("Session has {} unresolved interrupted request(s); reconcile or discard before continuing.", blocking.len()),
        )
        .fix_hint("Retry the interrupted request against the head, or discard its intent after reconciling the session.")
        .details(json!({
            "pending": blocking.iter().map(|intent| json!({ "request_id": &intent.request_id, "base": &intent.expected })).collect::<Vec<_>>(),
            "head": summary(stored),
        })))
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
        .details(json!({ "expected": expected, "actual": summary(stored) })))
    }

    fn committed_record(
        &self,
        stored: &StoredHead,
        revision: &str,
    ) -> Result<RevisionRecord, BkError> {
        if !valid_revision_id(revision) || !stored.is_committed_revision(revision) {
            return Err(revision_not_found(revision));
        }
        self.load_record_file(revision)
    }

    fn load_record_file(&self, revision: &str) -> Result<RevisionRecord, BkError> {
        let path = self.record_path(revision);
        let bytes = fs::read(&path).map_err(|err| {
            if err.kind() == io::ErrorKind::NotFound {
                corrupt(format!(
                    "Committed revision '{revision}' is missing record {}",
                    path.display()
                ))
            } else {
                io_context("read revision record", &path, err)
            }
        })?;
        let record: RevisionRecord = parse_json(&bytes, &path)?;
        record.validate(&self.session, revision, &path)?;
        Ok(record)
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
            if !valid_revision_id(&revision) || !stored.is_committed_revision(&revision) {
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

    fn read_head(&self) -> Result<StoredHead, BkError> {
        let path = self.head_path();
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Ok(StoredHead::empty(&self.session))
            }
            Err(err) => return Err(io_context("read history head", &path, err)),
        };
        let stored: StoredHead = parse_json(&bytes, &path)?;
        stored.validate(&self.session, &path)?;
        Ok(stored)
    }

    fn write_head(&self, stored: &StoredHead) -> Result<(), BkError> {
        write_atomic(&self.root, &self.head_path(), &pretty_json(stored)?)
    }

    fn read_intent_if_exists(&self, request_id: &str) -> Result<Option<RequestIntent>, BkError> {
        let path = self.intent_path(request_id);
        match fs::read(&path) {
            Ok(bytes) => {
                let file: IntentFile = parse_json(&bytes, &path)?;
                self.validate_intent_file(file, request_id, &path).map(Some)
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(io_context("read history intent", &path, err)),
        }
    }

    fn read_intent_file(&self, path: &Path, request_id: &str) -> Result<RequestIntent, BkError> {
        let bytes = fs::read(path).map_err(|err| io_context("read history intent", path, err))?;
        let file: IntentFile = parse_json(&bytes, path)?;
        self.validate_intent_file(file, request_id, path)
    }

    fn validate_intent_file(
        &self,
        file: IntentFile,
        request_id: &str,
        path: &Path,
    ) -> Result<RequestIntent, BkError> {
        let context = format!("history intent {}", path.display());
        if file.schema != SCHEMA_INTENT || file.session != self.session {
            return Err(corrupt(format!(
                "{context} has an invalid schema or session"
            )));
        }
        let intent = file.intent;
        if intent.request_id != request_id || !valid_request_id(&intent.request_id) {
            return Err(corrupt(format!("{context} has a mismatched request id")));
        }
        if !valid_branch_name(&intent.expected.branch)
            || intent
                .expected
                .head
                .as_deref()
                .is_some_and(|head| !valid_revision_id(head))
            || !intent.operation.is_object()
        {
            return Err(corrupt(format!(
                "{context} has an invalid expected base or operation"
            )));
        }
        Ok(intent)
    }

    fn write_intent(&self, intent: &RequestIntent) -> Result<(), BkError> {
        let file = IntentFile {
            schema: SCHEMA_INTENT.to_string(),
            session: self.session.clone(),
            intent: intent.clone(),
        };
        write_atomic(
            &self.intents_dir(),
            &self.intent_path(&intent.request_id),
            &pretty_json(&file)?,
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
            if !stored.is_committed_revision(&candidate)
                && !self.blend_file_path(&candidate).exists()
                && !self.record_path(&candidate).exists()
            {
                return candidate;
            }
            suffix += 1;
        }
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredHead {
    schema: String,
    session: String,
    branch: String,
    head: Option<String>,
    sequence: u64,
    branches: BTreeMap<String, String>,
    requests: BTreeMap<String, String>,
}

impl StoredHead {
    fn empty(session: &str) -> Self {
        Self {
            schema: SCHEMA_HEAD.to_string(),
            session: session.to_string(),
            branch: DEFAULT_BRANCH.to_string(),
            head: None,
            sequence: 0,
            branches: BTreeMap::new(),
            requests: BTreeMap::new(),
        }
    }
    fn matches(&self, expected: &ExpectedHead) -> bool {
        self.branch == expected.branch
            && self.head == expected.head
            && self.sequence == expected.sequence
    }
    fn to_head(&self) -> Head {
        Head {
            session: self.session.clone(),
            branch: self.branch.clone(),
            head: self.head.clone(),
            sequence: self.sequence,
            branches: self.branches.clone(),
        }
    }
    fn is_committed_revision(&self, revision: &str) -> bool {
        self.requests.values().any(|value| value == revision)
    }
    fn validate(&self, session: &str, path: &Path) -> Result<(), BkError> {
        let context = format!("history head {}", path.display());
        if self.schema != SCHEMA_HEAD {
            return Err(corrupt(format!(
                "{context} has unsupported schema; expected {SCHEMA_HEAD}"
            )));
        }
        if self.session != session {
            return Err(corrupt(format!("{context} belongs to a different session")));
        }
        if !valid_branch_name(&self.branch) {
            return Err(corrupt(format!("{context} has an invalid branch name")));
        }
        if self
            .head
            .as_deref()
            .is_some_and(|head| !valid_revision_id(head))
        {
            return Err(corrupt(format!("{context} has an invalid head revision")));
        }
        let mut revisions = BTreeSet::new();
        for (request_id, revision) in &self.requests {
            if !valid_request_id(request_id)
                || !valid_revision_id(revision)
                || !revisions.insert(revision.clone())
            {
                return Err(corrupt(format!("{context} has an invalid request index")));
            }
        }
        for (name, revision) in &self.branches {
            if !valid_branch_name(name) || !revisions.contains(revision) {
                return Err(corrupt(format!(
                    "{context} branch '{name}' does not point to a committed revision"
                )));
            }
        }
        match &self.head {
            Some(head) if self.branches.get(&self.branch) == Some(head) => {}
            Some(_) => {
                return Err(corrupt(format!(
                    "{context} head does not match branch '{}'",
                    self.branch
                )))
            }
            None if self.branches.is_empty() => {}
            None => return Err(corrupt(format!("{context} has branches without a head"))),
        }
        Ok(())
    }
}

fn request_matches(
    expected: &ExpectedHead,
    operation: &Value,
    gaps: &[Gap],
    base: &ExpectedHead,
    recorded_operation: &Value,
    recorded_gaps: &[Gap],
) -> bool {
    expected == base && operation == recorded_operation && gaps == recorded_gaps
}

fn ensure_committed_matches(
    existing: &RevisionRecord,
    request_id: &str,
    expected: &ExpectedHead,
    operation: &Value,
    gaps: &[Gap],
) -> Result<(), BkError> {
    if request_matches(
        expected,
        operation,
        gaps,
        &existing.base,
        &existing.operation,
        &existing.gaps,
    ) {
        Ok(())
    } else {
        Err(request_conflict(
            request_id,
            format!(
                "Request '{request_id}' conflicts with committed revision '{}'.",
                existing.revision
            ),
        ))
    }
}

fn ensure_intent_matches(
    intent: &RequestIntent,
    request_id: &str,
    expected: &ExpectedHead,
    operation: &Value,
    gaps: &[Gap],
) -> Result<(), BkError> {
    if request_matches(
        expected,
        operation,
        gaps,
        &intent.expected,
        &intent.operation,
        &intent.gaps,
    ) {
        Ok(())
    } else {
        Err(request_conflict(
            request_id,
            format!("Pending intent for request '{request_id}' has a different base, operation or gaps."),
        ))
    }
}

fn summary(stored: &StoredHead) -> Value {
    json!({ "branch": &stored.branch, "head": &stored.head, "sequence": stored.sequence })
}

fn parse_json<T: DeserializeOwned>(bytes: &[u8], path: &Path) -> Result<T, BkError> {
    serde_json::from_slice(bytes)
        .map_err(|err| corrupt(format!("Could not parse {}: {err}", path.display())))
}

fn pretty_json<T: Serialize>(value: &T) -> Result<Vec<u8>, BkError> {
    let mut bytes = serde_json::to_vec_pretty(value)
        .map_err(|err| io_error(format!("Could not encode history JSON: {err}")))?;
    bytes.push(b'\n');
    Ok(bytes)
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

fn validate_branch_name(name: &str) -> Result<(), BkError> {
    if valid_branch_name(name) {
        return Ok(());
    }
    Err(
        BkError::usage("INVALID_BRANCH", format!("Invalid branch name '{name}'.")).fix_hint(
            "Use 1-64 ASCII letters, digits, '.', '_' or '-', starting with a letter or digit.",
        ),
    )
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
    if let Some(head) = &expected.head {
        if !valid_revision_id(head) {
            return Err(BkError::usage(
                "INVALID_ARGUMENT",
                format!("Invalid expected head revision '{head}'."),
            ));
        }
    }
    Ok(())
}

fn require_object(label: &str, value: &Value, code: &str) -> Result<(), BkError> {
    if value.is_object() {
        Ok(())
    } else {
        Err(BkError::usage(
            code,
            format!("{label} must be a JSON object."),
        ))
    }
}

fn validate_staged(path: &Path) -> Result<(), BkError> {
    let metadata = fs::metadata(path).map_err(|err| {
        if err.kind() == io::ErrorKind::NotFound {
            BkError::new(
                "NOT_FOUND",
                format!("Staged blend file not found: {}", path.display()),
                EXIT_NOT_FOUND,
            )
            .fix_hint("Save and validate a fresh staged .blend before publishing.")
        } else {
            io_context("inspect staged blend", path, err)
        }
    })?;
    if metadata.is_file() {
        Ok(())
    } else {
        Err(BkError::usage(
            "INVALID_STAGED_FILE",
            format!("Staged blend is not a regular file: {}", path.display()),
        ))
    }
}

fn request_conflict(request_id: &str, message: String) -> BkError {
    BkError::state("REQUEST_CONFLICT", message)
        .fix_hint("Use a new request ID for a different operation, or resend the original request unchanged.")
        .details(json!({ "request_id": request_id }))
}

fn interrupted_error(request_id: &str, intent: &RequestIntent, stored: &StoredHead) -> BkError {
    BkError::uncertain(
        "REQUEST_INTERRUPTED",
        format!("Request '{request_id}' was interrupted and the head moved before publication; reconcile the session before retrying."),
    )
    .details(json!({ "request_id": request_id, "interrupted_base": &intent.expected, "head": summary(stored) }))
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
    current.checked_add(1).ok_or_else(|| {
        BkError::new(
            "SEQUENCE_OVERFLOW",
            "History sequence overflowed.",
            EXIT_ERROR,
        )
    })
}

fn display_head(head: Option<&str>) -> String {
    head.map(|value| format!("'{value}'"))
        .unwrap_or_else(|| "none".to_string())
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn io_context(action: &str, path: &Path, err: io::Error) -> BkError {
    io_error(format!("Could not {action} {}: {err}", path.display()))
}

fn write_new_file(path: &Path, bytes: &[u8]) -> Result<(), BkError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|err| io_context("create immutable history file", path, err))?;
    if let Err(err) = file.write_all(bytes).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(io_error(format!(
            "Could not write immutable history file {}: {err}",
            path.display()
        )));
    }
    if let Some(parent) = path.parent() {
        sync_dir(parent)?;
    }
    Ok(())
}

fn copy_blend_immutable(source_path: &Path, dest_path: &Path) -> Result<u64, BkError> {
    let mut source =
        File::open(source_path).map_err(|err| io_context("open staged blend", source_path, err))?;
    let parent = dest_path.parent().ok_or_else(|| {
        io_error(format!(
            "History blend path has no parent: {}",
            dest_path.display()
        ))
    })?;
    fs::create_dir_all(parent)
        .map_err(|err| io_context("create history blends directory", parent, err))?;
    let mut target = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest_path)
        .map_err(|err| io_context("create immutable blend", dest_path, err))?;
    let result =
        io::copy(&mut source, &mut target).and_then(|bytes| target.sync_all().map(|_| bytes));
    drop(target);
    let bytes = match result {
        Ok(bytes) => bytes,
        Err(err) => {
            let _ = fs::remove_file(dest_path);
            return Err(io_error(format!(
                "Could not write immutable blend {}: {err}",
                dest_path.display()
            )));
        }
    };
    sync_dir(parent)?;
    Ok(bytes)
}

fn write_atomic(dir: &Path, target: &Path, bytes: &[u8]) -> Result<(), BkError> {
    fs::create_dir_all(dir).map_err(|err| io_context("create history directory", dir, err))?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)
        .map_err(|err| io_context("create temporary history file in", dir, err))?;
    temp.write_all(bytes)
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|err| io_context("write history file", target, err))?;
    temp.persist(target).map_err(|err| {
        io_error(format!(
            "Could not replace history file {}: {}",
            target.display(),
            err.error
        ))
    })?;
    sync_dir(dir)
}

fn sync_dir(dir: &Path) -> Result<(), BkError> {
    match File::open(dir).and_then(|file| file.sync_all()) {
        Ok(()) => Ok(()),
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::InvalidInput
                    | io::ErrorKind::Unsupported
                    | io::ErrorKind::PermissionDenied
            ) =>
        {
            Ok(())
        }
        Err(err) => Err(io_context("sync history directory", dir, err)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::acquire_writer_lock;
    use crate::runtime::protocol::{EXIT_STATE, EXIT_UNCERTAIN, EXIT_USAGE};
    use std::thread;
    use tempfile::TempDir;

    fn config_for(home: &TempDir) -> Config {
        Config {
            home: home.path().to_path_buf(),
            runtime_dir: home.path().join("runtime"),
            locks_dir: home.path().join("locks"),
            session_file: home.path().join("session"),
            session_override: None,
            force_no_start: false,
        }
    }

    struct Harness {
        home: TempDir,
        config: Config,
        store: HistoryStore,
    }

    impl Harness {
        fn new(session: &str) -> Self {
            let home = tempfile::tempdir().unwrap();
            let config = config_for(&home);
            let store = HistoryStore::open(&config, session).unwrap();
            Self {
                home,
                config,
                store,
            }
        }
        fn stage(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let dir = self.home.path().join("staging");
            fs::create_dir_all(&dir).unwrap();
            let path = dir.join(name);
            fs::write(&path, bytes).unwrap();
            path
        }
        fn lock(&self) -> WriterLock {
            acquire_writer_lock(&self.config, &self.store.session, Some(10_000)).unwrap()
        }
        fn head(&self) -> Head {
            self.store.head().unwrap()
        }
        fn expected(&self) -> ExpectedHead {
            self.head().expected()
        }
        fn request(
            &self,
            id: &str,
            expected: ExpectedHead,
            bytes: &[u8],
            operation: Value,
        ) -> PublishRequest {
            PublishRequest::new(
                id,
                expected,
                self.stage(&format!("{id}.blend"), bytes),
                operation,
                json!({ "complete": true }),
            )
        }
        fn publish_request(&self, request: PublishRequest) -> Result<PublishedRevision, BkError> {
            let lock = self.lock();
            self.store.publish(&lock, request)
        }
        fn publish_with_expected(
            &self,
            id: &str,
            expected: ExpectedHead,
            bytes: &[u8],
            operation: Value,
        ) -> Result<PublishedRevision, BkError> {
            self.publish_request(self.request(id, expected, bytes, operation))
        }
        fn publish(
            &self,
            id: &str,
            bytes: &[u8],
            operation: Value,
        ) -> Result<PublishedRevision, BkError> {
            self.publish_with_expected(id, self.expected(), bytes, operation)
        }
        fn create_branch(&self, name: &str, from: Option<&str>) -> Result<Head, BkError> {
            let expected = self.expected();
            let request = match from {
                Some(revision) => CreateBranchRequest::from_revision(expected, name, revision),
                None => CreateBranchRequest::new(expected, name),
            };
            let lock = self.lock();
            self.store.create_branch(&lock, request)
        }
        fn switch_branch(&self, branch: &str) -> Result<Head, BkError> {
            let expected = self.expected();
            let lock = self.lock();
            self.store
                .switch_branch(&lock, SwitchBranchRequest::new(expected, branch))
        }
        fn restore(&self, revision: &str) -> Result<Head, BkError> {
            let expected = self.expected();
            let lock = self.lock();
            self.store
                .restore(&lock, RestoreRequest::new(expected, revision))
        }
        fn discard(&self, request_id: &str) -> Result<bool, BkError> {
            let lock = self.lock();
            self.store.discard_intent(&lock, request_id)
        }
        fn file_count(&self, subdir: &str) -> usize {
            fs::read_dir(self.store.root().join(subdir))
                .map(|entries| entries.count())
                .unwrap_or(0)
        }
        fn assert_ancestry(&self, expected: &[&str]) {
            assert_eq!(
                ids(&self.store.active_ancestry().unwrap()),
                expected.to_vec()
            );
        }
    }

    fn expect_err<T>(result: Result<T, BkError>, code: &str) -> BkError {
        let err = match result {
            Ok(_) => panic!("expected error {code}"),
            Err(err) => err,
        };
        assert_eq!(err.code, code);
        err
    }

    fn ids(records: &[RevisionRecord]) -> Vec<&str> {
        records
            .iter()
            .map(|record| record.revision.as_str())
            .collect()
    }

    #[test]
    fn publish_persists_immutable_parent_linked_records() {
        let h = Harness::new("chair");
        assert_eq!(h.store.root(), h.config.home.join("scenes").join("chair"));
        let initial = h.head();
        assert_eq!(
            (
                initial.branch.as_str(),
                initial.head.as_deref(),
                initial.sequence
            ),
            ("main", None, 0)
        );
        assert!(initial.branches.is_empty());
        h.assert_ancestry(&[]);

        let stage1 = h.stage("one.blend", b"blend-one");
        let op1 = json!({ "kind": "chair.seat", "width_m": 0.4 });
        let insp1 = json!({ "parts": ["seat"], "triangles": 12 });
        let first = {
            let lock = h.lock();
            h.store
                .publish(
                    &lock,
                    PublishRequest::new(
                        "req-1",
                        initial.expected(),
                        stage1.clone(),
                        op1.clone(),
                        insp1.clone(),
                    ),
                )
                .unwrap()
        };
        assert!(!first.deduplicated);
        assert_eq!(
            (
                first.revision.revision.as_str(),
                first.revision.parent.as_deref()
            ),
            ("rev-000001", None)
        );
        assert_eq!(
            (
                first.revision.branch.as_str(),
                first.revision.sequence,
                first.revision.blend_bytes
            ),
            ("main", 1, 9)
        );
        assert_eq!(first.revision.base, initial.expected());
        assert_eq!(
            (first.head.head.as_deref(), first.head.sequence),
            (Some("rev-000001"), 1)
        );
        assert_eq!(
            first.head.branches.get("main").map(String::as_str),
            Some("rev-000001")
        );
        assert_eq!(
            fs::read(h.store.blend_path("rev-000001").unwrap()).unwrap(),
            b"blend-one"
        );
        let first_record = fs::read(h.store.record_path("rev-000001")).unwrap();

        fs::write(&stage1, b"changed-after-publish").unwrap();
        assert_eq!(
            fs::read(h.store.blend_path("rev-000001").unwrap()).unwrap(),
            b"blend-one"
        );
        let second = h
            .publish_with_expected(
                "req-2",
                first.head.expected(),
                b"blend-two-longer",
                json!({ "kind": "chair.backrest" }),
            )
            .unwrap();
        assert_eq!(
            (
                second.revision.revision.as_str(),
                second.revision.parent.as_deref()
            ),
            ("rev-000002", Some("rev-000001"))
        );
        assert_eq!((second.revision.sequence, second.head.sequence), (2, 2));
        assert_eq!(
            fs::read(h.store.record_path("rev-000001")).unwrap(),
            first_record
        );
        h.assert_ancestry(&["rev-000001", "rev-000002"]);
        let loaded = h.store.revision("rev-000001").unwrap();
        assert_eq!((loaded.operation, loaded.inspection), (op1, insp1));
        assert_eq!(
            h.store.request_revision("req-1").unwrap().unwrap().revision,
            "rev-000001"
        );
        assert!(h.store.request_revision("missing").unwrap().is_none());
        assert!(h.store.pending_requests().unwrap().is_empty());

        assert_eq!(
            HistoryStore::open(&h.config, "other")
                .unwrap()
                .head()
                .unwrap()
                .head,
            None
        );
        let head_json: Value =
            serde_json::from_slice(&fs::read(h.store.head_path()).unwrap()).unwrap();
        assert_eq!(head_json["schema"], SCHEMA_HEAD);
        assert_eq!(head_json["session"], "chair");
        assert_eq!(
            (head_json["head"].as_str(), head_json["sequence"].as_u64()),
            (Some("rev-000002"), Some(2))
        );
        assert_eq!(head_json["requests"]["req-2"], "rev-000002");
    }

    #[test]
    fn request_retries_deduplicate_and_conflicts_are_rejected() {
        let h = Harness::new("default");
        let staged = h.stage("one.blend", b"one");
        let make_req = |path: &Path| {
            PublishRequest::new(
                "req-dup",
                ExpectedHead::initial(),
                path.to_path_buf(),
                json!({ "kind": "seat" }),
                json!({ "triangles": 1 }),
            )
        };
        let first = h.publish_request(make_req(&staged)).unwrap();
        assert!(!first.deduplicated);
        fs::remove_file(&staged).unwrap();
        let retry = h.publish_request(make_req(&staged)).unwrap();
        assert!(retry.deduplicated);
        assert_eq!(
            (retry.revision.clone(), retry.head.sequence),
            (first.revision.clone(), 1)
        );

        let stage2 = h.stage("two.blend", b"two");
        let mut bad_op = make_req(&stage2);
        bad_op.operation = json!({ "kind": "other" });
        expect_err(h.publish_request(bad_op), "REQUEST_CONFLICT");
        let mut bad_base = make_req(&stage2);
        bad_base.expected.sequence = 99;
        expect_err(h.publish_request(bad_base), "REQUEST_CONFLICT");
        let mut bad_gaps = make_req(&stage2);
        bad_gaps.gaps = vec![Gap::native("unrecorded edit")];
        expect_err(h.publish_request(bad_gaps), "REQUEST_CONFLICT");

        let second = h
            .publish_with_expected(
                "req-2",
                first.head.expected(),
                b"three",
                json!({ "kind": "backrest" }),
            )
            .unwrap();
        assert_eq!(second.head.sequence, 2);
        fs::write(&staged, b"one-again").unwrap();
        let late_retry = h.publish_request(make_req(&staged)).unwrap();
        assert!(late_retry.deduplicated);
        assert_eq!(
            (
                late_retry.revision.revision.as_str(),
                late_retry.head.sequence,
                late_retry.head.head.as_deref()
            ),
            ("rev-000001", 2, Some("rev-000002"))
        );
        assert_eq!((h.file_count("records"), h.file_count("blends")), (2, 2));
    }

    #[test]
    fn rollback_advances_sequence_and_excludes_abandoned_ancestry() {
        let h = Harness::new("default");
        let mut expected = ExpectedHead::initial();
        let mut published = Vec::new();
        for step in 1..=3 {
            let result = h
                .publish_with_expected(
                    &format!("req-{step}"),
                    expected.clone(),
                    format!("step-{step}").as_bytes(),
                    json!({ "kind": "chair.edit", "step": step }),
                )
                .unwrap();
            expected = result.head.expected();
            published.push(result);
        }
        assert_eq!(
            (
                expected.head.as_deref(),
                expected.sequence,
                published[2].revision.revision.as_str()
            ),
            (Some("rev-000003"), 3, "rev-000003")
        );
        let stale = published[2].head.expected();
        let restored = h.restore("rev-000001").unwrap();
        assert_eq!(
            (
                restored.branch.as_str(),
                restored.head.as_deref(),
                restored.sequence
            ),
            ("main", Some("rev-000001"), 4)
        );
        assert_eq!(
            restored.branches.get("main").map(String::as_str),
            Some("rev-000001")
        );
        h.assert_ancestry(&["rev-000001"]);
        assert_eq!(
            ids(&h.store.ancestry_of("rev-000003").unwrap()),
            vec!["rev-000001", "rev-000002", "rev-000003"]
        );
        assert_eq!(h.store.revision("rev-000002").unwrap().operation["step"], 2);

        let err = expect_err(
            h.publish_with_expected("req-stale", stale, b"stale", json!({ "kind": "stale" })),
            "STALE_HEAD",
        );
        assert_eq!(err.exit_code, EXIT_STATE);
        let details = err.details.unwrap();
        assert_eq!(
            (
                details["expected"]["head"].as_str(),
                details["actual"]["head"].as_str(),
                details["actual"]["sequence"].as_u64()
            ),
            (Some("rev-000003"), Some("rev-000001"), Some(4))
        );
        expect_err(h.restore("rev-000002"), "INVALID_RESTORE");
        expect_err(h.restore("rev-000001"), "INVALID_RESTORE");
        expect_err(h.restore("rev-999999"), "REVISION_NOT_FOUND");

        let after = h
            .publish_with_expected(
                "req-after",
                restored.expected(),
                b"after-rollback",
                json!({ "kind": "chair.edit", "step": 4 }),
            )
            .unwrap();
        assert_eq!(
            (
                after.revision.sequence,
                after.revision.revision.as_str(),
                after.revision.parent.as_deref()
            ),
            (5, "rev-000005", Some("rev-000001"))
        );
        h.assert_ancestry(&["rev-000001", "rev-000005"]);
    }

    #[test]
    fn create_branch_selects_requested_base_and_switch_preserves_ancestry() {
        expect_err(
            Harness::new("empty").create_branch("alt", None),
            "NO_REVISION",
        );
        let h = Harness::new("default");
        h.publish("req-1", b"base", json!({ "kind": "chair.base" }))
            .unwrap();
        let created = h.create_branch("alt", None).unwrap();
        assert_eq!(
            (
                created.branch.as_str(),
                created.head.as_deref(),
                created.sequence
            ),
            ("alt", Some("rev-000001"), 2)
        );
        assert_eq!(
            (
                created.branches.get("main").map(String::as_str),
                created.branches.get("alt").map(String::as_str)
            ),
            (Some("rev-000001"), Some("rev-000001"))
        );
        expect_err(h.create_branch("alt", None), "BRANCH_EXISTS");

        let alt_second = h
            .publish_with_expected(
                "req-alt-2",
                created.expected(),
                b"alt-2",
                json!({ "kind": "chair.alt" }),
            )
            .unwrap();
        assert_eq!(
            (
                alt_second.revision.branch.as_str(),
                alt_second.revision.parent.as_deref(),
                alt_second.revision.sequence,
                alt_second.revision.revision.as_str()
            ),
            ("alt", Some("rev-000001"), 3, "rev-000003")
        );
        assert_eq!(
            alt_second.head.branches.get("main").map(String::as_str),
            Some("rev-000001")
        );

        let main_back = h.switch_branch("main").unwrap();
        assert_eq!(
            (
                main_back.branch.as_str(),
                main_back.head.as_deref(),
                main_back.sequence
            ),
            ("main", Some("rev-000001"), 4)
        );
        h.assert_ancestry(&["rev-000001"]);
        let main_second = h
            .publish("req-main-2", b"main-2", json!({ "kind": "chair.main" }))
            .unwrap();
        assert_eq!(
            (
                main_second.revision.revision.as_str(),
                main_second.revision.parent.as_deref(),
                main_second.head.sequence
            ),
            ("rev-000005", Some("rev-000001"), 5)
        );
        assert_eq!(
            main_second.head.branches.get("alt").map(String::as_str),
            Some("rev-000003")
        );

        let variant = h.create_branch("variant", Some("rev-000001")).unwrap();
        assert_eq!(
            (
                variant.branch.as_str(),
                variant.head.as_deref(),
                variant.sequence
            ),
            ("variant", Some("rev-000001"), 6)
        );
        assert_eq!(
            (
                variant.branches.get("main").map(String::as_str),
                variant.branches.get("alt").map(String::as_str)
            ),
            (Some("rev-000005"), Some("rev-000003"))
        );
        h.assert_ancestry(&["rev-000001"]);

        let alt_back = h.switch_branch("alt").unwrap();
        assert_eq!(
            (alt_back.head.as_deref(), alt_back.sequence),
            (Some("rev-000003"), 7)
        );
        h.assert_ancestry(&["rev-000001", "rev-000003"]);
        assert_eq!(h.switch_branch("alt").unwrap().sequence, 7);
        let err = expect_err(h.switch_branch("missing"), "BRANCH_NOT_FOUND");
        assert_eq!(err.exit_code, EXIT_NOT_FOUND);
    }

    #[test]
    fn gaps_distinguish_external_and_native_sources() {
        let h = Harness::new("default");
        let mut import = PublishRequest::new(
            "req-import",
            ExpectedHead::initial(),
            h.stage("import.blend", b"external"),
            json!({ "kind": "import" }),
            json!({ "parts": ["seat"] }),
        );
        import.gaps = vec![Gap::external("scene imported from chair.blend")];
        let base = h.publish_request(import).unwrap();
        let raw: Value =
            serde_json::from_slice(&fs::read(h.store.record_path("rev-000001")).unwrap()).unwrap();
        assert_eq!(
            (
                raw["schema"].as_str(),
                raw["gaps"][0]["kind"].as_str(),
                raw["parent"].is_null()
            ),
            (Some(SCHEMA_REVISION), Some("external"), true)
        );

        let mut native = PublishRequest::new(
            "req-native",
            base.head.expected(),
            h.stage("native.blend", b"native"),
            json!({ "kind": "native.edit" }),
            json!({ "parts": ["seat"] }),
        );
        native.gaps = vec![Gap::new(GapKind::Native, None)];
        let edited = h.publish_request(native).unwrap();
        let raw_native: Value = serde_json::from_slice(
            &fs::read(h.store.record_path(&edited.revision.revision)).unwrap(),
        )
        .unwrap();
        assert_eq!(raw_native["gaps"][0]["kind"], "native");
        assert!(raw_native["gaps"][0].get("detail").is_none());
        assert_eq!(
            h.store
                .active_ancestry()
                .unwrap()
                .iter()
                .map(|record| record.gaps.clone())
                .collect::<Vec<_>>(),
            vec![
                vec![Gap::external("scene imported from chair.blend")],
                vec![Gap::new(GapKind::Native, None)]
            ]
        );
        assert_eq!(
            h.store
                .revision(&edited.revision.revision)
                .unwrap()
                .operation,
            json!({ "kind": "native.edit" })
        );
    }

    #[test]
    fn rejects_invalid_names_inputs_and_stale_components() {
        let home = tempfile::tempdir().unwrap();
        let config = config_for(&home);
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
            assert_eq!(
                (err.code.as_str(), err.exit_code),
                ("INVALID_SESSION", EXIT_USAGE),
                "session {bad:?}"
            );
        }
        let max_session = "x".repeat(64);
        for good in ["default", "A1._-z", max_session.as_str()] {
            assert!(
                HistoryStore::open(&config, good).is_ok(),
                "session {good:?}"
            );
        }

        let h = Harness::new("valid");
        let first = h
            .publish("req-base", b"base", json!({ "kind": "base" }))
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
            expect_err(h.create_branch(bad, None), "INVALID_BRANCH");
        }
        let staged = h.stage("valid.blend", b"blend");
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
            expect_err(
                h.publish_request(PublishRequest::new(
                    bad,
                    first.head.expected(),
                    staged.clone(),
                    json!({ "kind": "x" }),
                    json!({}),
                )),
                "INVALID_REQUEST",
            );
        }
        let outside = home.path().join("scenes").join("outside.json");
        fs::create_dir_all(outside.parent().unwrap()).unwrap();
        fs::write(&outside, b"{}").unwrap();
        let err = h.store.revision("../outside").unwrap_err();
        assert_eq!(
            (err.code.as_str(), err.exit_code),
            ("REVISION_NOT_FOUND", EXIT_NOT_FOUND)
        );
        let mut bad_branch = first.head.expected();
        bad_branch.branch = "../escape".into();
        expect_err(
            h.publish_request(PublishRequest::new(
                "req-bad-branch",
                bad_branch,
                staged.clone(),
                json!({ "kind": "x" }),
                json!({}),
            )),
            "INVALID_BRANCH",
        );
        let mut bad_head = first.head.expected();
        bad_head.head = Some("../outside".into());
        expect_err(
            h.publish_request(PublishRequest::new(
                "req-bad-head",
                bad_head,
                staged.clone(),
                json!({ "kind": "x" }),
                json!({}),
            )),
            "INVALID_ARGUMENT",
        );
        assert!(!home.path().join("scenes").join("escape").exists());

        let inputs = Harness::new("inputs");
        let expected = ExpectedHead::initial();
        let staged = inputs.stage("valid.blend", b"blend");
        let err = expect_err(
            inputs.publish_request(PublishRequest::new(
                "req-op",
                expected.clone(),
                staged.clone(),
                json!([1, 2]),
                json!({}),
            )),
            "INVALID_OPERATION",
        );
        assert_eq!(err.exit_code, EXIT_USAGE);
        expect_err(
            inputs.publish_request(PublishRequest::new(
                "req-insp",
                expected.clone(),
                staged.clone(),
                json!({ "kind": "x" }),
                json!("not-object"),
            )),
            "INVALID_INSPECTION",
        );
        let err = expect_err(
            inputs.publish_request(PublishRequest::new(
                "req-missing",
                expected.clone(),
                inputs.home.path().join("missing.blend"),
                json!({ "kind": "x" }),
                json!({}),
            )),
            "NOT_FOUND",
        );
        assert_eq!(err.exit_code, EXIT_NOT_FOUND);
        let directory = inputs.home.path().join("blend-dir");
        fs::create_dir_all(&directory).unwrap();
        expect_err(
            inputs.publish_request(PublishRequest::new(
                "req-dir",
                expected.clone(),
                directory,
                json!({ "kind": "x" }),
                json!({}),
            )),
            "INVALID_STAGED_FILE",
        );
        assert_eq!(
            (
                inputs.head().sequence,
                inputs.file_count("records"),
                inputs.file_count("blends")
            ),
            (0, 0, 0)
        );
        assert!(inputs.store.pending_requests().unwrap().is_empty());
        expect_err(inputs.store.revision("rev-999999"), "REVISION_NOT_FOUND");
        expect_err(inputs.store.blend_path("rev-999999"), "REVISION_NOT_FOUND");
        let mut bad_head = expected.clone();
        bad_head.head = Some("../escape".into());
        expect_err(
            inputs.publish_request(PublishRequest::new(
                "req-bad-head",
                bad_head,
                staged.clone(),
                json!({ "kind": "x" }),
                json!({}),
            )),
            "INVALID_ARGUMENT",
        );

        let published = inputs
            .publish_request(PublishRequest::new(
                "req-ok",
                expected,
                staged.clone(),
                json!({ "kind": "x" }),
                json!({}),
            ))
            .unwrap();
        let mut wrong_branch = published.head.expected();
        wrong_branch.branch = "missing".into();
        let err = expect_err(
            inputs.publish_request(PublishRequest::new(
                "req-wrong-branch",
                wrong_branch,
                staged.clone(),
                json!({ "kind": "x" }),
                json!({}),
            )),
            "STALE_HEAD",
        );
        assert_eq!(err.exit_code, EXIT_STATE);
        let mut wrong_head = published.head.expected();
        wrong_head.head = Some("rev-000000".into());
        expect_err(
            inputs.publish_request(PublishRequest::new(
                "req-wrong-head",
                wrong_head,
                staged.clone(),
                json!({ "kind": "x" }),
                json!({}),
            )),
            "STALE_HEAD",
        );
        let mut wrong_sequence = published.head.expected();
        wrong_sequence.sequence = 0;
        expect_err(
            inputs.publish_request(PublishRequest::new(
                "req-wrong-seq",
                wrong_sequence,
                staged,
                json!({ "kind": "x" }),
                json!({}),
            )),
            "STALE_HEAD",
        );
        assert_eq!(inputs.head().sequence, 1);
    }

    #[test]
    fn begin_request_persists_intent_and_discard_reconciles() {
        let h = Harness::new("default");
        assert_eq!(ExpectedHead::new("main", None, 0), ExpectedHead::initial());
        let lock = h.lock();
        let intent = h
            .store
            .begin_request(
                &lock,
                BeginRequest::new(
                    "req-edit",
                    ExpectedHead::initial(),
                    json!({ "kind": "chair.edit" }),
                ),
            )
            .unwrap();
        assert_eq!(
            (intent.request_id.as_str(), intent.expected.clone()),
            ("req-edit", ExpectedHead::initial())
        );
        assert!(h.head().head.is_none());
        let pending = h.store.pending_requests().unwrap();
        assert_eq!(
            (pending.len(), pending[0].request_id.as_str()),
            (1, "req-edit")
        );
        let again = h
            .store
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
        expect_err(
            h.store.begin_request(
                &lock,
                BeginRequest::new(
                    "req-edit",
                    ExpectedHead::initial(),
                    json!({ "kind": "other" }),
                ),
            ),
            "REQUEST_CONFLICT",
        );
        expect_err(
            h.store.begin_request(
                &lock,
                BeginRequest::new(
                    "req-other",
                    ExpectedHead::initial(),
                    json!({ "kind": "other" }),
                ),
            ),
            "REQUEST_PENDING",
        );

        let staged = h.stage("edited.blend", b"edited");
        let published = h
            .store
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
        assert!(h.store.pending_requests().unwrap().is_empty());
        let err = expect_err(
            h.store.begin_request(
                &lock,
                BeginRequest::new(
                    "req-edit",
                    ExpectedHead::initial(),
                    json!({ "kind": "chair.edit" }),
                ),
            ),
            "REQUEST_COMMITTED",
        );
        assert_eq!(err.details.unwrap()["revision"], "rev-000001");

        h.store
            .write_intent(&RequestIntent {
                request_id: "req-stale".into(),
                expected: published.head.expected(),
                operation: json!({ "kind": "x" }),
                gaps: vec![],
                started_at_unix_ms: 1,
            })
            .unwrap();
        assert_eq!(h.store.pending_requests().unwrap().len(), 1);
        assert!(h.store.discard_intent(&lock, "req-stale").unwrap());
        assert!(!h.store.discard_intent(&lock, "req-stale").unwrap());
        assert!(h.store.pending_requests().unwrap().is_empty());
        h.store
            .write_intent(&RequestIntent {
                request_id: "req-edit".into(),
                expected: ExpectedHead::initial(),
                operation: json!({ "kind": "chair.edit" }),
                gaps: vec![],
                started_at_unix_ms: 1,
            })
            .unwrap();
        assert!(!h.store.discard_intent(&lock, "req-edit").unwrap());
        assert!(!h.store.intent_path("req-edit").exists());
    }

    #[test]
    fn concurrent_writers_from_one_head_have_one_winner() {
        let h = Harness::new("race");
        let mut handles = Vec::new();
        for index in 0..8u64 {
            let config = h.config.clone();
            let home = h.home.path().to_path_buf();
            handles.push(thread::spawn(move || {
                let store = HistoryStore::open(&config, "race").unwrap();
                let staged = home.join(format!("staging/race-{index}.blend"));
                fs::create_dir_all(staged.parent().unwrap()).unwrap();
                fs::write(&staged, format!("race-blend-{index}")).unwrap();
                let request = PublishRequest::new(
                    format!("race-req-{index}"),
                    ExpectedHead::initial(),
                    staged,
                    json!({ "kind": "race", "index": index }),
                    json!({ "complete": true }),
                );
                let lock = acquire_writer_lock(&config, "race", Some(10_000)).unwrap();
                (index, store.publish(&lock, request))
            }));
        }
        let mut winners = Vec::new();
        let mut stale = 0;
        for handle in handles {
            let (index, result) = handle.join().unwrap();
            match result {
                Ok(published) => winners.push((index, published)),
                Err(err) => {
                    assert_eq!(
                        (err.code.as_str(), err.exit_code),
                        ("STALE_HEAD", EXIT_STATE)
                    );
                    stale += 1;
                }
            }
        }
        assert_eq!((winners.len(), stale), (1, 7));
        let (winner, published) = &winners[0];
        assert_eq!(
            (
                published.revision.revision.as_str(),
                published.head.sequence
            ),
            ("rev-000001", 1)
        );
        assert_eq!(published.revision.operation["index"], *winner);
        let ancestry = h.store.active_ancestry().unwrap();
        assert_eq!(ancestry.len(), 1);
        assert_eq!(ancestry[0].operation["index"], *winner);
        assert_eq!((h.file_count("records"), h.file_count("blends")), (1, 1));
        assert!(h.store.pending_requests().unwrap().is_empty());
    }

    #[test]
    fn concurrent_same_request_returns_one_revision_and_deduplicates() {
        let h = Harness::new("race");
        let mut handles = Vec::new();
        for index in 0..4u64 {
            let config = h.config.clone();
            let staged = h.stage(&format!("same-{index}.blend"), b"same-blend");
            handles.push(thread::spawn(move || {
                let store = HistoryStore::open(&config, "race").unwrap();
                let request = PublishRequest::new(
                    "same-request",
                    ExpectedHead::initial(),
                    staged,
                    json!({ "kind": "same" }),
                    json!({ "complete": true }),
                );
                let lock = acquire_writer_lock(&config, "race", Some(10_000)).unwrap();
                store.publish(&lock, request)
            }));
        }
        let results: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap().unwrap())
            .collect();
        assert_eq!(
            (
                results.iter().filter(|result| result.deduplicated).count(),
                results.iter().filter(|result| !result.deduplicated).count()
            ),
            (3, 1)
        );
        assert!(results.iter().all(|result| (
            result.revision.revision.as_str(),
            result.revision.sequence
        ) == ("rev-000001", 1)));
        assert_eq!(h.head().sequence, 1);
        assert_eq!((h.file_count("records"), h.file_count("blends")), (1, 1));
        assert!(h.store.pending_requests().unwrap().is_empty());
    }

    #[test]
    fn interrupted_publication_never_promotes_orphans_and_isolates_pending() {
        let h = Harness::new("default");
        let expected = ExpectedHead::initial();
        let operation = json!({ "kind": "crash.before_head" });
        let inspection = json!({ "parts": [], "complete": true });
        let intent = RequestIntent {
            request_id: "req-crash".into(),
            expected: expected.clone(),
            operation: operation.clone(),
            gaps: vec![],
            started_at_unix_ms: 1,
        };
        h.store.write_intent(&intent).unwrap();
        fs::create_dir_all(h.store.blends_dir()).unwrap();
        fs::create_dir_all(h.store.records_dir()).unwrap();
        fs::write(h.store.blend_file_path("rev-000001"), b"orphan-blend").unwrap();
        let orphan = RevisionRecord {
            schema: SCHEMA_REVISION.into(),
            session: "default".into(),
            revision: "rev-000001".into(),
            parent: None,
            branch: "main".into(),
            sequence: 1,
            request_id: "req-crash".into(),
            base: expected.clone(),
            blend: "blends/rev-000001.blend".into(),
            blend_bytes: 12,
            operation: operation.clone(),
            inspection: inspection.clone(),
            gaps: vec![],
            recorded_at_unix_ms: 1,
        };
        write_new_file(
            &h.store.record_path("rev-000001"),
            &pretty_json(&orphan).unwrap(),
        )
        .unwrap();
        fs::write(h.store.root().join(".head.json.tmp-abandoned"), b"{broken").unwrap();
        assert_eq!(h.head().head, None);
        expect_err(h.store.revision("rev-000001"), "REVISION_NOT_FOUND");
        let pending = h.store.pending_requests().unwrap();
        assert_eq!(
            (pending.len(), pending[0].request_id.as_str()),
            (1, "req-crash")
        );

        let staged = h.stage("fresh.blend", b"fresh-bytes");
        let fresh = h
            .publish_request(PublishRequest::new(
                "req-crash",
                expected.clone(),
                staged.clone(),
                operation.clone(),
                inspection.clone(),
            ))
            .unwrap();
        assert!(!fresh.deduplicated);
        assert_eq!(
            (fresh.revision.revision.as_str(), fresh.head.sequence),
            ("rev-000001-2", 1)
        );
        assert_eq!(
            fs::read(h.store.blend_path("rev-000001-2").unwrap()).unwrap(),
            b"fresh-bytes"
        );
        assert_eq!(
            fs::read(h.store.blend_file_path("rev-000001")).unwrap(),
            b"orphan-blend"
        );
        expect_err(h.store.revision("rev-000001"), "REVISION_NOT_FOUND");
        h.assert_ancestry(&["rev-000001-2"]);
        assert!(h.store.pending_requests().unwrap().is_empty());

        h.store.write_intent(&intent).unwrap();
        let counts = (h.file_count("records"), h.file_count("blends"));
        let retry = h
            .publish_request(PublishRequest::new(
                "req-crash",
                expected.clone(),
                staged.clone(),
                operation.clone(),
                inspection.clone(),
            ))
            .unwrap();
        assert!(retry.deduplicated);
        assert_eq!(
            (retry.revision.revision.as_str(), retry.head.sequence),
            ("rev-000001-2", 1)
        );
        assert_eq!((h.file_count("records"), h.file_count("blends")), counts);
        assert!(h.store.pending_requests().unwrap().is_empty());

        let moved = Harness::new("moved");
        moved
            .store
            .write_intent(&RequestIntent {
                request_id: "req-old".into(),
                expected: expected.clone(),
                operation: json!({ "kind": "old" }),
                gaps: vec![],
                started_at_unix_ms: 1,
            })
            .unwrap();
        let err = expect_err(
            moved.publish_with_expected(
                "req-new",
                expected.clone(),
                b"moved-1",
                json!({ "kind": "new" }),
            ),
            "REQUEST_PENDING",
        );
        assert_eq!((err.exit_code, moved.head().sequence), (EXIT_STATE, 0));
        assert!(moved.discard("req-old").unwrap());
        assert!(moved.store.pending_requests().unwrap().is_empty());
        let first = moved
            .publish_with_expected(
                "req-new",
                expected.clone(),
                b"moved-1",
                json!({ "kind": "new" }),
            )
            .unwrap();
        assert_eq!(first.head.sequence, 1);
        moved
            .store
            .write_intent(&RequestIntent {
                request_id: "req-old".into(),
                expected: expected.clone(),
                operation: json!({ "kind": "old" }),
                gaps: vec![],
                started_at_unix_ms: 1,
            })
            .unwrap();
        let err = expect_err(
            moved.publish_with_expected(
                "req-old",
                expected,
                b"moved-old",
                json!({ "kind": "old" }),
            ),
            "REQUEST_INTERRUPTED",
        );
        assert_eq!((err.uncertain, err.exit_code), (true, EXIT_UNCERTAIN));
        expect_err(
            moved.publish_with_expected(
                "req-next",
                first.head.expected(),
                b"moved-next",
                json!({ "kind": "next" }),
            ),
            "REQUEST_PENDING",
        );
        assert!(moved.discard("req-old").unwrap());
        let next = moved
            .publish_with_expected(
                "req-next",
                first.head.expected(),
                b"moved-next",
                json!({ "kind": "next" }),
            )
            .unwrap();
        assert_eq!(next.head.sequence, 2);
    }
}
