//! Wave 8B (`V1-SUP-09`..`V1-SUP-13`, `E2E-22`): Security, Trust & Verification.
//! Implements `all()`-target `ALLOW` & policy control-plane hard denies (ADR 0029),
//! six-layer idempotent `domain_redact` with `${VAR}` exclusions and tallies,
//! boot-popped `capture_local_control_capability` (`503` fail-closed),
//! `request_secret` zero-leak vault & concealed paste, and multi-layer MCP Apps sandbox.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

// ---------------------------------------------------------------------------
// V1-SUP-09: `all()`-Target ALLOW & Policy Control-Plane Hard Denies (ADR 0029)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PolicyEffect {
    Allow = 1,
    Prompt = 2,
    Deny = 3,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyRule {
    pub rule_id: String,
    pub effect: PolicyEffect,
    /// Prefix patterns that this rule matches (e.g. `"/workspace/src"`).
    pub allowed_prefixes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyDecision {
    pub effect: PolicyEffect,
    pub reason: String,
}

pub const AUTO_REVIEW_BOUNDED_ALLOWLIST: &[&str] = &[
    "read_file",
    "list_directory",
    "search_text",
    "git_status",
    "git_diff",
];

/// Evaluates multi-target actions with `DENY (3) > PROMPT (2) > ALLOW (1)`:
/// - `policy_control_plane` operations are always hard-denied to agents.
/// - `DENY` and `PROMPT` trigger if `any(target matches rule)`.
/// - `ALLOW` requires `non_empty(targets)` AND `all(target matches rule)`.
pub fn evaluate_multi_target_policy(
    operation: &str,
    is_policy_control_plane: bool,
    targets: &[&str],
    rules: &[PolicyRule],
    auto_review_mode: bool,
) -> PolicyDecision {
    if is_policy_control_plane {
        return PolicyDecision {
            effect: PolicyEffect::Deny,
            reason: "hard_deny:policy_control_plane".to_owned(),
        };
    }
    if targets.is_empty() {
        return PolicyDecision {
            effect: PolicyEffect::Prompt,
            reason: "empty_target_set_requires_prompt".to_owned(),
        };
    }

    // 1. Check DENY rules (`any(matches)`)
    for rule in rules.iter().filter(|r| r.effect == PolicyEffect::Deny) {
        if targets
            .iter()
            .any(|t| rule.allowed_prefixes.iter().any(|p| t.starts_with(p.as_str())))
        {
            return PolicyDecision {
                effect: PolicyEffect::Deny,
                reason: format!("deny_rule:{}", rule.rule_id),
            };
        }
    }

    // 2. Check PROMPT rules (`any(matches)`)
    for rule in rules.iter().filter(|r| r.effect == PolicyEffect::Prompt) {
        if targets
            .iter()
            .any(|t| rule.allowed_prefixes.iter().any(|p| t.starts_with(p.as_str())))
        {
            return PolicyDecision {
                effect: PolicyEffect::Prompt,
                reason: format!("prompt_rule:{}", rule.rule_id),
            };
        }
    }

    // 3. Auto-review bounded allowlist check
    if auto_review_mode && !AUTO_REVIEW_BOUNDED_ALLOWLIST.contains(&operation) {
        return PolicyDecision {
            effect: PolicyEffect::Prompt,
            reason: format!("auto_review_outside_allowlist:{operation}"),
        };
    }

    // 4. Check ALLOW rules (`bool(matches) && all(matches)`)
    for rule in rules.iter().filter(|r| r.effect == PolicyEffect::Allow) {
        let all_match = targets
            .iter()
            .all(|t| rule.allowed_prefixes.iter().any(|p| t.starts_with(p.as_str())));
        if all_match {
            return PolicyDecision {
                effect: PolicyEffect::Allow,
                reason: format!("allow_rule:{}", rule.rule_id),
            };
        }
    }

    PolicyDecision {
        effect: PolicyEffect::Prompt,
        reason: "default_fail_closed_prompt".to_owned(),
    }
}

// ---------------------------------------------------------------------------
// V1-SUP-10: Six-Layer Idempotent `domain_redact` (ADR 0029)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RedactionCategory {
    Entropy,
    VendorRule,
    ProviderToken,
    CredentialedUri,
    ConnectionString,
    CredentialValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactionResult {
    pub redacted_text: String,
    pub tallies: BTreeMap<RedactionCategory, u32>,
}

const REDACTED_MARKER: &str = "[REDACTED]";

/// Six-layer idempotent redact-on-write pipeline preserving `${VAR}` templates.
pub fn domain_redact_six_layer(input: &str, known_secrets: &[&str]) -> RedactionResult {
    let mut tallies: BTreeMap<RedactionCategory, u32> = BTreeMap::new();
    let mut text = input.to_owned();

    // Layer 1: Exact known credential values
    for secret in known_secrets {
        if secret.len() >= 6 && text.contains(secret) {
            let count = text.matches(secret).count() as u32;
            text = text.replace(secret, REDACTED_MARKER);
            *tallies.entry(RedactionCategory::CredentialValue).or_insert(0) += count;
        }
    }

    // Layer 2–6 token-level pass preserving `${VAR}` exclusions and already-redacted markers
    let mut out_words = Vec::new();
    for token in text.split_whitespace() {
        if token == REDACTED_MARKER || (token.starts_with("${") && token.ends_with('}')) {
            out_words.push(token.to_owned());
            continue;
        }
        if let Some((cat, replacement)) = classify_and_redact_token(token) {
            *tallies.entry(cat).or_insert(0) += 1;
            out_words.push(replacement);
        } else {
            out_words.push(token.to_owned());
        }
    }

    RedactionResult {
        redacted_text: out_words.join(" "),
        tallies,
    }
}

fn classify_and_redact_token(token: &str) -> Option<(RedactionCategory, String)> {
    // Handle `key=value` assignments (preserving `${VAR}` templates and already-redacted values)
    if let Some(eq_pos) = token.find('=') {
        let key = &token[..eq_pos];
        let val = &token[eq_pos + 1..];
        if val == REDACTED_MARKER || (val.starts_with("${") && val.ends_with('}')) {
            return None;
        }
        let lower_key = key.to_ascii_lowercase();
        if lower_key == "password" || lower_key == "pwd" || lower_key == "secret" {
            return Some((
                RedactionCategory::ConnectionString,
                format!("{key}={REDACTED_MARKER}"),
            ));
        }
        if let Some((cat, redacted_val)) = classify_value_token(val) {
            return Some((cat, format!("{key}={redacted_val}")));
        }
        return None;
    }
    classify_value_token(token)
}

fn classify_value_token(token: &str) -> Option<(RedactionCategory, String)> {
    // Credentialed URI: scheme://user:pass@host
    if let Some(scheme_pos) = token.find("://") {
        let rest = &token[scheme_pos + 3..];
        if let Some(at_pos) = rest.find('@') {
            if rest[..at_pos].contains(':') {
                let host = &rest[at_pos + 1..];
                return Some((
                    RedactionCategory::CredentialedUri,
                    format!("{}://{}@{}", &token[..scheme_pos], REDACTED_MARKER, host),
                ));
            }
        }
    }

    // VendorRule (GitHub, AWS, Slack)
    if token.starts_with("ghp_")
        || token.starts_with("github_pat_")
        || token.starts_with("AKIA")
        || token.starts_with("xoxb-")
    {
        return Some((RedactionCategory::VendorRule, REDACTED_MARKER.to_owned()));
    }

    // ProviderToken (OpenAI/Anthropic/Bearer)
    if token.starts_with("sk-") || token.starts_with("sk-ant-") {
        return Some((RedactionCategory::ProviderToken, REDACTED_MARKER.to_owned()));
    }

    // High-entropy opaque secret token (>= 32 chars, mixed alpha+digit, no path slashes)
    if token.len() >= 32
        && !token.contains('/')
        && !token.contains('\\')
        && !token.contains("${")
        && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && shannon_entropy(token) >= 3.8
    {
        return Some((RedactionCategory::Entropy, REDACTED_MARKER.to_owned()));
    }

    None
}

fn shannon_entropy(s: &str) -> f64 {
    if s.is_empty() {
        return 0.0;
    }
    let mut counts = [0u32; 128];
    for b in s.bytes() {
        if (b as usize) < 128 {
            counts[b as usize] += 1;
        }
    }
    let len = s.len() as f64;
    counts
        .iter()
        .filter(|&&c| c > 0)
        .map(|&c| {
            let p = c as f64 / len;
            -p * p.log2()
        })
        .sum()
}

// ---------------------------------------------------------------------------
// V1-SUP-11: Boot-Popped `capture_local_control_capability` (ADR 0029)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalControlAuthError {
    Unconfigured503,
    NonLoopback403,
    InvalidToken401,
}

#[derive(Debug, Clone)]
pub struct LocalControlCapability {
    secret: Option<String>,
}

impl LocalControlCapability {
    /// Captures `env_key` once from the process environment at daemon boot
    /// (safe Rust — complies with `-D unsafe-code`; child spawns strip
    /// `LITECOWORK_LOCAL_CONTROL_TOKEN` via `Command::env_remove`).
    pub fn capture_from_process_env(env_key: &str) -> Self {
        let secret = std::env::var(env_key)
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty());
        Self { secret }
    }

    /// Pops `env_key` once from a mutable env map at daemon boot before router
    /// init or child process spawn so child processes never inherit it.
    pub fn capture_from_map(env_map: &mut BTreeMap<String, String>, env_key: &str) -> Self {
        let secret = env_map
            .remove(env_key)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty());
        Self { secret }
    }

    pub fn validate(&self, peer_is_loopback: bool, presented_token: &str) -> Result<(), LocalControlAuthError> {
        let expected = self
            .secret
            .as_deref()
            .ok_or(LocalControlAuthError::Unconfigured503)?;
        if !peer_is_loopback {
            return Err(LocalControlAuthError::NonLoopback403);
        }
        if constant_time_eq(expected.as_bytes(), presented_token.as_bytes()) {
            Ok(())
        } else {
            Err(LocalControlAuthError::InvalidToken401)
        }
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

// ---------------------------------------------------------------------------
// V1-SUP-12: `request_secret` Zero-Leak Vault & Concealed Paste
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretInjectionOutcome {
    pub resolved_payload: String,
    pub used_secret: bool,
    pub disable_action_cache: bool,
    pub disable_verbose_logging: bool,
    pub concealed_paste_required: bool,
}

#[derive(Debug, Default)]
pub struct RequestSecretVault {
    secrets: BTreeMap<String, String>,
}

impl RequestSecretVault {
    pub fn insert(&mut self, variable_name: &str, secret_value: &str) {
        self.secrets
            .insert(variable_name.to_owned(), secret_value.to_owned());
    }

    /// Resolves `%variableName%` locally inside `litecoworkd` and automatically
    /// forces `disable_action_cache = true` and `disable_verbose_logging = true`.
    pub fn resolve_template(&self, template: &str) -> SecretInjectionOutcome {
        let mut resolved = template.to_owned();
        let mut used = false;
        for (k, v) in &self.secrets {
            let placeholder = format!("%{k}%");
            if resolved.contains(&placeholder) {
                resolved = resolved.replace(&placeholder, v);
                used = true;
            }
        }
        SecretInjectionOutcome {
            resolved_payload: resolved,
            used_secret: used,
            disable_action_cache: used,
            disable_verbose_logging: used,
            concealed_paste_required: used,
        }
    }
}

// ---------------------------------------------------------------------------
// V1-SUP-13: Multi-Layer MCP Apps Sandbox
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpAppSandboxGrant {
    pub session_id: String,
    pub app_uri: String,
    pub csp_header: String,
    pub active_src: String,
}

#[derive(Debug, Default)]
pub struct McpAppSandboxRegistry {
    grants: BTreeMap<String, McpAppSandboxGrant>,
    consented_sessions: BTreeSet<(String, String)>,
}

impl McpAppSandboxRegistry {
    pub fn grant_and_mount(&mut self, session_id: &str, app_uri: &str) -> Result<McpAppSandboxGrant, &'static str> {
        if !app_uri.starts_with("ui://") {
            return Err("mcp_app_uri_must_be_ui_scheme");
        }
        self.consented_sessions
            .insert((session_id.to_owned(), app_uri.to_owned()));
        let grant = McpAppSandboxGrant {
            session_id: session_id.to_owned(),
            app_uri: app_uri.to_owned(),
            csp_header: "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; img-src data: blob:; connect-src 'none'; frame-ancestors 'none'".to_owned(),
            active_src: app_uri.to_owned(),
        };
        self.grants.insert(session_id.to_owned(), grant.clone());
        Ok(grant)
    }

    pub fn teardown_to_about_blank(&mut self, session_id: &str) -> Option<McpAppSandboxGrant> {
        let mut grant = self.grants.remove(session_id)?;
        grant.active_src = "about:blank".to_owned();
        Some(grant)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_target_policy_enforces_all_allow_and_control_plane_hard_deny() {
        let rules = vec![PolicyRule {
            rule_id: "allow-src".into(),
            effect: PolicyEffect::Allow,
            allowed_prefixes: vec!["/workspace/src".into()],
        }];
        let denied = evaluate_multi_target_policy("edit_policy", true, &["/workspace/src/a.rs"], &rules, false);
        assert_eq!(denied.effect, PolicyEffect::Deny);

        let mixed = evaluate_multi_target_policy(
            "write_file",
            false,
            &["/workspace/src/a.rs", "/etc/passwd"],
            &rules,
            false,
        );
        assert_eq!(mixed.effect, PolicyEffect::Prompt);

        let all_in = evaluate_multi_target_policy(
            "read_file",
            false,
            &["/workspace/src/a.rs", "/workspace/src/b.rs"],
            &rules,
            true,
        );
        assert_eq!(all_in.effect, PolicyEffect::Allow);
    }

    #[test]
    fn six_layer_redaction_is_idempotent_and_preserves_env_templates() {
        let raw = "key=${API_KEY} gh=ghp_1234567890abcdef uri=postgres://alice:s3cr3t@db.local/app sk-live1234567890 password=mysecret";
        let first = domain_redact_six_layer(raw, &["topsecretvalue"]);
        assert!(first.redacted_text.contains("key=${API_KEY}"));
        assert!(!first.redacted_text.contains("ghp_1234567890abcdef"));
        assert!(!first.redacted_text.contains("s3cr3t"));
        assert!(!first.redacted_text.contains("sk-live1234567890"));
        assert!(!first.redacted_text.contains("mysecret"));

        let second = domain_redact_six_layer(&first.redacted_text, &["topsecretvalue"]);
        assert_eq!(first.redacted_text, second.redacted_text);
        assert!(second.tallies.is_empty());
    }

    #[test]
    fn boot_popped_capability_fails_closed_and_vault_disables_cache() {
        let mut env = BTreeMap::new();
        env.insert("LITECOWORK_CONTROL_SECRET".into(), "boot-token-xyz".into());
        let cap = LocalControlCapability::capture_from_map(&mut env, "LITECOWORK_CONTROL_SECRET");
        assert!(!env.contains_key("LITECOWORK_CONTROL_SECRET"));
        assert_eq!(cap.validate(true, "boot-token-xyz"), Ok(()));
        assert_eq!(cap.validate(false, "boot-token-xyz"), Err(LocalControlAuthError::NonLoopback403));
        assert_eq!(cap.validate(true, "wrong"), Err(LocalControlAuthError::InvalidToken401));

        let unconfigured = LocalControlCapability::capture_from_map(&mut env, "LITECOWORK_CONTROL_SECRET");
        assert_eq!(unconfigured.validate(true, "any"), Err(LocalControlAuthError::Unconfigured503));

        let mut vault = RequestSecretVault::default();
        vault.insert("prodPass", "SuperSecret123!");
        let out = vault.resolve_template("login --pass %prodPass%");
        assert!(out.used_secret && out.disable_action_cache && out.disable_verbose_logging && out.concealed_paste_required);

        let mut sandbox = McpAppSandboxRegistry::default();
        let mounted = sandbox.grant_and_mount("s1", "ui://calendar/view").unwrap();
        assert!(mounted.csp_header.contains("default-src 'none'"));
        let torn = sandbox.teardown_to_about_blank("s1").unwrap();
        assert_eq!(torn.active_src, "about:blank");
    }
}
