#[path = "../src/bake_readback.rs"]
mod bake_readback;

use bake_readback::verify_basecolor;
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

struct KeptFixture {
    _tmp: TempDir,
    work: PathBuf,
}

fn baku_path() -> PathBuf {
    std::env::var_os("BK_BA")
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .or_else(|| {
            let paths = std::env::var_os("PATH")?;
            std::env::split_paths(&paths)
                .map(|dir| dir.join("ba"))
                .find(|path| path.is_file())
        })
        .expect("Baku 0.7.5 is required via BK_BA or PATH")
}

fn real_fixture() -> KeptFixture {
    let tmp = tempfile::tempdir().expect("create fixture temp dir");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/basecolor.sh");
    let output = Command::new("bash")
        .arg(&script)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env("BK_BA", baku_path())
        .env("BAKU_GPU", "0")
        .env("BASECOLOR_KEEP", "1")
        .env("TMPDIR", tmp.path())
        .output()
        .expect("run tests/basecolor.sh");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "tests/basecolor.sh failed with {:?}\nstdout:\n{stdout}\nstderr:\n{stderr}",
        output.status.code()
    );
    let work = fs::read_dir(tmp.path())
        .expect("read fixture temp dir")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .find(|path| {
            path.is_dir()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("bkbc."))
        })
        .unwrap_or_else(|| {
            panic!("tests/basecolor.sh did not create a kept bkbc.* directory\nstdout:\n{stdout}\nstderr:\n{stderr}")
        });
    assert!(
        work.is_dir(),
        "kept fixture dir is missing: {}",
        work.display()
    );
    KeptFixture { _tmp: tmp, work }
}

fn report(work: &Path, name: &str) -> Value {
    let text = fs::read_to_string(work.join(format!("{name}.json.result")))
        .unwrap_or_else(|error| panic!("read {name}.json.result: {error}"));
    let result: Value = serde_json::from_str(&text).expect("parse basecolor result");
    assert_eq!(result["ok"], json!(true), "{name}");
    result["report"].clone()
}

fn sources_for(report: &Value, mapped: &Path) -> BTreeMap<String, PathBuf> {
    let mut sources = BTreeMap::new();
    for entry in report["materials"]["source_images"]
        .as_array()
        .expect("source_images array")
    {
        let key = entry["file_path"].as_str().expect("file_path string");
        sources.insert(key.to_string(), mapped.to_path_buf());
    }
    sources
}

fn save_png(image: &RgbaImage, path: &Path) {
    image
        .save_with_format(path, ImageFormat::Png)
        .unwrap_or_else(|error| panic!("save {}: {error}", path.display()));
}

fn write_palette_png(input: &Path, output: &Path) {
    let status = Command::new("convert")
        .arg(input)
        .args(["-colors", "8"])
        .arg(format!("PNG8:{}", output.display()))
        .status()
        .expect("run convert for palette PNG");
    assert!(
        status.success(),
        "convert failed to write palette PNG {}",
        output.display()
    );
    let bytes = fs::read(output)
        .unwrap_or_else(|error| panic!("read palette PNG {}: {error}", output.display()));
    assert_eq!(bytes[24], 8, "palette fixture bit depth");
    assert_eq!(bytes[25], 3, "palette fixture color type");
}

fn sample_pixel(group: &Value, index: usize) -> (u32, u32) {
    let pixel = &group["verification_samples"][index]["pixel"];
    (
        pixel[0].as_u64().expect("sample x") as u32,
        pixel[1].as_u64().expect("sample y") as u32,
    )
}

fn output_row(image: &RgbaImage, y: u32) -> u32 {
    image.height() - 1 - y
}

#[test]
fn real_basecolor_fixture_and_counterexamples() {
    let fixture = real_fixture();
    let tmp = tempfile::tempdir().expect("scratch temp dir");
    let work = fixture.work.as_path();

    let panel_report = report(work, "panel");
    let panel_png = work.join("moved/panel_moved.png");
    let delivery_tex = work.join("delivery/tex/pattern.png");
    let source_tex = work.join("source/tex/pattern.png");
    let panel_sources = sources_for(&panel_report, &delivery_tex);

    let panel = verify_basecolor(&panel_report, &panel_png, &panel_sources)
        .unwrap_or_else(|error| panic!("panel fixture should verify: {error}"));
    assert_eq!(panel["scope"], json!("groups[].verification_samples"));
    assert_eq!(panel["full_image_color_verified"], json!(false));
    assert_eq!(
        panel["png"],
        json!({
            "format": "PNG",
            "width": 128,
            "height": 128,
            "bit_depth": 8,
            "color_type": "RGBA",
        })
    );
    assert_eq!(panel["group_count"], json!(4));
    assert_eq!(panel["sample_count"], json!(16));
    assert_eq!(panel["max_channel_error"], json!(0));
    let panel_groups = panel["groups"].as_array().expect("panel groups");
    assert_eq!(panel_groups.len(), 4);
    for group in panel_groups {
        assert_eq!(group["sample_count"], json!(4));
        assert_eq!(group["max_channel_error"], json!(0));
    }

    let empty_sources = BTreeMap::new();
    for (name, size) in [
        ("gray", 32),
        ("clamp", 32),
        ("two_face", 128),
        ("black", 64),
        ("magenta", 64),
    ] {
        let report_value = report(work, name);
        let png_path = work.join(format!("delivery/out/{name}.png"));
        let result = verify_basecolor(&report_value, &png_path, &empty_sources)
            .unwrap_or_else(|error| panic!("{name} fixture should verify: {error}"));
        assert_eq!(result["group_count"], json!(1), "{name}");
        assert_eq!(result["sample_count"], json!(4), "{name}");
        assert_eq!(result["max_channel_error"], json!(0), "{name}");
        assert_eq!(result["full_image_color_verified"], json!(false));
        assert_eq!(result["png"]["width"], json!(size), "{name}");
        assert_eq!(result["png"]["height"], json!(size), "{name}");
    }

    let twenty_five_report = report(work, "twenty_five");
    let twenty_five_png = work.join("delivery/out/twenty_five.png");
    let twenty_five = verify_basecolor(&twenty_five_report, &twenty_five_png, &empty_sources)
        .unwrap_or_else(|error| panic!("twenty_five fixture should verify: {error}"));
    assert_eq!(twenty_five["group_count"], json!(25));
    assert_eq!(twenty_five["sample_count"], json!(100));
    assert_eq!(twenty_five["max_channel_error"], json!(0));
    let twenty_five_groups = twenty_five["groups"]
        .as_array()
        .expect("twenty_five groups");
    assert_eq!(twenty_five_groups.len(), 25);
    assert_eq!(twenty_five_groups[24]["island"], json!(24));
    assert_eq!(twenty_five_groups[24]["sample_count"], json!(4));
    let reference_islands: BTreeSet<u64> = twenty_five_report["target_uv"]["coverage"]
        ["reference_samples"]
        .as_array()
        .expect("reference_samples")
        .iter()
        .map(|sample| sample["island"].as_u64().expect("reference island"))
        .collect();
    assert!(!reference_islands.contains(&24));

    let mut blacked_image = image::open(&twenty_five_png)
        .expect("open twenty_five PNG")
        .to_rgba8();
    for y in 102..=122 {
        let row = output_row(&blacked_image, y);
        for x in 102..=122 {
            blacked_image.put_pixel(x, row, Rgba([0, 0, 0, 255]));
        }
    }
    let blacked_path = tmp.path().join("twenty_five_blacked_region.png");
    save_png(&blacked_image, &blacked_path);
    let error = verify_basecolor(&twenty_five_report, &blacked_path, &empty_sources)
        .expect_err("blackened bottom island region must fail");
    assert!(error.contains("island 24"), "{error}");
    assert!(error.contains("channel error 118"), "{error}");

    let mut copied_group_report = twenty_five_report.clone();
    let group_zero = copied_group_report["target_uv"]["coverage"]["groups"][0].clone();
    copied_group_report["target_uv"]["coverage"]["groups"][24] = group_zero;
    let error = verify_basecolor(&copied_group_report, &blacked_path, &empty_sources)
        .expect_err("replacing group 24 with a copy of group 0 must fail");
    assert!(
        error.contains("does not match coverage.islands[].groups"),
        "{error}"
    );
    assert!(error.contains("island 24"), "{error}");

    let mut reused_report = twenty_five_report.clone();
    let mut reused_samples =
        reused_report["target_uv"]["coverage"]["groups"][0]["verification_samples"].clone();
    for sample in reused_samples.as_array_mut().expect("samples array") {
        sample["island"] = json!(24);
    }
    reused_report["target_uv"]["coverage"]["groups"][24]["verification_samples"] = reused_samples;
    let error = verify_basecolor(&reused_report, &twenty_five_png, &empty_sources)
        .expect_err("strict interior pixels reused across groups must fail");
    assert!(error.contains("reuses strict interior pixel"), "{error}");

    let mut missing_group_meta = twenty_five_report.clone();
    missing_group_meta["target_uv"]["coverage"]["islands"][24]["groups"] = json!([]);
    let error = verify_basecolor(&missing_group_meta, &twenty_five_png, &empty_sources)
        .expect_err("island metadata missing its group reference must fail");
    assert!(error.contains("lists 0 groups for 1 slots"), "{error}");

    let mut reused_group_meta = twenty_five_report.clone();
    reused_group_meta["target_uv"]["coverage"]["islands"][24]["groups"] = json!([23]);
    let error = verify_basecolor(&reused_group_meta, &twenty_five_png, &empty_sources)
        .expect_err("island metadata reusing a group index must fail");
    assert!(error.contains("reuses coverage group 23"), "{error}");

    let panel_image = image::open(&panel_png).expect("open panel PNG").to_rgba8();
    assert_eq!(panel_image.dimensions(), (128, 128));

    let mut flipped = RgbaImage::new(panel_image.width(), panel_image.height());
    for y in 0..panel_image.height() {
        for x in 0..panel_image.width() {
            let source_y = panel_image.height() - 1 - y;
            flipped.put_pixel(x, y, *panel_image.get_pixel(x, source_y));
        }
    }
    let flipped_path = tmp.path().join("panel_flipped.png");
    save_png(&flipped, &flipped_path);
    let error = verify_basecolor(&panel_report, &flipped_path, &panel_sources)
        .expect_err("vertically flipped output must fail");
    assert!(error.contains("color mismatch"), "{error}");

    let replaced_sources = sources_for(&panel_report, &source_tex);
    let error = verify_basecolor(&panel_report, &panel_png, &replaced_sources)
        .expect_err("replaced source texture must fail");
    assert!(error.contains("color mismatch"), "{error}");

    let error = verify_basecolor(&panel_report, &panel_png, &empty_sources)
        .expect_err("missing authorized source mapping must fail even when report path exists");
    assert!(
        error.contains("authorized frozen source mapping"),
        "{error}"
    );

    let last_group = &twenty_five_report["target_uv"]["coverage"]["groups"][24];
    let (last_x, last_y) = sample_pixel(last_group, 0);
    let mut last_island_image = image::open(&twenty_five_png)
        .expect("open twenty_five PNG")
        .to_rgba8();
    let last_row = output_row(&last_island_image, last_y);
    last_island_image.put_pixel(last_x, last_row, Rgba([255, 0, 255, 255]));
    let last_island_path = tmp.path().join("twenty_five_last_island.png");
    save_png(&last_island_image, &last_island_path);
    let error = verify_basecolor(&twenty_five_report, &last_island_path, &empty_sources)
        .expect_err("wrong color on last island must fail");
    assert!(error.contains("island 24"), "{error}");
    assert!(error.contains("color mismatch"), "{error}");

    let mut missing_samples = panel_report.clone();
    missing_samples["target_uv"]["coverage"]["groups"][2]
        .as_object_mut()
        .expect("group object")
        .remove("verification_samples");
    let error = verify_basecolor(&missing_samples, &panel_png, &panel_sources)
        .expect_err("group without verification_samples must fail");
    assert!(error.contains("missing verification_samples"), "{error}");

    let mut empty_samples = panel_report.clone();
    empty_samples["target_uv"]["coverage"]["groups"][2]["verification_samples"] = json!([]);
    let error = verify_basecolor(&empty_samples, &panel_png, &panel_sources)
        .expect_err("group with empty verification_samples must fail");
    assert!(error.contains("no verification_samples"), "{error}");

    let mut dropped_sample = panel_report.clone();
    dropped_sample["target_uv"]["coverage"]["groups"][3]["verification_samples"]
        .as_array_mut()
        .expect("verification_samples array")
        .pop();
    let error = verify_basecolor(&dropped_sample, &panel_png, &panel_sources)
        .expect_err("dropped in-group sample must fail");
    assert!(error.contains("verification_samples"), "{error}");

    let mut bad_slot = panel_report.clone();
    bad_slot["target_uv"]["coverage"]["groups"][0]["verification_samples"][0]["slot"] = json!(1);
    let error = verify_basecolor(&bad_slot, &panel_png, &panel_sources)
        .expect_err("sample slot not matching its group must fail");
    assert!(error.contains("correspondence mismatch"), "{error}");

    let mut bad_material = panel_report.clone();
    bad_material["target_uv"]["coverage"]["groups"][0]["verification_samples"][0]["material"] =
        json!("Other");
    let error = verify_basecolor(&bad_material, &panel_png, &panel_sources)
        .expect_err("sample material mismatch must fail");
    assert!(error.contains("does not match slot material"), "{error}");

    let mut bad_image = panel_report.clone();
    bad_image["target_uv"]["coverage"]["groups"][0]["verification_samples"][0]["image"] =
        json!("other.png");
    let error = verify_basecolor(&bad_image, &panel_png, &panel_sources)
        .expect_err("sample image mismatch must fail");
    assert!(error.contains("does not match slot image"), "{error}");

    let mut bad_sampling = panel_report.clone();
    bad_sampling["materials"]["source_images"][0]["sampling"]["extension"] = json!("CLIP");
    let error = verify_basecolor(&bad_sampling, &panel_png, &panel_sources)
        .expect_err("non-REPEAT source sampling must fail");
    assert!(error.contains("FLAT/Closest/REPEAT"), "{error}");

    let mut bad_constant = report(work, "gray");
    bad_constant["target_uv"]["coverage"]["groups"][0]["verification_samples"][0]
        ["constant_linear"][0] = json!(0.2);
    let error = verify_basecolor(
        &bad_constant,
        &work.join("delivery/out/gray.png"),
        &empty_sources,
    )
    .expect_err("constant_linear not matching slot default must fail");
    assert!(error.contains("does not match slot default"), "{error}");

    let mut bad_center = panel_report.clone();
    let shifted_u = bad_center["target_uv"]["coverage"]["groups"][0]["verification_samples"][0]
        ["target_uv"][0]
        .as_f64()
        .expect("sample target u")
        + 0.001;
    bad_center["target_uv"]["coverage"]["groups"][0]["verification_samples"][0]["target_uv"][0] =
        json!(shifted_u);
    let error = verify_basecolor(&bad_center, &panel_png, &panel_sources)
        .expect_err("target_uv not matching pixel center must fail");
    assert!(error.contains("does not match pixel center"), "{error}");

    let mut bad_island_slot = panel_report.clone();
    bad_island_slot["target_uv"]["coverage"]["islands"][0]["slots"] = json!([1]);
    let error = verify_basecolor(&bad_island_slot, &panel_png, &panel_sources)
        .expect_err("group slot not listed by island metadata must fail");
    assert!(error.contains("is not listed for island 0"), "{error}");

    let error = verify_basecolor(
        &panel_report,
        &work.join("delivery/out/gray.png"),
        &panel_sources,
    )
    .expect_err("PNG dimensions not matching report must fail");
    assert!(error.contains("dimensions"), "{error}");

    let jpeg_path = tmp.path().join("fake.png");
    let panel_dynamic = DynamicImage::ImageRgba8(panel_image.clone());
    DynamicImage::ImageRgb8(panel_dynamic.to_rgb8())
        .save_with_format(&jpeg_path, ImageFormat::Jpeg)
        .expect("save JPEG with .png name");
    let error = verify_basecolor(&panel_report, &jpeg_path, &panel_sources)
        .expect_err("non-PNG bytes with .png extension must fail");
    assert!(error.contains("expected PNG"), "{error}");

    let deep_png_path = tmp.path().join("deep16.png");
    DynamicImage::ImageRgba16(panel_dynamic.to_rgba16())
        .save_with_format(&deep_png_path, ImageFormat::Png)
        .expect("save 16-bit PNG");
    let error = verify_basecolor(&panel_report, &deep_png_path, &panel_sources)
        .expect_err("16-bit PNG must fail");
    assert!(error.contains("raw IHDR"), "{error}");
    assert!(error.contains("bit depth 16"), "{error}");
    assert!(error.contains("8-bit RGBA"), "{error}");

    let palette_output_path = tmp.path().join("panel_palette.png");
    write_palette_png(&panel_png, &palette_output_path);
    let error = verify_basecolor(&panel_report, &palette_output_path, &panel_sources)
        .expect_err("palette output PNG must fail raw IHDR color type check");
    assert!(error.contains("raw IHDR"), "{error}");
    assert!(error.contains("color type 3"), "{error}");
    assert!(error.contains("palette"), "{error}");

    let palette_source_path = tmp.path().join("pattern_palette.png");
    write_palette_png(&delivery_tex, &palette_source_path);
    let palette_sources = sources_for(&panel_report, &palette_source_path);
    let error = verify_basecolor(&panel_report, &panel_png, &palette_sources)
        .expect_err("palette source PNG must fail raw IHDR color type check");
    assert!(error.contains("raw IHDR"), "{error}");
    assert!(error.contains("color type 3"), "{error}");
    assert!(error.contains("palette"), "{error}");

    let (alpha_x, alpha_y) = sample_pixel(&panel_report["target_uv"]["coverage"]["groups"][0], 0);
    let mut alpha_image = panel_image.clone();
    let alpha_row = output_row(&alpha_image, alpha_y);
    let mut alpha_pixel = *alpha_image.get_pixel(alpha_x, alpha_row);
    alpha_pixel[3] = 128;
    alpha_image.put_pixel(alpha_x, alpha_row, alpha_pixel);
    let alpha_path = tmp.path().join("panel_alpha.png");
    save_png(&alpha_image, &alpha_path);
    let error = verify_basecolor(&panel_report, &alpha_path, &panel_sources)
        .expect_err("non-opaque sample alpha must fail");
    assert!(error.contains("alpha is 128"), "{error}");

    let (quant_x, quant_y) = sample_pixel(&panel_report["target_uv"]["coverage"]["groups"][0], 0);
    let mut quant_image = panel_image.clone();
    let quant_row = output_row(&quant_image, quant_y);
    let mut quant_pixel = *quant_image.get_pixel(quant_x, quant_row);
    if quant_pixel[0] < 255 {
        quant_pixel[0] += 1;
    } else {
        quant_pixel[0] -= 1;
    }
    quant_image.put_pixel(quant_x, quant_row, quant_pixel);
    let quant_path = tmp.path().join("panel_quantized.png");
    save_png(&quant_image, &quant_path);
    let quantized = verify_basecolor(&panel_report, &quant_path, &panel_sources)
        .unwrap_or_else(|error| panic!("one-step quantization should be tolerated: {error}"));
    assert_eq!(quantized["max_channel_error"], json!(1));
    assert_eq!(quantized["groups"][0]["max_channel_error"], json!(1));
    assert_eq!(quantized["group_count"], json!(4));
    assert_eq!(quantized["sample_count"], json!(16));

    let mut shifted_image = panel_image.clone();
    let mut shifted_pixel = *shifted_image.get_pixel(quant_x, quant_row);
    if shifted_pixel[0] <= 252 {
        shifted_pixel[0] += 3;
    } else {
        shifted_pixel[0] -= 3;
    }
    shifted_image.put_pixel(quant_x, quant_row, shifted_pixel);
    let shifted_path = tmp.path().join("panel_shifted.png");
    save_png(&shifted_image, &shifted_path);
    let error = verify_basecolor(&panel_report, &shifted_path, &panel_sources)
        .expect_err("three-step channel error must fail");
    assert!(error.contains("color mismatch"), "{error}");
    assert!(error.contains("channel error 3"), "{error}");
}
