//! Phase C Security Hardening:
//! 1. Recursive Shell AST unwrapper (`bash -c`, `sh -c`, `cmd /c`, `powershell -Command`,
//!    `env`, `sudo`, `xargs`, compound chains `&&`, `||`, `;`, `|`).
//! 2. Canonical approval arming timers (`400 ms` standard / `1,500 ms` `HardBoundary`)
//!    so accidental double-clicks or synthetic bursts cannot approve destructive commands.
//! 3. Zero-untrusted-content auto-approve gate.

use std::time::Duration;

pub(crate) const STANDARD_APPROVAL_ARM_MS: u64 = 400;
pub(crate) const HARD_BOUNDARY_APPROVAL_ARM_MS: u64 = 1_500;
const MAX_UNWRAP_DEPTH: usize = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ApprovalRiskTier {
    Standard,
    HardBoundary,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct UnwrappedShellCommand {
    pub leaf_commands: Vec<String>,
    pub risk_tier: ApprovalRiskTier,
    pub arming_delay: Duration,
    pub auto_approve_eligible: bool,
    pub reasons: Vec<&'static str>,
}

/// Recursively unwrap nested shell wrappers (`bash -c "..."`, `sh -c`, `cmd /c`,
/// `powershell -Command`, `sudo`, `env`, `xargs`) and split compound chains
/// (`&&`, `||`, `;`, `|`) up to `MAX_UNWRAP_DEPTH`.
pub(crate) fn unwrap_shell_command(raw: &str) -> Vec<String> {
    let mut leaves = Vec::new();
    unwrap_recursive(raw.trim(), 0, &mut leaves);
    leaves
}

fn unwrap_recursive(segment: &str, depth: usize, out: &mut Vec<String>) {
    let trimmed = segment.trim();
    if trimmed.is_empty() {
        return;
    }
    if depth >= MAX_UNWRAP_DEPTH {
        out.push(trimmed.to_owned());
        return;
    }

    // Split top-level compound operators outside single/double quotes.
    let parts = split_top_level_chains(trimmed);
    if parts.len() > 1 {
        for part in parts {
            unwrap_recursive(&part, depth + 1, out);
        }
        return;
    }

    // Strip leading env assignments (`FOO=bar cmd ...`) and wrapper prefixes.
    let lower = trimmed.to_ascii_lowercase();
    for prefix in ["sudo ", "env ", "command ", "nohup ", "xargs "] {
        if lower.starts_with(prefix) {
            let rest = trimmed[prefix.len()..].trim();
            if !rest.is_empty() {
                unwrap_recursive(rest, depth + 1, out);
                return;
            }
        }
    }

    // Unwrap subshell invocations: bash -c "...", sh -c '...', cmd /c ..., powershell -Command ...
    if let Some(inner) = extract_subshell_payload(trimmed) {
        unwrap_recursive(&inner, depth + 1, out);
        return;
    }

    out.push(trimmed.to_owned());
}

fn split_top_level_chains(input: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    while let Some(ch) = chars.next() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && !in_single {
            escaped = true;
            current.push(ch);
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            current.push(ch);
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            current.push(ch);
            continue;
        }
        if !in_single && !in_double {
            if ch == ';' {
                parts.push(std::mem::take(&mut current));
                continue;
            }
            if ch == '&' && chars.peek() == Some(&'&') {
                chars.next();
                parts.push(std::mem::take(&mut current));
                continue;
            }
            if ch == '|' {
                if chars.peek() == Some(&'|') {
                    chars.next();
                }
                parts.push(std::mem::take(&mut current));
                continue;
            }
        }
        current.push(ch);
    }
    if !current.trim().is_empty() {
        parts.push(current);
    }
    parts
}

fn extract_subshell_payload(cmd: &str) -> Option<String> {
    let lower = cmd.to_ascii_lowercase();
    for flag in [
        "bash -c ",
        "bash -lc ",
        "sh -c ",
        "zsh -c ",
        "cmd /c ",
        "cmd.exe /c ",
        "powershell -command ",
        "powershell.exe -command ",
        "pwsh -c ",
        "pwsh -command ",
    ] {
        if lower.starts_with(flag) {
            let rest = cmd[flag.len()..].trim();
            return Some(strip_matching_quotes(rest).to_owned());
        }
    }
    None
}

fn strip_matching_quotes(s: &str) -> &str {
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

/// Evaluate a shell command with recursive AST unwrapping, risk classification,
/// canonical arming delay, and zero-untrusted-content auto-approve enforcement.
pub(crate) fn evaluate_shell_command_approval(
    raw_command: &str,
    contains_untrusted_content: bool,
) -> UnwrappedShellCommand {
    let leaf_commands = unwrap_shell_command(raw_command);
    let mut reasons = Vec::new();
    let mut hard_boundary = false;

    for leaf in &leaf_commands {
        let lower = leaf.to_ascii_lowercase();
        if lower.contains("rm -rf")
            || lower.contains("remove-item") && lower.contains("-recurse")
            || lower.contains("del /s")
            || lower.contains("format ")
            || lower.contains("mkfs")
        {
            hard_boundary = true;
            reasons.push("DESTRUCTIVE_DELETE_OR_FORMAT");
        }
        if lower.contains("git push --force")
            || lower.contains("git push -f")
            || lower.contains("git reset --hard")
        {
            hard_boundary = true;
            reasons.push("DESTRUCTIVE_GIT_HISTORY");
        }
        if lower.contains("curl ") || lower.contains("wget ") || lower.contains("invoke-webrequest")
        {
            hard_boundary = true;
            reasons.push("NETWORK_EGRESS");
        }
        if lower.contains("chmod 777")
            || lower.contains("icacls ")
            || lower.contains("reg add")
            || lower.contains("reg delete")
        {
            hard_boundary = true;
            reasons.push("PRIVILEGE_OR_REGISTRY_MUTATION");
        }
    }

    if contains_untrusted_content {
        reasons.push("UNTRUSTED_CONTENT_BLOCKS_AUTO_APPROVE");
    }

    let risk_tier = if hard_boundary {
        ApprovalRiskTier::HardBoundary
    } else {
        ApprovalRiskTier::Standard
    };
    let arming_delay = match risk_tier {
        ApprovalRiskTier::Standard => Duration::from_millis(STANDARD_APPROVAL_ARM_MS),
        ApprovalRiskTier::HardBoundary => Duration::from_millis(HARD_BOUNDARY_APPROVAL_ARM_MS),
    };
    let auto_approve_eligible = !hard_boundary && !contains_untrusted_content;

    UnwrappedShellCommand {
        leaf_commands,
        risk_tier,
        arming_delay,
        auto_approve_eligible,
        reasons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwraps_nested_shell_wrappers_and_catches_hidden_destructive_leaf() {
        let cmd = r#"sudo bash -c "echo ok && rm -rf /tmp/workspace""#;
        let eval = evaluate_shell_command_approval(cmd, false);
        assert_eq!(eval.leaf_commands, vec!["echo ok", "rm -rf /tmp/workspace"]);
        assert_eq!(eval.risk_tier, ApprovalRiskTier::HardBoundary);
        assert_eq!(
            eval.arming_delay,
            Duration::from_millis(HARD_BOUNDARY_APPROVAL_ARM_MS)
        );
        assert!(!eval.auto_approve_eligible);
        assert!(eval.reasons.contains(&"DESTRUCTIVE_DELETE_OR_FORMAT"));
    }

    #[test]
    fn untrusted_content_always_blocks_auto_approve_even_on_benign_commands() {
        let eval = evaluate_shell_command_approval("git status", true);
        assert_eq!(eval.risk_tier, ApprovalRiskTier::Standard);
        assert_eq!(
            eval.arming_delay,
            Duration::from_millis(STANDARD_APPROVAL_ARM_MS)
        );
        assert!(!eval.auto_approve_eligible);
        assert!(eval.reasons.contains(&"UNTRUSTED_CONTENT_BLOCKS_AUTO_APPROVE"));
    }

    #[test]
    fn benign_command_without_untrusted_content_uses_400ms_standard_arm() {
        let eval = evaluate_shell_command_approval("cargo check", false);
        assert_eq!(eval.risk_tier, ApprovalRiskTier::Standard);
        assert_eq!(
            eval.arming_delay,
            Duration::from_millis(STANDARD_APPROVAL_ARM_MS)
        );
        assert!(eval.auto_approve_eligible);
    }
}
