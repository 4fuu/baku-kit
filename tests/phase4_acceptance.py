"""Phase 4: compare two speeds of one Walk, replay cloth, reimport and gate delivery.

Requires Baku 0.7.5, npm ci --prefix viewer, Chromium (CHROME), FFmpeg and ImageMagick.
"""

from copy import deepcopy
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory

from character_glb import (FIXTURE, REPO, SOURCE_SAMPLE_JS, max_pose_errors, script_query,
                           srun, write_glb_with_doc)
from clips_edit import check_contact, clip, excursion, rejects
from glb_oracle import ClipSampler, blender_vec_to_gltf, load_glb, read_accessor
from physics import STALE, sim
from render_deliver_gates import (add_camera, add_cloth, deliver, package_hashes, png_hash,
                                  remove_camera, render, scene)


def check_slide(report, samples):
    assert report['clip'] == 'Walk' and report['frames'] == len(samples) and report['fps'] == 24
    assert report['point'] == 'tail' and report['ground_z'] is None
    assert report['height_threshold'] == .03 and report['vel_threshold'] == .15
    assert report['min_contact_frames'] == 2 and report['threshold_m'] == .05
    assert set(report['feet']) == {'foot.L', 'foot.R'}
    distances = []
    for name, foot in report['feet'].items():
        points = [s['bones'][name]['tail'] for s in samples]
        assert abs(foot['ground_z'] - min(p[2] for p in points)) < 1e-5
        assert len(foot['frames_data']) == len(samples)
        for i, row in enumerate(foot['frames_data']):
            assert row['frame'] == i + 1 and math.isclose(row['time'], i / 24)
        check_contact(foot, points)
        assert foot['intervals'], name
        offsets = []
        for interval in foot['intervals']:
            span = points[interval['start_frame'] - 1:interval['end_frame']]
            assert interval['frames_count'] == len(span) >= 2
            offsets.append(excursion(span))
        assert abs(foot['slide_distance_m'] - max(offsets)) < 1e-5, (name, offsets)
        distances.append(max(offsets))
    assert report['no_contact_intervals'] is False
    assert abs(report['max_slide_m'] - max(distances)) < 1e-5, distances
    assert report['passed'] is (max(distances) <= .05)
    assert max(distances) > .05, 'The synthetic walk should expose sliding, not pass foot lock'


def check_tracks(doc, frames):
    extras = doc['scenes'][doc['scene']]['extras']
    assert extras['bk_clip_kind'] == 'character' and extras['bk_active_clip'] == 'Walk'
    assert extras['bk_fps'] == 24 and extras['bk_frames'] == frames
    meta, = extras['bk_clips']
    animation, = doc['animations']
    assert animation['name'] == meta['name'] == 'Walk'
    assert meta['frames'] == frames and meta['fps'] == 24
    declared = {(t['node'], t['path']) for t in meta['expected_tracks']}
    assert {('shin.L', 'rotation'), ('SynthBody', 'weights'), ('GazeTarget', 'translation'),
            ('SynthRig', 'translation')} <= declared, declared
    actual = {(doc['nodes'][c['target']['node']]['name'], c['target']['path']) for c in animation['channels']}
    assert declared <= actual, declared - actual


def check_clock(samples, frames):
    assert samples['mapOld'] == samples['mapNew'] and samples['frameStep'] == 1
    assert (samples['frameStart'], samples['frameEnd']) == (1, frames)
    fps = samples['fps'] / samples['fpsBase']
    duration = (samples['frameEnd'] - samples['frameStart']) / fps
    assert samples['fpsBase'] == 1 and (fps, duration) == (24, (frames - 1) / 24), (fps, duration)
    assert list(samples['clips']) == ['Walk']
    assert [f['frame'] for f in samples['clips']['Walk']] == list(range(1, frames + 1))
    return fps, duration


def check_source_walk(samples, frames):
    check_clock(samples, frames)
    walk = samples['clips']['Walk']
    for f, y, mouth, x in [(walk[0], 0, .05, -.14), (walk[frames // 2], -.4, .6, .14), (walk[-1], -.8, .05, -.14)]:
        assert abs(f['bones']['root']['head'][1] - y) < 1e-5
        assert abs(f['sk']['MouthOpen'] - mouth) < 1e-5
        assert math.dist(f['gazeWorld'], [x, -.8, 1.55]) < 1e-5


def sample_walk(session, path, frames):
    samples = script_query(session, SOURCE_SAMPLE_JS)
    check_source_walk(samples, frames)
    walk = samples['clips']['Walk']
    report = clip('foot_slide', session)
    check_slide(report, walk)
    rejects(check_slide, dict(report, passed=True), walk)
    rejects(check_slide, dict(report, max_slide_m=0), walk)
    bad = deepcopy(report)
    bad['feet']['foot.L']['intervals'][0]['start_frame'] += 1
    rejects(check_slide, bad, walk)
    print(path.name, 'max slide (m)', report['max_slide_m'], 'passed', report['passed'])
    srun(session, 'export', path)
    return samples


def check_report(data, mode, fast, slow):
    assert (data['mode'], data['part'], data['pivot']) == (mode, 'foot.L', 'hips')
    assert len(data['samples']) == 61
    for side, duration, sampler in [('left', 1, fast), ('right', 2, slow)]:
        assert data[side] == dict(fps=24, frames=24 * duration + 1, duration=duration)
        for i, sample in enumerate(data['samples']):
            assert math.isclose(sample['time'], i / 30)
            pose = sample[side]
            t = min(i / 30, duration) if mode == 'elapsed' else duration * i / 60
            assert math.isclose(pose['time'], t) and math.isclose(pose['progress'], t / duration), (i, side, pose)
            nodes = sampler.node_positions(t)
            assert math.dist(pose['center'], nodes['foot.L']) < 1e-5, (i, side, pose)
            assert math.dist(pose['pivot'], nodes['hips']) < 1e-5, (i, side, pose)
        assert abs(math.dist(data['samples'][0][side]['center'], data['samples'][-1][side]['center']) - .8) < 1e-5


def check_poses(sampler, source):
    walk = source['clips']['Walk']
    for index in {s['input'] for s in sampler.anim['samplers']}:
        times = read_accessor(sampler.doc, sampler.bin, index)
        assert len(times) == len(walk)
        for i, t in enumerate(times):
            assert abs(t - i / 24) < 1e-6, (index, i, t)

    bones = source['bonesMeta']
    assert len(bones) == 20
    indices = sampler.node_index_by_name
    body, = indices['SynthBody']
    mesh = sampler.doc['meshes'][sampler.doc['nodes'][body]['mesh']]
    targets = mesh['extras']['targetNames']
    poses = []
    for i, frame in enumerate(walk):
        world, weights = sampler.evaluate(i / 24)
        assert frame['bones'].keys() == bones.keys()
        pose = {}
        for name, bone in frame['bones'].items():
            node, = indices[name]
            columns = list(zip(*world[node][:3]))
            for actual, expected in zip(columns, [*bone['axes'], bone['head']], strict=True):
                error = math.dist(actual, blender_vec_to_gltf(expected))
                assert error < 1e-5, (len(walk), i, name, error)
            pose[name] = columns
        gaze, = indices['GazeTarget']
        point = [row[3] for row in world[gaze][:3]]
        assert math.dist(point, blender_vec_to_gltf(frame['gazeWorld'])) < 1e-5, i
        assert math.dist(weights[body], [frame['sk'][key] for key in targets]) < 1e-5, i
        pose['GazeTarget'] = [point]
        poses.append(pose)
    return poses


def check_walks(fast, slow, source, retimed):
    left, right = check_poses(fast, source), check_poses(slow, retimed)
    for i, (a, b) in enumerate(zip(left, right[::2], strict=True)):
        assert a.keys() == b.keys()
        for name in a:
            assert all(math.dist(x, y) < 1e-5 for x, y in zip(a[name], b[name])), (i, name)


def wrong_arm(path, sampler, frames):
    doc = deepcopy(sampler.doc)
    rotations = {doc['nodes'][c['target']['node']]['name']: c for c in doc['animations'][0]['channels']
                 if c['target']['path'] == 'rotation'}
    rotations['upper_arm.L']['sampler'] = rotations['upper_arm.R']['sampler']
    write_glb_with_doc(path, doc, sampler.bin)
    bad = ClipSampler(*load_glb(path), clip_name='Walk')
    check_tracks(bad.doc, frames)
    return bad


def compare(root, source, retimed):
    fast = ClipSampler(*load_glb(root / 'fast.glb'), clip_name='Walk')
    slow = ClipSampler(*load_glb(root / 'slow.glb'), clip_name='Walk')
    check_tracks(fast.doc, 25)
    check_tracks(slow.doc, 49)
    check_walks(fast, slow, source, retimed)
    bad_slow = wrong_arm(root / 'wrong-slow.glb', slow, 49)
    bad_fast = wrong_arm(root / 'wrong-fast.glb', fast, 25)
    rejects(check_walks, fast, bad_slow, source, retimed)
    rejects(check_walks, bad_fast, bad_slow, source, retimed)
    for mode in ('elapsed', 'normalized'):
        out = root / mode
        subprocess.run(['node', REPO / 'viewer/scripts/clip-report.mjs', root / 'fast.glb', root / 'slow.glb',
                        out, '--part', 'foot.L', '--pivot', 'hips', '--mode', mode], check=True, timeout=180)
        data = json.loads((out / 'report.json').read_text())
        check_report(data, mode, fast, slow)
        data['samples'][30]['left']['progress'] = .75
        rejects(check_report, data, mode, fast, slow)
        for name in ('poses.png', 'trajectories.png'):
            colors = subprocess.check_output(['identify', '-format', '%k', out / name])
            assert int(colors) > 1, name
        video = out / 'comparison.mp4'
        stream = json.loads(subprocess.check_output([
            'ffprobe', '-v', 'error', '-show_streams', '-of', 'json', video]))['streams'][0]
        assert stream['avg_frame_rate'] == '30/1' and stream['nb_frames'] == '61'
        pixels = subprocess.check_output(['ffmpeg', '-v', 'error', '-xerror', '-i', video,
                                          '-vf', 'scale=300:125', '-pix_fmt', 'gray', '-f', 'rawvideo', '-'])
        assert len(pixels) == 61 * 300 * 125
        # Compare both moving panels above the progress bars and captions.
        for x in (0, 151):
            changed = sum(abs(pixels[i] - pixels[i + 15 * 300 * 125]) > 25
                          for y in range(104) for i in range(300 * y + x, 300 * y + x + 149))
            assert changed > 200, (mode, x, changed)
        print(mode, '61 report samples matched GLB foot and hip positions')
    subprocess.run(['node', REPO / 'tests/viewer_pair_check.mjs', REPO / 'viewer/dist/index.html',
                    root / 'fast.glb', root / 'slow.glb', root / 'viewer'], check=True, timeout=90)


def cloth_frames(session):
    verify = sim(session, 'verify')
    assert verify['valid'] and not verify['issues'], verify
    sheet, = verify['simulations']
    assert sheet['object'] == 'Sheet' and sheet['baked'] and sheet['is_baked'], sheet
    assert sheet['fingerprint'] == sheet['cached_fingerprint'], sheet
    replay = sim(session, 'replay', objects=['Sheet'])
    assert replay['point_cache']['Sheet']['is_baked']
    assert [f['frame'] for f in replay['frames']] == list(range(1, 26))
    frames = [f['objects']['Sheet']['vertices'] for f in replay['frames']]
    assert all(len(vs) == 50 for vs in frames)
    assert all(len(v) == 3 and all(map(math.isfinite, v)) for vs in frames for v in vs)
    assert max(math.dist(a, b) for a, b in zip(frames[0], frames[-1])) > .01
    return frames


def check_reimport(source, imported):
    fps, duration = check_clock(source, 25)
    assert check_clock(imported, 25) == (fps, duration)
    bones = source['bonesMeta']
    assert len(bones) == 20 and imported['bonesMeta'].keys() == bones.keys()
    for name, bone in bones.items():
        got = imported['bonesMeta'][name]
        assert got['parent'] == bone['parent'] and abs(got['length'] - bone['length']) < 1e-4, name
        for endpoint in ('head', 'tail'):
            assert math.dist(got[endpoint], bone[endpoint]) < 1e-4, name
    original, actual = source['clips']['Walk'], imported['clips']['Walk']
    max_axis = 0.0
    for expected, frame in zip(original, actual, strict=True):
        assert frame['gazeWorld'] is not None and frame['bones'].keys() == bones.keys()
        assert frame['sk'].keys() == original[0]['sk'].keys() and frame['verts']
        for name in bones:
            src, got = expected['bones'][name]['axes'], frame['bones'][name]['axes']
            assert len(src) == len(got) == 3, (frame['frame'], name)
            for axis, (a, b) in enumerate(zip(src, got)):
                where = (frame['frame'], name, axis)
                assert len(a) == len(b) == 3 and all(v is not None and math.isfinite(v) for v in (*a, *b)), where
                error = math.dist(a, b)
                assert error < 1e-5, (where, error)
                max_axis = max(max_axis, error)
    errors = max_pose_errors(original, actual)
    errors['axis'] = max_axis
    # GLB splits vertices at seams. Check both directions to catch stray vertices too.
    errors['vertex'] = max(errors['vertex'], max_pose_errors(actual, original)['vertex'])
    assert max(errors.values()) < 1e-4, errors
    print(f'Reimport: {duration:g} s, {fps:g} fps, 25 frames, 20 bones; max errors', errors)


def check_broken_playback(sources, source):
    probe = '''
        const scene = C.scene, frame = scene.frame_current;
        const rig = D.objects.get('SynthRig'), gaze = D.objects.get('GazeTarget');
        const owners = [rig, D.objects.get('SynthBody').data.shape_keys, gaze];
        const bindings = owners.map(owner => {
            const ad = owner.animation_data;
            return {action: ad.action?.name ?? null, slot: ad.action_slot?.identifier ?? null,
                    blend: ad.action_blend_type, tracks: Array.from(ad.nla_tracks, t => [t.name, t.mute])};
        });
        const rootY = [], gazeX = [];
        for (const f of [1, 13, 25]) {
            scene.frame_set(f);
            C.view_layer.update();
            const dg = C.evaluated_depsgraph_get();
            rootY.push(rig.evaluated_get(dg).matrix_world[1][3]);
            gazeX.push(gaze.evaluated_get(dg).matrix_world[0][3]);
        }
        scene.frame_set(frame);
        C.view_layer.update();
        return {frame, bindings, rootY, gazeX};
    '''
    for kind, change in [
        ('body', "D.objects.get('SynthRig').animation_data.action = null;"),
        ('slot', "D.objects.get('SynthRig').animation_data.action_slot = null;"),
        ('add', '''const ad = D.objects.get('GazeTarget').animation_data;
                   ad.action_blend_type = 'ADD'; ad.nla_tracks.get('Walk').mute = false;'''),
    ]:
        for original in ('walk', 'imported'):
            path = sources / f'{original}-{kind}.blend'
            with scene('acc_break', sources / f'{original}.blend') as session:
                script_query(session, change + ' return true;')
                srun(session, 'session', 'save', path)
            with scene('acc_broken', path) as session:
                before = script_query(session, probe)
                body, face, gaze = before['bindings']
                if kind == 'add':
                    assert all(b['action'] and b['slot'] for b in (body, face, gaze))
                    assert gaze['blend'] == 'ADD' and ['Walk', False] in gaze['tracks']
                    assert math.dist(before['gazeX'], [-.28, .28, -.28]) < 1e-5, before
                else:
                    assert body['action'] == ('Walk.Body' if kind == 'slot' else None) and body['slot'] is None
                    assert math.dist(before['rootY'], [0, 0, 0]) < 1e-5, before
                bad = script_query(session, SOURCE_SAMPLE_JS)
                anchors = bad['clips']['Walk'][::12]
                assert math.dist([f['bones']['root']['head'][1] for f in anchors], before['rootY']) < 1e-5
                assert math.dist([f['gazeWorld'][0] for f in anchors], before['gazeX']) < 1e-5
                assert script_query(session, probe) == before
                if original == 'walk':
                    rejects(check_source_walk, bad, 25)
                else:
                    rejects(check_reimport, source, bad)


def check_missing_channel(root, path):
    doc, binary = load_glb(path)
    check_tracks(doc, 25)
    channels = doc['animations'][0]['channels']
    missing, = [c for c in channels if c['target']['path'] == 'rotation'
                and doc['nodes'][c['target']['node']]['name'] == 'shin.L']
    channels.remove(missing)
    rejects(check_tracks, doc, 25)
    tampered = root / 'missing.glb'
    write_glb_with_doc(tampered, doc, binary)
    with scene('acc_bad') as session:
        before = srun(session, 'history')['data']['sequence']
        error = srun(session, 'import', tampered, error='INVALID_CHARACTER_CLIP')['error']
        assert 'Missing track: shin.L.rotation' in error['message'], error
        assert srun(session, 'history')['data']['sequence'] == before
        assert script_query(session, 'return C.scene.objects.length;') == 0
    bad = subprocess.run(['node', REPO / 'tests/viewer_pair_check.mjs', REPO / 'viewer/dist/index.html',
                          tampered, root / 'slow.glb', root / 'bad-viewer'], capture_output=True, text=True, timeout=90)
    assert bad.returncode != 0 and 'Missing character track: shin.L.rotation' in bad.stderr, bad.stderr


def check_delivery(session, root):
    add_camera(session)
    png = root / 'baked.png'
    digest = render(session, png)
    script_query(session, 'D.objects.get("Floor").location[2] += .4; C.view_layer.update(); return true;')
    issue, = sim(session, 'verify')['issues']
    assert issue['object'] == 'Sheet' and issue['code'] == STALE, issue
    assert issue['expected_fingerprint'] != issue['cached_fingerprint'], issue
    render(session, png, error=STALE)
    render(session, root / 'gpu.png', 'GPU', STALE)
    assert png_hash(png) == digest
    remove_camera(session)
    for profile in ('film', 'web'):
        deliver(session, root / f'stale-{profile}', profile, STALE)
    options = ['--sequence-frames', '2', '--width', '64', '--height', '64', '--samples', '1']
    stale_package = root / 'stale-animation'
    srun(session, 'anim-deliver', stale_package, *options, error=STALE)
    assert not os.path.lexists(stale_package)

    sim(session, 'bake')
    cloth_frames(session)
    add_camera(session)
    render(session, root / 'rebaked.png')
    remove_camera(session)
    deliver(session, root / 'rebaked-film', 'film')
    package = root / 'animation'
    published = srun(session, 'anim-deliver', package, *options)['data']
    assert published['published'] is True
    check_tracks(load_glb(package / 'web/clips.glb')[0], 25)
    saved = package_hashes(package)
    dest = root / 'rebaked.glb'
    srun(session, 'export', dest)
    check_tracks(load_glb(dest)[0], 25)
    original = dest.read_bytes()

    # Keep the registry unchanged so each missing action is the only broken reference.
    for action, kind in [('Walk.Body', 'bone'), ('Walk.Face', 'face')]:
        script_query(session, f'D.actions.get("{action}").name = "Renamed"; return true;')
        target = root / f'missing-{kind}'
        error = srun(session, 'anim-deliver', target, *options, error='MISSING_ANIMATION_TRACK')['error']
        assert f'clip Walk: character action missing: {action}' in error['message'], error
        assert not os.path.lexists(target)
        if kind == 'bone':
            export = srun(session, 'export', dest, error='SCRIPT_ERROR')['error']
            web = deliver(session, root / 'missing-web', 'web', 'SCRIPT_ERROR')
            for failure in (export, web):
                assert f'character action missing: {action}' in failure['message'], failure
            assert dest.read_bytes() == original
        srun(session, 'anim-deliver', package, *options, error='OUTPUT_EXISTS')
        assert package_hashes(package) == saved
        script_query(session, f'D.actions.get("Renamed").name = "{action}"; return true;')
    print('Stale cache and missing actions blocked publication; rebake restored CPU, film and animation delivery')


def run():
    if not os.getenv('CHROME'):
        browser = next(Path.home().glob('.agent-browser/browsers/*/chrome'), None)
        os.environ['CHROME'] = str(browser or shutil.which('google-chrome') or 'chromium')
    with TemporaryDirectory(prefix='bk-p4-') as temp:
        root = Path(temp)
        os.environ.update(BK_HOME=str(root / 'home'), BAKU_GPU='0')
        sources = root / 'sources'
        sources.mkdir()
        with scene('acc_fast') as session:
            srun(session, 'run', FIXTURE)
            srun(session, 'keyframe', 'gaze_mouth', json.dumps({
                'clip': 'Walk',
                'gaze': {'keys': [[1, [-.14, -.8, 1.55]], [13, [.14, -.8, 1.55]], [25, [-.14, -.8, 1.55]]]},
                'mouth': {'shape_key': 'MouthOpen', 'keys': [[1, .05], [13, .6], [25, .05]]},
            }))
            script_query(session, '''
                const clips = JSON.parse(C.scene['bk_clips']);
                C.scene['bk_clips'] = JSON.stringify(clips.filter(c => c.name === 'Walk'));
                return true;
            ''')
            source = sample_walk(session, root / 'fast.glb', 25)
            srun(session, 'session', 'save', sources / 'walk.blend')
            add_cloth(session, 25)
            sim(session, 'bake')
            before = cloth_frames(session)
            srun(session, 'session', 'save', sources / 'baked.blend')

        with scene('acc_slow', sources / 'walk.blend') as session:
            retimed = clip('curves', session, ops=[dict(op='retime', target_frames=49)])
            assert retimed['duration'] == 2
            slow_source = sample_walk(session, root / 'slow.glb', 49)
        compare(root, source, slow_source)

        path = root / 'character.glb'
        with scene('acc_reopen', sources / 'baked.blend') as session:
            after = cloth_frames(session)
            error = max(math.dist(a, b) for old, new in zip(before, after) for a, b in zip(old, new))
            assert error < 1e-5, error
            print('Cloth reopen: 25 frames x 50 vertices, max error (m)', error)
            srun(session, 'export', path)
            check_delivery(session, root)

        with scene('acc_import') as session:
            srun(session, 'import', path)
            srun(session, 'session', 'save', sources / 'imported.blend')
        with scene('acc_readback', sources / 'imported.blend') as session:
            imported = script_query(session, SOURCE_SAMPLE_JS)
            check_reimport(source, imported)
            script_query(session, 'C.scene.render.fps_base = 2; return true;')
            bad_clock = script_query(session, SOURCE_SAMPLE_JS)
            assert bad_clock == dict(imported, fpsBase=2)
            rejects(check_reimport, source, bad_clock)
            rejects(check_reimport, bad_clock, imported)

        # Opposite twists keep the joint endpoints and descendants in place.
        with scene('acc_twist', sources / 'imported.blend') as session:
            changed = script_query(session, '''
                const action = D.actions.get("Walk.Body");
                const curves = action.layers[0].strips[0].channelbag(action.slots[0]).fcurves;
                let count = 0;
                for (const [name, sign] of [["root", 1], ["hips", -1]]) {
                    const q = [Math.SQRT1_2, 0, sign * Math.SQRT1_2, 0];
                    for (const fc of curves) {
                        if (fc.data_path !== `pose.bones["${name}"].rotation_quaternion`) continue;
                        fc.keyframe_points[18].co = [19, q[fc.array_index]];
                        fc.update();
                        count++;
                    }
                }
                return count;
            ''')
            assert changed == 8
            srun(session, 'session', 'save', sources / 'twisted.blend')
        with scene('acc_twisted', sources / 'twisted.blend') as session:
            twisted = script_query(session, SOURCE_SAMPLE_JS)
            before = imported['clips']['Walk'][18]['bones']['root']
            after = twisted['clips']['Walk'][18]['bones']['root']
            assert math.isclose(math.dist(before['axes'][0], after['axes'][0]), math.sqrt(2), abs_tol=1e-5)
            rejects(check_reimport, source, twisted)
        check_broken_playback(sources, source)
        check_missing_channel(root, path)
        print('Phase 4 acceptance passed')


if __name__ == '__main__':
    run()
