//! Loopback, paired-plugin update control for the per-user managed macOS daemon.
//! Installation, verification, restart and rollback belong to a fixed helper.

use axum::{extract::State, http::StatusCode, Json};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{path::PathBuf, process::Stdio, time::{Duration, Instant}};

pub(super) type CheckCache = tokio::sync::Mutex<Option<(Instant, Value)>>;
use tokio::{io::AsyncReadExt, process::Command};

use super::server::{app_dir, now_ms, BridgeState};

pub(super) const UPDATE_BUSY: &str = "Bridge update in progress; reconnect when it finishes.";
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const STATUS_TTL_MS: u64 = 15 * 60 * 1000;
const RESTART_TTL_MS: u64 = 3 * 60 * 1000;
const STATUS_LIMIT: u64 = 4096;

struct Managed {
    node: PathBuf,
    helper: PathBuf,
    root: PathBuf,
}

impl Managed {
    fn discover() -> Option<Self> {
        if !cfg!(target_os = "macos") { return None; }
        let root = app_dir()?;
        let node = PathBuf::from(std::env::var_os("FIGMA_MANAGED_UPDATE_NODE")?);
        let helper = root.join("managed-update.mjs");
        let expected = root.join("service/figma-rust-mcp").canonicalize().ok()?;
        if !node.is_absolute() || !node.is_file() || !helper.is_file()
            || std::env::current_exe().ok()?.canonicalize().ok()? != expected {
            return None;
        }
        Some(Self { node, helper, root })
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.node);
        command.arg(&self.helper).stdin(Stdio::null()).stderr(Stdio::null());
        // A login-shell NODE_OPTIONS must not change the managed helper's code.
        command.env_remove("NODE_OPTIONS").env_remove("NODE_PATH");
        command
    }

    async fn read_status(&self) -> Option<HelperStatus> {
        let file = tokio::fs::File::open(self.root.join("update-status.json")).await.ok()?;
        let mut bytes = Vec::new();
        file.take(STATUS_LIMIT + 1).read_to_end(&mut bytes).await.ok()?;
        if bytes.len() as u64 > STATUS_LIMIT { return None; }
        let status: HelperStatus = serde_json::from_slice(&bytes).ok()?;
        let now = now_ms();
        if status.at > now || now - status.at > STATUS_TTL_MS || version(&status.target).is_none() { return None; }
        Some(status)
    }

    async fn check(&self) -> Option<HelperCheck> {
        let mut child = self.command().arg("check").arg(CURRENT)
            .stdout(Stdio::piped()).kill_on_drop(true).spawn().ok()?;
        let stdout = child.stdout.take()?;
        let mut bytes = Vec::new();
        tokio::time::timeout(Duration::from_secs(9), async {
            stdout.take(STATUS_LIMIT + 1).read_to_end(&mut bytes).await.ok()?;
            if bytes.len() as u64 > STATUS_LIMIT || !child.wait().await.ok()?.success() { return None; }
            serde_json::from_slice(&bytes).ok()
        }).await.ok().flatten()
    }
}

#[derive(Deserialize)]
struct HelperStatus {
    phase: String,
    target: String,
    reason: Option<String>,
    at: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HelperCheck {
    current: String,
    latest: Option<String>,
    available: bool,
    requires_manual: bool,
    reason: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Apply {
    version: String,
}

fn version(text: &str) -> Option<[u32; 3]> {
    // Pin exact stable SemVer tags; never let client input become a path or a flag.
    let mut parts = text.split('.');
    let mut next = || {
        let part = parts.next()?;
        if part.is_empty() || part.len() > 10 || (part.len() > 1 && part.starts_with('0'))
            || !part.bytes().all(|b| b.is_ascii_digit()) { return None; }
        part.parse::<u32>().ok()
    };
    let out = [next()?, next()?, next()?];
    if parts.next().is_some() { return None; }
    Some(out)
}

fn update_allowed(current: &str, target: &str) -> bool {
    matches!((version(current), version(target)), (Some(a), Some(b)) if a[0] == b[0] && b > a)
}

fn message(reason: Option<&str>, fallback: &str) -> String {
    reason.filter(|s| !s.trim().is_empty()).unwrap_or(fallback).chars()
        .filter(|c| !c.is_control()).take(300).collect()
}

fn result(state: &str, latest: Option<&str>, target: Option<&str>, requires_manual: bool, message: &str) -> Value {
    json!({
        "current": CURRENT, "latest": latest, "target": target, "state": state,
        "available": latest.and_then(version).zip(version(CURRENT)).is_some_and(|(l, c)| l > c),
        "requiresManual": requires_manual, "message": message,
    })
}

fn failure(status: StatusCode, state: &str, target: Option<&str>, manual: bool, info: &str) -> (StatusCode, Json<Value>) {
    let mut reply = result(state, target, target, manual, info);
    reply["accepted"] = json!(false);
    (status, Json(reply))
}

fn checked_status(check: Option<HelperCheck>) -> Value {
    let Some(check) = check.filter(|c| c.current == CURRENT && c.latest.as_deref().is_none_or(|v| version(v).is_some())) else {
        return result("failed", None, None, false, "Could not check the official release. Try again.");
    };
    let latest = check.latest.as_deref();
    let newer = latest.and_then(version).zip(version(CURRENT)).is_some_and(|(l, c)| l > c);
    if check.requires_manual || (newer && !latest.is_some_and(|v| update_allowed(CURRENT, v))) {
        return result("manual", latest, None, true, &message(check.reason.as_deref(),
            "This release requires a manual update."));
    }
    if check.available && newer {
        return result("available", latest, None, false, &message(check.reason.as_deref(),
            "An update is ready to download."));
    }
    if newer || latest.is_none() {
        return result("failed", latest, None, false, &message(check.reason.as_deref(),
            "Could not check the official release. Try again."));
    }
    result("idle", latest, None, false, "You are using the latest release.")
}

async fn latest(state: &BridgeState, managed: &Managed) -> Value {
    // Coalesce an upstream check across tabs without blocking bridge dispatch.
    let mut cache = state.update_check.lock().await;
    if let Some((at, response)) = &*cache {
        let ttl = if response["state"] == "failed" { 15 } else { 60 };
        if at.elapsed() < Duration::from_secs(ttl) { return response.clone(); }
    }
    let response = checked_status(managed.check().await);
    *cache = Some((Instant::now(), response.clone()));
    response
}

const MANUAL: &str = "One-click updating is available for the managed macOS service. Use the CLI for this installation.";

const RELEASE_ENDPOINT: &str = "https://api.github.com/repos/BuiHung1612/figma-mcp/releases/latest";
const RELEASE_METADATA_LIMIT: usize = 256 * 1024;

#[derive(Deserialize)]
struct PublicRelease { tag_name: String, draft: bool, prerelease: bool }

fn published_stable_version(bytes: &[u8]) -> Option<String> {
    if bytes.len() > RELEASE_METADATA_LIMIT { return None; }
    let release: PublicRelease = serde_json::from_slice(bytes).ok()?;
    if release.draft || release.prerelease { return None; }
    let tag = release.tag_name.strip_prefix('v')?;
    version(tag).map(|_| tag.to_owned())
}

async fn check_public_release() -> Option<String> {
    // No client-supplied origin, redirects, credentials, or release URL. This
    // only discovers a version for installations with manual update support.
    let client = reqwest::Client::builder().timeout(Duration::from_secs(6))
        .redirect(reqwest::redirect::Policy::none()).user_agent("figma-rust-mcp").build().ok()?;
    let mut response = client.get(RELEASE_ENDPOINT).header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send().await.ok()?;
    if !response.status().is_success()
        || response.content_length().is_some_and(|size| size > RELEASE_METADATA_LIMIT as u64) {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len().saturating_add(chunk.len()) > RELEASE_METADATA_LIMIT { return None; }
        bytes.extend_from_slice(&chunk);
    }
    published_stable_version(&bytes)
}

async fn manual_status(state: &BridgeState) -> Value {
    // Coalesce checks on different Figma tabs. Unit tests never contact GitHub.
    if cfg!(test) { return result("manual", None, None, true, MANUAL); }
    let mut cache = state.update_check.lock().await;
    if let Some((at, response)) = &*cache {
        let ttl = if response["latest"].is_null() { 45 } else { 600 };
        if at.elapsed() < Duration::from_secs(ttl) { return response.clone(); }
    }
    let latest = check_public_release().await;
    let response = result("manual", latest.as_deref(), None, true, MANUAL);
    *cache = Some((Instant::now(), response.clone()));
    response
}


pub(super) async fn status(State(state): State<BridgeState>) -> Json<Value> {
    let Some(managed) = Managed::discover() else {
        return Json(manual_status(&state).await);
    };
    let (active, failure) = {
        let inner = state.inner.lock().await;
        (inner.update_target.clone(), inner.update_failure.clone())
    };
    let marker = managed.read_status().await;
    if let Some(active) = active {
        return Json(result("applying", Some(&active), Some(&active), false,
            if marker.as_ref().is_some_and(|m| m.target == active && m.phase == "restarting") {
                "Restarting the bridge and checking the new service."
            } else { "Verifying and staging the update." }));
    }
    // Don't let a terminal marker from an earlier attempt mask a helper
    // exit that failed before it could record this attempt's outcome.
    if let Some(marker) = marker.filter(|marker| failure.as_ref().is_none_or(|(target, began)|
        marker.target == *target && marker.at >= *began)) {
        match marker.phase.as_str() {
            "applied" if marker.target == CURRENT => return Json(result("updated", Some(CURRENT), Some(CURRENT), false, "Update installed.")),
            "failed" | "rolled_back" => return Json(result(
                if marker.phase == "rolled_back" { "rolled_back" } else { "failed" },
                Some(&marker.target), Some(&marker.target), false,
                &message(marker.reason.as_deref(), "Update failed. The existing service was not replaced."))),
            _ => {}
        }
    }
    if let Some((target, _)) = failure {
        return Json(result("failed", Some(&target), Some(&target), false,
            "The update helper exited without confirming the result. Check the active bridge version before retrying."));
    }
    Json(latest(&state, &managed).await)
}

pub(super) async fn apply(
    State(state): State<BridgeState>,
    Json(request): Json<Apply>,
) -> (StatusCode, Json<Value>) {
    let Some(managed) = Managed::discover() else {
        return failure(StatusCode::CONFLICT, "manual", None, true, MANUAL);
    };
    apply_with(state, request.version, managed).await
}

async fn apply_with(state: BridgeState, target: String, managed: Managed) -> (StatusCode, Json<Value>) {
    if !update_allowed(CURRENT, &target) {
        return failure(StatusCode::BAD_REQUEST, "failed", None, false,
            "Only a newer stable version of the current major can be installed here.");
    }
    let checked = latest(&state, &managed).await;
    if checked["state"] != "available" || checked["latest"] != target {
        return failure(StatusCode::CONFLICT, "failed", None, false,
            "The selected version is not the latest verified update. Check again.");
    }
    let mut inner = state.inner.lock().await;
    if let Some(active) = &inner.update_target {
        return failure(StatusCode::CONFLICT, "applying", Some(active), false, "An update is already in progress.");
    }
    inner.expire_sessions(now_ms());
    if !inner.tasks.is_empty() || !inner.op_to_session.is_empty()
        || inner.sessions.values().any(|s| !s.queue.is_empty() || !s.pending.is_empty())
        || inner.doc_locks.values().any(|lock| std::sync::Arc::strong_count(lock) > 1) {
        return failure(StatusCode::CONFLICT, "busy", Some(&target), false,
            "Finish active Figma operations and frame tasks before updating.");
    }
    let port = inner.port.to_string();
    let mut command = managed.command();
    command.args(["apply", CURRENT, target.as_str(), port.as_str()]).stdout(Stdio::null());
    #[cfg(unix)]
    command.process_group(0); // Scope restart to the daemon; leave the rollback helper alive.
    let began = now_ms();
    let Ok(mut child) = command.spawn() else {
        return failure(StatusCode::SERVICE_UNAVAILABLE, "failed", Some(&target), false,
            "Could not start the managed update helper. No changes were made.");
    };
    // The lock is shared with all tool and plugin dispatch. No operation can arrive
    // between the idle check and activation of this gate.
    inner.update_target = Some(target.clone());
    inner.update_failure = None;
    drop(inner);
    let goal = target.clone();
    tokio::spawn(async move {
        let succeeded = child.wait().await.is_ok_and(|s| s.success());
        let mut inner = state.inner.lock().await;
        if inner.update_target.as_deref() == Some(&goal) {
            inner.update_target = None;
            if !succeeded { inner.update_failure = Some((goal, began)); }
        }
    });
    let mut response = result("applying", Some(&target), Some(&target), false, "Verifying and staging the update.");
    response["accepted"] = json!(true);
    (StatusCode::ACCEPTED, Json(response))
}

/// Restarted daemons must not accept writes before the helper has verified
/// the replacement (or restored the previous binary). A stale marker never
/// makes an independently started daemon permanently read-only.
pub(super) async fn restore_restart_gate(state: &BridgeState) {
    let Some(managed) = Managed::discover() else { return };
    let Some(marker) = managed.read_status().await else { return };
    if marker.phase != "restarting" || now_ms().saturating_sub(marker.at) > RESTART_TTL_MS { return; }
    state.inner.lock().await.update_target = Some(marker.target.clone());
    let state = state.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let active = managed.read_status().await.is_some_and(|next|
                next.phase == "restarting" && next.target == marker.target
                    && now_ms().saturating_sub(next.at) <= RESTART_TTL_MS);
            if !active {
                let mut inner = state.inner.lock().await;
                if inner.update_target.as_ref() == Some(&marker.target) { inner.update_target = None; }
                break;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_newer_stable_same_major_target_is_accepted() {
        assert!(update_allowed("10.4.0", "10.4.1"));
        for value in ["v10.4.1", "10.4.01", "10.4.1-beta", "10.4.1+build", "10.4.1/../", "11.0.0", "10.4.0", "10.3.9"] {
            assert!(!update_allowed("10.4.0", value), "{value}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn managed_helper_fixture_blocks_dispatch_and_unlocks_after_failure() {
        let root = std::env::temp_dir().join(format!("figma-update-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let _cleanup = Cleanup(root.clone());
        let script = root.join("fake-update.sh");
        std::fs::write(&script, "#!/bin/sh\ni=0; while [ ! -f \"$0.release\" ] && [ \"$i\" -lt 100 ]; do sleep 0.05; i=$((i+1)); done\nexit 1\n").unwrap();
        let [major, minor, patch] = version(CURRENT).unwrap();
        let target = format!("{major}.{minor}.{}", patch + 1);
        let managed = || Managed { node: "/bin/sh".into(), helper: script.clone(), root: root.clone() };
        let state = BridgeState::new(43210);
        *state.update_check.lock().await = Some((Instant::now(), result("available", Some(&target), None, false, "")));
        let active_tool = std::sync::Arc::new(tokio::sync::RwLock::new(()));
        state.inner.lock().await.doc_locks.insert("test".into(), active_tool.clone());
        let (busy, args) = apply_with(state.clone(), target.clone(), managed()).await;
        assert_eq!(busy, StatusCode::CONFLICT);
        assert_eq!(args["state"], "busy");
        assert!(state.inner.lock().await.update_target.is_none());
        drop(active_tool);
        let (accepted, args) = apply_with(state.clone(), target.clone(), managed()).await;
        assert_eq!(accepted, StatusCode::ACCEPTED);
        assert_eq!(args["accepted"], true);
        assert_eq!(state.send_operation("create", json!({}), None).await.unwrap_err(), UPDATE_BUSY);
        let (already, args) = apply_with(state.clone(), target.clone(), managed()).await;
        assert_eq!(already, StatusCode::CONFLICT);
        assert_eq!(args["state"], "applying");
        std::fs::write(root.join("fake-update.sh.release"), b"").unwrap();
        tokio::time::timeout(Duration::from_secs(7), async {
            loop {
                let inner = state.inner.lock().await;
                if inner.update_target.is_none() {
                    assert_eq!(inner.update_failure.as_ref().map(|(target, _)| target.as_str()), Some(target.as_str()));
                    break;
                }
                drop(inner);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.expect("failed helper releases gate");
    }

    #[test]
    fn public_release_discovery_validates_published_stable_tags_only() {
        let parse = |value: Value| published_stable_version(&serde_json::to_vec(&value).unwrap());
        assert_eq!(parse(json!({"tag_name":"v10.4.1","draft":false,"prerelease":false})).as_deref(), Some("10.4.1"));
        for value in [
            json!({"tag_name":"v10.4.1","draft":true,"prerelease":false}),
            json!({"tag_name":"v10.4.1","draft":false,"prerelease":true}),
            json!({"tag_name":"v10.4.1-beta","draft":false,"prerelease":false}),
            json!({"tag_name":"v10.4.1/path","draft":false,"prerelease":false}),
            json!({"tag_name":"10.4.1","draft":false,"prerelease":false}),
        ] { assert!(parse(value).is_none()); }
        assert!(published_stable_version(&vec![b' '; RELEASE_METADATA_LIMIT + 1]).is_none());
    }

    #[test]
    fn helper_check_does_not_offer_a_major_version_for_one_click() {
        let current = version(CURRENT).unwrap();
        let newer = format!("{}.0.0", current[0] + 1);
        let response = checked_status(Some(HelperCheck {
            current: CURRENT.into(), latest: Some(newer.clone()), available: true, requires_manual: false, reason: None,
        }));
        assert_eq!(response["state"], "manual");
        assert_eq!(response["latest"], newer);
        assert_eq!(response["requiresManual"], true);
    }
}
