"""Run with bk and Baku 0.7.5 on PATH, or set BK and BK_BA."""

import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
from tempfile import TemporaryDirectory

GEOMETRY = 'baku-kit/geometry/v1/object/'
ROOT = 'baku-kit/geometry/v1/root/'
SCREW = GEOMETRY + 'enclosure.screw'
SCATTER = 'baku-kit/pattern/v1/object/scatter/' + SCREW
SCATTER_ROOT = 'baku-kit/pattern/v1/root/scatter/' + SCREW
SESSIONS = (
    'mixed', 'enclosure', 'vase', 'imported', 'probe', 'enclosure-rebuild',
    'enclosure-default', 'enclosure-size-a', 'enclosure-size-b', 'mixed-partial',
    'vase-rebuild',
)
ENCLOSURE_GEOMETRY = [
    ('rounded_box', 'enclosure.housing', {
        'label': 'Enclosure Housing', 'size': [0.36, 0.24, 0.16],
        'radius': 0.02, 'segments': 4, 'location': [0, 0, 0.08],
    }),
    ('extrude', 'enclosure.panel', {
        'label': 'Inset Panel', 'profile': [[0, 0], [0.18, 0], [0.18, 0.10], [0, 0.10]],
        'height': 0.006, 'location': [-0.10, -0.05, 0.16],
    }),
    ('extrude', 'enclosure.bracket', {
        'label': 'Mounting Bracket',
        'profile': [[0, 0], [0.07, 0], [0.07, 0.015], [0.02, 0.015], [0.02, 0.06], [0, 0.06]],
        'height': 0.014, 'location': [0.10, 0.03, 0.166],
    }),
    ('loft', 'enclosure.duct', {
        'label': 'Tapered Duct',
        'sections': [
            [[-0.035, -0.025, 0], [0.035, -0.025, 0], [0.035, 0.025, 0], [-0.035, 0.025, 0]],
            [[-0.02, -0.012, 0.07], [0.02, -0.012, 0.07], [0.02, 0.012, 0.07], [-0.02, 0.012, 0.07]],
        ],
        'location': [-0.13, 0.08, 0.166],
    }),
    ('sweep', 'enclosure.handle', {
        'label': 'Front Handle',
        'profile': [[-0.006, -0.006], [0.006, -0.006], [0.006, 0.006], [-0.006, 0.006]],
        'path': [[-0.06, 0, 0], [-0.06, -0.035, 0], [0.06, -0.035, 0], [0.06, 0, 0]],
        'location': [0, -0.12, 0.10],
    }),
    ('curve_mesh', 'enclosure.cable', {
        'label': 'Rear Cable',
        'curves': [[[0, 0, 0], [0.02, 0.03, 0.02], [0.04, 0.05, 0.06], [0.06, 0.06, 0.10]]],
        'radius': 0.006, 'sides': 8, 'location': [0.12, 0.06, 0.16],
    }),
    ('revolve', 'enclosure.screw', {
        'label': 'Panel Screw',
        'profile': [[0, -0.002], [0.006, -0.002], [0.006, 0.001], [0.004, 0.002], [0, 0.002]],
        'segments': 12, 'location': [-0.16, -0.10, 0.162],
    }),
]
ENCLOSURE_EXPECTED = {
    'enclosure.housing': ([0.36, 0.24, 0.16], 1200),
    'enclosure.panel': ([0.18, 0.10, 0.006], 20),
    'enclosure.bracket': ([0.07, 0.06, 0.014], 20),
    'enclosure.duct': ([0.07, 0.05, 0.07], 12),
    'enclosure.handle': ([0.132, 0.04076, 0.012], 28),
    'enclosure.cable': ([0.0703170116756778, 0.06991171226206087, 0.107992235464503], 60),
    'enclosure.screw': ([0.012, 0.012, 0.004], 72),
}

ENCLOSURE_PREVIEW = {
    'views': ['front', 'isometric'], 'target': '0,0,0.12', 'ortho_scale': '0.55',
    'resolution': 128, 'samples': 1,
}
VASE_PREVIEW = {
    'views': ['front', 'isometric'], 'target': '0,0,0.15', 'ortho_scale': '0.40',
    'resolution': 128, 'samples': 1,
}


def run(*args, error=None):
    process = subprocess.run([os.getenv('BK', 'bk'), '--json', *args], stdout=subprocess.PIPE,
                             stderr=subprocess.PIPE, text=True)
    result = json.loads(process.stdout)
    assert result['ok'] == (error is None) == (process.returncode == 0), result.get('error')
    if error:
        assert result['error']['code'] == error, result['error']
    return result


def bk(session, *args, error=None):
    return run('--session', session, *args, error=error)


def near(actual, expected, tol=1e-5, label='value'):
    assert len(actual) == len(expected), (label, actual, expected)
    assert all(abs(a - b) <= tol for a, b in zip(actual, expected)), (label, actual, expected)


def approx(actual, expected, tol=1e-5, label='value'):
    assert abs(actual - expected) <= tol, (label, actual, expected)


def png_size(path):
    data = Path(path).read_bytes()[:24]
    assert data[:8] == b'\x89PNG\r\n\x1a\n', path
    assert data[12:16] == b'IHDR', path
    return struct.unpack('>II', data[16:24])


def sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def inspect(session):
    scene = bk(session, 'inspect')['data']
    assert scene['complete'] is True
    assert scene['duplicate_ids'] == []
    assert scene['scale'] == 1
    return scene


def parts(scene):
    return {part['id']: part for part in scene['parts']}


def assert_clean(part):
    assert part['evaluated'] is True, part['id']
    for issue in part['issues'].values():
        assert issue['count'] == 0, (part['id'], issue)


def preview(session, camera):
    data = bk(session, 'preview', '--no-preset', '--view', ','.join(camera['views']),
              '--target', camera['target'], '--ortho-scale', camera['ortho_scale'],
              '--resolution', str(camera['resolution']), '--samples', str(camera['samples']))['data']
    settings = data['settings']
    assert settings['views'] == camera['views']
    near(settings['target'], [float(value) for value in camera['target'].split(',')], 1e-9)
    assert settings['resolution'] == camera['resolution']
    assert settings['samples'] == camera['samples']
    assert settings['mode'] == 'orthographic'
    assert settings['wireframe'] is False
    approx(settings['ortho_scale'], float(camera['ortho_scale']), 1e-9)
    images = {}
    for view in camera['views']:
        path = Path(data['views'][view]['paths']['render'])
        assert path.is_file(), path
        assert png_size(path) == (camera['resolution'], camera['resolution']), path
        images[view] = str(path)
    assert len(set(images.values())) == len(camera['views'])
    assert Path(data['paths']['contact_sheet']).is_file()
    assert Path(data['paths']['manifest']).is_file()
    hashes = {view: sha256(path) for view, path in images.items()}
    assert len(set(hashes.values())) == len(camera['views'])
    return {
        'settings': settings, 'images': images, 'hashes': hashes,
        'contact_sheet': data['paths']['contact_sheet'], 'manifest': data['paths']['manifest'],
    }


def picking_preview(session, view, target, ortho_scale, out_dir, prefix='picking',
                    passes=('id', 'depth', 'normal', 'silhouette'), section=None):
    options = {
        'view': view, 'target': target, 'ortho_scale': ortho_scale, 'resolution': 128,
        'out_dir': str(out_dir), 'prefix': prefix, 'passes': list(passes),
    }
    if section is not None:
        options['section'] = section
    data = bk(session, 'picking', 'preview', json.dumps(options))['data']
    assert data['ok'] is True and data['read_only'] is True and data['changed'] is False
    assert set(data['passes']) == set(passes)
    for name, meta in data['passes'].items():
        path = Path(meta['path'])
        assert path == out_dir.resolve() / f'{prefix}-{name}.png', (path, name)
        assert path.is_file() and png_size(path) == (128, 128)
        assert meta['width'] == 128 and meta['height'] == 128
        assert meta['bytes'] == path.stat().st_size
    return data


def near_value(actual, expected, tol=1e-5, label='value'):
    if isinstance(expected, dict):
        assert isinstance(actual, dict) and set(actual) == set(expected), label
        for key in expected:
            near_value(actual[key], expected[key], tol, f'{label}.{key}')
    elif isinstance(expected, list):
        assert isinstance(actual, list) and len(actual) == len(expected), label
        for index, (left, right) in enumerate(zip(actual, expected)):
            near_value(left, right, tol, f'{label}[{index}]')
    elif isinstance(expected, (int, float)) and not isinstance(expected, bool):
        assert isinstance(actual, (int, float)) and not isinstance(actual, bool), label
        approx(actual, expected, tol, label)
    else:
        assert actual == expected, (label, actual, expected)


def compare_inspections(source, rebuilt, label='inspect'):
    assert source['complete'] is True and rebuilt['complete'] is True
    assert rebuilt['duplicate_ids'] == []
    assert rebuilt['scale'] == source['scale']
    source_parts = parts(source)
    rebuilt_parts = parts(rebuilt)
    assert set(source_parts) == set(rebuilt_parts), label
    for part_id, expected in source_parts.items():
        actual = rebuilt_parts[part_id]
        for key in ('id', 'label', 'name', 'parent', 'type', 'evaluated', 'triangles',
                    'geometry', 'issues'):
            assert actual[key] == expected[key], (label, part_id, key)
        if expected['bounds'] is None:
            assert actual['bounds'] is None, (label, part_id)
        else:
            near_value(actual['bounds'], expected['bounds'], 1e-5, f'{label}.{part_id}.bounds')
        near_value(actual['matrix'], expected['matrix'], 1e-5, f'{label}.{part_id}.matrix')
    near_value(rebuilt['dimensions'], source['dimensions'], 1e-5, f'{label}.dimensions')
    assert rebuilt['triangles'] == source['triangles'], label


def compare_preview(session, reference, camera, view, changed=False):
    data = bk(session, 'compare', str(reference), '--no-preset', '--view', view,
              '--target', camera['target'], '--ortho-scale', camera['ortho_scale'],
              '--resolution', str(camera['resolution']), '--samples', str(camera['samples']),
              '--opacity', '1')['data']
    settings = data['settings']
    assert settings['views'] == [view]
    near(settings['target'], [float(value) for value in camera['target'].split(',')], 1e-9)
    approx(settings['ortho_scale'], float(camera['ortho_scale']), 1e-9)
    assert settings['resolution'] == camera['resolution'] and settings['samples'] == camera['samples']
    diff = data['diff']
    assert diff['total_pixels'] == camera['resolution'] ** 2
    assert diff['opacity'] == 1
    if changed:
        assert diff['changed_pixels'] > 0 and diff['max_channel_delta'] > 0, diff
    else:
        assert diff['changed_pixels'] == 0 and diff['max_channel_delta'] == 0, diff
        assert diff['mean_channel_delta'] == 0, diff
    paths = {key: data['paths'][key] for key in ('left', 'right', 'overlay', 'difference')}
    assert all(Path(path).is_file() for path in paths.values())
    return {'diff': diff, 'paths': paths}


def build_geometry(session, geometry):
    for op, part, options in geometry:
        result = bk(session, 'geometry', op, part, json.dumps(options))['data']['result']
        assert result['ok'] is True and result['operation'] == op


def replace_once(text, old, new):
    assert text.count(old) == 1, old
    return text.replace(old, new, 1)


def codegen(session, variant, out_path, error=None, force=False):
    args = ['codegen', variant, '--out', str(out_path)]
    if force:
        args.append('--force')
    return bk(session, *args, error=error)['data']


def run_generated(session, script, overrides=()):
    bk(session, 'session', 'reset')
    args = ['run', str(script)]
    for value in overrides:
        args += ['--set', value]
    data = bk(session, *args)['data']
    assert data['result']['ok'] is True
    assert data['result']['generated'] is True
    assert data['result']['changed'] is True
    return data


def edit_enclosure_script(script):
    edited = replace_once(
        script,
        'const bkDefaults = {\n',
        'const bkDefaults = {\n'
        '  enclosure_housing_width_scale: 1,\n'
        '  enclosure_housing_height_scale: 1,\n',
    )
    edited = replace_once(
        edited,
        '    label: bkParam("enclosure_housing_label"),\n',
        '    label: bkParam("enclosure_housing_label") + " (hand edited)",\n',
    )
    edited = replace_once(
        edited,
        '    size: bkParam("enclosure_housing_size"),\n',
        '    size: bkParam("enclosure_housing_size").map((value, axis) =>\n'
        '      axis === 0 ? value * bkParam("enclosure_housing_width_scale") :\n'
        '      axis === 2 ? value * bkParam("enclosure_housing_height_scale") : value),\n',
    )
    assert edited != script
    return edited


def mixed(root):
    session = 'mixed'
    bk(session, 'session', 'reset')
    geometry = ENCLOSURE_GEOMETRY
    build_geometry(session, geometry)

    inset = {
        'selection': {'by': 'normal', 'normal': [0, 0, 1], 'min_dot': 0.9},
        'thickness': 0.025, 'depth': -0.004,
    }
    edited = bk(session, 'edit', 'inset', GEOMETRY + 'enclosure.panel', json.dumps(inset))['data']['result']
    assert edited['ok'] is True
    assert edited['result']['selected_faces'] == 2
    assert edited['result']['after']['faces'] == 12

    scatter = {
        'surface': GEOMETRY + 'enclosure.panel', 'label': 'Panel Fastener',
        'count': 8, 'seed': 20261219, 'align': True, 'offset': 0.002,
    }
    patterned = bk(session, 'pattern', 'scatter', SCREW, json.dumps(scatter))['data']['result']
    assert patterned['ok'] is True and patterned['operation'] == 'scatter'
    assert patterned['source']['id'] == SCREW
    assert patterned['surface']['id'] == GEOMETRY + 'enclosure.panel'
    assert patterned['params']['surface'] == GEOMETRY + 'enclosure.panel'
    assert patterned['counts'] == {'objects': 9, 'meshes': 8, 'materials': 0, 'copies': 8}
    objects = patterned['objects'][1:]
    assert [obj['bk_id'] for obj in objects] == [f'{SCATTER}/{index:04d}' for index in range(1, 9)]
    assert sum(1 for obj in objects if obj['surface_normal'][2] > 0.9) >= 1

    scene = inspect(session)
    items = parts(scene)
    keys = [part for _, part, _ in geometry]
    mesh_ids = {GEOMETRY + key for key in keys} | {f'{SCATTER}/{index:04d}' for index in range(1, 9)}
    empty_ids = {ROOT + key for key in keys} | {SCATTER_ROOT}
    assert set(items) == mesh_ids | empty_ids
    assert len(scene['parts']) == 23
    assert scene['triangles'] == 1988
    near(scene['dimensions'], [0.3653247132897377, 0.28660596907138824, 0.26274538040161133],
         1e-4, 'enclosure dimensions')
    expected = ENCLOSURE_EXPECTED
    for key, (dimensions, triangles) in expected.items():
        item = items[GEOMETRY + key]
        assert item['type'] == 'MESH' and item['parent'] == ROOT + key
        assert item['triangles'] == triangles
        near(item['dimensions'], dimensions, 1e-4, key)
        assert_clean(item)
        parent = items[ROOT + key]
        assert parent['type'] == 'EMPTY' and parent['parent'] is None
    for index in range(1, 9):
        copy = items[f'{SCATTER}/{index:04d}']
        assert copy['type'] == 'MESH' and copy['parent'] == SCATTER_ROOT
        assert copy['triangles'] == 72
        assert_clean(copy)
    assert items[SCATTER_ROOT]['type'] == 'EMPTY' and items[SCATTER_ROOT]['parent'] is None

    history = bk(session, 'history')['data']
    assert history['sequence'] == 10
    assert history['pending'] == []
    assert history['branch'] == 'main'
    ancestry = history['ancestry']
    assert [entry['operation']['kind'] for entry in ancestry] == ['baseline'] + ['geometry'] * 7 + ['edit', 'pattern']
    assert all(entry['recorded'] is True and entry['gaps'] == [] for entry in ancestry)
    assert [entry['operation']['params']['op'] for entry in ancestry[1:8]] == [op for op, _, _ in geometry]
    assert [entry['operation']['params']['part'] for entry in ancestry[1:8]] == keys
    assert ancestry[8]['operation']['params']['action'] == 'inset'
    assert ancestry[8]['operation']['params']['target'] == GEOMETRY + 'enclosure.panel'
    assert ancestry[9]['operation']['params']['surface'] == GEOMETRY + 'enclosure.panel'
    assert ancestry[9]['operation']['params']['seed'] == 20261219
    assert ancestry[9]['operation']['params']['count'] == 8

    blend = root / 'mixed.blend'
    bk(session, 'session', 'save', str(blend))
    bk(session, 'session', 'close')
    bk(session, 'session', 'open', str(blend))
    assert inspect(session) == scene

    visual = preview(session, ENCLOSURE_PREVIEW)
    out_dir = root / 'picking' / 'mixed'
    pick_view = picking_preview(session, 'front', [0, 0, 0.12], 0.55, out_dir)
    state = pick_view['state']
    assert state['schema'] == 'bk-picking-state/2'
    assert state['preview_kind'] == 'geometry' and state['pickable'] is True and state['section'] is None
    assert state['frame'] == 1 and state['resolution'] == 128
    assert state['geometry']['parts'] == 15
    assert state['geometry']['triangles'] == 1988
    assert state['geometry']['unit_scale_length'] == 1
    assert len(state['geometry']['visible_objects']) == 15
    legend = {entry['part']['id'] for entry in pick_view['passes']['id']['legend']}
    assert legend == mesh_ids
    assert pick_view['passes']['silhouette']['visible_pixels'] == 3501
    assert pick_view['passes']['depth']['depth_range']['near_m'] is not None
    assert pick_view['passes']['depth']['depth_range']['far_m'] is not None

    picked = bk(session, 'picking', 'pick', json.dumps({'state': state, 'point': [64.5, 64.5]}))['data']
    assert picked['hit'] is True
    assert picked['part']['id'] == GEOMETRY + 'enclosure.housing'
    near(picked['normal'], [0, -1, 0], 1e-6)
    approx(picked['point_m'][1], -0.12, 1e-4)
    assert picked['state_token'] == state['token']

    box = bk(session, 'picking', 'box', json.dumps({'state': state, 'rect': [40, 40, 90, 90]}))['data']
    assert box['pixels'] == {'width': 50, 'height': 50, 'count': 2500}
    assert box['visible_pixels'] == 1853
    visible_parts = {entry['part']['id']: entry for entry in box['parts']}
    assert visible_parts[GEOMETRY + 'enclosure.housing']['visible_pixels'] == 1660
    assert GEOMETRY + 'enclosure.panel' in visible_parts
    assert all(entry['visible_pixels'] > 0 for entry in box['parts'])

    selected = bk(session, 'select', GEOMETRY + 'enclosure.panel', '--selection',
                  json.dumps({'by': 'normal', 'normal': [0, 0, 1], 'min_dot': 0.9}))['data']
    assert selected['summary']['faces'] == {'selected': 6, 'total': 12}
    assert selected['summary']['edges'] == {'selected': 13, 'total': 22}
    assert selected['summary']['vertices'] == {'selected': 8, 'total': 12}
    assert bk(session, 'history')['data']['sequence'] == 10

    source_history = bk(session, 'history')['data']
    out_path = root / 'mixed-history.js'
    generated = codegen(session, 'main', out_path)
    assert generated['written'] is True and Path(generated['out']).is_file()
    assert generated['branch'] == 'main' and generated['empty_start'] is True
    assert generated['source'] == {'kind': 'branch', 'name': 'main'}
    report = generated['report']
    assert report['schema'] == 'bk.codegen.report/1'
    assert report['status'] == 'partial' and report['complete'] is False
    assert report['empty_start'] is True and report['branch'] == 'main' and report['tip_branch'] == 'main'
    assert report['tip'] == 'rev-000010'
    assert [entry['kind'] for entry in report['emitted']] == ['geometry'] * 7
    assert [entry['action'] for entry in report['emitted']] == [op for op, _, _ in geometry]
    assert report['warnings'] == []
    assert len(report['omitted']) == 2
    inset_omission, pattern_omission = report['omitted']
    assert inset_omission['kind'] == 'edit' and inset_omission['action'] == 'inset'
    assert inset_omission['reason_code'] == 'unsupported_action'
    assert inset_omission['parts'] == [GEOMETRY + 'enclosure.panel']
    assert inset_omission['sequence'] == 9 and inset_omission['blocked_by'] == []
    assert pattern_omission['kind'] == 'pattern' and pattern_omission['action'] is None
    assert pattern_omission['reason_code'] == 'unsupported_kind'
    assert pattern_omission['sequence'] == 10 and pattern_omission['blocked_by'] == []
    script_text = out_path.read_text()
    assert '// Status: partial (complete=false, empty_start=true); emitted steps: 7; omitted revisions: 2' in script_text
    assert 'pattern' not in script_text and 'inset' not in script_text
    assert script_text.count('return await bkMain();') == 1

    partial = run_generated('mixed-partial', out_path)
    assert partial['result']['steps'] == 7
    partial_scene = inspect('mixed-partial')
    partial_items = parts(partial_scene)
    assert set(partial_items) == {GEOMETRY + key for key in keys} | {ROOT + key for key in keys}
    assert partial_scene['triangles'] == 1404
    assert partial_items[GEOMETRY + 'enclosure.panel']['triangles'] == 12
    assert SCATTER_ROOT not in partial_items
    for key in keys:
        if key == 'enclosure.panel':
            continue
        assert partial_items[GEOMETRY + key]['geometry'] == items[GEOMETRY + key]['geometry']
        near_value(partial_items[GEOMETRY + key]['bounds'], items[GEOMETRY + key]['bounds'],
                   1e-5, key)
    assert inspect(session) == scene
    assert bk(session, 'history')['data'] == source_history
    bk(session, 'session', 'close')
    return {
        'blend': str(blend), 'inspect': scene, 'history': history,
        'preview': visual, 'picking': pick_view, 'picked': picked, 'box': box,
        'selection': selected, 'picking_dir': str(out_dir),
        'codegen': generated, 'partial': {'run': partial, 'inspect': partial_scene},
    }


def enclosure(root):
    session = 'enclosure'
    bk(session, 'session', 'reset')
    geometry = ENCLOSURE_GEOMETRY
    build_geometry(session, geometry)
    keys = [part for _, part, _ in geometry]

    scene = inspect(session)
    items = parts(scene)
    assert set(items) == {GEOMETRY + key for key in keys} | {ROOT + key for key in keys}
    assert len(scene['parts']) == 14
    assert scene['triangles'] == 1404
    near(scene['dimensions'], [0.3653247132897377, 0.28660596907138824, 0.26274538040161133],
         1e-4, 'enclosure dimensions')
    expected = dict(ENCLOSURE_EXPECTED)
    expected['enclosure.panel'] = ([0.18, 0.10, 0.006], 12)
    for key, (dimensions, triangles) in expected.items():
        item = items[GEOMETRY + key]
        assert item['type'] == 'MESH' and item['parent'] == ROOT + key
        assert item['triangles'] == triangles
        near(item['dimensions'], dimensions, 1e-4, key)
        assert_clean(item)
        parent = items[ROOT + key]
        assert parent['type'] == 'EMPTY' and parent['parent'] is None

    history = bk(session, 'history')['data']
    assert history['sequence'] == 8 and history['pending'] == []
    assert history['branch'] == 'main'
    ancestry = history['ancestry']
    assert [entry['operation']['kind'] for entry in ancestry] == ['baseline'] + ['geometry'] * 7
    assert all(entry['recorded'] is True and entry['gaps'] == [] for entry in ancestry)
    assert [entry['operation']['params']['op'] for entry in ancestry[1:]] == [op for op, _, _ in geometry]
    assert [entry['operation']['params']['part'] for entry in ancestry[1:]] == keys

    visual = preview(session, ENCLOSURE_PREVIEW)
    source_history = bk(session, 'history')['data']
    out_path = root / 'enclosure.js'
    generated = codegen(session, 'main', out_path)
    assert generated['written'] is True and Path(generated['out']).is_file()
    assert generated['branch'] == 'main' and generated['empty_start'] is True
    assert generated['source'] == {'kind': 'branch', 'name': 'main'}
    report = generated['report']
    assert report['schema'] == 'bk.codegen.report/1'
    assert report['status'] == 'complete' and report['complete'] is True
    assert report['empty_start'] is True and report['branch'] == 'main' and report['tip_branch'] == 'main'
    assert report['tip'] == 'rev-000008'
    assert [entry['kind'] for entry in report['emitted']] == ['geometry'] * 7
    assert [entry['action'] for entry in report['emitted']] == [op for op, _, _ in geometry]
    assert report['omitted'] == [] and report['warnings'] == []
    parameter_names = [parameter['name'] for parameter in report['parameters']]
    assert 'enclosure_housing_size' in parameter_names
    assert 'enclosure_housing_radius' in parameter_names
    assert 'enclosure_housing_segments' in parameter_names
    assert all(key.replace('.', '_') + '_label' in parameter_names for key in keys)
    script_text = out_path.read_text()
    assert '// Status: complete (complete=true, empty_start=true); emitted steps: 7; omitted revisions: 0' in script_text
    assert script_text.count('return await bkMain();') == 1
    assert script_text.index('const bkDefaults = {') < script_text.index('function bkGeometrySpec_')
    for entry in report['emitted']:
        assert f'function {entry["function"]}(' in script_text
    for key in keys:
        assert f'// --- Part: {key} ' in script_text
    assert '  enclosure_housing_size: [0.36, 0.24, 0.16],' in script_text
    bk(session, 'run', str(out_path), '--set', 'enclosure_housing_segments=8deg', error='INVALID_OVERRIDE')
    bk(session, 'run', str(out_path), '--set', 'enclosure_housing_radius=1deg', error='INVALID_OVERRIDE')
    assert inspect(session) == scene and bk(session, 'history')['data'] == source_history

    rebuild = run_generated('enclosure-rebuild', out_path)
    assert rebuild['result']['steps'] == 7
    near(rebuild['dimensions'], scene['dimensions'], 1e-5, 'rebuild dimensions')
    rebuilt_scene = inspect('enclosure-rebuild')
    compare_inspections(scene, rebuilt_scene, 'enclosure rebuild')
    rebuilt_history = bk('enclosure-rebuild', 'history')['data']
    assert rebuilt_history['sequence'] == 2 and rebuilt_history['empty_start'] is True
    assert [entry['operation']['kind'] for entry in rebuilt_history['ancestry']] == ['baseline', 'script']
    assert rebuilt_history['ancestry'][1]['recorded'] is False
    assert rebuilt_history['ancestry'][1]['gaps']
    rebuild_previews = {
        view: compare_preview('enclosure-rebuild', visual['images'][view], ENCLOSURE_PREVIEW, view)
        for view in ENCLOSURE_PREVIEW['views']
    }

    edited_text = edit_enclosure_script(script_text)
    edited_path = root / 'enclosure-edited.js'
    edited_path.write_text(edited_text)
    edited_hash = sha256(edited_path)

    default = run_generated('enclosure-default', edited_path)
    assert default['result']['steps'] == 7
    default_scene = inspect('enclosure-default')
    edited_label = 'Enclosure Housing (hand edited)'
    housing_id = GEOMETRY + 'enclosure.housing'
    default_items = parts(default_scene)
    for key in keys:
        source_item = items[GEOMETRY + key]
        actual = default_items[GEOMETRY + key]
        for field in ('id', 'name', 'parent', 'type', 'evaluated', 'triangles', 'geometry', 'issues'):
            assert actual[field] == source_item[field], (key, field)
        near_value(actual['bounds'], source_item['bounds'], 1e-5, key + '.bounds')
        near_value(actual['matrix'], source_item['matrix'], 1e-5, key + '.matrix')
        assert actual['label'] == (edited_label if key == 'enclosure.housing' else source_item['label'])
    near(default_scene['dimensions'], scene['dimensions'], 1e-5, 'edited default dimensions')
    default_previews = {
        view: compare_preview('enclosure-default', visual['images'][view], ENCLOSURE_PREVIEW, view)
        for view in ENCLOSURE_PREVIEW['views']
    }

    sizes = [
        ('enclosure-size-a', ['enclosure_housing_width_scale=1.25',
                              'enclosure_housing_height_scale=1.15'], 1.25, 1.15),
        ('enclosure-size-b', ['enclosure_housing_width_scale=0.8',
                              'enclosure_housing_height_scale=0.85'], 0.8, 0.85),
    ]
    size_results = {}
    for size_session, overrides, width_scale, height_scale in sizes:
        run_data = run_generated(size_session, edited_path, overrides)
        assert run_data['result']['steps'] == 7
        size_scene = inspect(size_session)
        size_items = parts(size_scene)
        housing = size_items[housing_id]
        assert housing['label'] == edited_label
        near(housing['dimensions'], [0.36 * width_scale, 0.24, 0.16 * height_scale], 1e-4,
             f'{size_session} housing dimensions')
        for key in keys:
            if key == 'enclosure.housing':
                continue
            for field in ('label', 'parent', 'triangles', 'geometry', 'issues'):
                assert size_items[GEOMETRY + key][field] == items[GEOMETRY + key][field], (
                    size_session, key, field)
            near_value(size_items[GEOMETRY + key]['bounds'], items[GEOMETRY + key]['bounds'],
                       1e-5, f'{size_session}.{key}.bounds')
        size_compare = compare_preview(size_session, visual['images']['front'],
                                       ENCLOSURE_PREVIEW, 'front', changed=True)
        size_results[size_session] = {'run': run_data, 'inspect': size_scene, 'compare': size_compare}

    assert sha256(edited_path) == edited_hash
    refused = bk(session, 'codegen', 'main', '--out', str(edited_path), error='OUTPUT_EXISTS')['error']
    assert refused['code'] == 'OUTPUT_EXISTS'
    assert sha256(edited_path) == edited_hash
    assert inspect(session) == scene and bk(session, 'history')['data'] == source_history
    bk(session, 'session', 'close')
    return {
        'inspect': scene, 'history': history, 'preview': visual, 'codegen': generated,
        'rebuild': {
            'run': rebuild, 'inspect': rebuilt_scene, 'history': rebuilt_history,
            'previews': rebuild_previews,
        },
        'hand_edit': {
            'path': str(edited_path), 'hash': edited_hash,
            'default': {'run': default, 'inspect': default_scene, 'previews': default_previews},
            'sizes': size_results,
        },
        'source_unchanged': True,
    }


def vase(root):
    session = 'vase'
    bk(session, 'session', 'reset')
    profile = [
        [0, 0], [0.06, 0], [0.08, 0.02], [0.095, 0.10], [0.08, 0.19],
        [0.055, 0.26], [0.052, 0.30], [0.046, 0.30], [0.046, 0.29], [0.05, 0.25],
        [0.073, 0.185], [0.087, 0.10], [0.073, 0.028], [0.068, 0.022], [0, 0.022],
    ]
    result = bk(session, 'geometry', 'revolve', 'vase.body', json.dumps({
        'label': 'Hollow Vase', 'profile': profile, 'segments': 48,
    }))['data']['result']
    assert result['ok'] is True and result['operation'] == 'revolve'
    derived = result['derived']
    near(derived['dimensions'], [0.19, 0.19, 0.30], 1e-5, 'vase derived dimensions')
    assert derived['triangles'] == 1248
    assert derived['profile_points'] == len(profile)
    assert derived['profile_closed'] is False
    approx(derived['max_radius'], 0.095, 1e-6)
    approx(derived['height'], 0.30, 1e-6)

    scene = inspect(session)
    items = parts(scene)
    assert set(items) == {GEOMETRY + 'vase.body', ROOT + 'vase.body'}
    near(scene['dimensions'], [0.19, 0.19, 0.30], 1e-5, 'vase dimensions')
    assert scene['triangles'] == 1248
    body = items[GEOMETRY + 'vase.body']
    assert body['type'] == 'MESH' and body['parent'] == ROOT + 'vase.body'
    assert body['label'] == 'Hollow Vase' and body['triangles'] == 1248
    assert_clean(body)

    history = bk(session, 'history')['data']
    assert history['sequence'] == 2 and history['pending'] == []
    ancestry = history['ancestry']
    assert [entry['operation']['kind'] for entry in ancestry] == ['baseline', 'geometry']
    assert ancestry[1]['recorded'] is True and ancestry[1]['gaps'] == []
    assert ancestry[1]['operation']['params']['op'] == 'revolve'
    assert ancestry[1]['operation']['params']['part'] == 'vase.body'
    assert len(ancestry[1]['operation']['params']['profile']) == len(profile)
    assert ancestry[1]['operation']['params']['segments'] == 48

    blend = root / 'vase.blend'
    bk(session, 'session', 'save', str(blend))
    bk(session, 'session', 'close')
    bk(session, 'session', 'open', str(blend))
    assert inspect(session) == scene

    visual = preview(session, VASE_PREVIEW)
    out_dir = root / 'picking' / 'vase'
    top = picking_preview(session, 'top', [0, 0, 0.15], 0.40, out_dir, prefix='top')
    state = top['state']
    assert state['geometry']['parts'] == 1 and state['geometry']['triangles'] == 1248
    assert state['geometry']['visible_objects'] == ['BK_Geometry_vase.body']
    assert top['passes']['silhouette']['visible_pixels'] == 2876

    center = bk(session, 'picking', 'pick', json.dumps({'state': state, 'point': [64.5, 64.5]}))['data']
    assert center['hit'] is True and center['part']['id'] == GEOMETRY + 'vase.body'
    near(center['normal'], [0, 0, 1], 1e-6)
    approx(center['point_m'][2], 0.022, 1e-3, 'vase inner floor height')
    rim = bk(session, 'picking', 'pick', json.dumps({'state': state, 'point': [79.5, 64.5]}))['data']
    assert rim['hit'] is True and rim['part']['id'] == GEOMETRY + 'vase.body'
    near(rim['normal'], [0, 0, 1], 1e-6)
    approx(rim['point_m'][2], 0.30, 1e-3, 'vase rim height')
    background = bk(session, 'picking', 'pick', json.dumps({'state': state, 'point': [5.5, 5.5]}))['data']
    assert background['hit'] is False and background['part'] is None

    section = picking_preview(session, 'front', [0, 0, 0.15], 0.40, out_dir, prefix='section',
                              passes=('section',), section={'axis': 'y', 'value': 0})
    section_state = section['state']
    assert section_state['preview_kind'] == 'section' and section_state['pickable'] is False
    near(section_state['section']['plane']['normal'], [0, 1, 0], 1e-9)
    assert section_state['section']['keep'] == 'negative'
    meta = section['passes']['section']
    assert meta['contour_segments'] > 0 and meta['contour_length_m'] > 0
    assert meta['contour_pixels'] > 0 and meta['kept_pixels'] > 0
    rejected = bk(session, 'picking', 'pick', json.dumps({'state': section_state, 'point': [64.5, 64.5]}),
                  error='SECTION_PICK_UNSUPPORTED')['error']
    assert rejected['details']['preview_kind'] == 'section'
    assert rejected['details']['pickable'] is False
    assert bk(session, 'history')['data']['sequence'] == 2

    source_history = bk(session, 'history')['data']
    out_path = root / 'vase.js'
    generated = codegen(session, 'main', out_path)
    assert generated['written'] is True and Path(generated['out']).is_file()
    assert generated['branch'] == 'main' and generated['empty_start'] is True
    assert generated['source'] == {'kind': 'branch', 'name': 'main'}
    report = generated['report']
    assert report['schema'] == 'bk.codegen.report/1'
    assert report['status'] == 'complete' and report['complete'] is True
    assert report['empty_start'] is True and report['branch'] == 'main' and report['tip_branch'] == 'main'
    assert report['tip'] == 'rev-000002'
    assert len(report['emitted']) == 1 and report['emitted'][0]['kind'] == 'geometry'
    assert report['emitted'][0]['action'] == 'revolve'
    assert report['omitted'] == [] and report['warnings'] == []
    script_text = out_path.read_text()
    assert '// Status: complete (complete=true, empty_start=true); emitted steps: 1; omitted revisions: 0' in script_text
    assert script_text.count('return await bkMain();') == 1
    assert script_text.index('const bkDefaults = {') < script_text.index('function bkGeometrySpec_')
    assert f'function {report["emitted"][0]["function"]}(' in script_text
    assert '// --- Part: vase.body ' in script_text
    assert '  vase_body_label: "Hollow Vase",' in script_text
    assert inspect(session) == scene and bk(session, 'history')['data'] == source_history

    rebuild = run_generated('vase-rebuild', out_path)
    assert rebuild['result']['steps'] == 1
    near(rebuild['dimensions'], scene['dimensions'], 1e-5, 'vase rebuild dimensions')
    rebuilt_scene = inspect('vase-rebuild')
    compare_inspections(scene, rebuilt_scene, 'vase rebuild')
    rebuild_previews = {
        view: compare_preview('vase-rebuild', visual['images'][view], VASE_PREVIEW, view)
        for view in VASE_PREVIEW['views']
    }
    glb = root / 'vase.glb'
    bk(session, 'export', str(glb))
    assert glb.is_file() and glb.stat().st_size > 1000
    assert inspect(session) == scene and bk(session, 'history')['data'] == source_history
    bk(session, 'session', 'close')
    return {
        'blend': str(blend), 'inspect': scene, 'history': history,
        'preview': visual, 'picking': top, 'center': center, 'rim': rim,
        'section': section, 'picking_dir': str(out_dir),
        'codegen': generated,
        'rebuild': {'run': rebuild, 'inspect': rebuilt_scene, 'previews': rebuild_previews},
        'glb': str(glb),
    }


def import_only(root, glb):
    session = 'imported'
    bk(session, 'session', 'reset')
    bk(session, 'import', str(glb))
    scene = inspect(session)
    assert scene['parts']
    history = bk(session, 'history')['data']
    assert history['sequence'] == 2 and history['pending'] == []
    ancestry = history['ancestry']
    assert [entry['operation']['kind'] for entry in ancestry] == ['baseline', 'import']
    assert ancestry[1]['recorded'] is True
    assert ancestry[1]['operation']['params']['action'] == 'import'
    assert Path(ancestry[1]['operation']['params']['path']).resolve() == glb.resolve()

    out_path = root / 'imported.js'
    assert not out_path.exists()
    generated = codegen(session, 'main', out_path)
    assert generated['written'] is False and generated['out'] is None
    assert generated['branch'] == 'main' and generated['empty_start'] is True
    assert generated['source'] == {'kind': 'branch', 'name': 'main'}
    report = generated['report']
    assert report['schema'] == 'bk.codegen.report/1'
    assert report['status'] == 'nothing' and report['complete'] is False
    assert report['empty_start'] is True and report['emitted'] == []
    assert len(report['omitted']) == 1
    omission = report['omitted'][0]
    assert omission['kind'] == 'import' and omission['action'] == 'import'
    assert omission['reason_code'] == 'external_import'
    assert omission['sequence'] == 2 and omission['blocked_by'] == []
    assert len(report['warnings']) == 1 and 'external import' in report['warnings'][0]
    assert not out_path.exists()

    sentinel = root / 'imported-existing.js'
    sentinel.write_text('// keep existing\n')
    again = codegen(session, 'main', sentinel)
    assert again['written'] is False and again['out'] is None
    assert again['report']['status'] == 'nothing'
    assert sentinel.read_text() == '// keep existing\n'
    assert inspect(session) == scene and bk(session, 'history')['data'] == history
    bk(session, 'session', 'close')
    return {
        'inspect': scene, 'history': history, 'codegen': generated,
        'existing_preserved': True,
    }


def probe(root):
    session = 'probe'
    bk(session, 'session', 'reset')
    bk(session, 'geometry', 'revolve', 'bad', json.dumps({
        'part': 'other', 'profile': [[0, 0], [0.01, 0], [0.01, 0.01]],
    }), error='INVALID_ARGUMENT')
    assert bk(session, 'history')['data']['sequence'] == 0

    plate = GEOMETRY + 'probe.plate'
    bk(session, 'geometry', 'extrude', 'probe.plate', json.dumps({
        'profile': [[0, 0], [0.2, 0], [0.2, 0.1], [0, 0.1]],
        'height': 0.02, 'location': [-0.1, -0.05, 0],
    }))
    out_dir = root / 'picking' / 'probe'
    front = picking_preview(session, 'front', [0, 0, 0.01], 0.30, out_dir, prefix='front',
                            passes=('id', 'silhouette'))
    state = front['state']
    picked = bk(session, 'picking', 'pick', json.dumps({'state': state, 'point': [64.5, 64.5]}))['data']
    assert picked['hit'] is True and picked['part']['id'] == plate
    near(picked['normal'], [0, -1, 0], 1e-6)
    box = bk(session, 'picking', 'box', json.dumps({'state': state, 'rect': [50, 50, 78, 78]}))['data']
    assert box['pixels'] == {'width': 28, 'height': 28, 'count': 784}
    assert box['visible_pixels'] == 224
    approx(box['coverage'], 224 / 784, 1e-9)
    assert box['parts'][0]['part']['id'] == plate
    assert box['parts'][0]['faces'] == {'count': 1, 'samples': [0]}

    selection = bk(session, 'picking', 'selection', json.dumps({
        'state': state, 'point': [64.5, 64.5],
    }))['data']
    assert selection['ok'] is True and selection['kind'] == 'point'
    assert len(selection['selections']) == 1
    entry = selection['selections'][0]
    assert entry['target'] == plate and entry['selection']['by'] == 'region'
    applied = bk(session, 'select', plate, '--selection', json.dumps(entry['selection']))['data']
    assert applied['summary']['faces'] == {'selected': 1, 'total': 8}
    assert applied['summary']['edges'] == {'selected': 4, 'total': 14}
    assert applied['summary']['vertices'] == {'selected': 4, 'total': 8}
    assert bk(session, 'history')['data']['sequence'] == 2

    top = picking_preview(session, 'top', [0, 0, 0.01], 0.30, out_dir, prefix='top', passes=('id',))
    stale = bk(session, 'picking', 'pick', json.dumps({'state': state, 'point': [64.5, 64.5]}),
               error='STALE_PICK')['error']
    assert 'projection' in stale['details']['changed']
    bk(session, 'geometry', 'rounded_box', 'probe.block', json.dumps({
        'size': [0.05, 0.05, 0.05], 'location': [0.2, 0, 0.025],
    }))
    assert bk(session, 'history')['data']['sequence'] == 3
    stale = bk(session, 'picking', 'pick', json.dumps({'state': top['state'], 'point': [64.5, 64.5]}),
               error='STALE_PICK')['error']
    assert 'geometry' in stale['details']['changed']
    bk(session, 'edit', 'transform', plate, json.dumps({
        'selection': {'by': 'area', 'min': 0}, 'translate': [0, 0, 0.04],
    }))
    bk(session, 'edit', 'transform', plate, '{"translate":[0.02,0,0]}')
    script = root / 'probe.js'
    report = codegen(session, 'main', script)['report']
    assert '// Required runtime: Baku 0.7.5\n' in script.read_text()
    assert report['status'] == 'partial'
    unsupported, blocked = report['omitted']
    assert unsupported['reason_code'] == 'unsupported_selector'
    assert blocked['reason_code'] == 'dependency_blocked'
    assert blocked['blocked_by'] == [unsupported['revision']]
    bk(session, 'uv', 'seams', plate, '{"selection":{"by":"edge_angle","min_degrees":30}}')
    bk(session, 'uv', 'unwrap', plate)
    bk(session, 'uv', 'pack', plate, '{"resolution":256,"margin_px":8}')
    packed = bk(session, 'history')['data']
    assert [r['operation']['params']['op'] for r in packed['ancestry'][-3:]] == ['seams', 'unwrap', 'pack']
    uv = bk(session, 'uv', 'report', plate, '{"resolution":256}')['data']
    assert uv['read_only'] and uv['sequence'] == packed['sequence']
    approx(uv['report']['world_area_m2'], 0.052)
    approx(uv['report']['margin']['border_px'], 8, 0.01)
    bk(session, 'uv', 'report', plate, '{"op":"pack"}', error='INVALID_ARGUMENT')
    assert bk(session, 'history')['data'] == packed
    bk(session, 'material', 'create', plate, '{"slot":0,"faces":"all","name":"Paint","preset":"plastic"}')
    painted = bk(session, 'history')['data']
    assert painted['sequence'] == packed['sequence'] + 1
    material = bk(session, 'material', 'inspect', plate)['data']
    assert material['read_only'] and material['slots'][0]['material'] == 'Paint'
    wall = bk(session, 'validate', 'wall_thickness', json.dumps({'part': plate, 'threshold_m': 0.03}))['data']
    assert wall['read_only'] and not wall['passed']
    assert wall['checks'][0]['unit'] == 'm'
    approx(wall['checks'][0]['measured'], 0.02)
    assert bk(session, 'history')['data'] == painted
    bk(session, 'session', 'close')
    return {
        'picking_dir': str(out_dir), 'picking': front, 'picked': picked, 'box': box,
        'selection': selection, 'applied': applied,
    }


def modeling(root):
    doctor = run('doctor')['data']
    assert doctor['version']['found'] == '0.7.5'
    assert doctor['version']['matches'] is True
    assert doctor['release_gate']['satisfied'] is True
    mixed_evidence = mixed(root)
    enclosure_evidence = enclosure(root)
    vase_evidence = vase(root)
    imported_evidence = import_only(root, Path(vase_evidence['glb']))
    evidence = {
        'baku': doctor['version'],
        'mixed': mixed_evidence,
        'enclosure': enclosure_evidence,
        'vase': vase_evidence,
        'imported': imported_evidence,
        'probe': probe(root),
    }
    (root / 'modeling-evidence.json').write_text(json.dumps(evidence, indent=2) + '\n')
    return evidence


def close_sessions():
    for session in SESSIONS:
        subprocess.run([os.getenv('BK', 'bk'), '--json', '--session', session, 'session', 'close'],
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


if __name__ == '__main__':
    keep = os.getenv('MODELING_KEEP')
    if keep:
        root = Path(keep).resolve()
        root.mkdir(parents=True, exist_ok=True)
        os.environ.update(BK_HOME=str(root), BAKU_GPU='0')
        try:
            modeling(root)
        finally:
            close_sessions()
        print(f'evidence: {root / "modeling-evidence.json"}')
    else:
        with TemporaryDirectory(prefix='bk-') as home:
            os.environ.update(BK_HOME=home, BAKU_GPU='0')
            try:
                modeling(Path(home))
            finally:
                close_sessions()
