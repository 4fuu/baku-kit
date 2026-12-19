use image::codecs::png::PngDecoder;
use image::{DynamicImage, ImageDecoder, ImageFormat};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Cursor;
use std::path::Path;

const MAX_CHANNEL_ERROR: u8 = 2;
const PIXEL_CENTER_TOLERANCE: f64 = 1e-6;

#[derive(Clone, Copy)]
struct PngHeader {
    width: u32,
    height: u32,
    bit_depth: u8,
    color_type: u8,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BaseKind {
    Constant,
    ImageTexture,
}

struct SlotSpec {
    material: String,
    kind: BaseKind,
    image: Option<String>,
    source_uv: Option<String>,
    default_linear: Option<[f64; 3]>,
}

struct SourceSpec {
    file_path: String,
    material: String,
    image: String,
    source_uv: String,
}

struct SourceImage {
    width: usize,
    height: usize,
    rgb: Vec<u8>,
    depth: u64,
}

struct CoverageLayout {
    group_islands: BTreeMap<usize, u64>,
    island_slots: BTreeMap<u64, BTreeSet<u64>>,
}

impl SourceImage {
    fn nearest_repeat(&self, u: f64, v: f64) -> [u8; 3] {
        let uu = u.rem_euclid(1.0);
        let vv = v.rem_euclid(1.0);
        let sx = ((uu * self.width as f64).floor() as usize).min(self.width - 1);
        let sy = ((vv * self.height as f64).floor() as usize).min(self.height - 1);
        let row = self.height - 1 - sy;
        let offset = (row * self.width + sx) * 3;
        [self.rgb[offset], self.rgb[offset + 1], self.rgb[offset + 2]]
    }
}

pub fn verify_basecolor(
    report: &serde_json::Value,
    png: &std::path::Path,
    sources: &std::collections::BTreeMap<String, std::path::PathBuf>,
) -> Result<serde_json::Value, String> {
    let output = object_field(report, "output", "report")?;
    let report_width = required_u64(output, "width", "report.output")?;
    let report_height = required_u64(output, "height", "report.output")?;
    let report_bit_depth = required_u64(output, "bit_depth", "report.output")?;
    let encoding = required_str(output, "encoding", "report.output")?;
    if report_bit_depth != 8 {
        return Err(format!(
            "report.output.bit_depth is {report_bit_depth}, expected 8"
        ));
    }
    if encoding != "srgb" {
        return Err(format!(
            "report.output.encoding is '{encoding}', expected 'srgb'"
        ));
    }
    if let Some(alpha) = output.get("alpha") {
        if alpha.as_str() != Some("opaque") {
            return Err(format!("report.output.alpha is {alpha}, expected 'opaque'"));
        }
    }
    if let Some(range) = output.get("out_of_range") {
        if range.as_str() != Some("clamp_linear_0_1") {
            return Err(format!(
                "report.output.out_of_range is {range}, expected 'clamp_linear_0_1'"
            ));
        }
    }

    let resolution = report
        .pointer("/target_uv/resolution")
        .and_then(Value::as_u64)
        .ok_or_else(|| "report.target_uv.resolution must be a nonnegative integer".to_string())?;
    let (header, decoded) = read_png(png, "base-color PNG")?;
    if header.bit_depth != 8 || header.color_type != 6 {
        return Err(format!(
            "base-color PNG raw IHDR must be 8-bit RGBA (bit depth 8, color type 6), got bit depth {}, color type {} ({})",
            header.bit_depth,
            header.color_type,
            png_color_type_name(header.color_type)
        ));
    }
    let width = header.width;
    let height = header.height;
    if u64::from(width) != report_width || u64::from(height) != report_height {
        return Err(format!(
            "base-color PNG dimensions {width}x{height} do not match report.output {report_width}x{report_height}"
        ));
    }
    if resolution == 0 || resolution != u64::from(width) || resolution != u64::from(height) {
        return Err(format!(
            "report.target_uv.resolution is {resolution}, but base-color PNG is {width}x{height}"
        ));
    }
    let rgba = decoded.into_rgba8();
    let pixels = rgba.as_raw();

    let materials = object_field(report, "materials", "report")?;
    let slots = parse_slots(materials)?;

    let mut source_specs = BTreeMap::new();
    let mut decoded_sources = BTreeMap::new();
    if let Some(value) = materials.get("source_images") {
        let source_images = value
            .as_array()
            .ok_or_else(|| "report.materials.source_images must be an array".to_string())?;
        for (index, value) in source_images.iter().enumerate() {
            let context = format!("report.materials.source_images[{index}]");
            let entry = value
                .as_object()
                .ok_or_else(|| format!("{context} must be an object"))?;
            let slot = required_u64(entry, "slot", &context)?;
            let material = required_str(entry, "material", &context)?;
            let image = required_str(entry, "image", &context)?;
            let source_uv = required_str(entry, "source_uv", &context)?;
            let file_path = required_str(entry, "file_path", &context)?;
            if file_path.is_empty() {
                return Err(format!("{context}.file_path must not be empty"));
            }
            let sampling = entry
                .get("sampling")
                .ok_or_else(|| format!("{context}.sampling is missing"))?;
            validate_nearest_repeat(sampling, &format!("{context}.sampling"))?;
            if let Some(value) = entry.get("file_format") {
                if !value
                    .as_str()
                    .is_some_and(|format| format.eq_ignore_ascii_case("PNG"))
                {
                    return Err(format!("{context}.file_format is not PNG: {value}"));
                }
            }
            if let Some(value) = entry.get("colorspace") {
                if value.as_str() != Some("sRGB") {
                    return Err(format!("{context}.colorspace is not sRGB: {value}"));
                }
            }
            if let Some(value) = entry.get("verified_after_bake") {
                if value != &Value::Bool(true) {
                    return Err(format!(
                        "{context}.verified_after_bake is not true: {value}"
                    ));
                }
            }
            let mapped = sources.get(file_path).ok_or_else(|| {
                format!("{context} file_path '{file_path}' has no authorized frozen source mapping")
            })?;
            let declared_depth = entry.get("depth").and_then(Value::as_u64);
            if !decoded_sources.contains_key(file_path) {
                let label = format!("source image '{file_path}'");
                let (header, source_image) = read_png(mapped.as_path(), &label)?;
                if header.bit_depth != 8 {
                    return Err(format!(
                        "{label} raw IHDR bit depth must be 8, got {}",
                        header.bit_depth
                    ));
                }
                let (actual_depth, rgb) = match header.color_type {
                    2 => (24u64, source_image.into_rgb8().into_raw()),
                    6 => {
                        let rgba = source_image.into_rgba8();
                        let mut rgb =
                            Vec::with_capacity(header.width as usize * header.height as usize * 3);
                        for pixel in rgba.pixels() {
                            rgb.extend_from_slice(&[pixel[0], pixel[1], pixel[2]]);
                        }
                        (32u64, rgb)
                    }
                    other => {
                        return Err(format!(
                            "{label} raw IHDR color type {other} ({}) is not native RGB (2) or RGBA (6)",
                            png_color_type_name(other)
                        ))
                    }
                };
                decoded_sources.insert(
                    file_path.to_string(),
                    SourceImage {
                        width: header.width as usize,
                        height: header.height as usize,
                        rgb,
                        depth: actual_depth,
                    },
                );
            }
            let source = &decoded_sources[file_path];
            if let Some(expected_depth) = declared_depth {
                if expected_depth != source.depth {
                    return Err(format!(
                        "{context}.depth is {expected_depth}, but the source PNG is {}-bit",
                        source.depth
                    ));
                }
            }
            if source_specs
                .insert(
                    slot,
                    SourceSpec {
                        file_path: file_path.to_string(),
                        material: material.to_string(),
                        image: image.to_string(),
                        source_uv: source_uv.to_string(),
                    },
                )
                .is_some()
            {
                return Err(format!("{context} duplicates source image slot {slot}"));
            }
        }
    }

    for (slot, source) in &source_specs {
        let slot_spec = slots.get(slot).ok_or_else(|| {
            format!("source image slot {slot} is missing from report.materials.slots")
        })?;
        if slot_spec.kind != BaseKind::ImageTexture {
            return Err(format!(
                "source image slot {slot} corresponds to non-image slot kind"
            ));
        }
        if slot_spec.material != source.material {
            return Err(format!(
                "source image slot {slot} material '{}' does not match slot material '{}'",
                source.material, slot_spec.material
            ));
        }
        if slot_spec.image.as_deref() != Some(source.image.as_str()) {
            return Err(format!(
                "source image slot {slot} image '{}' does not match slot image",
                source.image
            ));
        }
        if slot_spec.source_uv.as_deref() != Some(source.source_uv.as_str()) {
            return Err(format!(
                "source image slot {slot} source_uv '{}' does not match slot source_uv",
                source.source_uv
            ));
        }
        if !decoded_sources.contains_key(&source.file_path) {
            return Err(format!(
                "source image slot {slot} has no decoded authorized source"
            ));
        }
    }
    for (slot, spec) in &slots {
        if spec.kind == BaseKind::ImageTexture && !source_specs.contains_key(slot) {
            return Err(format!(
                "image_texture slot {slot} is missing a matching source_images entry"
            ));
        }
    }

    let coverage = report
        .pointer("/target_uv/coverage")
        .ok_or_else(|| "report.target_uv.coverage is missing".to_string())?;
    let groups = coverage
        .get("groups")
        .ok_or_else(|| "report.target_uv.coverage.groups is missing".to_string())?
        .as_array()
        .ok_or_else(|| "report.target_uv.coverage.groups must be an array".to_string())?;
    if groups.is_empty() {
        return Err("report.target_uv.coverage.groups is empty".to_string());
    }
    if let Some(cov_resolution) = coverage.get("resolution") {
        if cov_resolution.as_u64() != Some(resolution) {
            return Err(format!(
                "report.target_uv.coverage.resolution is {cov_resolution}, expected {resolution}"
            ));
        }
    }
    let layout = parse_coverage_layout(coverage, groups.len(), &slots)?;
    if let Some(declared_islands) = coverage
        .pointer("/totals/island_count")
        .and_then(Value::as_u64)
    {
        if declared_islands != layout.island_slots.len() as u64 {
            return Err(format!(
                "report.target_uv.coverage.totals.island_count is {declared_islands}, but coverage.islands lists {} islands",
                layout.island_slots.len()
            ));
        }
    }
    let declared_total = coverage
        .pointer("/totals/verification_sample_count")
        .and_then(Value::as_u64);
    let declared_groups = coverage
        .pointer("/totals/group_count")
        .and_then(Value::as_u64);

    let mut group_results = Vec::with_capacity(groups.len());
    let mut total_samples = 0usize;
    let mut max_error = 0u8;
    let mut min_pixel = [u32::MAX, u32::MAX];
    let mut max_pixel = [0u32, 0u32];
    let mut seen_pixels = BTreeMap::<(u32, u32), (u64, u64)>::new();
    let mut seen_group_pairs = BTreeSet::new();

    for (group_index, group_value) in groups.iter().enumerate() {
        let group_context = format!("report.target_uv.coverage.groups[{group_index}]");
        let group = group_value
            .as_object()
            .ok_or_else(|| format!("{group_context} must be an object"))?;
        let island = required_u64(group, "island", &group_context)?;
        let slot = required_u64(group, "slot", &group_context)?;
        let metadata_island = layout
            .group_islands
            .get(&group_index)
            .copied()
            .ok_or_else(|| {
                format!("{group_context} is not referenced by coverage.islands[].groups")
            })?;
        if island != metadata_island {
            return Err(format!(
                "{group_context} island {island} does not match coverage.islands[].groups reference to island {metadata_island}"
            ));
        }
        let island_metadata_slots = layout.island_slots.get(&island).ok_or_else(|| {
            format!("{group_context} island {island} is missing from coverage.islands[]")
        })?;
        if !island_metadata_slots.contains(&slot) {
            return Err(format!(
                "{group_context} slot {slot} is not listed for island {island} in coverage.islands[].slots"
            ));
        }
        if !seen_group_pairs.insert((island, slot)) {
            return Err(format!(
                "{group_context} duplicates coverage group (island {island}, slot {slot})"
            ));
        }
        let samples_value = group.get("verification_samples").ok_or_else(|| {
            format!(
                "{group_context} (island {island}, slot {slot}) is missing verification_samples"
            )
        })?;
        let samples = samples_value.as_array().ok_or_else(|| {
            format!(
                "{group_context} (island {island}, slot {slot}) verification_samples must be an array"
            )
        })?;
        if samples.is_empty() {
            return Err(format!(
                "{group_context} (island {island}, slot {slot}) has no verification_samples"
            ));
        }
        if let Some(displayed) = group.get("samples_displayed").and_then(Value::as_u64) {
            if displayed != samples.len() as u64 {
                return Err(format!(
                    "{group_context} samples_displayed is {displayed}, but {} verification_samples are present",
                    samples.len()
                ));
            }
        }
        if let Some(selected) = group
            .get("verification_sampling")
            .and_then(Value::as_object)
            .and_then(|sampling| sampling.get("selected_samples"))
            .and_then(Value::as_u64)
        {
            if selected != samples.len() as u64 {
                return Err(format!(
                    "{group_context} selected_samples is {selected}, but {} verification_samples are present",
                    samples.len()
                ));
            }
        }
        if let (Some(strict), Some(max)) = (
            group.get("strict_center_pixels").and_then(Value::as_u64),
            group
                .get("verification_sampling")
                .and_then(Value::as_object)
                .and_then(|sampling| sampling.get("max_samples_per_group"))
                .and_then(Value::as_u64),
        ) {
            let expected_samples = strict.min(max);
            if samples.len() as u64 != expected_samples {
                return Err(format!(
                    "{group_context} has {} verification_samples, expected {expected_samples}",
                    samples.len()
                ));
            }
        }
        let slot_spec = slots.get(&slot).ok_or_else(|| {
            format!("{group_context} references slot {slot} missing from report.materials.slots")
        })?;

        let mut group_max_error = 0u8;
        for (sample_index, sample_value) in samples.iter().enumerate() {
            let sample_context = format!("{group_context}.verification_samples[{sample_index}]");
            let sample = sample_value
                .as_object()
                .ok_or_else(|| format!("{sample_context} must be an object"))?;
            let sample_island = required_u64(sample, "island", &sample_context)?;
            let sample_slot = required_u64(sample, "slot", &sample_context)?;
            if sample_island != island || sample_slot != slot {
                return Err(format!(
                    "{sample_context} correspondence mismatch: expected island {island} slot {slot}, got island {sample_island} slot {sample_slot}"
                ));
            }
            let material = required_str(sample, "material", &sample_context)?;
            if material != slot_spec.material {
                return Err(format!(
                    "{sample_context} material '{material}' does not match slot material '{}'",
                    slot_spec.material
                ));
            }
            let kind = required_str(sample, "base_color_kind", &sample_context)?;
            let expected_kind = match slot_spec.kind {
                BaseKind::Constant => "constant",
                BaseKind::ImageTexture => "image_texture",
            };
            if kind != expected_kind {
                return Err(format!(
                    "{sample_context} base_color_kind '{kind}' does not match slot kind '{expected_kind}'"
                ));
            }
            let pixel = parse_pixel(sample.get("pixel"), &format!("{sample_context}.pixel"))?;
            if u64::from(pixel[0]) >= report_width || u64::from(pixel[1]) >= report_height {
                return Err(format!(
                    "{sample_context} pixel {:?} is outside {report_width}x{report_height}",
                    pixel
                ));
            }
            let target_uv = parse_uv(
                sample.get("target_uv"),
                &format!("{sample_context}.target_uv"),
            )?;
            let expected_u = (f64::from(pixel[0]) + 0.5) / resolution as f64;
            let expected_v = (f64::from(pixel[1]) + 0.5) / resolution as f64;
            if (target_uv.0 - expected_u).abs() > PIXEL_CENTER_TOLERANCE
                || (target_uv.1 - expected_v).abs() > PIXEL_CENTER_TOLERANCE
            {
                return Err(format!(
                    "{sample_context} target_uv {target_uv:?} does not match pixel center ({expected_u}, {expected_v}) for pixel {pixel:?}"
                ));
            }
            if let Some((owner_island, owner_slot)) =
                seen_pixels.insert((pixel[0], pixel[1]), (island, slot))
            {
                return Err(format!(
                    "{sample_context} (island {island}, slot {slot}) reuses strict interior pixel {pixel:?} already verified for island {owner_island} slot {owner_slot}"
                ));
            }
            let expected = match slot_spec.kind {
                BaseKind::Constant => {
                    for field in ["image", "source_uv", "source_uv_layer"] {
                        if sample.get(field).is_some_and(|value| !value.is_null()) {
                            return Err(format!(
                                "{sample_context} constant sample unexpectedly has non-null {field}"
                            ));
                        }
                    }
                    let linear =
                        parse_constant_linear(sample.get("constant_linear"), &sample_context)?;
                    if let Some(default) = slot_spec.default_linear {
                        if linear
                            .iter()
                            .zip(default.iter())
                            .any(|(reported, slot)| (reported - slot).abs() > 1e-6)
                        {
                            return Err(format!(
                                "{sample_context} constant_linear {linear:?} does not match slot default {default:?}"
                            ));
                        }
                    }
                    linear_to_srgb8(linear)
                }
                BaseKind::ImageTexture => {
                    if sample
                        .get("constant_linear")
                        .is_some_and(|value| !value.is_null())
                    {
                        return Err(format!(
                            "{sample_context} image_texture sample unexpectedly has constant_linear"
                        ));
                    }
                    let image = required_str(sample, "image", &sample_context)?;
                    if slot_spec.image.as_deref() != Some(image) {
                        return Err(format!(
                            "{sample_context} image '{image}' does not match slot image"
                        ));
                    }
                    let layer = required_str(sample, "source_uv_layer", &sample_context)?;
                    if slot_spec.source_uv.as_deref() != Some(layer) {
                        return Err(format!(
                            "{sample_context} source_uv_layer '{layer}' does not match slot source_uv"
                        ));
                    }
                    let (u, v) = parse_uv(
                        sample.get("source_uv"),
                        &format!("{sample_context}.source_uv"),
                    )?;
                    let source = source_specs.get(&slot).ok_or_else(|| {
                        format!("{sample_context} slot {slot} has no source_images entry")
                    })?;
                    decoded_sources
                        .get(&source.file_path)
                        .ok_or_else(|| {
                            format!(
                                "{sample_context} source '{}' was not decoded",
                                source.file_path
                            )
                        })?
                        .nearest_repeat(u, v)
                }
            };

            let row = height as usize - 1 - pixel[1] as usize;
            let offset = (row * width as usize + pixel[0] as usize) * 4;
            let actual = [
                pixels[offset],
                pixels[offset + 1],
                pixels[offset + 2],
                pixels[offset + 3],
            ];
            if actual[3] != 255 {
                return Err(format!(
                    "{sample_context} (island {island}, slot {slot}) pixel {:?} alpha is {}, expected 255",
                    pixel, actual[3]
                ));
            }
            let error = (0..3)
                .map(|channel| actual[channel].abs_diff(expected[channel]))
                .max()
                .unwrap_or(0);
            if error > MAX_CHANNEL_ERROR {
                return Err(format!(
                    "{sample_context} (island {island}, slot {slot}) color mismatch at pixel {:?}: expected RGB {:?}, got RGB {:?}, channel error {error} exceeds {MAX_CHANNEL_ERROR}",
                    pixel,
                    expected,
                    [actual[0], actual[1], actual[2]]
                ));
            }
            group_max_error = group_max_error.max(error);
            max_error = max_error.max(error);
            min_pixel[0] = min_pixel[0].min(pixel[0]);
            min_pixel[1] = min_pixel[1].min(pixel[1]);
            max_pixel[0] = max_pixel[0].max(pixel[0]);
            max_pixel[1] = max_pixel[1].max(pixel[1]);
        }
        total_samples += samples.len();
        group_results.push(json!({
            "island": island,
            "slot": slot,
            "sample_count": samples.len(),
            "max_channel_error": group_max_error,
        }));
    }

    if let Some(declared) = declared_total {
        if declared != total_samples as u64 {
            return Err(format!(
                "report target_uv.coverage.totals.verification_sample_count is {declared}, but {total_samples} verification_samples were checked"
            ));
        }
    }
    if let Some(declared) = declared_groups {
        if declared != groups.len() as u64 {
            return Err(format!(
                "report target_uv.coverage.totals.group_count is {declared}, but {} groups were checked",
                groups.len()
            ));
        }
    }

    Ok(json!({
        "scope": "groups[].verification_samples",
        "full_image_color_verified": false,
        "note": "checks the stratified per-group verification_samples only; other pixels are not color-verified",
        "pixel_bounds": {
            "min": [min_pixel[0], min_pixel[1]],
            "max": [max_pixel[0], max_pixel[1]],
        },
        "group_count": groups.len(),
        "sample_count": total_samples,
        "groups": group_results,
        "max_channel_error": max_error,
        "max_channel_error_tolerance": MAX_CHANNEL_ERROR,
        "png": {
            "format": "PNG",
            "width": width,
            "height": height,
            "bit_depth": 8,
            "color_type": "RGBA",
        },
    }))
}

fn parse_coverage_layout(
    coverage: &Value,
    group_count: usize,
    slots: &BTreeMap<u64, SlotSpec>,
) -> Result<CoverageLayout, String> {
    let islands = coverage
        .get("islands")
        .ok_or_else(|| "report.target_uv.coverage.islands is missing".to_string())?
        .as_array()
        .ok_or_else(|| "report.target_uv.coverage.islands must be an array".to_string())?;
    if islands.is_empty() {
        return Err("report.target_uv.coverage.islands is empty".to_string());
    }
    let mut group_islands = BTreeMap::new();
    let mut island_slots = BTreeMap::new();
    for (position, value) in islands.iter().enumerate() {
        let context = format!("report.target_uv.coverage.islands[{position}]");
        let entry = value
            .as_object()
            .ok_or_else(|| format!("{context} must be an object"))?;
        let index = required_u64(entry, "index", &context)?;
        if island_slots.contains_key(&index) {
            return Err(format!("{context} duplicates island index {index}"));
        }
        let slots_array = entry
            .get("slots")
            .ok_or_else(|| format!("{context}.slots is missing"))?
            .as_array()
            .ok_or_else(|| format!("{context}.slots must be an array"))?;
        if slots_array.is_empty() {
            return Err(format!("{context}.slots is empty"));
        }
        let mut slot_ids = BTreeSet::new();
        for (slot_position, value) in slots_array.iter().enumerate() {
            let slot = value.as_u64().ok_or_else(|| {
                format!("{context}.slots[{slot_position}] must be a nonnegative integer")
            })?;
            if !slot_ids.insert(slot) {
                return Err(format!("{context}.slots duplicates slot {slot}"));
            }
            if !slots.contains_key(&slot) {
                return Err(format!(
                    "{context}.slots references slot {slot} missing from report.materials.slots"
                ));
            }
        }
        let groups_array = entry
            .get("groups")
            .ok_or_else(|| format!("{context}.groups is missing"))?
            .as_array()
            .ok_or_else(|| format!("{context}.groups must be an array"))?;
        if groups_array.len() != slot_ids.len() {
            return Err(format!(
                "{context} lists {} groups for {} slots",
                groups_array.len(),
                slot_ids.len()
            ));
        }
        for (group_position, value) in groups_array.iter().enumerate() {
            let raw_group = value.as_u64().ok_or_else(|| {
                format!("{context}.groups[{group_position}] must be a nonnegative integer")
            })?;
            let group_index = usize::try_from(raw_group).map_err(|_| {
                format!("{context}.groups[{group_position}] is too large: {raw_group}")
            })?;
            if group_index >= group_count {
                return Err(format!(
                    "{context}.groups[{group_position}] references group {group_index}, but coverage has {group_count} groups"
                ));
            }
            if group_islands.insert(group_index, index).is_some() {
                return Err(format!(
                    "{context}.groups[{group_position}] reuses coverage group {group_index}"
                ));
            }
        }
        island_slots.insert(index, slot_ids);
    }
    if group_islands.len() != group_count {
        return Err(format!(
            "coverage.islands[].groups covers {} of {group_count} coverage groups",
            group_islands.len()
        ));
    }
    Ok(CoverageLayout {
        group_islands,
        island_slots,
    })
}

fn parse_slots(materials: &Map<String, Value>) -> Result<BTreeMap<u64, SlotSpec>, String> {
    let slots_value = materials
        .get("slots")
        .ok_or_else(|| "report.materials.slots is missing".to_string())?;
    let slots_array = slots_value
        .as_array()
        .ok_or_else(|| "report.materials.slots must be an array".to_string())?;
    let mut slots = BTreeMap::new();
    for (index, value) in slots_array.iter().enumerate() {
        let context = format!("report.materials.slots[{index}]");
        let entry = value
            .as_object()
            .ok_or_else(|| format!("{context} must be an object"))?;
        let slot = required_u64(entry, "slot", &context)?;
        let material = required_str(entry, "material", &context)?;
        let kind_name = required_str(entry, "base_color_kind", &context)?;
        let (kind, image, source_uv) = match kind_name {
            "constant" => (BaseKind::Constant, None, None),
            "image_texture" => {
                let image = required_str(entry, "image", &context)?;
                let source_uv = required_str(entry, "source_uv", &context)?;
                if let Some(value) = entry.get("texture_sampling") {
                    validate_nearest_repeat(value, &format!("{context}.texture_sampling"))?;
                }
                (
                    BaseKind::ImageTexture,
                    Some(image.to_string()),
                    Some(source_uv.to_string()),
                )
            }
            other => {
                return Err(format!(
                    "{context}.base_color_kind '{other}' is not supported"
                ))
            }
        };
        let default_linear = if kind == BaseKind::Constant {
            Some(parse_default_linear(
                entry.get("default_value"),
                &format!("{context}.default_value"),
            )?)
        } else {
            None
        };
        if slots
            .insert(
                slot,
                SlotSpec {
                    material: material.to_string(),
                    kind,
                    image,
                    source_uv,
                    default_linear,
                },
            )
            .is_some()
        {
            return Err(format!("{context} duplicates slot {slot}"));
        }
    }
    Ok(slots)
}

fn parse_default_linear(value: Option<&Value>, context: &str) -> Result<[f64; 3], String> {
    let array = value
        .ok_or_else(|| format!("{context} is missing"))?
        .as_array()
        .ok_or_else(|| format!("{context} must be an array"))?;
    if array.len() < 3 {
        return Err(format!(
            "{context} must contain at least 3 channels, got {}",
            array.len()
        ));
    }
    linear_components(array, context)
}

fn parse_constant_linear(value: Option<&Value>, context: &str) -> Result<[f64; 3], String> {
    let channel_context = format!("{context}.constant_linear");
    let array = value
        .ok_or_else(|| format!("{channel_context} is missing"))?
        .as_array()
        .ok_or_else(|| format!("{channel_context} must be an array"))?;
    if array.len() != 3 {
        return Err(format!(
            "{channel_context} must contain 3 channels, got {}",
            array.len()
        ));
    }
    linear_components(array, &channel_context)
}

fn linear_components(array: &[Value], context: &str) -> Result<[f64; 3], String> {
    let mut out = [0.0; 3];
    for (channel, value) in array.iter().take(3).enumerate() {
        out[channel] = value
            .as_f64()
            .filter(|value| value.is_finite())
            .ok_or_else(|| format!("{context}[{channel}] must be a finite number"))?;
    }
    Ok(out)
}

fn linear_to_srgb8(linear: [f64; 3]) -> [u8; 3] {
    let mut out = [0u8; 3];
    for (channel, value) in linear.into_iter().enumerate() {
        let clamped = value.clamp(0.0, 1.0);
        let srgb = if clamped <= 0.0031308 {
            12.92 * clamped
        } else {
            1.055 * clamped.powf(1.0 / 2.4) - 0.055
        };
        out[channel] = (srgb * 255.0).round().clamp(0.0, 255.0) as u8;
    }
    out
}

fn parse_pixel(value: Option<&Value>, context: &str) -> Result<[u32; 2], String> {
    let array = value
        .ok_or_else(|| format!("{context} is missing"))?
        .as_array()
        .ok_or_else(|| format!("{context} must be an array"))?;
    if array.len() != 2 {
        return Err(format!(
            "{context} must contain 2 coordinates, got {}",
            array.len()
        ));
    }
    let x = array[0]
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
        .ok_or_else(|| format!("{context}[0] must be a nonnegative integer"))?;
    let y = array[1]
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
        .ok_or_else(|| format!("{context}[1] must be a nonnegative integer"))?;
    Ok([x, y])
}

fn parse_uv(value: Option<&Value>, context: &str) -> Result<(f64, f64), String> {
    let array = value
        .ok_or_else(|| format!("{context} is missing"))?
        .as_array()
        .ok_or_else(|| format!("{context} must be an array"))?;
    if array.len() != 2 {
        return Err(format!(
            "{context} must contain 2 coordinates, got {}",
            array.len()
        ));
    }
    let u = array[0]
        .as_f64()
        .filter(|value| value.is_finite())
        .ok_or_else(|| format!("{context}[0] must be a finite number"))?;
    let v = array[1]
        .as_f64()
        .filter(|value| value.is_finite())
        .ok_or_else(|| format!("{context}[1] must be a finite number"))?;
    Ok((u, v))
}

fn validate_nearest_repeat(value: &Value, context: &str) -> Result<(), String> {
    let sampling = value
        .as_object()
        .ok_or_else(|| format!("{context} must be an object"))?;
    let projection = required_str(sampling, "projection", context)?;
    let interpolation = required_str(sampling, "interpolation", context)?;
    let extension = required_str(sampling, "extension", context)?;
    if projection != "FLAT" || interpolation != "Closest" || extension != "REPEAT" {
        return Err(format!(
            "{context} must be FLAT/Closest/REPEAT, got {projection}/{interpolation}/{extension}"
        ));
    }
    Ok(())
}

fn parse_png_ihdr(bytes: &[u8], label: &str, path: &Path) -> Result<PngHeader, String> {
    const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 33 || &bytes[..8] != SIGNATURE {
        return Err(format!(
            "{label}: PNG {} is missing a complete PNG signature and IHDR",
            path.display()
        ));
    }
    let length = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if length != 13 || &bytes[12..16] != b"IHDR" {
        return Err(format!(
            "{label}: PNG {} does not begin with a 13-byte IHDR chunk",
            path.display()
        ));
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    let bit_depth = bytes[24];
    let color_type = bytes[25];
    if width == 0 || height == 0 {
        return Err(format!(
            "{label}: PNG {} has zero dimensions",
            path.display()
        ));
    }
    Ok(PngHeader {
        width,
        height,
        bit_depth,
        color_type,
    })
}

fn png_color_type_name(color_type: u8) -> &'static str {
    match color_type {
        0 => "grayscale",
        2 => "RGB",
        3 => "palette",
        4 => "grayscale+alpha",
        6 => "RGBA",
        _ => "unknown",
    }
}

fn read_png(path: &Path, label: &str) -> Result<(PngHeader, DynamicImage), String> {
    let bytes = fs::read(path)
        .map_err(|error| format!("{label}: cannot read {}: {error}", path.display()))?;
    let format = image::guess_format(&bytes).map_err(|error| {
        format!(
            "{label}: cannot detect format of {}: {error}",
            path.display()
        )
    })?;
    if format != ImageFormat::Png {
        return Err(format!(
            "{label}: expected PNG, got {format:?} at {}",
            path.display()
        ));
    }
    let header = parse_png_ihdr(&bytes, label, path)?;
    let decoder = PngDecoder::new(Cursor::new(&bytes))
        .map_err(|error| format!("{label}: cannot decode PNG {}: {error}", path.display()))?;
    let (decoder_width, decoder_height) = decoder.dimensions();
    if decoder_width != header.width || decoder_height != header.height {
        return Err(format!(
            "{label}: PNG {} IHDR {}x{} disagrees with decoded dimensions {}x{}",
            path.display(),
            header.width,
            header.height,
            decoder_width,
            decoder_height
        ));
    }
    let image = DynamicImage::from_decoder(decoder)
        .map_err(|error| format!("{label}: cannot decode PNG {}: {error}", path.display()))?;
    Ok((header, image))
}

fn object_field<'a>(
    value: &'a Value,
    key: &str,
    context: &str,
) -> Result<&'a Map<String, Value>, String> {
    value
        .get(key)
        .and_then(Value::as_object)
        .ok_or_else(|| format!("{context}.{key} must be an object"))
}

fn required_str<'a>(
    object: &'a Map<String, Value>,
    key: &str,
    context: &str,
) -> Result<&'a str, String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{context}.{key} must be a string"))
}

fn required_u64(object: &Map<String, Value>, key: &str, context: &str) -> Result<u64, String> {
    object
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("{context}.{key} must be a nonnegative integer"))
}
