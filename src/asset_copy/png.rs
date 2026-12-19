//! Strictly beneficial, lossless embedded PNG IDAT repacking.

use super::common::*;
use image::codecs::png::{CompressionType, FilterType, PngDecoder, PngEncoder};
use image::{ColorType, ExtendedColorType, ImageDecoder, ImageEncoder};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;

const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
const MAX_PNG_DIMENSION: u32 = 8192;
const MAX_PNG_PIXELS: u64 = 64 * 1024 * 1024;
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

#[derive(Debug, Clone)]
struct PngAnalysis {
    parsed: ParsedPng,
    color_name: &'static str,
    idat_before: usize,
    best_candidate_bytes: usize,
    best_candidate_idat: usize,
    raw_len: usize,
}

#[derive(Debug, Clone, Copy)]
struct BufferViewInfo {
    offset: usize,
    len: usize,
}

#[derive(Debug, Clone)]
struct RebuiltGlb {
    doc: Value,
    bin: Vec<u8>,
    layout: Vec<(usize, usize, usize)>,
}

pub(crate) fn allowed_derive_keys(obj: &Map<String, Value>) -> Result<()> {
    allowed_keys(
        obj,
        &["action", "kind", "parent", "out", "targets"],
        "params",
    )
}

pub(crate) fn allowed_verify_keys(obj: &Map<String, Value>) -> Result<()> {
    allowed_keys(
        obj,
        &["action", "kind", "parent", "artifact", "targets"],
        "params",
    )
}

pub(crate) struct VerifyOutput {
    pub(crate) checks: Value,
    pub(crate) measurements: Value,
    pub(crate) mapping: Value,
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
        if !kind.iter().all(|byte| byte.is_ascii_alphabetic()) {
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
            if interlace != 0 {
                "interlaced"
            } else {
                "png_compression_or_filter"
            },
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
            if idx != chunks.len() - 1 || !chunk.data.is_empty() {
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
        if !PNG_SAFE_ANCILLARY.contains(&kind) {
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
        _ => "unsupported",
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
                "decoded pixel bytes {} do not match IHDR channels {expected_len}",
                raw_pixels.len()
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
        let (decoded, decoded_ct, width, height) =
            decode_png_raw(&candidate, "composed PNG candidate")?;
        if decoded != raw_pixels
            || decoded_ct != expected_color
            || width != parsed.width
            || height != parsed.height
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
    let analysis = PngAnalysis {
        color_name: color_type_name(expected_color),
        parsed,
        idat_before,
        best_candidate_bytes: best_len,
        best_candidate_idat: best_idat,
        raw_len: raw_pixels.len(),
    };
    if best_png.len() < bytes.len() {
        Ok((analysis, Some(best_png)))
    } else {
        Ok((analysis, None))
    }
}

fn parse_buffer_views(doc: &Value, bin: &[u8]) -> Result<(Vec<BufferViewInfo>, usize)> {
    let buffers = object_array(doc, "buffers")?;
    if buffers.len() != 1 {
        return Err(Error::new(
            "UNSUPPORTED_GLB",
            "PNG repacking requires exactly one embedded GLB buffer",
            "Use a standard self-contained GLB with one BIN buffer.",
        ));
    }
    let buffer_obj = buffers[0].as_object().ok_or_else(|| {
        Error::new(
            "INVALID_GLB",
            "buffers[0] must be an object",
            "Pass a valid GLB 2.0 file.",
        )
    })?;
    if buffer_obj.get("uri").is_some_and(|value| !value.is_null()) {
        return Err(Error::new(
            "EXTERNAL_DEPENDENCY",
            "PNG repacking cannot rewrite an external buffer URI",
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
                "PNG repacking requires non-overlapping bufferViews.",
            ));
        }
    }
    Ok((views, byte_length))
}

fn collect_buffer_view_refs(value: &Value, path: &str, out: &mut BTreeMap<usize, Vec<String>>) {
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

fn signature_matches_png(data: &[u8]) -> bool {
    data.len() >= 8 && data[..8] == PNG_SIGNATURE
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

fn resolve_target_indices(doc: &Value, targets: Option<&[Value]>) -> Result<BTreeSet<usize>> {
    let images = object_array(doc, "images")?;
    let mut selected = BTreeSet::new();
    let Some(targets) = targets else {
        return Ok(selected);
    };
    for target in targets {
        let idx = match target {
            Value::Number(number) => {
                let idx = number.as_u64().unwrap() as usize;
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

#[derive(Debug, Clone)]
enum ImageData {
    Bytes(Vec<u8>),
    Empty,
}

fn embedded_image_bytes(
    doc: &Value,
    bin: &[u8],
    views: &[BufferViewInfo],
    image_idx: usize,
) -> Result<(Option<usize>, ImageData)> {
    let images = object_array(doc, "images")?;
    let obj = images
        .get(image_idx)
        .and_then(Value::as_object)
        .ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                "image entry must be an object",
                "Pass a valid GLB 2.0 file.",
            )
        })?;
    let view_idx = match obj.get("bufferView") {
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
    match view_idx {
        Some(idx) => {
            let view = &views[idx];
            Ok((
                Some(idx),
                ImageData::Bytes(bin[view.offset..view.offset + view.len].to_vec()),
            ))
        }
        None => Ok((None, ImageData::Empty)),
    }
}

fn is_embedded_png_image(obj: &Map<String, Value>, data: &[u8]) -> bool {
    let mime = obj.get("mimeType").and_then(Value::as_str);
    mime == Some("image/png") || (mime.is_none() && signature_matches_png(data))
}

#[derive(Debug, Clone)]
struct ImageOutcome {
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

fn image_status_json(outcome: &ImageOutcome, view_after: Option<(usize, usize)>) -> Value {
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
        let parsed = &analysis.parsed;
        obj.insert(
            "png".into(),
            json!({
                "width": parsed.width,
                "height": parsed.height,
                "bit_depth": parsed.bit_depth,
                "color_type": parsed.color_type,
                "color_type_name": analysis.color_name,
                "interlace": parsed.interlace,
                "chunks_before": parsed.chunks.len(),
                "idat_bytes_before": analysis.idat_before,
                "idat_bytes_after": if outcome.new_png.is_some() { Some(analysis.best_candidate_idat) } else { None },
                "preserved_chunks": parsed.preserved_chunks,
                "best_candidate_bytes": analysis.best_candidate_bytes,
                "decoded_pixel_bytes": analysis.raw_len,
                "decoded_pixels_equal": true,
                "hidden_rgb_preserved": true,
                "ihdr_preserved": true,
                "candidate_png_chunks_safe": true,
                "bytes_candidate": outcome.new_png.as_ref().map(|bytes| bytes.len())
            }),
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

fn rebuild_glb_buffer(
    doc: &Value,
    parent_bin: &[u8],
    views: &[BufferViewInfo],
    replacements: &BTreeMap<usize, Vec<u8>>,
) -> Result<RebuiltGlb> {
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
        new_offsets[idx] = new_bin.len();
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
        if let Some(buffer_obj) = buffers.first_mut().and_then(Value::as_object_mut) {
            buffer_obj.insert(
                "byteLength".into(),
                Value::Number((buffer_byte_length as u64).into()),
            );
        }
    }
    let layout = (0..views.len())
        .map(|idx| (idx, new_offsets[idx], new_lens[idx]))
        .collect();
    Ok(RebuiltGlb {
        doc: child_doc,
        bin: new_bin,
        layout,
    })
}

fn authorized_targets(
    doc: &Value,
    bin: &[u8],
    views: &[BufferViewInfo],
    targets: Option<&[Value]>,
) -> Result<(BTreeSet<usize>, Option<BTreeSet<usize>>)> {
    let images = object_array(doc, "images")?;
    let explicit = resolve_target_indices(doc, targets)?;
    if let Some(_values) = targets {
        let mut explicit_only = BTreeSet::new();
        for &idx in &explicit {
            let obj = images[idx].as_object().ok_or_else(|| {
                Error::new(
                    "INVALID_GLB",
                    "image entry must be an object",
                    "Pass a valid GLB 2.0 file.",
                )
            })?;
            let (view_idx, data) = embedded_image_bytes(doc, bin, views, idx)?;
            let data = match data {
                ImageData::Bytes(bytes) => bytes,
                ImageData::Empty => Vec::new(),
            };
            if view_idx.is_none() || !is_embedded_png_image(obj, &data) {
                return Err(Error::new(
                    "UNSUPPORTED_IMAGE",
                    format!("target image {idx} is not an embedded PNG"),
                    "Target only embedded 8-bit PNG images; leave JPEG and other formats untouched.",
                )
                .with_details(json!({
                    "image_index": idx,
                    "name": obj.get("name"),
                    "mime_type": obj.get("mimeType")
                })));
            }
            explicit_only.insert(idx);
        }
        Ok((explicit_only, Some(explicit)))
    } else {
        let mut all_png = BTreeSet::new();
        for (idx, image) in images.iter().enumerate() {
            let obj = image.as_object().ok_or_else(|| {
                Error::new(
                    "INVALID_GLB",
                    "image entry must be an object",
                    "Pass a valid GLB 2.0 file.",
                )
            })?;
            let (view_idx, data) = embedded_image_bytes(doc, bin, views, idx)?;
            let data = match data {
                ImageData::Bytes(bytes) => bytes,
                ImageData::Empty => Vec::new(),
            };
            if view_idx.is_some() && is_embedded_png_image(obj, &data) {
                all_png.insert(idx);
            }
        }
        Ok((all_png, None))
    }
}

pub(crate) fn derive(
    raw: &Map<String, Value>,
    parent_spec: &IdentitySpec,
    parent_path: &std::path::Path,
    parent_bytes: &[u8],
    out_str: &str,
) -> Result<(Value, Option<Vec<u8>>)> {
    let requested_targets = parse_png_targets(raw)?;
    let parent = parse_glb(parent_bytes, "parent GLB")?;
    validate_self_contained_glb(&parent, "parent GLB")?;
    if !parent.has_bin {
        return Err(Error::new(
            "INVALID_GLB",
            "repack_png parent GLB has no BIN chunk",
            "Use a self-contained GLB with an embedded BIN buffer.",
        ));
    }
    let (views, _) = parse_buffer_views(&parent.doc, &parent.bin)?;
    let images = object_array(&parent.doc, "images")?.to_vec();
    let (selected_default, explicit_targets) = authorized_targets(
        &parent.doc,
        &parent.bin,
        &views,
        requested_targets.as_deref(),
    )?;
    let mut refs = BTreeMap::new();
    collect_buffer_view_refs(&parent.doc, "", &mut refs);

    let mut outcomes: Vec<ImageOutcome> = Vec::new();
    let mut selected_indices = Vec::new();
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
        if obj.get("uri").is_some_and(|uri| !uri.is_null()) {
            return Err(Error::new(
                "EXTERNAL_DEPENDENCY",
                format!("image {image_idx} uses an external URI"),
                "Only embedded images with bufferView data are accepted.",
            ));
        }
        let (view_idx, data) = embedded_image_bytes(&parent.doc, &parent.bin, &views, image_idx)?;
        let bytes_before = view_idx.map(|idx| views[idx].len);
        let data = match data {
            ImageData::Bytes(bytes) => bytes,
            ImageData::Empty => Vec::new(),
        };
        let is_png = is_embedded_png_image(obj, &data);
        let explicitly_selected = explicit_targets
            .as_ref()
            .is_some_and(|targets| targets.contains(&image_idx));
        let selected = if explicit_targets.is_some() {
            explicitly_selected
        } else {
            selected_default.contains(&image_idx)
        };
        if explicitly_selected && !is_png {
            return Err(Error::new(
                "UNSUPPORTED_IMAGE",
                format!("target image {image_idx} is not an embedded PNG"),
                "Target only embedded 8-bit PNG images; leave JPEG or external images untouched.",
            )
            .with_details(json!({
                "image_index": image_idx,
                "name": name,
                "mime_type": mime_type
            })));
        }
        if !selected {
            outcomes.push(ImageOutcome {
                image_index: image_idx,
                name,
                mime_type,
                view_index: view_idx,
                status: if requested_targets.is_none() && !is_png {
                    "ignored"
                } else {
                    "unselected"
                },
                reason: Some(if requested_targets.is_none() && !is_png {
                    "not_png"
                } else {
                    "unselected"
                }),
                bytes_before,
                bytes_after: bytes_before,
                analysis: None,
                new_png: None,
            });
            continue;
        }
        let view_idx = view_idx.ok_or_else(|| {
            Error::new(
                "EXTERNAL_DEPENDENCY",
                format!("image {image_idx} has no embedded bufferView"),
                "Every image must be embedded through bufferView bytes.",
            )
        })?;
        let expected_ref = format!("images[{image_idx}].bufferView");
        let view_refs = refs.get(&view_idx).cloned().unwrap_or_default();
        if view_refs.len() != 1 || view_refs[0] != expected_ref {
            return Err(Error::new(
                "SHARED_BUFFER",
                format!(
                    "image {image_idx} bufferView {view_idx} is shared or has additional references: {view_refs:?}"
                ),
                "Reject shared bufferViews before replacing PNG bytes; one image must own its bufferView.",
            )
            .with_details(json!({
                "image_index": image_idx,
                "buffer_view": view_idx,
                "references": view_refs
            })));
        }
        let label = format!(
            "image {image_idx}{}",
            name.as_ref()
                .map(|name| format!(" ({name})"))
                .unwrap_or_default()
        );
        let (analysis, new_png) =
            analyze_and_recompress_png(&data, &label).map_err(|err| match err.details() {
                Some(details) if details.is_object() => {
                    let mut merged = details.as_object().unwrap().clone();
                    merged.insert("image_index".into(), json!(image_idx));
                    err.with_details(Value::Object(merged))
                }
                _ => err.with_details(json!({ "image_index": image_idx })),
            })?;
        let new_len = new_png.as_ref().map(|bytes| bytes.len());
        let status = if new_png.is_some() {
            "replaced"
        } else {
            "kept"
        };
        outcomes.push(ImageOutcome {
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

    let mut replacements: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
    for outcome in &outcomes {
        if outcome.status == "replaced" {
            replacements.insert(
                outcome.view_index.unwrap(),
                outcome.new_png.clone().unwrap(),
            );
        }
    }
    let params = json!({
        "kind": "repack_png",
        "targets": requested_targets
    });
    if selected_indices.is_empty() || replacements.is_empty() {
        let reason = if selected_indices.is_empty() {
            "no_png_images"
        } else {
            "no_png_improvement"
        };
        let image_reports: Vec<Value> = outcomes
            .iter()
            .map(|outcome| image_status_json(outcome, None))
            .collect();
        let report = json!({
            "schema": DERIVE_SCHEMA,
            "ok": true,
            "action": "derive",
            "kind": "repack_png",
            "status": "skipped",
            "reason": reason,
            "parent": file_summary(parent_spec, parent_path, parent_bytes.len()),
            "artifact": Value::Null,
            "params": params,
            "tool_versions": tool_versions(),
            "images": image_reports,
            "mapping": {
                "images": outcomes.iter().map(|outcome| json!({
                    "image_index": outcome.image_index,
                    "name": outcome.name,
                    "status": outcome.status,
                    "reason": outcome.reason,
                    "source_buffer_view": outcome.view_index
                })).collect::<Vec<_>>()
            },
            "measurements": {
                "parent_bytes": parent_bytes.len(),
                "artifact_bytes": Value::Null,
                "byte_delta": 0,
                "images_total": images.len(),
                "png_images_selected": selected_indices.len(),
                "images_replaced": 0,
                "images_kept": outcomes.iter().filter(|outcome| outcome.status == "kept").count()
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
    let rebuilt = rebuild_glb_buffer(&parent.doc, &parent.bin, &views, &replacements)?;
    let candidate = encode_glb(&rebuilt.doc, Some(&rebuilt.bin))?;
    let layout_map: BTreeMap<usize, (usize, usize)> = rebuilt
        .layout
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
    let png_before: usize = outcomes
        .iter()
        .filter(|outcome| outcome.status == "replaced")
        .filter_map(|outcome| outcome.bytes_before)
        .sum();
    let png_after: usize = outcomes
        .iter()
        .filter(|outcome| outcome.status == "replaced")
        .filter_map(|outcome| outcome.bytes_after)
        .sum();
    if candidate.len() >= parent_bytes.len() {
        let report = json!({
            "schema": DERIVE_SCHEMA,
            "ok": true,
            "action": "derive",
            "kind": "repack_png",
            "status": "skipped",
            "reason": "not_beneficial_file_size",
            "parent": file_summary(parent_spec, parent_path, parent_bytes.len()),
            "artifact": Value::Null,
            "params": params,
            "tool_versions": tool_versions(),
            "images": image_reports,
            "mapping": {
                "images": outcomes.iter().map(|outcome| json!({
                    "image_index": outcome.image_index,
                    "name": outcome.name,
                    "status": outcome.status,
                    "reason": outcome.reason,
                    "source_buffer_view": outcome.view_index,
                    "candidate_bytes_after": outcome.bytes_after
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
                "images_kept": outcomes.iter().filter(|outcome| outcome.status == "kept").count()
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
    let verified = verify_png_bytes(parent_bytes, &candidate, raw)?;
    let report = json!({
        "schema": DERIVE_SCHEMA,
        "ok": true,
        "action": "derive",
        "kind": "repack_png",
        "status": "applied",
        "reason": Value::Null,
        "parent": file_summary(parent_spec, parent_path, parent_bytes.len()),
        "artifact": { "path": out_str, "bytes": candidate.len() },
        "params": params,
        "tool_versions": tool_versions(),
        "images": image_reports,
        "mapping": verified.mapping,
        "measurements": {
            "parent_bytes": parent_bytes.len(),
            "artifact_bytes": candidate.len(),
            "byte_delta": candidate.len() as i64 - parent_bytes.len() as i64,
            "images_total": images.len(),
            "png_images_selected": selected_indices.len(),
            "images_replaced": outcomes.iter().filter(|outcome| outcome.status == "replaced").count(),
            "images_kept": outcomes.iter().filter(|outcome| outcome.status == "kept").count(),
            "replaced_png_bytes_before": png_before,
            "replaced_png_bytes_after": png_after,
            "replaced_png_byte_delta": png_after as i64 - png_before as i64,
            "buffer_views_total": views.len(),
            "buffer_view_offsets_changed": views.iter().enumerate().filter(|(idx, view)| layout_map[idx].0 != view.offset).count(),
            "buffer_view_lengths_changed": views.iter().enumerate().filter(|(idx, view)| layout_map[idx].1 != view.len).count()
        },
        "checks": verified.checks,
        "losses": {
            "pixel_lossless": true,
            "bit_depth_downgrade": false,
            "color_interpretation_lost": false,
            "removed_safe_chunks": [],
            "removed_unsafe_chunks": [],
            "notes": "Only IDAT zlib payload was recompressed with the image crate at the original 8-bit color type and dimensions; IHDR and safe ancillary chunks were preserved byte-for-byte. Byte compression does not change image count or maximum edge pixel budgets."
        }
    });
    Ok((report, Some(candidate)))
}

fn normalize_doc_for_png_compare(doc: &Value) -> Result<Value> {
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

fn payload_slice<'a>(bin: &'a [u8], view: &BufferViewInfo, label: &str) -> Result<&'a [u8]> {
    bin.get(view.offset..view.offset + view.len).ok_or_else(|| {
        Error::new(
            "VERIFY_FAILED",
            format!("{label} bufferView payload is out of bounds"),
            "Artifact GLB buffer layout is invalid.",
        )
    })
}

pub(crate) fn verify_png_bytes(
    parent_bytes: &[u8],
    artifact_bytes: &[u8],
    raw: &Map<String, Value>,
) -> Result<VerifyOutput> {
    let requested_targets = parse_png_targets(raw)?;
    let parent = parse_glb(parent_bytes, "parent GLB")?;
    let artifact = parse_glb(artifact_bytes, "artifact GLB")?;
    validate_self_contained_glb(&parent, "parent GLB")?;
    validate_self_contained_glb(&artifact, "artifact GLB")?;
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
            "Verify a valid self-contained parent GLB.",
        )
    })?;
    let (artifact_views, _) = parse_buffer_views(&artifact.doc, &artifact.bin).map_err(|err| {
        Error::new(
            "VERIFY_FAILED",
            format!("artifact GLB buffer layout invalid: {}", err.message()),
            "Re-derive the artifact with an embedded GLB.",
        )
    })?;
    if parent_views.len() != artifact_views.len() {
        return Err(Error::new(
            "VERIFY_FAILED",
            "repack_png changed bufferView count",
            "Only payload bytes and buffer layout offsets/lengths may change.",
        ));
    }
    let parent_norm = normalize_doc_for_png_compare(&parent.doc)?;
    let artifact_norm = normalize_doc_for_png_compare(&artifact.doc)?;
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
        if !view.offset.is_multiple_of(4) {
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
        .and_then(|buffers| buffers.get(0))
        .and_then(|buffer| buffer.get("byteLength"))
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            Error::new(
                "VERIFY_FAILED",
                "artifact buffers[0].byteLength missing",
                "Re-derive the artifact.",
            )
        })? as usize;
    if artifact.bin.len() < artifact_buffer || artifact.bin.len() - artifact_buffer >= 4 {
        return Err(Error::new(
            "VERIFY_FAILED",
            "artifact BIN chunk padding length is invalid",
            "Re-derive the artifact.",
        ));
    }
    if artifact.bin[artifact_buffer..]
        .iter()
        .any(|byte| *byte != 0)
    {
        return Err(Error::new(
            "VERIFY_FAILED",
            "artifact BIN chunk padding is not zero",
            "Re-derive the artifact.",
        ));
    }
    let parent_refs = {
        let mut refs = BTreeMap::new();
        collect_buffer_view_refs(&parent.doc, "", &mut refs);
        refs
    };
    let artifact_refs = {
        let mut refs = BTreeMap::new();
        collect_buffer_view_refs(&artifact.doc, "", &mut refs);
        refs
    };
    let (authorized_png, explicit_targets) = authorized_targets(
        &parent.doc,
        &parent.bin,
        &parent_views,
        requested_targets.as_deref(),
    )?;
    let authorized_all_png = explicit_targets.is_none();
    let mut changed_images: Vec<Value> = Vec::new();
    let mut changed_views: BTreeMap<usize, Value> = BTreeMap::new();
    let mut unchanged_payloads_checked = 0usize;
    let mut png_before_total = 0usize;
    let mut png_after_total = 0usize;
    for view_idx in 0..parent_views.len() {
        let parent_view = &parent_views[view_idx];
        let artifact_view = &artifact_views[view_idx];
        let parent_payload = payload_slice(&parent.bin, parent_view, "parent")?;
        let artifact_payload = payload_slice(&artifact.bin, artifact_view, "artifact")?;
        if parent_payload == artifact_payload && parent_view.len == artifact_view.len {
            if parent_refs.get(&view_idx) != artifact_refs.get(&view_idx) {
                return Err(Error::new(
                    "VERIFY_FAILED",
                    format!("bufferView {view_idx} references changed"),
                    "BufferView reference indices must not change.",
                ));
            }
            unchanged_payloads_checked += 1;
            continue;
        }
        if !(artifact_payload.len() < parent_payload.len()) {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("changed PNG bufferView {view_idx} is not strictly smaller"),
                "Only strictly beneficial PNG repack replacements may be published.",
            ));
        }
        let images = object_array(&parent.doc, "images")?;
        let matching_images: Vec<usize> = images
            .iter()
            .enumerate()
            .filter(|(_, image)| {
                image.get("bufferView").and_then(Value::as_u64) == Some(view_idx as u64)
            })
            .map(|(idx, _)| idx)
            .collect();
        if matching_images.len() != 1 {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!(
                    "changed bufferView {view_idx} does not belong to exactly one embedded image"
                ),
                "Only one-image bufferViews may be replaced.",
            ));
        }
        let image_index = matching_images[0];
        if authorized_all_png {
            if !authorized_png.contains(&image_index) {
                return Err(Error::new(
                    "VERIFY_FAILED",
                    format!("changed image {image_index} is not an authorized embedded PNG"),
                    "Only authorized embedded PNG images may change.",
                ));
            }
        } else if !authorized_png.contains(&image_index) {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("changed image {image_index} is not in authorized targets"),
                "Wrong target: verify only accepts changes to the authorized image targets.",
            ));
        }
        let image_obj = images[image_index].as_object().ok_or_else(|| {
            Error::new(
                "INVALID_GLB",
                "image entry must be an object",
                "Pass a valid GLB 2.0 file.",
            )
        })?;
        if !is_embedded_png_image(image_obj, parent_payload) {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("changed image {image_index} is not an embedded PNG"),
                "Only supported PNG image payloads may be replaced.",
            ));
        }
        let expected_ref = format!("images[{image_index}].bufferView");
        let parent_view_refs = parent_refs.get(&view_idx).cloned().unwrap_or_default();
        let artifact_view_refs = artifact_refs.get(&view_idx).cloned().unwrap_or_default();
        if parent_view_refs != vec![expected_ref.clone()]
            || artifact_view_refs != vec![expected_ref]
        {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("bufferView {view_idx} is shared or referenced differently"),
                "PNG bufferViews must have exactly one unchanged image reference.",
            ));
        }
        let parent_parsed = parse_png(parent_payload, &format!("parent image {image_index}"))
            .map_err(|err| {
                Error::new(
                    "VERIFY_FAILED",
                    format!("parent PNG invalid: {}", err.message()),
                    "Verify against a valid embedded PNG parent.",
                )
            })?;
        let artifact_parsed = parse_png(artifact_payload, &format!("artifact image {image_index}"))
            .map_err(|err| {
                Error::new(
                    "VERIFY_FAILED",
                    format!("artifact PNG invalid: {}", err.message()),
                    "Re-derive the artifact with a supported PNG.",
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
            .filter(|chunk| {
                chunk.kind != *b"IHDR" && chunk.kind != *b"IDAT" && chunk.kind != *b"IEND"
            })
            .map(|chunk| &chunk.raw)
            .collect();
        let artifact_safe: Vec<&Vec<u8>> = artifact_parsed
            .chunks
            .iter()
            .filter(|chunk| {
                chunk.kind != *b"IHDR" && chunk.kind != *b"IDAT" && chunk.kind != *b"IEND"
            })
            .map(|chunk| &chunk.raw)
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
                    "Verify against a valid embedded PNG parent.",
                )
            })?;
        let (artifact_raw, artifact_ct, aw, ah) = decode_png_raw(artifact_payload, "artifact PNG")
            .map_err(|err| {
                Error::new(
                    "VERIFY_FAILED",
                    format!("artifact PNG decode failed: {}", err.message()),
                    "Re-derive the artifact with a supported PNG.",
                )
            })?;
        if parent_raw != artifact_raw || parent_ct != artifact_ct || pw != aw || ph != ah {
            return Err(Error::new(
                "VERIFY_FAILED",
                format!("PNG decoded pixels/channels differ for bufferView {view_idx}"),
                "Lossless PNG repacking must preserve every decoded channel byte including hidden RGB under alpha zero.",
            ));
        }
        png_before_total += parent_payload.len();
        png_after_total += artifact_payload.len();
        let image_name = images[image_index]
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string);
        let entry = json!({
            "image_index": image_index,
            "name": image_name,
            "source_buffer_view": view_idx,
            "bytes_before": parent_payload.len(),
            "bytes_after": artifact_payload.len(),
            "byte_delta": artifact_payload.len() as i64 - parent_payload.len() as i64,
            "old_byte_offset": parent_view.offset,
            "old_byte_length": parent_view.len,
            "new_byte_offset": artifact_view.offset,
            "new_byte_length": artifact_view.len,
            "decoded_pixels_equal_all_channels": true,
            "ihdr_preserved": true,
            "safe_chunks_preserved": true,
            "png": {
                "width": parent_parsed.width,
                "height": parent_parsed.height,
                "bit_depth": parent_parsed.bit_depth,
                "color_type": parent_parsed.color_type,
                "preserved_chunks": parent_parsed.preserved_chunks
            }
        });
        changed_views.insert(view_idx, entry.clone());
        changed_images.push(entry);
    }
    if changed_images.is_empty() {
        return Err(Error::new(
            "VERIFY_FAILED",
            "artifact did not replace any PNG payload; no strict PNG improvement exists",
            "Only strictly beneficial PNG replacements may be published.",
        ));
    }
    if !(artifact_bytes.len() < parent_bytes.len()) {
        return Err(Error::new(
            "VERIFY_FAILED",
            "repacked GLB is not strictly smaller than parent",
            "Do not report non-beneficial PNG repacking as applied.",
        ));
    }
    let layout_views: Vec<Value> = (0..artifact_views.len())
        .map(|idx| {
            json!({
                "buffer_view": idx,
                "parent_byte_offset": parent_views[idx].offset,
                "parent_byte_length": parent_views[idx].len,
                "artifact_byte_offset": artifact_views[idx].offset,
                "artifact_byte_length": artifact_views[idx].len,
                "payload_replaced": changed_views.contains_key(&idx)
            })
        })
        .collect();
    let checks = json!({
        "raw_glb_valid": true,
        "embedded_self_contained": true,
        "extension_free": true,
        "only_allowed_buffer_layout_and_png_payload_changes": true,
        "buffer_view_references_unchanged": true,
        "unchanged_payloads_identical": true,
        "png_ihdr_preserved": true,
        "png_safe_ancillary_chunks_preserved": true,
        "png_decoded_pixels_equal_all_channels": true,
        "png_hidden_rgb_preserved": true,
        "png_strictly_smaller": true,
        "authorized_targets_only": true,
        "buffer_view_alignment_4": true,
        "views_valid_and_non_overlapping": true,
        "output_smaller": true
    });
    let measurements = json!({
        "parent_bytes": parent_bytes.len(),
        "artifact_bytes": artifact_bytes.len(),
        "byte_delta": artifact_bytes.len() as i64 - parent_bytes.len() as i64,
        "buffer_views_total": artifact_views.len(),
        "replaced_images": changed_images.len(),
        "replaced_png_bytes_before": png_before_total,
        "replaced_png_bytes_after": png_after_total,
        "unchanged_payloads_checked": unchanged_payloads_checked,
        "images": changed_images
    });
    Ok(VerifyOutput {
        checks,
        measurements,
        mapping: json!({
            "images": changed_views.values().cloned().collect::<Vec<_>>(),
            "buffer_views": layout_views
        }),
    })
}
