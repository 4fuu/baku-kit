export interface ComparisonImages {
  left: string;
  right: string;
  overlay: string;
  difference: string;
  opacity: number;
}

export interface Manifest {
  scene: string;
  sequence: number;
  head: string;
  displayed: string | null;
  glb: string | null;
  comparison?: ComparisonImages;
  error?: string;
}

export type ParseManifestResult =
  | { ok: true; value: Manifest }
  | { ok: false; error: string };

export class AssetUrlError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'AssetUrlError';
  }
}

const ABSOLUTE_SCHEME = /^[a-zA-Z][a-zA-Z\d+.-]*:/;

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function parseComparison(raw: unknown): { ok: true; value: ComparisonImages | undefined } | { ok: false; error: string } {
  if (raw === undefined || raw === null) {
    return { ok: true, value: undefined };
  }
  if (!isRecord(raw)) {
    return { ok: false, error: 'comparison must be an object when present' };
  }
  const fields = ['left', 'right', 'overlay', 'difference'] as const;
  const images: Partial<Record<(typeof fields)[number], string>> = {};
  for (const field of fields) {
    const value = raw[field];
    if (typeof value !== 'string' || value.trim().length === 0) {
      return { ok: false, error: `comparison.${field} must be a non-empty string` };
    }
    images[field] = value;
  }
  if (typeof raw.opacity !== 'number' || !Number.isFinite(raw.opacity)) {
    return { ok: false, error: 'comparison.opacity must be a finite number' };
  }
  return {
    ok: true,
    value: {
      left: images.left as string,
      right: images.right as string,
      overlay: images.overlay as string,
      difference: images.difference as string,
      opacity: raw.opacity,
    },
  };
}

export function parseManifest(raw: unknown): ParseManifestResult {
  if (!isRecord(raw)) {
    return { ok: false, error: 'Manifest must be a JSON object' };
  }

  if (typeof raw.scene !== 'string') {
    return { ok: false, error: 'scene must be a string' };
  }
  if (typeof raw.sequence !== 'number' || !Number.isFinite(raw.sequence)) {
    return { ok: false, error: 'sequence must be a finite number' };
  }
  if (typeof raw.head !== 'string') {
    return { ok: false, error: 'head must be a string' };
  }
  if (raw.displayed !== null && typeof raw.displayed !== 'string') {
    return { ok: false, error: 'displayed must be a string or null' };
  }
  if (raw.glb !== null && typeof raw.glb !== 'string') {
    return { ok: false, error: 'glb must be a string or null' };
  }
  if (raw.error !== undefined && raw.error !== null && typeof raw.error !== 'string') {
    return { ok: false, error: 'error must be a string when present' };
  }

  const comparison = parseComparison(raw.comparison);
  if (!comparison.ok) {
    return comparison;
  }

  const manifest: Manifest = {
    scene: raw.scene,
    sequence: raw.sequence,
    head: raw.head,
    // An empty revision or GLB string means "no frame yet" and is never fetched.
    displayed: raw.displayed === '' ? null : raw.displayed,
    glb: raw.glb === '' ? null : raw.glb,
  };
  if (comparison.value) {
    manifest.comparison = comparison.value;
  }
  if (typeof raw.error === 'string' && raw.error.length > 0) {
    manifest.error = raw.error;
  }
  return { ok: true, value: manifest };
}

/**
 * Resolve an immutable asset URL from the manifest. Only same-origin relative
 * URLs are accepted so the offline bundle can never be steered to a CDN.
 */
export function resolveRelativeAssetUrl(manifestUrl: string | URL, value: string): string {
  const raw = value.trim();
  if (raw.length === 0) {
    throw new AssetUrlError('Asset URL is empty');
  }
  if (raw !== value) {
    throw new AssetUrlError('Asset URL has surrounding whitespace');
  }
  if (ABSOLUTE_SCHEME.test(raw) || raw.startsWith('/') || raw.startsWith('\\') || raw.includes('\\')) {
    throw new AssetUrlError(`Asset URL must be relative: ${value}`);
  }
  const base = manifestUrl instanceof URL ? manifestUrl : new URL(manifestUrl);
  let resolved: URL;
  try {
    resolved = new URL(raw, base);
  } catch {
    throw new AssetUrlError(`Asset URL is invalid: ${value}`);
  }
  if (resolved.origin !== base.origin) {
    throw new AssetUrlError(`Asset URL leaves the viewer origin: ${value}`);
  }
  return resolved.href;
}

export interface ResolvedComparison {
  left: string;
  right: string;
  overlay: string;
  difference: string;
  opacity: number;
}

export function resolveComparison(manifestUrl: string | URL, comparison: ComparisonImages): ResolvedComparison {
  return {
    left: resolveRelativeAssetUrl(manifestUrl, comparison.left),
    right: resolveRelativeAssetUrl(manifestUrl, comparison.right),
    overlay: resolveRelativeAssetUrl(manifestUrl, comparison.overlay),
    difference: resolveRelativeAssetUrl(manifestUrl, comparison.difference),
    opacity: comparison.opacity,
  };
}

/** Parse callback used by the poller: validates shape and relative asset URLs. */
export function parseManifestForPoll(raw: unknown, manifestUrl: string): Manifest {
  const parsed = parseManifest(raw);
  if (!parsed.ok) {
    throw new Error(parsed.error);
  }
  const manifest = parsed.value;
  if (manifest.glb !== null) {
    resolveRelativeAssetUrl(manifestUrl, manifest.glb);
  }
  if (manifest.comparison) {
    resolveComparison(manifestUrl, manifest.comparison);
  }
  return manifest;
}

export function manifestSignature(manifest: Manifest): string {
  const comparison = manifest.comparison
    ? [
        manifest.comparison.left,
        manifest.comparison.right,
        manifest.comparison.overlay,
        manifest.comparison.difference,
        manifest.comparison.opacity,
      ]
    : null;
  return JSON.stringify([
    manifest.scene,
    manifest.head,
    manifest.displayed,
    manifest.glb,
    comparison,
    manifest.error ?? null,
  ]);
}

export function comparisonSignature(comparison: ComparisonImages): string {
  return JSON.stringify([comparison.left, comparison.right, comparison.overlay, comparison.difference, comparison.opacity]);
}
