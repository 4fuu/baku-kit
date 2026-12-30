"""Build the same cabinet opening at two speeds in isolated Baku scenes."""

import argparse
import json
import math
import os
from pathlib import Path
import struct
from tempfile import TemporaryDirectory

from workflow import run


def check_clip(path, fps, frames):
    glb = path.read_bytes()
    size = struct.unpack_from('<I', glb, 12)[0]
    doc = json.loads(glb[20:20 + size])
    assert doc['scenes'][doc['scene']]['extras'] == {'bk_fps': fps, 'bk_frames': frames}
    animation, = doc['animations']
    channel, = animation['channels']
    rig = doc['nodes'][channel['target']['node']]
    assert rig['name'] == 'Motion.Door' and channel['target']['path'] == 'rotation'
    assert {doc['nodes'][i]['name'] for i in rig['children']} == {'Door', 'Handle'}

    def samples(key, fmt):
        sampler = animation['samplers'][channel['sampler']]
        accessor = doc['accessors'][sampler[key]]
        view = doc['bufferViews'][accessor['bufferView']]
        offset = 28 + size + view.get('byteOffset', 0) + accessor.get('byteOffset', 0)
        return list(struct.iter_unpack(fmt, glb[offset:offset + accessor['count'] * struct.calcsize(fmt)]))

    times = samples('input', '<f')
    assert times[0] == (0,) and times[-1] == ((frames - 1) / fps,)
    for (time,), rotation in zip(times, samples('output', '<4f'), strict=True):
        half_angle = math.radians(-95) * time / times[-1][0] / 2
        expected = (0, math.sin(half_angle), 0, math.cos(half_angle))
        assert math.dist(rotation, expected) < 1e-5, (time, rotation, expected)


def build_clips(output):
    examples = Path(__file__).resolve().parents[1] / 'examples'
    door = json.loads((examples / 'cabinet-motion.json').read_text())['tracks'][0]
    for name, fps, frames in [('fast', 24, 49), ('slow', 30, 121)]:
        door['keys'] = [[1, 0], [frames, -95]]
        session = ('--session', name)
        run(*session, 'session', 'reset')
        try:
            run(*session, 'run', examples / 'cabinet.js')
            run(*session, 'motion', json.dumps({'fps': fps, 'frames': frames, 'tracks': [door]}))
            path = output / f'{name}.glb'
            run(*session, 'export', path)
            check_clip(path, fps, frames)
        finally:
            run(*session, 'session', 'close')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, help='Keep fast.glb and slow.glb in a new directory')
    args = parser.parse_args()
    with TemporaryDirectory(prefix='bk-') as home:
        os.environ.update(BK_HOME=home, BAKU_GPU='0')
        output = args.output or Path(home) / 'clips'
        output.mkdir(parents=True)
        build_clips(output.resolve())
