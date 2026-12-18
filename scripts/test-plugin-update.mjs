import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

const ui = readFileSync(new URL('../plugin-runtime/ui.html', import.meta.url), 'utf8');
const code = ui.split('// MANAGED_UPDATE_UI_BEGIN')[1]?.split('// MANAGED_UPDATE_UI_END')[0];
assert.ok(code, 'extracts the exact deployed updater code');

function mount(answers, { pending = undefined, token = 'loader-token', now = 1720000000000 } = {}) {
  const calls = [], timers = new Map(), nodes = new Map();
  let elapsed = now, seq = 0, copied = null;
  const document = {
    visibilityState: 'visible',
    getElementById(id) {
      assert.ok(ui.includes('id="' + id + '"'), 'fixture is wired to deployed element: ' + id);
      if (!nodes.has(id)) {
        const events = new Map(), attrs = new Map(), classes = new Set();
        nodes.set(id, {
          hidden: id !== 'update-menu-btn' && id !== 'update-status' && id !== 'update-check-btn',
          textContent: id === 'update-status' ? 'Checking for updates…' : '',
          disabled: false,
          focus() { this.focused = true; },
          addEventListener(type, handler) { events.set(type, handler); },
          setAttribute(name, value) { attrs.set(name, value); },
          getAttribute(name) { return attrs.get(name); },
          click(type = 'click') {
            if (type === 'click' && (this.hidden || this.disabled)) return;
            return events.get(type)?.({ key: 'Escape', preventDefault() {}, stopPropagation() {} });
          },
          classList: {
            contains: name => classes.has(name),
            toggle: (name, active) => active ? classes.add(name) : classes.delete(name),
          }
        });
      }
      return nodes.get(id);
    },
  };
  const win = {};
  if (pending) win.__figmaMcpUpdatePending = pending;
  const globals = {
    document, window: win, navigator: { clipboard: { writeText: async value => { copied = value; } } },
    AbortController, Date: { now: () => elapsed }, uiDisposed: false, uiEvents: new AbortController(),
    BRIDGE: 'http://localhost:41732', TOKEN_QS: 'token=' + token,
    showToast() {},
    fetch: async (url, params) => {
      calls.push({ url, params });
      const next = answers.shift();
      assert.ok(next, 'unexpected fetch: ' + url);
      if (next instanceof Error) throw next;
      if (typeof next === 'function') return await next(url, params);
      const [status, data] = next;
      return { status, ok: status >= 200 && status < 300, json: async () => data };
    },
    setTimeout(f, delay) { timers.set(++seq, { f, delay }); return seq; },
    clearTimeout(id) { timers.delete(id); },
  };
  const ctx = vm.createContext(globals);
  vm.runInContext(code, ctx);
  const node = id => document.getElementById('update-' + id);
  return {
    calls, timers, document, node, win,
    async tick(delay) {
      const timer = [...timers.entries()].find(([, entry]) => entry.delay === delay);
      assert.ok(timer, 'timer ' + delay + ' is scheduled');
      timers.delete(timer[0]); elapsed += delay;
      await timer[1].f();
      // The real event loop runs the awaited fetch+response chain before user input.
      await new Promise(resolve => setImmediate(resolve));
    },
    advance(ms) { elapsed += ms; },
    check() { return vm.runInContext('checkBridgeUpdate(true)', ctx); },
    set bridge(value) { globals.BRIDGE = value; },
    get copied() { return copied; },
  };
}

const update = [200, { current: '10.4.0', latest: '10.4.1', available: true, requiresManual: false, state: 'available' }];
const accepted = [202, { accepted: true, state: 'applying', current: '10.4.0', latest: '10.4.1', target: '10.4.1' }];

test('discovers through authenticated same-bridge GET and sends exactly one fixed POST only after explicit confirmation', async () => {
  const t = mount([update, accepted]);
  assert.equal(t.calls.length, 0, 'rendering is not installation');
  await t.check();
  assert.equal(t.calls[0].url, 'http://localhost:41732/plugin/update/status?token=loader-token');
  assert.equal(t.calls[0].params.redirect, 'error');
  assert.equal(t.calls[0].params.credentials, 'omit');
  assert.equal(t.node('menu-btn').classList.contains('needs-attention'), true);
  t.node('menu-btn').click();
  assert.equal(t.node('panel').hidden, false);
  t.node('review-btn').click();
  assert.equal(t.node('install-btn').focused, true);
  assert.equal(t.calls.length, 1, 'review is not confirmation');
  t.node('cancel-btn').click();
  assert.equal(t.node('install-btn').hidden, true);
  assert.equal(t.calls.length, 1);
  t.node('review-btn').click();
  const install = t.node('install-btn').click();
  t.node('install-btn').click();
  await install;
  assert.equal(t.calls.length, 2, 'second click cannot duplicate the update');
  assert.equal(t.calls[1].url, 'http://localhost:41732/plugin/update/apply?token=loader-token');
  assert.equal(t.calls[1].params.method, 'POST');
  assert.deepEqual(JSON.parse(t.calls[1].params.body), { version: '10.4.1' });
  assert.equal(t.node('check-btn').disabled, true);
  assert.match(t.node('status').textContent, /Installing v10.4.1/);
});

test('keeps polling the original bridge through downtime and requires a confirmed installed version', async () => {
  const t = mount([update, accepted, new Error('disconnected'),
    [200, { current: '10.4.1', state: 'applying', target: '10.4.1' }],
    [200, { current: '10.4.1', state: 'updated', target: '10.4.1' }]]);
  await t.check();
  t.node('menu-btn').click();
  t.node('review-btn').click();
  await t.node('install-btn').click();
  t.bridge = 'http://localhost:41738';
  await t.tick(2500);
  assert.match(t.node('status').textContent, /reconnect/);
  await t.tick(2500);
  assert.doesNotMatch(t.node('status').textContent, /updated to/);
  await t.tick(2500);
  assert.match(t.node('status').textContent, /updated to v10.4.1/);
  assert.ok(t.calls.every(({ url }) => url.startsWith('http://localhost:41732/')));
  assert.equal(t.win.__figmaMcpUpdatePending, undefined);
});

test('hot reload preserves a pending install and reports rollback without claiming success', async () => {
  const stamp = 1720000000000;
  const t = mount([[200, { current: '10.4.0', target: '10.4.1', state: 'rolled_back', message: 'Previous bridge restored.' }]], {
    pending: { bridge: 'http://localhost:41732', version: '10.4.1', accepted: true, sentAt: stamp, expires: stamp + 100000 },
  });
  assert.equal(t.node('panel').hidden, false);
  await t.check();
  assert.equal(t.node('status').textContent, 'Previous bridge restored.');
  assert.equal(t.node('review-btn').hidden, true);
  assert.equal(t.win.__figmaMcpUpdatePending, undefined);
});

test('old and unmanaged bridges offer terminal guidance, never an install POST', async () => {
  const t = mount([[404, {}], [200, { current: '10.4.0', state: 'manual', requiresManual: true }]]);
  await t.check();
  assert.match(t.node('status').textContent, /does not support/);
  assert.equal(t.node('install-btn').hidden, true);
  assert.equal(t.node('command').textContent, 'npx -y figma-rust-mcp@latest --upgrade');
  t.node('menu-btn').click();
  await t.node('copy-btn').click();
  assert.equal(t.copied, t.node('command').textContent);
  await t.check();
  assert.match(t.node('status').textContent, /terminal/);
  assert.equal(t.node('command').textContent, 'npx -y figma-rust-mcp@10 --upgrade');
  assert.ok(t.calls.every(({ params }) => params.method === 'GET'));
});

test('does not offer an unsafe target or transmit anything when unpaired', async () => {
  const t = mount([[200, { current: '10.4.0', latest: '10.4.1 ; echo fake', available: true, state: 'available' }],
    [200, { current: '10.4.0', latest: '11.0.0', available: true, state: 'available' }]]);
  await t.check();
  assert.equal(t.node('review-btn').hidden, true);
  await t.check();
  assert.equal(t.node('review-btn').hidden, true);
  const unpaired = mount([], { token: '' });
  await unpaired.check();
  assert.equal(unpaired.calls.length, 0);
  assert.match(unpaired.node('status').textContent, /Pair this plugin/);
  const foreign = mount([]);
  foreign.bridge = 'https://invalid.example';
  await foreign.check();
  assert.equal(foreign.calls.length, 0, 'the token never leaves the loopback bridge');
});

test('timed-out apply remains uncertain and never retries automatically', async () => {
  const t = mount([update, new Error('network lost after request'), update]);
  await t.check();
  t.node('menu-btn').click();
  t.node('review-btn').click();
  await t.node('install-btn').click();
  assert.match(t.node('status').textContent, /No install response yet/);
  t.advance(13000);
  await t.tick(2500);
  assert.match(t.node('status').textContent, /did not confirm/);
  assert.equal(t.calls.filter(c => c.params.method === 'POST').length, 1);
  assert.equal(t.win.__figmaMcpUpdatePending, undefined);
});

test('conflict with another tab observes that update; active operations are not retried', async () => {
  const t = mount([update, [409, { state: 'applying', target: '10.4.2', accepted: false }]]);
  await t.check();
  t.node('menu-btn').click();
  t.node('review-btn').click();
  await t.node('install-btn').click();
  assert.match(t.node('status').textContent, /Installing v10.4.2/);
  assert.equal(t.win.__figmaMcpUpdatePending.version, '10.4.2');
  const busy = mount([update, [409, { state: 'busy', message: 'Finish active frame tasks.', accepted: false }]]);
  await busy.check();
  busy.node('menu-btn').click();
  busy.node('review-btn').click();
  await busy.node('install-btn').click();
  assert.match(busy.node('status').textContent, /Finish active frame tasks/);
  assert.equal(busy.win.__figmaMcpUpdatePending, undefined);
});

test('a confirmed rollback can offer a new explicit retry, never automatically submit', async () => {
  const t = mount([[200, { current: '10.4.0', target: '10.4.1', latest: '10.4.1', available: true,
    state: 'rolled_back', message: 'Previous bridge restored.' }]]);
  await t.check();
  t.node('menu-btn').click();
  assert.equal(t.node('status').textContent, 'Previous bridge restored.');
  assert.equal(t.node('review-btn').hidden, false);
  t.node('review-btn').click();
  assert.equal(t.calls.length, 1, 'retry requires a separate confirm');
});
