use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::checks::REQUIRED_RULES;

pub const PROFILE_SCHEMA: &str = "bk.delivery.profile/1";
pub const MIB: u64 = 1024 * 1024;
pub const GAME_MAX_TRIANGLES: u64 = 200_000;
pub const GAME_MAX_TEXTURE_PX: u64 = 4096;
pub const GAME_LOD1_RATIO: f64 = 0.5;
pub const GAME_COLLISION_RATIO: f64 = 0.2;
pub const GAME_MIN_PART_TRIANGLES: u64 = 16;
pub const GAME_PRESERVE_BOUNDARIES: bool = true;
pub const GAME_PRESERVE_SHARP: bool = false;
pub const GAME_PRESERVE_UV_SEAMS: bool = true;
pub const GAME_COLLISION_PRESERVE_UV_SEAMS: bool = false;
pub const GAME_WELD_DUPLICATE_VERTICES: bool = true;
pub const GAME_MAX_BOUNDS_ERROR_RATIO: f64 = 0.02;
pub const GAME_MAX_SURFACE_ERROR_RATIO: f64 = 0.05;
pub const GAME_MAX_COLLISION_HIT_MISMATCH_RATIO: f64 = 0.05;
pub const GAME_COLLISION_GRID_RESOLUTION: u64 = 20;
pub const GAME_COLLISION_PROMISE: &str = "static_simplified_triangle_mesh";
pub const PINNED_BAKU_COMMIT: &str = "9664773";
pub const PINNED_BLENDER_VERSION: &str = "5.3.0";
pub const PRINT_WALL_NOMINAL_MIN_MM: f64 = 1.0;
pub const PRINT_WALL_NUMERIC_TOLERANCE_MM: f64 = 0.0001;
pub const PRINT_WALL_EFFECTIVE_MIN_MM: f64 = 0.9999;

pub fn print_wall_effective_threshold_mm() -> f64 {
    PRINT_WALL_NOMINAL_MIN_MM - PRINT_WALL_NUMERIC_TOLERANCE_MM
}

pub fn game_preserve_uv_seams(role: &str) -> bool {
    if role == "collision" {
        GAME_COLLISION_PRESERVE_UV_SEAMS
    } else {
        GAME_PRESERVE_UV_SEAMS
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryProfile {
    Mobile,
    Web,
    Game,
    Print,
    Film,
    Product,
}

impl DeliveryProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mobile => "mobile",
            Self::Web => "web",
            Self::Game => "game",
            Self::Print => "print",
            Self::Film => "film",
            Self::Product => "product",
        }
    }

    pub fn has_glb(self) -> bool {
        !matches!(self, Self::Print | Self::Film)
    }

    pub fn has_stl(self) -> bool {
        matches!(self, Self::Print)
    }

    pub fn outputs(self) -> Vec<&'static str> {
        match self {
            Self::Mobile | Self::Web => vec!["glb"],
            Self::Product => vec!["glb", "render"],
            Self::Game => vec!["collision", "glb", "lod"],
            Self::Print => vec!["stl"],
            Self::Film => Vec::new(),
        }
    }

    pub fn config_json(self) -> Value {
        match self {
            Self::Mobile => realtime_config(50_000, 2048, Some(10 * MIB)),
            Self::Web => realtime_config(100_000, 2048, Some(20 * MIB)),
            Self::Game => json!({
                "max_triangles": GAME_MAX_TRIANGLES,
                "max_texture_px": GAME_MAX_TEXTURE_PX,
                "lod_required": true,
                "collision_required": true,
                "lod_levels": 1,
                "lod1_ratio": GAME_LOD1_RATIO,
                "collision_ratio": GAME_COLLISION_RATIO,
                "min_part_triangles": GAME_MIN_PART_TRIANGLES,
                "preserve_boundaries": GAME_PRESERVE_BOUNDARIES,
                "preserve_sharp": GAME_PRESERVE_SHARP,
                "preserve_uv_seams": GAME_PRESERVE_UV_SEAMS,
                "collision_preserve_uv_seams": GAME_COLLISION_PRESERVE_UV_SEAMS,
                "weld_duplicate_vertices": GAME_WELD_DUPLICATE_VERTICES,
                "max_bounds_error_ratio": GAME_MAX_BOUNDS_ERROR_RATIO,
                "max_surface_error_ratio": GAME_MAX_SURFACE_ERROR_RATIO,
                "max_collision_hit_mismatch_ratio": GAME_MAX_COLLISION_HIT_MISMATCH_RATIO,
                "collision_scope": GAME_COLLISION_PROMISE,
                "collision_ray_grid": GAME_COLLISION_GRID_RESOLUTION,
            }),
            Self::Print => json!({
                "min_wall_mm": PRINT_WALL_NOMINAL_MIN_MM,
                "wall_numeric_tolerance_mm": PRINT_WALL_NUMERIC_TOLERANCE_MM,
                "effective_min_wall_mm": PRINT_WALL_EFFECTIVE_MIN_MM,
                "min_samples_per_non_degenerate_triangle": 1u32,
                "min_coverage_ratio": 1.0,
                "coverage_definition": "valid_measured_non_degenerate_triangles / total_triangles",
                "coverage_note": "triangle-level sample coverage, not a full surface guarantee",
                "degenerate_triangles_allowed": 0u64,
                "threshold_comparison": "min_sampled_wall_mm + tolerance_mm >= nominal_min_wall_mm",
            }),
            Self::Film => json!({
                "editable_source": true,
                "frozen_dependencies": true,
                "fresh_runtime_reopen": true,
            }),
            Self::Product => json!({
                "material_required": true,
                "fixed_closeup_required": true,
                "closeup_camera": "fixed",
                "closeup_view": "isometric",
                "closeup_direction": [0.5773502691896258, -0.5773502691896258, 0.5773502691896258],
                "closeup_direction_source": [1.0, -1.0, 1.0],
                "closeup_resolution": [1024u32, 1024u32],
                "closeup_samples": 16u32,
                "closeup_seed": 20261219u64,
                "closeup_engine": "CYCLES",
                "closeup_device": "CPU",
                "closeup_outputs": ["primary", "target_mask", "target_only_mask", "no_target_reference", "material_a", "material_b", "material_control"],
                "closeup_evidence": "renders/product-closeup.json",
            }),
        }
    }

    fn profile_rules(self) -> &'static [&'static str] {
        match self {
            Self::Mobile => &[
                "mobile.max_triangles",
                "mobile.texture_max_px",
                "mobile.glb_bytes",
            ],
            Self::Web => &["web.max_triangles", "web.texture_max_px", "web.glb_bytes"],
            Self::Game => &[
                "game.max_triangles",
                "game.texture_max_px",
                "game.lod_chain",
                "game.collision_mesh",
            ],
            Self::Print => &["print.wall_thickness_min", "print.wall_thickness_coverage"],
            Self::Film => &[
                "film.editable_source",
                "film.dependencies",
                "film.fresh_runtime_reopen",
            ],
            Self::Product => &["product.material", "product.fixed_closeup"],
        }
    }
}

fn realtime_config(max_triangles: u64, max_texture_px: u32, max_glb_bytes: Option<u64>) -> Value {
    match max_glb_bytes {
        Some(bytes) => json!({
            "max_triangles": max_triangles,
            "max_texture_px": max_texture_px,
            "max_glb_bytes": bytes,
        }),
        None => json!({
            "max_triangles": max_triangles,
            "max_texture_px": max_texture_px,
        }),
    }
}

pub fn output_formats(profile: Option<DeliveryProfile>) -> (bool, bool) {
    match profile {
        None => (true, true),
        Some(profile) => (profile.has_glb(), profile.has_stl()),
    }
}

pub fn required_rules(profile: Option<DeliveryProfile>) -> Vec<String> {
    let Some(profile) = profile else {
        return REQUIRED_RULES.iter().map(|rule| rule.to_string()).collect();
    };
    let (has_glb, has_stl) = output_formats(Some(profile));
    let mut rules = Vec::new();
    for rule in REQUIRED_RULES {
        if *rule == "delivery.binding" {
            continue;
        }
        let included = match *rule {
            "web.raw_bounds_m"
            | "web.raw_triangles"
            | "web.readback_bounds_m"
            | "web.readback_triangles"
            | "web.ids"
            | "web.hierarchy"
            | "web.materials"
            | "web.textures"
            | "web.no_external_uris" => has_glb,
            "print.raw_bounds_mm_zup"
            | "print.raw_triangles"
            | "print.single_shell"
            | "print.closed_manifold"
            | "print.readback_bounds_m"
            | "print.readback_triangles"
            | "print.format_losses" => has_stl,
            "preservation.reported" => has_glb || has_stl,
            _ => true,
        };
        if included {
            rules.push((*rule).to_string());
        }
    }
    rules.extend(
        profile
            .profile_rules()
            .iter()
            .map(|rule| (*rule).to_string()),
    );
    rules.push("delivery.binding".to_string());
    rules
}

pub fn profile_json(profile: Option<DeliveryProfile>) -> Value {
    match profile {
        None => json!({
            "schema": PROFILE_SCHEMA,
            "name": "default",
            "configured": false,
            "outputs": ["glb", "stl"],
            "config": {"dual_output": true, "existing_rules": REQUIRED_RULES.len()},
            "required_rules": required_rules(None),
        }),
        Some(profile) => json!({
            "schema": PROFILE_SCHEMA,
            "name": profile.as_str(),
            "configured": true,
            "outputs": profile.outputs(),
            "config": profile.config_json(),
            "required_rules": required_rules(Some(profile)),
        }),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PrintValidationRequest {
    pub stl_path: String,
    pub stl_sha256: String,
    pub stl_bytes: u64,
    pub total_triangles: u64,
    pub degenerate_triangles: u64,
    pub min_wall_mm: f64,
    pub min_samples_per_non_degenerate_triangle: u32,
    pub min_coverage_ratio: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn six_profiles_have_exact_outputs_and_configs() {
        assert_eq!(
            DeliveryProfile::Mobile.config_json()["max_triangles"],
            50_000
        );
        assert_eq!(
            DeliveryProfile::Mobile.config_json()["max_texture_px"],
            2048
        );
        assert_eq!(
            DeliveryProfile::Mobile.config_json()["max_glb_bytes"],
            10 * MIB
        );
        assert_eq!(DeliveryProfile::Web.config_json()["max_triangles"], 100_000);
        assert_eq!(DeliveryProfile::Web.config_json()["max_texture_px"], 2048);
        assert_eq!(
            DeliveryProfile::Web.config_json()["max_glb_bytes"],
            20 * MIB
        );
        assert_eq!(
            DeliveryProfile::Game.config_json()["max_triangles"],
            200_000
        );
        assert_eq!(DeliveryProfile::Game.config_json()["max_texture_px"], 4096);
        assert_eq!(DeliveryProfile::Game.config_json()["lod_required"], true);
        assert_eq!(
            DeliveryProfile::Game.config_json()["collision_required"],
            true
        );
        assert_eq!(DeliveryProfile::Print.config_json()["min_wall_mm"], 1.0);
        assert_eq!(
            DeliveryProfile::Print.config_json()["min_coverage_ratio"],
            1.0
        );
        assert_eq!(
            DeliveryProfile::Print.config_json()["min_samples_per_non_degenerate_triangle"],
            1
        );
        assert_eq!(
            DeliveryProfile::Print.config_json()["wall_numeric_tolerance_mm"],
            PRINT_WALL_NUMERIC_TOLERANCE_MM
        );
        assert_eq!(
            DeliveryProfile::Print.config_json()["effective_min_wall_mm"],
            PRINT_WALL_EFFECTIVE_MIN_MM
        );
        assert!((print_wall_effective_threshold_mm() - PRINT_WALL_EFFECTIVE_MIN_MM).abs() < 1e-15);
        assert_eq!(
            DeliveryProfile::Product.config_json()["material_required"],
            true
        );
        assert_eq!(
            DeliveryProfile::Product.config_json()["fixed_closeup_required"],
            true
        );
        assert_eq!(
            DeliveryProfile::Product.config_json()["closeup_view"],
            "isometric"
        );
        assert_eq!(
            DeliveryProfile::Product.config_json()["closeup_direction_source"],
            json!([1.0, -1.0, 1.0])
        );
        let direction = DeliveryProfile::Product.config_json()["closeup_direction"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_f64().unwrap())
            .collect::<Vec<_>>();
        let length = (direction.iter().map(|value| value * value).sum::<f64>()).sqrt();
        assert!((length - 1.0).abs() < 1e-12);
        assert!(DeliveryProfile::Film.outputs().is_empty());
        assert_eq!(DeliveryProfile::Product.outputs(), vec!["glb", "render"]);
    }

    #[test]
    fn explicit_profiles_include_only_relevant_rules() {
        let web = required_rules(Some(DeliveryProfile::Web));
        assert!(!web.iter().any(|rule| rule.starts_with("print.")));
        assert!(web.iter().any(|rule| rule == "web.max_triangles"));

        let print = required_rules(Some(DeliveryProfile::Print));
        assert!(!print.iter().any(|rule| rule.starts_with("web.")));
        assert!(print.iter().any(|rule| rule == "print.single_shell"));
        assert!(print.iter().any(|rule| rule == "print.wall_thickness_min"));

        let film = required_rules(Some(DeliveryProfile::Film));
        assert!(!film.iter().any(|rule| rule.starts_with("web.")));
        assert!(!film.iter().any(|rule| rule.starts_with("print.")));
        assert!(!film.iter().any(|rule| rule == "preservation.reported"));
        assert!(film.iter().any(|rule| rule == "film.fresh_runtime_reopen"));

        assert_eq!(required_rules(None).len(), 20);
        assert!(!required_rules(None)
            .iter()
            .any(|rule| rule.starts_with("mobile.")));
    }
}
