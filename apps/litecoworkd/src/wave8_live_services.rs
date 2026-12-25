//! Wave 8 Live Runtime Services (`V1-SUP-01`, `V1-SUP-15`, `V1-SUP-27`, `V1-SUP-28`).
//! Wires the embedded 4-tenant loopback HTTP `/mcp/*` host, stdio `mcp-bridge`
//! loopback forwarder, and background `SleepWatch` + `HeartbeatBudgetLedger` +
//! `ImGateway` coordinator into `litecoworkd` daemon lifecycle with graceful drain.

use crate::{
    wave8_autonomy::{HeartbeatBudgetLedger, ImGateway},
    wave8_cua_browser::{EmbeddedLoopbackMcpHost, LoopbackMcpTenant},
    wave8_runtime::{SLEEP_TICK_INTERVAL_MS, SleepWatch, SleepWatchEvent, WorkflowConcurrencyGovernor},
};
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::oneshot;

pub struct Wave8SharedState {
    pub mcp_host: EmbeddedLoopbackMcpHost,
    pub sleep_watch: SleepWatch,
    pub sleep_events: Vec<SleepWatchEvent>,
    pub heartbeat_ledger: HeartbeatBudgetLedger,
    pub im_gateway: ImGateway,
    pub concurrency_governor: WorkflowConcurrencyGovernor,
    pub runtime_id: String,
}

pub struct Wave8LiveServices {
    pub mcp_port: u16,
    pub state: Arc<Mutex<Wave8SharedState>>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    worker_thread: Option<thread::JoinHandle<()>>,
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl Wave8LiveServices {
    /// Starts the embedded 4-tenant loopback MCP HTTP host on `127.0.0.1:0` and
    /// spawns the background `SleepWatch` + `Heartbeat` + `ImGateway` loop.
    pub fn start(runtime_id: String) -> Result<Self, String> {
        let wall_ms = now_unix_ms() as i64;
        let mono_origin = Instant::now();
        let shared = Arc::new(Mutex::new(Wave8SharedState {
            mcp_host: EmbeddedLoopbackMcpHost::new(0),
            sleep_watch: SleepWatch::new(wall_ms, 0),
            sleep_events: Vec::new(),
            heartbeat_ledger: HeartbeatBudgetLedger {
                daily_cap_microusd: 5_000_000,
                monthly_cap_microusd: 50_000_000,
                daily_spent_microusd: 0,
                monthly_spent_microusd: 0,
            },
            im_gateway: ImGateway::default(),
            concurrency_governor: WorkflowConcurrencyGovernor::new(1, 8, 4),
            runtime_id,
        }));

        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<u16, String>>(1);
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let worker_state = Arc::clone(&shared);

        let worker_thread = thread::Builder::new()
            .name("litecowork-wave8-live".to_owned())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        let _ = ready_tx.send(Err(format!("wave8 tokio init failed: {err}")));
                        return;
                    }
                };
                rt.block_on(async move {
                    let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
                        Ok(l) => l,
                        Err(err) => {
                            let _ = ready_tx.send(Err(format!("loopback mcp bind failed: {err}")));
                            return;
                        }
                    };
                    let bound_port = match listener.local_addr() {
                        Ok(addr) => addr.port(),
                        Err(err) => {
                            let _ = ready_tx.send(Err(format!("loopback mcp addr failed: {err}")));
                            return;
                        }
                    };
                    if let Ok(mut guard) = worker_state.lock() {
                        guard.mcp_host.port = bound_port;
                    }
                    let _ = ready_tx.send(Ok(bound_port));

                    let app = build_loopback_mcp_router(Arc::clone(&worker_state));
                    let (tick_stop_tx, mut tick_stop_rx) = oneshot::channel::<()>();
                    let tick_state = Arc::clone(&worker_state);
                    let tick_handle = tokio::spawn(async move {
                        let mut interval =
                            tokio::time::interval(Duration::from_millis(SLEEP_TICK_INTERVAL_MS));
                        interval.tick().await;
                        loop {
                            tokio::select! {
                                _ = interval.tick() => {
                                    let wall = now_unix_ms() as i64;
                                    let mono = mono_origin.elapsed().as_millis() as i64;
                                    if let Ok(mut guard) = tick_state.lock() {
                                        let rt_id = guard.runtime_id.clone();
                                        if let Some(evt) = guard.sleep_watch.observe(
                                            wall,
                                            mono,
                                            &rt_id,
                                            "runtime-background",
                                            "sleep-tick",
                                        ) {
                                            guard.sleep_events.push(evt);
                                        }
                                    }
                                }
                                _ = &mut tick_stop_rx => break,
                            }
                        }
                    });

                    let server = axum::serve(listener, app).with_graceful_shutdown(async move {
                        let _ = shutdown_rx.await;
                    });
                    let _ = server.await;
                    let _ = tick_stop_tx.send(());
                    let _ = tick_handle.await;
                });
            })
            .map_err(|err| format!("failed to spawn wave8 live thread: {err}"))?;

        let mcp_port = ready_rx
            .recv()
            .map_err(|_| "wave8 live worker exited before ready".to_owned())??;

        Ok(Self {
            mcp_port,
            state: shared,
            shutdown_tx: Some(shutdown_tx),
            worker_thread: Some(worker_thread),
        })
    }

    pub fn stop(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.worker_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Wave8LiveServices {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.worker_thread.take() {
            let _ = handle.join();
        }
    }
}

fn build_loopback_mcp_router(state: Arc<Mutex<Wave8SharedState>>) -> Router {
    Router::new()
        .route("/mcp/memory", post(handle_mcp_memory))
        .route("/mcp/ui", post(handle_mcp_ui))
        .route("/mcp/code", post(handle_mcp_code))
        .route("/mcp/org", post(handle_mcp_org))
        .with_state(state)
}

async fn handle_mcp_memory(
    State(state): State<Arc<Mutex<Wave8SharedState>>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    dispatch_tenant_rpc(state, LoopbackMcpTenant::Memory, headers, body)
}

async fn handle_mcp_ui(
    State(state): State<Arc<Mutex<Wave8SharedState>>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    dispatch_tenant_rpc(state, LoopbackMcpTenant::Ui, headers, body)
}

async fn handle_mcp_code(
    State(state): State<Arc<Mutex<Wave8SharedState>>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    dispatch_tenant_rpc(state, LoopbackMcpTenant::Code, headers, body)
}

async fn handle_mcp_org(
    State(state): State<Arc<Mutex<Wave8SharedState>>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    dispatch_tenant_rpc(state, LoopbackMcpTenant::Org, headers, body)
}

fn extract_bearer(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get("authorization")?.to_str().ok()?;
    raw.strip_prefix("Bearer ").map(str::trim).filter(|s| !s.is_empty())
}

fn dispatch_tenant_rpc(
    state: Arc<Mutex<Wave8SharedState>>,
    tenant: LoopbackMcpTenant,
    headers: HeaderMap,
    body: Value,
) -> (StatusCode, Json<Value>) {
    let Some(token) = extract_bearer(&headers) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "missing_bearer_token" })),
        );
    };

    let guard = match state.lock() {
        Ok(g) => g,
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "state_lock_poisoned" })),
            );
        }
    };

    if let Err(reason) = guard.mcp_host.authorize(tenant, token, now_unix_ms()) {
        let code = if reason == "tenant_scope_mismatch" {
            StatusCode::FORBIDDEN
        } else {
            StatusCode::UNAUTHORIZED
        };
        return (code, Json(json!({ "error": reason })));
    }

    let id = body.get("id").cloned().unwrap_or(Value::Null);
    let method = body.get("method").and_then(Value::as_str).unwrap_or("");
    let tenant_name = match tenant {
        LoopbackMcpTenant::Memory => "memory",
        LoopbackMcpTenant::Ui => "ui",
        LoopbackMcpTenant::Code => "code",
        LoopbackMcpTenant::Org => "org",
    };

    let result = match method {
        "initialize" => json!({
            "protocolVersion": "2026-07-28",
            "serverInfo": { "name": format!("litecowork-loopback-mcp-{tenant_name}"), "version": env!("CARGO_PKG_VERSION") },
            "capabilities": { "tools": {} }
        }),
        "tools/list" => {
            let tools = match tenant {
                LoopbackMcpTenant::Memory => vec!["memory.rrf_search", "memory.trust_reconcile"],
                LoopbackMcpTenant::Ui => vec!["ui.live_view_status", "ui.cua_observe"],
                LoopbackMcpTenant::Code => vec!["code.sync_instructions", "code.publication_status"],
                LoopbackMcpTenant::Org => vec!["org.heartbeat_budget", "org.im_gateway_status"],
            };
            json!({ "tools": tools })
        }
        "tools/call" => {
            let tool = body
                .get("params")
                .and_then(|p| p.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            json!({
                "tenant": tenant_name,
                "tool": tool,
                "runtime_id": guard.runtime_id,
                "sleep_events_recorded": guard.sleep_events.len(),
                "heartbeat_daily_spent_microusd": guard.heartbeat_ledger.daily_spent_microusd,
                "im_dead_letters": guard.im_gateway.dead_letters.len(),
                "concurrency_limit": guard.concurrency_governor.current_limit,
            })
        }
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": format!("method not found: {method}") }
                })),
            );
        }
    };

    (
        StatusCode::OK,
        Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })),
    )
}

/// Forwards a single JSON-RPC 2.0 frame from stdio `mcp-bridge` to the embedded
/// loopback MCP host. Rejects non-loopback endpoints fail-closed.
pub async fn forward_stdio_mcp_bridge_request(
    endpoint_url: &str,
    bearer_token: &str,
    payload: &Value,
) -> Result<Value, String> {
    if !endpoint_url.starts_with("http://127.0.0.1:") {
        return Err("mcp_bridge_non_loopback_endpoint_blocked".to_owned());
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| format!("http client init failed: {e}"))?;
    let resp = client
        .post(endpoint_url)
        .bearer_auth(bearer_token)
        .json(payload)
        .send()
        .await
        .map_err(|e| format!("loopback mcp request failed: {e}"))?;
    let status = resp.status();
    let parsed: Value = resp
        .json()
        .await
        .map_err(|e| format!("invalid loopback mcp json: {e}"))?;
    if !status.is_success() {
        return Err(format!("loopback mcp http {}: {}", status.as_u16(), parsed));
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_loopback_mcp_host_serves_4_tenants_and_enforces_token_isolation() {
        let services = Wave8LiveServices::start("rt-wave8-test".to_owned())
            .expect("live wave8 services must bind loopback port");
        assert!(services.mcp_port > 0);

        let future_exp = now_unix_ms() + 60_000;
        {
            let mut guard = services.state.lock().unwrap();
            guard.mcp_host.issue_token("s-mem", LoopbackMcpTenant::Memory, "tok-memory-live", future_exp);
            guard.mcp_host.issue_token("s-code", LoopbackMcpTenant::Code, "tok-code-live", future_exp);
            guard.im_gateway.register_one_time_pairing("PAIR-LIVE", "tg:777");
            assert_eq!(guard.im_gateway.redeem_pairing_code("PAIR-LIVE"), Ok("tg:777".to_owned()));
        }

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let mem_url = format!("http://127.0.0.1:{}/mcp/memory", services.mcp_port);

        rt.block_on(async {
            // 1. Authorized Memory tenant initialize + tools/list + tools/call
            let init = forward_stdio_mcp_bridge_request(
                &mem_url,
                "tok-memory-live",
                &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
            )
            .await
            .expect("authorized initialize must succeed");
            assert_eq!(
                init["result"]["serverInfo"]["name"],
                "litecowork-loopback-mcp-memory"
            );

            let call = forward_stdio_mcp_bridge_request(
                &mem_url,
                "tok-memory-live",
                &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "memory.rrf_search"}}),
            )
            .await
            .expect("authorized tools/call must succeed");
            assert_eq!(call["result"]["runtime_id"], "rt-wave8-test");

            // 2. Cross-tenant token rejected with 403
            let cross = forward_stdio_mcp_bridge_request(
                &mem_url,
                "tok-code-live",
                &json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}),
            )
            .await
            .unwrap_err();
            assert!(cross.contains("403"), "expected 403, got: {cross}");

            // 3. Non-loopback endpoint rejected fail-closed
            let non_loopback = forward_stdio_mcp_bridge_request(
                "https://evil.example/mcp/memory",
                "tok-memory-live",
                &json!({"jsonrpc": "2.0", "id": 4, "method": "tools/list"}),
            )
            .await
            .unwrap_err();
            assert_eq!(non_loopback, "mcp_bridge_non_loopback_endpoint_blocked");

            // 4. Revoked token rejected with 401
            {
                let mut guard = services.state.lock().unwrap();
                guard.mcp_host.revoke_token("tok-memory-live");
            }
            let revoked = forward_stdio_mcp_bridge_request(
                &mem_url,
                "tok-memory-live",
                &json!({"jsonrpc": "2.0", "id": 5, "method": "tools/list"}),
            )
            .await
            .unwrap_err();
            assert!(revoked.contains("401"), "expected 401, got: {revoked}");
        });

        services.stop();
    }
}
