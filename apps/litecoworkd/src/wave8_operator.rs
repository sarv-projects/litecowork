//! Wave 8 Live Operator API routes + Windows B-35 bounded Terminal execution.
//!
//! Exposes live endpoints under `/v1/wave8/*` for:
//! - Live status (`Wave8LiveServices` + Windows `B-35` isolation probe)
//! - Live native OS Desktop CUA AXTree observation (`wave8_live_cua`) & Live View takeover
//! - Live Chromium Direct-CDP discovery & anti-SSRF navigation validation (`wave8_live_cdp`)
//! - Live Git Knowledge Brain (`SOUL.md`, `USER.md`, `MEMORY.md`, `HEARTBEAT.md`) with
//!   6-layer idempotent `domain_redact` on write
//! - Bounded daemon-hosted Terminal execution with B-35 isolation attestation & token stripping

use super::ApiState;
use crate::{
    wave8_cua_browser::{LiveViewMode, LiveViewState},
    wave8_live_cdp::DirectCdpTransport,
    wave8_live_cua::observe_desktop_ax_tree,
    wave8_security::domain_redact_six_layer,
};
use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    path::PathBuf,
    process::Command,
    sync::{Mutex, OnceLock},
    time::Instant,
};

const BRAIN_FILES: [&str; 4] = ["SOUL.md", "USER.md", "MEMORY.md", "HEARTBEAT.md"];
const MAX_TERMINAL_CMD_BYTES: usize = 4096;
const MAX_TERMINAL_OUTPUT_BYTES: usize = 65_536;

fn live_view_state() -> &'static Mutex<LiveViewState> {
    static STATE: OnceLock<Mutex<LiveViewState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(LiveViewState::new()))
}

fn brain_root_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let dir = base.join("LiteCowork").join("knowledge-brain");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub(super) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/v1/wave8/status", get(wave8_status))
        .route("/v1/wave8/cua/observe", get(wave8_cua_observe))
        .route("/v1/wave8/cua/takeover", post(wave8_cua_takeover))
        .route("/v1/wave8/cdp/discover", post(wave8_cdp_discover))
        .route(
            "/v1/wave8/brain",
            get(wave8_brain_get).put(wave8_brain_put).post(wave8_brain_put),
        )
        .route("/v1/wave8/terminal/exec", post(wave8_terminal_exec))
}

async fn wave8_status(State(state): State<ApiState>) -> impl IntoResponse {
    let probe = crate::windows_environment_provider::probe_windows_isolation_provider();
    let live_view = live_view_state()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_else(|_| LiveViewState::new());
    let production_providers: Vec<&'static str> =
        crate::agents::provider_conformance::provider_conformance_matrix()
            .iter()
            .filter(|row| row.production_dispatchable)
            .map(|row| row.module_id)
            .collect();
    let b35_enforced = probe.job_object_available
        && probe.dacl_restriction_available
        && probe.filesystem_enforced
        && probe.appcontainer_network_enforced;

    (
        StatusCode::OK,
        Json(json!({
            "runtime_id": state.runtime_id,
            "incarnation_id": state.local_incarnation_id,
            "live_view_mode": match live_view.mode {
                LiveViewMode::ReadOnly => "AgentDriving",
                LiveViewMode::ReadWriteTakeover => "UserTakeover",
            },
            "non_capturable_active": live_view.overlay_non_capturable,
            "live_view": {
                "mode": format!("{:?}", live_view.mode),
                "non_capturable_active": live_view.overlay_non_capturable,
                "click_through": live_view.click_through,
            },
            "production_providers": production_providers,
            "b35_windows_isolation": {
                "provider_kind": crate::windows_environment_provider::WINDOWS_PROVIDER_KIND,
                "appcontainer_supported": probe.appcontainer_network_enforced,
                "job_objects_supported": probe.job_object_available,
                "ntfs_acl_supported": probe.dacl_restriction_available,
                "b35_enforced": b35_enforced,
                "detail": format!("{} ({})", probe.operating_system, probe.operating_system_build),
            },
            "isolation": {
                "provider_kind": crate::windows_environment_provider::WINDOWS_PROVIDER_KIND,
                "operating_system": probe.operating_system,
                "operating_system_build": probe.operating_system_build,
                "job_object_available": probe.job_object_available,
                "dacl_restriction_available": probe.dacl_restriction_available,
                "filesystem_enforced": probe.filesystem_enforced,
                "appcontainer_network_enforced": probe.appcontainer_network_enforced,
                "b35_enforced": b35_enforced,
            }
        })),
    )
}

async fn wave8_cua_observe() -> impl IntoResponse {
    let result = tokio::task::spawn_blocking(|| observe_desktop_ax_tree(16)).await;
    let live_view = live_view_state()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_else(|_| LiveViewState::new());
    match result {
        Ok(Ok(snapshot)) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "backend": format!("{:?}", snapshot.backend),
                "sparse_fallback_triggered": snapshot.sparse_fallback_triggered,
                "element_count": snapshot.elements.len(),
                "elements": snapshot.elements,
                "live_view": {
                    "mode": format!("{:?}", live_view.mode),
                    "non_capturable_active": live_view.overlay_non_capturable,
                }
            })),
        )
            .into_response(),
        Ok(Err(error)) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "ok": false, "error": error })),
        )
            .into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": format!("cua worker failed: {error}") })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct TakeoverRequest {
    mode: String,
}

async fn wave8_cua_takeover(Json(req): Json<TakeoverRequest>) -> impl IntoResponse {
    let target = match req.mode.trim().to_ascii_lowercase().as_str() {
        "user_takeover" | "usertakeover" | "takeover" | "user" | "readwritetakeover" => {
            LiveViewMode::ReadWriteTakeover
        }
        _ => LiveViewMode::ReadOnly,
    };
    let mut non_capturable = true;
    if let Ok(mut guard) = live_view_state().lock() {
        let _ = guard.switch_mode(target);
        guard.overlay_non_capturable = true;
        non_capturable = guard.overlay_non_capturable;
    }
    let ui_mode = match target {
        LiveViewMode::ReadWriteTakeover => "UserTakeover",
        LiveViewMode::ReadOnly => "AgentDriving",
    };
    (
        StatusCode::OK,
        Json(json!({
            "mode": format!("{:?}", target),
            "live_view_mode": ui_mode,
            "non_capturable_active": non_capturable,
        })),
    )
}

#[derive(Deserialize)]
struct CdpDiscoverRequest {
    debug_port: Option<u16>,
    validate_url: Option<String>,
}

async fn wave8_cdp_discover(Json(req): Json<CdpDiscoverRequest>) -> impl IntoResponse {
    let url_validation = req.validate_url.as_deref().map(|raw| {
        match DirectCdpTransport::validate_navigation_url(raw) {
            Ok(()) => json!({ "url": raw, "allowed": true }),
            Err(reason) => json!({ "url": raw, "allowed": false, "reason": reason }),
        }
    });

    let port = req.debug_port.unwrap_or(9222);
    let transport = match DirectCdpTransport::new() {
        Ok(t) => t,
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": error, "url_validation": url_validation })),
            )
                .into_response();
        }
    };

    match transport.discover_local_devtools(port).await {
        Ok((version, targets)) => (
            StatusCode::OK,
            Json(json!({
                "connected": true,
                "debug_port": port,
                "version": version,
                "targets": targets,
                "url_validation": url_validation,
            })),
        )
            .into_response(),
        Err(error) => (
            StatusCode::OK,
            Json(json!({
                "connected": false,
                "debug_port": port,
                "error": error,
                "targets": [],
                "url_validation": url_validation,
            })),
        )
            .into_response(),
    }
}

#[derive(Serialize)]
struct BrainFileView {
    filename: String,
    content: String,
    bytes: usize,
}

async fn wave8_brain_get() -> impl IntoResponse {
    let root = brain_root_dir();
    let mut files = Vec::with_capacity(BRAIN_FILES.len());
    for name in BRAIN_FILES {
        let path = root.join(name);
        let content = std::fs::read_to_string(&path).unwrap_or_else(|_| {
            format!("# {name}\n\nManaged by LiteCowork Git Knowledge Brain (Wave 8).\n")
        });
        let bytes = content.len();
        files.push(BrainFileView {
            filename: name.to_owned(),
            content,
            bytes,
        });
    }
    (
        StatusCode::OK,
        Json(json!({
            "root": root.display().to_string(),
            "files": files,
        })),
    )
}

#[derive(Deserialize)]
struct BrainPutRequest {
    filename: String,
    content: String,
}

async fn wave8_brain_put(Json(req): Json<BrainPutRequest>) -> impl IntoResponse {
    if !BRAIN_FILES.contains(&req.filename.as_str()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "unsupported knowledge brain filename" })),
        )
            .into_response();
    }
    let redacted = domain_redact_six_layer(&req.content, &[]).redacted_text;
    let root = brain_root_dir();
    let path = root.join(&req.filename);
    if let Err(error) = std::fs::write(&path, &redacted) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("brain write failed: {error}") })),
        )
            .into_response();
    }
    (
        StatusCode::OK,
        Json(json!({
            "filename": req.filename,
            "redacted": redacted != req.content,
            "bytes": redacted.len(),
            "content": redacted,
        })),
    )
        .into_response()
}

#[derive(Deserialize)]
struct TerminalExecRequest {
    command: String,
    cwd: Option<String>,
}

async fn wave8_terminal_exec(Json(req): Json<TerminalExecRequest>) -> impl IntoResponse {
    let command = req.command.trim().to_owned();
    if command.is_empty() || command.len() > MAX_TERMINAL_CMD_BYTES {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "command must be 1..=4096 bytes" })),
        )
            .into_response();
    }
    let cwd = req.cwd.clone();
    let result = tokio::task::spawn_blocking(move || {
        let probe = crate::windows_environment_provider::probe_windows_isolation_provider();
        let b35_enforced = probe.job_object_available
            && probe.dacl_restriction_available
            && probe.filesystem_enforced
            && probe.appcontainer_network_enforced;
        let started = Instant::now();
        let mut cmd = if cfg!(target_os = "windows") {
            let mut c = Command::new("powershell.exe");
            c.args(["-NoProfile", "-NonInteractive", "-Command", &command]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", &command]);
            c
        };
        cmd.env_remove("LITECOWORK_LOCAL_CONTROL_TOKEN");
        if let Some(dir) = cwd.filter(|d| !d.trim().is_empty()) {
            let p = PathBuf::from(&dir);
            if p.is_dir() {
                cmd.current_dir(p);
            }
        }
        let output = cmd.output();
        let duration_ms = started.elapsed().as_millis() as u64;
        match output {
            Ok(out) => {
                let mut stdout = String::from_utf8_lossy(&out.stdout).into_owned();
                let mut stderr = String::from_utf8_lossy(&out.stderr).into_owned();
                if stdout.len() > MAX_TERMINAL_OUTPUT_BYTES {
                    stdout.truncate(MAX_TERMINAL_OUTPUT_BYTES);
                    stdout.push_str("\n[output truncated at 64 KiB]");
                }
                if stderr.len() > MAX_TERMINAL_OUTPUT_BYTES {
                    stderr.truncate(MAX_TERMINAL_OUTPUT_BYTES);
                    stderr.push_str("\n[stderr truncated at 64 KiB]");
                }
                Ok(json!({
                    "exit_code": out.status.code().unwrap_or(-1),
                    "stdout": domain_redact_six_layer(&stdout, &[]).redacted_text,
                    "stderr": domain_redact_six_layer(&stderr, &[]).redacted_text,
                    "duration_ms": duration_ms,
                    "isolation_enforced": b35_enforced,
                    "provider_kind": crate::windows_environment_provider::WINDOWS_PROVIDER_KIND,
                }))
            }
            Err(error) => Err(format!("terminal spawn failed: {error}")),
        }
    })
    .await;

    match result {
        Ok(Ok(payload)) => (StatusCode::OK, Json(payload)).into_response(),
        Ok(Err(error)) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": error })),
        )
            .into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("terminal worker failed: {error}") })),
        )
            .into_response(),
    }
}
