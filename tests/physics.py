"""Baku 0.7.5 CPU simulation, cache persistence and output policy."""

import json
import math
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

from character_glb import script_query, srun


FLOOR = '''
bpy.ops.mesh.primitive_cube_add({size:4, location:[0,0,-2]});
C.object.name = "Floor";
'''

SHEET = '''
const vertices = [], faces = [], seams = [];
for (let panel=0; panel<2; panel++) {
  for (let row=0; row<5; row++) for (let col=0; col<5; col++) {
    const i = vertices.length;
    vertices.push([0,panel*.72+col*.12-.6,1.6-row*.12]);
    if (row && col) faces.push([i-6,i-1,i,i-5]);
    if (panel && !col) seams.push([i-21,i]);
  }
}
const me = D.meshes.new("Panels");
me.from_pydata(vertices,seams,faces);
me.update();
C.scene.collection.objects.link(D.objects.new("Sheet",me));
bpy.ops.object.camera_add({location:[2.5,0,1.35],rotation:[Math.PI/2,0,Math.PI/2]});
C.scene.camera = C.object;
bpy.ops.object.light_add({type:"POINT",location:[1,0,2]});
C.object.data.energy = 120;
return true;
'''

STALE = 'STALE_SIMULATION_CACHE'
UNBAKED = 'UNBAKED_SIMULATION'


def sim(session, action, **options):
    data = srun(session, 'sim', action, json.dumps(options))['data']
    return data.get('result', data)


def replay(session, name):
    data = sim(session, 'replay', objects=[name])
    assert data['point_cache'][name]['is_baked']
    assert [f['frame'] for f in data['frames']] == list(range(1, 25))
    return [f['objects'][name] for f in data['frames']]


def difference(a, b):
    if isinstance(a, dict):
        assert a.keys() == b.keys()
        return max(difference(a[k], b[k]) for k in a)
    if isinstance(a, list):
        assert len(a) == len(b)
        return max(map(difference, a, b))
    assert math.isfinite(a) and math.isfinite(b)
    return abs(a - b)


def reopen(session, name, path):
    before = replay(session, name)
    assert sim(session, 'verify')['valid']
    srun(session, 'session', 'save', path)
    srun(session, 'session', 'close')
    srun(session, 'session', 'open', path)
    check = sim(session, 'verify')
    assert check['valid'], check
    error = difference(before, replay(session, name))
    assert error < 1e-5, error
    print(path.name, 'max replay error:', error)
    return before


def drop(session, root):
    rigid = session == 'simrigid'
    size, z = (.2, 2) if rigid else (.4, .7)
    script_query(session, FLOOR + f'''
        bpy.ops.mesh.primitive_cube_add({{size:{size},location:[0,0,{z}]}});
        C.object.name = "Box";
        return true;
    ''')
    body = {'rigid_bodies': [dict(object='Box', type='ACTIVE', collision_shape='BOX')]} if rigid else {
        'soft_body': dict(object='Box', pull=.5, push=.5, friction=.5, damping=.5, mass=1)}
    sim(session, 'setup', colliders=[dict(object='Floor', rigid_body=rigid, thickness=.08)], **body)
    assert sim(session, 'verify')['issues'][0]['code'] == UNBAKED
    for device, purpose, live in [('GPU', 'render', False), ('AUTO', 'preview', True),
                                  ('CPU', 'preview', False), ('CPU', 'delivery', True)]:
        gate = sim(session, 'gate', device=device, purpose=purpose, allow_live_cpu=live)
        assert gate['blocked'] and not gate['allowed'] and gate['code'] == UNBAKED
        assert all(text in ' '.join(gate['remediation']) for text in ['bk sim bake', 'CPU'])
    gate = sim(session, 'gate', device='CPU', purpose='preview', allow_live_cpu=True)
    assert gate['allowed'] and gate['live_cpu_fallback'] and 'preview only' in gate['warning']
    sim(session, 'bake')
    frames = reopen(session, 'Box', root / (session + '.blend'))
    if rigid:
        heights = [f['translation'][2] for f in frames]
        print('rigid start, rest:', heights[0], heights[-1])
        assert abs(heights[0] - 2) < 1e-5 and .09 <= heights[-1] < .12
        assert all(abs(a-b) < .001 for a, b in zip(heights[-4:], heights[-3:])), heights
        loc = script_query(session, 'C.scene.frame_set(24); return Array.from(D.objects.get("Box").location);')
        assert sim(session, 'verify')['valid'], loc
        print('frame 24 rigid base location:', loc)
        script_query(session, 'D.objects.get("Floor").location[2] += .3; return true;')
        issue, = sim(session, 'verify')['issues']
        assert issue['code'] == STALE and issue['cached_fingerprint'] != issue['expected_fingerprint']
        assert sim(session, 'gate', purpose='delivery')['blocked']
    else:
        zs = [[p[2] for p in f['vertices']] for f in frames]
        compression = .4 - min(max(z)-min(z) for z in zs)
        print('soft final bottom, compression:', min(zs[-1]), compression)
        assert min(zs[0]) > .49 and 0 <= min(zs[-1]) < .09 and compression > .01
    if rigid:
        script_query(session, 'C.scene.frame_set(1); D.objects.get("Floor").location[2] = -2; return true;')
        assert sim(session, 'verify')['valid']
        edit = 'D.objects.get("Box").rigid_body.collision_collections[1] = true;'
    else:
        edit = 'D.objects.get("Box").soft_body.speed = .5;'
    script_query(session, edit + ' return true;')
    issue, = sim(session, 'verify')['issues']
    assert issue['code'] == STALE and issue['cached_fingerprint'] != issue['expected_fingerprint']


def render(session, path):
    report = sim(session, 'gate', purpose='render', device='CPU')
    if report['blocked']:
        return report['code']
    srun(session, 'render', '--device', 'CPU', '--engine', 'CYCLES', '--width', '64', '--height', '64',
         '--samples', '1', '--frame', '8', '--path', path)
    assert path.read_bytes().startswith(b'\x89PNG\r\n\x1a\n')
    w, h, colors = subprocess.check_output(['identify', '-format', '%w %h %k', path], text=True).split()
    assert (w, h) == ('64', '64') and int(colors) > 1


def cloth(session, root):
    script_query(session, FLOOR + SHEET)
    initial = sim(session, 'inspect')
    for options, code in [({'cloth': {'object': 'Missing'}}, 'SIM_OBJECT_NOT_FOUND'),
                          ({'cloth': {'object': 'Sheet', 'pin_vertices': [50]}}, 'INVALID_PIN_VERTICES'),
                          ({'kind': 'FAKE'}, 'INVALID_SIM'), ({'frame_end': 1}, 'INVALID_FRAME_RANGE')]:
        options['colliders'] = [{'object': 'Floor'}]
        srun(session, 'sim', 'setup', json.dumps(options), error=code)
        assert sim(session, 'inspect') == initial
        assert srun(session, 'history')['data']['sequence'] == initial['sequence']

    def stale():
        report = sim(session, 'verify')
        issue, = report['issues']
        assert not report['valid'] and issue['object'] == 'Sheet' and issue['code'] == STALE, report
        assert issue['expected_fingerprint'] != issue['cached_fingerprint']
        return report['simulations'][0]

    sim(session, 'setup', colliders=[dict(object='Floor')],
        cloth=dict(object='Sheet', pin_vertices=[0, 29], quality=5, gravity_factor=1,
                   sewing=dict(enabled=True, force_max=50), collision=dict(use_collision=True)),
        wind=dict(strength=0, direction=[1, 0, 0], location=[-1, 0, 1]))
    sim(session, 'bake_all')
    control = replay(session, 'Sheet')[-1]['vertices'][24][0]
    sim(session, 'setup', wind=dict(strength=80))
    stale()
    old = sim(session, 'bake', objects=['Sheet'])['manifest']['Sheet']['fingerprint']
    frames = reopen(session, 'Sheet', root / 'cloth.blend')
    vs = [f['vertices'] for f in frames]
    pin = max(math.dist(v[i], vs[0][i]) for v in vs for i in (0, 29))
    start, end = (math.dist(v[24], v[45]) for v in [vs[0], vs[-1]])
    print('pin, seam start/end, wind off/on:', pin, start, end, control, vs[-1][24][0])
    assert pin < 1e-4 and start > .23 and end < .75 * start and vs[-1][24][0] - control > .02
    assert render(session, root / 'cloth.png') is None
    assert sim(session, 'verify')['valid']
    sheet = 'const o = D.objects.get("Sheet"); const m = o.modifiers.get("Cloth"); '
    script_query(session, sheet + 'm.settings.time_scale = .25; return true;')
    print('cloth time scale:', stale())
    assert sim(session, 'gate', device='GPU')['code'] == STALE
    sim(session, 'bake')
    slow = reopen(session, 'Sheet', root / 'slow.blend')
    delta = max(math.dist(a, b) for v, f in zip(vs, slow) for a, b in zip(v, f['vertices']))
    print('time scale max displacement:', delta)
    assert delta > .05
    script_query(session, sheet + 'm.settings.time_scale = 1; return true;')
    sim(session, 'bake')
    assert sim(session, 'verify')['valid']
    script_query(session, 'D.objects.get("Floor").location[0] = .3; return true;')
    changed = stale()
    print('moved floor:', changed)
    assert changed['is_baked'] and not changed['is_outdated']
    for device, purpose in [('GPU', 'render'), ('CPU', 'delivery'), ('CPU', 'preview')]:
        gate = sim(session, 'gate', device=device, purpose=purpose, allow_live_cpu=True)
        assert gate['blocked'] and gate['code'] == STALE and not gate['live_cpu_fallback']
    dest = root / 'blocked.png'
    assert render(session, dest) == STALE and not dest.exists()
    for change in ['o.data.vertices[0].co[0] += .1; o.data.update();', 'o.collision.thickness_outer = .05;']:
        sim(session, 'bake')
        assert sim(session, 'verify')['valid']
        script_query(session, 'const o = D.objects.get("Floor");' + change + 'return true;')
        stale()
    new = sim(session, 'bake')['manifest']['Sheet']['fingerprint']
    assert new != old
    windy = reopen(session, 'Sheet', root / 'rebaked.blend')
    wind = 'const w = D.objects.get("Wind").field; '
    script_query(session, wind + 'w.use_max_distance = true; w.distance_max = .01; return true;')
    print('limited wind:', stale())
    assert sim(session, 'gate', purpose='render', device='CPU')['code'] == STALE
    sim(session, 'bake')
    assert sim(session, 'verify')['valid']
    limited = replay(session, 'Sheet')
    offsets = [max(map(math.dist, a['vertices'], b['vertices'])) for a, b in zip(windy, limited)]
    print('wind cutoff max displacement, frame 8:', max(offsets), offsets[7])
    assert max(offsets) > .02 and offsets[7] > .01
    for prop in ['distance_min', 'falloff_power']:
        assert script_query(session, wind + f'''
            if (!("{prop}" in w)) return false;
            w.{prop} += .005;
            return true;
        ''')
        stale()
        sim(session, 'bake')
        assert sim(session, 'verify')['valid']
    script_query(session, '''
        const cloth = D.objects.get("Sheet").modifiers.get("Cloth");
        cloth.settings.effector_weights.turbulence = .25;
        return true;
    ''')
    stale()
    sim(session, 'bake')
    assert sim(session, 'verify')['valid']
    for edit in ['m.collision_settings.self_friction = 2;', 'D.objects.get("Floor").collision.cloth_friction = 3;',
                 'o.vertex_groups.new({name:"Bend"}); m.settings.vertex_group_bending = "Bend";',
                 'o.vertex_groups.get("Bend").add({index:[7], weight:.75, type:"REPLACE"});']:
        script_query(session, sheet + edit + ' return true;')
        stale()
        sim(session, 'bake')
        assert sim(session, 'verify')['valid']


if __name__ == '__main__':
    assert difference([{'vertices': [[0, 0, 0]]}], [{'vertices': [[0, .001, 0]]}]) > 1e-5
    with TemporaryDirectory() as home:
        os.environ.update(BK_HOME=home, BAKU_GPU='0')
        for name, test in [('simsoft', drop), ('simrigid', drop), ('simcloth', cloth)]:
            srun(name, 'session', 'reset')
            try:
                test(name, Path(home))
            finally:
                srun(name, 'session', 'close')
