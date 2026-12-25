// ─── NEW WRITE OPERATIONS ────────────────────────────────────────────────────

// clone — duplicate a node
var CLONE_KEYS = new Set(["id", "nodeId", "x", "y", "name", "key", "parentId", "insertIndex"]);

handlers.clone = async function(params) {
  assertKnownKeys("clone", params, CLONE_KEYS);
  var node = await findNodeByIdAsync(params.id || params.nodeId);
  if (!node) throw new Error("clone: node not found: " + (params.id || params.nodeId));
  var parent = params.parentId ? await findNodeByIdAsync(params.parentId) : null;
  if (params.parentId && !parent) throw new Error("parentId not found: " + params.parentId);
  var clone = node.clone();
  if (parent || params.insertIndex !== undefined) {
    parent = parent || clone.parent;
    parent.insertChild(params.insertIndex === undefined ? parent.children.length : Math.max(0, Math.min(params.insertIndex, parent.children.length)), clone);
  }
  if (params.x !== undefined) clone.x = params.x;
  if (params.y !== undefined) clone.y = params.y;
  if (params.name) clone.name = params.name;
  // Keys must stay unique: the copy keeps none unless one is given.
  clearKeys(clone);
  if (params.key !== undefined) clone.setPluginData(NODE_KEY_DATA, String(params.key));
  journalCreated(params, clone);
  var info = nodeToInfo(clone);
  info.idMap = cloneIdMap(node, clone);
  return info;
};

function clearKeys(root) {
  var stack = [root];
  while (stack.length) {
    var n = stack.pop();
    try { if (n.getPluginData(NODE_KEY_DATA)) n.setPluginData(NODE_KEY_DATA, ""); } catch (e) {}
    if (n.type !== "INSTANCE" && n.children) for (var i = 0; i < n.children.length; i++) stack.push(n.children[i]);
  }
}

// clone() mirrors the source tree, so walking both in step maps every source id
// to its copy. Instance internals are skipped: their ids derive from the
// instance id ("I<instance>;<path>") and are addressable that way.
var CLONE_ID_MAP_LIMIT = 2000;
function cloneIdMap(source, copy) {
  var map = {}, count = 0, stack = [[source, copy]];
  while (stack.length && count < CLONE_ID_MAP_LIMIT) {
    var pair = stack.pop(), a = pair[0], b = pair[1];
    map[a.id] = b.id;
    count++;
    if (a.type === "INSTANCE" || !a.children || !b.children) continue;
    for (var i = a.children.length - 1; i >= 0; i--) {
      if (b.children[i]) stack.push([a.children[i], b.children[i]]);
    }
  }
  if (stack.length) map._truncated = true;
  return map;
}

// One figma_write script = one undo step. Figma folds plugin edits into a
// single history entry until commitUndo, so without this one Ctrl+Z reverts
// everything the agent drew in the session.
handlers.commit_undo = async function(params) {
  if (typeof figma.commitUndo === "function") figma.commitUndo();
  journalFor(params).length = 0;
  clearLocalTokenLists();
  return { committed: true };
};

// Removes nodes created since the last commit_undo (a failed figma_write).
handlers.rollback = async function(params) {
  return { removed: rollbackJournal(params, 0) };
};

// figma.byKey(key): the one node created with that key, or null.
handlers.find_by_key = async function(params) {
  if (!params || !params.key) throw new Error("byKey: key is required");
  var scope = params.parentId ? await findNodeByIdAsync(params.parentId) : figma.currentPage;
  if (!scope) throw new Error("parentId not found: " + params.parentId);
  var key = String(params.key);
  // Figma's own index of plugin data; testing every node froze a big page for seconds.
  var keyed = typeof scope.findAllWithCriteria === "function"
    ? scope.findAllWithCriteria({ pluginData: { keys: [NODE_KEY_DATA] } }) : scope.findAll(function() { return true; });
  var found = keyed.filter(function(n) { try { return n.getPluginData(NODE_KEY_DATA) === key; } catch (e) { return false; } });
  if (found.length > 1) throw new Error("byKey: " + found.length + " nodes share key \"" + key + "\": " + found.map(function(n) { return n.id; }).join(", ") + ". Pass parentId to narrow it.");
  return found.length ? nodeToInfo(found[0]) : null;
};

// detach: turn an instance into a plain frame so its layers can be edited freely.
handlers.detach = async function(params) {
  assertKnownKeys("detach", params, new Set(["id", "nodeId"]));
  var node = await findNodeByIdAsync(params.id || params.nodeId);
  if (!node || node.type !== "INSTANCE") throw new Error("detach: " + (params.id || params.nodeId) + " is not an instance");
  return nodeToInfo(node.detachInstance());
};

// render: build a whole tree in one call. Each node is a create() spec plus
// optional children; `key` names a node so the result maps keys to ids.
var RENDER_DEPTH_LIMIT = 32, RENDER_NODE_LIMIT = 500;
handlers.render = async function(params) {
  assertKnownKeys("render", params, new Set(["tree", "parentId", "insertIndex"]));
  if (!params.tree || typeof params.tree !== "object") throw new Error("render: tree is required");
  var count = 0, ids = {}, breathe = uiSlicer();
  async function build(spec, parentId, insertIndex, depth) {
    if (depth > RENDER_DEPTH_LIMIT) throw new Error("render: tree deeper than " + RENDER_DEPTH_LIMIT);
    if (++count > RENDER_NODE_LIMIT) throw new Error("render: more than " + RENDER_NODE_LIMIT + " nodes; split the tree");
    var children = spec.children || [];
    if (!Array.isArray(children)) throw new Error("render: children must be an array");
    var createParams = Object.assign({}, spec);
    delete createParams.children;
    if (parentId) createParams.parentId = parentId;
    if (insertIndex !== undefined) createParams.insertIndex = insertIndex;
    createParams._taskId = params._taskId;
    await breathe();
    var info = await handlers.create(createParams);
    if (spec.key !== undefined) {
      if (ids[spec.key]) throw new Error("render: duplicate key \"" + spec.key + "\"");
      ids[spec.key] = info.id;
    }
    for (var i = 0; i < children.length; i++) await build(children[i], info.id, undefined, depth + 1);
    return info;
  }
  var mark = journalFor(params).length;
  try {
    var root = await build(params.tree, params.parentId, params.insertIndex, 0);
  } catch (e) {
    rollbackJournal(params, mark);
    throw e;
  }
  // Children were journaled one by one; removing the root removes them all.
  journalFor(params).length = mark;
  journalCreated(params, await findNodeByIdAsync(root.id));
  return { root: nodeToInfo(await findNodeByIdAsync(root.id)), ids: ids };
};

handlers.list_available_fonts = async function(params) {
  var q = (params && (params.query || params.family) || "").toLowerCase();
  var fonts = await figma.listAvailableFontsAsync();
  var families = {};
  for (var i = 0; i < fonts.length; i++) {
    var f = fonts[i].fontName;
    if (q && f.family.toLowerCase().indexOf(q) === -1) continue;
    (families[f.family] = families[f.family] || []).push(f.style);
  }
  var limit = (params && params.limit) || 50;
  return Object.keys(families).slice(0, limit).map(function(family) { return { family: family, styles: families[family] }; });
};

// Unlike ensureFontLoaded this never falls back: it tells the caller whether
// the exact font is usable before it edits text in that font.
handlers.load_font = async function(params) {
  if (!params || !params.family) throw new Error("family is required");
  var style = params.style || "Regular";
  try {
    await figma.loadFontAsync({ family: params.family, style: style });
    return { family: params.family, style: style, loaded: true };
  } catch (e) {
    throw new Error("Font \"" + params.family + " " + style + "\" is not available in this Figma session. " +
      "Call figma.listAvailableFonts({ query }) to see installed families.");
  }
};

// group — group selected or specified nodes
handlers.group = async function(params) {
  var nodeIds = params.nodeIds || [];
  var nodes = [];
  for (var i = 0; i < nodeIds.length; i++) {
    var n = await findNodeByIdAsync(nodeIds[i]);
    if (n) nodes.push(n);
  }
  if (nodes.length < 1) throw new Error("Need at least 1 node to group");
  var parent = nodes[0].parent || figma.currentPage;
  var group = figma.group(nodes, parent);
  if (params.name) group.name = params.name;
  return nodeToInfo(group);
};

// ungroup — ungroup a group node
handlers.ungroup = async function(params) {
  var node = await resolveNode(params);
  if (!node) throw new Error("Node not found for ungrouping");
  if (node.removed) throw new Error("Node was already deleted");
  if (node.type !== "GROUP" && node.type !== "FRAME") throw new Error("Node must be GROUP or FRAME to ungroup");
  if (!node.children || node.children.length === 0) {
    node.remove();
    return { ungrouped: [] };
  }
  var children = [];
  var parent = node.parent || figma.currentPage;
  if (parent.removed) parent = figma.currentPage;
  var nodeChildren = [].concat(node.children);
  for (var i = 0; i < nodeChildren.length; i++) {
    parent.appendChild(nodeChildren[i]);
    children.push(nodeToInfo(nodeChildren[i]));
  }
  node.remove();
  return { ungrouped: children };
};

// flatten — flatten a node (merge vectors)
handlers.flatten = async function(params) {
  var node = await resolveNode(params);
  if (!node) throw new Error("Node not found for flatten");
  var flat = figma.flatten([node]);
  return nodeToInfo(flat);
};

// resize — resize a node with constraints
handlers.resize = async function(params) {
  assertKnownKeys("resize", params, new Set(["id", "nodeId", "width", "height"]));
  var node = await findNodeByIdAsync(params.id || params.nodeId);
  if (!node) throw new Error("Node not found for resize");
  if (!("resize" in node)) throw new Error("Node type does not support resize");
  var w = params.width !== undefined ? params.width : node.width;
  var h = params.height !== undefined ? params.height : node.height;
  node.resize(w, h);
  return nodeToInfo(node);
};

// set_selection — programmatically select nodes
handlers.set_selection = async function(params) {
  var nodeIds = params.nodeIds || [];
  var nodes = [];
  for (var i = 0; i < nodeIds.length; i++) {
    var n = await findNodeByIdAsync(nodeIds[i]);
    if (n) nodes.push(n);
  }
  // BUG-08: nodes may belong to a different page than currentPage.
  // Find the page of the first node and switch to it before setting selection.
  if (nodes.length > 0) {
    var targetPage = null;
    var candidate = nodes[0];
    while (candidate && candidate.type !== "PAGE") candidate = candidate.parent;
    if (candidate && candidate.type === "PAGE" && candidate !== figma.currentPage) {
      await figma.setCurrentPageAsync(candidate);
    }
  }
  figma.currentPage.selection = nodes;
  return { selected: nodes.map(nodeToInfo) };
};

handlers.setSelection = handlers.set_selection;

// Keep only bounded, useful references in a failed-batch report. A failed
// operation's inputs are candidates, not confirmed changes.
var BATCH_REPORT_ID_LIMIT = 20;
function batchNodeIds(values) {
  var ids = [];
  for (var i = 0; i < values.length && ids.length < BATCH_REPORT_ID_LIMIT; i++) {
    var v = values[i];
    if (typeof v === "string" && v.length > 0 && v.length <= 128 && ids.indexOf(v) === -1) ids.push(v);
  }
  return ids;
}

function batchResultIds(result) {
  if (!result || typeof result !== "object" || Array.isArray(result)) return [];
  return batchNodeIds([result.id, result.childId, result.childId && result.parentId, result.root && result.root.id].concat(
    Array.isArray(result.deleted) ? result.deleted.slice(0, BATCH_REPORT_ID_LIMIT) : [],
    Array.isArray(result.ungrouped) ? result.ungrouped.slice(0, BATCH_REPORT_ID_LIMIT).map(function(n) { return n && n.id; }) : []));
}

// A successful batch returns the operation results in order. A failure stops
// later operations and removes what the batch created. Changes to or deletions
// of existing nodes may remain, including work inside the failing operation.
handlers.batch = async function(params) {
  var operations = Array.isArray(params) ? params : (params.operations || []);
  if (!Array.isArray(operations) || !operations.length) throw new Error("Pass a non-empty operations array");
  if (operations.length > 50) throw new Error("Max 50 operations per batch");
  var mark = journalFor(params).length;
  var results = [], completed = [], breathe = uiSlicer();
  for (var i = 0; i < operations.length; i++) {
    var op = operations[i] || {};
    var operation = typeof op.operation === "string" ? op.operation : "";
    var args = op.params || {};
    try {
      var handler = typeof resolveOperationHandler === "function" ? resolveOperationHandler(operation) : handlers[operation];
      if (!handler) throw new Error("unknown operation");
      await breathe();
      var result = await handler(Object.assign({}, args, { _taskId: params._taskId }));
      results.push(result);
      completed.push({ index: i, operation: operation.slice(0, 128), reportedIds: batchResultIds(result) });
    } catch (e) {
      var removed = 0, rollbackUnconfirmed = false;
      try { removed = rollbackJournal(params, mark); } catch (_) { rollbackUnconfirmed = true; }
      var error = new Error("batch op " + i + " (" + operation.slice(0, 128) + ") failed: " + (e && e.message ? e.message : String(e)) +
        (removed ? " — removed the " + removed + " node(s) this batch had created" : "") +
        (rollbackUnconfirmed ? " — cleanup could not be confirmed" : "") +
        ". Existing changes may remain. Inspect the canvas before retrying; don't rerun the whole batch.");
      var failed = { index: i, operation: operation.slice(0, 128), candidateIds: batchNodeIds(
        [args.id, args.nodeId, args.targetId, args.parentId, args.childId].concat(
          Array.isArray(args.ids) ? args.ids.slice(0, BATCH_REPORT_ID_LIMIT) : [],
          Array.isArray(args.nodeIds) ? args.nodeIds.slice(0, BATCH_REPORT_ID_LIMIT) : [])) };
      if (e && e.batchOutcome) {
        // A nested failure can retain writes too; keep useful immediate context,
        // not a second full copy of the potentially deep report.
        var nested = e.batchOutcome;
        failed.nested = {
          failedIndex: nested.failed.index,
          failedOperation: nested.failed.operation,
          reportedIds: batchNodeIds([].concat.apply([], nested.completed.map(function(step) { return step.reportedIds; }))),
          removedCreatedCount: nested.removedCreatedCount,
          skippedCount: nested.skippedCount
        };
      }
      error.batchOutcome = {
        status: "partial_or_unknown",
        completed: completed,
        failed: failed,
        removedCreatedCount: removed,
        skippedCount: operations.length - i - 1
      };
      if (rollbackUnconfirmed) error.batchOutcome.rollbackUnconfirmed = true;
      throw error;
    }
  }
  return results;
};

// ── Prototyping ───────────────────────────────────────────────────────────────
// Accepts Figma's own actions and the short form { type: "NAVIGATE", destinationId, transition }.
var NODE_NAVIGATIONS = ["NAVIGATE", "SWAP", "OVERLAY", "SCROLL_TO", "CHANGE_TO"];
async function prototypeAction(action) {
  if (!action || !action.type) throw new Error("setReactions: every action needs a type (" + NODE_NAVIGATIONS.join(", ") + ", BACK, CLOSE, URL)");
  if (NODE_NAVIGATIONS.indexOf(action.type) !== -1) action = Object.assign({}, action, { type: "NODE", navigation: action.type });
  if (action.type !== "NODE") return action;
  if (!action.destinationId || !(await findNodeByIdAsync(action.destinationId))) {
    throw new Error("setReactions: destinationId not found: " + action.destinationId);
  }
  return Object.assign({ navigation: "NAVIGATE", transition: null, preserveScrollPosition: false }, action);
}

async function reactionNode(op, params) {
  var id = params.id || params.nodeId;
  if (!id) throw new Error(op + ": id is required");
  var node = await findNodeByIdAsync(id);
  if (!node) throw new Error(op + ": node not found: " + id);
  if (!("reactions" in node)) throw new Error(op + ": " + node.type + " \"" + node.name + "\" does not support prototype interactions");
  return node;
}

async function writeReactions(node, reactions) {
  if (typeof node.setReactionsAsync === "function") await node.setReactionsAsync(reactions);
  else node.reactions = reactions;
  return { id: node.id, name: node.name, reactions: node.reactions };
}

// setReactions replaces every interaction of the node.
handlers.setReactions = async function(params) {
  assertKnownKeys("setReactions", params, new Set(["id", "nodeId", "reactions"]));
  var node = await reactionNode("setReactions", params);
  if (!Array.isArray(params.reactions)) throw new Error("setReactions: reactions must be an array");
  var reactions = [];
  for (var i = 0; i < params.reactions.length; i++) {
    var spec = params.reactions[i] || {}, actions = spec.actions || (spec.action ? [spec.action] : []);
    if (!spec.trigger || !spec.trigger.type) throw new Error("setReactions: every reaction needs a trigger, e.g. { type: \"ON_CLICK\" }");
    if (!actions.length) throw new Error("setReactions: every reaction needs actions");
    var built = [];
    for (var j = 0; j < actions.length; j++) built.push(await prototypeAction(actions[j]));
    reactions.push({ trigger: spec.trigger, actions: built });
  }
  return writeReactions(node, reactions);
};

handlers.getReactions = async function(params) {
  var node = await reactionNode("getReactions", params);
  return { id: node.id, name: node.name, reactions: node.reactions };
};

handlers.removeReactions = async function(params) {
  return writeReactions(await reactionNode("removeReactions", params), []);
};

handlers.setScrollBehavior = async function(params) {
  assertKnownKeys("setScrollBehavior", params, new Set(["id", "nodeId", "overflowDirection", "clipsContent"]));
  var id = params.id || params.nodeId, node = id ? await findNodeByIdAsync(id) : null;
  if (!node) throw new Error("setScrollBehavior: node not found: " + id);
  if (!("overflowDirection" in node)) throw new Error("setScrollBehavior: " + node.type + " \"" + node.name + "\" cannot scroll; use a frame");
  if (params.overflowDirection !== undefined) {
    if (["NONE", "HORIZONTAL", "VERTICAL", "BOTH"].indexOf(params.overflowDirection) === -1) {
      throw new Error("setScrollBehavior: overflowDirection must be NONE, HORIZONTAL, VERTICAL or BOTH");
    }
    node.overflowDirection = params.overflowDirection;
  }
  if (params.clipsContent !== undefined) node.clipsContent = params.clipsContent;
  return { id: node.id, name: node.name, overflowDirection: node.overflowDirection, clipsContent: node.clipsContent };
};
