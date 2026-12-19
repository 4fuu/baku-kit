#!/usr/bin/env bash
# Regression test for scripts/studio.js with real standalone Baku 0.7.5 CPU.
#
# Requires BK_BA=/path/to/ba (or ba on PATH) and python3. Uses only Python's
# standard library to decode PNGs and verify target visibility, material A/B
# and same-material control evidence, source isolation and cleanup.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
STUDIO="$REPO_ROOT/scripts/studio.js"
GLB_JS="$REPO_ROOT/scripts/glb.js"
INSPECT_JS="$REPO_ROOT/scripts/inspect.js"

BA="${BK_BA:-ba}"
if ! command -v "$BA" >/dev/null 2>&1 && [ ! -x "$BA" ]; then
  echo "tests/studio.sh: Baku 0.7.5 not found; set BK_BA or add ba to PATH (see docs/runtime.md)" >&2
  exit 2
fi
command -v python3 >/dev/null 2>&1 || { echo "tests/studio.sh: python3 is required" >&2; exit 2; }
VERSION="$("$BA" --version)"
case "$VERSION" in
  "ba 0.7.5 "*) ;;
  *)
    echo "tests/studio.sh: requires Baku 0.7.5, got: $VERSION" >&2
    exit 2
    ;;
esac
[ -f "$STUDIO" ] || { echo "tests/studio.sh: missing $STUDIO" >&2; exit 2; }

WORK="$(mktemp -d "${TMPDIR:-/tmp}/bk-studio-test.XXXXXX")"
RT_SRC="$WORK/rt-src"
RT_FRESH="$WORK/rt-fresh"
STAGING="$WORK/staging"
mkdir -p "$RT_SRC" "$RT_FRESH" "$STAGING/web" "$STAGING/renders"

KEEP="${KEEP:-0}"
cleanup() {
  for session in build; do
    "$BA" --runtime-dir "$RT_SRC" --session "$session" session.shutdown >/dev/null 2>&1 || true
  done
  for session in main zero guard panel empty; do
    "$BA" --runtime-dir "$RT_FRESH" --session "$session" session.shutdown >/dev/null 2>&1 || true
  done
  if [ "$KEEP" = "1" ]; then
    printf 'kept studio work directory: %s\n' "$WORK"
  else
    rm -rf "$WORK"
  fi
}
trap cleanup EXIT

src_ba() { "$BA" --runtime-dir "$RT_SRC" --session build "$@"; }
fresh_ba() {
  local session="$1"
  shift
  "$BA" --runtime-dir "$RT_FRESH" --session "$session" "$@"
}

fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
log() { printf '== %s\n' "$*"; }

# Extract and validate one Baku script.run result into a JSON file.
save_result() {
  local input="$1" output="$2"
  python3 - "$input" "$output" <<'PY'
import json, sys
src, dst = sys.argv[1], sys.argv[2]
with open(src, encoding="utf-8") as f:
    doc = json.load(f)
assert doc.get("truncated") is False, doc
assert isinstance(doc.get("result"), (dict, list)), doc
with open(dst, "w", encoding="utf-8") as f:
    json.dump(doc["result"], f, sort_keys=True, indent=2)
    f.write("\n")
PY
}

# Hash fixture files and source GLB before/after studio runs.
tree_hash() {
  local dir="$1"
  (cd "$dir" && find . -type f -print0 | sort -z | xargs -0 sha256sum) | sha256sum | cut -d' ' -f1
}

# ---------------------------------------------------------------------------
# Independent PNG decoder and studio evidence checks (Python stdlib only).
# ---------------------------------------------------------------------------
cat > "$WORK/check_studio.py" <<'PY'
import hashlib
import json
import math
import os
import struct
import sys
import zlib


def need(condition, message):
    if not condition:
        raise AssertionError(message)


def decode_png(path):
    data = open(path, "rb").read()
    need(data[:8] == b"\x89PNG\r\n\x1a\n", path + ": bad PNG signature")
    pos = 8
    idat = []
    width = height = bit_depth = color_type = None
    saw_iend = False
    while pos < len(data):
        need(pos + 8 <= len(data), path + ": truncated chunk header")
        length, ctype = struct.unpack(">I4s", data[pos:pos + 8])
        pos += 8
        need(pos + length + 4 <= len(data), path + ": truncated chunk")
        payload = data[pos:pos + length]
        pos += length
        crc, = struct.unpack(">I", data[pos:pos + 4])
        pos += 4
        need(zlib.crc32(ctype + payload) & 0xffffffff == crc, path + ": bad chunk CRC")
        if ctype == b"IHDR":
            width, height, bit_depth, color_type, comp, filt, interlace = struct.unpack(">IIBBBBB", payload)
            need((comp, filt, interlace) == (0, 0, 0), path + ": unsupported PNG layout")
        elif ctype == b"IDAT":
            idat.append(payload)
        elif ctype == b"IEND":
            saw_iend = True
            break
    need(saw_iend and pos == len(data), path + ": incomplete PNG")
    need(bit_depth == 8 and color_type in (2, 6), path + ": expected 8-bit RGB/RGBA PNG")
    bpp = 3 if color_type == 2 else 4
    raw = zlib.decompress(b"".join(idat))
    stride = width * bpp
    need(len(raw) == height * (stride + 1), path + ": unexpected decompressed size")
    out = bytearray(height * stride)
    prev = bytearray(stride)
    for y in range(height):
        start = y * (stride + 1)
        filt = raw[start]
        line = bytearray(raw[start + 1:start + 1 + stride])
        for i in range(stride):
            a = line[i - bpp] if i >= bpp else 0
            b = prev[i]
            c = prev[i - bpp] if i >= bpp else 0
            x = line[i]
            if filt == 0:
                value = x
            elif filt == 1:
                value = (x + a) & 255
            elif filt == 2:
                value = (x + b) & 255
            elif filt == 3:
                value = (x + ((a + b) // 2)) & 255
            elif filt == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                pred = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
                value = (x + pred) & 255
            else:
                raise AssertionError(path + ": unknown PNG filter")
            line[i] = value
        out[y * stride:(y + 1) * stride] = line
        prev = line
    if bpp == 3:
        rgb = bytes(out)
    else:
        need(all(out[i] == 255 for i in range(3, len(out), 4)), path + ": non-opaque RGBA pixels")
        rgb = bytearray(width * height * 3)
        for i in range(width * height):
            rgb[3 * i:3 * i + 3] = out[4 * i:4 * i + 3]
        rgb = bytes(rgb)
    return width, height, bpp, rgb


def luma(r, g, b):
    return (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0


def image_info(path, resolution):
    width, height, bpp, rgb = decode_png(path)
    data = open(path, "rb").read()
    need((width, height) == (resolution, resolution), path + ": wrong dimensions")
    border = {}
    for x in range(width):
        for y in (0, height - 1):
            i = (y * width + x) * 3
            key = (rgb[i], rgb[i + 1], rgb[i + 2])
            border[key] = border.get(key, 0) + 1
    for y in range(height):
        for x in (0, width - 1):
            i = (y * width + x) * 3
            key = (rgb[i], rgb[i + 1], rgb[i + 2])
            border[key] = border.get(key, 0) + 1
    background = sorted(border.items(), key=lambda item: (-item[1], item[0]))[0][0]
    border_total = sum(border.values())
    background_fraction = border[background] / border_total
    colors = set()
    luma_min, luma_max = 1e9, -1.0
    luma_sum = 0.0
    luma_sq = 0.0
    foreground = 0
    total = width * height
    for i in range(total):
        r, g, b = rgb[3 * i], rgb[3 * i + 1], rgb[3 * i + 2]
        colors.add((r, g, b))
        value = luma(r, g, b)
        luma_min = min(luma_min, value)
        luma_max = max(luma_max, value)
        luma_sum += value
        luma_sq += value * value
        if max(abs(r - background[0]), abs(g - background[1]), abs(b - background[2])) > 8:
            foreground += 1
    luma_mean = luma_sum / total
    luma_std = math.sqrt(max(0.0, luma_sq / total - luma_mean * luma_mean))
    min_foreground = max(16, total // 10000)
    non_empty = (
        bpp in (3, 4)
        and len(colors) >= 2
        and (luma_max - luma_min) > 0.01
        and foreground >= min_foreground
    )
    return {
        "path": path,
        "sha256": hashlib.sha256(data).hexdigest(),
        "bytes": len(data),
        "width": width,
        "height": height,
        "channels": bpp,
        "rgb": rgb,
        "unique_colors": len(colors),
        "luma_min": luma_min,
        "luma_max": luma_max,
        "luma_mean": luma_mean,
        "luma_std": luma_std,
        "background": background,
        "background_fraction": background_fraction,
        "foreground_pixels": foreground,
        "foreground_fraction": foreground / total,
        "non_empty": non_empty,
    }


def mask_from_image(info):
    width = info["width"]
    rgb = info["rgb"]
    mask = bytearray(width * info["height"])
    pixels = 0
    min_x = width
    min_y = info["height"]
    max_x = max_y = -1
    sum_x = sum_y = 0.0
    for i in range(width * info["height"]):
        r, g, b = rgb[3 * i], rgb[3 * i + 1], rgb[3 * i + 2]
        if luma(r, g, b) >= 0.5:
            mask[i] = 1
            pixels += 1
            x, y = i % width, i // width
            min_x, min_y = min(min_x, x), min(min_y, y)
            max_x, max_y = max(max_x, x), max(max_y, y)
            sum_x += x
            sum_y += y
    need(pixels > 0, "mask render has no white target pixels")
    margins = [min_x, min_y, width - 1 - max_x, info["height"] - 1 - max_y]
    coverage = pixels / (width * info["height"])
    centroid = [sum_x / pixels, sum_y / pixels]
    need(pixels >= max(16, (width * info["height"]) // 200), "mask target is too small")
    need(coverage <= 0.95, "mask target fills the frame")
    need(min(margins) >= 1, "mask target touches or is clipped by the frame edge: %r" % (margins,))
    center_x = (width - 1) / 2.0
    center_y = (info["height"] - 1) / 2.0
    need(abs(centroid[0] - center_x) <= 0.35 * width, "mask target centroid is off-center")
    need(abs(centroid[1] - center_y) <= 0.35 * info["height"], "mask target centroid is off-center")
    return {
        "mask": mask,
        "pixels": pixels,
        "coverage": coverage,
        "bbox": [min_x, min_y, max_x, max_y],
        "margins": margins,
        "centroid": centroid,
    }


def region_stats(info, mask_info):
    width = info["width"]
    rgb = info["rgb"]
    mask = mask_info["mask"]
    background = info["background"]
    count = differs = 0
    channels = [0, 0, 0]
    colors = set()
    luma_sum = luma_sq = 0.0
    for i in range(width * info["height"]):
        if not mask[i]:
            continue
        count += 1
        r, g, b = rgb[3 * i], rgb[3 * i + 1], rgb[3 * i + 2]
        channels[0] += r
        channels[1] += g
        channels[2] += b
        colors.add((r, g, b))
        value = luma(r, g, b)
        luma_sum += value
        luma_sq += value * value
        if max(abs(r - background[0]), abs(g - background[1]), abs(b - background[2])) > 8:
            differs += 1
    need(count > 0, "target mask region has no pixels")
    mean = [channel / count for channel in channels]
    luma_mean = luma_sum / count
    luma_std = math.sqrt(max(0.0, luma_sq / count - luma_mean * luma_mean))
    return {
        "pixels": count,
        "mean_rgb": mean,
        "luma_std": luma_std,
        "distinct_colors": len(colors),
        "differs_fraction": differs / count,
    }


def compare_images(left, right, mask_info):
    width = left["width"]
    total = width * left["height"]
    a, b = left["rgb"], right["rgb"]
    changed = changed_sig = inside = inside_sig = outside = 0
    max_delta = 0
    delta_sum = 0
    mask = mask_info["mask"]
    radius = 3
    dilated = bytearray(total)
    for i in range(total):
        if not mask[i]:
            continue
        x, y = i % width, i // width
        for dy in range(-radius, radius + 1):
            yy = y + dy
            if yy < 0 or yy >= left["height"]:
                continue
            row = yy * width
            for dx in range(-radius, radius + 1):
                xx = x + dx
                if 0 <= xx < width:
                    dilated[row + xx] = 1
    outside_dilated = outside_dilated_sig = 0
    for i in range(total):
        o = 3 * i
        delta = max(abs(a[o] - b[o]), abs(a[o + 1] - b[o + 1]), abs(a[o + 2] - b[o + 2]))
        delta_sum += abs(a[o] - b[o]) + abs(a[o + 1] - b[o + 1]) + abs(a[o + 2] - b[o + 2])
        max_delta = max(max_delta, delta)
        if delta == 0:
            continue
        changed += 1
        if delta >= 8:
            changed_sig += 1
        if mask[i]:
            inside += 1
            if delta >= 8:
                inside_sig += 1
        else:
            outside += 1
            if not dilated[i]:
                outside_dilated += 1
                if delta >= 8:
                    outside_dilated_sig += 1
    return {
        "changed": changed,
        "changed_significant": changed_sig,
        "inside_mask": inside,
        "inside_mask_significant": inside_sig,
        "outside_mask": outside,
        "outside_dilated_mask": outside_dilated,
        "outside_dilated_mask_significant": outside_dilated_sig,
        "max_channel_delta": max_delta,
        "mean_channel_delta": delta_sum / (total * 3.0),
    }


def target_contribution(primary, no_target, mask_info):
    width = primary["width"]
    rgb_a, rgb_b, mask = primary["rgb"], no_target["rgb"], mask_info["mask"]
    changed = significant = mask_pixels = 0
    delta_sum = 0
    max_delta = 0
    for i in range(width * primary["height"]):
        if not mask[i]:
            continue
        mask_pixels += 1
        o = 3 * i
        d = max(abs(rgb_a[o] - rgb_b[o]), abs(rgb_a[o + 1] - rgb_b[o + 1]),
                abs(rgb_a[o + 2] - rgb_b[o + 2]))
        max_delta = max(max_delta, d)
        delta_sum += abs(rgb_a[o] - rgb_b[o]) + abs(rgb_a[o + 1] - rgb_b[o + 1]) + abs(rgb_a[o + 2] - rgb_b[o + 2])
        if d > 0:
            changed += 1
        if d >= 8:
            significant += 1
    return {
        "mask_pixels": mask_pixels,
        "changed": changed,
        "significant": significant,
        "max_channel_delta": max_delta,
        "mean_channel_delta": delta_sum / (mask_pixels * 3.0) if mask_pixels else 0.0,
    }


def color_distance(a, b):
    return math.sqrt(sum((a[i] - b[i]) ** 2 for i in range(3)))


def main():
    out_dir, result_path, target_id, resolution, samples, seed, dims_spec, mode = sys.argv[1:9]
    resolution, samples, seed = int(resolution), int(samples), int(seed)
    expected_dims = [float(value) for value in dims_spec.split(",")] if dims_spec != "-" else None
    doc = json.load(open(result_path, encoding="utf-8"))
    if isinstance(doc, dict) and "result" in doc:
        need(doc.get("truncated") is False, "Baku result was truncated")
        result = doc["result"]
    else:
        result = doc
    need(result.get("schema") == "bk.studio.capture/1", "capture schema")
    need(result.get("action") == "capture", "capture action")
    need(result.get("out_dir") == out_dir, "out_dir echo")
    target = result["target"]
    need(target["id"] == target_id and target["type"] == "MESH", "target identity")
    need(target["triangles"] > 0 and target["vertices"] > 0, "target geometry counts")
    need(target["opaque"] is True and target["opacity_policy"] == "opaque_only",
         "target opacity policy")
    contract = result["asset_contract"]
    need(contract["schema"] == "bk.glb.contract/1" and contract["active_scene"] == 0,
         "asset contract schema")
    contract_nodes = {node["bk_id"]: node for node in contract["nodes"]}
    need(target_id in contract_nodes, "target missing from raw GLB contract")
    target_contract = contract_nodes[target_id]
    target_slots = target_contract["slots"]
    culling = result["culling"]
    need(culling["policy"] == "raw_primitive_double_sided_default_false"
         and culling["importer_slot_mapping_verified"] is True
         and culling["primary_a_b_control_and_masks_consistent"] is True, "culling report")
    used_materials = target["used_materials"]
    need(isinstance(used_materials, list) and len(used_materials) > 0, "target used materials")
    need(all(item["opaque"] is True and "raw_material_index" in item and "double_sided" in item
             for item in used_materials), "target raw material bindings")
    opacity = result["opacity"]
    need(opacity["policy"] == "opaque_only" and opacity["target_opaque"] is True
         and opacity["scene_visible_opaque"] is True, "opacity summary")
    need(all(item["opaque"] is True and "raw_material_index" in item and "double_sided" in item
             for item in opacity["visible_materials"]),
         "non-opaque or unbound scene material reported")
    if mode == "main":
        need(any(item["name"] == "ShellPaint" and item["raw_material_index"] == 0
                 for item in used_materials),
             "main fixture target material must be actually used on the target")
        need(any(slot["material_index"] == 0 and slot["double_sided"] is True
                 for slot in target_slots), "main fixture raw doubleSided contract")
    if mode == "unused":
        need(all(item["name"] != "ShellPaint.001" for item in opacity["visible_materials"]),
             "unused ShellPaint.001 leaked into used material findings")
        need(all(slot["material_index"] == 0 for slot in target_slots),
             "unused transparent material index leaked into target contract")
    if mode == "panel_low":
        need(all(slot["double_sided"] is False for slot in target_slots),
             "single-sided front panel contract")
    if mode == "double":
        need(any(slot["double_sided"] is True for slot in target_slots),
             "double-sided control contract")
    if expected_dims is not None:
        got = target["dimensions_m"]
        need(len(got) == 3 and all(abs(got[i] - expected_dims[i]) <= 1e-4 for i in range(3)),
             "target dimensions %r, expected %r" % (got, expected_dims))
    locked_spec = result["locked_spec"]
    need((locked_spec["resolution"], locked_spec["samples"], locked_spec["seed"]) ==
         (resolution, samples, seed), "locked spec request values")
    need(len(locked_spec["lights"]) == 3 and locked_spec["lens_mm"] == 50.0, "locked rig spec")
    variants = result["variants"]
    need([v["name"] for v in variants] ==
         ["primary", "material_a", "material_b", "material_control"], "variant names and order")
    need(result["locked_identical"] is True, "locked_identical flag")
    locked0 = variants[0]["locked"]
    for variant in variants[1:]:
        need(variant["locked"] == locked0, "variant locked settings differ: " + variant["name"])
    need(locked0["target"]["id"] == target_id, "locked target id")
    render = locked0["render"]
    need((render["engine"], render["device"]) == ("CYCLES", "CPU"), "locked engine/device")
    need((render["width" if "width" in render else "resolution_x"],
          render["height" if "height" in render else "resolution_y"]) == (resolution, resolution),
         "locked resolution")
    need((render["samples"], render["seed"]) == (samples, seed), "locked samples/seed")
    need(render["use_denoising"] is False and render["use_adaptive_sampling"] is False
         and render["use_animated_seed"] is False, "locked deterministic sampling")
    color = locked0["color_management"]
    need((color["display_device"], color["view_transform"], color["look"]) ==
         ("sRGB", "Standard", "None"), "locked color management")
    need(color["exposure"] == 0 and color["gamma"] == 1, "locked exposure/gamma")
    need(abs(locked0["camera"]["lens_mm"] - 50.0) < 1e-6 and
         abs(locked0["camera"]["sensor_width_mm"] - 36.0) < 1e-6, "locked camera")
    need(locked0["camera"]["distance_m"] > 0 and locked0["camera"]["frame_width_m"] > 0, "camera framing")

    material_a = result["materials"]["a"]
    material_b = result["materials"]["b"]
    need(material_a["name"] == "BK_Studio_Material_A", "material A name")
    need(material_b["name"] == "BK_Studio_Material_B", "material B name")
    need(material_a["spec"] != material_b["spec"], "material A/B specs must differ")
    source = result["materials"]["source"]
    need(source["baseline"] == source["restored"], "source material baseline != restored")
    target_baseline = source["baseline"]
    if mode == "main":
        need(any(slot["material"] == "ShellPaint" for slot in target_baseline["slots"]),
             "main fixture source material missing")
    need(variants[0]["material"]["mode"] == "source", "primary material mode")
    need(variants[1]["material"]["name"] == material_a["name"], "variant A material")
    need(variants[2]["material"]["name"] == material_b["name"], "variant B material")
    need(variants[3]["material"]["name"] == material_a["name"], "control material name")
    need(material_a.get("culled_name") == "BK_Studio_Material_A_Culled"
         and material_b.get("culled_name") == "BK_Studio_Material_B_Culled",
         "controlled culled material names")
    slot_double_sided = [slot["double_sided"] for slot in target_slots] or [False]
    for variant, base_name in ((variants[1], "BK_Studio_Material_A"),
                               (variants[2], "BK_Studio_Material_B"),
                               (variants[3], "BK_Studio_Material_A")):
        slots = variant["target_material_state"]["slots"]
        need(len(slots) == len(slot_double_sided),
             "controlled override slot count: " + variant["name"])
        for index, slot in enumerate(slots):
            expected = base_name if slot_double_sided[index] else base_name + "_Culled"
            need(slot["link"] == "OBJECT" and slot["material"] == expected,
                 "controlled override slot %d on %s expected %s got %r" %
                 (index, variant["name"], expected, slot))

    cleanup = result["cleanup"]
    for key in ("target_materials_restored", "source_lights_restored",
                "scene_camera_world_restored", "render_settings_restored",
                "backface_culling_restored", "helpers_removed"):
        need(cleanup[key] is True, "cleanup flag " + key)
    need(cleanup["original_objects"] == cleanup["final_objects"], "object count restored")
    need(result["target"]["material_slots"] == result["target"]["material_slots_restored"],
         "target material slots restored")

    expected_files = {
        "primary": "product-closeup.png",
        "material_a": "material-a.png",
        "material_b": "material-b.png",
        "material_control": "material-control.png",
    }
    for variant in variants:
        name = variant["name"]
        filename = expected_files[name]
        need(variant["path"] == os.path.join(out_dir, filename), "variant output path " + name)
        meta = variant["render"]
        need((meta["engine"], meta["device"]) == ("CYCLES", "CPU"), "render engine " + name)
        need((meta["width"], meta["height"], meta["samples"]) == (resolution, resolution, samples),
             "render dimensions/samples " + name)
        need(meta["stats"]["is_blank"] is False, "render reported blank " + name)

    mask_report = result["mask"]
    need(mask_report["path"] == os.path.join(out_dir, "product-closeup-mask.png"), "mask path")
    need((mask_report["render"]["engine"], mask_report["render"]["device"]) == ("CYCLES", "CPU"),
         "mask render engine")
    need((mask_report["render"]["width"], mask_report["render"]["height"]) == (resolution, resolution),
         "mask dimensions")
    need(mask_report["locked"]["camera"] == locked0["camera"], "mask camera changed")
    need(mask_report["locked"]["render"] == locked0["render"], "mask render changed")
    need(mask_report["locked"]["color_management"] == locked0["color_management"], "mask color changed")
    need(mask_report["locked"]["target"] == locked0["target"], "mask target changed")

    target_only_report = result["target_only_mask"]
    need(target_only_report["path"] == os.path.join(out_dir, "product-closeup-target-only-mask.png"),
         "target-only mask path")
    need((target_only_report["render"]["engine"], target_only_report["render"]["device"]) == ("CYCLES", "CPU"),
         "target-only mask render engine")
    need((target_only_report["render"]["width"], target_only_report["render"]["height"]) == (resolution, resolution),
         "target-only mask dimensions")
    for key in ("camera", "render", "color_management", "target"):
        need(target_only_report["locked"][key] == locked0[key], "target-only mask %s changed" % key)

    no_target_report = result["no_target"]
    need(no_target_report["path"] == os.path.join(out_dir, "product-closeup-no-target.png"),
         "no-target reference path")
    need((no_target_report["render"]["engine"], no_target_report["render"]["device"]) == ("CYCLES", "CPU"),
         "no-target reference render engine")
    need((no_target_report["render"]["width"], no_target_report["render"]["height"]) == (resolution, resolution),
         "no-target reference dimensions")
    need(no_target_report["locked"] == locked0, "no-target reference changed locked parameters")

    need(sorted(os.listdir(out_dir)) == sorted(
        ["product-closeup.png", "product-closeup-mask.png",
         "product-closeup-target-only-mask.png", "product-closeup-no-target.png",
         "material-a.png", "material-b.png", "material-control.png"]),
         "unexpected output directory contents")

    primary = image_info(os.path.join(out_dir, "product-closeup.png"), resolution)
    mask_image = image_info(os.path.join(out_dir, "product-closeup-mask.png"), resolution)
    target_only_image = image_info(os.path.join(out_dir, "product-closeup-target-only-mask.png"), resolution)
    no_target = image_info(os.path.join(out_dir, "product-closeup-no-target.png"), resolution)
    image_a = image_info(os.path.join(out_dir, "material-a.png"), resolution)
    image_b = image_info(os.path.join(out_dir, "material-b.png"), resolution)
    control = image_info(os.path.join(out_dir, "material-control.png"), resolution)
    for label, info in (("primary", primary), ("material-a", image_a),
                        ("material-b", image_b), ("material-control", control)):
        need(info["non_empty"], label + " render failed independent non-empty check")
    mask_info = mask_from_image(mask_image)
    target_only_info = mask_from_image(target_only_image)
    need(mask_info["pixels"] >= max(16, (resolution * resolution) // 200), "mask coverage low")
    need(target_only_info["pixels"] >= max(16, (resolution * resolution) // 200),
         "target-only mask coverage low")
    visible_ratio = mask_info["pixels"] / target_only_info["pixels"]
    occlusion_ratio = 1.0 - visible_ratio
    if mode == "occluded":
        need(0.20 <= visible_ratio < 0.30,
             "occluded fixture should leave about 24.2%% visible, got %.3f" % (visible_ratio * 100.0))
        print("ok occluded visible=%d target_only=%d ratio=%.4f occlusion=%.4f"
              % (mask_info["pixels"], target_only_info["pixels"], visible_ratio, occlusion_ratio))
        return
    need(visible_ratio >= 0.5,
         "visible target fraction %.4f below 0.5" % visible_ratio)
    region = region_stats(primary, mask_info)
    need(region["pixels"] == mask_info["pixels"], "mask region pixel count")
    if mode == "panel_low":
        need(region["luma_std"] < 0.005,
             "low-variance panel fixture should have luma_std < 0.005, got %r" % (region["luma_std"],))
    contribution = target_contribution(primary, no_target, mask_info)
    min_contrib = max(64, mask_info["pixels"] // 4)
    need(contribution["significant"] >= min_contrib and
         contribution["significant"] * 2 >= mask_info["pixels"],
         "target contribution too small: %r" % (contribution,))

    need(image_a["sha256"] == control["sha256"], "same-material control hash differs from material A")
    ac = compare_images(image_a, control, mask_info)
    need(ac["changed"] == 0 and ac["max_channel_delta"] == 0, "same-material control differs from A")
    ab = compare_images(image_a, image_b, mask_info)
    minimum_changed = max(64, mask_info["pixels"] // 4)
    need(image_a["sha256"] != image_b["sha256"], "material A and B images are identical")
    need(ab["changed_significant"] >= minimum_changed,
         "material A/B changes are too small: %r" % (ab,))
    need(ab["mean_channel_delta"] >= 2.0, "material A/B mean delta is too small")
    need(ab["inside_mask"] * 2 >= mask_info["pixels"],
         "material A/B changed less than half the target mask: %r" % (ab,))
    need(ab["inside_mask_significant"] >= minimum_changed,
         "material A/B target-internal significant changes are too small: %r" % (ab,))
    region_a = region_stats(image_a, mask_info)
    region_b = region_stats(image_b, mask_info)
    distance = color_distance(region_a["mean_rgb"], region_b["mean_rgb"])
    need(distance >= 20.0, "material A/B target color distance is too small")
    need(region_a["mean_rgb"][0] > region_b["mean_rgb"][0] + 5.0,
         "material A is not visibly redder than B")
    need(region_b["mean_rgb"][2] > region_a["mean_rgb"][2] + 5.0,
         "material B is not visibly bluer than A")
    need(primary["sha256"] != image_a["sha256"] and primary["sha256"] != image_b["sha256"],
         "primary render did not keep the reopened source material distinct")
    visible_meshes = result["scene"]["visible_mesh_objects"]
    if len(visible_meshes) == 1:
        need(ab["outside_dilated_mask"] == 0,
             "single-mesh material change leaked outside the target mask: %r" % (ab,))
    print("ok %s target=%s %dx%d mask_pixels=%d bbox=%r A/B_changed=%d control_exact=true"
          % (mode, target_id, resolution, resolution, mask_info["pixels"],
             mask_info["bbox"], ab["changed"]))


if __name__ == "__main__":
    main()
PY

validate_dir() {
  # validate_dir OUT_DIR RESULT.json TARGET RES SAMPLES SEED DIMS MODE
  python3 "$WORK/check_studio.py" "$@"
}

# ---------------------------------------------------------------------------
# Fixture scripts
# ---------------------------------------------------------------------------
cat > "$WORK/probe.js" <<'JS'
// Read-only scene state probe for studio cleanup assertions.
const target = D.objects.get(params.name);
const sc = C.scene;
return {
  slots: [...target.material_slots].map((slot) => ({
    link: String(slot.link),
    material: slot.material ? slot.material.name : null,
  })),
  data_materials: [...target.data.materials].map((mat) => (mat ? mat.name : null)),
  data_name: target.data.name,
  camera: sc.camera ? sc.camera.name : null,
  world: sc.world ? sc.world.name : null,
  engine: String(sc.render.engine),
  resolution: [sc.render.resolution_x, sc.render.resolution_y, sc.render.resolution_percentage],
  samples: sc.cycles.samples,
  seed: sc.cycles.seed,
  view_transform: String(sc.view_settings.view_transform),
  exposure: sc.view_settings.exposure,
  gamma: sc.view_settings.gamma,
  lights: [...sc.objects].filter((ob) => ob.type === "LIGHT").map((ob) => ({
    name: ob.name,
    hide_render: !!ob.hide_render,
  })).sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0)),
  objects: [...sc.objects].map((ob) => ({ name: ob.name, type: String(ob.type) }))
    .sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0)),
  materials: [...D.materials].map((mat) => mat.name).sort(),
  meshes: [...D.meshes].map((mesh) => mesh.name).sort(),
  cameras: [...D.cameras].map((cam) => cam.name).sort(),
  worlds: [...D.worlds].map((world) => world.name).sort(),
  light_data: [...D.lights].map((light) => light.name).sort(),
  helpers: [...D.objects].filter((ob) => ob.keys().includes("_bk_studio_generated"))
    .map((ob) => ob.name).sort(),
};
JS

cat > "$WORK/build_main.js" <<'JS'
// Final asset: METRIC scale 0.01, EMPTY parent + beveled closed box shell.
const sc = C.scene;
sc.unit_settings.system = "METRIC";
sc.unit_settings.scale_length = 0.01;
const mat = D.materials.new("ShellPaint");
mat.use_nodes = true;
const bsdf = mat.node_tree.nodes.get("Principled BSDF");
bsdf.inputs.get("Base Color").default_value = [0.48, 0.24, 0.13, 1];
bsdf.inputs.get("Roughness").default_value = 0.38;
bsdf.inputs.get("Metallic").default_value = 0.0;
const parent = D.objects.new("AssetRoot", null);
sc.collection.objects.link(parent);
parent["bk_id"] = "asset-root";
parent["bk_label"] = "Asset Root";
parent.location = [1, 2, 0];
bpy.ops.mesh.primitive_cube_add({ size: 1, location: [0, 0, 0.4] });
const ob = C.active_object;
ob.name = "Shell";
ob["bk_id"] = "shell";
ob["bk_label"] = "Shell";
ob.parent = parent;
ob.location = [0.5, -0.25, 4.0];
ob.dimensions = [4.0, 6.0, 8.0];
ob.data.materials.append(mat);
const bevel = ob.modifiers.new("Bevel", "BEVEL");
bevel.width = 0.35;
bevel.segments = 3;
for (const poly of ob.data.polygons) poly.use_smooth = true;
C.view_layer.update();
return { objects: sc.objects.length, dimensions: [ob.dimensions[0], ob.dimensions[1], ob.dimensions[2]] };
JS

cat > "$WORK/build_zero.js" <<'JS'
// Two-root fixture: one painted cube and one material-less cube.
const sc = C.scene;
const mat = D.materials.new("Paint");
mat.use_nodes = true;
const bsdf = mat.node_tree.nodes.get("Principled BSDF");
bsdf.inputs.get("Base Color").default_value = [0.35, 0.2, 0.1, 1];
bsdf.inputs.get("Roughness").default_value = 0.4;
function cube(name, x, material) {
  bpy.ops.mesh.primitive_cube_add({ size: 0.2, location: [x, 0, 0.1] });
  const ob = C.active_object;
  ob.name = name;
  ob["bk_id"] = name.toLowerCase();
  if (material) ob.data.materials.append(material);
  return ob;
}
cube("Painted", -0.2, mat);
cube("Bare", 0.25, null);
C.view_layer.update();
return { objects: sc.objects.length };
JS

cat > "$WORK/build_guard.js" <<'JS'
// Opaque target in front of a backing cube along the locked isometric view.
const sc = C.scene;
const mat = D.materials.new("TargetMat");
mat.use_nodes = true;
const bsdf = mat.node_tree.nodes.get("Principled BSDF");
bsdf.inputs.get("Base Color").default_value = [0.6, 0.3, 0.1, 1];
bsdf.inputs.get("Roughness").default_value = 0.4;
const backerMat = D.materials.new("BackerMat");
backerMat.use_nodes = true;
const backerBsdf = backerMat.node_tree.nodes.get("Principled BSDF");
backerBsdf.inputs.get("Base Color").default_value = [0.1, 0.6, 0.2, 1];
backerBsdf.inputs.get("Roughness").default_value = 0.5;
const d = [1 / Math.sqrt(3), -1 / Math.sqrt(3), 1 / Math.sqrt(3)];
bpy.ops.mesh.primitive_cube_add({ size: 0.35, location: [0, 0, 0] });
const target = C.active_object;
target.name = "Target";
target["bk_id"] = "target";
target.scale = [0.8, 0.8, 1.2];
target.data.materials.append(mat);
bpy.ops.mesh.primitive_cube_add({ size: 0.3, location: [-d[0] * 1.2, -d[1] * 1.2, -d[2] * 1.2] });
const backer = C.active_object;
backer.name = "Backer";
backer["bk_id"] = "backer";
backer.data.materials.append(backerMat);
C.view_layer.update();
return { objects: sc.objects.length };
JS

# Export a saved .blend via scripts/glb.js in a disposable copy.
export_glb() {
  local blend="$1" glb_out="$2" copy="$WORK/export-copy.blend"
  cp "$blend" "$copy"
  src_ba session.reset --width 64 --height 64 >/dev/null
  src_ba session.open --path "$copy" >/dev/null
  src_ba script.run --path "$GLB_JS" --params "$(python3 -c 'import json,sys; print(json.dumps({"action":"export","path":sys.argv[1]}))' "$glb_out")" > "$WORK/export.json"
  save_result "$WORK/export.json" "$WORK/export.result.json"
}

# Reopen the final GLB in a fresh session and return inspect + probe state.
reopen_fresh() {
  local session="$1" glb="$2" inspect_out="$3" probe_out="$4" target_name="$5"
  fresh_ba "$session" session.reset --width 64 --height 64 >/dev/null
  fresh_ba "$session" script.run --path "$GLB_JS" --params "$(python3 -c 'import json,sys; print(json.dumps({"action":"import","path":sys.argv[1]}))' "$glb")" > "$WORK/import.json"
  save_result "$WORK/import.json" "$WORK/import.result.json"
  fresh_ba "$session" script.run --path "$INSPECT_JS" > "$WORK/inspect.json"
  save_result "$WORK/inspect.json" "$inspect_out"
  fresh_ba "$session" script.run --path "$WORK/probe.js" --params "$(python3 -c 'import json,sys; print(json.dumps({"name":sys.argv[1]}))' "$target_name")" > "$WORK/probe.json"
  save_result "$WORK/probe.json" "$probe_out"
}

# Add the current raw GLB path to studio params unless the test probes its absence.
inject_glb() {
  python3 - "$1" <<'PY'
import json, os, sys
doc = json.loads(sys.argv[1])
if os.environ.get("STUDIO_GLB"):
    doc.setdefault("glb", os.environ["STUDIO_GLB"])
print(json.dumps(doc))
PY
}

# Run studio capture and save its JSON result; prints error text and fails on error.
run_studio() {
  local session="$1" out_dir="$2" params_json="$3" result_out="$4"
  params_json="$(inject_glb "$params_json")"
  fresh_ba "$session" script.run --path "$STUDIO" --root "$WORK" --params "$params_json" > "$WORK/studio.raw.json"
  save_result "$WORK/studio.raw.json" "$result_out"
}

expect_studio_error() {
  local session="$1" out_dir="$2" params_json="$3" needle="$4" raw="$WORK/studio-error.raw"
  params_json="$(inject_glb "$params_json")"
  if fresh_ba "$session" script.run --path "$STUDIO" --root "$WORK" --params "$params_json" > "$raw" 2>&1; then
    fail "studio.js unexpectedly succeeded: $needle"
  fi
  python3 - "$raw" "$needle" <<'PY'
import json, sys
text = open(sys.argv[1], encoding="utf-8").read()
needle = sys.argv[2]
base = json.loads(text) if text.lstrip().startswith("{") else None
message = ""
if base and isinstance(base.get("error"), dict):
    message = base["error"].get("message", "") + " " + json.dumps(base["error"].get("details", {}))
elif base and isinstance(base.get("error"), str):
    message = base["error"]
else:
    message = text
if needle not in message:
    raise AssertionError("expected %r in error, got %r" % (needle, message[:600]))
PY
}

# ---------------------------------------------------------------------------
# 1. Main fixture: fresh reopen, controlled close-up, target mask, A/B/control
# ---------------------------------------------------------------------------
log "1. Build final GLB fixture and reopen it in a fresh runtime"
mkdir -p "$WORK/main-src" "$STAGING/web" "$STAGING/renders"
src_ba session.reset --width 64 --height 64 >/dev/null
src_ba script.run --path "$WORK/build_main.js" > "$WORK/build.main.json"
save_result "$WORK/build.main.json" "$WORK/build.main.result"
src_ba session.save --path "$WORK/main-src/source.blend" >/dev/null
export_glb "$WORK/main-src/source.blend" "$STAGING/web/asset.glb"
SRC_TREE_BEFORE="$(tree_hash "$WORK/main-src")"
GLB_SHA_BEFORE="$(sha256sum "$STAGING/web/asset.glb" | cut -d' ' -f1)"

reopen_fresh main "$STAGING/web/asset.glb" "$WORK/main-inspect-pre.json" "$WORK/main-probe-pre.json" Shell
python3 - "$WORK/import.result.json" "$WORK/main-inspect-pre.json" <<'PY'
import json, sys
imp = json.load(open(sys.argv[1]))
ins = json.load(open(sys.argv[2]))
ids = {(p["id"], p["type"]) for p in imp["parts"]}
assert ("asset-root", "EMPTY") in ids and ("shell", "MESH") in ids, ids
assert ins["complete"] is True and ins["duplicate_ids"] == [], ins
parts = {p["id"]: p for p in ins["parts"]}
assert parts["shell"]["parent"] == "asset-root", parts
bounds = ins["bounds"]
for got, want in zip(bounds["min"] + bounds["max"],
                     [-0.005, -0.0125, 0.0, 0.035, 0.0475, 0.08]):
    assert abs(got - want) <= 1e-4, (got, want, bounds)
assert ins["triangles"] >= 100, ins["triangles"]
PY

export STUDIO_GLB="$STAGING/web/asset.glb"
log "2. Controlled product close-up + material A/B/control + masks (1024, 16 samples)"
run_studio main "$STAGING/renders" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1],"target":"shell"}))' "$STAGING/renders")" "$WORK/main-capture.json"
validate_dir "$STAGING/renders" "$WORK/main-capture.json" shell 1024 16 20261219 "0.04,0.06,0.08" main

log "3. Reopened scene restored and sources untouched"
fresh_ba main script.run --path "$INSPECT_JS" > "$WORK/inspect.json"
save_result "$WORK/inspect.json" "$WORK/main-inspect-post.json"
fresh_ba main script.run --path "$WORK/probe.js" --params '{"name":"Shell"}' > "$WORK/probe.json"
save_result "$WORK/probe.json" "$WORK/main-probe-post.json"
cmp -s "$WORK/main-inspect-pre.json" "$WORK/main-inspect-post.json" || fail "scene inspection changed after capture"
cmp -s "$WORK/main-probe-pre.json" "$WORK/main-probe-post.json" || fail "scene probe changed after capture"
[ "$(tree_hash "$WORK/main-src")" = "$SRC_TREE_BEFORE" ] || fail "fixture source directory changed"
[ "$(sha256sum "$STAGING/web/asset.glb" | cut -d' ' -f1)" = "$GLB_SHA_BEFORE" ] || fail "final GLB changed"
python3 - "$WORK/main-probe-post.json" <<'PY'
import json, sys
probe = json.load(open(sys.argv[1]))
assert probe["helpers"] == [], probe["helpers"]
assert probe["camera"] is None and probe["world"] is None, probe
assert probe["engine"] == "BLENDER_EEVEE", probe
assert probe["resolution"] == [64, 64, 100], probe
assert probe["slots"] == [{"link": "DATA", "material": "ShellPaint"}], probe["slots"]
assert probe["data_materials"] == ["ShellPaint"], probe["data_materials"]
PY

# ---------------------------------------------------------------------------
# 4. Zero-material-slot target, multi-mesh selection and zero-slot cleanup
# ---------------------------------------------------------------------------
export STUDIO_GLB="$WORK/zero/asset.glb"
log "4. Zero-slot target override/restore on a two-mesh GLB (128, 4 samples, seed 123)"
mkdir -p "$WORK/zero-src" "$WORK/zero/renders"
src_ba session.reset --width 64 --height 64 >/dev/null
src_ba script.run --path "$WORK/build_zero.js" > "$WORK/build.zero.json"
save_result "$WORK/build.zero.json" "$WORK/build.zero.result"
src_ba session.save --path "$WORK/zero-src/source.blend" >/dev/null
export_glb "$WORK/zero-src/source.blend" "$WORK/zero/asset.glb"
ZERO_TREE_BEFORE="$(tree_hash "$WORK/zero-src")"
ZERO_GLB_SHA_BEFORE="$(sha256sum "$WORK/zero/asset.glb" | cut -d' ' -f1)"
reopen_fresh zero "$WORK/zero/asset.glb" "$WORK/zero-inspect-pre.json" "$WORK/zero-probe-pre.json" Bare
run_studio zero "$WORK/zero/renders" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1],"target":"bare","resolution":128,"samples":4,"seed":123}))' "$WORK/zero/renders")" "$WORK/zero-capture.json"
validate_dir "$WORK/zero/renders" "$WORK/zero-capture.json" bare 128 4 123 "0.2,0.2,0.2" zero
fresh_ba zero script.run --path "$INSPECT_JS" > "$WORK/inspect.json"
save_result "$WORK/inspect.json" "$WORK/zero-inspect-post.json"
fresh_ba zero script.run --path "$WORK/probe.js" --params '{"name":"Bare"}' > "$WORK/probe.json"
save_result "$WORK/probe.json" "$WORK/zero-probe-post.json"
cmp -s "$WORK/zero-inspect-pre.json" "$WORK/zero-inspect-post.json" || fail "zero-slot scene inspection changed"
cmp -s "$WORK/zero-probe-pre.json" "$WORK/zero-probe-post.json" || fail "zero-slot scene probe changed"
[ "$(tree_hash "$WORK/zero-src")" = "$ZERO_TREE_BEFORE" ] || fail "zero fixture source changed"
[ "$(sha256sum "$WORK/zero/asset.glb" | cut -d' ' -f1)" = "$ZERO_GLB_SHA_BEFORE" ] || fail "zero GLB changed"
python3 - "$WORK/zero-capture.json" "$WORK/zero-probe-post.json" <<'PY'
import json, sys
res = json.load(open(sys.argv[1]))
probe = json.load(open(sys.argv[2]))
assert res["target"]["material_slots"]["slot_count"] == 0, res["target"]["material_slots"]
assert res["target"]["material_slots_restored"]["slot_count"] == 0, res["target"]["material_slots_restored"]
assert probe["slots"] == [] and probe["data_materials"] == [] and probe["helpers"] == [], probe
assert len(res["scene"]["visible_mesh_objects"]) == 2, res["scene"]["visible_mesh_objects"]
PY

# ---------------------------------------------------------------------------
# 5. Transparent, cutout and transmissive targets or occluders are rejected
# ---------------------------------------------------------------------------
log "5. Opaque-only policy rejects transparent target spoof, transparent occluder, cutout and transmission"
mkdir -p "$WORK/guard-src" "$WORK/guard"
src_ba session.reset --width 64 --height 64 >/dev/null
src_ba script.run --path "$WORK/build_guard.js" > "$WORK/build.guard.json"
save_result "$WORK/build.guard.json" "$WORK/build.guard.result"
src_ba session.save --path "$WORK/guard-src/source.blend" >/dev/null
export_glb "$WORK/guard-src/source.blend" "$WORK/guard/base.glb"
GUARD_SRC_TREE_BEFORE="$(tree_hash "$WORK/guard-src")"
python3 - "$WORK/guard/base.glb" "$WORK/guard" <<'PY'
import copy, json, os, struct, sys
source, out_dir = sys.argv[1], sys.argv[2]
raw = open(source, "rb").read()
magic, version, total = struct.unpack_from("<III", raw, 0)
assert magic == 0x46546C67 and version == 2 and total == len(raw)
json_len, json_type = struct.unpack_from("<II", raw, 12)
assert json_type == 0x4E4F534A and json_len <= len(raw) - 20
document = json.loads(raw[20:20 + json_len])
rest = raw[20 + json_len:]

def target_material(doc):
    matches = [m for m in doc["materials"] if m.get("name") == "TargetMat"]
    assert len(matches) == 1, matches
    return matches[0]

def write_variant(name, mutate):
    doc = copy.deepcopy(document)
    mutate(doc)
    body = json.dumps(doc, separators=(",", ":")).encode()
    body += b" " * ((4 - len(body) % 4) % 4)
    chunk = struct.pack("<II", len(body), 0x4E4F534A) + body + rest
    out = struct.pack("<III", 0x46546C67, 2, 12 + len(chunk)) + chunk
    open(os.path.join(out_dir, name), "wb").write(out)

def blend(doc):
    mat = target_material(doc)
    mat["alphaMode"] = "BLEND"
    mat.setdefault("pbrMetallicRoughness", {}).setdefault("baseColorFactor", [1, 1, 1, 1])[3] = 0.0

def mask(doc):
    mat = target_material(doc)
    mat["alphaMode"] = "MASK"
    mat["alphaCutoff"] = 0.5
    mat.setdefault("pbrMetallicRoughness", {}).setdefault("baseColorFactor", [1, 1, 1, 1])[3] = 0.25

def transmission(doc):
    mat = target_material(doc)
    mat.setdefault("extensions", {})["KHR_materials_transmission"] = {"transmissionFactor": 0.9}
    used = doc.setdefault("extensionsUsed", [])
    if "KHR_materials_transmission" not in used:
        used.append("KHR_materials_transmission")

write_variant("blend.glb", blend)
write_variant("mask.glb", mask)
write_variant("trans.glb", transmission)
PY
GUARD_GLB_HASHES="$(sha256sum "$WORK/guard/"*.glb)"

import_guard() {
  local glb="$1"
  fresh_ba guard session.reset --width 64 --height 64 >/dev/null
  fresh_ba guard script.run --path "$GLB_JS" --params "$(python3 -c 'import json,sys; print(json.dumps({"action":"import","path":sys.argv[1]}))' "$glb")" > "$WORK/import.json"
  save_result "$WORK/import.json" "$WORK/import-guard.json"
  export STUDIO_GLB="$glb"
}

# Transparent target in front of an opaque backer: previously the backer made
# the primary image non-blank while white-emission mask and A/B overrides made
# the transparent target itself visible.
import_guard "$WORK/guard/blend.glb"
NEG_BLEND_TARGET="$WORK/neg-blend-target/renders"
mkdir -p "$NEG_BLEND_TARGET"
expect_studio_error guard "$NEG_BLEND_TARGET" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1],"target":"target","resolution":128,"samples":4}))' "$NEG_BLEND_TARGET")" "target MESH \"Target\" uses non-opaque material"
[ -z "$(ls -A "$NEG_BLEND_TARGET")" ] || fail "transparent target spoof wrote renders"

# Reverse direction: opaque target behind a transparent occluder in the scene.
NEG_BLEND_OCCLUDER="$WORK/neg-blend-occluder/renders"
mkdir -p "$NEG_BLEND_OCCLUDER"
expect_studio_error guard "$NEG_BLEND_OCCLUDER" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1],"target":"backer","resolution":128,"samples":4}))' "$NEG_BLEND_OCCLUDER")" "visible MESH \"Target\" uses non-opaque material"
[ -z "$(ls -A "$NEG_BLEND_OCCLUDER")" ] || fail "transparent occluder passed with renders"

# Alpha cutout (alphaMode MASK) target.
import_guard "$WORK/guard/mask.glb"
NEG_MASK="$WORK/neg-mask/renders"
mkdir -p "$NEG_MASK"
expect_studio_error guard "$NEG_MASK" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1],"target":"target","resolution":128,"samples":4}))' "$NEG_MASK")" "Principled Alpha=0"
[ -z "$(ls -A "$NEG_MASK")" ] || fail "cutout target wrote renders"

# Transmissive target (KHR_materials_transmission).
import_guard "$WORK/guard/trans.glb"
NEG_TRANS="$WORK/neg-trans/renders"
mkdir -p "$NEG_TRANS"
expect_studio_error guard "$NEG_TRANS" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1],"target":"target","resolution":128,"samples":4}))' "$NEG_TRANS")" "Transmission Weight"
[ -z "$(ls -A "$NEG_TRANS")" ] || fail "transmissive target wrote renders"

[ "$(tree_hash "$WORK/guard-src")" = "$GUARD_SRC_TREE_BEFORE" ] || fail "guard fixture source changed"
[ "$(sha256sum "$WORK/guard/"*.glb)" = "$GUARD_GLB_HASHES" ] || fail "guard GLB variants changed during rejection tests"

# ---------------------------------------------------------------------------
# 6. Raw doubleSided/winding, target-only visibility, contribution and raw IDs
# ---------------------------------------------------------------------------
export STUDIO_GLB="$WORK/guard/base.glb"
log "6. Single-sided winding, double-sided control, visibility ratio, contribution and raw IDs"
mkdir -p "$WORK/panel"
python3 - "$WORK/panel" "$STAGING/web/asset.glb" "$WORK/guard/base.glb" <<'PY'
import copy
import json
import math
import os
import struct
import sys

out_dir, main_glb_path, guard_base = sys.argv[1:4]


def pack_glb(document, blob=b""):
    body = json.dumps(document, separators=(",", ":")).encode()
    body += b" " * ((4 - len(body) % 4) % 4)
    blob = bytes(blob) + b"\0" * ((4 - len(blob) % 4) % 4)
    total = 12 + 8 + len(body) + (8 + len(blob) if blob else 0)
    out = struct.pack("<III", 0x46546C67, 2, total)
    out += struct.pack("<II", len(body), 0x4E4F534A) + body
    if blob:
        out += struct.pack("<II", len(blob), 0x004E4942) + blob
    return out


def panel_geometry(size=0.08, winding="front"):
    verts = [(-size / 2, -size / 2, 0), (size / 2, -size / 2, 0),
             (size / 2, size / 2, 0), (-size / 2, size / 2, 0)]
    pos = b"".join(struct.pack("<3f", *v) for v in verts)
    nz = 1 if winding == "front" else -1
    normals = b"".join(struct.pack("<3f", 0, 0, nz) for _ in verts)
    indices = [0, 1, 2, 0, 2, 3] if winding == "front" else [0, 2, 1, 0, 3, 2]
    idx = b"".join(struct.pack("<H", i) for i in indices)
    return verts, pos, normals, idx


def single_panel(bk_id, winding, double_sided):
    verts, pos, normals, idx = panel_geometry(size=0.08, winding=winding)
    blob = pos + normals + idx
    views = [{"buffer": 0, "byteOffset": 0, "byteLength": len(pos)},
             {"buffer": 0, "byteOffset": len(pos), "byteLength": len(normals)},
             {"buffer": 0, "byteOffset": len(pos) + len(normals), "byteLength": len(idx)}]
    document = {
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"name": bk_id, "mesh": 0, "extras": {"bk_id": bk_id}}],
        "meshes": [{"name": bk_id + "Mesh", "primitives": [{
            "attributes": {"POSITION": 0, "NORMAL": 1}, "indices": 2, "material": 0, "mode": 4
        }]}],
        "materials": [{
            "name": "PureColor",
            "doubleSided": double_sided,
            "pbrMetallicRoughness": {
                "baseColorFactor": [0.5, 0.4, 0.3, 1.0],
                "metallicFactor": 0.0,
                "roughnessFactor": 1.0,
            },
        }],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3",
             "min": [-0.04, -0.04, 0], "max": [0.04, 0.04, 0]},
            {"bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3"},
            {"bufferView": 2, "componentType": 5123, "count": 6, "type": "SCALAR"},
        ],
        "bufferViews": views,
        "buffers": [{"byteLength": len(blob)}],
    }
    return pack_glb(document, blob)


def occlusion_fixture(occluder_scale, occluder_winding):
    size = 0.08
    _, pos, normals_f, idx_f = panel_geometry(size=size, winding="front")
    _, _, normals_b, idx_b = panel_geometry(size=size, winding="back")
    blob = pos + normals_f + normals_b + idx_f + idx_b
    chunks = [pos, normals_f, normals_b, idx_f, idx_b]
    offsets = []
    cursor = 0
    for chunk in chunks:
        offsets.append(cursor)
        cursor += len(chunk)
    views = [{"buffer": 0, "byteOffset": offsets[i], "byteLength": len(chunk)}
             for i, chunk in enumerate(chunks)]
    accessors = [
        {"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3",
         "min": [-size / 2, -size / 2, 0], "max": [size / 2, size / 2, 0]},
        {"bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3"},
        {"bufferView": 2, "componentType": 5126, "count": 4, "type": "VEC3"},
        {"bufferView": 3, "componentType": 5123, "count": 6, "type": "SCALAR"},
        {"bufferView": 4, "componentType": 5123, "count": 6, "type": "SCALAR"},
    ]
    direction = math.sqrt(3.0) / 3.0
    translation = [direction * 0.05, direction * 0.05, direction * 0.05]
    occluder_mesh = 1 if occluder_winding == "back" else 0
    document = {
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": [{"nodes": [0, 1]}],
        "nodes": [
            {"name": "target", "mesh": 0, "extras": {"bk_id": "target"}},
            {"name": "occluder", "mesh": occluder_mesh,
             "translation": translation, "scale": [occluder_scale] * 3,
             "extras": {"bk_id": "occluder"}},
        ],
        "meshes": [
            {"name": "FrontMesh", "primitives": [{
                "attributes": {"POSITION": 0, "NORMAL": 1}, "indices": 3, "material": 0, "mode": 4
            }]},
            {"name": "BackMesh", "primitives": [{
                "attributes": {"POSITION": 0, "NORMAL": 2}, "indices": 4, "material": 0, "mode": 4
            }]},
        ],
        "materials": [{
            "name": "TargetMat",
            "doubleSided": False,
            "pbrMetallicRoughness": {
                "baseColorFactor": [0.5, 0.4, 0.3, 1.0],
                "metallicFactor": 0.0,
                "roughnessFactor": 1.0,
            },
        }],
        "accessors": accessors,
        "bufferViews": views,
        "buffers": [{"byteLength": len(blob)}],
    }
    return pack_glb(document, blob)


def read_glb_json(path):
    raw = open(path, "rb").read()
    json_len, json_type = struct.unpack_from("<II", raw, 12)
    assert json_type == 0x4E4F534A
    return json.loads(raw[20:20 + json_len]), raw[20 + json_len:]


open(os.path.join(out_dir, "front.glb"), "wb").write(single_panel("front", "front", False))
open(os.path.join(out_dir, "back.glb"), "wb").write(single_panel("back", "back", False))
open(os.path.join(out_dir, "double_back.glb"), "wb").write(single_panel("double_back", "back", True))
open(os.path.join(out_dir, "occluded.glb"), "wb").write(occlusion_fixture(0.681, "front"))
open(os.path.join(out_dir, "occluder_back.glb"), "wb").write(occlusion_fixture(1.0, "back"))

main_doc, main_rest = read_glb_json(main_glb_path)
main_doc = copy.deepcopy(main_doc)
main_doc.setdefault("materials", []).append({
    "name": "ShellPaint.001",
    "alphaMode": "BLEND",
    "pbrMetallicRoughness": {"baseColorFactor": [1.0, 1.0, 1.0, 0.0]},
})
open(os.path.join(out_dir, "unused.glb"), "wb").write(pack_glb(main_doc, main_rest[8:] if len(main_rest) > 8 else b""))

guard_doc, guard_rest = read_glb_json(guard_base)
guard_blob = guard_rest[8:] if len(guard_rest) > 8 else b""
dup_doc = copy.deepcopy(guard_doc)
for node in dup_doc["nodes"]:
    if node.get("extras", {}).get("bk_id") == "backer":
        node["extras"]["bk_id"] = "target"
open(os.path.join(out_dir, "dup_id.glb"), "wb").write(pack_glb(dup_doc, guard_blob))
missing_doc = copy.deepcopy(guard_doc)
for node in missing_doc["nodes"]:
    if node.get("extras", {}).get("bk_id") == "target":
        node.get("extras", {}).pop("bk_id", None)
open(os.path.join(out_dir, "missing_id.glb"), "wb").write(pack_glb(missing_doc, guard_blob))
PY

import_fixture() {
  local session="$1" glb="$2"
  fresh_ba "$session" session.reset --width 64 --height 64 >/dev/null
  fresh_ba "$session" script.run --path "$GLB_JS" --params "$(python3 -c 'import json,sys; print(json.dumps({"action":"import","path":sys.argv[1]}))' "$glb")" > "$WORK/import.json"
  save_result "$WORK/import.json" "$WORK/import-fixture.json"
  export STUDIO_GLB="$glb"
}

# Front-facing single-sided pure-color panel: low luminance variance is only a
# diagnostic and target contribution is proven through the target-removed pass.
import_fixture panel "$WORK/panel/front.glb"
mkdir -p "$WORK/panel-front/renders"
run_studio panel "$WORK/panel-front/renders" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1],"target":"front","resolution":512,"samples":16,"seed":1}))' "$WORK/panel-front/renders")" "$WORK/panel-front/capture.json"
validate_dir "$WORK/panel-front/renders" "$WORK/panel-front/capture.json" front 512 16 1 "0.08,0.0,0.08" panel_low

# Back-facing single-sided panel must be culled and must not pass.
import_fixture panel "$WORK/panel/back.glb"
mkdir -p "$WORK/panel-back/renders"
expect_studio_error panel "$WORK/panel-back/renders" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1],"target":"back","resolution":256,"samples":4,"seed":1}))' "$WORK/panel-back/renders")" "no camera-facing triangles under raw GLB winding and doubleSided"
[ -z "$(ls -A "$WORK/panel-back/renders")" ] || fail "back-facing single-sided panel wrote renders"

# Double-sided control with the same reverse winding passes.
import_fixture panel "$WORK/panel/double_back.glb"
mkdir -p "$WORK/panel-double/renders"
run_studio panel "$WORK/panel-double/renders" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1],"target":"double_back","resolution":256,"samples":4,"seed":1}))' "$WORK/panel-double/renders")" "$WORK/panel-double/capture.json"
validate_dir "$WORK/panel-double/renders" "$WORK/panel-double/capture.json" double_back 256 4 1 "0.08,0.0,0.08" double

# Back-facing single-sided occluder is culled; target remains fully visible.
import_fixture panel "$WORK/panel/occluder_back.glb"
mkdir -p "$WORK/panel-occluder-back/renders"
run_studio panel "$WORK/panel-occluder-back/renders" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1],"target":"target","resolution":256,"samples":4,"seed":1}))' "$WORK/panel-occluder-back/renders")" "$WORK/panel-occluder-back/capture.json"
validate_dir "$WORK/panel-occluder-back/renders" "$WORK/panel-occluder-back/capture.json" target 256 4 1 "0.08,0.0,0.08" panel

# Front-facing single-sided occluder leaves about 24.2% of the target visible.
# JS captures both masks; Rust independently rejects target_visibility ratio.
import_fixture panel "$WORK/panel/occluded.glb"
mkdir -p "$WORK/panel-occluded/renders"
run_studio panel "$WORK/panel-occluded/renders" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1],"target":"target","resolution":256,"samples":4,"seed":1}))' "$WORK/panel-occluded/renders")" "$WORK/panel-occluded/capture.json"
validate_dir "$WORK/panel-occluded/renders" "$WORK/panel-occluded/capture.json" target 256 4 1 "0.08,0.0,0.08" occluded

# Unused transparent ShellPaint.001 must not reject the real opaque primitive index.
import_fixture panel "$WORK/panel/unused.glb"
mkdir -p "$WORK/panel-unused/renders"
run_studio panel "$WORK/panel-unused/renders" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1],"target":"shell","resolution":128,"samples":4,"seed":1}))' "$WORK/panel-unused/renders")" "$WORK/panel-unused/capture.json"
validate_dir "$WORK/panel-unused/renders" "$WORK/panel-unused/capture.json" shell 128 4 1 "0.04,0.06,0.08" unused

# Original duplicate or missing node ids are rejected before scene fidelity is considered.
for variant in dup_id missing_id; do
  import_fixture panel "$WORK/panel/$variant.glb"
  mkdir -p "$WORK/panel-$variant/renders"
  needle="repeat bk_id"
  [ "$variant" = "missing_id" ] && needle="must have a non-empty string extras.bk_id"
  expect_studio_error panel "$WORK/panel-$variant/renders" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1],"target":"target","resolution":64,"samples":2}))' "$WORK/panel-$variant/renders")" "$needle"
  [ -z "$(ls -A "$WORK/panel-$variant/renders")" ] || fail "$variant raw id guard wrote renders"
done

# ---------------------------------------------------------------------------
# 7. Negative guards: stale outputs, target errors, scene/param errors
# ---------------------------------------------------------------------------
export STUDIO_GLB="$WORK/zero/asset.glb"
log "7. Negative guards leave scenes and files untouched"
NEG_MISSING="$WORK/neg-missing/renders"
mkdir -p "$NEG_MISSING"
expect_studio_error zero "$NEG_MISSING" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1],"target":"absent"}))' "$NEG_MISSING")" "no MESH with bk_id"
[ -z "$(ls -A "$NEG_MISSING")" ] || fail "missing-target failure wrote outputs"

NEG_MULTI="$WORK/neg-multi/renders"
mkdir -p "$NEG_MULTI"
expect_studio_error zero "$NEG_MULTI" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1]}))' "$NEG_MULTI")" "params.target is required"
[ -z "$(ls -A "$NEG_MULTI")" ] || fail "multi-mesh target omission wrote outputs"

fresh_ba zero script.run --code 'D.objects.get("Bare").hide_render = true; return true;' >/dev/null
NEG_HIDDEN="$WORK/neg-hidden/renders"
mkdir -p "$NEG_HIDDEN"
expect_studio_error zero "$NEG_HIDDEN" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1],"target":"bare"}))' "$NEG_HIDDEN")" "is hidden (hide_render)"
[ -z "$(ls -A "$NEG_HIDDEN")" ] || fail "hidden-target failure wrote outputs"
fresh_ba zero script.run --code 'D.objects.get("Bare").hide_render = false; return true;' >/dev/null

NEG_STALE="$WORK/neg-stale/renders"
mkdir -p "$NEG_STALE"
printf 'keep\n' > "$NEG_STALE/product-closeup.png"
expect_studio_error zero "$NEG_STALE" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1],"target":"bare","resolution":128,"samples":4}))' "$NEG_STALE")" "output already exists"
[ "$(cat "$NEG_STALE/product-closeup.png")" = "keep" ] || fail "stale output was modified"
[ "$(ls -A "$NEG_STALE")" = "product-closeup.png" ] || fail "stale-output failure created extra files"

NEG_PARAMS="$WORK/neg-params/renders"
mkdir -p "$NEG_PARAMS"
expect_studio_error zero "$NEG_PARAMS" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1],"target":"bare","resolution":15}))' "$NEG_PARAMS")" "resolution must be an integer from 16"
expect_studio_error zero "$NEG_PARAMS" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1],"target":"bare","samples":0}))' "$NEG_PARAMS")" "samples must be an integer from 1"
expect_studio_error zero "$NEG_PARAMS" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1],"target":"bare","seed":-1}))' "$NEG_PARAMS")" "seed must be an integer from 0"
expect_studio_error zero "$NEG_PARAMS" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1],"target":"bare","extra":1}))' "$NEG_PARAMS")" "unknown parameter"
expect_studio_error zero "$NEG_PARAMS" '{"action":"capture"}' "out_dir must be a non-empty"
expect_studio_error zero "$WORK/no-such-dir" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1],"target":"bare"}))' "$WORK/no-such-dir")" "must be an existing directory"
[ -z "$(ls -A "$NEG_PARAMS")" ] || fail "param failures wrote outputs"

fresh_ba empty session.reset --width 64 --height 64 >/dev/null
NEG_EMPTY="$WORK/neg-empty/renders"
mkdir -p "$NEG_EMPTY"
expect_studio_error empty "$NEG_EMPTY" "$(python3 -c 'import json,sys; print(json.dumps({"action":"capture","out_dir":sys.argv[1],"target":"x"}))' "$NEG_EMPTY")" "active scene has no objects"
[ -z "$(ls -A "$NEG_EMPTY")" ] || fail "empty-scene failure wrote outputs"

# Scene stays at its restored baseline after error rollbacks.
fresh_ba zero script.run --path "$INSPECT_JS" > "$WORK/inspect.json"
save_result "$WORK/inspect.json" "$WORK/zero-inspect-final.json"
cmp -s "$WORK/zero-inspect-pre.json" "$WORK/zero-inspect-final.json" || fail "negative tests left scene modified"
[ "$(sha256sum "$WORK/zero/asset.glb" | cut -d' ' -f1)" = "$ZERO_GLB_SHA_BEFORE" ] || fail "negative tests changed zero GLB"

printf 'ok: studio capture, target visibility/contribution, winding/culling, A/B/control, opaque-only guards, isolation and negative guards passed\n'
printf 'sample output: staging/renders/product-closeup.png (in %s)\n' "$WORK"
