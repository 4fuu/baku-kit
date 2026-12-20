use crate::runtime::protocol::{BkError, EXPECTED_BA_VERSION};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use super::formats::{GlbMaterialReference, GlbNode};
use super::profiles::PINNED_BAKU_COMMIT;
use super::sha256;

pub(super) const RENDER_FORMAT: &str = "studio_render";
pub(super) const RENDER_EVIDENCE_PATH: &str = "renders/product-closeup.json";
pub(super) const RENDER_PNG_COUNT: u64 = 7;
pub(super) const RENDER_RESOLUTION: u64 = 1024;
pub(super) const RENDER_SAMPLES: u64 = 16;
pub(super) const RENDER_SEED: u64 = 20261219;
pub(super) const RENDER_DIRECTION_SOURCE: [f64; 3] = [1.0, -1.0, 1.0];

const STUDIO_SCHEMA: &str = "bk.studio/1";
const STUDIO_METHOD: &str = "controlled_cycles_cpu_studio_capture";
const STUDIO_LOCKED_SCHEMA: &str = "bk.studio.locked/1";

const PNG_FILES: [(&str, &str); 7] = [
    ("primary", "renders/product-closeup.png"),
    ("target_mask", "renders/product-closeup-mask.png"),
    (
        "target_only_mask",
        "renders/product-closeup-target-only-mask.png",
    ),
    (
        "no_target_reference",
        "renders/product-closeup-no-target.png",
    ),
    ("material_a", "renders/material-a.png"),
    ("material_b", "renders/material-b.png"),
    ("material_control", "renders/material-control.png"),
];

const REQUIRED_NON_EMPTY_ROLES: [&str; 6] = [
    "primary",
    "target_mask",
    "target_only_mask",
    "material_a",
    "material_b",
    "material_control",
];

const STUDIO_CHECKS: [&str; 19] = [
    "input_digest_bound",
    "fresh_glb_reopen",
    "raw_glb_contract_verified",
    "backface_culling_faithful",
    "locked_camera_and_rig",
    "locked_params_identical_across_variants",
    "renders_non_empty",
    "target_visible",
    "target_visible_fraction",
    "target_contribution",
    "control_matches_material",
    "materials_differ",
    "target_and_scene_opaque",
    "material_change_on_target",
    "material_change_half_mask",
    "material_change_localized_to_target",
    "source_unchanged",
    "scene_restored",
    "outputs_fresh",
];

const VISIBILITY_CHECKS: [&str; 9] = [
    "mask_valid",
    "mask_not_clipped",
    "mask_centered",
    "target_only_mask_valid",
    "target_only_mask_not_clipped",
    "target_only_mask_centered",
    "visible_ratio_met",
    "target_contribution_met",
    "primary_region_has_content",
];

const NON_EMPTY_KEYS: [&str; 7] = [
    "primary",
    "target_mask",
    "target_only_mask",
    "no_target_reference",
    "material_a",
    "material_b",
    "material_control",
];

pub(super) fn direction_unit() -> [f64; 3] {
    let scale = 1.0 / 3.0_f64.sqrt();
    [
        RENDER_DIRECTION_SOURCE[0] * scale,
        RENDER_DIRECTION_SOURCE[1] * scale,
        RENDER_DIRECTION_SOURCE[2] * scale,
    ]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(v: [f64; 3]) -> [f64; 3] {
    let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    [v[0] / length, v[1] / length, v[2] / length]
}

fn fixed_camera_axes() -> ([f64; 3], [f64; 3], [f64; 3]) {
    let view = direction_unit();
    let forward = [-view[0], -view[1], -view[2]];
    let right = normalize(cross(forward, [0.0, 0.0, 1.0]));
    let up = normalize(cross(right, forward));
    (right, up, view)
}

fn validate_fixed_camera_pose(
    matrix: &[f64; 16],
    location: &[f64; 3],
    rotation: &[f64; 3],
    status: &'static str,
    label: &str,
) -> Result<(), (&'static str, String)> {
    if matrix.iter().any(|value| !value.is_finite()) {
        return Err(err(
            status,
            format!("{label}.matrix_world must contain only finite numbers"),
        ));
    }
    let (right, up, view) = fixed_camera_axes();
    let expected = [
        right[0],
        up[0],
        view[0],
        location[0],
        right[1],
        up[1],
        view[1],
        location[1],
        right[2],
        up[2],
        view[2],
        location[2],
        0.0,
        0.0,
        0.0,
        1.0,
    ];
    for index in [0usize, 1, 2, 4, 5, 6, 8, 9, 10] {
        if !close(matrix[index], expected[index], 1e-5) {
            return Err(err(
                status,
                format!(
                    "{label}.matrix_world basis or roll differs from the fixed isometric camera convention"
                ),
            ));
        }
    }
    for index in [3usize, 7, 11] {
        if !close(matrix[index], location[index / 4], 1e-4) {
            return Err(err(
                status,
                format!("{label}.matrix_world translation does not match its camera location"),
            ));
        }
    }
    for index in [12usize, 13, 14, 15] {
        if !close(matrix[index], expected[index], 1e-9) {
            return Err(err(
                status,
                format!("{label}.matrix_world homogeneous row must be [0, 0, 0, 1]"),
            ));
        }
    }
    let expected_rotation = [
        (2.0_f64).sqrt().atan2(1.0),
        0.0,
        std::f64::consts::FRAC_PI_4,
    ];
    if (0..3).any(|axis| !close(rotation[axis], expected_rotation[axis], 1e-4)) {
        return Err(err(
            status,
            format!("{label}.rotation_euler differs from the fixed isometric camera orientation"),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct ExpectedMaterialSlot {
    slot_index: u64,
    material_index: Option<u64>,
    material_name: Option<String>,
    double_sided: bool,
}

#[derive(Debug, Clone)]
struct ExpectedUsedMaterial {
    slot_index: u64,
    material_index: Option<u64>,
    material_name: Option<String>,
    double_sided: bool,
}

fn expected_material_slots(references: &[GlbMaterialReference]) -> Vec<ExpectedMaterialSlot> {
    if !references
        .iter()
        .any(|reference| reference.material_index.is_some())
    {
        return Vec::new();
    }
    let mut slots: Vec<ExpectedMaterialSlot> = Vec::new();
    for reference in references {
        if !slots
            .iter()
            .any(|slot| slot.material_index == reference.material_index)
        {
            slots.push(ExpectedMaterialSlot {
                slot_index: slots.len() as u64,
                material_index: reference.material_index,
                material_name: reference.material_name.clone(),
                double_sided: reference.double_sided,
            });
        }
    }
    slots
}

fn expected_used_materials(slots: &[ExpectedMaterialSlot]) -> Vec<ExpectedUsedMaterial> {
    if slots.is_empty() {
        return vec![ExpectedUsedMaterial {
            slot_index: 0,
            material_index: None,
            material_name: None,
            double_sided: false,
        }];
    }
    slots
        .iter()
        .map(|slot| ExpectedUsedMaterial {
            slot_index: slot.slot_index,
            material_index: slot.material_index,
            material_name: slot.material_name.clone(),
            double_sided: slot.double_sided,
        })
        .collect()
}

fn validate_material_slots_value(
    value: &Value,
    expected: &[ExpectedMaterialSlot],
    status: &'static str,
    label: &str,
) -> Result<(), (&'static str, String)> {
    let slots = object(value, status, label)?;
    exact_keys(
        slots,
        &["data_materials", "data_name", "slot_count", "slots"],
        status,
        label,
    )?;
    let _ = text(slots, "data_name", status, label)?;
    let slot_count = uint(slots, "slot_count", status, label)?;
    let data_materials = array(slots, "data_materials", status, label)?;
    let slot_values = array(slots, "slots", status, label)?;
    if slot_count != expected.len() as u64
        || slot_values.len() != expected.len()
        || data_materials.len() != expected.len()
    {
        return Err(err(
            status,
            format!(
                "{label} does not match the actual final GLB target primitive material references"
            ),
        ));
    }
    for (index, expected_slot) in expected.iter().enumerate() {
        let slot = object(
            &slot_values[index],
            status,
            &format!("{label}.slots[{index}]"),
        )?;
        exact_keys(
            slot,
            &["index", "link", "material"],
            status,
            &format!("{label}.slots[{index}]"),
        )?;
        if uint(slot, "index", status, &format!("{label}.slots[{index}]"))?
            != expected_slot.slot_index
            || text(slot, "link", status, &format!("{label}.slots[{index}]"))? != "DATA"
        {
            return Err(err(
                status,
                format!("{label}.slots[{index}] index or link is inconsistent with raw GLB slots"),
            ));
        }
        let material = field(slot, "material", status, &format!("{label}.slots[{index}]"))?;
        let data_material = &data_materials[index];
        if material != data_material {
            return Err(err(
                status,
                format!("{label}.slots[{index}] material differs from data_materials"),
            ));
        }
        match &expected_slot.material_name {
            Some(name) => {
                if material.as_str() != Some(name.as_str()) {
                    return Err(err(
                        status,
                        format!(
                            "{label}.slots[{index}] material name differs from the final GLB primitive reference"
                        ),
                    ));
                }
            }
            None => {
                if !material.is_null()
                    && material.as_str().is_none_or(|name| name.trim().is_empty())
                {
                    return Err(err(
                        status,
                        format!(
                            "{label}.slots[{index}] unnamed raw material has an invalid slot name"
                        ),
                    ));
                }
            }
        }
    }
    Ok(())
}

fn validate_used_material_entry(
    used: &Map<String, Value>,
    expected: &ExpectedUsedMaterial,
    status: &'static str,
    label: &str,
) -> Result<(), (&'static str, String)> {
    boolean(used, "opaque", true, status, label)?;
    if uint(used, "material_index", status, label)? != expected.slot_index {
        return Err(err(
            status,
            format!("{label}.material_index does not match the final GLB primitive slot"),
        ));
    }
    let raw_index = field(used, "raw_material_index", status, label)?;
    match expected.material_index {
        Some(index) => {
            if raw_index.as_u64() != Some(index) {
                return Err(err(
                    status,
                    format!(
                        "{label}.raw_material_index does not match the final GLB target primitive reference"
                    ),
                ));
            }
        }
        None => {
            if !raw_index.is_null() {
                return Err(err(
                    status,
                    format!("{label}.raw_material_index must be null for the default surface"),
                ));
            }
        }
    }
    let raw_name = field(used, "raw_material_name", status, label)?;
    let name = field(used, "name", status, label)?;
    match &expected.material_name {
        Some(expected_name) => {
            if raw_name.as_str() != Some(expected_name.as_str())
                || name.as_str() != Some(expected_name.as_str())
            {
                return Err(err(
                    status,
                    format!(
                        "{label} material name does not match the final GLB target primitive reference"
                    ),
                ));
            }
        }
        None => {
            if !raw_name.is_null()
                || (!name.is_null() && name.as_str().is_none_or(|text| text.trim().is_empty()))
            {
                return Err(err(
                    status,
                    format!("{label} has an invalid name for an unnamed raw material"),
                ));
            }
        }
    }
    if used.get("double_sided").and_then(Value::as_bool) != Some(expected.double_sided) {
        return Err(err(
            status,
            format!("{label}.double_sided does not match the final GLB target primitive reference"),
        ));
    }
    if used.get("default_surface").and_then(Value::as_bool)
        != Some(expected.material_index.is_none())
    {
        return Err(err(
            status,
            format!(
                "{label}.default_surface does not match the final GLB target primitive reference"
            ),
        ));
    }
    Ok(())
}

fn validate_normalized_target_materials(
    target: &Map<String, Value>,
    status: &'static str,
) -> Result<(), (&'static str, String)> {
    let slots = field(target, "material_slots", status, "target")?;
    let slots = object(slots, status, "target.material_slots")?;
    exact_keys(
        slots,
        &["data_materials", "data_name", "slot_count", "slots"],
        status,
        "target.material_slots",
    )?;
    let _ = text(slots, "data_name", status, "target.material_slots")?;
    let slot_count = uint(slots, "slot_count", status, "target.material_slots")?;
    let data_materials = array(slots, "data_materials", status, "target.material_slots")?;
    let slot_values = array(slots, "slots", status, "target.material_slots")?;
    if slot_count != slot_values.len() as u64 || data_materials.len() != slot_values.len() {
        return Err(err(
            status,
            "target.material_slots slot_count, slots and data_materials disagree",
        ));
    }
    let mut slot_names: Vec<Option<String>> = Vec::new();
    for (index, value) in slot_values.iter().enumerate() {
        let label = format!("target.material_slots.slots[{index}]");
        let slot = object(value, status, &label)?;
        exact_keys(slot, &["index", "link", "material"], status, &label)?;
        if uint(slot, "index", status, &label)? != index as u64
            || text(slot, "link", status, &label)? != "DATA"
        {
            return Err(err(
                status,
                format!("{label} must be a sequential DATA slot"),
            ));
        }
        let material = field(slot, "material", status, &label)?;
        if material != &data_materials[index] {
            return Err(err(
                status,
                format!("{label}.material differs from data_materials"),
            ));
        }
        let name = match material {
            Value::Null => None,
            Value::String(name) if !name.trim().is_empty() => Some(name.clone()),
            _ => {
                return Err(err(
                    status,
                    format!("{label}.material must be null or a non-empty name"),
                ))
            }
        };
        slot_names.push(name);
    }
    let used = array(target, "used_materials", status, "target")?;
    if slot_count == 0 {
        if !used.is_empty() {
            return Err(err(
                status,
                "target.used_materials must be empty when the target has no material slots",
            ));
        }
        return Ok(());
    }
    if used.len() != slot_values.len() {
        return Err(err(
            status,
            "target.used_materials must cover every target material slot exactly once",
        ));
    }
    let mut seen = BTreeSet::new();
    for (position, value) in used.iter().enumerate() {
        let label = format!("target.used_materials[{position}]");
        let used = object(value, status, &label)?;
        boolean(used, "opaque", true, status, &label)?;
        let slot_index = uint(used, "material_index", status, &label)? as usize;
        if slot_index >= slot_values.len() || !seen.insert(slot_index) {
            return Err(err(
                status,
                format!("{label}.material_index is invalid or duplicated"),
            ));
        }
        let slot_name = &slot_names[slot_index];
        let name = field(used, "name", status, &label)?;
        if let Some(expected_name) = slot_name {
            if name.as_str() != Some(expected_name.as_str()) {
                return Err(err(
                    status,
                    format!("{label}.name differs from target material slot {slot_index}"),
                ));
            }
        } else if !name.is_null() && name.as_str().is_none_or(|name| name.trim().is_empty()) {
            return Err(err(
                status,
                format!("{label}.name is invalid for material slot {slot_index}"),
            ));
        }
        let raw_index = field(used, "raw_material_index", status, &label)?;
        let raw_name = field(used, "raw_material_name", status, &label)?;
        match raw_index {
            Value::Null => {
                if !raw_name.is_null()
                    || used.get("default_surface").and_then(Value::as_bool) != Some(true)
                {
                    return Err(err(
                        status,
                        format!("{label} default surface fields are inconsistent"),
                    ));
                }
            }
            Value::Number(_) => {
                if raw_index.as_u64().is_none()
                    || used.get("default_surface").and_then(Value::as_bool) != Some(false)
                {
                    return Err(err(
                        status,
                        format!("{label}.raw_material_index or default_surface is invalid"),
                    ));
                }
                if let Some(expected_name) = slot_name {
                    if !raw_name.is_null() && raw_name.as_str() != Some(expected_name.as_str()) {
                        return Err(err(
                            status,
                            format!("{label}.raw_material_name differs from target material slot"),
                        ));
                    }
                }
            }
            _ => {
                return Err(err(
                    status,
                    format!("{label}.raw_material_index must be an integer or null"),
                ))
            }
        }
        if field(used, "double_sided", status, &label)?
            .as_bool()
            .is_none()
        {
            return Err(err(status, format!("{label}.double_sided must be boolean")));
        }
    }
    if seen.len() != slot_values.len() {
        return Err(err(
            status,
            "target.used_materials does not cover every material slot",
        ));
    }
    Ok(())
}

fn validate_target_materials_against_glb(
    target: &Map<String, Value>,
    opacity: &Map<String, Value>,
    node: &GlbNode,
    target_id: &str,
    target_status: &'static str,
    opacity_status: &'static str,
) -> Result<(), (&'static str, String)> {
    if node.material_references.is_empty()
        || node
            .material_references
            .iter()
            .map(|reference| reference.triangles)
            .sum::<u64>()
            != node.triangles
    {
        return Err(err(
            target_status,
            "Final staged GLB target node primitive material references are incomplete",
        ));
    }
    let expected_slots = expected_material_slots(&node.material_references);
    let expected_used = expected_used_materials(&expected_slots);
    let slots = field(target, "material_slots", target_status, "target")?;
    validate_material_slots_value(
        slots,
        &expected_slots,
        target_status,
        "target.material_slots",
    )?;
    let slots_restored = field(target, "material_slots_restored", target_status, "target")?;
    validate_material_slots_value(
        slots_restored,
        &expected_slots,
        target_status,
        "target.material_slots_restored",
    )?;
    let used = array(target, "used_materials", target_status, "target")?;
    if used.len() != expected_used.len() {
        return Err(err(
            target_status,
            "target.used_materials does not match the final GLB target primitive references",
        ));
    }
    for (index, expected) in expected_used.iter().enumerate() {
        let label = format!("target.used_materials[{index}]");
        let entry = object(&used[index], target_status, &label)?;
        validate_used_material_entry(entry, expected, target_status, &label)?;
    }
    let opacity_used = array(opacity, "target_used_materials", opacity_status, "opacity")?;
    if opacity_used != used {
        return Err(err(
            opacity_status,
            "opacity.target_used_materials does not match target.used_materials",
        ));
    }
    let visible = array(opacity, "visible_materials", opacity_status, "opacity")?;
    let mut target_visible: Vec<(Option<u64>, &Map<String, Value>)> = Vec::new();
    for (index, entry) in visible.iter().enumerate() {
        let label = format!("opacity.visible_materials[{index}]");
        let entry = object(entry, opacity_status, &label)?;
        if entry.get("object_id").and_then(Value::as_str) == Some(target_id) {
            let material_index = entry.get("material_index").and_then(Value::as_u64);
            target_visible.push((material_index, entry));
        }
    }
    if target_visible.len() != expected_used.len() {
        return Err(err(
            opacity_status,
            "opacity.visible_materials target record count does not match the final GLB target primitive references",
        ));
    }
    for (index, expected) in expected_used.iter().enumerate() {
        let (material_index, entry) = target_visible[index];
        let label = format!("opacity.visible_materials[target:{index}]");
        if material_index != Some(expected.slot_index) {
            return Err(err(
                opacity_status,
                format!("{label}.material_index does not match the final GLB primitive slot"),
            ));
        }
        validate_used_material_entry(entry, expected, opacity_status, &label)?;
    }
    Ok(())
}

fn err(status: &'static str, message: impl Into<String>) -> (&'static str, String) {
    (status, message.into())
}

fn object<'a>(
    value: &'a Value,
    status: &'static str,
    label: &str,
) -> Result<&'a Map<String, Value>, (&'static str, String)> {
    value
        .as_object()
        .ok_or_else(|| err(status, format!("{label} must be an object")))
}

fn field<'a>(
    map: &'a Map<String, Value>,
    key: &str,
    status: &'static str,
    label: &str,
) -> Result<&'a Value, (&'static str, String)> {
    map.get(key)
        .ok_or_else(|| err(status, format!("{label}.{key} is missing")))
}

fn child<'a>(
    map: &'a Map<String, Value>,
    key: &str,
    status: &'static str,
    label: &str,
) -> Result<&'a Map<String, Value>, (&'static str, String)> {
    object(
        field(map, key, status, label)?,
        status,
        &format!("{label}.{key}"),
    )
}

fn text<'a>(
    map: &'a Map<String, Value>,
    key: &str,
    status: &'static str,
    label: &str,
) -> Result<&'a str, (&'static str, String)> {
    field(map, key, status, label)?
        .as_str()
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| err(status, format!("{label}.{key} must be a non-empty string")))
}

fn uint(
    map: &Map<String, Value>,
    key: &str,
    status: &'static str,
    label: &str,
) -> Result<u64, (&'static str, String)> {
    field(map, key, status, label)?
        .as_u64()
        .ok_or_else(|| err(status, format!("{label}.{key} must be an unsigned integer")))
}

fn number(
    map: &Map<String, Value>,
    key: &str,
    status: &'static str,
    label: &str,
) -> Result<f64, (&'static str, String)> {
    field(map, key, status, label)?
        .as_f64()
        .filter(|value| value.is_finite())
        .ok_or_else(|| err(status, format!("{label}.{key} must be a finite number")))
}

fn boolean(
    map: &Map<String, Value>,
    key: &str,
    expected: bool,
    status: &'static str,
    label: &str,
) -> Result<(), (&'static str, String)> {
    if field(map, key, status, label)?.as_bool() != Some(expected) {
        return Err(err(status, format!("{label}.{key} must be {expected}")));
    }
    Ok(())
}

fn array<'a>(
    map: &'a Map<String, Value>,
    key: &str,
    status: &'static str,
    label: &str,
) -> Result<&'a Vec<Value>, (&'static str, String)> {
    field(map, key, status, label)?
        .as_array()
        .ok_or_else(|| err(status, format!("{label}.{key} must be an array")))
}

fn string_array(
    value: &Value,
    status: &'static str,
    label: &str,
) -> Result<Vec<String>, (&'static str, String)> {
    let items = value
        .as_array()
        .ok_or_else(|| err(status, format!("{label} must be an array")))?;
    items
        .iter()
        .map(|item| {
            item.as_str()
                .filter(|text| !text.trim().is_empty())
                .map(str::to_string)
                .ok_or_else(|| err(status, format!("{label} must contain non-empty strings")))
        })
        .collect()
}

fn numbers2(
    value: &Value,
    status: &'static str,
    label: &str,
) -> Result<[f64; 2], (&'static str, String)> {
    let items = value
        .as_array()
        .filter(|items| items.len() == 2)
        .ok_or_else(|| err(status, format!("{label} must have two numbers")))?;
    let mut out = [0.0; 2];
    for (index, item) in items.iter().enumerate() {
        out[index] = item
            .as_f64()
            .filter(|number| number.is_finite())
            .ok_or_else(|| err(status, format!("{label}[{index}] must be a finite number")))?;
    }
    Ok(out)
}

fn numbers3(
    value: &Value,
    status: &'static str,
    label: &str,
) -> Result<[f64; 3], (&'static str, String)> {
    let items = value
        .as_array()
        .filter(|items| items.len() == 3)
        .ok_or_else(|| err(status, format!("{label} must have three numbers")))?;
    let mut out = [0.0; 3];
    for (index, item) in items.iter().enumerate() {
        out[index] = item
            .as_f64()
            .filter(|number| number.is_finite())
            .ok_or_else(|| err(status, format!("{label}[{index}] must be a finite number")))?;
    }
    Ok(out)
}

fn close(actual: f64, expected: f64, tolerance: f64) -> bool {
    actual.is_finite()
        && expected.is_finite()
        && (actual - expected).abs() <= tolerance * actual.abs().max(expected.abs()).max(1.0)
}

fn hash_ok(value: &str) -> bool {
    value.len() == 64 && value.chars().all(|ch| ch.is_ascii_hexdigit())
}

fn require_hash(
    map: &Map<String, Value>,
    key: &str,
    status: &'static str,
    label: &str,
) -> Result<String, (&'static str, String)> {
    let value = text(map, key, status, label)?;
    if !hash_ok(value) {
        return Err(err(
            status,
            format!("{label}.{key} must be a SHA-256 hex digest"),
        ));
    }
    Ok(value.to_string())
}

fn exact_keys(
    map: &Map<String, Value>,
    expected: &[&str],
    status: &'static str,
    label: &str,
) -> Result<(), (&'static str, String)> {
    let actual: BTreeSet<&str> = map.keys().map(String::as_str).collect();
    let expected: BTreeSet<&str> = expected.iter().copied().collect();
    if actual != expected {
        return Err(err(
            status,
            format!("{label} fields do not match the fixed contract"),
        ));
    }
    Ok(())
}

fn all_true_checks(
    value: &Value,
    expected: &[&str],
    status: &'static str,
    label: &str,
) -> Result<Value, (&'static str, String)> {
    let map = object(value, status, label)?;
    exact_keys(map, expected, status, label)?;
    for key in expected {
        if map.get(*key).and_then(Value::as_bool) != Some(true) {
            return Err(err(status, format!("{label}.{key} must be true")));
        }
    }
    Ok(Value::Object(map.clone()))
}

fn validate_png(
    bytes: &[u8],
    status: &'static str,
    label: &str,
) -> Result<(), (&'static str, String)> {
    let decoded = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .map_err(|error| err(status, format!("{label} PNG could not be decoded: {error}")))?;
    if u64::from(decoded.width()) != RENDER_RESOLUTION
        || u64::from(decoded.height()) != RENDER_RESOLUTION
    {
        return Err(err(
            status,
            format!(
                "{label} PNG is {}x{}, expected {RENDER_RESOLUTION}x{RENDER_RESOLUTION}",
                decoded.width(),
                decoded.height()
            ),
        ));
    }
    let rgba = decoded.to_rgba8();
    if rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 255) {
        return Err(err(status, format!("{label} PNG is not fully opaque")));
    }
    Ok(())
}

fn valid_mask_changes(mask: u64, changed: u64, significant: u64) -> bool {
    changed <= mask
        && changed >= mask.div_ceil(2)
        && significant <= changed
        && significant >= (mask / 4).max(64)
}

fn compute_binding(
    staging: &Path,
    returned_evidence: &Value,
    glb_sha256: &str,
    glb_bytes: u64,
    glb_triangles: u64,
    runtime_version: &str,
    target_parts: &[String],
) -> Result<Value, (&'static str, String)> {
    const EVIDENCE: &str = "invalid_studio_evidence";
    const FILES: &str = "invalid_render_files";
    const CAMERA: &str = "invalid_render_camera";
    const RENDER: &str = "invalid_render_render";
    const TARGET: &str = "invalid_render_target";
    const CHECKS: &str = "wrong_render_checks";
    const VISIBILITY: &str = "invalid_render_visibility";
    const MATERIAL: &str = "invalid_render_material";

    let glb_path = staging.join("web").join("asset.glb");
    let (disk_glb_sha, disk_glb_bytes) = sha256::hash_file(&glb_path).map_err(|error| {
        err(
            EVIDENCE,
            format!("Could not hash final GLB for render binding: {error}"),
        )
    })?;
    if disk_glb_sha != glb_sha256 || disk_glb_bytes != glb_bytes {
        return Err(err(
            EVIDENCE,
            "Final staged GLB changed before product rendering verification",
        ));
    }
    let glb = super::formats::parse_glb(&glb_path).map_err(|error| {
        err(
            "invalid_render_target",
            format!(
                "Final staged GLB could not be parsed for product render material binding: {}",
                error.message
            ),
        )
    })?;
    if glb.bytes != glb_bytes || glb.triangles != glb_triangles {
        return Err(err(
            "invalid_render_target",
            "Final staged GLB parsed bytes or triangles differ from the render input binding",
        ));
    }

    let evidence_abs = staging.join(RENDER_EVIDENCE_PATH);
    let evidence_meta = fs::symlink_metadata(&evidence_abs).map_err(|error| {
        err(
            EVIDENCE,
            format!("Studio evidence file is missing: {error}"),
        )
    })?;
    if evidence_meta.file_type().is_symlink() || !evidence_meta.is_file() {
        return Err(err(
            EVIDENCE,
            "Studio evidence path must be a regular non-symlink file",
        ));
    }
    let evidence_bytes = fs::read(&evidence_abs).map_err(|error| {
        err(
            EVIDENCE,
            format!("Could not read studio evidence file: {error}"),
        )
    })?;
    let evidence_sha256 = sha256::hash_bytes(&evidence_bytes);
    let evidence_len = evidence_bytes.len() as u64;
    let file_evidence: Value = serde_json::from_slice(&evidence_bytes).map_err(|error| {
        err(
            EVIDENCE,
            format!("Studio evidence JSON is invalid: {error}"),
        )
    })?;
    if &file_evidence != returned_evidence {
        return Err(err(
            EVIDENCE,
            "Studio returned evidence differs from the published evidence JSON",
        ));
    }

    let evidence = object(&file_evidence, EVIDENCE, "studio evidence")?;
    if evidence.get("schema").and_then(Value::as_str) != Some(STUDIO_SCHEMA)
        || evidence.get("method").and_then(Value::as_str) != Some(STUDIO_METHOD)
        || evidence.get("evidence_path").and_then(Value::as_str) != Some(RENDER_EVIDENCE_PATH)
    {
        return Err(err(
            EVIDENCE,
            "Studio evidence schema, method or evidence path is invalid",
        ));
    }

    // Runtime identity is pinned to the captured freeze runtime.
    let runtime = child(evidence, "runtime", EVIDENCE, "evidence")?;
    if text(runtime, "version", EVIDENCE, "evidence.runtime")? != runtime_version
        || !runtime_version.starts_with(&format!("ba {EXPECTED_BA_VERSION} "))
        || !runtime_version.contains(PINNED_BAKU_COMMIT)
        || text(runtime, "expected_version", EVIDENCE, "evidence.runtime")? != EXPECTED_BA_VERSION
        || text(runtime, "engine", EVIDENCE, "evidence.runtime")? != "CYCLES"
        || text(runtime, "device", EVIDENCE, "evidence.runtime")? != "CPU"
        || text(runtime, "scene_build", EVIDENCE, "evidence.runtime")? != "reopened_final_glb"
    {
        return Err(err(
            EVIDENCE,
            "Studio runtime identity does not match the pinned captured runtime",
        ));
    }

    // Input GLB digests are unchanged before and after capture.
    let input = child(evidence, "input", EVIDENCE, "evidence")?;
    let input_path = text(input, "path", EVIDENCE, "evidence.input")?;
    if input_path != "web/asset.glb"
        || input.get("path_kind").and_then(Value::as_str) != Some("relative_to_out_root")
        || text(input, "sha256", EVIDENCE, "evidence.input")? != glb_sha256
        || text(input, "sha256_after", EVIDENCE, "evidence.input")? != glb_sha256
        || uint(input, "bytes", EVIDENCE, "evidence.input")? != glb_bytes
        || uint(input, "bytes_after", EVIDENCE, "evidence.input")? != glb_bytes
    {
        return Err(err(
            "wrong_render_parent",
            "Studio input binding does not match the final staged GLB",
        ));
    }
    boolean(input, "unchanged", true, EVIDENCE, "evidence.input")?;

    // Target identity and fixed opaque-only policy.
    let target = child(evidence, "target", EVIDENCE, "evidence")?;
    let target_id = text(target, "id", TARGET, "target")?.to_string();
    if !target_parts.iter().any(|part| part == &target_id) {
        return Err(err(
            TARGET,
            format!("Studio target '{target_id}' is not a planned part id"),
        ));
    }
    let target_name = text(target, "name", TARGET, "target")?.to_string();
    if text(target, "type", TARGET, "target")? != "MESH"
        || text(target, "selection", TARGET, "target")? != "single_visible_mesh"
        || text(target, "opacity_policy", TARGET, "target")? != "opaque_only"
    {
        return Err(err(
            TARGET,
            "Studio target must be a single unique visible MESH with the opaque-only policy; multiple parts require an explicit unique target",
        ));
    }
    boolean(target, "opaque", true, TARGET, "target")?;
    let target_triangles = uint(target, "triangles", TARGET, "target")?;
    let _target_vertices = uint(target, "vertices", TARGET, "target")?;
    if target_triangles == 0 || target_triangles != glb_triangles {
        return Err(err(
            TARGET,
            "Studio target triangle count does not match the final GLB",
        ));
    }
    let mut actual_target_nodes = glb
        .nodes
        .iter()
        .filter(|node| node.id.as_ref().and_then(Value::as_str) == Some(target_id.as_str()));
    let actual_target_node = actual_target_nodes.next().ok_or_else(|| {
        err(
            TARGET,
            format!("Final staged GLB has no target part id '{target_id}'"),
        )
    })?;
    if actual_target_nodes.next().is_some()
        || !actual_target_node.has_mesh
        || actual_target_node.name != target_name
        || actual_target_node.triangles != target_triangles
    {
        return Err(err(
            TARGET,
            "Final staged GLB target node identity, mesh state or triangles differ from Studio target",
        ));
    }
    let bounds = child(target, "bounds_m", TARGET, "target")?;
    let min = numbers3(
        field(bounds, "min", TARGET, "target.bounds_m")?,
        TARGET,
        "target.bounds_m.min",
    )?;
    let max = numbers3(
        field(bounds, "max", TARGET, "target.bounds_m")?,
        TARGET,
        "target.bounds_m.max",
    )?;
    if (0..3).any(|axis| min[axis] > max[axis]) {
        return Err(err(TARGET, "Studio target bounds min exceeds max"));
    }
    let dimensions = numbers3(
        field(target, "dimensions_m", TARGET, "target")?,
        TARGET,
        "target.dimensions_m",
    )?;
    let center = numbers3(
        field(target, "center_m", TARGET, "target")?,
        TARGET,
        "target.center_m",
    )?;
    let radius = number(target, "radius_m", TARGET, "target")?;
    if radius <= 0.0 {
        return Err(err(TARGET, "Studio target radius must be positive"));
    }
    let mut radius_expected = 0.0;
    for axis in 0..3 {
        if !close(dimensions[axis], max[axis] - min[axis], 1e-5)
            || !close(center[axis], (max[axis] + min[axis]) * 0.5, 1e-5)
        {
            return Err(err(
                TARGET,
                "Studio target dimensions or center are inconsistent with bounds",
            ));
        }
        radius_expected += dimensions[axis] * dimensions[axis];
    }
    if !close(radius, 0.5 * radius_expected.sqrt(), 1e-5) {
        return Err(err(
            TARGET,
            "Studio target radius is inconsistent with dimensions",
        ));
    }
    let material_slots = child(target, "material_slots", TARGET, "target")?;
    let slots_restored = child(target, "material_slots_restored", TARGET, "target")?;
    if material_slots != slots_restored {
        return Err(err(
            TARGET,
            "Studio target material slots were not restored after capture",
        ));
    }
    let used_materials = array(target, "used_materials", TARGET, "target")?;

    // Reopened GLB inspection proves one unique MESH target with matching triangles.
    let reopen = child(evidence, "reopen", EVIDENCE, "evidence")?;
    boolean(reopen, "fresh_session", true, EVIDENCE, "evidence.reopen")?;
    boolean(
        reopen,
        "isolated_runtime",
        true,
        EVIDENCE,
        "evidence.reopen",
    )?;
    let import = child(reopen, "import", EVIDENCE, "evidence.reopen")?;
    if !array(import, "parts", EVIDENCE, "evidence.reopen.import")?
        .iter()
        .any(|part| part.get("id").and_then(Value::as_str) == Some(target_id.as_str()))
    {
        return Err(err(TARGET, "Reopened GLB import has no target part"));
    }
    let inspection = child(reopen, "inspection", EVIDENCE, "evidence.reopen")?;
    boolean(
        inspection,
        "complete",
        true,
        EVIDENCE,
        "evidence.reopen.inspection",
    )?;
    if !array(
        inspection,
        "duplicate_ids",
        EVIDENCE,
        "evidence.reopen.inspection",
    )?
    .is_empty()
        || uint(
            inspection,
            "triangles",
            EVIDENCE,
            "evidence.reopen.inspection",
        )? != glb_triangles
    {
        return Err(err(
            TARGET,
            "Reopened GLB inspection is incomplete, duplicated or has different triangle counts",
        ));
    }
    let parts = array(inspection, "parts", EVIDENCE, "evidence.reopen.inspection")?;
    if parts.is_empty() {
        return Err(err(TARGET, "Reopened GLB inspection has no parts"));
    }
    let mut mesh_parts = Vec::new();
    for part in parts {
        let part = object(part, EVIDENCE, "evidence.reopen.inspection.parts[]")?;
        if text(part, "type", EVIDENCE, "evidence.reopen.inspection.parts[]")? == "MESH" {
            mesh_parts.push((
                text(part, "id", EVIDENCE, "evidence.reopen.inspection.parts[]")?.to_string(),
                uint(
                    part,
                    "triangles",
                    EVIDENCE,
                    "evidence.reopen.inspection.parts[]",
                )?,
            ));
        }
    }
    if mesh_parts.len() != 1 || mesh_parts[0].0 != target_id || mesh_parts[0].1 != target_triangles
    {
        return Err(err(
            TARGET,
            "Studio target is not the sole visible MESH part in the reopened GLB",
        ));
    }

    // Opacity and culling policies are binding gates, not metadata.
    let opacity = child(evidence, "opacity", EVIDENCE, "evidence")?;
    if text(opacity, "policy", EVIDENCE, "evidence.opacity")? != "opaque_only"
        || opacity.get("target_used_materials") != Some(&Value::Array(used_materials.clone()))
    {
        return Err(err(
            "wrong_render_checks",
            "Studio opaque-only evidence does not bind the target materials",
        ));
    }
    boolean(opacity, "target_opaque", true, EVIDENCE, "evidence.opacity")?;
    boolean(
        opacity,
        "scene_visible_opaque",
        true,
        EVIDENCE,
        "evidence.opacity",
    )?;
    let visible_materials = array(opacity, "visible_materials", EVIDENCE, "evidence.opacity")?;
    if uint(
        opacity,
        "visible_materials_checked",
        EVIDENCE,
        "evidence.opacity",
    )? != visible_materials.len() as u64
    {
        return Err(err(
            "wrong_render_checks",
            "Studio visible-material check count does not match findings",
        ));
    }
    for finding in visible_materials {
        let finding = object(finding, EVIDENCE, "evidence.opacity.visible_materials[]")?;
        boolean(
            finding,
            "opaque",
            true,
            EVIDENCE,
            "evidence.opacity.visible_materials[]",
        )?;
        field(
            finding,
            "raw_material_index",
            EVIDENCE,
            "evidence.opacity.visible_materials[]",
        )?;
    }
    validate_target_materials_against_glb(
        target,
        opacity,
        actual_target_node,
        target_id.as_str(),
        TARGET,
        MATERIAL,
    )?;
    let culling = child(evidence, "culling", EVIDENCE, "evidence")?;
    if text(culling, "policy", "wrong_render_checks", "evidence.culling")?
        != "raw_primitive_double_sided_default_false"
    {
        return Err(err(
            "wrong_render_checks",
            "Studio culling policy is not the raw doubleSided policy",
        ));
    }
    boolean(
        culling,
        "importer_slot_mapping_verified",
        true,
        "wrong_render_checks",
        "evidence.culling",
    )?;
    boolean(
        culling,
        "primary_a_b_control_and_masks_consistent",
        true,
        "wrong_render_checks",
        "evidence.culling",
    )?;

    // Locked rig and effective camera.
    let locked = child(evidence, "locked", EVIDENCE, "evidence")?;
    if locked.get("schema").and_then(Value::as_str) != Some(STUDIO_LOCKED_SCHEMA) {
        return Err(err(CAMERA, "Studio locked schema is invalid"));
    }
    let locked_sha256 = require_hash(locked, "sha256", CAMERA, "evidence.locked")?;
    boolean(
        locked,
        "identical_across_variants",
        true,
        CAMERA,
        "evidence.locked",
    )?;
    boolean(
        locked,
        "mask_camera_render_and_color_equal",
        true,
        CAMERA,
        "evidence.locked",
    )?;
    boolean(
        locked,
        "target_only_mask_and_no_target_locks_verified",
        true,
        CAMERA,
        "evidence.locked",
    )?;
    let locked_params = child(locked, "parameters", CAMERA, "evidence.locked")?;
    exact_keys(
        locked_params,
        &[
            "target",
            "scene",
            "camera",
            "lights",
            "world",
            "render",
            "color_management",
            "visible_objects",
        ],
        CAMERA,
        "evidence.locked.parameters",
    )?;
    let locked_target = child(
        locked_params,
        "target",
        CAMERA,
        "evidence.locked.parameters",
    )?;
    if text(
        locked_target,
        "id",
        CAMERA,
        "evidence.locked.parameters.target",
    )? != target_id
        || text(
            locked_target,
            "name",
            CAMERA,
            "evidence.locked.parameters.target",
        )? != target_name
    {
        return Err(err(
            CAMERA,
            "Studio locked target differs from the captured target",
        ));
    }
    let visible_objects = string_array(
        field(
            locked_params,
            "visible_objects",
            CAMERA,
            "evidence.locked.parameters",
        )?,
        CAMERA,
        "evidence.locked.parameters.visible_objects",
    )?;
    if visible_objects != vec![target_name.clone()] {
        return Err(err(
            CAMERA,
            "Studio locked visible objects must contain only the unique target mesh",
        ));
    }
    let locked_scene = child(locked_params, "scene", CAMERA, "evidence.locked.parameters")?;
    let scene_unit_scale = number(
        locked_scene,
        "unit_scale_length",
        CAMERA,
        "evidence.locked.parameters.scene",
    )?;
    if scene_unit_scale <= 0.0 {
        return Err(err(CAMERA, "Studio scene unit scale must be positive"));
    }
    let locked_render = child(
        locked_params,
        "render",
        RENDER,
        "evidence.locked.parameters",
    )?;
    exact_keys(
        locked_render,
        &[
            "engine",
            "device",
            "samples",
            "seed",
            "use_animated_seed",
            "use_adaptive_sampling",
            "use_denoising",
            "resolution_x",
            "resolution_y",
            "resolution_percentage",
            "pixel_aspect_x",
            "pixel_aspect_y",
            "film_transparent",
            "use_compositing",
            "use_sequencer",
            "use_freestyle",
            "dither_intensity",
            "frame",
            "format",
            "color_mode",
            "color_depth",
        ],
        RENDER,
        "evidence.locked.parameters.render",
    )?;
    if text(locked_render, "engine", RENDER, "locked.render")? != "CYCLES"
        || text(locked_render, "device", RENDER, "locked.render")? != "CPU"
        || text(locked_render, "format", RENDER, "locked.render")? != "PNG"
        || text(locked_render, "color_mode", RENDER, "locked.render")? != "RGB"
        || text(locked_render, "color_depth", RENDER, "locked.render")? != "8"
        || uint(locked_render, "resolution_x", RENDER, "locked.render")? != RENDER_RESOLUTION
        || uint(locked_render, "resolution_y", RENDER, "locked.render")? != RENDER_RESOLUTION
        || uint(
            locked_render,
            "resolution_percentage",
            RENDER,
            "locked.render",
        )? != 100
        || uint(locked_render, "pixel_aspect_x", RENDER, "locked.render")? != 1
        || uint(locked_render, "pixel_aspect_y", RENDER, "locked.render")? != 1
        || uint(locked_render, "samples", RENDER, "locked.render")? != RENDER_SAMPLES
        || uint(locked_render, "seed", RENDER, "locked.render")? != RENDER_SEED
        || uint(locked_render, "dither_intensity", RENDER, "locked.render")? != 0
        || uint(locked_render, "frame", RENDER, "locked.render")? != 1
    {
        return Err(err(
            RENDER,
            "Studio locked render settings do not match the fixed 1024/16/20261219 rig",
        ));
    }
    for key in [
        "use_animated_seed",
        "use_adaptive_sampling",
        "use_denoising",
        "film_transparent",
        "use_compositing",
        "use_sequencer",
        "use_freestyle",
    ] {
        boolean(locked_render, key, false, RENDER, "locked.render")?;
    }

    let color = child(
        locked_params,
        "color_management",
        RENDER,
        "evidence.locked.parameters",
    )?;
    if text(color, "display_device", RENDER, "locked.color_management")? != "sRGB"
        || text(color, "view_transform", RENDER, "locked.color_management")? != "Standard"
        || text(color, "look", RENDER, "locked.color_management")? != "None"
        || !close(
            number(color, "exposure", RENDER, "locked.color_management")?,
            0.0,
            1e-9,
        )
        || !close(
            number(color, "gamma", RENDER, "locked.color_management")?,
            1.0,
            1e-9,
        )
    {
        return Err(err(
            RENDER,
            "Studio locked color management differs from sRGB Standard",
        ));
    }
    boolean(
        color,
        "use_curve_mapping",
        false,
        RENDER,
        "locked.color_management",
    )?;

    let locked_camera = child(
        locked_params,
        "camera",
        CAMERA,
        "evidence.locked.parameters",
    )?;
    let unit = direction_unit();
    let cam_type = text(locked_camera, "type", CAMERA, "locked.camera")?;
    if cam_type != "PERSP"
        || text(locked_camera, "sensor_fit", CAMERA, "locked.camera")? != "HORIZONTAL"
        || !close(
            number(locked_camera, "lens_mm", CAMERA, "locked.camera")?,
            50.0,
            1e-6,
        )
        || !close(
            number(locked_camera, "sensor_width_mm", CAMERA, "locked.camera")?,
            36.0,
            1e-6,
        )
        || !close(
            number(locked_camera, "shift_x", CAMERA, "locked.camera")?,
            0.0,
            1e-6,
        )
        || !close(
            number(locked_camera, "shift_y", CAMERA, "locked.camera")?,
            0.0,
            1e-6,
        )
        || !close(
            number(locked_camera, "margin_factor", CAMERA, "locked.camera")?,
            1.35,
            1e-6,
        )
    {
        return Err(err(
            CAMERA,
            "Studio camera lock differs from the 50mm/36mm isometric rig",
        ));
    }
    let view_direction = numbers3(
        field(locked_camera, "view_direction", CAMERA, "locked.camera")?,
        CAMERA,
        "locked.camera.view_direction",
    )?;
    if (0..3).any(|axis| !close(view_direction[axis], unit[axis], 1e-6)) {
        return Err(err(
            CAMERA,
            "Studio effective camera is not the normalized isometric (1, -1, 1) view",
        ));
    }
    let cam_target = numbers3(
        field(locked_camera, "target_m", CAMERA, "locked.camera")?,
        CAMERA,
        "locked.camera.target_m",
    )?;
    let cam_location = numbers3(
        field(locked_camera, "location_m", CAMERA, "locked.camera")?,
        CAMERA,
        "locked.camera.location_m",
    )?;
    let cam_rotation = numbers3(
        field(locked_camera, "rotation_euler", CAMERA, "locked.camera")?,
        CAMERA,
        "locked.camera.rotation_euler",
    )?;
    let distance = number(locked_camera, "distance_m", CAMERA, "locked.camera")?;
    let frame_width = number(locked_camera, "frame_width_m", CAMERA, "locked.camera")?;
    let pixels_per_meter = number(locked_camera, "pixels_per_meter", CAMERA, "locked.camera")?;
    let clip_start = number(locked_camera, "clip_start_m", CAMERA, "locked.camera")?;
    let clip_end = number(locked_camera, "clip_end_m", CAMERA, "locked.camera")?;
    if distance <= 0.0
        || frame_width <= 0.0
        || pixels_per_meter <= 0.0
        || clip_start <= 0.0
        || clip_end <= clip_start
    {
        return Err(err(
            CAMERA,
            "Studio camera framing or clipping values are invalid",
        ));
    }
    for axis in 0..3 {
        if !close(cam_target[axis], center[axis], 1e-5)
            || !close(
                cam_location[axis],
                cam_target[axis] + view_direction[axis] * distance,
                1e-5,
            )
        {
            return Err(err(
                CAMERA,
                "Studio camera target or location does not match the effective isometric framing",
            ));
        }
    }
    if !close(frame_width, 2.0 * distance * (36.0 / 2.0) / 50.0, 1e-5)
        || !close(
            pixels_per_meter,
            RENDER_RESOLUTION as f64 / frame_width,
            1e-5,
        )
        || !close(clip_start, 0.001_f64.max(0.001 * distance), 1e-5)
        || !close(clip_end, 100.0 * distance + 1000.0, 1e-5)
    {
        return Err(err(
            CAMERA,
            "Studio camera distance, frame width, scale or clipping does not match the locked lens rig",
        ));
    }
    let matrix = array(locked_camera, "matrix_world", CAMERA, "locked.camera")?;
    if matrix.len() != 16 {
        return Err(err(
            CAMERA,
            "Studio camera matrix must have 16 finite values",
        ));
    }
    let mut matrix_values = [0.0f64; 16];
    for (index, value) in matrix.iter().enumerate() {
        matrix_values[index] = value
            .as_f64()
            .filter(|value| value.is_finite())
            .ok_or_else(|| err(CAMERA, "Studio camera matrix contains a non-finite value"))?;
    }
    validate_fixed_camera_pose(
        &matrix_values,
        &cam_location,
        &cam_rotation,
        CAMERA,
        "Studio locked camera",
    )?;
    let locked_lights = array(
        locked_params,
        "lights",
        RENDER,
        "evidence.locked.parameters",
    )?;
    validate_lights(locked_lights, RENDER)?;
    let locked_world = child(locked_params, "world", RENDER, "evidence.locked.parameters")?;
    validate_world(locked_world, RENDER)?;

    let render = child(evidence, "render", RENDER, "evidence")?;
    if uint(render, "resolution", RENDER, "evidence.render")? != RENDER_RESOLUTION
        || uint(render, "samples", RENDER, "evidence.render")? != RENDER_SAMPLES
        || uint(render, "seed", RENDER, "evidence.render")? != RENDER_SEED
        || text(render, "engine", RENDER, "evidence.render")? != "CYCLES"
        || text(render, "device", RENDER, "evidence.render")? != "CPU"
        || !close(
            number(render, "exposure", RENDER, "evidence.render")?,
            0.0,
            1e-9,
        )
        || render.get("camera") != Some(&Value::Object(locked_camera.clone()))
        || render.get("lights") != Some(&Value::Array(locked_lights.clone()))
        || render.get("world") != Some(&Value::Object(locked_world.clone()))
        || render.get("color_management") != Some(&Value::Object(color.clone()))
        || !close(
            number(render, "scene_unit_scale_length", RENDER, "evidence.render")?,
            scene_unit_scale,
            1e-9,
        )
    {
        return Err(err(
            RENDER,
            "Studio render metadata differs from the locked parameters",
        ));
    }

    // Every studio check must be true; the fixed contract rejects missing, unknown or false claims.
    let studio_checks = all_true_checks(
        field(evidence, "checks", CHECKS, "evidence")?,
        &STUDIO_CHECKS,
        CHECKS,
        "evidence.checks",
    )?;

    // Output files, disk digests and independent decoded PNG checks.
    let renders_dir = staging.join("renders");
    let renders_meta = fs::symlink_metadata(&renders_dir)
        .map_err(|error| err(FILES, format!("Renders directory is missing: {error}")))?;
    if renders_meta.file_type().is_symlink() || !renders_meta.is_dir() {
        return Err(err(FILES, "renders path must be a plain directory"));
    }
    let mut actual_names = BTreeSet::new();
    for entry in fs::read_dir(&renders_dir)
        .map_err(|error| err(FILES, format!("Could not read renders directory: {error}")))?
    {
        let entry =
            entry.map_err(|error| err(FILES, format!("Could not read render entry: {error}")))?;
        let metadata = entry
            .metadata()
            .map_err(|error| err(FILES, format!("Could not inspect render entry: {error}")))?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(err(FILES, "renders directory contains a non-regular entry"));
        }
        actual_names.insert(entry.file_name().to_string_lossy().into_owned());
    }
    let mut expected_names = BTreeSet::new();
    for (_, path) in PNG_FILES {
        expected_names.insert(path.rsplit('/').next().unwrap_or(path).to_string());
    }
    expected_names.insert("product-closeup.json".into());
    if actual_names != expected_names {
        return Err(err(
            FILES,
            "renders directory must contain exactly the seven PNGs and product-closeup.json",
        ));
    }

    let outputs = child(evidence, "outputs", FILES, "evidence")?;
    if outputs.len() != PNG_FILES.len() {
        return Err(err(
            FILES,
            "Studio outputs must contain exactly seven rendered PNG roles",
        ));
    }
    let mut files = Vec::new();
    let mut actual_sha = BTreeMap::new();
    for (role, relative) in PNG_FILES {
        let bytes = fs::read(staging.join(relative)).map_err(|error| {
            err(
                FILES,
                format!("Could not read rendered {role} PNG: {error}"),
            )
        })?;
        let actual_bytes = bytes.len() as u64;
        if actual_bytes == 0 {
            return Err(err(FILES, format!("Rendered {role} PNG is empty")));
        }
        let actual_sha256 = sha256::hash_bytes(&bytes);
        validate_png(&bytes, FILES, &format!("rendered {role}"))?;
        let output = child(outputs, role, FILES, "evidence.outputs")?;
        if text(output, "path", FILES, "evidence.outputs")? != relative
            || text(output, "sha256", FILES, "evidence.outputs")? != actual_sha256
            || uint(output, "bytes", FILES, "evidence.outputs")? != actual_bytes
            || uint(output, "width", FILES, "evidence.outputs")? != RENDER_RESOLUTION
            || uint(output, "height", FILES, "evidence.outputs")? != RENDER_RESOLUTION
            || text(output, "format", FILES, "evidence.outputs")? != "PNG"
        {
            return Err(err(
                FILES,
                format!("Studio output metadata for '{role}' does not match the staged PNG"),
            ));
        }
        boolean(output, "opaque", true, FILES, "evidence.outputs")?;
        let non_empty = field(output, "non_empty", FILES, "evidence.outputs")?
            .as_bool()
            .ok_or_else(|| err(FILES, "evidence.outputs.non_empty must be boolean"))?;
        if REQUIRED_NON_EMPTY_ROLES.contains(&role) && !non_empty {
            return Err(err(
                FILES,
                format!("Required rendered output '{role}' is empty"),
            ));
        }
        actual_sha.insert(role, actual_sha256.clone());
        files.push(json!({
            "role": role,
            "path": relative,
            "sha256": actual_sha256,
            "bytes": actual_bytes,
            "format": "PNG",
            "width": RENDER_RESOLUTION,
            "height": RENDER_RESOLUTION,
        }));
    }
    files.push(json!({
        "role": "evidence",
        "path": RENDER_EVIDENCE_PATH,
        "sha256": evidence_sha256,
        "bytes": evidence_len,
        "format": "JSON",
    }));
    let files_value = Value::Array(files);
    let files_sha256 = sha256::hash_bytes(
        serde_json::to_string(&files_value)
            .map_err(|error| err(FILES, format!("Could not serialize render files: {error}")))?
            .as_bytes(),
    );

    let material_evidence = child(evidence, "material_evidence", MATERIAL, "evidence")?;
    let non_empty = child(
        material_evidence,
        "non_empty",
        MATERIAL,
        "evidence.material_evidence",
    )?;
    exact_keys(
        non_empty,
        &NON_EMPTY_KEYS,
        MATERIAL,
        "evidence.material_evidence.non_empty",
    )?;
    for role in NON_EMPTY_KEYS {
        let expected = child(outputs, role, FILES, "evidence.outputs")?
            .get("non_empty")
            .and_then(Value::as_bool)
            .ok_or_else(|| err(FILES, "studio output non_empty must be boolean"))?;
        if non_empty.get(role).and_then(Value::as_bool) != Some(expected) {
            return Err(err(
                MATERIAL,
                format!("Material non-empty evidence differs from output '{role}'"),
            ));
        }
    }
    for role in REQUIRED_NON_EMPTY_ROLES {
        if non_empty.get(role).and_then(Value::as_bool) != Some(true) {
            return Err(err(
                MATERIAL,
                format!("Required rendered role '{role}' must be non-empty"),
            ));
        }
    }
    if child(
        material_evidence,
        "source_material",
        MATERIAL,
        "evidence.material_evidence",
    )?
    .get("baseline")
        != Some(&Value::Object(material_slots.clone()))
        || child(
            material_evidence,
            "source_material",
            MATERIAL,
            "evidence.material_evidence",
        )?
        .get("restored")
            != Some(&Value::Object(slots_restored.clone()))
        || child(
            material_evidence,
            "source_material",
            MATERIAL,
            "evidence.material_evidence",
        )?
        .get("restored_to_baseline")
        .and_then(Value::as_bool)
            != Some(true)
    {
        return Err(err(
            MATERIAL,
            "Studio source material baseline and restored slots do not match the target",
        ));
    }
    boolean(
        material_evidence,
        "params_identical_except_material",
        true,
        MATERIAL,
        "evidence.material_evidence",
    )?;
    let material_shas = child(
        material_evidence,
        "controlled_material_sha256",
        MATERIAL,
        "evidence.material_evidence",
    )?;
    let material_a_spec_sha = require_hash(
        material_shas,
        "a",
        MATERIAL,
        "evidence.material_evidence.controlled_material_sha256",
    )?;
    let material_b_spec_sha = require_hash(
        material_shas,
        "b",
        MATERIAL,
        "evidence.material_evidence.controlled_material_sha256",
    )?;
    if material_a_spec_sha == material_b_spec_sha {
        return Err(err(
            MATERIAL,
            "Controlled comparison materials must not share a spec digest",
        ));
    }
    if text(
        material_evidence,
        "locked_parameters_sha256",
        MATERIAL,
        "evidence.material_evidence",
    )? != locked_sha256
    {
        return Err(err(
            MATERIAL,
            "Material comparison does not bind the locked rig digest",
        ));
    }
    let controlled = child(
        material_evidence,
        "controlled_materials",
        MATERIAL,
        "evidence.material_evidence",
    )?;
    validate_controlled_material(
        child(
            controlled,
            "a",
            MATERIAL,
            "evidence.material_evidence.controlled_materials",
        )?,
        "BK_Studio_Material_A",
        [0.72, 0.16, 0.08, 1.0],
        0.82,
        MATERIAL,
    )?;
    validate_controlled_material(
        child(
            controlled,
            "b",
            MATERIAL,
            "evidence.material_evidence.controlled_materials",
        )?,
        "BK_Studio_Material_B",
        [0.06, 0.28, 0.78, 1.0],
        0.16,
        MATERIAL,
    )?;
    let same_control = child(
        material_evidence,
        "same_material_control",
        MATERIAL,
        "evidence.material_evidence",
    )?;
    if !same_control
        .get("identical_to_material_a")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || !same_control
            .get("sha256_equal")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        || same_control
            .get("material_a_sha256")
            .and_then(Value::as_str)
            != Some(
                actual_sha
                    .get("material_a")
                    .map(String::as_str)
                    .ok_or_else(|| err(FILES, "missing material_a digest"))?,
            )
        || same_control.get("control_sha256").and_then(Value::as_str)
            != Some(
                actual_sha
                    .get("material_control")
                    .map(String::as_str)
                    .ok_or_else(|| err(FILES, "missing material_control digest"))?,
            )
    {
        return Err(err(
            MATERIAL,
            "Same-material control does not match material A",
        ));
    }
    let control_cmp = child(
        same_control,
        "comparison",
        MATERIAL,
        "evidence.material_evidence.same_material_control",
    )?;
    if uint(
        control_cmp,
        "changed_pixels",
        MATERIAL,
        "same_material_control.comparison",
    )? != 0
        || uint(
            control_cmp,
            "max_channel_delta",
            MATERIAL,
            "same_material_control.comparison",
        )? != 0
        || !close(
            number(
                control_cmp,
                "mean_channel_delta",
                MATERIAL,
                "same_material_control.comparison",
            )?,
            0.0,
            1e-12,
        )
    {
        return Err(err(
            MATERIAL,
            "Same-material control comparison is not pixel-identical to material A",
        ));
    }

    let a_vs_b = child(
        material_evidence,
        "material_a_vs_b",
        MATERIAL,
        "evidence.material_evidence",
    )?;
    if a_vs_b.get("identical").and_then(Value::as_bool) != Some(false)
        || a_vs_b.get("single_visible_mesh").and_then(Value::as_bool) != Some(true)
        || a_vs_b.get("localized_to_target").and_then(Value::as_bool) != Some(true)
    {
        return Err(err(
            MATERIAL,
            "Material A/B comparison does not prove distinct localized target change",
        ));
    }
    let vis = child(evidence, "target_visibility", VISIBILITY, "evidence")?;
    let mask_pixels = uint(vis, "mask_pixels", VISIBILITY, "evidence.target_visibility")?;
    let target_only_pixels = uint(
        vis,
        "target_only_pixels",
        VISIBILITY,
        "evidence.target_visibility",
    )?;
    let visible_pixels = uint(
        vis,
        "visible_pixels",
        VISIBILITY,
        "evidence.target_visibility",
    )?;
    if mask_pixels == 0 || target_only_pixels == 0 || visible_pixels != mask_pixels {
        return Err(err(
            VISIBILITY,
            "Studio visibility mask counts are empty or inconsistent",
        ));
    }
    let mask_pixels_avb = uint(a_vs_b, "mask_pixels", MATERIAL, "material_a_vs_b")?;
    let minimum_changed = uint(
        a_vs_b,
        "minimum_changed_pixels",
        MATERIAL,
        "material_a_vs_b",
    )?;
    let expected_minimum = (mask_pixels / 4).max(64);
    if mask_pixels_avb != mask_pixels || minimum_changed != expected_minimum {
        return Err(err(
            MATERIAL,
            "Material A/B mask or minimum significant pixel count is inconsistent",
        ));
    }
    for key in [
        "inside_target_mask_half_met",
        "inside_target_mask_significant_met",
    ] {
        boolean(a_vs_b, key, true, MATERIAL, "material_a_vs_b")?;
    }
    let reported_significant = uint(
        a_vs_b,
        "inside_target_mask_significant",
        MATERIAL,
        "material_a_vs_b",
    )?;
    let thresholds = child(a_vs_b, "thresholds", MATERIAL, "material_a_vs_b")?;
    if !close(
        number(
            thresholds,
            "inside_target_mask_changed_fraction",
            MATERIAL,
            "material_a_vs_b.thresholds",
        )?,
        0.5,
        1e-12,
    ) || uint(
        thresholds,
        "inside_target_mask_significant_pixels",
        MATERIAL,
        "material_a_vs_b.thresholds",
    )? != expected_minimum
        || uint(
            thresholds,
            "global_significant_pixels",
            MATERIAL,
            "material_a_vs_b.thresholds",
        )? != expected_minimum
        || !close(
            number(
                thresholds,
                "mean_channel_delta",
                MATERIAL,
                "material_a_vs_b.thresholds",
            )?,
            2.0,
            1e-12,
        )
        || !close(
            number(
                thresholds,
                "region_color_distance",
                MATERIAL,
                "material_a_vs_b.thresholds",
            )?,
            20.0,
            1e-12,
        )
    {
        return Err(err(
            MATERIAL,
            "Material A/B thresholds differ from the fixed comparison contract",
        ));
    }
    let avb_cmp = child(
        a_vs_b,
        "comparison",
        MATERIAL,
        "evidence.material_evidence.material_a_vs_b",
    )?;
    let inside_mask_changed = uint(
        avb_cmp,
        "inside_target_mask_changed",
        MATERIAL,
        "material_a_vs_b.comparison",
    )?;
    let inside_mask_significant = uint(
        avb_cmp,
        "inside_target_mask_significant",
        MATERIAL,
        "material_a_vs_b.comparison",
    )?;
    let mean_delta = number(
        avb_cmp,
        "mean_channel_delta",
        MATERIAL,
        "material_a_vs_b.comparison",
    )?;
    if inside_mask_significant != reported_significant
        || !valid_mask_changes(mask_pixels, inside_mask_changed, inside_mask_significant)
        || !close(
            number(
                a_vs_b,
                "inside_target_mask_fraction",
                MATERIAL,
                "material_a_vs_b",
            )?,
            inside_mask_changed as f64 / mask_pixels as f64,
            1e-12,
        )
        || mean_delta < 2.0
        || uint(
            avb_cmp,
            "outside_dilated_target_mask_changed",
            MATERIAL,
            "material_a_vs_b.comparison",
        )? != 0
        || uint(
            avb_cmp,
            "total_pixels",
            MATERIAL,
            "material_a_vs_b.comparison",
        )? != RENDER_RESOLUTION * RENDER_RESOLUTION
    {
        return Err(err(
            MATERIAL,
            "Material A/B comparison does not meet the fixed localized change thresholds",
        ));
    }
    let region_rgb = child(a_vs_b, "region_mean_rgb", MATERIAL, "material_a_vs_b")?;
    let rgb_a = numbers3(
        field(region_rgb, "a", MATERIAL, "material_a_vs_b.region_mean_rgb")?,
        MATERIAL,
        "material_a_vs_b.region_mean_rgb.a",
    )?;
    let rgb_b = numbers3(
        field(region_rgb, "b", MATERIAL, "material_a_vs_b.region_mean_rgb")?,
        MATERIAL,
        "material_a_vs_b.region_mean_rgb.b",
    )?;
    let region_distance = number(a_vs_b, "region_color_distance", MATERIAL, "material_a_vs_b")?;
    let expected_distance = ((rgb_a[0] - rgb_b[0]).powi(2)
        + (rgb_a[1] - rgb_b[1]).powi(2)
        + (rgb_a[2] - rgb_b[2]).powi(2))
    .sqrt();
    if region_distance < 20.0 || !close(region_distance, expected_distance, 1e-5) {
        return Err(err(
            MATERIAL,
            "Material A/B target-region color distance is inconsistent or below threshold",
        ));
    }

    // Visibility masks, ratios, contribution and every visibility check.
    let visibility_checks = all_true_checks(
        field(vis, "checks", VISIBILITY, "evidence.target_visibility")?,
        &VISIBILITY_CHECKS,
        CHECKS,
        "evidence.target_visibility.checks",
    )?;
    boolean(
        vis,
        "visible",
        true,
        VISIBILITY,
        "evidence.target_visibility",
    )?;
    boolean(
        vis,
        "decoded",
        true,
        VISIBILITY,
        "evidence.target_visibility",
    )?;
    let visible_ratio = number(
        vis,
        "visible_ratio",
        VISIBILITY,
        "evidence.target_visibility",
    )?;
    let occlusion_ratio = number(
        vis,
        "occlusion_ratio",
        VISIBILITY,
        "evidence.target_visibility",
    )?;
    let expected_ratio = mask_pixels as f64 / target_only_pixels as f64;
    if !close(visible_ratio, expected_ratio, 1e-9)
        || !close(occlusion_ratio, 1.0 - visible_ratio, 1e-9)
        || visible_ratio < 0.5
        || !close(
            number(
                vis,
                "minimum_visible_ratio",
                VISIBILITY,
                "evidence.target_visibility",
            )?,
            0.5,
            1e-12,
        )
    {
        return Err(err(
            VISIBILITY,
            "Studio target visibility ratio does not meet the 50% policy",
        ));
    }
    let total_pixels = (RENDER_RESOLUTION * RENDER_RESOLUTION) as f64;
    if !close(
        number(
            vis,
            "coverage_ratio",
            VISIBILITY,
            "evidence.target_visibility",
        )?,
        mask_pixels as f64 / total_pixels,
        1e-9,
    ) || !close(
        number(
            vis,
            "target_only_coverage_ratio",
            VISIBILITY,
            "evidence.target_visibility",
        )?,
        target_only_pixels as f64 / total_pixels,
        1e-9,
    ) {
        return Err(err(
            VISIBILITY,
            "Studio mask coverage ratios do not match pixel counts",
        ));
    }
    let bbox = validate_bbox(
        field(vis, "bbox_px", VISIBILITY, "evidence.target_visibility")?,
        VISIBILITY,
        "evidence.target_visibility.bbox_px",
    )?;
    let target_only_bbox = validate_bbox(
        field(
            vis,
            "target_only_bbox_px",
            VISIBILITY,
            "evidence.target_visibility",
        )?,
        VISIBILITY,
        "evidence.target_visibility.target_only_bbox_px",
    )?;
    let margins = child(vis, "margins_px", VISIBILITY, "evidence.target_visibility")?;
    let target_only_margins = child(
        vis,
        "target_only_margins_px",
        VISIBILITY,
        "evidence.target_visibility",
    )?;
    for margins_map in [margins, target_only_margins] {
        for key in ["left", "top", "right", "bottom"] {
            if uint(
                margins_map,
                key,
                VISIBILITY,
                "evidence.target_visibility.margins_px",
            )? < 1
            {
                return Err(err(
                    VISIBILITY,
                    "Studio visibility mask is clipped at a frame margin",
                ));
            }
        }
    }
    let centroid = numbers2(
        field(vis, "centroid_px", VISIBILITY, "evidence.target_visibility")?,
        VISIBILITY,
        "evidence.target_visibility.centroid_px",
    )?;
    let target_only_centroid = numbers2(
        field(
            vis,
            "target_only_centroid_px",
            VISIBILITY,
            "evidence.target_visibility",
        )?,
        VISIBILITY,
        "evidence.target_visibility.target_only_centroid_px",
    )?;
    if [centroid, target_only_centroid].iter().any(|point| {
        point[0] < 0.0
            || point[0] > RENDER_RESOLUTION as f64
            || point[1] < 0.0
            || point[1] > RENDER_RESOLUTION as f64
    }) {
        return Err(err(VISIBILITY, "Studio mask centroid is outside the image"));
    }
    for key in ["clipped", "target_only_clipped"] {
        boolean(vis, key, false, VISIBILITY, "evidence.target_visibility")?;
    }
    for key in ["centered", "target_only_centered"] {
        boolean(vis, key, true, VISIBILITY, "evidence.target_visibility")?;
    }
    let contribution = child(
        vis,
        "contribution",
        VISIBILITY,
        "evidence.target_visibility",
    )?;
    let contribution_mask = uint(
        contribution,
        "mask_pixels",
        VISIBILITY,
        "visibility.contribution",
    )?;
    let changed_pixels = uint(
        contribution,
        "changed_pixels",
        VISIBILITY,
        "visibility.contribution",
    )?;
    let significant_pixels = uint(
        contribution,
        "significant_pixels",
        VISIBILITY,
        "visibility.contribution",
    )?;
    let contribution_minimum = uint(
        contribution,
        "minimum_significant_pixels",
        VISIBILITY,
        "visibility.contribution",
    )?;
    if contribution_mask != mask_pixels
        || changed_pixels > mask_pixels
        || significant_pixels > changed_pixels
        || contribution_minimum != expected_minimum
        || significant_pixels < expected_minimum
        || significant_pixels.saturating_mul(2) < mask_pixels
        || !close(
            number(
                contribution,
                "significant_fraction",
                VISIBILITY,
                "visibility.contribution",
            )?,
            significant_pixels as f64 / mask_pixels as f64,
            1e-9,
        )
    {
        return Err(err(
            VISIBILITY,
            "Studio target contribution does not meet the fixed significance policy",
        ));
    }
    let contribution_thresholds = child(
        contribution,
        "thresholds",
        VISIBILITY,
        "visibility.contribution",
    )?;
    if uint(
        contribution_thresholds,
        "foreground_channel_delta",
        VISIBILITY,
        "visibility.contribution.thresholds",
    )? != 8
        || !close(
            number(
                contribution_thresholds,
                "significant_fraction",
                VISIBILITY,
                "visibility.contribution.thresholds",
            )?,
            0.5,
            1e-12,
        )
    {
        return Err(err(
            VISIBILITY,
            "Studio contribution thresholds differ from the fixed policy",
        ));
    }
    let primary_region = child(
        vis,
        "primary_region",
        VISIBILITY,
        "evidence.target_visibility",
    )?;
    if uint(
        primary_region,
        "pixels",
        VISIBILITY,
        "visibility.primary_region",
    )? != mask_pixels
        || !number(
            primary_region,
            "differs_from_background_fraction",
            VISIBILITY,
            "visibility.primary_region",
        )?
        .is_finite()
        || uint(
            primary_region,
            "distinct_colors",
            VISIBILITY,
            "visibility.primary_region",
        )? == 0
    {
        return Err(err(
            VISIBILITY,
            "Studio primary-region visibility diagnostics are inconsistent",
        ));
    }
    let _ = numbers3(
        field(
            primary_region,
            "mean_rgb",
            VISIBILITY,
            "visibility.primary_region",
        )?,
        VISIBILITY,
        "visibility.primary_region.mean_rgb",
    )?;

    // Isolation and cleanup checks.
    let isolation = child(evidence, "isolation", EVIDENCE, "evidence")?;
    let isolation_keys = [
        "fresh_isolated_runtime",
        "fresh_session",
        "session_closed",
        "source_glb_read_only",
        "source_glb_unchanged",
        "scene_restored",
        "inspection_unchanged",
        "scene_fingerprint_unchanged",
        "outputs_fresh",
    ];
    for key in isolation_keys {
        boolean(
            isolation,
            key,
            true,
            "wrong_render_checks",
            "evidence.isolation",
        )?;
    }
    if text(
        isolation,
        "source_glb_sha256_before",
        EVIDENCE,
        "evidence.isolation",
    )? != glb_sha256
        || text(
            isolation,
            "source_glb_sha256_after",
            EVIDENCE,
            "evidence.isolation",
        )? != glb_sha256
    {
        return Err(err(
            "wrong_render_parent",
            "Studio isolation does not bind the final GLB digest before and after capture",
        ));
    }
    let cleanup = child(isolation, "studio_cleanup", EVIDENCE, "evidence.isolation")?;
    for key in [
        "target_materials_restored",
        "source_lights_restored",
        "scene_camera_world_restored",
        "render_settings_restored",
        "backface_culling_restored",
        "helpers_removed",
    ] {
        boolean(
            cleanup,
            key,
            true,
            "wrong_render_checks",
            "evidence.isolation.studio_cleanup",
        )?;
    }
    if uint(
        cleanup,
        "original_objects",
        EVIDENCE,
        "evidence.isolation.studio_cleanup",
    )? != uint(
        cleanup,
        "final_objects",
        EVIDENCE,
        "evidence.isolation.studio_cleanup",
    )? {
        return Err(err(
            "wrong_render_checks",
            "Studio cleanup did not preserve the object count",
        ));
    }

    let checks = json!({
        "studio": studio_checks,
        "target_visibility": visibility_checks,
        "material": {
            "params_identical_except_material": true,
            "same_material_control_identical": true,
            "same_material_control_sha256_equal": true,
            "material_a_vs_b_differs": true,
            "inside_target_mask_half_met": true,
            "inside_target_mask_significant_met": true,
            "material_change_localized_to_target": true,
            "non_empty_primary": true,
            "non_empty_target_mask": true,
            "non_empty_target_only_mask": true,
            "non_empty_material_a": true,
            "non_empty_material_b": true,
            "non_empty_material_control": true,
        },
        "isolation": {
            "fresh_isolated_runtime": true,
            "fresh_session": true,
            "session_closed": true,
            "source_glb_read_only": true,
            "source_glb_unchanged": true,
            "scene_restored": true,
            "inspection_unchanged": true,
            "scene_fingerprint_unchanged": true,
            "outputs_fresh": true,
            "cleanup_target_materials_restored": true,
            "cleanup_source_lights_restored": true,
            "cleanup_scene_camera_world_restored": true,
            "cleanup_render_settings_restored": true,
            "cleanup_backface_culling_restored": true,
            "cleanup_helpers_removed": true,
            "cleanup_object_count_preserved": true,
        },
        "locked": {
            "identical_across_variants": true,
            "mask_camera_render_and_color_equal": true,
            "target_only_mask_and_no_target_locks_verified": true,
            "view_is_isometric": true,
            "resolution_fixed_1024": true,
            "samples_fixed_16": true,
            "seed_fixed_20261219": true,
            "target_unique_visible_mesh": true,
        },
        "culling": {
            "raw_glb_contract_verified": true,
            "backface_culling_faithful": true,
            "importer_slot_mapping_verified": true,
            "primary_a_b_control_and_masks_consistent": true,
        },
        "opacity": {
            "policy_opaque_only": true,
            "target_opaque": true,
            "scene_visible_opaque": true,
        },
    });

    let effective_camera = json!({
        "name": text(locked_camera, "name", CAMERA, "locked.camera")?,
        "type": "PERSP",
        "view": "isometric",
        "direction_source": RENDER_DIRECTION_SOURCE,
        "direction_normalized": unit,
        "view_direction": view_direction,
        "lens_mm": 50.0,
        "sensor_width_mm": 36.0,
        "sensor_fit": "HORIZONTAL",
        "shift_x": 0.0,
        "shift_y": 0.0,
        "margin_factor": 1.35,
        "target_m": cam_target,
        "location_m": cam_location,
        "rotation_euler": cam_rotation,
        "matrix_world": matrix,
        "distance_m": distance,
        "frame_width_m": frame_width,
        "pixels_per_meter": pixels_per_meter,
        "clip_start_m": clip_start,
        "clip_end_m": clip_end,
        "locked_sha256": locked_sha256,
    });
    let render_meta = json!({
        "schema": STUDIO_SCHEMA,
        "method": STUDIO_METHOD,
        "resolution": RENDER_RESOLUTION,
        "resolution_xy": [RENDER_RESOLUTION, RENDER_RESOLUTION],
        "samples": RENDER_SAMPLES,
        "seed": RENDER_SEED,
        "engine": "CYCLES",
        "device": "CPU",
        "exposure": 0.0,
        "color_management": color,
        "lights": locked_lights,
        "world": locked_world,
        "scene_unit_scale_length": scene_unit_scale,
        "runtime_version": runtime_version,
        "expected_version": EXPECTED_BA_VERSION,
        "locked_schema": STUDIO_LOCKED_SCHEMA,
        "locked_sha256": locked_sha256,
    });
    let target_norm = json!({
        "id": target_id,
        "name": target_name,
        "type": "MESH",
        "selection": "single_visible_mesh",
        "opaque": true,
        "opacity_policy": "opaque_only",
        "bounds_m": {"min": min, "max": max},
        "dimensions_m": dimensions,
        "center_m": center,
        "radius_m": radius,
        "vertices": _target_vertices,
        "triangles": target_triangles,
        "material_slots": material_slots,
        "material_slots_restored": slots_restored,
        "used_materials": used_materials,
    });
    let visibility_norm = json!({
        "visible": true,
        "decoded": true,
        "mask_pixels": mask_pixels,
        "visible_pixels": visible_pixels,
        "target_only_pixels": target_only_pixels,
        "visible_ratio": visible_ratio,
        "occlusion_ratio": occlusion_ratio,
        "minimum_visible_ratio": 0.5,
        "coverage_ratio": vis["coverage_ratio"],
        "target_only_coverage_ratio": vis["target_only_coverage_ratio"],
        "bbox_px": bbox,
        "target_only_bbox_px": target_only_bbox,
        "margins_px": margins,
        "target_only_margins_px": target_only_margins,
        "centroid_px": centroid,
        "target_only_centroid_px": target_only_centroid,
        "clipped": false,
        "centered": true,
        "target_only_clipped": false,
        "target_only_centered": true,
        "contribution": contribution,
        "primary_region": primary_region,
    });
    let material_norm = json!({
        "material_a_sha256": actual_sha["material_a"],
        "material_b_sha256": actual_sha["material_b"],
        "material_control_sha256": actual_sha["material_control"],
        "controlled_material_sha256": material_shas,
        "same_material_control_changed_pixels": 0,
        "material_a_vs_b_inside_changed": inside_mask_changed,
        "material_a_vs_b_inside_significant": inside_mask_significant,
        "material_a_vs_b_mean_channel_delta": mean_delta,
        "material_a_vs_b_region_color_distance": region_distance,
        "material_a_vs_b_region_mean_rgb": region_rgb,
        "material_a_vs_b_outside_dilated_changed": 0,
        "material_a_vs_b_changed_pixels": avb_cmp["changed_pixels"],
        "material_a_vs_b_thresholds": thresholds,
        "single_visible_mesh": true,
        "localized_to_target": true,
    });

    let binding = json!({
        "format": RENDER_FORMAT,
        "lod": Value::Null,
        "path": RENDER_EVIDENCE_PATH,
        "sha256": evidence_sha256,
        "bytes": evidence_len,
        "parent_role": "glb",
        "parent_sha256": glb_sha256,
        "input_glb": {
            "role": "glb",
            "path": "web/asset.glb",
            "sha256": glb_sha256,
            "bytes": glb_bytes,
            "triangles": glb_triangles,
        },
        "files": files_value,
        "files_sha256": files_sha256,
        "render": render_meta,
        "effective_camera": effective_camera,
        "target": target_norm,
        "checks": checks,
        "visibility": visibility_norm,
        "material_comparison": material_norm,
    });
    let glb_output = json!({
        "format": "glb",
        "lod": 0,
        "path": "web/asset.glb",
        "sha256": glb_sha256,
        "bytes": glb_bytes,
        "raw_triangles": glb_triangles,
    });
    validate_render_output(&binding, &glb_output, target_parts)?;
    Ok(binding)
}

fn validate_lights(lights: &[Value], status: &'static str) -> Result<(), (&'static str, String)> {
    if lights.len() != 3 {
        return Err(err(
            status,
            "Studio locked rig must contain exactly three SUN lights",
        ));
    }
    let expected = [
        ("BK_Studio_Key", 1.5, 0.05),
        ("BK_Studio_Fill", 0.55, 0.10),
        ("BK_Studio_Rim", 0.9, 0.04),
    ];
    for (index, light) in lights.iter().enumerate() {
        let light = object(light, status, "locked.lights[]")?;
        if text(light, "name", status, "locked.lights[]")? != expected[index].0
            || text(light, "type", status, "locked.lights[]")? != "SUN"
            || !close(
                number(light, "energy", status, "locked.lights[]")?,
                expected[index].1,
                1e-4,
            )
            || !close(
                number(light, "angle", status, "locked.lights[]")?,
                expected[index].2,
                1e-4,
            )
        {
            return Err(err(
                status,
                "Studio light rig differs from the fixed three-SUN rig",
            ));
        }
        boolean(light, "hide_render", false, status, "locked.lights[]")?;
        let color = numbers3(
            field(light, "color", status, "locked.lights[]")?,
            status,
            "locked.lights[].color",
        )?;
        if color.iter().any(|value| !close(*value, 1.0, 1e-6)) {
            return Err(err(status, "Studio light color is not white"));
        }
        let direction = numbers3(
            field(light, "direction_from_target", status, "locked.lights[]")?,
            status,
            "locked.lights[].direction_from_target",
        )?;
        let norm = (direction[0] * direction[0]
            + direction[1] * direction[1]
            + direction[2] * direction[2])
            .sqrt();
        if !close(norm, 1.0, 1e-5) {
            return Err(err(status, "Studio light direction is not normalized"));
        }
    }
    Ok(())
}

fn validate_world(
    world: &Map<String, Value>,
    status: &'static str,
) -> Result<(), (&'static str, String)> {
    if text(world, "name", status, "locked.world")? != "BK_Studio_World"
        || !close(
            number(world, "strength", status, "locked.world")?,
            1.0,
            1e-6,
        )
    {
        return Err(err(
            status,
            "Studio world differs from the fixed studio world",
        ));
    }
    let color = numbers3(
        field(world, "color", status, "locked.world")?,
        status,
        "locked.world.color",
    )?;
    for (actual, expected) in color.iter().zip([0.13, 0.145, 0.17]) {
        if !close(*actual, expected, 1e-4) {
            return Err(err(
                status,
                "Studio world color differs from the fixed background",
            ));
        }
    }
    Ok(())
}

fn validate_controlled_material(
    material: &Map<String, Value>,
    expected_name: &str,
    expected_color: [f64; 4],
    expected_roughness: f64,
    status: &'static str,
) -> Result<(), (&'static str, String)> {
    if text(material, "name", status, "controlled_materials")? != expected_name
        || text(material, "culled_name", status, "controlled_materials")?
            != format!("{expected_name}_Culled")
        || text(material, "node", status, "controlled_materials")? != "Principled BSDF"
    {
        return Err(err(
            status,
            "Controlled material identity differs from the fixed pair",
        ));
    }
    let spec = child(material, "spec", status, "controlled_materials")?;
    let base_color = field(spec, "base_color", status, "controlled spec")?
        .as_array()
        .filter(|items| items.len() == 4)
        .ok_or_else(|| err(status, "spec.base_color must have four numbers"))?;
    let mut color = [0.0f64; 4];
    for (index, item) in base_color.iter().enumerate() {
        color[index] = item
            .as_f64()
            .filter(|value| value.is_finite())
            .ok_or_else(|| err(status, "spec.base_color entries must be finite"))?;
    }
    if (0..4).any(|index| !close(color[index], expected_color[index], 1e-5))
        || !close(number(spec, "metallic", status, "spec")?, 0.0, 1e-6)
        || !close(
            number(spec, "roughness", status, "spec")?,
            expected_roughness,
            1e-5,
        )
        || !close(number(spec, "ior", status, "spec")?, 1.45, 1e-5)
        || !close(
            number(spec, "specular_ior_level", status, "spec")?,
            0.5,
            1e-5,
        )
    {
        return Err(err(
            status,
            "Controlled material spec differs from the fixed pair",
        ));
    }
    Ok(())
}

fn validate_bbox(
    value: &Value,
    status: &'static str,
    label: &str,
) -> Result<Vec<u64>, (&'static str, String)> {
    let items = value
        .as_array()
        .filter(|items| items.len() == 4)
        .ok_or_else(|| {
            err(
                status,
                format!("{label} must have four integer coordinates"),
            )
        })?;
    let mut out = Vec::with_capacity(4);
    for item in items {
        out.push(
            item.as_u64()
                .ok_or_else(|| err(status, format!("{label} must be integers")))?,
        );
    }
    if out[0] >= out[2]
        || out[1] >= out[3]
        || out[2] >= RENDER_RESOLUTION
        || out[3] >= RENDER_RESOLUTION
    {
        return Err(err(
            status,
            format!("{label} is outside the rendered image"),
        ));
    }
    Ok(out)
}

pub(super) fn build_render_stage(
    staging: &Path,
    evidence: &Value,
    glb_sha256: &str,
    glb_bytes: u64,
    glb_triangles: u64,
    runtime_version: &str,
    target_parts: &[String],
) -> Result<Value, BkError> {
    compute_binding(
        staging,
        evidence,
        glb_sha256,
        glb_bytes,
        glb_triangles,
        runtime_version,
        target_parts,
    )
    .map_err(|(status, message)| {
        BkError::state(
            "RENDER_VERIFICATION_FAILED",
            format!("Product render verification failed ({status}): {message}"),
        )
    })
}

pub(super) fn reverify_render_stage(
    staging: &Path,
    bound: &Value,
    glb_sha256: &str,
    glb_bytes: u64,
    target_parts: &[String],
) -> Result<(), BkError> {
    let glb_output = json!({
        "format": "glb",
        "lod": 0,
        "path": "web/asset.glb",
        "sha256": glb_sha256,
        "bytes": glb_bytes,
        "raw_triangles": bound["input_glb"]["triangles"],
    });
    validate_render_output(bound, &glb_output, target_parts).map_err(|(status, message)| {
        BkError::state(
            "DELIVERY_BINDING_MISMATCH",
            format!("Bound product render evidence is invalid ({status}): {message}"),
        )
    })?;
    let runtime_version = bound["render"]["runtime_version"].as_str().ok_or_else(|| {
        BkError::state(
            "DELIVERY_BINDING_MISMATCH",
            "Render runtime version missing",
        )
    })?;
    let evidence_bytes = fs::read(staging.join(RENDER_EVIDENCE_PATH)).map_err(|error| {
        BkError::state(
            "DELIVERY_BINDING_MISMATCH",
            format!("Could not reread staged studio evidence before publication: {error}"),
        )
    })?;
    let evidence: Value = serde_json::from_slice(&evidence_bytes).map_err(|error| {
        BkError::state(
            "DELIVERY_BINDING_MISMATCH",
            format!("Staged studio evidence JSON became invalid before publication: {error}"),
        )
    })?;
    let rebuilt = compute_binding(
        staging,
        &evidence,
        glb_sha256,
        glb_bytes,
        bound["input_glb"]["triangles"].as_u64().unwrap_or(u64::MAX),
        runtime_version,
        target_parts,
    )
    .map_err(|(status, message)| {
        BkError::state(
            "DELIVERY_BINDING_MISMATCH",
            format!("Staged product render no longer verifies ({status}): {message}"),
        )
    })?;
    if rebuilt != *bound {
        return Err(BkError::state(
            "DELIVERY_BINDING_MISMATCH",
            "Bound product render evidence differs from the fully reverified staged render package",
        ));
    }
    Ok(())
}

pub(super) fn validate_render_output(
    output: &Value,
    glb_output: &Value,
    target_parts: &[String],
) -> Result<(), (&'static str, String)> {
    const STRUCTURE: &str = "invalid_render_binding";
    const FILES: &str = "invalid_render_files";
    const CAMERA: &str = "invalid_render_camera";
    const RENDER: &str = "invalid_render_render";
    const TARGET: &str = "invalid_render_target";
    const CHECKS: &str = "wrong_render_checks";
    const VISIBILITY: &str = "invalid_render_visibility";
    const MATERIAL: &str = "invalid_render_material";
    const PARENT: &str = "wrong_render_parent";

    let out = object(output, STRUCTURE, "render output")?;
    exact_keys(
        out,
        &[
            "format",
            "lod",
            "path",
            "sha256",
            "bytes",
            "parent_role",
            "parent_sha256",
            "input_glb",
            "files",
            "files_sha256",
            "render",
            "effective_camera",
            "target",
            "checks",
            "visibility",
            "material_comparison",
        ],
        STRUCTURE,
        "render output",
    )?;
    if text(out, "format", STRUCTURE, "render output")? != RENDER_FORMAT
        || !field(out, "lod", STRUCTURE, "render output")?.is_null()
        || text(out, "path", STRUCTURE, "render output")? != RENDER_EVIDENCE_PATH
        || text(out, "parent_role", STRUCTURE, "render output")? != "glb"
    {
        return Err(err(
            STRUCTURE,
            "render output must be the bound studio_render evidence with no LOD and parent role glb",
        ));
    }
    let sha = require_hash(out, "sha256", STRUCTURE, "render output")?;
    let bytes = uint(out, "bytes", STRUCTURE, "render output")?;
    if bytes == 0 {
        return Err(err(STRUCTURE, "render evidence bytes must be positive"));
    }
    let glb = object(glb_output, PARENT, "binding glb output")?;
    let glb_sha = require_hash(glb, "sha256", PARENT, "binding glb output")?;
    let glb_bytes = uint(glb, "bytes", PARENT, "binding glb output")?;
    let glb_path = text(glb, "path", PARENT, "binding glb output")?;
    let glb_triangles = uint(glb, "raw_triangles", PARENT, "binding glb output")?;
    if text(out, "parent_sha256", PARENT, "render output")? != glb_sha {
        return Err(err(
            PARENT,
            "render output parent_sha256 does not match the bound final GLB",
        ));
    }
    let input = child(out, "input_glb", PARENT, "render output")?;
    if text(input, "role", PARENT, "render output.input_glb")? != "glb"
        || text(input, "path", PARENT, "render output.input_glb")? != glb_path
        || text(input, "sha256", PARENT, "render output.input_glb")? != glb_sha
        || uint(input, "bytes", PARENT, "render output.input_glb")? != glb_bytes
        || uint(input, "triangles", PARENT, "render output.input_glb")? != glb_triangles
    {
        return Err(err(
            PARENT,
            "render output input_glb does not exactly bind the final GLB role, path, digest, bytes and triangles",
        ));
    }

    let files = array(out, "files", FILES, "render output")?;
    if files.len() != PNG_FILES.len() + 1 {
        return Err(err(
            FILES,
            "render output files must bind exactly seven PNGs and the studio evidence JSON",
        ));
    }
    let files_sha256 = require_hash(out, "files_sha256", FILES, "render output")?;
    let expected_files_sha256 = sha256::hash_bytes(
        serde_json::to_string(&Value::Array(files.clone()))
            .map_err(|error| {
                err(
                    FILES,
                    format!("Could not serialize bound render files: {error}"),
                )
            })?
            .as_bytes(),
    );
    if files_sha256 != expected_files_sha256 {
        return Err(err(
            FILES,
            "render output files list does not match its bound files_sha256",
        ));
    }
    let mut seen_roles = BTreeSet::new();
    let mut seen_paths = BTreeSet::new();
    for (index, (role, relative)) in PNG_FILES.iter().enumerate() {
        let file = object(&files[index], FILES, "render output.files[]")?;
        exact_keys(
            file,
            &[
                "role", "path", "sha256", "bytes", "format", "width", "height",
            ],
            FILES,
            "render output.files[]",
        )?;
        let file_sha = require_hash(file, "sha256", FILES, "render output.files[]")?;
        if text(file, "role", FILES, "render output.files[]")? != *role
            || text(file, "path", FILES, "render output.files[]")? != *relative
            || uint(file, "bytes", FILES, "render output.files[]")? == 0
            || text(file, "format", FILES, "render output.files[]")? != "PNG"
            || uint(file, "width", FILES, "render output.files[]")? != RENDER_RESOLUTION
            || uint(file, "height", FILES, "render output.files[]")? != RENDER_RESOLUTION
            || !seen_roles.insert(*role)
            || !seen_paths.insert(*relative)
        {
            return Err(err(
                FILES,
                format!("render output file role/path/digest '{role}' is invalid or duplicated"),
            ));
        }
        let _ = file_sha;
    }
    let evidence_file = object(&files[PNG_FILES.len()], FILES, "render output.files[]")?;
    exact_keys(
        evidence_file,
        &["role", "path", "sha256", "bytes", "format"],
        FILES,
        "render output.files[]",
    )?;
    if text(evidence_file, "role", FILES, "render output.files[]")? != "evidence"
        || text(evidence_file, "path", FILES, "render output.files[]")? != RENDER_EVIDENCE_PATH
        || text(evidence_file, "sha256", FILES, "render output.files[]")? != sha
        || uint(evidence_file, "bytes", FILES, "render output.files[]")? != bytes
        || text(evidence_file, "format", FILES, "render output.files[]")? != "JSON"
    {
        return Err(err(
            FILES,
            "render evidence file entry does not match the bound JSON path/digest/bytes",
        ));
    }

    let render = child(out, "render", RENDER, "render output")?;
    exact_keys(
        render,
        &[
            "schema",
            "method",
            "resolution",
            "resolution_xy",
            "samples",
            "seed",
            "engine",
            "device",
            "exposure",
            "color_management",
            "lights",
            "world",
            "scene_unit_scale_length",
            "runtime_version",
            "expected_version",
            "locked_schema",
            "locked_sha256",
        ],
        RENDER,
        "render output.render",
    )?;
    if text(render, "schema", RENDER, "render output.render")? != STUDIO_SCHEMA
        || text(render, "method", RENDER, "render output.render")? != STUDIO_METHOD
        || uint(render, "resolution", RENDER, "render output.render")? != RENDER_RESOLUTION
        || field(render, "resolution_xy", RENDER, "render output.render")?
            != &json!([RENDER_RESOLUTION, RENDER_RESOLUTION])
        || uint(render, "samples", RENDER, "render output.render")? != RENDER_SAMPLES
        || uint(render, "seed", RENDER, "render output.render")? != RENDER_SEED
        || text(render, "engine", RENDER, "render output.render")? != "CYCLES"
        || text(render, "device", RENDER, "render output.render")? != "CPU"
        || !close(
            number(render, "exposure", RENDER, "render output.render")?,
            0.0,
            1e-9,
        )
        || text(render, "expected_version", RENDER, "render output.render")? != EXPECTED_BA_VERSION
        || text(render, "locked_schema", RENDER, "render output.render")? != STUDIO_LOCKED_SCHEMA
        || !text(render, "runtime_version", RENDER, "render output.render")?
            .starts_with(&format!("ba {EXPECTED_BA_VERSION} "))
        || !text(render, "runtime_version", RENDER, "render output.render")?
            .contains(PINNED_BAKU_COMMIT)
        || !number(
            render,
            "scene_unit_scale_length",
            RENDER,
            "render output.render",
        )?
        .is_finite()
        || number(
            render,
            "scene_unit_scale_length",
            RENDER,
            "render output.render",
        )? <= 0.0
    {
        return Err(err(
            RENDER,
            "render output fixed render metadata is invalid",
        ));
    }
    let locked_sha = require_hash(render, "locked_sha256", RENDER, "render output.render")?;
    let color = child(render, "color_management", RENDER, "render output.render")?;
    exact_keys(
        color,
        &[
            "display_device",
            "view_transform",
            "look",
            "exposure",
            "gamma",
            "use_curve_mapping",
        ],
        RENDER,
        "render output.render.color_management",
    )?;
    if text(color, "display_device", RENDER, "color_management")? != "sRGB"
        || text(color, "view_transform", RENDER, "color_management")? != "Standard"
        || text(color, "look", RENDER, "color_management")? != "None"
        || !close(
            number(color, "exposure", RENDER, "color_management")?,
            0.0,
            1e-9,
        )
        || !close(
            number(color, "gamma", RENDER, "color_management")?,
            1.0,
            1e-9,
        )
    {
        return Err(err(
            RENDER,
            "render output color management is not fixed sRGB Standard",
        ));
    }
    boolean(
        color,
        "use_curve_mapping",
        false,
        RENDER,
        "color_management",
    )?;
    let lights = array(render, "lights", RENDER, "render output.render")?;
    validate_lights(lights, RENDER)?;
    let world = child(render, "world", RENDER, "render output.render")?;
    validate_world(world, RENDER)?;

    let camera = child(out, "effective_camera", CAMERA, "render output")?;
    exact_keys(
        camera,
        &[
            "name",
            "type",
            "view",
            "direction_source",
            "direction_normalized",
            "view_direction",
            "lens_mm",
            "sensor_width_mm",
            "sensor_fit",
            "shift_x",
            "shift_y",
            "margin_factor",
            "target_m",
            "location_m",
            "rotation_euler",
            "matrix_world",
            "distance_m",
            "frame_width_m",
            "pixels_per_meter",
            "clip_start_m",
            "clip_end_m",
            "locked_sha256",
        ],
        CAMERA,
        "render output.effective_camera",
    )?;
    let _ = text(camera, "name", CAMERA, "effective_camera")?;
    let unit = direction_unit();
    let view_direction = numbers3(
        field(camera, "view_direction", CAMERA, "effective_camera")?,
        CAMERA,
        "effective_camera.view_direction",
    )?;
    let direction_source = numbers3(
        field(camera, "direction_source", CAMERA, "effective_camera")?,
        CAMERA,
        "effective_camera.direction_source",
    )?;
    let direction_normalized = numbers3(
        field(camera, "direction_normalized", CAMERA, "effective_camera")?,
        CAMERA,
        "effective_camera.direction_normalized",
    )?;
    if text(camera, "type", CAMERA, "effective_camera")? != "PERSP"
        || text(camera, "view", CAMERA, "effective_camera")? != "isometric"
        || text(camera, "sensor_fit", CAMERA, "effective_camera")? != "HORIZONTAL"
        || (0..3).any(|axis| {
            !close(direction_source[axis], RENDER_DIRECTION_SOURCE[axis], 1e-9)
                || !close(direction_normalized[axis], unit[axis], 1e-9)
                || !close(view_direction[axis], unit[axis], 1e-6)
        })
        || !close(
            number(camera, "lens_mm", CAMERA, "effective_camera")?,
            50.0,
            1e-6,
        )
        || !close(
            number(camera, "sensor_width_mm", CAMERA, "effective_camera")?,
            36.0,
            1e-6,
        )
        || !close(
            number(camera, "shift_x", CAMERA, "effective_camera")?,
            0.0,
            1e-6,
        )
        || !close(
            number(camera, "shift_y", CAMERA, "effective_camera")?,
            0.0,
            1e-6,
        )
        || !close(
            number(camera, "margin_factor", CAMERA, "effective_camera")?,
            1.35,
            1e-6,
        )
        || text(camera, "locked_sha256", CAMERA, "effective_camera")? != locked_sha
    {
        return Err(err(
            CAMERA,
            "render output effective camera does not match the fixed isometric rig",
        ));
    }
    let cam_target = numbers3(
        field(camera, "target_m", CAMERA, "effective_camera")?,
        CAMERA,
        "effective_camera.target_m",
    )?;
    let cam_location = numbers3(
        field(camera, "location_m", CAMERA, "effective_camera")?,
        CAMERA,
        "effective_camera.location_m",
    )?;
    let rotation = numbers3(
        field(camera, "rotation_euler", CAMERA, "effective_camera")?,
        CAMERA,
        "effective_camera.rotation_euler",
    )?;
    let distance = number(camera, "distance_m", CAMERA, "effective_camera")?;
    let frame_width = number(camera, "frame_width_m", CAMERA, "effective_camera")?;
    let pixels_per_meter = number(camera, "pixels_per_meter", CAMERA, "effective_camera")?;
    let clip_start = number(camera, "clip_start_m", CAMERA, "effective_camera")?;
    let clip_end = number(camera, "clip_end_m", CAMERA, "effective_camera")?;
    if distance <= 0.0
        || frame_width <= 0.0
        || pixels_per_meter <= 0.0
        || clip_start <= 0.0
        || clip_end <= clip_start
        || (0..3).any(|axis| {
            !close(
                cam_location[axis],
                cam_target[axis] + view_direction[axis] * distance,
                1e-5,
            )
        })
        || !close(frame_width, 2.0 * distance * 18.0 / 50.0, 1e-5)
        || !close(
            pixels_per_meter,
            RENDER_RESOLUTION as f64 / frame_width,
            1e-5,
        )
        || !close(clip_start, 0.001_f64.max(0.001 * distance), 1e-5)
        || !close(clip_end, 100.0 * distance + 1000.0, 1e-5)
    {
        return Err(err(
            CAMERA,
            "render output effective camera framing, clipping or scale is inconsistent",
        ));
    }
    let matrix = array(camera, "matrix_world", CAMERA, "effective_camera")?;
    if matrix.len() != 16
        || matrix
            .iter()
            .any(|value| value.as_f64().is_none_or(|value| !value.is_finite()))
    {
        return Err(err(
            CAMERA,
            "effective camera matrix_world must be 16 finite numbers",
        ));
    }
    let mut matrix_values = [0.0f64; 16];
    for (index, value) in matrix.iter().enumerate() {
        matrix_values[index] = value.as_f64().unwrap_or(f64::NAN);
    }
    validate_fixed_camera_pose(
        &matrix_values,
        &cam_location,
        &rotation,
        CAMERA,
        "effective_camera",
    )?;

    let target = child(out, "target", TARGET, "render output")?;
    exact_keys(
        target,
        &[
            "id",
            "name",
            "type",
            "selection",
            "opaque",
            "opacity_policy",
            "bounds_m",
            "dimensions_m",
            "center_m",
            "radius_m",
            "vertices",
            "triangles",
            "material_slots",
            "material_slots_restored",
            "used_materials",
        ],
        TARGET,
        "render output.target",
    )?;
    let target_id = text(target, "id", TARGET, "render output.target")?;
    if !target_parts.iter().any(|part| part == target_id)
        || text(target, "name", TARGET, "render output.target")?
            .trim()
            .is_empty()
        || text(target, "type", TARGET, "render output.target")? != "MESH"
        || text(target, "selection", TARGET, "render output.target")? != "single_visible_mesh"
        || text(target, "opacity_policy", TARGET, "render output.target")? != "opaque_only"
        || uint(target, "triangles", TARGET, "render output.target")? == 0
        || uint(target, "vertices", TARGET, "render output.target")? == 0
    {
        return Err(err(
            TARGET,
            "render output target is not a unique planned opaque MESH",
        ));
    }
    boolean(target, "opaque", true, TARGET, "render output.target")?;
    let t_bounds = child(target, "bounds_m", TARGET, "render output.target")?;
    let t_min = numbers3(
        field(t_bounds, "min", TARGET, "target.bounds_m")?,
        TARGET,
        "target.bounds_m.min",
    )?;
    let t_max = numbers3(
        field(t_bounds, "max", TARGET, "target.bounds_m")?,
        TARGET,
        "target.bounds_m.max",
    )?;
    let t_dims = numbers3(
        field(target, "dimensions_m", TARGET, "target")?,
        TARGET,
        "target.dimensions_m",
    )?;
    let t_center = numbers3(
        field(target, "center_m", TARGET, "target")?,
        TARGET,
        "target.center_m",
    )?;
    let t_radius = number(target, "radius_m", TARGET, "target")?;
    let mut expected_radius_sq = 0.0;
    for axis in 0..3 {
        if t_min[axis] > t_max[axis]
            || !close(t_dims[axis], t_max[axis] - t_min[axis], 1e-5)
            || !close(t_center[axis], (t_min[axis] + t_max[axis]) * 0.5, 1e-5)
            || !close(cam_target[axis], t_center[axis], 1e-5)
        {
            return Err(err(
                TARGET,
                "render output target bounds or camera target is inconsistent",
            ));
        }
        expected_radius_sq += t_dims[axis] * t_dims[axis];
    }
    if !close(t_radius, 0.5 * expected_radius_sq.sqrt(), 1e-5) {
        return Err(err(TARGET, "render output target radius is inconsistent"));
    }
    let slots = child(target, "material_slots", TARGET, "target")?;
    let slots_restored = child(target, "material_slots_restored", TARGET, "target")?;
    if slots != slots_restored {
        return Err(err(
            TARGET,
            "render output target material slots were not restored",
        ));
    }
    validate_normalized_target_materials(target, TARGET)?;

    let checks = child(out, "checks", CHECKS, "render output")?;
    exact_keys(
        checks,
        &[
            "studio",
            "target_visibility",
            "material",
            "isolation",
            "locked",
            "culling",
            "opacity",
        ],
        CHECKS,
        "render output.checks",
    )?;
    all_true_checks(
        field(checks, "studio", CHECKS, "render output.checks")?,
        &STUDIO_CHECKS,
        CHECKS,
        "render output.checks.studio",
    )?;
    all_true_checks(
        field(checks, "target_visibility", CHECKS, "render output.checks")?,
        &VISIBILITY_CHECKS,
        CHECKS,
        "render output.checks.target_visibility",
    )?;
    let material_checks = child(checks, "material", CHECKS, "render output.checks")?;
    all_true_checks(
        &Value::Object(material_checks.clone()),
        &[
            "params_identical_except_material",
            "same_material_control_identical",
            "same_material_control_sha256_equal",
            "material_a_vs_b_differs",
            "inside_target_mask_half_met",
            "inside_target_mask_significant_met",
            "material_change_localized_to_target",
            "non_empty_primary",
            "non_empty_target_mask",
            "non_empty_target_only_mask",
            "non_empty_material_a",
            "non_empty_material_b",
            "non_empty_material_control",
        ],
        CHECKS,
        "render output.checks.material",
    )?;
    let isolation_checks = child(checks, "isolation", CHECKS, "render output.checks")?;
    all_true_checks(
        &Value::Object(isolation_checks.clone()),
        &[
            "fresh_isolated_runtime",
            "fresh_session",
            "session_closed",
            "source_glb_read_only",
            "source_glb_unchanged",
            "scene_restored",
            "inspection_unchanged",
            "scene_fingerprint_unchanged",
            "outputs_fresh",
            "cleanup_target_materials_restored",
            "cleanup_source_lights_restored",
            "cleanup_scene_camera_world_restored",
            "cleanup_render_settings_restored",
            "cleanup_backface_culling_restored",
            "cleanup_helpers_removed",
            "cleanup_object_count_preserved",
        ],
        CHECKS,
        "render output.checks.isolation",
    )?;
    let locked_checks = child(checks, "locked", CHECKS, "render output.checks")?;
    all_true_checks(
        &Value::Object(locked_checks.clone()),
        &[
            "identical_across_variants",
            "mask_camera_render_and_color_equal",
            "target_only_mask_and_no_target_locks_verified",
            "view_is_isometric",
            "resolution_fixed_1024",
            "samples_fixed_16",
            "seed_fixed_20261219",
            "target_unique_visible_mesh",
        ],
        CHECKS,
        "render output.checks.locked",
    )?;
    let culling_checks = child(checks, "culling", CHECKS, "render output.checks")?;
    all_true_checks(
        &Value::Object(culling_checks.clone()),
        &[
            "raw_glb_contract_verified",
            "backface_culling_faithful",
            "importer_slot_mapping_verified",
            "primary_a_b_control_and_masks_consistent",
        ],
        CHECKS,
        "render output.checks.culling",
    )?;
    let opacity_checks = child(checks, "opacity", CHECKS, "render output.checks")?;
    all_true_checks(
        &Value::Object(opacity_checks.clone()),
        &[
            "policy_opaque_only",
            "target_opaque",
            "scene_visible_opaque",
        ],
        CHECKS,
        "render output.checks.opacity",
    )?;

    let vis = child(out, "visibility", VISIBILITY, "render output")?;
    exact_keys(
        vis,
        &[
            "visible",
            "decoded",
            "mask_pixels",
            "visible_pixels",
            "target_only_pixels",
            "visible_ratio",
            "occlusion_ratio",
            "minimum_visible_ratio",
            "coverage_ratio",
            "target_only_coverage_ratio",
            "bbox_px",
            "target_only_bbox_px",
            "margins_px",
            "target_only_margins_px",
            "centroid_px",
            "target_only_centroid_px",
            "clipped",
            "centered",
            "target_only_clipped",
            "target_only_centered",
            "contribution",
            "primary_region",
        ],
        VISIBILITY,
        "render output.visibility",
    )?;
    boolean(vis, "visible", true, VISIBILITY, "visibility")?;
    boolean(vis, "decoded", true, VISIBILITY, "visibility")?;
    let mask_pixels = uint(vis, "mask_pixels", VISIBILITY, "visibility")?;
    let target_only_pixels = uint(vis, "target_only_pixels", VISIBILITY, "visibility")?;
    if mask_pixels == 0
        || target_only_pixels == 0
        || uint(vis, "visible_pixels", VISIBILITY, "visibility")? != mask_pixels
    {
        return Err(err(
            VISIBILITY,
            "visibility mask counts must be positive and consistent",
        ));
    }
    let visible_ratio = number(vis, "visible_ratio", VISIBILITY, "visibility")?;
    let occlusion_ratio = number(vis, "occlusion_ratio", VISIBILITY, "visibility")?;
    let total_pixels = (RENDER_RESOLUTION * RENDER_RESOLUTION) as f64;
    if !close(
        visible_ratio,
        mask_pixels as f64 / target_only_pixels as f64,
        1e-9,
    ) || !close(occlusion_ratio, 1.0 - visible_ratio, 1e-9)
        || visible_ratio < 0.5
        || !close(
            number(vis, "minimum_visible_ratio", VISIBILITY, "visibility")?,
            0.5,
            1e-12,
        )
        || !close(
            number(vis, "coverage_ratio", VISIBILITY, "visibility")?,
            mask_pixels as f64 / total_pixels,
            1e-9,
        )
        || !close(
            number(vis, "target_only_coverage_ratio", VISIBILITY, "visibility")?,
            target_only_pixels as f64 / total_pixels,
            1e-9,
        )
    {
        return Err(err(
            VISIBILITY,
            "visibility ratios or coverage are inconsistent",
        ));
    }
    validate_bbox(
        field(vis, "bbox_px", VISIBILITY, "visibility")?,
        VISIBILITY,
        "visibility.bbox_px",
    )?;
    validate_bbox(
        field(vis, "target_only_bbox_px", VISIBILITY, "visibility")?,
        VISIBILITY,
        "visibility.target_only_bbox_px",
    )?;
    for key in ["margins_px", "target_only_margins_px"] {
        let margins = child(vis, key, VISIBILITY, "visibility")?;
        for side in ["left", "top", "right", "bottom"] {
            if uint(margins, side, VISIBILITY, "visibility.margins_px")? < 1 {
                return Err(err(
                    VISIBILITY,
                    "visibility mask margins must be at least one pixel",
                ));
            }
        }
    }
    for key in ["centroid_px", "target_only_centroid_px"] {
        let centroid = numbers2(field(vis, key, VISIBILITY, "visibility")?, VISIBILITY, key)?;
        if centroid[0] < 0.0
            || centroid[0] > RENDER_RESOLUTION as f64
            || centroid[1] < 0.0
            || centroid[1] > RENDER_RESOLUTION as f64
        {
            return Err(err(VISIBILITY, "visibility centroid is outside the image"));
        }
    }
    for key in ["clipped", "target_only_clipped"] {
        boolean(vis, key, false, VISIBILITY, "visibility")?;
    }
    for key in ["centered", "target_only_centered"] {
        boolean(vis, key, true, VISIBILITY, "visibility")?;
    }
    let contribution = child(vis, "contribution", VISIBILITY, "visibility")?;
    let contribution_minimum = uint(
        contribution,
        "minimum_significant_pixels",
        VISIBILITY,
        "visibility.contribution",
    )?;
    let significant = uint(
        contribution,
        "significant_pixels",
        VISIBILITY,
        "visibility.contribution",
    )?;
    let changed = uint(
        contribution,
        "changed_pixels",
        VISIBILITY,
        "visibility.contribution",
    )?;
    if uint(
        contribution,
        "mask_pixels",
        VISIBILITY,
        "visibility.contribution",
    )? != mask_pixels
        || contribution_minimum != (mask_pixels / 4).max(64)
        || significant < contribution_minimum
        || significant.saturating_mul(2) < mask_pixels
        || changed < significant
        || changed > mask_pixels
        || !close(
            number(
                contribution,
                "significant_fraction",
                VISIBILITY,
                "visibility.contribution",
            )?,
            significant as f64 / mask_pixels as f64,
            1e-9,
        )
    {
        return Err(err(
            VISIBILITY,
            "target contribution evidence fails the fixed thresholds",
        ));
    }
    let contrib_thresholds = child(
        contribution,
        "thresholds",
        VISIBILITY,
        "visibility.contribution",
    )?;
    if uint(
        contrib_thresholds,
        "foreground_channel_delta",
        VISIBILITY,
        "visibility.contribution.thresholds",
    )? != 8
        || !close(
            number(
                contrib_thresholds,
                "significant_fraction",
                VISIBILITY,
                "visibility.contribution.thresholds",
            )?,
            0.5,
            1e-12,
        )
    {
        return Err(err(
            VISIBILITY,
            "target contribution thresholds are invalid",
        ));
    }
    let region = child(vis, "primary_region", VISIBILITY, "visibility")?;
    if uint(region, "pixels", VISIBILITY, "visibility.primary_region")? != mask_pixels
        || number(
            region,
            "differs_from_background_fraction",
            VISIBILITY,
            "visibility.primary_region",
        )?
        .is_nan()
        || uint(
            region,
            "distinct_colors",
            VISIBILITY,
            "visibility.primary_region",
        )? == 0
    {
        return Err(err(
            VISIBILITY,
            "primary region visibility evidence is invalid",
        ));
    }
    numbers3(
        field(region, "mean_rgb", VISIBILITY, "visibility.primary_region")?,
        VISIBILITY,
        "visibility.primary_region.mean_rgb",
    )?;

    let material = child(out, "material_comparison", MATERIAL, "render output")?;
    exact_keys(
        material,
        &[
            "material_a_sha256",
            "material_b_sha256",
            "material_control_sha256",
            "controlled_material_sha256",
            "same_material_control_changed_pixels",
            "material_a_vs_b_inside_changed",
            "material_a_vs_b_inside_significant",
            "material_a_vs_b_mean_channel_delta",
            "material_a_vs_b_region_color_distance",
            "material_a_vs_b_region_mean_rgb",
            "material_a_vs_b_outside_dilated_changed",
            "material_a_vs_b_changed_pixels",
            "material_a_vs_b_thresholds",
            "single_visible_mesh",
            "localized_to_target",
        ],
        MATERIAL,
        "render output.material_comparison",
    )?;
    let file_sha = |role: &str| -> Result<String, (&'static str, String)> {
        let index = PNG_FILES
            .iter()
            .position(|(candidate, _)| *candidate == role)
            .ok_or_else(|| err(FILES, "unknown render role"))?;
        let file = object(&files[index], FILES, "render output.files[]")?;
        require_hash(file, "sha256", FILES, "render output.files[]")
    };
    let material_a_sha = require_hash(
        material,
        "material_a_sha256",
        MATERIAL,
        "material_comparison",
    )?;
    let material_b_sha = require_hash(
        material,
        "material_b_sha256",
        MATERIAL,
        "material_comparison",
    )?;
    let material_control_sha = require_hash(
        material,
        "material_control_sha256",
        MATERIAL,
        "material_comparison",
    )?;
    if material_a_sha != file_sha("material_a")?
        || material_b_sha != file_sha("material_b")?
        || material_control_sha != file_sha("material_control")?
        || material_a_sha == material_b_sha
        || material_a_sha != material_control_sha
    {
        return Err(err(
            MATERIAL,
            "material comparison digests do not match the rendered A/B/control PNGs",
        ));
    }
    let controlled = child(
        material,
        "controlled_material_sha256",
        MATERIAL,
        "material_comparison",
    )?;
    let controlled_a = require_hash(controlled, "a", MATERIAL, "controlled_material_sha256")?;
    let controlled_b = require_hash(controlled, "b", MATERIAL, "controlled_material_sha256")?;
    if controlled_a == controlled_b {
        return Err(err(MATERIAL, "controlled material digests must differ"));
    }
    if uint(
        material,
        "same_material_control_changed_pixels",
        MATERIAL,
        "material_comparison",
    )? != 0
        || uint(
            material,
            "material_a_vs_b_outside_dilated_changed",
            MATERIAL,
            "material_comparison",
        )? != 0
    {
        return Err(err(
            MATERIAL,
            "same-material control or localized material change check failed",
        ));
    }
    let inside_changed = uint(
        material,
        "material_a_vs_b_inside_changed",
        MATERIAL,
        "material_comparison",
    )?;
    let inside_significant = uint(
        material,
        "material_a_vs_b_inside_significant",
        MATERIAL,
        "material_comparison",
    )?;
    let minimum_changed = (mask_pixels / 4).max(64);
    let mean_delta = number(
        material,
        "material_a_vs_b_mean_channel_delta",
        MATERIAL,
        "material_comparison",
    )?;
    let color_distance = number(
        material,
        "material_a_vs_b_region_color_distance",
        MATERIAL,
        "material_comparison",
    )?;
    let rgb = child(
        material,
        "material_a_vs_b_region_mean_rgb",
        MATERIAL,
        "material_comparison",
    )?;
    let rgb_a = numbers3(
        field(rgb, "a", MATERIAL, "region_mean_rgb")?,
        MATERIAL,
        "region_mean_rgb.a",
    )?;
    let rgb_b = numbers3(
        field(rgb, "b", MATERIAL, "region_mean_rgb")?,
        MATERIAL,
        "region_mean_rgb.b",
    )?;
    let expected_distance = ((rgb_a[0] - rgb_b[0]).powi(2)
        + (rgb_a[1] - rgb_b[1]).powi(2)
        + (rgb_a[2] - rgb_b[2]).powi(2))
    .sqrt();
    let thresholds = child(
        material,
        "material_a_vs_b_thresholds",
        MATERIAL,
        "material_comparison",
    )?;
    if !valid_mask_changes(mask_pixels, inside_changed, inside_significant)
        || mean_delta < 2.0
        || color_distance < 20.0
        || !close(color_distance, expected_distance, 1e-5)
        || uint(
            material,
            "material_a_vs_b_changed_pixels",
            MATERIAL,
            "material_comparison",
        )? < inside_changed
        || !close(
            number(
                thresholds,
                "inside_target_mask_changed_fraction",
                MATERIAL,
                "thresholds",
            )?,
            0.5,
            1e-12,
        )
        || uint(
            thresholds,
            "inside_target_mask_significant_pixels",
            MATERIAL,
            "thresholds",
        )? != minimum_changed
        || uint(
            thresholds,
            "global_significant_pixels",
            MATERIAL,
            "thresholds",
        )? != minimum_changed
        || !close(
            number(thresholds, "mean_channel_delta", MATERIAL, "thresholds")?,
            2.0,
            1e-12,
        )
        || !close(
            number(thresholds, "region_color_distance", MATERIAL, "thresholds")?,
            20.0,
            1e-12,
        )
    {
        return Err(err(
            MATERIAL,
            "material comparison evidence does not meet the fixed thresholds",
        ));
    }
    boolean(
        material,
        "single_visible_mesh",
        true,
        MATERIAL,
        "material_comparison",
    )?;
    boolean(
        material,
        "localized_to_target",
        true,
        MATERIAL,
        "material_comparison",
    )?;
    Ok(())
}

pub(super) fn render_transform(output: &Value) -> Value {
    json!({
        "kind": "render_from_reopened_glb",
        "runtime_version": output["render"]["runtime_version"],
        "studio_evidence_sha256": output["sha256"],
        "input_glb_sha256": output["input_glb"]["sha256"],
        "files": output["files"],
        "render": output["render"],
        "effective_camera": output["effective_camera"],
        "target": output["target"],
        "checks": output["checks"],
        "visibility": output["visibility"],
        "material_comparison": output["material_comparison"],
    })
}

pub(super) fn validate_render_transform(
    transform: &Map<String, Value>,
    render_output: &Value,
) -> Result<(), (&'static str, String)> {
    let expected = render_transform(render_output);
    if Value::Object(transform.clone()) != expected {
        return Err((
            "wrong_transform",
            "render measurement transform differs from the bound render files, camera, checks or image evidence".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_and_significant_mask_pixels_have_independent_thresholds() {
        assert!(valid_mask_changes(187_096, 187_096, 187_078));
        assert!(valid_mask_changes(401, 201, 100));
        assert!(!valid_mask_changes(401, 200, 100));
        assert!(!valid_mask_changes(401, 201, 99));
        assert!(!valid_mask_changes(401, 201, 202));
        assert!(!valid_mask_changes(401, 402, 101));
    }

    fn real_camera() -> ([f64; 16], [f64; 3], [f64; 3]) {
        let location = [
            0.126_592_235_334_053_17,
            -0.096_592_236_004_605_44,
            0.156_592_234_663_500_92,
        ];
        let matrix = [
            0.707_106_769_084_930_4,
            -0.408_248_275_518_417_36,
            0.577_350_318_431_854_2,
            0.126_592_233_777_046_2,
            0.707_106_769_084_930_4,
            0.408_248_245_716_094_97,
            -0.577_350_258_827_209_5,
            -0.096_592_232_584_953_31,
            0.0,
            0.816_496_610_641_479_5,
            0.577_350_258_827_209_5,
            0.156_592_234_969_139_1,
            0.0,
            0.0,
            0.0,
            1.0,
        ];
        let rotation = [0.955_316_662_788_391_1, 0.0, 0.785_398_185_253_143_3];
        (matrix, location, rotation)
    }

    #[test]
    fn fixed_camera_pose_requires_basis_direction_roll_and_homogeneous_row() {
        let (matrix, location, rotation) = real_camera();
        assert!(validate_fixed_camera_pose(
            &matrix,
            &location,
            &rotation,
            "invalid_render_camera",
            "camera"
        )
        .is_ok());

        let mut zeroed = matrix;
        for index in [0usize, 1, 2, 4, 5, 6, 8, 9, 10] {
            zeroed[index] = 0.0;
        }
        let error = validate_fixed_camera_pose(
            &zeroed,
            &location,
            &rotation,
            "invalid_render_camera",
            "camera",
        )
        .expect_err("a singular zeroed rotation must be rejected");
        assert_eq!(error.0, "invalid_render_camera");
        assert!(error.1.contains("basis or roll"), "{}", error.1);

        let (right, up, view) = fixed_camera_axes();
        let angle = 0.35_f64;
        let (sin, cos) = angle.sin_cos();
        let rolled_right = [
            cos * right[0] + sin * up[0],
            cos * right[1] + sin * up[1],
            cos * right[2] + sin * up[2],
        ];
        let rolled_up = [
            -sin * right[0] + cos * up[0],
            -sin * right[1] + cos * up[1],
            -sin * right[2] + cos * up[2],
        ];
        let mut wrong_roll = matrix;
        for row in 0..3 {
            wrong_roll[row * 4] = rolled_right[row];
            wrong_roll[row * 4 + 1] = rolled_up[row];
            wrong_roll[row * 4 + 2] = view[row];
        }
        let error = validate_fixed_camera_pose(
            &wrong_roll,
            &location,
            &rotation,
            "invalid_render_camera",
            "camera",
        )
        .expect_err("an orthonormal but wrongly rolled camera basis must be rejected");
        assert_eq!(error.0, "invalid_render_camera");
        assert!(error.1.contains("basis or roll"), "{}", error.1);

        let mut wrong_row = matrix;
        wrong_row[12] = 0.5;
        let error = validate_fixed_camera_pose(
            &wrong_row,
            &location,
            &rotation,
            "invalid_render_camera",
            "camera",
        )
        .expect_err("a non-canonical homogeneous row must be rejected");
        assert!(error.1.contains("homogeneous row"), "{}", error.1);

        let mut wrong_rotation = rotation;
        wrong_rotation[0] += 0.1;
        let error = validate_fixed_camera_pose(
            &matrix,
            &location,
            &wrong_rotation,
            "invalid_render_camera",
            "camera",
        )
        .expect_err("a rotation_euler that disagrees with the fixed pose must be rejected");
        assert!(error.1.contains("rotation_euler"), "{}", error.1);
    }

    fn used_entry(slot: u64, raw: Option<u64>, name: Option<&str>, double_sided: bool) -> Value {
        json!({
            "material_index": slot,
            "raw_material_index": raw,
            "raw_material_name": name,
            "name": name,
            "double_sided": double_sided,
            "default_surface": raw.is_none(),
            "opaque": true
        })
    }

    fn material_target() -> Value {
        json!({
            "material_slots": {
                "data_materials": ["ShellPaint"],
                "data_name": "ShellMesh",
                "slot_count": 1,
                "slots": [{"index": 0, "link": "DATA", "material": "ShellPaint"}]
            },
            "material_slots_restored": {
                "data_materials": ["ShellPaint"],
                "data_name": "ShellMesh",
                "slot_count": 1,
                "slots": [{"index": 0, "link": "DATA", "material": "ShellPaint"}]
            },
            "used_materials": [used_entry(0, Some(0), Some("ShellPaint"), true)]
        })
    }

    fn material_opacity(target: &Value) -> Value {
        let mut visible = used_entry(0, Some(0), Some("ShellPaint"), true);
        visible["object"] = json!("Shell");
        visible["object_id"] = json!("shell");
        json!({
            "policy": "opaque_only",
            "target_used_materials": target["used_materials"].clone(),
            "visible_materials": [visible]
        })
    }

    fn material_node() -> GlbNode {
        GlbNode {
            name: "Shell".into(),
            id: Some(Value::String("shell".into())),
            label: Some("Shell".into()),
            parent: Some("asset-root".into()),
            has_mesh: true,
            mesh: Some(0),
            triangles: 12,
            material_references: vec![GlbMaterialReference {
                primitive: 0,
                material_index: Some(0),
                material_name: Some("ShellPaint".into()),
                double_sided: true,
                triangles: 12,
            }],
        }
    }

    #[test]
    fn target_material_binding_matches_actual_glb_primitive_references() {
        let target = material_target();
        let opacity = material_opacity(&target);
        let node = material_node();
        let target_map = target.as_object().unwrap();
        let opacity_map = opacity.as_object().unwrap();
        assert!(validate_target_materials_against_glb(
            target_map,
            opacity_map,
            &node,
            "shell",
            "invalid_render_target",
            "invalid_render_material"
        )
        .is_ok());

        // Synchronized raw_material_index=99 across target and both opacity lists.
        let mut bad_index_target = target.clone();
        bad_index_target["used_materials"][0]["raw_material_index"] = json!(99);
        let mut bad_index_opacity = opacity.clone();
        bad_index_opacity["target_used_materials"][0]["raw_material_index"] = json!(99);
        bad_index_opacity["visible_materials"][0]["raw_material_index"] = json!(99);
        let error = validate_target_materials_against_glb(
            bad_index_target.as_object().unwrap(),
            bad_index_opacity.as_object().unwrap(),
            &node,
            "shell",
            "invalid_render_target",
            "invalid_render_material",
        )
        .expect_err("synchronized nonexistent material index must be rejected");
        assert!(
            error.1.contains("raw_material_index"),
            "unexpected error: {error:?}"
        );

        // A slot that exists only in self-reported records is not referenced by the GLB primitive.
        let mut unused_slot_target = target.clone();
        unused_slot_target["material_slots"] = json!({
            "data_materials": ["ShellPaint", "GhostPaint"],
            "data_name": "ShellMesh",
            "slot_count": 2,
            "slots": [
                {"index": 0, "link": "DATA", "material": "ShellPaint"},
                {"index": 1, "link": "DATA", "material": "GhostPaint"}
            ]
        });
        unused_slot_target["material_slots_restored"] =
            unused_slot_target["material_slots"].clone();
        unused_slot_target["used_materials"]
            .as_array_mut()
            .unwrap()
            .push(used_entry(1, Some(1), Some("GhostPaint"), true));
        let mut unused_slot_opacity = opacity.clone();
        unused_slot_opacity["target_used_materials"] = unused_slot_target["used_materials"].clone();
        let mut ghost_visible = used_entry(1, Some(1), Some("GhostPaint"), true);
        ghost_visible["object"] = json!("Shell");
        ghost_visible["object_id"] = json!("shell");
        unused_slot_opacity["visible_materials"]
            .as_array_mut()
            .unwrap()
            .push(ghost_visible);
        let error = validate_target_materials_against_glb(
            unused_slot_target.as_object().unwrap(),
            unused_slot_opacity.as_object().unwrap(),
            &node,
            "shell",
            "invalid_render_target",
            "invalid_render_material",
        )
        .expect_err("an unreferenced extra material slot must be rejected");
        assert!(
            error.1.contains("actual final GLB target primitive"),
            "unexpected error: {error:?}"
        );

        // Each of the three records can be synchronized to a wrong raw material name.
        let mut bad_name_target = target.clone();
        bad_name_target["used_materials"][0]["raw_material_name"] = json!("FakePaint");
        let mut bad_name_opacity = opacity.clone();
        bad_name_opacity["target_used_materials"][0]["raw_material_name"] = json!("FakePaint");
        bad_name_opacity["visible_materials"][0]["raw_material_name"] = json!("FakePaint");
        assert!(validate_target_materials_against_glb(
            bad_name_target.as_object().unwrap(),
            bad_name_opacity.as_object().unwrap(),
            &node,
            "shell",
            "invalid_render_target",
            "invalid_render_material",
        )
        .is_err());
    }
}
