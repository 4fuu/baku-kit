//! Independent coordinate-axis and unit copy for static triangle meshes.

use super::common::*;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

type Mat4 = [[f64; 4]; 4];

fn mat4_identity() -> Mat4 {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn mat4_zero() -> Mat4 {
    [[0.0; 4]; 4]
}

fn mat4_mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = mat4_zero();
    for row in 0..4 {
        for col in 0..4 {
            out[row][col] = (0..4).map(|k| a[row][k] * b[k][col]).sum();
        }
    }
    out
}

fn mat4_apply_point(m: &Mat4, p: [f64; 3]) -> [f64; 3] {
    [
        m[0][0] * p[0] + m[0][1] * p[1] + m[0][2] * p[2] + m[0][3],
        m[1][0] * p[0] + m[1][1] * p[1] + m[1][2] * p[2] + m[1][3],
        m[2][0] * p[0] + m[2][1] * p[1] + m[2][2] * p[2] + m[2][3],
    ]
}

fn mat3_det(m: &[[f64; 3]; 3]) -> f64 {
    m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
}

fn mat4_linear(m: &Mat4) -> [[f64; 3]; 3] {
    [
        [m[0][0], m[0][1], m[0][2]],
        [m[1][0], m[1][1], m[1][2]],
        [m[2][0], m[2][1], m[2][2]],
    ]
}

fn mat4_translation(m: &Mat4) -> [f64; 3] {
    [m[0][3], m[1][3], m[2][3]]
}

fn mat4_from_linear_translation(linear: [[f64; 3]; 3], t: [f64; 3]) -> Mat4 {
    [
        [linear[0][0], linear[0][1], linear[0][2], t[0]],
        [linear[1][0], linear[1][1], linear[1][2], t[1]],
        [linear[2][0], linear[2][1], linear[2][2], t[2]],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn clean_zero(v: f64) -> f64 {
    if v == 0.0 {
        0.0
    } else {
        v
    }
}

fn vec3_json(v: [f64; 3]) -> Value {
    json!([clean_zero(v[0]), clean_zero(v[1]), clean_zero(v[2])])
}

fn vec4_json(v: [f64; 4]) -> Value {
    json!([
        clean_zero(v[0]),
        clean_zero(v[1]),
        clean_zero(v[2]),
        clean_zero(v[3])
    ])
}

fn mat4_json(m: &Mat4) -> Value {
    json!([
        [
            clean_zero(m[0][0]),
            clean_zero(m[0][1]),
            clean_zero(m[0][2]),
            clean_zero(m[0][3])
        ],
        [
            clean_zero(m[1][0]),
            clean_zero(m[1][1]),
            clean_zero(m[1][2]),
            clean_zero(m[1][3])
        ],
        [
            clean_zero(m[2][0]),
            clean_zero(m[2][1]),
            clean_zero(m[2][2]),
            clean_zero(m[2][3])
        ],
        [
            clean_zero(m[3][0]),
            clean_zero(m[3][1]),
            clean_zero(m[3][2]),
            clean_zero(m[3][3])
        ]
    ])
}

fn parse_mat4_row_major(value: &Value, label: &str) -> Result<Mat4> {
    let rows = value.as_array().ok_or_else(|| {
        Error::new(
            "VERIFY_FAILED",
            format!("{label} must be a nested 4x4 array"),
            "Re-derive the coordinate copy.",
        )
    })?;
    if rows.len() != 4 {
        return Err(Error::new(
            "VERIFY_FAILED",
            format!("{label} must have four rows"),
            "Re-derive the coordinate copy.",
        ));
    }
    let mut out = mat4_zero();
    for (row_idx, row) in rows.iter().enumerate() {
        let cols = row.as_array().ok_or_else(|| {
            Error::new(
                "VERIFY_FAILED",
                format!("{label} row must be an array"),
                "Re-derive the coordinate copy.",
            )
        })?;
        if cols.len() != 4 {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("{label} must have four columns"),
                "Re-derive the coordinate copy.",
            ));
        }
        for (col_idx, item) in cols.iter().enumerate() {
            let number = item
                .as_f64()
                .filter(|value| value.is_finite())
                .ok_or_else(|| {
                    Error::new(
                        "VERIFY_FAILED",
                        format!("{label} must contain finite numbers"),
                        "Re-derive the coordinate copy.",
                    )
                })?;
            out[row_idx][col_idx] = number;
        }
    }
    Ok(out)
}

fn parse_num_array(value: &Value, len: usize, label: &str) -> Result<Vec<f64>> {
    let arr = value.as_array().ok_or_else(|| {
        Error::new(
            "INVALID_GLB",
            format!("{label} must be an array"),
            "Pass a valid GLB 2.0 file.",
        )
    })?;
    if arr.len() != len {
        return Err(Error::new(
            "INVALID_GLB",
            format!("{label} must contain {len} numbers"),
            "Pass a valid GLB 2.0 file.",
        ));
    }
    let mut out = Vec::with_capacity(len);
    for item in arr {
        let number = item
            .as_f64()
            .filter(|value| value.is_finite())
            .ok_or_else(|| {
                Error::new(
                    "INVALID_GLB",
                    format!("{label} must contain finite numbers"),
                    "Pass a valid GLB 2.0 file.",
                )
            })?;
        out.push(number);
    }
    Ok(out)
}

fn parse_vec3(value: &Value, label: &str) -> Result<[f64; 3]> {
    let v = parse_num_array(value, 3, label)?;
    Ok([v[0], v[1], v[2]])
}

fn parse_vec4(value: &Value, label: &str) -> Result<[f64; 4]> {
    let v = parse_num_array(value, 4, label)?;
    Ok([v[0], v[1], v[2], v[3]])
}

fn parse_artifact_vec3(value: Option<&Value>, label: &str) -> Result<[f64; 3]> {
    let value = value.ok_or_else(|| {
        Error::new(
            "VERIFY_FAILED",
            format!("artifact {label} is missing"),
            "Re-derive the coordinate copy.",
        )
    })?;
    let arr = value.as_array().ok_or_else(|| {
        Error::new(
            "VERIFY_FAILED",
            format!("artifact {label} must be an array"),
            "Re-derive the coordinate copy.",
        )
    })?;
    if arr.len() != 3 {
        return Err(Error::new(
            "VERIFY_FAILED",
            format!("artifact {label} must have three numbers"),
            "Re-derive the coordinate copy.",
        ));
    }
    let mut out = [0.0f64; 3];
    for (idx, item) in arr.iter().enumerate() {
        let number = item
            .as_f64()
            .filter(|value| value.is_finite())
            .ok_or_else(|| {
                Error::new(
                    "VERIFY_FAILED",
                    format!("artifact {label} must contain finite numbers"),
                    "Re-derive the coordinate copy.",
                )
            })?;
        out[idx] = number;
    }
    Ok(out)
}

fn artifact_vec_array(value: &Value, components: usize, label: &str) -> Result<Vec<Vec<f64>>> {
    let arr = value.as_array().ok_or_else(|| {
        Error::new(
            "VERIFY_FAILED",
            format!("artifact {label} must be an array"),
            "Re-derive the coordinate copy.",
        )
    })?;
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let parts = item.as_array().ok_or_else(|| {
            Error::new(
                "VERIFY_FAILED",
                format!("artifact {label}[{idx}] must be an array"),
                "Re-derive the coordinate copy.",
            )
        })?;
        if parts.len() != components {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("artifact {label}[{idx}] must have {components} components"),
                "Re-derive the coordinate copy.",
            ));
        }
        let mut nums = Vec::with_capacity(components);
        for part in parts {
            let number = part
                .as_f64()
                .filter(|value| value.is_finite())
                .ok_or_else(|| {
                    Error::new(
                        "VERIFY_FAILED",
                        format!("artifact {label}[{idx}] contains an invalid number"),
                        "Re-derive the coordinate copy.",
                    )
                })?;
            nums.push(number);
        }
        out.push(nums);
    }
    Ok(out)
}

fn approx_close(a: f64, b: f64, abs_tol: f64, rel_tol: f64) -> bool {
    (a - b).abs() <= abs_tol + rel_tol * a.abs().max(b.abs())
}

fn compare_mat4_close(a: &Mat4, b: &Mat4, abs_tol: f64, rel_tol: f64) -> bool {
    for row in 0..4 {
        for col in 0..4 {
            if !approx_close(a[row][col], b[row][col], abs_tol, rel_tol) {
                return false;
            }
        }
    }
    true
}

fn max_mat4_error(a: &Mat4, b: &Mat4) -> f64 {
    let mut max_error = 0.0f64;
    for row in 0..4 {
        for col in 0..4 {
            max_error = max_error.max((a[row][col] - b[row][col]).abs());
        }
    }
    max_error
}

fn vec_sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn vec_cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn vec3_close(a: [f64; 3], b: [f64; 3], abs_tol: f64, rel_tol: f64) -> bool {
    (0..3).all(|c| approx_close(a[c], b[c], abs_tol, rel_tol))
}

fn parse_axis_token(token: &str, field: &str) -> Result<(String, [f64; 3], usize)> {
    let bytes = token.as_bytes();
    let (sign, body) = match bytes {
        [b'+', rest @ ..] => (1i8, rest),
        [b'-', rest @ ..] => (-1i8, rest),
        rest => (1i8, rest),
    };
    if body.len() != 1 {
        return Err(invalid_option(
            format!("target.{field} must be a signed axis X, Y or Z (optionally +/-)"),
            json!({ "field": format!("target.{field}"), "value": token }),
        ));
    }
    let (axis_idx, axis_char) = match body[0] {
        b'X' => (0usize, "X"),
        b'Y' => (1usize, "Y"),
        b'Z' => (2usize, "Z"),
        _ => {
            return Err(invalid_option(
                format!("target.{field} must use uppercase X, Y or Z"),
                json!({ "field": format!("target.{field}"), "value": token }),
            ));
        }
    };
    let mut vector = [0.0f64; 3];
    vector[axis_idx] = sign as f64;
    let normalized = format!("{}{}", if sign > 0 { "+" } else { "-" }, axis_char);
    Ok((normalized, vector, axis_idx))
}

fn mpu_from_unit(unit: &str) -> Option<f64> {
    match unit {
        "m" => Some(1.0),
        "cm" => Some(0.01),
        "mm" => Some(0.001),
        _ => None,
    }
}

fn unit_name_from_mpu(mpu: f64) -> String {
    for (name, value) in [("m", 1.0), ("cm", 0.01), ("mm", 0.001)] {
        if (mpu - value).abs() <= 1e-12 * value.max(1.0) {
            return name.to_string();
        }
    }
    "custom".to_string()
}

#[derive(Debug, Clone)]
struct TargetConfig {
    left_token: String,
    up_token: String,
    front_token: String,
    left_vec: [f64; 3],
    up_vec: [f64; 3],
    front_vec: [f64; 3],
    meters_per_unit: f64,
    unit: String,
}

fn parse_target_config(raw: &Value) -> Result<TargetConfig> {
    let obj = raw
        .as_object()
        .ok_or_else(|| invalid_option("target must be an object", json!({ "field": "target" })))?;
    allowed_keys(
        obj,
        &["left", "up", "front", "unit", "meters_per_unit"],
        "target",
    )?;
    let left_raw = obj.get("left").and_then(Value::as_str).ok_or_else(|| {
        invalid_option(
            "target.left is required; glTF +X is the model left side",
            json!({ "field": "target.left" }),
        )
    })?;
    let up_raw = obj
        .get("up")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_option("target.up is required", json!({ "field": "target.up" })))?;
    let front_raw = obj.get("front").and_then(Value::as_str).ok_or_else(|| {
        invalid_option(
            "target.front is required",
            json!({ "field": "target.front" }),
        )
    })?;
    let (left_token, left_vec, left_axis) = parse_axis_token(left_raw, "left")?;
    let (up_token, up_vec, up_axis) = parse_axis_token(up_raw, "up")?;
    let (front_token, front_vec, front_axis) = parse_axis_token(front_raw, "front")?;
    let axes = [left_axis, up_axis, front_axis];
    for axis in 0..3 {
        if !axes.contains(&axis) {
            return Err(invalid_option(
                "target left/up/front must form a signed Cartesian basis covering X, Y and Z exactly once",
                json!({ "field": "target", "axes": axes }),
            ));
        }
    }
    let basis = [
        [left_vec[0], up_vec[0], front_vec[0]],
        [left_vec[1], up_vec[1], front_vec[1]],
        [left_vec[2], up_vec[2], front_vec[2]],
    ];
    let det = mat3_det(&basis);
    if det < 0.0 {
        return Err(Error::new(
            "REFLECTION_UNSUPPORTED",
            "target left/up/front axes reflect the source handedness",
            "Choose a proper right-handed target basis; first sample rejects reflections instead of flipping faces.",
        )
        .with_details(json!({ "target_determinant": det })));
    }
    if (det - 1.0).abs() > 1e-9 {
        return Err(invalid_option(
            "target axes are not a unit signed Cartesian basis",
            json!({ "field": "target", "determinant": det }),
        ));
    }
    let unit_opt = obj.get("unit");
    let mpu_opt = obj.get("meters_per_unit");
    let (meters_per_unit, unit) = match (unit_opt, mpu_opt) {
        (Some(Value::String(unit_name)), Some(Value::Number(number))) => {
            let known = mpu_from_unit(unit_name).ok_or_else(|| {
                invalid_option(
                    "target.unit must be one of m, cm or mm",
                    json!({ "field": "target.unit", "value": unit_name }),
                )
            })?;
            let value = number
                .as_f64()
                .filter(|value| value.is_finite() && *value > 0.0)
                .ok_or_else(|| {
                    invalid_option(
                        "target.meters_per_unit must be positive and finite",
                        json!({ "field": "target.meters_per_unit" }),
                    )
                })?;
            if (known - value).abs() > 1e-12 * known.max(value) {
                return Err(invalid_option(
                    "target.unit and target.meters_per_unit disagree",
                    json!({ "field": "target", "unit": unit_name, "meters_per_unit": value }),
                ));
            }
            (value, unit_name.clone())
        }
        (Some(Value::String(unit_name)), None) => {
            let known = mpu_from_unit(unit_name).ok_or_else(|| {
                invalid_option(
                    "target.unit must be one of m, cm or mm, or supply target.meters_per_unit",
                    json!({ "field": "target.unit", "value": unit_name }),
                )
            })?;
            (known, unit_name.clone())
        }
        (None, Some(Value::Number(number))) => {
            let value = number
                .as_f64()
                .filter(|value| value.is_finite() && *value > 0.0)
                .ok_or_else(|| {
                    invalid_option(
                        "target.meters_per_unit must be positive and finite",
                        json!({ "field": "target.meters_per_unit" }),
                    )
                })?;
            let name = unit_name_from_mpu(value);
            (value, name)
        }
        (Some(_), _) | (_, Some(_)) => {
            return Err(invalid_option(
                "target.unit must be a string and target.meters_per_unit must be a positive number",
                json!({ "field": "target" }),
            ));
        }
        (None, None) => {
            return Err(invalid_option(
                "target requires unit (m, cm or mm) or explicit meters_per_unit",
                json!({ "field": "target" }),
            ));
        }
    };
    Ok(TargetConfig {
        left_token,
        up_token,
        front_token,
        left_vec,
        up_vec,
        front_vec,
        meters_per_unit,
        unit,
    })
}

fn target_basis_matrix(cfg: &TargetConfig) -> [[f64; 3]; 3] {
    [
        [cfg.left_vec[0], cfg.up_vec[0], cfg.front_vec[0]],
        [cfg.left_vec[1], cfg.up_vec[1], cfg.front_vec[1]],
        [cfg.left_vec[2], cfg.up_vec[2], cfg.front_vec[2]],
    ]
}

fn source_to_target_matrix(cfg: &TargetConfig) -> Result<(Mat4, Mat4, f64)> {
    let basis = target_basis_matrix(cfg);
    if mat3_det(&basis) < 0.0 {
        return Err(Error::new(
            "REFLECTION_UNSUPPORTED",
            "coordinate conversion basis has negative determinant",
            "Reflections are rejected in the first sample; no face flipping is allowed.",
        ));
    }
    let q = 1.0 / cfg.meters_per_unit;
    let linear = [
        [q * basis[0][0], q * basis[0][1], q * basis[0][2]],
        [q * basis[1][0], q * basis[1][1], q * basis[1][2]],
        [q * basis[2][0], q * basis[2][1], q * basis[2][2]],
    ];
    let inverse_linear = [
        [
            cfg.meters_per_unit * basis[0][0],
            cfg.meters_per_unit * basis[1][0],
            cfg.meters_per_unit * basis[2][0],
        ],
        [
            cfg.meters_per_unit * basis[0][1],
            cfg.meters_per_unit * basis[1][1],
            cfg.meters_per_unit * basis[2][1],
        ],
        [
            cfg.meters_per_unit * basis[0][2],
            cfg.meters_per_unit * basis[1][2],
            cfg.meters_per_unit * basis[2][2],
        ],
    ];
    Ok((
        mat4_from_linear_translation(linear, [0.0, 0.0, 0.0]),
        mat4_from_linear_translation(inverse_linear, [0.0, 0.0, 0.0]),
        q,
    ))
}

fn normalized_target_json(cfg: &TargetConfig) -> Value {
    json!({
        "left": cfg.left_token,
        "up": cfg.up_token,
        "front": cfg.front_token,
        "unit": cfg.unit,
        "meters_per_unit": cfg.meters_per_unit
    })
}

fn is_identity_target(cfg: &TargetConfig) -> bool {
    cfg.left_token == "+X"
        && cfg.up_token == "+Y"
        && cfg.front_token == "+Z"
        && (cfg.meters_per_unit - 1.0).abs() <= 1e-15
}

fn build_manifest(
    cfg: &TargetConfig,
    forward: &Mat4,
    inverse: &Mat4,
    q: f64,
    roots: &[usize],
) -> Value {
    json!({
        "schema": COORDINATE_MANIFEST_SCHEMA,
        "source": {
            "format": "glb",
            "left": "+X",
            "up": "+Y",
            "front": "+Z",
            "handedness": "right-handed",
            "meters_per_unit": 1.0,
            "unit": "m",
            "matrix_storage": "row-major 4x4 nested arrays in this manifest; column-vector math p' = M * p",
            "gltf_node_matrix_input": "glTF node.matrix is converted from column-major 16 floats to row-major 4x4"
        },
        "target": {
            "format": MESH_SCHEMA,
            "left": cfg.left_token,
            "up": cfg.up_token,
            "front": cfg.front_token,
            "handedness": "right-handed",
            "meters_per_unit": cfg.meters_per_unit,
            "unit": cfg.unit,
            "matrix_storage": "row-major 4x4 nested arrays; column-vector p_target = source_to_target * p_source_meters",
            "node_transform_storage": "row-major 4x4 nested arrays; column-vector local/world transforms",
            "translation_and_pivot_units": cfg.unit
        },
        "axis_semantics": "Per Khronos glTF 2.0, +Y is up, the front side faces +Z, and the left side faces +X. left/up/front describe the model's own side axes; target axes use the same semantic names and the authorized numeric matrix is unchanged.",
        "matrix_convention": {
            "direction": "source_to_target maps source GLB Y-up meter coordinates to target coordinates; target_to_source maps target coordinates back to source meters",
            "storage": "row-major 4x4 nested arrays; column-vector multiplication",
            "source_node_matrix_storage": "glTF 2.0 node.matrix is 16 column-major floats in the parent GLB; manifest source_local_matrix is row-major",
            "target_node_matrix_storage": "row-major 4x4 nested arrays; child local translation is in parent target coordinates"
        },
        "source_to_target": mat4_json(forward),
        "target_to_source": mat4_json(inverse),
        "scale_factor_source_units_to_target_units": q,
        "scale_factor_target_units_to_source_units": 1.0 / q,
        "source_scene_scale_length_application": "not reapplied (0 times): source GLB coordinates are already normalized standard Y-up meters; target unit conversion is applied exactly once",
        "target_unit_scale_application": "applied exactly once by source_to_target",
        "handedness_transform": "proper rotation plus positive uniform scale (determinant +1); no reflection or face flipping",
        "hierarchy_roots": roots
    })
}

#[derive(Debug, Clone)]
struct MaterialInfo {
    index: usize,
    name: Option<String>,
}

#[derive(Debug, Clone)]
struct PrimitiveModel {
    positions: Vec<[f64; 3]>,
    normals: Option<Vec<[f64; 3]>>,
    tangents: Option<Vec<[f64; 4]>>,
    uvs: Option<Vec<[f64; 2]>>,
    indices: Vec<u32>,
    indexed_source: bool,
    material: Option<MaterialInfo>,
}

#[derive(Debug, Clone)]
struct MeshModel {
    index: usize,
    name: Option<String>,
    primitives: Vec<PrimitiveModel>,
}

#[derive(Debug, Clone)]
struct NodeModel {
    index: usize,
    name: Option<String>,
    extras: Option<Value>,
    bk_id: Option<Value>,
    parent: Option<usize>,
    children: Vec<usize>,
    mesh: Option<usize>,
    local_source: Mat4,
}

#[derive(Debug, Clone)]
struct SourceModel {
    nodes: Vec<NodeModel>,
    roots: Vec<usize>,
    meshes: Vec<MeshModel>,
    materials: Vec<MaterialInfo>,
}

#[derive(Debug, Clone, Copy)]
struct SourceView {
    offset: usize,
    len: usize,
}

#[derive(Debug, Clone)]
struct AccessorLayout {
    component_type: u32,
    count: usize,
    type_name: String,
    component_size: usize,
    stride: usize,
    start: usize,
}

fn source_views(doc: &Value, bin: &[u8]) -> Result<(Vec<SourceView>, usize)> {
    let buffers = object_array(doc, "buffers")?;
    if buffers.len() != 1 {
        return Err(Error::new(
            "UNSUPPORTED_CONTENT",
            "convert_basis requires exactly one embedded buffer",
            "Use a self-contained GLB with one embedded BIN buffer.",
        ));
    }
    let byte_length = buffers[0]
        .get("byteLength")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                "buffer byteLength missing",
                "Pass a valid GLB 2.0 file.",
            )
        })? as usize;
    if byte_length > bin.len() {
        return Err(Error::new(
            "INVALID_GLB",
            "buffer byteLength exceeds BIN chunk length",
            "Pass a valid GLB 2.0 file.",
        ));
    }
    let mut views = Vec::new();
    for (idx, view) in object_array(doc, "bufferViews")?.iter().enumerate() {
        let obj = view.as_object().ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                "bufferView must be an object",
                "Pass a valid GLB 2.0 file.",
            )
        })?;
        if obj.get("buffer").and_then(Value::as_u64).unwrap_or(0) != 0 {
            return Err(Error::new(
                "EXTERNAL_DEPENDENCY",
                format!("bufferView {idx} references a non-embedded buffer"),
                "Use a self-contained GLB with buffer 0.",
            ));
        }
        let offset = obj.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
        let len = obj
            .get("byteLength")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                Error::new(
                    "INVALID_GLB",
                    format!("bufferView {idx} has no byteLength"),
                    "Pass a valid GLB 2.0 file.",
                )
            })? as usize;
        let end = offset.checked_add(len).ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                format!("bufferView {idx} range overflow"),
                "Pass a valid GLB 2.0 file.",
            )
        })?;
        if end > byte_length {
            return Err(Error::new(
                "INVALID_GLB",
                format!("bufferView {idx} range exceeds buffer length"),
                "Pass a valid GLB 2.0 file.",
            ));
        }
        views.push(SourceView { offset, len });
    }
    Ok((views, byte_length))
}

fn layout_for_accessor(
    doc: &Value,
    views: &[SourceView],
    accessor_idx: usize,
    label: &str,
) -> Result<AccessorLayout> {
    let accessors = object_array(doc, "accessors")?;
    let accessor = accessors.get(accessor_idx).ok_or_else(|| {
        Error::new(
            "INVALID_GLB",
            format!("{label} references accessor {accessor_idx} outside accessors array"),
            "Pass a valid GLB 2.0 file.",
        )
    })?;
    let obj = accessor.as_object().ok_or_else(|| {
        Error::new(
            "INVALID_GLB",
            format!("{label} accessor must be an object"),
            "Pass a valid GLB 2.0 file.",
        )
    })?;
    if obj.get("sparse").is_some_and(|value| !value.is_null()) {
        return Err(Error::new(
            "UNSUPPORTED_CONTENT",
            format!("{label} uses sparse accessors"),
            "First-sample coordinate copy supports dense accessors only.",
        ));
    }
    if obj.get("normalized").and_then(Value::as_bool) == Some(true) {
        return Err(Error::new(
            "UNSUPPORTED_CONTENT",
            format!("{label} uses normalized accessor values"),
            "First-sample coordinate copy supports unnormalized float geometry and integer indices.",
        ));
    }
    let component_type = obj
        .get("componentType")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                format!("{label} accessor componentType missing"),
                "Pass a valid GLB 2.0 file.",
            )
        })? as u32;
    let count_u64 = obj.get("count").and_then(Value::as_u64).ok_or_else(|| {
        Error::new(
            "INVALID_GLB",
            format!("{label} accessor count missing"),
            "Pass a valid GLB 2.0 file.",
        )
    })?;
    if count_u64 == 0 || count_u64 > usize::MAX as u64 {
        return Err(Error::new(
            "INVALID_GLB",
            format!("{label} accessor count must be positive"),
            "Pass a valid GLB 2.0 file.",
        ));
    }
    let type_name = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                format!("{label} accessor type missing"),
                "Pass a valid GLB 2.0 file.",
            )
        })?
        .to_string();
    let components = match type_name.as_str() {
        "SCALAR" => 1usize,
        "VEC2" => 2,
        "VEC3" => 3,
        "VEC4" => 4,
        _ => {
            return Err(Error::new(
                "UNSUPPORTED_CONTENT",
                format!("{label} uses unsupported accessor type {type_name}"),
                "First-sample coordinate copy supports SCALAR, VEC2, VEC3 and VEC4 accessors.",
            ));
        }
    };
    let component_size = match component_type {
        5120 | 5121 => 1usize,
        5122 | 5123 => 2usize,
        5125 | 5126 => 4usize,
        other => {
            return Err(Error::new(
                "UNSUPPORTED_CONTENT",
                format!("{label} uses unsupported accessor componentType {other}"),
                "First-sample coordinate copy supports byte/short/unsigned int/float components.",
            ));
        }
    };
    let element_size = components.checked_mul(component_size).ok_or_else(|| {
        Error::new(
            "INVALID_GLB",
            format!("{label} accessor element size overflow"),
            "Pass a valid GLB 2.0 file.",
        )
    })?;
    let view_idx = obj
        .get("bufferView")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            Error::new(
                "UNSUPPORTED_CONTENT",
                format!("{label} accessor has no bufferView"),
                "First-sample coordinate copy requires embedded bufferView accessors.",
            )
        })? as usize;
    let view = views.get(view_idx).ok_or_else(|| {
        Error::new(
            "INVALID_GLB",
            format!("{label} accessor bufferView {view_idx} is out of range"),
            "Pass a valid GLB 2.0 file.",
        )
    })?;
    let accessor_offset = obj.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let view_objs = object_array(doc, "bufferViews")?;
    let byte_stride = view_objs
        .get(view_idx)
        .and_then(|view| view.get("byteStride"))
        .and_then(Value::as_u64);
    let stride = match byte_stride {
        Some(value) => {
            let stride = value as usize;
            if stride == 0 || stride < element_size || !stride.is_multiple_of(component_size) {
                return Err(Error::new(
                    "INVALID_GLB",
                    format!(
                        "{label} bufferView byteStride {stride} is invalid for element size {element_size}"
                    ),
                    "Pass a valid GLB 2.0 file.",
                ));
            }
            stride
        }
        None => element_size,
    };
    let count = count_u64 as usize;
    let last_start = accessor_offset
        .checked_add(stride.checked_mul(count - 1).ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                format!("{label} accessor range overflow"),
                "Pass a valid GLB 2.0 file.",
            )
        })?)
        .ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                format!("{label} accessor range overflow"),
                "Pass a valid GLB 2.0 file.",
            )
        })?;
    let end_in_view = last_start.checked_add(element_size).ok_or_else(|| {
        Error::new(
            "INVALID_GLB",
            format!("{label} accessor range overflow"),
            "Pass a valid GLB 2.0 file.",
        )
    })?;
    if end_in_view > view.len {
        return Err(Error::new(
            "INVALID_GLB",
            format!(
                "{label} accessor range {end_in_view} exceeds bufferView length {}",
                view.len
            ),
            "Pass a valid GLB 2.0 file.",
        ));
    }
    let start = view.offset.checked_add(accessor_offset).ok_or_else(|| {
        Error::new(
            "INVALID_GLB",
            format!("{label} accessor start overflow"),
            "Pass a valid GLB 2.0 file.",
        )
    })?;
    Ok(AccessorLayout {
        component_type,
        count,
        type_name,
        component_size,
        stride,
        start,
    })
}

fn read_accessor_f64(
    doc: &Value,
    bin: &[u8],
    views: &[SourceView],
    accessor_idx: usize,
    expected_type: &str,
    components: usize,
    label: &str,
) -> Result<Vec<f64>> {
    let layout = layout_for_accessor(doc, views, accessor_idx, label)?;
    if layout.component_type != 5126 {
        return Err(Error::new(
            "UNSUPPORTED_CONTENT",
            format!(
                "{label} must use FLOAT (5126) components; got {}",
                layout.component_type
            ),
            "First-sample coordinate copy supports float32 geometry attributes.",
        ));
    }
    if layout.type_name != expected_type {
        return Err(Error::new(
            "INVALID_GLB",
            format!(
                "{label} must have accessor type {expected_type}; got {}",
                layout.type_name
            ),
            "Pass a valid GLB 2.0 file.",
        ));
    }
    let mut out = Vec::with_capacity(layout.count * components);
    for item in 0..layout.count {
        let mut base = layout.start + item * layout.stride;
        for _ in 0..components {
            let raw: [u8; 4] = bin
                .get(base..base + 4)
                .and_then(|slice| slice.try_into().ok())
                .ok_or_else(|| {
                    Error::new(
                        "INVALID_GLB",
                        format!("{label} accessor reads past BIN chunk"),
                        "Pass a valid GLB 2.0 file.",
                    )
                })?;
            let value = f32::from_le_bytes(raw) as f64;
            if !value.is_finite() {
                return Err(Error::new(
                    "INVALID_GLB",
                    format!("{label} contains a non-finite value"),
                    "Pass a valid GLB 2.0 file.",
                ));
            }
            out.push(value);
            base += layout.component_size;
        }
    }
    Ok(out)
}

fn read_accessor_indices(
    doc: &Value,
    bin: &[u8],
    views: &[SourceView],
    accessor_idx: usize,
    label: &str,
) -> Result<Vec<u32>> {
    let layout = layout_for_accessor(doc, views, accessor_idx, label)?;
    if layout.type_name != "SCALAR" {
        return Err(Error::new(
            "INVALID_GLB",
            format!("{label} index accessor must be SCALAR"),
            "Pass a valid GLB 2.0 file.",
        ));
    }
    if !matches!(layout.component_type, 5121 | 5123 | 5125) {
        return Err(Error::new(
            "UNSUPPORTED_CONTENT",
            format!(
                "{label} index componentType {} is unsupported",
                layout.component_type
            ),
            "First-sample coordinate copy supports unsigned byte/short/int indices.",
        ));
    }
    let mut out = Vec::with_capacity(layout.count);
    for item in 0..layout.count {
        let base = layout.start + item * layout.stride;
        let value = match layout.component_type {
            5121 => *bin.get(base).ok_or_else(|| {
                Error::new(
                    "INVALID_GLB",
                    format!("{label} index reads past BIN"),
                    "Pass a valid GLB 2.0 file.",
                )
            })? as u32,
            5123 => {
                let raw: [u8; 2] = bin
                    .get(base..base + 2)
                    .and_then(|slice| slice.try_into().ok())
                    .ok_or_else(|| {
                        Error::new(
                            "INVALID_GLB",
                            format!("{label} index reads past BIN"),
                            "Pass a valid GLB 2.0 file.",
                        )
                    })?;
                u16::from_le_bytes(raw) as u32
            }
            5125 => {
                let raw: [u8; 4] = bin
                    .get(base..base + 4)
                    .and_then(|slice| slice.try_into().ok())
                    .ok_or_else(|| {
                        Error::new(
                            "INVALID_GLB",
                            format!("{label} index reads past BIN"),
                            "Pass a valid GLB 2.0 file.",
                        )
                    })?;
                u32::from_le_bytes(raw)
            }
            _ => unreachable!(),
        };
        out.push(value);
    }
    Ok(out)
}

fn parse_local_matrix_source(node_obj: &Map<String, Value>, label: &str) -> Result<Mat4> {
    let has_matrix = node_obj.get("matrix").is_some_and(|value| !value.is_null());
    let has_trs = ["translation", "rotation", "scale"]
        .iter()
        .any(|key| node_obj.get(*key).is_some());
    if has_matrix && has_trs {
        return Err(Error::new(
            "INVALID_GLB",
            format!("{label} has both matrix and TRS properties"),
            "glTF nodes must use either matrix or TRS, not both.",
        ));
    }
    let local = if has_matrix {
        let raw = parse_num_array(
            node_obj.get("matrix").unwrap(),
            16,
            &format!("{label}.matrix"),
        )?;
        let mut m = mat4_zero();
        for row in 0..4 {
            for col in 0..4 {
                m[row][col] = raw[col * 4 + row];
            }
        }
        if m[3][0].abs() > 1e-9
            || m[3][1].abs() > 1e-9
            || m[3][2].abs() > 1e-9
            || (m[3][3] - 1.0).abs() > 1e-9
        {
            return Err(Error::new(
                "UNSUPPORTED_CONTENT",
                format!("{label} has a non-affine matrix"),
                "First-sample coordinate copy supports affine static node transforms only.",
            ));
        }
        m[3] = [0.0, 0.0, 0.0, 1.0];
        m
    } else {
        let translation = match node_obj.get("translation") {
            Some(value) => parse_vec3(value, &format!("{label}.translation"))?,
            None => [0.0, 0.0, 0.0],
        };
        let rotation = match node_obj.get("rotation") {
            Some(value) => parse_vec4(value, &format!("{label}.rotation"))?,
            None => [0.0, 0.0, 0.0, 1.0],
        };
        let scale = match node_obj.get("scale") {
            Some(value) => parse_vec3(value, &format!("{label}.scale"))?,
            None => [1.0, 1.0, 1.0],
        };
        let [x, y, z, w] = rotation;
        let norm = (x * x + y * y + z * z + w * w).sqrt();
        if !norm.is_finite() || norm < 1e-12 {
            return Err(Error::new(
                "SINGULAR_TRANSFORM",
                format!("{label} has a zero/invalid rotation quaternion"),
                "Reject singular node transforms instead of scaling or flipping faces.",
            ));
        }
        let (x, y, z, w) = (x / norm, y / norm, z / norm, w / norm);
        let rotation_matrix = [
            [
                1.0 - 2.0 * (y * y + z * z),
                2.0 * (x * y - w * z),
                2.0 * (x * z + w * y),
            ],
            [
                2.0 * (x * y + w * z),
                1.0 - 2.0 * (x * x + z * z),
                2.0 * (y * z - w * x),
            ],
            [
                2.0 * (x * z - w * y),
                2.0 * (y * z + w * x),
                1.0 - 2.0 * (x * x + y * y),
            ],
        ];
        let linear = [
            [
                rotation_matrix[0][0] * scale[0],
                rotation_matrix[0][1] * scale[1],
                rotation_matrix[0][2] * scale[2],
            ],
            [
                rotation_matrix[1][0] * scale[0],
                rotation_matrix[1][1] * scale[1],
                rotation_matrix[1][2] * scale[2],
            ],
            [
                rotation_matrix[2][0] * scale[0],
                rotation_matrix[2][1] * scale[1],
                rotation_matrix[2][2] * scale[2],
            ],
        ];
        mat4_from_linear_translation(linear, translation)
    };
    let linear = mat4_linear(&local);
    let det = mat3_det(&linear);
    if !det.is_finite() || det.abs() < 1e-12 {
        return Err(Error::new(
            "SINGULAR_TRANSFORM",
            format!("{label} has a singular local transform (determinant {det})"),
            "Reject singular transforms; do not silently drop or flip geometry.",
        )
        .with_details(json!({ "determinant": det })));
    }
    if det < 0.0 {
        return Err(Error::new(
            "REFLECTION_UNSUPPORTED",
            format!("{label} has a reflecting local transform (determinant {det})"),
            "First-sample coordinate copy rejects reflections and does not flip faces silently.",
        )
        .with_details(json!({ "determinant": det })));
    }
    Ok(local)
}

fn parse_source_model(bytes: &[u8]) -> Result<SourceModel> {
    let glb = parse_glb(bytes, "parent GLB")?;
    validate_self_contained_glb(&glb, "parent GLB")?;
    if !glb.has_bin {
        return Err(Error::new(
            "INVALID_GLB",
            "convert_basis parent GLB has no BIN chunk",
            "Use a self-contained GLB with embedded geometry accessors.",
        ));
    }
    for (field, code, reason) in [
        ("animations", "DYNAMIC_CONTENT", "animation"),
        ("skins", "DYNAMIC_CONTENT", "skin"),
        ("cameras", "UNSUPPORTED_CONTENT", "camera"),
    ] {
        if let Some(Value::Array(items)) = glb.doc.get(field) {
            if !items.is_empty() {
                return Err(Error::new(
                    code,
                    format!("convert_basis rejects {reason} content ({field} is non-empty)"),
                    "First-sample coordinate copy accepts static meshes without animation, skinning or cameras.",
                )
                .with_details(json!({ "field": field, "count": items.len() })));
            }
        }
    }
    let (views, _) = source_views(&glb.doc, &glb.bin)?;
    let material_values = object_array(&glb.doc, "materials")?;
    let mut materials = Vec::with_capacity(material_values.len());
    for (idx, material) in material_values.iter().enumerate() {
        let obj = material.as_object().ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                "material must be an object",
                "Pass a valid GLB 2.0 file.",
            )
        })?;
        materials.push(MaterialInfo {
            index: idx,
            name: obj.get("name").and_then(Value::as_str).map(str::to_string),
        });
    }
    let mesh_values = object_array(&glb.doc, "meshes")?;
    if mesh_values.is_empty() {
        return Err(Error::new(
            "UNSUPPORTED_CONTENT",
            "convert_basis requires at least one static mesh",
            "Use a GLB containing static triangle meshes.",
        ));
    }
    let mut meshes = Vec::with_capacity(mesh_values.len());
    for (mesh_idx, mesh) in mesh_values.iter().enumerate() {
        let mesh_obj = mesh.as_object().ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                "mesh must be an object",
                "Pass a valid GLB 2.0 file.",
            )
        })?;
        if mesh_obj
            .get("weights")
            .is_some_and(|value| !value.is_null())
        {
            return Err(Error::new(
                "DYNAMIC_CONTENT",
                format!("mesh {mesh_idx} has morph weights"),
                "First-sample coordinate copy rejects morph/dynamic content.",
            ));
        }
        let prim_values = mesh_obj
            .get("primitives")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                Error::new(
                    "INVALID_GLB",
                    format!("mesh {mesh_idx} has no primitives array"),
                    "Pass a valid GLB 2.0 file.",
                )
            })?;
        if prim_values.is_empty() {
            return Err(Error::new(
                "UNSUPPORTED_CONTENT",
                format!("mesh {mesh_idx} has no primitives"),
                "First-sample coordinate copy requires non-empty static meshes.",
            ));
        }
        let mut primitives = Vec::with_capacity(prim_values.len());
        for (prim_idx, primitive) in prim_values.iter().enumerate() {
            let label = format!("mesh {mesh_idx} primitive {prim_idx}");
            let prim_obj = primitive.as_object().ok_or_else(|| {
                Error::new(
                    "INVALID_GLB",
                    "primitive must be an object",
                    "Pass a valid GLB 2.0 file.",
                )
            })?;
            if let Some(mode) = prim_obj.get("mode") {
                let mode = mode.as_u64().ok_or_else(|| {
                    Error::new(
                        "INVALID_GLB",
                        format!("{label} mode must be integer"),
                        "Pass a valid GLB 2.0 file.",
                    )
                })?;
                if mode != 4 {
                    return Err(Error::new(
                        "UNSUPPORTED_CONTENT",
                        format!("{label} uses primitive mode {mode}, not TRIANGLES (4)"),
                        "First-sample coordinate copy supports triangle primitives only.",
                    ));
                }
            }
            if prim_obj
                .get("targets")
                .is_some_and(|value| !value.is_null())
            {
                return Err(Error::new(
                    "DYNAMIC_CONTENT",
                    format!("{label} has morph targets"),
                    "First-sample coordinate copy rejects morph targets.",
                ));
            }
            let attrs = prim_obj
                .get("attributes")
                .and_then(Value::as_object)
                .ok_or_else(|| {
                    Error::new(
                        "INVALID_GLB",
                        format!("{label} has no attributes object"),
                        "Pass a valid GLB 2.0 file.",
                    )
                })?;
            for key in attrs.keys() {
                if !matches!(
                    key.as_str(),
                    "POSITION" | "NORMAL" | "TANGENT" | "TEXCOORD_0"
                ) {
                    return Err(Error::new(
                        "UNSUPPORTED_CONTENT",
                        format!("{label} uses unsupported attribute {key}"),
                        "First-sample coordinate copy supports POSITION, NORMAL, TANGENT and TEXCOORD_0.",
                    ));
                }
            }
            let pos_idx = attrs
                .get("POSITION")
                .and_then(Value::as_u64)
                .ok_or_else(|| {
                    Error::new(
                        "INVALID_GLB",
                        format!("{label} has no POSITION accessor"),
                        "Pass a valid GLB 2.0 file.",
                    )
                })? as usize;
            let pos_flat = read_accessor_f64(
                &glb.doc,
                &glb.bin,
                &views,
                pos_idx,
                "VEC3",
                3,
                &format!("{label} POSITION"),
            )?;
            let vertex_count = pos_flat.len() / 3;
            if vertex_count == 0 {
                return Err(Error::new(
                    "UNSUPPORTED_CONTENT",
                    format!("{label} has zero vertices"),
                    "First-sample coordinate copy rejects empty geometry.",
                ));
            }
            let mut positions = Vec::with_capacity(vertex_count);
            for i in 0..vertex_count {
                positions.push([pos_flat[i * 3], pos_flat[i * 3 + 1], pos_flat[i * 3 + 2]]);
            }
            let normals = if let Some(idx) = attrs.get("NORMAL").and_then(Value::as_u64) {
                let flat = read_accessor_f64(
                    &glb.doc,
                    &glb.bin,
                    &views,
                    idx as usize,
                    "VEC3",
                    3,
                    &format!("{label} NORMAL"),
                )?;
                if flat.len() / 3 != vertex_count {
                    return Err(Error::new(
                        "INVALID_GLB",
                        format!("{label} NORMAL count does not match POSITION count"),
                        "Pass a valid GLB 2.0 file.",
                    ));
                }
                let mut out = Vec::with_capacity(vertex_count);
                for i in 0..vertex_count {
                    let vector = [flat[i * 3], flat[i * 3 + 1], flat[i * 3 + 2]];
                    if (vector[0] * vector[0] + vector[1] * vector[1] + vector[2] * vector[2])
                        .sqrt()
                        < 1e-12
                    {
                        return Err(Error::new(
                            "INVALID_GLB",
                            format!("{label} NORMAL contains a zero vector"),
                            "Pass valid unit normals.",
                        ));
                    }
                    out.push(vector);
                }
                Some(out)
            } else {
                None
            };
            let tangents = if let Some(idx) = attrs.get("TANGENT").and_then(Value::as_u64) {
                let flat = read_accessor_f64(
                    &glb.doc,
                    &glb.bin,
                    &views,
                    idx as usize,
                    "VEC4",
                    4,
                    &format!("{label} TANGENT"),
                )?;
                if flat.len() / 4 != vertex_count {
                    return Err(Error::new(
                        "INVALID_GLB",
                        format!("{label} TANGENT count does not match POSITION count"),
                        "Pass a valid GLB 2.0 file.",
                    ));
                }
                let mut out = Vec::with_capacity(vertex_count);
                for i in 0..vertex_count {
                    out.push([
                        flat[i * 4],
                        flat[i * 4 + 1],
                        flat[i * 4 + 2],
                        flat[i * 4 + 3],
                    ]);
                }
                Some(out)
            } else {
                None
            };
            let uvs = if let Some(idx) = attrs.get("TEXCOORD_0").and_then(Value::as_u64) {
                let flat = read_accessor_f64(
                    &glb.doc,
                    &glb.bin,
                    &views,
                    idx as usize,
                    "VEC2",
                    2,
                    &format!("{label} TEXCOORD_0"),
                )?;
                if flat.len() / 2 != vertex_count {
                    return Err(Error::new(
                        "INVALID_GLB",
                        format!("{label} TEXCOORD_0 count does not match POSITION count"),
                        "Pass a valid GLB 2.0 file.",
                    ));
                }
                let mut out = Vec::with_capacity(vertex_count);
                for i in 0..vertex_count {
                    out.push([flat[i * 2], flat[i * 2 + 1]]);
                }
                Some(out)
            } else {
                None
            };
            let (indices, indexed_source) = if let Some(idx) = prim_obj.get("indices") {
                let idx = idx.as_u64().ok_or_else(|| {
                    Error::new(
                        "INVALID_GLB",
                        format!("{label} indices must be an accessor index"),
                        "Pass a valid GLB 2.0 file.",
                    )
                })? as usize;
                (
                    read_accessor_indices(
                        &glb.doc,
                        &glb.bin,
                        &views,
                        idx,
                        &format!("{label} indices"),
                    )?,
                    true,
                )
            } else {
                if !vertex_count.is_multiple_of(3) {
                    return Err(Error::new(
                        "UNSUPPORTED_CONTENT",
                        format!(
                            "{label} non-indexed vertex count {vertex_count} is not divisible by 3"
                        ),
                        "First-sample coordinate copy requires triangles.",
                    ));
                }
                ((0..vertex_count as u32).collect(), false)
            };
            if indices.is_empty() || !indices.len().is_multiple_of(3) {
                return Err(Error::new(
                    "UNSUPPORTED_CONTENT",
                    format!(
                        "{label} index count {} is not a positive multiple of 3",
                        indices.len()
                    ),
                    "First-sample coordinate copy supports triangle primitives only.",
                ));
            }
            for &index in &indices {
                if index as usize >= vertex_count {
                    return Err(Error::new(
                        "INVALID_GLB",
                        format!("{label} index {index} exceeds vertex count {vertex_count}"),
                        "Pass a valid GLB 2.0 file.",
                    ));
                }
            }
            let material = match prim_obj.get("material") {
                None | Some(Value::Null) => None,
                Some(Value::Number(number)) => {
                    let idx = number.as_u64().ok_or_else(|| {
                        Error::new(
                            "INVALID_GLB",
                            format!("{label} material index invalid"),
                            "Pass a valid GLB 2.0 file.",
                        )
                    })? as usize;
                    if idx >= materials.len() {
                        return Err(Error::new(
                            "INVALID_GLB",
                            format!(
                                "{label} material index {idx} outside materials array len {}",
                                materials.len()
                            ),
                            "Pass a valid GLB 2.0 file.",
                        ));
                    }
                    Some(materials[idx].clone())
                }
                Some(_) => {
                    return Err(Error::new(
                        "INVALID_GLB",
                        format!("{label} material index must be an integer"),
                        "Pass a valid GLB 2.0 file.",
                    ));
                }
            };
            primitives.push(PrimitiveModel {
                positions,
                normals,
                tangents,
                uvs,
                indices,
                indexed_source,
                material,
            });
        }
        meshes.push(MeshModel {
            index: mesh_idx,
            name: mesh_obj
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string),
            primitives,
        });
    }
    let node_values = object_array(&glb.doc, "nodes")?;
    if node_values.is_empty() {
        return Err(Error::new(
            "UNSUPPORTED_CONTENT",
            "convert_basis requires at least one node",
            "Use a GLB containing a static scene hierarchy.",
        ));
    }
    struct RawNode {
        name: Option<String>,
        extras: Option<Value>,
        bk_id: Option<Value>,
        mesh: Option<usize>,
        children: Vec<usize>,
        local_source: Mat4,
    }
    let mut raw_nodes = Vec::with_capacity(node_values.len());
    for (node_idx, node) in node_values.iter().enumerate() {
        let obj = node.as_object().ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                "node must be an object",
                "Pass a valid GLB 2.0 file.",
            )
        })?;
        if obj.get("skin").is_some_and(|value| !value.is_null()) {
            return Err(Error::new(
                "DYNAMIC_CONTENT",
                format!("node {node_idx} has a skin"),
                "First-sample coordinate copy rejects skinned/dynamic content.",
            ));
        }
        if obj.get("weights").is_some_and(|value| !value.is_null()) {
            return Err(Error::new(
                "DYNAMIC_CONTENT",
                format!("node {node_idx} has morph weights"),
                "First-sample coordinate copy rejects morph/dynamic content.",
            ));
        }
        let mesh = match obj.get("mesh") {
            None | Some(Value::Null) => None,
            Some(Value::Number(number)) => {
                let idx = number.as_u64().ok_or_else(|| {
                    Error::new(
                        "INVALID_GLB",
                        format!("node {node_idx} mesh index invalid"),
                        "Pass a valid GLB 2.0 file.",
                    )
                })? as usize;
                if idx >= meshes.len() {
                    return Err(Error::new(
                        "INVALID_GLB",
                        format!(
                            "node {node_idx} mesh index {idx} outside meshes array len {}",
                            meshes.len()
                        ),
                        "Pass a valid GLB 2.0 file.",
                    ));
                }
                Some(idx)
            }
            Some(_) => {
                return Err(Error::new(
                    "INVALID_GLB",
                    format!("node {node_idx} mesh index must be an integer"),
                    "Pass a valid GLB 2.0 file.",
                ));
            }
        };
        let children = match obj.get("children") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    let child = item.as_u64().ok_or_else(|| {
                        Error::new(
                            "INVALID_GLB",
                            format!("node {node_idx} child index must be an integer"),
                            "Pass a valid GLB 2.0 file.",
                        )
                    })? as usize;
                    if child >= node_values.len() {
                        return Err(Error::new(
                            "INVALID_GLB",
                            format!("node {node_idx} child {child} out of range"),
                            "Pass a valid GLB 2.0 file.",
                        ));
                    }
                    out.push(child);
                }
                out
            }
            Some(_) => {
                return Err(Error::new(
                    "INVALID_GLB",
                    format!("node {node_idx} children must be an array"),
                    "Pass a valid GLB 2.0 file.",
                ));
            }
        };
        let extras = obj.get("extras").filter(|value| !value.is_null()).cloned();
        let bk_id = extras
            .as_ref()
            .and_then(|extras| extras.get("bk_id"))
            .cloned();
        let local_source = parse_local_matrix_source(obj, &format!("node {node_idx}"))?;
        raw_nodes.push(RawNode {
            name: obj.get("name").and_then(Value::as_str).map(str::to_string),
            extras,
            bk_id,
            mesh,
            children,
            local_source,
        });
    }
    let mut parents: Vec<Option<usize>> = vec![None; raw_nodes.len()];
    for (node_idx, raw) in raw_nodes.iter().enumerate() {
        let mut seen_children = std::collections::BTreeSet::new();
        for &child in &raw.children {
            if child == node_idx {
                return Err(Error::new(
                    "INVALID_GLB",
                    format!("node {node_idx} is its own child"),
                    "Pass a valid GLB 2.0 file.",
                ));
            }
            if !seen_children.insert(child) {
                return Err(Error::new(
                    "INVALID_GLB",
                    format!("node {node_idx} lists child {child} more than once"),
                    "Pass a valid GLB 2.0 file.",
                ));
            }
            if let Some(previous) = parents[child] {
                return Err(Error::new(
                    "INVALID_GLB",
                    format!("node {child} has multiple parents ({previous} and {node_idx})"),
                    "Pass a valid GLB scene hierarchy.",
                ));
            }
            parents[child] = Some(node_idx);
        }
    }
    let scenes = object_array(&glb.doc, "scenes")?;
    if scenes.len() > 1 {
        return Err(Error::new(
            "UNSUPPORTED_CONTENT",
            "convert_basis supports one active scene in the first sample",
            "Use a GLB with a single static scene.",
        ));
    }
    let roots: Vec<usize> = if scenes.len() == 1 {
        if let Some(scene_idx) = glb.doc.get("scene").and_then(Value::as_u64) {
            if scene_idx != 0 {
                return Err(Error::new(
                    "INVALID_GLB",
                    format!("scene index {scene_idx} is out of range for one scene"),
                    "Pass a valid GLB 2.0 file.",
                ));
            }
        }
        let scene_obj = scenes[0].as_object().ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                "scene must be an object",
                "Pass a valid GLB 2.0 file.",
            )
        })?;
        let root_values = scene_obj
            .get("nodes")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                Error::new(
                    "INVALID_GLB",
                    "scene has no nodes array",
                    "Pass a valid GLB 2.0 file.",
                )
            })?;
        let mut out = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for item in root_values {
            let root = item.as_u64().ok_or_else(|| {
                Error::new(
                    "INVALID_GLB",
                    "scene root node must be an integer",
                    "Pass a valid GLB 2.0 file.",
                )
            })? as usize;
            if root >= raw_nodes.len() {
                return Err(Error::new(
                    "INVALID_GLB",
                    format!("scene root {root} out of range"),
                    "Pass a valid GLB 2.0 file.",
                ));
            }
            if !seen.insert(root) {
                return Err(Error::new(
                    "INVALID_GLB",
                    format!("scene lists root {root} more than once"),
                    "Pass a valid GLB 2.0 file.",
                ));
            }
            if parents[root].is_some() {
                return Err(Error::new(
                    "INVALID_GLB",
                    format!("scene root {root} is also a child of another node"),
                    "Pass a valid GLB scene hierarchy.",
                ));
            }
            out.push(root);
        }
        out
    } else {
        (0..raw_nodes.len())
            .filter(|&idx| parents[idx].is_none())
            .collect()
    };
    let mut visited = vec![false; raw_nodes.len()];
    fn visit(node: usize, raw_nodes: &[RawNode], visited: &mut [bool]) -> Result<()> {
        if visited[node] {
            return Err(Error::new(
                "INVALID_GLB",
                format!("node cycle or duplicate traversal at node {node}"),
                "Pass an acyclic GLB scene hierarchy.",
            ));
        }
        visited[node] = true;
        for &child in &raw_nodes[node].children {
            visit(child, raw_nodes, visited)?;
        }
        Ok(())
    }
    for &root in &roots {
        visit(root, &raw_nodes, &mut visited)?;
    }
    if !visited.iter().all(|visited| *visited) {
        return Err(Error::new(
            "UNSUPPORTED_CONTENT",
            "convert_basis rejects orphan nodes not reachable from the scene roots",
            "Include every static part in the scene or remove unused nodes.",
        ));
    }
    let nodes: Vec<NodeModel> = raw_nodes
        .into_iter()
        .enumerate()
        .map(|(index, raw)| NodeModel {
            index,
            name: raw.name,
            extras: raw.extras,
            bk_id: raw.bk_id,
            parent: parents[index],
            children: raw.children,
            mesh: raw.mesh,
            local_source: raw.local_source,
        })
        .collect();
    Ok(SourceModel {
        nodes,
        roots,
        meshes,
        materials,
    })
}

fn transform_target_local(source: &Mat4, forward: &Mat4, inverse: &Mat4) -> Mat4 {
    mat4_mul(&mat4_mul(forward, source), inverse)
}

fn node_target_worlds(
    nodes: &[NodeModel],
    roots: &[usize],
    locals_target: &[Mat4],
) -> Result<Vec<Mat4>> {
    let mut worlds = vec![mat4_identity(); nodes.len()];
    fn walk(
        node: usize,
        nodes: &[NodeModel],
        locals_target: &[Mat4],
        worlds: &mut [Mat4],
        seen: &mut [bool],
    ) -> Result<()> {
        if seen[node] {
            return Err(Error::new(
                "INVALID_GLB",
                "node hierarchy cycle",
                "Pass a valid GLB scene hierarchy.",
            ));
        }
        seen[node] = true;
        let world = match nodes[node].parent {
            Some(parent) => mat4_mul(&worlds[parent], &locals_target[node]),
            None => locals_target[node],
        };
        worlds[node] = world;
        for &child in &nodes[node].children {
            walk(child, nodes, locals_target, worlds, seen)?;
        }
        Ok(())
    }
    let mut seen = vec![false; nodes.len()];
    for &root in roots {
        if nodes[root].parent.is_some() {
            return Err(Error::new(
                "INVALID_GLB",
                "root node has a parent",
                "Pass a valid GLB scene hierarchy.",
            ));
        }
        walk(root, nodes, locals_target, &mut worlds, &mut seen)?;
    }
    if !seen.iter().all(|seen| *seen) {
        return Err(Error::new(
            "INVALID_GLB",
            "not all nodes reachable while computing world transforms",
            "Pass a complete GLB scene hierarchy.",
        ));
    }
    Ok(worlds)
}

fn transform_positions(forward: &Mat4, positions: &[[f64; 3]]) -> Vec<[f64; 3]> {
    positions
        .iter()
        .map(|&position| mat4_apply_point(forward, position))
        .collect()
}

fn rotate_normals(basis: &[[f64; 3]; 3], normals: &[[f64; 3]]) -> Vec<[f64; 3]> {
    normals
        .iter()
        .map(|&normal| {
            [
                basis[0][0] * normal[0] + basis[0][1] * normal[1] + basis[0][2] * normal[2],
                basis[1][0] * normal[0] + basis[1][1] * normal[1] + basis[1][2] * normal[2],
                basis[2][0] * normal[0] + basis[2][1] * normal[1] + basis[2][2] * normal[2],
            ]
        })
        .collect()
}

fn rotate_tangents(basis: &[[f64; 3]; 3], tangents: &[[f64; 4]]) -> Vec<[f64; 4]> {
    tangents
        .iter()
        .map(|&tangent| {
            [
                basis[0][0] * tangent[0] + basis[0][1] * tangent[1] + basis[0][2] * tangent[2],
                basis[1][0] * tangent[0] + basis[1][1] * tangent[1] + basis[1][2] * tangent[2],
                basis[2][0] * tangent[0] + basis[2][1] * tangent[1] + basis[2][2] * tangent[2],
                tangent[3],
            ]
        })
        .collect()
}

struct TargetGeometry {
    locals: Vec<Mat4>,
    worlds: Vec<Mat4>,
    meshes: Vec<MeshModel>,
}

fn target_geometry_from_source(
    source: &SourceModel,
    cfg: &TargetConfig,
    forward: &Mat4,
) -> Result<TargetGeometry> {
    let basis = target_basis_matrix(cfg);
    let (_, inverse, _) = source_to_target_matrix(cfg)?;
    let mut locals_target = Vec::with_capacity(source.nodes.len());
    for node in &source.nodes {
        locals_target.push(transform_target_local(
            &node.local_source,
            forward,
            &inverse,
        ));
    }
    let worlds = node_target_worlds(&source.nodes, &source.roots, &locals_target)?;
    let mut meshes_target = Vec::with_capacity(source.meshes.len());
    for mesh in &source.meshes {
        let mut primitives = Vec::with_capacity(mesh.primitives.len());
        for primitive in &mesh.primitives {
            primitives.push(PrimitiveModel {
                positions: transform_positions(forward, &primitive.positions),
                normals: primitive
                    .normals
                    .as_ref()
                    .map(|normals| rotate_normals(&basis, normals)),
                tangents: primitive
                    .tangents
                    .as_ref()
                    .map(|tangents| rotate_tangents(&basis, tangents)),
                uvs: primitive.uvs.clone(),
                indices: primitive.indices.clone(),
                indexed_source: primitive.indexed_source,
                material: primitive.material.clone(),
            });
        }
        meshes_target.push(MeshModel {
            index: mesh.index,
            name: mesh.name.clone(),
            primitives,
        });
    }
    Ok(TargetGeometry {
        locals: locals_target,
        worlds,
        meshes: meshes_target,
    })
}

fn build_material_references(
    source: &SourceModel,
    referenced_materials: BTreeMap<usize, Vec<Value>>,
) -> Value {
    let material_refs: Vec<Value> = referenced_materials
        .into_iter()
        .map(|(idx, refs)| {
            let name = source
                .materials
                .get(idx)
                .and_then(|material| material.name.clone());
            json!({
                "material_index": idx,
                "material_name": name,
                "referenced_by_primitives": refs,
                "source_record_dependency": format!("parent GLB materials[{idx}] (textures/images not embedded)")
            })
        })
        .collect();
    json!({
        "self_contained": false,
        "embedded_materials": false,
        "embedded_textures": false,
        "embedded_images": false,
        "dependency": "Parent GLB material definitions, textures and images are referenced by material_index/name and are not embedded in this geometry-only copy.",
        "materials": material_refs
    })
}

fn expected_material_references(source: &SourceModel) -> Value {
    let mut referenced: BTreeMap<usize, Vec<Value>> = BTreeMap::new();
    for mesh in &source.meshes {
        for (prim_idx, prim) in mesh.primitives.iter().enumerate() {
            if let Some(material) = &prim.material {
                referenced
                    .entry(material.index)
                    .or_default()
                    .push(json!({ "mesh": mesh.index, "primitive": prim_idx }));
            }
        }
    }
    build_material_references(source, referenced)
}

fn build_mesh_artifact(
    source: &SourceModel,
    meshes_target: &[MeshModel],
    cfg: &TargetConfig,
    locals_target: &[Mat4],
    worlds: &[Mat4],
    source_bounds: &Value,
    target_bounds: &Value,
) -> Result<Value> {
    let (forward, inverse, q) = source_to_target_matrix(cfg)?;
    let manifest = build_manifest(cfg, &forward, &inverse, q, &source.roots);
    let mut node_jsons = Vec::with_capacity(source.nodes.len());
    for node in &source.nodes {
        let local_target = locals_target[node.index];
        let world_target = worlds[node.index];
        let mut obj = Map::new();
        obj.insert("index".into(), json!(node.index));
        obj.insert("name".into(), json!(node.name));
        obj.insert("bk_id".into(), json!(node.bk_id));
        obj.insert("extras".into(), json!(node.extras));
        obj.insert("parent".into(), json!(node.parent));
        obj.insert("children".into(), json!(node.children));
        obj.insert("mesh".into(), json!(node.mesh));
        obj.insert("source_local_matrix".into(), mat4_json(&node.local_source));
        obj.insert("local_matrix_target".into(), mat4_json(&local_target));
        obj.insert("world_matrix_target".into(), mat4_json(&world_target));
        obj.insert(
            "pivot_target_local".into(),
            vec3_json(mat4_translation(&local_target)),
        );
        obj.insert(
            "pivot_target_world".into(),
            vec3_json(mat4_translation(&world_target)),
        );
        node_jsons.push(Value::Object(obj));
    }
    let mut mesh_jsons = Vec::with_capacity(source.meshes.len());
    let mut referenced_materials: BTreeMap<usize, Vec<Value>> = BTreeMap::new();
    for mesh in meshes_target {
        let mut prim_jsons = Vec::with_capacity(mesh.primitives.len());
        for (prim_idx, primitive) in mesh.primitives.iter().enumerate() {
            let mut attrs = Map::new();
            attrs.insert(
                "POSITION".into(),
                Value::Array(
                    primitive
                        .positions
                        .iter()
                        .map(|&position| vec3_json(position))
                        .collect(),
                ),
            );
            if let Some(normals) = &primitive.normals {
                attrs.insert(
                    "NORMAL".into(),
                    Value::Array(normals.iter().map(|&normal| vec3_json(normal)).collect()),
                );
            }
            if let Some(tangents) = &primitive.tangents {
                attrs.insert(
                    "TANGENT".into(),
                    Value::Array(tangents.iter().map(|&tangent| vec4_json(tangent)).collect()),
                );
            }
            if let Some(uvs) = &primitive.uvs {
                attrs.insert(
                    "TEXCOORD_0".into(),
                    Value::Array(
                        uvs.iter()
                            .map(|&uv| json!([clean_zero(uv[0]), clean_zero(uv[1])]))
                            .collect(),
                    ),
                );
            }
            let material_binding = match &primitive.material {
                Some(material) => {
                    referenced_materials
                        .entry(material.index)
                        .or_default()
                        .push(json!({ "mesh": mesh.index, "primitive": prim_idx }));
                    json!({
                        "material_index": material.index,
                        "material_name": material.name,
                        "self_contained": false,
                        "dependency": format!("parent GLB materials[{}]", material.index)
                    })
                }
                None => json!({
                    "material_index": Value::Null,
                    "material_name": Value::Null,
                    "self_contained": false,
                    "dependency": Value::Null
                }),
            };
            prim_jsons.push(json!({
                "primitive_index": prim_idx,
                "mode": "TRIANGLES",
                "attributes": attrs,
                "indices": primitive.indices,
                "indexed_source": primitive.indexed_source,
                "vertex_count": primitive.positions.len(),
                "triangle_count": primitive.indices.len() / 3,
                "triangles_oriented": true,
                "material_binding": material_binding
            }));
        }
        mesh_jsons.push(json!({
            "index": mesh.index,
            "name": mesh.name,
            "primitives": prim_jsons
        }));
    }
    let material_references = build_material_references(source, referenced_materials);
    Ok(json!({
        "schema": MESH_SCHEMA,
        "coordinate_manifest": manifest,
        "hierarchy": {
            "roots": source.roots,
            "node_count": source.nodes.len()
        },
        "bounds": {
            "source_world_meters": source_bounds,
            "target_world_units": target_bounds,
            "coordinate_space": "world bounds include node instances and target units"
        },
        "nodes": node_jsons,
        "meshes": mesh_jsons,
        "material_references": material_references
    }))
}

fn build_mapping(
    source: &SourceModel,
    cfg: &TargetConfig,
    locals: &[Mat4],
    worlds: &[Mat4],
) -> Value {
    let nodes: Vec<Value> = source
        .nodes
        .iter()
        .map(|node| {
            json!({
                "node_index": node.index,
                "name": node.name,
                "bk_id": node.bk_id,
                "parent": node.parent,
                "children": node.children,
                "mesh": node.mesh,
                "pivot_target_local": vec3_json(mat4_translation(&locals[node.index])),
                "pivot_target_world": vec3_json(mat4_translation(&worlds[node.index]))
            })
        })
        .collect();
    let instances: Vec<Value> = source
        .nodes
        .iter()
        .filter_map(|node| {
            node.mesh
                .map(|mesh| json!({ "node_index": node.index, "mesh": mesh }))
        })
        .collect();
    let meshes: Vec<Value> = source
        .meshes
        .iter()
        .map(|mesh| {
            let primitives: Vec<Value> = mesh
                .primitives
                .iter()
                .enumerate()
                .map(|(prim_idx, prim)| {
                    json!({
                        "primitive_index": prim_idx,
                        "vertex_count": prim.positions.len(),
                        "triangle_count": prim.indices.len() / 3,
                        "indexed_source": prim.indexed_source,
                        "material_binding": {
                            "material_index": prim.material.as_ref().map(|m| m.index),
                            "material_name": prim.material.as_ref().and_then(|m| m.name.clone())
                        }
                    })
                })
                .collect();
            json!({ "mesh_index": mesh.index, "name": mesh.name, "primitives": primitives })
        })
        .collect();
    json!({
        "target": {
            "left": cfg.left_token,
            "up": cfg.up_token,
            "front": cfg.front_token,
            "unit": cfg.unit,
            "meters_per_unit": cfg.meters_per_unit
        },
        "nodes": nodes,
        "instances": instances,
        "meshes": meshes
    })
}

#[derive(Debug, Clone, Copy)]
struct WorldBounds {
    min: [f64; 3],
    max: [f64; 3],
}

fn compute_world_bounds(
    nodes: &[NodeModel],
    meshes: &[MeshModel],
    worlds: &[Mat4],
) -> Option<WorldBounds> {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    let mut any = false;
    for node in nodes {
        let Some(mesh_idx) = node.mesh else { continue };
        let Some(mesh) = meshes.get(mesh_idx) else {
            continue;
        };
        for primitive in &mesh.primitives {
            for &position in &primitive.positions {
                let world = mat4_apply_point(&worlds[node.index], position);
                for c in 0..3 {
                    min[c] = min[c].min(world[c]);
                    max[c] = max[c].max(world[c]);
                    any = true;
                }
            }
        }
    }
    if any {
        Some(WorldBounds { min, max })
    } else {
        None
    }
}

fn bounds_json(bounds: Option<WorldBounds>) -> Value {
    match bounds {
        Some(bounds) => json!({
            "min": vec3_json(bounds.min),
            "max": vec3_json(bounds.max)
        }),
        None => Value::Null,
    }
}

fn parse_bounds(value: &Value, label: &str) -> Result<Option<WorldBounds>> {
    if value.is_null() {
        return Ok(None);
    }
    let obj = value.as_object().ok_or_else(|| {
        Error::new(
            "VERIFY_FAILED",
            format!("{label} must be an object or null"),
            "Re-derive the coordinate copy.",
        )
    })?;
    let min = parse_artifact_vec3(obj.get("min"), &format!("{label}.min"))?;
    let max = parse_artifact_vec3(obj.get("max"), &format!("{label}.max"))?;
    Ok(Some(WorldBounds { min, max }))
}

fn bounds_close(a: Option<WorldBounds>, b: Option<WorldBounds>, abs_tol: f64) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            vec3_close(a.min, b.min, abs_tol, 1e-8) && vec3_close(a.max, b.max, abs_tol, 1e-8)
        }
        _ => false,
    }
}

pub(crate) fn allowed_derive_keys(obj: &Map<String, Value>) -> Result<()> {
    allowed_keys(
        obj,
        &["action", "kind", "parent", "out", "target"],
        "params",
    )
}

pub(crate) fn allowed_verify_keys(obj: &Map<String, Value>) -> Result<()> {
    allowed_keys(
        obj,
        &["action", "kind", "parent", "artifact", "target"],
        "params",
    )
}

pub(crate) struct VerifyOutput {
    pub(crate) checks: Value,
    pub(crate) measurements: Value,
    pub(crate) mapping: Value,
}

pub(crate) fn derive(
    raw: &Map<String, Value>,
    parent_spec: &IdentitySpec,
    parent_path: &std::path::Path,
    parent_bytes: &[u8],
    out_str: &str,
) -> Result<(Value, Option<Vec<u8>>)> {
    let target_value = raw.get("target").ok_or_else(|| {
        invalid_option(
            "target is required for convert_basis",
            json!({ "field": "target" }),
        )
    })?;
    let cfg = parse_target_config(target_value)?;
    let source = parse_source_model(parent_bytes)?;
    let (forward, inverse, q) = source_to_target_matrix(&cfg)?;
    let manifest = build_manifest(&cfg, &forward, &inverse, q, &source.roots);
    let normalized_target = normalized_target_json(&cfg);
    let params = json!({
        "kind": "convert_basis",
        "target": normalized_target
    });
    if is_identity_target(&cfg) {
        let report = json!({
            "schema": DERIVE_SCHEMA,
            "ok": true,
            "action": "derive",
            "kind": "convert_basis",
            "status": "skipped",
            "reason": "identity_coordinate_conversion",
            "parent": file_summary(parent_spec, parent_path, parent_bytes.len()),
            "artifact": Value::Null,
            "params": params,
            "tool_versions": tool_versions(),
            "coordinate_manifest": manifest,
            "mapping": { "nodes": [], "instances": [], "meshes": [] },
            "measurements": {
                "parent_bytes": parent_bytes.len(),
                "artifact_bytes": Value::Null,
                "byte_delta": 0
            },
            "checks": { "applied": false, "identity": true },
            "losses": []
        });
        return Ok((report, None));
    }
    let geometry = target_geometry_from_source(&source, &cfg, &forward)?;
    let source_locals: Vec<Mat4> = source.nodes.iter().map(|node| node.local_source).collect();
    let source_worlds = node_target_worlds(&source.nodes, &source.roots, &source_locals)?;
    let source_bounds = bounds_json(compute_world_bounds(
        &source.nodes,
        &source.meshes,
        &source_worlds,
    ));
    let target_bounds = bounds_json(compute_world_bounds(
        &source.nodes,
        &geometry.meshes,
        &geometry.worlds,
    ));
    let artifact = build_mesh_artifact(
        &source,
        &geometry.meshes,
        &cfg,
        &geometry.locals,
        &geometry.worlds,
        &source_bounds,
        &target_bounds,
    )?;
    let candidate = serde_json::to_vec(&artifact).map_err(|err| {
        Error::new(
            "ENCODE_FAILED",
            format!("cannot serialize coordinate copy artifact: {err}"),
            "Report this as an asset-copy defect.",
        )
    })?;
    let mapping = build_mapping(&source, &cfg, &geometry.locals, &geometry.worlds);
    let verified = verify_basis_bytes(parent_bytes, &candidate, raw)?;
    let report = json!({
        "schema": DERIVE_SCHEMA,
        "ok": true,
        "action": "derive",
        "kind": "convert_basis",
        "status": "applied",
        "reason": Value::Null,
        "parent": file_summary(parent_spec, parent_path, parent_bytes.len()),
        "artifact": { "path": out_str, "bytes": candidate.len() },
        "params": params,
        "tool_versions": tool_versions(),
        "coordinate_manifest": manifest,
        "mapping": mapping,
        "measurements": verified.measurements,
        "checks": verified.checks,
        "losses": {
            "geometry_lossless_under_coordinate_conversion": true,
            "materials_embedded": false,
            "textures_embedded": false,
            "images_embedded": false,
            "notes": "Only static geometry, hierarchy, local transforms, pivots, normals, tangents, UVs and material bindings are copied into a versioned JSON mesh/coordinate artifact. Material definitions and texture/image payloads remain dependencies on the direct parent GLB; source GLB/STL outputs are not replaced. No Blender scene scale_length is reapplied; target conversion is applied exactly once."
        }
    });
    Ok((report, Some(candidate)))
}

pub(crate) fn verify_basis_bytes(
    parent_bytes: &[u8],
    artifact_bytes: &[u8],
    raw: &Map<String, Value>,
) -> Result<VerifyOutput> {
    let target_value = raw.get("target").ok_or_else(|| {
        invalid_option(
            "target is required for convert_basis verification",
            json!({ "field": "target" }),
        )
    })?;
    let cfg = parse_target_config(target_value)?;
    if is_identity_target(&cfg) {
        return Err(Error::new(
            "NOT_APPLIED",
            "identity coordinate target is not a coordinate conversion benefit",
            "Authorize a real target basis/unit conversion.",
        ));
    }
    let source = parse_source_model(parent_bytes)?;
    let artifact: Value = serde_json::from_slice(artifact_bytes).map_err(|err| {
        Error::new(
            "VERIFY_FAILED",
            format!("coordinate artifact is not valid JSON: {err}"),
            "Re-derive the coordinate copy.",
        )
    })?;
    let artifact_obj = artifact.as_object().ok_or_else(|| {
        Error::new(
            "VERIFY_FAILED",
            "coordinate artifact root must be an object",
            "Re-derive the coordinate copy.",
        )
    })?;
    if artifact_obj.get("schema").and_then(Value::as_str) != Some(MESH_SCHEMA) {
        return Err(Error::new(
            "VERIFY_FAILED",
            "coordinate artifact schema is not bk.asset-copy.mesh/1",
            "Re-derive the coordinate copy.",
        ));
    }
    for key in artifact_obj.keys() {
        if !matches!(
            key.as_str(),
            "schema"
                | "coordinate_manifest"
                | "hierarchy"
                | "bounds"
                | "nodes"
                | "meshes"
                | "material_references"
        ) {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("coordinate artifact contains unknown top-level field {key}"),
                "Extension or unknown fields in coordinate artifacts are rejected.",
            ));
        }
    }
    let manifest = artifact_obj.get("coordinate_manifest").ok_or_else(|| {
        Error::new(
            "VERIFY_FAILED",
            "coordinate manifest is missing",
            "Re-derive the coordinate copy.",
        )
    })?;
    let (forward, inverse, q) = source_to_target_matrix(&cfg)?;
    let expected_manifest = build_manifest(&cfg, &forward, &inverse, q, &source.roots);
    if manifest != &expected_manifest {
        return Err(Error::new(
            "VERIFY_FAILED",
            "artifact coordinate manifest does not match the authorized target and source hierarchy",
            "Wrong target, swapped axes or tampered metadata is rejected; re-derive with the authorized target.",
        ));
    }
    let expected_locals: Vec<Mat4> = source
        .nodes
        .iter()
        .map(|node| transform_target_local(&node.local_source, &forward, &inverse))
        .collect();
    let source_locals: Vec<Mat4> = source.nodes.iter().map(|node| node.local_source).collect();
    let source_worlds = node_target_worlds(&source.nodes, &source.roots, &source_locals)?;
    let expected_worlds = node_target_worlds(&source.nodes, &source.roots, &expected_locals)?;
    let source_bounds = compute_world_bounds(&source.nodes, &source.meshes, &source_worlds);
    let bounds_obj = artifact_obj
        .get("bounds")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            Error::new(
                "VERIFY_FAILED",
                "artifact bounds object is missing",
                "Re-derive the coordinate copy.",
            )
        })?;
    let declared_source_bounds = parse_bounds(
        bounds_obj
            .get("source_world_meters")
            .unwrap_or(&Value::Null),
        "bounds.source_world_meters",
    )?;
    let declared_target_bounds = parse_bounds(
        bounds_obj.get("target_world_units").unwrap_or(&Value::Null),
        "bounds.target_world_units",
    )?;
    if !bounds_close(source_bounds, declared_source_bounds, 1e-5) {
        return Err(Error::new(
            "VERIFY_FAILED",
            "artifact source world bounds disagree with source geometry",
            "Re-derive the coordinate copy.",
        ));
    }
    let artifact_nodes = artifact_obj
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            Error::new(
                "VERIFY_FAILED",
                "artifact nodes array is missing",
                "Re-derive the coordinate copy.",
            )
        })?;
    if artifact_nodes.len() != source.nodes.len() {
        return Err(Error::new(
            "VERIFY_FAILED",
            format!(
                "artifact node count {} does not match source {}",
                artifact_nodes.len(),
                source.nodes.len()
            ),
            "Missing or extra parts must be rejected.",
        ));
    }
    let artifact_hierarchy = artifact_obj
        .get("hierarchy")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            Error::new(
                "VERIFY_FAILED",
                "artifact hierarchy object is missing",
                "Re-derive the coordinate copy.",
            )
        })?;
    for key in artifact_hierarchy.keys() {
        if !matches!(key.as_str(), "roots" | "node_count") {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("artifact hierarchy contains unknown field {key}"),
                "Re-derive the coordinate copy.",
            ));
        }
    }
    let roots_json = json!(source.roots);
    if artifact_hierarchy.get("roots") != Some(&roots_json)
        || artifact_hierarchy.get("node_count").and_then(Value::as_u64)
            != Some(source.nodes.len() as u64)
    {
        return Err(Error::new(
            "VERIFY_FAILED",
            "artifact hierarchy roots or node count changed",
            "Hierarchy must match source. Re-derive the coordinate copy.",
        ));
    }
    let mut artifact_worlds: Vec<Mat4> = Vec::with_capacity(source.nodes.len());
    let mut max_local_error = 0.0f64;
    let mut max_world_error = 0.0f64;
    let mut max_inverse_pivot_error = 0.0f64;
    let mut max_forward_pivot_error = 0.0f64;
    for (idx, node_json) in artifact_nodes.iter().enumerate() {
        let obj = node_json.as_object().ok_or_else(|| {
            Error::new(
                "VERIFY_FAILED",
                "artifact node must be an object",
                "Re-derive the coordinate copy.",
            )
        })?;
        for key in obj.keys() {
            if !matches!(
                key.as_str(),
                "index"
                    | "name"
                    | "bk_id"
                    | "extras"
                    | "parent"
                    | "children"
                    | "mesh"
                    | "source_local_matrix"
                    | "local_matrix_target"
                    | "world_matrix_target"
                    | "pivot_target_local"
                    | "pivot_target_world"
            ) {
                return Err(Error::new(
                    "VERIFY_FAILED",
                    format!("artifact node {idx} contains unknown field {key}"),
                    "Re-derive the coordinate copy.",
                ));
            }
        }
        let node = &source.nodes[idx];
        let expected_parent_json = json!(node.parent);
        let expected_children_json = json!(node.children);
        let expected_mesh_json = json!(node.mesh);
        let expected_bk_id_json = json!(node.bk_id);
        if obj.get("index").and_then(Value::as_u64) != Some(idx as u64)
            || obj.get("name").and_then(Value::as_str) != node.name.as_deref()
            || obj.get("parent") != Some(&expected_parent_json)
            || obj.get("children") != Some(&expected_children_json)
            || obj.get("mesh") != Some(&expected_mesh_json)
            || obj.get("bk_id") != Some(&expected_bk_id_json)
        {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("artifact node {idx} hierarchy/part identity differs from source"),
                "Preserve node indices, names, bk_id extras, parent/children and mesh references.",
            ));
        }
        let extras_expected = json!(node.extras);
        if obj.get("extras") != Some(&extras_expected) {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("artifact node {idx} extras changed"),
                "Preserve node extras, including bk_id/bk_label part metadata.",
            ));
        }
        let local_target = parse_mat4_row_major(
            obj.get("local_matrix_target").ok_or_else(|| {
                Error::new(
                    "VERIFY_FAILED",
                    format!("artifact node {idx} lacks local_matrix_target"),
                    "Re-derive the coordinate copy.",
                )
            })?,
            &format!("node {idx}.local_matrix_target"),
        )?;
        let world_target = parse_mat4_row_major(
            obj.get("world_matrix_target").ok_or_else(|| {
                Error::new(
                    "VERIFY_FAILED",
                    format!("artifact node {idx} lacks world_matrix_target"),
                    "Re-derive the coordinate copy.",
                )
            })?,
            &format!("node {idx}.world_matrix_target"),
        )?;
        artifact_worlds.push(world_target);
        let source_local = parse_mat4_row_major(
            obj.get("source_local_matrix").ok_or_else(|| {
                Error::new(
                    "VERIFY_FAILED",
                    format!("artifact node {idx} lacks source_local_matrix"),
                    "Re-derive the coordinate copy.",
                )
            })?,
            &format!("node {idx}.source_local_matrix"),
        )?;
        if !compare_mat4_close(&source_local, &node.local_source, 1e-6, 1e-9) {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("artifact node {idx} source_local_matrix differs from source GLB"),
                "Do not alter source transform records.",
            ));
        }
        if !compare_mat4_close(&local_target, &expected_locals[idx], 1e-6, 1e-9) {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("artifact node {idx} local_matrix_target disagrees with authorized coordinate conversion"),
                "Local transforms and pivots must be conjugated by source_to_target.",
            ));
        }
        if !compare_mat4_close(&world_target, &expected_worlds[idx], 1e-5, 1e-8) {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!(
                    "artifact node {idx} world_matrix_target disagrees with recomputed hierarchy"
                ),
                "Re-derive the coordinate copy.",
            ));
        }
        max_local_error = max_local_error.max(max_mat4_error(&local_target, &expected_locals[idx]));
        max_world_error = max_world_error.max(max_mat4_error(&world_target, &expected_worlds[idx]));
        let local_pivot = parse_artifact_vec3(
            obj.get("pivot_target_local"),
            &format!("node {idx}.pivot_target_local"),
        )?;
        let world_pivot = parse_artifact_vec3(
            obj.get("pivot_target_world"),
            &format!("node {idx}.pivot_target_world"),
        )?;
        let expected_local_pivot = mat4_translation(&expected_locals[idx]);
        let expected_world_pivot = mat4_translation(&expected_worlds[idx]);
        for c in 0..3 {
            max_forward_pivot_error = max_forward_pivot_error
                .max((local_pivot[c] - expected_local_pivot[c]).abs())
                .max((world_pivot[c] - expected_world_pivot[c]).abs());
        }
        if !vec3_close(local_pivot, expected_local_pivot, 1e-5, 1e-8)
            || !vec3_close(world_pivot, expected_world_pivot, 1e-4, 1e-8)
        {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("artifact node {idx} target pivots differ from authorized conversion"),
                "Re-derive the coordinate copy.",
            ));
        }
        let inverse_world_pivot = mat4_apply_point(&inverse, world_pivot);
        let source_world_pivot = mat4_translation(&source_worlds[idx]);
        for c in 0..3 {
            max_inverse_pivot_error =
                max_inverse_pivot_error.max((inverse_world_pivot[c] - source_world_pivot[c]).abs());
        }
        if !vec3_close(inverse_world_pivot, source_world_pivot, 1e-5, 1e-8) {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("artifact node {idx} world pivot fails independent inverse transform"),
                "Re-derive the coordinate copy.",
            ));
        }
    }
    let artifact_meshes = artifact_obj
        .get("meshes")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            Error::new(
                "VERIFY_FAILED",
                "artifact meshes array is missing",
                "Re-derive the coordinate copy.",
            )
        })?;
    if artifact_meshes.len() != source.meshes.len() {
        return Err(Error::new(
            "VERIFY_FAILED",
            format!(
                "artifact mesh count {} does not match source {}",
                artifact_meshes.len(),
                source.meshes.len()
            ),
            "Missing or extra meshes must be rejected.",
        ));
    }
    let basis = target_basis_matrix(&cfg);
    let basis_transpose = [
        [basis[0][0], basis[1][0], basis[2][0]],
        [basis[0][1], basis[1][1], basis[2][1]],
        [basis[0][2], basis[1][2], basis[2][2]],
    ];
    let q_sq = q * q;
    let mut max_forward_pos_error = 0.0f64;
    let mut max_inverse_pos_error = 0.0f64;
    let mut max_forward_normal_error = 0.0f64;
    let mut max_inverse_normal_error = 0.0f64;
    let mut max_forward_tangent_error = 0.0f64;
    let mut max_inverse_tangent_error = 0.0f64;
    let mut max_uv_error = 0.0f64;
    let mut max_face_cross_error = 0.0f64;
    let mut max_inverse_world_error = 0.0f64;
    let mut max_forward_world_error = 0.0f64;
    let mut oriented_triangles_checked = 0usize;
    let mut total_vertices = 0usize;
    let mut total_triangles = 0usize;
    let mut total_bindings = 0usize;
    let mut actual_target_bounds: Option<WorldBounds> = None;
    for (mesh_idx, mesh_json) in artifact_meshes.iter().enumerate() {
        let mesh_obj = mesh_json.as_object().ok_or_else(|| {
            Error::new(
                "VERIFY_FAILED",
                "artifact mesh must be an object",
                "Re-derive the coordinate copy.",
            )
        })?;
        for key in mesh_obj.keys() {
            if !matches!(key.as_str(), "index" | "name" | "primitives") {
                return Err(Error::new(
                    "VERIFY_FAILED",
                    format!("artifact mesh {mesh_idx} contains unknown field {key}"),
                    "Re-derive the coordinate copy.",
                ));
            }
        }
        let mesh = &source.meshes[mesh_idx];
        if mesh_obj.get("index").and_then(Value::as_u64) != Some(mesh_idx as u64)
            || mesh_obj.get("name").and_then(Value::as_str) != mesh.name.as_deref()
        {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("artifact mesh {mesh_idx} index/name differs from source"),
                "Preserve mesh identity and ordering.",
            ));
        }
        let prims = mesh_obj
            .get("primitives")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                Error::new(
                    "VERIFY_FAILED",
                    format!("artifact mesh {mesh_idx} primitives missing"),
                    "Re-derive the coordinate copy.",
                )
            })?;
        if prims.len() != mesh.primitives.len() {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("artifact mesh {mesh_idx} primitive count changed"),
                "Missing primitives must be rejected.",
            ));
        }
        for (prim_idx, prim_json) in prims.iter().enumerate() {
            let prim_obj = prim_json.as_object().ok_or_else(|| {
                Error::new(
                    "VERIFY_FAILED",
                    "artifact primitive must be an object",
                    "Re-derive the coordinate copy.",
                )
            })?;
            for key in prim_obj.keys() {
                if !matches!(
                    key.as_str(),
                    "primitive_index"
                        | "mode"
                        | "attributes"
                        | "indices"
                        | "indexed_source"
                        | "vertex_count"
                        | "triangle_count"
                        | "triangles_oriented"
                        | "material_binding"
                ) {
                    return Err(Error::new(
                        "VERIFY_FAILED",
                        format!("artifact mesh {mesh_idx} primitive {prim_idx} contains unknown field {key}"),
                        "Re-derive the coordinate copy.",
                    ));
                }
            }
            let prim = &mesh.primitives[prim_idx];
            let label = format!("mesh {mesh_idx} primitive {prim_idx}");
            if prim_obj.get("primitive_index").and_then(Value::as_u64) != Some(prim_idx as u64)
                || prim_obj.get("mode").and_then(Value::as_str) != Some("TRIANGLES")
                || prim_obj.get("indexed_source").and_then(Value::as_bool)
                    != Some(prim.indexed_source)
                || prim_obj.get("vertex_count").and_then(Value::as_u64)
                    != Some(prim.positions.len() as u64)
                || prim_obj.get("triangle_count").and_then(Value::as_u64)
                    != Some((prim.indices.len() / 3) as u64)
                || prim_obj.get("triangles_oriented").and_then(Value::as_bool) != Some(true)
            {
                return Err(Error::new(
                    "VERIFY_FAILED",
                    format!("{label} artifact primitive metadata differs from source"),
                    "Preserve primitive indices, triangle counts and orientation declarations.",
                ));
            }
            let binding = prim_obj
                .get("material_binding")
                .and_then(Value::as_object)
                .ok_or_else(|| {
                    Error::new(
                        "VERIFY_FAILED",
                        format!("{label} material_binding missing"),
                        "Re-derive the coordinate copy.",
                    )
                })?;
            for key in binding.keys() {
                if !matches!(
                    key.as_str(),
                    "material_index" | "material_name" | "self_contained" | "dependency"
                ) {
                    return Err(Error::new(
                        "VERIFY_FAILED",
                        format!("{label} material_binding contains unknown field {key}"),
                        "Re-derive the coordinate copy.",
                    ));
                }
            }
            let expected_material_index = json!(prim.material.as_ref().map(|m| m.index));
            let expected_material_name = json!(prim.material.as_ref().and_then(|m| m.name.clone()));
            if binding.get("material_index") != Some(&expected_material_index)
                || binding.get("material_name") != Some(&expected_material_name)
                || binding.get("self_contained").and_then(Value::as_bool) != Some(false)
            {
                return Err(Error::new(
                    "VERIFY_FAILED",
                    format!("{label} material binding changed or falsely claims self-containment"),
                    "Preserve material bindings and mark geometry-only material references as non-self-contained.",
                ));
            }
            if let Some(material) = &prim.material {
                total_bindings += 1;
                let dep_expected = format!("materials[{}]", material.index);
                let dependency = binding
                    .get("dependency")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if dependency.is_empty() || !dependency.contains(&dep_expected) {
                    return Err(Error::new(
                        "VERIFY_FAILED",
                        format!("{label} material dependency is missing or unclear"),
                        "Record explicit parent-GLB material dependency.",
                    ));
                }
            }
            let indices = prim_obj
                .get("indices")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    Error::new(
                        "VERIFY_FAILED",
                        format!("{label} indices array missing"),
                        "Re-derive the coordinate copy.",
                    )
                })?;
            let mut artifact_indices = Vec::with_capacity(indices.len());
            for item in indices {
                let index = item.as_u64().ok_or_else(|| {
                    Error::new(
                        "VERIFY_FAILED",
                        format!("{label} index must be an integer"),
                        "Re-derive the coordinate copy.",
                    )
                })? as u32;
                artifact_indices.push(index);
            }
            if artifact_indices != prim.indices {
                return Err(Error::new(
                    "VERIFY_FAILED",
                    format!("{label} ordered triangle indices changed"),
                    "Preserve ordered triangle indices; do not flip faces or reorder vertices.",
                ));
            }
            let attrs = prim_obj
                .get("attributes")
                .and_then(Value::as_object)
                .ok_or_else(|| {
                    Error::new(
                        "VERIFY_FAILED",
                        format!("{label} attributes missing"),
                        "Re-derive the coordinate copy.",
                    )
                })?;
            for key in attrs.keys() {
                if !matches!(
                    key.as_str(),
                    "POSITION" | "NORMAL" | "TANGENT" | "TEXCOORD_0"
                ) {
                    return Err(Error::new(
                        "VERIFY_FAILED",
                        format!("{label} artifact added unsupported attribute {key}"),
                        "Re-derive the coordinate copy.",
                    ));
                }
            }
            if attrs.contains_key("NORMAL") != prim.normals.is_some()
                || attrs.contains_key("TANGENT") != prim.tangents.is_some()
                || attrs.contains_key("TEXCOORD_0") != prim.uvs.is_some()
            {
                return Err(Error::new(
                    "VERIFY_FAILED",
                    format!("{label} attribute set differs from source"),
                    "Preserve normals, tangents and UV presence/counts.",
                ));
            }
            let artifact_positions = artifact_vec_array(
                attrs.get("POSITION").ok_or_else(|| {
                    Error::new(
                        "VERIFY_FAILED",
                        format!("{label} POSITION missing"),
                        "Re-derive the coordinate copy.",
                    )
                })?,
                3,
                &format!("{label} POSITION"),
            )?;
            if artifact_positions.len() != prim.positions.len() {
                return Err(Error::new(
                    "VERIFY_FAILED",
                    format!("{label} POSITION vertex count changed"),
                    "Do not drop or add vertices.",
                ));
            }
            let mut art_positions: Vec<[f64; 3]> = Vec::with_capacity(artifact_positions.len());
            for (v_idx, artifact_position) in artifact_positions.iter().enumerate() {
                let p_art = [
                    artifact_position[0],
                    artifact_position[1],
                    artifact_position[2],
                ];
                art_positions.push(p_art);
                let p_src = prim.positions[v_idx];
                let expected_target = mat4_apply_point(&forward, p_src);
                for c in 0..3 {
                    max_forward_pos_error =
                        max_forward_pos_error.max((p_art[c] - expected_target[c]).abs());
                }
                if !vec3_close(p_art, expected_target, 1e-5, 1e-8) {
                    return Err(Error::new(
                        "VERIFY_FAILED",
                        format!("{label} vertex {v_idx} target position disagrees with source_to_target * source"),
                        "Target coordinates must match the authorized anchors/axes/scale.",
                    ));
                }
                let inverse_source = mat4_apply_point(&inverse, p_art);
                for c in 0..3 {
                    max_inverse_pos_error =
                        max_inverse_pos_error.max((inverse_source[c] - p_src[c]).abs());
                }
                if !vec3_close(inverse_source, p_src, 1e-6, 1e-8) {
                    return Err(Error::new(
                        "VERIFY_FAILED",
                        format!("{label} vertex {v_idx} fails independent inverse transformation"),
                        "Recompute the inverse from target axes and scale; tampered metadata must fail.",
                    ));
                }
            }
            if let Some(source_normals) = &prim.normals {
                let art = artifact_vec_array(
                    attrs.get("NORMAL").unwrap(),
                    3,
                    &format!("{label} NORMAL"),
                )?;
                if art.len() != source_normals.len() {
                    return Err(Error::new(
                        "VERIFY_FAILED",
                        format!("{label} NORMAL count changed"),
                        "Preserve normals.",
                    ));
                }
                let expected_normals = rotate_normals(&basis, source_normals);
                let actual_normals: Vec<[f64; 3]> = art
                    .iter()
                    .map(|normal| [normal[0], normal[1], normal[2]])
                    .collect();
                let inverse_actual_normals = rotate_normals(&basis_transpose, &actual_normals);
                for (n_idx, actual) in actual_normals.iter().enumerate() {
                    let expected = expected_normals[n_idx];
                    let inverse_source = inverse_actual_normals[n_idx];
                    for c in 0..3 {
                        max_forward_normal_error =
                            max_forward_normal_error.max((actual[c] - expected[c]).abs());
                        max_inverse_normal_error = max_inverse_normal_error
                            .max((inverse_source[c] - source_normals[n_idx][c]).abs());
                    }
                    if !vec3_close(*actual, expected, 1e-5, 1e-8)
                        || !vec3_close(inverse_source, source_normals[n_idx], 1e-5, 1e-8)
                    {
                        return Err(Error::new(
                            "VERIFY_FAILED",
                            format!("{label} normal {n_idx} fails actual child inverse readback"),
                            "Preserve oriented normals under the proper target rotation; inverse uses actual child normals.",
                        ));
                    }
                }
            }
            if let Some(source_tangents) = &prim.tangents {
                let art = artifact_vec_array(
                    attrs.get("TANGENT").unwrap(),
                    4,
                    &format!("{label} TANGENT"),
                )?;
                if art.len() != source_tangents.len() {
                    return Err(Error::new(
                        "VERIFY_FAILED",
                        format!("{label} TANGENT count changed"),
                        "Preserve tangents.",
                    ));
                }
                let expected_tangents = rotate_tangents(&basis, source_tangents);
                let actual_tangents: Vec<[f64; 4]> = art
                    .iter()
                    .map(|tangent| [tangent[0], tangent[1], tangent[2], tangent[3]])
                    .collect();
                let inverse_actual_tangents = rotate_tangents(&basis_transpose, &actual_tangents);
                for (t_idx, actual) in actual_tangents.iter().enumerate() {
                    let expected = expected_tangents[t_idx];
                    let inverse_source = inverse_actual_tangents[t_idx];
                    for c in 0..4 {
                        max_forward_tangent_error =
                            max_forward_tangent_error.max((actual[c] - expected[c]).abs());
                        max_inverse_tangent_error = max_inverse_tangent_error
                            .max((inverse_source[c] - source_tangents[t_idx][c]).abs());
                    }
                    if !approx_close(actual[0], expected[0], 1e-5, 1e-8)
                        || !approx_close(actual[1], expected[1], 1e-5, 1e-8)
                        || !approx_close(actual[2], expected[2], 1e-5, 1e-8)
                        || !approx_close(actual[3], expected[3], 1e-6, 1e-9)
                        || !approx_close(inverse_source[0], source_tangents[t_idx][0], 1e-5, 1e-8)
                        || !approx_close(inverse_source[1], source_tangents[t_idx][1], 1e-5, 1e-8)
                        || !approx_close(inverse_source[2], source_tangents[t_idx][2], 1e-5, 1e-8)
                        || !approx_close(inverse_source[3], source_tangents[t_idx][3], 1e-6, 1e-9)
                    {
                        return Err(Error::new(
                            "VERIFY_FAILED",
                            format!("{label} tangent {t_idx} fails actual child inverse readback"),
                            "Preserve tangent xyz and handedness w; inverse uses actual child tangents.",
                        ));
                    }
                }
            }
            if let Some(source_uvs) = &prim.uvs {
                let art = artifact_vec_array(
                    attrs.get("TEXCOORD_0").unwrap(),
                    2,
                    &format!("{label} TEXCOORD_0"),
                )?;
                if art.len() != source_uvs.len() {
                    return Err(Error::new(
                        "VERIFY_FAILED",
                        format!("{label} TEXCOORD_0 count changed"),
                        "Preserve UVs.",
                    ));
                }
                for (u_idx, uv_art) in art.iter().enumerate() {
                    let uv_art = [uv_art[0], uv_art[1]];
                    let uv_src = source_uvs[u_idx];
                    for c in 0..2 {
                        max_uv_error = max_uv_error.max((uv_art[c] - uv_src[c]).abs());
                    }
                    if !approx_close(uv_art[0], uv_src[0], 1e-9, 1e-9)
                        || !approx_close(uv_art[1], uv_src[1], 1e-9, 1e-9)
                    {
                        return Err(Error::new(
                            "VERIFY_FAILED",
                            format!("{label} UV {u_idx} changed"),
                            "UV coordinates must be preserved unchanged.",
                        ));
                    }
                }
            }
            for tri_idx in (0..artifact_indices.len()).step_by(3) {
                let ia = artifact_indices[tri_idx] as usize;
                let ib = artifact_indices[tri_idx + 1] as usize;
                let ic = artifact_indices[tri_idx + 2] as usize;
                let source_a = prim.positions[ia];
                let source_b = prim.positions[ib];
                let source_c = prim.positions[ic];
                let cross_source =
                    vec_cross(vec_sub(source_b, source_a), vec_sub(source_c, source_a));
                let rotated = rotate_normals(&basis, &[cross_source])[0];
                let expected_cross = [rotated[0] * q_sq, rotated[1] * q_sq, rotated[2] * q_sq];
                let art_a = art_positions[ia];
                let art_b = art_positions[ib];
                let art_c = art_positions[ic];
                let actual_cross = vec_cross(vec_sub(art_b, art_a), vec_sub(art_c, art_a));
                for c in 0..3 {
                    max_face_cross_error =
                        max_face_cross_error.max((actual_cross[c] - expected_cross[c]).abs());
                }
                if !vec3_close(actual_cross, expected_cross, 1e-4, 1e-7) {
                    return Err(Error::new(
                        "VERIFY_FAILED",
                        format!("{label} oriented triangle winding/area changed"),
                        "Preserve ordered triangle faces; do not flip orientation.",
                    ));
                }
                oriented_triangles_checked += 1;
            }
            // Per-instance world points and actual child world bounds.
            for node in &source.nodes {
                if node.mesh != Some(mesh_idx) {
                    continue;
                }
                let source_world_matrix = source_worlds[node.index];
                let artifact_world_matrix = artifact_worlds[node.index];
                for (v_idx, &source_local_point) in prim.positions.iter().enumerate() {
                    let source_world_point =
                        mat4_apply_point(&source_world_matrix, source_local_point);
                    let expected_world_point = mat4_apply_point(&forward, source_world_point);
                    let artifact_world_point =
                        mat4_apply_point(&artifact_world_matrix, art_positions[v_idx]);
                    for c in 0..3 {
                        max_forward_world_error = max_forward_world_error
                            .max((artifact_world_point[c] - expected_world_point[c]).abs());
                    }
                    if !vec3_close(artifact_world_point, expected_world_point, 1e-4, 1e-8) {
                        return Err(Error::new(
                            "VERIFY_FAILED",
                            format!("{label} instance node {} vertex {v_idx} world point disagrees with forward conversion", node.index),
                            "Preserve every instance world point under target axes and units.",
                        ));
                    }
                    let inverse_world_point = mat4_apply_point(&inverse, artifact_world_point);
                    for c in 0..3 {
                        max_inverse_world_error = max_inverse_world_error
                            .max((inverse_world_point[c] - source_world_point[c]).abs());
                    }
                    if !vec3_close(inverse_world_point, source_world_point, 1e-5, 1e-8) {
                        return Err(Error::new(
                            "VERIFY_FAILED",
                            format!("{label} instance node {} vertex {v_idx} fails world inverse readback", node.index),
                            "Actual child instance world points must invert to source world points.",
                        ));
                    }
                    match &mut actual_target_bounds {
                        Some(bounds) => {
                            for c in 0..3 {
                                bounds.min[c] = bounds.min[c].min(artifact_world_point[c]);
                                bounds.max[c] = bounds.max[c].max(artifact_world_point[c]);
                            }
                        }
                        None => {
                            actual_target_bounds = Some(WorldBounds {
                                min: artifact_world_point,
                                max: artifact_world_point,
                            });
                        }
                    }
                }
            }
            total_vertices += prim.positions.len();
            total_triangles += prim.indices.len() / 3;
        }
    }
    if !bounds_close(actual_target_bounds, declared_target_bounds, 1e-4) {
        return Err(Error::new(
            "VERIFY_FAILED",
            "artifact target world bounds disagree with actual child geometry instances",
            "Re-derive the coordinate copy.",
        ));
    }
    let expected_material_refs = expected_material_references(&source);
    if artifact_obj.get("material_references") != Some(&expected_material_refs) {
        return Err(Error::new(
            "VERIFY_FAILED",
            "artifact material references or dependency declarations changed",
            "Preserve material bindings and explicit non-self-contained parent-GLB dependencies.",
        ));
    }
    let checks = json!({
        "raw_glb_valid": true,
        "embedded_self_contained_parent": true,
        "extension_free_parent": true,
        "coordinate_artifact_json_valid": true,
        "coordinate_manifest_matches_authorized_target": true,
        "target_axes_match_authorized": true,
        "handedness_proper_no_reflection": true,
        "target_values_match_forward": true,
        "inverse_positions_within_tolerance": true,
        "actual_normals_inverse_within_tolerance": true,
        "actual_tangents_inverse_within_tolerance": true,
        "oriented_faces_preserved": true,
        "hierarchy_preserved": true,
        "local_transforms_converted": true,
        "pivots_preserved": true,
        "instances_preserved": true,
        "world_instances_inverse_within_tolerance": true,
        "normals_tangents_uv_preserved": true,
        "material_bindings_preserved": true,
        "material_dependencies_explicit": true,
        "bounds_match_actual_geometry": true,
        "self_contained_parent": true
    });
    let measurements = json!({
        "parent_bytes": parent_bytes.len(),
        "artifact_bytes": artifact_bytes.len(),
        "byte_delta": artifact_bytes.len() as i64 - parent_bytes.len() as i64,
        "node_count": source.nodes.len(),
        "mesh_count": source.meshes.len(),
        "primitive_count": source.meshes.iter().map(|mesh| mesh.primitives.len()).sum::<usize>(),
        "vertex_count": total_vertices,
        "triangle_count": total_triangles,
        "instance_count": source.nodes.iter().filter(|node| node.mesh.is_some()).count(),
        "material_binding_count": total_bindings,
        "oriented_triangles_checked": oriented_triangles_checked,
        "max_local_matrix_error": max_local_error,
        "max_world_matrix_error": max_world_error,
        "max_forward_pivot_error": max_forward_pivot_error,
        "max_inverse_pivot_error": max_inverse_pivot_error,
        "max_forward_position_error": max_forward_pos_error,
        "max_inverse_position_error": max_inverse_pos_error,
        "max_forward_normal_error": max_forward_normal_error,
        "max_inverse_normal_error": max_inverse_normal_error,
        "max_forward_tangent_error": max_forward_tangent_error,
        "max_inverse_tangent_error": max_inverse_tangent_error,
        "max_uv_error": max_uv_error,
        "max_face_cross_error": max_face_cross_error,
        "max_forward_world_position_error": max_forward_world_error,
        "max_inverse_world_position_error": max_inverse_world_error,
        "bounds_source_world": bounds_json(source_bounds),
        "bounds_target_world": bounds_json(actual_target_bounds),
        "source_to_target": mat4_json(&forward),
        "target_to_source": mat4_json(&inverse),
        "target": normalized_target_json(&cfg)
    });
    Ok(VerifyOutput {
        checks,
        measurements,
        mapping: build_mapping(&source, &cfg, &expected_locals, &expected_worlds),
    })
}
