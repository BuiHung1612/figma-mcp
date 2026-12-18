import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadPlugin } from './helpers/plugin-vm.mjs';

// A page of `sections` top-level frames, each holding `perSection` text layers.
function makePage(sections, perSection) {
  const page = { id: '0:1', name: 'Page 1', type: 'PAGE', children: [], selection: [], on() {}, off() {}, loadAsync: async () => {} };
  for (let s = 0; s < sections; s++) {
    const top = { id: `s${s}`, name: `Section ${s}`, type: 'FRAME', parent: page, children: [], x: 0, y: s * 100, width: 100, height: 100, visible: true };
    for (let k = 0; k < perSection; k++) {
      top.children.push({ id: `s${s}:${k}`, name: `Label ${k}`, type: 'TEXT', parent: top, children: [], characters: `text ${s}.${k}`,
        x: 1, y: 2, width: 10, height: 10, visible: true, fontName: { family: 'Inter', style: 'Bold' }, fontSize: 14,
        fills: [{ type: 'SOLID', visible: true, opacity: 1, color: { r: 1, g: 0, b: 0 } }] });
    }
    page.children.push(top);
  }
  return page;
}

const until = async (check, ms = 4000) => {
  const end = Date.now() + ms;
  while (Date.now() < end) { if (check()) return; await new Promise(r => setTimeout(r, 10)); }
  assert.fail('timed out waiting for the indexer');
};

const updates = p => p.posted.filter(m => m.type === 'index-update' && m.sectionId);

test('every top-level section is scanned on its own, to full depth, with light fields', async () => {
  const p = loadPlugin({ page: makePage(3, 4) });
  const queued = await p.handlers.index_refresh({});
  assert.equal(queued.sections, 3);
  await until(() => updates(p).length === 3);
  const starts = p.posted.filter(m => m.type === 'index-start' && m.sectionId);
  assert.equal(starts.map(m => m.sectionId).join(), 's0,s1,s2');
  assert.equal(new Set(starts.map(m => m.scanId)).size, 3, 'each section has its own scan');
  assert.ok(starts.every(m => m.scope.depth === 256 && m.scope.expandInstances === true && m.silent === true));
  const nodes = p.posted.filter(m => m.type === 'index-chunk' && m.sectionId === 's1').flatMap(m => m.nodes);
  assert.equal(nodes.length, 5);
  const label = nodes.find(n => n.id === 's1:2');
  assert.equal(label.content, 'text 1.2');
  assert.equal(label.fontFamily, 'Inter');
  assert.equal(label.fontSize, 14);
  assert.equal(label.parentId, 's1');
  assert.match(label.fill, /^#ff0000$/i);
  const progress = p.posted.filter(m => m.type === 'index-progress' && m.stage === 'sections').pop();
  assert.equal(`${progress.done}/${progress.total}`, '3/3');
});

test('a section larger than a chunk streams in chunks of at most 500 nodes', async () => {
  const p = loadPlugin({ page: makePage(1, 1200) });
  await p.handlers.index_refresh({});
  await until(() => updates(p).length === 1);
  const chunks = p.posted.filter(m => m.type === 'index-chunk');
  assert.equal(chunks.map(c => c.nodes.length).join(), '500,500,201');
});

test('scanning pauses while a user operation is queued or running, then resumes', async () => {
  const p = loadPlugin({ page: makePage(2, 3) });
  let release;
  p.handlers.slow = () => new Promise(resolve => { release = resolve; });
  const user = p.send({ id: 'u1', operation: 'slow', params: {} });
  await p.handlers.index_refresh({});
  await new Promise(r => setTimeout(r, 300));
  assert.equal(p.posted.filter(m => m.type === 'index-start').length, 0, 'no scan starts while the operation runs');
  assert.equal((await p.handlers.index_status()).userBusy, 1);
  release({});
  await user;
  await until(() => updates(p).length === 2);
  assert.equal((await p.handlers.index_status()).userBusy, 0);
});

test('an edit during a scan does not abort it; the section is queued again for when the document is quiet', async () => {
  const page = makePage(1, 3);
  let open;
  const gate = new Promise(resolve => { open = resolve; });
  // An instance whose component lookup is held open keeps the scan in flight.
  page.children[0].children.push({ id: 'inst', name: 'Button', type: 'INSTANCE', parent: page.children[0], children: [],
    x: 0, y: 0, width: 5, height: 5, visible: true,
    getMainComponentAsync: async () => { await gate; return { id: 'c1', name: 'Button', parent: null, key: 'k' }; } });
  const p = loadPlugin({ page });
  await p.handlers.index_refresh({});
  await until(() => p.run('indexSched.sections.get("s0").state') === 'scanning');
  p.run('indexNoteChange("s0", true)');
  open();
  await until(() => updates(p).length === 1);
  assert.equal(p.posted.filter(m => m.type === 'index-abort').length, 0);
  const inst = p.posted.filter(m => m.type === 'index-chunk').flatMap(m => m.nodes).find(n => n.id === 'inst');
  assert.equal(inst.componentName, 'Button');
  assert.equal(inst.componentId, 'c1');
  const rec = JSON.parse(p.run('JSON.stringify(indexSched.sections.get("s0"))'));
  assert.equal(rec.state, 'queued');
  assert.equal(rec.retries, 1);
  assert.ok(rec.notBefore > Date.now(), 'waits for the quiet period');
});

test('refresh with a node id queues just its section at the front; unknown nodes are rejected', async () => {
  const p = loadPlugin({ page: makePage(3, 2) });
  p.run('indexSched.busy = 1'); // hold the loop so the queue order is observable
  await p.handlers.index_refresh({});
  const got = await p.handlers.index_refresh({ id: 's2:1' });
  assert.equal(JSON.stringify(got.queued), '["s2"]');
  assert.equal(p.run('indexSched.queue[0]'), 's2');
  await assert.rejects(p.handlers.index_refresh({ id: 'nope' }), /not on the active page/);
  p.run('indexSched.busy = 0');
  await until(() => updates(p).length === 3);
  assert.equal(updates(p)[0].sectionId, 's2');
});

test('the dispatcher counts user operations but not index operations', async () => {
  const p = loadPlugin({ page: makePage(1, 1) });
  let seen = null;
  p.handlers.peek = async () => { seen = p.run('indexSched.busy'); return {}; };
  await p.send({ id: 'a', operation: 'peek', params: {} });
  assert.equal(seen, 1);
  await p.send({ id: 'b', operation: 'index_status', params: {} });
  assert.equal(p.run('indexSched.busy'), 0);
});

test('the component catalogue is collected one page at a time and posted once, merged', async () => {
  const comp = (id, page) => ({ id, name: id, type: 'COMPONENT', width: 1, height: 1, parent: { type: 'PAGE', name: page }, children: [] });
  const pages = [0, 1, 2].map(i => ({ id: `0:${i + 1}`, name: `P${i}`, type: 'PAGE', selection: [], on() {}, off() {},
    children: [comp(`c${i}`, `P${i}`)], loadAsync: async () => {} }));
  const p = loadPlugin({ pages });
  await p.run('indexScanComponents()');
  const posted = p.posted.filter(m => m.type === 'index-components');
  assert.equal(posted.length, 1);
  assert.equal(posted[0].data.components.map(c => c.id).join(), 'c0,c1,c2');
  assert.equal(posted[0].data.partial, undefined);
  const steps = p.posted.filter(m => m.type === 'index-progress' && m.stage === 'components').map(m => m.label);
  assert.equal(steps.join('|'), 'Components: page 1/3|Components: page 2/3|Components: page 3/3');
});

test('nothing is scanned in the background until refresh asks for it', async () => {
  const p = loadPlugin({ page: makePage(3, 4) });
  await new Promise(r => setTimeout(r, 300));
  assert.equal(updates(p).length, 0, 'no section scan without a refresh');
  assert.equal(p.posted.filter(m => m.type === 'index-chunk' && m.sectionId).length, 0);
  await p.handlers.index_refresh({});
  await until(() => updates(p).length === 3);
});

function pageWithButtons() {
  const leaf = (id, name = 'Button') => ({ id, name, type: 'RECTANGLE', x: 1, y: 2,
    width: 12, height: 8, visible: true, fills: [], strokes: [] });
  const one = leaf('1:1'), two = leaf('1:2'), unique = leaf('1:3', 'Unique');
  const checkout = { id: '2:1', name: 'Checkout', type: 'FRAME', children: [one, unique] };
  const cart = { id: '2:2', name: 'Cart', type: 'FRAME', children: [two] };
  for (const [n, p] of [[one, checkout], [two, cart], [unique, checkout]]) n.parent = p;
  return { one, two, unique, checkout, cart };
}

test('name-only read/verify rejects duplicate exact names even if one match is selected', async () => {
  const { one, two, checkout, cart } = pageWithButtons();
  const p = loadPlugin({ page: { name: 'Shopping', children: [checkout, cart], selection: [one] } });
  checkout.parent = cart.parent = p.figma.currentPage;
  const params = { name: 'Button', depth: 0 };
  await assert.rejects(() => p.handlers.read_nodes(params), error => {
    assert.match(error.message, /Ambiguous nodeName "Button".*active page.*Pass an explicit nodeId/);
    const candidates = JSON.parse(error.message.split('Candidates: ')[1]);
    assert.deepEqual(candidates, [
      { nodeId: one.id, pageId: '0:1', page: 'Shopping', path: ['Checkout', 'Button'] },
      { nodeId: two.id, pageId: '0:1', page: 'Shopping', path: ['Cart', 'Button'] },
    ]);
    return true;
  });
  await assert.rejects(() => p.handlers.get_design_context(params), /Ambiguous nodeName/);
  const byId = await p.handlers.get_design_context({ ...params, id: two.id });
  assert.equal(byId.nodeId, two.id);
  await assert.rejects(() => p.handlers.get_design_context({ ...params, id: '999:1' }), /999:1/);
  assert.equal((await p.handlers.get_design_context({})).nodeId, one.id, 'omitting the target still uses selection');
});

test('exact names retain active-page priority and use only already-loaded pages on a miss', async () => {
  const { one, unique, checkout } = pageWithButtons();
  const makePage = (id, name, nodeId, nodeName) => {
    const page = { id, name, type: 'PAGE', children: [] };
    page.children = [{ id: nodeId, name: nodeName, parent: page, type: 'RECTANGLE' }];
    return page;
  };
  const other = makePage('0:2', 'Components', '3:1', 'Button');
  const loadedA = makePage('0:3', 'Marketing', '3:2', 'Footer');
  const loadedB = makePage('0:4', 'Docs', '3:3', 'Footer');
  let loaded = 0;
  const unloaded = { id: '0:5', name: 'Unloaded', type: 'PAGE', async loadAsync() { loaded++; },
    get children() { throw new Error('Page must be loaded'); } };
  const p = loadPlugin({ page: { name: 'Design', children: [checkout] }, pages: [other, loadedA, loadedB, unloaded] });
  checkout.parent = p.figma.currentPage;
  assert.equal((await p.handlers.read_nodes({ name: 'Unique', depth: 0 })).nodes[0].id, unique.id);
  assert.equal((await p.handlers.read_nodes({ name: 'Button', depth: 0 })).nodes[0].id, one.id);
  assert.equal((await p.run('findNodeByName("Components")')).id, other.id);
  await assert.rejects(() => p.run('findNodeByName("Footer")'),
    /already-loaded pages.*"nodeId":"3:2".*"page":"Marketing".*"nodeId":"3:3".*"page":"Docs"/);
  await assert.rejects(() => p.handlers.read_nodes({ name: 'Unknown' }), /not found.*already-loaded pages.*explicit nodeId/);
  assert.equal(loaded, 0);
});

test('a large number of duplicate names gives a bounded candidate list', async () => {
  const page = makePage(1, 12);
  page.children[0].children.forEach(n => { n.name = 'Repeated'; });
  const p = loadPlugin({ page });
  await assert.rejects(() => p.handlers.read_nodes({ name: 'Repeated' }), error => {
    assert.match(error.message, /Candidates \(first 5 shown\)/);
    assert.equal(JSON.parse(error.message.split('Candidates (first 5 shown): ')[1]).length, 5);
    return true;
  });
});
