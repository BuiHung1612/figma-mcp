// Compares generated HTML's computed layout/style with a get_design_context fixture.
import { execFileSync, spawn } from 'node:child_process';
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { rm } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { pathToFileURL } from 'node:url';

const require = createRequire(import.meta.url);
const binary = process.env.FIGMA_TEST_BINARY || 'target/debug/figma-rust-mcp';
const chromePath = process.env.CHROME_PATH || {
  darwin: '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
  win32: 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe',
}[process.platform] || 'google-chrome';

function parseArgs(args) {
  const options = { files: [], min: null, minCoverage: 100, showAll: false };
  while (args.length) {
    const arg = args.shift();
    if (arg === '--all') { options.showAll = true; continue; }
    if (arg === '--min' || arg === '--min-coverage') {
      const value = args.shift();
      const n = parseFloat(value);
      if (value === undefined || !/^\d+(?:\.\d+)?$/.test(value) || n < 0 || n > 100)
        throw new Error(`${arg} needs a percentage from 0 to 100`);
      options[arg === '--min' ? 'min' : 'minCoverage'] = n;
    } else if (arg.startsWith('-')) throw new Error(`Unknown argument: ${arg}`);
    else options.files.push(arg);
  }
  if (!options.files.length) options.files.push('tests/fixtures/design-context-checkout.json');
  return options;
}

const px = v => (typeof v === 'number' ? v : parseFloat(v));
const box = v => {
  const p = String(v ?? '').trim().split(/\s+/).map(px);
  return [p[0], p[1] ?? p[0], p[2] ?? p[0], p[3] ?? p[1] ?? p[0]];
};
const rgb = hex => {
  const h = hex.replace('#', '');
  return `rgb(${parseInt(h.slice(0, 2), 16)}, ${parseInt(h.slice(2, 4), 16)}, ${parseInt(h.slice(4, 6), 16)})`;
};
const WEIGHTS = { thin: 100, extralight: 200, light: 300, regular: 400, normal: 400, medium: 500, semibold: 600, bold: 700, extrabold: 800, black: 900 };
const FONT_WEIGHTS = [100, 300, 400, 700, 900];

// Masks and hidden subtrees need no rendered layer. Without an ID a layer is
// unaddressable, but its children can still contribute coverage and geometry.
function collectLayers(node, out = { layers: [], unaddressable: 0, excluded: 0 }, hidden = false) {
  const skip = hidden || node.isMask === true || node.visible === false;
  if (skip) out.excluded++;
  else if (typeof node.id === 'string' && node.id) out.layers.push(node);
  else out.unaddressable++;
  for (const child of node.children || []) collectLayers(child, out, skip);
  return out;
}

function resolveColor(value, layer) {
  if (typeof value !== 'string') return null;
  if (value.startsWith('var(')) value = layer.paintData?.findLast(p => p.type === 'SOLID' && p.visible !== false)?.color;
  return value && /^#[0-9a-f]{6}$/i.test(value) ? rgb(value) : null;
}

function checks(layer, got, fontFallback) {
  const out = [];
  const num = (group, expected, actual, tol = 1) => {
    if (Number.isFinite(expected)) out.push([group, expected, actual, tol]);
  };
  // Don't pretend the geometry of substituted glyphs measures the original typeface.
  if (!fontFallback) {
    num('width', layer.size?.width, got.width);
    num('height', layer.size?.height, got.height);
  }
  const layout = layer.layout;
  if (layout?.padding) box(layout.padding).forEach((v, i) => num('padding', v, got.padding[i], 0.5));
  if (layout?.display === 'flex' && layout.gap != null) {
    num('gap', px(layout.gap), layout.flexDirection === 'column' ? got.rowGap : got.columnGap, 0.5);
  }
  const clamp = v => Math.min(v, Math.min(got.width, got.height) / 2);
  if (layer.borderRadius) box(layer.borderRadius).forEach((v, i) => num('radius', clamp(v), clamp(got.radius[i]), 0.5));
  const text = layer.text;
  if (layer.type === 'TEXT' && text) {
    num('fontSize', text.fontSize, got.fontSize, 0.1);
    num('fontWeight', text.fontWeightNumeric ?? WEIGHTS[String(text.fontWeight).toLowerCase().replace(/\s/g, '')], got.fontWeight, 0);
    if (String(text.lineHeight).endsWith('%')) num('lineHeight', text.fontSize * px(text.lineHeight) / 100, got.lineHeight, 0.5);
    else if (text.lineHeight != null && text.lineHeight !== 'auto') num('lineHeight', px(text.lineHeight), got.lineHeight, 0.5);
    const color = resolveColor(text.color, layer);
    if (color) out.push(['color', color, got.color, 0]);
  } else if (layer.backgroundCss?.property === 'background-color') {
    const bg = resolveColor(layer.backgroundCss.value, layer);
    if (bg) out.push(['background', bg, got.background, 0]);
  }
  return out;
}

const rounded = n => typeof n === 'number' ? Math.round(n * 100) / 100 : n;

export function score(root, rendered) {
  const { layers, unaddressable, excluded } = collectLayers(root);
  const unique = new Set(layers.map(layer => layer.id));
  if (!unique.size) throw new Error('No visible, addressable layers in this fixture');
  if (unique.size !== layers.length) throw new Error('Fixture contains duplicate visible node IDs');
  const seen = new Map();
  for (const item of rendered) {
    if (!item.visible || !unique.has(item.id)) continue;
    if (seen.has(item.id)) throw new Error(`Generated HTML repeats visible node ID ${item.id}`);
    seen.set(item.id, item);
  }
  const byGroup = new Map();
  const misses = [];
  const missing = [];
  let substituted = 0, total = 0, pass = 0;
  for (const layer of layers) {
    const label = `${layer.name ?? 'Layer'} (${layer.id})`;
    const got = seen.get(layer.id);
    if (!got) { missing.push(label); continue; }
    const fontFallback = layer.type === 'TEXT' && layer.text?.fontFamily?.trim().toLowerCase() !== 'lato';
    if (fontFallback) substituted++;
    for (const [group, expected, actual, tol] of checks(layer, got, fontFallback)) {
      const ok = typeof expected === 'number' ? Number.isFinite(actual) && Math.abs(expected - actual) <= tol : expected === actual;
      const g = byGroup.get(group) || { pass: 0, total: 0 };
      ++g.total; ++total;
      if (ok) { ++g.pass; ++pass; }
      else misses.push({ group, layer: label, expected, actual: rounded(actual) });
      byGroup.set(group, g);
    }
  }
  return { byGroup, missing, misses, unaddressable, excluded, substituted, total, pass,
    layers: layers.length, matched: seen.size, coverage: seen.size * 100 / layers.length,
    accuracy: total ? pass * 100 / total : 0 };
}

const tailwindScript = '<script src="https://cdn.tailwindcss.com"></script>';

function prepareDocument(html, dir) {
  if (!/^<!doctype html>/i.test(html) || !html.includes('<head>') || !html.includes(tailwindScript))
    throw new Error('Expected complete HTML from --codegen html with the Tailwind CDN script');
  const src = join(dir, 'generated.html');
  const input = join(dir, 'tailwind.css');
  const cssPath = join(dir, 'compiled.css');
  writeFileSync(src, html);
  writeFileSync(input, '@tailwind base;\n@tailwind components;\n@tailwind utilities;\n');
  execFileSync(process.execPath, [require.resolve('tailwindcss/lib/cli.js'), '-i', input,
    '--content', src, '-o', cssPath], { stdio: ['ignore', 'pipe', 'pipe'], timeout: 30_000 });
  const css = readFileSync(cssPath, 'utf8');
  const fontDir = join(dirname(require.resolve('@fontsource/lato/package.json')), 'files');
  const fonts = FONT_WEIGHTS.flatMap(weight => ['normal', 'italic'].map(style => {
    const file = join(fontDir, `lato-latin-${weight}-${style}.woff2`);
    const data = readFileSync(file).toString('base64');
    return `@font-face{font-family:Lato;font-weight:${weight};font-style:${style};src:url(data:font/woff2;base64,${data}) format('woff2')}`;
  })).join('\n');
  // The benchmark never fetches network assets, even for a caller's own fixture.
  const csp = `<meta http-equiv="Content-Security-Policy" content="default-src 'none';style-src 'unsafe-inline';font-src data:;img-src data:">`;
  return html.replace('<head>', `<head>${csp}`).replace(tailwindScript, () => `<style>${fonts}\n${css}</style>`);
}

function launchChrome(profile) {
  const chrome = spawn(chromePath, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`,
    '--disable-background-networking', '--disable-component-update', '--disable-sync', '--no-first-run',
    '--hide-scrollbars', 'about:blank'], { stdio: ['ignore', 'ignore', 'pipe'] });
  // Register before waiting for DevTools; even startup failure must await process close.
  const closed = new Promise(resolve => chrome.once('close', resolve));
  const port = new Promise((resolve, reject) => {
    let log = '';
    const timer = setTimeout(() => reject(new Error('Timed out waiting for headless Chrome')), 15_000);
    chrome.once('error', err => { clearTimeout(timer); reject(err); });
    chrome.once('exit', code => { clearTimeout(timer); reject(new Error(`Chrome exited (${code}): ${log.slice(-500)}`)); });
    chrome.stderr.on('data', b => {
      log = (log + b).slice(-2000);
      const m = /DevTools listening on ws:\/\/[^:]+:(\d+)/.exec(log);
      if (m) { clearTimeout(timer); resolve(m[1]); }
    });
  });
  return { chrome, closed, port };
}

async function cdpPage(port) {
  const response = await fetch(`http://127.0.0.1:${port}/json/new?about:blank`, {
    method: 'PUT', signal: AbortSignal.timeout(5000),
  });
  if (!response.ok) throw new Error(`Cannot create Chrome tab: HTTP ${response.status}`);
  const target = await response.json();
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => { ws.close(); reject(new Error('Chrome DevTools connection timed out')); }, 5000);
    ws.onopen = () => { clearTimeout(timer); resolve(); };
    ws.onerror = () => { clearTimeout(timer); reject(new Error('Chrome DevTools connection failed')); };
  });
  let id = 0;
  const pending = new Map();
  ws.onmessage = e => {
    const msg = JSON.parse(e.data);
    if (pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); }
  };
  ws.onclose = () => {
    for (const notify of pending.values()) notify({ error: { message: 'DevTools connection closed' } });
    pending.clear();
  };
  const send = (method, params = {}, timeout = 15_000) => new Promise((resolve, reject) => {
    if (ws.readyState !== WebSocket.OPEN) { reject(new Error(`${method}: DevTools connection is not open`)); return; }
    const msgId = ++id;
    const timer = setTimeout(() => { pending.delete(msgId); reject(new Error(`${method}: timed out`)); }, timeout);
    pending.set(msgId, msg => {
      clearTimeout(timer);
      if (msg.error) reject(new Error(`${method}: ${msg.error.message}`));
      else resolve(msg.result);
    });
    ws.send(JSON.stringify({ id: msgId, method, params }));
  });
  return { send, close: () => ws.close() };
}

async function waitForClose(closed, ms) {
  let timer;
  try {
    return await Promise.race([
      closed.then(() => true),
      new Promise(resolve => { timer = setTimeout(() => resolve(false), ms); }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

async function stopChrome(session, page) {
  try {
    // Chrome may close its socket before replying. Process close is the authority here.
    if (page) await page.send('Browser.close', {}, 1500).catch(() => {});
  } finally {
    page?.close();
  }
  if (!session || await waitForClose(session.closed, page ? 2500 : 0)) return;
  session.chrome.kill('SIGTERM');
  if (await waitForClose(session.closed, 2500)) return;
  session.chrome.kill('SIGKILL');
  if (!(await waitForClose(session.closed, 2500))) throw new Error('Headless Chrome did not close');
}

async function measure(page, file, dir) {
  const raw = JSON.parse(readFileSync(file, 'utf8'));
  const root = raw.context || raw;
  const html = execFileSync(binary, ['--codegen', 'html', file], { encoding: 'utf8', maxBuffer: 64 << 20, timeout: 30_000 });
  const doc = prepareDocument(html, dir);
  const width = Math.ceil(root.size?.width || 1440), height = Math.ceil(root.size?.height || 900);
  await page.send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: false });
  const { frameTree } = await page.send('Page.getFrameTree');
  await page.send('Page.setDocumentContent', { frameId: frameTree.frame.id, html: doc });
  const fallback = collectLayers(root).layers.filter(n => n.type === 'TEXT' && n.text?.fontFamily?.trim().toLowerCase() !== 'lato').map(n => n.id);
  const { result, exceptionDetails } = await page.send('Runtime.evaluate', {
    expression: `(async () => {
      const fallback = new Set(${JSON.stringify(fallback)});
      const nodes = [...document.querySelectorAll('[data-node-id]')];
      for (const el of nodes) if (fallback.has(el.dataset.nodeId)) el.style.fontFamily = 'Lato, sans-serif';
      await document.fonts.ready;
      return nodes.map(el => {
        const r = el.getBoundingClientRect(), s = getComputedStyle(el), n = v => parseFloat(v) || 0;
        return { id: el.dataset.nodeId, width: r.width, height: r.height,
          visible: el.getClientRects().length > 0 && s.visibility === 'visible',
          padding: [n(s.paddingTop), n(s.paddingRight), n(s.paddingBottom), n(s.paddingLeft)],
          rowGap: n(s.rowGap), columnGap: n(s.columnGap),
          radius: [n(s.borderTopLeftRadius), n(s.borderTopRightRadius), n(s.borderBottomRightRadius), n(s.borderBottomLeftRadius)],
          fontSize: n(s.fontSize), fontWeight: n(s.fontWeight), lineHeight: s.lineHeight === 'normal' ? null : n(s.lineHeight),
          color: s.color, background: s.backgroundColor };
      });
    })()`, awaitPromise: true, returnByValue: true,
  });
  if (exceptionDetails || !Array.isArray(result.value)) throw new Error('Chrome did not return layer measurements');
  return score(root, result.value);
}

async function main() {
  if (typeof WebSocket !== 'function') throw new Error('The benchmark needs Node.js 22+ (built-in WebSocket)');
  const { files, min, minCoverage, showAll } = parseArgs(process.argv.slice(2));
  const dir = mkdtempSync(join(tmpdir(), 'codegen-accuracy-'));
  let session, page, benchmarkError, failed = false;
  try {
    session = launchChrome(join(dir, 'chrome'));
    page = await cdpPage(await session.port);
    const { product } = await page.send('Browser.getVersion');
    console.log(`Renderer: ${product} (${process.platform}/${process.arch})`);
    for (const file of files) {
      const report = await measure(page, file, dir);
      const { coverage, accuracy, byGroup, layers, matched, total, pass, missing, misses, excluded, unaddressable, substituted } = report;
      console.log(`\n${file}: coverage ${matched}/${layers} (${coverage.toFixed(1)}%); style/layout ${pass}/${total} (${accuracy.toFixed(1)}%)`);
      if (excluded || unaddressable || substituted)
        console.log(`  excluded: ${excluded} hidden/masked, ${unaddressable} without ID; ${substituted} text layers use pinned Lato fallback (their box sizes not scored)`);
      for (const [group, g] of [...byGroup].sort()) console.log(`  ${group.padEnd(11)} ${String(g.pass).padStart(4)}/${g.total} ${((g.pass * 100) / g.total).toFixed(1)}%`);
      for (const layer of (showAll ? missing : missing.slice(0, 12))) console.log(`  ✗ missing: ${layer}`);
      for (const m of (showAll ? misses : misses.slice(0, 12))) console.log(`  ✗ ${m.group} ${m.layer}: expected ${m.expected}, got ${m.actual}`);
      if (!showAll && (missing.length > 12 || misses.length > 12)) console.log('  … use --all for the complete list');
      if (coverage < minCoverage) { console.error(`  Coverage below --min-coverage ${minCoverage}%`); failed = true; }
      if (!total || (min != null && accuracy < min)) { console.error(min != null ? `  Style/layout below --min ${min}% (or no checks)` : '  No style/layout checks'); failed = true; }
    }
  } catch (err) {
    benchmarkError = err;
    throw err;
  } finally {
    try {
      await stopChrome(session, page);
      // Linux Chrome helpers can finish writing after its parent closes. Node's
      // recursive removal retries ENOTEMPTY/EBUSY/EPERM with bounded backoff.
      await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
    } catch (cleanupError) {
      if (!benchmarkError) throw cleanupError;
      console.error(`Benchmark cleanup also failed: ${cleanupError.message}`);
    }
  }
  if (failed) process.exitCode = 1;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch(err => { console.error(err.message); process.exitCode = 1; });
}
