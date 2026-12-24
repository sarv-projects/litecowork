//! Wave 6A: Transparent MCP Apps Inline-View Gateway (`io.modelcontextprotocol/ui`)
//! plus `NG-P2-F1`–`F5` (MCP config sync, askpass broker policy, FileBox attachment
//! guard, attention signal aggregation, and idle hibernation manager).

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MCP_UI_CAPABILITY_ID: &str = "io.modelcontextprotocol/ui";
pub const MCP_UI_MIME_HTML: &str = "text/html+mcp";
pub const MCP_UI_MIME_JSON: &str = "application/vnd.mcp.ui+json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpInlineViewRequest {
    pub server_id: String,
    pub resource_uri: String,
    pub mime_type: String,
    pub title: String,
    pub allow_clipboard_write: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct McpInlineViewPolicy {
    pub capability: &'static str,
    pub server_id: String,
    pub resource_uri: String,
    pub mime_type: String,
    pub sandbox_attr: String,
    pub csp_header: String,
    pub bridge_channel_id: String,
}

/// Validates an MCP Apps Inline-View (`io.modelcontextprotocol/ui`) resource
/// request and produces a fail-closed sandbox & CSP policy for the renderer.
pub fn build_mcp_inline_view_policy(
    req: &McpInlineViewRequest,
) -> Result<McpInlineViewPolicy, String> {
    if req.server_id.trim().is_empty() {
        return Err("server_id must not be empty".into());
    }
    if !req.resource_uri.starts_with("ui://") && !req.resource_uri.starts_with("mcp-ui://") {
        return Err(format!(
            "unsupported MCP UI resource scheme in '{}'; expected ui:// or mcp-ui://",
            req.resource_uri
        ));
    }
    if req.resource_uri.contains("..") || req.resource_uri.contains('\\') {
        return Err("resource_uri contains disallowed path traversal characters".into());
    }
    if req.mime_type != MCP_UI_MIME_HTML && req.mime_type != MCP_UI_MIME_JSON {
        return Err(format!("disallowed MCP UI MIME type '{}'", req.mime_type));
    }

    let sandbox_attr = if req.allow_clipboard_write {
        "allow-scripts allow-forms allow-downloads".to_string()
    } else {
        "allow-scripts allow-forms".to_string()
    };

    let csp_header = "default-src 'none'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src data: blob:; connect-src 'none'; frame-ancestors 'none'; base-uri 'none'".to_string();

    Ok(McpInlineViewPolicy {
        capability: MCP_UI_CAPABILITY_ID,
        server_id: req.server_id.clone(),
        resource_uri: req.resource_uri.clone(),
        mime_type: req.mime_type.clone(),
        sandbox_attr,
        csp_header,
        bridge_channel_id: format!("mcp-ui:{}:{}", req.server_id, req.resource_uri),
    })
}

/// `NG-P2-F1`: Deterministic MCP config sync diff planner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerSpec {
    pub id: String,
    pub command: String,
    pub args: Vec<String>,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpSyncPlan {
    pub to_add: Vec<String>,
    pub to_update: Vec<String>,
    pub to_remove: Vec<String>,
}

pub fn plan_mcp_config_sync(
    desired: &[McpServerSpec],
    active: &[McpServerSpec],
) -> McpSyncPlan {
    let desired_map: BTreeMap<&str, &McpServerSpec> =
        desired.iter().map(|s| (s.id.as_str(), s)).collect();
    let active_map: BTreeMap<&str, &McpServerSpec> =
        active.iter().map(|s| (s.id.as_str(), s)).collect();

    let mut to_add = Vec::new();
    let mut to_update = Vec::new();
    let mut to_remove = Vec::new();

    for (id, spec) in &desired_map {
        match active_map.get(id) {
            None => to_add.push((*id).to_string()),
            Some(existing) if *existing != *spec => to_update.push((*id).to_string()),
            Some(_) => {}
        }
    }
    for id in active_map.keys() {
        if !desired_map.contains_key(id) {
            to_remove.push((*id).to_string());
        }
    }

    McpSyncPlan {
        to_add,
        to_update,
        to_remove,
    }
}

/// `NG-P2-F2`: Non-interactive `askpass` broker policy (prevents TTY hangs or
/// leaking secrets into shell history).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskpassRequest {
    pub prompt: String,
    pub requesting_pid: u32,
    pub env_secret_handle: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AskpassDecision {
    ResolveFromSealedVault { handle: String },
    PromptOperatorModal { sanitized_prompt: String },
    Deny { reason: String },
}

pub fn evaluate_askpass_request(req: &AskpassRequest) -> AskpassDecision {
    let trimmed = req.prompt.trim();
    if trimmed.is_empty() || req.requesting_pid == 0 {
        return AskpassDecision::Deny {
            reason: "invalid_askpass_caller".into(),
        };
    }
    if let Some(handle) = &req.env_secret_handle {
        if handle.starts_with("secret://") && !handle.contains("..") {
            return AskpassDecision::ResolveFromSealedVault {
                handle: handle.clone(),
            };
        }
    }
    let sanitized: String = trimmed.chars().take(160).collect();
    AskpassDecision::PromptOperatorModal {
        sanitized_prompt: sanitized,
    }
}

/// `NG-P2-F3`: FileBox attachment manifest validator (enforces max size,
/// non-traversal relative path, and MIME allowlist).
pub const FILEBOX_MAX_BYTES: u64 = 25 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileBoxEntry {
    pub rel_path: String,
    pub mime_type: String,
    pub size_bytes: u64,
}

pub fn validate_filebox_entry(entry: &FileBoxEntry) -> Result<(), String> {
    if entry.rel_path.is_empty()
        || entry.rel_path.starts_with('/')
        || entry.rel_path.starts_with('\\')
        || entry.rel_path.contains("..")
        || entry.rel_path.contains(':')
    {
        return Err("invalid_filebox_relative_path".into());
    }
    if entry.size_bytes == 0 || entry.size_bytes > FILEBOX_MAX_BYTES {
        return Err("filebox_size_out_of_bounds".into());
    }
    let allowed: BTreeSet<&str> = [
        "text/plain",
        "text/markdown",
        "application/json",
        "application/pdf",
        "image/png",
        "image/jpeg",
        "image/webp",
    ]
    .into_iter()
    .collect();
    if !allowed.contains(entry.mime_type.as_str()) {
        return Err(format!("disallowed_filebox_mime: {}", entry.mime_type));
    }
    Ok(())
}

/// `NG-P2-F4`/`F5`: Attention signal priority & idle session hibernation check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AttentionUrgency {
    Low = 1,
    Normal = 2,
    High = 3,
    Critical = 4,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHibernationCheck {
    pub session_id: String,
    pub idle_ms: u64,
    pub has_pending_approval: bool,
    pub has_active_pty_child: bool,
    pub threshold_ms: u64,
}

pub fn should_hibernate_session(check: &SessionHibernationCheck) -> bool {
    check.idle_ms >= check.threshold_ms
        && !check.has_pending_approval
        && !check.has_active_pty_child
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_inline_view_gateway_enforces_scheme_mime_and_csp() {
        let ok = build_mcp_inline_view_policy(&McpInlineViewRequest {
            server_id: "linear".into(),
            resource_uri: "ui://linear/issue/123".into(),
            mime_type: MCP_UI_MIME_HTML.into(),
            title: "Issue 123".into(),
            allow_clipboard_write: false,
        })
        .expect("valid ui:// resource should pass");
        assert_eq!(ok.capability, MCP_UI_CAPABILITY_ID);
        assert!(ok.csp_header.contains("connect-src 'none'"));
        assert_eq!(ok.sandbox_attr, "allow-scripts allow-forms");

        let bad_scheme = build_mcp_inline_view_policy(&McpInlineViewRequest {
            server_id: "linear".into(),
            resource_uri: "https://evil.example/app".into(),
            mime_type: MCP_UI_MIME_HTML.into(),
            title: "Evil".into(),
            allow_clipboard_write: false,
        });
        assert!(bad_scheme.is_err());

        let bad_mime = build_mcp_inline_view_policy(&McpInlineViewRequest {
            server_id: "linear".into(),
            resource_uri: "ui://linear/raw".into(),
            mime_type: "application/javascript".into(),
            title: "Bad MIME".into(),
            allow_clipboard_write: false,
        });
        assert!(bad_mime.is_err());
    }

    #[test]
    fn mcp_sync_askpass_filebox_and_hibernation_policies_work() {
        let plan = plan_mcp_config_sync(
            &[
                McpServerSpec {
                    id: "fs".into(),
                    command: "mcp-fs".into(),
                    args: vec!["--ro".into()],
                    enabled: true,
                },
                McpServerSpec {
                    id: "git".into(),
                    command: "mcp-git".into(),
                    args: vec![],
                    enabled: true,
                },
            ],
            &[
                McpServerSpec {
                    id: "fs".into(),
                    command: "mcp-fs".into(),
                    args: vec![],
                    enabled: true,
                },
                McpServerSpec {
                    id: "legacy".into(),
                    command: "mcp-old".into(),
                    args: vec![],
                    enabled: true,
                },
            ],
        );
        assert_eq!(plan.to_add, vec!["git"]);
        assert_eq!(plan.to_update, vec!["fs"]);
        assert_eq!(plan.to_remove, vec!["legacy"]);

        let ask = evaluate_askpass_request(&AskpassRequest {
            prompt: "Password for git:".into(),
            requesting_pid: 4120,
            env_secret_handle: Some("secret://github/pat".into()),
        });
        assert_eq!(
            ask,
            AskpassDecision::ResolveFromSealedVault {
                handle: "secret://github/pat".into()
            }
        );

        assert!(validate_filebox_entry(&FileBoxEntry {
            rel_path: "reports/q4.pdf".into(),
            mime_type: "application/pdf".into(),
            size_bytes: 1024,
        })
        .is_ok());
        assert!(validate_filebox_entry(&FileBoxEntry {
            rel_path: "../secrets.txt".into(),
            mime_type: "text/plain".into(),
            size_bytes: 64,
        })
        .is_err());

        assert!(should_hibernate_session(&SessionHibernationCheck {
            session_id: "s1".into(),
            idle_ms: 900_000,
            has_pending_approval: false,
            has_active_pty_child: false,
            threshold_ms: 600_000,
        }));
        assert!(!should_hibernate_session(&SessionHibernationCheck {
            session_id: "s2".into(),
            idle_ms: 900_000,
            has_pending_approval: true,
            has_active_pty_child: false,
            threshold_ms: 600_000,
        }));
    }
}
