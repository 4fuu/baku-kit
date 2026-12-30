import { expect, it } from 'vitest';
import { loadMotion } from '../src/motion';

function cabinet(targets: number[]) {
  const bin = new Float32Array([0, 2, 0, 0, 0, 1, 0, 1, 0, 0, 0, 0, 0, 1, 0, 0]);
  const json = new TextEncoder().encode(JSON.stringify({
    asset: { version: '2.0' },
    scene: 0,
    scenes: [{ nodes: [0, 1, 2], extras: { bk_fps: 24, bk_frames: 49 } }],
    nodes: [
      { name: 'Motion.Door', children: [3], extras: { bk_id: 'baku-kit/motion/v1/door' } },
      { name: 'Motion.Drawer', children: [4], extras: { bk_id: 'baku-kit/motion/v1/drawer' } },
      { name: 'Motion.Decor', mesh: 0, extras: { bk_id: 'baku-kit/motion/v1/decor' } },
      { name: 'Door', mesh: 0 },
      { name: 'Drawer', mesh: 0 },
    ],
    meshes: [{ primitives: [{ mode: 0, attributes: { POSITION: 2 } }] }],
    buffers: [{ byteLength: bin.byteLength }],
    bufferViews: [{ buffer: 0, byteLength: bin.byteLength }],
    accessors: [
      { bufferView: 0, componentType: 5126, count: 2, type: 'SCALAR' },
      { bufferView: 0, byteOffset: 8, componentType: 5126, count: 2, type: 'VEC4' },
      { bufferView: 0, byteOffset: 40, componentType: 5126, count: 2, type: 'VEC3', min: [0, 0, 0], max: [1, 0, 0] },
    ],
    animations: [{
      name: 'Motion',
      samplers: [{ input: 0, output: 1 }, { input: 0, output: 2 }],
      channels: targets.map((node, sampler) => ({ sampler, target: { node, path: sampler ? 'translation' : 'rotation' } })),
    }],
  }));
  const padded = new Uint8Array(Math.ceil(json.length / 4) * 4).fill(32);
  padded.set(json);
  const header = new Uint32Array([0x46546c67, 2, 28 + padded.length + bin.byteLength, padded.length, 0x4e4f534a]);
  const file = new File([header, padded, new Uint32Array([bin.byteLength, 0x004e4942]), bin], 'cabinet.glb');
  return loadMotion(file, new AbortController().signal);
}

it('requires one track per mechanical controller and ignores similarly named meshes', async () => {
  const { root, timeline } = await cabinet([0, 1]);
  timeline.seek(49);
  expect(root.getObjectByName('MotionDrawer')?.position.x).toBe(1);
  timeline.dispose();
  await expect(cabinet([0])).rejects.toThrow(/Motion.Drawer/);
  await expect(cabinet([0, 2])).rejects.toThrow(/MotionDecor/);
  await expect(cabinet([0, 0])).rejects.toThrow(/MotionDoor/);
});
