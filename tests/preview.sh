#!/usr/bin/env bash
# Tests scripts/preview.js against a real baku CLI on CPU (no GPU/Workbench).
# Needs ba (set BA=/path/to/ba or add to PATH) and python3. Creates disposable
# .blend copies under a temporary directory; source fixtures are never edited.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PREVIEW="$REPO_ROOT/scripts/preview.js"
BA="${BA:-${BAKU_BIN:-ba}}"
if [ ! -x "$BA" ] && ! command -v "$BA" >/dev/null 2>&1; then
  printf 'BA must name a baku 0.7.5 ba binary (set BA=/path/to/ba): %s\n' "$BA" >&2
  exit 2
fi
command -v python3 >/dev/null 2>&1 || { echo "python3 is required" >&2; exit 2; }
[ -f "$PREVIEW" ] || { echo "missing $PREVIEW" >&2; exit 2; }

WORK="$(mktemp -d "${TMPDIR:-/tmp}/bk-preview.XXXXXX")"
export BAKU_RUNTIME_DIR="$WORK/runtime"
export BAKU_GPU=0
mkdir -p "$BAKU_RUNTIME_DIR" "$WORK/fixtures" "$WORK/out" "$WORK/helpers"
KEEP="${KEEP:-0}"

SESSION_NAMES=(gen view rot focus persp wire w40 w50 shift src)
cleanup() {
  for s in "${SESSION_NAMES[@]}"; do
    "$BA" --session "$s" session.shutdown >/dev/null 2>&1 || true
  done
  if [ "$KEEP" = "1" ]; then
    printf 'kept work directory: %s\n' "$WORK"
  else
    rm -rf "$WORK"
  fi
}
trap cleanup EXIT

cat > "$WORK/checks.py" <<'PY'
import json
import math
import os
import struct
import sys
import zlib

DIRS = {
    "front": (0.0, -1.0, 0.0),
    "back": (0.0, 1.0, 0.0),
    "left": (-1.0, 0.0, 0.0),
    "right": (1.0, 0.0, 0.0),
    "top": (0.0, 0.0, 1.0),
    "bottom": (0.0, 0.0, -1.0),
    "isometric": (1.0 / math.sqrt(3.0), -1.0 / math.sqrt(3.0), 1.0 / math.sqrt(3.0)),
}


def fail(message):
    raise AssertionError(message)


def load_result(path):
    with open(path, "r", encoding="utf-8") as f:
        data = json.load(f)
    if isinstance(data, dict) and isinstance(data.get("result"), dict):
        return data["result"]
    return data


def read_png(path):
    data = open(path, "rb").read()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        fail("not a PNG: " + path)
    pos = 8
    idat = bytearray()
    w = h = bd = ct = inter = None
    while pos < len(data):
        ln = struct.unpack(">I", data[pos:pos + 4])[0]
        typ = data[pos + 4:pos + 8]
        chunk = data[pos + 8:pos + 8 + ln]
        pos += 12 + ln
        if typ == b"IHDR":
            w, h, bd, ct, _comp, _filt, inter = struct.unpack(">IIBBBBB", chunk)
        elif typ == b"IDAT":
            idat.extend(chunk)
        elif typ == b"IEND":
            break
    if bd != 8 or inter != 0 or ct not in (2, 6):
        fail("unsupported PNG format: %r" % ((bd, ct, inter),))
    bpp = 3 if ct == 2 else 4
    raw = zlib.decompress(bytes(idat))
    stride = w * bpp
    prev = bytearray(stride)
    out = bytearray()
    p = 0
    for _y in range(h):
        f = raw[p]
        p += 1
        line = bytearray(raw[p:p + stride])
        p += stride
        if f == 1:
            for i in range(bpp, stride):
                line[i] = (line[i] + line[i - bpp]) & 255
        elif f == 2:
            for i in range(stride):
                line[i] = (line[i] + prev[i]) & 255
        elif f == 3:
            for i in range(stride):
                a = line[i - bpp] if i >= bpp else 0
                line[i] = (line[i] + ((a + prev[i]) >> 1)) & 255
        elif f == 4:
            for i in range(stride):
                a = line[i - bpp] if i >= bpp else 0
                b = prev[i]
                c = prev[i - bpp] if i >= bpp else 0
                q = a + b - c
                pa = abs(q - a)
                pb = abs(q - b)
                pc = abs(q - c)
                pr = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
                line[i] = (line[i] + pr) & 255
        elif f != 0:
            fail("unsupported PNG filter %d" % f)
        prev = line
        if bpp == 3:
            out.extend(line)
        else:
            for i in range(0, stride, 4):
                out.extend(line[i:i + 3])
    return w, h, bytes(out)


def pixel(rgb, w, x, y):
    i = (y * w + x) * 3
    return rgb[i], rgb[i + 1], rgb[i + 2]


def image(path):
    w, h, rgb = read_png(path)
    if w != h:
        fail("%s is not square: %dx%d" % (path, w, h))
    return w, rgb


def background(rgb):
    return rgb[0], rgb[1], rgb[2]


def neutral_bg(bg):
    if max(bg) - min(bg) > 30:
        fail("background is not neutral: %r" % (bg,))


def mask_bbox(path, expected_res):
    w, rgb = image(path)
    if w != expected_res:
        fail("%s resolution %d != %d" % (path, w, expected_res))
    bg = background(rgb)
    neutral_bg(bg)
    xs = []
    ys = []
    for y in range(w):
        row = y * w * 3
        for x in range(w):
            i = row + x * 3
            if max(abs(rgb[i] - bg[0]), abs(rgb[i + 1] - bg[1]), abs(rgb[i + 2] - bg[2])) > 20:
                xs.append(x)
                ys.append(y)
    if not xs:
        fail("%s has no foreground pixels" % path)
    x0, x1, y0, y1 = min(xs), max(xs), min(ys), max(ys)
    return w, (x0, y0, x1, y1), (x1 - x0 + 1, y1 - y0 + 1)


def dup_bbox(path, expected_res, expected_w):
    w, bbox, wh = mask_bbox(path, expected_res)
    cw, ch = wh
    cx = (bbox[0] + bbox[2]) / 2.0
    cy = (bbox[1] + bbox[3]) / 2.0
    if abs(cw - expected_w) > 2 or abs(ch - expected_w) > 2:
        fail("%s width/height %dx%d != %dx%d" % (path, cw, ch, expected_w, expected_w))
    if abs(cx - (expected_res - 1) / 2.0) > 2 or abs(cy - (expected_res - 1) / 2.0) > 2:
        fail("%s center %.1f,%.1f not centered" % (path, cx, cy))
    return cw, cx, cy


def cmd_prep(args):
    path, view, res_s, mode, target_s, scale_s = args[:6]
    res = int(res_s)
    target = [float(x) for x in target_s.split(",")]
    r = load_result(path)
    s = r["settings"]
    if r.get("camera") != "BK_Preview_Camera":
        fail("unexpected camera: %r" % (r.get("camera"),))
    if s["view"] != view:
        fail("view %r != %r" % (s["view"], view))
    if (s["resolution"], s["resolution_x"], s["resolution_y"]) != (res, res, res):
        fail("resolution mismatch: %r" % ((s["resolution"], s["resolution_x"], s["resolution_y"]),))
    if s["mode"] != mode or s["camera_type"] != ("PERSP" if mode == "perspective" else "ORTHO"):
        fail("mode mismatch: %r %r" % (s["mode"], s["camera_type"]))
    if s["engine"] != "CYCLES" or s["cycles_device"] != "CPU":
        fail("engine/device mismatch: %r %r" % (s["engine"], s["cycles_device"]))
    if s["samples"] != 16 or s["film_transparent"] is not False:
        fail("samples/film mismatch: %r %r" % (s["samples"], s["film_transparent"]))
    if len(s["target"]) != 3 or any(abs(s["target"][i] - target[i]) > 1e-5 for i in range(3)):
        fail("target mismatch: %r vs %r" % (s["target"], target))
    if len(s["location"]) != 3 or len(s["rotation_euler"]) != 3:
        fail("bad location/rotation shapes")
    if not (s["clip_start"] > 0 and s["clip_end"] > s["clip_start"]):
        fail("bad clip range")
    if s["wireframe"] is not False or s["focus"] is not None:
        fail("unexpected wireframe/focus")
    if not s["visible_objects"]:
        fail("no visible objects")
    if len(s["studio_lights"]) != 3:
        fail("expected 3 studio lights: %r" % (s["studio_lights"],))
    loc = s["location"]
    dv = [loc[i] - target[i] for i in range(3)]
    dist = math.sqrt(sum(x * x for x in dv))
    if not dist > 0:
        fail("zero camera distance")
    exp = DIRS[view]
    for i in range(3):
        if abs(dv[i] / dist - exp[i]) > 1e-4:
            fail("camera direction %r != %r for %s" % ([dv[i] / dist for i in range(3)], exp, view))
    if mode == "orthographic":
        if abs(s["ortho_scale"] - float(scale_s)) > 1e-5:
            fail("ortho_scale %r != %r" % (s["ortho_scale"], scale_s))
        if s["lens"] is not None:
            fail("lens should be null in orthographic mode")
    else:
        if len(args) < 7:
            fail("perspective check needs distance")
        lens = float(scale_s)
        distance = float(args[6])
        if abs(s["lens"] - lens) > 1e-5:
            fail("lens %r != %r" % (s["lens"], lens))
        if abs(s["distance"] - distance) > 1e-5 or abs(dist - distance) > 1e-4:
            fail("distance %r/%r != %r" % (s["distance"], dist, distance))
        if s["ortho_scale"] is not None:
            fail("ortho_scale should be null in perspective mode")
    print("prep ok: %s %s %dpx" % (view, mode, res))


def cmd_muted(args):
    s = load_result(args[0])["settings"]
    if args[1] not in s["muted_lights"]:
        fail("muted_lights %r missing %r" % (s["muted_lights"], args[1]))
    print("muted ok: %s (%s)" % (args[1], ",".join(s["muted_lights"])))


def cmd_prep_focus(args):
    path, focus, visible_s, hidden_s = args[:4]
    s = load_result(path)["settings"]
    if s["focus"] != focus:
        fail("focus %r != %r" % (s["focus"], focus))
    want_visible = [x for x in visible_s.split(",") if x]
    want_hidden = [x for x in hidden_s.split(",") if x]
    if s["visible_objects"] != want_visible:
        fail("visible %r != %r" % (s["visible_objects"], want_visible))
    if s["hidden_objects"] != want_hidden:
        fail("hidden %r != %r" % (s["hidden_objects"], want_hidden))
    if not s["focused_objects"] or not set(want_visible).issubset(set(s["focused_objects"])):
        fail("focused_objects %r does not cover %r" % (s["focused_objects"], want_visible))
    if len(s["studio_lights"]) != 3:
        fail("focus preview missing studio lights")
    print("focus ok: %s visible=%s hidden=%s" % (focus, visible_s, hidden_s))


def cmd_visible(args):
    path, visible_s, hidden_s = args[:3]
    s = load_result(path)["settings"]
    want_visible = [x for x in visible_s.split(",") if x]
    want_hidden = [x for x in hidden_s.split(",") if x]
    if s["visible_objects"] != want_visible or s["hidden_objects"] != want_hidden:
        fail("visibility reset failed: %r %r" % (s["visible_objects"], s["hidden_objects"]))
    print("visibility ok: visible=%s hidden=%s" % (visible_s, hidden_s))


def cmd_prep_wire(args):
    path, res_s, scale_s = args[:3]
    res = int(res_s)
    scale = float(scale_s)
    r = load_result(path)
    s = r["settings"]
    if r.get("camera") != "BK_Preview_Camera":
        fail("unexpected camera")
    if s["camera_type"] != "ORTHO" or s["wireframe"] is not True or s["focus"] is not None:
        fail("wireframe camera settings mismatch")
    if s["resolution"] != res or s["engine"] != "CYCLES" or s["cycles_device"] != "CPU":
        fail("wireframe resolution/engine mismatch")
    if s["wireframe_thickness_px"] != 3.0:
        fail("wireframe_thickness_px %r" % (s["wireframe_thickness_px"],))
    want_thickness = 3.0 * scale / res
    if abs(s["wireframe_thickness_m"] - want_thickness) > 1e-9:
        fail("wireframe_thickness_m %r != %r" % (s["wireframe_thickness_m"], want_thickness))
    if s["world"]["color"] != [1.0, 1.0, 1.0] or abs(s["world"]["strength"] - 1.0) > 1e-9:
        fail("wireframe world is not white: %r" % (s["world"],))
    if s["studio_lights"]:
        fail("wireframe should not create studio lights")
    if not s["visible_objects"]:
        fail("wireframe has no visible objects")
    print("wireframe prep ok: %dpx thickness=%.4fm" % (res, s["wireframe_thickness_m"]))


def cmd_render(args):
    path, res_s = args[:2]
    mode = args[2] if len(args) > 2 else "normal"
    res = int(res_s)
    r = load_result(path)
    if r.get("engine") != "CYCLES" or r.get("device") != "CPU":
        fail("render engine/device mismatch: %r %r" % (r.get("engine"), r.get("device")))
    if r.get("width") != res or r.get("height") != res:
        fail("render size mismatch: %r x %r" % (r.get("width"), r.get("height")))
    stats = r.get("stats") or {}
    if stats.get("is_blank") is not False:
        fail("blank render")
    mean = stats.get("mean_luma", 0.0)
    if mode == "wire":
        if stats.get("max_luma", 0.0) < 0.99 or stats.get("min_luma", 1.0) > 0.01:
            fail("wireframe render does not span white background and black edges")
    else:
        if stats.get("clipped_pct", 100.0) >= 5.0:
            fail("clipped render: %r" % (stats.get("clipped_pct"),))
        if not (0.05 < mean < 0.95):
            fail("unreadable mean luma: %r" % (mean,))
    print("render ok: %s %dx%d mean_luma=%.3f" % (os.path.basename(path), res, res, mean))


def cmd_view(args):
    path, res_s = args[:2]
    res = int(res_s)
    w, rgb = image(path)
    if w != res:
        fail("%s resolution %d != %d" % (path, w, res))
    bg = background(rgb)
    neutral_bg(bg)
    fg = 0
    total_luma = 0
    for i in range(0, len(rgb), 3):
        r, g, b = rgb[i], rgb[i + 1], rgb[i + 2]
        if max(abs(r - bg[0]), abs(g - bg[1]), abs(b - bg[2])) > 20:
            fg += 1
        total_luma += 0.2126 * r + 0.7152 * g + 0.0722 * b
    mean = total_luma / (w * w * 255.0)
    if fg < 100:
        fail("%s foreground too small: %d" % (path, fg))
    if not (0.15 < mean < 0.85):
        fail("%s mean luma %.3f out of range" % (path, mean))
    print("view ok: %s fg=%d mean=%.3f" % (os.path.basename(path), fg, mean))


def count_colors(path):
    w, rgb = image(path)
    bg = background(rgb)
    neutral_bg(bg)
    red = blue = nonbg = 0
    for i in range(0, len(rgb), 3):
        r, g, b = rgb[i], rgb[i + 1], rgb[i + 2]
        if max(abs(r - bg[0]), abs(g - bg[1]), abs(b - bg[2])) > 20:
            nonbg += 1
        if r > g + 20 and r > b + 20 and r > 50:
            red += 1
        if b > r + 15 and b > g + 5 and b > 50:
            blue += 1
    return w, bg, red, blue, nonbg


def cmd_rotated(args):
    path, res_s, min_red_s, min_blue_s = args[:4]
    max_red_s = args[4] if len(args) > 4 else None
    res = int(res_s)
    w, bg, red, blue, nonbg = count_colors(path)
    if w != res:
        fail("%s resolution %d != %d" % (path, w, res))
    if red < int(min_red_s) or blue < int(min_blue_s):
        fail("material counts red=%d blue=%d below minimum %s/%s" % (red, blue, min_red_s, min_blue_s))
    if max_red_s is not None and red > int(max_red_s):
        fail("red count %d exceeds %s" % (red, max_red_s))
    if nonbg < 500:
        fail("too few foreground pixels: %d" % nonbg)
    print("materials ok: %s bg=%r red=%d blue=%d fg=%d" % (os.path.basename(path), bg, red, blue, nonbg))


def cmd_cube(args):
    path, res_s, width_s, cx_s, cy_s = args[:5]
    res = int(res_s)
    w, bbox, wh = mask_bbox(path, res)
    cw, ch = wh
    cx = (bbox[0] + bbox[2]) / 2.0
    cy = (bbox[1] + bbox[3]) / 2.0
    if abs(cw - float(width_s)) > 2 or abs(ch - float(width_s)) > 2:
        fail("%s size %dx%d != %s" % (path, cw, ch, width_s))
    if abs(cx - float(cx_s)) > 2 or abs(cy - float(cy_s)) > 2:
        fail("%s center %.1f,%.1f != %s,%s" % (path, cx, cy, cx_s, cy_s))
    print("cube ok: %s bbox=%r size=%dx%d center=%.1f,%.1f" % (os.path.basename(path), bbox, cw, ch, cx, cy))


def cmd_width_ratio(args):
    a, ra_s, b, rb_s, ratio_s = args[:5]
    _, _, wa = mask_bbox(a, int(ra_s))
    _, _, wb = mask_bbox(b, int(rb_s))
    ratio = wb[0] / float(wa[0])
    if abs(ratio - float(ratio_s)) > 0.01:
        fail("width ratio %.4f != %s (%d/%d)" % (ratio, ratio_s, wb[0], wa[0]))
    print("width ratio ok: %d/%d = %.4f" % (wb[0], wa[0], ratio))


def dark_near(rgb, w, cx, cy, rad, thr=80):
    for y in range(max(0, cy - rad), min(w, cy + rad + 1)):
        for x in range(max(0, cx - rad), min(w, cx + rad + 1)):
            r, g, b = pixel(rgb, w, x, y)
            if max(r, g, b) < thr:
                return True
    return False


def window_white(rgb, w, cx, cy, rad):
    for y in range(max(0, cy - rad), min(w, cy + rad + 1)):
        for x in range(max(0, cx - rad), min(w, cx + rad + 1)):
            r, g, b = pixel(rgb, w, x, y)
            if min(r, g, b) < 245:
                return False
    return True


def cmd_wire_front(args):
    path, res_s = args[:2]
    res = int(res_s)
    w, rgb = image(path)
    if w != res:
        fail("resolution mismatch")
    if min(background(rgb)) < 250:
        fail("wireframe background is not white: %r" % (background(rgb),))
    x0 = int(round(0.3 * res))
    x1 = int(round(0.7 * res))
    y0 = int(round(0.35 * res))
    y1 = int(round(0.65 * res))
    mid = res // 2
    if not dark_near(rgb, w, mid, mid, 3):
        fail("coplanar center seam is not dark at %d,%d" % (mid, mid))
    lcx = int(round(0.4 * res))
    rcx = int(round(0.6 * res))
    win = max(5, res // 40)
    if not window_white(rgb, w, lcx, mid, win):
        fail("left quad interior is not white (diagonal or stray edge?)")
    if not window_white(rgb, w, rcx, mid, win):
        fail("right quad interior is not white (diagonal or stray edge?)")
    edge = max(4, res // 200)
    if not dark_near(rgb, w, int(round(0.45 * res)), y0, edge):
        fail("top authored edge missing")
    if not dark_near(rgb, w, int(round(0.45 * res)), y1, edge):
        fail("bottom authored edge missing")
    if not dark_near(rgb, w, x0, mid, edge) or not dark_near(rgb, w, x1 - 1, mid, edge):
        fail("side authored edges missing")
    xs = []
    ys = []
    dark = 0
    for y in range(w):
        row = y * w * 3
        for x in range(w):
            i = row + x * 3
            if max(rgb[i], rgb[i + 1], rgb[i + 2]) < 100:
                dark += 1
                xs.append(x)
                ys.append(y)
    if not xs:
        fail("no wire pixels")
    bw = max(xs) - min(xs) + 1
    bh = max(ys) - min(ys) + 1
    if abs(bw - 0.4 * res) > 4 or abs(bh - 0.3 * res) > 4:
        fail("wire bbox %dx%d unexpected for %dpx" % (bw, bh, res))
    if dark < 500 or dark > 8000:
        fail("unexpected wire pixel count %d" % dark)
    print("wire front ok: dark=%d bbox=%dx%d seam=%d,%d" % (dark, bw, bh, mid, mid))


def cmd_wire_iso(args):
    path, res_s = args[:2]
    res = int(res_s)
    w, rgb = image(path)
    if w != res:
        fail("resolution mismatch")
    if min(background(rgb)) < 250:
        fail("wireframe background is not white: %r" % (background(rgb),))
    dark = 0
    xs = []
    ys = []
    for y in range(w):
        row = y * w * 3
        for x in range(w):
            i = row + x * 3
            if max(rgb[i], rgb[i + 1], rgb[i + 2]) < 100:
                dark += 1
                xs.append(x)
                ys.append(y)
    if dark < max(300, int(0.0005 * res * res)) or dark > int(0.02 * res * res):
        fail("unexpected isometric wire pixel count %d" % dark)
    if not xs:
        fail("no isometric wire pixels")
    bw = max(xs) - min(xs) + 1
    bh = max(ys) - min(ys) + 1
    if bw > 0.8 * res or bh > 0.8 * res or bw < 0.2 * res:
        fail("unexpected isometric wire bbox %dx%d" % (bw, bh))
    print("wire iso ok: dark=%d bbox=%dx%d" % (dark, bw, bh))


def cmd_error(args):
    text = open(args[0], "r", encoding="utf-8", errors="replace").read()
    if args[1] not in text:
        fail("error output missing %r: %s" % (args[1], text[-800:]))
    print("error ok: %s" % args[1])


def collect_strings(value, out):
    if isinstance(value, str):
        out.append(value)
    elif isinstance(value, list):
        for v in value:
            collect_strings(v, out)
    elif isinstance(value, dict):
        for k, v in value.items():
            out.append(k)
            collect_strings(v, out)


def cmd_source_clean(args):
    r = load_result(args[0])
    strings = []
    collect_strings(r, strings)
    bad = sorted({s for s in strings if s.startswith("BK_Preview")})
    if bad:
        fail("preview artifacts leaked into source scene: %r" % (bad,))
    objs = {o["name"]: o for o in r["objects"]}
    for name in ("Body", "Handle"):
        if name not in objs:
            fail("source missing object %s" % name)
        if objs[name]["hide_render"]:
            fail("source object %s is hidden" % name)
        if objs[name]["modifiers"]:
            fail("source object %s has modifiers: %r" % (name, objs[name]["modifiers"]))
    if r.get("active_camera") in bad:
        fail("source active camera is preview camera")
    print("source clean ok: %d objects" % len(objs))


def cmd_preview_state(args):
    r = load_result(args[0])
    objs = {o["name"]: o for o in r["objects"]}
    preview_objs = sorted(n for n in objs if n.startswith("BK_Preview"))
    if preview_objs != ["BK_Preview_Camera", "BK_Preview_Fill", "BK_Preview_Key", "BK_Preview_Rim"]:
        fail("preview objects mismatch: %r" % (preview_objs,))
    if r.get("active_camera") != "BK_Preview_Camera":
        fail("active camera is %r" % (r.get("active_camera"),))
    if [c for c in r["cameras"] if c.startswith("BK_Preview")] != ["BK_Preview_Camera"]:
        fail("preview camera data mismatch: %r" % (r["cameras"],))
    if len([l for l in r["lights"] if l.startswith("BK_Preview")]) != 3:
        fail("preview light data mismatch: %r" % (r["lights"],))
    if [w for w in r["worlds"] if w.startswith("BK_Preview")] != ["BK_Preview_World"]:
        fail("preview world mismatch: %r" % (r["worlds"],))
    if [m for m in r["materials"] if m.startswith("BK_Preview")]:
        fail("preview materials in normal scene: %r" % (r["materials"],))
    for name in ("Body", "Handle"):
        if objs[name]["hide_render"]:
            fail("object %s hidden after view sweep" % name)
    print("preview state ok: single camera, 3 lights, 1 world")


def cmd_wire_state(args):
    r = load_result(args[0])
    objs = {o["name"]: o for o in r["objects"]}
    preview_objs = sorted(n for n in objs if n.startswith("BK_Preview"))
    if preview_objs != ["BK_Preview_Camera"]:
        fail("wireframe preview objects mismatch: %r" % (preview_objs,))
    panel = objs.get("Panel")
    if panel is None:
        fail("Panel missing")
    if panel["modifiers"] != ["BK_Preview_Wireframe"]:
        fail("wireframe modifiers mismatch: %r" % (panel["modifiers"],))
    if sorted(panel["materials"]) != ["BK_Preview_Wire_Edge", "BK_Preview_Wire_Surface"]:
        fail("wireframe materials mismatch: %r" % (panel["materials"],))
    if panel["material_indices"] != [0]:
        fail("wireframe original face material indices changed: %r" % (panel["material_indices"],))
    print("wire state ok: one modifier, emission surface/edge materials")


def cmd_distinct(args):
    import hashlib
    hashes = {}
    for path in args:
        h = hashlib.sha256(open(path, "rb").read()).hexdigest()
        if h in hashes:
            fail("identical renders: %s and %s" % (hashes[h], path))
        hashes[h] = path
    print("distinct ok: %d images" % len(args))


COMMANDS = {
    "prep": cmd_prep,
    "muted": cmd_muted,
    "prep-focus": cmd_prep_focus,
    "visible": cmd_visible,
    "prep-wire": cmd_prep_wire,
    "render": cmd_render,
    "view": cmd_view,
    "rotated": cmd_rotated,
    "cube": cmd_cube,
    "width-ratio": cmd_width_ratio,
    "wire-front": cmd_wire_front,
    "wire-iso": cmd_wire_iso,
    "error": cmd_error,
    "source-clean": cmd_source_clean,
    "preview-state": cmd_preview_state,
    "wire-state": cmd_wire_state,
    "distinct": cmd_distinct,
}

if __name__ == "__main__":
    if len(sys.argv) < 2 or sys.argv[1] not in COMMANDS:
        print("usage: checks.py COMMAND ARGS...", file=sys.stderr)
        sys.exit(2)
    try:
        COMMANDS[sys.argv[1]](sys.argv[2:])
    except AssertionError as e:
        print("CHECK FAILED: %s" % e, file=sys.stderr)
        sys.exit(1)
PY
cat > "$WORK/helpers/make_rotated.js" <<'JS'
const sc = C.scene;
for (const o of [...D.objects]) D.objects.remove(o, { do_unlink: true });
sc.render.engine = 'CYCLES';
sc.cycles.device = 'CPU';
function mat(name, rgb, rough) {
  const m = D.materials.new(name);
  m.use_nodes = true;
  const b = m.node_tree.nodes.get('Principled BSDF');
  b.inputs.get('Base Color').default_value = [rgb[0], rgb[1], rgb[2], 1];
  b.inputs.get('Roughness').default_value = rough;
  b.inputs.get('Metallic').default_value = 0.0;
  b.inputs.get('Emission Strength').default_value = 0.0;
  return m;
}
const x = [-0.2, 0.0, 0.2], z = [-0.15, 0.15], y = [-0.1, 0.1];
const verts = [];
for (let iy = 0; iy < 2; iy++) for (let iz = 0; iz < 2; iz++) for (let ix = 0; ix < 3; ix++) verts.push([x[ix], y[iy], z[iz]]);
const idx = (ix, iz, iy) => ix + 3 * (iz + 2 * iy);
const faces = [
  [idx(0,0,0), idx(1,0,0), idx(1,1,0), idx(0,1,0)],
  [idx(1,0,0), idx(2,0,0), idx(2,1,0), idx(1,1,0)],
  [idx(2,0,1), idx(1,0,1), idx(1,1,1), idx(2,1,1)],
  [idx(1,0,1), idx(0,0,1), idx(0,1,1), idx(1,1,1)],
  [idx(0,1,0), idx(1,1,0), idx(1,1,1), idx(0,1,1)],
  [idx(1,1,0), idx(2,1,0), idx(2,1,1), idx(1,1,1)],
  [idx(0,0,1), idx(1,0,1), idx(1,0,0), idx(0,0,0)],
  [idx(1,0,1), idx(2,0,1), idx(2,0,0), idx(1,0,0)],
  [idx(0,0,0), idx(0,0,1), idx(0,1,1), idx(0,1,0)],
  [idx(2,0,0), idx(2,1,0), idx(2,1,1), idx(2,0,1)],
];
const me = D.meshes.new('BodyMesh');
me.from_pydata(verts, [], faces);
me.update();
const body = D.objects.new('Body', me);
sc.collection.objects.link(body);
body.location = [0.32, -0.18, 0.22];
body.rotation_euler = [0.28, -0.22, 0.55];
body['bk_id'] = 'body';
body.data.materials.append(mat('PaintRed', [0.62, 0.10, 0.06], 0.48));
await bpy.ops.mesh.primitive_cube_add({ size: 0.16, location: [0.54, -0.18, 0.38] });
const handle = C.active_object;
handle.name = 'Handle';
handle.rotation_euler = [0.0, 0.35, -0.4];
handle['bk_id'] = 'handle';
handle.data.materials.append(mat('PaintBlue', [0.06, 0.20, 0.62], 0.42));
const lightData = D.lights.new('SourceRedLight', 'POINT');
lightData.energy = 300.0;
lightData.color = [1.0, 0.0, 0.0];
const lightOb = D.objects.new('SourceRedLight', lightData);
sc.collection.objects.link(lightOb);
lightOb.location = [0.30, -0.55, 0.45];
return { objects: D.objects.map(o => [o.name, o.type]) };
JS
cat > "$WORK/helpers/make_panel.js" <<'JS'
const sc = C.scene;
for (const o of [...D.objects]) D.objects.remove(o, { do_unlink: true });
const x = [-0.2, 0.0, 0.2], z = [-0.15, 0.15], y = [-0.1, 0.1];
const verts = [];
for (let iy = 0; iy < 2; iy++) for (let iz = 0; iz < 2; iz++) for (let ix = 0; ix < 3; ix++) verts.push([x[ix], y[iy], z[iz]]);
const idx = (ix, iz, iy) => ix + 3 * (iz + 2 * iy);
const faces = [
  [idx(0,0,0), idx(1,0,0), idx(1,1,0), idx(0,1,0)],
  [idx(1,0,0), idx(2,0,0), idx(2,1,0), idx(1,1,0)],
  [idx(2,0,1), idx(1,0,1), idx(1,1,1), idx(2,1,1)],
  [idx(1,0,1), idx(0,0,1), idx(0,1,1), idx(1,1,1)],
  [idx(0,1,0), idx(1,1,0), idx(1,1,1), idx(0,1,1)],
  [idx(1,1,0), idx(2,1,0), idx(2,1,1), idx(1,1,1)],
  [idx(0,0,1), idx(1,0,1), idx(1,0,0), idx(0,0,0)],
  [idx(1,0,1), idx(2,0,1), idx(2,0,0), idx(1,0,0)],
  [idx(0,0,0), idx(0,0,1), idx(0,1,1), idx(0,1,0)],
  [idx(2,0,0), idx(2,1,0), idx(2,1,1), idx(2,0,1)],
];
const me = D.meshes.new('PanelMesh');
me.from_pydata(verts, [], faces);
me.update();
const panel = D.objects.new('Panel', me);
sc.collection.objects.link(panel);
panel['bk_id'] = 'panel';
const mat = D.materials.new('PanelPaint');
mat.use_nodes = true;
me.materials.append(mat);
return { objects: D.objects.map(o => o.name), polys: me.polygons.length };
JS
cat > "$WORK/helpers/make_measure.js" <<'JS'
const sc = C.scene;
for (const o of [...D.objects]) D.objects.remove(o, { do_unlink: true });
await bpy.ops.mesh.primitive_cube_add({ size: params.size, location: [0.30, -0.25, 0.10] });
const ob = C.active_object;
ob.name = 'TestCube';
ob['bk_id'] = 'cube';
const mat = D.materials.new('TestRed');
mat.use_nodes = true;
const b = mat.node_tree.nodes.get('Principled BSDF');
b.inputs.get('Base Color').default_value = [0.7, 0.05, 0.03, 1];
b.inputs.get('Roughness').default_value = 0.7;
b.inputs.get('Emission Strength').default_value = 0.0;
ob.data.materials.append(mat);
return { dims: Array.from(ob.dimensions), loc: Array.from(ob.location) };
JS
cat > "$WORK/helpers/inspect.js" <<'JS'
const sc = C.scene;
function names(coll) { return coll.map(x => x.name); }
return {
  objects: D.objects.map(o => ({
    name: o.name,
    type: o.type,
    hide_render: o.hide_render,
    modifiers: [...o.modifiers].map(m => m.name),
    materials: o.type === 'MESH' ? o.data.materials.map(m => m.name) : [],
    material_indices: o.type === 'MESH' ? Array.from(new Set([...o.data.polygons].map(p => p.material_index))).sort((a, b) => a - b) : [],
  })),
  cameras: names(D.cameras),
  lights: names(D.lights),
  worlds: names(D.worlds),
  materials: names(D.materials),
  active_camera: sc.camera ? sc.camera.name : null,
};
JS

# Build source fixtures.
"$BA" --session gen session.reset --width 64 --height 64 >/dev/null
"$BA" --session gen script "$WORK/helpers/make_rotated.js" --root "$WORK" --params '{}' >/dev/null
"$BA" --session gen session.save --path "$WORK/fixtures/rotated.blend" >/dev/null
"$BA" --session gen session.reset --width 64 --height 64 >/dev/null
"$BA" --session gen script "$WORK/helpers/make_panel.js" --root "$WORK" --params '{}' >/dev/null
"$BA" --session gen session.save --path "$WORK/fixtures/panel.blend" >/dev/null
"$BA" --session gen session.reset --width 64 --height 64 >/dev/null
"$BA" --session gen script "$WORK/helpers/make_measure.js" --root "$WORK" --params '{"size":0.4}' >/dev/null
"$BA" --session gen session.save --path "$WORK/fixtures/measure40.blend" >/dev/null
"$BA" --session gen session.reset --width 64 --height 64 >/dev/null
"$BA" --session gen script "$WORK/helpers/make_measure.js" --root "$WORK" --params '{"size":0.5}' >/dev/null
"$BA" --session gen session.save --path "$WORK/fixtures/measure50.blend" >/dev/null
: > "$WORK/copies.sha256"
(
  cd "$WORK/fixtures"
  sha256sum rotated.blend panel.blend measure40.blend measure50.blend > "$WORK/fixtures.sha256"
)
fixture_copy() {
  local src=$1 dst=$2
  cp "$WORK/fixtures/$src" "$WORK/$dst"
  sha256sum "$WORK/$dst" >> "$WORK/copies.sha256"
}
render_cpu() {
  local s=$1 png=$2 cam=$3 samples=$4 json=$5
  "$BA" --session "$s" render.frame --path "$png" --camera "$cam" \
    --preset scene --engine CYCLES --device CPU --samples "$samples" --attach none > "$json"
}
preview_prep() {
  local s=$1 params=$2 out=$3
  "$BA" --session "$s" script "$PREVIEW" --root "$WORK" --params "$params" > "$out"
}
expect_preview_error() {
  local s=$1 name=$2 params=$3 needle=$4
  if "$BA" --session "$s" script "$PREVIEW" --root "$WORK" --params "$params" > "$WORK/out/err_$name.txt" 2>&1; then
    echo "FAIL: expected preview error for $name" >&2
    exit 1
  fi
  python3 "$WORK/checks.py" error "$WORK/out/err_$name.txt" "$needle"
}

# 1. All seven views: camera transforms, studio lighting, distinct CPU renders,
#    preview reruns leave exactly one camera/light rig.
fixture_copy rotated.blend work_views.blend
"$BA" --session view session.open --path "$WORK/work_views.blend" >/dev/null
for v in front back left right top bottom isometric; do
  preview_prep view \
    "{\"view\":\"$v\",\"target\":[0.35,-0.18,0.25],\"ortho_scale\":1.0,\"resolution\":320}" \
    "$WORK/out/prep_$v.json"
  python3 "$WORK/checks.py" prep "$WORK/out/prep_$v.json" "$v" 320 orthographic 0.35,-0.18,0.25 1.0
  if [ "$v" = "isometric" ]; then
    python3 "$WORK/checks.py" muted "$WORK/out/prep_$v.json" SourceRedLight
  fi
  render_cpu view "$WORK/out/view_$v.png" BK_Preview_Camera 4 "$WORK/out/render_$v.json"
  python3 "$WORK/checks.py" render "$WORK/out/render_$v.json" 320
  python3 "$WORK/checks.py" view "$WORK/out/view_$v.png" 320
done
python3 "$WORK/checks.py" distinct "$WORK/out/view_front.png" "$WORK/out/view_back.png" "$WORK/out/view_left.png" "$WORK/out/view_right.png" "$WORK/out/view_top.png" "$WORK/out/view_bottom.png" "$WORK/out/view_isometric.png"
"$BA" --session view script "$WORK/helpers/inspect.js" --root "$WORK" > "$WORK/out/state_views.json"
python3 "$WORK/checks.py" preview-state "$WORK/out/state_views.json"

# 2. Non-emissive rotated subject with material differences and muted source light.
fixture_copy rotated.blend work_rot.blend
"$BA" --session rot session.open --path "$WORK/work_rot.blend" >/dev/null
preview_prep rot \
  '{"view":"isometric","target":[0.35,-0.18,0.25],"ortho_scale":1.0,"resolution":800}' \
  "$WORK/out/prep_rot.json"
python3 "$WORK/checks.py" prep "$WORK/out/prep_rot.json" isometric 800 orthographic 0.35,-0.18,0.25 1.0
python3 "$WORK/checks.py" muted "$WORK/out/prep_rot.json" SourceRedLight
render_cpu rot "$WORK/out/rotated_iso.png" BK_Preview_Camera 16 "$WORK/out/render_rot.json"
python3 "$WORK/checks.py" render "$WORK/out/render_rot.json" 800
python3 "$WORK/checks.py" rotated "$WORK/out/rotated_iso.png" 800 1000 1000

# 3. Focus by bk_id isolates geometry and a later unfocused run restores it.
fixture_copy rotated.blend work_focus.blend
"$BA" --session focus session.open --path "$WORK/work_focus.blend" >/dev/null
preview_prep focus \
  '{"view":"front","target":[0.35,-0.18,0.25],"ortho_scale":1.0,"resolution":600,"focus":"handle"}' \
  "$WORK/out/prep_focus.json"
python3 "$WORK/checks.py" prep-focus "$WORK/out/prep_focus.json" handle Handle Body
render_cpu focus "$WORK/out/rotated_focus.png" BK_Preview_Camera 16 "$WORK/out/render_focus.json"
python3 "$WORK/checks.py" render "$WORK/out/render_focus.json" 600
python3 "$WORK/checks.py" rotated "$WORK/out/rotated_focus.png" 600 0 500 0
preview_prep focus \
  '{"view":"front","target":[0.35,-0.18,0.25],"ortho_scale":1.0,"resolution":600}' \
  "$WORK/out/prep_focus_reset.json"
python3 "$WORK/checks.py" visible "$WORK/out/prep_focus_reset.json" Body,Handle ""

# 4. Perspective lens + distance and parameter validation.
fixture_copy rotated.blend work_persp.blend
"$BA" --session persp session.open --path "$WORK/work_persp.blend" >/dev/null
preview_prep persp \
  '{"view":"isometric","target":[0.35,-0.18,0.25],"lens":50,"distance":2.5,"resolution":500}' \
  "$WORK/out/prep_persp.json"
python3 "$WORK/checks.py" prep "$WORK/out/prep_persp.json" isometric 500 perspective 0.35,-0.18,0.25 50 2.5
render_cpu persp "$WORK/out/persp_iso.png" BK_Preview_Camera 8 "$WORK/out/render_persp.json"
python3 "$WORK/checks.py" render "$WORK/out/render_persp.json" 500
python3 "$WORK/checks.py" rotated "$WORK/out/persp_iso.png" 500 300 200
expect_preview_error persp bad_view '{"view":"side","target":[0,0,0],"ortho_scale":1}' "params.view must be one of"
expect_preview_error persp lens_only '{"view":"front","target":[0,0,0],"lens":50}' "requires both params.lens"
expect_preview_error persp both_modes '{"view":"front","target":[0,0,0],"ortho_scale":1,"lens":50,"distance":2}' "not both"
expect_preview_error persp missing_frame '{"view":"front","target":[0,0,0]}' "ortho_scale"
expect_preview_error persp bad_res '{"view":"front","target":[0,0,0],"ortho_scale":1,"resolution":10}' "params.resolution"
expect_preview_error persp bad_bool '{"view":"front","target":[0,0,0],"ortho_scale":1,"wireframe":"yes"}' "params.wireframe"
expect_preview_error persp missing_focus '{"view":"front","target":[0,0,0],"ortho_scale":1,"focus":"absent"}' "available bk_ids"

# 5. CPU wireframe on a nontrivial subdivided mesh with coplanar authored edges.
fixture_copy panel.blend work_wire.blend
"$BA" --session wire session.open --path "$WORK/work_wire.blend" >/dev/null
preview_prep wire \
  '{"view":"front","target":[0,0,0],"ortho_scale":1.0,"resolution":1000,"wireframe":true}' \
  "$WORK/out/prep_wire_front.json"
python3 "$WORK/checks.py" prep-wire "$WORK/out/prep_wire_front.json" 1000 1.0
render_cpu wire "$WORK/out/panel_wire_front.png" BK_Preview_Camera 8 "$WORK/out/render_wire_front.json"
python3 "$WORK/checks.py" render "$WORK/out/render_wire_front.json" 1000 wire
python3 "$WORK/checks.py" wire-front "$WORK/out/panel_wire_front.png" 1000
preview_prep wire \
  '{"view":"isometric","target":[0,0,0],"ortho_scale":1.0,"resolution":600,"wireframe":true}' \
  "$WORK/out/prep_wire_iso.json"
python3 "$WORK/checks.py" prep-wire "$WORK/out/prep_wire_iso.json" 600 1.0
render_cpu wire "$WORK/out/panel_wire_iso.png" BK_Preview_Camera 8 "$WORK/out/render_wire_iso.json"
python3 "$WORK/checks.py" render "$WORK/out/render_wire_iso.json" 600 wire
python3 "$WORK/checks.py" wire-iso "$WORK/out/panel_wire_iso.png" 600
"$BA" --session wire script "$WORK/helpers/inspect.js" --root "$WORK" > "$WORK/out/state_wire.json"
python3 "$WORK/checks.py" wire-state "$WORK/out/state_wire.json"

# 6. Fixed orthographic widths and off-center explicit target.
fixture_copy measure40.blend work40.blend
fixture_copy measure50.blend work50.blend
fixture_copy measure40.blend work_shift.blend
"$BA" --session w40 session.open --path "$WORK/work40.blend" >/dev/null
"$BA" --session w50 session.open --path "$WORK/work50.blend" >/dev/null
"$BA" --session shift session.open --path "$WORK/work_shift.blend" >/dev/null
preview_prep w40 '{"view":"front","target":[0.30,-0.25,0.10],"ortho_scale":1.0,"resolution":1000}' "$WORK/out/prep_40.json"
python3 "$WORK/checks.py" prep "$WORK/out/prep_40.json" front 1000 orthographic 0.30,-0.25,0.10 1.0
render_cpu w40 "$WORK/out/measure40_front.png" BK_Preview_Camera 16 "$WORK/out/render_40.json"
python3 "$WORK/checks.py" render "$WORK/out/render_40.json" 1000
python3 "$WORK/checks.py" cube "$WORK/out/measure40_front.png" 1000 400 499.5 499.5
preview_prep w50 '{"view":"front","target":[0.30,-0.25,0.10],"ortho_scale":1.0,"resolution":1000}' "$WORK/out/prep_50.json"
python3 "$WORK/checks.py" prep "$WORK/out/prep_50.json" front 1000 orthographic 0.30,-0.25,0.10 1.0
render_cpu w50 "$WORK/out/measure50_front.png" BK_Preview_Camera 16 "$WORK/out/render_50.json"
python3 "$WORK/checks.py" render "$WORK/out/render_50.json" 1000
python3 "$WORK/checks.py" cube "$WORK/out/measure50_front.png" 1000 500 499.5 499.5
python3 "$WORK/checks.py" width-ratio "$WORK/out/measure40_front.png" 1000 "$WORK/out/measure50_front.png" 1000 1.25
preview_prep shift '{"view":"front","target":[0.20,-0.25,0.00],"ortho_scale":1.0,"resolution":1000}' "$WORK/out/prep_shift.json"
python3 "$WORK/checks.py" prep "$WORK/out/prep_shift.json" front 1000 orthographic 0.20,-0.25,0.00 1.0
render_cpu shift "$WORK/out/measure40_shift.png" BK_Preview_Camera 16 "$WORK/out/render_shift.json"
python3 "$WORK/checks.py" render "$WORK/out/render_shift.json" 1000
python3 "$WORK/checks.py" cube "$WORK/out/measure40_shift.png" 1000 400 599.5 399.5

# 7. Source scenes and disposable copies on disk are unchanged; source scene is clean.
"$BA" --session src session.open --path "$WORK/fixtures/rotated.blend" >/dev/null
"$BA" --session src script "$WORK/helpers/inspect.js" --root "$WORK" > "$WORK/out/source_clean.json"
python3 "$WORK/checks.py" source-clean "$WORK/out/source_clean.json"
(
  cd "$WORK/fixtures"
  sha256sum -c "$WORK/fixtures.sha256"
)
sha256sum -c "$WORK/copies.sha256"

printf 'checked image paths:\n'
for f in "$WORK"/out/*.png; do printf '  %s\n' "$f"; done
