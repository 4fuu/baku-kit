use crate::history::HistoryStore;
use crate::runtime::{
    acquire_writer_lock,
    adapter::BaAdapter,
    commands::{inspect_scene, with_session},
    io_error,
    protocol::{preview_failed, preview_succeeded, BkError, CommandResult},
    Config,
};
use crate::scene::{export_copy, save_copy};
use crate::viewer::{ComparisonFiles, Publisher, Server};
use serde_json::{json, Value};

fn viewer_error(error: crate::viewer::Error) -> BkError {
    BkError::state("VIEWER_ERROR", error.to_string())
}

fn comparison_files(report: &Value) -> ComparisonFiles {
    let path = |key: &str| report["paths"][key].as_str().unwrap().into();
    ComparisonFiles {
        left: path("left"),
        right: path("right"),
        overlay: path("overlay"),
        difference: path("difference"),
        opacity: report["comparison"]["opacity"].as_f64().unwrap(),
    }
}

fn publish(
    config: &Config,
    adapter: &BaAdapter,
    session: &str,
    comparison: Option<&Value>,
) -> Result<Value, BkError> {
    let store = HistoryStore::open(config, session)?;
    let head = store.head()?;
    let revision = head.head.as_deref().unwrap_or("live");
    let seq = head.sequence;
    let publisher = Publisher::open(store.root().join("viewer"), session).map_err(viewer_error)?;
    let render = || -> Result<_, BkError> {
        let work = tempfile::tempdir().map_err(|e| io_error(e.to_string()))?;
        let blend = if let Some(id) = &head.head {
            let record = store.revision(id)?;
            if !store.pending_requests()?.is_empty() {
                return Err(BkError::state(
                    "REQUEST_PENDING",
                    "Review pending edits with `bk history` before refreshing.",
                ));
            }
            crate::modeling::check_live(
                adapter,
                session,
                config.force_no_start,
                &store,
                &record,
                &inspect_scene(adapter, session)?,
            )?;
            if record.inspection["parts"]
                .as_array()
                .is_some_and(Vec::is_empty)
            {
                return publisher.publish_empty(seq, revision).map_err(viewer_error);
            }
            if let Some(report) = comparison {
                if publisher
                    .manifest()
                    .map_err(viewer_error)?
                    .is_some_and(|m| {
                        m.sequence == seq && m.displayed == revision && m.error.is_none()
                    })
                {
                    return publisher
                        .publish_comparison(seq, revision, comparison_files(report))
                        .map_err(viewer_error);
                }
            }
            store.blend_path(id)?
        } else {
            let inspection = inspect_scene(adapter, session)?;
            if inspection["parts"].as_array().is_some_and(Vec::is_empty) {
                return publisher.publish_empty(seq, revision).map_err(viewer_error);
            }
            let path = work.path().join("live.blend");
            save_copy(adapter, session, &path)?;
            path
        };
        if config.force_no_start {
            return Err(BkError::state(
                "NO_START",
                "Viewer export requires a disposable session",
            ));
        }
        let path = work.path().join("frame.glb");
        export_copy(adapter, &blend, &path)?;
        publisher
            .publish_scene(seq, revision, &path, comparison.map(comparison_files))
            .map_err(viewer_error)
    };
    match render() {
        Ok(m) => Ok(json!({"head":revision,"sequence":seq,"glb":m.glb,"displayed":m.displayed})),
        Err(error) => {
            publisher
                .publish_failure(seq, revision, &error.message)
                .map_err(viewer_error)?;
            Err(error)
        }
    }
}

fn enabled(config: &Config, session: &str) -> bool {
    config
        .home
        .join("scenes")
        .join(session)
        .join("viewer")
        .is_dir()
}

pub fn native(config: &Config, adapter: &BaAdapter, session: &str) -> Vec<Value> {
    if !enabled(config, session) {
        return vec![];
    }
    match publish(config, adapter, session, None) {
        Ok(_) => vec![],
        Err(error) => {
            vec![json!({"code":"VIEWER_STALE","message":error.message,"cause":error.code})]
        }
    }
}

pub fn refresh(config: &Config, adapter: &BaAdapter, session: &str, result: &mut CommandResult) {
    let comparison = (result.command == "compare").then_some(&result.data);
    if comparison.is_none() && !enabled(config, session) {
        return;
    }
    match publish(config, adapter, session, comparison) {
        Ok(frame) => {
            result.preview = preview_succeeded(None, None, None, None);
            result.preview["viewer"] = frame;
        }
        Err(error) => {
            result.preview = preview_failed(&error.to_json(), vec![]);
            let message = if comparison.is_some() {
                format!(
                    "Comparison files saved, but Viewer was not updated: {}",
                    error.message
                )
            } else {
                format!(
                    "{} Retry only `bk viewer --refresh`. Do not repeat the edit.",
                    error.message
                )
            };
            result
                .warnings
                .push(json!({"code":"VIEWER_STALE","message":message}));
        }
    }
}

pub fn run(config: &Config, port: u16, refresh_only: bool, json_mode: bool) -> CommandResult {
    with_session(config, "viewer", |adapter, session, meta| {
        let store = HistoryStore::open(config, session)?;
        let dir = store.root().join("viewer");
        let lock = acquire_writer_lock(config, session, None)?;
        if refresh_only {
            return Ok(CommandResult::success(
                meta,
                publish(config, adapter, session, None)?,
            ));
        }
        let html = include_bytes!("../viewer/dist/index.html");
        let server = Server::bind(port, &dir, html.as_slice()).map_err(viewer_error)?;
        let mut result = CommandResult::success(
            meta.clone(),
            json!({"url":server.origin(),"updates":"refresh_after_edit","session":session}),
        );
        if let Err(error) = publish(config, adapter, session, None) {
            result.warnings.push(error.to_json());
        }
        drop(lock);
        crate::emit(result, json_mode);
        server.serve().map_err(viewer_error)?;
        Ok(CommandResult::success(meta, json!({"closed":true})))
    })
}
