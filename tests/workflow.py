"""Run with bk and Baku 0.7.5 on PATH, or set BK and BK_BA."""

import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory


def run(*args, error=None, script=None):
    process = subprocess.run([os.getenv('BK', 'bk'), '--json', *args], stdout=subprocess.PIPE,
                             input=script, text=True)
    result = json.loads(process.stdout)
    assert result['ok'] == (error is None) == (process.returncode == 0), result.get('error')
    if error:
        assert result['error']['code'] == error, result['error']
    return result


def parts(width):
    scene = run('inspect')['data']
    items = {p['id'].split('/')[-1]: p for p in scene['parts']}
    assert abs(items['seat.cushion']['dimensions'][0] - width) < 1e-5
    return items


def workflow(root):
    def frame():
        return json.loads((root / 'scenes/default/viewer/manifest.json').read_text())

    run('--session', 'ref', 'session', 'reset')
    try:
        run('--session', 'ref', 'chair', '--backrest-angle', '23', '--seat-width', '0.4')
        image = run('--session', 'ref', 'preview', '--view', 'right', '--resolution', '128',
                    '--samples', '1')['data']['paths']['render']
    finally:
        run('--session', 'ref', 'session', 'close')
    run('session', 'reset')
    run('viewer', '--refresh')
    assert not frame()['glb']
    run('chair', '--seat-width', '0.2', error='INVALID_ARGUMENT')
    assert run('history')['data']['sequence'] == 0
    run('--expect-sequence', '0', 'chair', '--seat-width', '0.4')
    initial = parts(0.4)
    reference = run('compare', image, '--view', 'right', '--resolution', '128',
                    '--samples', '1', '--opacity', '0.35')['data']
    assert frame()['comparison']['opacity'] == 0.35
    narrow = frame()
    run('snapshot', 'save', '--name', 'original')
    result = run('--no-start', 'backrest', '23')
    assert result['preview']['status'] == 'failed'
    stale = frame()
    assert stale['error'] and stale['glb'] == narrow['glb'] and stale['head'] != narrow['head']
    run('viewer', '--refresh')
    assert frame()['displayed'] == stale['head'] and frame()['sequence'] == stale['sequence']
    tilted = parts(0.4)
    legs = [key for key in initial if key.startswith('leg.')]
    assert len(legs) == 4 and all(initial[key] == tilted[key] for key in legs)
    assert initial['backrest.shell'] != tilted['backrest.shell']
    assert run('compare')['data']['settings'] == reference['settings']
    Path(image).unlink()
    run('compare', error='REFERENCE_MISSING')
    run('chair', '--rebuild-as', 'wide', '--seat-width', '0.5')
    wide = parts(0.5)
    comparison = run('compare', 'original', 'wide', '--no-preset', '--view', 'front',
                     '--resolution', '128', '--samples', '1')['data']
    for side, expected in [('left', initial), ('right', wide)]:
        measured = comparison['measurements'][side]['parts']
        assert {p['id'].split('/')[-1]: p for p in measured} == expected
    for key in ('left', 'right', 'overlay', 'difference'):
        assert Path(comparison['paths'][key]).is_file()
        assert (root / 'scenes/default/viewer' / frame()['comparison'][key]).is_file()
    assert parts(0.5) == wide
    run('switch', 'main')
    assert parts(0.4) == tilted
    run('undo')
    assert frame()['displayed'] == narrow['head'] and frame()['sequence'] > stale['sequence']
    assert parts(0.4) == initial
    run('session', 'save', root / 'chair.blend')
    run('session', 'close')
    run('session', 'open', root / 'chair.blend')
    assert parts(0.4) == initial
    run('switch', 'wide')
    run('switch', 'main')
    note = 'D.objects.get("BK_Chair_Root")["designer_note"]'
    run('script', '-', script=f'{note} = "keep me";')
    run('switch', 'wide', error='UNTRACKED_CHANGES')
    run('sync')
    run('switch', 'wide')
    run('switch', 'main')
    assert run('script', '-', script=f'return {note};')['data']['result'] == 'keep me'
    run('session', 'close')
    run('session', 'open', root / 'chair.blend')
    run('undo', error='UNTRACKED_CHANGES')
    run('sync')
    run('export', root / 'chair.glb')
    run('session', 'reset')
    assert frame()['error']
    run('viewer', '--refresh', error='UNTRACKED_CHANGES')
    run('sync')
    assert not frame()['glb']
    run('import', root / 'chair.glb')
    imported = parts(0.4)
    assert imported.keys() == initial.keys()
    for key, original in initial.items():
        assert imported[key]['parent'] == original['parent'], key
        assert imported[key]['triangles'] == original['triangles'], key
        if original['bounds']:
            for end in ('min', 'max'):
                for axis, value in enumerate(original['bounds'][end]):
                    assert abs(imported[key]['bounds'][end][axis] - value) < 1e-5, key


if __name__ == '__main__':
    with TemporaryDirectory(prefix='bk-') as home:
        os.environ.update(BK_HOME=home, BAKU_GPU='0')
        try:
            workflow(Path(home))
        finally:
            run('session', 'close')
