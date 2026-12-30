"""Check paired 4A cabinet exports: python3 tests/report.py fast.glb slow.glb [output]."""

import json
import math
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory


def check(out, mode):
    data = json.loads((out / 'report.json').read_text())
    assert data['mode'] == mode and data['part'] == 'Handle' and data['pivot'] == 'Motion.Door'
    assert data['left'] == dict(fps=24, frames=49, duration=2)
    assert data['right'] == dict(fps=30, frames=121, duration=4)
    assert len(data['samples']) == 121
    hinge = [-0.54, 0.492, 0.234]
    # Handle bounds in cabinet.js: x = 0.012, front depth 0.244 to 0.286354 m.
    dx, dz = 0.552, 0.031177
    radius = math.hypot(dx, dz)
    for i, sample in enumerate(data['samples']):
        assert math.isclose(sample['time'], i / 30)
        for side, seconds in [('left', 2), ('right', 4)]:
            pose = sample[side]
            t = min(i / 30, seconds) if mode == 'elapsed' else seconds * i / 120
            assert math.isclose(pose['time'], t) and math.isclose(pose['progress'], t / seconds)
            assert math.dist(pose['pivot'], hinge) < 1e-6, pose
            assert abs(math.dist(pose['center'], pose['pivot']) - radius) < 1e-6, pose
            a = math.radians(95 * t / seconds)
            expected = [hinge[0] + dx * math.cos(a) - dz * math.sin(a), hinge[1],
                        hinge[2] + dx * math.sin(a) + dz * math.cos(a)]
            assert math.dist(pose['center'], expected) < 1e-5, (i, side, pose)

    video = out / 'comparison.mp4'
    stream = json.loads(subprocess.check_output([
        'ffprobe', '-v', 'error', '-show_streams', '-of', 'json', video]))['streams'][0]
    assert stream['codec_name'] == 'h264' and stream['nb_frames'] == '121'
    assert stream['avg_frame_rate'] == '30/1'

    def pixels(path, height, width=300):
        return subprocess.check_output(['ffmpeg', '-v', 'error', '-xerror', '-i', path,
                                        '-vf', f'scale={width}:{height}', '-pix_fmt', 'gray', '-f', 'rawvideo', '-'])

    def panel(raw, row, x):
        # Exclude the labels and the center gutter from each 300 x 125 frame.
        start = row * 300 * 125 + x
        return b''.join(raw[j:j + 149] for j in range(start, start + 300 * 105, 300))

    def changed(a, b):
        return sum(abs(x - y) > 25 for x, y in zip(a, b, strict=True))

    raw = pixels(video, 125)
    assert len(raw) == 121 * 300 * 125
    sheet = pixels(out / 'poses.png', 625)
    for i in range(121):
        matching = min(2 * i, 120) if mode == 'elapsed' else i
        assert changed(panel(raw, i, 0), panel(raw, matching, 151)) < 100, (mode, i)
    for row in range(5):
        i = 30 * row
        if row:
            assert changed(panel(raw, i - 30, 151), panel(raw, i, 151)) > 200, (mode, i)
        for x in [0, 151]:
            assert changed(panel(raw, i, x), panel(sheet, row, x)) < 100, (mode, row, x)

    plot = pixels(out / 'trajectories.png', 650, 1200)
    # At 25% and 75% of the swing the elapsed fast door has a line but no quarter-time dot.
    arc = [(495, 517), (458, 381), (370, 271), (245, 207), (105, 198)]
    for side in [0, 600]:
        for index, (x, y) in enumerate([*arc, (154, 536)]):
            ink = sum(plot[j * 1200 + side + k] < 190
                      for j in range(y - 10, y + 11) for k in range(x - 10, x + 11))
            line_only = side == 0 and mode == 'elapsed' and index in (1, 3)
            assert (30 < ink < 110 if line_only else 110 < ink < 260), (mode, side, x, y, ink)


if __name__ == '__main__':
    fast, slow = map(Path, sys.argv[1:3])
    command = ['node', 'viewer/scripts/clip-report.mjs', fast]
    names = ['--part', 'Handle', '--pivot', 'Motion.Door']
    with TemporaryDirectory() as temp:
        root = Path(sys.argv[3]) if len(sys.argv) > 3 else Path(temp)
        for mode in ['elapsed', 'normalized']:
            out = root / mode
            flags = [] if mode == 'elapsed' else ['--mode', mode]
            subprocess.run([*command, slow, out, *names, *flags], check=True)
            check(out, mode)

        original = {p: p.read_bytes() for p in out.iterdir()}
        bad = Path(temp) / 'bad.glb'
        source = slow.read_bytes()
        for before, after, message in [(b'"bk_frames":121', b'"bk_frames":120', 'clock'),
                                       (b'"animations"', b'"losttracks"', 'Motion'),
                                       (b'"name":"Handle"', b'"name":"Absent"', 'Handle')]:
            assert before in source and len(before) == len(after)
            bad.write_bytes(source.replace(before, after, 1))
            result = subprocess.run([*command, bad, out, *names], capture_output=True, text=True)
            assert result.returncode and message in result.stderr, result.stderr
            assert original == {p: p.read_bytes() for p in out.iterdir()}
