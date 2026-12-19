import { describe, expect, it } from 'vitest';
import {
  AssetUrlError,
  comparisonSignature,
  manifestSignature,
  parseManifest,
  parseManifestForPoll,
  resolveComparison,
  resolveRelativeAssetUrl,
  type Manifest,
} from '../src/manifest';

const base = 'http://127.0.0.1:7400/manifest.json';

function fullManifest(): Manifest {
  return {
    scene: 'Atelier chair',
    sequence: 7,
    head: 'rev-b',
    displayed: 'rev-a',
    glb: 'assets/revisions/rev-a/chair.glb',
    comparison: {
      left: 'assets/compare/left.png',
      right: 'assets/compare/right.png',
      overlay: 'assets/compare/overlay.png',
      difference: 'assets/compare/difference.png',
      opacity: 0.42,
    },
    error: 'preview is behind head',
  };
}

describe('parseManifest', () => {
  it('accepts the complete manifest shape', () => {
    const result = parseManifest(fullManifest());
    expect(result).toEqual({ ok: true, value: fullManifest() });
  });

  it('accepts null display fields, an omitted comparison, and empty head', () => {
    const minimal = { scene: 'Chair', sequence: 0, head: '', displayed: null, glb: null };
    expect(parseManifest(minimal)).toEqual({ ok: true, value: minimal });
    expect(parseManifest({ ...fullManifest(), comparison: null, error: null })).toEqual({
      ok: true,
      value: {
        scene: 'Atelier chair',
        sequence: 7,
        head: 'rev-b',
        displayed: 'rev-a',
        glb: 'assets/revisions/rev-a/chair.glb',
      },
    });
  });

  it('normalizes empty-string displayed/glb from a no-frame error manifest to null without fetching', () => {
    const noFrame = {
      scene: 'Atelier chair',
      sequence: 12,
      head: 'rev-0005',
      displayed: '',
      glb: '',
      error: 'Bake failed: no frame rendered',
    };
    const parsed = parseManifest(noFrame);
    expect(parsed).toEqual({
      ok: true,
      value: {
        scene: 'Atelier chair',
        sequence: 12,
        head: 'rev-0005',
        displayed: null,
        glb: null,
        error: 'Bake failed: no frame rendered',
      },
    });
    expect(() => parseManifestForPoll(noFrame, base)).not.toThrow();
    expect(parseManifestForPoll(noFrame, base)).toMatchObject({ displayed: null, glb: null, error: 'Bake failed: no frame rendered' });
  });

  it.each([
    ['null', null, 'Manifest must be a JSON object'],
    ['array', [], 'Manifest must be a JSON object'],
    ['missing scene', { sequence: 1, head: 'a', displayed: null, glb: null }, 'scene must be a string'],
    ['non-finite sequence', { scene: 'x', sequence: Number.NaN, head: 'a', displayed: null, glb: null }, 'sequence must be a finite number'],
    ['bad head', { scene: 'x', sequence: 1, head: 4, displayed: null, glb: null }, 'head must be a string'],
    ['bad displayed', { scene: 'x', sequence: 1, head: 'a', displayed: 2, glb: null }, 'displayed must be a string or null'],
    ['bad glb', { scene: 'x', sequence: 1, head: 'a', displayed: null, glb: false }, 'glb must be a string or null'],
    ['bad error', { scene: 'x', sequence: 1, head: 'a', displayed: null, glb: null, error: 9 }, 'error must be a string when present'],
    [
      'bad comparison opacity',
      { ...fullManifest(), comparison: { ...fullManifest().comparison, opacity: 'half' } },
      'comparison.opacity must be a finite number',
    ],
    [
      'empty comparison image',
      { ...fullManifest(), comparison: { ...fullManifest().comparison, overlay: '  ' } },
      'comparison.overlay must be a non-empty string',
    ],
  ])('rejects %s', (_label, input, message) => {
    const result = parseManifest(input);
    expect(result.ok).toBe(false);
    if (!result.ok) {
      expect(result.error).toBe(message);
    }
  });
});

describe('relative asset URLs', () => {
  it('resolves relative to the manifest URL, including nested manifests', () => {
    expect(resolveRelativeAssetUrl(base, 'assets/a.glb')).toBe('http://127.0.0.1:7400/assets/a.glb');
    expect(resolveRelativeAssetUrl(base, 'rev/2/chair.glb?v=3#top')).toBe('http://127.0.0.1:7400/rev/2/chair.glb?v=3#top');
    expect(resolveRelativeAssetUrl('http://localhost:7400/review/manifest.json', 'assets/a.glb')).toBe(
      'http://localhost:7400/review/assets/a.glb',
    );
    expect(resolveRelativeAssetUrl(base, '../shared/mesh.glb')).toBe('http://127.0.0.1:7400/shared/mesh.glb');
  });

  it.each([
    'https://cdn.example/chair.glb',
    'http://127.0.0.1:7400/chair.glb',
    '//cdn.example/chair.glb',
    '/chair.glb',
    'javascript:alert(1)',
    'data:model/gltf-binary;base64,AAAA',
    'C:\\models\\chair.glb',
    'assets\\chair.glb',
    '',
    '  assets/chair.glb ',
  ])('rejects non-relative or unsafe asset value %j', (value) => {
    expect(() => resolveRelativeAssetUrl(base, value)).toThrow(AssetUrlError);
  });

  it('resolves every comparison image against the manifest and preserves opacity', () => {
    const resolved = resolveComparison(base, fullManifest().comparison!);
    expect(resolved).toEqual({
      left: 'http://127.0.0.1:7400/assets/compare/left.png',
      right: 'http://127.0.0.1:7400/assets/compare/right.png',
      overlay: 'http://127.0.0.1:7400/assets/compare/overlay.png',
      difference: 'http://127.0.0.1:7400/assets/compare/difference.png',
      opacity: 0.42,
    });
  });

  it('parseManifestForPoll rejects an absolute comparison image URL', () => {
    const manifest = fullManifest();
    manifest.comparison = { ...manifest.comparison!, difference: 'https://cdn.example/diff.png' };
    expect(() => parseManifestForPoll(manifest, base)).toThrow('Asset URL must be relative');
  });

  it('parseManifestForPoll rejects an absolute glb URL', () => {
    expect(() => parseManifestForPoll({ ...fullManifest(), glb: '//cdn.example/chair.glb' }, base)).toThrow(
      'Asset URL must be relative',
    );
  });
});

describe('manifest signatures', () => {
  it('changes for content changes but ignores a sequence-only bump', () => {
    const manifest = fullManifest();
    const initial = manifestSignature(manifest);
    expect(manifestSignature({ ...manifest, sequence: manifest.sequence + 1 })).toBe(initial);
    expect(manifestSignature({ ...manifest, head: 'rev-c' })).not.toBe(initial);
    expect(manifestSignature({ ...manifest, glb: 'assets/other.glb' })).not.toBe(initial);
    expect(
      manifestSignature({ ...manifest, comparison: { ...manifest.comparison!, opacity: 0.8 } }),
    ).not.toBe(initial);
    expect(manifestSignature({ ...manifest, comparison: undefined })).not.toBe(initial);
    expect(manifestSignature({ ...manifest, error: undefined })).not.toBe(initial);
  });

  it('changes when the same sequence and head publishes a different immutable GLB or comparison URL', () => {
    const manifest = fullManifest();
    const initial = manifestSignature(manifest);
    expect(manifestSignature({ ...manifest, glb: 'assets/retry/chair-2.glb' })).not.toBe(initial);
    expect(
      manifestSignature({
        ...manifest,
        comparison: { ...manifest.comparison!, left: 'assets/retry/left-2.png', right: 'assets/retry/right-2.png' },
      }),
    ).not.toBe(initial);
    const noFrame = { ...manifest, displayed: '', glb: '', error: 'no frame yet' as string };
    const parsed = parseManifest(noFrame);
    expect(parsed.ok).toBe(true);
    if (parsed.ok) {
      const recovered = parseManifest({ ...noFrame, displayed: 'rev-b', glb: 'assets/retry/chair-2.glb', error: undefined });
      expect(recovered.ok).toBe(true);
      if (recovered.ok) {
        expect(manifestSignature(recovered.value)).not.toBe(manifestSignature(parsed.value));
      }
    }
  });

  it('comparisonSignature is sensitive to every URL and opacity', () => {
    const comparison = fullManifest().comparison!;
    const initial = comparisonSignature(comparison);
    expect(comparisonSignature({ ...comparison, left: 'x.png' })).not.toBe(initial);
    expect(comparisonSignature({ ...comparison, right: 'x.png' })).not.toBe(initial);
    expect(comparisonSignature({ ...comparison, overlay: 'x.png' })).not.toBe(initial);
    expect(comparisonSignature({ ...comparison, difference: 'x.png' })).not.toBe(initial);
    expect(comparisonSignature({ ...comparison, opacity: 0.6 })).not.toBe(initial);
  });
});
