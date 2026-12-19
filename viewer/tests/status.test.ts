import { describe, expect, it } from 'vitest';
import type { Manifest } from '../src/manifest';
import { derivePrimaryStatus, isManifestStale, presentStatus, type StatusInput } from '../src/status';

function manifest(overrides: Partial<Manifest> = {}): Manifest {
  return {
    scene: 'Chair',
    sequence: 1,
    head: 'rev-b',
    displayed: 'rev-b',
    glb: 'assets/chair.glb',
    ...overrides,
  };
}

function input(overrides: Partial<StatusInput> = {}): StatusInput {
  return {
    connection: 'online',
    manifest: manifest(),
    modelPhase: 'ready',
    hasModel: true,
    ...overrides,
  };
}

describe('isManifestStale', () => {
  it('is true only when a displayed revision differs from head', () => {
    expect(isManifestStale(manifest())).toBe(false);
    expect(isManifestStale(manifest({ displayed: 'rev-a', head: 'rev-b' }))).toBe(true);
    expect(isManifestStale(manifest({ displayed: 'rev-a', head: 'rev-b', error: 'render failed' }))).toBe(true);
    expect(isManifestStale(manifest({ displayed: null, glb: null }))).toBe(false);
    expect(isManifestStale(null)).toBe(false);
  });
});

describe('derivePrimaryStatus', () => {
  it('maps the initial connecting state', () => {
    expect(derivePrimaryStatus(input({ connection: 'connecting', manifest: null, modelPhase: 'none', hasModel: false }))).toBe(
      'connecting',
    );
  });

  it('prioritizes reconnecting over every other state', () => {
    expect(
      derivePrimaryStatus(input({ connection: 'reconnecting', manifest: manifest({ error: 'x' }), modelPhase: 'error' })),
    ).toBe('reconnecting');
  });

  it('reports live only when the displayed revision is on screen', () => {
    expect(derivePrimaryStatus(input())).toBe('live');
    expect(derivePrimaryStatus(input({ hasModel: false, modelPhase: 'loading' }))).toBe('loading');
  });

  it('reports stale when displayed is behind head', () => {
    expect(derivePrimaryStatus(input({ manifest: manifest({ displayed: 'rev-a' }) }))).toBe('stale');
  });

  it('reports loading while an update is pending, even with an old model visible', () => {
    expect(derivePrimaryStatus(input({ manifest: manifest({ displayed: 'rev-c' }), modelPhase: 'loading', hasModel: true }))).toBe(
      'loading',
    );
  });

  it('reports empty when no GLB is available', () => {
    expect(
      derivePrimaryStatus(input({ manifest: manifest({ displayed: null, glb: null }), modelPhase: 'none', hasModel: false })),
    ).toBe('empty');
  });

  it('reports error for manifest errors even when an older model remains visible', () => {
    expect(
      derivePrimaryStatus(input({ manifest: manifest({ displayed: 'rev-a', error: 'render failed' }) })),
    ).toBe('error');
    expect(derivePrimaryStatus(input({ modelPhase: 'error', hasModel: false }))).toBe('error');
  });

  it('labels loading as Updating when a model is already on screen', () => {
    expect(presentStatus('loading', true).label).toBe('Updating');
    expect(presentStatus('loading', false).label).toBe('Loading');
    expect(presentStatus('live', true)).toEqual({ status: 'live', label: 'Up to date', tone: 'live' });
    expect(presentStatus('stale', true)).toEqual({ status: 'stale', label: 'Stale preview', tone: 'amber' });
    expect(presentStatus('empty', false)).toEqual({ status: 'empty', label: 'Empty', tone: 'neutral' });
    expect(presentStatus('reconnecting', true).tone).toBe('amber');
    expect(presentStatus('error', true).tone).toBe('error');
  });
});
