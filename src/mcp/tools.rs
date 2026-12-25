use super::protocol::ToolDefinition;
use serde_json::json;

pub fn get_tools() -> Vec<ToolDefinition> {
    let mut tools = vec![
        ToolDefinition {
            name: "figma_status".to_string(),
            description: "Check the Figma plugin connection, plugin/server version, connected tabs (sessionId) and bridge stats. Call first; with several tabs open, pass the sessionId of the right file to every later call. `task` reserves a frame for one AI task: task='start' + frameId returns a taskId to pass to every later call (writes are confined to that frame); task='end' + taskId releases it; task='list' shows reservations. The reply also shows the current selection (ids, names, sizes) so 'this frame' needs no extra read.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "task": {"type": "string", "enum": ["start", "end", "list"], "description": "Frame reservation action (optional)."},
                    "frameId": {"type": "string", "description": "task=start: independent FRAME under PAGE/SECTION, without component definitions."},
                    "taskId": {"type": "string", "description": "task=end: the taskId returned by start."},
                    "sessionId": {"type": "string", "description": "Exact tab ID; required for task actions when multiple tabs are connected."}
                },
                "required": []
            }),
        },
        ToolDefinition {
            name: "figma_read".to_string(),
            description: "READ anything from Figma; many reads run in ONE call (see 'Many nodes at once'). Never read frame after frame.

To implement a design: get_spec mode='outline' on each frame (one line per layer: text styles, auto-layout gap/padding, fills, borders, radius, shadows, bound variable and text-style names; vectors pruned, repeats collapsed; 2-6k chars where mode='spec' gives 50k+). Its header is a MUST-CHECK list of icons (8-64px, with ids), shadows (exact CSS) and font weights, plus a '# MODES' line when variables resolve in a non-default mode. Check every item; zoomIcons=true saves 4x PNG crops of up to 12 icons; outputPath saves the outline to a file. mode='overview' (depth 2, section ids) is for discovery on large files, then 'spec'/'detail' per section; continue nextCursor with the same sessionId.

VARIABLE MODES: one token can hold different numbers per mode (radius-8 is 8 in Website, 6 in Mobile). The number printed in outline/spec (r6(radius-8)) is the value resolved for that node's own mode: use it, never the Website value or a value guessed from the token name. get_variables returns values for every mode (valuesByMode) and resolvedTokensByMode; get_tokens with format exports one theme block per mode.

MANY NODES AT ONCE: nodeIds=[...] runs one read operation over many nodes (e.g. {operation:'get_spec', mode:'outline', nodeIds:[every frame of a section]}); queries=[...] runs several search_nodes; operation='batch' + operations=[...] (max 30 argument objects) mixes different reads. Items are routed exactly like standalone calls (get_spec, read_nodes, inspect_node, subtree, typography, search_*, index_status, rules, get_* ...) and at most 6 run at once. Results come back as {results:[{operation, target, ok, result, savedTo?}]}; one failure does not stop the others. CANNOT be batched or fanned out: batch, refresh, screenshot, export_image, export_svg, export_node, export_assets, export_icons (call them on their own). Item-level sessionId/taskId are ignored in favour of the outer call's. With outputPath and nodeIds, one file per node is written (the node id is inserted before the extension).

Other operations. Nodes: get_selection, read_nodes (flat raw records; fields, expandInstances, includeHidden, names=true), inspect_node (CSS, layout, tokens, typography; defaults to selection; takes nodeIds), scan_design, get_css. Search (in-memory index): search_nodes, search_components, search_styles, search_variables, subtree, typography, index_status, refresh. Design system: rules, get_styles, get_variables, get_tokens, get_local_components, get_component_map. Export: screenshot (withAnnotations for numbered boxes), export_image (png/jpg), export_svg; outputPath saves to disk.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "operation": {
                        "type": "string",
                        "enum": [
                            "get_selection", "read_nodes", "inspect_node", "get_spec", "get_page_nodes", "scan_design", "get_css",
                            "search_nodes", "search_components", "search_styles", "search_variables", "subtree", "typography", "index_status", "refresh",
                            "rules", "get_styles", "get_variables", "get_tokens", "get_local_components", "get_component_map", "get_unmapped_components", "get_viewport",
                            "screenshot", "export_image", "export_svg", "batch"
                        ],
                        "description": "read_nodes returns flat nodes {schemaVersion, nodes, nextCursor, complete}; instances stay opaque unless expandInstances.",
                    },
                    "nodeId": { "type": "string", "description": "Target node; omit for the selection." },
                    "nodeName": { "type": "string", "description": "Alternative to nodeId." },
                    "fields": { "type":"array", "items":{"type":"string","enum":["geometry","content","text","style","layout","tokens","component"]}, "minItems":1, "description":"Node field groups; default geometry, content." },
                    "depth": { "oneOf":[{"type":"integer","minimum":0,"maximum":256},{"type":"string","enum":["full"]}], "description":"Default: page 0, frame full." },
                    "limit": { "type":"integer", "minimum":1, "maximum":500, "description":"Nodes per page (default 200, max 500); search_nodes results (default 30, max 100); search_styles/search_variables (default 50, max 200); get_local_components (default 200, max 500). Larger values are clamped." },
                    "cursor": { "type":"string", "description":"nextCursor from the previous page; send with limit only." },
                    "expandInstances": { "type":"boolean", "description":"Read instance children (default false; scan_design true)." },
                    "includeHidden": { "type": "boolean", "description": "Include hidden layers (default false)." },
                    "detail": { "type": "string", "description": "get_spec, read_nodes, inspect_node, get_selection: 'compact' (default) is lossless _compression when smaller, see _compression.decode; 'full' is the raw payload." },
                    "precision": { "type": "string", "enum": ["exact", "rounded"], "description": "get_selection/scan_design only: rounded uses integer geometry (get_spec and read_nodes are always exact)." },
                    "maxNodes": { "type": "number", "description": "get_selection/scan_design only: node budget; truncation sets meta.nodesTruncated. get_spec pages with limit/maxBytes/cursor instead." },
                    "absolute": { "type": "boolean", "description": "get_selection: absoluteBoundingBox on every node." },
                    "mode": {"type":"string","enum":["overview","spec","detail","outline"],"description":"get_spec: overview (default, depth 2), spec (one section deep), detail (one node), outline (whole subtree as one line per layer: text styles, spacing, colors with token names; vectors pruned, repeated siblings collapsed — the cheapest way to implement a design)."},
                    "maxBytes": {"type":"integer","minimum":1024,"maximum":1000000,"description":"get_spec page byte target (default 24000)."},
                    "query": { "type": "string", "description": "search_* text; for get_local_components, keeps components whose name, set or description contains it." },
                    "nodeType": { "type": "string", "description": "search_nodes type filter (FRAME, TEXT, INSTANCE...)." },
                    "styleType": { "type": "string", "enum": ["PAINT", "TEXT", "EFFECT"], "description": "search_styles filter." },
                    "collection": { "type": "string", "description": "search_variables collection filter." },
                    "includeComponents": { "type": "boolean", "description": "refresh: also index the component catalogue." },
                    "format": { "type": "string", "enum": ["png", "jpg"], "description": "export_image format (default png)." },
                    "scale": { "type": "number", "description": "screenshot (default 1) / export_image (default 2) scale." },
                    "operations": { "type": "array", "maxItems": 30, "items": {"type": "object"}, "description": "operation=batch: up to 30 figma_read argument objects (no batch, refresh or exports) run at most 6 at a time in one call; returns {results:[{operation, target, ok, result}]}." },
                    "nodeIds": { "type": "array", "items": {"type": "string"}, "description": "One read operation (get_spec, read_nodes, inspect_node, get_css, subtree, typography, ...; not exports/refresh) over many nodes in ONE call, same other arguments, e.g. {operation:'get_spec', mode:'outline', nodeIds:[...]} for every frame of a section. Prefer this to one call per node." },
                    "queries": { "type": "array", "items": {"type": "string"}, "description": "operation=search_nodes: several queries in one call." },
                    "zoomIcons": { "type": "boolean", "description": "get_spec mode=outline: also save 4x PNG crops of up to 12 icons and list their paths." },
                    "withAnnotations": { "type": "boolean", "description": "screenshot: numbered bounding-box overlays." },
                    "outputPath": { "type": "string", "description": "Save exports or the full get_spec scope to this file; returns the path. Absolute path." },
                    "sessionId": { "type": "string", "description": "Target a specific Figma file/tab when multiple are connected. Omit when exactly one tab is connected; with several tabs an exact sessionId is required (automatic tab switching is disabled)." }
                },
                "required": ["operation"]
            }),
        },
        ToolDefinition {
            name: "figma_write".to_string(),
            description: "Run JavaScript that creates or modifies designs through the `figma` object (all calls return Promises; await them; return a value to get JSON back). figma.render(tree) draws a whole keyed tree (up to 500 nodes, ICON nodes included) in one call and returns {root, ids} mapping each key to a node id; figma.byKey(key) finds those nodes in later calls without re-reading the tree. Also create/modify/delete/clone/instantiate/detach, figma.batch([...]) for many ops in one call, auto-layout, variables (bind existing tokens, not hex) and text styles, components and variants, prototyping and icons (loadIcon('lucide:map-pin')). Keys are checked strictly (an unknown or misplaced key throws before anything changes), a failing call or batch attempts to remove the nodes it created, but prior changes to existing nodes may remain. Inspect the reported IDs before retrying; do not rerun a failed batch wholesale. To find or inspect existing nodes first, use figma_read with nodeIds/queries/batch instead of looping reads inside the script. Call figma_docs first for the rules and API. Sandboxed: no require, fetch, fs or network.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "code": {
                        "type": "string",
                        "description": "JavaScript using figma.render(), figma.create(), figma.modify(), figma.byKey(), etc."
                    },
                    "sessionId": {
                        "type": "string",
                        "description": "Target a specific Figma file/tab when multiple are connected. Omit when exactly one tab is connected; with several tabs an exact sessionId is required (automatic tab switching is disabled)."
                    }
                },
                "required": ["code"]
            }),
        },
        ToolDefinition {
            name: "figma_docs".to_string(),
            description: "Design rules and API for figma_write. Call with no section before drawing (quick start + rules); load layout (auto-layout, buttons, cards, mobile), api (create/modify/delete/clone/batch/render, pages, prototyping, reading nodes with figma_read), tokens (variables, multi-mode, text styles), icons or rules (spacing, radius, shadow, states) when needed.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "section": {
                        "type": "string",
                        "enum": ["rules", "layout", "api", "tokens", "icons"],
                        "description": "Omit for quick start + rules."
                    }
                },
                "required": []
            }),
        },
        ToolDefinition {
            name: "figma_prepare_design".to_string(),
            description: "PRIMARY first step when the user gives a Figma link or asks to build/update frontend code from Figma. One-call grounding pack: (1) high-res screenshot, (2) all SVG icons exported into your project assets folder with import statements, (3) visible text read through expanded, paginated instances with explicit coverage, (4) existing codebase components matched to the node. Its checklist and instruction tell you to match every icon, shadow and font weight exactly. Follow it with figma_read get_spec mode='outline' (nodeIds for several frames) to get the exact per-layer values, because resolvedColorTokens in this pack is the default mode only: a frame in a non-default mode (Mobile) can differ, so trust the numbers printed in the outline. only='assets' just exports SVG icons (iconDir) and raster images (imageDir) with an index.ts barrel; only='components' just lists codebase components and matches nodeId against them. outputPath saves the pack outside the context; detail='full' keeps colorPalette.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "detail": {"type":"string","enum":["compact","full"],"description":"Default compact omits the duplicate colorPalette; full retains it."},
                    "outputPath": {"type":"string","description":"Save the grounding pack and raw design nodes to JSON outside model context; return coverage, screenshot path and warnings only. Absolute path."},
                    "nodeId": {
                        "type": "string",
                        "description": "Target Figma frame / screen node ID (omit to use active selection)."
                    },
                    "iconDir": {
                        "type": "string",
                        "description": "Project directory where SVG icons should be exported (e.g. 'src/assets/icons' or 'assets/images'). Default: 'src/assets/icons'. Absolute path."
                    },
                    "only": {"type": "string", "enum": ["assets", "components"], "description": "Run one part only: assets export or codebase component matching."},
                    "imageDir": {"type": "string", "description": "only=assets: directory for raster images (default 'public/images'). Absolute path."},
                    "createBarrel": {"type": "boolean", "description": "only=assets: write an index.ts barrel in iconDir (default true)."},
                    "projectDir": {
                        "type": "string",
                        "description": "Base directory of your project for component discovery (default: '.'). Absolute path."
                    },
                    "sessionId": {
                        "type": "string",
                        "description": "Target a specific Figma file/tab."
                    }
                },
                "required": []
            }),
        },
        ToolDefinition {
            name: "figma_to_code".to_string(),
            description: "Convert a Figma node (frame, component, section or selection) into an HTML page (Tailwind via CDN) that is faithful to the design: static, the frame as given, no behaviour or responsiveness added (convert a desktop and a mobile frame separately). HTML is the only supported component output. Icons, logos and other vector artwork are exported as their real SVG; image fills as the original image (an image under other layers, the root frame included, becomes that layer's background in one `background:` with its gradients above it, and keeps its children; FILL/FIT/TILE are honoured, a crop, image transform, rotation or paint opacity on a layer with children is not reproduced and is listed in the head comment, a childless one is exported as its rendered PNG; text is never turned into an image; images over 25 MB are left out and listed); assets that cannot be exported are listed in a comment in the page's head, never faked. Colours, uniform radii, gaps and uniform padding bound to a design token are written as var(--token), and a value that differs in the node's own variable mode points at a mode variable (radius-8 is 8 on Website, var(--radius-8--mobile)=6 on Mobile) so every page is exact and a token changes in one place; fills or strokes with their own opacity, gradients, effects, mixed-side padding/radius and tokens not found stay literal. Mask layers only clip to their parent's box (the mask shape is not reproduced). Every layer and exported asset has data-node-id for figma_verify_ui; font families get safe font classes with fallback stacks. Without sharedDir the page is one self-contained file (images up to ~400 KB are embedded as data URIs, larger ones are left out and listed); with sharedDir (absolute folder) plus an absolute outputPath, tokens.css, fonts.css and assets/ (SVG/PNG/JPG files, deduplicated by content) are written once in that folder, merged across calls, and every page only links them by relative path; if an earlier page's token value changed, the comment says so. outputPath saves the page (open it in a browser to compare with figma_read screenshot). Exports assets, so it runs exclusively on the tab. Also: target='tokens' exports variables/styles as css (one :root block plus a [data-theme=<mode>] block per extra mode such as Mobile), tailwind, typescript, w3c or json (format); target='project' scaffolds a design system (globals.css, tailwind.config.ts, one component per local component; React or HTML). Check the result with figma_verify_ui.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "nodeId": {
                        "type": "string",
                        "description": "Target Figma node ID. Omit to use the current canvas selection."
                    },
                    "nodeName": {
                        "type": "string",
                        "description": "Target node name (alternative to nodeId)."
                    },
                    "framework": {
                        "type": "string",
                        "enum": ["html", "react-tailwind"],
                        "description": "Component conversion output: 'html' only (default). 'react-tailwind' is accepted only by target=project."
                    },
                    "componentName": {
                        "type": "string",
                        "description": "target=project only: component name. Ignored for HTML."
                    },
                    "outputPath": {
                        "type": "string",
                        "description": "Optional absolute file path to save the HTML page (e.g. '/abs/path/success.html')."
                    },
                    "sharedDir": {"type": "string", "description": "Absolute folder for the shared tokens.css, fonts.css and assets/ (SVG/PNG files, deduplicated by content). Needs an absolute outputPath; pages link them by relative path. Re-running adds to the files."},
                    "target": {"type": "string", "enum": ["component", "tokens", "project"], "description": "component (default): one node to code. tokens: design tokens file. project: scaffold design system."},
                    "format": {"type": "string", "enum": ["css", "tailwind", "typescript", "w3c", "json"], "description": "target=tokens: output format (default css)."},
                    "collection": {"type": "string", "description": "target=tokens: filter by variable collection name."},
                    "mode": {"type": "string", "description": "target=tokens: one mode (e.g. Light, Dark); omit for all modes."},
                    "prefix": {"type": "string", "description": "target=tokens: CSS variable prefix."},
                    "projectDir": {"type": "string", "description": "target=project: project root; other paths are relative to it (default '.'). Absolute path."},
                    "componentDir": {"type": "string", "description": "target=project: component directory (default 'src/components/ui')."},
                    "stylesPath": {"type": "string", "description": "target=project: global CSS path (default 'src/styles/globals.css')."},
                    "tailwindConfigPath": {"type": "string", "description": "target=project: Tailwind config path (default 'tailwind.config.ts'; skipped for html unless given)."},
                    "overwrite": {"type": "boolean", "description": "target=project: replace existing files and components already in the codebase."},
                    "limit": {"type": "integer", "description": "target=project: max components, 1-100 (default 30)."},
                    "sessionId": {
                        "type": "string",
                        "description": "Target a specific Figma file/tab when multiple are connected."
                    }
                },
                "required": []
            }),
        },
        ToolDefinition {
            name: "figma_verify_ui".to_string(),
            description: "Compare the rendered HTML/React UI with the Figma node and return a match percentage, per-property discrepancies and CSS/Tailwind fixes. Checks dimensions, padding, gap, colors, border-radius, box-shadow (per layer: inset, x, y, blur, spread, color), font size/weight/family and text transform, using the values of the node's own variable mode (Mobile radius-8 = 6). Two-step flow: (1) call with `nodeId` + `selector` only and run the returned `measureSnippet` in the page (browser evaluate); (2) call again with the snippet's `computedStyles` and `rendered` {texts, iconCount, shadowCount}. `missing_in_render` then lists Figma texts (whole-word match), icons (8-64px) and shadows the page lacks. For mixed text give `computedStyles.segments` (one CSS object per run). Re-run after fixing until nothing is missing.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "nodeId": {
                        "type": "string",
                        "description": "Figma node ID to compare against (omit to use active selection)."
                    },
                    "nodeName": {
                        "type": "string",
                        "description": "Figma node name (alternative to nodeId)."
                    },
                    "computedStyles": {
                        "type": "object",
                        "description": "Computed CSS from the browser: font-size in px, font-weight numeric, font-family, plus layout/paint properties. For mixed text provide segments as an ordered array of CSS objects matching the Figma segments. Typography is checked per node/run without rounding to standard sizes."
                    },
                    "rendered": {
                        "type": "object",
                        "description": "{texts:[string], iconCount:number, shadowCount:number} measured in the page (measureSnippet output); enables the missing_in_render report."
                    },
                    "url": {
                        "type": "string",
                        "description": "Target localhost dev URL to inspect (optional context)."
                    },
                    "selector": {
                        "type": "string",
                        "description": "CSS selector of the rendered element. With selector and no computedStyles the reply is a measureSnippet to run in the page."
                    },
                    "sessionId": {
                        "type": "string",
                        "description": "Target a specific Figma file/tab."
                    }
                },
                "required": []
            }),
        },
    ];
    for tool in &mut tools {
        if !matches!(tool.name.as_str(), "figma_status" | "figma_docs") {
            tool.input_schema["properties"]["taskId"] = json!({"type": "string", "description": "Frame task ID returned by figma_status task=start. Pins the tab and confines writes to its frame."});
        }
    }
    tools
}

/// Maps a public tool call onto the handler that serves it. Legacy tool names
/// (figma_index, figma_get_tokens, ...) are not listed but still dispatch unchanged.
pub fn route(name: &str, args: &mut serde_json::Value) -> String {
    let field = |key: &str| args[key].as_str().map(str::to_string);
    // nodeIds/queries fan out inside figma_read; each item is routed on its own there.
    if name == "figma_read" && (args["nodeIds"].is_array() || args["queries"].is_array()) { return name.to_string(); }
    let internal = match (name, field("operation").or_else(|| field("task")).or_else(|| field("only")).or_else(|| field("target")).as_deref()) {
        ("figma_status", Some(action @ ("start" | "end" | "list"))) => { args["action"] = json!(action); "figma_task" }
        ("figma_read", Some("inspect_node")) => "figma_inspect_node",
        ("figma_read", Some("rules")) => "figma_rules",
        ("figma_read", Some("index_status")) => { args["operation"] = json!("status"); "figma_index" }
        ("figma_read", Some("search_components" | "search_styles" | "search_variables" | "subtree" | "typography" | "refresh")) => "figma_index",
        ("figma_prepare_design", Some("assets")) => "figma_export_assets",
        ("figma_prepare_design", Some("components")) => "figma_match_components",
        ("figma_to_code", Some("tokens")) => "figma_get_tokens",
        ("figma_to_code", Some("project")) => "figma_scaffold_project",
        _ => name,
    };
    internal.to_string()
}

/// Usage key shown in the plugin's Usage tab: the public tool plus its mode, e.g. "figma_read.inspect_node".
pub fn usage_key(name: &str, args: &serde_json::Value) -> String {
    match ["operation", "task", "only", "target"].iter().find_map(|key| args[*key].as_str()) {
        Some(mode) => format!("{name}.{mode}"),
        None => name.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{get_tools, route, usage_key};
    use serde_json::json;
    use std::collections::HashSet;

    #[test]
    fn tool_registry_has_unique_names_and_valid_schemas() {
        let tools = get_tools();
        let names: HashSet<_> = tools.iter().map(|tool| tool.name.as_str()).collect();

        assert_eq!(names.len(), tools.len());
        assert_eq!(tools.len(), 7);
        assert!(tools.iter().all(|tool| {
            tool.name.starts_with("figma_")
                && tool.input_schema.get("type").and_then(|v| v.as_str()) == Some("object")
        }));
    }

    #[test]
    fn consolidated_calls_route_to_their_handlers() {
        let cases = [
            ("figma_status", json!({"task": "start", "frameId": "1:2"}), "figma_task"),
            ("figma_status", json!({}), "figma_status"),
            ("figma_read", json!({"operation": "inspect_node"}), "figma_inspect_node"),
            ("figma_read", json!({"operation": "rules"}), "figma_rules"),
            ("figma_read", json!({"operation": "search_styles"}), "figma_index"),
            ("figma_read", json!({"operation": "read_nodes"}), "figma_read"),
            ("figma_prepare_design", json!({"only": "assets"}), "figma_export_assets"),
            ("figma_prepare_design", json!({"only": "components"}), "figma_match_components"),
            ("figma_to_code", json!({"target": "tokens"}), "figma_get_tokens"),
            ("figma_to_code", json!({"target": "project"}), "figma_scaffold_project"),
            ("figma_to_code", json!({"target": "component"}), "figma_to_code"),
            ("figma_index", json!({"operation": "status"}), "figma_index"),
            ("figma_read", json!({"operation": "inspect_node", "nodeIds": ["1:1"]}), "figma_read"),
            ("figma_read", json!({"operation": "subtree", "nodeIds": ["1:1"]}), "figma_read"),
            ("figma_read", json!({"operation": "search_nodes", "queries": ["a"]}), "figma_read"),
        ];
        for (name, mut args, expected) in cases {
            assert_eq!(route(name, &mut args), expected, "{name} {args}");
        }
        let mut args = json!({"task": "end", "taskId": "t"});
        route("figma_status", &mut args);
        assert_eq!(args["action"], "end");
        let mut args = json!({"operation": "index_status"});
        route("figma_read", &mut args);
        assert_eq!(args["operation"], "status");
        assert_eq!(usage_key("figma_read", &json!({"operation": "rules"})), "figma_read.rules");
        assert_eq!(usage_key("figma_write", &json!({"code": "x"})), "figma_write");
    }
}
