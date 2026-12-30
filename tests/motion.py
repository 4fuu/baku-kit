"""Exercise editable motion and baked playback with the pinned Baku runtime."""

import json
import math
import os
from pathlib import Path
from tempfile import TemporaryDirectory

from workflow import run


def poses():
    result = run('script', '-', script='''
        const scene = C.scene;
        const positions = [1, 8, 16, 31].map(frame => {
            scene.frame_set(frame);
            return ['door', 'handle', 'drawer'].map(name =>
                Array.from(D.objects.get('BK_Geometry_' + name).matrix_world.translation));
        });
        scene.frame_set(1);
        return [scene.render.fps, scene.frame_start, scene.frame_end, positions];
    ''')['data']['result']
    assert result[:3] == [30, 1, 31], result
    for frame, (door, handle, drawer) in zip((1, 8, 16, 31), result[3]):
        angle = math.radians(-6 * min(frame - 1, 31 - frame))
        expected = [math.cos(angle) - 1, math.sin(angle), 0]
        assert math.dist(door, expected) < 1e-5, (frame, door)
        assert math.dist(handle, expected) < 1e-5, (frame, handle)
        assert math.dist(drawer, [0, -(frame - 1) / 60, 0]) < 1e-5, (frame, drawer)


def workflow(root):
    run('session', 'reset')
    for name in ('door', 'handle', 'drawer'):
        run('geometry', 'rounded_box', name, '{"size":[0.4,0.1,0.5],"radius":0.01}')
    clip = {'fps': 30, 'frames': 31, 'tracks': [
        {'part': 'BK_Geometry_door_Root', 'kind': 'hinge', 'axis': 'Z', 'pivot': [-1, 0, 0],
         'limits': [-95, 0], 'keys': [[1, 0], [16, -90], [31, 0]],
         'followers': ['BK_Geometry_handle_Root']},
        {'part': 'BK_Geometry_drawer_Root', 'kind': 'rail', 'axis': 'Y',
         'limits': [-0.5, 0], 'keys': [[1, 0], [31, -0.5]]},
    ]}
    result = run('motion', json.dumps(clip))['data']
    clip['tracks'][0]['keys'][1][1] = -100
    run('motion', json.dumps(clip), error='INVALID_MOTION')
    assert run('history')['data']['sequence'] == result['sequence']
    run('session', 'save', root / 'motion.blend')
    run('session', 'close')
    run('session', 'open', root / 'motion.blend')
    poses()
    path = root / 'motion.glb'
    run('export', path)
    original = path.read_bytes()
    run('script', '-', script='C.scene.frame_start=2; C.scene.frame_end=32;')
    run('export', path, error='SCRIPT_ERROR')
    assert path.read_bytes() == original
    run('script', '-', script='C.scene.frame_start=1; C.scene.frame_end=31;')
    name = result['result']['tracks'][0]['name']
    run('script', '-', script=f'D.objects.get({json.dumps(name)}).animation_data.action = null;')
    run('export', path, error='EXPORT_FAILED')
    run('script', '-', script='delete C.scene["bk_tracks"];')
    run('export', path, error='SCRIPT_ERROR')
    assert path.read_bytes() == original
    run('session', 'reset')
    run('sync')
    run('import', path)
    poses()


if __name__ == '__main__':
    with TemporaryDirectory(prefix='bk-') as home:
        os.environ.update(BK_HOME=home, BAKU_GPU='0')
        try:
            workflow(Path(home))
        finally:
            run('session', 'close')
