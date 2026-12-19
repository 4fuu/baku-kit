export interface Dimensions {
  width: number;
  depth: number;
  height: number;
}

export interface Vec3Like {
  x: number;
  y: number;
  z: number;
}

/** glTF/Three.js is Y-up; Blender is Z-up with Y as depth. */
export function toBlenderDimensions(size: Vec3Like): Dimensions {
  return {
    width: size.x,
    depth: size.z,
    height: size.y,
  };
}

export function formatMeters(value: number): string {
  if (!Number.isFinite(value)) {
    return '—';
  }
  return `${value.toFixed(3)} m`;
}

export function formatTriangleCount(value: number): string {
  if (!Number.isFinite(value)) {
    return '—';
  }
  return Math.round(value).toLocaleString('en-US');
}

const REVISION_LABEL = /^rev-\d+(?:-\d+)?$/i;

export function shortRevision(value: string | null | undefined, length = 8): string {
  const trimmed = (value ?? '').trim();
  if (trimmed.length === 0) {
    return '—';
  }
  if (REVISION_LABEL.test(trimmed)) {
    return trimmed;
  }
  return trimmed.length > length ? trimmed.slice(0, length) : trimmed;
}

export function clampOpacity(value: number, fallback = 0.5): number {
  if (!Number.isFinite(value)) {
    return fallback;
  }
  return Math.min(1, Math.max(0, value));
}

export function formatOpacity(value: number): string {
  return `${Math.round(clampOpacity(value) * 100)}%`;
}

export function displaySceneName(scene: string | null | undefined): string {
  const trimmed = (scene ?? '').trim();
  return trimmed.length > 0 ? trimmed : 'Untitled scene';
}

export function errorMessage(reason: unknown, fallback = 'Unexpected error'): string {
  if (reason instanceof Error && reason.message.trim().length > 0) {
    return reason.message.trim();
  }
  if (typeof reason === 'string' && reason.trim().length > 0) {
    return reason.trim();
  }
  return fallback;
}
