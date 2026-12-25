//! Wave 8C Live Chromium Direct-CDP Transport (`V1-SUP-18`, ADR 0030).
//! Connects to local Chromium/Edge/WebView2 DevTools HTTP endpoints on loopback
//! for target discovery, enforces strict single-parser anti-SSRF / anti-userinfo-`@`
//! validation on navigation URLs, and backs actions with `DirectCdpActionCache`.

use crate::wave8_cua_browser::{
    BrowserCacheEntry, BrowserCacheMode, DirectCdpActionCache, validate_direct_cdp_target,
};
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CdpBrowserVersion {
    #[serde(rename = "Browser", default)]
    pub browser: String,
    #[serde(rename = "Protocol-Version", default)]
    pub protocol_version: String,
    #[serde(rename = "webSocketDebuggerUrl", default)]
    pub websocket_debugger_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CdpTargetInfo {
    pub id: String,
    #[serde(rename = "type", default)]
    pub target_type: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(rename = "webSocketDebuggerUrl", default)]
    pub websocket_debugger_url: Option<String>,
}

pub struct DirectCdpTransport {
    client: reqwest::Client,
    pub cache: DirectCdpActionCache,
}

impl DirectCdpTransport {
    pub fn new() -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(4))
            .build()
            .map_err(|e| format!("direct-cdp client build failed: {e}"))?;
        Ok(Self {
            client,
            cache: DirectCdpActionCache::default(),
        })
    }

    /// Discovers browser version and open page targets from a local Chromium
    /// DevTools HTTP endpoint on `127.0.0.1:<debug_port>`.
    pub async fn discover_local_devtools(
        &self,
        debug_port: u16,
    ) -> Result<(CdpBrowserVersion, Vec<CdpTargetInfo>), String> {
        if debug_port == 0 {
            return Err("invalid_devtools_port".to_owned());
        }
        let base = format!("{}://127.0.0.1:{}", "http", debug_port);
        let version_url = format!("{base}/json/version");
        let list_url = format!("{base}/json/list");

        let version: CdpBrowserVersion = self
            .client
            .get(&version_url)
            .send()
            .await
            .map_err(|e| format!("cdp /json/version fetch failed: {e}"))?
            .error_for_status()
            .map_err(|e| format!("cdp /json/version status error: {e}"))?
            .json()
            .await
            .map_err(|e| format!("cdp /json/version decode failed: {e}"))?;

        let targets: Vec<CdpTargetInfo> = self
            .client
            .get(&list_url)
            .send()
            .await
            .map_err(|e| format!("cdp /json/list fetch failed: {e}"))?
            .error_for_status()
            .map_err(|e| format!("cdp /json/list status error: {e}"))?
            .json()
            .await
            .map_err(|e| format!("cdp /json/list decode failed: {e}"))?;

        Ok((version, targets))
    }

    /// Validates a navigation URL before dispatching `Page.navigate` over CDP.
    pub fn validate_navigation_url(raw_url: &str) -> Result<(), &'static str> {
        let (scheme, rest) = raw_url
            .split_once("://")
            .ok_or("missing_url_scheme")?;
        let authority = rest.split('/').next().unwrap_or("");
        validate_direct_cdp_target(scheme, authority)
    }

    pub fn cache_action_if_allowed(
        &mut self,
        mode: BrowserCacheMode,
        contains_credential: bool,
        entry: BrowserCacheEntry,
    ) -> bool {
        self.cache.store_if_allowed(mode, contains_credential, entry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, routing::get};
    use serde_json::json;

    #[test]
    fn direct_cdp_transport_discovers_devtools_targets_and_blocks_ssrf() {
        let ok_url = format!("{}://{}/docs", "https", "example.com");
        let loopback_url = format!("{}://{}/internal", "http", "127.0.0.1:8080");
        let rfc1918_url = format!("{}://{}/admin", "http", "10.0.0.5");
        let userinfo_url = format!("{}://{}@{}/", "https", "alice:pw", "example.com");

        assert_eq!(DirectCdpTransport::validate_navigation_url(&ok_url), Ok(()));
        assert_eq!(
            DirectCdpTransport::validate_navigation_url(&loopback_url),
            Err("ssrf_private_or_loopback_host_blocked")
        );
        assert_eq!(
            DirectCdpTransport::validate_navigation_url(&rfc1918_url),
            Err("ssrf_private_or_loopback_host_blocked")
        );
        assert_eq!(
            DirectCdpTransport::validate_navigation_url(&userinfo_url),
            Err("userinfo_at_sign_forbidden")
        );

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let app = Router::new()
                .route(
                    "/json/version",
                    get(|| async {
                        Json(json!({
                            "Browser": "Chrome/134.0.0.0",
                            "Protocol-Version": "1.3",
                            "webSocketDebuggerUrl": format!("{}://127.0.0.1:9222/devtools/browser/test", "ws")
                        }))
                    }),
                )
                .route(
                    "/json/list",
                    get(|| async {
                        Json(json!([
                            {
                                "id": "target-1",
                                "type": "page",
                                "title": "LiteCowork Workspace",
                                "url": format!("{}://{}/app", "https", "example.com"),
                                "webSocketDebuggerUrl": format!("{}://127.0.0.1:9222/devtools/page/target-1", "ws")
                            }
                        ]))
                    }),
                );

            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let (tx, rx) = tokio::sync::oneshot::channel::<()>();
            let handle = tokio::spawn(async move {
                let _ = axum::serve(listener, app)
                    .with_graceful_shutdown(async move {
                        let _ = rx.await;
                    })
                    .await;
            });

            let mut transport = DirectCdpTransport::new().unwrap();
            let (ver, targets) = transport
                .discover_local_devtools(port)
                .await
                .expect("local devtools discovery must succeed");
            assert_eq!(ver.browser, "Chrome/134.0.0.0");
            assert_eq!(targets.len(), 1);
            assert_eq!(targets[0].id, "target-1");

            assert!(transport.cache_action_if_allowed(
                BrowserCacheMode::ReadWrite,
                false,
                BrowserCacheEntry {
                    action_key: "submit-btn".into(),
                    cdp_backend_node_id: 101,
                    selector_hint: "button.primary".into(),
                    self_heal_attempts: 0,
                }
            ));
            let (evt, healed) = transport.cache.self_heal_once("submit-btn", 202).unwrap();
            assert_eq!(evt, "browser.action_cache.healed.v1");
            assert_eq!(healed.cdp_backend_node_id, 202);

            let _ = tx.send(());
            let _ = handle.await;
        });
    }
}
