//! General callable `bk studio` renderer.
//!
//! This module is separate from the fixed product evidence API
//! (`render_product`, schema `bk.studio/1`, files under `renders/`). It reuses
//! the parent module's raw GLB preflight, isolated-runtime reopen, PNG decoder
//! and digest helpers without adding another digest implementation.
//!
//! Public CLI wiring contract:
//!
//! ```ignore
//! mod studio;
//! // clap: Studio(studio::StudioArgs)
//! // command_name: Command::Studio(_) => "studio"
//! // dispatch: Command::Studio(args) => studio::run_studio(config, args)
//! ```
//!
//! Programmatic callers use `StudioRenderRequest` with `render_studio`.

use super::*;
use crate::runtime::adapter::BaAdapter;
use crate::runtime::commands;
use crate::runtime::protocol::{
    BkError, CommandResult, Meta, EXIT_ERROR, EXIT_NOT_FOUND, EXIT_STATE, EXPECTED_BA_VERSION,
};
use crate::runtime::{io_error, resolve_existing_path, resolve_output_path, Config};
use clap::{Args, ValueEnum};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const STUDIO_RENDER_SCHEMA: &str = "bk.studio.render/1";
const STUDIO_RENDER_CAPTURE_SCHEMA: &str = "bk.studio.render.capture/1";
const RENDER_SESSION: &str = "studio";
const DEFAULT_LENS_MM: f64 = 50.0;
const MIN_LENS_MM: f64 = 12.0;
const MAX_LENS_MM: f64 = 300.0;
const MIN_DOF_FSTOP: f64 = 0.1;
const MAX_DOF_FSTOP: f64 = 64.0;
const MIN_TURNTABLE_FRAMES: u32 = 2;
const MAX_TURNTABLE_FRAMES: u32 = 72;
const SENSOR_WIDTH_MM: f64 = 36.0;
const FRAMING_MARGIN_NDC: f64 = 0.88;
const TURNTABLE_ELEVATION_DEG: f64 = 15.0;
const WORLD_COLOR: [f64; 3] = [0.13, 0.145, 0.17];
const WORLD_STRENGTH: f64 = 1.0;

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum StudioMode {
    Review,
    Final,
}

impl StudioMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Review => "review",
            Self::Final => "final",
        }
    }

    fn default_resolution(self) -> u32 {
        match self {
            Self::Review => 512,
            Self::Final => 1024,
        }
    }

    fn default_samples(self) -> u32 {
        match self {
            Self::Review => 8,
            Self::Final => 32,
        }
    }
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StudioView {
    Front,
    Back,
    Left,
    Right,
    Top,
    Bottom,
    Isometric,
}

impl StudioView {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Front => "front",
            Self::Back => "back",
            Self::Left => "left",
            Self::Right => "right",
            Self::Top => "top",
            Self::Bottom => "bottom",
            Self::Isometric => "isometric",
        }
    }

    fn direction(self) -> [f64; 3] {
        match self {
            Self::Front => [0.0, -1.0, 0.0],
            Self::Back => [0.0, 1.0, 0.0],
            Self::Left => [-1.0, 0.0, 0.0],
            Self::Right => [1.0, 0.0, 0.0],
            Self::Top => [0.0, 0.0, 1.0],
            Self::Bottom => [0.0, 0.0, -1.0],
            Self::Isometric => normalize3([1.0, -1.0, 1.0]),
        }
    }
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum StudioLighting {
    #[value(name = "three_point")]
    ThreePoint,
    Studio,
}

impl StudioLighting {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ThreePoint => "three_point",
            Self::Studio => "studio",
        }
    }
}

/// Programmatic request for the general studio renderer.
#[derive(Debug, Clone)]
pub struct StudioRenderRequest {
    pub glb: PathBuf,
    pub out_root: PathBuf,
    pub mode: StudioMode,
    pub target: Option<String>,
    pub views: Vec<StudioView>,
    pub turntable: Option<u32>,
    pub lens_mm: Option<f64>,
    pub dof_fstop: Option<f64>,
    pub focus: Option<String>,
    pub lighting: StudioLighting,
    pub hdri: Option<PathBuf>,
    pub transparent_background: bool,
    pub resolution: Option<u32>,
    pub samples: Option<u32>,
    pub seed: Option<u64>,
}

/// `bk studio` CLI arguments; wire with `Command::Studio(studio::StudioArgs)`.
#[derive(Args, Debug, Clone)]
pub struct StudioArgs {
    /// Final GLB file to reopen in an isolated copy
    pub glb: PathBuf,
    /// Output root; writes <out>/<mode>/renders/*.png and <out>/<mode>/render.json
    #[arg(long)]
    pub out: PathBuf,
    /// Render quality tier: review (fast preview) or final (minimum 1024 px / 16 samples)
    #[arg(long, value_enum, default_value = "review")]
    pub mode: StudioMode,
    /// MESH bk_id used for auto-framing bounds and default DOF focus
    #[arg(long)]
    pub target: Option<String>,
    /// View names (comma-separated or repeated); default is isometric
    #[arg(long, value_delimiter = ',', value_enum)]
    pub views: Vec<StudioView>,
    /// Full-turn turntable frames (2..72) at 15 degrees elevation
    #[arg(long)]
    pub turntable: Option<u32>,
    /// Focal length in millimetres (12..300, default 50)
    #[arg(long = "lens")]
    pub lens_mm: Option<f64>,
    /// Enable depth of field with this aperture f-stop (0.1..64)
    #[arg(long = "dof-fstop")]
    pub dof_fstop: Option<f64>,
    /// Visible MESH bk_id used as the DOF focus target; requires --dof-fstop
    #[arg(long)]
    pub focus: Option<String>,
    /// Lighting preset: three_point (SUN rig) or studio (AREA softboxes)
    #[arg(long, value_enum, default_value = "three_point")]
    pub lighting: StudioLighting,
    /// Local .hdr or .exr environment map merged into the world
    #[arg(long)]
    pub hdri: Option<PathBuf>,
    /// Render PNG RGBA with a transparent film background
    #[arg(long)]
    pub transparent_background: bool,
    /// Square output resolution; mode limits apply
    #[arg(long)]
    pub resolution: Option<u32>,
    /// Cycles CPU samples; mode limits apply
    #[arg(long)]
    pub samples: Option<u32>,
    /// Fixed Cycles seed (default 20261219)
    #[arg(long)]
    pub seed: Option<u64>,
}

impl From<StudioArgs> for StudioRenderRequest {
    fn from(args: StudioArgs) -> Self {
        Self {
            glb: args.glb,
            out_root: args.out,
            mode: args.mode,
            target: args.target,
            views: args.views,
            turntable: args.turntable,
            lens_mm: args.lens_mm,
            dof_fstop: args.dof_fstop,
            focus: args.focus,
            lighting: args.lighting,
            hdri: args.hdri,
            transparent_background: args.transparent_background,
            resolution: args.resolution,
            samples: args.samples,
            seed: args.seed,
        }
    }
}

pub fn run_studio(config: &Config, args: StudioArgs) -> CommandResult {
    let meta = Meta::new("studio", config.session_override.clone());
    match render_studio(config, &StudioRenderRequest::from(args)) {
        Ok(data) => CommandResult::success(meta, data),
        Err(err) => CommandResult::failure(meta, err),
    }
}

fn validate3(value: &Value, label: &str) -> Result<[f64; 3], BkError> {
    let values = value
        .as_array()
        .ok_or_else(|| protocol_error(format!("{label} is not an array")))?;
    if values.len() != 3 {
        return Err(protocol_error(format!("{label} must have 3 numbers")));
    }
    let mut out = [0.0; 3];
    for (index, item) in values.iter().enumerate() {
        out[index] = item
            .as_f64()
            .filter(|number| number.is_finite())
            .ok_or_else(|| protocol_error(format!("{label}[{index}] is not finite")))?;
    }
    Ok(out)
}

fn normalize3(v: [f64; 3]) -> [f64; 3] {
    let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    [v[0] / length, v[1] / length, v[2] / length]
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn turntable_direction(angle_deg: f64) -> [f64; 3] {
    let az = angle_deg.to_radians();
    let el = TURNTABLE_ELEVATION_DEG.to_radians();
    normalize3([az.sin() * el.cos(), -az.cos() * el.cos(), el.sin()])
}

fn expected_view_direction(shot: &ShotSpec) -> [f64; 3] {
    match shot.kind {
        ShotKind::View => shot.view.expect("view shot has a view").direction(),
        ShotKind::Turntable => turntable_direction(shot.angle_deg.expect("turntable angle")),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShotKind {
    View,
    Turntable,
}

#[derive(Clone, Debug)]
struct ShotSpec {
    name: String,
    kind: ShotKind,
    view: Option<StudioView>,
    angle_deg: Option<f64>,
    file: String,
    relative_path: String,
}

#[derive(Clone, Copy, Debug)]
struct LightingSpec {
    role: &'static str,
    name: &'static str,
    type_name: &'static str,
    energy: Option<f64>,
    energy_per_m2: Option<f64>,
    angle: Option<f64>,
    shape: Option<&'static str>,
    size_factor: Option<[f64; 2]>,
    color: [f64; 3],
    offset: [f64; 3],
}

const THREE_POINT_LIGHTS: [LightingSpec; 3] = [
    LightingSpec {
        role: "key",
        name: "BK_Studio_Render_Key",
        type_name: "SUN",
        energy: Some(1.5),
        energy_per_m2: None,
        angle: Some(0.05),
        shape: None,
        size_factor: None,
        color: [1.0, 1.0, 1.0],
        offset: [-0.85, 1.15, 1.25],
    },
    LightingSpec {
        role: "fill",
        name: "BK_Studio_Render_Fill",
        type_name: "SUN",
        energy: Some(0.55),
        energy_per_m2: None,
        angle: Some(0.10),
        shape: None,
        size_factor: None,
        color: [1.0, 1.0, 1.0],
        offset: [1.15, -0.15, 1.10],
    },
    LightingSpec {
        role: "rim",
        name: "BK_Studio_Render_Rim",
        type_name: "SUN",
        energy: Some(0.9),
        energy_per_m2: None,
        angle: Some(0.04),
        shape: None,
        size_factor: None,
        color: [1.0, 1.0, 1.0],
        offset: [0.5, 0.9, -1.5],
    },
];

const STUDIO_LIGHTS: [LightingSpec; 3] = [
    LightingSpec {
        role: "key",
        name: "BK_Studio_Render_Key",
        type_name: "AREA",
        energy: None,
        energy_per_m2: Some(30.0),
        angle: None,
        shape: Some("RECTANGLE"),
        size_factor: Some([0.9, 0.6]),
        color: [1.0, 0.96, 0.9],
        offset: [-0.9, 1.2, 1.3],
    },
    LightingSpec {
        role: "fill",
        name: "BK_Studio_Render_Fill",
        type_name: "AREA",
        energy: None,
        energy_per_m2: Some(10.0),
        angle: None,
        shape: Some("RECTANGLE"),
        size_factor: Some([1.1, 1.1]),
        color: [0.9, 0.95, 1.0],
        offset: [1.2, -0.2, 1.0],
    },
    LightingSpec {
        role: "rim",
        name: "BK_Studio_Render_Rim",
        type_name: "AREA",
        energy: None,
        energy_per_m2: Some(18.0),
        angle: None,
        shape: Some("RECTANGLE"),
        size_factor: Some([0.5, 0.25]),
        color: [1.0, 1.0, 1.0],
        offset: [0.45, 1.0, -1.5],
    },
];

fn lighting_specs(preset: StudioLighting) -> &'static [LightingSpec; 3] {
    match preset {
        StudioLighting::ThreePoint => &THREE_POINT_LIGHTS,
        StudioLighting::Studio => &STUDIO_LIGHTS,
    }
}

fn resolve_quality(request: &StudioRenderRequest) -> Result<(u32, u32, u64), BkError> {
    let resolution = request
        .resolution
        .unwrap_or_else(|| request.mode.default_resolution());
    let samples = request
        .samples
        .unwrap_or_else(|| request.mode.default_samples());
    match request.mode {
        StudioMode::Review => {
            if !(16..=1024).contains(&resolution) {
                return Err(BkError::usage(
                    "INVALID_ARGUMENT",
                    format!("review resolution must be 16..=1024; got {resolution}"),
                ));
            }
            if !(1..=16).contains(&samples) {
                return Err(BkError::usage(
                    "INVALID_ARGUMENT",
                    format!("review samples must be 1..=16; got {samples}"),
                ));
            }
        }
        StudioMode::Final => {
            if !(1024..=8192).contains(&resolution) {
                return Err(BkError::usage(
                    "INVALID_ARGUMENT",
                    format!("final resolution must be 1024..=8192; got {resolution}"),
                ));
            }
            if !(16..=65535).contains(&samples) {
                return Err(BkError::usage(
                    "INVALID_ARGUMENT",
                    format!("final samples must be 16..=65535; got {samples}"),
                ));
            }
        }
    }
    let seed = request.seed.unwrap_or(DEFAULT_SEED);
    if seed > MAX_SEED {
        return Err(BkError::usage(
            "INVALID_ARGUMENT",
            format!("seed must be 0..={MAX_SEED}; got {seed}"),
        ));
    }
    Ok((resolution, samples, seed))
}

fn resolve_shots(request: &StudioRenderRequest) -> Result<Vec<ShotSpec>, BkError> {
    if let Some(frames) = request.turntable {
        if !(MIN_TURNTABLE_FRAMES..=MAX_TURNTABLE_FRAMES).contains(&frames) {
            return Err(BkError::usage(
                "INVALID_ARGUMENT",
                format!(
                    "turntable frames must be {MIN_TURNTABLE_FRAMES}..={MAX_TURNTABLE_FRAMES}; got {frames}"
                ),
            ));
        }
    }
    let mut seen_views = HashSet::new();
    for view in &request.views {
        if !seen_views.insert(*view) {
            return Err(BkError::usage(
                "INVALID_ARGUMENT",
                format!("views repeats {}", view.as_str()),
            ));
        }
    }
    let mut views = request.views.clone();
    if views.is_empty() && request.turntable.is_none() {
        views.push(StudioView::Isometric);
    }
    let mode = request.mode.as_str();
    let mut shots = Vec::new();
    for view in views {
        let name = view.as_str().to_string();
        let file = format!("{name}.png");
        shots.push(ShotSpec {
            name,
            kind: ShotKind::View,
            view: Some(view),
            angle_deg: None,
            file: file.clone(),
            relative_path: format!("{mode}/renders/{file}"),
        });
    }
    if let Some(frames) = request.turntable {
        for index in 0..frames {
            let name = format!("turntable-{index:02}");
            let file = format!("{name}.png");
            let relative_path = format!("{mode}/renders/{file}");
            shots.push(ShotSpec {
                name,
                kind: ShotKind::Turntable,
                view: None,
                angle_deg: Some(index as f64 * 360.0 / frames as f64),
                file,
                relative_path,
            });
        }
    }
    Ok(shots)
}

fn validate_request_inputs(
    request: &StudioRenderRequest,
) -> Result<(f64, Option<f64>, Option<String>), BkError> {
    let lens_mm = request.lens_mm.unwrap_or(DEFAULT_LENS_MM);
    if !lens_mm.is_finite() || !(MIN_LENS_MM..=MAX_LENS_MM).contains(&lens_mm) {
        return Err(BkError::usage(
            "INVALID_ARGUMENT",
            format!("lens must be {MIN_LENS_MM}..={MAX_LENS_MM} mm; got {lens_mm}"),
        ));
    }
    if let Some(fstop) = request.dof_fstop {
        if !fstop.is_finite() || !(MIN_DOF_FSTOP..=MAX_DOF_FSTOP).contains(&fstop) {
            return Err(BkError::usage(
                "INVALID_ARGUMENT",
                format!("dof-fstop must be {MIN_DOF_FSTOP}..={MAX_DOF_FSTOP}; got {fstop}"),
            ));
        }
    }
    if let Some(focus) = &request.focus {
        if focus.trim().is_empty() {
            return Err(BkError::usage(
                "INVALID_ARGUMENT",
                "focus must be a non-empty string bk_id when provided",
            ));
        }
        if request.dof_fstop.is_none() {
            return Err(BkError::usage(
                "INVALID_ARGUMENT",
                "focus requires dof-fstop",
            ));
        }
    }
    if let Some(target) = &request.target {
        if target.trim().is_empty() {
            return Err(BkError::usage(
                "INVALID_ARGUMENT",
                "target must be a non-empty string bk_id when provided",
            ));
        }
    }
    Ok((lens_mm, request.dof_fstop, request.focus.clone()))
}

fn output_root_guard(out_root: &Path, mode_dir: &Path) -> Result<(), BkError> {
    if let Ok(metadata) = fs::symlink_metadata(out_root) {
        if metadata.file_type().is_symlink() {
            return Err(
                BkError::state("OUTPUT_EXISTS", "Studio output root is a symbolic link")
                    .details(json!({ "path": out_root.display().to_string(), "published": false })),
            );
        }
        if !metadata.is_dir() {
            return Err(BkError::state(
                "OUTPUT_EXISTS",
                "Studio output root exists and is not a directory",
            )
            .details(json!({ "path": out_root.display().to_string(), "published": false })));
        }
    }
    if let Ok(metadata) = fs::symlink_metadata(mode_dir) {
        let kind = if metadata.file_type().is_symlink() {
            "symbolic link"
        } else if metadata.is_dir() {
            "directory"
        } else {
            "file"
        };
        return Err(BkError::state(
            "OUTPUT_EXISTS",
            format!(
                "Studio mode output already exists as a {kind}: {}",
                mode_dir.display()
            ),
        )
        .details(json!({ "path": mode_dir.display().to_string(), "published": false })));
    }
    Ok(())
}

fn validate_mode_value(capture: &Value, mode: StudioMode) -> Result<(), BkError> {
    if capture.get("mode").and_then(Value::as_str) != Some(mode.as_str()) {
        return Err(protocol_error(
            "Studio render capture mode differs from the request",
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Readback and capture validation helpers.
// ---------------------------------------------------------------------------

fn number_field(value: &Value, key: &str, label: &str) -> Result<f64, BkError> {
    value
        .get(key)
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
        .ok_or_else(|| protocol_error(format!("{label}.{key} is not a finite number")))
}

fn u64_field(value: &Value, key: &str, label: &str) -> Result<u64, BkError> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| protocol_error(format!("{label}.{key} is not a non-negative integer")))
}

fn bool_field(value: &Value, key: &str, label: &str) -> Result<bool, BkError> {
    value
        .get(key)
        .and_then(Value::as_bool)
        .ok_or_else(|| protocol_error(format!("{label}.{key} is not a boolean")))
}

fn close_enough(actual: f64, expected: f64, tolerance: f64) -> bool {
    (actual - expected).abs() <= tolerance
}

fn array_16(value: &Value, label: &str) -> Result<[f64; 16], BkError> {
    let values = value
        .as_array()
        .ok_or_else(|| protocol_error(format!("{label} is not an array")))?;
    if values.len() != 16 {
        return Err(protocol_error(format!("{label} must have 16 numbers")));
    }
    let mut out = [0.0; 16];
    for (index, item) in values.iter().enumerate() {
        out[index] = item
            .as_f64()
            .filter(|number| number.is_finite())
            .ok_or_else(|| protocol_error(format!("{label}[{index}] is not finite")))?;
    }
    Ok(out)
}

struct Projection {
    min_u: f64,
    min_v: f64,
    max_u: f64,
    max_v: f64,
    max_abs: f64,
    min_depth: f64,
    max_depth: f64,
}

fn project_bounds(
    camera: &Value,
    bounds: &Value,
    unit_scale: f64,
    lens_mm: f64,
) -> Result<Projection, BkError> {
    let matrix = array_16(
        camera
            .get("matrix_world")
            .ok_or_else(|| protocol_error("Camera has no matrix_world"))?,
        "camera.matrix_world",
    )?;
    let min = validate3(
        bounds
            .get("min")
            .ok_or_else(|| protocol_error("Bounds have no min"))?,
        "bounds.min",
    )?;
    let max = validate3(
        bounds
            .get("max")
            .ok_or_else(|| protocol_error("Bounds have no max"))?,
        "bounds.max",
    )?;
    if !(unit_scale.is_finite() && unit_scale > 0.0) {
        return Err(protocol_error("unit_scale_length must be positive"));
    }
    if !(lens_mm.is_finite() && lens_mm > 0.0) {
        return Err(protocol_error("camera lens must be positive"));
    }
    let location = [matrix[3], matrix[7], matrix[11]];
    let local_x = [matrix[0], matrix[4], matrix[8]];
    let local_y = [matrix[1], matrix[5], matrix[9]];
    let local_z = normalize3([matrix[2], matrix[6], matrix[10]]);
    let tan_half = (SENSOR_WIDTH_MM * 0.5) / lens_mm;
    let mut projection = Projection {
        min_u: f64::INFINITY,
        min_v: f64::INFINITY,
        max_u: f64::NEG_INFINITY,
        max_v: f64::NEG_INFINITY,
        max_abs: 0.0,
        min_depth: f64::INFINITY,
        max_depth: f64::NEG_INFINITY,
    };
    for mask in 0..8 {
        let corner_m = [
            if mask & 1 != 0 { max[0] } else { min[0] },
            if mask & 2 != 0 { max[1] } else { min[1] },
            if mask & 4 != 0 { max[2] } else { min[2] },
        ];
        let corner_bu = [
            corner_m[0] / unit_scale,
            corner_m[1] / unit_scale,
            corner_m[2] / unit_scale,
        ];
        let rel = [
            corner_bu[0] - location[0],
            corner_bu[1] - location[1],
            corner_bu[2] - location[2],
        ];
        let x = dot3(rel, local_x);
        let y = dot3(rel, local_y);
        let depth = -dot3(rel, local_z);
        if !depth.is_finite() || depth <= 0.0 {
            return Err(verification_error(
                "AUTO_FRAMING_FAILED",
                "Auto-framing placed framing bounds behind the camera",
            ));
        }
        let u = x / (depth * tan_half);
        let v = y / (depth * tan_half);
        projection.min_u = projection.min_u.min(u);
        projection.min_v = projection.min_v.min(v);
        projection.max_u = projection.max_u.max(u);
        projection.max_v = projection.max_v.max(v);
        projection.min_depth = projection.min_depth.min(depth);
        projection.max_depth = projection.max_depth.max(depth);
    }
    projection.max_abs = projection
        .min_u
        .abs()
        .max(projection.max_u.abs())
        .max(projection.min_v.abs())
        .max(projection.max_v.abs());
    Ok(projection)
}

fn png_header(path: &Path) -> Result<(u8, u8, u32, u32), BkError> {
    let bytes = fs::read(path).map_err(|err| {
        verification_error(
            "RENDER_READBACK_FAILED",
            format!("Could not read rendered PNG {}: {err}", path.display()),
        )
    })?;
    if bytes.len() < 33 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" {
        return Err(verification_error(
            "RENDER_READBACK_FAILED",
            format!("Rendered file is not a valid PNG: {}", path.display()),
        ));
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Ok((bytes[24], bytes[25], width, height))
}

fn analyze_render_png(
    path: &Path,
    expected_resolution: u32,
    expected_transparent: bool,
    relative_path: &str,
) -> Result<Value, BkError> {
    let (bit_depth, color_type, header_width, header_height) = png_header(path)?;
    let image = decode_png(path)?;
    if bit_depth != 8 {
        return Err(verification_error(
            "RENDER_READBACK_FAILED",
            format!("Rendered PNG {} is not 8-bit", path.display()),
        ));
    }
    if image.width != expected_resolution
        || image.height != expected_resolution
        || header_width != expected_resolution
        || header_height != expected_resolution
    {
        return Err(verification_error(
            "RENDER_DIMENSION_MISMATCH",
            format!(
                "Rendered PNG {} is {}x{}, expected {expected_resolution}x{expected_resolution}",
                path.display(),
                image.width,
                image.height
            ),
        ));
    }
    if expected_transparent && color_type != 6 {
        return Err(verification_error(
            "TRANSPARENT_BACKGROUND_FAILED",
            format!(
                "Transparent-background render {} has PNG color type {color_type}, expected RGBA (6)",
                path.display()
            ),
        ));
    }
    if !expected_transparent && color_type != 2 && color_type != 6 {
        return Err(verification_error(
            "RENDER_READBACK_FAILED",
            format!(
                "Rendered PNG {} has unsupported color type {color_type}",
                path.display()
            ),
        ));
    }
    let width = image.width as usize;
    let height = image.height as usize;
    let total = width * height;
    let mut unique: HashSet<[u8; 3]> = HashSet::new();
    let mut border_counts: BTreeMap<[u8; 3], u64> = BTreeMap::new();
    let mut luma_min = f64::INFINITY;
    let mut luma_max = f64::NEG_INFINITY;
    let mut luma_sum = 0.0;
    let mut luma_sq_sum = 0.0;
    let mut alpha_min = 255u8;
    let mut alpha_max = 0u8;
    let mut transparent_pixels = 0u64;
    let mut opaque_pixels = 0u64;
    let mut semi_pixels = 0u64;
    let mut subject_pixels = 0u64;
    let mut border_transparent = 0u64;
    let mut border_total = 0u64;
    let mut min_x = width as u32;
    let mut min_y = height as u32;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    for y in 0..height {
        for x in 0..width {
            let offset = (y * width + x) * 4;
            let rgb = [
                image.rgba[offset],
                image.rgba[offset + 1],
                image.rgba[offset + 2],
            ];
            let alpha = image.rgba[offset + 3];
            alpha_min = alpha_min.min(alpha);
            alpha_max = alpha_max.max(alpha);
            if alpha == 0 {
                transparent_pixels += 1;
            } else {
                subject_pixels += 1;
                if alpha == 255 {
                    opaque_pixels += 1;
                } else {
                    semi_pixels += 1;
                }
                min_x = min_x.min(x as u32);
                min_y = min_y.min(y as u32);
                max_x = max_x.max(x as u32);
                max_y = max_y.max(y as u32);
            }
            if x == 0 || x == width - 1 || y == 0 || y == height - 1 {
                border_total += 1;
                if alpha == 0 {
                    border_transparent += 1;
                }
            }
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
    let luma_mean = luma_sum / total as f64;
    let luma_std = (luma_sq_sum / total as f64 - luma_mean * luma_mean)
        .max(0.0)
        .sqrt();
    let mut background = [0u8, 0, 0];
    let mut background_count = 0u64;
    for (color, count) in &border_counts {
        if *count > background_count {
            background_count = *count;
            background = *color;
        }
    }
    let mut differs_from_background = 0u64;
    for pixel in 0..total {
        if max_channel_diff(rgb_at(&image.rgba, pixel), background) > FOREGROUND_THRESHOLD as u8 {
            differs_from_background += 1;
        }
    }
    let transparent_fraction = transparent_pixels as f64 / total as f64;
    let border_transparent_fraction = if border_total > 0 {
        border_transparent as f64 / border_total as f64
    } else {
        0.0
    };
    let subject_bbox = if expected_transparent && subject_pixels > 0 {
        Some((min_x, min_y, max_x, max_y))
    } else {
        None
    };
    let margins = subject_bbox.map(|(x0, y0, x1, y1)| {
        [
            x0,
            y0,
            (image.width - 1).saturating_sub(x1),
            (image.height - 1).saturating_sub(y1),
        ]
    });
    let min_subject = (total as u64 / 1000).max(16);
    let non_empty = if expected_transparent {
        alpha_min == 0
            && transparent_pixels >= (total as u64 / 100).max(16)
            && subject_pixels >= min_subject
            && border_transparent_fraction >= 0.95
            && margins.is_some_and(|items| items.iter().all(|value| *value >= 1))
    } else {
        image.bytes > 0
            && alpha_min == 255
            && alpha_max == 255
            && unique.len() >= 2
            && (luma_max - luma_min) > 0.01
            && differs_from_background >= (total as u64 / 10_000).max(16)
    };
    Ok(json!({
        "path": relative_path,
        "sha256": image.sha256,
        "bytes": image.bytes,
        "width": image.width,
        "height": image.height,
        "format": "PNG",
        "png_bit_depth": bit_depth,
        "png_color_type": color_type,
        "alpha_min": alpha_min,
        "alpha_max": alpha_max,
        "opaque": alpha_min == 255 && alpha_max == 255,
        "opaque_pixels": opaque_pixels,
        "transparent_pixels": transparent_pixels,
        "transparent_fraction": transparent_fraction,
        "semi_transparent_pixels": semi_pixels,
        "subject_pixels": subject_pixels,
        "foreground_pixels": differs_from_background,
        "foreground_fraction": differs_from_background as f64 / total as f64,
        "background_rgb": background,
        "background_border_fraction": if border_total > 0 {
            background_count as f64 / border_total as f64
        } else { 0.0 },
        "border_transparent_fraction": border_transparent_fraction,
        "subject_bbox_px": subject_bbox.map(|(x0, y0, x1, y1)| json!([x0, y0, x1, y1])),
        "subject_margins_px": margins.map(|items| json!(items)),
        "unique_colors": unique.len(),
        "luma_min": luma_min,
        "luma_max": luma_max,
        "luma_mean": luma_mean,
        "luma_std": luma_std,
        "non_empty": non_empty,
    }))
}

fn optional_string_field<'a>(
    value: &'a Value,
    key: &str,
    label: &str,
) -> Result<Option<&'a str>, BkError> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(protocol_error(format!(
            "{label}.{key} is not a string or null"
        ))),
    }
}

fn validate_lighting_specs(capture: &Value, preset: StudioLighting) -> Result<(), BkError> {
    let lighting = capture
        .get("lighting")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio render capture has no lighting block"))?;
    if lighting.get("preset").and_then(Value::as_str) != Some(preset.as_str()) {
        return Err(verification_error(
            "LIGHTING_MISMATCH",
            "Studio render capture lighting preset differs from the request",
        ));
    }
    let specs = lighting
        .get("specs")
        .and_then(Value::as_array)
        .ok_or_else(|| protocol_error("Studio render capture lighting has no specs"))?;
    let expected = lighting_specs(preset);
    if specs.len() != expected.len() {
        return Err(verification_error(
            "LIGHTING_MISMATCH",
            "Studio render capture lighting spec count differs from the preset",
        ));
    }
    for (index, (actual, spec)) in specs.iter().zip(expected.iter()).enumerate() {
        if actual.get("role").and_then(Value::as_str) != Some(spec.role)
            || actual.get("name").and_then(Value::as_str) != Some(spec.name)
            || actual.get("type").and_then(Value::as_str) != Some(spec.type_name)
        {
            return Err(verification_error(
                "LIGHTING_MISMATCH",
                format!("Studio render lighting spec {index} differs from the preset"),
            ));
        }
    }
    Ok(())
}

fn validate_shot_lights(
    shot: &Value,
    light_specs: &[LightingSpec; 3],
    frame_width_m: f64,
    unit_scale: f64,
    center_m: [f64; 3],
    camera_matrix: &[f64; 16],
    label: &str,
) -> Result<(), BkError> {
    let lights = shot
        .get("lights")
        .and_then(Value::as_array)
        .ok_or_else(|| protocol_error(format!("{label} has no lights array")))?;
    if lights.len() != light_specs.len() {
        return Err(verification_error(
            "LIGHTING_MISMATCH",
            format!(
                "{label} has {} lights, expected {}",
                lights.len(),
                light_specs.len()
            ),
        ));
    }
    let local_x = [camera_matrix[0], camera_matrix[4], camera_matrix[8]];
    let local_y = [camera_matrix[1], camera_matrix[5], camera_matrix[9]];
    let view_dir = normalize3([camera_matrix[2], camera_matrix[6], camera_matrix[10]]);
    for (index, (actual, spec)) in lights.iter().zip(light_specs.iter()).enumerate() {
        if actual.get("role").and_then(Value::as_str) != Some(spec.role)
            || actual.get("name").and_then(Value::as_str) != Some(spec.name)
            || actual.get("type").and_then(Value::as_str) != Some(spec.type_name)
        {
            return Err(verification_error(
                "LIGHTING_MISMATCH",
                format!("{label} light {index} identity/type differs from preset"),
            ));
        }
        if bool_field(actual, "hide_render", &format!("{label}.lights[{index}]"))? {
            return Err(verification_error(
                "LIGHTING_MISMATCH",
                format!("{label} studio light {index} is hidden"),
            ));
        }
        let color = validate3(
            actual
                .get("color")
                .ok_or_else(|| protocol_error(format!("{label}.lights[{index}] has no color")))?,
            &format!("{label}.lights[{index}].color"),
        )?;
        for channel in 0..3 {
            if !close_enough(color[channel], spec.color[channel], 1e-5) {
                return Err(verification_error(
                    "LIGHTING_MISMATCH",
                    format!("{label} studio light {index} color differs from preset"),
                ));
            }
        }
        let offset = [
            spec.offset[0] * local_x[0]
                + spec.offset[1] * local_y[0]
                + spec.offset[2] * view_dir[0],
            spec.offset[0] * local_x[1]
                + spec.offset[1] * local_y[1]
                + spec.offset[2] * view_dir[1],
            spec.offset[0] * local_x[2]
                + spec.offset[1] * local_y[2]
                + spec.offset[2] * view_dir[2],
        ];
        let to_light = normalize3(offset);
        let expected_location = [
            center_m[0] + to_light[0] * frame_width_m,
            center_m[1] + to_light[1] * frame_width_m,
            center_m[2] + to_light[2] * frame_width_m,
        ];
        let location = validate3(
            actual.get("location_m").ok_or_else(|| {
                protocol_error(format!("{label}.lights[{index}] has no location_m"))
            })?,
            &format!("{label}.lights[{index}].location_m"),
        )?;
        let tolerance = 0.005 * frame_width_m.max(0.001);
        for channel in 0..3 {
            if !close_enough(location[channel], expected_location[channel], tolerance) {
                return Err(verification_error(
                    "LIGHTING_MISMATCH",
                    format!(
                        "{label} studio light {index} location differs from the camera-basis rig"
                    ),
                ));
            }
        }
        let beam = validate3(
            actual.get("beam_direction").ok_or_else(|| {
                protocol_error(format!("{label}.lights[{index}] has no beam_direction"))
            })?,
            &format!("{label}.lights[{index}].beam_direction"),
        )?;
        let expected_beam = [-to_light[0], -to_light[1], -to_light[2]];
        if dot3(beam, expected_beam) < 0.999 {
            return Err(verification_error(
                "LIGHTING_MISMATCH",
                format!("{label} studio light {index} beam is not aimed at the framing center"),
            ));
        }
        let energy = number_field(actual, "energy", &format!("{label}.lights[{index}]"))?;
        if spec.type_name == "SUN" {
            let expected_energy = spec.energy.expect("SUN energy");
            let expected_angle = spec.angle.expect("SUN angle");
            let angle = number_field(actual, "angle", &format!("{label}.lights[{index}]"))?;
            if !close_enough(energy, expected_energy, 1e-5)
                || !close_enough(angle, expected_angle, 1e-5)
            {
                return Err(verification_error(
                    "LIGHTING_MISMATCH",
                    format!("{label} SUN light {index} energy or angle differs from preset"),
                ));
            }
        } else {
            let expected_energy =
                spec.energy_per_m2.expect("AREA energy_per_m2") * frame_width_m * frame_width_m;
            if !close_enough(
                energy,
                expected_energy,
                expected_energy.abs() * 0.005 + 0.01,
            ) {
                return Err(verification_error(
                    "LIGHTING_MISMATCH",
                    format!(
                        "{label} AREA light {index} energy does not match the scaled softbox rig"
                    ),
                ));
            }
            if actual.get("shape").and_then(Value::as_str) != spec.shape {
                return Err(verification_error(
                    "LIGHTING_MISMATCH",
                    format!("{label} AREA light {index} shape differs from preset"),
                ));
            }
            let size = number_field(actual, "size", &format!("{label}.lights[{index}]"))?;
            let size_y = number_field(actual, "size_y", &format!("{label}.lights[{index}]"))?;
            let factors = spec.size_factor.expect("AREA size factor");
            let expected_size = factors[0] * frame_width_m / unit_scale;
            let expected_size_y = factors[1] * frame_width_m / unit_scale;
            if !close_enough(size, expected_size, expected_size.abs() * 0.005 + 0.001)
                || !close_enough(
                    size_y,
                    expected_size_y,
                    expected_size_y.abs() * 0.005 + 0.001,
                )
            {
                return Err(verification_error(
                    "LIGHTING_MISMATCH",
                    format!("{label} AREA light {index} size differs from the scaled softbox rig"),
                ));
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn validate_capture(
    capture: &Value,
    request: &StudioRenderRequest,
    expected_contract: &Value,
    shots_spec: &[ShotSpec],
    resolution: u32,
    samples: u32,
    seed: u64,
    lens_mm: f64,
    work_renders: &Path,
    hdri_staged: Option<&Path>,
) -> Result<(Vec<Value>, [f64; 3]), BkError> {
    let capture_obj = capture
        .as_object()
        .ok_or_else(|| protocol_error("Studio render capture is not an object"))?;
    if capture_obj.get("schema").and_then(Value::as_str) != Some(STUDIO_RENDER_CAPTURE_SCHEMA) {
        return Err(protocol_error(
            "Studio render did not return the bk.studio.render.capture/1 contract",
        ));
    }
    if capture_obj.get("action").and_then(Value::as_str) != Some("render") {
        return Err(protocol_error("Studio render capture action is not render"));
    }
    validate_mode_value(capture, request.mode)?;
    if capture_obj.get("out_dir").and_then(Value::as_str)
        != Some(work_renders.to_string_lossy().as_ref())
    {
        return Err(protocol_error(
            "Studio render capture out_dir differs from the private render directory",
        ));
    }
    if capture_obj.get("asset_contract") != Some(expected_contract) {
        return Err(verification_error(
            "GLB_CONTRACT_MISMATCH",
            "Studio render raw GLB contract differs from the pre-import contract",
        )
        .details(json!({
            "expected_contract": expected_contract,
            "captured_contract": capture_obj.get("asset_contract").cloned().unwrap_or(Value::Null),
        })));
    }
    let culling = capture_obj
        .get("culling")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio render capture has no culling report"))?;
    if culling.get("policy").and_then(Value::as_str)
        != Some("raw_primitive_double_sided_default_false")
        || !bool_field(culling, "importer_slot_mapping_verified", "culling")?
        || !bool_field(culling, "applied_in_all_shots", "culling")?
        || !bool_field(culling, "source_materials_restored", "culling")?
    {
        return Err(verification_error(
            "CULLING_FIDELITY_FAILED",
            "Studio render culling report does not confirm raw doubleSided handling",
        ));
    }
    let cleanup = capture_obj
        .get("cleanup")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio render capture has no cleanup report"))?;
    for key in [
        "source_materials_restored",
        "source_lights_restored",
        "scene_camera_world_restored",
        "render_settings_restored",
        "backface_culling_restored",
        "helpers_removed",
        "images_restored",
    ] {
        if !bool_field(cleanup, key, "cleanup")? {
            return Err(verification_error(
                "SCENE_NOT_RESTORED",
                format!("Studio render cleanup did not confirm {key}"),
            ));
        }
    }
    let target = capture_obj
        .get("target")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio render capture has no target block"))?;
    let expected_target = request.target.as_deref();
    let actual_target = optional_string_field(target, "id", "target")?;
    if actual_target != expected_target {
        return Err(verification_error(
            "TARGET_MISMATCH",
            "Studio render capture target differs from the request",
        ));
    }
    let expected_selection = if expected_target.is_some() {
        "explicit"
    } else {
        "all_visible"
    };
    if target.get("selection").and_then(Value::as_str) != Some(expected_selection)
        || target
            .get("framing_object_ids")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty)
    {
        return Err(protocol_error(
            "Studio render target framing report is incomplete",
        ));
    }
    let framing_bounds = capture_obj
        .get("framing_bounds")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio render capture has no framing_bounds"))?;
    let frame_min = validate3(
        framing_bounds
            .get("min")
            .ok_or_else(|| protocol_error("framing_bounds has no min"))?,
        "framing_bounds.min",
    )?;
    let frame_max = validate3(
        framing_bounds
            .get("max")
            .ok_or_else(|| protocol_error("framing_bounds has no max"))?,
        "framing_bounds.max",
    )?;
    if (0..3).any(|index| frame_max[index] <= frame_min[index]) {
        return Err(verification_error(
            "AUTO_FRAMING_FAILED",
            "Studio render framing bounds are empty or inverted",
        ));
    }
    let frame_center_captured = validate3(
        capture_obj
            .get("frame_center_m")
            .ok_or_else(|| protocol_error("Studio render capture has no frame_center_m"))?,
        "frame_center_m",
    )?;
    let expected_center = [
        (frame_min[0] + frame_max[0]) / 2.0,
        (frame_min[1] + frame_max[1]) / 2.0,
        (frame_min[2] + frame_max[2]) / 2.0,
    ];
    if (0..3).any(|index| !close_enough(frame_center_captured[index], expected_center[index], 1e-4))
    {
        return Err(protocol_error(
            "Studio render framing center does not match framing bounds",
        ));
    }

    // Camera/DOF request parameters.
    let camera_settings = capture_obj
        .get("camera_settings")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio render capture has no camera_settings"))?;
    if !close_enough(
        number_field(camera_settings, "lens_mm", "camera_settings")?,
        lens_mm,
        1e-6,
    ) || !close_enough(
        number_field(camera_settings, "sensor_width_mm", "camera_settings")?,
        SENSOR_WIDTH_MM,
        1e-6,
    ) || camera_settings.get("sensor_fit").and_then(Value::as_str) != Some("HORIZONTAL")
        || !close_enough(
            number_field(camera_settings, "margin_ndc", "camera_settings")?,
            FRAMING_MARGIN_NDC,
            1e-6,
        )
        || !close_enough(
            number_field(
                camera_settings,
                "turntable_elevation_deg",
                "camera_settings",
            )?,
            TURNTABLE_ELEVATION_DEG,
            1e-6,
        )
    {
        return Err(verification_error(
            "CAMERA_MISMATCH",
            "Studio render camera settings differ from the request",
        ));
    }
    match request.dof_fstop {
        Some(expected) => {
            let actual = number_field(camera_settings, "dof_fstop", "camera_settings")?;
            if !close_enough(actual, expected, 1e-6) {
                return Err(verification_error(
                    "DOF_MISMATCH",
                    "Studio render captured DOF f-stop differs from the request",
                ));
            }
        }
        None => {
            if camera_settings
                .get("dof_fstop")
                .is_some_and(|value| !value.is_null())
            {
                return Err(verification_error(
                    "DOF_MISMATCH",
                    "Studio render enabled DOF without a requested f-stop",
                ));
            }
        }
    }
    match request.focus.as_deref() {
        Some(expected) => {
            if camera_settings.get("focus").and_then(Value::as_str) != Some(expected) {
                return Err(verification_error(
                    "DOF_MISMATCH",
                    "Studio render captured focus target differs from the request",
                ));
            }
            validate3(
                camera_settings
                    .get("focus_object_center_m")
                    .ok_or_else(|| {
                        protocol_error("camera_settings has no focus_object_center_m")
                    })?,
                "camera_settings.focus_object_center_m",
            )?;
        }
        None => {
            if camera_settings
                .get("focus")
                .is_some_and(|value| !value.is_null())
            {
                return Err(verification_error(
                    "DOF_MISMATCH",
                    "Studio render captured focus target without a request",
                ));
            }
        }
    }

    // Mode quality checks.
    let render_settings = capture_obj
        .get("render_settings")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio render capture has no render_settings"))?;
    if u64_field(render_settings, "resolution", "render_settings")? != resolution as u64
        || u64_field(render_settings, "samples", "render_settings")? != samples as u64
        || u64_field(render_settings, "seed", "render_settings")? != seed
        || bool_field(render_settings, "transparent_background", "render_settings")?
            != request.transparent_background
        || render_settings.get("color_mode").and_then(Value::as_str)
            != Some(if request.transparent_background {
                "RGBA"
            } else {
                "RGB"
            })
        || render_settings.get("lighting").and_then(Value::as_str)
            != Some(request.lighting.as_str())
    {
        return Err(verification_error(
            "MODE_QUALITY_MISMATCH",
            "Studio render captured quality/render settings differ from the resolved request",
        ));
    }

    validate_lighting_specs(capture, request.lighting)?;

    // HDRI/world settings.
    let world_settings = capture_obj
        .get("world_settings")
        .filter(|value| value.is_object())
        .ok_or_else(|| protocol_error("Studio render capture has no world_settings"))?;
    let expected_world_mode = if request.hdri.is_some() {
        "hdri"
    } else {
        "flat"
    };
    if world_settings.get("mode").and_then(Value::as_str) != Some(expected_world_mode)
        || !close_enough(
            number_field(world_settings, "strength", "world_settings")?,
            WORLD_STRENGTH,
            1e-6,
        )
    {
        return Err(verification_error(
            "HDRI_MISMATCH",
            "Studio render world mode or strength differs from the request",
        ));
    }
    match hdri_staged {
        Some(path) => {
            let hdri = capture_obj
                .get("hdri")
                .filter(|value| value.is_object())
                .ok_or_else(|| {
                    verification_error(
                        "HDRI_MISMATCH",
                        "Studio render did not load the requested HDRI",
                    )
                })?;
            if !bool_field(hdri, "loaded", "hdri")?
                || hdri.get("source").and_then(Value::as_str) != Some("FILE")
                || hdri.get("name").and_then(Value::as_str) != Some("BK_Studio_Render_HDRI")
            {
                return Err(verification_error(
                    "HDRI_MISMATCH",
                    "Studio render HDRI evidence does not show a loaded FILE image",
                ));
            }
            let size = hdri
                .get("size")
                .and_then(Value::as_array)
                .ok_or_else(|| protocol_error("hdri.size is not an array"))?;
            if size.len() != 2
                || size
                    .iter()
                    .any(|value| value.as_u64().is_none_or(|n| n == 0))
            {
                return Err(verification_error(
                    "HDRI_MISMATCH",
                    "Studio render HDRI has no readable pixel dimensions",
                ));
            }
            let loaded_path = hdri.get("filepath").and_then(Value::as_str).unwrap_or("");
            if !Path::new(loaded_path).ends_with(path.file_name().unwrap_or_default()) {
                return Err(verification_error(
                    "HDRI_MISMATCH",
                    "Studio render HDRI filepath does not point at the staged input",
                ));
            }
        }
        None => {
            if capture_obj
                .get("hdri")
                .is_some_and(|value| !value.is_null())
            {
                return Err(verification_error(
                    "HDRI_MISMATCH",
                    "Studio render loaded an HDRI without a request",
                ));
            }
        }
    }

    let source_lights = capture_obj
        .get("source_lights")
        .and_then(Value::as_array)
        .ok_or_else(|| protocol_error("Studio render capture has no source_lights report"))?;
    for (index, light) in source_lights.iter().enumerate() {
        if !bool_field(light, "hide_during", &format!("source_lights[{index}]"))?
            || !bool_field(light, "hide_restored", &format!("source_lights[{index}]"))?
        {
            return Err(verification_error(
                "SCENE_NOT_RESTORED",
                "Studio render did not mute and restore a source light",
            ));
        }
    }

    let shots = capture_obj
        .get("shots")
        .and_then(Value::as_array)
        .ok_or_else(|| protocol_error("Studio render capture has no shots array"))?;
    if shots.len() != shots_spec.len() {
        return Err(verification_error(
            "RENDER_SHOTS_MISMATCH",
            format!(
                "Studio render returned {} shots, expected {}",
                shots.len(),
                shots_spec.len()
            ),
        ));
    }
    let mut cleaned = Vec::with_capacity(shots.len());
    let mut turntable_distance: Option<f64> = None;
    let mut turntable_distance_mismatch = false;
    let light_specs = lighting_specs(request.lighting);
    for (index, (shot, spec)) in shots.iter().zip(shots_spec.iter()).enumerate() {
        let label = format!("shots[{index}] ({})", spec.name);
        if shot.get("name").and_then(Value::as_str) != Some(spec.name.as_str())
            || shot.get("kind").and_then(Value::as_str)
                != Some(match spec.kind {
                    ShotKind::View => "view",
                    ShotKind::Turntable => "turntable",
                })
            || shot.get("file").and_then(Value::as_str) != Some(spec.file.as_str())
            || shot.get("view").and_then(Value::as_str) != spec.view.map(StudioView::as_str)
        {
            return Err(protocol_error(format!(
                "{label} identity/order differs from the resolved shot list"
            )));
        }
        match spec.angle_deg {
            Some(expected) => {
                let actual = number_field(shot, "angle_deg", &label)?;
                if !close_enough(actual, expected, 1e-6) {
                    return Err(protocol_error(format!(
                        "{label} turntable angle differs from the expected orbit"
                    )));
                }
            }
            None => {
                if shot.get("angle_deg").is_some_and(|value| !value.is_null()) {
                    return Err(protocol_error(format!(
                        "{label} view shot unexpectedly has an angle"
                    )));
                }
            }
        }

        let camera = shot
            .get("camera")
            .filter(|value| value.is_object())
            .ok_or_else(|| protocol_error(format!("{label} has no camera snapshot")))?;
        if camera.get("type").and_then(Value::as_str) != Some("PERSP")
            || camera.get("sensor_fit").and_then(Value::as_str) != Some("HORIZONTAL")
            || !close_enough(
                number_field(camera, "lens_mm", &format!("{label}.camera"))?,
                lens_mm,
                1e-5,
            )
            || !close_enough(
                number_field(camera, "sensor_width_mm", &format!("{label}.camera"))?,
                SENSOR_WIDTH_MM,
                1e-5,
            )
            || !close_enough(
                number_field(camera, "shift_x", &format!("{label}.camera"))?,
                0.0,
                1e-6,
            )
            || !close_enough(
                number_field(camera, "shift_y", &format!("{label}.camera"))?,
                0.0,
                1e-6,
            )
        {
            return Err(verification_error(
                "CAMERA_MISMATCH",
                format!("{label} camera lens/sensor/shift differs from the request"),
            ));
        }
        let matrix = array_16(
            camera
                .get("matrix_world")
                .ok_or_else(|| protocol_error(format!("{label} camera has no matrix_world")))?,
            &format!("{label}.camera.matrix_world"),
        )?;
        let actual_view_direction = validate3(
            camera
                .get("view_direction")
                .ok_or_else(|| protocol_error(format!("{label} camera has no view_direction")))?,
            &format!("{label}.camera.view_direction"),
        )?;
        let matrix_view_direction = normalize3([matrix[2], matrix[6], matrix[10]]);
        let expected_direction = expected_view_direction(spec);
        if dot3(actual_view_direction, expected_direction) < 0.9999
            || dot3(matrix_view_direction, expected_direction) < 0.9999
        {
            return Err(verification_error(
                "CAMERA_MISMATCH",
                format!("{label} camera orientation does not match the requested view"),
            ));
        }
        let unit_scale = number_field(shot, "unit_scale_length", &label)?;
        if !(unit_scale.is_finite() && unit_scale > 0.0) {
            return Err(protocol_error(format!(
                "{label} unit_scale_length is invalid"
            )));
        }
        let framing = shot
            .get("framing")
            .filter(|value| value.is_object())
            .ok_or_else(|| protocol_error(format!("{label} has no framing block")))?;
        let center = validate3(
            framing
                .get("center_m")
                .ok_or_else(|| protocol_error(format!("{label} framing has no center_m")))?,
            &format!("{label}.framing.center_m"),
        )?;
        if (0..3).any(|channel| !close_enough(center[channel], expected_center[channel], 1e-4)) {
            return Err(verification_error(
                "AUTO_FRAMING_FAILED",
                format!("{label} framing center differs from the framing bounds center"),
            ));
        }
        let distance = number_field(framing, "distance_m", &format!("{label}.framing"))?;
        let frame_width = number_field(framing, "frame_width_m", &format!("{label}.framing"))?;
        let pixels_per_meter =
            number_field(framing, "pixels_per_meter", &format!("{label}.framing"))?;
        if !(distance > 0.0 && frame_width > 0.0 && pixels_per_meter > 0.0) {
            return Err(verification_error(
                "AUTO_FRAMING_FAILED",
                format!("{label} framing distance or scale is not positive"),
            ));
        }
        if !close_enough(
            number_field(camera, "distance_m", &format!("{label}.camera"))?,
            distance,
            1e-4,
        ) || !close_enough(
            number_field(camera, "frame_width_m", &format!("{label}.camera"))?,
            frame_width,
            1e-4,
        ) || !close_enough(
            number_field(camera, "pixels_per_meter", &format!("{label}.camera"))?,
            pixels_per_meter,
            1e-3,
        ) {
            return Err(verification_error(
                "CAMERA_MISMATCH",
                format!("{label} camera framing metrics disagree with the framing report"),
            ));
        }
        let camera_location_bu = [matrix[3], matrix[7], matrix[11]];
        let camera_location_m = [
            camera_location_bu[0] * unit_scale,
            camera_location_bu[1] * unit_scale,
            camera_location_bu[2] * unit_scale,
        ];
        let delta = [
            camera_location_m[0] - center[0],
            camera_location_m[1] - center[1],
            camera_location_m[2] - center[2],
        ];
        let delta_length = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
        if !delta_length.is_finite()
            || delta_length <= 0.0
            || dot3(normalize3(delta), expected_direction) < 0.9999
            || !close_enough(delta_length, distance, 0.005 * distance.max(0.001))
        {
            return Err(verification_error(
                "CAMERA_MISMATCH",
                format!("{label} camera location does not match the requested view and distance"),
            ));
        }
        let projection = project_bounds(camera, framing_bounds, unit_scale, lens_mm)?;
        let reported_bounds = framing
            .get("projected_bounds_ndc")
            .and_then(Value::as_array)
            .ok_or_else(|| protocol_error(format!("{label} has no projected_bounds_ndc")))?;
        if reported_bounds.len() != 4 {
            return Err(protocol_error(format!(
                "{label} projected_bounds_ndc must have four numbers"
            )));
        }
        let reported_numbers: Vec<f64> = reported_bounds
            .iter()
            .map(|value| value.as_f64().unwrap_or(f64::NAN))
            .collect();
        let expected_projection = [
            projection.min_u,
            projection.min_v,
            projection.max_u,
            projection.max_v,
        ];
        for (got, expected) in reported_numbers.iter().zip(expected_projection.iter()) {
            if !close_enough(*got, *expected, 0.01) {
                return Err(verification_error(
                    "AUTO_FRAMING_FAILED",
                    format!("{label} projected bounds differ from the actual camera transform"),
                ));
            }
        }
        if projection.max_abs > 0.92
            || projection.max_abs <= 0.02
            || (projection.max_u - projection.min_u).max(projection.max_v - projection.min_v) < 0.25
        {
            return Err(verification_error(
                "AUTO_FRAMING_FAILED",
                format!(
                    "{label} auto-framing leaves the subject clipped, tiny, or off-frame (max_abs={:.4})",
                    projection.max_abs
                ),
            ));
        }
        if !bool_field(
            framing,
            "projected_inside_frame",
            &format!("{label}.framing"),
        )? {
            return Err(verification_error(
                "AUTO_FRAMING_FAILED",
                format!("{label} did not report the subject inside the frame"),
            ));
        }
        let clip_start = number_field(camera, "clip_start_bu", &format!("{label}.camera"))?;
        let clip_end = number_field(camera, "clip_end_bu", &format!("{label}.camera"))?;
        if !(clip_start > 0.0 && clip_end > clip_start)
            || clip_start >= projection.min_depth
            || clip_end <= projection.max_depth
        {
            return Err(verification_error(
                "CAMERA_MISMATCH",
                format!("{label} camera clipping does not cover the framed geometry"),
            ));
        }
        let dof = camera
            .get("dof")
            .filter(|value| value.is_object())
            .ok_or_else(|| protocol_error(format!("{label} camera has no dof block")))?;
        match request.dof_fstop {
            Some(expected_fstop) => {
                if !bool_field(dof, "use_dof", &format!("{label}.camera.dof"))?
                    || !close_enough(
                        number_field(dof, "aperture_fstop", &format!("{label}.camera.dof"))?,
                        expected_fstop,
                        1e-4,
                    )
                {
                    return Err(verification_error(
                        "DOF_MISMATCH",
                        format!("{label} camera DOF f-stop is not applied"),
                    ));
                }
                let focus_distance =
                    number_field(dof, "focus_distance_m", &format!("{label}.camera.dof"))?;
                let expected_focus_distance = number_field(
                    dof,
                    "focus_distance_expected_m",
                    &format!("{label}.camera.dof"),
                )
                .map_err(|_| {
                    verification_error(
                        "DOF_MISMATCH",
                        format!("{label} camera DOF has no expected focus distance"),
                    )
                })?;
                let focus_target = validate3(
                    dof.get("focus_target").ok_or_else(|| {
                        protocol_error(format!("{label} DOF has no focus_target"))
                    })?,
                    &format!("{label}.camera.dof.focus_target"),
                )?;
                let physical_distance = ((camera_location_m[0] - focus_target[0]).powi(2)
                    + (camera_location_m[1] - focus_target[1]).powi(2)
                    + (camera_location_m[2] - focus_target[2]).powi(2))
                .sqrt();
                if !focus_distance.is_finite()
                    || focus_distance <= 0.0
                    || !close_enough(focus_distance, expected_focus_distance, 1e-4)
                    || !close_enough(focus_distance, physical_distance, 1e-3)
                {
                    return Err(verification_error(
                        "DOF_MISMATCH",
                        format!("{label} camera DOF focus distance is inconsistent"),
                    ));
                }
                if let Some(focus_id) = request.focus.as_deref() {
                    let focus_center = validate3(
                        camera_settings
                            .get("focus_object_center_m")
                            .ok_or_else(|| {
                                protocol_error("camera_settings has no focus_object_center_m")
                            })?,
                        "camera_settings.focus_object_center_m",
                    )?;
                    let _ = focus_id;
                    if (0..3).any(|channel| {
                        !close_enough(focus_target[channel], focus_center[channel], 1e-4)
                    }) {
                        return Err(verification_error(
                            "DOF_MISMATCH",
                            format!("{label} camera DOF focus point differs from the requested focus MESH"),
                        ));
                    }
                }
            }
            None => {
                if bool_field(dof, "use_dof", &format!("{label}.camera.dof"))? {
                    return Err(verification_error(
                        "DOF_MISMATCH",
                        format!("{label} camera enabled DOF without a request"),
                    ));
                }
            }
        }
        if spec.kind == ShotKind::Turntable {
            match turntable_distance {
                None => turntable_distance = Some(distance),
                Some(first) if !close_enough(first, distance, 1e-4) => {
                    turntable_distance_mismatch = true;
                }
                _ => {}
            }
        }

        validate_shot_lights(
            shot,
            light_specs,
            frame_width,
            unit_scale,
            center,
            &matrix,
            &label,
        )?;

        let world = shot
            .get("world")
            .filter(|value| value.is_object())
            .ok_or_else(|| protocol_error(format!("{label} has no world snapshot")))?;
        if world.get("name").and_then(Value::as_str) != Some("BK_Studio_Render_World")
            || !bool_field(world, "use_nodes", &format!("{label}.world"))?
            || !close_enough(
                number_field(world, "background_strength", &format!("{label}.world"))?,
                WORLD_STRENGTH,
                1e-5,
            )
        {
            return Err(verification_error(
                "HDRI_MISMATCH",
                format!("{label} world snapshot differs from the studio world"),
            ));
        }
        let node_types = world
            .get("node_types")
            .and_then(Value::as_array)
            .ok_or_else(|| protocol_error(format!("{label} world has no node_types")))?;
        let has_type = |name: &str| node_types.iter().any(|value| value.as_str() == Some(name));
        if !has_type("OUTPUT_WORLD") || !has_type("BACKGROUND") {
            return Err(verification_error(
                "HDRI_MISMATCH",
                format!("{label} world misses required shader nodes"),
            ));
        }
        match hdri_staged {
            Some(_) => {
                if !has_type("TEX_ENVIRONMENT") {
                    return Err(verification_error(
                        "HDRI_MISMATCH",
                        format!("{label} world has no environment texture node"),
                    ));
                }
                let env = world
                    .get("environment_image")
                    .filter(|value| value.is_object())
                    .ok_or_else(|| {
                        verification_error(
                            "HDRI_MISMATCH",
                            format!("{label} world has no environment image"),
                        )
                    })?;
                if env.get("name").and_then(Value::as_str) != Some("BK_Studio_Render_HDRI") {
                    return Err(verification_error(
                        "HDRI_MISMATCH",
                        format!("{label} world environment image is not the loaded HDRI"),
                    ));
                }
            }
            None => {
                if world
                    .get("environment_image")
                    .is_some_and(|value| !value.is_null())
                {
                    return Err(verification_error(
                        "HDRI_MISMATCH",
                        format!("{label} world unexpectedly references an environment image"),
                    ));
                }
                let color = validate3(
                    world
                        .get("background_color")
                        .ok_or_else(|| protocol_error(format!("{label} world has no color")))?,
                    &format!("{label}.world.background_color"),
                )?;
                if (0..3).any(|channel| !close_enough(color[channel], WORLD_COLOR[channel], 1e-5)) {
                    return Err(verification_error(
                        "HDRI_MISMATCH",
                        format!("{label} flat world color differs from the studio world"),
                    ));
                }
            }
        }

        let render_state = shot
            .get("render_state")
            .filter(|value| value.is_object())
            .ok_or_else(|| protocol_error(format!("{label} has no render_state")))?;
        if render_state.get("engine").and_then(Value::as_str) != Some("CYCLES")
            || render_state.get("device").and_then(Value::as_str) != Some("CPU")
            || u64_field(render_state, "samples", &format!("{label}.render_state"))?
                != samples as u64
            || u64_field(render_state, "seed", &format!("{label}.render_state"))? != seed
            || u64_field(
                render_state,
                "resolution_x",
                &format!("{label}.render_state"),
            )? != resolution as u64
            || u64_field(
                render_state,
                "resolution_y",
                &format!("{label}.render_state"),
            )? != resolution as u64
            || u64_field(
                render_state,
                "resolution_percentage",
                &format!("{label}.render_state"),
            )? != 100
            || bool_field(
                render_state,
                "use_animated_seed",
                &format!("{label}.render_state"),
            )?
            || bool_field(
                render_state,
                "use_adaptive_sampling",
                &format!("{label}.render_state"),
            )?
            || bool_field(
                render_state,
                "use_denoising",
                &format!("{label}.render_state"),
            )?
            || bool_field(
                render_state,
                "use_compositing",
                &format!("{label}.render_state"),
            )?
            || bool_field(
                render_state,
                "use_sequencer",
                &format!("{label}.render_state"),
            )?
            || bool_field(
                render_state,
                "use_freestyle",
                &format!("{label}.render_state"),
            )?
            || bool_field(
                render_state,
                "film_transparent",
                &format!("{label}.render_state"),
            )? != request.transparent_background
            || render_state.get("format").and_then(Value::as_str) != Some("PNG")
            || render_state.get("color_depth").and_then(Value::as_str) != Some("8")
            || render_state.get("color_mode").and_then(Value::as_str)
                != Some(if request.transparent_background {
                    "RGBA"
                } else {
                    "RGB"
                })
        {
            return Err(verification_error(
                "MODE_QUALITY_MISMATCH",
                format!("{label} actual render state differs from the locked request"),
            ));
        }
        let color = shot
            .get("color_management")
            .filter(|value| value.is_object())
            .ok_or_else(|| protocol_error(format!("{label} has no color_management")))?;
        if color.get("display_device").and_then(Value::as_str) != Some("sRGB")
            || color.get("view_transform").and_then(Value::as_str) != Some("Standard")
            || color.get("look").and_then(Value::as_str) != Some("None")
            || !close_enough(
                number_field(color, "exposure", &format!("{label}.color_management"))?,
                0.0,
                1e-6,
            )
            || !close_enough(
                number_field(color, "gamma", &format!("{label}.color_management"))?,
                1.0,
                1e-6,
            )
            || bool_field(
                color,
                "use_curve_mapping",
                &format!("{label}.color_management"),
            )?
        {
            return Err(verification_error(
                "COLOR_MANAGEMENT_MISMATCH",
                format!("{label} color management differs from the locked studio rig"),
            ));
        }
        let render = shot
            .get("render")
            .filter(|value| value.is_object())
            .ok_or_else(|| protocol_error(format!("{label} has no render reply")))?;
        let expected_work_path = work_renders.join(&spec.file);
        if render.get("engine").and_then(Value::as_str) != Some("CYCLES")
            || render.get("device").and_then(Value::as_str) != Some("CPU")
            || u64_field(render, "width", &format!("{label}.render"))? != resolution as u64
            || u64_field(render, "height", &format!("{label}.render"))? != resolution as u64
            || u64_field(render, "samples", &format!("{label}.render"))? != samples as u64
            || render
                .get("stats")
                .and_then(|stats| stats.get("is_blank"))
                .and_then(Value::as_bool)
                != Some(false)
            || Path::new(render.get("path").and_then(Value::as_str).unwrap_or(""))
                != expected_work_path
        {
            return Err(verification_error(
                "RENDER_FAILED",
                format!("{label} render reply differs from the requested Cycles CPU render"),
            ));
        }
        let readback = analyze_render_png(
            &expected_work_path,
            resolution,
            request.transparent_background,
            &spec.relative_path,
        )?;
        if !bool_field(&readback, "non_empty", &format!("{label}.readback"))? {
            return Err(verification_error(
                if request.transparent_background {
                    "TRANSPARENT_BACKGROUND_FAILED"
                } else {
                    "EMPTY_RENDER"
                },
                format!("{label} PNG readback failed non-empty or transparency checks"),
            )
            .details(readback));
        }
        let clean_render = json!({
            "engine": render.get("engine").cloned().unwrap_or(Value::Null),
            "device": render.get("device").cloned().unwrap_or(Value::Null),
            "width": render.get("width").cloned().unwrap_or(Value::Null),
            "height": render.get("height").cloned().unwrap_or(Value::Null),
            "samples": render.get("samples").cloned().unwrap_or(Value::Null),
            "frame": render.get("frame").cloned().unwrap_or(Value::Null),
            "bytes": render.get("bytes").cloned().unwrap_or(Value::Null),
            "stats": render.get("stats").cloned().unwrap_or(Value::Null),
        });
        let mut clean_world = world.clone();
        if let Some(env) = clean_world
            .get_mut("environment_image")
            .and_then(Value::as_object_mut)
        {
            env.remove("filepath");
            env.insert(
                "staged_file".into(),
                json!(hdri_staged
                    .and_then(|path| path.file_name())
                    .and_then(|name| name.to_str())),
            );
        }
        cleaned.push(json!({
            "name": spec.name,
            "kind": match spec.kind { ShotKind::View => "view", ShotKind::Turntable => "turntable" },
            "view": spec.view.map(StudioView::as_str),
            "angle_deg": spec.angle_deg,
            "path": spec.relative_path,
            "camera": camera,
            "framing": framing,
            "lights": shot.get("lights").cloned().unwrap_or(Value::Null),
            "world": clean_world,
            "render_state": render_state,
            "color_management": color,
            "render": clean_render,
            "readback": readback,
        }));
    }
    if turntable_distance_mismatch {
        return Err(verification_error(
            "AUTO_FRAMING_FAILED",
            "Turntable frames did not keep one fixed orbit distance",
        ));
    }
    Ok((cleaned, frame_center_captured))
}

struct OutputFile {
    work_name: String,
    relative_path: String,
    sha256: String,
    bytes: u64,
}

fn publish_render_outputs(
    out_root: &Path,
    mode_dir: &Path,
    evidence_path: &Path,
    work_renders: &Path,
    outputs: &[OutputFile],
    evidence: &mut Value,
) -> Result<(), BkError> {
    let mut created_files: Vec<PathBuf> = Vec::new();
    let mut created_dirs: Vec<PathBuf> = Vec::new();
    let cleanup = |files: &[PathBuf], dirs: &[PathBuf]| {
        for path in files {
            let _ = fs::remove_file(path);
        }
        for path in dirs.iter().rev() {
            let _ = fs::remove_dir(path);
        }
    };
    if !out_root.exists() {
        fs::create_dir_all(out_root).map_err(|err| {
            io_error(format!(
                "Could not create studio render output root {}: {err}",
                out_root.display()
            ))
        })?;
        created_dirs.push(out_root.to_path_buf());
    }
    if let Err(err) = fs::create_dir(mode_dir) {
        let code = if err.kind() == std::io::ErrorKind::AlreadyExists {
            "OUTPUT_EXISTS"
        } else {
            "IO_ERROR"
        };
        return Err(BkError::new(
            code,
            format!(
                "Could not create studio render mode directory {}: {err}",
                mode_dir.display()
            ),
            if code == "OUTPUT_EXISTS" {
                EXIT_STATE
            } else {
                EXIT_ERROR
            },
        ));
    }
    created_dirs.push(mode_dir.to_path_buf());
    let renders_dir = mode_dir.join("renders");
    if let Err(err) = fs::create_dir(&renders_dir) {
        cleanup(&created_files, &created_dirs);
        return Err(io_error(format!(
            "Could not create studio render directory {}: {err}",
            renders_dir.display()
        )));
    }
    created_dirs.push(renders_dir.clone());

    for output in outputs {
        let source = work_renders.join(&output.work_name);
        let bytes = match fs::read(&source) {
            Ok(bytes) => bytes,
            Err(err) => {
                cleanup(&created_files, &created_dirs);
                return Err(io_error(format!(
                    "Could not read studio work render {}: {err}",
                    source.display()
                )));
            }
        };
        let destination = out_root.join(&output.relative_path);
        let mut file = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&destination)
        {
            Ok(file) => file,
            Err(err) => {
                cleanup(&created_files, &created_dirs);
                let code = if err.kind() == std::io::ErrorKind::AlreadyExists {
                    "OUTPUT_EXISTS"
                } else {
                    "IO_ERROR"
                };
                return Err(BkError::new(
                    code,
                    format!(
                        "Could not create studio render output {}: {err}",
                        destination.display()
                    ),
                    if code == "OUTPUT_EXISTS" {
                        EXIT_STATE
                    } else {
                        EXIT_ERROR
                    },
                ));
            }
        };
        created_files.push(destination.clone());
        if let Err(err) = file.write_all(&bytes).and_then(|_| file.flush()) {
            cleanup(&created_files, &created_dirs);
            return Err(io_error(format!(
                "Could not write studio render output {}: {err}",
                destination.display()
            )));
        }
        drop(file);
        let readback = match decode_png(&destination) {
            Ok(image) => image,
            Err(err) => {
                cleanup(&created_files, &created_dirs);
                return Err(err);
            }
        };
        if readback.sha256 != output.sha256 || readback.bytes != output.bytes {
            cleanup(&created_files, &created_dirs);
            return Err(verification_error(
                "RENDER_READBACK_FAILED",
                format!(
                    "Published render {} differs from the verified work file",
                    destination.display()
                ),
            ));
        }
    }
    if let Some(checks) = evidence.get_mut("checks").and_then(Value::as_object_mut) {
        checks.insert("outputs_published_and_read_back".into(), json!(true));
    }
    let mut evidence_bytes = serde_json::to_vec_pretty(evidence)
        .map_err(|err| io_error(format!("Could not serialize studio render evidence: {err}")))?;
    evidence_bytes.push(b'\n');
    let mut evidence_file = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(evidence_path)
    {
        Ok(file) => file,
        Err(err) => {
            cleanup(&created_files, &created_dirs);
            return Err(io_error(format!(
                "Could not create studio render evidence {}: {err}",
                evidence_path.display()
            )));
        }
    };
    created_files.push(evidence_path.to_path_buf());
    if let Err(err) = evidence_file
        .write_all(&evidence_bytes)
        .and_then(|_| evidence_file.flush())
    {
        drop(evidence_file);
        cleanup(&created_files, &created_dirs);
        return Err(io_error(format!(
            "Could not write studio render evidence {}: {err}",
            evidence_path.display()
        )));
    }
    let _ = created_files; // all outputs stay on success
    Ok(())
}

/// Render a controlled review or final studio batch into
/// `<out_root>/<mode>/renders/` and `<out_root>/<mode>/render.json`.
pub fn render_studio(config: &Config, request: &StudioRenderRequest) -> Result<Value, BkError> {
    let (resolution, samples, seed) = resolve_quality(request)?;
    let (lens_mm, _dof_fstop, _focus) = validate_request_inputs(request)?;
    let shots_spec = resolve_shots(request)?;
    let out_root = resolve_output_path(config, &request.out_root)?;
    let mode_dir = out_root.join(request.mode.as_str());
    output_root_guard(&out_root, &mode_dir)?;
    let renders_dir = mode_dir.join("renders");
    let evidence_path = mode_dir.join("render.json");
    for path in [&renders_dir, &evidence_path] {
        if fs::symlink_metadata(path).is_ok() {
            return Err(BkError::state(
                "OUTPUT_EXISTS",
                format!("Studio render output already exists: {}", path.display()),
            )
            .details(json!({ "path": path.display().to_string(), "published": false })));
        }
    }

    let glb = resolve_existing_path(&request.glb)?;
    if !glb.is_file() {
        return Err(BkError::new(
            "NOT_FOUND",
            format!("Studio render GLB input is not a file: {}", glb.display()),
            EXIT_NOT_FOUND,
        ));
    }
    if glb
        .extension()
        .is_none_or(|ext| !ext.eq_ignore_ascii_case("glb"))
    {
        return Err(BkError::usage(
            "INVALID_PATH",
            format!("Studio render input must be a .glb file: {}", glb.display()),
        ));
    }
    let (input_report_path, input_path_kind) = report_path(&glb, &out_root);
    let input_bytes = fs::read(&glb)
        .map_err(|err| io_error(format!("Could not read {}: {err}", glb.display())))?;
    let input_sha_before = sha256_hex(&input_bytes);
    let input_bytes_before = input_bytes.len() as u64;
    let (_glb_document, expected_contract) = validate_glb_source(&input_bytes, &glb)?;

    type HdriInput = (PathBuf, String, String, u64, Vec<u8>, &'static str);
    let hdri_input: Option<HdriInput> = if let Some(path) = &request.hdri {
        let hdri = resolve_existing_path(path)?;
        if !hdri.is_file() {
            return Err(BkError::new(
                "NOT_FOUND",
                format!("Studio render HDRI input is not a file: {}", hdri.display()),
                EXIT_NOT_FOUND,
            ));
        }
        let extension = hdri
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase())
            .unwrap_or_default();
        if extension != "hdr" && extension != "exr" {
            return Err(BkError::usage(
                "INVALID_PATH",
                format!(
                    "Studio render HDRI must be .hdr or .exr: {}",
                    hdri.display()
                ),
            ));
        }
        let bytes = fs::read(&hdri)
            .map_err(|err| io_error(format!("Could not read {}: {err}", hdri.display())))?;
        if bytes.is_empty() {
            return Err(verification_error(
                "HDRI_MISMATCH",
                format!("Studio render HDRI is empty: {}", hdri.display()),
            ));
        }
        let (report, kind) = report_path(&hdri, &out_root);
        let sha = sha256_hex(&bytes);
        let byte_len = bytes.len() as u64;
        Some((hdri, report, sha, byte_len, bytes, kind))
    } else {
        None
    };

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
            format!("Studio render requires Baku {EXPECTED_BA_VERSION}; found '{version}'."),
            EXIT_ERROR,
        )
        .fix_hint(
            "Install Baku v0.7.5 and point BK_BA or PATH at its ba executable (see docs/runtime.md).",
        ));
    }

    let work = tempfile::tempdir().map_err(|err| {
        io_error(format!(
            "Could not create isolated studio render work directory: {err}"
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
    fs::write(&script_glb, &input_bytes).map_err(|err| {
        io_error(format!(
            "Could not stage raw GLB for studio render {}: {err}",
            script_glb.display()
        ))
    })?;
    let staged_hdri = if let Some((hdri_path, _, _, _, bytes, _)) = &hdri_input {
        // Use the original extension lowercased; Baku infers the image format from it.
        let ext = hdri_path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("hdr")
            .to_ascii_lowercase();
        let path = work.path().join(format!("input.{ext}"));
        fs::write(&path, bytes).map_err(|err| {
            io_error(format!(
                "Could not stage HDRI for studio render {}: {err}",
                path.display()
            ))
        })?;
        Some(path)
    } else {
        None
    };

    let adapter = BaAdapter::new(base.path.clone(), runtime_dir);
    let _shutdown = ShutdownGuard {
        adapter: &adapter,
        session: RENDER_SESSION,
    };
    commands::sync_mutation(
        &adapter,
        RENDER_SESSION,
        "session.reset",
        json!({ "width": 64, "height": 64 }),
        false,
    )?;
    let import_reply = commands::sync_mutation(
        &adapter,
        RENDER_SESSION,
        "script.run",
        json!({
            "code": include_str!("../../scripts/glb.js"),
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
    let inspection_before = commands::inspect_scene(&adapter, RENDER_SESSION)?;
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
    let fingerprint_before =
        commands::start_fingerprint(&adapter, RENDER_SESSION, &inspection_before)?;

    let mut script_params = Map::new();
    script_params.insert("action".into(), json!("render"));
    script_params.insert("glb".into(), json!(script_glb.display().to_string()));
    script_params.insert("out_dir".into(), json!(work_renders.display().to_string()));
    script_params.insert("mode".into(), json!(request.mode.as_str()));
    script_params.insert("resolution".into(), json!(resolution));
    script_params.insert("samples".into(), json!(samples));
    script_params.insert("seed".into(), json!(seed));
    script_params.insert(
        "views".into(),
        json!(shots_spec
            .iter()
            .filter_map(|shot| shot.view.map(StudioView::as_str))
            .collect::<Vec<_>>()),
    );
    if let Some(frames) = request.turntable {
        script_params.insert("turntable".into(), json!(frames));
    }
    if let Some(target) = &request.target {
        script_params.insert("target".into(), json!(target));
    }
    script_params.insert("lens_mm".into(), json!(lens_mm));
    if let Some(fstop) = request.dof_fstop {
        script_params.insert("dof_fstop".into(), json!(fstop));
    }
    if let Some(focus) = &request.focus {
        script_params.insert("focus".into(), json!(focus));
    }
    script_params.insert("lighting".into(), json!(request.lighting.as_str()));
    script_params.insert(
        "transparent_background".into(),
        json!(request.transparent_background),
    );
    if let Some(path) = &staged_hdri {
        script_params.insert("hdri".into(), json!(path.display().to_string()));
    }
    let capture_reply = commands::sync_mutation(
        &adapter,
        RENDER_SESSION,
        "script.run",
        json!({
            "code": include_str!("../../scripts/render.js"),
            "root": work.path().display().to_string(),
            "params": Value::Object(script_params),
        }),
        true,
    )?;
    let capture = commands::script_result(capture_reply)?;
    let (shots, _frame_center) = validate_capture(
        &capture,
        request,
        &expected_contract,
        &shots_spec,
        resolution,
        samples,
        seed,
        lens_mm,
        &work_renders,
        staged_hdri.as_deref(),
    )?;

    let inspection_after = commands::inspect_scene(&adapter, RENDER_SESSION)?;
    let fingerprint_after =
        commands::start_fingerprint(&adapter, RENDER_SESSION, &inspection_after)?;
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
            "Reopened GLB scene differs from its baseline after studio render cleanup",
        )
        .details(json!({
            "inspection_unchanged": inspection_unchanged,
            "scene_fingerprint_unchanged": scene_fingerprint_unchanged,
        })));
    }
    let input_sha_after = sha256_hex(
        &fs::read(&glb)
            .map_err(|err| io_error(format!("Could not read {}: {err}", glb.display())))?,
    );
    if input_sha_after != input_sha_before {
        return Err(verification_error(
            "SOURCE_CHANGED",
            format!("Source GLB changed during studio render: {}", glb.display()),
        ));
    }
    let mut hdri_evidence = Value::Null;
    if let Some((hdri_path, report, sha_before, byte_len, bytes, path_kind)) = &hdri_input {
        let _ = bytes;
        let sha_after =
            sha256_hex(&fs::read(hdri_path).map_err(|err| {
                io_error(format!("Could not read {}: {err}", hdri_path.display()))
            })?);
        if &sha_after != sha_before {
            return Err(verification_error(
                "SOURCE_CHANGED",
                format!(
                    "Source HDRI changed during studio render: {}",
                    hdri_path.display()
                ),
            ));
        }
        let mut loaded_image = capture.get("hdri").cloned().unwrap_or(Value::Null);
        if let Some(object) = loaded_image.as_object_mut() {
            object.remove("filepath");
            object.insert(
                "staged_file".into(),
                json!(staged_hdri
                    .as_ref()
                    .and_then(|path| path.file_name())
                    .and_then(|name| name.to_str())),
            );
        }
        hdri_evidence = json!({
            "path": report,
            "path_kind": path_kind,
            "sha256": sha_before,
            "sha256_after": sha_after,
            "bytes": byte_len,
            "unchanged": true,
            "loaded": true,
            "image": loaded_image,
        });
    }
    let scene_fingerprint_sha = sha256_json(&scene_before);
    let outputs: Vec<OutputFile> = shots_spec
        .iter()
        .zip(shots.iter())
        .map(|(spec, shot)| OutputFile {
            work_name: spec.file.clone(),
            relative_path: spec.relative_path.clone(),
            sha256: shot["readback"]["sha256"]
                .as_str()
                .expect("validated readback sha")
                .to_string(),
            bytes: shot["readback"]["bytes"]
                .as_u64()
                .expect("validated readback bytes"),
        })
        .collect();
    let output_paths: Vec<String> = shots_spec
        .iter()
        .map(|shot| shot.relative_path.clone())
        .collect();
    let normalized_views: Vec<&str> = shots_spec
        .iter()
        .filter_map(|shot| shot.view.map(StudioView::as_str))
        .collect();
    let request_target = request.target.clone();
    let request_focus = request.focus.clone();
    let hdri_path_relative = hdri_input.as_ref().map(|item| item.1.clone());
    let evidence_quality = json!({
        "mode": request.mode.as_str(),
        "resolution": resolution,
        "samples": samples,
        "seed": seed,
        "default_resolution": request.mode.default_resolution(),
        "default_samples": request.mode.default_samples(),
        "minimum_resolution": if request.mode == StudioMode::Final { 1024 } else { 16 },
        "minimum_samples": if request.mode == StudioMode::Final { 16 } else { 1 },
        "maximum_resolution": if request.mode == StudioMode::Review { 1024 } else { 8192 },
        "maximum_samples": if request.mode == StudioMode::Review { 16 } else { 65535 },
        "review_fast_path": request.mode == StudioMode::Review,
        "final_delivery_floor": request.mode == StudioMode::Final,
    });
    let evidence_runtime = json!({
        "version": version,
        "expected_version": EXPECTED_BA_VERSION,
        "engine": "CYCLES",
        "device": "CPU",
        "scene_build": "reopened_final_glb",
    });
    let evidence_input = json!({
        "path": input_report_path,
        "path_kind": input_path_kind,
        "sha256": input_sha_before,
        "bytes": input_bytes_before,
        "sha256_after": input_sha_after,
        "unchanged": true,
    });
    let evidence_reopen = json!({
        "fresh_session": true,
        "isolated_runtime": true,
        "session": RENDER_SESSION,
        "import": import_result,
        "inspection": inspection_before,
    });
    let evidence_request = json!({
        "target": request_target,
        "views": normalized_views,
        "turntable": request.turntable,
        "lens_mm": lens_mm,
        "dof_fstop": _dof_fstop,
        "focus": request_focus,
        "lighting": request.lighting.as_str(),
        "hdri": hdri_path_relative,
        "transparent_background": request.transparent_background,
        "resolution": resolution,
        "samples": samples,
        "seed": seed,
    });
    let evidence_checks = json!({
        "fresh_glb_reopen": true,
        "raw_glb_contract_verified": true,
        "backface_culling_faithful": true,
        "input_digest_bound": true,
        "hdri_digest_bound": hdri_input.is_some(),
        "target_selection_bound": true,
        "auto_framing_verified": true,
        "camera_transform_verified": true,
        "lens_applied": true,
        "dof_policy_verified": true,
        "dof_enabled": request.dof_fstop.is_some(),
        "lighting_applied": true,
        "world_verified": true,
        "hdri_loaded": request.hdri.is_some(),
        "transparent_policy_verified": true,
        "transparent_background_enabled": request.transparent_background,
        "mode_quality_valid": true,
        "renders_non_empty": true,
        "outputs_published_and_read_back": false,
        "source_unchanged": true,
        "scene_restored": true,
    });
    let evidence_isolation = json!({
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
        "studio_cleanup": capture.get("cleanup").cloned().unwrap_or(Value::Null),
        "outputs_fresh": true,
    });
    let mut evidence_doc = Map::new();
    evidence_doc.insert("schema".into(), json!(STUDIO_RENDER_SCHEMA));
    evidence_doc.insert(
        "method".into(),
        json!("controlled_cycles_cpu_studio_render"),
    );
    evidence_doc.insert("mode".into(), json!(request.mode.as_str()));
    evidence_doc.insert("quality".into(), evidence_quality);
    evidence_doc.insert("runtime".into(), evidence_runtime);
    evidence_doc.insert(
        "evidence_path".into(),
        json!(format!("{}/render.json", request.mode.as_str())),
    );
    evidence_doc.insert("input".into(), evidence_input);
    evidence_doc.insert("hdri".into(), hdri_evidence);
    evidence_doc.insert("reopen".into(), evidence_reopen);
    evidence_doc.insert("request".into(), evidence_request);
    for key in [
        "target",
        "framing_bounds",
        "frame_center_m",
        "frame_radius_m",
        "camera_settings",
        "lighting",
        "world_settings",
        "render_settings",
        "culling",
        "source_lights",
    ] {
        evidence_doc.insert(key.into(), capture.get(key).cloned().unwrap_or(Value::Null));
    }
    evidence_doc.insert("asset_contract".into(), expected_contract);
    evidence_doc.insert("output_paths".into(), json!(output_paths));
    evidence_doc.insert("shots".into(), json!(shots));
    evidence_doc.insert("checks".into(), evidence_checks);
    evidence_doc.insert("isolation".into(), evidence_isolation);
    let mut evidence_doc = Value::Object(evidence_doc);
    publish_render_outputs(
        &out_root,
        &mode_dir,
        &evidence_path,
        &work_renders,
        &outputs,
        &mut evidence_doc,
    )?;
    Ok(evidence_doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(mode: StudioMode) -> StudioRenderRequest {
        StudioRenderRequest {
            glb: PathBuf::from("/tmp/asset.glb"),
            out_root: PathBuf::from("/tmp/studio-render-out"),
            mode,
            target: None,
            views: Vec::new(),
            turntable: None,
            lens_mm: None,
            dof_fstop: None,
            focus: None,
            lighting: StudioLighting::ThreePoint,
            hdri: None,
            transparent_background: false,
            resolution: None,
            samples: None,
            seed: None,
        }
    }

    #[test]
    fn mode_quality_defaults_and_limits_are_enforced() {
        let review = resolve_quality(&request(StudioMode::Review)).unwrap();
        assert_eq!(review, (512, 8, DEFAULT_SEED));
        let final_quality = resolve_quality(&request(StudioMode::Final)).unwrap();
        assert_eq!(final_quality, (1024, 32, DEFAULT_SEED));

        let mut bad = request(StudioMode::Final);
        bad.resolution = Some(512);
        assert_eq!(resolve_quality(&bad).unwrap_err().code, "INVALID_ARGUMENT");
        let mut bad = request(StudioMode::Final);
        bad.samples = Some(15);
        assert!(resolve_quality(&bad).is_err());
        let mut bad = request(StudioMode::Review);
        bad.resolution = Some(2048);
        assert!(resolve_quality(&bad).is_err());
        let mut bad = request(StudioMode::Review);
        bad.samples = Some(17);
        assert!(resolve_quality(&bad).is_err());

        let mut final_floor = request(StudioMode::Final);
        final_floor.resolution = Some(1024);
        final_floor.samples = Some(16);
        final_floor.seed = Some(7);
        assert_eq!(resolve_quality(&final_floor).unwrap(), (1024, 16, 7));
    }

    #[test]
    fn shots_expand_views_and_turntable_deterministically() {
        let shots = resolve_shots(&request(StudioMode::Review)).unwrap();
        assert_eq!(shots.len(), 1);
        assert_eq!(shots[0].name, "isometric");
        assert_eq!(shots[0].relative_path, "review/renders/isometric.png");

        let mut combined = request(StudioMode::Final);
        combined.views = vec![StudioView::Front, StudioView::Back];
        combined.turntable = Some(4);
        let shots = resolve_shots(&combined).unwrap();
        let names: Vec<&str> = shots.iter().map(|shot| shot.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "front",
                "back",
                "turntable-00",
                "turntable-01",
                "turntable-02",
                "turntable-03"
            ]
        );
        let angles: Vec<f64> = shots.iter().filter_map(|shot| shot.angle_deg).collect();
        assert_eq!(angles, [0.0, 90.0, 180.0, 270.0]);
        assert!(shots[0].relative_path.starts_with("final/renders/"));
        assert!(shots
            .iter()
            .filter(|shot| shot.kind == ShotKind::Turntable)
            .all(|shot| shot.relative_path.starts_with("final/renders/turntable-")));

        let mut only_turn = request(StudioMode::Review);
        only_turn.turntable = Some(3);
        let shots = resolve_shots(&only_turn).unwrap();
        assert_eq!(shots.len(), 3);
        assert!(shots.iter().all(|shot| shot.kind == ShotKind::Turntable));

        let mut duplicate = request(StudioMode::Review);
        duplicate.views = vec![StudioView::Front, StudioView::Front];
        assert_eq!(
            resolve_shots(&duplicate).unwrap_err().code,
            "INVALID_ARGUMENT"
        );

        let mut one_frame = request(StudioMode::Review);
        one_frame.turntable = Some(1);
        assert!(resolve_shots(&one_frame).is_err());
        let mut too_many = request(StudioMode::Review);
        too_many.turntable = Some(73);
        assert!(resolve_shots(&too_many).is_err());
    }

    #[test]
    fn request_lens_and_dof_validation_rejects_bad_combinations() {
        let mut req = request(StudioMode::Review);
        assert_eq!(validate_request_inputs(&req).unwrap().0, DEFAULT_LENS_MM);
        req.lens_mm = Some(8.0);
        assert!(validate_request_inputs(&req).is_err());
        req.lens_mm = Some(50.0);
        req.dof_fstop = Some(0.5);
        req.focus = Some("near".into());
        assert_eq!(
            validate_request_inputs(&req).unwrap().2,
            Some("near".into())
        );
        req.dof_fstop = Some(0.0);
        assert!(validate_request_inputs(&req).is_err());
        req.dof_fstop = None;
        assert!(validate_request_inputs(&req).is_err());
        req.focus = None;
        req.dof_fstop = Some(2.8);
        req.lighting = StudioLighting::Studio;
        assert_eq!(lighting_specs(req.lighting)[0].type_name, "AREA");
        assert_eq!(
            lighting_specs(StudioLighting::ThreePoint)[0].type_name,
            "SUN"
        );
        assert!(turntable_direction(90.0)[0] > 0.9);
    }

    #[test]
    fn camera_projection_checks_actual_matrix_and_auto_framing() {
        let bounds = json!({"min": [-0.5, -0.7, -0.5], "max": [0.5, 0.7, 0.5]});
        // Correct row-major front-view camera transform: right [1,0,0],
        // up [0,0,1], back/view direction [0,-1,0], location [0,-3,0].
        let camera = json!({
            "matrix_world": [
                1, 0, 0, 0,
                0, 0, -1, -3,
                0, 1, 0, 0,
                0, 0, 0, 1
            ]
        });
        let projection = project_bounds(&camera, &bounds, 1.0, 50.0).unwrap();
        assert!(projection.min_depth > 0.0);
        assert!(projection.max_abs > 0.1 && projection.max_abs < 0.8);
        assert!(projection.min_u < 0.0 && projection.max_u > 0.0);
        assert!(projection.min_v < 0.0 && projection.max_v > 0.0);
        // Move the camera behind the object so all corners are behind it.
        let behind = json!({
            "matrix_world": [
                1, 0, 0, 0,
                0, 0, -1, 5,
                0, 1, 0, 0,
                0, 0, 0, 1
            ]
        });
        assert_eq!(
            project_bounds(&behind, &bounds, 1.0, 50.0)
                .err()
                .unwrap()
                .code,
            "AUTO_FRAMING_FAILED"
        );
    }

    #[test]
    fn transparent_readback_accepts_semi_transparent_and_black_subjects_and_rejects_empty() {
        use image::{Rgba, RgbaImage};

        let root = tempfile::tempdir().unwrap();
        let make = |name: &str, color: [u8; 4], size: u32, span: (u32, u32)| {
            let path = root.path().join(name);
            let mut image = RgbaImage::from_pixel(size, size, Rgba([0, 0, 0, 0]));
            for y in span.0..span.1 {
                for x in span.0..span.1 {
                    image.put_pixel(x, y, Rgba(color));
                }
            }
            image.save(&path).unwrap();
            path
        };

        // A chair-like alpha 0.15 material produces only semi-transparent subject pixels.
        let semi_path = make("semi.png", [255, 0, 0, 38], 64, (16, 48));
        let semi = analyze_render_png(&semi_path, 64, true, "review/renders/semi.png").unwrap();
        assert_eq!(semi["non_empty"], json!(true));
        assert_eq!(semi["opaque_pixels"], json!(0));
        assert!(semi["semi_transparent_pixels"].as_u64().unwrap() > 0);
        assert_eq!(semi["alpha_max"], json!(38));
        assert_eq!(semi["border_transparent_fraction"].as_f64().unwrap(), 1.0);

        // A pure black opaque silhouette has one RGB color and zero luma range.
        let black_path = make("black.png", [0, 0, 0, 255], 64, (16, 48));
        let black = analyze_render_png(&black_path, 64, true, "review/renders/black.png").unwrap();
        assert_eq!(black["non_empty"], json!(true));
        assert_eq!(black["unique_colors"], json!(1));
        assert_eq!(black["luma_max"].as_f64().unwrap(), 0.0);
        assert_eq!(black["opaque_pixels"].as_u64().unwrap(), 1024);

        // An all-transparent frame, and a tiny stray alpha speck, are still empty.
        let empty_path = make("empty.png", [0, 0, 0, 0], 64, (16, 48));
        let empty = analyze_render_png(&empty_path, 64, true, "review/renders/empty.png").unwrap();
        assert_eq!(empty["non_empty"], json!(false));
        let tiny_path = make("tiny.png", [255, 0, 0, 255], 64, (32, 33));
        let tiny = analyze_render_png(&tiny_path, 64, true, "review/renders/tiny.png").unwrap();
        assert_eq!(tiny["non_empty"], json!(false));
    }

    #[test]
    fn output_guard_refuses_existing_mode_paths_without_changes() {
        let root = tempfile::tempdir().unwrap();
        let out = root.path().join("out");
        fs::create_dir_all(&out).unwrap();
        let mode_dir = out.join("review");
        assert!(output_root_guard(&out, &mode_dir).is_ok());
        fs::create_dir(&mode_dir).unwrap();
        let err = output_root_guard(&out, &mode_dir).unwrap_err();
        assert_eq!(err.code, "OUTPUT_EXISTS");
        assert_eq!(err.exit_code, EXIT_STATE);
    }
}
