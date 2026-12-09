import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadPlugin } from './helpers/plugin-vm.mjs';

test('a queued request past its bridge deadline is answered, not run', async () => {
  const p = loadPlugin();
  let ran = 0;
  p.handlers.ping = async () => { ran++; return { ok: true }; };
  await p.send({ id: 'late', operation: 'ping', params: {}, deadline: Date.now() - 1 });
  assert.equal(ran, 0);
  const reply = p.posted.find(m => m.id === 'late');
  assert.equal(reply.success, false);
  assert.match(reply.error, /expired/);
  await p.send({ id: 'ok', operation: 'ping', params: {}, deadline: Date.now() + 60000 });
  await p.send({ id: 'nodeadline', operation: 'ping', params: {} });
  assert.equal(ran, 2);
});

test('get_local_components stops at its budget, names the page to continue from, and continues', async () => {
  let now = 1e12;
  const comp = (id, page) => ({ id, name: id, type: 'COMPONENT', width: 1, height: 1, parent: { type: 'PAGE', name: page }, children: [] });
  const pages = [0, 1, 2, 3].map(i => ({ id: `0:${i + 1}`, name: `P${i}`, type: 'PAGE', selection: [], on() {}, off() {},
    children: [comp(`c${i}`, `P${i}`)], loadAsync: async () => { now += 30000; } }));
  const p = loadPlugin({ pages, clock: () => now });
  const first = JSON.parse(JSON.stringify(await p.handlers.get_local_components({})));
  assert.equal(first.partial, true);
  assert.equal(first.nextPage, 2);
  assert.deepEqual(first.components.map(c => c.id), ['c0', 'c1']);
  const rest = JSON.parse(JSON.stringify(await p.handlers.get_local_components({ fromPage: first.nextPage })));
  assert.equal(rest.partial, undefined);
  assert.deepEqual(rest.components.map(c => c.id), ['c2', 'c3']);
});
