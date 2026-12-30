import * as T from 'three';
import { GLTFLoader } from 'three/addons/loaders/GLTFLoader.js';

const sides = ['left', 'right'];
const colors = ['#12688a', '#ad4526'];
const camera = new T.OrthographicCamera();
let clips, report, renderer;

async function load(input, { part, pivot }) {
  const manager = new T.LoadingManager();
  manager.setURLModifier(url => {
    if (!/^(blob:|data:)/.test(url)) throw new Error('Expected a self-contained GLB');
    return url;
  });
  const { parser, scene, animations } = await new GLTFLoader(manager).parseAsync(
    Uint8Array.from(atob(input), c => c.charCodeAt(0)).buffer, '');
  const { bk_fps: fps, bk_frames: frames } = scene.userData;
  if (!Number.isSafeInteger(fps) || fps < 1 || !Number.isSafeInteger(frames) || frames < 2) {
    throw new Error('Invalid bk_fps or bk_frames');
  }
  const duration = (frames - 1) / fps;
  const nodes = new Map();
  scene.traverse(object => {
    const index = parser.associations.get(object)?.nodes;
    if (index !== undefined) nodes.set(index, object);
  });
  function match(name) {
    const hits = [...nodes].filter(([i]) => parser.json.nodes[i].name === name);
    if (hits.length !== 1) throw new Error(`Expected one node named ${name}, found ${hits.length}`);
    return hits[0][1];
  }
  const object = match(part), rig = match(pivot);
  if (!rig.getObjectById(object.id)) throw new Error(`${part} is not under ${pivot}`);
  const motion = animations[0];
  const channels = parser.json.animations?.[0].channels;
  if (animations.length !== 1 || motion.name !== 'Motion' || !motion.tracks.length ||
      motion.tracks.length !== channels.length || !motion.validate()) throw new Error('Invalid Motion tracks');
  const targets = new Set();
  const tracks = channels.map(({ target }, i) => {
    const node = nodes.get(target.node);
    const track = motion.tracks[i];
    const { times, values } = track;
    const rotation = target.path === 'rotation';
    if (!node || targets.has(node) || (!rotation && target.path !== 'translation') ||
        times.length < 2 || times[0] !== 0 || times.some((t, j) => !Number.isFinite(t) || (j && t <= times[j - 1])) ||
        Math.abs(times.at(-1) - duration) > duration * 1e-6 || !values.every(Number.isFinite) ||
        values.length !== times.length * (rotation ? 4 : 3)) throw new Error('Invalid Motion track or clock');
    targets.add(node);
    const interpolant = track.createInterpolant();
    const property = rotation ? node.quaternion : node.position;
    return time => property.fromArray(interpolant.evaluate(time));
  });
  for (const [i, node] of nodes) {
    if ((node === rig || parser.json.nodes[i].name?.startsWith('Motion.')) && !targets.has(node)) {
      throw new Error(`Missing Motion track for ${parser.json.nodes[i].name}`);
    }
  }

  scene.updateMatrixWorld(true);
  const local = new T.Box3();
  const inverse = object.matrixWorld.clone().invert();
  object.traverse(mesh => {
    if (!mesh.isMesh) return;
    mesh.geometry.computeBoundingBox();
    local.union(mesh.geometry.boundingBox.clone().applyMatrix4(inverse.clone().multiply(mesh.matrixWorld)));
  });
  if (local.isEmpty()) throw new Error(`No geometry for ${part}`);
  const center = local.getCenter(new T.Vector3());
  const key = new T.DirectionalLight(0xfff2dd, 2.5);
  key.position.set(3, 5, 4);
  scene.add(key, new T.HemisphereLight(0xffffff, 0xe3e7ed, 1.7));
  function seek(time) {
    for (const apply of tracks) apply(time);
    scene.updateMatrixWorld(true);
  }
  return { scene, seek, object, rig, center, clock: { fps, frames, duration } };
}

function canvas(width, height) {
  const element = document.createElement('canvas');
  element.width = width;
  element.height = height;
  const ctx = element.getContext('2d');
  ctx.fillStyle = 'white';
  ctx.fillRect(0, 0, width, height);
  return ctx;
}

const video = canvas(1200, 500), poses = canvas(900, 1875), trajectories = canvas(1200, 650);

export async function prepare(inputs, options) {
  clips = await Promise.all(inputs.map(input => load(input, options)));
  for (const key of ['object', 'rig']) {
    if (clips[0][key].userData.bk_id !== clips[1][key].userData.bk_id) {
      throw new Error(`Mismatched bk_id for ${clips[0][key].name}`);
    }
  }
  const [left, right] = clips.map(c => c.clock);
  const duration = Math.max(left.duration, right.duration);
  const samples = [];
  report = { ...options, left, right, samples };
  const bounds = new T.Box3();
  for (let i = 0; i <= Math.ceil(duration * 30); i++) {
    const time = Math.min(i / 30, duration);
    const sample = { time };
    clips.forEach(({ clock, seek, scene, object, center, rig }, k) => {
      const progress = options.mode === 'normalized' ? time / duration : Math.min(time / clock.duration, 1);
      const t = progress * clock.duration;
      seek(t);
      bounds.expandByObject(scene);
      sample[sides[k]] = { time: t, progress, center: object.localToWorld(center.clone()).toArray(),
        pivot: rig.getWorldPosition(new T.Vector3()).toArray() };
    });
    samples.push(sample);
  }
  const target = bounds.getCenter(new T.Vector3());
  const radius = bounds.getSize(new T.Vector3()).length() / 2;
  if (!Number.isFinite(radius) || !radius) throw new Error('Invalid scene bounds');
  camera.position.set(0.52, 0.65, 1).multiplyScalar(2 * radius).add(target);
  camera.lookAt(target);
  camera.updateMatrixWorld();
  bounds.applyMatrix4(camera.matrixWorldInverse);
  const h = Math.max(bounds.max.y, bounds.max.x * 420 / 596) * 1.06;
  const w = h * 596 / 420;
  Object.assign(camera, { left: -w, right: w, top: h, bottom: -h, near: 0, far: 5 * radius });
  camera.updateProjectionMatrix();
  renderer = new T.WebGLRenderer({ antialias: true });
  renderer.setClearColor(0xf1f3f4);
  renderer.setSize(596, 420);
  plot();
  return report;
}

export function frame(i) {
  const sample = report.samples[i];
  video.fillStyle = 'white';
  video.fillRect(0, 0, 1200, 500);
  clips.forEach(({ scene, seek, clock }, k) => {
    const { time, progress } = sample[sides[k]];
    seek(time);
    renderer.render(scene, camera);
    if (renderer.getContext().isContextLost()) throw new Error('Lost WebGL context');
    const x = k * 604;
    video.drawImage(renderer.domElement, x, 0);
    video.fillStyle = colors[k];
    video.fillRect(x, 420, progress * 596, 5);
    video.font = 'bold 21px sans-serif';
    video.fillText(`${sides[k].toUpperCase()}  /  ${clock.fps} fps`, x + 16, 466);
    video.font = '21px sans-serif';
    video.fillText(`${time.toFixed(2)} s    ${(100 * progress).toFixed(1)}%`, x + 220, 466);
    video.fillText(report.mode, x + 454, 466);
  });
  for (let row = 0; row < 5; row++) {
    if (i === Math.round(row * (report.samples.length - 1) / 4)) {
      poses.drawImage(video.canvas, 0, row * 375, 900, 375);
    }
  }
  return video.canvas.toDataURL().split(',')[1];
}

function plot() {
  const ctx = trajectories;
  const paths = sides.map(side => report.samples.map(s => s[side]));
  const points = paths.flat().flatMap(s => [s.center, s.pivot]);
  const axes = [0, 1, 2].map(index => {
    const values = points.map(p => p[index]);
    const min = Math.min(...values), max = Math.max(...values);
    return { index, mid: (min + max) / 2, span: max - min };
  }).sort((a, b) => b.span - a.span).slice(0, 2).sort((a, b) => a.index - b.index);
  const [x, y] = axes;
  const scale = 390 / (Math.max(x.span, y.span) || 1);
  ctx.fillStyle = '#162c39';
  ctx.font = 'bold 26px sans-serif';
  ctx.fillText(`${report.part} center  /  ${report.pivot} origin (+)`, 30, 40, 1130);
  ctx.font = '19px sans-serif';
  ctx.fillText(`World ${'XYZ'[x.index]} right, ${'XYZ'[y.index]} up   /   ${report.mode}   /   dots at quarter intervals`, 30, 75);
  paths.forEach((path, k) => {
    const offset = k * 600;
    ctx.fillStyle = '#f1f3f4';
    ctx.fillRect(offset + 20, 100, 560, 530);
    ctx.fillStyle = colors[k];
    ctx.font = 'bold 20px sans-serif';
    ctx.fillText(`${sides[k].toUpperCase()}   /   ${report[sides[k]].fps} fps`, offset + 45, 140);
    ctx.strokeStyle = colors[k];
    ctx.lineWidth = 3;
    for (const field of ['center', 'pivot']) {
      const coords = path.map(({ [field]: p }) => [offset + 300 + (p[x.index] - x.mid) * scale, 365 - (p[y.index] - y.mid) * scale]);
      ctx.beginPath();
      for (const p of coords) ctx.lineTo(...p);
      ctx.stroke();
      for (let j = 0; j <= 4; j++) {
        const [u, v] = coords[Math.round(j * (coords.length - 1) / 4)];
        ctx.beginPath();
        if (field === 'center') {
          ctx.arc(u, v, 7, 0, Math.PI * 2);
          ctx.fill();
        } else {
          ctx.moveTo(u - 10, v); ctx.lineTo(u + 10, v);
          ctx.moveTo(u, v - 10); ctx.lineTo(u, v + 10);
          ctx.stroke();
        }
      }
    }
    ctx.fillRect(offset + 45, 600, 100, 3);
    ctx.font = '17px sans-serif';
    ctx.fillText(`${(100 / scale).toPrecision(3)} m`, offset + 157, 607);
  });
}

export function png(name) {
  return (name === 'poses' ? poses : trajectories).canvas.toDataURL().split(',')[1];
}
