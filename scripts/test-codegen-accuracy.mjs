import assert from 'node:assert/strict';
import { test } from 'node:test';
import { score } from './codegen-accuracy.mjs';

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
