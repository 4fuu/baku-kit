import { describe, expect, it } from 'vitest';
import {
  clampOpacity,
  displaySceneName,
  errorMessage,
  formatMeters,
  formatOpacity,
  formatTriangleCount,
  shortRevision,
  toBlenderDimensions,
} from '../src/format';

describe('Blender dimension conventions', () => {
  it('maps glTF Y-up extents to Blender X width, Y depth, Z height', () => {
    // A chair intentionally asymmetric in every axis: Width 0.58, Depth 0.64, Height 0.93.
    expect(toBlenderDimensions({ x: 0.58, y: 0.93, z: 0.64 })).toEqual({
      width: 0.58,
      depth: 0.64,
      height: 0.93,
    });
  });

  it('formats meter lengths and counts for display', () => {
    expect(formatMeters(0.58)).toBe('0.580 m');
    expect(formatMeters(1.23456)).toBe('1.235 m');
    expect(formatMeters(Number.NaN)).toBe('—');
    expect(formatTriangleCount(12345)).toBe('12,345');
  });
});

describe('labels and numeric guards', () => {
  it('keeps full rev-NNNNNN[-N] identifiers while shortening long hashes', () => {
    expect(shortRevision('rev-000002')).toBe('rev-000002');
    expect(shortRevision('rev-000003')).toBe('rev-000003');
    expect(shortRevision('rev-000002-1')).toBe('rev-000002-1');
    expect(shortRevision('rev-000003-12')).toBe('rev-000003-12');
    expect(shortRevision('rev-000002')).not.toBe(shortRevision('rev-000003'));
    expect(shortRevision('7fb834465bfa6de580ded4222af5b169ec0d2b32')).toBe('7fb83446');
    expect(shortRevision('rev-12')).toBe('rev-12');
    expect(shortRevision(null)).toBe('—');
    expect(shortRevision('  ')).toBe('—');
    expect(shortRevision('abcdefghijkl', 4)).toBe('abcd');
  });

  it('clamps opacity into the 0..1 range', () => {
    expect(clampOpacity(0.42)).toBe(0.42);
    expect(clampOpacity(-1)).toBe(0);
    expect(clampOpacity(2)).toBe(1);
    expect(clampOpacity(Number.NaN, 0.35)).toBe(0.35);
    expect(formatOpacity(0.424)).toBe('42%');
  });

  it('normalizes scene names and error messages', () => {
    expect(displaySceneName('  Atelier chair ')).toBe('Atelier chair');
    expect(displaySceneName('')).toBe('Untitled scene');
    expect(errorMessage(new Error('broken'), 'fallback')).toBe('broken');
    expect(errorMessage('', 'fallback')).toBe('fallback');
  });
});
