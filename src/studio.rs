//! Phase 3 controlled product close-up capture and evidence for a final GLB.
//!
//! Public wiring contract (CLI and delivery commands are wired by the shared
//! CLI owner; this module does not edit `main.rs`):
//!
//! ```ignore
//! mod studio;
//!
//! let report = studio::render_product(
//!     &config,
//!     &studio::StudioRequest {
//!         glb: staging.join("web").join("asset.glb"),
//!         out_root: staging.clone(),
//!         target: None,
//!         resolution: None,
//!         samples: None,
//!         seed: None,
//!     },
//! )?;
//! ```
//!
//! `render_product` starts a fresh private Baku runtime/session, reimports the
//! final GLB with `scripts/glb.js`, runs `scripts/studio.js` on that disposable
//! copy, decodes and checks the rendered PNGs, verifies the reopened scene is
//! unchanged, and publishes fresh files under `<out_root>/renders/` only after
//! every check passes. The source GLB is read-only and its SHA-256 is verified
//! before and after the capture.

use crate::images;
use crate::runtime::adapter::BaAdapter;
use crate::runtime::commands;
use crate::runtime::protocol::{
    BkError, EXIT_ERROR, EXIT_NOT_FOUND, EXIT_STATE, EXPECTED_BA_VERSION,
};
use crate::runtime::{io_error, resolve_existing_path, resolve_output_path, Config};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

mod render;
#[allow(unused_imports)]
pub use render::{
    render_studio, run_studio, StudioArgs, StudioLighting, StudioMode, StudioRenderRequest,
    StudioView, STUDIO_RENDER_SCHEMA,
};

pub const STUDIO_SCHEMA: &str = "bk.studio/1";
const STUDIO_CAPTURE_SCHEMA: &str = "bk.studio.capture/1";
const STUDIO_LOCKED_SCHEMA: &str = "bk.studio.locked/1";
const SESSION: &str = "studio";

pub const DEFAULT_RESOLUTION: u32 = 1024;
pub const DEFAULT_SAMPLES: u32 = 16;
pub const DEFAULT_SEED: u64 = 20261219;
const MIN_RESOLUTION: u32 = 16;
const MAX_RESOLUTION: u32 = 8192;
const MAX_SAMPLES: u32 = 65535;
const MAX_SEED: u64 = 2147483647;

const FOREGROUND_THRESHOLD: i32 = 8;
const MASK_LUMA_THRESHOLD: f64 = 0.5;
const DILATE_RADIUS: i32 = 3;
const MIN_VISIBLE_TARGET_FRACTION: f64 = 0.5;
const LUMINANCE_VARIANCE_DIAGNOSTIC: f64 = 0.005;

const OUTPUT_FILES: [(&str, &str); 8] = [
    ("primary", "product-closeup.png"),
    ("mask", "product-closeup-mask.png"),
    ("target_only_mask", "product-closeup-target-only-mask.png"),
    ("no_target", "product-closeup-no-target.png"),
    ("material_a", "material-a.png"),
    ("material_b", "material-b.png"),
    ("material_control", "material-control.png"),
    ("evidence", "product-closeup.json"),
];

/// Inputs for one controlled studio capture of a final GLB.
#[derive(Debug, Clone)]
pub struct StudioRequest {
    /// Final GLB to reopen in a fresh session (read-only).
    pub glb: PathBuf,
    /// Staging/output root; artifacts are written under `<out_root>/renders/`.
    pub out_root: PathBuf,
    /// Optional target MESH `bk_id`; required unless the reopened scene has
    /// exactly one visible MESH part.
    pub target: Option<String>,
    /// Square output resolution, default 1024, range 16..=8192.
    pub resolution: Option<u32>,
    /// Cycles CPU samples, default 16, range 1..=65535.
    pub samples: Option<u32>,
    /// Cycles fixed seed, default 20261219, range 0..=2147483647.
    pub seed: Option<u64>,
}

impl StudioRequest {
    pub fn new(glb: impl Into<PathBuf>, out_root: impl Into<PathBuf>) -> Self {
        Self {
            glb: glb.into(),
            out_root: out_root.into(),
            target: None,
            resolution: None,
            samples: None,
            seed: None,
        }
    }
}

fn verification_error(code: &str, message: impl Into<String>) -> BkError {
    BkError::new(code, message, EXIT_ERROR)
}

fn protocol_error(message: impl Into<String>) -> BkError {
    BkError::new("STUDIO_PROTOCOL_ERROR", message, EXIT_ERROR)
}

/// Report-local path: relative to the staging/output root when the input lives
/// inside it, otherwise a basename. Never embeds the staging root's absolute
/// path so renaming staging as a whole keeps every reported path valid.
fn report_path(path: &Path, out_root: &Path) -> (String, &'static str) {
    if let Ok(relative) = path.strip_prefix(out_root) {
        if !relative.as_os_str().is_empty() {
            return (
                relative.to_string_lossy().replace('\\', "/"),
                "relative_to_out_root",
            );
        }
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    (name, "basename")
}

fn parse_glb_json(bytes: &[u8]) -> Result<Value, BkError> {
    if bytes.len() < 20 {
        return Err(verification_error(
            "INVALID_GLB",
            "GLB input is shorter than its header and first chunk",
        ));
    }
    let magic = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let total = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    if magic != 0x4654_6c67 || version != 2 || total != bytes.len() {
        return Err(verification_error(
            "INVALID_GLB",
            "GLB header magic, version or declared length is invalid",
        ));
    }
    let json_len = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
    let json_type = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let json_end = 20usize.checked_add(json_len).ok_or_else(|| {
        verification_error(
            "INVALID_GLB",
            "GLB JSON chunk length overflows address space",
        )
    })?;
    if json_type != 0x4e4f_534a || json_end > bytes.len() {
        return Err(verification_error(
            "INVALID_GLB",
            "GLB first chunk is not a complete JSON chunk",
        ));
    }
    let mut json = &bytes[20..json_end];
    while json.last() == Some(&0) {
        json = &json[..json.len() - 1];
    }
    serde_json::from_slice(json).map_err(|err| {
        verification_error(
            "INVALID_GLB",
            format!("Could not parse GLB JSON chunk: {err}"),
        )
    })
}

fn validate_glb_dependencies(doc: &Value, glb: &Path) -> Result<(), BkError> {
    for key in ["buffers", "images"] {
        let Some(value) = doc.get(key) else {
            continue;
        };
        let Some(items) = value.as_array() else {
            return Err(verification_error(
                "INVALID_GLB",
                format!("GLB {key} must be an array"),
            ));
        };
        for (index, item) in items.iter().enumerate() {
            let Some(object) = item.as_object() else {
                return Err(verification_error(
                    "INVALID_GLB",
                    format!("GLB {key}[{index}] must be an object"),
                ));
            };
            if let Some(uri) = object.get("uri") {
                let Some(text) = uri.as_str() else {
                    return Err(verification_error(
                        "EXTERNAL_URI",
                        format!(
                            "GLB {key}[{index}] has a non-string uri; external dependencies are rejected"
                        ),
                    )
                    .details(json!({ "kind": key, "index": index })));
                };
                if !text.starts_with("data:") {
                    return Err(verification_error(
                        "EXTERNAL_URI",
                        format!(
                            "GLB {key}[{index}] references external URI {text:?}; external dependencies are rejected, embed resources as data URIs or GLB buffer views"
                        ),
                    )
                    .details(json!({
                        "kind": key,
                        "index": index,
                        "file": glb.display().to_string(),
                    })));
                }
            }
        }
    }
    Ok(())
}

fn glb_accessor_count(accessors: &[Value], index: u64, context: &str) -> Result<u64, BkError> {
    let index_usize = usize::try_from(index).map_err(|_| {
        verification_error(
            "INVALID_GLB",
            format!("GLB {context} references invalid accessor {index}"),
        )
    })?;
    let accessor = accessors.get(index_usize).ok_or_else(|| {
        verification_error(
            "INVALID_GLB",
            format!("GLB {context} references invalid accessor {index}"),
        )
    })?;
    if !accessor.is_object() {
        return Err(verification_error(
            "INVALID_GLB",
            format!("GLB accessor {index} is not an object"),
        ));
    }
    accessor
        .get("count")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            verification_error(
                "INVALID_GLB",
                format!("GLB accessor {index} has an invalid count"),
            )
        })
}

fn visit_active_node(
    nodes: &[Value],
    raw_index: u64,
    visited: &mut HashSet<usize>,
    active: &mut Vec<usize>,
) -> Result<(), BkError> {
    let index = usize::try_from(raw_index).map_err(|_| {
        verification_error(
            "INVALID_GLB",
            format!("GLB active scene references invalid node index {raw_index}"),
        )
    })?;
    let node = nodes.get(index).ok_or_else(|| {
        verification_error(
            "INVALID_GLB",
            format!("GLB active scene references invalid node index {raw_index}"),
        )
    })?;
    if !visited.insert(index) {
        return Err(verification_error(
            "UNSUPPORTED_GLB",
            format!(
                "GLB active scene reuses node {raw_index}; instancing or cycles are not supported"
            ),
        ));
    }
    if !node.is_object() {
        return Err(verification_error(
            "INVALID_GLB",
            format!("GLB node {raw_index} is not an object"),
        ));
    }
    if node.get("skin").is_some_and(|value| !value.is_null()) {
        return Err(verification_error(
            "UNSUPPORTED_GLB",
            format!(
                "GLB active node {raw_index} uses skinning; cannot preserve winding and culling fidelity"
            ),
        ));
    }
    if node
        .get("weights")
        .and_then(Value::as_array)
        .is_some_and(|weights| !weights.is_empty())
    {
        return Err(verification_error(
            "UNSUPPORTED_GLB",
            format!(
                "GLB active node {raw_index} uses morph weights; cannot preserve winding and culling fidelity"
            ),
        ));
    }
    if let Some(children) = node.get("children") {
        let Some(children) = children.as_array() else {
            return Err(verification_error(
                "INVALID_GLB",
                format!("GLB node {raw_index} children must be an array"),
            ));
        };
        for child in children {
            let child_index = child.as_u64().ok_or_else(|| {
                verification_error(
                    "INVALID_GLB",
                    format!("GLB node {raw_index} has an invalid child node index {child}"),
                )
            })?;
            visit_active_node(nodes, child_index, visited, active)?;
        }
    }
    active.push(index);
    Ok(())
}

struct RawPrimitive {
    primitive: usize,
    material_index: Option<u64>,
    double_sided: bool,
    triangles: u64,
}

struct RawSlot {
    material_index: Option<u64>,
    double_sided: bool,
    triangles: u64,
}

/// Parse the raw GLB JSON and validate active-scene ids, dependencies and
/// primitive/material references before the importer can sanitize anything.
/// Returns `(document, contract)` where the contract is compared with the
/// capture returned by `scripts/studio.js`.
fn validate_glb_source(bytes: &[u8], glb: &Path) -> Result<(Value, Value), BkError> {
    let document = parse_glb_json(bytes)?;
    validate_glb_dependencies(&document, glb)?;

    let scenes = document
        .get("scenes")
        .and_then(Value::as_array)
        .ok_or_else(|| verification_error("INVALID_GLB", "GLB has no scenes"))?;
    if scenes.is_empty() {
        return Err(verification_error("INVALID_GLB", "GLB has no scenes"));
    }
    let active_scene_index = match document.get("scene") {
        None | Some(Value::Null) => 0u64,
        Some(value) => value.as_u64().ok_or_else(|| {
            verification_error("INVALID_GLB", "GLB active scene index is invalid")
        })?,
    };
    if active_scene_index as usize >= scenes.len() {
        return Err(verification_error(
            "INVALID_GLB",
            "GLB active scene index is invalid",
        ));
    }
    let scene = scenes[active_scene_index as usize]
        .as_object()
        .ok_or_else(|| verification_error("INVALID_GLB", "GLB active scene is not an object"))?;
    let nodes = document
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| verification_error("INVALID_GLB", "GLB nodes are missing"))?;
    let roots = match scene.get("nodes") {
        None => Vec::new(),
        Some(value) => value
            .as_array()
            .ok_or_else(|| {
                verification_error("INVALID_GLB", "GLB active scene nodes must be an array")
            })?
            .clone(),
    };
    let mut visited = HashSet::new();
    let mut active_indices = Vec::new();
    for root in &roots {
        let root_index = root.as_u64().ok_or_else(|| {
            verification_error(
                "INVALID_GLB",
                format!("GLB active scene references invalid node index {root}"),
            )
        })?;
        visit_active_node(nodes, root_index, &mut visited, &mut active_indices)?;
    }
    active_indices.sort_unstable();

    if let Some(animations) = document.get("animations") {
        let animations = animations
            .as_array()
            .ok_or_else(|| verification_error("INVALID_GLB", "GLB animations must be an array"))?;
        for (animation_index, animation) in animations.iter().enumerate() {
            let Some(channels) = animation.get("channels").and_then(Value::as_array) else {
                continue;
            };
            for channel in channels {
                let Some(target_node) = channel
                    .get("target")
                    .and_then(|target| target.get("node"))
                    .and_then(Value::as_u64)
                else {
                    continue;
                };
                if usize::try_from(target_node)
                    .ok()
                    .is_some_and(|index| visited.contains(&index))
                {
                    return Err(verification_error(
                        "UNSUPPORTED_GLB",
                        format!(
                            "GLB animation {animation_index} targets active node {target_node}; static winding and transforms are required"
                        ),
                    ));
                }
            }
        }
    }

    let mesh_list = match document.get("meshes") {
        None => Vec::new(),
        Some(value) => value
            .as_array()
            .ok_or_else(|| verification_error("INVALID_GLB", "GLB meshes must be an array"))?
            .clone(),
    };
    let materials = match document.get("materials") {
        None => Vec::new(),
        Some(value) => value
            .as_array()
            .ok_or_else(|| verification_error("INVALID_GLB", "GLB materials must be an array"))?
            .clone(),
    };
    let accessors = match document.get("accessors") {
        None => Vec::new(),
        Some(value) => value
            .as_array()
            .ok_or_else(|| verification_error("INVALID_GLB", "GLB accessors must be an array"))?
            .clone(),
    };

    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut contract_nodes = Vec::new();
    for node_index in active_indices {
        let node = &nodes[node_index];
        let extras = node.get("extras").and_then(Value::as_object);
        let raw_id_value = extras.and_then(|extras| extras.get("bk_id"));
        let has_id = raw_id_value.is_some_and(|value| !value.is_null());
        let has_mesh = node.get("mesh").is_some_and(|value| !value.is_null());
        let raw_id = raw_id_value.and_then(Value::as_str);
        if has_mesh {
            if !has_id || raw_id.is_none_or(|id| id.trim().is_empty()) {
                return Err(verification_error(
                    "INVALID_BK_ID",
                    format!(
                        "GLB active mesh node {node_index} must have a non-empty string extras.bk_id; importer-generated ids are not accepted"
                    ),
                )
                .details(json!({ "node_index": node_index })));
            }
        } else if has_id && raw_id.is_none_or(|id| id.trim().is_empty()) {
            return Err(verification_error(
                "INVALID_BK_ID",
                format!("GLB active node {node_index} has an invalid extras.bk_id"),
            )
            .details(json!({ "node_index": node_index })));
        }
        let mut bk_id = None;
        if has_id {
            let id = raw_id.expect("validated non-empty bk_id");
            if !seen_ids.insert(id.to_string()) {
                return Err(verification_error(
                    "DUPLICATE_BK_ID",
                    format!(
                        "GLB active nodes repeat bk_id {id:?}; unique original bk_id is required before import"
                    ),
                )
                .details(json!({ "bk_id": id, "node_index": node_index })));
            }
            bk_id = Some(id.to_string());
        }
        if !has_mesh {
            continue;
        }
        let mesh_index = node.get("mesh").and_then(Value::as_u64).ok_or_else(|| {
            verification_error(
                "INVALID_GLB",
                format!("GLB active node {node_index} references an invalid mesh"),
            )
        })?;
        let mesh = mesh_list.get(mesh_index as usize).ok_or_else(|| {
            verification_error(
                "INVALID_GLB",
                format!("GLB active node {node_index} references invalid mesh {mesh_index}"),
            )
        })?;
        let mesh_object = mesh.as_object().ok_or_else(|| {
            verification_error(
                "INVALID_GLB",
                format!("GLB mesh {mesh_index} is not an object"),
            )
        })?;
        let primitives = mesh_object
            .get("primitives")
            .and_then(Value::as_array)
            .filter(|primitives| !primitives.is_empty())
            .ok_or_else(|| {
                verification_error(
                    "INVALID_GLB",
                    format!("GLB mesh {mesh_index} has no primitives"),
                )
            })?;
        let mut raw_primitives = Vec::new();
        for (primitive_index, primitive) in primitives.iter().enumerate() {
            let primitive_object = primitive.as_object().ok_or_else(|| {
                verification_error(
                    "INVALID_GLB",
                    format!(
                        "GLB primitive {primitive_index} on mesh {mesh_index} is not an object"
                    ),
                )
            })?;
            let mode = match primitive_object.get("mode") {
                None => 4u64,
                Some(value) => value.as_u64().ok_or_else(|| {
                    verification_error(
                        "INVALID_GLB",
                        format!(
                            "GLB primitive {primitive_index} on mesh {mesh_index} has an invalid mode"
                        ),
                    )
                })?,
            };
            if mode != 4 {
                return Err(verification_error(
                    "UNSUPPORTED_GLB",
                    format!(
                        "GLB primitive {primitive_index} on mesh {mesh_index} uses mode {mode}; only TRIANGLES (4) can preserve raw winding"
                    ),
                ));
            }
            if primitive_object
                .get("targets")
                .and_then(Value::as_array)
                .is_some_and(|targets| !targets.is_empty())
            {
                return Err(verification_error(
                    "UNSUPPORTED_GLB",
                    format!(
                        "GLB primitive {primitive_index} on mesh {mesh_index} uses morph targets; cannot preserve static winding and culling fidelity"
                    ),
                ));
            }
            if let Some(extensions) = primitive_object
                .get("extensions")
                .and_then(Value::as_object)
            {
                if extensions.contains_key("KHR_draco_mesh_compression")
                    || extensions.contains_key("EXT_meshopt_compression")
                {
                    return Err(verification_error(
                        "UNSUPPORTED_GLB",
                        format!(
                            "GLB primitive {primitive_index} on mesh {mesh_index} uses compressed geometry; cannot verify raw winding fidelity"
                        ),
                    ));
                }
            }
            let attributes = primitive_object
                .get("attributes")
                .and_then(Value::as_object)
                .ok_or_else(|| {
                    verification_error(
                        "INVALID_GLB",
                        format!(
                            "GLB primitive {primitive_index} on mesh {mesh_index} has no attributes"
                        ),
                    )
                })?;
            let position_index = attributes
                .get("POSITION")
                .and_then(Value::as_u64)
                .ok_or_else(|| {
                    verification_error(
                        "INVALID_GLB",
                        format!(
                            "GLB primitive {primitive_index} on mesh {mesh_index} has no POSITION accessor"
                        ),
                    )
                })?;
            let position_count =
                glb_accessor_count(&accessors, position_index, "primitive POSITION")?;
            if position_count == 0 {
                return Err(verification_error(
                    "INVALID_GLB",
                    format!("GLB primitive {primitive_index} on mesh {mesh_index} has no vertices"),
                ));
            }
            let triangles = match primitive_object.get("indices") {
                Some(Value::Null) | None => {
                    if position_count < 3 || !position_count.is_multiple_of(3) {
                        return Err(verification_error(
                            "INVALID_GLB",
                            format!(
                                "GLB non-indexed POSITION count {position_count} on mesh {mesh_index} is not divisible by 3"
                            ),
                        ));
                    }
                    position_count / 3
                }
                Some(value) => {
                    let index = value.as_u64().ok_or_else(|| {
                        verification_error(
                            "INVALID_GLB",
                            format!(
                                "GLB primitive {primitive_index} on mesh {mesh_index} has an invalid indices accessor"
                            ),
                        )
                    })?;
                    let index_count = glb_accessor_count(&accessors, index, "primitive indices")?;
                    if index_count < 3 || !index_count.is_multiple_of(3) {
                        return Err(verification_error(
                            "INVALID_GLB",
                            format!(
                                "GLB primitive indices count {index_count} is not divisible by 3"
                            ),
                        ));
                    }
                    index_count / 3
                }
            };
            let mut material_index = None;
            let mut double_sided = false;
            if let Some(value) = primitive_object.get("material") {
                if !value.is_null() {
                    let index = value.as_u64().ok_or_else(|| {
                        verification_error(
                            "INVALID_GLB",
                            format!(
                                "GLB primitive {primitive_index} on mesh {mesh_index} references invalid material index {value}"
                            ),
                        )
                    })?;
                    let material = materials.get(index as usize).ok_or_else(|| {
                        verification_error(
                            "INVALID_GLB",
                            format!(
                                "GLB primitive {primitive_index} on mesh {mesh_index} references invalid material index {index}"
                            ),
                        )
                    })?;
                    if !material.is_object() {
                        return Err(verification_error(
                            "INVALID_GLB",
                            format!("GLB material {index} is not an object"),
                        ));
                    }
                    double_sided = match material.get("doubleSided") {
                        None => false,
                        Some(Value::Bool(value)) => *value,
                        Some(_) => {
                            return Err(verification_error(
                                "INVALID_GLB",
                                format!("GLB material {index} doubleSided must be a boolean"),
                            ));
                        }
                    };
                    material_index = Some(index);
                }
            }
            raw_primitives.push(RawPrimitive {
                primitive: primitive_index,
                material_index,
                double_sided,
                triangles,
            });
        }
        let any_named = raw_primitives
            .iter()
            .any(|primitive| primitive.material_index.is_some());
        let mut slot_keys: Vec<Option<u64>> = Vec::new();
        let mut slots: Vec<RawSlot> = Vec::new();
        let mut primitive_values = Vec::new();
        for primitive in &raw_primitives {
            let mut slot_index = None;
            if any_named {
                let position = slot_keys
                    .iter()
                    .position(|key| *key == primitive.material_index);
                let index = match position {
                    Some(index) => index,
                    None => {
                        let index = slot_keys.len();
                        slot_keys.push(primitive.material_index);
                        slots.push(RawSlot {
                            material_index: primitive.material_index,
                            double_sided: primitive.double_sided,
                            triangles: 0,
                        });
                        index
                    }
                };
                slots[index].triangles += primitive.triangles;
                slot_index = Some(index);
            }
            primitive_values.push(json!({
                "primitive": primitive.primitive,
                "mode": 4,
                "material_index": primitive.material_index,
                "double_sided": primitive.double_sided,
                "triangles": primitive.triangles,
                "slot_index": slot_index,
            }));
        }
        let slot_values: Vec<Value> = slots
            .iter()
            .enumerate()
            .map(|(index, slot)| {
                json!({
                    "slot": index,
                    "material_index": slot.material_index,
                    "double_sided": slot.double_sided,
                    "triangles": slot.triangles,
                })
            })
            .collect();
        contract_nodes.push(json!({
            "node_index": node_index,
            "mesh_index": mesh_index,
            "bk_id": bk_id,
            "slots": slot_values,
            "primitives": primitive_values,
        }));
    }
    let contract = json!({
        "schema": "bk.glb.contract/1",
        "active_scene": active_scene_index,
        "nodes": contract_nodes,
    });
    Ok((document, contract))
}

fn glb_material_opacity_reasons(material: &Value) -> Vec<String> {
    let mut reasons = Vec::new();
    if let Some(mode) = material.get("alphaMode") {
        match mode.as_str() {
            Some("OPAQUE") => {}
            Some("MASK") => reasons.push("alphaMode MASK (alpha cutout/clip)".to_string()),
            Some("BLEND") => reasons.push("alphaMode BLEND (transparent)".to_string()),
            Some(other) => reasons.push(format!("alphaMode {other}")),
            None => reasons.push("alphaMode is not a string".to_string()),
        }
    }
    if let Some(factor) = material.pointer("/pbrMetallicRoughness/baseColorFactor") {
        match factor.as_array() {
            Some(values) if values.len() == 4 => match values[3].as_f64() {
                Some(alpha) if alpha.is_finite() && alpha >= 1.0 - 1e-6 => {}
                Some(alpha) => reasons.push(format!("baseColorFactor alpha {alpha}")),
                None => reasons.push("baseColorFactor alpha is not numeric".to_string()),
            },
            Some(values) => reasons.push(format!(
                "baseColorFactor has {} components, expected 4",
                values.len()
            )),
            None => reasons.push("baseColorFactor is not an array".to_string()),
        }
    }
    if let Some(extensions) = material.get("extensions").and_then(Value::as_object) {
        for (extension, factor_key, texture_key) in [
            (
                "KHR_materials_transmission",
                "transmissionFactor",
                "transmissionTexture",
            ),
            (
                "KHR_materials_diffuse_transmission",
                "diffuseTransmissionFactor",
                "diffuseTransmissionTexture",
            ),
        ] {
            if let Some(extension_value) = extensions.get(extension) {
                let Some(object) = extension_value.as_object() else {
                    reasons.push(format!("{extension} is malformed"));
                    continue;
                };
                let has_texture = object
                    .get(texture_key)
                    .is_some_and(|value| !value.is_null());
                if has_texture {
                    reasons.push(format!("{extension} {texture_key}"));
                }
                match object.get(factor_key).and_then(Value::as_f64) {
                    Some(factor) if factor.is_finite() && factor <= 1e-6 => {}
                    Some(factor) => reasons.push(format!("{extension} {factor_key}={factor}")),
                    None if !has_texture => {
                        reasons.push(format!("{extension} has no numeric {factor_key}"))
                    }
                    None => {}
                }
            }
        }
        if extensions.contains_key("KHR_materials_volume") {
            reasons.push("KHR_materials_volume".to_string());
        }
        if extensions.contains_key("KHR_materials_dispersion") {
            reasons.push("KHR_materials_dispersion".to_string());
        }
    }
    reasons
}

fn raw_material_index_field(value: &Value, label: &str) -> Result<Option<u64>, BkError> {
    let object = value
        .as_object()
        .ok_or_else(|| protocol_error(format!("Studio capture {label} is not an object")))?;
    let raw = object.get("raw_material_index").ok_or_else(|| {
        protocol_error(format!("Studio capture {label} has no raw_material_index"))
    })?;
    if raw.is_null() {
        Ok(None)
    } else {
        raw.as_u64().map(Some).ok_or_else(|| {
            protocol_error(format!(
                "Studio capture {label} raw_material_index is not a null or non-negative integer"
            ))
        })
    }
}

fn double_sided_field(value: &Value, label: &str) -> Result<bool, BkError> {
    value
        .get("double_sided")
        .and_then(Value::as_bool)
        .ok_or_else(|| {
            protocol_error(format!(
                "Studio capture {label} has no boolean double_sided"
            ))
        })
}

fn validate_material_binding(
    contract_node: &Value,
    slot_index: u64,
    raw_material_index: Option<u64>,
    double_sided: bool,
    code: &str,
    label: &str,
) -> Result<(), BkError> {
    let slots = contract_node
        .get("slots")
        .and_then(Value::as_array)
        .ok_or_else(|| protocol_error("Raw GLB contract node has no slots array"))?;
    if slots.is_empty() {
        if raw_material_index.is_some() || double_sided {
            return Err(verification_error(
                code,
                format!(
                    "{label} reports raw material {raw_material_index:?} / doubleSided {double_sided} but the raw primitive uses the default surface"
                ),
            ));
        }
        return Ok(());
    }
    let slot = usize::try_from(slot_index)
        .ok()
        .and_then(|index| slots.get(index))
        .ok_or_else(|| {
            verification_error(
                code,
                format!(
                    "{label} slot material_index {slot_index} is outside the raw primitive's {} material slots",
                    slots.len()
                ),
            )
        })?;
    let expected_raw = match slot.get("material_index") {
        Some(Value::Null) => None,
        Some(value) => value.as_u64().map(Some).ok_or_else(|| {
            protocol_error("Raw GLB contract slot has a non-integer material_index")
        })?,
        None => {
            return Err(protocol_error(
                "Raw GLB contract slot has no material_index",
            ))
        }
    };
    let expected_double_sided = slot
        .get("double_sided")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if raw_material_index != expected_raw || double_sided != expected_double_sided {
        return Err(verification_error(
            code,
            format!(
                "{label} maps to raw material {raw_material_index:?} (doubleSided={double_sided}) but primitive slot {slot_index} references {expected_raw:?} (doubleSided={expected_double_sided})"
            ),
        )
        .details(json!({
            "slot_index": slot_index,
            "expected_material_index": expected_raw,
            "expected_double_sided": expected_double_sided,
            "actual_material_index": raw_material_index,
            "actual_double_sided": double_sided,
        })));
    }
    Ok(())
}

fn verify_raw_material_opacity(
    document: &Value,
    glb: &Path,
    raw_material_index: Option<u64>,
    scope: &str,
    code: &str,
) -> Result<Value, BkError> {
    let Some(index) = raw_material_index else {
        return Ok(json!({
            "material_index": Value::Null,
            "name": Value::Null,
            "double_sided": false,
            "default_surface": true,
            "opaque": true,
        }));
    };
    let materials = document
        .get("materials")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let material = materials.get(index as usize).ok_or_else(|| {
        verification_error(
            code,
            format!("{scope} material index {index} is outside the raw GLB materials array"),
        )
    })?;
    let name = material
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("<unnamed>");
    let reasons = glb_material_opacity_reasons(material);
    if !reasons.is_empty() {
        return Err(verification_error(
            code,
            format!(
                "{scope} material index {index} {name:?} in {} is not provably opaque: {}",
                glb.display(),
                reasons.join("; ")
            ),
        )
        .details(json!({
            "scope": scope,
            "material_index": index,
            "name": name,
            "reasons": reasons,
        })));
    }
    Ok(json!({
        "material_index": index,
        "name": name,
        "double_sided": matches!(material.get("doubleSided"), Some(Value::Bool(true))),
        "default_surface": false,
        "opaque": true,
    }))
}

fn add_raw_material_record(records: &mut Vec<Value>, mut record: Value, scope: &str) {
    let material_index = record.get("material_index").cloned().unwrap_or(Value::Null);
    if let Some(existing) = records
        .iter_mut()
        .find(|item| item.get("material_index") == Some(&material_index))
    {
        if let Some(scopes) = existing.get_mut("scopes").and_then(Value::as_array_mut) {
            if !scopes.iter().any(|item| item.as_str() == Some(scope)) {
                scopes.push(json!(scope));
            }
        }
        return;
    }
    if let Some(object) = record.as_object_mut() {
        object.insert("scopes".into(), json!([scope]));
    }
    records.push(record);
}

fn validate_target_opacity(
    capture: &Value,
    glb: &Path,
    contract: &Value,
    document: &Value,
) -> Result<Value, BkError> {
    let target = capture
        .get("target")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio capture has no target report"))?;
    if target.get("opaque").and_then(Value::as_bool) != Some(true)
        || target.get("opacity_policy").and_then(Value::as_str) != Some("opaque_only")
    {
        return Err(verification_error(
            "TARGET_NOT_OPAQUE",
            "Studio capture did not prove an opaque target",
        ));
    }
    let opacity = capture
        .get("opacity")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio capture has no opacity report"))?;
    if opacity.get("policy").and_then(Value::as_str) != Some("opaque_only")
        || opacity.get("target_opaque").and_then(Value::as_bool) != Some(true)
        || opacity.get("scene_visible_opaque").and_then(Value::as_bool) != Some(true)
    {
        return Err(verification_error(
            "TARGET_NOT_OPAQUE",
            "Studio capture opacity report did not prove opaque target and scene surfaces",
        ));
    }
    let visible_materials = opacity
        .get("visible_materials")
        .and_then(Value::as_array)
        .ok_or_else(|| protocol_error("Studio capture opacity has no visible_materials report"))?;
    if visible_materials
        .iter()
        .any(|item| item.get("opaque").and_then(Value::as_bool) != Some(true))
    {
        return Err(verification_error(
            "SCENE_NOT_OPAQUE",
            "Studio capture reported a visible non-opaque material",
        ));
    }
    let used_materials = target
        .get("used_materials")
        .and_then(Value::as_array)
        .ok_or_else(|| protocol_error("Studio capture target has no used_materials report"))?;
    let target_id = target
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| protocol_error("Studio capture target has no id"))?;
    let contract_nodes = contract
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| protocol_error("Raw GLB contract has no nodes array"))?;
    let target_node = contract_nodes
        .iter()
        .find(|node| node.get("bk_id").and_then(Value::as_str) == Some(target_id))
        .ok_or_else(|| {
            verification_error(
                "TARGET_MATERIAL_UNRESOLVED",
                format!(
                    "Target bk_id {target_id:?} is not present in the raw GLB active mesh contract"
                ),
            )
        })?;
    let mut raw_records = Vec::new();
    for used in used_materials {
        let name = used.get("name").and_then(Value::as_str);
        if used.get("opaque").and_then(Value::as_bool) != Some(true) {
            return Err(verification_error(
                "TARGET_NOT_OPAQUE",
                format!("Target material {name:?} is not opaque in the reopened scene"),
            )
            .details(json!({ "material": used })));
        }
        let slot_index = used
            .get("material_index")
            .and_then(Value::as_u64)
            .ok_or_else(|| protocol_error("Target used material has no integer material_index"))?;
        let raw_material_index = raw_material_index_field(used, "target used material")?;
        let double_sided = double_sided_field(used, "target used material")?;
        validate_material_binding(
            target_node,
            slot_index,
            raw_material_index,
            double_sided,
            "TARGET_NOT_OPAQUE",
            &format!("Target material {name:?}"),
        )?;
        let record = verify_raw_material_opacity(
            document,
            glb,
            raw_material_index,
            "Target",
            "TARGET_NOT_OPAQUE",
        )?;
        add_raw_material_record(&mut raw_records, record, "target");
    }
    for item in visible_materials {
        let object_id = item.get("object_id").and_then(Value::as_str).ok_or_else(|| {
            verification_error(
                "SCENE_NOT_OPAQUE",
                "Studio capture visible material has no object_id; cannot bind it to a raw GLB node",
            )
        })?;
        let contract_node = contract_nodes
            .iter()
            .find(|node| node.get("bk_id").and_then(Value::as_str) == Some(object_id))
            .ok_or_else(|| {
                verification_error(
                    "SCENE_NOT_OPAQUE",
                    format!(
                        "Visible scene object {object_id:?} is not present in the raw GLB active mesh contract"
                    ),
                )
            })?;
        let name = item.get("name").and_then(Value::as_str);
        let slot_index = item
            .get("material_index")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                protocol_error("Visible material finding has no integer material_index")
            })?;
        let raw_material_index = raw_material_index_field(item, "visible material finding")?;
        let double_sided = double_sided_field(item, "visible material finding")?;
        validate_material_binding(
            contract_node,
            slot_index,
            raw_material_index,
            double_sided,
            "SCENE_NOT_OPAQUE",
            &format!("Visible scene material {name:?} on object {object_id:?}"),
        )?;
        let record = verify_raw_material_opacity(
            document,
            glb,
            raw_material_index,
            "Visible scene",
            "SCENE_NOT_OPAQUE",
        )?;
        add_raw_material_record(&mut raw_records, record, "visible_scene");
    }
    Ok(json!({
        "policy": "opaque_only",
        "target_opaque": true,
        "scene_visible_opaque": true,
        "target_used_materials": used_materials,
        "raw_glb_materials": raw_records,
        "visible_materials_checked": opacity.get("visible_materials_checked").cloned().unwrap_or(Value::Null),
        "visible_materials": opacity.get("visible_materials").cloned().unwrap_or(Value::Null),
    }))
}

struct ShutdownGuard<'a> {
    adapter: &'a BaAdapter,
    session: &'a str,
}

impl Drop for ShutdownGuard<'_> {
    fn drop(&mut self) {
        let _ = commands::sync_mutation(
            self.adapter,
            self.session,
            "session.shutdown",
            json!({}),
            true,
        );
    }
}

#[derive(Debug, Clone)]
struct DecodedPng {
    sha256: String,
    bytes: u64,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl DecodedPng {
    fn pixel_count(&self) -> usize {
        self.width as usize * self.height as usize
    }
}

fn decode_png(path: &Path) -> Result<DecodedPng, BkError> {
    let bytes = fs::read(path).map_err(|err| {
        verification_error(
            "RENDER_FAILED",
            format!("Could not read rendered image {}: {err}", path.display()),
        )
    })?;
    if bytes.len() < 8 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        return Err(verification_error(
            "RENDER_FAILED",
            format!("Rendered image is not a PNG: {}", path.display()),
        ));
    }
    let image = images::load(path).map_err(|err| {
        verification_error(
            "RENDER_FAILED",
            format!("Could not decode rendered PNG {}: {err}", path.display()),
        )
    })?;
    let width = image.width();
    let height = image.height();
    Ok(DecodedPng {
        sha256: sha256_hex(&bytes),
        bytes: bytes.len() as u64,
        width,
        height,
        rgba: image.into_raw(),
    })
}

fn rgb_at(rgba: &[u8], pixel: usize) -> [u8; 3] {
    let offset = pixel * 4;
    [rgba[offset], rgba[offset + 1], rgba[offset + 2]]
}

fn max_channel_diff(a: [u8; 3], b: [u8; 3]) -> u8 {
    let mut max = 0u8;
    for channel in 0..3 {
        let delta = a[channel].abs_diff(b[channel]);
        if delta > max {
            max = delta;
        }
    }
    max
}

fn luma(rgb: [u8; 3]) -> f64 {
    (0.2126 * rgb[0] as f64 + 0.7152 * rgb[1] as f64 + 0.0722 * rgb[2] as f64) / 255.0
}

#[derive(Debug, Clone)]
struct ImageStats {
    unique_colors: usize,
    luma_min: f64,
    luma_max: f64,
    luma_mean: f64,
    luma_std: f64,
    alpha_min: u8,
    alpha_max: u8,
    opaque: bool,
    background_rgb: [u8; 3],
    background_border_fraction: f64,
    foreground_pixels: u64,
    foreground_fraction: f64,
    non_empty: bool,
}

fn analyze_image(image: &DecodedPng, resolution: u32) -> Result<ImageStats, BkError> {
    if image.rgba.len() != image.pixel_count() * 4 {
        return Err(verification_error(
            "RENDER_FAILED",
            "Decoded render pixel buffer has an unexpected length",
        ));
    }
    let width = image.width as usize;
    let height = image.height as usize;
    let total = width * height;

    let mut unique = HashSet::new();
    let mut border_counts: BTreeMap<[u8; 3], u64> = BTreeMap::new();
    let mut alpha_min = 255u8;
    let mut alpha_max = 0u8;
    let mut luma_min = f64::INFINITY;
    let mut luma_max = f64::NEG_INFINITY;
    let mut luma_sum = 0.0;
    let mut luma_sq_sum = 0.0;

    for y in 0..height {
        for x in 0..width {
            let pixel = y * width + x;
            let offset = pixel * 4;
            let alpha = image.rgba[offset + 3];
            alpha_min = alpha_min.min(alpha);
            alpha_max = alpha_max.max(alpha);
            let rgb = [
                image.rgba[offset],
                image.rgba[offset + 1],
                image.rgba[offset + 2],
            ];
            unique.insert(rgb);
            let value = luma(rgb);
            luma_min = luma_min.min(value);
            luma_max = luma_max.max(value);
            luma_sum += value;
            luma_sq_sum += value * value;
            if x == 0 || x == width - 1 || y == 0 || y == height - 1 {
                *border_counts.entry(rgb).or_insert(0) += 1;
            }
        }
    }

    let mut background = [0u8, 0, 0];
    let mut background_count = 0u64;
    for (color, count) in &border_counts {
        if *count > background_count {
            background_count = *count;
            background = *color;
        }
    }
    let border_total: u64 = border_counts.values().sum();
    let mut foreground_pixels = 0u64;
    for pixel in 0..total {
        if max_channel_diff(rgb_at(&image.rgba, pixel), background) > FOREGROUND_THRESHOLD as u8 {
            foreground_pixels += 1;
        }
    }
    let luma_mean = luma_sum / total as f64;
    let variance = (luma_sq_sum / total as f64 - luma_mean * luma_mean).max(0.0);
    let min_foreground = (total as u64 / 10_000).max(16);
    let non_empty = image.width == resolution
        && image.height == resolution
        && image.bytes > 0
        && alpha_min == 255
        && alpha_max == 255
        && unique.len() >= 2
        && (luma_max - luma_min) > 0.01
        && foreground_pixels >= min_foreground;

    Ok(ImageStats {
        unique_colors: unique.len(),
        luma_min,
        luma_max,
        luma_mean,
        luma_std: variance.sqrt(),
        alpha_min,
        alpha_max,
        opaque: alpha_min == 255 && alpha_max == 255,
        background_rgb: background,
        background_border_fraction: if border_total > 0 {
            background_count as f64 / border_total as f64
        } else {
            0.0
        },
        foreground_pixels,
        foreground_fraction: foreground_pixels as f64 / total as f64,
        non_empty,
    })
}

struct MaskAnalysis {
    mask: Vec<bool>,
    pixels: u64,
    coverage: f64,
    bbox: Option<[u32; 4]>,
    centroid: Option<[f64; 2]>,
    margins: Option<[u32; 4]>,
    clipped: bool,
    centered: bool,
    valid: bool,
}

fn analyze_mask(image: &DecodedPng, resolution: u32) -> MaskAnalysis {
    let width = image.width as usize;
    let height = image.height as usize;
    let total = width * height;
    let mut mask = vec![false; total];
    let mut pixels = 0u64;
    let mut min_x = width as u32;
    let mut min_y = height as u32;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut sum_x = 0.0;
    let mut sum_y = 0.0;
    for y in 0..height {
        for x in 0..width {
            let pixel = y * width + x;
            if luma(rgb_at(&image.rgba, pixel)) >= MASK_LUMA_THRESHOLD {
                mask[pixel] = true;
                pixels += 1;
                min_x = min_x.min(x as u32);
                min_y = min_y.min(y as u32);
                max_x = max_x.max(x as u32);
                max_y = max_y.max(y as u32);
                sum_x += x as f64;
                sum_y += y as f64;
            }
        }
    }
    let min_mask_pixels = (total as u64 / 200).max(16);
    if pixels == 0 {
        return MaskAnalysis {
            mask,
            pixels: 0,
            coverage: 0.0,
            bbox: None,
            centroid: None,
            margins: None,
            clipped: true,
            centered: false,
            valid: false,
        };
    }
    let coverage = pixels as f64 / total as f64;
    let bbox = [min_x, min_y, max_x, max_y];
    let centroid = [sum_x / pixels as f64, sum_y / pixels as f64];
    let margins = [
        min_x,
        min_y,
        (width as u32 - 1).saturating_sub(max_x),
        (height as u32 - 1).saturating_sub(max_y),
    ];
    let clipped = margins.contains(&0);
    let center_x = (width as f64 - 1.0) / 2.0;
    let center_y = (height as f64 - 1.0) / 2.0;
    let centered = (centroid[0] - center_x).abs() <= 0.35 * width as f64
        && (centroid[1] - center_y).abs() <= 0.35 * height as f64;
    let valid = image.width == resolution
        && image.height == resolution
        && pixels >= min_mask_pixels
        && coverage <= 0.95
        && !clipped
        && margins.iter().all(|margin| *margin >= 1)
        && centered;
    MaskAnalysis {
        mask,
        pixels,
        coverage,
        bbox: Some(bbox),
        centroid: Some(centroid),
        margins: Some(margins),
        clipped,
        centered,
        valid,
    }
}

fn dilate_mask(mask: &[bool], width: usize, height: usize, radius: usize) -> Vec<bool> {
    let mut horizontal = vec![false; mask.len()];
    for y in 0..height {
        let row = y * width;
        let mut count = 0usize;
        for x in 0..=radius.min(width - 1) {
            if mask[row + x] {
                count += 1;
            }
        }
        for x in 0..width {
            if count > 0 {
                horizontal[row + x] = true;
            }
            let remove = x as isize - radius as isize;
            if remove >= 0 && mask[row + remove as usize] {
                count -= 1;
            }
            let add = x + radius + 1;
            if add < width && mask[row + add] {
                count += 1;
            }
        }
    }
    let mut dilated = vec![false; mask.len()];
    for x in 0..width {
        let mut count = 0usize;
        for y in 0..=radius.min(height - 1) {
            if horizontal[y * width + x] {
                count += 1;
            }
        }
        for y in 0..height {
            if count > 0 {
                dilated[y * width + x] = true;
            }
            let remove = y as isize - radius as isize;
            if remove >= 0 && horizontal[remove as usize * width + x] {
                count -= 1;
            }
            let add = y + radius + 1;
            if add < height && horizontal[add * width + x] {
                count += 1;
            }
        }
    }
    dilated
}

fn primary_region_stats(
    primary: &DecodedPng,
    primary_stats: &ImageStats,
    mask: &MaskAnalysis,
) -> Value {
    let mut count = 0u64;
    let mut channels = [0u64; 3];
    let mut luma_sum = 0.0;
    let mut luma_sq_sum = 0.0;
    let mut luma_min = f64::INFINITY;
    let mut luma_max = f64::NEG_INFINITY;
    let mut distinct = HashSet::new();
    let mut differs = 0u64;
    for (pixel, included) in mask.mask.iter().enumerate() {
        if !*included {
            continue;
        }
        count += 1;
        let rgb = rgb_at(&primary.rgba, pixel);
        for channel in 0..3 {
            channels[channel] += rgb[channel] as u64;
        }
        let value = luma(rgb);
        luma_sum += value;
        luma_sq_sum += value * value;
        luma_min = luma_min.min(value);
        luma_max = luma_max.max(value);
        distinct.insert(rgb);
        if max_channel_diff(rgb, primary_stats.background_rgb) > FOREGROUND_THRESHOLD as u8 {
            differs += 1;
        }
    }
    if count == 0 {
        return json!({
            "pixels": 0,
            "mean_rgb": [0.0, 0.0, 0.0],
            "luma_min": 0.0,
            "luma_max": 0.0,
            "luma_mean": 0.0,
            "luma_std": 0.0,
            "distinct_colors": 0,
            "differs_from_background_pixels": 0,
            "differs_from_background_fraction": 0.0,
        });
    }
    let mean = [
        channels[0] as f64 / count as f64,
        channels[1] as f64 / count as f64,
        channels[2] as f64 / count as f64,
    ];
    let luma_mean = luma_sum / count as f64;
    let variance = (luma_sq_sum / count as f64 - luma_mean * luma_mean).max(0.0);
    json!({
        "pixels": count,
        "mean_rgb": mean,
        "luma_min": luma_min,
        "luma_max": luma_max,
        "luma_mean": luma_mean,
        "luma_std": variance.sqrt(),
        "distinct_colors": distinct.len(),
        "differs_from_background_pixels": differs,
        "differs_from_background_fraction": differs as f64 / count as f64,
    })
}

struct PairComparison {
    total_pixels: u64,
    mask_pixels: u64,
    changed_pixels: u64,
    changed_significant: u64,
    inside_mask_changed: u64,
    inside_mask_significant: u64,
    outside_mask_changed: u64,
    outside_dilated_changed: u64,
    outside_dilated_significant: u64,
    max_channel_delta: u8,
    mean_channel_delta: f64,
}

fn compare_pairs(left: &DecodedPng, right: &DecodedPng, mask: &MaskAnalysis) -> PairComparison {
    let width = left.width as usize;
    let height = left.height as usize;
    let total = width * height;
    let dilated = dilate_mask(&mask.mask, width, height, DILATE_RADIUS as usize);
    let mut changed_pixels = 0u64;
    let mut changed_significant = 0u64;
    let mut inside_mask_changed = 0u64;
    let mut inside_mask_significant = 0u64;
    let mut outside_mask_changed = 0u64;
    let mut outside_dilated_changed = 0u64;
    let mut outside_dilated_significant = 0u64;
    let mut max_delta = 0u8;
    let mut delta_sum = 0u64;
    for pixel in 0..total {
        let a = rgb_at(&left.rgba, pixel);
        let b = rgb_at(&right.rgba, pixel);
        let max_channel = max_channel_diff(a, b);
        let pixel_delta =
            a[0].abs_diff(b[0]) as u64 + a[1].abs_diff(b[1]) as u64 + a[2].abs_diff(b[2]) as u64;
        delta_sum += pixel_delta;
        max_delta = max_delta.max(max_channel);
        if max_channel == 0 {
            continue;
        }
        changed_pixels += 1;
        if max_channel >= FOREGROUND_THRESHOLD as u8 {
            changed_significant += 1;
        }
        if mask.mask[pixel] {
            inside_mask_changed += 1;
            if max_channel >= FOREGROUND_THRESHOLD as u8 {
                inside_mask_significant += 1;
            }
        } else {
            outside_mask_changed += 1;
        }
        if !dilated[pixel] {
            outside_dilated_changed += 1;
            if max_channel >= FOREGROUND_THRESHOLD as u8 {
                outside_dilated_significant += 1;
            }
        }
    }
    PairComparison {
        total_pixels: total as u64,
        mask_pixels: mask.pixels,
        changed_pixels,
        changed_significant,
        inside_mask_changed,
        inside_mask_significant,
        outside_mask_changed,
        outside_dilated_changed,
        outside_dilated_significant,
        max_channel_delta: max_delta,
        mean_channel_delta: delta_sum as f64 / (total as f64 * 3.0),
    }
}

fn minimum_material_changed_pixels(mask_pixels: u64) -> u64 {
    (mask_pixels / 4).max(64)
}

fn visibility_ratio_policy_met(visible_pixels: u64, target_only_pixels: u64) -> bool {
    target_only_pixels > 0
        && visible_pixels > 0
        && visible_pixels.saturating_mul(2) >= target_only_pixels
}

#[derive(Debug, Clone)]
struct ContributionComparison {
    mask_pixels: u64,
    changed_pixels: u64,
    significant_pixels: u64,
    max_channel_delta: u8,
    mean_channel_delta: f64,
}

fn compare_target_contribution(
    primary: &DecodedPng,
    no_target: &DecodedPng,
    mask: &MaskAnalysis,
) -> ContributionComparison {
    let mut mask_pixels = 0u64;
    let mut changed_pixels = 0u64;
    let mut significant_pixels = 0u64;
    let mut max_delta = 0u8;
    let mut delta_sum = 0u64;
    for (pixel, included) in mask.mask.iter().enumerate() {
        if !*included {
            continue;
        }
        mask_pixels += 1;
        let left = rgb_at(&primary.rgba, pixel);
        let right = rgb_at(&no_target.rgba, pixel);
        let max_channel = max_channel_diff(left, right);
        delta_sum += left[0].abs_diff(right[0]) as u64
            + left[1].abs_diff(right[1]) as u64
            + left[2].abs_diff(right[2]) as u64;
        max_delta = max_delta.max(max_channel);
        if max_channel > 0 {
            changed_pixels += 1;
        }
        if max_channel >= FOREGROUND_THRESHOLD as u8 {
            significant_pixels += 1;
        }
    }
    ContributionComparison {
        mask_pixels,
        changed_pixels,
        significant_pixels,
        max_channel_delta: max_delta,
        mean_channel_delta: if mask_pixels > 0 {
            delta_sum as f64 / (mask_pixels as f64 * 3.0)
        } else {
            0.0
        },
    }
}

fn target_contribution_policy_met(comparison: &ContributionComparison) -> bool {
    if comparison.mask_pixels == 0 {
        return false;
    }
    let minimum = minimum_material_changed_pixels(comparison.mask_pixels);
    comparison.significant_pixels >= minimum
        && comparison.significant_pixels.saturating_mul(2) >= comparison.mask_pixels
}

fn contribution_json(comparison: &ContributionComparison) -> Value {
    json!({
        "mask_pixels": comparison.mask_pixels,
        "changed_pixels": comparison.changed_pixels,
        "significant_pixels": comparison.significant_pixels,
        "significant_fraction": if comparison.mask_pixels > 0 {
            comparison.significant_pixels as f64 / comparison.mask_pixels as f64
        } else {
            0.0
        },
        "max_channel_delta": comparison.max_channel_delta,
        "mean_channel_delta": comparison.mean_channel_delta,
        "minimum_significant_pixels": minimum_material_changed_pixels(comparison.mask_pixels),
        "thresholds": {
            "foreground_channel_delta": FOREGROUND_THRESHOLD,
            "significant_fraction": 0.5,
        },
    })
}

/// Target-internal material comparison gate: at least half the target mask
/// must change and enough significant changes must occur inside that mask,
/// independent of any indirect-light spill elsewhere in the frame.
fn material_change_policy_met(comparison: &PairComparison, color_distance: f64) -> bool {
    if comparison.mask_pixels == 0 {
        return false;
    }
    let minimum_significant = minimum_material_changed_pixels(comparison.mask_pixels);
    comparison.inside_mask_changed.saturating_mul(2) >= comparison.mask_pixels
        && comparison.inside_mask_significant >= minimum_significant
        && comparison.changed_significant >= minimum_significant
        && comparison.mean_channel_delta >= 2.0
        && color_distance >= 20.0
}

fn pair_comparison_json(comparison: &PairComparison) -> Value {
    json!({
        "total_pixels": comparison.total_pixels,
        "mask_pixels": comparison.mask_pixels,
        "changed_pixels": comparison.changed_pixels,
        "changed_pixels_significant": comparison.changed_significant,
        "changed_fraction": comparison.changed_pixels as f64 / comparison.total_pixels.max(1) as f64,
        "significant_fraction": comparison.changed_significant as f64 / comparison.total_pixels.max(1) as f64,
        "max_channel_delta": comparison.max_channel_delta,
        "mean_channel_delta": comparison.mean_channel_delta,
        "inside_target_mask_changed": comparison.inside_mask_changed,
        "inside_target_mask_significant": comparison.inside_mask_significant,
        "inside_target_mask_changed_fraction": if comparison.mask_pixels > 0 {
            comparison.inside_mask_changed as f64 / comparison.mask_pixels as f64
        } else {
            0.0
        },
        "outside_target_mask_changed": comparison.outside_mask_changed,
        "outside_dilated_target_mask_changed": comparison.outside_dilated_changed,
        "outside_dilated_target_mask_significant": comparison.outside_dilated_significant,
    })
}

fn region_mean_rgb(image: &DecodedPng, mask: &MaskAnalysis) -> [f64; 3] {
    let mut count = 0u64;
    let mut channels = [0u64; 3];
    for (pixel, included) in mask.mask.iter().enumerate() {
        if !*included {
            continue;
        }
        count += 1;
        let rgb = rgb_at(&image.rgba, pixel);
        for channel in 0..3 {
            channels[channel] += rgb[channel] as u64;
        }
    }
    if count == 0 {
        return [0.0, 0.0, 0.0];
    }
    [
        channels[0] as f64 / count as f64,
        channels[1] as f64 / count as f64,
        channels[2] as f64 / count as f64,
    ]
}

fn color_distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn image_stats_json(
    relative_path: &str,
    image: &DecodedPng,
    stats: &ImageStats,
    render_meta: &Value,
) -> Value {
    json!({
        "path": relative_path,
        "sha256": image.sha256,
        "bytes": image.bytes,
        "width": image.width,
        "height": image.height,
        "format": "PNG",
        "opaque": stats.opaque,
        "alpha_min": stats.alpha_min,
        "alpha_max": stats.alpha_max,
        "unique_colors": stats.unique_colors,
        "luma_min": stats.luma_min,
        "luma_max": stats.luma_max,
        "luma_mean": stats.luma_mean,
        "luma_std": stats.luma_std,
        "background_rgb": stats.background_rgb,
        "background_border_fraction": stats.background_border_fraction,
        "foreground_pixels": stats.foreground_pixels,
        "foreground_fraction": stats.foreground_fraction,
        "non_empty": stats.non_empty,
        "render": render_meta,
    })
}

fn render_meta(variant: &Value) -> Result<Value, BkError> {
    let render = variant
        .get("render")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio capture variant has no render metadata"))?;
    let mut out = Map::new();
    for key in [
        "engine", "device", "width", "height", "samples", "frame", "bytes", "stats",
    ] {
        if let Some(value) = render.get(key) {
            out.insert(key.into(), value.clone());
        }
    }
    Ok(Value::Object(out))
}

fn require_variant<'a>(
    variants: &'a [Value],
    index: usize,
    expected_name: &str,
    expected_path: &Path,
) -> Result<&'a Value, BkError> {
    let variant = variants.get(index).ok_or_else(|| {
        protocol_error(format!("Studio capture is missing variant {expected_name}"))
    })?;
    if variant.get("name").and_then(Value::as_str) != Some(expected_name) {
        return Err(protocol_error(format!(
            "Studio capture variant {index} is not {expected_name}"
        )));
    }
    let path = variant
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| protocol_error(format!("Studio variant {expected_name} has no path")))?;
    if path != expected_path.to_string_lossy() {
        return Err(protocol_error(format!(
            "Studio variant {expected_name} wrote unexpected path {path}"
        )));
    }
    Ok(variant)
}

fn check_render_reply(
    variant: &Value,
    label: &str,
    resolution: u32,
    samples: u32,
) -> Result<(), BkError> {
    let render = variant
        .get("render")
        .and_then(Value::as_object)
        .ok_or_else(|| protocol_error(format!("Studio variant {label} has no render metadata")))?;
    let text = |key: &str| render.get(key).and_then(Value::as_str);
    let number = |key: &str| render.get(key).and_then(Value::as_u64);
    if text("engine") != Some("CYCLES") || text("device") != Some("CPU") {
        return Err(verification_error(
            "RENDER_MODE_MISMATCH",
            format!("Studio variant {label} did not render with Cycles CPU"),
        ));
    }
    if number("width") != Some(resolution as u64)
        || number("height") != Some(resolution as u64)
        || number("samples") != Some(samples as u64)
    {
        return Err(verification_error(
            "RENDER_MODE_MISMATCH",
            format!(
                "Studio variant {label} render dimensions or samples differ from the locked request"
            ),
        ));
    }
    if render
        .get("stats")
        .and_then(|stats| stats.get("is_blank"))
        .and_then(Value::as_bool)
        != Some(false)
    {
        return Err(verification_error(
            "RENDER_BLANK",
            format!("Studio variant {label} reported a blank render"),
        ));
    }
    Ok(())
}

fn validate_capture_spec(
    capture: &Value,
    resolution: u32,
    samples: u32,
    seed: u64,
    target_id: &str,
) -> Result<Value, BkError> {
    if capture.get("schema").and_then(Value::as_str) != Some(STUDIO_CAPTURE_SCHEMA)
        || capture.get("action").and_then(Value::as_str) != Some("capture")
    {
        return Err(protocol_error(
            "Studio capture did not return the bk.studio.capture/1 contract",
        ));
    }
    let target = capture
        .get("target")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio capture has no target report"))?;
    if target.get("id").and_then(Value::as_str) != Some(target_id) {
        return Err(verification_error(
            "TARGET_MISMATCH",
            "Studio capture target identity does not match the reopened target",
        ));
    }
    let spec = capture
        .get("locked_spec")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio capture has no locked_spec"))?;
    if spec.get("resolution").and_then(Value::as_u64) != Some(resolution as u64)
        || spec.get("samples").and_then(Value::as_u64) != Some(samples as u64)
        || spec.get("seed").and_then(Value::as_u64) != Some(seed)
    {
        return Err(protocol_error(
            "Studio locked_spec resolution, samples or seed differ from the request",
        ));
    }
    if spec
        .get("lens_mm")
        .and_then(Value::as_f64)
        .is_none_or(|value| (value - 50.0).abs() > 1e-6)
        || spec
            .get("sensor_width_mm")
            .and_then(Value::as_f64)
            .is_none_or(|value| (value - 36.0).abs() > 1e-6)
    {
        return Err(protocol_error(
            "Studio locked camera lens or sensor differs from the documented rig",
        ));
    }
    let variants = capture
        .get("variants")
        .and_then(Value::as_array)
        .ok_or_else(|| protocol_error("Studio capture has no variants"))?;
    if variants.len() != 4 {
        return Err(protocol_error(format!(
            "Studio capture must return 4 material variants; got {}",
            variants.len()
        )));
    }
    if capture.get("locked_identical").and_then(Value::as_bool) != Some(true) {
        return Err(verification_error(
            "LOCKED_PARAMS_CHANGED",
            "Studio capture reported non-identical locked parameters across variants",
        ));
    }
    let primary_locked = variants[0]
        .get("locked")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Primary studio variant has no locked snapshot"))?;
    if primary_locked
        .get("target")
        .and_then(|t| t.get("id"))
        .and_then(Value::as_str)
        != Some(target_id)
    {
        return Err(protocol_error(
            "Studio locked snapshot target differs from capture target",
        ));
    }
    let render = primary_locked
        .get("render")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio locked snapshot has no render block"))?;
    let expected_text = [
        ("engine", "CYCLES"),
        ("device", "CPU"),
        ("format", "PNG"),
        ("color_mode", "RGB"),
        ("color_depth", "8"),
    ];
    for (key, expected) in expected_text {
        if render.get(key).and_then(Value::as_str) != Some(expected) {
            return Err(protocol_error(format!(
                "Studio locked render field {key} is not {expected}"
            )));
        }
    }
    let expected_number = [
        ("resolution_x", resolution as u64),
        ("resolution_y", resolution as u64),
        ("resolution_percentage", 100),
        ("samples", samples as u64),
        ("seed", seed),
    ];
    for (key, expected) in expected_number {
        if render.get(key).and_then(Value::as_u64) != Some(expected) {
            return Err(protocol_error(format!(
                "Studio locked render field {key} does not equal {expected}"
            )));
        }
    }
    let expected_bool = [
        ("use_animated_seed", false),
        ("use_adaptive_sampling", false),
        ("use_denoising", false),
        ("film_transparent", false),
    ];
    for (key, expected) in expected_bool {
        if render.get(key).and_then(Value::as_bool) != Some(expected) {
            return Err(protocol_error(format!(
                "Studio locked render field {key} is not {expected}"
            )));
        }
    }
    let color = primary_locked
        .get("color_management")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio locked snapshot has no color_management"))?;
    if color.get("display_device").and_then(Value::as_str) != Some("sRGB")
        || color.get("view_transform").and_then(Value::as_str) != Some("Standard")
        || color.get("look").and_then(Value::as_str) != Some("None")
        || color
            .get("exposure")
            .and_then(Value::as_f64)
            .is_none_or(|value| value.abs() > 1e-9)
        || color
            .get("gamma")
            .and_then(Value::as_f64)
            .is_none_or(|value| (value - 1.0).abs() > 1e-9)
        || color.get("use_curve_mapping").and_then(Value::as_bool) != Some(false)
    {
        return Err(protocol_error(
            "Studio locked color management differs from the documented rig",
        ));
    }
    let camera = primary_locked
        .get("camera")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio locked snapshot has no camera block"))?;
    for key in ["distance_m", "frame_width_m", "pixels_per_meter"] {
        if camera
            .get(key)
            .and_then(Value::as_f64)
            .is_none_or(|value| !value.is_finite() || value <= 0.0)
        {
            return Err(protocol_error(format!(
                "Studio locked camera {key} is not positive and finite"
            )));
        }
    }
    if camera
        .get("matrix_world")
        .and_then(Value::as_array)
        .is_none_or(|values| {
            values.len() != 16
                || values
                    .iter()
                    .any(|value| value.as_f64().is_none_or(|number| !number.is_finite()))
        })
    {
        return Err(protocol_error(
            "Studio locked camera matrix_world is not 16 finite numbers",
        ));
    }
    let lights = primary_locked
        .get("lights")
        .and_then(Value::as_array)
        .ok_or_else(|| protocol_error("Studio locked snapshot has no lights"))?;
    if lights.len() != 3 {
        return Err(protocol_error(format!(
            "Studio locked rig must contain 3 lights; got {}",
            lights.len()
        )));
    }
    for (index, variant) in variants.iter().enumerate() {
        if variant.get("locked") != Some(primary_locked) {
            return Err(verification_error(
                "LOCKED_PARAMS_CHANGED",
                format!("Studio variant {index} locked snapshot differs from primary"),
            ));
        }
    }
    let mask = capture
        .get("mask")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio capture has no target mask block"))?;
    let mask_locked = mask
        .get("locked")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio mask has no locked snapshot"))?;
    if mask_locked.get("camera") != primary_locked.get("camera")
        || mask_locked.get("render") != primary_locked.get("render")
        || mask_locked.get("color_management") != primary_locked.get("color_management")
        || mask_locked.get("target") != primary_locked.get("target")
    {
        return Err(verification_error(
            "MASK_LOCK_CHANGED",
            "Studio target mask changed locked camera, render or color settings",
        ));
    }
    let target_only_mask = capture
        .get("target_only_mask")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio capture has no target_only_mask block"))?;
    let target_only_locked = target_only_mask
        .get("locked")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio target-only mask has no locked snapshot"))?;
    if target_only_locked.get("camera") != primary_locked.get("camera")
        || target_only_locked.get("render") != primary_locked.get("render")
        || target_only_locked.get("color_management") != primary_locked.get("color_management")
        || target_only_locked.get("target") != primary_locked.get("target")
    {
        return Err(verification_error(
            "MASK_LOCK_CHANGED",
            "Studio target-only mask changed locked camera, render or color settings",
        ));
    }
    let no_target = capture
        .get("no_target")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio capture has no no_target block"))?;
    if no_target.get("locked") != Some(primary_locked) {
        return Err(verification_error(
            "MASK_LOCK_CHANGED",
            "Studio target-removed reference changed locked camera, light, world or render settings",
        ));
    }
    let culling = capture
        .get("culling")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio capture has no culling report"))?;
    if culling.get("policy").and_then(Value::as_str)
        != Some("raw_primitive_double_sided_default_false")
        || culling
            .get("importer_slot_mapping_verified")
            .and_then(Value::as_bool)
            != Some(true)
        || culling
            .get("primary_a_b_control_and_masks_consistent")
            .and_then(Value::as_bool)
            != Some(true)
    {
        return Err(protocol_error(
            "Studio culling report does not confirm raw doubleSided handling across all renders",
        ));
    }
    let cleanup = capture
        .get("cleanup")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio capture has no cleanup report"))?;
    for key in [
        "target_materials_restored",
        "source_lights_restored",
        "scene_camera_world_restored",
        "render_settings_restored",
        "backface_culling_restored",
        "helpers_removed",
    ] {
        if cleanup.get(key).and_then(Value::as_bool) != Some(true) {
            return Err(verification_error(
                "SCENE_NOT_RESTORED",
                format!("Studio cleanup did not confirm {key}"),
            ));
        }
    }
    Ok(primary_locked.clone())
}

fn validate_materials(capture: &Value, variants: &[Value]) -> Result<(), BkError> {
    let materials = capture
        .get("materials")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio capture has no materials report"))?;
    let source = materials
        .get("source")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio capture has no source material report"))?;
    if source.get("baseline") != source.get("restored") {
        return Err(verification_error(
            "SOURCE_MATERIAL_CHANGED",
            "Studio capture source material slots did not match the restored baseline",
        ));
    }
    let mat_a = materials
        .get("a")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio capture has no material A"))?;
    let mat_b = materials
        .get("b")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio capture has no material B"))?;
    let spec_a = mat_a.get("spec").filter(|value| value.is_object());
    let spec_b = mat_b.get("spec").filter(|value| value.is_object());
    let (Some(spec_a), Some(spec_b)) = (spec_a, spec_b) else {
        return Err(protocol_error(
            "Studio controlled materials have no spec objects",
        ));
    };
    if spec_a == spec_b {
        return Err(verification_error(
            "MATERIALS_IDENTICAL",
            "Studio controlled materials A and B have identical specifications",
        ));
    }
    let name_a = mat_a
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| protocol_error("Studio material A has no name"))?;
    let name_b = mat_b
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| protocol_error("Studio material B has no name"))?;
    let culled_a = mat_a
        .get("culled_name")
        .and_then(Value::as_str)
        .ok_or_else(|| protocol_error("Studio material A has no culled_name"))?;
    let culled_b = mat_b
        .get("culled_name")
        .and_then(Value::as_str)
        .ok_or_else(|| protocol_error("Studio material B has no culled_name"))?;
    let target_id = capture
        .get("target")
        .and_then(|target| target.get("id"))
        .and_then(Value::as_str)
        .ok_or_else(|| protocol_error("Studio capture target has no id"))?;
    let target_node = capture
        .get("asset_contract")
        .and_then(|contract| contract.get("nodes"))
        .and_then(Value::as_array)
        .and_then(|nodes| {
            nodes
                .iter()
                .find(|node| node.get("bk_id").and_then(Value::as_str) == Some(target_id))
        })
        .ok_or_else(|| protocol_error("Studio capture asset contract has no target node"))?;
    let raw_slots = target_node
        .get("slots")
        .and_then(Value::as_array)
        .ok_or_else(|| protocol_error("Studio capture target contract has no slots"))?;
    let slot_double_sided: Vec<bool> = if raw_slots.is_empty() {
        vec![false]
    } else {
        raw_slots
            .iter()
            .map(|slot| slot.get("double_sided").and_then(Value::as_bool) == Some(true))
            .collect()
    };
    let check_override = |variant: &Value, plain: &str, culled: &str| -> Result<(), BkError> {
        let state = variant
            .get("target_material_state")
            .and_then(|value| value.get("slots"))
            .and_then(Value::as_array)
            .ok_or_else(|| protocol_error("Studio variant has no target material state"))?;
        if state.len() != slot_double_sided.len() {
            return Err(verification_error(
                "MATERIAL_OVERRIDE_FAILED",
                format!(
                    "Studio variant target has {} material slots but raw contract requires {}",
                    state.len(),
                    slot_double_sided.len()
                ),
            ));
        }
        for (index, slot) in state.iter().enumerate() {
            let expected = if slot_double_sided[index] {
                plain
            } else {
                culled
            };
            if slot.get("link").and_then(Value::as_str) != Some("OBJECT")
                || slot.get("material").and_then(Value::as_str) != Some(expected)
            {
                return Err(verification_error(
                        "MATERIAL_OVERRIDE_FAILED",
                        format!(
                            "Studio variant target slot {index} is not object-linked to {expected} (doubleSided={})",
                            slot_double_sided[index]
                        ),
                    ));
            }
        }
        Ok(())
    };
    check_override(&variants[1], name_a, culled_a)?;
    check_override(&variants[2], name_b, culled_b)?;
    check_override(&variants[3], name_a, culled_a)?;
    Ok(())
}

fn validate_aux_render_report(
    capture: &Value,
    key: &str,
    expected_path: &Path,
    resolution: u32,
    samples: u32,
    label: &str,
) -> Result<(), BkError> {
    let report = capture
        .get(key)
        .and_then(Value::as_object)
        .ok_or_else(|| protocol_error(format!("Studio capture result has no {key} block")))?;
    if report.get("path").and_then(Value::as_str) != Some(expected_path.to_string_lossy().as_ref())
    {
        return Err(protocol_error(format!(
            "Studio {label} wrote an unexpected path"
        )));
    }
    if report
        .get("render")
        .and_then(Value::as_object)
        .is_none_or(|render| {
            render.get("engine").and_then(Value::as_str) != Some("CYCLES")
                || render.get("device").and_then(Value::as_str) != Some("CPU")
                || render.get("width").and_then(Value::as_u64) != Some(resolution as u64)
                || render.get("height").and_then(Value::as_u64) != Some(resolution as u64)
                || render.get("samples").and_then(Value::as_u64) != Some(samples as u64)
        })
    {
        return Err(verification_error(
            "RENDER_MODE_MISMATCH",
            format!("Studio {label} render parameters differ from the locked request"),
        ));
    }
    Ok(())
}

/// Render the controlled product close-up and material comparison into
/// `<out_root>/renders/` and return the `bk.studio/1` evidence document.
pub fn render_product(config: &Config, request: &StudioRequest) -> Result<Value, BkError> {
    let resolution = request.resolution.unwrap_or(DEFAULT_RESOLUTION);
    if !(MIN_RESOLUTION..=MAX_RESOLUTION).contains(&resolution) {
        return Err(BkError::usage(
            "INVALID_ARGUMENT",
            format!(
                "studio resolution must be an integer from {MIN_RESOLUTION} through {MAX_RESOLUTION}; got {resolution}."
            ),
        ));
    }
    let samples = request.samples.unwrap_or(DEFAULT_SAMPLES);
    if !(1..=MAX_SAMPLES).contains(&samples) {
        return Err(BkError::usage(
            "INVALID_ARGUMENT",
            format!(
                "studio samples must be an integer from 1 through {MAX_SAMPLES}; got {samples}."
            ),
        ));
    }
    let seed = request.seed.unwrap_or(DEFAULT_SEED);
    if seed > MAX_SEED {
        return Err(BkError::usage(
            "INVALID_ARGUMENT",
            format!("studio seed must be an integer from 0 through {MAX_SEED}; got {seed}."),
        ));
    }
    if let Some(target) = &request.target {
        if target.trim().is_empty() {
            return Err(BkError::usage(
                "INVALID_ARGUMENT",
                "studio target must be a non-empty string bk_id when provided.",
            ));
        }
    }

    let glb = resolve_existing_path(&request.glb)?;
    if !glb.is_file() {
        return Err(BkError::new(
            "NOT_FOUND",
            format!("GLB input is not a file: {}", glb.display()),
            EXIT_NOT_FOUND,
        ));
    }
    if glb
        .extension()
        .is_none_or(|ext| !ext.eq_ignore_ascii_case("glb"))
    {
        return Err(BkError::usage(
            "INVALID_PATH",
            format!("studio input must be a .glb file: {}", glb.display()),
        ));
    }
    let out_root = resolve_output_path(config, &request.out_root)?;
    if out_root.exists() && !out_root.is_dir() {
        return Err(BkError::state(
            "OUTPUT_EXISTS",
            format!(
                "Studio output root exists and is not a directory: {}",
                out_root.display()
            ),
        ));
    }
    let renders_dir = out_root.join("renders");
    if let Ok(metadata) = fs::symlink_metadata(&renders_dir) {
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(BkError::state(
                "OUTPUT_EXISTS",
                format!(
                    "Studio renders path exists and is not a plain directory: {}",
                    renders_dir.display()
                ),
            ));
        }
    }
    for (_, filename) in OUTPUT_FILES {
        let path = renders_dir.join(filename);
        if fs::symlink_metadata(&path).is_ok() {
            return Err(BkError::state(
                "OUTPUT_EXISTS",
                format!(
                    "Studio output already exists, refusing stale or overwritten render: {}",
                    path.display()
                ),
            )
            .details(json!({ "path": path.display().to_string(), "published": false })));
        }
    }

    let (input_report_path, input_path_kind) = report_path(&glb, &out_root);
    let input_file_bytes = fs::read(&glb)
        .map_err(|err| io_error(format!("Could not read {}: {err}", glb.display())))?;
    let input_sha_before = sha256_hex(&input_file_bytes);
    let input_bytes_before = input_file_bytes.len() as u64;
    let (glb_document, expected_contract) = validate_glb_source(&input_file_bytes, &glb)?;

    let base = config.adapter()?;
    let version = base.version().map_err(|err| {
        BkError::new(
            "BA_EXEC_ERROR",
            format!("Could not read Baku version: {err}"),
            EXIT_ERROR,
        )
    })?;
    if !version.starts_with(&format!("ba {EXPECTED_BA_VERSION} ")) {
        return Err(BkError::new(
            "RUNTIME_VERSION_MISMATCH",
            format!("Studio capture requires Baku {EXPECTED_BA_VERSION}; found '{version}'."),
            EXIT_ERROR,
        )
        .fix_hint("Install Baku v0.7.5 and point BK_BA or PATH at its ba executable (see docs/runtime.md)."));
    }

    let work = tempfile::tempdir().map_err(|err| {
        io_error(format!(
            "Could not create isolated studio work directory: {err}"
        ))
    })?;
    let runtime_dir = work.path().join("runtime");
    let work_renders = work.path().join("renders");
    fs::create_dir_all(&runtime_dir).map_err(|err| {
        io_error(format!(
            "Could not create isolated Baku runtime {}: {err}",
            runtime_dir.display()
        ))
    })?;
    fs::create_dir_all(&work_renders).map_err(|err| {
        io_error(format!(
            "Could not create studio work renders {}: {err}",
            work_renders.display()
        ))
    })?;
    let script_glb = work.path().join("input.glb");
    fs::write(&script_glb, &input_file_bytes).map_err(|err| {
        io_error(format!(
            "Could not stage raw GLB for studio verification {}: {err}",
            script_glb.display()
        ))
    })?;
    let adapter = BaAdapter::new(base.path.clone(), runtime_dir);
    let _shutdown = ShutdownGuard {
        adapter: &adapter,
        session: SESSION,
    };

    commands::sync_mutation(
        &adapter,
        SESSION,
        "session.reset",
        json!({ "width": 64, "height": 64 }),
        false,
    )?;

    let import_reply = commands::sync_mutation(
        &adapter,
        SESSION,
        "script.run",
        json!({
            "code": include_str!("../scripts/glb.js"),
            "params": { "action": "import", "path": glb.display().to_string() },
        }),
        true,
    )?;
    let mut import_result = commands::script_result(import_reply)?;
    if import_result.get("action").and_then(Value::as_str) != Some("import")
        || import_result
            .get("parts")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty)
    {
        return Err(protocol_error(
            "Fresh GLB reopen did not return imported parts",
        ));
    }
    if let Some(object) = import_result.as_object_mut() {
        object.insert("path".into(), json!(input_report_path));
        object.insert("path_kind".into(), json!(input_path_kind));
    }

    let inspection_before = commands::inspect_scene(&adapter, SESSION)?;
    if inspection_before.get("complete").and_then(Value::as_bool) != Some(true)
        || inspection_before
            .get("duplicate_ids")
            .and_then(Value::as_array)
            .is_none_or(|ids| !ids.is_empty())
        || inspection_before
            .get("parts")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty)
    {
        return Err(verification_error(
            "REOPEN_VERIFICATION_FAILED",
            "Fresh-session GLB reopen inspection was incomplete, empty or had duplicate IDs",
        )
        .details(json!({ "inspection": inspection_before })));
    }
    let fingerprint_before = commands::start_fingerprint(&adapter, SESSION, &inspection_before)?;

    let mut studio_params = Map::new();
    studio_params.insert("action".into(), json!("capture"));
    studio_params.insert("glb".into(), json!(script_glb.display().to_string()));
    studio_params.insert("out_dir".into(), json!(work_renders.display().to_string()));
    studio_params.insert("resolution".into(), json!(resolution));
    studio_params.insert("samples".into(), json!(samples));
    studio_params.insert("seed".into(), json!(seed));
    if let Some(target) = &request.target {
        studio_params.insert("target".into(), json!(target));
    }
    let capture_reply = commands::sync_mutation(
        &adapter,
        SESSION,
        "script.run",
        json!({
            "code": include_str!("../scripts/studio.js"),
            "root": work.path().display().to_string(),
            "params": Value::Object(studio_params),
        }),
        true,
    )?;
    let capture = commands::script_result(capture_reply)?;
    let capture_object = capture
        .as_object()
        .ok_or_else(|| protocol_error("Studio capture result is not an object"))?;
    if capture_object.get("schema").and_then(Value::as_str) != Some(STUDIO_CAPTURE_SCHEMA) {
        return Err(protocol_error(
            "Studio capture did not return the bk.studio.capture/1 contract",
        ));
    }
    let captured_contract = capture_object.get("asset_contract").ok_or_else(|| {
        protocol_error("Studio capture did not return its raw GLB asset contract")
    })?;
    if captured_contract != &expected_contract {
        return Err(verification_error(
            "GLB_CONTRACT_MISMATCH",
            "Studio capture raw GLB contract differs from the pre-import contract",
        )
        .details(json!({
            "expected_contract": expected_contract,
            "captured_contract": captured_contract,
        })));
    }
    let target = capture_object
        .get("target")
        .and_then(Value::as_object)
        .ok_or_else(|| protocol_error("Studio capture result has no target object"))?;
    let target_id = target
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| {
            verification_error(
                "TARGET_MISMATCH",
                "Studio capture returned no locked target id",
            )
        })?
        .to_string();
    if let Some(requested_target) = &request.target {
        if requested_target != &target_id {
            return Err(verification_error(
                "TARGET_MISMATCH",
                format!("Studio capture targeted '{target_id}', expected '{requested_target}'"),
            ));
        }
    }

    let inspection_after = commands::inspect_scene(&adapter, SESSION)?;
    let fingerprint_after = commands::start_fingerprint(&adapter, SESSION, &inspection_after)?;
    let inspection_unchanged = inspection_before == inspection_after;
    let scene_before = fingerprint_before
        .get("scene")
        .cloned()
        .unwrap_or(Value::Null);
    let scene_after = fingerprint_after
        .get("scene")
        .cloned()
        .unwrap_or(Value::Null);
    let scene_fingerprint_unchanged = scene_before == scene_after;
    if !inspection_unchanged || !scene_fingerprint_unchanged {
        return Err(verification_error(
            "SCENE_NOT_RESTORED",
            "Reopened GLB scene differs from its baseline after studio capture cleanup",
        )
        .details(json!({
            "inspection_unchanged": inspection_unchanged,
            "scene_fingerprint_unchanged": scene_fingerprint_unchanged,
            "inspection_before": inspection_before,
            "inspection_after": inspection_after,
            "scene_before": scene_before,
            "scene_after": scene_after,
        })));
    }

    let locked = validate_capture_spec(&capture, resolution, samples, seed, &target_id)?;
    let variants = capture
        .get("variants")
        .and_then(Value::as_array)
        .expect("validated studio variants");
    let variant_primary = require_variant(
        variants,
        0,
        "primary",
        &work_renders.join("product-closeup.png"),
    )?;
    let variant_a = require_variant(
        variants,
        1,
        "material_a",
        &work_renders.join("material-a.png"),
    )?;
    let variant_b = require_variant(
        variants,
        2,
        "material_b",
        &work_renders.join("material-b.png"),
    )?;
    let variant_control = require_variant(
        variants,
        3,
        "material_control",
        &work_renders.join("material-control.png"),
    )?;
    for (variant, label) in [
        (variant_primary, "primary"),
        (variant_a, "material_a"),
        (variant_b, "material_b"),
        (variant_control, "material_control"),
    ] {
        check_render_reply(variant, label, resolution, samples)?;
    }
    validate_materials(&capture, variants)?;
    let opacity_evidence =
        validate_target_opacity(&capture, &glb, &expected_contract, &glb_document)?;
    validate_aux_render_report(
        &capture,
        "mask",
        &work_renders.join("product-closeup-mask.png"),
        resolution,
        samples,
        "target mask",
    )?;
    validate_aux_render_report(
        &capture,
        "target_only_mask",
        &work_renders.join("product-closeup-target-only-mask.png"),
        resolution,
        samples,
        "target-only mask",
    )?;
    validate_aux_render_report(
        &capture,
        "no_target",
        &work_renders.join("product-closeup-no-target.png"),
        resolution,
        samples,
        "target-removed reference",
    )?;

    let primary_png = decode_png(&work_renders.join("product-closeup.png"))?;
    let mask_png = decode_png(&work_renders.join("product-closeup-mask.png"))?;
    let target_only_png = decode_png(&work_renders.join("product-closeup-target-only-mask.png"))?;
    let no_target_png = decode_png(&work_renders.join("product-closeup-no-target.png"))?;
    let a_png = decode_png(&work_renders.join("material-a.png"))?;
    let b_png = decode_png(&work_renders.join("material-b.png"))?;
    let control_png = decode_png(&work_renders.join("material-control.png"))?;
    for (label, image) in [
        ("primary", &primary_png),
        ("mask", &mask_png),
        ("target_only_mask", &target_only_png),
        ("no_target", &no_target_png),
        ("material_a", &a_png),
        ("material_b", &b_png),
        ("material_control", &control_png),
    ] {
        if image.width != resolution || image.height != resolution {
            return Err(verification_error(
                "RENDER_DIMENSION_MISMATCH",
                format!(
                    "Studio {label} image is {}x{}, expected {resolution}x{resolution}",
                    image.width, image.height
                ),
            ));
        }
    }

    let primary_stats = analyze_image(&primary_png, resolution)?;
    let mask_stats = analyze_image(&mask_png, resolution)?;
    let target_only_stats = analyze_image(&target_only_png, resolution)?;
    let no_target_stats = analyze_image(&no_target_png, resolution)?;
    let a_stats = analyze_image(&a_png, resolution)?;
    let b_stats = analyze_image(&b_png, resolution)?;
    let control_stats = analyze_image(&control_png, resolution)?;
    if !primary_stats.non_empty
        || !a_stats.non_empty
        || !b_stats.non_empty
        || !control_stats.non_empty
    {
        let empty: Vec<&str> = [
            ("primary", primary_stats.non_empty),
            ("material_a", a_stats.non_empty),
            ("material_b", b_stats.non_empty),
            ("material_control", control_stats.non_empty),
        ]
        .into_iter()
        .filter_map(|(label, ok)| (!ok).then_some(label))
        .collect();
        return Err(verification_error(
            "EMPTY_RENDER",
            format!("Decoded studio renders failed non-empty checks: {}", empty.join(", ")),
        )
        .details(json!({
            "primary": image_stats_json("renders/product-closeup.png", &primary_png, &primary_stats, &Value::Null),
            "material_a": image_stats_json("renders/material-a.png", &a_png, &a_stats, &Value::Null),
            "material_b": image_stats_json("renders/material-b.png", &b_png, &b_stats, &Value::Null),
            "material_control": image_stats_json("renders/material-control.png", &control_png, &control_stats, &Value::Null),
        })));
    }

    let mask = analyze_mask(&mask_png, resolution);
    let target_only = analyze_mask(&target_only_png, resolution);
    let primary_region = primary_region_stats(&primary_png, &primary_stats, &mask);
    let region_differs = primary_region
        .get("differs_from_background_fraction")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let region_luma_std = primary_region
        .get("luma_std")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let region_colors = primary_region
        .get("distinct_colors")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let visible_ratio = if target_only.pixels > 0 {
        mask.pixels as f64 / target_only.pixels as f64
    } else {
        0.0
    };
    let occlusion_ratio = (1.0 - visible_ratio).clamp(0.0, 1.0);
    let visibility_ratio_met = visibility_ratio_policy_met(mask.pixels, target_only.pixels);
    if !mask.valid || !target_only.valid || mask.pixels == 0 || target_only.pixels == 0 {
        return Err(verification_error(
            "TARGET_NOT_VISIBLE",
            format!("Decoded target visibility masks failed for target '{target_id}'"),
        )
        .details(json!({
            "visible_mask": {
                "pixels": mask.pixels,
                "coverage": mask.coverage,
                "bbox": mask.bbox,
                "centroid": mask.centroid,
                "margins": mask.margins,
                "clipped": mask.clipped,
                "centered": mask.centered,
                "valid": mask.valid,
            },
            "target_only_mask": {
                "pixels": target_only.pixels,
                "coverage": target_only.coverage,
                "bbox": target_only.bbox,
                "centroid": target_only.centroid,
                "margins": target_only.margins,
                "clipped": target_only.clipped,
                "centered": target_only.centered,
                "valid": target_only.valid,
            },
            "visible_ratio": visible_ratio,
            "occlusion_ratio": occlusion_ratio,
        })));
    }
    if !visibility_ratio_met {
        return Err(verification_error(
            "TARGET_OCCLUDED",
            format!(
                "Visible target pixels {} of {} isolated target pixels are below the {:.0}% visibility floor",
                mask.pixels,
                target_only.pixels,
                MIN_VISIBLE_TARGET_FRACTION * 100.0
            ),
        )
        .details(json!({
            "visible_pixels": mask.pixels,
            "target_only_pixels": target_only.pixels,
            "visible_ratio": visible_ratio,
            "occlusion_ratio": occlusion_ratio,
            "minimum_visible_ratio": MIN_VISIBLE_TARGET_FRACTION,
        })));
    }

    let contribution = compare_target_contribution(&primary_png, &no_target_png, &mask);
    let contribution_met = target_contribution_policy_met(&contribution);
    if !contribution_met {
        return Err(verification_error(
            "TARGET_NO_CONTRIBUTION",
            format!(
                "Primary image does not show sufficient target contribution for target '{target_id}'"
            ),
        )
        .details(json!({
            "contribution": contribution_json(&contribution),
            "visible_pixels": mask.pixels,
            "target_only_pixels": target_only.pixels,
            "visible_ratio": visible_ratio,
            "occlusion_ratio": occlusion_ratio,
        })));
    }
    let low_luma_variance = region_luma_std < LUMINANCE_VARIANCE_DIAGNOSTIC;

    let control_comparison = compare_pairs(&a_png, &control_png, &mask);
    let control_exact = a_png.sha256 == control_png.sha256
        && control_comparison.changed_pixels == 0
        && control_comparison.max_channel_delta == 0;
    if !control_exact {
        return Err(verification_error(
            "CONTROL_MISMATCH",
            "Same-material control render differs from material A",
        )
        .details(json!({
            "sha256_equal": a_png.sha256 == control_png.sha256,
            "comparison": pair_comparison_json(&control_comparison),
        })));
    }

    let a_vs_b = compare_pairs(&a_png, &b_png, &mask);
    let a_vs_primary = compare_pairs(&primary_png, &a_png, &mask);
    let b_vs_primary = compare_pairs(&primary_png, &b_png, &mask);
    let region_a = region_mean_rgb(&a_png, &mask);
    let region_b = region_mean_rgb(&b_png, &mask);
    let region_primary = region_mean_rgb(&primary_png, &mask);
    let distance_a_b = color_distance(region_a, region_b);
    let single_visible_mesh = capture
        .get("scene")
        .and_then(|scene| scene.get("visible_mesh_objects"))
        .and_then(Value::as_array)
        .is_some_and(|objects| objects.len() == 1);
    let minimum_changed = minimum_material_changed_pixels(mask.pixels);
    let inside_half_met =
        mask.pixels > 0 && a_vs_b.inside_mask_changed.saturating_mul(2) >= mask.pixels;
    let inside_significant_met = a_vs_b.inside_mask_significant >= minimum_changed;
    let materials_differ =
        a_png.sha256 != b_png.sha256 && material_change_policy_met(&a_vs_b, distance_a_b);
    if !materials_differ {
        return Err(verification_error(
            "MATERIAL_COMPARISON_FAILED",
            "Controlled material A and B renders do not meet the target-mask change threshold",
        )
        .details(json!({
            "minimum_changed_pixels": minimum_changed,
            "mask_pixels": mask.pixels,
            "inside_target_mask_changed": a_vs_b.inside_mask_changed,
            "inside_target_mask_half_met": inside_half_met,
            "inside_target_mask_significant": a_vs_b.inside_mask_significant,
            "inside_target_mask_significant_met": inside_significant_met,
            "region_mean_rgb": { "a": region_a, "b": region_b, "primary": region_primary },
            "region_color_distance": distance_a_b,
            "comparison": pair_comparison_json(&a_vs_b),
        })));
    }
    if single_visible_mesh && a_vs_b.outside_dilated_changed != 0 {
        return Err(verification_error(
            "MATERIAL_CHANGE_NOT_LOCALIZED",
            "Material comparison changed pixels outside the target region for a single-mesh scene",
        )
        .details(json!({
            "outside_dilated_target_mask_changed": a_vs_b.outside_dilated_changed,
            "dilation_radius_px": DILATE_RADIUS,
            "comparison": pair_comparison_json(&a_vs_b),
        })));
    }

    let (input_sha_after, input_bytes_after) = hash_file(&glb)?;
    if input_sha_after != input_sha_before || input_bytes_after != input_bytes_before {
        return Err(verification_error(
            "SOURCE_CHANGED",
            format!(
                "Source GLB changed during studio capture: {}",
                glb.display()
            ),
        )
        .details(json!({
            "sha256_before": input_sha_before,
            "sha256_after": input_sha_after,
            "bytes_before": input_bytes_before,
            "bytes_after": input_bytes_after,
        })));
    }

    let locked_sha = sha256_json(&locked);
    let material_a = capture["materials"]["a"].clone();
    let material_b = capture["materials"]["b"].clone();
    let material_a_sha = sha256_json(&material_a);
    let material_b_sha = sha256_json(&material_b);
    let primary_render_meta = render_meta(variant_primary)?;
    let a_render_meta = render_meta(variant_a)?;
    let b_render_meta = render_meta(variant_b)?;
    let control_render_meta = render_meta(variant_control)?;
    let scene_fingerprint_sha = sha256_json(&scene_before);

    let output_entries = json!({
        "primary": image_stats_json("renders/product-closeup.png", &primary_png, &primary_stats, &primary_render_meta),
        "target_mask": image_stats_json("renders/product-closeup-mask.png", &mask_png, &mask_stats, &capture["mask"]["render"]),
        "target_only_mask": image_stats_json("renders/product-closeup-target-only-mask.png", &target_only_png, &target_only_stats, &capture["target_only_mask"]["render"]),
        "no_target_reference": image_stats_json("renders/product-closeup-no-target.png", &no_target_png, &no_target_stats, &capture["no_target"]["render"]),
        "material_a": image_stats_json("renders/material-a.png", &a_png, &a_stats, &a_render_meta),
        "material_b": image_stats_json("renders/material-b.png", &b_png, &b_stats, &b_render_meta),
        "material_control": image_stats_json("renders/material-control.png", &control_png, &control_stats, &control_render_meta),
    });

    let target_visibility = json!({
        "visible": true,
        "decoded": true,
        "mask_path": "renders/product-closeup-mask.png",
        "target_only_mask_path": "renders/product-closeup-target-only-mask.png",
        "no_target_reference_path": "renders/product-closeup-no-target.png",
        "mask_luma_threshold": MASK_LUMA_THRESHOLD,
        "visible_pixels": mask.pixels,
        "mask_pixels": mask.pixels,
        "target_only_pixels": target_only.pixels,
        "visible_ratio": visible_ratio,
        "occlusion_ratio": occlusion_ratio,
        "minimum_visible_ratio": MIN_VISIBLE_TARGET_FRACTION,
        "coverage_ratio": mask.coverage,
        "target_only_coverage_ratio": target_only.coverage,
        "bbox_px": mask.bbox,
        "target_only_bbox_px": target_only.bbox,
        "margins_px": { "left": mask.margins.map(|m| m[0]), "top": mask.margins.map(|m| m[1]), "right": mask.margins.map(|m| m[2]), "bottom": mask.margins.map(|m| m[3]) },
        "target_only_margins_px": { "left": target_only.margins.map(|m| m[0]), "top": target_only.margins.map(|m| m[1]), "right": target_only.margins.map(|m| m[2]), "bottom": target_only.margins.map(|m| m[3]) },
        "centroid_px": mask.centroid,
        "target_only_centroid_px": target_only.centroid,
        "clipped": mask.clipped,
        "centered": mask.centered,
        "target_only_clipped": target_only.clipped,
        "target_only_centered": target_only.centered,
        "primary_region": primary_region,
        "contribution": contribution_json(&contribution),
        "diagnostics": {
            "luma_std_threshold": LUMINANCE_VARIANCE_DIAGNOSTIC,
            "low_luma_variance": low_luma_variance,
            "luma_std": region_luma_std,
            "distinct_colors": region_colors,
            "differs_from_background_fraction": region_differs,
        },
        "checks": {
            "mask_valid": mask.valid,
            "mask_not_clipped": !mask.clipped,
            "mask_centered": mask.centered,
            "target_only_mask_valid": target_only.valid,
            "target_only_mask_not_clipped": !target_only.clipped,
            "target_only_mask_centered": target_only.centered,
            "visible_ratio_met": visibility_ratio_met,
            "target_contribution_met": contribution_met,
            "primary_region_has_content": contribution_met,
        },
    });

    let material_evidence = json!({
        "source_material": {
            "baseline": capture["materials"]["source"]["baseline"],
            "restored": capture["materials"]["source"]["restored"],
            "restored_to_baseline": capture["materials"]["source"]["baseline"] == capture["materials"]["source"]["restored"],
        },
        "controlled_materials": { "a": material_a, "b": material_b },
        "controlled_material_sha256": { "a": material_a_sha, "b": material_b_sha },
        "locked_parameters_sha256": locked_sha,
        "params_identical_except_material": true,
        "same_material_control": {
            "material": capture["materials"]["a"]["name"],
            "identical_to_material_a": true,
            "sha256_equal": a_png.sha256 == control_png.sha256,
            "material_a_sha256": a_png.sha256,
            "control_sha256": control_png.sha256,
            "comparison": pair_comparison_json(&control_comparison),
        },
        "material_a_vs_b": {
            "identical": false,
            "minimum_changed_pixels": minimum_changed,
            "mask_pixels": mask.pixels,
            "inside_target_mask_half_met": inside_half_met,
            "inside_target_mask_significant": a_vs_b.inside_mask_significant,
            "inside_target_mask_significant_met": inside_significant_met,
            "thresholds": {
                "inside_target_mask_changed_fraction": 0.5,
                "inside_target_mask_significant_pixels": minimum_changed,
                "global_significant_pixels": minimum_changed,
                "mean_channel_delta": 2.0,
                "region_color_distance": 20.0,
            },
            "region_mean_rgb": { "a": region_a, "b": region_b },
            "region_color_distance": distance_a_b,
            "a_red_minus_b_red": region_a[0] - region_b[0],
            "b_blue_minus_a_blue": region_b[2] - region_a[2],
            "inside_target_mask_fraction": if mask.pixels > 0 { a_vs_b.inside_mask_changed as f64 / mask.pixels as f64 } else { 0.0 },
            "single_visible_mesh": single_visible_mesh,
            "localized_to_target": if single_visible_mesh { json!(a_vs_b.outside_dilated_changed == 0) } else { Value::Null },
            "dilation_radius_px": DILATE_RADIUS,
            "comparison": pair_comparison_json(&a_vs_b),
        },
        "primary_vs_material_a": pair_comparison_json(&a_vs_primary),
        "primary_vs_material_b": pair_comparison_json(&b_vs_primary),
        "non_empty": {
            "primary": primary_stats.non_empty,
            "target_mask": mask_stats.non_empty,
            "target_only_mask": target_only_stats.non_empty,
            "no_target_reference": no_target_stats.non_empty,
            "material_a": a_stats.non_empty,
            "material_b": b_stats.non_empty,
            "material_control": control_stats.non_empty,
        },
    });

    let isolation = json!({
        "fresh_isolated_runtime": true,
        "fresh_session": true,
        "session_closed": true,
        "source_glb_read_only": true,
        "source_glb_unchanged": true,
        "source_glb_sha256_before": input_sha_before,
        "source_glb_sha256_after": input_sha_after,
        "scene_restored": true,
        "inspection_unchanged": inspection_unchanged,
        "scene_fingerprint_unchanged": scene_fingerprint_unchanged,
        "scene_fingerprint_sha256": scene_fingerprint_sha,
        "studio_cleanup": capture["cleanup"],
        "outputs_fresh": true,
    });

    let evidence = json!({
        "schema": STUDIO_SCHEMA,
        "method": "controlled_cycles_cpu_studio_capture",
        "runtime": {
            "version": version,
            "expected_version": EXPECTED_BA_VERSION,
            "engine": "CYCLES",
            "device": "CPU",
            "scene_build": "reopened_final_glb",
        },
        "evidence_path": "renders/product-closeup.json",
        "input": {
            "path": input_report_path,
            "path_kind": input_path_kind,
            "sha256": input_sha_before,
            "bytes": input_bytes_before,
            "sha256_after": input_sha_after,
            "bytes_after": input_bytes_after,
            "unchanged": true,
        },
        "reopen": {
            "fresh_session": true,
            "isolated_runtime": true,
            "session": SESSION,
            "import": import_result,
            "inspection": inspection_before,
        },
        "target": target,
        "asset_contract": expected_contract,
        "culling": capture["culling"].clone(),
        "opacity": opacity_evidence,
        "locked": {
            "schema": STUDIO_LOCKED_SCHEMA,
            "sha256": locked_sha,
            "identical_across_variants": true,
            "parameters": locked,
            "mask_camera_render_and_color_equal": true,
            "target_only_mask_and_no_target_locks_verified": true,
        },
        "render": {
            "resolution": resolution,
            "samples": samples,
            "seed": seed,
            "engine": "CYCLES",
            "device": "CPU",
            "exposure": locked["color_management"]["exposure"],
            "color_management": locked["color_management"],
            "camera": locked["camera"],
            "lights": locked["lights"],
            "world": locked["world"],
            "scene_unit_scale_length": locked["scene"]["unit_scale_length"],
        },
        "outputs": output_entries,
        "target_visibility": target_visibility,
        "material_evidence": material_evidence,
        "isolation": isolation,
        "checks": {
            "input_digest_bound": true,
            "fresh_glb_reopen": true,
            "raw_glb_contract_verified": true,
            "backface_culling_faithful": true,
            "locked_camera_and_rig": true,
            "locked_params_identical_across_variants": true,
            "renders_non_empty": true,
            "target_visible": true,
            "target_visible_fraction": true,
            "target_contribution": true,
            "control_matches_material": true,
            "materials_differ": true,
            "target_and_scene_opaque": true,
            "material_change_on_target": true,
            "material_change_half_mask": true,
            "material_change_localized_to_target": if single_visible_mesh { json!(true) } else { Value::Null },
            "source_unchanged": true,
            "scene_restored": true,
            "outputs_fresh": true,
        },
    });

    publish_outputs(
        &out_root,
        &renders_dir,
        &work_renders,
        &[
            ("product-closeup.png", "renders/product-closeup.png"),
            (
                "product-closeup-mask.png",
                "renders/product-closeup-mask.png",
            ),
            (
                "product-closeup-target-only-mask.png",
                "renders/product-closeup-target-only-mask.png",
            ),
            (
                "product-closeup-no-target.png",
                "renders/product-closeup-no-target.png",
            ),
            ("material-a.png", "renders/material-a.png"),
            ("material-b.png", "renders/material-b.png"),
            ("material-control.png", "renders/material-control.png"),
        ],
        &evidence,
    )?;
    Ok(evidence)
}

fn publish_outputs(
    out_root: &Path,
    renders_dir: &Path,
    work_renders: &Path,
    render_files: &[(&str, &str)],
    evidence: &Value,
) -> Result<(), BkError> {
    fs::create_dir_all(out_root).map_err(|err| {
        io_error(format!(
            "Could not create studio output root {}: {err}",
            out_root.display()
        ))
    })?;
    if let Ok(metadata) = fs::symlink_metadata(renders_dir) {
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(BkError::state(
                "OUTPUT_EXISTS",
                format!(
                    "Studio renders path is not a plain directory: {}",
                    renders_dir.display()
                ),
            ));
        }
    } else {
        fs::create_dir_all(renders_dir).map_err(|err| {
            io_error(format!(
                "Could not create studio renders directory {}: {err}",
                renders_dir.display()
            ))
        })?;
    }
    let mut created: Vec<PathBuf> = Vec::new();
    let write_new =
        |path: &Path, bytes: &[u8], created: &mut Vec<PathBuf>| -> Result<(), BkError> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .map_err(|err| {
                    let code = if err.kind() == std::io::ErrorKind::AlreadyExists {
                        "OUTPUT_EXISTS"
                    } else {
                        "IO_ERROR"
                    };
                    BkError::new(
                        code,
                        format!("Could not create studio output {}: {err}", path.display()),
                        if code == "OUTPUT_EXISTS" {
                            EXIT_STATE
                        } else {
                            EXIT_ERROR
                        },
                    )
                })?;
            created.push(path.to_path_buf());
            file.write_all(bytes).map_err(|err| {
                io_error(format!(
                    "Could not write studio output {}: {err}",
                    path.display()
                ))
            })?;
            file.flush().map_err(|err| {
                io_error(format!(
                    "Could not flush studio output {}: {err}",
                    path.display()
                ))
            })?;
            Ok(())
        };

    for (name, _relative_path) in render_files {
        let source = work_renders.join(name);
        let bytes = match fs::read(&source) {
            Ok(bytes) => bytes,
            Err(err) => {
                for path in &created {
                    let _ = fs::remove_file(path);
                }
                return Err(io_error(format!(
                    "Could not read studio work render {}: {err}",
                    source.display()
                )));
            }
        };
        if let Err(err) = write_new(&renders_dir.join(name), &bytes, &mut created) {
            for path in &created {
                let _ = fs::remove_file(path);
            }
            return Err(err);
        }
    }
    let evidence_path = renders_dir.join("product-closeup.json");
    let mut evidence_bytes = serde_json::to_vec_pretty(evidence)
        .map_err(|err| io_error(format!("Could not serialize studio evidence: {err}")))?;
    evidence_bytes.push(b'\n');
    if let Err(err) = write_new(&evidence_path, &evidence_bytes, &mut created) {
        for path in &created {
            let _ = fs::remove_file(path);
        }
        return Err(err);
    }
    Ok(())
}

pub(crate) fn hash_file(path: &Path) -> Result<(String, u64), BkError> {
    let bytes = fs::read(path)
        .map_err(|err| io_error(format!("Could not read {}: {err}", path.display())))?;
    Ok((sha256_hex(&bytes), bytes.len() as u64))
}

fn sha256_json(value: &Value) -> String {
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    sha256_hex(&bytes)
}

// Compact in-module SHA-256 (no new dependencies; same digest as sha256sum).
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    let (blocks, _) = padded.as_chunks::<64>();
    for block in blocks {
        let mut w = [0u32; 64];
        let (words, _) = block.as_chunks::<4>();
        for (index, word) in words.iter().take(16).enumerate() {
            w[index] = u32::from_be_bytes(*word);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[index])
                .wrapping_add(w[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }
    let mut out = String::with_capacity(64);
    for word in state {
        out.push_str(&format!("{word:08x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn dilate_mask_covers_radius_without_wrapping_rows() {
        let mut mask = vec![false; 25];
        mask[7] = true;
        let dilated = dilate_mask(&mask, 5, 5, 1);
        let expected = [
            false, true, true, true, false, false, true, true, true, false, false, true, true,
            true, false, false, false, false, false, false, false, false, false, false, false,
        ];
        assert_eq!(dilated, expected.to_vec());
    }

    fn pair(
        mask_pixels: u64,
        inside_mask_changed: u64,
        inside_mask_significant: u64,
        changed_significant: u64,
    ) -> PairComparison {
        PairComparison {
            total_pixels: 1000,
            mask_pixels,
            changed_pixels: changed_significant,
            changed_significant,
            inside_mask_changed,
            inside_mask_significant,
            outside_mask_changed: 0,
            outside_dilated_changed: 0,
            outside_dilated_significant: 0,
            max_channel_delta: 255,
            mean_channel_delta: 2.0,
        }
    }

    #[test]
    fn half_mask_material_change_threshold_is_enforced() {
        let passes = pair(400, 200, 100, 100);
        assert!(material_change_policy_met(&passes, 20.0));
        let half_minus_one = pair(400, 199, 100, 100);
        assert!(!material_change_policy_met(&half_minus_one, 20.0));
        let inside_significant_low = pair(400, 400, 99, 400);
        assert!(!material_change_policy_met(&inside_significant_low, 20.0));
        let outside_only = pair(400, 0, 0, 400);
        assert!(!material_change_policy_met(&outside_only, 20.0));
        assert!(!material_change_policy_met(&pair(0, 0, 0, 0), 100.0));
        let low_distance = pair(400, 400, 400, 400);
        assert!(!material_change_policy_met(&low_distance, 19.99));
    }

    #[test]
    fn glb_material_opacity_reasons_reject_transparency_cutout_and_transmission() {
        let opaque = json!({
            "name": "Opaque",
            "alphaMode": "OPAQUE",
            "pbrMetallicRoughness": { "baseColorFactor": [1.0, 1.0, 1.0, 1.0] },
            "extensions": {
                "KHR_materials_clearcoat": { "clearcoatFactor": 1.0 }
            }
        });
        assert!(glb_material_opacity_reasons(&opaque).is_empty());

        let blend = json!({
            "name": "Blend",
            "alphaMode": "BLEND",
            "pbrMetallicRoughness": { "baseColorFactor": [1.0, 1.0, 1.0, 0.0] }
        });
        let blend_reasons = glb_material_opacity_reasons(&blend);
        assert!(blend_reasons.iter().any(|reason| reason.contains("BLEND")));
        assert!(blend_reasons
            .iter()
            .any(|reason| reason.contains("alpha 0")));

        let mask = json!({ "name": "Mask", "alphaMode": "MASK", "alphaCutoff": 0.5 });
        assert!(glb_material_opacity_reasons(&mask)
            .iter()
            .any(|reason| reason.contains("MASK")));

        let transmission = json!({
            "name": "Glass",
            "extensions": {
                "KHR_materials_transmission": { "transmissionFactor": 0.9 }
            }
        });
        assert!(glb_material_opacity_reasons(&transmission)
            .iter()
            .any(|reason| reason.contains("transmissionFactor=0.9")));

        let tex_transmission = json!({
            "name": "TexGlass",
            "extensions": {
                "KHR_materials_transmission": { "transmissionTexture": { "index": 0 } }
            }
        });
        assert!(glb_material_opacity_reasons(&tex_transmission)
            .iter()
            .any(|reason| reason.contains("transmissionTexture")));

        let volume = json!({
            "name": "Volume",
            "extensions": { "KHR_materials_volume": { "thicknessFactor": 1.0 } }
        });
        assert!(glb_material_opacity_reasons(&volume)
            .iter()
            .any(|reason| reason.contains("KHR_materials_volume")));
    }

    #[test]
    fn parse_glb_json_reads_padded_json_chunk() {
        let document = json!({
            "asset": { "version": "2.0" },
            "materials": [{ "name": "Opaque" }]
        });
        let mut body = serde_json::to_vec(&document).unwrap();
        while !body.len().is_multiple_of(4) {
            body.push(b' ');
        }
        let total = 12 + 8 + body.len();
        let mut glb = Vec::new();
        glb.extend_from_slice(&0x4654_6c67u32.to_le_bytes());
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&(total as u32).to_le_bytes());
        glb.extend_from_slice(&(body.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4e4f_534au32.to_le_bytes());
        glb.extend_from_slice(&body);
        assert_eq!(parse_glb_json(&glb).unwrap(), document);
        assert!(parse_glb_json(&glb[..12]).is_err());
    }

    fn test_glb(document: &Value) -> Vec<u8> {
        let mut body = serde_json::to_vec(document).unwrap();
        while !body.len().is_multiple_of(4) {
            body.push(b' ');
        }
        let total = 12 + 8 + body.len();
        let mut glb = Vec::new();
        glb.extend_from_slice(&0x4654_6c67u32.to_le_bytes());
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&(total as u32).to_le_bytes());
        glb.extend_from_slice(&(body.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4e4f_534au32.to_le_bytes());
        glb.extend_from_slice(&body);
        glb
    }

    fn contract_document(
        target_material: Option<u64>,
        env_material: Option<u64>,
        materials: Vec<Value>,
    ) -> Value {
        let mut target_primitive = json!({
            "attributes": { "POSITION": 0 },
            "indices": 1
        });
        if let Some(material) = target_material {
            target_primitive["material"] = json!(material);
        }
        let mut env_primitive = json!({
            "attributes": { "POSITION": 0 },
            "indices": 1
        });
        if let Some(material) = env_material {
            env_primitive["material"] = json!(material);
        }
        json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0, 1] }],
            "nodes": [
                { "name": "Target", "mesh": 0, "extras": { "bk_id": "target" } },
                { "name": "Env", "mesh": 1, "extras": { "bk_id": "env" } }
            ],
            "meshes": [
                { "primitives": [target_primitive] },
                { "primitives": [env_primitive] }
            ],
            "materials": materials,
            "accessors": [{ "count": 4 }, { "count": 6 }],
            "buffers": []
        })
    }

    fn opaque_materials() -> Vec<Value> {
        vec![
            json!({ "name": "TargetMat", "alphaMode": "OPAQUE", "doubleSided": false }),
            json!({ "name": "EnvMat", "alphaMode": "OPAQUE", "doubleSided": true }),
            json!({ "name": "OccluderMat", "alphaMode": "MASK", "alphaCutoff": 0.5 }),
            json!({
                "name": "UnusedTransparent",
                "alphaMode": "BLEND",
                "pbrMetallicRoughness": { "baseColorFactor": [1.0, 1.0, 1.0, 0.0] }
            }),
        ]
    }

    fn material_finding(document: &Value, node: &Value, slot_index: usize) -> Value {
        let slots = node["slots"].as_array().unwrap();
        if slots.is_empty() {
            return json!({
                "material_index": 0,
                "name": Value::Null,
                "opaque": true,
                "raw_material_index": Value::Null,
                "double_sided": false,
                "default_surface": true
            });
        }
        let slot = &slots[slot_index];
        let raw_index = slot["material_index"].as_u64();
        let name = raw_index
            .and_then(|index| document["materials"].get(index as usize))
            .and_then(|material| material.get("name"))
            .cloned()
            .unwrap_or(Value::Null);
        json!({
            "material_index": slot_index,
            "name": name,
            "opaque": true,
            "raw_material_index": raw_index,
            "double_sided": slot["double_sided"].as_bool().unwrap_or(false),
            "default_surface": raw_index.is_none()
        })
    }

    fn capture_for_contract(contract: &Value, document: &Value) -> Value {
        let nodes = contract["nodes"].as_array().unwrap();
        let target = nodes
            .iter()
            .find(|node| node["bk_id"].as_str() == Some("target"))
            .unwrap();
        let mut target_material = material_finding(document, target, 0);
        target_material["object_id"] = json!("target");
        let mut visible = Vec::new();
        for node in nodes {
            let id = node["bk_id"].as_str().unwrap();
            let mut finding = material_finding(document, node, 0);
            finding["object_id"] = json!(id);
            finding["object"] = json!(id);
            visible.push(finding);
        }
        json!({
            "target": {
                "id": "target",
                "opaque": true,
                "opacity_policy": "opaque_only",
                "used_materials": [target_material]
            },
            "opacity": {
                "policy": "opaque_only",
                "target_opaque": true,
                "scene_visible_opaque": true,
                "visible_materials_checked": visible.len(),
                "visible_materials": visible
            }
        })
    }

    #[test]
    fn raw_glb_opacity_gate_checks_target_and_visible_scene_materials() {
        let path = Path::new("/tmp/opaque-guard.glb");

        let valid_document = contract_document(Some(0), Some(1), opaque_materials());
        let valid_glb = test_glb(&valid_document);
        let (valid_parsed, valid_contract) = validate_glb_source(&valid_glb, path).unwrap();
        let ok_capture = capture_for_contract(&valid_contract, &valid_parsed);
        let report =
            validate_target_opacity(&ok_capture, path, &valid_contract, &valid_parsed).unwrap();
        let raw_materials = report["raw_glb_materials"].as_array().unwrap();
        assert_eq!(raw_materials.len(), 2);
        assert_eq!(
            raw_materials[0]["scopes"],
            json!(["target", "visible_scene"])
        );
        assert_eq!(raw_materials[1]["material_index"], json!(1));
        assert_eq!(raw_materials[1]["scopes"], json!(["visible_scene"]));

        let mut mismatched = ok_capture.clone();
        mismatched["opacity"]["visible_materials"][1]["raw_material_index"] = json!(0);
        let err =
            validate_target_opacity(&mismatched, path, &valid_contract, &valid_parsed).unwrap_err();
        assert_eq!(err.code, "SCENE_NOT_OPAQUE");
        assert!(err.message.contains("primitive slot"));

        let scene_document = contract_document(Some(0), Some(2), opaque_materials());
        let scene_glb = test_glb(&scene_document);
        let (document, contract) = validate_glb_source(&scene_glb, path).unwrap();
        let scene_cutout = capture_for_contract(&contract, &document);
        let err = validate_target_opacity(&scene_cutout, path, &contract, &document).unwrap_err();
        assert_eq!(err.code, "SCENE_NOT_OPAQUE");
        assert!(err.message.contains("alphaMode MASK"));

        let target_document = contract_document(Some(2), Some(1), opaque_materials());
        let target_glb = test_glb(&target_document);
        let (document, contract) = validate_glb_source(&target_glb, path).unwrap();
        let target_cutout = capture_for_contract(&contract, &document);
        let err = validate_target_opacity(&target_cutout, path, &contract, &document).unwrap_err();
        assert_eq!(err.code, "TARGET_NOT_OPAQUE");
        assert!(err.message.contains("alphaMode MASK"));

        let zero_document = contract_document(None, Some(1), opaque_materials());
        let zero_glb = test_glb(&zero_document);
        let (document, contract) = validate_glb_source(&zero_glb, path).unwrap();
        let zero_capture = capture_for_contract(&contract, &document);
        let zero_report =
            validate_target_opacity(&zero_capture, path, &contract, &document).unwrap();
        assert_eq!(
            zero_report["raw_glb_materials"][0]["default_surface"],
            json!(true)
        );
    }

    #[test]
    fn raw_glb_preflight_rejects_ids_external_uris_and_unsupported_geometry() {
        let path = Path::new("/tmp/preflight.glb");
        let base = contract_document(Some(0), Some(1), opaque_materials());

        let mut duplicate = base.clone();
        duplicate["nodes"][1]["extras"]["bk_id"] = json!("target");
        let err = validate_glb_source(&test_glb(&duplicate), path).unwrap_err();
        assert_eq!(err.code, "DUPLICATE_BK_ID");
        assert!(err.message.contains("repeat bk_id"));

        let mut missing = base.clone();
        missing["nodes"][0]
            .as_object_mut()
            .unwrap()
            .remove("extras");
        let err = validate_glb_source(&test_glb(&missing), path).unwrap_err();
        assert_eq!(err.code, "INVALID_BK_ID");
        assert!(err
            .message
            .contains("importer-generated ids are not accepted"));

        let mut external_image = base.clone();
        external_image["images"] = json!([{ "uri": "local.png" }]);
        let err = validate_glb_source(&test_glb(&external_image), path).unwrap_err();
        assert_eq!(err.code, "EXTERNAL_URI");
        assert!(err.message.contains("local.png"));

        let mut external_buffer = base.clone();
        external_buffer["buffers"] = json!([{ "byteLength": 4, "uri": "buffers/data.bin" }]);
        let err = validate_glb_source(&test_glb(&external_buffer), path).unwrap_err();
        assert_eq!(err.code, "EXTERNAL_URI");

        let mut embedded_data_uri = base.clone();
        embedded_data_uri["images"] = json!([{ "uri": "data:image/png;base64,AAAA" }]);
        assert!(validate_glb_source(&test_glb(&embedded_data_uri), path).is_ok());

        let mut strip_mode = base.clone();
        strip_mode["meshes"][0]["primitives"][0]["mode"] = json!(5);
        let err = validate_glb_source(&test_glb(&strip_mode), path).unwrap_err();
        assert_eq!(err.code, "UNSUPPORTED_GLB");
        assert!(err.message.contains("mode 5"));

        let mut instanced = base.clone();
        instanced["scenes"][0]["nodes"] = json!([0, 0]);
        let err = validate_glb_source(&test_glb(&instanced), path).unwrap_err();
        assert_eq!(err.code, "UNSUPPORTED_GLB");
        assert!(err.message.contains("instancing or cycles"));
    }

    #[test]
    fn visibility_ratio_and_contribution_thresholds_are_enforced() {
        assert!(visibility_ratio_policy_met(50, 100));
        assert!(visibility_ratio_policy_met(1, 2));
        assert!(!visibility_ratio_policy_met(49, 100));
        assert!(!visibility_ratio_policy_met(45_252, 187_016));
        assert!(!visibility_ratio_policy_met(0, 100));
        assert!(!visibility_ratio_policy_met(100, 0));

        let passes = ContributionComparison {
            mask_pixels: 400,
            changed_pixels: 400,
            significant_pixels: 200,
            max_channel_delta: 120,
            mean_channel_delta: 12.0,
        };
        assert!(target_contribution_policy_met(&passes));
        assert!(!target_contribution_policy_met(&ContributionComparison {
            significant_pixels: 199,
            ..passes.clone()
        }));
        assert!(!target_contribution_policy_met(&ContributionComparison {
            mask_pixels: 0,
            changed_pixels: 0,
            significant_pixels: 0,
            max_channel_delta: 0,
            mean_channel_delta: 0.0,
        }));
    }

    #[test]
    fn report_paths_are_relative_to_the_staging_root() {
        let staging = Path::new("/tmp/staging-before-rename");
        assert_eq!(
            report_path(
                Path::new("/tmp/staging-before-rename/web/asset.glb"),
                staging
            ),
            ("web/asset.glb".to_string(), "relative_to_out_root")
        );
        assert_eq!(
            report_path(Path::new("/tmp/external/asset.glb"), staging),
            ("asset.glb".to_string(), "basename")
        );
    }

    #[test]
    fn analyze_image_rejects_blank_and_constant_buffers() {
        let blank = DecodedPng {
            sha256: String::new(),
            bytes: 1,
            width: 16,
            height: 16,
            rgba: vec![0; 16 * 16 * 4],
        };
        let stats = analyze_image(&blank, 16).unwrap();
        assert!(!stats.non_empty);

        let mut all_white = blank.clone();
        let (pixels, _) = all_white.rgba.as_chunks_mut::<4>();
        for pixel in pixels {
            pixel[0] = 255;
            pixel[1] = 255;
            pixel[2] = 255;
            pixel[3] = 255;
        }
        let stats = analyze_image(&all_white, 16).unwrap();
        assert!(!stats.non_empty);
        assert_eq!(stats.foreground_pixels, 0);
    }
}
