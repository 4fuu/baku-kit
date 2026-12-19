use crate::history::{
    BeginRequest, CreateBranchRequest, Gap, Head, HistorySource, HistoryStore, PublishRequest,
    RestoreRequest, RevisionRecord, StartEvidence, SwitchBranchRequest,
};
use crate::runtime::{
    acquire_writer_lock,
    adapter::BaAdapter,
    commands::{inspect_scene, script_result, sync_mutation, sync_read, with_session},
    io_error, parse_json_object,
    protocol::{commit_state, BkError, CommandResult},
    resolve_existing_path, Config, WriterLock,
};
use clap::Subcommand;
use serde_json::{json, Value};
use std::path::PathBuf;

const EDIT: &str = include_str!("../scripts/edit.js");

#[derive(Debug, Subcommand)]
pub enum Model {
    /// Add an editable chair, or regenerate it on a separate branch
    Chair {
        /// Reuse recorded parameters on a new branch. Freeform edits stay on the original.
        #[arg(long, value_name = "BRANCH")]
        rebuild_as: Option<String>,
        /// Cushion width in meters (0.34–0.62; default 0.46)
        #[arg(long)]
        seat_width: Option<f64>,
        /// Height to top of cushion in meters (0.36–0.56; default 0.46)
        #[arg(long)]
        seat_height: Option<f64>,
        /// Degrees from vertical (0–30; default 12)
        #[arg(long)]
        backrest_angle: Option<f64>,
        #[arg(long,value_parser=["splayed","straight","sled"])]
        leg_style: Option<String>,
        #[arg(long,value_parser=["wood","metal","solid"])]
        material: Option<String>,
    },
    /// Set the generated chair backrest angle in degrees from vertical (0–30)
    Backrest { angle: f64 },
    /// Preview a base-mesh selection without changing the scene or its history
    Select {
        /// Unique part ID from bk inspect
        target: String,
        /// JSON selector: by part, region, normal, edge_angle or connectivity
        #[arg(long, default_value = r#"{"by":"part"}"#)]
        selection: String,
    },
    /// Edit a mesh by part ID. Options use meters, degrees and world coordinates.
    #[command(
        after_help = "Examples:\n  bk edit transform seat '{\"translate\":[0,0,0.02]}'\n  bk edit bevel seat '{\"width\":0.003,\"segments\":3}'\n  bk edit extrude seat '{\"selection\":{\"by\":\"normal\",\"normal\":[0,0,1]},\"offset\":[0,0,0.01]}'\n  bk edit mirror leg '{\"plane\":{\"normal\":[1,0,0]}}'\n  bk edit boolean seat '{\"operand\":\"cut\",\"operation\":\"difference\"}'"
    )]
    Edit {
        #[arg(value_parser = ["transform", "bevel", "extrude", "mirror", "boolean"])]
        action: String,
        target: String,
        /// JSON object including optional selection, @FILE or - for stdin
        options: String,
    },
    /// Import a GLB, assigning unique IDs and optional labels by ID or name
    Import {
        path: PathBuf,
        /// Label map as JSON, @FILE or - for stdin
        #[arg(long)]
        labels: Option<String>,
    },
    /// Set part labels by ID or object name (JSON map, @FILE or - for stdin)
    Label { labels: String },
    /// Show active history and named branches without starting a session
    History {
        /// Resolve a named branch tip and its ancestry without switching workspace
        #[arg(long, conflicts_with = "revision")]
        branch: Option<String>,
        /// Resolve a committed revision and its ancestry without switching workspace
        #[arg(long, conflicts_with = "branch")]
        revision: Option<String>,
    },
    /// Capture unrecorded changes as a non-replayable revision
    Sync {
        /// Acknowledge an interrupted request after checking the idle session and its geometry
        #[arg(long)]
        reconcile: Option<String>,
    },
    /// Create and switch to an editable branch from a revision (default: current)
    Branch {
        name: String,
        #[arg(long)]
        from: Option<String>,
    },
    /// Switch to a named branch
    Switch { name: String },
    /// Return to an ancestor revision, defaulting to the previous one
    Undo { revision: Option<String> },
}

impl Model {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Chair { .. } => "chair",
            Self::Backrest { .. } => "backrest",
            Self::Select { .. } => "select",
            Self::Edit { .. } => "edit",
            Self::Import { .. } => "import",
            Self::Label { .. } => "label",
            Self::History { .. } => "history",
            Self::Sync { .. } => "sync",
            Self::Branch { .. } => "branch",
            Self::Switch { .. } => "switch",
            Self::Undo { .. } => "undo",
        }
    }
}

fn status(head: &Head) -> Value {
    json!({"head":head.head,"sequence":head.sequence,"branch":head.branch,"branches":head.branches})
}

fn ancestry_entries(records: &[RevisionRecord]) -> Vec<Value> {
    let mut ancestry = Vec::new();
    let mut previous = std::collections::BTreeMap::new();
    for record in records {
        let mut current = std::collections::BTreeMap::new();
        for part in record.inspection["parts"].as_array().into_iter().flatten() {
            if let Some(id) = part["id"].as_str() {
                current.insert(id.to_owned(), part.clone());
            }
        }
        let changed: Vec<_> = current
            .iter()
            .filter(|(id, part)| previous.get(*id) != Some(*part))
            .map(|(id, _)| id)
            .collect();
        let removed: Vec<_> = previous
            .keys()
            .filter(|id| !current.contains_key(*id))
            .collect();
        ancestry.push(json!({
            "revision": record.revision,
            "parent": record.parent,
            "branch": record.branch,
            "operation": record.operation,
            "recorded": record.gaps.is_empty(),
            "gaps": record.gaps,
            "dimensions": record.inspection["dimensions"],
            "changed": changed,
            "removed": removed,
        }));
        previous = current;
    }
    ancestry
}

fn check_selection(report: &Value) -> Result<(), BkError> {
    if report["ok"] == false {
        let error = &report["error"];
        return Err(BkError::usage(
            error["code"].as_str().unwrap_or("INVALID_EDIT"),
            error["message"].as_str().unwrap_or("Selection failed"),
        )
        .fix_hint(
            error["hint"]
                .as_str()
                .unwrap_or("Check `bk inspect` for valid IDs."),
        )
        .details(error["details"].clone()));
    }
    Ok(())
}

struct Scene<'a> {
    adapter: &'a BaAdapter,
    session: &'a str,
    no_start: bool,
    store: HistoryStore,
    lock: WriterLock,
}

impl Scene<'_> {
    fn capture(
        &self,
        head: &Head,
        operation: Value,
        inspection: Value,
        gaps: Vec<Gap>,
        start: Option<StartEvidence>,
        id: &str,
    ) -> Result<Head, BkError> {
        let snapshot = sync_mutation(
            self.adapter,
            self.session,
            "snapshot.save",
            json!({"name":id,"note":"Baku Kit revision"}),
            true,
        )?;
        let path = snapshot["path"]
            .as_str()
            .ok_or_else(|| BkError::state("INVALID_SNAPSHOT", "Missing snapshot file path"))?;
        let mut request = PublishRequest::new(id, head.expected(), path, operation, inspection);
        request.gaps = gaps;
        request.start = start;
        Ok(self.store.publish(&self.lock, request)?.head)
    }

    fn capture_reconciled(
        &self,
        head: &Head,
        reconcile_id: &str,
        operation: Value,
        inspection: Value,
        gaps: Vec<Gap>,
    ) -> Result<Head, BkError> {
        let snapshot = sync_mutation(
            self.adapter,
            self.session,
            "snapshot.save",
            json!({"name":reconcile_id,"note":"Baku Kit reconciliation"}),
            true,
        )
        .map_err(|mut error| {
            error.fix_hint = Some(format!(
                "No revision was published and pending request '{reconcile_id}' was kept. Confirm the session is idle, then retry `bk sync --reconcile {reconcile_id}`."
            ));
            error
        })?;
        let path = snapshot["path"].as_str().ok_or_else(|| {
            BkError::state("INVALID_SNAPSHOT", "Missing snapshot file path").fix_hint(format!(
                "No revision was published and pending request '{reconcile_id}' was kept. Confirm the session is idle, then retry `bk sync --reconcile {reconcile_id}`."
            ))
        })?;
        let mut request =
            PublishRequest::new(reconcile_id, head.expected(), path, operation, inspection);
        request.gaps = gaps;
        Ok(self.store.reconcile(&self.lock, request)?.head)
    }

    fn edit(&self, head: &Head, kind: &str, code: &str, params: Value) -> Result<Value, BkError> {
        let operation = json!({"kind":kind,"version":1,"params":params});
        let id = request_id();
        self.store.begin_request(
            &self.lock,
            BeginRequest::new(&id, head.expected(), operation.clone()),
        )?;
        let reply = match sync_mutation(
            self.adapter,
            self.session,
            "script.run",
            json!({"code":code,"params":params}),
            true,
        ) {
            Ok(value) => value,
            Err(error) => {
                if !error.uncertain {
                    self.store.discard_intent(&self.lock, &id)?;
                }
                return Err(error);
            }
        };
        let uncertain = |err: BkError| {
            BkError::uncertain("PUBLICATION_UNCERTAIN", format!("The live edit ran but publication could not be confirmed: {}",err.message))
                .with_commit(commit_state("uncertain"))
                .fix_hint(format!("Do not repeat the edit. Check `bk history` and `bk inspect`. If pending, run `bk sync --reconcile {id}` to keep the live scene."))
        };
        let report = script_result(reply).map_err(uncertain)?;
        if let Err(error) = check_selection(&report) {
            self.store.discard_intent(&self.lock, &id)?;
            return Err(error);
        }
        let (dimensions, next) = (|| {
            let inspection = inspect_scene(self.adapter, self.session)?;
            let dimensions = inspection["dimensions"].clone();
            let next = self.capture(head, operation, inspection, Vec::new(), None, &id)?;
            Ok((dimensions, next))
        })()
        .map_err(uncertain)?;
        let mut out = status(&next);
        out["result"] = report;
        out["dimensions"] = dimensions;
        Ok(out)
    }

    fn check_out(&self, head: &Head, command: Model) -> Result<Value, BkError> {
        let expected = head.expected();
        let next = match command {
            Model::Branch { name, from } => {
                let request = match from {
                    Some(id) => CreateBranchRequest::from_revision(expected, name, id),
                    None => CreateBranchRequest::new(expected, name),
                };
                self.store.create_branch(&self.lock, request)?
            }
            Model::Switch { name } => self
                .store
                .switch_branch(&self.lock, SwitchBranchRequest::new(expected, name))?,
            Model::Undo { revision } => {
                let revision = match revision {
                    Some(id) => id,
                    None => self
                        .store
                        .revision(head.head.as_deref().unwrap())?
                        .parent
                        .ok_or_else(|| {
                            BkError::state("NO_PARENT", "Already at the initial revision")
                        })?,
                };
                self.store
                    .restore(&self.lock, RestoreRequest::new(expected, revision))?
            }
            _ => unreachable!(),
        };
        let mut out = status(&next);
        if next.head != head.head {
            let path = self.store.blend_path(next.head.as_deref().unwrap())?;
            let working = self.store.root().join("working.blend");
            std::fs::copy(&path, &working)
                .map_err(|e| io_error(format!("Could not stage revision: {e}")))
                .and_then(|_| {
                    sync_mutation(
                        self.adapter,
                        self.session,
                        "session.open",
                        json!({"path":working}),
                        true,
                    )
                })
                .map_err(|mut e| {
                    e.commit = Some(commit_state("committed"));
                    e.fix_hint = Some(format!(
                        "History changed. Reopen {} before editing.",
                        path.display()
                    ));
                    e.data = out.clone();
                    e
                })?;
        }
        out["dimensions"] = self
            .store
            .revision(next.head.as_deref().unwrap())?
            .inspection["dimensions"]
            .clone();
        Ok(out)
    }

    fn apply(&self, command: Model, expected: Option<u64>) -> Result<Value, BkError> {
        let mut head = self.store.head()?;
        if expected.is_some_and(|n| n != head.sequence) {
            return Err(
                BkError::state("STALE_HEAD", "The selected revision changed")
                    .details(status(&head))
                    .fix_hint("Check `bk history` and review the latest scene."),
            );
        }
        if let Model::Select { target, selection } = &command {
            let selector = parse_json_object(selection, "selection", &mut false)?;
            let params = json!({"action":"preview","target":target,"selection":selector});
            let mut report = script_result(sync_read(
                self.adapter,
                self.session,
                "script.run",
                json!({"code":EDIT,"params":params}),
            )?)?;
            check_selection(&report)?;
            report["sequence"] = json!(head.sequence);
            return Ok(report);
        }
        let pending = self.store.pending_requests()?;
        if !matches!(
            command,
            Model::History { .. } | Model::Sync { reconcile: Some(_) }
        ) {
            if let Some(intent) = pending.first() {
                return Err(BkError::state("REQUEST_PENDING", "An interrupted edit needs review before further modeling")
                    .fix_hint(format!("After confirming the session is idle, inspect it and run `bk sync --reconcile {}` to preserve its current state.",intent.request_id)));
            }
        }
        if let Model::History { branch, revision } = &command {
            let selected = match (branch, revision) {
                (Some(_), Some(_)) => {
                    return Err(BkError::usage(
                        "CONFLICTING_ARGUMENTS",
                        "history accepts either --branch or --revision, not both",
                    ))
                }
                (Some(name), None) => Some(
                    self.store
                        .resolve_history(&self.lock, HistorySource::Branch(name.clone()))?,
                ),
                (None, Some(id)) => Some(
                    self.store
                        .resolve_history(&self.lock, HistorySource::Revision(id.clone()))?,
                ),
                (None, None) => None,
            };
            if let Some(resolved) = selected {
                return Ok(json!({
                    "source": {"kind": resolved.source.kind(), "name": resolved.source.name()},
                    "branch": resolved.branch,
                    "tip": resolved.tip,
                    "start": resolved.start,
                    "empty_start": resolved.empty_start,
                    "ancestry": ancestry_entries(&resolved.records),
                    "workspace": status(&head),
                }));
            }
            let records = self.store.active_ancestry()?;
            let start = records.first().and_then(|record| record.start.clone());
            let mut out = status(&head);
            out["pending"] = Value::Array(
                pending
                    .into_iter()
                    .map(|p| json!({"request_id":p.request_id,"operation":p.operation}))
                    .collect(),
            );
            out["start"] = json!(start);
            out["empty_start"] = json!(start.as_ref().is_some_and(StartEvidence::is_empty));
            out["ancestry"] = Value::Array(ancestry_entries(&records));
            return Ok(out);
        }
        let live = inspect_scene(self.adapter, self.session)?;
        if let Model::Sync { reconcile } = &command {
            let mut missing = Vec::new();
            if let Some(rev) = &head.head {
                let old = self.store.revision(rev)?;
                let current: std::collections::HashSet<_> = live["parts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|part| &part["id"])
                    .collect();
                for part in old.inspection["parts"].as_array().into_iter().flatten() {
                    if !part["id"].is_null() && !current.contains(&part["id"]) {
                        missing.push(part["id"].clone());
                    }
                }
            }
            let duplicates = live["duplicate_ids"].clone();
            let next = if let Some(id) = reconcile {
                self.store
                    .check_reconcile(&self.lock, id, &head.expected())?;
                self.capture_reconciled(
                    &head,
                    id,
                    json!({"kind":"sync"}),
                    live,
                    vec![Gap::native("Unrecorded session changes")],
                )?
            } else {
                self.capture(
                    &head,
                    json!({"kind":"sync"}),
                    live,
                    vec![Gap::native("Unrecorded session changes")],
                    None,
                    &request_id(),
                )?
            };
            let mut out = status(&next);
            out["missing_ids"] = json!(missing);
            out["duplicate_ids"] = duplicates;
            return Ok(out);
        }
        if let Some(rev) = &head.head {
            let record = self.store.revision(rev)?;
            check_live(
                self.adapter,
                self.session,
                self.no_start,
                &self.store,
                &record,
                &live,
            )?;
        }
        let baseline = |head: &Head| {
            if head.head.is_some() {
                return Ok(head.clone());
            }
            let start = self.store.baseline_start(
                &self.lock,
                &live,
                &crate::runtime::commands::start_fingerprint(self.adapter, self.session, &live)?,
            )?;
            self.capture(
                head,
                json!({"kind":"baseline"}),
                live.clone(),
                start.gaps,
                Some(start.evidence),
                &request_id(),
            )
        };
        let kind = command.name();
        let labels = |spec: &str| parse_json_object(spec, "labels", &mut false);
        let glb = include_str!("../scripts/glb.js");
        match command {
            Model::Chair {
                rebuild_as,
                seat_width,
                seat_height,
                backrest_angle,
                leg_style,
                material,
            } => {
                let mut params = json!({
                    "seat_width":0.46, "seat_height":0.46, "backrest_angle":12,
                    "leg_style":"splayed", "material":"wood"
                });
                let mut from = None;
                if rebuild_as.is_some() {
                    for record in self.store.active_ancestry()? {
                        match record.operation["kind"].as_str() {
                            Some("chair") => {
                                from = record.parent;
                                params = record.operation["params"].clone();
                            }
                            Some("backrest") => {
                                params["backrest_angle"] =
                                    record.operation["params"]["backrest_angle"].clone()
                            }
                            _ => {}
                        }
                    }
                    if from.is_none() {
                        return Err(BkError::state(
                            "NO_CHAIR",
                            "This branch has no recorded chair to rebuild",
                        ));
                    }
                }
                for (key, value, range) in [
                    ("seat_width", seat_width, 0.34..=0.62),
                    ("seat_height", seat_height, 0.36..=0.56),
                    ("backrest_angle", backrest_angle, 0.0..=30.0),
                ] {
                    if let Some(value) = value {
                        if !range.contains(&value) {
                            return Err(BkError::usage(
                                "INVALID_ARGUMENT",
                                format!("{key} must be in {range:?}; use meters and degrees"),
                            ));
                        }
                        params[key] = json!(value);
                    }
                }
                if let Some(style) = leg_style {
                    params["leg_style"] = style.into();
                }
                if let Some(preset) = material {
                    params["material"] = preset.into();
                }
                if let Some(name) = rebuild_as {
                    self.check_out(&head, Model::Branch { name, from })?;
                    head = self.store.head()?;
                }
                self.edit(
                    &baseline(&head)?,
                    kind,
                    include_str!("../scripts/chair.js"),
                    params,
                )
            }
            Model::Backrest { angle } => self.edit(
                &baseline(&head)?,
                kind,
                include_str!("../scripts/backrest.js"),
                json!({"backrest_angle":angle}),
            ),
            Model::Edit {
                action,
                target,
                options,
            } => {
                let mut params = parse_json_object(&options, "edit options", &mut false)?;
                if params.get("target").is_some() || params.get("action").is_some() {
                    return Err(BkError::usage(
                        "INVALID_ARGUMENT",
                        "Pass the action and target as positional arguments only",
                    ));
                }
                params["action"] = action.into();
                params["target"] = target.into();
                self.edit(&baseline(&head)?, kind, EDIT, params)
            }
            Model::Import { path, labels: spec } => {
                let path = resolve_existing_path(&path)?;
                if !path.is_file()
                    || path
                        .extension()
                        .is_none_or(|ext| !ext.eq_ignore_ascii_case("glb"))
                {
                    return Err(BkError::usage("INVALID_PATH", "Expected a .glb file"));
                }
                let labels = spec.as_deref().map(labels).transpose()?;
                self.edit(
                    &baseline(&head)?,
                    kind,
                    glb,
                    json!({"action":"import","path":path,"labels":labels}),
                )
            }
            Model::Label { labels: spec } => {
                let params = json!({"action":"label","labels":labels(&spec)?});
                self.edit(&baseline(&head)?, kind, glb, params)
            }
            Model::Switch { .. } | Model::Branch { .. } | Model::Undo { .. } => {
                self.check_out(&baseline(&head)?, command)
            }
            Model::History { .. } | Model::Sync { .. } | Model::Select { .. } => {
                unreachable!()
            }
        }
    }
}

pub(crate) fn check_live(
    adapter: &BaAdapter,
    session: &str,
    no_start: bool,
    store: &HistoryStore,
    record: &crate::history::RevisionRecord,
    live: &Value,
) -> Result<(), BkError> {
    let changed = || -> Result<bool, BkError> {
        let id = &record.request_id;
        let info = sync_read(adapter, session, "session.info", json!({}))?;
        let diff = if info["snapshots"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["name"] == *id))
        {
            sync_read(adapter, session, "snapshot.diff", json!({"name":id}))?
        } else {
            if no_start {
                return Err(BkError::state("NO_START", "Checking a reopened scene requires a disposable session. Retry without --no-start."));
            }
            let temp = tempfile::tempdir().map_err(|e| io_error(e.to_string()))?;
            let copy = temp.path().join("live.blend");
            crate::scene::save_copy(adapter, session, &copy)?;
            let published = store.blend_path(&record.revision)?;
            crate::scene::with_copy(adapter, &published, |isolated, name| {
                sync_mutation(isolated, name, "snapshot.save", json!({"name":id}), true)?;
                sync_mutation(isolated, name, "session.open", json!({"path":copy}), true)?;
                sync_read(isolated, name, "snapshot.diff", json!({"name":id}))
            })?
        };
        Ok(["added", "changed", "removed"]
            .iter()
            .any(|key| diff["summary"][*key] != 0))
    };
    if record.inspection != *live || changed()? {
        return Err(BkError::state("UNTRACKED_CHANGES", "Live scene differs from its published revision. Inspect it and run `bk sync` to preserve changes.")
            .fix_hint("Inspect the scene and run `bk sync` to preserve the changes before editing."));
    }
    Ok(())
}

pub fn run(config: &Config, command: Model, expected: Option<u64>) -> CommandResult {
    with_session(config, command.name(), |adapter, session, meta| {
        let scene = Scene {
            adapter,
            session,
            no_start: config.force_no_start,
            lock: acquire_writer_lock(config, session, None)?,
            store: HistoryStore::open(config, session)?,
        };
        let read = matches!(command, Model::History { .. } | Model::Select { .. });
        let mut result = CommandResult::success(meta, scene.apply(command, expected)?);
        if !read {
            result.commit = commit_state("committed");
            crate::live::refresh(config, adapter, session, &mut result);
        }
        Ok(result)
    })
}

fn request_id() -> String {
    format!(
        "bk-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    )
}
