#!/usr/bin/env bash
# Tests scripts/preview.js with real baku CPU renders.
# Requires BK_BA=/path/to/ba (or ba on PATH), python3, and ImageMagick (magick).
# Reuses one baku session; creates disposable .blend copies in a temp directory.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PREVIEW="$REPO_ROOT/scripts/preview.js"
BA="${BK_BA:-ba}"
if [ ! -x "$BA" ] && ! command -v "$BA" >/dev/null 2>&1; then
  printf 'BK_BA must name a baku 0.7.5 ba binary (or put ba on PATH): %s\n' "$BA" >&2
  exit 2
fi
MAGICK="${MAGICK:-magick}"
command -v "$MAGICK" >/dev/null 2>&1 || { echo "ImageMagick magick is required" >&2; exit 2; }
command -v python3 >/dev/null 2>&1 || { echo "python3 is required" >&2; exit 2; }
[ -f "$PREVIEW" ] || { echo "missing $PREVIEW" >&2; exit 2; }

WORK="$(mktemp -d "${TMPDIR:-/tmp}/bk-preview.XXXXXX")"
export BAKU_RUNTIME_DIR="$WORK/runtime" BAKU_GPU=0 MAGICK
mkdir -p "$BAKU_RUNTIME_DIR" "$WORK/fixtures" "$WORK/out" "$WORK/helpers"
KEEP="${KEEP:-0}"
cleanup() {
  ba session.shutdown >/dev/null 2>&1 || true
  if [ "$KEEP" = "1" ]; then printf 'kept work directory: %s\n' "$WORK"; else rm -rf "$WORK"; fi
}
trap cleanup EXIT
ba() { command "$BA" --session preview "$@"; }
check() { python3 "$WORK/checks.py" "$@"; }
prep() { ba script "$PREVIEW" --root "$WORK" --params "$1" > "$2"; }
inspect_scene() { ba script "$WORK/helpers/inspect.js" --root "$WORK" > "$1"; }
render_cpu() {
  local png=$1 res=$2 samples=$3 mode=${4:-normal}
  ba render.frame --path "$png" --camera BK_Preview_Camera --preset scene \
    --engine CYCLES --device CPU --samples "$samples" --attach none > "$png.json"
  check render "$png.json" "$res" "$mode"
}
expect_error() {
  local name=$1 params=$2 needle=$3
  if ba script "$PREVIEW" --root "$WORK" --params "$params" > "$WORK/out/err_$name.txt" 2>&1; then
    echo "FAIL: expected error for $name" >&2; exit 1
  fi
  check error "$WORK/out/err_$name.txt" "$needle"
}

cat > "$WORK/checks.py" <<'PY'
import hashlib, json, math, os, subprocess, sys

M = os.environ.get("MAGICK", "magick")
DIRS = {"front": (0, -1, 0), "back": (0, 1, 0), "left": (-1, 0, 0), "right": (1, 0, 0),
        "top": (0, 0, 1), "bottom": (0, 0, -1),
        "isometric": (1 / math.sqrt(3), -1 / math.sqrt(3), 1 / math.sqrt(3))}


def need(cond, msg):
    if not cond:
        raise AssertionError(msg)


def load_result(path):
    with open(path, encoding="utf-8") as f:
        d = json.load(f)
    return d["result"] if isinstance(d, dict) and isinstance(d.get("result"), dict) else d


def load_rgb(path):
    size = subprocess.run([M, "identify", "-format", "%w %h", path], check=True, capture_output=True).stdout.decode().split()
    w, h = int(size[0]), int(size[1])
    raw = subprocess.run([M, path, "-depth", "8", "rgb:-"], check=True, capture_output=True).stdout
    need(w == h and len(raw) == w * h * 3, "bad image " + path)
    return w, raw


def px(raw, w, x, y):
    i = (y * w + x) * 3
    return raw[i], raw[i + 1], raw[i + 2]


def colors(path):
    w, raw = load_rgb(path)
    bg = px(raw, w, 0, 0)
    need(max(bg) - min(bg) <= 30, "non-neutral background %r" % (bg,))
    red = blue = fg = 0
    lum = 0.0
    for i in range(0, len(raw), 3):
        r, g, b = raw[i], raw[i + 1], raw[i + 2]
        if max(abs(r - bg[0]), abs(g - bg[1]), abs(b - bg[2])) > 20:
            fg += 1
        if r > g + 20 and r > b + 20 and r > 50:
            red += 1
        if b > r + 15 and b > g + 5 and b > 50:
            blue += 1
        lum += 0.2126 * r + 0.7152 * g + 0.0722 * b
    return w, bg, red, blue, fg, lum / (w * w * 255.0)


def mask_bbox(path, res):
    w, raw = load_rgb(path)
    need(w == res, "resolution")
    bg = px(raw, w, 0, 0)
    need(max(bg) - min(bg) <= 30, "non-neutral background")
    xs, ys = [], []
    for y in range(w):
        row = y * w * 3
        for x in range(w):
            i = row + x * 3
            if max(abs(raw[i] - bg[0]), abs(raw[i + 1] - bg[1]), abs(raw[i + 2] - bg[2])) > 20:
                xs.append(x); ys.append(y)
    need(xs, "no foreground")
    x0, x1, y0, y1 = min(xs), max(xs), min(ys), max(ys)
    return (x0, y0, x1, y1), (x1 - x0 + 1, y1 - y0 + 1)


def dark_near(raw, w, x, y, rad, thr=100):
    for yy in range(max(0, y - rad), min(w, y + rad + 1)):
        for xx in range(max(0, x - rad), min(w, x + rad + 1)):
            if max(px(raw, w, xx, yy)) < thr:
                return True
    return False


def white_window(raw, w, x, y, rad):
    for yy in range(max(0, y - rad), min(w, y + rad + 1)):
        for xx in range(max(0, x - rad), min(w, x + rad + 1)):
            if min(px(raw, w, xx, yy)) < 245:
                return False
    return True


def prep(a):
    path, view, res, mode, target_s, scale = a[:6]
    res = int(res); target = [float(x) for x in target_s.split(",")]
    r = load_result(path); s = r["settings"]
    need(r.get("camera") == "BK_Preview_Camera", "camera name")
    need((s["view"], s["resolution"], s["resolution_x"], s["resolution_y"]) == (view, res, res, res), "view/resolution")
    need((s["mode"], s["camera_type"]) == (mode, "PERSP" if mode == "perspective" else "ORTHO"), "mode")
    need((s["engine"], s["cycles_device"], s["samples"]) == ("CYCLES", "CPU", 16), "render settings")
    need(s["film_transparent"] is False and s["wireframe"] is False and s["focus"] is None, "preview flags")
    need(all(abs(s["target"][i] - target[i]) <= 1e-5 for i in range(3)), "target")
    need(s["clip_start"] > 0 and s["clip_end"] > s["clip_start"] and s["distance"] > 0, "clip/distance")
    need(s["visible_objects"] and len(s["studio_lights"]) == 3, "objects/lights")
    need(abs(s["sensor_width_mm"] - 36) < 1e-6 and s["unit_scale_length"] > 0, "sensor/unit")
    dv = [s["location"][i] - target[i] for i in range(3)]
    dist = math.sqrt(sum(v * v for v in dv))
    need(all(abs(dv[i] / dist - DIRS[view][i]) < 1e-4 for i in range(3)), "camera direction")
    if mode == "orthographic":
        need(abs(s["ortho_scale"] - float(scale)) < 1e-5 and s["lens_mm"] is None, "ortho framing")
        frame = s["ortho_scale"]
    else:
        lens, want_dist = float(scale), float(a[6])
        need(abs(s["lens_mm"] - lens) < 1e-5 and abs(s["distance"] - want_dist) < 1e-5, "lens/distance")
        need(abs(dist - want_dist) < 1e-4 and s["ortho_scale"] is None, "perspective location")
        frame = want_dist * 36.0 / lens
    need(abs(s["frame_m"] - frame) < 1e-5 and abs(s["pixels_per_meter"] - res / frame) < 1e-3, "frame scale")
    print("ok prep", view, mode, res)


def metric(a):
    s = load_result(a[0])["settings"]
    for name, got, want in [("target", s["target"], [0.3, -0.25, 0.1]), ("location", s["location"], [0.3, -10.25, 0.1])]:
        need(all(abs(got[i] - want[i]) <= 1e-4 for i in range(3)), name + " not in meters")
    for name, got, want in [("ortho_scale", s["ortho_scale"], 1.0), ("distance", s["distance"], 10.0),
                            ("clip_start", s["clip_start"], 0.01), ("clip_end", s["clip_end"], 2000.0),
                            ("frame_m", s["frame_m"], 1.0), ("pixels_per_meter", s["pixels_per_meter"], 1000.0),
                            ("unit_scale_length", s["unit_scale_length"], 0.01)]:
        need(abs(got - want) <= max(1e-4, abs(want) * 1e-4), name)
    print("ok metric settings")


def muted(a):
    need(a[1] in load_result(a[0])["settings"]["muted_lights"], "not muted: " + a[1])


def focus(a):
    path, foc, vis, hid = a[:4]
    s = load_result(path)["settings"]
    if foc == "-":
        need(s["focus"] is None, "focus not reset")
    else:
        need(s["focus"] == foc and s["focused_objects"], "focus metadata")
    need(s["visible_objects"] == [x for x in vis.split(",") if x], "visible objects")
    need(s["hidden_objects"] == [x for x in hid.split(",") if x], "hidden objects")


def wire_prep(a):
    path, res, scale = a[0], int(a[1]), float(a[2])
    s = load_result(path)["settings"]
    need((s["camera_type"], s["wireframe"], s["focus"], s["resolution"]) == ("ORTHO", True, None, res), "wireframe mode")
    need((s["engine"], s["cycles_device"]) == ("CYCLES", "CPU"), "wireframe engine")
    need(s["wireframe_thickness_px"] == 3.0 and abs(s["wireframe_thickness_m"] - 3.0 * scale / res) < 1e-9, "thickness")
    need(s["world"]["color"] == [1.0, 1.0, 1.0] and s["world"]["strength"] == 1.0 and not s["studio_lights"], "wire world")


def render(a):
    path, res = a[0], int(a[1]); mode = a[2] if len(a) > 2 else "normal"
    r = load_result(path); st = r.get("stats") or {}
    need((r.get("engine"), r.get("device"), r.get("width"), r.get("height")) == ("CYCLES", "CPU", res, res), "render meta")
    need(st.get("is_blank") is False, "blank render")
    if mode == "wire":
        need(st.get("max_luma", 0) >= 0.99 and st.get("min_luma", 1) <= 0.01, "wire render range")
    else:
        need(st.get("clipped_pct", 100) < 5 and 0.05 < st.get("mean_luma", 0) < 0.95, "render exposure")


def view(a):
    w, _bg, _r, _b, fg, mean = colors(a[0])
    need(w == int(a[1]) and fg > 100 and 0.15 < mean < 0.85, "view image")


def materials(a):
    path, res, min_red, min_blue = a[0], int(a[1]), int(a[2]), int(a[3])
    w, _bg, red, blue, fg, mean = colors(path)
    need(w == res and red >= min_red and blue >= min_blue and fg >= 500 and 0.15 < mean < 0.85, "materials")
    if len(a) > 4:
        need(red <= int(a[4]), "unexpected red pixels")
    print("ok materials red=%d blue=%d" % (red, blue))


def cube(a):
    path, res, width, cx, cy = a[0], int(a[1]), float(a[2]), float(a[3]), float(a[4])
    box, wh = mask_bbox(path, res)
    cw, ch = wh; got_x = (box[0] + box[2]) / 2.0; got_y = (box[1] + box[3]) / 2.0
    need(abs(cw - width) <= 2 and abs(ch - width) <= 2, "cube width %dx%d != %s" % (cw, ch, width))
    need(abs(got_x - cx) <= 2 and abs(got_y - cy) <= 2, "cube center %.1f,%.1f" % (got_x, got_y))
    print("ok cube %dx%d center %.1f,%.1f" % (cw, ch, got_x, got_y))


def ratio(a):
    _, wa = mask_bbox(a[0], int(a[1])); _, wb = mask_bbox(a[2], int(a[3]))
    r = wb[0] / float(wa[0])
    need(abs(r - float(a[4])) <= 0.01, "width ratio %.4f" % r)
    print("ok width ratio %.4f" % r)


def wire_front(a):
    path, res = a[0], int(a[1]); res_ = res
    w, raw = load_rgb(path)
    need(w == res and min(raw[0:3]) >= 250, "white wire background")
    mid, edge, win = res // 2, max(4, res // 200), max(5, res // 40)
    need(dark_near(raw, w, mid, mid, 3), "coplanar seam")
    need(white_window(raw, w, int(0.4 * res), mid, win) and white_window(raw, w, int(0.6 * res), mid, win), "diagonal/extra edge")
    for x, y in [(int(0.45 * res), int(0.35 * res)), (int(0.45 * res), int(0.65 * res)),
                 (int(0.3 * res), mid), (int(0.7 * res) - 1, mid)]:
        need(dark_near(raw, w, x, y, edge), "outline missing near %d,%d" % (x, y))
    xs, ys, dark = [], [], 0
    for y in range(w):
        for x in range(w):
            if max(px(raw, w, x, y)) < 100:
                dark += 1; xs.append(x); ys.append(y)
    bw, bh = max(xs) - min(xs) + 1, max(ys) - min(ys) + 1
    need(abs(bw - 0.4 * res) <= 4 and abs(bh - 0.3 * res) <= 4 and 500 <= dark <= 8000, "wirefront bbox %dx%d" % (bw, bh))


def wire_iso(a):
    path, res = a[0], int(a[1])
    x = [-0.2, 0, 0.2]; y = [-0.1, 0.1]; z = [-0.15, 0.15]
    verts = [(x[ix], y[iy], z[iz]) for iy in range(2) for iz in range(2) for ix in range(3)]
    d = DIRS["isometric"]; f = (-d[0], -d[1], -d[2])
    right = (1 / math.sqrt(2), 1 / math.sqrt(2), 0)
    up = (-1 / math.sqrt(6), 1 / math.sqrt(6), 2 / math.sqrt(6))
    def proj(v):
        sx = sum(v[i] * right[i] for i in range(3)) * res
        sy = sum(v[i] * up[i] for i in range(3)) * res
        return int(round(res / 2 + sx)), int(round(res / 2 - sy))
    w, raw = load_rgb(path)
    need(w == res and min(raw[0:3]) >= 250, "white wire background")
    visible = [(0, 1), (1, 2), (0, 3), (2, 5), (3, 4), (4, 5), (1, 4),
               (3, 9), (5, 11), (9, 10), (10, 11), (4, 10), (2, 8), (8, 11)]
    rad = max(3, res // 150)
    for u, v in visible:
        p, q = proj(verts[u]), proj(verts[v])
        for t in (0.2, 0.5, 0.8):
            need(dark_near(raw, w, round(p[0] + (q[0] - p[0]) * t), round(p[1] + (q[1] - p[1]) * t), rad),
                 "visible iso edge %d-%d missing" % (u, v))
    for v in [(-0.1, -0.1, 0), (0.1, -0.1, 0), (-0.1, 0, 0.15), (0.1, 0, 0.15), (0.2, 0, 0)]:
        p = proj(v)
        need(white_window(raw, w, p[0], p[1], max(3, res // 100)), "face interior not white")
    pts = [proj(v) for v in verts]
    exp = (min(p[0] for p in pts), min(p[1] for p in pts), max(p[0] for p in pts), max(p[1] for p in pts))
    xs, ys = [], []
    for yy in range(w):
        for xx in range(w):
            if max(px(raw, w, xx, yy)) < 100:
                xs.append(xx); ys.append(yy)
    need(xs, "no wire pixels")
    got = (min(xs), min(ys), max(xs), max(ys))
    need(all(abs(got[i] - exp[i]) <= 4 for i in range(4)), "iso bbox %r != %r" % (got, exp))
    need(max(300, int(0.0005 * res * res)) <= len(xs) <= int(0.02 * res * res), "wire pixel count")


def error(a):
    text = open(a[0], encoding="utf-8", errors="replace").read()
    need(a[1] in text, "missing error text: " + a[1])


def prefixed(vals, p="BK_Preview"):
    return [v for v in vals if v.startswith(p)]


def source(a):
    r = load_result(a[0])
    bad = prefixed(r["cameras"] + r["lights"] + r["worlds"] + r["materials"])
    bad += [o["name"] for o in r["objects"] if prefixed([o["name"]]) or o["tag"]]
    need(not bad and not r["preview_objects"], "preview artifacts in source: %r" % bad)
    objs = {o["name"]: o for o in r["objects"]}
    for n in ("Body", "Handle"):
        need(n in objs and not objs[n]["hide_render"] and not objs[n]["modifiers"], "source object changed: " + n)


def preview_state(a):
    r = load_result(a[0]); objs = {o["name"]: o for o in r["objects"]}
    want = ["BK_Preview_Camera", "BK_Preview_Fill", "BK_Preview_Key", "BK_Preview_Rim"]
    need(sorted(n for n in objs if n.startswith("BK_Preview")) == want, "preview objects")
    need(all(objs[n]["tag"] == "preview-v1" for n in want), "helper tags")
    need(all(objs[n]["tag"] is None for n in ("Body", "Handle", "SourceRedLight")), "source tagged")
    need(objs["SourceRedLight"]["hide_render"] is True, "source light not muted")
    need(r["active_camera"] == "BK_Preview_Camera", "active camera")
    need(prefixed(r["cameras"]) == ["BK_Preview_Camera"], "camera data")
    need(len(prefixed(r["lights"])) == 3 and prefixed(r["worlds"]) == ["BK_Preview_World"], "helper data")
    need(not prefixed(r["materials"]), "preview materials in normal scene")


def wire_state(a):
    r = load_result(a[0]); objs = {o["name"]: o for o in r["objects"]}
    need(sorted(n for n in objs if n.startswith("BK_Preview")) == ["BK_Preview_Camera"], "wire helpers")
    need(objs["BK_Preview_Camera"]["tag"] == "preview-v1" and objs["Panel"]["tag"] is None, "wire tags")
    p = objs["Panel"]
    need(p["modifiers"] == ["BK_Preview_Wireframe"] and sorted(p["materials"]) == ["BK_Preview_Wire_Edge", "BK_Preview_Wire_Surface"] and p["material_indices"] == [0], "wire panel")
    others = {s["name"]: s for s in r["other_scenes"]}
    need("Other" in others, "Other scene")
    other = {o["name"]: o for o in others["Other"]["objects"]}
    om, ol = other.get("OtherMesh"), other.get("OtherLight")
    need(om and ol and not om["modifiers"] and not om["hide_render"] and om["tag"] is None and not prefixed(om["materials"]), "Other mesh changed")
    need(not ol["hide_render"] and ol["tag"] is None, "Other light changed")


def collision(a):
    r = load_result(a[0]); objs = {o["name"]: o for o in r["objects"]}
    src = objs.get("BK_Preview_Key")
    need(src and src["type"] == "MESH" and not src["hide_render"] and not src["modifiers"] and src["tag"] is None, "source BK_Preview_Key changed")
    need(not r["preview_objects"] and r["active_camera"] is None, "collision left helpers")
    need(not prefixed(r["cameras"] + r["lights"] + r["worlds"] + r["materials"]), "collision left datablocks")


def distinct(a):
    seen = {}
    for p in a:
        h = hashlib.sha256(open(p, "rb").read()).hexdigest()
        need(h not in seen, "identical images %s %s" % (seen.get(h), p)); seen[h] = p


CMDS = {"prep": prep, "metric": metric, "muted": muted, "focus": focus, "wireprep": wire_prep,
        "render": render, "view": view, "materials": materials, "cube": cube, "ratio": ratio,
        "wirefront": wire_front, "wireiso": wire_iso, "error": error, "source": source,
        "previewstate": preview_state, "wirestate": wire_state, "collision": collision, "distinct": distinct}
if __name__ == "__main__":
    try:
        CMDS[sys.argv[1]](sys.argv[2:])
    except AssertionError as e:
        print("CHECK FAILED: %s" % e, file=sys.stderr); sys.exit(1)
PY

BOX_JS='const x=[-0.2,0,0.2], y=[-0.1,0.1], z=[-0.15,0.15];
const verts=[]; for (let iy=0;iy<2;iy++) for (let iz=0;iz<2;iz++) for (let ix=0;ix<3;ix++) verts.push([x[ix],y[iy],z[iz]]);
const faces=[[0,1,4,3],[1,2,5,4],[8,7,10,11],[7,6,9,10],[3,4,10,9],[4,5,11,10],[0,6,7,1],[1,7,8,2],[0,3,9,6],[2,8,11,5]];
for (const f of faces) {
  const a=verts[f[0]], b=verts[f[1]], c=verts[f[2]];
  const n=[(b[1]-a[1])*(c[2]-a[2])-(b[2]-a[2])*(c[1]-a[1]),
           (b[2]-a[2])*(c[0]-a[0])-(b[0]-a[0])*(c[2]-a[2]),
           (b[0]-a[0])*(c[1]-a[1])-(b[1]-a[1])*(c[0]-a[0])];
  const ctr=[0,0,0]; for (const i of f) for (let k=0;k<3;k++) ctr[k]+=verts[i][k];
  if (n[0]*ctr[0]+n[1]*ctr[1]+n[2]*ctr[2] <= 0) throw new Error("inward-facing fixture polygon");
}'

cat > "$WORK/helpers/make_rotated.js" <<JS
$BOX_JS
const sc=C.scene; for (const o of [...D.objects]) D.objects.remove(o,{do_unlink:true});
function mat(name,rgb,rough) {
  const m=D.materials.new(name); m.use_nodes=true;
  const b=m.node_tree.nodes.get('Principled BSDF');
  b.inputs.get('Base Color').default_value=[rgb[0],rgb[1],rgb[2],1];
  b.inputs.get('Roughness').default_value=rough;
  b.inputs.get('Metallic').default_value=0; b.inputs.get('Emission Strength').default_value=0;
  return m;
}
const me=D.meshes.new('BodyMesh'); me.from_pydata(verts,[],faces); me.update();
const body=D.objects.new('Body',me); sc.collection.objects.link(body);
body.location=[0.32,-0.18,0.22]; body.rotation_euler=[0.28,-0.22,0.55]; body['bk_id']='body';
body.data.materials.append(mat('PaintRed',[0.62,0.10,0.06],0.48));
await bpy.ops.mesh.primitive_cube_add({size:0.16,location:[0.54,-0.18,0.38]});
const handle=C.active_object; handle.name='Handle'; handle.rotation_euler=[0,0.35,-0.4]; handle['bk_id']='handle';
handle.data.materials.append(mat('PaintBlue',[0.06,0.20,0.62],0.42));
const ld=D.lights.new('SourceRedLight','POINT'); ld.energy=300; ld.color=[1,0,0];
const lo=D.objects.new('SourceRedLight',ld); sc.collection.objects.link(lo); lo.location=[0.30,-0.55,0.45];
return {objects:D.objects.map(o=>[o.name,o.type])};
JS

cat > "$WORK/helpers/make_panel.js" <<JS
$BOX_JS
const sc=C.scene; for (const o of [...D.objects]) D.objects.remove(o,{do_unlink:true});
const me=D.meshes.new('PanelMesh'); me.from_pydata(verts,[],faces); me.update();
const panel=D.objects.new('Panel',me); sc.collection.objects.link(panel); panel['bk_id']='panel';
const mat=D.materials.new('PanelPaint'); mat.use_nodes=true; me.materials.append(mat);
const other=D.scenes.new('Other');
const ome=D.meshes.new('OtherMeshData'); ome.from_pydata(verts,[],faces); ome.update();
const om=D.objects.new('OtherMesh',ome); om['bk_id']='other';
const omat=D.materials.new('OtherPaint'); omat.use_nodes=true; ome.materials.append(omat);
other.collection.objects.link(om);
const ol=D.lights.new('OtherLightData','POINT'); other.collection.objects.link(D.objects.new('OtherLight',ol));
return {panel:panel.name,other:[...other.objects].map(o=>o.name)};
JS

cat > "$WORK/helpers/make_measure.js" <<'JS'
const sc=C.scene; for (const o of [...D.objects]) D.objects.remove(o,{do_unlink:true});
await bpy.ops.mesh.primitive_cube_add({size:params.size,location:[0.30,-0.25,0.10]});
const ob=C.active_object; ob.name='TestCube'; ob['bk_id']='cube';
const mat=D.materials.new('TestRed'); mat.use_nodes=true;
const b=mat.node_tree.nodes.get('Principled BSDF');
b.inputs.get('Base Color').default_value=[0.7,0.05,0.03,1]; b.inputs.get('Roughness').default_value=0.7;
b.inputs.get('Emission Strength').default_value=0; ob.data.materials.append(mat);
return {dims:Array.from(ob.dimensions)};
JS

cat > "$WORK/helpers/make_metric.js" <<'JS'
const sc=C.scene; for (const o of [...D.objects]) D.objects.remove(o,{do_unlink:true});
sc.unit_settings.system='METRIC'; sc.unit_settings.scale_length=0.01;
await bpy.ops.mesh.primitive_cube_add({size:40,location:[30,-25,10]});
const ob=C.active_object; ob.name='MetricCube'; ob['bk_id']='metric';
const mat=D.materials.new('MetricRed'); mat.use_nodes=true;
const b=mat.node_tree.nodes.get('Principled BSDF');
b.inputs.get('Base Color').default_value=[0.7,0.05,0.03,1]; b.inputs.get('Roughness').default_value=0.7;
b.inputs.get('Emission Strength').default_value=0; ob.data.materials.append(mat);
return {scale_length:sc.unit_settings.scale_length,dims:Array.from(ob.dimensions)};
JS

cat > "$WORK/helpers/make_collision.js" <<'JS'
const sc=C.scene; for (const o of [...D.objects]) D.objects.remove(o,{do_unlink:true});
await bpy.ops.mesh.primitive_cube_add({size:0.4,location:[0,0,0]});
const ob=C.active_object; ob.name='BK_Preview_Key';
const mat=D.materials.new('CollisionPaint'); mat.use_nodes=true; ob.data.materials.append(mat);
return {objects:[...sc.objects].map(o=>o.name)};
JS

cat > "$WORK/helpers/inspect.js" <<'JS'
const sc=C.scene;
function info(o) { return {
  name:o.name, type:o.type, hide_render:o.hide_render,
  modifiers:[...o.modifiers].map(m=>m.name),
  materials:o.type==='MESH'?o.data.materials.map(m=>m.name):[],
  material_indices:o.type==='MESH'?Array.from(new Set([...o.data.polygons].map(p=>p.material_index))).sort((a,b)=>a-b):[],
  tag:o.keys().includes('_bk_preview_generated')?o['_bk_preview_generated']:null,
}; }
const others=[];
for (const s of D.scenes) if (s.name!==sc.name) others.push({name:s.name,objects:[...s.objects].map(info),camera:s.camera?s.camera.name:null});
return {scene:sc.name,objects:[...sc.objects].map(info),cameras:D.cameras.map(c=>c.name),
  lights:D.lights.map(l=>l.name),worlds:D.worlds.map(w=>w.name),materials:D.materials.map(m=>m.name),
  active_camera:sc.camera?sc.camera.name:null,other_scenes:others,
  preview_objects:D.objects.filter(o=>o.keys().includes('_bk_preview_generated')).map(o=>o.name)};
JS

build() {
  ba session.reset --width 64 --height 64 >/dev/null
  ba script "$WORK/helpers/$2" --root "$WORK" --params "$3" >/dev/null
  ba session.save --path "$WORK/fixtures/$1" >/dev/null
}
: > "$WORK/copies.sha256"
copy_open() {
  cp "$WORK/fixtures/$1" "$WORK/$2"
  sha256sum "$WORK/$2" >> "$WORK/copies.sha256"
  ba session.open --path "$WORK/$2" >/dev/null
}

build rotated.blend make_rotated.js '{}'
build panel.blend make_panel.js '{}'
build measure40.blend make_measure.js '{"size":0.4}'
build measure50.blend make_measure.js '{"size":0.5}'
build metric.blend make_metric.js '{}'
build collision.blend make_collision.js '{}'
(cd "$WORK/fixtures" && sha256sum rotated.blend panel.blend measure40.blend measure50.blend metric.blend collision.blend > "$WORK/fixtures.sha256")

# Source scene is clean before any preview.
ba session.open --path "$WORK/fixtures/rotated.blend" >/dev/null
inspect_scene "$WORK/out/source.json"; check source "$WORK/out/source.json"

# 1. Seven views, camera directions, distinct renders, one reusable helper rig.
copy_open rotated.blend work_views.blend
for v in front back left right top bottom isometric; do
  prep "{\"view\":\"$v\",\"target\":[0.35,-0.18,0.25],\"ortho_scale\":1.0,\"resolution\":256}" "$WORK/out/prep_$v.json"
  check prep "$WORK/out/prep_$v.json" "$v" 256 orthographic 0.35,-0.18,0.25 1.0
  [ "$v" != isometric ] || check muted "$WORK/out/prep_$v.json" SourceRedLight
  render_cpu "$WORK/out/view_$v.png" 256 4; check view "$WORK/out/view_$v.png" 256
done
check distinct "$WORK"/out/view_*.png
inspect_scene "$WORK/out/views_state.json"; check previewstate "$WORK/out/views_state.json"

# 2. Non-emissive rotated subject, material differences, muted source light.
copy_open rotated.blend work_rot.blend
prep '{"view":"isometric","target":[0.35,-0.18,0.25],"ortho_scale":1.0,"resolution":800}' "$WORK/out/prep_rot.json"
check prep "$WORK/out/prep_rot.json" isometric 800 orthographic 0.35,-0.18,0.25 1.0
check muted "$WORK/out/prep_rot.json" SourceRedLight
render_cpu "$WORK/out/rotated_iso.png" 800 16; check materials "$WORK/out/rotated_iso.png" 800 1000 1000

# 3. Focus isolation and restore.
copy_open rotated.blend work_focus.blend
prep '{"view":"front","target":[0.35,-0.18,0.25],"ortho_scale":1.0,"resolution":600,"focus":"handle"}' "$WORK/out/prep_focus.json"
check focus "$WORK/out/prep_focus.json" handle Handle Body
render_cpu "$WORK/out/rotated_focus.png" 600 16; check materials "$WORK/out/rotated_focus.png" 600 0 500 0
prep '{"view":"front","target":[0.35,-0.18,0.25],"ortho_scale":1.0,"resolution":600}' "$WORK/out/prep_reset.json"
check focus "$WORK/out/prep_reset.json" - Body,Handle ""
ba script --json '{"code":"D.objects.get(\"Body\")[\"bk_id\"]=7; D.objects.get(\"Handle\")[\"bk_id\"]=\"7\"; return true;"}' >/dev/null
prep '{"view":"front","target":[0,0,0],"ortho_scale":1,"focus":"7"}' "$WORK/out/string_id.json"
check focus "$WORK/out/string_id.json" 7 Handle Body
ba script --json '{"code":"D.objects.get(\"Body\")[\"bk_id\"]=\"7\"; return true;"}' >/dev/null
expect_error duplicate_focus '{"view":"front","target":[0,0,0],"ortho_scale":1,"focus":"7"}' "ambiguous bk_id"

# 4. Perspective framing and validation errors.
copy_open rotated.blend work_persp.blend
prep '{"view":"isometric","target":[0.35,-0.18,0.25],"lens":50,"distance":2.5,"resolution":500}' "$WORK/out/prep_persp.json"
check prep "$WORK/out/prep_persp.json" isometric 500 perspective 0.35,-0.18,0.25 50 2.5
render_cpu "$WORK/out/persp_iso.png" 500 8; check materials "$WORK/out/persp_iso.png" 500 300 200
expect_error bad_view '{"view":"side","target":[0,0,0],"ortho_scale":1}' "params.view must be one of"
expect_error lens_only '{"view":"front","target":[0,0,0],"lens":50}' "requires both params.lens"
expect_error both_modes '{"view":"front","target":[0,0,0],"ortho_scale":1,"lens":50,"distance":2}' "not both"
expect_error no_frame '{"view":"front","target":[0,0,0]}' "ortho_scale"
expect_error bad_res '{"view":"front","target":[0,0,0],"ortho_scale":1,"resolution":10}' "params.resolution"
expect_error no_focus '{"view":"front","target":[0,0,0],"ortho_scale":1,"focus":"absent"}' "available bk_ids"

# 5. CPU wireframe: coplanar seam, full visible iso silhouette, active-scene scope.
copy_open panel.blend work_wire.blend
prep '{"view":"front","target":[0,0,0],"ortho_scale":1.0,"resolution":1000,"wireframe":true}' "$WORK/out/prep_wf.json"
check wireprep "$WORK/out/prep_wf.json" 1000 1.0
render_cpu "$WORK/out/panel_wire_front.png" 1000 8 wire; check wirefront "$WORK/out/panel_wire_front.png" 1000
prep '{"view":"isometric","target":[0,0,0],"ortho_scale":1.0,"resolution":600,"wireframe":true}' "$WORK/out/prep_wi.json"
check wireprep "$WORK/out/prep_wi.json" 600 1.0
render_cpu "$WORK/out/panel_wire_iso.png" 600 8 wire; check wireiso "$WORK/out/panel_wire_iso.png" 600
inspect_scene "$WORK/out/wire_state.json"; check wirestate "$WORK/out/wire_state.json"
expect_error other_scene '{"view":"front","target":[0,0,0],"ortho_scale":1,"focus":"other"}' "available bk_ids: panel"

# 6. Fixed orthographic widths and off-center explicit target.
copy_open measure40.blend work40.blend
prep '{"view":"front","target":[0.30,-0.25,0.10],"ortho_scale":1.0,"resolution":1000}' "$WORK/out/prep_40.json"
check prep "$WORK/out/prep_40.json" front 1000 orthographic 0.30,-0.25,0.10 1.0
render_cpu "$WORK/out/measure40_front.png" 1000 16; check cube "$WORK/out/measure40_front.png" 1000 400 499.5 499.5
copy_open measure50.blend work50.blend
prep '{"view":"front","target":[0.30,-0.25,0.10],"ortho_scale":1.0,"resolution":1000}' "$WORK/out/prep_50.json"
render_cpu "$WORK/out/measure50_front.png" 1000 16; check cube "$WORK/out/measure50_front.png" 1000 500 499.5 499.5
check ratio "$WORK/out/measure40_front.png" 1000 "$WORK/out/measure50_front.png" 1000 1.25
copy_open measure40.blend work_shift.blend
prep '{"view":"front","target":[0.20,-0.25,0.00],"ortho_scale":1.0,"resolution":1000}' "$WORK/out/prep_shift.json"
render_cpu "$WORK/out/measure40_shift.png" 1000 16; check cube "$WORK/out/measure40_shift.png" 1000 400 599.5 399.5

# 7. METRIC scale_length=0.01: physical inputs and returned settings are meters.
copy_open metric.blend work_metric.blend
prep '{"view":"front","target":[0.30,-0.25,0.10],"ortho_scale":1.0,"resolution":1000}' "$WORK/out/prep_metric.json"
check metric "$WORK/out/prep_metric.json"
render_cpu "$WORK/out/metric_front.png" 1000 16; check cube "$WORK/out/metric_front.png" 1000 400 499.5 499.5
prep '{"view":"isometric","target":[0.30,-0.25,0.10],"lens":50,"distance":2.5,"resolution":300}' "$WORK/out/prep_mp.json"
check prep "$WORK/out/prep_mp.json" isometric 300 perspective 0.30,-0.25,0.10 50 2.5
render_cpu "$WORK/out/metric_persp.png" 300 4; check view "$WORK/out/metric_persp.png" 300

# 8. Source object named BK_Preview_Key fails explicitly and is preserved.
copy_open collision.blend work_collision.blend
expect_error helper_collision '{"view":"front","target":[0,0,0],"ortho_scale":1.0,"resolution":300}' "conflicts with a preview helper"
inspect_scene "$WORK/out/collision_state.json"; check collision "$WORK/out/collision_state.json"

# 9. Source fixtures and disposable copies on disk are unchanged.
(cd "$WORK/fixtures" && sha256sum -c "$WORK/fixtures.sha256")
sha256sum -c "$WORK/copies.sha256"
printf 'checked images:\n'
for f in "$WORK"/out/*.png; do printf '  %s\n' "$f"; done
