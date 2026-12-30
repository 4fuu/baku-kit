import { AnimationMixer, LoopOnce, type AnimationClip, type Object3D } from 'three';

export class Timeline {
  private readonly mixer: AnimationMixer;
  private readonly action;
  private startMs: number | null = null;
  private frame = 1;
  private follower?: { timeline: Timeline; side: 'left' | 'right'; normalized: boolean };

  private constructor(root: Object3D, clip: AnimationClip, readonly fps: number, readonly frames: number) {
    this.mixer = new AnimationMixer(root);
    this.action = this.mixer.clipAction(clip).setLoop(LoopOnce, 1).play();
    this.action.paused = true;
    this.mixer.update(0);
  }

  static create(root: Object3D, clip?: AnimationClip): Timeline | null {
    if (!clip?.tracks.length || !Number.isFinite(clip.duration) || clip.duration <= 0) return null;
    const { bk_fps, bk_frames } = root.userData;
    const fps = Number.isSafeInteger(bk_fps) && bk_fps > 0 ? bk_fps : 24;
    const frames = Number.isSafeInteger(bk_frames) && bk_frames > 0
      ? bk_frames : Math.round(clip.duration * fps) + 1;
    return frames > 1 ? new Timeline(root, clip, fps, frames) : null;
  }

  static pair(left: Timeline, right: Timeline): Timeline {
    const leftLeads = left.duration >= right.duration;
    const clock = leftLeads ? left : right;
    clock.follower = { timeline: leftLeads ? right : left, side: leftLeads ? 'right' : 'left', normalized: false };
    return clock;
  }

  private get duration() {
    return (this.frames - 1) / this.fps;
  }

  private get position() {
    const time = (this.frame - 1) / this.fps;
    return { time, frame: Math.floor(this.frame + 1e-9), frames: this.frames, fps: this.fps, progress: time / this.duration };
  }

  get comparison() {
    if (!this.follower) return null;
    const { side, timeline, normalized } = this.follower;
    return {
      mode: normalized ? 'normalized' : 'elapsed',
      left: side === 'left' ? timeline.position : this.position,
      right: side === 'right' ? timeline.position : this.position,
    };
  }

  setNormalized(normalized: boolean): void {
    if (!this.follower) return;
    this.follower.normalized = normalized;
    this.seek(this.frame);
  }

  get state() {
    return { frame: this.frame, frames: this.frames, fps: this.fps, time: (this.frame - 1) / this.fps, playing: this.startMs !== null };
  }

  toggle(now: number): void {
    if (this.startMs !== null) {
      this.startMs = null;
      return;
    }
    if (this.frame === this.frames) this.seek(1);
    this.startMs = now - this.state.time * 1000;
  }

  tick(now: number): boolean {
    if (this.startMs === null) return false;
    const frame = Math.floor((now - this.startMs) * this.fps / 1000) + 1;
    if (frame <= this.frame) return false;
    this.sample(Math.min(frame, this.frames));
    return true;
  }

  seek(frame: number): void {
    this.startMs = null;
    this.sample(Math.max(1, Math.min(frame, this.frames)));
  }

  private sample(frame: number): void {
    this.frame = frame;
    if (frame === this.frames) this.startMs = null;
    this.action.time = frame === this.frames ? this.action.getClip().duration : this.state.time;
    this.mixer.update(0);
    if (this.follower) {
      const { timeline, normalized } = this.follower;
      const time = normalized ? this.position.progress * timeline.duration : this.state.time;
      timeline.seek(time >= timeline.duration ? timeline.frames : 1 + time * timeline.fps);
    }
  }

  dispose(): void {
    this.follower?.timeline.dispose();
    this.mixer.stopAllAction();
    this.mixer.uncacheRoot(this.mixer.getRoot());
  }
}
