//! Real Baku 0.7.5 end-to-end codegen tests.
//!
//! These tests generate scripts from recorded-style history fixtures, run them
//! with the real `ba` executable, and compare source vs generated scenes. When
//! Baku 0.7.5 is not installed the tests print a skip notice and pass.

#![allow(dead_code)]

use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

#[path = "../src/runtime/protocol.rs"]
mod protocol;

mod runtime {
    pub mod protocol {
        pub use crate::protocol::*;
    }
}

mod history {
    use serde::Deserialize;
    use serde_json::Value;

    #[allow(dead_code)]
    #[derive(Debug, Clone, Deserialize)]
    pub struct RevisionRecord {
        pub schema: String,
        pub session: String,
        pub revision: String,
        pub parent: Option<String>,
        pub branch: String,
        pub sequence: u64,
        pub request_id: String,
        pub base: Value,
        pub blend: String,
        pub blend_bytes: u64,
        pub operation: Value,
        pub inspection: Value,
        pub gaps: Vec<Value>,
        pub recorded_at_unix_ms: u64,
    }
}

#[allow(clippy::result_large_err)]
#[path = "../src/codegen.rs"]
mod codegen;

use codegen::{generate_with_context, parse_overrides, parse_run_overrides, write_script};
use history::RevisionRecord;

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        loop {
            let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("bkc-{}-{id}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("create temp dir: {err}"),
            }
        }
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn ba_executable() -> Option<PathBuf> {
    let candidate = std::env::var_os("BK_BA")
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .or_else(|| {
            let paths = std::env::var_os("PATH")?;
            std::env::split_paths(&paths)
                .map(|dir| dir.join("ba"))
                .find(|path| path.is_file())
        });
    let path = candidate?;
    let output = Command::new(&path).arg("--version").output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() || !text.contains("0.7.5") {
        panic!(
            "codegen integration tests require Baku 0.7.5; {} reported {:?}",
            path.display(),
            text.trim()
        );
    }
    Some(path)
}

struct BaSession<'a> {
    ba: &'a Path,
    runtime: PathBuf,
    session: String,
}

impl<'a> BaSession<'a> {
    fn new(ba: &'a Path, runtime: &Path, session: &str) -> Self {
        let session = Self {
            ba,
            runtime: runtime.to_path_buf(),
            session: session.to_string(),
        };
        let _ = session.raw(&["session.shutdown"]);
        session.must_raw(&["session.reset", "--width", "320", "--height", "240"]);
        session
    }

    fn raw(&self, args: &[&str]) -> Result<Value, String> {
        let output = Command::new(self.ba)
            .arg("--runtime-dir")
            .arg(&self.runtime)
            .arg("--session")
            .arg(&self.session)
            .args(args)
            .env("BAKU_GPU", "0")
            .current_dir(self.runtime.parent().unwrap_or_else(|| Path::new(".")))
            .stdin(Stdio::null())
            .output()
            .map_err(|err| format!("spawn ba: {err}"))?;
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        if !output.status.success() {
            return Err(format!(
                "ba {:?} failed (status {:?}): stdout={} stderr={}",
                args,
                output.status.code(),
                stdout.trim(),
                stderr.trim()
            ));
        }
        serde_json::from_str(stdout.trim())
            .map_err(|err| format!("ba returned non-JSON: {err}; stdout={stdout} stderr={stderr}"))
    }

    fn must_raw(&self, args: &[&str]) -> Value {
        self.raw(args).unwrap_or_else(|err| panic!("{err}"))
    }

    fn call_params(&self, command: &str, params: Value) -> Result<Value, String> {
        use std::io::Write as _;
        let mut child = Command::new(self.ba)
            .arg("--runtime-dir")
            .arg(&self.runtime)
            .arg("--session")
            .arg(&self.session)
            .arg(command)
            .args(["--json", "-"])
            .env("BAKU_GPU", "0")
            .current_dir(self.runtime.parent().unwrap_or_else(|| Path::new(".")))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| format!("spawn ba {command}: {err}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(params.to_string().as_bytes())
                .map_err(|err| format!("write stdin: {err}"))?;
        }
        let output = child
            .wait_with_output()
            .map_err(|err| format!("wait ba {command}: {err}"))?;
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        if !output.status.success() {
            return Err(format!(
                "ba {command} failed (status {:?}): stdout={} stderr={}",
                output.status.code(),
                stdout.trim(),
                stderr.trim()
            ));
        }
        serde_json::from_str(stdout.trim()).map_err(|err| {
            format!("ba {command} returned non-JSON: {err}; stdout={stdout} stderr={stderr}")
        })
    }

    fn script_with_params(&self, script: &Path, params: &str) -> Result<Value, String> {
        let path = script.to_string_lossy().into_owned();
        let value = self.raw(&["script.run", "--path", &path, "--params", params])?;
        if value.get("truncated").and_then(Value::as_bool) == Some(true) {
            return Err("script.run result was truncated".to_string());
        }
        Ok(value)
    }

    fn save(&self, path: &Path) {
        let path = path.to_string_lossy().into_owned();
        self.must_raw(&["session.save", "--path", &path]);
    }

    fn open_file(&self, path: &Path) {
        let _ = self.raw(&["session.shutdown"]);
        let path = path.to_string_lossy().into_owned();
        self.must_raw(&["session.open", "--path", &path]);
    }

    fn run_script(&self, script: &Path, params: &str) -> Value {
        self.script_with_params(script, params)
            .unwrap_or_else(|err| panic!("{err}"))
    }

    fn inspect(&self) -> Value {
        let inspect = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/inspect.js");
        let value = self.run_script(&inspect, "{}");
        value["result"].clone()
    }

    fn run_generated(&self, script: &Path, overrides: Option<&str>) -> Result<Value, String> {
        let params = overrides.unwrap_or("{}");
        let value = self.script_with_params(script, params)?;
        Ok(value["result"].clone())
    }
}

impl Drop for BaSession<'_> {
    fn drop(&mut self) {
        let _ = self.raw(&["session.shutdown"]);
    }
}

fn record(sequence: u64, revision: &str, branch: &str, operation: Value) -> RevisionRecord {
    let value = json!({
        "schema": "bk.history.revision/1",
        "session": "codegen-test",
        "revision": revision,
        "parent": if sequence == 1 { Value::Null } else { json!(format!("rev-{:06}", sequence - 1)) },
        "branch": branch,
        "sequence": sequence,
        "request_id": format!("req-{sequence}"),
        "base": {
            "branch": branch,
            "head": if sequence == 1 { Value::Null } else { json!(format!("rev-{:06}", sequence - 1)) },
            "sequence": sequence - 1
        },
        "blend": format!("blends/{revision}.blend"),
        "blend_bytes": 1024,
        "operation": operation,
        "inspection": { "parts": [], "dimensions": [0,0,0] },
        "gaps": [],
        "recorded_at_unix_ms": 1,
        "start": Value::Null
    });
    serde_json::from_value(value).expect("revision record fixture")
}

fn baseline(sequence: u64, revision: &str) -> RevisionRecord {
    record(sequence, revision, "main", json!({"kind": "baseline"}))
}

fn geometry_record(sequence: u64, revision: &str, params: Value) -> RevisionRecord {
    record(
        sequence,
        revision,
        "main",
        json!({"kind": "geometry", "version": 1, "params": params}),
    )
}

fn vase_params() -> Value {
    json!({
        "op": "revolve",
        "part": "vase",
        "label": "Sample Vessel",
        "profile": [[0,0],[0.055,0],[0.06,0.012],[0.08,0.10],[0.07,0.19],[0.048,0.245],[0.052,0.27],[0,0.27]],
        "segments": 64
    })
}

fn chair_params() -> Value {
    json!({
        "seat_width": 0.44,
        "seat_height": 0.46,
        "backrest_angle": 12,
        "leg_style": "splayed",
        "material": "wood"
    })
}

fn chair_operation() -> Value {
    json!({"kind": "chair", "version": 1, "params": chair_params()})
}

fn backrest_operation(angle: f64) -> Value {
    json!({"kind": "backrest", "version": 1, "params": {"backrest_angle": angle}})
}

fn edit_operation(params: Value) -> Value {
    json!({"kind": "edit", "version": 1, "params": params})
}

fn label_operation(labels: Value) -> Value {
    json!({"kind": "label", "version": 1, "params": {"action": "label", "labels": labels}})
}

fn enclosure_params() -> Vec<Value> {
    vec![
        json!({"op":"rounded_box","part":"enclosure.body","label":"Enclosure Body","size":[0.5,0.35,0.2],"radius":0.025,"segments":8,"location":[0,0,0.1]}),
        json!({"op":"extrude","part":"enclosure.panel","label":"Enclosure Panel","profile":[[-0.22,-0.15],[0.22,-0.15],[0.22,0.15],[-0.22,0.15]],"height":0.02,"location":[0,0,0.2]}),
        json!({"op":"revolve","part":"enclosure.knob","label":"Knob","profile":[[0,0],[0.015,0],[0.02,0.01],[0.02,0.025],[0,0.03]],"segments":24,"location":[0.17,-0.1,0.22]}),
        json!({"op":"curve_mesh","part":"enclosure.cable","label":"Cable","curves":[[[0.2,0.1,0.22],[0.25,0.1,0.22],[0.25,0.15,0.22]]],"radius":0.005,"sides":8}),
    ]
}

fn approx_value(a: &Value, b: &Value, tolerance: f64, path: &str) {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let x = x.as_f64().unwrap();
            let y = y.as_f64().unwrap();
            let scale = x.abs().max(y.abs()).max(1.0);
            assert!(
                (x - y).abs() <= tolerance * scale,
                "{path}: {x} != {y} (tolerance {tolerance})"
            );
        }
        (Value::Array(x), Value::Array(y)) => {
            assert_eq!(x.len(), y.len(), "{path}: array lengths differ");
            for (index, (xi, yi)) in x.iter().zip(y.iter()).enumerate() {
                approx_value(xi, yi, tolerance, &format!("{path}[{index}]"));
            }
        }
        (Value::Object(x), Value::Object(y)) => {
            assert_eq!(
                x.keys().collect::<Vec<_>>(),
                y.keys().collect::<Vec<_>>(),
                "{path}: object keys differ"
            );
            for key in x.keys() {
                approx_value(&x[key], &y[key], tolerance, &format!("{path}.{key}"));
            }
        }
        _ => assert_eq!(a, b, "{path}: values differ"),
    }
}

struct PreviewSettings<'a> {
    view: &'a str,
    target: [f64; 3],
    ortho_scale: f64,
    resolution: u32,
    samples: u32,
}

fn render_fixed_preview(
    session: &BaSession<'_>,
    preview_script: &Path,
    output: &Path,
    settings: &PreviewSettings<'_>,
) -> Result<(), String> {
    let code =
        fs::read_to_string(preview_script).map_err(|err| format!("read preview.js: {err}"))?;
    let params = json!({
        "view": settings.view,
        "target": settings.target,
        "ortho_scale": settings.ortho_scale,
        "resolution": settings.resolution,
        "wireframe": false
    });
    let prepared = session.call_params("script.run", json!({"code": code, "params": params}))?;
    if prepared["result"]["camera"] != "BK_Preview_Camera" {
        return Err(format!("preview preparation failed: {prepared}"));
    }
    let rendered = session.call_params(
        "render.frame",
        json!({
            "path": output.to_string_lossy(),
            "camera": "BK_Preview_Camera",
            "preset": "scene",
            "engine": "CYCLES",
            "device": "CPU",
            "samples": settings.samples,
            "attach": "none"
        }),
    )?;
    if !output.is_file() {
        return Err(format!(
            "render.frame did not write {}: {rendered}",
            output.display()
        ));
    }
    Ok(())
}

fn compare_pngs(left: &Path, right: &Path, label: &str) {
    let left_image = image::open(left)
        .unwrap_or_else(|err| panic!("open {}: {err}", left.display()))
        .to_rgba8();
    let right_image = image::open(right)
        .unwrap_or_else(|err| panic!("open {}: {err}", right.display()))
        .to_rgba8();
    assert_eq!(
        left_image.dimensions(),
        right_image.dimensions(),
        "{label}: dimensions"
    );
    let mut max_diff = 0i32;
    let mut total_diff = 0u64;
    let mut differing = 0u64;
    for (a, b) in left_image.pixels().zip(right_image.pixels()) {
        for channel in 0..3 {
            let diff = (a[channel] as i32 - b[channel] as i32).abs();
            if diff > 0 {
                differing += 1;
            }
            if diff > max_diff {
                max_diff = diff;
            }
            total_diff += diff as u64;
        }
    }
    let pixels = (left_image.width() as u64) * (left_image.height() as u64) * 3;
    let mean = total_diff as f64 / pixels as f64;
    assert!(
        mean <= 1.0 && max_diff <= 24,
        "{label}: fixed-camera previews differ (mean={mean}, max={max_diff}, differing={differing})"
    );
}

fn compare_inspect_parts(source: &Value, generated: &Value) {
    assert_eq!(source["complete"], true, "source inspect incomplete");
    assert_eq!(generated["complete"], true, "generated inspect incomplete");
    assert_eq!(generated["duplicate_ids"], json!([]));
    let source_parts = source["parts"].as_array().unwrap();
    let generated_parts = generated["parts"].as_array().unwrap();
    let names: Vec<&str> = source_parts
        .iter()
        .map(|part| part["name"].as_str().unwrap())
        .collect();
    let generated_names: Vec<&str> = generated_parts
        .iter()
        .map(|part| part["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, generated_names, "part names differ");
    for (left, right) in source_parts.iter().zip(generated_parts.iter()) {
        let name = left["name"].as_str().unwrap();
        for field in [
            "id",
            "label",
            "name",
            "parent",
            "type",
            "evaluated",
            "triangles",
            "geometry",
            "issues",
        ] {
            assert_eq!(
                left[field], right[field],
                "part {name} field {field} differs: {} vs {}",
                left[field], right[field]
            );
        }
        if left["bounds"].is_object() {
            approx_value(
                &left["bounds"],
                &right["bounds"],
                1e-5,
                &format!("{name}.bounds"),
            );
            approx_value(
                &left["matrix"],
                &right["matrix"],
                1e-5,
                &format!("{name}.matrix"),
            );
        }
    }
}

fn write_generated(dir: &Path, name: &str, script: &str) -> PathBuf {
    let path = dir.join(name);
    write_script(&path, script, false)
        .unwrap_or_else(|err| panic!("write generated script: {err:?}"));
    path
}

struct RecipeSession<'a> {
    home: &'a Path,
    name: &'a str,
    ba: &'a Path,
}

impl<'a> RecipeSession<'a> {
    fn new(home: &'a Path, name: &'a str, ba: &'a Path) -> Self {
        let session = Self { home, name, ba };
        session.run(&["session", "reset"]);
        session
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_bk"));
        cmd.env("BK_HOME", self.home)
            .env("BK_BA", self.ba)
            .env("BAKU_GPU", "0")
            .args(["--json", "--session", self.name]);
        cmd
    }

    fn run(&self, args: &[&str]) -> Value {
        let output = self.command().args(args).output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["data"].take()
    }
}

impl Drop for RecipeSession<'_> {
    fn drop(&mut self) {
        let _ = self.command().args(["session", "close"]).output();
    }
}

#[test]
fn real_baku_material_slots_and_principled_values_replay() {
    let Some(ba) = ba_executable() else {
        eprintln!("skipping real Baku test: ba 0.7.5 not found");
        return;
    };
    let temp = TempDir::new();
    let dir = temp.path();
    let source = RecipeSession::new(dir, "source", &ba);
    let part = "baku-kit/geometry/v1/object/box";
    source.run(&[
        "geometry",
        "rounded_box",
        "box",
        r#"{"size":[0.2,0.2,0.2]}"#,
    ]);
    source.run(&["material", "create", part, r##"{"slot":0,"faces":"all","name":"Lake","base_color":"#2d7fb8","roughness":0.35,"metallic":0.21,"ior":1.46,"alpha":0.8}"##]);
    source.run(&[
        "material",
        "update",
        part,
        r#"{"slot":0,"faces":"all","roughness":0.6}"#,
    ]);
    source.run(&[
        "material",
        "create",
        part,
        r#"{"slot":1,"faces":[1,2],"base_color":[0.3,0.2,0.1]}"#,
    ]);
    source.run(&[
        "material",
        "assign",
        part,
        r#"{"slot":1,"faces":{"by":"indices","indices":[3]}}"#,
    ]);
    let path = dir.join("material.js");
    let path = path.to_str().unwrap();
    let report = source.run(&["codegen", "main", "--out", path]);
    assert_eq!(report["report"]["status"], "complete", "{report}");
    let target = RecipeSession::new(dir, "target", &ba);
    assert_eq!(target.run(&["run", path])["result"]["steps"], 5);
    let probe = write_generated(
        dir,
        "slots.js",
        r#"
const mesh = D.objects.get('BK_Geometry_box').data;
return {
  faces: Array.from(mesh.polygons, p => p.material_index),
  slots: Array.from(mesh.materials, m => {
    const sockets = Array.from(m.node_tree.nodes).find(n => n.type === 'BSDF_PRINCIPLED').inputs;
    return [m.name, Array.from(sockets.get('Base Color').default_value),
      ...['Roughness','Metallic','IOR','Alpha'].map(k => sockets.get(k).default_value)];
  })
};"#,
    );
    let args = ["script", probe.to_str().unwrap()];
    let expected = source.run(&args)["result"].take();
    let actual = target.run(&args)["result"].take();
    assert_eq!(expected["slots"][0][0], "Lake");
    assert_eq!(expected["slots"][0][1].as_array().unwrap().len(), 4);
    approx_value(&expected["slots"][0][2], &json!(0.6), 1e-6, "roughness");
    assert_eq!(&expected["faces"].as_array().unwrap()[..4], &[0, 1, 1, 1]);
    assert_eq!(expected["faces"], actual["faces"]);
    approx_value(&expected["slots"], &actual["slots"], 1e-6, "slots");
}

#[test]
fn real_baku_rig_keyframes_replay_and_detect_changed_curve() {
    let Some(ba) = ba_executable() else {
        eprintln!("skipping real Baku test: ba 0.7.5 not found");
        return;
    };
    let temp = TempDir::new();
    let dir = temp.path();
    let source = RecipeSession::new(dir, "source", &ba);
    source.run(&[
        "rig",
        "template",
        r#"{"name":"ArmRig","mirror":true,"mirror_axis":"X"}"#,
    ]);
    source.run(&["rig","template",r#"{"target":"ArmRig","mirror":false,"bones":[{"name":"look","head":[0,0,1],"tail":[0,0,1.1],"roll":0.2},{"name":"tip","head":[0,0,1.1],"tail":[0,0,1.2],"parent":"look","use_connect":true}]}"#]);
    source.run(&["rig","edit_bones",r#"{"space":"world","renames":{"middle.R":"ring.R"},"joints":{"index.R":{"tail":[-0.97,-0.02,1.35]}},"rest_pose":{"middle.R":{"roll":0.37}}}"#]);
    source.run(&["keyframe","bones",r#"{"rig":"baku-kit/rig/v1/ArmRig","frames":20,"fps":24,"tracks":[
      {"bone":"upper_arm.L","channel":"rotation_euler","index":2,"keys":[[1,0],[10,0.43],[20,-0.2]]},
      {"bone":"ring.R","channel":"location","index":1,"keys":[[1,0],[20,0.03]],"interpolation":"BEZIER"},
      {"bone":"index.R","channel":"rotation_quaternion","index":3,"keys":[[1,0],[20,0.12]]},
      {"bone":"hand.L","channel":"scale","keys":[[1,1],[20,1.2]]}
    ]}"#]);
    source.run(&[
        "keyframe",
        "gaze_mouth",
        r#"{"rig":"ArmRig","gaze":{"bone":"look","keys":[[1,[0,0,0]],[20,[0.2,0.1,0.3]]]}}"#,
    ]);
    source.run(&[
        "geometry",
        "rounded_box",
        "focus",
        r#"{"size":[0.1,0.1,0.1]}"#,
    ]);
    source.run(&[
        "keyframe",
        "gaze_mouth",
        r#"{"gaze":{"target":"BK_Geometry_focus_Root","keys":[[1,[0,0,0]],[20,[0.25,-0.2,0.1]]]}}"#,
    ]);
    let path = dir.join("rig.js");
    let report = source.run(&["codegen", "main", "--out", path.to_str().unwrap()]);
    assert_eq!(report["report"]["status"], "complete", "{report}");
    let probe = write_generated(
        dir,
        "sample.js",
        r#"
const rig = D.objects.get('ArmRig');
const samples = [1,5,10,15,20].flatMap(frame => {
  C.scene.frame_set(frame);
  const ev = rig.evaluated_get(C.evaluated_depsgraph_get());
  const matrices = ['upper_arm.L','hand.L','ring.R','index.R','look','tip'].map(name => ev.matrix_world.matmul(ev.pose.bones.get(name).matrix));
  matrices.push(D.objects.get('BK_Geometry_focus_Root').matrix_world);
  return matrices.map(m => Array.from(m, row => Array.from(row)).flat());
});
C.scene.frame_set(1);
return samples;"#,
    );
    let sample = |session: &RecipeSession| -> Vec<[f64; 16]> {
        let matrices: Vec<[f64; 16]> = serde_json::from_value(
            session.run(&["script", probe.to_str().unwrap()])["result"].take(),
        )
        .unwrap();
        assert_eq!(matrices.len(), 35);
        matrices
    };
    let expected = sample(&source);
    assert!((expected[34][3] - 0.25).abs() < 1e-5);
    for i in 0..6 {
        assert_ne!(expected[i], expected[28 + i]);
    }
    drop(source);
    let error = |name, file: &Path| {
        let session = RecipeSession::new(dir, name, &ba);
        assert_eq!(
            session.run(&["run", file.to_str().unwrap()])["result"]["steps"],
            7
        );
        sample(&session)
            .iter()
            .flatten()
            .zip(expected.iter().flatten())
            .map(|(x, y)| (x - y).abs())
            .fold(0.0, f64::max)
    };
    let clean = error("clean", &path);
    let script = fs::read_to_string(path).unwrap();
    let changed = write_generated(
        dir,
        "changed.js",
        &script.replacen("[10, 0.43]", "[10, 0.73]", 1),
    );
    let altered = error("altered", &changed);
    eprintln!("Maximum sampled matrix error: clean={clean}, altered={altered}");
    assert!(clean < 1e-4 && altered > 0.1);
}

#[test]
fn real_baku_scripted_character_cannot_supply_shape_keys_or_rig() {
    let Some(ba) = ba_executable() else {
        eprintln!("skipping real Baku test: ba 0.7.5 not found");
        return;
    };
    let temp = TempDir::new();
    let source = RecipeSession::new(temp.path(), "source", &ba);
    source.run(&[
        "run",
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/synthetic-character.js"
        ),
    ]);
    source.run(&[
        "keyframe",
        "shape_keys",
        r#"{"mesh":"SynthBody","tracks":[{"shape_key":"Smile","keys":[[1,0],[10,0.4]]}]}"#,
    ]);
    source.run(&[
        "keyframe",
        "blend",
        r#"{"mesh":"SynthBody","weights":{"Smile":0.3},"frame":5,"keyframe":true}"#,
    ]);
    source.run(&[
        "keyframe",
        "bones",
        r#"{"rig":"SynthRig","tracks":[{"bone":"hips","keys":[[1,0],[10,0.1]]}]}"#,
    ]);
    let path = temp.path().join("nothing.js");
    let report = source.run(&["codegen", "main", "--out", path.to_str().unwrap()]);
    assert_eq!(report["report"]["status"], "nothing");
    assert!(!path.exists());
    let omitted = report["report"]["omitted"].as_array().unwrap();
    assert_eq!(omitted.len(), 4);
    for op in &omitted[1..] {
        assert_eq!(op["reason_code"], "dependency_blocked");
        assert!(op["blocked_by"]
            .as_array()
            .unwrap()
            .contains(&omitted[0]["revision"]));
    }
    assert!(omitted[2]["blocked_by"]
        .as_array()
        .unwrap()
        .contains(&omitted[1]["revision"]));
}

#[test]
fn real_baku_imported_motion_after_native_setup_writes_no_script() {
    let Some(ba) = ba_executable() else {
        eprintln!("skipping real Baku test: ba 0.7.5 not found");
        return;
    };
    let temp = TempDir::new();
    let dir = temp.path();
    let glb = dir.join("door.glb");
    let source = RecipeSession::new(dir, "source", &ba);
    source.run(&[
        "geometry",
        "rounded_box",
        "door",
        r#"{"size":[0.2,0.2,0.2]}"#,
    ]);
    source.run(&["export", glb.to_str().unwrap()]);
    drop(source);
    let imported = RecipeSession::new(dir, "imported", &ba);
    imported.run(&["import", glb.to_str().unwrap()]);
    let setup = write_generated(dir, "setup.js", "const root = D.objects.get('BK_Geometry_door_Root'); root.rotation_mode = 'XYZ'; root.rotation_euler = [0,0,0]; root.scale = [1,1,1]; return true;");
    imported.run(&["run", setup.to_str().unwrap()]);
    imported.run(&["motion", r#"{"fps":24,"frames":25,"tracks":[{"part":"baku-kit/geometry/v1/root/door","kind":"rail","axis":"Y","limits":[0,1],"keys":[[1,0],[25,1]]}]}"#]);
    let path = dir.join("nothing.js");
    let report = imported.run(&["codegen", "main", "--out", path.to_str().unwrap()]);
    assert_eq!(report["report"]["status"], "nothing");
    assert!(!path.exists());
    let omitted = &report["report"]["omitted"];
    assert_eq!(omitted[2]["reason_code"], "dependency_blocked");
    assert_eq!(
        omitted[2]["blocked_by"],
        json!([omitted[0]["revision"], omitted[1]["revision"]])
    );
}

#[test]
fn real_baku_motion_samples_match_complete_and_partial_recipes() {
    let Some(ba) = ba_executable() else {
        eprintln!("skipping real Baku test: ba 0.7.5 not found");
        return;
    };
    let temp = TempDir::new();
    let dir = temp.path();
    let source = RecipeSession::new(dir, "source", &ba);
    for name in ["door", "handle", "drawer", "stand"] {
        source.run(&["geometry", "rounded_box", name, r#"{"size":[0.4,0.1,0.5]}"#]);
    }
    source.run(&["motion", &json!({"fps":24,"frames":25,"tracks":[
        {"part":"BK_Geometry_door_Root","kind":"hinge","axis":"Z","pivot":[-1,0,0],"limits":[-95,0],"keys":[[1,0],[13,-90],[25,0]],"followers":["BK_Geometry_handle_Root"]},
        {"part":"baku-kit/geometry/v1/root/drawer","kind":"rail","axis":"Y","limits":[-0.5,0],"keys":[[1,0],[25,-0.5]],"interpolation":"BEZIER"}
    ]}).to_string()]);
    let stand = "baku-kit/geometry/v1/object/stand";
    source.run(&["edit", "transform", stand, r#"{"translate":[0.12,0,0]}"#]);
    let complete = dir.join("complete.js");
    let report = source.run(&["codegen", "main", "--out", complete.to_str().unwrap()]);
    assert_eq!(report["report"]["status"], "complete", "{report}");
    let gap = write_generated(
        dir,
        "gap.js",
        "C.scene['omitted_marker'] = 42; return true;",
    );
    source.run(&["run", gap.to_str().unwrap()]);
    source.run(&[
        "material",
        "create",
        stand,
        r#"{"slot":0,"faces":"all","name":"BlockedPaint"}"#,
    ]);
    let partial = dir.join("partial.js");
    let report = source.run(&["codegen", "main", "--out", partial.to_str().unwrap()]);
    assert_eq!(report["report"]["status"], "partial");
    let omitted = &report["report"]["omitted"];
    assert_eq!(omitted[0]["kind"], "script");
    assert_eq!(omitted[0]["reason_code"], "unsupported_kind");
    assert_eq!(omitted[1]["reason_code"], "dependency_blocked");
    assert!(omitted[1]["blocked_by"]
        .as_array()
        .unwrap()
        .contains(&omitted[0]["revision"]));
    let script = fs::read_to_string(&partial).unwrap();
    assert!(!script.contains("omitted_marker") && !script.contains("BlockedPaint"));
    let probe = write_generated(
        dir,
        "poses.js",
        r#"
const poses = [1,7,13,25].flatMap(frame => {
  C.scene.frame_set(frame);
  return ['door','handle','drawer','stand'].map(name => {
    const m = D.objects.get('BK_Geometry_' + name).matrix_world;
    return [...m.translation, ...Array.from(m.to_3x3(), row => Array.from(row)).flat()];
  });
});
C.scene.frame_set(1);
return poses;"#,
    );
    let sample = |session: &RecipeSession| -> [[f64; 12]; 16] {
        serde_json::from_value(session.run(&["script", probe.to_str().unwrap()])["result"].take())
            .unwrap()
    };
    let expected = sample(&source);
    assert!((expected[8][1] + 1.0).abs() < 1e-5 && (expected[9][1] + 1.0).abs() < 1e-5);
    assert!((expected[14][1] + 0.5).abs() < 1e-5 && (expected[15][0] - 0.12).abs() < 1e-5);
    let max_error = |poses: &[[f64; 12]; 16]| {
        expected
            .iter()
            .flatten()
            .zip(poses.iter().flatten())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f64::max)
    };
    for (name, path) in [("clean", complete), ("partial", partial)] {
        let target = RecipeSession::new(dir, name, &ba);
        assert_eq!(
            target.run(&["run", path.to_str().unwrap()])["result"]["steps"],
            6
        );
        let mut actual = sample(&target);
        assert!(max_error(&actual) < 1e-4);
        actual[5][4] += 0.2;
        assert!(max_error(&actual) > 0.19);
    }
}

#[test]
fn real_baku_vase_matches_source() {
    let Some(ba) = ba_executable() else {
        eprintln!("skipping real Baku test: ba 0.7.5 not found");
        return;
    };
    let temp = TempDir::new();
    let runtime = temp.path().join("runtime");
    fs::create_dir_all(&runtime).unwrap();
    let geometry_script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/geometry.js");

    let source = BaSession::new(&ba, &runtime, "src-vase");
    let source_result = source.run_script(&geometry_script, &vase_params().to_string());
    assert_eq!(source_result["result"]["ok"], true, "{source_result}");
    let source_inspect = source.inspect();

    let records = vec![
        baseline(1, "rev-000001"),
        geometry_record(2, "rev-000002", vase_params()),
    ];
    let outcome = generate_with_context(&records, true, None);
    assert_eq!(outcome.report.status, "complete");
    assert!(outcome.report.complete);
    let script = outcome.script.expect("complete vase script");
    let path = write_generated(temp.path(), "vase.js", &script);

    let generated = BaSession::new(&ba, &runtime, "gen-vase");
    let result = generated
        .run_generated(&path, None)
        .unwrap_or_else(|err| panic!("generated vase failed: {err}"));
    assert_eq!(result["ok"], true);
    assert_eq!(result["generated"], true);
    assert_eq!(result["steps"], 1);
    let generated_inspect = generated.inspect();
    compare_inspect_parts(&source_inspect, &generated_inspect);

    let source_blend = temp.path().join("vase-source.blend");
    let generated_blend = temp.path().join("vase-generated.blend");
    source.save(&source_blend);
    generated.save(&generated_blend);
    let preview_script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/preview.js");
    let source_preview = temp.path().join("vase-source.png");
    let generated_preview = temp.path().join("vase-generated.png");
    let source_preview_session = BaSession::new(&ba, &runtime, "src-vase-preview");
    source_preview_session.open_file(&source_blend);
    render_fixed_preview(
        &source_preview_session,
        &preview_script,
        &source_preview,
        &PreviewSettings {
            view: "isometric",
            target: [0.0, 0.0, 0.135],
            ortho_scale: 0.36,
            resolution: 192,
            samples: 8,
        },
    )
    .unwrap_or_else(|err| panic!("source vase preview: {err}"));
    let generated_preview_session = BaSession::new(&ba, &runtime, "gen-vase-preview");
    generated_preview_session.open_file(&generated_blend);
    render_fixed_preview(
        &generated_preview_session,
        &preview_script,
        &generated_preview,
        &PreviewSettings {
            view: "isometric",
            target: [0.0, 0.0, 0.135],
            ortho_scale: 0.36,
            resolution: 192,
            samples: 8,
        },
    )
    .unwrap_or_else(|err| panic!("generated vase preview: {err}"));
    compare_pngs(
        &source_preview,
        &generated_preview,
        "vase fixed-camera preview",
    );

    let source_after = source.inspect();
    approx_value(&source_inspect, &source_after, 0.0, "source");

    let old_outcome = generate_with_context(&records, false, None);
    assert_eq!(old_outcome.report.status, "partial");
    assert!(!old_outcome.report.complete);
    assert_eq!(old_outcome.report.omitted[0].reason_code, "unproven_start");
    let old_script = old_outcome.script.expect("old-record partial script");
    let old_path = write_generated(temp.path(), "old-vase.js", &old_script);
    let old_session = BaSession::new(&ba, &runtime, "gen-old-vase");
    let old_result = old_session
        .run_generated(&old_path, None)
        .unwrap_or_else(|err| panic!("old vase script failed: {err}"));
    assert_eq!(old_result["ok"], true);
    compare_inspect_parts(&source_inspect, &old_session.inspect());
}

#[test]
fn real_baku_mixed_chair_backrest_edit_geometry_label_matches_source_and_overrides() {
    let Some(ba) = ba_executable() else {
        eprintln!("skipping real Baku test: ba 0.7.5 not found");
        return;
    };
    let temp = TempDir::new();
    let runtime = temp.path().join("runtime");
    fs::create_dir_all(&runtime).unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    let chair_script = repo.join("scripts/chair.js");
    let backrest_script = repo.join("scripts/backrest.js");
    let edit_script = repo.join("scripts/edit.js");
    let geometry_script = repo.join("scripts/geometry.js");
    let glb_script = repo.join("scripts/glb.js");

    let cushion_id = "baku-kit/chair/v1/object/seat.cushion";
    let transform = json!({
        "action": "transform",
        "target": cushion_id,
        "translate": [0, 0, 0.02]
    });
    let selected_transform = json!({
        "action": "transform",
        "target": cushion_id,
        "selection": {"by": "normal", "normal": [0, 0, 1], "min_dot": 0.9},
        "translate": [0, 0, 0.01]
    });
    let label = json!({"BK_Geometry_vase": "Vessel"});
    let label_params = json!({"action": "label", "labels": label});

    let source = BaSession::new(&ba, &runtime, "src-mixed");
    let chair_result = source.run_script(&chair_script, &chair_params().to_string());
    assert_eq!(chair_result["result"]["ok"], true, "{chair_result}");
    let backrest_result =
        source.run_script(&backrest_script, &json!({"backrest_angle": 24}).to_string());
    assert_eq!(backrest_result["result"]["ok"], true, "{backrest_result}");
    let edit_result = source.run_script(&edit_script, &transform.to_string());
    assert_eq!(edit_result["result"]["ok"], true, "{edit_result}");
    let edit_result2 = source.run_script(&edit_script, &selected_transform.to_string());
    assert_eq!(edit_result2["result"]["ok"], true, "{edit_result2}");
    let geometry_result = source.run_script(&geometry_script, &vase_params().to_string());
    assert_eq!(geometry_result["result"]["ok"], true, "{geometry_result}");
    let label_result = source.run_script(&glb_script, &label_params.to_string());
    assert_eq!(label_result["result"]["action"], "label", "{label_result}");
    let source_inspect = source.inspect();

    let records = vec![
        baseline(1, "rev-000001"),
        record(2, "rev-000002", "main", chair_operation()),
        record(3, "rev-000003", "main", backrest_operation(24.0)),
        record(4, "rev-000004", "main", edit_operation(transform.clone())),
        record(
            5,
            "rev-000005",
            "main",
            edit_operation(selected_transform.clone()),
        ),
        geometry_record(6, "rev-000006", vase_params()),
        record(7, "rev-000007", "main", label_operation(label.clone())),
    ];
    let outcome = generate_with_context(&records, true, None);
    assert_eq!(outcome.report.status, "complete", "{:?}", outcome.report);
    assert!(outcome.report.complete);
    assert_eq!(outcome.report.emitted.len(), 6);
    assert!(outcome.report.omitted.is_empty());
    let parameter_names: Vec<&str> = outcome
        .report
        .parameters
        .iter()
        .map(|parameter| parameter.name.as_str())
        .collect();
    assert!(parameter_names.contains(&"seat_width"));
    assert!(parameter_names.contains(&"backrest_angle"));
    assert!(parameter_names.contains(&"backrest_angle_2"));
    assert!(parameter_names.contains(&"vase_profile"));
    let script = outcome.script.expect("mixed script");
    let path = write_generated(temp.path(), "mixed.js", &script);
    let script_hash_before = fs::read(&path).unwrap();

    let generated = BaSession::new(&ba, &runtime, "gen-mixed");
    let result = generated
        .run_generated(&path, None)
        .unwrap_or_else(|err| panic!("generated mixed failed: {err}"));
    assert_eq!(result["ok"], true);
    assert_eq!(result["steps"], 6);
    let generated_inspect = generated.inspect();
    compare_inspect_parts(&source_inspect, &generated_inspect);

    let override_map = parse_overrides(&["seat_width=50cm".to_string()]).unwrap();
    let override_json = Value::Object(override_map).to_string();
    let variant_a = BaSession::new(&ba, &runtime, "gen-mixed-a");
    let result = variant_a
        .run_generated(&path, Some(&override_json))
        .unwrap_or_else(|err| panic!("generated mixed override 50cm failed: {err}"));
    assert_eq!(result["ok"], true);
    let variant_a_inspect = variant_a.inspect();
    let cushion = variant_a_inspect["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["id"] == cushion_id)
        .expect("cushion");
    let width = cushion["bounds"]["max"][0].as_f64().unwrap()
        - cushion["bounds"]["min"][0].as_f64().unwrap();
    assert!(
        (width - 0.50).abs() < 1e-3,
        "cushion width after --set 50cm: {width}"
    );

    let override_json_b = parse_overrides(&["seat_width=44cm".to_string()]).unwrap();
    let variant_b = BaSession::new(&ba, &runtime, "gen-mixed-b");
    let result = variant_b
        .run_generated(&path, Some(&Value::Object(override_json_b).to_string()))
        .unwrap_or_else(|err| panic!("generated mixed override 44cm failed: {err}"));
    assert_eq!(result["ok"], true);
    let variant_b_inspect = variant_b.inspect();
    compare_inspect_parts(&source_inspect, &variant_b_inspect);

    assert_eq!(
        fs::read(&path).unwrap(),
        script_hash_before,
        "generated file changed"
    );
    let source_after = source.inspect();
    approx_value(&source_inspect, &source_after, 0.0, "source");
}

#[test]
fn real_baku_enclosure_matches_source_and_preflight_rejects_collision_without_writes() {
    let Some(ba) = ba_executable() else {
        eprintln!("skipping real Baku test: ba 0.7.5 not found");
        return;
    };
    let temp = TempDir::new();
    let runtime = temp.path().join("runtime");
    fs::create_dir_all(&runtime).unwrap();
    let geometry_script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/geometry.js");
    let parts = enclosure_params();

    let source = BaSession::new(&ba, &runtime, "src-enclosure");
    for params in &parts {
        let result = source.run_script(&geometry_script, &params.to_string());
        assert_eq!(result["result"]["ok"], true, "{result}");
    }
    let source_inspect = source.inspect();

    let mut records = vec![baseline(1, "rev-000001")];
    for (index, params) in parts.iter().enumerate() {
        records.push(geometry_record(
            (index + 2) as u64,
            &format!("rev-{:06}", index + 2),
            params.clone(),
        ));
    }
    let outcome = generate_with_context(&records, true, None);
    assert_eq!(outcome.report.status, "complete", "{:?}", outcome.report);
    assert!(outcome.report.complete);
    assert_eq!(outcome.report.emitted.len(), 4);
    let parameter_names: Vec<&str> = outcome
        .report
        .parameters
        .iter()
        .map(|parameter| parameter.name.as_str())
        .collect();
    assert!(parameter_names.contains(&"enclosure_body_size"));
    assert!(parameter_names.contains(&"enclosure_panel_height"));
    assert!(parameter_names.contains(&"enclosure_knob_profile"));
    assert!(parameter_names.contains(&"enclosure_cable_curves"));
    let script = outcome.script.expect("enclosure script");
    let path = write_generated(temp.path(), "enclosure.js", &script);

    let generated = BaSession::new(&ba, &runtime, "gen-enclosure");
    let result = generated
        .run_generated(&path, None)
        .unwrap_or_else(|err| panic!("generated enclosure failed: {err}"));
    assert_eq!(result["ok"], true);
    assert_eq!(result["steps"], 4);
    let generated_inspect = generated.inspect();
    compare_inspect_parts(&source_inspect, &generated_inspect);

    let source_blend = temp.path().join("enclosure-source.blend");
    let generated_blend = temp.path().join("enclosure-generated.blend");
    source.save(&source_blend);
    generated.save(&generated_blend);
    let preview_script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/preview.js");
    let source_preview = temp.path().join("enclosure-source.png");
    let generated_preview = temp.path().join("enclosure-generated.png");
    let source_preview_session = BaSession::new(&ba, &runtime, "src-enclosure-preview");
    source_preview_session.open_file(&source_blend);
    render_fixed_preview(
        &source_preview_session,
        &preview_script,
        &source_preview,
        &PreviewSettings {
            view: "isometric",
            target: [0.0, 0.0, 0.15],
            ortho_scale: 0.75,
            resolution: 192,
            samples: 8,
        },
    )
    .unwrap_or_else(|err| panic!("source enclosure preview: {err}"));
    let generated_preview_session = BaSession::new(&ba, &runtime, "gen-enclosure-preview");
    generated_preview_session.open_file(&generated_blend);
    render_fixed_preview(
        &generated_preview_session,
        &preview_script,
        &generated_preview,
        &PreviewSettings {
            view: "isometric",
            target: [0.0, 0.0, 0.15],
            ortho_scale: 0.75,
            resolution: 192,
            samples: 8,
        },
    )
    .unwrap_or_else(|err| panic!("generated enclosure preview: {err}"));
    compare_pngs(
        &source_preview,
        &generated_preview,
        "enclosure fixed-camera preview",
    );

    let collision = BaSession::new(&ba, &runtime, "gen-enclosure-collision");
    let sentinel = json!({
        "op": "rounded_box",
        "part": "enclosure.panel",
        "label": "Sentinel",
        "size": [0.1, 0.1, 0.1],
        "radius": 0.0,
        "segments": 2
    });
    let sentinel_result = collision.run_script(&geometry_script, &sentinel.to_string());
    assert_eq!(sentinel_result["result"]["ok"], true, "{sentinel_result}");
    let before = collision.inspect();
    let error = collision
        .run_generated(&path, None)
        .expect_err("collision must fail");
    assert!(
        error.contains("geometry preflight failed") || error.contains("COLLISION"),
        "{error}"
    );
    let after = collision.inspect();
    approx_value(&before, &after, 0.0, "collision scene");
    assert!(
        after["parts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|part| part["name"] != "BK_Geometry_enclosure.body"),
        "first planned geometry was written before preflight failed"
    );
}

#[test]
fn real_baku_all_six_geometry_operations_match_source() {
    let Some(ba) = ba_executable() else {
        eprintln!("skipping real Baku test: ba 0.7.5 not found");
        return;
    };
    let temp = TempDir::new();
    let runtime = temp.path().join("runtime");
    fs::create_dir_all(&runtime).unwrap();
    let geometry_script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/geometry.js");
    let parts = vec![
        vase_params(),
        json!({"op":"rounded_box","part":"body","label":"Body","size":[0.4,0.3,0.2],"radius":0.03,"segments":8}),
        json!({"op":"extrude","part":"bracket","label":"Bracket","profile":[[0,0],[0.1,0],[0.1,0.03],[0.03,0.03],[0.03,0.1],[0,0.1]],"height":0.05}),
        json!({"op":"sweep","part":"rail","label":"Rail","profile":[[-0.01,-0.01],[0.01,-0.01],[0.01,0.01],[-0.01,0.01]],"path":[[0,0,0],[0,0,0.2]]}),
        json!({"op":"loft","part":"neck","label":"Neck","sections":[
            [[-0.03,-0.02,0],[0.03,-0.02,0],[0.03,0.02,0],[-0.03,0.02,0]],
            [[-0.05,-0.03,0.1],[0.05,-0.03,0.1],[0.05,0.03,0.1],[-0.05,0.03,0.1]],
            [[-0.03,-0.02,0.2],[0.03,-0.02,0.2],[0.03,0.02,0.2],[-0.03,0.02,0.2]]
        ]}),
        json!({"op":"curve_mesh","part":"cable","label":"Cable","curves":[[[0,0,0],[0,0,0.2]],[[0.1,0,0],[0.1,0.1,0.1]]],"radius":0.005,"sides":8}),
    ];
    let source = BaSession::new(&ba, &runtime, "src-six");
    for params in &parts {
        let result = source.run_script(&geometry_script, &params.to_string());
        assert_eq!(result["result"]["ok"], true, "{result}");
    }
    let source_inspect = source.inspect();
    let mut records = vec![baseline(1, "rev-000001")];
    for (index, params) in parts.iter().enumerate() {
        records.push(geometry_record(
            (index + 2) as u64,
            &format!("rev-{:06}", index + 2),
            params.clone(),
        ));
    }
    let outcome = generate_with_context(&records, true, None);
    assert_eq!(outcome.report.status, "complete", "{:?}", outcome.report);
    let script = outcome.script.expect("six-op script");
    let path = write_generated(temp.path(), "six.js", &script);
    let generated = BaSession::new(&ba, &runtime, "gen-six");
    let result = generated
        .run_generated(&path, None)
        .unwrap_or_else(|err| panic!("generated six-op failed: {err}"));
    assert_eq!(result["steps"], 6);
    compare_inspect_parts(&source_inspect, &generated.inspect());
}

#[test]
fn real_baku_post_write_edit_failure_rolls_back_generated_batch() {
    let Some(ba) = ba_executable() else {
        eprintln!("skipping real Baku test: ba 0.7.5 not found");
        return;
    };
    let temp = TempDir::new();
    let runtime = temp.path().join("runtime");
    fs::create_dir_all(&runtime).unwrap();
    let geometry_script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/geometry.js");
    let cushion = "baku-kit/chair/v1/object/seat.cushion";
    let records = vec![
        baseline(1, "rev-000001"),
        record(2, "rev-000002", "main", chair_operation()),
        record(
            3,
            "rev-000003",
            "main",
            edit_operation(json!({
                "action": "transform",
                "target": cushion,
                "selection": {"by": "region", "min": [0, 0, 0], "max": [1, 1, 1]},
                "translate": [0, 0, 0.01]
            })),
        ),
    ];
    let outcome = generate_with_context(&records, true, None);
    assert_eq!(outcome.report.status, "complete", "{:?}", outcome.report);
    let script = outcome.script.expect("script");
    assert!(
        script.contains("max: [1, 1, 1]"),
        "unexpected edit spec format"
    );
    assert!(
        script.contains("min: [0, 0, 0]"),
        "unexpected edit spec format"
    );
    let mutated = script
        .replace("max: [1, 1, 1]", "max: [201, 201, 201]")
        .replace("min: [0, 0, 0]", "min: [200, 200, 200]");
    let path = temp.path().join("rollback.js");
    fs::write(&path, mutated).unwrap();

    let session = BaSession::new(&ba, &runtime, "gen-rollback");
    let sentinel = json!({"op":"rounded_box","part":"sentinel","size":[0.1,0.1,0.1],"radius":0.0,"segments":2});
    let sentinel_result = session.run_script(&geometry_script, &sentinel.to_string());
    assert_eq!(sentinel_result["result"]["ok"], true, "{sentinel_result}");
    let before = session.inspect();
    let error = session
        .run_generated(&path, None)
        .expect_err("edited selection must fail after chair writes");
    assert!(
        error.contains("bk codegen: edit revision rev-000003 failed"),
        "{error}"
    );
    assert!(error.contains("EMPTY_SELECTION"), "{error}");
    assert!(error.contains("rolled_back"), "{error}");
    let after = session.inspect();
    approx_value(&before, &after, 0.0, "rolled back scene");
    assert!(
        after["parts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|part| !part["id"]
                .as_str()
                .unwrap_or("")
                .starts_with("baku-kit/chair/")),
        "chair parts survived the failed batch"
    );
}

#[test]
fn real_baku_hand_edited_function_survives_two_sizes_and_leaves_source_unchanged() {
    let Some(ba) = ba_executable() else {
        eprintln!("skipping real Baku test: ba 0.7.5 not found");
        return;
    };
    let temp = TempDir::new();
    let runtime = temp.path().join("runtime");
    fs::create_dir_all(&runtime).unwrap();
    let geometry_script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/geometry.js");
    let source = BaSession::new(&ba, &runtime, "src-edited-vase");
    let result = source.run_script(&geometry_script, &vase_params().to_string());
    assert_eq!(result["result"]["ok"], true, "{result}");
    let source_inspect = source.inspect();

    let records = vec![
        baseline(1, "rev-000001"),
        geometry_record(2, "rev-000002", vase_params()),
    ];
    let outcome = generate_with_context(&records, true, None);
    let script = outcome.script.expect("vase script");
    let edited = script
        .replacen(
            "const bkDefaults = {\n",
            "const bkDefaults = {\n  vase_width_scale: 1,\n  vase_height_scale: 1,\n",
            1,
        )
        .replacen(
            "    label: bkParam(\"vase_label\"),\n",
            "    label: bkParam(\"vase_label\") + \" (hand edited)\",\n",
            1,
        )
        .replacen(
            "    profile: bkParam(\"vase_profile\"),\n",
            "    profile: bkParam(\"vase_profile\").map((pt) => [pt[0] * bkParam(\"vase_width_scale\"), pt[1] * bkParam(\"vase_height_scale\")]),\n",
            1,
        );
    assert_ne!(edited, script);
    let path = write_generated(temp.path(), "edited-vase.js", &edited);
    let hash_before = fs::read(&path).unwrap();

    let base = BaSession::new(&ba, &runtime, "gen-edited-default");
    let result = base
        .run_generated(&path, None)
        .unwrap_or_else(|err| panic!("{err}"));
    assert_eq!(result["ok"], true);
    let base_inspect = base.inspect();
    let base_part = base_inspect["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["name"] == "BK_Geometry_vase")
        .unwrap();
    assert_eq!(base_part["label"], "Sample Vessel (hand edited)");
    let source_part = source_inspect["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["name"] == "BK_Geometry_vase")
        .unwrap();
    approx_value(
        &base_part["bounds"],
        &source_part["bounds"],
        1e-5,
        "default bounds",
    );

    let size_a_overrides = parse_overrides(&[
        "vase_width_scale=1.5".to_string(),
        "vase_height_scale=1.25".to_string(),
    ])
    .unwrap();
    let size_a = BaSession::new(&ba, &runtime, "gen-edited-a");
    let result = size_a
        .run_generated(&path, Some(&Value::Object(size_a_overrides).to_string()))
        .unwrap_or_else(|err| panic!("{err}"));
    assert_eq!(result["ok"], true);
    let inspect_a = size_a.inspect();
    let part_a = inspect_a["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["name"] == "BK_Geometry_vase")
        .unwrap();
    assert_eq!(part_a["label"], "Sample Vessel (hand edited)");

    let size_b_overrides = parse_overrides(&[
        "vase_width_scale=0.75".to_string(),
        "vase_height_scale=0.8".to_string(),
    ])
    .unwrap();
    let size_b = BaSession::new(&ba, &runtime, "gen-edited-b");
    let result = size_b
        .run_generated(&path, Some(&Value::Object(size_b_overrides).to_string()))
        .unwrap_or_else(|err| panic!("{err}"));
    assert_eq!(result["ok"], true);
    let inspect_b = size_b.inspect();
    let part_b = inspect_b["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["name"] == "BK_Geometry_vase")
        .unwrap();
    assert_eq!(part_b["label"], "Sample Vessel (hand edited)");

    let base_size = base_part["bounds"]["max"][0].as_f64().unwrap()
        - base_part["bounds"]["min"][0].as_f64().unwrap();
    let size_a_width =
        part_a["bounds"]["max"][0].as_f64().unwrap() - part_a["bounds"]["min"][0].as_f64().unwrap();
    let size_b_width =
        part_b["bounds"]["max"][0].as_f64().unwrap() - part_b["bounds"]["min"][0].as_f64().unwrap();
    assert!(
        (size_a_width / base_size - 1.5).abs() < 1e-3,
        "{size_a_width} / {base_size}"
    );
    assert!(
        (size_b_width / base_size - 0.75).abs() < 1e-3,
        "{size_b_width} / {base_size}"
    );
    let base_height = base_part["bounds"]["max"][2].as_f64().unwrap()
        - base_part["bounds"]["min"][2].as_f64().unwrap();
    let size_a_height =
        part_a["bounds"]["max"][2].as_f64().unwrap() - part_a["bounds"]["min"][2].as_f64().unwrap();
    assert!((size_a_height / base_height - 1.25).abs() < 1e-3);

    assert_eq!(
        fs::read(&path).unwrap(),
        hash_before,
        "hand edit file changed"
    );
    let source_after = source.inspect();
    approx_value(&source_inspect, &source_after, 0.0, "source");
}

#[test]
fn real_baku_mixed_unsupported_history_emits_partial_script_without_invented_steps() {
    let Some(ba) = ba_executable() else {
        eprintln!("skipping real Baku test: ba 0.7.5 not found");
        return;
    };
    let temp = TempDir::new();
    let runtime = temp.path().join("runtime");
    fs::create_dir_all(&runtime).unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    let geometry_script = repo.join("scripts/geometry.js");
    let edit_script = repo.join("scripts/edit.js");
    let vase_id = "baku-kit/geometry/v1/object/vase";
    let knob_id = "baku-kit/geometry/v1/object/knob";
    let knob_params = json!({
        "op": "revolve",
        "part": "knob",
        "label": "Knob",
        "profile": [[0,0],[0.015,0],[0.02,0.01],[0.02,0.025],[0,0.03]],
        "segments": 24
    });

    let source = BaSession::new(&ba, &runtime, "src-partial");
    assert_eq!(
        source.run_script(&geometry_script, &vase_params().to_string())["result"]["ok"],
        true
    );
    assert_eq!(
        source.run_script(
            &edit_script,
            &json!({"action":"transform","target":vase_id,"translate":[0,0,0.01]}).to_string()
        )["result"]["ok"],
        true
    );
    let native = source.call_params(
        "script.run",
        json!({
            "code": "const me = D.meshes.new('NativeSentinelMesh'); me.from_pydata([[-0.1,-0.1,0],[0.1,-0.1,0],[0,0.1,0]],[],[[0,1,2]]); me.update(); const ob = D.objects.new('NativeSentinel', me); C.scene.collection.objects.link(ob); ob.location = [0.5,0,0]; return { ok: true };",
            "params": {}
        }),
    );
    assert!(native.is_ok(), "{native:?}");
    assert_eq!(
        source.run_script(
            &edit_script,
            &json!({"action":"transform","target":vase_id,"translate":[0,0,0.05]}).to_string()
        )["result"]["ok"],
        true
    );
    assert_eq!(
        source.run_script(&geometry_script, &knob_params.to_string())["result"]["ok"],
        true
    );
    assert_eq!(
        source.run_script(
            &edit_script,
            &json!({"action":"transform","target":knob_id,"translate":[0,0,0.02]}).to_string()
        )["result"]["ok"],
        true
    );
    let source_inspect = source.inspect();

    let records = vec![
        baseline(1, "rev-000001"),
        geometry_record(2, "rev-000002", vase_params()),
        record(
            3,
            "rev-000003",
            "main",
            edit_operation(json!({"action":"transform","target":vase_id,"translate":[0,0,0.01]})),
        ),
        record(4, "rev-000004", "main", json!({"kind": "sync"})),
        record(
            5,
            "rev-000005",
            "main",
            edit_operation(json!({"action":"transform","target":vase_id,"translate":[0,0,0.05]})),
        ),
        geometry_record(6, "rev-000006", knob_params),
        record(
            7,
            "rev-000007",
            "main",
            edit_operation(json!({"action":"transform","target":knob_id,"translate":[0,0,0.02]})),
        ),
    ];
    let outcome = generate_with_context(&records, true, None);
    assert_eq!(outcome.report.status, "partial");
    assert!(!outcome.report.complete);
    assert_eq!(outcome.report.emitted.len(), 4);
    assert_eq!(outcome.report.omitted.len(), 2);
    assert_eq!(
        outcome.report.omitted[0].reason_code,
        "unsupported_native_sync"
    );
    assert_eq!(outcome.report.omitted[1].reason_code, "dependency_blocked");
    assert_eq!(outcome.report.omitted[1].revision, "rev-000005");
    assert!(outcome.report.omitted[1]
        .blocked_by
        .contains(&"rev-000004".to_string()));
    let script = outcome.script.expect("partial script");
    let path = write_generated(temp.path(), "partial.js", &script);
    let generated = BaSession::new(&ba, &runtime, "gen-partial");
    let result = generated
        .run_generated(&path, None)
        .unwrap_or_else(|err| panic!("{err}"));
    assert_eq!(result["ok"], true);
    assert_eq!(result["steps"], 4);
    let generated_inspect = generated.inspect();
    let generated_parts: BTreeSet<&str> = generated_inspect["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| part["name"].as_str().unwrap())
        .collect();
    assert!(generated_parts.contains("BK_Geometry_vase"));
    assert!(generated_parts.contains("BK_Geometry_knob"));
    assert!(!generated_parts.contains("NativeSentinel"));
    let vase_source = source_inspect["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["name"] == "BK_Geometry_vase")
        .unwrap();
    let vase_generated = generated_inspect["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["name"] == "BK_Geometry_vase")
        .unwrap();
    let source_max_z = vase_source["bounds"]["max"][2].as_f64().unwrap();
    let generated_max_z = vase_generated["bounds"]["max"][2].as_f64().unwrap();
    assert!(
        (generated_max_z - 0.28).abs() < 1e-3,
        "generated vase should stop at the pre-sync edit: {generated_max_z}"
    );
    assert!(
        (source_max_z - 0.33).abs() < 1e-3,
        "source vase should include the post-sync edit: {source_max_z}"
    );
}

#[test]
fn real_baku_boolean_before_moving_operand_matches_source() {
    let Some(ba) = ba_executable() else {
        eprintln!("skipping real Baku test: ba 0.7.5 not found");
        return;
    };
    let temp = TempDir::new();
    let runtime = temp.path().join("runtime");
    fs::create_dir_all(&runtime).unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    let geometry_script = repo.join("scripts/geometry.js");
    let edit_script = repo.join("scripts/edit.js");
    let plate = json!({"op":"rounded_box","part":"plate","label":"Plate","size":[0.2,0.2,0.04],"radius":0.005,"segments":2,"location":[0,0,0.1]});
    let cutter = json!({"op":"rounded_box","part":"cutter","label":"Cutter","size":[0.06,0.06,0.12],"radius":0.004,"segments":2,"location":[0.04,0,0.1]});
    let plate_id = "baku-kit/geometry/v1/object/plate";
    let cutter_id = "baku-kit/geometry/v1/object/cutter";
    let boolean =
        json!({"action":"boolean","target":plate_id,"operand":cutter_id,"operation":"difference"});
    let move_cutter = json!({"action":"transform","target":cutter_id,"translate":[0.2,0,0]});

    let source = BaSession::new(&ba, &runtime, "src-boolean-order");
    assert_eq!(
        source.run_script(&geometry_script, &plate.to_string())["result"]["ok"],
        true
    );
    assert_eq!(
        source.run_script(&geometry_script, &cutter.to_string())["result"]["ok"],
        true
    );
    assert_eq!(
        source.run_script(&edit_script, &boolean.to_string())["result"]["ok"],
        true
    );
    assert_eq!(
        source.run_script(&edit_script, &move_cutter.to_string())["result"]["ok"],
        true
    );
    let source_inspect = source.inspect();

    let records = vec![
        baseline(1, "rev-000001"),
        geometry_record(2, "rev-000002", plate),
        geometry_record(3, "rev-000003", cutter),
        record(4, "rev-000004", "main", edit_operation(boolean)),
        record(5, "rev-000005", "main", edit_operation(move_cutter)),
    ];
    let outcome = generate_with_context(&records, true, None);
    assert_eq!(outcome.report.status, "complete", "{:?}", outcome.report);
    let script = outcome.script.expect("boolean script");
    assert_eq!(
        count_occurrences_str(&script, "function bkRunGeometry(rawParams)"),
        1
    );
    assert_eq!(count_occurrences_str(&script, "async function run()"), 1);
    let path = write_generated(temp.path(), "boolean-order.js", &script);
    let generated = BaSession::new(&ba, &runtime, "gen-boolean-order");
    let result = generated
        .run_generated(&path, None)
        .unwrap_or_else(|err| panic!("{err}"));
    assert_eq!(result["steps"], 4);
    compare_inspect_parts(&source_inspect, &generated.inspect());
}

fn count_occurrences_str(haystack: &str, needle: &str) -> usize {
    haystack.match_indices(needle).count()
}

#[test]
fn real_baku_preflight_rejects_invalid_overrides_without_writes() {
    let Some(ba) = ba_executable() else {
        eprintln!("skipping real Baku test: ba 0.7.5 not found");
        return;
    };
    let temp = TempDir::new();
    let runtime = temp.path().join("runtime");
    fs::create_dir_all(&runtime).unwrap();
    let geometry_script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/geometry.js");
    let parts = enclosure_params();
    let mut records = vec![baseline(1, "rev-000001")];
    for (index, params) in parts.iter().enumerate() {
        records.push(geometry_record(
            (index + 2) as u64,
            &format!("rev-{:06}", index + 2),
            params.clone(),
        ));
    }
    let outcome = generate_with_context(&records, true, None);
    let path = write_generated(
        temp.path(),
        "enclosure-preflight.js",
        &outcome.script.clone().unwrap(),
    );

    let session = BaSession::new(&ba, &runtime, "gen-preflight-overrides");
    let sentinel = json!({"op":"rounded_box","part":"sentinel","size":[0.1,0.1,0.1],"radius":0.0,"segments":2});
    assert_eq!(
        session.run_script(&geometry_script, &sentinel.to_string())["result"]["ok"],
        true
    );
    let before = session.inspect();

    let bad_height = serde_json::to_string(&Value::Object(
        parse_overrides(&["enclosure_panel_height=-1".to_string()]).unwrap(),
    ))
    .unwrap();
    let error = session
        .run_generated(&path, Some(&bad_height))
        .expect_err("invalid height override must fail preflight");
    assert!(error.contains("geometry preflight failed"), "{error}");
    assert!(
        error.contains("height must be positive") || error.contains("INVALID_OPTION"),
        "{error}"
    );
    approx_value(&before, &session.inspect(), 0.0, "invalid override scene");

    let bad_name = Value::Object(parse_overrides(&["bogus=1".to_string()]).unwrap()).to_string();
    let error = session
        .run_generated(&path, Some(&bad_name))
        .expect_err("unknown override must fail preflight");
    assert!(error.contains("unknown --set parameter 'bogus'"), "{error}");
    approx_value(&before, &session.inspect(), 0.0, "unknown override scene");
    assert!(session.inspect()["parts"]
        .as_array()
        .unwrap()
        .iter()
        .all(|part| part["name"] == "BK_Geometry_sentinel"
            || part["name"] == "BK_Geometry_sentinel_Root"));
}

#[test]
fn real_baku_imported_name_label_is_omitted_and_exact_id_label_applies() {
    let Some(ba) = ba_executable() else {
        eprintln!("skipping real Baku test: ba 0.7.5 not found");
        return;
    };
    let temp = TempDir::new();
    let runtime = temp.path().join("runtime");
    fs::create_dir_all(&runtime).unwrap();
    let import = json!({
        "kind": "import",
        "version": 1,
        "params": {"action": "import", "path": "alien.glb"}
    });

    let name_only_records = vec![
        baseline(1, "rev-000001"),
        geometry_record(2, "rev-000002", vase_params()),
        record(3, "rev-000003", "main", import.clone()),
        record(
            4,
            "rev-000004",
            "main",
            label_operation(json!({"BK_Geometry_vase": "Only alien"})),
        ),
    ];
    let outcome = generate_with_context(&name_only_records, true, None);
    assert_eq!(outcome.report.status, "partial");
    assert!(!outcome.report.complete);
    let name_label = outcome
        .report
        .omitted
        .iter()
        .find(|entry| entry.revision == "rev-000004")
        .unwrap();
    assert_eq!(name_label.reason_code, "untrusted_label_name");
    assert_eq!(name_label.blocked_by, vec!["rev-000003".to_string()]);
    assert_eq!(name_label.parts, vec!["BK_Geometry_vase".to_string()]);
    let script = outcome.script.unwrap();
    assert!(!script.contains("Only alien"));
    let name_path = write_generated(temp.path(), "name-label.js", &script);
    let name_session = BaSession::new(&ba, &runtime, "gen-import-name-label");
    let result = name_session
        .run_generated(&name_path, None)
        .unwrap_or_else(|err| panic!("{err}"));
    assert_eq!(result["ok"], true);
    let inspect = name_session.inspect();
    let vase = inspect["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["name"] == "BK_Geometry_vase")
        .unwrap();
    assert_eq!(vase["label"], "Sample Vessel");
    assert!(inspect["parts"]
        .as_array()
        .unwrap()
        .iter()
        .all(|part| part["name"] != "Alien"));

    let exact_records = vec![
        baseline(1, "rev-000001"),
        geometry_record(2, "rev-000002", vase_params()),
        record(3, "rev-000003", "main", import),
        record(
            4,
            "rev-000004",
            "main",
            label_operation(json!({"BK_Geometry_vase": "Only alien"})),
        ),
        record(
            5,
            "rev-000005",
            "main",
            label_operation(json!({"baku-kit/geometry/v1/object/vase": "Exact Vase"})),
        ),
    ];
    let outcome = generate_with_context(&exact_records, true, None);
    let script = outcome.script.unwrap();
    assert!(!script.contains("Only alien"));
    assert!(script.contains("Exact Vase"));
    let exact_path = write_generated(temp.path(), "exact-label.js", &script);
    let exact_session = BaSession::new(&ba, &runtime, "gen-import-exact-label");
    let result = exact_session
        .run_generated(&exact_path, None)
        .unwrap_or_else(|err| panic!("{err}"));
    assert_eq!(result["ok"], true);
    let inspect = exact_session.inspect();
    let vase = inspect["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["name"] == "BK_Geometry_vase")
        .unwrap();
    assert_eq!(vase["label"], "Exact Vase");
}

#[test]
fn real_baku_override_units_reject_mismatches_and_handwritten_scripts_work() {
    let Some(ba) = ba_executable() else {
        eprintln!("skipping real Baku test: ba 0.7.5 not found");
        return;
    };
    let temp = TempDir::new();
    let runtime = temp.path().join("runtime");
    fs::create_dir_all(&runtime).unwrap();
    let body = json!({
        "op": "rounded_box",
        "part": "body",
        "label": "Body",
        "size": [0.4, 0.3, 0.2],
        "radius": 0.03,
        "segments": 8
    });
    let records = vec![
        baseline(1, "rev-000001"),
        record(2, "rev-000002", "main", chair_operation()),
        geometry_record(3, "rev-000003", body),
    ];
    let outcome = generate_with_context(&records, true, None);
    assert_eq!(outcome.report.status, "complete");
    let script = outcome.script.unwrap();
    let path = write_generated(temp.path(), "unit-contract.js", &script);

    for bad in [
        "body_segments=8deg",
        "body_segments=8m",
        "seat_width=50deg",
        "backrest_angle=24cm",
    ] {
        let error = parse_run_overrides(&path, &[bad.to_string()]).unwrap_err();
        assert_eq!(error.code, "INVALID_OVERRIDE", "{bad}: {error:?}");
    }
    let overrides = parse_run_overrides(
        &path,
        &[
            "seat_width=50cm".to_string(),
            "body_radius=25mm".to_string(),
            "backrest_angle=24deg".to_string(),
            "body_segments=12".to_string(),
        ],
    )
    .unwrap();
    let generated = BaSession::new(&ba, &runtime, "gen-unit-contract");
    let result = generated
        .run_generated(&path, Some(&Value::Object(overrides).to_string()))
        .unwrap_or_else(|err| panic!("{err}"));
    assert_eq!(result["ok"], true);
    let inspect = generated.inspect();
    let cushion = inspect["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["id"] == "baku-kit/chair/v1/object/seat.cushion")
        .expect("cushion");
    let width = cushion["bounds"]["max"][0].as_f64().unwrap()
        - cushion["bounds"]["min"][0].as_f64().unwrap();
    assert!((width - 0.50).abs() < 1e-3, "cushion width {width}");

    let handwritten = temp.path().join("handwritten.js");
    fs::write(
        &handwritten,
        "return { ok: true, segments: params.segments, angle: params.angle };\n",
    )
    .unwrap();
    let handwritten_params = parse_run_overrides(
        &handwritten,
        &["segments=8deg".to_string(), "angle=24m".to_string()],
    )
    .unwrap();
    assert_eq!(
        Value::Object(handwritten_params.clone()),
        json!({"segments": 8, "angle": 24})
    );
    let session = BaSession::new(&ba, &runtime, "gen-handwritten-units");
    let result = session
        .run_generated(
            &handwritten,
            Some(&Value::Object(handwritten_params).to_string()),
        )
        .unwrap_or_else(|err| panic!("{err}"));
    assert_eq!(result["ok"], true);
    assert_eq!(result["segments"], 8);
    assert_eq!(result["angle"], 24);
}

#[test]
fn real_baku_non_root_native_gap_replays_only_independent_parts() {
    let Some(ba) = ba_executable() else {
        eprintln!("skipping real Baku test: ba 0.7.5 not found");
        return;
    };
    let temp = TempDir::new();
    let runtime = temp.path().join("runtime");
    fs::create_dir_all(&runtime).unwrap();
    let part = |name: &str| {
        json!({
            "op": "rounded_box",
            "part": name,
            "label": name,
            "size": [0.1, 0.1, 0.1],
            "radius": 0.01,
            "segments": 2
        })
    };
    let mut gap_a = geometry_record(2, "rev-000002", part("a"));
    gap_a.gaps = vec![json!({"kind": "native", "detail": "unknown write"})];
    let records = vec![
        baseline(1, "rev-000001"),
        gap_a,
        geometry_record(3, "rev-000003", part("b")),
        record(
            4,
            "rev-000004",
            "main",
            edit_operation(json!({
                "action": "boolean",
                "target": "baku-kit/geometry/v1/object/b",
                "operand": "baku-kit/geometry/v1/object/a",
                "operation": "difference"
            })),
        ),
        record(
            5,
            "rev-000005",
            "main",
            edit_operation(json!({
                "action": "transform",
                "target": "baku-kit/geometry/v1/object/b",
                "translate": [0, 0, 0.1]
            })),
        ),
        geometry_record(6, "rev-000006", part("c")),
    ];
    let outcome = generate_with_context(&records, true, None);
    assert_eq!(outcome.report.status, "partial");
    assert!(!outcome.report.complete);
    assert_eq!(outcome.report.emitted.len(), 2);
    let script = outcome.script.unwrap();
    let path = write_generated(temp.path(), "native-gap.js", &script);
    let generated = BaSession::new(&ba, &runtime, "gen-native-gap");
    let result = generated
        .run_generated(&path, None)
        .unwrap_or_else(|err| panic!("{err}"));
    assert_eq!(result["ok"], true);
    assert_eq!(result["steps"], 2);
    let names: BTreeSet<String> = generated.inspect()["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|part| part["name"].as_str().map(str::to_string))
        .collect();
    assert!(names.contains("BK_Geometry_b"));
    assert!(names.contains("BK_Geometry_c"));
    assert!(!names.contains("BK_Geometry_a"));
}
