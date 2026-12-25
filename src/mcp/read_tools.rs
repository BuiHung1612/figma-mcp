//! `figma_read`, `figma_rules` and `figma_index`, split out of `server::handle_tool_call_inner`.

use super::protocol::ToolResult;
use super::server::{is_supported_read_operation, save_export_to_disk, save_export_to_temp};
use crate::bridge::BridgeHandle;
use serde_json::{json, Value};

/// Reads are fast in Rust; the cost is the agent's round trips, so one call may carry many.
pub(super) const MAX_BATCH: usize = 30;

fn clamp_limit(args: &Value, default: u64, max: u64) -> usize {
    args["limit"].as_u64().unwrap_or(default).clamp(1, max) as usize
}

/// Cap the raw component catalogue so a large library cannot flood the model context.
fn cap_components(data: &mut Value, limit: usize) {
    let mut truncated = false;
    for key in ["components", "componentSets"] {
        if let Some(list) = data.get_mut(key).and_then(Value::as_array_mut) {
            truncated |= list.len() > limit;
            list.truncate(limit);
        }
    }
    if truncated { data["truncated"] = json!(true); }
}

/// Keeps the components whose name, set name or description contains `query`. Runs before the
/// cap, so a match past the limit is still found.
fn filter_components(data: &mut Value, args: &Value) {
    let Some(query) = args["query"].as_str().map(str::to_lowercase).filter(|q| !q.is_empty()) else { return };
    let mut total = 0;
    for key in ["components", "componentSets"] {
        if let Some(list) = data.get_mut(key).and_then(Value::as_array_mut) {
            list.retain(|c| ["name", "setName", "description"].iter().any(|f| c[*f].as_str().is_some_and(|s| s.to_lowercase().contains(&query))));
            total += list.len();
        }
    }
    data["total"] = json!(total);
}

/// Appends the entries of a continuation page that the first scan lacks and adopts its partial state.
fn merge_components(data: &mut Value, more: Value) {
    for key in ["components", "componentSets"] {
        let known: std::collections::HashSet<String> = data[key].as_array().into_iter().flatten()
            .filter_map(|c| c["id"].as_str().map(str::to_owned)).collect();
        let fresh: Vec<Value> = more[key].as_array().into_iter().flatten()
            .filter(|c| c["id"].as_str().is_none_or(|id| !known.contains(id))).cloned().collect();
        if let Some(list) = data[key].as_array_mut() { list.extend(fresh); }
    }
    let total = ["components", "componentSets"].iter().map(|k| data[*k].as_array().map_or(0, Vec::len)).sum::<usize>();
    data["total"] = json!(total);
    for key in ["partial", "nextPage", "pagesScanned", "pagesTotal"] {
        match more.get(key) { Some(v) => data[key] = v.clone(), None => { data.as_object_mut().map(|o| o.remove(key)); } }
    }
    if data["partial"] == true { data["pagesScanned"] = data["nextPage"].clone(); }
}

/// The component catalogue. A scan that hit the plugin's time budget is continued from its
/// `nextPage` (two more rounds at most); what is still missing stays flagged `partial: true`.
pub(super) async fn fetch_components(bridge: &BridgeHandle, session_id: Option<&str>) -> Result<Value, String> {
    let mut data = bridge.send_operation("get_local_components", json!({}), session_id).await?;
    for _ in 0..2 {
        let Some(next) = data["nextPage"].as_u64().filter(|_| data["partial"] == true) else { break };
        let more = bridge.send_operation("get_local_components", json!({"fromPage": next}), session_id).await?;
        merge_components(&mut data, more);
    }
    Ok(data)
}

/// A partial catalogue must not read as "no such component".
fn mark_component_coverage(data: &mut Value) {
    let partial = data["partial"] == true;
    data["complete"] = json!(!partial);
    if partial {
        data["hint"] = json!(format!("Only {} of {} pages were scanned; a component not listed may still exist. Call get_local_components with fromPage:{} to continue.",
            data["pagesScanned"], data["pagesTotal"], data["nextPage"]));
    }
}

fn without(value: impl serde::Serialize, keys: &[&str]) -> Value {
    let mut value = serde_json::to_value(value).unwrap_or_default();
    if let Some(obj) = value.as_object_mut() { for key in keys { obj.remove(*key); } }
    value
}

/// File for one fan-out target: the node id (or query) goes before the extension so N targets
/// write N files instead of overwriting one.
fn target_path(path: &str, target: &Value, taken: &mut std::collections::HashSet<String>) -> String {
    let raw = target.as_str().unwrap_or("item");
    let mut safe: String = raw.chars().map(|c| if c.is_alphanumeric() || c == '-' { c } else { '_' }).take(40).collect();
    // Compared lower-cased: `Header` and `header` are one file on a case-insensitive filesystem.
    let base = safe.clone();
    let mut n = taken.len();
    while !taken.insert(safe.to_lowercase()) { n += 1; safe = format!("{base}-{n}"); }
    let p = std::path::Path::new(path);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("out");
    let name = match p.extension().and_then(|e| e.to_str()) { Some(ext) => format!("{stem}-{safe}.{ext}"), None => format!("{stem}-{safe}") };
    p.with_file_name(name).to_string_lossy().into_owned()
}

/// `nodeIds` (or `queries` for search_nodes) runs one operation over many targets in a single call,
/// so the agent does not read frame after frame. Every item is routed like a standalone call.
fn fan_out(args: &Value) -> Option<Value> {
    let op = super::server::read_operation(args).filter(|o| *o != "batch")?;
    let (key, single, list) = if let Some(l) = args["nodeIds"].as_array() { ("nodeIds", "nodeId", l) }
        else { ("queries", "query", args["queries"].as_array()?) };
    let mut taken = std::collections::HashSet::new();
    let operations: Vec<Value> = list.iter().map(|target| {
        let mut item = args.clone();
        if let Some(o) = item.as_object_mut() { for k in [key, "op", "action", "command"] { o.remove(k); } }
        item["operation"] = json!(op);
        item[single] = target.clone();
        if let Some(path) = args["outputPath"].as_str() { item["outputPath"] = json!(target_path(path, target, &mut taken)); }
        item
    }).collect();
    Some(json!({"operation": "batch", "operations": operations, "sessionId": args["sessionId"], "taskId": args["taskId"]}))
}

/// One batch item goes through the same routing as a standalone call.
async fn run_item(bridge: BridgeHandle, mut item: Value) -> ToolResult {
    if let Some(op) = super::server::read_operation(&item).map(str::to_owned) { item["operation"] = json!(op); }
    match super::tools::route("figma_read", &mut item).as_str() {
        "figma_inspect_node" => inspect_node(bridge, item).await,
        "figma_rules" => figma_rules(bridge, item).await,
        "figma_index" => figma_index(bridge, item).await,
        _ => figma_read(bridge, item).await,
    }
}

/// At most this many batch items are in flight: the plugin works serially and the 60s timeout
/// starts at dispatch, so a 30-item fan-out must not dispatch everything at once.
const MAX_IN_FLIGHT: usize = 6;

pub(super) async fn figma_read(bridge: BridgeHandle, args: Value) -> ToolResult {
    let args = fan_out(&args).unwrap_or(args);
    let Some(raw_operation) = super::server::read_operation(&args) else { return ToolResult::error("'operation' is required") };

    // Calls the handler directly, never through the tab lock: re-taking a shared lock under a
    // queued writer would deadlock. Exports and refresh move the viewport, so they stay out.
    if raw_operation == "batch" {
        let Some(items) = args["operations"].as_array().filter(|a| (1..=MAX_BATCH).contains(&a.len())) else {
            return ToolResult::error(format!("batch needs 'operations' (1-{MAX_BATCH} figma_read argument objects), or nodeIds / queries with an operation"));
        };
        if let Some(bad) = items.iter().find_map(|i| super::server::read_operation(i).filter(|o| matches!(*o, "batch" | "refresh") || super::server::is_exporting_operation(o))) {
            return ToolResult::error(format!("'{bad}' cannot run inside a batch; call it on its own"));
        }
        if items.iter().any(|i| i["nodeIds"].is_array() || i["queries"].is_array()) {
            return ToolResult::error("batch items take one nodeId/query each; put nodeIds/queries on the outer call");
        }
        let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(MAX_IN_FLIGHT));
        let runs = items.iter().map(|item| {
            let mut item = item.clone();
            // The outer call owns the tab and task; an item cannot retarget itself.
            for key in ["sessionId", "taskId"] {
                match args.get(key).filter(|v| !v.is_null()) { Some(v) => item[key] = v.clone(), None => { item.as_object_mut().map(|o| o.remove(key)); } }
            }
            let (bridge, gate) = (bridge.clone(), gate.clone());
            async move {
                let _permit = gate.acquire_owned().await;
                let (operation, target) = (item["operation"].clone(), item.get("nodeId").or_else(|| item.get("query")).cloned().unwrap_or(Value::Null));
                let result = Box::pin(run_item(bridge, item)).await;
                let text = result.content.iter().filter_map(|c| c.text.as_deref()).collect::<Vec<_>>().join("\n");
                let mut entry = json!({"operation": operation, "target": target, "ok": result.is_error != Some(true), "result": text});
                if let Some(saved) = serde_json::from_str::<Value>(&text).ok().and_then(|v| v["savedTo"].as_str().map(str::to_owned)) { entry["savedTo"] = json!(saved); }
                entry
            }
        });
        return ToolResult::text(json!({"results": futures_util::future::join_all(runs).await}).to_string());
    }

    if raw_operation == "get_spec" {
        return super::spec::get_spec(bridge, args).await;
    }

    let operation = match raw_operation {
        "get_design" | "get_node_detail" | "get_design_context" | "read_nodes" | "inspect_node" | "inspect" | "get_node_info" | "node_detail" => "read_nodes",
        "get_tokens" | "tokens" if args.get("format").is_some() => "get_tokens",
        "get_tokens" | "tokens" => "get_variable_tokens",
        "export_icons" => "export_assets",
        other => other,
    };

    if !is_supported_read_operation(operation) {
        return ToolResult::error(format!(
            "Unknown figma_read operation '{}'. Available: get_selection, read_nodes, inspect_node, get_spec, get_page_nodes, scan_design, get_css, search_nodes, search_components, search_styles, search_variables, subtree, typography, index_status, refresh, rules, get_styles, get_variables, get_tokens, get_local_components, get_component_map, get_unmapped_components, get_viewport, screenshot, export_image, export_svg",
            raw_operation
        ));
    }

    let session_id = args.get("sessionId").and_then(|v| v.as_str());
    if !bridge.is_plugin_connected(session_id).await {
        return ToolResult::error("Figma plugin not connected. Run the 'Figma Rust MCP Bridge' plugin in Figma Desktop first.");
    }

    // Forward every argument through to the handler (nodeId/nodeName are
    // renamed to the plugin's id/name). A whitelist here silently
    // swallowed handler options such as maxNodes / absolute /
    // keepViewport / inlineIcons; handlers ignore what they don't use.
    let mut op_params = json!({});
    if let Some(obj) = args.as_object() {
        for (k, v) in obj {
            match k.as_str() {
                "operation" | "op" | "action" | "command" | "outputPath" | "sessionId" => {}
                "nodeId" | "node_id" | "targetId" | "target_id" => { op_params["id"] = v.clone(); }
                "nodeName" | "node_name" => { op_params["name"] = v.clone(); }
                _ => { op_params[k] = v.clone(); }
            }
        }
    }

    if operation == "read_nodes" {
        if op_params.get("cursor").is_none() {
            if raw_operation == "get_node_detail" || raw_operation == "get_node_info" || raw_operation == "node_detail" {
                op_params["depth"] = json!(0);
            }
            if op_params.get("fields").is_none() && raw_operation != "read_nodes" {
                op_params["fields"] = json!(["geometry", "content", "text", "style", "layout", "tokens", "component"]);
            }
        }
        return match bridge.send_operation("read_nodes", op_params, session_id).await {
            Ok(data) => ToolResult::text(crate::mcp::semantic_optimizer::compress_tree(&data, args["detail"].as_str() != Some("full")).to_string()),
            Err(error) => ToolResult::error(error),
        };
    }
    if operation == "search_nodes" {
        let query = args["query"].as_str().unwrap_or("");
        let node_type = args.get("type").or_else(|| args.get("nodeType")).and_then(Value::as_str);
        let limit = clamp_limit(&args, 30, 100);
        let mut reply = search_nodes_answer(&bridge, session_id, query, node_type, limit,
            args["includeHidden"].as_bool().unwrap_or(false), op_params.get("id")).await;
        reply["query"] = json!(query);
        return ToolResult::text(reply.to_string());
    }


    // Fast-path read from index cache if available for read-only catalog queries
    if ["get_styles", "get_variables", "get_local_components"].contains(&operation) {
        if let BridgeHandle::Direct(ref state) = bridge {
            let inner = state.inner.lock().await;
            let sid = crate::bridge::server::BridgeState::resolve_session_id(&inner, session_id);
            if let Some(session) = inner.sessions.get(&sid) {
                if let Some(ref idx) = session.index {
                    if idx.is_ready() {
                        if operation == "get_styles" || operation == "get_variables" {
                            if let Some((styles, vars)) = idx.token_snapshot() {
                                let mut data = if operation == "get_styles" { styles } else { vars };
                                data["cached"] = json!(true);
                                return ToolResult::text(serde_json::to_string(&data).unwrap_or_default());
                            }
                        } else if operation == "get_local_components" && idx.stats.components_indexed {
                            if let Some(data) = &idx.raw_components {
                                let mut data = data.clone();
                                filter_components(&mut data, &args);
                                cap_components(&mut data, clamp_limit(&args, 200, 500));
                                data["cached"] = json!(true);
                                return ToolResult::text(serde_json::to_string(&data).unwrap_or_default());
                            }
                        }
                    }
                }
            }
        }
    }

    if operation == "get_tokens" {
        let format = args.get("format").and_then(|v| v.as_str()).unwrap_or("css");
        let collection = args.get("collection").and_then(|v| v.as_str());
        let mode = args.get("mode").and_then(|v| v.as_str());
        let prefix = args.get("prefix").and_then(|v| v.as_str());
        let output_path = args.get("outputPath").and_then(|v| v.as_str());

        let styles_fut = bridge.send_operation("get_styles", json!({}), session_id);
        let vars_fut = bridge.send_operation("get_variables", json!({}), session_id);
        let (styles_res, vars_res) = tokio::join!(styles_fut, vars_fut);

        let (styles_data, vars_data) = match (styles_res, vars_res) {
            (Ok(s), Ok(v)) => (s, v),
            (Err(e), _) | (_, Err(e)) => return ToolResult::error(format!("Token extraction failed: {e}")),
        };

        match crate::mcp::tokens::generate_tokens(&styles_data, &vars_data, format, collection, mode, prefix) {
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
                                "preview": content.lines().take(25).collect::<Vec<_>>().join("\n"),
                            });
                            return ToolResult::text(serde_json::to_string_pretty(&out).unwrap_or_default());
                        }
                        Err(e) => return ToolResult::error(format!("Failed to write tokens to '{}': {}", out_path, e)),
                    }
                } else {
                    return ToolResult::text(content);
                }
            }
            Err(err) => return ToolResult::error(err),
        }
    }

    let output_path = args.get("outputPath").and_then(|v| v.as_str());
    match bridge.send_operation(operation, op_params, session_id).await {
        Ok(mut data) => {
            if operation == "get_local_components" { filter_components(&mut data, &args); cap_components(&mut data, clamp_limit(&args, 200, 500)); }
            if matches!(operation, "export_image" | "export_node" | "exportNode") && output_path.is_none() {
                if let Some(saved) = save_export_to_temp(&data, "png").await {
                    return match saved { Ok(disk_res) => ToolResult::text(disk_res.to_string()), Err(e) => ToolResult::error(e) };
                }
            }
            if let Some(out_path) = output_path {
                if ["export_image", "export_node", "exportNode", "export_svg", "screenshot"].contains(&operation) {
                    match save_export_to_disk(out_path, &data, "png").await {
                        Ok(disk_res) => return ToolResult::text(serde_json::to_string(&disk_res).unwrap_or_default()),
                        Err(e) => return ToolResult::error(e),
                    }
                }
            }

            if operation == "screenshot" {
                if let Some(data_url) = data.get("dataUrl").and_then(|v| v.as_str()) {
                    let b64 = if let Some(idx) = data_url.find(',') {
                        &data_url[idx + 1..]
                    } else {
                        data_url
                    };
                    let mut meta = data.clone();
                    if let Some(obj) = meta.as_object_mut() {
                        obj.remove("dataUrl");
                    }
                    let meta_str = if meta.as_object().is_some_and(|o| !o.is_empty()) {
                        Some(serde_json::to_string(&meta).unwrap_or_default())
                    } else {
                        None
                    };
                    return ToolResult::image(b64, "image/png", meta_str);
                }
            }

            if operation == "get_design" || operation == "get_selection" {
                let optimized = crate::mcp::semantic_optimizer::compress_tree(&data, args["detail"].as_str() != Some("full"));
                return ToolResult::text(serde_json::to_string(&optimized).unwrap_or_default());
            }

            ToolResult::text(serde_json::to_string(&data).unwrap_or_default())
        }
        Err(e) => ToolResult::error(e),
    }
}

/// `figma_read inspect_node`: CSS, layout, tokens and typography of one node (selection by default).
pub(super) async fn inspect_node(bridge: BridgeHandle, args: Value) -> ToolResult {
    let session_id = args.get("sessionId").and_then(|v| v.as_str());
    if !bridge.is_plugin_connected(session_id).await {
        return ToolResult::error("Figma plugin not connected. Run the 'Figma Rust MCP Bridge' plugin in Figma Desktop first.");
    }

    let mut node_id = args.get("nodeId")
        .or_else(|| args.get("id"))
        .or_else(|| args.get("node_id"))
        .or_else(|| args.get("targetId"))
        .or_else(|| args.get("target_id"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let node_name = args.get("nodeName")
        .or_else(|| args.get("name"))
        .or_else(|| args.get("node_name"))
        .and_then(|v| v.as_str());

    // If neither nodeId nor nodeName is passed, fallback to currently active selection ID
    if node_id.is_none() && node_name.is_none() {
        if let BridgeHandle::Direct(ref state) = bridge {
            if let Some(active_sel) = state.get_active_selection(session_id).await {
                if let Some(first_sel) = active_sel.selection.first() {
                    if let Some(id) = first_sel.get("id").and_then(|v| v.as_str()) {
                        node_id = Some(id.to_string());
                    }
                }
            }
        }
    }

    let mut op_params = json!({"depth":0,"fields":["geometry","content","text","style","layout","tokens","component"]});
    if let Some(ref nid) = node_id { op_params["id"] = json!(nid); }
    if let Some(nname) = node_name { op_params["name"] = json!(nname); }
    for key in ["fields","depth","limit","includeHidden","expandInstances"] {
        if let Some(value) = args.get(key) { op_params[key] = value.clone(); }
    }

    match bridge.send_operation("read_nodes", op_params, session_id).await {
        Ok(data) => ToolResult::text(crate::mcp::semantic_optimizer::compress_tree(&data, args["detail"].as_str() != Some("full")).to_string()),
        Err(e) => ToolResult::error(e),
    }
}

pub(super) async fn figma_rules(bridge: BridgeHandle, args: Value) -> ToolResult {
    let session_id = args.get("sessionId").and_then(|v| v.as_str());
    if !bridge.is_plugin_connected(session_id).await {
        return ToolResult::error("Figma plugin not connected. Run the 'Figma Rust MCP Bridge' plugin in Figma Desktop first.");
    }

    // Fast-path: If index is cached and ready, build rules directly from memory (< 1ms!)
    if let BridgeHandle::Direct(ref state) = bridge {
        let inner = state.inner.lock().await;
        let sid = crate::bridge::server::BridgeState::resolve_session_id(&inner, session_id);
        if let Some(session) = inner.sessions.get(&sid) {
            if let Some(ref idx) = session.index {
                if idx.is_ready() && idx.stats.components_indexed {
                    let mut lines = vec![
                        "# Design System Rules (from fast-index)".to_string(),
                        "".to_string(),
                        "Use these tokens, styles, and components when writing code for this Figma file.".to_string(),
                        "".to_string(),
                    ];

                    // Paint styles
                    let paint_styles: Vec<_> = idx.styles.iter().filter(|s| s.style_type == "PAINT" && s.hex.is_some()).collect();
                    if !paint_styles.is_empty() {
                        lines.push("## Color Tokens (Paint Styles)".to_string());
                        lines.push("```".to_string());
                        for s in paint_styles {
                            lines.push(format!("--{}: {};  /* {} */", s.name.replace('/', "-"), s.hex.as_deref().unwrap_or(""), s.name));
                        }
                        lines.push("```".to_string());
                        lines.push("".to_string());
                    }

                    // Variables / tokens
                    if !idx.variables.is_empty() {
                        lines.push("## Variables & Tokens".to_string());
                        lines.push("```".to_string());
                        for v in idx.variables.iter().take(200) {
                            lines.push(format!("{}.{} ({})", v.collection_name, v.name, v.resolved_type));
                        }
                        if idx.variables.len() > 200 {
                            lines.push(format!("…and {} more", idx.variables.len() - 200));
                        }
                        lines.push("```".to_string());
                        lines.push("".to_string());
                    }

                    // Text styles
                    let text_styles: Vec<_> = idx.styles.iter().filter(|s| s.style_type == "TEXT").collect();
                    if !text_styles.is_empty() {
                        lines.push("## Typography Styles".to_string());
                        lines.push("```".to_string());
                        for s in text_styles {
                            let fam = s.font_family.as_deref().unwrap_or("Inter");
                            let weight = s.font_weight.as_deref().unwrap_or("Regular");
                            let size = s.font_size.unwrap_or(14.0);
                            lines.push(format!("{}: {} {} {}px", s.name, fam, weight, size));
                        }
                        lines.push("```".to_string());
                        lines.push("".to_string());
                    }

                    // Components
                    if !idx.components.is_empty() {
                        lines.push("## Components".to_string());
                        for c in idx.components.iter().take(50) {
                            let desc = c.description.as_deref().map_or("".to_string(), |d| format!(" — {}", d));
                            let w = c.width.unwrap_or(0.0);
                            let h = c.height.unwrap_or(0.0);
                            lines.push(format!("- **{}** ({}×{}){}", c.name, w, h, desc));
                        }
                        if idx.components.len() > 50 {
                            lines.push(format!("  …and {} more", idx.components.len() - 50));
                        }
                        lines.push("".to_string());
                    }

                    lines.push("---".to_string());
                    lines.push("_Generated by figma-rust-mcp figma_read rules (in-memory cached)._".to_string());
                    return ToolResult::text(lines.join("\n"));
                }
            }
        }
    }

    let styles_fut = bridge.send_operation("get_styles", json!({}), session_id);
    let vars_fut = bridge.send_operation("get_variables", json!({}), session_id);
    let comps_fut = fetch_components(&bridge, session_id);

    let (styles_res, vars_res, comps_res) = tokio::join!(styles_fut, vars_fut, comps_fut);

    let styles_data = match styles_res {
        Ok(data) => data,
        Err(e) => return ToolResult::error(format!("Failed to load Figma styles: {}", e)),
    };
    let vars_data = match vars_res {
        Ok(data) => data,
        Err(e) => return ToolResult::error(format!("Failed to load Figma variables: {}", e)),
    };
    let comps_data = match comps_res {
        Ok(data) => data,
        Err(e) => return ToolResult::error(format!("Failed to load Figma components: {}", e)),
    };

    let mut lines = vec![
        "# Design System Rules".to_string(),
        "".to_string(),
        "Use these tokens, styles, and components when writing code for this Figma file.".to_string(),
        "".to_string(),
    ];

    // Colors
    if let Some(paint_styles) = styles_data.get("paintStyles").and_then(|v| v.as_array()) {
        if !paint_styles.is_empty() {
            lines.push("## Color Tokens (Paint Styles)".to_string());
            lines.push("```".to_string());
            for s in paint_styles {
                if let (Some(name), Some(hex)) = (s.get("name").and_then(|v| v.as_str()), s.get("hex").and_then(|v| v.as_str())) {
                    lines.push(format!("--{}: {};  /* {} */", name.replace('/', "-"), hex, name));
                }
            }
            lines.push("```".to_string());
            lines.push("".to_string());
        }
    }

    // Variables
    if let Some(collections) = vars_data.get("collections").and_then(|v| v.as_array()) {
        for col in collections {
            if let Some(vars) = col.get("variables").and_then(|v| v.as_array()) {
                if !vars.is_empty() {
                    let col_name = col.get("name").and_then(|v| v.as_str()).unwrap_or("Tokens");
                    lines.push(format!("## Variables — {}", col_name));
                    if let Some(modes) = col.get("modes").and_then(|v| v.as_array()) {
                        if modes.len() > 1 {
                            let mode_names: Vec<&str> = modes.iter().filter_map(|m| m.get("name").and_then(|v| v.as_str())).collect();
                            lines.push(format!("Modes: {}", mode_names.join(" | ")));
                        }
                    }
                    lines.push("```".to_string());
                    for v in vars.iter().take(200) {
                        let v_name = v.get("name").and_then(|val| val.as_str()).unwrap_or_default();
                        let v_type = v.get("resolvedType").and_then(|val| val.as_str()).unwrap_or_default();
                        lines.push(format!("{} ({})", v_name, v_type));
                    }
                    if vars.len() > 200 {
                        lines.push(format!("…and {} more", vars.len() - 200));
                    }
                    lines.push("```".to_string());
                    lines.push("".to_string());
                }
            }
        }
    }

    // Typography
    if let Some(text_styles) = styles_data.get("textStyles").and_then(|v| v.as_array()) {
        if !text_styles.is_empty() {
            lines.push("## Typography Styles".to_string());
            lines.push("```".to_string());
            for s in text_styles {
                let name = s.get("name").and_then(|v| v.as_str()).unwrap_or_default();
                let font_family = s.get("fontFamily").and_then(|v| v.as_str()).unwrap_or("Inter");
                let font_weight = s.get("fontWeight").and_then(|v| v.as_str()).unwrap_or("Regular");
                let font_size = s.get("fontSize").and_then(|v| v.as_f64()).unwrap_or(14.0);
                let line_height_str = if let Some(lh) = s.get("lineHeight").and_then(|v| v.as_f64()) {
                    format!(" / {}px", lh)
                } else {
                    "".to_string()
                };
                lines.push(format!("{}: {} {} {}px{}", name, font_family, font_weight, font_size, line_height_str));
            }
            lines.push("```".to_string());
            lines.push("".to_string());
        }
    }

    // Component sets
    if let Some(comp_sets) = comps_data.get("componentSets").and_then(|v| v.as_array()) {
        if !comp_sets.is_empty() {
            lines.push("## Component Sets (use with get_component_map)".to_string());
            for s in comp_sets {
                let name = s.get("name").and_then(|v| v.as_str()).unwrap_or_default();
                let variant_count = s.get("variantCount").and_then(|v| v.as_i64()).unwrap_or(0);
                let desc = s.get("description").and_then(|v| v.as_str()).map_or("".to_string(), |d| format!(" — {}", d));
                lines.push(format!("- **{}** ({} variants){}", name, variant_count, desc));
            }
            lines.push("".to_string());
        }
    }

    // Standalone components
    if let Some(comps) = comps_data.get("components").and_then(|v| v.as_array()) {
        if !comps.is_empty() {
            lines.push("## Standalone Components".to_string());
            for c in comps.iter().take(40) {
                let name = c.get("name").and_then(|v| v.as_str()).unwrap_or_default();
                let w = c.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let h = c.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let desc = c.get("description").and_then(|v| v.as_str()).map_or("".to_string(), |d| format!(" — {}", d));
                lines.push(format!("- **{}** ({}×{}){}", name, w, h, desc));
            }
            if comps.len() > 40 {
                lines.push(format!("  …and {} more", comps.len() - 40));
            }
            lines.push("".to_string());
        }
    }

    if comps_data["partial"] == true {
        lines.push(format!("**INCOMPLETE:** only {} of {} pages were scanned for components; more may exist (figma_read get_local_components fromPage:{}).",
            comps_data["pagesScanned"], comps_data["pagesTotal"], comps_data["nextPage"]));
        lines.push("".to_string());
    }
    lines.push("---".to_string());
    lines.push("_Generated by figma-rust-mcp figma_read rules. Re-run when design system changes._".to_string());

    ToolResult::text(lines.join("\n"))
}

pub(super) async fn figma_index(bridge: BridgeHandle, args: Value) -> ToolResult {
    let session_id = args.get("sessionId").and_then(|v| v.as_str());
    let operation = match args.get("operation").and_then(|v| v.as_str()) {
        Some(op) => op,
        None => return ToolResult::error("'operation' is required (status, search_nodes, get_node, search_components, search_styles, search_variables, refresh)"),
    };

    match operation {
        "subtree" | "typography" => {
            let mut params = json!({});
            if let Some(cursor) = args.get("cursor") { params["cursor"] = cursor.clone(); }
            else {
                let Some(id) = args["nodeId"].as_str() else { return ToolResult::error("nodeId is required for the first page"); };
                params["id"] = json!(id);
                params["depth"] = if operation == "typography" { json!("full") } else { json!(2) };
                params["fields"] = if operation == "typography" { json!(["geometry","text"]) } else { json!(["geometry","content"]) };
                for key in ["fields","depth","includeHidden","expandInstances"] {
                    if let Some(value) = args.get(key) { params[key] = value.clone(); }
                }
            }
            if let Some(limit) = args.get("limit") { params["limit"] = limit.clone(); }
            if args.get("maxNodes").is_some() { return ToolResult::error("Use limit (1..500) and nextCursor instead of maxNodes"); }
            return match bridge.send_operation("read_nodes", params, session_id).await {
                Ok(data) => ToolResult::text(crate::mcp::semantic_optimizer::compress_tree(&data, args["detail"].as_str() != Some("full")).to_string()),
                Err(error) => ToolResult::error(error),
            };
        }
        "status" => {
            let stats = bridge.get_index_stats(session_id).await;
            let connected = bridge.is_plugin_connected(session_id).await;
            let cache = if let BridgeHandle::Direct(state) = &bridge {
                let inner = state.inner.lock().await;
                let sid = crate::bridge::server::BridgeState::resolve_session_id(&inner, session_id);
                inner.sessions.get(&sid).map(|s| json!({"hits":s.cache_hits,"misses":s.cache_misses,
                    "bridgeCalls":s.bridge_calls,"bridgeTimeMs":s.bridge_time_ms,"entries":s.read_cache.len(),
                    "indexReady":s.index.as_ref().is_some_and(|idx| idx.is_ready())}))
            } else { None };
            let tool_timings = if let BridgeHandle::Direct(state) = &bridge {
                let inner = state.inner.lock().await;
                Some(inner.tool_timings.iter().map(|(name,(calls,total))| (name.clone(),json!({"calls":calls,"totalMs":total,"avgMs":total / calls.max(&1)}))).collect::<serde_json::Map<String,Value>>())
            } else { None };
            match stats {
                Some(st) => {
                    let out = json!({
                        "status": if cache.as_ref().is_some_and(|c| c["indexReady"] == false) { "stale" } else { "ready" },
                        "pluginConnected": connected,
                        "stats": st,
                        "index": bridge.index_overview(session_id).await,
                        "cache": cache,
                        "toolTimings": tool_timings,
                    });
                    ToolResult::text(serde_json::to_string_pretty(&out).unwrap_or_default())
                }
                None => {
                    let out = json!({
                        "status": "not_indexed",
                        "cache": cache,
                        "toolTimings": tool_timings,
                        "pluginConnected": connected,
                        "hint": "File not yet indexed. Call with operation='refresh' to build index in background."
                    });
                    ToolResult::text(serde_json::to_string_pretty(&out).unwrap_or_default())
                }
            }
        }

        "get_node" => {
            let node_id = match args.get("nodeId").and_then(|v| v.as_str()) {
                Some(id) => id,
                None => return ToolResult::error("'nodeId' is required for get_node"),
            };

            let mut params = json!({"id":node_id, "depth":0,
                "fields":["geometry","content","text","style","layout","tokens","component"]});
            for key in ["fields", "includeHidden", "expandInstances"] {
                if let Some(value) = args.get(key) { params[key] = value.clone(); }
            }
            match bridge.send_operation("read_nodes", params, session_id).await {
                Ok(data) => ToolResult::text(data.to_string()),
                Err(error) => ToolResult::error(error),
            }
        }

        "search_nodes" => {
            let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let node_type = args.get("nodeType").and_then(|v| v.as_str());
            let limit = clamp_limit(&args, 30, 100);
            let mut reply = search_nodes_answer(&bridge, session_id, query, node_type, limit,
                args["includeHidden"].as_bool().unwrap_or(false), args.get("nodeId")).await;
            reply["query"] = json!(query);
            reply["nodeType"] = json!(node_type);
            reply["results"] = reply["nodes"].clone();
            ToolResult::text(reply.to_string())
        }

        "search_components" => {
            let name = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(30) as usize;

            match bridge.search_index_components(session_id, name, limit).await {
                Some(results) => {
                    let out = json!({
                        "query": name,
                        "count": results.len(),
                        "cached": true,
                        "complete": true,
                        "components": results,
                    });
                    ToolResult::text(serde_json::to_string_pretty(&out).unwrap_or_default())
                }
                None => {
                    match fetch_components(&bridge, session_id).await {
                        Ok(mut data) => { cap_components(&mut data, clamp_limit(&args, 200, 500)); mark_component_coverage(&mut data); ToolResult::text(data.to_string()) },
                        Err(e) => ToolResult::error(e),
                    }
                }
            }
        }

        "search_styles" => {
            let name = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let style_type = args.get("styleType").and_then(|v| v.as_str());
            let limit = clamp_limit(&args, 50, 200);

            match bridge.search_index_styles(session_id, name, style_type).await {
                Some(results) => {
                    let styles: Vec<Value> = results.iter().take(limit).map(|s| without(s, &["source"])).collect();
                    let out = json!({
                        "query": name,
                        "styleType": style_type,
                        "count": styles.len(),
                        "total": results.len(),
                        "truncated": results.len() > limit,
                        "cached": true,
                        "styles": styles,
                    });
                    ToolResult::text(out.to_string())
                }
                None => {
                    match bridge.send_operation("get_styles", json!({}), session_id).await {
                        Ok(data) => ToolResult::text(serde_json::to_string_pretty(&data).unwrap_or_default()),
                        Err(e) => ToolResult::error(e),
                    }
                }
            }
        }

        "search_variables" => {
            let name = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let collection = args.get("collection").and_then(|v| v.as_str());
            let limit = clamp_limit(&args, 50, 200);

            match bridge.search_index_variables(session_id, name, collection).await {
                Some(results) => {
                    let variables: Vec<Value> = results.iter().take(limit).map(|v| without(v, &["source", "modes"])).collect();
                    let out = json!({
                        "query": name,
                        "collection": collection,
                        "count": variables.len(),
                        "total": results.len(),
                        "truncated": results.len() > limit,
                        "cached": true,
                        "variables": variables,
                    });
                    ToolResult::text(out.to_string())
                }
                None => {
                    match bridge.send_operation("get_variables", json!({}), session_id).await {
                        Ok(data) => ToolResult::text(serde_json::to_string_pretty(&data).unwrap_or_default()),
                        Err(e) => ToolResult::error(e),
                    }
                }
            }
        }

        "refresh" => {
            if !bridge.is_plugin_connected(session_id).await {
                return ToolResult::error("Figma plugin not connected. Run the plugin in Figma first.");
            }

            // A section-capable plugin re-queues its background scan and answers at once; progress
            // is in `index` (status). nodeId re-scans just that section.
            if bridge.sections_supported(session_id).await && args.get("depth").is_none() {
                let mut params = json!({});
                match args.get("nodeId").or_else(|| args.get("id")) {
                    Some(id) => params["id"] = id.clone(),
                    None => params["all"] = json!(true),
                }
                return match bridge.send_operation("index_refresh", params, session_id).await {
                    Ok(queued) => ToolResult::text(serde_json::to_string_pretty(&json!({
                        "success": true, "queued": queued, "index": bridge.index_overview(session_id).await,
                        "message": "Background re-scan queued; sections finish one at a time. Check operation='status' for progress."
                    })).unwrap_or_default()),
                    Err(e) => ToolResult::error(format!("Index refresh failed: {}", e)),
                };
            }

            // Trigger index_scan operation on the plugin
            let start_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
            let mut params = json!({"deferComponents": args["includeComponents"] != true});
            for key in ["depth", "includeHidden", "expandInstances"] {
                if let Some(value) = args.get(key) { params[key] = value.clone(); }
            }
            if let Some(id) = args.get("nodeId") { params["id"] = id.clone(); }
            match bridge.send_operation("index_scan", params, session_id).await {
                Ok(data) => {
                    if data["cancelled"] == true {
                        return ToolResult::error("Index refresh cancelled because the active page changed.");
                    }
                    let page_nodes = data.get("pageNodes").unwrap_or(&Value::Null);
                    let styles = data.get("styles");
                    let vars = data.get("variables");
                    let comps = data.get("components");
                    let file_name = data.get("fileName").and_then(|v| v.as_str()).unwrap_or("unknown");
                    let sid = match &bridge {
                        BridgeHandle::Direct(state) => state.resolved_session_id(session_id).await,
                        BridgeHandle::Proxy(_) => session_id.unwrap_or("_default").to_string(),
                    };

                    let stats = if data["nodesStreamed"] == true {
                        // index-update arrived before this reply; keep its streamed descendants.
                        match bridge.get_index_stats(session_id).await {
                            Some(stats) => stats,
                            None => return ToolResult::error("Streamed index was not received; retry refresh."),
                        }
                    } else {
                        let mut idx = crate::bridge::index::FigmaIndex::from_raw(
                            &sid,
                            file_name,
                            page_nodes,
                            styles,
                            vars,
                            comps,
                            start_ms,
                        );
                        idx.page_id = data["pageId"].as_str().map(str::to_owned);
                        let stats = idx.stats.clone();
                        if let BridgeHandle::Direct(ref state) = bridge {
                            state.update_index(&sid, idx).await;
                        }
                        stats
                    };

                    let out = json!({
                        "success": true,
                        "stats": stats,
                        "message": format!("Indexed {} nodes, {} components, {} styles, {} variables in {}ms", stats.total_nodes, stats.total_components, stats.total_styles, stats.total_variables, stats.duration_ms)
                    });
                    ToolResult::text(serde_json::to_string_pretty(&out).unwrap_or_default())
                }
                Err(e) => ToolResult::error(format!("Index refresh failed: {}", e)),
            }
        }

        _ => ToolResult::error(format!("Unknown index operation: '{}'. Available: index_status, search_nodes, search_components, search_styles, search_variables, subtree, typography, refresh", operation)),
    }
}

/// One answer for both search_nodes entry points. `cached:true` only when every section the
/// search covers is scanned and clean; otherwise the live tree answers, and an index hit list is
/// only the fallback (flagged stale) when the plugin cannot.
async fn search_nodes_answer(bridge: &BridgeHandle, session_id: Option<&str>, query: &str, node_type: Option<&str>,
    limit: usize, include_hidden: bool, root: Option<&Value>) -> Value {
    let root_id = root.and_then(Value::as_str);
    let index = bridge.search_index(session_id, query, node_type, limit, root_id).await;
    let coverage = index.as_ref().map(|i| json!(i.coverage));
    let page_id = index.as_ref().and_then(|i| i.page_id.clone());
    let summaries: Vec<Value> = index.as_ref().map(|i| i.nodes.iter().map(|n| n.search_summary()).collect()).unwrap_or_default();
    if index.as_ref().is_some_and(|i| i.coverage.complete) {
        return json!({"nodes":summaries,"count":summaries.len(),"cached":true,"complete":true,
            "coverage":coverage,"pageId":page_id});
    }
    let mut live = json!({"limit": limit, "includeHidden": include_hidden});
    if let Some(id) = root { live["id"] = id.clone(); }
    if !query.is_empty() { live["query"] = json!(query); }
    if let Some(t) = node_type { live["type"] = json!(t); }
    match bridge.send_operation("search_nodes", live, session_id).await {
        Ok(data) => json!({"nodes":data["results"],"count":data["total"],"cached":false,
            "complete":!data["truncated"].as_bool().unwrap_or(false),"coverage":coverage,"pageId":page_id,
            "hint":"The index does not cover this scope completely yet, so the live tree answered."}),
        Err(_) => json!({"nodes":summaries,"count":summaries.len(),"cached":false,"complete":false,"stale":true,
            "coverage":coverage,"pageId":page_id,
            "hint":"Hits come from a partial or stale index and may miss nodes; the live search was unavailable."}),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn fan_out_file_names_never_differ_only_by_case() {
        let mut taken = std::collections::HashSet::new();
        let names: Vec<String> = ["Header", "header", "HEADER", "header-2", "x"].iter()
            .map(|t| super::target_path("/tmp/out.json", &json!(t), &mut taken)).collect();
        let lower: std::collections::HashSet<_> = names.iter().map(|n| n.to_lowercase()).collect();
        assert_eq!(lower.len(), names.len(), "{names:?}");
        assert!(names[0].ends_with("out-Header.json"));
    }

    #[test]
    fn component_query_filters_before_the_cap() {
        let mut data = json!({"components": [{"name": "Card"}, {"name": "Primary", "setName": "Button"}], "componentSets": [{"name": "Button"}, {"name": "Tab", "description": "bottom button bar"}], "total": 4});
        super::filter_components(&mut data, &json!({"query": "BUTTON"}));
        super::cap_components(&mut data, 1);
        assert_eq!((data["components"][0]["name"].clone(), data["total"].clone(), data["truncated"].clone()), (json!("Primary"), json!(3), json!(true)));
    }

    #[test]
    fn continuation_pages_merge_without_duplicates_and_keep_partial_state() {
        let mut data = json!({"components": [{"id": "1:1"}, {"id": "1:2"}], "componentSets": [], "partial": true, "nextPage": 2, "pagesScanned": 2, "pagesTotal": 5});
        super::merge_components(&mut data, json!({"components": [{"id": "1:2"}, {"id": "2:1"}], "componentSets": [{"id": "s"}], "partial": true, "nextPage": 4, "pagesScanned": 2, "pagesTotal": 5}));
        assert_eq!(data["components"].as_array().unwrap().len(), 3);
        assert_eq!(data["total"], 4);
        assert_eq!((data["partial"].clone(), data["nextPage"].clone(), data["pagesScanned"].clone()), (json!(true), json!(4), json!(4)));
        super::merge_components(&mut data, json!({"components": [], "componentSets": []}));
        assert!(data.get("partial").is_none() && data.get("nextPage").is_none());
        super::mark_component_coverage(&mut data);
        assert_eq!(data["complete"], true);
    }

    use super::*;

    #[test]
    fn node_ids_and_queries_fan_out_into_a_batch() {
        let b = fan_out(&json!({"operation":"get_spec","mode":"outline","nodeIds":["1:1","1:2"],"sessionId":"s"})).unwrap();
        let ops = b["operations"].as_array().unwrap();
        assert_eq!((b["operation"].as_str(), ops.len()), (Some("batch"), 2));
        assert!(ops[1]["nodeId"] == "1:2" && ops[1]["mode"] == "outline" && ops[1].get("nodeIds").is_none());
        let q = fan_out(&json!({"operation":"search_nodes","queries":["Header","Footer"]})).unwrap();
        assert_eq!(q["operations"][0]["query"], "Header");
        let i = fan_out(&json!({"op":"inspect_node","nodeIds":["1:1"]})).unwrap();
        assert_eq!((i["operations"][0]["operation"].as_str(), i["operations"][0]["nodeId"].as_str()), (Some("inspect_node"), Some("1:1")));
        assert!(i["operations"][0].get("op").is_none());
        assert!(fan_out(&json!({"operation":"get_spec","nodeId":"1:1"})).is_none());
    }

    #[test]
    fn fan_out_writes_one_file_per_target() {
        let b = fan_out(&json!({"operation":"get_spec","mode":"outline","outputPath":"/var/out/spec.txt","nodeIds":["1:1","1:2","1:1"]})).unwrap();
        let paths: Vec<_> = b["operations"].as_array().unwrap().iter().map(|o| o["outputPath"].as_str().unwrap().to_string()).collect();
        assert_eq!(&paths[..2], ["/var/out/spec-1_1.txt", "/var/out/spec-1_2.txt"]);
        assert_eq!(paths.iter().collect::<std::collections::HashSet<_>>().len(), 3, "{paths:?}");
    }

    async fn connected_state() -> (crate::bridge::server::BridgeState, tokio::sync::mpsc::UnboundedReceiver<axum::extract::ws::Message>) {
        let state = crate::bridge::server::BridgeState::new(0);
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut session = crate::bridge::session::Session::new("s".into(), None);
        session.ws_tx = Some(tx);
        state.inner.lock().await.sessions.insert("s".into(), session);
        (state, rx)
    }

    #[tokio::test]
    async fn batch_caps_in_flight_items_and_ignores_item_level_session_ids() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        let (state, mut rx) = connected_state().await;
        let (current, peak) = (std::sync::Arc::new(AtomicUsize::new(0)), std::sync::Arc::new(AtomicUsize::new(0)));
        let (responder_state, c, p) = (state.clone(), current.clone(), peak.clone());
        let responder = tokio::spawn(async move {
            while let Ok(Some(message)) = tokio::time::timeout(std::time::Duration::from_millis(500), rx.recv()).await {
                let request: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
                let now = c.fetch_add(1, SeqCst) + 1;
                p.fetch_max(now, SeqCst);
                let (state, c, id) = (responder_state.clone(), c.clone(), request["id"].as_str().unwrap().to_string());
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
                    c.fetch_sub(1, SeqCst);
                    let mut inner = state.inner.lock().await;
                    inner.sessions.get_mut("s").unwrap().pending.remove(&id).unwrap().sender.send(Ok(json!({"ok":true}))).unwrap();
                });
            }
        });
        let ids: Vec<String> = (0..14).map(|i| format!("1:{i}")).collect();
        let result = figma_read(crate::bridge::BridgeHandle::Direct(state), json!({"operation":"get_css","nodeIds":ids,"sessionId":"s"})).await;
        let body: Value = serde_json::from_str(result.content[0].text.as_deref().unwrap()).unwrap();
        assert_eq!(body["results"].as_array().unwrap().len(), 14);
        assert!(body["results"].as_array().unwrap().iter().all(|r| r["ok"] == true), "{body}");
        assert!(peak.load(SeqCst) <= MAX_IN_FLIGHT, "peak {}", peak.load(SeqCst));
        responder.await.unwrap();
        // An item naming another tab is not allowed to leave the outer call's tab.
        let (state, _rx) = connected_state().await;
        let items = json!({"operation":"batch","sessionId":"s","operations":[{"operation":"get_viewport","sessionId":"nope"}]});
        let state_for_call = crate::bridge::BridgeHandle::Direct(state);
        let out = tokio::time::timeout(std::time::Duration::from_millis(200), figma_read(state_for_call, items)).await;
        // No reply from the fake plugin: it timed out waiting on tab "s" instead of failing on "nope".
        assert!(out.is_err(), "item-level sessionId must not retarget the call");
    }

    #[tokio::test]
    async fn batch_rejects_exports_and_alias_spelled_operations() {
        let state = crate::bridge::server::BridgeState::new(0);
        for bad in ["export_node", "export_assets", "export_icons", "refresh", "screenshot", "batch"] {
            let out = figma_read(crate::bridge::BridgeHandle::Direct(state.clone()), json!({"operation":"batch","operations":[{"op":bad}]})).await;
            assert!(out.content[0].text.as_deref().unwrap().contains("cannot run inside a batch"), "{bad}");
        }
    }

    #[test]
    fn limits_are_clamped_and_component_catalogue_is_capped() {
        assert_eq!(clamp_limit(&json!({"limit": 100_000}), 30, 100), 100);
        assert_eq!(clamp_limit(&json!({"limit": 0}), 30, 100), 1);
        assert_eq!(clamp_limit(&json!({}), 30, 100), 30);
        let mut data = json!({"components": [1, 2, 3], "componentSets": [1]});
        cap_components(&mut data, 2);
        assert_eq!(data, json!({"components": [1, 2], "componentSets": [1], "truncated": true}));
        assert_eq!(without(json!({"id": 1, "source": {}, "modes": []}), &["source", "modes"]), json!({"id": 1}));
    }
}
