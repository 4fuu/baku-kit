"""Exercise clip edits in Baku and sample the exported tracks independently."""

from copy import deepcopy
from itertools import groupby
import json
import math
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
from time import monotonic

from character_glb import FIXTURE, REPO, script_query, srun
from glb_oracle import ClipSampler, blender_vec_to_gltf, load_glb, slerp

SRC, DST = 'src_walk', 'tgt_walk'


def clip(action, session=SRC, error=None, **options):
    result = srun(session, 'clip', action, '-', error=error, script=json.dumps(options))
    if error:
        assert result['exit_code'] == 2
        return
    data = result['data']
    return data.get('result', data)


def quat(sample, bone):
    return sample['bones'][bone]['rotation_quaternion']


def angle(a, b):
    cosine = abs(sum(x*y for x, y in zip(a, b))) / (math.hypot(*a)*math.hypot(*b))
    return math.degrees(2*math.acos(min(1, cosine)))


def delta(a, b):
    return [x-y for x, y in zip(a, b)]


def distance(samples, expected):
    d = math.dist(samples[0]['rig_location'], samples[-1]['rig_location'])
    assert abs(d-expected) < .001, (d, expected)
    return d


def seam(samples):
    jump = speed = rotation = 0
    for name in samples[0]['bones']:
        rotation = max(rotation, angle(quat(samples[0], name), quat(samples[-1], name)))
        for point in ['head', 'tail']:
            points = [delta(s['bones'][name][point], s['rig_location']) for s in samples]
            jump = max(jump, math.dist(points[0], points[-1]))
            speed = max(speed, math.dist(delta(points[1], points[0]), delta(points[-1], points[-2])))
    assert jump < .001 and rotation < .5 and speed < .01, (jump, rotation, speed)
    return jump, rotation, speed


def rejects(check, *args):
    try:
        check(*args)
    except AssertionError:
        return
    raise AssertionError(f'{check.__name__} accepted a corrupt sample')


def excursion(points):
    return max(math.dist(p[:2], points[0][:2]) for p in points)


def check_contact(report, points):
    z = [p[2] for p in points]
    contact = []
    for i, row in enumerate(report['frames_data']):
        left, right = max(0, i-1), min(len(z)-1, i+1)
        vz = (z[right]-z[left])*24/(right-left)
        assert math.dist(row['pos'], points[i]) < 1e-4 and abs(row['vz']-vz) < 1e-4
        contact.append(z[i]-min(z) <= .03 and abs(vz) <= .15)
        assert row['contact'] == contact[-1]
    spans = [list(g) for hit, g in groupby(range(len(points)), key=contact.__getitem__) if hit]
    spans = [s for s in spans if len(s) >= 2]
    assert len(spans) == len(report['intervals'])
    for span, interval in zip(spans, report['intervals']):
        assert (span[0]+1, span[-1]+1) == (interval['start_frame'], interval['end_frame'])
        xy = [points[i][:2] for i in span]
        assert abs(excursion(xy)-interval['max_excursion_m']) < 1e-4
        assert abs(math.dist(xy[0], xy[-1])-interval['net_drift_m']) < 1e-4
        assert abs(sum(map(math.dist, xy, xy[1:]))-interval['path_length_m']) < 1e-4


def original(root):
    tails = script_query(SRC, '''
        const points = {"foot.L":[], "foot.R":[]};
        for (let f=1; f<=25; f++) {
            C.scene.frame_set(f);
            C.view_layer.update();
            const ev = D.objects.get("SynthRig").evaluated_get(C.evaluated_depsgraph_get());
            const m = ev.matrix_world;
            for (const name of Object.keys(points)) {
                const p = ev.pose.bones.get(name).tail;
                points[name].push([0,1,2].map(i=>m[i][0]*p[0]+m[i][1]*p[1]+m[i][2]*p[2]+m[i][3]));
            }
        }
        C.scene.frame_set(8);
        return points;''')
    seq = srun(SRC, 'history')['data']['sequence']
    for _ in range(2):
        info = clip('inspect')
        assert info['frame_current'] == 8 and info['active_clip'] == 'Walk'
        assert abs(info['clips'][0]['root_motion']['travel_distance']-.8) < 1e-5
        data = clip('measure')
        slide = clip('foot_slide')
    assert srun(SRC, 'history')['data']['sequence'] == seq
    assert clip('inspect')['frame_current'] == 8
    assert data['sequence'] == slide['sequence'] == info['sequence'] == seq
    assert len(data['samples']) == 25 and len(data['samples'][0]['bones']) == 20
    d = distance(data['samples'], .8)
    assert not slide['passed'] and slide['max_slide_m'] > .05
    srun(SRC, 'export', root/'fast.glb')
    sampler = ClipSampler(*load_glb(root/'fast.glb'), clip_name='Walk')
    head = clip('foot_slide', point='head')
    for name, foot in head['feet'].items():
        points = []
        for i in range(25):
            x, y, z = sampler.node_positions(i/24)[name]
            points.append([x, -z, y])
        check_contact(foot, points)
        check_contact(slide['feet'][name], tails[name])
    print('Walk distance, slide', d, slide['max_slide_m'])
    return data


def edit_curves(root, data):
    arm = dict(space='bone', name='forearm.L', channel='rotation_euler')
    op = dict(arm, op='insert_key', frame=3, value=.6)
    seq = srun(SRC, 'history')['data']['sequence']
    for bad in [dict(name='nope'), dict(index=-1), dict(frame=26), dict(value='bad'),
                dict(op='move_key', frame=4, new_frame=7)]:
        clip('curves', ops=[op, op | bad], error='INVALID_CLIP')
    clip('blend', into_clip='Wave', weight=1.5, error='INVALID_CLIP')
    clip('trim', start_frame=4, end_frame=4, error='INVALID_CLIP')
    clip('measure', clip='absent', error='INVALID_CLIP')
    assert srun(SRC, 'history')['data']['sequence'] == seq
    assert clip('measure', frames=[3])['samples'][0] == data['samples'][2]
    edits = [dict(arm, op='set_keys', keys=[[1, 0], [15, .2], [25, 0]]), op,
             dict(arm, op='move_key', frame=3, new_frame=9, value=.8),
             dict(arm, op='delete_key', frame=15),
             dict(space='shape_key', name='Smile', op='set_keys', keys=[[9, .93]]),
             dict(space='object', name='GazeTarget', channel='location', op='insert_key', frame=9, value=.2)]
    assert clip('curves', ops=edits)['applied_ops'] == len(edits)
    measured = clip('measure')['samples']
    assert abs(measured[8]['shape_keys']['Smile']-.93) < 1e-5
    assert abs(measured[8]['aux_locations'][0][0]-.2) < 1e-5
    srun(SRC, 'export', root/'edited.glb')
    sampler = ClipSampler(*load_glb(root/'edited.glb'), clip_name='Walk')
    err = glb_err = 0
    for i, s in enumerate(measured):
        w, x, _, _ = quat(s, 'forearm.L')
        err = max(err, abs(2*math.atan2(x, w)-min(i*.1, (24-i)*.05)))
        assert math.dist(s['bones']['thigh.L']['tail'], data['samples'][i]['bones']['thigh.L']['tail']) < 1e-6
        m = sampler.node_world_matrix(i/24, 'hand.L')
        glb_err = max(glb_err, math.dist([row[3] for row in m[:3]], blender_vec_to_gltf(s['bones']['hand.L']['head'])))
    assert max(err, glb_err) < 1e-4, (err, glb_err)
    print('curve radians, GLB metres', err, glb_err)
    return measured


def cycles(root, walk):
    clip('trim', start_frame=4, end_frame=20, new_frames=33, target_name='Short', activate=False)
    assert clip('inspect')['frame_end'] == 25
    short = clip('measure', clip='Short')['samples']
    err = max(math.dist(a['bones'][n]['tail'], b['bones'][n]['tail'])
              for a, b in zip(short[::2], walk[3:20]) for n in a['bones'])
    assert err < 1e-3, err
    rejects(seam, short)
    result = clip('loop', clip='Short', cycles=2, blend_frames=8)
    assert result['boundary']['pose_jump_m'] < .001
    repeated = clip('measure', check_loop=True)['samples']
    assert len(repeated) == 65
    print('trim, seam m/deg/m per frame', err, seam(repeated[:33]), seam(repeated[32:]))
    distance(repeated, 2*.8*16/24)
    bad = deepcopy(repeated)
    bad[-1]['bones']['foot.L']['tail'][0] += .05
    rejects(seam, bad)
    bad[-1]['rig_location'][1] += .1
    rejects(distance, bad, 2*.8*16/24)
    clip('loop', clip='Walk', root_motion='in_place', target_name='Stationary')
    fixed = clip('measure')['samples']
    distance(fixed, 0)
    seam(fixed)
    srun(SRC, 'export', root/'loops.glb')
    clip('curves', clip='Walk', target_name='SlowWalk', ops=[dict(op='retime', target_frames=49)])
    slow = clip('measure', step=2)['samples']
    assert abs(distance(slow, .8)/slow[-1]['time']-.4) < 1e-5
    assert max(math.dist(a['bones']['foot.L']['tail'], b['bones']['foot.L']['tail'])
               for a, b in zip(slow, walk)) < 1e-4


def blends(walk):
    name = 'upper_arm.R'
    wave = clip('measure', clip='Wave')['samples']
    assert angle(quat(walk[6], name), quat(wave[4], name)) > 45
    for weight in [0, 1, .5, None]:
        opts = dict(weight=weight) if weight is not None else dict(weight_keys=[[1, 0], [25, 1]])
        clip('blend', clip='Walk', into_clip='Wave', target_name='Mix'+str(weight), **opts)
        mixed = clip('measure', step=3)['samples']
        err = 0
        for i, (a, b, s) in enumerate(zip(walk[::3], wave[::2], mixed)):
            w = i/8 if weight is None else weight
            expected = slerp(quat(a, name), quat(b, name), w)
            err = max(err, angle(quat(s, name), expected))
            assert abs(s['rig_location'][1]-a['rig_location'][1]*(1-w)) < 1e-5
            if weight in (0, 1):
                ref = b if weight else a
                assert max(math.dist(s['bones'][n]['tail'], ref['bones'][n]['tail']) for n in s['bones']) < .001
        assert err < 1, err
        print('blend', weight, 'degrees', err)


def poses():
    jump = [(0, -.6), (.25, .1), (.5, .35), (.75, -.45)]
    clip('block_poses', clip='Walk', target_name='Jump', poses=[
        dict(time=t, bones={'thigh.L': dict(rotation_euler=[a, 0, 0])}) for t, a in jump])
    samples = clip('measure', step=6)['samples']
    assert [s['time'] for s in samples] == [t for t, _ in jump]
    for s, (_, a) in zip(samples, jump):
        assert angle(quat(s, 'thigh.L'), [math.cos(a/2), math.sin(a/2), 0, 0]) < .001
    assert excursion([[0, 0], [.1, 0], [0, 0]]) == .1
    for drift in [0, .12]:
        keys = []
        for i in range(17):
            y = -.01*i
            lift = .08*math.sin(math.pi*max(0, i-9)/8)
            dy, down = drift*min(1, i/7)-y, .7-lift
            half = math.acos(math.hypot(dy, down)/.78)
            hip = math.atan2(dy, down)-half
            angles = {'thigh.L': hip, 'shin.L': 2*half, 'foot.L': -hip-2*half}
            keys.append(dict(frame=i+1, rig_location=[0, y, 0], bones={
                n: dict(rotation_euler=[a, 0, 0]) for n, a in angles.items()}))
        clip('block_poses', poses=keys)
        slide = clip('foot_slide', feet=['foot.L'], ground_z=.11)
        assert slide['passed'] == (drift == 0) and abs(slide['max_slide_m']-drift) < .005, slide
        print('injected, detected', drift, slide['max_slide_m'])
    assert clip('foot_slide', feet=['foot.L'], threshold_m=.13)['passed']
    assert not clip('foot_slide', feet=['foot.L'], ground_z=-1)['passed']


def retarget(root, data):
    script_query(DST, '''D.objects.get("SynthRigB").data.bones.get("thigh.L").name="LeftLeg";
        C.scene["bk_body_bones"]=C.scene["bk_body_bones"].replace("thigh.L","LeftLeg"); return true;''')
    rest = clip('inspect', DST)['bones']
    mapping = {n: n for n in data['samples'][0]['bones']}
    mapping['thigh.L'] = 'LeftLeg'
    result = clip('retarget', DST, target='SynthRigB', clip_data=data, bone_map=mapping)
    assert clip('inspect', DST)['bones'] == rest
    target = clip('measure', DST)['samples']
    scale = distance(target, 1)/distance(data['samples'], .8)
    assert abs(scale-1.25) < .001 and abs(result['scale_factor']-scale) < .001
    err = max(angle(quat(a, src), quat(b, dst)) for a, b in zip(data['samples'], target) for src, dst in mapping.items())
    assert err < .001, err
    print('retarget scale, max degrees, slide', scale, err, clip('foot_slide', DST)['max_slide_m'])
    assert clip('curves', DST, ops=[dict(op='retime', factor=2)])['duration'] == 2
    slow = clip('measure', DST)['samples']
    assert len(slow) == 49 and abs(distance(slow, 1)/slow[-1]['time']-.5) < 1e-4
    srun(DST, 'export', root/'slow.glb')
    doc, binary = load_glb(root/'slow.glb')
    extras = doc['scenes'][doc['scene']]['extras']
    assert extras['bk_active_clip'] == 'RetargetWalk' and extras['bk_frames'] == 49, extras['bk_active_clip']
    sampler = ClipSampler(doc, binary, clip_name='RetargetWalk')
    for s in slow:
        assert math.dist(sampler.node_positions(s['time'])['foot.L'], blender_vec_to_gltf(s['bones']['foot.L']['head'])) < 1e-4


def same_scene(walk):
    script_query(SRC, '''const twin = D.objects.new("Twin", D.objects.get("SynthRig").data);
        C.scene.collection.objects.link(twin); C.view_layer.update(); return twin.name;''')
    clip('inspect', error='AMBIGUOUS_TARGET')
    result = clip('retarget', source='SynthRig', target='Twin', source_clip='Walk', name='TwinWalk', scale_factor=.75)
    assert result['bone_map']['thigh.L'] == 'thigh.L'
    twin = clip('measure', rig='Twin')['samples']
    distance(twin, .6)
    assert max(angle(quat(a, 'thigh.L'), quat(b, 'thigh.L')) for a, b in zip(twin, walk)) < .001


def compare(root, mode):
    start = monotonic()
    out = root/mode
    subprocess.run(['node', REPO/'viewer/scripts/clip-report.mjs', root/'fast.glb', root/'slow.glb', out,
                    '--part', 'foot.L', '--pivot', 'hips', '--mode', mode], check=True)
    samples = json.loads((out/'report.json').read_text())['samples']
    assert len(samples) == 61 and samples[30]['time'] == 1
    for side, progress in [('left', 1 if mode == 'elapsed' else .5), ('right', .5)]:
        assert samples[30][side]['progress'] == progress
        assert math.dist(samples[0][side]['center'], samples[-1][side]['center']) > .5
    for file in ['poses.png', 'trajectories.png', 'comparison.mp4']:
        stream = json.loads(subprocess.check_output(['ffprobe', '-v', 'error', '-show_streams', '-of', 'json', out/file]))['streams'][0]
        assert stream['width'] > 0 and stream['height'] > 0
        if file.endswith('.mp4'):
            assert int(stream['nb_frames']) == 61 and abs(float(stream['duration'])-61/30) < .001
    print(mode, 'report seconds', monotonic()-start)


if __name__ == '__main__':
    start = monotonic()
    with TemporaryDirectory() as home:
        os.environ['BK_HOME'] = home
        root = Path(home)
        try:
            for session in (SRC, DST):
                srun(session, 'session', 'reset')
                args = ['--set', 'leg_scale=1.25', '--set', 'name_suffix=B'] if session == DST else []
                srun(session, 'run', FIXTURE, *args)
            data = original(root)
            walk = edit_curves(root, data)
            cycles(root, walk)
            blends(walk)
            poses()
            retarget(root, data)
            same_scene(walk)
        finally:
            for session in (SRC, DST):
                srun(session, 'session', 'close')
        compare(root, 'elapsed')
        compare(root, 'normalized')
    print('clip editing seconds', monotonic()-start)
