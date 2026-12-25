// Write-path checks for plugin-src handlers against a minimal in-memory Figma tree.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import zlib from 'node:zlib';
import { loadPlugin } from './helpers/plugin-vm.mjs';

let seq = 0;
const CONTAINERS = ['FRAME', 'PAGE', 'INSTANCE', 'COMPONENT', 'COMPONENT_SET'];
function node(type, props = {}) {
  const data = {};
  const n = { id: `9:${++seq}`, type, name: props.name || type, parent: null, removed: false, x: 0, y: 0, width: 10, height: 10,
    visible: true, opacity: 1, fills: [], strokes: [], effects: [], ...props };
  delete n.children;
  if (props.children !== undefined || CONTAINERS.includes(type)) {
    n.children = [];
    if (type !== 'PAGE') n.layoutMode = props.layoutMode || 'NONE';
    for (const child of props.children || []) { child.parent = n; n.children.push(child); }
    n.insertChild = (i, child) => {
      if (child.parent) child.parent.children.splice(child.parent.children.indexOf(child), 1);
      child.parent = n;
      n.children.splice(i, 0, child);
    };
    n.appendChild = child => n.insertChild(n.children.length, child);
    n.findAll = fn => n.children.flatMap(c => [c, ...(c.findAll ? c.findAll(() => true) : [])]).filter(fn);
    n.findOne = fn => n.findAll(fn)[0] || null;
  }
  n.getPluginData = k => data[k] || '';
  n.setPluginData = (k, v) => { data[k] = v; };
  n.resize = (w, h) => { n.width = w; n.height = h; };
  n.remove = () => { n.removed = true; if (n.parent) n.parent.children.splice(n.parent.children.indexOf(n), 1); };
  n.clone = () => {
    const copy = node(type, { ...props, name: n.name, children: (n.children || []).map(c => c.clone()) });
    if (n.getPluginData('mcpKey')) copy.setPluginData('mcpKey', n.getPluginData('mcpKey'));
    n.parent && n.parent.appendChild(copy);
    return copy;
  };
  return n;
}

const SOLID = () => ({ type: 'SOLID', color: { r: 0, g: 0, b: 0 } });
const FONTS = [['Inter', 'Regular'], ['Inter', 'Semi Bold'], ['Avenir Next', 'Regular'], ['Avenir Next', 'Demi Bold']];
function runtime(page) {
  page.selection = [];
  const all = () => [page, ...page.findAll(() => true)];
  const figma = {
    root: { id: '0:0' }, currentPage: page, ui: { postMessage() {} },
    getNodeByIdAsync: async id => all().find(n => n.id === id && !n.removed) || null,
    listAvailableFontsAsync: async () => FONTS.map(([family, style]) => ({ fontName: { family, style } })),
    loadFontAsync: async ({ family, style }) => {
      if (!FONTS.some(([f, s]) => f === family && s === style)) throw new Error('not found');
    },
    commitUndo() { figma.commits = (figma.commits || 0) + 1; },
    createFrame: () => page.appendChild(node('FRAME')) || page.children.at(-1),
    createText: () => { const t = node('TEXT'); page.appendChild(t); return t; },
    createVector: () => {
      const v = node('VECTOR'); let paths = [];
      // Like Figma: assigning paths sets the size to the path's own bounds (24×12 here).
      Object.defineProperty(v, 'vectorPaths', { get: () => paths, set: p => { paths = p; v.width = 24; v.height = 12; } });
      page.appendChild(v); return v;
    },
    createNodeFromSvg: () => { const f = node('FRAME', { children: [node('VECTOR', { fills: [SOLID()] }), node('VECTOR', { strokes: [SOLID()] })] }); page.appendChild(f); return f; },
    variables: {
      list: [], listed: 0,
      getLocalVariablesAsync: async () => { figma.variables.listed++; return [...figma.variables.list]; },
      getVariableByIdAsync: async id => figma.variables.list.find(v => v.id === id) || null,
      getLocalVariableCollectionsAsync: async () => figma.variables.collections || [],
      setBoundVariableForPaint: (paint, field, variable) => ({ ...paint, boundVariables: { [field]: { id: variable.id } } }),
    },
    styles: [], getLocalTextStylesAsync: async () => figma.styles, getStyleByIdAsync: async id => figma.styles.find(s => s.id === id),
    createRectangle: () => { const r = node('RECTANGLE'); page.appendChild(r); return r; },
  };
  // handlers-write.js declares `const handlers`, so read it back from the context.
  const context = vm.createContext({ figma, console, setTimeout, clearTimeout, Map, Set, invalidateStyleNameMap() {} });
  for (const file of ['utils', 'svg-path-helpers', 'paint-and-effects', 'token-helpers', 'handlers-write', 'handlers-tokens', 'handlers-write-ops', 'node-reader']) {
    vm.runInContext(readFileSync(`plugin-src/${file}.js`, 'utf8'), context, { filename: file });
  }
  return { figma, page, handlers: vm.runInContext('handlers', context) };
}

test('create and modify reject unknown and removed keys before changing anything', async () => {
  const box = node('FRAME');
  const r = runtime(node('PAGE', { children: [box] }));
  await assert.rejects(r.handlers.modify({ id: box.id, opacity: 0.5, letterSpacing: 2 }), /modify: unsupported key letterSpacing/);
  assert.equal(box.opacity, 1);
  await assert.rejects(r.handlers.modify({ id: box.id, layoutAlign: 'STRETCH' }), /layoutAlign was removed: use layoutSizingHorizontal\/Vertical: "FILL"/);
  await assert.rejects(r.handlers.create({ type: 'FRAME', primaryAxisSizingMode: 'AUTO' }), /primaryAxisSizingMode was removed/);
  assert.equal(r.page.children.length, 1);
  await assert.rejects(r.handlers.modify({ id: box.id, fontSize: 12 }), /fontSize do not apply to FRAME/);
});

test('create honours fontFamily, maps weights per family and never swaps fonts', async () => {
  const r = runtime(node('PAGE'));
  await r.handlers.create({ type: 'TEXT', content: 'Hi', fontFamily: 'Avenir Next', fontWeight: 'SemiBold' });
  assert.deepEqual({ ...r.page.children[0].fontName }, { family: 'Avenir Next', style: 'Demi Bold' });
  await assert.rejects(r.handlers.create({ type: 'TEXT', content: 'Hi', fontFamily: 'Avenir Next', fontWeight: 'Black' }), /has no Black style. Available: Regular, Demi Bold/);
  await assert.rejects(r.handlers.create({ type: 'TEXT', content: 'Hi', fontFamily: 'Comic' }), /not installed/);
  assert.equal(r.page.children.length, 1);
});

test('layoutSizing is the one sizing control and FILL wins over text auto-resize', async () => {
  const row = node('FRAME', { layoutMode: 'HORIZONTAL' });
  const r = runtime(node('PAGE', { children: [row] }));
  const text = await r.handlers.create({ type: 'TEXT', content: 'x', parentId: row.id, width: 100, layoutSizingHorizontal: 'FILL' });
  const t = row.children[0];
  assert.equal(t.id, text.id);
  assert.deepEqual([t.textAutoResize, t.layoutSizingHorizontal], ['HEIGHT', 'FILL']);
  const hug = await r.handlers.create({ type: 'FRAME', layoutMode: 'VERTICAL', parentId: row.id });
  const f = row.children[1];
  assert.equal(f.id, hug.id);
  assert.deepEqual([f.layoutSizingHorizontal, f.layoutSizingVertical], ['HUG', 'HUG']);
  await assert.rejects(r.handlers.create({ type: 'RECTANGLE', layoutSizingHorizontal: 'FILL' }), /"FILL" needs an auto-layout parent/);
  const warned = await r.handlers.create({ type: 'RECTANGLE', parentId: row.id, x: 5, y: 5 });
  assert.match(warned.warnings[0], /x\/y ignored/);
});

test('modify reparents, floats with ABSOLUTE and clears fills', async () => {
  const anchor = node('FRAME', { name: 'anchor' });
  const list = node('FRAME', { name: 'list', layoutMode: 'VERTICAL', children: [node('FRAME'), anchor] });
  const dropdown = node('FRAME', { name: 'dropdown', fills: [{ type: 'SOLID' }] });
  const page = node('PAGE', { children: [list, dropdown] });
  const r = runtime(page);
  const info = await r.handlers.modify({ id: dropdown.id, parentId: list.id, insertIndex: 0, layoutPositioning: 'ABSOLUTE', x: 16, y: 40, fills: [] });
  assert.equal(list.children[0], dropdown);
  assert.equal(info.layoutPositioning, 'ABSOLUTE');
  assert.deepEqual([dropdown.x, dropdown.y, dropdown.fills.length], [16, 40, 0]);
  assert.deepEqual([...r.handlers && (await r.handlers.query({ id: list.id }))[0].childIds], list.children.map(c => c.id));
  await assert.rejects(r.handlers.modify({ id: list.id, parentId: anchor.id }), /itself or its descendant/);
  await assert.rejects(r.handlers.modify({ id: anchor.id, parentId: page.id, layoutPositioning: 'ABSOLUTE' }), /auto-layout parent/);
});

test('modify applies text sizing, alignment and decoration', async () => {
  const text = node('TEXT', { fontName: { family: 'Inter', style: 'Regular' }, characters: 'Hi' });
  const r = runtime(node('PAGE', { children: [text] }));
  await r.handlers.modify({ id: text.id, textAutoResize: 'height', textAlignHorizontal: 'left', textDecoration: 'underline' });
  assert.deepEqual([text.textAutoResize, text.textAlignHorizontal, text.textDecoration], ['HEIGHT', 'LEFT', 'UNDERLINE']);
});

test('batch stops, removes new nodes on failure and returns results in order on success', async () => {
  const r = runtime(node('PAGE'));
  const ok = await r.handlers.batch({ operations: [{ operation: 'create', params: { type: 'FRAME', key: 'a' } }] });
  assert.equal(ok[0].key, 'a');
  await assert.rejects(r.handlers.batch({ operations: [
    { operation: 'create', params: { type: 'FRAME' } },
    { operation: 'create', params: { type: 'FRAME', bogus: 1 } },
  ] }), /batch op 1 \(create\) failed: .*bogus.*removed the 1 node/);
  assert.equal(r.page.children.length, 1);
});

test('failed batch identifies retained edits and deletions, rollback and skipped steps', async () => {
  const kept = node('FRAME');
  const gone = node('RECTANGLE');
  const notRun = node('RECTANGLE');
  const r = runtime(node('PAGE', { children: [kept, gone, notRun] }));
  await assert.rejects(r.handlers.batch({ operations: [
    { operation: 'modify', params: { id: kept.id, opacity: 0.5 } },
    { operation: 'delete', params: { id: gone.id } },
    { operation: 'create', params: { type: 'FRAME', key: 'should-roll-back' } },
    { operation: 'modify', params: { id: kept.id, bogus: true } },
    { operation: 'delete', params: { id: notRun.id } },
  ] }), error => {
    assert.match(error.message, /don't rerun the whole batch/);
    const report = JSON.parse(JSON.stringify(error.batchOutcome));
    assert.equal(report.status, 'partial_or_unknown');
    assert.deepEqual(report.completed.slice(0, 2), [
      { index: 0, operation: 'modify', reportedIds: [kept.id] },
      { index: 1, operation: 'delete', reportedIds: [gone.id] },
    ]);
    assert.equal(report.completed[2].index, 2);
    assert.equal(report.completed[2].reportedIds.length, 1);
    assert.deepEqual(report.failed, { index: 3, operation: 'modify', candidateIds: [kept.id] });
    assert.equal(report.removedCreatedCount, 1);
    assert.equal(report.skippedCount, 1);
    return true;
  });
  assert.equal(kept.opacity, 0.5);
  assert.equal(gone.removed, true);
  assert.equal(notRun.removed, false);
  assert.equal(await r.handlers.find_by_key({ key: 'should-roll-back' }), null);
});

test('nested batch failure reports a bounded summary and never continues the outer batch', async () => {
  const box = node('FRAME');
  const r = runtime(node('PAGE', { children: [box] }));
  await assert.rejects(r.handlers.batch({ operations: [
    { operation: 'batch', params: { operations: [
      { operation: 'modify', params: { id: box.id, opacity: 0.5 } },
      { operation: 'modify', params: { id: box.id, bogus: true } },
    ] } },
    { operation: 'delete', params: { id: box.id } },
  ] }), error => {
    const report = JSON.parse(JSON.stringify(error.batchOutcome));
    assert.equal(report.skippedCount, 1);
    assert.deepEqual(report.failed.nested, { failedIndex: 1, failedOperation: 'modify',
      reportedIds: [box.id], removedCreatedCount: 0, skippedCount: 0 });
    return true;
  });
  assert.equal(box.opacity, 0.5);
  assert.equal(box.removed, false);
});

test('rollback removes what a failed call created; commit_undo starts a new step', async () => {
  const r = runtime(node('PAGE'));
  await r.handlers.create({ type: 'FRAME' });
  await r.handlers.commit_undo({});
  assert.equal(r.figma.commits, 1);
  await r.handlers.create({ type: 'FRAME' });
  await r.handlers.create({ type: 'RECTANGLE' });
  assert.deepEqual({ ...(await r.handlers.rollback({})) }, { removed: 2 });
  assert.equal(r.page.children.length, 1);
});

test('render builds a keyed tree in one call and removes it all on failure', async () => {
  const r = runtime(node('PAGE'));
  const out = await r.handlers.render({ tree: { type: 'FRAME', key: 'sheet', layoutMode: 'VERTICAL', children: [
    { type: 'TEXT', key: 'title', content: 'Search location' },
    { type: 'FRAME', key: 'row', layoutMode: 'HORIZONTAL', layoutSizingHorizontal: 'FILL' },
  ] } });
  assert.deepEqual(Object.keys(out.ids), ['sheet', 'title', 'row']);
  assert.equal(out.root.id, out.ids.sheet);
  assert.equal((await r.handlers.find_by_key({ key: 'title' })).id, out.ids.title);
  assert.equal(await r.handlers.find_by_key({ key: 'nope' }), null);
  await assert.rejects(r.handlers.render({ tree: { type: 'FRAME', children: [{ type: 'TEXT', content: 'x' }, { type: 'NOPE' }] } }), /Unsupported node type/);
  assert.equal(r.page.children.length, 1);
});

test('setComponentProperties resolves names on variant instances without reading the main definitions', async () => {
  let applied;
  const inst = node('INSTANCE', {
    componentProperties: { 'Label#132:39': { type: 'TEXT', value: 'Old' }, 'State': { type: 'VARIANT', value: 'Default' } },
    setProperties: props => { applied = props; },
    getMainComponentAsync: async () => ({ get componentPropertyDefinitions() { throw new Error('Can only get component property definitions of a component set'); } }),
  });
  const r = runtime(node('PAGE', { children: [inst] }));
  await r.handlers.setComponentProperties({ id: inst.id, properties: { Label: 'New', State: 'Focused' } });
  assert.deepEqual({ ...applied }, { 'Label#132:39': 'New', State: 'Focused' });
});

test('clone maps ids, drops copied keys and detach returns a plain frame', async () => {
  const leaf = node('TEXT');
  const src = node('FRAME', { children: [node('FRAME', { children: [leaf] })] });
  src.setPluginData('mcpKey', 'card');
  const frame = node('FRAME');
  const inst = node('INSTANCE', { detachInstance: () => frame });
  const r = runtime(node('PAGE', { children: [src, inst, frame] }));
  const info = await r.handlers.clone({ id: src.id, x: 100 });
  const copy = src.parent.children.find(n => n.id === info.id);
  assert.equal(info.idMap[leaf.id], copy.children[0].children[0].id);
  assert.equal(info.key, undefined);
  assert.equal((await r.handlers.find_by_key({ key: 'card' })).id, src.id);
  assert.equal((await r.handlers.detach({ id: inst.id })).id, frame.id);
});

test('delete checks every id first and refuses component masters without force', async () => {
  const comp = node('COMPONENT');
  const holder = node('FRAME', { children: [comp] });
  const plain = node('FRAME');
  const r = runtime(node('PAGE', { children: [plain, holder] }));
  await assert.rejects(r.handlers.delete({ ids: [plain.id, holder.id] }), /component master/);
  assert.equal(plain.removed, false);
  const del = await r.handlers.delete({ ids: [plain.id, '9:999999'] });
  assert.deepEqual([[...del.deleted], [...del.alreadyGone]], [[plain.id], ['9:999999']]);
});

test('query deep lists descendants and empty cursors start a new read', async () => {
  const inner = node('TEXT');
  const frame = node('FRAME', { children: [inner] });
  const page = node('PAGE', { children: [frame] });
  const r = runtime(page);
  assert.equal((await r.handlers.query({})).length, 1);
  assert.equal((await r.handlers.query({ deep: true })).length, 2);
  const read = await r.handlers.read_nodes({ id: frame.id, cursor: '' });
  assert.equal(read.nodes[0].id, frame.id);
});

test('query says when hits were left out and returns text, colour and component', async () => {
  const main = node('COMPONENT', { name: 'btn' });
  const inst = node('INSTANCE', { mainComponent: main });
  const text = node('TEXT', { characters: 'Xin chào', fills: [SOLID()] });
  const r = runtime(node('PAGE', { children: [text, inst, node('TEXT', { characters: 'x'.repeat(400) }), node('TEXT')] }));
  const cut = await r.handlers.query({ type: 'TEXT', limit: 2, envelope: true });
  assert.deepEqual([cut.nodes.length, cut.truncated, cut.limit], [2, true, 2]);
  assert.deepEqual([cut.nodes[0].content, cut.nodes[0].fill.toLowerCase(), cut.nodes[1].content.length], ['Xin chào', '#000000', 301]);
  const all = await r.handlers.query({ type: 'TEXT', envelope: true });
  assert.deepEqual([all.nodes.length, all.truncated, all.total], [3, false, 3]);
  assert.equal((await r.handlers.query({ type: 'INSTANCE' }))[0].component.name, 'btn');
});

test('create applies fills, and a path without a size keeps its own', async () => {
  const r = runtime(node('PAGE'));
  await r.handlers.create({ type: 'FRAME', fills: ['#ff0000', { type: 'LINEAR_GRADIENT', stops: [{ pos: 0, color: '#000000' }, { pos: 1, color: '#ffffff' }] }] });
  assert.deepEqual([...r.page.children[0].fills].map(f => f.type), ['SOLID', 'GRADIENT_LINEAR']);
  await r.handlers.create({ type: 'VECTOR', d: 'M 0 0 L 24 12' });
  await r.handlers.create({ type: 'VECTOR', d: 'M 0 0 L 24 12', width: 48 });
  assert.deepEqual(r.page.children.slice(1).map(v => [v.width, v.height]), [[24, 12], [48, 12]]);
  await assert.rejects(r.handlers.create({ type: 'SVG', svg: '<svg/>', fills: ['#fff'] }), /takes fill, not fills/);
});

test('render and modify bind variables and text styles by name with one list lookup', async () => {
  const r = runtime(node('PAGE'));
  r.figma.variables.list = [{ id: 'VariableID:1', name: 'ink', resolvedType: 'COLOR' }, { id: 'VariableID:2', name: 'r-md', resolvedType: 'FLOAT' }];
  r.figma.styles = [{ id: 'S:1', name: 'title', fontName: { family: 'Inter', style: 'Regular' } }];
  const createFrame = r.figma.createFrame;
  r.figma.createFrame = () => Object.assign(createFrame(), { bound: {}, topLeftRadius: 0, topRightRadius: 0, bottomLeftRadius: 0, bottomRightRadius: 0,
    setBoundVariable(field, v) { this.bound[field] = v.id; } });
  await r.handlers.render({ tree: { type: 'FRAME', fillVariable: 'ink', strokeVariable: 'ink', strokeWeight: 2, variables: { cornerRadius: 'r-md' }, children: [
    { type: 'TEXT', content: 'a', textStyle: 'title', fillVariable: 'ink' }, { type: 'SVG', svg: '<svg/>', fillVariable: 'VariableID:1' }] } });
  const frame = r.page.children[0], [text, icon] = frame.children;
  assert.equal(frame.fills[0].boundVariables.color.id, 'VariableID:1');
  assert.deepEqual([frame.strokes[0].boundVariables.color.id, frame.strokeWeight], ['VariableID:1', 2]);
  assert.deepEqual(Object.keys(frame.bound), ['topLeftRadius', 'topRightRadius', 'bottomLeftRadius', 'bottomRightRadius']);
  assert.deepEqual([text.textStyleId, text.fills[0].boundVariables.color.id], ['S:1', 'VariableID:1']);
  assert.ok(icon.children[0].fills[0].boundVariables && icon.children[1].strokes[0].boundVariables && !icon.children[1].fills.length);
  assert.equal(r.figma.variables.listed, 1);
  // A variable made after the list was read is still found; an unknown one changes nothing.
  r.figma.variables.list.push({ id: 'VariableID:3', name: 'late', resolvedType: 'COLOR' });
  await r.handlers.modify({ id: text.id, fillVariable: 'late' });
  assert.equal(text.fills[0].boundVariables.color.id, 'VariableID:3');
  await assert.rejects(r.handlers.modify({ id: text.id, opacity: 0.5, fillVariable: 'nope' }), /Variable not found: nope/);
  assert.equal(text.opacity, 1);
});

test('setupDesignTokens reports mode problems instead of overwriting the default mode', async () => {
  const r = runtime(node('PAGE'));
  const values = {};
  const collection = { id: 'C:1', name: 'T', variableIds: ['VariableID:1'], modes: [{ modeId: 'm1', name: 'Light' }],
    renameMode() {}, addMode() { throw new Error('Limited to 1 modes only'); } };
  r.figma.variables.collections = [collection];
  r.figma.variables.list = [{ id: 'VariableID:1', name: 'bg', resolvedType: 'COLOR', setValueForMode: (m, v) => { values[m] = v; } }];
  await assert.rejects(r.handlers.setupDesignTokens({ collectionName: 'T', colors: { bg: { Light: '#fff', Drak: '#000' } } }), /unknown mode "Drak". Modes: Light/);
  await assert.rejects(r.handlers.setupDesignTokens({ collectionName: 'T', modes: ['Light', 'Dark'], colors: { bg: { Light: '#fff', Dark: '#000' } } }), /Limited to 1 modes only/);
  assert.deepEqual(values, {});
  await r.handlers.setupDesignTokens({ collectionName: 'T', colors: { bg: { Light: '#ffffff' } } });
  assert.equal(values.m1.r, 1);
});

test('prototype reactions and scroll behaviour are written to the node', async () => {
  const target = node('FRAME'), btn = node('FRAME', { reactions: [], overflowDirection: 'NONE' });
  btn.setReactionsAsync = async list => { btn.reactions = list; };
  const r = runtime(node('PAGE', { children: [btn, target] }));
  const trigger = { type: 'ON_CLICK' };
  await r.handlers.setReactions({ id: btn.id, reactions: [{ trigger, actions: [{ type: 'NAVIGATE', destinationId: target.id }, { type: 'BACK' }] }] });
  const [go, back] = (await r.handlers.getReactions({ id: btn.id })).reactions[0].actions;
  assert.deepEqual([go.type, go.navigation, go.destinationId, go.transition, back.type], ['NODE', 'NAVIGATE', target.id, null, 'BACK']);
  await assert.rejects(r.handlers.setReactions({ id: btn.id, reactions: [{ trigger, actions: [{ type: 'NAVIGATE', destinationId: '0:404' }] }] }), /destinationId not found/);
  await r.handlers.removeReactions({ id: btn.id });
  assert.equal(btn.reactions.length, 0);
  await r.handlers.setScrollBehavior({ id: btn.id, overflowDirection: 'VERTICAL', clipsContent: true });
  assert.deepEqual([btn.overflowDirection, btn.clipsContent], ['VERTICAL', true]);
});

test('a long render lets the UI run between nodes', async () => {
  const r = runtime(node('PAGE'));
  const createFrame = r.figma.createFrame;
  r.figma.createFrame = () => { const end = Date.now() + 5; while (Date.now() < end); return createFrame(); };
  let ticks = 0;
  const timer = setInterval(() => ticks++, 1);
  await r.handlers.render({ tree: { type: 'FRAME', children: Array.from({ length: 12 }, () => ({ type: 'FRAME' })) } });
  clearInterval(timer);
  assert.ok(ticks >= 3, `UI ran ${ticks} times`);
});

test('every sandbox operation has a plugin handler', () => {
  const ops = readFileSync('src/executor/mod.rs', 'utf8').match(/const OPS = \{([\s\S]*?)\};/)[1];
  const names = [...ops.matchAll(/: "(\w+)"/g)].map(m => m[1]);
  const p = loadPlugin();
  assert.ok(names.length > 60);
  assert.deepEqual(names.filter(name => !p.run(`resolveOperationHandler(${JSON.stringify(name)})`)), []);
});

test('an export moves the canvas only when the image comes out blank', async () => {
  const raw = Buffer.alloc(100 * 401);
  const blank = zlib.deflateSync(Buffer.alloc(1000 * 4001, 255), { level: 1 });
  for (let i = 0; i < raw.length; i++) raw[i] = (i * 7919 >> 3) % 251;
  const drawn = zlib.deflateSync(raw);
  const shot = async results => {
    const frame = { id: '1:1', name: 'F', type: 'FRAME', width: 100, height: 100, children: [], exportAsync: async () => new Uint8Array(results.shift()) };
    let moves = 0;
    const p = loadPlugin({ page: { children: [frame] }, extraFigma: { viewport: { center: { x: 1, y: 2 }, zoom: 1, scrollAndZoomIntoView() { moves++; } } } });
    const out = await p.handlers.export_image({ id: '1:1' });
    return [moves, out.sizeBytes, results.length];
  };
  assert.deepEqual(await shot([drawn]), [0, drawn.length, 0]);
  assert.deepEqual(await shot([blank, drawn]), [1, drawn.length, 0]);
});

test('minimizing resizes the window, tells the UI and survives a reload', async () => {
  const store = {}, sizes = [];
  const clientStorage = { getAsync: async k => store[k], setAsync: async (k, v) => { store[k] = v; } };
  const open = () => { const p = loadPlugin({ extraFigma: { clientStorage } }); p.figma.ui.resize = (w, h) => sizes.push([w, h]); return p; };
  const p = open();
  await p.send({ type: 'set-collapsed', collapsed: true });
  assert.deepEqual(sizes.at(-1), [220, 40]);
  assert.equal(p.posted.filter(m => m.type === 'window-state').at(-1).collapsed, true);
  const reopened = open();
  await new Promise(resolve => setTimeout(resolve, 5));
  assert.deepEqual(sizes.at(-1), [220, 40]);
  await reopened.send({ type: 'set-collapsed', collapsed: false });
  assert.deepEqual(sizes.at(-1), [340, 480]);
});

test('sliced work continues while Figma stalls timers in a hidden window', async () => {
  const children = Array.from({ length: 40 }, (_, i) => ({ id: `2:${i}`, type: 'FRAME', children: [], get name() { const end = Date.now() + 2; while (Date.now() < end); return 'n'; } }));
  const p = loadPlugin({ page: { children } });
  await new Promise(resolve => setTimeout(resolve, 5));
  p.run('setTimeout = function() { return 0; }');
  p.figma.ui.postMessage = m => { if (m.type === 'yield') setImmediate(() => p.send({ type: 'yield-echo', id: m.id })); };
  assert.equal((await p.handlers.query({ type: 'FRAME', name: 'n' })).length, 40);
  assert.equal(p.run('yieldWaiters.size'), 0);
});
