import { readFileSync } from 'node:fs';
import vm from 'node:vm';

// Loads the built plugin bundle against a mock `figma`.
// `page.children` may hold plain objects shaped like Figma nodes.
export function loadPlugin({ page = {}, fileName = 'File', extraFigma = {}, clock = null, pages = null } = {}) {
  const posted = [];
  const listeners = new Map();
  const currentPage = Object.assign({ id: '0:1', name: 'Page 1', type: 'PAGE', children: [], selection: [],
    on() {}, off() {}, loadAsync: async () => {} }, page);
  const find = (n, id) => {
    if (n.id === id) return n;
    for (const c of n.children || []) { const r = find(c, id); if (r) return r; }
    return null;
  };
  const figma = Object.assign({
    fileKey: 'FILEKEY', root: { id: '0:0', name: fileName, children: pages || [currentPage], getPluginData: () => '', setPluginData() {} },
    currentPage, ui: { postMessage: m => posted.push(m), resize() {}, onmessage: null },
    clientStorage: { getAsync: async () => null, setAsync: async () => {} },
    on(name, fn) { listeners.set(name, fn); }, off() {}, notify() {},
    variables: { getLocalVariablesAsync: async () => [], getLocalVariableCollectionsAsync: async () => [], getVariableByIdAsync: async () => null },
    getNodeByIdAsync: async id => find(currentPage, id),
    getLocalPaintStylesAsync: async () => [], getLocalTextStylesAsync: async () => [],
    getLocalEffectStylesAsync: async () => [], getLocalGridStylesAsync: async () => [],
    loadAllPagesAsync: async () => {}, mixed: Symbol('mixed'),
  }, extraFigma);
  const context = vm.createContext({ figma, __html__: '', console: { log() {}, warn() {}, error() {} },
    Map, Set, Uint8Array, Promise, Date: clock ? Object.assign(function() {}, { now: clock }) : Date, Math, JSON, Array, Object, Symbol, Number, String, RegExp, Error,
    setTimeout, clearTimeout, setInterval, clearInterval });
  vm.runInContext(readFileSync('plugin-runtime/code.js', 'utf8'), context, { filename: 'code.js' });
  return { context, figma, posted, listeners, handlers: vm.runInContext('handlers', context),
    run: code => vm.runInContext(code, context), send: req => figma.ui.onmessage(req) };
}
