use crate::asset_copy::common::{encode_glb, parse_glb};
use crate::runtime::{io_error, protocol::BkError};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::BTreeSet, fs, path::Path};

#[derive(Deserialize)]
struct Motion {
    fps: u32,
    frames: u32,
    tracks: Vec<Track>,
}

#[derive(Deserialize)]
struct Track {
    name: String,
    path: String,
}

fn failed(message: impl Into<String>) -> BkError {
    BkError::state("EXPORT_FAILED", message)
}

fn index(value: &Value) -> Option<usize> {
    value.as_u64()?.try_into().ok()
}

// Baku emits packed float accessors. Check the bytes, not the declared min/max.
fn samples<'a>(
    doc: &Value,
    bin: &'a [u8],
    id: &Value,
    kind: &str,
    width: usize,
) -> Option<&'a [u8]> {
    let accessor = doc["accessors"].get(index(id)?)?;
    let view = doc["bufferViews"].get(index(&accessor["bufferView"])?)?;
    if accessor["componentType"] != 5126
        || accessor["type"] != kind
        || accessor.get("sparse").is_some()
        || view["buffer"] != 0
        || view.get("byteStride").is_some()
    {
        return None;
    }
    let offset = index(view.get("byteOffset").unwrap_or(&json!(0)))?;
    let data = bin.get(offset..)?.get(..index(&view["byteLength"])?)?;
    let start = index(accessor.get("byteOffset").unwrap_or(&json!(0)))?;
    data.get(start..)?
        .get(..index(&accessor["count"])?.checked_mul(width)?)
}

fn valid_sampler(
    doc: &Value,
    bin: &[u8],
    sampler: &Value,
    path: &str,
    duration: f32,
) -> Option<()> {
    let times = samples(doc, bin, &sampler["input"], "SCALAR", 4)?;
    let (kind, width) = if path == "rotation" {
        ("VEC4", 16)
    } else {
        ("VEC3", 12)
    };
    let values = samples(doc, bin, &sampler["output"], kind, width)?;
    if times.len() < 8 || values.len() / width != times.len() / 4 {
        return None;
    }
    let mut last = None;
    for &bytes in times.as_chunks::<4>().0 {
        let t = f32::from_le_bytes(bytes);
        if !t.is_finite() || !last.map_or(t == 0.0, |prev| t > prev) {
            return None;
        }
        last = Some(t);
    }
    ((last? - duration).abs() <= duration * 1e-6).then_some(())
}

pub(super) fn finish(path: &Path, motion: Value) -> Result<(), BkError> {
    let motion: Motion = serde_json::from_value(motion).map_err(|e| failed(e.to_string()))?;
    if motion.fps == 0 || motion.frames < 2 || motion.tracks.is_empty() {
        return Err(failed("Invalid mechanical timeline"));
    }
    let duration = (motion.frames - 1) as f32 / motion.fps as f32;
    let mut expected = BTreeSet::new();
    for track in &motion.tracks {
        if !matches!(track.path.as_str(), "rotation" | "translation")
            || !expected.insert((track.name.as_str(), track.path.as_str()))
        {
            return Err(failed("Invalid or duplicate bk_tracks entry"));
        }
    }
    let bytes = fs::read(path).map_err(|e| io_error(e.to_string()))?;
    let mut glb = parse_glb(&bytes, "animation export").map_err(|e| failed(e.to_string()))?;
    let doc = &mut glb.doc;
    let mut channels = Vec::new();
    let mut samplers = Vec::new();
    let invalid = || failed("Invalid GLB animation channel");
    for clip in doc["animations"].as_array().into_iter().flatten() {
        for channel in clip["channels"].as_array().ok_or_else(invalid)? {
            let target = &channel["target"];
            let node = index(&target["node"]).ok_or_else(invalid)?;
            let name = doc["nodes"][node]["name"].as_str().ok_or_else(invalid)?;
            let path = target["path"].as_str().ok_or_else(invalid)?;
            if !expected.remove(&(name, path)) {
                return Err(failed(format!(
                    "Unexpected or duplicate track: {name}.{path}"
                )));
            }
            let sampler = &clip["samplers"][index(&channel["sampler"]).ok_or_else(invalid)?];
            valid_sampler(doc, &glb.bin, sampler, path, duration).ok_or_else(|| {
                failed(format!(
                    "Invalid {name}.{path} samples; expected 0..{duration} seconds"
                ))
            })?;
            channels.push(json!({"sampler": samplers.len(), "target": target}));
            samplers.push(sampler.clone());
        }
    }
    if let Some((name, path)) = expected.first() {
        return Err(failed(format!("Missing GLB track: {name}.{path}")));
    }
    let scene = index(&doc["scene"]).ok_or_else(|| failed("Missing GLB scene"))?;
    let scene = doc["scenes"]
        .get_mut(scene)
        .ok_or_else(|| failed("Invalid GLB scene"))?;
    scene["extras"] = json!({"bk_fps": motion.fps, "bk_frames": motion.frames});
    doc["animations"] = json!([{"name":"Motion", "channels":channels, "samplers":samplers}]);
    let bytes = encode_glb(doc, Some(&glb.bin)).map_err(|e| failed(e.to_string()))?;
    fs::write(path, bytes).map_err(|e| io_error(e.to_string()))
}

fn import_failed(message: impl Into<String>) -> BkError {
    BkError::state("INVALID_CHARACTER_CLIP", message)
}

fn f32_le(bytes: &[u8]) -> f32 {
    f32::from_le_bytes(bytes.try_into().unwrap())
}

fn float_accessor(
    doc: &Value,
    bin: &[u8],
    id: &Value,
    kind: &str,
    expected_floats: usize,
) -> Result<Vec<f32>, &'static str> {
    let index = |v: &Value| v.as_u64().and_then(|n| usize::try_from(n).ok());
    let accessor = doc["accessors"]
        .get(index(id).ok_or("missing accessor index")?)
        .ok_or("accessor index out of range")?;
    let view = doc["bufferViews"]
        .get(index(&accessor["bufferView"]).ok_or("missing bufferView")?)
        .ok_or("bufferView out of range")?;
    if accessor["componentType"] != 5126
        || accessor["type"] != kind
        || accessor.get("sparse").is_some()
        || view["buffer"] != 0
        || view.get("byteStride").is_some()
    {
        return Err("expected packed float32 GLB accessor");
    }
    let count = index(&accessor["count"]).ok_or("invalid accessor count")?;
    if count
        .checked_mul(match kind {
            "SCALAR" => 1,
            "VEC3" => 3,
            "VEC4" => 4,
            _ => return Err("unsupported accessor type"),
        })
        .ok_or("accessor size overflow")?
        != expected_floats
    {
        return Err("accessor element count differs from timeline");
    }
    let offset = index(view.get("byteOffset").unwrap_or(&json!(0))).ok_or("bad view offset")?
        + index(accessor.get("byteOffset").unwrap_or(&json!(0))).ok_or("bad accessor offset")?;
    let byte_len = expected_floats
        .checked_mul(4)
        .ok_or("byte length overflow")?;
    let raw = bin
        .get(offset..offset + byte_len)
        .ok_or("truncated BIN buffer")?;
    let mut out = Vec::with_capacity(expected_floats);
    for chunk in raw.as_chunks::<4>().0 {
        let v = f32_le(chunk);
        if !v.is_finite() {
            return Err("non-finite sample in GLB animation");
        }
        out.push(v);
    }
    Ok(out)
}

fn node_index(value: &Value) -> Option<usize> {
    value.as_u64().and_then(|n| usize::try_from(n).ok())
}

fn scene_extras(doc: &Value) -> Option<&Value> {
    let scene = node_index(&doc["scene"])?;
    doc["scenes"].get(scene)?.get("extras")
}

fn verify_skeleton(doc: &Value, bones: &Value, rig_name: &str) -> Result<usize, String> {
    let nodes = doc["nodes"].as_array().ok_or("GLB has no nodes")?;
    let rig_matches: Vec<usize> = nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n["name"].as_str() == Some(rig_name) && n.get("mesh").is_none())
        .map(|(i, _)| i)
        .collect();
    if rig_matches.len() != 1 {
        return Err(format!("Expected one armature node named {rig_name}"));
    }
    let rig_node = rig_matches[0];
    let mut parent_of = vec![None; nodes.len()];
    for (i, node) in nodes.iter().enumerate() {
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            for child in children {
                let c = node_index(child).ok_or("Invalid child node index")?;
                if c >= nodes.len() || parent_of[c].is_some() {
                    return Err("Invalid or multiply-parented node in GLB".to_string());
                }
                parent_of[c] = Some(i);
            }
        }
    }
    let bone_list = bones.as_array().ok_or("bk_bones must be an array")?;
    if bone_list.is_empty() {
        return Err("bk_bones must not be empty".to_string());
    }
    let bone_names: BTreeSet<&str> = bone_list
        .iter()
        .filter_map(|b| b["name"].as_str())
        .collect();
    if bone_names.len() != bone_list.len() {
        return Err("Bone names must be present and unique".to_string());
    }
    let mut bone_nodes = std::collections::BTreeMap::new();
    for bone in bone_list {
        let name = bone["name"].as_str().ok_or("Bone missing name")?;
        let parent = match bone.get("parent") {
            Some(p) if !p.is_null() => Some(p.as_str().ok_or("Bone parent must be a string")?),
            _ => None,
        };
        if let Some(p) = parent {
            if !bone_names.contains(p) || p == name {
                return Err(format!("Bone {name} has invalid parent {p}"));
            }
        }
        let length = bone["length"].as_f64().ok_or("Bone missing length")?;
        if !length.is_finite() || length <= 0.0 {
            return Err(format!("Bone {name} has invalid length"));
        }
        for key in ["head", "tail"] {
            let v = bone[key].as_array().ok_or("Bone endpoint missing")?;
            if v.len() != 3 || !v.iter().all(|x| x.as_f64().is_some_and(f64::is_finite)) {
                return Err(format!("Bone {name} has invalid {key}"));
            }
        }
        let candidates: Vec<usize> = nodes
            .iter()
            .enumerate()
            .filter(|(i, n)| {
                n["name"].as_str() == Some(name) && n.get("mesh").is_none() && {
                    let mut cur = Some(*i);
                    while let Some(c) = cur {
                        if c == rig_node {
                            break;
                        }
                        cur = parent_of[c];
                    }
                    cur == Some(rig_node)
                }
            })
            .map(|(i, _)| i)
            .collect();
        if candidates.len() != 1 {
            return Err(format!(
                "Expected one bone node named {name} under {rig_name}"
            ));
        }
        bone_nodes.insert(name, candidates[0]);
    }
    for bone in bone_list {
        let name = bone["name"].as_str().unwrap();
        let node = bone_nodes[name];
        let expected_parent = match bone.get("parent").and_then(Value::as_str) {
            Some(p) => bone_nodes[p],
            None => rig_node,
        };
        if parent_of[node] != Some(expected_parent) {
            return Err(format!("Bone {name} parent differs in exported skeleton"));
        }
    }
    if let Some(skins) = doc.get("skins").and_then(Value::as_array) {
        for skin in skins {
            let joints = skin["joints"].as_array().ok_or("Skin has no joints")?;
            if joints.is_empty()
                || joints
                    .iter()
                    .any(|j| node_index(j).is_none_or(|n| n >= nodes.len()))
            {
                return Err("Skin joints are invalid".to_string());
            }
        }
    }
    Ok(rig_node)
}

fn verify_clip_animation(
    anim: &Value,
    nodes: &[Value],
    doc: &Value,
    bin: &[u8],
    fps: u32,
    frames: u32,
    expected_tracks: &Value,
) -> Result<usize, String> {
    let channels = anim["channels"].as_array().ok_or("Clip has no channels")?;
    let samplers = anim["samplers"].as_array().ok_or("Clip has no samplers")?;
    if channels.is_empty() {
        return Err("Character clip has zero channels".to_string());
    }
    let mut seen = BTreeSet::new();
    let duration = (frames - 1) as f32 / fps as f32;
    for channel in channels {
        let sampler_idx = node_index(&channel["sampler"]).ok_or("Channel missing sampler")?;
        let node_idx = channel["target"]["node"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or("Channel missing node")?;
        let path = channel["target"]["path"]
            .as_str()
            .ok_or("Channel missing path")?;
        let node_name = nodes
            .get(node_idx)
            .and_then(|n| n["name"].as_str())
            .ok_or("Channel target node has no name")?;
        if !seen.insert((node_name.to_owned(), path.to_owned())) {
            return Err(format!("Duplicate channel {node_name}.{path}"));
        }
        let sampler = samplers
            .get(sampler_idx)
            .ok_or("Sampler index out of range")?;
        let times = float_accessor(doc, bin, &sampler["input"], "SCALAR", frames as usize)
            .map_err(str::to_owned)?;
        if (times[0] - 0.0).abs() > 1e-6
            || (times[frames as usize - 1] - duration).abs() > duration * 1e-5 + 1e-5
        {
            return Err(format!(
                "Track {node_name}.{path} does not start at 0 and end at {duration}"
            ));
        }
        for (i, &t) in times.iter().enumerate() {
            let expected_t = i as f32 / fps as f32;
            if (t - expected_t).abs() > 1e-5 + expected_t * 1e-5 {
                return Err(format!(
                    "Track {node_name}.{path} sample {i} time {t} differs from frame grid"
                ));
            }
        }
        match path {
            "rotation" => {
                let values =
                    float_accessor(doc, bin, &sampler["output"], "VEC4", frames as usize * 4)
                        .map_err(str::to_owned)?;
                for q in values.as_chunks::<4>().0 {
                    let norm = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
                    if (norm - 1.0).abs() > 1e-3 {
                        return Err(format!("Non-unit quaternion on {node_name}.rotation"));
                    }
                }
            }
            "translation" | "scale" => {
                float_accessor(doc, bin, &sampler["output"], "VEC3", frames as usize * 3)
                    .map_err(str::to_owned)?;
            }
            "weights" => {
                let mesh_idx = nodes[node_idx]["mesh"]
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or("weights channel targets a node without a mesh")?;
                let targets = doc["meshes"]
                    .get(mesh_idx)
                    .and_then(|m| m["primitives"].get(0))
                    .and_then(|p| p["targets"].as_array())
                    .map(Vec::len)
                    .ok_or("Mesh has no morph targets")?;
                if targets == 0 {
                    return Err(format!("Mesh {node_name} has zero morph targets"));
                }
                float_accessor(
                    doc,
                    bin,
                    &sampler["output"],
                    "SCALAR",
                    frames as usize * targets,
                )
                .map_err(str::to_owned)?;
            }
            other => return Err(format!("Unsupported character channel path: {other}")),
        }
    }
    let expected = expected_tracks
        .as_array()
        .ok_or("expected_tracks must be an array")?;
    for track in expected {
        let node = track["node"]
            .as_str()
            .ok_or("expected track missing node")?;
        let path = track["path"]
            .as_str()
            .ok_or("expected track missing path")?;
        if !seen.contains(&(node.to_owned(), path.to_owned())) {
            return Err(format!("Missing track: {}.{}", node, path));
        }
    }
    Ok(channels.len())
}

fn verify_character_doc(doc: &Value, bin: &[u8], code: &'static str) -> Result<Value, BkError> {
    let fail = |msg: String| BkError::state(code, msg);
    let extras = scene_extras(doc)
        .ok_or_else(|| fail("Character GLB is missing scene extras".to_string()))?;
    if extras["bk_clip_kind"].as_str() != Some("character") {
        return Err(fail(
            "Scene extras bk_clip_kind is not 'character'".to_string(),
        ));
    }
    let fps = extras["bk_fps"]
        .as_u64()
        .filter(|f| *f >= 1 && *f <= 32767)
        .and_then(|f| u32::try_from(f).ok())
        .ok_or_else(|| fail("Invalid bk_fps in character extras".to_string()))?;
    let bones = extras
        .get("bk_bones")
        .ok_or_else(|| fail("Missing bk_bones".to_string()))?;
    let rig_node = extras["bk_rig_node"]
        .as_str()
        .ok_or_else(|| fail("Missing bk_rig_node".to_string()))?;
    let rig_idx = verify_skeleton(doc, bones, rig_node).map_err(fail)?;
    let nodes = doc["nodes"]
        .as_array()
        .ok_or_else(|| fail("Missing nodes".to_string()))?;
    let anims = doc["animations"]
        .as_array()
        .ok_or_else(|| fail("Missing animations".to_string()))?;
    let clips = extras["bk_clips"]
        .as_array()
        .filter(|c| !c.is_empty())
        .ok_or_else(|| fail("Missing bk_clips".to_string()))?;
    let mut summaries = Vec::new();
    let mut seen_clip_names = BTreeSet::new();
    for clip in clips {
        let name = clip["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| fail("Clip missing name".to_string()))?;
        if !seen_clip_names.insert(name) {
            return Err(fail(format!("Duplicate clip name {name}")));
        }
        let clip_fps = clip["fps"].as_u64().unwrap_or(0);
        if clip_fps != u64::from(fps) {
            return Err(fail(format!(
                "Clip {name} fps differs from scene fps {fps}"
            )));
        }
        let frames = clip["frames"]
            .as_u64()
            .filter(|f| *f >= 2 && *f <= 1_048_574)
            .and_then(|f| u32::try_from(f).ok())
            .ok_or_else(|| fail(format!("Clip {name} has invalid frames")))?;
        let matches: Vec<&Value> = anims
            .iter()
            .filter(|a| a["name"].as_str() == Some(name))
            .collect();
        if matches.len() != 1 {
            return Err(fail(format!(
                "Expected one animation named {name}, found {}",
                matches.len()
            )));
        }
        let count = verify_clip_animation(
            matches[0],
            nodes,
            doc,
            bin,
            fps,
            frames,
            &clip["expected_tracks"],
        )
        .map_err(|m| fail(format!("Clip {name}: {m}")))?;
        summaries.push(json!({"name": name, "fps": fps, "frames": frames, "channels": count}));
    }
    Ok(json!({
        "bk_clip_kind": "character",
        "fps": fps,
        "rig_node": nodes[rig_idx]["name"],
        "bones": bones.as_array().map(Vec::len).unwrap_or(0),
        "clips": summaries,
    }))
}

pub(crate) fn verify_character_file(path: &Path) -> Result<Option<Value>, BkError> {
    let bytes = fs::read(path).map_err(|e| io_error(e.to_string()))?;
    let glb = parse_glb(&bytes, "character GLB").map_err(|e| failed(e.to_string()))?;
    let is_character = scene_extras(&glb.doc)
        .and_then(|e| e["bk_clip_kind"].as_str())
        .is_some_and(|k| k == "character");
    if !is_character {
        return Ok(None);
    }
    verify_character_doc(&glb.doc, &glb.bin, "INVALID_CHARACTER_CLIP").map(Some)
}

pub(crate) fn finish_character(path: &Path, report: Value) -> Result<(), BkError> {
    let fps = report["fps"]
        .as_u64()
        .filter(|f| *f >= 1 && *f <= 32767)
        .ok_or_else(|| failed("Character export requires integer fps"))?;
    let clips = report["clips"]
        .as_array()
        .filter(|c| !c.is_empty())
        .ok_or_else(|| failed("Character export requires nonempty clips"))?;
    let bones = report["bones"].clone();
    let rig_node = report["rig_node"].as_str().unwrap_or("").to_owned();
    if rig_node.is_empty() || bones.as_array().is_none_or(Vec::is_empty) {
        return Err(failed("Character export requires rig_node and bones"));
    }
    let bytes = fs::read(path).map_err(|e| io_error(e.to_string()))?;
    let glb = parse_glb(&bytes, "character animation export").map_err(|e| failed(e.to_string()))?;
    let mut doc = glb.doc;
    let raw_anims = doc["animations"].as_array().cloned().unwrap_or_default();
    let mut merged = Vec::new();
    let mut public_clips = Vec::new();
    for clip in clips {
        let name = clip["name"]
            .as_str()
            .ok_or_else(|| failed("Clip missing name"))?;
        let bone_action = clip.get("bone_action").and_then(Value::as_str);
        let face_action = clip.get("face_action").and_then(Value::as_str);
        let frames = clip["frames"]
            .as_u64()
            .filter(|f| *f >= 2 && *f <= 1_048_574)
            .ok_or_else(|| failed("Invalid clip frames"))?;
        if clip["fps"].as_u64() != Some(fps) {
            return Err(failed(format!(
                "Clip {name} fps must equal scene fps {fps}"
            )));
        }
        let bone_anim = match bone_action {
            Some(ba) => Some(
                raw_anims
                    .iter()
                    .find(|a| a["name"].as_str() == Some(ba))
                    .ok_or_else(|| {
                        failed(format!("Missing exported bone action animation: {ba}"))
                    })?,
            ),
            None => None,
        };
        let face_anim = match face_action {
            Some(fa) => Some(
                raw_anims
                    .iter()
                    .find(|a| a["name"].as_str() == Some(fa))
                    .ok_or_else(|| {
                        failed(format!("Missing exported face action animation: {fa}"))
                    })?,
            ),
            None => None,
        };
        if bone_anim.is_none() && face_anim.is_none() {
            return Err(failed(format!(
                "Clip {name} has neither bone_action nor face_action"
            )));
        }
        let aux_actions = clip
            .get("aux_actions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut aux_anims = Vec::new();
        for aux in &aux_actions {
            let action_name = aux["action"]
                .as_str()
                .ok_or_else(|| failed("aux_actions entry missing action"))?;
            let anim = raw_anims
                .iter()
                .find(|a| a["name"].as_str() == Some(action_name))
                .ok_or_else(|| {
                    failed(format!(
                        "Missing exported aux action animation: {action_name}"
                    ))
                })?;
            aux_anims.push(anim);
        }
        if bone_anim.is_none() && face_anim.is_none() && aux_anims.is_empty() {
            return Err(failed(format!("Clip {name} has no actions to export")));
        }
        let mut channels = Vec::new();
        let mut samplers = Vec::new();
        for anim in bone_anim.into_iter().chain(face_anim).chain(aux_anims) {
            for ch in anim["channels"].as_array().into_iter().flatten() {
                channels.push(json!({"sampler": samplers.len(), "target": ch["target"]}));
                samplers
                    .push(anim["samplers"][index(&ch["sampler"]).unwrap_or(usize::MAX)].clone());
            }
        }
        merged.push(json!({"name": name, "channels": channels, "samplers": samplers}));
        public_clips.push(json!({
            "name": name,
            "fps": fps,
            "frames": frames,
            "bone_action": bone_action,
            "face_action": face_action,
            "aux_actions": aux_actions,
            "expected_tracks": clip["expected_tracks"],
        }));
    }
    let scene_idx = index(&doc["scene"]).ok_or_else(|| failed("Missing GLB scene"))?;
    doc["scenes"][scene_idx]["extras"] = json!({
        "bk_fps": fps,
        "bk_frames": public_clips[0]["frames"],
        "bk_clip_kind": "character",
        "bk_active_clip": public_clips[0]["name"],
        "bk_clips": public_clips,
        "bk_bones": bones,
        "bk_rig_node": rig_node,
        "bk_face_shape_keys": report.get("face_shape_keys").cloned().unwrap_or_else(|| json!([])),
        "bk_face_bones": report.get("face_bones").cloned().unwrap_or_else(|| json!([])),
        "bk_body_bones": report.get("body_bones").cloned().unwrap_or_else(|| json!([])),
    });
    doc["animations"] = json!(merged);
    verify_character_doc(&doc, &glb.bin, "EXPORT_FAILED")?;
    let encoded = encode_glb(&doc, Some(&glb.bin)).map_err(|e| failed(e.to_string()))?;
    fs::write(path, encoded).map_err(|e| io_error(e.to_string()))
}

pub(crate) struct CharacterImport {
    _temp: tempfile::TempDir,
    pub import_path: std::path::PathBuf,
    pub params: Value,
}

pub(crate) fn prepare_character_import(source: &Path) -> Result<Option<CharacterImport>, BkError> {
    let bytes = fs::read(source).map_err(|e| io_error(e.to_string()))?;
    let glb = parse_glb(&bytes, "character GLB").map_err(|e| failed(e.to_string()))?;
    if scene_extras(&glb.doc).and_then(|e| e["bk_clip_kind"].as_str()) != Some("character") {
        return Ok(None);
    }
    let extras = scene_extras(&glb.doc).unwrap().clone();
    verify_character_doc(&glb.doc, &glb.bin, "INVALID_CHARACTER_CLIP")?;
    let fps = extras["bk_fps"].as_u64().unwrap() as u32;
    let nodes = glb.doc["nodes"].as_array().unwrap();
    let clips_meta = extras["bk_clips"].as_array().unwrap();
    let frames_for = |name: &str| -> usize {
        clips_meta
            .iter()
            .find(|c| c["name"].as_str() == Some(name))
            .and_then(|c| c["frames"].as_u64())
            .unwrap_or(0) as usize
    };
    let mut shape_tracks = Vec::new();
    for anim in glb.doc["animations"].as_array().into_iter().flatten() {
        let anim_name = anim["name"].as_str().unwrap_or("");
        let frames = frames_for(anim_name);
        for ch in anim["channels"].as_array().into_iter().flatten() {
            if ch["target"]["path"].as_str() != Some("weights") {
                continue;
            }
            let node_idx = node_index(&ch["target"]["node"]).unwrap();
            let node_name = nodes[node_idx]["name"].as_str().unwrap_or("");
            let mesh_idx = node_index(&nodes[node_idx]["mesh"]).unwrap();
            let mesh = &glb.doc["meshes"][mesh_idx];
            let targets = mesh["primitives"][0]["targets"]
                .as_array()
                .map(Vec::len)
                .unwrap_or(0);
            let names: Vec<Value> = mesh["extras"]["targetNames"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            if names.len() != targets || frames == 0 || targets == 0 {
                return Err(import_failed(format!(
                    "weights track on {node_name} has missing targetNames metadata"
                )));
            }
            let sampler = &anim["samplers"][node_index(&ch["sampler"]).unwrap()];
            let times = float_accessor(&glb.doc, &glb.bin, &sampler["input"], "SCALAR", frames)
                .map_err(import_failed)?;
            let raw = float_accessor(
                &glb.doc,
                &glb.bin,
                &sampler["output"],
                "SCALAR",
                frames * targets,
            )
            .map_err(import_failed)?;
            let values: Vec<Vec<f32>> = raw.chunks_exact(targets).map(|c| c.to_vec()).collect();
            shape_tracks.push(json!({
                "clip": anim_name,
                "node": node_name,
                "target_names": names,
                "times": times,
                "values": values,
            }));
        }
    }
    let mut stripped = glb.doc.clone();
    let mut has_bone_clips = std::collections::BTreeSet::new();
    let mut kept_anims = Vec::new();
    for anim in glb.doc["animations"].as_array().into_iter().flatten() {
        let kept_channels: Vec<Value> = anim["channels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|ch| ch["target"]["path"].as_str() != Some("weights"))
            .cloned()
            .collect();
        if !kept_channels.is_empty() {
            if let Some(name) = anim["name"].as_str() {
                has_bone_clips.insert(name.to_owned());
            }
            let mut a = anim.clone();
            a["channels"] = json!(kept_channels);
            kept_anims.push(a);
        }
    }
    stripped["animations"] = json!(kept_anims);
    let temp = tempfile::tempdir().map_err(|e| io_error(e.to_string()))?;
    let import_path = temp.path().join("rig_import.glb");
    let encoded = encode_glb(&stripped, Some(&glb.bin)).map_err(|e| failed(e.to_string()))?;
    fs::write(&import_path, encoded).map_err(|e| io_error(e.to_string()))?;
    let clips_with_flags: Vec<Value> = clips_meta
        .iter()
        .map(|c| {
            let mut c = c.clone();
            c["has_bone_action"] = json!(c["name"]
                .as_str()
                .is_some_and(|n| has_bone_clips.contains(n)));
            c
        })
        .collect();
    Ok(Some(CharacterImport {
        _temp: temp,
        import_path,
        params: json!({
            "fps": fps,
            "rig_node": extras["bk_rig_node"],
            "bones": extras["bk_bones"],
            "clips": clips_with_flags,
            "shape_tracks": shape_tracks,
            "face_shape_keys": extras.get("bk_face_shape_keys").cloned().unwrap_or_else(|| json!([])),
            "face_bones": extras.get("bk_face_bones").cloned().unwrap_or_else(|| json!([])),
            "body_bones": extras.get("bk_body_bones").cloned().unwrap_or_else(|| json!([])),
        }),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_checks_both_tracks_against_binary_times_before_rewriting() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("asset.glb");
        let motion = json!({"fps":24,"frames":37,"tracks":[
            {"name":"Door","path":"rotation"}, {"name":"Rail","path":"translation"}
        ]});
        let mut doc = json!({
            "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0,1]}],
            "nodes":[{"name":"Rail"},{"name":"Door"}],
            "buffers":[{"byteLength":72}], "bufferViews":[{"buffer":0,"byteLength":72}],
            "accessors":[
                {"bufferView":0,"type":"SCALAR","count":2,"componentType":5126,"max":[1.5],"min":[0]},
                {"bufferView":0,"byteOffset":8,"type":"SCALAR","count":2,"componentType":5126,"max":[1.5],"min":[0]},
                {"bufferView":0,"byteOffset":16,"type":"VEC3","count":2,"componentType":5126},
                {"bufferView":0,"byteOffset":40,"type":"VEC4","count":2,"componentType":5126}
            ],
            "animations":[
                {"channels":[{"sampler":0,"target":{"node":1,"path":"rotation"}}],"samplers":[{"input":0,"output":3}]},
                {"channels":[{"sampler":0,"target":{"node":0,"path":"translation"}}],"samplers":[{"input":1,"output":2}]}
            ]
        });
        let mut bin = [0; 72];
        bin[4..8].copy_from_slice(&1.5f32.to_le_bytes());
        bin[12..16].copy_from_slice(&1.5f32.to_le_bytes());
        fs::write(&file, encode_glb(&doc, Some(&bin)).unwrap()).unwrap();
        finish(&file, motion.clone()).unwrap();
        let result = parse_glb(&fs::read(&file).unwrap(), "merged").unwrap();
        assert_eq!(result.bin, bin);
        assert_eq!(
            result.doc["scenes"][0]["extras"],
            json!({"bk_fps":24,"bk_frames":37})
        );
        let clips = result.doc["animations"].as_array().unwrap();
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0]["channels"][1]["sampler"], 1);
        assert_eq!(clips[0]["samplers"][1]["output"], 2);

        bin[12..16].copy_from_slice(&1.0f32.to_le_bytes());
        fs::write(&file, encode_glb(&doc, Some(&bin)).unwrap()).unwrap();
        assert!(finish(&file, motion.clone())
            .unwrap_err()
            .message
            .contains("Rail.translation"));

        doc["animations"].as_array_mut().unwrap().pop();
        let missing = encode_glb(&doc, Some(&bin)).unwrap();
        fs::write(&file, &missing).unwrap();
        assert_eq!(
            finish(&file, motion).unwrap_err().message,
            "Missing GLB track: Rail.translation"
        );
        assert_eq!(fs::read(file).unwrap(), missing);
    }

    fn sample_character_doc() -> (Value, Vec<u8>, Value) {
        // times [0, 0.25] (2 frames at 4 fps? frames=3 -> [0, 0.25, 0.5]) -> 3 frames
        let mut bin = Vec::new();
        for f in [0.0f32, 0.25, 0.5] {
            bin.extend_from_slice(&f.to_le_bytes());
        }
        let rot_offset = bin.len();
        for q in [
            [1.0f32, 0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
            [1.0, 0.0, 0.0, 0.0],
        ] {
            for v in q {
                bin.extend_from_slice(&v.to_le_bytes());
            }
        }
        let w_offset = bin.len();
        for w in [0.0f32, 0.5, 1.0] {
            bin.extend_from_slice(&w.to_le_bytes());
        }
        let doc = json!({
            "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0]}],
            "nodes": [
                {"name": "Rig", "children": [1]},
                {"name": "hips", "children": []},
                {"name": "Body", "mesh": 0, "skin": 0}
            ],
            "skins": [{"joints": [1]}],
            "meshes": [{"primitives": [{"attributes": {}, "targets": [{"POSITION": 1}]}], "extras": {"targetNames": ["Smile"]}}],
            "scenes_extras_unused": null,
            "buffers": [{"byteLength": bin.len()}],
            "bufferViews": [{"buffer": 0, "byteLength": bin.len()}],
            "accessors": [
                {"bufferView": 0, "componentType": 5126, "count": 3, "type": "SCALAR"},
                {"bufferView": 0, "byteOffset": rot_offset, "componentType": 5126, "count": 3, "type": "VEC4"},
                {"bufferView": 0, "byteOffset": w_offset, "componentType": 5126, "count": 3, "type": "SCALAR"}
            ],
            "animations": [
                {"name": "Walk.Body", "samplers": [{"input": 0, "output": 1}], "channels": [{"sampler": 0, "target": {"node": 1, "path": "rotation"}}]},
                {"name": "Walk.Face", "samplers": [{"input": 0, "output": 2}], "channels": [{"sampler": 0, "target": {"node": 2, "path": "weights"}}]}
            ]
        });
        let mut d = doc;
        d["scenes"][0]["nodes"] = json!([0, 2]);
        let report = json!({
            "fps": 4, "rig_node": "Rig",
            "bones": [{"name": "hips", "parent": null, "head": [0,0,0], "tail": [0,0,0.3], "length": 0.3}],
            "clips": [{
                "name": "Walk", "bone_action": "Walk.Body", "face_action": "Walk.Face",
                "fps": 4, "frames": 3,
                "expected_tracks": [{"node": "hips", "path": "rotation"}, {"node": "Body", "path": "weights"}]
            }],
            "face_shape_keys": ["Smile"], "face_bones": [], "body_bones": ["hips"]
        });
        (d, bin, report)
    }

    #[test]
    fn character_finish_merges_tracks_and_verifier_rejects_dropped_or_stale_tracks() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("char.glb");
        let (doc, bin, report) = sample_character_doc();
        fs::write(&file, encode_glb(&doc, Some(&bin)).unwrap()).unwrap();
        finish_character(&file, report).unwrap();
        assert!(verify_character_file(&file).unwrap().is_some());

        let mut saved = parse_glb(&fs::read(&file).unwrap(), "saved").unwrap();
        assert_eq!(saved.doc["animations"].as_array().unwrap().len(), 1);
        assert_eq!(saved.doc["animations"][0]["name"], "Walk");
        assert_eq!(
            saved.doc["animations"][0]["channels"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            saved.doc["scenes"][0]["extras"]["bk_clip_kind"],
            json!("character")
        );

        // Drop the morph weights channel: verifier and import preparation must both refuse and leave file unchanged.
        saved.doc["animations"][0]["channels"]
            .as_array_mut()
            .unwrap()
            .pop();
        let broken = encode_glb(&saved.doc, Some(&saved.bin)).unwrap();
        fs::write(&file, &broken).unwrap();
        assert!(verify_character_file(&file).is_err());
        assert_eq!(fs::read(&file).unwrap(), broken);

        // Missing bone action animation during finish must also leave an existing destination untouched.
        let good = encode_glb(&sample_character_doc().0, Some(&bin)).unwrap();
        fs::write(&file, &good).unwrap();
        let mut bad_report = sample_character_doc().2;
        bad_report["clips"][0]["bone_action"] = json!("AbsentAction");
        assert!(finish_character(&file, bad_report).is_err());
        assert_eq!(fs::read(&file).unwrap(), good);
    }

    #[test]
    fn character_import_preparation_strips_weights_and_preserves_bone_channels() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.glb");
        let (doc, bin, report) = sample_character_doc();
        fs::write(&src, encode_glb(&doc, Some(&bin)).unwrap()).unwrap();
        finish_character(&src, report).unwrap();

        let prepared = prepare_character_import(&src).unwrap().unwrap();
        assert!(prepared.import_path.is_file());
        let stripped = parse_glb(&fs::read(&prepared.import_path).unwrap(), "stripped").unwrap();
        let channels = stripped.doc["animations"][0]["channels"]
            .as_array()
            .unwrap();
        assert_eq!(channels.len(), 1);
        assert_eq!(channels[0]["target"]["path"], "rotation");
        assert_eq!(prepared.params["clips"][0]["has_bone_action"], json!(true));
        assert_eq!(prepared.params["shape_tracks"].as_array().unwrap().len(), 1);
        assert_eq!(
            prepared.params["shape_tracks"][0]["target_names"][0],
            "Smile"
        );
    }
}
