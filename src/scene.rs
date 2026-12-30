use crate::compare::{self, CompareArgs};
use crate::history::HistoryStore;
use crate::runtime::{
    acquire_writer_lock,
    adapter::BaAdapter,
    commands::{script_result, sync_mutation, sync_read, with_session},
    io_error,
    protocol::{BkError, CommandResult, EXIT_NOT_FOUND},
    resolve_output_path, Config,
};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

mod animation;

pub(crate) const SIM_SCRIPT: &str = include_str!("../scripts/sim.js");

pub(crate) fn run_sim_gate_on_blend(
    adapter: &BaAdapter,
    blend: &Path,
    purpose: &str,
    device: &str,
    allow_live_cpu: bool,
) -> Result<crate::sim_gate::SimGateDecision, BkError> {
    let report = with_copy(adapter, blend, |isolated, session| {
        script_result(sync_mutation(
            isolated,
            session,
            "script.run",
            json!({
                "code": SIM_SCRIPT,
                "params": {
                    "action": "gate",
                    "purpose": purpose,
                    "device": device,
                    "allow_live_cpu": allow_live_cpu,
                }
            }),
            true,
        )?)
    })?;
    Ok(crate::sim_gate::evaluate_gate_report(
        &report,
        purpose,
        device,
        allow_live_cpu,
    ))
}

pub(crate) fn sim_gate_error(decision: &crate::sim_gate::SimGateDecision) -> BkError {
    let code = decision
        .code
        .clone()
        .unwrap_or_else(|| "SIMULATION_NOT_READY".to_string());
    let mut err = BkError::state(&code, decision.message.clone()).details(json!({
        "code": code,
        "remediation": decision.remediation,
        "live_cpu_fallback": decision.live_cpu_fallback,
    }));
    if !decision.remediation.is_empty() {
        err.fix_hint = Some(decision.remediation.join(" "));
    }
    err
}

pub(crate) fn prepare_character_import(
    path: &Path,
) -> Result<Option<animation::CharacterImport>, BkError> {
    animation::prepare_character_import(path)
}

pub(crate) fn run_glb_import(
    adapter: &BaAdapter,
    session: &str,
    path: &Path,
    labels: Value,
) -> Result<Value, BkError> {
    let path_str = path.display().to_string();
    if let Some(prepared) = prepare_character_import(path)? {
        let import_path = prepared.import_path.display().to_string();
        let params = json!({
            "action": "import",
            "path": path_str,
            "import_path": import_path,
            "character": prepared.params.clone(),
            "labels": labels,
        });
        let outcome = script_result(sync_mutation(
            adapter,
            session,
            "script.run",
            json!({"code": GLB, "params": params}),
            true,
        )?);
        drop(prepared);
        return outcome;
    }
    script_result(sync_mutation(
        adapter,
        session,
        "script.run",
        json!({"code": GLB, "params": {"action": "import", "path": path_str, "labels": labels}}),
        true,
    )?)
}

pub(crate) fn finish_export_glb(path: &Path, report: &mut Value) -> Result<(), BkError> {
    if let Some(motion) = report.as_object_mut().and_then(|map| map.remove("motion")) {
        animation::finish(path, motion)?;
    } else if let Some(character) = report
        .as_object_mut()
        .and_then(|map| map.remove("character"))
    {
        animation::finish_character(path, character)?;
        animation::verify_character_file(path)?;
    }
    Ok(())
}

const GLB: &str = include_str!("../scripts/glb.js");

fn snapshot_index(store: &HistoryStore) -> Result<Map<String, Value>, BkError> {
    let path = store.root().join("snapshots.json");
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| io_error(e.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(e) => Err(io_error(e.to_string())),
    }
}

pub fn index_snapshot(config: &Config, session: &str, snapshot: &Value) -> Result<(), BkError> {
    let store = HistoryStore::open(config, session)?;
    let mut index = snapshot_index(&store)?;
    let name = snapshot["name"]
        .as_str()
        .ok_or_else(|| io_error("Snapshot has no name"))?;
    index.retain(|_, item| {
        item["path"]
            .as_str()
            .is_some_and(|p| Path::new(p).is_file())
    });
    index.insert(name.to_owned(), snapshot.clone());
    std::fs::create_dir_all(store.root()).map_err(|e| io_error(e.to_string()))?;
    let file =
        tempfile::NamedTempFile::new_in(store.root()).map_err(|e| io_error(e.to_string()))?;
    serde_json::to_writer(&file, &index).map_err(|e| io_error(e.to_string()))?;
    file.persist(store.root().join("snapshots.json"))
        .map_err(|e| io_error(e.to_string()))?;
    Ok(())
}

fn variant(
    adapter: &BaAdapter,
    session: &str,
    store: &HistoryStore,
    name: &str,
    copy: &Path,
) -> Result<PathBuf, BkError> {
    let head = store.head()?;
    if let Some(branch) = head.branches.get(name) {
        return store.blend_path(branch);
    }
    match store.blend_path(name) {
        Ok(path) => return Ok(path),
        Err(e) if e.code == "REVISION_NOT_FOUND" => (),
        Err(e) => return Err(e),
    }
    let missing = || {
        BkError::new(
            "VARIANT_NOT_FOUND",
            format!("No branch, revision or live bk snapshot named '{name}'"),
            EXIT_NOT_FOUND,
        )
        .fix_hint("Check `bk history` or use `bk snapshot save --name NAME` in this session.")
    };
    let index = snapshot_index(store)?;
    let saved = index.get(name).ok_or_else(missing)?;
    let path = saved["path"]
        .as_str()
        .map(Path::new)
        .filter(|path| path.is_file())
        .ok_or_else(missing)?;
    let info = sync_read(adapter, session, "session.info", json!({}))?;
    if !info["snapshots"].as_array().into_iter().flatten().any(|s| {
        s["name"] == name && s["created_at"] == saved["created_at"] && s["bytes"] == saved["bytes"]
    }) {
        return Err(missing());
    }
    std::fs::copy(path, copy).map_err(|e| io_error(e.to_string()))?;
    Ok(copy.to_owned())
}

pub fn review(config: &Config, inputs: Option<&[String]>, args: &CompareArgs) -> CommandResult {
    let command = if inputs.is_some() {
        "compare"
    } else {
        "preview"
    };
    with_session(config, command, |adapter, session, meta| {
        if config.force_no_start {
            return Err(BkError::state(
                "NO_START",
                "Previews require a disposable session",
            ));
        }
        let temp = tempfile::tempdir().map_err(|e| io_error(e.to_string()))?;
        let _lock = acquire_writer_lock(config, session, None)?;
        let report = if let Some([left, right]) = inputs {
            let store = HistoryStore::open(config, session)?;
            let a = variant(adapter, session, &store, left, &temp.path().join("a.blend"))?;
            let b = variant(
                adapter,
                session,
                &store,
                right,
                &temp.path().join("b.blend"),
            )?;
            compare::compare_variants(config, session, left, &a, right, &b, args)?
        } else {
            let blend = temp.path().join("scene.blend");
            save_copy(adapter, session, &blend)?;
            match inputs {
                None => compare::preview(config, session, &blend, args)?,
                Some(paths) => compare::compare_reference(
                    config,
                    session,
                    &blend,
                    paths.first().map(Path::new),
                    args,
                )?,
            }
        };
        let mut result = CommandResult::success(meta, report);
        if inputs.is_some() {
            crate::live::refresh(config, adapter, session, &mut result);
        }
        Ok(result)
    })
}

pub(crate) fn save_copy(adapter: &BaAdapter, session: &str, path: &Path) -> Result<(), BkError> {
    sync_read(
        adapter,
        session,
        "session.save",
        json!({"path":path,"copy":true}),
    )?;
    Ok(())
}

pub(crate) fn with_copy<T>(
    adapter: &BaAdapter,
    blend: &Path,
    run: impl FnOnce(&BaAdapter, &str) -> Result<T, BkError>,
) -> Result<T, BkError> {
    let runtime = tempfile::tempdir().map_err(|e| io_error(e.to_string()))?;
    let isolated = BaAdapter::new(adapter.path.clone(), runtime.path().to_owned());
    let opened = sync_mutation(&isolated, "x", "session.open", json!({"path":blend}), false);
    let result = opened.and_then(|_| run(&isolated, "x"));
    let closed = sync_mutation(&isolated, "x", "session.shutdown", json!({}), true);
    let value = result?;
    closed?;
    Ok(value)
}

pub(crate) fn export_copy(
    adapter: &BaAdapter,
    blend: &Path,
    dest: &Path,
) -> Result<Value, BkError> {
    let staging =
        tempfile::tempdir_in(dest.parent().unwrap()).map_err(|e| io_error(e.to_string()))?;
    let output = staging.path().join("asset.glb");
    let mut report = with_copy(adapter, blend, |isolated, session| {
        script_result(sync_mutation(
            isolated,
            session,
            "script.run",
            json!({"code":GLB,"params":{"action":"export","path":output}}),
            true,
        )?)
    })?;
    if report["action"] != "export" || !output.is_file() {
        return Err(BkError::state(
            "EXPORT_FAILED",
            "Baku did not produce a GLB file",
        ));
    }
    finish_export_glb(&output, &mut report)?;
    std::fs::rename(output, dest)
        .map_err(|e| io_error(format!("Could not publish {}: {e}", dest.display())))?;
    report["path"] = json!(dest);
    Ok(report)
}

pub fn export(config: &Config, path: &Path) -> CommandResult {
    with_session(config, "export", |adapter, session, meta| {
        let dest = resolve_output_path(config, path)?;
        if dest
            .extension()
            .is_none_or(|ext| !ext.eq_ignore_ascii_case("glb"))
        {
            return Err(BkError::usage(
                "INVALID_PATH",
                "Expected a .glb output path",
            ));
        }
        if config.force_no_start {
            return Err(BkError::state(
                "NO_START",
                "GLB export requires starting a disposable session",
            ));
        }
        let temp = tempfile::tempdir().map_err(|e| io_error(e.to_string()))?;
        let blend = temp.path().join("scene.blend");
        {
            let _lock = acquire_writer_lock(config, session, None)?;
            save_copy(adapter, session, &blend)?;
        }
        Ok(CommandResult::success(
            meta,
            export_copy(adapter, &blend, &dest)?,
        ))
    })
}
