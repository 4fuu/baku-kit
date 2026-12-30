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
  let buffer: ArrayBuffer;
  if (typeof source === 'string') {
    const response = await fetch(source, { signal, redirect: 'error', mode: 'same-origin' });
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    buffer = await response.arrayBuffer();
  } else {
    buffer = await source.arrayBuffer();
  }
  if (buffer.byteLength < 20 || new DataView(buffer).getUint32(0) !== 0x676c5446) throw new Error('Expected a binary GLB.');
  const manager = new LoadingManager().setURLModifier(url => {
    if (/^(blob|data):/.test(url)) return url;
    throw new Error('Motion GLBs must be self-contained.');
  });
  const gltf = await new GLTFLoader(manager).parseAsync(buffer, '');
  try {
    return { root: gltf.scene, timeline: motionTimeline(gltf), parser: gltf.parser };
  } catch (error) {
    disposeObject3D(gltf.scene);
    throw error;
  }
}
