//! Independent optimized copy helpers (Phase 3 first sample).
//!
//! This module is intentionally self-contained and pure in-process Rust. It
//! uses the shared `image` dependency and standard library only; no additional
//! direct Cargo dependencies, Node.js, external processes, or SHA-256
//! implementations are added here. Delivery computes and binds file digests
//! and byte counts around these operations.
//!
//! Public entry points mirror the internal optimizer interface:
//! - `derive(params: &Value) -> Result<Value, Error>` performs one declared
//!   `kind` operation (`merge_materials`, `repack_png` or `convert_basis`) from
//!   one direct parent file to a fresh output path and returns a versioned
//!   report.
//! - `verify(params: &Value) -> Result<Value, Error>` independently rereads the
//!   parent and output files, checks the allowed differences, and returns a
//!   read-only verification report. It never trusts the derive report as proof.
//!
//! CLI wiring belongs to the shared CLI module; this file exposes the module
//! API only.

use image::codecs::png::{CompressionType, FilterType, PngDecoder, PngEncoder};
use image::{ColorType, ExtendedColorType, ImageDecoder, ImageEncoder};
use serde_json::{json, Map, Value};
use std::fs::{self, OpenOptions};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

pub const DERIVE_SCHEMA: &str = "bk.asset-copy.derive/1";
pub const VERIFY_SCHEMA: &str = "bk.asset-copy.verify/1";
pub const MESH_SCHEMA: &str = "bk.asset-copy.mesh/1";
pub const COORDINATE_MANIFEST_SCHEMA: &str = "bk.coordinate-manifest/1";
pub const TOOL_MODULE: &str = "baku-kit/asset-copy/1";

const GLB_MAGIC: u32 = 0x4654_6C67;
const CHUNK_JSON: u32 = 0x4E4F_534A;
const CHUNK_BIN: u32 = 0x004E_4942;
const MAX_PNG_DIMENSION: u32 = 8192;
const MAX_PNG_PIXELS: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Error {
    code: String,
    message: String,
    hint: String,
    details: Option<Value>,
}

impl Error {
    fn new(code: &str, message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            hint: hint.into(),
            details: None,
        }
    }

    fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    pub fn code(&self) -> &str {
        &self.code
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn hint(&self) -> &str {
        &self.hint
    }

    pub fn details(&self) -> Option<&Value> {
        self.details.as_ref()
    }

    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("code".into(), Value::String(self.code.clone()));
        out.insert("message".into(), Value::String(self.message.clone()));
        out.insert("hint".into(), Value::String(self.hint.clone()));
        if let Some(details) = &self.details {
            out.insert("details".into(), details.clone());
        }
        Value::Object(out)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for Error {}

type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone)]
struct IdentitySpec {
    path: String,
    sha256: Option<String>,
    bytes: Option<u64>,
}

#[derive(Debug, Clone)]
struct GlbFile {
    doc: Value,
    bin: Vec<u8>,
    has_bin: bool,
}

fn tool_versions() -> Value {
    json!({
        "module": TOOL_MODULE,
        "schema": "bk.asset-copy/1",
        "crate_version": env!("CARGO_PKG_VERSION")
    })
}

fn invalid_option(message: impl Into<String>, details: Value) -> Error {
    Error::new(
        "INVALID_OPTION",
        message,
        "Check docs/asset_copy.md for the explicit parameter contract.",
    )
    .with_details(details)
}

fn invalid_params(message: impl Into<String>) -> Error {
    Error::new(
        "INVALID_PARAMS",
        message,
        "Pass an object with action, kind, parent, out and kind-specific parameters.",
    )
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn parse_identity(value: &Value, name: &str) -> Result<IdentitySpec> {
    let obj = value.as_object().ok_or_else(|| {
        invalid_option(
            format!("{name} must be an object with path"),
            json!({ "field": name }),
        )
    })?;
    for key in obj.keys() {
        if !matches!(key.as_str(), "path" | "sha256" | "bytes") {
            return Err(invalid_option(
                format!("unknown field {name}.{key}"),
                json!({ "field": format!("{name}.{key}") }),
            ));
        }
    }
    let path = obj
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            invalid_option(
                format!("{name}.path must be a non-empty string"),
                json!({ "field": format!("{name}.path") }),
            )
        })?
        .to_string();
    if path.is_empty() {
        return Err(invalid_option(
            format!("{name}.path must be a non-empty string"),
            json!({ "field": format!("{name}.path") }),
        ));
    }
    let sha256 = match obj.get("sha256") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if is_sha256(text) => Some(text.clone()),
        Some(other) => {
            return Err(invalid_option(
                format!("{name}.sha256 must be 64 lowercase hex characters"),
                json!({ "field": format!("{name}.sha256"), "value": other }),
            ));
        }
    };
    let bytes = match obj.get("bytes") {
        None | Some(Value::Null) => None,
        Some(Value::Number(number)) => {
            let value = number.as_u64().ok_or_else(|| {
                invalid_option(
                    format!("{name}.bytes must be a non-negative integer"),
                    json!({ "field": format!("{name}.bytes") }),
                )
            })?;
            Some(value)
        }
        Some(other) => {
            return Err(invalid_option(
                format!("{name}.bytes must be a non-negative integer"),
                json!({ "field": format!("{name}.bytes"), "value": other }),
            ));
        }
    };
    Ok(IdentitySpec {
        path,
        sha256,
        bytes,
    })
}

fn require_object<'a>(value: &'a Value, name: &str) -> Result<&'a Map<String, Value>> {
    value
        .as_object()
        .ok_or_else(|| invalid_params(format!("params must be an object; {name} is not an object")))
}

fn allowed_keys(obj: &Map<String, Value>, allowed: &[&str], name: &str) -> Result<()> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(invalid_option(
                format!("unknown option {name}.{key}"),
                json!({ "field": format!("{name}.{key}") }),
            ));
        }
    }
    Ok(())
}

fn check_action(obj: &Map<String, Value>, expected: &str) -> Result<()> {
    if let Some(action) = obj.get("action") {
        if action.as_str() != Some(expected) {
            return Err(invalid_params(format!(
                "action must be {expected:?}; got {action}"
            )));
        }
    }
    Ok(())
}

fn read_parent(spec: &IdentitySpec) -> Result<(PathBuf, Vec<u8>)> {
    let path = PathBuf::from(&spec.path);
    let metadata = fs::metadata(&path).map_err(|err| {
        Error::new(
            "PARENT_READ_FAILED",
            format!("cannot read parent file {}: {err}", path.display()),
            "Pass the real direct parent file path; delivery computes its digest and bytes.",
        )
        .with_details(json!({ "path": spec.path }))
    })?;
    if !metadata.is_file() {
        return Err(Error::new(
            "PARENT_READ_FAILED",
            format!("parent path {} is not a regular file", path.display()),
            "Pass a regular parent file.",
        ));
    }
    let bytes = fs::read(&path).map_err(|err| {
        Error::new(
            "PARENT_READ_FAILED",
            format!("cannot read parent file {}: {err}", path.display()),
            "Pass a readable direct parent file.",
        )
    })?;
    if let Some(expected) = spec.bytes {
        if expected != bytes.len() as u64 {
            return Err(Error::new(
                "PARENT_IDENTITY_MISMATCH",
                format!(
                    "parent bytes {} do not match caller-supplied bytes {}",
                    bytes.len(),
                    expected
                ),
                "Have delivery recompute the parent byte count and digest.",
            )
            .with_details(json!({ "path": spec.path, "actual_bytes": bytes.len(), "declared_bytes": expected })));
        }
    }
    Ok((path, bytes))
}

fn parent_json(spec: &IdentitySpec, path: &Path, bytes_len: usize) -> Value {
    json!({
        "path": path.to_string_lossy(),
        "bytes": bytes_len,
        "sha256": spec.sha256,
        "digest_source": "caller_supplied"
    })
}

fn fresh_output_path(out: &str, parent_path: &Path) -> Result<PathBuf> {
    if out.is_empty() {
        return Err(invalid_option(
            "out must be a non-empty fresh output path",
            json!({ "field": "out" }),
        ));
    }
    let out_path = PathBuf::from(out);
    match fs::symlink_metadata(&out_path) {
        Ok(_) => {
            return Err(Error::new(
                "OUTPUT_EXISTS",
                format!("output path {} already exists", out_path.display()),
                "Pass a fresh output path that does not exist, including symlinks and directories.",
            )
            .with_details(json!({ "path": out })));
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(Error::new(
                "OUTPUT_PATH_INVALID",
                format!("cannot inspect output path {}: {err}", out_path.display()),
                "Use a fresh path under an existing directory.",
            ));
        }
    }
    let file_name = out_path
        .file_name()
        .ok_or_else(|| invalid_option("out must name a file", json!({ "path": out })))?;
    let parent_dir = out_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let canonical_dir = fs::canonicalize(parent_dir).map_err(|err| {
        Error::new(
            "OUTPUT_PATH_INVALID",
            format!(
                "output directory {} is not accessible: {err}",
                parent_dir.display()
            ),
            "Use a fresh output path under an existing directory.",
        )
    })?;
    let dir_meta = fs::metadata(&canonical_dir).map_err(|err| {
        Error::new(
            "OUTPUT_PATH_INVALID",
            format!("cannot inspect output directory: {err}"),
            "Use an existing directory.",
        )
    })?;
    if !dir_meta.is_dir() {
        return Err(invalid_option(
            "out parent is not a directory",
            json!({ "path": out }),
        ));
    }
    let canonical_out = canonical_dir.join(file_name);
    let canonical_parent = fs::canonicalize(parent_path).map_err(|err| {
        Error::new(
            "PARENT_READ_FAILED",
            format!("cannot resolve parent path: {err}"),
            "Pass a readable parent path.",
        )
    })?;
    if canonical_out == canonical_parent {
        return Err(Error::new(
            "OUTPUT_OVERLAP",
            "output path aliases the direct parent file",
            "Use a new output directory/path outside the parent and frozen dependency paths.",
        )
        .with_details(json!({ "parent": canonical_parent, "out": canonical_out })));
    }
    Ok(out_path)
}

fn write_fresh(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|err| {
            Error::new(
                "OUTPUT_WRITE_FAILED",
                format!("cannot create fresh output {}: {err}", path.display()),
                "Use a fresh output path and writable directory.",
            )
            .with_details(json!({ "path": path.to_string_lossy() }))
        })?;
    if let Err(err) = file.write_all(bytes).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(Error::new(
            "OUTPUT_WRITE_FAILED",
            format!("cannot write output {}: {err}", path.display()),
            "Check free space and permissions; failed outputs are not left behind.",
        ));
    }
    Ok(())
}

fn read_u32_le(bytes: &[u8], offset: usize, label: &str) -> Result<u32> {
    bytes
        .get(offset..offset + 4)
        .and_then(|slice| slice.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                format!("{label} is truncated"),
                "Pass a valid GLB 2.0 file.",
            )
        })
}

fn parse_glb(bytes: &[u8], label: &str) -> Result<GlbFile> {
    if bytes.len() < 12 {
        return Err(Error::new(
            "INVALID_GLB",
            format!("{label} is shorter than the GLB header"),
            "Pass a valid GLB 2.0 file.",
        ));
    }
    let magic = read_u32_le(bytes, 0, label)?;
    let version = read_u32_le(bytes, 4, label)?;
    let total = read_u32_le(bytes, 8, label)? as usize;
    if magic != GLB_MAGIC || version != 2 || total != bytes.len() {
        return Err(Error::new(
            "INVALID_GLB",
            format!("{label} has an invalid GLB header (magic/version/length)"),
            "Pass a valid GLB 2.0 file whose header length matches its bytes.",
        )
        .with_details(json!({ "magic": magic, "version": version, "declared_length": total, "actual_length": bytes.len() })));
    }
    let mut offset = 12usize;
    let mut json_doc: Option<Value> = None;
    let mut bin: Vec<u8> = Vec::new();
    let mut has_bin = false;
    let mut seen_json = false;
    while offset < bytes.len() {
        if offset + 8 > bytes.len() {
            return Err(Error::new(
                "INVALID_GLB",
                format!("{label} has a truncated GLB chunk header"),
                "Pass a valid GLB 2.0 file.",
            ));
        }
        let length = read_u32_le(bytes, offset, label)? as usize;
        let kind = read_u32_le(bytes, offset + 4, label)?;
        let start = offset + 8;
        let end = start.checked_add(length).ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                format!("{label} GLB chunk length overflow"),
                "Pass a valid GLB 2.0 file.",
            )
        })?;
        if end > bytes.len() {
            return Err(Error::new(
                "INVALID_GLB",
                format!("{label} has a GLB chunk exceeding file length"),
                "Pass a valid GLB 2.0 file.",
            ));
        }
        if length % 4 != 0 {
            return Err(Error::new(
                "INVALID_GLB",
                format!("{label} GLB chunk length {length} is not 4-byte aligned"),
                "Pass a valid GLB 2.0 file.",
            ));
        }
        let data = &bytes[start..end];
        if kind == CHUNK_JSON {
            if seen_json || has_bin {
                return Err(Error::new(
                    "INVALID_GLB",
                    format!("{label} has duplicate or misplaced JSON chunk"),
                    "Pass a valid GLB 2.0 file with one leading JSON chunk.",
                ));
            }
            seen_json = true;
            let doc: Value = serde_json::from_slice(data).map_err(|err| {
                Error::new(
                    "INVALID_GLB",
                    format!("{label} JSON chunk is invalid: {err}"),
                    "Pass a valid GLB 2.0 file.",
                )
            })?;
            if !doc.is_object() {
                return Err(Error::new(
                    "INVALID_GLB",
                    format!("{label} JSON root must be an object"),
                    "Pass a valid GLB 2.0 file.",
                ));
            }
            json_doc = Some(doc);
        } else if kind == CHUNK_BIN {
            if !seen_json || has_bin {
                return Err(Error::new(
                    "INVALID_GLB",
                    format!("{label} has duplicate or misplaced BIN chunk"),
                    "Pass a valid GLB 2.0 file with an optional BIN chunk after JSON.",
                ));
            }
            has_bin = true;
            bin = data.to_vec();
        } else {
            return Err(Error::new(
                "INVALID_GLB",
                format!("{label} contains unsupported GLB chunk type 0x{kind:08x}"),
                "Pass a standard two-chunk GLB 2.0 file (JSON and optional BIN).",
            ));
        }
        offset = end;
    }
    let doc = json_doc.ok_or_else(|| {
        Error::new(
            "INVALID_GLB",
            format!("{label} has no JSON chunk"),
            "Pass a valid GLB 2.0 file.",
        )
    })?;
    Ok(GlbFile { doc, bin, has_bin })
}

fn encode_glb(doc: &Value, bin: Option<&[u8]>) -> Result<Vec<u8>> {
    let mut json_bytes = serde_json::to_vec(doc).map_err(|err| {
        Error::new(
            "ENCODE_FAILED",
            format!("cannot serialize GLB JSON: {err}"),
            "Report this as an asset-copy defect.",
        )
    })?;
    let json_pad = (4 - json_bytes.len() % 4) % 4;
    json_bytes.extend(std::iter::repeat_n(b' ', json_pad));
    let mut body = Vec::new();
    body.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    body.extend_from_slice(&CHUNK_JSON.to_le_bytes());
    body.extend_from_slice(&json_bytes);
    if let Some(bin) = bin {
        let mut bin_bytes = bin.to_vec();
        let bin_pad = (4 - bin_bytes.len() % 4) % 4;
        bin_bytes.extend(std::iter::repeat_n(0u8, bin_pad));
        body.extend_from_slice(&(bin_bytes.len() as u32).to_le_bytes());
        body.extend_from_slice(&CHUNK_BIN.to_le_bytes());
        body.extend_from_slice(&bin_bytes);
    }
    let total = 12 + body.len();
    if total > u32::MAX as usize {
        return Err(Error::new(
            "ENCODE_FAILED",
            "GLB exceeds 4 GiB",
            "Split or reduce the asset.",
        ));
    }
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&GLB_MAGIC.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

fn object_array<'a>(doc: &'a Value, key: &str) -> Result<&'a [Value]> {
    match doc.get(key) {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(items)) => Ok(items),
        Some(_) => Err(Error::new(
            "INVALID_GLB",
            format!("glTF field {key} must be an array"),
            "Pass a valid GLB 2.0 file.",
        )),
    }
}

fn primitive_list(doc: &Value) -> Result<Vec<PrimitiveRef>> {
    let mut out = Vec::new();
    for (mesh_idx, mesh) in object_array(doc, "meshes")?.iter().enumerate() {
        let mesh_obj = mesh.as_object().ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                "mesh must be an object",
                "Pass a valid GLB 2.0 file.",
            )
        })?;
        let primitives = match mesh_obj.get("primitives") {
            Some(Value::Array(items)) => items.as_slice(),
            _ => {
                return Err(Error::new(
                    "INVALID_GLB",
                    format!("mesh {mesh_idx} has no primitives array"),
                    "Pass a valid GLB 2.0 file.",
                ));
            }
        };
        for (prim_idx, primitive) in primitives.iter().enumerate() {
            let primitive_obj = primitive.as_object().ok_or_else(|| {
                Error::new(
                    "INVALID_GLB",
                    "primitive must be an object",
                    "Pass a valid GLB 2.0 file.",
                )
            })?;
            let material = match primitive_obj.get("material") {
                None | Some(Value::Null) => None,
                Some(Value::Number(number)) => {
                    let idx = number.as_u64().ok_or_else(|| {
                        Error::new(
                            "INVALID_GLB",
                            "primitive material must be a non-negative integer",
                            "Pass a valid GLB 2.0 file.",
                        )
                    })? as usize;
                    Some(idx)
                }
                Some(_) => {
                    return Err(Error::new(
                        "INVALID_GLB",
                        format!("mesh {mesh_idx} primitive {prim_idx} has invalid material index"),
                        "Pass a valid GLB 2.0 file.",
                    ));
                }
            };
            out.push(PrimitiveRef {
                mesh: mesh_idx,
                primitive: prim_idx,
                material,
            });
        }
    }
    Ok(out)
}

#[derive(Debug, Clone)]
struct PrimitiveRef {
    mesh: usize,
    primitive: usize,
    material: Option<usize>,
}

fn nodes_for_mesh(doc: &Value, mesh_idx: usize) -> Vec<usize> {
    let mut out = Vec::new();
    if let Some(Value::Array(nodes)) = doc.get("nodes") {
        for (idx, node) in nodes.iter().enumerate() {
            if node.get("mesh").and_then(Value::as_u64) == Some(mesh_idx as u64) {
                out.push(idx);
            }
        }
    }
    out
}

fn value_diff_paths(a: &Value, b: &Value, path: &str, out: &mut Vec<String>) {
    if a == b {
        return;
    }
    match (a, b) {
        (Value::Object(ma), Value::Object(mb)) => {
            let mut keys: Vec<&String> = ma.keys().chain(mb.keys()).collect();
            keys.sort();
            keys.dedup();
            for key in keys {
                let next = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                match (ma.get(key), mb.get(key)) {
                    (Some(va), Some(vb)) => value_diff_paths(va, vb, &next, out),
                    _ => out.push(next),
                }
            }
        }
        (Value::Array(aa), Value::Array(ab)) => {
            if aa.len() != ab.len() {
                out.push(format!("{path}.length"));
            }
            for idx in 0..aa.len().min(ab.len()) {
                value_diff_paths(&aa[idx], &ab[idx], &format!("{path}[{idx}]"), out);
            }
        }
        _ => out.push(path.to_string()),
    }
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

fn validate_merge_material_keys(material: &Value) -> std::result::Result<(), &'static str> {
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

fn validate_material_texture_refs(doc: &Value, material: &Value) -> Result<()> {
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
                        format!("{label} texture index {idx} exceeds textures array length {textures_len}"),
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
                    check_index(value, key)?;
                }
            }
        }
        for key in ["normalTexture", "occlusionTexture", "emissiveTexture"] {
            if let Some(value) = obj.get(key) {
                check_index(value, key)?;
            }
        }
    }
    Ok(())
}

fn has_any_extensions(doc: &Value) -> bool {
    if doc
        .get("extensionsUsed")
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty())
        || doc
            .get("extensionsRequired")
            .and_then(Value::as_array)
            .is_some_and(|arr| !arr.is_empty())
        || doc
            .get("extensions")
            .and_then(Value::as_object)
            .is_some_and(|obj| !obj.is_empty())
    {
        return true;
    }
    let mut found = false;
    fn walk(value: &Value, found: &mut bool) {
        if *found {
            return;
        }
        match value {
            Value::Object(obj) => {
                if obj
                    .get("extensions")
                    .and_then(Value::as_object)
                    .is_some_and(|ext| !ext.is_empty())
                {
                    *found = true;
                    return;
                }
                for item in obj.values() {
                    walk(item, found);
                }
            }
            Value::Array(items) => {
                for item in items {
                    walk(item, found);
                }
            }
            _ => {}
        }
    }
    walk(doc, &mut found);
    found
}

fn parse_merge_params(raw: &Map<String, Value>) -> Result<(bool, Vec<Vec<usize>>)> {
    let closed = match raw.get("closed_asset") {
        Some(Value::Bool(true)) => true,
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
    };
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
    let mut used = std::collections::BTreeSet::new();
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
    Ok((closed, groups))
}

fn evaluate_merge_group(
    doc: &Value,
    materials: &[Value],
    primitives: &[PrimitiveRef],
    group: &[usize],
) -> std::result::Result<(usize, Vec<usize>), &'static str> {
    for &idx in group {
        if idx >= materials.len() {
            return Err("material_index_out_of_range");
        }
    }
    if has_any_extensions(doc) {
        return Err("unsupported_extensions_present");
    }
    for &idx in group {
        validate_merge_material_keys(&materials[idx])?;
    }
    let first = &materials[group[0]];
    for &idx in &group[1..] {
        if &materials[idx] != first {
            return Err("materials_not_equivalent");
        }
    }
    let mut referenced = Vec::new();
    let mut primitive_keys = std::collections::BTreeSet::new();
    for primitive in primitives.iter() {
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

fn merge_material_derive(
    raw: &Map<String, Value>,
    parent_spec: &IdentitySpec,
    parent_path: &Path,
    parent_bytes: &[u8],
    out_str: &str,
    out_path: &Path,
) -> Result<(Value, Option<Vec<u8>>)> {
    let (_closed, groups) = parse_merge_params(raw)?;
    let parent = parse_glb(parent_bytes, "parent GLB")?;
    let parent_doc = parent.doc.clone();
    let materials = object_array(&parent_doc, "materials")?.to_vec();
    let primitives = primitive_list(&parent_doc)?;
    if materials.is_empty() {
        let report = json!({
            "schema": DERIVE_SCHEMA,
            "ok": true,
            "action": "derive",
            "kind": "merge_materials",
            "status": "skipped",
            "reason": "no_materials",
            "parent": parent_json(parent_spec, parent_path, parent_bytes.len()),
            "artifact": Value::Null,
            "params": {
                "kind": "merge_materials",
                "closed_asset": true,
                "merge_groups": groups
            },
            "tool_versions": tool_versions(),
            "mapping": {
                "material_count_before": 0,
                "material_count_after": 0,
                "material_index_map": [],
                "groups": [],
                "primitives": []
            },
            "measurements": {
                "parent_bytes": parent_bytes.len(),
                "artifact_bytes": Value::Null,
                "byte_delta": 0
            },
            "checks": { "applied": false },
            "losses": []
        });
        return Ok((report, None));
    }
    for (mat_idx, material) in materials.iter().enumerate() {
        validate_material_texture_refs(&parent_doc, material)
            .map_err(|err| err.with_details(json!({ "material_index": mat_idx })))?;
        let _ = mat_idx;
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

    struct GroupResult {
        requested: Vec<usize>,
        status: &'static str,
        reason: Option<&'static str>,
        keep: Option<usize>,
        removed: Vec<usize>,
    }
    let mut results = Vec::new();
    let mut all_removed = std::collections::BTreeSet::new();
    let mut keep_for_removed: std::collections::BTreeMap<usize, usize> =
        std::collections::BTreeMap::new();
    for group in &groups {
        // Out-of-range group indices are a parameter error, not a skipped group.
        for &idx in group {
            if idx >= materials.len() {
                return Err(invalid_option(
                    format!("merge_groups references material index {idx} outside materials array len {}", materials.len()),
                    json!({ "field": "merge_groups", "material_index": idx, "material_count": materials.len() }),
                ));
            }
        }
        match evaluate_merge_group(&parent_doc, &materials, &primitives, group) {
            Ok((keep, removed)) => {
                for idx in &removed {
                    all_removed.insert(*idx);
                    keep_for_removed.insert(*idx, keep);
                }
                results.push(GroupResult {
                    requested: group.clone(),
                    status: "applied",
                    reason: None,
                    keep: Some(keep),
                    removed: removed.clone(),
                });
            }
            Err(reason) => {
                results.push(GroupResult {
                    requested: group.clone(),
                    status: "skipped",
                    reason: Some(reason),
                    keep: None,
                    removed: Vec::new(),
                });
            }
        }
    }
    let applied_any_group = results.iter().any(|r| r.status == "applied");
    if !applied_any_group {
        let group_reports: Vec<Value> = results
            .iter()
            .map(|r| {
                json!({
                    "requested": r.requested,
                    "status": r.status,
                    "reason": r.reason,
                    "keep_source_index": r.keep,
                    "merged_source_indices": r.removed
                })
            })
            .collect();
        let report = json!({
            "schema": DERIVE_SCHEMA,
            "ok": true,
            "action": "derive",
            "kind": "merge_materials",
            "status": "skipped",
            "reason": "no_merge_groups_applied",
            "parent": parent_json(parent_spec, parent_path, parent_bytes.len()),
            "artifact": Value::Null,
            "params": {
                "kind": "merge_materials",
                "closed_asset": true,
                "merge_groups": groups
            },
            "tool_versions": tool_versions(),
            "mapping": {
                "material_count_before": materials.len(),
                "material_count_after": materials.len(),
                "material_index_map": (0..materials.len()).collect::<Vec<_>>(),
                "groups": group_reports,
                "primitives": []
            },
            "measurements": {
                "parent_bytes": parent_bytes.len(),
                "artifact_bytes": Value::Null,
                "byte_delta": 0,
                "material_records_before": materials.len(),
                "material_records_after": materials.len()
            },
            "checks": { "applied": false },
            "losses": []
        });
        return Ok((report, None));
    }

    let kept_indices: Vec<usize> = (0..materials.len())
        .filter(|idx| !all_removed.contains(idx))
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
    let mut child_doc = parent_doc.clone();
    let child_materials: Vec<Value> = kept_indices
        .iter()
        .map(|&idx| materials[idx].clone())
        .collect();
    if let Some(obj) = child_doc.as_object_mut() {
        obj.insert("materials".into(), Value::Array(child_materials));
        if let Some(Value::Array(meshes)) = obj.get_mut("meshes") {
            for mesh in meshes {
                if let Some(Value::Array(prims)) = mesh.get_mut("primitives") {
                    for prim in prims {
                        if let Some(prim_obj) = prim.as_object_mut() {
                            if let Some(old_idx) = prim_obj.get("material").and_then(Value::as_u64)
                            {
                                let new_idx = old_to_new[old_idx as usize] as u64;
                                prim_obj.insert("material".into(), Value::Number(new_idx.into()));
                            }
                        }
                    }
                }
            }
        }
    }
    let candidate = encode_glb(
        &child_doc,
        if parent.has_bin {
            Some(&parent.bin)
        } else {
            None
        },
    )?;
    let primitive_reports: Vec<Value> = primitives
        .iter()
        .map(|primitive| {
            let old = primitive.material;
            let new = old.map(|idx| old_to_new[idx]);
            let nodes: Vec<Value> = nodes_for_mesh(&parent_doc, primitive.mesh)
                .into_iter()
                .map(|node_idx| {
                    let node = parent_doc
                        .get("nodes")
                        .and_then(|nodes| nodes.get(node_idx));
                    json!({
                        "node_index": node_idx,
                        "name": node.and_then(|n| n.get("name")).and_then(Value::as_str),
                        "bk_id": node.and_then(|n| n.get("extras")).and_then(|e| e.get("bk_id")).cloned()
                    })
                })
                .collect();
            json!({
                "mesh": primitive.mesh,
                "primitive": primitive.primitive,
                "nodes": nodes,
                "old_material": old,
                "new_material": new,
                "changed": old != new
            })
        })
        .collect();
    let changed_refs = primitive_reports
        .iter()
        .filter(|item| item.get("changed").and_then(Value::as_bool) == Some(true))
        .count();
    let group_reports: Vec<Value> = results
        .iter()
        .map(|r| {
            json!({
                "requested": r.requested,
                "status": r.status,
                "reason": r.reason,
                "keep_source_index": r.keep,
                "merged_source_indices": r.removed,
                "keep_output_index": r.keep.map(|keep| old_to_new[keep]),
                "remapped_indices": r.removed.iter().map(|&old| json!({ "old": old, "new": old_to_new[old] })).collect::<Vec<_>>()
            })
        })
        .collect();
    let smaller = candidate.len() < parent_bytes.len();
    if !smaller {
        let report = json!({
            "schema": DERIVE_SCHEMA,
            "ok": true,
            "action": "derive",
            "kind": "merge_materials",
            "status": "skipped",
            "reason": "not_beneficial_file_size",
            "parent": parent_json(parent_spec, parent_path, parent_bytes.len()),
            "artifact": Value::Null,
            "params": {
                "kind": "merge_materials",
                "closed_asset": true,
                "merge_groups": groups
            },
            "tool_versions": tool_versions(),
            "mapping": {
                "material_count_before": materials.len(),
                "material_count_after": kept_indices.len(),
                "material_index_map": old_to_new,
                "kept_source_indices": kept_indices,
                "removed_source_indices": all_removed.iter().copied().collect::<Vec<_>>(),
                "groups": group_reports,
                "primitives": primitive_reports
            },
            "measurements": {
                "parent_bytes": parent_bytes.len(),
                "candidate_bytes": candidate.len(),
                "artifact_bytes": Value::Null,
                "byte_delta": candidate.len() as i64 - parent_bytes.len() as i64,
                "material_records_before": materials.len(),
                "material_records_after": kept_indices.len()
            },
            "checks": { "applied": false, "output_smaller": false },
            "losses": []
        });
        return Ok((report, None));
    }
    let report = json!({
        "schema": DERIVE_SCHEMA,
        "ok": true,
        "action": "derive",
        "kind": "merge_materials",
        "status": "applied",
        "reason": Value::Null,
        "parent": parent_json(parent_spec, parent_path, parent_bytes.len()),
        "artifact": {
            "path": out_str,
            "bytes": candidate.len()
        },
        "params": {
            "kind": "merge_materials",
            "closed_asset": true,
            "merge_groups": groups
        },
        "tool_versions": tool_versions(),
        "mapping": {
            "material_count_before": materials.len(),
            "material_count_after": kept_indices.len(),
            "material_index_map": old_to_new,
            "kept_source_indices": kept_indices,
            "removed_source_indices": all_removed.iter().copied().collect::<Vec<_>>(),
            "groups": group_reports,
            "primitives": primitive_reports
        },
        "measurements": {
            "parent_bytes": parent_bytes.len(),
            "artifact_bytes": candidate.len(),
            "byte_delta": candidate.len() as i64 - parent_bytes.len() as i64,
            "material_records_before": materials.len(),
            "material_records_after": kept_indices.len(),
            "merged_material_records_removed": all_removed.len(),
            "primitive_material_refs_changed": changed_refs
        },
        "checks": {
            "closed_asset_declared": true,
            "glb_valid": true,
            "materials_equivalent": true,
            "all_primitives_remapped": true,
            "non_material_content_preserved": true,
            "binary_payload_preserved": true,
            "output_smaller": true,
            "applied": true
        },
        "losses": {
            "removed_material_records": all_removed.len(),
            "removed_source_indices": all_removed.iter().copied().collect::<Vec<_>>(),
            "equivalent_to_kept_records": true,
            "notes": "Only anonymous, extension-free, byte-equivalent material records explicitly listed in merge_groups were deduplicated; primitive material references were remapped and old-to-new indices are reported."
        }
    });
    verify_merge_internal(parent_bytes, &candidate, &report)?;
    let _ = out_path;
    Ok((report, Some(candidate)))
}

fn verify_merge_internal(
    parent_bytes: &[u8],
    artifact_bytes: &[u8],
    expected: &Value,
) -> Result<(Value, Value)> {
    let parent = parse_glb(parent_bytes, "parent GLB")?;
    let artifact = parse_glb(artifact_bytes, "artifact GLB")?;
    let parent_parents = parent
        .doc
        .get("materials")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let child_materials = artifact
        .doc
        .get("materials")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if child_materials.len() >= parent_parents.len() {
        return Err(Error::new(
            "VERIFY_FAILED",
            "merged GLB does not reduce the material array length",
            "Re-derive the artifact and inspect merge groups.",
        ));
    }
    if parent.bin != artifact.bin || parent.has_bin != artifact.has_bin {
        return Err(Error::new(
            "VERIFY_FAILED",
            "merge_materials changed GLB binary chunk bytes",
            "Only JSON material references may change for material merging.",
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
            "Only material definitions and primitive material indices may differ.",
        )
        .with_details(json!({ "changed_paths": diffs })));
    }
    let expected_mapping = expected
        .get("mapping")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            Error::new(
                "INVALID_EXPECTED",
                "expected.mapping is missing",
                "Pass the unmodified derive report.",
            )
        })?;
    let map_values = expected_mapping
        .get("material_index_map")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            Error::new(
                "INVALID_EXPECTED",
                "expected material_index_map is missing",
                "Pass the unmodified derive report.",
            )
        })?;
    if map_values.len() != parent_parents.len() {
        return Err(Error::new(
            "INVALID_EXPECTED",
            "expected material_index_map length does not match parent materials",
            "Pass the unmodified derive report.",
        ));
    }
    let mut map = Vec::with_capacity(map_values.len());
    for value in map_values {
        let idx = value.as_u64().ok_or_else(|| {
            Error::new(
                "INVALID_EXPECTED",
                "material_index_map entries must be integers",
                "Pass the unmodified derive report.",
            )
        })? as usize;
        if idx >= child_materials.len() {
            return Err(Error::new(
                "INVALID_EXPECTED",
                "material_index_map target is outside child materials",
                "Pass the unmodified derive report.",
            ));
        }
        map.push(idx);
    }
    for (old_idx, &new_idx) in map.iter().enumerate() {
        if parent_parents[old_idx] != child_materials[new_idx] {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("material record {old_idx} does not equal child material {new_idx}"),
                "Merged material records must be equivalent; check the artifact.",
            ));
        }
    }
    let mut seen_child = vec![false; child_materials.len()];
    for &new_idx in &map {
        seen_child[new_idx] = true;
    }
    if !seen_child.iter().all(|seen| *seen) {
        return Err(Error::new(
            "VERIFY_FAILED",
            "material_index_map does not cover every child material",
            "Merged GLB material mapping is inconsistent.",
        ));
    }
    let kept_indices = expected_mapping
        .get("kept_source_indices")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            Error::new(
                "INVALID_EXPECTED",
                "expected kept_source_indices is missing",
                "Pass the unmodified derive report.",
            )
        })?;
    if kept_indices.len() != child_materials.len() {
        return Err(Error::new(
            "VERIFY_FAILED",
            "kept material count does not match child materials",
            "Merged GLB material mapping is inconsistent.",
        ));
    }
    let kept: Vec<usize> = kept_indices
        .iter()
        .map(|v| {
            v.as_u64().map(|n| n as usize).ok_or_else(|| {
                Error::new(
                    "INVALID_EXPECTED",
                    "kept_source_indices must be integers",
                    "Pass the unmodified derive report.",
                )
            })
        })
        .collect::<Result<Vec<_>>>()?;
    for (new_idx, &old_idx) in kept.iter().enumerate() {
        if old_idx >= parent_parents.len() || parent_parents[old_idx] != child_materials[new_idx] {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("child material {new_idx} does not preserve parent material {old_idx}"),
                "Merged material records must be equivalent and ordered.",
            ));
        }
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
        match old_p.material {
            Some(old_idx) => {
                let expected_new = map[old_idx];
                if new_p.material != Some(expected_new) {
                    return Err(Error::new(
                        "VERIFY_FAILED",
                        format!(
                            "primitive {}:{} material {} maps to {:?} but expected {}",
                            old_p.mesh, old_p.primitive, old_idx, new_p.material, expected_new
                        ),
                        "Primitive material references must follow the reported material_index_map.",
                    ));
                }
                if expected_new != old_idx {
                    changed_refs += 1;
                }
            }
            None => {
                if new_p.material.is_some() {
                    return Err(Error::new(
                        "VERIFY_FAILED",
                        "merge_materials added a material to an unmaterialed primitive",
                        "Only existing material references may be remapped.",
                    ));
                }
            }
        }
    }
    if !(artifact_bytes.len() < parent_bytes.len()) {
        return Err(Error::new(
            "VERIFY_FAILED",
            "merged GLB is not strictly smaller than its parent",
            "Do not report a non-beneficial merge as applied.",
        ));
    }
    let expected_after = expected
        .get("mapping")
        .and_then(|m| m.get("material_count_after"))
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            Error::new(
                "INVALID_EXPECTED",
                "expected material_count_after is missing",
                "Pass the unmodified derive report.",
            )
        })? as usize;
    if expected_after != child_materials.len() {
        return Err(Error::new(
            "INVALID_EXPECTED",
            "expected material_count_after does not match child materials",
            "Pass the unmodified derive report.",
        ));
    }
    let checks = json!({
        "raw_glb_valid": true,
        "non_material_content_preserved": true,
        "binary_payload_preserved": true,
        "material_records_equivalent": true,
        "primitive_references_remapped": true,
        "only_allowed_material_changes": true,
        "output_smaller": true,
        "expected_report_consistent": true
    });
    let measurements = json!({
        "parent_bytes": parent_bytes.len(),
        "artifact_bytes": artifact_bytes.len(),
        "byte_delta": artifact_bytes.len() as i64 - parent_bytes.len() as i64,
        "material_records_before": parent_parents.len(),
        "material_records_after": child_materials.len(),
        "primitive_material_refs_changed": changed_refs,
        "material_index_map": map
    });
    Ok((checks, measurements))
}

fn derive_merge(
    raw: &Map<String, Value>,
    parent_spec: &IdentitySpec,
    parent_path: &Path,
    parent_bytes: &[u8],
    out_str: &str,
    out_path: &Path,
) -> Result<(Value, Option<Vec<u8>>)> {
    merge_material_derive(
        raw,
        parent_spec,
        parent_path,
        parent_bytes,
        out_str,
        out_path,
    )
}

fn finish_output(
    parent_path: &Path,
    parent_bytes: &[u8],
    out_path: &Path,
    output: Option<Vec<u8>>,
) -> Result<()> {
    if let Some(bytes) = output {
        write_fresh(out_path, &bytes)?;
        let after = fs::read(parent_path).map_err(|err| {
            Error::new(
                "PARENT_READ_FAILED",
                format!("cannot reread parent after write: {err}"),
                "Keep the parent path readable for the preservation check.",
            )
        })?;
        if after != parent_bytes {
            let _ = fs::remove_file(out_path);
            return Err(Error::new(
                "PARENT_CHANGED",
                "parent file changed during asset-copy operation",
                "Never modify or alias the direct parent; use fresh output paths.",
            ));
        }
    }
    Ok(())
}

fn dispatch_derive(params: &Value) -> Result<Value> {
    let obj = require_object(params, "derive params")?;
    check_action(obj, "derive")?;
    let kind = obj
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_params("kind is required"))?;
    let parent_value = obj
        .get("parent")
        .ok_or_else(|| invalid_params("parent is required"))?;
    let parent_spec = parse_identity(parent_value, "parent")?;
    let out_str = obj
        .get("out")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_params("out is required"))?;
    match kind {
        "merge_materials" => {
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
            )?;
        }
        "repack_png" => {
            allowed_keys(
                obj,
                &["action", "kind", "parent", "out", "targets"],
                "params",
            )?;
        }
        "convert_basis" => {
            allowed_keys(
                obj,
                &["action", "kind", "parent", "out", "target"],
                "params",
            )?;
        }
        other => {
            return Err(invalid_option(
                format!("unsupported kind {other:?}"),
                json!({ "kind": other }),
            ));
        }
    }
    let (parent_path, parent_bytes) = read_parent(&parent_spec)?;
    let out_path = fresh_output_path(out_str, &parent_path)?;
    let (report, output) = match kind {
        "merge_materials" => derive_merge(
            &obj,
            &parent_spec,
            &parent_path,
            &parent_bytes,
            out_str,
            &out_path,
        )?,
        "repack_png" => derive_png(
            obj,
            &parent_spec,
            &parent_path,
            &parent_bytes,
            out_str,
            &out_path,
        )?,
        "convert_basis" => derive_basis(
            obj,
            &parent_spec,
            &parent_path,
            &parent_bytes,
            out_str,
            &out_path,
        )?,
        _ => unreachable!(),
    };
    finish_output(&parent_path, &parent_bytes, &out_path, output.clone())?;
    Ok(report)
}

/// Derive one independent optimized copy from a direct parent file.
pub fn derive(params: &Value) -> Result<Value> {
    let obj = require_object(params, "derive params")?;
    let kind = obj.get("kind").and_then(Value::as_str).unwrap_or("");
    match kind {
        "merge_materials" => dispatch_derive(params),
        "repack_png" => dispatch_derive(params),
        "convert_basis" => dispatch_derive(params),
        "" => Err(invalid_params("kind is required")),
        other => Err(invalid_option(
            format!("unsupported kind {other:?}"),
            json!({ "kind": other }),
        )),
    }
}

fn verify_merge(
    expected: &Value,
    parent_bytes: &[u8],
    artifact_bytes: &[u8],
) -> Result<(Value, Value)> {
    if expected.get("status").and_then(Value::as_str) != Some("applied") {
        return Err(Error::new(
            "NOT_APPLIED",
            "expected derive report is not an applied merge_materials artifact",
            "Only applied copies can be verified; skipped operations keep the parent.",
        ));
    }
    if expected.get("kind").and_then(Value::as_str) != Some("merge_materials") {
        return Err(Error::new(
            "INVALID_EXPECTED",
            "expected kind is not merge_materials",
            "Pass the unmodified derive report for this artifact.",
        ));
    }
    let expected_parent_bytes = expected
        .get("parent")
        .and_then(|p| p.get("bytes"))
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            Error::new(
                "INVALID_EXPECTED",
                "expected parent bytes is missing",
                "Pass the unmodified derive report.",
            )
        })?;
    if expected_parent_bytes != parent_bytes.len() as u64 {
        return Err(Error::new(
            "INVALID_EXPECTED",
            "parent bytes do not match expected derive report",
            "Pass the actual direct parent and its unmodified derive report.",
        ));
    }
    let expected_artifact_bytes = expected
        .get("artifact")
        .and_then(|a| a.get("bytes"))
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            Error::new(
                "INVALID_EXPECTED",
                "expected artifact bytes is missing",
                "Pass the unmodified derive report.",
            )
        })?;
    if expected_artifact_bytes != artifact_bytes.len() as u64 {
        return Err(Error::new(
            "INVALID_EXPECTED",
            "artifact bytes do not match expected derive report",
            "Pass the actual staged artifact and its unmodified derive report.",
        ));
    }
    verify_merge_internal(parent_bytes, artifact_bytes, expected)
}

fn dispatch_verify(params: &Value) -> Result<Value> {
    let obj = require_object(params, "verify params")?;
    check_action(obj, "verify")?;
    allowed_keys(
        obj,
        &["action", "kind", "expected", "parent", "artifact"],
        "params",
    )?;
    let kind = obj
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_params("kind is required"))?;
    let expected = obj
        .get("expected")
        .ok_or_else(|| invalid_params("expected derive report is required"))?;
    if expected.get("schema").and_then(Value::as_str) != Some(DERIVE_SCHEMA) {
        return Err(Error::new(
            "INVALID_EXPECTED",
            "expected.schema must be bk.asset-copy.derive/1",
            "Pass the unmodified derive report.",
        ));
    }
    let expected_kind = expected.get("kind").and_then(Value::as_str);
    if expected_kind != Some(kind) {
        return Err(Error::new(
            "INVALID_EXPECTED",
            "expected.kind does not match verify kind",
            "Pass the matching derive report.",
        ));
    }
    let parent_spec = parse_identity(
        obj.get("parent")
            .ok_or_else(|| invalid_params("parent is required"))?,
        "parent",
    )?;
    let artifact_spec = parse_identity(
        obj.get("artifact")
            .ok_or_else(|| invalid_params("artifact is required"))?,
        "artifact",
    )?;
    let (parent_path, parent_bytes) = read_parent(&parent_spec)?;
    let (artifact_path, artifact_bytes) = read_parent(&artifact_spec)?;
    let canonical_parent = fs::canonicalize(&parent_path).ok();
    let canonical_artifact = fs::canonicalize(&artifact_path).ok();
    if canonical_parent.is_some() && canonical_parent == canonical_artifact {
        return Err(Error::new(
            "INVALID_OPTION",
            "parent and artifact paths alias the same file",
            "Verify a fresh output copy against its direct parent.",
        ));
    }
    // Echo/cross-check caller-supplied identities for the files just read.
    for (name, spec, bytes) in [
        ("parent", &parent_spec, &parent_bytes),
        ("artifact", &artifact_spec, &artifact_bytes),
    ] {
        if let Some(declared) = spec.bytes {
            if declared != bytes.len() as u64 {
                return Err(Error::new(
                    "INVALID_OPTION",
                    format!("{name}.bytes does not match file length"),
                    "Have delivery recompute file bytes and digests.",
                )
                .with_details(json!({ "field": name, "actual_bytes": bytes.len(), "declared_bytes": declared })));
            }
        }
    }
    let (checks, measurements) = match kind {
        "merge_materials" => verify_merge(expected, &parent_bytes, &artifact_bytes)?,
        "repack_png" => verify_png(expected, &parent_bytes, &artifact_bytes)?,
        "convert_basis" => verify_basis(expected, &parent_bytes, &artifact_bytes)?,
        other => {
            return Err(invalid_option(
                format!("unsupported verify kind {other:?}"),
                json!({ "kind": other }),
            ));
        }
    };
    Ok(json!({
        "schema": VERIFY_SCHEMA,
        "ok": true,
        "action": "verify",
        "read_only": true,
        "changed": false,
        "kind": kind,
        "status": "verified",
        "parent": {
            "path": parent_path.to_string_lossy(),
            "bytes": parent_bytes.len(),
            "sha256": parent_spec.sha256,
            "digest_source": "caller_supplied"
        },
        "artifact": {
            "path": artifact_path.to_string_lossy(),
            "bytes": artifact_bytes.len(),
            "sha256": artifact_spec.sha256,
            "digest_source": "caller_supplied"
        },
        "expected": expected,
        "tool_versions": tool_versions(),
        "checks": checks,
        "measurements": measurements
    }))
}

/// Independently reread and verify one derive report against its parent and artifact files.
pub fn verify(params: &Value) -> Result<Value> {
    dispatch_verify(params)
}

const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
const PNG_SAFE_ANCILLARY: &[&[u8; 4]] = &[
    b"sRGB", b"gAMA", b"cHRM", b"iCCP", b"pHYs", b"tEXt", b"zTXt", b"iTXt", b"tIME", b"bKGD",
    b"sBIT", b"eXIf",
];

#[derive(Debug, Clone)]
struct PngChunk {
    kind: [u8; 4],
    data: Vec<u8>,
    raw: Vec<u8>,
}

#[derive(Debug, Clone)]
struct ParsedPng {
    width: u32,
    height: u32,
    bit_depth: u8,
    color_type: u8,
    interlace: u8,
    chunks: Vec<PngChunk>,
    first_idat: usize,
    last_idat: usize,
    preserved_chunks: Vec<String>,
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in bytes {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = if crc & 1 != 0 { 0xEDB8_8320 } else { 0 };
            crc = (crc >> 1) ^ mask;
        }
    }
    !crc
}

fn read_u32_be(bytes: &[u8], offset: usize, label: &str) -> Result<u32> {
    bytes
        .get(offset..offset + 4)
        .and_then(|slice| slice.try_into().ok())
        .map(u32::from_be_bytes)
        .ok_or_else(|| {
            Error::new(
                "INVALID_PNG",
                format!("{label} is truncated"),
                "Pass a valid PNG.",
            )
        })
}

fn chunk_kind_text(kind: &[u8; 4]) -> String {
    String::from_utf8_lossy(kind).into_owned()
}

fn make_png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + data.len());
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    out
}

fn png_error(reason: &str, code: &str, label: &str, message: String) -> Error {
    Error::new(
        code,
        format!("{label}: {message}"),
        "Only 8-bit non-interlaced PNGs with safe ancillary chunks and contiguous IDAT are supported.",
    )
    .with_details(json!({ "reason": reason }))
}

fn parse_png(bytes: &[u8], label: &str) -> Result<ParsedPng> {
    if bytes.len() < PNG_SIGNATURE.len() || bytes[..8] != PNG_SIGNATURE {
        return Err(png_error(
            "missing_signature",
            "INVALID_PNG",
            label,
            "missing PNG signature".into(),
        ));
    }
    let mut chunks = Vec::new();
    let mut offset = 8usize;
    while offset < bytes.len() {
        if offset + 12 > bytes.len() {
            return Err(png_error(
                "truncated_chunk_header",
                "INVALID_PNG",
                label,
                "truncated PNG chunk header".into(),
            ));
        }
        let length = read_u32_be(bytes, offset, label)? as usize;
        let mut kind = [0u8; 4];
        kind.copy_from_slice(&bytes[offset + 4..offset + 8]);
        if !kind.iter().all(|b| b.is_ascii_alphabetic()) {
            return Err(png_error(
                "invalid_chunk_type",
                "INVALID_PNG",
                label,
                format!("invalid PNG chunk type {}", chunk_kind_text(&kind)),
            ));
        }
        let data_start = offset + 8;
        let data_end = data_start.checked_add(length).ok_or_else(|| {
            png_error(
                "chunk_overflow",
                "INVALID_PNG",
                label,
                "PNG chunk length overflow".into(),
            )
        })?;
        let end = data_end.checked_add(4).ok_or_else(|| {
            png_error(
                "chunk_overflow",
                "INVALID_PNG",
                label,
                "PNG chunk length overflow".into(),
            )
        })?;
        if end > bytes.len() {
            return Err(png_error(
                "truncated_chunk",
                "INVALID_PNG",
                label,
                format!("PNG chunk {} exceeds file length", chunk_kind_text(&kind)),
            ));
        }
        let data = bytes[data_start..data_end].to_vec();
        let declared_crc = read_u32_be(bytes, data_end, label)?;
        let mut crc_input = Vec::with_capacity(4 + data.len());
        crc_input.extend_from_slice(&kind);
        crc_input.extend_from_slice(&data);
        if crc32(&crc_input) != declared_crc {
            return Err(png_error(
                "bad_crc",
                "INVALID_PNG",
                label,
                format!("PNG chunk {} has a bad CRC", chunk_kind_text(&kind)),
            ));
        }
        chunks.push(PngChunk {
            kind,
            data,
            raw: bytes[offset..end].to_vec(),
        });
        offset = end;
    }
    if offset != bytes.len() || chunks.len() < 3 {
        return Err(png_error(
            "invalid_chunk_layout",
            "INVALID_PNG",
            label,
            "PNG must contain IHDR, IDAT and IEND chunks".into(),
        ));
    }
    if chunks[0].kind != *b"IHDR" || chunks[0].data.len() != 13 {
        return Err(png_error(
            "invalid_ihdr",
            "INVALID_PNG",
            label,
            "first chunk must be a 13-byte IHDR".into(),
        ));
    }
    let ihdr = &chunks[0].data;
    let width = u32::from_be_bytes(ihdr[0..4].try_into().unwrap());
    let height = u32::from_be_bytes(ihdr[4..8].try_into().unwrap());
    let bit_depth = ihdr[8];
    let color_type = ihdr[9];
    let compression = ihdr[10];
    let filter = ihdr[11];
    let interlace = ihdr[12];
    if width == 0 || height == 0 || width > MAX_PNG_DIMENSION || height > MAX_PNG_DIMENSION {
        return Err(png_error(
            "dimension_limit",
            "UNSUPPORTED_PNG",
            label,
            format!("PNG dimensions {width}x{height} exceed the 8192 px first-sample limit"),
        ));
    }
    if (width as u64) * (height as u64) > MAX_PNG_PIXELS {
        return Err(png_error(
            "pixel_limit",
            "UNSUPPORTED_PNG",
            label,
            "PNG has more than 64 million pixels".into(),
        ));
    }
    if bit_depth != 8 {
        return Err(png_error(
            "bit_depth",
            "UNSUPPORTED_PNG",
            label,
            format!("PNG bit depth {bit_depth} is not supported; 16-bit to 8-bit downgrade is forbidden"),
        ));
    }
    if !matches!(color_type, 0 | 2 | 4 | 6) {
        return Err(png_error(
            "color_type",
            "UNSUPPORTED_PNG",
            label,
            format!("PNG color type {color_type} is not supported (palette/indexed content is rejected)"),
        ));
    }
    if compression != 0 || filter != 0 || interlace != 0 {
        return Err(png_error(
            if interlace != 0 { "interlaced" } else { "png_compression_or_filter" },
            "UNSUPPORTED_PNG",
            label,
            format!("PNG compression/filter/interlace ({compression}/{filter}/{interlace}) is not supported"),
        ));
    }
    let mut first_idat = None;
    let mut last_idat = None;
    let mut seen_idat = false;
    let mut idat_ended = false;
    let mut preserved_chunks = Vec::new();
    for (idx, chunk) in chunks.iter().enumerate() {
        if idx == 0 {
            continue;
        }
        let kind = &chunk.kind;
        if kind == b"IHDR" {
            return Err(png_error(
                "duplicate_ihdr",
                "INVALID_PNG",
                label,
                "duplicate IHDR chunk".into(),
            ));
        }
        if kind == b"IDAT" {
            if idat_ended {
                return Err(png_error(
                    "non_contiguous_idat",
                    "UNSUPPORTED_PNG",
                    label,
                    "IDAT chunks are not contiguous".into(),
                ));
            }
            if first_idat.is_none() {
                first_idat = Some(idx);
            }
            last_idat = Some(idx);
            seen_idat = true;
            continue;
        }
        if kind == b"IEND" {
            if idx != chunks.len() - 1 || chunk.data.len() != 0 {
                return Err(png_error(
                    "invalid_iend",
                    "INVALID_PNG",
                    label,
                    "IEND must be the last empty chunk".into(),
                ));
            }
            continue;
        }
        if *kind == *b"acTL" || *kind == *b"fcTL" || *kind == *b"fdAT" {
            return Err(png_error(
                "animated_png",
                "UNSUPPORTED_PNG",
                label,
                "animated PNG (APNG) chunks are not supported".into(),
            ));
        }
        if *kind == *b"PLTE" {
            return Err(png_error(
                "palette_png",
                "UNSUPPORTED_PNG",
                label,
                "palette/indexed PNG is not supported".into(),
            ));
        }
        if *kind == *b"tRNS" {
            return Err(png_error(
                "transparency_chunk",
                "UNSUPPORTED_PNG",
                label,
                "tRNS color-key transparency is not supported in the first sample".into(),
            ));
        }
        if seen_idat {
            idat_ended = true;
        }
        if kind[0].is_ascii_uppercase() {
            return Err(png_error(
                "unknown_critical_chunk",
                "UNSUPPORTED_PNG",
                label,
                format!("unknown critical PNG chunk {}", chunk_kind_text(kind)),
            ));
        }
        if !PNG_SAFE_ANCILLARY.iter().any(|safe| *safe == kind) {
            return Err(png_error(
                "unknown_ancillary_chunk",
                "UNSUPPORTED_PNG",
                label,
                format!("unknown or unsafe PNG chunk {}", chunk_kind_text(kind)),
            ));
        }
        preserved_chunks.push(chunk_kind_text(kind));
    }
    let (first_idat, last_idat) = match (first_idat, last_idat, seen_idat) {
        (Some(first), Some(last), true) => (first, last),
        _ => {
            return Err(png_error(
                "missing_idat",
                "INVALID_PNG",
                label,
                "PNG has no IDAT chunk".into(),
            ));
        }
    };
    let iend = chunks.last().unwrap();
    if iend.kind != *b"IEND" {
        return Err(png_error(
            "missing_iend",
            "INVALID_PNG",
            label,
            "PNG has no trailing IEND".into(),
        ));
    }
    Ok(ParsedPng {
        width,
        height,
        bit_depth,
        color_type,
        interlace,
        chunks,
        first_idat,
        last_idat,
        preserved_chunks,
    })
}

fn ihdr_color_type(color_type: u8) -> Option<ColorType> {
    match color_type {
        0 => Some(ColorType::L8),
        2 => Some(ColorType::Rgb8),
        4 => Some(ColorType::La8),
        6 => Some(ColorType::Rgba8),
        _ => None,
    }
}

fn color_type_name(color_type: ColorType) -> &'static str {
    match color_type {
        ColorType::L8 => "L8",
        ColorType::La8 => "LA8",
        ColorType::Rgb8 => "RGB8",
        ColorType::Rgba8 => "RGBA8",
        other => match other {
            _ => "unsupported",
        },
    }
}

fn color_type_channels(color_type: u8) -> usize {
    match color_type {
        0 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => 0,
    }
}

fn decode_png_raw(bytes: &[u8], label: &str) -> Result<(Vec<u8>, ColorType, u32, u32)> {
    let decoder = PngDecoder::new(Cursor::new(bytes)).map_err(|err| {
        png_error(
            "decode_failed",
            "INVALID_PNG",
            label,
            format!("cannot open PNG decoder: {err}"),
        )
    })?;
    let (width, height) = decoder.dimensions();
    let color_type = decoder.color_type();
    let total = decoder.total_bytes();
    if total > (MAX_PNG_PIXELS * 8) || total > usize::MAX as u64 {
        return Err(png_error(
            "decoded_size_limit",
            "UNSUPPORTED_PNG",
            label,
            "decoded PNG buffer exceeds the first-sample limit".into(),
        ));
    }
    let mut buffer = vec![0u8; total as usize];
    let decoder = decoder;
    decoder.read_image(&mut buffer).map_err(|err| {
        png_error(
            "decode_failed",
            "INVALID_PNG",
            label,
            format!("cannot decode PNG pixels: {err}"),
        )
    })?;
    Ok((buffer, color_type, width, height))
}

fn extended_color_type(color_type: ColorType) -> Result<ExtendedColorType> {
    match color_type {
        ColorType::L8 => Ok(ExtendedColorType::L8),
        ColorType::La8 => Ok(ExtendedColorType::La8),
        ColorType::Rgb8 => Ok(ExtendedColorType::Rgb8),
        ColorType::Rgba8 => Ok(ExtendedColorType::Rgba8),
        other => Err(Error::new(
            "UNSUPPORTED_PNG",
            format!("unsupported decoded PNG color type {other:?}"),
            "Only 8-bit L, LA, RGB and RGBA PNGs are supported.",
        )),
    }
}

fn compose_recompressed_png(
    parsed: &ParsedPng,
    raw_pixels: &[u8],
    color_type: ColorType,
    compression: CompressionType,
    filter: FilterType,
) -> Result<Vec<u8>> {
    let mut encoder_bytes = Vec::new();
    {
        let encoder = PngEncoder::new_with_quality(&mut encoder_bytes, compression, filter);
        encoder
            .write_image(
                raw_pixels,
                parsed.width,
                parsed.height,
                extended_color_type(color_type)?,
            )
            .map_err(|err| {
                Error::new(
                    "PNG_ENCODE_FAILED",
                    format!("PNG encoder failed: {err}"),
                    "Report this as an asset-copy defect.",
                )
            })?;
    }
    let encoded = parse_png(&encoder_bytes, "recompressed PNG candidate")?;
    if encoded.chunks[0].data != parsed.chunks[0].data {
        return Err(Error::new(
            "PNG_ENCODE_FAILED",
            "recompressed PNG changed IHDR fields",
            "Report this as an asset-copy defect.",
        ));
    }
    for chunk in &encoded.chunks {
        if chunk.kind != *b"IHDR" && chunk.kind != *b"IDAT" && chunk.kind != *b"IEND" {
            return Err(Error::new(
                "PNG_ENCODE_FAILED",
                format!(
                    "recompressed PNG unexpectedly contains chunk {}",
                    chunk_kind_text(&chunk.kind)
                ),
                "Report this as an asset-copy defect.",
            ));
        }
    }
    let mut new_idat = Vec::new();
    for chunk in &encoded.chunks {
        if chunk.kind == *b"IDAT" {
            new_idat.extend_from_slice(&chunk.data);
        }
    }
    if new_idat.is_empty() {
        return Err(Error::new(
            "PNG_ENCODE_FAILED",
            "recompressed PNG has no IDAT payload",
            "Report this as an asset-copy defect.",
        ));
    }
    let mut out = Vec::with_capacity(encoded.chunks[0].raw.len() + new_idat.len());
    out.extend_from_slice(&PNG_SIGNATURE);
    out.extend_from_slice(&parsed.chunks[0].raw);
    for chunk in &parsed.chunks[1..parsed.first_idat] {
        out.extend_from_slice(&chunk.raw);
    }
    out.extend_from_slice(&make_png_chunk(b"IDAT", &new_idat));
    for chunk in &parsed.chunks[parsed.last_idat + 1..parsed.chunks.len() - 1] {
        out.extend_from_slice(&chunk.raw);
    }
    out.extend_from_slice(&parsed.chunks[parsed.chunks.len() - 1].raw);
    Ok(out)
}

#[derive(Debug, Clone)]
struct PngAnalysis {
    parsed: ParsedPng,
    raw_pixels: Vec<u8>,
    color_name: &'static str,
    idat_before: usize,
    best_candidate_bytes: usize,
    best_candidate_idat: usize,
}

fn analyze_and_recompress_png(bytes: &[u8], label: &str) -> Result<(PngAnalysis, Option<Vec<u8>>)> {
    let parsed = parse_png(bytes, label)?;
    let expected_color = ihdr_color_type(parsed.color_type).ok_or_else(|| {
        png_error(
            "color_type",
            "UNSUPPORTED_PNG",
            label,
            format!("unsupported IHDR color type {}", parsed.color_type),
        )
    })?;
    let (raw_pixels, decoded_color, decoded_w, decoded_h) = decode_png_raw(bytes, label)?;
    if decoded_w != parsed.width || decoded_h != parsed.height || decoded_color != expected_color {
        return Err(png_error(
            "decoded_geometry_mismatch",
            "INVALID_PNG",
            label,
            "decoded PNG geometry/color type does not match IHDR".into(),
        ));
    }
    let expected_len = (parsed.width as usize)
        .checked_mul(parsed.height as usize)
        .and_then(|px| px.checked_mul(color_type_channels(parsed.color_type)))
        .ok_or_else(|| {
            png_error(
                "pixel_size_overflow",
                "INVALID_PNG",
                label,
                "pixel size overflow".into(),
            )
        })?;
    if raw_pixels.len() != expected_len {
        return Err(png_error(
            "decoded_length_mismatch",
            "INVALID_PNG",
            label,
            format!(
                "decoded pixel bytes {} do not match IHDR channels {}",
                raw_pixels.len(),
                expected_len
            ),
        ));
    }
    let idat_before: usize = parsed
        .chunks
        .iter()
        .filter(|chunk| chunk.kind == *b"IDAT")
        .map(|chunk| chunk.data.len())
        .sum();
    let filters = [
        FilterType::Adaptive,
        FilterType::Paeth,
        FilterType::Sub,
        FilterType::Up,
        FilterType::Avg,
        FilterType::NoFilter,
    ];
    let mut best: Option<(Vec<u8>, usize)> = None;
    for filter in filters {
        let candidate = compose_recompressed_png(
            &parsed,
            &raw_pixels,
            expected_color,
            CompressionType::Level(9),
            filter,
        )?;
        // Independent decode of the composed PNG for every candidate before choosing.
        let (decoded, decoded_ct, w, h) = decode_png_raw(&candidate, "composed PNG candidate")?;
        if decoded != raw_pixels
            || decoded_ct != expected_color
            || w != parsed.width
            || h != parsed.height
        {
            return Err(Error::new(
                "PNG_LOSSLESS_CHECK_FAILED",
                format!("{label}: candidate PNG did not round-trip every decoded channel byte"),
                "Do not reduce hidden RGB channels, alpha, bit depth or color interpretation.",
            ));
        }
        let parsed_candidate = parse_png(&candidate, "composed PNG candidate")?;
        if parsed_candidate.chunks[0].data != parsed.chunks[0].data {
            return Err(Error::new(
                "PNG_LOSSLESS_CHECK_FAILED",
                format!("{label}: candidate PNG changed IHDR"),
                "Preserve IHDR exactly.",
            ));
        }
        if parsed_candidate.preserved_chunks != parsed.preserved_chunks {
            return Err(Error::new(
                "PNG_LOSSLESS_CHECK_FAILED",
                format!("{label}: candidate PNG lost or reordered safe ancillary chunks"),
                "Preserve safely copyable ancillary chunks exactly.",
            ));
        }
        let candidate_idat: usize = parsed_candidate
            .chunks
            .iter()
            .filter(|chunk| chunk.kind == *b"IDAT")
            .map(|chunk| chunk.data.len())
            .sum();
        match &best {
            Some((current, _)) if candidate.len() >= current.len() => {}
            _ => best = Some((candidate, candidate_idat)),
        }
    }
    let (best_png, best_idat) = best.ok_or_else(|| {
        Error::new(
            "PNG_ENCODE_FAILED",
            "no PNG compression candidates were produced",
            "Report this as an asset-copy defect.",
        )
    })?;
    let best_len = best_png.len();
    let smaller = best_png.len() < bytes.len();
    let analysis = PngAnalysis {
        color_name: color_type_name(expected_color),
        parsed,
        raw_pixels,
        idat_before,
        best_candidate_bytes: best_len,
        best_candidate_idat: best_idat,
    };
    if smaller {
        Ok((analysis, Some(best_png)))
    } else {
        Ok((analysis, None))
    }
}

#[derive(Debug, Clone)]
struct BufferViewInfo {
    offset: usize,
    len: usize,
}

fn parse_buffer_views(doc: &Value, bin: &[u8]) -> Result<(Vec<BufferViewInfo>, usize)> {
    let buffers = object_array(doc, "buffers")?;
    if buffers.len() != 1 {
        return Err(Error::new(
            "UNSUPPORTED_GLB",
            "repack_png requires exactly one embedded GLB buffer",
            "Use a standard self-contained GLB with one BIN buffer for PNG repacking.",
        ));
    }
    let buffer_obj = buffers[0].as_object().ok_or_else(|| {
        Error::new(
            "INVALID_GLB",
            "buffers[0] must be an object",
            "Pass a valid GLB 2.0 file.",
        )
    })?;
    if buffer_obj.get("uri").is_some_and(|v| !v.is_null()) {
        return Err(Error::new(
            "EXTERNAL_BUFFER_UNSUPPORTED",
            "repack_png cannot rewrite an external buffer URI",
            "Use a self-contained GLB with an embedded BIN buffer.",
        ));
    }
    let byte_length = buffer_obj
        .get("byteLength")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                "buffers[0].byteLength is required",
                "Pass a valid GLB 2.0 file.",
            )
        })? as usize;
    if byte_length > bin.len() {
        return Err(Error::new(
            "INVALID_GLB",
            format!(
                "buffer byteLength {byte_length} exceeds BIN chunk length {}",
                bin.len()
            ),
            "Pass a valid GLB 2.0 file.",
        ));
    }
    let view_values = object_array(doc, "bufferViews")?;
    let mut views = Vec::with_capacity(view_values.len());
    for (idx, view) in view_values.iter().enumerate() {
        let obj = view.as_object().ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                "bufferView must be an object",
                "Pass a valid GLB 2.0 file.",
            )
        })?;
        let buffer_index = obj.get("buffer").and_then(Value::as_u64).unwrap_or(0) as usize;
        if buffer_index != 0 {
            return Err(Error::new(
                "UNSUPPORTED_GLB",
                format!(
                    "bufferView {idx} references buffer {buffer_index}; only buffer 0 is supported"
                ),
                "Use a self-contained GLB with one buffer.",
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
                format!("bufferView {idx} range {offset}..{end} exceeds buffer byteLength {byte_length}"),
                "Pass a valid GLB 2.0 file.",
            ));
        }
        views.push(BufferViewInfo { offset, len });
    }
    let mut ordered: Vec<usize> = (0..views.len()).collect();
    ordered.sort_by_key(|&idx| (views[idx].offset, views[idx].len));
    for pair in ordered.windows(2) {
        let left = &views[pair[0]];
        let right = &views[pair[1]];
        if left.len > 0 && right.len > 0 && left.offset + left.len > right.offset {
            return Err(Error::new(
                "OVERLAPPING_BUFFER_VIEWS",
                format!(
                    "bufferViews {} and {} overlap ({}+{} > {})",
                    pair[0], pair[1], left.offset, left.len, right.offset
                ),
                "First-sample PNG repacking requires non-overlapping bufferViews.",
            ));
        }
    }
    Ok((views, byte_length))
}

fn collect_buffer_view_refs(
    value: &Value,
    path: &str,
    out: &mut std::collections::BTreeMap<usize, Vec<String>>,
) {
    match value {
        Value::Object(obj) => {
            if let Some(view_idx) = obj.get("bufferView").and_then(Value::as_u64) {
                out.entry(view_idx as usize)
                    .or_default()
                    .push(format!("{path}.bufferView"));
            }
            for (key, child) in obj {
                if key == "bufferView" {
                    continue;
                }
                let next = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                collect_buffer_view_refs(child, &next, out);
            }
        }
        Value::Array(items) => {
            for (idx, child) in items.iter().enumerate() {
                collect_buffer_view_refs(child, &format!("{path}[{idx}]"), out);
            }
        }
        _ => {}
    }
}

fn png_signature_matches(data: &[u8]) -> bool {
    data.len() >= 8 && data[..8] == PNG_SIGNATURE
}

#[derive(Debug, Clone)]
struct PngImageOutcome {
    image_index: usize,
    name: Option<String>,
    mime_type: Option<String>,
    view_index: Option<usize>,
    status: &'static str,
    reason: Option<&'static str>,
    bytes_before: Option<usize>,
    bytes_after: Option<usize>,
    analysis: Option<PngAnalysis>,
    new_png: Option<Vec<u8>>,
}

fn parse_png_targets(raw: &Map<String, Value>) -> Result<Option<Vec<Value>>> {
    match raw.get("targets") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => {
            if items.is_empty() {
                return Err(invalid_option(
                    "targets must not be empty when supplied",
                    json!({ "field": "targets" }),
                ));
            }
            let mut out = Vec::new();
            for item in items {
                match item {
                    Value::Number(number) if number.as_u64().is_some() => out.push(item.clone()),
                    Value::String(text) if !text.is_empty() => out.push(item.clone()),
                    _ => {
                        return Err(invalid_option(
                            "targets must contain non-negative image indices or non-empty image names",
                            json!({ "field": "targets", "value": item }),
                        ));
                    }
                }
            }
            Ok(Some(out))
        }
        Some(_) => Err(invalid_option(
            "targets must be an array of image indices or names",
            json!({ "field": "targets" }),
        )),
    }
}

fn resolve_target_indices(
    doc: &Value,
    targets: Option<&[Value]>,
) -> Result<std::collections::BTreeSet<usize>> {
    let images = object_array(doc, "images")?;
    let mut selected = std::collections::BTreeSet::new();
    let Some(targets) = targets else {
        return Ok(selected);
    };
    for target in targets {
        let idx = match target {
            Value::Number(n) => {
                let idx = n.as_u64().unwrap() as usize;
                if idx >= images.len() {
                    return Err(invalid_option(
                        format!(
                            "target image index {idx} is outside images array len {}",
                            images.len()
                        ),
                        json!({ "field": "targets", "image_index": idx }),
                    ));
                }
                idx
            }
            Value::String(name) => {
                let matches: Vec<usize> = images
                    .iter()
                    .enumerate()
                    .filter(|(_, image)| {
                        image.get("name").and_then(Value::as_str) == Some(name.as_str())
                    })
                    .map(|(idx, _)| idx)
                    .collect();
                if matches.len() != 1 {
                    return Err(invalid_option(
                        format!("target image name {name:?} must match exactly one image"),
                        json!({ "field": "targets", "name": name, "matches": matches }),
                    ));
                }
                matches[0]
            }
            _ => unreachable!(),
        };
        if !selected.insert(idx) {
            return Err(invalid_option(
                format!("target image {idx} is listed more than once"),
                json!({ "field": "targets", "image_index": idx }),
            ));
        }
    }
    Ok(selected)
}

fn rebuild_glb_buffer(
    doc: &Value,
    parent_bin: &[u8],
    views: &[BufferViewInfo],
    replacements: &std::collections::BTreeMap<usize, Vec<u8>>,
) -> Result<(Value, Vec<u8>, Vec<(usize, usize, usize)>)> {
    let mut order: Vec<usize> = (0..views.len()).collect();
    order.sort_by_key(|&idx| (views[idx].offset, views[idx].len));
    let mut new_bin = Vec::new();
    let mut new_offsets = vec![0usize; views.len()];
    let mut new_lens = vec![0usize; views.len()];
    for &idx in &order {
        let payload: &[u8] = match replacements.get(&idx) {
            Some(bytes) => bytes.as_slice(),
            None => {
                let view = &views[idx];
                &parent_bin[view.offset..view.offset + view.len]
            }
        };
        let pad = (4 - new_bin.len() % 4) % 4;
        new_bin.extend(std::iter::repeat_n(0u8, pad));
        let offset = new_bin.len();
        new_offsets[idx] = offset;
        new_lens[idx] = payload.len();
        new_bin.extend_from_slice(payload);
    }
    let buffer_byte_length = new_bin.len();
    let mut child_doc = doc.clone();
    let obj = child_doc.as_object_mut().ok_or_else(|| {
        Error::new(
            "INVALID_GLB",
            "glTF root must be an object",
            "Pass a valid GLB 2.0 file.",
        )
    })?;
    if let Some(Value::Array(view_values)) = obj.get_mut("bufferViews") {
        for (idx, view_value) in view_values.iter_mut().enumerate() {
            let view_obj = view_value.as_object_mut().ok_or_else(|| {
                Error::new(
                    "INVALID_GLB",
                    "bufferView must be an object",
                    "Pass a valid GLB 2.0 file.",
                )
            })?;
            view_obj.insert(
                "byteOffset".into(),
                Value::Number((new_offsets[idx] as u64).into()),
            );
            view_obj.insert(
                "byteLength".into(),
                Value::Number((new_lens[idx] as u64).into()),
            );
        }
    }
    if let Some(Value::Array(buffers)) = obj.get_mut("buffers") {
        if let Some(buffer_obj) = buffers[0].as_object_mut() {
            buffer_obj.insert(
                "byteLength".into(),
                Value::Number((buffer_byte_length as u64).into()),
            );
        }
    }
    let tuple: Vec<(usize, usize, usize)> = (0..views.len())
        .map(|idx| (idx, new_offsets[idx], new_lens[idx]))
        .collect();
    Ok((child_doc, new_bin, tuple))
}

fn png_summary_json(analysis: &PngAnalysis, new_png: Option<&[u8]>) -> Value {
    let parsed = &analysis.parsed;
    let new_len = new_png.map(|bytes| bytes.len());
    json!({
        "width": parsed.width,
        "height": parsed.height,
        "bit_depth": parsed.bit_depth,
        "color_type": parsed.color_type,
        "color_type_name": analysis.color_name,
        "interlace": parsed.interlace,
        "chunks_before": parsed.chunks.len(),
        "idat_bytes_before": analysis.idat_before,
        "idat_bytes_after": if new_png.is_some() { Some(analysis.best_candidate_idat) } else { None },
        "preserved_chunks": parsed.preserved_chunks,
        "best_candidate_bytes": analysis.best_candidate_bytes,
        "decoded_pixel_bytes": analysis.raw_pixels.len(),
        "decoded_pixels_equal": true,
        "hidden_rgb_preserved": true,
        "ihdr_preserved": true,
        "candidate_png_chunks_safe": true,
        "bytes_candidate": new_len
    })
}

fn image_status_json(outcome: &PngImageOutcome, view_after: Option<(usize, usize)>) -> Value {
    let mut obj = Map::new();
    obj.insert("image_index".into(), json!(outcome.image_index));
    obj.insert("name".into(), json!(outcome.name));
    obj.insert("mime_type".into(), json!(outcome.mime_type));
    obj.insert("source_buffer_view".into(), json!(outcome.view_index));
    obj.insert("status".into(), json!(outcome.status));
    obj.insert("reason".into(), json!(outcome.reason));
    obj.insert("bytes_before".into(), json!(outcome.bytes_before));
    obj.insert("bytes_after".into(), json!(outcome.bytes_after));
    obj.insert(
        "byte_delta".into(),
        match (outcome.bytes_before, outcome.bytes_after) {
            (Some(before), Some(after)) => json!(after as i64 - before as i64),
            _ => Value::Null,
        },
    );
    if let Some(analysis) = &outcome.analysis {
        obj.insert(
            "png".into(),
            png_summary_json(analysis, outcome.new_png.as_deref()),
        );
    }
    if let Some((offset, len)) = view_after {
        obj.insert(
            "buffer_view_after".into(),
            json!({ "byte_offset": offset, "byte_length": len }),
        );
    }
    Value::Object(obj)
}

fn derive_png(
    raw: &Map<String, Value>,
    parent_spec: &IdentitySpec,
    parent_path: &Path,
    parent_bytes: &[u8],
    out_str: &str,
    _out_path: &Path,
) -> Result<(Value, Option<Vec<u8>>)> {
    let requested_targets = parse_png_targets(raw)?;
    let parent = parse_glb(parent_bytes, "parent GLB")?;
    let parent_doc = parent.doc.clone();
    if !parent.has_bin {
        return Err(Error::new(
            "INVALID_GLB",
            "repack_png parent GLB has no BIN chunk",
            "Use a self-contained GLB with an embedded BIN buffer.",
        ));
    }
    let (views, _buffer_byte_length) = parse_buffer_views(&parent_doc, &parent.bin)?;
    let images = object_array(&parent_doc, "images")?.to_vec();
    let explicit_targets = resolve_target_indices(&parent_doc, requested_targets.as_deref())?;
    let mut refs = std::collections::BTreeMap::new();
    collect_buffer_view_refs(&parent_doc, "", &mut refs);

    let mut outcomes: Vec<PngImageOutcome> = Vec::new();
    let mut selected_indices: Vec<usize> = Vec::new();
    for (image_idx, image) in images.iter().enumerate() {
        let obj = image.as_object().ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                "image entry must be an object",
                "Pass a valid GLB 2.0 file.",
            )
        })?;
        let name = obj.get("name").and_then(Value::as_str).map(str::to_string);
        let mime_type = obj
            .get("mimeType")
            .and_then(Value::as_str)
            .map(str::to_string);
        let uri = obj.get("uri").and_then(Value::as_str);
        let view_index = match obj.get("bufferView") {
            None | Some(Value::Null) => None,
            Some(Value::Number(number)) => {
                let idx = number.as_u64().ok_or_else(|| {
                    Error::new(
                        "INVALID_GLB",
                        "image bufferView must be an integer",
                        "Pass a valid GLB 2.0 file.",
                    )
                })? as usize;
                if idx >= views.len() {
                    return Err(Error::new(
                        "INVALID_GLB",
                        format!(
                            "image {image_idx} bufferView {idx} is outside bufferViews len {}",
                            views.len()
                        ),
                        "Pass a valid GLB 2.0 file.",
                    ));
                }
                Some(idx)
            }
            Some(_) => {
                return Err(Error::new(
                    "INVALID_GLB",
                    format!("image {image_idx} has invalid bufferView"),
                    "Pass a valid GLB 2.0 file.",
                ));
            }
        };
        let bytes_before = view_index.map(|view_idx| views[view_idx].len);
        let data: Vec<u8> = match view_index {
            Some(view_idx) => {
                let view = &views[view_idx];
                parent.bin[view.offset..view.offset + view.len].to_vec()
            }
            None => Vec::new(),
        };
        let is_png = uri.is_none()
            && view_index.is_some()
            && (mime_type.as_deref() == Some("image/png")
                || (mime_type.is_none() && png_signature_matches(&data)));
        let explicitly_selected = explicit_targets.contains(&image_idx);
        let selected = if explicit_targets.is_empty() {
            requested_targets.is_none() && is_png
        } else {
            explicitly_selected
        };
        if explicitly_selected && !is_png {
            return Err(Error::new(
                "UNSUPPORTED_IMAGE",
                format!("target image {image_idx} is not an embedded PNG"),
                "Target only embedded 8-bit PNG images; leave JPEG or external images untouched.",
            )
            .with_details(json!({ "image_index": image_idx, "name": name, "mime_type": mime_type, "uri": uri })));
        }
        if !selected {
            let reason = if requested_targets.is_none() {
                if uri.is_some() {
                    "external_uri"
                } else if view_index.is_none() {
                    "no_buffer_view"
                } else {
                    "not_png"
                }
            } else {
                "unselected"
            };
            outcomes.push(PngImageOutcome {
                image_index: image_idx,
                name,
                mime_type,
                view_index,
                status: if requested_targets.is_none() && !is_png {
                    "ignored"
                } else {
                    "unselected"
                },
                reason: Some(reason),
                bytes_before,
                bytes_after: bytes_before,
                analysis: None,
                new_png: None,
            });
            continue;
        }
        let view_idx = view_index.ok_or_else(|| {
            Error::new(
                "UNSUPPORTED_IMAGE",
                format!("image {image_idx} has no embedded bufferView"),
                "PNG repacking requires embedded bufferView images.",
            )
        })?;
        let expected_ref = format!("images[{image_idx}].bufferView");
        let view_refs = refs.get(&view_idx).cloned().unwrap_or_default();
        if view_refs.len() != 1 || view_refs[0] != expected_ref {
            return Err(Error::new(
                "SHARED_BUFFER",
                format!(
                    "image {image_idx} bufferView {view_idx} is shared or has additional references: {:?}",
                    view_refs
                ),
                "Reject shared bufferViews before replacing PNG bytes; one image must own its bufferView.",
            )
            .with_details(json!({ "image_index": image_idx, "buffer_view": view_idx, "references": view_refs })));
        }
        let label = format!(
            "image {image_idx}{}",
            name.as_ref().map(|n| format!(" ({n})")).unwrap_or_default()
        );
        let (analysis, new_png) = analyze_and_recompress_png(&data, &label)?;
        let new_len = new_png.as_ref().map(|bytes| bytes.len());
        let status = if new_png.is_some() {
            "replaced"
        } else {
            "kept"
        };
        outcomes.push(PngImageOutcome {
            image_index: image_idx,
            name,
            mime_type,
            view_index: Some(view_idx),
            status,
            reason: if new_png.is_some() {
                None
            } else {
                Some("not_smaller")
            },
            bytes_before,
            bytes_after: Some(new_len.unwrap_or(data.len())),
            analysis: Some(analysis),
            new_png,
        });
        selected_indices.push(image_idx);
    }

    let mut replacements: std::collections::BTreeMap<usize, Vec<u8>> =
        std::collections::BTreeMap::new();
    for outcome in &outcomes {
        if outcome.status == "replaced" {
            let view_idx = outcome.view_index.unwrap();
            replacements.insert(view_idx, outcome.new_png.clone().unwrap());
        }
    }
    let had_selected_png = !selected_indices.is_empty();
    if !had_selected_png || replacements.is_empty() {
        let reason = if !had_selected_png {
            "no_png_images"
        } else {
            "no_png_improvement"
        };
        let image_reports: Vec<Value> = outcomes
            .iter()
            .map(|o| image_status_json(o, None))
            .collect();
        let report = json!({
            "schema": DERIVE_SCHEMA,
            "ok": true,
            "action": "derive",
            "kind": "repack_png",
            "status": "skipped",
            "reason": reason,
            "parent": parent_json(parent_spec, parent_path, parent_bytes.len()),
            "artifact": Value::Null,
            "params": {
                "kind": "repack_png",
                "targets": requested_targets
            },
            "tool_versions": tool_versions(),
            "images": image_reports,
            "mapping": {
                "images": outcomes.iter().map(|o| json!({
                    "image_index": o.image_index,
                    "name": o.name,
                    "status": o.status,
                    "reason": o.reason,
                    "source_buffer_view": o.view_index
                })).collect::<Vec<_>>()
            },
            "measurements": {
                "parent_bytes": parent_bytes.len(),
                "artifact_bytes": Value::Null,
                "byte_delta": 0,
                "images_total": images.len(),
                "png_images_selected": selected_indices.len(),
                "images_replaced": 0,
                "images_kept": outcomes.iter().filter(|o| o.status == "kept").count()
            },
            "checks": {
                "applied": false,
                "png_decoded_pixels_equal": true,
                "source_unchanged": true
            },
            "losses": []
        });
        return Ok((report, None));
    }
    let (child_doc, new_bin, view_layout) =
        rebuild_glb_buffer(&parent_doc, &parent.bin, &views, &replacements)?;
    let candidate = encode_glb(&child_doc, Some(&new_bin))?;
    let layout_map: std::collections::BTreeMap<usize, (usize, usize)> = view_layout
        .iter()
        .map(|&(idx, offset, len)| (idx, (offset, len)))
        .collect();
    let image_reports: Vec<Value> = outcomes
        .iter()
        .map(|outcome| {
            let after = outcome
                .view_index
                .and_then(|view_idx| layout_map.get(&view_idx).copied());
            image_status_json(outcome, after)
        })
        .collect();
    let mut offsets_changed = 0usize;
    let mut lengths_changed = 0usize;
    for (idx, view) in views.iter().enumerate() {
        let (new_offset, new_len) = layout_map[&idx];
        if new_offset != view.offset {
            offsets_changed += 1;
        }
        if new_len != view.len {
            lengths_changed += 1;
        }
    }
    let png_before: usize = outcomes
        .iter()
        .filter(|o| o.status == "replaced")
        .filter_map(|o| o.bytes_before)
        .sum();
    let png_after: usize = outcomes
        .iter()
        .filter(|o| o.status == "replaced")
        .filter_map(|o| o.bytes_after)
        .sum();
    let smaller = candidate.len() < parent_bytes.len();
    if !smaller {
        let report = json!({
            "schema": DERIVE_SCHEMA,
            "ok": true,
            "action": "derive",
            "kind": "repack_png",
            "status": "skipped",
            "reason": "not_beneficial_file_size",
            "parent": parent_json(parent_spec, parent_path, parent_bytes.len()),
            "artifact": Value::Null,
            "params": {
                "kind": "repack_png",
                "targets": requested_targets
            },
            "tool_versions": tool_versions(),
            "images": image_reports,
            "mapping": {
                "images": outcomes.iter().map(|o| json!({
                    "image_index": o.image_index,
                    "name": o.name,
                    "status": o.status,
                    "reason": o.reason,
                    "source_buffer_view": o.view_index,
                    "candidate_bytes_after": o.bytes_after
                })).collect::<Vec<_>>()
            },
            "measurements": {
                "parent_bytes": parent_bytes.len(),
                "candidate_bytes": candidate.len(),
                "artifact_bytes": Value::Null,
                "byte_delta": candidate.len() as i64 - parent_bytes.len() as i64,
                "images_total": images.len(),
                "png_images_selected": selected_indices.len(),
                "images_replaced": 0,
                "images_kept": outcomes.iter().filter(|o| o.status == "kept").count()
            },
            "checks": {
                "applied": false,
                "output_smaller": false,
                "candidate_png_decoded_pixels_equal": true
            },
            "losses": []
        });
        return Ok((report, None));
    }
    let report = json!({
        "schema": DERIVE_SCHEMA,
        "ok": true,
        "action": "derive",
        "kind": "repack_png",
        "status": "applied",
        "reason": Value::Null,
        "parent": parent_json(parent_spec, parent_path, parent_bytes.len()),
        "artifact": {
            "path": out_str,
            "bytes": candidate.len()
        },
        "params": {
            "kind": "repack_png",
            "targets": requested_targets
        },
        "tool_versions": tool_versions(),
        "images": image_reports,
        "mapping": {
            "images": outcomes.iter().map(|o| json!({
                "image_index": o.image_index,
                "name": o.name,
                "status": o.status,
                "reason": o.reason,
                "source_buffer_view": o.view_index,
                "buffer_view_after": o.view_index.and_then(|idx| layout_map.get(&idx).map(|&(offset, len)| json!({"byte_offset": offset, "byte_length": len})))
            })).collect::<Vec<_>>(),
            "buffer_views": (0..views.len()).map(|idx| json!({
                "buffer_view": idx,
                "old_byte_offset": views[idx].offset,
                "old_byte_length": views[idx].len,
                "new_byte_offset": layout_map[&idx].0,
                "new_byte_length": layout_map[&idx].1,
                "payload_replaced": replacements.contains_key(&idx)
            })).collect::<Vec<_>>()
        },
        "measurements": {
            "parent_bytes": parent_bytes.len(),
            "artifact_bytes": candidate.len(),
            "byte_delta": candidate.len() as i64 - parent_bytes.len() as i64,
            "images_total": images.len(),
            "png_images_selected": selected_indices.len(),
            "images_replaced": outcomes.iter().filter(|o| o.status == "replaced").count(),
            "images_kept": outcomes.iter().filter(|o| o.status == "kept").count(),
            "replaced_png_bytes_before": png_before,
            "replaced_png_bytes_after": png_after,
            "replaced_png_byte_delta": png_after as i64 - png_before as i64,
            "buffer_views_total": views.len(),
            "buffer_view_offsets_changed": offsets_changed,
            "buffer_view_lengths_changed": lengths_changed
        },
        "checks": {
            "glb_valid": true,
            "png_inputs_supported": true,
            "png_ihdr_preserved": true,
            "png_safe_ancillary_chunks_preserved": true,
            "png_decoded_pixels_equal_all_channels": true,
            "png_hidden_rgb_preserved": true,
            "each_replaced_png_strictly_smaller": true,
            "all_unchanged_buffer_view_payloads_preserved": true,
            "all_buffer_view_references_unchanged": true,
            "buffer_views_4_byte_aligned": true,
            "output_smaller": true,
            "applied": true
        },
        "losses": {
            "pixel_lossless": true,
            "bit_depth_downgrade": false,
            "color_interpretation_lost": false,
            "removed_safe_chunks": [],
            "removed_unsafe_chunks": [],
            "notes": "Only IDAT zlib payload was recompressed with the image crate at the original 8-bit color type and dimensions; IHDR and safe ancillary chunks were preserved byte-for-byte. Byte compression does not change image count or maximum edge pixel budgets."
        }
    });
    verify_png_internal(parent_bytes, &candidate, &report)?;
    Ok((report, Some(candidate)))
}

fn normalize_png_doc_for_compare(doc: &Value) -> Result<Value> {
    let mut clone = doc.clone();
    let obj = clone.as_object_mut().ok_or_else(|| {
        Error::new(
            "INVALID_GLB",
            "glTF root must be an object",
            "Pass a valid GLB 2.0 file.",
        )
    })?;
    if let Some(Value::Array(views)) = obj.get_mut("bufferViews") {
        for view in views {
            if let Some(view_obj) = view.as_object_mut() {
                view_obj.remove("byteOffset");
                view_obj.remove("byteLength");
            }
        }
    }
    if let Some(Value::Array(buffers)) = obj.get_mut("buffers") {
        for buffer in buffers {
            if let Some(buffer_obj) = buffer.as_object_mut() {
                buffer_obj.remove("byteLength");
            }
        }
    }
    Ok(clone)
}

fn png_payload_slice<'a>(bin: &'a [u8], view: &BufferViewInfo, label: &str) -> Result<&'a [u8]> {
    bin.get(view.offset..view.offset + view.len).ok_or_else(|| {
        Error::new(
            "VERIFY_FAILED",
            format!("{label} bufferView payload is out of bounds"),
            "Artifact GLB buffer layout is invalid.",
        )
    })
}

fn verify_png_internal(
    parent_bytes: &[u8],
    artifact_bytes: &[u8],
    expected: &Value,
) -> Result<(Value, Value)> {
    let parent = parse_glb(parent_bytes, "parent GLB")?;
    let artifact = parse_glb(artifact_bytes, "artifact GLB")?;
    if !parent.has_bin || !artifact.has_bin {
        return Err(Error::new(
            "VERIFY_FAILED",
            "repack_png parent or artifact GLB has no BIN chunk",
            "Use embedded GLB buffer payloads.",
        ));
    }
    let (parent_views, _) = parse_buffer_views(&parent.doc, &parent.bin).map_err(|err| {
        Error::new(
            "VERIFY_FAILED",
            format!("parent GLB buffer layout invalid: {}", err.message()),
            "Verify a valid parent GLB.",
        )
    })?;
    let (artifact_views, artifact_buffer_len) = parse_buffer_views(&artifact.doc, &artifact.bin)
        .map_err(|err| {
            Error::new(
                "VERIFY_FAILED",
                format!("artifact GLB buffer layout invalid: {}", err.message()),
                "Re-derive the artifact.",
            )
        })?;
    if parent_views.len() != artifact_views.len() {
        return Err(Error::new(
            "VERIFY_FAILED",
            "repack_png changed bufferView count",
            "Only payload bytes and buffer layout offsets/lengths may change.",
        ));
    }
    let parent_norm = normalize_png_doc_for_compare(&parent.doc)?;
    let artifact_norm = normalize_png_doc_for_compare(&artifact.doc)?;
    if parent_norm != artifact_norm {
        let mut diffs = Vec::new();
        value_diff_paths(&parent_norm, &artifact_norm, "", &mut diffs);
        return Err(Error::new(
            "VERIFY_FAILED",
            "repack_png changed JSON fields outside allowed buffer layout fields",
            "Only bufferViews byteOffset/byteLength and buffers byteLength may change besides PNG payloads.",
        )
        .with_details(json!({ "changed_paths": diffs })));
    }
    for (idx, view) in artifact_views.iter().enumerate() {
        if view.offset % 4 != 0 {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!(
                    "artifact bufferView {idx} offset {} is not 4-byte aligned",
                    view.offset
                ),
                "Rebuild bufferViews aligned to 4 bytes.",
            ));
        }
    }
    let artifact_buffer = artifact
        .doc
        .get("buffers")
        .and_then(|b| b.get(0))
        .and_then(|b| b.get("byteLength"))
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            Error::new(
                "VERIFY_FAILED",
                "artifact buffers[0].byteLength missing",
                "Re-derive the artifact.",
            )
        })? as usize;
    if artifact_buffer != artifact_buffer_len {
        return Err(Error::new(
            "VERIFY_FAILED",
            "artifact buffers[0].byteLength does not match view layout",
            "Re-derive the artifact.",
        ));
    }
    if artifact.bin.len() < artifact_buffer || artifact.bin.len() - artifact_buffer >= 4 {
        return Err(Error::new(
            "VERIFY_FAILED",
            "artifact BIN chunk padding length is invalid",
            "Re-derive the artifact.",
        ));
    }
    if artifact.bin[artifact_buffer..].iter().any(|b| *b != 0) {
        return Err(Error::new(
            "VERIFY_FAILED",
            "artifact BIN chunk padding is not zero",
            "Re-derive the artifact.",
        ));
    }
    let parent_refs = {
        let mut refs = std::collections::BTreeMap::new();
        collect_buffer_view_refs(&parent.doc, "", &mut refs);
        refs
    };
    let artifact_refs = {
        let mut refs = std::collections::BTreeMap::new();
        collect_buffer_view_refs(&artifact.doc, "", &mut refs);
        refs
    };
    let expected_images = expected
        .get("images")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            Error::new(
                "INVALID_EXPECTED",
                "expected.images is missing",
                "Pass the unmodified derive report.",
            )
        })?;
    let mut expected_replaced: std::collections::BTreeMap<usize, (usize, usize, usize)> =
        std::collections::BTreeMap::new();
    for image in expected_images {
        if image.get("status").and_then(Value::as_str) == Some("replaced") {
            let image_index = image
                .get("image_index")
                .and_then(Value::as_u64)
                .ok_or_else(|| {
                    Error::new(
                        "INVALID_EXPECTED",
                        "replaced image is missing image_index",
                        "Pass the unmodified derive report.",
                    )
                })? as usize;
            let view_index = image
                .get("source_buffer_view")
                .and_then(Value::as_u64)
                .ok_or_else(|| {
                    Error::new(
                        "INVALID_EXPECTED",
                        "replaced image is missing source_buffer_view",
                        "Pass the unmodified derive report.",
                    )
                })? as usize;
            let before = image
                .get("bytes_before")
                .and_then(Value::as_u64)
                .ok_or_else(|| {
                    Error::new(
                        "INVALID_EXPECTED",
                        "replaced image is missing bytes_before",
                        "Pass the unmodified derive report.",
                    )
                })? as usize;
            let after = image
                .get("bytes_after")
                .and_then(Value::as_u64)
                .ok_or_else(|| {
                    Error::new(
                        "INVALID_EXPECTED",
                        "replaced image is missing bytes_after",
                        "Pass the unmodified derive report.",
                    )
                })? as usize;
            if expected_replaced
                .insert(view_index, (image_index, before, after))
                .is_some()
            {
                return Err(Error::new(
                    "INVALID_EXPECTED",
                    format!("duplicate replaced bufferView {view_index} in expected report"),
                    "Pass the unmodified derive report.",
                ));
            }
        }
    }
    if expected_replaced.is_empty() {
        return Err(Error::new(
            "INVALID_EXPECTED",
            "expected report has no replaced PNG images",
            "Only applied PNG repack reports can be verified.",
        ));
    }
    let mut pixel_checks = Vec::new();
    let mut png_before_total = 0usize;
    let mut png_after_total = 0usize;
    for (view_idx, (image_index, expected_before, expected_after)) in &expected_replaced {
        if *view_idx >= parent_views.len() {
            return Err(Error::new(
                "INVALID_EXPECTED",
                format!("expected replaced bufferView {view_idx} is out of range"),
                "Pass the unmodified derive report.",
            ));
        }
        let parent_payload = png_payload_slice(&parent.bin, &parent_views[*view_idx], "parent")?;
        let artifact_payload =
            png_payload_slice(&artifact.bin, &artifact_views[*view_idx], "artifact")?;
        if parent_payload.len() != *expected_before || artifact_payload.len() != *expected_after {
            return Err(Error::new(
                "INVALID_EXPECTED",
                format!("expected PNG byte counts do not match payloads for bufferView {view_idx}"),
                "Pass the unmodified derive report.",
            ));
        }
        if !(artifact_payload.len() < parent_payload.len()) {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("replaced PNG bufferView {view_idx} is not strictly smaller"),
                "Only strictly beneficial PNG repacks may be published.",
            ));
        }
        let parent_parsed = parse_png(parent_payload, &format!("parent image {image_index}"))
            .map_err(|err| {
                Error::new(
                    "VERIFY_FAILED",
                    format!("parent PNG invalid: {}", err.message()),
                    "Verify against the direct parent GLB.",
                )
            })?;
        let artifact_parsed = parse_png(artifact_payload, &format!("artifact image {image_index}"))
            .map_err(|err| {
                Error::new(
                    "VERIFY_FAILED",
                    format!("artifact PNG invalid: {}", err.message()),
                    "Re-derive the artifact.",
                )
            })?;
        if parent_parsed.chunks[0].raw != artifact_parsed.chunks[0].raw {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("PNG IHDR changed for bufferView {view_idx}"),
                "IHDR must be preserved exactly.",
            ));
        }
        let parent_safe: Vec<&Vec<u8>> = parent_parsed
            .chunks
            .iter()
            .filter(|c| c.kind != *b"IHDR" && c.kind != *b"IDAT" && c.kind != *b"IEND")
            .map(|c| &c.raw)
            .collect();
        let artifact_safe: Vec<&Vec<u8>> = artifact_parsed
            .chunks
            .iter()
            .filter(|c| c.kind != *b"IHDR" && c.kind != *b"IDAT" && c.kind != *b"IEND")
            .map(|c| &c.raw)
            .collect();
        if parent_safe != artifact_safe {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("PNG safe ancillary chunks changed for bufferView {view_idx}"),
                "Preserve safe ancillary chunks byte-for-byte in order.",
            ));
        }
        if parent_parsed.preserved_chunks != artifact_parsed.preserved_chunks {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("PNG ancillary chunk order changed for bufferView {view_idx}"),
                "Preserve ancillary chunk order.",
            ));
        }
        let (parent_raw, parent_ct, pw, ph) = decode_png_raw(parent_payload, "parent PNG")
            .map_err(|err| {
                Error::new(
                    "VERIFY_FAILED",
                    format!("parent PNG decode failed: {}", err.message()),
                    "Verify against the direct parent GLB.",
                )
            })?;
        let (artifact_raw, artifact_ct, aw, ah) = decode_png_raw(artifact_payload, "artifact PNG")
            .map_err(|err| {
                Error::new(
                    "VERIFY_FAILED",
                    format!("artifact PNG decode failed: {}", err.message()),
                    "Re-derive the artifact.",
                )
            })?;
        if parent_raw != artifact_raw || parent_ct != artifact_ct || pw != aw || ph != ah {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("PNG decoded pixels/channels differ for bufferView {view_idx}"),
                "Lossless PNG repacking must preserve every decoded channel byte including hidden RGB under alpha zero.",
            ));
        }
        if let Some(image) = parent
            .doc
            .get("images")
            .and_then(Value::as_array)
            .and_then(|arr| arr.get(*image_index))
        {
            if image.get("bufferView").and_then(Value::as_u64) != Some(*view_idx as u64) {
                return Err(Error::new(
                    "INVALID_EXPECTED",
                    format!(
                        "expected image {image_index} does not reference bufferView {view_idx}"
                    ),
                    "Pass the unmodified derive report.",
                ));
            }
        } else {
            return Err(Error::new(
                "INVALID_EXPECTED",
                format!("expected image {image_index} is missing from parent"),
                "Pass the unmodified derive report.",
            ));
        }
        let expected_ref = format!("images[{image_index}].bufferView");
        let parent_view_refs = parent_refs.get(view_idx).cloned().unwrap_or_default();
        let artifact_view_refs = artifact_refs.get(view_idx).cloned().unwrap_or_default();
        if parent_view_refs != vec![expected_ref.clone()]
            || artifact_view_refs != vec![expected_ref]
        {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("bufferView {view_idx} is shared or referenced differently"),
                "PNG bufferViews must have exactly one unchanged image reference.",
            ));
        }
        png_before_total += parent_payload.len();
        png_after_total += artifact_payload.len();
        pixel_checks.push(json!({
            "image_index": image_index,
            "buffer_view": view_idx,
            "bytes_before": parent_payload.len(),
            "bytes_after": artifact_payload.len(),
            "decoded_pixels_equal_all_channels": true,
            "ihdr_preserved": true,
            "safe_chunks_preserved": true,
            "chunk_count_before": parent_parsed.chunks.len(),
            "chunk_count_after": artifact_parsed.chunks.len()
        }));
    }
    // Every non-replaced bufferView keeps both its length and exact payload bytes.
    let mut unchanged_payloads_checked = 0usize;
    for view_idx in 0..parent_views.len() {
        if expected_replaced.contains_key(&view_idx) {
            continue;
        }
        let parent_view = &parent_views[view_idx];
        let artifact_view = &artifact_views[view_idx];
        if parent_view.len != artifact_view.len {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("non-replaced bufferView {view_idx} changed byteLength"),
                "Only replaced PNG bufferViews may change length.",
            ));
        }
        let parent_payload = png_payload_slice(&parent.bin, parent_view, "parent")?;
        let artifact_payload = png_payload_slice(&artifact.bin, artifact_view, "artifact")?;
        if parent_payload != artifact_payload {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("non-replaced bufferView {view_idx} payload bytes changed"),
                "All unchanged payload bytes and references must be preserved.",
            ));
        }
        if parent_refs.get(&view_idx) != artifact_refs.get(&view_idx) {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("bufferView {view_idx} references changed"),
                "BufferView reference indices must not change.",
            ));
        }
        unchanged_payloads_checked += 1;
    }
    if !(artifact_bytes.len() < parent_bytes.len()) {
        return Err(Error::new(
            "VERIFY_FAILED",
            "repacked GLB is not strictly smaller than parent",
            "Do not report non-beneficial PNG repacking as applied.",
        ));
    }
    let expected_params = expected
        .get("params")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            Error::new(
                "INVALID_EXPECTED",
                "expected.params is missing",
                "Pass the unmodified derive report.",
            )
        })?;
    if expected_params.get("kind").and_then(Value::as_str) != Some("repack_png") {
        return Err(Error::new(
            "INVALID_EXPECTED",
            "expected.params.kind is not repack_png",
            "Pass the unmodified derive report.",
        ));
    }
    let checks = json!({
        "raw_glb_valid": true,
        "only_allowed_buffer_layout_and_png_payload_changes": true,
        "buffer_view_references_unchanged": true,
        "unchanged_payloads_identical": true,
        "png_ihdr_preserved": true,
        "png_safe_ancillary_chunks_preserved": true,
        "png_decoded_pixels_equal_all_channels": true,
        "png_hidden_rgb_preserved": true,
        "png_strictly_smaller": true,
        "buffer_view_alignment_4": true,
        "views_valid_and_non_overlapping": true,
        "output_smaller": true,
        "expected_report_consistent": true
    });
    let measurements = json!({
        "parent_bytes": parent_bytes.len(),
        "artifact_bytes": artifact_bytes.len(),
        "byte_delta": artifact_bytes.len() as i64 - parent_bytes.len() as i64,
        "buffer_views_total": artifact_views.len(),
        "replaced_images": expected_replaced.len(),
        "replaced_png_bytes_before": png_before_total,
        "replaced_png_bytes_after": png_after_total,
        "unchanged_payloads_checked": unchanged_payloads_checked,
        "images": pixel_checks
    });
    Ok((checks, measurements))
}

fn verify_png(
    expected: &Value,
    parent_bytes: &[u8],
    artifact_bytes: &[u8],
) -> Result<(Value, Value)> {
    if expected.get("status").and_then(Value::as_str) != Some("applied") {
        return Err(Error::new(
            "NOT_APPLIED",
            "expected derive report is not an applied repack_png artifact",
            "Only applied copies can be verified; skipped operations keep the parent.",
        ));
    }
    if expected.get("kind").and_then(Value::as_str) != Some("repack_png") {
        return Err(Error::new(
            "INVALID_EXPECTED",
            "expected kind is not repack_png",
            "Pass the unmodified derive report for this artifact.",
        ));
    }
    let expected_parent_bytes = expected
        .get("parent")
        .and_then(|p| p.get("bytes"))
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            Error::new(
                "INVALID_EXPECTED",
                "expected parent bytes is missing",
                "Pass the unmodified derive report.",
            )
        })?;
    if expected_parent_bytes != parent_bytes.len() as u64 {
        return Err(Error::new(
            "INVALID_EXPECTED",
            "parent bytes do not match expected derive report",
            "Pass the actual direct parent and its unmodified derive report.",
        ));
    }
    let expected_artifact_bytes = expected
        .get("artifact")
        .and_then(|a| a.get("bytes"))
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            Error::new(
                "INVALID_EXPECTED",
                "expected artifact bytes is missing",
                "Pass the unmodified derive report.",
            )
        })?;
    if expected_artifact_bytes != artifact_bytes.len() as u64 {
        return Err(Error::new(
            "INVALID_EXPECTED",
            "artifact bytes do not match expected derive report",
            "Pass the actual staged artifact and its unmodified derive report.",
        ));
    }
    verify_png_internal(parent_bytes, artifact_bytes, expected)
}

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
            "INVALID_ARTIFACT",
            format!("{label} must be a nested 4x4 array"),
            "Re-derive the coordinate copy.",
        )
    })?;
    if rows.len() != 4 {
        return Err(Error::new(
            "INVALID_ARTIFACT",
            format!("{label} must have four rows"),
            "Re-derive the coordinate copy.",
        ));
    }
    let mut out = mat4_zero();
    for (row_idx, row) in rows.iter().enumerate() {
        let cols = row.as_array().ok_or_else(|| {
            Error::new(
                "INVALID_ARTIFACT",
                format!("{label} row must be an array"),
                "Re-derive the coordinate copy.",
            )
        })?;
        if cols.len() != 4 {
            return Err(Error::new(
                "INVALID_ARTIFACT",
                format!("{label} must have four columns"),
                "Re-derive the coordinate copy.",
            ));
        }
        for (col_idx, item) in cols.iter().enumerate() {
            let number = item.as_f64().ok_or_else(|| {
                Error::new(
                    "INVALID_ARTIFACT",
                    format!("{label} must contain finite numbers"),
                    "Re-derive the coordinate copy.",
                )
            })?;
            if !number.is_finite() {
                return Err(Error::new(
                    "INVALID_ARTIFACT",
                    format!("{label} contains a non-finite number"),
                    "Re-derive the coordinate copy.",
                ));
            }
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
        let number = item.as_f64().ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                format!("{label} must contain numbers"),
                "Pass a valid GLB 2.0 file.",
            )
        })?;
        if !number.is_finite() {
            return Err(Error::new(
                "INVALID_GLB",
                format!("{label} contains a non-finite number"),
                "Pass a valid GLB 2.0 file.",
            ));
        }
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

#[derive(Debug, Clone)]
struct TargetConfig {
    right_token: String,
    up_token: String,
    front_token: String,
    right_vec: [f64; 3],
    up_vec: [f64; 3],
    front_vec: [f64; 3],
    meters_per_unit: f64,
    unit: String,
}

fn parse_axis_token(token: &str, field: &str) -> Result<(String, [f64; 3], usize, i8)> {
    let bytes = token.as_bytes();
    let (sign, body) = match bytes {
        [b'+', rest @ ..] => (1i8, rest),
        [b'-', rest @ ..] => (-1i8, rest),
        [rest @ ..] => (1i8, rest),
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
    let mut vec = [0.0f64; 3];
    vec[axis_idx] = sign as f64;
    let normalized = format!("{}{}", if sign > 0 { "+" } else { "-" }, axis_char);
    Ok((normalized, vec, axis_idx, sign))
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

fn parse_target_config(raw: &Value) -> Result<TargetConfig> {
    let obj = raw
        .as_object()
        .ok_or_else(|| invalid_option("target must be an object", json!({ "field": "target" })))?;
    allowed_keys(
        obj,
        &["right", "up", "front", "unit", "meters_per_unit"],
        "target",
    )?;
    let right_raw = obj.get("right").and_then(Value::as_str).ok_or_else(|| {
        invalid_option(
            "target.right is required",
            json!({ "field": "target.right" }),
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
    let (right_token, right_vec, right_axis, _) = parse_axis_token(right_raw, "right")?;
    let (up_token, up_vec, up_axis, _) = parse_axis_token(up_raw, "up")?;
    let (front_token, front_vec, front_axis, _) = parse_axis_token(front_raw, "front")?;
    let axes = [right_axis, up_axis, front_axis];
    for axis in 0..3 {
        if !axes.contains(&axis) {
            return Err(invalid_option(
                "target right/up/front must form a signed Cartesian basis covering X, Y and Z exactly once",
                json!({ "field": "target", "axes": axes }),
            ));
        }
    }
    let b = [
        [right_vec[0], up_vec[0], front_vec[0]],
        [right_vec[1], up_vec[1], front_vec[1]],
        [right_vec[2], up_vec[2], front_vec[2]],
    ];
    let det = mat3_det(&b);
    if det < 0.0 {
        return Err(Error::new(
            "REFLECTION_UNSUPPORTED",
            "target right/up/front axes reflect the source handedness",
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
                .filter(|v| v.is_finite() && *v > 0.0)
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
                .filter(|v| v.is_finite() && *v > 0.0)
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
        right_token,
        up_token,
        front_token,
        right_vec,
        up_vec,
        front_vec,
        meters_per_unit,
        unit,
    })
}

fn target_basis_matrix(cfg: &TargetConfig) -> [[f64; 3]; 3] {
    [
        [cfg.right_vec[0], cfg.up_vec[0], cfg.front_vec[0]],
        [cfg.right_vec[1], cfg.up_vec[1], cfg.front_vec[1]],
        [cfg.right_vec[2], cfg.up_vec[2], cfg.front_vec[2]],
    ]
}

fn source_to_target_matrix(cfg: &TargetConfig) -> Result<(Mat4, Mat4, f64)> {
    let b = target_basis_matrix(cfg);
    let det = mat3_det(&b);
    if det < 0.0 {
        return Err(Error::new(
            "REFLECTION_UNSUPPORTED",
            "coordinate conversion basis has negative determinant",
            "Reflections are rejected in the first sample; no face flipping is allowed.",
        ));
    }
    let q = 1.0 / cfg.meters_per_unit;
    let linear = [
        [q * b[0][0], q * b[0][1], q * b[0][2]],
        [q * b[1][0], q * b[1][1], q * b[1][2]],
        [q * b[2][0], q * b[2][1], q * b[2][2]],
    ];
    let inverse_linear = [
        [
            cfg.meters_per_unit * b[0][0],
            cfg.meters_per_unit * b[1][0],
            cfg.meters_per_unit * b[2][0],
        ],
        [
            cfg.meters_per_unit * b[0][1],
            cfg.meters_per_unit * b[1][1],
            cfg.meters_per_unit * b[2][1],
        ],
        [
            cfg.meters_per_unit * b[0][2],
            cfg.meters_per_unit * b[1][2],
            cfg.meters_per_unit * b[2][2],
        ],
    ];
    let forward = mat4_from_linear_translation(linear, [0.0, 0.0, 0.0]);
    let inverse = mat4_from_linear_translation(inverse_linear, [0.0, 0.0, 0.0]);
    Ok((forward, inverse, q))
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
            "right": "+X",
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
            "right": cfg.right_token,
            "up": cfg.up_token,
            "front": cfg.front_token,
            "handedness": "right-handed",
            "meters_per_unit": cfg.meters_per_unit,
            "unit": cfg.unit,
            "matrix_storage": "row-major 4x4 nested arrays; column-vector p_target = source_to_target * p_source_meters",
            "node_transform_storage": "row-major 4x4 nested arrays; column-vector local/world transforms",
            "translation_and_pivot_units": cfg.unit
        },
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

#[derive(Debug, Clone)]
struct AccessorLayout {
    component_type: u32,
    count: usize,
    type_name: String,
    component_size: usize,
    stride: usize,
    start: usize,
}

fn layout_for_accessor(
    doc: &Value,
    views: &[BufferViewInfo],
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
    if obj.get("sparse").is_some_and(|v| !v.is_null()) {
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
        .and_then(|v| v.get("byteStride"))
        .and_then(Value::as_u64);
    let stride = match byte_stride {
        Some(value) => {
            let stride = value as usize;
            if stride == 0 || stride < element_size || stride % component_size != 0 {
                return Err(Error::new(
                    "INVALID_GLB",
                    format!("{label} bufferView byteStride {stride} is invalid for element size {element_size}"),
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
    views: &[BufferViewInfo],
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
            let end = base + 4;
            let raw: [u8; 4] = bin
                .get(base..end)
                .and_then(|s| s.try_into().ok())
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
    views: &[BufferViewInfo],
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
                    .and_then(|s| s.try_into().ok())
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
                    .and_then(|s| s.try_into().ok())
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
    let has_matrix = node_obj.get("matrix").is_some_and(|v| !v.is_null());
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
        if (m[3][0]).abs() > 1e-9
            || (m[3][1]).abs() > 1e-9
            || (m[3][2]).abs() > 1e-9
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
        let r = [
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
            [r[0][0] * scale[0], r[0][1] * scale[1], r[0][2] * scale[2]],
            [r[1][0] * scale[0], r[1][1] * scale[1], r[1][2] * scale[2]],
            [r[2][0] * scale[0], r[2][1] * scale[1], r[2][2] * scale[2]],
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
    let doc = &glb.doc;
    if !glb.has_bin {
        return Err(Error::new(
            "INVALID_GLB",
            "convert_basis parent GLB has no BIN chunk",
            "Use a self-contained GLB with embedded geometry accessors.",
        ));
    }
    if has_any_extensions(doc) {
        return Err(Error::new(
            "UNSUPPORTED_CONTENT",
            "convert_basis rejects GLB extensions/variants in the first sample",
            "Use a static extension-free GLB for coordinate copy.",
        ));
    }
    for (field, code, reason) in [
        ("animations", "DYNAMIC_CONTENT", "animation"),
        ("skins", "DYNAMIC_CONTENT", "skin"),
        ("cameras", "UNSUPPORTED_CONTENT", "camera"),
    ] {
        if let Some(Value::Array(items)) = doc.get(field) {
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
    let (views, _) = parse_buffer_views(doc, &glb.bin)?;
    let material_values = object_array(doc, "materials")?;
    let mut materials = Vec::with_capacity(material_values.len());
    for (idx, material) in material_values.iter().enumerate() {
        let obj = material.as_object().ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                "material must be an object",
                "Pass a valid GLB 2.0 file.",
            )
        })?;
        let name = obj.get("name").and_then(Value::as_str).map(str::to_string);
        materials.push(MaterialInfo { index: idx, name });
    }
    let mesh_values = object_array(doc, "meshes")?;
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
        if mesh_obj.get("weights").is_some_and(|v| !v.is_null()) {
            return Err(Error::new(
                "DYNAMIC_CONTENT",
                format!("mesh {mesh_idx} has morph weights"),
                "First-sample coordinate copy rejects morph/dynamic content.",
            ));
        }
        let name = mesh_obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string);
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
            if prim_obj.get("targets").is_some_and(|v| !v.is_null()) {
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
                doc,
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
                    doc,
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
                    let v = [flat[i * 3], flat[i * 3 + 1], flat[i * 3 + 2]];
                    if (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt() < 1e-12 {
                        return Err(Error::new(
                            "INVALID_GLB",
                            format!("{label} NORMAL contains a zero vector"),
                            "Pass valid unit normals.",
                        ));
                    }
                    out.push(v);
                }
                Some(out)
            } else {
                None
            };
            let tangents = if let Some(idx) = attrs.get("TANGENT").and_then(Value::as_u64) {
                let flat = read_accessor_f64(
                    doc,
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
                    doc,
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
                let values =
                    read_accessor_indices(doc, &glb.bin, &views, idx, &format!("{label} indices"))?;
                (values, true)
            } else {
                if vertex_count % 3 != 0 {
                    return Err(Error::new(
                        "UNSUPPORTED_CONTENT",
                        format!(
                            "{label} non-indexed vertex count {vertex_count} is not divisible by 3"
                        ),
                        "First-sample coordinate copy requires triangles.",
                    ));
                }
                let values: Vec<u32> = (0..vertex_count as u32).collect();
                (values, false)
            };
            if indices.is_empty() || indices.len() % 3 != 0 {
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
            name,
            primitives,
        });
    }
    let node_values = object_array(doc, "nodes")?;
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
        if obj.get("skin").is_some_and(|v| !v.is_null()) {
            return Err(Error::new(
                "DYNAMIC_CONTENT",
                format!("node {node_idx} has a skin"),
                "First-sample coordinate copy rejects skinned/dynamic content.",
            ));
        }
        if obj.get("weights").is_some_and(|v| !v.is_null()) {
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
        let extras = obj.get("extras").filter(|v| !v.is_null()).cloned();
        let bk_id = extras.as_ref().and_then(|e| e.get("bk_id")).cloned();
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
    let scenes = object_array(doc, "scenes")?;
    if scenes.len() > 1 {
        return Err(Error::new(
            "UNSUPPORTED_CONTENT",
            "convert_basis supports one active scene in the first sample",
            "Use a GLB with a single static scene.",
        ));
    }
    let roots: Vec<usize> = if scenes.len() == 1 {
        if let Some(scene_idx) = doc.get("scene").and_then(Value::as_u64) {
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
    if !visited.iter().all(|v| *v) {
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
    if !seen.iter().all(|v| *v) {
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
        .map(|&p| mat4_apply_point(forward, p))
        .collect()
}

fn rotate_normals(b: &[[f64; 3]; 3], normals: &[[f64; 3]]) -> Vec<[f64; 3]> {
    normals
        .iter()
        .map(|&n| {
            [
                b[0][0] * n[0] + b[0][1] * n[1] + b[0][2] * n[2],
                b[1][0] * n[0] + b[1][1] * n[1] + b[1][2] * n[2],
                b[2][0] * n[0] + b[2][1] * n[1] + b[2][2] * n[2],
            ]
        })
        .collect()
}

fn rotate_tangents(b: &[[f64; 3]; 3], tangents: &[[f64; 4]]) -> Vec<[f64; 4]> {
    tangents
        .iter()
        .map(|&t| {
            [
                b[0][0] * t[0] + b[0][1] * t[1] + b[0][2] * t[2],
                b[1][0] * t[0] + b[1][1] * t[1] + b[1][2] * t[2],
                b[2][0] * t[0] + b[2][1] * t[1] + b[2][2] * t[2],
                t[3],
            ]
        })
        .collect()
}

fn target_geometry_from_source(
    source: &SourceModel,
    cfg: &TargetConfig,
    forward: &Mat4,
) -> Result<(Vec<Mat4>, Vec<Mat4>, Vec<MeshModel>, Vec<usize>)> {
    let b = target_basis_matrix(cfg);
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
        for prim in &mesh.primitives {
            let positions = transform_positions(forward, &prim.positions);
            let normals = prim.normals.as_ref().map(|n| rotate_normals(&b, n));
            let tangents = prim.tangents.as_ref().map(|t| rotate_tangents(&b, t));
            primitives.push(PrimitiveModel {
                positions,
                normals,
                tangents,
                uvs: prim.uvs.clone(),
                indices: prim.indices.clone(),
                indexed_source: prim.indexed_source,
                material: prim.material.clone(),
            });
        }
        meshes_target.push(MeshModel {
            index: mesh.index,
            name: mesh.name.clone(),
            primitives,
        });
    }
    let instances: Vec<usize> = source.nodes.iter().filter_map(|node| node.mesh).collect();
    Ok((locals_target, worlds, meshes_target, instances))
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
    let mut referenced_materials: std::collections::BTreeMap<usize, Vec<Value>> =
        std::collections::BTreeMap::new();
    for mesh in meshes_target {
        let mut prim_jsons = Vec::with_capacity(mesh.primitives.len());
        for (prim_idx, prim) in mesh.primitives.iter().enumerate() {
            let mut attrs = Map::new();
            attrs.insert(
                "POSITION".into(),
                Value::Array(prim.positions.iter().map(|&p| vec3_json(p)).collect()),
            );
            if let Some(normals) = &prim.normals {
                attrs.insert(
                    "NORMAL".into(),
                    Value::Array(normals.iter().map(|&n| vec3_json(n)).collect()),
                );
            }
            if let Some(tangents) = &prim.tangents {
                attrs.insert(
                    "TANGENT".into(),
                    Value::Array(tangents.iter().map(|&t| vec4_json(t)).collect()),
                );
            }
            if let Some(uvs) = &prim.uvs {
                attrs.insert(
                    "TEXCOORD_0".into(),
                    Value::Array(
                        uvs.iter()
                            .map(|&uv| json!([clean_zero(uv[0]), clean_zero(uv[1])]))
                            .collect(),
                    ),
                );
            }
            let material_binding = match &prim.material {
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
                "indices": prim.indices,
                "indexed_source": prim.indexed_source,
                "vertex_count": prim.positions.len(),
                "triangle_count": prim.indices.len() / 3,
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
    let material_refs: Vec<Value> = referenced_materials
        .into_iter()
        .map(|(idx, refs)| {
            let name = source.materials.get(idx).and_then(|m| m.name.clone());
            json!({
                "material_index": idx,
                "material_name": name,
                "referenced_by_primitives": refs,
                "source_record_dependency": format!("parent GLB materials[{idx}] (textures/images not embedded)")
            })
        })
        .collect();
    let material_references = json!({
        "self_contained": false,
        "embedded_materials": false,
        "embedded_textures": false,
        "embedded_images": false,
        "dependency": "Parent GLB material definitions, textures and images are referenced by material_index/name and are not embedded in this geometry-only copy.",
        "materials": material_refs
    });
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

fn build_coordinate_mapping(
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
            "right": cfg.right_token,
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

fn derive_basis(
    raw: &Map<String, Value>,
    parent_spec: &IdentitySpec,
    parent_path: &Path,
    parent_bytes: &[u8],
    out_str: &str,
    _out_path: &Path,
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
    let normalized_target = json!({
        "right": cfg.right_token,
        "up": cfg.up_token,
        "front": cfg.front_token,
        "unit": cfg.unit,
        "meters_per_unit": cfg.meters_per_unit
    });
    let identity = cfg.right_token == "+X"
        && cfg.up_token == "+Y"
        && cfg.front_token == "+Z"
        && (cfg.meters_per_unit - 1.0).abs() <= 1e-15;
    if identity {
        let report = json!({
            "schema": DERIVE_SCHEMA,
            "ok": true,
            "action": "derive",
            "kind": "convert_basis",
            "status": "skipped",
            "reason": "identity_coordinate_conversion",
            "parent": parent_json(parent_spec, parent_path, parent_bytes.len()),
            "artifact": Value::Null,
            "params": {
                "kind": "convert_basis",
                "target": normalized_target
            },
            "tool_versions": tool_versions(),
            "coordinate_manifest": manifest,
            "mapping": {
                "nodes": [],
                "instances": [],
                "meshes": []
            },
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
    let (locals_target, worlds_target, meshes_target, instances) =
        target_geometry_from_source(&source, &cfg, &forward)?;
    let source_locals: Vec<Mat4> = source.nodes.iter().map(|node| node.local_source).collect();
    let source_worlds = node_target_worlds(&source.nodes, &source.roots, &source_locals)?;
    let source_bounds_value = bounds_json(compute_world_bounds(
        &source.nodes,
        &source.meshes,
        &source_worlds,
    ));
    let target_bounds_value = bounds_json(compute_world_bounds(
        &source.nodes,
        &meshes_target,
        &worlds_target,
    ));
    let artifact = build_mesh_artifact(
        &source,
        &meshes_target,
        &cfg,
        &locals_target,
        &worlds_target,
        &source_bounds_value,
        &target_bounds_value,
    )?;
    let candidate = serde_json::to_vec(&artifact).map_err(|err| {
        Error::new(
            "ENCODE_FAILED",
            format!("cannot serialize coordinate copy artifact: {err}"),
            "Report this as an asset-copy defect.",
        )
    })?;
    let mapping = build_coordinate_mapping(&source, &cfg, &locals_target, &worlds_target);
    let total_triangles: usize = source
        .meshes
        .iter()
        .flat_map(|mesh| mesh.primitives.iter())
        .map(|prim| prim.indices.len() / 3)
        .sum();
    let total_vertices: usize = source
        .meshes
        .iter()
        .flat_map(|mesh| mesh.primitives.iter())
        .map(|prim| prim.positions.len())
        .sum();
    let mut report = json!({
        "schema": DERIVE_SCHEMA,
        "ok": true,
        "action": "derive",
        "kind": "convert_basis",
        "status": "applied",
        "reason": Value::Null,
        "parent": parent_json(parent_spec, parent_path, parent_bytes.len()),
        "artifact": {
            "path": out_str,
            "bytes": candidate.len()
        },
        "params": {
            "kind": "convert_basis",
            "target": normalized_target
        },
        "tool_versions": tool_versions(),
        "coordinate_manifest": manifest,
        "mapping": mapping,
        "measurements": {
            "parent_bytes": parent_bytes.len(),
            "artifact_bytes": candidate.len(),
            "byte_delta": candidate.len() as i64 - parent_bytes.len() as i64,
            "node_count": source.nodes.len(),
            "mesh_count": source.meshes.len(),
            "primitive_count": source.meshes.iter().map(|m| m.primitives.len()).sum::<usize>(),
            "vertex_count": total_vertices,
            "triangle_count": total_triangles,
            "instance_count": instances.len(),
            "scale_factor_source_units_to_target_units": q
        },
        "checks": {
            "glb_input_supported": true,
            "target_values_match_forward": true,
            "inverse_error_within_tolerance": true,
            "handedness_proper_no_reflection": true,
            "oriented_faces_preserved": true,
            "hierarchy_local_transforms_pivots_preserved": true,
            "instances_preserved": true,
            "normals_tangents_uv_material_bindings_preserved": true,
            "material_dependencies_explicit": true,
            "self_contained": false,
            "standard_glb_and_stl_not_replaced": true,
            "applied": true
        },
        "losses": {
            "geometry_lossless_under_coordinate_conversion": true,
            "materials_embedded": false,
            "textures_embedded": false,
            "images_embedded": false,
            "notes": "Only static geometry, hierarchy, local transforms, pivots, normals, tangents, UVs and material bindings are copied into a versioned JSON mesh/coordinate artifact. Material definitions and texture/image payloads remain dependencies on the direct parent GLB; source GLB/STL outputs are not replaced. No Blender scene scale_length is reapplied; target conversion is applied exactly once."
        }
    });
    let (checks, verify_measurements) = verify_basis_internal(parent_bytes, &candidate, &report)?;
    if let Some(obj) = report.as_object_mut() {
        if let Some(measurements) = obj.get_mut("measurements").and_then(Value::as_object_mut) {
            if let Some(verify_map) = verify_measurements.as_object() {
                for (key, value) in verify_map {
                    measurements
                        .entry(key.clone())
                        .or_insert_with(|| value.clone());
                }
            }
        }
        obj.insert(
            "verification".into(),
            json!({
                "checks": checks,
                "measurements": verify_measurements
            }),
        );
    }
    Ok((report, Some(candidate)))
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
            let n = part.as_f64().ok_or_else(|| {
                Error::new(
                    "VERIFY_FAILED",
                    format!("artifact {label}[{idx}] contains a non-number"),
                    "Re-derive the coordinate copy.",
                )
            })?;
            if !n.is_finite() {
                return Err(Error::new(
                    "VERIFY_FAILED",
                    format!("artifact {label}[{idx}] contains a non-finite number"),
                    "Re-derive the coordinate copy.",
                ));
            }
            nums.push(n);
        }
        out.push(nums);
    }
    Ok(out)
}

fn approx_close(a: f64, b: f64, abs_tol: f64, rel_tol: f64) -> bool {
    let diff = (a - b).abs();
    diff <= abs_tol + rel_tol * a.abs().max(b.abs())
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
    let mut max_err = 0.0f64;
    for row in 0..4 {
        for col in 0..4 {
            max_err = max_err.max((a[row][col] - b[row][col]).abs());
        }
    }
    max_err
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

fn target_config_from_manifest(manifest: &Value) -> Result<TargetConfig> {
    let target = manifest
        .get("target")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            Error::new(
                "VERIFY_FAILED",
                "artifact manifest.target is missing",
                "Re-derive the coordinate copy.",
            )
        })?;
    let subset = json!({
        "right": target.get("right").cloned().unwrap_or(Value::Null),
        "up": target.get("up").cloned().unwrap_or(Value::Null),
        "front": target.get("front").cloned().unwrap_or(Value::Null),
        "unit": target.get("unit").cloned().unwrap_or(Value::Null),
        "meters_per_unit": target.get("meters_per_unit").cloned().unwrap_or(Value::Null)
    });
    let cfg = parse_target_config(&subset).map_err(|err| {
        Error::new(
            "VERIFY_FAILED",
            format!("artifact target metadata is invalid: {}", err.message()),
            "Re-derive the coordinate copy; metadata and axes must be internally consistent.",
        )
    })?;
    if target.get("handedness").and_then(Value::as_str) != Some("right-handed") {
        return Err(Error::new(
            "VERIFY_FAILED",
            "artifact target handedness must be right-handed",
            "Re-derive the coordinate copy without reflections.",
        ));
    }
    Ok(cfg)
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
        let n = item.as_f64().filter(|v| v.is_finite()).ok_or_else(|| {
            Error::new(
                "VERIFY_FAILED",
                format!("artifact {label} must contain finite numbers"),
                "Re-derive the coordinate copy.",
            )
        })?;
        out[idx] = n;
    }
    Ok(out)
}

fn vec3_close(a: [f64; 3], b: [f64; 3], abs_tol: f64, rel_tol: f64) -> bool {
    (0..3).all(|c| approx_close(a[c], b[c], abs_tol, rel_tol))
}

fn compute_world_bounds(
    nodes: &[NodeModel],
    meshes: &[MeshModel],
    worlds: &[Mat4],
) -> Option<([f64; 3], [f64; 3])> {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    let mut any = false;
    for node in nodes {
        let Some(mesh_idx) = node.mesh else { continue };
        let Some(mesh) = meshes.get(mesh_idx) else {
            continue;
        };
        for prim in &mesh.primitives {
            for &p in &prim.positions {
                let w = mat4_apply_point(&worlds[node.index], p);
                for c in 0..3 {
                    min[c] = min[c].min(w[c]);
                    max[c] = max[c].max(w[c]);
                    any = true;
                }
            }
        }
    }
    if any {
        Some((min, max))
    } else {
        None
    }
}

fn bounds_json(bounds: Option<([f64; 3], [f64; 3])>) -> Value {
    match bounds {
        Some((min, max)) => json!({ "min": vec3_json(min), "max": vec3_json(max) }),
        None => Value::Null,
    }
}

fn parse_bounds(value: &Value, label: &str) -> Result<Option<([f64; 3], [f64; 3])>> {
    if value.is_null() {
        return Ok(None);
    }
    let obj = value.as_object().ok_or_else(|| {
        Error::new(
            "INVALID_ARTIFACT",
            format!("{label} must be an object or null"),
            "Re-derive the coordinate copy.",
        )
    })?;
    let min = parse_artifact_vec3(obj.get("min"), &format!("{label}.min"))?;
    let max = parse_artifact_vec3(obj.get("max"), &format!("{label}.max"))?;
    Ok(Some((min, max)))
}

fn transform_bounds_forward(
    forward: &Mat4,
    bounds: Option<([f64; 3], [f64; 3])>,
) -> Option<([f64; 3], [f64; 3])> {
    let (source_min, source_max) = bounds?;
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for mask in 0..8u32 {
        let corner = [
            if mask & 1 != 0 {
                source_max[0]
            } else {
                source_min[0]
            },
            if mask & 2 != 0 {
                source_max[1]
            } else {
                source_min[1]
            },
            if mask & 4 != 0 {
                source_max[2]
            } else {
                source_min[2]
            },
        ];
        let p = mat4_apply_point(forward, corner);
        for c in 0..3 {
            min[c] = min[c].min(p[c]);
            max[c] = max[c].max(p[c]);
        }
    }
    Some((min, max))
}

fn verify_basis_internal(
    parent_bytes: &[u8],
    artifact_bytes: &[u8],
    expected: &Value,
) -> Result<(Value, Value)> {
    if expected.get("status").and_then(Value::as_str) != Some("applied") {
        return Err(Error::new(
            "NOT_APPLIED",
            "expected derive report is not an applied convert_basis artifact",
            "Only applied coordinate copies can be verified.",
        ));
    }
    if expected.get("kind").and_then(Value::as_str) != Some("convert_basis") {
        return Err(Error::new(
            "INVALID_EXPECTED",
            "expected kind is not convert_basis",
            "Pass the unmodified derive report for this artifact.",
        ));
    }
    let expected_parent_bytes = expected
        .get("parent")
        .and_then(|p| p.get("bytes"))
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            Error::new(
                "INVALID_EXPECTED",
                "expected parent bytes is missing",
                "Pass the unmodified derive report.",
            )
        })?;
    if expected_parent_bytes != parent_bytes.len() as u64 {
        return Err(Error::new(
            "INVALID_EXPECTED",
            "parent bytes do not match expected derive report",
            "Pass the actual direct parent and its unmodified derive report.",
        ));
    }
    let expected_artifact_bytes = expected
        .get("artifact")
        .and_then(|a| a.get("bytes"))
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            Error::new(
                "INVALID_EXPECTED",
                "expected artifact bytes is missing",
                "Pass the unmodified derive report.",
            )
        })?;
    if expected_artifact_bytes != artifact_bytes.len() as u64 {
        return Err(Error::new(
            "INVALID_EXPECTED",
            "artifact bytes do not match expected derive report",
            "Pass the actual staged artifact and its unmodified derive report.",
        ));
    }
    let source = parse_source_model(parent_bytes).map_err(|err| {
        Error::new(
            "VERIFY_FAILED",
            format!(
                "parent GLB cannot be independently parsed: {}",
                err.message()
            ),
            "Verify against a valid final GLB parent.",
        )
    })?;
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
    let manifest = artifact_obj.get("coordinate_manifest").ok_or_else(|| {
        Error::new(
            "VERIFY_FAILED",
            "coordinate manifest is missing",
            "Re-derive the coordinate copy.",
        )
    })?;
    if manifest.get("schema").and_then(Value::as_str) != Some(COORDINATE_MANIFEST_SCHEMA) {
        return Err(Error::new(
            "VERIFY_FAILED",
            "coordinate manifest schema is invalid",
            "Re-derive the coordinate copy.",
        ));
    }
    let source_meta = manifest
        .get("source")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            Error::new(
                "VERIFY_FAILED",
                "manifest.source is missing",
                "Re-derive the coordinate copy.",
            )
        })?;
    if source_meta.get("right").and_then(Value::as_str) != Some("+X")
        || source_meta.get("up").and_then(Value::as_str) != Some("+Y")
        || source_meta.get("front").and_then(Value::as_str) != Some("+Z")
        || source_meta.get("handedness").and_then(Value::as_str) != Some("right-handed")
        || source_meta.get("meters_per_unit").and_then(Value::as_f64) != Some(1.0)
    {
        return Err(Error::new(
            "VERIFY_FAILED",
            "manifest.source must declare standard GLB Y-up meters right-handed (+X right, +Y up, +Z front, 1.0 m/unit)",
            "Re-derive the coordinate copy; do not silently reapply scene scale.",
        ));
    }
    let cfg = target_config_from_manifest(manifest)?;
    let target_meta = manifest.get("target").and_then(Value::as_object).unwrap();
    let normalized_target = json!({
        "right": cfg.right_token,
        "up": cfg.up_token,
        "front": cfg.front_token,
        "unit": cfg.unit,
        "meters_per_unit": cfg.meters_per_unit
    });
    if target_meta.get("right").and_then(Value::as_str) != Some(cfg.right_token.as_str())
        || target_meta.get("up").and_then(Value::as_str) != Some(cfg.up_token.as_str())
        || target_meta.get("front").and_then(Value::as_str) != Some(cfg.front_token.as_str())
        || target_meta.get("unit").and_then(Value::as_str) != Some(cfg.unit.as_str())
        || target_meta.get("meters_per_unit").and_then(Value::as_f64) != Some(cfg.meters_per_unit)
    {
        return Err(Error::new(
            "VERIFY_FAILED",
            "manifest.target metadata is inconsistent with its parsed axes/unit",
            "Re-derive the coordinate copy.",
        ));
    }
    let (forward, inverse, q) = source_to_target_matrix(&cfg).map_err(|err| {
        Error::new(
            "VERIFY_FAILED",
            format!("target basis is invalid: {}", err.message()),
            "Re-derive the coordinate copy.",
        )
    })?;
    let declared_forward = parse_mat4_row_major(
        manifest.get("source_to_target").ok_or_else(|| {
            Error::new(
                "VERIFY_FAILED",
                "manifest.source_to_target is missing",
                "Re-derive the coordinate copy.",
            )
        })?,
        "manifest.source_to_target",
    )?;
    let declared_inverse = parse_mat4_row_major(
        manifest.get("target_to_source").ok_or_else(|| {
            Error::new(
                "VERIFY_FAILED",
                "manifest.target_to_source is missing",
                "Re-derive the coordinate copy.",
            )
        })?,
        "manifest.target_to_source",
    )?;
    if !compare_mat4_close(&declared_forward, &forward, 1e-9, 1e-9)
        || !compare_mat4_close(&declared_inverse, &inverse, 1e-12, 1e-9)
    {
        return Err(Error::new(
            "VERIFY_FAILED",
            "manifest source_to_target/target_to_source matrices disagree with declared axes and unit scale",
            "Re-derive the coordinate copy; swapped axes or tampered matrix metadata must fail.",
        ));
    }
    let declared_q = manifest
        .get("scale_factor_source_units_to_target_units")
        .and_then(Value::as_f64)
        .ok_or_else(|| {
            Error::new(
                "VERIFY_FAILED",
                "manifest scale factor is missing",
                "Re-derive the coordinate copy.",
            )
        })?;
    if !approx_close(declared_q, q, 1e-12, 1e-12) {
        return Err(Error::new(
            "VERIFY_FAILED",
            "manifest scale factor disagrees with meters_per_unit",
            "Re-derive the coordinate copy.",
        ));
    }
    let scene_policy = manifest
        .get("source_scene_scale_length_application")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !scene_policy.contains("not reapplied") || !scene_policy.contains("0 times") {
        return Err(Error::new(
            "VERIFY_FAILED",
            "manifest must state that source scene scale_length is not reapplied",
            "Re-derive the coordinate copy; cm source scenes must scale exactly once via target conversion.",
        ));
    }
    let target_scale_policy = manifest
        .get("target_unit_scale_application")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !target_scale_policy.contains("exactly once") {
        return Err(Error::new(
            "VERIFY_FAILED",
            "manifest must state target unit conversion is applied exactly once",
            "Re-derive the coordinate copy.",
        ));
    }
    let expected_target = expected
        .get("params")
        .and_then(|p| p.get("target"))
        .ok_or_else(|| {
            Error::new(
                "INVALID_EXPECTED",
                "expected.params.target is missing",
                "Pass the unmodified derive report.",
            )
        })?;
    if expected_target != &normalized_target {
        return Err(Error::new(
            "INVALID_EXPECTED",
            "expected target declaration does not match artifact manifest",
            "Pass the unmodified derive report.",
        ));
    }
    if expected.get("coordinate_manifest") != Some(manifest) {
        return Err(Error::new(
            "INVALID_EXPECTED",
            "expected coordinate_manifest does not match artifact manifest",
            "Pass the unmodified derive report; tampered metadata must fail.",
        ));
    }
    let roots = source.roots.clone();
    let expected_locals: Vec<Mat4> = source
        .nodes
        .iter()
        .map(|node| transform_target_local(&node.local_source, &forward, &inverse))
        .collect();
    let source_locals: Vec<Mat4> = source.nodes.iter().map(|n| n.local_source).collect();
    let source_worlds = node_target_worlds(&source.nodes, &roots, &source_locals)?;
    let expected_worlds = node_target_worlds(&source.nodes, &roots, &expected_locals)?;
    let source_bounds = compute_world_bounds(&source.nodes, &source.meshes, &source_worlds);
    let expected_target_bounds = transform_bounds_forward(&forward, source_bounds);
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
    match (source_bounds, declared_source_bounds) {
        (None, None) => {}
        (Some((smin, smax)), Some((dmin, dmax)))
            if vec3_close(smin, dmin, 1e-5, 1e-8) && vec3_close(smax, dmax, 1e-5, 1e-8) => {}
        _ => {
            return Err(Error::new(
                "VERIFY_FAILED",
                "artifact source world bounds disagree with source geometry",
                "Re-derive the coordinate copy.",
            ));
        }
    }
    match (expected_target_bounds, declared_target_bounds) {
        (None, None) => {}
        (Some((smin, smax)), Some((dmin, dmax)))
            if vec3_close(smin, dmin, 1e-4, 1e-8) && vec3_close(smax, dmax, 1e-4, 1e-8) => {}
        _ => {
            return Err(Error::new(
                "VERIFY_FAILED",
                "artifact target world bounds disagree with transformed source bounds",
                "Re-derive the coordinate copy.",
            ));
        }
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
    let roots_json = json!(roots);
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
                format!("artifact node {idx} local_matrix_target disagrees with forward/inverse coordinate conversion"),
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
                format!("artifact node {idx} target pivots differ from expected conversion"),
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
    let artifact_instances: Vec<(usize, usize)> = source
        .nodes
        .iter()
        .filter_map(|node| node.mesh.map(|mesh| (node.index, mesh)))
        .collect();
    let expected_instance_json: Vec<Value> = artifact_instances
        .iter()
        .map(|&(node_index, mesh)| json!({ "node_index": node_index, "mesh": mesh }))
        .collect();
    if let Some(mapping) = expected.get("mapping").and_then(|m| m.get("instances")) {
        if mapping != &Value::Array(expected_instance_json.clone()) {
            return Err(Error::new(
                "INVALID_EXPECTED",
                "expected mapping.instances does not match source node/mesh instances",
                "Pass the unmodified derive report.",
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
    let b = target_basis_matrix(&cfg);
    let b_transpose = [
        [b[0][0], b[1][0], b[2][0]],
        [b[0][1], b[1][1], b[2][1]],
        [b[0][2], b[1][2], b[2][2]],
    ];
    let q_sq = q * q;
    let mut max_forward_pos_error = 0.0f64;
    let mut max_inverse_pos_error = 0.0f64;
    let mut max_forward_normal_error = 0.0f64;
    let mut max_inverse_normal_error = 0.0f64;
    let mut max_tangent_error = 0.0f64;
    let mut max_uv_error = 0.0f64;
    let mut max_face_cross_error = 0.0f64;
    let mut oriented_triangles_checked = 0usize;
    let mut total_vertices = 0usize;
    let mut total_triangles = 0usize;
    let mut total_bindings = 0usize;
    let mut referenced_material_expectations: std::collections::BTreeMap<
        usize,
        (Option<String>, Vec<Value>),
    > = std::collections::BTreeMap::new();
    for (mesh_idx, mesh_json) in artifact_meshes.iter().enumerate() {
        let mesh_obj = mesh_json.as_object().ok_or_else(|| {
            Error::new(
                "VERIFY_FAILED",
                "artifact mesh must be an object",
                "Re-derive the coordinate copy.",
            )
        })?;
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
                referenced_material_expectations
                    .entry(material.index)
                    .or_insert_with(|| (material.name.clone(), Vec::new()))
                    .1
                    .push(json!({ "mesh": mesh_idx, "primitive": prim_idx }));
                let dep = binding
                    .get("dependency")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if dep.is_empty() || !dep.contains(&dep_expected) {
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
                let idx = item.as_u64().ok_or_else(|| {
                    Error::new(
                        "VERIFY_FAILED",
                        format!("{label} index must be an integer"),
                        "Re-derive the coordinate copy.",
                    )
                })? as u32;
                artifact_indices.push(idx);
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
            for (v_idx, art_pos) in artifact_positions.iter().enumerate() {
                let p_art = [art_pos[0], art_pos[1], art_pos[2]];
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
                        "Target coordinates must match the declared anchors/axes/scale.",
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
                let expected_normals = rotate_normals(&b, source_normals);
                let inverse_normals = rotate_normals(&b_transpose, &expected_normals);
                for (n_idx, n_art) in art.iter().enumerate() {
                    let n_art = [n_art[0], n_art[1], n_art[2]];
                    let n_exp = expected_normals[n_idx];
                    let n_inv_src = inverse_normals[n_idx];
                    for c in 0..3 {
                        max_forward_normal_error =
                            max_forward_normal_error.max((n_art[c] - n_exp[c]).abs());
                        max_inverse_normal_error = max_inverse_normal_error
                            .max((n_inv_src[c] - source_normals[n_idx][c]).abs());
                    }
                    if !vec3_close(n_art, expected_normals[n_idx], 1e-5, 1e-8)
                        || !vec3_close(n_inv_src, source_normals[n_idx], 1e-5, 1e-8)
                    {
                        return Err(Error::new(
                            "VERIFY_FAILED",
                            format!("{label} normal {n_idx} disagrees with target rotation"),
                            "Preserve oriented normals under the proper target rotation.",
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
                let expected_tangents = rotate_tangents(&b, source_tangents);
                let inverse_tangents = rotate_tangents(&b_transpose, &expected_tangents);
                for (t_idx, t_art) in art.iter().enumerate() {
                    let t_art = [t_art[0], t_art[1], t_art[2], t_art[3]];
                    let t_exp = expected_tangents[t_idx];
                    let t_inv = inverse_tangents[t_idx];
                    for c in 0..4 {
                        max_tangent_error = max_tangent_error
                            .max((t_art[c] - t_exp[c]).abs())
                            .max((t_inv[c] - source_tangents[t_idx][c]).abs());
                    }
                    if !approx_close(t_art[0], t_exp[0], 1e-5, 1e-8)
                        || !approx_close(t_art[1], t_exp[1], 1e-5, 1e-8)
                        || !approx_close(t_art[2], t_exp[2], 1e-5, 1e-8)
                        || !approx_close(t_art[3], t_exp[3], 1e-6, 1e-9)
                    {
                        return Err(Error::new(
                            "VERIFY_FAILED",
                            format!("{label} tangent {t_idx} disagrees with target rotation"),
                            "Preserve tangent xyz and handedness w.",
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
                for (u_idx, u_art) in art.iter().enumerate() {
                    let uv_art = [u_art[0], u_art[1]];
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
            for tri in artifact_indices.chunks_exact(3) {
                let (ia, ib, ic) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
                let source_a = prim.positions[ia];
                let source_b = prim.positions[ib];
                let source_c = prim.positions[ic];
                let cross_source =
                    vec_cross(vec_sub(source_b, source_a), vec_sub(source_c, source_a));
                let expected_cross = {
                    let rot = rotate_normals(&b, &[cross_source])[0];
                    [rot[0] * q_sq, rot[1] * q_sq, rot[2] * q_sq]
                };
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
            total_vertices += prim.positions.len();
            total_triangles += prim.indices.len() / 3;
        }
    }
    let material_refs = artifact_obj
        .get("material_references")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            Error::new(
                "VERIFY_FAILED",
                "artifact material_references missing",
                "Re-derive the coordinate copy.",
            )
        })?;
    if material_refs.get("self_contained").and_then(Value::as_bool) != Some(false)
        || material_refs
            .get("embedded_materials")
            .and_then(Value::as_bool)
            != Some(false)
        || material_refs
            .get("embedded_textures")
            .and_then(Value::as_bool)
            != Some(false)
        || material_refs
            .get("embedded_images")
            .and_then(Value::as_bool)
            != Some(false)
        || material_refs
            .get("dependency")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty()
    {
        return Err(Error::new(
            "VERIFY_FAILED",
            "artifact material dependency declaration is missing or claims self-containment",
            "Geometry-only copies must declare material/texture/image references as external dependencies.",
        ));
    }
    let material_list = material_refs
        .get("materials")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            Error::new(
                "VERIFY_FAILED",
                "artifact material_references.materials missing",
                "Re-derive the coordinate copy.",
            )
        })?;
    if material_list.len() != referenced_material_expectations.len() {
        return Err(Error::new(
            "VERIFY_FAILED",
            "artifact material_references list does not match referenced materials",
            "Re-derive the coordinate copy.",
        ));
    }
    for (idx, (name, refs)) in &referenced_material_expectations {
        let matches: Vec<&Value> = material_list
            .iter()
            .filter(|m| m.get("material_index").and_then(Value::as_u64) == Some(*idx as u64))
            .collect();
        if matches.len() != 1 {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("artifact material_references missing/duplicate material {idx}"),
                "Re-derive the coordinate copy.",
            ));
        }
        let entry = matches[0];
        let expected_name = json!(name);
        let expected_refs = Value::Array(refs.clone());
        if entry.get("material_name") != Some(&expected_name)
            || entry.get("referenced_by_primitives") != Some(&expected_refs)
        {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("artifact material reference {idx} changed"),
                "Preserve material dependencies and per-primitive binding mapping.",
            ));
        }
    }
    let checks = json!({
        "raw_glb_and_artifact_valid": true,
        "coordinate_manifest_internally_consistent": true,
        "source_axes_declared": true,
        "target_axes_declared": true,
        "handedness_proper_no_reflection": true,
        "target_values_match_forward": true,
        "inverse_recomputed_within_tolerance": true,
        "oriented_faces_preserved": true,
        "hierarchy_preserved": true,
        "local_transforms_converted": true,
        "pivots_preserved": true,
        "instances_preserved": true,
        "normals_tangents_uv_preserved": true,
        "material_bindings_preserved": true,
        "material_dependencies_explicit": true,
        "bounds_match_geometry": true,
        "self_contained": false,
        "expected_report_consistent": true
    });
    let measurements = json!({
        "parent_bytes": parent_bytes.len(),
        "artifact_bytes": artifact_bytes.len(),
        "byte_delta": artifact_bytes.len() as i64 - parent_bytes.len() as i64,
        "node_count": source.nodes.len(),
        "mesh_count": source.meshes.len(),
        "primitive_count": source.meshes.iter().map(|m| m.primitives.len()).sum::<usize>(),
        "vertex_count": total_vertices,
        "triangle_count": total_triangles,
        "instance_count": artifact_instances.len(),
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
        "max_tangent_error": max_tangent_error,
        "max_uv_error": max_uv_error,
        "max_face_cross_error": max_face_cross_error,
        "bounds_source_world": bounds_json(source_bounds),
        "bounds_target_world": bounds_json(expected_target_bounds),
        "source_to_target": mat4_json(&forward),
        "target_to_source": mat4_json(&inverse),
        "target": normalized_target
    });
    Ok((checks, measurements))
}

fn verify_basis(
    expected: &Value,
    parent_bytes: &[u8],
    artifact_bytes: &[u8],
) -> Result<(Value, Value)> {
    verify_basis_internal(parent_bytes, artifact_bytes, expected)
}
