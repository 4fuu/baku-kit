import { describe, expect, it } from 'vitest';
import { AnimationClip, BoxGeometry, Group, Mesh, VectorKeyframeTrack } from 'three';
import { Timeline } from '../src/timeline';
import { buildModelIndex, updatePoseBounds } from '../src/model-index';

describe('mechanical playback', () => {
  const clip = new AnimationClip('Lift', 2, [
    new VectorKeyframeTrack('Arm.position', [0, 2], [0, 1, 0, 0, 5, 0]),
  ]);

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
