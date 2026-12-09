//! Bounded specs over the canonical reader; raw records remain available by ID.
use crate::bridge::BridgeHandle;
use super::protocol::ToolResult;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

pub(super) fn coverage(data: &Value) -> Value {
    let nodes = data["nodes"].as_array().map(Vec::as_slice).unwrap_or_default();
    let opaque = nodes.iter().filter(|n| n["opaque"] == true).count();
    let unexpanded = nodes.iter().filter(|n| n["childrenLoaded"] == false && n["opaque"] != true).count();
    json!({"nodesReturned":nodes.len(), "textsReturned":nodes.iter().filter(|n| n["type"] == "TEXT").count(),
        "traversalComplete":data["complete"], "subtreeComplete":data["complete"] == true && opaque == 0 && unexpanded == 0,
        "opaqueInstances":opaque,"unexpandedNodes":unexpanded,"budgetReached":data["budgetReached"],
        "scope":data["scope"],"revision":data["revision"],"componentResolution":data["componentResolution"],
        "modesUnresolved":data["modesUnresolved"] == true})
}

// Exact repeated property bundles only: identity, topology and copy stay inline.
pub(super) fn compact(data: &Value) -> Value {
    if data.get("templates").is_some() || data.get("decode").is_some() { return data.clone(); }
    let mut result = super::semantic_optimizer::compress_tree(data, true);
    let Some(nodes) = result["nodes"].as_array() else { return result };
    if nodes.iter().any(|n| n.get("templateRef").is_some()) { return result; }
    let bundle = |n: &Value| -> Value {
        Value::Object(n.as_object().into_iter().flatten().filter(|(k,_)|
            !["id","parentId","childIds","name","content","x","y","width","height","templateRef"].contains(&k.as_str()))
            .map(|(k,v)|(k.clone(),v.clone())).collect())
    };
    let mut counts = BTreeMap::<String,usize>::new();
    let mut components = BTreeMap::<String,(Map<String,Value>,usize)>::new();
    for n in nodes {
        let properties = bundle(n);
        *counts.entry(properties.to_string()).or_default() += 1;
        if let Some(component) = n["componentId"].as_str() {
            let properties = properties.as_object().expect("bundle");
            let entry = components.entry(component.into()).or_insert((properties.clone(),0));
            entry.0.retain(|k,v| properties.get(k) == Some(v));
            entry.1 += 1;
        }
    }
    let mut refs = BTreeMap::new();
    let mut component_refs = BTreeMap::new();
    let mut templates = Map::new();
    for (key,count) in counts {
        let id = format!("t{}",templates.len());
        if count > 1 && (count-1)*key.len() > count*(id.len()+20)+id.len()+8 {
            templates.insert(id.clone(),serde_json::from_str(&key).expect("serialized template"));
            refs.insert(key,id);
        }
    }
    for (component,(properties,count)) in components {
        let size = Value::Object(properties.clone()).to_string().len();
        let id = format!("t{}",templates.len());
        if count > 1 && (count-1)*size > count*(id.len()+20)+id.len()+8 {
            templates.insert(id.clone(),Value::Object(properties));
            component_refs.insert(component,id);
        }
    }
    if templates.is_empty() { return result; }
    let original = result.clone();
    for n in result["nodes"].as_array_mut().expect("node array") {
        let properties = bundle(n);
        let reference = refs.get(&properties.to_string()).cloned().or_else(||
            n["componentId"].as_str().and_then(|id| component_refs.get(id)).cloned());
        if let Some(id) = reference {
            let obj = n.as_object_mut().expect("node object");
            for key in templates[&id].as_object().expect("template").keys() { obj.remove(key); }
            obj.insert("templateRef".into(),json!(id));
        }
    }
    let used: std::collections::BTreeSet<_> = result["nodes"].as_array().expect("nodes").iter().filter_map(|n| n["templateRef"].as_str().map(str::to_owned)).collect();
    templates.retain(|id,_| used.contains(id));
    result["templates"] = Value::Object(templates);
    result["decode"] = json!("Merge templates[node.templateRef] then inline node fields; remove templateRef. Then recursively merge _compression.styles[object.styleRef] on every referenced object and remove styleRef. Then add every _compression.defaults key each layer (object with id, name and type) lacks. Geometry, identity, copy and mixed text are exact.");
    if result.to_string().len() < original.to_string().len() { result } else { original }
}

/// Reads every page of a traversal. The plugin keeps a bounded set of cursors, so one
/// "Cursor expired" restarts the whole read once.
pub(super) async fn read_all(bridge: &BridgeHandle, params: Value, session: Option<&str>) -> Result<Value,String> {
    match read_pages(bridge, params.clone(), session).await {
        Err(e) if e.contains("Cursor expired") => read_pages(bridge, params, session).await,
        other => other,
    }
}

async fn read_pages(bridge: &BridgeHandle, mut params: Value, session: Option<&str>) -> Result<Value,String> {
    let mut nodes = Vec::new();
    let mut resolved = 0;
    let mut components_truncated = false;
    let mut modes_unresolved = false;
    let mut names = Map::new();
    loop {
        let mut page = bridge.send_operation("read_nodes",params,session).await?;
        resolved += page["componentResolution"]["resolved"].as_u64().unwrap_or(0);
        components_truncated |= page["componentResolution"]["truncated"] == true;
        modes_unresolved |= page["modesUnresolved"] == true;
        let Value::Array(page_nodes) = page["nodes"].take() else { return Err("Reader returned no nodes".into()) };
        nodes.extend(page_nodes);
        if let Some(page_names) = page["names"].as_object() {
            for (id,name) in page_names { names.insert(id.clone(),name.clone()); }
        }
        if let Some(cursor) = page["nextCursor"].as_str() {
            params = json!({"cursor":cursor,"limit":500});
        } else {
            page["nodes"] = Value::Array(nodes);
            page["componentResolution"] = json!({"resolved":resolved,"truncated":components_truncated});
            if modes_unresolved { page["modesUnresolved"] = json!(true); }
            if !names.is_empty() { page["names"] = Value::Object(names); }
            return Ok(page);
        }
    }
}

/// Unmissable first line when the plugin stopped reading (50000-node budget): the rest of the
/// subtree is absent, not merely paginated.
pub(super) fn truncation_notice(data: &Value) -> String {
    if data["complete"] == true || data["nextCursor"].is_string() { return String::new(); }
    format!("# TRUNCATED: the plugin stopped after {} nodes ({}), so the rest of this subtree is NOT in this output. Read narrower sections instead: get_spec mode=outline with nodeIds of the child frames.\n",
        data["totalRead"], if data["budgetReached"] == true { "node budget reached" } else { "read incomplete" })
}

/// A truncated read must say so in the JSON the caller sees, also when the records went to a file.
fn flag_truncation(reply: &mut Value, notice: &str) {
    if notice.is_empty() { return; }
    reply["truncated"] = json!(true);
    reply["notice"] = json!(notice.trim());
}

pub(super) async fn get_spec(bridge: BridgeHandle, args: Value) -> ToolResult {
    let mode = args["mode"].as_str().unwrap_or("overview");
    if !["overview","spec","detail","outline"].contains(&mode) { return ToolResult::error("mode must be overview, spec, detail or outline"); }
    let session = args["sessionId"].as_str();
    let mut params = json!({});
    if let Some(obj) = args.as_object() {
        for (k,v) in obj {
            match k.as_str() {
                "nodeId" => params["id"] = v.clone(),
                "nodeName" => params["name"] = v.clone(),
                "cursor"|"depth"|"fields"|"includeHidden"|"expandInstances"|"limit"|"maxBytes" => params[k] = v.clone(),
                _ => {}
            }
        }
    }
    if params.get("cursor").is_none() {
        if params.get("depth").is_none() { params["depth"] = json!(if mode == "overview" { 2 } else if mode == "detail" { 0 } else { 256 }); }
        if params.get("fields").is_none() { params["fields"] = if mode == "overview" { json!(["geometry","content","layout","component"]) } else { json!(["geometry","content","text","style","layout","tokens","component"]) }; }
        if params.get("expandInstances").is_none() { params["expandInstances"] = json!(true); }
    }
    if mode == "outline" { return outline(&bridge,params,&args,session).await; }
    if params.get("maxBytes").is_none() { params["maxBytes"] = json!(24000); }
    let data = if args.get("outputPath").is_some() {
        if params.get("cursor").is_some() { return ToolResult::error("outputPath requires a new read, not a cursor"); }
        read_all(&bridge,params,session).await
    } else { bridge.send_operation("read_nodes",params,session).await };
    let data = match data { Ok(data) => data, Err(e) => return ToolResult::error(e) };
    let coverage = coverage(&data);
    if let Some(path) = args["outputPath"].as_str() {
        let path = std::path::Path::new(path);
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            if let Err(e) = tokio::fs::create_dir_all(parent).await { return ToolResult::error(e.to_string()); }
        }
        if let Err(e) = tokio::fs::write(path,data.to_string()).await { return ToolResult::error(e.to_string()); }
        let mut reply = json!({"savedTo":std::fs::canonicalize(path).unwrap_or(path.to_path_buf()),"coverage":coverage,
            "hint":"Raw records saved outside context. Read a section with nodeId + mode:spec, or one node with mode:detail."});
        flag_truncation(&mut reply, &truncation_notice(&data));
        return ToolResult::text(reply.to_string());
    }
    let raw_bytes = data.to_string().len();
    let mut out = if args["detail"] == "full" { data.clone() } else { compact(&data) };
    let notice = truncation_notice(&data);
    flag_truncation(&mut out, &notice);
    out["coverage"] = coverage;
    out["rawBytes"] = json!(raw_bytes);
    out["mustCheck"] = json!(super::outline::must_check(&data).trim());
    out["hint"] = json!("Use overview node IDs to read sections individually with mode:spec; continue nextCursor with the same sessionId. maxBytes targets raw node bytes; one oversized node, metadata and component resolution may exceed it.");
    ToolResult::text(out.to_string())
}

// 4x crops of up to 12 icons, so small glyphs are judged by eye instead of guessed.
async fn zoom_icons(bridge: &BridgeHandle, data: &Value, session: Option<&str>) -> String {
    let mut saved = Vec::new();
    for (id, name, _) in super::outline::details(data).icons.into_iter().take(12) {
        let Ok(image) = bridge.send_operation("export_image", json!({"id":id,"scale":4,"format":"png"}), session).await else { continue };
        let path = super::server::export_dir().join(format!("zoom_{}.png", id.replace([':', ';', '/'], "_")));
        if super::server::save_export_to_disk(&path.to_string_lossy(), &image, "png").await.is_ok() {
            saved.push(format!("{name} -> {}", path.display()));
        }
    }
    if saved.is_empty() { String::new() } else { format!("# zoom: {}\n", saved.join("; ")) }
}

// The whole subtree is read (all pages) and only the rendered outline enters context.
async fn outline(bridge: &BridgeHandle, mut params: Value, args: &Value, session: Option<&str>) -> ToolResult {
    if params.get("cursor").is_some() { return ToolResult::error("mode outline reads the whole subtree; omit cursor"); }
    params["names"] = json!(true);
    let data = match read_all(bridge,params,session).await { Ok(data) => data, Err(e) => return ToolResult::error(e) };
    let text = super::outline::render(&data);
    let coverage = coverage(&data);
    let mut checks = super::outline::must_check(&data);
    if args["zoomIcons"] == true { checks.push_str(&zoom_icons(bridge, &data, session).await); }
    let header = format!("{checks}# outline nodes={} lines={} complete={}{}\n",
        coverage["nodesReturned"], text.lines().count(), coverage["subtreeComplete"],
        match (data["componentResolution"]["truncated"] == true, data["modesUnresolved"] == true) {
            (true, true) => " (instance components truncated; variable modes unresolved, # MODES may be incomplete)",
            (true, false) => " (instance components truncated)",
            (false, true) => " (variable modes unresolved, # MODES may be incomplete)",
            _ => "",
        });
    let header = format!("{}{header}", truncation_notice(&data));
    if let Some(path) = args["outputPath"].as_str() {
        let path = std::path::Path::new(path);
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            if let Err(e) = tokio::fs::create_dir_all(parent).await { return ToolResult::error(e.to_string()); }
        }
        if let Err(e) = tokio::fs::write(path,format!("{header}{text}")).await { return ToolResult::error(e.to_string()); }
        let mut reply = json!({"savedTo":std::fs::canonicalize(path).unwrap_or(path.to_path_buf()),"coverage":coverage});
        flag_truncation(&mut reply, &truncation_notice(&data));
        return ToolResult::text(reply.to_string());
    }
    ToolResult::text(format!("{header}{text}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn restore(mut out: Value) -> Value {
        let templates = out.as_object_mut().unwrap().remove("templates").unwrap_or(json!({}));
        let styles = out.as_object_mut().unwrap().remove("_compression").unwrap_or(json!({}));
        out.as_object_mut().unwrap().remove("decode");
        for n in out["nodes"].as_array_mut().unwrap() {
            if let Some(id) = n.as_object_mut().unwrap().remove("templateRef") {
                let mut properties = templates[id.as_str().unwrap()].as_object().unwrap().clone();
                properties.extend(n.as_object().unwrap().clone()); *n = Value::Object(properties);
            }
        }
        fn restore_styles(value: &mut Value, styles: &Value) {
            match value {
                Value::Object(obj) => {
                    if let Some(id) = obj.remove("styleRef") {
                        obj.extend(styles["styles"][id.as_str().unwrap()].as_object().unwrap().clone());
                    }
                    if ["id","name","type"].iter().all(|k| obj.get(*k).is_some_and(Value::is_string)) {
                        for (key,value) in styles["defaults"].as_object().into_iter().flatten() {
                            obj.entry(key.clone()).or_insert_with(|| value.clone());
                        }
                    }
                    for child in obj.values_mut() { restore_styles(child,styles); }
                }
                Value::Array(items) => for item in items { restore_styles(item,styles); },
                _ => {}
            }
        }
        restore_styles(&mut out,&styles);
        out
    }

    #[tokio::test]
    async fn spec_export_collects_pages_and_returns_only_coverage() {
        let state = crate::bridge::server::BridgeState::new(0);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut session = crate::bridge::session::Session::new("spec-session".into(),None);
        session.ws_tx = Some(tx);
        let params = json!({"id":"root","depth":256,"fields":["geometry","content","text","style","layout","tokens","component"],"expandInstances":true,"maxBytes":24000});
        state.inner.lock().await.sessions.insert("spec-session".into(),session);
        let responder_state = state.clone();
        let responder = tokio::spawn(async move {
            for (expected,page) in [
                (params,json!({"nodes":[{"id":"root","type":"FRAME","childrenLoaded":true}],"nextCursor":"page2","complete":false})),
                (json!({"cursor":"page2","limit":500}),json!({"nodes":[{"id":"text","type":"TEXT","content":"Override","fontSize":15.5}],"nextCursor":null,"complete":true}))
            ] {
                let message = tokio::time::timeout(std::time::Duration::from_secs(2),rx.recv()).await.unwrap().unwrap();
                let request: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
                assert_eq!(request["params"],expected);
                let mut inner = responder_state.inner.lock().await;
                inner.sessions.get_mut("spec-session").unwrap().pending.remove(request["id"].as_str().unwrap()).unwrap().sender.send(Ok(page)).unwrap();
            }
        });
        let path = std::env::temp_dir().join(format!("figma-spec-test-{}.json",std::process::id()));
        let result = get_spec(BridgeHandle::Direct(state),json!({"nodeId":"root","mode":"spec","sessionId":"spec-session","outputPath":path})).await;
        let serialized = serde_json::to_value(result).unwrap();
        let payload: Value = serde_json::from_str(serialized["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(payload["coverage"]["nodesReturned"],2);
        assert_eq!(payload["coverage"]["subtreeComplete"],true);
        assert!(payload.get("nodes").is_none());
        let saved: Value = serde_json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
        assert_eq!(saved["nodes"][1]["fontSize"],15.5);
        responder.await.unwrap();
        tokio::fs::remove_file(path).await.unwrap();
    }

    #[tokio::test]
    async fn read_all_restarts_once_when_a_cursor_expired() {
        let state = crate::bridge::server::BridgeState::new(0);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut session = crate::bridge::session::Session::new("s".into(),None);
        session.ws_tx = Some(tx);
        state.inner.lock().await.sessions.insert("s".into(),session);
        let responder_state = state.clone();
        let responder = tokio::spawn(async move {
            let replies = [
                Ok(json!({"nodes":[{"id":"a"}],"nextCursor":"c1","complete":false})),
                Err("Cursor expired; start a new read_nodes request".to_string()),
                Ok(json!({"nodes":[{"id":"a"},{"id":"b"}],"nextCursor":null,"complete":true})),
            ];
            for reply in replies {
                let message = tokio::time::timeout(std::time::Duration::from_secs(2),rx.recv()).await.unwrap().unwrap();
                let request: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
                let mut inner = responder_state.inner.lock().await;
                inner.sessions.get_mut("s").unwrap().pending.remove(request["id"].as_str().unwrap()).unwrap().sender.send(reply).unwrap();
            }
        });
        let data = read_all(&BridgeHandle::Direct(state),json!({"id":"root"}),Some("s")).await.unwrap();
        assert_eq!(data["nodes"].as_array().unwrap().len(),2);
        responder.await.unwrap();
    }

    #[tokio::test]
    async fn truncated_reads_saved_to_a_file_still_report_truncation() {
        for mode in ["spec", "outline"] {
            let state = crate::bridge::server::BridgeState::new(0);
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let mut session = crate::bridge::session::Session::new("t".into(), None);
            session.ws_tx = Some(tx);
            state.inner.lock().await.sessions.insert("t".into(), session);
            let responder_state = state.clone();
            let responder = tokio::spawn(async move {
                let message = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv()).await.unwrap().unwrap();
                let request: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
                let page = json!({"nodes":[{"id":"root","type":"FRAME","name":"Root"}],"nextCursor":null,"complete":false,"totalRead":50000,"budgetReached":true});
                responder_state.inner.lock().await.sessions.get_mut("t").unwrap().pending.remove(request["id"].as_str().unwrap()).unwrap().sender.send(Ok(page)).unwrap();
            });
            let path = std::env::temp_dir().join(format!("figma-trunc-{mode}-{}.txt", std::process::id()));
            let result = get_spec(BridgeHandle::Direct(state), json!({"nodeId":"root","mode":mode,"sessionId":"t","outputPath":path})).await;
            let serialized = serde_json::to_value(result).unwrap();
            let payload: Value = serde_json::from_str(serialized["content"][0]["text"].as_str().unwrap()).unwrap();
            assert_eq!(payload["truncated"], true, "{mode}: {payload}");
            assert!(payload["notice"].as_str().unwrap().starts_with("# TRUNCATED"), "{mode}: {payload}");
            responder.await.unwrap();
            tokio::fs::remove_file(path).await.unwrap();
        }
    }

    #[tokio::test]
    async fn unresolved_variable_modes_on_any_page_surface_in_the_merged_read() {
        let state = crate::bridge::server::BridgeState::new(0);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut session = crate::bridge::session::Session::new("s".into(),None);
        session.ws_tx = Some(tx);
        state.inner.lock().await.sessions.insert("s".into(),session);
        let responder_state = state.clone();
        let responder = tokio::spawn(async move {
            for page in [json!({"nodes":[{"id":"a"}],"nextCursor":"c","complete":false,"modesUnresolved":true}),
                         json!({"nodes":[{"id":"b"}],"nextCursor":null,"complete":true})] {
                let message = tokio::time::timeout(std::time::Duration::from_secs(2),rx.recv()).await.unwrap().unwrap();
                let request: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
                responder_state.inner.lock().await.sessions.get_mut("s").unwrap().pending.remove(request["id"].as_str().unwrap()).unwrap().sender.send(Ok(page)).unwrap();
            }
        });
        let data = read_all(&BridgeHandle::Direct(state),json!({"id":"root"}),Some("s")).await.unwrap();
        assert_eq!(coverage(&data)["modesUnresolved"],true);
        responder.await.unwrap();
    }

    #[test]
    fn truncation_is_called_out_when_the_node_budget_stops_a_read() {
        let cut = truncation_notice(&json!({"complete":false,"nextCursor":null,"totalRead":50000,"budgetReached":true}));
        assert!(cut.starts_with("# TRUNCATED") && cut.contains("50000"));
        assert!(truncation_notice(&json!({"complete":true,"nextCursor":null})).is_empty());
        assert!(truncation_notice(&json!({"complete":false,"nextCursor":"c"})).is_empty());
    }

    #[test]
    fn templates_roundtrip_mixed_text_geometry_and_overrides() {
        let raw = json!({"nodes":(0..80).map(|i|json!({"id":format!("i:{i}"),"parentId":"root","childIds":[],"name":"Label","type":"TEXT",
            "content":format!("Override {i}"),"x":i,"width":15.5,"fontFamily":"Lato","fontSize":15.5,"fontWeight":"Regular",
            "segments":[{"start":0,"end":3,"fontSize":22.25,"fontWeight":"Demi"}],"componentId":"c:1","variant":{"State":if i == 0 {"Disabled"} else {"Active"}},"props":{"Text":format!("Instance {i}")}})).collect::<Vec<_>>()});
        let out = compact(&raw);
        assert!(out.to_string().len() < raw.to_string().len());
        assert_eq!(restore(out),raw);
        if let Ok(path) = std::env::var("FIGMA_SPEC_BENCH") {
            let fixture: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            let encoded = compact(&fixture);
            eprintln!("MICELLE spec: {} -> {} bytes",fixture.to_string().len(),encoded.to_string().len());
            assert!(restore(encoded) == fixture, "fixture must reconstruct exactly");
        }
        assert_eq!(coverage(&json!({"complete":true,"nodes":[{"opaque":true}]}))["subtreeComplete"],false);
        assert_eq!(coverage(&json!({"complete":true,"nodes":[{"childrenLoaded":false}]}))["subtreeComplete"],false);
    }
}
