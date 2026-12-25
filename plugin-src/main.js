// ─── PLUGIN ENTRY POINT ───────────────────────────────────────────────────────

// The thin loader already owns the UI. Reopening __html__ here would replace
// its iframe with the loader again while it is fetching the full runtime UI.

// Dispose the previous runtime before installing this runtime's subscriptions.
if (figma.ui.onmessage && figma.ui.onmessage.dispose) figma.ui.onmessage.dispose();
var runtimeDisposed = false;

// Restore the saved window size, or the small bar when the user left it minimized.
var COLLAPSED_WINDOW = { width: 220, height: 40 };
async function restoreWindow() {
  try {
    var collapsed = await figma.clientStorage.getAsync("mcp_window_collapsed") === true;
    var saved = await figma.clientStorage.getAsync("mcp_window_size");
    if (runtimeDisposed) return;
    if (collapsed) figma.ui.resize(COLLAPSED_WINDOW.width, COLLAPSED_WINDOW.height);
    else if (saved && saved.width && saved.height) {
      figma.ui.resize(Math.max(260, Math.min(1000, saved.width)), Math.max(200, Math.min(1200, saved.height)));
    } else figma.ui.resize(340, 480);
    figma.ui.postMessage({ type: "window-state", collapsed: collapsed });
  } catch(e) {}
}
restoreWindow();

// ─── UNIQUE SESSION IDENTIFIER (Multi-tab Support) ───────────────────────────
// In Figma, figma.root.id is always "0:0" across all files. To support running
// multiple plugins concurrently across multiple tabs/files, generate and persist
// a unique document session ID in document pluginData.
function getSavedFileKey() {
  if (figma.fileKey) return figma.fileKey;
  try {
    var saved = figma.root.getPluginData("figma_file_key");
    if (saved && saved.length > 0) return saved;
  } catch(e) {}
  return null;
}

function getOrCreateSessionId() {
  var fk = getSavedFileKey();
  if (fk) {
    return fk;
  }
  try {
    var stored = figma.root.getPluginData("mcp_session_id");
    if (stored && stored.length > 0) {
      return stored;
    }
  } catch(e) {}

  var rand = Math.random().toString(36).substring(2, 10);
  var ts = Date.now().toString(36);
  var newId = "doc_" + rand + "_" + ts;
  try {
    figma.root.setPluginData("mcp_session_id", newId);
  } catch(e) {}
  return newId;
}

var currentDocumentId = getOrCreateSessionId();
var currentSessionId = currentDocumentId + ":tab:" + Date.now().toString(36) + "_" + Math.random().toString(36).slice(2, 12);
var currentFileName = figma.root ? figma.root.name : "Untitled";
var currentFileKey = getSavedFileKey();

// Always the full payload: the UI forwards it as runtime capabilities, and missing
// fields would clear the server's runtimeVersion/operations for this session.
function sessionInfo() {
  return {
    type: "session-info",
    sessionId: currentSessionId,
    fileName: currentFileName,
    fileKey: currentFileKey,
    documentId: currentDocumentId,
    runtimeVersion: "{{PLUGIN_VERSION}}",
    protocolVersion: 3,
    operations: Object.keys(handlers)
  };
}

// Broadcast active file / session metadata on startup
try {
  figma.ui.postMessage(sessionInfo());
} catch (e) {}

// Broadcast selection changes live to UI and expand only the selected scope.
var selectionIndexTimer = null;
function onSelectionChange() {
  try {
    var sel = figma.currentPage.selection;
    var summary = [];
    var fullNode = null;
    for (var i = 0; i < Math.min(sel.length, 5); i++) {
      var n = sel[i];
      // If node is an internal instance sub-layer (starts with I...), find its main component instance or top frame
      var mainId = n.id;
      if (mainId.startsWith("I") && mainId.indexOf(";") !== -1) {
        var parts = mainId.split(";");
        mainId = parts[parts.length - 1]; // Use real canonical node id
      }
      summary.push({
        id: n.id,
        mainId: mainId,
        name: n.name,
        type: n.type,
        width: typeof n.width === "number" ? Math.round(n.width) : undefined,
        height: typeof n.height === "number" ? Math.round(n.height) : undefined
      });
    }
    if (sel.length === 1 && typeof nodeToInfo === "function") {
      try { fullNode = nodeToInfo(sel[0]); } catch(e0) {}
    }
    figma.ui.postMessage({
      type: "selection-change",
      count: sel.length,
      pageName: figma.currentPage ? figma.currentPage.name : undefined,
      selection: summary,
      fullNode: fullNode
    });
    if (selectionIndexTimer) clearTimeout(selectionIndexTimer);
    if (sel.length === 1) {
      var selectedId = sel[0].id;
      selectionIndexTimer = setTimeout(function() {
        if (figma.currentPage.selection[0] && figma.currentPage.selection[0].id === selectedId) {
          // Re-selecting an unchanged node needs no rescan.
          var scanKey = selectedId + "@" + nodeRevision;
          if (scanKey === lastSelectionScanKey) return;
          lastSelectionScanKey = scanKey;
          // The section holding the selection is scanned next; before sections exist, scan the node itself.
          if (!indexSched.auto) return;
          var selectedSection = indexSched.sections.size ? indexSectionOf(figma.currentPage.selection[0]) : null;
          if (selectedSection && indexSched.sections.has(selectedSection.id)) {
            if (indexSched.sections.get(selectedSection.id).state !== "done") indexQueueSection(selectedSection.id, { front: true });
          } else {
            handlers.index_scan({ id: selectedId, deferComponents: true, silent: true }).catch(function() { lastSelectionScanKey = null; });
          }
        }
      }, 150);
    }
  } catch (e) {}
}

var lastSelectionScanKey = null;
figma.on("selectionchange", onSelectionChange);

// Broadcast granular document changes to invalidate or incrementally update index cache
var docChangeTimer = null;
var pendingChangedNodeIds = new Set();
var pendingNodeChanges = new Map();
var pendingPatchBaseRevision = null;
var topLevelChangedPending = false;
var componentsChangedPending = false;

function onDocChange(event) {
  if (runtimeDisposed) return;
  var baseRevision = nodeRevision++;
  nodeReadCursors.clear();
  var changes = event && (event.documentChanges || event.nodeChanges);
  if (!changes || !changes.length) {
    variableCache.clear();
    figma.ui.postMessage({ type: "nodes-invalidated", pageId: figma.currentPage.id,
      baseRevision: baseRevision, revision: nodeRevision, ids: [], reset: true });
    return;
  }
  if (pendingPatchBaseRevision === null) pendingPatchBaseRevision = baseRevision;
  var ids = [], paths = {}, topLevelChanged = false, componentsChanged = false;
  changes.forEach(function(change) {
    var id = change.id || (change.node && change.node.id);
    if (!id) return;
    ids.push(id); pendingChangedNodeIds.add(id);
    var ancestor = change.node && !change.node.removed && change.node.parent;
    paths[id] = [];
    while (ancestor && ancestor.type !== "PAGE") {
      paths[id].push(ancestor.id); ancestor = ancestor.parent;
    }
    // The section the change is in: the last ancestor, or the node itself when it is top-level.
    var topId = paths[id].length ? paths[id][paths[id].length - 1] : id;
    if (!change.node || change.node.removed || change.type === "DELETE") {
      if (indexSched.sections.has(id)) topLevelChanged = true;
      indexNoteChange(topId, false);
    } else if (change.type === "CREATE" && !paths[id].length) topLevelChanged = true;
    else indexNoteChange(topId, false);
    var changedType = change.node && change.node.type;
    if ((changedType === "COMPONENT" || changedType === "COMPONENT_SET") && (change.type === "CREATE" || change.type === "DELETE" ||
        !change.properties || change.properties.indexOf("name") !== -1 || change.properties.indexOf("description") !== -1)) componentsChanged = true;
    var previous = pendingNodeChanges.get(id);
    var type = change.type || "PROPERTY_CHANGE";
    var properties = change.properties || ["name", "x", "y", "width", "height", "visible", "characters"];
    if (previous && previous.type === "CREATE" && type !== "DELETE") type = "CREATE";
    pendingNodeChanges.set(id, { id: id, type: type, node: change.node || (previous && previous.node),
      properties: Array.from(new Set((previous && previous.properties || []).concat(properties))) });
    if (type === "CREATE" || properties.indexOf("parent") !== -1) {
      var parent = change.node && !change.node.removed && change.node.parent;
      if (parent && parent.type !== "PAGE") ids.push(parent.id);
    }
  });
  if (topLevelChanged) topLevelChangedPending = true;
  if (componentsChanged) componentsChangedPending = true;
  figma.ui.postMessage({ type: "nodes-invalidated", pageId: figma.currentPage.id,
    baseRevision: baseRevision, revision: nodeRevision, ids: ids, paths: paths, reset: false });
  if (docChangeTimer) clearTimeout(docChangeTimer);
  var page = figma.currentPage;
  docChangeTimer = setTimeout(function() {
    if (figma.currentPage !== page) return;
    var patches = [], rescan = [];
    try {
      withInstanceVisibility(true, function() {
        pendingNodeChanges.forEach(function(change) {
          var node = change.node;
          if (change.type === "DELETE" || (node && node.removed)) {
            patches.push({ kind: "delete", id: change.id });
          } else if (!node) {
            // Unknown events require a scoped snapshot, never guess a deleted node.
            patches.push({ kind: "invalidate", id: change.id });
          } else if (change.type === "CREATE") {
            var opaque = node.type === "INSTANCE";
            var children = !opaque && "children" in node ? node.children : [];
            var info = readNodeRecord(node, children, node.parent && node.parent.type !== "PAGE" ? node.parent.id : null, ["geometry"], opaque);
            if (node.type === "TEXT") info.content = node.characters;
            info.childrenLoaded = !opaque && !children.length;
            try { var createdFill = getFillHex(node); if (createdFill) info.fill = createdFill; } catch (e) {}
            // A new instance's component name and bound variable names need a read; its section re-scans.
            if (node.type === "INSTANCE") rescan.push(node);
            patches.push({ kind: "create", node: info, path: indexAncestorPath(node) });
          } else {
            var values = { indexDetail: "minimal" }, needsRead = false;
            change.properties.forEach(function(key) {
              if (key === "parent") {
                var opaque = node.type === "INSTANCE";
                var children = !opaque && "children" in node ? node.children : [];
                Object.assign(values, readNodeRecord(node, children, node.parent && node.parent.type !== "PAGE" ? node.parent.id : null, ["geometry"], opaque));
                if (node.type === "TEXT") values.content = node.characters;
              }
              else if (key === "characters") values.content = node.characters;
              else if (key === "relativeTransform") copyNodeFields(node, values, ["x", "y", "rotation"]);
              else if (["name", "x", "y", "width", "height", "visible", "rotation", "opacity"].indexOf(key) !== -1) copyNodeFields(node, values, [key]);
              else if (key === "fills") { try { values.fill = getFillHex(node) || null; } catch (e) {} }
              else if (key === "fontSize" && typeof node.fontSize === "number") values.fontSize = node.fontSize;
              else if (key === "fontName") {
                try { var fontName = node.fontName; if (fontName && fontName.family) { values.fontFamily = fontName.family; values.fontWeight = fontName.style; } } catch (e) {}
              }
              // What a patch cannot express (component swap, variable bindings) re-scans the section.
              else if (["boundVariables", "mainComponent", "componentProperties", "fillStyleId", "textStyleId", "overrides"].indexOf(key) !== -1) needsRead = true;
            });
            patches.push({ kind: "update", id: change.id, values: values, path: indexAncestorPath(node) });
            if (needsRead) { patches.push({ kind: "invalidate", id: change.id, path: indexAncestorPath(node) }); rescan.push(node); }
          }
        });
      });
      figma.ui.postMessage({ type: "node-patch", pageId: page.id,
        baseRevision: pendingPatchBaseRevision, revision: nodeRevision, patches: patches });
      rescan.forEach(function(changedNode) {
        var top = changedNode && !changedNode.removed ? indexSectionOf(changedNode) : null;
        if (top) indexNoteChange(top.id, true);
      });
      if (topLevelChangedPending) { topLevelChangedPending = false; indexSyncSections(); }
      if (componentsChangedPending) { componentsChangedPending = false; if (indexSched.auto) { indexSched.componentsWanted = true; indexKick(); } }
    } catch (error) {
      figma.ui.postMessage({ type: "nodes-invalidated", pageId: page.id, revision: nodeRevision, ids: [], reset: true });
    }
    pendingChangedNodeIds.clear();
    pendingNodeChanges.clear();
    pendingPatchBaseRevision = null;
  }, 100);
}

// Listen only to the active page: documentchange requires loading the entire
// file and was making startup expensive even before the index scan began.
var watchedPage = null;
function watchCurrentPage() {
  if (watchedPage && typeof watchedPage.off === "function") {
    watchedPage.off("nodechange", onDocChange);
  }
  watchedPage = figma.currentPage;
  if (watchedPage && typeof watchedPage.on === "function") {
    watchedPage.on("nodechange", onDocChange);
  }
  pendingChangedNodeIds.clear();
  pendingNodeChanges.clear();
  pendingPatchBaseRevision = null;
  nodeReadCursors.clear();
  if (docChangeTimer) clearTimeout(docChangeTimer);
}
function onStyleChange(event) {
  invalidateStyleNameMap();
  onDocChange(event);
}
function onCurrentPageChange() {
  watchCurrentPage();
  onDocChange();
  publishIndex(true).catch(function() {});
}
try {
  watchCurrentPage();
  figma.on("stylechange", onStyleChange);
  figma.on("currentpagechange", onCurrentPageChange);
} catch(e) {}

function disposeRuntime() {
  runtimeDisposed = true;
  figma.off("selectionchange", onSelectionChange);
  figma.off("stylechange", onStyleChange);
  figma.off("currentpagechange", onCurrentPageChange);
  if (watchedPage && typeof watchedPage.off === "function") watchedPage.off("nodechange", onDocChange);
  clearTimeout(selectionIndexTimer);
  clearTimeout(docChangeTimer);
  clearTimeout(startupIndexTimer);
  nodeReadCursors.clear();
  bridgeReplies.clear();
  bridgeReplyChars = 0;
}

async function publishIndex(deferComponents) {
  var scanResult = await handlers.index_scan({ deferComponents: deferComponents });
  // A scan for the previous page must not overwrite the newly active page.
  if (scanResult.pageId !== figma.currentPage.id) return;
  // The page's top-level list is in; its sections now fill in the background.
  indexSyncSections();
}

// Startup indexes the active page and tokens, deferring the file-wide component
// catalogue until a component query or an explicit reindex requests it.
var startupIndexTimer = setTimeout(function() {
  publishIndex(true).catch(function() {});
}, 1800);

// ─── DISPATCHER ───────────────────────────────────────────────────────────────

// Serialize the handler result ONCE, here in the main thread, and ship the
// JSON string to the UI. The UI forwards that string straight into the HTTP /
// WebSocket body, so a big design tree is stringified a single time instead of
// stringify → parse (sanitize) → structured clone → stringify (transport).
// Symbol values (figma.mixed) can't be cloned or serialized — replace them.
function bridgeReplacer(_key, value) {
  return typeof value === "symbol" ? "mixed" : value;
}

function stringifyForBridge(data) {
  if (data === undefined) return "null";
  try {
    var json = JSON.stringify(data, bridgeReplacer);
    return json === undefined ? "null" : json;
  } catch (e) {
    return JSON.stringify({
      error: "Result could not be serialized: " + (e && e.message ? e.message : String(e)),
    });
  }
}

var bridgeReplies = new Map();
var bridgeReplyChars = 0;
var BRIDGE_REPLY_CACHE_CHARS = 8 * 1024 * 1024;
function replySize(reply) {
  return (typeof reply.dataJson === "string" ? reply.dataJson.length : 0) +
    (typeof reply.error === "string" ? reply.error.length : 0);
}
function sendBridgeReply(reply) {
  reply.sessionId = currentSessionId;
  // Large replies (base64 screenshots, big trees) are not cached; a replay of those re-runs the request.
  var size = replySize(reply);
  var previous = bridgeReplies.get(reply.id);
  if (previous) { bridgeReplyChars -= replySize(previous); bridgeReplies.delete(reply.id); }
  if (size < 262144) { bridgeReplies.set(reply.id, reply); bridgeReplyChars += size; }
  // ponytail: replay cache covers recent requests in this runtime (256 entries / 8M chars);
  // durable replay after a plugin restart needs a persisted operation journal.
  while (bridgeReplies.size > 256 || bridgeReplyChars > BRIDGE_REPLY_CACHE_CHARS) {
    var oldest = bridgeReplies.keys().next().value;
    bridgeReplyChars -= replySize(bridgeReplies.get(oldest));
    bridgeReplies.delete(oldest);
  }
  figma.ui.postMessage(reply);
}

async function handlePluginRequest(request) {
  if (!request) return;
  if (runtimeDisposed) {
    // A reload replaced this runtime; answer instead of leaving the agent waiting for the timeout.
    if (request.id && request.operation) figma.ui.postMessage({ id: request.id, operation: request.operation, success: false, error: "Plugin runtime reloaded; retry the request", sessionId: currentSessionId });
    return;
  }
  if (request.id && bridgeReplies.has(request.id)) {
    figma.ui.postMessage(bridgeReplies.get(request.id));
    return;
  }

  if (request.type === "task-sync") {
    var liveTasks = new Set(request.taskIds || []);
    for (var leaseId of frameTasks.keys()) { if (!liveTasks.has(leaseId)) frameTasks.delete(leaseId); }
    return;
  }

  if (request.type === "runtime-ready") {
    figma.ui.postMessage(sessionInfo());
    restoreWindow();
    // A new bridge session: the server marked every section stale, so all are scanned again.
    publishIndex(true).catch(function() {});
    return;
  }

  if (request.type === "EVAL_MAIN_CODE" && typeof request.code === "string") {
    try {
      var runner = new Function("figma", "__html__", request.code);
      runner(figma, __html__);
    } catch (err) {
      console.error("[figma-rust-mcp dynamic] Failed to re-evaluate dynamic runtime:", err);
    }
    return;
  }

  if (request.type === "set-collapsed") {
    try { await figma.clientStorage.setAsync("mcp_window_collapsed", request.collapsed === true); } catch(e) {}
    await restoreWindow();
    return;
  }

  // Handle window resizing from UI drag handle
  if (request.type === "resize") {
    var newW = Math.max(260, Math.min(1000, Math.round(request.width)));
    var newH = Math.max(200, Math.min(1200, Math.round(request.height)));
    try {
      figma.ui.resize(newW, newH);
    } catch(e) {}
    return;
  }

  if (request.type === "save-window-size") {
    var sw = Math.max(260, Math.min(1000, Math.round(request.width)));
    var sh = Math.max(200, Math.min(1200, Math.round(request.height)));
    try {
      figma.clientStorage.setAsync("mcp_window_size", { width: sw, height: sh }).catch(function() {});
    } catch(e) {}
    return;
  }

  // Set and persist Figma File Key
  if (request.type === "set-file-key") {
    try {
      var newFileKey = (request.fileKey || "").trim();
      if (newFileKey) {
        figma.root.setPluginData("figma_file_key", newFileKey);
        currentFileKey = newFileKey;
        figma.ui.postMessage(sessionInfo());
        figma.notify("Figma File Key saved!", { timeout: 1500 });
      }
    } catch(e) {}
    return;
  }

  // Toast notification from UI
  if (request.type === "notify") {
    try {
      if (request.message) {
        figma.notify(request.message, { timeout: request.timeout || 1500, error: request.error || false });
      }
    } catch(e) {}
    return;
  }

  // Zoom to selection when clicked on selection bar
  if (request.type === "zoom-to-selection") {
    try {
      if (figma.currentPage.selection.length > 0) {
        figma.viewport.scrollAndZoomIntoView(figma.currentPage.selection);
        figma.notify("Focused on selection", { timeout: 1000 });
      }
    } catch(e) {}
    return;
  }

  // Export selection image as PNG for UI clipboard/download
  if (request.type === "export-selection-image") {
    try {
      var sel = figma.currentPage.selection;
      if (!sel || sel.length === 0) {
        figma.notify("Please select a layer to capture", { timeout: 1500 });
        return;
      }
      var targetNode = sel[0];
      var scale = clampExportScale(targetNode, request.scale || 2);
      var bytes = await targetNode.exportAsync({
        format: "PNG",
        constraint: { type: "SCALE", value: scale }
      });
      figma.ui.postMessage({
        type: "selection-image-exported",
        nodeId: targetNode.id,
        nodeName: targetNode.name,
        bytes: bytes
      });
    } catch (err) {
      figma.notify("Export failed: " + (err && err.message ? err.message : String(err)), { error: true });
    }
    return;
  }

  if (request.type === "index-resync") {
    try {
      await publishIndex(true);
      // The server may name sections it holds as dirty or stale; they go to the front of the queue.
      if (indexSched.auto) (request.sections || []).forEach(function(sectionId) { indexQueueSection(sectionId, { front: true }); });
    } catch (error) { figma.ui.postMessage({ type: "index-error", error: error.message }); }
    return;
  }

  // Handle manual reindex request from UI
  if (request.type === "manual-reindex") {
    try { indexSched.auto = true; await publishIndex(false); indexQueueAll(); } catch(error) { figma.ui.postMessage({ type: "index-error", error: error.message }); }
    return;
  }

  const { id, operation, params } = request;
  const handler = typeof resolveOperationHandler === "function"
    ? resolveOperationHandler(operation)
    : handlers[operation];

  if (!handler) {
    sendBridgeReply({
      id, operation, success: false,
      error: `Unsupported operation "${operation}" (request ${id}, runtime {{PLUGIN_VERSION}}, protocol 3). See figma_docs { section: "api" } for the operations.`,
    });
    return;
  }

  const startTime = Date.now();
  try {
    var scoped = await validateTaskOperation(operation, params || {});
    var scopedHandler = resolveOperationHandler(scoped.operation);
    var data = await scopedHandler(scoped.params);
    var durationMs = Date.now() - startTime;
    sendBridgeReply({ id: id, operation: operation, success: true, dataJson: stringifyForBridge(data), durationMs: durationMs });
  } catch (err) {
    var durationMs = Date.now() - startTime;
    var errMsg = "[dispatch:" + operation + "] " + (err && err.message ? err.message : String(err));
    // Preserve the bridge failure status and text-only compatibility with older daemons.
    if (err && err.batchOutcome) {
      var outcomeJson = stringifyForBridge(err.batchOutcome);
      // Bound nested reports so a replay can retain the error, not rerun a write.
      if (outcomeJson.length > 160 * 1024) {
        var outcome = Object.assign({}, err.batchOutcome, { truncated: true });
        outcome.failed = Object.assign({}, outcome.failed);
        delete outcome.failed.nested;
        outcomeJson = stringifyForBridge(outcome);
      }
      errMsg = errMsg.slice(0, 64 * 1024) + "\nBatch outcome: " + outcomeJson;
    }
    sendBridgeReply({ id: id, operation: operation, success: false, error: errMsg, durationMs: durationMs });
  }
 }

// Requests run one at a time. A handler that never settles (a Figma API
// promise that never resolves) would otherwise block every later request
// forever; once the bridge has timed it out (get_op_timeout in
// src/bridge/server.rs), move the queue on.
function requestWatchdogMs(request) {
  var op = request && request.operation;
  return op === "screenshot" || op === "scan_design" || op === "export_image" || op === "batch" ? 90000 : 60000;
}

var HUNG_GRACE_MS = 60000;

// The bridge stamps each request with the epoch ms at which it gives up on it. A
// request that waited in this queue (behind a stuck handler's grace period) past
// that moment was already reported as failed to its caller, who may retry, so
// running it now would duplicate it.
function isExpiredRequest(request, now) {
  return !!(request && request.operation && typeof request.deadline === "number" && (now || Date.now()) > request.deadline);
}

var pluginRequestTail = Promise.resolve();
figma.ui.onmessage = function(request) {
  // A hot reload must not wait behind a stuck request: it is the way out of one.
  if (request && request.type === "yield-echo") { onYieldEcho(request.id); return; }
  if (request && request.type === "EVAL_MAIN_CODE") return handlePluginRequest(request);
  // A request waiting in this queue or running keeps the background indexer paused.
  var counted = !!(request && request.operation && !/^index_/.test(request.operation));
  if (counted) indexBusy(1);
  var result = pluginRequestTail.then(function() {
    if (isExpiredRequest(request)) {
      sendBridgeReply({ id: request.id, operation: request.operation, success: false,
        error: "Request expired in the plugin queue after the bridge timed out; it was not run" });
      return;
    }
    return new Promise(function(resolve, reject) {
      var grace;
      // Past the bridge timeout the handler may still be mid-way through Figma API calls, so the
      // next request waits for it to settle; only a handler still silent after the grace period
      // is declared hung and the queue moves on.
      var watchdog = setTimeout(function() {
        console.warn("[figma-rust-mcp] " + (request && request.operation) + " still running after bridge timeout; holding the queue until it settles");
        grace = setTimeout(function() {
          console.warn("[figma-rust-mcp] " + (request && request.operation) + " is hung; continuing queue");
          resolve();
        }, HUNG_GRACE_MS);
      }, requestWatchdogMs(request));
      handlePluginRequest(request).then(
        function(v) { clearTimeout(watchdog); clearTimeout(grace); resolve(v); },
        function(e) { clearTimeout(watchdog); clearTimeout(grace); reject(e); });
    });
  });
  pluginRequestTail = result.catch(function() {});
  if (counted) result.then(function() { indexBusy(-1); }, function() { indexBusy(-1); });
  return result;
};

figma.ui.onmessage.dispose = disposeRuntime;
