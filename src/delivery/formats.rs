use crate::runtime::io_error;
use crate::runtime::protocol::BkError;
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

use super::sha256;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Bounds {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl Bounds {
    pub fn from_point(point: [f64; 3]) -> Self {
        Self {
            min: point,
            max: point,
        }
    }

    pub fn extend(&mut self, point: [f64; 3]) {
        for axis in 0..3 {
            if point[axis] < self.min[axis] {
                self.min[axis] = point[axis];
            }
            if point[axis] > self.max[axis] {
                self.max[axis] = point[axis];
            }
        }
    }

    pub fn dimensions(&self) -> [f64; 3] {
        [
            self.max[0] - self.min[0],
            self.max[1] - self.min[1],
            self.max[2] - self.min[2],
        ]
    }

    pub fn to_json(self) -> Value {
        serde_json::json!({ "min": self.min, "max": self.max })
    }
}

pub fn bounds_from_json(value: &Value) -> Option<Bounds> {
    let min = value.get("min")?.as_array()?;
    let max = value.get("max")?.as_array()?;
    if min.len() != 3 || max.len() != 3 {
        return None;
    }
    let mut out = Bounds {
        min: [0.0; 3],
        max: [0.0; 3],
    };
    for axis in 0..3 {
        out.min[axis] = min[axis].as_f64()?;
        out.max[axis] = max[axis].as_f64()?;
    }
    Some(out)
}

pub fn bounds_match(a: &Bounds, b: &Bounds, tolerance: f64) -> bool {
    (0..3).all(|axis| {
        (a.min[axis] - b.min[axis]).abs() <= tolerance
            && (a.max[axis] - b.max[axis]).abs() <= tolerance
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct GlbMaterialTexture {
    pub channel: String,
    pub image: Option<String>,
    pub image_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GlbMaterial {
    pub name: String,
    pub textures: Vec<GlbMaterialTexture>,
    pub extensions: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GlbMaterialReference {
    pub primitive: usize,
    pub material_index: Option<u64>,
    pub material_name: Option<String>,
    pub double_sided: bool,
    pub triangles: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct GlbNode {
    pub name: String,
    pub id: Option<Value>,
    pub label: Option<String>,
    pub parent: Option<String>,
    pub has_mesh: bool,
    pub mesh: Option<usize>,
    pub triangles: u64,
    #[serde(skip)]
    pub material_references: Vec<GlbMaterialReference>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GlbImage {
    pub name: Option<String>,
    pub mime_type: Option<String>,
    pub stored: String,
    pub uri: Option<String>,
    pub buffer_view: Option<usize>,
    pub sha256: Option<String>,
    pub bytes: Option<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    #[serde(skip)]
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GlbReport {
    pub format: String,
    pub bytes: u64,
    pub gltf_version: String,
    pub generator: Option<String>,
    pub bounds_gltf_meters: Option<Bounds>,
    pub bounds_zup_meters: Option<Bounds>,
    pub dimensions_meters: Option<[f64; 3]>,
    pub triangles: u64,
    pub meshes: usize,
    pub nodes: Vec<GlbNode>,
    pub node_ids: Vec<Value>,
    pub duplicate_ids: Vec<Value>,
    pub materials: Vec<GlbMaterial>,
    pub images: Vec<GlbImage>,
    pub textures: usize,
    pub buffers: usize,
    pub external_uris: Vec<String>,
    pub extensions_used: Vec<String>,
    pub extensions_required: Vec<String>,
}

impl GlbReport {
    pub fn max_texture_edge_px(&self) -> Option<u64> {
        if self.images.is_empty() {
            return Some(0);
        }
        let mut maximum = 0u64;
        for image in &self.images {
            let (Some(width), Some(height)) = (image.width, image.height) else {
                return None;
            };
            maximum = maximum.max(u64::from(width).max(u64::from(height)));
        }
        (maximum > 0).then_some(maximum)
    }
}

struct NodeWalker<'a> {
    doc: &'a Value,
    bin: &'a [u8],
    raw_nodes: &'a [Value],
    visited: HashSet<usize>,
    nodes_out: Vec<GlbNode>,
    node_ids: Vec<Value>,
    id_counts: HashMap<String, usize>,
    bounds_gltf: Option<Bounds>,
    triangles: u64,
}

impl NodeWalker<'_> {
    fn walk(
        &mut self,
        index: usize,
        parent_world: &[[f64; 4]; 4],
        parent_id: Option<&str>,
    ) -> Result<(), BkError> {
        let doc = self.doc;
        let bin = self.bin;
        let raw_nodes = self.raw_nodes;
        if index >= raw_nodes.len() || !self.visited.insert(index) {
            return Ok(());
        }
        let node = &raw_nodes[index];
        let local = node_matrix(node)?;
        let world = matrix_multiply(parent_world, &local);
        let name = node
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("node-{index}"));
        let extras = node.get("extras");
        let id = extras.and_then(|e| e.get("bk_id")).cloned();
        let label = extras
            .and_then(|e| e.get("bk_label"))
            .and_then(Value::as_str)
            .map(str::to_string);
        if let Some(value) = &id {
            let key = match value {
                Value::String(text) => format!("s:{text}"),
                other => format!("j:{other}"),
            };
            *self.id_counts.entry(key).or_insert(0) += 1;
            self.node_ids.push(value.clone());
        }
        let mesh_index = node.get("mesh").and_then(Value::as_u64).map(|v| v as usize);
        self.nodes_out.push(GlbNode {
            name: name.clone(),
            id: id.clone(),
            label,
            parent: parent_id.map(str::to_string),
            has_mesh: mesh_index.is_some(),
            mesh: mesh_index,
            triangles: 0,
            material_references: Vec::new(),
        });
        let parent_name = Some(name.as_str());
        if let Some(mesh_index) = mesh_index {
            let mesh = doc
                .get("meshes")
                .and_then(|v| v.get(mesh_index))
                .ok_or_else(|| parse_glb_fail(format!("mesh {mesh_index} is missing")))?;
            let primitives = mesh
                .get("primitives")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let raw_materials = doc
                .get("materials")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let mut material_references = Vec::new();
            for (primitive_index, primitive) in primitives.iter().enumerate() {
                let mode = primitive.get("mode").and_then(Value::as_u64).unwrap_or(4);
                if mode != 4 {
                    return Err(parse_glb_fail(format!(
                        "mesh {mesh_index} primitive {primitive_index} uses mode {mode}; only TRIANGLES is supported"
                    )));
                }
                let position_accessor = primitive
                    .get("attributes")
                    .and_then(|a| a.get("POSITION"))
                    .and_then(Value::as_u64)
                    .ok_or_else(|| parse_glb_fail("primitive has no POSITION accessor"))?
                    as usize;
                let points = read_positions(doc, bin, position_accessor)?;
                for point in &points {
                    let world_point = transform_point(&world, *point);
                    match &mut self.bounds_gltf {
                        Some(bounds) => bounds.extend(world_point),
                        None => self.bounds_gltf = Some(Bounds::from_point(world_point)),
                    }
                }
                let indices = if let Some(index) = primitive.get("indices").and_then(Value::as_u64)
                {
                    read_indices_count(doc, bin, index as usize, points.len())?
                } else {
                    points.len()
                };
                if indices % 3 != 0 {
                    return Err(parse_glb_fail(format!(
                        "primitive has {indices} vertices/indices not divisible by 3"
                    )));
                }
                let triangles = (indices / 3) as u64;
                let material_index = match primitive.get("material") {
                    None | Some(Value::Null) => None,
                    Some(value) => Some(value.as_u64().ok_or_else(|| {
                        parse_glb_fail(format!(
                            "mesh {mesh_index} primitive {primitive_index} has invalid material index {value}"
                        ))
                    })?),
                };
                let (material_name, double_sided) = if let Some(index) = material_index {
                    let material = raw_materials.get(index as usize).ok_or_else(|| {
                        parse_glb_fail(format!(
                            "mesh {mesh_index} primitive {primitive_index} references missing material {index}"
                        ))
                    })?;
                    if !material.is_object() {
                        return Err(parse_glb_fail(format!(
                            "material {index} referenced by mesh {mesh_index} primitive {primitive_index} is not an object"
                        )));
                    }
                    let name = material
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    let double_sided = match material.get("doubleSided") {
                        None | Some(Value::Null) => false,
                        Some(Value::Bool(value)) => *value,
                        Some(_) => {
                            return Err(parse_glb_fail(format!(
                                "material {index} doubleSided must be a boolean"
                            )))
                        }
                    };
                    (name, double_sided)
                } else {
                    (None, false)
                };
                material_references.push(GlbMaterialReference {
                    primitive: primitive_index,
                    material_index,
                    material_name,
                    double_sided,
                    triangles,
                });
                self.triangles += triangles;
                if let Some(node) = self.nodes_out.last_mut() {
                    node.triangles += triangles;
                }
            }
            if let Some(node) = self.nodes_out.last_mut() {
                node.material_references = material_references;
            }
        }
        for child in node
            .get("children")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_u64)
        {
            self.walk(child as usize, &world, parent_name)?;
        }
        Ok(())
    }
}

fn parse_glb_fail(message: impl Into<String>) -> BkError {
    BkError::state(
        "INVALID_GLB",
        format!("GLB parse failed: {}", message.into()),
    )
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_f32_le(bytes: &[u8], offset: usize) -> Option<f32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(f32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn matrix_multiply(a: &[[f64; 4]; 4], b: &[[f64; 4]; 4]) -> [[f64; 4]; 4] {
    let mut out = [[0.0; 4]; 4];
    for row in 0..4 {
        for col in 0..4 {
            let mut sum = 0.0;
            for k in 0..4 {
                sum += a[row][k] * b[k][col];
            }
            out[row][col] = sum;
        }
    }
    out
}

fn identity() -> [[f64; 4]; 4] {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn transform_point(matrix: &[[f64; 4]; 4], point: [f64; 3]) -> [f64; 3] {
    [
        matrix[0][0] * point[0] + matrix[0][1] * point[1] + matrix[0][2] * point[2] + matrix[0][3],
        matrix[1][0] * point[0] + matrix[1][1] * point[1] + matrix[1][2] * point[2] + matrix[1][3],
        matrix[2][0] * point[0] + matrix[2][1] * point[1] + matrix[2][2] * point[2] + matrix[2][3],
    ]
}

fn node_matrix(node: &Value) -> Result<[[f64; 4]; 4], BkError> {
    if let Some(raw) = node.get("matrix").and_then(Value::as_array) {
        if raw.len() != 16 {
            return Err(parse_glb_fail("node matrix must contain 16 numbers"));
        }
        let mut values = [0.0; 16];
        for (index, item) in raw.iter().enumerate() {
            values[index] = item
                .as_f64()
                .ok_or_else(|| parse_glb_fail("node matrix contains a non-number"))?;
        }
        let mut matrix = [[0.0; 4]; 4];
        for col in 0..4 {
            for row in 0..4 {
                matrix[row][col] = values[col * 4 + row];
            }
        }
        return Ok(matrix);
    }
    let translation = node
        .get("translation")
        .and_then(Value::as_array)
        .map(|values| -> Result<[f64; 3], BkError> {
            if values.len() != 3 {
                return Err(parse_glb_fail("node translation must contain 3 numbers"));
            }
            Ok([
                values[0].as_f64().unwrap_or(0.0),
                values[1].as_f64().unwrap_or(0.0),
                values[2].as_f64().unwrap_or(0.0),
            ])
        })
        .transpose()?
        .unwrap_or([0.0, 0.0, 0.0]);
    let scale = node
        .get("scale")
        .and_then(Value::as_array)
        .map(|values| -> Result<[f64; 3], BkError> {
            if values.len() != 3 {
                return Err(parse_glb_fail("node scale must contain 3 numbers"));
            }
            Ok([
                values[0].as_f64().unwrap_or(1.0),
                values[1].as_f64().unwrap_or(1.0),
                values[2].as_f64().unwrap_or(1.0),
            ])
        })
        .transpose()?
        .unwrap_or([1.0, 1.0, 1.0]);
    let rotation = node
        .get("rotation")
        .and_then(Value::as_array)
        .map(|values| -> Result<[f64; 4], BkError> {
            if values.len() != 4 {
                return Err(parse_glb_fail("node rotation must contain 4 numbers"));
            }
            let mut out = [0.0; 4];
            for index in 0..4 {
                out[index] = values[index].as_f64().unwrap_or(0.0);
            }
            let length =
                (out[0] * out[0] + out[1] * out[1] + out[2] * out[2] + out[3] * out[3]).sqrt();
            if length > 0.0 {
                for value in &mut out {
                    *value /= length;
                }
            } else {
                out = [0.0, 0.0, 0.0, 1.0];
            }
            Ok(out)
        })
        .transpose()?
        .unwrap_or([0.0, 0.0, 0.0, 1.0]);
    let [x, y, z, w] = rotation;
    let r00 = 1.0 - 2.0 * (y * y + z * z);
    let r01 = 2.0 * (x * y - z * w);
    let r02 = 2.0 * (x * z + y * w);
    let r10 = 2.0 * (x * y + z * w);
    let r11 = 1.0 - 2.0 * (x * x + z * z);
    let r12 = 2.0 * (y * z - x * w);
    let r20 = 2.0 * (x * z - y * w);
    let r21 = 2.0 * (y * z + x * w);
    let r22 = 1.0 - 2.0 * (x * x + y * y);
    Ok([
        [
            r00 * scale[0],
            r01 * scale[1],
            r02 * scale[2],
            translation[0],
        ],
        [
            r10 * scale[0],
            r11 * scale[1],
            r12 * scale[2],
            translation[1],
        ],
        [
            r20 * scale[0],
            r21 * scale[1],
            r22 * scale[2],
            translation[2],
        ],
        [0.0, 0.0, 0.0, 1.0],
    ])
}

fn accessor_view<'a>(
    doc: &Value,
    bin: &'a [u8],
    accessor_index: usize,
) -> Result<(&'a [u8], usize, usize, usize, usize), BkError> {
    let accessor = doc
        .get("accessors")
        .and_then(|v| v.get(accessor_index))
        .ok_or_else(|| parse_glb_fail(format!("accessor {accessor_index} does not exist")))?;
    if accessor.get("sparse").is_some() {
        return Err(parse_glb_fail("sparse accessors are not supported"));
    }
    let buffer_view_index = accessor
        .get("bufferView")
        .and_then(Value::as_u64)
        .ok_or_else(|| parse_glb_fail(format!("accessor {accessor_index} has no bufferView")))?
        as usize;
    let buffer_view = doc
        .get("bufferViews")
        .and_then(|v| v.get(buffer_view_index))
        .ok_or_else(|| parse_glb_fail(format!("bufferView {buffer_view_index} does not exist")))?;
    if buffer_view
        .get("buffer")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        != 0
    {
        return Err(parse_glb_fail("only GLB buffer 0 is supported"));
    }
    let view_offset = buffer_view
        .get("byteOffset")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let view_length = buffer_view
        .get("byteLength")
        .and_then(Value::as_u64)
        .ok_or_else(|| parse_glb_fail("bufferView has no byteLength"))?
        as usize;
    let accessor_offset = accessor
        .get("byteOffset")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let count = accessor
        .get("count")
        .and_then(Value::as_u64)
        .ok_or_else(|| parse_glb_fail("accessor has no count"))? as usize;
    let stride = buffer_view
        .get("byteStride")
        .and_then(Value::as_u64)
        .map(|value| value as usize)
        .unwrap_or(0);
    let start = view_offset
        .checked_add(accessor_offset)
        .ok_or_else(|| parse_glb_fail("accessor offset overflow"))?;
    let end = view_offset
        .checked_add(view_length)
        .ok_or_else(|| parse_glb_fail("bufferView length overflow"))?;
    if end > bin.len() {
        return Err(parse_glb_fail(format!(
            "bufferView {buffer_view_index} exceeds BIN chunk ({} > {})",
            end,
            bin.len()
        )));
    }
    Ok((bin, start, end, count, stride))
}

fn read_positions(
    doc: &Value,
    bin: &[u8],
    accessor_index: usize,
) -> Result<Vec<[f64; 3]>, BkError> {
    let accessor = doc
        .get("accessors")
        .and_then(|v| v.get(accessor_index))
        .ok_or_else(|| parse_glb_fail("POSITION accessor missing"))?;
    if accessor.get("componentType").and_then(Value::as_u64) != Some(5126)
        || accessor.get("type").and_then(Value::as_str) != Some("VEC3")
    {
        return Err(parse_glb_fail("POSITION must be FLOAT VEC3"));
    }
    let (bytes, start, end, count, stride) = accessor_view(doc, bin, accessor_index)?;
    let stride = if stride == 0 { 12 } else { stride };
    if stride < 12 {
        return Err(parse_glb_fail("POSITION byteStride is smaller than 12"));
    }
    if count > 0 {
        let last = start
            .checked_add(
                stride
                    .checked_mul(count - 1)
                    .ok_or_else(|| parse_glb_fail("POSITION stride overflow"))?,
            )
            .and_then(|v| v.checked_add(12))
            .ok_or_else(|| parse_glb_fail("POSITION size overflow"))?;
        if last > end {
            return Err(parse_glb_fail(format!(
                "POSITION accessor exceeds bufferView ({last} > {end})"
            )));
        }
    }
    let mut points = Vec::with_capacity(count);
    for index in 0..count {
        let offset = start + index * stride;
        let x =
            read_f32_le(bytes, offset).ok_or_else(|| parse_glb_fail("truncated POSITION"))? as f64;
        let y = read_f32_le(bytes, offset + 4)
            .ok_or_else(|| parse_glb_fail("truncated POSITION"))? as f64;
        let z = read_f32_le(bytes, offset + 8)
            .ok_or_else(|| parse_glb_fail("truncated POSITION"))? as f64;
        if !x.is_finite() || !y.is_finite() || !z.is_finite() {
            return Err(parse_glb_fail("POSITION contains a non-finite value"));
        }
        points.push([x, y, z]);
    }
    Ok(points)
}

fn read_indices_count(
    doc: &Value,
    bin: &[u8],
    accessor_index: usize,
    vertex_count: usize,
) -> Result<usize, BkError> {
    let accessor = doc
        .get("accessors")
        .and_then(|v| v.get(accessor_index))
        .ok_or_else(|| parse_glb_fail("index accessor missing"))?;
    if accessor.get("type").and_then(Value::as_str) != Some("SCALAR") {
        return Err(parse_glb_fail("index accessor must be SCALAR"));
    }
    let component = accessor.get("componentType").and_then(Value::as_u64);
    let size = match component {
        Some(5121) => 1,
        Some(5123) => 2,
        Some(5125) => 4,
        _ => return Err(parse_glb_fail("unsupported index component type")),
    };
    let (bytes, start, end, count, stride) = accessor_view(doc, bin, accessor_index)?;
    let stride = if stride == 0 { size } else { stride };
    if stride < size {
        return Err(parse_glb_fail("index byteStride is too small"));
    }
    if count > 0 {
        let last = start
            .checked_add(
                stride
                    .checked_mul(count - 1)
                    .ok_or_else(|| parse_glb_fail("index stride overflow"))?,
            )
            .and_then(|v| v.checked_add(size))
            .ok_or_else(|| parse_glb_fail("index size overflow"))?;
        if last > end {
            return Err(parse_glb_fail("index accessor exceeds bufferView"));
        }
    }
    for index in 0..count {
        let offset = start + index * stride;
        let value = match component {
            Some(5121) => bytes[offset] as u64,
            Some(5123) => u16::from_le_bytes([bytes[offset], bytes[offset + 1]]) as u64,
            Some(5125) => {
                read_u32_le(bytes, offset).ok_or_else(|| parse_glb_fail("truncated index"))? as u64
            }
            _ => unreachable!(),
        };
        if value >= vertex_count as u64 {
            return Err(parse_glb_fail(format!(
                "index {value} is out of range for {vertex_count} vertices"
            )));
        }
    }
    Ok(count)
}

fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || bytes[..8] != [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a] {
        return None;
    }
    if &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some((width, height))
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 {
        return None;
    }
    let mut offset = 2usize;
    while offset + 4 <= bytes.len() {
        if bytes[offset] != 0xff {
            offset += 1;
            continue;
        }
        let marker = bytes[offset + 1];
        offset += 2;
        if marker == 0xd8 || marker == 0xd9 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        if offset + 2 > bytes.len() {
            return None;
        }
        let length = u16::from_be_bytes([bytes[offset], bytes[offset + 1]]) as usize;
        if length < 2 {
            return None;
        }
        let segment_start = offset + 2;
        if matches!(
            marker,
            0xc0 | 0xc1
                | 0xc2
                | 0xc3
                | 0xc5
                | 0xc6
                | 0xc7
                | 0xc9
                | 0xca
                | 0xcb
                | 0xcd
                | 0xce
                | 0xcf
        ) && segment_start + 5 <= bytes.len()
        {
            let height =
                u16::from_be_bytes([bytes[segment_start + 1], bytes[segment_start + 2]]) as u32;
            let width =
                u16::from_be_bytes([bytes[segment_start + 3], bytes[segment_start + 4]]) as u32;
            return Some((width, height));
        }
        offset += length;
    }
    None
}

fn image_dimensions(mime: Option<&str>, bytes: &[u8]) -> (Option<u32>, Option<u32>) {
    let dims = match mime {
        Some("image/png") => png_dimensions(bytes),
        Some("image/jpeg") => jpeg_dimensions(bytes),
        _ => png_dimensions(bytes).or_else(|| jpeg_dimensions(bytes)),
    };
    match dims {
        Some((width, height)) => (Some(width), Some(height)),
        None => (None, None),
    }
}

fn texture_channels(material: &Value) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    let mut add = |channel: &str, value: Option<&Value>| {
        if let Some(index) = value.and_then(|v| v.get("index")).and_then(Value::as_u64) {
            out.push((channel.to_string(), index as usize));
        }
    };
    add("normalTexture", material.get("normalTexture"));
    add("occlusionTexture", material.get("occlusionTexture"));
    add("emissiveTexture", material.get("emissiveTexture"));
    let pbr = material.get("pbrMetallicRoughness");
    add(
        "baseColorTexture",
        pbr.and_then(|p| p.get("baseColorTexture")),
    );
    add(
        "metallicRoughnessTexture",
        pbr.and_then(|p| p.get("metallicRoughnessTexture")),
    );
    out
}

pub fn parse_glb(path: &std::path::Path) -> Result<GlbReport, BkError> {
    let raw = std::fs::read(path)
        .map_err(|err| io_error(format!("Could not read GLB {}: {err}", path.display())))?;
    parse_glb_bytes(&raw)
}

pub fn parse_glb_bytes(raw: &[u8]) -> Result<GlbReport, BkError> {
    if raw.len() < 20 {
        return Err(parse_glb_fail("file is shorter than a GLB header"));
    }
    let magic = read_u32_le(raw, 0).unwrap_or(0);
    let version = read_u32_le(raw, 4).unwrap_or(0);
    let total = read_u32_le(raw, 8).unwrap_or(0) as usize;
    if magic != 0x46546c67 {
        return Err(parse_glb_fail("bad magic; expected glTF"));
    }
    if version != 2 {
        return Err(parse_glb_fail(format!("unsupported GLB version {version}")));
    }
    if total != raw.len() {
        return Err(parse_glb_fail(format!(
            "header length {total} does not match file length {}",
            raw.len()
        )));
    }
    let mut offset = 12usize;
    let mut json_chunk: Option<&[u8]> = None;
    let mut bin_chunk: &[u8] = &[];
    let mut bin_seen = false;
    while offset + 8 <= raw.len() {
        let chunk_len = read_u32_le(raw, offset).unwrap_or(0) as usize;
        let chunk_type = read_u32_le(raw, offset + 4).unwrap_or(0);
        let start = offset + 8;
        let end = start
            .checked_add(chunk_len)
            .ok_or_else(|| parse_glb_fail("chunk length overflow"))?;
        if end > raw.len() {
            return Err(parse_glb_fail("chunk extends past end of file"));
        }
        let chunk = &raw[start..end];
        match chunk_type {
            0x4e4f534a => {
                if json_chunk.is_some() {
                    return Err(parse_glb_fail("multiple JSON chunks"));
                }
                json_chunk = Some(chunk);
            }
            0x004e4942 => {
                if bin_seen {
                    return Err(parse_glb_fail("multiple BIN chunks"));
                }
                bin_seen = true;
                bin_chunk = chunk;
            }
            _ => {}
        }
        offset = end;
    }
    let json_bytes = json_chunk.ok_or_else(|| parse_glb_fail("missing JSON chunk"))?;
    let doc: Value = serde_json::from_slice(json_bytes)
        .map_err(|err| parse_glb_fail(format!("JSON chunk is invalid: {err}")))?;

    let mut external_uris = Vec::new();
    let buffers = doc
        .get("buffers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for (index, buffer) in buffers.iter().enumerate() {
        if let Some(uri) = buffer.get("uri").and_then(Value::as_str) {
            external_uris.push(format!("buffers[{index}]:{uri}"));
        }
    }
    if !buffers.is_empty() && bin_chunk.is_empty() {
        return Err(parse_glb_fail("buffer 0 has no BIN chunk"));
    }
    if let Some(declared) = buffers
        .first()
        .and_then(|b| b.get("byteLength"))
        .and_then(Value::as_u64)
    {
        if declared as usize > bin_chunk.len() {
            return Err(parse_glb_fail(format!(
                "buffer 0 declares {declared} bytes but BIN chunk has {}",
                bin_chunk.len()
            )));
        }
    }

    let mut images = Vec::new();
    let raw_images = doc
        .get("images")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for (index, image) in raw_images.iter().enumerate() {
        let name = image
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string);
        let mime_type = image
            .get("mimeType")
            .and_then(Value::as_str)
            .map(str::to_string);
        if let Some(uri) = image.get("uri").and_then(Value::as_str) {
            external_uris.push(format!("images[{index}]:{uri}"));
            images.push(GlbImage {
                name,
                mime_type,
                stored: "uri".into(),
                uri: Some(uri.to_string()),
                buffer_view: None,
                sha256: None,
                bytes: None,
                width: None,
                height: None,
                data: Vec::new(),
            });
            continue;
        }
        let view_index = match image.get("bufferView").and_then(Value::as_u64) {
            Some(value) => value as usize,
            None => {
                return Err(parse_glb_fail(format!(
                    "image {index} has no bufferView or uri"
                )))
            }
        };
        let view = doc
            .get("bufferViews")
            .and_then(|v| v.get(view_index))
            .ok_or_else(|| parse_glb_fail(format!("image bufferView {view_index} is missing")))?;
        if view.get("buffer").and_then(Value::as_u64).unwrap_or(0) != 0 {
            return Err(parse_glb_fail("image bufferView must refer to buffer 0"));
        }
        let view_offset = view.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
        let view_length = view
            .get("byteLength")
            .and_then(Value::as_u64)
            .ok_or_else(|| parse_glb_fail("image bufferView has no byteLength"))?
            as usize;
        let end = view_offset
            .checked_add(view_length)
            .ok_or_else(|| parse_glb_fail("image bufferView overflow"))?;
        if end > bin_chunk.len() {
            return Err(parse_glb_fail(format!(
                "image bufferView {view_index} exceeds BIN chunk"
            )));
        }
        let bytes = &bin_chunk[view_offset..end];
        let (width, height) = image_dimensions(mime_type.as_deref(), bytes);
        images.push(GlbImage {
            name,
            mime_type,
            stored: "embedded".into(),
            uri: None,
            buffer_view: Some(view_index),
            sha256: Some(sha256::hash_bytes(bytes)),
            bytes: Some(bytes.len() as u64),
            width,
            height,
            data: bytes.to_vec(),
        });
    }

    let textures = doc
        .get("textures")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let texture_image = |texture_index: usize| -> Option<usize> {
        textures
            .get(texture_index)
            .and_then(|texture| texture.get("source"))
            .and_then(Value::as_u64)
            .map(|value| value as usize)
    };

    let raw_materials = doc
        .get("materials")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut materials = Vec::new();
    for (index, material) in raw_materials.iter().enumerate() {
        let name = material
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("material-{index}"));
        let mut channels = texture_channels(material);
        channels.sort_by(|a, b| a.0.cmp(&b.0));
        let mut mapped = Vec::new();
        for (channel, texture_index) in channels {
            let image_index = texture_image(texture_index);
            mapped.push(GlbMaterialTexture {
                channel,
                image: image_index
                    .and_then(|i| images.get(i))
                    .and_then(|img| img.name.clone()),
                image_sha256: image_index
                    .and_then(|i| images.get(i))
                    .and_then(|img| img.sha256.clone()),
            });
        }
        let mut extensions = Vec::new();
        if let Some(map) = material.get("extensions").and_then(Value::as_object) {
            extensions.extend(map.keys().cloned());
            extensions.sort();
        }
        materials.push(GlbMaterial {
            name,
            textures: mapped,
            extensions,
        });
    }

    let raw_nodes = doc
        .get("nodes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut parent_map: Vec<Option<usize>> = vec![None; raw_nodes.len()];
    for (index, node) in raw_nodes.iter().enumerate() {
        for child in node
            .get("children")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_u64)
        {
            let child = child as usize;
            if child < raw_nodes.len() {
                parent_map[child] = Some(index);
            }
        }
    }
    let scenes = doc
        .get("scenes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let roots: Vec<usize> = if let Some(scene_index) = doc.get("scene").and_then(Value::as_u64) {
        scenes
            .get(scene_index as usize)
            .and_then(|scene| scene.get("nodes"))
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_u64)
                    .map(|v| v as usize)
                    .collect()
            })
            .unwrap_or_default()
    } else if let Some(scene) = scenes.first() {
        scene
            .get("nodes")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_u64)
                    .map(|v| v as usize)
                    .collect()
            })
            .unwrap_or_default()
    } else {
        (0..raw_nodes.len())
            .filter(|index| parent_map[*index].is_none())
            .collect()
    };

    let mut walker = NodeWalker {
        doc: &doc,
        bin: bin_chunk,
        raw_nodes: &raw_nodes,
        visited: HashSet::new(),
        nodes_out: Vec::new(),
        node_ids: Vec::new(),
        id_counts: HashMap::new(),
        bounds_gltf: None,
        triangles: 0,
    };
    for root in roots {
        walker.walk(root, &identity(), None)?;
    }
    let nodes_out = walker.nodes_out;
    let node_ids = walker.node_ids;
    let id_counts = walker.id_counts;
    let bounds_gltf = walker.bounds_gltf;
    let triangles = walker.triangles;
    let mut duplicate_ids = Vec::new();
    for (key, count) in &id_counts {
        if *count > 1 {
            duplicate_ids.push(Value::String(key.trim_start_matches("s:").to_string()));
        }
    }
    duplicate_ids.sort_by_key(|a| a.to_string());

    let bounds_zup = bounds_gltf.map(|bounds| Bounds {
        min: [bounds.min[0], -bounds.max[2], bounds.min[1]],
        max: [bounds.max[0], -bounds.min[2], bounds.max[1]],
    });
    let dimensions_meters = bounds_zup.as_ref().map(Bounds::dimensions);
    let extensions_used = doc
        .get("extensionsUsed")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let extensions_required = doc
        .get("extensionsRequired")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    Ok(GlbReport {
        format: "glb".into(),
        bytes: raw.len() as u64,
        gltf_version: doc
            .get("asset")
            .and_then(|a| a.get("version"))
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string(),
        generator: doc
            .get("asset")
            .and_then(|a| a.get("generator"))
            .and_then(Value::as_str)
            .map(str::to_string),
        bounds_gltf_meters: bounds_gltf,
        bounds_zup_meters: bounds_zup,
        dimensions_meters,
        triangles,
        meshes: doc
            .get("meshes")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0),
        nodes: nodes_out,
        node_ids,
        duplicate_ids,
        materials,
        images,
        textures: textures.len(),
        buffers: buffers.len(),
        external_uris,
        extensions_used,
        extensions_required,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct StlShell {
    pub triangles: u64,
    pub vertices: usize,
    pub bounds_mm: Bounds,
}

#[derive(Debug, Clone, Serialize)]
pub struct StlReport {
    pub format: String,
    pub bytes: u64,
    pub triangles: u64,
    pub bounds_mm: Option<Bounds>,
    pub dimensions_mm: Option<[f64; 3]>,
    pub unique_vertices: usize,
    pub shells: usize,
    pub shell_details: Vec<StlShell>,
    pub open_edges: u64,
    pub non_manifold_edges: u64,
    pub degenerate_triangles: u64,
    pub orientation_consistent: bool,
    pub signed_volume_mm3: f64,
    pub weld_tolerance_mm: f64,
}

fn parse_stl_fail(message: impl Into<String>) -> BkError {
    BkError::state(
        "INVALID_STL",
        format!("STL parse failed: {}", message.into()),
    )
}

struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    fn new(size: usize) -> Self {
        Self {
            parent: (0..size).collect(),
        }
    }
    fn find(&mut self, mut index: usize) -> usize {
        while self.parent[index] != index {
            self.parent[index] = self.parent[self.parent[index]];
            index = self.parent[index];
        }
        index
    }
    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra != rb {
            self.parent[rb] = ra;
        }
    }
}

pub fn parse_stl(path: &std::path::Path) -> Result<StlReport, BkError> {
    let raw = std::fs::read(path)
        .map_err(|err| io_error(format!("Could not read STL {}: {err}", path.display())))?;
    parse_stl_bytes(&raw)
}

pub fn parse_stl_bytes(raw: &[u8]) -> Result<StlReport, BkError> {
    if raw.len() < 84 {
        return Err(parse_stl_fail("file is shorter than a binary STL header"));
    }
    let triangles_count = read_u32_le(raw, 80).unwrap_or(0) as usize;
    let expected = 84usize
        .checked_add(
            triangles_count
                .checked_mul(50)
                .ok_or_else(|| parse_stl_fail("triangle count overflow"))?,
        )
        .ok_or_else(|| parse_stl_fail("file size overflow"))?;
    if expected != raw.len() {
        let text_head = &raw[..raw.len().min(64)];
        if text_head.windows(5).any(|w| w == b"solid")
            || text_head
                .windows(5)
                .any(|w| w.eq_ignore_ascii_case(b"facet"))
        {
            return Err(BkError::state(
                "UNSUPPORTED_STL_ASCII",
                "ASCII STL is not supported; export binary STL",
            ));
        }
        return Err(parse_stl_fail(format!(
            "binary STL declares {triangles_count} triangles ({expected} bytes) but file has {} bytes",
            raw.len()
        )));
    }
    let mut tris: Vec<[[f64; 3]; 3]> = Vec::with_capacity(triangles_count);
    let mut bounds: Option<Bounds> = None;
    for index in 0..triangles_count {
        let offset = 84 + index * 50;
        let mut tri = [[0.0; 3]; 3];
        for (vertex, row) in tri.iter_mut().enumerate() {
            for (axis, cell) in row.iter_mut().enumerate() {
                let value = read_f32_le(raw, offset + 12 + vertex * 12 + axis * 4)
                    .ok_or_else(|| parse_stl_fail("truncated triangle"))?
                    as f64;
                if !value.is_finite() {
                    return Err(parse_stl_fail("STL contains a non-finite coordinate"));
                }
                *cell = value;
            }
        }
        for point in tri {
            match &mut bounds {
                Some(b) => b.extend(point),
                None => bounds = Some(Bounds::from_point(point)),
            }
        }
        tris.push(tri);
    }
    let bounds_mm = bounds;
    let diagonal = bounds_mm
        .as_ref()
        .map(|b| {
            let d = b.dimensions();
            (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
        })
        .unwrap_or(0.0);
    let tolerance = (diagonal * 1e-6).max(1e-4);

    let mut unique_points: Vec<[f64; 3]> = Vec::new();
    let mut cells: HashMap<(i64, i64, i64), Vec<usize>> = HashMap::new();
    let mut welded_tris: Vec<[usize; 3]> = Vec::with_capacity(tris.len());
    let mut degenerate = 0u64;
    let mut signed_volume = 0.0f64;
    let cell_of = |point: [f64; 3]| -> (i64, i64, i64) {
        (
            (point[0] / tolerance).floor() as i64,
            (point[1] / tolerance).floor() as i64,
            (point[2] / tolerance).floor() as i64,
        )
    };
    let find_or_insert = |point: [f64; 3],
                          unique_points: &mut Vec<[f64; 3]>,
                          cells: &mut HashMap<(i64, i64, i64), Vec<usize>>|
     -> usize {
        let cell = cell_of(point);
        let tol2 = tolerance * tolerance;
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if let Some(list) = cells.get(&(cell.0 + dx, cell.1 + dy, cell.2 + dz)) {
                        for &index in list {
                            let other = unique_points[index];
                            let d0 = other[0] - point[0];
                            let d1 = other[1] - point[1];
                            let d2 = other[2] - point[2];
                            if d0 * d0 + d1 * d1 + d2 * d2 <= tol2 {
                                return index;
                            }
                        }
                    }
                }
            }
        }
        let index = unique_points.len();
        unique_points.push(point);
        cells.entry(cell).or_default().push(index);
        index
    };

    for tri in &tris {
        let a = find_or_insert(tri[0], &mut unique_points, &mut cells);
        let b = find_or_insert(tri[1], &mut unique_points, &mut cells);
        let c = find_or_insert(tri[2], &mut unique_points, &mut cells);
        let p0 = tri[0];
        let p1 = tri[1];
        let p2 = tri[2];
        let ax = p1[0] - p0[0];
        let ay = p1[1] - p0[1];
        let az = p1[2] - p0[2];
        let bx = p2[0] - p0[0];
        let by = p2[1] - p0[1];
        let bz = p2[2] - p0[2];
        let cx = ay * bz - az * by;
        let cy = az * bx - ax * bz;
        let cz = ax * by - ay * bx;
        let area2 = (cx * cx + cy * cy + cz * cz).sqrt();
        if a == b || b == c || a == c || area2 <= 1e-12 {
            degenerate += 1;
            continue;
        }
        signed_volume += (p0[0] * (p1[1] * p2[2] - p1[2] * p2[1])
            + p0[1] * (p1[2] * p2[0] - p1[0] * p2[2])
            + p0[2] * (p1[0] * p2[1] - p1[1] * p2[0]))
            / 6.0;
        welded_tris.push([a, b, c]);
    }

    #[derive(Default)]
    struct EdgeInfo {
        uses: u32,
        forward: u32,
        backward: u32,
    }
    let mut edges: HashMap<(usize, usize), EdgeInfo> = HashMap::new();
    for tri in &welded_tris {
        for (u, v) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
            let key = if u < v { (u, v) } else { (v, u) };
            let info = edges.entry(key).or_default();
            info.uses += 1;
            if u < v {
                info.forward += 1;
            } else {
                info.backward += 1;
            }
        }
    }
    let mut open_edges = 0u64;
    let mut non_manifold_edges = 0u64;
    let mut orientation_consistent = true;
    for info in edges.values() {
        if info.uses == 1 {
            open_edges += 1;
        } else if info.uses > 2 {
            non_manifold_edges += 1;
        }
        if info.uses != 2 || info.forward != 1 || info.backward != 1 {
            orientation_consistent = false;
        }
    }

    let mut union = UnionFind::new(unique_points.len());
    let mut used_vertices = vec![false; unique_points.len()];
    for tri in &welded_tris {
        union.union(tri[0], tri[1]);
        union.union(tri[1], tri[2]);
        used_vertices[tri[0]] = true;
        used_vertices[tri[1]] = true;
        used_vertices[tri[2]] = true;
    }
    let mut root_index: HashMap<usize, usize> = HashMap::new();
    let mut shells_acc: Vec<(u64, usize, Bounds)> = Vec::new();
    for tri in &welded_tris {
        let root = union.find(tri[0]);
        let slot = match root_index.get(&root) {
            Some(&slot) => slot,
            None => {
                let slot = shells_acc.len();
                root_index.insert(root, slot);
                shells_acc.push((0, 0, Bounds::from_point(unique_points[tri[0]])));
                slot
            }
        };
        let entry = &mut shells_acc[slot];
        entry.0 += 1;
        for vertex in *tri {
            entry.2.extend(unique_points[vertex]);
        }
    }
    for (root, slot) in &root_index {
        let count = used_vertices
            .iter()
            .enumerate()
            .filter(|(index, used)| **used && union.find(*index) == *root)
            .count();
        shells_acc[*slot].1 = count;
    }
    let shell_details: Vec<StlShell> = shells_acc
        .into_iter()
        .map(|(triangles, vertices, bounds_mm)| StlShell {
            triangles,
            vertices,
            bounds_mm,
        })
        .collect();
    let dimensions_mm = bounds_mm.as_ref().map(Bounds::dimensions);
    Ok(StlReport {
        format: "stl".into(),
        bytes: raw.len() as u64,
        triangles: triangles_count as u64,
        bounds_mm,
        dimensions_mm,
        unique_vertices: unique_points.len(),
        shells: shell_details.len(),
        shell_details,
        open_edges,
        non_manifold_edges,
        degenerate_triangles: degenerate,
        orientation_consistent,
        signed_volume_mm3: signed_volume,
        weld_tolerance_mm: tolerance,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube_stl(offset: [f32; 3], size: f32) -> Vec<u8> {
        let h = size / 2.0;
        let corners: Vec<[f32; 3]> = vec![
            [offset[0] - h, offset[1] - h, offset[2] - h],
            [offset[0] + h, offset[1] - h, offset[2] - h],
            [offset[0] + h, offset[1] + h, offset[2] - h],
            [offset[0] - h, offset[1] + h, offset[2] - h],
            [offset[0] - h, offset[1] - h, offset[2] + h],
            [offset[0] + h, offset[1] - h, offset[2] + h],
            [offset[0] + h, offset[1] + h, offset[2] + h],
            [offset[0] - h, offset[1] + h, offset[2] + h],
        ];
        let faces: [[usize; 3]; 12] = [
            [0, 2, 1],
            [0, 3, 2],
            [4, 5, 6],
            [4, 6, 7],
            [0, 1, 5],
            [0, 5, 4],
            [1, 2, 6],
            [1, 6, 5],
            [2, 3, 7],
            [2, 7, 6],
            [3, 0, 4],
            [3, 4, 7],
        ];
        let mut bytes = vec![0u8; 84];
        bytes[80..84].copy_from_slice(&(faces.len() as u32).to_le_bytes());
        for face in faces {
            let normal = [0.0f32; 3];
            for value in normal {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            for corner in face {
                for value in corners[corner] {
                    bytes.extend_from_slice(&value.to_le_bytes());
                }
            }
            bytes.extend_from_slice(&0u16.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn single_cube_is_one_closed_oriented_shell() {
        let report = parse_stl_bytes(&cube_stl([0.0, 0.0, 0.0], 10.0)).unwrap();
        assert_eq!(report.triangles, 12);
        assert_eq!(report.unique_vertices, 8);
        assert_eq!(report.shells, 1);
        assert_eq!(report.open_edges, 0);
        assert_eq!(report.non_manifold_edges, 0);
        assert_eq!(report.degenerate_triangles, 0);
        assert!(report.orientation_consistent);
        assert!(report.signed_volume_mm3 > 0.0);
        assert!((report.signed_volume_mm3 - 1000.0).abs() < 1e-6);
        let dims = report.dimensions_mm.unwrap();
        assert!(
            (dims[0] - 10.0).abs() < 1e-6
                && (dims[1] - 10.0).abs() < 1e-6
                && (dims[2] - 10.0).abs() < 1e-6
        );
    }

    #[test]
    fn two_disjoint_cubes_report_two_shells() {
        let mut a = cube_stl([0.0, 0.0, 0.0], 4.0);
        let b = cube_stl([20.0, 0.0, 0.0], 4.0);
        let total = 12 + 12;
        a[80..84].copy_from_slice(&(total as u32).to_le_bytes());
        a.extend_from_slice(&b[84..]);
        let report = parse_stl_bytes(&a).unwrap();
        assert_eq!(report.triangles, 24);
        assert_eq!(report.shells, 2);
        assert_eq!(report.open_edges, 0);
        assert_eq!(report.non_manifold_edges, 0);
    }

    #[test]
    fn open_triangle_reports_open_edges_and_no_closed_shell() {
        let mut bytes = vec![0u8; 84];
        bytes[80..84].copy_from_slice(&1u32.to_le_bytes());
        for value in [
            0.0f32, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0,
        ] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());
        let report = parse_stl_bytes(&bytes).unwrap();
        assert_eq!(report.triangles, 1);
        assert_eq!(report.shells, 1);
        assert_eq!(report.open_edges, 3);
        assert!(!report.orientation_consistent);
    }

    fn minimal_glb() -> Vec<u8> {
        let positions: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 3.0, 0.0]];
        let mut bin = Vec::new();
        for p in positions {
            for v in p {
                bin.extend_from_slice(&v.to_le_bytes());
            }
        }
        let png = vec![
            0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, b'I', b'H', b'D', b'R', 0,
            0, 0, 2, 0, 0, 0, 3,
        ];
        let png_offset = bin.len();
        bin.extend_from_slice(&png);
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        let doc = serde_json::json!({
            "asset": {"version": "2.0", "generator": "test"},
            "scene": 0,
            "scenes": [{"nodes": [0]}],
            "nodes": [{"name": "Part", "mesh": 0, "translation": [1, 0, 0], "scale": [0.5, 0.5, 0.5], "extras": {"bk_id": "part"}}],
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "material": 0}]}],
            "accessors": [{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0,0,0], "max": [2,3,0]}],
            "bufferViews": [
                {"buffer": 0, "byteOffset": 0, "byteLength": 36},
                {"buffer": 0, "byteOffset": png_offset, "byteLength": png.len()}
            ],
            "buffers": [{"byteLength": bin.len()}],
            "materials": [{"name": "Mat", "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}, {"name": "Unused"}],
            "textures": [{"source": 0}],
            "images": [{"name": "tex", "mimeType": "image/png", "bufferView": 1}]
        });
        let mut json = serde_json::to_vec(&doc).unwrap();
        while !json.len().is_multiple_of(4) {
            json.push(b' ');
        }
        let mut out = Vec::new();
        out.extend_from_slice(&0x46546c67u32.to_le_bytes());
        out.extend_from_slice(&2u32.to_le_bytes());
        let total = 12 + 8 + json.len() + 8 + bin.len();
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(json.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x4e4f534au32.to_le_bytes());
        out.extend_from_slice(&json);
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x004e4942u32.to_le_bytes());
        out.extend_from_slice(&bin);
        out
    }

    #[test]
    fn glb_reports_world_bounds_yup_to_zup_ids_materials_and_embedded_image() {
        let report = parse_glb_bytes(&minimal_glb()).unwrap();
        assert_eq!(report.triangles, 1);
        assert_eq!(report.node_ids, vec![Value::String("part".into())]);
        assert_eq!(report.materials[0].name, "Mat");
        assert!(report.materials[0].textures[0].image_sha256.is_some());
        assert_eq!(report.nodes[0].material_references.len(), 1);
        assert_eq!(
            report.nodes[0].material_references[0].material_index,
            Some(0)
        );
        assert_eq!(
            report.nodes[0].material_references[0]
                .material_name
                .as_deref(),
            Some("Mat")
        );
        assert_eq!(report.nodes[0].material_references[0].triangles, 1);
        assert!(!report.nodes[0].material_references[0].double_sided);
        assert_eq!(report.images[0].width, Some(2));
        assert_eq!(report.images[0].height, Some(3));
        assert_eq!(report.max_texture_edge_px(), Some(3));
        let mut no_images = report.clone();
        no_images.images.clear();
        assert_eq!(no_images.max_texture_edge_px(), Some(0));
        let mut unknown_dimensions = report.clone();
        unknown_dimensions.images[0].width = None;
        assert_eq!(unknown_dimensions.max_texture_edge_px(), None);
        assert!(report.external_uris.is_empty());
        let bounds = report.bounds_zup_meters.unwrap();
        // Local positions x 0..2, y 0..3, z 0 -> scale 0.5 + translation (1,0,0)
        // glTF world: x 1..2, y 0..1.5, z 0 -> Z-up (x, -z, y): x 1..2, y 0..0, z 0..1.5
        assert!((bounds.min[0] - 1.0).abs() < 1e-6);
        assert!((bounds.max[0] - 2.0).abs() < 1e-6);
        assert!((bounds.min[2]).abs() < 1e-6);
        assert!((bounds.max[2] - 1.5).abs() < 1e-6);
    }
}
