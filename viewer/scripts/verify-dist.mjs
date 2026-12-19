import { readdir, readFile, stat } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const distDir = path.join(root, 'dist');
const entries = await readdir(distDir);
if (entries.length !== 1 || entries[0] !== 'index.html') {
  throw new Error(`dist/ must contain only index.html, found: ${entries.join(', ')}`);
}

const indexPath = path.join(distDir, 'index.html');
const html = await readFile(indexPath, 'utf8');
const info = await stat(indexPath);
const failures = [];

function requireMatch(condition, message) {
  if (!condition) {
    failures.push(message);
  }
}

requireMatch(html.startsWith('<!doctype html>'), 'document must start with a doctype');
requireMatch(!html.includes('/*__INLINE_CSS__*/'), 'unreplaced CSS marker');
requireMatch(!html.includes('/*__INLINE_JS__*/'), 'unreplaced JS marker');
requireMatch(!html.includes('__LICENSE_JSON__'), 'unreplaced license marker');

const externalScript = /<script\b[^>]*\bsrc\s*=/i;
const externalLink = /<link\b[^>]*\bhref\s*=\s*["'](?!data:)/i;
const staticImage = /<img\b[^>]*\bsrc\s*=\s*["']/i;
requireMatch(!externalScript.test(html), 'found an external <script src>');
requireMatch(!externalLink.test(html), 'found an external <link href>');
requireMatch(!staticImage.test(html), 'found a static <img src>');
requireMatch(!/@import\s+(?:url\()?\s*['"]?https?:/i.test(html), 'found a remote CSS @import');
requireMatch(!/url\(\s*['"]?https?:/i.test(html), 'found a remote CSS url()');
requireMatch(!/\bfetch\(\s*['"`]https?:/i.test(html), 'found an absolute fetch URL');
requireMatch(!/(?:unpkg\.com|cdn\.jsdelivr\.net|esm\.sh|cdnjs\.cloudflare\.com|fonts\.googleapis\.com|fonts\.gstatic\.com)/i.test(html), 'found a CDN hostname');

const styleMatch = /<style>([\s\S]*?)<\/style>/i.exec(html);
const scriptMatches = [...html.matchAll(/<script(?![^>]*\btype=["']application\/json["'])[^>]*>([\s\S]*?)<\/script>/gi)];
const licenseMatch = /<script id="baku-license-data" type="application\/json">([\s\S]*?)<\/script>/i.exec(html);

requireMatch(Boolean(styleMatch) && (styleMatch?.[1]?.length ?? 0) > 20000, 'missing or unexpectedly small inline stylesheet');
requireMatch(scriptMatches.length === 1 && (scriptMatches[0]?.[1]?.length ?? 0) > 300000, 'missing or unexpectedly small inline application script');
requireMatch(/data:font\/woff2;base64,/.test(styleMatch?.[1] ?? ''), 'fonts are not inlined as woff2 data URLs');
requireMatch(/manifest\.json/.test(html), 'bundle does not reference relative manifest.json');

if (licenseMatch) {
  try {
    const licensePayload = JSON.parse(licenseMatch[1]);
    requireMatch(typeof licensePayload.viewerVersion === 'string', 'license payload has no viewerVersion');
    requireMatch(typeof licensePayload.notices === 'string' && licensePayload.notices.includes('three.js'), 'license payload has no three.js notice');
    requireMatch(licensePayload.notices.includes('MIT License'), 'license payload has no MIT text');
    requireMatch(licensePayload.notices.includes('SIL OPEN FONT LICENSE'), 'license payload has no OFL text');
    requireMatch(licensePayload.notices.includes('Space Grotesk'), 'license payload has no Space Grotesk notice');
    requireMatch(licensePayload.notices.includes('JetBrains Mono'), 'license payload has no JetBrains Mono notice');
  } catch (error) {
    failures.push(`license payload is not valid JSON: ${error instanceof Error ? error.message : String(error)}`);
  }
} else {
  failures.push('missing embedded license payload');
}

if (failures.length > 0) {
  console.error('dist/index.html verification failed:');
  for (const failure of failures) {
    console.error(` - ${failure}`);
  }
  process.exit(1);
}

const jsBytes = scriptMatches[0]?.[1]?.length ?? 0;
const cssBytes = styleMatch?.[1]?.length ?? 0;
console.log(`Verified dist/index.html: ${(info.size / 1024).toFixed(1)} KiB, 1 HTML file, inline JS ${(jsBytes / 1024).toFixed(1)} KiB, inline CSS ${(cssBytes / 1024).toFixed(1)} KiB, embedded license notices, no runtime external references.`);
