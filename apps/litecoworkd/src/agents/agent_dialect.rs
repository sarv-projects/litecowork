//! Phase C static provider registry, `AgentDialect` abstraction, and
//! deterministic `SessionReplayCassette` for black-box provider conformance.
//!
//! Covers the V1 First-Release Provider Trio (OpenCode, Codex CLI, Devin CLI)
//! plus Tier-2 native/ACP CLIs (Claude Code `stream-json`, Antigravity CLI,
//! Cline CLI, Kimi Code CLI, Muse Code, Gemini CLI, Copilot CLI, Goose CLI).

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum ProviderTier {
    V1Trio,
    Tier2,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum DialectWireProtocol {
    OpenCodeHttpSse,
    CodexAppServerJsonRpc,
    AcpStdioV1,
    ClaudeStreamJson,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct AgentDialectSpec {
    pub id: &'static str,
    pub display_name: &'static str,
    pub tier: ProviderTier,
    pub protocol: DialectWireProtocol,
    pub executable: &'static str,
    pub launch_args: &'static [&'static str],
    pub native_login_args: &'static [&'static str],
    pub supports_runtime_model_switch: bool,
    pub supports_idle_compact_command: bool,
}

/// Static compiled-in provider dialect registry (no dynamic code loading).
pub(crate) const STATIC_AGENT_DIALECTS: &[AgentDialectSpec] = &[
    // --- V1 First-Release Provider Trio ---
    AgentDialectSpec {
        id: "opencode",
        display_name: "OpenCode",
        tier: ProviderTier::V1Trio,
        protocol: DialectWireProtocol::OpenCodeHttpSse,
        executable: "opencode",
        launch_args: &["serve"],
        native_login_args: &["auth", "login"],
        supports_runtime_model_switch: true,
        supports_idle_compact_command: true,
    },
    AgentDialectSpec {
        id: "codex",
        display_name: "OpenAI Codex CLI",
        tier: ProviderTier::V1Trio,
        protocol: DialectWireProtocol::CodexAppServerJsonRpc,
        executable: "codex",
        launch_args: &["app-server"],
        native_login_args: &["login"],
        supports_runtime_model_switch: true,
        supports_idle_compact_command: true,
    },
    AgentDialectSpec {
        id: "devin",
        display_name: "Devin CLI",
        tier: ProviderTier::V1Trio,
        protocol: DialectWireProtocol::AcpStdioV1,
        executable: "devin",
        launch_args: &["acp"],
        native_login_args: &["auth", "login"],
        supports_runtime_model_switch: true,
        supports_idle_compact_command: true,
    },
    // --- Tier-2 Native & ACP CLIs ---
    AgentDialectSpec {
        id: "claude_code",
        display_name: "Claude Code (stream-json)",
        tier: ProviderTier::Tier2,
        protocol: DialectWireProtocol::ClaudeStreamJson,
        executable: "claude",
        launch_args: &["-p", "--output-format", "stream-json", "--verbose"],
        native_login_args: &["login"],
        supports_runtime_model_switch: true,
        supports_idle_compact_command: true,
    },
    AgentDialectSpec {
        id: "antigravity",
        display_name: "Google Antigravity CLI",
        tier: ProviderTier::Tier2,
        protocol: DialectWireProtocol::AcpStdioV1,
        executable: "agy",
        launch_args: &["acp"],
        native_login_args: &["acp", "--login"],
        supports_runtime_model_switch: true,
        supports_idle_compact_command: false,
    },
    AgentDialectSpec {
        id: "cline",
        display_name: "Cline CLI",
        tier: ProviderTier::Tier2,
        protocol: DialectWireProtocol::AcpStdioV1,
        executable: "cline",
        launch_args: &["--acp"],
        native_login_args: &["auth"],
        supports_runtime_model_switch: true,
        supports_idle_compact_command: false,
    },
    AgentDialectSpec {
        id: "kimi_code",
        display_name: "Kimi Code CLI",
        tier: ProviderTier::Tier2,
        protocol: DialectWireProtocol::AcpStdioV1,
        executable: "kimi",
        launch_args: &["acp"],
        native_login_args: &["login"],
        supports_runtime_model_switch: true,
        supports_idle_compact_command: false,
    },
    AgentDialectSpec {
        id: "muse_code",
        display_name: "Muse Code",
        tier: ProviderTier::Tier2,
        protocol: DialectWireProtocol::AcpStdioV1,
        executable: "muse",
        launch_args: &["acp"],
        native_login_args: &[],
        supports_runtime_model_switch: false,
        supports_idle_compact_command: false,
    },
    AgentDialectSpec {
        id: "gemini_cli",
        display_name: "Gemini CLI",
        tier: ProviderTier::Tier2,
        protocol: DialectWireProtocol::AcpStdioV1,
        executable: "gemini",
        launch_args: &["--experimental-acp"],
        native_login_args: &[],
        supports_runtime_model_switch: true,
        supports_idle_compact_command: false,
    },
    AgentDialectSpec {
        id: "copilot",
        display_name: "GitHub Copilot CLI",
        tier: ProviderTier::Tier2,
        protocol: DialectWireProtocol::AcpStdioV1,
        executable: "copilot",
        launch_args: &["--acp"],
        native_login_args: &["login"],
        supports_runtime_model_switch: false,
        supports_idle_compact_command: false,
    },
    AgentDialectSpec {
        id: "goose",
        display_name: "Goose CLI",
        tier: ProviderTier::Tier2,
        protocol: DialectWireProtocol::AcpStdioV1,
        executable: "goose",
        launch_args: &["acp"],
        native_login_args: &["configure"],
        supports_runtime_model_switch: true,
        supports_idle_compact_command: false,
    },
];

pub(crate) fn find_agent_dialect(id: &str) -> Option<&'static AgentDialectSpec> {
    let normalized = id.trim().to_ascii_lowercase();
    STATIC_AGENT_DIALECTS
        .iter()
        .find(|spec| spec.id == normalized)
}

/// Normalized event emitted when parsing Claude Code `--output-format stream-json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum ClaudeStreamJsonEvent {
    SessionInit { session_id: String, model: Option<String> },
    TextDelta { text: String },
    ToolUse { call_id: String, name: String },
    TurnResult { is_error: bool, result_text: Option<String> },
    Ignored,
}

/// Parse one NDJSON line from native Rust Claude Code `stream-json` output.
pub(crate) fn parse_claude_stream_json_line(line: &str) -> Option<ClaudeStreamJsonEvent> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    let event_type = value.get("type").and_then(Value::as_str)?;
    match event_type {
        "system" if value.get("subtype").and_then(Value::as_str) == Some("init") => {
            let session_id = value.get("session_id")?.as_str()?.to_owned();
            let model = value.get("model").and_then(Value::as_str).map(str::to_owned);
            Some(ClaudeStreamJsonEvent::SessionInit { session_id, model })
        }
        "assistant" => {
            let content = value.get("message")?.get("content")?.as_array()?;
            for block in content {
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(text) = block.get("text").and_then(Value::as_str) {
                            return Some(ClaudeStreamJsonEvent::TextDelta {
                                text: text.to_owned(),
                            });
                        }
                    }
                    Some("tool_use") => {
                        let call_id = block.get("id")?.as_str()?.to_owned();
                        let name = block.get("name")?.as_str()?.to_owned();
                        return Some(ClaudeStreamJsonEvent::ToolUse { call_id, name });
                    }
                    _ => {}
                }
            }
            Some(ClaudeStreamJsonEvent::Ignored)
        }
        "result" => {
            let is_error = value
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let result_text = value
                .get("result")
                .and_then(Value::as_str)
                .map(str::to_owned);
            Some(ClaudeStreamJsonEvent::TurnResult {
                is_error,
                result_text,
            })
        }
        _ => Some(ClaudeStreamJsonEvent::Ignored),
    }
}

/// Deterministic black-box replay cassette for offline provider conformance testing.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct CassetteFrame {
    pub direction: String, // "IN" | "OUT"
    pub offset_ms: u64,
    pub payload: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct SessionReplayCassette {
    pub schema_version: u32,
    pub dialect_id: String,
    pub cli_version: String,
    pub frames: Vec<CassetteFrame>,
}

impl SessionReplayCassette {
    pub(crate) fn new(dialect_id: &str, cli_version: &str) -> Self {
        Self {
            schema_version: 1,
            dialect_id: dialect_id.to_owned(),
            cli_version: cli_version.to_owned(),
            frames: Vec::new(),
        }
    }

    pub(crate) fn record(&mut self, direction: &str, offset_ms: u64, payload: &str) {
        self.frames.push(CassetteFrame {
            direction: direction.to_owned(),
            offset_ms,
            payload: payload.to_owned(),
        });
    }

    pub(crate) fn inbound_lines(&self) -> Vec<&str> {
        self.frames
            .iter()
            .filter(|f| f.direction == "IN")
            .map(|f| f.payload.as_str())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_registry_contains_v1_trio_and_tier2_dialects() {
        for id in ["opencode", "codex", "devin"] {
            let spec = find_agent_dialect(id).expect("v1 trio dialect");
            assert_eq!(spec.tier, ProviderTier::V1Trio);
        }
        for id in [
            "claude_code",
            "antigravity",
            "cline",
            "kimi_code",
            "muse_code",
            "gemini_cli",
            "copilot",
            "goose",
        ] {
            let spec = find_agent_dialect(id).expect("tier 2 dialect");
            assert_eq!(spec.tier, ProviderTier::Tier2);
        }
    }

    #[test]
    fn claude_stream_json_parser_and_replay_cassette_work_deterministically() {
        let mut cassette = SessionReplayCassette::new("claude_code", "2.1.0");
        cassette.record(
            "IN",
            0,
            r#"{"type":"system","subtype":"init","session_id":"ses_1","model":"claude-sonnet-4-6"}"#,
        );
        cassette.record(
            "IN",
            15,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Hello world"}]}}"#,
        );
        cassette.record(
            "IN",
            30,
            r#"{"type":"result","is_error":false,"result":"Hello world"}"#,
        );

        let parsed: Vec<_> = cassette
            .inbound_lines()
            .into_iter()
            .filter_map(parse_claude_stream_json_line)
            .collect();
        assert_eq!(parsed.len(), 3);
        assert!(matches!(
            &parsed[0],
            ClaudeStreamJsonEvent::SessionInit { session_id, .. } if session_id == "ses_1"
        ));
        assert!(matches!(
            &parsed[1],
            ClaudeStreamJsonEvent::TextDelta { text } if text == "Hello world"
        ));
        assert!(matches!(
            &parsed[2],
            ClaudeStreamJsonEvent::TurnResult { is_error: false, .. }
        ));
    }
}
