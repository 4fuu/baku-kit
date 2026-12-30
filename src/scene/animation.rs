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
}
