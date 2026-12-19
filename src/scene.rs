use crate::runtime::{
    acquire_writer_lock,
    adapter::BaAdapter,
    commands::{script_result, sync_mutation, sync_read, with_session},
    io_error,
    protocol::{BkError, CommandResult},
    resolve_output_path, Config,
};
use serde_json::{json, Value};
use std::path::Path;

const GLB: &str = include_str!("../scripts/glb.js");

fn save_copy(adapter: &BaAdapter, session: &str, path: &Path) -> Result<(), BkError> {
    sync_read(
        adapter,
        session,
        "session.save",
        json!({"path":path,"copy":true}),
    )?;
    Ok(())
}

fn export_copy(adapter: &BaAdapter, blend: &Path, dest: &Path) -> Result<Value, BkError> {
    let runtime = tempfile::tempdir().map_err(|e| io_error(e.to_string()))?;
    let isolated = BaAdapter::new(adapter.path.clone(), runtime.path().to_owned());
    let staging =
        tempfile::tempdir_in(dest.parent().unwrap()).map_err(|e| io_error(e.to_string()))?;
    let output = staging.path().join("asset.glb");
    let result = (|| {
        sync_mutation(&isolated, "x", "session.open", json!({"path":blend}), false)?;
        script_result(sync_mutation(
            &isolated,
            "x",
            "script.run",
            json!({"code":GLB,"params":{"action":"export","path":output}}),
            true,
        )?)
    })();
    let closed = sync_mutation(&isolated, "x", "session.shutdown", json!({}), true);
    let mut report = result?;
    closed?;
    if report["action"] != "export" || !output.is_file() {
        return Err(BkError::state(
            "EXPORT_FAILED",
            "Baku did not produce a GLB file",
        ));
    }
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
