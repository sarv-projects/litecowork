//! BYOA Onboarding Agent Catalog & Auto-Discovery.
//!
//! Provides the curated Recommended (4) and More (7) ACP-compatible agent
//! roster, official per-OS install commands, and safe PATH-based binary
//! discovery for first-run onboarding.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum OnboardingTier {
    Recommended,
    More,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct OnboardingAgentEntry {
    pub id: &'static str,
    pub display_name: &'static str,
    pub tier: OnboardingTier,
    pub summary: &'static str,
    pub binaries: &'static [&'static str],
    pub acp_command: &'static str,
    pub acp_args: &'static [&'static str],
    pub install_windows: &'static str,
    pub install_unix: &'static str,
    pub docs_url: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct DiscoveredAgentStatus {
    pub id: &'static str,
    pub display_name: &'static str,
    pub tier: OnboardingTier,
    pub summary: &'static str,
    pub installed: bool,
    pub executable_path: Option<String>,
    pub acp_command: &'static str,
    pub acp_args: &'static [&'static str],
    pub install_windows: &'static str,
    pub install_unix: &'static str,
    pub docs_url: &'static str,
}

pub(crate) const ONBOARDING_AGENT_CATALOG: &[OnboardingAgentEntry] = &[
    // --- Recommended (5): V1 First-Release Provider Roster (OpenCode, Codex, Devin, Claude Code, Antigravity) ---
    OnboardingAgentEntry {
        id: "opencode",
        display_name: "OpenCode",
        tier: OnboardingTier::Recommended,
        summary: "Open-source multi-provider & local Ollama agent (75+ models, native HTTP/SSE + ACP).",
        binaries: &["opencode"],
        acp_command: "opencode",
        acp_args: &["acp"],
        install_windows: "npm install -g @opencode/cli@latest",
        install_unix: "curl -fsSL https://opencode.ai/v2/install | bash",
        docs_url: "https://opencode.ai/docs/cli/acp/",
    },
    OnboardingAgentEntry {
        id: "codex",
        display_name: "OpenAI Codex CLI",
        tier: OnboardingTier::Recommended,
        summary: "OpenAI's sandboxed coding agent (ChatGPT Plus/Pro OAuth, app-server & ACP).",
        binaries: &["codex", "codex-acp"],
        acp_command: "npx",
        acp_args: &["-y", "@agentclientprotocol/codex-acp"],
        install_windows: "npm install -g @openai/codex",
        install_unix: "npm install -g @openai/codex",
        docs_url: "https://developers.openai.com/codex/cli",
    },
    OnboardingAgentEntry {
        id: "devin",
        display_name: "Devin CLI",
        tier: OnboardingTier::Recommended,
        summary: "Cognition's autonomous software engineering agent (standalone binary, native devin acp).",
        binaries: &["devin"],
        acp_command: "devin",
        acp_args: &["acp"],
        install_windows: "irm https://cli.devin.ai/install.ps1 | iex",
        install_unix: "curl -fsSL https://cli.devin.ai/install.sh | bash",
        docs_url: "https://docs.devin.ai/cli/reference/commands",
    },
    OnboardingAgentEntry {
        id: "claude_code",
        display_name: "Claude Code",
        tier: OnboardingTier::Recommended,
        summary: "Anthropic's flagship coding, research & writing agent (uses Claude Pro/Max sub).",
        binaries: &["claude", "claude-acp"],
        acp_command: "npx",
        acp_args: &["-y", "@agentclientprotocol/claude-agent-acp"],
        install_windows: "npm install -g @anthropic-ai/claude-code",
        install_unix: "npm install -g @anthropic-ai/claude-code",
        docs_url: "https://docs.anthropic.com/en/docs/claude-code",
    },
    OnboardingAgentEntry {
        id: "antigravity",
        display_name: "Antigravity CLI",
        tier: OnboardingTier::Recommended,
        summary: "Google's terminal-first agentic CLI (agy) with built-in ACP server (agy acp).",
        binaries: &["agy", "antigravity"],
        acp_command: "agy",
        acp_args: &["acp"],
        install_windows: "npm install -g @google/antigravity-cli",
        install_unix: "npm install -g @google/antigravity-cli",
        docs_url: "https://antigravity.google/docs/cli/acp/",
    },
    // --- More... (9): Verified ACP & Coding CLIs ---
    OnboardingAgentEntry {
        id: "cline",
        display_name: "Cline CLI",
        tier: OnboardingTier::More,
        summary: "Open-source Plan/Act coding agent with native ACP (cline --acp) & multi-provider auth.",
        binaries: &["cline"],
        acp_command: "cline",
        acp_args: &["--acp"],
        install_windows: "npm install -g cline",
        install_unix: "npm install -g cline",
        docs_url: "https://docs.cline.bot/usage/acp",
    },
    OnboardingAgentEntry {
        id: "kimi_code",
        display_name: "Kimi Code CLI",
        tier: OnboardingTier::More,
        summary: "Moonshot AI's 1M-context coding agent (standalone binary / npm, native kimi acp).",
        binaries: &["kimi"],
        acp_command: "kimi",
        acp_args: &["acp"],
        install_windows: "irm https://code.kimi.com/kimi-code/install.ps1 | iex",
        install_unix: "curl -fsSL https://code.kimi.com/kimi-code/install.sh | bash",
        docs_url: "https://www.kimi.com/code/docs/en/",
    },
    OnboardingAgentEntry {
        id: "muse_code",
        display_name: "Muse Code",
        tier: OnboardingTier::More,
        summary: "Meta's coding agent built for Muse Spark (ACP Registry, native muse acp).",
        binaries: &["muse"],
        acp_command: "muse",
        acp_args: &["acp"],
        install_windows: "Install via ACP Registry (muse binary)",
        install_unix: "Install via ACP Registry (./muse acp)",
        docs_url: "https://zed.dev/acp/agent/muse-code",
    },
    OnboardingAgentEntry {
        id: "copilot",
        display_name: "GitHub Copilot CLI",
        tier: OnboardingTier::More,
        summary: "GitHub's native CLI agent with built-in ACP preview & PR workflows.",
        binaries: &["copilot", "github-copilot-cli"],
        acp_command: "copilot",
        acp_args: &["--acp", "--stdio"],
        install_windows: "winget install GitHub.CopilotCLI",
        install_unix: "npm install -g @github/copilot",
        docs_url: "https://docs.github.com/en/copilot",
    },
    OnboardingAgentEntry {
        id: "grok_build",
        display_name: "Grok Build",
        tier: OnboardingTier::More,
        summary: "xAI's Rust-based CLI agent with parallel sub-agents and native ACP.",
        binaries: &["grok"],
        acp_command: "grok",
        acp_args: &["--acp"],
        install_windows: "npm install -g @xai/grok-cli",
        install_unix: "curl -fsSL https://grok.com/install.sh | bash",
        docs_url: "https://docs.x.ai",
    },
    OnboardingAgentEntry {
        id: "mistral_vibe",
        display_name: "Mistral Vibe",
        tier: OnboardingTier::More,
        summary: "Mistral AI's supervised terminal agent with built-in vibe-acp.",
        binaries: &["vibe-acp", "vibe"],
        acp_command: "vibe-acp",
        acp_args: &[],
        install_windows: "pip install mistral-vibe",
        install_unix: "pip install mistral-vibe",
        docs_url: "https://docs.mistral.ai",
    },
    OnboardingAgentEntry {
        id: "hermes_agent",
        display_name: "Hermes Agent",
        tier: OnboardingTier::More,
        summary: "Nous Research's MIT agent with self-improving skills & hermes-acp.",
        binaries: &["hermes-acp", "hermes"],
        acp_command: "hermes-acp",
        acp_args: &[],
        install_windows: "pip install hermes-agent",
        install_unix: "pip install hermes-agent",
        docs_url: "https://hermes-agent.org",
    },
    OnboardingAgentEntry {
        id: "qwen_code",
        display_name: "Qwen Code",
        tier: OnboardingTier::More,
        summary: "Alibaba's Apache-2.0 multi-agent CLI with qwen serve & ACP support.",
        binaries: &["qwen"],
        acp_command: "qwen",
        acp_args: &["acp"],
        install_windows: "npm install -g @qwen-code/qwen-code",
        install_unix: "npm install -g @qwen-code/qwen-code",
        docs_url: "https://qwen.ai",
    },
    OnboardingAgentEntry {
        id: "openhands",
        display_name: "OpenHands",
        tier: OnboardingTier::More,
        summary: "Open-source sandboxed autonomous agent platform with native ACP.",
        binaries: &["openhands"],
        acp_command: "openhands",
        acp_args: &["acp"],
        install_windows: "pip install openhands",
        install_unix: "pip install openhands",
        docs_url: "https://openhands.dev",
    },
];

/// Safely scans `PATH` for known agent executables without spawning any child processes.
pub(crate) fn discover_installed_agents() -> Vec<DiscoveredAgentStatus> {
    let path_var = std::env::var_os("PATH");
    let paths: Vec<PathBuf> = path_var
        .as_deref()
        .map(|v| std::env::split_paths(v).collect())
        .unwrap_or_default();

    ONBOARDING_AGENT_CATALOG
        .iter()
        .map(|entry| {
            let found = find_first_binary_in_paths(entry.binaries, &paths);
            DiscoveredAgentStatus {
                id: entry.id,
                display_name: entry.display_name,
                tier: entry.tier,
                summary: entry.summary,
                installed: found.is_some(),
                executable_path: found.map(|p| p.to_string_lossy().into_owned()),
                acp_command: entry.acp_command,
                acp_args: entry.acp_args,
                install_windows: entry.install_windows,
                install_unix: entry.install_unix,
                docs_url: entry.docs_url,
            }
        })
        .collect()
}

fn find_first_binary_in_paths(binaries: &[&str], paths: &[PathBuf]) -> Option<PathBuf> {
    for bin in binaries {
        for dir in paths {
            if let Some(hit) = probe_binary_in_dir(dir, bin) {
                return Some(hit);
            }
        }
    }
    None
}

fn probe_binary_in_dir(dir: &Path, bin: &str) -> Option<PathBuf> {
    let direct = dir.join(bin);
    if direct.is_file() {
        return Some(direct);
    }
    #[cfg(windows)]
    {
        for ext in [".exe", ".cmd", ".bat"] {
            let candidate = dir.join(format!("{bin}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn onboarding_catalog_has_five_recommended_and_nine_more() {
        let recommended = ONBOARDING_AGENT_CATALOG
            .iter()
            .filter(|e| e.tier == OnboardingTier::Recommended)
            .count();
        let more = ONBOARDING_AGENT_CATALOG
            .iter()
            .filter(|e| e.tier == OnboardingTier::More)
            .count();
        assert_eq!(recommended, 5);
        assert_eq!(more, 9);
        for entry in ONBOARDING_AGENT_CATALOG {
            assert!(!entry.binaries.is_empty());
            assert!(!entry.install_windows.is_empty());
            assert!(!entry.install_unix.is_empty());
        }
    }

    #[test]
    fn discover_installed_agents_returns_full_catalog_without_panicking() {
        let discovered = discover_installed_agents();
        assert_eq!(discovered.len(), ONBOARDING_AGENT_CATALOG.len());
    }
}
