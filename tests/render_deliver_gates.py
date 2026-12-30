"""Exercise production render and delivery gates on Baku 0.7.5. GPU requests stop before render."""

from contextlib import contextmanager
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

from character_glb import script_query, srun
from glb_oracle import load_glb
from physics import FLOOR, SHEET, STALE, UNBAKED, sim


@contextmanager
def scene(name, blend=None):
    if blend is None:
        srun(name, 'session', 'reset')
    else:
        srun(name, 'session', 'open', blend)
    try:
        yield name
    finally:
        srun(name, 'session', 'close')


def remove_camera(session):
    script_query(session, '''
        for (const o of Array.from(C.scene.objects)) {
            if (o.type === 'CAMERA' || o.type === 'LIGHT') D.objects.remove(o, {do_unlink: true});
        }
        return true;
    ''')


def add_camera(session):
    script_query(session, '''
        bpy.ops.object.camera_add({location:[2.5,-3.5,2.2], rotation:[1.1,0,0.6]});
        C.scene.camera = C.object;
        bpy.ops.object.light_add({type:'POINT', location:[1,-2,3]});
        C.object.data.energy = 80;
        return true;
    ''')


def add_cloth(session, frames):
    script_query(session, FLOOR + SHEET)
    remove_camera(session)
    sim(session, 'setup', frame_end=frames, colliders=[dict(object='Floor')],
        cloth=dict(object='Sheet', pin_vertices=[0, 29], quality=5, gravity_factor=1,
                   sewing=dict(enabled=True, force_max=50), collision=dict(use_collision=True)),
        wind=dict(strength=40, direction=[1, 0, 0], location=[-1, 0, 1]))


def png_hash(path):
    fmt, width, height, colors = subprocess.check_output(
        ['identify', '-regard-warnings', '-format', '%m %w %h %k', path], text=True).split()
    assert (fmt, width, height) == ('PNG', '64', '64') and int(colors) > 1, path
    return sha256(path.read_bytes()).hexdigest()


def package_hashes(package):
    assert (package / 'manifest.json').is_file()
    return {p.relative_to(package): sha256(p.read_bytes()).hexdigest() if p.is_file() else None
            for p in package.rglob('*')}


def render(session, path, device='CPU', error=None, flags=()):
    before = png_hash(path) if path.exists() else None
    result = srun(session, *flags, 'render', '--path', path, '--device', device, '--engine', 'CYCLES',
                  '--width', '64', '--height', '64', '--samples', '1', '--frame', '8', error=error)
    if error is None:
        assert before is None
        return png_hash(path)
    details = result['error']['details']
    assert details['live_cpu_fallback'] is False and details['code'] == error, details
    hints = ' '.join(details['remediation'])
    assert 'bk sim bake' in hints and (error != UNBAKED or 'CPU' in hints), hints
    if before is None:
        assert not os.path.lexists(path), path
    else:
        assert png_hash(path) == before, (device, flags, path)


def deliver(session, package, profile, error=None, flags=()):
    assert not os.path.lexists(package), package
    result = srun(session, *flags, 'deliver', package, '--profile', profile, error=error)
    data = result['data']
    if error:
        assert data['published'] is False and data['allowed_to_publish'] is False, data
        assert not os.path.lexists(package), package
        return result['error']
    assert data['published'] is True and data['checks_passed'] is True, data
    manifest = json.loads((package / 'manifest.json').read_text())
    assert manifest['profile']['name'] == profile and manifest['result']['published'] is True
    assert (package / 'freeze/source.blend').stat().st_size > 0
    if profile == 'web':
        doc, _ = load_glb(package / 'web/asset.glb')
        assert doc['meshes']


def check_blocked(session, root, error, previous):
    verify = sim(session, 'verify')
    issue, = verify['issues']
    assert not verify['valid'] and issue['object'] == 'Sheet' and issue['code'] == error, verify
    if error == STALE:
        assert issue['cached_fingerprint'] != issue['expected_fingerprint'], issue
    add_camera(session)
    for flags in [(), ('--no-start',)]:
        for device in ('CPU', 'GPU'):
            path = previous if flags else root / f'{error}-{device}.png'
            render(session, path, device, error, flags)
    remove_camera(session)
    for flags in [(), ('--no-start',)]:
        for profile in ('film', 'web'):
            deliver(session, root / f'{error}-{profile}{"".join(flags)}', profile, error, flags)
    print(error, 'blocked CPU/GPU and film/web with and without --no-start')


def run():
    with TemporaryDirectory(prefix='bk-gates-') as temp:
        root = Path(temp)
        os.environ.update(BK_HOME=str(root / 'home'), BAKU_GPU='0')
        with scene('gate_static') as session:
            srun(session, 'chair')
            add_camera(session)
            render(session, root / 'static.png')
            remove_camera(session)
            deliver(session, root / 'static-web', 'web')

        with scene('gate_cloth') as session:
            add_cloth(session, 24)
            check_blocked(session, root, UNBAKED, root / 'static.png')
            for stage, flags in [('baked', ()), ('rebaked', ('--no-start',))]:
                sim(session, 'bake')
                assert sim(session, 'verify')['valid']
                add_camera(session)
                png = root / f'{stage}.png'
                digest = render(session, png, flags=flags)
                remove_camera(session)
                saved = {}
                for profile in ('film', 'web'):
                    package = root / f'{stage}-{profile}'
                    deliver(session, package, profile, flags=flags)
                    saved[profile] = package_hashes(package)
                if stage == 'baked':
                    script_query(session, 'D.objects.get("Floor").location[2] += 0.4; C.view_layer.update(); return true;')
                    check_blocked(session, root, STALE, png)
                    assert png_hash(png) == digest
                for profile, before in saved.items():
                    package = root / f'{stage}-{profile}'
                    srun(session, *flags, 'deliver', package, '--profile', profile, error='OUTPUT_EXISTS')
                    assert package_hashes(package) == before, package
                print(stage, 'CPU PNG SHA-256', digest, 'film/web published; existing packages preserved')


if __name__ == '__main__':
    run()
