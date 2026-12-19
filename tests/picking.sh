#!/usr/bin/env bash
# Tests scripts/picking.js with the pinned Baku 0.7.5 runtime.
# Requires BK_BA=/path/to/ba (or ba on PATH), python3, and ImageMagick magick.
# One runtime root, one working session plus a disposable reference session.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PICKING="$REPO_ROOT/scripts/picking.js"
EDIT="$REPO_ROOT/scripts/edit.js"
INSPECT="$REPO_ROOT/scripts/inspect.js"
PREVIEW="$REPO_ROOT/scripts/preview.js"
BA="${BK_BA:-ba}"
if [ ! -x "$BA" ] && ! command -v "$BA" >/dev/null 2>&1; then
  printf 'BK_BA must name a Baku 0.7.5 ba binary (or put ba on PATH): %s\n' "$BA" >&2
  exit 2
fi
VERSION="$("$BA" --version 2>/dev/null || true)"
case "$VERSION" in
  "ba 0.7.5 "*) ;;
  *) printf 'tests/picking.sh requires Baku 0.7.5, got: %s\n' "$VERSION" >&2; exit 2 ;;
esac
MAGICK="${MAGICK:-magick}"
command -v "$MAGICK" >/dev/null 2>&1 || { echo "ImageMagick magick is required" >&2; exit 2; }
command -v python3 >/dev/null 2>&1 || { echo "python3 is required" >&2; exit 2; }
for required in "$PICKING" "$EDIT" "$INSPECT" "$PREVIEW"; do
  [ -f "$required" ] || { printf 'missing required file: %s\n' "$required" >&2; exit 2; }
done

WORK="$(mktemp -d "${TMPDIR:-/tmp}/bk-picking.XXXXXX")"
RT="$WORK/runtime"
export BAKU_RUNTIME_DIR="$RT" BAKU_GPU=0 MAGICK
mkdir -p "$RT" "$WORK/fixtures" "$WORK/out" "$WORK/helpers"
KEEP="${KEEP:-0}"
cleanup() {
  for session in picking reference; do
    "$BA" --runtime-dir "$RT" --session "$session" session.shutdown >/dev/null 2>&1 || true
  done
  if [ "$KEEP" = "1" ]; then printf 'kept work directory: %s\n' "$WORK"; else rm -rf "$WORK"; fi
}
trap cleanup EXIT

ba() { command "$BA" --runtime-dir "$RT" --session picking "$@"; }
bap() { command "$BA" --runtime-dir "$RT" --session reference "$@"; }
check() { python3 "$WORK/check.py" "$@"; }
pick() { ba script "$PICKING" --root "$WORK" --params "$1" > "$2"; }

cat > "$WORK/check.py" <<'PY'
import json, math, os, re, subprocess, sys

MAGICK = os.environ.get("MAGICK", "magick")


def need(cond, msg):
    if not cond:
        raise AssertionError(msg)


def near(a, b, tol=1e-5):
    return isinstance(a, (int, float)) and isinstance(b, (int, float)) and abs(a - b) <= tol


def vnear(a, b, tol=1e-5):
    return isinstance(a, list) and isinstance(b, list) and len(a) == len(b) and all(near(x, y, tol) for x, y in zip(a, b))


def load(path):
    with open(path, encoding="utf-8") as f:
        data = json.load(f)
    return data["result"] if isinstance(data, dict) and "result" in data and isinstance(data["result"], dict) else data


def ok_result(path, action):
    r = load(path)
    need(r.get("ok") is True, f"{path}: expected ok, got {r.get('error') or r}")
    need(r.get("action") == action, f"{path}: action {r.get('action')} != {action}")
    need(r.get("read_only") is True and r.get("changed") is False, f"{path}: read-only markers")
    return r


def error_result(path, action, code, changed_contains=None):
    r = load(path)
    need(r.get("ok") is False, f"{path}: expected failure, got ok")
    if action is not None:
        need(r.get("action") == action, f"{path}: action {r.get('action')} != {action}")
    need(r.get("changed") is False, f"{path}: changed flag on error")
    err = r.get("error") or {}
    need(err.get("code") == code, f"{path}: error code {err.get('code')} != {code}")
    if changed_contains is not None:
        details = err.get("details") or {}
        changed = details.get("changed")
        need(isinstance(changed, list), f"{path}: missing changed list in {details}")
        for item in changed_contains:
            need(item in changed, f"{path}: changed {changed} does not include {item}")
    return r


def identify(path):
    out = subprocess.run([MAGICK, "identify", "-format", "%w %h %[channels]", path], check=True, capture_output=True).stdout.decode().split()
    return int(out[0]), int(out[1]), out[2]


def pixel(path, x, y):
    fmt = f"%[pixel:p{{{x},{y}}}]"
    text = subprocess.run([MAGICK, path, "-format", fmt, "info:"], check=True, capture_output=True).stdout.decode().strip()
    m = re.match(r"s?rgba?\(([^)]+)\)", text)
    need(m, f"unexpected pixel format {text} at {x},{y}")
    parts = [p.strip() for p in m.group(1).split(",")]
    vals = []
    for idx, p in enumerate(parts):
        if p.endswith("%"):
            vals.append(round(float(p[:-1]) * 255 / 100))
        elif p in ("true", "false"):
            vals.append(255 if p == "true" else 0)
        else:
            try:
                num = float(p)
                if idx == 3 and 0.0 <= num <= 1.0:
                    vals.append(round(num * 255))
                else:
                    vals.append(round(num))
            except ValueError:
                vals.append(p)
    return vals


def rgb_at(path, x, y):
    p = pixel(path, x, y)
    return p[:3], (p[3] if len(p) > 3 else 255)


def png_rgb(path):
    w, h, _ = identify(path)
    raw = subprocess.run([MAGICK, path, "-depth", "8", "rgb:-"], check=True, capture_output=True).stdout
    need(len(raw) == w * h * 3, f"{path}: raw rgb length")
    return w, h, raw


def check_meta(meta, path, res, pass_name):
    need(meta["path"] == path, f"{pass_name}: path mismatch")
    need(meta["width"] == res and meta["height"] == res, f"{pass_name}: dimensions")
    need(isinstance(meta["bytes"], int) and meta["bytes"] > 0, f"{pass_name}: bytes")
    w, h, channels = identify(path)
    need(w == res and h == res, f"{pass_name}: PNG dimensions {w}x{h}")
    need("srgb" in channels or "gray" in channels or "b-w" in channels, f"{pass_name}: channels {channels}")


def state_from_preview(a):
    path, out_path = a[0], a[1]
    r = load(path)
    need(r.get("ok") is True and r.get("action") == "preview", f"{path}: preview failed {r.get('error')}")
    with open(out_path, "w", encoding="utf-8") as f:
        json.dump(r["state"], f)


def preview_checks(a):
    path, out_dir, res = a[0], a[1], int(a[2])
    r = ok_result(path, "preview")
    c = r["camera"]
    need(c["view"] == "front" and c["mode"] == "orthographic" and c["camera_type"] == "ORTHO", "camera mode")
    need(vnear(c["target"], [0.04, 0, 0.22]) and vnear(c["location"], [0.04, -8, 0.22]), "camera target/location")
    need(near(c["ortho_scale"], 0.8) and c["lens_mm"] is None, "ortho framing")
    need(near(c["clip_start"], 0.008) and near(c["clip_end"], 1800), "clip range")
    need(c["resolution"] == res and c["resolution_x"] == res and c["resolution_y"] == res, "resolution")
    need(near(c["frame_m"], 0.8, 1e-9) and near(c["pixels_per_meter"], res / 0.8, 1e-6), "frame scale")
    need(c["sensor_width_mm"] == 36 and c["shift_x"] == 0 and c["shift_y"] == 0, "sensor/shift")
    s = r["state"]
    need(s["schema"] == "bk-picking-state/2", "state schema")
    need(s["preview_kind"] == "geometry" and s["pickable"] is True and s["section"] is None, f"geometry preview state kind {s.get('preview_kind')}")
    for key in ("token", "section_token", "projection_token", "geometry_token", "camera_token"):
        need(re.fullmatch(r"[0-9a-f]{16}", s[key]), "state " + key)
    need(s["frame"] == 1 and near(s["subframe"], 0, 1e-9) and s["resolution"] == res, "state frame/resolution")
    need(s["geometry"]["parts"] == 2 and s["geometry"]["triangles"] == 24 and s["geometry"]["unit_scale_length"] == 1, "state geometry summary")
    need(s["geometry"]["visible_objects"] == ["BackPanel", "FrontBlock"], "state visible objects")
    need(s["camera"]["clip_start"] == c["clip_start"] and s["camera"]["clip_end"] == c["clip_end"], "state clip binding")

    passes = r["passes"]
    need(set(passes) == {"id", "depth", "normal", "silhouette"}, f"passes {sorted(passes)}")
    for name in ("id", "depth", "normal", "silhouette"):
        check_meta(passes[name], f"{out_dir}/picking-{name}.png", res, name)

    idp = passes["id"]
    need(idp["background"] == [0, 0, 0], "id background")
    legend = {entry["part"]["id"]: entry for entry in idp["legend"]}
    need(set(legend) == {"back-panel", "front-block"}, f"id legend {legend.keys()}")
    need(legend["back-panel"]["part"]["label"] == "Back Panel" and legend["front-block"]["part"]["label"] == "Front Block", "legend labels")
    colors = {k: v["color"] for k, v in legend.items()}
    need(len({tuple(v) for v in colors.values()}) == 2, "legend colors distinct")

    id_path = passes["id"]["path"]
    rgb, alpha = rgb_at(id_path, 90, 130)
    need(rgb == colors["front-block"] and alpha == 255, f"id front pixel {rgb} alpha {alpha}")
    rgb, alpha = rgb_at(id_path, 170, 130)
    need(rgb == colors["back-panel"] and alpha == 255, f"id back pixel {rgb} alpha {alpha}")
    rgb, alpha = rgb_at(id_path, 48, 130)
    need(rgb == colors["front-block"] and alpha == 255, f"id front protrusion {rgb} alpha {alpha}")
    rgb, alpha = rgb_at(id_path, 230, 20)
    need(rgb == [0, 0, 0] and alpha == 255, f"id background {rgb} alpha {alpha}")

    # Expected projection from the fixture camera: screen x=128+(x-0.04)*320,
    # screen y=128-(z-0.22)*320 for pixel centres col+0.5,row+0.5.
    def covered_rect(xmin, xmax, zmin, zmax):
        cols = [c for c in range(res) if xmin <= 0.04 + (c + 0.5 - 128) / 320.0 <= xmax]
        rows = [r for r in range(res) if zmin <= 0.22 - (r + 0.5 - 128) / 320.0 <= zmax]
        return {(c, r) for c in cols for r in rows}

    front = covered_rect(-0.22, 0.04, 0.06, 0.34)
    back = covered_rect(-0.20, 0.30, 0.01, 0.43)
    need(len(front) == 7387, f"front rect pixel count {len(front)}")
    need(len(back) == 21440, f"back rect pixel count {len(back)}")
    union = front | back

    sil = passes["silhouette"]
    need(sil["visible_pixels"] == len(union) == 21974, f"silhouette count {sil['visible_pixels']} != {len(union)}")
    need(abs(sil["coverage"] - len(union) / (res * res)) < 1e-12, "silhouette coverage")
    sil_path = sil["path"]
    sil_w, sil_h, sil_raw = png_rgb(sil_path)
    white = 0
    for y in range(res):
        for x in range(res):
            i = (y * res + x) * 3
            is_white = sil_raw[i] == 255 and sil_raw[i + 1] == 255 and sil_raw[i + 2] == 255
            need(is_white == ((x, y) in union), f"silhouette mismatch at {x},{y}")
            if is_white:
                white += 1
    need(white == len(union), "silhouette white count")

    depth = passes["depth"]
    need(depth["depth_range"]["near_m"] is not None and depth["depth_range"]["far_m"] is not None, "depth range")
    need(near(depth["depth_range"]["near_m"], 7.61, 1e-5) and near(depth["depth_range"]["far_m"], 8.11, 1e-5), f"depth range {depth['depth_range']}")
    rgb, alpha = rgb_at(depth["path"], 90, 130)
    need(rgb == [255, 255, 255] and alpha == 255, f"depth near pixel {rgb}")
    rgb, alpha = rgb_at(depth["path"], 170, 130)
    need(rgb == [1, 1, 1] and alpha == 255, f"depth far pixel {rgb}")
    rgb, alpha = rgb_at(depth["path"], 230, 20)
    need(rgb == [0, 0, 0] and alpha == 255, f"depth background {rgb}")

    normal = passes["normal"]
    for x, y in ((90, 130), (170, 130), (48, 130)):
        rgb, alpha = rgb_at(normal["path"], x, y)
        need(rgb == [128, 0, 128] and alpha == 255, f"normal pixel {x},{y}: {rgb}")
    rgb, alpha = rgb_at(normal["path"], 230, 20)
    need(rgb == [0, 0, 0] and alpha == 255, f"normal background {rgb}")

    print("ok preview passes", res)


def occlusion_checks(a):
    out = a[0]
    state_path = a[1]
    res = json.load(open(state_path))
    need(re.fullmatch(r"[0-9a-f]{16}", res["token"]), "state token")

    front = ok_result(out + "/pick_front.out.json", "pick")
    need(front["hit"] is True and front["part"]["id"] == "front-block" and front["part"]["name"] == "FrontBlock", "front pick identity")
    need(vnear(front["point_m"], [-0.0771875, -0.39, 0.2121875], 1e-5), f"front point {front['point_m']}")
    need(vnear(front["normal"], [0, -1, 0], 1e-7), f"front normal {front['normal']}")
    need(near(front["depth_m"], 7.61, 1e-5), f"front depth {front['depth_m']}")
    need(front["face"]["polygon"] == 3, f"front polygon {front['face']}")
    need(front["state_token"] == res["token"], "front state token echo")

    back = ok_result(out + "/pick_back.out.json", "pick")
    need(back["hit"] is True and back["part"]["id"] == "back-panel" and back["part"]["name"] == "BackPanel", "back pick identity")
    need(vnear(back["point_m"], [0.1728125, 0.11, 0.2121875], 1e-5), f"back point {back['point_m']}")
    need(vnear(back["normal"], [0, -1, 0], 1e-7), f"back normal {back['normal']}")
    need(near(back["depth_m"], 8.11, 1e-5), f"back depth {back['depth_m']}")
    need(back["part"]["base_mesh_mappable"] is True and back["part"]["modifiers"] == [], "back base mapping")

    protrusion = ok_result(out + "/pick_front_protrusion.out.json", "pick")
    need(protrusion["hit"] is True and protrusion["part"]["id"] == "front-block", "protrusion pick")
    need(vnear(protrusion["point_m"], [-0.2084375, -0.39, 0.2121875], 1e-5), f"protrusion point {protrusion['point_m']}")

    bg = ok_result(out + "/pick_bg.out.json", "pick")
    need(bg["hit"] is False and bg["part"] is None and bg["point_m"] is None and bg["normal"] is None and bg["depth_m"] is None, "background pick")

    # inspect.js geometry fingerprint / identity convention parity.
    insp = load(out + "/inspect.json")
    by_name = {p["name"]: p for p in insp["parts"]}
    need(front["part"]["geometry"] == by_name["FrontBlock"]["geometry"], "front fingerprint vs inspect")
    need(back["part"]["geometry"] == by_name["BackPanel"]["geometry"], "back fingerprint vs inspect")
    need(front["part"]["id"] == by_name["FrontBlock"]["id"] and front["part"]["label"] == by_name["FrontBlock"]["label"], "front identity vs inspect")
    need(back["part"]["label"] == by_name["BackPanel"]["label"], "back label vs inspect")

    # Box counts and occlusion.
    box_front = ok_result(out + "/box_front.out.json", "box")
    need(box_front["hit"] is True and box_front["pixel_rect"] == [45, 90, 128, 179], f"box front pixel rect {box_front['pixel_rect']}")
    need(box_front["pixels"] == {"width": 83, "height": 89, "count": 7387}, f"box front pixels {box_front['pixels']}")
    need(box_front["visible_pixels"] == 7387 and near(box_front["coverage"], 1.0), "box front coverage")
    need([p["part"]["id"] for p in box_front["parts"]] == ["front-block"], f"box front parts {[p['part']['id'] for p in box_front['parts']]}")
    need(box_front["parts"][0]["faces"] == {"count": 1, "samples": [3]}, "box front faces")

    box_back = ok_result(out + "/box_back.out.json", "box")
    need(box_back["visible_pixels"] == 3000 and near(box_back["coverage"], 1.0), "box back coverage")
    need([p["part"]["id"] for p in box_back["parts"]] == ["back-panel"], "box back parts")

    box_both = ok_result(out + "/box_both.out.json", "box")
    need(box_both["pixels"]["count"] == 6000 and box_both["visible_pixels"] == 6000, "box both counts")
    parts = {p["part"]["id"]: p for p in box_both["parts"]}
    need(set(parts) == {"front-block", "back-panel"}, "box both parts")
    need(parts["front-block"]["visible_pixels"] == 3400 and parts["back-panel"]["visible_pixels"] == 2600, f"box both split {parts['front-block']['visible_pixels']}/{parts['back-panel']['visible_pixels']}")

    # Independent Blender projection/occlusion cross-check.
    cp = load(out + "/camera_project.json")
    rows = {r["name"]: r for r in cp["objects"]}
    need(vnear(rows["FrontBlock"]["pixels"], [44.8, 89.6001, 128, 179.2001], 5e-3), f"camera.project front bounds {rows['FrontBlock']['pixels']}")
    need(vnear(rows["BackPanel"]["pixels"], [51.2, 60.80012, 211.2, 195.20011], 5e-3), f"camera.project back bounds {rows['BackPanel']['pixels']}")
    need(rows["FrontBlock"]["pixels"][2] == 128 and abs(rows["FrontBlock"]["pixels"][3] - 179.2001) < 1e-3, "front bounds")
    need(rows["FrontBlock"]["occlusion"]["pixels"] == 7387 and rows["FrontBlock"]["occlusion"]["occluders"] == [], "camera.project front occlusion")
    back_pixels = rows["BackPanel"]["occlusion"]["pixels"]
    back_visible = rows["BackPanel"]["occlusion"]["unoccluded_fraction"] * back_pixels
    need(back_pixels == 21440 and abs(back_visible - 14587) < 1, f"camera.project back occlusion {back_pixels} {back_visible}")
    need(rows["BackPanel"]["occlusion"]["occluders"] and rows["BackPanel"]["occlusion"]["occluders"][0]["name"] == "FrontBlock", "back occluder")
    silhouette = load(out + "/preview.json")["passes"]["silhouette"]
    need(silhouette["visible_pixels"] == 21974 and abs(silhouette["visible_pixels"] - (7387 + 14587)) == 0, "silhouette vs camera.project")
    print("ok occlusion pick/box")


def stale_checks(a):
    out = a[0]
    base_state = load(out + "/preview.json")["state"]
    changed_camera = ok_result(out + "/camera_changed_preview.json", "preview")["state"]
    need(changed_camera["geometry_token"] == base_state["geometry_token"], "same-sequence camera preview changed geometry token")
    need(changed_camera["projection_token"] != base_state["projection_token"], "same-sequence camera preview kept projection token")
    need(changed_camera["token"] != base_state["token"], "same-sequence camera preview kept state token")
    need(changed_camera["frame"] == base_state["frame"] and changed_camera["resolution"] == base_state["resolution"], "same-sequence camera preview frame/resolution")
    for name, changed in [
        ("stale_camera", ["projection"]),
        ("stale_ortho", ["projection"]),
        ("stale_resolution", ["resolution"]),
        ("stale_frame", ["frame"]),
        ("stale_native_edit", ["geometry"]),
    ]:
        r = error_result(f"{out}/{name}.out.json", "pick", "STALE_PICK", changed)
        details = r["error"]["details"]
        if name in ("stale_camera", "stale_ortho", "stale_resolution"):
            need(details["expected"]["geometry_token"] == details["current"]["geometry_token"], f"{name}: geometry token changed")
        if name in ("stale_frame", "stale_native_edit"):
            need(details["expected"]["projection_token"] == details["current"]["projection_token"], f"{name}: projection token changed")
        if name == "stale_resolution":
            need(details["expected"]["projection_token"] == details["current"]["projection_token"], "resolution changed projection")
            need(details["expected"]["resolution"] == 256 and details["current"]["resolution"] == 512, "resolution values")
        if name == "stale_frame":
            need(details["expected"]["frame"] == 1 and details["current"]["frame"] == 2, "frame values")
        if name == "stale_native_edit":
            need(details["expected"]["geometry_token"] != details["current"]["geometry_token"], "native edit token same")
    print("ok stale rejections")


def selection_checks(a):
    out = a[0]
    sel = ok_result(out + "/sel_front.out.json", "selection")
    need(sel["kind"] == "point" and len(sel["selections"]) == 1, "sel point list")
    s0 = sel["selections"][0]
    need(s0["target"] == "front-block" and s0["selection"]["by"] == "region" and s0["selection"]["space"] == "world", "sel point target")
    need(vnear(s0["selection"]["min"], [-0.22, -0.39, 0.06], 1e-4) and vnear(s0["selection"]["max"], [0.04, -0.39, 0.34], 1e-4), f"sel point bounds {s0['selection']}")

    edit = ok_result(out + "/edit_point.json", "preview")
    need(edit["target"]["id"] == "front-block", "edit target")
    need(edit["summary"]["vertices"]["selected"] == 4 and edit["summary"]["edges"]["selected"] == 4 and edit["summary"]["faces"]["selected"] == 1, f"edit point counts {edit['summary']}")

    sel_box = ok_result(out + "/sel_box_front.out.json", "selection")
    need(sel_box["kind"] == "box" and [s["target"] for s in sel_box["selections"]] == ["front-block"], "sel box front only")
    edit_box = ok_result(out + "/edit_box_front.json", "preview")
    need(edit_box["summary"]["faces"]["selected"] == 1 and edit_box["summary"]["vertices"]["selected"] == 4, "edit box counts")

    sel_both = ok_result(out + "/sel_box_both.out.json", "selection")
    need([s["target"] for s in sel_both["selections"]] == ["back-panel", "front-block"], f"sel box both {[s['target'] for s in sel_both['selections']]}")
    s_back = sel_both["selections"][0]["selection"]
    need(vnear(s_back["min"], [-0.20, 0.11, 0.01], 1e-4) and vnear(s_back["max"], [0.30, 0.11, 0.43], 1e-4), f"back selector bounds {s_back}")

    error_result(out + "/sel_bg.out.json", "selection", "EMPTY_SELECTION")
    print("ok semantic selection integration")


def perspective_checks(a):
    out = a[0]
    prev = ok_result(out + "/persp_preview.json", "preview")
    c = prev["camera"]
    need(c["mode"] == "perspective" and c["camera_type"] == "PERSP" and near(c["lens_mm"], 50), "perspective camera")
    need(near(c["distance"], 2) and near(c["clip_start"], 0.002) and near(c["clip_end"], 1200), f"perspective clipping {c}")
    need(vnear(c["location"], [0.04, -2, 0.22]), "perspective location")
    front = ok_result(out + "/persp_front.out.json", "pick")
    need(front["hit"] and front["part"]["id"] == "front-block", "persp front")
    need(vnear(front["point_m"], [-0.17508594, -0.39, 0.20867969], 1e-5), f"persp front point {front['point_m']}")
    need(near(front["depth_m"], 1.61, 1e-5), f"persp front depth {front['depth_m']}")
    back = ok_result(out + "/persp_back.out.json", "pick")
    need(back["hit"] and back["part"]["id"] == "back-panel", "persp back")
    need(vnear(back["point_m"], [0.17352344, 0.11, 0.20516406], 1e-5), f"persp back point {back['point_m']}")
    need(near(back["depth_m"], 2.11, 1e-5), f"persp back depth {back['depth_m']}")
    print("ok perspective occlusion")


def count_orange(path):
    w, h, raw = png_rgb(path)
    count = 0
    for i in range(0, len(raw), 3):
        if (raw[i], raw[i + 1], raw[i + 2]) == (255, 136, 48):
            count += 1
    return count


def section_checks(a):
    out = a[0]
    neg = ok_result(out + "/section.out.json", "preview")
    s = neg["state"]
    need(s["schema"] == "bk-picking-state/2" and s["preview_kind"] == "section" and s["pickable"] is False, "section state kind")
    need(s["section"]["keep"] == "negative" and vnear(s["section"]["plane"]["origin"], [0, 0, 0.22]) and vnear(s["section"]["plane"]["normal"], [0, 0, 1]), "section state plane/keep")
    need(re.fullmatch(r"[0-9a-f]{16}", s["section_token"]), "section token format")
    need(set(neg["passes"]) == {"section"}, f"section preview passes {sorted(neg['passes'])}")
    sec = neg["passes"]["section"]
    check_meta(sec, out + "/picking-section.png", 256, "section")
    need(sec["keep"] == "negative" and sec["axis"] == "z" and near(sec["value"], 0.22), "section plane metadata")
    need(vnear(sec["plane"]["origin"], [0, 0, 0.22]) and vnear(sec["plane"]["normal"], [0, 0, 1]), "section normalized plane")
    need(sec["contour_segments"] == 16, f"section segments {sec['contour_segments']}")
    need(near(sec["contour_length_m"], 2.16, 1e-4), f"section contour length {sec['contour_length_m']}")
    need(sec["contour_pixels"] > 0 and sec["kept_pixels"] > 0, "section pixels")
    orange = count_orange(sec["path"])
    need(orange > 0 and sec["contour_pixels"] == orange, f"section contour_pixels {sec['contour_pixels']} != PNG unique orange {orange}")
    rgb, alpha = rgb_at(sec["path"], 90, 100)
    need(rgb == [0, 0, 0] and alpha == 255, f"section clipped top pixel {rgb}")
    rgb, alpha = rgb_at(sec["path"], 90, 150)
    need(rgb != [0, 0, 0] and rgb[0] == rgb[1] == rgb[2] and alpha == 255, f"section kept pixel {rgb}")
    rgb, alpha = rgb_at(sec["path"], 128, 127)
    need(rgb == [0, 0, 0] and alpha == 255, f"section far top pixel {rgb}")

    pos = ok_result(out + "/section_positive.out.json", "preview")
    psec = pos["passes"]["section"]
    need(pos["state"]["preview_kind"] == "section" and pos["state"]["pickable"] is False and psec["keep"] == "positive", "section positive keep")
    need(psec["contour_segments"] == 16 and near(psec["contour_length_m"], 2.16, 1e-4), "positive contour")
    need(psec["contour_pixels"] == count_orange(psec["path"]) > 0, "positive contour unique count")
    rgb, alpha = rgb_at(psec["path"], 45, 50)
    need(rgb != [0, 0, 0] and alpha == 255, f"positive kept top {rgb}")
    rgb, alpha = rgb_at(psec["path"], 45, 75)
    need(rgb == [0, 0, 0] and alpha == 255, f"positive clipped bottom {rgb}")

    yneg = ok_result(out + "/section_yneg.out.json", "preview")
    ypos = ok_result(out + "/section_ypos.out.json", "preview")
    yn, yp = yneg["state"], ypos["state"]
    need(yn["preview_kind"] == yp["preview_kind"] == "section" and yn["pickable"] is False and yp["pickable"] is False, "y=0 section kind")
    need(yn["section"]["keep"] == "negative" and yp["section"]["keep"] == "positive", "y=0 keeps")
    need(vnear(yn["section"]["plane"]["origin"], [0, 0, 0]) and vnear(yp["section"]["plane"]["origin"], [0, 0, 0]), "y=0 plane origin")
    need(vnear(yn["section"]["plane"]["normal"], [0, 1, 0]) and vnear(yp["section"]["plane"]["normal"], [0, 1, 0]), "y=0 plane normal")
    need(yn["token"] != yp["token"], "y=0 opposite section keeps shared state token")
    need(yn["section_token"] != yp["section_token"], "y=0 opposite section keeps shared section_token")
    need(yn["projection_token"] == yp["projection_token"] and yn["geometry_token"] == yp["geometry_token"], "y=0 section changed unrelated tokens")

    rejected = [
        ("sec_pick_yneg.out.json", "pick"),
        ("sec_pick_ypos.out.json", "pick"),
        ("sec_box_ypos.out.json", "box"),
        ("sec_sel_ypos.out.json", "selection"),
    ]
    for name, action in rejected:
        r = error_result(out + "/" + name, action, "SECTION_PICK_UNSUPPORTED")
        d = r["error"]["details"]
        need(d.get("preview_kind") == "section" and d.get("pickable") is False, f"{name}: section rejection details")
    print("ok section variants and section pick rejection")



def modifier_checks(a):
    out = a[0]
    prev = ok_result(out + "/mod_preview.json", "preview")
    need(prev["state"]["geometry"]["visible_objects"] == ["ArrayBlock", "Numbered"], "mod visible objects")
    pgen = ok_result(out + "/mod_pick_generated.out.json", "pick")
    need(pgen["hit"] is True and pgen["part"]["id"] == "array-block" and pgen["part"]["modifiers"] == ["ArrayX"], "mod one-shot hit")
    need(pgen["part"]["base_mesh_mappable"] is False, "mod mappable false")
    need(vnear(pgen["point_m"], [0.259375, -0.1, 0.096875], 1e-5), f"mod generated point {pgen['point_m']}")

    for name in ("mod_sel_generated", "mod_sel_box"):
        r = error_result(f"{out}/{name}.out.json", "selection", "UNMAPPABLE_BASE_SELECTION")
        parts = r["error"]["details"]["parts"]
        need(len(parts) == 1 and parts[0]["name"] == "ArrayBlock" and parts[0]["modifiers"] == ["ArrayX"], f"{name} details")

    pnum = ok_result(out + "/mod_pick_number.out.json", "pick")
    need(pnum["hit"] is True and pnum["part"]["id"] == 7 and pnum["part"]["name"] == "Numbered", "numeric id pick")
    error_result(out + "/mod_sel_number.out.json", "selection", "INVALID_TARGET_ID")

    boxes = ok_result(out + "/mod_box.out.json", "box")
    need(boxes["hit"] is True and boxes["visible_pixels"] > 0, "mod one-shot box")
    print("ok modifier one-shot vs semantic rejection")


def plate_checks(a):
    out = a[0]
    prev = ok_result(out + "/plate_preview.json", "preview")
    need(prev["state"]["preview_kind"] == "geometry" and prev["state"]["pickable"] is True, "plate preview state")
    pick = ok_result(out + "/plate_pick.out.json", "pick")
    need(pick["hit"] is True and pick["part"]["id"] == "plate" and pick["face"]["polygon"] == 0, f"plate pick {pick.get('part')} {pick.get('face')}")
    need(vnear(pick["point_m"], [0.17578125, 0, -0.17578125], 1e-6), f"plate point {pick['point_m']}")
    err = error_result(out + "/plate_selection.out.json", "selection", "INEXACT_REGION_SELECTION")
    parts = err["error"]["details"]["parts"]
    need(len(parts) == 1 and parts[0]["target"] == "plate", f"plate selection details {parts}")
    need(parts[0]["expected"] == {"vertices": 3, "edges": 3, "faces": 1}, f"plate expected {parts[0].get('expected')}")
    need(parts[0]["actual"] == {"vertices": 4, "edges": 5, "faces": 2}, f"plate actual {parts[0].get('actual')}")
    need(parts[0]["differences"]["faces"]["extra_samples"] == [1] and parts[0]["differences"]["vertices"]["extra_samples"] == [3], "plate exact differences")
    print("ok exact region rejection on two-triangle plate")


def validation_checks(a):
    out = a[0]
    error_result(out + "/err_unknown_action.out.json", None, "INVALID_PARAMS")
    error_result(out + "/err_unknown_key.out.json", None, "INVALID_PARAMS")
    error_result(out + "/err_bad_view.out.json", "preview", "INVALID_PARAMS")
    error_result(out + "/err_missing_state.out.json", "pick", "INVALID_STATE")
    error_result(out + "/err_bad_state.out.json", "pick", "INVALID_STATE")
    error_result(out + "/err_out_of_frame.out.json", "pick", "INVALID_PARAMS")
    error_result(out + "/err_bad_rect.out.json", "box", "INVALID_PARAMS")
    error_result(out + "/err_section_missing.out.json", "preview", "INVALID_PARAMS")
    error_result(out + "/err_unknown_pass.out.json", "preview", "INVALID_PARAMS")
    error_result(out + "/err_no_outdir.out.json", "preview", "INVALID_PARAMS")
    error_result(out + "/err_section_mixed.out.json", "preview", "INVALID_PARAMS")
    error_result(out + "/err_tampered_clip.out.json", "pick", "INVALID_STATE")
    error_result(out + "/err_tampered_parts.out.json", "pick", "INVALID_STATE")
    print("ok validation errors")


def read_only_checks(a):
    before = a[0]
    r = load(before)
    s = r.get("summary", r)
    need(s.get("added") == 0 and s.get("changed") == 0 and s.get("removed") == 0, f"snapshot diff not empty: {r}")
    for key in ("added", "changed", "removed"):
        if key in r and isinstance(r[key], list):
            need(r[key] == [], f"snapshot diff {key} not empty: {r[key]}")
    datablocks = r.get("datablocks")
    if isinstance(datablocks, dict):
        for name, counts in datablocks.items():
            if isinstance(counts, dict):
                need(counts.get("added", 0) == 0 and counts.get("changed", 0) == 0 and counts.get("removed", 0) == 0, f"datablocks {name}: {counts}")
    print("ok read-only snapshot")


def final_invariants(a):
    out = a[0]
    # Repeated preview of the same scene/camera keeps the same token.
    r1 = load(out + "/preview.json")["state"]["token"]
    r2 = load(out + "/state_repeat.json")["state"]["token"]
    need(r1 == r2, "repeated preview token changed")
    # Extra image datablocks were cleaned up: verify via scene diff and name check.
    names = load(out + "/image_check.json")["result"]
    need(isinstance(names, list) and names == [], f"leftover images {names}")
    print("ok repeat token and cleanup")


COMMANDS = {
    "state": state_from_preview,
    "preview": preview_checks,
    "occlusion": occlusion_checks,
    "stale": stale_checks,
    "selection": selection_checks,
    "perspective": perspective_checks,
    "section": section_checks,
    "plate": plate_checks,
    "modifier": modifier_checks,
    "validation": validation_checks,
    "readonly": read_only_checks,
    "final": final_invariants,
}
if __name__ == "__main__":
    try:
        COMMANDS[sys.argv[1]](sys.argv[2:])
    except AssertionError as exc:
        print("CHECK FAILED: %s" % exc, file=sys.stderr)
        sys.exit(1)
PY

cat > "$WORK/helpers/setup_occlusion.js" <<'JS'
const scene = C.scene;
for (const ob of [...D.objects]) D.objects.remove(ob, { do_unlink: true });
function makeBox(name, id, label, size, location) {
  bpy.ops.mesh.primitive_cube_add({ size: 1 });
  const ob = C.active_object;
  ob.name = name;
  ob.scale = [size[0], size[1], size[2]];
  ob.location = location;
  ob["bk_id"] = id;
  ob["bk_label"] = label;
  return ob;
}
makeBox("FrontBlock", "front-block", "Front Block", [0.26, 0.18, 0.28], [-0.09, -0.30, 0.20]);
makeBox("BackPanel", "back-panel", "Back Panel", [0.50, 0.14, 0.42], [0.05, 0.18, 0.22]);
C.view_layer.update();
return { objects: scene.objects.map((o) => o.name).sort() };
JS

cat > "$WORK/helpers/setup_modifier.js" <<'JS'
const scene = C.scene;
for (const ob of [...D.objects]) D.objects.remove(ob, { do_unlink: true });
bpy.ops.mesh.primitive_cube_add({ size: 0.2, location: [0, 0, 0.1] });
const a = C.active_object;
a.name = "ArrayBlock";
a["bk_id"] = "array-block";
a["bk_label"] = "Array Block";
const mod = a.modifiers.new("ArrayX", "ARRAY");
mod.count = 2;
mod.use_relative_offset = false;
mod.use_constant_offset = true;
mod.constant_offset_displace = [0.25, 0, 0];
bpy.ops.mesh.primitive_cube_add({ size: 0.1, location: [0.47, 0.3, 0.1] });
const n = C.active_object;
n.name = "Numbered";
n["bk_id"] = 7;
n["bk_label"] = "Numbered";
C.view_layer.update();
return { objects: scene.objects.map((o) => [o.name, o.modifiers.length]) };
JS

cat > "$WORK/helpers/setup_plate.js" <<'JS'
const scene = C.scene;
for (const ob of [...D.objects]) D.objects.remove(ob, { do_unlink: true });
const verts = [[-0.5, 0, -0.5], [0.5, 0, -0.5], [0.5, 0, 0.5], [-0.5, 0, 0.5]];
const edges = [[0, 1], [1, 2], [0, 2], [2, 3], [0, 3]];
const faces = [[0, 1, 2], [0, 2, 3]];
const me = D.meshes.new("PlateMesh");
me.from_pydata(verts, edges, faces);
me.update();
const ob = D.objects.new("Plate", me);
scene.collection.objects.link(ob);
ob["bk_id"] = "plate";
ob["bk_label"] = "Plate";
C.view_layer.update();
return { verts: me.vertices.length, edges: me.edges.length, faces: me.polygons.length };
JS

# ---- Occlusion fixture: preview passes, picks, boxes, selection, stale checks ----
ba session.reset --width 64 --height 64 >/dev/null
ba script "$WORK/helpers/setup_occlusion.js" --root "$WORK" > "$WORK/out/setup_occlusion.json"
ba session.save --path "$WORK/fixtures/occlusion.blend" >/dev/null
FIXTURE_SHA="$(sha256sum "$WORK/fixtures/occlusion.blend" | awk '{print $1}')"
ba snapshot.save --name before-round >/dev/null

PREVIEW_PARAMS='{"action":"preview","view":"front","target":[0.04,0,0.22],"ortho_scale":0.8,"resolution":256,"out_dir":"'"$WORK"'/out","passes":["id","depth","normal","silhouette"]}'
pick "$PREVIEW_PARAMS" "$WORK/out/preview.json"
check state "$WORK/out/preview.json" "$WORK/out/state.json"
check preview "$WORK/out/preview.json" "$WORK/out" 256
ba snapshot.diff --name before-round > "$WORK/out/diff_preview.json"
ba script "$INSPECT" --root "$WORK" > "$WORK/out/inspect.json"
sha256sum "$WORK/fixtures/occlusion.blend" | awk '{print $1}' > "$WORK/out/sha_after_preview.txt"
test "$(cat "$WORK/out/sha_after_preview.txt")" = "$FIXTURE_SHA"

# Section previews are separate non-pickable states bound to plane and keep.
pick '{"action":"preview","view":"front","target":[0.04,0,0.22],"ortho_scale":0.8,"resolution":256,"out_dir":"'"$WORK"'/out","passes":["section"],"section":{"axis":"z","value":0.22}}' "$WORK/out/section.out.json"
check state "$WORK/out/section.out.json" "$WORK/out/section_state.json"
pick '{"action":"preview","view":"front","target":[0.04,0,0.22],"ortho_scale":0.8,"resolution":128,"out_dir":"'"$WORK"'/out","prefix":"secyneg","passes":["section"],"section":{"axis":"y","value":0,"keep":"negative"}}' "$WORK/out/section_yneg.out.json"
check state "$WORK/out/section_yneg.out.json" "$WORK/out/section_yneg_state.json"
pick '{"action":"preview","view":"front","target":[0.04,0,0.22],"ortho_scale":0.8,"resolution":128,"out_dir":"'"$WORK"'/out","prefix":"secypos","passes":["section"],"section":{"axis":"y","value":0,"keep":"positive"}}' "$WORK/out/section_ypos.out.json"
check state "$WORK/out/section_ypos.out.json" "$WORK/out/section_ypos_state.json"
python3 - "$WORK/out" <<'PY'
import json, sys
out = sys.argv[1]
yn = json.load(open(out + "/section_yneg_state.json"))
yp = json.load(open(out + "/section_ypos_state.json"))
for name, obj in {
    "sec_pick_yneg": {"action": "pick", "state": yn, "point": [45.5, 65.5]},
    "sec_pick_ypos": {"action": "pick", "state": yp, "point": [45.5, 65.5]},
    "sec_box_ypos": {"action": "box", "state": yp, "rect": [30, 50, 60, 80]},
    "sec_sel_ypos": {"action": "selection", "state": yp, "point": [85.5, 65.5]},
}.items():
    open(f"{out}/{name}.params.json", "w").write(json.dumps(obj))
PY
for name in sec_pick_yneg sec_pick_ypos sec_box_ypos sec_sel_ypos; do
  pick "$(cat "$WORK/out/$name.params.json")" "$WORK/out/$name.out.json"
done

# Same fixture repeated preview must produce the same token.
ST_STATE="$(cat "$WORK/out/state.json")"
pick '{"action":"preview","view":"front","target":[0.04,0,0.22],"ortho_scale":0.8,"resolution":256,"passes":[]}' "$WORK/out/state_repeat.json"
pick '{"action":"preview","view":"right","target":[0.04,0,0.22],"ortho_scale":0.8,"resolution":256,"passes":[]}' "$WORK/out/camera_changed_preview.json"

python3 - "$WORK/out" <<'PY'
import json, sys
out = sys.argv[1]
state = json.load(open(out + "/state.json"))
cases = {
    "pick_front": {"action": "pick", "state": state, "point": [90.5, 130.5]},
    "pick_back": {"action": "pick", "state": state, "point": [170.5, 130.5]},
    "pick_front_protrusion": {"action": "pick", "state": state, "point": [48.5, 130.5]},
    "pick_bg": {"action": "pick", "state": state, "point": [230.5, 20.5]},
    "box_front": {"action": "box", "state": state, "rect": [45, 90, 128, 179]},
    "box_back": {"action": "box", "state": state, "rect": [150, 100, 200, 160]},
    "box_both": {"action": "box", "state": state, "rect": [60, 100, 180, 150]},
    "sel_front": {"action": "selection", "state": state, "point": [90.5, 130.5]},
    "sel_box_front": {"action": "selection", "state": state, "rect": [45, 90, 128, 179]},
    "sel_box_both": {"action": "selection", "state": state, "rect": [60, 100, 180, 150]},
    "sel_bg": {"action": "selection", "state": state, "point": [230.5, 20.5]},
    "stale_camera": {"action": "pick", "state": state, "view": "right", "target": [0.04, 0, 0.22], "ortho_scale": 0.8, "resolution": 256, "point": [90.5, 130.5]},
    "stale_ortho": {"action": "pick", "state": state, "view": "front", "target": [0.04, 0, 0.22], "ortho_scale": 1.0, "resolution": 256, "point": [90.5, 130.5]},
    "stale_resolution": {"action": "pick", "state": state, "view": "front", "target": [0.04, 0, 0.22], "ortho_scale": 0.8, "resolution": 512, "point": [90.5, 130.5]},
}
for name, obj in cases.items():
    open(f"{out}/{name}.params.json", "w").write(json.dumps(obj))
PY
for name in pick_front pick_back pick_front_protrusion pick_bg box_front box_back box_both sel_front sel_box_front sel_box_both sel_bg stale_camera stale_ortho stale_resolution; do
  pick "$(cat "$WORK/out/$name.params.json")" "$WORK/out/$name.out.json"
done

# edit.js must accept the semantic selectors produced by action selection.
python3 - "$WORK/out" <<'PY'
import json, sys
out = sys.argv[1]
sel = json.load(open(out + "/sel_front.out.json"))["result"]["selections"][0]
open(out + "/edit_point.params.json", "w").write(json.dumps({"action": "preview", "target": sel["target"], "selection": sel["selection"]}))
sel = json.load(open(out + "/sel_box_front.out.json"))["result"]["selections"][0]
open(out + "/edit_box_front.params.json", "w").write(json.dumps({"action": "preview", "target": sel["target"], "selection": sel["selection"]}))
PY
ba script "$EDIT" --root "$WORK" --params "$(cat "$WORK/out/edit_point.params.json")" > "$WORK/out/edit_point.json"
ba script "$EDIT" --root "$WORK" --params "$(cat "$WORK/out/edit_box_front.params.json")" > "$WORK/out/edit_box_front.json"

ba snapshot.diff --name before-round > "$WORK/out/diff_after_readonly.json"

# Independent Blender projection/occlusion and a real Cycles CPU reference render.
cp "$WORK/fixtures/occlusion.blend" "$WORK/out/reference.blend"
bap session.open --path "$WORK/out/reference.blend" >/dev/null
bap script "$PREVIEW" --root "$WORK" --params '{"view":"front","target":[0.04,0,0.22],"ortho_scale":0.8,"resolution":256}' > "$WORK/out/ref_prep.json"
bap script.run --json '{"code":"const r=await ba.camera.project({objects:[\"BackPanel\",\"FrontBlock\"],exact:true,occlusion:true,occlusion_resolution:256}); return r;"}' > "$WORK/out/camera_project.json"
bap render.frame --path "$WORK/out/cycles-reference.png" --camera BK_Preview_Camera --preset scene --engine CYCLES --device CPU --samples 4 --width 256 --height 256 --attach none > "$WORK/out/ref_render.json"
test -s "$WORK/out/cycles-reference.png"
magick "$WORK/out/cycles-reference.png" -format '%w %h %[fx:mean]\n' info: > "$WORK/out/ref_render_dimensions.txt"
python3 - "$WORK/out" <<'PY'
import sys
out = sys.argv[1]
r = open(out + "/ref_render_dimensions.txt").read().split()
assert r[0] == "256" and r[1] == "256", r
assert float(r[2]) > 0.1, r
r = __import__("json").load(open(out + "/ref_render.json"))
assert r.get("width") == 256 and r.get("height") == 256 and r.get("engine") == "CYCLES" and r.get("device") == "CPU", r
PY

# Perspective framing with the same occlusion pair.
pick '{"action":"preview","view":"front","target":[0.04,0,0.22],"lens":50,"distance":2,"resolution":256,"out_dir":"'"$WORK"'/out","prefix":"persp","passes":["id","silhouette"]}' "$WORK/out/persp_preview.json"
check state "$WORK/out/persp_preview.json" "$WORK/out/persp_state.json"
python3 - "$WORK/out" <<'PY'
import json, sys
out = sys.argv[1]
st = json.load(open(out + "/persp_state.json"))
for name, point in {"persp_front": [80.5, 130.5], "persp_back": [150.5, 130.5]}.items():
    open(f"{out}/{name}.params.json", "w").write(json.dumps({"action": "pick", "state": st, "point": point}))
PY
pick "$(cat "$WORK/out/persp_front.params.json")" "$WORK/out/persp_front.out.json"
pick "$(cat "$WORK/out/persp_back.params.json")" "$WORK/out/persp_back.out.json"

# Section keep=positive variant.
pick '{"action":"preview","view":"front","target":[0.04,0,0.22],"ortho_scale":0.8,"resolution":128,"out_dir":"'"$WORK"'/out","prefix":"secpos","passes":["section"],"section":{"plane":{"origin":[0,0,0.22],"normal":[0,0,1]},"keep":"positive"}}' "$WORK/out/section_positive.out.json"

# Validation and corruption cases.
pick '{"action":"nope"}' "$WORK/out/err_unknown_action.out.json"
pick '{"action":"preview","view":"front","target":[0,0,0],"ortho_scale":1,"bogus":1}' "$WORK/out/err_unknown_key.out.json"
pick '{"action":"preview","view":"side","target":[0,0,0],"ortho_scale":1}' "$WORK/out/err_bad_view.out.json"
pick '{"action":"pick","point":[90.5,130.5]}' "$WORK/out/err_missing_state.out.json"
python3 - "$WORK/out" <<'PY'
import json, sys
out = sys.argv[1]
st = json.load(open(out + "/state.json"))
bad = dict(st)
bad["token"] = "0" * 16
open(out + "/err_bad_state.params.json", "w").write(json.dumps({"action": "pick", "state": bad, "point": [90.5, 130.5]}))
open(out + "/err_out_of_frame.params.json", "w").write(json.dumps({"action": "pick", "state": st, "point": [256.5, 10]}))
open(out + "/err_bad_rect.params.json", "w").write(json.dumps({"action": "box", "state": st, "rect": [300, 10, 320, 20]}))
open(out + "/err_section_missing.params.json", "w").write(json.dumps({"action": "preview", "view": "front", "target": [0,0,0], "ortho_scale": 1, "resolution": 64, "out_dir": out, "passes": ["section"]}))
open(out + "/err_unknown_pass.params.json", "w").write(json.dumps({"action": "preview", "view": "front", "target": [0,0,0], "ortho_scale": 1, "resolution": 64, "out_dir": out, "passes": ["beauty"]}))
open(out + "/err_no_outdir.params.json", "w").write(json.dumps({"action": "preview", "view": "front", "target": [0,0,0], "ortho_scale": 1, "resolution": 64, "passes": ["id"]}))
open(out + "/err_section_mixed.params.json", "w").write(json.dumps({"action": "preview", "view": "front", "target": [0,0,0], "ortho_scale": 1, "resolution": 64, "out_dir": out, "passes": ["id", "section"], "section": {"axis": "z", "value": 0}}))
tamper_clip = json.loads(json.dumps(st))
tamper_clip["camera"]["clip_start"] = tamper_clip["camera"]["clip_start"] + 0.5
open(out + "/err_tampered_clip.params.json", "w").write(json.dumps({"action": "pick", "state": tamper_clip, "point": [90.5, 130.5]}))
tamper_parts = json.loads(json.dumps(st))
tamper_parts["geometry"]["parts"] = tamper_parts["geometry"]["parts"] + 1
open(out + "/err_tampered_parts.params.json", "w").write(json.dumps({"action": "pick", "state": tamper_parts, "point": [90.5, 130.5]}))
PY
for name in err_bad_state err_out_of_frame err_bad_rect err_section_missing err_unknown_pass err_no_outdir err_section_mixed err_tampered_clip err_tampered_parts; do
  pick "$(cat "$WORK/out/$name.params.json")" "$WORK/out/$name.out.json"
done

# Native, unsynced frame and mesh edits must invalidate the captured state.
ba script.run --json '{"code":"C.scene.frame_set(2); return C.scene.frame_current;"}' > "$WORK/out/frame2.json"
python3 - "$WORK/out" <<'PY'
import json, sys
out = sys.argv[1]
state = json.load(open(out + "/state.json"))
open(out + "/stale_frame.params.json", "w").write(json.dumps({"action": "pick", "state": state, "point": [90.5, 130.5]}))
PY
pick "$(cat "$WORK/out/stale_frame.params.json")" "$WORK/out/stale_frame.out.json"
ba script.run --json '{"code":"C.scene.frame_set(1); return C.scene.frame_current;"}' >/dev/null
ba script.run --json '{"code":"const me=D.objects.get(\"FrontBlock\").data; me.vertices[0].co.x += 0.01; me.update(); C.view_layer.update(); return [me.vertices[0].co.x, me.vertices[0].co.y, me.vertices[0].co.z];"}' > "$WORK/out/native_edit.json"
pick "$(cat "$WORK/out/pick_front.params.json")" "$WORK/out/stale_native_edit.out.json"
sha256sum "$WORK/fixtures/occlusion.blend" | awk '{print $1}' > "$WORK/out/sha_after_edit.txt"
test "$(cat "$WORK/out/sha_after_edit.txt")" = "$FIXTURE_SHA"

ba script.run --json '{"code":"return D.images.filter(n => n.startsWith(\"BK_Picking_\")).map(n => n.name);"}' > "$WORK/out/image_check.json"
check occlusion "$WORK/out" "$WORK/out/state.json"
check stale "$WORK/out"
check selection "$WORK/out"
check perspective "$WORK/out"
check section "$WORK/out"
check validation "$WORK/out"
check readonly "$WORK/out/diff_preview.json"
check readonly "$WORK/out/diff_after_readonly.json"
check final "$WORK/out"

# ---- Modifier fixture: one-shot succeeds, semantic selection refuses ----
ba session.reset --width 64 --height 64 >/dev/null
ba script "$WORK/helpers/setup_modifier.js" --root "$WORK" > "$WORK/out/setup_modifier.json"
pick '{"action":"preview","view":"front","target":[0.125,0,0.1],"ortho_scale":0.8,"resolution":128,"out_dir":"'"$WORK"'/out","prefix":"mod","passes":["id","silhouette"]}' "$WORK/out/mod_preview.json"
check state "$WORK/out/mod_preview.json" "$WORK/out/mod_state.json"
python3 - "$WORK/out" <<'PY'
import json, sys
out = sys.argv[1]
st = json.load(open(out + "/mod_state.json"))
cases = {
    "mod_pick_generated": {"action": "pick", "state": st, "point": [85.5, 64.5]},
    "mod_sel_generated": {"action": "selection", "state": st, "point": [85.5, 64.5]},
    "mod_sel_box": {"action": "selection", "state": st, "rect": [35, 50, 95, 78]},
    "mod_pick_number": {"action": "pick", "state": st, "point": [118.5, 64.5]},
    "mod_sel_number": {"action": "selection", "state": st, "point": [118.5, 64.5]},
    "mod_box": {"action": "box", "state": st, "rect": [35, 50, 95, 78]},
}
for name, obj in cases.items():
    open(f"{out}/{name}.params.json", "w").write(json.dumps(obj))
PY
for name in mod_pick_generated mod_sel_generated mod_sel_box mod_pick_number mod_sel_number mod_box; do
  pick "$(cat "$WORK/out/$name.params.json")" "$WORK/out/$name.out.json"
done
check modifier "$WORK/out"

# ---- Two-triangle plate: semantic region must be exact or reject ----
ba session.reset --width 64 --height 64 >/dev/null
ba script "$WORK/helpers/setup_plate.js" --root "$WORK" > "$WORK/out/setup_plate.json"
pick '{"action":"preview","view":"front","target":[0,0,0],"ortho_scale":2,"resolution":256,"passes":[]}' "$WORK/out/plate_preview.json"
check state "$WORK/out/plate_preview.json" "$WORK/out/plate_state.json"
python3 - "$WORK/out" <<'PY'
import json, sys
out = sys.argv[1]
st = json.load(open(out + "/plate_state.json"))
for name, obj in {
    "plate_pick": {"action": "pick", "state": st, "point": [150.5, 150.5]},
    "plate_selection": {"action": "selection", "state": st, "point": [150.5, 150.5]},
}.items():
    open(f"{out}/{name}.params.json", "w").write(json.dumps(obj))
PY
for name in plate_pick plate_selection; do
  pick "$(cat "$WORK/out/$name.params.json")" "$WORK/out/$name.out.json"
done
check plate "$WORK/out"

printf 'picking.sh: all checks passed\n'
