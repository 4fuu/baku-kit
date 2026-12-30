"""Exercise animation delivery, saved simulations and source preservation on Baku 0.7.5."""

from hashlib import sha256
import json
import math
import os
from pathlib import Path
from tempfile import TemporaryDirectory

from character_glb import FIXTURE, preflight, remove_curves, script_query, srun
from glb_oracle import ClipSampler, load_glb
from phase4_acceptance import check_tracks, cloth_frames
from physics import FLOOR, SHEET, STALE, UNBAKED, sim
from render_deliver_gates import package_hashes, png_hash, scene
from surfaces import decode_png


OPTIONS = ['--width', '64', '--height', '64', '--samples', '1', '--sequence-frames', '4']
WRIST = '''
    const rig = D.objects.get("SynthRig");
    const ik = rig.pose.bones.get("forearm.L").constraints.get("HandIK");
    const hand = rig.evaluated_get(C.evaluated_depsgraph_get()).pose.bones.get("hand.L");
    return {muted:ik.mute, tail:Array.from(hand.tail)};
'''


def check_unlit_preview(session, package, size, *options):
    assert script_query(session, 'return D.lights.length;') == 0
    srun(session, 'anim-deliver', package, *options)
    assert script_query(session, 'return D.lights.length;') == 0
    manifest = json.loads((package / 'manifest.json').read_text())
    lighting = manifest['render_only']
    assert not lighting['lighting_and_cameras']
    lights = lighting['preview_lights']
    assert len(lights) == 3 and all(l['type'] == 'SUN' and l['energy'] > 0 for l in lights)
    with scene('anim_preview_copy', package / 'baked/source.blend') as baked:
        assert script_query(baked, 'return D.lights.length;') == 0
    doc, _ = load_glb(package / 'web/clips.glb')
    assert 'KHR_lights_punctual' not in doc.get('extensionsUsed', [])
    assert not {l['name'] for l in lights}.intersection(n.get('name') for n in doc['nodes'])
    masks = []
    for f in manifest['sequence']['frames']:
        w, h, channels, pixels = decode_png(package / f['path'])
        assert (w, h) == size
        mask = {i for i in range(0, len(pixels), channels) if max(pixels[i:i+3]) > 32}
        assert len(mask) > w*h/100, (f, len(mask))
        masks.append(mask)
    return masks


def check_previews(root):
    with scene('anim_walk') as session:
        srun(session, 'run', FIXTURE)
        for name, size, options in [('walk', (192, 144), []), ('small', (64, 64), OPTIONS)]:
            masks = check_unlit_preview(session, root / name, size, '--clips', 'Walk', *options)
            assert len(masks) == 4
            assert all(len(a ^ b) > size[0]*size[1]/100 for a, b in zip(masks, masks[1:]))

        # A present but unpowered light leaves only Cycles dither. Don't override it.
        script_query(session, '''
            bpy.ops.object.light_add({type:"POINT", location:[1,-2,3]});
            C.object.data.energy = 0;
            return true;
        ''')
        dark = root / 'dark'
        error = srun(session, 'anim-deliver', dark, '--clips', 'Walk', *OPTIONS, error='ANIM_DELIVERY_FAILED')['error']
        assert 'contrast' in error['message'] and not os.path.lexists(dark), error

    with scene('anim_cabinet') as session:
        srun(session, 'run', FIXTURE.parent / 'cabinet.js')
        srun(session, 'motion', (FIXTURE.parent / 'cabinet-motion.json').read_text())
        first, last = check_unlit_preview(session, root / 'cabinet', (192, 144), '--sequence-frames', '2')
        assert first == last


def check_source(session, root, package):
    srun(session, 'run', FIXTURE)
    script_query(session, '''
        const target = D.objects.new("HandIKTarget", null);
        target.location = [0.6, -0.35, 1.25];
        C.scene.collection.objects.link(target);
        const ik = D.objects.get("SynthRig").pose.bones.get("forearm.L").constraints.new("IK");
        ik.name = "HandIK";
        ik.target = target;
        ik.chain_count = 2;
    ''' + FLOOR + SHEET)
    sim(session, 'setup', frame_end=25, colliders=[dict(object='Floor')],
        cloth=dict(object='Sheet', pin_vertices=[0, 29], quality=5, gravity_factor=1,
                   sewing=dict(enabled=True, force_max=50), collision=dict(use_collision=True)),
        wind=dict(strength=25, direction=[1, 0, 0], location=[-1, 0, 1]))
    source = root / 'source.blend'
    srun(session, 'session', 'save', source)
    digest = sha256(source.read_bytes()).digest()
    wrist = script_query(session, WRIST)
    assert not wrist['muted']
    before = sim(session, 'verify')
    assert before['issues'][0]['code'] == UNBAKED
    result = srun(session, 'anim-deliver', package, '--clips', 'Walk', *OPTIONS)['data']
    assert result['published'] and Path(result['output']) == package
    assert sim(session, 'verify') == before
    assert script_query(session, WRIST) == wrist
    assert sha256(source.read_bytes()).digest() == digest

    with scene('anim_reopen', source) as reopened:
        old = script_query(reopened, WRIST)
        assert not old['muted']
        moved = script_query(reopened, '''
            const target = D.objects.get("HandIKTarget");
            target.location = [0.45, -0.15, 1.30];
            target.update_tag();
            C.scene.frame_set(C.scene.frame_current);
            C.view_layer.update();
        ''' + WRIST)
        distance = math.dist(old['tail'], moved['tail'])
        assert distance > .05, distance
        print('Reopened source IK movement (m):', distance)

    saved = package_hashes(package)
    sim(session, 'bake')
    assert sim(session, 'verify')['valid']
    script_query(session, 'D.objects.get("Floor").location[2] += 1.25; C.view_layer.update(); return true;')
    stale = sim(session, 'verify')
    assert stale['issues'][0]['code'] == STALE
    failed = root / 'stale'
    srun(session, 'anim-deliver', failed, '--clips', 'Walk', *OPTIONS, error=STALE)
    assert not os.path.lexists(failed) and sim(session, 'verify') == stale
    srun(session, 'anim-deliver', package, *OPTIONS, error='OUTPUT_EXISTS')
    assert package_hashes(package) == saved and sha256(source.read_bytes()).digest() == digest
    return wrist['tail']


def check_package(package, wrist):
    manifest = json.loads((package / 'manifest.json').read_text())
    assert manifest['schema'] == 'bk.anim-delivery/1'
    controls = manifest['editable_controls']
    assert {'ik_target', 'gaze_target', 'face_shape_key'} <= {c['kind'] for c in controls}
    names = {c['name'] for c in controls}
    assert {'HandIKTarget', 'GazeTarget'} <= names
    assert manifest['render_only']['render_engine'] == 'CYCLES'
    assert not manifest['render_only']['preview_lights']
    assert set(manifest['render_only']['lighting_and_cameras']) == {'Camera', 'Point'}
    assert not names.intersection(manifest['render_only']['lighting_and_cameras'])
    motion = manifest['baked_motion']
    assert motion['constraint_bake_applied'] and motion['simulation_baked']
    assert [(c['name'], c['frames']) for c in motion['clips']] == [('Walk', 25)]
    frames = manifest['sequence']['frames']
    assert [f['frame'] for f in frames] == [1, 9, 17, 25]
    assert len({png_hash(package / f['path']) for f in frames}) > 1
    doc, _ = load_glb(package / 'web/clips.glb')
    check_tracks(doc, 25)
    extras = doc['scenes'][doc['scene']]['extras']['bk_delivery_manifest']
    assert extras['baked_motion']['constraint_bake_applied'] and extras['editable_controls'] == controls

    with scene('anim_baked', package / 'baked/source.blend') as baked:
        measured = cloth_frames(baked)
        assert script_query(baked, 'return Array.from(D.lights, l => [l.type, l.energy]);') == [['POINT', 120]]
        baked_wrist = script_query(baked, WRIST)
        assert baked_wrist['muted'] and math.dist(baked_wrist['tail'], wrist) < 1e-4, baked_wrist
    replay, = json.loads((package / 'simulation-replay.json').read_text())
    assert replay['object'] == 'Sheet'
    assert [f['frame'] for f in replay['frames']] == list(range(1, 26))
    distances = [math.dist(p, q) for f, actual in zip(replay['frames'], measured, strict=True)
                 for p, q in zip(f['vertices'], actual, strict=True)]
    assert all(d < 1e-5 for d in distances), max(distances)
    print('Reopened cloth: 25 frames x 50 vertices, max replay error (m):', max(distances))


def check_import(session, root, package):
    glb = package / 'web/clips.glb'
    srun(session, 'import', glb)
    bindings = '''
        const owners = [D.objects.get("SynthRig"), D.objects.get("SynthBody").data.shape_keys, D.objects.get("GazeTarget")];
        return {clips: JSON.parse(C.scene["bk_clips"]), bindings: owners.map(o => {
            const ad = o.animation_data;
            return [ad.action.name, ad.action_slot.identifier];
        })};
    '''
    before = script_query(session, bindings)
    walk, = before['clips']
    assert walk['source_tracks'] and {'node': 'shin.L', 'path': 'rotation'} in walk['expected_tracks']
    assert [name for name, slot in before['bindings']] == ['Walk.Body', 'Walk.Face', 'Walk.Gaze']
    delivered = root / 'roundtrip'
    check_unlit_preview(session, delivered, (64, 64), '--clips', 'Walk', *OPTIONS)
    assert script_query(session, bindings) == before
    with scene('anim_roundtrip', delivered / 'baked/source.blend') as baked:
        assert script_query(baked, bindings) == before
        assert preflight(baked, 'Walk')['ok']
    original = ClipSampler(*load_glb(glb), clip_name='Walk')
    copy = ClipSampler(*load_glb(delivered / 'web/clips.glb'), clip_name='Walk')
    for bone in ('foot.L', 'hand.L'):
        errors = [math.dist(original.node_positions(i/24)[bone], copy.node_positions(i/24)[bone]) for i in range(25)]
        assert all(d < 1e-4 for d in errors), (bone, errors)
        print('Reimport and delivery:', bone, 'max error (m):', max(errors))

    saved = package_hashes(delivered)
    failed = root / 'invalid'
    error = srun(session, 'anim-deliver', failed, '--clips', 'Walk,Absent', *OPTIONS, error='INVALID_CLIPS')['error']
    assert 'Absent' in error['message'] and not os.path.lexists(failed)
    assert remove_curves(session, 'Walk.Body', '''fc.data_path === 'pose.bones["shin.L"].rotation_quaternion' ''') == 4
    check = preflight(session, 'Walk')
    assert 'Walk.Body' in check['error']['message'] and 'shin.L' in check['error']['message']
    error = srun(session, 'anim-deliver', failed, '--clips', 'Walk', *OPTIONS, error='MISSING_ANIMATION_TRACK')['error']
    assert error['message'] == check['error']['message'] and not os.path.lexists(failed)
    assert script_query(session, bindings) == before and preflight(session, 'Walk') == check
    srun(session, 'anim-deliver', delivered, *OPTIONS, error='OUTPUT_EXISTS')
    assert package_hashes(delivered) == saved


def run():
    with TemporaryDirectory() as home, TemporaryDirectory() as output:
        os.environ.update(BK_HOME=home, BAKU_GPU='0')
        root = Path(output)
        check_previews(root)
        package = root / 'delivered'
        with scene('anim_src') as session:
            wrist = check_source(session, root, package)
        check_package(package, wrist)
        with scene('anim_imp') as session:
            check_import(session, root, package)


if __name__ == '__main__':
    run()
