"""Run the skeleton and control checks against Baku 0.7.5."""

import copy
import json
import math
import os
from pathlib import Path
from tempfile import TemporaryDirectory
from time import monotonic

from character_glb import FIXTURE, script_query, srun

SESSION = 'rigging'


def run(*args, **kwargs):
    return srun(SESSION, *args, **kwargs)['data']


def rig(action, **options):
    data = run('rig', action, json.dumps(options))
    return data.get('result', data)


def inspect():
    return rig('inspect')['armatures'][0]


def reject(action, **options):
    before = rig('inspect')
    seq = run('history')['sequence']
    srun(SESSION, 'rig', action, json.dumps(options), error='INVALID_RIG')
    assert run('history')['sequence'] == seq and rig('inspect') == before


def reopen(path):
    run('session', 'save', path)
    run('session', 'close')
    run('session', 'open', path)


def bones():
    return {b['name']: b for b in inspect()['bones']}


def skeleton(root):
    created = rig('template')
    assert created['bk_id'].startswith('baku-kit/rig/v1/')
    tree = bones()
    assert len(tree) == 12
    errors = []
    for name in ('shoulder', 'upper_arm', 'forearm', 'hand', 'index', 'middle'):
        left, right = tree[name + '.L'], tree[name + '.R']
        assert right['parent'] == (left['parent'].replace('.L', '.R') if left['parent'] else None)
        errors.append(abs(left['length'] - right['length']))
        for key in ('head', 'tail'):
            x, y, z = left[key]
            assert x > 0
            errors.append(math.dist([-x, y, z], right[key]))
        for i in range(3):
            for j in range(3):
                sign = -1 if (i == 0) != (j == 0) else 1
                assert abs(left['matrix_local'][i][j] * sign - right['matrix_local'][i][j]) < 1e-5
    assert max(errors) < 1e-5
    print('mirror max m:', max(errors))
    reject('edit_bones', joints={'shoulder.L': {'parent': 'hand.L'}})
    reject('edit_bones', renames={'hand.R': 'hand.L'})
    reject('edit_bones', joints={'hand.R': {'head': tree['hand.R']['tail']}})
    head, tail = [-0.88, 0.03, 1.39], [-1.01, 0.08, 1.42]
    rig('edit_bones', rig=created['bk_id'], renames={'middle.R': 'ring.R'},
        joints={'middle.R': {'head': head}}, rest_pose={'middle.R': {'tail': tail, 'roll': 0.37}})
    reopen(root / 'edit.blend')
    edited = bones()
    assert 'middle.R' not in edited
    ring = edited['ring.R']
    assert math.dist(head, ring['head']) < 1e-5 and math.dist(tail, ring['tail']) < 1e-5
    assert abs(math.dist(head, tail) - ring['length']) < 1e-5 and abs(ring['roll'] - 0.37) < 1e-5
    assert ring['matrix_local'] != tree['middle.R']['matrix_local']
    assert math.dist(head, [row[3] for row in ring['matrix_local'][:3]]) < 1e-5


def wrist():
    return rig('measure', bones=['hand.L'], frames=[7])['frames'][0]['bones'][0]


def check_no_jump(a, b):
    position = max(math.dist(a[k], b[k]) for k in ('head', 'tail'))
    # Relative rotation via the skew part and trace, stable near zero.
    columns = [list(zip(*(row[:3] for row in pose['world'][:3]))) for pose in (a, b)]
    rel = [[sum(x*y for x, y in zip(u, v)) / (math.hypot(*u) * math.hypot(*v))
            for v in columns[1]] for u in columns[0]]
    skew = math.hypot(*(rel[i][i-1] - rel[i-1][i] for i in range(3)))
    rotation = math.degrees(math.atan2(skew, sum(rel[i][i] for i in range(3)) - 1))
    assert position < 1e-4 and rotation < 0.01, (position, rotation)
    return position, rotation


def switches(root):
    script_query(SESSION, '''
        const pb = D.objects.get('ArmRig').pose.bones.get('hand.L');
        pb.rotation_mode = 'XYZ'; pb.rotation_euler = [0.31,-0.22,0.18];
        C.view_layer.update(); return true;
    ''')
    initial = wrist()
    rig('ik_fk', mode='ik', frame=7)
    check_no_jump(initial, wrist())
    pos = [0.62, -0.15, 1.53]
    rig('ik_fk', mode='ik', target_location=pos)
    moved = wrist()
    assert math.dist(moved['head'], pos) < 1e-4 and math.dist(initial['head'], pos) > 0.1
    offset, rotated = copy.deepcopy(moved), copy.deepcopy(moved)
    offset['tail'][0] += 0.002
    c, s = math.cos(math.radians(0.2)), math.sin(math.radians(0.2))
    for row in rotated['world'][:3]:
        row[0], row[1] = c*row[0] - s*row[1], s*row[0] + c*row[1]
    for bad in (offset, rotated):
        try:
            check_no_jump(moved, bad)
        except AssertionError:
            continue
        raise AssertionError('jump checker accepted a bad wrist')
    for cycle in range(3):
        errors = []
        for previous, mode in [('ik', 'fk'), ('fk', 'ik')]:
            before = wrist()
            if cycle == 0:
                reopen(root / f'{previous}.blend')
                assert inspect()['ik_state'][0]['mode'] == previous
                print(previous, 'reopen m/deg:', check_no_jump(before, wrist()))
            change = rig('ik_fk', mode='toggle' if cycle == 1 else mode)
            assert (change['previous'], change['mode']) == (previous, mode)
            assert change['position_error'] < 1e-4 and change['rotation_error_deg'] < 0.01
            after = wrist()
            errors.append(check_no_jump(before, after))
            check_no_jump(moved, after)
        print('cycle', cycle + 1, 'max m/deg:', tuple(map(max, zip(*errors))))


def grip_samples():
    raw = script_query(SESSION, '''
        const ctrl = D.objects.get('GripControl'), arm = D.objects.get('ArmRig');
        return [-3,0,0.25,0.5,0.75,1,5].map(g => {
            ctrl['grip'] = g; ctrl.update_tag(); C.view_layer.update();
            const pose = arm.evaluated_get(C.evaluated_depsgraph_get()).pose.bones;
            const cols = n => [1,2].map(j => [0,1,2].map(i => pose.get(n).matrix[i][j]));
            return [g, cols('hand.L'), cols('pointer.L'), cols('middle.L')];
        });
    ''')
    angles = {}
    for g, (y, z), *fingers in raw:
        # Both fingers share the hand's rest axes. Project their posed Y onto the hand's YZ plane.
        angles[g] = [math.atan2(sum(a*b for a, b in zip(v, z)), sum(a*b for a, b in zip(v, y)))
                     for v, _ in fingers]
        for a, hi in zip(angles[g], (75, 90)):
            assert abs(math.degrees(a) - hi * min(1, max(0, g))) < 0.05, (g, a)
    return angles


def controls(root):
    reject('grip_driver', limits_deg=[80, 10])
    reject('grip_driver', rig='Missing')
    report = rig('grip_driver')
    script_query(SESSION, '''
        const ob = D.objects.get('ArmRig'), pb = ob.pose.bones.get('index.R');
        const c = pb.constraints.new('COPY_ROTATION'); c.target = ob; c.subtarget = 'index.L';
        const d = pb.driver_add('location',0).driver, v = d.variables.new();
        v.type = 'TRANSFORMS'; v.targets[0].id = ob; v.targets[0].bone_target = 'index.L';
        d.expression = '0'; return true;
    ''')
    rig('edit_bones', renames={'index.L': 'pointer.L'})
    before = grip_samples()
    reopen(root / 'grip.blend')
    state = inspect()
    pose = {b['name']: b for b in state['pose']}
    assert pose['index.R']['constraints'][0]['subtarget'] == 'pointer.L'
    drivers = {d['path']: d for d in state['drivers']}
    assert drivers['pose.bones["index.R"].location']['variables'][0]['targets'][0]['bone'] == 'pointer.L'
    for name, hi in [('pointer.L', 75), ('middle.L', 90)]:
        driver = drivers[f'pose.bones["{name}"].rotation_euler']
        assert driver['type'] == 'SCRIPTED' and driver['variables'][0]['targets'][0]['id'] == 'GripControl'
        limit = pose[name]['constraints'][0]
        assert limit['type'] == 'LIMIT_ROTATION' and limit['owner_space'] == 'LOCAL'
        assert math.dist(limit['limits'][0], [0, math.radians(hi)]) < 1e-5
    after = grip_samples()
    for sample in report['samples']:
        assert math.dist(sample['angles_deg'], list(map(math.degrees, after[sample['grip']]))) < 0.05
    error = max(math.dist(before[g], after[g]) for g in before)
    assert error < 1e-4
    print('grip degrees:', {g: list(map(math.degrees, a)) for g, a in after.items()}, 'reopen rad:', error)
    rig('template', target='ArmRig', bones=[
        {'name': f'{name}.L', 'parent': 'hand.L', 'head': [0.86, y, 1.35], 'tail': [0.93, y, 1.35], 'roll': 0.24}
        for name, y in [('extra', 0.04), ('little', 0.05)]])
    assert abs(bones()['little.R']['roll'] + 0.24) < 1e-5
    overdrive = rig('grip_driver', grip_object='RightGrip', fingers=['extra.R', 'little.R'],
                    axis='Z', gain=1.5, value=1, limits_deg=[0, 60], finger_limits={'little.R': [0, 40]})
    assert math.dist(overdrive['samples'][-1]['angles_deg'], [60, 40]) < 0.05
    raw = script_query(SESSION, '''
        const pose = D.objects.get('ArmRig').evaluated_get(C.evaluated_depsgraph_get()).pose.bones;
        return ['extra.R','little.R'].map(n => pose.get(n).rotation_euler[2]);
    ''')
    assert math.dist(list(map(math.degrees, raw)), [90, 60]) < 0.05


if __name__ == '__main__':
    start = monotonic()
    with TemporaryDirectory() as home:
        os.environ.update(BK_HOME=home, BAKU_GPU='0')
        try:
            run('session', 'reset')
            skeleton(Path(home))
            switches(Path(home))
            controls(Path(home))
            run('session', 'reset')
            run('sync')
            run('run', FIXTURE)
            rig('edit_bones', renames={'forearm.L': 'lower.L'})
            assert script_query(SESSION, '''
                const groups = D.objects.get('SynthBody').vertex_groups;
                return !!groups.get('lower.L') && !groups.get('forearm.L') &&
                    JSON.parse(C.scene['bk_bones']).some(b => b.name === 'hand.L' && b.parent === 'lower.L');
            ''')
        finally:
            run('session', 'close')
    print(f'rigging passed in {monotonic() - start:.2f}s')
