import assert from 'node:assert/strict';
import { test } from 'node:test';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { score, waitForChromePort } from './codegen-accuracy.mjs';

const layer = (id, attrs = {}) => ({ id, size: { width: 10, height: 20 }, ...attrs });
const result = (id, attrs = {}) => ({ id, visible: true, width: 10, height: 20, ...attrs });

test('missing or CSS-hidden layers fail coverage even if the found layer is perfect', () => {
  const report = score(layer('root', { children: [layer('absent'), layer('hidden')] }), [
    result('root'), result('hidden', { visible: false }),
  ]);
  assert.deepEqual(report.missing, ['Layer (absent)', 'Layer (hidden)']);
  assert.equal(report.coverage, 100 / 3);
  assert.equal(report.accuracy, 100);
});

test('masks and invisible subtrees are excluded, while named children of anonymous layers count', () => {
  const report = score(layer('root', { children: [
    layer('mask', { isMask: true, children: [layer('mask-child')] }),
    layer('invisible', { visible: false }),
    { children: [layer('visible')] },
  ] }), [result('root'), result('visible')]);
  assert.equal(report.coverage, 100);
  assert.equal(report.layers, 2);
  assert.equal(report.excluded, 3);
  assert.equal(report.unaddressable, 1);
});

test('duplicate IDs fail instead of silently replacing the first measurement', () => {
  assert.throws(() => score(layer('root'), [result('root'), result('root')]), /repeats visible node ID/);
  assert.throws(() => score(layer('root', { children: [layer('root')] }), []), /fixture contains duplicate/i);
});

test('unknown fonts skip glyph-dependent geometry, not coverage or typography styles', () => {
  const report = score(layer('root', { type: 'TEXT', text: { fontFamily: 'Other', fontSize: 16 } }),
    [result('root', { fontSize: 15, width: 123 })]);
  assert.equal(report.coverage, 100);
  assert.equal(report.substituted, 1);
  assert.deepEqual(report.misses.map(x => x.group), ['fontSize']);
  assert.equal(report.total, 1);
});

test('unmeasurable computed values do not accidentally pass through a null or NaN comparison', () => {
  const report = score(layer('root', { type: 'TEXT', text: { fontFamily: 'Lato', fontSize: 16, lineHeight: '150%' } }),
    [result('root', { fontSize: 16, lineHeight: null })]);
  assert.deepEqual(report.misses.map(x => x.group), ['lineHeight']);
});

async function tempProfile(t) {
  const path = await mkdtemp(join(tmpdir(), 'codegen-startup-test-'));
  t.after(() => rm(path, { recursive: true, force: true }));
  return path;
}

test('DevToolsActivePort is polled even with empty Chrome stderr', async t => {
  const path = await tempProfile(t);
  const status = { log: '' };
  const file = join(path, 'DevToolsActivePort');
  await writeFile(file, '456'); // partial write, cannot connect yet
  const waiting = waitForChromePort(path, status, 2000);
  await writeFile(file, '45678\n/devtools/browser/test\n');
  assert.equal(await waiting, 45678);
});

test('Chrome stderr is the fallback and only accepts a valid loopback port', async t => {
  const path = await tempProfile(t);
  assert.equal(await waitForChromePort(path, { log: 'DevTools listening on ws://127.0.0.1:43900/devtools/browser/test' }), 43900);
  await assert.rejects(waitForChromePort(path, { log: 'DevTools listening on ws://127.0.0.1:99999/devtools/browser/test' }, 15), /Timed out/);
});

test('a Chrome child exit is reported without waiting for the full startup timeout', async t => {
  const path = await tempProfile(t);
  await assert.rejects(waitForChromePort(path, { log: '', exit: 'SIGTERM' }), /Chrome exited \(SIGTERM\)/);
});
