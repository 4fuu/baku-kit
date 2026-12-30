import { expect, it } from 'vitest';
import { loadCharacterMotion, loadReviewClip } from '../src/motion';

function packGlb(doc: unknown, bin: Uint8Array): File {
  const rawJson = new TextEncoder().encode(JSON.stringify(doc));
  const json = new Uint8Array(Math.ceil(rawJson.length / 4) * 4).fill(32);
  json.set(rawJson);
  const binPadded = new Uint8Array(Math.ceil(bin.byteLength / 4) * 4);
  binPadded.set(bin);
  const header = new Uint32Array([0x46546c67, 2, 28 + json.length + binPadded.length, json.length, 0x4e4f534a]);
  return new File([header, json, new Uint32Array([binPadded.length, 0x004e4942]), binPadded], 'clip.glb');
}

function characterGlb(mutate?: (doc: any) => void) {
  const bin = new Float32Array([
    0, 0.25, 0.5, // 0: times (3)
    0, 0, 0, 1, 0, Math.SQRT1_2, 0, Math.SQRT1_2, 0, 1, 0, 0, // 3: foot.L rotations (12)
    0.1, 0.5, 0.9, // 15: morph weights (3)
    0, 0, 0, 0.1, 0, 0, 0, 0.1, 0, // 18: POSITION (9)
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // 27: JOINTS_0 (12 uint16 as floats? use Uint16 below)
  ]);
  void bin;
  // Build bytes explicitly to keep integer attributes exact.
  const u8Parts: Uint8Array[] = [];
  let cursor = 0;
  const offsets: Record<string, number> = {};
  const put = (name: string, arr: Float32Array | Uint16Array) => {
    while (cursor % 4) { u8Parts.push(new Uint8Array([0])); cursor++; }
    offsets[name] = cursor;
    const bytes = new Uint8Array(arr.buffer, arr.byteOffset, arr.byteLength);
    u8Parts.push(new Uint8Array(bytes));
    cursor += bytes.length;
  };
  put('times', new Float32Array([0, 0.25, 0.5]));
  put('rots', new Float32Array([0, 0, 0, 1, 0, Math.SQRT1_2, 0, Math.SQRT1_2, 0, 1, 0, 0]));
  put('w', new Float32Array([0.1, 0.5, 0.9]));
  put('pos', new Float32Array([0, 0, 0, 0.1, 0, 0, 0, 0.1, 0]));
  put('idx', new Uint16Array([0, 1, 2]));
  put('joints', new Uint16Array([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
  put('weights', new Float32Array([1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0]));
  put('ibm', new Float32Array([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]));
  put('morph', new Float32Array([0, 0, 0.05, 0, 0, 0.05, 0, 0, 0.05]));
  const total = cursor;
  const full = new Uint8Array(total);
  let at = 0;
  for (const part of u8Parts) { full.set(part, at); at += part.length; }

  const doc: any = {
    asset: { version: '2.0' },
    scene: 0,
    scenes: [{
      nodes: [0, 3],
      extras: {
        bk_fps: 4, bk_frames: 3, bk_clip_kind: 'character', bk_active_clip: 'Walk',
        bk_clips: [{
          name: 'Walk', fps: 4, frames: 3,
          expected_tracks: [{ node: 'foot.L', path: 'rotation' }, { node: 'Body', path: 'weights' }],
        }],
      },
    }],
    nodes: [
      { name: 'Rig', children: [1] },
      { name: 'foot.L', translation: [0, 0, 0.5] },
      { name: 'Body', mesh: 0, skin: 0, weights: [0] },
      { name: 'RigRootHolder' },
    ],
    meshes: [{
      primitives: [{ mode: 4, indices: 4, attributes: { POSITION: 3, JOINTS_0: 5, WEIGHTS_0: 6 }, targets: [{ POSITION: 8 }] }],
      extras: { targetNames: ['Smile'] },
    }],
    skins: [{ joints: [1], inverseBindMatrices: 7 }],
    buffers: [{ byteLength: total }],
    bufferViews: [{ buffer: 0, byteOffset: 0, byteLength: total }],
    accessors: [
      { bufferView: 0, byteOffset: offsets.times, componentType: 5126, count: 3, type: 'SCALAR' },
      { bufferView: 0, byteOffset: offsets.rots, componentType: 5126, count: 3, type: 'VEC4' },
      { bufferView: 0, byteOffset: offsets.w, componentType: 5126, count: 3, type: 'SCALAR' },
      { bufferView: 0, byteOffset: offsets.pos, componentType: 5126, count: 3, type: 'VEC3', min: [0, 0, 0], max: [0.1, 0.1, 0] },
      { bufferView: 0, byteOffset: offsets.idx, componentType: 5123, count: 3, type: 'SCALAR' },
      { bufferView: 0, byteOffset: offsets.joints, componentType: 5123, count: 3, type: 'VEC4' },
      { bufferView: 0, byteOffset: offsets.weights, componentType: 5126, count: 3, type: 'VEC4' },
      { bufferView: 0, byteOffset: offsets.ibm, componentType: 5126, count: 1, type: 'MAT4' },
      { bufferView: 0, byteOffset: offsets.morph, componentType: 5126, count: 3, type: 'VEC3' },
    ],
    animations: [{
      name: 'Walk',
      samplers: [{ input: 0, output: 1 }, { input: 0, output: 2 }],
      channels: [
        { sampler: 0, target: { node: 1, path: 'rotation' } },
        { sampler: 1, target: { node: 2, path: 'weights' } },
      ],
    }],
  };
  // Keep scene graph clean: put Body under scene root too.
  doc.scenes[0].nodes = [0, 2];
  if (mutate) mutate(doc);
  return packGlb(doc, full);
}

it('loads character bone and morph tracks and rejects missing or mistimed tracks', async () => {
  const loaded = await loadCharacterMotion(characterGlb(), new AbortController().signal);
  expect(loaded.clipName).toBe('Walk');
  expect(loaded.timeline.state.fps).toBe(4);
  expect(loaded.timeline.state.frames).toBe(3);
  loaded.timeline.seek(2);
  let bone: any;
  loaded.root.traverse(o => { if ((loaded.parser.associations.get(o) as any)?.nodes === 1) bone = o; });
  expect(bone).toBeTruthy();
  expect(bone.quaternion.w).toBeCloseTo(Math.SQRT1_2, 4);
  expect(bone.quaternion.y).toBeCloseTo(Math.SQRT1_2, 4);
  loaded.timeline.dispose();

  // Dispatch through loadReviewClip too.
  const review = await loadReviewClip(characterGlb(), new AbortController().signal);
  expect(review.timeline.state.frames).toBe(3);
  review.timeline.dispose();

  // Drop a channel that expected_tracks declares -> must reject.
  await expect(loadCharacterMotion(characterGlb(doc => {
    doc.animations[0].channels.shift();
  }), new AbortController().signal)).rejects.toThrow(/Invalid or unbound|Missing character track/);

  // Wrong clip frames declared in extras -> duration mismatch must reject.
  await expect(loadCharacterMotion(characterGlb(doc => {
    doc.scenes[0].extras.bk_clips[0].frames = 5;
  }), new AbortController().signal)).rejects.toThrow(/must span/);
});
