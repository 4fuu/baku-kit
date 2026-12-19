import type { Manifest } from './manifest';

export type ConnectionState = 'connecting' | 'online' | 'reconnecting';
export type ModelPhase = 'none' | 'loading' | 'ready' | 'error';

export type PrimaryStatus = 'connecting' | 'live' | 'stale' | 'loading' | 'empty' | 'error' | 'reconnecting';

export interface StatusInput {
  connection: ConnectionState;
  manifest: Manifest | null;
  modelPhase: ModelPhase;
  hasModel: boolean;
}

export interface StatusPresentation {
  status: PrimaryStatus;
  label: string;
  tone: 'neutral' | 'live' | 'amber' | 'error';
}

export function isManifestStale(manifest: Manifest | null): boolean {
  return manifest !== null && manifest.displayed !== null && manifest.displayed !== manifest.head;
}

export function derivePrimaryStatus(input: StatusInput): PrimaryStatus {
  const { connection, manifest, modelPhase, hasModel } = input;
  if (connection === 'reconnecting') {
    return 'reconnecting';
  }
  if (!manifest) {
    return 'connecting';
  }
  if (manifest.error) {
    return 'error';
  }
  if (modelPhase === 'error') {
    return 'error';
  }
  if (modelPhase === 'loading') {
    return 'loading';
  }
  if (!manifest.glb) {
    return 'empty';
  }
  if (isManifestStale(manifest)) {
    return 'stale';
  }
  if (hasModel && modelPhase === 'ready') {
    return 'live';
  }
  return 'empty';
}

export function presentStatus(status: PrimaryStatus, hasModel: boolean): StatusPresentation {
  switch (status) {
    case 'live':
      return { status, label: 'Up to date', tone: 'live' };
    case 'stale':
      return { status, label: 'Stale preview', tone: 'amber' };
    case 'loading':
      return { status, label: hasModel ? 'Updating' : 'Loading', tone: 'amber' };
    case 'empty':
      return { status, label: 'Empty', tone: 'neutral' };
    case 'error':
      return { status, label: 'Error', tone: 'error' };
    case 'reconnecting':
      return { status, label: 'Reconnecting', tone: 'amber' };
    case 'connecting':
    default:
      return { status, label: 'Connecting', tone: 'neutral' };
  }
}
