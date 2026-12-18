use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

/// Case-insensitive `contains` for a query already lowercased. ASCII queries compare bytes without
/// allocating (a search walks every indexed node); anything else falls back to lowercasing.
fn contains_ci(hay: &str, q_lower: &str) -> bool {
    if !q_lower.is_ascii() { return hay.to_lowercase().contains(q_lower); }
    let (h, q) = (hay.as_bytes(), q_lower.as_bytes());
    q.is_empty() || q.len() <= h.len() && h.windows(q.len()).any(|w| w.eq_ignore_ascii_case(q))
}

fn node_snapshot(node: &Value) -> Value {
    node.as_object().map(|obj| Value::Object(obj.iter().filter(|(key, _)| key.as_str() != "children")
        .map(|(key, value)| (key.clone(), value.clone())).collect())).unwrap_or(Value::Null)
}

/// Total nodes one page index may hold (sections each scan up to 50000 of their own).
pub const MAX_INDEX_NODES: usize = 300_000;

// ── Index Entry Types ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexNode {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub node_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub characters: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_spacing: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub padding: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fills: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strokes: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_radius: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effects: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_style: Option<Value>,
    /// Fill hex (solid paint) of a scanned node; text colour for TEXT.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub fill: Option<String>,
    /// Main component name of an instance (the component set name first for variants).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub component_name: Option<String>,
    /// Names of the local variables bound to the node.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub variables: Vec<String>,
    /// Details (paints, layout...) of a node read in full; absent for lean scan records.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_data: Option<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub children: Vec<String>,
    /// The record came from a lean scan: searchable, but `get_node` needs a live read.
    #[serde(skip, default)]
    pub minimal: bool,
    /// An instance read without its children: its (possibly stale) subtree is not part of the record.
    #[serde(skip, default)]
    pub opaque: bool,
    /// Section number (`Section::num`), 0 when the node belongs to none.
    #[serde(skip, default)]
    pub sec: u32,
    /// Revision of the last live patch applied to this node; an older scan chunk must not overwrite it.
    #[serde(skip, default)]
    pub patched_rev: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexComponent {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub set_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variant_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexStyle {
    pub id: String,
    pub name: String,
    pub style_type: String,
    pub source: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hex: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_weight: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexVariable {
    pub id: String,
    pub name: String,
    pub resolved_type: String,
    pub collection_name: String,
    pub source: Value,
    pub modes: Value,
    pub default_mode_id: Option<String>,
    pub values: HashMap<String, Value>,
}

/// One top-level child of a page (a section or frame), scanned to full depth on its own.
#[derive(Debug, Clone, Serialize, Default)]
pub struct Section {
    #[serde(skip)]
    pub num: u32,
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub node_type: String,
    pub scanned_at_ms: u64,
    /// Plugin revision the last finished scan started at.
    pub revision: u64,
    /// A change the live patches cannot express reached the section after its scan.
    pub dirty: bool,
    pub complete: bool,
    /// Scanned before a reconnect or page switch: served, but queued for a fresh scan.
    pub stale: bool,
    pub scanning: bool,
    pub node_count: usize,
    /// The scan hit the per-section node budget.
    pub truncated: bool,
    /// An edit reached the section while it was being scanned.
    pub dirty_during_scan: bool,
}

impl Section {
    pub fn is_clean(&self) -> bool { self.complete && !self.dirty && !self.stale && !self.truncated }
}

/// What a search over a scope can claim.
#[derive(Debug, Clone, Serialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Coverage {
    pub scanned_sections: usize,
    pub total_sections: usize,
    pub dirty_sections: usize,
    pub stale_sections: usize,
    pub nodes: usize,
    /// Every section in scope is scanned, clean, and the index has nothing pending.
    pub complete: bool,
}

/// Index hits plus the coverage they were found under.
#[derive(Debug, Clone)]
pub struct IndexSearch {
    pub nodes: Vec<IndexNode>,
    pub coverage: Coverage,
    pub page_id: Option<String>,
}

// ── Main Index ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct IndexStats {
    pub total_nodes: usize,
    #[serde(default)]
    pub nodes_truncated: bool,
    #[serde(default)]
    pub complete: bool,
    #[serde(default)]
    pub scopes: Vec<Value>,
    pub total_components: usize,
    #[serde(default)]
    pub components_indexed: bool,
    /// The last component scan hit its time budget; `components_indexed` stays false.
    #[serde(default)]
    pub components_partial: bool,
    pub total_styles: usize,
    pub total_variables: usize,
    #[serde(default)]
    pub sections_total: usize,
    #[serde(default)]
    pub sections_done: usize,
    #[serde(default)]
    pub sections_dirty: usize,
    #[serde(default)]
    pub sections_stale: usize,
    pub indexed_at_ms: u64,
    pub duration_ms: u64,
    pub file_name: String,
    pub session_id: String,
}

#[derive(Debug, Clone, Default)]
pub struct FigmaIndex {
    pub revision: u64,
    pub pending_nodes: std::collections::HashSet<String>,
    pub nodes: HashMap<String, IndexNode>,
    pub components: Vec<IndexComponent>,
    pub styles: Vec<IndexStyle>,
    pub variables: Vec<IndexVariable>,
    pub top_level_frames: Vec<String>,
    pub stats: IndexStats,
    pub page_id: Option<String>,
    pub dirty: bool,
    pub raw_components: Option<Value>,
    pub raw_styles: Option<Value>,
    pub raw_variables: Option<Value>,
    pub tokens_dirty: bool,
    /// The page's top-level children, each scanned on its own.
    pub sections: Vec<Section>,
    /// The depth-0 page scan arrived, so `sections` lists every top-level child.
    pub seeded: bool,
    next_section: u32,
}

impl FigmaIndex {
    pub fn cache_subtree(&mut self, tree: &Value) {
        let parent = tree["id"].as_str().and_then(|id| self.nodes.get(id)).and_then(|n| n.parent_id.clone());
        self.ingest_node(tree, parent.as_deref());
        self.stats.total_nodes = self.nodes.len();
    }
    pub fn related(&self, a: &str, b: &str) -> bool {
        fn ancestor<'a>(idx: &'a FigmaIndex, root: &str, mut id: &'a str) -> bool {
            for _ in 0..idx.nodes.len() + 1 {
                if id == root { return true; }
                let Some(parent) = idx.nodes.get(id).and_then(|n| n.parent_id.as_deref()) else { return false };
                id = parent;
            }
            true // malformed parent cycle: invalidate conservatively
        }
        ancestor(self, a, b) || ancestor(self, b, a) || !self.nodes.contains_key(b)
    }

    pub fn remove_node(&mut self, id: &str) {
        if let Some(parent) = self.nodes.get(id).and_then(|n| n.parent_id.clone()) {
            if let Some(parent) = self.nodes.get_mut(&parent) { parent.children.retain(|child| child != id); }
        }
        let mut stack = vec![id.to_string()];
        let mut removed = std::collections::HashSet::new();
        while let Some(id) = stack.pop() {
            self.pending_nodes.remove(&id);
            if let Some(node) = self.nodes.remove(&id) { stack.extend(node.children); }
            removed.insert(id);
        }
        self.top_level_frames.retain(|n| !removed.contains(n));
        self.stats.total_nodes = self.nodes.len();
    }

    /// Before merging a scoped rescan, drop old children that a rescanned
    /// parent no longer lists (deleted in Figma), with their subtrees.
    pub fn drop_missing_children(&mut self, scanned: &HashMap<String, IndexNode>) {
        let stale: Vec<String> = scanned.values()
            .filter(|new| !new.opaque)
            .filter_map(|new| self.nodes.get(&new.id).map(|old| (new, old)))
            .flat_map(|(new, old)| old.children.iter()
                .filter(|child| !new.children.contains(child) && !scanned.contains_key(*child)).cloned())
            .collect();
        for id in stale { self.remove_node(&id); }
    }

    pub fn cache_components(&mut self, data: &Value) {
        self.components.clear();
        self.ingest_components(data);
        self.raw_components = Some(data.clone());
        // A budget-limited scan is kept for display but never served as the whole catalogue.
        self.stats.components_partial = data["partial"] == true;
        self.stats.components_indexed = !self.stats.components_partial;
        self.stats.total_components = self.components.len();
    }

    pub fn token_snapshot(&self) -> Option<(Value, Value)> {
        let (styles, variables) = (self.raw_styles.as_ref()?, self.raw_variables.as_ref()?);
        if self.stats.indexed_at_ms == 0 || self.dirty || self.tokens_dirty || styles["schemaVersion"] != 2 || variables["schemaVersion"] != 2 {
            return None;
        }
        Some((styles.clone(), variables.clone()))
    }

    pub fn is_ready(&self) -> bool {
        self.stats.indexed_at_ms > 0 && !self.dirty
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
        self.tokens_dirty = true;
        // Once sections exist the flag alone cannot be cleared by anything: every section is queued
        // for a fresh scan instead, and the flag drops when they are all clean again.
        if self.seeded { for s in &mut self.sections { s.dirty = true; if s.scanning { s.dirty_during_scan = true; } } }
    }

    pub fn from_raw(
        session_id: &str,
        file_name: &str,
        page_nodes: &Value,
        styles_data: Option<&Value>,
        vars_data: Option<&Value>,
        comps_data: Option<&Value>,
        start_ms: u64,
    ) -> Self {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;

        let mut idx = FigmaIndex {
            stats: IndexStats {
                components_indexed: comps_data.is_some_and(Value::is_object),
                indexed_at_ms: now_ms,
                duration_ms: now_ms.saturating_sub(start_ms),
                file_name: file_name.to_string(),
                session_id: session_id.to_string(),
                ..Default::default()
            },
            ..Default::default()
        };

        // Index page-level nodes
        let nodes_arr = page_nodes
            .as_array()
            .map(|a| a.as_slice())
            .or_else(|| page_nodes.get("nodes").and_then(|v| v.as_array()).map(|a| a.as_slice()))
            .unwrap_or(&[]);

        for node in nodes_arr {
            if idx.nodes.len() >= MAX_INDEX_NODES { idx.stats.nodes_truncated = true; break; }
            let id = node.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if id.is_empty() { continue; }
            let parent = node.get("parentId").and_then(Value::as_str);
            if parent.is_none() { idx.top_level_frames.push(id.clone()); }
            idx.ingest_node(node, parent);
        }

        if let Some(styles) = styles_data { idx.ingest_styles(styles); }
        if let Some(vars) = vars_data { idx.ingest_variables(vars); }
        if let Some(comps) = comps_data.filter(|v| v.is_object()) { idx.cache_components(comps); }

        idx.stats.total_nodes = idx.nodes.len();
        idx.stats.total_components = idx.components.len();
        idx.stats.total_styles = idx.styles.len();
        idx.stats.total_variables = idx.variables.len();
        idx
    }

    pub fn merge_chunk(&mut self, nodes: &[Value]) {
        for node in nodes {
            if self.nodes.len() >= MAX_INDEX_NODES { self.stats.nodes_truncated = true; break; }
            let id = node.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let parent_id = node.get("parentId").and_then(Value::as_str)
                .or_else(|| node.get("parent").and_then(|parent| parent.get("id")).and_then(Value::as_str));
            if !id.is_empty() && parent_id.is_none() && !self.top_level_frames.contains(&id) {
                self.top_level_frames.push(id.clone());
            }
            self.ingest_node(node, None);
        }
        self.stats.total_nodes = self.nodes.len();
    }

    pub fn merge_projected_nodes(&mut self, nodes: &[Value]) {
        for node in nodes {
            let Some(id) = node["id"].as_str() else { continue };
            if !self.nodes.contains_key(id) && self.nodes.len() >= MAX_INDEX_NODES {
                self.stats.nodes_truncated = true;
                break;
            }
            // write_node merges, so the record alone is enough.
            self.upsert_node(node);
        }
    }

    /// A scope counts as complete only when it was read to full depth with instances expanded; a
    /// depth-0 page scan (which only seeds the section list) completes its traversal, not its content.
    pub fn record_scope(&mut self, scope: &Value, complete: bool) {
        let mut scope = scope.clone();
        let full = (scope["depth"] == 256 || scope["depth"] == "full") && scope["expandInstances"] == true;
        scope["complete"] = serde_json::json!(complete && full && !self.stats.nodes_truncated);
        self.stats.scopes.retain(|old| old["id"] != scope["id"] || old["depth"] != scope["depth"]
            || old["includeHidden"] != scope["includeHidden"] || old["expandInstances"] != scope["expandInstances"]);
        // Legacy (section-less) plugins: one full-depth scan of the page is the whole index.
        self.stats.complete |= scope["complete"] == true && scope["id"].as_str() == self.page_id.as_deref();
        self.stats.scopes.push(scope);
        self.refresh_stats();
    }

    // ── Sections ───────────────────────────────────────────────────────────────

    /// Adopt the top-level children of a depth-0 page scan as the section list. Sections that
    /// are still there keep their state, new ones start unscanned, vanished ones (and their
    /// nodes) go.
    pub fn seed_sections(&mut self, top_level: &[Value]) {
        let ids: Vec<&str> = top_level.iter().filter_map(|n| n["id"].as_str()).collect();
        let gone: Vec<String> = self.sections.iter().filter(|s| !ids.contains(&s.id.as_str())).map(|s| s.id.clone()).collect();
        for id in &gone { self.remove_section(id); }
        for node in top_level {
            let Some(id) = node["id"].as_str() else { continue };
            let (name, kind) = (node["name"].as_str().unwrap_or(""), node["type"].as_str().unwrap_or(""));
            match self.sections.iter_mut().find(|s| s.id == id) {
                Some(section) => { section.name = name.into(); section.node_type = kind.into(); }
                None => { self.add_section(id, name, kind); }
            }
        }
        // Keep the plugin's order (canvas order), the scheduler's default.
        let order: HashMap<&str, usize> = ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
        self.sections.sort_by_key(|s| order.get(s.id.as_str()).copied().unwrap_or(usize::MAX));
        self.seeded = true;
        self.refresh_stats();
    }

    fn add_section(&mut self, id: &str, name: &str, kind: &str) -> u32 {
        self.next_section += 1;
        self.sections.push(Section { num: self.next_section, id: id.into(), name: name.into(), node_type: kind.into(), ..Default::default() });
        self.next_section
    }

    fn remove_section(&mut self, id: &str) {
        self.sections.retain(|s| s.id != id);
        self.remove_node(id);
    }

    /// A fresh page snapshot takes over what the previous index of the same page learned.
    pub fn adopt_scan_state(&mut self, old: FigmaIndex) {
        self.nodes = old.nodes;
        self.pending_nodes = old.pending_nodes;
        self.top_level_frames = old.top_level_frames;
        self.sections = old.sections;
        self.next_section = old.next_section;
        self.seeded = old.seeded;
        self.stats.nodes_truncated = old.stats.nodes_truncated;
        if self.raw_components.is_none() && !self.stats.components_indexed {
            self.raw_components = old.raw_components;
            self.components = old.components;
            self.stats.components_indexed = old.stats.components_indexed;
            self.stats.components_partial = old.stats.components_partial;
            self.stats.total_components = old.stats.total_components;
        }
    }

    pub fn section(&self, id: &str) -> Option<&Section> { self.sections.iter().find(|s| s.id == id) }

    fn section_mut(&mut self, id: &str) -> Option<&mut Section> { self.sections.iter_mut().find(|s| s.id == id) }

    /// The section a node (or its nearest indexed ancestor, from `path`) belongs to.
    pub fn section_id_of(&self, id: &str, path: &[&str]) -> Option<String> {
        let node = std::iter::once(id).chain(path.iter().copied()).find_map(|n| self.nodes.get(n))?;
        self.sections.iter().find(|s| s.num == node.sec).map(|s| s.id.clone())
    }

    /// Top-level section ids from an ancestor path (`path` runs parent first, page excluded).
    fn section_from_path(&self, id: &str, path: &[&str]) -> Option<String> {
        self.section_id_of(id, path).or_else(|| path.last().filter(|top| self.section(top).is_some()).map(|t| t.to_string()))
    }

    /// A change the patches cannot describe reached `id`: its section must be scanned again.
    pub fn mark_dirty_at(&mut self, id: &str, path: &[&str]) {
        // An override id (`I12:3;45:6`) lives inside the instance named before the first `;`.
        let owner = id.strip_prefix('I').and_then(|rest| rest.split(';').next()).filter(|_| id.contains(';'));
        let (id, path): (&str, Vec<&str>) = match owner {
            Some(owner) => (owner, path.to_vec()),
            None => (id, path.to_vec()),
        };
        let path = path.as_slice();
        match self.section_from_path(id, path) {
            Some(section) => { if let Some(s) = self.section_mut(&section) { s.dirty = true; if s.scanning { s.dirty_during_scan = true; } } }
            // Unknown territory (a new top-level node, an unseeded page): the whole page needs a look.
            None => { for s in &mut self.sections { s.dirty = true; if s.scanning { s.dirty_during_scan = true; } } }
        }
        if let Some(owner) = std::iter::once(id).chain(path.iter().copied()).find(|n| self.nodes.contains_key(*n)) {
            self.pending_nodes.insert(owner.to_string());
        }
        self.refresh_stats();
    }

    /// After a reconnect or a page switch: every section keeps serving, flagged stale, until rescanned.
    pub fn mark_all_stale(&mut self) {
        for s in &mut self.sections { if s.complete { s.stale = true; } s.scanning = false; }
        self.revision = 0;
        self.refresh_stats();
    }

    pub fn begin_section_scan(&mut self, id: &str) -> bool {
        match self.section_mut(id) {
            Some(s) => { s.scanning = true; s.dirty_during_scan = false; true }
            None => false,
        }
    }

    /// Merge one scan chunk of `section`. A node a live patch touched after the scan began keeps
    /// its patched fields; only the fields a patch never carries (fill, font, component,
    /// variables) are filled in.
    pub fn merge_section_chunk(&mut self, section: &str, nodes: &[Value], scan_revision: u64, seen: &mut std::collections::HashSet<String>) {
        let Some(num) = self.section(section).map(|s| s.num) else { return };
        for node in nodes {
            let Some(id) = node["id"].as_str() else { continue };
            seen.insert(id.to_string());
            match self.nodes.get(id).map(|n| n.patched_rev) {
                Some(rev) if rev > scan_revision => {
                    let mut light = serde_json::Map::new();
                    light.insert("id".into(), node["id"].clone());
                    for key in ["fill", "componentName", "variables", "fontFamily", "fontSize", "fontWeight", "textStyle"] {
                        if let Some(v) = node.get(key) { light.insert(key.into(), v.clone()); }
                    }
                    self.write_node(&Value::Object(light), None, num);
                }
                _ => {
                    let parent = node["parentId"].as_str().filter(|_| node.get("parentId").is_some());
                    self.write_node(node, parent, num);
                }
            }
        }
    }

    /// The scan reached its end: drop the section's nodes it no longer sees (unless a patch
    /// created them after it began) and record the result.
    pub fn finish_section_scan(&mut self, section: &str, seen: &std::collections::HashSet<String>, scan_revision: u64,
        dirty: bool, truncated: bool, now_ms: u64) {
        let Some(num) = self.section(section).map(|s| s.num) else { return };
        if !truncated {
            let orphans: Vec<String> = self.nodes.iter()
                .filter(|(id, n)| n.sec == num && !seen.contains(*id) && n.patched_rev <= scan_revision && id.as_str() != section)
                .map(|(id, _)| id.clone()).collect();
            for id in orphans { self.remove_node(&id); }
        }
        let count = self.nodes.values().filter(|n| n.sec == num).count();
        if let Some(s) = self.section_mut(section) {
            let dirty = dirty || s.dirty_during_scan;
            s.scanning = false;
            s.complete = true;
            s.stale = false;
            s.dirty = dirty;
            s.dirty_during_scan = dirty;
            s.truncated = truncated;
            s.revision = scan_revision;
            s.scanned_at_ms = now_ms;
            s.node_count = count;
        }
        if truncated { self.stats.nodes_truncated = true; }
        self.stats.total_nodes = self.nodes.len();
        self.refresh_stats();
    }

    /// A scan that stopped early (aborted): keep what arrived, but the section is not complete.
    pub fn abort_section_scan(&mut self, section: &str) {
        if let Some(s) = self.section_mut(section) { s.scanning = false; }
        self.refresh_stats();
    }

    /// Sections of `scope` (a node id inside a section, or the whole page) and what they cover.
    pub fn coverage(&self, scope: Option<&str>) -> Coverage {
        if !self.seeded {
            // A section-less (older plugin) index is one snapshot: complete only if it said so.
            return Coverage { nodes: self.nodes.len(), complete: self.stats.complete && self.pending_nodes.is_empty()
                && !self.dirty && scope.is_none(), ..Default::default() };
        }
        let wanted = scope.and_then(|id| self.section_id_of(id, &[]));
        let picked: Vec<&Section> = self.sections.iter().filter(|s| wanted.as_deref().is_none_or(|w| s.id == w)).collect();
        let clean = picked.iter().filter(|s| s.is_clean()).count();
        let pending = self.pending_nodes.iter().any(|id| match self.nodes.get(id) {
            Some(n) => picked.iter().any(|s| s.num == n.sec),
            None => scope.is_none(),
        });
        Coverage {
            scanned_sections: picked.iter().filter(|s| s.complete).count(),
            total_sections: picked.len(),
            dirty_sections: picked.iter().filter(|s| s.dirty).count(),
            stale_sections: picked.iter().filter(|s| s.stale).count(),
            nodes: picked.iter().map(|s| s.node_count).sum(),
            complete: self.seeded && !pending && !self.dirty && !self.stats.nodes_truncated
                && clean == picked.len() && (scope.is_none() || wanted.is_some()),
        }
    }

    pub fn refresh_stats(&mut self) {
        self.stats.sections_total = self.sections.len();
        self.stats.sections_done = self.sections.iter().filter(|s| s.complete).count();
        self.stats.sections_dirty = self.sections.iter().filter(|s| s.dirty).count();
        self.stats.sections_stale = self.sections.iter().filter(|s| s.stale).count();
        if self.seeded {
            if self.dirty && !self.sections.is_empty() && self.sections.iter().all(Section::is_clean) { self.dirty = false; }
            self.stats.complete = self.sections.iter().all(Section::is_clean) && self.stats.components_indexed && !self.stats.nodes_truncated;
        }
    }

    /// Is `id` at or below `root`?
    pub fn is_within(&self, id: &str, root: &str) -> bool {
        self.is_within_steps(id, root, self.nodes.len() + 1)
    }

    fn is_within_steps(&self, id: &str, root: &str, steps: usize) -> bool {
        let mut cur = id;
        for _ in 0..steps {
            if cur == root { return true; }
            match self.nodes.get(cur).and_then(|n| n.parent_id.as_deref()) { Some(p) => cur = p, None => return false }
        }
        false
    }

    pub fn apply_patch_batch(&mut self, base_revision: u64, revision: u64, patches: &[Value]) -> bool {
        if revision <= self.revision { return true; }
        if base_revision != self.revision || revision <= base_revision {
            self.mark_dirty();
            return false;
        }
        for patch in patches {
            let path: Vec<&str> = patch["path"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            match patch["kind"].as_str() {
                Some("delete") => {
                    if let Some(id) = patch["id"].as_str() {
                        self.note_component_change(id, None);
                        if self.sections.iter().any(|s| s.id == id) { self.remove_section(id); } else { self.remove_node(id); }
                    }
                }
                Some("create") => {
                    let node = &patch["node"];
                    let parent = node["parentId"].as_str();
                    if parent.is_none() {
                        // A new top-level node is a new section, scanned in due course.
                        if let (Some(id), true) = (node["id"].as_str(), self.seeded) {
                            self.add_section(id, node["name"].as_str().unwrap_or(""), node["type"].as_str().unwrap_or(""));
                        }
                    }
                    if parent.is_none() || parent.is_some_and(|id| self.nodes.contains_key(id)) {
                        self.merge_projected_nodes(std::slice::from_ref(node));
                        if let Some(id) = node["id"].as_str() {
                            self.note_component_change(id, node["type"].as_str());
                            if let Some(n) = self.nodes.get_mut(id) { n.patched_rev = revision; }
                            // A top-level node must keep its own section number.
                            if let Some(num) = self.sections.iter().find(|s| s.id == id).map(|s| s.num) {
                                if let Some(n) = self.nodes.get_mut(id) { n.sec = num; }
                            }
                        }
                    } else if let Some(id) = node["id"].as_str() {
                        // Created under a node this index does not know (e.g. inside an instance).
                        self.mark_dirty_at(id, &path);
                    }
                    // A new node inside a section the scan has not seen yet changes its count only.
                    if let Some(section) = node["id"].as_str().and_then(|id| self.section_id_of(id, &[])) {
                        if let Some(s) = self.section_mut(&section) { if s.scanning { s.dirty_during_scan = true; } }
                    }
                }
                Some("update") => {
                    let Some(id) = patch["id"].as_str() else { continue };
                    if !self.nodes.contains_key(id) && patch["values"].get("parentId").is_none() {
                        // An instance override id (I12:3;45:6) or a node the index never saw:
                        // its owner re-scans instead of the change being dropped.
                        self.mark_dirty_at(id, &path);
                        continue;
                    }
                    self.note_component_change(id, None);
                    if let Some(section) = self.section_id_of(id, &[]) {
                        if let Some(s) = self.section_mut(&section) { if s.scanning { s.dirty_during_scan = true; } }
                    }
                    let mut values = patch["values"].clone();
                    if values.get("parentId").is_some() {
                        // A moved node may leave its section: the next scan of each side settles it.
                        self.mark_dirty_at(id, &path);
                    }
                    if let Some(map) = values.as_object_mut() { map.insert("id".into(), serde_json::json!(id)); }
                    self.upsert_node(&values);
                    if let Some(n) = self.nodes.get_mut(id) { n.patched_rev = revision; }
                }
                Some("invalidate") => { if let Some(id) = patch["id"].as_str() { self.mark_dirty_at(id, &path); } }
                _ => { self.mark_dirty(); return false; }
            }
        }
        self.revision = revision;
        true
    }

    /// A component or component set was created, renamed or deleted: the catalogue is stale.
    fn note_component_change(&mut self, id: &str, created_type: Option<&str>) {
        let kind = created_type.or_else(|| self.nodes.get(id).map(|n| n.node_type.as_str()));
        if matches!(kind, Some("COMPONENT" | "COMPONENT_SET")) {
            self.stats.components_indexed = false;
            self.raw_components = None;
        }
    }

    fn ingest_node(&mut self, node: &Value, parent_id: Option<&str>) {
        self.write_node(node, parent_id, 0);
        let Some(id) = node.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()) else { return };
        let children = node.get("children").and_then(Value::as_array);
        if self.nodes.len() >= MAX_INDEX_NODES {
            if children.is_some_and(|c| !c.is_empty()) { self.stats.nodes_truncated = true; }
            return;
        }
        for child in children.into_iter().flatten() {
            if child.get("type").is_some() { self.ingest_node(child, Some(id)); }
        }
    }

    pub fn upsert_node(&mut self, node: &Value) { self.write_node(node, None, 0); }

    /// One writer for every path (scan chunk, patch, cached subtree). It merges: a field the
    /// record does not carry keeps its stored value, a field that is `null` clears it. That is
    /// what lets a patch with only `{name}` leave a text node's font and fill alone, and lets a
    /// lean scan record (no `full_data`) be patched at all.
    fn write_node(&mut self, node: &Value, parent_override: Option<&str>, section: u32) {
        let id = match node.get("id").and_then(Value::as_str) {
            Some(s) if !s.is_empty() => s.to_string(),
            _ => return,
        };
        if !self.nodes.contains_key(&id) && self.nodes.len() >= MAX_INDEX_NODES {
            self.stats.nodes_truncated = true;
            return;
        }
        let existing = self.nodes.get(&id);
        let has = |key: &str| node.get(key).is_some();
        let text = |keys: &[&str]| keys.iter().find_map(|k| node.get(*k)).map(|v| v.as_str().map(str::to_owned));
        let num = |keys: &[&str]| keys.iter().find_map(|k| node.get(*k)).map(Value::as_f64);
        let val = |keys: &[&str]| keys.iter().find_map(|k| node.get(*k)).map(|v| (!v.is_null()).then(|| v.clone()));
        let child_list = node.get("childIds").or_else(|| node.get("children")).and_then(Value::as_array);
        let children = match child_list {
            Some(arr) => arr.iter().filter_map(|c| c.as_str().or_else(|| c.get("id").and_then(Value::as_str))).map(str::to_owned).collect(),
            None => existing.map(|e| e.children.clone()).unwrap_or_default(),
        };
        let parent_id = match (parent_override, node.get("parentId")) {
            (Some(p), _) => Some(p.to_owned()),
            (None, Some(Value::Null)) => None,
            (None, Some(v)) => v.as_str().map(str::to_owned),
            (None, None) => node.get("parent").and_then(|p| p.get("id")).and_then(Value::as_str).map(str::to_owned)
                .or_else(|| existing.and_then(|e| e.parent_id.clone())),
        };
        let padding = val(&["padding"]).or_else(|| {
            let side = |k: &str| node.get(k).and_then(Value::as_f64);
            let (t, r, b, l) = (side("paddingTop"), side("paddingRight"), side("paddingBottom"), side("paddingLeft"));
            (t.is_some() || r.is_some() || b.is_some() || l.is_some()).then(|| Some(serde_json::json!({
                "top": t.unwrap_or(0.0), "right": r.unwrap_or(0.0), "bottom": b.unwrap_or(0.0), "left": l.unwrap_or(0.0)})))
        });
        let minimal = node.get("indexDetail").and_then(Value::as_str) == Some("minimal");
        let ex = existing;
        let ex_text_style = ex.and_then(|e| e.text_style.clone());
        let is_text = text(&["type"]).flatten().or_else(|| ex.map(|e| e.node_type.clone())).as_deref() == Some("TEXT");
        let fresh_style = text_style_from_node(node, is_text);
        let entry = IndexNode {
            id: id.clone(),
            name: text(&["name"]).flatten().or_else(|| ex.map(|e| e.name.clone())).unwrap_or_default(),
            node_type: text(&["type"]).flatten().or_else(|| ex.map(|e| e.node_type.clone())).unwrap_or_else(|| "UNKNOWN".into()),
            parent_id,
            width: num(&["width"]).or_else(|| node.get("absoluteBoundingBox").and_then(|b| b.get("width")).map(Value::as_f64)).unwrap_or_else(|| ex.and_then(|e| e.width)),
            height: num(&["height"]).or_else(|| node.get("absoluteBoundingBox").and_then(|b| b.get("height")).map(Value::as_f64)).unwrap_or_else(|| ex.and_then(|e| e.height)),
            x: num(&["x"]).unwrap_or_else(|| ex.and_then(|e| e.x)),
            y: num(&["y"]).unwrap_or_else(|| ex.and_then(|e| e.y)),
            characters: text(&["characters", "content"]).unwrap_or_else(|| ex.and_then(|e| e.characters.clone())),
            visible: node.get("visible").map(Value::as_bool).unwrap_or_else(|| ex.and_then(|e| e.visible)),
            layout_mode: text(&["layoutMode"]).unwrap_or_else(|| ex.and_then(|e| e.layout_mode.clone())),
            item_spacing: num(&["itemSpacing"]).unwrap_or_else(|| ex.and_then(|e| e.item_spacing)),
            padding: padding.unwrap_or_else(|| ex.and_then(|e| e.padding.clone())),
            fills: val(&["paintData", "fills"]).unwrap_or_else(|| ex.and_then(|e| e.fills.clone())),
            strokes: val(&["strokes"]).unwrap_or_else(|| ex.and_then(|e| e.strokes.clone())),
            border_radius: val(&["borderRadius", "cornerRadius"]).unwrap_or_else(|| ex.and_then(|e| e.border_radius.clone())),
            effects: val(&["effectData", "effects"]).unwrap_or_else(|| ex.and_then(|e| e.effects.clone())),
            // Font info survives a patch that does not mention it.
            text_style: match (fresh_style, ex_text_style) {
                (Some(mut new), Some(old)) => {
                    if let (Some(n), Some(o)) = (new.as_object_mut(), old.as_object()) {
                        for (k, v) in o { n.entry(k.clone()).or_insert_with(|| v.clone()); }
                    }
                    Some(new)
                }
                (new, old) => new.or(old),
            },
            fill: text(&["fill"]).unwrap_or_else(|| ex.and_then(|e| e.fill.clone())),
            component_name: text(&["componentName", "mainComponentName"]).unwrap_or_else(|| ex.and_then(|e| e.component_name.clone())),
            variables: match node.get("variables").and_then(Value::as_array) {
                Some(list) => list.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
                None => ex.map(|e| e.variables.clone()).unwrap_or_default(),
            },
            // Scan records are lean: only a record with details keeps a snapshot.
            full_data: if minimal { None } else { Some(node_snapshot(node)) },
            minimal: if has("indexDetail") || ex.is_none() { minimal } else { false },
            opaque: node.get("opaque").map(|v| *v == true).unwrap_or_else(|| ex.is_some_and(|e| e.opaque)),
            children,
            sec: if section != 0 { section } else { ex.map_or(0, |e| e.sec) },
            patched_rev: ex.map_or(0, |e| e.patched_rev),
        };

        self.pending_nodes.remove(&id);
        let old_parent = ex.and_then(|n| n.parent_id.clone());
        let new_parent = entry.parent_id.clone();
        let mut entry = entry;
        if entry.sec == 0 {
            // Unscoped writes (patches, cached subtrees) belong to the section of their parent.
            if let Some(sec) = new_parent.as_ref().and_then(|p| self.nodes.get(p)).map(|p| p.sec) { entry.sec = sec; }
        }
        let top_level = new_parent.as_ref().is_none_or(|parent| !self.nodes.contains_key(parent));
        self.top_level_frames.retain(|child| child != &id);
        if top_level { self.top_level_frames.push(id.clone()); }
        self.nodes.insert(id.clone(), entry);
        if old_parent != new_parent {
            if let Some(parent) = old_parent.and_then(|id| self.nodes.get_mut(&id)) { parent.children.retain(|child| child != &id); }
        }
        if let Some(parent) = new_parent.and_then(|id| self.nodes.get_mut(&id)) {
            if !parent.children.contains(&id) { parent.children.push(id); }
        }
        self.stats.total_nodes = self.nodes.len();
    }

    pub fn apply_delta(&mut self, node_id: &str, delta: &Value) {
        // A node delta cannot establish that catalog styles/variables are fresh.
        self.tokens_dirty = true;
        if let Some(existing) = self.nodes.get_mut(node_id) {
            if let (Some(raw), Some(delta)) = (existing.full_data.as_mut().and_then(Value::as_object_mut), delta.as_object()) {
                raw.extend(delta.clone());
            }
            if let Some(name) = delta.get("name").and_then(|v| v.as_str()) {
                existing.name = name.to_string();
            }
            if let Some(characters) = delta.get("characters").and_then(|v| v.as_str()) {
                existing.characters = Some(characters.to_string());
            }
            if let Some(visible) = delta.get("visible").and_then(|v| v.as_bool()) {
                existing.visible = Some(visible);
            }
            if let Some(w) = delta.get("width").and_then(|v| v.as_f64()) {
                existing.width = Some(w);
            }
            if let Some(h) = delta.get("height").and_then(|v| v.as_f64()) {
                existing.height = Some(h);
            }
            if let Some(x) = delta.get("x").and_then(|v| v.as_f64()) {
                existing.x = Some(x);
            }
            if let Some(y) = delta.get("y").and_then(|v| v.as_f64()) {
                existing.y = Some(y);
            }
            if let Some(fills) = delta.get("fills") {
                existing.fills = Some(fills.clone());
            }
            if let Some(strokes) = delta.get("strokes") {
                existing.strokes = Some(strokes.clone());
            }
            if let Some(effects) = delta.get("effects") {
                existing.effects = Some(effects.clone());
            }
            if let Some(radius) = delta.get("borderRadius").or_else(|| delta.get("cornerRadius")) {
                existing.border_radius = Some(radius.clone());
            }
        }
    }

    fn ingest_styles(&mut self, data: &Value) {
        self.raw_styles = Some(data.clone());
        let mut push = |arr: &[Value], style_type: &str| {
            for s in arr {
                let id = s.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                if id.is_empty() { continue; }
                self.styles.push(IndexStyle {
                    id,
                    name: s.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    style_type: style_type.to_string(),
                    source: s.clone(),
                    hex: s.get("hex").and_then(|v| v.as_str()).map(|s| s.to_string()),
                    font_family: s.get("fontFamily").and_then(|v| v.as_str()).map(|s| s.to_string()),
                    font_size: s.get("fontSize").and_then(|v| v.as_f64()),
                    font_weight: s.get("fontWeight").and_then(|v| v.as_str()).map(|s| s.to_string()),
                });
            }
        };
        if let Some(a) = data.get("paintStyles").and_then(|v| v.as_array()) { push(a, "PAINT"); }
        if let Some(a) = data.get("textStyles").and_then(|v| v.as_array()) { push(a, "TEXT"); }
        if let Some(a) = data.get("effectStyles").and_then(|v| v.as_array()) { push(a, "EFFECT"); }
    }

    fn ingest_variables(&mut self, data: &Value) {
        self.raw_variables = Some(data.clone());
        if let Some(collections) = data.get("collections").and_then(|v| v.as_array()) {
            for col in collections {
                let col_name = col.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let modes = col.get("modes").and_then(Value::as_array);

                if let Some(vars) = col.get("variables").and_then(|v| v.as_array()) {
                    for var in vars {
                        let id = var.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        if id.is_empty() { continue; }
                        let mut values = HashMap::new();
                        if let Some(vals_obj) = var.get("values").or_else(|| var.get("valuesByMode")).and_then(|v| v.as_object()) {
                            for (mode_id, val) in vals_obj {
                                let mode_name = modes.and_then(|ms| ms.iter().find(|m| m["id"].as_str() == Some(mode_id)))
                                    .and_then(|m| m["name"].as_str()).unwrap_or(mode_id).to_string();
                                values.insert(mode_name, val.clone());
                            }
                        }
                        self.variables.push(IndexVariable {
                            id,
                            name: var.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                            resolved_type: var.get("resolvedType").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                            collection_name: col_name.clone(),
                            source: var.clone(),
                            modes: col["modes"].clone(),
                            default_mode_id: col["defaultModeId"].as_str().map(str::to_owned),
                            values,
                        });
                    }
                }
            }
        }
    }

    fn ingest_components(&mut self, data: &Value) {
        let mut push = |c: &Value, set_name: Option<&str>| {
            let id = c.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if id.is_empty() { return; }
            self.components.push(IndexComponent {
                id,
                name: c.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                description: c.get("description").and_then(|v| v.as_str()).map(|s| s.to_string()),
                set_name: set_name.map(|s| s.to_string()),
                variant_label: c.get("variantLabel").and_then(|v| v.as_str()).map(|s| s.to_string()),
                width: c.get("width").and_then(|v| v.as_f64()),
                height: c.get("height").and_then(|v| v.as_f64()),
            });
        };
        if let Some(comps) = data.get("components").and_then(|v| v.as_array()) {
            for c in comps { push(c, None); }
        }
        if let Some(sets) = data.get("componentSets").and_then(|v| v.as_array()) {
            for set in sets {
                let sn = set.get("name").and_then(|v| v.as_str());
                if let Some(members) = set.get("variants").and_then(|v| v.as_array()) {
                    for m in members { push(m, sn); }
                }
            }
        }
    }

    // ── Query Methods ──────────────────────────────────────────────────────────

    pub fn search_nodes(&self, query: &str, node_type: Option<&str>, limit: usize) -> Vec<&IndexNode> {
        self.search_nodes_in(query, node_type, limit, None)
    }

    /// `search_nodes` restricted to the subtree of `root`.
    pub fn search_nodes_in(&self, query: &str, node_type: Option<&str>, limit: usize, root: Option<&str>) -> Vec<&IndexNode> {
        if limit == 0 { return vec![]; }
        let q = query.to_lowercase();
        // Locate exactly the same subtree as is_within. Siblings can reuse a
        // parent's result, including a miss. Consuming the first step at the
        // node leaves the same cycle/depth budget for every visited parent.
        let mut parents_in_scope = HashMap::new();
        let mut matches: Vec<&IndexNode> = self.nodes.values()
            .filter(|n| {
                let n = *n;
                if self.pending_nodes.contains(&n.id) { return false; }
                if let Some(root) = root {
                    let in_scope = n.id == root || n.parent_id.as_deref().is_some_and(|parent| {
                        *parents_in_scope.entry(parent).or_insert_with(|| self.is_within_steps(parent, root, self.nodes.len()))
                    });
                    if !in_scope { return false; }
                }
                if let Some(t) = node_type { if !n.node_type.eq_ignore_ascii_case(t) { return false; } }
                q.is_empty()
                    || contains_ci(&n.name, &q)
                    || n.characters.as_deref().is_some_and(|c| contains_ci(c, &q))
                    || n.component_name.as_deref().is_some_and(|c| contains_ci(c, &q))
                    || n.fill.as_deref().is_some_and(|c| contains_ci(c, &q))
                    || n.variables.iter().any(|v| contains_ci(v, &q))
            })
            .collect();
        // HashMap order is random. Select the requested prefix in linear time,
        // then sort only those hits using the same total (name, id) ordering.
        let order = |a: &&IndexNode, b: &&IndexNode| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id));
        if matches.len() > limit {
            matches.select_nth_unstable_by(limit, order);
            matches.truncate(limit);
        }
        matches.sort_unstable_by(order);
        matches
    }

    pub fn get_node(&self, id: &str) -> Option<&IndexNode> { self.nodes.get(id).filter(|_| !self.pending_nodes.contains(id)) }

    pub fn search_components(&self, name: &str, limit: usize) -> Vec<&IndexComponent> {
        let q = name.to_lowercase();
        self.components.iter()
            .filter(|c| name.is_empty()
                || c.name.to_lowercase().contains(&q)
                || c.set_name.as_deref().map(|s| s.to_lowercase().contains(&q)).unwrap_or(false))
            .take(limit)
            .collect()
    }

    pub fn search_styles(&self, name: &str, style_type: Option<&str>) -> Vec<&IndexStyle> {
        let q = name.to_lowercase();
        self.styles.iter()
            .filter(|s| {
                if let Some(t) = style_type { if !s.style_type.eq_ignore_ascii_case(t) { return false; } }
                name.is_empty() || s.name.to_lowercase().contains(&q)
            })
            .collect()
    }

    pub fn search_variables(&self, name: &str, collection: Option<&str>) -> Vec<&IndexVariable> {
        let q = name.to_lowercase();
        self.variables.iter()
            .filter(|v| {
                if let Some(col) = collection {
                    if !v.collection_name.to_lowercase().contains(&col.to_lowercase()) { return false; }
                }
                name.is_empty() || v.name.to_lowercase().contains(&q)
            })
            .collect()
    }
}

fn text_style_from_node(node: &Value, is_text: bool) -> Option<Value> {
    let mut style = node.get("textStyle").and_then(Value::as_object).cloned().unwrap_or_default();
    for key in ["fontFamily", "fontSize", "fontWeight", "lineHeight", "letterSpacing", "textTransform", "textCase"] {
        if !style.contains_key(key) {
            if let Some(value) = node.get(key) { style.insert(key.to_string(), value.clone()); }
        }
    }
    if !style.contains_key("color") {
        // A frame's fill is its background, not a text colour.
        if let Some(color) = node.get("color").or_else(|| if is_text { node.get("fill") } else { None }) {
            style.insert("color".to_string(), color.clone());
        }
    }
    (!style.is_empty()).then_some(Value::Object(style))
}

impl IndexNode {
    /// Small search-result projection: no full_data or paint/effect payloads.
    pub fn search_summary(&self) -> Value {
        let mut out = serde_json::json!({"id": self.id, "name": self.name, "type": self.node_type,
            "parentId": self.parent_id, "width": self.width, "height": self.height});
        if let Some(text) = &self.characters {
            out["characters"] = match text.char_indices().nth(200) {
                Some((cut, _)) => Value::String(format!("{}…", &text[..cut])),
                None => Value::String(text.clone()),
            };
        }
        if let Some(name) = &self.component_name { out["componentName"] = Value::String(name.clone()); }
        if let Some(fill) = &self.fill { out["fill"] = Value::String(fill.clone()); }
        if !self.variables.is_empty() { out["variables"] = serde_json::json!(self.variables); }
        if let Some(style) = &self.text_style {
            for key in ["fontFamily", "fontSize", "fontWeight"] { if let Some(v) = style.get(key) { out[key] = v.clone(); } }
        }
        out
    }

    pub fn has_details(&self) -> bool {
        !self.minimal && self.full_data.as_ref().is_none_or(|data| data["indexDetail"] != "minimal")
    }

    /// Generates a clean, token-efficient, complete CSS & Layout specification
    pub fn to_css_spec(&self) -> serde_json::Value {
        let mut css = HashMap::new();

        // Dimensions
        if let (Some(w), Some(h)) = (self.width, self.height) {
            css.insert("width", format!("{}px", w.round()));
            css.insert("height", format!("{}px", h.round()));
        }

        // Layout / Flexbox
        if let Some(ref lm) = self.layout_mode {
            if lm == "HORIZONTAL" || lm == "VERTICAL" {
                css.insert("display", "flex".to_string());
                css.insert(
                    "flex-direction",
                    if lm == "HORIZONTAL" { "row".to_string() } else { "column".to_string() },
                );
                if let Some(gap) = self.item_spacing {
                    if gap > 0.0 {
                        css.insert("gap", format!("{}px", gap.round()));
                    }
                }
                if let Some(ref p) = self.padding {
                    if let (Some(t), Some(r), Some(b), Some(l)) = (
                        p.get("top").and_then(|v| v.as_f64()),
                        p.get("right").and_then(|v| v.as_f64()),
                        p.get("bottom").and_then(|v| v.as_f64()),
                        p.get("left").and_then(|v| v.as_f64()),
                    ) {
                        if t > 0.0 || r > 0.0 || b > 0.0 || l > 0.0 {
                            css.insert("padding", format!("{}px {}px {}px {}px", t.round(), r.round(), b.round(), l.round()));
                        }
                    }
                }
            }
        }

        let mut diagnostics = Vec::new();
        if let Some(paints) = self.fills.as_ref().and_then(Value::as_array) {
            match crate::mcp::tokens::background_css(paints, self.width.unwrap_or(0.0), self.height.unwrap_or(0.0)) {
                Ok(Some((property, value))) => { css.insert(property, value); }
                Ok(None) => {},
                Err(error) => diagnostics.push(error),
            }
        }
        if let Some(effects) = self.effects.as_ref().and_then(Value::as_array) {
            match crate::mcp::tokens::effect_css(effects) {
                Ok(properties) => { for (key, value) in properties { css.insert(match key.as_str() { "box-shadow" => "box-shadow", "filter" => "filter", _ => "backdrop-filter" }, value); } }
                Err(error) => diagnostics.push(error),
            }
        }

        // Strokes (Border)
        if let Some(ref strokes) = self.strokes {
            if let Some(arr) = strokes.as_array() {
                for s in arr {
                    if let Some(c) = s.get("color").and_then(|v| v.as_str()) {
                        let w = s.get("weight").and_then(|v| v.as_f64()).unwrap_or(1.0);
                        css.insert("border", format!("{}px solid {}", w.round(), c));
                        break;
                    }
                }
            } else if let Some(c) = strokes.get("color").and_then(|v| v.as_str()) {
                let w = strokes.get("weight").and_then(|v| v.as_f64()).unwrap_or(1.0);
                css.insert("border", format!("{}px solid {}", w.round(), c));
            }
        }

        // Border Radius
        if let Some(ref br) = self.border_radius {
            if let Some(num) = br.as_f64() {
                if num > 0.0 {
                    css.insert("border-radius", format!("{}px", num.round()));
                }
            } else if let Some(s) = br.as_str() {
                if s != "0px" {
                    css.insert("border-radius", s.to_string());
                }
            }
        }

        // Typography (Text)
        let mut typography = HashMap::new();
        if let Some(ref ts) = self.text_style {
            if let Some(ff) = ts.get("fontFamily").and_then(|v| v.as_str()) {
                typography.insert("fontFamily", ff.to_string());
            }
            if let Some(fs) = ts.get("fontSize").and_then(|v| v.as_f64()) {
                typography.insert("fontSize", format!("{fs}px"));
            }
            if let Some(fw) = ts.get("fontWeight").and_then(|v| v.as_str()) {
                typography.insert("fontWeight", fw.to_string());
            }
            if let Some(lh) = ts.get("lineHeight").and_then(|v| v.as_str()) {
                typography.insert("lineHeight", lh.to_string());
            }
            if let Some(c) = ts.get("color").and_then(|v| v.as_str()) {
                typography.insert("color", c.to_string());
            }
            if let Some(tt) = ts.get("textTransform").and_then(|v| v.as_str()) {
                typography.insert("textTransform", tt.to_string());
            }
            if let Some(tc) = ts.get("textCase").and_then(|v| v.as_str()) {
                typography.insert("textCase", tc.to_string());
            }
        }

        serde_json::json!({
            "id": self.id,
            "name": self.name,
            "type": self.node_type,
            "visible": self.visible.unwrap_or(true),
            "css": css,
            "fills": self.fills,
            "effects": self.effects,
            "diagnostics": diagnostics,
            "width": self.width,
            "height": self.height,
            "fill": self.full_data.as_ref().and_then(|v| v.get("fill")),
            "typography": if typography.is_empty() { None } else { Some(typography) },
            "fontSize": self.full_data.as_ref().and_then(|v| v.get("fontSize")),
            "fontWeight": self.full_data.as_ref().and_then(|v| v.get("fontWeight")),
            "fontFamily": self.full_data.as_ref().and_then(|v| v.get("fontFamily")),
            "segments": self.full_data.as_ref().and_then(|v| v.get("segments")),
            "textContent": self.characters,
            "childCount": self.children.len(),
            "childrenIds": self.children
    })
    }
}

#[cfg(test)]
mod tests {
    use super::FigmaIndex;
    use serde_json::json;

    #[test]
    fn incremental_move_delete_and_typography_keep_tree_consistent() {
        let mut idx = FigmaIndex::from_raw("s","f",&json!([
            {"id":"a","type":"FRAME","children":[{"id":"t","type":"TEXT","content":"Old","fontSize":14,"fontWeight":"Regular"}]},
            {"id":"b","type":"FRAME","children":[]}
        ]),None,None,None,0);
        idx.pending_nodes.insert("t".into());
        assert!(idx.is_ready());
        assert!(idx.get_node("t").is_none());
        assert!(idx.get_node("b").is_some());
        idx.upsert_node(&json!({"id":"t","parentId":"b","type":"TEXT","content":"New","fontSize":15.5,"fontWeight":"Semi Bold","childIds":[]}));
        assert!(idx.is_ready());
        assert!(idx.nodes["a"].children.is_empty());
        assert_eq!(idx.nodes["b"].children,vec!["t"]);
        assert_eq!(idx.nodes["t"].characters.as_deref(),Some("New"));
        assert_eq!(idx.nodes["t"].to_css_spec()["fontSize"],15.5);
        assert!(!idx.nodes["a"].full_data.as_ref().unwrap().as_object().unwrap().contains_key("children"));
        idx.remove_node("b");
        assert!(!idx.nodes.contains_key("t"));
        assert_eq!(idx.stats.total_nodes,1);
        idx.mark_dirty();
        idx.upsert_node(&json!({"id":"a","type":"FRAME"}));
        assert!(!idx.is_ready());
    }

    #[test]
    fn deferred_components_are_not_a_complete_empty_catalogue() {
        let nodes = json!([]);
        let deferred = FigmaIndex::from_raw("s", "f", &nodes, None, None, Some(&json!(null)), 0);
        assert!(!deferred.stats.components_indexed);
        let complete = FigmaIndex::from_raw("s", "f", &nodes, None, None,
            Some(&json!({"components": [], "componentSets": []})), 0);
        assert!(complete.stats.components_indexed);
        let mut cached = deferred;
        let catalogue = json!({"components": [{"id": "1:1", "name": "Button", "properties": {"size": "small"}}], "componentSets": [], "total": 1});
        cached.cache_components(&catalogue);
        cached.cache_components(&catalogue);
        assert!(cached.stats.components_indexed);
        assert_eq!(cached.raw_components, Some(catalogue));
        assert_eq!(cached.stats.total_components, 1);

    }

    #[test]
    fn partial_component_scan_is_not_served_as_complete() {
        let mut idx = FigmaIndex::from_raw("s", "f", &json!([]), None, None, None, 0);
        idx.cache_components(&json!({"components": [{"id": "1:1", "name": "Button"}], "componentSets": [], "partial": true, "nextPage": 2}));
        assert!(!idx.stats.components_indexed);
        assert!(idx.stats.components_partial);
        idx.cache_components(&json!({"components": [{"id": "1:1", "name": "Button"}, {"id": "9:1", "name": "Card"}], "componentSets": []}));
        assert!(idx.stats.components_indexed);
        assert!(!idx.stats.components_partial);
    }

    #[test]
    fn indexes_nested_nodes_and_searches_text() {
        let page_nodes = json!([{
            "id": "1:1",
            "name": "Card",
            "type": "FRAME",
            "children": [{
                "id": "1:2",
                "name": "Title",
                "type": "TEXT",
                "characters": "Welcome home",
                "width": 120.0,
                "height": 24.0
            }]
        }]);

        let index = FigmaIndex::from_raw("session", "file", &page_nodes, None, None, None, 0);
        assert_eq!(index.stats.total_nodes, 2);
        assert_eq!(index.top_level_frames, vec!["1:1"]);
        assert_eq!(index.search_nodes("welcome", Some("TEXT"), 10).len(), 1);
        assert_eq!(index.get_node("1:2").and_then(|n| n.parent_id.as_deref()), Some("1:1"));
    }

    #[test]
    fn streamed_flat_nodes_index_descendants_and_direct_typography() {
        let mut index = FigmaIndex { page_id: Some("page-1".into()), dirty: true, ..Default::default() };
        index.merge_chunk(&[
            json!({"id":"root","name":"Frame","type":"FRAME","parentId":null,"childIds":["child"]}),
            json!({"id":"child","name":"Label","type":"TEXT","parentId":"root","childIds":[],"content":"Searchable","textStyle":{"fontFamily":"Inter"},"fontSize":15.5,"fontWeight":"Demi"}),
        ]);

        assert_eq!(index.stats.total_nodes, 2);
        assert_eq!(index.top_level_frames, vec!["root"]);
        assert_eq!(index.get_node("child").and_then(|node| node.parent_id.as_deref()), Some("root"));
        assert_eq!(index.search_nodes("searchable", Some("TEXT"), 10).len(), 1);
        let spec = index.get_node("child").unwrap().to_css_spec();
        let typography = &spec["typography"];
        assert_eq!(typography["fontFamily"], "Inter");
        assert_eq!(typography["fontSize"], "15.5px");
        assert_eq!(typography["fontWeight"], "Demi");
        assert!(index.dirty);
    }

    #[test]
    fn lightweight_nodes_stay_searchable_but_need_live_details() {
        let mut index = FigmaIndex::default();
        index.merge_chunk(&[json!({"id":"label", "type":"TEXT", "content":"Searchable",
            "indexDetail":"minimal", "width":15.5, "childIds":[]})]);
        assert_eq!(index.search_nodes("searchable", Some("TEXT"), 10).len(), 1);
        assert!(!index.get_node("label").unwrap().has_details());
        index.apply_delta("label", &json!({"width":20}));
        assert!(!index.get_node("label").unwrap().has_details());
        index.upsert_node(&json!({"id":"label", "type":"TEXT", "fontSize":15.5}));
        assert!(index.get_node("label").unwrap().has_details());
    }

    #[test]
    fn revisioned_patches_move_delete_and_drop_stale_styles() {
        let mut index = FigmaIndex::from_raw("s", "f", &json!([
            {"id":"a","type":"FRAME","children":[{"id":"t","type":"TEXT","content":"old","fontSize":14,"paintData":[]}]},
            {"id":"b","type":"FRAME"}]), None, None, None, 0);
        assert!(index.apply_patch_batch(0, 1, &[json!({"kind":"update","id":"t",
            "values":{"parentId":"b","content":"new","width":15.5,"indexDetail":"minimal"}})]));
        assert_eq!(index.nodes["t"].parent_id.as_deref(), Some("b"));
        assert_eq!(index.nodes["t"].characters.as_deref(), Some("new"));
        assert!(index.nodes["a"].children.is_empty());
        assert_eq!(index.nodes["b"].children, vec!["t"]);
        assert!(index.nodes["t"].full_data.is_none() && !index.nodes["t"].has_details());
        assert!(index.apply_patch_batch(0, 1, &[]));
        assert!(index.apply_patch_batch(1, 2, &[json!({"kind":"delete","id":"b"})]));
        assert!(!index.nodes.contains_key("t"));
        assert!(!index.apply_patch_batch(3, 4, &[]));
        assert!(!index.is_ready());
    }

    #[test]
    fn scoped_rescan_drops_deleted_descendants_and_search_is_sorted() {
        let mut idx = FigmaIndex::from_raw("s","f",&json!([
            {"id":"a","type":"FRAME","children":[
                {"id":"keep","name":"B","type":"TEXT","content":"x".repeat(300)},
                {"id":"gone","name":"A","type":"FRAME","children":[{"id":"deep","type":"TEXT"}]}]}]),None,None,None,0);
        let mut scan = FigmaIndex::default();
        scan.merge_chunk(&[json!({"id":"a","type":"FRAME","parentId":null,"childIds":["keep"]}),
            json!({"id":"keep","name":"B","type":"TEXT","parentId":"a"})]);
        idx.drop_missing_children(&scan.nodes);
        assert!(!idx.nodes.contains_key("gone") && !idx.nodes.contains_key("deep"));
        assert_eq!(idx.nodes["a"].children, vec!["keep"]);
        for n in 0..5 { idx.upsert_node(&json!({"id":format!("n{n}"),"name":format!("Z{}", 4 - n),"type":"FRAME","parentId":"a"})); }
        let names: Vec<_> = idx.search_nodes("z", Some("FRAME"), 3).iter().map(|n| n.name.clone()).collect();
        assert_eq!(names, ["Z0","Z1","Z2"]);
        let summary = idx.nodes["keep"].search_summary();
        assert_eq!(summary["characters"].as_str().unwrap().chars().count(), 201);
        assert!(summary.get("fills").is_none() && summary.get("full_data").is_none());
    }

    #[test]
    fn search_top_hits_keep_the_same_order_at_all_limits() {
        let mut idx = FigmaIndex::default();
        for id in (0..30).rev() {
            idx.upsert_node(&json!({ "id": format!("{id:02}"), "name": match id % 3 {
                0 => "Button A", 1 => "Button B", _ => "Button C"
            }, "type": "FRAME" }));
        }
        idx.pending_nodes.insert("00".into());
        let expected: Vec<String> = (0..3).flat_map(|rem| (1..30).filter(move |id| id % 3 == rem)
            .map(|id| format!("{id:02}"))).collect();
        for limit in [0, 1, 3, 8, 9, 10, 25, 29, 30, usize::MAX] {
            let hits: Vec<&str> = idx.search_nodes("BUTTON", Some("frame"), limit).iter().map(|n| n.id.as_str()).collect();
            assert_eq!(hits, expected[..limit.min(expected.len())]);
        }
    }

    #[test]
    fn search_scope_matches_parent_walk_even_with_missing_parents_and_cycles() {
        let mut idx = FigmaIndex::default();
        for (id, parent) in [
            ("root", None), ("shared", Some("root")), ("a", Some("shared")), ("b", Some("shared")),
            ("orphan", Some("missing")), ("cycle-a", Some("cycle-b")), ("cycle-b", Some("cycle-a")),
            ("cycle-child", Some("cycle-a")), ("self-cycle", Some("self-cycle")),
        ] {
            idx.upsert_node(&json!({ "id": id, "name": "Button", "type": "FRAME", "parentId": parent }));
        }
        idx.pending_nodes.insert("a".into());
        for root in ["root", "shared", "missing", "cycle-a", "self-cycle", "unknown"] {
            let mut expected: Vec<&str> = idx.nodes.values().filter(|n| !idx.pending_nodes.contains(&n.id)
                && idx.is_within(&n.id, root)).map(|n| n.id.as_str()).collect();
            expected.sort_unstable();
            let hits: Vec<&str> = idx.search_nodes_in("", None, 99, Some(root)).iter().map(|n| n.id.as_str()).collect();
            assert_eq!(hits, expected, "root {root}");
        }
    }

    #[test]
    fn upsert_and_merge_chunk_keep_index_consistent() {
        let mut index = FigmaIndex::default();
        index.merge_chunk(&[json!({
            "id": "2:1",
            "name": "Old",
            "type": "FRAME"
        })]);
        assert!(!index.dirty);

        index.upsert_node(&json!({
            "id": "2:1",
            "name": "Renamed",
            "type": "FRAME"
        }));
        assert_eq!(index.get_node("2:1").map(|n| n.name.as_str()), Some("Renamed"));
        assert_eq!(index.stats.total_nodes, 1);
    }
}

#[cfg(test)]
mod token_cache_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn live_and_cached_tokens_are_identical_and_mode_ids_are_not_positional() {
        let fixture: Value = serde_json::from_str(include_str!("../../tests/fixtures/tokens-v2.json")).unwrap();
        let styles = &fixture["styles"]; let variables = &fixture["variables"];
        let mut idx = FigmaIndex::from_raw("session", "file", &json!([]), Some(styles), Some(variables), None, 0);
        let (cached_styles, cached_variables) = idx.token_snapshot().unwrap();
        assert_eq!(cached_styles, *styles);
        assert_eq!(cached_variables, *variables);
        assert_eq!(idx.variables[0].values["Light"], "rgb(100% 100% 100% / 50%)");
        assert_eq!(idx.variables[0].values["Dark"], "#0008");
        for format in ["css", "tailwind", "typescript", "json", "w3c"] {
            assert_eq!(crate::mcp::tokens::generate_tokens(styles, variables, format, None, None, None).unwrap(),
                crate::mcp::tokens::generate_tokens(&cached_styles, &cached_variables, format, None, None, None).unwrap());
        }
        idx.mark_dirty();
        idx.apply_delta("missing", &json!({"name":"changed"}));
        assert!(idx.token_snapshot().is_none());
        let legacy = FigmaIndex::from_raw("session", "file", &json!([]), Some(&json!({"paintStyles":[]})), Some(variables), None, 0);
        assert!(legacy.token_snapshot().is_none());
    }
}

#[cfg(test)]
mod section_tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashSet;

    fn seeded() -> FigmaIndex {
        let mut idx = FigmaIndex { page_id: Some("0:1".into()), ..Default::default() };
        idx.stats.indexed_at_ms = 1;
        idx.stats.components_indexed = true;
        idx.seed_sections(&[json!({"id":"s1","name":"Hero","type":"SECTION","parentId":"0:1"}),
            json!({"id":"s2","name":"Footer","type":"FRAME","parentId":"0:1"})]);
        idx
    }

    fn scan(idx: &mut FigmaIndex, section: &str, rev: u64, nodes: &[Value]) {
        idx.begin_section_scan(section);
        let mut seen = HashSet::new();
        idx.merge_section_chunk(section, nodes, rev, &mut seen);
        idx.finish_section_scan(section, &seen, rev, false, false, 10);
    }

    fn hero() -> Vec<Value> {
        vec![json!({"id":"s1","name":"Hero","type":"SECTION","parentId":"0:1","childIds":["a"]}),
            json!({"id":"a","name":"Title","type":"TEXT","parentId":"s1","childIds":[],"content":"Welcome",
                "textStyle":{"fontFamily":"Inter"},"fontSize":32,"fontWeight":"Bold","fill":"#112233","componentName":"Heading"})]
    }

    fn footer() -> Vec<Value> {
        vec![json!({"id":"s2","name":"Footer","type":"FRAME","parentId":"0:1","childIds":[]})]
    }

    #[test]
    fn a_page_seed_lists_sections_but_claims_nothing() {
        let idx = seeded();
        let c = idx.coverage(None);
        assert_eq!((c.total_sections, c.scanned_sections, c.complete), (2, 0, false));
        assert!(!idx.stats.complete);
    }

    #[test]
    fn section_scans_merge_into_one_index_and_complete_when_all_are_clean() {
        let mut idx = seeded();
        scan(&mut idx, "s1", 1, &hero());
        let c = idx.coverage(None);
        assert_eq!((c.scanned_sections, c.total_sections, c.nodes, c.complete), (1, 2, 2, false));
        assert!(idx.coverage(Some("a")).complete, "the scanned section answers for its own nodes");
        assert!(!idx.coverage(Some("s2")).complete);
        scan(&mut idx, "s2", 1, &footer());
        let c = idx.coverage(None);
        assert_eq!((c.scanned_sections, c.complete, c.nodes), (2, true, 3));
        assert!(idx.stats.complete);
        assert_eq!(idx.search_nodes("welcome", Some("TEXT"), 5).len(), 1);
        assert_eq!(idx.search_nodes("heading", None, 5).len(), 1, "component names are searchable");
        assert_eq!(idx.search_nodes("#112233", None, 5).len(), 1);
        assert_eq!(idx.nodes["a"].to_css_spec()["typography"]["fontFamily"], "Inter");
    }

    #[test]
    fn a_gap_dirties_every_section_and_the_flag_clears_once_they_are_rescanned() {
        let mut idx = seeded();
        scan(&mut idx, "s1", 1, &hero());
        scan(&mut idx, "s2", 1, &footer());
        assert!(idx.coverage(None).complete);
        idx.mark_dirty();
        assert!(!idx.coverage(None).complete, "a patch gap may have lost changes anywhere");
        scan(&mut idx, "s1", 2, &hero());
        assert!(!idx.coverage(None).complete, "one of two sections rescanned is not enough");
        scan(&mut idx, "s2", 2, &footer());
        assert!(idx.coverage(None).complete, "every section rescanned: the page is whole again");
        assert!(!idx.dirty);
    }

    #[test]
    fn contains_ci_matches_like_lowercasing() {
        assert!(contains_ci("Frequently Asked Questions", "asked q"));
        assert!(contains_ci("ABC", "abc") && contains_ci("abc", "") && !contains_ci("ab", "abc"));
        assert!(contains_ci("Ünï Straße", "ünï") && !contains_ci("Ünï", "uni"), "non-ASCII queries use lowercasing");
        assert!(contains_ci("Ünï Hello", "hello"), "ASCII query inside non-ASCII text");
    }

    #[test]
    fn components_not_scanned_keep_the_page_incomplete() {
        let mut idx = seeded();
        idx.stats.components_indexed = false;
        scan(&mut idx, "s1", 1, &hero());
        scan(&mut idx, "s2", 1, &footer());
        assert!(!idx.stats.complete);
        assert!(idx.coverage(None).complete, "node search does not depend on the component catalogue");
    }

    #[test]
    fn an_edit_during_a_scan_marks_the_section_dirty_and_the_patched_value_wins() {
        let mut idx = seeded();
        scan(&mut idx, "s1", 1, &hero());
        idx.revision = 1;
        idx.begin_section_scan("s1");
        let mut seen = HashSet::new();
        // The scan read "Welcome" at revision 1, but a live patch renamed it first (revision 2).
        assert!(idx.apply_patch_batch(1, 2, &[json!({"kind":"update","id":"a","values":{"content":"Hello"}})]));
        idx.merge_section_chunk("s1", &hero(), 1, &mut seen);
        idx.finish_section_scan("s1", &seen, 1, false, false, 20);
        assert_eq!(idx.nodes["a"].characters.as_deref(), Some("Hello"), "an older chunk never overwrites a newer patch");
        assert_eq!(idx.nodes["a"].fill.as_deref(), Some("#112233"), "fields patches do not carry still arrive");
        let s = idx.section("s1").unwrap();
        assert!(s.dirty && s.dirty_during_scan, "finished but re-queued");
        assert!(!idx.coverage(Some("a")).complete);
        scan(&mut idx, "s1", 2, &[json!({"id":"s1","type":"SECTION","parentId":"0:1","childIds":["a"]}),
            json!({"id":"a","type":"TEXT","parentId":"s1","content":"Hello"})]);
        assert!(idx.coverage(Some("a")).complete);
    }

    #[test]
    fn a_rescan_drops_nodes_that_left_the_section() {
        let mut idx = seeded();
        scan(&mut idx, "s1", 1, &hero());
        scan(&mut idx, "s1", 1, &[json!({"id":"s1","type":"SECTION","parentId":"0:1","childIds":[]})]);
        assert!(!idx.nodes.contains_key("a"));
        assert_eq!(idx.section("s1").unwrap().node_count, 1);
    }

    #[test]
    fn patches_keep_font_info_and_instance_overrides_dirty_their_owner() {
        let mut idx = seeded();
        scan(&mut idx, "s1", 1, &hero());
        scan(&mut idx, "s2", 1, &footer());
        idx.revision = 1;
        assert!(idx.apply_patch_batch(1, 2, &[json!({"kind":"update","id":"a","values":{"name":"Heading"}})]));
        assert_eq!(idx.nodes["a"].text_style.as_ref().unwrap()["fontFamily"], "Inter");
        assert_eq!(idx.nodes["a"].to_css_spec()["typography"]["fontFamily"], "Inter");
        assert!(idx.coverage(None).complete);
        // an override id the index never stored: the owning instance's section re-scans
        assert!(idx.apply_patch_batch(2, 3, &[json!({"kind":"update","id":"Ia;9:9","values":{"name":"x"}})]));
        assert_eq!(idx.coverage(None).dirty_sections, 1);
        assert!(!idx.coverage(Some("a")).complete);
        assert!(idx.coverage(Some("s2")).complete);
    }

    #[test]
    fn component_changes_reopen_the_catalogue() {
        let mut idx = seeded();
        scan(&mut idx, "s1", 1, &[json!({"id":"s1","type":"SECTION","parentId":"0:1","childIds":["k"]}),
            json!({"id":"k","name":"Button","type":"COMPONENT","parentId":"s1"})]);
        idx.revision = 1;
        idx.cache_components(&json!({"components":[{"id":"k","name":"Button"}],"componentSets":[]}));
        assert!(idx.stats.components_indexed);
        assert!(idx.apply_patch_batch(1, 2, &[json!({"kind":"update","id":"k","values":{"name":"Btn"}})]));
        assert!(!idx.stats.components_indexed && idx.raw_components.is_none());
    }

    #[test]
    fn a_new_top_level_node_becomes_a_section_to_scan() {
        let mut idx = seeded();
        idx.revision = 0;
        assert!(idx.apply_patch_batch(0, 1, &[json!({"kind":"create","node":{"id":"s3","name":"New","type":"FRAME","parentId":null}})]));
        assert_eq!(idx.coverage(None).total_sections, 3);
        assert!(!idx.coverage(None).complete);
    }

    #[test]
    fn reconnect_marks_every_section_stale_but_keeps_serving_and_resets_the_revision() {
        let mut idx = seeded();
        scan(&mut idx, "s1", 4, &hero());
        scan(&mut idx, "s2", 4, &footer());
        idx.revision = 9;
        idx.mark_all_stale();
        assert_eq!(idx.revision, 0);
        let c = idx.coverage(None);
        assert_eq!((c.stale_sections, c.complete, c.nodes), (2, false, 3));
        assert_eq!(idx.search_nodes("welcome", None, 5).len(), 1, "stale data is still served");
        scan(&mut idx, "s1", 1, &hero());
        assert_eq!(idx.coverage(None).stale_sections, 1);
    }

    #[test]
    fn switching_pages_keeps_one_index_per_page() {
        let mut session = crate::bridge::session::Session::new("t".into(), None);
        let mut a = seeded();
        scan(&mut a, "s1", 1, &hero());
        session.index = Some(a);
        assert!(!session.activate_page(Some("0:2")), "no index for the new page yet");
        assert!(session.index.is_none() && session.other_pages.contains_key("0:1"));
        assert!(session.activate_page(Some("0:1")));
        let back = session.index.as_ref().unwrap();
        assert_eq!(back.sections.iter().filter(|s| s.stale).count(), 1, "the returning page is stale until rescanned");
        session.mark_indexes_stale();
        assert_eq!(session.index.as_ref().unwrap().revision, 0);
        session.adopt_document_id(Some("doc-1"));
        assert!(session.index.is_some(), "the first document id keeps what was indexed");
        session.adopt_document_id(Some("doc-2"));
        assert!(session.index.is_none() && session.other_pages.is_empty(), "a different document starts a fresh index");
    }

    /// Prints ingest speed and size per node: `cargo test --release ingest_cost -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn ingest_cost_on_synthetic_sections() {
        let mut idx = FigmaIndex { page_id: Some("0:1".into()), ..Default::default() };
        let tops: Vec<Value> = (0..40).map(|n| json!({"id":format!("t{n}"),"name":format!("Frame {n}"),"type":"FRAME"})).collect();
        idx.seed_sections(&tops);
        let started = std::time::Instant::now();
        let mut total = 0usize;
        for n in 0..40 {
            let top = format!("t{n}");
            let mut seen = HashSet::new();
            idx.begin_section_scan(&top);
            let mut chunk = vec![json!({"id":top,"name":format!("Frame {n}"),"type":"FRAME","parentId":"0:1","childIds":[]})];
            for k in 0..5000 {
                chunk.push(json!({"id":format!("{n}:{k}"),"name":format!("Layer {k}"),"type":if k % 3 == 0 {"TEXT"} else {"FRAME"},
                    "parentId":top,"childIds":[],"x":1.0,"y":2.0,"width":100.0,"height":20.0,"visible":true,
                    "content":if k % 3 == 0 { "Some label text" } else { "" },"fill":"#aabbcc","fontSize":14,"fontFamily":"Inter","fontWeight":"Regular"}));
                if chunk.len() == 500 { idx.merge_section_chunk(&top, &chunk, 1, &mut seen); total += chunk.len(); chunk.clear(); }
            }
            idx.merge_section_chunk(&top, &chunk, 1, &mut seen);
            total += chunk.len();
            idx.finish_section_scan(&top, &seen, 1, false, false, 1);
        }
        let secs = started.elapsed().as_secs_f64();
        let bytes: usize = idx.nodes.values().map(|n| serde_json::to_vec(n).unwrap().len()).sum();
        println!("nodes={total} in {secs:.2}s = {:.0} nodes/s; serialized {} B/node", total as f64 / secs, bytes / idx.nodes.len());
        assert!(idx.coverage(None).complete);
    }
}
