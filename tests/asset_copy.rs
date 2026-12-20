#[path = "../src/asset_copy.rs"]
mod asset_copy;

use asset_copy::{
    derive, verify, COORDINATE_MANIFEST_SCHEMA, DERIVE_SCHEMA, MESH_SCHEMA, VERIFY_SCHEMA,
};
use image::codecs::png::{CompressionType, FilterType, PngDecoder, PngEncoder};
use image::{ExtendedColorType, ImageDecoder, ImageEncoder};
use serde_json::{json, Value};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::tempdir;

fn encode_glb(doc: &Value, bin: Option<&[u8]>) -> Vec<u8> {
    let mut json_bytes = serde_json::to_vec(doc).unwrap();
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }
    let mut body = Vec::new();
    body.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    body.extend_from_slice(&0x4E4F534Au32.to_le_bytes());
    body.extend_from_slice(&json_bytes);
    if let Some(bin) = bin {
        let mut bin_bytes = bin.to_vec();
        while !bin_bytes.len().is_multiple_of(4) {
            bin_bytes.push(0);
        }
        body.extend_from_slice(&(bin_bytes.len() as u32).to_le_bytes());
        body.extend_from_slice(&0x004E4942u32.to_le_bytes());
        body.extend_from_slice(&bin_bytes);
    }
    let mut out = Vec::new();
    out.extend_from_slice(&0x46546C67u32.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&((12 + body.len()) as u32).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

fn parse_glb_for_test(bytes: &[u8]) -> (Value, Vec<u8>) {
    assert_eq!(&bytes[0..4], b"glTF");
    let total = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    assert_eq!(total, bytes.len());
    let mut offset = 12;
    let mut doc = Value::Null;
    let mut bin = Vec::new();
    while offset < bytes.len() {
        let len = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
        let kind = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap());
        let data = &bytes[offset + 8..offset + 8 + len];
        if kind == 0x4E4F534A {
            doc = serde_json::from_slice(data).unwrap();
        } else if kind == 0x004E4942 {
            bin = data.to_vec();
        }
        offset += 8 + len;
    }
    (doc, bin)
}

fn tiny_png() -> Vec<u8> {
    let pixels: Vec<u8> = vec![
        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 10, 20, 30, 0,
    ];
    let mut out = Vec::new();
    let enc =
        PngEncoder::new_with_quality(&mut out, CompressionType::Level(1), FilterType::NoFilter);
    enc.write_image(&pixels, 2, 2, ExtendedColorType::Rgba8)
        .unwrap();
    out
}

fn append_f32(bin: &mut Vec<u8>, values: &[f32]) {
    for value in values {
        bin.extend_from_slice(&value.to_le_bytes());
    }
}

fn merge_fixture_doc() -> (Value, Vec<u8>) {
    let positions: Vec<f32> = vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let indices: Vec<u16> = vec![0, 1, 2];
    let png = tiny_png();
    let mut bin = Vec::new();
    let pos_offset = bin.len();
    append_f32(&mut bin, &positions);
    let idx_offset = bin.len();
    for idx in &indices {
        bin.extend_from_slice(&idx.to_le_bytes());
    }
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let img_offset = bin.len();
    bin.extend_from_slice(&png);
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let byte_length = img_offset + png.len();
    let doc = json!({
        "asset": {"version": "2.0", "generator": "asset-copy-tests"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [
            {"name": "root", "children": [1, 2, 3], "extras": {"bk_id": "root-1"}},
            {"name": "left", "mesh": 0, "translation": [1.0, 0.0, 0.0]},
            {"name": "middle", "mesh": 1, "translation": [2.0, 0.0, 0.0]},
            {"name": "right", "mesh": 2, "translation": [3.0, 0.0, 0.0]}
        ],
        "meshes": [
            {"name": "mesh-a", "primitives": [{"attributes": {"POSITION": 0}, "indices": 1, "material": 1}]},
            {"name": "mesh-b", "primitives": [{"attributes": {"POSITION": 0}, "indices": 1, "material": 2}]},
            {"name": "mesh-c", "primitives": [{"attributes": {"POSITION": 0}, "indices": 1, "material": 3}]},
            {"name": "mesh-d", "primitives": [{"attributes": {"POSITION": 0}, "indices": 1, "material": 0}]}
        ],
        "materials": [
            {"pbrMetallicRoughness": {"baseColorFactor": [0.1, 0.2, 0.3, 1.0]}},
            {"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}, "metallicFactor": 0.25, "roughnessFactor": 0.75}},
            {"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}, "metallicFactor": 0.25, "roughnessFactor": 0.75}},
            {"doubleSided": true}
        ],
        "textures": [{"source": 0, "sampler": 0}],
        "samplers": [{"magFilter": 9728, "minFilter": 9728}],
        "images": [{"name": "shared.png", "bufferView": 2, "mimeType": "image/png"}],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0]},
            {"bufferView": 1, "componentType": 5123, "count": 3, "type": "SCALAR"}
        ],
        "bufferViews": [
            {"buffer": 0, "byteOffset": pos_offset, "byteLength": 36, "target": 34962},
            {"buffer": 0, "byteOffset": idx_offset, "byteLength": 6, "target": 34963},
            {"buffer": 0, "byteOffset": img_offset, "byteLength": png.len()}
        ],
        "buffers": [{"byteLength": byte_length}]
    });
    (doc, bin)
}

fn write_fixture(dir: &Path, name: &str, doc: &Value, bin: &[u8]) -> (PathBuf, Vec<u8>) {
    let path = dir.join(name);
    let bytes = encode_glb(doc, Some(bin));
    fs::write(&path, &bytes).unwrap();
    (path, bytes)
}

fn derive_params(kind: &str, parent: &Path, out: &Path, extra: Value) -> Value {
    let mut obj = json!({
        "action": "derive",
        "kind": kind,
        "parent": {"path": parent.to_string_lossy()},
        "out": out.to_string_lossy()
    });
    if let (Some(map), Some(extra_map)) = (obj.as_object_mut(), extra.as_object()) {
        for (key, value) in extra_map {
            map.insert(key.clone(), value.clone());
        }
    }
    obj
}

fn verify_params(kind: &str, parent: &Path, artifact: &Path, options: Value) -> Value {
    let mut obj = json!({
        "action": "verify",
        "kind": kind,
        "parent": {"path": parent.to_string_lossy()},
        "artifact": {"path": artifact.to_string_lossy()}
    });
    if let (Some(map), Some(extra_map)) = (obj.as_object_mut(), options.as_object()) {
        for (key, value) in extra_map {
            map.insert(key.clone(), value.clone());
        }
    }
    obj
}

fn find_ba_075() -> Option<PathBuf> {
    let candidate = std::env::var_os("BK_BA").map(PathBuf::from).or_else(|| {
        std::env::var_os("PATH").and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join("ba"))
                .find(|path| path.is_file())
        })
    })?;
    if !candidate.is_file() {
        return None;
    }
    let output = Command::new(&candidate).arg("--version").output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    if text.starts_with("ba 0.7.5 ") {
        Some(candidate)
    } else {
        None
    }
}

fn run_baku_script(
    ba: &Path,
    runtime: &Path,
    session: &str,
    script: &Path,
    params: Option<&Value>,
) -> Value {
    let mut command = Command::new(ba);
    command.env("BAKU_GPU", "0").args([
        "--runtime-dir",
        &runtime.to_string_lossy(),
        "--session",
        session,
        "script.run",
        "--path",
        &script.to_string_lossy(),
    ]);
    let params_text;
    if let Some(params) = params {
        params_text = params.to_string();
        command.args(["--params", &params_text]);
    }
    let output = command.output().expect("run Baku script");
    assert!(
        output.status.success(),
        "Baku script failed: {}\nstdout: {}\nstderr: {}",
        script.display(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let envelope: Value =
        serde_json::from_slice(&output.stdout).expect("Baku script JSON envelope");
    assert_eq!(envelope["truncated"], false, "Baku script output truncated");
    if envelope.get("result").is_some_and(|v| v.is_object()) {
        envelope["result"].clone()
    } else if let Some(path) = envelope.get("result_file").and_then(Value::as_str) {
        serde_json::from_slice(&fs::read(path).expect("read Baku result file"))
            .expect("Baku result JSON")
    } else {
        panic!("Baku script returned no object result: {envelope}");
    }
}

fn baku_reopen_in_fresh_session(glb: &Path) -> Option<Value> {
    let ba = find_ba_075()?;
    let dir = tempdir().expect("temp runtime");
    let runtime = dir.path().join("runtime");
    fs::create_dir_all(&runtime).unwrap();
    let session = format!("asset_copy_{}", std::process::id());
    let status = Command::new(&ba)
        .env("BAKU_GPU", "0")
        .args([
            "--runtime-dir",
            &runtime.to_string_lossy(),
            "--session",
            &session,
            "session.reset",
            "--width",
            "64",
            "--height",
            "64",
        ])
        .output()
        .expect("reset Baku session");
    assert!(
        status.status.success(),
        "Baku session.reset failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let import = run_baku_script(
        &ba,
        &runtime,
        &session,
        &root.join("scripts/glb.js"),
        Some(&json!({"action": "import", "path": glb.to_string_lossy()})),
    );
    let inspect = run_baku_script(
        &ba,
        &runtime,
        &session,
        &root.join("scripts/inspect.js"),
        None,
    );
    let shutdown = Command::new(&ba)
        .args([
            "--runtime-dir",
            &runtime.to_string_lossy(),
            "--session",
            &session,
            "session.shutdown",
        ])
        .output();
    let _ = shutdown;
    Some(json!({"import": import, "inspect": inspect}))
}

fn baku_cli(ba: &Path, runtime: &Path, session: &str, args: &[&str]) -> std::process::Output {
    Command::new(ba)
        .env("BAKU_GPU", "0")
        .args([
            "--runtime-dir",
            &runtime.to_string_lossy(),
            "--session",
            session,
        ])
        .args(args)
        .output()
        .expect("run Baku CLI")
}

fn create_real_baku_glb(
    dir: &Path,
    name: &str,
    script_body: &str,
    params: Value,
) -> Option<PathBuf> {
    let ba = find_ba_075()?;
    let runtime = dir.join(format!("{name}_runtime"));
    fs::create_dir_all(&runtime).unwrap();
    let script = dir.join(format!("{name}_setup.js"));
    fs::write(&script, script_body).unwrap();
    let build_session = format!("{name}_build_{}", std::process::id());
    let export_session = format!("{name}_export_{}", std::process::id());
    let reset_build = baku_cli(
        &ba,
        &runtime,
        &build_session,
        &["session.reset", "--width", "64", "--height", "64"],
    );
    assert!(
        reset_build.status.success(),
        "Baku build reset failed: {}",
        String::from_utf8_lossy(&reset_build.stderr)
    );
    let _ = run_baku_script(&ba, &runtime, &build_session, &script, Some(&params));
    let source_blend = dir.join(format!("{name}_source.blend"));
    let save = baku_cli(
        &ba,
        &runtime,
        &build_session,
        &["session.save", "--path", &source_blend.to_string_lossy()],
    );
    assert!(
        save.status.success(),
        "Baku save failed: {}",
        String::from_utf8_lossy(&save.stderr)
    );
    let _ = baku_cli(&ba, &runtime, &build_session, &["session.shutdown"]);
    let export_blend = dir.join(format!("{name}_export.blend"));
    fs::copy(&source_blend, &export_blend).unwrap();
    let reset_export = baku_cli(
        &ba,
        &runtime,
        &export_session,
        &["session.reset", "--width", "64", "--height", "64"],
    );
    assert!(
        reset_export.status.success(),
        "Baku export reset failed: {}",
        String::from_utf8_lossy(&reset_export.stderr)
    );
    let open = baku_cli(
        &ba,
        &runtime,
        &export_session,
        &["session.open", "--path", &export_blend.to_string_lossy()],
    );
    assert!(
        open.status.success(),
        "Baku open failed: {}",
        String::from_utf8_lossy(&open.stderr)
    );
    let glb = dir.join(format!("{name}.glb"));
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let _ = run_baku_script(
        &ba,
        &runtime,
        &export_session,
        &root.join("scripts/glb.js"),
        Some(&json!({"action": "export", "path": glb.to_string_lossy()})),
    );
    let _ = baku_cli(&ba, &runtime, &export_session, &["session.shutdown"]);
    Some(glb)
}

fn crc32_test(bytes: &[u8]) -> u32 {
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

fn png_chunk_for_test(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::new();
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32_test(&crc_input).to_be_bytes());
    out
}

fn png_chunks_for_test(png: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut out = Vec::new();
    let mut offset = 8usize;
    while offset < png.len() {
        let len = u32::from_be_bytes(png[offset..offset + 4].try_into().unwrap()) as usize;
        let kind = png[offset + 4..offset + 8].to_vec();
        let raw = png[offset..offset + 12 + len].to_vec();
        out.push((kind, raw));
        offset += 12 + len;
    }
    out
}

fn insert_png_ancillary(png: &[u8], pre: &[Vec<u8>], post: &[Vec<u8>]) -> Vec<u8> {
    let chunks = png_chunks_for_test(png);
    let mut out = Vec::new();
    out.extend_from_slice(&png[0..8]);
    let mut inserted_pre = false;
    let mut inserted_post = false;
    for (kind, raw) in chunks {
        if kind == b"IDAT" && !inserted_pre {
            for chunk in pre {
                out.extend_from_slice(chunk);
            }
            inserted_pre = true;
        }
        if kind == b"IEND" && !inserted_post {
            for chunk in post {
                out.extend_from_slice(chunk);
            }
            inserted_post = true;
        }
        out.extend_from_slice(&raw);
    }
    out
}

fn png_fixture_pixels() -> Vec<u8> {
    let width = 64usize;
    let height = 48usize;
    let mut pixels = vec![0u8; width * height * 4];
    for y in 0..height {
        for x in 0..width {
            let idx = (y * width + x) * 4;
            let tile_x = x % 7;
            let tile_y = y % 5;
            pixels[idx] = (tile_x * 31 + y * 3 + x) as u8;
            pixels[idx + 1] = (tile_y * 47 + x * 2 + y * 5) as u8;
            pixels[idx + 2] = if (x + y) % 3 == 0 {
                180
            } else {
                (x * 5 + y) as u8
            };
            pixels[idx + 3] = 255;
        }
    }
    // Hidden RGB under alpha zero must survive PNG recompression.
    let hidden = (7 * width + 5) * 4;
    pixels[hidden] = 10;
    pixels[hidden + 1] = 20;
    pixels[hidden + 2] = 30;
    pixels[hidden + 3] = 0;
    pixels
}

fn encode_png(
    pixels: &[u8],
    width: u32,
    height: u32,
    compression: CompressionType,
    filter: FilterType,
) -> Vec<u8> {
    let mut out = Vec::new();
    let enc = PngEncoder::new_with_quality(&mut out, compression, filter);
    enc.write_image(pixels, width, height, ExtendedColorType::Rgba8)
        .unwrap();
    out
}

fn low_compression_asymmetric_png() -> Vec<u8> {
    let pixels = png_fixture_pixels();
    let base = encode_png(
        &pixels,
        64,
        48,
        CompressionType::Level(1),
        FilterType::NoFilter,
    );
    insert_png_ancillary(
        &base,
        &[
            png_chunk_for_test(b"sRGB", &[0]),
            png_chunk_for_test(b"gAMA", &[0, 0, 177, 143]),
            png_chunk_for_test(b"tEXt", b"Comment\0low-compression asymmetric fixture"),
        ],
        &[png_chunk_for_test(b"tEXt", b"After\0keep-me")],
    )
}

fn png_fixture_doc_and_bin(png: &[u8]) -> (Value, Vec<u8>, usize) {
    let positions: Vec<f32> = vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let normals: Vec<f32> = vec![0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0];
    let indices: Vec<u16> = vec![0, 1, 2];
    let jpeg = vec![0xFFu8, 0xD8, 0xFF, 0xD9];
    let mut bin = Vec::new();
    let pos_offset = bin.len();
    append_f32(&mut bin, &positions);
    let idx_offset = bin.len();
    for idx in &indices {
        bin.extend_from_slice(&idx.to_le_bytes());
    }
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let png_offset = bin.len();
    bin.extend_from_slice(png);
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let normal_offset = bin.len();
    append_f32(&mut bin, &normals);
    let jpeg_offset = bin.len();
    bin.extend_from_slice(&jpeg);
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let byte_length = binary_end(&bin, jpeg_offset, jpeg.len());
    let doc = json!({
        "asset": {"version": "2.0", "generator": "asset-copy-png-tests"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"name": "mesh-node", "mesh": 0}],
        "meshes": [{"primitives": [{
            "attributes": {"POSITION": 0, "NORMAL": 2},
            "indices": 1,
            "material": 0
        }]}],
        "materials": [{"pbrMetallicRoughness": {"baseColorFactor": [1.0, 1.0, 1.0, 1.0]}}],
        "images": [
            {"name": "asymmetric.png", "bufferView": 2, "mimeType": "image/png"},
            {"name": "side.jpg", "bufferView": 4, "mimeType": "image/jpeg"}
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0]},
            {"bufferView": 1, "componentType": 5123, "count": 3, "type": "SCALAR"},
            {"bufferView": 3, "componentType": 5126, "count": 3, "type": "VEC3"}
        ],
        "bufferViews": [
            {"buffer": 0, "byteOffset": pos_offset, "byteLength": 36, "target": 34962},
            {"buffer": 0, "byteOffset": idx_offset, "byteLength": 6, "target": 34963},
            {"buffer": 0, "byteOffset": png_offset, "byteLength": png.len()},
            {"buffer": 0, "byteOffset": normal_offset, "byteLength": 36, "target": 34962},
            {"buffer": 0, "byteOffset": jpeg_offset, "byteLength": jpeg.len()}
        ],
        "buffers": [{"byteLength": byte_length}]
    });
    (doc, bin, png_offset)
}

fn binary_end(bin: &[u8], offset: usize, len: usize) -> usize {
    let end = offset + len;
    assert!(end <= bin.len());
    end
}

fn rebuild_glb_with_replaced_view(
    doc: &Value,
    bin: &[u8],
    view_idx: usize,
    new_bytes: &[u8],
) -> Vec<u8> {
    let views = doc["bufferViews"].as_array().unwrap();
    let mut infos: Vec<(usize, usize)> = views
        .iter()
        .map(|v| {
            (
                v.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize,
                v["byteLength"].as_u64().unwrap() as usize,
            )
        })
        .collect();
    let mut order: Vec<usize> = (0..views.len()).collect();
    order.sort_by_key(|&idx| infos[idx]);
    let mut new_bin = Vec::new();
    let mut new_offsets = vec![0usize; views.len()];
    let mut new_lens = vec![0usize; views.len()];
    for idx in order {
        let payload: &[u8] = if idx == view_idx {
            new_bytes
        } else {
            let (offset, len) = infos[idx];
            &bin[offset..offset + len]
        };
        while new_bin.len() % 4 != 0 {
            new_bin.push(0);
        }
        new_offsets[idx] = new_bin.len();
        new_lens[idx] = payload.len();
        new_bin.extend_from_slice(payload);
    }
    infos.clear();
    let mut child = doc.clone();
    for (idx, view) in child["bufferViews"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .enumerate()
    {
        view["byteOffset"] = json!(new_offsets[idx]);
        view["byteLength"] = json!(new_lens[idx]);
    }
    child["buffers"][0]["byteLength"] = json!(new_bin.len());
    encode_glb(&child, Some(&new_bin))
}

fn png_fixture(dir: &Path, png: &[u8]) -> (PathBuf, Vec<u8>, Value, Vec<u8>) {
    let (doc, bin, _) = png_fixture_doc_and_bin(png);
    let (path, bytes) = write_fixture(dir, "parent.glb", &doc, &bin);
    (path, bytes, doc, bin)
}

fn two_png_fixture(dir: &Path, png1: &[u8], png2: &[u8]) -> (PathBuf, Vec<u8>, Value, Vec<u8>) {
    let positions: Vec<f32> = vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let indices: Vec<u16> = vec![0, 1, 2];
    let mut bin = Vec::new();
    let pos_offset = bin.len();
    append_f32(&mut bin, &positions);
    let idx_offset = bin.len();
    for idx in &indices {
        bin.extend_from_slice(&idx.to_le_bytes());
    }
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let png1_offset = bin.len();
    bin.extend_from_slice(png1);
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let png2_offset = bin.len();
    bin.extend_from_slice(png2);
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let byte_length = png2_offset + png2.len();
    let doc = json!({
        "asset": {"version": "2.0", "generator": "asset-copy-two-png-tests"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"name": "mesh-node", "mesh": 0}],
        "meshes": [{"primitives": [{
            "attributes": {"POSITION": 0},
            "indices": 1,
            "material": 0
        }]}],
        "materials": [{"pbrMetallicRoughness": {"baseColorFactor": [1.0, 1.0, 1.0, 1.0]}}],
        "images": [
            {"name": "first.png", "bufferView": 2, "mimeType": "image/png"},
            {"name": "second.png", "bufferView": 3, "mimeType": "image/png"}
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0]},
            {"bufferView": 1, "componentType": 5123, "count": 3, "type": "SCALAR"}
        ],
        "bufferViews": [
            {"buffer": 0, "byteOffset": pos_offset, "byteLength": 36, "target": 34962},
            {"buffer": 0, "byteOffset": idx_offset, "byteLength": 6, "target": 34963},
            {"buffer": 0, "byteOffset": png1_offset, "byteLength": png1.len()},
            {"buffer": 0, "byteOffset": png2_offset, "byteLength": png2.len()}
        ],
        "buffers": [{"byteLength": byte_length}]
    });
    let (path, bytes) = write_fixture(dir, "parent.glb", &doc, &bin);
    (path, bytes, doc, bin)
}

#[test]
fn cli_publishes_only_verified_gains_to_fresh_paths() {
    let dir = tempdir().unwrap();
    let (parent, original, _, _) = png_fixture(dir.path(), &low_compression_asymmetric_png());
    let dest = dir.path().join("copies");
    fs::create_dir(&dest).unwrap();
    let run = |source: &Path, name: &str, params: Value| {
        let result = Command::new(env!("CARGO_BIN_EXE_bk"))
            .env("BK_HOME", dir.path().join("home"))
            .args(["--json", "asset-copy"])
            .arg(source)
            .arg("--out")
            .arg(dest.join(name))
            .arg("--params")
            .arg(params.to_string())
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(report["ok"], result.status.success());
        report
    };
    let params = json!({"kind":"repack_png"});
    let copy = dest.join("copy.glb");
    let report = run(&parent, "copy.glb", params.clone());
    assert_eq!(report["data"]["status"], "applied", "{report}");
    let artifact = &report["data"]["artifact"];
    assert_eq!(artifact["path"], json!(copy.canonicalize().unwrap()));
    assert_eq!(artifact["bytes"], copy.metadata().unwrap().len());
    assert_eq!(artifact["digest_source"], "file");
    let published = fs::read(&copy).unwrap();
    assert_eq!(
        run(&parent, "copy.glb", params.clone())["error"]["code"],
        "OUTPUT_EXISTS"
    );
    assert_eq!(run(&copy, "again.glb", params)["data"]["status"], "skipped");
    let (mut doc, bin) = merge_fixture_doc();
    doc["images"][0] = json!({"uri":"shared.png"});
    fs::write(
        dir.path().join("shared.png"),
        low_compression_asymmetric_png(),
    )
    .unwrap();
    let (external, _) = write_fixture(dir.path(), "external.glb", &doc, &bin);
    let rejected = run(
        &external,
        "merged.glb",
        json!({"kind":"merge_materials","closed_asset":true,"merge_groups":[[1,2]]}),
    );
    assert_eq!(rejected["error"]["code"], "EXTERNAL_DEPENDENCY");
    assert_eq!(fs::read_dir(dest).unwrap().count(), 1);
    assert_eq!(fs::read(copy).unwrap(), published);
    assert_eq!(fs::read(parent).unwrap(), original);
}

#[test]
fn png_repack_positive_lossless_readback_and_unrelated_payloads() {
    let dir = tempdir().unwrap();
    let png = low_compression_asymmetric_png();
    let (parent, parent_bytes, _, _) = png_fixture(dir.path(), &png);
    let out = dir.path().join("repacked.glb");
    let report = derive(&derive_params("repack_png", &parent, &out, json!({}))).unwrap();
    assert_eq!(report["status"], "applied", "report={report}");
    assert_eq!(report["measurements"]["images_replaced"], 1);
    assert_eq!(report["measurements"]["images_kept"], 0);
    assert_eq!(
        report["images"][0]["png"]["decoded_pixels_equal"], true,
        "report={report}"
    );
    assert_eq!(report["images"][0]["png"]["hidden_rgb_preserved"], true);
    assert_eq!(
        report["images"][0]["png"]["preserved_chunks"],
        json!(["sRGB", "gAMA", "tEXt", "tEXt"])
    );
    assert_eq!(report["images"][1]["status"], "ignored");
    assert_eq!(report["images"][1]["reason"], "not_png");
    assert!(
        report["measurements"]["replaced_png_bytes_after"]
            .as_u64()
            .unwrap()
            < report["measurements"]["replaced_png_bytes_before"]
                .as_u64()
                .unwrap()
    );
    assert!(report["measurements"]["byte_delta"].as_i64().unwrap() < 0);
    assert!(out.exists());
    assert_eq!(fs::read(&parent).unwrap(), parent_bytes);

    let artifact_bytes = fs::read(&out).unwrap();
    let (child_doc, child_bin) = parse_glb_for_test(&artifact_bytes);
    let png_offset = child_doc["bufferViews"][2]
        .get("byteOffset")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let png_len = child_doc["bufferViews"][2]["byteLength"].as_u64().unwrap() as usize;
    let output_png = &child_bin[png_offset..png_offset + png_len];
    let decoder = PngDecoder::new(Cursor::new(output_png)).unwrap();
    let mut raw = vec![0u8; decoder.total_bytes() as usize];
    decoder.read_image(&mut raw).unwrap();
    let hidden = ((7 * 64 + 5) * 4) as usize;
    assert_eq!(&raw[hidden..hidden + 4], &[10, 20, 30, 0]);
    let verified = verify(&verify_params("repack_png", &parent, &out, json!({}))).unwrap();
    assert_eq!(verified["schema"], VERIFY_SCHEMA);
    assert!(verified.get("expected").is_none());
    assert!(verified["checks"]
        .get("expected_report_consistent")
        .is_none());
    assert_eq!(
        verified["checks"]["png_decoded_pixels_equal_all_channels"],
        true
    );
    assert_eq!(verified["checks"]["png_hidden_rgb_preserved"], true);
    assert_eq!(verified["checks"]["embedded_self_contained"], true);
    assert_eq!(verified["checks"]["extension_free"], true);
    assert_eq!(verified["measurements"]["replaced_images"], 1);
    assert_eq!(verified["measurements"]["unchanged_payloads_checked"], 4);
    assert_eq!(
        verified["measurements"]["artifact_bytes"],
        artifact_bytes.len()
    );
}

#[test]
fn png_repack_wrong_authorized_target_and_report_inputs_are_rejected() {
    let dir = tempdir().unwrap();
    let png = low_compression_asymmetric_png();
    let (parent, parent_bytes, _, _) = two_png_fixture(dir.path(), &png, &png);
    let out = dir.path().join("first-only.glb");
    let report = derive(&derive_params(
        "repack_png",
        &parent,
        &out,
        json!({"targets": [0]}),
    ))
    .unwrap();
    assert_eq!(report["status"], "applied", "report={report}");
    assert_eq!(report["images"][0]["status"], "replaced");
    assert_eq!(report["images"][1]["status"], "unselected");
    assert_eq!(fs::read(&parent).unwrap(), parent_bytes);

    let verified = verify(&verify_params(
        "repack_png",
        &parent,
        &out,
        json!({"targets": [0]}),
    ))
    .unwrap();
    assert_eq!(verified["measurements"]["replaced_images"], 1);
    assert!(verified.get("expected").is_none());

    // Authorizing a different image rejects the artifact and reports no old-report trust.
    let err = verify(&verify_params(
        "repack_png",
        &parent,
        &out,
        json!({"targets": [1]}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");

    let mut forged_report = report.clone();
    forged_report["measurements"]["images_replaced"] = json!(999);
    let err = verify(&verify_params(
        "repack_png",
        &parent,
        &out,
        json!({"targets": [0], "expected": forged_report}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "INVALID_OPTION");

    // Default authorization replaces both PNG images; restricting to image 0 rejects it.
    let both_out = dir.path().join("both.glb");
    let both_report = derive(&derive_params("repack_png", &parent, &both_out, json!({}))).unwrap();
    assert_eq!(both_report["status"], "applied");
    assert_eq!(both_report["measurements"]["images_replaced"], 2);
    let err = verify(&verify_params(
        "repack_png",
        &parent,
        &both_out,
        json!({"targets": [0]}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");
    verify(&verify_params("repack_png", &parent, &both_out, json!({}))).unwrap();
}

#[test]
fn all_operations_reject_external_dependencies_and_unknown_extensions() {
    let dir = tempdir().unwrap();
    let nested = dir.path().join("out/sub");
    fs::create_dir_all(&nested).unwrap();

    // Cross-directory merge output with a relative image URI must fail and publish nothing.
    let (mut ext_doc, ext_bin) = merge_fixture_doc();
    ext_doc["images"][0] =
        json!({"name": "shared.png", "uri": "shared.png", "mimeType": "image/png"});
    let (ext_parent, ext_parent_bytes) =
        write_fixture(dir.path(), "merge_external.glb", &ext_doc, &ext_bin);
    let merge_out = nested.join("merged.glb");
    let err = derive(&derive_params(
        "merge_materials",
        &ext_parent,
        &merge_out,
        json!({"closed_asset": true, "merge_groups": [[1, 2]]}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "EXTERNAL_DEPENDENCY");
    assert!(!merge_out.exists());
    assert_eq!(fs::read(&ext_parent).unwrap(), ext_parent_bytes);

    // A valid parent/artifact pair still rejects an external parent or artifact dependency.
    let (ok_doc, ok_bin) = merge_fixture_doc();
    let (ok_parent, _) = write_fixture(dir.path(), "merge_ok.glb", &ok_doc, &ok_bin);
    let ok_out = dir.path().join("merge_ok_out.glb");
    derive(&derive_params(
        "merge_materials",
        &ok_parent,
        &ok_out,
        json!({"closed_asset": true, "merge_groups": [[1, 2]]}),
    ))
    .unwrap();
    let authorized = || json!({"closed_asset": true, "merge_groups": [[1, 2]]});
    let err = verify(&verify_params(
        "merge_materials",
        &ext_parent,
        &ok_out,
        authorized(),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "EXTERNAL_DEPENDENCY");
    let ok_artifact_bytes = fs::read(&ok_out).unwrap();
    let (mut child_doc, child_bin) = parse_glb_for_test(&ok_artifact_bytes);
    child_doc["images"][0] =
        json!({"name": "shared.png", "uri": "shared.png", "mimeType": "image/png"});
    let child_external = encode_glb(&child_doc, Some(&child_bin));
    let child_external_path = dir.path().join("merge_child_external.glb");
    fs::write(&child_external_path, &child_external).unwrap();
    let err = verify(&verify_params(
        "merge_materials",
        &ok_parent,
        &child_external_path,
        authorized(),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "EXTERNAL_DEPENDENCY");

    // Unknown extensions are rejected when reordering materials, buffer views or fields.
    let (mut ext_merge_doc, ext_merge_bin) = merge_fixture_doc();
    ext_merge_doc["extensionsUsed"] = json!(["KHR_materials_variants"]);
    ext_merge_doc["extensions"] = json!({"KHR_materials_variants": {"variants": [{"name": "v"}]}});
    ext_merge_doc["meshes"][0]["primitives"][0]["extensions"] =
        json!({"KHR_materials_variants": {"mappings": []}});
    let (ext_merge_parent, _) = write_fixture(
        dir.path(),
        "merge_ext_extension.glb",
        &ext_merge_doc,
        &ext_merge_bin,
    );
    let err = derive(&derive_params(
        "merge_materials",
        &ext_merge_parent,
        &nested.join("merge_ext.glb"),
        json!({"closed_asset": true, "merge_groups": [[1, 2]]}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "UNSUPPORTED_CONTENT");
    assert_eq!(err.details().unwrap()["reason"], "unknown_extensions");

    // PNG with external image URI and cross-directory output is rejected.
    let png = low_compression_asymmetric_png();
    let (mut png_doc, png_bin, _) = png_fixture_doc_and_bin(&png);
    png_doc["images"][0] =
        json!({"name": "external.png", "uri": "other.png", "mimeType": "image/png"});
    let (png_ext_parent, png_ext_bytes) =
        write_fixture(dir.path(), "png_external.glb", &png_doc, &png_bin);
    let png_out = nested.join("repacked.glb");
    let err = derive(&derive_params(
        "repack_png",
        &png_ext_parent,
        &png_out,
        json!({}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "EXTERNAL_DEPENDENCY");
    assert!(!png_out.exists());
    assert_eq!(fs::read(&png_ext_parent).unwrap(), png_ext_bytes);

    // External parent/artifact dependencies are rejected by PNG verify too.
    let (png_ok_parent, _, _, _) = png_fixture(dir.path(), &png);
    let png_ok_out = dir.path().join("png_ok_out.glb");
    derive(&derive_params(
        "repack_png",
        &png_ok_parent,
        &png_ok_out,
        json!({}),
    ))
    .unwrap();
    let err = verify(&verify_params(
        "repack_png",
        &png_ext_parent,
        &png_ok_out,
        json!({}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "EXTERNAL_DEPENDENCY");
    let (mut png_child_doc, png_child_bin) = parse_glb_for_test(&fs::read(&png_ok_out).unwrap());
    png_child_doc["images"][0] =
        json!({"name": "external.png", "uri": "other.png", "mimeType": "image/png"});
    let png_child_external = encode_glb(&png_child_doc, Some(&png_child_bin));
    let png_child_external_path = dir.path().join("png_child_external.glb");
    fs::write(&png_child_external_path, &png_child_external).unwrap();
    let err = verify(&verify_params(
        "repack_png",
        &png_ok_parent,
        &png_child_external_path,
        json!({}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "EXTERNAL_DEPENDENCY");

    let (mut png_ext_doc, png_ext_bin, _) = png_fixture_doc_and_bin(&png);
    png_ext_doc["extensionsUsed"] = json!(["EXT_unknown"]);
    png_ext_doc["extensions"] = json!({"EXT_unknown": {"anything": true}});
    let (png_ext_parent2, _) =
        write_fixture(dir.path(), "png_extension.glb", &png_ext_doc, &png_ext_bin);
    let err = derive(&derive_params(
        "repack_png",
        &png_ext_parent2,
        &nested.join("png_ext.glb"),
        json!({}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "UNSUPPORTED_CONTENT");
    let err = verify(&verify_params(
        "repack_png",
        &png_ext_parent2,
        &png_ok_out,
        json!({}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "UNSUPPORTED_CONTENT");

    // Coordinate parent with any external image URI is rejected as not self-contained.
    let (mut basis_doc, basis_bin) = basis_fixture();
    basis_doc["images"] =
        json!([{"name": "external.png", "uri": "external.png", "mimeType": "image/png"}]);
    let (basis_ext_parent, basis_ext_bytes) =
        write_fixture(dir.path(), "basis_external.glb", &basis_doc, &basis_bin);
    let err = derive(&derive_params(
        "convert_basis",
        &basis_ext_parent,
        &nested.join("basis_external.json"),
        json!({"target": default_basis_target()}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "EXTERNAL_DEPENDENCY");
    assert!(!nested.join("basis_external.json").exists());
    assert_eq!(fs::read(&basis_ext_parent).unwrap(), basis_ext_bytes);

    let (basis_ok_doc, basis_ok_bin) = basis_fixture();
    let (basis_ok_parent, _) =
        write_fixture(dir.path(), "basis_ok.glb", &basis_ok_doc, &basis_ok_bin);
    let basis_ok_out = dir.path().join("basis_ok.json");
    derive(&derive_params(
        "convert_basis",
        &basis_ok_parent,
        &basis_ok_out,
        json!({"target": default_basis_target()}),
    ))
    .unwrap();
    let err = verify(&verify_params(
        "convert_basis",
        &basis_ext_parent,
        &basis_ok_out,
        json!({"target": default_basis_target()}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "EXTERNAL_DEPENDENCY");
}

#[test]
fn png_repack_skips_when_not_strictly_beneficial() {
    let dir = tempdir().unwrap();
    let png = low_compression_asymmetric_png();
    let (parent, _, _, _) = png_fixture(dir.path(), &png);
    let first_out = dir.path().join("first.glb");
    let first_report =
        derive(&derive_params("repack_png", &parent, &first_out, json!({}))).unwrap();
    assert_eq!(first_report["status"], "applied");
    let first_bytes = fs::read(&first_out).unwrap();
    let out = dir.path().join("second.glb");
    let report = derive(&derive_params("repack_png", &first_out, &out, json!({}))).unwrap();
    assert_eq!(report["status"], "skipped", "report={report}");
    assert_eq!(report["reason"], "no_png_improvement");
    assert_eq!(report["images"][0]["status"], "kept");
    assert_eq!(report["images"][0]["reason"], "not_smaller");
    assert!(!out.exists());
    assert_eq!(fs::read(&first_out).unwrap(), first_bytes);
}

#[test]
fn png_repack_rejects_unsupported_png_and_shared_buffers() {
    let dir = tempdir().unwrap();
    let base_png = low_compression_asymmetric_png();

    // 16-bit PNG must not be downgraded to 8-bit.
    let mut png16 = base_png.clone();
    let chunks = png_chunks_for_test(&png16);
    let ihdr_raw = &chunks[0].1;
    let mut ihdr_data = ihdr_raw[8..8 + 13].to_vec();
    ihdr_data[8] = 16;
    let new_ihdr = png_chunk_for_test(b"IHDR", &ihdr_data);
    let mut rebuilt16 = Vec::new();
    rebuilt16.extend_from_slice(&png16[0..8]);
    rebuilt16.extend_from_slice(&new_ihdr);
    for (kind, raw) in chunks.into_iter().skip(1) {
        let _ = kind;
        rebuilt16.extend_from_slice(&raw);
    }
    png16 = rebuilt16;
    let case_dir = dir.path().join("16bit");
    fs::create_dir_all(&case_dir).unwrap();
    let (parent, parent_bytes, _, _) = png_fixture(&case_dir, &png16);
    let out = case_dir.join("out.glb");
    let err = derive(&derive_params("repack_png", &parent, &out, json!({}))).unwrap_err();
    assert_eq!(err.code(), "UNSUPPORTED_PNG");
    assert_eq!(err.details().unwrap()["reason"], "bit_depth");
    assert!(!out.exists());
    assert_eq!(fs::read(&parent).unwrap(), parent_bytes);

    // APNG chunk must be rejected.
    let apng = insert_png_ancillary(
        &base_png,
        &[png_chunk_for_test(b"acTL", &[0, 0, 0, 1, 0, 0, 0, 0])],
        &[],
    );
    let case_dir = dir.path().join("apng");
    fs::create_dir_all(&case_dir).unwrap();
    let (parent, _, _, _) = png_fixture(&case_dir, &apng);
    let out = case_dir.join("out.glb");
    let err = derive(&derive_params("repack_png", &parent, &out, json!({}))).unwrap_err();
    assert_eq!(err.code(), "UNSUPPORTED_PNG");
    assert_eq!(err.details().unwrap()["reason"], "animated_png");
    assert!(!out.exists());

    // Unknown ancillary chunk must not be silently dropped.
    let unknown = insert_png_ancillary(&base_png, &[png_chunk_for_test(b"zzZz", b"unsafe")], &[]);
    let case_dir = dir.path().join("unknown-chunk");
    fs::create_dir_all(&case_dir).unwrap();
    let (parent, _, _, _) = png_fixture(&case_dir, &unknown);
    let out = case_dir.join("out.glb");
    let err = derive(&derive_params("repack_png", &parent, &out, json!({}))).unwrap_err();
    assert_eq!(err.code(), "UNSUPPORTED_PNG");
    assert_eq!(err.details().unwrap()["reason"], "unknown_ancillary_chunk");
    assert!(!out.exists());

    // Shared bufferView between two images must be rejected before rewriting.
    let case_dir = dir.path().join("shared");
    fs::create_dir_all(&case_dir).unwrap();
    let (mut doc, bin, _) = png_fixture_doc_and_bin(&base_png);
    doc["images"][1] = json!({"name": "second-png", "bufferView": 2, "mimeType": "image/png"});
    let (parent, _) = write_fixture(&case_dir, "parent.glb", &doc, &bin);
    let out = case_dir.join("out.glb");
    let err = derive(&derive_params("repack_png", &parent, &out, json!({}))).unwrap_err();
    assert_eq!(err.code(), "SHARED_BUFFER");
    assert!(!out.exists());
}

#[test]
fn png_repack_verify_detects_hidden_rgb_pixel_and_metadata_tampering() {
    let dir = tempdir().unwrap();
    let png = low_compression_asymmetric_png();
    let (parent, _, _, _) = png_fixture(dir.path(), &png);
    let out = dir.path().join("repacked.glb");
    let report = derive(&derive_params("repack_png", &parent, &out, json!({}))).unwrap();
    assert_eq!(report["status"], "applied");
    let artifact_bytes = fs::read(&out).unwrap();
    let (child_doc, child_bin) = parse_glb_for_test(&artifact_bytes);
    let png_payload = {
        let view = &child_doc["bufferViews"][2];
        let offset = view.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
        let len = view["byteLength"].as_u64().unwrap() as usize;
        child_bin[offset..offset + len].to_vec()
    };

    // Change only hidden RGB under alpha=0; visible preview remains identical.
    let mut tampered_pixels = png_fixture_pixels();
    let hidden = ((7 * 64 + 5) * 4) as usize;
    tampered_pixels[hidden] = 11;
    let tampered_png = encode_png(
        &tampered_pixels,
        64,
        48,
        CompressionType::Level(9),
        FilterType::Adaptive,
    );
    assert_ne!(tampered_png, png_payload);
    let tampered = rebuild_glb_with_replaced_view(&child_doc, &child_bin, 2, &tampered_png);
    let tampered_path = dir.path().join("tampered-hidden.glb");
    fs::write(&tampered_path, &tampered).unwrap();
    let err = verify(&verify_params(
        "repack_png",
        &parent,
        &tampered_path,
        json!({}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");

    // Misalign a bufferView offset in metadata.
    let mut misaligned_doc = child_doc.clone();
    misaligned_doc["bufferViews"][0]["byteOffset"] = json!(1);
    let tampered_misaligned = encode_glb(&misaligned_doc, Some(&child_bin));
    let tampered_path = dir.path().join("tampered-align.glb");
    fs::write(&tampered_path, &tampered_misaligned).unwrap();
    let err = verify(&verify_params(
        "repack_png",
        &parent,
        &tampered_path,
        json!({}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");

    // Change an unrelated accessor pointer in the JSON.
    let mut changed_ref_doc = child_doc.clone();
    changed_ref_doc["accessors"][0]["bufferView"] = json!(2);
    let tampered_ref = encode_glb(&changed_ref_doc, Some(&child_bin));
    let tampered_path = dir.path().join("tampered-ref.glb");
    fs::write(&tampered_path, &tampered_ref).unwrap();
    let err = verify(&verify_params(
        "repack_png",
        &parent,
        &tampered_path,
        json!({}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");

    // The old whole-report input is rejected: verify consumes only authorized params.
    let mut forged_report = report.clone();
    forged_report["measurements"]["images_replaced"] = json!(999);
    let err = verify(&verify_params(
        "repack_png",
        &parent,
        &out,
        json!({"expected": forged_report}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "INVALID_OPTION");

    // Wrong target in authorized parameters is rejected on the real parent.
    let err = verify(&verify_params(
        "repack_png",
        &parent,
        &out,
        json!({"targets": [1]}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "UNSUPPORTED_IMAGE");

    // A non-strict copy (identical parent bytes) is rejected.
    let same_path = dir.path().join("same-size.glb");
    fs::write(&same_path, fs::read(&parent).unwrap()).unwrap();
    let err = verify(&verify_params("repack_png", &parent, &same_path, json!({}))).unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");

    // Unknown extension in the artifact is rejected even before payload checks.
    let mut ext_doc = child_doc.clone();
    ext_doc["extensionsUsed"] = json!(["EXT_unknown"]);
    ext_doc["extensions"] = json!({"EXT_unknown": {"anything": true}});
    let ext_bytes = encode_glb(&ext_doc, Some(&child_bin));
    let ext_path = dir.path().join("tampered-extension.glb");
    fs::write(&ext_path, &ext_bytes).unwrap();
    let err = verify(&verify_params("repack_png", &parent, &ext_path, json!({}))).unwrap_err();
    assert_eq!(err.code(), "UNSUPPORTED_CONTENT");
}

fn basis_fixture_with(
    positions: Vec<f32>,
    node_override: Value,
    node_count: usize,
) -> (Value, Vec<u8>) {
    let normals: Vec<f32> = vec![0.0, 1.0, 0.0, 0.6, 0.8, 0.0, 0.0, 0.6, 0.8];
    let tangents: Vec<f32> = vec![1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, -1.0, 0.0, 1.0, 0.0, 1.0];
    let uvs: Vec<f32> = vec![0.125, 0.25, 0.75, 0.5, 0.3, 0.9];
    let indices: Vec<u16> = vec![0, 1, 2];
    let mut bin = Vec::new();
    let pos_offset = bin.len();
    append_f32(&mut bin, &positions);
    let norm_offset = bin.len();
    append_f32(&mut bin, &normals);
    let tan_offset = bin.len();
    append_f32(&mut bin, &tangents);
    let uv_offset = bin.len();
    append_f32(&mut bin, &uvs);
    let idx_offset = bin.len();
    for idx in &indices {
        bin.extend_from_slice(&idx.to_le_bytes());
    }
    let buffer_byte_length = bin.len();
    let mut nodes = vec![node_override];
    if node_count > 1 {
        if positions.len() == 9 && positions[0] == 1.0 {
            // Standard fixture: rotated parent with two shared mesh instances.
            nodes = vec![
                json!({
                    "name": "root",
                    "children": [1, 2],
                    "translation": [0.25, -0.5, 0.75],
                    "rotation": [0.0, 0.3826834323650898, 0.0, 0.9238795325112867],
                    "extras": {"bk_id": "part-root", "bk_label": "Root"}
                }),
                json!({
                    "name": "left",
                    "mesh": 0,
                    "translation": [2.0, 0.5, -0.25],
                    "extras": {"bk_id": "part-left"}
                }),
                json!({
                    "name": "right",
                    "mesh": 0,
                    "translation": [-1.0, 0.25, 0.75],
                    "rotation": [0.0, 0.0, 0.25881904510252074, 0.9659258262890683],
                    "extras": {"bk_id": "part-right"}
                }),
            ];
        } else {
            nodes = vec![
                json!({
                    "name": "cm-root",
                    "children": [1],
                    "scale": [0.01, 0.01, 0.01],
                    "extras": {"bk_id": "cm-root"}
                }),
                json!({
                    "name": "cm-part",
                    "mesh": 0,
                    "extras": {"bk_id": "cm-part"}
                }),
            ];
        }
    }
    let doc = json!({
        "asset": {"version": "2.0", "generator": "asset-copy-basis-tests"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": nodes,
        "meshes": [{
            "name": "shared-mesh",
            "primitives": [
                {
                    "attributes": {"POSITION": 0, "NORMAL": 1, "TANGENT": 2, "TEXCOORD_0": 3},
                    "indices": 4,
                    "material": 0
                },
                {
                    "attributes": {"POSITION": 0, "NORMAL": 1, "TANGENT": 2, "TEXCOORD_0": 3},
                    "indices": 4,
                    "material": 1
                }
            ]
        }],
        "materials": [
            {"name": "MatA", "pbrMetallicRoughness": {"baseColorFactor": [0.5, 0.25, 0.125, 1.0]}},
            {"name": "MatB", "pbrMetallicRoughness": {"baseColorFactor": [0.1, 0.2, 0.3, 1.0]}}
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3"},
            {"bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3"},
            {"bufferView": 2, "componentType": 5126, "count": 3, "type": "VEC4"},
            {"bufferView": 3, "componentType": 5126, "count": 3, "type": "VEC2"},
            {"bufferView": 4, "componentType": 5123, "count": 3, "type": "SCALAR"}
        ],
        "bufferViews": [
            {"buffer": 0, "byteOffset": pos_offset, "byteLength": 36, "target": 34962},
            {"buffer": 0, "byteOffset": norm_offset, "byteLength": 36, "target": 34962},
            {"buffer": 0, "byteOffset": tan_offset, "byteLength": 48, "target": 34962},
            {"buffer": 0, "byteOffset": uv_offset, "byteLength": 24, "target": 34962},
            {"buffer": 0, "byteOffset": idx_offset, "byteLength": 6, "target": 34963}
        ],
        "buffers": [{"byteLength": buffer_byte_length}]
    });
    (doc, bin)
}

fn basis_fixture() -> (Value, Vec<u8>) {
    basis_fixture_with(
        vec![1.0, 3.0, -2.0, 2.5, 1.25, -4.25, -0.75, 2.0, -0.5],
        json!({}),
        3,
    )
}

fn cm_source_basis_fixture() -> (Value, Vec<u8>) {
    basis_fixture_with(
        vec![
            100.0, 300.0, -200.0, 250.0, 125.0, -425.0, -75.0, 200.0, -50.0,
        ],
        json!({}),
        2,
    )
}

fn default_basis_target() -> Value {
    json!({"left": "X", "up": "Z", "front": "-Y", "unit": "cm"})
}

#[test]
fn convert_basis_anchor_hierarchy_instances_and_independent_readback() {
    let dir = tempdir().unwrap();
    let (doc, bin) = basis_fixture();
    let (parent, parent_bytes) = write_fixture(dir.path(), "parent.glb", &doc, &bin);
    let out = dir.path().join("copy.json");
    let params = derive_params(
        "convert_basis",
        &parent,
        &out,
        json!({"target": default_basis_target()}),
    );
    let report = derive(&params).unwrap();
    assert_eq!(report["status"], "applied", "report={report}");
    assert_eq!(report["measurements"]["node_count"], 3);
    assert_eq!(report["measurements"]["mesh_count"], 1);
    assert_eq!(report["measurements"]["primitive_count"], 2);
    assert_eq!(report["measurements"]["triangle_count"], 2);
    assert_eq!(report["measurements"]["instance_count"], 2);
    assert_eq!(report["measurements"]["material_binding_count"], 2);
    assert_eq!(report["checks"]["inverse_positions_within_tolerance"], true);
    assert_eq!(
        report["checks"]["actual_normals_inverse_within_tolerance"],
        true
    );
    assert_eq!(
        report["checks"]["actual_tangents_inverse_within_tolerance"],
        true
    );
    assert_eq!(report["checks"]["bounds_match_actual_geometry"], true);
    assert!(
        report["measurements"]["max_inverse_position_error"]
            .as_f64()
            .unwrap()
            < 1e-6
    );
    assert!(
        report["measurements"]["max_forward_position_error"]
            .as_f64()
            .unwrap()
            < 1e-6
    );
    assert!(
        report["measurements"]["max_face_cross_error"]
            .as_f64()
            .unwrap()
            < 1e-3
    );
    assert!(
        report["measurements"]["max_inverse_normal_error"]
            .as_f64()
            .unwrap()
            < 1e-6
    );
    assert!(
        report["measurements"]["max_forward_tangent_error"]
            .as_f64()
            .unwrap()
            < 1e-6
    );
    assert!(
        report["measurements"]["max_inverse_tangent_error"]
            .as_f64()
            .unwrap()
            < 1e-6
    );
    assert!(
        report["measurements"]["max_inverse_world_position_error"]
            .as_f64()
            .unwrap()
            < 1e-5
    );
    assert_eq!(
        fs::read(&parent).unwrap(),
        parent_bytes,
        "source GLB must stay untouched"
    );
    assert!(out.exists());

    let artifact_bytes = fs::read(&out).unwrap();
    let artifact: Value = serde_json::from_slice(&artifact_bytes).unwrap();
    assert_eq!(artifact["schema"], MESH_SCHEMA);
    let manifest = &artifact["coordinate_manifest"];
    assert_eq!(manifest["schema"], COORDINATE_MANIFEST_SCHEMA);
    assert_eq!(manifest["source"]["left"], "+X");
    assert_eq!(manifest["source"]["up"], "+Y");
    assert_eq!(manifest["source"]["front"], "+Z");
    assert_eq!(manifest["source"]["meters_per_unit"], 1.0);
    assert_eq!(manifest["target"]["left"], "+X");
    assert_eq!(manifest["target"]["up"], "+Z");
    assert_eq!(manifest["target"]["front"], "-Y");
    assert_eq!(manifest["target"]["meters_per_unit"], 0.01);
    assert_eq!(manifest["target"]["unit"], "cm");
    assert_eq!(manifest["scale_factor_source_units_to_target_units"], 100.0);
    assert_eq!(
        manifest["source_to_target"],
        json!([
            [100.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, -100.0, 0.0],
            [0.0, 100.0, 0.0, 0.0],
            [0.0, 0.0, 0.0, 1.0]
        ])
    );
    assert_eq!(
        manifest["target_to_source"],
        json!([
            [0.01, 0.0, 0.0, 0.0],
            [0.0, 0.0, 0.01, 0.0],
            [0.0, -0.01, 0.0, 0.0],
            [0.0, 0.0, 0.0, 1.0]
        ])
    );
    // Coordinate anchors: Z-up m (1,2,3) == GLB Y-up m (1,3,-2) -> independent Z-up cm (100,200,300).
    assert_eq!(
        artifact["meshes"][0]["primitives"][0]["attributes"]["POSITION"][0],
        json!([100.0, 200.0, 300.0])
    );
    assert_eq!(
        artifact["meshes"][0]["primitives"][0]["attributes"]["POSITION"][1],
        json!([250.0, 425.0, 125.0])
    );
    assert_eq!(
        artifact["meshes"][0]["primitives"][0]["attributes"]["NORMAL"][0],
        json!([0.0, 0.0, 1.0])
    );
    assert_eq!(
        artifact["meshes"][0]["primitives"][0]["attributes"]["TANGENT"][0],
        json!([1.0, 0.0, 0.0, 1.0])
    );
    assert_eq!(
        artifact["meshes"][0]["primitives"][0]["attributes"]["TANGENT"][1],
        json!([0.0, -1.0, 0.0, -1.0])
    );
    assert_eq!(
        artifact["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_0"][0],
        json!([0.125, 0.25])
    );
    assert_eq!(
        artifact["meshes"][0]["primitives"][0]["indices"],
        json!([0, 1, 2])
    );
    assert_eq!(
        artifact["meshes"][0]["primitives"][0]["material_binding"]["material_index"],
        0
    );
    assert_eq!(
        artifact["meshes"][0]["primitives"][0]["material_binding"]["material_name"],
        "MatA"
    );
    assert_eq!(
        artifact["meshes"][0]["primitives"][1]["material_binding"]["material_name"],
        "MatB"
    );
    assert_eq!(artifact["nodes"].as_array().unwrap().len(), 3);
    let left = &artifact["nodes"][1];
    let right = &artifact["nodes"][2];
    assert_eq!(left["mesh"], 0);
    assert_eq!(right["mesh"], 0);
    assert_eq!(left["parent"], 0);
    assert_eq!(right["parent"], 0);
    assert_eq!(left["bk_id"], "part-left");
    assert_eq!(right["bk_id"], "part-right");
    // Rotated parent: target local matrix preserves scale 1 and rotates the target basis.
    assert_eq!(left["pivot_target_local"], json!([200.0, 25.0, 50.0]));
    assert!(artifact["material_references"]["self_contained"] == false);
    assert_eq!(artifact["material_references"]["embedded_textures"], false);
    let deps: Vec<&str> = artifact["material_references"]["materials"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["material_name"].as_str().unwrap())
        .collect();
    assert_eq!(deps, vec!["MatA", "MatB"]);

    let verified = verify(&verify_params(
        "convert_basis",
        &parent,
        &out,
        json!({"target": default_basis_target()}),
    ))
    .unwrap();
    assert_eq!(verified["schema"], VERIFY_SCHEMA);
    assert_eq!(verified["ok"], true);
    assert!(verified.get("expected").is_none());
    assert!(verified["checks"]
        .get("expected_report_consistent")
        .is_none());
    assert_eq!(verified["checks"]["oriented_faces_preserved"], true);
    assert_eq!(verified["checks"]["instances_preserved"], true);
    assert_eq!(verified["checks"]["material_bindings_preserved"], true);
    assert_eq!(
        verified["checks"]["actual_normals_inverse_within_tolerance"],
        true
    );
    assert_eq!(
        verified["checks"]["actual_tangents_inverse_within_tolerance"],
        true
    );
    assert_eq!(verified["checks"]["bounds_match_actual_geometry"], true);
    assert_eq!(verified["measurements"]["oriented_triangles_checked"], 2);
    assert!(
        verified["measurements"]["max_inverse_position_error"]
            .as_f64()
            .unwrap()
            < 1e-6
    );
    assert!(
        verified["measurements"]["max_forward_position_error"]
            .as_f64()
            .unwrap()
            < 1e-6
    );
    assert!(
        verified["measurements"]["max_inverse_pivot_error"]
            .as_f64()
            .unwrap()
            < 1e-6
    );
    assert!(
        verified["measurements"]["max_face_cross_error"]
            .as_f64()
            .unwrap()
            < 1e-3
    );
    assert!(
        verified["measurements"]["max_inverse_normal_error"]
            .as_f64()
            .unwrap()
            < 1e-6
    );
    assert!(
        verified["measurements"]["max_forward_tangent_error"]
            .as_f64()
            .unwrap()
            < 1e-6
    );
    assert!(
        verified["measurements"]["max_inverse_tangent_error"]
            .as_f64()
            .unwrap()
            < 1e-6
    );
    assert!(
        verified["measurements"]["max_inverse_world_position_error"]
            .as_f64()
            .unwrap()
            < 1e-5
    );
}

#[test]
fn convert_basis_cm_source_scene_scale_length_applied_once() {
    let dir = tempdir().unwrap();
    let (doc, bin) = cm_source_basis_fixture();
    let (parent, parent_bytes) = write_fixture(dir.path(), "cm_parent.glb", &doc, &bin);
    let out = dir.path().join("cm_copy.json");
    let report = derive(&derive_params(
        "convert_basis",
        &parent,
        &out,
        json!({"target": default_basis_target()}),
    ))
    .unwrap();
    assert_eq!(report["status"], "applied", "report={report}");
    let artifact: Value = serde_json::from_slice(&fs::read(&out).unwrap()).unwrap();
    // Raw local coordinates were centimetre values in the source scene (root scale 0.01);
    // target conversion maps local coordinates by 100 once, and the root scale stays 0.01.
    let root_local = &artifact["nodes"][0]["local_matrix_target"];
    assert_eq!(root_local[0][0], 0.01);
    assert_eq!(root_local[1][1], 0.01);
    assert_eq!(root_local[2][2], 0.01);
    let position = &artifact["meshes"][0]["primitives"][0]["attributes"]["POSITION"][0];
    assert_eq!(position, &json!([10000.0, 20000.0, 30000.0]));
    let root_world = &artifact["nodes"][0]["world_matrix_target"];
    // world_target = root_scale * local_target_position: 0.01 * (10000,20000,30000) cm.
    assert_eq!(root_world[0][0], 0.01);
    let world_x = root_world[0][0].as_f64().unwrap() * 10000.0;
    let world_y = root_world[1][1].as_f64().unwrap() * 20000.0;
    let world_z = root_world[2][2].as_f64().unwrap() * 30000.0;
    assert!((world_x - 100.0).abs() < 1e-6);
    assert!((world_y - 200.0).abs() < 1e-6);
    assert!((world_z - 300.0).abs() < 1e-6);
    assert_eq!(fs::read(&parent).unwrap(), parent_bytes);
    let verified = verify(&verify_params(
        "convert_basis",
        &parent,
        &out,
        json!({"target": default_basis_target()}),
    ))
    .unwrap();
    assert_eq!(verified["ok"], true);
    assert!(
        verified["measurements"]["max_inverse_position_error"]
            .as_f64()
            .unwrap()
            < 1e-6
    );
    assert!(
        verified["measurements"]["max_inverse_normal_error"]
            .as_f64()
            .unwrap()
            < 1e-6
    );
    assert!(
        verified["measurements"]["max_inverse_world_position_error"]
            .as_f64()
            .unwrap()
            < 1e-5
    );
}

#[test]
fn convert_basis_rejects_reflection_singular_dynamic_identity_and_bad_options() {
    let dir = tempdir().unwrap();
    let (doc, bin) = basis_fixture();
    let (parent, parent_bytes) = write_fixture(dir.path(), "parent.glb", &doc, &bin);
    let out = dir.path().join("copy.json");

    // Reflection in target basis.
    let reflected = json!({"left": "X", "up": "Z", "front": "Y", "unit": "cm"});
    let err = derive(&derive_params(
        "convert_basis",
        &parent,
        &out,
        json!({"target": reflected}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "REFLECTION_UNSUPPORTED");
    assert!(!out.exists());

    // Identity target is skipped, not published as an optimization.
    let identity = json!({"left": "X", "up": "Y", "front": "Z", "unit": "m"});
    let report = derive(&derive_params(
        "convert_basis",
        &parent,
        &out,
        json!({"target": identity}),
    ))
    .unwrap();
    assert_eq!(report["status"], "skipped");
    assert_eq!(report["reason"], "identity_coordinate_conversion");
    assert!(!out.exists());

    // Old right-axis spelling is rejected; glTF +X is the model left axis.
    let old_right = json!({"right": "X", "up": "Z", "front": "-Y", "unit": "cm"});
    let err = derive(&derive_params(
        "convert_basis",
        &parent,
        &out,
        json!({"target": old_right}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "INVALID_OPTION");

    // Missing target unit/explicit meters_per_unit.
    let bad = json!({"left": "X", "up": "Z", "front": "-Y"});
    let err = derive(&derive_params(
        "convert_basis",
        &parent,
        &out,
        json!({"target": bad}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "INVALID_OPTION");

    // Duplicate axes.
    let duplicate = json!({"left": "X", "up": "X", "front": "Y", "unit": "cm"});
    let err = derive(&derive_params(
        "convert_basis",
        &parent,
        &out,
        json!({"target": duplicate}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "INVALID_OPTION");

    // Singular node scale.
    let case_dir = dir.path().join("singular");
    fs::create_dir_all(&case_dir).unwrap();
    let (mut singular_doc, singular_bin) = basis_fixture();
    singular_doc["nodes"][1]["scale"] = json!([1.0, 0.0, 1.0]);
    let (singular_parent, _) = write_fixture(&case_dir, "parent.glb", &singular_doc, &singular_bin);
    let err = derive(&derive_params(
        "convert_basis",
        &singular_parent,
        &case_dir.join("out.json"),
        json!({"target": default_basis_target()}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "SINGULAR_TRANSFORM");

    // Reflecting node scale.
    let case_dir = dir.path().join("node-reflection");
    fs::create_dir_all(&case_dir).unwrap();
    let (mut reflect_doc, reflect_bin) = basis_fixture();
    reflect_doc["nodes"][1]["scale"] = json!([-1.0, 1.0, 1.0]);
    let (reflect_parent, _) = write_fixture(&case_dir, "parent.glb", &reflect_doc, &reflect_bin);
    let err = derive(&derive_params(
        "convert_basis",
        &reflect_parent,
        &case_dir.join("out.json"),
        json!({"target": default_basis_target()}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "REFLECTION_UNSUPPORTED");

    // Dynamic content (animation) rejected.
    let case_dir = dir.path().join("animation");
    fs::create_dir_all(&case_dir).unwrap();
    let (mut anim_doc, anim_bin) = basis_fixture();
    anim_doc["animations"] = json!([{"channels": [], "samplers": []}]);
    let (anim_parent, _) = write_fixture(&case_dir, "parent.glb", &anim_doc, &anim_bin);
    let err = derive(&derive_params(
        "convert_basis",
        &anim_parent,
        &case_dir.join("out.json"),
        json!({"target": default_basis_target()}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "DYNAMIC_CONTENT");

    // Unknown extension rejected.
    let case_dir = dir.path().join("extension");
    fs::create_dir_all(&case_dir).unwrap();
    let (mut ext_doc, ext_bin) = basis_fixture();
    ext_doc["extensionsUsed"] = json!(["EXT_unknown"]);
    ext_doc["extensions"] = json!({"EXT_unknown": {"anything": true}});
    let (ext_parent, _) = write_fixture(&case_dir, "parent.glb", &ext_doc, &ext_bin);
    let err = derive(&derive_params(
        "convert_basis",
        &ext_parent,
        &case_dir.join("out.json"),
        json!({"target": default_basis_target()}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "UNSUPPORTED_CONTENT");

    assert_eq!(fs::read(&parent).unwrap(), parent_bytes);
}

#[test]
fn convert_basis_verify_detects_geometry_metadata_and_axis_tampering() {
    let dir = tempdir().unwrap();
    let (doc, bin) = basis_fixture();
    let (parent, _) = write_fixture(dir.path(), "parent.glb", &doc, &bin);
    let out = dir.path().join("copy.json");
    let report = derive(&derive_params(
        "convert_basis",
        &parent,
        &out,
        json!({"target": default_basis_target()}),
    ))
    .unwrap();
    assert_eq!(report["status"], "applied");
    let original: Value = serde_json::from_slice(&fs::read(&out).unwrap()).unwrap();
    let authorized = || json!({"target": default_basis_target()});

    verify(&verify_params("convert_basis", &parent, &out, authorized())).unwrap();

    // Change one target coordinate (swap one component by 1 cm).
    let mut tampered = original.clone();
    tampered["meshes"][0]["primitives"][0]["attributes"]["POSITION"][0][0] = json!(101.0);
    let bytes = serde_json::to_vec(&tampered).unwrap();
    let path = dir.path().join("tampered-position.json");
    fs::write(&path, &bytes).unwrap();
    let err = verify(&verify_params(
        "convert_basis",
        &parent,
        &path,
        authorized(),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");

    // Change triangle winding order (oriented faces must fail).
    let mut tampered = original.clone();
    tampered["meshes"][0]["primitives"][0]["indices"] = json!([0, 2, 1]);
    let bytes = serde_json::to_vec(&tampered).unwrap();
    let path = dir.path().join("tampered-winding.json");
    fs::write(&path, &bytes).unwrap();
    let err = verify(&verify_params(
        "convert_basis",
        &parent,
        &path,
        authorized(),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");

    // Change a material binding.
    let mut tampered = original.clone();
    tampered["meshes"][0]["primitives"][0]["material_binding"]["material_name"] = json!("MatB");
    let bytes = serde_json::to_vec(&tampered).unwrap();
    let path = dir.path().join("tampered-binding.json");
    fs::write(&path, &bytes).unwrap();
    let err = verify(&verify_params(
        "convert_basis",
        &parent,
        &path,
        authorized(),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");

    // Tamper actual child normal and tangent values; forward and actual-child inverse checks fail.
    let mut tampered = original.clone();
    tampered["meshes"][0]["primitives"][0]["attributes"]["NORMAL"][0] = json!([0.0, 0.01, 0.9999]);
    let bytes = serde_json::to_vec(&tampered).unwrap();
    let path = dir.path().join("tampered-normal.json");
    fs::write(&path, &bytes).unwrap();
    let err = verify(&verify_params(
        "convert_basis",
        &parent,
        &path,
        authorized(),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");

    let mut tampered = original.clone();
    tampered["meshes"][0]["primitives"][0]["attributes"]["TANGENT"][0][3] = json!(-1.0);
    let bytes = serde_json::to_vec(&tampered).unwrap();
    let path = dir.path().join("tampered-tangent.json");
    fs::write(&path, &bytes).unwrap();
    let err = verify(&verify_params(
        "convert_basis",
        &parent,
        &path,
        authorized(),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");

    // Swap target axes in manifest while preserving a proper basis but not matrices/data.
    let mut tampered = original.clone();
    tampered["coordinate_manifest"]["target"]["up"] = json!("-Y");
    tampered["coordinate_manifest"]["target"]["front"] = json!("-Z");
    let bytes = serde_json::to_vec(&tampered).unwrap();
    let path = dir.path().join("tampered-axes.json");
    fs::write(&path, &bytes).unwrap();
    let err = verify(&verify_params(
        "convert_basis",
        &parent,
        &path,
        authorized(),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");

    // Tamper manifest transform matrix while leaving data/axes.
    let mut tampered = original.clone();
    tampered["coordinate_manifest"]["source_to_target"][0][0] = json!(200.0);
    let bytes = serde_json::to_vec(&tampered).unwrap();
    let path = dir.path().join("tampered-matrix.json");
    fs::write(&path, &bytes).unwrap();
    let err = verify(&verify_params(
        "convert_basis",
        &parent,
        &path,
        authorized(),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");

    // Tamper scale_length policy text; verification must reject metadata edits.
    let mut tampered = original.clone();
    tampered["coordinate_manifest"]["source_scene_scale_length_application"] =
        json!("applied twice");
    let bytes = serde_json::to_vec(&tampered).unwrap();
    let path = dir.path().join("tampered-policy.json");
    fs::write(&path, &bytes).unwrap();
    let err = verify(&verify_params(
        "convert_basis",
        &parent,
        &path,
        authorized(),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");

    // Tamper actual child bounds.
    let mut tampered = original.clone();
    tampered["bounds"]["target_world_units"]["min"][0] = json!(-999.0);
    let bytes = serde_json::to_vec(&tampered).unwrap();
    let path = dir.path().join("tampered-bounds.json");
    fs::write(&path, &bytes).unwrap();
    let err = verify(&verify_params(
        "convert_basis",
        &parent,
        &path,
        authorized(),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");

    // Unknown extension fields in the coordinate artifact are rejected.
    let mut tampered = original.clone();
    tampered["extensions"] = json!({"EXT_unknown": {}});
    let bytes = serde_json::to_vec(&tampered).unwrap();
    let path = dir.path().join("tampered-extension.json");
    fs::write(&path, &bytes).unwrap();
    let err = verify(&verify_params(
        "convert_basis",
        &parent,
        &path,
        authorized(),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");

    // Wrong authorized target (proper signed basis, but not the authorized one).
    let wrong_target = json!({"left": "-X", "up": "Z", "front": "Y", "unit": "cm"});
    let err = verify(&verify_params(
        "convert_basis",
        &parent,
        &out,
        json!({"target": wrong_target}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");

    // Identity target is not a coordinate-conversion benefit and is rejected by verify.
    let identity = json!({"left": "X", "up": "Y", "front": "Z", "unit": "m"});
    let err = verify(&verify_params(
        "convert_basis",
        &parent,
        &out,
        json!({"target": identity}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "NOT_APPLIED");

    // Whole-report input is rejected; verify consumes only authorized params and files.
    let mut forged_report = report.clone();
    forged_report["measurements"]["triangle_count"] = json!(1);
    let err = verify(&verify_params(
        "convert_basis",
        &parent,
        &out,
        json!({"target": default_basis_target(), "expected": forged_report}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "INVALID_OPTION");
}

#[test]
fn convert_basis_matrix_direction_and_storage_convention() {
    let dir = tempdir().unwrap();
    let (mut doc, bin) = basis_fixture();
    // glTF node.matrix input is 16 column-major floats: rotation + translation.
    doc["nodes"][0] = json!({
        "name": "matrix-root",
        "children": [1, 2],
        "matrix": [0.0, 0.0, -1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.5, -0.25, 1.0, 1.0],
        "extras": {"bk_id": "matrix-root"}
    });
    let (parent, _) = write_fixture(dir.path(), "parent.glb", &doc, &bin);
    let out = dir.path().join("matrix_copy.json");
    let report = derive(&derive_params(
        "convert_basis",
        &parent,
        &out,
        json!({"target": default_basis_target()}),
    ))
    .unwrap();
    assert_eq!(report["status"], "applied", "report={report}");
    let artifact: Value = serde_json::from_slice(&fs::read(&out).unwrap()).unwrap();
    let node = &artifact["nodes"][0];
    assert_eq!(
        node["source_local_matrix"],
        json!([
            [0.0, 0.0, 1.0, 0.5],
            [0.0, 1.0, 0.0, -0.25],
            [-1.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, 0.0, 1.0]
        ])
    );
    assert_eq!(node["pivot_target_local"], json!([50.0, -100.0, -25.0]));
    assert_eq!(node["pivot_target_world"], json!([50.0, -100.0, -25.0]));
    assert_eq!(node["local_matrix_target"], node["world_matrix_target"]);
    let verified = verify(&verify_params(
        "convert_basis",
        &parent,
        &out,
        json!({"target": default_basis_target()}),
    ))
    .unwrap();
    assert_eq!(verified["ok"], true);
    assert_eq!(verified["checks"]["local_transforms_converted"], true);
    assert_eq!(verified["checks"]["bounds_match_actual_geometry"], true);
}

#[test]
fn glb_outputs_reopen_in_fresh_baku_075_session() {
    let dir = tempdir().unwrap();
    let (doc, bin) = merge_fixture_doc();
    let (merge_parent, _) = write_fixture(dir.path(), "merge_parent.glb", &doc, &bin);
    let merge_out = dir.path().join("merge_reopened.glb");
    let merge_report = derive(&derive_params(
        "merge_materials",
        &merge_parent,
        &merge_out,
        json!({"closed_asset": true, "merge_groups": [[1, 2]]}),
    ))
    .unwrap();
    assert_eq!(merge_report["status"], "applied");

    let png = low_compression_asymmetric_png();
    let png_dir = dir.path().join("png");
    fs::create_dir_all(&png_dir).unwrap();
    let (png_parent, _, _, _) = png_fixture(&png_dir, &png);
    let png_out = png_dir.join("png_reopened.glb");
    let png_report = derive(&derive_params(
        "repack_png",
        &png_parent,
        &png_out,
        json!({}),
    ))
    .unwrap();
    assert_eq!(png_report["status"], "applied");

    let Some(merged_reopen) = baku_reopen_in_fresh_session(&merge_out) else {
        eprintln!("skipping fresh Baku session reopen: ba 0.7.5 not found");
        return;
    };
    assert_eq!(merged_reopen["import"]["action"], "import");
    assert_eq!(merged_reopen["inspect"]["complete"], true);
    assert!(!merged_reopen["inspect"]["parts"]
        .as_array()
        .unwrap()
        .is_empty());

    let png_reopen = baku_reopen_in_fresh_session(&png_out).expect("ba 0.7.5 available");
    assert_eq!(png_reopen["import"]["action"], "import");
    assert_eq!(png_reopen["inspect"]["complete"], true);
    assert_eq!(png_reopen["inspect"]["parts"].as_array().unwrap().len(), 1);
}

#[test]
fn real_baku_glb_positive_png_coordinate_and_named_material_skip() {
    let dir = tempdir().unwrap();
    let png = low_compression_asymmetric_png();
    let tex_path = dir.path().join("tex.png");
    fs::write(&tex_path, &png).unwrap();
    let script = r#"
C.scene.unit_settings.system = "METRIC";
C.scene.unit_settings.scale_length = 0.01;
const img = bpy.data.images.load(params.tex);
img.colorspace_settings.name = "sRGB";
function makeMat(name) {
  const mat = D.materials.new(name);
  mat.use_nodes = true;
  const nt = mat.node_tree;
  const bsdf = nt.nodes.get("Principled BSDF");
  const tex = nt.nodes.new("ShaderNodeTexImage");
  tex.image = img;
  nt.links.new(tex.outputs.get("Color"), bsdf.inputs.get("Base Color"));
  bsdf.inputs.get("Roughness").default_value = 0.5;
  return mat;
}
function makeTri(name, id, mat, location) {
  const me = D.meshes.new(name + "Mesh");
  me.from_pydata([[-100,-100,0],[100,-100,0],[0,100,0]], [], [[0,1,2]]);
  me.update();
  const ob = D.objects.new(name, me);
  C.scene.collection.objects.link(ob);
  ob.location = location;
  ob["bk_id"] = id;
  ob["bk_label"] = name;
  me.materials.append(mat);
  me.uv_layers.new({name:"UVMap"});
  const uvs = [[0.1,0.1],[0.9,0.1],[0.5,0.9]];
  for (let i = 0; i < me.loops.length; i++) me.uv_layers[0].data[i].uv = uvs[i % 3];
  return ob;
}
const matA = makeMat("LeftPaint");
const matB = makeMat("RightPaint");
makeTri("LeftPart", "left-part", matA, [100, 0, 0]);
makeTri("RightPart", "right-part", matB, [-100, 0, 0]);
C.view_layer.update();
return {ok:true};
"#;
    let Some(parent) = create_real_baku_glb(
        dir.path(),
        "real",
        script,
        json!({"tex": tex_path.to_string_lossy()}),
    ) else {
        eprintln!("skipping real Baku GLB test: ba 0.7.5 not found");
        return;
    };
    let parent_bytes = fs::read(&parent).unwrap();
    let (parent_doc, _) = parse_glb_for_test(&parent_bytes);
    let material_names: Vec<&str> = parent_doc["materials"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|material| material["name"].as_str())
        .collect();
    assert!(material_names.contains(&"LeftPaint"));
    assert!(material_names.contains(&"RightPaint"));
    let left_mat = parent_doc["materials"]
        .as_array()
        .unwrap()
        .iter()
        .position(|material| material["name"] == "LeftPaint")
        .unwrap();
    let right_mat = parent_doc["materials"]
        .as_array()
        .unwrap()
        .iter()
        .position(|material| material["name"] == "RightPaint")
        .unwrap();

    // Named materials from real Baku export are skipped and names are not stripped.
    let merge_out = dir.path().join("real_merged.glb");
    let merge_report = derive(&derive_params(
        "merge_materials",
        &parent,
        &merge_out,
        json!({"closed_asset": true, "merge_groups": [[left_mat, right_mat]]}),
    ))
    .unwrap();
    assert_eq!(merge_report["status"], "skipped", "report={merge_report}");
    assert_eq!(merge_report["reason"], "no_merge_groups_applied");
    assert_eq!(
        merge_report["mapping"]["groups"][0]["reason"],
        "named_material_not_anonymous"
    );
    assert!(!merge_out.exists());
    assert_eq!(fs::read(&parent).unwrap(), parent_bytes);
    let (after_merge_doc, _) = parse_glb_for_test(&parent_bytes);
    assert_eq!(after_merge_doc["materials"], parent_doc["materials"]);

    // Real Baku GLB with embedded PNG is a strict lossless repack positive.
    let png_out = dir.path().join("real_png.glb");
    let png_report = derive(&derive_params("repack_png", &parent, &png_out, json!({}))).unwrap();
    assert_eq!(png_report["status"], "applied", "report={png_report}");
    assert!(
        png_report["measurements"]["images_replaced"]
            .as_u64()
            .unwrap()
            >= 1
    );
    assert!(png_report["measurements"]["byte_delta"].as_i64().unwrap() < 0);
    let png_out_bytes = fs::read(&png_out).unwrap();
    assert!(png_out_bytes.len() < parent_bytes.len());
    assert_eq!(fs::read(&parent).unwrap(), parent_bytes);
    let png_verified = verify(&verify_params("repack_png", &parent, &png_out, json!({}))).unwrap();
    assert_eq!(png_verified["ok"], true);
    assert_eq!(
        png_verified["checks"]["png_decoded_pixels_equal_all_channels"],
        true
    );
    assert_eq!(png_verified["checks"]["embedded_self_contained"], true);
    assert!(png_verified.get("expected").is_none());
    let reopened = baku_reopen_in_fresh_session(&png_out).expect("ba 0.7.5 available");
    assert_eq!(reopened["import"]["action"], "import");
    assert_eq!(reopened["inspect"]["complete"], true);
    assert_eq!(reopened["inspect"]["parts"].as_array().unwrap().len(), 2);

    // Real Baku GLB coordinate conversion positive: cm scene scale applied once, left semantics.
    let coord_out = dir.path().join("real_coord.json");
    let coord_report = derive(&derive_params(
        "convert_basis",
        &parent,
        &coord_out,
        json!({"target": default_basis_target()}),
    ))
    .unwrap();
    assert_eq!(coord_report["status"], "applied", "report={coord_report}");
    assert_eq!(coord_report["measurements"]["node_count"], 2);
    assert_eq!(coord_report["measurements"]["mesh_count"], 2);
    assert_eq!(coord_report["measurements"]["instance_count"], 2);
    assert_eq!(coord_report["measurements"]["material_binding_count"], 2);
    let coord_artifact: Value = serde_json::from_slice(&fs::read(&coord_out).unwrap()).unwrap();
    assert_eq!(coord_artifact["schema"], MESH_SCHEMA);
    assert_eq!(
        coord_artifact["coordinate_manifest"]["source"]["left"],
        "+X"
    );
    assert_eq!(
        coord_artifact["coordinate_manifest"]["target"]["left"],
        "+X"
    );
    assert_eq!(coord_artifact["coordinate_manifest"]["target"]["up"], "+Z");
    assert_eq!(
        coord_artifact["coordinate_manifest"]["target"]["front"],
        "-Y"
    );
    assert_eq!(
        coord_artifact["coordinate_manifest"]["scale_factor_source_units_to_target_units"],
        100.0
    );
    let bindings: Vec<&str> = coord_artifact["meshes"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|mesh| mesh["primitives"].as_array().unwrap().iter())
        .filter_map(|prim| prim["material_binding"]["material_name"].as_str())
        .collect();
    assert!(bindings.contains(&"LeftPaint"));
    assert!(bindings.contains(&"RightPaint"));
    assert_eq!(
        coord_artifact["material_references"]["self_contained"],
        false
    );
    let nodes = coord_artifact["nodes"].as_array().unwrap();
    let left_pivot_x = nodes
        .iter()
        .find(|node| node["name"] == "LeftPart")
        .unwrap()["pivot_target_world"][0]
        .as_f64()
        .unwrap();
    let right_pivot_x = nodes
        .iter()
        .find(|node| node["name"] == "RightPart")
        .unwrap()["pivot_target_world"][0]
        .as_f64()
        .unwrap();
    // Khronos glTF +X is the model left side: LeftPart stays on target +X.
    assert!(left_pivot_x > 0.0, "left pivot x={left_pivot_x}");
    assert!(right_pivot_x < 0.0, "right pivot x={right_pivot_x}");
    let coord_verified = verify(&verify_params(
        "convert_basis",
        &parent,
        &coord_out,
        json!({"target": default_basis_target()}),
    ))
    .unwrap();
    assert_eq!(coord_verified["ok"], true);
    assert_eq!(
        coord_verified["checks"]["actual_normals_inverse_within_tolerance"],
        true
    );
    assert_eq!(
        coord_verified["checks"]["bounds_match_actual_geometry"],
        true
    );
    assert!(
        coord_verified["measurements"]["max_inverse_world_position_error"]
            .as_f64()
            .unwrap()
            < 1e-5
    );
    assert_eq!(fs::read(&parent).unwrap(), parent_bytes);
}

#[test]
fn merge_materials_positive_and_independent_readback() {
    let dir = tempdir().unwrap();
    let (doc, bin) = merge_fixture_doc();
    let (parent, parent_bytes) = write_fixture(dir.path(), "parent.glb", &doc, &bin);
    let out = dir.path().join("merged.glb");
    let params = derive_params(
        "merge_materials",
        &parent,
        &out,
        json!({"closed_asset": true, "merge_groups": [[1, 2]]}),
    );
    let report = derive(&params).unwrap();
    assert_eq!(report["schema"], DERIVE_SCHEMA);
    assert_eq!(report["status"], "applied");
    assert_eq!(report["mapping"]["material_count_before"], 4);
    assert_eq!(report["mapping"]["material_count_after"], 3);
    assert_eq!(report["mapping"]["material_index_map"], json!([0, 1, 1, 2]));
    assert_eq!(report["mapping"]["primitives"][0]["old_material"], 1);
    assert_eq!(report["mapping"]["primitives"][0]["new_material"], 1);
    assert_eq!(report["mapping"]["primitives"][1]["old_material"], 2);
    assert_eq!(report["mapping"]["primitives"][1]["new_material"], 1);
    assert_eq!(report["mapping"]["primitives"][2]["old_material"], 3);
    assert_eq!(report["mapping"]["primitives"][2]["new_material"], 2);
    assert_eq!(report["mapping"]["primitives"][3]["old_material"], 0);
    assert_eq!(report["mapping"]["primitives"][3]["new_material"], 0);
    assert!(report["measurements"]["byte_delta"].as_i64().unwrap() < 0);
    assert!(out.exists());
    assert_eq!(
        fs::read(&parent).unwrap(),
        parent_bytes,
        "parent must stay unchanged"
    );

    let artifact_bytes = fs::read(&out).unwrap();
    assert_eq!(report["artifact"]["bytes"], artifact_bytes.len());
    let (child_doc, child_bin) = parse_glb_for_test(&artifact_bytes);
    assert_eq!(child_doc["materials"].as_array().unwrap().len(), 3);
    assert_eq!(child_doc["meshes"][0]["primitives"][0]["material"], 1);
    assert_eq!(child_doc["meshes"][1]["primitives"][0]["material"], 1);
    assert_eq!(child_doc["meshes"][2]["primitives"][0]["material"], 2);
    assert_eq!(child_doc["meshes"][3]["primitives"][0]["material"], 0);
    assert_eq!(child_bin, {
        let mut padded = bin.clone();
        while padded.len() % 4 != 0 {
            padded.push(0);
        }
        padded
    });
    assert_eq!(child_doc["nodes"], doc["nodes"]);

    let verified = verify(&verify_params(
        "merge_materials",
        &parent,
        &out,
        json!({"closed_asset": true, "merge_groups": [[1, 2]]}),
    ))
    .unwrap();
    assert_eq!(verified["schema"], VERIFY_SCHEMA);
    assert_eq!(verified["ok"], true);
    assert!(verified.get("expected").is_none());
    assert!(verified["checks"]
        .get("expected_report_consistent")
        .is_none());
    assert_eq!(verified["checks"]["raw_glb_valid"], true);
    assert_eq!(verified["checks"]["only_authorized_material_changes"], true);
    assert_eq!(verified["checks"]["embedded_self_contained"], true);
    assert_eq!(verified["checks"]["extension_free"], true);
    assert_eq!(
        verified["measurements"]["material_index_map"],
        json!([0, 1, 1, 2])
    );
    assert_eq!(
        verified["measurements"]["primitive_material_refs_changed"],
        2
    );
}

#[test]
fn merge_materials_requires_explicit_contract_and_fresh_output() {
    let dir = tempdir().unwrap();
    let (doc, bin) = merge_fixture_doc();
    let (parent, _) = write_fixture(dir.path(), "parent.glb", &doc, &bin);
    let out = dir.path().join("merged.glb");

    for extra in [
        json!({"merge_groups": [[1, 2]]}),
        json!({"closed_asset": false, "merge_groups": [[1, 2]]}),
    ] {
        let err = derive(&derive_params("merge_materials", &parent, &out, extra)).unwrap_err();
        assert_eq!(err.code(), "CLOSED_ASSET_REQUIRED");
        assert_eq!(err.to_json()["code"], "CLOSED_ASSET_REQUIRED");
        assert!(!err.hint().is_empty());
        assert!(!out.exists());
    }
    let err = derive(&derive_params(
        "merge_materials",
        &parent,
        &out,
        json!({"closed_asset": true, "merge_groups": []}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "INVALID_OPTION");
    let err = derive(&derive_params(
        "merge_materials",
        &parent,
        &out,
        json!({"closed_asset": true, "merge_groups": [[1, 1]]}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "INVALID_OPTION");
    let err = derive(&derive_params(
        "merge_materials",
        &parent,
        &out,
        json!({"closed_asset": true, "merge_groups": [[1, 9]]}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "INVALID_OPTION");

    fs::write(&out, b"already here").unwrap();
    let err = derive(&derive_params(
        "merge_materials",
        &parent,
        &out,
        json!({"closed_asset": true, "merge_groups": [[1, 2]]}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "OUTPUT_EXISTS");
    assert_eq!(fs::read(&out).unwrap(), b"already here");

    let err = derive(&derive_params(
        "merge_materials",
        &parent,
        &parent,
        json!({"closed_asset": true, "merge_groups": [[1, 2]]}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "OUTPUT_EXISTS");
}

#[test]
fn merge_materials_skips_named_extras_fields_and_unequal_records() {
    let dir = tempdir().unwrap();
    type Mutation = Box<dyn Fn(&mut Value)>;
    let cases: Vec<(&str, Mutation, &str)> = vec![
        (
            "named",
            Box::new(|doc: &mut Value| {
                doc["materials"][1]["name"] = json!("left");
                doc["materials"][2]["name"] = json!("left");
            }),
            "named_material_not_anonymous",
        ),
        (
            "bk_id",
            Box::new(|doc: &mut Value| {
                doc["materials"][1]["extras"] = json!({"bk_id": "m1"});
                doc["materials"][2]["extras"] = json!({"bk_id": "m1"});
            }),
            "material_extras_present",
        ),
        (
            "unknown_field",
            Box::new(|doc: &mut Value| {
                doc["materials"][1]["custom"] = json!(1);
                doc["materials"][2]["custom"] = json!(1);
            }),
            "unknown_material_field",
        ),
        (
            "double_sided_diff",
            Box::new(|doc: &mut Value| {
                doc["materials"][2]["doubleSided"] = json!(true);
            }),
            "materials_not_equivalent",
        ),
        (
            "normal_texture_diff",
            Box::new(|doc: &mut Value| {
                doc["materials"][2]["normalTexture"] = json!({"index": 0});
            }),
            "materials_not_equivalent",
        ),
        (
            "alpha_mode_diff",
            Box::new(|doc: &mut Value| {
                doc["materials"][1]["alphaMode"] = json!("OPAQUE");
            }),
            "materials_not_equivalent",
        ),
        (
            "unreferenced",
            Box::new(|doc: &mut Value| {
                doc["meshes"][1]["primitives"][0]["material"] = json!(1);
            }),
            "material_not_referenced",
        ),
    ];
    for (name, mutate, expected_reason) in cases {
        let (mut doc, bin) = merge_fixture_doc();
        mutate(&mut doc);
        let parent_dir = dir.path().join(name);
        fs::create_dir_all(&parent_dir).unwrap();
        let (parent, parent_bytes) = write_fixture(&parent_dir, "parent.glb", &doc, &bin);
        let out = parent_dir.join("out.glb");
        let report = derive(&derive_params(
            "merge_materials",
            &parent,
            &out,
            json!({"closed_asset": true, "merge_groups": [[1, 2]]}),
        ))
        .unwrap();
        assert_eq!(report["status"], "skipped", "case {name}");
        assert_eq!(report["reason"], "no_merge_groups_applied", "case {name}");
        assert_eq!(
            report["mapping"]["groups"][0]["status"], "skipped",
            "case {name}"
        );
        assert_eq!(
            report["mapping"]["groups"][0]["reason"], expected_reason,
            "case {name}"
        );
        assert!(!out.exists(), "case {name} must publish nothing");
        assert_eq!(
            fs::read(&parent).unwrap(),
            parent_bytes,
            "case {name} parent unchanged"
        );
        assert_eq!(report["artifact"], Value::Null);
    }
}

#[test]
fn merge_materials_verify_detects_tampering() {
    let dir = tempdir().unwrap();
    let (doc, bin) = merge_fixture_doc();
    let (parent, _) = write_fixture(dir.path(), "parent.glb", &doc, &bin);
    let out = dir.path().join("merged.glb");
    let report = derive(&derive_params(
        "merge_materials",
        &parent,
        &out,
        json!({"closed_asset": true, "merge_groups": [[1, 2]]}),
    ))
    .unwrap();
    assert_eq!(report["status"], "applied");
    let artifact_bytes = fs::read(&out).unwrap();
    let authorized = || json!({"closed_asset": true, "merge_groups": [[1, 2]]});
    verify(&verify_params(
        "merge_materials",
        &parent,
        &out,
        authorized(),
    ))
    .unwrap();

    // Change a primitive's material reference to a valid but wrong index.
    let (mut child_doc, child_bin) = parse_glb_for_test(&artifact_bytes);
    child_doc["meshes"][1]["primitives"][0]["material"] = json!(2);
    let tampered = encode_glb(&child_doc, Some(&child_bin));
    let tampered_path = dir.path().join("tampered-ref.glb");
    fs::write(&tampered_path, &tampered).unwrap();
    let err = verify(&verify_params(
        "merge_materials",
        &parent,
        &tampered_path,
        authorized(),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");

    // Change an equivalent material record's numeric parameter.
    let (mut child_doc, child_bin) = parse_glb_for_test(&artifact_bytes);
    child_doc["materials"][1]["pbrMetallicRoughness"]["roughnessFactor"] = json!(0.76);
    let tampered = encode_glb(&child_doc, Some(&child_bin));
    let tampered_path = dir.path().join("tampered-material.glb");
    fs::write(&tampered_path, &tampered).unwrap();
    let err = verify(&verify_params(
        "merge_materials",
        &parent,
        &tampered_path,
        authorized(),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");

    // Change a binary payload byte.
    let mut child_bin_tampered = child_bin.clone();
    child_bin_tampered[0] ^= 0xFF;
    let (child_doc, _) = parse_glb_for_test(&artifact_bytes);
    let tampered = encode_glb(&child_doc, Some(&child_bin_tampered));
    let tampered_path = dir.path().join("tampered-bin.glb");
    fs::write(&tampered_path, &tampered).unwrap();
    let err = verify(&verify_params(
        "merge_materials",
        &parent,
        &tampered_path,
        authorized(),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");

    // Wrong authorized group is rejected; verify recomputes from authorized params only.
    let err = verify(&verify_params(
        "merge_materials",
        &parent,
        &out,
        json!({"closed_asset": true, "merge_groups": [[0, 3]]}),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");

    // A whole-report input is rejected rather than trusted.
    let mut forged_report = report.clone();
    forged_report["mapping"]["material_index_map"] = json!([0, 1, 2, 3]);
    let err = verify(&verify_params(
        "merge_materials",
        &parent,
        &out,
        json!({
            "closed_asset": true,
            "merge_groups": [[1, 2]],
            "expected": forged_report
        }),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "INVALID_OPTION");

    // Non-strict copy: identical parent bytes do not contain the authorized merge.
    let same_path = dir.path().join("same-size.glb");
    fs::write(&same_path, fs::read(&parent).unwrap()).unwrap();
    let err = verify(&verify_params(
        "merge_materials",
        &parent,
        &same_path,
        authorized(),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");

    // Change the parent after deriving; verification must not accept a changed parent.
    let parent_after = fs::read(&parent).unwrap();
    let (mut changed_parent_doc, changed_bin) = parse_glb_for_test(&parent_after);
    changed_parent_doc["nodes"][0]["name"] = json!("root-changed");
    let changed_parent_bytes = encode_glb(&changed_parent_doc, Some(&changed_bin));
    fs::write(&parent, &changed_parent_bytes).unwrap();
    let err = verify(&verify_params(
        "merge_materials",
        &parent,
        &out,
        authorized(),
    ))
    .unwrap_err();
    assert_eq!(err.code(), "VERIFY_FAILED");
}
