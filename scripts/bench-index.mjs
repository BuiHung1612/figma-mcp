// Synthetic index benchmark. Node >=22, no Figma document, no installed daemon.
// node scripts/bench-index.mjs --binary target/release/figma-rust-mcp
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { createServer } from 'node:net';
import { arch, cpus, platform, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { setTimeout as delay } from 'node:timers/promises';

const { values } = parseArgs({ options: {
  binary: { type: 'string', default: 'target/release/figma-rust-mcp' },
  sizes: { type: 'string', default: '1000,10000,100000' },
  repeats: { type: 'string', default: '5' },
  rounds: { type: 'string', default: '30' },
  help: { type: 'boolean' },
} });
if (values.help) {
  console.log(`Usage: node scripts/bench-index.mjs [--binary PATH] [--sizes 1000,10000,100000]
  [--repeats 5] [--rounds 30]

Measures the first complete indexed search after ingestion and repeated warmed
MCP searches with one or two simulated tabs (one distinct document per tab).
Reports nearest-rank p50/p95 per request in milliseconds. Use a release build
and repeat each comparison under the same machine load. This is synthetic
loopback latency, not real Figma UI or an exact global-lock wait measurement.`);
  process.exit(0);
}

const sizes = values.sizes.split(',').map(Number);
const repeats = Number(values.repeats);
const rounds = Number(values.rounds);
assert(sizes.length > 0 && sizes.every(n => Number.isInteger(n) && n >= 1000 && n <= 100000),
  '--sizes must be comma-separated integers in 1000..100000');
assert(Number.isInteger(repeats) && repeats > 0 && repeats <= 30, '--repeats must be in 1..30');
assert(Number.isInteger(rounds) && rounds > 0 && rounds <= 500, '--rounds must be in 1..500');
assert.equal(typeof WebSocket, 'function', 'Node >=22 is required');
const binary = resolve(values.binary);
const engine = {
  version: execFileSync(binary, ['--version'], { encoding: 'utf8', timeout: 5000 }).trim(),
  sha256: createHash('sha256').update(await readFile(binary)).digest('hex'),
};
const sectionCount = 10;
const resultLimit = 30;
const timeoutMs = 15000;
const queryCases = [
  ['global-broad', { query: 'article' }, resultLimit],
  ['section-broad', { query: 'article', nodeId: 'section-0:0' }, resultLimit],
  ['global-miss', { query: 'not-in-the-synthetic-page' }, 0],
];

async function availablePort() {
  const listener = createServer();
  listener.listen(0, '127.0.0.1');
  await once(listener, 'listening');
  const port = listener.address().port;
  await new Promise((res, rej) => listener.close(error => error ? rej(error) : res()));
  return port;
}

function fixture(size) {
  return Array.from({ length: sectionCount }, (_, section) => {
    const nodes = Math.floor(size / sectionCount) + Number(section < size % sectionCount);
    const id = i => `section-${section}:${i}`;
    return Array.from({ length: nodes }, (_, i) => {
      const firstChild = i * 8 + 1;
      const isBranch = firstChild < nodes;
      return {
        id: id(i),
        name: i === 0 ? `Section ${section}` : `Article ${String(i).padStart(5, '0')}`,
        type: i === 0 ? 'SECTION' : isBranch ? 'FRAME' : 'TEXT',
        ...(i === 0 ? {} : { parentId: id(Math.floor((i - 1) / 8)) }),
        childIds: Array.from({ length: Math.max(0, Math.min(8, nodes - firstChild)) }, (_, k) => id(firstChild + k)),
        indexDetail: 'minimal',
        width: isBranch ? 320 : 196,
        height: isBranch ? 144 : 24,
        ...(isBranch ? {} : { characters: `Synthetic label ${i}`, fill: '#334155' }),
      };
    });
  });
}

function connectTab({ base, token, number }) {
  const sessionId = `benchmark-tab-${number}`;
  const pageId = `benchmark-page-${number}`;
  const params = new URLSearchParams({ token, sessionId, fileName: `Synthetic ${number}`, documentId: `benchmark-doc-${number}` });
  const socket = new WebSocket(base.replace('http:', 'ws:') + '/ws?' + params);
  const waiters = new Map();
  const opened = new Promise((res, rej) => {
    socket.addEventListener('open', res, { once: true });
    socket.addEventListener('error', () => rej(new Error('Could not connect simulated tab')), { once: true });
  });
  socket.addEventListener('message', event => {
    const packet = JSON.parse(event.data);
    if (packet.type === 'index-ack') waiters.get(packet.scanId)?.(packet);
    if (packet.operation) {
      // Never fall back to fake live results. A query for an incomplete index
      // must fail the benchmark's cached-and-complete assertion.
      socket.send(JSON.stringify({ id: packet.id, sessionId, success: false, error: 'Synthetic canvas has no live fallback' }));
    }
  });
  const send = packet => socket.send(JSON.stringify({ pageId, revision: 0, ...packet }));
  const tab = { socket, sessionId, pageId, async ingest(sections) {
    tab.nodeCount = sections.reduce((sum, rows) => sum + rows.length, 0);
    tab.firstSectionSize = sections[0].length;
    await opened;
    socket.send(JSON.stringify({ type: 'runtime-capabilities', runtimeVersion: 'benchmark', protocolVersion: 3,
      documentId: `benchmark-doc-${number}`, operations: ['index_refresh'] }));
    async function scan(scanId, scope, nodes, sectionId) {
      let timer;
      const ack = new Promise((res, rej) => {
        timer = setTimeout(() => rej(new Error(`Timed out waiting for index acknowledgement: ${scanId}`)), timeoutMs);
        waiters.set(scanId, res);
      });
      try {
        send({ type: 'index-start', scanId, sectionId, scope });
        for (let start = 0; start < nodes.length; start += 500) {
          send({ type: 'index-chunk', scanId, sectionId, nodes: nodes.slice(start, start + 500) });
        }
        send({ type: 'index-update', scanId, sectionId, data: { complete: true } });
        assert.equal((await ack).success, true, `Index scan not accepted: ${scanId}`);
      } finally {
        clearTimeout(timer);
        waiters.delete(scanId);
      }
    }
    const roots = sections.map(rows => ({ ...rows[0], childIds: [] }));
    await scan('page', { id: pageId, depth: 0 }, roots);
    for (const rows of sections) {
      const sectionId = rows[0].id;
      await scan(sectionId, { id: sectionId, depth: 256, expandInstances: true }, rows, sectionId);
    }
  } };
  return tab;
}

async function withBenchServer(callback) {
  const home = await mkdtemp(join(tmpdir(), 'figma-rust-mcp-index-bench-'));
  const tabs = [];
  let daemon;
  let closed;
  let log = '';
  try {
    const port = await availablePort();
    const base = `http://127.0.0.1:${port}`;
    daemon = spawn(binary, ['--server', '--port', String(port)], {
      stdio: ['ignore', 'ignore', 'pipe'],
      env: { ...process.env, HOME: home, USERPROFILE: home, FIGMA_RUST_MCP_PORT: String(port) },
    });
    closed = new Promise(res => daemon.once('close', res));
    let spawnError;
    daemon.once('error', error => { spawnError = error; });
    daemon.stderr.on('data', bytes => { log = (log + bytes).slice(-4000); });
    const end = performance.now() + timeoutMs;
    let token;
    while (token === undefined) {
      if (spawnError) throw spawnError;
      assert.equal(daemon.exitCode, null, `Benchmark daemon exited early: ${log}`);
      assert.ok(performance.now() < end, `Benchmark daemon did not start: ${log}`);
      try {
        token = (await readFile(join(home, '.figma-rust-mcp', 'plugin-token'), 'utf8')).trim();
        const ready = await fetch(base + '/health', { signal: AbortSignal.timeout(250) });
        await ready.arrayBuffer();
        if (!ready.ok) token = undefined;
      } catch { token = undefined; }
      if (token === undefined) await delay(20);
    }

    let rpcId = 0;
    async function search(tab, args, expected) {
      const operation = { operation: 'search_nodes', sessionId: tab.sessionId, limit: resultLimit, ...args };
      const body = JSON.stringify({ jsonrpc: '2.0', id: ++rpcId, method: 'tools/call',
        params: { name: 'figma_read', arguments: operation } });
      const start = performance.now();
      const response = await fetch(base + '/mcp', {
        method: 'POST', headers: { 'Content-Type': 'application/json' }, body, signal: AbortSignal.timeout(timeoutMs),
      });
      assert.equal(response.status, 200);
      const rpc = await response.json();
      assert(rpc.result?.content?.[0]?.text && rpc.result.isError !== true,
        rpc.result?.content?.[0]?.text ?? JSON.stringify(rpc.error));
      const result = JSON.parse(rpc.result.content[0].text);
      const elapsed = performance.now() - start;
      assert(result.cached && result.complete && result.coverage?.complete,
        `Expected a complete cache hit for ${tab.sessionId}: ${JSON.stringify(result.coverage)}`);
      assert.equal(result.pageId, tab.pageId);
      assert.equal(result.coverage.nodes, args.nodeId ? tab.firstSectionSize : tab.nodeCount,
        'Coverage does not match the fixture size');
      assert.equal(result.nodes.length, expected);
      if (expected > 0) {
        const expectedIds = Array.from({ length: expected }, (_, i) => args.nodeId
          ? `section-0:${i + 1}` : `section-${i % sectionCount}:${Math.floor(i / sectionCount) + 1}`);
        assert.deepEqual(result.nodes.map(n => n.id), expectedIds, 'Unexpected hits, scope or order');
      }
      return elapsed;
    }

    async function health() {
      const start = performance.now();
      const response = await fetch(base + '/health', { signal: AbortSignal.timeout(timeoutMs) });
      assert.equal(response.status, 200);
      await response.arrayBuffer();
      return performance.now() - start;
    }

    return await callback({
      search, health,
      createTab(number) {
        const tab = connectTab({ base, token, number });
        tabs.push(tab);
        return tab;
      },
    });
  } finally {
    for (const tab of tabs) tab.socket.close();
    if (daemon && daemon.exitCode === null) daemon.kill('SIGTERM');
    await closed;
    await rm(home, { recursive: true, force: true });
  }
}

function quantiles(samples) {
  samples.sort((a, b) => a - b);
  const at = p => Number(samples[Math.ceil(samples.length * p) - 1].toFixed(2));
  return { samples: samples.length, p50: at(0.50), p95: at(0.95) };
}

const rows = [];
for (const size of sizes) {
  const sections = fixture(size);
  for (const concurrency of [1, 2]) {
    const ingestMs = [];
    const measures = new Map([
      ['first-indexed-global-broad', []], ['warm-global-broad', []], ['warm-section-broad', []], ['warm-global-miss', []],
      ['health-idle', []], ['health-with-broad-search', []],
    ]);
    for (let repeat = 0; repeat < repeats; repeat++) {
      await withBenchServer(async ({ createTab, search, health }) => {
        const tabs = Array.from({ length: concurrency }, (_, i) => createTab(i));
        const start = performance.now();
        await Promise.all(tabs.map(tab => tab.ingest(sections)));
        ingestMs.push(performance.now() - start);
        const [, global, expected] = queryCases[0];
        const batch = (params, expected) => Promise.all(tabs.map(tab => search(tab, params, expected)));
        measures.get('first-indexed-global-broad').push(...await batch(global, expected));
        for (let round = 0; round < rounds; round++) {
          // Rotate case order without randomizing, so runs are repeatable.
          for (let step = 0; step < queryCases.length; step++) {
            const [name, params, expected] = queryCases[(round + step) % queryCases.length];
            measures.get('warm-' + name).push(...await batch(params, expected));
          }
          measures.get('health-idle').push(await health());
          // Measure impact on an independent lightweight request. This is not an
          // instrumented mutex wait and is excluded from warm search distributions.
          const [, probeMs] = await Promise.all([batch(global, expected), health()]);
          measures.get('health-with-broad-search').push(probeMs);
        }
      });
    }
    console.error(`Completed ${size} nodes/tab, ${concurrency} simulated tab(s)`);
    rows.push({ nodesPerTab: size, tabs: concurrency, metric: 'synthetic-ingest-per-run', ...quantiles(ingestMs) });
    for (const [metric, samples] of measures) rows.push({ nodesPerTab: size, tabs: concurrency, metric, ...quantiles(samples) });
  }
}

console.log(JSON.stringify({
  engine,
  machine: { platform: platform(), arch: arch(), cpu: cpus()[0]?.model, cores: cpus().length, node: process.version },
  settings: { sectionCount, resultLimit, repeats, rounds, unit: 'ms' },
  rows,
}, null, 2));
