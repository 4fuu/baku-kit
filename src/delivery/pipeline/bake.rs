use super::*;
use crate::delivery::FreezePackage;
use crate::runtime::commands::{script_result, sync_mutation, with_session};
use crate::runtime::{parse_json_object, protocol::CommandResult};
use crate::studio::hash_file;
use clap::Args;

#[derive(Args, Debug)]
pub struct BakeArgs {
    /// New package directory for the frozen scene, map and bake.json
    out: PathBuf,
    /// JSON, @FILE or - with op (basecolor, normal or ao), part, target_uv and channel options
    #[arg(long)]
    params: String,
    #[arg(long, conflicts_with = "revision")]
    branch: Option<String>,
    #[arg(long)]
    revision: Option<String>,
}

fn invalid(message: impl Into<String>) -> BkError {
    BkError::state("BAKE_VERIFY_FAILED", message)
}

fn check_file(path: &Path, record: &Value) -> Result<(), BkError> {
    let (hash, bytes) = hash_file(path)?;
    if record["sha256"] != hash || record["bytes"] != bytes {
        return Err(invalid(format!("{} changed", path.display())));
    }
    Ok(())
}

fn sources(freeze: &FreezePackage) -> Result<BTreeMap<String, PathBuf>, BkError> {
    check_file(&freeze.source_blend, &freeze.manifest["source_blend"])?;
    let mut paths = BTreeMap::new();
    for file in freeze.manifest["dependencies"]["files"]
        .as_array()
        .ok_or_else(|| invalid("Missing dependencies"))?
    {
        let path = freeze.dir.join(
            file["package_path"]
                .as_str()
                .ok_or_else(|| invalid("Missing dependency path"))?,
        );
        check_file(&path, file)?;
        paths.insert(path.display().to_string(), path);
    }
    Ok(paths)
}

fn verify_data_map(path: &Path, output: &Value, op: &str) -> Result<Value, BkError> {
    let image = image::load_from_memory_with_format(
        &fs::read(path).map_err(|e| io_error(e.to_string()))?,
        image::ImageFormat::Png,
    )
    .map_err(|e| invalid(e.to_string()))?;
    let pixels = image
        .as_rgba8()
        .ok_or_else(|| invalid("Expected RGBA8 PNG"))?;
    if output["width"] != pixels.width()
        || output["height"] != pixels.height()
        || output["encoding"] != "noncolor"
    {
        return Err(invalid("Map size or encoding mismatch"));
    }
    let mut sum = 2166136261u32;
    for row in pixels.rows().rev() {
        for pixel in row {
            let [r, g, b, a] = pixel.0;
            if a != 255 || (op == "ao" && (r != g || r != b)) {
                return Err(invalid("Expected opaque pixels and grayscale AO"));
            }
            for byte in pixel.0 {
                sum = (sum ^ u32::from(byte)).wrapping_mul(16777619);
            }
        }
    }
    if output["rgba8_bottom_up_fnv1a"] != sum {
        return Err(invalid(
            "Decoded pixels differ from the checked bake buffer",
        ));
    }
    Ok(json!({"pixels_checked":pixels.len()/4,"rgba8_bottom_up_fnv1a":sum}))
}

fn package_paths(value: &mut Value, root: &Path) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(|v| package_paths(v, root)),
        Value::Object(fields) => {
            for (key, item) in fields {
                if matches!(
                    key.as_str(),
                    "path" | "file_path" | "image_resolved_path" | "output" | "parent"
                ) {
                    if let Some(relative) = item
                        .as_str()
                        .and_then(|s| Path::new(s).strip_prefix(root).ok())
                    {
                        *item = if relative.as_os_str().is_empty() {
                            json!(".")
                        } else {
                            json!(relative)
                        };
                    }
                }
                package_paths(item, root);
            }
        }
        _ => (),
    }
}

pub fn run(config: &Config, args: BakeArgs, expected: Option<u64>) -> CommandResult {
    with_session(config, "bake", |adapter, session, meta| {
        let mut params = parse_json_object(&args.params, "--params", &mut false)?;
        let op = params["op"].as_str().unwrap_or_default().to_owned();
        let code = match op.as_str() {
            "basecolor" => include_str!("../../../scripts/basecolor.js"),
            "normal" | "ao" => include_str!("../../../scripts/normal.js"),
            _ => {
                return Err(BkError::usage(
                    "INVALID_PARAMS",
                    "Expected op basecolor, normal or ao",
                ))
            }
        };
        if params.get("output").is_some() {
            return Err(BkError::usage(
                "INVALID_PARAMS",
                "The package determines the output path",
            ));
        }
        let source = args
            .branch
            .map(FreezeSource::Branch)
            .or_else(|| args.revision.map(FreezeSource::Revision))
            .unwrap_or_default();
        reject_final_output_symlink(&args.out)?;
        let out = resolve_output_path(config, &args.out)?;
        check_output_path(&out, &[])?;
        let _lock = acquire_output_lock(config, &out)?;
        let mut protected = collect_protected_paths(config, session, &source)?;
        check_output_path(&out, &protected)?;
        let parent = out
            .parent()
            .ok_or_else(|| invalid("Missing output parent"))?;
        fs::create_dir_all(parent).map_err(|e| io_error(e.to_string()))?;
        let stage = tempfile::tempdir_in(parent).map_err(|e| io_error(e.to_string()))?;
        let root = stage.path();
        let request = FreezeRequest::new(source).expect_sequence(expected);
        let freeze = freeze_scene(config, session, &request, &root.join("freeze"))?;
        protected.extend(protected_from_freeze(&freeze.manifest));
        check_output_path(&out, &protected)?;
        let (digest, bytes) = hash_file(&freeze.manifest_path)?;
        let files = sources(&freeze)?;
        let name = format!("{op}.png");
        let png = root.join(&name);
        params["output"] = json!(png);
        let mut result = with_isolated(&adapter.path, |isolated| {
            open_blend(isolated, &freeze.source_blend)?;
            let payload = json!({"root":root,"code":code,"params":params});
            script_result(sync_mutation(isolated, "x", "script.run", payload, true)?)
        })?;
        if result["ok"] != true {
            let error = &result["error"];
            return Err(BkError::state(
                error["code"].as_str().unwrap_or("BAKE_FAILED"),
                error["message"].as_str().unwrap_or("Bake failed"),
            )
            .fix_hint(error["hint"].as_str().unwrap_or("Check bake inputs"))
            .details(error["details"].clone()));
        }
        let report = &result["report"];
        let output = &report["output"];
        if result["operation"] != op
            || result["part"]["id"] != params["part"]
            || (op == "normal" && result["source_part"]["id"] != params["source_part"])
            || report["checks"]["all_ok"] != true
            || output["path"] != params["output"]
            || output["width"] != result["params"]["resolution"]
            || output["height"] != output["width"]
        {
            return Err(invalid("Incomplete or mismatched bake report"));
        }
        let (sha, size) = hash_file(&png)?;
        let readback = if op == "basecolor" {
            crate::bake_readback::verify_basecolor(report, &png, &files).map_err(invalid)?
        } else {
            verify_data_map(&png, output, &op)?
        };
        let artifact = json!({"path":name,"sha256":sha,"bytes":size});
        let manifest = json!({"path":"freeze/manifest.json","sha256":digest,"bytes":bytes});
        package_paths(&mut result, root);
        let data = json!({"schema":"bk.bake/1","freeze":manifest,"artifact":artifact,"readback":readback,"bake":result});
        write_json(&root.join("bake.json"), &data)?;
        sources(&freeze)?;
        check_file(&freeze.manifest_path, &manifest)?;
        check_file(&png, &artifact)?;
        check_output_path(&out, &protected)?;
        publish_new_directory(root, &out)?;
        Ok(CommandResult::success(meta, data))
    })
}
