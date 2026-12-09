use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::oneshot;

pub const HEALTH_TTL_MS: u64 = 120_000;
pub const SESSION_EXPIRE_MS: u64 = 1_800_000;
pub const MAX_QUEUE: usize = 50;
pub const READ_CACHE_ENTRIES: usize = 64;
pub const READ_CACHE_BYTES: usize = 32 << 20;

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueuedOp {
    pub id: String,
    pub operation: String,
    pub params: Value,
    /// Epoch ms after which the bridge has already told the caller the op failed;
    /// the plugin must not run it (a retry would duplicate a write).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PollResponse {
    pub requests: Vec<QueuedOp>,
    pub mode: String,
    #[serde(rename = "sessionId")]
    pub session_id: String,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct SessionStats {
    pub ops: usize,
    #[serde(rename = "avgLatencyMs")]
    pub avg_latency_ms: u64,
}

pub struct PendingOp {
    pub sender: oneshot::Sender<Result<Value, String>>,
    pub start_ms: u64,
    /// The dispatched op, kept so it can be re-queued if the transport dies
    /// before the plugin ever acknowledged it.
    pub op: QueuedOp,
    /// Set once the plugin confirms it received the op over the WebSocket. An
    /// acknowledged op is already running in the plugin, so it must never be
    /// re-queued — that would run a write twice.
    pub acked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveSelection {
    pub count: usize,
    #[serde(rename = "pageName")]
    pub page_name: Option<String>,
    pub selection: Vec<Value>,
    #[serde(rename = "fullNode")]
    pub full_node: Option<Value>,
    #[serde(rename = "updatedAt")]
    pub updated_at: u64,
}

pub struct CachedRead {
    pub value: Arc<Value>,
    pub bytes: usize,
    /// Root node id parsed once at insert, so invalidation never re-parses keys.
    pub root: Option<String>,
}

/// A section scan in flight: chunks merge straight into the live index.
pub struct SectionScan {
    pub scan_id: String,
    pub section_id: String,
    pub revision: u64,
    pub seen: std::collections::HashSet<String>,
}

const MAX_OTHER_PAGES: usize = 8;

pub struct Session {
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub bridge_calls: u64,
    pub bridge_time_ms: u64,
    pub read_cache: HashMap<String, CachedRead>,
    pub read_cache_order: VecDeque<String>,
    pub read_cache_bytes: usize,
    pub pending_index: Option<(String, crate::bridge::index::FigmaIndex, Value)>,
    /// The section scan streaming into `index` right now.
    pub section_scan: Option<SectionScan>,
    /// Indexes of pages that are not the active one, kept so switching back does not start over.
    pub other_pages: HashMap<String, crate::bridge::index::FigmaIndex>,
    pub node_revision: u64,
    pub resync_requested: bool,
    pub cache_revision: u64,
    pub id: String,
    pub file_name: String,
    /// When the WebSocket last closed; keeps the session alive for SESSION_EXPIRE_MS after a
    /// disconnect (last_poll_at drops to 0 so is_connected() turns false immediately).
    pub disconnected_at: u64,
    pub document_id: Option<String>,
    pub last_poll_at: u64,
    pub queue: Vec<QueuedOp>,
    pub pending: HashMap<String, PendingOp>,
    pub long_poll: Option<oneshot::Sender<PollResponse>>,
    pub poll_generation: u64,
    pub ws_tx: Option<tokio::sync::mpsc::UnboundedSender<axum::extract::ws::Message>>,
    pub stats: SessionStats,
    pub index: Option<crate::bridge::index::FigmaIndex>,
    pub active_selection: Option<ActiveSelection>,
    pub runtime_version: Option<String>,
    pub protocol_version: Option<u64>,
    pub operations: Option<Vec<String>>,
}

impl Session {
    pub fn new(id: String, file_name: Option<String>) -> Self {
        Self {
            cache_hits: 0,
            cache_misses: 0,
            bridge_calls: 0,
            bridge_time_ms: 0,
            read_cache: HashMap::new(),
            read_cache_order: VecDeque::new(),
            read_cache_bytes: 0,
            pending_index: None,
            section_scan: None,
            other_pages: HashMap::new(),
            node_revision: 0,
            resync_requested: false,
            cache_revision: 0,
            id,
            file_name: file_name.unwrap_or_else(|| "unknown".to_string()),
            disconnected_at: 0,
            document_id: None,
            last_poll_at: 0,
            queue: Vec::new(),
            pending: HashMap::new(),
            long_poll: None,
            poll_generation: 0,
            ws_tx: None,
            stats: SessionStats::default(),
            index: None,
            active_selection: None,
            runtime_version: None,
            protocol_version: None,
            operations: None,
        }
    }

    /// Hands the queue to a waiting long poll. If that poll already ended (timed out or the
    /// plugin aborted it), the ops stay queued for the next poll instead of being dropped.
    pub fn flush_to_long_poll(&mut self) {
        let Some(responder) = self.long_poll.take() else { return };
        if responder.is_closed() { return; }
        let response = PollResponse { requests: std::mem::take(&mut self.queue), mode: "ready".to_string(), session_id: self.id.clone() };
        match responder.send(response) {
            Ok(()) => self.last_poll_at = now_ms(),
            Err(response) => self.queue = response.requests,
        }
    }

    pub fn is_connected(&self) -> bool {
        self.ws_tx.is_some() || (self.last_poll_at > 0 && (now_ms() - self.last_poll_at) < HEALTH_TTL_MS)
    }

    /// The plugin can scan page sections in the background (it lists `index_refresh`).
    pub fn sections_supported(&self) -> bool {
        self.operations.as_ref().is_some_and(|ops| ops.iter().any(|op| op == "index_refresh"))
    }

    /// Make `page` the active index page: the current one is set aside, a set-aside one for
    /// `page` comes back (stale until rescanned). False when no index exists for `page` yet.
    pub fn activate_page(&mut self, page: Option<&str>) -> bool {
        let Some(page) = page else { return self.index.is_some() };
        if self.index.as_ref().is_some_and(|idx| idx.page_id.as_deref() == Some(page)) { return true; }
        self.section_scan = None;
        self.pending_index = None;
        if let Some(old) = self.index.take() {
            if self.other_pages.len() >= MAX_OTHER_PAGES {
                if let Some(evict) = self.other_pages.keys().next().cloned() { self.other_pages.remove(&evict); }
            }
            if let Some(id) = old.page_id.clone() { self.other_pages.insert(id, old); }
        }
        self.index = self.other_pages.remove(page);
        if let Some(idx) = &mut self.index { idx.mark_all_stale(); }
        self.invalidate_reads();
        self.index.is_some()
    }

    /// A tab that now shows a different document (a Draft duplicated again) must not serve the
    /// old document's index.
    pub fn adopt_document_id(&mut self, id: Option<&str>) {
        let Some(id) = id else { return };
        if self.document_id.as_deref().is_some_and(|old| old != id) {
            self.index = None;
            self.other_pages.clear();
            self.pending_index = None;
            self.section_scan = None;
            self.invalidate_reads();
        }
        self.document_id = Some(id.to_string());
    }

    /// The plugin runtime (re)connected: its revision counter restarted, so every index is
    /// stale. They keep serving, flagged, until background scans refresh them.
    pub fn mark_indexes_stale(&mut self) {
        self.node_revision = 0;
        self.pending_index = None;
        self.section_scan = None;
        for idx in self.index.iter_mut().chain(self.other_pages.values_mut()) {
            idx.tokens_dirty = true;
            idx.mark_all_stale();
        }
    }

    pub fn invalidate_reads(&mut self) {
        self.read_cache.clear();
        self.read_cache_order.clear();
        self.read_cache_bytes = 0;
        self.cache_revision = self.cache_revision.wrapping_add(1);
    }

    /// Returns a shared handle; callers deep-clone after releasing the bridge lock.
    pub fn cached_read(&mut self, key: &str) -> Option<Arc<Value>> {
        let value = self.read_cache.get(key)?.value.clone();
        self.read_cache_order.retain(|entry| entry != key);
        self.read_cache_order.push_back(key.to_string());
        Some(value)
    }

    pub fn cache_read(&mut self, key: String, value: Value) {
        let bytes = serde_json::to_vec(&value).map_or(usize::MAX, |v| v.len());
        if let Some(old) = self.read_cache.remove(&key) { self.read_cache_bytes -= old.bytes; }
        self.read_cache_order.retain(|entry| entry != &key && self.read_cache.contains_key(entry));
        if bytes > READ_CACHE_BYTES { return; }
        while self.read_cache.len() >= READ_CACHE_ENTRIES || self.read_cache_bytes + bytes > READ_CACHE_BYTES {
            let Some(oldest) = self.read_cache_order.pop_front().or_else(|| self.read_cache.keys().next().cloned()) else { break };
            if let Some(old) = self.read_cache.remove(&oldest) { self.read_cache_bytes -= old.bytes; }
        }
        let root = key.split_once(':').and_then(|(_, params)| serde_json::from_str::<Value>(params).ok())
            .and_then(|params| params.get("id").or_else(|| params.get("nodeId")).and_then(Value::as_str).map(str::to_owned));
        self.read_cache_order.push_back(key.clone());
        self.read_cache_bytes += bytes;
        self.read_cache.insert(key, CachedRead { value: Arc::new(value), bytes, root });
    }

    pub fn invalidate_nodes(&mut self, ids: &[String]) {
        self.cache_revision = self.cache_revision.wrapping_add(1);
        let index = &self.index;
        let mut freed = 0;
        self.read_cache.retain(|key, entry| {
            let keep = matches!(key.split_once(':').map(|(op, _)| op), Some("get_styles" | "get_variables" | "get_variable_tokens"))
                || entry.root.as_deref().zip(index.as_ref()).is_some_and(|(root, idx)| !ids.iter().any(|id| idx.related(root, id)));
            if !keep { freed += entry.bytes; }
            keep
        });
        self.read_cache_bytes -= freed;
        self.read_cache_order.retain(|key| self.read_cache.contains_key(key));
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    #[serde(rename = "documentId", default)]
    pub document_id: Option<String>,
    #[serde(rename = "fileName")]
    pub file_name: String,
    pub connected: bool,
    #[serde(rename = "lastPollAgoMs")]
    pub last_poll_ago_ms: Option<u64>,
    #[serde(rename = "queueLength")]
    pub queue_length: usize,
    pub ops: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cache_evicts_one_least_recently_used_entry() {
        let mut session = Session::new("s".into(), None);
        for n in 0..64 { session.cache_read(n.to_string(), json!(n)); }
        assert_eq!(session.cached_read("0").as_deref(), Some(&json!(0)));
        session.cache_read("64".into(), json!(64));
        assert_eq!(session.read_cache.len(), 64);
        assert!(session.read_cache.contains_key("0"));
        assert!(!session.read_cache.contains_key("1"));
        session.invalidate_reads();
        assert!(session.read_cache_order.is_empty());
        session.cache_read("new".into(), json!(true));
        assert_eq!(session.read_cache.len(), 1);
    }

    #[test]
    fn changes_invalidate_related_subtrees_but_keep_other_frames_and_tokens() {
        let mut session = Session::new("s".into(), None);
        session.index = Some(crate::bridge::index::FigmaIndex::from_raw("s","f",&json!([
            {"id":"a","type":"FRAME","children":[{"id":"t","type":"TEXT"}]},
            {"id":"b","type":"FRAME"}]),None,None,None,0));
        for id in ["a","b","t"] { session.cache_read(format!("get_design:{}", json!({"id":id})),json!({})); }
        session.cache_read("get_styles:{}".into(),json!({}));
        session.invalidate_nodes(&["t".into()]);
        assert_eq!(session.read_cache.len(),2);
        assert!(session.read_cache.contains_key(&format!("get_design:{}",json!({"id":"b"}))));
        assert!(session.read_cache.contains_key("get_styles:{}"));
        session.invalidate_nodes(&["unknown".into()]);
        assert_eq!(session.read_cache.len(),1);
        assert_eq!(session.read_cache_bytes, 2);
    }

    #[test]
    fn cache_respects_byte_budget() {
        let mut session = Session::new("s".into(), None);
        let big = json!("x".repeat(READ_CACHE_BYTES / 3));
        for n in 0..3 { session.cache_read(n.to_string(), big.clone()); }
        assert_eq!(session.read_cache.len(), 2);
        assert!(!session.read_cache.contains_key("0"));
        assert!(session.read_cache_bytes <= READ_CACHE_BYTES);
        session.cache_read("huge".into(), json!("x".repeat(READ_CACHE_BYTES + 1)));
        assert!(!session.read_cache.contains_key("huge"));
        session.cache_read("1".into(), json!(1));
        assert_eq!(session.read_cache_bytes, session.read_cache.values().map(|e| e.bytes).sum::<usize>());
    }
}
