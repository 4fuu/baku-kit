//! Phase 1 preview and comparison pipeline.
//!
//! The functions here operate on copied `.blend` files in a unique disposable
//! Baku session. They never open the source `.blend` directly and never use
//! the caller's live session. Outputs and the reusable per-session preset live
//! under `BK_HOME/scenes/<session>`.

use clap::Args;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use image::RgbaImage;

use crate::images::{self, Alignment, Tile};
use crate::runtime::adapter::BaAdapter;
use crate::runtime::commands;
use crate::runtime::protocol::{BkError, EXIT_ERROR, EXIT_NOT_FOUND, EXIT_USAGE};
use crate::runtime::{io_error, validate_session_name, Config};

const PRESET_SCHEMA: &str = "bk.compare-preset/1";
const RESULT_SCHEMA: &str = "bk.compare/1";
const PRESET_FILENAME: &str = "compare-preset.json";
const MANIFEST_FILENAME: &str = "manifest.json";
const CONTACT_SHEET_FILENAME: &str = "contact-sheet.png";
const SIDE_BY_SIDE_FILENAME: &str = "side-by-side.png";
const ISOLATED_SESSION: &str = "x";

const DEFAULT_OPACITY: f64 = 0.5;
const DEFAULT_RESOLUTION: u32 = 512;
const DEFAULT_SAMPLES: u32 = 16;
const AUTO_FRAME_MARGIN: f64 = 1.15;
const VIEW_EPSILON: f64 = 1e-6;
const SENSOR_WIDTH_MM: f64 = 36.0;

/// Options shared by preview, reference comparison and variant comparison.
///
/// Preset-sensitive fields are `Option` so an omitted flag reuses the saved
/// session preset while an explicit value (including an explicit default such
/// as `--opacity 0.5`) overrides and updates the preset.
#[derive(Args, Debug, Clone, Default)]
pub struct CompareArgs {
    /// Camera view or comma-separated views: front, back/rear, left, right/side, top, bottom, isometric
    #[arg(
        long = "view",
        visible_alias = "views",
        value_delimiter = ',',
        value_name = "VIEW"
    )]
    pub views: Option<Vec<String>>,

    /// Camera target point in metres as x,y,z (default: derived from bounds or preset)
    #[arg(long, value_name = "X,Y,Z")]
    pub target: Option<String>,

    /// Orthographic frame width in metres (mutually exclusive with --lens/--distance)
    #[arg(long = "ortho-scale", value_name = "METERS")]
    pub ortho_scale: Option<f64>,

    /// Perspective lens focal length in millimetres (requires --distance)
    #[arg(long, value_name = "MM")]
    pub lens: Option<f64>,

    /// Perspective camera distance in metres (requires --lens)
    #[arg(long, value_name = "METERS")]
    pub distance: Option<f64>,

    /// Uniform reference scale about its center (default: 1.0 or saved preset)
    #[arg(long, value_name = "FACTOR")]
    pub scale: Option<f64>,

    /// Reference translation in output pixels as x,y (positive x right, positive y down)
    #[arg(long = "translate", value_name = "X,Y")]
    pub translate: Option<String>,

    /// Reference/overlay opacity in 0..=1 (default: 0.5 or saved preset)
    #[arg(long, value_name = "FACTOR")]
    pub opacity: Option<f64>,

    /// Preview resolution in pixels, square, 16..=8192 (default: 512 or saved preset)
    #[arg(long, value_name = "PIXELS")]
    pub resolution: Option<u32>,

    /// Cycles CPU samples (default: 16 or saved preset)
    #[arg(long, value_name = "COUNT")]
    pub samples: Option<u32>,

    /// Render wireframe previews (use --wireframe=false to override a saved true preset)
    #[arg(long, require_equals = true, num_args = 0..=1, default_missing_value = "true", value_name = "BOOL")]
    pub wireframe: Option<bool>,

    /// Restrict the preview to one part bk_id (string or number)
    #[arg(long, value_name = "BK_ID")]
    pub focus: Option<String>,

    /// Contact sheet columns (default: min(2, tile count))
    #[arg(long = "sheet-columns", value_name = "COUNT")]
    pub sheet_columns: Option<usize>,

    /// Ignore the saved session preset and start from explicit values and scene bounds
    #[arg(long = "no-preset")]
    pub no_preset: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    Preview,
    Reference,
    Variant,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum FrameMode {
    Orthographic { ortho_scale: f64 },
    Perspective { lens: f64, distance: f64 },
}

#[derive(Debug, Clone)]
struct ResolvedCamera {
    views: Vec<String>,
    target: [f64; 3],
    mode: FrameMode,
    resolution: u32,
    samples: u32,
    wireframe: bool,
    focus: Option<Value>,
}

#[derive(Debug, Clone, Default)]
struct Preset {
    reference: Option<PathBuf>,
    views: Option<Vec<String>>,
    target: Option<[f64; 3]>,
    mode: Option<FrameMode>,
    resolution: Option<u32>,
    samples: Option<u32>,
    wireframe: Option<bool>,
    focus: Option<Value>,
    opacity: Option<f64>,
    alignment: Option<Alignment>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PresetAlignment {
    scale: f64,
    offset: [i32; 2],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PresetFile {
    #[serde(default = "default_preset_schema")]
    schema: String,
    #[serde(default)]
    reference: Option<String>,
    #[serde(default)]
    views: Option<Vec<String>>,
    #[serde(default)]
    target: Option<[f64; 3]>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    ortho_scale: Option<f64>,
    #[serde(default)]
    lens_mm: Option<f64>,
    #[serde(default)]
    distance: Option<f64>,
    #[serde(default)]
    resolution: Option<u32>,
    #[serde(default)]
    samples: Option<u32>,
    #[serde(default)]
    wireframe: Option<bool>,
    #[serde(default)]
    focus: Option<Value>,
    #[serde(default)]
    opacity: Option<f64>,
    #[serde(default)]
    alignment: Option<PresetAlignment>,
}

fn default_preset_schema() -> String {
    PRESET_SCHEMA.to_string()
}

impl PresetFile {
    fn from_preset(preset: &Preset) -> Self {
        let (mode, ortho_scale, lens_mm, distance) = match preset.mode {
            Some(FrameMode::Orthographic { ortho_scale }) => {
                (Some("orthographic"), Some(ortho_scale), None, None)
            }
            Some(FrameMode::Perspective { lens, distance }) => {
                (Some("perspective"), None, Some(lens), Some(distance))
            }
            None => (None, None, None, None),
        };
        Self {
            schema: PRESET_SCHEMA.to_string(),
            reference: preset
                .reference
                .as_ref()
                .map(|path| path.display().to_string()),
            views: preset.views.clone(),
            target: preset.target,
            mode: mode.map(str::to_string),
            ortho_scale,
            lens_mm,
            distance,
            resolution: preset.resolution,
            samples: preset.samples,
            wireframe: preset.wireframe,
            focus: preset.focus.clone(),
            opacity: preset.opacity,
            alignment: preset.alignment.map(|alignment| PresetAlignment {
                scale: alignment.scale,
                offset: alignment.offset,
            }),
        }
    }

    fn into_preset(self, path: &Path) -> Result<Preset, BkError> {
        if self.schema != PRESET_SCHEMA {
            return Err(invalid_preset(
                path,
                format!("unsupported preset schema '{}'", self.schema),
            ));
        }
        let views = match self.views {
            Some(list) => {
                if list.is_empty() {
                    return Err(invalid_preset(path, "views must not be empty"));
                }
                let mut views = Vec::with_capacity(list.len());
                for raw in list {
                    let normalized =
                        normalize_view(&raw).map_err(|message| invalid_preset(path, message))?;
                    if !views.contains(&normalized) {
                        views.push(normalized);
                    }
                }
                Some(views)
            }
            None => None,
        };
        if let Some(target) = self.target {
            if !target.iter().all(|value| value.is_finite()) {
                return Err(invalid_preset(path, "target must be finite [x,y,z] metres"));
            }
        }
        let ortho_scale = positive_optional(self.ortho_scale, "ortho_scale", path)?;
        let lens_mm = positive_optional(self.lens_mm, "lens_mm", path)?;
        let distance = positive_optional(self.distance, "distance", path)?;
        let mode = match self.mode.as_deref() {
            Some("orthographic") => Some(FrameMode::Orthographic {
                ortho_scale: ortho_scale.ok_or_else(|| {
                    invalid_preset(path, "orthographic preset requires ortho_scale")
                })?,
            }),
            Some("perspective") => {
                let (Some(lens), Some(distance)) = (lens_mm, distance) else {
                    return Err(invalid_preset(
                        path,
                        "perspective preset requires lens_mm and distance",
                    ));
                };
                Some(FrameMode::Perspective { lens, distance })
            }
            Some(other) => {
                return Err(invalid_preset(
                    path,
                    format!("unknown framing mode '{other}'"),
                ))
            }
            None => match (ortho_scale, lens_mm, distance) {
                (Some(ortho_scale), _, _) => Some(FrameMode::Orthographic { ortho_scale }),
                (None, Some(lens), Some(distance)) => {
                    Some(FrameMode::Perspective { lens, distance })
                }
                _ => None,
            },
        };
        if let Some(resolution) = self.resolution {
            if !(16..=8192).contains(&resolution) {
                return Err(invalid_preset(
                    path,
                    "resolution must be an integer from 16 through 8192",
                ));
            }
        }
        if let Some(samples) = self.samples {
            if !(1..=65535).contains(&samples) {
                return Err(invalid_preset(path, "samples must be between 1 and 65535"));
            }
        }
        if let Some(focus) = &self.focus {
            let valid = focus.as_str().is_some_and(|text| !text.trim().is_empty())
                || focus.as_f64().is_some_and(f64::is_finite);
            if !valid {
                return Err(invalid_preset(
                    path,
                    "focus must be a string, finite number, or null",
                ));
            }
        }
        if let Some(opacity) = self.opacity {
            if !opacity.is_finite() || !(0.0..=1.0).contains(&opacity) {
                return Err(invalid_preset(path, "opacity must be in 0..=1"));
            }
        }
        let alignment = self
            .alignment
            .map(|alignment| {
                if !alignment.scale.is_finite() || alignment.scale <= 0.0 {
                    return Err(invalid_preset(path, "alignment.scale must be positive"));
                }
                Ok(Alignment {
                    scale: alignment.scale,
                    offset: alignment.offset,
                })
            })
            .transpose()?;
        Ok(Preset {
            reference: self.reference.map(PathBuf::from),
            views,
            target: self.target,
            mode,
            resolution: self.resolution,
            samples: self.samples,
            wireframe: self.wireframe,
            focus: self.focus,
            opacity: self.opacity,
            alignment,
        })
    }
}

struct ReferencePlan {
    path: PathBuf,
    image: RgbaImage,
    alignment: Alignment,
    opacity: f64,
}

struct Bundle {
    id: String,
    dir: PathBuf,
    preset_path: PathBuf,
}

impl Bundle {
    fn write_png(&self, relative: &str, image: &RgbaImage) -> Result<String, BkError> {
        let path = self.dir.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                io_error(format!(
                    "Could not create output directory {}: {err}",
                    parent.display()
                ))
            })?;
        }
        images::save_png(&path, image)
            .map_err(|err| image_error(format!("writing {}", path.display()), err))?;
        Ok(path.display().to_string())
    }
}

fn temp_dir(context: &str) -> Result<tempfile::TempDir, BkError> {
    tempfile::tempdir().map_err(|err| {
        io_error(format!(
            "Could not create temporary directory for {context}: {err}"
        ))
    })
}

fn copy_blend(work: &Path, filename: &str, source: &Path) -> Result<PathBuf, BkError> {
    let destination = work.join(filename);
    fs::copy(source, &destination).map_err(|err| {
        io_error(format!(
            "Could not copy {} to {}: {err}",
            source.display(),
            destination.display()
        ))
    })?;
    Ok(destination)
}

struct IsolatedSession {
    _runtime: tempfile::TempDir,
    adapter: BaAdapter,
}

impl IsolatedSession {
    fn new(config: &Config) -> Result<Self, BkError> {
        let runtime = temp_dir("isolated Baku runtime")?;
        let base = config.adapter()?;
        let adapter = BaAdapter::new(base.path, runtime.path().to_path_buf());
        Ok(Self {
            _runtime: runtime,
            adapter,
        })
    }

    fn open(&self, copy: &Path) -> Result<(), BkError> {
        commands::sync_mutation(
            &self.adapter,
            ISOLATED_SESSION,
            "session.open",
            json!({ "path": copy.display().to_string() }),
            false,
        )?;
        Ok(())
    }

    fn inspect(&self) -> Result<Value, BkError> {
        commands::inspect_scene(&self.adapter, ISOLATED_SESSION)
    }

    fn prepare_preview(&self, params: &Value) -> Result<Value, BkError> {
        let reply = commands::sync_read(
            &self.adapter,
            ISOLATED_SESSION,
            "script.run",
            json!({
                "code": include_str!("../scripts/preview.js"),
                "params": params,
            }),
        )?;
        let result = commands::script_result(reply)?;
        if result.get("camera").and_then(Value::as_str) != Some("BK_Preview_Camera") {
            return Err(BkError::new(
                "UPSTREAM_PROTOCOL_ERROR",
                "Preview preparation did not return the BK_Preview_Camera contract.",
                EXIT_ERROR,
            ));
        }
        result
            .get("settings")
            .filter(|value| value.is_object())
            .cloned()
            .ok_or_else(|| {
                BkError::new(
                    "UPSTREAM_PROTOCOL_ERROR",
                    "Preview preparation did not return camera settings.",
                    EXIT_ERROR,
                )
            })
    }

    fn render(&self, path: &Path, resolution: u32, samples: u32) -> Result<Value, BkError> {
        let reply = commands::sync_read(
            &self.adapter,
            ISOLATED_SESSION,
            "render.frame",
            json!({
                "path": path.display().to_string(),
                "camera": "BK_Preview_Camera",
                "preset": "scene",
                "engine": "CYCLES",
                "device": "CPU",
                "samples": samples,
                "attach": "none",
            }),
        )?;
        if let Some(engine) = reply.get("engine").and_then(Value::as_str) {
            if engine != "CYCLES" {
                return Err(BkError::new(
                    "RENDER_MODE_MISMATCH",
                    format!("Expected a CYCLES render, got {engine}."),
                    EXIT_ERROR,
                ));
            }
        }
        if let Some(device) = reply.get("device").and_then(Value::as_str) {
            if device != "CPU" {
                return Err(BkError::new(
                    "RENDER_MODE_MISMATCH",
                    format!("Expected a CPU render, got {device}."),
                    EXIT_ERROR,
                ));
            }
        }
        for key in ["width", "height"] {
            if let Some(value) = reply.get(key).and_then(Value::as_u64) {
                if value != resolution as u64 {
                    return Err(BkError::new(
                        "RENDER_MODE_MISMATCH",
                        format!("Expected a {resolution}px render, got {key}={value}."),
                        EXIT_ERROR,
                    ));
                }
            }
        }
        if !path.is_file() {
            return Err(BkError::new(
                "RENDER_FAILED",
                format!(
                    "Baku finished render.frame without writing {}.",
                    path.display()
                ),
                EXIT_ERROR,
            ));
        }
        Ok(reply)
    }
}

impl Drop for IsolatedSession {
    fn drop(&mut self) {
        let _ = commands::sync_mutation(
            &self.adapter,
            ISOLATED_SESSION,
            "session.shutdown",
            json!({}),
            true,
        );
    }
}

struct RenderedView {
    view: String,
    image: RgbaImage,
    settings: Value,
    reply: Value,
}

fn render_views(
    baku: &IsolatedSession,
    camera: &ResolvedCamera,
    work: &Path,
    prefix: &str,
) -> Result<Vec<RenderedView>, BkError> {
    let mut rendered = Vec::with_capacity(camera.views.len());
    for view in &camera.views {
        let settings = baku.prepare_preview(&preview_params(camera, view))?;
        let raw_png = work.join(format!("{prefix}-{view}.png"));
        let reply = baku.render(&raw_png, camera.resolution, camera.samples)?;
        let image = load_render_image(&raw_png, camera.resolution)?;
        rendered.push(RenderedView {
            view: view.clone(),
            image,
            settings,
            reply,
        });
    }
    Ok(rendered)
}

/// Render standalone views and a contact sheet from one `.blend` without a reference.
pub fn preview(
    config: &Config,
    session: &str,
    blend: &Path,
    args: &CompareArgs,
) -> Result<Value, BkError> {
    validate_session_name(session)?;
    validate_args(args)?;
    ensure_blend_file(blend)?;
    let preset_path = preset_path(config, session);
    let stored_preset = load_preset(&preset_path, args.no_preset)?;

    publish_bundle(config, session, |bundle| {
        let work = temp_dir("preview work")?;
        let copy = copy_blend(work.path(), "scene.blend", blend)?;
        let baku = IsolatedSession::new(config)?;
        baku.open(&copy)?;
        let inspection = baku.inspect()?;
        let camera = resolve_camera(EntryKind::Preview, args, &stored_preset, &[&inspection])?;

        let mut view_values = Map::new();
        let mut per_view_paths = Map::new();
        let mut sheet_images: Vec<(String, RgbaImage)> = Vec::new();
        let mut primary_render_path = String::new();

        for (index, rendered) in render_views(&baku, &camera, work.path(), "render")?
            .into_iter()
            .enumerate()
        {
            let view = rendered.view;
            let relative = if index == 0 {
                "render.png".to_string()
            } else {
                format!("views/{view}/render.png")
            };
            let absolute = bundle.write_png(&relative, &rendered.image)?;
            if index == 0 {
                primary_render_path = absolute.clone();
            }
            let mut view_paths = Map::new();
            view_paths.insert("render".into(), absolute.clone().into());
            per_view_paths.insert(view.clone(), Value::Object(view_paths.clone()));
            let meta = render_meta(&rendered.reply, Path::new(&absolute));
            view_values.insert(
                view.clone(),
                json!({
                    "settings": rendered.settings,
                    "paths": Value::Object(view_paths),
                    "render": meta,
                }),
            );
            sheet_images.push((view, rendered.image));
        }

        let contact_sheet = write_contact_sheet(bundle, args.sheet_columns, &sheet_images)?;
        let shared = shared_settings(&camera, None, None);
        let result = json!({
            "schema": RESULT_SCHEMA,
            "kind": "preview",
            "session": session,
            "comparison_id": bundle.id,
            "output_dir": bundle.dir.display().to_string(),
            "preset_path": bundle.preset_path.display().to_string(),
            "comparison": Value::Null,
            "paths": {
                "directory": bundle.dir.display().to_string(),
                "manifest": bundle.dir.join(MANIFEST_FILENAME).display().to_string(),
                "preset": bundle.preset_path.display().to_string(),
                "contact_sheet": contact_sheet,
                "render": primary_render_path,
                "views": Value::Object(per_view_paths),
            },
            "settings": shared,
            "views": Value::Object(view_values),
            "measurements": { "scene": inspection },
            "changes": empty_changes(),
            "diff": Value::Null,
            "inputs": { "session": session },
        });

        let mut new_preset = stored_preset.clone();
        apply_camera_to_preset(&mut new_preset, &camera);
        Ok((result, new_preset))
    })
}

/// Compare one `.blend` against a local reference image, reusing the saved
/// session reference, camera and framing when `reference` is omitted.
pub fn compare_reference(
    config: &Config,
    session: &str,
    blend: &Path,
    reference: Option<&Path>,
    args: &CompareArgs,
) -> Result<Value, BkError> {
    validate_session_name(session)?;
    validate_args(args)?;
    ensure_blend_file(blend)?;
    let preset_path = preset_path(config, session);
    let stored_preset = load_preset(&preset_path, args.no_preset)?;
    let reference_plan =
        resolve_reference_plan(session, &preset_path, &stored_preset, reference, args)?;

    publish_bundle(config, session, |bundle| {
        let work = temp_dir("reference work")?;
        let copy = copy_blend(work.path(), "scene.blend", blend)?;
        let baku = IsolatedSession::new(config)?;
        baku.open(&copy)?;
        let inspection = baku.inspect()?;
        let camera = resolve_camera(EntryKind::Reference, args, &stored_preset, &[&inspection])?;
        let primary_view = camera.views[0].clone();

        let mut view_values = Map::new();
        let mut per_view_paths = Map::new();
        let mut sheet_images: Vec<(String, RgbaImage)> = Vec::new();
        let mut primary_paths: Option<Map<String, Value>> = None;
        let mut primary_diff = Value::Null;

        for rendered in render_views(&baku, &camera, work.path(), "render")? {
            let view = rendered.view;
            let preview_settings = rendered.settings;
            let render_reply = rendered.reply;
            let render_image = rendered.image;

            if view == primary_view {
                let comparison = images::compare_reference(
                    &render_image,
                    &reference_plan.image,
                    reference_plan.alignment,
                    reference_plan.opacity,
                )
                .map_err(|err| image_error("reference comparison", err))?;
                let (left_image, right_image) = split_side_by_side(&comparison.side_by_side)?;
                let files =
                    save_comparison_files(bundle, None, &left_image, &right_image, &comparison)?;
                let diff = diff_stats_value(&comparison.stats, reference_plan.opacity);
                primary_diff = diff.clone();
                let left_meta = render_meta(
                    &render_reply,
                    Path::new(
                        files
                            .get("left")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                    ),
                );
                let view_paths = files.clone();
                let render_meta_value = left_meta;
                view_values.insert(
                    view.clone(),
                    json!({
                        "settings": preview_settings,
                        "paths": Value::Object(view_paths.clone()),
                        "render": render_meta_value,
                        "diff": diff,
                        "reference": {
                            "path": reference_plan.path.display().to_string(),
                            "width": reference_plan.image.width(),
                            "height": reference_plan.image.height(),
                            "scale": reference_plan.alignment.scale,
                            "offset": reference_plan.alignment.offset,
                        },
                    }),
                );
                sheet_images.push((format!("render {view}"), left_image));
                sheet_images.push((format!("reference {view}"), right_image));
                primary_paths = Some(view_paths);
                per_view_paths.insert(view, Value::Object(files));
            } else {
                let relative = format!("views/{view}/render.png");
                let absolute = bundle.write_png(&relative, &render_image)?;
                let mut view_paths = Map::new();
                view_paths.insert("render".into(), absolute.clone().into());
                let meta = render_meta(&render_reply, Path::new(&absolute));
                view_values.insert(
                    view.clone(),
                    json!({
                        "settings": preview_settings,
                        "paths": Value::Object(view_paths.clone()),
                        "render": meta,
                    }),
                );
                sheet_images.push((format!("render {view}"), render_image));
                per_view_paths.insert(view, Value::Object(view_paths));
            }
        }

        let contact_sheet = write_contact_sheet(bundle, args.sheet_columns, &sheet_images)?;
        let primary = primary_paths.unwrap_or_default();
        let primary_get = |key: &str| primary.get(key).cloned().unwrap_or(Value::Null);
        let shared = shared_settings(
            &camera,
            Some(reference_plan.opacity),
            Some(reference_plan.alignment),
        );
        let result = json!({
            "schema": RESULT_SCHEMA,
            "kind": "reference",
            "session": session,
            "comparison_id": bundle.id,
            "output_dir": bundle.dir.display().to_string(),
            "preset_path": bundle.preset_path.display().to_string(),
            "comparison": {
                "left": "left.png",
                "right": "right.png",
                "overlay": "overlay.png",
                "difference": "difference.png",
                "opacity": reference_plan.opacity,
            },
            "paths": {
                "directory": bundle.dir.display().to_string(),
                "manifest": bundle.dir.join(MANIFEST_FILENAME).display().to_string(),
                "preset": bundle.preset_path.display().to_string(),
                "contact_sheet": contact_sheet,
                "left": primary_get("left"),
                "right": primary_get("right"),
                "overlay": primary_get("overlay"),
                "difference": primary_get("difference"),
                "side_by_side": primary_get("side_by_side"),
                "views": Value::Object(per_view_paths),
            },
            "settings": shared,
            "views": Value::Object(view_values),
            "measurements": {
                "scene": inspection,
                "image": {
                    "width": camera.resolution,
                    "height": camera.resolution,
                },
                "reference": {
                    "path": reference_plan.path.display().to_string(),
                    "width": reference_plan.image.width(),
                    "height": reference_plan.image.height(),
                    "scale": reference_plan.alignment.scale,
                    "offset": reference_plan.alignment.offset,
                    "opacity": reference_plan.opacity,
                },
            },
            "changes": empty_changes(),
            "diff": primary_diff,
            "inputs": {
                "session": session,
                "reference": reference_plan.path.display().to_string(),
            },
        });

        let mut new_preset = stored_preset.clone();
        apply_camera_to_preset(&mut new_preset, &camera);
        new_preset.reference = Some(reference_plan.path.clone());
        new_preset.alignment = Some(reference_plan.alignment);
        new_preset.opacity = Some(reference_plan.opacity);
        Ok((result, new_preset))
    })
}

/// Compare two resolved `.blend` variants under one locked camera, lighting rig
/// and framing, returning per-ID measurements and image differences.
#[allow(clippy::too_many_arguments)]
pub fn compare_variants(
    config: &Config,
    session: &str,
    left_name: &str,
    left_blend: &Path,
    right_name: &str,
    right_blend: &Path,
    args: &CompareArgs,
) -> Result<Value, BkError> {
    validate_session_name(session)?;
    validate_args(args)?;
    ensure_blend_file(left_blend)?;
    ensure_blend_file(right_blend)?;
    let preset_path = preset_path(config, session);
    let stored_preset = load_preset(&preset_path, args.no_preset)?;
    let opacity = args
        .opacity
        .or(stored_preset.opacity)
        .unwrap_or(DEFAULT_OPACITY);

    publish_bundle(config, session, |bundle| {
        let work = temp_dir("variant work")?;
        let left_copy = copy_blend(work.path(), "left.blend", left_blend)?;
        let right_copy = copy_blend(work.path(), "right.blend", right_blend)?;
        let baku = IsolatedSession::new(config)?;

        baku.open(&left_copy)?;
        let left_inspection = baku.inspect()?;
        baku.open(&right_copy)?;
        let right_inspection = baku.inspect()?;
        let camera = resolve_camera(
            EntryKind::Variant,
            args,
            &stored_preset,
            &[&left_inspection, &right_inspection],
        )?;

        baku.open(&left_copy)?;
        let left_renders = render_views(&baku, &camera, work.path(), "left")?;
        baku.open(&right_copy)?;
        let right_renders = render_views(&baku, &camera, work.path(), "right")?;

        let mut view_values = Map::new();
        let mut per_view_paths = Map::new();
        let mut sheet_images: Vec<(String, RgbaImage)> = Vec::new();
        let mut primary_paths: Option<Map<String, Value>> = None;
        let mut primary_diff = Value::Null;

        for (index, (left, right)) in left_renders.into_iter().zip(right_renders).enumerate() {
            let view = left.view;
            if view != right.view {
                return Err(BkError::state(
                    "PREVIEW_MISMATCH",
                    format!("Variant view order diverged: {view} vs {}.", right.view),
                ));
            }
            ensure_identical_preview_settings(&left.settings, &right.settings, &view)?;
            let comparison = images::compare_variants(&left.image, &right.image, opacity)
                .map_err(|err| image_error("variant comparison", err))?;
            let (left_output, right_output) = split_side_by_side(&comparison.side_by_side)?;
            let view_dir = if index == 0 {
                None
            } else {
                Some(format!("views/{view}"))
            };
            let files = save_comparison_files(
                bundle,
                view_dir.as_deref(),
                &left_output,
                &right_output,
                &comparison,
            )?;
            let diff = diff_stats_value(&comparison.stats, opacity);
            if index == 0 {
                primary_diff = diff.clone();
                primary_paths = Some(files.clone());
            }
            per_view_paths.insert(view.clone(), Value::Object(files.clone()));
            let left_meta = render_meta(
                &left.reply,
                Path::new(
                    files
                        .get("left")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                ),
            );
            let right_meta = render_meta(
                &right.reply,
                Path::new(
                    files
                        .get("right")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                ),
            );
            view_values.insert(
                view.clone(),
                json!({
                    "settings": {
                        "left": left.settings,
                        "right": right.settings,
                    },
                    "paths": Value::Object(files),
                    "render": {
                        "left": left_meta,
                        "right": right_meta,
                    },
                    "diff": diff,
                }),
            );
            sheet_images.push((format!("{left_name} {view}"), left_output));
            sheet_images.push((format!("{right_name} {view}"), right_output));
        }

        let contact_sheet = write_contact_sheet(bundle, args.sheet_columns, &sheet_images)?;
        let primary = primary_paths.unwrap_or_default();
        let primary_get = |key: &str| primary.get(key).cloned().unwrap_or(Value::Null);
        let changes = compare_measurements(&left_inspection, &right_inspection);
        let measurements = json!({
            "left": left_inspection,
            "right": right_inspection,
        });
        let shared = shared_settings(&camera, Some(opacity), None);
        let result = json!({
            "schema": RESULT_SCHEMA,
            "kind": "variant",
            "session": session,
            "comparison_id": bundle.id,
            "output_dir": bundle.dir.display().to_string(),
            "preset_path": bundle.preset_path.display().to_string(),
            "comparison": {
                "left": "left.png",
                "right": "right.png",
                "overlay": "overlay.png",
                "difference": "difference.png",
                "opacity": opacity,
            },
            "paths": {
                "directory": bundle.dir.display().to_string(),
                "manifest": bundle.dir.join(MANIFEST_FILENAME).display().to_string(),
                "preset": bundle.preset_path.display().to_string(),
                "contact_sheet": contact_sheet,
                "left": primary_get("left"),
                "right": primary_get("right"),
                "overlay": primary_get("overlay"),
                "difference": primary_get("difference"),
                "side_by_side": primary_get("side_by_side"),
                "views": Value::Object(per_view_paths),
            },
            "settings": shared,
            "views": Value::Object(view_values),
            "measurements": measurements,
            "changes": changes,
            "diff": primary_diff,
            "inputs": {
                "left": { "name": left_name },
                "right": { "name": right_name },
            },
        });

        let mut new_preset = stored_preset.clone();
        apply_camera_to_preset(&mut new_preset, &camera);
        new_preset.opacity = Some(opacity);
        Ok((result, new_preset))
    })
}

fn publish_bundle<F>(config: &Config, session: &str, build: F) -> Result<Value, BkError>
where
    F: FnOnce(&Bundle) -> Result<(Value, Preset), BkError>,
{
    let bundle = create_bundle(config, session)?;
    let outcome = (|| -> Result<Value, BkError> {
        let (value, new_preset) = build(&bundle)?;
        write_json_file(&bundle.dir.join(MANIFEST_FILENAME), &value)?;
        write_preset(&bundle.preset_path, &new_preset)?;
        Ok(value)
    })();
    if outcome.is_err() {
        let _ = fs::remove_dir_all(&bundle.dir);
    }
    outcome
}

fn create_bundle(config: &Config, session: &str) -> Result<Bundle, BkError> {
    let scene_root = config.home.join("scenes").join(session);
    let comparisons_root = scene_root.join("comparisons");
    fs::create_dir_all(&comparisons_root).map_err(|err| {
        io_error(format!(
            "Could not create comparisons directory {}: {err}",
            comparisons_root.display()
        ))
    })?;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    for _ in 0..64 {
        let id = format!(
            "cmp-{}-{}-{}",
            current_millis(),
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let dir = comparisons_root.join(&id);
        match fs::create_dir(&dir) {
            Ok(()) => {
                return Ok(Bundle {
                    id,
                    dir,
                    preset_path: scene_root.join(PRESET_FILENAME),
                })
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(io_error(format!(
                    "Could not create comparison directory {}: {err}",
                    dir.display()
                )))
            }
        }
    }
    Err(BkError::new(
        "OUTPUT_DIR_FAILED",
        "Could not allocate a unique comparison output directory.",
        EXIT_ERROR,
    ))
}

fn preset_path(config: &Config, session: &str) -> PathBuf {
    config
        .home
        .join("scenes")
        .join(session)
        .join(PRESET_FILENAME)
}

fn load_preset(path: &Path, no_preset: bool) -> Result<Preset, BkError> {
    if no_preset {
        return Ok(Preset::default());
    }
    Ok(read_preset(path)?.unwrap_or_default())
}

fn read_preset(path: &Path) -> Result<Option<Preset>, BkError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(io_error(format!(
                "Could not read comparison preset {}: {err}",
                path.display()
            )))
        }
    };
    let file: PresetFile = serde_json::from_str(&text)
        .map_err(|err| invalid_preset(path, format!("invalid JSON: {err}")))?;
    Ok(Some(file.into_preset(path)?))
}

fn positive_optional(value: Option<f64>, field: &str, path: &Path) -> Result<Option<f64>, BkError> {
    match value {
        Some(number) if number.is_finite() && number > 0.0 => Ok(Some(number)),
        Some(_) => Err(invalid_preset(
            path,
            format!("{field} must be a positive number"),
        )),
        None => Ok(None),
    }
}

fn invalid_preset(path: &Path, message: impl Into<String>) -> BkError {
    BkError::state(
        "INVALID_PRESET",
        format!(
            "Invalid comparison preset {}: {}",
            path.display(),
            message.into()
        ),
    )
    .fix_hint("Remove the preset file or pass --no-preset to derive a new preset.")
    .details(json!({ "path": path.display().to_string() }))
}

fn write_preset(path: &Path, preset: &Preset) -> Result<(), BkError> {
    write_json_atomic(path, &PresetFile::from_preset(preset))
}

fn apply_camera_to_preset(preset: &mut Preset, camera: &ResolvedCamera) {
    preset.views = Some(camera.views.clone());
    preset.target = Some(camera.target);
    preset.mode = Some(camera.mode);
    preset.resolution = Some(camera.resolution);
    preset.samples = Some(camera.samples);
    preset.wireframe = Some(camera.wireframe);
    preset.focus = camera.focus.clone();
}

fn validate_args(args: &CompareArgs) -> Result<(), BkError> {
    if let Some(views) = &args.views {
        if views.is_empty() {
            return Err(usage("At least one --view value is required."));
        }
    }
    if let Some(target) = &args.target {
        parse_target(target)?;
    }
    if let Some(value) = args.ortho_scale {
        require_positive(value, "--ortho-scale")?;
    }
    if let Some(value) = args.lens {
        require_positive(value, "--lens")?;
    }
    if let Some(value) = args.distance {
        require_positive(value, "--distance")?;
    }
    if args.ortho_scale.is_some() && (args.lens.is_some() || args.distance.is_some()) {
        return Err(usage(
            "Pass either --ortho-scale or --lens/--distance, not both.",
        ));
    }
    if let Some(value) = args.scale {
        require_positive(value, "--scale")?;
    }
    if let Some(translate) = &args.translate {
        parse_translate(translate)?;
    }
    if let Some(value) = args.opacity {
        if !value.is_finite() || !(0.0..=1.0).contains(&value) {
            return Err(usage(format!(
                "--opacity must be a finite number in 0..=1; got {value}."
            )));
        }
    }
    if let Some(value) = args.resolution {
        if !(16..=8192).contains(&value) {
            return Err(usage(format!(
                "--resolution must be an integer from 16 through 8192; got {value}."
            )));
        }
    }
    if let Some(value) = args.samples {
        if !(1..=65535).contains(&value) {
            return Err(usage(format!(
                "--samples must be an integer from 1 through 65535; got {value}."
            )));
        }
    }
    if let Some(value) = args.sheet_columns {
        if value == 0 {
            return Err(usage("--sheet-columns must be at least 1."));
        }
    }
    if let Some(focus) = &args.focus {
        if focus.trim().is_empty() {
            return Err(usage("--focus must not be empty."));
        }
    }
    Ok(())
}

fn require_positive(value: f64, flag: &str) -> Result<(), BkError> {
    if !value.is_finite() || value <= 0.0 {
        return Err(usage(format!(
            "{flag} must be a finite positive number; got {value}."
        )));
    }
    Ok(())
}

fn parse_target(raw: &str) -> Result<[f64; 3], BkError> {
    let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
    if parts.len() != 3 {
        return Err(usage(format!(
            "--target expects x,y,z in metres; got '{raw}'."
        )));
    }
    let mut out = [0.0_f64; 3];
    for (index, part) in parts.iter().enumerate() {
        let value = part.parse::<f64>().map_err(|_| {
            usage(format!(
                "--target coordinate {} must be a finite number; got '{part}'.",
                index
            ))
        })?;
        if !value.is_finite() {
            return Err(usage(format!(
                "--target coordinate {} must be finite; got '{part}'.",
                index
            )));
        }
        out[index] = value;
    }
    Ok(out)
}

fn parse_translate(raw: &str) -> Result<[i32; 2], BkError> {
    let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
    if parts.len() != 2 {
        return Err(usage(format!(
            "--translate expects x,y pixel offsets; got '{raw}'."
        )));
    }
    let mut out = [0_i32; 2];
    for (index, part) in parts.iter().enumerate() {
        out[index] = part.parse::<i32>().map_err(|_| {
            usage(format!(
                "--translate coordinate {} must be an integer; got '{part}'.",
                index
            ))
        })?;
    }
    Ok(out)
}

fn normalize_view(raw: &str) -> Result<String, String> {
    let view = raw.trim().to_ascii_lowercase();
    let canonical = match view.as_str() {
        "front" => "front",
        "back" | "rear" => "back",
        "left" => "left",
        "right" | "side" => "right",
        "top" => "top",
        "bottom" => "bottom",
        "isometric" | "iso" => "isometric",
        other => {
            return Err(format!(
                "unknown view '{other}'; expected front, back (rear), left, right (side), top, bottom, or isometric"
            ))
        }
    };
    Ok(canonical.to_string())
}

fn resolve_views(
    entry: EntryKind,
    args: &CompareArgs,
    preset: &Preset,
) -> Result<Vec<String>, BkError> {
    if let Some(raw_views) = &args.views {
        let mut out = Vec::new();
        for raw in raw_views {
            for piece in raw.split(',') {
                let normalized = normalize_view(piece)
                    .map_err(|message| usage(format!("Invalid --view: {message}.")))?;
                if !out.contains(&normalized) {
                    out.push(normalized);
                }
            }
        }
        if out.is_empty() {
            return Err(usage("At least one --view value is required."));
        }
        return Ok(out);
    }
    if let Some(views) = &preset.views {
        if !views.is_empty() {
            return Ok(views.clone());
        }
    }
    Ok(match entry {
        EntryKind::Reference => vec!["right".to_string()],
        EntryKind::Preview | EntryKind::Variant => vec![
            "front".to_string(),
            "right".to_string(),
            "back".to_string(),
            "isometric".to_string(),
        ],
    })
}

fn resolve_camera(
    entry: EntryKind,
    args: &CompareArgs,
    preset: &Preset,
    inspections: &[&Value],
) -> Result<ResolvedCamera, BkError> {
    let views = resolve_views(entry, args, preset)?;
    let focus = match &args.focus {
        Some(raw) => Some(resolve_focus_value(raw, inspections)?),
        None => preset.focus.clone(),
    };
    let focus_changed = args.focus.is_some() && focus != preset.focus;
    let target = if let Some(raw) = &args.target {
        parse_target(raw)?
    } else if focus_changed {
        auto_target(inspections, focus.as_ref())?
    } else if let Some(target) = preset.target {
        target
    } else {
        auto_target(inspections, focus.as_ref())?
    };
    let mode = if let Some(ortho_scale) = args.ortho_scale {
        FrameMode::Orthographic { ortho_scale }
    } else if args.lens.is_some() || args.distance.is_some() {
        let (preset_lens, preset_distance) = match preset.mode {
            Some(FrameMode::Perspective { lens, distance }) => (Some(lens), Some(distance)),
            _ => (None, None),
        };
        let lens = args.lens.or(preset_lens);
        let distance = args.distance.or(preset_distance);
        match (lens, distance) {
            (Some(lens), Some(distance)) => FrameMode::Perspective { lens, distance },
            _ => {
                return Err(usage(
                    "Perspective framing requires both --lens (mm) and --distance (m).",
                ))
            }
        }
    } else if focus_changed {
        let frame_width = auto_ortho_scale(inspections, focus.as_ref(), target, &views)?;
        match preset.mode {
            Some(FrameMode::Perspective { lens, .. }) => FrameMode::Perspective {
                lens,
                distance: frame_width * lens / SENSOR_WIDTH_MM,
            },
            _ => FrameMode::Orthographic {
                ortho_scale: frame_width,
            },
        }
    } else if let Some(mode) = preset.mode {
        mode
    } else {
        FrameMode::Orthographic {
            ortho_scale: auto_ortho_scale(inspections, focus.as_ref(), target, &views)?,
        }
    };
    let resolution = args
        .resolution
        .or(preset.resolution)
        .unwrap_or(DEFAULT_RESOLUTION);
    if !(16..=8192).contains(&resolution) {
        return Err(usage(format!(
            "--resolution must be an integer from 16 through 8192; got {resolution}."
        )));
    }
    let samples = args.samples.or(preset.samples).unwrap_or(DEFAULT_SAMPLES);
    if !(1..=65535).contains(&samples) {
        return Err(usage(format!(
            "--samples must be an integer from 1 through 65535; got {samples}."
        )));
    }
    let wireframe = args.wireframe.or(preset.wireframe).unwrap_or(false);
    Ok(ResolvedCamera {
        views,
        target,
        mode,
        resolution,
        samples,
        wireframe,
        focus,
    })
}

fn resolve_focus_value(raw: &str, inspections: &[&Value]) -> Result<Value, BkError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(usage("--focus must not be empty."));
    }
    let has_id = |candidate: &Value| {
        inspections.iter().any(|inspection| {
            inspection
                .get("parts")
                .and_then(Value::as_array)
                .is_some_and(|parts| parts.iter().any(|part| part.get("id") == Some(candidate)))
        })
    };
    if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
        if parsed.is_string() && has_id(&parsed) {
            return Ok(parsed);
        }
        if parsed.is_number() && has_id(&parsed) {
            let raw_string = Value::String(trimmed.to_string());
            if has_id(&raw_string) {
                return Err(BkError::usage(
                    "AMBIGUOUS_FOCUS",
                    format!("bk_id '{trimmed}' matches both a number and a string part ID."),
                )
                .fix_hint("Pass the string ID quoted as JSON, for example --focus '\"7\"'."));
            }
            return Ok(parsed);
        }
    }
    let as_string = Value::String(trimmed.to_string());
    if has_id(&as_string) {
        return Ok(as_string);
    }
    Ok(as_string)
}

fn merge_bounds(acc: &mut Option<([f64; 3], [f64; 3])>, next: ([f64; 3], [f64; 3])) {
    match acc {
        Some((min, max)) => {
            for axis in 0..3 {
                min[axis] = min[axis].min(next.0[axis]);
                max[axis] = max[axis].max(next.1[axis]);
            }
        }
        None => *acc = Some(next),
    }
}

fn framing_bounds(inspections: &[&Value], focus: Option<&Value>) -> Option<([f64; 3], [f64; 3])> {
    if let Some(focus) = focus {
        let mut union = None;
        for inspection in inspections {
            let Some(parts) = inspection.get("parts").and_then(Value::as_array) else {
                continue;
            };
            let matches: Vec<&Value> = parts
                .iter()
                .filter(|part| {
                    part.get("id") == Some(focus)
                        && part.get("type").and_then(Value::as_str) != Some("EMPTY")
                        && !part.get("bounds").is_some_and(Value::is_null)
                })
                .collect();
            if matches.len() == 1 {
                if let Some(bounds) = parse_bounds(&matches[0]["bounds"]) {
                    merge_bounds(&mut union, bounds);
                }
            }
        }
        if union.is_some() {
            return union;
        }
    }
    let mut union = None;
    for inspection in inspections {
        if let Some(bounds) = parse_bounds(&inspection["bounds"]) {
            merge_bounds(&mut union, bounds);
        }
    }
    union
}

fn required_framing_bounds(
    inspections: &[&Value],
    focus: Option<&Value>,
) -> Result<([f64; 3], [f64; 3]), BkError> {
    framing_bounds(inspections, focus).ok_or_else(|| {
        BkError::state(
            "EMPTY_SCENE",
            "Scene has no visible geometry bounds to auto-frame.",
        )
        .fix_hint(
            "Pass --target and --ortho-scale/--lens+--distance, or open a scene with visible geometry.",
        )
    })
}

fn auto_target(inspections: &[&Value], focus: Option<&Value>) -> Result<[f64; 3], BkError> {
    let (min, max) = required_framing_bounds(inspections, focus)?;
    Ok([
        (min[0] + max[0]) * 0.5,
        (min[1] + max[1]) * 0.5,
        (min[2] + max[2]) * 0.5,
    ])
}

fn auto_ortho_scale(
    inspections: &[&Value],
    focus: Option<&Value>,
    target: [f64; 3],
    views: &[String],
) -> Result<f64, BkError> {
    let (min, max) = required_framing_bounds(inspections, focus)?;
    let corners = [
        [min[0], min[1], min[2]],
        [min[0], min[1], max[2]],
        [min[0], max[1], min[2]],
        [min[0], max[1], max[2]],
        [max[0], min[1], min[2]],
        [max[0], min[1], max[2]],
        [max[0], max[1], min[2]],
        [max[0], max[1], max[2]],
    ];
    let mut required = 0.0_f64;
    for view in views {
        let (right, up) = camera_basis(view);
        let mut max_x = 0.0_f64;
        let mut max_y = 0.0_f64;
        for corner in corners {
            let relative = [
                corner[0] - target[0],
                corner[1] - target[1],
                corner[2] - target[2],
            ];
            max_x = max_x.max(dot(relative, right).abs());
            max_y = max_y.max(dot(relative, up).abs());
        }
        let needed = 2.0 * max_x.max(max_y) * AUTO_FRAME_MARGIN;
        required = required.max(needed);
    }
    if !required.is_finite() {
        return Err(BkError::state(
            "INVALID_SCENE",
            "Scene bounds produced non-finite framing.",
        ));
    }
    Ok(required.max(0.01))
}

fn resolve_reference_plan(
    session: &str,
    preset_path: &Path,
    preset: &Preset,
    reference: Option<&Path>,
    args: &CompareArgs,
) -> Result<ReferencePlan, BkError> {
    let (path, changed) = match reference {
        Some(path) => {
            if !path.is_file() {
                return Err(reference_missing_error(path, preset_path, true));
            }
            let canonical = fs::canonicalize(path).map_err(|err| {
                io_error(format!(
                    "Could not resolve reference image {}: {err}",
                    path.display()
                ))
            })?;
            let changed = preset
                .reference
                .as_ref()
                .map(|saved| saved != &canonical)
                .unwrap_or(true);
            (canonical, changed)
        }
        None => {
            let Some(saved) = preset.reference.clone() else {
                return Err(BkError::new(
                    "REFERENCE_REQUIRED",
                    format!("No reference image is saved for session '{session}'."),
                    EXIT_NOT_FOUND,
                )
                .fix_hint("Pass a local reference image path, for example `bk compare ./refs/chair-side.png --view right`.")
                .details(json!({
                    "session": session,
                    "preset": preset_path.display().to_string(),
                })));
            };
            if !saved.is_file() {
                return Err(reference_missing_error(&saved, preset_path, false));
            }
            (saved, false)
        }
    };
    let scale = match args.scale {
        Some(scale) => scale,
        None if changed => 1.0,
        None => preset
            .alignment
            .map(|alignment| alignment.scale)
            .unwrap_or(1.0),
    };
    require_positive(scale, "--scale")?;
    let offset = match &args.translate {
        Some(raw) => parse_translate(raw)?,
        None if changed => [0, 0],
        None => preset
            .alignment
            .map(|alignment| alignment.offset)
            .unwrap_or([0, 0]),
    };
    let opacity = args.opacity.or(preset.opacity).unwrap_or(DEFAULT_OPACITY);
    if !opacity.is_finite() || !(0.0..=1.0).contains(&opacity) {
        return Err(usage(format!(
            "--opacity must be a finite number in 0..=1; got {opacity}."
        )));
    }
    let image = images::load(&path).map_err(|err| reference_image_error(&path, err))?;
    Ok(ReferencePlan {
        path,
        image,
        alignment: Alignment { scale, offset },
        opacity,
    })
}

fn reference_missing_error(path: &Path, preset_path: &Path, explicit: bool) -> BkError {
    BkError::new(
        "REFERENCE_MISSING",
        format!("Reference image is missing: {}", path.display()),
        EXIT_NOT_FOUND,
    )
    .fix_hint(
        "Pass a new reference image path to `bk compare` to replace it. Modeling is unaffected and the saved scene is not changed.",
    )
    .details(json!({
        "reference": path.display().to_string(),
        "preset": preset_path.display().to_string(),
        "explicit": explicit,
        "recovery": "pass a new reference image path",
    }))
}

fn reference_image_error(path: &Path, err: images::Error) -> BkError {
    match err {
        images::Error::InvalidInput(message) | images::Error::Decode(message) => BkError::usage(
            "INVALID_REFERENCE",
            format!("Invalid reference image {}: {message}", path.display()),
        )
        .fix_hint("Pass a local PNG or JPEG image.")
        .details(json!({ "reference": path.display().to_string() })),
        images::Error::Io(message) => BkError::new(
            "REFERENCE_MISSING",
            format!(
                "Could not read reference image {}: {message}",
                path.display()
            ),
            EXIT_NOT_FOUND,
        )
        .details(json!({ "reference": path.display().to_string() })),
    }
}

fn preview_params(camera: &ResolvedCamera, view: &str) -> Value {
    let mut params = Map::new();
    params.insert("view".into(), view.into());
    params.insert("target".into(), json!(camera.target));
    match camera.mode {
        FrameMode::Orthographic { ortho_scale } => {
            params.insert("ortho_scale".into(), json!(ortho_scale));
        }
        FrameMode::Perspective { lens, distance } => {
            params.insert("lens".into(), json!(lens));
            params.insert("distance".into(), json!(distance));
        }
    }
    params.insert("resolution".into(), json!(camera.resolution));
    params.insert("wireframe".into(), json!(camera.wireframe));
    if let Some(focus) = &camera.focus {
        params.insert("focus".into(), focus.clone());
    }
    Value::Object(params)
}

fn shared_settings(
    camera: &ResolvedCamera,
    opacity: Option<f64>,
    alignment: Option<Alignment>,
) -> Value {
    let (mode, ortho_scale, lens_mm, distance) = match camera.mode {
        FrameMode::Orthographic { ortho_scale } => ("orthographic", Some(ortho_scale), None, None),
        FrameMode::Perspective { lens, distance } => {
            ("perspective", None, Some(lens), Some(distance))
        }
    };
    let mut settings = Map::new();
    settings.insert(
        "units".into(),
        json!({ "length": "meters", "resolution": "pixels" }),
    );
    settings.insert("views".into(), json!(camera.views));
    settings.insert("primary_view".into(), json!(camera.views[0]));
    settings.insert("target".into(), json!(camera.target));
    settings.insert("mode".into(), json!(mode));
    settings.insert("ortho_scale".into(), json!(ortho_scale));
    settings.insert("lens_mm".into(), json!(lens_mm));
    settings.insert("distance".into(), json!(distance));
    settings.insert("resolution".into(), json!(camera.resolution));
    settings.insert("samples".into(), json!(camera.samples));
    settings.insert("wireframe".into(), json!(camera.wireframe));
    settings.insert("focus".into(), camera.focus.clone().unwrap_or(Value::Null));
    if let Some(opacity) = opacity {
        settings.insert("opacity".into(), json!(opacity));
    }
    if let Some(alignment) = alignment {
        settings.insert(
            "alignment".into(),
            json!({
                "scale": alignment.scale,
                "offset": alignment.offset,
            }),
        );
    }
    Value::Object(settings)
}

/// Compare the physical camera and lighting settings returned by preview.js.
/// `unit_scale_length` is intentionally excluded: it describes the scene's
/// internal unit representation, while every camera/framing value above is
/// already normalized to metres.
fn ensure_identical_preview_settings(
    left: &Value,
    right: &Value,
    view: &str,
) -> Result<(), BkError> {
    const FIELDS: [&str; 22] = [
        "view",
        "target",
        "mode",
        "camera_type",
        "location",
        "rotation_euler",
        "ortho_scale",
        "lens_mm",
        "distance",
        "sensor_width_mm",
        "clip_start",
        "clip_end",
        "resolution",
        "resolution_x",
        "resolution_y",
        "frame_m",
        "pixels_per_meter",
        "samples",
        "engine",
        "cycles_device",
        "wireframe",
        "focus",
    ];
    for field in FIELDS {
        let left_value = left.get(field).cloned().unwrap_or(Value::Null);
        let right_value = right.get(field).cloned().unwrap_or(Value::Null);
        if !values_equal(&left_value, &right_value, VIEW_EPSILON) {
            return Err(BkError::state(
                "PREVIEW_MISMATCH",
                format!("Variant preview settings differ for view '{view}' field '{field}'."),
            )
            .details(json!({
                "view": view,
                "field": field,
                "left": left_value,
                "right": right_value,
            })));
        }
    }
    for field in ["world", "studio_lights"] {
        let left_value = left.get(field).cloned().unwrap_or(Value::Null);
        let right_value = right.get(field).cloned().unwrap_or(Value::Null);
        if !values_equal(&left_value, &right_value, VIEW_EPSILON) {
            return Err(BkError::state(
                "PREVIEW_MISMATCH",
                format!("Variant preview lighting differs for view '{view}' field '{field}'."),
            )
            .details(json!({
                "view": view,
                "field": field,
                "left": left_value,
                "right": right_value,
            })));
        }
    }
    Ok(())
}

fn camera_basis(view: &str) -> ([f64; 3], [f64; 3]) {
    let axis = match view {
        "front" => [0.0, -1.0, 0.0],
        "back" => [0.0, 1.0, 0.0],
        "left" => [-1.0, 0.0, 0.0],
        "right" => [1.0, 0.0, 0.0],
        "top" => [0.0, 0.0, 1.0],
        "bottom" => [0.0, 0.0, -1.0],
        _ => [1.0, -1.0, 1.0],
    };
    let dir = normalize(axis);
    let up_hint = if view == "top" || view == "bottom" {
        [0.0, 1.0, 0.0]
    } else {
        [0.0, 0.0, 1.0]
    };
    let forward = [-dir[0], -dir[1], -dir[2]];
    let right = normalize(cross(forward, up_hint));
    let up = normalize(cross(right, forward));
    (right, up)
}

fn normalize(vector: [f64; 3]) -> [f64; 3] {
    let length = (vector[0] * vector[0] + vector[1] * vector[1] + vector[2] * vector[2]).sqrt();
    if !length.is_finite() || length <= 0.0 {
        return [0.0, 0.0, 0.0];
    }
    [vector[0] / length, vector[1] / length, vector[2] / length]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn parse_vec3_value(value: &Value) -> Option<[f64; 3]> {
    let array = value.as_array()?;
    if array.len() != 3 {
        return None;
    }
    let mut out = [0.0_f64; 3];
    for (index, item) in array.iter().enumerate() {
        let number = item.as_f64()?;
        if !number.is_finite() {
            return None;
        }
        out[index] = number;
    }
    Some(out)
}

fn parse_bounds(value: &Value) -> Option<([f64; 3], [f64; 3])> {
    let min = parse_vec3_value(value.get("min")?)?;
    let max = parse_vec3_value(value.get("max")?)?;
    Some((min, max))
}

fn write_contact_sheet(
    bundle: &Bundle,
    columns: Option<usize>,
    images: &[(String, RgbaImage)],
) -> Result<String, BkError> {
    if images.is_empty() {
        return Err(BkError::new(
            "EMPTY_CONTACT_SHEET",
            "Contact sheet requires at least one image.",
            EXIT_ERROR,
        ));
    }
    let tiles: Vec<Tile<'_>> = images
        .iter()
        .map(|(label, image)| Tile {
            label: label.as_str(),
            image,
        })
        .collect();
    let columns = columns.unwrap_or_else(|| tiles.len().min(2));
    if columns == 0 || columns > tiles.len() {
        return Err(usage(format!(
            "--sheet-columns must be between 1 and {}; got {columns}.",
            tiles.len()
        )));
    }
    let sheet =
        images::contact_sheet(&tiles, columns).map_err(|err| image_error("contact sheet", err))?;
    bundle.write_png(CONTACT_SHEET_FILENAME, &sheet)
}

fn save_comparison_files(
    bundle: &Bundle,
    view_dir: Option<&str>,
    left: &RgbaImage,
    right: &RgbaImage,
    comparison: &images::Comparison,
) -> Result<Map<String, Value>, BkError> {
    let prefix = view_dir.filter(|dir| !dir.is_empty());
    let files = [
        ("left", "left.png", left),
        ("right", "right.png", right),
        ("overlay", "overlay.png", &comparison.overlay),
        ("difference", "difference.png", &comparison.difference),
        (
            "side_by_side",
            SIDE_BY_SIDE_FILENAME,
            &comparison.side_by_side,
        ),
    ];
    let mut paths = Map::new();
    for (key, filename, image) in files {
        let relative = match prefix {
            Some(prefix) => format!("{prefix}/{filename}"),
            None => filename.to_string(),
        };
        let absolute = bundle.write_png(&relative, image)?;
        paths.insert(key.into(), absolute.into());
    }
    Ok(paths)
}

fn split_side_by_side(side: &RgbaImage) -> Result<(RgbaImage, RgbaImage), BkError> {
    let (width, height) = side.dimensions();
    if width == 0 || width % 2 != 0 {
        return Err(BkError::new(
            "INVALID_IMAGE",
            format!("Side-by-side image has invalid width {width}."),
            EXIT_ERROR,
        ));
    }
    let half = width / 2;
    let raw = side.as_raw();
    let row_stride = width as usize * 4;
    let half_stride = half as usize * 4;
    let mut left_raw = Vec::with_capacity(half_stride * height as usize);
    let mut right_raw = Vec::with_capacity(half_stride * height as usize);
    for row in 0..height as usize {
        let start = row * row_stride;
        left_raw.extend_from_slice(&raw[start..start + half_stride]);
        right_raw.extend_from_slice(&raw[start + half_stride..start + row_stride]);
    }
    let left = RgbaImage::from_raw(half, height, left_raw).ok_or_else(|| {
        BkError::new(
            "INVALID_IMAGE",
            "Could not rebuild left comparison image.",
            EXIT_ERROR,
        )
    })?;
    let right = RgbaImage::from_raw(half, height, right_raw).ok_or_else(|| {
        BkError::new(
            "INVALID_IMAGE",
            "Could not rebuild right comparison image.",
            EXIT_ERROR,
        )
    })?;
    Ok((left, right))
}

fn render_meta(reply: &Value, output_path: &Path) -> Value {
    let mut meta = Map::new();
    for key in [
        "engine",
        "device",
        "samples",
        "width",
        "height",
        "bytes",
        "elapsed_ms",
        "render_ms",
        "frame",
        "stats",
    ] {
        if let Some(value) = reply.get(key) {
            meta.insert(key.into(), value.clone());
        }
    }
    meta.insert("path".into(), output_path.display().to_string().into());
    Value::Object(meta)
}

fn load_render_image(path: &Path, resolution: u32) -> Result<RgbaImage, BkError> {
    let image = images::load(path).map_err(|err| image_error("loading rendered image", err))?;
    if image.dimensions() != (resolution, resolution) {
        return Err(BkError::new(
            "RENDER_FAILED",
            format!(
                "Expected a {}x{} render at {}, got {}x{}.",
                resolution,
                resolution,
                path.display(),
                image.width(),
                image.height()
            ),
            EXIT_ERROR,
        ));
    }
    Ok(image)
}

fn diff_stats_value(stats: &images::DiffStats, opacity: f64) -> Value {
    let changed_fraction = if stats.total_pixels > 0 {
        stats.changed_pixels as f64 / stats.total_pixels as f64
    } else {
        0.0
    };
    json!({
        "changed_pixels": stats.changed_pixels,
        "total_pixels": stats.total_pixels,
        "changed_fraction": changed_fraction,
        "max_channel_delta": stats.max_channel_delta,
        "mean_channel_delta": stats.mean_channel_delta,
        "opacity": opacity,
    })
}

fn empty_changes() -> Value {
    json!({
        "counts": {
            "added": 0,
            "removed": 0,
            "changed": 0,
            "unchanged": 0,
        },
        "added": [],
        "removed": [],
        "changed": [],
        "unchanged": [],
    })
}

fn compare_measurements(left: &Value, right: &Value) -> Value {
    let left_parts = left
        .get("parts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let right_parts = right
        .get("parts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut left_counts: HashMap<String, usize> = HashMap::new();
    let mut right_counts: HashMap<String, usize> = HashMap::new();
    for part in &left_parts {
        *left_counts.entry(id_key(part)).or_default() += 1;
    }
    for part in &right_parts {
        *right_counts.entry(id_key(part)).or_default() += 1;
    }
    let left_index = index_parts(&left_parts, &left_counts, &right_counts);
    let right_index = index_parts(&right_parts, &left_counts, &right_counts);
    let keys: BTreeSet<String> = left_index
        .keys()
        .chain(right_index.keys())
        .cloned()
        .collect();

    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut changed = Vec::new();
    let mut unchanged = Vec::new();
    for key in keys {
        match (left_index.get(&key), right_index.get(&key)) {
            (None, Some(right_part)) => added.push(summary_entry(right_part)),
            (Some(left_part), None) => removed.push(summary_entry(left_part)),
            (Some(left_part), Some(right_part)) => {
                let mut changed_fields = Vec::new();
                let mut left_changes = Map::new();
                let mut right_changes = Map::new();
                for field in [
                    "type",
                    "parent",
                    "evaluated",
                    "label",
                    "triangles",
                    "geometry",
                    "bounds",
                    "dimensions",
                    "matrix",
                    "issues",
                ] {
                    let left_value = left_part.get(field).cloned().unwrap_or(Value::Null);
                    let right_value = right_part.get(field).cloned().unwrap_or(Value::Null);
                    if !values_equal(&left_value, &right_value, VIEW_EPSILON) {
                        changed_fields.push(field);
                        left_changes.insert(field.into(), left_value);
                        right_changes.insert(field.into(), right_value);
                    }
                }
                if changed_fields.is_empty() {
                    unchanged.push(identity_entry(left_part));
                } else {
                    changed.push(json!({
                        "id": left_part.get("id").cloned().unwrap_or(Value::Null),
                        "name": left_part.get("name").cloned().unwrap_or(Value::Null),
                        "label": left_part.get("label").cloned().unwrap_or(Value::Null),
                        "fields": changed_fields,
                        "left": Value::Object(left_changes),
                        "right": Value::Object(right_changes),
                    }));
                }
            }
            (None, None) => {}
        }
    }
    let counts = json!({
        "added": added.len(),
        "removed": removed.len(),
        "changed": changed.len(),
        "unchanged": unchanged.len(),
        "left_parts": left_parts.len(),
        "right_parts": right_parts.len(),
    });
    json!({
        "counts": counts,
        "added": added,
        "removed": removed,
        "changed": changed,
        "unchanged": unchanged,
    })
}

fn id_key(part: &Value) -> String {
    match part.get("id") {
        None | Some(Value::Null) => "null".to_string(),
        Some(Value::String(text)) => format!("s:{text}"),
        Some(Value::Number(number)) => format!("n:{number}"),
        Some(Value::Bool(value)) => format!("b:{value}"),
        Some(other) => format!("j:{other}"),
    }
}

fn index_parts(
    parts: &[Value],
    left_counts: &HashMap<String, usize>,
    right_counts: &HashMap<String, usize>,
) -> BTreeMap<String, Value> {
    let mut index = BTreeMap::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for part in parts {
        let idk = id_key(part);
        let name = part.get("name").and_then(Value::as_str).unwrap_or("");
        let ambiguous = part.get("id").is_none_or(Value::is_null)
            || left_counts.get(&idk).copied().unwrap_or(0) > 1
            || right_counts.get(&idk).copied().unwrap_or(0) > 1;
        let base_key = if ambiguous {
            format!("{idk}\u{1f}{name}")
        } else {
            idk
        };
        let count = seen.entry(base_key.clone()).or_insert(0);
        let key = if *count == 0 {
            base_key
        } else {
            format!("{base_key}\u{1f}{count}")
        };
        *count += 1;
        index.insert(key, part.clone());
    }
    index
}

fn identity_entry(part: &Value) -> Value {
    json!({
        "id": part.get("id").cloned().unwrap_or(Value::Null),
        "name": part.get("name").cloned().unwrap_or(Value::Null),
        "label": part.get("label").cloned().unwrap_or(Value::Null),
    })
}

fn summary_entry(part: &Value) -> Value {
    json!({
        "id": part.get("id").cloned().unwrap_or(Value::Null),
        "name": part.get("name").cloned().unwrap_or(Value::Null),
        "label": part.get("label").cloned().unwrap_or(Value::Null),
        "type": part.get("type").cloned().unwrap_or(Value::Null),
        "dimensions": part.get("dimensions").cloned().unwrap_or(Value::Null),
        "triangles": part.get("triangles").cloned().unwrap_or(Value::Null),
        "bounds": part.get("bounds").cloned().unwrap_or(Value::Null),
    })
}

fn values_equal(left: &Value, right: &Value, epsilon: f64) -> bool {
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::String(a), Value::String(b)) => a == b,
        (Value::Number(a), Value::Number(b)) => match (a.as_f64(), b.as_f64()) {
            (Some(x), Some(y)) => (x - y).abs() <= epsilon * x.abs().max(y.abs()).max(1.0),
            _ => false,
        },
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|(x, y)| values_equal(x, y, epsilon))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter().all(|(key, value)| {
                    b.get(key)
                        .is_some_and(|other| values_equal(value, other, epsilon))
                })
        }
        _ => false,
    }
}

fn image_error(context: impl AsRef<str>, err: images::Error) -> BkError {
    let context = context.as_ref();
    match err {
        images::Error::InvalidInput(message) => {
            BkError::new("INVALID_IMAGE", format!("{context}: {message}"), EXIT_USAGE)
        }
        images::Error::Io(message) => {
            BkError::new("IO_ERROR", format!("{context}: {message}"), EXIT_ERROR)
        }
        images::Error::Decode(message) => {
            BkError::new("INVALID_IMAGE", format!("{context}: {message}"), EXIT_ERROR)
        }
    }
}

fn usage(message: impl Into<String>) -> BkError {
    BkError::usage("INVALID_ARGUMENT", message)
}

fn ensure_blend_file(path: &Path) -> Result<(), BkError> {
    if path.is_file() {
        return Ok(());
    }
    Err(BkError::new(
        "NOT_FOUND",
        format!("Blend file not found: {}", path.display()),
        EXIT_NOT_FOUND,
    )
    .fix_hint("Pass an existing .blend file resolved from a variant, snapshot, or session."))
}

fn write_json_file<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<(), BkError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            io_error(format!(
                "Could not create directory {}: {err}",
                parent.display()
            ))
        })?;
    }
    let mut text = serde_json::to_vec_pretty(value).map_err(|err| {
        BkError::new(
            "SERIALIZATION_ERROR",
            format!("Could not serialize {}: {err}", path.display()),
            EXIT_ERROR,
        )
    })?;
    text.push(b'\n');
    fs::write(path, text)
        .map_err(|err| io_error(format!("Could not write {}: {err}", path.display())))
}

fn write_json_atomic<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<(), BkError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            io_error(format!(
                "Could not create directory {}: {err}",
                parent.display()
            ))
        })?;
    }
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let temp = path.with_file_name(format!(
        ".{}.tmp-{}-{}",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("preset"),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut text = serde_json::to_vec_pretty(value).map_err(|err| {
        BkError::new(
            "SERIALIZATION_ERROR",
            format!("Could not serialize {}: {err}", path.display()),
            EXIT_ERROR,
        )
    })?;
    text.push(b'\n');
    if let Err(err) = fs::write(&temp, text) {
        let _ = fs::remove_file(&temp);
        return Err(io_error(format!(
            "Could not write {}: {err}",
            temp.display()
        )));
    }
    if let Err(err) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(io_error(format!(
            "Could not replace {}: {err}",
            path.display()
        )));
    }
    Ok(())
}

fn current_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser as _;
    use image::Rgba;
    use std::process::Command;
    use std::sync::OnceLock;

    fn test_ba() -> PathBuf {
        static BA: OnceLock<PathBuf> = OnceLock::new();
        BA.get_or_init(|| {
            let candidate = std::env::var_os("BK_BA")
                .map(PathBuf::from)
                .filter(|path| path.is_file())
                .or_else(|| {
                    std::env::var_os("PATH").and_then(|paths| {
                        std::env::split_paths(&paths)
                            .map(|dir| dir.join("ba"))
                            .find(|path| path.is_file())
                    })
                })
                .or_else(|| {
                    std::env::var_os("HOME").map(|home| {
                        PathBuf::from(home)
                            .join(".local/share/baku/current/bin/ba")
                    })
                    .filter(|path| path.is_file())
                })
                .expect(
                    "real Baku v0.7.5 is required via BK_BA, PATH, or ~/.local/share/baku/current/bin/ba",
                );
            let output = Command::new(&candidate)
                .arg("--version")
                .output()
                .unwrap_or_else(|err| {
                    panic!("could not run {} --version: {err}", candidate.display())
                });
            let text = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && text.split_whitespace().nth(1) == Some("0.7.5"),
                "pinned Baku v0.7.5 required; got {:?}",
                text.trim()
            );
            std::env::set_var("BAKU_GPU", "0");
            std::env::set_var("BK_BA", &candidate);
            candidate
        })
        .clone()
    }

    fn test_config(root: &Path) -> Config {
        let home = root.join("home");
        fs::create_dir_all(home.join("runtime")).unwrap();
        fs::create_dir_all(home.join("locks")).unwrap();
        Config {
            runtime_dir: home.join("runtime"),
            locks_dir: home.join("locks"),
            session_file: home.join("session"),
            home,
            session_override: None,
            force_no_start: false,
        }
    }

    fn unique_suffix() -> String {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        format!(
            "{}-{}-{}",
            std::process::id(),
            current_millis(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )
    }

    fn build_chair(ba: &Path, output: &Path, width: f64) {
        build_chair_with(ba, output, json!({ "seat_width": width }), None);
    }

    fn build_chair_with(ba: &Path, output: &Path, params: Value, extra_code: Option<&str>) {
        let runtime = tempfile::tempdir().unwrap();
        let adapter = BaAdapter::new(ba.to_path_buf(), runtime.path().to_path_buf());
        let session = "x";
        adapter
            .call(
                session,
                "session.reset",
                json!({ "width": 64, "height": 64 }),
                false,
                120_000,
            )
            .unwrap_or_else(|err| panic!("session.reset failed: {err:?}"));
        adapter
            .call(
                session,
                "script.run",
                json!({
                    "code": include_str!("../scripts/chair.js"),
                    "params": params,
                }),
                true,
                120_000,
            )
            .unwrap_or_else(|err| panic!("chair build failed: {err:?}"));
        if let Some(code) = extra_code {
            adapter
                .call(
                    session,
                    "script.run",
                    json!({ "code": code }),
                    true,
                    120_000,
                )
                .unwrap_or_else(|err| panic!("fixture transform failed: {err:?}"));
        }
        adapter
            .call(
                session,
                "session.save",
                json!({ "path": output.display().to_string() }),
                true,
                120_000,
            )
            .unwrap_or_else(|err| panic!("session.save failed: {err:?}"));
        let _ = adapter.call(session, "session.shutdown", json!({}), true, 30_000);
    }

    fn approx(actual: &Value, expected: f64, tolerance: f64, label: &str) {
        let value = actual
            .as_f64()
            .unwrap_or_else(|| panic!("{label}: expected number, got {actual}"));
        assert!(
            (value - expected).abs() <= tolerance,
            "{label}: {value} != {expected} (tolerance {tolerance})"
        );
    }

    fn approx_array(actual: &Value, expected: &Value, tolerance: f64, label: &str) {
        let actual = actual.as_array().unwrap();
        let expected = expected.as_array().unwrap();
        assert_eq!(actual.len(), expected.len(), "{label}: length");
        for (index, (left, right)) in actual.iter().zip(expected).enumerate() {
            let left = left.as_f64().unwrap();
            let right = right.as_f64().unwrap();
            assert!(
                (left - right).abs() <= tolerance,
                "{label}[{index}]: {left} != {right} (tolerance {tolerance})"
            );
        }
    }

    fn find_part<'a>(inspection: &'a Value, id: &str) -> &'a Value {
        inspection["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|part| part["id"] == json!(id))
            .unwrap_or_else(|| panic!("missing part {id}"))
    }

    fn bounds_union(inspections: &[&Value], focus: Option<&str>) -> ([f64; 3], [f64; 3]) {
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        let mut found = false;
        for inspection in inspections {
            let bounds = match focus {
                Some(id) => find_part(inspection, id)["bounds"].clone(),
                None => inspection["bounds"].clone(),
            };
            if bounds.is_null() {
                continue;
            }
            for axis in 0..3 {
                let low = bounds["min"][axis].as_f64().unwrap();
                let high = bounds["max"][axis].as_f64().unwrap();
                min[axis] = min[axis].min(low);
                max[axis] = max[axis].max(high);
            }
            found = true;
        }
        assert!(found, "no bounds for focus {focus:?}");
        (min, max)
    }

    fn center_of(min: [f64; 3], max: [f64; 3]) -> [f64; 3] {
        [
            (min[0] + max[0]) * 0.5,
            (min[1] + max[1]) * 0.5,
            (min[2] + max[2]) * 0.5,
        ]
    }

    fn alpha_bbox(image: &RgbaImage) -> Option<(u32, u32, u32, u32)> {
        let mut bbox: Option<(u32, u32, u32, u32)> = None;
        for y in 0..image.height() {
            for x in 0..image.width() {
                if image.get_pixel(x, y)[3] == 0 {
                    continue;
                }
                let entry = bbox.get_or_insert((x, y, x, y));
                entry.0 = entry.0.min(x);
                entry.1 = entry.1.min(y);
                entry.2 = entry.2.max(x);
                entry.3 = entry.3.max(y);
            }
        }
        bbox
    }

    fn foreground_bbox(path: &Path) -> (u32, u32, u32, u32) {
        let image = images::load(path).unwrap();
        let background = image.get_pixel(0, 0).0;
        let mut bbox: Option<(u32, u32, u32, u32)> = None;
        for y in 0..image.height() {
            for x in 0..image.width() {
                let pixel = image.get_pixel(x, y).0;
                let diff = (0..3)
                    .map(|channel| (pixel[channel] as i32 - background[channel] as i32).abs())
                    .max()
                    .unwrap();
                if diff <= 20 {
                    continue;
                }
                let entry = bbox.get_or_insert((x, y, x, y));
                entry.0 = entry.0.min(x);
                entry.1 = entry.1.min(y);
                entry.2 = entry.2.max(x);
                entry.3 = entry.3.max(y);
            }
        }
        bbox.expect("foreground pixels")
    }

    #[test]
    fn view_arguments_parse_with_options_and_aliases() {
        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            args: CompareArgs,
        }
        let cli = Cli::try_parse_from([
            "bk",
            "--view",
            "front,rear",
            "--opacity",
            "0.5",
            "--wireframe",
            "--focus",
            "part-1",
        ])
        .unwrap();
        assert_eq!(
            cli.args.views,
            Some(vec!["front".to_string(), "rear".to_string()])
        );
        assert_eq!(cli.args.opacity, Some(0.5));
        assert_eq!(cli.args.wireframe, Some(true));
        assert_eq!(cli.args.focus.as_deref(), Some("part-1"));

        let cli = Cli::try_parse_from(["bk", "--view", "right", "--wireframe=false"]).unwrap();
        assert_eq!(cli.args.wireframe, Some(false));
        assert_eq!(cli.args.opacity, None);
        assert_eq!(cli.args.scale, None);
        assert_eq!(cli.args.translate, None);
        assert_eq!(cli.args.resolution, None);
        assert_eq!(cli.args.samples, None);

        assert_eq!(normalize_view("rear").unwrap(), "back");
        assert_eq!(normalize_view("side").unwrap(), "right");
        assert_eq!(normalize_view("iso").unwrap(), "isometric");
        assert!(normalize_view("three-quarter").is_err());
        assert_eq!(parse_target("0.1, -0.2, 0.3").unwrap(), [0.1, -0.2, 0.3]);
        assert_eq!(parse_translate("8,-4").unwrap(), [8, -4]);
        assert!(parse_translate("8").is_err());
    }

    #[test]
    fn focus_resolution_preserves_typed_ids() {
        let mixed = json!({
            "parts": [
                { "id": 7, "name": "Numeric" },
                { "id": "7", "name": "String" },
                { "id": "part-a", "name": "Named" }
            ]
        });
        assert_eq!(resolve_focus_value("\"7\"", &[&mixed]).unwrap(), json!("7"));
        assert_eq!(
            resolve_focus_value("part-a", &[&mixed]).unwrap(),
            json!("part-a")
        );
        assert_eq!(
            resolve_focus_value("7", &[&mixed]).unwrap_err().code,
            "AMBIGUOUS_FOCUS"
        );

        let numeric = json!({ "parts": [{ "id": 7, "name": "Numeric" }] });
        assert_eq!(resolve_focus_value("7", &[&numeric]).unwrap(), json!(7));
        let string_only = json!({ "parts": [{ "id": "7", "name": "String" }] });
        assert_eq!(
            resolve_focus_value("7", &[&string_only]).unwrap(),
            json!("7")
        );
    }

    #[test]
    fn preview_equality_ignores_internal_unit_scale_but_detects_physical_mismatch() {
        let left = json!({
            "view": "front",
            "target": [0.0, 0.2, 0.4],
            "mode": "orthographic",
            "camera_type": "ORTHO",
            "location": [0.0, -10.0, 0.4],
            "rotation_euler": [std::f64::consts::FRAC_PI_2, 0.0, 0.0],
            "ortho_scale": 1.2,
            "lens_mm": null,
            "distance": 10.0,
            "sensor_width_mm": 36.0,
            "clip_start": 0.01,
            "clip_end": 2000.0,
            "resolution": 128,
            "resolution_x": 128,
            "resolution_y": 128,
            "frame_m": 1.2,
            "pixels_per_meter": 106.6666667,
            "samples": 1,
            "engine": "CYCLES",
            "cycles_device": "CPU",
            "wireframe": false,
            "focus": null,
            "unit_scale_length": 1.0,
            "world": {"color": [0.13, 0.145, 0.17], "strength": 1.0},
            "studio_lights": [{
                "name": "BK_Preview_Key", "type": "SUN", "energy": 1.5, "angle": 0.05,
                "direction": [0.0, 0.0, 1.0]
            }],
        });
        let mut right = left.clone();
        right["unit_scale_length"] = json!(0.009999999776482582);
        ensure_identical_preview_settings(&left, &right, "front").unwrap();

        right["ortho_scale"] = json!(1.2001);
        let error = ensure_identical_preview_settings(&left, &right, "front").unwrap_err();
        assert_eq!(error.code, "PREVIEW_MISMATCH");
        assert_eq!(error.details.unwrap()["field"], "ortho_scale");

        let mut right = left.clone();
        right["location"] = json!([0.0, -9.0, 0.4]);
        let error = ensure_identical_preview_settings(&left, &right, "front").unwrap_err();
        assert_eq!(error.code, "PREVIEW_MISMATCH");
        assert_eq!(error.details.unwrap()["field"], "location");

        let mut right = left.clone();
        right["world"]["strength"] = json!(2.0);
        let error = ensure_identical_preview_settings(&left, &right, "front").unwrap_err();
        assert_eq!(error.code, "PREVIEW_MISMATCH");
        assert_eq!(error.details.unwrap()["field"], "world");

        let mut right = left.clone();
        right["studio_lights"][0]["energy"] = json!(2.0);
        let error = ensure_identical_preview_settings(&left, &right, "front").unwrap_err();
        assert_eq!(error.code, "PREVIEW_MISMATCH");
        assert_eq!(error.details.unwrap()["field"], "studio_lights");
    }

    #[test]
    fn measurement_diff_is_per_typed_id_and_tolerant_of_float_noise() {
        let identity =
            json!([1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]);
        let left = json!({
            "parts": [
                {
                    "id": "seat", "name": "Seat", "label": "Seat", "type": "MESH", "parent": null,
                    "evaluated": true, "triangles": 12, "geometry": "aaaa",
                    "bounds": {"min": [0, 0, 0], "max": [1, 1, 1]}, "dimensions": [1, 1, 1],
                    "matrix": identity, "issues": {"suspect_normals": {"count": 0, "samples": []}}
                },
                {
                    "id": 7, "name": "Leg", "label": "Leg", "type": "MESH", "parent": null,
                    "evaluated": true, "triangles": 12, "geometry": "bbbb",
                    "bounds": {"min": [0, 0, 0], "max": [0.4, 0.4, 0.4]}, "dimensions": [0.4, 0.4, 0.4],
                    "matrix": identity, "issues": null
                },
                {
                    "id": "removed", "name": "Old", "label": "Old", "type": "MESH", "parent": null,
                    "evaluated": true, "triangles": 1, "geometry": "cccc",
                    "bounds": null, "dimensions": null, "matrix": null, "issues": null
                }
            ]
        });
        let right = json!({
            "parts": [
                {
                    "id": "seat", "name": "Seat", "label": "Seat", "type": "MESH", "parent": null,
                    "evaluated": true, "triangles": 12, "geometry": "aaaa",
                    "bounds": {"min": [0, 0, 0], "max": [1, 1, 1]}, "dimensions": [1.0000001, 1, 1],
                    "matrix": identity, "issues": {"suspect_normals": {"count": 0, "samples": []}}
                },
                {
                    "id": 7, "name": "Leg", "label": "Leg", "type": "MESH", "parent": null,
                    "evaluated": true, "triangles": 24, "geometry": "dddd",
                    "bounds": {"min": [0, 0, 0], "max": [0.5, 0.5, 0.5]}, "dimensions": [0.5, 0.5, 0.5],
                    "matrix": identity, "issues": null
                },
                {
                    "id": "added", "name": "New", "label": "New", "type": "MESH", "parent": null,
                    "evaluated": false, "triangles": null, "geometry": null,
                    "bounds": null, "dimensions": null, "matrix": null, "issues": null
                }
            ]
        });
        let changes = compare_measurements(&left, &right);
        assert_eq!(changes["counts"]["added"], 1);
        assert_eq!(changes["counts"]["removed"], 1);
        assert_eq!(changes["counts"]["changed"], 1);
        assert_eq!(changes["counts"]["unchanged"], 1);
        assert_eq!(changes["added"][0]["id"], "added");
        assert_eq!(changes["removed"][0]["id"], "removed");
        assert_eq!(changes["unchanged"][0]["id"], "seat");
        let changed = &changes["changed"][0];
        assert_eq!(changed["id"], 7);
        let fields: Vec<&str> = changed["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect();
        for field in ["triangles", "geometry", "bounds", "dimensions"] {
            assert!(
                fields.contains(&field),
                "missing changed field {field}: {fields:?}"
            );
        }
        approx(
            &changed["left"]["dimensions"][0],
            0.4,
            1e-9,
            "left leg width",
        );
        approx(
            &changed["right"]["dimensions"][0],
            0.5,
            1e-9,
            "right leg width",
        );
    }

    #[test]
    fn side_by_side_split_preserves_rows() {
        let mut side = RgbaImage::new(4, 2);
        for x in 0..4 {
            for y in 0..2 {
                side.put_pixel(x, y, Rgba([x as u8 * 10, y as u8 * 20, 0, 255]));
            }
        }
        let (left, right) = split_side_by_side(&side).unwrap();
        assert_eq!(left.dimensions(), (2, 2));
        assert_eq!(right.dimensions(), (2, 2));
        assert_eq!(left.get_pixel(0, 0).0, [0, 0, 0, 255]);
        assert_eq!(left.get_pixel(1, 1).0, [10, 20, 0, 255]);
        assert_eq!(right.get_pixel(0, 0).0, [20, 0, 0, 255]);
        assert_eq!(right.get_pixel(1, 1).0, [30, 20, 0, 255]);
    }

    #[test]
    fn real_baku_variants_compare_chair_widths_and_preset_reuse() {
        let ba = test_ba();
        let dir = tempfile::tempdir().unwrap();
        let config = test_config(dir.path());
        let chair40 = dir.path().join("chair-0.4.blend");
        let chair50 = dir.path().join("chair-0.5.blend");
        build_chair(&ba, &chair40, 0.4);
        build_chair(&ba, &chair50, 0.5);
        let before40 = fs::read(&chair40).unwrap();
        let before50 = fs::read(&chair50).unwrap();

        let live = format!("live-{}", unique_suffix());
        let adapter = BaAdapter::new(ba.clone(), config.runtime_dir.clone());
        adapter
            .call(
                &live,
                "session.open",
                json!({ "path": chair40.display().to_string() }),
                false,
                120_000,
            )
            .unwrap();
        let live_before = commands::inspect_scene(&adapter, &live).unwrap();

        let session = "compare-test";
        let args = CompareArgs {
            views: Some(vec!["front".to_string(), "isometric".to_string()]),
            resolution: Some(256),
            samples: Some(4),
            opacity: Some(0.5),
            ..Default::default()
        };
        let result =
            compare_variants(&config, session, "w040", &chair40, "w050", &chair50, &args).unwrap();
        assert_eq!(fs::read(&chair40).unwrap(), before40);
        assert_eq!(fs::read(&chair50).unwrap(), before50);
        let live_after = commands::inspect_scene(&adapter, &live).unwrap();
        assert_eq!(live_before, live_after);
        let _ = adapter.call(&live, "session.shutdown", json!({}), true, 30_000);

        assert_eq!(result["schema"], RESULT_SCHEMA);
        assert_eq!(result["kind"], "variant");
        assert_eq!(result["session"], session);
        let id = result["comparison_id"].as_str().unwrap();
        let out_dir = PathBuf::from(result["output_dir"].as_str().unwrap());
        assert!(out_dir.starts_with(config.home.join("scenes").join(session).join("comparisons")));
        assert!(out_dir.ends_with(id));
        for file in [
            "left.png",
            "right.png",
            "overlay.png",
            "difference.png",
            "side-by-side.png",
            "contact-sheet.png",
            "manifest.json",
            "views/isometric/left.png",
            "views/isometric/right.png",
            "views/isometric/overlay.png",
            "views/isometric/difference.png",
            "views/isometric/side-by-side.png",
        ] {
            assert!(out_dir.join(file).is_file(), "missing {file}");
        }
        assert_eq!(result["comparison"]["left"], "left.png");
        assert_eq!(result["comparison"]["right"], "right.png");
        assert_eq!(result["comparison"]["overlay"], "overlay.png");
        assert_eq!(result["comparison"]["difference"], "difference.png");
        assert_eq!(result["comparison"]["opacity"], 0.5);
        assert_eq!(
            result["inputs"],
            json!({ "left": { "name": "w040" }, "right": { "name": "w050" } })
        );
        let manifest: Value =
            serde_json::from_slice(&fs::read(out_dir.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["schema"], result["schema"]);
        assert_eq!(manifest["kind"], result["kind"]);
        assert_eq!(manifest["comparison_id"], result["comparison_id"]);
        assert_eq!(manifest["comparison"], result["comparison"]);
        assert_eq!(manifest["paths"], result["paths"]);
        assert_eq!(manifest["inputs"], result["inputs"]);
        assert_eq!(manifest["changes"]["counts"], result["changes"]["counts"]);

        let preset_path = config
            .home
            .join("scenes")
            .join(session)
            .join(PRESET_FILENAME);
        assert!(preset_path.is_file());
        let preset: Value = serde_json::from_slice(&fs::read(&preset_path).unwrap()).unwrap();
        assert_eq!(preset["schema"], PRESET_SCHEMA);
        assert_eq!(preset["views"], json!(["front", "isometric"]));
        assert_eq!(preset["mode"], "orthographic");
        assert_eq!(preset["resolution"], 256);
        assert_eq!(preset["samples"], 4);
        assert_eq!(preset["opacity"], 0.5);

        assert_eq!(result["settings"]["units"]["length"], "meters");
        assert_eq!(result["settings"]["mode"], "orthographic");
        assert_eq!(result["settings"]["views"], json!(["front", "isometric"]));
        assert_eq!(result["settings"]["primary_view"], "front");
        assert_eq!(result["settings"]["resolution"], 256);
        assert_eq!(result["settings"]["samples"], 4);
        assert!(result["settings"]["ortho_scale"].as_f64().unwrap() > 0.0);
        assert_eq!(result["settings"]["target"].as_array().unwrap().len(), 3);

        let left_settings = &result["views"]["front"]["settings"]["left"];
        let right_settings = &result["views"]["front"]["settings"]["right"];
        assert_eq!(left_settings["engine"], "CYCLES");
        assert_eq!(left_settings["cycles_device"], "CPU");
        for key in [
            "target",
            "ortho_scale",
            "location",
            "rotation_euler",
            "frame_m",
            "pixels_per_meter",
            "resolution",
            "samples",
            "engine",
            "cycles_device",
            "unit_scale_length",
            "studio_lights",
            "world",
        ] {
            assert_eq!(
                left_settings[key], right_settings[key],
                "variant camera/lighting/framing field {key} differs"
            );
        }

        let left_width = result["measurements"]["left"]["dimensions"][0]
            .as_f64()
            .unwrap();
        let right_width = result["measurements"]["right"]["dimensions"][0]
            .as_f64()
            .unwrap();
        assert!((left_width - 0.4).abs() < 0.005, "left width {left_width}");
        assert!(
            (right_width - 0.5).abs() < 0.005,
            "right width {right_width}"
        );
        assert!((right_width / left_width - 1.25).abs() < 0.005);

        let changes = &result["changes"];
        assert_eq!(changes["counts"]["added"], 0);
        assert_eq!(changes["counts"]["removed"], 0);
        assert!(changes["counts"]["changed"].as_u64().unwrap() > 0);
        assert!(changes["counts"]["unchanged"].as_u64().unwrap() >= 1);
        let cushion = changes["changed"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["id"] == "baku-kit/chair/v1/object/seat.cushion")
            .expect("seat cushion should change");
        assert!(cushion["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|field| field == "dimensions"));
        approx(
            &cushion["left"]["dimensions"][0],
            0.4,
            0.005,
            "cushion left width",
        );
        approx(
            &cushion["right"]["dimensions"][0],
            0.5,
            0.005,
            "cushion right width",
        );
        assert!(changes["unchanged"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == "baku-kit/chair/v1/object/root"));

        let left_box = foreground_bbox(&out_dir.join("left.png"));
        let right_box = foreground_bbox(&out_dir.join("right.png"));
        let left_px = left_box.2 - left_box.0 + 1;
        let right_px = right_box.2 - right_box.0 + 1;
        let ratio = right_px as f64 / left_px as f64;
        assert!(
            (ratio - 1.25).abs() < 0.04,
            "same-scale pixel width ratio {right_px}/{left_px} = {ratio}"
        );
        assert!(result["diff"]["changed_pixels"].as_u64().unwrap() > 0);
        assert_eq!(result["views"]["front"]["diff"], result["diff"]);

        let second = compare_variants(
            &config,
            session,
            "w040",
            &chair40,
            "w050",
            &chair50,
            &CompareArgs::default(),
        )
        .unwrap();
        assert_ne!(second["comparison_id"], result["comparison_id"]);
        assert_ne!(second["output_dir"], result["output_dir"]);
        assert_eq!(second["settings"]["views"], result["settings"]["views"]);
        approx(
            &second["settings"]["ortho_scale"],
            result["settings"]["ortho_scale"].as_f64().unwrap(),
            1e-9,
            "reused variant ortho scale",
        );
        approx_array(
            &second["settings"]["target"],
            &result["settings"]["target"],
            1e-9,
            "reused variant target",
        );
        assert_eq!(second["settings"]["resolution"], 256);
        assert_eq!(second["settings"]["samples"], 4);
        assert_eq!(second["settings"]["opacity"], 0.5);

        let same = compare_variants(
            &config,
            session,
            "same-a",
            &chair40,
            "same-b",
            &chair40,
            &CompareArgs {
                views: Some(vec!["front".to_string()]),
                resolution: Some(192),
                samples: Some(2),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(same["changes"]["counts"]["changed"], 0);
        assert_eq!(same["changes"]["counts"]["added"], 0);
        assert_eq!(same["changes"]["counts"]["removed"], 0);
        assert_eq!(
            same["changes"]["counts"]["unchanged"],
            same["changes"]["counts"]["left_parts"]
        );
        assert_eq!(same["diff"]["changed_pixels"], 0);
        assert_eq!(same["diff"]["max_channel_delta"], 0);
        assert_eq!(fs::read(&chair40).unwrap(), before40);
        assert_eq!(fs::read(&chair50).unwrap(), before50);
    }

    #[test]
    fn real_baku_reference_alignment_reuse_and_missing_recovery() {
        let ba = test_ba();
        let dir = tempfile::tempdir().unwrap();
        let config = test_config(dir.path());
        let chair = dir.path().join("chair.blend");
        build_chair(&ba, &chair, 0.4);
        let before_chair = fs::read(&chair).unwrap();

        let reference = dir.path().join("ref.png");
        let mut reference_image = RgbaImage::from_pixel(64, 64, Rgba([0, 0, 0, 0]));
        for y in 12..28 {
            for x in 8..24 {
                reference_image.put_pixel(x, y, Rgba([255, 255, 255, 255]));
            }
        }
        images::save_png(&reference, &reference_image).unwrap();
        let before_reference = fs::read(&reference).unwrap();

        let session = "reference-session";
        let args = CompareArgs {
            views: Some(vec!["front".to_string()]),
            resolution: Some(256),
            samples: Some(4),
            scale: Some(2.0),
            translate: Some("11,-7".to_string()),
            opacity: Some(0.35),
            ..Default::default()
        };
        let first = compare_reference(&config, session, &chair, Some(&reference), &args).unwrap();
        assert_eq!(fs::read(&chair).unwrap(), before_chair);
        assert_eq!(fs::read(&reference).unwrap(), before_reference);
        assert_eq!(first["schema"], RESULT_SCHEMA);
        assert_eq!(first["kind"], "reference");
        let out_dir = PathBuf::from(first["output_dir"].as_str().unwrap());
        for file in [
            "left.png",
            "right.png",
            "overlay.png",
            "difference.png",
            "side-by-side.png",
            "contact-sheet.png",
            "manifest.json",
        ] {
            assert!(out_dir.join(file).is_file(), "missing {file}");
        }
        assert_eq!(first["comparison"]["left"], "left.png");
        assert_eq!(first["comparison"]["right"], "right.png");
        assert_eq!(first["comparison"]["overlay"], "overlay.png");
        assert_eq!(first["comparison"]["difference"], "difference.png");
        assert_eq!(first["comparison"]["opacity"], 0.35);
        assert_eq!(first["settings"]["alignment"]["scale"], 2.0);
        assert_eq!(first["settings"]["alignment"]["offset"], json!([11, -7]));
        assert_eq!(first["settings"]["opacity"], 0.35);
        assert_eq!(first["settings"]["views"], json!(["front"]));
        let target = first["settings"]["target"].clone();
        let ortho_scale = first["settings"]["ortho_scale"].clone();

        let right = images::load(&out_dir.join("right.png")).unwrap();
        assert_eq!(right.dimensions(), (256, 256));
        let bbox = alpha_bbox(&right).expect("aligned reference must be visible");
        let center_x = (bbox.0 + bbox.2) as f64 / 2.0;
        let center_y = (bbox.1 + bbox.3) as f64 / 2.0;
        assert!(
            (center_x - 106.5).abs() <= 2.0,
            "aligned center x {center_x}, bbox {bbox:?}"
        );
        assert!(
            (center_y - 96.5).abs() <= 2.0,
            "aligned center y {center_y}, bbox {bbox:?}"
        );
        let width = bbox.2 - bbox.0 + 1;
        let height = bbox.3 - bbox.1 + 1;
        assert!((28..=36).contains(&width), "aligned width {width}");
        assert!((28..=36).contains(&height), "aligned height {height}");
        assert_eq!(
            images::load(&out_dir.join("left.png"))
                .unwrap()
                .dimensions(),
            (256, 256)
        );
        assert_eq!(
            images::load(&out_dir.join("overlay.png"))
                .unwrap()
                .dimensions(),
            (256, 256)
        );
        assert!(first["diff"]["changed_pixels"].as_u64().unwrap() > 0);

        let preset_path = config
            .home
            .join("scenes")
            .join(session)
            .join(PRESET_FILENAME);
        assert!(preset_path.is_file());
        let reference_canonical = fs::canonicalize(&reference).unwrap().display().to_string();
        assert_eq!(
            first["inputs"],
            json!({ "session": session, "reference": reference_canonical })
        );
        assert!(first["inputs"].get("blend").is_none());
        let manifest: Value =
            serde_json::from_slice(&fs::read(out_dir.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["inputs"], first["inputs"]);
        let preset: Value = serde_json::from_slice(&fs::read(&preset_path).unwrap()).unwrap();
        assert_eq!(preset["reference"], reference_canonical);
        assert_eq!(preset["alignment"]["scale"], 2.0);
        assert_eq!(preset["alignment"]["offset"], json!([11, -7]));
        assert_eq!(preset["opacity"], 0.35);
        assert_eq!(preset["views"], json!(["front"]));

        let second =
            compare_reference(&config, session, &chair, None, &CompareArgs::default()).unwrap();
        assert_ne!(second["comparison_id"], first["comparison_id"]);
        assert_ne!(second["output_dir"], first["output_dir"]);
        assert_eq!(
            second["settings"]["alignment"],
            first["settings"]["alignment"]
        );
        assert_eq!(second["settings"]["opacity"], 0.35);
        approx_array(
            &second["settings"]["target"],
            &target,
            1e-9,
            "reused target",
        );
        approx(
            &second["settings"]["ortho_scale"],
            ortho_scale.as_f64().unwrap(),
            1e-9,
            "reused ortho scale",
        );
        assert_eq!(second["settings"]["views"], json!(["front"]));
        assert_eq!(second["inputs"]["reference"], reference_canonical);
        let second_dir = PathBuf::from(second["output_dir"].as_str().unwrap());
        assert_eq!(
            fs::read(second_dir.join("left.png")).unwrap(),
            fs::read(out_dir.join("left.png")).unwrap()
        );
        assert_eq!(
            fs::read(second_dir.join("right.png")).unwrap(),
            fs::read(out_dir.join("right.png")).unwrap()
        );

        let third = compare_reference(
            &config,
            session,
            &chair,
            None,
            &CompareArgs {
                opacity: Some(0.5),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(third["settings"]["opacity"], 0.5);
        assert_eq!(third["settings"]["alignment"]["scale"], 2.0);
        assert_eq!(third["settings"]["alignment"]["offset"], json!([11, -7]));
        let preset: Value = serde_json::from_slice(&fs::read(&preset_path).unwrap()).unwrap();
        assert_eq!(preset["opacity"], 0.5);
        assert_eq!(preset["alignment"]["scale"], 2.0);

        let comparisons_root = config.home.join("scenes").join(session).join("comparisons");
        let dir_count = || fs::read_dir(&comparisons_root).unwrap().count();
        let before_dirs = dir_count();
        fs::remove_file(&reference).unwrap();
        let missing =
            compare_reference(&config, session, &chair, None, &CompareArgs::default()).unwrap_err();
        assert_eq!(missing.code, "REFERENCE_MISSING");
        assert_eq!(missing.exit_code, EXIT_NOT_FOUND);
        assert!(missing
            .fix_hint
            .as_deref()
            .unwrap_or("")
            .contains("new reference"));
        assert_eq!(
            missing.details.as_ref().unwrap()["reference"],
            reference_canonical
        );
        assert_eq!(
            missing.details.as_ref().unwrap()["preset"],
            preset_path.display().to_string()
        );
        assert_eq!(dir_count(), before_dirs);
        assert_eq!(fs::read(&chair).unwrap(), before_chair);
        let preset_after_missing: Value =
            serde_json::from_slice(&fs::read(&preset_path).unwrap()).unwrap();
        assert_eq!(preset_after_missing, preset);

        let new_reference = dir.path().join("new-ref.png");
        let new_image = RgbaImage::from_pixel(48, 48, Rgba([255, 255, 255, 255]));
        images::save_png(&new_reference, &new_image).unwrap();
        let recovered = compare_reference(
            &config,
            session,
            &chair,
            Some(&new_reference),
            &CompareArgs {
                opacity: Some(0.4),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(recovered["settings"]["opacity"], 0.4);
        assert_eq!(recovered["settings"]["alignment"]["scale"], 1.0);
        assert_eq!(recovered["settings"]["alignment"]["offset"], json!([0, 0]));
        approx_array(
            &recovered["settings"]["target"],
            &target,
            1e-9,
            "recovered target",
        );
        approx(
            &recovered["settings"]["ortho_scale"],
            ortho_scale.as_f64().unwrap(),
            1e-9,
            "recovered ortho scale",
        );
        let new_canonical = fs::canonicalize(&new_reference)
            .unwrap()
            .display()
            .to_string();
        let preset_recovered: Value =
            serde_json::from_slice(&fs::read(&preset_path).unwrap()).unwrap();
        assert_eq!(preset_recovered["reference"], new_canonical);
        let reused =
            compare_reference(&config, session, &chair, None, &CompareArgs::default()).unwrap();
        assert_eq!(reused["settings"]["alignment"]["scale"], 1.0);
        assert_eq!(reused["settings"]["opacity"], 0.4);
        assert_eq!(fs::read(&chair).unwrap(), before_chair);
        assert!(
            fs::read_dir(&config.runtime_dir).unwrap().next().is_none(),
            "compare_reference used the working runtime directory"
        );
    }

    #[test]
    fn real_baku_preview_views_contact_sheet_focus_wireframe_and_reuse() {
        let ba = test_ba();
        let dir = tempfile::tempdir().unwrap();
        let config = test_config(dir.path());
        let chair = dir.path().join("chair.blend");
        build_chair(&ba, &chair, 0.4);
        let before = fs::read(&chair).unwrap();
        let session = "preview-session";
        let focus_id = "baku-kit/chair/v1/object/seat.cushion";
        let args = CompareArgs {
            views: Some(vec!["front".to_string(), "isometric".to_string()]),
            resolution: Some(192),
            samples: Some(1),
            focus: Some(focus_id.to_string()),
            sheet_columns: Some(2),
            ..Default::default()
        };
        let first = preview(&config, session, &chair, &args).unwrap();
        assert_eq!(fs::read(&chair).unwrap(), before);
        assert_eq!(first["schema"], RESULT_SCHEMA);
        assert_eq!(first["kind"], "preview");
        assert!(first["comparison"].is_null());
        assert_eq!(first["inputs"], json!({ "session": session }));
        assert!(first["inputs"].get("blend").is_none());
        assert_eq!(first["changes"]["added"], json!([]));
        assert_eq!(first["changes"]["removed"], json!([]));
        assert_eq!(first["changes"]["changed"], json!([]));
        assert_eq!(first["changes"]["unchanged"], json!([]));
        assert!(first["diff"].is_null());
        assert_eq!(first["settings"]["views"], json!(["front", "isometric"]));
        assert_eq!(first["settings"]["focus"], focus_id);
        assert_eq!(first["settings"]["wireframe"], false);
        assert_eq!(first["settings"]["resolution"], 192);
        assert_eq!(first["settings"]["samples"], 1);
        assert!(first["settings"]["ortho_scale"].as_f64().unwrap() > 0.0);

        let out_dir = PathBuf::from(first["output_dir"].as_str().unwrap());
        for file in [
            "render.png",
            "contact-sheet.png",
            "manifest.json",
            "views/isometric/render.png",
        ] {
            assert!(out_dir.join(file).is_file(), "missing {file}");
        }
        assert!(!out_dir.join("views/front/render.png").exists());
        let front_settings = &first["views"]["front"]["settings"];
        assert_eq!(front_settings["focus"], focus_id);
        assert_eq!(
            front_settings["focused_objects"],
            json!(["BK_Chair_Seat_Cushion"])
        );
        assert_eq!(
            front_settings["visible_objects"],
            json!(["BK_Chair_Seat_Cushion"])
        );
        assert_eq!(front_settings["wireframe"], false);
        assert_eq!(front_settings["engine"], "CYCLES");
        assert_eq!(front_settings["cycles_device"], "CPU");
        let part = find_part(&first["measurements"]["scene"], focus_id);
        for axis in 0..3 {
            let min = part["bounds"]["min"][axis].as_f64().unwrap();
            let max = part["bounds"]["max"][axis].as_f64().unwrap();
            approx(
                &first["settings"]["target"][axis],
                (min + max) / 2.0,
                1e-5,
                "focus auto target",
            );
        }
        assert!(out_dir.join("views/isometric/render.png").is_file());
        assert_ne!(
            fs::read(out_dir.join("render.png")).unwrap(),
            fs::read(out_dir.join("views/isometric/render.png")).unwrap()
        );
        let sheet = images::load(&out_dir.join("contact-sheet.png")).unwrap();
        assert!(sheet.width() > 192);
        let manifest: Value =
            serde_json::from_slice(&fs::read(out_dir.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["schema"], first["schema"]);
        assert_eq!(manifest["kind"], first["kind"]);
        assert_eq!(manifest["comparison_id"], first["comparison_id"]);
        assert_eq!(manifest["paths"], first["paths"]);
        assert_eq!(manifest["inputs"], first["inputs"]);
        assert_eq!(manifest["settings"]["views"], first["settings"]["views"]);
        assert_eq!(manifest["settings"]["focus"], first["settings"]["focus"]);

        let preset_path = config
            .home
            .join("scenes")
            .join(session)
            .join(PRESET_FILENAME);
        assert!(preset_path.is_file());
        let second = preview(&config, session, &chair, &CompareArgs::default()).unwrap();
        assert_ne!(second["output_dir"], first["output_dir"]);
        assert_eq!(second["settings"]["views"], first["settings"]["views"]);
        assert_eq!(second["settings"]["focus"], first["settings"]["focus"]);
        assert_eq!(second["settings"]["target"], first["settings"]["target"]);
        assert_eq!(
            second["settings"]["ortho_scale"],
            first["settings"]["ortho_scale"]
        );
        assert_eq!(second["settings"]["resolution"], 192);
        assert_eq!(second["settings"]["samples"], 1);
        let second_dir = PathBuf::from(second["output_dir"].as_str().unwrap());
        assert_eq!(
            fs::read(second_dir.join("render.png")).unwrap(),
            fs::read(out_dir.join("render.png")).unwrap()
        );

        let wire = preview(
            &config,
            session,
            &chair,
            &CompareArgs {
                views: Some(vec!["front".to_string()]),
                wireframe: Some(true),
                resolution: Some(128),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(wire["settings"]["wireframe"], true);
        assert_eq!(wire["settings"]["focus"], focus_id);
        assert_eq!(wire["settings"]["resolution"], 128);
        assert_eq!(wire["settings"]["views"], json!(["front"]));
        let wire_settings = &wire["views"]["front"]["settings"];
        assert_eq!(wire_settings["wireframe"], true);
        assert_eq!(
            wire_settings["focused_objects"],
            json!(["BK_Chair_Seat_Cushion"])
        );
        let wire_dir = PathBuf::from(wire["output_dir"].as_str().unwrap());
        let wire_image = images::load(&wire_dir.join("render.png")).unwrap();
        assert_eq!(wire_image.dimensions(), (128, 128));
        let corner = wire_image.get_pixel(0, 0).0;
        assert!(
            corner[0] >= 245 && corner[1] >= 245 && corner[2] >= 245,
            "wireframe background should be white, got {corner:?}"
        );
        let mut dark = 0u32;
        for pixel in wire_image.pixels() {
            if pixel[0] < 100 && pixel[1] < 100 && pixel[2] < 100 {
                dark += 1;
            }
        }
        assert!(dark > 10, "wireframe render had only {dark} dark pixels");

        let shaded = preview(
            &config,
            session,
            &chair,
            &CompareArgs {
                views: Some(vec!["front".to_string()]),
                wireframe: Some(false),
                resolution: Some(128),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(shaded["settings"]["wireframe"], false);
        assert_eq!(shaded["views"]["front"]["settings"]["wireframe"], false);

        let backrest_id = "baku-kit/chair/v1/object/backrest.shell";
        let refocused = preview(
            &config,
            session,
            &chair,
            &CompareArgs {
                views: Some(vec!["front".to_string()]),
                focus: Some(backrest_id.to_string()),
                resolution: Some(128),
                samples: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(refocused["settings"]["focus"], backrest_id);
        let backrest_part = find_part(&refocused["measurements"]["scene"], backrest_id);
        for axis in 0..3 {
            let low = backrest_part["bounds"]["min"][axis].as_f64().unwrap();
            let high = backrest_part["bounds"]["max"][axis].as_f64().unwrap();
            approx(
                &refocused["settings"]["target"][axis],
                (low + high) * 0.5,
                1e-5,
                "refocused target",
            );
        }
        assert_ne!(
            refocused["settings"]["ortho_scale"],
            shaded["settings"]["ortho_scale"]
        );
        assert_ne!(
            refocused["settings"]["target"],
            shaded["settings"]["target"]
        );

        let explicit = preview(
            &config,
            session,
            &chair,
            &CompareArgs {
                views: Some(vec!["front".to_string()]),
                focus: Some(focus_id.to_string()),
                target: Some("0.1,0.2,0.3".to_string()),
                ortho_scale: Some(1.5),
                resolution: Some(128),
                samples: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(explicit["settings"]["focus"], focus_id);
        assert_eq!(explicit["settings"]["target"], json!([0.1, 0.2, 0.3]));
        approx(
            &explicit["settings"]["ortho_scale"],
            1.5,
            1e-9,
            "explicit focus-change ortho",
        );

        let perspective = preview(
            &config,
            session,
            &chair,
            &CompareArgs {
                views: Some(vec!["isometric".to_string()]),
                lens: Some(50.0),
                distance: Some(2.5),
                resolution: Some(96),
                samples: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(perspective["settings"]["mode"], "perspective");
        approx(&perspective["settings"]["lens_mm"], 50.0, 1e-9, "lens_mm");
        approx(&perspective["settings"]["distance"], 2.5, 1e-9, "distance");
        assert!(perspective["settings"]["ortho_scale"].is_null());
        assert_eq!(
            perspective["views"]["isometric"]["settings"]["camera_type"],
            "PERSP"
        );
        approx(
            &perspective["views"]["isometric"]["settings"]["frame_m"],
            2.5 * 36.0 / 50.0,
            1e-6,
            "perspective frame_m",
        );
        assert_eq!(fs::read(&chair).unwrap(), before);
        assert!(
            fs::read_dir(&config.runtime_dir).unwrap().next().is_none(),
            "preview used the working runtime directory"
        );
    }

    #[test]
    fn real_baku_variant_union_framing_focus_and_explicit_camera_overrides() {
        let ba = test_ba();
        let dir = tempfile::tempdir().unwrap();
        let config = test_config(dir.path());
        let small = dir.path().join("chair-small.blend");
        let large = dir.path().join("chair-large-shifted.blend");
        build_chair(&ba, &small, 0.34);
        build_chair_with(
            &ba,
            &large,
            json!({ "seat_width": 0.62 }),
            Some("D.objects.get('BK_Chair_Root').location = [0.35, 0.0, 0.0]; return true;"),
        );
        let before_small = fs::read(&small).unwrap();
        let before_large = fs::read(&large).unwrap();

        let session = "union-framing";
        let result = compare_variants(
            &config,
            session,
            "small",
            &small,
            "large",
            &large,
            &CompareArgs {
                views: Some(vec!["front".to_string()]),
                resolution: Some(192),
                samples: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            result["inputs"],
            json!({ "left": { "name": "small" }, "right": { "name": "large" } })
        );
        let (min, max) = bounds_union(
            &[
                &result["measurements"]["left"],
                &result["measurements"]["right"],
            ],
            None,
        );
        let center = center_of(min, max);
        for axis in 0..3 {
            approx(
                &result["settings"]["target"][axis],
                center[axis],
                1e-5,
                "union scene target",
            );
        }
        let expected_ortho = (max[0] - min[0]).max(max[2] - min[2]) * AUTO_FRAME_MARGIN;
        approx(
            &result["settings"]["ortho_scale"],
            expected_ortho,
            1e-5,
            "union scene ortho scale",
        );
        let scene_dir = PathBuf::from(result["output_dir"].as_str().unwrap());
        for side in ["left.png", "right.png"] {
            let bbox = foreground_bbox(&scene_dir.join(side));
            assert!(
                bbox.0 > 0 && bbox.1 > 0 && bbox.2 < 191 && bbox.3 < 191,
                "union scene {side} clipped: {bbox:?}"
            );
        }

        let focus_session = "union-focus";
        let focus_id = "baku-kit/chair/v1/object/seat.cushion";
        let focused = compare_variants(
            &config,
            focus_session,
            "small",
            &small,
            "large",
            &large,
            &CompareArgs {
                views: Some(vec!["front".to_string()]),
                focus: Some(focus_id.to_string()),
                resolution: Some(192),
                samples: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(focused["settings"]["focus"], focus_id);
        let (min, max) = bounds_union(
            &[
                &focused["measurements"]["left"],
                &focused["measurements"]["right"],
            ],
            Some(focus_id),
        );
        let center = center_of(min, max);
        for axis in 0..3 {
            approx(
                &focused["settings"]["target"][axis],
                center[axis],
                1e-5,
                "union focus target",
            );
        }
        let expected_ortho = (max[0] - min[0]).max(max[2] - min[2]) * AUTO_FRAME_MARGIN;
        approx(
            &focused["settings"]["ortho_scale"],
            expected_ortho,
            1e-5,
            "union focus ortho scale",
        );
        let focus_dir = PathBuf::from(focused["output_dir"].as_str().unwrap());
        for side in ["left.png", "right.png"] {
            let bbox = foreground_bbox(&focus_dir.join(side));
            assert!(
                bbox.0 > 0 && bbox.1 > 0 && bbox.2 < 191 && bbox.3 < 191,
                "union focus {side} clipped: {bbox:?}"
            );
        }

        let backrest_id = "baku-kit/chair/v1/object/backrest.shell";
        let refocused = compare_variants(
            &config,
            focus_session,
            "small",
            &small,
            "large",
            &large,
            &CompareArgs {
                views: Some(vec!["front".to_string()]),
                focus: Some(backrest_id.to_string()),
                resolution: Some(192),
                samples: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(refocused["settings"]["focus"], backrest_id);
        assert_ne!(
            refocused["settings"]["target"],
            focused["settings"]["target"]
        );
        let (min, max) = bounds_union(
            &[
                &refocused["measurements"]["left"],
                &refocused["measurements"]["right"],
            ],
            Some(backrest_id),
        );
        let center = center_of(min, max);
        for axis in 0..3 {
            approx(
                &refocused["settings"]["target"][axis],
                center[axis],
                1e-5,
                "refocused variant target",
            );
        }
        let expected_ortho = (max[0] - min[0]).max(max[2] - min[2]) * AUTO_FRAME_MARGIN;
        approx(
            &refocused["settings"]["ortho_scale"],
            expected_ortho,
            1e-5,
            "refocused variant ortho scale",
        );
        let refocus_dir = PathBuf::from(refocused["output_dir"].as_str().unwrap());
        for side in ["left.png", "right.png"] {
            let bbox = foreground_bbox(&refocus_dir.join(side));
            assert!(
                bbox.0 > 0 && bbox.1 > 0 && bbox.2 < 191 && bbox.3 < 191,
                "refocused variant {side} clipped: {bbox:?}"
            );
        }

        let explicit = compare_variants(
            &config,
            focus_session,
            "small",
            &small,
            "large",
            &large,
            &CompareArgs {
                views: Some(vec!["front".to_string()]),
                focus: Some(focus_id.to_string()),
                target: Some("0.0,0.0,0.5".to_string()),
                ortho_scale: Some(2.0),
                resolution: Some(128),
                samples: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(explicit["settings"]["focus"], focus_id);
        assert_eq!(explicit["settings"]["target"], json!([0.0, 0.0, 0.5]));
        approx(
            &explicit["settings"]["ortho_scale"],
            2.0,
            1e-9,
            "explicit variant ortho scale",
        );
        assert_eq!(fs::read(&small).unwrap(), before_small);
        assert_eq!(fs::read(&large).unwrap(), before_large);
    }

    #[test]
    fn real_baku_cross_unit_chair_uses_same_physical_camera_and_projection() {
        let ba = test_ba();
        let dir = tempfile::tempdir().unwrap();
        let config = test_config(dir.path());
        let meters = dir.path().join("chair-meters.blend");
        let centimeters = dir.path().join("chair-centimeters.blend");
        build_chair(&ba, &meters, 0.5);
        build_chair_with(
            &ba,
            &centimeters,
            json!({ "seat_width": 0.5 }),
            Some(
                "C.scene.unit_settings.system = 'METRIC';\
                 C.scene.unit_settings.scale_length = 0.01;\
                 D.objects.get('BK_Chair_Root').scale = [100, 100, 100];\
                 return true;",
            ),
        );
        let before_meters = fs::read(&meters).unwrap();
        let before_centimeters = fs::read(&centimeters).unwrap();

        let session = "cross-unit";
        let result = compare_variants(
            &config,
            session,
            "meters",
            &meters,
            "centimeters",
            &centimeters,
            &CompareArgs {
                views: Some(vec!["front".to_string()]),
                resolution: Some(192),
                samples: Some(1),
                ortho_scale: Some(1.2),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            result["inputs"],
            json!({ "left": { "name": "meters" }, "right": { "name": "centimeters" } })
        );
        let left_settings = &result["views"]["front"]["settings"]["left"];
        let right_settings = &result["views"]["front"]["settings"]["right"];
        approx(
            &left_settings["unit_scale_length"],
            1.0,
            1e-6,
            "metres unit scale",
        );
        approx(
            &right_settings["unit_scale_length"],
            0.01,
            1e-6,
            "centimetres unit scale",
        );
        for key in [
            "target",
            "ortho_scale",
            "location",
            "rotation_euler",
            "frame_m",
            "pixels_per_meter",
            "clip_start",
            "clip_end",
            "world",
            "studio_lights",
        ] {
            assert_eq!(
                left_settings[key], right_settings[key],
                "cross-unit physical preview field {key} differs"
            );
        }
        approx(
            &left_settings["pixels_per_meter"],
            160.0,
            1e-4,
            "pixels per metre",
        );
        approx(
            &result["measurements"]["left"]["dimensions"][0],
            0.5,
            1e-4,
            "metres chair width",
        );
        approx(
            &result["measurements"]["right"]["dimensions"][0],
            0.5,
            1e-4,
            "centimetres chair width in metres",
        );

        let out_dir = PathBuf::from(result["output_dir"].as_str().unwrap());
        let left_box = foreground_bbox(&out_dir.join("left.png"));
        let right_box = foreground_bbox(&out_dir.join("right.png"));
        let left_width = left_box.2 - left_box.0 + 1;
        let right_width = right_box.2 - right_box.0 + 1;
        let expected_width = 0.5 / 1.2 * 192.0;
        assert!(
            (left_width as f64 - expected_width).abs() <= 2.0,
            "metres projected width {left_width}, expected {expected_width}"
        );
        assert!(
            (right_width as f64 - expected_width).abs() <= 2.0,
            "centimetres projected width {right_width}, expected {expected_width}"
        );
        assert_eq!(
            left_width, right_width,
            "same chair must project to the same pixel width across units"
        );
        assert_eq!(
            left_box.3 - left_box.1,
            right_box.3 - right_box.1,
            "same chair must project to the same pixel height across units"
        );
        assert_eq!(fs::read(&meters).unwrap(), before_meters);
        assert_eq!(fs::read(&centimeters).unwrap(), before_centimeters);
    }
}
