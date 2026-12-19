//! Shared helpers for independent asset-copy operations.

use serde_json::{json, Map, Value};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const DERIVE_SCHEMA: &str = "bk.asset-copy.derive/1";
pub const VERIFY_SCHEMA: &str = "bk.asset-copy.verify/1";
pub const MESH_SCHEMA: &str = "bk.asset-copy.mesh/1";
pub const COORDINATE_MANIFEST_SCHEMA: &str = "bk.coordinate-manifest/1";
pub const TOOL_MODULE: &str = "baku-kit/asset-copy/1";

pub(crate) const GLB_MAGIC: u32 = 0x4654_6C67;
pub(crate) const CHUNK_JSON: u32 = 0x4E4F_534A;
pub(crate) const CHUNK_BIN: u32 = 0x004E_4942;

#[derive(Debug, Clone)]
pub struct Error {
    code: String,
    message: String,
    hint: String,
    details: Option<Value>,
}

impl Error {
    pub(crate) fn new(code: &str, message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            hint: hint.into(),
            details: None,
        }
    }

    pub(crate) fn with_details(mut self, details: Value) -> Self {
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

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    MergeMaterials,
    RepackPng,
    ConvertBasis,
}

impl Kind {
    pub(crate) fn parse(value: &Value) -> Result<Self> {
        match value.as_str() {
            Some("merge_materials") => Ok(Self::MergeMaterials),
            Some("repack_png") => Ok(Self::RepackPng),
            Some("convert_basis") => Ok(Self::ConvertBasis),
            Some(other) => Err(invalid_option(
                format!("unsupported kind {other:?}"),
                json!({ "kind": other }),
            )),
            None => Err(invalid_params("kind is required and must be a string")),
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::MergeMaterials => "merge_materials",
            Self::RepackPng => "repack_png",
            Self::ConvertBasis => "convert_basis",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct IdentitySpec {
    pub(crate) path: String,
    pub(crate) sha256: Option<String>,
    pub(crate) bytes: Option<u64>,
}

pub(crate) fn tool_versions() -> Value {
    json!({
        "module": TOOL_MODULE,
        "schema": "bk.asset-copy/1",
        "crate_version": env!("CARGO_PKG_VERSION")
    })
}

pub(crate) fn invalid_option(message: impl Into<String>, details: Value) -> Error {
    Error::new(
        "INVALID_OPTION",
        message,
        "Check docs/asset_copy.md for the explicit parameter contract.",
    )
    .with_details(details)
}

pub(crate) fn invalid_params(message: impl Into<String>) -> Error {
    Error::new(
        "INVALID_PARAMS",
        message,
        "Pass an object with action, kind, parent, out/artifact and kind-specific parameters.",
    )
}

pub(crate) fn require_object<'a>(value: &'a Value, name: &str) -> Result<&'a Map<String, Value>> {
    value
        .as_object()
        .ok_or_else(|| invalid_params(format!("{name} must be an object")))
}

pub(crate) fn allowed_keys(obj: &Map<String, Value>, allowed: &[&str], name: &str) -> Result<()> {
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

pub(crate) fn check_action(obj: &Map<String, Value>, expected: &str) -> Result<()> {
    if let Some(action) = obj.get("action") {
        if action.as_str() != Some(expected) {
            return Err(invalid_params(format!(
                "action must be {expected:?}; got {action}"
            )));
        }
    }
    Ok(())
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(crate) fn parse_identity(value: &Value, name: &str) -> Result<IdentitySpec> {
    let obj = value.as_object().ok_or_else(|| {
        invalid_option(
            format!("{name} must be an object with path"),
            json!({ "field": name }),
        )
    })?;
    allowed_keys(obj, &["path", "sha256", "bytes"], name)?;
    let path = obj
        .get("path")
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty())
        .ok_or_else(|| {
            invalid_option(
                format!("{name}.path must be a non-empty string"),
                json!({ "field": format!("{name}.path") }),
            )
        })?
        .to_string();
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
        Some(Value::Number(number)) => Some(number.as_u64().ok_or_else(|| {
            invalid_option(
                format!("{name}.bytes must be a non-negative integer"),
                json!({ "field": format!("{name}.bytes") }),
            )
        })?),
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

pub(crate) fn read_file(spec: &IdentitySpec, role: &str) -> Result<(PathBuf, Vec<u8>)> {
    let path = PathBuf::from(&spec.path);
    let metadata = fs::metadata(&path).map_err(|err| {
        Error::new(
            "PARENT_READ_FAILED",
            format!("cannot read {role} file {}: {err}", path.display()),
            "Pass the real direct file path; delivery computes its digest and bytes.",
        )
        .with_details(json!({ "path": spec.path, "role": role }))
    })?;
    if !metadata.is_file() {
        return Err(Error::new(
            "PARENT_READ_FAILED",
            format!("{role} path {} is not a regular file", path.display()),
            "Pass a regular file.",
        ));
    }
    let bytes = fs::read(&path).map_err(|err| {
        Error::new(
            "PARENT_READ_FAILED",
            format!("cannot read {role} file {}: {err}", path.display()),
            "Pass a readable direct file.",
        )
    })?;
    if let Some(expected) = spec.bytes {
        if expected != bytes.len() as u64 {
            return Err(Error::new(
                "IDENTITY_MISMATCH",
                format!(
                    "{role} bytes {} do not match caller-supplied bytes {expected}",
                    bytes.len()
                ),
                "Have delivery recompute the file byte count and digest.",
            )
            .with_details(json!({
                "role": role,
                "path": spec.path,
                "actual_bytes": bytes.len(),
                "declared_bytes": expected
            })));
        }
    }
    Ok((path, bytes))
}

pub(crate) fn file_summary(spec: &IdentitySpec, path: &Path, bytes_len: usize) -> Value {
    json!({
        "path": path.to_string_lossy(),
        "bytes": bytes_len,
        "sha256": spec.sha256,
        "digest_source": "caller_supplied"
    })
}

pub(crate) fn fresh_output_path(out: &str, parent_path: &Path) -> Result<PathBuf> {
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
        .filter(|path| !path.as_os_str().is_empty())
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

pub(crate) fn write_fresh(path: &Path, bytes: &[u8]) -> Result<()> {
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

#[derive(Debug, Clone)]
pub(crate) struct GlbFile {
    pub(crate) doc: Value,
    pub(crate) bin: Vec<u8>,
    pub(crate) has_bin: bool,
}

pub(crate) fn parse_glb(bytes: &[u8], label: &str) -> Result<GlbFile> {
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
        .with_details(json!({
            "magic": magic,
            "version": version,
            "declared_length": total,
            "actual_length": bytes.len()
        })));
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
        if !length.is_multiple_of(4) {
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

pub(crate) fn encode_glb(doc: &Value, bin: Option<&[u8]>) -> Result<Vec<u8>> {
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

pub(crate) fn object_array<'a>(doc: &'a Value, key: &str) -> Result<&'a [Value]> {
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

fn has_any_extensions(doc: &Value) -> bool {
    if doc
        .get("extensionsUsed")
        .and_then(Value::as_array)
        .is_some_and(|items| !items.is_empty())
        || doc
            .get("extensionsRequired")
            .and_then(Value::as_array)
            .is_some_and(|items| !items.is_empty())
        || doc
            .get("extensions")
            .and_then(Value::as_object)
            .is_some_and(|obj| !obj.is_empty())
    {
        return true;
    }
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
    let mut found = false;
    walk(doc, &mut found);
    found
}

/// Every first-sample operation only accepts an embedded self-contained GLB.
/// Unknown extensions are rejected because reordering materials or BIN views
/// cannot prove that extension references stay valid.
pub(crate) fn validate_self_contained_glb(glb: &GlbFile, label: &str) -> Result<()> {
    if has_any_extensions(&glb.doc) {
        return Err(Error::new(
            "UNSUPPORTED_CONTENT",
            format!("{label} contains extensions or material variants"),
            "First-sample operations require an extension-free embedded GLB; reordering is refused when extensions are present.",
        )
        .with_details(json!({ "reason": "unknown_extensions", "label": label })));
    }
    let buffers = object_array(&glb.doc, "buffers")?;
    if buffers.len() > 1 {
        return Err(Error::new(
            "EXTERNAL_DEPENDENCY",
            format!(
                "{label} has {} buffers; embedded GLB requires at most one",
                buffers.len()
            ),
            "Use a self-contained GLB with one embedded BIN buffer and no external URIs.",
        )
        .with_details(json!({ "label": label, "buffers": buffers.len() })));
    }
    let mut buffer_length: Option<usize> = None;
    for (idx, buffer) in buffers.iter().enumerate() {
        let obj = buffer.as_object().ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                format!("{label} buffers[{idx}] must be an object"),
                "Pass a valid GLB 2.0 file.",
            )
        })?;
        if obj.get("uri").is_some_and(|uri| !uri.is_null()) {
            return Err(Error::new(
                "EXTERNAL_DEPENDENCY",
                format!("{label} buffers[{idx}] uses an external URI"),
                "Only embedded self-contained GLBs are accepted; no external buffer URIs.",
            )
            .with_details(json!({ "label": label, "buffer": idx, "uri": obj.get("uri") })));
        }
        let byte_length = obj
            .get("byteLength")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                Error::new(
                    "INVALID_GLB",
                    format!("{label} buffers[{idx}].byteLength is required"),
                    "Pass a valid GLB 2.0 file.",
                )
            })? as usize;
        if byte_length > 0 && !glb.has_bin {
            return Err(Error::new(
                "EXTERNAL_DEPENDENCY",
                format!("{label} buffer has bytes but no embedded BIN chunk"),
                "Use a self-contained GLB with an embedded BIN chunk.",
            ));
        }
        if byte_length > glb.bin.len() {
            return Err(Error::new(
                "INVALID_GLB",
                format!(
                    "{label} buffer byteLength {byte_length} exceeds BIN chunk length {}",
                    glb.bin.len()
                ),
                "Pass a valid GLB 2.0 file.",
            ));
        }
        if glb.has_bin && glb.bin.len().saturating_sub(byte_length) >= 4 {
            return Err(Error::new(
                "INVALID_GLB",
                format!("{label} BIN chunk padding length is invalid"),
                "Pass a valid GLB 2.0 file.",
            ));
        }
        buffer_length = Some(byte_length);
    }
    if buffers.is_empty() && glb.has_bin && !glb.bin.is_empty() {
        return Err(Error::new(
            "INVALID_GLB",
            format!("{label} has a BIN chunk but no buffer definition"),
            "Pass a valid GLB 2.0 file.",
        ));
    }
    let views = object_array(&glb.doc, "bufferViews")?;
    for (idx, view) in views.iter().enumerate() {
        let obj = view.as_object().ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                format!("{label} bufferViews[{idx}] must be an object"),
                "Pass a valid GLB 2.0 file.",
            )
        })?;
        if obj.get("buffer").and_then(Value::as_u64).unwrap_or(0) != 0 {
            return Err(Error::new(
                "EXTERNAL_DEPENDENCY",
                format!("{label} bufferView {idx} references a non-embedded buffer"),
                "Use a self-contained GLB with buffer 0 embedded.",
            ));
        }
        if buffers.is_empty() {
            return Err(Error::new(
                "INVALID_GLB",
                format!("{label} has bufferViews without a buffer"),
                "Pass a valid GLB 2.0 file.",
            ));
        }
        let offset = obj.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
        let len = obj
            .get("byteLength")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                Error::new(
                    "INVALID_GLB",
                    format!("{label} bufferView {idx} has no byteLength"),
                    "Pass a valid GLB 2.0 file.",
                )
            })? as usize;
        let end = offset.checked_add(len).ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                format!("{label} bufferView {idx} range overflow"),
                "Pass a valid GLB 2.0 file.",
            )
        })?;
        if end > buffer_length.unwrap_or(0) {
            return Err(Error::new(
                "INVALID_GLB",
                format!(
                    "{label} bufferView {idx} range {offset}..{end} exceeds buffer length {}",
                    buffer_length.unwrap_or(0)
                ),
                "Pass a valid GLB 2.0 file.",
            ));
        }
    }
    for (idx, image) in object_array(&glb.doc, "images")?.iter().enumerate() {
        let obj = image.as_object().ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                format!("{label} images[{idx}] must be an object"),
                "Pass a valid GLB 2.0 file.",
            )
        })?;
        if obj.get("uri").is_some_and(|uri| !uri.is_null()) {
            return Err(Error::new(
                "EXTERNAL_DEPENDENCY",
                format!("{label} images[{idx}] uses an external URI"),
                "Only embedded images with bufferView data are accepted.",
            )
            .with_details(json!({
                "label": label,
                "image": idx,
                "uri": obj.get("uri")
            })));
        }
        let view_idx = obj
            .get("bufferView")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                Error::new(
                    "EXTERNAL_DEPENDENCY",
                    format!("{label} images[{idx}] has no embedded bufferView"),
                    "Every image must be embedded through bufferView bytes.",
                )
                .with_details(json!({ "label": label, "image": idx }))
            })? as usize;
        if view_idx >= views.len() {
            return Err(Error::new(
                "INVALID_GLB",
                format!(
                    "{label} images[{idx}].bufferView {view_idx} is outside bufferViews len {}",
                    views.len()
                ),
                "Pass a valid GLB 2.0 file.",
            ));
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub(crate) struct PrimitiveRef {
    pub(crate) mesh: usize,
    pub(crate) primitive: usize,
    pub(crate) material: Option<usize>,
}

pub(crate) fn primitive_list(doc: &Value) -> Result<Vec<PrimitiveRef>> {
    let mut out = Vec::new();
    for (mesh_idx, mesh) in object_array(doc, "meshes")?.iter().enumerate() {
        let mesh_obj = mesh.as_object().ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                "mesh must be an object",
                "Pass a valid GLB 2.0 file.",
            )
        })?;
        let primitives = mesh_obj
            .get("primitives")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                Error::new(
                    "INVALID_GLB",
                    format!("mesh {mesh_idx} has no primitives array"),
                    "Pass a valid GLB 2.0 file.",
                )
            })?;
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
                Some(Value::Number(number)) => Some(number.as_u64().ok_or_else(|| {
                    Error::new(
                        "INVALID_GLB",
                        "primitive material must be a non-negative integer",
                        "Pass a valid GLB 2.0 file.",
                    )
                })? as usize),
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

pub(crate) fn nodes_for_mesh(doc: &Value, mesh_idx: usize) -> Vec<usize> {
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

pub(crate) fn value_diff_paths(a: &Value, b: &Value, path: &str, out: &mut Vec<String>) {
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
