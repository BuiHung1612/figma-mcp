
# figma-rust-mcp — Images & Icons

---

## figma.loadImage(url, opts)

Download image from URL, place on canvas:

```js
// Hero image
await figma.loadImage("https://images.unsplash.com/photo-xxx?w=440&h=248&fit=crop", {
  parentId: frame.id, x: 0, y: 0, width: 440, height: 248,
  name: "hero-image", scaleMode: "FILL"
});

// Circular avatar
await figma.loadImage("https://images.unsplash.com/photo-xxx?w=48&h=48&fit=crop", {
  parentId: row.id, width: 32, height: 32,
  name: "avatar", cornerRadius: 16, scaleMode: "FILL"
});
```

---

## figma.loadIcon(name, opts)

Fetch SVG icon with 7-library auto-fallback (filled-first, iOS style preferred).
Prefix a library to pin the style: `"lucide:map-pin"` (ionicons, fluent, bootstrap, phosphor, tabler-filled, tabler, lucide).

```js
await figma.loadIcon("notifications", { parentId: header.id, x: 16, y: 16, size: 22, fill: "#FFFFFF" });
await figma.loadIcon("bookmark",      { parentId: header.id, x: 398, y: 16, size: 22, fill: "#1E3150" });
await figma.loadIcon("play",          { parentId: btn.id, size: 24, fill: "#FFFFFF" });
```

---

## figma.loadIconIn(name, opts)

Icon inside centered circle background:

```js
// Standard: creates 40px circle wrapper + 20px icon centered inside
await figma.loadIconIn("checkmark", {
  parentId: card.id, containerSize: 40, fill: "#00B894", bgOpacity: 0.1
});

// noContainer: true — load icon directly into an existing styled frame (avoids double-wrap)
// Use when you already created the wrapper frame yourself (BUG-15 prevention)
await figma.loadIconIn("arrow-right", {
  parentId: myWrapperFrameId,  // frame you already created at desired size
  containerSize: 28,           // icon size = containerSize/2 = 14px
  fill: "#FFFFFF",
  noContainer: true            // places icon directly — no extra wrapper created
});

// Transparent background (no tint circle)
await figma.loadIconIn("arrow-left", {
  parentId: btnId, containerSize: 32, fill: "#FFFFFF", bgOpacity: 0
});
```

**⚠️ BUG-15 warning:** If you pass a pre-styled wrapper frame as `parentId` WITHOUT `noContainer:true`,
`loadIconIn` will create an additional inner wrap inside it → icon shrinks to 25% of container size.
Use `noContainer: true` when the parent is already the intended icon container.

---

## ICON LIBRARY PRIORITY (MANDATORY)

`figma.loadIcon()` tries libraries in this order, returns first match:

| Priority | Library | Style | Fill Type |
|----------|---------|-------|-----------|
| 1st | **Ionicons** v7.4.0 | iOS filled | injected at `<svg>` root |
| 2nd | **Fluent UI** | Win11 Filled | `fill` attr |
| 3rd | **Bootstrap** | Filled | `fill` attr |
| 4th | **Phosphor** | Filled | `fill` attr |
| 5th | **Tabler Filled** v3.24 | Filled (4,500+) | `currentColor` → replaced |
| 6th | **Tabler Outline** | Outline | `currentColor` → replaced |
| 7th | **Lucide** | Outline fallback | `stroke` → replaced |

**Ionicons-specific naming** (iOS naming conventions):

| Concept | Ionicons name |
|---------|--------------|
| Bell | `notifications` |
| Back arrow | `chevron-back` |
| Forward | `chevron-forward` |
| Clock | `time` |
| Plus | `add` |
| Close | `close` |
| Checkmark | `checkmark` |
| Fire | `flame` |
| Lightning | `flash` |
| Lock | `lock-closed` |
| Chat | `chatbubble` |

Outline variants: append `-outline` (`home-outline`). Sharp: append `-sharp`.

**Common names across libraries:**

| Concept | Ionicons | Fluent | Bootstrap | Lucide |
|---------|----------|--------|-----------|--------|
| Home | `home` | `home_24_filled` | `house-fill` | `home` |
| User | `person` | `person_24_filled` | `person-fill` | `user` |
| Star | `star` | `star_24_filled` | `star-fill` | `star` |
| Search | `search` | `search_24_filled` | `search` | `search` |
| Settings | `settings` | `settings_24_filled` | `gear-fill` | `settings` |
| Heart | `heart` | `heart_24_filled` | `heart-fill` | `heart` |
| Bookmark | `bookmark` | `bookmark_24_filled` | `bookmark-fill` | `bookmark` |
| Play | `play` | `play_24_filled` | `play-fill` | `play` |
| Menu | `menu` | `navigation_24_filled` | `list` | `menu` |
| Cart | `cart` | `cart_24_filled` | `cart-fill` | `shopping-cart` |

---

## ICON COLORING RULE (MANDATORY)

Always pass `fill` param. Different libraries handle color differently — the plugin normalizes all:

| Context | Icon Color |
|---------|-----------|
| On white/light bg | Brand color or `#1E3150` |
| On colored bg (button) | `#FFFFFF` |
| On colored circle bg | Same as circle color |
| Inactive/disabled | `#8E9AAD` |
| Accent/CTA | `#6C5CE7` |
| Success | `#00B894` |
| Warning | `#F0B429` |
| Danger | `#FF6B6B` |

```js
figma.create({ type: "SVG", svg: "...", fill: "#6C5CE7", ... })
```

---

## ICON SIZING RULE (MANDATORY)

Icon MUST be smaller than container. Rule: `icon_size = container_size × 0.5`

| Container | Icon |
|-----------|------|
| 24px | 12px |
| 32px | 16px |
| 40px | 20px |
| 44px | 22px |
| 48px | 24px |
| 56px | 28px |
| 64px | 32px |
| 80px | 40px |

NEVER set icon_size >= container_size.

---

## SVG Icons (manual)

Use `type: "SVG"` with raw SVG markup when you have custom SVG:
```js
// Replace fill/stroke "currentColor" before sending
var svg = '<svg viewBox="0 0 24 24"><path d="M..." fill="#6C5CE7"/></svg>';
await figma.create({ type: "SVG", svg, parentId: f.id, x: 0, y: 0, width: 24, height: 24, fill: "#6C5CE7" });
```

---

## Known Figma Limitations (read before building)

These are **Figma platform behaviors** — not plugin bugs. Understanding them prevents wasted iterations.

---

### BUG-03 — Inter baseline offset (visual centering off by ~3–4px)

Auto-layout `CENTER` is mathematically correct but Inter font has extra ascender whitespace — text appears shifted upward visually.

**Workaround:** Add `paddingBottom: 3` or `paddingBottom: 4` to the wrapper frame:
```js
await figma.create({ type: "FRAME", layoutMode: "HORIZONTAL",
  primaryAxisAlignItems: "CENTER", counterAxisAlignItems: "CENTER",
  paddingBottom: 3,   // ← compensate Inter baseline
  width: 120, height: 40, fill: "#6C5CE7" });
```
Applies to: buttons, tab bar items, icon+label rows — any container where Inter text must appear perfectly centered.

---

### BUG-04 — VECTOR width/height stretch the path's bounding box

Figma sizes a VECTOR from its path geometry. Without `width`/`height` the node keeps that size; with them, the bounding box is stretched to fit, which distorts a partial arc.

**Do NOT use VECTOR for circular arcs.** Use ELLIPSE + arcData:
```js
// ❌ VECTOR arc — distorted, misaligns with sibling ELLIPSE
await figma.create({ type: "VECTOR", x:20, y:20, width:130, height:130,
  d: "M 65 7 A 58 58 0 1 1 12.4 107.4", stroke: "#428DE7", strokeWeight: 14 });
// → the arc's own 95×114 box is stretched to 130×130

// ✅ ELLIPSE + arcData — always respects width/height
await figma.create({ type: "ELLIPSE", x:20, y:20, width:130, height:130,
  fill: "#00000000", stroke: "#428DE7", strokeWeight: 14,
  arcData: { startingAngle: -1.5708, endingAngle: -1.5708 + 0.72*2*Math.PI, innerRadius: 0 }});
```

---

### BUG-07 — counterAxisAlignItems "STRETCH" is not a valid value

Figma plugin API does not support `counterAxisAlignItems: "STRETCH"`. It throws immediately.

**Correct pattern:**
```js
// ❌ Throws error
await figma.create({ type: "FRAME", layoutMode: "VERTICAL",
  counterAxisAlignItems: "STRETCH" });

// ✅ Use "MIN" on container + layoutSizingHorizontal: "FILL" on each child
var col = await figma.create({ type: "FRAME", layoutMode: "VERTICAL",
  counterAxisAlignItems: "MIN", width: 300, height: 200 });
await figma.create({ type: "FRAME", parentId: col.id, height: 52,
  layoutSizingHorizontal: "FILL" });   // ← child fills parent width
```

---

### BUG-08 — figma_write sandbox is isolated per call

Every `figma_write` execution runs in a **fresh JavaScript sandbox**. Variables, constants, and helper functions defined in one call are gone in the next.

**Rule:** Redeclare constants at the top of every `figma_write` call, and give nodes you will need again a `key`:
```js
// Must repeat this in EVERY figma_write call that needs these values
var COLORS = { accent: "#6C5CE7", bg: "#0F1117", text: "#E8ECF4" };
var sheet = await figma.byKey("sheet");   // created earlier with key: "sheet"
```

---

### Reading inside figma_write

`figma.getChildren(id)`, `figma.getNodeById(id)` and `figma.byKey(key)` return node info (`id`, `name`, `type`, `parentId`, `childIds`, geometry). For styles, text and layout detail use `figma.getNodeDetail({ id })` or the `figma_read` tool before the write.

---

### BUG-11 — SVG path H and V commands not supported

Figma's path parser does not support horizontal (`H`) or vertical (`V`) line commands. Using them throws `Invalid command at H`.

**Replace before using:**
| SVG command | Replace with |
|-------------|-------------|
| `H 100` | `L 100 {currentY}` |
| `V 50` | `L {currentX} 50` |
| `h 20` | `l 20 0` |
| `v -10` | `l 0 -10` |

```js
// ❌ Throws: Invalid command at H
await figma.create({ type: "VECTOR", d: "M 0 8 H 14 M 2 8 L 7 3" });

// ✅ Replace H with L
await figma.create({ type: "VECTOR", d: "M 0 8 L 14 8 M 2 8 L 7 3" });
```

---

### BUG-12 — Emoji in TEXT nodes misalign in auto-layout

Emoji characters (🔔 📋 ⌂ ✉ ☰) render as colored OS glyphs in Figma, not plain text. Problems:
1. Different ascender/descender metrics → shifted vertically in auto-layout
2. Glyph size ≠ fontSize (unreliable sizing)
3. Platform-variant rendering (macOS vs Windows vs web)

**Always use SVG icons instead:**
```js
// ❌ Never — emoji misaligns and renders inconsistently
await figma.create({ type: "TEXT", content: "⌂", fontSize: 20 });

// ✅ Always — SVG icon is pixel-perfect and colorable
await figma.loadIcon("home", { parentId: tabId, size: 20, fill: "#428DE7" });
```

---

### BUG-14 — a FILL child cancels primaryAxisAlignItems:"CENTER"

`"CENTER"` distributes remaining space around children. A child with `layoutSizing…: "FILL"` on the main axis consumes **all** remaining space first — the others shift to one side instead of centering.

**Rule:** Never combine a main-axis `"FILL"` child with `primaryAxisAlignItems: "CENTER"`.

```js
// ❌ Spacer + CENTER — dots shift, centering broken
{ type: "FRAME", layoutMode: "HORIZONTAL", primaryAxisAlignItems: "CENTER", children: [
  { type: "FRAME", layoutSizingHorizontal: "FILL" },   // breaks centering
] }

// ✅ Option A: SPACE_BETWEEN (distributes equally, no spacer needed)
{ type: "FRAME", layoutMode: "HORIZONTAL", primaryAxisAlignItems: "SPACE_BETWEEN" }

// ✅ Option B: "MIN" + paddingLeft for manual centering
{ type: "FRAME", layoutMode: "HORIZONTAL", primaryAxisAlignItems: "MIN", paddingLeft: 60 }
```

---

## export_image vs screenshot

| | screenshot | export_image |
|--|-----------|-------------|
| Output | Inline image for visual review | File on disk; returns its path |
| Format | PNG | PNG or JPG |
| Use case | "Show me the frame" | "Save this asset" (pass `outputPath`) |

```js
figma_read({ operation: "screenshot", nodeId: "123:456", scale: 1 })
figma_read({ operation: "export_image", nodeId: "123:456", scale: 2, format: "png", outputPath: "/abs/path/to/project/src/assets/hero.png" })
```
