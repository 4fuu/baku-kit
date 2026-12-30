import { spawn, execFileSync } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, rename, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import { build } from 'esbuild';

async function render(stage, profile, files, options) {
  const bundle = await build({
    entryPoints: [fileURLToPath(new URL('./report-render.mjs', import.meta.url))],
    bundle: true, write: false, globalName: 'review', format: 'iife',
  });
  const inputs = await Promise.all(files.map(file => readFile(file, 'base64')));
  const chrome = spawn(process.env.CHROME || 'chromium', [
    '--headless', '--disable-background-networking', '--enable-unsafe-swiftshader',
    '--remote-debugging-pipe', `--user-data-dir=${profile}`, 'about:blank',
  ], { stdio: ['ignore', 'ignore', 'ignore', 'pipe', 'pipe'] });
  await once(chrome, 'spawn').catch(error => { throw new Error(`${error.message}; set CHROME to a Chromium executable`); });
  const exited = once(chrome, 'exit');

  // Chromium's private DevTools pipe carries NUL-delimited JSON, one request at a time.
  const replies = chrome.stdio[4].setEncoding('utf8')[Symbol.asyncIterator]();
  let buffer = '', id = 0;
  async function send(method, params, sessionId) {
    chrome.stdio[3].write(JSON.stringify({ method, params, sessionId, id: ++id }) + '\0');
    for (;;) {
      while (!buffer.includes('\0')) {
        const chunk = await replies.next();
        if (chunk.done) throw new Error('Chromium stopped; check sandbox and WebGL support');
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
    const { targetId } = await send('Target.createTarget', { url: 'about:blank' });
    const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
    async function evaluate(expression) {
      const { result, exceptionDetails } = await send('Runtime.evaluate', {
        expression, awaitPromise: true, returnByValue: true,
      }, sessionId);
      if (exceptionDetails) throw new Error(result.description || exceptionDetails.text);
      return result.value;
    }
    await evaluate(bundle.outputFiles[0].text);
    const report = await evaluate(`review.prepare(${JSON.stringify(inputs)},${JSON.stringify(options)})`);
    await writeFile(join(stage, 'report.json'), JSON.stringify(report, null, 2) + '\n');
    for (let i = 0; i < report.samples.length; i++) {
      const image = await evaluate(`review.frame(${i})`);
      await writeFile(join(profile, `${i}.png`), image, 'base64');
    }
    for (const name of ['poses', 'trajectories']) {
      await writeFile(join(stage, `${name}.png`), await evaluate(`review.png('${name}')`), 'base64');
    }
  } finally {
    chrome.kill();
    await exited;
  }
  execFileSync('ffmpeg', ['-v', 'error', '-framerate', '30', '-i', join(profile, '%d.png'),
    '-c:v', 'libx264', '-pix_fmt', 'yuv420p', '-movflags', '+faststart', join(stage, 'comparison.mp4')]);
}

async function main() {
  const { positionals, values } = parseArgs({ allowPositionals: true, options: {
    part: { type: 'string' }, pivot: { type: 'string' }, mode: { type: 'string', default: 'elapsed' },
  } });
  if (positionals.length !== 3 || !values.part || !values.pivot || !['elapsed', 'normalized'].includes(values.mode)) {
    throw new Error('Usage: node viewer/scripts/clip-report.mjs LEFT.glb RIGHT.glb OUT --part NAME --pivot NAME [--mode elapsed|normalized]');
  }
  const out = resolve(positionals.pop());
  await mkdir(dirname(out), { recursive: true });
  const stage = await mkdtemp(out + '.tmp-');
  try {
    const profile = await mkdtemp(join(tmpdir(), 'bk-chrome-'));
    try {
      await render(stage, profile, positionals, values);
    } finally {
      await rm(profile, { recursive: true, force: true, maxRetries: 3 });
    }
    await rename(stage, out);
  } finally {
    await rm(stage, { recursive: true, force: true });
  }
}

main().catch(error => { console.error(error.message); process.exitCode = 1; });
