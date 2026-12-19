use crate::runtime::adapter::BaAdapter;
use crate::runtime::commands::{inspect_scene, script_result, sync_mutation, sync_read};
use crate::runtime::{io_error, protocol::BkError};
use serde_json::{json, Value};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub const GLB_SCRIPT: &str = include_str!("../../scripts/glb.js");
pub const DELIVERY_SCRIPT: &str = include_str!("../../scripts/delivery.js");
pub const VALIDATION_SCRIPT: &str = include_str!("../../scripts/validation.js");
pub const OPTIMIZE_SCRIPT: &str = include_str!("../../scripts/optimize.js");

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

pub fn run_script(
    adapter: &BaAdapter,
    session: &str,
    code: &str,
    params: Value,
    mutation: bool,
) -> Result<Value, BkError> {
    let payload = json!({ "code": code, "params": params });
    let reply = if mutation {
        sync_mutation(adapter, session, "script.run", payload, true)?
    } else {
        sync_read(adapter, session, "script.run", payload)?
    };
    script_result(reply)
}

pub fn delivery_action(
    adapter: &BaAdapter,
    session: &str,
    params: Value,
    mutation: bool,
) -> Result<Value, BkError> {
    run_script(adapter, session, DELIVERY_SCRIPT, params, mutation)
}

pub fn optimize_action(
    adapter: &BaAdapter,
    session: &str,
    params: Value,
    mutation: bool,
) -> Result<Value, BkError> {
    run_script(adapter, session, OPTIMIZE_SCRIPT, params, mutation)
}

pub fn validation_action(
    adapter: &BaAdapter,
    session: &str,
    root: &Path,
    params: Value,
) -> Result<Value, BkError> {
    let payload = json!({
        "code": VALIDATION_SCRIPT,
        "params": params,
        "root": root.display().to_string(),
    });
    let reply = sync_read(adapter, session, "script.run", payload)?;
    script_result(reply)
}

pub fn scene_inspection(adapter: &BaAdapter, session: &str) -> Result<Value, BkError> {
    inspect_scene(adapter, session)
}

pub fn with_isolated<T>(
    adapter_path: &Path,
    run: impl FnOnce(&BaAdapter) -> Result<T, BkError>,
) -> Result<T, BkError> {
    let runtime = tempfile::tempdir().map_err(|err| io_error(err.to_string()))?;
    let isolated = BaAdapter::new(adapter_path.to_path_buf(), runtime.path().to_path_buf());
    let result = run(&isolated);
    let _ = sync_mutation(&isolated, "x", "session.shutdown", json!({}), true);
    result
}

pub fn save_blend(isolated: &BaAdapter, path: &Path) -> Result<(), BkError> {
    sync_mutation(
        isolated,
        "x",
        "session.save",
        json!({ "path": path }),
        false,
    )?;
    Ok(())
}

pub fn open_blend(isolated: &BaAdapter, path: &Path) -> Result<(), BkError> {
    sync_mutation(
        isolated,
        "x",
        "session.open",
        json!({ "path": path }),
        false,
    )?;
    Ok(())
}

pub fn start_fresh(isolated: &BaAdapter) -> Result<(), BkError> {
    sync_mutation(
        isolated,
        "x",
        "session.reset",
        json!({ "width": 64, "height": 64 }),
        false,
    )?;
    Ok(())
}

pub fn write_json(path: &Path, value: &Value) -> Result<(), BkError> {
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|err| io_error(format!("Could not serialize {}: {err}", path.display())))?;
    std::fs::write(path, bytes)
        .map_err(|err| io_error(format!("Could not write {}: {err}", path.display())))
}

pub fn read_json(path: &Path) -> Result<Value, BkError> {
    let bytes = std::fs::read(path)
        .map_err(|err| io_error(format!("Could not read {}: {err}", path.display())))?;
    serde_json::from_slice(&bytes)
        .map_err(|err| io_error(format!("Invalid JSON in {}: {err}", path.display())))
}
