// Background index: the active page is scanned one top-level section at a time, to full depth,
// in small steps that yield to the UI and pause while an MCP/user operation is queued or running.
// Rust merges each section's chunks into one page index (src/bridge/index.rs `Section`).
var INDEX_SLICE_MS = 8;
var INDEX_CHUNK_NODES = 500;
var INDEX_SECTION_NODE_BUDGET = 50000;
// A section changed by the user is re-scanned only after the document has been quiet this long.
var INDEX_QUIET_MS = 3000;
var INDEX_MAX_RETRIES = 3;
var INDEX_LIGHT_BUDGET_MS = 3000;

var indexSched = {
  pageId: null,
  sections: new Map(),   // id -> {id, name, type, state, touched, retries, notBefore, nodes}
  queue: [],             // section ids, next first
  loopRunning: false,
  auto: false,           // background scanning is opt-in (refresh); a Draft is new each time, so an index is rarely reused
  busy: 0,               // user/MCP requests queued or running (index_* operations excluded)
  lastChange: 0,
  seq: 0,
  varNames: new Map(),
  components: { state: "idle", done: 0, total: 0 },
  componentsWanted: false
};

function indexBusy(delta) { indexSched.busy = Math.max(0, indexSched.busy + delta); }

function indexPost(message) {
  if (typeof runtimeDisposed !== "undefined" && runtimeDisposed) return;
  if (figma.ui) figma.ui.postMessage(message);
}

function indexProgress(sectionId) {
  var done = 0;
  indexSched.sections.forEach(function(rec) { if (rec.state === "done") done++; });
  var total = indexSched.sections.size;
  indexPost({ type: "index-progress", stage: "sections", pageId: indexSched.pageId, done: done, total: total,
    sectionId: sectionId || null, silent: false,
    label: done >= total ? "Index ready" : "Indexing sections " + done + "/" + total });
}

// The sections of the active page are its top-level children. A different page starts a new list.
function indexSyncSections() {
  var page = figma.currentPage, sched = indexSched;
  if (sched.pageId !== page.id) {
    sched.pageId = page.id; sched.sections.clear(); sched.queue = []; sched.componentsWanted = sched.auto;
  }
  var present = {};
  (page.children || []).forEach(function(child) {
    present[child.id] = true;
    var rec = sched.sections.get(child.id);
    if (rec) { rec.name = child.name; rec.type = child.type; return; }
    sched.sections.set(child.id, { id: child.id, name: child.name, type: child.type, state: "queued", touched: false, retries: 0, notBefore: 0, nodes: 0 });
    if (sched.auto) sched.queue.push(child.id);
  });
  sched.sections.forEach(function(rec, id) { if (!present[id]) sched.sections.delete(id); });
  sched.queue = sched.queue.filter(function(id) { return sched.sections.has(id); });
  indexKick();
}

function indexQueueSection(id, opts) {
  var sched = indexSched, rec = sched.sections.get(id);
  if (!rec) return false;
  opts = opts || {};
  rec.notBefore = opts.afterQuiet ? Date.now() + INDEX_QUIET_MS : 0;
  if (rec.state === "scanning") { rec.touched = true; return true; }
  rec.state = "queued";
  var at = sched.queue.indexOf(id);
  if (at !== -1) sched.queue.splice(at, 1);
  if (opts.front) sched.queue.unshift(id); else sched.queue.push(id);
  indexKick();
  return true;
}

function indexQueueAll() {
  indexSyncSections();
  indexSched.sections.forEach(function(rec, id) { indexQueueSection(id, {}); });
  indexSched.componentsWanted = true;
}

// The top-level ancestor of a node (its section); null when it is not on the active page.
function indexSectionOf(node) {
  var cur = node;
  while (cur && cur.parent && cur.parent.type !== "PAGE") cur = cur.parent;
  return cur && cur.parent && cur.parent.type === "PAGE" ? cur : null;
}

function indexAncestorPath(node) {
  var path = [], cur = node && !node.removed ? node.parent : null;
  while (cur && cur.type !== "PAGE") { path.push(cur.id); cur = cur.parent; }
  return path;
}

// A document change: a section being scanned will be re-scanned, and a changed one waits for quiet.
function indexNoteChange(topId, needsRescan) {
  var rec = indexSched.sections.get(topId);
  indexSched.lastChange = Date.now();
  if (!rec) return;
  if (rec.state === "scanning") rec.touched = true;
  else if (needsRescan && indexSched.auto) indexQueueSection(topId, { afterQuiet: true });
}

async function indexWaitIfBusy() {
  while ((indexSched.busy > 0 || indexScanTask) && !(typeof runtimeDisposed !== "undefined" && runtimeDisposed)) await yieldToUI(40);
}

function indexKick() {
  if (indexSched.loopRunning) return;
  indexRunLoop().catch(function() {});
}

async function indexRunLoop() {
  var sched = indexSched;
  if (sched.loopRunning) return;
  sched.loopRunning = true;
  try {
    while (!(typeof runtimeDisposed !== "undefined" && runtimeDisposed)) {
      await indexWaitIfBusy();
      var now = Date.now(), pick = -1;
      for (var i = 0; i < sched.queue.length; i++) {
        var rec = sched.sections.get(sched.queue[i]);
        if (rec && rec.notBefore <= now && (rec.notBefore === 0 || now - sched.lastChange >= INDEX_QUIET_MS)) { pick = i; break; }
      }
      if (pick === -1) {
        if (sched.queue.length) {
          // Everything left waits for the document to go quiet: sleep until then instead of spinning.
          var wake = Math.max(250, sched.lastChange + INDEX_QUIET_MS - now);
          sched.queue.forEach(function(queued) { var r = sched.sections.get(queued); if (r && r.notBefore > now) wake = Math.max(wake, Math.min(r.notBefore - now, INDEX_QUIET_MS)); });
          setTimeout(indexKick, wake);
          break;
        }
        if (sched.componentsWanted && indexSched.pageId === figma.currentPage.id) { sched.componentsWanted = false; await indexScanComponents(); continue; }
        break;
      }
      var id = sched.queue.splice(pick, 1)[0];
      try { await indexScanSection(id); } catch (error) { /* reported as an abort inside */ }
    }
  } finally { sched.loopRunning = false; }
}

function indexCollectAliasIds(bound, out) {
  if (!bound || typeof bound !== "object") return;
  Object.keys(bound).forEach(function(key) {
    [].concat(bound[key]).forEach(function(alias) { if (alias && typeof alias === "object" && alias.id) out.push(alias.id); });
  });
}

// One lean record per node: geometry, content, the light style fields, and (resolved per chunk)
// the instance's component and the bound variable names.
function indexRecord(node, children, parentId, instances, varRefs) {
  var info = readNodeRecord(node, children, parentId, ["geometry", "content"], false);
  try { var fill = getFillHex(node); if (fill) info.fill = fill; } catch (e) {}
  if (node.type === "TEXT") {
    try {
      var font = node.fontName;
      if (font && typeof font === "object" && font.family) { info.fontFamily = font.family; info.fontWeight = font.style; }
      if (typeof node.fontSize === "number") info.fontSize = node.fontSize;
    } catch (e) {}
  }
  if (node.type === "INSTANCE") instances.push({ info: info, node: node });
  try {
    var ids = [];
    indexCollectAliasIds(node.boundVariables, ids);
    if (ids.length) varRefs.push({ info: info, ids: ids });
  } catch (e) {}
  return info;
}

async function indexResolveLight(instances, varRefs) {
  var work = [];
  for (var i = 0; i < instances.length; i += 50) {
    work.push(Promise.all(instances.slice(i, i + 50).map(async function(entry) {
      var main = await getMainComponentSafe(entry.node);
      if (!main) return;
      var described = describeMainComponent(main);
      entry.info.componentName = described.componentSetName || described.componentName;
      entry.info.componentId = described.componentId;
    })));
  }
  var wanted = [];
  varRefs.forEach(function(ref) { ref.ids.forEach(function(id) { if (!indexSched.varNames.has(id) && wanted.indexOf(id) === -1) wanted.push(id); }); });
  for (var j = 0; j < wanted.length; j += 16) {
    work.push(Promise.all(wanted.slice(j, j + 16).map(async function(id) {
      var variable = await getVariableSafeAsync(id);
      indexSched.varNames.set(id, variable && variable.name ? variable.name : null);
    })));
  }
  await settleWithin(Promise.all(work), INDEX_LIGHT_BUDGET_MS, null);
  varRefs.forEach(function(ref) {
    var names = [];
    ref.ids.forEach(function(id) { var name = indexSched.varNames.get(id); if (name && names.indexOf(name) === -1) names.push(name); });
    if (names.length) ref.info.variables = names;
  });
}

// Scan one section. It pauses (not aborts) while a user operation is queued or running, and an
// edit that lands in it mid-scan marks it touched so it is scanned again once the document is quiet.
async function indexScanSection(id) {
  var sched = indexSched, rec = sched.sections.get(id);
  if (!rec) return;
  var page = figma.currentPage, root = await figma.getNodeByIdAsync(id);
  if (!root || root.removed || !root.parent || root.parent.id !== page.id || page.id !== sched.pageId) {
    sched.sections.delete(id);
    return;
  }
  var scanId = "sec:" + (++sched.seq), revision = nodeRevision, startMs = Date.now();
  rec.state = "scanning"; rec.touched = false;
  function post(message) {
    indexPost(Object.assign({ scanId: scanId, sectionId: id, pageId: page.id, revision: revision, silent: true }, message));
  }
  var stack = [{ node: root, parentId: null }], chunk = [], instances = [], varRefs = [], visited = 0, truncated = false;
  async function flush() {
    await indexResolveLight(instances, varRefs);
    post({ type: "index-chunk", nodes: chunk });
    chunk = []; instances = []; varRefs = [];
  }
  post({ type: "index-start", fileName: figma.root.name, startMs: startMs,
    scope: { id: id, depth: 256, expandInstances: true, includeHidden: true } });
  try {
    while (stack.length) {
      await indexWaitIfBusy();
      if ((typeof runtimeDisposed !== "undefined" && runtimeDisposed) || figma.currentPage.id !== page.id) throw new Error("Page changed during indexing");
      var sliceStart = Date.now();
      withInstanceVisibility(true, function() {
        while (stack.length && Date.now() - sliceStart < INDEX_SLICE_MS && chunk.length < INDEX_CHUNK_NODES) {
          var item = stack.pop(), node = item.node;
          if (!node || node.removed) continue;
          if (visited >= INDEX_SECTION_NODE_BUDGET) { truncated = true; stack.length = 0; break; }
          visited++;
          var children = "children" in node && node.children ? node.children : [];
          chunk.push(indexRecord(node, children, item.parentId, instances, varRefs));
          for (var c = children.length - 1; c >= 0; c--) stack.push({ node: children[c], parentId: node.id });
        }
      });
      if (chunk.length >= INDEX_CHUNK_NODES) await flush(); else await yieldToUI(0);
    }
    if (chunk.length) await flush();
    post({ type: "index-update", fileName: figma.root.name, startMs: startMs,
      data: { complete: !truncated, nodesTruncated: truncated, nodes: visited } });
    rec.nodes = visited;
    rec.state = "done";
    if (rec.touched && rec.retries < INDEX_MAX_RETRIES) { rec.retries++; indexQueueSection(id, { afterQuiet: true }); }
    else if (!rec.touched) rec.retries = 0;
    indexProgress(id);
  } catch (error) {
    post({ type: "index-abort", error: error && error.message ? error.message : String(error), retry: false });
    if (sched.sections.has(id) && figma.currentPage.id === page.id && rec.retries < INDEX_MAX_RETRIES) {
      rec.retries++; indexQueueSection(id, { afterQuiet: true });
    } else rec.state = "queued";
  }
}

// The file-wide component catalogue, one page at a time so no single step approaches the
// operation timeout and progress is visible; posted once complete (or flagged partial).
async function indexScanComponents() {
  var comps = indexSched.components, pages = figma.root.children || [], all = [], sets = [], seen = {}, partial = false;
  var pageId = figma.currentPage.id;
  comps.state = "running"; comps.done = 0; comps.total = pages.length;
  for (var pi = 0; pi < pages.length; pi++) {
    await indexWaitIfBusy();
    if (typeof runtimeDisposed !== "undefined" && runtimeDisposed) return;
    var part;
    try { part = await handlers.get_local_components({ fromPage: pi, toPage: pi + 1 }); } catch (error) { partial = true; continue; }
    if (part.partial) partial = true;
    (part.components || []).forEach(function(c) { if (!seen[c.id]) { seen[c.id] = 1; all.push(c); } });
    (part.componentSets || []).forEach(function(c) { if (!seen[c.id]) { seen[c.id] = 1; sets.push(c); } });
    comps.done = pi + 1;
    indexPost({ type: "index-progress", stage: "components", pageId: pageId, silent: false,
      label: "Components: page " + comps.done + "/" + comps.total });
    await yieldToUI(0);
  }
  comps.state = partial ? "partial" : "done";
  var data = { components: all, componentSets: sets, total: all.length + sets.length };
  if (partial) { data.partial = true; data.nextPage = 0; }
  indexPost({ type: "index-components", pageId: pageId, silent: true, data: data });
  indexProgress(null);
}

// Queue a re-scan of one section (the one holding `id`) or of every section; returns at once.
handlers.index_refresh = async function(params) {
  var p = params || {};
  indexSyncSections();
  indexSched.auto = true;
  if (p.id) {
    var node = await figma.getNodeByIdAsync(p.id);
    var section = node && !node.removed ? indexSectionOf(node) : null;
    if (!section || !indexSched.sections.has(section.id)) throw new Error("Node " + p.id + " is not on the active page");
    indexQueueSection(section.id, { front: true });
    return { queued: [section.id], sections: indexSched.sections.size };
  }
  indexQueueAll();
  if (p.components === true) indexSched.componentsWanted = true;
  indexKick();
  return { queued: Array.from(indexSched.sections.keys()), sections: indexSched.sections.size };
};

handlers.index_status = async function() {
  var sched = indexSched, done = 0, scanning = null;
  sched.sections.forEach(function(rec) { if (rec.state === "done") done++; if (rec.state === "scanning") scanning = rec.id; });
  return { pageId: sched.pageId, sections: sched.sections.size, done: done, queued: sched.queue.length,
    scanning: scanning, userBusy: sched.busy, components: sched.components };
};
