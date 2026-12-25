# figma-rust-mcp

A local Rust MCP server and a **Figma Desktop** plugin. Read designs, extract
tokens and assets, generate HTML, or ask a coding agent to draw and edit on the
canvas. No Figma API token is required; the plugin works on the file open in
Figma with your existing permissions.

The GitHub repository is [`BuiHung1612/figma-mcp`](https://github.com/BuiHung1612/figma-mcp).
The npm package, executable and MCP server are all named **`figma-rust-mcp`**.

## Highlights

- **Read by node ID.** Read hierarchy, text, geometry and styles in pages, with
  lossless compact output. Search live or opt into a reusable in-memory index.
- **Export HTML, tokens and assets.** Convert a frame into an HTML page with
  SVG/PNG assets. Export CSS, Tailwind, TypeScript or DTCG tokens, or scaffold
  an HTML or React + Tailwind design system.
- **Write on canvas.** Use `figma_write` for auto-layout, components, variables,
  and keyed trees. Bind variables and text styles while drawing, and link screens
  into a prototype. Scripts run in a separate, resource-limited JS worker.
- **Work across tabs.** Choose the exact `sessionId` and, for separate areas of
  one file, reserve a frame for each agent.
- **Check the result.** `figma_verify_ui` compares browser measurements with a
  Figma node; it does not claim pixel-perfect rendering.

## How it connects

```text
MCP client  -- /mcp, stdio or legacy SSE -->  local Rust server
Figma Desktop plugin  <-- /ws + runtime HTTP -->  local Rust server
```

The thin loader is imported once from
`~/.figma-rust-mcp/plugin/manifest.json`. Setup pairs it with the local server.
If you run the plugin before the server, the loader waits. It fetches the versioned
plugin runtime and reconnects when the server restarts.

The bridge binds to loopback. It uses port 41730 by default and tries 41730–41739
if a port is busy. The plugin follows the available compatible server, but an
MCP client configured with a fixed URL must use the port shown by the server.
Restart the background service after replacing the native binary.

### Data and network access

The bridge does not send your Figma file to a hosted service. Design data goes
to the MCP client when requested and is subject to that client's settings.
Exports write files to the paths you provide. Installation and updates contact
npm and GitHub; using the optional icon loader or an image URL can contact the
asset host. The local plugin pairing token is not authentication for native MCP
clients. Keep the bridge on loopback; do not expose or port-forward it.

## 🚀 Quick Start

### 1. One-command setup with NPX (No Rust toolchain needed)

```bash
npx -y figma-rust-mcp@latest --init
```
The setup detects installed Codex, Claude Code, Antigravity, Cursor, Windsurf,
VS Code, Copilot CLI, Gemini CLI, opencode, and Zed clients. Choose an action from the menu:

```text
1) Quick setup — plugin + background service + detected agents
2) Install/update Figma plugin only
3) Start server in this terminal
4) Configure detected agents
5) Check background service
6) Upgrade package and refresh setup
7) Remove background service
0) Exit
```

Choose **1** for the recommended setup. It downloads the platform binary,
installs the permanent plugin loader, starts the background service at login,
then lets you select detected agents (`a` for all, or comma-separated numbers)
and writes each client's MCP config while preserving existing servers. Restart
or reload those clients afterward. Then import the manifest into Figma once:
open **Plugins → Development → Import plugin from manifest...**, select
`~/.figma-rust-mcp/plugin/manifest.json`, and run **Figma Rust MCP Bridge**. The
loader refreshes the plugin runtime when it reconnects to a newer bridge.

The runner automatically downloads the precompiled native binary for macOS
(Apple Silicon or Intel), Linux, or Windows. Use `--configure` as an alias for
`--init`.

For scripts and direct use, the individual options remain available:

```bash
npx -y figma-rust-mcp@latest --setup-plugin      # install/update plugin
npx -y figma-rust-mcp@latest --install-service   # plugin + background service
npx -y figma-rust-mcp@latest --service-status
figma-rust-mcp --upgrade                        # stay on the installed major
npx -y figma-rust-mcp@latest --alias
npx -y figma-rust-mcp@latest --uninstall-service
```

Run `npx -y figma-rust-mcp@latest` to launch the interactive server directly.

---

### Update from inside Figma (managed macOS service)

With v10.4.0 or later installed by the npm runner as a macOS background service,
the plugin can show a newer bridge version. Click **Update** to install a
same-major release. The bridge stages the official native binary, verifies its
checksum, then restarts its own service. Finish active MCP work before updating. If the
new bridge does not come up on the expected port, it restores the old binary.
A successful restart reconnects the plugin and reloads its runtime.

If you installed the background service before v10.4.0, run this once to enable
managed updates; you do not need to re-import the plugin:

```bash
npx -y figma-rust-mcp@10.5.0 --install-service
```

A standalone or source-built bridge, Linux, Windows, and upgrades to a new major
still require the CLI. Use `npx -y figma-rust-mcp@latest --init` for setup, or
`figma-rust-mcp --upgrade` to stay on your installed major. This button updates
the bridge service and its plugin runtime, not a globally installed npm package.

### Windows background mode

Double-clicking `figma-rust-mcp.exe` starts the server in a detached process and closes
its launcher console. From PowerShell or Command Prompt, use:

```powershell
.\figma-rust-mcp.exe --background
```

The server keeps running after the terminal closes. Logs are appended to
`%LOCALAPPDATA%\figma-rust-mcp\logs\server.log`. Use `--server` for the foreground
terminal dashboard, or `--stdio` for an MCP client subprocess.

`--install-service` through the npm runner configures background startup at login
through the per-user `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` key (no
administrator rights needed) and starts the server right away. `--uninstall-service`
removes the key and stops the running server. The launcher console may appear briefly
when opening the executable; the server itself does not retain a console window.

### 2. Build from Source (Optional)

Build with the current stable [Rust toolchain](https://rustup.rs/):

```bash
git clone https://github.com/BuiHung1612/figma-mcp.git figma-rust-mcp
cd figma-rust-mcp
cargo build --locked --release
./target/release/figma-rust-mcp --setup-plugin
./target/release/figma-rust-mcp --server
```

Import and run the loader in Figma Desktop as above.

### 3. Configure Your MCP Client

The `--init` quick setup can add the local server to detected clients. To
configure one manually, use the matching section below.

#### Codex and clients using Streamable HTTP (Recommended)

Use the `/mcp` endpoint. It accepts `POST` JSON-RPC requests directly:

```toml
[mcp_servers.figma-rust-mcp]
url = "http://127.0.0.1:41730/mcp"
```

For Codex CLI, the equivalent command is:

```bash
codex mcp add figma-rust-mcp --url http://127.0.0.1:41730/mcp
```

#### Google Antigravity (SSE Transport)
Add to your `~/.gemini/config/mcp_config.json` or project `.agents/mcp_config.json`:
```json
{
  "mcpServers": {
    "figma-rust-mcp": {
      "serverUrl": "http://127.0.0.1:41730/sse"
    }
  }
}
```

#### Claude Code / Cursor / Windsurf / VS Code / Zed

These clients can use the Streamable HTTP `/mcp` endpoint:
```json
{
  "mcpServers": {
    "figma-rust-mcp": {
      "url": "http://127.0.0.1:41730/mcp"
    }
  }
}
```

For Zed, place the server entry under `context_servers` in `settings.json`.
Alternatively, configure a stdio subprocess via NPX:
```json
{
  "mcpServers": {
    "figma-rust-mcp": {
      "command": "npx",
      "args": ["-y", "figma-rust-mcp", "--stdio"]
    }
  }
}
```

### 4. Minimize the plugin window

Click **−** in the plugin header to shrink the window to a small bar with the
file name, the connection status and an expand button. The plugin keeps working
and stays minimized the next time you open it. Click the status or the expand
button to restore the window. Closing the window stops the plugin.

### 5. Diagnose a stale Figma runtime

Check the runtime bundle currently served to Figma Desktop:

```bash
curl http://127.0.0.1:41730/plugin/version
```

The response includes `version`, `runtimeHash` and the plugin protocol version.
If it still reports the old version after an upgrade, check the port and
restart the daemon that is serving it. If the server is current but Figma shows
an old runtime or `Not paired`, refresh the loader with `--setup-plugin` and
restart the plugin.

---

## 🛠️ MCP Tools Reference

`figma-rust-mcp` exposes **7 tools**. Each covers one job; modes select the
variant (`operation`, `task`, `only`, `target`). The plugin **Usage** tab shows
how often each tool and mode is called.

### 1. `figma_status`
Bridge connection, connected tabs (`sessionId`), index health, queue length and latency.
- **`task`**: `"start"` (with `frameId`) reserves a frame and returns a `taskId`; `"end"` (with `taskId`) releases it; `"list"` shows reservations. See [Multiple tabs and frame tasks](#multiple-tabs-and-frame-tasks).

### 2. `figma_read`
Every read, search and export. **`operation`**:
- **Nodes**: `read_nodes` (canonical flat API), `inspect_node` (one node with CSS, layout, tokens, typography; defaults to the selection), `get_selection`, `get_spec`, `get_page_nodes`, `scan_design`, `get_css`.
- **Search and index**: `search_nodes` (`query`, `nodeType`, optional subtree root `nodeId`), `search_components`, `search_styles` (`styleType`), `search_variables` (`collection`), `subtree`, `typography` (text/font table with mixed runs), `index_status`, `refresh`. See [optional background indexing](#optional-background-indexing).
- **Design system**: `rules` (markdown rule sheet of tokens, text styles and components), `get_styles`, `get_variables`, `get_tokens`, `get_local_components` (optional `query` matches name, set or description), `get_component_map`, `get_unmapped_components`.
- **Export**: `screenshot`, `export_image` (png/jpg, `scale`), `export_svg`. Pass `outputPath` to save to disk instead of returning data.

Node reads (`read_nodes`, `inspect_node`, `get_selection`, `subtree`, `typography`)
are compact by default. When it makes the JSON smaller, the response carries a
root `_compression` object (`version: 2`) with `styles` (exact style bundles shared
by `styleRef`) and `defaults` (a value every layer carried, stored once). To
reconstruct the plugin payload exactly: for each layer (object with string `id`,
`name` and `type`) merge `_compression.styles[styleRef]` and remove `styleRef`,
then add every `defaults` key the layer lacks; remove `_compression`. Identity,
geometry, text and hierarchy always stay inline. `detail: "full"` returns the raw
payload. On one 62-layer production frame read with every field group, the
response went from 81.5KB to 35.8KB (style sharing alone: 50.3KB); with default
fields, 19.0KB to 13.4KB. Bytes, not tokens; measure your own files.

Prefer an exact `nodeId` for inspection, verification and repeat calls. A
name-only lookup is exact and live: it checks the active page first and may
fall back to other already-loaded pages. It does not load or switch pages. If
several layers share the name in the searched scope, the reply lists up to
five candidate IDs with page and path rather than choosing one. Retry using the
intended `nodeId`. A partial index never establishes that a name is unique.

### 3. `figma_write`
Executes JavaScript draw commands inside the sandboxed VM to build or modify designs on the Figma canvas.
- Supports Auto-layout (`layoutMode`, `itemSpacing`, `padding`), typography, fills, strokes, corner radius, drop shadows, and component creation.
- Supports icon loading: `figma.loadIcon("ionicons", "heart", { size: 24, fill: "#ff4757" })`.
- Supports image insertion: `figma.loadImage(url, { width: 300, height: 200 })`.
- Binds variables and text styles while drawing: `fillVariable`, `strokeVariable`, `variables`, `textStyle`.
- Supports Design Tokens: `createVariableCollection`, `createVariable`, `addVariableMode`, `applyVariable`.
- Supports Prototyping & Reactions: `setReactions`, `getReactions`, `removeReactions`, `setScrollBehavior`.
- `figma.query` returns text, fill color and source component with each node, and warns when `limit` (default 500) leaves matches out.
- The log lists time per operation when a script waits on Figma for a second or more, and warns above 20 blur effects, which slow Figma down.

Long `render`, `batch` and `query` calls yield to Figma's UI about every 8 ms.
Screenshots and image exports move the canvas only if the first image is blank.

A failed script or batch is **not a transaction**. The bridge tries to remove
nodes created by that attempt, also when the script crashes or times out, but edits or deletions of existing nodes may
remain. Failed batches return an error and a `batchOutcome` with completed
operation indexes and reported IDs, the failed step and candidate IDs, and any
skipped operations or cleanup that could not be confirmed. Inspect the canvas
before retrying. You can decide whether to undo the write if it is still the
latest Figma undo step.

Each write runs in a separate worker (the [Boa](https://boajs.dev) JavaScript
engine) with a time and heap limit. If the
worker cannot start, the server reports the failure rather than running the
script inside the daemon.

### 4. `figma_docs`
Built-in documentation, design rules, layout guidelines and examples for `figma_write`.
- **`section`**: `"rules"` | `"layout"` | `"api"` | `"tokens"` | `"icons"`

### 5. `figma_prepare_design`
**Start here for design-to-code.** One call returns a grounding pack: screenshot, every visible text (through expanded instances, with coverage), SVG icons exported to `iconDir` with import statements, matched codebase components and an implementation checklist.
- **`nodeId`**, **`iconDir`** (default `src/assets/icons`), **`projectDir`** (default `.`), **`detail`**, **`outputPath`**.
- Use absolute paths for the project and exports. Relative paths resolve on the server, not in the client. This also matters for `--stdio` when it proxies to an existing daemon.
- **`only: "assets"`**: just export SVG icons (`iconDir`) and raster images (`imageDir`, default `public/images`) with an `index.ts` barrel (`createBarrel`).
- **`only: "components"`**: just list codebase components (`src/components`, `components`, ...) and match `nodeId` against them.

### 6. `figma_to_code`
- **`target: "component"`** (default): generates a complete **HTML** page from `nodeId` or the selection. Single-frame React, SwiftUI and React Native are not supported output modes.
- **`outputPath`** saves the page. With an absolute `outputPath`, an absolute **`sharedDir`** can hold shared `tokens.css`, `fonts.css` and content-deduplicated SVG/PNG assets reused by multiple pages.
- **`target: "tokens"`**: export variables and styles. **`format`**: `"css"` (default, `:root` + light/dark modes), `"tailwind"`, `"typescript"`, `"w3c"` (DTCG), `"json"`; **`collection`** / **`mode`** / **`prefix`**; **`outputPath`**.
- **`target: "project"`**: scaffold a design system — `globals.css` (Tailwind layers + CSS variables), `tailwind.config.ts` and one component per local component / component set in `componentDir`. For React, a component set becomes one component whose props (`size`, `state`, ...) pick the variant, each variant generated from its own node (up to 24); HTML uses the default variant. Existing files and components already in the codebase are skipped unless **`overwrite`**. Options: **`projectDir`**, **`componentDir`** (`src/components/ui`), **`stylesPath`** (`src/styles/globals.css`), **`tailwindConfigPath`** (`tailwind.config.ts`), **`limit`** (30, max 100); frameworks `react-tailwind`, `html`.

Token exports use schema v2 and preserve full paint/effect stacks, alpha, gradient
transforms, collection modes and raw alias values. CSS, Tailwind, TypeScript and
JSON share one normalized model. The `w3c` output uses DTCG 2025.10 color,
dimension, gradient-stop and shadow values, with Figma-specific geometry and
unsupported values retained in `$extensions`.

Linear gradients on a node are projected using its actual dimensions. A diagonal
gradient style has no target aspect ratio: use `get_css` on its consuming node.
Radial/angular/diamond paints, unsupported blend modes and progressive blurs
retain their raw data and report diagnostics recommending SVG instead of emitting
approximate CSS. Unknown modes, unresolved aliases and sanitized name collisions
fail explicitly. CSS exports include non-default modes under `data-theme`
selectors; opacity/font-weight variables stay unitless.

The plugin UI badge is stamped from the build version and updated from the
connected server handshake. Package/Cargo/tag mismatches fail the build pipeline.
Run `npm run build:plugin` after changing plugin source, and `npm run test:tokens`
for the token/contract/version regression suite. Existing background servers need
a restart with the new binary to load the updated runtime.

### 7. `figma_verify_ui`
Compares rendered HTML/React styles against the Figma spec: size, per-side padding, gap, colors, per-corner radius and typography. Returns a match percentage, discrepancies and CSS/Tailwind fixes.
- Call with an exact **`nodeId`** and a **`selector`** to get a browser measurement snippet. Run it on the UI you're checking, then call again with **`computedStyles`** and optional **`rendered`**. The tool does not open the browser itself.
- Typography: pass a text `nodeId` and browser `computedStyles` (`font-size` in px, numeric `font-weight`, `font-family`). Mixed text accepts `computedStyles.segments`, an ordered array matching the Figma runs. Fractional pixels are preserved.

### Legacy tool names

Tools from v6 and earlier are hidden from `tools/list` but still accepted, so existing prompts keep working:

| v6 tool | v7 call |
|---|---|
| `figma_get_selection` | `figma_read` `operation: "get_selection"` |
| `figma_inspect_node` | `figma_read` `operation: "inspect_node"` |
| `figma_export_asset` | `figma_read` `operation: "export_image"` / `"export_svg"` |
| `figma_index` | `figma_read` search operations, `index_status`, `refresh` |
| `figma_rules` | `figma_read` `operation: "rules"` |
| `figma_get_tokens` | `figma_to_code` `target: "tokens"` |
| `figma_export_assets` | `figma_prepare_design` `only: "assets"` |
| `figma_match_components` | `figma_prepare_design` `only: "components"` |
| `figma_task` | `figma_status` `task: "start" \| "end" \| "list"` |

---

### Multiple tabs and frame tasks

Each plugin runtime has its own `sessionId`; tabs of the same file share a
`documentId`. Use `figma_status` to discover tabs. With multiple connected tabs,
pass an exact `sessionId`; the server rejects ambiguous routing.

For multiple agents editing one file, call `figma_status` with `task: "start"`,
`sessionId` and `frameId`, then pass the returned `taskId` on subsequent tools.
Each task reserves a separate FRAME directly under a PAGE or SECTION, without
shared component definitions. Writes stay inside that frame; global styles,
variables, page and selection changes are blocked. A frame cannot be reserved
twice, including across tabs of the same document. Release it with `figma_status`
using `task: "end"` and `taskId`; restart tasks after a plugin reload.

Canvas operations are queued by each plugin. Tabs of the same document share
a server-side lock for writes and exports. `npm run test:sessions` (Node 22+)
checks real local transport with a simulated canvas; it does not replace
validation in Figma Desktop.

### Optional background indexing

On startup and reconnect the plugin seeds the active page's top-level layers,
styles and variables. It does **not** scan all sections in the background until
you choose **Sync index** in the plugin or call `figma_read` with
`operation: "refresh"`. Opt in when you expect repeated searches in the same
file. For a one-off Draft, search live or read a known `nodeId`.

```json
{"operation":"refresh","nodeId":"123:456","sessionId":"<tab-id>"}
```

With the current runtime this queues the section containing that node and
returns immediately. Omit `nodeId` to queue the active page's sections. Watch
`index_status` for progress. Sections stream in chunks, yield to the UI and wait
when an MCP operation is queued or running. Property changes update affected
records; incomplete sections and revision gaps are rescanned. The local component
catalogue can be read separately with `get_local_components`.

`search_nodes` uses cached hits only for a complete, clean indexed scope.
Otherwise it searches the live page/subtree. Inspect `pageId`, `cached`,
`complete` and `coverage`; if the live read fails, cached partial hits are
flagged `stale`. A capped or incomplete result is not proof a layer is absent
from the file. A page switch does not preload the whole document.

See the [synthetic benchmark](scripts/bench-index.md) for the harness and
before/after measurements on generated indexes. Those results measure local
MCP queries, not Figma canvas traversal, UI frame rate or model latency.

### Node reads and cursors

```js
figma_read({ operation: "read_nodes", nodeId: "123:456",
  fields: ["geometry", "content", "text", "style", "layout", "tokens", "component"],
  limit: 200, expandInstances: true })
// Use the cursor from the reply on the same session.
figma_read({ operation: "read_nodes", cursor: nextCursor, limit: 200 })
```

`read_nodes` returns `{ schemaVersion: 4, pageId, revision, scope, nodes,
nextCursor, complete, totalRead, budgetReached }`. Identity and topology are
always included. The default fields are geometry and content. Page reads
default to depth 0; frame reads to full traversal (at most 256 levels). Each
reply can contain 1 to 500 records, with up to 50,000 nodes visited in one read.
A cursor is single-use and expires when the page or the document revision
changes. Restart the read with the root ID if it expires.

Instances are opaque by default. Use `expandInstances: true` for actual
instance children and overrides, and `includeHidden: true` for hidden layers.
The canonical read aliases `get_design`, `get_design_context` and
`get_node_detail` on `figma_read` return a flat envelope with `nodes`; they
do not return the old nested children format. Internal script helpers retain
their own return shapes.

### Bounded design specs

Use `figma_read` with `operation: "get_spec"` instead of loading a full frame into the model context:

```json
{"operation":"get_spec","nodeId":"1467:84778","mode":"overview","sessionId":"<tab-id>"}
```

- `overview` defaults to depth 2, returning section IDs for discovery. It does **not** claim deep text coverage.
- `outline` reads the requested subtree across cursor pages and returns one line per layer instead of records: text with font/size/weight/line height/color, auto-layout gap and padding, fills, borders, radius, effects, plus the **variable and text-style names** bound to each value (library ones included). Vectors are pruned, icons and device chrome (status bar, keyboard) become one line, and any block repeated elsewhere is reduced to its head line and its copy. On real mobile screens this is 2–6k characters where `spec` returns 50k+. `outputPath` saves the outline text.

  ```
  FRAME 'search container' 402x391 col gap12(space-12) pad12,16,16,16 bg #ffffff(Background/Neutral/White) r20,20,0,0
    TEXT "You search for “NAD+”" Inter 16/Medium lh24 #000000(Text/Neutral/black) style=Inter/Body 16px/Medium
    FRAME 'Shopping cart card' 370x83 row gap8 pad8 … = same layout as earlier: "GHK-Cu" "$99.99" "Add"
  ```
- **Many nodes per call:** `nodeIds: [...]` on any read operation, `queries: [...]` on `search_nodes`, or `operation: "batch"` with up to 30 `operations`; results are labelled with their `target`.
- **Variable modes:** a token can differ per mode (`radius-8`: Website 8, Mobile 6). The outline prints the value of the node's own mode (`r6(radius-8)`) and a `# MODES` line lists tokens resolved in a non-default mode; `get_variables` adds `resolvedTokensByMode`.
- Read each section with `mode: "spec"`; `mode: "detail"` reads one node at depth 0. `fields` can select geometry/layout or content/text independently.
- `maxBytes` defaults to 24000 raw node bytes per page. Continue `nextCursor` with the same `sessionId`, mode and optional byte budget. No records are dropped. A single large node, response metadata and resolved component references can exceed this target.
- Compact node payloads can share repeated style bundles and defaults through `_compression`. The outline is a separate, intentionally compact text view; use `spec` or `detail: "full"` for exact records.
- `coverage.subtreeComplete` distinguishes a complete deep read from exhausted pagination at a shallow depth. Counts describe the returned page, not unread descendants.
- Pass `outputPath` on a fresh request to save **all pages of the requested scope** as raw JSON and return only coverage/path. A shallow overview export remains shallow. Raw data is also available through the existing session cache and node-ID reads.
- `read_nodes` accepts `names: true` to add a `names` map from every variable and style id in the page to its name.
- Like other node reads, `read_nodes` accepts `detail: "full"` to bypass compact encoding and `maxBytes` to bound a page's node records.

`figma_prepare_design` now follows expanded instance pagination for text and reports separate text/asset coverage. Default compact output omits the redundant `colorPalette`; use `detail: "full"` to retain it. Pass `outputPath` to save the grounding pack plus raw design records outside context. Asset export caps and failures are reported; exported icons do not imply all assets were inspected.

## 💻 Development & Testing

```bash
# Run server in debug mode
cargo run

# Build optimized release binary
cargo build --release

# Run regression tests with Node.js 22+
npm ci
npm run test:plugin
cargo test --locked
npm run test:sessions

# Rebuild Figma plugin bundle (if plugin-src/ is modified)
node scripts/build-plugin.js

# Codegen fidelity: compare generated HTML's rendered layout and styles with the spec
npm run accuracy                                  # bundled fixture
npm run accuracy -- path/to/context.json --all    # your own get_design_context dump
npm run test:fidelity                             # the same regression gate CI runs
```

The benchmark needs Node.js 22+ and headless Chrome (`CHROME_PATH` to override).
After dependencies are installed it needs no network: the generated page uses
locally compiled, locked Tailwind CSS and pinned Lato Latin fonts for the test.
It reports **layer coverage** (visible node IDs found, excluding hidden/mask
subtrees and layers without IDs) separately from matched **layout/style checks**.
Custom fonts fall back to Lato and their text box sizes are not scored; this is
not screenshot pixel comparison. CI requires 100% coverage and at least 98% of
measured layout/style checks on the bundled fixture. For custom dumps, use
`--min <percent>` and `--min-coverage <percent>` to set the two thresholds.

---

## 📄 License

MIT © [BuiHung1612](https://github.com/BuiHung1612) — Free to use, modify, and distribute. See [LICENSE](LICENSE) for details.
