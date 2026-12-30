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
    for name in ['poses.png', 'trajectories.png']:
        subprocess.run(['ffmpeg', '-v', 'error', '-xerror', '-i', out / name, '-f', 'null', '-'], check=True)
    # Ignore labels and compare the rendered geometry at one second in each half.
    raw = subprocess.check_output(['ffmpeg', '-v', 'error', '-ss', '1', '-i', video, '-frames:v', '1',
                                   '-vf', 'crop=1200:420:0:0,scale=300:105', '-pix_fmt', 'gray', '-f', 'rawvideo', '-'])
    changed = sum(abs(raw[i] - raw[i + 151]) > 25 for i in range(len(raw)) if i % 300 < 149)
    assert changed > 200 if mode == 'elapsed' else changed < 100, changed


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
