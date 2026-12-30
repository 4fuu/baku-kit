import { describe, expect, it } from 'vitest';
import { AnimationClip, BoxGeometry, Group, Mesh, VectorKeyframeTrack } from 'three';
import { Timeline } from '../src/timeline';
import { clipNames } from '../src/motion';
import { buildModelIndex, updatePoseBounds } from '../src/model-index';

describe('mechanical playback', () => {
  const clip = new AnimationClip('Lift', 2, [
    new VectorKeyframeTrack('Arm.position', [0, 2], [0, 1, 0, 0, 5, 0]),
  ]);

  it.each([true, false])('drives both mixers from the longer clip (fast on left: %s)', fastLeft => {
    const fast = new Group();
    const slow = new Group();
    fast.name = slow.name = 'Arm';
    fast.userData = { bk_fps: 24, bk_frames: 49 };
    slow.userData = { bk_fps: 30, bk_frames: 121 };
    const a = Timeline.create(fast, clip)!;
    const b = Timeline.create(slow, new AnimationClip('Slow', 4, [
      new VectorKeyframeTrack('Arm.position', [0, 4], [0, 1, 0, 0, 5, 0]),
    ]))!;
    const clock = fastLeft ? Timeline.pair(a, b) : Timeline.pair(b, a);
    const side = fastLeft ? 'left' : 'right';
    clock.toggle(100);
    clock.tick(1100);
    expect(clock.comparison?.[side]).toMatchObject({ frame: 25, time: 1, progress: 0.5 });
    expect(clock.comparison?.[fastLeft ? 'right' : 'left']).toMatchObject({ frame: 31, time: 1, progress: 0.25 });
    expect([fast.position.y, slow.position.y]).toEqual([3, 2]);
    clock.tick(3100);
    expect([fast.position.y, slow.position.y]).toEqual([5, 4]);
    clock.setNormalized(true);
    expect(clock.state).toMatchObject({ playing: false, frame: 91 });
    expect(fast.position.y).toBe(4);
    clock.seek(61);
    expect(clock.comparison?.[side]).toMatchObject({ frame: 25, time: 1, progress: 0.5 });
    expect([fast.position.y, slow.position.y]).toEqual([3, 3]);
    clock.seek(62);
    expect(clock.comparison?.[side].frame).toBe(25);
    expect(fast.position.y).toBeCloseTo(3 + 1 / 30);
    clock.seek(122);
    expect([fast.position.y, slow.position.y]).toEqual([5, 5]);
    clock.toggle(5000);
    expect([fast.position.y, slow.position.y]).toEqual([1, 1]);
    clock.dispose();
    expect([fast.position.y, slow.position.y]).toEqual([0, 0]);
  });

  it('accepts only two unambiguous sibling GLB names', () => {
    expect(clipNames(new URLSearchParams('left=a-1.glb&right=b_2.GLB'))).toEqual(['a-1.glb', 'b_2.GLB']);
    for (const name of ['../a.glb', '%2fa.glb', 'a%5Cb.glb', 'https://example.org/a.glb', 'a.glb&left=b.glb', 'a.png', '']) {
      expect(() => clipNames(new URLSearchParams(`left=${name}&right=b.glb`))).toThrow();
    }
    expect(() => clipNames(new URLSearchParams('left=a.glb'))).toThrow();
  });

  it('samples one-based frames, holds the end pose, and restarts without wrapping on seek', () => {
    const arm = new Group();
    arm.name = 'Arm';
    arm.userData = { bk_fps: 30, bk_frames: 61 };
    expect(Timeline.create(arm)).toBeNull();
    const timeline = Timeline.create(arm, clip)!;
    expect(arm.position.y).toBe(1);
    timeline.toggle(200);
    timeline.tick(700);
    expect(timeline.state).toMatchObject({ frame: 16, time: 0.5, playing: true });
    expect(arm.position.y).toBe(2);
    timeline.toggle(700);
    expect(timeline.tick(3000)).toBe(false);
    timeline.toggle(3100);
    timeline.tick(4700);
    expect(timeline.state).toMatchObject({ frame: 61, time: 2, playing: false });
    expect(arm.position.y).toBe(5);
    timeline.toggle(4800);
    expect(arm.position.y).toBe(1);
    timeline.seek(31);
    expect(timeline.state.playing).toBe(false);
    expect(arm.position.y).toBe(3);
    timeline.dispose();
    expect(arm.position.y).toBe(0);
  });

  it('updates world bounds for a moving parent, its mesh and the assembly', () => {
    const root = new Group();
    const arm = new Group();
    arm.name = 'Arm';
    arm.add(new Mesh(new BoxGeometry(2, 1, 3)));
    root.add(arm, new Mesh(new BoxGeometry()));
    const timeline = Timeline.create(root, clip)!;
    const info = buildModelIndex(root);
    timeline.seek(25);
    updatePoseBounds(root, info, new Map(info.parts.map(part => [part.object, part])));
    expect(info.parts[0]?.box.min.y).toBe(2.5);
    expect(info.parts[1]?.box.max.y).toBe(3.5);
    expect(info.dimensions).toEqual({ width: 2, depth: 3, height: 4 });
  });
});
