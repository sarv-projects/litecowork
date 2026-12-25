//! Wave 8C (`V1-SUP-15`..`V1-SUP-20`, `E2E-19`, `E2E-20`): Unified Cross-Platform
//! CUA, Embedded 4-Tenant Loopback MCP Host, Direct-CDP Browser Engine, Live View
//! Takeover, and `CLAUDE.md` <-> `AGENTS.md` Instruction Sync (ADRs 0027 & 0030).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const SLIM_CUA_TOOL_COUNT: usize = 14;
pub const CUA_BATCH_HALT_ERROR: &str =
    "Not executed: an earlier computer action in this turn failed.";

// ---------------------------------------------------------------------------
// V1-SUP-15: Embedded 4-Tenant Loopback MCP Host & Stdio `mcp-bridge` (ADR 0027)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum LoopbackMcpTenant {
    Memory,
    Ui,
    Code,
    Org,
}

impl LoopbackMcpTenant {
    pub fn path(self) -> &'static str {
        match self {
            Self::Memory => "/mcp/memory",
            Self::Ui => "/mcp/ui",
            Self::Code => "/mcp/code",
            Self::Org => "/mcp/org",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopbackMcpToken {
    pub session_id: String,
    pub tenant: LoopbackMcpTenant,
    pub bearer_token: String,
    pub expires_at_ms: u64,
    pub revoked: bool,
}

#[derive(Debug, Default)]
pub struct EmbeddedLoopbackMcpHost {
    pub port: u16,
    tokens: BTreeMap<String, LoopbackMcpToken>,
}

impl EmbeddedLoopbackMcpHost {
    pub fn new(ephemeral_port: u16) -> Self {
        Self {
            port: ephemeral_port,
            tokens: BTreeMap::new(),
        }
    }

    pub fn issue_token(
        &mut self,
        session_id: &str,
        tenant: LoopbackMcpTenant,
        bearer_token: &str,
        expires_at_ms: u64,
    ) -> (&'static str, LoopbackMcpToken) {
        let tok = LoopbackMcpToken {
            session_id: session_id.to_owned(),
            tenant,
            bearer_token: bearer_token.to_owned(),
            expires_at_ms,
            revoked: false,
        };
        self.tokens.insert(bearer_token.to_owned(), tok.clone());
        ("mcp.loopback_token.issued.v1", tok)
    }

    pub fn revoke_token(&mut self, bearer_token: &str) -> Option<&'static str> {
        let tok = self.tokens.get_mut(bearer_token)?;
        tok.revoked = true;
        Some("mcp.loopback_token.revoked.v1")
    }

    pub fn authorize(&self, tenant: LoopbackMcpTenant, bearer_token: &str, now_ms: u64) -> Result<(), &'static str> {
        let tok = self.tokens.get(bearer_token).ok_or("unknown_token")?;
        if tok.revoked {
            return Err("token_revoked");
        }
        if now_ms >= tok.expires_at_ms {
            return Err("token_expired");
        }
        if tok.tenant != tenant {
            return Err("tenant_scope_mismatch");
        }
        Ok(())
    }

    pub fn endpoint_address(&self, tenant: LoopbackMcpTenant) -> String {
        format!("127.0.0.1:{}{}", self.port, tenant.path())
    }
}

// ---------------------------------------------------------------------------
// V1-SUP-16 & V1-SUP-17: AXTree-First CUA, 14-Tool Surface, Anti-Replay & Tiers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CuaBackendKind {
    WindowsUiaWithWinCom,
    MacOsPeerVerifiedAxHelper,
    LinuxAtSpi2,
    VlmZoomFallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CuaAppPermissionTier {
    Deny = 0,
    View = 1,
    Click = 2,
    Full = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CuaToolKind {
    Screenshot,
    Zoom,
    Elements,
    Click,
    DoubleClick,
    RightClick,
    Move,
    Drag,
    Scroll,
    TypeText,
    Paste,
    KeyCombo,
    Wait,
    Confirm,
}

pub const SLIM_CUA_TOOLS: [CuaToolKind; SLIM_CUA_TOOL_COUNT] = [
    CuaToolKind::Screenshot,
    CuaToolKind::Zoom,
    CuaToolKind::Elements,
    CuaToolKind::Click,
    CuaToolKind::DoubleClick,
    CuaToolKind::RightClick,
    CuaToolKind::Move,
    CuaToolKind::Drag,
    CuaToolKind::Scroll,
    CuaToolKind::TypeText,
    CuaToolKind::Paste,
    CuaToolKind::KeyCombo,
    CuaToolKind::Wait,
    CuaToolKind::Confirm,
];

impl CuaToolKind {
    pub fn required_tier(self) -> CuaAppPermissionTier {
        match self {
            Self::Screenshot | Self::Zoom | Self::Elements | Self::Wait | Self::Confirm => {
                CuaAppPermissionTier::View
            }
            Self::Click | Self::DoubleClick | Self::RightClick | Self::Move | Self::Scroll => {
                CuaAppPermissionTier::Click
            }
            Self::Drag | Self::TypeText | Self::Paste | Self::KeyCombo => CuaAppPermissionTier::Full,
        }
    }
}

pub fn select_cua_backend(os: &str, ax_tree_sparse: bool) -> CuaBackendKind {
    if ax_tree_sparse {
        return CuaBackendKind::VlmZoomFallback;
    }
    match os {
        "windows" => CuaBackendKind::WindowsUiaWithWinCom,
        "macos" => CuaBackendKind::MacOsPeerVerifiedAxHelper,
        "linux" => CuaBackendKind::LinuxAtSpi2,
        _ => CuaBackendKind::VlmZoomFallback,
    }
}

/// Escapes invisible Unicode control/bidi characters in `confirm` prompts to
/// prevent prompt-spoofing attacks.
pub fn escape_invisible_confirm_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(
            ch,
            '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'
        ) {
            out.push_str(&format!("\\u{{{:04X}}}", ch as u32));
        } else {
            out.push(ch);
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CuaActionOutcome {
    pub action_id: String,
    pub tool: CuaToolKind,
    pub status: &'static str,
    pub retry_hint: Option<&'static str>,
    pub error: Option<String>,
}

/// Executes a CUA batch with per-app tier checks, human-input-yield hysteresis,
/// `possibly_sent` (`retry: "reobserve"`) anti-replay handling, and fail-fast halting.
pub fn execute_cua_batch(
    app_tier: CuaAppPermissionTier,
    human_input_active: bool,
    actions: &[(&str, CuaToolKind, bool)],
) -> Vec<CuaActionOutcome> {
    let mut results = Vec::with_capacity(actions.len());
    let mut halted = false;

    for &(action_id, tool, ambiguous) in actions {
        if halted {
            results.push(CuaActionOutcome {
                action_id: action_id.to_owned(),
                tool,
                status: "not_executed",
                retry_hint: None,
                error: Some(CUA_BATCH_HALT_ERROR.to_owned()),
            });
            continue;
        }
        if human_input_active {
            halted = true;
            results.push(CuaActionOutcome {
                action_id: action_id.to_owned(),
                tool,
                status: "yielded_to_human",
                retry_hint: Some("reobserve"),
                error: Some("human_input_yield_active".to_owned()),
            });
            continue;
        }
        if app_tier < tool.required_tier() {
            halted = true;
            results.push(CuaActionOutcome {
                action_id: action_id.to_owned(),
                tool,
                status: "denied_by_tier",
                retry_hint: None,
                error: Some("app_permission_tier_insufficient".to_owned()),
            });
            continue;
        }
        if ambiguous {
            halted = true;
            results.push(CuaActionOutcome {
                action_id: action_id.to_owned(),
                tool,
                status: "possibly_sent",
                retry_hint: Some("reobserve"),
                error: Some("anti_replay_ambiguous_dispatch".to_owned()),
            });
            continue;
        }
        results.push(CuaActionOutcome {
            action_id: action_id.to_owned(),
            tool,
            status: "executed",
            retry_hint: None,
            error: None,
        });
    }
    results
}

/// Atomic clipboard paste state machine: save -> write -> paste -> restore.
pub fn atomic_clipboard_paste(clipboard: &mut String, text_to_paste: &str) -> String {
    let saved = clipboard.clone();
    *clipboard = text_to_paste.to_owned();
    let pasted = clipboard.clone();
    *clipboard = saved;
    pasted
}

// ---------------------------------------------------------------------------
// V1-SUP-18: Direct-CDP Browser Engine, Action Cache & Anti-SSRF Validator
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrowserCacheMode {
    ReadOnly,
    WriteOnly,
    ReadWrite,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserCacheEntry {
    pub action_key: String,
    pub cdp_backend_node_id: u64,
    pub selector_hint: String,
    pub self_heal_attempts: u8,
}

/// Strict single-parser anti-SSRF and anti-userinfo-`@` URL validator.
pub fn validate_direct_cdp_target(scheme: &str, authority: &str) -> Result<(), &'static str> {
    if scheme != "https" && scheme != "http" {
        return Err("disallowed_url_scheme");
    }
    let auth = authority.trim();
    if auth.is_empty() {
        return Err("empty_authority");
    }
    if auth.contains('@') {
        return Err("userinfo_at_sign_forbidden");
    }

    let host = auth.split(':').next().unwrap_or("").to_ascii_lowercase();
    if host == "localhost"
        || host == "127.0.0.1"
        || host == "0.0.0.0"
        || host == "::1"
        || host == "[::1]"
        || host.starts_with("169.254.")
        || host.starts_with("10.")
        || host.starts_with("192.168.")
    {
        return Err("ssrf_private_or_loopback_host_blocked");
    }
    Ok(())
}

#[derive(Debug, Default)]
pub struct DirectCdpActionCache {
    entries: BTreeMap<String, BrowserCacheEntry>,
}

impl DirectCdpActionCache {
    pub fn store_if_allowed(
        &mut self,
        mode: BrowserCacheMode,
        contains_credential: bool,
        entry: BrowserCacheEntry,
    ) -> bool {
        if contains_credential || mode == BrowserCacheMode::ReadOnly {
            return false;
        }
        self.entries.insert(entry.action_key.clone(), entry);
        true
    }

    /// Runs 1-shot `selfHeal` on cache miss/stale node ID.
    pub fn self_heal_once(
        &mut self,
        action_key: &str,
        new_node_id: u64,
    ) -> Result<(&'static str, BrowserCacheEntry), &'static str> {
        let entry = self.entries.get_mut(action_key).ok_or("cache_entry_missing")?;
        if entry.self_heal_attempts >= 1 {
            return Err("self_heal_budget_exhausted");
        }
        entry.cdp_backend_node_id = new_node_id;
        entry.self_heal_attempts += 1;
        Ok(("browser.action_cache.healed.v1", entry.clone()))
    }
}

// ---------------------------------------------------------------------------
// V1-SUP-19: Non-Capturable Tauri CUA Overlay & Live View Takeover
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LiveViewMode {
    ReadOnly,
    ReadWriteTakeover,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveViewState {
    pub overlay_non_capturable: bool,
    pub click_through: bool,
    pub mode: LiveViewMode,
}

impl LiveViewState {
    pub fn new() -> Self {
        Self {
            overlay_non_capturable: true,
            click_through: true,
            mode: LiveViewMode::ReadOnly,
        }
    }

    pub fn switch_mode(&mut self, next: LiveViewMode) -> (&'static str, LiveViewMode) {
        self.mode = next;
        self.click_through = next == LiveViewMode::ReadOnly;
        ("cua.live_view.mode_changed", self.mode)
    }
}

// ---------------------------------------------------------------------------
// V1-SUP-20: `CLAUDE.md` <-> `AGENTS.md` Instruction Sync
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstructionSyncOutcome {
    InSync,
    PropagateToAgents(String),
    PropagateToClaude(String),
    ConflictDetected,
}

/// Deterministic 3-way sync against `last_synced_content` with zero silent overwrites.
pub fn sync_workspace_instructions(
    claude_md: &str,
    agents_md: &str,
    last_synced: &str,
) -> InstructionSyncOutcome {
    if claude_md == agents_md {
        return InstructionSyncOutcome::InSync;
    }
    if claude_md != last_synced && agents_md == last_synced {
        return InstructionSyncOutcome::PropagateToAgents(claude_md.to_owned());
    }
    if agents_md != last_synced && claude_md == last_synced {
        return InstructionSyncOutcome::PropagateToClaude(agents_md.to_owned());
    }
    InstructionSyncOutcome::ConflictDetected
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_mcp_host_enforces_tenant_expiry_and_revocation() {
        let mut host = EmbeddedLoopbackMcpHost::new(49152);
        let (evt, _) = host.issue_token("s1", LoopbackMcpTenant::Memory, "tok-mem", 1000);
        assert_eq!(evt, "mcp.loopback_token.issued.v1");
        assert_eq!(host.endpoint_address(LoopbackMcpTenant::Memory), "127.0.0.1:49152/mcp/memory");
        assert_eq!(host.authorize(LoopbackMcpTenant::Memory, "tok-mem", 500), Ok(()));
        assert_eq!(host.authorize(LoopbackMcpTenant::Code, "tok-mem", 500), Err("tenant_scope_mismatch"));
        assert_eq!(host.authorize(LoopbackMcpTenant::Memory, "tok-mem", 1000), Err("token_expired"));
        assert_eq!(host.revoke_token("tok-mem"), Some("mcp.loopback_token.revoked.v1"));
        assert_eq!(host.authorize(LoopbackMcpTenant::Memory, "tok-mem", 500), Err("token_revoked"));
    }

    #[test]
    fn cua_14_tool_batch_halts_on_possibly_sent_and_restores_clipboard() {
        assert_eq!(SLIM_CUA_TOOLS.len(), 14);
        assert_eq!(select_cua_backend("windows", false), CuaBackendKind::WindowsUiaWithWinCom);
        assert_eq!(select_cua_backend("windows", true), CuaBackendKind::VlmZoomFallback);

        let batch = execute_cua_batch(
            CuaAppPermissionTier::Full,
            false,
            &[
                ("a1", CuaToolKind::Click, false),
                ("a2", CuaToolKind::Paste, true),
                ("a3", CuaToolKind::KeyCombo, false),
            ],
        );
        assert_eq!(batch[0].status, "executed");
        assert_eq!(batch[1].status, "possibly_sent");
        assert_eq!(batch[1].retry_hint, Some("reobserve"));
        assert_eq!(batch[2].status, "not_executed");
        assert_eq!(batch[2].error.as_deref(), Some(CUA_BATCH_HALT_ERROR));

        let mut clip = "original-clipboard".to_owned();
        let pasted = atomic_clipboard_paste(&mut clip, "你好世界");
        assert_eq!(pasted, "你好世界");
        assert_eq!(clip, "original-clipboard");

        let escaped = escape_invisible_confirm_text("Pay \u{202E}100");
        assert!(escaped.contains("\\u{202E}"));
    }

    #[test]
    fn direct_cdp_ssrf_cache_live_view_and_instruction_sync_work() {
        assert_eq!(validate_direct_cdp_target("https", "example.com"), Ok(()));
        assert_eq!(validate_direct_cdp_target("https", "user:pass@example.com"), Err("userinfo_at_sign_forbidden"));
        assert_eq!(validate_direct_cdp_target("http", "127.0.0.1:8080"), Err("ssrf_private_or_loopback_host_blocked"));
        assert_eq!(validate_direct_cdp_target("http", "169.254.169.254"), Err("ssrf_private_or_loopback_host_blocked"));

        let mut cache = DirectCdpActionCache::default();
        let entry = BrowserCacheEntry {
            action_key: "login:submit".into(),
            cdp_backend_node_id: 42,
            selector_hint: "button[type=submit]".into(),
            self_heal_attempts: 0,
        };
        assert!(!cache.store_if_allowed(BrowserCacheMode::ReadWrite, true, entry.clone()));
        assert!(cache.store_if_allowed(BrowserCacheMode::ReadWrite, false, entry));
        assert_eq!(cache.self_heal_once("login:submit", 99).unwrap().0, "browser.action_cache.healed.v1");
        assert_eq!(cache.self_heal_once("login:submit", 100).unwrap_err(), "self_heal_budget_exhausted");

        let mut lv = LiveViewState::new();
        assert!(lv.overlay_non_capturable && lv.click_through);
        let (evt, mode) = lv.switch_mode(LiveViewMode::ReadWriteTakeover);
        assert_eq!(evt, "cua.live_view.mode_changed");
        assert_eq!(mode, LiveViewMode::ReadWriteTakeover);
        assert!(!lv.click_through);

        assert_eq!(
            sync_workspace_instructions("v2", "v1", "v1"),
            InstructionSyncOutcome::PropagateToAgents("v2".into())
        );
        assert_eq!(
            sync_workspace_instructions("v2a", "v2b", "v1"),
            InstructionSyncOutcome::ConflictDetected
        );
    }
}
