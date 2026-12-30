import * as THREE from 'three';
import { OrbitControls } from 'three/examples/jsm/controls/OrbitControls.js';
import { RoomEnvironment } from 'three/examples/jsm/environments/RoomEnvironment.js';
import { formatMeters, type Dimensions } from './format';
import { Timeline } from './timeline';
import {
  buildModelIndex,
  disposeObject3D,
  updatePoseBounds,
  type GltfAssociations,
  type ModelInfo,
  type PartInfo,
} from './model-index';

export type ProjectionMode = 'perspective' | 'orthographic';
export type ViewPreset = 'iso' | 'front' | 'side' | 'top';

export interface PickEvent {
  partId: string | null;
  focus: boolean;
}

export interface SceneViewCallbacks {
  onPick?: (event: PickEvent) => void;
  onPose?: () => void;
}

export interface CameraSnapshot {
  projection: ProjectionMode;
  position: [number, number, number];
  target: [number, number, number];
  zoom: number;
  distance: number;
  fov: number | null;
}

interface DimLabel {
  root: HTMLElement;
  value: HTMLElement;
  anchor: THREE.Vector3;
  valueMeters: number;
}

interface AxisGuide {
  line: THREE.LineSegments;
  color: number;
}

const PERSPECTIVE_FOV = 34;
const ORTHO_HEIGHT = 2;
const ISO_DIRECTION = new THREE.Vector3(1.0, 0.72, 1.24).normalize();
const PRESET_DIRECTIONS: Record<ViewPreset, THREE.Vector3> = {
  iso: ISO_DIRECTION.clone(),
  // glTF is Y-up: Blender front is +Z, right side is +X, top is +Y.
  front: new THREE.Vector3(0, 0, 1),
  side: new THREE.Vector3(1, 0, 0),
  top: new THREE.Vector3(0, 1, 0),
};
const AXIS_COLORS = {
  x: 0xcf4239,
  y: 0x00855d,
  z: 0x2164d9,
} as const;

function niceCeil(value: number): number {
  if (!Number.isFinite(value) || value <= 0) {
    return 1;
  }
  const exponent = Math.floor(Math.log10(value));
  const base = 10 ** exponent;
  const fraction = value / base;
  const nice = fraction <= 1 ? 1 : fraction <= 2 ? 2 : fraction <= 5 ? 5 : 10;
  return nice * base;
}

function setLinePoints(line: THREE.LineSegments, points: THREE.Vector3[]): void {
  line.geometry.setFromPoints(points);
  line.geometry.computeBoundingSphere();
}

export class SceneView {
  private readonly host: HTMLElement;
  private readonly labelsHost: HTMLElement;
  private readonly callbacks: SceneViewCallbacks;
  private readonly renderer: THREE.WebGLRenderer;
  private readonly scene = new THREE.Scene();
  private readonly perspectiveCamera: THREE.PerspectiveCamera;
  private readonly orthographicCamera: THREE.OrthographicCamera;
  private camera: THREE.PerspectiveCamera | THREE.OrthographicCamera;
  private controls: OrbitControls;
  private readonly environmentTexture: THREE.Texture;
  private readonly resizeObserver: ResizeObserver;

  private readonly hemisphereLight: THREE.HemisphereLight;
  private readonly keyLight: THREE.DirectionalLight;
  private readonly fillLight: THREE.DirectionalLight;
  private readonly rimLight: THREE.DirectionalLight;
  private readonly lightTarget = new THREE.Object3D();

  private grid: THREE.GridHelper;
  private floor: THREE.Mesh<THREE.PlaneGeometry, THREE.ShadowMaterial>;
  private selectionHelper: THREE.Box3Helper;
  private readonly dimGroup = new THREE.Group();
  private readonly axisGuides: Record<'x' | 'y' | 'z', AxisGuide>;
  private readonly dimLabels: Record<'x' | 'y' | 'z', DimLabel>;

  private modelRoot: THREE.Object3D | null = null;
  private timeline: Timeline | null = null;
  private modelInfo: ModelInfo | null = null;
  private partByObject = new Map<THREE.Object3D, PartInfo>();
  private selectedPartId: string | null = null;
  private hasFramedModel = false;

  private projection: ProjectionMode = 'perspective';
  private dimensionsEnabled = true;
  private wireframeEnabled = false;

  private needsRender = true;
  private animationFrame: number | null = null;
  private disposed = false;

  private pointerDown: { x: number; y: number; at: number; id: number } | null = null;
  private readonly raycaster = new THREE.Raycaster();
  private readonly pointerNdc = new THREE.Vector2();

  constructor(host: HTMLElement, labelsHost: HTMLElement, callbacks: SceneViewCallbacks = {}) {
    this.host = host;
    this.labelsHost = labelsHost;
    this.callbacks = callbacks;

    this.renderer = new THREE.WebGLRenderer({
      antialias: true,
      alpha: true,
      powerPreference: 'high-performance',
    });
    this.renderer.setClearColor(0x000000, 0);
    this.renderer.outputColorSpace = THREE.SRGBColorSpace;
    this.renderer.toneMapping = THREE.ACESFilmicToneMapping;
    this.renderer.toneMappingExposure = 0.97;
    this.renderer.shadowMap.enabled = true;
    this.renderer.shadowMap.type = THREE.PCFShadowMap;
    const canvas = this.renderer.domElement;
    canvas.className = 'viewport-canvas';
    canvas.setAttribute('aria-hidden', 'true');
    this.host.appendChild(canvas);

    this.perspectiveCamera = new THREE.PerspectiveCamera(PERSPECTIVE_FOV, 1, 0.01, 100);
    this.perspectiveCamera.position
      .copy(ISO_DIRECTION)
      .multiplyScalar(3.2)
      .add(new THREE.Vector3(0, 0.45, 0));
    this.perspectiveCamera.lookAt(0, 0.45, 0);

    this.orthographicCamera = new THREE.OrthographicCamera(-1, 1, 1, -1, 0.01, 1000);
    this.orthographicCamera.position.copy(this.perspectiveCamera.position);
    this.orthographicCamera.zoom = 1;
    this.orthographicCamera.updateProjectionMatrix();
    this.camera = this.perspectiveCamera;

    const pmrem = new THREE.PMREMGenerator(this.renderer);
    const room = new RoomEnvironment();
    this.environmentTexture = pmrem.fromScene(room, 0.04).texture;
    room.dispose();
    pmrem.dispose();
    this.scene.environment = this.environmentTexture;
    this.scene.environmentIntensity = 0.3;

    this.hemisphereLight = new THREE.HemisphereLight(0xfff4e5, 0x13201c, 0.27);
    this.scene.add(this.hemisphereLight);

    this.keyLight = new THREE.DirectionalLight(0xfff1dc, 1.46);
    this.keyLight.castShadow = true;
    this.keyLight.shadow.mapSize.set(2048, 2048);
    this.keyLight.shadow.bias = -0.0004;
    this.keyLight.shadow.normalBias = 0.018;
    this.keyLight.shadow.radius = 4;
    this.keyLight.target = this.lightTarget;
    this.scene.add(this.keyLight);

    this.fillLight = new THREE.DirectionalLight(0xb7d0ff, 0.28);
    this.fillLight.target = this.lightTarget;
    this.scene.add(this.fillLight);

    this.rimLight = new THREE.DirectionalLight(0xffb58b, 0.58);
    this.rimLight.target = this.lightTarget;
    this.scene.add(this.rimLight);
    this.scene.add(this.lightTarget);

    this.floor = new THREE.Mesh(
      new THREE.PlaneGeometry(1, 1),
      new THREE.ShadowMaterial({ color: 0x000000, opacity: 0.38, transparent: true, depthWrite: false }),
    );
    this.floor.rotation.x = -Math.PI / 2;
    this.floor.receiveShadow = true;
    this.floor.renderOrder = 1;
    this.scene.add(this.floor);

    this.grid = this.createGrid(10);
    this.scene.add(this.grid);

    this.selectionHelper = new THREE.Box3Helper(new THREE.Box3(), 0x1665ed);
    const selectionMaterial = this.selectionHelper.material as THREE.LineBasicMaterial;
    selectionMaterial.depthTest = false;
    selectionMaterial.transparent = true;
    selectionMaterial.opacity = 0.95;
    selectionMaterial.toneMapped = false;
    this.selectionHelper.renderOrder = 12;
    this.selectionHelper.visible = false;
    this.scene.add(this.selectionHelper);

    const guideMaterial = (color: number): THREE.LineBasicMaterial =>
      new THREE.LineBasicMaterial({ color, depthTest: false, transparent: true, opacity: 0.92, toneMapped: false });
    this.axisGuides = {
      x: { line: new THREE.LineSegments(new THREE.BufferGeometry(), guideMaterial(AXIS_COLORS.x)), color: AXIS_COLORS.x },
      y: { line: new THREE.LineSegments(new THREE.BufferGeometry(), guideMaterial(AXIS_COLORS.y)), color: AXIS_COLORS.y },
      z: { line: new THREE.LineSegments(new THREE.BufferGeometry(), guideMaterial(AXIS_COLORS.z)), color: AXIS_COLORS.z },
    };
    for (const axis of ['x', 'y', 'z'] as const) {
      this.axisGuides[axis].line.renderOrder = 11;
      this.axisGuides[axis].line.visible = false;
      this.dimGroup.add(this.axisGuides[axis].line);
    }
    this.scene.add(this.dimGroup);

    this.dimLabels = {
      x: this.createDimLabel('x'),
      y: this.createDimLabel('y'),
      z: this.createDimLabel('z'),
    };

    this.controls = this.createControls(this.camera, new THREE.Vector3(0, 0.45, 0));
    this.updateLightRig(new THREE.Box3(new THREE.Vector3(-1, 0, -1), new THREE.Vector3(1, 1, 1)));
    this.resize();

    this.resizeObserver = new ResizeObserver(() => this.resize());
    this.resizeObserver.observe(this.host);
    this.attachPointerPicking(canvas);

    this.animationFrame = requestAnimationFrame(this.frame);
  }

  private createGrid(size: number): THREE.GridHelper {
    const divisions = 20;
    const grid = new THREE.GridHelper(size, divisions, 0x8794a8, 0xc3cad4);
    const materials = Array.isArray(grid.material) ? grid.material : [grid.material];
    for (const material of materials) {
      material.transparent = true;
      material.opacity = 0.34;
      material.depthWrite = false;
      material.toneMapped = false;
    }
    grid.renderOrder = 0;
    return grid;
  }

  private createDimLabel(axis: 'x' | 'y' | 'z'): DimLabel {
    const root = document.createElement('div');
    root.className = `dim-label dim-label--${axis}`;
    root.dataset.axis = axis;
    root.hidden = true;
    const axisElement = document.createElement('span');
    axisElement.className = 'dim-label__axis';
    axisElement.textContent = axis.toUpperCase();
    const valueElement = document.createElement('span');
    valueElement.className = 'dim-label__value';
    valueElement.textContent = '—';
    root.append(axisElement, valueElement);
    this.labelsHost.appendChild(root);
    return { root, value: valueElement, anchor: new THREE.Vector3(), valueMeters: 0 };
  }

  private createControls(
    camera: THREE.PerspectiveCamera | THREE.OrthographicCamera,
    target: THREE.Vector3,
    limits: { minDistance: number; maxDistance: number; minZoom: number; maxZoom: number } = {
      minDistance: 0.05,
      maxDistance: 40,
      minZoom: 0.02,
      maxZoom: 120,
    },
  ): OrbitControls {
    const controls = new OrbitControls(camera, this.renderer.domElement);
    controls.enableDamping = true;
    controls.dampingFactor = 0.085;
    controls.rotateSpeed = 0.72;
    controls.panSpeed = 0.82;
    controls.zoomSpeed = 0.9;
    controls.screenSpacePanning = true;
    controls.minPolarAngle = 0;
    controls.maxPolarAngle = Math.PI / 2;
    controls.minDistance = limits.minDistance;
    controls.maxDistance = limits.maxDistance;
    controls.minZoom = limits.minZoom;
    controls.maxZoom = limits.maxZoom;
    controls.target.copy(target);
    controls.addEventListener('change', this.invalidate);
    controls.update();
    return controls;
  }

  private attachPointerPicking(canvas: HTMLCanvasElement): void {
    canvas.addEventListener('pointerdown', this.onPointerDown);
    canvas.addEventListener('pointerup', this.onPointerUp);
    canvas.addEventListener('dblclick', this.onDoubleClick);
  }

  private readonly invalidate = (): void => {
    this.needsRender = true;
  };

  private readonly onPointerDown = (event: PointerEvent): void => {
    if (event.button !== 0 || !event.isPrimary) {
      this.pointerDown = null;
      return;
    }
    this.pointerDown = { x: event.clientX, y: event.clientY, at: performance.now(), id: event.pointerId };
  };

  private readonly onPointerUp = (event: PointerEvent): void => {
    const down = this.pointerDown;
    this.pointerDown = null;
    if (!down || down.id !== event.pointerId || !this.modelRoot) {
      return;
    }
    const moved = Math.hypot(event.clientX - down.x, event.clientY - down.y);
    if (moved > 5 || performance.now() - down.at > 500) {
      return;
    }
    const partId = this.pickPart(event.clientX, event.clientY);
    this.callbacks.onPick?.({ partId, focus: false });
  };

  private readonly onDoubleClick = (event: MouseEvent): void => {
    if (!this.modelRoot) {
      return;
    }
    const partId = this.pickPart(event.clientX, event.clientY);
    if (partId) {
      this.callbacks.onPick?.({ partId, focus: true });
    }
  };

  private pickPart(clientX: number, clientY: number): string | null {
    if (!this.modelRoot || this.clips) {
      return null;
    }
    const rect = this.renderer.domElement.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) {
      return null;
    }
    this.pointerNdc.set(
      ((clientX - rect.left) / rect.width) * 2 - 1,
      -((clientY - rect.top) / rect.height) * 2 + 1,
    );
    this.raycaster.setFromCamera(this.pointerNdc, this.camera);
    const hits = this.raycaster.intersectObject(this.modelRoot, true);
    for (const hit of hits) {
      let current: THREE.Object3D | null = hit.object;
      while (current && current !== this.modelRoot.parent) {
        const part = this.partByObject.get(current);
        if (part) {
          return part.id;
        }
        current = current.parent;
      }
    }
    return null;
  }

  get playback() {
    return this.timeline?.state ?? null;
  }

  get clips() {
    return this.timeline?.comparison ?? null;
  }

  setNormalized(normalized: boolean): void {
    this.timeline?.setNormalized(normalized);
    this.refreshPose();
  }

  togglePlayback(): void {
    if (!this.timeline) return;
    this.timeline.toggle(performance.now());
    this.refreshPose();
  }

  seek(frame: number): void {
    if (!this.timeline) return;
    this.timeline.seek(frame);
    this.refreshPose();
  }

  private refreshPose(): void {
    if (!this.modelRoot || !this.modelInfo) return;
    if (this.clips) {
      this.invalidate();
    } else {
      updatePoseBounds(this.modelRoot, this.modelInfo, this.partByObject);
      this.refreshHelpers();
    }
    this.callbacks.onPose?.();
  }

  private readonly frame = (now: number): void => {
    if (this.disposed) {
      return;
    }
    this.animationFrame = requestAnimationFrame(this.frame);
    if (this.timeline?.tick(now)) this.refreshPose();
    const controlsMoved = this.controls.update();
    if (this.needsRender || controlsMoved) {
      this.needsRender = false;
      if (this.clips && this.modelRoot) {
        const [left, right] = this.modelRoot.children;
        const width = this.host.clientWidth / 2;
        const height = this.host.clientHeight;
        this.renderer.setScissorTest(true);
        for (const x of [0, width]) {
          left!.visible = x === 0;
          right!.visible = x !== 0;
          this.renderer.setViewport(x, 0, width, height);
          this.renderer.setScissor(x, 0, width, height);
          this.renderer.render(this.scene, this.camera);
        }
        left!.visible = true;
        this.renderer.setScissorTest(false);
        this.renderer.setViewport(0, 0, width * 2, height);
        return;
      }
      this.updateDimensionLabels();
      this.renderer.render(this.scene, this.camera);
    }
  };

  private resize(): void {
    const width = this.host.clientWidth;
    const height = this.host.clientHeight;
    if (width < 2 || height < 2) {
      return;
    }
    const pixelRatio = Math.min(window.devicePixelRatio || 1, 2);
    this.renderer.setPixelRatio(pixelRatio);
    this.renderer.setSize(width, height, false);
    const aspect = width / height / (this.clips ? 2 : 1);

    this.perspectiveCamera.aspect = aspect;
    this.perspectiveCamera.updateProjectionMatrix();

    const halfHeight = ORTHO_HEIGHT / 2;
    this.orthographicCamera.left = -halfHeight * aspect;
    this.orthographicCamera.right = halfHeight * aspect;
    this.orthographicCamera.top = halfHeight;
    this.orthographicCamera.bottom = -halfHeight;
    this.orthographicCamera.updateProjectionMatrix();
    this.invalidate();
  }

  private updateEnvironment(box: THREE.Box3): void {
    const size = box.getSize(new THREE.Vector3());
    const center = box.getCenter(new THREE.Vector3());
    const maxDimension = Math.max(size.x, size.y, size.z, 0.05);
    const cell = niceCeil(maxDimension / 5);
    const gridSize = cell * 20;
    const floorY = box.min.y;

    this.scene.remove(this.grid);
    this.grid.geometry.dispose();
    const gridMaterials = Array.isArray(this.grid.material) ? this.grid.material : [this.grid.material];
    for (const material of gridMaterials) {
      material.dispose();
    }
    this.grid = this.createGrid(gridSize);
    this.grid.position.set(center.x, floorY, center.z);
    this.scene.add(this.grid);

    this.floor.scale.set(gridSize * 2.4, gridSize * 2.4, 1);
    this.floor.position.set(center.x, floorY + 0.0004, center.z);

    this.updateLightRig(box);
  }

  private updateLightRig(box: THREE.Box3): void {
    const center = box.getCenter(new THREE.Vector3());
    const sphere = box.getBoundingSphere(new THREE.Sphere());
    const radius = Math.max(sphere.radius, 0.25);
    const shadowSize = Math.max(radius * 1.9, 0.8);

    this.lightTarget.position.copy(center);
    this.lightTarget.updateMatrixWorld();

    this.keyLight.position.copy(center).addScaledVector(new THREE.Vector3(0.72, 1.25, 0.92).normalize(), radius * 5.2);
    this.fillLight.position.copy(center).addScaledVector(new THREE.Vector3(-1.0, 0.55, 0.35).normalize(), radius * 4.5);
    this.rimLight.position.copy(center).addScaledVector(new THREE.Vector3(-0.55, 0.7, -1.0).normalize(), radius * 4.8);

    const shadowCamera = this.keyLight.shadow.camera;
    shadowCamera.left = -shadowSize;
    shadowCamera.right = shadowSize;
    shadowCamera.top = shadowSize;
    shadowCamera.bottom = -shadowSize;
    shadowCamera.near = Math.max(radius * 0.2, 0.05);
    shadowCamera.far = radius * 12;
    shadowCamera.updateProjectionMatrix();
    this.keyLight.shadow.normalBias = Math.max(radius * 0.022, 0.004);
  }

  private releaseModel(): void {
    this.timeline?.dispose();
    this.timeline = null;
    if (this.modelRoot) {
      this.scene.remove(this.modelRoot);
      disposeObject3D(this.modelRoot);
    }
    this.modelRoot = null;
    this.modelInfo = null;
    this.partByObject.clear();
    this.selectedPartId = null;
  }

  setModel(root: THREE.Object3D, revision: string | null, associations: GltfAssociations | null, clip?: THREE.AnimationClip): ModelInfo {
    const timeline = Timeline.create(root, clip);
    const info = buildModelIndex(root, revision, associations);
    this.releaseModel();
    this.timeline = timeline;
    this.modelRoot = root;
    this.scene.add(root);
    this.modelInfo = info;
    this.partByObject = new Map(this.modelInfo.parts.map((part) => [part.object, part]));
    this.applyWireframeToModel();

    if (!this.modelInfo.box.isEmpty()) {
      this.updateEnvironment(this.modelInfo.box);
      const isFirstFrame = !this.hasFramedModel;
      this.ensureCameraCovers(this.modelInfo.box);
      if (isFirstFrame) {
        this.hasFramedModel = true;
        this.fitAll('iso');
      }
    }
    this.refreshHelpers();
    this.invalidate();
    return this.modelInfo;
  }

  setClips(left: { root: THREE.Object3D; timeline: Timeline }, right: { root: THREE.Object3D; timeline: Timeline }): void {
    this.setDimensionsEnabled(false);
    const pair = new THREE.Group().add(left.root, right.root);
    const info = this.setModel(pair, null, null);
    this.timeline = Timeline.pair(left.timeline, right.timeline);
    this.timeline.seek(this.timeline.frames);
    info.box.expandByObject(pair, true);
    this.timeline.seek(1);
    this.callbacks.onPose?.();
    this.resize();
    this.fitAll('iso');
  }

  clearModel(): void {
    this.releaseModel();
    this.selectionHelper.visible = false;
    this.dimGroup.visible = false;
    for (const axis of ['x', 'y', 'z'] as const) {
      this.axisGuides[axis].line.visible = false;
      this.dimLabels[axis].root.hidden = true;
    }
    this.resetEnvironment();
    this.invalidate();
  }

  private resetEnvironment(): void {
    const gridSize = 10;
    this.scene.remove(this.grid);
    this.grid.geometry.dispose();
    const materials = Array.isArray(this.grid.material) ? this.grid.material : [this.grid.material];
    for (const material of materials) {
      material.dispose();
    }
    this.grid = this.createGrid(gridSize);
    this.scene.add(this.grid);
    this.floor.scale.set(gridSize * 2.4, gridSize * 2.4, 1);
    this.floor.position.set(0, 0.0004, 0);
    this.updateLightRig(new THREE.Box3(new THREE.Vector3(-1, 0, -1), new THREE.Vector3(1, 1, 1)));
  }

  private applyWireframeToModel(): void {
    if (!this.modelRoot) {
      return;
    }
    this.modelRoot.traverse((object) => {
      const mesh = object as THREE.Mesh;
      if (!mesh.isMesh) {
        return;
      }
      const materials = Array.isArray(mesh.material) ? mesh.material : [mesh.material];
      for (const material of materials) {
        if (material && 'wireframe' in material) {
          (material as THREE.MeshStandardMaterial).wireframe = this.wireframeEnabled;
          material.needsUpdate = true;
        }
      }
    });
  }

  setWireframe(enabled: boolean): void {
    if (this.wireframeEnabled === enabled) {
      return;
    }
    this.wireframeEnabled = enabled;
    this.applyWireframeToModel();
    this.invalidate();
  }

  setDimensionsEnabled(enabled: boolean): void {
    if (this.dimensionsEnabled === enabled) {
      return;
    }
    this.dimensionsEnabled = enabled;
    this.refreshHelpers();
  }

  selectPart(partId: string | null): PartInfo | null {
    const nextId = partId && this.partForId(partId) ? partId : null;
    this.selectedPartId = nextId;
    this.refreshHelpers();
    return this.getSelectedPart();
  }

  private partForId(partId: string): PartInfo | undefined {
    return this.modelInfo?.parts.find((part) => part.id === partId);
  }

  getSelectedPart(): PartInfo | null {
    if (!this.selectedPartId || !this.modelInfo) {
      return null;
    }
    return this.modelInfo.parts.find((part) => part.id === this.selectedPartId) ?? null;
  }

  getSelectedPartId(): string | null {
    return this.selectedPartId;
  }

  getModelInfo(): ModelInfo | null {
    return this.modelInfo;
  }

  private refreshHelpers(): void {
    const selected = this.getSelectedPart();
    if (selected && !selected.empty) {
      this.selectionHelper.box.copy(selected.box);
      this.selectionHelper.visible = true;
      this.selectionHelper.updateMatrixWorld(true);
    } else {
      this.selectionHelper.visible = false;
    }

    const targetBox = selected && !selected.empty ? selected.box : this.modelInfo?.box ?? null;
    if (!targetBox || targetBox.isEmpty() || !this.dimensionsEnabled) {
      this.dimGroup.visible = false;
      for (const axis of ['x', 'y', 'z'] as const) {
        this.axisGuides[axis].line.visible = false;
        this.dimLabels[axis].root.hidden = true;
      }
      this.invalidate();
      return;
    }

    this.dimGroup.visible = true;
    this.rebuildDimensionGuides(targetBox);
    this.invalidate();
  }

  private rebuildDimensionGuides(box: THREE.Box3): void {
    const min = box.min;
    const max = box.max;
    const center = box.getCenter(new THREE.Vector3());
    const size = box.getSize(new THREE.Vector3());
    const maxSize = Math.max(size.x, size.y, size.z, 0.01);
    const gap = maxSize * 0.045;
    const tick = maxSize * 0.024;
    const v = (x: number, y: number, z: number): THREE.Vector3 => new THREE.Vector3(x, y, z);

    const xY = min.y - gap;
    const xZ = max.z + gap;
    setLinePoints(this.axisGuides.x.line, [
      v(min.x, xY, xZ),
      v(max.x, xY, xZ),
      v(min.x, xY - tick, xZ),
      v(min.x, xY + tick, xZ),
      v(max.x, xY - tick, xZ),
      v(max.x, xY + tick, xZ),
    ]);

    const yX = max.x + gap;
    const yY = min.y - gap;
    setLinePoints(this.axisGuides.y.line, [
      v(yX, yY, min.z),
      v(yX, yY, max.z),
      v(yX - tick, yY, min.z),
      v(yX + tick, yY, min.z),
      v(yX - tick, yY, max.z),
      v(yX + tick, yY, max.z),
    ]);

    const zX = min.x - gap;
    const zZ = max.z + gap;
    setLinePoints(this.axisGuides.z.line, [
      v(zX, min.y, zZ),
      v(zX, max.y, zZ),
      v(zX - tick, min.y, zZ),
      v(zX + tick, min.y, zZ),
      v(zX - tick, max.y, zZ),
      v(zX + tick, max.y, zZ),
    ]);

    for (const axis of ['x', 'y', 'z'] as const) {
      this.axisGuides[axis].line.visible = true;
    }

    this.dimLabels.x.anchor.set(center.x, xY, xZ);
    this.dimLabels.x.valueMeters = size.x;
    this.dimLabels.y.anchor.set(yX, yY, center.z);
    this.dimLabels.y.valueMeters = size.z;
    this.dimLabels.z.anchor.set(zX, center.y, zZ);
    this.dimLabels.z.valueMeters = size.y;

    for (const axis of ['x', 'y', 'z'] as const) {
      this.dimLabels[axis].value.textContent = formatMeters(this.dimLabels[axis].valueMeters);
    }
  }

  private updateDimensionLabels(): void {
    const show = this.dimensionsEnabled && this.dimGroup.visible && !(this.modelInfo?.box.isEmpty() ?? true);
    if (!show) {
      for (const axis of ['x', 'y', 'z'] as const) {
        if (!this.dimLabels[axis].root.hidden) {
          this.dimLabels[axis].root.hidden = true;
        }
      }
      return;
    }
    const width = this.host.clientWidth;
    const height = this.host.clientHeight;
    if (width < 2 || height < 2) {
      return;
    }
    const projected = new THREE.Vector3();
    const placed: { x: number; y: number; width: number }[] = [];
    for (const axis of ['x', 'y', 'z'] as const) {
      const label = this.dimLabels[axis];
      projected.copy(label.anchor).project(this.camera);
      const visible = projected.z > -1 && projected.z < 1 && Math.abs(projected.x) < 1.15 && Math.abs(projected.y) < 1.15;
      if (!visible) {
        label.root.hidden = true;
        continue;
      }
      let x = (projected.x * 0.5 + 0.5) * width;
      let y = (-projected.y * 0.5 + 0.5) * height;
      label.root.hidden = false;
      if (this.timeline) {
        const labelWidth = label.root.offsetWidth;
        const spacing = label.root.offsetHeight + 4;
        const margin = labelWidth / 2 + 4;
        x = THREE.MathUtils.clamp(x, margin, width - margin);
        y = THREE.MathUtils.clamp(y, spacing / 2, height - spacing / 2);
        const direction = y > height / 2 ? -1 : 1;
        while (placed.some(other => Math.abs(other.x - x) < (labelWidth + other.width) / 2 + 4 && Math.abs(other.y - y) < spacing)) {
          y += direction * spacing;
        }
        placed.push({ x, y, width: labelWidth });
      }
      label.root.style.transform = `translate3d(${x.toFixed(1)}px, ${y.toFixed(1)}px, 0) translate(-50%, -50%)`;
    }
  }

  private getCurrentDirection(): THREE.Vector3 {
    const target = this.controls ? this.controls.target : new THREE.Vector3(0, 0.45, 0);
    const direction = this.camera.position.clone().sub(target);
    if (direction.lengthSq() < 1e-8) {
      return ISO_DIRECTION.clone();
    }
    return direction.normalize();
  }

  private ensureCameraCovers(box: THREE.Box3): void {
    const sphere = box.getBoundingSphere(new THREE.Sphere());
    const radius = Math.max(sphere.radius, 0.01);
    if (this.camera instanceof THREE.PerspectiveCamera) {
      const distance = this.camera.position.distanceTo(sphere.center);
      this.camera.far = Math.max(this.camera.far, distance + radius * 6);
      this.camera.near = Math.min(this.camera.near, Math.max(radius / 500, 0.001));
      this.camera.updateProjectionMatrix();
      this.controls.maxDistance = Math.max(this.controls.maxDistance, radius * 40, 10);
      this.controls.minDistance = Math.min(this.controls.minDistance, Math.max(radius * 0.015, 0.002));
    } else {
      this.orthographicCamera.far = Math.max(this.orthographicCamera.far, radius * 200, 100);
      this.orthographicCamera.updateProjectionMatrix();
    }
  }

  private applyBoxFit(box: THREE.Box3, direction: THREE.Vector3, margin: number): void {
    const sphere = box.getBoundingSphere(new THREE.Sphere());
    const radius = Math.max(sphere.radius, 0.01);
    const center = sphere.center.clone();
    const dir = direction.clone().normalize();

    if (this.camera instanceof THREE.PerspectiveCamera) {
      const vFov = THREE.MathUtils.degToRad(this.camera.fov);
      const hFov = 2 * Math.atan(Math.tan(vFov / 2) * Math.max(this.camera.aspect, 0.01));
      const limitingFov = Math.min(vFov, hFov);
      const distance = (radius / Math.sin(limitingFov / 2)) * margin;
      this.camera.position.copy(center).addScaledVector(dir, distance);
      this.camera.near = Math.max(distance / 2000, 0.001);
      this.camera.far = Math.max(distance + radius * 40, 50);
      this.camera.updateProjectionMatrix();
      this.controls.target.copy(center);
      this.controls.minDistance = Math.max(radius * 0.02, 0.005);
      this.controls.maxDistance = Math.max(radius * 35, 20);
      this.controls.update();
    } else {
      const aspect = Math.max(this.orthographicCamera.right - this.orthographicCamera.left, 0.01) /
        Math.max(this.orthographicCamera.top - this.orthographicCamera.bottom, 0.01);
      const heightLimit = aspect < 1 ? 1 / aspect : 1;
      const visibleHeight = 2 * radius * margin * heightLimit;
      this.orthographicCamera.zoom = ORTHO_HEIGHT / visibleHeight;
      this.orthographicCamera.position.copy(center).addScaledVector(dir, Math.max(radius * 6, 3));
      this.orthographicCamera.near = 0.01;
      this.orthographicCamera.far = Math.max(radius * 200, 100);
      this.orthographicCamera.updateProjectionMatrix();
      this.controls.target.copy(center);
      this.controls.minZoom = Math.max(this.orthographicCamera.zoom / 80, 1e-5);
      this.controls.maxZoom = this.orthographicCamera.zoom * 60;
      this.controls.update();
    }
    this.invalidate();
  }

  fitAll(preset?: ViewPreset): void {
    if (this.clips && this.modelRoot && this.modelInfo) {
      this.modelInfo.box.expandByObject(this.modelRoot, true);
    }
    if (!this.modelInfo || this.modelInfo.box.isEmpty()) {
      return;
    }
    const direction = preset ? PRESET_DIRECTIONS[preset] : this.getCurrentDirection();
    this.applyBoxFit(this.modelInfo.box, direction, 1.16);
  }

  focusPart(partId: string): void {
    const part = this.partForId(partId);
    if (!part || part.empty) {
      return;
    }
    this.applyBoxFit(part.box, this.getCurrentDirection(), 1.3);
  }

  setViewPreset(preset: ViewPreset): void {
    const dir = PRESET_DIRECTIONS[preset];
    const target = this.controls.target.clone();
    const currentDistance = Math.max(this.camera.position.distanceTo(target), 0.05);
    if (this.camera instanceof THREE.PerspectiveCamera) {
      this.camera.position.copy(target).addScaledVector(dir, currentDistance);
    } else {
      this.orthographicCamera.position.copy(target).addScaledVector(dir, Math.max(currentDistance, 1));
    }
    this.controls.update();
    this.invalidate();
  }

  setProjection(next: ProjectionMode): void {
    if (this.projection === next) {
      return;
    }
    const target = this.controls.target.clone();
    const direction = this.getCurrentDirection();
    const distance = Math.max(this.camera.position.distanceTo(target), 0.05);

    if (next === 'orthographic') {
      const visibleHeight = 2 * distance * Math.tan(THREE.MathUtils.degToRad(this.perspectiveCamera.fov) / 2);
      const zoom = ORTHO_HEIGHT / Math.max(visibleHeight, 1e-6);
      this.orthographicCamera.position.copy(target).addScaledVector(direction, Math.max(distance, 1));
      this.orthographicCamera.quaternion.copy(this.perspectiveCamera.quaternion);
      this.orthographicCamera.zoom = zoom;
      this.orthographicCamera.near = 0.01;
      const modelRadius = this.modelInfo && !this.modelInfo.box.isEmpty()
        ? Math.max(this.modelInfo.box.getBoundingSphere(new THREE.Sphere()).radius, 0.01)
        : 1;
      this.orthographicCamera.far = Math.max(modelRadius * 200, 100, distance * 4);
      this.orthographicCamera.updateProjectionMatrix();
      this.camera = this.orthographicCamera;
      this.projection = 'orthographic';
    } else {
      const visibleHeight = ORTHO_HEIGHT / Math.max(this.orthographicCamera.zoom, 1e-6);
      const distanceAtFov = visibleHeight / (2 * Math.tan(THREE.MathUtils.degToRad(this.perspectiveCamera.fov) / 2));
      this.perspectiveCamera.position.copy(target).addScaledVector(direction, Math.max(distanceAtFov, 0.05));
      this.perspectiveCamera.quaternion.copy(this.orthographicCamera.quaternion);
      this.perspectiveCamera.near = Math.max(distanceAtFov / 1000, 0.001);
      this.perspectiveCamera.far = Math.max(distanceAtFov * 10, 100);
      this.perspectiveCamera.updateProjectionMatrix();
      this.camera = this.perspectiveCamera;
      this.projection = 'perspective';
    }

    this.replaceControls();
    this.invalidate();
  }

  private replaceControls(): void {
    const previous = this.controls;
    const target = previous.target.clone();
    const minDistance = previous.minDistance;
    const maxDistance = previous.maxDistance;
    const minZoom = previous.minZoom;
    const maxZoom = previous.maxZoom;
    previous.removeEventListener('change', this.invalidate);
    previous.dispose();

    const controls = this.createControls(this.camera, target, {
      minDistance,
      maxDistance,
      minZoom,
      maxZoom,
    });
    this.controls = controls;
  }

  getProjection(): ProjectionMode {
    return this.projection;
  }

  getCameraSnapshot(): CameraSnapshot {
    const position = this.camera.position;
    const target = this.controls.target;
    return {
      projection: this.projection,
      position: [position.x, position.y, position.z],
      target: [target.x, target.y, target.z],
      zoom: this.camera.zoom,
      distance: position.distanceTo(target),
      fov: this.camera instanceof THREE.PerspectiveCamera ? this.camera.fov : null,
    };
  }

  getDimensionsForDisplay(): Dimensions | null {
    const selected = this.getSelectedPart();
    if (selected && !selected.empty) {
      return selected.dimensions;
    }
    return this.modelInfo ? this.modelInfo.dimensions : null;
  }

  dispose(): void {
    this.disposed = true;
    if (this.animationFrame !== null) {
      cancelAnimationFrame(this.animationFrame);
    }
    this.resizeObserver.disconnect();
    const canvas = this.renderer.domElement;
    canvas.removeEventListener('pointerdown', this.onPointerDown);
    canvas.removeEventListener('pointerup', this.onPointerUp);
    canvas.removeEventListener('dblclick', this.onDoubleClick);
    this.controls.removeEventListener('change', this.invalidate);
    this.controls.dispose();
    this.releaseModel();
    this.environmentTexture.dispose();
    this.grid.geometry.dispose();
    this.renderer.dispose();
    canvas.remove();
    this.labelsHost.replaceChildren();
  }
}
