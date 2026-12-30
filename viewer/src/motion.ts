import { LoadingManager, Object3D, PropertyBinding } from 'three';
import { GLTFLoader, type GLTF } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { disposeObject3D } from './model-index';
import { Timeline } from './timeline';

export function clipNames(params: URLSearchParams): [string, string] {
  function name(side: string) {
    const values = params.getAll(side);
    const value = values[0];
    if (values.length !== 1 || !value || !/^[a-z0-9_-][a-z0-9_.-]*\.glb$/i.test(value)) {
      throw new Error(`Expected one ${side} GLB filename in this directory.`);
    }
    return value;
  }
  return [name('left'), name('right')];
}

function motionTimeline({ scene, animations, parser }: GLTF): Timeline {
  const { bk_fps: fps, bk_frames: frames } = scene.userData;
  if (!Number.isSafeInteger(fps) || fps <= 0 || !Number.isSafeInteger(frames) || frames < 2) {
    throw new Error('Missing or invalid scene clock (bk_fps, bk_frames).');
  }
  const clip = animations[0];
  const channels = parser.json.animations?.[0]?.channels;
  if (animations.length !== 1 || clip?.name !== 'Motion' || !clip.tracks.length || clip.tracks.length !== channels?.length) {
    throw new Error('Expected one Motion animation with all channels intact.');
  }
  const duration = (frames - 1) / fps;
  const controllers = new Map<number, string>();
  for (const root of scene.children) {
    const index = parser.associations.get(root)?.nodes;
    if (index === undefined) continue;
    const node = parser.json.nodes[index];
    const id = node.extras?.bk_id;
    if (node.mesh === undefined && node.children?.length && typeof id === 'string' && id.startsWith('baku-kit/motion/v1/')) {
      controllers.set(index, node.name ?? id);
    }
  }
  for (const [i, track] of clip.tracks.entries()) {
    const { times, values, name } = track;
    const { node, path } = channels[i].target;
    const target = PropertyBinding.findNode(scene, PropertyBinding.parseTrackName(name).nodeName);
    const width = path === 'rotation' ? 4 : path === 'translation' ? 3 : 0;
    if (!(target instanceof Object3D) || parser.associations.get(target)?.nodes !== node || !controllers.delete(node) ||
        !width || values.length !== width * times.length || !values.every(Number.isFinite)) {
      throw new Error(`Invalid or unbound Motion track: ${name}`);
    }
    if (times.length < 2 || times[0] !== 0 || Math.abs(times[times.length - 1]! - duration) > duration * 1e-6 ||
        !times.every((t, j) => Number.isFinite(t) && (!j || t > times[j - 1]!))) {
      throw new Error(`Motion track ${name} must match the scene clock: 0 to ${duration.toFixed(3)} seconds.`);
    }
  }
  if (controllers.size) throw new Error(`Missing Motion track: ${[...controllers.values()].join(', ')}`);
  return Timeline.create(scene, clip)!;
}

export async function loadMotion(source: string | File, signal: AbortSignal) {
  const buffer = await readBuffer(source, signal);
  const { gltf } = await parseGlb(buffer);
  try {
    return { root: gltf.scene, timeline: motionTimeline(gltf), parser: gltf.parser };
  } catch (error) {
    disposeObject3D(gltf.scene);
    throw error;
  }
}

async function readBuffer(source: string | File, signal: AbortSignal): Promise<ArrayBuffer> {
  if (typeof source === 'string') {
    const response = await fetch(source, { signal, redirect: 'error', mode: 'same-origin' });
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    return response.arrayBuffer();
  }
  return source.arrayBuffer();
}

function glbJson(buffer: ArrayBuffer): Record<string, any> {
  if (buffer.byteLength < 20 || new DataView(buffer).getUint32(0) !== 0x676c5446) throw new Error('Expected a binary GLB.');
  const view = new DataView(buffer);
  const jsonLen = view.getUint32(12, true);
  if (view.getUint32(16, true) !== 0x4e4f534a || 20 + jsonLen > buffer.byteLength) throw new Error('Invalid GLB JSON chunk.');
  return JSON.parse(new TextDecoder().decode(new Uint8Array(buffer, 20, jsonLen)));
}

async function parseGlb(buffer: ArrayBuffer): Promise<{ gltf: GLTF; json: Record<string, any> }> {
  const json = glbJson(buffer);
  if (buffer.byteLength < 20 || new DataView(buffer).getUint32(0) !== 0x676c5446) throw new Error('Expected a binary GLB.');
  const manager = new LoadingManager().setURLModifier(url => {
    if (/^(blob|data):/.test(url)) return url;
    throw new Error('Motion GLBs must be self-contained.');
  });
  const gltf = await new GLTFLoader(manager).parseAsync(buffer, '');
  return { gltf, json };
}

const PROPERTY_FOR_PATH: Record<string, string> = {
  rotation: 'quaternion',
  translation: 'position',
  scale: 'scale',
  weights: 'morphTargetInfluences',
};

export async function loadCharacterMotion(source: string | File, signal: AbortSignal) {
  const buffer = await readBuffer(source, signal);
  const { gltf, json } = await parseGlb(buffer);
  try {
    const scene = gltf.scene;
    const userData = scene.userData;
    if (userData.bk_clip_kind !== 'character') throw new Error('Expected scene extras bk_clip_kind "character".');
    const animations = gltf.animations ?? [];
    const jsonAnimations = json.animations ?? [];
    if (!animations.length || animations.length !== jsonAnimations.length) throw new Error('Character GLB has no animations or animation list mismatch.');
    const metaList = Array.isArray(userData.bk_clips) ? userData.bk_clips : [];
    const activeName = typeof userData.bk_active_clip === 'string' ? userData.bk_active_clip : undefined;
    let clipIndex = activeName ? animations.findIndex(a => a.name === activeName) : -1;
    if (clipIndex < 0) clipIndex = 0;
    const clip = animations[clipIndex]!;
    const meta = metaList.find((m: any) => m?.name === clip.name) ?? (metaList.length === 1 ? metaList[0] : undefined);
    const fps = Number.isSafeInteger(meta?.fps) ? meta.fps : userData.bk_fps;
    const frames = Number.isSafeInteger(meta?.frames) ? meta.frames : (clipIndex === 0 ? userData.bk_frames : undefined);
    if (!Number.isSafeInteger(fps) || fps <= 0 || !Number.isSafeInteger(frames) || frames < 2) {
      throw new Error('Missing or invalid character clock (bk_fps, bk_frames or clip frames).');
    }
    const channels = jsonAnimations[clipIndex]?.channels;
    if (!Array.isArray(channels) || !channels.length || !clip.tracks.length) throw new Error('Character clip has no channels.');

    // Map GLTF node index -> Three Object3D so target matching never relies on sanitized name strings.
    const nodeObjects = new Map<number, Object3D>();
    scene.traverse(object => {
      const idx = (gltf.parser.associations.get(object) as { nodes?: number } | undefined)?.nodes;
      if (idx !== undefined) nodeObjects.set(idx, object);
    });
    for (const ch of channels) {
      const targetNode = ch.target?.node;
      const path = ch.target?.path;
      if (!Number.isInteger(targetNode) || !nodeObjects.has(targetNode) || !PROPERTY_FOR_PATH[path]) {
        throw new Error(`Invalid or unbound character channel target: ${JSON.stringify(ch.target)}`);
      }
    }

    const duration = (frames - 1) / fps;
    for (const track of clip.tracks) {
      const { times, values } = track;
      if (times.length < 2 || values.length % times.length !== 0 || !values.every(Number.isFinite)) {
        throw new Error(`Invalid character track values: ${track.name}`);
      }
      if (times[0] !== 0 || Math.abs(times[times.length - 1]! - duration) > duration * 1e-5 + 1e-5) {
        throw new Error(`Character track ${track.name} must span 0 to ${duration.toFixed(4)} seconds.`);
      }
      for (let j = 1; j < times.length; j++) {
        if (!(times[j]! > times[j - 1]!)) throw new Error(`Non-increasing key times on ${track.name}`);
      }
    }

    // Reject character GLBs whose declared expected tracks are missing from the loaded animation.
    const expected: { node: string; path: string }[] = Array.isArray(meta?.expected_tracks) ? meta.expected_tracks : [];
    for (const item of expected) {
      const expectedProperty = PROPERTY_FOR_PATH[item.path];
      const idx = (json.nodes ?? []).findIndex((n: any) => n?.name === item.node);
      const object = idx >= 0 ? nodeObjects.get(idx) : undefined;
      const found = object && clip.tracks.some(track => {
        const parsed = PropertyBinding.parseTrackName(track.name);
        const target = PropertyBinding.findNode(scene, parsed.nodeName);
        return target === object && parsed.propertyName === expectedProperty;
      });
      if (!found) throw new Error(`Missing character track: ${item.node}.${item.path}`);
    }

    userData.bk_fps = fps;
    userData.bk_frames = frames;
    const timeline = Timeline.create(scene, clip);
    if (!timeline) throw new Error('Could not create character timeline.');
    return { root: scene, timeline, parser: gltf.parser, clipName: clip.name };
  } catch (error) {
    disposeObject3D(gltf.scene);
    throw error;
  }
}

export async function loadReviewClip(source: string | File, signal: AbortSignal) {
  const buffer = await readBuffer(source, signal);
  const doc = glbJson(buffer);
  const scene = doc.scenes?.[doc.scene ?? 0];
  const file = source instanceof File ? new File([buffer], source.name) : new File([buffer], source);
  if (scene?.extras?.bk_clip_kind === 'character') return loadCharacterMotion(file, signal);
  return loadMotion(file, signal);
}
