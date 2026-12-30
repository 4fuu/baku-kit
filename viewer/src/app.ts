import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import type { AnimationClip, Object3D } from 'three';
import {
  clampOpacity,
  displaySceneName,
  errorMessage,
  formatMeters,
  formatOpacity,
  formatTriangleCount,
  shortRevision,
  type Dimensions,
} from './format';
import { iconMarkup, icons, logoMarkup, type IconName } from './icons';
import { LatestLoad } from './latest-load';
import { clipNames, loadReviewClip } from './motion';
import {
  comparisonSignature,
  manifestSignature,
  parseManifestForPoll,
  resolveComparison,
  resolveRelativeAssetUrl,
  type Manifest,
  type ResolvedComparison,
} from './manifest';
import {
  disposeObject3D,
  restoreSelectedPartId,
  type GltfAssociations,
  type ModelInfo,
  type PartInfo,
} from './model-index';
import { ManifestPoller, PollError, type PollFailureMeta, type PollSuccessMeta } from './poller';
import {
  SceneView,
  type CameraSnapshot,
  type PickEvent,
  type ProjectionMode,
  type ViewPreset,
} from './scene-view';
import {
  derivePrimaryStatus,
  isManifestStale,
  presentStatus,
  type ConnectionState,
  type ModelPhase,
  type PrimaryStatus,
} from './status';

type InspectorTab = 'parts' | 'review';
type CompareTab = 'side' | 'overlay' | 'difference';
type ToolName = 'dimensions' | 'wireframe' | 'reference' | 'projection';
type BlockingState = 'connecting' | 'reconnect' | 'loading' | 'empty' | 'manifest-error' | 'load-error';

export interface ViewerSnapshot {
  playback: SceneView['playback'];
  clips: SceneView['clips'];
  version: string;
  manifestUrl: string;
  connection: ConnectionState;
  status: PrimaryStatus;
  connectionError: string | null;
  blockingState: BlockingState | null;
  scene: string | null;
  sequence: number | null;
  head: string | null;
  displayed: string | null;
  glb: string | null;
  manifestError: string | null;
  comparison: ResolvedComparison | null;
  mode: 'model' | 'compare' | 'clips';
  inspectorTab: InspectorTab;
  compareTab: CompareTab;
  referenceOverlay: boolean;
  overlayOpacity: number;
  wireframe: boolean;
  dimensions: boolean;
  projection: ProjectionMode;
  model: {
    phase: ModelPhase;
    readyUrl: string | null;
    readyRevision: string | null;
    targetUrl: string | null;
    targetRevision: string | null;
    error: string | null;
    errorUrl: string | null;
    progress: number | null;
  };
  camera: CameraSnapshot;
  partCount: number;
  triangleCount: number;
  modelDimensions: Dimensions | null;
  parts: Array<{
    id: string;
    name: string;
    bkId: string | null;
    parentId: string | null;
    depth: number;
    dimensions: Dimensions;
    totalTriangles: number;
    directTriangles: number;
  }>;
  expandedIds: string[];
  selectedPartId: string | null;
  selectedPart: {
    id: string;
    name: string;
    bkId: string | null;
    dimensions: Dimensions;
    totalTriangles: number;
  } | null;
  licenseModalOpen: boolean;
}

export interface BakuViewerInspection {
  version: string;
  getSnapshot: () => ViewerSnapshot;
}

declare global {
  interface Window {
    __bakuViewer?: BakuViewerInspection;
  }
}

interface LicenseData {
  viewerVersion: string;
  notices: string;
}

interface ReadyModel {
  url: string;
  revision: string | null;
}

interface TargetModel {
  url: string;
  revision: string | null;
}

interface ParsedModel {
  root: Object3D;
  clip: AnimationClip | undefined;
  associations: GltfAssociations | null;
}

const GLB_CACHE_LIMIT = 8;

function $id<T extends HTMLElement = HTMLElement>(id: string): T {
  const element = document.getElementById(id);
  if (!element) {
    throw new Error(`Viewer markup is missing #${id}`);
  }
  return element as T;
}

function escapeHtml(value: string): string {
  return value.replace(/[&<>"']/g, (character) => {
    switch (character) {
      case '&':
        return '&amp;';
      case '<':
        return '&lt;';
      case '>':
        return '&gt;';
      case '"':
        return '&quot;';
      default:
        return '&#39;';
    }
  });
}

function isCompareTab(value: string | undefined): value is CompareTab {
  return value === 'side' || value === 'overlay' || value === 'difference';
}

function hydrateIcons(root: ParentNode): void {
  root.querySelectorAll<HTMLElement>('[data-icon]').forEach((element) => {
    const name = element.dataset.icon as IconName | undefined;
    if (name && name in icons) {
      element.innerHTML = icons[name];
    }
  });
}

function readLicenseData(): LicenseData {
  const raw = $id('baku-license-data').textContent ?? '';
  try {
    const parsed = JSON.parse(raw) as Partial<LicenseData>;
    return {
      viewerVersion: typeof parsed.viewerVersion === 'string' ? parsed.viewerVersion : '0.0.0',
      notices: typeof parsed.notices === 'string' ? parsed.notices : '',
    };
  } catch {
    return { viewerVersion: '0.0.0', notices: raw };
  }
}

function cleanGlbError(reason: unknown): string {
  const message = errorMessage(reason, 'The GLB could not be parsed.');
  return message.replace(/^THREE\.GLTFLoader:\s*/i, '').slice(0, 280);
}

function progressPercent(fraction: number | null): string {
  return `${Math.round(clampOpacity(fraction ?? 0) * 100)}%`;
}

async function readResponseBuffer(
  response: Response,
  signal: AbortSignal,
  onProgress: (fraction: number | null) => void,
): Promise<ArrayBuffer> {
  const totalHeader = Number(response.headers.get('content-length'));
  const total = Number.isFinite(totalHeader) && totalHeader > 0 ? totalHeader : 0;
  if (!response.body) {
    const buffer = await response.arrayBuffer();
    onProgress(1);
    return buffer;
  }
  const reader = response.body.getReader();
  const chunks: Uint8Array[] = [];
  let received = 0;
  onProgress(total > 0 ? 0 : null);
  for (;;) {
    if (signal.aborted) {
      await reader.cancel().catch(() => undefined);
      throw new DOMException('The operation was aborted.', 'AbortError');
    }
    const { done, value } = await reader.read();
    if (done) {
      break;
    }
    if (value && value.byteLength > 0) {
      chunks.push(value);
      received += value.byteLength;
      onProgress(total > 0 ? Math.min(received / total, 1) : null);
    }
  }
  const result = new Uint8Array(received);
  let offset = 0;
  for (const chunk of chunks) {
    result.set(chunk, offset);
    offset += chunk.byteLength;
  }
  onProgress(1);
  return result.buffer;
}

export class ViewerApp {
  readonly version: string;
  readonly manifestUrl: string;
  private readonly licenseNotices: string;
  private readonly view: SceneView;
  private readonly loads = new LatestLoad<ParsedModel>();
  private readonly poller: ManifestPoller<Manifest>;
  private readonly glbCache = new Map<string, ArrayBuffer>();

  private connection: ConnectionState = 'connecting';
  private pollError: PollError | null = null;
  private manifest: Manifest | null = null;
  private appliedSignature: string | null = null;
  private resolvedGlb: string | null = null;
  private comparison: ResolvedComparison | null = null;
  private comparisonSignature: string | null = null;

  private modelPhase: ModelPhase = 'none';
  private modelReady: ReadyModel | null = null;
  private loadTarget: TargetModel | null = null;
  private loadError: { url: string; revision: string | null; message: string } | null = null;
  private loadProgress: number | null = null;
  private modelInfo: ModelInfo | null = null;
  private selectedPartId: string | null = null;
  private expandedIds = new Set<string>();

  private dimensionsEnabled = true;
  private wireframeEnabled = false;
  private referenceOverlay = false;
  private overlayOpacity = 0.5;
  private compareMode = false;
  private compareTab: CompareTab = 'side';
  private inspectorTab: InspectorTab = 'parts';
  private tabBeforeCompare: InspectorTab = 'parts';
  private lastAnnouncedStatus: PrimaryStatus | null = null;

  constructor() {
    this.manifestUrl = new URL('manifest.json', document.baseURI).href;
    const licenseData = readLicenseData();
    this.version = licenseData.viewerVersion;
    this.licenseNotices = licenseData.notices;

    $id('brand-mark').innerHTML = logoMarkup();
    hydrateIcons(document);
    $id('viewer-version').textContent = this.version;
    $id('license-text').textContent = this.licenseNotices;

    this.view = new SceneView($id('canvas-host'), $id('dim-labels'), {
      onPick: (event) => this.onScenePick(event),
      onPose: () => {
        this.renderTimeline();
        this.renderDimensions();
      },
    });

    this.bindEvents();

    this.poller = new ManifestPoller<Manifest>({
      manifestUrl: this.manifestUrl,
      parse: (raw) => parseManifestForPoll(raw, this.manifestUrl),
      onData: (manifest, meta) => this.handleManifest(manifest, meta),
      onFailure: (error, meta) => this.handleManifestFailure(error, meta),
      intervalMs: 1000,
      requestTimeoutMs: 6000,
      backoffMs: [1000, 2000, 4000, 6000],
    });

    const params = new URLSearchParams(location.search);
    if (location.protocol === 'file:' || params.has('clips') || params.has('left') || params.has('right')) {
      this.openClips(params);
    } else {
      this.renderAll();
      this.poller.start();
    }
  }

  private openClips(params: URLSearchParams): void {
    document.title = 'Clip review · Baku Kit Viewer';
    $id('app').dataset.mode = 'clips';
    $id('clip-header').hidden = $id('clip-sources').hidden = false;
    $id('return-viewer').hidden = location.protocol === 'file:';
    this.connection = 'online';
    this.dimensionsEnabled = false;
    const state = $id('stage-state');
    state.setAttribute('role', 'status');
    const sources: Partial<Record<'left' | 'right', string | File>> = {};
    let request: AbortController | undefined;
    const show = (phase: ModelPhase, text: string) => {
      this.modelPhase = phase;
      $id('app').dataset.modelState = phase;
      $id('app').dataset.status = this.getPrimaryStatus();
      state.hidden = phase === 'ready';
      state.textContent = text;
      for (const id of ['elapsed', 'normalized', 'clip-fit']) $id<HTMLButtonElement>(id).disabled = !state.hidden;
      this.renderTimeline();
    };
    const load = async () => {
      request?.abort();
      request = new AbortController();
      const { signal } = request;
      this.view.clearModel();
      for (const side of ['left', 'right'] as const) {
        const source = sources[side];
        if (source) $id(`${side}-name`).textContent = typeof source === 'string' ? source : source.name;
        $id(`${side}-readout`).textContent = '';
      }
      if (!sources.left || !sources.right) {
        show('none', 'Choose a Baku Motion GLB for each side to begin.');
        return;
      }
      show('loading', 'Loading both clips…');
      const results = await Promise.allSettled([loadReviewClip(sources.left, signal), loadReviewClip(sources.right, signal)]);
      const [left, right] = results;
      if (!signal.aborted && left.status === 'fulfilled' && right.status === 'fulfilled') {
        this.view.setClips(left.value, right.value);
        show('ready', '');
        return;
      }
      for (const [i, result] of results.entries()) {
        if (result.status === 'fulfilled') {
          result.value.timeline.dispose();
          disposeObject3D(result.value.root);
        } else if (!signal.aborted) {
          show('error', `${i === 0 ? 'Left' : 'Right'} clip: ${errorMessage(result.reason)}`);
        }
      }
    };
    for (const side of ['left', 'right'] as const) {
      const input = $id<HTMLInputElement>(`${side}-file`);
      input.onchange = () => {
        const file = input.files?.[0];
        if (!file) return;
        sources[side] = file;
        input.value = '';
        void load();
      };
    }
    $id('elapsed').onclick = () => this.view.setNormalized(false);
    $id('normalized').onclick = () => this.view.setNormalized(true);
    $id('clip-fit').onclick = () => this.view.fitAll('iso');
    try {
      if (params.has('left') || params.has('right')) [sources.left, sources.right] = clipNames(params);
      void load();
    } catch (error) {
      show('error', errorMessage(error));
    }
  }

  private bindEvents(): void {
    const slider = $id<HTMLInputElement>('frame-slider');
    slider.addEventListener('input', () => this.view.seek(slider.valueAsNumber));
    $id('playback').addEventListener('click', () => this.view.togglePlayback());
    $id('first-frame').addEventListener('click', () => this.view.seek(1));
    $id('previous-frame').addEventListener('click', () => this.view.seek(slider.valueAsNumber - 1));
    $id('next-frame').addEventListener('click', () => this.view.seek(slider.valueAsNumber + 1));
    $id('last-frame').addEventListener('click', () => this.view.seek(Number(slider.max)));
    $id('mode-model').addEventListener('click', () => this.setMode('model'));
    $id('mode-compare').addEventListener('click', () => this.setMode('compare'));

    document.querySelectorAll<HTMLButtonElement>('.preset-btn').forEach((button) => {
      button.addEventListener('click', () => {
        const preset = button.dataset.view as ViewPreset | undefined;
        if (!preset || !this.modelInfo || this.compareMode) {
          return;
        }
        this.view.setViewPreset(preset);
      });
    });

    document.querySelectorAll<HTMLButtonElement>('[data-tool]').forEach((button) => {
      button.addEventListener('click', () => {
        const tool = button.dataset.tool as ToolName | undefined;
        if (tool) {
          this.onToolClick(tool);
        }
      });
    });

    $id('tab-parts').addEventListener('click', () => this.setInspectorTab('parts'));
    $id('tab-review').addEventListener('click', () => this.setInspectorTab('review'));

    document.querySelectorAll<HTMLButtonElement>('.compare-tab').forEach((button) => {
      button.addEventListener('click', () => {
        const tab = button.dataset.compare;
        if (isCompareTab(tab)) {
          this.setCompareTab(tab, false);
        }
      });
    });

    $id('btn-tree-collapse').addEventListener('click', () => this.toggleAllBranches());

    const hierarchy = $id('hierarchy');
    hierarchy.addEventListener('click', (event) => this.onHierarchyClick(event));
    hierarchy.addEventListener('dblclick', (event) => this.onHierarchyDoubleClick(event));
    hierarchy.addEventListener('keydown', (event) => this.onHierarchyKeyDown(event));

    $id('app').addEventListener('input', (event) => {
      const target = event.target as HTMLInputElement | null;
      if (target?.matches('[data-opacity-input]')) {
        this.setOverlayOpacity(Number(target.value) / 100);
      }
    });

    $id('app').addEventListener('click', (event) => {
      const target = (event.target as HTMLElement | null)?.closest<HTMLElement>('[data-action]');
      if (target && !target.dataset.tool) {
        this.onActionClick(target);
      }
    });

    $id('overlay-image').addEventListener('error', () => {
      if (!this.referenceOverlay || this.compareMode) {
        return;
      }
      const overlay = $id<HTMLImageElement>('overlay-image');
      overlay.removeAttribute('src');
      delete overlay.dataset.url;
      this.referenceOverlay = false;
      this.showToast('Reference overlay image could not be loaded.', 'alert');
      this.renderAll();
    });

    $id('btn-licenses').addEventListener('click', () => this.openLicenses());
    $id('btn-close-licenses').addEventListener('click', () => this.closeLicenses());
    $id('license-modal').addEventListener('click', (event) => {
      if ((event.target as HTMLElement).classList.contains('modal-backdrop')) {
        this.closeLicenses();
      }
    });

    window.addEventListener('keydown', (event) => this.onGlobalKeyDown(event));
    document.addEventListener('visibilitychange', () => {
      if (!document.hidden) {
        this.poller.pollNow();
      }
    });
    window.addEventListener('online', () => this.poller.pollNow());
  }

  private onGlobalKeyDown(event: KeyboardEvent): void {
    const modal = $id('license-modal');
    if (!modal.hidden) {
      if (event.key === 'Escape') {
        event.preventDefault();
        this.closeLicenses();
        return;
      }
      if (event.key === 'Tab') {
        this.trapModalFocus(event);
      }
      return;
    }
    if (event.key === 'Escape' && this.selectedPartId) {
      this.selectPart(null);
    }
  }

  private trapModalFocus(event: KeyboardEvent): void {
    const card = $id('license-modal').querySelector<HTMLElement>('.modal-card');
    if (!card) {
      return;
    }
    const focusable = [...card.querySelectorAll<HTMLElement>('button, [href], input, [tabindex]:not([tabindex="-1"])')]
      .filter((element) => !element.hasAttribute('disabled') && element.offsetParent !== null);
    if (focusable.length === 0) {
      event.preventDefault();
      card.focus();
      return;
    }
    const first = focusable[0] as HTMLElement;
    const last = focusable[focusable.length - 1] as HTMLElement;
    const active = document.activeElement;
    if (event.shiftKey && (active === first || active === card)) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && active === last) {
      event.preventDefault();
      first.focus();
    }
  }

  private openLicenses(): void {
    const modal = $id('license-modal');
    modal.hidden = false;
    $id('btn-licenses').setAttribute('aria-expanded', 'true');
    const card = modal.querySelector<HTMLElement>('.modal-card');
    card?.focus();
  }

  private closeLicenses(): void {
    const modal = $id('license-modal');
    if (modal.hidden) {
      return;
    }
    modal.hidden = true;
    $id('btn-licenses').setAttribute('aria-expanded', 'false');
    $id('btn-licenses').focus();
  }

  // ---------------------------------------------------------------------------
  // Manifest and model lifecycle
  // ---------------------------------------------------------------------------

  private handleManifest(manifest: Manifest, _meta: PollSuccessMeta): void {
    const connectionChanged = this.connection !== 'online' || this.pollError !== null;
    const wasReconnecting = this.connection === 'reconnecting';
    this.connection = 'online';
    this.pollError = null;

    const signature = manifestSignature(manifest);
    if (signature === this.appliedSignature) {
      if (connectionChanged) {
        if (wasReconnecting) {
          this.showToast('Reconnected to the scene', 'check');
          const targetUrl = this.resolvedGlb;
          if (this.modelPhase === 'error' && targetUrl && this.loadError?.url === targetUrl) {
            this.beginModelLoad(targetUrl, manifest.displayed);
            return;
          }
        }
        this.renderAll();
      }
      return;
    }

    if (wasReconnecting) {
      this.showToast('Reconnected to the scene', 'check');
    }

    const glbUrl = manifest.glb !== null && manifest.glb.length > 0 ? resolveRelativeAssetUrl(this.manifestUrl, manifest.glb) : null;
    const nextComparison = manifest.comparison ? resolveComparison(this.manifestUrl, manifest.comparison) : null;
    const nextComparisonSignature = nextComparison ? comparisonSignature(nextComparison) : null;

    this.manifest = manifest;
    this.appliedSignature = signature;
    this.resolvedGlb = glbUrl;

    if (!nextComparison || !nextComparisonSignature) {
      this.comparison = null;
      this.comparisonSignature = null;
      this.referenceOverlay = false;
      this.compareTab = 'side';
      this.overlayOpacity = 0.5;
      if (this.compareMode) {
        this.compareMode = false;
        this.inspectorTab = this.tabBeforeCompare;
      }
    } else {
      const changed = nextComparisonSignature !== this.comparisonSignature;
      if (changed) {
        const isFirstComparison = this.comparison === null;
        this.overlayOpacity = clampOpacity(nextComparison.opacity, 0.5);
        if (isFirstComparison) {
          this.referenceOverlay = false;
          this.compareTab = 'side';
        }
      }
      this.comparison = nextComparison;
      this.comparisonSignature = nextComparisonSignature;
    }

    if (glbUrl === null) {
      this.cancelModel();
    } else if (this.loadTarget && this.loadTarget.url === glbUrl) {
      this.loadTarget.revision = manifest.displayed;
    } else if (this.modelReady && this.modelReady.url === glbUrl) {
      if (this.loadTarget) {
        this.loads.cancel();
        this.loadTarget = null;
      }
      this.loadError = null;
      this.loadProgress = 1;
      this.modelPhase = 'ready';
      if (this.modelReady.revision !== manifest.displayed) {
        this.modelReady.revision = manifest.displayed;
        if (this.modelInfo) {
          this.modelInfo.revision = manifest.displayed;
        }
      }
    } else if (this.loadError && this.loadError.url === glbUrl && this.modelReady?.url !== glbUrl) {
      this.modelPhase = 'error';
    } else {
      this.beginModelLoad(glbUrl, manifest.displayed);
      // beginModelLoad renders; avoid a second full render below.
      this.announceIfStatusChanged();
      return;
    }

    this.renderAll();
    this.announceIfStatusChanged();
  }

  private handleManifestFailure(error: PollError, _meta: PollFailureMeta): void {
    this.connection = 'reconnecting';
    this.pollError = error;
    this.renderAll();
    this.announceIfStatusChanged();
  }

  private cancelModel(): void {
    this.loads.cancel();
    this.loadTarget = null;
    this.loadError = null;
    this.loadProgress = null;
    this.modelReady = null;
    this.modelPhase = 'none';
    this.modelInfo = null;
    this.selectedPartId = null;
    this.expandedIds.clear();
    this.view.clearModel();
  }

  private beginModelLoad(url: string, revision: string | null): void {
    const target: TargetModel = { url, revision };
    this.loadTarget = target;
    this.loadError = null;
    this.loadProgress = null;
    this.modelPhase = 'loading';
    this.renderAll();

    void this.loads
      .start(
        url,
        (assetUrl, signal, onProgress) => this.loadModelAsset(assetUrl, signal, onProgress),
        (fraction) => {
          if (this.loadTarget !== target) {
            return;
          }
          this.loadProgress = fraction;
          this.updateLoadingProgressDom();
        },
      )
      .then((outcome) => {
        if (outcome.status === 'discarded') {
          if (outcome.value) {
            disposeObject3D(outcome.value.root);
          }
          return;
        }
        if (this.loadTarget !== target) {
          if (outcome.status === 'loaded') {
            disposeObject3D(outcome.value.root);
          }
          return;
        }
        if (outcome.status === 'error') {
          this.loadTarget = null;
          this.loadProgress = null;
          this.loadError = { url, revision: target.revision, message: cleanGlbError(outcome.error) };
          this.modelPhase = 'error';
          this.renderAll();
          this.announceIfStatusChanged();
          return;
        }

        try {
          const previousSelection = this.selectedPartId ? this.findPart(this.selectedPartId) : undefined;
          const selectionIdentity = previousSelection
            ? { id: previousSelection.id, name: previousSelection.name, bkId: previousSelection.bkId }
            : null;
          const { root, associations, clip } = outcome.value;
          const info = this.view.setModel(root, target.revision, associations, clip);
          this.modelInfo = info;
          this.modelReady = { url, revision: target.revision };
          this.expandedIds = new Set(info.parts.filter((part) => part.childIds.length > 0).map((part) => part.id));
          this.selectedPartId = restoreSelectedPartId(info.parts, selectionIdentity);
          this.view.selectPart(this.selectedPartId);
          this.loadTarget = null;
          this.loadError = null;
          this.loadProgress = 1;
          this.modelPhase = 'ready';
          this.renderAll();
          this.announceIfStatusChanged();
        } catch (reason) {
          disposeObject3D(outcome.value.root);
          this.loadTarget = null;
          this.loadProgress = null;
          this.loadError = { url, revision: target.revision, message: cleanGlbError(reason) };
          this.modelPhase = 'error';
          this.renderAll();
          this.announceIfStatusChanged();
        }
      });
  }

  private async loadModelAsset(
    url: string,
    signal: AbortSignal,
    onProgress: (fraction: number | null) => void,
  ): Promise<ParsedModel> {
    let buffer = this.glbCache.get(url);
    if (buffer) {
      this.glbCache.delete(url);
      this.glbCache.set(url, buffer);
      onProgress(1);
    } else {
      const response = await fetch(url, {
        signal,
        cache: 'default',
        headers: { Accept: 'model/gltf-binary, application/octet-stream;q=0.9, */*;q=0.5' },
      });
      if (!response.ok) {
        throw new Error(
          response.status === 404
            ? 'Model file not found (HTTP 404).'
            : `Model request failed (HTTP ${response.status}).`,
        );
      }
      const downloaded = await readResponseBuffer(response, signal, onProgress);
      if (signal.aborted) {
        throw new DOMException('The operation was aborted.', 'AbortError');
      }
      this.cacheBuffer(url, downloaded);
      buffer = downloaded;
    }

    if (signal.aborted) {
      throw new DOMException('The operation was aborted.', 'AbortError');
    }

    const loader = new GLTFLoader();
    try {
      const basePath = new URL('.', url).href;
      const gltf = await loader.parseAsync(buffer, basePath);
      const associations = (gltf.parser?.associations ?? null) as unknown as GltfAssociations | null;
      return { root: gltf.scene, associations, clip: gltf.animations[0] };
    } catch (reason) {
      throw new Error(cleanGlbError(reason));
    }
  }

  private cacheBuffer(url: string, buffer: ArrayBuffer): void {
    if (this.glbCache.size >= GLB_CACHE_LIMIT && !this.glbCache.has(url)) {
      const oldest = this.glbCache.keys().next().value as string | undefined;
      if (oldest) {
        this.glbCache.delete(oldest);
      }
    }
    this.glbCache.set(url, buffer);
  }

  private retryModelLoad(): void {
    if (!this.manifest || !this.resolvedGlb) {
      this.poller.pollNow();
      return;
    }
    this.beginModelLoad(this.resolvedGlb, this.manifest.displayed);
  }

  // ---------------------------------------------------------------------------
  // User interactions
  // ---------------------------------------------------------------------------

  private onToolClick(tool: ToolName): void {
    if (tool === 'reference') {
      this.toggleReference();
      return;
    }
    if (!this.modelInfo || this.compareMode) {
      return;
    }
    switch (tool) {
      case 'dimensions':
        this.dimensionsEnabled = !this.dimensionsEnabled;
        this.view.setDimensionsEnabled(this.dimensionsEnabled);
        this.renderChrome();
        break;
      case 'wireframe':
        this.wireframeEnabled = !this.wireframeEnabled;
        this.view.setWireframe(this.wireframeEnabled);
        this.renderChrome();
        break;
      case 'projection':
        this.view.setProjection(this.view.getProjection() === 'perspective' ? 'orthographic' : 'perspective');
        this.renderChrome();
        break;
      default:
        break;
    }
  }

  private onActionClick(target: HTMLElement): void {
    switch (target.dataset.action) {
      case 'fit-all':
        if (this.modelInfo && !this.compareMode) {
          this.view.fitAll();
        }
        break;
      case 'retry-connection':
        this.poller.pollNow();
        break;
      case 'retry-model':
        this.retryModelLoad();
        break;
      case 'clear-selection':
        this.selectPart(null);
        break;
      case 'focus-selected':
        this.focusSelected();
        break;
      case 'copy-bk-id':
        void this.copyPartId(target);
        break;
      case 'toggle-reference':
        this.toggleReference();
        break;
      case 'toggle-compare-mode':
        this.setMode(this.compareMode ? 'model' : 'compare');
        break;
      case 'set-compare-tab': {
        const tab = target.dataset.compareTab;
        if (isCompareTab(tab)) {
          this.setCompareTab(tab, true);
        }
        break;
      }
      case 'close-licenses':
        this.closeLicenses();
        break;
      default:
        break;
    }
  }

  private onScenePick(event: PickEvent): void {
    if (!event.partId) {
      this.selectPart(null);
      return;
    }
    this.selectPart(event.partId);
    if (event.focus) {
      this.focusSelected();
    }
  }

  private toggleReference(): void {
    if (!this.comparison || this.compareMode || !this.modelInfo) {
      return;
    }
    this.referenceOverlay = !this.referenceOverlay;
    this.renderAll();
  }

  private setOverlayOpacity(value: number): void {
    this.overlayOpacity = clampOpacity(value, this.overlayOpacity);
    this.syncOverlayOpacityUi();
  }

  private setMode(mode: 'model' | 'compare'): void {
    if (mode === 'compare' && !this.comparison) {
      return;
    }
    const nextCompare = mode === 'compare';
    if (this.compareMode === nextCompare) {
      return;
    }
    if (nextCompare) {
      this.tabBeforeCompare = this.inspectorTab;
      this.compareMode = true;
      this.inspectorTab = 'review';
    } else {
      this.compareMode = false;
      this.inspectorTab = this.tabBeforeCompare;
    }
    this.renderAll();
  }

  private setCompareTab(tab: CompareTab, openBoard: boolean): void {
    if (!this.comparison) {
      return;
    }
    this.compareTab = tab;
    if (openBoard && !this.compareMode) {
      this.tabBeforeCompare = this.inspectorTab;
      this.compareMode = true;
      this.inspectorTab = 'review';
    }
    this.renderAll();
  }

  private setInspectorTab(tab: InspectorTab): void {
    this.inspectorTab = tab;
    if (this.compareMode) {
      this.tabBeforeCompare = tab;
    }
    this.renderTabs();
  }

  private selectPart(partId: string | null): void {
    let nextId = partId;
    if (!nextId || !this.findPart(nextId)) {
      nextId = null;
    }
    if (nextId) {
      let parentId = this.findPart(nextId)?.parentId ?? null;
      let expandedChanged = false;
      while (parentId) {
        if (!this.expandedIds.has(parentId)) {
          this.expandedIds.add(parentId);
          expandedChanged = true;
        }
        parentId = this.findPart(parentId)?.parentId ?? null;
      }
      if (expandedChanged) {
        this.renderHierarchy();
      }
    }
    this.selectedPartId = nextId;
    this.view.selectPart(nextId);
    this.renderSelection();
    this.updateTreeSelection();
  }

  private focusSelected(): void {
    if (!this.modelInfo || !this.selectedPartId || this.compareMode) {
      return;
    }
    const part = this.findPart(this.selectedPartId);
    if (part && !part.empty) {
      this.view.focusPart(part.id);
    }
  }

  private findPart(partId: string): PartInfo | undefined {
    return this.modelInfo?.parts.find((part) => part.id === partId);
  }

  private async copyPartId(button: HTMLElement): Promise<void> {
    const value = button.dataset.bkId ?? '';
    if (!value) {
      return;
    }
    const copied = await this.writeClipboard(value);
    if (copied) {
      button.classList.add('is-copied');
      button.innerHTML = iconMarkup('check');
      const id = button.dataset.bkId;
      window.setTimeout(() => {
        if (button.isConnected && button.dataset.bkId === id) {
          button.classList.remove('is-copied');
          button.innerHTML = iconMarkup('copy');
        }
      }, 1600);
      this.showToast(`Copied ${value}`, 'check');
    } else {
      this.showToast('Clipboard unavailable in this browser.', 'alert');
    }
  }

  private async writeClipboard(text: string): Promise<boolean> {
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text);
        return true;
      }
    } catch {
      // Fall through to the selection-based fallback.
    }
    const textarea = document.createElement('textarea');
    textarea.value = text;
    textarea.setAttribute('readonly', '');
    textarea.style.position = 'fixed';
    textarea.style.opacity = '0';
    textarea.style.pointerEvents = 'none';
    document.body.appendChild(textarea);
    textarea.select();
    let ok = false;
    try {
      ok = document.execCommand('copy');
    } catch {
      ok = false;
    }
    textarea.remove();
    return ok;
  }

  // ---------------------------------------------------------------------------
  // Hierarchy interactions
  // ---------------------------------------------------------------------------

  private onHierarchyClick(event: MouseEvent): void {
    const target = event.target as HTMLElement;
    const twisty = target.closest<HTMLElement>('.tree-twisty[data-part-id]');
    if (twisty?.dataset.partId) {
      this.toggleBranch(twisty.dataset.partId, true);
      return;
    }
    const row = target.closest<HTMLElement>('.tree-row');
    if (row?.dataset.partId) {
      this.selectPart(row.dataset.partId);
    }
  }

  private onHierarchyDoubleClick(event: MouseEvent): void {
    const target = event.target as HTMLElement;
    if (target.closest('.tree-twisty')) {
      return;
    }
    const row = target.closest<HTMLElement>('.tree-row');
    if (row?.dataset.partId) {
      this.selectPart(row.dataset.partId);
      this.focusSelected();
    }
  }

  private onHierarchyKeyDown(event: KeyboardEvent): void {
    const target = event.target as HTMLElement;
    const row = target.closest<HTMLElement>('.tree-row');
    if (!row || !this.modelInfo) {
      return;
    }
    const partId = row.dataset.partId;
    if (!partId) {
      return;
    }
    const part = this.findPart(partId);
    if (!part) {
      return;
    }
    const rows = [...$id('hierarchy').querySelectorAll<HTMLElement>('.tree-row')];
    const index = rows.indexOf(row);
    const moveTo = (nextRow: HTMLElement | null | undefined): void => {
      if (!nextRow) {
        return;
      }
      const nextId = nextRow.dataset.partId;
      if (nextId) {
        this.selectPart(nextId);
      }
      this.rowElement(nextId ?? '')?.focus();
    };

    switch (event.key) {
      case 'ArrowDown':
        event.preventDefault();
        moveTo(rows[index + 1]);
        break;
      case 'ArrowUp':
        event.preventDefault();
        moveTo(rows[index - 1]);
        break;
      case 'Home':
        event.preventDefault();
        moveTo(rows[0]);
        break;
      case 'End':
        event.preventDefault();
        moveTo(rows[rows.length - 1]);
        break;
      case 'ArrowRight':
        if (part.childIds.length > 0) {
          event.preventDefault();
          if (!this.expandedIds.has(partId)) {
            this.expandedIds.add(partId);
            this.renderHierarchy();
            this.rowElement(partId)?.focus();
          } else {
            moveTo(this.rowElement(part.childIds[0] ?? ''));
          }
        }
        break;
      case 'ArrowLeft':
        event.preventDefault();
        if (part.childIds.length > 0 && this.expandedIds.has(partId)) {
          this.expandedIds.delete(partId);
          this.renderHierarchy();
          this.rowElement(partId)?.focus();
        } else if (part.parentId) {
          moveTo(this.rowElement(part.parentId));
        }
        break;
      default:
        break;
    }
  }

  private rowElement(partId: string): HTMLElement | null {
    return $id('hierarchy').querySelector<HTMLElement>(`.tree-row[data-part-id="${partId}"]`);
  }

  private toggleBranch(partId: string, refocus: boolean): void {
    if (this.expandedIds.has(partId)) {
      this.expandedIds.delete(partId);
    } else {
      this.expandedIds.add(partId);
    }
    this.renderHierarchy();
    if (refocus) {
      this.rowElement(partId)?.focus();
    }
  }

  private toggleAllBranches(): void {
    if (!this.modelInfo) {
      return;
    }
    const expandable = this.modelInfo.parts.filter((part) => part.childIds.length > 0);
    if (expandable.length === 0) {
      return;
    }
    if (this.expandedIds.size > 0) {
      this.expandedIds.clear();
    } else {
      this.expandedIds = new Set(expandable.map((part) => part.id));
    }
    this.renderHierarchy();
  }

  // ---------------------------------------------------------------------------
  // Rendering
  // ---------------------------------------------------------------------------

  private getPrimaryStatus(): PrimaryStatus {
    if (!$id('clip-header').hidden) {
      return this.modelPhase === 'ready' ? 'live' : this.modelPhase === 'none' ? 'empty' : this.modelPhase;
    }
    return derivePrimaryStatus({
      connection: this.connection,
      manifest: this.manifest,
      modelPhase: this.modelPhase,
      hasModel: this.modelReady !== null,
    });
  }

  private announceIfStatusChanged(): void {
    const status = this.getPrimaryStatus();
    if (status === this.lastAnnouncedStatus) {
      return;
    }
    this.lastAnnouncedStatus = status;
    const presentation = presentStatus(status, this.modelReady !== null);
    const scene = this.manifest ? displaySceneName(this.manifest.scene) : 'Viewer';
    $id('sr-status').textContent = `${scene}: ${presentation.label}`;
  }

  private getBlockingState(): BlockingState | null {
    if (this.compareMode) {
      return null;
    }
    if (this.connection === 'connecting' && !this.manifest) {
      return 'connecting';
    }
    if (this.connection === 'reconnecting' && !this.manifest) {
      return 'reconnect';
    }
    if (!this.manifest) {
      return null;
    }
    if (this.modelPhase === 'error' && !this.modelReady) {
      return 'load-error';
    }
    if (this.manifest.error && !this.modelReady) {
      return 'manifest-error';
    }
    if (!this.resolvedGlb && !this.modelReady) {
      return 'empty';
    }
    if (this.modelPhase === 'loading' && !this.modelReady) {
      return 'loading';
    }
    return null;
  }

  private renderAll(): void {
    if (this.compareMode && this.view.playback?.playing) this.view.togglePlayback();
    this.renderTimeline();
    this.renderChrome();
    this.renderMetrics();
    this.renderSelection();
    this.renderHierarchy();
    this.renderReview();
    this.renderCompareBoard();
    this.renderStageState();
    this.renderNotices();
    this.renderTabs();
    this.renderOverlayControls();
    this.syncOverlayOpacityUi();
    this.announceIfStatusChanged();
  }

  private renderChrome(): void {
    const activeStatus = this.getPrimaryStatus();
    const presentation = presentStatus(activeStatus, this.modelReady !== null);
    const app = $id('app');
    const mode = this.compareMode ? 'compare' : 'model';
    const projection = this.view.getProjection();
    const hasModel = this.modelInfo !== null;

    app.dataset.status = activeStatus;
    app.dataset.mode = mode;
    app.dataset.connection = this.connection;
    app.dataset.modelState = this.modelPhase;
    app.dataset.comparison = String(this.comparison !== null);
    app.dataset.overlay = String(this.referenceOverlay && !this.compareMode && this.comparison !== null);
    app.dataset.wireframe = String(this.wireframeEnabled);
    app.dataset.dimensions = String(this.dimensionsEnabled);
    app.dataset.projection = projection;
    $id('stage').dataset.mode = mode;

    const sceneName = this.manifest
      ? displaySceneName(this.manifest.scene)
      : this.connection === 'connecting'
        ? 'Connecting…'
        : 'Manifest unavailable';
    const sceneNameElement = $id('scene-name');
    sceneNameElement.textContent = sceneName;
    sceneNameElement.title = sceneName;
    document.title = this.manifest ? `${sceneName} · Baku Kit Viewer` : 'Baku Kit Viewer';

    const head = this.manifest?.head ?? '';
    const shown = this.modelReady?.revision ?? null;
    const headElement = $id('revision-head');
    const shownElement = $id('revision-shown');
    headElement.textContent = shortRevision(head);
    headElement.title = head ? `Head revision: ${head}` : 'No head revision';
    shownElement.textContent = shortRevision(shown);
    shownElement.title = shown ? `Revision on screen: ${shown}` : 'No model on screen';
    shownElement.classList.toggle('is-different', Boolean(this.modelReady && this.manifest && shown !== this.manifest.head));

    const statusPill = $id('status-pill');
    statusPill.dataset.tone = presentation.tone;
    $id('status-label').textContent = presentation.label;
    statusPill.title = this.statusTooltip(activeStatus);

    $id('mode-model').classList.toggle('is-active', !this.compareMode);
    $id('mode-model').setAttribute('aria-selected', String(!this.compareMode));
    const compareButton = $id<HTMLButtonElement>('mode-compare');
    compareButton.classList.toggle('is-active', this.compareMode);
    compareButton.setAttribute('aria-selected', String(this.compareMode));
    compareButton.disabled = this.comparison === null;
    $id('compare-pip').hidden = this.comparison === null;
    $id('view-presets').hidden = this.compareMode || !hasModel;
    $id('review-dot').hidden = this.comparison === null;

    document.querySelectorAll<HTMLButtonElement>('[data-tool]').forEach((button) => {
      switch (button.dataset.tool) {
        case 'dimensions':
          button.disabled = !hasModel || this.compareMode;
          button.setAttribute('aria-pressed', String(this.dimensionsEnabled));
          button.title = 'Toggle dimension guides';
          break;
        case 'wireframe':
          button.disabled = !hasModel || this.compareMode;
          button.setAttribute('aria-pressed', String(this.wireframeEnabled));
          button.title = 'Toggle wireframe';
          break;
        case 'reference':
          button.disabled = this.comparison === null || this.compareMode || !hasModel;
          button.setAttribute('aria-pressed', String(this.referenceOverlay && !this.compareMode));
          button.title = this.comparison
            ? hasModel
              ? 'Toggle reference overlay'
              : 'Reference overlay needs a model on screen'
            : 'Reference overlay needs comparison images';
          break;
        case 'projection':
          button.disabled = !hasModel || this.compareMode;
          button.setAttribute('aria-pressed', String(projection === 'orthographic'));
          button.title = 'Toggle orthographic projection';
          break;
        default:
          break;
      }
    });

    document.querySelectorAll<HTMLButtonElement>('[data-action="fit-all"]').forEach((button) => {
      button.disabled = !hasModel || this.compareMode;
    });

    const overlayLayer = $id('overlay-layer');
    const showOverlay = !this.compareMode && this.referenceOverlay && this.comparison !== null;
    overlayLayer.hidden = !showOverlay;
    if (showOverlay && this.comparison) {
      const overlay = $id<HTMLImageElement>('overlay-image');
      if (overlay.dataset.url !== this.comparison.right) {
        overlay.dataset.url = this.comparison.right;
        overlay.src = this.comparison.right;
      }
    }

    if (activeStatus === 'stale') {
      statusPill.title = `Stale preview: showing ${shown ?? 'nothing'} while head is ${head || 'unknown'}`;
    } else if (activeStatus === 'loading') {
      statusPill.title = `Loading ${this.loadTarget?.revision ?? 'the next revision'} while keeping the current view`;
    } else if (activeStatus === 'error') {
      statusPill.title = this.manifest?.error ?? this.loadError?.message ?? this.pollError?.message ?? 'The viewer reported an error';
    }
  }

  private statusTooltip(status: PrimaryStatus): string {
    switch (status) {
      case 'live':
        return 'Published manifest is loaded. This view reflects Baku Kit publications, not direct edits in Blender. Refresh after edit.';
      case 'stale':
        return 'The preview is behind the scene head';
      case 'loading':
        return 'Loading geometry; the camera stays where you left it';
      case 'empty':
        return 'The manifest has no displayed geometry yet';
      case 'error':
        return 'An error is associated with this revision';
      case 'reconnecting':
        return 'Lost contact with manifest.json; retrying with backoff';
      default:
        return 'Read-only polling of relative manifest.json with caching disabled';
    }
  }

  private renderTimeline(): void {
    const state = this.view.playback;
    $id('timeline').hidden = !state || this.compareMode;
    if (!state || this.compareMode) return;
    const { frame, frames, time, playing, fps } = state;
    const slider = $id<HTMLInputElement>('frame-slider');
    slider.max = String(frames);
    slider.valueAsNumber = frame;
    slider.setAttribute('aria-valuetext', `Frame ${frame} of ${frames}, ${time.toFixed(3)} seconds`);
    const play = $id('playback');
    const label = playing ? 'Pause' : 'Play';
    if (play.title !== label) {
      play.title = label;
      play.setAttribute('aria-label', label);
      play.innerHTML = iconMarkup(playing ? 'pause' : 'play');
    }
    $id<HTMLButtonElement>('first-frame').disabled = $id<HTMLButtonElement>('previous-frame').disabled = frame === 1;
    $id<HTMLButtonElement>('last-frame').disabled = $id<HTMLButtonElement>('next-frame').disabled = frame === frames;
    const readout = $id('frame-readout');
    const clips = this.view.clips;
    if (clips) {
      for (const side of ['left', 'right'] as const) {
        const clip = clips[side];
        const percent = Number((clip.progress * 100).toFixed(2));
        $id(`${side}-readout`).textContent = `${clip.time.toFixed(3)} s · ${clip.frame} / ${clip.frames} · ${percent}%`;
        $id(`${side}-name`).title = `${clip.fps} fps`;
      }
      for (const mode of ['elapsed', 'normalized']) $id(mode).setAttribute('aria-pressed', String(clips.mode === mode));
      readout.textContent = `Step: 1/${fps} s · ${frames} frames`;
      return;
    }
    readout.textContent = `${time.toFixed(3)} s · ${frame} / ${frames}`;
    readout.title = `${fps} fps`;
    readout.style.minWidth = `${((frames - 1) / fps).toFixed(3).length + 2 * String(frames).length + 8}ch`;
  }

  private renderDimensions(): void {
    const info = this.modelInfo;
    $id('metric-width').textContent = info ? formatMeters(info.dimensions.width) : '—';
    $id('metric-depth').textContent = info ? formatMeters(info.dimensions.depth) : '—';
    $id('metric-height').textContent = info ? formatMeters(info.dimensions.height) : '—';
    const dims = this.view.getSelectedPart()?.dimensions;
    if (dims) {
      const values = [dims.width, dims.depth, dims.height];
      document.querySelectorAll('.selection-dim b').forEach((node, i) => {
        node.textContent = formatMeters(values[i]!);
      });
    }
  }

  private renderMetrics(): void {
    const info = this.modelInfo;
    const partCount = info?.partCount ?? 0;
    this.renderDimensions();
    $id('metric-tris').textContent = info ? formatTriangleCount(info.triangleCount) : '0';
    $id('metric-parts').textContent = String(partCount);
    $id('metric-parts-label').textContent = partCount === 1 ? 'part' : 'parts';
    $id('parts-tab-count').textContent = String(partCount);
  }

  private renderSelection(): void {
    const container = $id('selection-card');
    const part = this.selectedPartId ? this.findPart(this.selectedPartId) : undefined;
    if (!this.modelInfo || !part) {
      const message = this.modelInfo
        ? 'Pick a part from the hierarchy or click it in 3D. Double-click to frame it.'
        : 'Parts become selectable once geometry is on screen.';
      container.innerHTML = `
        <div class="selection-empty">
          <span class="selection-empty__icon">${iconMarkup('focus')}</span>
          <div>
            <strong>No part selected</strong>
            <p>${escapeHtml(message)}</p>
          </div>
        </div>`;
      return;
    }

    const dims = part.dimensions;
    const materials = part.materials;
    const materialText = materials.length > 0
      ? `<span title="${escapeHtml(materials.join(', '))}">${escapeHtml(materials.slice(0, 2).join(' · '))}${materials.length > 2 ? ` +${materials.length - 2}` : ''}</span>`
      : '';
    const bkRow = part.bkId
      ? `<span class="bk-badge" title="bk_id: ${escapeHtml(part.bkId)}"><span class="bk-badge__key">bk_id</span><span>${escapeHtml(part.bkId)}</span></span>
         <button type="button" class="copy-btn" data-action="copy-bk-id" data-bk-id="${escapeHtml(part.bkId)}" aria-label="Copy part ID ${escapeHtml(part.bkId)}" title="Copy bk_id">${iconMarkup('copy')}</button>`
      : '<span class="selection-id-empty">No bk_id extra on this node</span>';

    container.innerHTML = `
      <div class="selection-body">
        <div class="selection-head">
          <div>
            <div class="selection-kicker"><span class="selection-dot"></span>Selected part</div>
            <h3 class="selection-name">${escapeHtml(part.name)}</h3>
          </div>
          <button type="button" class="icon-btn" data-action="clear-selection" aria-label="Clear selection" title="Clear selection">${iconMarkup('close')}</button>
        </div>
        <div class="bk-id-row">${bkRow}</div>
        <div class="selection-dims" aria-label="Part dimensions in Blender axes, meters">
          <span class="selection-dim selection-dim--x">X <b>${formatMeters(dims.width)}</b></span>
          <span class="selection-dim selection-dim--y">Y <b>${formatMeters(dims.depth)}</b></span>
          <span class="selection-dim selection-dim--z">Z <b>${formatMeters(dims.height)}</b></span>
        </div>
        <div class="selection-foot">
          <div class="selection-meta">
            <span><strong>${formatTriangleCount(part.totalTriangles)}</strong> tris</span>
            ${materialText}
          </div>
          <button type="button" class="btn-focus" data-action="focus-selected" ${part.empty ? 'disabled' : ''} title="Frame this part (or double-click its row)">
            ${iconMarkup('focus')}<span>Focus part</span>
          </button>
        </div>
      </div>`;
  }

  private renderHierarchy(): void {
    const container = $id('hierarchy');
    const empty = $id('hierarchy-empty');
    const collapseButton = $id<HTMLButtonElement>('btn-tree-collapse');
    const info = this.modelInfo;
    container.replaceChildren();

    if (!info || info.parts.length === 0) {
      empty.hidden = false;
      container.hidden = true;
      collapseButton.disabled = true;
      collapseButton.textContent = 'Collapse';
      collapseButton.title = 'No branches to collapse';
      return;
    }

    empty.hidden = true;
    container.hidden = false;
    const expandable = info.parts.filter((part) => part.childIds.length > 0);
    collapseButton.disabled = expandable.length === 0;
    collapseButton.textContent = this.expandedIds.size > 0 ? 'Collapse' : 'Expand';
    collapseButton.title = this.expandedIds.size > 0 ? 'Collapse all branches' : 'Expand all branches';

    const partById = new Map(info.parts.map((part) => [part.id, part]));
    const visible: PartInfo[] = [];
    const walk = (ids: string[]): void => {
      for (const id of ids) {
        const part = partById.get(id);
        if (!part) {
          continue;
        }
        visible.push(part);
        if (part.childIds.length > 0 && this.expandedIds.has(part.id)) {
          walk(part.childIds);
        }
      }
    };
    walk(info.rootIds);

    const activeTabStop = visible.some((part) => part.id === this.selectedPartId)
      ? this.selectedPartId
      : visible[0]?.id ?? null;

    const fragment = document.createDocumentFragment();
    for (const part of visible) {
      const row = document.createElement('button');
      row.type = 'button';
      row.className = 'tree-row';
      row.setAttribute('role', 'treeitem');
      row.dataset.partId = part.id;
      row.dataset.kind = part.directMeshes > 0 ? 'mesh' : 'group';
      row.style.setProperty('--depth', String(part.depth));
      row.setAttribute('aria-level', String(part.depth + 1));
      row.setAttribute('aria-selected', String(part.id === this.selectedPartId));
      const hasChildren = part.childIds.length > 0;
      if (hasChildren) {
        row.setAttribute('aria-expanded', String(this.expandedIds.has(part.id)));
      }
      row.tabIndex = part.id === activeTabStop ? 0 : -1;

      const twisty = document.createElement('span');
      twisty.className = hasChildren ? 'tree-twisty' : 'tree-twisty tree-twisty--spacer';
      twisty.setAttribute('aria-hidden', 'true');
      if (hasChildren) {
        twisty.dataset.partId = part.id;
        twisty.innerHTML = iconMarkup('chevronRight');
      } else {
        twisty.innerHTML = iconMarkup('chevronRight');
      }

      const kind = document.createElement('span');
      kind.className = 'tree-kind';
      kind.innerHTML = part.directMeshes > 0 ? iconMarkup('cube') : iconMarkup('group');

      const name = document.createElement('span');
      name.className = 'tree-name';
      name.textContent = part.name;
      name.title = part.name;

      row.append(twisty, kind, name);
      if (part.bkId && part.bkId !== part.name) {
        const idBadge = document.createElement('span');
        idBadge.className = 'tree-bkid';
        idBadge.textContent = part.bkId.split('/').pop() || part.bkId;
        idBadge.title = `bk_id: ${part.bkId}`;
        row.append(idBadge);
      }
      fragment.append(row);
    }
    container.append(fragment);
  }

  private updateTreeSelection(): void {
    const rows = [...$id('hierarchy').querySelectorAll<HTMLElement>('.tree-row')];
    const selectedVisible = rows.some((row) => row.dataset.partId === this.selectedPartId);
    rows.forEach((row, index) => {
      const selected = row.dataset.partId === this.selectedPartId;
      row.setAttribute('aria-selected', String(selected));
      row.tabIndex = selectedVisible ? (selected ? 0 : -1) : index === 0 ? 0 : -1;
    });
  }

  private renderReview(): void {
    const container = $id('review-content');
    const comparison = this.comparison;
    if (!comparison) {
      container.innerHTML = `
        <div class="review-intro">
          <span class="eyebrow">Comparison</span>
          <h2>Variant review</h2>
          <p>Matched renders appear here when the scene manifest includes a comparison.</p>
        </div>
        <div class="review-empty">
          <span class="review-empty__icon">${iconMarkup('compare')}</span>
          <h3>No comparison yet</h3>
          <p>Reference overlays and side-by-side variant review become available when <code>manifest.json</code> supplies matched images.</p>
        </div>
        <div class="review-note">${iconMarkup('info')}<span>Read-only: the viewer never edits the scene or uploads images.</span></div>`;
      return;
    }

    const choice = (tab: CompareTab, icon: IconName, label: string): string => {
      const active = this.compareMode && this.compareTab === tab;
      return `<button type="button" class="compare-choice${active ? ' is-active' : ''}" data-action="set-compare-tab" data-compare-tab="${tab}" aria-pressed="${active}">
        ${iconMarkup(icon)}<span>${label}</span>
      </button>`;
    };

    container.innerHTML = `
      <div class="review-intro">
        <span class="eyebrow">Comparison</span>
        <h2>Variant review</h2>
        <p>Matched renders supplied with this revision. Compare alternatives without changing the working scene.</p>
        <div class="review-badges">
          <span class="review-badge">Matched camera</span>
          <span class="review-badge">Locked framing</span>
          <span class="review-badge">Real scale</span>
        </div>
      </div>
      <div class="compare-choice-grid" role="group" aria-label="Comparison layout">
        ${choice('side', 'compare', 'Side by side')}
        ${choice('overlay', 'overlay', 'Overlay')}
        ${choice('difference', 'difference', 'Difference')}
      </div>
      <button type="button" class="btn btn--primary btn--block" data-action="toggle-compare-mode">
        ${iconMarkup(this.compareMode ? 'cube' : 'compare')}<span>${this.compareMode ? 'Back to 3D view' : 'Open comparison board'}</span>
      </button>
      <div class="review-section">
        <div class="review-section__head">
          <div>
            <h3>Reference overlay</h3>
            <p>Layer the aligned right render over the live 3D stage.</p>
          </div>
          <button type="button" class="switch" role="switch" aria-checked="${this.referenceOverlay && !this.compareMode}" aria-label="Reference overlay" data-action="toggle-reference" ${this.compareMode || !this.modelInfo ? 'disabled' : ''}></button>
        </div>
        <div class="opacity-row">
          <label for="opacity-panel">Opacity</label>
          <input id="opacity-panel" type="range" min="0" max="100" step="1" value="${Math.round(this.overlayOpacity * 100)}" aria-label="Overlay opacity" data-opacity-input>
          <output for="opacity-panel" data-opacity-output>${formatOpacity(this.overlayOpacity)}</output>
        </div>
      </div>
      <div class="review-section">
        <div class="review-legend">
          <div class="review-legend__item"><span class="variant-tag">A</span><span>Left variant render</span></div>
          <div class="review-legend__item"><span class="variant-tag variant-tag--b">B</span><span>Right variant · Ref / overlay layer</span></div>
          <div class="review-legend__item"><span class="variant-tag variant-tag--diff">Δ</span><span>Difference image</span></div>
        </div>
      </div>
      <div class="review-note">${iconMarkup('info')}<span>Compare Overlay blends right over left live; the CLI-composited <code>overlay.png</code> is not layered again. Opening the board never moves the 3D camera.</span></div>`;
  }

  private renderCompareBoard(): void {
    const board = $id('compare-board');
    const content = $id('compare-content');
    const stage = $id('stage');
    board.hidden = !this.compareMode;
    stage.dataset.mode = this.compareMode ? 'compare' : 'model';

    document.querySelectorAll<HTMLButtonElement>('.compare-tab').forEach((button) => {
      const active = button.dataset.compare === this.compareTab;
      button.classList.toggle('is-active', active);
      button.setAttribute('aria-selected', String(active));
    });

    if (!this.compareMode || !this.comparison) {
      return;
    }

    const comparison = this.comparison;
    board.dataset.showOpacity = String(this.compareTab === 'overlay');
    let markup = '';
    if (this.compareTab === 'side') {
      markup = `
        <div class="compare-side">
          <figure class="variant-card">
            <figcaption class="variant-card__bar">
              <span class="variant-tag">A</span><span class="variant-name">Variant A</span><span class="variant-caption">Left · matched render</span>
            </figcaption>
            <div class="variant-card__stage">
              <div class="image-skeleton"></div>
              <div class="compare-image-wrap">
                <img class="compare-image" data-compare-key="left" alt="Variant A matched render" draggable="false" decoding="async">
              </div>
              <div class="image-fallback">${iconMarkup('image')}<span>Left image unavailable</span></div>
            </div>
          </figure>
          <figure class="variant-card">
            <figcaption class="variant-card__bar">
              <span class="variant-tag variant-tag--b">B</span><span class="variant-name">Variant B</span><span class="variant-caption">Right · matched render</span>
            </figcaption>
            <div class="variant-card__stage">
              <div class="image-skeleton"></div>
              <div class="compare-image-wrap">
                <img class="compare-image" data-compare-key="right" alt="Variant B matched render" draggable="false" decoding="async">
              </div>
              <div class="image-fallback">${iconMarkup('image')}<span>Right image unavailable</span></div>
            </div>
          </figure>
        </div>`;
    } else if (this.compareTab === 'overlay') {
      markup = `
        <div class="compare-single">
          <div class="compare-single__bar">
            <span class="variant-tag variant-tag--overlay">A/B</span><span class="variant-name">Overlay</span><span class="variant-caption">Left + right · interactive opacity</span>
          </div>
          <div class="compare-single__stage">
            <div class="image-stack">
              <div class="image-skeleton"></div>
              <img class="compare-image compare-image--base" data-compare-key="left" data-layer="base" alt="Left variant base render" draggable="false" decoding="async">
              <img class="compare-image compare-image--overlay" data-compare-key="right" data-layer="overlay" alt="Right variant overlay layer" draggable="false" decoding="async">
            </div>
            <div class="image-fallback">${iconMarkup('alert')}<span>Right overlay layer unavailable</span></div>
          </div>
        </div>`;
    } else {
      markup = `
        <div class="compare-single">
          <div class="compare-single__bar">
            <span class="variant-tag variant-tag--diff">Δ</span><span class="variant-name">Difference</span><span class="variant-caption">Variant A ↔ Variant B</span>
          </div>
          <div class="compare-single__stage">
            <div class="image-skeleton"></div>
            <img class="compare-image" data-compare-key="difference" alt="Difference image between Variant A and Variant B" draggable="false" decoding="async">
            <div class="image-fallback">${iconMarkup('image')}<span>Difference image unavailable</span></div>
          </div>
        </div>`;
    }
    content.innerHTML = markup;

    const keyToUrl: Record<string, string> = {
      left: comparison.left,
      right: comparison.right,
      difference: comparison.difference,
    };
    content.querySelectorAll<HTMLImageElement>('img[data-compare-key]').forEach((image) => {
      const key = image.dataset.compareKey ?? '';
      const url = keyToUrl[key];
      if (!url) {
        return;
      }
      const card = image.closest<HTMLElement>('.variant-card, .compare-single');
      const isStack = Boolean(card?.classList.contains('compare-single') && card.querySelector('.image-stack'));
      if (!card) {
        return;
      }
      const settle = (ok: boolean): void => {
        if (!isStack) {
          card.classList.toggle('is-ready', ok);
          card.classList.toggle('is-error', !ok);
          return;
        }
        if (image.dataset.layer === 'base') {
          card.classList.toggle('is-base-ready', ok);
          if (!ok) {
            card.classList.add('is-error');
          }
        } else {
          card.classList.toggle('is-overlay-ready', ok);
          card.classList.toggle('is-overlay-error', !ok);
        }
      };
      image.addEventListener('load', () => settle(true));
      image.addEventListener('error', () => settle(false));
      image.src = url;
      if (image.complete) {
        queueMicrotask(() => settle(image.naturalWidth > 0));
      }
    });
    this.syncOverlayOpacityUi();
  }

  private renderStageState(): void {
    const stateHost = $id('stage-state');
    const stage = $id('stage');
    const kind = this.getBlockingState();
    stage.dataset.blocking = kind ?? 'none';
    if (!kind) {
      stateHost.hidden = true;
      return;
    }

    const manifest = this.manifest;
    const scene = manifest ? displaySceneName(manifest.scene) : 'this scene';
    let markup = '';
    switch (kind) {
      case 'connecting':
        markup = this.stateCard({
          icon: '<span class="spinner" style="width:23px;height:23px;border-width:2.2px"></span>',
          iconClass: 'state-icon--loading',
          eyebrow: 'Connecting',
          title: 'Opening the review workspace',
          copy: 'Reading manifest.json from the viewer server. The first revision will appear automatically.',
          extra: '<div class="load-track is-indeterminate" aria-hidden="true"><div class="load-track__fill"></div></div>',
        });
        break;
      case 'reconnect': {
        const invalid = this.pollError?.kind === 'invalid';
        const timeout = this.pollError?.kind === 'timeout';
        markup = this.stateCard({
          icon: iconMarkup('reconnect'),
          iconClass: 'state-icon--reconnect',
          eyebrow: invalid ? 'Manifest issue' : 'Connection',
          title: invalid
            ? 'Manifest can’t be read'
            : timeout
              ? 'Manifest request timed out'
              : 'Can’t reach manifest.json',
          copy: invalid
            ? 'The server answered, but the manifest did not match the expected shape or used a non-relative asset URL. Retrying automatically.'
            : 'The viewer server did not answer. This page retries with backoff and reconnects on its own.',
          detail: this.pollError?.message ?? 'Waiting for the viewer server to respond.',
          detailError: true,
          actions: '<button type="button" class="btn btn--primary" data-action="retry-connection">Retry now</button>',
        });
        break;
      }
      case 'loading': {
        const percent = this.loadProgress;
        const trackClass = percent === null ? 'load-track is-indeterminate' : 'load-track';
        const fillStyle = percent === null ? '' : ` style="width:${progressPercent(percent)}"`;
        const revision = this.loadTarget?.revision;
        markup = this.stateCard({
          icon: '<span class="spinner" style="width:23px;height:23px;border-width:2.2px"></span>',
          iconClass: 'state-icon--loading',
          eyebrow: 'Loading geometry',
          title: revision ? `Loading ${shortRevision(revision)}` : 'Loading the displayed model',
          copy: 'Fetching the GLB for this revision and preparing its parts. Camera framing starts once the first model arrives.',
          extra: `<div class="${trackClass}" id="state-load-track" aria-hidden="true"><div class="load-track__fill" id="state-load-fill"${fillStyle}></div></div>`,
        });
        break;
      }
      case 'empty':
        markup = this.stateCard({
          icon: iconMarkup('empty'),
          eyebrow: 'Empty scene',
          title: 'No geometry yet',
          copy: 'The scene is connected. When a revision has a displayed model, it will appear here automatically without a reload.',
          detail: manifest?.head ? `HEAD ${shortRevision(manifest.head)} · DISPLAYED none` : undefined,
        });
        break;
      case 'manifest-error':
        markup = this.stateCard({
          icon: iconMarkup('alert'),
          iconClass: 'state-icon--error',
          eyebrow: 'Preview error',
          title: 'This revision could not be prepared',
          copy: 'The manifest reported an error. Polling stays active, so the view refreshes when a new revision is available.',
          detail: manifest?.error ?? 'Unknown preview error',
          detailError: true,
          actions: '<button type="button" class="btn btn--ghost" data-action="retry-connection">Check again</button>',
        });
        break;
      case 'load-error': {
        const revision = this.loadError?.revision;
        markup = this.stateCard({
          icon: iconMarkup('alert'),
          iconClass: 'state-icon--error',
          eyebrow: 'Load failed',
          title: 'Couldn’t load this revision',
          copy: `${scene} is connected, but the manifest’s GLB could not be displayed. Polling continues in the background.`,
          detail: `${revision ? `${shortRevision(revision)} · ` : ''}${this.loadError?.message ?? 'The GLB could not be loaded.'}`,
          detailError: true,
          actions: '<button type="button" class="btn btn--primary" data-action="retry-model">Retry load</button>',
        });
        break;
      }
    }

    stateHost.innerHTML = markup;
    stateHost.hidden = false;
  }

  private stateCard(options: {
    icon: string;
    iconClass?: string;
    eyebrow: string;
    title: string;
    copy: string;
    detail?: string;
    detailError?: boolean;
    extra?: string;
    actions?: string;
  }): string {
    return `
      <div class="state-card">
        <span class="state-icon ${options.iconClass ?? ''}">${options.icon}</span>
        <span class="eyebrow">${escapeHtml(options.eyebrow)}</span>
        <h2 class="state-title">${escapeHtml(options.title)}</h2>
        <p class="state-copy">${escapeHtml(options.copy)}</p>
        ${options.detail ? `<div class="state-detail${options.detailError ? ' state-detail--error' : ''}">${escapeHtml(options.detail)}</div>` : ''}
        ${options.extra ?? ''}
        ${options.actions ? `<div class="state-actions">${options.actions}</div>` : ''}
      </div>`;
  }

  private renderNotices(): void {
    const host = $id('stage-notices');
    if (this.getBlockingState() !== null) {
      host.replaceChildren();
      return;
    }

    const notices: string[] = [];
    const manifest = this.manifest;

    if (this.connection === 'reconnecting') {
      const detail = this.pollError?.message ?? 'Waiting for the viewer server to respond.';
      const lastKnown = this.modelReady?.revision
        ? `Keeping ${shortRevision(this.modelReady.revision)} on screen.`
        : manifest
          ? 'Keeping the last known scene state.'
          : '';
      notices.push(`
        <div class="notice notice--reconnect" role="status">
          <span class="spinner"></span>
          <span class="notice__label">Reconnecting</span>
          <span class="notice__text" title="${escapeHtml(detail)}">${escapeHtml(lastKnown || 'Waiting for manifest.json.')}</span>
          <button type="button" class="notice__btn" data-action="retry-connection">Retry now</button>
        </div>`);
    }

    if (manifest?.error) {
      notices.push(`
        <div class="notice notice--error" role="alert">
          ${iconMarkup('alert')}
          <span class="notice__label">Preview error</span>
          <span class="notice__text notice__text--clamp" title="${escapeHtml(manifest.error)}">${escapeHtml(manifest.error)}</span>
        </div>`);
    }

    if (this.loadError && this.modelReady && !manifest?.error) {
      notices.push(`
        <div class="notice notice--error" role="alert">
          ${iconMarkup('alert')}
          <span class="notice__label">Load failed</span>
          <span class="notice__text notice__text--clamp" title="${escapeHtml(this.loadError.message)}">${escapeHtml(this.loadError.message)}</span>
          <button type="button" class="notice__btn" data-action="retry-model">Retry load</button>
        </div>`);
    }

    if (this.loadTarget && this.modelReady) {
      const percent = this.loadProgress;
      const barClass = percent === null ? 'notice__bar is-indeterminate' : 'notice__bar';
      const fillStyle = percent === null ? '' : ` style="width:${progressPercent(percent)}"`;
      notices.push(`
        <div class="notice notice--loading" role="status">
          <span class="spinner"></span>
          <span class="notice__label">Loading ${escapeHtml(shortRevision(this.loadTarget.revision))}</span>
          <span class="notice__text">Showing ${escapeHtml(shortRevision(this.modelReady.revision))} · camera kept</span>
          <span class="${barClass}" aria-hidden="true"><span data-notice-load-fill${fillStyle}></span></span>
        </div>`);
    }

    if (
      manifest &&
      this.modelReady &&
      isManifestStale(manifest) &&
      !this.loadTarget &&
      !this.loadError
    ) {
      notices.push(`
        <div class="notice notice--stale" role="status">
          ${iconMarkup('info')}
          <span class="notice__label">Stale preview</span>
          <span class="notice__text">Showing <code class="notice__code">${escapeHtml(shortRevision(manifest.displayed))}</code> while head is <code class="notice__code">${escapeHtml(shortRevision(manifest.head))}</code>.</span>
        </div>`);
    }

    host.innerHTML = notices.join('');
  }

  private updateLoadingProgressDom(): void {
    const percent = this.loadProgress;
    const stateTrack = document.getElementById('state-load-track');
    const stateFill = document.getElementById('state-load-fill');
    if (stateTrack && stateFill) {
      if (percent === null) {
        stateTrack.classList.add('is-indeterminate');
        stateFill.style.width = '';
      } else {
        stateTrack.classList.remove('is-indeterminate');
        stateFill.style.width = progressPercent(percent);
      }
    }
    const noticeFill = document.querySelector<HTMLElement>('[data-notice-load-fill]');
    const noticeBar = noticeFill?.parentElement;
    if (noticeFill && noticeBar) {
      if (percent === null) {
        noticeBar.classList.add('is-indeterminate');
        noticeFill.style.width = '';
      } else {
        noticeBar.classList.remove('is-indeterminate');
        noticeFill.style.width = progressPercent(percent);
      }
    }
  }

  private renderTabs(): void {
    const partsActive = this.inspectorTab === 'parts';
    const partsTab = $id('tab-parts');
    const reviewTab = $id('tab-review');
    partsTab.classList.toggle('is-active', partsActive);
    partsTab.setAttribute('aria-selected', String(partsActive));
    reviewTab.classList.toggle('is-active', !partsActive);
    reviewTab.setAttribute('aria-selected', String(!partsActive));
    $id('panel-parts').hidden = !partsActive;
    $id('panel-review').hidden = partsActive;
  }

  private renderOverlayControls(): void {
    const visible = this.comparison !== null && (this.compareMode ? this.compareTab === 'overlay' : this.referenceOverlay);
    $id('stage').dataset.overlayControls = String(visible);
    $id('overlay-controls').hidden = !visible;
  }

  private syncOverlayOpacityUi(): void {
    const percent = Math.round(clampOpacity(this.overlayOpacity) * 100);
    document.querySelectorAll<HTMLInputElement>('[data-opacity-input]').forEach((input) => {
      input.value = String(percent);
    });
    document.querySelectorAll<HTMLOutputElement>('[data-opacity-output]').forEach((output) => {
      output.textContent = `${percent}%`;
    });
    const overlay = $id<HTMLImageElement>('overlay-image');
    overlay.style.opacity = String(clampOpacity(this.overlayOpacity));
    document.querySelectorAll<HTMLElement>('.image-stack').forEach((stack) => {
      stack.style.setProperty('--overlay-opacity', String(clampOpacity(this.overlayOpacity)));
    });
  }

  private showToast(message: string, icon: IconName = 'check'): void {
    const region = $id('toast-region');
    while (region.children.length >= 3) {
      region.firstElementChild?.remove();
    }
    const toast = document.createElement('div');
    toast.className = 'toast';
    toast.innerHTML = `${iconMarkup(icon)}<span></span>`;
    const text = toast.querySelector('span');
    if (text) {
      text.textContent = message;
    }
    region.append(toast);
    window.setTimeout(() => {
      toast.classList.add('is-leaving');
      window.setTimeout(() => toast.remove(), 220);
    }, 2200);
  }

  getSnapshot(): ViewerSnapshot {
    const info = this.modelInfo;
    const selected = this.selectedPartId ? this.findPart(this.selectedPartId) : undefined;
    const activeStatus = this.getPrimaryStatus();
    return {
      playback: this.view.playback,
      clips: this.view.clips,
      version: this.version,
      manifestUrl: this.manifestUrl,
      connection: this.connection,
      status: activeStatus,
      connectionError: this.pollError?.message ?? null,
      blockingState: this.getBlockingState(),
      scene: this.manifest?.scene ?? null,
      sequence: this.manifest?.sequence ?? null,
      head: this.manifest?.head ?? null,
      displayed: this.manifest?.displayed ?? null,
      glb: this.manifest?.glb ?? null,
      manifestError: this.manifest?.error ?? null,
      comparison: this.comparison ? { ...this.comparison } : null,
      mode: !$id('clip-header').hidden ? 'clips' : this.compareMode ? 'compare' : 'model',
      inspectorTab: this.inspectorTab,
      compareTab: this.compareTab,
      referenceOverlay: this.referenceOverlay && !this.compareMode,
      overlayOpacity: this.overlayOpacity,
      wireframe: this.wireframeEnabled,
      dimensions: this.dimensionsEnabled,
      projection: this.view.getProjection(),
      model: {
        phase: this.modelPhase,
        readyUrl: this.modelReady?.url ?? null,
        readyRevision: this.modelReady?.revision ?? null,
        targetUrl: this.loadTarget?.url ?? null,
        targetRevision: this.loadTarget?.revision ?? null,
        error: activeStatus === 'error' && !$id('clip-header').hidden ? $id('stage-state').textContent : this.loadError?.message ?? null,
        errorUrl: this.loadError?.url ?? null,
        progress: this.loadProgress,
      },
      camera: this.view.getCameraSnapshot(),
      partCount: info?.partCount ?? 0,
      triangleCount: info?.triangleCount ?? 0,
      modelDimensions: info ? { ...info.dimensions } : null,
      parts: info
        ? info.parts.map((part) => ({
            id: part.id,
            name: part.name,
            bkId: part.bkId,
            parentId: part.parentId,
            depth: part.depth,
            dimensions: { ...part.dimensions },
            totalTriangles: part.totalTriangles,
            directTriangles: part.directTriangles,
          }))
        : [],
      expandedIds: [...this.expandedIds],
      selectedPartId: this.selectedPartId,
      selectedPart: selected
        ? {
            id: selected.id,
            name: selected.name,
            bkId: selected.bkId,
            dimensions: { ...selected.dimensions },
            totalTriangles: selected.totalTriangles,
          }
        : null,
      licenseModalOpen: !$id('license-modal').hidden,
    };
  }
}
