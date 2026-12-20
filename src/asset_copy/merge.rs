//! Explicit closed-asset material merging with independent readback.

use super::common::*;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone)]
struct GroupResult {
    requested: Vec<usize>,
    applied: bool,
    reason: Option<&'static str>,
    keep: Option<usize>,
    removed: Vec<usize>,
}

#[derive(Debug, Clone)]
struct MergePlan {
    materials_len: usize,
    groups: Vec<GroupResult>,
    applied: bool,
    removed: BTreeSet<usize>,
    kept_indices: Vec<usize>,
    old_to_new: Vec<usize>,
}

pub(crate) fn allowed_derive_keys(obj: &Map<String, Value>) -> Result<()> {
    allowed_keys(
        obj,
        &[
            "action",
            "kind",
            "parent",
            "out",
            "closed_asset",
            "merge_groups",
        ],
        "params",
    )
}

pub(crate) fn allowed_verify_keys(obj: &Map<String, Value>) -> Result<()> {
    allowed_keys(
        obj,
        &[
            "action",
            "kind",
            "parent",
            "artifact",
            "closed_asset",
            "merge_groups",
        ],
        "params",
    )
}

fn parse_options(raw: &Map<String, Value>) -> Result<Vec<Vec<usize>>> {
    match raw.get("closed_asset") {
        Some(Value::Bool(true)) => {}
        Some(Value::Bool(false)) | None => {
            return Err(Error::new(
                "CLOSED_ASSET_REQUIRED",
                "merge_materials requires explicit closed_asset: true",
                "Declare the asset closed to external material-index addressing; otherwise skip merging.",
            ));
        }
        Some(other) => {
            return Err(invalid_option(
                "closed_asset must be a boolean",
                json!({ "field": "closed_asset", "value": other }),
            ));
        }
    }
    let groups_value = raw.get("merge_groups").ok_or_else(|| {
        invalid_option(
            "merge_groups is required for merge_materials",
            json!({ "field": "merge_groups" }),
        )
    })?;
    let groups_arr = groups_value.as_array().ok_or_else(|| {
        invalid_option(
            "merge_groups must be an array of material-index groups",
            json!({ "field": "merge_groups" }),
        )
    })?;
    if groups_arr.is_empty() {
        return Err(invalid_option(
            "merge_groups must contain at least one explicit group",
            json!({ "field": "merge_groups" }),
        ));
    }
    let mut groups = Vec::new();
    let mut used = BTreeSet::new();
    for (group_idx, group_value) in groups_arr.iter().enumerate() {
        let arr = group_value.as_array().ok_or_else(|| {
            invalid_option(
                format!("merge_groups[{group_idx}] must be an array of material indices"),
                json!({ "field": format!("merge_groups[{group_idx}]") }),
            )
        })?;
        if arr.len() < 2 {
            return Err(invalid_option(
                format!("merge_groups[{group_idx}] must contain at least two material indices"),
                json!({ "field": format!("merge_groups[{group_idx}]") }),
            ));
        }
        let mut group = Vec::new();
        for value in arr {
            let idx = value.as_u64().ok_or_else(|| {
                invalid_option(
                    format!("merge_groups[{group_idx}] must contain non-negative integers"),
                    json!({ "field": format!("merge_groups[{group_idx}]") }),
                )
            })? as usize;
            if !used.insert(idx) {
                return Err(invalid_option(
                    format!("material index {idx} appears in multiple merge groups or twice"),
                    json!({ "field": "merge_groups", "material_index": idx }),
                ));
            }
            group.push(idx);
        }
        groups.push(group);
    }
    Ok(groups)
}

fn strip_materials_for_merge(doc: &Value) -> Result<Value> {
    let mut clone = doc.clone();
    let obj = clone.as_object_mut().ok_or_else(|| {
        Error::new(
            "INVALID_GLB",
            "glTF root must be an object",
            "Pass a valid GLB 2.0 file.",
        )
    })?;
    if let Some(Value::Array(meshes)) = obj.get_mut("meshes") {
        for mesh in meshes {
            if let Some(Value::Array(primitives)) = mesh.get_mut("primitives") {
                for primitive in primitives {
                    if let Some(prim_obj) = primitive.as_object_mut() {
                        prim_obj.remove("material");
                    }
                }
            }
        }
    }
    obj.remove("materials");
    Ok(clone)
}

fn validate_merge_material(material: &Value) -> std::result::Result<(), &'static str> {
    let obj = material.as_object().ok_or("material_not_object")?;
    if obj.contains_key("name") {
        return Err("named_material_not_anonymous");
    }
    if obj.contains_key("extras") {
        return Err("material_extras_present");
    }
    if obj.contains_key("extensions") {
        return Err("material_extensions_present");
    }
    const KNOWN: &[&str] = &[
        "pbrMetallicRoughness",
        "normalTexture",
        "occlusionTexture",
        "emissiveTexture",
        "emissiveFactor",
        "alphaMode",
        "alphaCutoff",
        "doubleSided",
    ];
    for key in obj.keys() {
        if !KNOWN.contains(&key.as_str()) {
            return Err("unknown_material_field");
        }
    }
    Ok(())
}

fn validate_material_texture_refs(
    doc: &Value,
    material: &Value,
    material_idx: usize,
) -> Result<()> {
    let textures_len = object_array(doc, "textures")?.len();
    let check_index = |value: &Value, label: &str| -> Result<()> {
        if let Some(obj) = value.as_object() {
            if let Some(index) = obj.get("index") {
                let idx = index.as_u64().ok_or_else(|| {
                    Error::new(
                        "INVALID_GLB",
                        format!("{label} texture index must be an integer"),
                        "Pass a valid GLB 2.0 file.",
                    )
                })? as usize;
                if idx >= textures_len {
                    return Err(Error::new(
                        "INVALID_GLB",
                        format!(
                            "{label} texture index {idx} exceeds textures array length {textures_len}"
                        ),
                        "Pass a valid GLB 2.0 file.",
                    ));
                }
            }
        }
        Ok(())
    };
    if let Some(obj) = material.as_object() {
        if let Some(pbr) = obj.get("pbrMetallicRoughness").and_then(Value::as_object) {
            for key in ["baseColorTexture", "metallicRoughnessTexture"] {
                if let Some(value) = pbr.get(key) {
                    check_index(value, key).map_err(|err| {
                        err.with_details(json!({ "material_index": material_idx, "field": key }))
                    })?;
                }
            }
        }
        for key in ["normalTexture", "occlusionTexture", "emissiveTexture"] {
            if let Some(value) = obj.get(key) {
                check_index(value, key).map_err(|err| {
                    err.with_details(json!({ "material_index": material_idx, "field": key }))
                })?;
            }
        }
    }
    Ok(())
}

fn evaluate_group(
    materials: &[Value],
    primitives: &[PrimitiveRef],
    group: &[usize],
) -> std::result::Result<(usize, Vec<usize>), &'static str> {
    for &idx in group {
        if idx >= materials.len() {
            return Err("material_index_out_of_range");
        }
    }
    for &idx in group {
        validate_merge_material(&materials[idx])?;
    }
    let first = &materials[group[0]];
    for &idx in &group[1..] {
        if &materials[idx] != first {
            return Err("materials_not_equivalent");
        }
    }
    let mut referenced = Vec::new();
    let mut primitive_keys = BTreeSet::new();
    for primitive in primitives {
        if let Some(material_idx) = primitive.material {
            if group.contains(&material_idx) {
                referenced.push(material_idx);
                primitive_keys.insert((primitive.mesh, primitive.primitive));
            }
        }
    }
    for &idx in group {
        if !referenced.contains(&idx) {
            return Err("material_not_referenced");
        }
    }
    if primitive_keys.len() < 2 {
        return Err("single_primitive_reference");
    }
    let keep = *group.iter().min().unwrap_or(&group[0]);
    let removed: Vec<usize> = group.iter().copied().filter(|&idx| idx != keep).collect();
    Ok((keep, removed))
}

fn plan_merge(doc: &Value, groups: &[Vec<usize>]) -> Result<MergePlan> {
    let materials = object_array(doc, "materials")?.to_vec();
    let primitives = primitive_list(doc)?;
    for (idx, material) in materials.iter().enumerate() {
        validate_material_texture_refs(doc, material, idx)?;
    }
    for primitive in &primitives {
        if let Some(idx) = primitive.material {
            if idx >= materials.len() {
                return Err(Error::new(
                    "INVALID_GLB",
                    format!(
                        "primitive {}:{} references material {idx} outside materials array len {}",
                        primitive.mesh,
                        primitive.primitive,
                        materials.len()
                    ),
                    "Pass a valid GLB 2.0 file.",
                ));
            }
        }
    }
    let mut results = Vec::new();
    let mut removed = BTreeSet::new();
    let mut keep_for_removed = BTreeMap::new();
    for group in groups {
        for &idx in group {
            if idx >= materials.len() {
                return Err(invalid_option(
                    format!(
                        "merge_groups references material index {idx} outside materials array len {}",
                        materials.len()
                    ),
                    json!({
                        "field": "merge_groups",
                        "material_index": idx,
                        "material_count": materials.len()
                    }),
                ));
            }
        }
        match evaluate_group(&materials, &primitives, group) {
            Ok((keep, group_removed)) => {
                for idx in &group_removed {
                    removed.insert(*idx);
                    keep_for_removed.insert(*idx, keep);
                }
                results.push(GroupResult {
                    requested: group.clone(),
                    applied: true,
                    reason: None,
                    keep: Some(keep),
                    removed: group_removed,
                });
            }
            Err(reason) => results.push(GroupResult {
                requested: group.clone(),
                applied: false,
                reason: Some(reason),
                keep: None,
                removed: Vec::new(),
            }),
        }
    }
    let kept_indices: Vec<usize> = (0..materials.len())
        .filter(|idx| !removed.contains(idx))
        .collect();
    let mut old_to_new = vec![0usize; materials.len()];
    for (new_idx, &old_idx) in kept_indices.iter().enumerate() {
        old_to_new[old_idx] = new_idx;
    }
    for (&old, &keep) in &keep_for_removed {
        let new_idx = kept_indices
            .iter()
            .position(|&idx| idx == keep)
            .ok_or_else(|| {
                Error::new(
                    "INTERNAL_ERROR",
                    "merge keep index missing",
                    "Report this defect.",
                )
            })?;
        old_to_new[old] = new_idx;
    }
    Ok(MergePlan {
        materials_len: materials.len(),
        applied: results.iter().any(|result| result.applied),
        groups: results,
        removed,
        kept_indices,
        old_to_new,
    })
}

fn group_reports(plan: &MergePlan) -> Vec<Value> {
    plan.groups
        .iter()
        .map(|result| {
            json!({
                "requested": result.requested,
                "status": if result.applied { "applied" } else { "skipped" },
                "reason": result.reason,
                "keep_source_index": result.keep,
                "merged_source_indices": result.removed,
                "keep_output_index": result.keep.map(|keep| plan.old_to_new[keep]),
                "remapped_indices": result.removed.iter().map(|&old| json!({
                    "old": old,
                    "new": plan.old_to_new[old]
                })).collect::<Vec<_>>()
            })
        })
        .collect()
}

fn primitive_mapping(doc: &Value, plan: &MergePlan) -> Result<Vec<Value>> {
    let primitives = primitive_list(doc)?;
    let mut out = Vec::with_capacity(primitives.len());
    for primitive in primitives {
        let old = primitive.material;
        let new = old.map(|idx| plan.old_to_new[idx]);
        let nodes: Vec<Value> = nodes_for_mesh(doc, primitive.mesh)
            .into_iter()
            .map(|node_idx| {
                let node = doc.get("nodes").and_then(|nodes| nodes.get(node_idx));
                json!({
                    "node_index": node_idx,
                    "name": node.and_then(|n| n.get("name")).and_then(Value::as_str),
                    "bk_id": node.and_then(|n| n.get("extras")).and_then(|e| e.get("bk_id")).cloned()
                })
            })
            .collect();
        out.push(json!({
            "mesh": primitive.mesh,
            "primitive": primitive.primitive,
            "nodes": nodes,
            "old_material": old,
            "new_material": new,
            "changed": old != new
        }));
    }
    Ok(out)
}

fn merge_mapping(doc: &Value, plan: &MergePlan) -> Result<Value> {
    Ok(json!({
        "material_count_before": plan.materials_len,
        "material_count_after": plan.kept_indices.len(),
        "material_index_map": plan.old_to_new,
        "kept_source_indices": plan.kept_indices,
        "removed_source_indices": plan.removed.iter().copied().collect::<Vec<_>>(),
        "groups": group_reports(plan),
        "primitives": primitive_mapping(doc, plan)?
    }))
}

fn build_child_doc(parent_doc: &Value, plan: &MergePlan) -> Result<Value> {
    let materials = object_array(parent_doc, "materials")?;
    let mut child = parent_doc.clone();
    let obj = child.as_object_mut().ok_or_else(|| {
        Error::new(
            "INVALID_GLB",
            "glTF root must be an object",
            "Pass a valid GLB 2.0 file.",
        )
    })?;
    let child_materials: Vec<Value> = plan
        .kept_indices
        .iter()
        .map(|&idx| materials[idx].clone())
        .collect();
    obj.insert("materials".into(), Value::Array(child_materials));
    if let Some(Value::Array(meshes)) = obj.get_mut("meshes") {
        for mesh in meshes {
            if let Some(Value::Array(prims)) = mesh.get_mut("primitives") {
                for prim in prims {
                    if let Some(prim_obj) = prim.as_object_mut() {
                        if let Some(old_idx) = prim_obj.get("material").and_then(Value::as_u64) {
                            let new_idx = plan.old_to_new[old_idx as usize] as u64;
                            prim_obj.insert("material".into(), Value::Number(new_idx.into()));
                        }
                    }
                }
            }
        }
    }
    Ok(child)
}

pub(crate) fn derive(
    raw: &Map<String, Value>,
    parent_spec: &IdentitySpec,
    parent_path: &std::path::Path,
    parent_bytes: &[u8],
    out_str: &str,
) -> Result<(Value, Option<Vec<u8>>)> {
    let groups = parse_options(raw)?;
    let parent = parse_glb(parent_bytes, "parent GLB")?;
    validate_self_contained_glb(&parent, "parent GLB")?;
    let plan = plan_merge(&parent.doc, &groups)?;
    let mapping = merge_mapping(&parent.doc, &plan)?;
    let params = json!({
        "kind": "merge_materials",
        "closed_asset": true,
        "merge_groups": groups
    });
    if !plan.applied {
        let report = json!({
            "schema": DERIVE_SCHEMA,
            "ok": true,
            "action": "derive",
            "kind": "merge_materials",
            "status": "skipped",
            "reason": "no_merge_groups_applied",
            "parent": file_summary(parent_spec, parent_path, parent_bytes.len()),
            "artifact": Value::Null,
            "params": params,
            "tool_versions": tool_versions(),
            "mapping": mapping,
            "measurements": {
                "parent_bytes": parent_bytes.len(),
                "artifact_bytes": Value::Null,
                "byte_delta": 0,
                "material_records_before": plan.materials_len,
                "material_records_after": plan.materials_len
            },
            "checks": { "applied": false },
            "losses": []
        });
        return Ok((report, None));
    }
    let child_doc = build_child_doc(&parent.doc, &plan)?;
    let candidate = encode_glb(
        &child_doc,
        if parent.has_bin {
            Some(&parent.bin)
        } else {
            None
        },
    )?;
    if candidate.len() >= parent_bytes.len() {
        let report = json!({
            "schema": DERIVE_SCHEMA,
            "ok": true,
            "action": "derive",
            "kind": "merge_materials",
            "status": "skipped",
            "reason": "not_beneficial_file_size",
            "parent": file_summary(parent_spec, parent_path, parent_bytes.len()),
            "artifact": Value::Null,
            "params": params,
            "tool_versions": tool_versions(),
            "mapping": mapping,
            "measurements": {
                "parent_bytes": parent_bytes.len(),
                "candidate_bytes": candidate.len(),
                "artifact_bytes": Value::Null,
                "byte_delta": candidate.len() as i64 - parent_bytes.len() as i64,
                "material_records_before": plan.materials_len,
                "material_records_after": plan.kept_indices.len()
            },
            "checks": { "applied": false, "output_smaller": false },
            "losses": []
        });
        return Ok((report, None));
    }
    let verified = verify_merge_bytes(parent_bytes, &candidate, raw)?;
    let report = json!({
        "schema": DERIVE_SCHEMA,
        "ok": true,
        "action": "derive",
        "kind": "merge_materials",
        "status": "applied",
        "reason": Value::Null,
        "parent": file_summary(parent_spec, parent_path, parent_bytes.len()),
        "artifact": { "path": out_str, "bytes": candidate.len() },
        "params": params,
        "tool_versions": tool_versions(),
        "mapping": verified.mapping,
        "measurements": verified.measurements,
        "checks": verified.checks,
        "losses": {
            "removed_material_records": plan.removed.len(),
            "removed_source_indices": plan.removed.iter().copied().collect::<Vec<_>>(),
            "equivalent_to_kept_records": true,
            "notes": "Only anonymous, extension-free, byte-equivalent material records explicitly listed in merge_groups were deduplicated; primitive material references were remapped and old-to-new indices are reported."
        }
    });
    Ok((report, Some(candidate)))
}

pub(crate) struct VerifyOutput {
    pub(crate) checks: Value,
    pub(crate) measurements: Value,
    pub(crate) mapping: Value,
}

pub(crate) fn verify_merge_bytes(
    parent_bytes: &[u8],
    artifact_bytes: &[u8],
    raw: &Map<String, Value>,
) -> Result<VerifyOutput> {
    let groups = parse_options(raw)?;
    let parent = parse_glb(parent_bytes, "parent GLB")?;
    let artifact = parse_glb(artifact_bytes, "artifact GLB")?;
    validate_self_contained_glb(&parent, "parent GLB")?;
    validate_self_contained_glb(&artifact, "artifact GLB")?;
    let plan = plan_merge(&parent.doc, &groups)?;
    if !plan.applied {
        return Err(Error::new(
            "VERIFY_FAILED",
            "authorized merge_groups do not produce an applicable material merge for this parent",
            "Pass the exact authorized merge groups, or do not publish a merged artifact.",
        )
        .with_details(json!({ "mapping": merge_mapping(&parent.doc, &plan)? })));
    }
    if parent.bin != artifact.bin || parent.has_bin != artifact.has_bin {
        return Err(Error::new(
            "VERIFY_FAILED",
            "merge_materials changed GLB binary chunk bytes",
            "Material merging may only rewrite JSON material definitions and primitive references.",
        ));
    }
    let parent_stripped = strip_materials_for_merge(&parent.doc)?;
    let child_stripped = strip_materials_for_merge(&artifact.doc)?;
    if parent_stripped != child_stripped {
        let mut diffs = Vec::new();
        value_diff_paths(&parent_stripped, &child_stripped, "", &mut diffs);
        return Err(Error::new(
            "VERIFY_FAILED",
            "merge_materials changed JSON fields outside materials and primitive material references",
            "Only authorized material records and primitive material indices may differ.",
        )
        .with_details(json!({ "changed_paths": diffs })));
    }
    let parent_materials = object_array(&parent.doc, "materials")?;
    let child_materials = object_array(&artifact.doc, "materials")?;
    let expected_materials: Vec<Value> = plan
        .kept_indices
        .iter()
        .map(|&idx| parent_materials[idx].clone())
        .collect();
    if child_materials != expected_materials.as_slice() {
        return Err(Error::new(
            "VERIFY_FAILED",
            "artifact materials do not match the authorized merge result",
            "Wrong groups, renamed records, unequal records or unauthorized material deletions are rejected.",
        )
        .with_details(json!({
            "expected_material_count": expected_materials.len(),
            "actual_material_count": child_materials.len()
        })));
    }
    let parent_prims = primitive_list(&parent.doc)?;
    let child_prims = primitive_list(&artifact.doc)?;
    if parent_prims.len() != child_prims.len() {
        return Err(Error::new(
            "VERIFY_FAILED",
            "merge_materials changed primitive count",
            "Only material references may change.",
        ));
    }
    let mut changed_refs = 0usize;
    for (old_p, new_p) in parent_prims.iter().zip(child_prims.iter()) {
        if old_p.mesh != new_p.mesh || old_p.primitive != new_p.primitive {
            return Err(Error::new(
                "VERIFY_FAILED",
                "primitive ordering changed",
                "Only material references may change.",
            ));
        }
        let expected = old_p.material.map(|idx| plan.old_to_new[idx]);
        if new_p.material != expected {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!(
                    "primitive {}:{} material {:?} does not match authorized remap {:?}",
                    old_p.mesh, old_p.primitive, new_p.material, expected
                ),
                "Primitive references must follow the authorized merge mapping.",
            ));
        }
        if expected != old_p.material {
            changed_refs += 1;
        }
    }
    if !(artifact_bytes.len() < parent_bytes.len()) {
        return Err(Error::new(
            "VERIFY_FAILED",
            "merged GLB is not strictly smaller than its parent",
            "Do not report a non-beneficial merge as applied.",
        ));
    }
    let checks = json!({
        "raw_glb_valid": true,
        "embedded_self_contained": true,
        "extension_free": true,
        "non_material_content_preserved": true,
        "binary_payload_preserved": true,
        "authorized_material_groups_applied": true,
        "material_records_equivalent": true,
        "primitive_references_remapped": true,
        "only_authorized_material_changes": true,
        "output_smaller": true
    });
    let measurements = json!({
        "parent_bytes": parent_bytes.len(),
        "artifact_bytes": artifact_bytes.len(),
        "byte_delta": artifact_bytes.len() as i64 - parent_bytes.len() as i64,
        "material_records_before": parent_materials.len(),
        "material_records_after": child_materials.len(),
        "merged_material_records_removed": plan.removed.len(),
        "primitive_material_refs_changed": changed_refs,
        "material_index_map": plan.old_to_new
    });
    Ok(VerifyOutput {
        checks,
        measurements,
        mapping: merge_mapping(&parent.doc, &plan)?,
    })
}
