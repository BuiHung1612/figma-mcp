
# figma-rust-mcp — API Reference (Create / Modify / Read / Ops)

---

## Pages
```js
await figma.listPages()                              // [{ id, name }, ...]
await figma.setPage({ name: "Dashboard" })           // switch page
await figma.createPage({ name: "Signals" })          // create (no-op if exists)
```

---

## Reading nodes (MCP tool)
Use `figma_read { operation: "read_nodes", nodeId, fields, limit }` (optionally `expandInstances`, `includeHidden`). Fields: geometry, content, text, style, layout, tokens, component; default geometry + content. Returns flat `nodes` with `nextCursor` and `complete`; continue with `cursor` and `limit` only, and restart if `revision` changes. Responses are compact by default: decode `_compression` as its `decode` field says, or pass `detail: "full"`. `inspect_node`, `subtree` and `typography` return the same envelope. The sandbox helpers below keep their own formats.

To implement a screen, read each frame with `figma_read { operation: "get_spec", nodeId, mode: "outline" }`: one line per layer with font, color, spacing, radius and the bound variable / text-style names, vectors pruned and repeated blocks collapsed. Map those names to the codebase tokens instead of guessing from screenshots.

Read many nodes in one call instead of one call per node: `figma_read { operation: "get_spec", mode: "outline", nodeIds: [...] }` (any read operation accepts `nodeIds`), `{ operation: "search_nodes", queries: ["Header", "Footer"] }`, or `{ operation: "batch", operations: [ {...}, {...} ] }` (up to 30 mixed reads, run in parallel; exports and screenshots excluded). Each result carries its `target`.

Variables can hold a different number per mode (`radius-8` is 8 in Website and 6 in Mobile). The outline prints the value resolved for the node's own mode (`r6(radius-8)`) and a `# MODES` line lists every token resolved in a non-default mode: use that number, not the token name or the Website value. The header's MUST-CHECK list names every icon (8-64px), shadow and font weight with ids; `zoomIcons: true` saves 4x crops of the icons.

---

## Query nodes
```js
await figma.query({ type: "FRAME" })                 // all frames on current page
await figma.query({ name: "Sidebar" })               // by name
await figma.query({ id: "123:456" })                 // by id
await figma.query({ parentId: f.id, deep: true })    // every descendant (no filter = direct children only)
await figma.query({ type: "TEXT", limit: 2000 })     // default limit 500
// → [{ id, name, type, x, y, width, height, parentId, content?, fill?, component? }]
// content = text (first 300 characters in lists, all of it by id), component = an instance's source { id, name }
// When the limit cuts the list, the log warns and the array has .truncated === true.
```

---

## Create — returns { id, name, type, x, y, width, height }

### FRAME
```js
var f = await figma.create({
  type: "FRAME", name: "Screen",
  x: 0, y: 0, width: 1440, height: 900,
  fill: "#ffffff", cornerRadius: 0,
  stroke: "#e2e8f0", strokeWeight: 1,
  // Auto-layout (optional):
  layoutMode: "VERTICAL",
  primaryAxisAlignItems: "MIN", counterAxisAlignItems: "MIN",
  padding: 16, itemSpacing: 12,
  layoutSizingHorizontal: "FIXED",  // "FIXED" | "HUG" | "FILL" (FILL needs an auto-layout parent)
  layoutSizingVertical: "HUG",      // without width/height an auto-layout frame hugs that axis
  key: "screen",                    // find it later with figma.byKey("screen")
  // Effects (optional):
  effects: [{ type: "DROP_SHADOW", color: "#00000026", offset: {x:0,y:8}, radius: 24 }],
  // Gradient fill (optional):
  // fill: { type: "LINEAR_GRADIENT", angle: 135, stops: [{pos:0,color:"#7C3AED"},{pos:1,color:"#EC4899"}] }
  // Individual corners (optional):
  // topLeftRadius: 20, topRightRadius: 20, bottomLeftRadius: 0, bottomRightRadius: 0,
  opacity: 1, visible: true,
  insertIndex: 0,   // insert at specific position in parent (v2.5.7+)
})
```

### RECTANGLE
```js
await figma.create({ type: "RECTANGLE", name: "Card",
  parentId: f.id, x: 24, y: 80, width: 280, height: 120,
  fill: "#1e293b", cornerRadius: 12, stroke: "#334155", strokeWeight: 1 })
```

### ELLIPSE
```js
await figma.create({ type: "ELLIPSE", name: "Dot",
  parentId: f.id, x: 12, y: 12, width: 8, height: 8, fill: "#22c55e" })
```

### LINE
```js
await figma.create({ type: "LINE", name: "Divider",
  parentId: f.id, x: 0, y: 64, width: 240, height: 0,
  stroke: "#1e293b", strokeWeight: 1 })
```

### TEXT
```js
await figma.create({ type: "TEXT", name: "Heading",
  parentId: f.id, x: 24, y: 24,
  content: "Total Balance",    // also accepts: characters: "..."
  fontSize: 14,
  fontFamily: "Inter",         // default Inter; a font that is not installed throws
  fontWeight: "SemiBold",      // matched to the family's style names ("Semi Bold", "Demi Bold"…)
  fill: "#f8fafc",             // also accepts: fontColor, fills array
  lineHeight: 20,              // px
  textAlign: "CENTER",         // LEFT | CENTER | RIGHT (auto-sets textAutoResize: "NONE" with width)
  width: 200, height: 40,      // both specified → fixed box (textAutoResize: "NONE"), size respected
  layoutSizingHorizontal: "FILL", // wrap across an auto-layout parent's width
  textDecoration: "UNDERLINE",
})
```

**TEXT sizing rules:**
- `width` + `height` both set → fixed box, dimensions respected (textAutoResize: "NONE")
- `width` only → auto-height wrapping (textAutoResize: "HEIGHT")
- Neither → hug content (textAutoResize: "WIDTH_AND_HEIGHT", default)

**Font baseline offset (Inter quirk):** Auto-layout CENTER may appear ~3-4px shifted upward due to Inter ascender whitespace.
Workaround: add `paddingBottom: 3` to the wrapper frame to visually re-center text.

### VECTOR (SVG paths, arcs, curves)

> Without `width`/`height` the node keeps the path's own size. With them, the path's bounding box (not its viewBox) is stretched to that size, so for circular arcs that must align with an ELLIPSE use `ELLIPSE` with `arcData`.

```js
// Diagonal line
await figma.create({ type: "VECTOR", parentId: f.id,
  x: 0, y: 0, width: 200, height: 100, d: "M 0 0 L 200 100",
  stroke: "#ff0000", strokeWeight: 2, strokeCap: "ROUND" })

// Arc (A command auto-converted to cubic Bézier)
await figma.create({ type: "VECTOR", parentId: f.id,
  x: 0, y: 0, width: 300, height: 300,
  d: "M 150 7 A 143 143 0 1 1 29.26 226.62",
  stroke: "#6C5CE7", strokeWeight: 12, strokeCap: "ROUND" })

// Filled wave
await figma.create({ type: "VECTOR", parentId: f.id,
  x: 0, y: 0, width: 440, height: 80,
  d: "M 0 40 C 110 0, 220 80, 330 40 C 385 20, 420 30, 440 40 L 440 80 L 0 80 Z",
  fill: "#0e7c3a" })

// ✅ PREFERRED for circular progress rings — use ELLIPSE + arcData (respects exact width/height)
// arcData keys: startingAngle / endingAngle / innerRadius
// Both startAngle/endAngle AND startingAngle/endingAngle are accepted (auto-normalized)
await figma.create({ type: "ELLIPSE", parentId: f.id,
  x: 20, y: 20, width: 130, height: 130,
  fill: "#00000000", stroke: "#428DE7", strokeWeight: 14,
  arcData: { startingAngle: -1.5708, endingAngle: -1.5708 + 0.72 * 2 * Math.PI, innerRadius: 0 }})
```

**SVG path cheatsheet:** M=move, L=line, H=horizontal, V=vertical, C=cubic, Q=quadratic, A=arc, Z=close

---

## Modify
```js
await figma.modify({ id: f.id, fill: "#0f172a" })
await figma.modify({ id: card.id, width: 300, cornerRadius: 16 })
await figma.modify({ id: "123:456", content: "New text", fontSize: 16 })
await figma.modify({ id: "123:456", fontFamily: "SF Pro", fontWeight: "Bold" })
await figma.modify({ id: "123:456", fontColor: "#428DE7" })  // alias for fill on text
await figma.modify({ id: "123:456", layoutMode: "NONE" })    // remove auto-layout
await figma.modify({ id: "1:9", parentId: "1:2", insertIndex: 0 })  // move under another parent
await figma.modify({ id: "1:9", layoutPositioning: "ABSOLUTE", x: 16, y: 68 }) // float over auto-layout siblings
await figma.modify({ id: "1:9", fills: [] })                 // clear fills (or ["#fff", { color, opacity }])
await figma.modify({ id: "1:7", textAutoResize: "HEIGHT", textAlignHorizontal: "LEFT", textDecoration: "UNDERLINE" })
```

Every write op checks its keys strictly: an unknown key, a removed one (`layoutAlign`, `layoutGrow`, `primaryAxisSizingMode`, `counterAxisSizingMode`) or one that does not fit the node (`fontSize` on a frame) throws before anything changes.
`create` also takes `layoutPositioning: "ABSOLUTE"` (parent must use auto-layout; draw overlays last so they render on top).
Writes return `{ id, name, type, parentId, childIds, x, y, width, height, key?, layoutPositioning?, warnings? }`; `warnings` flags things that were accepted but had no effect (x/y inside auto-layout).

Each `figma_write` call is one undo step in Figma, so Ctrl+Z reverts one call at a time. A call that throws removes the nodes it created first; edits to existing nodes stay.

Fonts: `await figma.listAvailableFonts({ query: "avenir" })` → `[{ family, styles }]`;
`await figma.loadFont({ family, style })` throws if the exact font is not installed — check before editing text that uses it.

---

## Delete
```js
await figma.delete({ id: "123:456" })
await figma.delete({ ids: ["1:1", "1:2", "1:3"] })  // all ids are checked before any is removed
// → { deleted: ["1:1", ...], alreadyGone: [...] }; a component master throws unless force: true
```

---

## Components
```js
await figma.listComponents()
// → [{ id, name, key }]

await figma.createComponent({ nodeId: "49:200", name: "btn/primary" })
// → { id, name, key, width, height }

await figma.instantiate({ componentId: comp.id, parentId: f.id, x: 0, y: 0, key: "cta" })
await figma.instantiate({ componentName: "btn/primary", parentId: screen.id, x: 100, y: 200,
  overrides: {
    "Label":      { text: "Sign Up", fill: "#FFFFFF", fontSize: 16 },
    "Background": { fill: "#6C5CE7", cornerRadius: 8 },
    "Icon":       { visible: false }   // an override for a layer that does not exist throws
  }
})
await figma.detach({ id: inst.id })   // instance → plain frame, so its layers can be edited freely

// Cross-page document access (documentAccess: dynamic-page)
// listComponents and instantiate call loadAllPages internally.
// If you run figma.query() / figma.modify() / your own findOne against a
// component that lives on an unvisited page, call this first or it will miss.
await figma.loadAllPages();   // → { loaded: true, pageCount: N }
```

---

## Node Operations
```js
await figma.clone({ id: "123:456", x: 500, y: 0, name: "Card Copy" })
await figma.clone({ id: "123:456", parentId: otherFrame.id, insertIndex: 0 })
// → { id, ..., idMap: { "<source id>": "<copy id>", ... } } — ids of every copied layer (instance internals excluded)

const group = await figma.group({ nodeIds: ["1:2", "1:3"], name: "Header Group" })
const { ungrouped } = await figma.ungroup({ id: group.id })

await figma.flatten({ id: "1:2" })
await figma.resize({ id: "1:2", width: 500, height: 300 })
await figma.setSelection({ nodeIds: ["1:2", "1:3"] })

await figma.setViewport({ nodeId: "1:2" })           // zoom to node
await figma.setViewport({ nodeName: "Dashboard" })
await figma.setViewport({ center: { x: 500, y: 300 }, zoom: 0.5 })

// Sandbox helpers
await figma.getNodeById("89:393")        // node info (same shape as writes) or null; getNodeDetail for CSS/layout detail
await figma.getChildren("89:393")        // node info of each child
await figma.byKey("screen")              // node created with key: "screen", or null
await figma.zoomToFit({ nodeIds: ["1:2"] })
await figma.status()                     // connection and current page
```

---

## Render — a whole tree in one call
```js
const { root, ids } = await figma.render({
  type: "FRAME", key: "sheet", layoutMode: "VERTICAL", width: 402, padding: 16, itemSpacing: 12, children: [
    { type: "TEXT", key: "title", content: "Search location", fontSize: 22, layoutSizingHorizontal: "FILL", textAlign: "CENTER" },
    { type: "ICON", name: "lucide:map-pin", size: 20, fill: "#000000" },   // fetched and drawn as SVG
  ],
}, { parentId: "1:2", insertIndex: 0 });
// ids → { sheet: "…", title: "…" }. Up to 500 nodes; any failure removes the whole tree.
```

---

## Batch — up to 50 mixed operations in one round-trip
```js
const results = await figma.batch([
  { operation: "create", params: { type: "RECTANGLE", parentId: f.id, width: 100, height: 100, fill: "#FF0000" } },
  { operation: "create", params: { type: "TEXT", parentId: f.id, content: "Hello", fontSize: 14, fill: "#FFFFFF" } },
  { operation: "modify", params: { id: "1:5", fill: "#00FF00" } },
  { operation: "delete", params: { id: "1:99" } },
  { operation: "delete", params: { ids: ["2:1", "2:2"] } },
]);
// → [result of op 0, result of op 1, ...] on success.
```

A failing batch stops at the first error and attempts to remove the nodes it created. Earlier edits and deletions of existing nodes, and changes made by the failing operation, may remain. The thrown error includes `batchOutcome` with completed operation indexes and their reported IDs, the failed index and candidate IDs, the number of new nodes removed and the number of skipped operations. Inspect the canvas before retrying; do not rerun the full batch. If the write is the latest Figma undo step, the user can inspect and choose whether to undo it.

---

## Read Operations (also available in figma_write for chaining)
```js
var { nodes } = await figma.getSelection();
var { dataUrl } = await figma.screenshot({ id: f.id, scale: 2 });
var frames = await figma.getPageNodes();  // node info of each top-level node

var styles = await figma.getStyles();
// → { paintStyles: [{id, name, hex}], textStyles: [{id, name, fontSize, fontFamily}] }

var comps = await figma.getLocalComponents();
// → { components: [{id, name, description, variantProperties}], componentSets: [...] }

var vp = await figma.getViewport();
// → { center: {x,y}, zoom, bounds: {x,y,width,height} }

var vars = await figma.getVariables();
// → { collections: [{id, name, modes: [{id,name}], variables: [{id,name,resolvedType,values}]}] }

// includeHidden support (default false)
var { nodes: all } = await figma.getSelection({ includeHidden: true });
var { results } = await figma.searchNodes({ type: "TEXT", includeHidden: true });
```

**export_image / export_svg / screenshot:**
```js
figma_read({ operation: "export_image", nodeId: "89:209", scale: 2, format: "png", outputPath: "/abs/path/to/project/public/hero.png" })
// → { savedTo, sizeBytes, ... }; use absolute paths (HTTP clients get an error for relative ones).
// Without outputPath the file goes to ~/.figma-rust-mcp/exports (pruned after a day) and its path is returned
figma_read({ operation: "screenshot", nodeId: "89:209", scale: 0.5 })   // inline image for visual review
```

**inspect_node:**
```js
figma_read({ operation: "inspect_node", nodeId: "89:393" })
// → read_nodes envelope for one node with every field group (layout, style, tokens, text, component)
```

**get_css:**
```js
figma_read({ operation: "get_css", nodeId: "89:393" })
// → ready-to-paste CSS string: background, flex, border, radius, shadow, typography
```

**Design-to-code:**
```js
figma_prepare_design({ nodeId: "89:393" })               // screenshot, all text, icons, matched components
figma_to_code({ nodeId: "89:393", framework: "html" })  // or "react-tailwind"
figma_read({ operation: "get_component_map", nodeId: "89:393" })
// → instances with componentSetName, variantLabel, suggestedImport path
figma_read({ operation: "get_unmapped_components", nodeId: "89:393" })
// → components without a description (no code mapping)
```

---

## Design tokens in create / render / modify
```js
await figma.render({ type: "FRAME", fillVariable: "surface", strokeVariable: "border", strokeWeight: 1,
  variables: { cornerRadius: "radius-md", padding: "space-4", itemSpacing: "space-2" },  // any applyVariable field
  layoutMode: "VERTICAL", children: [
    { type: "TEXT", content: "Title", textStyle: "heading/md", fillVariable: "text-primary" },
    { type: "ICON", name: "lucide:heart", size: 24, fillVariable: "accent" },             // colours the icon's vectors
] });
await figma.modify({ id, fillVariable: "surface-alt" });
```
Values are variable names or `VariableID:…` ids. An unknown name fails the call. No separate `applyVariable` / `applyTextStyle` calls are needed.

---

## Prototyping & Scroll
```js
// Click → navigate with Smart Animate. Replaces all interactions of the node.
// Action types: NAVIGATE, OVERLAY, SWAP, SCROLL_TO, CHANGE_TO (with destinationId), BACK, CLOSE, URL (with url).
await figma.setReactions({ id: btnId, reactions: [{
  trigger: { type: "ON_CLICK" },
  actions: [{ type: "NAVIGATE", destinationId: targetFrameId,
    transition: { type: "SMART_ANIMATE", duration: 0.3, easing: { type: "EASE_IN_AND_OUT" } }
  }]
}] });
await figma.getReactions({ id: nodeId })
await figma.removeReactions({ id: nodeId })

// Scroll behavior
await figma.setScrollBehavior({ id: frameId, overflowDirection: "VERTICAL", clipsContent: true });
// overflowDirection: "NONE" | "HORIZONTAL" | "VERTICAL" | "BOTH"

// Component variants & swap
await figma.setComponentProperties({ id: instanceId, properties: { "Size": "Large", "State": "Active" } });
await figma.swapComponent({ id: instanceId, componentId: targetComponentId });
await figma.getComponentProperties({ id: instanceId });

// Component property definitions (master-side) — required so instance text
// overrides actually trigger auto-layout recalculation. Without binding a TEXT
// property to the child text layer, setting characters on the instance only
// changes content data; the layout won't re-measure for flexible width.
//
// Step 1: create the property on the master component
var prop = await figma.addComponentProperty({
  componentId: btnComponentId,
  name: "label",
  type: "TEXT",                       // "TEXT" | "BOOLEAN" | "INSTANCE_SWAP"
  defaultValue: "Click me",
});
// → { propertyName: "label#5:0", requestedName: "label", type: "TEXT", ... }

// Step 2: bind the property to the child TEXT node — this is the step that
// makes auto-layout actually re-measure on instance override.
await figma.bindComponentPropertyToText({
  textNodeId: btnLabelTextId,
  propertyName: "label",              // bare name OK — resolved to "label#5:0"
});

// Step 3: instantiate + drive the property — auto-layout will reflow here
var inst = await figma.instantiate({ componentName: "btn/primary", x: 100, y: 200 });
await figma.setComponentProperties({
  id: inst.id,
  properties: { "label": "A much longer button label" }   // bare name resolved
});
// → button width grows to fit the longer text (v2.5.24+ auto-promotes TEXT to HUG sizing)

// Read current property values on an instance
var props = await figma.getComponentProperties({ id: inst.id });
// → { id, name, properties: { "label#5:0": { type: "TEXT", value: "..." } } }

// Cleanup
await figma.removeComponentProperty({ componentId: btnComponentId, propertyName: "label" });

// ── Generic bindComponentProperty (BOOLEAN + INSTANCE_SWAP) — v2.5.22+ ─────
// bindComponentPropertyToText is TEXT-only. For BOOLEAN visibility or
// INSTANCE_SWAP icon slots, use the generic bindComponentProperty:
//
//   field          | required property type | accepted node type
//   ---------------+------------------------+---------------------
//   "characters"   | TEXT                   | TEXT
//   "visible"      | BOOLEAN                | any node
//   "mainComponent"| INSTANCE_SWAP          | INSTANCE

// BOOLEAN — toggle icon visibility from instance
await figma.addComponentProperty({
  componentId: cardComponentId, name: "showIcon", type: "BOOLEAN", defaultValue: true
});
await figma.bindComponentProperty({
  nodeId: iconNodeId, field: "visible", propertyName: "showIcon"
});

// INSTANCE_SWAP — swap nested icon component from instance
// defaultValue MUST be the local node ID of a COMPONENT (e.g. "123:456"),
// NOT a published component key. Get it from createComponent(...).id or listComponents().
var iconMaster = await figma.createComponent({ nodeId: iconFrameId, name: "icon/star" });
await figma.addComponentProperty({
  componentId: cardComponentId, name: "icon", type: "INSTANCE_SWAP",
  defaultValue: iconMaster.id    // ← node ID, not published key
});
await figma.bindComponentProperty({
  nodeId: iconInstanceId, field: "mainComponent", propertyName: "icon"
});

// Unbind a single field — preserves other refs on the same node
await figma.unbindComponentProperty({ nodeId: iconNodeId, field: "visible" });

// ── Cross-page component lookup (dynamic-page document access) — v2.5.24 ──
// Under documentAccess: dynamic-page, figma.root.findOne only sees pages the
// user has visited this session. listComponents and instantiate handle this
// automatically. For your own cross-page queries, call figma.loadAllPages() first:
await figma.loadAllPages();
var nodes = await figma.query({ name: "btn/" });   // name substring
```

---

## Workflow — Apply Existing Project Styles (read first, then apply)
```js
// Read all tokens at session start
var vars = await figma.getVariables();
var varMap = {};
for (var ci = 0; ci < vars.collections.length; ci++)
  for (var vi = 0; vi < vars.collections[ci].variables.length; vi++) {
    var v = vars.collections[ci].variables[vi];
    varMap[v.name] = v.id;
  }

var styles = await figma.getStyles();
var colorMap = {}, textMap = {};
styles.paintStyles.forEach(function(s) { colorMap[s.name] = s.hex; });
styles.textStyles.forEach(function(s) { textMap[s.name] = s; });

var comps = await figma.getLocalComponents();
var compMap = {};
comps.components.forEach(function(c) { compMap[c.name] = c.id; });

var pages = await figma.getPageNodes();
var frameMap = {};
pages.forEach(function(f) { frameMap[f.name] = f.id; });

// Create using discovered values + bind variables
var card = await figma.create({
  type: "FRAME", name: "Card",
  fill: colorMap["color/bg-surface"] || "#FFFFFF",
  width: 360, height: 200, cornerRadius: 12,
  layoutMode: "VERTICAL", padding: 16, itemSpacing: 12
});
if (varMap["bg-surface"])
  await figma.applyVariable({ nodeId: card.id, field: "fill", variableId: varMap["bg-surface"] });

// Light/Dark preview side by side
var collection = vars.collections.find(function(c) { return c.name === "Design Tokens"; });
var light = await figma.clone({ id: frameMap["Home"], x: 0,    name: "Preview/Light" });
var dark  = await figma.clone({ id: frameMap["Home"], x: 1500, name: "Preview/Dark"  });
await figma.setFrameVariableMode({ nodeId: light.id, collectionId: collection.id, modeName: "light" });
await figma.setFrameVariableMode({ nodeId: dark.id,  collectionId: collection.id, modeName: "dark" });
```

---

## Workflow example — Draw a full screen
```js
await figma.createPage({ name: "Dashboard" });
await figma.setPage({ name: "Dashboard" });

const root = await figma.create({
  type: "FRAME", name: "Dashboard",
  x: 0, y: 0, width: 1440, height: 900, fill: "#0f172a",
});

const sidebar = await figma.create({
  type: "FRAME", name: "Sidebar",
  parentId: root.id, x: 0, y: 0, width: 240, height: 900,
  fill: "#1e293b", stroke: "#334155", strokeWeight: 1,
});

await figma.create({ type: "TEXT", name: "Nav Label",
  parentId: sidebar.id, x: 48, y: 100,
  content: "Dashboard", fontSize: 13, fontWeight: "Medium", fill: "#f8fafc" });

console.log("Root frame id:", root.id);
```
