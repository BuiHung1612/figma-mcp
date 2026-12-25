// ─── READ HANDLERS ────────────────────────────────────────────────────────────

// Node budget for the tree walkers: maxDepth alone doesn't stop a wide frame
// from producing tens of MB, which then hits the bridge op timeout and floods
// the model's context. Callers can raise/lower it with `maxNodes`, and
// `absolute: true` forces absoluteBoundingBox on every node.
var DEFAULT_NODE_BUDGET = 3000;

var styleNameMapTask = null;
function invalidateStyleNameMap() { styleNameMapTask = null; }

async function getStyleNameMapAsync() {
  if (styleNameMapTask) return styleNameMapTask;
  var failed = false;
  var task = Promise.all(["Paint", "Text", "Effect", "Grid"].map(async function(kind) {
    try {
      var getter = figma["getLocal" + kind + "StylesAsync"];
      return typeof getter === "function" ? await getter.call(figma) : [];
    } catch(e) { failed = true; return []; }
  })).then(function(groups) {
    var map = {};
    groups.forEach(function(styles) { styles.forEach(function(style) { if (style) map[style.id] = style.name; }); });
    // Failed reads stay retryable; an older in-flight read cannot restore an invalidated cache.
    if (failed && styleNameMapTask === task) styleNameMapTask = null;
    return map;
  });
  styleNameMapTask = task;
  return task;
}

async function makeWalkStateAsync(params) {
  var p = params || {};
  var budget = (p.maxNodes !== undefined && Number(p.maxNodes) > 0) ? Number(p.maxNodes) : DEFAULT_NODE_BUDGET;
  // Full detail is intended for faithful reconstruction. Keep fractional
  // geometry unless the caller explicitly requests compact/rounded output.
  var precise = p.precision === "exact" || p.detail === "full" || p.detail === undefined;
  var varMap = null;
  try {
    if (typeof buildVariableResolverMapAsync === "function") {
      varMap = await buildVariableResolverMapAsync();
    }
  } catch(e) {}
  var styleMap = await getStyleNameMapAsync();
  return { remaining: budget, budget: budget, truncated: false, expandInstances: p.expandInstances === true,
    absolute: p.absolute === true, precise: precise, variableMap: varMap, styleMap: styleMap };
}

function walkStateMeta(walkState) {
  if (!walkState) return {};
  var meta = { nodeCount: walkState.budget - walkState.remaining, nodeBudget: walkState.budget };
  if (walkState.truncated) {
    meta.nodesTruncated = true;
    meta.truncatedHint = "Node budget reached — subtrees past it are summarized. Re-read a specific child id, or raise maxNodes.";
  }
  return meta;
}

// get_selection — returns full design data for current selection (or specified node)
handlers.get_selection = async function(params) {
  var id = params ? params.id : null;
  var nodeName = params ? params.name : null;
  var nodes;
  if (id) {
    nodes = [await findNodeByIdAsync(id)].filter(Boolean);
  } else if (nodeName) {
    nodes = [await findNodeByName(nodeName)].filter(Boolean);
  } else {
    nodes = [].concat(figma.currentPage.selection);
  }

  if (!nodes.length) return { nodes: [], message: "Nothing selected" };

  var maxDepth = (params && params.depth !== undefined) ? (params.depth === "full" ? 50 : Number(params.depth)) : 15;
  var detailLevel = (params && params.detail) || "full";
  var filterInvisible = !(params && params.includeHidden === true);
  var tokenCollector = (detailLevel !== "minimal") ? { colors: new Set(), fonts: new Set(), sizes: new Set() } : null;
  var instanceCollector = (detailLevel !== "minimal") ? [] : null;
  var walkState = await makeWalkStateAsync(params);
  var trees = withInstanceVisibility(!filterInvisible, function() {
    return nodes.map(function(n) { return extractDesignTree(n, 0, maxDepth, detailLevel, filterInvisible, tokenCollector, instanceCollector, walkState); });
  });
  // mainComponent is async-only under documentAccess: dynamic-page — resolve
  // every collected INSTANCE after the (synchronous) tree walk.
  await resolvePendingVariablesAsync(walkState);
  var instanceInfo = await resolveInstanceComponents(instanceCollector);
  return {
    nodes: trees,
    meta: walkStateMeta(walkState),
    instances: instanceInfo.truncated
      ? { resolved: instanceInfo.resolved, truncated: true, hint: "Too many instances to resolve — narrow the node or lower depth for full component references." }
      : undefined,
    tokens: tokenCollector ? {
      colors: Array.from(tokenCollector.colors),
      fonts: Array.from(tokenCollector.fonts),
      sizes: Array.from(tokenCollector.sizes).sort(function(a, b) { return a - b; }),
    } : null,
  };
};

// get_design — full node tree with configurable depth
// depth: number (default 10) or "full" for unlimited
handlers.get_design = async function(params) {
  var p = params || {};
  var id = p.id, name = p.name;
  var depthParam = p.depth !== undefined ? p.depth : 10;
  var detailLevel = p.detail || "full"; // "minimal" | "compact" | "full"
  var filterInvisible = !(p.includeHidden === true);

  var root;
  if (id)   root = await findNodeByIdAsync(id);
  else if (name) root = await findNodeByName(name);
  else      root = figma.currentPage;

  if (!root) throw new Error("Node not found: id=" + (id || "none") + " name=" + (name || "none"));

  var maxDepth = (depthParam === "full") ? 50 : Number(depthParam);
  if (isNaN(maxDepth) || maxDepth < 1) maxDepth = 10;

  try {
    var tokenCollector = (detailLevel !== "minimal") ? { colors: new Set(), fonts: new Set(), sizes: new Set() } : null;
    var instanceCollector = (detailLevel !== "minimal") ? [] : null;
    var walkState = await makeWalkStateAsync(p);
    var tree = withInstanceVisibility(!filterInvisible, function() {
      return extractDesignTree(root, 0, maxDepth, detailLevel, filterInvisible, tokenCollector, instanceCollector, walkState);
    });
    await resolvePendingVariablesAsync(walkState);
    var instanceInfo = await resolveInstanceComponents(instanceCollector);

    // SVG inlining: opt-in via inlineIcons/inlineSvg to avoid multi-second freezes on large designs
    var inlineIcons = (p.inlineIcons === true || p.inlineSvg === true);
    var iconCount = 0;
    var iconNodesFound = 0;
    if (inlineIcons && detailLevel === "full" && tree) {
      var iconNodes = [];
      var INLINE_ICON_CAP = 10;
      function collectIcons(node) {
        if (!node) return;
        if (node.isIcon && node.id) {
          iconNodesFound++;
          if (iconNodes.length < INLINE_ICON_CAP) iconNodes.push(node);
        }
        if (node.children) {
          for (var i = 0; i < node.children.length; i++) collectIcons(node.children[i]);
        }
      }
      collectIcons(tree);

      if (iconNodes.length > 0) {
        var exportPromises = iconNodes.map(async function(node) {
          try {
            var figNode = await findNodeByIdAsync(node.id);
            if (figNode) {
              var svg = await exportNodeSvg(figNode);
              if (svg && svg.length < 5000) {
                node.svgMarkup = svg;
                delete node.iconHint;
                iconCount++;
              }
            }
          } catch(e) {}
        });
        await Promise.all(exportPromises);
      }
    }

    var tokens = tokenCollector ? {
      colors: Array.from(tokenCollector.colors),
      fonts: Array.from(tokenCollector.fonts),
      sizes: Array.from(tokenCollector.sizes).sort(function(a, b) { return a - b; }),
    } : undefined;

    var meta = { maxDepth: maxDepth, detail: detailLevel, nodeType: root.type };
    Object.assign(meta, walkStateMeta(walkState));
    if (inlineIcons && detailLevel === "full") {
      meta.inlinedIcons = iconCount;
      if (iconNodesFound > iconCount) {
        meta.inlineIconsTruncated = true;
        meta.iconsFound = iconNodesFound;
      }
    }
    if (instanceInfo.resolved) meta.resolvedInstances = instanceInfo.resolved;
    if (instanceInfo.truncated) meta.instancesTruncated = true;
    return { tree: tree, tokens: tokens, meta: meta };
  } catch(e) {
    throw new Error("[get_design] " + e.message + " nodeType=" + root.type + " id=" + root.id);
  }
};

// scan_design — progressive scan for large/complex designs
// Returns a structured summary: sections, all text content, all colors, component list, image nodes
// Works on any size file without token overflow
handlers.scan_design = async function(params) {
  var p = params || {};
  var id = p.id, name = p.name;
  var root;
  if (id) root = await findNodeByIdAsync(id);
  else if (name) root = await findNodeByName(name);
  else root = figma.currentPage;
  if (!root) throw new Error("Node not found");

  // Output caps — every capped list reports its real total plus a truncated
  // flag, so a caller can tell "that's all of it" from "that's the first N".
  var SCAN_LIMITS = { text: 500, images: 50, icons: 50, components: 50, colors: 30, fonts: 30 };
  var maxNodes = (p.maxNodes !== undefined && Number(p.maxNodes) > 0) ? Number(p.maxNodes) : 50000;
  var precise = p.precision === "exact" || p.precision === "full" || p.precision === undefined;
  var numberValue = function(value) { return precise ? value : Math.round(value); };

  var summary = {
    rootId: root.id,
    rootName: root.name,
    rootType: root.type,
    width: numberValue(root.width),
    height: numberValue(root.height),
    totalNodes: 0,
    sections: [],      // top-level children with their text content
    allText: [],       // every text node: id, content, font, color, position
    allColors: {},     // color → count (usage frequency)
    allFonts: {},      // "Inter/Bold/16px" → count
    images: [],        // nodes with image fills
    icons: [],         // likely icon nodes
    components: [],    // component instances with names
  };

  // Real counts across the whole subtree, independent of the output caps above.
  var totals = { textNodes: 0, imageNodes: 0, iconNodes: 0, instances: 0 };
  var scanIncludeHidden = !!(p.includeHidden);
  var instanceEntries = [];
  var nodeBudgetHit = false;
  // A summary scan exists to collect text/icons/images, which mostly live inside
  // instances — so expand by default; callers opt out with expandInstances:false.
  var expand = p.expandInstances !== false;
  var opaqueInstances = 0;

  // section = the top-level child whose subtree we are inside (null at the root)
  // Visited by walkTreeSliced (hidden nodes already skipped there).
  function walkCount(node, section) {
    if (summary.totalNodes >= maxNodes) { nodeBudgetHit = true; return "stop"; }
    summary.totalNodes++;

    // Collect text
    if (node.type === "TEXT") {
      totals.textNodes++;
      var textInfo = {
        id: node.id, name: node.name,
        x: numberValue(node.x), y: numberValue(node.y),
        width: numberValue(node.width), height: numberValue(node.height),
      };
      var textStyle = resolveTextStyle(node, { segments: false });
      if (textStyle) {
        textInfo.content = textStyle.content;
        textInfo.fill = textStyle.fill || null;
        textInfo.fontSize = textStyle.fontSize !== undefined ? textStyle.fontSize : null;
        textInfo.fontFamily = textStyle.fontFamily || null;
        textInfo.fontWeight = textStyle.fontWeight || null;
        if (textStyle.mixed) {
          textInfo.mixedStyles = true;
          if (textStyle.segments) textInfo.segments = textStyle.segments;
        }
      }
      if (summary.allText.length < SCAN_LIMITS.text) summary.allText.push(textInfo);

      // Section text preview — collected here instead of re-walking the subtree
      if (section && textInfo.content && textInfo.content.trim()) {
        if (!section.textContent) section.textContent = [];
        if (section.textContent.length < 20) section.textContent.push(textInfo.content.trim().substring(0, 60));
        else section.textContentTruncated = true;
      }

      // Count font usage
      var fontRuns = textInfo.segments || [textInfo];
      var nodeFonts = new Set();
      fontRuns.forEach(function(run) {
        if (run.fontFamily && run.fontWeight && typeof run.fontSize === "number") {
          nodeFonts.add(run.fontFamily + "/" + run.fontWeight + "/" + run.fontSize + "px");
        }
      });
      nodeFonts.forEach(function(fontKey) { summary.allFonts[fontKey] = (summary.allFonts[fontKey] || 0) + 1; });
    }

    // Collect colors
    try {
      var hex = getFillHex(node);
      if (hex) summary.allColors[hex] = (summary.allColors[hex] || 0) + 1;
    } catch(e) {}
    try {
      var strokeHex = getStrokeHex(node);
      if (strokeHex) summary.allColors[strokeHex] = (summary.allColors[strokeHex] || 0) + 1;
    } catch(e) {}

    // Collect images
    if (hasImageFill(node)) {
      totals.imageNodes++;
      if (section) section.imageCount++;
      if (summary.images.length < SCAN_LIMITS.images) {
        summary.images.push({
          id: node.id, name: node.name,
          x: numberValue(node.x), y: numberValue(node.y),
          width: numberValue(node.width), height: numberValue(node.height),
        });
      }
    }

    // Collect icons
    if (isLikelyIcon(node)) {
      totals.iconNodes++;
      if (section) section.iconCount++;
      if (summary.icons.length < SCAN_LIMITS.icons) {
        summary.icons.push({ id: node.id, name: node.name, width: numberValue(node.width), height: numberValue(node.height) });
      }
    }

    // Collect component instances — mainComponent resolved after the walk
    // (async-only under documentAccess: dynamic-page).
    if (node.type === "INSTANCE") {
      totals.instances++;
      if (summary.components.length < SCAN_LIMITS.components) {
        var compEntry = {
          id: node.id, name: node.name,
          componentName: null, componentId: null,
          width: numberValue(node.width), height: numberValue(node.height),
        };
        summary.components.push(compEntry);
        instanceEntries.push({ info: compEntry, node: node });
      }
    }

    if (node.type === "INSTANCE" && !expand) {
      if ("children" in node && node.children.length) opaqueInstances++;
      return "skip";
    }
  }

  // Build each section when its top-level child is reached so the walk can
  // attribute icons/images/text to the top-level child they live under.
  var rootChildren = withInstanceVisibility(scanIncludeHidden, function() {
    return root.type === "INSTANCE" && !expand ? [] : ("children" in root ? root.children : []);
  });
  if (Array.isArray(rootChildren) && "children" in root) {
    summary.totalNodes++;  // the root itself
    await walkTreeSliced(rootChildren, scanIncludeHidden, function(child, section) {
      if (section) return walkCount(child, section);
      if (summary.totalNodes >= maxNodes) { nodeBudgetHit = true; return "stop"; }
      section = {
        id: child.id, name: child.name, type: child.type,
        x: numberValue(child.x), y: numberValue(child.y),
        width: numberValue(child.width), height: numberValue(child.height),
        childCount: ("children" in child && Array.isArray(child.children)) ? child.children.length : 0,
        iconCount: 0,
        imageCount: 0,
      };
      summary.sections.push(section);
      var r = walkCount(child, section);
      return r === undefined ? section : r;
    }, null);
  } else {
    await walkTreeSliced([root], scanIncludeHidden, walkCount, null);
  }

  await resolveInstanceComponents(instanceEntries);

  // Sort colors by usage
  var colorEntries = Object.keys(summary.allColors).map(function(k) { return { color: k, count: summary.allColors[k] }; });
  colorEntries.sort(function(a, b) { return b.count - a.count; });
  summary.allColors = colorEntries.slice(0, SCAN_LIMITS.colors);

  // Sort fonts by usage, cap at 30 (same as allColors)
  var fontEntries = Object.keys(summary.allFonts).map(function(k) { return { font: k, count: summary.allFonts[k] }; });
  fontEntries.sort(function(a, b) { return b.count - a.count; });
  summary.allFonts = fontEntries.slice(0, SCAN_LIMITS.fonts);

  summary.totals = {
    textNodes: totals.textNodes,
    imageNodes: totals.imageNodes,
    iconNodes: totals.iconNodes,
    instances: totals.instances,
    opaqueInstances: opaqueInstances,
    uniqueColors: colorEntries.length,
    uniqueFonts: fontEntries.length,
  };

  var truncated = {};
  if (totals.textNodes > summary.allText.length)    truncated.allText = true;
  if (totals.imageNodes > summary.images.length)    truncated.images = true;
  if (totals.iconNodes > summary.icons.length)      truncated.icons = true;
  if (totals.instances > summary.components.length) truncated.components = true;
  if (colorEntries.length > summary.allColors.length) truncated.allColors = true;
  if (fontEntries.length > summary.allFonts.length)  truncated.allFonts = true;
  if (nodeBudgetHit) truncated.nodes = true;
  if (opaqueInstances) truncated.instances = true;
  if (Object.keys(truncated).length) {
    summary.truncated = truncated;
    summary.truncatedHint = "Lists above are capped — compare with `totals` and re-scan a specific section id for the rest.";
  }
  summary.complete = Object.keys(truncated).length === 0;
  summary.precision = precise ? "exact" : "rounded";
  summary.warnings = [];
  if (opaqueInstances) summary.warnings.push(opaqueInstances + " instances were not expanded, so their text/icons/images are missing; re-scan without expandInstances:false.");
  if (!summary.complete) summary.warnings.push("Scan output is capped or hit maxNodes; use totals and re-scan sections for complete data.");

  return summary;
};

// search_nodes — find nodes by properties (color, type, font, name pattern)
handlers.search_nodes = async function(params) {
  var p = params || {};
  var results = [];
  var maxResults = p.limit || 50;

  // Search criteria
  var criteria = {
    type: p.type || null,               // "TEXT", "FRAME", "RECTANGLE", etc.
    namePattern: p.namePattern || null,  // wildcard pattern: "*header*"
    query: p.query ? String(p.query).toLowerCase() : null, // substring of name or TEXT content
    fill: p.fill || null,               // hex color: "#FF0000"
    fontFamily: p.fontFamily || null,    // "Inter"
    fontWeight: p.fontWeight || null,    // "Bold"
    fontSize: p.fontSize || null,        // 14
    text: p.text || null,               // exact or partial TEXT content match
    hasImage: p.hasImage || false,       // true = nodes with image fills
    hasIcon: p.hasIcon || false,         // true = likely icon nodes
    includeHidden: p.includeHidden || false, // false = skip visible:false nodes (default)
    minWidth: p.minWidth || null,
    maxWidth: p.maxWidth || null,
    minHeight: p.minHeight || null,
    maxHeight: p.maxHeight || null,
  };

  // Convert wildcard pattern to simple matcher
  function matchName(name, pattern) {
    if (!pattern) return true;
    var parts = pattern.toLowerCase().split("*");
    var str = name.toLowerCase();
    var pos = 0;
    for (var i = 0; i < parts.length; i++) {
      if (parts[i] === "") continue;
      var idx = str.indexOf(parts[i], pos);
      if (idx === -1) return false;
      pos = idx + parts[i].length;
    }
    return true;
  }

  function matchNode(node) {
    if (criteria.type && node.type !== criteria.type) return false;
    if (criteria.namePattern && !matchName(node.name, criteria.namePattern)) return false;
    if (criteria.query && node.name.toLowerCase().indexOf(criteria.query) === -1 &&
        !(node.type === "TEXT" && String(node.characters).toLowerCase().indexOf(criteria.query) !== -1)) return false;
    if (criteria.fill) {
      var nodeFill = getFillHex(node);
      if (!nodeFill || nodeFill.toLowerCase() !== criteria.fill.toLowerCase()) return false;
    }
    // BUG-16: text filter only applies to TEXT nodes; non-TEXT nodes are excluded when text is set
    if (criteria.text && node.type !== "TEXT") return false;
    if (node.type === "TEXT") {
      try {
        if (criteria.text && node.characters.indexOf(criteria.text) === -1) return false;
        if (criteria.fontFamily && node.fontName && node.fontName.family !== criteria.fontFamily) return false;
        if (criteria.fontWeight && node.fontName && node.fontName.style !== criteria.fontWeight) return false;
        if (criteria.fontSize && node.fontSize !== criteria.fontSize) return false;
      } catch(e) { /* mixed styles, skip font filter */ }
    } else {
      if (criteria.fontFamily || criteria.fontWeight || criteria.fontSize) return false;
    }
    if (criteria.hasImage && !hasImageFill(node)) return false;
    if (criteria.hasIcon && !isLikelyIcon(node)) return false;
    if (criteria.minWidth && node.width < criteria.minWidth) return false;
    if (criteria.maxWidth && node.width > criteria.maxWidth) return false;
    if (criteria.minHeight && node.height < criteria.minHeight) return false;
    if (criteria.maxHeight && node.height > criteria.maxHeight) return false;
    return true;
  }

  // Visited by walkTreeSliced (hidden nodes skipped unless includeHidden).
  function walkAndMatch(node) {
    if (results.length >= maxResults) return "stop";
    try {
      if (matchNode(node)) {
        var info = {
          id: node.id, name: node.name, type: node.type,
          x: Math.round(node.x), y: Math.round(node.y),
          width: Math.round(node.width), height: Math.round(node.height),
        };
        try { info.fill = getFillHex(node); } catch(e) {}
        if (node.type === "TEXT") {
          try {
            var style = resolveTextStyle(node);
            info.content = style.content;
            if (style.fontSize !== undefined) info.fontSize = style.fontSize;
            if (style.fontFamily) info.fontFamily = style.fontFamily;
            if (style.fontWeight) info.fontWeight = style.fontWeight;
            if (style.mixed) { info.mixedStyles = true; info.segments = style.segments; }
          } catch(e) { try { info.content = node.characters; } catch(e2) {} }
        }
        // Find page path for context
        var path = [];
        var parent = node.parent;
        while (parent && parent.type !== "PAGE" && path.length < 5) {
          path.unshift(parent.name);
          parent = parent.parent;
        }
        if (path.length) info.path = path.join(" > ");
        results.push(info);
      }
    } catch(e) { /* skip inaccessible nodes */ }
    if (results.length >= maxResults) return "stop";
  }

  // Search scope: specific node or current page (no cross-page load — too slow on large files)
  var root;
  if (p.id) root = await findNodeByIdAsync(p.id);
  else if (p.name) root = await findNodeByName(p.name);
  else root = figma.currentPage;

  if (root) await walkTreeSliced([root], !!criteria.includeHidden, walkAndMatch, null);

  return {
    results: results,
    total: results.length,
    criteria: criteria,
    truncated: results.length >= maxResults,
  };
};

// get_page_nodes — shallow list of top-level frames on current page
handlers.get_page_nodes = async () => {
  const page = figma.currentPage;
  return {
    page: page.name,
    nodes: page.children.map(function(n) {
      return Object.assign(nodeToInfo(n), { childCount: "children" in n ? n.children.length : 0 });
    }),
  };
};

// Nudges the renderer with scrollAndZoomIntoView and returns the viewport to restore.
function forceRenderNode(node, params) {
  var keep = !(params && params.keepViewport === false);
  var saved = null;
  try {
    if (keep) {
      saved = { center: { x: figma.viewport.center.x, y: figma.viewport.center.y }, zoom: figma.viewport.zoom };
    }
    figma.viewport.scrollAndZoomIntoView([node]);
  } catch(e) { /* non-fatal */ }
  return saved;
}

function restoreViewport(saved) {
  if (!saved) return;
  try {
    figma.viewport.center = saved.center;
    figma.viewport.zoom = saved.zoom;
  } catch(e) { /* non-fatal */ }
}

// A single-colour PNG or JPG is one short pattern repeated, so its compressed bytes take few
// distinct values; drawn content takes nearly all of them.
function looksBlank(bytes) {
  if (bytes.length < 400) return true;
  var seen = new Set(), from = Math.floor(bytes.length / 4), to = Math.floor(bytes.length * 3 / 4);
  var step = Math.max(1, Math.floor((to - from) / 4096));
  for (var i = from; i < to; i += step) seen.add(bytes[i]);
  return seen.size < 96;
}

// A node Figma has not drawn yet exports blank until it is scrolled into view. Only then is
// the canvas moved (and put back), so normal exports leave the user's view alone.
// keepViewport: false leaves the canvas on the exported node.
async function exportRaster(node, settings, params) {
  if (!(params && params.keepViewport === false)) {
    var bytes = await node.exportAsync(settings);
    if (!looksBlank(bytes)) return bytes;
  }
  var saved = forceRenderNode(node, params);
  try { return await node.exportAsync(settings); } finally { restoreViewport(saved); }
}

// Shared base64 encoder — Figma sandbox has no btoa/TextEncoder.
// A @2x PNG of a large frame runs to tens of MB, and appending one character at
// a time to a single string froze the plugin for seconds; encode into fixed
// chunks and join instead. figma.base64Encode (native) wins when present.
var _B64_CHARS = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
var _B64_CHUNK_BYTES = 12288; // multiple of 3 — keeps chunks padding-free
function uint8ArrayToBase64(bytes) {
  var arr = (typeof Uint8Array !== "undefined" && !(bytes instanceof Uint8Array)) ? new Uint8Array(bytes) : bytes;
  try {
    if (typeof figma !== "undefined" && typeof figma.base64Encode === "function") {
      return figma.base64Encode(arr);
    }
  } catch(e) { /* fall through to the manual encoder */ }

  var len = arr.length;
  var parts = [];
  for (var start = 0; start < len; start += _B64_CHUNK_BYTES) {
    var stop = Math.min(start + _B64_CHUNK_BYTES, len);
    var chunk = [];
    for (var j = start; j < stop; j += 3) {
      var b0 = arr[j];
      var b1 = j + 1 < len ? arr[j + 1] : 0;
      var b2 = j + 2 < len ? arr[j + 2] : 0;
      chunk.push(
        _B64_CHARS[b0 >> 2],
        _B64_CHARS[((b0 & 3) << 4) | (b1 >> 4)],
        j + 1 < len ? _B64_CHARS[((b1 & 15) << 2) | (b2 >> 6)] : "=",
        j + 2 < len ? _B64_CHARS[b2 & 63] : "="
      );
    }
    parts.push(chunk.join(""));
  }
  return parts.join("");
}

// screenshot — export node as PNG base64 (v1.2.5)
// Clamp raster export scale to 4x and the longest output side to 4096px so a
// large frame cannot produce a multi-hundred-MB PNG.
var MAX_EXPORT_SCALE = 4, MAX_EXPORT_DIM = 4096;
function clampExportScale(node, scale) {
  var s = Number(scale);
  if (!(s > 0)) s = 1;
  s = Math.min(s, MAX_EXPORT_SCALE);
  var longest = Math.max(node.width || 0, node.height || 0);
  if (longest * s > MAX_EXPORT_DIM) s = MAX_EXPORT_DIM / longest;
  return s;
}

handlers.screenshot = async function(params) {
  var id = params && params.id ? params.id : null;
  var nodeName = params && params.name ? params.name : null;
  var s = params && params.scale ? params.scale : 1;

  var page = figma.currentPage;
  var children = page.children;
  var node = null;
  var i;

  // Search by ID — direct fast lookup
  if (id) {
    node = await findNodeByIdAsync(id);
  }

  // Search by name — fast hierarchical lookup
  if (node === null && nodeName) {
    node = await findNodeByName(nodeName);
  }
  // Fallback: any exportable top-level node (FRAME, COMPONENT, COMPONENT_SET, SECTION)
  if (node === null) {
    var exportableTypes = ["FRAME", "COMPONENT", "COMPONENT_SET", "SECTION", "INSTANCE", "GROUP"];
    for (i = 0; i < children.length; i++) {
      if (exportableTypes.indexOf(children[i].type) !== -1) { node = children[i]; break; }
    }
  }
  if (node === null) {
    return Promise.reject(new Error("[v1.2.5] No exportable node found. children=" + children.length));
  }

  try {
    s = clampExportScale(node, s);
    var bytes = await exportRaster(node, { format: "PNG", constraint: { type: "SCALE", value: s } }, params);
  } catch(exportErr) {
    return Promise.reject(new Error("[v1.9.1-export] " + exportErr.message + " type=" + node.type + " id=" + node.id));
  }

  var annotations = [];
  if (params && (params.withAnnotations || params.annotated) && "children" in node && Array.isArray(node.children)) {
    var annCount = 0;
    for (var ci = 0; ci < node.children.length; ci++) {
      var child = node.children[ci];
      if (child.visible === false) continue;
      annCount++;
      annotations.push({
        index: annCount,
        id: child.id,
        name: child.name,
        type: child.type,
        x: Math.round(child.x),
        y: Math.round(child.y),
        width: Math.round(child.width),
        height: Math.round(child.height)
      });
      if (annCount >= 40) break;
    }
  }

  try {
    var resObj = {
      dataUrl: "data:image/png;base64," + uint8ArrayToBase64(bytes),
      nodeId: node.id,
      nodeName: node.name,
      width: node.width,
      height: node.height,
      scale: s
    };
    if (annotations.length) resObj.annotations = annotations;
    return resObj;
  } catch(encodeErr) {
    return Promise.reject(new Error("[v1.9.1-encode] " + encodeErr.message));
  }
};

// Manual UTF-8 decode for Figma sandbox (no TextDecoder available).
// Decodes into batches of code units and flushes them through one
// String.fromCharCode call — per-character string concatenation made large SVG
// exports quadratic in practice.
var _UTF8_FLUSH_UNITS = 8192;
function uint8ArrayToString(arr) {
  var parts = [];
  var units = [];
  var i = 0;
  while (i < arr.length) {
    var byte1 = arr[i++];
    if (byte1 < 0x80) {
      units.push(byte1);
    } else if (byte1 < 0xE0) {
      var byte2 = arr[i++] & 0x3F;
      units.push(((byte1 & 0x1F) << 6) | byte2);
    } else if (byte1 < 0xF0) {
      var byte2b = arr[i++] & 0x3F;
      var byte3 = arr[i++] & 0x3F;
      units.push(((byte1 & 0x0F) << 12) | (byte2b << 6) | byte3);
    } else {
      var byte2c = arr[i++] & 0x3F;
      var byte3c = arr[i++] & 0x3F;
      var byte4 = arr[i++] & 0x3F;
      var codePoint = ((byte1 & 0x07) << 18) | (byte2c << 12) | (byte3c << 6) | byte4;
      codePoint -= 0x10000;
      units.push(0xD800 + (codePoint >> 10), 0xDC00 + (codePoint & 0x3FF));
    }
    if (units.length >= _UTF8_FLUSH_UNITS) {
      parts.push(String.fromCharCode.apply(String, units));
      units = [];
    }
  }
  if (units.length) parts.push(String.fromCharCode.apply(String, units));
  return parts.join("");
}

// Export node SVG — helper used by export_svg and inline icon extraction
async function exportNodeSvg(node) {
  var bytes = await node.exportAsync({ format: "SVG" });
  var arr = (typeof Uint8Array !== "undefined" && !(bytes instanceof Uint8Array)) ? new Uint8Array(bytes) : bytes;
  return uint8ArrayToString(arr);
}

// export_svg — export node as SVG string
handlers.export_svg = async function(params) {
  var id = params ? (params.id || params.nodeId) : null;
  var nodeName = params ? (params.name || params.nodeName) : null;
  var node = null;
  if (id) node = await findNodeByIdAsync(id);
  if (!node && nodeName) {
    node = await findNodeByName(nodeName);
  }
  if (!node && figma.currentPage.selection.length > 0) {
    node = figma.currentPage.selection[0];
  }
  if (!node) node = figma.currentPage;
  if (!node) throw new Error("Node not found for export");
  var svg = await exportNodeSvg(node);
  return { svg: svg, nodeId: node.id, width: Math.round(node.width), height: Math.round(node.height) };
};

// export_image — export node as base64 PNG/JPG (for saving to disk, not for inline display)
handlers.export_image = async function(params) {
  var id = params ? (params.id || params.nodeId) : null;
  var nodeName = params ? (params.name || params.nodeName) : null;
  var format = (params && params.format) ? params.format.toUpperCase() : "PNG";
  var scale = (params && params.scale) ? params.scale : 2;

  if (format !== "PNG" && format !== "JPG") format = "PNG";

  var node = null;
  if (id) node = await findNodeByIdAsync(id);
  if (!node && nodeName) {
    node = await findNodeByName(nodeName);
  }
  if (!node && figma.currentPage.selection.length > 0) {
    node = figma.currentPage.selection[0];
  }
  if (!node) {
    var children = figma.currentPage.children || [];
    var exportableTypes = ["FRAME", "COMPONENT", "COMPONENT_SET", "SECTION", "INSTANCE", "GROUP"];
    for (var i = 0; i < children.length; i++) {
      if (exportableTypes.indexOf(children[i].type) !== -1) { node = children[i]; break; }
    }
  }
  if (!node) throw new Error("Node not found for export");

  // fill:true — the original image file of the node's top visible IMAGE fill (children, strokes and
  // effects are not drawn into it), for a layer that has other content on top of its photo.
  if (params && params.fill) {
    var paints = (node.fills && Array.isArray(node.fills)) ? node.fills.filter(function(f) { return f && f.type === "IMAGE" && f.visible !== false && f.imageHash; }) : [];
    var paint = paints[paints.length - 1];
    var img = paint && typeof figma.getImageByHash === "function" ? figma.getImageByHash(paint.imageHash) : null;
    var raw = img ? await img.getBytesAsync() : null;
    if (!raw || !raw.length) throw new Error("Node has no exportable image fill");
    var kind = raw[0] === 0x89 && raw[1] === 0x50 ? "png" : raw[0] === 0xFF && raw[1] === 0xD8 ? "jpg"
      : raw[0] === 0x47 && raw[1] === 0x49 ? "gif" : raw[0] === 0x52 && raw[1] === 0x49 && raw[8] === 0x57 ? "webp" : "png";
    return { base64: uint8ArrayToBase64(raw), format: kind, nodeId: node.id, nodeName: node.name, sizeBytes: raw.length, fill: true };
  }

  scale = clampExportScale(node, scale);
  var bytes = await exportRaster(node, { format: format, constraint: { type: "SCALE", value: scale } }, params);
  var b64 = uint8ArrayToBase64(bytes);

  return {
    base64: b64,
    format: format.toLowerCase(),
    width: Math.round(node.width * scale),
    height: Math.round(node.height * scale),
    nodeId: node.id,
    nodeName: node.name,
    sizeBytes: bytes.length,
    scale: scale,
  };
};

// index_scan — active-page nodes/tokens; document-wide components on demand.
var indexScanTask = null;
var indexScanKey = null;
var indexScanSequence = 0;
handlers.index_scan = async function(params) {
  var p = params || {}, pageId = figma.currentPage.id;
  var options = { id: p.id || pageId, depth: p.depth === undefined ? (p.id && p.id !== pageId ? "full" : 0) : p.depth,
    includeHidden: p.includeHidden === true, expandInstances: p.expandInstances === true, deferComponents: p.deferComponents === true };
  var key = JSON.stringify(options);
  while (indexScanTask) {
    var existingKey = indexScanKey, existing = await indexScanTask;
    if (existingKey === key) return existing;
  }
  indexScanKey = key;
  // silent: background scope expansion (selection) — data still streams to the server, the UI shows nothing.
  indexScanTask = runIndexScan(options, p.silent === true);
  try { return await indexScanTask; } finally { indexScanTask = null; }
};

async function runIndexScan(options, silent) {
  var page = figma.currentPage, startMs = Date.now(), scanId = "scan:" + (++indexScanSequence);
  var request = Object.assign({}, options, { fields: ["geometry", "content"], limit: 500 });
  var pageNodes = [], revision = nodeRevision;
  function post(message) {
    if (typeof runtimeDisposed !== "undefined" && runtimeDisposed) return;
    if (figma.ui && (figma.currentPage.id === page.id || message.type === "index-abort")) figma.ui.postMessage(Object.assign({ pageId: page.id, scanId: scanId, revision: revision, silent: silent }, message));
  }
  try {
    post({ type: "index-progress", stage: "starting", label: "Reading layers…" });
    var read = await handlers.read_nodes(request);
    revision = read.revision;
    post({ type: "index-start", fileName: figma.root.name, startMs: startMs, scope: read.scope });
    var lastProgress = 0;
    do {
      if (typeof runtimeDisposed !== "undefined" && runtimeDisposed) return { pageId: page.id, cancelled: true };
      if (figma.currentPage.id !== page.id || nodeRevision !== revision) throw new Error("Document changed during indexing");
      post({ type: "index-chunk", nodes: read.nodes });
      if (!figma.ui) pageNodes.push.apply(pageNodes, read.nodes);
      if (Date.now() - lastProgress >= 100) {
        post({ type: "index-progress", stage: "nodes", label: "Reading layers: " + read.totalRead });
        lastProgress = Date.now();
      }
      if (!read.nextCursor) break;
      await yieldToUI(0);
      read = await handlers.read_nodes({ cursor: read.nextCursor, limit: 500 });
    } while (true);
    post({ type: "index-progress", stage: "styles", label: "Indexing styles and tokens..." });
    var styles = null, variables = null, components = null;
    if (options.id === page.id) {
      if (handlers.get_styles) styles = await handlers.get_styles({});
      if (handlers.get_variables) variables = await handlers.get_variables({});
    }
    if (!options.deferComponents && handlers.get_local_components) {
      post({ type: "index-progress", stage: "components", label: "Reading component catalogue…" });
      components = await handlers.get_local_components({});
    }
    if (typeof runtimeDisposed !== "undefined" && runtimeDisposed) return { pageId: page.id, cancelled: true };
    if (figma.currentPage.id !== page.id || nodeRevision !== revision) throw new Error("Document changed during indexing");
    var result = { fileName: figma.root.name, pageId: page.id, scanId: scanId, revision: revision,
      schemaVersion: 4, scope: read.scope, complete: read.complete, nodesTruncated: read.budgetReached,
      indexDetail: "minimal", nodesStreamed: !!figma.ui, componentsDeferred: options.deferComponents,
      pageNodes: pageNodes, styles: styles, variables: variables, components: components };
    post({ type: "index-update", fileName: result.fileName, startMs: startMs, data: result });
    post({ type: "index-progress", stage: "done", percent: 100, label: "Index ready" });
    return result;
  } catch (error) {
    post({ type: "index-abort", error: error.message, retry: revision !== undefined && nodeRevision !== revision });
    if (figma.currentPage.id !== page.id || (revision !== undefined && nodeRevision !== revision)) return { pageId: page.id, cancelled: true };
    throw error;
  }
}

// ─── ALIASES FOR READ HANDLERS ────────────────────────────────────────────────
handlers.getSelection = handlers.get_selection;
handlers.selection = handlers.get_selection;
handlers.getDesign = handlers.get_design;
handlers.scanDesign = handlers.scan_design;
handlers.searchNodes = handlers.search_nodes;
handlers.getPageNodes = handlers.get_page_nodes;
handlers.pageNodes = handlers.get_page_nodes;
handlers.capture = handlers.screenshot;
handlers.takeScreenshot = handlers.screenshot;
handlers.exportSvg = handlers.export_svg;
handlers.exportImage = handlers.export_image;
handlers.indexScan = handlers.index_scan;


// Compatibility adapter for callers using export_node. Validate the format;
// never silently turn an unsupported requested format into PNG.
handlers.export_node = async function(params) {
  params = params || {};
  var format = String(params.format || "PNG").toUpperCase();
  if (format === "SVG") return handlers.export_svg(params);
  if (format !== "PNG" && format !== "JPG" && format !== "JPEG") throw new Error("export_node supports PNG, JPG/JPEG or SVG");
  return handlers.export_image(Object.assign({}, params, { format: format === "JPEG" ? "JPG" : format }));
};
handlers.exportNode = handlers.export_node;
