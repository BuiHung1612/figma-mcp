use crate::bridge::BridgeHandle;
use crate::docs::get_docs;
use crate::executor::execute_code;
use super::protocol::{CallToolParams, JsonRpcRequest, JsonRpcResponse, ToolResult};
use super::{project_tools, read_tools};
use super::tools::get_tools;
use base64::prelude::*;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub(super) async fn save_export_to_disk(
    output_path: &str,
    data: &Value,
    default_ext: &str,
) -> Result<Value, String> {
    let path = std::path::Path::new(output_path);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| format!("Failed to create directory '{}': {}", parent.display(), e))?;
        }
    }

    // Check if SVG string
    if let Some(svg_str) = data.get("svg").and_then(|v| v.as_str()) {
        tokio::fs::write(path, svg_str.as_bytes())
            .await
            .map_err(|e| format!("Failed to write SVG to '{}': {}", output_path, e))?;

        let abs_path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let width = data.get("width").cloned().unwrap_or(json!(null));
        let height = data.get("height").cloned().unwrap_or(json!(null));
        let node_id = data.get("nodeId").cloned().unwrap_or(json!(null));

        return Ok(json!({
            "success": true,
            "savedTo": abs_path.to_string_lossy(),
            "relativePath": output_path,
            "format": "svg",
            "width": width,
            "height": height,
            "sizeBytes": svg_str.len(),
            "nodeId": node_id
        }));
    }

    // Check if base64 (from export_image: data["base64"] or screenshot: data["dataUrl"])
    let (b64_str, fmt) = if let Some(b64) = data.get("base64").and_then(|v| v.as_str()) {
        let fmt = data.get("format").and_then(|v| v.as_str()).unwrap_or(default_ext);
        (b64, fmt)
    } else if let Some(data_url) = data.get("dataUrl").and_then(|v| v.as_str()) {
        let b64 = if let Some(idx) = data_url.find(',') {
            &data_url[idx + 1..]
        } else {
            data_url
        };
        (b64, "png")
    } else {
        return Err("No exportable image or SVG data found in response".to_string());
    };

    let bytes = BASE64_STANDARD
        .decode(b64_str.trim())
        .map_err(|e| format!("Base64 decode failed: {}", e))?;

    tokio::fs::write(path, &bytes)
        .await
        .map_err(|e| format!("Failed to write image to '{}': {}", output_path, e))?;

    let abs_path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let width = data.get("width").cloned().unwrap_or(json!(null));
    let height = data.get("height").cloned().unwrap_or(json!(null));
    let node_id = data.get("nodeId").cloned().unwrap_or(json!(null));
    let node_name = data.get("nodeName").cloned().unwrap_or(json!(null));

    Ok(json!({
        "success": true,
        "savedTo": abs_path.to_string_lossy(),
        "relativePath": output_path,
        "format": fmt,
        "width": width,
        "height": height,
        "sizeBytes": bytes.len(),
        "nodeId": node_id,
        "nodeName": node_name
    }))
}

/// Per-user folder for exports the model receives as a path (a shared /tmp lets other users
/// pre-create or read them). Files older than a day are pruned on each use.
pub(super) fn export_dir() -> std::path::PathBuf {
    let dir = crate::bridge::app_dir().unwrap_or_else(|| std::env::temp_dir().join("figma-rust-mcp")).join("exports");
    let cutoff = std::time::SystemTime::now() - std::time::Duration::from_secs(86_400);
    for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        if entry.metadata().and_then(|m| m.modified()).is_ok_and(|modified| modified < cutoff) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    dir
}

/// Raster exports without an outputPath go to a temp file; the model gets the path, not base64.
pub(super) async fn save_export_to_temp(data: &Value, default_ext: &str) -> Option<Result<Value, String>> {
    data.get("base64").and_then(Value::as_str)?;
    let ext = data["format"].as_str().unwrap_or(default_ext).to_lowercase();
    let node = data["nodeId"].as_str().unwrap_or("export").replace(|c: char| !c.is_ascii_alphanumeric(), "_");
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
    let path = export_dir().join(format!("{node}-{stamp}.{ext}"));
    Some(save_export_to_disk(&path.to_string_lossy(), data, &ext).await)
}

/// Styles + variables for token export, from the index snapshot when available.
pub(super) async fn token_sources(bridge: &BridgeHandle, session_id: Option<&str>) -> Result<(Value, Value), String> {
    if let BridgeHandle::Direct(state) = bridge {
        let inner = state.inner.lock().await;
        let sid = crate::bridge::server::BridgeState::resolve_session_id(&inner, session_id);
        if let Some(snapshot) = inner.sessions.get(&sid).and_then(|s| s.index.as_ref()).and_then(|idx| idx.token_snapshot()) {
            return Ok(snapshot);
        }
    }
    let (styles, vars) = tokio::join!(
        bridge.send_operation("get_styles", json!({}), session_id),
        bridge.send_operation("get_variables", json!({}), session_id));
    match (styles, vars) {
        (Ok(s), Ok(v)) => Ok((s, v)),
        (Err(e), _) | (_, Err(e)) => Err(format!("Token extraction failed: {e}")),
    }
}

/// Beyond this a PNG is left out (reported) rather than bloating the page.
const MAX_IMAGE_BASE64: usize = 400_000;

/// Where a page's shared CSS and artwork live: `dir` holds tokens.css, fonts.css and assets/.
/// Both directories are canonical (symlinks resolved) so relative links point where they say.
struct Shared { dir: std::path::PathBuf, page_dir: std::path::PathBuf }

/// Read-merge-write of the shared files must not interleave between two exports.
static SHARED_FILES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Write `bytes` to `path` through a temp file, so a reader never sees half a file.
async fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    // Unique per call: two writers of the same file (even the same bytes) never share a temp file.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.{}.tmp", std::process::id(), SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let tmp = path.with_file_name(name);
    let result = async {
        tokio::fs::write(&tmp, bytes).await.map_err(|e| format!("{}: {e}", tmp.display()))?;
        tokio::fs::rename(&tmp, path).await.map_err(|e| format!("{}: {e}", path.display()))
    }.await;
    if result.is_err() { let _ = tokio::fs::remove_file(&tmp).await; }
    result
}

/// Beyond this decoded size an exported image is left out (reported), not stored.
const MAX_ASSET_BYTES: usize = 25 * 1024 * 1024;

/// Decode an exported image, refusing one over `MAX_ASSET_BYTES` before it is allocated.
fn decode_image(b64: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    if b64.len() / 4 * 3 > MAX_ASSET_BYTES { return Err(format!("image over {} MB, left out", MAX_ASSET_BYTES >> 20)); }
    base64::engine::general_purpose::STANDARD.decode(b64).map_err(|e| format!("image is not valid base64: {e}"))
}

/// Existing text file, or empty when it does not exist yet; any other read error is an error
/// (treating it as empty would overwrite everyone else's tokens).
async fn read_existing(path: &std::path::Path) -> Result<String, String> {
    match tokio::fs::read_to_string(path).await {
        Ok(s) => Ok(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Store `bytes` as `assets/<content name>.<ext>` and return the file name. An existing file with
/// the same name but different content (hash collision) gets a length suffix instead of being overwritten.
async fn store_asset(dir: &std::path::Path, bytes: &[u8], ext: &str) -> Result<String, String> {
    use crate::mcp::shared_css::content_name;
    tokio::fs::create_dir_all(dir).await.map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut name = format!("{}.{ext}", content_name(bytes));
    if let Ok(existing) = tokio::fs::read(dir.join(&name)).await {
        if existing == bytes { return Ok(name); }
        name = format!("{}-{}.{ext}", content_name(bytes), bytes.len());
    }
    write_atomic(&dir.join(&name), bytes).await?;
    Ok(name)
}

/// A comment body that cannot end the comment early (`--`, and no trailing `-`).
fn comment_safe(s: &str) -> String {
    let mut s = s.to_string();
    while s.contains("--") { s = s.replace("--", "- -"); }
    s.trim_end_matches('-').to_string()
}

/// One HTML page for the node, with every icon/logo as its real SVG and every image fill as its image.
/// Without `shared` the page is self-contained (assets inline); with it, tokens, fonts and assets
/// are files in `shared.dir` reused by every page, so a font or token is changed once. Assets that
/// fail are listed in a comment in the page's head, never faked.
async fn html_with_assets(bridge: &BridgeHandle, context: &Value, session_id: Option<&str>, shared: Option<&Shared>) -> Result<String, String> {
    use crate::mcp::codegen::{asset_targets, generate_html_page, Asset, AssetKind, Assets};
    use crate::mcp::shared_css::{merge_fonts, merge_tokens, relative, url_encode, TokenTable};
    let mut assets = Assets::new();
    let mut notes = Vec::new();
    let assets_dir = shared.map(|s| s.dir.join("assets"));
    // The href of a file inside the shared folder, relative to the page and URL-encoded.
    let href = |name: &str| -> Result<String, String> {
        let s = shared.ok_or("no shared folder")?;
        let rel = relative(&s.page_dir, &s.dir.join(name)).ok_or("sharedDir and outputPath are on different drives: no relative link exists")?;
        Ok(url_encode(&rel))
    };
    for (id, kind) in asset_targets(context) {
        if kind == AssetKind::Svg {
            match bridge.send_operation("export_svg", json!({"id": id}), session_id).await {
                Ok(d) => match d["svg"].as_str().and_then(|s| s.find("<svg").map(|i| &s[i..])) {
                    Some(svg) => {
                        let asset = match &assets_dir {
                            Some(dir) => Asset::SvgFile(href(&format!("assets/{}", store_asset(dir, svg.as_bytes(), "svg").await?))?),
                            None => Asset::Svg(svg.to_string()),
                        };
                        assets.insert(id, asset);
                    }
                    None => { notes.push(format!("{id}: empty SVG")); assets.insert(id, Asset::Svg(String::new())); }
                },
                // Nothing exportable (no visible layers) stays an empty box of the right size, not a coloured stand-in.
                Err(e) => { notes.push(format!("{id}: svg export failed: {e}")); assets.insert(id, Asset::Svg(String::new())); }
            }
        } else {
            // A childless image is rendered whole; an image under other layers is only its fill (the photo).
            let params = if kind == AssetKind::Fill { json!({"id": id, "fill": true}) } else { json!({"id": id, "scale": 2, "format": "png"}) };
            match bridge.send_operation("export_image", params, session_id).await {
                Ok(d) => {
                    let ext = d["format"].as_str().unwrap_or("png");
                    let mime = match ext { "jpg" | "jpeg" => "image/jpeg", "gif" => "image/gif", "webp" => "image/webp", _ => "image/png" };
                    match (d["base64"].as_str(), &assets_dir) {
                        (Some(b64), Some(dir)) => match decode_image(b64) {
                            Ok(bytes) => { assets.insert(id, Asset::Image(href(&format!("assets/{}", store_asset(dir, &bytes, if ext == "jpeg" { "jpg" } else { ext }).await?))?)); }
                            Err(e) => notes.push(format!("{id}: {e}")),
                        },
                        (Some(b64), None) if b64.len() <= MAX_IMAGE_BASE64 => { assets.insert(id, Asset::Image(format!("data:{mime};base64,{b64}"))); }
                        (Some(_), None) => notes.push(format!("{id}: image over {MAX_IMAGE_BASE64} base64 bytes, left out (pass sharedDir to store it as a file)")),
                        (None, _) => notes.push(format!("{id}: image export returned no data")),
                    }
                }
                Err(e) => notes.push(format!("{id}: image export failed: {e}")),
            }
        }
    }
    // The node's own variable mode decides each token's value, so the table needs every mode.
    let table = match bridge.send_operation("get_variables", json!({}), session_id).await {
        Ok(v) => Some(TokenTable::from_variables(&v)),
        Err(e) => { notes.push(format!("variables unavailable, colours and sizes are literals: {e}")); None }
    };
    notes.extend(crate::mcp::codegen::fill_fidelity_notes(context));
    let links = if shared.is_some() { Some((href("tokens.css")?, href("fonts.css")?)) } else { None };
    let page = generate_html_page(context, &assets, table, links.as_ref().map(|(t, f)| (t.as_str(), f.as_str())))?;
    if let Some(shared) = shared {
        let _guard = SHARED_FILES.lock().await;
        let (tokens_path, fonts_path) = (shared.dir.join("tokens.css"), shared.dir.join("fonts.css"));
        let (css, changed) = merge_tokens(&read_existing(&tokens_path).await?, &page.vars);
        if !changed.is_empty() { notes.push(format!("tokens.css changed for pages exported earlier: {}", changed.join(", "))); }
        write_atomic(&tokens_path, css.as_bytes()).await?;
        write_atomic(&fonts_path, merge_fonts(&read_existing(&fonts_path).await?, &page.fonts).as_bytes()).await?;
    }
    let html = page.html;
    Ok(if notes.is_empty() { html } else { html.replacen("</head>", &format!("<!-- figma_to_code: {} -->\n</head>", comment_safe(&notes.join("; "))), 1) })
}

/// The operation name of a figma_read call; the same alias set the router and handler accept.
pub(super) fn read_operation(args: &Value) -> Option<&str> {
    ["operation", "op", "action", "command"].iter().find_map(|key| args[*key].as_str())
}

/// Operations that export (move the viewport and render); never batched, always exclusive.
pub(super) fn is_exporting_operation(op: &str) -> bool {
    matches!(op, "screenshot" | "export_image" | "export_svg" | "export_node" | "exportNode" | "export_assets" | "export_icons")
}

/// Whether a tool call may run beside other reads. Names are the internal ones `route` produced.
/// Exports, refresh and zoomIcons (PNG exports) take the tab exclusively, also inside a batch.
fn shares_tab(tool: &str, args: &Value) -> bool {
    let exclusive = |a: &Value| read_operation(a).is_some_and(|op| is_exporting_operation(op) || op == "refresh") || a["zoomIcons"] == true;
    match tool {
        "figma_read" => !exclusive(args) && !args["operations"].as_array().is_some_and(|ops| ops.iter().any(exclusive)),
        "figma_index" => !exclusive(args),
        // figma_to_code exports SVG/PNG assets, which touches the viewport: exclusive.
        "figma_inspect_node" | "figma_rules" | "figma_get_tokens" | "figma_verify_ui" | "figma_match_components" => true,
        _ => false,
    }
}

pub(super) fn is_supported_read_operation(operation: &str) -> bool {
    matches!(
        operation,
        "get_selection"
            | "read_nodes"
            | "get_design"
            | "get_page_nodes"
            | "screenshot"
            | "export_svg"
            | "get_styles"
            | "get_local_components"
            | "get_viewport"
            | "get_variables"
            | "get_variable_tokens"
            | "get_tokens"
            | "get_node_detail"
            | "get_css"
            | "get_design_context"
            | "get_component_map"
            | "get_unmapped_components"
            | "export_node"
            | "exportNode"
            | "export_image"
            | "export_assets"
            | "search_nodes"
            | "scan_design"
    )
}

pub async fn handle_jsonrpc_request(
    bridge: BridgeHandle,
    req: JsonRpcRequest,
) -> Option<JsonRpcResponse> {
    match req.method.as_str() {
        "initialize" => Some(JsonRpcResponse::success(
            req.id,
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {
                    "tools": {}
                },
                "serverInfo": {
                    "name": "figma-rust-mcp",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
        )),
        "notifications/initialized" => {
            // Client notification, no response required
            None
        }
        "tools/list" => Some(JsonRpcResponse::success(
            req.id,
            json!({
                "tools": get_tools()
            }),
        )),
        "tools/call" => {
            let tool_name = req
                .params
                .as_ref()
                .and_then(|p| p.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string();

            let start = std::time::Instant::now();
            let tool_res = handle_tool_call(bridge.clone(), req.params).await;
            let elapsed = start.elapsed();

            eprintln!(
                "[figma-rust-mcp] ⚡ Tool '{}' executed in {:.1}ms",
                tool_name,
                elapsed.as_secs_f64() * 1000.0
            );

            Some(JsonRpcResponse::success(
                req.id,
                serde_json::to_value(tool_res).unwrap_or(json!({})),
            ))
        }
        "ping" => Some(JsonRpcResponse::success(req.id, json!({}))),
        _ => Some(JsonRpcResponse::error(
            req.id,
            -32601,
            format!("Method '{}' not found", req.method),
        )),
    }
}

pub async fn run_mcp_server(bridge: BridgeHandle) -> Result<(), Box<dyn std::error::Error>> {
    let reader = BufReader::new(tokio::io::stdin());
    let mut lines = reader.lines();
    // Requests run concurrently (the per-tab tool_lock keeps each tab ordered);
    // one writer task keeps response lines from interleaving on stdout.
    let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(line) = out_rx.recv().await {
            if stdout.write_all(line.as_bytes()).await.is_err() || stdout.flush().await.is_err() { break; }
        }
    });

    while let Ok(Some(line)) = lines.next_line().await {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        let req: JsonRpcRequest = match serde_json::from_str(line) {
            Ok(r) => r,
            Err(e) => {
                let err_resp = JsonRpcResponse::error(None, -32700, format!("Parse error: {}", e));
                let _ = out_tx.send(serde_json::to_string(&err_resp)? + "\n");
                continue;
            }
        };

        let (bridge, out_tx) = (bridge.clone(), out_tx.clone());
        tokio::spawn(async move {
            if let Some(resp) = handle_jsonrpc_request(bridge, req).await {
                if let Ok(resp_str) = serde_json::to_string(&resp) { let _ = out_tx.send(resp_str + "\n"); }
            }
        });
    }

    // Finish in-flight requests before exiting.
    drop(out_tx);
    let _ = writer.await;
    Ok(())
}

async fn handle_tool_call(bridge: BridgeHandle, mut params: Option<Value>) -> ToolResult {
    // op/action/command are accepted for figma_read; normalise once so routing and locking agree.
    if let Some(p) = params.as_mut().filter(|p| p["name"] == "figma_read" && p["arguments"].is_object()) {
        if let Some(op) = read_operation(&p["arguments"]).map(str::to_owned) { p["arguments"]["operation"] = json!(op); }
    }
    let name = params.as_ref().and_then(|p| p["name"].as_str()).unwrap_or("invalid").to_string();
    let key = crate::mcp::tools::usage_key(&name, &params.as_ref().map_or(Value::Null, |p| p["arguments"].clone()));
    // The daemon routes; a proxy forwards the public call so usage is counted under its public name.
    if let (BridgeHandle::Direct(_), Some(p)) = (&bridge, params.as_mut()) {
        if p["arguments"].is_object() {
            let internal = crate::mcp::tools::route(&name, &mut p["arguments"]);
            p["name"] = json!(internal);
        }
    }
    let start = std::time::Instant::now();
    let result = handle_tool_call_inner(bridge.clone(), params).await;
    if let BridgeHandle::Direct(state) = bridge {
        let mut inner = state.inner.lock().await;
        if key.starts_with("figma_") && (inner.tool_timings.len() < 128 || inner.tool_timings.contains_key(&key)) {
            let timing = inner.tool_timings.entry(key).or_default();
            timing.0 += 1;
            timing.1 += start.elapsed().as_millis() as u64;
            crate::bridge::server::save_usage(&inner.tool_timings);
        }
    }
    result
}

async fn handle_tool_call_inner(bridge: BridgeHandle, params: Option<Value>) -> ToolResult {
    if let BridgeHandle::Proxy(proxy) = &bridge {
        return match proxy.call_tool(params.unwrap_or(json!({}))).await {
            Ok(result) => result,
            Err(error) => ToolResult::error(error),
        };
    }
    let call_params: CallToolParams = match params.and_then(|p| serde_json::from_value(p).ok()) {
        Some(p) => p,
        None => return ToolResult::error("Invalid tool call parameters"),
    };

    let mut args = call_params.arguments.unwrap_or(json!({}));
    if !args.is_object() { return ToolResult::error("Tool arguments must be an object"); }
    for key in ["sessionId", "taskId"] {
        if let Some(value) = args.get(key) {
            if !value.as_str().is_some_and(|s| !s.trim().is_empty()) { return ToolResult::error(format!("{key} must be a non-empty string")); }
        }
    }
    if call_params.name == "figma_task" && args["action"] == "start" && args.get("taskId").is_some() {
        return ToolResult::error("taskId is generated by figma_status task=start; omit it when starting");
    }
    let mut bridge = bridge;
    let mut tool_guard = None;
    if !matches!(call_params.name.as_str(), "figma_status" | "figma_docs")
        && !(call_params.name == "figma_match_components" && args.get("nodeId").is_none() && args.get("sessionId").is_none() && args.get("taskId").is_none()) {
        if let BridgeHandle::Direct(state) = &bridge {
            let (sid, lock, task) = match state.tool_target(args["sessionId"].as_str(), args["taskId"].as_str(), call_params.name == "figma_task" && args["action"] == "end").await {
                Ok(target) => target,
                Err(error) => return ToolResult::error(error),
            };
            let busy = std::time::Duration::from_secs(120);
            // Pure reads share the tab; writes, tasks and viewport-moving exports stay exclusive.
            let shared = shares_tab(call_params.name.as_str(), &args);
            tool_guard = if shared {
                tokio::time::timeout(busy, lock.read_owned()).await.ok().map(|g| Box::new(g) as Box<dyn std::any::Any + Send>)
            } else {
                tokio::time::timeout(busy, lock.write_owned()).await.ok().map(|g| Box::new(g) as Box<dyn std::any::Any + Send>)
            };
            if tool_guard.is_none() { return ToolResult::error("Figma tab is busy; retry this task later"); }
            if let Some(task) = &task {
                if !state.inner.lock().await.tasks.contains_key(&task.task_id) { return ToolResult::error("Task was released while waiting"); }
                if args.get("nodeId").is_none() && args.get("nodeName").is_none() { args["nodeId"] = json!(task.frame_id); }
            }
            args["sessionId"] = json!(sid);
            if call_params.name != "figma_task" {
                let mut scoped_state = state.clone();
                scoped_state.task_scope = task;
                bridge = BridgeHandle::Direct(scoped_state);
            }
        }
    }
    // Hold the tab lock for the entire tool, including multi-op figma_write.
    let _tool_guard = tool_guard;

    match call_params.name.as_str() {
        "figma_status" => {
            let connected = bridge.is_plugin_connected(None).await;
            let mut plugin_info = None;

            if connected && bridge.get_sessions().await.iter().filter(|s| s.connected).count() == 1 {
                if let Ok(info) = bridge.send_operation("status", json!({}), None).await {
                    plugin_info = Some(info);
                }
            }

            let port = bridge.get_port().await;
            let queue_len = bridge.get_queue_length().await;
            let last_poll = bridge.get_last_poll_at().await;
            let stats = bridge.get_stats().await;
            let sessions = bridge.get_sessions().await;

            let hint = if connected {
                "CONNECTED. BEFORE drawing anything: call figma_docs to load mandatory design rules (token system, component-first, icon sizing, layer order). Skipping figma_docs causes incorrect, hardcoded, low-quality UI."
            } else {
                "Plugin not connected. In Figma Desktop: Plugins → Development → Figma Rust MCP Bridge → Run"
            };

            let out = json!({
                "bridgePort": port,
                "pluginConnected": connected,
                "pluginInfo": plugin_info,
                "queueLength": queue_len,
                "lastPollAgoMs": if last_poll > 0 { Some(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64 - last_poll) } else { None },
                "stats": stats,
                "sessions": sessions,
                "hint": hint,
            });

            ToolResult::text(serde_json::to_string(&out).unwrap_or_default())
        }

        "figma_task" => {
            let state = match &bridge { BridgeHandle::Direct(state) => state, _ => unreachable!() };
            let sid = args["sessionId"].as_str().unwrap();
            match args["action"].as_str().unwrap_or("list") {
                "start" => {
                    let frame_id = match args["frameId"].as_str().filter(|id| !id.is_empty()) {
                        Some(id) => id, None => return ToolResult::error("frameId is required"),
                    };
                    // The tool lock wait can outlast the session (expired while we queued).
                    let Some(document_id) = state.inner.lock().await.sessions.get(sid).map(|s| s.document_id.clone().unwrap_or_else(|| sid.into())) else {
                        return ToolResult::error("Figma tab disconnected; reconnect the plugin and retry");
                    };
                    let task = crate::bridge::server::TaskBinding {
                        task_id: uuid::Uuid::new_v4().to_string(), session_id: sid.into(), frame_id: frame_id.into(), document_id,
                    };
                    {
                        let mut inner = state.inner.lock().await;
                        if inner.tasks.values().any(|owned| owned.document_id == task.document_id && owned.frame_id == task.frame_id) {
                            return ToolResult::error("Frame is already reserved by another task, possibly in another tab of the same document");
                        }
                        // Reserve before awaiting the plugin: another tab can start concurrently.
                        inner.tasks.insert(task.task_id.clone(), task.clone());
                    }
                    // Spawned so a failed start always releases the reservation, even if this call is dropped.
                    let (start_state, start_task, start_sid) = (state.clone(), task.clone(), sid.to_string());
                    let started = tokio::spawn(async move {
                        let result = start_state.send_operation("task_start", json!({"taskId": start_task.task_id, "frameId": start_task.frame_id}), Some(&start_sid)).await;
                        if result.is_err() { start_state.inner.lock().await.tasks.remove(&start_task.task_id); }
                        result
                    }).await.unwrap_or_else(|e| Err(format!("task_start failed: {e}")));
                    let data = match started { Ok(data) => data, Err(error) => return ToolResult::error(error) };
                    ToolResult::text(json!({"taskId": task.task_id, "sessionId": sid, "frameId": frame_id, "frame": data,
                        "instructions": "Pass taskId on every subsequent tool call. Writes are confined to this frame; release with figma_status task=end."}).to_string())
                }
                "end" => {
                    let task_id = match args["taskId"].as_str() { Some(id) => id, None => return ToolResult::error("taskId is required") };
                    {
                        let mut inner = state.inner.lock().await;
                        let Some(session) = inner.sessions.get(sid) else {
                            inner.tasks.remove(task_id);
                            return ToolResult::text(json!({"taskId": task_id, "released": true, "pluginDisconnected": true}).to_string());
                        };
                        if !session.is_connected() {
                            if !session.pending.is_empty() { return ToolResult::error("Disconnected task still has pending operations; wait for them to settle before releasing"); }
                            inner.tasks.remove(task_id);
                            return ToolResult::text(json!({"taskId": task_id, "released": true, "pluginDisconnected": true}).to_string());
                        }
                    }
                    match state.send_operation("task_end", json!({"taskId": task_id}), Some(sid)).await {
                        Ok(data) => { state.inner.lock().await.tasks.remove(task_id); ToolResult::text(data.to_string()) },
                        Err(error) => ToolResult::error(error),
                    }
                }
                "list" => {
                    let inner = state.inner.lock().await;
                    let tasks: Vec<_> = inner.tasks.values().filter(|task| task.session_id == sid).collect();
                    ToolResult::text(json!({"sessionId": sid, "tasks": tasks}).to_string())
                }
                _ => ToolResult::error("task must be start, end or list"),
            }
        }

        "figma_docs" => {
            let section = args.get("section").and_then(|v| v.as_str());
            ToolResult::text(get_docs(section))
        }

        "figma_get_selection" => {
            if args["taskId"].is_string() {
                let mut params = args.clone();
                params["id"] = args["nodeId"].clone();
                params["detail"] = json!(args["detail"].as_str().unwrap_or("compact"));
                return match bridge.send_operation("get_design", params, args["sessionId"].as_str()).await {
                    Ok(data) => ToolResult::text(crate::mcp::semantic_optimizer::compress_tree(&data, args["detail"].as_str() != Some("full")).to_string()),
                    Err(error) => ToolResult::error(error),
                };
            }
            let session_id = args.get("sessionId").and_then(|v| v.as_str());
            if !bridge.is_plugin_connected(session_id).await {
                return ToolResult::error("Figma plugin not connected. Run the 'Figma Rust MCP Bridge' plugin in Figma Desktop first.");
            }

            let detail = args.get("detail").and_then(|v| v.as_str()).unwrap_or("compact");

            // Cache snapshots do not carry the requested detail/visibility contract.
            // Only use them for the default compact selection request.
            if let BridgeHandle::Direct(ref state) = bridge {
                if let Some(active_sel) = state.get_active_selection(session_id).await {
                    if active_sel.count > 0 && detail == "compact" && args.get("depth").is_none() && args.get("maxNodes").is_none() && args.get("absolute").is_none() && args.get("includeHidden").is_none() {
                        let out = json!({
                            "count": active_sel.count,
                            "pageName": active_sel.page_name,
                            "selection": active_sel.selection,
                            "fullNode": active_sel.full_node,
                            "cached": true,
                            "source": "realtime_selection_stream"
                        });
                        let out = crate::mcp::semantic_optimizer::compress_tree(&out, true);
                        return ToolResult::text(serde_json::to_string(&out).unwrap_or_default());
                    }
                }
            }

            let mut op_params = json!({});
            if let Some(depth) = args.get("depth") { op_params["depth"] = depth.clone(); }
            if let Some(mn) = args.get("maxNodes") { op_params["maxNodes"] = mn.clone(); }
            if let Some(abs) = args.get("absolute") { op_params["absolute"] = abs.clone(); }
            if let Some(ih) = args.get("includeHidden") { op_params["includeHidden"] = ih.clone(); }
            op_params["detail"] = json!(detail);

            match bridge.send_operation("get_selection", op_params, session_id).await {
                Ok(data) => {
                    let optimized = crate::mcp::semantic_optimizer::compress_tree(&data, detail != "full");
                    ToolResult::text(serde_json::to_string(&optimized).unwrap_or_default())
                }
                Err(e) => ToolResult::error(e),
            }
        }

        "figma_inspect_node" => read_tools::inspect_node(bridge, args).await,

        "figma_export_asset" => {
            let session_id = args.get("sessionId").and_then(|v| v.as_str());
            if !bridge.is_plugin_connected(session_id).await {
                return ToolResult::error("Figma plugin not connected. Run the 'Figma Rust MCP Bridge' plugin in Figma Desktop first.");
            }
            let format = args.get("format").and_then(|v| v.as_str()).unwrap_or("png").to_lowercase();
            let mut op_params = json!({});
            let node_id = args.get("nodeId")
                .or_else(|| args.get("id"))
                .or_else(|| args.get("node_id"))
                .or_else(|| args.get("targetId"))
                .or_else(|| args.get("target_id"));
            let node_name = args.get("nodeName")
                .or_else(|| args.get("name"))
                .or_else(|| args.get("node_name"));

            if let Some(nid) = node_id { op_params["id"] = nid.clone(); }
            if let Some(nname) = node_name { op_params["name"] = nname.clone(); }
            if let Some(scale) = args.get("scale") { op_params["scale"] = scale.clone(); }
            op_params["format"] = json!(format);

            let operation = if format == "svg" { "export_svg" } else { "export_image" };
            match bridge.send_operation(operation, op_params, session_id).await {
                Ok(data) => {
                    if let Some(output_path) = args.get("outputPath").and_then(|v| v.as_str()) {
                        match save_export_to_disk(output_path, &data, &format).await {
                            Ok(disk_res) => ToolResult::text(serde_json::to_string(&disk_res).unwrap_or_default()),
                            Err(e) => ToolResult::error(e),
                        }
                    } else if let Some(saved) = save_export_to_temp(&data, &format).await {
                        match saved {
                            Ok(disk_res) => ToolResult::text(disk_res.to_string()),
                            Err(e) => ToolResult::error(e),
                        }
                    } else {
                        ToolResult::text(serde_json::to_string(&data).unwrap_or_default())
                    }
                }
                Err(e) => ToolResult::error(e),
            }
        }

        "figma_read" => read_tools::figma_read(bridge, args).await,

        "figma_write" => {
            let session_id = args.get("sessionId").and_then(|v| v.as_str());
            if !bridge.is_plugin_connected(session_id).await {
                return ToolResult::error("Figma plugin not connected. Run the 'Figma Rust MCP Bridge' plugin in Figma Desktop first.");
            }

            let code = match args.get("code")
                .or_else(|| args.get("script"))
                .or_else(|| args.get("js"))
                .and_then(|v| v.as_str()) {
                Some(c) => c,
                None => return ToolResult::error("'code' is required"),
            };

            let exec_res = execute_code(code, bridge, session_id.map(|s| s.to_string())).await;
            let mut parts = Vec::new();
            if !exec_res.logs.is_empty() {
                parts.push(format!("Logs:\n{}", exec_res.logs.join("\n")));
            }

            if exec_res.success {
                let res_str = match exec_res.result {
                    Some(v) => serde_json::to_string(&v).unwrap_or_default(),
                    None => "null".to_string(),
                };
                parts.push(format!("Result: {}", res_str));
                ToolResult::text(parts.join("\n\n"))
            } else {
                parts.push(format!("Error: {}", exec_res.error.unwrap_or_else(|| "Unknown error".to_string())));
                let mut result = ToolResult::error(parts.join("\n\n"));
                if let Some(batch_outcome) = exec_res.result {
                    result.content.extend(ToolResult::text(batch_outcome.to_string()).content);
                }
                result
            }
        }

        "figma_rules" => read_tools::figma_rules(bridge, args).await,

        "figma_index" => read_tools::figma_index(bridge, args).await,

        "figma_get_tokens" => {
            let session_id = args.get("sessionId").and_then(|v| v.as_str());
            if !bridge.is_plugin_connected(session_id).await {
                return ToolResult::error("Figma plugin not connected. Run the 'Figma Rust MCP Bridge' plugin in Figma Desktop first.");
            }

            let format = args.get("format").and_then(|v| v.as_str()).unwrap_or("css");
            let collection = args.get("collection").and_then(|v| v.as_str());
            let mode = args.get("mode").and_then(|v| v.as_str());
            let prefix = args.get("prefix").and_then(|v| v.as_str());
            let output_path = args.get("outputPath").and_then(|v| v.as_str());

            let (styles_val, vars_val) = match token_sources(&bridge, session_id).await {
                Ok(sources) => sources,
                Err(e) => return ToolResult::error(e),
            };

            match crate::mcp::tokens::generate_tokens(&styles_val, &vars_val, format, collection, mode, prefix) {
                Ok(content) => {
                    if let Some(out_path) = output_path {
                        let path = std::path::Path::new(out_path);
                        if let Some(parent) = path.parent() {
                            if !parent.as_os_str().is_empty() {
                                let _ = tokio::fs::create_dir_all(parent).await;
                            }
                        }
                        match tokio::fs::write(path, content.as_bytes()).await {
                            Ok(_) => {
                                let abs_path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
                                let out = json!({
                                    "success": true,
                                    "savedTo": abs_path.to_string_lossy(),
                                    "relativePath": out_path,
                                    "format": format,
                                    "sizeBytes": content.len(),
                                    "preview": content.lines().take(30).collect::<Vec<_>>().join("\n"),
                                });
                                ToolResult::text(serde_json::to_string_pretty(&out).unwrap_or_default())
                            }
                            Err(e) => ToolResult::error(format!("Failed to write tokens to '{}': {}", out_path, e)),
                        }
                    } else {
                        ToolResult::text(content)
                    }
                }
                Err(err) => ToolResult::error(err),
            }
        }

        "figma_to_code" => {
            let session_id = args.get("sessionId").and_then(|v| v.as_str());
            if !bridge.is_plugin_connected(session_id).await {
                return ToolResult::error("Figma plugin not connected. Run the 'Figma Rust MCP Bridge' plugin in Figma Desktop first.");
            }

            let framework = args.get("framework").and_then(|v| v.as_str()).unwrap_or("html");
            let output_path = args.get("outputPath").and_then(|v| v.as_str());

            let mut op_params = json!({});
            let node_id = args.get("nodeId")
                .or_else(|| args.get("id"))
                .or_else(|| args.get("node_id"))
                .or_else(|| args.get("targetId"))
                .or_else(|| args.get("target_id"));
            let node_name = args.get("nodeName")
                .or_else(|| args.get("name"))
                .or_else(|| args.get("node_name"));
            if let Some(nid) = node_id { op_params["id"] = nid.clone(); }
            if let Some(nname) = node_name { op_params["name"] = nname.clone(); }

            op_params["expandInstances"] = json!(true);
            match bridge.send_operation("get_design_context", op_params, session_id).await {
                Ok(context) => {
                    // Links are relative to the page, so sharedDir needs an absolute outputPath beside it; both
                    // folders are created and canonicalised first (symlinks would otherwise break the links).
                    let shared = match (args.get("sharedDir").and_then(|v| v.as_str()), output_path.map(std::path::Path::new)) {
                        (None, _) => None,
                        (Some(dir), Some(out)) if out.is_absolute() && std::path::Path::new(dir).is_absolute() => {
                            let page_dir = out.parent().map(std::path::Path::to_path_buf).unwrap_or_default();
                            let mut canon = Vec::new();
                            for d in [std::path::Path::new(dir), page_dir.as_path()] {
                                if let Err(e) = tokio::fs::create_dir_all(d).await { return ToolResult::error(format!("{}: {e}", d.display())); }
                                match tokio::fs::canonicalize(d).await { Ok(c) => canon.push(c), Err(e) => return ToolResult::error(format!("{}: {e}", d.display())) }
                            }
                            Some(Shared { page_dir: canon.remove(1), dir: canon.remove(0) })
                        }
                        (Some(_), _) => return ToolResult::error("sharedDir needs an absolute sharedDir and an absolute outputPath"),
                    };
                    if shared.is_some() && !framework.eq_ignore_ascii_case("html") { return ToolResult::error("sharedDir only applies to framework 'html'"); }
                    let result = if framework.eq_ignore_ascii_case("html") {
                        html_with_assets(&bridge, &context, session_id, shared.as_ref()).await
                    } else {
                        Err(format!("Unsupported framework '{framework}': a component converts to 'html' only (react-tailwind is for target=project)"))
                    };
                    match result {
                        Ok(code) => {
                            if let Some(out_path) = output_path {
                                let path = std::path::Path::new(out_path);
                                if let Some(parent) = path.parent() {
                                    if !parent.as_os_str().is_empty() {
                                        let _ = tokio::fs::create_dir_all(parent).await;
                                    }
                                }
                                match tokio::fs::write(path, code.as_bytes()).await {
                                    Ok(_) => {
                                        let abs_path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
                                        let out = json!({
                                            "success": true,
                                            "savedTo": abs_path.to_string_lossy(),
                                            "relativePath": out_path,
                                            "framework": framework,
                                            "sizeBytes": code.len(),
                                            "preview": code.lines().take(40).collect::<Vec<_>>().join("\n"),
                                        });
                                        ToolResult::text(serde_json::to_string_pretty(&out).unwrap_or_default())
                                    }
                                    Err(e) => ToolResult::error(format!("Failed to write component to '{}': {}", out_path, e)),
                                }
                            } else {
                                ToolResult::text(code)
                            }
                        }
                        Err(err) => ToolResult::error(err),
                    }
                }
                Err(e) => ToolResult::error(e),
            }
        }

        "figma_export_assets" => project_tools::figma_export_assets(bridge, args).await,

        "figma_verify_ui" => project_tools::figma_verify_ui(bridge, args).await,

        "figma_match_components" => {
            let session_id = args.get("sessionId").and_then(|v| v.as_str());
            let base_dir = args.get("projectDir").and_then(|v| v.as_str()).unwrap_or(".");
            let node_id = args.get("nodeId").and_then(|v| v.as_str());

            // 1. Scan codebase for UI components
            let scan_result = crate::mcp::component_matcher::scan_project_components(base_dir).await;

            // 2. If a specific nodeId is provided, check match for it
            let specific_match = if let Some(nid) = node_id {
                let mut matched_comp = None;
                if let BridgeHandle::Direct(ref state) = bridge {
                    let inner = state.inner.lock().await;
                    let sid = crate::bridge::server::BridgeState::resolve_session_id(&inner, session_id);
                    if let Some(session) = inner.sessions.get(&sid) {
                        if let Some(ref idx) = session.index {
                            if let Some(node) = idx.get_node(nid) {
                                matched_comp = crate::mcp::component_matcher::match_figma_to_codebase_component(&node.name, &scan_result).cloned();
                            }
                        }
                    }
                }
                matched_comp
            } else {
                None
            };

            let out = json!({
                "success": true,
                "projectDirectory": base_dir,
                "scannedDirectories": scan_result.scanned_directories,
                "totalComponentsDiscovered": scan_result.total_components,
                "components": scan_result.components,
                "targetedMatch": specific_match,
            });

            ToolResult::text(serde_json::to_string_pretty(&out).unwrap_or_default())
        }

        "figma_prepare_design" => project_tools::figma_prepare_design(bridge, args).await,

        "figma_scaffold_project" => project_tools::figma_scaffold_project(bridge, args).await,

        _ => ToolResult::error(format!("Unknown tool: {}", call_params.name)),
    }
}

#[cfg(test)]
mod tests {
    use super::{decode_image, is_supported_read_operation, shares_tab, store_asset, write_atomic};

    #[test]
    fn exports_and_zoom_icons_take_the_tab_exclusively_reads_share_it() {
        use serde_json::json;
        assert!(shares_tab("figma_read", &json!({"operation":"get_spec","mode":"outline"})));
        assert!(shares_tab("figma_read", &json!({"operation":"batch","operations":[{"operation":"get_spec"}]})));
        assert!(!shares_tab("figma_read", &json!({"operation":"get_spec","zoomIcons":true})));
        assert!(!shares_tab("figma_read", &json!({"operation":"get_spec","nodeIds":["1:1"],"zoomIcons":true})));
        assert!(!shares_tab("figma_read", &json!({"operation":"batch","operations":[{"operation":"get_spec","zoomIcons":true}]})));
        assert!(!shares_tab("figma_read", &json!({"operation":"screenshot"})));
        assert!(!shares_tab("figma_write", &json!({})));
        assert!(!shares_tab("figma_to_code", &json!({})));
        // Aliases and every exporting operation are exclusive, alone or inside a batch.
        for op in ["export_node", "exportNode", "export_assets", "export_icons", "export_image", "refresh"] {
            assert!(!shares_tab("figma_read", &json!({"op": op})), "{op}");
            assert!(!shares_tab("figma_read", &json!({"action": op})), "{op}");
            assert!(!shares_tab("figma_read", &json!({"operation":"batch","operations":[{"command": op}]})), "{op}");
        }
        assert!(!shares_tab("figma_index", &json!({"operation":"refresh"})));
        assert!(shares_tab("figma_read", &json!({"op":"get_spec"})));
    }

    #[tokio::test]
    async fn typography_tool_uses_cached_canonical_read_and_reports_timing() {
        let state = crate::bridge::server::BridgeState::new(0);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut session = crate::bridge::session::Session::new("s".into(),None);
        session.ws_tx = Some(tx);
        let tree = serde_json::json!({"id":"a","type":"FRAME","children":[{"id":"t","type":"TEXT","content":"Label","fontSize":15.5,"fontWeight":"Semi Bold","fontFamily":"Inter"}]});
        session.index = Some(crate::bridge::index::FigmaIndex::from_raw("s","f",&serde_json::json!([tree]),None,None,None,0));
        let params = serde_json::json!({"id":"a","fields":["geometry","text"],"depth":"full"});
        session.cache_read(format!("read_nodes:{params}"),serde_json::json!({"schemaVersion":4,"nodes":[{"id":"t","fontSize":15.5,"fontWeight":"Semi Bold"}],"complete":true,"nextCursor":null}));
        state.inner.lock().await.sessions.insert("s".into(),session);
        let result = super::handle_tool_call(crate::bridge::BridgeHandle::Direct(state.clone()),Some(serde_json::json!({"name":"figma_index","arguments":{"operation":"typography","nodeId":"a"}}))).await;
        let serialized = serde_json::to_value(result).unwrap();
        let payload: serde_json::Value = serde_json::from_str(serialized["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(payload["nodes"][0]["fontSize"],15.5);
        assert_eq!(payload["nodes"][0]["fontWeight"],"Semi Bold");
        assert!(rx.try_recv().is_err());
        let inner = state.inner.lock().await;
        assert_eq!(inner.sessions["s"].cache_hits,1);
        assert_eq!(inner.tool_timings["figma_index.typography"].0,1);
    }

    #[test]
    fn read_operation_contract_rejects_unknown_plugin_operations() {
        assert!(is_supported_read_operation("get_design_context"));
        assert!(is_supported_read_operation("export_assets"));
        assert!(is_supported_read_operation("export_node"));
        assert!(!is_supported_read_operation("figma_prepare_design"));
        assert!(!is_supported_read_operation("does_not_exist"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_writers_of_the_same_content_all_succeed() {
        let dir = std::env::temp_dir().join(format!("figma-rust-mcp-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bytes = vec![7u8; 200_000];
        let tasks: Vec<_> = (0..24).map(|_| { let (d, b) = (dir.clone(), bytes.clone()); tokio::spawn(async move { store_asset(&d, &b, "png").await }) }).collect();
        let mut names = std::collections::HashSet::new();
        for t in tasks { names.insert(t.await.unwrap().expect("every concurrent write succeeds")); }
        assert_eq!(names.len(), 1);
        let file = dir.join(names.into_iter().next().unwrap());
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        let leftovers = std::fs::read_dir(&dir).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().ends_with(".tmp")).count();
        assert_eq!(leftovers, 0);
        // A failed write leaves no temp file behind.
        assert!(write_atomic(&dir.join("missing").join("x.css"), b"a").await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn oversized_exports_are_refused_not_decoded() {
        assert_eq!(decode_image("AAAA").unwrap(), vec![0, 0, 0]);
        let huge = "A".repeat(26 * 1024 * 1024 * 4 / 3);
        assert!(decode_image(&huge).unwrap_err().contains("left out"));
    }
}
