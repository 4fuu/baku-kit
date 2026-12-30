// The Phase 4 walks span one and two seconds at 24 fps.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import http from 'node:http';
import { readFile, mkdtemp, mkdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const args = process.argv.slice(2);
if (args.length !== 4) {
  throw new Error('Usage: node viewer_pair_check.mjs VIEWER_HTML FAST.glb SLOW.glb OUT_DIR');
}
const [htmlPath, leftPath, rightPath, outDir] = args;
await mkdir(outDir, { recursive: true });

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
  '--headless', '--disable-dev-shm-usage', '--disable-background-networking',
  '--enable-unsafe-swiftshader', '--window-size=1280,900',
  '--remote-debugging-pipe', `--user-data-dir=${profile}`, 'about:blank',
], { stdio: ['ignore', 'ignore', 'ignore', 'pipe', 'pipe'], timeout: 60000 });
const closed = new Promise(resolve => chrome.once('close', resolve));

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

try {
  await once(chrome, 'spawn');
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
    await evaluate('new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done(true))))');
    const r = await send('Page.captureScreenshot', { format: 'png' }, sessionId);
    await writeFile(join(outDir, name), Buffer.from(r.data, 'base64'));
  }
  const sleep = ms => new Promise(r => setTimeout(r, ms));

  await send('Page.enable', {}, sessionId);
  const url = `http://127.0.0.1:${port}/index.html?clips=1&left=left.glb&right=right.glb`;
  await send('Page.navigate', { url }, sessionId);
  let state = '';
  for (let i = 0; i < 200; i++) {
    state = await evaluate(`document.getElementById('app')?.dataset.modelState || ''`);
    if (state === 'ready' || state === 'error') break;
    await sleep(100);
  }
  if (state !== 'ready') {
    const msg = await evaluate(`document.getElementById('stage-state').textContent`);
    throw new Error(`Viewer did not reach ready (state=${state}): ${msg}`);
  }

  const read = () => evaluate(`({
    slider: document.querySelector('#frame-slider').valueAsNumber,
    left: document.querySelector('#left-readout').textContent,
    right: document.querySelector('#right-readout').textContent,
    elapsed: document.querySelector('#elapsed').getAttribute('aria-pressed'),
    normalized: document.querySelector('#normalized').getAttribute('aria-pressed'),
    playback: document.querySelector('#playback').getAttribute('aria-label'),
  })`);
  const click = id => evaluate(`document.getElementById('${id}').click()`);
  assert.equal(await evaluate(`document.querySelector('#frame-slider').max`), '49');
  await evaluate(`{
    const slider = document.querySelector('#frame-slider');
    slider.valueAsNumber = 25;
    slider.dispatchEvent(new Event('input', { bubbles: true }));
  }`);
  const elapsed = await read();
  assert.deepEqual(elapsed, {
    slider: 25, left: '1.000 s · 25 / 25 · 100%', right: '1.000 s · 25 / 49 · 50%',
    elapsed: 'true', normalized: 'false', playback: 'Play',
  });
  await shot('elapsed_1s.png');
  await click('normalized');
  const normalized = await read();
  assert.deepEqual(normalized, {
    ...elapsed, left: '0.500 s · 13 / 25 · 50%', elapsed: 'false', normalized: 'true',
  });
  await shot('normalized_mid.png');

  await click('elapsed');
  assert.deepEqual(await read(), elapsed);
  await click('first-frame');
  assert.equal((await read()).slider, 1);
  await click('next-frame');
  const stepped = await read();
  assert.deepEqual(stepped, {
    ...elapsed, slider: 2, left: '0.042 s · 2 / 25 · 4.17%', right: '0.042 s · 2 / 49 · 2.08%',
  });
  // Pause on the first advance, without a DevTools round trip racing a two-second clip.
  const playing = await evaluate(`(async () => {
    const play = document.querySelector('#playback');
    const slider = document.querySelector('#frame-slider');
    const start = slider.valueAsNumber;
    play.click();
    const label = play.getAttribute('aria-label');
    const deadline = performance.now() + 3000;
    while (slider.valueAsNumber === start && performance.now() < deadline) {
      await new Promise(requestAnimationFrame);
    }
    play.click();
    return label;
  })()`);
  assert.equal(playing, 'Pause');
  const paused = await read();
  assert.equal(paused.playback, 'Play');
  assert.ok(paused.slider > stepped.slider && paused.slider < 49);
  assert.notEqual(paused.left, stepped.left);
  assert.notEqual(paused.right, stepped.right);
  await sleep(150);
  assert.deepEqual(await read(), paused);
  console.log(JSON.stringify({ elapsed, normalized, stepped, paused }));
} finally {
  chrome.kill();
  await closed;
  server.close();
  await rm(profile, { recursive: true, force: true, maxRetries: 3 });
}
