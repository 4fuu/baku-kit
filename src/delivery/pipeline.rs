use crate::runtime::protocol::{BkError, EXIT_STATE};
use crate::runtime::{io_error, resolve_output_path, Config};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use super::checks::{
    evaluate_checks, gate_json, load_external_checks, CheckRecord, REQUIRED_RULES,
};
use super::common::{
    delivery_action, now_unix_ms, open_blend, run_script, scene_inspection, start_fresh,
    with_isolated, write_json, GLB_SCRIPT,
};
use super::formats::{bounds_from_json, bounds_match, parse_glb, parse_stl, Bounds, GlbReport};
use super::freeze::{freeze_scene, FreezeRequest, FreezeSource};
use super::sha256;

pub const DELIVERY_SCHEMA: &str = "bk.delivery/1";
const GLB_TOLERANCE_M: f64 = 1e-5;
const STL_TOLERANCE_MM: f64 = 1e-3;
const STL_READBACK_TOLERANCE_M: f64 = 1e-5;

#[derive(Debug, Clone)]
pub struct DeliverRequest {
    pub out: PathBuf,
    pub source: FreezeSource,
    pub expected_sequence: Option<u64>,
    pub check_reports: Vec<PathBuf>,
}

fn create_run_dir(parent: &Path, prefix: &str) -> Result<PathBuf, BkError> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    for attempt in 0..1000u32 {
        let path = parent.join(format!(
            "{}{}-{}-{}",
            prefix,
            std::process::id(),
            nanos,
            attempt
        ));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(io_error(format!(
                    "Could not create run directory {}: {err}",
                    path.display()
                )))
            }
        }
    }
    Err(io_error("Could not allocate a unique run directory"))
}

fn sanitized_name(raw: &str) -> String {
    let mut out: String = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if out.len() > 40 {
        out.truncate(40);
    }
    if out.is_empty() {
        out = "delivery".into();
    }
    out
}

fn copy_tree(src: &Path, dest: &Path) -> Result<(), BkError> {
    fs::create_dir_all(dest)
        .map_err(|err| io_error(format!("Could not create {}: {err}", dest.display())))?;
    if !src.is_dir() {
        return Ok(());
    }
    let entries = fs::read_dir(src)
        .map_err(|err| io_error(format!("Could not read {}: {err}", src.display())))?;
    for entry in entries {
        let entry = entry.map_err(|err| io_error(format!("Could not read directory entry: {err}")))?;
        let path = entry.path();
        let target = dest.join(entry.file_name());
        let metadata = entry
            .metadata()
            .map_err(|err| io_error(format!("Could not inspect {}: {err}", path.display())))?;
        if metadata.is_dir() {
            copy_tree(&path, &target)?;
        } else {
            fs::copy(&path, &target).map_err(|err| {
                io_error(format!(
                    "Could not copy {} to {}: {err}",
                    path.display(),
                    target.display()
                ))
            })?;
        }
    }
    Ok(())
}

fn prepare_work_copy(freeze_dir: &Path, work_dir: &Path) -> Result<PathBuf, BkError> {
    fs::create_dir_all(work_dir)
        .map_err(|err| io_error(format!("Could not create work directory: {err}")))?;
    let dependencies = freeze_dir.join("dependencies");
    if dependencies.is_dir() {
        copy_tree(&dependencies, &work_dir.join("dependencies"))?;
    }
    let work_blend = work_dir.join("source.blend");
    fs::copy(freeze_dir.join("source.blend"), &work_blend)
        .map_err(|err| io_error(format!("Could not copy frozen source for output: {err}")))?;
    Ok(work_blend)
}

fn export_glb(adapter_path: &Path, work_blend: &Path, out: &Path) -> Result<Value, BkError> {
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| io_error(format!("Could not create {}: {err}", parent.display())))?;
    }
    with_isolated(adapter_path, |isolated| {
        open_blend(isolated, work_blend)?;
        let report = run_script(
            isolated,
            "x",
            GLB_SCRIPT,
            json!({ "action": "export", "path": out }),
            true,
        )?;
        if report["action"] != "export" {
            return Err(BkError::state(
                "GLB_EXPORT_FAILED",
                "GLB export script returned an unexpected action",
            ));
        }
        if !out.is_file() {
            return Err(BkError::state(
                "GLB_EXPORT_FAILED",
                format!("GLB export did not produce {}", out.display()),
            ));
        }
        Ok(report)
    })
}

fn export_stl(adapter_path: &Path, work_blend: &Path, out: &Path) -> Result<Value, BkError> {
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| io_error(format!("Could not create {}: {err}", parent.display())))?;
    }
    with_isolated(adapter_path, |isolated| {
        open_blend(isolated, work_blend)?;
        let report = delivery_action(
            isolated,
            "x",
            json!({ "action": "export_stl", "path": out }),
            true,
        )?;
        if report["action"] != "export_stl" {
            return Err(BkError::state(
                "STL_EXPORT_FAILED",
                "STL export script returned an unexpected action",
            ));
        }
        if !out.is_file() {
            return Err(BkError::state(
                "STL_EXPORT_FAILED",
                format!("STL export did not produce {}", out.display()),
            ));
        }
        Ok(report)
    })
}

fn readback_glb(adapter_path: &Path, glb: &Path) -> Result<(Value, Value, Value), BkError> {
    with_isolated(adapter_path, |isolated| {
        start_fresh(isolated)?;
        let import = run_script(
            isolated,
            "x",
            GLB_SCRIPT,
            json!({ "action": "import", "path": glb }),
            true,
        )?;
        let geometry = scene_inspection(isolated, "x")?;
        let inventory = delivery_action(
            isolated,
            "x",
            json!({ "action": "inspect" }),
            false,
        )?;
        Ok((import, geometry, inventory))
    })
}

fn readback_stl(adapter_path: &Path, stl: &Path) -> Result<(Value, Value), BkError> {
    with_isolated(adapter_path, |isolated| {
        start_fresh(isolated)?;
        let import = delivery_action(
            isolated,
            "x",
            json!({ "action": "import_stl", "path": stl }),
            true,
        )?;
        let geometry = scene_inspection(isolated, "x")?;
        Ok((import, geometry))
    })
}

fn bounds_difference(a: &Bounds, b: &Bounds) -> f64 {
    let mut diff = 0.0f64;
    for axis in 0..3 {
        diff = diff.max((a.min[axis] - b.min[axis]).abs());
        diff = diff.max((a.max[axis] - b.max[axis]).abs());
    }
    diff
}

fn scaled_bounds(bounds: &Bounds, factor: f64) -> Bounds {
    Bounds {
        min: [
            bounds.min[0] * factor,
            bounds.min[1] * factor,
            bounds.min[2] * factor,
        ],
        max: [
            bounds.max[0] * factor,
            bounds.max[1] * factor,
            bounds.max[2] * factor,
        ],
    }
}

fn parts_by_name(parts: &Value) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    for part in parts.as_array().into_iter().flatten() {
        if let Some(name) = part["name"].as_str() {
            out.insert(name.to_string(), part.clone());
        }
    }
    out
}

fn rewrite_prefix(value: &mut Value, from: &str, to: &str) {
    match value {
        Value::String(text) => {
            if let Some(rest) = text.strip_prefix(from) {
                *text = format!("{to}{rest}");
            }
        }
        Value::Array(items) => {
            for item in items {
                rewrite_prefix(item, from, to);
            }
        }
        Value::Object(map) => {
            for item in map.values_mut() {
                rewrite_prefix(item, from, to);
            }
        }
        _ => {}
    }
}

fn used_materials(inventory: &Value) -> BTreeSet<String> {
    let mut used = BTreeSet::new();
    for object in inventory["objects"].as_array().into_iter().flatten() {
        if object["type"] != "MESH" {
            continue;
        }
        for slot in object["material_slots"].as_array().into_iter().flatten() {
            if let Some(name) = slot["name"].as_str() {
                if !name.is_empty() {
                    used.insert(name.to_string());
                }
            }
        }
        for name in object["data_materials"].as_array().into_iter().flatten() {
            if let Some(name) = name.as_str() {
                if !name.is_empty() {
                    used.insert(name.to_string());
                }
            }
        }
    }
    used
}

fn material_channel_to_gltf(channel: &str) -> Option<&'static str> {
    match channel {
        "Base Color" | "Alpha" => Some("baseColorTexture"),
        "Normal" => Some("normalTexture"),
        "Roughness" | "Metallic" => Some("metallicRoughnessTexture"),
        "Emission Color" | "Emission" => Some("emissiveTexture"),
        _ => None,
    }
}

struct WebIdsAnalysis {
    issues: Vec<Value>,
    id_mismatches: usize,
    hierarchy_mismatches: usize,
    export_ids: Value,
    raw_ids: Value,
    readback_ids: Value,
}

fn analyze_web_ids(
    source_parts: &BTreeMap<String, Value>,
    export_parts: &BTreeMap<String, Value>,
    readback_parts: &BTreeMap<String, Value>,
    readback_geometry_parts: &BTreeMap<String, Value>,
    glb: &GlbReport,
) -> WebIdsAnalysis {
    let mut issues = Vec::new();
    let mut id_mismatches = 0usize;
    let mut hierarchy_mismatches = 0usize;
    let mut seen_ids: BTreeSet<String> = BTreeSet::new();
    let raw_nodes: BTreeMap<String, &super::formats::GlbNode> = glb
        .nodes
        .iter()
        .map(|node| (node.name.clone(), node))
        .collect();

    if export_parts.keys().collect::<Vec<_>>() != source_parts.keys().collect::<Vec<_>>() {
        id_mismatches += 1;
        issues.push(json!({
            "kind": "part_name_set",
            "export_parts": export_parts.keys().collect::<Vec<_>>(),
            "source_parts": source_parts.keys().collect::<Vec<_>>(),
        }));
    }
    for (name, part) in export_parts {
        let id = &part["id"];
        let valid = id.as_str().is_some_and(|text| !text.trim().is_empty());
        if !valid {
            id_mismatches += 1;
            issues.push(json!({ "kind": "invalid_export_id", "name": name, "id": id }));
        } else if !seen_ids.insert(id.as_str().unwrap_or("").to_string()) {
            id_mismatches += 1;
            issues.push(json!({ "kind": "duplicate_export_id", "name": name, "id": id }));
        }
        if let Some(source) = source_parts.get(name) {
            let source_id = &source["id"];
            if source_id.is_string() && !source_id.as_str().unwrap_or("").trim().is_empty() && source_id != id {
                id_mismatches += 1;
                issues.push(json!({
                    "kind": "source_id_changed",
                    "name": name,
                    "source_id": source_id,
                    "export_id": id,
                }));
            }
        }
        let expected_parent = &part["parent"];
        let raw = raw_nodes.get(name);
        match raw {
            Some(node) => {
                let raw_id = node.id.clone().unwrap_or(Value::Null);
                if &raw_id != id {
                    id_mismatches += 1;
                    issues.push(json!({
                        "kind": "raw_id_mismatch",
                        "name": name,
                        "export_id": id,
                        "raw_id": raw_id,
                    }));
                }
                let raw_parent_id = node
                    .parent
                    .as_ref()
                    .and_then(|parent_name| raw_nodes.get(parent_name))
                    .and_then(|parent| parent.id.clone())
                    .unwrap_or(Value::Null);
                if &raw_parent_id != expected_parent {
                    hierarchy_mismatches += 1;
                    issues.push(json!({
                        "kind": "raw_parent_mismatch",
                        "name": name,
                        "export_parent": expected_parent,
                        "raw_parent": raw_parent_id,
                    }));
                }
            }
            None => {
                id_mismatches += 1;
                issues.push(json!({ "kind": "raw_node_missing", "name": name, "id": id }));
            }
        }
        for (label, map) in [
            ("readback_import", readback_parts),
            ("readback_inspect", readback_geometry_parts),
        ] {
            match map.get(name) {
                Some(other) => {
                    if &other["id"] != id {
                        id_mismatches += 1;
                        issues.push(json!({
                            "kind": "readback_id_mismatch",
                            "source": label,
                            "name": name,
                            "export_id": id,
                            "readback_id": other["id"],
                        }));
                    }
                    if &other["parent"] != expected_parent {
                        hierarchy_mismatches += 1;
                        issues.push(json!({
                            "kind": "readback_parent_mismatch",
                            "source": label,
                            "name": name,
                            "export_parent": expected_parent,
                            "readback_parent": other["parent"],
                        }));
                    }
                }
                None => {
                    id_mismatches += 1;
                    issues.push(json!({
                        "kind": "readback_part_missing",
                        "source": label,
                        "name": name,
                    }));
                }
            }
        }
    }
    for duplicate in &glb.duplicate_ids {
        id_mismatches += 1;
        issues.push(json!({ "kind": "raw_duplicate_id", "id": duplicate }));
    }
    let export_ids: Value = export_parts
        .iter()
        .map(|(name, part)| json!({ "name": name, "id": part["id"], "parent": part["parent"] }))
        .collect();
    let raw_ids: Value = glb
        .nodes
        .iter()
        .map(|node| json!({ "name": node.name, "id": node.id, "parent": node.parent }))
        .collect();
    let readback_ids: Value = readback_parts
        .iter()
        .map(|(name, part)| json!({ "name": name, "id": part["id"], "parent": part["parent"] }))
        .collect();
    WebIdsAnalysis {
        issues,
        id_mismatches,
        hierarchy_mismatches,
        export_ids,
        raw_ids,
        readback_ids,
    }
}

struct MaterialAnalysis {
    issues: Vec<Value>,
    complex_materials: Vec<String>,
    expected_materials: Vec<String>,
    raw_materials: Vec<String>,
    readback_materials: Vec<String>,
}

fn analyze_materials(
    inventory: &Value,
    dependencies: &Value,
    glb: &GlbReport,
    readback_inventory: &Value,
) -> MaterialAnalysis {
    let used = used_materials(inventory);
    let expected_materials: Vec<String> = used.iter().cloned().collect();
    let source_materials: BTreeMap<String, Value> = inventory["materials"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|mat| mat["name"].as_str().map(|name| (name.to_string(), mat.clone())))
        .collect();
    let source_images: BTreeMap<String, Value> = dependencies["images"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|img| img["name"].as_str().map(|name| (name.to_string(), img.clone())))
        .collect();
    let raw_materials: BTreeMap<String, &super::formats::GlbMaterial> = glb
        .materials
        .iter()
        .map(|mat| (mat.name.clone(), mat))
        .collect();
    let readback_materials: BTreeMap<String, Value> = readback_inventory["materials"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|mat| mat["name"].as_str().map(|name| (name.to_string(), mat.clone())))
        .collect();
    let readback_images: BTreeMap<String, Value> = readback_inventory["images"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|img| img["name"].as_str().map(|name| (name.to_string(), img.clone())))
        .collect();
    let mut issues = Vec::new();
    let mut complex_materials = Vec::new();
    for name in &expected_materials {
        if !raw_materials.contains_key(name) {
            issues.push(json!({
                "kind": "material_missing_in_glb",
                "material": name,
            }));
        }
        if !readback_materials.contains_key(name) {
            issues.push(json!({
                "kind": "material_missing_in_readback",
                "material": name,
            }));
        }
        let Some(source_mat) = source_materials.get(name) else {
            continue;
        };
        let nodes = source_mat["nodes"].as_array().cloned().unwrap_or_default();
        let complex = nodes.iter().any(|node| {
            let node_type = node["type"].as_str().unwrap_or("");
            !matches!(node_type, "BSDF_PRINCIPLED" | "OUTPUT_MATERIAL" | "TEX_IMAGE")
        });
        if complex {
            complex_materials.push(name.clone());
        }
        for link in source_mat["image_links"].as_array().into_iter().flatten() {
            let image_name = link["image"].as_str().unwrap_or("");
            let channel = link["channel"].as_str().unwrap_or("");
            let Some(gltf_channel) = material_channel_to_gltf(channel) else {
                continue;
            };
            let Some(raw_mat) = raw_materials.get(name) else {
                continue;
            };
            let raw_texture = raw_mat
                .textures
                .iter()
                .find(|texture| texture.channel == gltf_channel);
            match raw_texture {
                Some(texture) => {
                    let source_img = source_images.get(image_name);
                    if let Some(source_img) = source_img {
                        if source_img["storage"] == "file" {
                            let expected_sha = source_img["sha256"].as_str().unwrap_or("");
                            if texture.image_sha256.as_deref() != Some(expected_sha) {
                                issues.push(json!({
                                    "kind": "texture_bytes_mismatch",
                                    "material": name,
                                    "channel": channel,
                                    "gltf_channel": gltf_channel,
                                    "image": image_name,
                                    "expected_sha256": expected_sha,
                                    "glb_sha256": texture.image_sha256,
                                }));
                            }
                        } else if texture.image_sha256.is_none() {
                            issues.push(json!({
                                "kind": "texture_missing_in_glb",
                                "material": name,
                                "channel": channel,
                                "gltf_channel": gltf_channel,
                                "image": image_name,
                            }));
                        }
                    }
                }
                None => issues.push(json!({
                    "kind": "material_texture_channel_missing",
                    "material": name,
                    "channel": channel,
                    "gltf_channel": gltf_channel,
                    "image": image_name,
                })),
            }
            let Some(readback_mat) = readback_materials.get(name) else {
                continue;
            };
            let linked = readback_mat["image_links"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|candidate| {
                    candidate["channel"].as_str() == Some(channel)
                        && candidate["image"]
                            .as_str()
                            .is_some_and(|linked_name| !linked_name.is_empty())
                });
            if !linked {
                issues.push(json!({
                    "kind": "readback_texture_link_missing",
                    "material": name,
                    "channel": channel,
                    "image": image_name,
                }));
            }
            let readback_image = readback_mat["image_links"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|candidate| candidate["channel"].as_str() == Some(channel))
                .and_then(|candidate| candidate["image"].as_str())
                .and_then(|image| readback_images.get(image));
            if let Some(readback_image) = readback_image {
                if !readback_image["packed"].as_bool().unwrap_or(false) {
                    issues.push(json!({
                        "kind": "readback_image_not_packed",
                        "material": name,
                        "image": image_name,
                    }));
                }
                if let Some(source_img) = source_images.get(image_name) {
                    let source_size = source_img["size"].as_array().cloned().unwrap_or_default();
                    let read_size = readback_image["size"].as_array().cloned().unwrap_or_default();
                    if !source_size.is_empty() && source_size != read_size {
                        issues.push(json!({
                            "kind": "readback_image_size_mismatch",
                            "material": name,
                            "image": image_name,
                            "source_size": source_size,
                            "readback_size": read_size,
                        }));
                    }
                }
            }
        }
    }
    MaterialAnalysis {
        issues,
        complex_materials,
        expected_materials,
        raw_materials: raw_materials.keys().cloned().collect(),
        readback_materials: readback_materials.keys().cloned().collect(),
    }
}

struct TextureAnalysis {
    expected_hashes: BTreeMap<String, String>,
    matched: Vec<Value>,
    missing_hashes: Vec<Value>,
    readback_packed: bool,
    raw_embedded_hashes: Vec<String>,
    readback_images: Value,
    source_material_images: usize,
}

fn analyze_textures(
    dependencies: &Value,
    glb: &GlbReport,
    readback_inventory: &Value,
) -> TextureAnalysis {
    let mut expected_hashes = BTreeMap::new();
    let mut source_material_images = 0usize;
    for image in dependencies["images"].as_array().into_iter().flatten() {
        let has_material_usage = image["usages"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|usage| usage["scope"].as_str() == Some("material"));
        if !has_material_usage {
            continue;
        }
        source_material_images += 1;
        if image["storage"].as_str() == Some("file") {
            if let (Some(name), Some(sha)) = (
                image["name"].as_str(),
                image["sha256"].as_str(),
            ) {
                expected_hashes.insert(name.to_string(), sha.to_string());
            }
        }
    }
    let raw_hashes: BTreeSet<String> = glb
        .images
        .iter()
        .filter_map(|image| image.sha256.clone())
        .collect();
    let mut matched = Vec::new();
    let mut missing_hashes = Vec::new();
    for (name, sha) in &expected_hashes {
        if raw_hashes.contains(sha) {
            matched.push(json!({ "image": name, "sha256": sha, "matched": true }));
        } else {
            missing_hashes.push(json!({ "image": name, "sha256": sha, "matched": false }));
        }
    }
    let readback_images: Vec<Value> = readback_inventory["images"]
        .as_array()
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    let readback_packed = readback_images.iter().all(|image| {
        image["packed"].as_bool().unwrap_or(false)
            && image["size"]
                .as_array()
                .is_some_and(|size| size.iter().any(|v| v.as_f64().unwrap_or(0.0) > 0.0))
    });
    TextureAnalysis {
        expected_hashes,
        matched,
        missing_hashes,
        readback_packed,
        raw_embedded_hashes: raw_hashes.into_iter().collect(),
        readback_images: Value::Array(readback_images),
        source_material_images,
    }
}

fn analyze_preservation(
    inventory: &Value,
    dependencies: &Value,
    materials: &MaterialAnalysis,
    textures: &TextureAnalysis,
    ids: &WebIdsAnalysis,
    web_materials_pass: bool,
    web_ids_pass: bool,
    web_hierarchy_pass: bool,
    web_textures_pass: bool,
) -> (Value, Vec<Value>) {
    let counts = &inventory["counts"];
    let armatures = counts["armatures"].as_u64().unwrap_or(0);
    let actions = counts["actions"].as_u64().unwrap_or(0);
    let materials_present = !materials.expected_materials.is_empty();
    let ids_present = inventory["objects"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|object| !object["id"].is_null());
    let hierarchy_present = inventory["objects"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|object| !object["parent"].is_null() || object["type"] != "MESH");
    let images = dependencies["images"].as_array().cloned().unwrap_or_default();
    let textures_present = !images.is_empty();
    let mut losses = Vec::new();

    let glb_materials = if !materials_present {
        "not_present"
    } else if !materials.complex_materials.is_empty() || !web_materials_pass {
        if materials.expected_materials.iter().all(|name| {
            materials.raw_materials.contains(name) && materials.readback_materials.contains(name)
        }) {
            "partial"
        } else {
            "lost"
        }
    } else {
        "preserved"
    };
    let glb_hierarchy = if web_hierarchy_pass { "preserved" } else { "lost" };
    let glb_ids = if web_ids_pass { "preserved" } else { "lost" };
    let glb_textures = if !textures_present {
        "not_present"
    } else if web_textures_pass {
        "preserved"
    } else if !textures.raw_embedded_hashes.is_empty() {
        "partial"
    } else {
        "lost"
    };
    let glb_skeleton = if armatures > 0 { "lost" } else { "not_present" };
    let glb_actions = if actions > 0 { "lost" } else { "not_present" };
    if !materials.complex_materials.is_empty() {
        losses.push(json!({
            "format": "glb",
            "kind": "material_nodes",
            "detail": "Procedural material node graphs are reduced to glTF PBR channels.",
            "items": materials.complex_materials,
        }));
    }
    if armatures > 0 {
        losses.push(json!({
            "format": "glb",
            "kind": "skeleton",
            "detail": "Static GLB delivery does not carry armatures.",
            "items": inventory["armatures"],
        }));
    }
    if actions > 0 {
        losses.push(json!({
            "format": "glb",
            "kind": "actions",
            "detail": "Static GLB delivery does not carry animation actions.",
            "items": inventory["actions"],
        }));
    }
    let material_dep_hashes: BTreeSet<&str> = textures.expected_hashes.values().map(String::as_str).collect();
    let mut glb_unembedded = Vec::new();
    for image in &images {
        if image["storage"] == "file" {
            if let Some(sha) = image["sha256"].as_str() {
                if !material_dep_hashes.contains(sha) {
                    glb_unembedded.push(json!({
                        "name": image["name"],
                        "sha256": sha,
                        "usages": image["usages"],
                    }));
                }
            }
        }
    }
    if !glb_unembedded.is_empty() {
        losses.push(json!({
            "format": "glb",
            "kind": "dependency_not_embedded",
            "detail": "Frozen dependencies without a material output channel are not exported into the static GLB.",
            "items": glb_unembedded,
        }));
    }

    let stl_materials = if materials_present { "lost" } else { "not_present" };
    let stl_hierarchy = if hierarchy_present { "lost" } else { "not_present" };
    let stl_ids = if ids_present { "lost" } else { "not_present" };
    let stl_textures = if textures_present { "lost" } else { "not_present" };
    let stl_skeleton = if armatures > 0 { "lost" } else { "not_present" };
    let stl_actions = if actions > 0 { "lost" } else { "not_present" };
    if materials_present {
        losses.push(json!({
            "format": "stl",
            "kind": "materials",
            "detail": "STL stores triangles only; material names, slots and assignments are lost.",
            "items": materials.expected_materials,
        }));
    }
    if textures_present {
        losses.push(json!({
            "format": "stl",
            "kind": "textures",
            "detail": "STL carries no textures, UVs or material links; frozen image bytes are not embedded.",
            "items": images.iter().map(|image| json!({
                "name": image["name"],
                "sha256": image["sha256"],
                "storage": image["storage"],
            })).collect::<Vec<_>>(),
        }));
    }
    if ids_present {
        losses.push(json!({
            "format": "stl",
            "kind": "ids",
            "detail": "STL has no part identifiers; part identity is lost after export.",
            "items": inventory["objects"].as_array().into_iter().flatten()
                .filter(|object| !object["id"].is_null())
                .map(|object| json!({"name": object["name"], "id": object["id"]}))
                .collect::<Vec<_>>(),
        }));
    }
    if hierarchy_present {
        losses.push(json!({
            "format": "stl",
            "kind": "hierarchy",
            "detail": "STL flattens evaluated geometry into triangles; object hierarchy is lost.",
            "items": inventory["objects"].as_array().into_iter().flatten()
                .filter(|object| object["type"] != "MESH" || !object["parent"].is_null())
                .map(|object| json!({"name": object["name"], "type": object["type"], "parent": object["parent"]}))
                .collect::<Vec<_>>(),
        }));
    }
    if armatures > 0 {
        losses.push(json!({
            "format": "stl",
            "kind": "skeleton",
            "detail": "STL does not carry armatures.",
            "items": inventory["armatures"],
        }));
    }
    if actions > 0 {
        losses.push(json!({
            "format": "stl",
            "kind": "actions",
            "detail": "STL does not carry animation actions.",
            "items": inventory["actions"],
        }));
    }
    let preservation = json!({
        "glb": {
            "materials": glb_materials,
            "hierarchy": glb_hierarchy,
            "ids": glb_ids,
            "skeleton": glb_skeleton,
            "actions": glb_actions,
            "textures": glb_textures,
        },
        "stl": {
            "materials": stl_materials,
            "hierarchy": stl_hierarchy,
            "ids": stl_ids,
            "skeleton": stl_skeleton,
            "actions": stl_actions,
            "textures": stl_textures,
        },
        "notes": {
            "glb_id_issues": ids.issues,
            "glb_textures": textures.matched,
        },
    });
    (preservation, losses)
}

fn add_check(
    records: &mut Vec<CheckRecord>,
    stage: &str,
    rule: &str,
    measured: Value,
    unit: &str,
    threshold: Value,
    evidence: Value,
    passed: bool,
    message: &str,
) {
    let mut record = CheckRecord::required(
        stage, rule, measured, unit, threshold, evidence, passed, message,
    );
    if !passed {
        record.message = Some(format!("FAILED: {message}"));
    }
    records.push(record);
}

fn staging_failure_manifest(
    staging: &Path,
    out: &Path,
    error: &BkError,
) -> Result<(), BkError> {
    let manifest_path = staging.join("manifest.json");
    let mut manifest = if manifest_path.is_file() {
        super::common::read_json(&manifest_path).unwrap_or_else(|_| json!({}))
    } else {
        json!({ "schema": DELIVERY_SCHEMA, "created_at_unix_ms": now_unix_ms() })
    };
    manifest["result"] = json!({
        "command_ok": false,
        "checks_passed": false,
        "allowed_to_publish": false,
        "published": false,
    });
    manifest["error"] = json!({
        "code": error.code,
        "message": error.message,
        "details": error.details,
    });
    manifest["output"] = json!(out.display().to_string());
    manifest["diagnostics"] = json!(true);
    write_json(&manifest_path, &manifest)?;
    write_json(
        &staging.join("error.json"),
        &json!({
            "schema": "bk.delivery.error/1",
            "created_at_unix_ms": now_unix_ms(),
            "error": {
                "code": error.code,
                "message": error.message,
                "fix_hint": error.fix_hint,
                "details": error.details,
            },
        }),
    )?;
    Ok(())
}

fn swap_publish(staging: &Path, out: &Path, parent: &Path) -> Result<(), BkError> {
    if out.exists() {
        if !out.is_dir() {
            return Err(BkError::state(
                "OUTPUT_NOT_DIRECTORY",
                format!("Output path {} exists and is not a directory.", out.display()),
            ));
        }
        let backup = create_run_dir(parent, ".bk-delivery-backup-")?;
        fs::remove_dir(&backup).ok();
        fs::rename(out, &backup).map_err(|err| {
            io_error(format!(
                "Could not move previous output {} aside: {err}",
                out.display()
            ))
        })?;
        match fs::rename(staging, out) {
            Ok(()) => {
                let _ = fs::remove_dir_all(&backup);
                Ok(())
            }
            Err(err) => {
                let _ = fs::rename(&backup, out);
                Err(io_error(format!(
                    "Could not publish package to {}: {err}",
                    out.display()
                )))
            }
        }
    } else {
        fs::rename(staging, out)
            .map_err(|err| io_error(format!("Could not publish package to {}: {err}", out.display())))
    }
}

fn deliver_stage(
    config: &Config,
    session: &str,
    request: &DeliverRequest,
    out: &Path,
    staging: &Path,
) -> Result<Value, BkError> {
    let adapter = config.adapter()?;
    let freeze_request = FreezeRequest::new(request.source.clone())
        .expect_sequence(request.expected_sequence);
    let freeze_dir = staging.join("freeze");
    let freeze = freeze_scene(config, session, &freeze_request, &freeze_dir)?;
    let freeze_manifest = super::common::read_json(&freeze.manifest_path)?;
    if freeze_manifest != freeze.manifest {
        return Err(BkError::state(
            "FREEZE_VERIFY_FAILED",
            "Freeze manifest on disk differs from the returned manifest",
        ));
    }
    let freeze_dir = freeze.dir;
    let inventory = freeze_manifest["inventory"].clone();
    let source_geometry = freeze_manifest["geometry"].clone();
    let source_bounds = bounds_from_json(&source_geometry["bounds"]).ok_or_else(|| {
        BkError::state(
            "FREEZE_VERIFY_FAILED",
            "Frozen source inspection has no world bounds",
        )
    })?;
    let source_triangles = source_geometry["triangles"].as_u64().unwrap_or(0);
    let dependencies = freeze_manifest["dependencies"].clone();
    let freeze_source_sha = freeze_manifest["source_blend"]["sha256"]
        .as_str()
        .unwrap_or("")
        .to_string();
    let expected_stl_bounds = scaled_bounds(&source_bounds, 1000.0);

    let work_dir = staging.join(".work");
    let web_work = prepare_work_copy(&freeze_dir, &work_dir.join("web"))?;
    let print_work = prepare_work_copy(&freeze_dir, &work_dir.join("print"))?;
    let glb_path = staging.join("web").join("asset.glb");
    let stl_path = staging.join("print").join("asset.stl");
    let mut glb_export = export_glb(&adapter.path, &web_work, &glb_path)?;
    let mut stl_export = export_stl(&adapter.path, &print_work, &stl_path)?;
    let (glb_sha, glb_bytes) = sha256::hash_file(&glb_path)
        .map_err(|err| io_error(format!("Could not hash GLB: {err}")))?;
    let (stl_sha, stl_bytes) = sha256::hash_file(&stl_path)
        .map_err(|err| io_error(format!("Could not hash STL: {err}")))?;
    let glb_raw = parse_glb(&glb_path)?;
    let stl_raw = parse_stl(&stl_path)?;
    let (mut glb_import, glb_readback_geometry, glb_readback_inventory) =
        readback_glb(&adapter.path, &glb_path)?;
    let (mut stl_import, stl_readback_geometry) = readback_stl(&adapter.path, &stl_path)?;
    let staging_prefix = staging.display().to_string();
    let output_prefix = out.display().to_string();
    for value in [
        &mut glb_export,
        &mut stl_export,
        &mut glb_import,
        &mut stl_import,
    ] {
        rewrite_prefix(value, &staging_prefix, &output_prefix);
    }


    let (freeze_sha_after, _) = sha256::hash_file(&freeze.source_blend)
        .map_err(|err| io_error(format!("Could not hash frozen source: {err}")))?;
    let freeze_source_intact = freeze_sha_after == freeze_source_sha;
    let mut frozen_files_ok = true;
    let mut frozen_file_evidence = Vec::new();
    for file in dependencies["files"].as_array().into_iter().flatten() {
        let package_path = file["package_path"].as_str().unwrap_or("");
        let expected = file["sha256"].as_str().unwrap_or("");
        let path = freeze_dir.join(package_path);
        let actual = sha256::hash_file(&path).ok();
        let matched = actual
            .as_ref()
            .is_some_and(|(sha, _)| sha == expected);
        if !matched {
            frozen_files_ok = false;
        }
        frozen_file_evidence.push(json!({
            "package_path": package_path,
            "expected_sha256": expected,
            "actual_sha256": actual.as_ref().map(|(sha, _)| sha.clone()),
            "matched": matched,
        }));
    }
    let mut records: Vec<CheckRecord> = Vec::new();
    add_check(
        &mut records,
        "freeze",
        "freeze.source_integrity",
        json!(freeze_source_sha),
        "sha256",
        json!("frozen source hash unchanged after exports"),
        json!({
            "source": freeze_manifest["source"],
            "source_blend": freeze_manifest["source_blend"],
            "runtime_version": freeze_manifest["runtime_version"],
            "hash_before": freeze_source_sha,
            "hash_after": freeze_sha_after,
        }),
        freeze_source_intact,
        "frozen source blend matches its recorded digest before and after output copies",
    );
    add_check(
        &mut records,
        "freeze",
        "freeze.dependencies_complete",
        json!(dependencies["files"].as_array().map(Vec::len).unwrap_or(0)),
        "files",
        json!("all external images frozen with unchanged digests"),
        json!({
            "images": dependencies["images"],
            "files": frozen_file_evidence,
            "libraries": dependencies["libraries"],
            "unsupported": dependencies["unsupported"],
        }),
        frozen_files_ok
            && dependencies["libraries"].as_array().is_some_and(Vec::is_empty)
            && dependencies["unsupported"].as_array().is_some_and(Vec::is_empty),
        "external dependencies are frozen as package files and verified byte for byte",
    );

    let raw_web_bounds = glb_raw.bounds_zup_meters;
    let web_raw_bounds_pass = raw_web_bounds
        .as_ref()
        .is_some_and(|bounds| bounds_match(bounds, &source_bounds, GLB_TOLERANCE_M));
    let web_raw_bounds_diff = raw_web_bounds
        .as_ref()
        .map(|bounds| bounds_difference(bounds, &source_bounds));
    add_check(
        &mut records,
        "raw-glb",
        "web.raw_bounds_m",
        json!(web_raw_bounds_diff),
        "m",
        json!(GLB_TOLERANCE_M),
        json!({
            "raw_bounds_gltf_meters": glb_raw.bounds_gltf_meters.map(|b| b.to_json()),
            "raw_bounds_zup_meters": raw_web_bounds.as_ref().map(Bounds::to_json),
            "raw_dimensions_meters": glb_raw.dimensions_meters,
            "source_bounds_meters": source_bounds.to_json(),
            "source_dimensions_meters": source_bounds.dimensions(),
            "axis_mapping": "glTF Y-up to Blender Z-up: (x, y, z) <- (x, -z_gltf, y_gltf)",
        }),
        web_raw_bounds_pass,
        "raw GLB world bounds in metres match the frozen source bounds",
    );
    add_check(
        &mut records,
        "raw-glb",
        "web.raw_triangles",
        json!(glb_raw.triangles),
        "triangles",
        json!(source_triangles),
        json!({
            "raw_triangles": glb_raw.triangles,
            "source_triangles": source_triangles,
            "meshes": glb_raw.meshes,
        }),
        glb_raw.triangles == source_triangles,
        "raw GLB triangle count matches the frozen source",
    );

    let readback_web_bounds = bounds_from_json(&glb_readback_geometry["bounds"]);
    let web_readback_bounds_pass = readback_web_bounds
        .as_ref()
        .is_some_and(|bounds| bounds_match(bounds, &source_bounds, GLB_TOLERANCE_M));
    let web_readback_bounds_diff = readback_web_bounds
        .as_ref()
        .map(|bounds| bounds_difference(bounds, &source_bounds));
    let readback_web_triangles = glb_readback_geometry["triangles"].as_u64().unwrap_or(0);
    let source_parts = parts_by_name(&source_geometry["parts"]);
    let readback_geometry_parts = parts_by_name(&glb_readback_geometry["parts"]);
    let readback_import_parts = parts_by_name(&glb_import["parts"]);
    let export_parts = parts_by_name(&glb_export["parts"]);
    let mut readback_part_mismatches = Vec::new();
    for (name, source) in &source_parts {
        match readback_geometry_parts.get(name) {
            Some(readback) => {
                if source["triangles"] != readback["triangles"] {
                    readback_part_mismatches.push(json!({
                        "name": name,
                        "kind": "triangles",
                        "source": source["triangles"],
                        "readback": readback["triangles"],
                    }));
                }
                let a = bounds_from_json(&source["bounds"]);
                let b = bounds_from_json(&readback["bounds"]);
                if let (Some(a), Some(b)) = (a, b) {
                    if !bounds_match(&a, &b, GLB_TOLERANCE_M) {
                        readback_part_mismatches.push(json!({
                            "name": name,
                            "kind": "bounds",
                            "source": source["bounds"],
                            "readback": readback["bounds"],
                        }));
                    }
                }
            }
            None => readback_part_mismatches.push(json!({
                "name": name,
                "kind": "missing_part",
            })),
        }
    }
    add_check(
        &mut records,
        "readback-glb",
        "web.readback_bounds_m",
        json!(web_readback_bounds_diff),
        "m",
        json!(GLB_TOLERANCE_M),
        json!({
            "readback_bounds_meters": readback_web_bounds.as_ref().map(Bounds::to_json),
            "readback_dimensions_meters": glb_readback_geometry["dimensions"],
            "source_bounds_meters": source_bounds.to_json(),
            "part_mismatches": readback_part_mismatches,
            "readback_session": "fresh isolated runtime with empty scene",
        }),
        web_readback_bounds_pass,
        "fresh-session GLB readback bounds in metres match the frozen source",
    );
    add_check(
        &mut records,
        "readback-glb",
        "web.readback_triangles",
        json!(readback_web_triangles),
        "triangles",
        json!(source_triangles),
        json!({
            "readback_triangles": readback_web_triangles,
            "source_triangles": source_triangles,
            "readback_parts": glb_readback_geometry["parts"],
            "part_mismatches": readback_part_mismatches,
        }),
        readback_web_triangles == source_triangles && readback_part_mismatches.is_empty(),
        "fresh-session GLB readback triangle count matches the frozen source",
    );

    let ids = analyze_web_ids(
        &source_parts,
        &export_parts,
        &readback_import_parts,
        &readback_geometry_parts,
        &glb_raw,
    );
    let web_ids_pass = ids.id_mismatches == 0;
    add_check(
        &mut records,
        "readback-glb",
        "web.ids",
        json!(ids.id_mismatches),
        "mismatched ids",
        json!(0),
        json!({
            "export_ids": ids.export_ids,
            "raw_ids": ids.raw_ids,
            "readback_ids": ids.readback_ids,
            "issues": ids.issues,
        }),
        web_ids_pass,
        "part IDs survive raw GLB extras and fresh-session import",
    );
    let web_hierarchy_pass = ids.hierarchy_mismatches == 0;
    add_check(
        &mut records,
        "readback-glb",
        "web.hierarchy",
        json!(ids.hierarchy_mismatches),
        "mismatched parent links",
        json!(0),
        json!({
            "export_ids": ids.export_ids,
            "raw_ids": ids.raw_ids,
            "readback_ids": ids.readback_ids,
            "issues": ids.issues,
        }),
        web_hierarchy_pass,
        "parent hierarchy survives raw GLB nodes and fresh-session import",
    );

    let materials = analyze_materials(
        &inventory,
        &dependencies,
        &glb_raw,
        &glb_readback_inventory,
    );
    let web_materials_pass = materials.issues.is_empty();
    add_check(
        &mut records,
        "readback-glb",
        "web.materials",
        json!(materials.issues.len()),
        "material issues",
        json!(0),
        json!({
            "expected_materials": materials.expected_materials,
            "raw_materials": materials.raw_materials,
            "readback_materials": materials.readback_materials,
            "complex_node_materials": materials.complex_materials,
            "issues": materials.issues,
            "note": "complex node graphs are reported as losses; material names and PBR texture channels must survive",
        }),
        web_materials_pass,
        "material names and image-backed channels survive GLB export and readback",
    );
    let textures = analyze_textures(&dependencies, &glb_raw, &glb_readback_inventory);
    let web_textures_pass = textures.missing_hashes.is_empty()
        && textures.readback_packed
        && (textures.source_material_images == 0 || !glb_raw.images.is_empty());
    add_check(
        &mut records,
        "readback-glb",
        "web.textures",
        json!(textures.missing_hashes.len()),
        "missing texture digests",
        json!(0),
        json!({
            "expected_hashes": textures.expected_hashes,
            "matched": textures.matched,
            "missing": textures.missing_hashes,
            "raw_embedded_hashes": textures.raw_embedded_hashes,
            "raw_images": glb_raw.images,
            "readback_images": textures.readback_images,
            "readback_packed": textures.readback_packed,
            "source_material_images": textures.source_material_images,
        }),
        web_textures_pass,
        "material texture bytes are embedded in the GLB and present as packed images after readback",
    );
    let web_no_external_pass = glb_raw.external_uris.is_empty();
    add_check(
        &mut records,
        "raw-glb",
        "web.no_external_uris",
        json!(glb_raw.external_uris.len()),
        "external URIs",
        json!(0),
        json!({
            "external_uris": glb_raw.external_uris,
            "buffers": glb_raw.buffers,
            "images": glb_raw.images,
            "extensions_used": glb_raw.extensions_used,
            "extensions_required": glb_raw.extensions_required,
        }),
        web_no_external_pass,
        "GLB buffers and images are embedded without external URIs",
    );

    let raw_print_bounds = stl_raw.bounds_mm;
    let print_raw_bounds_pass = raw_print_bounds
        .as_ref()
        .is_some_and(|bounds| bounds_match(bounds, &expected_stl_bounds, STL_TOLERANCE_MM));
    let print_raw_bounds_diff = raw_print_bounds
        .as_ref()
        .map(|bounds| bounds_difference(bounds, &expected_stl_bounds));
    add_check(
        &mut records,
        "raw-stl",
        "print.raw_bounds_mm_zup",
        json!(print_raw_bounds_diff),
        "mm",
        json!(STL_TOLERANCE_MM),
        json!({
            "raw_bounds_mm": raw_print_bounds.as_ref().map(Bounds::to_json),
            "raw_dimensions_mm": stl_raw.dimensions_mm,
            "expected_bounds_mm": expected_stl_bounds.to_json(),
            "source_bounds_meters": source_bounds.to_json(),
            "axes": {"up": "Z", "forward": "Y", "units": "millimeters"},
            "export_report": stl_export,
        }),
        print_raw_bounds_pass,
        "raw binary STL bounds in millimetres match Z-up source bounds",
    );
    add_check(
        &mut records,
        "raw-stl",
        "print.raw_triangles",
        json!(stl_raw.triangles),
        "triangles",
        json!(source_triangles),
        json!({
            "raw_triangles": stl_raw.triangles,
            "source_triangles": source_triangles,
            "unique_vertices": stl_raw.unique_vertices,
        }),
        stl_raw.triangles == source_triangles,
        "raw STL triangle count matches the frozen source",
    );
    add_check(
        &mut records,
        "raw-stl",
        "print.single_shell",
        json!(stl_raw.shells),
        "connected shells",
        json!(1),
        json!({
            "shells": stl_raw.shells,
            "shell_details": stl_raw.shell_details,
            "weld_tolerance_mm": stl_raw.weld_tolerance_mm,
            "profile_default": "print requires one connected shell by default",
        }),
        stl_raw.shells == 1,
        "print delivery defaults to exactly one connected shell",
    );
    let closed_manifold_pass = stl_raw.open_edges == 0
        && stl_raw.non_manifold_edges == 0
        && stl_raw.degenerate_triangles == 0
        && stl_raw.orientation_consistent
        && stl_raw.signed_volume_mm3 > 0.0;
    add_check(
        &mut records,
        "raw-stl",
        "print.closed_manifold",
        json!({
            "open_edges": stl_raw.open_edges,
            "non_manifold_edges": stl_raw.non_manifold_edges,
            "degenerate_triangles": stl_raw.degenerate_triangles,
            "orientation_consistent": stl_raw.orientation_consistent,
            "signed_volume_mm3": stl_raw.signed_volume_mm3,
        }),
        "edge counts",
        json!("open=0, non_manifold=0, degenerate=0, oriented outward"),
        json!({
            "open_edges": stl_raw.open_edges,
            "non_manifold_edges": stl_raw.non_manifold_edges,
            "degenerate_triangles": stl_raw.degenerate_triangles,
            "orientation_consistent": stl_raw.orientation_consistent,
            "signed_volume_mm3": stl_raw.signed_volume_mm3,
            "weld_tolerance_mm": stl_raw.weld_tolerance_mm,
        }),
        closed_manifold_pass,
        "STL is closed, manifold, non-degenerate and consistently oriented outward",
    );

    let readback_stl_bounds = bounds_from_json(&stl_readback_geometry["bounds"]);
    let print_readback_bounds_pass = readback_stl_bounds
        .as_ref()
        .is_some_and(|bounds| bounds_match(bounds, &source_bounds, STL_READBACK_TOLERANCE_M));
    let print_readback_bounds_diff = readback_stl_bounds
        .as_ref()
        .map(|bounds| bounds_difference(bounds, &source_bounds));
    let readback_stl_triangles = stl_readback_geometry["triangles"].as_u64().unwrap_or(0);
    add_check(
        &mut records,
        "readback-stl",
        "print.readback_bounds_m",
        json!(print_readback_bounds_diff),
        "m",
        json!(STL_READBACK_TOLERANCE_M),
        json!({
            "readback_bounds_meters": readback_stl_bounds.as_ref().map(Bounds::to_json),
            "readback_dimensions_meters": stl_readback_geometry["dimensions"],
            "source_bounds_meters": source_bounds.to_json(),
            "import": stl_import,
            "import_scale": "wm.stl_import global_scale=0.001 converts millimetres to metres",
            "readback_session": "fresh isolated runtime with empty scene",
        }),
        print_readback_bounds_pass,
        "fresh-session STL readback bounds in metres match the frozen source",
    );
    add_check(
        &mut records,
        "readback-stl",
        "print.readback_triangles",
        json!(readback_stl_triangles),
        "triangles",
        json!(source_triangles),
        json!({
            "readback_triangles": readback_stl_triangles,
            "source_triangles": source_triangles,
            "readback_parts": stl_readback_geometry["parts"],
            "import": stl_import,
        }),
        readback_stl_triangles == source_triangles,
        "fresh-session STL readback triangle count matches the frozen source",
    );

    let (preservation, losses) = analyze_preservation(
        &inventory,
        &dependencies,
        &materials,
        &textures,
        &ids,
        web_materials_pass,
        web_ids_pass,
        web_hierarchy_pass,
        web_textures_pass,
    );
    let stl_losses: Vec<&Value> = losses
        .iter()
        .filter(|loss| loss["format"].as_str() == Some("stl"))
        .collect();
    let stl_preservation = &preservation["stl"];
    let print_format_losses_pass = {
        let mut ok = true;
        for key in ["materials", "hierarchy", "ids", "textures", "skeleton", "actions"] {
            let status = stl_preservation[key].as_str().unwrap_or("unknown");
            if status == "lost" {
                let recorded = stl_losses
                    .iter()
                    .any(|loss| loss["kind"].as_str() == Some(key));
                if !recorded {
                    ok = false;
                }
            } else if status != "not_present" {
                ok = false;
            }
        }
        ok
    };
    add_check(
        &mut records,
        "readback-stl",
        "print.format_losses",
        json!(stl_losses.len()),
        "recorded losses",
        json!("every STL format loss explicitly recorded"),
        json!({
            "preservation": preservation["stl"],
            "losses": stl_losses,
        }),
        print_format_losses_pass,
        "STL format losses are explicitly recorded and never reported as preserved",
    );
    let preservation_pass = ["glb", "stl"].iter().all(|format| {
        ["materials", "hierarchy", "ids", "skeleton", "actions", "textures"]
            .iter()
            .all(|key| {
                matches!(
                    preservation[*format][*key].as_str(),
                    Some("preserved" | "partial" | "lost" | "not_present")
                )
            })
    });
    add_check(
        &mut records,
        "preservation",
        "preservation.reported",
        json!(2),
        "formats",
        json!(2),
        json!({
            "preservation": preservation,
            "losses": losses,
        }),
        preservation_pass,
        "materials, hierarchy, IDs, skeleton, actions and textures are reported per format",
    );

    let required_rules: Vec<String> = REQUIRED_RULES.iter().map(|rule| rule.to_string()).collect();
    let mut required_rules = required_rules;
    let mut all_records = records;
    for report_path in &request.check_reports {
        let external = load_external_checks(report_path)?;
        for rule in &external.required_rules {
            if !required_rules.contains(rule) {
                required_rules.push(rule.clone());
            }
        }
        for (index, mut record) in external.records.into_iter().enumerate() {
            if record.message.is_none() {
                record.message = Some(format!(
                    "external check from {} record {index}",
                    report_path.display()
                ));
            }
            all_records.push(record);
        }
    }
    let gate = evaluate_checks(&all_records, &required_rules);
    let reports_dir = staging.join("reports");
    fs::create_dir_all(&reports_dir)
        .map_err(|err| io_error(format!("Could not create reports directory: {err}")))?;
    write_json(
        &reports_dir.join("checks.json"),
        &gate_json(&all_records, &gate),
    )?;
    write_json(
        &reports_dir.join("raw-glb.json"),
        &serde_json::to_value(&glb_raw).unwrap_or(Value::Null),
    )?;
    write_json(
        &reports_dir.join("readback-glb.json"),
        &json!({
            "import": glb_import,
            "geometry": glb_readback_geometry,
            "inventory": glb_readback_inventory,
        }),
    )?;
    write_json(
        &reports_dir.join("raw-stl.json"),
        &serde_json::to_value(&stl_raw).unwrap_or(Value::Null),
    )?;
    write_json(
        &reports_dir.join("readback-stl.json"),
        &json!({
            "import": stl_import,
            "geometry": stl_readback_geometry,
        }),
    )?;

    let outputs = json!({
        "glb": {
            "format": "glb",
            "path": "web/asset.glb",
            "sha256": glb_sha,
            "bytes": glb_bytes,
            "units": "meters",
            "coordinate_system": "glTF 2.0 Y-up, converted to Blender Z-up on import",
            "preserves_part_ids": true,
            "export": glb_export,
            "raw": glb_raw,
            "readback": {
                "import": glb_import,
                "geometry": glb_readback_geometry,
                "inventory": glb_readback_inventory,
            },
        },
        "stl": {
            "format": "stl",
            "path": "print/asset.stl",
            "sha256": stl_sha,
            "bytes": stl_bytes,
            "units": "millimeters",
            "coordinate_system": "Z-up, forward Y",
            "export": stl_export,
            "raw": stl_raw,
            "readback": {
                "import": stl_import,
                "geometry": stl_readback_geometry,
            },
        },
    });
    let mut manifest = json!({
        "schema": DELIVERY_SCHEMA,
        "created_at_unix_ms": now_unix_ms(),
        "runtime_version": freeze_manifest["runtime_version"],
        "session": session,
        "freeze": {
            "path": "freeze/manifest.json",
            "source": freeze_manifest["source"],
            "source_blend": freeze_manifest["source_blend"],
            "dependencies": {
                "images": freeze_manifest["dependencies"]["images"],
                "files": freeze_manifest["dependencies"]["files"],
            },
            "units": freeze_manifest["units"],
            "frame": freeze_manifest["frame"],
        },
        "outputs": outputs,
        "preservation": preservation,
        "losses": losses,
        "checks": {
            "path": "reports/checks.json",
            "records": all_records,
            "gate": gate,
        },
        "reports": {
            "checks": "reports/checks.json",
            "raw_glb": "reports/raw-glb.json",
            "readback_glb": "reports/readback-glb.json",
            "raw_stl": "reports/raw-stl.json",
            "readback_stl": "reports/readback-stl.json",
        },
        "result": {
            "command_ok": false,
            "checks_passed": gate.passed,
            "allowed_to_publish": gate.passed,
            "published": false,
        },
    });
    if !gate.passed {
        write_json(&staging.join("manifest.json"), &manifest)?;
        let blocking: Vec<Value> = gate
            .blocking
            .iter()
            .map(|item| serde_json::to_value(item).unwrap_or(Value::Null))
            .collect();
        let mut err = BkError::new(
            "CHECKS_BLOCKED",
            format!(
                "Delivery blocked: {} required check(s) failed, were skipped, or are missing.",
                gate.blocking.len()
            ),
            EXIT_STATE,
        )
        .fix_hint("Review reports/checks.json in the retained diagnostics directory and fix the failing checks.")
        .details(json!({
            "blocking": blocking,
            "output": out.display().to_string(),
            "manifest": "manifest.json",
        }));
        err.data = json!({
            "status": "blocked",
            "output": out.display().to_string(),
            "command_ok": false,
            "checks_passed": false,
            "allowed_to_publish": false,
            "published": false,
            "blocking": blocking,
        });
        return Err(err);
    }
    let _ = fs::remove_dir_all(&work_dir);
    manifest["result"] = json!({
        "command_ok": true,
        "checks_passed": true,
        "allowed_to_publish": true,
        "published": true,
    });
    write_json(&staging.join("manifest.json"), &manifest)?;
    let parent = out.parent().unwrap_or_else(|| Path::new("."));
    if let Err(err) = swap_publish(staging, out, parent) {
        if staging.is_dir() {
            manifest["result"] = json!({
                "command_ok": false,
                "checks_passed": true,
                "allowed_to_publish": false,
                "published": false,
            });
            let _ = write_json(&staging.join("manifest.json"), &manifest);
        }
        return Err(err);
    }
    Ok(json!({
        "status": "published",
        "output": out.display().to_string(),
        "manifest": out.join("manifest.json").display().to_string(),
        "command_ok": true,
        "checks_passed": true,
        "allowed_to_publish": true,
        "published": true,
        "outputs": {
            "glb": out.join("web/asset.glb").display().to_string(),
            "stl": out.join("print/asset.stl").display().to_string(),
            "freeze": out.join("freeze/manifest.json").display().to_string(),
            "checks": out.join("reports/checks.json").display().to_string(),
        },
        "freeze": {
            "source": freeze_manifest["source"],
            "source_blend": freeze_manifest["source_blend"],
        },
        "checks": {
            "total": gate.counts.total,
            "pass": gate.counts.pass,
            "fail": gate.counts.fail,
            "skipped": gate.counts.skipped,
            "blocking": gate.counts.blocking,
        },
        "preservation": preservation,
        "losses": losses,
    }))
}

pub fn deliver(
    config: &Config,
    session: &str,
    request: &DeliverRequest,
) -> Result<Value, BkError> {
    let out = resolve_output_path(config, &request.out)?;
    if out.exists() && !out.is_dir() {
        return Err(BkError::state(
            "OUTPUT_NOT_DIRECTORY",
            format!("Output path {} exists and is not a directory.", out.display()),
        ));
    }
    let parent = out
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    fs::create_dir_all(&parent)
        .map_err(|err| io_error(format!("Could not create output parent {}: {err}", parent.display())))?;
    let out_name = out
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "delivery".into());
    let safe_name = sanitized_name(&out_name);
    let staging = create_run_dir(&parent, ".bk-delivery-stage-")?;
    let result = deliver_stage(config, session, request, &out, &staging);
    match result {
        Ok(value) => Ok(value),
        Err(mut err) => {
            let diagnostics = if staging.is_dir() {
                let _ = staging_failure_manifest(&staging, &out, &err);
                let failed = create_run_dir(&parent, &format!(".{}-failed-", safe_name));
                match failed {
                    Ok(failed) => match fs::rename(&staging, &failed) {
                        Ok(()) => failed,
                        Err(_) => staging.clone(),
                    },
                    Err(_) => staging.clone(),
                }
            } else {
                staging.clone()
            };
            let mut details = match err.details.take() {
                Some(Value::Object(map)) => map,
                Some(other) => {
                    let mut map = Map::new();
                    map.insert("cause".into(), other);
                    map
                }
                None => Map::new(),
            };
            details.insert("diagnostics".into(), json!(diagnostics.display().to_string()));
            details.insert(
                "manifest".into(),
                json!(diagnostics.join("manifest.json").display().to_string()),
            );
            err.details = Some(Value::Object(details));
            let data = json!({
                "status": if err.code == "CHECKS_BLOCKED" { "blocked" } else { "failed" },
                "output": out.display().to_string(),
                "diagnostics": diagnostics.display().to_string(),
                "manifest": diagnostics.join("manifest.json").display().to_string(),
                "command_ok": false,
                "checks_passed": err.data["checks_passed"].as_bool().unwrap_or(false),
                "allowed_to_publish": false,
                "published": false,
                "blocking": err.data["blocking"].clone(),
                "error_code": err.code,
            });
            err.data = data;
            Err(err)
        }
    }
}
