//! Phase 2 code generation: recorded Baku Kit operations to standalone Psychoscript.
//!
//! The caller supplies the chronological `RevisionRecord` slice for a selected
//! committed tip plus the history resolver's `empty_start` verdict. This module
//! never re-parses history, never infers start evidence from `gaps` or
//! `recorded`, and never guesses parts from inspection evidence.

use crate::history::RevisionRecord;
use crate::runtime::protocol::{BkError, EXPECTED_BA_VERSION};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::Path;

pub const REPORT_SCHEMA: &str = "bk.codegen.report/1";
pub const SCRIPT_SCHEMA: &str = "bk.codegen.script/1";

const CHAIR_JS: &str = include_str!("../scripts/chair.js");
const EDIT_JS: &str = include_str!("../scripts/edit.js");
const MATERIAL_JS: &str = include_str!("../scripts/material.js");
const MOTION_JS: &str = include_str!("../scripts/motion.js");
const RIG_JS: &str = include_str!("../scripts/rig.js");
const KEYFRAME_JS: &str = include_str!("../scripts/keyframe.js");
const RIG_ID_BASE: &str = "baku-kit/rig/v1";
const BACKREST_JS: &str = include_str!("../scripts/backrest.js");
const GEOMETRY_JS: &str = include_str!("../scripts/geometry.js");

const CHAIR_ID_BASE: &str = "baku-kit/chair/v1";
const GEOMETRY_ID_BASE: &str = "baku-kit/geometry/v1";

#[derive(Debug, Clone)]
pub struct CodegenOutcome {
    pub script: Option<String>,
    pub report: CodegenReport,
}

#[derive(Debug, Clone, Serialize)]
pub struct CodegenReport {
    pub schema: &'static str,
    pub status: String,
    pub complete: bool,
    pub empty_start: bool,
    pub start: StartReport,
    pub branch: Option<String>,
    pub tip_branch: Option<String>,
    pub tip: Option<String>,
    pub emitted: Vec<EmittedRevision>,
    pub omitted: Vec<OmittedRevision>,
    pub parameters: Vec<ParameterSpec>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StartReport {
    pub proven_empty: bool,
    pub revision: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct EmittedRevision {
    pub revision: String,
    pub sequence: u64,
    pub kind: String,
    pub action: Option<String>,
    pub function: String,
    pub reads: Vec<String>,
    pub writes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OmittedRevision {
    pub revision: String,
    pub sequence: u64,
    pub kind: String,
    pub action: Option<String>,
    pub reason_code: String,
    pub reason: String,
    pub blocked_by: Vec<String>,
    pub parts: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ParameterSpec {
    pub name: String,
    pub kind: String,
    pub unit: Option<String>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub choices: Vec<String>,
    pub default: Value,
    pub part: String,
    pub revision: String,
    pub operation: String,
}

/// Generate a standalone script from chronological history records with the
/// selected branch from `ResolvedHistory.branch`.
///
/// `empty_start` must come from the history resolver's start evidence. When it
/// is false the report can never claim complete reproduction. The report keeps
/// `branch` (selected branch) separate from `tip_branch` (the branch recorded
/// on the tip revision, which can differ after switch/undo).
pub fn generate_with_context(
    records: &[RevisionRecord],
    empty_start: bool,
    selected_branch: Option<&str>,
) -> CodegenOutcome {
    let mut planner = Planner::new(empty_start);
    planner.plan(records);
    let tip = records.last().map(|record| record.revision.clone());
    let tip_branch = records.last().map(|record| record.branch.clone());
    let branch = selected_branch
        .map(str::to_string)
        .or_else(|| tip_branch.clone());
    let session = records.first().map(|record| record.session.clone());

    let emitted: Vec<EmittedRevision> = planner
        .steps
        .iter()
        .map(|step| EmittedRevision {
            revision: step.revision.clone(),
            sequence: step.sequence,
            kind: step.kind.clone(),
            action: step.action.clone(),
            function: step.function.clone(),
            reads: step.reads.clone(),
            writes: step.writes.clone(),
        })
        .collect();
    let script = if planner.steps.is_empty() {
        None
    } else {
        Some(render_script(
            &planner,
            session.as_deref(),
            tip.as_deref(),
            branch.as_deref(),
            tip_branch.as_deref(),
            empty_start,
        ))
    };
    let complete =
        empty_start && !records.is_empty() && script.is_some() && planner.omitted.is_empty();
    let status = if script.is_none() {
        "nothing"
    } else if complete {
        "complete"
    } else {
        "partial"
    };

    let mut warnings = planner.warnings;
    if !empty_start {
        warnings.push(
            "History start is not a proven empty scene; emitted code is partial and cannot claim complete reproduction."
                .to_string(),
        );
    }
    if script.is_none() {
        if records.is_empty() {
            warnings.push("No committed revisions to generate a script from.".to_string());
        } else if planner.omitted.is_empty() {
            warnings.push(
                "No supported modeling operations to generate; no placeholder script was written."
                    .to_string(),
            );
        }
    }
    let start_reason = if empty_start {
        if records.is_empty() {
            "History has no committed revisions; empty_start=true is recorded in the report."
                .to_string()
        } else {
            "History start is proven empty by resolver evidence.".to_string()
        }
    } else {
        "History start is not proven empty; codegen does not infer start evidence from gaps or recorded flags.".to_string()
    };
    let report = CodegenReport {
        schema: REPORT_SCHEMA,
        status: status.to_string(),
        complete,
        empty_start,
        start: StartReport {
            proven_empty: empty_start,
            revision: planner.start_revision.clone(),
            reason: start_reason,
        },
        branch,
        tip_branch,
        tip,
        emitted,
        omitted: planner.omitted,
        parameters: planner.parameters,
        warnings,
    };
    CodegenOutcome { script, report }
}

/// Write generated script text, refusing to overwrite an existing file unless
/// `force` is set. A failed write leaves no partial destination file.
pub fn write_script(path: &Path, script: &str, force: bool) -> Result<(), BkError> {
    if path.as_os_str().is_empty() {
        return Err(BkError::usage("INVALID_PATH", "Output path is empty"));
    }
    if path.is_dir() {
        return Err(BkError::usage(
            "INVALID_PATH",
            format!("Output path '{}' is a directory", path.display()),
        ));
    }
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).map_err(|err| {
            BkError::new(
                "IO_ERROR",
                format!(
                    "Could not create output directory {}: {err}",
                    parent.display()
                ),
                1,
            )
        })?;
    }
    if !force {
        let mut file = match OpenOptions::new().write(true).create_new(true).open(path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                return Err(BkError::usage(
                    "OUTPUT_EXISTS",
                    format!("Refusing to overwrite existing file {}", path.display()),
                )
                .fix_hint(
                    "Choose a new output path or pass --force to replace the file deliberately.",
                ))
            }
            Err(err) => {
                return Err(BkError::new(
                    "IO_ERROR",
                    format!("Could not create {}: {err}", path.display()),
                    1,
                ))
            }
        };
        if let Err(err) = file
            .write_all(script.as_bytes())
            .and_then(|_| file.sync_all())
        {
            drop(file);
            let _ = fs::remove_file(path);
            return Err(BkError::new(
                "IO_ERROR",
                format!("Could not write {}: {err}", path.display()),
                1,
            ));
        }
        return Ok(());
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let temp = parent.join(format!(".bk-codegen-{}-{stamp}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(|err| {
            BkError::new(
                "IO_ERROR",
                format!(
                    "Could not create temporary script {}: {err}",
                    temp.display()
                ),
                1,
            )
        })?;
    if let Err(err) = file
        .write_all(script.as_bytes())
        .and_then(|_| file.sync_all())
    {
        drop(file);
        let _ = fs::remove_file(&temp);
        return Err(BkError::new(
            "IO_ERROR",
            format!("Could not write temporary script {}: {err}", temp.display()),
            1,
        ));
    }
    drop(file);
    if let Err(err) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(BkError::new(
            "IO_ERROR",
            format!("Could not replace {}: {err}", path.display()),
            1,
        ));
    }
    Ok(())
}

/// Parse `--set name=value` overrides into a JSON object for one script run.
/// Plain numbers and m/cm/mm/deg suffixed numbers become numbers; JSON arrays,
/// objects and booleans are accepted; other text is a string.
pub fn parse_overrides(specs: &[String]) -> Result<Map<String, Value>, BkError> {
    let mut out = Map::new();
    for spec in specs {
        let (raw_key, raw_value) = spec.split_once('=').ok_or_else(|| {
            override_error(
                format!("Invalid --set expression '{spec}'"),
                "Use --set name=value, for example --set seat_width=50cm.",
            )
        })?;
        let key = raw_key.trim();
        if key.is_empty() {
            return Err(override_error(
                "Parameter name in --set cannot be empty",
                "Use --set name=value.",
            ));
        }
        if out.contains_key(key) {
            return Err(override_error(
                format!("Parameter '{key}' was set more than once"),
                "Pass each --set parameter once.",
            ));
        }
        let (value, _) = parse_override_value(raw_value).map_err(|message| {
            override_error(
                format!("Invalid --set value for '{key}': {message}"),
                "Use a number (optionally m/cm/mm/deg), true/false, JSON array/object, or plain text.",
            )
        })?;
        out.insert(key.to_string(), value);
    }
    Ok(out)
}

/// Parse `--set name=value` overrides for a script file before execution.
///
/// Standalone handwritten scripts have no unit contract header and receive the
/// same numeric JSON object as [`parse_overrides`]. Generated scripts carry a
/// `bk-codegen-unit-contract` header: length overrides accept only `m`/`cm`/`mm`,
/// angle overrides accept only `deg`, and counts/other parameters reject any
/// unit suffix. Bare numbers remain valid for scalar parameters. A damaged
/// contract header is an error rather than a silent fallback to handwritten
/// behavior.
pub fn parse_run_overrides(
    script_path: &Path,
    specs: &[String],
) -> Result<Map<String, Value>, BkError> {
    let values = parse_overrides(specs)?;
    let units = parse_override_units(specs);
    let source = fs::read_to_string(script_path).map_err(|err| {
        BkError::new(
            "IO_ERROR",
            format!("Could not read script {}: {err}", script_path.display()),
            1,
        )
    })?;
    let Some(contract) = parse_unit_contract(&source)? else {
        return Ok(values);
    };
    for (key, unit) in &units {
        let Some(dimension) = contract.get(key) else {
            continue;
        };
        let valid = match dimension.as_str() {
            "length" => matches!(unit.as_str(), "m" | "cm" | "mm"),
            "angle" => unit == "deg",
            "unitless" => false,
            _ => {
                return Err(corrupt_unit_contract(format!(
                    "unknown unit dimension '{dimension}' for parameter '{key}'"
                )))
            }
        };
        if !valid {
            let expected = match dimension.as_str() {
                "length" => "a length unit (m, cm, mm)",
                "angle" => "an angle unit (deg)",
                _ => "a unitless number",
            };
            return Err(override_error(
                format!("Override '{key}' expects {expected}, got unit '{unit}'"),
                "Use a matching unit suffix or a bare number.",
            ));
        }
    }
    Ok(values)
}

fn parse_override_units(specs: &[String]) -> BTreeMap<String, String> {
    let mut units = BTreeMap::new();
    for spec in specs {
        let Some((raw_key, raw_value)) = spec.split_once('=') else {
            continue;
        };
        let text = raw_value.trim();
        if text.is_empty()
            || matches!(text, "true" | "false" | "null")
            || text.starts_with('"')
            || text.starts_with('[')
            || text.starts_with('{')
        {
            continue;
        }
        if let Ok(Some((_, Some(unit)))) = parse_number_with_unit(text) {
            units.insert(raw_key.trim().to_string(), unit);
        }
    }
    units
}

const UNIT_CONTRACT_TOKEN: &str = "bk-codegen-unit-contract";
const UNIT_CONTRACT_PREFIX: &str = "// bk-codegen-unit-contract:";

fn parse_unit_contract(source: &str) -> Result<Option<BTreeMap<String, String>>, BkError> {
    let mut contract = None;
    for line in source.lines() {
        let trimmed = line.trim_start();
        let Some(comment) = trimmed.strip_prefix("//") else {
            continue;
        };
        let comment = comment.trim_start();
        if !comment.starts_with(UNIT_CONTRACT_TOKEN) {
            continue;
        }
        if contract.is_some() {
            return Err(corrupt_unit_contract(
                "duplicate unit contract headers".to_string(),
            ));
        }
        let raw = trimmed.strip_prefix(UNIT_CONTRACT_PREFIX).ok_or_else(|| {
            corrupt_unit_contract(format!("malformed unit contract header: {trimmed}"))
        })?;
        let parsed: BTreeMap<String, String> = serde_json::from_str(raw.trim())
            .map_err(|err| corrupt_unit_contract(format!("invalid unit contract JSON: {err}")))?;
        for (key, dimension) in &parsed {
            if key.is_empty() || !matches!(dimension.as_str(), "length" | "angle" | "unitless") {
                return Err(corrupt_unit_contract(format!(
                    "invalid unit contract entry '{key}: {dimension}'"
                )));
            }
        }
        contract = Some(parsed);
    }
    Ok(contract)
}

fn corrupt_unit_contract(detail: String) -> BkError {
    BkError::usage(
        "INVALID_SCRIPT",
        format!("Generated script unit contract is damaged: {detail}"),
    )
    .fix_hint(
        "Regenerate the script with `bk codegen`; a damaged contract header is not treated as handwritten.",
    )
}

fn override_error(message: impl Into<String>, hint: impl Into<String>) -> BkError {
    BkError::usage("INVALID_OVERRIDE", message).fix_hint(hint)
}

fn parse_override_value(raw: &str) -> Result<(Value, Option<String>), String> {
    let text = raw.trim();
    if text.is_empty() {
        return Ok((Value::String(String::new()), None));
    }
    if matches!(text, "true" | "false" | "null")
        || text.starts_with('"')
        || text.starts_with('[')
        || text.starts_with('{')
    {
        return serde_json::from_str::<Value>(text)
            .map(|value| (value, None))
            .map_err(|err| err.to_string());
    }
    if let Some(parsed) = parse_number_with_unit(text)? {
        return Ok(parsed);
    }
    Ok((Value::String(text.to_string()), None))
}

fn parse_number_with_unit(text: &str) -> Result<Option<(Value, Option<String>)>, String> {
    let bytes = text.as_bytes();
    let mut index = 0;
    if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
        index += 1;
    }
    let digits_start = index;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    let mut has_digit = index > digits_start;
    if index < bytes.len() && bytes[index] == b'.' {
        index += 1;
        let frac_start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        has_digit = has_digit || index > frac_start;
    }
    if !has_digit {
        return Ok(None);
    }
    if index < bytes.len() && (bytes[index] == b'e' || bytes[index] == b'E') {
        let mut exp = index + 1;
        if exp < bytes.len() && (bytes[exp] == b'+' || bytes[exp] == b'-') {
            exp += 1;
        }
        let exp_start = exp;
        while exp < bytes.len() && bytes[exp].is_ascii_digit() {
            exp += 1;
        }
        if exp > exp_start {
            index = exp;
        }
    }
    let number_text = &text[..index];
    let suffix = text[index..].trim();
    let normalized = suffix.to_ascii_lowercase();
    let (factor, unit) = match normalized.as_str() {
        "" => (1.0, None),
        "m" => (1.0, Some("m")),
        "cm" => (0.01, Some("cm")),
        "mm" => (0.001, Some("mm")),
        "deg" => (1.0, Some("deg")),
        _ => {
            return Err(format!(
                "unsupported unit suffix '{suffix}' (use m, cm, mm or deg)"
            ))
        }
    };
    let plain = unit.is_none();
    let parsed: f64 = number_text
        .parse()
        .map_err(|_| format!("'{number_text}' is not a finite number"))?;
    if !parsed.is_finite() {
        return Err(format!("'{number_text}' is not finite"));
    }
    let value = parsed * factor;
    if !value.is_finite() {
        return Err("number overflow".to_string());
    }
    let unit = unit.map(str::to_string);
    let value = if value == 0.0 { 0.0 } else { value };
    if plain
        && !number_text.contains('.')
        && !number_text.contains('e')
        && !number_text.contains('E')
    {
        if let Ok(int) = number_text.parse::<i64>() {
            return Ok(Some((Value::Number(int.into()), unit)));
        }
    }
    if value.fract() == 0.0 && value.abs() <= i64::MAX as f64 {
        return Ok(Some((
            json!(if value == 0.0 { 0 } else { value as i64 }),
            unit,
        )));
    }
    serde_json::Number::from_f64(value)
        .map(Value::Number)
        .map(|value| Some((value, unit)))
        .ok_or_else(|| "number is not representable".to_string())
}

// ---------------------------------------------------------------------------
// Planning, operation validation and dependency tracking
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum OpError {
    UnsupportedVersion(String),
    UnsupportedOperation(String),
    UnsupportedAction(String),
    UnsupportedSelector(String),
    InvalidParams(String),
}

impl OpError {
    fn reason_code(&self) -> &'static str {
        match self {
            Self::UnsupportedVersion(_) => "unsupported_version",
            Self::UnsupportedOperation(_) => "unsupported_operation",
            Self::UnsupportedAction(_) => "unsupported_action",
            Self::UnsupportedSelector(_) => "unsupported_selector",
            Self::InvalidParams(_) => "invalid_params",
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::UnsupportedVersion(version) => {
                format!("Unsupported operation version {version}; codegen supports version 1")
            }
            Self::UnsupportedOperation(op) => {
                format!("Unsupported geometry operation '{op}'; supported: revolve, rounded_box, extrude, sweep, loft, curve_mesh")
            }
            Self::UnsupportedAction(action) => format!(
                "Unsupported edit action '{action}'; supported: transform, bevel, extrude, mirror, boolean"
            ),
            Self::UnsupportedSelector(by) => format!("Codegen does not support selector '{by}'"),
            Self::InvalidParams(message) => format!("Invalid operation parameters: {message}"),
        }
    }
}

#[derive(Debug, Clone)]
struct ChairParams {
    seat_width: f64,
    seat_height: f64,
    backrest_angle: f64,
    leg_style: String,
    material: String,
}

#[derive(Debug, Clone)]
struct GeometryOp {
    op: String,
    part: String,
    fields: Vec<GeoFieldSpec>,
}

#[derive(Debug, Clone)]
struct GeoFieldSpec {
    key: &'static str,
    kind: &'static str,
    unit: Option<&'static str>,
    min: Option<f64>,
    max: Option<f64>,
    choices: Vec<String>,
    default: Value,
}

#[derive(Debug, Clone)]
struct BackrestOp {
    angle: f64,
}

#[derive(Debug, Clone)]
struct ParsedEdit {
    action: String,
    target: String,
    operand: Option<String>,
    params: Value,
}

#[derive(Debug, Clone)]
struct ParsedLabel {
    labels: BTreeMap<String, String>,
}

fn is_object(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

fn finite_number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .filter(|number| number.is_finite())
        .map(clean_number)
}

fn clean_number(number: f64) -> f64 {
    if number == 0.0 {
        0.0
    } else {
        number
    }
}

fn integer_number(value: &Value) -> Option<i64> {
    let number = finite_number(value)?;
    if number.fract() != 0.0 || number.abs() > 9_007_199_254_740_992.0 {
        return None;
    }
    Some(number as i64)
}

fn vec3_f64(value: &Value) -> Option<[f64; 3]> {
    let array = value.as_array()?;
    if array.len() != 3 {
        return None;
    }
    Some([
        finite_number(&array[0])?,
        finite_number(&array[1])?,
        finite_number(&array[2])?,
    ])
}

fn vec3_value(value: &Value) -> Option<Value> {
    let point = vec3_f64(value)?;
    let array = value.as_array()?;
    let mut out = Vec::with_capacity(3);
    for index in 0..3 {
        if array[index].as_i64().is_some() {
            out.push(json!(point[index] as i64));
        } else {
            out.push(json!(point[index]));
        }
    }
    Some(Value::Array(out))
}

fn check_keys(object: &Map<String, Value>, allowed: &[&str], context: &str) -> Result<(), OpError> {
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(OpError::InvalidParams(format!(
                "unknown {context} parameter '{key}'; accepted: {}",
                allowed.join(", ")
            )));
        }
    }
    Ok(())
}

fn valid_part_key(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    let first_ok = bytes[0].is_ascii_alphanumeric();
    first_ok
        && bytes[1..]
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn js_string_length(value: &str) -> usize {
    value.encode_utf16().count()
}

fn require_number(
    source: &Map<String, Value>,
    key: &str,
    default: f64,
    min: f64,
    max: f64,
    unit: &str,
) -> Result<f64, OpError> {
    match source.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => {
            let number = finite_number(value).ok_or_else(|| {
                OpError::InvalidParams(format!(
                    "{key} must be a finite number in {unit} (got {value})"
                ))
            })?;
            if number < min || number > max {
                return Err(OpError::InvalidParams(format!(
                    "{key} must be between {min} and {max} {unit} (got {number})"
                )));
            }
            Ok(number)
        }
    }
}

fn parse_chair(params: &Value) -> Result<ChairParams, OpError> {
    let object = is_object(params)
        .ok_or_else(|| OpError::InvalidParams("chair params must be an object".into()))?;
    check_keys(
        object,
        &[
            "seat_width",
            "seat_height",
            "backrest_angle",
            "leg_style",
            "material",
        ],
        "chair",
    )?;
    let seat_width = require_number(object, "seat_width", 0.46, 0.34, 0.62, "metres")?;
    let seat_height = require_number(object, "seat_height", 0.46, 0.36, 0.56, "metres")?;
    let backrest_angle = require_number(object, "backrest_angle", 12.0, 0.0, 30.0, "degrees")?;
    let leg_style = match object.get("leg_style") {
        None | Some(Value::Null) => "splayed".to_string(),
        Some(Value::String(value)) if ["splayed", "straight", "sled"].contains(&value.as_str()) => {
            value.clone()
        }
        Some(other) => {
            return Err(OpError::InvalidParams(format!(
                "leg_style must be splayed, straight or sled (got {other})"
            )))
        }
    };
    let material = match object.get("material") {
        None | Some(Value::Null) => "wood".to_string(),
        Some(Value::String(value)) if ["wood", "metal", "solid"].contains(&value.as_str()) => {
            value.clone()
        }
        Some(other) => {
            return Err(OpError::InvalidParams(format!(
                "material must be wood, metal or solid (got {other})"
            )))
        }
    };
    Ok(ChairParams {
        seat_width,
        seat_height,
        backrest_angle,
        leg_style,
        material,
    })
}

fn parse_backrest(params: &Value) -> Result<BackrestOp, OpError> {
    let object = is_object(params)
        .ok_or_else(|| OpError::InvalidParams("backrest params must be an object".into()))?;
    check_keys(object, &["backrest_angle"], "backrest")?;
    let value = object
        .get("backrest_angle")
        .ok_or_else(|| OpError::InvalidParams("backrest_angle is required".into()))?;
    let angle = finite_number(value)
        .ok_or_else(|| OpError::InvalidParams("backrest_angle must be a finite number".into()))?;
    if !(0.0..=30.0).contains(&angle) {
        return Err(OpError::InvalidParams(format!(
            "backrest_angle must be between 0 and 30 degrees (got {angle})"
        )));
    }
    Ok(BackrestOp { angle })
}

fn parse_geometry(params: &Value) -> Result<GeometryOp, OpError> {
    let object = is_object(params)
        .ok_or_else(|| OpError::InvalidParams("geometry params must be an object".into()))?;
    let op = object
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(|| OpError::InvalidParams("op is required and must be a string".into()))?;
    const OPERATIONS: [&str; 6] = [
        "revolve",
        "rounded_box",
        "extrude",
        "sweep",
        "loft",
        "curve_mesh",
    ];
    if !OPERATIONS.contains(&op) {
        return Err(OpError::UnsupportedOperation(op.to_string()));
    }
    let op_keys: &[&str] = match op {
        "revolve" => &["profile", "closed", "segments"],
        "rounded_box" => &["size", "radius", "segments"],
        "extrude" => &["profile", "height"],
        "sweep" => &["profile", "path", "closed"],
        "loft" => &["sections"],
        _ => &["curves", "radius", "sides", "closed"],
    };
    let mut allowed = vec!["op", "part", "label", "location"];
    allowed.extend_from_slice(op_keys);
    check_keys(object, &allowed, "geometry")?;

    let part = object
        .get("part")
        .and_then(Value::as_str)
        .ok_or_else(|| OpError::InvalidParams("part is required and must be a string".into()))?;
    if !valid_part_key(part) {
        return Err(OpError::InvalidParams(format!(
            "part must match [A-Za-z0-9][A-Za-z0-9._-]{{0,63}} (got {part:?})"
        )));
    }
    let label = match object.get("label") {
        None | Some(Value::Null) => part.to_string(),
        Some(Value::String(value)) => {
            let length = js_string_length(value);
            if !(1..=120).contains(&length) {
                return Err(OpError::InvalidParams(format!(
                    "label must be 1 to 120 characters (got {length})"
                )));
            }
            value.clone()
        }
        Some(other) => {
            return Err(OpError::InvalidParams(format!(
                "label must be a string (got {other})"
            )))
        }
    };
    let location = match object.get("location") {
        None | Some(Value::Null) => json!([0, 0, 0]),
        Some(value) => vec3_value(value).ok_or_else(|| {
            OpError::InvalidParams("location must be a finite [x,y,z] vector".into())
        })?,
    };

    let mut fields = vec![GeoFieldSpec {
        key: "label",
        kind: "string",
        unit: None,
        min: None,
        max: None,
        choices: Vec::new(),
        default: Value::String(label),
    }];

    let opt_bool = |key: &str, fallback: bool| -> Result<bool, OpError> {
        match object.get(key) {
            None | Some(Value::Null) => Ok(fallback),
            Some(Value::Bool(value)) => Ok(*value),
            Some(other) => Err(OpError::InvalidParams(format!(
                "{key} must be a boolean (got {other})"
            ))),
        }
    };
    let opt_int = |key: &str, fallback: i64, min: i64, max: i64| -> Result<i64, OpError> {
        match object.get(key) {
            None | Some(Value::Null) => Ok(fallback),
            Some(value) => {
                let number = integer_number(value).ok_or_else(|| {
                    OpError::InvalidParams(format!("{key} must be an integer (got {value})"))
                })?;
                if number < min || number > max {
                    return Err(OpError::InvalidParams(format!(
                        "{key} must be between {min} and {max} (got {number})"
                    )));
                }
                Ok(number)
            }
        }
    };
    let required = |key: &str| -> Result<&Value, OpError> {
        object
            .get(key)
            .filter(|value| !value.is_null())
            .ok_or_else(|| OpError::InvalidParams(format!("{key} is required")))
    };

    match op {
        "revolve" => {
            let closed = opt_bool("closed", false)?;
            let profile = required("profile")?.clone();
            validate_revolve_profile(&profile, closed)?;
            let segments = opt_int("segments", 64, 3, 256)?;
            fields.push(GeoFieldSpec {
                key: "profile",
                kind: "profile",
                unit: Some("meters"),
                min: None,
                max: None,
                choices: Vec::new(),
                default: profile,
            });
            fields.push(GeoFieldSpec {
                key: "closed",
                kind: "boolean",
                unit: None,
                min: None,
                max: None,
                choices: Vec::new(),
                default: json!(closed),
            });
            fields.push(GeoFieldSpec {
                key: "segments",
                kind: "integer",
                unit: None,
                min: Some(3.0),
                max: Some(256.0),
                choices: Vec::new(),
                default: json!(segments),
            });
        }
        "rounded_box" => {
            let size = required("size")?.clone();
            let size_vec = vec3_f64(&size).ok_or_else(|| {
                OpError::InvalidParams("size must be a finite [x,y,z] vector".into())
            })?;
            if size_vec.iter().any(|value| *value <= 0.0) {
                return Err(OpError::InvalidParams(
                    "size components must all be greater than zero".into(),
                ));
            }
            let min_half = size_vec.iter().copied().fold(f64::INFINITY, f64::min) / 2.0;
            let radius = match object.get("radius") {
                None | Some(Value::Null) => 0.0,
                Some(value) => finite_number(value).ok_or_else(|| {
                    OpError::InvalidParams("radius must be a finite number".into())
                })?,
            };
            if !(0.0..=min_half).contains(&radius) {
                return Err(OpError::InvalidParams(format!(
                    "radius must be between 0 and {min_half} metres (got {radius})"
                )));
            }
            let segments = opt_int("segments", 8, 2, 32)?;
            fields.push(GeoFieldSpec {
                key: "size",
                kind: "vector",
                unit: Some("meters"),
                min: None,
                max: None,
                choices: Vec::new(),
                default: size,
            });
            fields.push(GeoFieldSpec {
                key: "radius",
                kind: "number",
                unit: Some("meters"),
                min: Some(0.0),
                max: Some(min_half),
                choices: Vec::new(),
                default: json!(radius),
            });
            fields.push(GeoFieldSpec {
                key: "segments",
                kind: "integer",
                unit: None,
                min: Some(2.0),
                max: Some(32.0),
                choices: Vec::new(),
                default: json!(segments),
            });
        }
        "extrude" => {
            let profile = required("profile")?.clone();
            validate_polygon2d(&profile, "profile")?;
            let height_value = required("height")?;
            let height = finite_number(height_value)
                .ok_or_else(|| OpError::InvalidParams("height must be a finite number".into()))?;
            if height <= 0.0 {
                return Err(OpError::InvalidParams("height must be positive".into()));
            }
            fields.push(GeoFieldSpec {
                key: "profile",
                kind: "profile",
                unit: Some("meters"),
                min: None,
                max: None,
                choices: Vec::new(),
                default: profile,
            });
            fields.push(GeoFieldSpec {
                key: "height",
                kind: "number",
                unit: Some("meters"),
                min: Some(0.0),
                max: None,
                choices: Vec::new(),
                default: json!(height),
            });
        }
        "sweep" => {
            let closed = opt_bool("closed", false)?;
            let profile = required("profile")?.clone();
            validate_polygon2d(&profile, "profile")?;
            let path = required("path")?.clone();
            validate_path3d(&path, closed, "path")?;
            fields.push(GeoFieldSpec {
                key: "profile",
                kind: "profile",
                unit: Some("meters"),
                min: None,
                max: None,
                choices: Vec::new(),
                default: profile,
            });
            fields.push(GeoFieldSpec {
                key: "path",
                kind: "path",
                unit: Some("meters"),
                min: None,
                max: None,
                choices: Vec::new(),
                default: path,
            });
            fields.push(GeoFieldSpec {
                key: "closed",
                kind: "boolean",
                unit: None,
                min: None,
                max: None,
                choices: Vec::new(),
                default: json!(closed),
            });
        }
        "loft" => {
            let sections = required("sections")?.clone();
            validate_sections(&sections)?;
            fields.push(GeoFieldSpec {
                key: "sections",
                kind: "sections",
                unit: Some("meters"),
                min: None,
                max: None,
                choices: Vec::new(),
                default: sections,
            });
        }
        _ => {
            let closed = opt_bool("closed", false)?;
            let curves = required("curves")?.clone();
            validate_curves(&curves, closed)?;
            let radius_value = required("radius")?;
            let radius = finite_number(radius_value)
                .ok_or_else(|| OpError::InvalidParams("radius must be a finite number".into()))?;
            if radius <= 0.0 {
                return Err(OpError::InvalidParams("radius must be positive".into()));
            }
            let sides = opt_int("sides", 12, 3, 64)?;
            fields.push(GeoFieldSpec {
                key: "curves",
                kind: "curves",
                unit: Some("meters"),
                min: None,
                max: None,
                choices: Vec::new(),
                default: curves,
            });
            fields.push(GeoFieldSpec {
                key: "radius",
                kind: "number",
                unit: Some("meters"),
                min: Some(0.0),
                max: None,
                choices: Vec::new(),
                default: json!(radius),
            });
            fields.push(GeoFieldSpec {
                key: "sides",
                kind: "integer",
                unit: None,
                min: Some(3.0),
                max: Some(64.0),
                choices: Vec::new(),
                default: json!(sides),
            });
            fields.push(GeoFieldSpec {
                key: "closed",
                kind: "boolean",
                unit: None,
                min: None,
                max: None,
                choices: Vec::new(),
                default: json!(closed),
            });
        }
    }
    fields.push(GeoFieldSpec {
        key: "location",
        kind: "vector",
        unit: Some("meters"),
        min: None,
        max: None,
        choices: Vec::new(),
        default: location,
    });
    Ok(GeometryOp {
        op: op.to_string(),
        part: part.to_string(),
        fields,
    })
}

fn validate_revolve_profile(value: &Value, closed: bool) -> Result<(), OpError> {
    let points = value
        .as_array()
        .ok_or_else(|| OpError::InvalidParams("profile must be an array of [r,z] pairs".into()))?;
    let min_points = if closed { 3 } else { 2 };
    if points.len() < min_points || points.len() > 512 {
        return Err(OpError::InvalidParams(format!(
            "profile must contain {min_points} to 512 points (got {})",
            points.len()
        )));
    }
    let mut radii = Vec::with_capacity(points.len());
    for (index, point) in points.iter().enumerate() {
        let pair = point.as_array().filter(|pair| pair.len() == 2);
        let pair = pair.ok_or_else(|| {
            OpError::InvalidParams(format!("profile point {index} must be a finite [r,z] pair"))
        })?;
        let r = finite_number(&pair[0]).ok_or_else(|| {
            OpError::InvalidParams(format!("profile point {index} radius must be finite"))
        })?;
        finite_number(&pair[1]).ok_or_else(|| {
            OpError::InvalidParams(format!("profile point {index} height must be finite"))
        })?;
        if r < 0.0 {
            return Err(OpError::InvalidParams(format!(
                "profile point {index} has negative radius {r}"
            )));
        }
        radii.push(r);
    }
    if closed {
        if radii.iter().any(|radius| *radius <= 1e-9) {
            return Err(OpError::InvalidParams(
                "closed profile points must stay off the axis (r > 0)".into(),
            ));
        }
    } else {
        if radii[0] > 1e-9 || radii[radii.len() - 1] > 1e-9 {
            return Err(OpError::InvalidParams(
                "open profile must start and end on the axis (r = 0)".into(),
            ));
        }
        if radii[1..radii.len() - 1]
            .iter()
            .any(|radius| *radius <= 1e-9)
        {
            return Err(OpError::InvalidParams(
                "open profile interior points must have r > 0".into(),
            ));
        }
    }
    Ok(())
}

fn validate_polygon2d(value: &Value, name: &str) -> Result<(), OpError> {
    let points = value.as_array().ok_or_else(|| {
        OpError::InvalidParams(format!("{name} must be an array of [x,y] points"))
    })?;
    if !(3..=512).contains(&points.len()) {
        return Err(OpError::InvalidParams(format!(
            "{name} must contain 3 to 512 points (got {})",
            points.len()
        )));
    }
    for (index, point) in points.iter().enumerate() {
        let pair = point.as_array().filter(|pair| pair.len() == 2);
        let pair = pair.ok_or_else(|| {
            OpError::InvalidParams(format!("{name} point {index} must be a finite [x,y] pair"))
        })?;
        finite_number(&pair[0])
            .and_then(|_| finite_number(&pair[1]))
            .ok_or_else(|| {
                OpError::InvalidParams(format!("{name} point {index} must be finite"))
            })?;
    }
    Ok(())
}

fn validate_path3d(value: &Value, closed: bool, name: &str) -> Result<(), OpError> {
    let points = value.as_array().ok_or_else(|| {
        OpError::InvalidParams(format!("{name} must be an array of [x,y,z] points"))
    })?;
    let min_points = if closed { 3 } else { 2 };
    if points.len() < min_points || points.len() > 512 {
        return Err(OpError::InvalidParams(format!(
            "{name} must contain {min_points} to 512 points (got {})",
            points.len()
        )));
    }
    for (index, point) in points.iter().enumerate() {
        if vec3_f64(point).is_none() {
            return Err(OpError::InvalidParams(format!(
                "{name} point {index} must be a finite [x,y,z] vector"
            )));
        }
    }
    Ok(())
}

fn validate_sections(value: &Value) -> Result<(), OpError> {
    let sections = value
        .as_array()
        .ok_or_else(|| OpError::InvalidParams("sections must be an array of 3D loops".into()))?;
    if !(2..=64).contains(&sections.len()) {
        return Err(OpError::InvalidParams(format!(
            "sections must contain 2 to 64 loops (got {})",
            sections.len()
        )));
    }
    let mut expected_len = None;
    for (index, section) in sections.iter().enumerate() {
        let points = section.as_array().ok_or_else(|| {
            OpError::InvalidParams(format!("sections[{index}] must be an array of points"))
        })?;
        if !(3..=512).contains(&points.len()) {
            return Err(OpError::InvalidParams(format!(
                "sections[{index}] must contain 3 to 512 points (got {})",
                points.len()
            )));
        }
        if let Some(len) = expected_len {
            if len != points.len() {
                return Err(OpError::InvalidParams(
                    "all loft sections must have the same point count".into(),
                ));
            }
        } else {
            expected_len = Some(points.len());
        }
        for (point_index, point) in points.iter().enumerate() {
            if vec3_f64(point).is_none() {
                return Err(OpError::InvalidParams(format!(
                    "sections[{index}][{point_index}] must be a finite [x,y,z] vector"
                )));
            }
        }
    }
    Ok(())
}

fn validate_curves(value: &Value, closed: bool) -> Result<(), OpError> {
    let curves = value
        .as_array()
        .ok_or_else(|| OpError::InvalidParams("curves must be an array of polylines".into()))?;
    if !(1..=64).contains(&curves.len()) {
        return Err(OpError::InvalidParams(format!(
            "curves must contain 1 to 64 polylines (got {})",
            curves.len()
        )));
    }
    for (index, curve) in curves.iter().enumerate() {
        validate_path3d(curve, closed, &format!("curves[{index}]"))?;
    }
    Ok(())
}

fn validate_selection(value: &Value) -> Result<Value, OpError> {
    let object = is_object(value)
        .ok_or_else(|| OpError::InvalidParams("selection must be an object".into()))?;
    let by = object
        .get("by")
        .and_then(Value::as_str)
        .ok_or_else(|| OpError::InvalidParams("selection.by must be a string".into()))?;
    let allowed: &[&str] = match by {
        "part" => &["by"],
        "region" => &["by", "min", "max", "space"],
        "normal" => &["by", "normal", "min_dot", "space"],
        "edge_angle" => &["by", "min_degrees"],
        "connectivity" => &["by", "seed", "space", "max_seed_distance"],
        _ => return Err(OpError::UnsupportedSelector(by.to_string())),
    };
    check_keys(object, allowed, "selection")?;
    let space = || -> Result<Value, OpError> {
        match object.get("space") {
            None => Ok(Value::String("world".into())),
            Some(Value::String(value)) if value == "world" || value == "local" => {
                Ok(Value::String(value.clone()))
            }
            Some(other) => Err(OpError::InvalidParams(format!(
                "selection.space must be 'world' or 'local' (got {other})"
            ))),
        }
    };
    let mut out = Map::new();
    out.insert("by".into(), Value::String(by.to_string()));
    match by {
        "part" => {}
        "region" => {
            let min_value = object
                .get("min")
                .ok_or_else(|| OpError::InvalidParams("region selection requires min".into()))?;
            let max_value = object
                .get("max")
                .ok_or_else(|| OpError::InvalidParams("region selection requires max".into()))?;
            let min = vec3_f64(min_value).ok_or_else(|| {
                OpError::InvalidParams("selection.min must be a finite [x,y,z] vector".into())
            })?;
            let max = vec3_f64(max_value).ok_or_else(|| {
                OpError::InvalidParams("selection.max must be a finite [x,y,z] vector".into())
            })?;
            for index in 0..3 {
                if min[index] > max[index] {
                    return Err(OpError::InvalidParams(format!(
                        "region min exceeds max on axis {index}"
                    )));
                }
            }
            out.insert("min".into(), vec3_value(min_value).unwrap());
            out.insert("max".into(), vec3_value(max_value).unwrap());
            out.insert("space".into(), space()?);
        }
        "normal" => {
            let normal_value = object
                .get("normal")
                .ok_or_else(|| OpError::InvalidParams("normal selection requires normal".into()))?;
            let normal = vec3_f64(normal_value).ok_or_else(|| {
                OpError::InvalidParams("selection.normal must be a finite [x,y,z] vector".into())
            })?;
            let length =
                (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
            if length < 1e-12 {
                return Err(OpError::InvalidParams(
                    "selection.normal must be nonzero".into(),
                ));
            }
            let min_dot = match object.get("min_dot") {
                None => 0.7,
                Some(value) => finite_number(value).ok_or_else(|| {
                    OpError::InvalidParams("selection.min_dot must be a number".into())
                })?,
            };
            if !(-1.0..=1.0).contains(&min_dot) {
                return Err(OpError::InvalidParams(
                    "selection.min_dot must be in [-1, 1]".into(),
                ));
            }
            out.insert("normal".into(), vec3_value(normal_value).unwrap());
            out.insert("min_dot".into(), json!(min_dot));
            out.insert("space".into(), space()?);
        }
        "edge_angle" => {
            let min_degrees = object
                .get("min_degrees")
                .and_then(finite_number)
                .ok_or_else(|| {
                    OpError::InvalidParams("selection.min_degrees must be a number".into())
                })?;
            if min_degrees <= 0.0 || min_degrees > 180.0 {
                return Err(OpError::InvalidParams(
                    "selection.min_degrees must be in (0, 180]".into(),
                ));
            }
            out.insert("min_degrees".into(), json!(min_degrees));
        }
        _ => {
            let seed_value = object.get("seed").ok_or_else(|| {
                OpError::InvalidParams("connectivity selection requires seed".into())
            })?;
            if vec3_f64(seed_value).is_none() {
                return Err(OpError::InvalidParams(
                    "selection.seed must be a finite [x,y,z] vector".into(),
                ));
            }
            out.insert("seed".into(), vec3_value(seed_value).unwrap());
            out.insert("space".into(), space()?);
            if let Some(distance) = object.get("max_seed_distance") {
                let distance = finite_number(distance).ok_or_else(|| {
                    OpError::InvalidParams("selection.max_seed_distance must be a number".into())
                })?;
                if distance <= 0.0 {
                    return Err(OpError::InvalidParams(
                        "selection.max_seed_distance must be positive".into(),
                    ));
                }
                out.insert("max_seed_distance".into(), json!(distance));
            }
        }
    }
    Ok(Value::Object(out))
}

type BoneParents = BTreeMap<String, Option<String>>;

fn rig_name(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= 63
        && !value.contains(['\0', '\r', '\n', '\u{2028}', '\u{2029}'])
        && value != "__proto__"
}

fn validate_joint(fields: &Value, creating: bool) -> Result<(), OpError> {
    let invalid = || OpError::InvalidParams("invalid rest bone fields".into());
    let obj = fields
        .as_object()
        .filter(|o| !o.is_empty())
        .ok_or_else(invalid)?;
    let allowed: &[&str] = if creating {
        &["name", "head", "tail", "roll", "parent", "use_connect"]
    } else {
        &["head", "tail", "roll", "parent", "use_connect"]
    };
    check_keys(obj, allowed, "bone")?;
    if fields
        .get("roll")
        .is_some_and(|v| finite_number(v).is_none())
        || fields.get("use_connect").is_some_and(|v| !v.is_boolean())
        || (!fields["parent"].is_null() && !fields["parent"].as_str().is_some_and(rig_name))
    {
        return Err(invalid());
    }
    for key in ["head", "tail"] {
        if (creating || obj.contains_key(key)) && vec3_f64(&fields[key]).is_none() {
            return Err(invalid());
        }
    }
    if let (Some(head), Some(tail)) = (vec3_f64(&fields["head"]), vec3_f64(&fields["tail"])) {
        if head
            .iter()
            .zip(tail)
            .map(|(a, b)| (a - b).powi(2))
            .sum::<f64>()
            <= 1e-10
        {
            return Err(invalid());
        }
    }
    Ok(())
}

fn plan_bones(params: &Value, mut bones: BoneParents) -> Result<BoneParents, OpError> {
    let invalid = |msg: &str| OpError::InvalidParams(msg.into());
    let obj = params
        .as_object()
        .ok_or_else(|| invalid("expected rig object"))?;
    if params["action"] == "template" {
        check_keys(
            obj,
            &["action", "name", "target", "bones", "mirror", "mirror_axis"],
            "template",
        )?;
        if params.get("mirror_axis").is_some_and(|v| v != "X")
            || params.get("mirror").is_some_and(|v| !v.is_boolean())
            || params
                .get("name")
                .is_some_and(|v| !v.as_str().is_some_and(rig_name))
        {
            return Err(invalid(
                "expected a valid template name, boolean mirror and X axis",
            ));
        }
        let mirror = params["mirror"].as_bool().unwrap_or(true);
        let mut add = |name: &str, parent: Option<&str>| -> Result<(), OpError> {
            if !rig_name(name)
                || bones
                    .insert(name.into(), parent.map(str::to_owned))
                    .is_some()
            {
                return Err(invalid("invalid or repeated bone name"));
            }
            if mirror {
                let right = |s: &str| {
                    s.strip_suffix(".L")
                        .map(|n| format!("{n}.R"))
                        .ok_or_else(|| invalid("expected .L bone names for mirror"))
                };
                if bones
                    .insert(right(name)?, parent.map(right).transpose()?)
                    .is_some()
                {
                    return Err(invalid("mirrored bone already exists"));
                }
            }
            Ok(())
        };
        if let Some(specs) = params.get("bones") {
            for spec in specs
                .as_array()
                .filter(|a| !a.is_empty())
                .ok_or_else(|| invalid("expected nonempty bones"))?
            {
                validate_joint(spec, true)?;
                if mirror
                    && ["head", "tail"]
                        .iter()
                        .any(|k| spec[k][0].as_f64().unwrap() < 0.0)
                {
                    return Err(invalid("expected nonnegative X for mirrored bones"));
                }
                if spec["use_connect"] == true && spec["parent"].is_null() {
                    return Err(invalid("connected bone requires parent"));
                }
                add(
                    spec["name"].as_str().unwrap_or_default(),
                    spec["parent"].as_str(),
                )?;
            }
        } else {
            add("shoulder.L", None)?;
            add("upper_arm.L", Some("shoulder.L"))?;
            add("forearm.L", Some("upper_arm.L"))?;
            add("hand.L", Some("forearm.L"))?;
            add("index.L", Some("hand.L"))?;
            add("middle.L", Some("hand.L"))?;
        }
    } else {
        check_keys(
            obj,
            &["action", "rig", "renames", "joints", "rest_pose", "space"],
            "edit_bones",
        )?;
        if params
            .get("space")
            .is_some_and(|v| v != "armature" && v != "world")
        {
            return Err(invalid("invalid bone space"));
        }
        let mut edited = false;
        let mut used: BTreeSet<_> = bones.keys().cloned().collect();
        for key in ["renames", "joints", "rest_pose"] {
            let Some(map) = params.get(key) else { continue };
            for (name, fields) in map
                .as_object()
                .ok_or_else(|| invalid("expected bone edit map"))?
            {
                let parent = bones
                    .get_mut(name)
                    .ok_or_else(|| invalid("unknown bone in edit"))?;
                edited = true;
                if key == "renames" {
                    if !fields
                        .as_str()
                        .is_some_and(|s| rig_name(s) && used.insert(s.into()))
                    {
                        return Err(invalid("invalid or occupied rename"));
                    }
                } else {
                    validate_joint(fields, false)?;
                    if let Some(v) = fields.get("parent") {
                        *parent = v.as_str().map(str::to_owned);
                    }
                }
            }
        }
        if !edited {
            return Err(invalid("expected a bone edit"));
        }
        let rename = |s: String| {
            params["renames"][&s]
                .as_str()
                .map(str::to_owned)
                .unwrap_or(s)
        };
        bones = bones
            .into_iter()
            .map(|(name, parent)| (rename(name), parent.map(rename)))
            .collect();
    }
    for name in bones.keys() {
        let mut seen = BTreeSet::new();
        let mut cursor = Some(name);
        while let Some(n) = cursor {
            if !seen.insert(n) {
                return Err(invalid("cyclic bone parents"));
            }
            cursor = bones
                .get(n)
                .ok_or_else(|| invalid("unknown bone parent"))?
                .as_ref();
        }
    }
    Ok(bones)
}

fn validate_keyframes(params: &Value, bones: Option<&BoneParents>) -> Result<(), OpError> {
    let invalid = |msg: &str| OpError::InvalidParams(msg.into());
    let gaze = params["action"] == "gaze_mouth";
    let field = if gaze { "gaze" } else { "tracks" };
    check_keys(
        params.as_object().unwrap(),
        &["action", "rig", "frames", "fps", field],
        "keyframe",
    )?;
    let max = params
        .get("frames")
        .map_or(Some(1048574), integer_number)
        .filter(|n| (1..=1048574).contains(n))
        .ok_or_else(|| invalid("invalid frame range"))?;
    if params
        .get("fps")
        .is_some_and(|v| !matches!(integer_number(v), Some(1..=32767)))
    {
        return Err(invalid("invalid fps"));
    }
    let tracks = if gaze {
        std::slice::from_ref(&params["gaze"])
    } else {
        params["tracks"]
            .as_array()
            .filter(|a| !a.is_empty())
            .ok_or_else(|| invalid("expected nonempty tracks"))?
            .as_slice()
    };
    for track in tracks {
        let obj = track
            .as_object()
            .ok_or_else(|| invalid("expected track object"))?;
        if gaze {
            check_keys(
                obj,
                &[
                    if bones.is_some() { "bone" } else { "target" },
                    "keys",
                    "interpolation",
                ],
                "gaze",
            )?;
        } else {
            check_keys(
                obj,
                &["bone", "channel", "index", "keys", "interpolation"],
                "bone track",
            )?;
            let width = match track.get("channel").map(Value::as_str) {
                None | Some(Some("rotation_euler" | "location" | "scale")) => 3,
                Some(Some("rotation_quaternion")) => 4,
                _ => return Err(invalid("invalid bone channel")),
            };
            if track
                .get("index")
                .is_some_and(|v| !integer_number(v).is_some_and(|i| (0..width).contains(&i)))
            {
                return Err(invalid("invalid channel index"));
            }
        }
        if let Some(bones) = bones {
            if !track["bone"]
                .as_str()
                .is_some_and(|n| bones.contains_key(n) && !n.contains(['"', '\\']))
            {
                return Err(invalid("unknown or unsafe bone name"));
            }
        }
        if track
            .get("interpolation")
            .is_some_and(|v| v != "LINEAR" && v != "BEZIER")
        {
            return Err(invalid("invalid interpolation"));
        }
        let mut last = 0;
        for key in track["keys"]
            .as_array()
            .filter(|a| !a.is_empty())
            .ok_or_else(|| invalid("expected nonempty keys"))?
        {
            let frame = integer_number(&key[0]).unwrap_or_default();
            if !key.as_array().is_some_and(|a| a.len() == 2)
                || frame <= last
                || frame > max
                || (gaze && vec3_f64(&key[1]).is_none())
                || (!gaze && finite_number(&key[1]).is_none())
            {
                return Err(invalid("invalid key value or frame order"));
            }
            last = frame;
        }
    }
    Ok(())
}

fn validate_material(params: &Value) -> Result<(), OpError> {
    let invalid = |msg: &str| OpError::InvalidParams(msg.into());
    let object = params
        .as_object()
        .ok_or_else(|| invalid("expected material object"))?;
    let allowed: &[&str] = match params["op"].as_str() {
        Some("assign") => &["op", "part", "slot", "faces"],
        Some("create" | "update") => &[
            "op",
            "part",
            "slot",
            "faces",
            "name",
            "base_color",
            "roughness",
            "metallic",
            "ior",
            "alpha",
        ],
        _ => return Err(invalid("expected material create, update or assign")),
    };
    check_keys(object, allowed, "material")?;
    if !integer_number(&params["slot"]).is_some_and(|n| n >= 0) {
        return Err(invalid("expected a nonnegative integer slot"));
    }
    let faces = &params["faces"];
    if faces != "all" {
        let indices = if let Some(scope) = faces.as_object() {
            check_keys(scope, &["by", "indices"], "faces")?;
            if faces["by"] != "indices" {
                return Err(invalid("expected faces by indices"));
            }
            &faces["indices"]
        } else {
            faces
        };
        let mut seen = BTreeSet::new();
        if !indices.as_array().is_some_and(|a| {
            !a.is_empty()
                && a.iter()
                    .all(|v| integer_number(v).is_some_and(|n| n >= 0 && seen.insert(n)))
        }) {
            return Err(invalid(
                "expected nonempty, distinct nonnegative face indices",
            ));
        }
    }
    if let Some(name) = params.get("name") {
        if !name
            .as_str()
            .is_some_and(|s| (1..=63).contains(&js_string_length(s)) && !s.contains('\0'))
        {
            return Err(invalid("invalid material name"));
        }
    }
    if let Some(color) = params.get("base_color") {
        let hex = color.as_str().and_then(|s| s.trim().strip_prefix('#'));
        if !hex
            .is_some_and(|s| matches!(s.len(), 3 | 6) && s.bytes().all(|c| c.is_ascii_hexdigit()))
            && !vec3_f64(color).is_some_and(|rgb| rgb.iter().all(|v| (0.0..=1.0).contains(v)))
        {
            return Err(invalid("expected sRGB hex or three channels in 0..1"));
        }
    }
    for key in ["roughness", "metallic", "alpha", "ior"] {
        let range = if key == "ior" { 1.0..=3.0 } else { 0.0..=1.0 };
        if params
            .get(key)
            .is_some_and(|v| !finite_number(v).is_some_and(|n| range.contains(&n)))
        {
            return Err(invalid(&format!("invalid material {key}")));
        }
    }
    Ok(())
}

fn validate_motion(params: &Value) -> Result<(), OpError> {
    let invalid = |msg: &str| OpError::InvalidParams(msg.into());
    check_keys(
        params
            .as_object()
            .ok_or_else(|| invalid("expected clip object"))?,
        &["fps", "frames", "tracks"],
        "clip",
    )?;
    let frames = integer_number(&params["frames"]).unwrap_or_default();
    if !(2..=1048574).contains(&frames)
        || !matches!(integer_number(&params["fps"]), Some(1..=32767))
    {
        return Err(invalid("expected frames in 2..1048574 and fps in 1..32767"));
    }
    let tracks = params["tracks"]
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or_else(|| invalid("expected nonempty tracks"))?;
    let vector = |v: &Value, size| {
        v.as_array().is_some_and(|a| {
            a.len() == size
                && a.iter()
                    .all(|n| finite_number(n).is_some_and(|x| (x as f32).is_finite()))
        })
    };
    for track in tracks {
        check_keys(
            track
                .as_object()
                .ok_or_else(|| invalid("expected track object"))?,
            &[
                "part",
                "kind",
                "axis",
                "pivot",
                "limits",
                "keys",
                "followers",
                "interpolation",
            ],
            "track",
        )?;
        let hinge = track["kind"] == "hinge";
        if !(hinge || track["kind"] == "rail")
            || !matches!(track["axis"].as_str(), Some("X" | "Y" | "Z"))
            || track.get("followers").is_some_and(|v| !v.is_array())
            || track
                .get("interpolation")
                .is_some_and(|v| v != "LINEAR" && v != "BEZIER")
        {
            return Err(invalid(
                "invalid motion kind, axis, followers or interpolation",
            ));
        }
        if (hinge && !vector(&track["pivot"], 3)) || (!hinge && track.get("pivot").is_some()) {
            return Err(invalid("only hinges require a three-component world pivot"));
        }
        let limits = &track["limits"];
        if !vector(limits, 2) {
            return Err(invalid("expected two motion limits"));
        }
        let (lo, hi) = (limits[0].as_f64().unwrap(), limits[1].as_f64().unwrap());
        if lo >= hi || (hinge && (lo < -180.0 || hi > 180.0)) {
            return Err(invalid("invalid motion limits"));
        }
        let keys = track["keys"]
            .as_array()
            .filter(|a| a.len() >= 2)
            .ok_or_else(|| invalid("expected at least two keys"))?;
        let mut last = 0;
        for key in keys {
            let frame = integer_number(&key[0]).unwrap_or_default();
            if !vector(key, 2)
                || frame <= last
                || frame > frames
                || !(lo..=hi).contains(&key[1].as_f64().unwrap())
            {
                return Err(invalid(
                    "expected increasing key frames and values within limits",
                ));
            }
            last = frame;
        }
    }
    Ok(())
}

fn parse_edit(params: &Value) -> Result<ParsedEdit, OpError> {
    let object = is_object(params)
        .ok_or_else(|| OpError::InvalidParams("edit params must be an object".into()))?;
    let action = object
        .get("action")
        .and_then(Value::as_str)
        .ok_or_else(|| OpError::InvalidParams("edit action is required".into()))?;
    const ACTIONS: [&str; 5] = ["transform", "bevel", "extrude", "mirror", "boolean"];
    if !ACTIONS.contains(&action) {
        return Err(OpError::UnsupportedAction(action.to_string()));
    }
    let allowed: &[&str] = match action {
        "transform" => &[
            "action",
            "target",
            "selection",
            "translate",
            "rotate",
            "scale",
            "pivot",
        ],
        "bevel" => &[
            "action",
            "target",
            "selection",
            "width",
            "segments",
            "affect",
        ],
        "extrude" => &["action", "target", "selection", "offset", "scale"],
        "mirror" => &["action", "target", "selection", "plane", "duplicate"],
        _ => &["action", "target", "selection", "operand", "operation"],
    };
    check_keys(object, allowed, &format!("edit {action}"))?;
    let target = object
        .get("target")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            OpError::InvalidParams("edit target must be a nonempty string bk_id".into())
        })?;
    let selection = object
        .get("selection")
        .map(validate_selection)
        .transpose()?;

    let mut out = Map::new();
    out.insert("action".into(), Value::String(action.to_string()));
    out.insert("target".into(), Value::String(target.to_string()));
    let mut operand = None;

    match action {
        "transform" => {
            if !object.contains_key("translate")
                && !object.contains_key("rotate")
                && !object.contains_key("scale")
            {
                return Err(OpError::InvalidParams(
                    "transform requires translate, rotate or scale".into(),
                ));
            }
            if let Some(selection) = selection {
                out.insert("selection".into(), selection);
            }
            if let Some(translate) = object.get("translate") {
                if vec3_f64(translate).is_none() {
                    return Err(OpError::InvalidParams(
                        "translate must be a finite [x,y,z] vector".into(),
                    ));
                }
                out.insert("translate".into(), vec3_value(translate).unwrap());
            }
            if let Some(rotate) = object.get("rotate") {
                let rotate = is_object(rotate)
                    .ok_or_else(|| OpError::InvalidParams("rotate must be an object".into()))?;
                check_keys(rotate, &["axis", "angle_deg"], "rotate")?;
                let axis_value = rotate
                    .get("axis")
                    .ok_or_else(|| OpError::InvalidParams("rotate.axis is required".into()))?;
                let axis = vec3_f64(axis_value).ok_or_else(|| {
                    OpError::InvalidParams("rotate.axis must be a finite [x,y,z] vector".into())
                })?;
                if axis.iter().all(|value| value.abs() < 1e-12) {
                    return Err(OpError::InvalidParams("rotate.axis must be nonzero".into()));
                }
                let angle = rotate
                    .get("angle_deg")
                    .and_then(finite_number)
                    .ok_or_else(|| {
                        OpError::InvalidParams("rotate.angle_deg must be a finite number".into())
                    })?;
                let mut rotate_out = Map::new();
                rotate_out.insert("axis".into(), vec3_value(axis_value).unwrap());
                rotate_out.insert("angle_deg".into(), json!(angle));
                out.insert("rotate".into(), Value::Object(rotate_out));
            }
            if let Some(scale) = object.get("scale") {
                if let Some(number) = finite_number(scale) {
                    if number <= 0.0 {
                        return Err(OpError::InvalidParams("scale must be positive".into()));
                    }
                    out.insert("scale".into(), json!(number));
                } else if let Some(vector) = vec3_f64(scale) {
                    if vector.iter().any(|value| *value <= 0.0) {
                        return Err(OpError::InvalidParams(
                            "scale factors must be positive".into(),
                        ));
                    }
                    out.insert("scale".into(), vec3_value(scale).unwrap());
                } else {
                    return Err(OpError::InvalidParams(
                        "scale must be a positive number or [x,y,z] vector".into(),
                    ));
                }
            }
            if let Some(pivot) = object.get("pivot") {
                if vec3_f64(pivot).is_none() {
                    return Err(OpError::InvalidParams(
                        "pivot must be a finite [x,y,z] vector".into(),
                    ));
                }
                out.insert("pivot".into(), vec3_value(pivot).unwrap());
            }
        }
        "bevel" => {
            if let Some(selection) = selection {
                out.insert("selection".into(), selection);
            }
            let width = object.get("width").and_then(finite_number).ok_or_else(|| {
                OpError::InvalidParams("bevel width must be a positive number".into())
            })?;
            if width <= 0.0 {
                return Err(OpError::InvalidParams(
                    "bevel width must be positive".into(),
                ));
            }
            let segments = match object.get("segments") {
                None | Some(Value::Null) => 1,
                Some(value) => integer_number(value)
                    .filter(|value| (1..=32).contains(value))
                    .ok_or_else(|| {
                        OpError::InvalidParams(
                            "bevel segments must be an integer from 1 to 32".into(),
                        )
                    })?,
            };
            let affect = match object.get("affect") {
                None | Some(Value::Null) => "edges".to_string(),
                Some(Value::String(value)) if value == "edges" || value == "vertices" => {
                    value.clone()
                }
                Some(_) => {
                    return Err(OpError::InvalidParams(
                        "bevel affect must be 'edges' or 'vertices'".into(),
                    ))
                }
            };
            out.insert("width".into(), json!(width));
            out.insert("segments".into(), json!(segments));
            out.insert("affect".into(), Value::String(affect));
        }
        "extrude" => {
            let selection = selection.ok_or_else(|| {
                OpError::InvalidParams("extrude requires an explicit face selection".into())
            })?;
            if selection.get("by").and_then(Value::as_str) == Some("part") {
                return Err(OpError::InvalidParams(
                    "extrude requires a face selection, not {by:'part'}".into(),
                ));
            }
            out.insert("selection".into(), selection);
            let offset_value = object
                .get("offset")
                .ok_or_else(|| OpError::InvalidParams("extrude offset is required".into()))?;
            let offset = vec3_f64(offset_value).ok_or_else(|| {
                OpError::InvalidParams("extrude offset must be a finite [x,y,z] vector".into())
            })?;
            if offset.iter().all(|value| value.abs() < 1e-12) {
                return Err(OpError::InvalidParams(
                    "extrude offset must be nonzero".into(),
                ));
            }
            let scale = match object.get("scale") {
                None | Some(Value::Null) => 1.0,
                Some(value) => finite_number(value)
                    .filter(|value| *value > 0.0)
                    .ok_or_else(|| {
                        OpError::InvalidParams("extrude scale must be a positive number".into())
                    })?,
            };
            out.insert("offset".into(), vec3_value(offset_value).unwrap());
            out.insert("scale".into(), json!(scale));
        }
        "mirror" => {
            if let Some(selection) = selection {
                out.insert("selection".into(), selection);
            }
            let plane_value = object
                .get("plane")
                .ok_or_else(|| OpError::InvalidParams("mirror plane is required".into()))?;
            let plane = is_object(plane_value)
                .ok_or_else(|| OpError::InvalidParams("mirror plane must be an object".into()))?;
            check_keys(plane, &["point", "normal"], "mirror plane")?;
            let normal_value = plane
                .get("normal")
                .ok_or_else(|| OpError::InvalidParams("mirror plane normal is required".into()))?;
            let normal = vec3_f64(normal_value).ok_or_else(|| {
                OpError::InvalidParams("mirror plane normal must be a finite [x,y,z] vector".into())
            })?;
            if normal.iter().all(|value| value.abs() < 1e-12) {
                return Err(OpError::InvalidParams(
                    "mirror plane normal must be nonzero".into(),
                ));
            }
            let point = match plane.get("point") {
                None | Some(Value::Null) => json!([0, 0, 0]),
                Some(value) => vec3_value(value).ok_or_else(|| {
                    OpError::InvalidParams(
                        "mirror plane point must be a finite [x,y,z] vector".into(),
                    )
                })?,
            };
            let duplicate = match object.get("duplicate") {
                None | Some(Value::Null) => true,
                Some(Value::Bool(value)) => *value,
                Some(_) => {
                    return Err(OpError::InvalidParams(
                        "mirror duplicate must be a boolean".into(),
                    ))
                }
            };
            let mut plane_out = Map::new();
            plane_out.insert("point".into(), point);
            plane_out.insert("normal".into(), vec3_value(normal_value).unwrap());
            out.insert("plane".into(), Value::Object(plane_out));
            out.insert("duplicate".into(), json!(duplicate));
        }
        _ => {
            if let Some(selection) = selection {
                if selection.get("by").and_then(Value::as_str) != Some("part") {
                    return Err(OpError::InvalidParams(
                        "boolean selection must be by part".into(),
                    ));
                }
                out.insert("selection".into(), selection);
            }
            let operand_value = object
                .get("operand")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    OpError::InvalidParams("boolean operand must be a nonempty bk_id string".into())
                })?;
            if operand_value == target {
                return Err(OpError::InvalidParams(
                    "boolean operand must differ from target".into(),
                ));
            }
            let operation = object
                .get("operation")
                .and_then(Value::as_str)
                .filter(|value| ["union", "difference", "intersect"].contains(value))
                .ok_or_else(|| {
                    OpError::InvalidParams(
                        "boolean operation must be union, difference or intersect".into(),
                    )
                })?;
            operand = Some(operand_value.to_string());
            out.insert("operand".into(), Value::String(operand_value.to_string()));
            out.insert("operation".into(), Value::String(operation.to_string()));
        }
    }
    Ok(ParsedEdit {
        action: action.to_string(),
        target: target.to_string(),
        operand,
        params: Value::Object(out),
    })
}

fn parse_label(params: &Value) -> Result<ParsedLabel, OpError> {
    let object = is_object(params)
        .ok_or_else(|| OpError::InvalidParams("label params must be an object".into()))?;
    check_keys(object, &["action", "labels"], "label")?;
    if object.get("action").and_then(Value::as_str) != Some("label") {
        return Err(OpError::InvalidParams(
            "label params.action must be 'label'".into(),
        ));
    }
    let labels = object
        .get("labels")
        .and_then(is_object)
        .ok_or_else(|| OpError::InvalidParams("label labels must be an object".into()))?;
    if labels.is_empty() {
        return Err(OpError::InvalidParams(
            "label labels cannot be empty".into(),
        ));
    }
    let mut out = BTreeMap::new();
    for (key, value) in labels {
        if key.is_empty() {
            return Err(OpError::InvalidParams(
                "label target keys must be nonempty strings".into(),
            ));
        }
        let value = value
            .as_str()
            .ok_or_else(|| OpError::InvalidParams(format!("label for '{key}' must be a string")))?;
        out.insert(key.clone(), value.to_string());
    }
    Ok(ParsedLabel { labels: out })
}

#[derive(Debug, Clone)]
struct ObjectIdentity {
    id: String,
    name: String,
    kind: &'static str,
}

#[derive(Debug, Clone)]
struct PlanIdentities {
    collection_names: Vec<String>,
    object_names: Vec<String>,
    mesh_names: Vec<String>,
    material_names: Vec<String>,
    ids: Vec<String>,
    objects: Vec<ObjectIdentity>,
}

#[derive(Debug, Clone)]
struct KnownPart {
    kind: &'static str,
    root: String,
}

#[derive(Debug, Clone)]
struct Group {
    key: String,
    title: String,
    steps: Vec<usize>,
}

#[derive(Debug, Clone)]
struct PlannedStep {
    revision: String,
    sequence: u64,
    kind: String,
    action: Option<String>,
    reads: Vec<String>,
    writes: Vec<String>,
    function: String,
    spec_function: String,
    state_key: String,
    ordinal: String,
    op: StepOp,
}

#[derive(Debug, Clone)]
enum StepOp {
    Chair {
        fields: Vec<(String, String)>,
    },
    Geometry {
        op: GeometryOp,
        fields: Vec<(String, String)>,
    },
    Backrest {
        param_name: String,
    },
    Edit {
        params: Value,
    },
    ScriptStep {
        params: Value,
    },
    Label {
        labels: BTreeMap<String, String>,
    },
}

struct Planner {
    empty_start: bool,
    start_revision: Option<String>,
    steps: Vec<PlannedStep>,
    groups: Vec<Group>,
    parameters: Vec<ParameterSpec>,
    used_param_names: BTreeSet<String>,
    omitted: Vec<OmittedRevision>,
    omitted_revisions: Vec<String>,
    warnings: Vec<String>,
    known_parts: BTreeMap<String, KnownPart>,
    rigs: BTreeMap<String, BoneParents>,
    known_names: BTreeMap<String, String>,
    known_datablock_ids: BTreeSet<String>,
    planned_collections: BTreeSet<String>,
    planned_objects: BTreeSet<String>,
    planned_meshes: BTreeSet<String>,
    planned_materials: BTreeSet<String>,
    taint_sources: BTreeMap<String, BTreeSet<String>>,
    untrusted_name_sources: BTreeSet<String>,
}

impl Planner {
    fn new(empty_start: bool) -> Self {
        let mut untrusted_name_sources = BTreeSet::new();
        if !empty_start {
            untrusted_name_sources.insert("history start".to_string());
        }
        Self {
            empty_start,
            start_revision: None,
            steps: Vec::new(),
            groups: Vec::new(),
            parameters: Vec::new(),
            used_param_names: BTreeSet::new(),
            omitted: Vec::new(),
            omitted_revisions: Vec::new(),
            warnings: Vec::new(),
            known_parts: BTreeMap::new(),
            rigs: BTreeMap::new(),
            known_names: BTreeMap::new(),
            known_datablock_ids: BTreeSet::new(),
            planned_collections: BTreeSet::new(),
            planned_objects: BTreeSet::new(),
            planned_meshes: BTreeSet::new(),
            planned_materials: BTreeSet::new(),
            taint_sources: BTreeMap::new(),
            untrusted_name_sources,
        }
    }

    fn plan(&mut self, records: &[RevisionRecord]) {
        for (index, record) in records.iter().enumerate() {
            let revision = record.revision.clone();
            let sequence = record.sequence;
            let operation = &record.operation;
            let kind = operation
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let params = operation.get("params").cloned().unwrap_or(Value::Null);
            let action = operation_action(&kind, &params);
            if index == 0 && !self.empty_start && kind == "baseline" {
                self.untrusted_name_sources.insert(revision.clone());
            }
            if (index > 0 || kind != "baseline") && is_whitelisted_kind(&kind) {
                let gaps = record_gap_entries(record);
                if !gaps.is_empty() {
                    let has_native = gaps.iter().any(|(gap_kind, _)| gap_kind == "native");
                    let details: Vec<String> = gaps
                        .iter()
                        .map(|(gap_kind, detail)| match detail {
                            Some(detail) => format!("{gap_kind}: {detail}"),
                            None => gap_kind.clone(),
                        })
                        .collect();
                    let reason_code = if has_native {
                        "unexpected_native_gap"
                    } else {
                        "unexpected_history_gap"
                    };
                    self.omit_unknown(
                        &revision,
                        sequence,
                        &kind,
                        action,
                        reason_code,
                        format!(
                            "Revision carries non-root history gap(s) [{}]; gaps take precedence over the operation whitelist, so the revision is omitted as an unknown write and dependent parts are blocked.",
                            details.join(", ")
                        ),
                        inferred_parts(&kind, &params),
                    );
                    continue;
                }
            }
            if kind == "baseline" && index == 0 {
                self.start_revision = Some(revision.clone());
                if !self.empty_start {
                    self.add_omitted(
                        &revision,
                        sequence,
                        &kind,
                        None,
                        "unproven_start",
                        "History starts from a baseline that is not a proven empty scene; codegen does not infer start evidence from gaps or recorded flags.".to_string(),
                        Vec::new(),
                        Vec::new(),
                    );
                }
                continue;
            }
            match kind.as_str() {
                "baseline" => {
                    self.omit_unknown(
                        &revision,
                        sequence,
                        &kind,
                        action,
                        "unexpected_baseline",
                        "Baseline revision appears after the first history entry and has unknown effects.".to_string(),
                        Vec::new(),
                    );
                }
                "sync" => {
                    self.omit_unknown(
                        &revision,
                        sequence,
                        &kind,
                        action,
                        "unsupported_native_sync",
                        "Unrecorded native changes (sync) have unknown scope; dependent parts are blocked.".to_string(),
                        Vec::new(),
                    );
                }
                "import" => {
                    self.handle_import(operation, &revision, sequence, &kind, action, &params)
                }
                "chair" => {
                    if let Err(error) = check_version(operation) {
                        self.omit_unknown(
                            &revision,
                            sequence,
                            &kind,
                            action,
                            error.reason_code(),
                            error.describe(),
                            Vec::new(),
                        );
                        continue;
                    }
                    match parse_chair(&params) {
                        Err(error) => self.omit_unknown(
                            &revision,
                            sequence,
                            &kind,
                            action,
                            error.reason_code(),
                            error.describe(),
                            Vec::new(),
                        ),
                        Ok(chair) => self.emit_chair(&revision, sequence, &kind, chair),
                    }
                }
                "backrest" => {
                    if let Err(error) = check_version(operation) {
                        self.omit_unknown(
                            &revision,
                            sequence,
                            &kind,
                            action,
                            error.reason_code(),
                            error.describe(),
                            Vec::new(),
                        );
                        continue;
                    }
                    match parse_backrest(&params) {
                        Err(error) => self.omit_unknown(
                            &revision,
                            sequence,
                            &kind,
                            action,
                            error.reason_code(),
                            error.describe(),
                            Vec::new(),
                        ),
                        Ok(backrest) => self.emit_backrest(&revision, sequence, &kind, backrest),
                    }
                }
                "edit" => {
                    if let Err(error) = check_version(operation) {
                        self.omit_unknown(
                            &revision,
                            sequence,
                            &kind,
                            action,
                            error.reason_code(),
                            error.describe(),
                            Vec::new(),
                        );
                        continue;
                    }
                    match parse_edit(&params) {
                        Err(error) => {
                            let parts = params
                                .get("target")
                                .and_then(Value::as_str)
                                .map(|target| vec![target.to_string()])
                                .unwrap_or_default();
                            self.omit_unknown(
                                &revision,
                                sequence,
                                &kind,
                                action,
                                error.reason_code(),
                                error.describe(),
                                parts,
                            );
                        }
                        Ok(edit) => self.emit_edit(&revision, sequence, &kind, edit),
                    }
                }
                "material" | "motion" | "rig" | "keyframe" => {
                    if let Err(error) = check_version(operation) {
                        self.omit_unknown(
                            &revision,
                            sequence,
                            &kind,
                            action,
                            error.reason_code(),
                            error.describe(),
                            inferred_parts(&kind, &params),
                        );
                        continue;
                    }
                    if matches!(kind.as_str(), "rig" | "keyframe") {
                        self.emit_animation(&revision, sequence, &kind, action, params);
                    } else {
                        self.emit_script(&revision, sequence, &kind, action, params);
                    }
                }
                "label" => {
                    if let Err(error) = check_version(operation) {
                        self.omit_unknown(
                            &revision,
                            sequence,
                            &kind,
                            action,
                            error.reason_code(),
                            error.describe(),
                            Vec::new(),
                        );
                        continue;
                    }
                    match parse_label(&params) {
                        Err(error) => self.omit_unknown(
                            &revision,
                            sequence,
                            &kind,
                            action,
                            error.reason_code(),
                            error.describe(),
                            Vec::new(),
                        ),
                        Ok(label) => self.emit_label(&revision, sequence, &kind, label),
                    }
                }
                "geometry" => {
                    if let Err(error) = check_version(operation) {
                        let parts = geometry_part_id(&params).into_iter().collect::<Vec<_>>();
                        self.omit_unknown(
                            &revision,
                            sequence,
                            &kind,
                            action,
                            error.reason_code(),
                            error.describe(),
                            parts,
                        );
                        continue;
                    }
                    match parse_geometry(&params) {
                        Err(error) => {
                            let parts = geometry_part_id(&params).into_iter().collect::<Vec<_>>();
                            self.omit_unknown(
                                &revision,
                                sequence,
                                &kind,
                                action,
                                error.reason_code(),
                                error.describe(),
                                parts,
                            );
                        }
                        Ok(geometry) => self.emit_geometry(&revision, sequence, &kind, geometry),
                    }
                }
                other => {
                    self.omit_unknown(
                        &revision,
                        sequence,
                        &kind,
                        action,
                        "unsupported_kind",
                        format!(
                            "Operation kind '{other}' is not in the supported codegen whitelist."
                        ),
                        inferred_parts(&kind, &params),
                    );
                }
            }
        }
    }

    fn handle_import(
        &mut self,
        operation: &Value,
        revision: &str,
        sequence: u64,
        kind: &str,
        action: Option<String>,
        params: &Value,
    ) {
        let valid = check_version(operation).is_ok()
            && params.as_object().is_some_and(|object| {
                object.get("action").and_then(Value::as_str) == Some("import")
                    && object
                        .get("path")
                        .and_then(Value::as_str)
                        .is_some_and(|path| !path.is_empty())
            });
        if !valid {
            let error = check_version(operation).err().unwrap_or_else(|| {
                OpError::InvalidParams("import requires params.action='import' and a path".into())
            });
            self.omit_unknown(
                revision,
                sequence,
                kind,
                action,
                error.reason_code(),
                error.describe(),
                Vec::new(),
            );
            return;
        }
        self.warnings.push(format!(
            "Revision {revision} is an external import; its contents and imported part IDs are not synthesized."
        ));
        self.untrusted_name_sources.insert(revision.to_string());
        self.add_omitted(
            revision,
            sequence,
            kind,
            action,
            "external_import",
            "Import operations are external inputs; codegen does not emit their contents or infer imported part mappings. Later operations depending on imported parts are blocked.".to_string(),
            Vec::new(),
            Vec::new(),
        );
    }

    fn emit_chair(&mut self, revision: &str, sequence: u64, kind: &str, params: ChairParams) {
        let identities = chair_identities(&params);
        if let Some(conflicts) = self.creator_conflicts(&identities) {
            self.add_omitted(
                revision,
                sequence,
                kind,
                None,
                "write_conflict",
                "Another emitted step or unknown write already owns the planned chair names or IDs.".to_string(),
                Vec::new(),
                conflicts,
            );
            self.untrusted_name_sources.insert(revision.to_string());
            self.taint_all_existing(revision);
            return;
        }
        let mut fields = Vec::new();
        let specs = [
            (
                "seat_width",
                "number",
                Some("meters"),
                Some(0.34),
                Some(0.62),
                Vec::new(),
                json!(params.seat_width),
            ),
            (
                "seat_height",
                "number",
                Some("meters"),
                Some(0.36),
                Some(0.56),
                Vec::new(),
                json!(params.seat_height),
            ),
            (
                "backrest_angle",
                "number",
                Some("degrees"),
                Some(0.0),
                Some(30.0),
                Vec::new(),
                json!(params.backrest_angle),
            ),
            (
                "leg_style",
                "string",
                None,
                None,
                None,
                vec![
                    "splayed".to_string(),
                    "straight".to_string(),
                    "sled".to_string(),
                ],
                Value::String(params.leg_style.clone()),
            ),
            (
                "material",
                "string",
                None,
                None,
                None,
                vec!["wood".to_string(), "metal".to_string(), "solid".to_string()],
                Value::String(params.material.clone()),
            ),
        ];
        for (field, spec_kind, unit, min, max, choices, default) in specs {
            let name = self.allocate_param(
                field, spec_kind, unit, min, max, choices, default, "chair", revision, "chair",
            );
            fields.push((field.to_string(), name));
        }
        self.register_creator(revision, &identities);
        let writes: BTreeSet<String> = identities.ids.iter().cloned().collect();
        self.push_step(
            revision,
            sequence,
            kind,
            None,
            Vec::new(),
            writes.into_iter().collect(),
            "chair".to_string(),
            "Chair (baku-kit/chair/v1/object/root)".to_string(),
            StepOp::Chair { fields },
            "bkChairSpec",
            "bkBuildChair".to_string(),
        );
    }

    fn emit_geometry(&mut self, revision: &str, sequence: u64, kind: &str, geometry: GeometryOp) {
        let identities = geometry_identities(&geometry.part);
        if let Some(conflicts) = self.creator_conflicts(&identities) {
            self.add_omitted(
                revision,
                sequence,
                kind,
                Some(geometry.op.clone()),
                "write_conflict",
                "Another emitted step or unknown write already owns the planned geometry names or IDs.".to_string(),
                Vec::new(),
                conflicts,
            );
            self.untrusted_name_sources.insert(revision.to_string());
            self.taint_all_existing(revision);
            return;
        }
        let prefix = sanitize_ident(&geometry.part);
        let mut fields = Vec::new();
        let operation = format!("geometry/{}", geometry.op);
        for field in &geometry.fields {
            let preferred = format!("{prefix}_{}", field.key);
            let name = self.allocate_param(
                &preferred,
                field.kind,
                field.unit,
                field.min,
                field.max,
                field.choices.clone(),
                field.default.clone(),
                &geometry.part,
                revision,
                &operation,
            );
            fields.push((field.key.to_string(), name));
        }
        self.register_creator(revision, &identities);
        let writes: BTreeSet<String> = identities.ids.iter().cloned().collect();
        let camel = camel_case(&geometry.part);
        self.push_step(
            revision,
            sequence,
            kind,
            Some(geometry.op.clone()),
            Vec::new(),
            writes.into_iter().collect(),
            format!("geometry:{}", geometry.part),
            format!(
                "Part: {} (baku-kit/geometry/v1/object/{})",
                geometry.part, geometry.part
            ),
            StepOp::Geometry {
                op: geometry,
                fields,
            },
            "bkGeometrySpec",
            format!("bkBuild{camel}"),
        );
    }

    fn emit_backrest(&mut self, revision: &str, sequence: u64, kind: &str, op: BackrestOp) {
        let root = format!("{CHAIR_ID_BASE}/object/root");
        let pivot = format!("{CHAIR_ID_BASE}/object/backrest.pivot");
        let shell = format!("{CHAIR_ID_BASE}/object/backrest.shell");
        let frame = format!("{CHAIR_ID_BASE}/object/backrest.frame");
        let reads = vec![root.clone(), pivot.clone(), shell.clone(), frame.clone()];
        if let Err((blockers, parts)) = self.check_reads(&reads) {
            self.add_omitted(
                revision,
                sequence,
                kind,
                None,
                "dependency_blocked",
                "Backrest edit depends on chair parts whose state cannot be replayed.".to_string(),
                blockers.into_iter().collect(),
                parts,
            );
            self.taint_ids(&[root, pivot], revision);
            return;
        }
        if let Some(entry) = self.known_parts.get(&root) {
            if entry.kind != "EMPTY" {
                self.add_omitted(
                    revision,
                    sequence,
                    kind,
                    None,
                    "invalid_target",
                    "Chair root is not an EMPTY part in the emitted model.".to_string(),
                    Vec::new(),
                    vec![root],
                );
                return;
            }
        }
        let param_name = self.allocate_param(
            "backrest_angle",
            "number",
            Some("degrees"),
            Some(0.0),
            Some(30.0),
            Vec::new(),
            json!(op.angle),
            "chair",
            revision,
            "backrest",
        );
        self.push_step(
            revision,
            sequence,
            kind,
            None,
            reads,
            vec![root, pivot],
            "chair:backrest".to_string(),
            "Chair backrest (baku-kit/chair/v1/object/backrest.pivot)".to_string(),
            StepOp::Backrest { param_name },
            "bkBackrestSpec",
            "bkSetChairBackrest".to_string(),
        );
    }

    fn emit_animation(
        &mut self,
        revision: &str,
        sequence: u64,
        kind: &str,
        action: Option<String>,
        mut params: Value,
    ) {
        let op = action.as_deref().unwrap_or_default();
        if !matches!(
            (kind, op),
            ("rig", "template" | "edit_bones" | "ik_fk" | "grip_driver")
                | ("keyframe", "bones" | "gaze_mouth" | "shape_keys" | "blend")
        ) {
            self.omit_unknown(
                revision,
                sequence,
                kind,
                action,
                "unsupported_action",
                "Unsupported animation action.".into(),
                inferred_parts(kind, &params),
            );
            return;
        }
        let template = kind == "rig" && op == "template";
        let create = template && params.get("target").is_none();
        let object_gaze = kind == "keyframe"
            && op == "gaze_mouth"
            && params.get("gaze").is_some()
            && !params["gaze"]["bone"]
                .as_str()
                .is_some_and(|name| !name.is_empty());
        let facial = kind == "keyframe"
            && (matches!(op, "shape_keys" | "blend")
                || (op == "gaze_mouth" && params.get("mouth").is_some()));
        let field = if template {
            "target"
        } else if facial {
            "mesh"
        } else {
            "rig"
        };
        let name = params["name"].as_str().unwrap_or("ArmRig").to_owned();
        let selector = if object_gaze {
            params["gaze"]["target"].as_str()
        } else {
            params[field].as_str()
        }
        .filter(|s| !s.trim().is_empty());
        let mut blockers = BTreeSet::new();
        let id = if create {
            blockers.extend(self.untrusted_name_sources.iter().cloned());
            format!("{RIG_ID_BASE}/{name}")
        } else if let Some(key) = selector {
            if !object_gaze && self.known_parts.contains_key(key) {
                key.to_owned()
            } else {
                blockers.extend(self.untrusted_name_sources.iter().cloned());
                self.known_names
                    .get(key)
                    .cloned()
                    .unwrap_or_else(|| key.to_owned())
            }
        } else if field == "rig"
            && params.get(field).is_none()
            && !object_gaze
            && self.rigs.len() == 1
        {
            blockers.extend(self.untrusted_name_sources.iter().cloned());
            self.rigs.keys().next().unwrap().clone()
        } else {
            blockers.extend(self.untrusted_name_sources.iter().cloned());
            if object_gaze {
                "unresolved gaze target".into()
            } else {
                format!("unresolved {field}")
            }
        };
        let ids = vec![id.clone()];
        if !create {
            if let Err((sources, _)) = self.check_reads(&ids) {
                blockers.extend(sources);
            }
        }
        let mixed = facial && params.get("gaze").is_some();
        if kind == "rig" && op == "grip_driver" {
            let control = params["grip_object"].as_str().unwrap_or("GripControl");
            if let Some(control_id) = self.known_names.get(control).cloned() {
                self.taint_ids(&[control_id], revision);
            }
        }
        if !blockers.is_empty() {
            if mixed || (!create && selector.is_none() && !self.rigs.contains_key(&id)) {
                self.taint_all_existing(revision);
            } else {
                self.taint_ids(&ids, revision);
            }
            self.add_omitted(
                revision,
                sequence,
                kind,
                action,
                "dependency_blocked",
                "Animation requires a trusted creator and untainted target.".into(),
                blockers.into_iter().collect(),
                ids,
            );
            return;
        }
        if create
            && (self.planned_objects.contains(&name)
                || self.known_datablock_ids.contains(&id)
                || self.known_names.contains_key(&id)
                || self.known_parts.contains_key(&name))
        {
            self.omit_unknown(
                revision,
                sequence,
                kind,
                action,
                "write_conflict",
                "Rig name or ID is already claimed.".into(),
                ids,
            );
            return;
        }
        if facial || matches!(op, "ik_fk" | "grip_driver") {
            if mixed {
                self.omit_unknown(
                    revision,
                    sequence,
                    kind,
                    action,
                    "unsupported_action",
                    "Unsupported animation action or scene-dependent inputs.".into(),
                    ids,
                );
            } else {
                self.taint_ids(&ids, revision);
                self.add_omitted(
                    revision,
                    sequence,
                    kind,
                    action,
                    "unsupported_action",
                    "Cannot reproduce controller or shape key state.".into(),
                    Vec::new(),
                    ids,
                );
            }
            return;
        }
        let result = if create {
            plan_bones(&params, BTreeMap::new()).map(Some)
        } else if object_gaze
            && self.known_parts[&id].kind == "EMPTY"
            && selector.and_then(|key| self.known_names.get(key)) == Some(&id)
            && params.get("rig").is_none()
        {
            validate_keyframes(&params, None).map(|_| None)
        } else if let Some(bones) = self.rigs.get(&id).filter(|_| !object_gaze) {
            params[field] = json!(id);
            if kind == "rig" {
                plan_bones(&params, bones.clone()).map(Some)
            } else {
                validate_keyframes(&params, Some(bones)).map(|_| None)
            }
        } else {
            Err(OpError::InvalidParams(
                "expected an emitted armature or explicit gaze Empty".into(),
            ))
        };
        match result {
            Err(error) => {
                if create {
                    self.omit_unknown(
                        revision,
                        sequence,
                        kind,
                        action,
                        error.reason_code(),
                        error.describe(),
                        ids,
                    );
                } else {
                    self.taint_ids(&ids, revision);
                    self.add_omitted(
                        revision,
                        sequence,
                        kind,
                        action,
                        error.reason_code(),
                        error.describe(),
                        Vec::new(),
                        ids,
                    );
                }
                return;
            }
            Ok(Some(bones)) => {
                self.rigs.insert(id.clone(), bones);
            }
            Ok(None) => {}
        }
        if create {
            self.known_parts.insert(
                id.clone(),
                KnownPart {
                    kind: "ARMATURE",
                    root: id.clone(),
                },
            );
            self.known_names.insert(name.clone(), id.clone());
            self.planned_objects.insert(name);
            self.known_datablock_ids.insert(id.clone());
        }
        let (group, title) = self.group_for_target(&id);
        let prefix = camel_case(kind);
        self.push_step(
            revision,
            sequence,
            kind,
            action,
            if create { Vec::new() } else { ids.clone() },
            ids,
            group,
            title,
            StepOp::ScriptStep { params },
            &format!("bk{prefix}Spec"),
            format!("bkRun{prefix}"),
        );
    }

    fn emit_script(
        &mut self,
        revision: &str,
        sequence: u64,
        kind: &str,
        action: Option<String>,
        mut params: Value,
    ) {
        let motion = kind == "motion";
        let mut ids = Vec::new();
        let mut untrusted = BTreeSet::new();
        let mut resolve = |value: &mut Value| -> Result<(), OpError> {
            let key = value
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| OpError::InvalidParams("expected a part ID or name".into()))?;
            let mut id = key.to_owned();
            if !self.known_parts.contains_key(key) {
                if let Some(candidate) = self.known_names.get(key) {
                    untrusted.extend(self.untrusted_name_sources.iter().cloned());
                    id = candidate.clone();
                }
            }
            if ids.contains(&id) {
                return Err(OpError::InvalidParams(format!("repeated part {id}")));
            }
            *value = Value::String(id.clone());
            ids.push(id);
            Ok(())
        };
        let validation = if motion {
            validate_motion(&params).and_then(|()| {
                for track in params["tracks"].as_array_mut().unwrap() {
                    resolve(&mut track["part"])?;
                    if let Some(followers) =
                        track.get_mut("followers").and_then(Value::as_array_mut)
                    {
                        for follower in followers {
                            resolve(follower)?;
                        }
                    }
                }
                Ok(())
            })
        } else if params.is_object() {
            resolve(&mut params["part"]).and_then(|()| validate_material(&params))
        } else {
            Err(OpError::InvalidParams("expected material object".into()))
        };
        if let Err(error) = validation {
            if !motion
                && !ids.is_empty()
                && matches!(action.as_deref(), Some("create" | "update" | "assign"))
            {
                self.taint_ids(&ids, revision);
                self.add_omitted(
                    revision,
                    sequence,
                    kind,
                    action,
                    "unsupported_material_params",
                    error.describe(),
                    Vec::new(),
                    ids,
                );
            } else {
                self.omit_unknown(
                    revision,
                    sequence,
                    kind,
                    action,
                    error.reason_code(),
                    error.describe(),
                    inferred_parts(kind, &params),
                );
            }
            return;
        }
        let mut affected = ids.clone();
        if motion {
            for (id, part) in &self.known_parts {
                if id != &part.root && ids.contains(&part.root) {
                    affected.push(id.clone());
                }
            }
        }
        if let Err((blockers, _)) = self.check_reads(&affected) {
            untrusted.extend(blockers);
        }
        if !untrusted.is_empty() {
            self.taint_ids(&affected, revision);
            self.add_omitted(
                revision,
                sequence,
                kind,
                action,
                "dependency_blocked",
                format!("{kind} requires known, untainted part state and trusted references."),
                untrusted.into_iter().collect(),
                affected,
            );
            return;
        }
        if ids.iter().any(|id| {
            let part = &self.known_parts[id];
            if motion {
                &part.root != id || part.kind == "ARMATURE"
            } else {
                part.kind != "MESH"
            }
        }) {
            self.taint_ids(&affected, revision);
            self.add_omitted(
                revision,
                sequence,
                kind,
                action,
                "invalid_target",
                "Motion requires top-level parts; material requires a mesh.".into(),
                Vec::new(),
                affected,
            );
            return;
        }
        if motion {
            self.taint_ids(&affected, revision);
        }
        let (group, title) = self.group_for_target(&ids[0]);
        let name = camel_case(kind);
        self.push_step(
            revision,
            sequence,
            kind,
            action,
            affected.clone(),
            affected,
            group,
            title,
            StepOp::ScriptStep { params },
            &format!("bk{name}Spec"),
            format!("bkRun{name}"),
        );
    }

    fn emit_edit(&mut self, revision: &str, sequence: u64, kind: &str, edit: ParsedEdit) {
        let mut reads = vec![edit.target.clone()];
        if let Some(operand) = &edit.operand {
            reads.push(operand.clone());
        }
        if let Err((blockers, parts)) = self.check_reads(&reads) {
            self.add_omitted(
                revision,
                sequence,
                kind,
                Some(edit.action.clone()),
                "dependency_blocked",
                "Edit depends on part state that is missing or tainted by an unknown/omitted operation.".to_string(),
                blockers.into_iter().collect(),
                parts,
            );
            self.taint_ids(std::slice::from_ref(&edit.target), revision);
            return;
        }
        for part_id in &reads {
            if let Some(entry) = self.known_parts.get(part_id) {
                if entry.kind != "MESH" {
                    self.add_omitted(
                        revision,
                        sequence,
                        kind,
                        Some(edit.action.clone()),
                        "invalid_target",
                        format!(
                            "Edit target/operand {part_id} is {}, not a MESH part.",
                            entry.kind
                        ),
                        Vec::new(),
                        vec![part_id.clone()],
                    );
                    return;
                }
            }
        }
        let (group_key, group_title) = self.group_for_target(&edit.target);
        let target_part = part_camel_for_id(&edit.target);
        self.push_step(
            revision,
            sequence,
            kind,
            Some(edit.action.clone()),
            reads,
            vec![edit.target.clone()],
            group_key,
            group_title,
            StepOp::Edit {
                params: edit.params,
            },
            "bkEditSpec",
            format!("bkEdit{target_part}"),
        );
    }

    fn emit_label(&mut self, revision: &str, sequence: u64, kind: &str, label: ParsedLabel) {
        let mut resolved = BTreeMap::new();
        let mut unresolved = Vec::new();
        let mut untrusted = Vec::new();
        for (key, value) in label.labels {
            let target = if self.known_parts.contains_key(&key) {
                Some(key.clone())
            } else if let Some(candidate) = self.known_names.get(&key).cloned() {
                if !self.untrusted_name_sources.is_empty() {
                    untrusted.push((key, candidate));
                    continue;
                }
                Some(candidate)
            } else {
                None
            };
            match target {
                Some(id) => {
                    if let Some(previous) = resolved.get(&id) {
                        if previous != &value {
                            self.add_omitted(
                                revision,
                                sequence,
                                kind,
                                Some("label".to_string()),
                                "ambiguous_label_target",
                                format!("Label keys resolve to {id} with conflicting values."),
                                Vec::new(),
                                vec![id],
                            );
                            return;
                        }
                    } else {
                        resolved.insert(id, value);
                    }
                }
                None => unresolved.push(key),
            }
        }
        if !untrusted.is_empty() {
            let keys: Vec<String> = untrusted.iter().map(|(key, _)| key.clone()).collect();
            let mapping: Vec<String> = untrusted
                .iter()
                .map(|(key, id)| format!("{key} -> {id}"))
                .collect();
            let sources: Vec<String> = self.untrusted_name_sources.iter().cloned().collect();
            self.add_omitted(
                revision,
                sequence,
                kind,
                Some("label".to_string()),
                "untrusted_label_name",
                format!(
                    "Label targets [{}] rely on object-name lookup after untrusted name source(s) [{}]; codegen cannot prove name resolution from emitted steps, so the whole label revision is omitted. Exact known bk_id targets remain allowed.",
                    mapping.join(", "),
                    sources.join(", ")
                ),
                sources,
                keys,
            );
            return;
        }
        if !unresolved.is_empty() {
            self.add_omitted(
                revision,
                sequence,
                kind,
                Some("label".to_string()),
                "unresolved_label_target",
                format!(
                    "Label targets [{}] are not created by emitted steps; codegen does not guess mappings from inspection.",
                    unresolved.join(", ")
                ),
                Vec::new(),
                unresolved,
            );
            return;
        }
        let target_ids: Vec<String> = resolved.keys().cloned().collect();
        if let Err((blockers, parts)) = self.check_reads(&target_ids) {
            self.add_omitted(
                revision,
                sequence,
                kind,
                Some("label".to_string()),
                "dependency_blocked",
                "Label targets are missing or tainted; label update skipped with the part."
                    .to_string(),
                blockers.into_iter().collect(),
                parts,
            );
            self.taint_ids(&target_ids, revision);
            return;
        }
        let group_source = if target_ids.len() == 1 {
            target_ids[0].clone()
        } else {
            String::new()
        };
        let (group_key, group_title) = if group_source.is_empty() {
            ("labels".to_string(), "Part labels".to_string())
        } else {
            self.group_for_target(&group_source)
        };
        let part_name = if group_source.is_empty() {
            "Labels".to_string()
        } else {
            part_camel_for_id(&group_source)
        };
        self.push_step(
            revision,
            sequence,
            kind,
            Some("label".to_string()),
            target_ids.clone(),
            target_ids,
            group_key,
            group_title,
            StepOp::Label { labels: resolved },
            "bkLabelSpec",
            format!("bkLabel{part_name}"),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn omit_unknown(
        &mut self,
        revision: &str,
        sequence: u64,
        kind: &str,
        action: Option<String>,
        reason_code: &str,
        reason: String,
        parts: Vec<String>,
    ) {
        self.add_omitted(
            revision,
            sequence,
            kind,
            action,
            reason_code,
            reason,
            Vec::new(),
            parts,
        );
        self.untrusted_name_sources.insert(revision.to_string());
        self.taint_all_existing(revision);
    }

    #[allow(clippy::too_many_arguments)]
    fn add_omitted(
        &mut self,
        revision: &str,
        sequence: u64,
        kind: &str,
        action: Option<String>,
        reason_code: &str,
        reason: String,
        blocked_by: Vec<String>,
        parts: Vec<String>,
    ) {
        self.omitted_revisions.push(revision.to_string());
        self.omitted.push(OmittedRevision {
            revision: revision.to_string(),
            sequence,
            kind: kind.to_string(),
            action,
            reason_code: reason_code.to_string(),
            reason,
            blocked_by,
            parts,
        });
    }

    fn taint_all_existing(&mut self, revision: &str) {
        for id in self.known_parts.keys() {
            self.taint_sources
                .entry(id.clone())
                .or_default()
                .insert(revision.to_string());
        }
    }

    fn taint_ids(&mut self, ids: &[String], revision: &str) {
        for id in ids {
            if self.known_parts.contains_key(id) {
                self.taint_sources
                    .entry(id.clone())
                    .or_default()
                    .insert(revision.to_string());
            }
        }
    }

    fn check_reads(&self, reads: &[String]) -> Result<(), (BTreeSet<String>, Vec<String>)> {
        let mut blockers = BTreeSet::new();
        let mut parts = Vec::new();
        for id in reads {
            match self.known_parts.get(id) {
                Some(_) => {
                    if let Some(sources) = self.taint_sources.get(id) {
                        if !sources.is_empty() {
                            blockers.extend(sources.iter().cloned());
                            parts.push(id.clone());
                        }
                    }
                }
                None => {
                    if self.omitted_revisions.is_empty() {
                        blockers.insert("unreplayed history start".to_string());
                    } else {
                        blockers.extend(self.omitted_revisions.iter().cloned());
                    }
                    parts.push(id.clone());
                }
            }
        }
        if blockers.is_empty() && parts.is_empty() {
            Ok(())
        } else {
            Err((blockers, parts))
        }
    }

    fn creator_conflicts(&self, identities: &PlanIdentities) -> Option<Vec<String>> {
        let mut conflicts = BTreeSet::new();
        for id in &identities.ids {
            if self.known_datablock_ids.contains(id) || self.taint_sources.contains_key(id) {
                conflicts.insert(id.clone());
            }
        }
        for object in &identities.objects {
            if self.known_parts.contains_key(&object.id) {
                conflicts.insert(object.id.clone());
            }
        }
        for (kind, planned, names) in [
            (
                "collection",
                &self.planned_collections,
                &identities.collection_names,
            ),
            ("object", &self.planned_objects, &identities.object_names),
            ("mesh", &self.planned_meshes, &identities.mesh_names),
            (
                "material",
                &self.planned_materials,
                &identities.material_names,
            ),
        ] {
            for name in names {
                if planned.contains(name) {
                    conflicts.insert(format!("{kind}:{name}"));
                }
            }
        }
        if conflicts.is_empty() {
            None
        } else {
            Some(conflicts.into_iter().collect())
        }
    }

    fn register_creator(&mut self, _revision: &str, identities: &PlanIdentities) {
        for id in &identities.ids {
            self.known_datablock_ids.insert(id.clone());
        }
        self.planned_collections
            .extend(identities.collection_names.iter().cloned());
        self.planned_objects
            .extend(identities.object_names.iter().cloned());
        self.planned_meshes
            .extend(identities.mesh_names.iter().cloned());
        self.planned_materials
            .extend(identities.material_names.iter().cloned());
        for object in &identities.objects {
            self.known_parts.insert(
                object.id.clone(),
                KnownPart {
                    kind: object.kind,
                    root: identities.objects[0].id.clone(),
                },
            );
            self.known_names
                .insert(object.name.clone(), object.id.clone());
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn allocate_param(
        &mut self,
        preferred: &str,
        kind: &str,
        unit: Option<&str>,
        min: Option<f64>,
        max: Option<f64>,
        choices: Vec<String>,
        default: Value,
        part: &str,
        revision: &str,
        operation: &str,
    ) -> String {
        let base = sanitize_ident(preferred);
        let mut name = base.clone();
        let mut suffix = 2;
        while self.used_param_names.contains(&name) {
            name = format!("{base}_{suffix}");
            suffix += 1;
        }
        self.used_param_names.insert(name.clone());
        self.parameters.push(ParameterSpec {
            name: name.clone(),
            kind: kind.to_string(),
            unit: unit.map(str::to_string),
            min,
            max,
            choices,
            default,
            part: part.to_string(),
            revision: revision.to_string(),
            operation: operation.to_string(),
        });
        name
    }

    fn group_for_target(&self, target: &str) -> (String, String) {
        if let Some(part) = target.strip_prefix("baku-kit/geometry/v1/object/") {
            return (
                format!("geometry:{part}"),
                format!("Part: {part} ({target})"),
            );
        }
        if let Some(suffix) = target.strip_prefix("baku-kit/chair/v1/object/") {
            if suffix.starts_with("seat.") {
                return ("chair:seat".to_string(), format!("Chair seat ({target})"));
            }
            if suffix.starts_with("leg.") || suffix.starts_with("stretcher.") {
                return ("chair:legs".to_string(), format!("Chair legs ({target})"));
            }
            return (
                "chair:backrest".to_string(),
                format!("Chair backrest ({target})"),
            );
        }
        let tail = target.rsplit('/').next().unwrap_or(target);
        (format!("part:{target}"), format!("Part: {tail} ({target})"))
    }

    #[allow(clippy::too_many_arguments)]
    fn push_step(
        &mut self,
        revision: &str,
        sequence: u64,
        kind: &str,
        action: Option<String>,
        reads: Vec<String>,
        writes: Vec<String>,
        group_key: String,
        group_title: String,
        op: StepOp,
        spec_prefix: &str,
        func_prefix: String,
    ) {
        let ordinal = format!("{:04}", self.steps.len() + 1);
        let spec_function = format!("{spec_prefix}_{ordinal}");
        let function = format!("{func_prefix}_{ordinal}");
        let state_key = format!("step_{ordinal}");
        let step_index = self.steps.len();
        let group_index = match self.groups.iter().position(|group| group.key == group_key) {
            Some(index) => index,
            None => {
                self.groups.push(Group {
                    key: group_key,
                    title: group_title,
                    steps: Vec::new(),
                });
                self.groups.len() - 1
            }
        };
        self.groups[group_index].steps.push(step_index);
        let reads: Vec<String> = reads
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let writes: Vec<String> = writes
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        self.steps.push(PlannedStep {
            revision: revision.to_string(),
            sequence,
            kind: kind.to_string(),
            action,
            reads,
            writes,
            function,
            spec_function,
            state_key,
            ordinal,
            op,
        });
    }
}

fn is_whitelisted_kind(kind: &str) -> bool {
    matches!(
        kind,
        "baseline"
            | "import"
            | "chair"
            | "backrest"
            | "edit"
            | "label"
            | "geometry"
            | "motion"
            | "material"
            | "rig"
            | "keyframe"
    )
}

fn record_gap_entries(record: &RevisionRecord) -> Vec<(String, Option<String>)> {
    let value = serde_json::to_value(&record.gaps).unwrap_or(Value::Null);
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| match item {
            Value::Null => None,
            Value::String(kind) => Some((kind.clone(), None)),
            Value::Object(object) => Some((
                object
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string(),
                object
                    .get("detail")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            )),
            other => Some((other.to_string(), None)),
        })
        .collect()
}

fn operation_action(kind: &str, params: &Value) -> Option<String> {
    match kind {
        "geometry" | "material" => params.get("op").and_then(Value::as_str).map(str::to_string),
        "edit" | "label" | "import" | "rig" | "keyframe" => params
            .get("action")
            .and_then(Value::as_str)
            .map(str::to_string),
        _ => None,
    }
}

fn check_version(operation: &Value) -> Result<(), OpError> {
    match operation.get("version").and_then(Value::as_i64) {
        Some(1) => Ok(()),
        Some(other) => Err(OpError::UnsupportedVersion(other.to_string())),
        None => Err(OpError::UnsupportedVersion("missing".to_string())),
    }
}

fn geometry_part_id(params: &Value) -> Option<String> {
    let part = params.get("part").and_then(Value::as_str)?;
    Some(format!("{GEOMETRY_ID_BASE}/object/{part}"))
}

fn inferred_parts(kind: &str, params: &Value) -> Vec<String> {
    if matches!(kind, "rig" | "keyframe") {
        return [
            &params["rig"],
            &params["target"],
            &params["mesh"],
            &params["gaze"]["target"],
            &params["name"],
        ]
        .into_iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    }
    if kind == "geometry" {
        return geometry_part_id(params).into_iter().collect();
    }
    if kind == "motion" {
        return params["tracks"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|t| {
                std::iter::once(&t["part"]).chain(t["followers"].as_array().into_iter().flatten())
            })
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
    }
    params
        .get(if kind == "material" { "part" } else { "target" })
        .and_then(Value::as_str)
        .map(|target| vec![target.to_string()])
        .unwrap_or_default()
}

fn sanitize_ident(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    let mut out = out.trim_matches('_').to_string();
    if out.is_empty() {
        out.push('p');
    }
    if out.as_bytes()[0].is_ascii_digit() {
        out = format!("p_{out}");
    }
    out
}

fn camel_case(raw: &str) -> String {
    let mut out = String::new();
    let mut upper = true;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            if upper {
                out.push(ch.to_ascii_uppercase());
                upper = false;
            } else {
                out.push(ch);
            }
        } else {
            upper = true;
        }
    }
    if out.is_empty() {
        out.push_str("Part");
    }
    if out.as_bytes()[0].is_ascii_digit() {
        out = format!("Part{out}");
    }
    out
}

fn chair_identities(params: &ChairParams) -> PlanIdentities {
    let leg_inventory: Vec<(&str, &str)> = if params.leg_style == "sled" {
        vec![
            ("BK_Chair_Leg_Rail_L", "leg.rail_l"),
            ("BK_Chair_Leg_Rail_R", "leg.rail_r"),
            ("BK_Chair_Leg_Crossbar_F", "leg.crossbar_f"),
            ("BK_Chair_Leg_Crossbar_R", "leg.crossbar_r"),
        ]
    } else {
        vec![
            ("BK_Chair_Leg_FL", "leg.fl"),
            ("BK_Chair_Leg_FR", "leg.fr"),
            ("BK_Chair_Leg_RL", "leg.rl"),
            ("BK_Chair_Leg_RR", "leg.rr"),
            ("BK_Chair_Stretcher_L", "stretcher.l"),
            ("BK_Chair_Stretcher_R", "stretcher.r"),
        ]
    };
    let mut base_parts: Vec<(&str, &str)> = vec![
        ("BK_Chair_Seat_Cushion", "seat.cushion"),
        ("BK_Chair_Seat_Apron", "seat.apron"),
        ("BK_Chair_Backrest_Shell", "backrest.shell"),
        ("BK_Chair_Backrest_Frame", "backrest.frame"),
    ];
    base_parts.extend(leg_inventory);
    let collection_id = format!("{CHAIR_ID_BASE}/collection/chair");
    let root_id = format!("{CHAIR_ID_BASE}/object/root");
    let pivot_id = format!("{CHAIR_ID_BASE}/object/backrest.pivot");
    let mut object_names = vec![
        "BK_Chair_Root".to_string(),
        "BK_Chair_Backrest_Pivot".to_string(),
    ];
    let mut mesh_names = Vec::new();
    let mut ids = vec![collection_id, root_id.clone(), pivot_id.clone()];
    let mut objects = vec![
        ObjectIdentity {
            id: root_id,
            name: "BK_Chair_Root".to_string(),
            kind: "EMPTY",
        },
        ObjectIdentity {
            id: pivot_id,
            name: "BK_Chair_Backrest_Pivot".to_string(),
            kind: "EMPTY",
        },
    ];
    for (name, suffix) in &base_parts {
        object_names.push((*name).to_string());
        mesh_names.push(format!("{name}_Mesh"));
        ids.push(format!("{CHAIR_ID_BASE}/object/{suffix}"));
        ids.push(format!("{CHAIR_ID_BASE}/mesh/{suffix}"));
        objects.push(ObjectIdentity {
            id: format!("{CHAIR_ID_BASE}/object/{suffix}"),
            name: (*name).to_string(),
            kind: "MESH",
        });
    }
    let material_prefix = match params.material.as_str() {
        "metal" => "Metal",
        "solid" => "Solid",
        _ => "Wood",
    };
    let material_suffix = material_prefix.to_ascii_lowercase();
    let mut material_names = Vec::new();
    for key in ["Frame", "Upholstery", "Hardware"] {
        material_names.push(format!("BK_Chair_{material_prefix}_{key}"));
        ids.push(format!(
            "{CHAIR_ID_BASE}/material/{material_suffix}_{}",
            key.to_ascii_lowercase()
        ));
    }
    PlanIdentities {
        collection_names: vec!["BK_Chair".to_string()],
        object_names,
        mesh_names,
        material_names,
        ids,
        objects,
    }
}

fn geometry_identities(part: &str) -> PlanIdentities {
    PlanIdentities {
        collection_names: vec![format!("BK_Geometry_{part}")],
        object_names: vec![
            format!("BK_Geometry_{part}_Root"),
            format!("BK_Geometry_{part}"),
        ],
        mesh_names: vec![format!("BK_Geometry_{part}_Mesh")],
        material_names: Vec::new(),
        ids: vec![
            format!("{GEOMETRY_ID_BASE}/collection/{part}"),
            format!("{GEOMETRY_ID_BASE}/root/{part}"),
            format!("{GEOMETRY_ID_BASE}/object/{part}"),
            format!("{GEOMETRY_ID_BASE}/mesh/{part}"),
        ],
        objects: vec![
            ObjectIdentity {
                id: format!("{GEOMETRY_ID_BASE}/root/{part}"),
                name: format!("BK_Geometry_{part}_Root"),
                kind: "EMPTY",
            },
            ObjectIdentity {
                id: format!("{GEOMETRY_ID_BASE}/object/{part}"),
                name: format!("BK_Geometry_{part}"),
                kind: "MESH",
            },
        ],
    }
}

fn part_camel_for_id(id: &str) -> String {
    if let Some(part) = id.strip_prefix("baku-kit/geometry/v1/object/") {
        return camel_case(part);
    }
    if let Some(suffix) = id.strip_prefix("baku-kit/chair/v1/object/") {
        return camel_case(suffix);
    }
    let tail = id.rsplit('/').next().unwrap_or(id);
    camel_case(tail)
}

// ---------------------------------------------------------------------------
// Psychoscript rendering
// ---------------------------------------------------------------------------

fn strip_entry_return(source: &str, module: &str) -> String {
    let trimmed = source.trim_end();
    let line_start = trimmed.rfind('\n').map(|index| index + 1).unwrap_or(0);
    let last = trimmed[line_start..].trim();
    assert!(
        last.starts_with("return "),
        "{module} must end with a top-level return entry to isolate"
    );
    let mut body = trimmed[..line_start].to_string();
    body.push('\n');
    body
}

fn impl_block(name: &str, body: &str, prelude: &str, exports: &str) -> String {
    format!(
        "const {name} = (function () {{\n\"use strict\";\n{prelude}{body}  return {{ {exports} }};\n}})();\n"
    )
}

fn js_prop_key(key: &str) -> String {
    let valid = !key.is_empty()
        && key
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$')
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$');
    if valid {
        key.to_string()
    } else {
        serde_json::to_string(key).unwrap_or_else(|_| format!("\"{}\"", key.replace('"', "\\\"")))
    }
}

fn js_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| format!("\"{}\"", value.replace('"', "\\\"")))
}

fn js_value(value: &Value, indent: usize) -> String {
    let pad = " ".repeat(indent);
    let child_pad = " ".repeat(indent + 2);
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(value) => value.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => js_string(text),
        Value::Array(items) => {
            if items.is_empty() {
                return "[]".to_string();
            }
            if items
                .iter()
                .all(|item| !matches!(item, Value::Array(_) | Value::Object(_)))
            {
                let inner: Vec<String> = items.iter().map(|item| js_value(item, indent)).collect();
                return format!("[{}]", inner.join(", "));
            }
            let mut out = String::from("[\n");
            for item in items {
                out.push_str(&child_pad);
                out.push_str(&js_value(item, indent + 2));
                out.push_str(",\n");
            }
            out.push_str(&pad);
            out.push(']');
            out
        }
        Value::Object(map) => {
            if map.is_empty() {
                return "{}".to_string();
            }
            let mut out = String::from("{\n");
            for (key, item) in map {
                out.push_str(&child_pad);
                out.push_str(&js_prop_key(key));
                out.push_str(": ");
                out.push_str(&js_value(item, indent + 2));
                out.push_str(",\n");
            }
            out.push_str(&pad);
            out.push('}');
            out
        }
    }
}

fn js_return_literal(value: &Value, indent: usize) -> String {
    let pad = " ".repeat(indent);
    format!("{pad}return {};\n", js_value(value, indent))
}

fn render_script(
    planner: &Planner,
    session: Option<&str>,
    tip: Option<&str>,
    branch: Option<&str>,
    tip_branch: Option<&str>,
    empty_start: bool,
) -> String {
    let mut out = String::new();
    let has_chair = planner
        .steps
        .iter()
        .any(|step| matches!(step.op, StepOp::Chair { .. }));
    let has_geometry = planner
        .steps
        .iter()
        .any(|step| matches!(step.op, StepOp::Geometry { .. }));
    let has_backrest = planner
        .steps
        .iter()
        .any(|step| matches!(step.op, StepOp::Backrest { .. }));
    let has_edit = planner
        .steps
        .iter()
        .any(|step| matches!(step.op, StepOp::Edit { .. }));
    let has_label = planner
        .steps
        .iter()
        .any(|step| matches!(step.op, StepOp::Label { .. }));

    let complete = empty_start && !planner.steps.is_empty() && planner.omitted.is_empty();
    let status = if complete { "complete" } else { "partial" };
    let session_text = session.unwrap_or("unknown");
    let tip_text = tip.unwrap_or("unknown");
    let branch_text = branch.unwrap_or("unknown");
    let tip_branch_text = tip_branch.unwrap_or("unknown");

    writeln!(out, "\"use strict\";\n").unwrap();
    writeln!(
        out,
        "// Generated by bk codegen (script schema {SCRIPT_SCHEMA})."
    )
    .unwrap();
    writeln!(out, "// Required runtime: Baku {EXPECTED_BA_VERSION}").unwrap();
    writeln!(out, "// Source session: {session_text}").unwrap();
    writeln!(out, "// Tip: {tip_text} (tip branch: {tip_branch_text})").unwrap();
    writeln!(out, "// Selected branch: {branch_text}").unwrap();
    writeln!(
        out,
        "// Status: {status} (complete={complete}, empty_start={empty_start}); emitted steps: {}; omitted revisions: {}",
        planner.steps.len(),
        planner.omitted.len()
    )
    .unwrap();
    writeln!(out, "// Units: metres; axes: +Z up, +X width, front -Y.").unwrap();
    writeln!(
        out,
        "// Trusted standalone Psychoscript: self-contained, works outside the repository and with an old BK_HOME."
    )
    .unwrap();
    writeln!(
        out,
        "// `bk run file.js --set name=value` overrides parameters for one run without editing this file."
    )
    .unwrap();
    writeln!(
        out,
        "// Running a handwritten or generated script is trusted execution. Direct native Psychoscript execution bypasses Baku Kit history; `bk run` records the run in the current live session as a non-replayable `script` revision (`recorded:false`, native gap). Use a fresh session for reconstruction."
    )
    .unwrap();
    let mut unit_contract = BTreeMap::new();
    for parameter in &planner.parameters {
        let dimension = match (parameter.kind.as_str(), parameter.unit.as_deref()) {
            ("number" | "integer", Some("meters")) => "length",
            ("number" | "integer", Some("degrees")) => "angle",
            _ => "unitless",
        };
        unit_contract.insert(parameter.name.clone(), dimension.to_string());
    }
    writeln!(
        out,
        "{UNIT_CONTRACT_PREFIX} {}",
        serde_json::to_string(&unit_contract).unwrap()
    )
    .unwrap();
    writeln!(out).unwrap();

    writeln!(
        out,
        "// Parameters and defaults (edit here; override one run with --set name=value):"
    )
    .unwrap();
    if planner.parameters.is_empty() {
        writeln!(out, "//   (no overridable parameters)").unwrap();
    } else {
        for parameter in &planner.parameters {
            let mut details = parameter.kind.clone();
            if let Some(unit) = &parameter.unit {
                write!(details, " in {unit}").unwrap();
            }
            if !parameter.choices.is_empty() {
                write!(details, ", choices: {}", parameter.choices.join(", ")).unwrap();
            }
            if parameter.min.is_some() || parameter.max.is_some() {
                match (parameter.min, parameter.max) {
                    (Some(min), Some(max)) => write!(details, ", range {min}..{max}").unwrap(),
                    (Some(min), None) => write!(details, ", >= {min}").unwrap(),
                    (None, Some(max)) => write!(details, ", <= {max}").unwrap(),
                    (None, None) => {}
                }
            }
            writeln!(out, "//   {}: {details}", parameter.name).unwrap();
        }
    }
    writeln!(out, "const bkDefaults = {{").unwrap();
    for (index, parameter) in planner.parameters.iter().enumerate() {
        writeln!(
            out,
            "  {}: {},",
            js_prop_key(&parameter.name),
            js_value(&parameter.default, 2)
        )
        .unwrap();
        let _ = index;
    }
    writeln!(out, "}};\n").unwrap();
    out.push_str(
        r#"const bkOverrides = (typeof params !== "undefined" && params !== null) ? params : {};
if (bkOverrides === null || typeof bkOverrides !== "object" || Array.isArray(bkOverrides)) {
  throw new Error("bk codegen: params overrides must be a JSON object");
}
function bkHasOwn(object, key) {
  return Object.prototype.hasOwnProperty.call(object, key);
}
function bkCheckOverrides() {
  const keys = Object.keys(bkOverrides);
  for (let i = 0; i < keys.length; i++) {
    if (!bkHasOwn(bkDefaults, keys[i])) {
      throw new Error("bk codegen: unknown --set parameter '" + keys[i] + "'");
    }
  }
}
function bkParam(name) {
  if (bkHasOwn(bkOverrides, name)) return bkOverrides[name];
  if (bkHasOwn(bkDefaults, name)) return bkDefaults[name];
  throw new Error("bk codegen: unknown parameter '" + name + "'");
}

"#,
    );

    writeln!(out, "// --- Hand-editable part functions ---").unwrap();
    for group in &planner.groups {
        writeln!(out, "\n// --- {} ---", group.title).unwrap();
        for &step_index in &group.steps {
            let step = &planner.steps[step_index];
            let action_text = step
                .action
                .as_deref()
                .map(|action| format!("{}/{action}", step.kind))
                .unwrap_or_else(|| step.kind.clone());
            writeln!(
                out,
                "// {} (seq {}): {action_text}",
                step.revision, step.sequence
            )
            .unwrap();
            writeln!(
                out,
                "// reads: {}",
                if step.reads.is_empty() {
                    "none".to_string()
                } else {
                    step.reads.join(", ")
                }
            )
            .unwrap();
            writeln!(
                out,
                "// writes: {}",
                if step.writes.is_empty() {
                    "none".to_string()
                } else {
                    step.writes.join(", ")
                }
            )
            .unwrap();
            render_step_functions(&mut out, step);
            writeln!(out).unwrap();
        }
    }

    out.push_str("// --- Runtime helpers ---\n");
    out.push_str(RUNTIME_REGISTRY_JS);
    if has_chair {
        out.push_str(RUNTIME_CHAIR_JS);
    }
    if has_geometry {
        out.push_str(RUNTIME_GEOMETRY_JS);
    }
    if has_backrest {
        out.push_str(RUNTIME_BACKREST_JS);
    }
    if has_edit {
        out.push_str(RUNTIME_EDIT_JS);
    }
    if has_label {
        out.push_str(RUNTIME_LABEL_JS);
    }
    if planner
        .steps
        .iter()
        .any(|step| matches!(step.op, StepOp::ScriptStep { .. }))
    {
        out.push_str(r#"
async function bkRunScriptStep(run, revision, spec) {
  const report = await run(spec);
  if (!report || report.ok !== true) {
    const error = report?.error || {};
    throw new Error("bk codegen: revision " + revision + " failed: " + (error.code || "ERROR") + ": " + (error.message || "missing result"));
  }
  return report;
}
"#);
    }

    out.push_str(
        "\n// --- Shared implementations (each embedded once; top-level return isolated) ---\n",
    );
    for (kind, source) in [
        ("material", MATERIAL_JS),
        ("motion", MOTION_JS),
        ("rig", RIG_JS),
        ("keyframe", KEYFRAME_JS),
    ] {
        if planner.steps.iter().any(|step| step.kind == kind) {
            writeln!(
                out,
                "\n// {kind}.js\nfunction bkImpl{}(params) {{",
                camel_case(kind)
            )
            .unwrap();
            for line in source.lines() {
                writeln!(out, "  {line}").unwrap();
            }
            writeln!(out, "}}").unwrap();
        }
    }
    if has_chair {
        writeln!(
            out,
            "\n// chair.js\n{}",
            impl_block(
                "bkImplChair",
                &strip_entry_return(CHAIR_JS, "chair.js"),
                "",
                "build: bkBuild, resolve: bkResolveParams, checkCollisions: bkCheckCollisions, materialDefinitions: bkMaterialDefinitions"
            )
        )
        .unwrap();
    }
    if has_backrest {
        writeln!(
            out,
            "\n// backrest.js\n{}",
            impl_block(
                "bkImplBackrest",
                &strip_entry_return(BACKREST_JS, "backrest.js"),
                "",
                "edit: bkEdit"
            )
        )
        .unwrap();
    }
    if has_geometry {
        writeln!(
            out,
            "\n// geometry.js\n{}",
            impl_block(
                "bkImplGeometry",
                &strip_entry_return(GEOMETRY_JS, "geometry.js"),
                "",
                "plan: bkPlanGeometry, preflight: bkPreflightGeometry, commit: bkCommitGeometryPlan, run: bkRunGeometry"
            )
        )
        .unwrap();
    }
    if has_edit {
        writeln!(
            out,
            "\n// edit.js\n{}",
            impl_block(
                "bkImplEdit",
                &strip_entry_return(EDIT_JS, "edit.js"),
                "let params = null;\n",
                "run: async function (input) { params = input; return await run(); }, validateSelection: validateSelection, validateTransform: validateTransform, validateBevel: validateBevel, validateExtrude: validateExtrude, validateMirror: validateMirror, checkKeys: checkKeys, allowedKeys: ALLOWED_KEYS"
            )
        )
        .unwrap();
    }

    writeln!(
        out,
        "\n// --- Preflight (scene-dependent checks run at each step) ---"
    )
    .unwrap();
    render_preflight(&mut out, planner);
    writeln!(out, "\n// --- Recorded call order ---").unwrap();
    render_main(&mut out, planner);
    out.push_str("\nreturn await bkMain();\n");
    out
}

fn render_step_functions(out: &mut String, step: &PlannedStep) {
    match &step.op {
        StepOp::Chair { fields } => {
            writeln!(out, "function {}() {{", step.spec_function).unwrap();
            writeln!(out, "  return {{").unwrap();
            for (key, parameter) in fields {
                writeln!(
                    out,
                    "    {}: bkParam({}),",
                    js_prop_key(key),
                    js_string(parameter)
                )
                .unwrap();
            }
            writeln!(out, "  }};").unwrap();
            writeln!(out, "}}").unwrap();
            writeln!(out, "function {}(spec) {{", step.function).unwrap();
            writeln!(
                out,
                "  return bkBuildChairStep({}, spec);",
                js_string(&step.revision)
            )
            .unwrap();
            writeln!(out, "}}").unwrap();
        }
        StepOp::Geometry { op, fields } => {
            writeln!(out, "function {}() {{", step.spec_function).unwrap();
            writeln!(out, "  return {{").unwrap();
            writeln!(out, "    op: {},", js_string(&op.op)).unwrap();
            writeln!(out, "    part: {},", js_string(&op.part)).unwrap();
            for (key, parameter) in fields {
                writeln!(
                    out,
                    "    {}: bkParam({}),",
                    js_prop_key(key),
                    js_string(parameter)
                )
                .unwrap();
            }
            writeln!(out, "  }};").unwrap();
            writeln!(out, "}}").unwrap();
            writeln!(out, "function {}(plan) {{", step.function).unwrap();
            writeln!(
                out,
                "  return bkCommitGeometryStep({}, plan);",
                js_string(&step.revision)
            )
            .unwrap();
            writeln!(out, "}}").unwrap();
        }
        StepOp::Backrest { param_name } => {
            writeln!(out, "function {}() {{", step.spec_function).unwrap();
            writeln!(out, "  return {{").unwrap();
            writeln!(
                out,
                "    backrest_angle: bkParam({}),",
                js_string(param_name)
            )
            .unwrap();
            writeln!(out, "  }};").unwrap();
            writeln!(out, "}}").unwrap();
            writeln!(out, "function {}(spec) {{", step.function).unwrap();
            writeln!(
                out,
                "  return bkSetBackrestStep({}, spec);",
                js_string(&step.revision)
            )
            .unwrap();
            writeln!(out, "}}").unwrap();
        }
        StepOp::Edit { params } | StepOp::ScriptStep { params } => {
            writeln!(out, "function {}() {{", step.spec_function).unwrap();
            out.push_str(&js_return_literal(params, 2));
            writeln!(out, "}}").unwrap();
            writeln!(out, "async function {}(spec) {{", step.function).unwrap();
            let revision = js_string(&step.revision);
            if matches!(step.op, StepOp::Edit { .. }) {
                writeln!(out, "  return await bkRunEditStep({revision}, spec);").unwrap();
            } else {
                writeln!(
                    out,
                    "  return await bkRunScriptStep(bkImpl{}, {revision}, spec);",
                    camel_case(&step.kind)
                )
                .unwrap();
            }
            writeln!(out, "}}").unwrap();
        }
        StepOp::Label { labels } => {
            writeln!(out, "function {}() {{", step.spec_function).unwrap();
            writeln!(out, "  return {{").unwrap();
            for (target, label) in labels {
                writeln!(out, "    {}: {},", js_prop_key(target), js_string(label)).unwrap();
            }
            writeln!(out, "  }};").unwrap();
            writeln!(out, "}}").unwrap();
            writeln!(out, "function {}(labels) {{", step.function).unwrap();
            writeln!(
                out,
                "  return bkApplyLabels({}, labels);",
                js_string(&step.revision)
            )
            .unwrap();
            writeln!(out, "}}").unwrap();
        }
    }
}

fn render_preflight(out: &mut String, planner: &Planner) {
    let has_geometry = planner
        .steps
        .iter()
        .any(|step| matches!(step.op, StepOp::Geometry { .. }));
    writeln!(out, "function bkPreflight() {{").unwrap();
    writeln!(out, "  bkCheckOverrides();").unwrap();
    writeln!(out, "  const registry = bkNewRegistry();").unwrap();
    writeln!(out, "  const state = {{}};").unwrap();
    for step in &planner.steps {
        writeln!(
            out,
            "  const spec_{} = {}();",
            step.ordinal, step.spec_function
        )
        .unwrap();
    }
    let mut geometry_indices = Vec::new();
    for (index, step) in planner.steps.iter().enumerate() {
        if matches!(step.op, StepOp::Geometry { .. }) {
            geometry_indices.push((index, step.ordinal.clone()));
        }
    }
    if has_geometry {
        let raw: Vec<String> = geometry_indices
            .iter()
            .map(|(_, ordinal)| format!("spec_{ordinal}"))
            .collect();
        writeln!(
            out,
            "  const geometryPreflight = bkImplGeometry.preflight([{}]);",
            raw.join(", ")
        )
        .unwrap();
        writeln!(
            out,
            "  if (!geometryPreflight || geometryPreflight.ok !== true) {{"
        )
        .unwrap();
        writeln!(out, "    const err = (geometryPreflight && geometryPreflight.error) ? geometryPreflight.error : {{}};").unwrap();
        writeln!(out, "    throw new Error(\"bk codegen: geometry preflight failed: \" + (err.code || \"ERROR\") + \": \" + (err.message || \"unknown error\") + (err.hint ? \" (\" + err.hint + \")\" : \"\"));").unwrap();
        writeln!(out, "  }}").unwrap();
    }
    let mut geometry_cursor = 0usize;
    for step in &planner.steps {
        match &step.op {
            StepOp::Chair { .. } => {
                writeln!(
                    out,
                    "  const chairPlan_{} = bkPlanChair(spec_{}, {});",
                    step.ordinal,
                    step.ordinal,
                    js_string(&step.revision)
                )
                .unwrap();
                writeln!(
                    out,
                    "  bkRegisterPlan(registry, {}, chairPlan_{}.info);",
                    js_string(&step.revision),
                    step.ordinal
                )
                .unwrap();
                writeln!(
                    out,
                    "  state.{} = chairPlan_{}.params;",
                    step.state_key, step.ordinal
                )
                .unwrap();
            }
            StepOp::Geometry { .. } => {
                writeln!(
                    out,
                    "  const geometryPlan_{} = geometryPreflight.plans[{}];",
                    step.ordinal, geometry_cursor
                )
                .unwrap();
                writeln!(
                    out,
                    "  bkRegisterGeometryPlan(registry, {}, geometryPlan_{});",
                    js_string(&step.revision),
                    step.ordinal
                )
                .unwrap();
                writeln!(
                    out,
                    "  state.{} = geometryPlan_{};",
                    step.state_key, step.ordinal
                )
                .unwrap();
                geometry_cursor += 1;
            }
            StepOp::Backrest { .. } => {
                writeln!(
                    out,
                    "  bkValidateBackrestSpec(spec_{}, {});",
                    step.ordinal,
                    js_string(&step.revision)
                )
                .unwrap();
                writeln!(
                    out,
                    "  bkRequireAvailable(registry, [{}, {}, {}, {}], \"backrest reference\", {});",
                    js_string(&format!("{CHAIR_ID_BASE}/object/root")),
                    js_string(&format!("{CHAIR_ID_BASE}/object/backrest.pivot")),
                    js_string(&format!("{CHAIR_ID_BASE}/object/backrest.shell")),
                    js_string(&format!("{CHAIR_ID_BASE}/object/backrest.frame")),
                    js_string(&step.revision)
                )
                .unwrap();
                writeln!(out, "  state.{} = spec_{};", step.state_key, step.ordinal).unwrap();
            }
            StepOp::ScriptStep { .. } => {
                let spec = format!("spec_{}", step.ordinal);
                let revision = js_string(&step.revision);
                if step.kind == "motion" {
                    writeln!(out, "  for (const track of {spec}.tracks) bkRequireAvailable(registry, [track.part, ...(track.followers || [])], \"motion part\", {revision});").unwrap();
                } else if step.kind == "rig" && step.reads.is_empty() {
                    writeln!(
                        out,
                        "  {{ const name = {spec}.name ?? 'ArmRig', id = '{RIG_ID_BASE}/' + name;"
                    )
                    .unwrap();
                    writeln!(out, "    bkRegisterPlan(registry, {revision}, {{ collectionNames: [], objectNames: [name], meshNames: [], materialNames: [], ids: [id], objects: [{{ id, name, type: 'ARMATURE' }}] }}); }}").unwrap();
                } else if matches!(step.kind.as_str(), "rig" | "keyframe") {
                    writeln!(out, "  bkResolveAvailable(registry, {spec}.rig ?? {spec}.target ?? {}, \"animation target\", {revision});",js_string(&step.reads[0])).unwrap();
                } else {
                    writeln!(out, "  bkResolveAvailable(registry, {spec}.part, \"material part\", {revision});").unwrap();
                }
                writeln!(out, "  state.{} = {spec};", step.state_key).unwrap();
            }
            StepOp::Edit { .. } => {
                writeln!(
                    out,
                    "  bkValidateEditSpec(registry, spec_{}, {});",
                    step.ordinal,
                    js_string(&step.revision)
                )
                .unwrap();
                writeln!(out, "  state.{} = spec_{};", step.state_key, step.ordinal).unwrap();
            }
            StepOp::Label { .. } => {
                writeln!(
                    out,
                    "  bkValidateLabelSpec(registry, spec_{}, {});",
                    step.ordinal,
                    js_string(&step.revision)
                )
                .unwrap();
                writeln!(out, "  state.{} = spec_{};", step.state_key, step.ordinal).unwrap();
            }
        }
    }
    writeln!(out, "  return state;").unwrap();
    writeln!(out, "}}").unwrap();
}

fn render_main(out: &mut String, planner: &Planner) {
    writeln!(out, "async function bkMain() {{").unwrap();
    writeln!(out, "  const state = bkPreflight();").unwrap();
    writeln!(out, "  const results = [];").unwrap();
    for step in &planner.steps {
        writeln!(
            out,
            "  results.push(await {}(state.{}));",
            step.function, step.state_key
        )
        .unwrap();
    }
    writeln!(
        out,
        "  return {{ ok: true, generated: true, changed: true, steps: results.length }};"
    )
    .unwrap();
    writeln!(out, "}}").unwrap();
}

const RUNTIME_REGISTRY_JS: &str = r#"
function bkNewRegistry() {
  const registry = {
    ids: new Map(),
    plannedIds: new Set(),
    plannedCollections: new Set(),
    plannedObjects: new Set(),
    plannedMeshes: new Set(),
    plannedMaterials: new Set()
  };
  for (const ob of D.objects.values()) {
    const raw = ob["bk_id"];
    if (typeof raw !== "string" || raw.length === 0) continue;
    const prior = registry.ids.get(raw);
    if (prior) {
      prior.duplicate = true;
    } else {
      registry.ids.set(raw, { type: ob.type, name: ob.name, duplicate: false, planned: false });
    }
  }
  return registry;
}
function bkCheckPlannedNames(set, kind, names, label) {
  for (const name of names) {
    if (set.has(name)) {
      throw new Error("bk codegen: planned " + kind + " name collision for " + JSON.stringify(name) + " at " + label);
    }
    set.add(name);
  }
}
function bkRegisterPlan(registry, label, info) {
  bkCheckPlannedNames(registry.plannedCollections, "collection", info.collectionNames, label);
  bkCheckPlannedNames(registry.plannedObjects, "object", info.objectNames, label);
  bkCheckPlannedNames(registry.plannedMeshes, "mesh", info.meshNames, label);
  bkCheckPlannedNames(registry.plannedMaterials, "material", info.materialNames, label);
  for (const id of info.ids) {
    if (registry.plannedIds.has(id)) {
      throw new Error("bk codegen: planned bk_id collision for " + JSON.stringify(id) + " at " + label);
    }
    registry.plannedIds.add(id);
  }
  for (const item of info.objects) {
    const prior = registry.ids.get(item.id);
    if (prior) {
      throw new Error("bk codegen: object bk_id " + JSON.stringify(item.id) + " already exists on " + JSON.stringify(prior.name) + " at " + label);
    }
    registry.ids.set(item.id, { type: item.type, name: item.name, duplicate: false, planned: true });
  }
}
function bkResolveAvailable(registry, rawId, field, label) {
  if (typeof rawId !== "string" || rawId.length === 0) {
    throw new Error("bk codegen: " + label + " " + field + " must be a nonempty bk_id string");
  }
  const entry = registry.ids.get(rawId);
  if (!entry) {
    throw new Error("bk codegen: " + label + " " + field + " " + JSON.stringify(rawId) + " is not created by an emitted step or present in the scene");
  }
  if (entry.duplicate) {
    throw new Error("bk codegen: " + label + " " + field + " " + JSON.stringify(rawId) + " is duplicated in the scene");
  }
  return entry;
}
function bkRequireAvailable(registry, ids, field, label) {
  for (const id of ids) bkResolveAvailable(registry, id, field, label);
}
"#;

const RUNTIME_CHAIR_JS: &str = r#"
function bkPlanChair(rawSpec, label) {
  const p = bkImplChair.resolve(rawSpec);
  const legInventory = p.leg_style === "sled"
    ? [
        { name: "BK_Chair_Leg_Rail_L", suffix: "leg.rail_l" },
        { name: "BK_Chair_Leg_Rail_R", suffix: "leg.rail_r" },
        { name: "BK_Chair_Leg_Crossbar_F", suffix: "leg.crossbar_f" },
        { name: "BK_Chair_Leg_Crossbar_R", suffix: "leg.crossbar_r" }
      ]
    : [
        { name: "BK_Chair_Leg_FL", suffix: "leg.fl" },
        { name: "BK_Chair_Leg_FR", suffix: "leg.fr" },
        { name: "BK_Chair_Leg_RL", suffix: "leg.rl" },
        { name: "BK_Chair_Leg_RR", suffix: "leg.rr" },
        { name: "BK_Chair_Stretcher_L", suffix: "stretcher.l" },
        { name: "BK_Chair_Stretcher_R", suffix: "stretcher.r" }
      ];
  const baseParts = [
    { name: "BK_Chair_Seat_Cushion", suffix: "seat.cushion" },
    { name: "BK_Chair_Seat_Apron", suffix: "seat.apron" },
    { name: "BK_Chair_Backrest_Shell", suffix: "backrest.shell" },
    { name: "BK_Chair_Backrest_Frame", suffix: "backrest.frame" }
  ].concat(legInventory);
  const defs = bkImplChair.materialDefinitions(p.material);
  const objectNames = ["BK_Chair_Root", "BK_Chair_Backrest_Pivot"].concat(baseParts.map((part) => part.name));
  const meshNames = baseParts.map((part) => part.name + "_Mesh");
  const materialNames = defs.map((def) => def.name);
  const ids = [
    "baku-kit/chair/v1/collection/chair",
    "baku-kit/chair/v1/object/root",
    "baku-kit/chair/v1/object/backrest.pivot"
  ];
  for (const part of baseParts) {
    ids.push("baku-kit/chair/v1/object/" + part.suffix);
    ids.push("baku-kit/chair/v1/mesh/" + part.suffix);
  }
  for (const def of defs) ids.push("baku-kit/chair/v1/material/" + def.idSuffix);
  const plan = {
    collectionName: "BK_Chair",
    objectNames: objectNames,
    meshNames: meshNames,
    materialNames: materialNames,
    ids: ids
  };
  bkImplChair.checkCollisions(plan);
  const objects = [
    { id: "baku-kit/chair/v1/object/root", name: "BK_Chair_Root", type: "EMPTY" },
    { id: "baku-kit/chair/v1/object/backrest.pivot", name: "BK_Chair_Backrest_Pivot", type: "EMPTY" }
  ];
  for (const part of baseParts) {
    objects.push({ id: "baku-kit/chair/v1/object/" + part.suffix, name: part.name, type: "MESH" });
  }
  return {
    params: p,
    info: {
      collectionNames: ["BK_Chair"],
      objectNames: objectNames,
      meshNames: meshNames,
      materialNames: materialNames,
      ids: ids,
      objects: objects
    }
  };
}
function bkBuildChairStep(revision, spec) {
  const result = bkImplChair.build(spec);
  if (!result || result.ok !== true) {
    throw new Error("bk codegen: chair revision " + revision + " did not return ok=true");
  }
  return result;
}
"#;

const RUNTIME_GEOMETRY_JS: &str = r#"
function bkRegisterGeometryPlan(registry, label, plan) {
  bkRegisterPlan(registry, label, {
    collectionNames: [plan.names.collection],
    objectNames: [plan.names.root, plan.names.object],
    meshNames: [plan.names.mesh],
    materialNames: [],
    ids: [plan.ids.collection, plan.ids.root, plan.ids.object, plan.ids.mesh],
    objects: [
      { id: plan.ids.root, name: plan.names.root, type: "EMPTY" },
      { id: plan.ids.object, name: plan.names.object, type: "MESH" }
    ]
  });
}
function bkCommitGeometryStep(revision, plan) {
  const result = bkImplGeometry.commit(plan);
  if (!result || result.ok !== true) {
    throw new Error("bk codegen: geometry revision " + revision + " did not return ok=true");
  }
  return result;
}
"#;

const RUNTIME_BACKREST_JS: &str = r#"
function bkValidateBackrestSpec(spec, label) {
  if (spec === null || typeof spec !== "object" || Array.isArray(spec)) {
    throw new Error("bk codegen: " + label + " backrest params must be an object");
  }
  const keys = Object.keys(spec);
  for (const key of keys) {
    if (key !== "backrest_angle") {
      throw new Error("bk codegen: " + label + " unknown backrest parameter '" + key + "'");
    }
  }
  const angle = spec.backrest_angle;
  if (typeof angle !== "number" || !Number.isFinite(angle) || angle < 0 || angle > 30) {
    throw new Error("bk codegen: " + label + " backrest_angle must be a finite number in 0..30 degrees");
  }
}
function bkSetBackrestStep(revision, spec) {
  const result = bkImplBackrest.edit(spec);
  if (!result || result.ok !== true) {
    throw new Error("bk codegen: backrest revision " + revision + " did not return ok=true");
  }
  return result;
}
"#;

const RUNTIME_EDIT_JS: &str = r#"
function bkEditError(result, label, what) {
  if (result && result.error) {
    const err = result.error;
    throw new Error("bk codegen: " + label + " " + what + ": " + (err.code || "ERROR") + ": " + (err.message || "invalid") + (err.hint ? " (" + err.hint + ")" : ""));
  }
}
function bkValidateEditSpec(registry, spec, label) {
  if (spec === null || typeof spec !== "object" || Array.isArray(spec)) {
    throw new Error("bk codegen: " + label + " edit params must be an object");
  }
  const actions = ["transform", "bevel", "extrude", "mirror", "boolean"];
  const action = spec.action;
  if (actions.indexOf(action) === -1) {
    throw new Error("bk codegen: " + label + " unsupported edit action " + String(action));
  }
  const unknown = bkImplEdit.checkKeys(spec, bkImplEdit.allowedKeys[action], "top-level", "for action " + action);
  if (unknown) {
    throw new Error("bk codegen: " + label + " " + (unknown.code || "INVALID_PARAMS") + ": " + (unknown.message || "invalid edit parameter") + (unknown.hint ? " (" + unknown.hint + ")" : ""));
  }
  const target = bkResolveAvailable(registry, spec.target, "target", label);
  if (target.type !== "MESH") {
    throw new Error("bk codegen: " + label + " target " + JSON.stringify(spec.target) + " is " + target.type + ", not a MESH");
  }
  if (action === "boolean") {
    if (spec.selection !== undefined) {
      const selection = bkImplEdit.validateSelection(spec.selection);
      bkEditError(selection, label, "selection");
      if (selection.desc.by !== "part") {
        throw new Error("bk codegen: " + label + " boolean selection must be by part");
      }
    }
    if (typeof spec.operand !== "string" || spec.operand.length === 0) {
      throw new Error("bk codegen: " + label + " boolean operand must be a nonempty bk_id string");
    }
    if (spec.operand === spec.target) {
      throw new Error("bk codegen: " + label + " boolean operand must differ from target");
    }
    const operand = bkResolveAvailable(registry, spec.operand, "operand", label);
    if (operand.type !== "MESH") {
      throw new Error("bk codegen: " + label + " operand " + JSON.stringify(spec.operand) + " is " + operand.type + ", not a MESH");
    }
    if (["union", "difference", "intersect"].indexOf(spec.operation) === -1) {
      throw new Error("bk codegen: " + label + " boolean operation must be union, difference or intersect");
    }
    return;
  }
  if (action === "extrude") {
    if (spec.selection === undefined) {
      throw new Error("bk codegen: " + label + " extrude requires an explicit face selection");
    }
    const selection = bkImplEdit.validateSelection(spec.selection);
    bkEditError(selection, label, "selection");
    if (selection.desc.by === "part") {
      throw new Error("bk codegen: " + label + " extrude requires a face selection, not part");
    }
    bkEditError(bkImplEdit.validateExtrude(spec, spec.selection), label, "options");
    return;
  }
  if (spec.selection !== undefined) {
    const selection = bkImplEdit.validateSelection(spec.selection);
    bkEditError(selection, label, "selection");
  }
  if (action === "transform") {
    bkEditError(bkImplEdit.validateTransform(spec), label, "options");
  } else if (action === "bevel") {
    bkEditError(bkImplEdit.validateBevel(spec), label, "options");
  } else if (action === "mirror") {
    bkEditError(bkImplEdit.validateMirror(spec), label, "options");
  }
}
async function bkRunEditStep(revision, spec) {
  const report = await bkImplEdit.run(spec);
  if (!report || report.ok !== true) {
    const err = (report && report.error) ? report.error : {};
    throw new Error("bk codegen: edit revision " + revision + " failed: " + (err.code || "EDIT_FAILED") + ": " + (err.message || "edit returned failure"));
  }
  return report;
}
"#;

const RUNTIME_LABEL_JS: &str = r#"
function bkValidateLabelSpec(registry, labels, label) {
  if (labels === null || typeof labels !== "object" || Array.isArray(labels)) {
    throw new Error("bk codegen: " + label + " labels must be an object");
  }
  const keys = Object.keys(labels);
  if (keys.length === 0) {
    throw new Error("bk codegen: " + label + " labels cannot be empty");
  }
  for (const target of keys) {
    bkResolveAvailable(registry, target, "label target", label);
    if (typeof labels[target] !== "string") {
      throw new Error("bk codegen: " + label + " label for " + JSON.stringify(target) + " must be a string");
    }
  }
}
function bkApplyLabels(revision, labels) {
  const sceneObjects = [];
  for (const ob of C.scene.objects) sceneObjects.push(ob);
  for (const target of Object.keys(labels)) {
    const matches = [];
    for (const ob of sceneObjects) {
      if (typeof ob["bk_id"] === "string" && ob["bk_id"] === target) matches.push(ob);
    }
    if (matches.length !== 1) {
      throw new Error("bk codegen: label revision " + revision + " target " + JSON.stringify(target) + " matched " + matches.length + " scene objects");
    }
    matches[0]["bk_label"] = labels[target];
  }
  C.view_layer.update();
  return { ok: true, action: "label", revision: revision, labels: labels };
}
"#;
