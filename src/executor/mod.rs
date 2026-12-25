pub mod assets;

use crate::bridge::BridgeHandle;
use assets::fetch_svg_icon;
use base64::Engine;
use boa_engine::{
    builtins::promise::PromiseState,
    js_string,
    native_function::NativeFunction,
    object::FunctionObjectBuilder,
    object::builtins::JsPromise,
    property::Attribute,
    Context, JsError, JsValue, Source,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex, OnceLock};

/// Per-loop iteration cap so a runaway `while (true) {}` errors out early.
pub const LOOP_ITERATION_LIMIT: u64 = 1_000_000;
/// Wall-clock cap for one figma_write script, including bridge round-trips.
pub const SCRIPT_DEADLINE: std::time::Duration = std::time::Duration::from_secs(300);
/// Heap cap for the script worker process (see `crate::CappedAlloc`).
pub const WORKER_MEMORY_BYTES: usize = 1 << 30;
const MAX_LOG_LINES: usize = 200;
const MAX_LOG_BYTES: usize = 16 << 10;

/// A call from the script to the host. Crosses the worker's stdin/stdout as one JSON line.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "call", rename_all = "lowercase")]
pub enum HostCall {
    Op { operation: String, params: Value },
    Icon { name: String, opts: Value },
    IconSvg { name: String, opts: Value },
    Image { url: String, opts: Value },
    Log { level: String, msg: String },
}

type Host = Box<dyn Fn(HostCall) -> Result<Value, String>>;

thread_local! {
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
}

fn call_host(call: HostCall) -> Result<Value, String> {
    HOST.with(|cell| match cell.borrow().as_ref() {
        Some(host) => host(call),
        None => Err("Host channel closed".to_string()),
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecResult {
    pub success: bool,
    pub result: Option<Value>,
    pub error: Option<String>,
    pub logs: Vec<String>,
}

type ScriptOutcome = (bool, Option<Value>, Option<String>);

#[derive(Default)]
struct RunState {
    lines: Vec<String>,
    bytes: usize,
    dropped: usize,
    /// Operations were sent since the last commit_undo, so the plugin's journal may hold new nodes.
    uncommitted: bool,
    /// Operation name → calls and total round-trip time.
    timings: std::collections::BTreeMap<String, (usize, std::time::Duration)>,
    blurs: usize,
}

/// Blurs are redrawn on the GPU on every zoom and pan; past this many in one script, say so.
const BLUR_WARNING: usize = 20;
/// Scripts whose operations took less in total report no timings.
const TIMING_REPORT: std::time::Duration = std::time::Duration::from_secs(1);

fn count_blurs(params: &Value) -> usize {
    match params {
        Value::Array(items) => items.iter().map(count_blurs).sum(),
        Value::Object(map) => {
            let own = map.get("type").and_then(Value::as_str).is_some_and(|t| t.to_uppercase().ends_with("BLUR") || t == "BG_BLUR");
            usize::from(own) + map.values().map(count_blurs).sum::<usize>()
        }
        _ => 0,
    }
}

impl RunState {
    fn report(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if self.blurs > BLUR_WARNING {
            lines.push(format!("[warn] This script drew {} blur effects. Many blurs make Figma slow; prefer a semi-transparent fill or a gradient, and keep blurs for a few top layers.", self.blurs));
        }
        let total: std::time::Duration = self.timings.values().map(|(_, time)| *time).sum();
        if total >= TIMING_REPORT {
            let mut ops: Vec<_> = self.timings.iter().collect();
            ops.sort_by_key(|(_, (_, time))| std::cmp::Reverse(*time));
            let slowest: Vec<String> = ops.iter().take(5)
                .map(|(name, (calls, time))| format!("{name} ×{calls} {:.1}s", time.as_secs_f32())).collect();
            lines.push(format!("[time] {:.1}s waiting on Figma: {}", total.as_secs_f32(), slowest.join(", ")));
        }
        lines
    }
}

/// Sends one operation and records it for the rollback, timing and blur reports.
async fn run_op(bridge: &BridgeHandle, sid: Option<&str>, state: &Mutex<RunState>, operation: &str, params: Value) -> Result<Value, String> {
    let lock = || state.lock().unwrap_or_else(|e| e.into_inner());
    let blurs = count_blurs(&params);
    lock().uncommitted = true;
    let started = std::time::Instant::now();
    let result = bridge.send_operation(operation, params, sid).await;
    let mut state = lock();
    if operation == "commit_undo" { state.uncommitted = false; }
    if result.is_ok() { state.blurs += blurs; }
    let entry = state.timings.entry(operation.to_string()).or_default();
    entry.0 += 1;
    entry.1 += started.elapsed();
    result
}

/// A crash, a deadline or an uncatchable engine limit skips the script's own cleanup, so the
/// host removes what the script drew. The plugin runs this after any operation still in flight.
async fn roll_back(bridge: &BridgeHandle, sid: Option<&str>) -> String {
    let outcome = bridge.send_operation("rollback", json!({}), sid).await;
    let _ = bridge.send_operation("commit_undo", json!({}), sid).await;
    match outcome {
        Ok(reply) => match reply["removed"].as_u64().unwrap_or(0) {
            0 => String::new(),
            n => format!(" — removed the {n} node(s) this call created; edits to existing nodes were kept"),
        },
        Err(e) => format!(" — cleanup could not be confirmed ({e}); inspect the canvas before retrying"),
    }
}

// Shared HTTP client — reused across all execute_code calls so connection
// pooling is preserved and TLS handshakes are not repeated per call.
static HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

fn http_client() -> &'static reqwest::Client {
    HTTP_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .pool_max_idle_per_host(4)
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .expect("Failed to build reqwest client")
    })
}

/// Converts a script result through JSON.stringify, which rejects cycles with a TypeError;
/// JsValue::to_json recurses into a cycle until the stack overflows and aborts the daemon.
fn js_to_json(value: &JsValue, context: &mut Context) -> Result<Option<Value>, String> {
    // Boa's native stringify recurses per level too, so a deep (or cyclic) value is
    // measured iteratively first. serde_json rejects more than 128 levels anyway.
    let mut stack = vec![(value.clone(), 0usize)];
    let mut visited = 0usize;
    while let Some((item, depth)) = stack.pop() {
        let Some(object) = item.as_object() else { continue };
        if depth >= 128 { return Err("nested more than 128 levels (or cyclic)".into()); }
        visited += 1;
        if visited > 1_000_000 { return Err("more than 1,000,000 objects".into()); }
        for key in object.own_property_keys(context).map_err(|e| e.to_string())? {
            let child = object.get(key, context).map_err(|e| e.to_string())?;
            if child.is_object() { stack.push((child, depth + 1)); }
        }
    }
    let json = context.global_object().get(js_string!("JSON"), context).map_err(|e| e.to_string())?;
    let stringify = json.as_object()
        .and_then(|object| object.get(js_string!("stringify"), context).ok())
        .and_then(|function| function.as_callable())
        .ok_or("JSON.stringify is unavailable")?;
    let text = stringify.call(&json, std::slice::from_ref(value), context).map_err(|e| e.to_string())?;
    match text.as_string() {
        Some(text) => serde_json::from_str(&text.to_std_string_escaped()).map(Some).map_err(|e| e.to_string()),
        None => Ok(None), // functions and symbols stringify to undefined
    }
}

/// Runs one host call from a script: bridge ops, icon/image downloads, logs.
async fn handle_host(call: HostCall, bridge: &BridgeHandle, sid: Option<&str>, logs: &Mutex<RunState>) -> Result<Value, String> {
    let http_client = http_client();
    match call {
        HostCall::Op { operation, params } => run_op(bridge, sid, logs, &operation, params).await,
        HostCall::Icon { name, opts } => {
            let size = opts.get("size").and_then(|v| v.as_f64()).unwrap_or(24.0);
            let fill = opts.get("fill").and_then(|v| v.as_str()).unwrap_or("#1E3150").to_string();
            let svg = fetch_svg_icon(http_client, &name, size, &fill).await?;
            // Every other option is a create() option (parentId, key, layoutPositioning…),
            // so create's strict key check covers it.
            let mut create_params = opts.clone();
            let Some(obj) = create_params.as_object_mut() else { return Err("loadIcon options must be an object".into()) };
            obj.remove("size");
            obj.insert("type".into(), json!("SVG"));
            obj.insert("width".into(), json!(size));
            obj.insert("height".into(), json!(size));
            obj.insert("svg".into(), json!(svg));
            obj.insert("fill".into(), json!(fill));
            obj.entry("name").or_insert_with(|| json!(format!("icon/{}", name.rsplit(':').next().unwrap_or(&name))));
            run_op(bridge, sid, logs, "create", create_params).await
        }
        HostCall::IconSvg { name, opts } => {
            let size = opts.get("size").and_then(|v| v.as_f64()).unwrap_or(24.0);
            let fill = opts.get("fill").and_then(|v| v.as_str()).unwrap_or("#1E3150").to_string();
            Ok(json!({ "svg": fetch_svg_icon(http_client, &name, size, &fill).await? }))
        }
        HostCall::Image { url, opts } => {
            let bytes = match http_client.get(&url).send().await {
                Ok(r) if r.status().is_success() => assets::read_capped(r, assets::MAX_IMAGE_BYTES).await
                    .map_err(|e| format!("Failed to read image bytes: {}", e))?,
                Ok(r) => return Err(format!("Image download failed with HTTP {}", r.status())),
                Err(e) => return Err(format!("Failed to fetch image: {}", e)),
            };
            let mut create_params = json!({
                "type": "IMAGE",
                "name": opts.get("name").and_then(|v| v.as_str()).unwrap_or("image"),
                "width": opts.get("width").and_then(|v| v.as_f64()).unwrap_or(100.0),
                "height": opts.get("height").and_then(|v| v.as_f64()).unwrap_or(100.0),
                "imageData": base64::engine::general_purpose::STANDARD.encode(&bytes),
                "scaleMode": opts.get("scaleMode").and_then(|v| v.as_str()).unwrap_or("FILL"),
            });
            if let Some(pid) = opts.get("parentId") { create_params["parentId"] = pid.clone(); }
            if let Some(x) = opts.get("x") { create_params["x"] = x.clone(); }
            if let Some(y) = opts.get("y") { create_params["y"] = y.clone(); }
            if let Some(cr) = opts.get("cornerRadius") { create_params["cornerRadius"] = cr.clone(); }
            run_op(bridge, sid, logs, "create", create_params).await
        }
        HostCall::Log { level, msg } => {
            let line = match level.as_str() {
                "error" | "warn" | "info" => format!("[{}] {}", level, msg),
                _ => msg,
            };
            let mut logs = logs.lock().unwrap_or_else(|e| e.into_inner());
            if logs.lines.len() < MAX_LOG_LINES && logs.bytes + line.len() <= MAX_LOG_BYTES {
                logs.bytes += line.len();
                logs.lines.push(line);
            } else {
                logs.dropped += 1;
            }
            Ok(Value::Null)
        }
    }
}

pub async fn execute_code(
    code: &str,
    bridge: BridgeHandle,
    session_id: Option<String>,
) -> ExecResult {
    let logs = Arc::new(Mutex::new(RunState::default()));
    // The test binary cannot act as a worker. Exclude the in-process path
    // from production altogether; a failed spawn must not execute a script.
    #[cfg(test)]
    let run = run_in_process(code.to_string(), bridge.clone(), session_id.clone(), logs.clone());
    #[cfg(not(test))]
    let run = async {
        match spawn_worker() {
            Ok(child) => run_in_worker(child, code, &bridge, session_id.as_deref(), &logs).await,
            Err(error) => {
                tracing::warn!(%error, "Could not start isolated Figma script worker");
                (false, None, Some("Could not start the isolated script worker; no script ran. Check the bridge service and try again.".into()))
            }
        }
    };
    // Dropping a timed-out worker kills it (kill_on_drop), so a runaway script stops using CPU.
    let (success, result, mut error) = tokio::time::timeout(SCRIPT_DEADLINE, run).await
        .unwrap_or_else(|_| (false, None, Some(format!("Script exceeded the {}s deadline", SCRIPT_DEADLINE.as_secs()))));

    let logs = std::mem::take(&mut *logs.lock().unwrap_or_else(|e| e.into_inner()));
    if !success && logs.uncommitted {
        let note = roll_back(&bridge, session_id.as_deref()).await;
        error.get_or_insert_default().push_str(&note);
    }
    let report = logs.report();
    let mut lines = logs.lines;
    if logs.dropped > 0 { lines.push(format!("…{} more lines", logs.dropped)); }
    lines.extend(report);
    ExecResult { success, result, error, logs: lines }
}

/// Scripts run in a child process so one that exhausts memory, overflows the stack or
/// outlives the deadline takes down only itself, never the daemon.
#[cfg(not(test))]
fn spawn_worker() -> std::io::Result<tokio::process::Child> {
    let exe = std::env::current_exe()?;
    let mut command = tokio::process::Command::new(exe);
    command.arg("--script-worker")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: the daemon has no console to share
    command.spawn()
}

#[cfg(not(test))]
async fn run_in_worker(mut child: tokio::process::Child, code: &str, bridge: &BridgeHandle, sid: Option<&str>, logs: &Mutex<RunState>) -> ScriptOutcome {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
    let (Some(mut stdin), Some(stdout), Some(mut stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
        return (false, None, Some("Script worker has no stdio".into()));
    };
    let mut lines = tokio::io::BufReader::new(stdout).lines();
    let send = |value: Value| format!("{value}\n");
    if stdin.write_all(send(json!({"code": code})).as_bytes()).await.is_err() {
        return (false, None, Some("Script worker did not start".into()));
    }
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
        if let Some(done) = message.get("done") {
            return (done["success"].as_bool().unwrap_or(false), done.get("result").filter(|v| !v.is_null()).cloned(), done["error"].as_str().map(str::to_owned));
        }
        let Ok(call) = serde_json::from_value::<HostCall>(message) else { continue };
        let is_log = matches!(call, HostCall::Log { .. });
        let reply = match handle_host(call, bridge, sid, logs).await {
            Ok(value) => json!({"ok": value}),
            Err(error) => json!({"err": error}),
        };
        if !is_log && stdin.write_all(send(reply).as_bytes()).await.is_err() { break; }
    }
    // The worker ended without a result: it crashed. Its stderr says why.
    let mut detail = String::new();
    let _ = (&mut stderr).take(4096).read_to_string(&mut detail).await;
    let reason = if detail.contains("memory allocation") {
        format!("Script ran out of memory ({} MB limit)", WORKER_MEMORY_BYTES >> 20)
    } else if detail.contains("overflow") {
        "Script overflowed the stack (too deep recursion or nesting)".to_string()
    } else {
        format!("Script worker crashed: {}", detail.trim())
    };
    (false, None, Some(reason))
}

#[cfg(test)]
async fn run_in_process(code: String, bridge: BridgeHandle, sid: Option<String>, logs: Arc<Mutex<RunState>>) -> ScriptOutcome {
    type Request = (HostCall, std::sync::mpsc::Sender<Result<Value, String>>);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Request>();
    let handler = tokio::spawn(async move {
        while let Some((call, resp)) = rx.recv().await {
            let _ = resp.send(handle_host(call, &bridge, sid.as_deref(), &logs).await);
        }
    });
    let outcome = tokio::task::spawn_blocking(move || {
        run_script(&code, Box::new(move |call| {
            let (resp_tx, resp_rx) = std::sync::mpsc::channel();
            tx.send((call, resp_tx)).map_err(|_| "Host channel closed".to_string())?;
            resp_rx.recv().map_err(|_| "Bridge request cancelled".to_string())?
        }))
    }).await.unwrap_or_else(|e| (false, None, Some(format!("Execution task panicked: {}", e))));
    let _ = handler.await;
    outcome
}

/// Entry point of `figma-rust-mcp --script-worker`: reads `{"code"}` from stdin, answers host calls
/// over stdin/stdout, and prints `{"done": …}`. Nothing else may write to stdout.
pub fn run_worker() {
    fn read_line(input: &mut impl BufRead) -> Option<Value> {
        let mut line = String::new();
        input.read_line(&mut line).ok().filter(|n| *n > 0)?;
        serde_json::from_str(&line).ok()
    }
    fn write_line(value: &Value) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{value}");
        let _ = out.flush();
    }
    let mut input = std::io::stdin().lock();
    let Some(code) = read_line(&mut input).and_then(|v| v["code"].as_str().map(str::to_owned)) else { return };
    let input = RefCell::new(input);
    let outcome = run_script(&code, Box::new(move |call| {
        let is_log = matches!(call, HostCall::Log { .. });
        write_line(&serde_json::to_value(&call).map_err(|e| e.to_string())?);
        if is_log { return Ok(Value::Null); }
        let reply = read_line(&mut *input.borrow_mut()).ok_or("Host closed the channel")?;
        match reply.get("err").and_then(Value::as_str) {
            Some(error) => Err(error.to_string()),
            None => Ok(reply.get("ok").cloned().unwrap_or(Value::Null)),
        }
    }));
    let (success, result, error) = outcome;
    write_line(&json!({"done": {"success": success, "result": result, "error": error}}));
}

fn arg_string(args: &[JsValue], index: usize) -> String {
    args.get(index).and_then(|v| v.as_string()).map(|s| s.to_std_string_escaped()).unwrap_or_default()
}

fn arg_json(args: &[JsValue], index: usize) -> Value {
    args.get(index).and_then(|v| v.as_string()).and_then(|s| serde_json::from_str(&s.to_std_string_escaped()).ok()).unwrap_or_else(|| json!({}))
}

/// Host results reach JS as a JSON string the prelude parses; errors become exceptions.
fn host_result(result: Result<Value, String>) -> Result<JsValue, JsError> {
    match result {
        Ok(value) => Ok(JsValue::from(js_string!(serde_json::to_string(&value).unwrap_or_else(|_| "null".to_string())))),
        Err(error) => Err(JsError::from_opaque(JsValue::from(js_string!(error)))),
    }
}

fn register(context: &mut Context, name: &'static str, function: NativeFunction) {
    let object = FunctionObjectBuilder::new(context.realm(), function).name(js_string!(name)).length(2).build();
    context.register_global_property(js_string!(name), object, Attribute::all()).expect("fresh context has no host globals");
}

/// Runs a script synchronously against `host`; used by the worker and the in-process unit tests.
fn run_script(code: &str, host: Host) -> ScriptOutcome {
    HOST.with(|cell| *cell.borrow_mut() = Some(host));
    let outcome = eval_script(code);
    HOST.with(|cell| *cell.borrow_mut() = None);
    outcome
}

fn eval_script(code: &str) -> ScriptOutcome {
    let mut context = Context::default();
    context.runtime_limits_mut().set_loop_iteration_limit(LOOP_ITERATION_LIMIT);

    register(&mut context, "__host_console", NativeFunction::from_copy_closure(|_this, args, _ctx| {
        let _ = call_host(HostCall::Log { level: arg_string(args, 0), msg: arg_string(args, 1) });
        Ok(JsValue::undefined())
    }));
    register(&mut context, "__host_op", NativeFunction::from_copy_closure(|_this, args, _ctx| {
        host_result(call_host(HostCall::Op { operation: arg_string(args, 0), params: arg_json(args, 1) }))
    }));
    register(&mut context, "__host_icon", NativeFunction::from_copy_closure(|_this, args, _ctx| {
        host_result(call_host(HostCall::Icon { name: arg_string(args, 0), opts: arg_json(args, 1) }))
    }));
    register(&mut context, "__host_icon_svg", NativeFunction::from_copy_closure(|_this, args, _ctx| {
        host_result(call_host(HostCall::IconSvg { name: arg_string(args, 0), opts: arg_json(args, 1) }))
    }));
    register(&mut context, "__host_image", NativeFunction::from_copy_closure(|_this, args, _ctx| {
        host_result(call_host(HostCall::Image { url: arg_string(args, 0), opts: arg_json(args, 1) }))
    }));

    let prelude = r##"
const console = {
    log: (...args) => __host_console("log", args.map(x => typeof x === "object" ? JSON.stringify(x, null, 2) : String(x)).join(" ")),
    error: (...args) => __host_console("error", args.map(x => typeof x === "object" ? JSON.stringify(x, null, 2) : String(x)).join(" ")),
    warn: (...args) => __host_console("warn", args.map(x => typeof x === "object" ? JSON.stringify(x, null, 2) : String(x)).join(" ")),
    info: (...args) => __host_console("info", args.map(x => typeof x === "object" ? JSON.stringify(x, null, 2) : String(x)).join(" ")),
};

function __callHost(op, params = {}) {
    try {
        const raw = __host_op(op, JSON.stringify(params));
        return JSON.parse(raw);
    } catch (e) {
        throw new Error(String(e));
    }
}

// The sandbox API: figma.<name>(params) → plugin operation.
const OPS = {
    status: "status", listPages: "listPages", setPage: "setPage", createPage: "createPage",
    query: "query", create: "create", modify: "modify", delete: "delete", clone: "clone", resize: "resize",
    group: "group", ungroup: "ungroup", flatten: "flatten", detach: "detach",
    listComponents: "listComponents", instantiate: "instantiate", createComponent: "createComponent",
    setComponentProperties: "setComponentProperties", getComponentProperties: "getComponentProperties",
    swapComponent: "swapComponent", addComponentProperty: "addComponentProperty",
    bindComponentPropertyToText: "bindComponentPropertyToText", removeComponentProperty: "removeComponentProperty",
    bindComponentProperty: "bindComponentProperty", unbindComponentProperty: "unbindComponentProperty",
    ensureLibrary: "ensure_library", getLibraryTokens: "get_library_tokens",
    createVariableCollection: "createVariableCollection", createVariable: "createVariable", applyVariable: "applyVariable",
    modifyVariable: "modifyVariable", setupDesignTokens: "setupDesignTokens",
    addVariableMode: "addVariableMode", renameVariableMode: "renameVariableMode", removeVariableMode: "removeVariableMode",
    setVariableValue: "setVariableValue", setFrameVariableMode: "setFrameVariableMode", clearFrameVariableMode: "clearFrameVariableMode",
    createPaintStyle: "createPaintStyle", createTextStyle: "createTextStyle", applyTextStyle: "applyTextStyle",
    setSelection: "set_selection", setViewport: "set_viewport",
    setReactions: "setReactions", removeReactions: "removeReactions", getReactions: "getReactions", setScrollBehavior: "setScrollBehavior",
    loadAllPages: "loadAllPagesAsync",
    getSelection: "get_selection", getDesign: "get_design", screenshot: "screenshot",
    exportSvg: "export_svg", exportImage: "export_image", getStyles: "get_styles", getLocalComponents: "get_local_components",
    getViewport: "get_viewport", getVariables: "get_variables", getNodeDetail: "get_node_detail", readNodes: "read_nodes",
    searchNodes: "search_nodes", scanDesign: "scan_design",
    listAvailableFonts: "list_available_fonts", loadFont: "load_font", commitUndo: "commit_undo",
};

const api = { notify: (msg) => Promise.resolve(msg) };
for (const [name, op] of Object.entries(OPS)) api[name] = async (params = {}) => __callHost(op, params);

const __batchFailures = new WeakMap();
function __batchOutcomeFor(error) { return __batchFailures.get(error); }
function __recordBatchFailure(error, outcome) {
    __batchFailures.set(error, outcome);
    error.batchOutcome = outcome;
}
api.batch = async (operations) => {
    try {
        return __callHost("batch", { operations });
    } catch (e) {
        const message = String(e.message || e);
        const marker = "\nBatch outcome: ";
        const at = message.lastIndexOf(marker);
        if (at < 0) throw e;
        let outcome;
        try { outcome = JSON.parse(message.slice(at + marker.length)); } catch (_) { throw e; }
        if (!outcome || outcome.status !== "partial_or_unknown") throw e;
        const error = new Error(message.slice(0, at));
        __recordBatchFailure(error, outcome);
        throw error;
    }
};
// query returns a plain array; when the limit cut it short, the log and nodes.truncated say so.
api.query = async (params = {}) => {
    const reply = __callHost("query", { ...params, envelope: true });
    if (Array.isArray(reply)) return reply; // plugin older than the envelope
    if (reply.truncated) {
        reply.nodes.truncated = true;
        console.warn("query returned the first " + reply.limit + (reply.total ? " of " + reply.total : "") + " matches, more exist. Narrow it with parentId, type or name, or raise limit.");
    }
    return reply.nodes;
};
api.getNodeById = async (id) => ((await api.query({ id }))[0] || null);
api.getChildren = async (parentId) => api.query({ parentId });
api.getPageNodes = async () => api.query();
api.getLocalComponents = async ({ query, ...params } = {}) => {
    const data = __callHost("get_local_components", params);
    if (!query) return data;
    const needle = String(query).toLowerCase();
    const hit = (c) => [c.name, c.setName, c.description].some((s) => s && s.toLowerCase().includes(needle));
    const components = data.components.filter(hit), componentSets = data.componentSets.filter(hit);
    return { ...data, components, componentSets, total: components.length + componentSets.length };
};
api.byKey = async (key, opts = {}) => __callHost("find_by_key", { ...opts, key });
api.zoomToFit = async (opts = {}) => {
    const nodeIds = opts.nodeIds || (opts.nodeId ? [opts.nodeId] : []);
    return __callHost("set_viewport", { nodeId: nodeIds[0] || null });
};

api.loadImage = async (url, opts = {}) => {
    try { return JSON.parse(__host_image(url, JSON.stringify(opts))); } catch (e) { throw new Error(String(e)); }
};
api.loadIcon = async (iconName, opts = {}) => {
    try { return JSON.parse(__host_icon(iconName, JSON.stringify(opts))); } catch (e) { throw new Error(String(e)); }
};
api.loadIconIn = async (iconName, opts = {}) => {
    const { containerSize = 40, fill = "#6C5CE7", bgOpacity = 0.1, iconSize, noContainer, parentId, ...rest } = opts;
    const iSize = iconSize || Math.floor(containerSize / 2);
    if (noContainer) return api.loadIcon(iconName, { parentId, size: iSize, fill });
    const container = await api.create({
        type: "FRAME", name: "icon-" + iconName + "-wrap", parentId,
        width: containerSize, height: containerSize, fill, fillOpacity: bgOpacity, cornerRadius: Math.floor(containerSize / 2),
        layoutMode: "HORIZONTAL", primaryAxisAlignItems: "CENTER", counterAxisAlignItems: "CENTER", ...rest,
    });
    await api.loadIcon(iconName, { parentId: container.id, size: iSize, fill });
    return container;
};

// render(tree): one call builds a whole tree. { type: "ICON", name, size, fill }
// nodes are fetched here (the plugin cannot reach the network) and drawn as SVG.
api.render = async (tree, opts = {}) => {
    const resolve = (spec) => {
        if (!spec || typeof spec !== "object") throw new Error("render: every node must be an object");
        let out = spec;
        if (spec.type === "ICON") {
            const { type, name, size = 24, fill = "#1E3150", ...rest } = spec;
            if (!name) throw new Error("render: ICON needs a name");
            const { svg } = JSON.parse(__host_icon_svg(name, JSON.stringify({ size, fill })));
            out = { name: "icon/" + name.split(":").pop(), ...rest, type: "SVG", svg, width: size, height: size, fill };
        }
        return Array.isArray(out.children) ? { ...out, children: out.children.map(resolve) } : out;
    };
    let resolved;
    try { resolved = resolve(tree); } catch (e) { throw new Error(String(e && e.message || e)); }
    return __callHost("render", { ...opts, tree: resolved });
};

// Old names and real Plugin API calls fail with the call to use instead.
const RENAMED = {
    get_page_nodes: "getPageNodes()", ensure_library: "ensureLibrary()", get_library_tokens: "getLibraryTokens()",
    set_selection: "setSelection()", set_viewport: "setViewport()", get_selection: "getSelection()", get_design: "getDesign()",
    export_svg: "exportSvg()", export_image: "exportImage()", get_styles: "getStyles()", get_local_components: "getLocalComponents()",
    get_viewport: "getViewport()", get_variables: "getVariables()", get_node_detail: "getNodeDetail()", read_nodes: "readNodes()",
    search_nodes: "searchNodes()", scan_design: "scanDesign()", zoom_to_fit: "zoomToFit()", getNode: "getNodeById()",
    loadAllPagesAsync: "loadAllPages()", loadFontAsync: "loadFont({ family, style })", getCurrentPage: "status()",
    append: "modify({ id: childId, parentId })",
};
const PLUGIN_API = {
    createFrame: 'create({ type: "FRAME", ... })', createRectangle: 'create({ type: "RECTANGLE", ... })',
    createEllipse: 'create({ type: "ELLIPSE", ... })', createLine: 'create({ type: "LINE", ... })',
    createText: 'create({ type: "TEXT", content, ... })', createVector: 'create({ type: "VECTOR", d, ... })',
    createNodeFromSvg: 'create({ type: "SVG", svg, ... })', getNodeByIdAsync: "getNodeById(id)",
    currentPage: "status() or getPageNodes()", root: "listPages()", listAvailableFontsAsync: "listAvailableFonts({ query })",
};
const figma = new Proxy(api, {
    get(target, prop) {
        if (typeof prop === "symbol" || prop in target) return target[prop];
        if (prop === "then" || prop === "toJSON") return undefined;
        if (RENAMED[prop]) throw new Error("figma." + prop + " was renamed: use figma." + RENAMED[prop]);
        if (PLUGIN_API[prop]) throw new Error("figma." + prop + " is the Figma Plugin API, not this sandbox: use figma." + PLUGIN_API[prop]);
        throw new Error("figma." + prop + " does not exist. See figma_docs { section: \"api\" }.");
    },
});
"##;

    if let Err(e) = context.eval(Source::from_bytes(prelude)) {
        return (false, None, Some(format!("Sandbox initialization failed: {}", e)));
    }

    // A failed script first removes the nodes it created (handlers.rollback), then
    // every script commits, so each figma_write is one undo step. An older plugin
    // without these ops just fails those calls, which are ignored. catch + rethrow,
    // not finally: Boa rejects an async function whose try returns through a
    // finally with the return value.
    let wrapped_code = format!(
        "(async () => {{ let __ok = true, __out; try {{ __out = await (async () => {{\n{}\n}})(); }} catch (e) {{ __ok = false; __out = e; try {{ const r = JSON.parse(__host_op(\"rollback\", \"{{}}\")); if (r && r.removed) {{ __out = new Error(String(e && e.message || e) + \" — removed the \" + r.removed + \" node(s) this call created; edits to existing nodes were kept\"); const outcome = __batchOutcomeFor(e); if (outcome) __recordBatchFailure(__out, outcome); }} }} catch (_) {{}} }} try {{ __host_op(\"commit_undo\", \"{{}}\"); }} catch (e) {{}} if (!__ok) throw __out; return __out; }})()",
        code
    );
    let eval_res = context.eval(Source::from_bytes(&wrapped_code)).and_then(|value| {
        // Code can close the async wrapper early, leaving a non-promise completion value.
        let Some(object) = value.as_object() else { return Ok(value) };
        let promise = JsPromise::from_object(object.clone())?;
        context.run_jobs()?;
        match promise.state() {
            PromiseState::Fulfilled(value) => Ok(value),
            PromiseState::Rejected(error) => Err(JsError::from_opaque(error)),
            PromiseState::Pending => Err(JsError::from_opaque(JsValue::from(js_string!("Script stopped before it finished: a loop ran past 1,000,000 iterations, or it awaited a promise that never settles")))),
        }
    });

    match eval_res {
        Ok(js_val) => {
            let result_val: Option<Value> = if js_val.is_undefined() || js_val.is_null() {
                None
            } else if let Some(s) = js_val.as_string() {
                Some(Value::String(s.to_std_string_escaped()))
            } else if let Some(b) = js_val.as_boolean() {
                Some(Value::Bool(b))
            } else if let Some(n) = js_val.as_number() {
                Some(json!(n))
            } else {
                // The script's writes already ran, so report success (a failure invites a
                // duplicate re-run) but say why the value is missing instead of returning null.
                match js_to_json(&js_val, &mut context) {
                    Ok(value) => value,
                    Err(e) => Some(json!(format!("[result not JSON-serializable: {e}]"))),
                }
            };
            (true, result_val, None)
        }
        Err(e) => {
            let mut err_msg = e.to_string();
            if err_msg.contains("ReferenceError") {
                err_msg.push_str("\nNote: Each figma_write call runs in an isolated sandbox — variables from previous calls are not available. Re-query node IDs with figma.get_page_nodes() or figma.query() at the start of each call.");
            }
            let batch_outcome = e.as_opaque()
                .and_then(|error| {
                    let lookup = context.global_object().get(js_string!("__batchOutcomeFor"), &mut context).ok()?;
                    lookup.as_callable()?.call(&JsValue::undefined(), std::slice::from_ref(error), &mut context).ok()
                })
                .and_then(|value| js_to_json(&value, &mut context).ok().flatten())
                .filter(|value| value["status"] == "partial_or_unknown")
                .map(|value| json!({"batchOutcome": value}));
            (false, batch_outcome, Some(err_msg))
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn batch_failure_reports_context_without_reclassifying_other_errors() {
        use super::{run_script, HostCall};
        let report = serde_json::json!({
            "status": "partial_or_unknown",
            "completed": [{"index": 0, "operation": "modify", "reportedIds": ["1:2"]}],
            "failed": {"index": 1, "operation": "delete", "candidateIds": ["1:3"]},
            "removedCreatedCount": 0,
            "skippedCount": 1,
        });
        let detail = format!("batch op 1 failed. Inspect the canvas before retrying.\nBatch outcome: {report}");
        let (ok, result, message) = run_script("await figma.batch([]);", Box::new(move |call| match call {
            HostCall::Op { operation, .. } if operation == "batch" => Err(detail.clone()),
            HostCall::Op { operation, .. } if operation == "rollback" => Ok(serde_json::json!({"removed": 1})),
            _ => Ok(serde_json::Value::Null),
        }));
        assert!(!ok);
        assert_eq!(result, Some(serde_json::json!({"batchOutcome": report})));
        let message = message.unwrap_or_default();
        assert!(message.contains("Inspect the canvas") && message.contains("removed the 1 node"), "{message}");
        assert!(!message.contains("Batch outcome:"), "{message}");

        let (ok, result, message) = run_script(
            r#"const error = new Error("ordinary"); error.batchOutcome = {status: "partial_or_unknown"}; throw error;"#,
            Box::new(|_| Ok(serde_json::Value::Null)),
        );
        assert!(!ok);
        assert!(result.is_none());
        assert!(message.unwrap_or_default().contains("ordinary"));
    }

    #[test]
    fn async_functions_accept_rest_parameters() {
        // boa_engine 0.19 panicked here and took the script worker down.
        let (ok, result, error) = super::run_script("async function f(...a) { return a.length; } const g = async (x, ...a) => a; return [await f(1, 2), await g(1, 2)];",
            Box::new(|_| Ok(serde_json::Value::Null)));
        assert!(ok, "{error:?}");
        assert_eq!(result, Some(serde_json::json!([2, [2]])));
    }

    #[test]
    fn query_reports_truncation_and_components_filter_by_query() {
        use super::{run_script, HostCall};
        use serde_json::json;
        let (ok, result, error) = run_script("const n = await figma.query({ type: 'TEXT' }); const c = await figma.getLocalComponents({ query: 'BTN' }); return [n.length, n.truncated, c.total, c.components[0].name];",
            Box::new(|call| match call {
                HostCall::Op { operation, .. } if operation == "query" => Ok(json!({"nodes": [{"id": "1:1"}], "truncated": true, "limit": 1})),
                HostCall::Op { operation, .. } if operation == "get_local_components" =>
                    Ok(json!({"components": [{"name": "card"}, {"name": "btn/primary"}], "componentSets": [], "total": 2})),
                HostCall::Log { level, msg } => { assert!(level == "warn" && msg.contains("more exist"), "{msg}"); Ok(json!(null)) }
                _ => Ok(json!(null)),
            }));
        assert!(ok, "{error:?}");
        assert_eq!(result, Some(json!([1, true, 1, "btn/primary"])));
    }

    #[test]
    fn run_state_reports_slow_operations_and_many_blurs() {
        use serde_json::json;
        let tree = json!({"tree": {"type": "FRAME", "effects": [{"type": "BACKGROUND_BLUR"}, {"type": "DROP_SHADOW"}],
            "children": [{"type": "TEXT", "effects": [{"type": "LAYER_BLUR"}]}]}});
        assert_eq!(super::count_blurs(&tree), 2);
        let mut state = super::RunState { blurs: super::BLUR_WARNING, ..Default::default() };
        state.timings.insert("query".into(), (2, std::time::Duration::from_millis(200)));
        assert!(state.report().is_empty());
        state.blurs += 1;
        state.timings.insert("render".into(), (3, std::time::Duration::from_millis(1800)));
        let report = state.report().join("\n");
        assert!(report.contains("21 blur effects") && report.contains("2.0s waiting on Figma: render ×3 1.8s, query ×2 0.2s"), "{report}");
    }

    #[tokio::test]
    async fn unserializable_result_is_explained_not_null() {
        let bridge = crate::bridge::BridgeHandle::Direct(crate::bridge::BridgeState::new(0));
        for code in ["const a = {}; a.self = a; return a;", "let a = []; for (let i = 0; i < 100000; i++) a = [a]; return a;"] {
            let res = super::execute_code(code, bridge.clone(), None).await;
            assert!(res.success);
            assert!(res.result.as_ref().and_then(|v| v.as_str()).is_some_and(|s| s.contains("not JSON-serializable")), "{:?}", res.result);
        }
        let res = super::execute_code("return { a: [1, { b: 'x' }], f() {} };", bridge, None).await;
        assert_eq!(res.result, Some(serde_json::json!({"a": [1, {"b": "x"}]})));
    }

    #[tokio::test]
    async fn old_names_and_plugin_api_calls_fail_with_the_replacement() {
        let bridge = crate::bridge::BridgeHandle::Direct(crate::bridge::BridgeState::new(0));
        for (code, hint) in [
            ("await figma.get_page_nodes();", "figma.getPageNodes()"),
            ("figma.createFrame();", "create({ type: \"FRAME\""),
            ("await figma.nope();", "does not exist"),
        ] {
            let res = super::execute_code(code, bridge.clone(), None).await;
            assert!(res.error.as_deref().is_some_and(|e| e.contains(hint)), "{code}: {:?}", res.error);
        }
        let res = super::execute_code("return [typeof figma.create, typeof figma.render, typeof figma.byKey];", bridge, None).await;
        assert_eq!(res.result, Some(serde_json::json!(["function", "function", "function"])));
    }

    #[tokio::test]
    async fn code_escaping_the_async_wrapper_does_not_panic() {
        let bridge = crate::bridge::BridgeHandle::Direct(crate::bridge::BridgeState::new(0));
        let res = super::execute_code("})(); (() => {", bridge, None).await;
        assert!(res.error.as_deref().is_none_or(|e| !e.contains("panicked")), "{:?}", res.error);
    }

    #[tokio::test]
    async fn runaway_loop_fails_instead_of_hanging() {
        let bridge = crate::bridge::BridgeHandle::Direct(crate::bridge::BridgeState::new(0));
        let res = tokio::time::timeout(std::time::Duration::from_secs(30), super::execute_code("while (true) {}", bridge, None))
            .await
            .expect("sandbox must stop runaway loops");
        assert!(!res.success);
        assert!(res.error.unwrap_or_default().to_lowercase().contains("loop"));
    }

    #[tokio::test]
    async fn sandbox_supports_modern_syntax_documented_in_figma_docs() {
        let bridge = crate::bridge::BridgeHandle::Direct(crate::bridge::BridgeState::new(0));
        let res = super::execute_code("const o = {a: {b: 1}}; const c = {...o, d: 2}; const [x] = [o?.a?.b]; return [x, o.z ?? 5, c.d, `t${1}`, typeof setTimeout];", bridge, None).await;
        assert_eq!(res.result, Some(serde_json::json!([1, 5, 2, "t1", "undefined"])), "{:?}", res.error);
    }

    #[tokio::test]
    async fn returns_objects_keeps_trailing_logs_and_caps_log_volume() {
        let bridge = crate::bridge::BridgeHandle::Direct(crate::bridge::BridgeState::new(0));
        let res = super::execute_code("console.log('last'); return {a: [1, 'x']};", bridge.clone(), None).await;
        assert_eq!(res.result, Some(serde_json::json!({"a": [1, "x"]})));
        assert_eq!(res.logs, ["last"]);
        let res = super::execute_code("for (let i = 0; i < 300; i++) console.log(i);", bridge, None).await;
        assert_eq!(res.logs.len(), super::MAX_LOG_LINES + 1);
        assert_eq!(res.logs.last().unwrap(), "…100 more lines");
    }
}
