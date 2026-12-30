"""Verify `bk render` and `bk deliver` block unbaked or stale simulations end to end.

Runs on Baku 0.7.5 CPU. Complements tests/physics.py (which exercises `bk sim gate`
itself) by testing the production CLI commands (`bk render`, `bk deliver`) rather than
calling the gate script directly. Also verifies clean static scenes and freshly baked
scenes still pass both commands.
"""

import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory

from character_glb import srun, script_query
from physics import FLOOR, SHEET, STALE, UNBAKED, sim


def cli_result(session, *args):
    import subprocess
    extra = ["--no-start"] if os.environ.pop("_GATE_TEST_NO_START", "") else []
    proc = subprocess.run(
        [os.environ.get("BK", "bk"), "--json", "--session", session, *extra, *args],
        stdout=subprocess.PIPE,
        text=True,
    )
    return json.loads(proc.stdout), proc.returncode


def check_render_and_deliver_block(session, root, label, expected_code):
    render_path = root / f"{label}.png"
    out_pkg = root / f"{label}_pkg"

    # 1. Production `bk render` must refuse and never create the PNG.
    r1, rc1 = cli_result(
        session, "render", "--path", str(render_path),
        "--device", "CPU", "--engine", "CYCLES",
        "--width", "64", "--height", "64", "--samples", "1", "--frame", "8",
    )
    assert rc1 != 0 and not r1["ok"], (label, "CPU render unexpectedly succeeded", r1)
    assert r1["error"]["code"] == expected_code, (label, r1["error"])
    assert not render_path.exists(), (label, "render file created despite block")

    # GPU device branch in render gate must also block (tested via policy device parameter).
    r2, rc2 = cli_result(
        session, "render", "--path", str(render_path),
        "--device", "GPU", "--engine", "CYCLES",
        "--width", "64", "--height", "64", "--samples", "1",
    )
    assert rc2 != 0 and r2["error"]["code"] == expected_code, (label, "GPU render", r2)
    assert not render_path.exists()

    # 2. Production `bk deliver` must refuse to publish the package directory.
    d1, drc1 = cli_result(session, "deliver", str(out_pkg), "--profile", "web")
    assert drc1 != 0 and not d1["ok"], (label, "deliver unexpectedly succeeded", d1)
    assert d1["error"]["code"] == expected_code, (label, d1["error"])
    assert not out_pkg.exists(), (label, "delivery package published despite block")
    assert d1["data"]["published"] is False, (label, d1["data"])
    return render_path, out_pkg


def run():
    with TemporaryDirectory(prefix="bk-render-gate-") as home:
        os.environ.update(BK_HOME=home, BAKU_GPU="0", PYTHONDONTWRITEBYTECODE="1")
        root = Path(home)
        import tempfile, shutil
        deliver_root = Path(tempfile.mkdtemp(prefix="bk-deliver-out-"))

        # A. Static scene without any simulation: render and deliver still work normally.
        srun("gate_static", "session", "reset")
        srun("gate_static", "chair")
        script_query("gate_static", '''
bpy.ops.object.camera_add({location:[2.5, -3.5, 2.2], rotation:[1.1, 0, 0.6]});
C.scene.camera = C.object;
bpy.ops.object.light_add({type:"POINT", location:[1, -2, 3]});
C.object.data.energy = 80;
return true;
''')
        r_ok, rc_ok = cli_result(
            "gate_static", "render", "--path", str(root / "static.png"),
            "--device", "CPU", "--engine", "CYCLES",
            "--width", "64", "--height", "64", "--samples", "1",
        )
        assert rc_ok == 0 and r_ok["ok"], r_ok
        assert (root / "static.png").is_file()
        script_query("gate_static", 'for (const o of Array.from(C.scene.objects)) if (o.type === "CAMERA" || o.type === "LIGHT") D.objects.remove(o, { do_unlink: true }); return true;')
        d_ok, d_rc = cli_result("gate_static", "deliver", str(deliver_root / "static_pkg"), "--profile", "web")
        assert d_rc == 0 and d_ok["ok"], d_ok
        assert (deliver_root / "static_pkg" / "web" / "asset.glb").is_file()
        srun("gate_static", "session", "close")

        # B. Cloth scene: unbaked -> block; bake -> allow; move collider -> stale block; rebake -> allow.
        srun("gate_cloth", "session", "reset")
        script_query("gate_cloth", FLOOR + SHEET)
        sim("gate_cloth", "setup", colliders=[dict(object="Floor")],
            cloth=dict(object="Sheet", pin_vertices=[0, 29], quality=5, gravity_factor=1,
                       sewing=dict(enabled=True, force_max=50), collision=dict(use_collision=True)),
            wind=dict(strength=20, direction=[1, 0, 0], location=[-1, 0, 1]))

        render_png = root / "unbaked.png"
        pkg_unbaked = deliver_root / "pkg_unbaked"
        r_un, rc_un = cli_result(
            "gate_cloth", "render", "--path", str(render_png),
            "--device", "CPU", "--engine", "CYCLES", "--width", "64", "--height", "64", "--samples", "1",
        )
        assert rc_un != 0 and r_un["error"]["code"] == UNBAKED, r_un
        assert not render_png.exists()

        # Production bake gate check on delivery for unbaked simulation.
        d_un, drc_un = cli_result("gate_cloth", "deliver", str(pkg_unbaked), "--profile", "film")
        assert drc_un != 0 and d_un["error"]["code"] == UNBAKED, d_un
        assert not pkg_unbaked.exists() and d_un["data"]["published"] is False

        # Bake: simulation gate now passes (render gate allows). Run CPU render to verify live GPU-less render works.
        sim("gate_cloth", "bake")
        assert sim("gate_cloth", "verify")["valid"]
        baked_png = root / "baked_ok.png"
        r_b, rc_b = cli_result(
            "gate_cloth", "render", "--path", str(baked_png),
            "--device", "CPU", "--engine", "CYCLES", "--width", "64", "--height", "64", "--samples", "1",
        )
        assert rc_b == 0 and r_b["ok"], r_b
        assert baked_png.read_bytes().startswith(b"\x89PNG\r\n\x1a\n")
        # Save sentinel bytes and verify stale render does NOT overwrite an existing image either.
        sentinel = root / "existing.png"
        sentinel.write_bytes(b"sentinel-do-not-overwrite")

        # Make cache stale by moving collider.
        script_query("gate_cloth", 'D.objects.get("Floor").location[0] = 0.35; C.view_layer.update(); return true;')
        verify = sim("gate_cloth", "verify")
        assert not verify["valid"] and verify["issues"][0]["code"] == STALE, verify

        r_st, rc_st = cli_result(
            "gate_cloth", "render", "--path", str(sentinel),
            "--device", "CPU", "--engine", "CYCLES", "--width", "64", "--height", "64", "--samples", "1",
        )
        assert rc_st != 0 and r_st["error"]["code"] == STALE, r_st
        assert sentinel.read_bytes() == b"sentinel-do-not-overwrite", "stale render overwrote existing file"

        pkg_stale = deliver_root / "pkg_stale"
        d_st, drc_st = cli_result("gate_cloth", "deliver", str(pkg_stale), "--profile", "film")
        assert drc_st != 0 and d_st["error"]["code"] == STALE, d_st
        assert not pkg_stale.exists() and d_st["data"]["published"] is False

        # Verify `--no-start` cannot bypass the stale render or delivery gates on a live session.
        sentinel_ns = root / "sentinel_no_start.png"
        sentinel_ns.write_bytes(b"KEEP_ME_NO_START")
        import hashlib
        sha_ns_before = hashlib.sha256(sentinel_ns.read_bytes()).hexdigest()
        os.environ["_GATE_TEST_NO_START"] = "1"
        r_ns, rc_ns = cli_result(
            "gate_cloth", "render", "--path", str(sentinel_ns),
            "--device", "CPU", "--engine", "CYCLES", "--width", "64", "--height", "64", "--samples", "1",
        )
        os.environ.pop("_GATE_TEST_NO_START", None)
        assert rc_ns != 0 and r_ns["error"]["code"] == STALE, ("--no-start bypassed stale render gate", r_ns)
        assert hashlib.sha256(sentinel_ns.read_bytes()).hexdigest() == sha_ns_before

        # Unbaked + --no-start must also block on CPU and GPU device requests.
        srun("gate_unbaked_ns", "session", "reset")
        script_query("gate_unbaked_ns", (FLOOR + SHEET).replace("return true;", "return true;"))
        sim("gate_unbaked_ns", "setup", colliders=[dict(object="Floor")],
            cloth=dict(object="Sheet", pin_vertices=[0, 29], quality=5, gravity_factor=1))
        for dev in ("CPU", "GPU"):
            os.environ["_GATE_TEST_NO_START"] = "1"
            r_u, rc_u = cli_result(
                "gate_unbaked_ns", "render", "--path", str(root / f"unbaked_ns_{dev}.png"),
                "--device", dev, "--engine", "CYCLES", "--width", "64", "--height", "64", "--samples", "1",
            )
            os.environ.pop("_GATE_TEST_NO_START", None)
            assert rc_u != 0 and r_u["error"]["code"] == UNBAKED, ("unbaked --no-start", dev, r_u)
            assert not (root / f"unbaked_ns_{dev}.png").exists()
        # `deliver --profile web` blocked too, not only film.
        d_web, drc_web = cli_result("gate_unbaked_ns", "deliver", str(deliver_root / "unbaked_web_pkg"), "--profile", "web")
        assert drc_web != 0 and d_web["error"]["code"] == UNBAKED and not (deliver_root / "unbaked_web_pkg").exists()
        srun("gate_unbaked_ns", "session", "close")

        # Rebake clears stale state and re-allows render.
        sim("gate_cloth", "bake")
        assert sim("gate_cloth", "verify")["valid"]
        r_re, rc_re = cli_result(
            "gate_cloth", "render", "--path", str(root / "rebaked.png"),
            "--device", "CPU", "--engine", "CYCLES", "--width", "64", "--height", "64", "--samples", "1",
        )
        assert rc_re == 0 and r_re["ok"], r_re
        srun("gate_cloth", "session", "close")

        print("render/deliver gate checks passed (static pass, unbaked block, --no-start unbaked/stale block, GPU/web block, overwrite protection, rebake pass)")


if __name__ == "__main__":
    run()
