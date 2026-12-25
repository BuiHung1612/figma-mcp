# Changelog

## [Unreleased]

## [10.5.0] — 2026-12-25

### Added
- `create`, `render` and `modify` take `fillVariable`, `strokeVariable`, `variables: { field: name }` and `textStyle`. On icons the colour goes to the vectors.
- `figma.query` returns the text, fill colour and source component of each node, and says when the limit left matches out.
- `get_local_components` accepts `query`; it filters before the limit is applied.
- The plugin window can be minimized to a small bar with the file name and connection status. The state is remembered.
- `figma_write` reports the time spent per operation when it waited on Figma for a second or more, and warns when a script draws more than 20 blur effects.

### Fixed
- `setReactions`, `getReactions`, `removeReactions` and `setScrollBehavior` were documented but had no plugin handler. They now work, and a test compares the sandbox operations with the plugin handlers.
- An `async` function with `...rest` parameters no longer crashes the script worker (boa_engine 0.21).
- When a script crashes, times out or hits an engine limit, the server now removes the nodes it had created.
- `setupDesignTokens` fails when a mode cannot be added or a value names an unknown mode. It used to overwrite the default mode silently.
- `create` applies `fills`, a `VECTOR` without a size keeps the path's own size, and `modify` applies `strokeWeight` without `stroke`.
- Binding `cornerRadius` or `padding` to a variable covers all four corners or sides, not only the first.

### Faster
- `render`, `batch` and `query` yield to Figma's UI about every 8 ms, and `query` stops at its limit instead of walking the whole page.
- `figma.byKey` uses Figma's plugin-data lookup instead of testing every layer on the page.
- Long reads and writes no longer stall while the Figma window is hidden or the screen is locked.
- Variables and text styles are listed once per script instead of once per binding by name.
- Screenshots and exports move the canvas only when the first image comes out blank.


## [10.4.1] — 2026-12-18

### Added
- Managed macOS installations now show same-major bridge updates in the Figma plugin. An explicit click stages and verifies the official binary, restarts only the bridge's service, and restores the previous binary if the new one fails its health check. Other installation modes keep the command-line update path.

### Fixed
- The Windows plugin CI now checks documentation independently of Git checkout line endings. The v10.4.0 tag did not publish; its changes are included here.
- Name-only Figma reads and verification no longer select an arbitrary duplicate from the index. The bridge returns candidate IDs, pages and paths; choose an explicit `nodeId` for reliable repeat reads.
- A failed write batch now reports completed operations, candidate IDs, the failed operation and what was skipped. Edits to existing nodes can remain; inspect the canvas before retrying.
- Production write scripts no longer run in the daemon if their isolated worker cannot start.
- Source setup, registry metadata and install commands now consistently use `figma-rust-mcp`; the existing GitHub URL and legacy service migration remain supported.

### Faster index search
- Select only the requested, deterministically ordered hits and reuse shared parent-scope checks. In a local A/B with two simulated tabs and 100,000 nodes each, warm section-search p95 fell from 99–107 ms to 36–41 ms. This is a synthetic bridge benchmark, not a Figma Desktop measurement.

### Verification
- The offline HTML benchmark checks layer coverage separately from layout and style. The bundled checkout fixture achieved 150/150 layers and 975/979 layout/style checks; four widths differ and one proprietary-font layer uses a pinned fallback.
- CI includes plugin index, queue, write and token suites and checks the HTML fidelity gate before publishing.

## [10.3.0] — 2026-12-09

### Added
- **`sharedDir`** (with an absolute `outputPath`): `tokens.css`, `fonts.css` and `assets/` (SVG/PNG, deduplicated by content) are written once and merged across calls; pages only link them, so a font or token is changed in one file. A frame page drops from ~370 KB to ~26 KB.
- **Section-based background index.** The plugin scans the active page one top-level section at a time, to full depth with instances expanded (geometry, text, font family/size/weight, fill, component name, bound variable names), in 8 ms slices that yield to the UI and pause while an MCP or user operation is queued or running. An edit during a scan does not abort it: the section finishes and is scanned again once the document is quiet. New operations `index_refresh` (queues and returns at once; `id` re-scans one section) and `index_status`; progress shows in the plugin UI and in `figma_read index_status` (`index.coverage`, per-section state). Older plugins keep the depth-0 index.
- The component catalogue is collected one page at a time in the background (progress per page) instead of one 40 s stall, and is refreshed when a component is created, renamed or deleted.

### Changed
- **The background index is opt-in.** The plugin no longer scans sections on startup, reconnect, selection or edits: designers hand over a fresh Draft each time, so a pre-built index is rarely reused and costs minutes of plugin time. Searches go to the plugin live (about half a second on average). `figma_read refresh` (or the plugin's manual re-index) turns the section scanner on for the session. Also: the index-level `dirty` flag now clears once every section is clean, a patch gap dirties all sections, and indexed search no longer allocates per node.
- **`figma_to_code` is HTML-only** and now writes a complete page: real exported SVG/PNG assets, literal font fallbacks, `<br>` for Figma line breaks, centred max-width layers, 1px outlines, no `absolute`/`relative` clash.
- **Tokens become CSS variables.** Colours, uniform radii, gaps and uniform padding bound to a token are `var(--token)`; a value that differs in the node's own variable mode points at a mode variable (`--radius-8--mobile`). Without a token table or a matching mode the literal stays.
- **Breaking:** `figma_to_code` no longer emits `react-shadcn`, `vue-tailwind`, `react-native`, `swiftui` or `clean-spec`; use `react-tailwind` or `html`. `target: "project"` supports those two as well.
- The index keeps one entry per page and merges section scans into it instead of replacing it; the 50k node cap is a 300k total with an explicit `nodesTruncated`, bulk nodes no longer store a duplicate snapshot, and `text_style` is one merge shared by scans and patches (a rename no longer drops font info).
- `figma_read refresh` re-queues the background scan and returns immediately with status (`nodeId` re-scans that section); an older plugin still runs the blocking scan.

### Fixed (figma_to_code)
- Shared `tokens.css`/`fonts.css` merges no longer delete hand edits: the tool writes only a `/* figma_to_code:begin */ ... end */` block (one `:root`, one rule per `.ff-*`) and keeps every other byte; an old unmarked file is migrated leniently (multi-declaration lines too) and anything unrecognised is kept.
- Font classes for non-ASCII or punctuated names (`思源黑体`, `微软雅黑`) no longer collapse into one `ff-font`: such names get a stable hash, so the same family has the same class on every page.
- Two concurrent writes of the same content into `assets/` no longer collide on a shared temp file; temp files are unique and removed on error.
- A selected root frame with a photo background now exports its image fill and renders it as the background with its children kept.
- A gradient over an image fill on a layer with children is no longer replaced by the image: both go into one `background:` in paint order.
- A TEXT layer with an image paint stays text instead of becoming a PNG.
- `tokens.css` no longer reports a changed value when only whitespace differs (`--a: 1px;` vs `--a:1px;`).
- A childless TILE image no longer gets conflicting `bg-repeat bg-cover` classes.
- Image scale modes FILL/FIT/TILE are honoured; a crop, transform, rotation or paint opacity that the original file cannot reproduce falls back to the rendered PNG (childless) or is listed in the head comment (layer with children).
- With `sharedDir`, an image over 25 MB is left out with a note instead of failing the call, and the per-page token state is cleared even if generation panics.

### Fixed
- An image fill under other layers (a hero photo with text on it) was dropped; it is now exported as the original image and becomes that layer's background with its children kept.
- A padding or radius token was applied to the whole box when only one side/corner was bound to it; the plugin now reports a padding/radius token only when every side/corner is bound to the same variable. The wrap row gap no longer takes the item-gap token.
- Exported icons, logos and image tiles now carry `data-node-id` like every other layer.
- Font families are sanitised: no markup can leave the font class or rule, names that differ only by punctuation no longer overwrite each other.
- File links are URL-encoded and the shared folder is canonicalised first (spaces, `#`, symlinks); no relative link is written across drives.
- Shared files: a read error other than "not found" is an error instead of being treated as empty, writes go through a temp file under a lock, assets with a hash collision are not overwritten, and a changed token value is reported in the page head.
- Notes in the head comment cannot close it early; the tool description now matches behaviour (sharedDir, opacity/gradients/effects stay literal, masks only clip to the parent box).
- A segment colour that is still a `var()` in multi-style text is dropped instead of emitting an undefined variable.
- `framework: react-tailwind` is rejected for components (it is for target=project); `sharedDir` needs html.
- One component set with duplicate variants ("Component set for node has existing errors") no longer fails reading every frame that uses it.
- Batch and `nodeIds` fan-out route every item like a standalone call (subtree, typography, search_*, rules, index_status, inspect_node with `nodeIds`), run at most 6 at a time, ignore item-level `sessionId`/`taskId`, and write one file per node with `outputPath`. Exports and refresh cannot be batched.
- Tab locks are per Figma document, so two tabs of one file no longer run together; `op`/`action`/`command` aliases and every exporting operation take the tab exclusively.
- The `# MODES` line now appears for real `get_spec` data, including a semantic variable that aliases a mode-dependent primitive. `# TRUNCATED` flags outlines cut by the plugin's 50000-node budget; an expired cursor restarts the read once and the plugin keeps 64 cursors.
- Token export: colliding names across collections are prefixed with the collection name, a collection without the requested mode falls back to its defaults (noted in diagnostics), and `get_variables` reports `ambiguousTokens` instead of keeping the last collection's value.
- `export_assets` requires a `nodeId` or selection and caps traversal; `get_local_components` returns `partial: true` at a 40s budget; the plugin queue waits for a running handler.
- `figma_verify_ui` counts text with `<br>`/inline children and knows Demi/Demi Bold/Book weights.
- A request that waited in the plugin queue past the bridge timeout (behind a stuck handler's grace period) is answered with an error instead of run; the bridge stamps each request with a `deadline`, so a retried write is no longer duplicated.
- A `get_local_components` scan cut at its 40s budget (`partial: true`) is no longer cached as the whole catalogue. It reports `nextPage` (continue with `fromPage`); `search_components`, `figma_read rules` and `scaffold` continue it and say `complete:false`/INCOMPLETE/`componentsPartial` when pages are still missing, and `get_unmapped_components` reports `partialComponents`.
- Token CSS names are one rule on both sides: `get_design_context` emits the collection-prefixed `var(--brand-primary)` the token export declares when two collections define a name, a `collection` filter no longer changes the exported names, and `get_variables` returns each variable's `cssName`. `figma_prepare_design` keeps names two collections define differently by `Collection/name` (`qualifiedTokens`) instead of dropping them.
- Token names with non-ASCII letters match between the plugin and the exporter: both keep letters, digits and combining marks (Devanagari viramas, Thai vowels) and drop symbols; before, the exporter dropped marks and the plugin's fallback dropped uncased scripts. A shared fixture (`tests/fixtures/token-names.json`) runs through both.
- `figma_verify_ui` `measureSnippet` reads text through nested inline elements: `<p><span>a<br>b</span></p>` is "a b" (was "ab") and `x<a>link<br>more</a>y` is "xlink morey"; adjacent inline elements get a space only when the source has one.
- `nodeIds`/`queries` fan-out file names never differ only by case (`Header`/`header` collided on case-insensitive filesystems).
- A `get_spec` read saved with `outputPath` that the plugin cut at its 50000-node budget now returns `truncated: true` and the notice in the JSON, not only in the file.
- `read_nodes` resolves variable modes once per read (the resolver map rides the cursor), fetches library variables 16 at a time, and spends at most 3s per page; when it could not resolve every mode it returns `modesUnresolved: true` (also in `coverage` and the outline header) instead of silently showing default modes.
- The per-document tab lock no longer splits when the `documentId` arrives after the tab registered (a request in flight kept one lock while the next took another), and idle locks are pruned so tabs without a `documentId` do not leak an entry each.
- `search_nodes` (both entry points) says `cached:true` only when every section in scope is scanned and clean. Otherwise it answers from the live tree with `cached:false`, `complete:false` and `coverage:{scannedSections,totalSections,dirtySections,staleSections,nodes}`; a failed live search returns the partial hits flagged `stale:true`. Results carry `pageId`, and a depth-0 page scan no longer claims completeness.
- A change on another page, an instance-override id (`I12:3;45:6`) and a created/renamed/deleted component are no longer dropped by the index: other pages keep their own index, overrides mark their owning section for a re-scan, and component changes reopen the catalogue.
- After a plugin reconnect every section is marked stale and the revision restarts at 0 (it was left at the old value, so the next patch forced a resync); stale data is still served, flagged, while it is re-scanned in the background. A tab that shows a different document (a Draft duplicated again) starts a fresh index.

## [10.2.0] — 2026-12-09

### Added
- **Many nodes in one call.** `figma_read` takes `nodeIds` (any read operation, e.g. `get_spec mode:"outline"` over every frame of a section) and `queries` (`search_nodes`); `batch` now accepts up to 30 operations and labels each result with its `target`.
- **Mode-aware tokens.** A variable resolved in a non-default mode (radius-8 is 8 on Website, 6 on Mobile) carries `mode` and `defaultValue`; MUST-CHECK lists them in a `# MODES` line. `get_variables` also returns `resolvedTokensByMode`.

### Fixed
- MUST-CHECK counted logos, dividers and large vectors as icons (now 8–64px only) and cut the list at 30 without saying so.
- `measureSnippet` double-counted icon wrappers and counted large images; it now uses the same 8–64px bounds.
- `missing_in_render` matched text as a substring ("sale" inside "wholesale"); it now matches whole words.
- `get_spec zoomIcons` exported PNGs under the shared read lock; any call that exports or zooms now takes the tab exclusively, also inside a batch.

## [10.1.0] — 2026-12-08

### Added
- **MUST-CHECK list for small UI.** `figma_read get_spec` (outline puts it first; other modes return `mustCheck`) lists every icon and shadow with its node id and exact CSS, plus a font-weight tally, and tells the agent to resolve each before coding. `zoomIcons: true` also saves 4x PNG crops of up to 12 icons. `figma_to_code`'s grounding pack carries the same instruction.
- **`figma_verify_ui` checks `box-shadow`** per layer (inset, x, y, blur, spread, colour) and reports Figma texts, icons and shadows the render lacks (`missing_in_render`, from the new `rendered` argument). Called with only `selector`, it returns a `measureSnippet` to run in the page that produces `computedStyles` and `rendered`.
- **`figma_read operation: "batch"`** runs up to 10 read operations in parallel in one call.

### Changed
- Reads on one tab now share a lock (writes, tasks, screenshots and exports stay exclusive), so parallel `figma_read` calls no longer queue behind each other.
- `libc` is a macOS-only dependency.

### Removed
- The plugin **Bench** tab, `POST /benchmark` and `npm run bench` / `scripts/bench*.mjs`. Server RAM and index stats stay in `/health` and the Usage tab.
- Changelog entries before 9.0.0 (kept in git history and tags).

## [10.0.0] — 2026-11-18

### Breaking
- **Strict parameters.** `create`, `modify`, `clone`, `instantiate`, `delete`, `resize`, `detach` and `render` throw on an unknown key, a removed key, or a key that does not fit the node (`fontSize` on a frame, `layoutMode` on a rectangle) — before changing anything. `modify` no longer returns `ignored`.
- **One sizing control.** `layoutAlign`, `layoutGrow`, `primaryAxisSizingMode` and `counterAxisSizingMode` were removed from create/modify; use `layoutSizingHorizontal` / `layoutSizingVertical` (`"FIXED" | "HUG" | "FILL"`). An auto-layout frame without width/height hugs that axis (per axis now — before, a missing width set the *primary* axis to AUTO even in vertical frames).
- **No font fallback.** A font family or style that is not installed throws instead of silently becoming Inter Regular. `fontWeight` is matched to the family's own style names ("SemiBold" → "Demi Bold" in Avenir Next); a weight the family lacks throws with the styles it has. `create` now honours `fontFamily` — it was ignored and every new text was Inter.
- **All-or-nothing.** `figma.batch` stops at the first failing op, removes the nodes the batch created and throws `batch op N (op) failed: …`; it returns the array of results instead of `{ results, total, succeeded }`. A `figma_write` script that throws removes the nodes it created (edits to existing nodes stay).
- **One node shape.** Write ops, `query`, `getNodeById`, `getChildren` and `getPageNodes` return `{ id, name, type, parentId, childIds, x, y, width, height, key?, layoutPositioning?, warnings? }`. `getNodeById` no longer returns CSS/layout detail — use `getNodeDetail`.
- **Sandbox names are camelCase.** `get_page_nodes`, `get_variables`, `get_styles`, `ensure_library`, `set_viewport`, `zoom_to_fit`, `loadAllPagesAsync`, `loadFontAsync`, `getNode`, `getCurrentPage`, `append` and the other snake_case helpers were renamed (`getPageNodes`, `getVariables`, …, `loadAllPages`, `loadFont`, `getNodeById`, `status`, `modify({ parentId })`). Old names and Figma Plugin API calls (`figma.createFrame()`, `figma.currentPage`) throw with the replacement.
- `delete` takes `id` or `ids` only (no name lookup), checks every id before removing any, throws on component masters without `force: true`, and returns `{ deleted, alreadyGone }`. `create`/`instantiate` no longer resolve `parentId` by name; `instantiate` throws on overrides for layers that do not exist.
- The docs quick start reads the file's variables, styles and components instead of creating a dark "Design Tokens" palette and a "🎨 Design Library" frame in every file.

### Added
- `figma.render(tree, { parentId, insertIndex })` builds a whole tree in one call (up to 500 nodes); `{ type: "ICON", name }` nodes are fetched and drawn as SVG. Returns `{ root, ids }` mapping each `key` to its node id.
- `key` on create/render/clone/instantiate/modify and `figma.byKey(key, { parentId })` to find nodes across `figma_write` calls; clones drop copied keys.
- `figma.detach({ id })` turns an instance into a frame.
- `warnings` on create results for accepted-but-ineffective input (x/y inside auto-layout).

- `modify` moves nodes (`parentId`, `insertIndex`) and sets `layoutPositioning`, `textAutoResize`, `textAlignHorizontal`, `textDecoration` and `fills` (`[]` clears). `create` takes `layoutPositioning: "ABSOLUTE"` for overlays inside auto-layout.
- `clone` returns `idMap` (source id → copy id for every copied layer) and accepts `insertIndex`.
- `query({ deep: true })` lists every descendant; `figma.listAvailableFonts({ query })` and `figma.loadFontAsync({ family, style })` in the sandbox.
- Icon names accept a library prefix: `figma.loadIcon("lucide:map-pin")`.

### Fixed
- `modify` silently dropped keys it does not support; they now throw (see Breaking).
- Every `figma_write` call is one Figma undo step. Before, Ctrl+Z reverted everything the agent had drawn.
- `setComponentProperties` (and component-property binding) failed on every variant instance with "Can only get component property definitions of a component set or non-variant component".
- `search_nodes` with `nodeId`, or on a partly indexed file, returned nothing; it now searches the live tree by name and text.
- `read_nodes` with an empty `cursor` failed with "Cursor expired" instead of starting a new read.

## [9.1.1] — 2026-10-29

### Fixed
- `get_spec mode:"outline"` repeated the full style line and every text of a collapsed block, even when its copy matched the first occurrence. Collapsed blocks now print type, name and size, and list their text only when it differs. A 27-frame, 4,968-node checkout section drops from 110k to 81k characters.

## [9.1.0] — 2026-10-29

### Added
- `figma_read get_spec mode:"outline"`: the whole subtree as one line per layer — text styles, auto-layout spacing, fills, borders, radius, effects — with bound variable and text-style names (library ones included). Vectors are pruned, icons and device chrome collapse to one line, and repeated blocks keep only their head line and copy. A 110-node mobile screen goes from 56k characters (`mode:"spec"`) to 5.9k.
- `read_nodes names:true` returns a `names` map resolving every variable and style id on the page to its name.

## [9.0.0] — 2026-10-13

### Breaking
- **Plugin pairing.** The plugin loader must carry the token setup writes to `~/.figma-rust-mcp/plugin-token`. Upgrading with `npx -y figma-rust-mcp@latest --init` (a v8 `--upgrade` stays on v8) refreshes the installed loader; a loader imported from `plugin.zip` or the repo shows **Not paired** until `npx -y figma-rust-mcp@latest --setup-plugin` is run.
- **Absolute paths over HTTP.** Agents connected through `/mcp` or `/sse` (every agent setup configures) must pass absolute `outputPath`, `iconDir`, `imageDir` and `projectDir`; relative ones are rejected with an explanation. `--stdio` clients are unchanged.
- **Loopback only.** The bridge no longer answers on LAN addresses, and browser requests from other origins are refused.
- **Windows service** moves from a scheduled task to the per-user `Run` key; the v9 install migrates it. The old task is removed.
- Removed `--register-scheme` and the `figma-rust-mcp://` URL scheme, the `/assets/*path` route and `GET /clear` (use `POST`).

### Security
- The bridge listened on `0.0.0.0`, so any machine on the same network could drive Figma through `/mcp` and `/exec`. It now binds `127.0.0.1` and `::1` only.
- Plugin pairing: setup writes a secret to `~/.figma-rust-mcp/plugin-token` and into the installed plugin loader. `/ws`, `/poll`, `/response` and any request from the plugin origin (`null`, which any site can also send from a sandboxed iframe) must carry it. Native MCP clients are unaffected. An already installed loader is refreshed by `--upgrade`/`--init`; one imported from elsewhere shows **Not paired** until `npx -y figma-rust-mcp@latest --setup-plugin` is run.
- The bridge rejects requests whose `Host` is not loopback (DNS rebinding) and browser requests from origins other than the Figma plugin, `figma.com` and `localhost`. `/clear` is POST-only.
- Removed the `/assets/*path` route: nothing wrote to its folder, and on Windows a drive path (`C:\…`) let it read any file.
- `figma.loadImage` downloads are capped at 20 MB and icons at 256 KB instead of buffering any size into memory. Icon names are limited to letters, digits, `-` and `_`, so `../` can no longer pull an arbitrary npm package's SVG.
- The prebuilt binary is verified against the release's `SHA256SUMS.txt`; the fallback to the `latest` release (possibly another major) is removed.

### Fixed
- Ops handed to a long poll that had already timed out or been aborted were dropped, so the agent waited out the full 60–90s timeout; they now stay queued.
- Acks and replies still in flight on a replaced WebSocket were discarded on reconnect, losing results or running a write twice. They are processed, and the plugin runs each op id once.
- An op whose caller disconnected stayed pending forever: the session never expired, `task=end` refused, and the write ran whenever the plugin reconnected. Cleanup now always runs; a failed `task=start` always releases its frame.
- A WebSocket disconnect (sleep, plugin restart) deleted the session, its index and its tasks within about a minute instead of 30 minutes.
- `figma_write` scripts run in a separate worker process with a 1 GB heap cap. Before, a script could exhaust memory and kill the daemon (`"x".repeat(2**31)`), and one that outlived the 300s deadline (nested loops slip past the per-loop limit) kept a thread and a CPU core busy forever; the worker is now killed at the deadline. Overhead is about 5 ms per call.
- A `figma_write` script returning a cyclic or very deeply nested object overflowed the stack and killed the daemon. Such results now come back as an explanation; ordinary results are unchanged.
- `figma_prepare_design only=assets` overwrote an existing `index.ts` barrel with this batch only; it now appends missing exports. Icon names starting with a digit produce valid identifiers.
- `figma_prepare_design only=assets` reported `success: true` when folders or files could not be written; it now lists `errors`, plugin `failures` and `truncated`.
- Setup wrote agent configs in place, so a crash could truncate `~/.claude.json` or VS Code's `mcp.json`; writes now go through a temp file and rename (symlinked dotfiles stay symlinked).
- Codex setup replaced the whole `[mcp_servers.figma-rust-mcp]` table, dropping keys such as `startup_timeout_sec`, and appended a duplicate table when the header had a trailing comment. Only `url`/`command`/`args` are replaced now.
- Saving a Figma file key in the plugin cleared the server's runtime version and operation list for that tab.
- Windows: the background service is registered under the per-user `Run` key instead of an `ONLOGON` scheduled task, which needs an elevated shell ("Access is denied"). A failed service install no longer aborts quick setup before agents are configured. Uninstall stops the running server.
- macOS uninstall used `pkill -f figma-rust-mcp`, which also killed `tail -f` on its logs or an editor with the repo open; it matches the process name only.
- An interrupted extract left a truncated cached binary that every later run failed on, and two `npx` processes starting together overwrote each other's download. Downloads now extract in a private folder and publish with one rename; a stalled download times out after 30s.
- Paths with spaces, quotes or `%` broke the systemd unit, the PowerShell unzip fallback and the launchd plist.
- Exports without `outputPath` piled up in the shared temp folder forever; they now go to `~/.figma-rust-mcp/exports` and files older than a day are pruned. The design-pack preview no longer uses a predictable `/tmp` name.
- Icons: a network error on one library silently fell through to another library's style; only a 404 falls through now, with a 5s timeout per library.
- Plugin: the reply replay cache is capped at 8M characters, a re-sent op is replayed from it once answered, and a request reaching a reloaded runtime is answered with an error instead of timing out.
- `figma_read export_node` ignored `outputPath` and returned the full base64.
- `figma_status task=start|end` panicked when the session expired while waiting for the tab lock.
- A panic anywhere in the daemon aborted the whole process (`panic = "abort"`), so the existing "Execution task panicked" handling never ran. Panics now stay in the failing request.
- `figma_write` code that closed the async wrapper early (`})(); (() => {`) panicked the executor; its completion value is now returned.

### Removed
- The `figma-rust-mcp://` URL scheme and `--register-scheme`. Nothing opened it, yet every server start rewrote an app bundle and ran `lsregister` (macOS) or three `reg.exe` calls (Windows).

### Changed
- Over HTTP (`/mcp`, `/sse`, how setup configures every agent) the server cannot see the client's folder, so relative `outputPath`, `iconDir`, `imageDir` and `projectDir` (including their defaults) are rejected with a message asking for absolute paths. Before, they resolved against the daemon's working directory, which is `/` for the background service. Tool schemas say so.
- Release binary 12.7 → 11.9 MB and 7.5 → 6.7 MB RSS (fat LTO, one codegen unit, trimmed tokio/tower-http features, unused `url` crate removed).
- npm package no longer ships `scripts/` (test and bench files).
- CI fails when the committed plugin bundle is stale.

Older releases: see git tags and history.
