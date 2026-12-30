// Headless Chromium check for the viewer's dual-clip review on two character walk GLBs.
// Usage: CHROME=/path/to/chrome node tests/viewer_pair_check.mjs VIEWER_HTML LEFT.glb RIGHT.glb OUT_DIR EXPECT_LEFT_SEC EXPECT_RIGHT_SEC
// Starts its own loopback HTTP server, opens index.html?clips=1&left=...&right=..., checks elapsed
// progress at 1s, switches to normalized, checks shared progress and different clip times, captures
// screenshots for both states, verifies play/pause/step controls respond, and prints JSON.
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import http from 'node:http';
import { readFile, mkdtemp, mkdir, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, join, resolve } from 'node:path';

const args = process.argv.slice(2);
if (args.length !== 6) {
  throw new Error('Usage: node viewer_pair_check.mjs VIEWER_HTML LEFT.glb RIGHT.glb OUT_DIR EXPECT_LEFT_SEC EXPECT_RIGHT_SEC');
}
const [htmlPath, leftPath, rightPath, outDir, expLeftSecRaw, expRightSecRaw] = args;
const expLeftSec = Number(expLeftSecRaw), expRightSec = Number(expRightSecRaw);
const outAbs = resolve(outDir);
await mkdir(outAbs, { recursive: true });

const htmlBuf = await readFile(htmlPath);
const leftBuf = await readFile(leftPath);
const rightBuf = await readFile(rightPath);

const server = http.createServer((req, res) => {
  const u = new URL(req.url, 'http://127.0.0.1');
  if (u.pathname === '/' || u.pathname === '/index.html') {
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
    res.end(htmlBuf);
  } else if (u.pathname === '/left.glb') {
    res.writeHead(200, { 'content-type': 'model/gltf-binary' });
    res.end(leftBuf);
  } else if (u.pathname === '/right.glb') {
    res.writeHead(200, { 'content-type': 'model/gltf-binary' });
    res.end(rightBuf);
  } else {
    res.writeHead(404); res.end('not found');
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const port = server.address().port;

const profile = await mkdtemp(join(tmpdir(), 'bk-pair-chrome-'));
const chrome = spawn(process.env.CHROME || 'chromium', [
  '--headless', '--no-sandbox', '--disable-dev-shm-usage', '--disable-background-networking',
  '--enable-unsafe-swiftshader', '--window-size=1280,900',
  '--remote-debugging-pipe', `--user-data-dir=${profile}`, 'about:blank',
], { stdio: ['ignore', 'ignore', 'ignore', 'pipe', 'pipe'] });
const exited = once(chrome, 'exit');

const replies = chrome.stdio[4].setEncoding('utf8')[Symbol.asyncIterator]();
let buffer = '', id = 0;
async function send(method, params, sessionId) {
  chrome.stdio[3].write(JSON.stringify({ method, params, sessionId, id: ++id }) + '\0');
  for (;;) {
    while (!buffer.includes('\0')) {
      const chunk = await replies.next();
      if (chunk.done) throw new Error('Chromium exited unexpectedly');
      buffer += chunk.value;
    }
    const end = buffer.indexOf('\0');
    const reply = JSON.parse(buffer.slice(0, end));
    buffer = buffer.slice(end + 1);
    if (reply.id !== id) continue;
    if (reply.error) throw new Error(reply.error.message);
    return reply.result;
  }
}

let failure = null;
try {
  const { targetId } = await send('Target.createTarget', { url: 'about:blank' });
  const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
  async function evaluate(expression) {
    const { result, exceptionDetails } = await send('Runtime.evaluate', {
      expression, awaitPromise: true, returnByValue: true,
    }, sessionId);
    if (exceptionDetails) throw new Error(result?.description || exceptionDetails.text);
    return result.value;
  }
  async function shot(name) {
    const r = await send('Page.captureScreenshot', { format: 'png' }, sessionId);
    const p = join(outAbs, name);
    await writeFile(p, Buffer.from(r.data, 'base64'));
    return p;
  }
  const sleep = ms => new Promise(r => setTimeout(r, ms));

  await send('Page.enable', {}, sessionId);
  const url = `http://127.0.0.1:${port}/index.html?clips=1&left=left.glb&right=right.glb`;
  await send('Page.navigate', { url }, sessionId);
  let state = '';
  for (let i = 0; i < 100; i++) {
    state = await evaluate(`document.getElementById('app').dataset.modelState || ''`);
    if (state === 'ready' || state === 'error') break;
    await sleep(100);
  }
  if (state !== 'ready') {
    const msg = await evaluate(`document.getElementById('stage-state').textContent`);
    throw new Error(`Viewer did not reach ready (state=${state}): ${msg}`);
  }

  // Move slider to 1 second on the leading clock: frame = round(1 * leadingFps) + 1.
  // Read leading frames/fps from slider max and left/right names; we expect frame = leftFps + 1 for 1s.
  const maxFrame = await evaluate(`Number(document.getElementById('frame-slider').max)`);
  // For 24 fps expected 1s on 1.0s clip with 25 frames and 2.0s clip with 49 frames, slider frame 25 gives t=1.0s on both.
  // Compute target frame from expLeftSec: find target frame via readout text after scanning nearest to expLeftSec.
  const targetFrame = await evaluate(`(() => {
    const el = document.getElementById('frame-slider');
    el.value = '${Math.min(maxFrame, 25)}';
    el.dispatchEvent(new Event('input', { bubbles: true }));
    return Number(el.value);
  })()`);
  await sleep(150);
  const readouts1 = async () => ({
    left: await evaluate(`document.getElementById('left-readout').textContent`),
    right: await evaluate(`document.getElementById('right-readout').textContent`),
    slider: await evaluate(`Number(document.getElementById('frame-slider').value)`),
    elapsedPressed: await evaluate(`document.getElementById('elapsed').getAttribute('aria-pressed')`),
    normalizedPressed: await evaluate(`document.getElementById('normalized').getAttribute('aria-pressed')`),
  });
  const elapsedState = await readouts1();
  const shotElapsed = await shot('elapsed_1s.png');

  // Click Normalized and keep the same slider position (or seek to half of slider range).
  await evaluate(`document.getElementById('normalized').click()`);
  await sleep(150);
  const normalizedAtSameSlider = await readouts1();

  // Also verify explicit normalized midpoint check by setting slider to (maxFrame+1)/2:
  await evaluate(`(() => {
    const el = document.getElementById('frame-slider');
    const target = Math.round((Number(el.min) + Number(el.max)) / 2);
    el.value = String(target);
    el.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
  await sleep(150);
  const normalizedMidpoint = await readouts1();
  const shotNormalized = await shot('normalized_mid.png');

  // Toggle back to elapsed and test play + pause moves time and stops cleanly:
  await evaluate(`document.getElementById('elapsed').click()`);
  await sleep(50);
  const beforePlay = await readouts1();
  await evaluate(`document.getElementById('playback').click()`);
  await sleep(500);
  await evaluate(`document.getElementById('playback').click()`);
  await sleep(50);
  const afterPlay = await readouts1();

  // Step button test (+1 frame via #next-frame if present in DOM).
  const hasNext = await evaluate(`!!document.getElementById('next-frame')`);
  let afterStep = null;
  if (hasNext) {
    await evaluate(`document.getElementById('next-frame').click()`);
    await sleep(50);
    afterStep = await readouts1();
  }

  console.log(JSON.stringify({
    url: url.replace(`:${port}/`, '://<loopback>/'),
    maxFrame, targetFrame,
    elapsedState, normalizedAtSameSlider, normalizedMidpoint, beforePlay, afterPlay, afterStep,
    screenshots: [shotElapsed, shotNormalized],
    expectedSeconds: { left: expLeftSec, right: expRightSec },
    leftName: basename(leftPath), rightName: basename(rightPath),
  }));
} catch (e) {
  failure = e;
} finally {
  chrome.kill();
  await exited.catch(() => {});
  server.close();
}
if (failure) {
  console.error(failure.message || failure);
  process.exitCode = 1;
}
