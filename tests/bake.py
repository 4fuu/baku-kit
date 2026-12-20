"""Exercise bk bake against the reference PNG from each Baku script suite."""

import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def check(work, blend, report, reference):
    home = work / "home"
    env = dict(os.environ, BK_HOME=str(home), BAKU_RUNTIME_DIR=str(home / "runtime"))

    def bk(*args, success=True):
        p = subprocess.run([env["BK"], "--json", *args], env=env, capture_output=True, text=True)
        assert (p.returncode == 0) == success, (p.stdout, p.stderr)
        return json.loads(p.stdout)

    params = json.loads(report.read_text())["params"]
    del params["output"]
    package = work / "map"
    original = blend.read_bytes()
    bk("session", "open", blend)
    try:
        args = ["bake", package, "--params", json.dumps(params)]
        data = bk(*args)["data"]
        assert bk(*args, success=False)["error"]["code"] == "OUTPUT_EXISTS"
        bk("bake", work / "failed", "--params", json.dumps(dict(params, target_uv="missing")), success=False)
        assert not (work / "failed").exists()
        assert blend.read_bytes() == original
        assert json.loads((package / "bake.json").read_text()) == data
        assert (package / data["artifact"]["path"]).read_bytes() == reference.read_bytes()
        for key in ("artifact", "freeze"):
            record = data[key]
            content = (package / record["path"]).read_bytes()
            assert hashlib.sha256(content).hexdigest() == record["sha256"]
            assert len(content) == record["bytes"]
        assert str(work) not in json.dumps(data["bake"])
    finally:
        bk("session", "close")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="b.") as directory:
        check(Path(directory), *map(Path, sys.argv[1:]))
