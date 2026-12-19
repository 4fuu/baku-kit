#!/usr/bin/env bash
# Regression test for the general scripts/render.js studio renderer with real
# standalone Baku 0.7.5 CPU. Python 3 standard library only; no Node.
#
# Set BK_BA=/path/to/ba (or put ba on PATH). Set BK=/path/to/bk to also exercise
# the optional `bk studio` CLI wrapper wiring; otherwise wrapper unit tests live
# in src/studio/render.rs.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RENDER="$REPO_ROOT/scripts/render.js"
GLB_JS="$REPO_ROOT/scripts/glb.js"
INSPECT_JS="$REPO_ROOT/scripts/inspect.js"

BA="${BK_BA:-ba}"
if ! command -v "$BA" >/dev/null 2>&1 && [ ! -x "$BA" ]; then
  echo "tests/render_studio.sh: Baku 0.7.5 not found; set BK_BA or add ba to PATH" >&2
  exit 2
fi
command -v python3 >/dev/null 2>&1 || { echo "tests/render_studio.sh: python3 is required" >&2; exit 2; }
VERSION="$("$BA" --version)"
case "$VERSION" in
  "ba 0.7.5 "*) ;;
  *)
    echo "tests/render_studio.sh: requires Baku 0.7.5, got: $VERSION" >&2
    exit 2
    ;;
esac
[ -f "$RENDER" ] || { echo "tests/render_studio.sh: missing $RENDER" >&2; exit 2; }

WORK="$(mktemp -d "${TMPDIR:-/tmp}/bk-render-test.XXXXXX")"
RT="$WORK/runtime"
mkdir -p "$RT" "$WORK/fixture" "$WORK/fixture-src" "$WORK/black-src" "$WORK/renders" "$WORK/hdri"
SESSIONS=""
KEEP="${KEEP:-0}"
cleanup() {
  for session in $SESSIONS; do
    "$BA" --runtime-dir "$RT" --session "$session" session.shutdown >/dev/null 2>&1 || true
  done
  if [ "$KEEP" = "1" ]; then
    printf 'kept render test directory: %s\n' "$WORK"
  else
    rm -rf "$WORK"
  fi
}
trap cleanup EXIT

log() { printf '== %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
track_session() {
  case " $SESSIONS " in
    *" $1 "*) ;;
    *) SESSIONS="$SESSIONS $1" ;;
  esac
}
ba_session() {
  local session="$1"
  shift
  track_session "$session"
  "$BA" --runtime-dir "$RT" --session "$session" "$@"
}
save_result() {
  python3 - "$1" "$2" <<'PY'
import json, sys
doc = json.load(open(sys.argv[1], encoding="utf-8"))
assert doc.get("truncated") is False, doc
assert isinstance(doc.get("result"), dict), doc
with open(sys.argv[2], "w", encoding="utf-8") as f:
    json.dump(doc["result"], f, sort_keys=True, indent=2)
    f.write("\n")
PY
}
tree_hash() {
  local dir="$1"
  (cd "$dir" && find . -type f -print0 | sort -z | xargs -0 sha256sum) | sha256sum | cut -d' ' -f1
}
sha_of() { sha256sum "$1" | cut -d' ' -f1; }

fresh_import_glb() {
  local session="$1" glb="$2"
  ba_session "$session" session.reset --width 64 --height 64 >/dev/null
  ba_session "$session" script.run --path "$GLB_JS" \
    --params "{\"action\":\"import\",\"path\":\"$glb\"}" >/dev/null
}

fresh_import() {
  fresh_import_glb "$1" "$FIXTURE_GLB"
}

# Run scripts/render.js on an already-imported fresh session and save its result.
run_render() {
  local session="$1" out_dir="$2" params="$3" result_out="$4"
  mkdir -p "$out_dir"
  ba_session "$session" script.run --path "$RENDER" --root "$WORK" --params "$params" \
    > "$WORK/run.raw.json"
  save_result "$WORK/run.raw.json" "$result_out"
}

# Expect a render rejection; print a clear failure when it unexpectedly succeeds.
expect_render_error() {
  local session="$1" out_dir="$2" params="$3" needle="$4"
  mkdir -p "$out_dir"
  if ba_session "$session" script.run --path "$RENDER" --root "$WORK" --params "$params" \
      > "$WORK/error.raw" 2>&1; then
    cat "$WORK/error.raw" >&2
    fail "render unexpectedly succeeded (expected: $needle)"
  fi
  python3 - "$WORK/error.raw" "$needle" <<'PY'
import json, sys
text = open(sys.argv[1], encoding="utf-8").read()
needle = sys.argv[2]
base = None
try:
    base = json.loads(text)
except Exception:
    pass
if base and isinstance(base.get("error"), dict):
    message = base["error"].get("message", "")
    message += " " + json.dumps(base["error"].get("details", {}))
else:
    message = text
if needle and needle not in message:
    raise AssertionError("expected %r in error, got %r" % (needle, message[:800]))
PY
}

json_params() {
  python3 - "$@" <<'PY'
import json, sys
out = {}
args = sys.argv[1:]
i = 0
while i < len(args):
    key = args[i].lstrip("-").replace("-", "_")
    value = args[i + 1]
    if key in ("views",):
        out[key] = value.split(",") if value else []
    elif key in ("resolution", "samples", "seed", "turntable"):
        out[key] = int(value)
    elif key in ("lens_mm", "dof_fstop"):
        out[key] = float(value)
    elif key in ("transparent_background",):
        out[key] = value == "true"
    elif value in ("null", "None", ""):
        out[key] = None
    else:
        out[key] = value
    i += 2
print(json.dumps(out, separators=(",", ":")))
PY
}

# ---------------------------------------------------------------------------
# Independent PNG decode and render-capture checks (Python stdlib only).
# ---------------------------------------------------------------------------
cat > "$WORK/check_render.py" <<'PY'
import argparse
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
            width, height, bit_depth, color_type, comp, filt, interlace = struct.unpack(
                ">IIBBBBB", payload)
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
    return width, height, color_type, bytes(out), hashlib.sha256(data).hexdigest()


def image_info(path, transparent):
    width, height, color_type, data, digest = decode_png(path)
    bpp = 4 if color_type == 6 else 3
    total = width * height
    if transparent:
        need(color_type == 6, path + ": transparent render must be RGBA")
        alpha = [data[i * bpp + 3] for i in range(total)]
        need(min(alpha) == 0, path + ": transparent render has no transparent border")
        transparent_pixels = sum(a == 0 for a in alpha)
        subject_pixels = sum(a > 0 for a in alpha)
        need(transparent_pixels >= max(16, total // 100), path + ": no transparent background")
        need(subject_pixels >= max(16, total // 1000), path + ": no visible subject coverage")
        border_bad = 0
        border_total = 0
        for x in range(width):
            for y in (0, height - 1):
                border_total += 1
                if alpha[y * width + x] != 0:
                    border_bad += 1
        for y in range(height):
            for x in (0, width - 1):
                border_total += 1
                if alpha[y * width + x] != 0:
                    border_bad += 1
        need(border_bad == 0, path + ": transparent background touches the border")
        subject = [(i % width, i // width) for i, a in enumerate(alpha) if a > 0]
        xs = [p[0] for p in subject]
        ys = [p[1] for p in subject]
        need(min(xs) >= 1 and min(ys) >= 1 and max(xs) <= width - 2 and max(ys) <= height - 2,
             path + ": subject clipped")
        return {"sha256": digest, "transparent_pixels": transparent_pixels,
                "subject_pixels": subject_pixels, "alpha_max": max(alpha),
                "border_transparent": True}
    need(color_type in (2, 6), path + ": expected RGB/RGBA PNG")
    if color_type == 6:
        alpha = [data[i * bpp + 3] for i in range(total)]
        need(min(alpha) == 255, path + ": opaque render has transparent pixels")
    luma = [(0.2126 * data[i * bpp] + 0.7152 * data[i * bpp + 1] +
             0.0722 * data[i * bpp + 2]) / 255.0 for i in range(total)]
    colors = set()
    for i in range(total):
        colors.add((data[i * bpp], data[i * bpp + 1], data[i * bpp + 2]))
    need(len(colors) >= 2 and max(luma) - min(luma) > 0.01, path + ": image is blank")
    return {"sha256": digest, "color_type": color_type,
            "mean_luma": sum(luma) / total}


VIEW_DIRS = {
    "front": (0.0, -1.0, 0.0),
    "back": (0.0, 1.0, 0.0),
    "left": (-1.0, 0.0, 0.0),
    "right": (1.0, 0.0, 0.0),
    "top": (0.0, 0.0, 1.0),
    "bottom": (0.0, 0.0, -1.0),
}


def normalize(v):
    l = math.sqrt(sum(x * x for x in v))
    return tuple(x / l for x in v)


def dot(a, b):
    return sum(x * y for x, y in zip(a, b))


def turntable_dir(deg):
    el = math.radians(15.0)
    az = math.radians(deg)
    return normalize((math.sin(az) * math.cos(el), -math.cos(az) * math.cos(el),
                      math.sin(el)))


def shot_view_dir(shot):
    if shot["kind"] == "view":
        if shot["view"] == "isometric":
            return normalize((1.0, -1.0, 1.0))
        return normalize(VIEW_DIRS[shot["view"]])
    return turntable_dir(shot["angle_deg"])


def project_corners(shot):
    cam = shot["camera"]
    fr = shot["framing"]
    m = cam["matrix_world"]
    loc = (m[3], m[7], m[11])
    ax = (m[0], m[4], m[8])
    ay = (m[1], m[5], m[9])
    az = normalize((m[2], m[6], m[10]))
    bounds = fr["bounds_m"]
    unit = shot["unit_scale_length"]
    lens = cam["lens_mm"]
    tan_half = (36.0 * 0.5) / lens
    lo, hi = bounds["min"], bounds["max"]
    us, vs = [], []
    depths = []
    for mask in range(8):
        p = [((hi if mask & (1 << i) else lo)[i]) / unit for i in range(3)]
        rel = (p[0] - loc[0], p[1] - loc[1], p[2] - loc[2])
        x, y, depth = dot(rel, ax), dot(rel, ay), -dot(rel, az)
        need(depth > 0, shot["name"] + ": projected corner behind camera")
        depths.append(depth)
        us.append(x / (depth * tan_half))
        vs.append(y / (depth * tan_half))
    return (min(us), min(vs), max(us), max(vs)), min(depths), max(depths)


def check_capture(args):
    result = json.load(open(args.result, encoding="utf-8"))
    out_dir = os.path.abspath(args.out_dir)
    need(result["schema"] == "bk.studio.render.capture/1", "capture schema")
    need(result["action"] == "render", "capture action")
    need(result["mode"] == args.mode, "capture mode")
    cleanup = result["cleanup"]
    for key in ("source_materials_restored", "source_lights_restored",
                "scene_camera_world_restored", "render_settings_restored",
                "backface_culling_restored", "helpers_removed", "images_restored"):
        need(cleanup[key] is True, "cleanup " + key)
    culling = result["culling"]
    need(culling["policy"] == "raw_primitive_double_sided_default_false" and
         culling["importer_slot_mapping_verified"] is True and
         culling["applied_in_all_shots"] is True and
         culling["source_materials_restored"] is True, "culling report")
    contract_ids = sorted(n["bk_id"] for n in result["asset_contract"]["nodes"])
    expected_contract_ids = sorted(x for x in args.contract_ids.split(",") if x)
    need(contract_ids == expected_contract_ids,
         "contract node ids %r != %r" % (contract_ids, expected_contract_ids))
    target = result["target"]
    if args.target:
        need(target["id"] == args.target and target["selection"] == "explicit",
             "target selection")
    else:
        need(target["id"] is None and target["selection"] == "all_visible",
             "all-visible framing selection")
    rs = result["render_settings"]
    need((rs["resolution"], rs["samples"], rs["seed"]) ==
         (args.resolution, args.samples, args.seed), "capture render settings")
    need(rs["transparent_background"] is args.transparent, "capture transparency flag")
    need(rs["lighting"] == args.lighting, "capture lighting preset")
    cs = result["camera_settings"]
    need(abs(cs["lens_mm"] - args.lens) < 1e-6, "capture lens")
    need(cs["focus"] == args.focus, "capture focus id")
    if args.dof_fstop is None:
        need(cs["dof_fstop"] is None, "capture unexpected DOF")
    else:
        need(abs(cs["dof_fstop"] - args.dof_fstop) < 1e-5, "capture fstop")
    ws = result["world_settings"]
    need(ws["mode"] == ("hdri" if args.hdri else "flat"), "world mode")
    if args.hdri:
        need(result["hdri"]["loaded"] is True and result["hdri"]["size"] == [8, 4],
             "HDRI load report")
        need(result["hdri"]["source"] == "FILE", "HDRI source")
    else:
        need(result["hdri"] is None, "unexpected HDRI")

    views = [v for v in args.views.split(",") if v]
    if not views and args.turntable is None:
        views = ["isometric"]
    expected_names = list(views)
    if args.turntable is not None:
        expected_names += ["turntable-%02d" % i for i in range(args.turntable)]
    shots = result["shots"]
    need([s["name"] for s in shots] == expected_names,
         "shot names/order %r" % [s["name"] for s in shots])
    orbit_distances = []
    hashes = set()
    for shot in shots:
        label = shot["name"]
        if shot["kind"] == "view":
            need(abs(shot["angle_deg"] or 0.0) < 1e-9, label + ": view angle")
        else:
            idx = int(label.split("-")[1])
            need(abs(shot["angle_deg"] - idx * 360.0 / args.turntable) < 1e-4,
                 label + ": turntable angle")
        cam = shot["camera"]
        need(cam["type"] == "PERSP" and abs(cam["lens_mm"] - args.lens) < 1e-4 and
             abs(cam["sensor_width_mm"] - 36.0) < 1e-4 and
             cam["sensor_fit"] == "HORIZONTAL", label + ": camera fields")
        direction = shot_view_dir(shot)
        need(dot(normalize(cam["view_direction"]), direction) > 0.9999,
             label + ": actual camera direction")
        matrix = cam["matrix_world"]
        need(len(matrix) == 16 and all(math.isfinite(x) for x in matrix),
             label + ": camera matrix")
        matrix_dir = normalize((matrix[2], matrix[6], matrix[10]))
        need(dot(matrix_dir, direction) > 0.9999, label + ": matrix direction")
        framing = shot["framing"]
        need(framing["center_m"] == result["frame_center_m"] or
             all(abs(a - b) < 1e-5 for a, b in
                 zip(framing["center_m"], result["frame_center_m"])), label + ": center")
        proj, min_depth, max_depth = project_corners(shot)
        reported = framing["projected_bounds_ndc"]
        for got, want in zip(reported, proj):
            need(abs(got - want) < 0.01, label + ": reported projection %r vs %r" %
                 (reported, proj))
        max_abs = max(abs(x) for x in proj)
        need(0.1 < max_abs <= 0.90, label + ": auto-framing max abs %r" % max_abs)
        need(framing["projected_inside_frame"] is True, label + ": inside frame")
        need(framing["min_depth_bu"] > cam["clip_start_bu"] and
             framing["max_depth_bu"] < cam["clip_end_bu"], label + ": clipping")
        dof = cam["dof"]
        if args.dof_fstop is None:
            need(dof["use_dof"] is False, label + ": unexpected DOF")
        else:
            need(dof["use_dof"] is True and
                 abs(dof["aperture_fstop"] - args.dof_fstop) < 1e-4 and
                 dof["focus_distance_m"] > 0, label + ": DOF applied")
            loc_m = (matrix[3] * shot["unit_scale_length"],
                     matrix[7] * shot["unit_scale_length"],
                     matrix[11] * shot["unit_scale_length"])
            fd = dof["focus_target"]
            physical = math.sqrt(sum((loc_m[i] - fd[i]) ** 2 for i in range(3)))
            need(abs(dof["focus_distance_m"] - physical) < 1e-3,
                 label + ": DOF focus distance actual")
            need(abs(dof["focus_distance_m"] - dof["focus_distance_expected_m"]) < 1e-4,
                 label + ": DOF expected focus distance")
        lights = shot["lights"]
        need(len(lights) == 3, label + ": light count")
        if args.lighting == "three_point":
            expected_energy = [1.5, 0.55, 0.9]
            expected_angles = [0.05, 0.1, 0.04]
            for i, light in enumerate(lights):
                need(light["type"] == "SUN" and light["hide_render"] is False,
                     label + ": SUN light")
                need(abs(light["energy"] - expected_energy[i]) < 1e-4 and
                     abs(light["angle"] - expected_angles[i]) < 1e-4,
                     label + ": SUN energy/angle")
        else:
            for light in lights:
                need(light["type"] == "AREA" and light["shape"] == "RECTANGLE" and
                     light["hide_render"] is False and light["energy"] > 0 and
                     light["size"] > 0 and light["size_y"] > 0, label + ": AREA light")
        center = framing["center_m"]
        for light in lights:
            lm = light["location_m"]
            to_center = normalize((center[0] - lm[0], center[1] - lm[1], center[2] - lm[2]))
            need(dot(light["beam_direction"], to_center) > 0.999,
                 label + ": light aim")
        world = shot["world"]
        need(world["use_nodes"] is True and "OUTPUT_WORLD" in world["node_types"] and
             "BACKGROUND" in world["node_types"], label + ": world nodes")
        if args.hdri:
            need("TEX_ENVIRONMENT" in world["node_types"] and
                 world["environment_image"]["name"] == "BK_Studio_Render_HDRI" and
                 world["environment_image"]["size"] == [8, 4], label + ": world HDRI")
        else:
            need(world["environment_image"] is None, label + ": unexpected env image")
        state = shot["render_state"]
        need(state["engine"] == "CYCLES" and state["device"] == "CPU" and
             state["samples"] == args.samples and state["seed"] == args.seed and
             state["resolution_x"] == args.resolution and
             state["resolution_y"] == args.resolution and
             state["resolution_percentage"] == 100 and
             state["format"] == "PNG" and state["color_depth"] == "8" and
             state["color_mode"] == ("RGBA" if args.transparent else "RGB") and
             state["film_transparent"] is args.transparent and
             state["use_denoising"] is False and
             state["use_adaptive_sampling"] is False and
             state["use_animated_seed"] is False, label + ": render state")
        cm = shot["color_management"]
        need(cm["display_device"] == "sRGB" and cm["view_transform"] == "Standard" and
             cm["look"] == "None" and cm["exposure"] == 0 and cm["gamma"] == 1,
             label + ": color management")
        render = shot["render"]
        expected_path = os.path.join(out_dir, shot["file"])
        need(os.path.abspath(render["path"]) == expected_path, label + ": render path")
        need(os.path.isfile(expected_path), label + ": missing output file")
        need(render["engine"] == "CYCLES" and render["device"] == "CPU" and
             render["width"] == args.resolution and render["height"] == args.resolution and
             render["samples"] == args.samples and
             render["stats"]["is_blank"] is False, label + ": render reply")
        info = image_info(expected_path, args.transparent)
        hashes.add(info["sha256"])
        if args.transparent:
            need(info["border_transparent"], label + ": transparent border")
        if shot["kind"] == "turntable":
            orbit_distances.append(cam["distance_m"])
    if len(shots) > 1:
        need(len(hashes) == len(shots), "batch/turntable images are not all distinct")
    if args.turntable is not None and args.turntable > 1:
        need(max(orbit_distances) - min(orbit_distances) < 1e-5,
             "turntable orbit distances differ")
    print("ok capture mode=%s shots=%d first=%s" %
          (args.mode, len(shots), shots[0]["name"]))


def blue_boundary_gradient(path):
    width, height, color_type, data, _ = decode_png(path)
    bpp = 4 if color_type == 6 else 3
    lum = [(0.2126 * data[i * bpp] + 0.7152 * data[i * bpp + 1] +
            0.0722 * data[i * bpp + 2]) for i in range(width * height)]
    mask = []
    for i in range(width * height):
        r, g, b = data[i * bpp], data[i * bpp + 1], data[i * bpp + 2]
        mask.append(b > r + 25 and b > g + 10)
    total = 0.0
    count = 0
    for y in range(1, height - 1):
        for x in range(1, width - 1):
            i = y * width + x
            if mask[i]:
                for j in (i - 1, i + 1, i - width, i + width):
                    if not mask[j]:
                        total += abs(lum[i] - lum[j])
                        count += 1
    return total / count if count else 0.0


def cmd_capture(args):
    check_capture(args)


def cmd_diff(args):
    a = decode_png(args.a)
    b = decode_png(args.b)
    need((a[0], a[1]) == (b[0], b[1]), "diff image size mismatch")
    da, db = a[3], b[3]
    need(len(da) == len(db), "diff pixel format mismatch")
    mean = sum(abs(x - y) for x, y in zip(da, db)) / len(da)
    need(mean >= args.minimum, "mean pixel difference %.3f < %.3f" % (mean, args.minimum))
    print("ok diff %.3f >= %.3f" % (mean, args.minimum))


def cmd_dof(args):
    near = blue_boundary_gradient(args.near_blur)
    far = blue_boundary_gradient(args.far_sharp)
    high = blue_boundary_gradient(args.high_fstop)
    need(near < far * 0.8, "DOF near-focus blue edge %.3f not below far-focus %.3f" %
         (near, far))
    need(near < high * 0.8, "DOF near-focus blue edge %.3f not below f/22 %.3f" %
         (near, high))
    print("ok dof blue-edge near_low=%.3f far_low=%.3f near_high=%.3f" % (near, far, high))


def cmd_transparent(args):
    width, height, color_type, data, _ = decode_png(args.path)
    need(color_type == 6, args.path + ": expected RGBA PNG")
    alpha = [data[i * 4 + 3] for i in range(width * height)]
    subject = [i for i, a in enumerate(alpha) if a > 0]
    need(min(alpha) == 0 and len(subject) >= max(16, width * height // 1000),
         "transparent fixture has no subject")
    if args.kind == "semi":
        need(max(alpha) < 255 and all(alpha[i] < 255 for i in subject),
             "semi-transparent fixture unexpectedly has opaque pixels")
        semi = sum(0 < a < 255 for a in alpha)
        need(semi >= max(16, width * height // 1000),
             "semi-transparent fixture has too few translucent pixels")
        print("ok semi-transparent subject pixels=%d alpha_max=%d" % (len(subject), max(alpha)))
    else:
        need(max(alpha) == 255, "black silhouette fixture has no opaque subject")
        need(all(data[i * 4] == 0 and data[i * 4 + 1] == 0 and data[i * 4 + 2] == 0
                 for i in subject), "black silhouette fixture has non-black subject pixels")
        print("ok pure-black silhouette pixels=%d isolated=%d" %
              (len(subject), alpha.count(0)))


def main():
    p = argparse.ArgumentParser()
    sub = p.add_subparsers(dest="cmd", required=True)

    c = sub.add_parser("capture")
    c.add_argument("result")
    c.add_argument("out_dir")
    c.add_argument("--mode", choices=["review", "final"], required=True)
    c.add_argument("--resolution", type=int, required=True)
    c.add_argument("--samples", type=int, required=True)
    c.add_argument("--seed", type=int, required=True)
    c.add_argument("--views", default="")
    c.add_argument("--turntable", type=int)
    c.add_argument("--lens", type=float, default=50.0)
    c.add_argument("--dof-fstop", type=float)
    c.add_argument("--focus")
    c.add_argument("--lighting", choices=["three_point", "studio"], default="three_point")
    c.add_argument("--target")
    c.add_argument("--hdri", action="store_true")
    c.add_argument("--transparent", action="store_true")
    c.add_argument("--contract-ids", default="far,mid,near")
    c.set_defaults(func=cmd_capture)

    d = sub.add_parser("diff")
    d.add_argument("a")
    d.add_argument("b")
    d.add_argument("minimum", type=float)
    d.set_defaults(func=cmd_diff)

    f = sub.add_parser("dof")
    f.add_argument("near_blur")
    f.add_argument("far_sharp")
    f.add_argument("high_fstop")
    f.set_defaults(func=cmd_dof)

    t = sub.add_parser("transparent")
    t.add_argument("path")
    t.add_argument("--kind", choices=["semi", "black"], required=True)
    t.set_defaults(func=cmd_transparent)

    args = p.parse_args()
    try:
        args.func(args)
    except AssertionError as err:
        print("FAIL: %s" % err, file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    main()
PY
chmod +x "$WORK/check_render.py"

FIXTURE_GLB="$WORK/fixture/asset.glb"
HDRI="$WORK/hdri/test_env.hdr"

cat > "$WORK/build_fixture.js" <<'JS'
const sc = C.scene;
sc.unit_settings.system = "METRIC";
sc.unit_settings.scale_length = 1.0;
function material(name, color, rough) {
  const mat = D.materials.new(name);
  mat.use_nodes = true;
  const bsdf = mat.node_tree.nodes.get("Principled BSDF");
  bsdf.inputs.get("Base Color").default_value = [color[0], color[1], color[2], 1];
  bsdf.inputs.get("Roughness").default_value = rough;
  bsdf.inputs.get("Metallic").default_value = 0.0;
  return mat;
}
const nearMat = material("NearMat", [0.78, 0.22, 0.10], 0.45);
const midMat = material("MidMat", [0.20, 0.60, 0.18], 0.60);
const farMat = material("FarMat", [0.12, 0.32, 0.80], 0.35);
function cube(id, center, size, mat) {
  bpy.ops.mesh.primitive_cube_add({ size: 1.0, location: center });
  const ob = C.active_object;
  ob.name = id;
  ob.scale = [size, size, size];
  ob["bk_id"] = id;
  ob["bk_label"] = id;
  ob.data.materials.append(mat);
  bpy.ops.object.transform_apply({ location: false, rotation: false, scale: true });
  return ob;
}
cube("near", [-0.32, -0.55, 0.36], 0.38, nearMat);
cube("mid", [0.02, 0.10, 0.42], 0.32, midMat);
cube("far", [0.36, 0.70, 0.34], 0.34, farMat);
C.view_layer.update();
return {
  objects: sc.objects.length,
  dims: [["near", 0.38], ["mid", 0.32], ["far", 0.34]],
};
JS

cat > "$WORK/build_black.js" <<'JS'
const sc = C.scene;
sc.unit_settings.system = "METRIC";
sc.unit_settings.scale_length = 1.0;
bpy.ops.mesh.primitive_cube_add({ size: 1.0, location: [0.0, 0.0, 0.5] });
const ob = C.active_object;
ob.name = "silhouette";
ob["bk_id"] = "silhouette";
ob["bk_label"] = "silhouette";
const mat = D.materials.new("BlackMat");
mat.use_nodes = true;
const bsdf = mat.node_tree.nodes.get("Principled BSDF");
bsdf.inputs.get("Base Color").default_value = [0, 0, 0, 1];
bsdf.inputs.get("Roughness").default_value = 1.0;
bsdf.inputs.get("Metallic").default_value = 0.0;
const spec = bsdf.inputs.get("Specular IOR Level") || bsdf.inputs.get("Specular");
if (spec) spec.default_value = 0.0;
ob.data.materials.append(mat);
C.view_layer.update();
return { objects: sc.objects.length };
JS

cat > "$WORK/probe_source_light.js" <<'JS'
const ob = D.objects.get("SourceRed");
if (!ob) return { present: false };
return {
  present: true,
  type: String(ob.type),
  hide_render: !!ob.hide_render,
  energy: ob.data.energy,
  color: [ob.data.color[0], ob.data.color[1], ob.data.color[2]],
};
JS

write_hdri() {
  python3 - "$HDRI" <<'PY'
import math, sys
path = sys.argv[1]
w, h = 8, 4
out = bytearray(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y %d +X %d\n" % (h, w))
for y in range(h):
    for x in range(w):
        if y < h // 2:
            r, g, b = 2.0 - x * 0.1, 1.1 + y * 0.1, 0.3
        else:
            r, g, b = 0.25, 0.5 + (x / w) * 0.5, 1.9 - y * 0.1
        m = max(r, g, b)
        e = int(math.floor(math.log2(m))) + 1 if m > 1e-32 else 0
        scale = (2.0 ** e) / 256.0 if e > 0 else 0.0
        rgb = [min(255, max(0, int(c / scale))) if scale else 0 for c in (r, g, b)]
        out.extend(rgb + [e + 128])
open(path, "wb").write(out)
PY
}
write_hdri
printf 'not a radiance hdri\n' > "$WORK/hdri/broken.hdr"
cp "$HDRI" "$WORK/hdri/env.png"

log "1. Build three-depth GLB fixture and validate focal, DOF and multi-view cases"
ba_session build session.reset --width 64 --height 64 >/dev/null
ba_session build script.run --path "$WORK/build_fixture.js" > "$WORK/build.json"
save_result "$WORK/build.json" "$WORK/build.result.json"
python3 - "$WORK/build.result.json" <<'PY'
import json, sys
r = json.load(open(sys.argv[1]))
assert r["objects"] == 3, r
PY
ba_session build session.save --path "$WORK/fixture-src/source.blend" >/dev/null
cp "$WORK/fixture-src/source.blend" "$WORK/export-copy.blend"
ba_session build session.reset --width 64 --height 64 >/dev/null
ba_session build session.open --path "$WORK/export-copy.blend" >/dev/null
ba_session build script.run --path "$GLB_JS" \
  --params "{\"action\":\"export\",\"path\":\"$FIXTURE_GLB\"}" > "$WORK/export.json"
save_result "$WORK/export.json" "$WORK/export.result.json"
python3 - "$WORK/export.result.json" <<'PY'
import json, sys
r = json.load(open(sys.argv[1]))
assert r["action"] == "export" and sorted(p["id"] for p in r["parts"]) == ["far", "mid", "near"], r
PY
FIXTURE_TREE_BEFORE="$(tree_hash "$WORK/fixture-src")"
FIXTURE_GLB_SHA="$(sha_of "$FIXTURE_GLB")"
HDRI_SHA="$(sha_of "$HDRI")"

# Translucent chair-like GLB: every material uses BLEND, alpha 0.15, doubleSided true.
python3 - "$FIXTURE_GLB" "$WORK/fixture/transparent.glb" <<'PY'
import json, struct, sys
src, dst = sys.argv[1], sys.argv[2]
raw = open(src, "rb").read()
magic, version, total = struct.unpack_from("<III", raw, 0)
assert magic == 0x46546C67 and version == 2 and total == len(raw)
json_len, json_type = struct.unpack_from("<II", raw, 12)
assert json_type == 0x4E4F534A and json_len <= len(raw) - 20
doc = json.loads(raw[20:20 + json_len])
rest = raw[20 + json_len:]
assert len(doc.get("materials", [])) == 3
doc["materials"] = [{
    "doubleSided": True,
    "alphaMode": "BLEND",
    "pbrMetallicRoughness": {
        "baseColorFactor": [1, 0, 0, 0.15],
        "metallicFactor": 0,
        "roughnessFactor": 1,
    },
} for _ in doc["materials"]]
body = json.dumps(doc, separators=(",", ":")).encode()
body += b" " * ((4 - len(body) % 4) % 4)
chunk = struct.pack("<II", len(body), 0x4E4F534A) + body + rest
open(dst, "wb").write(struct.pack("<III", 0x46546C67, 2, 12 + len(chunk)) + chunk)
PY

# Pure-black opaque silhouette fixture for transparent-background acceptance.
ba_session build session.reset --width 64 --height 64 >/dev/null
ba_session build script.run --path "$WORK/build_black.js" > "$WORK/build-black.json"
save_result "$WORK/build-black.json" "$WORK/build-black.result.json"
python3 - "$WORK/build-black.result.json" <<'PY'
import json, sys
r = json.load(open(sys.argv[1]))
assert r["objects"] == 1, r
PY
ba_session build session.save --path "$WORK/black-src/source.blend" >/dev/null
cp "$WORK/black-src/source.blend" "$WORK/black-export.blend"
ba_session build session.reset --width 64 --height 64 >/dev/null
ba_session build session.open --path "$WORK/black-export.blend" >/dev/null
ba_session build script.run --path "$GLB_JS" \
  --params "{\"action\":\"export\",\"path\":\"$WORK/fixture/black.glb\"}" > "$WORK/export-black.json"
save_result "$WORK/export-black.json" "$WORK/export-black.result.json"
python3 - "$WORK/export-black.result.json" <<'PY'
import json, sys
r = json.load(open(sys.argv[1]))
assert r["action"] == "export" and [p["id"] for p in r["parts"]] == ["silhouette"], r
PY

# Multi-view positive: 3 views in one isolated reopen, distinct cameras/images.
fresh_import render
ba_session render script.run --path "$INSPECT_JS" > "$WORK/inspect.raw"
save_result "$WORK/inspect.raw" "$WORK/render-inspect-before.json"
P="$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/views35" mode review resolution 192 samples 4 seed 1 views front,right,isometric lens_mm 35)"
run_render render "$WORK/views35" "$P" "$WORK/views35.json"
python3 "$WORK/check_render.py" capture "$WORK/views35.json" "$WORK/views35" \
  --mode review --resolution 192 --samples 4 --seed 1 --views front,right,isometric --lens 35
python3 "$WORK/check_render.py" diff "$WORK/views35/front.png" "$WORK/views35/right.png" 2.0
python3 "$WORK/check_render.py" diff "$WORK/views35/front.png" "$WORK/views35/isometric.png" 2.0
python3 "$WORK/check_render.py" diff "$WORK/views35/right.png" "$WORK/views35/isometric.png" 1.0
# Multi-view negatives: invalid name, duplicates, missing target, no outputs.
for neg in invalid_view duplicate_view; do
  mkdir -p "$WORK/neg-$neg"
done
expect_render_error render "$WORK/neg-invalid_view" \
  "$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/neg-invalid_view" mode review resolution 64 samples 1 views diagonal)" \
  "params.views contains unsupported view"
expect_render_error render "$WORK/neg-duplicate_view" \
  "$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/neg-duplicate_view" mode review resolution 64 samples 1 views front,front)" \
  "params.views repeats view"
[ -z "$(ls -A "$WORK/neg-invalid_view")" ] || fail "invalid view wrote outputs"
[ -z "$(ls -A "$WORK/neg-duplicate_view")" ] || fail "duplicate view wrote outputs"

# Focal length positive: 35 mm vs 85 mm auto-framed front; lens/distance and image differ.
P="$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/lens85" mode review resolution 192 samples 4 seed 1 views front lens_mm 85)"
run_render render "$WORK/lens85" "$P" "$WORK/lens85.json"
python3 "$WORK/check_render.py" capture "$WORK/lens85.json" "$WORK/lens85" \
  --mode review --resolution 192 --samples 4 --seed 1 --views front --lens 85
python3 "$WORK/check_render.py" diff "$WORK/views35/front.png" "$WORK/lens85/front.png" 0.8
python3 - "$WORK/views35.json" "$WORK/lens85.json" <<'PY'
import json, sys
a = json.load(open(sys.argv[1]))["shots"][0]["camera"]
b = json.load(open(sys.argv[2]))["shots"][0]["camera"]
assert abs(a["lens_mm"] - 35) < 1e-5 and abs(b["lens_mm"] - 85) < 1e-5, (a, b)
assert b["distance_m"] > a["distance_m"] * 1.3, (a["distance_m"], b["distance_m"])
print("ok focal 35mm distance=%.3f 85mm distance=%.3f" % (a["distance_m"], b["distance_m"]))
PY
# Focal length negatives: out-of-range lens rejected before outputs.
mkdir -p "$WORK/neg-lens-low" "$WORK/neg-lens-high"
expect_render_error render "$WORK/neg-lens-low" \
  "$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/neg-lens-low" mode review resolution 64 samples 1 views front lens_mm 8)" \
  "params.lens_mm must be between 12 and 300"
expect_render_error render "$WORK/neg-lens-high" \
  "$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/neg-lens-high" mode review resolution 64 samples 1 views front lens_mm 301)" \
  "params.lens_mm must be between 12 and 300"
[ -z "$(ls -A "$WORK/neg-lens-low")" ] || fail "low lens guard wrote outputs"
[ -z "$(ls -A "$WORK/neg-lens-high")" ] || fail "high lens guard wrote outputs"

# DOF positive: f/0.5 focus near blurs the far blue cube; f/0.5 focus far
# and f/22 focus near stay sharp on it; actual focus distances differ.
for spec in "dof_near_low:0.5:near" "dof_far_low:0.5:far" "dof_near_high:22:near"; do
  IFS=: read -r name fstop focus <<<"$spec"
  P="$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/$name" mode review resolution 192 samples 8 seed 1 views front lens_mm 50 dof_fstop "$fstop" focus "$focus")"
  run_render render "$WORK/$name" "$P" "$WORK/$name.json"
  python3 "$WORK/check_render.py" capture "$WORK/$name.json" "$WORK/$name" \
    --mode review --resolution 192 --samples 8 --seed 1 --views front --lens 50 \
    --dof-fstop "$fstop" --focus "$focus"
done
python3 - "$WORK/dof_near_low.json" "$WORK/dof_far_low.json" <<'PY'
import json, sys
a = json.load(open(sys.argv[1]))["shots"][0]["camera"]["dof"]
b = json.load(open(sys.argv[2]))["shots"][0]["camera"]["dof"]
assert a["use_dof"] is True and b["use_dof"] is True
assert a["focus_distance_m"] < b["focus_distance_m"] * 0.85, (a, b)
print("ok dof focus near=%.3f far=%.3f" % (a["focus_distance_m"], b["focus_distance_m"]))
PY
python3 "$WORK/check_render.py" dof \
  "$WORK/dof_near_low/front.png" "$WORK/dof_far_low/front.png" "$WORK/dof_near_high/front.png"
python3 "$WORK/check_render.py" diff "$WORK/dof_near_low/front.png" "$WORK/dof_far_low/front.png" 0.15
python3 "$WORK/check_render.py" diff "$WORK/dof_near_low/front.png" "$WORK/dof_near_high/front.png" 0.15
# DOF negatives: invalid f-stop, focus without DOF, unknown focus target.
for neg in dof-zero dof-focus-no-fstop dof-missing-focus; do
  mkdir -p "$WORK/neg-$neg"
done
expect_render_error render "$WORK/neg-dof-zero" \
  "$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/neg-dof-zero" mode review resolution 64 samples 1 views front dof_fstop 0)" \
  "params.dof_fstop must be greater than zero"
expect_render_error render "$WORK/neg-dof-focus-no-fstop" \
  "$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/neg-dof-focus-no-fstop" mode review resolution 64 samples 1 views front focus near)" \
  "params.focus requires params.dof_fstop"
expect_render_error render "$WORK/neg-dof-missing-focus" \
  "$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/neg-dof-missing-focus" mode review resolution 64 samples 1 views front dof_fstop 1.4 focus absent)" \
  "no visible MESH with bk_id"
for neg in dof-zero dof-focus-no-fstop dof-missing-focus; do
  dir="$WORK/neg-$neg"; [ -z "$(ls -A "$dir")" ] || fail "DOF negative wrote outputs: $neg"
done

log "2. Studio/three-point lighting, HDRI and transparent background"
P="$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/three_point" mode review resolution 192 samples 8 seed 1 views front lighting three_point)"
run_render render "$WORK/three_point" "$P" "$WORK/three_point.json"
python3 "$WORK/check_render.py" capture "$WORK/three_point.json" "$WORK/three_point" \
  --mode review --resolution 192 --samples 8 --seed 1 --views front --lighting three_point
P="$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/studio" mode review resolution 192 samples 8 seed 1 views front lighting studio)"
run_render render "$WORK/studio" "$P" "$WORK/studio.json"
python3 "$WORK/check_render.py" capture "$WORK/studio.json" "$WORK/studio" \
  --mode review --resolution 192 --samples 8 --seed 1 --views front --lighting studio
python3 "$WORK/check_render.py" diff "$WORK/three_point/front.png" "$WORK/studio/front.png" 5.0
mkdir -p "$WORK/neg-lighting"
expect_render_error render "$WORK/neg-lighting" \
  "$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/neg-lighting" mode review resolution 64 samples 1 views front lighting neon)" \
  "params.lighting must be"
[ -z "$(ls -A "$WORK/neg-lighting")" ] || fail "invalid lighting wrote outputs"

P="$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/hdri_flat" mode review resolution 192 samples 8 seed 1 views front lighting three_point)"
run_render render "$WORK/hdri_flat" "$P" "$WORK/hdri_flat.json"
P="$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/hdri" mode review resolution 192 samples 8 seed 1 views front lighting three_point hdri "$HDRI")"
run_render render "$WORK/hdri" "$P" "$WORK/hdri.json"
python3 "$WORK/check_render.py" capture "$WORK/hdri.json" "$WORK/hdri" \
  --mode review --resolution 192 --samples 8 --seed 1 --views front --lighting three_point --hdri
python3 "$WORK/check_render.py" diff "$WORK/hdri_flat/front.png" "$WORK/hdri/front.png" 20.0
[ "$(sha_of "$HDRI")" = "$HDRI_SHA" ] || fail "HDRI source changed"
mkdir -p "$WORK/neg-hdri-ext" "$WORK/neg-hdri-broken"
expect_render_error render "$WORK/neg-hdri-ext" \
  "$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/neg-hdri-ext" mode review resolution 64 samples 1 views front hdri "$WORK/hdri/env.png")" \
  "params.hdri must be a .hdr or .exr file"
expect_render_error render "$WORK/neg-hdri-broken" \
  "$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/neg-hdri-broken" mode review resolution 64 samples 1 views front hdri "$WORK/hdri/broken.hdr")" \
  ""
[ -z "$(ls -A "$WORK/neg-hdri-ext")" ] || fail "bad HDRI extension wrote outputs"
[ -z "$(ls -A "$WORK/neg-hdri-broken")" ] || fail "broken HDRI wrote outputs"

P="$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/transparent" mode review resolution 192 samples 8 seed 1 views front lighting studio hdri "$HDRI" transparent_background true)"
run_render render "$WORK/transparent" "$P" "$WORK/transparent.json"
python3 "$WORK/check_render.py" capture "$WORK/transparent.json" "$WORK/transparent" \
  --mode review --resolution 192 --samples 8 --seed 1 --views front --lighting studio --hdri --transparent
mkdir -p "$WORK/neg-transparent-flag"
expect_render_error render "$WORK/neg-transparent-flag" \
  "{\"action\":\"render\",\"glb\":\"$FIXTURE_GLB\",\"out_dir\":\"$WORK/neg-transparent-flag\",\"mode\":\"review\",\"resolution\":64,\"samples\":1,\"views\":[\"front\"],\"transparent_background\":\"yes\"}" \
  "params.transparent_background must be a boolean"
[ -z "$(ls -A "$WORK/neg-transparent-flag")" ] || fail "bad transparency flag wrote outputs"

log "2b. Transparent background accepts semi-transparent and pure-black subjects"
fresh_import_glb translucent "$WORK/fixture/transparent.glb"
P="$(json_params action render glb "$WORK/fixture/transparent.glb" out_dir "$WORK/translucent" mode review resolution 128 samples 16 seed 1 views front transparent_background true)"
run_render translucent "$WORK/translucent" "$P" "$WORK/translucent.json"
python3 "$WORK/check_render.py" capture "$WORK/translucent.json" "$WORK/translucent" \
  --mode review --resolution 128 --samples 16 --seed 1 --views front --transparent
python3 "$WORK/check_render.py" transparent "$WORK/translucent/front.png" --kind semi

fresh_import_glb silhouette "$WORK/fixture/black.glb"
P="$(json_params action render glb "$WORK/fixture/black.glb" out_dir "$WORK/black_silhouette" mode review resolution 64 samples 4 seed 1 views front transparent_background true)"
run_render silhouette "$WORK/black_silhouette" "$P" "$WORK/black_silhouette.json"
python3 "$WORK/check_render.py" capture "$WORK/black_silhouette.json" "$WORK/black_silhouette" \
  --mode review --resolution 64 --samples 4 --seed 1 --views front --transparent --contract-ids silhouette
python3 "$WORK/check_render.py" transparent "$WORK/black_silhouette/front.png" --kind black

log "3. Review/final quality, batch/turntable, target framing, source isolation and output protection"
P="$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/review_default" mode review views front)"
run_render render "$WORK/review_default" "$P" "$WORK/review_default.json"
python3 "$WORK/check_render.py" capture "$WORK/review_default.json" "$WORK/review_default" \
  --mode review --resolution 512 --samples 8 --seed 20261219 --views front
P="$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/final" mode final resolution 1024 samples 16 seed 1 views front)"
run_render render "$WORK/final" "$P" "$WORK/final.json"
python3 "$WORK/check_render.py" capture "$WORK/final.json" "$WORK/final" \
  --mode final --resolution 1024 --samples 16 --seed 1 --views front
for neg in final-low-res final-low-samples review-high-res review-high-samples turntable-one; do
  mkdir -p "$WORK/neg-$neg"
done
expect_render_error render "$WORK/neg-final-low-res" \
  "$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/neg-final-low-res" mode final resolution 512 samples 16 views front)" \
  "final params.resolution must be an integer from 1024"
expect_render_error render "$WORK/neg-final-low-samples" \
  "$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/neg-final-low-samples" mode final resolution 1024 samples 15 views front)" \
  "final params.samples must be an integer from 16"
expect_render_error render "$WORK/neg-review-high-res" \
  "$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/neg-review-high-res" mode review resolution 2048 samples 1 views front)" \
  "review params.resolution must be an integer from 16 through 1024"
expect_render_error render "$WORK/neg-review-high-samples" \
  "$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/neg-review-high-samples" mode review resolution 64 samples 17 views front)" \
  "review params.samples must be an integer from 1 through 16"
expect_render_error render "$WORK/neg-turntable-one" \
  "$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/neg-turntable-one" mode review resolution 64 samples 1 turntable 1)" \
  "params.turntable must be an integer from 2 through 72"
for neg in final-low-res final-low-samples review-high-res review-high-samples turntable-one; do
  dir="$WORK/neg-$neg"; [ -z "$(ls -A "$dir")" ] || fail "mode/turntable guard wrote outputs: $neg"
done

# Batch views + turntable in one isolated run; 6 outputs, fixed orbit scale, distinct frames.
P="$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/batch" mode review resolution 128 samples 2 seed 2 views front,right turntable 4 lens_mm 50)"
run_render render "$WORK/batch" "$P" "$WORK/batch.json"
python3 "$WORK/check_render.py" capture "$WORK/batch.json" "$WORK/batch" \
  --mode review --resolution 128 --samples 2 --seed 2 --views front,right --turntable 4 --lens 50

# Target framing (explicit bk_id) while all visible meshes still render.
P="$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/target_near" mode review resolution 128 samples 2 seed 1 views front target near)"
run_render render "$WORK/target_near" "$P" "$WORK/target_near.json"
python3 "$WORK/check_render.py" capture "$WORK/target_near.json" "$WORK/target_near" \
  --mode review --resolution 128 --samples 2 --seed 1 --views front --target near
python3 - "$WORK/target_near.json" <<'PY'
import json, sys
r = json.load(open(sys.argv[1]))
b = r["framing_bounds"]
assert b["min"][0] > -0.55 and b["max"][0] < -0.1, b
assert b["min"][1] > -0.8 and b["max"][1] < -0.3, b
assert b["min"][2] > 0.15 and b["max"][2] < 0.6, b
assert r["target"]["framing_object_ids"] == ["near"], r["target"]
PY
mkdir -p "$WORK/neg-missing-target"
expect_render_error render "$WORK/neg-missing-target" \
  "$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/neg-missing-target" mode review resolution 64 samples 1 views front target absent)" \
  "no MESH with bk_id"
[ -z "$(ls -A "$WORK/neg-missing-target")" ] || fail "missing target wrote outputs"

# Source light isolation: source light is muted during render and restored after.
fresh_import srclight
ba_session srclight script.run --code 'const ld=D.lights.new("SourceRed","SUN"); ld.energy=20; ld.color=[1,0,0]; const ob=D.objects.new("SourceRed",ld); C.scene.collection.objects.link(ob); return ob.name;' >/dev/null
P="$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/source_light" mode review resolution 96 samples 2 seed 1 views front)"
run_render srclight "$WORK/source_light" "$P" "$WORK/source_light.json"
python3 "$WORK/check_render.py" capture "$WORK/source_light.json" "$WORK/source_light" \
  --mode review --resolution 96 --samples 2 --seed 1 --views front
python3 - "$WORK/source_light.json" <<'PY'
import json, sys
r = json.load(open(sys.argv[1]))
lights = [x for x in r["source_lights"] if x["name"] == "SourceRed"]
assert len(lights) == 1, r["source_lights"]
assert lights[0]["hide_before"] is False
assert lights[0]["hide_during"] is True
assert lights[0]["hide_restored"] is True
PY
ba_session srclight script.run --path "$WORK/probe_source_light.js" > "$WORK/srclight.raw"
save_result "$WORK/srclight.raw" "$WORK/srclight.state.json"
python3 - "$WORK/srclight.state.json" <<'PY'
import json, sys
s = json.load(open(sys.argv[1]))
assert s["present"] is True and s["type"] == "LIGHT" and s["hide_render"] is False, s
assert abs(s["energy"] - 20) < 1e-5 and s["color"][0] > 0.9 and s["color"][1] < 0.1, s
PY

# Stale output guard and empty-scene/negative cleanup.
mkdir -p "$WORK/stale"
printf 'keep\n' > "$WORK/stale/front.png"
expect_render_error render "$WORK/stale" \
  "$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/stale" mode review resolution 64 samples 1 views front)" \
  "output already exists"
[ "$(cat "$WORK/stale/front.png")" = "keep" ] || fail "stale output changed"
[ "$(ls -A "$WORK/stale")" = "front.png" ] || fail "stale-output guard created files"

fresh_import empty
ba_session empty session.reset --width 64 --height 64 >/dev/null
mkdir -p "$WORK/neg-empty"
expect_render_error empty "$WORK/neg-empty" \
  "$(json_params action render glb "$FIXTURE_GLB" out_dir "$WORK/neg-empty" mode review views front)" \
  "active scene has no objects"
[ -z "$(ls -A "$WORK/neg-empty")" ] || fail "empty-scene guard wrote outputs"

# Reopened scene and sources remain unchanged after all success and error runs.
ba_session render script.run --path "$INSPECT_JS" > "$WORK/inspect.raw"
save_result "$WORK/inspect.raw" "$WORK/render-inspect-after.json"
cmp -s "$WORK/render-inspect-before.json" "$WORK/render-inspect-after.json" \
  || fail "rendered scene changed after direct render runs"
[ "$(tree_hash "$WORK/fixture-src")" = "$FIXTURE_TREE_BEFORE" ] || fail "fixture source changed"
[ "$(sha_of "$FIXTURE_GLB")" = "$FIXTURE_GLB_SHA" ] || fail "fixture GLB changed"
[ "$(sha_of "$HDRI")" = "$HDRI_SHA" ] || fail "fixture HDRI changed"

# Optional bk studio CLI wrapper verification when BK is supplied.
if [[ -n "${BK:-}" ]]; then
  log "4. Optional bk studio CLI wrapper: evidence, output protection and published readback"
  CLI_OUT="$WORK/cli"
  "$BK" --json studio "$FIXTURE_GLB" --out "$CLI_OUT" --mode review --resolution 96 --samples 2 --seed 1 --views front --lens 50 > "$WORK/cli.json"
  jq -e '.ok == true and .data.schema == "bk.studio.render/1" and .data.mode == "review" and .data.checks.outputs_published_and_read_back == true and .data.checks.selected != true' "$WORK/cli.json" >/dev/null 2>&1 \
    || jq -e '.ok == true and .data.schema == "bk.studio.render/1" and .data.mode == "review" and .data.checks.outputs_published_and_read_back == true' "$WORK/cli.json" >/dev/null
  [[ -f "$CLI_OUT/review/render.json" && -f "$CLI_OUT/review/renders/front.png" ]] \
    || fail "CLI wrapper did not publish review outputs"
  CLI_SHA="$(sha_of "$CLI_OUT/review/renders/front.png")"
  set +e
  "$BK" --json studio "$FIXTURE_GLB" --out "$CLI_OUT" --mode review --resolution 96 --samples 2 --seed 1 --views front > "$WORK/cli-repeat.json"
  REPEAT_CODE=$?
  set -e
  [[ $REPEAT_CODE -eq 5 ]] || fail "CLI repeat exit code $REPEAT_CODE"
  jq -e '.ok == false and .error.code == "OUTPUT_EXISTS"' "$WORK/cli-repeat.json" >/dev/null || fail "CLI repeat not refused"
  [ "$(sha_of "$CLI_OUT/review/renders/front.png")" = "$CLI_SHA" ] || fail "CLI repeat changed output"
  set +e
  "$BK" --json studio "$FIXTURE_GLB" --out "$CLI_OUT" --mode final --resolution 512 --samples 16 --views front > "$WORK/cli-bad.json"
  BAD_CODE=$?
  set -e
  [[ $BAD_CODE -ne 0 ]] || fail "CLI accepted final below floor"
  [[ ! -e "$CLI_OUT/final" ]] || fail "CLI bad final created output"
  "$BK" --json studio "$FIXTURE_GLB" --out "$WORK/cli-final" --mode final --resolution 1024 --samples 16 --seed 1 --views front > "$WORK/cli-final.json"
  jq -e '.ok == true and .data.mode == "final" and .data.quality.final_delivery_floor == true and .data.shots[0].readback.non_empty == true and .data.checks.outputs_published_and_read_back == true' "$WORK/cli-final.json" >/dev/null || fail "CLI final evidence wrong"
  [[ -f "$WORK/cli-final/final/renders/front.png" ]] || fail "CLI final output missing"
  "$BK" --json studio "$WORK/fixture/transparent.glb" --out "$WORK/cli-translucent" --mode review --resolution 128 --samples 16 --seed 1 --views front --transparent-background > "$WORK/cli-translucent.json"
  jq -e '.ok == true and .data.mode == "review" and .data.shots[0].readback.non_empty == true and .data.shots[0].readback.opaque_pixels == 0 and (.data.shots[0].readback.semi_transparent_pixels > 0) and .data.shots[0].readback.border_transparent_fraction >= 0.95 and .data.checks.transparent_policy_verified == true and .data.checks.outputs_published_and_read_back == true' "$WORK/cli-translucent.json" >/dev/null \
    || fail "CLI translucent transparent-background evidence wrong"
  [[ -f "$WORK/cli-translucent/review/renders/front.png" ]] || fail "CLI translucent output missing"
  "$BK" --json studio "$WORK/fixture/black.glb" --out "$WORK/cli-black" --mode review --resolution 64 --samples 4 --seed 1 --views front --transparent-background > "$WORK/cli-black.json"
  jq -e '.ok == true and .data.shots[0].readback.non_empty == true and .data.shots[0].readback.unique_colors == 1 and .data.shots[0].readback.luma_max == 0 and .data.shots[0].readback.opaque_pixels > 0 and .data.checks.transparent_policy_verified == true' "$WORK/cli-black.json" >/dev/null \
    || fail "CLI pure-black silhouette evidence wrong"
  [[ -f "$WORK/cli-black/review/renders/front.png" ]] || fail "CLI black silhouette output missing"
  echo "ok wrapper CLI review/final, translucent/black transparency and OUTPUT_EXISTS"
fi

printf 'ok: render focal/DOF/multi-view, studio/three-point lighting, HDRI, transparent background, review/final, batch/turntable, isolation and output guards passed\n'
nsample="$(ls "$WORK/views35" | head -1)"
printf 'sample output: %s/front.png\n' "$WORK/views35" >/dev/null
printf 'sample root: %s\n' "$WORK"

