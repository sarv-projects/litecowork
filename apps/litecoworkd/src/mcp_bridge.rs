//! Local LiteCowork Gateway Bridge MCP server (stdio JSON-RPC 2.0).
//!
//! Exposes the 18 permanent LiteCowork Gateway tools defined in
//! `docs/CAPABILITY-FABRIC.md` so any MCP-capable native agent harness
//! (ACP `mcpServers`, OpenCode, Claude Code, Codex CLI, Gemini CLI) can
//! discover and call LiteCowork-mediated surfaces through one bounded bridge.
//!
//! Security boundary:
//! - Every consequential or ungranted operation fails closed with a typed
//!   `CapabilityFailure` (`NO_EFFECT`); this bridge never invents grants,
//!   approvals, installations, or verified completion.
//! - `litecowork.user.ask` rejects `APPROVAL` / `EXTERNAL_AUTHORIZATION`
//!   forms and rejects credential/secret-shaped fields with
//!   `SENSITIVE_INPUT_UNSUPPORTED`.
//! - Input framing is strictly bounded to `MAX_MCP_LINE_BYTES` per message.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

pub(crate) const MCP_PROTOCOL_VERSION: &str = "2026-07-28";
pub(crate) const SERVER_NAME: &str = "litecowork-gateway";
pub(crate) const MAX_MCP_LINE_BYTES: usize = 1_048_576;

pub(crate) const PERMANENT_GATEWAY_TOOLS: [&str; 18] = [
    "litecowork.capabilities.search",
    "litecowork.capabilities.describe",
    "litecowork.capabilities.activate",
    "litecowork.capabilities.invoke",
    "litecowork.capabilities.list_active",
    "litecowork.skills.search",
    "litecowork.skills.load",
    "litecowork.agents.search",
    "litecowork.agents.delegate",
    "litecowork.agents.status",
    "litecowork.agents.message",
    "litecowork.agents.cancel",
    "litecowork.task.read",
    "litecowork.task.update_plan",
    "litecowork.task.finish",
    "litecowork.artifacts.read",
    "litecowork.artifacts.publish",
    "litecowork.user.ask",
];

const SENSITIVE_FIELD_PATTERNS: [&str; 12] = [
    "password",
    "passphrase",
    "api_key",
    "apikey",
    "secret",
    "token",
    "private_key",
    "bearer",
    "cookie",
    "credential",
    "oauth",
    "ssn",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum BridgeScope {
    Conversation,
    TaskPlanning,
    AttemptExecution,
}

impl BridgeScope {
    pub(crate) fn as_cli_value(self) -> &'static str {
        match self {
            Self::Conversation => "conversation",
            Self::TaskPlanning => "task_planning",
            Self::AttemptExecution => "attempt_execution",
        }
    }

    fn parse_cli(value: &str) -> Option<Self> {
        match value {
            "conversation" | "CONVERSATION" => Some(Self::Conversation),
            "task_planning" | "TASK_PLANNING" => Some(Self::TaskPlanning),
            "attempt_execution" | "ATTEMPT_EXECUTION" => Some(Self::AttemptExecution),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BridgeConfig {
    pub data_dir: Option<PathBuf>,
    pub workspace_id: Option<String>,
    pub task_id: Option<String>,
    pub scope: BridgeScope,
}

impl Default for BridgeConfig {
    fn default() -> Self {
        Self {
            data_dir: None,
            workspace_id: None,
            task_id: None,
            scope: BridgeScope::Conversation,
        }
    }
}

/// Canonical ACP / native-harness `mcpServers` attachment descriptor for the
/// local LiteCowork Gateway Bridge MCP server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct McpServerAttachment {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<McpEnvVar>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct McpEnvVar {
    pub name: String,
    pub value: String,
}

impl McpServerAttachment {
    pub(crate) fn litecowork_bridge(
        daemon_executable: &Path,
        data_dir: Option<&Path>,
        workspace_id: Option<&str>,
        task_id: Option<&str>,
        scope: BridgeScope,
    ) -> Self {
        let mut args = vec![
            "mcp-bridge".to_owned(),
            "--scope".to_owned(),
            scope.as_cli_value().to_owned(),
        ];
        if let Some(dir) = data_dir {
            args.push("--data-dir".to_owned());
            args.push(dir.to_string_lossy().into_owned());
        }
        if let Some(workspace) = workspace_id {
            args.push("--workspace-id".to_owned());
            args.push(workspace.to_owned());
        }
        if let Some(task) = task_id {
            args.push("--task-id".to_owned());
            args.push(task.to_owned());
        }
        Self {
            name: SERVER_NAME.to_owned(),
            command: daemon_executable.to_string_lossy().into_owned(),
            args,
            env: Vec::new(),
        }
    }

    pub(crate) fn to_acp_value(&self) -> Value {
        serde_json::to_value(self).expect("McpServerAttachment is serializable")
    }

    /// Render an inline OpenCode `OPENCODE_CONFIG_CONTENT` JSON overlay that
    /// registers this local LiteCowork Gateway Bridge MCP server without
    /// modifying the user's native OpenCode configuration files.
    pub(crate) fn to_opencode_config_json(&self) -> String {
        let mut command = Vec::with_capacity(1 + self.args.len());
        command.push(self.command.clone());
        command.extend(self.args.iter().cloned());
        // Also pin the free OpenCode-native model in the overlay. The host
        // OpenRouter default is 402-quota on this machine; Conversation
        // dispatch keeps session model selection NOT_QUALIFIED, so the
        // native default must be a route that can complete a turn.
        json!({
            "model": "opencode/big-pickle",
            "mcp": {
                &self.name: {
                    "type": "local",
                    "command": command,
                    "enabled": true
                }
            }
        })
        .to_string()
    }
}

#[derive(Clone, Debug, Serialize)]
struct CapabilityFailure {
    code: &'static str,
    disposition: &'static str,
    recovery: &'static str,
    message: String,
}

fn tool_ok(payload: Value) -> Value {
    let text = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned());
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": payload,
        "isError": false
    })
}

fn tool_failure(failure: CapabilityFailure) -> Value {
    let payload = serde_json::to_value(&failure).unwrap_or_else(|_| json!({}));
    let text = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned());
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": payload,
        "isError": true
    })
}

fn tool_schema(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false
        }
    })
}

pub(crate) fn gateway_tool_definitions() -> Vec<Value> {
    vec![
        tool_schema(
            "litecowork.capabilities.search",
            "Search bounded Workspace-eligible capabilities without loading unactivated schemas.",
            json!({
                "query": { "type": "string", "maxLength": 256 },
                "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
            }),
            &[],
        ),
        tool_schema(
            "litecowork.capabilities.describe",
            "Describe a specific capability reference within the current session scope.",
            json!({ "capability_ref": { "type": "string", "minLength": 1, "maxLength": 512 } }),
            &["capability_ref"],
        ),
        tool_schema(
            "litecowork.capabilities.activate",
            "Request activation of an authorized capability under an active CapabilityGrant.",
            json!({
                "capability_ref": { "type": "string", "minLength": 1, "maxLength": 512 },
                "grant_id": { "type": "string", "minLength": 1, "maxLength": 200 }
            }),
            &["capability_ref", "grant_id"],
        ),
        tool_schema(
            "litecowork.capabilities.invoke",
            "Invoke an activated capability operation through LiteCowork's mediated Gateway.",
            json!({
                "activation_id": { "type": "string", "minLength": 1, "maxLength": 200 },
                "operation": { "type": "string", "minLength": 1, "maxLength": 200 },
                "args": { "type": "object" }
            }),
            &["activation_id", "operation"],
        ),
        tool_schema(
            "litecowork.capabilities.list_active",
            "List currently active capability activations for this session scope.",
            json!({}),
            &[],
        ),
        tool_schema(
            "litecowork.skills.search",
            "Search digest-verified LiteCowork HostSkills and eligible scoped skills.",
            json!({
                "query": { "type": "string", "maxLength": 256 },
                "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
            }),
            &[],
        ),
        tool_schema(
            "litecowork.skills.load",
            "Load bounded procedural guidance for a digest-verified skill reference.",
            json!({ "skill_ref": { "type": "string", "minLength": 1, "maxLength": 512 } }),
            &["skill_ref"],
        ),
        tool_schema(
            "litecowork.agents.search",
            "Inspect registered native agent modules and their observed conformance status.",
            json!({ "provider_key": { "type": "string", "maxLength": 128 } }),
            &[],
        ),
        tool_schema(
            "litecowork.agents.delegate",
            "Request bounded delegation to an eligible worker profile under an admitted Task Step.",
            json!({
                "task_id": { "type": "string", "minLength": 1, "maxLength": 200 },
                "step_id": { "type": "string", "minLength": 1, "maxLength": 200 },
                "agent_binding_id": { "type": "string", "minLength": 1, "maxLength": 200 }
            }),
            &["task_id", "step_id", "agent_binding_id"],
        ),
        tool_schema(
            "litecowork.agents.status",
            "Read observed status of a delegated Attempt.",
            json!({ "attempt_id": { "type": "string", "minLength": 1, "maxLength": 200 } }),
            &["attempt_id"],
        ),
        tool_schema(
            "litecowork.agents.message",
            "Send a bounded steering note to a delegated Attempt.",
            json!({
                "attempt_id": { "type": "string", "minLength": 1, "maxLength": 200 },
                "message": { "type": "string", "minLength": 1, "maxLength": 4096 }
            }),
            &["attempt_id", "message"],
        ),
        tool_schema(
            "litecowork.agents.cancel",
            "Request cancellation of an active delegated Attempt.",
            json!({ "attempt_id": { "type": "string", "minLength": 1, "maxLength": 200 } }),
            &["attempt_id"],
        ),
        tool_schema(
            "litecowork.task.read",
            "Read durable Task metadata within the bound Workspace scope.",
            json!({ "task_id": { "type": "string", "minLength": 1, "maxLength": 200 } }),
            &["task_id"],
        ),
        tool_schema(
            "litecowork.task.update_plan",
            "Propose a structured Task plan update for explicit owner review.",
            json!({
                "task_id": { "type": "string", "minLength": 1, "maxLength": 200 },
                "steps": { "type": "array", "items": { "type": "object" } }
            }),
            &["task_id", "steps"],
        ),
        tool_schema(
            "litecowork.task.finish",
            "Submit a completion candidate for independent LiteCowork verification.",
            json!({
                "task_id": { "type": "string", "minLength": 1, "maxLength": 200 },
                "summary": { "type": "string", "minLength": 1, "maxLength": 4096 }
            }),
            &["task_id", "summary"],
        ),
        tool_schema(
            "litecowork.artifacts.read",
            "Read durable Artifact metadata within the bound Workspace scope.",
            json!({ "artifact_id": { "type": "string", "minLength": 1, "maxLength": 200 } }),
            &["artifact_id"],
        ),
        tool_schema(
            "litecowork.artifacts.publish",
            "Propose publishing a typed Artifact revision through LiteCowork's Artifact owner.",
            json!({
                "title": { "type": "string", "minLength": 1, "maxLength": 256 },
                "media_type": { "type": "string", "minLength": 1, "maxLength": 128 },
                "content_digest": { "type": "string", "pattern": "^sha256:[a-f0-9]{64}$" }
            }),
            &["title", "media_type"],
        ),
        tool_schema(
            "litecowork.user.ask",
            "Request non-sensitive user input (QUESTION, DECISION, or RESOURCE_SELECTION only; never credentials or approvals).",
            json!({
                "kind": { "type": "string", "enum": ["QUESTION", "DECISION", "RESOURCE_SELECTION"] },
                "prompt": { "type": "string", "minLength": 1, "maxLength": 2048 },
                "fields": { "type": "array", "items": { "type": "object" } }
            }),
            &["kind", "prompt"],
        ),
    ]
}

fn contains_sensitive_pattern(value: &Value) -> bool {
    match value {
        Value::String(text) => {
            let lower = text.to_ascii_lowercase();
            SENSITIVE_FIELD_PATTERNS.iter().any(|pat| lower.contains(pat))
        }
        Value::Array(items) => items.iter().any(contains_sensitive_pattern),
        Value::Object(map) => map.iter().any(|(k, v)| {
            let lower = k.to_ascii_lowercase();
            SENSITIVE_FIELD_PATTERNS.iter().any(|pat| lower.contains(pat))
                || contains_sensitive_pattern(v)
        }),
        _ => false,
    }
}

pub(crate) struct McpBridgeServer {
    config: BridgeConfig,
    initialized: bool,
}

impl McpBridgeServer {
    pub(crate) fn new(config: BridgeConfig) -> Self {
        Self {
            config,
            initialized: false,
        }
    }

    pub(crate) fn handle_line(&mut self, line: &str) -> Option<Value> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }
        let message: Value = match serde_json::from_str(trimmed) {
            Ok(value) => value,
            Err(_) => {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": "Parse error" }
                }));
            }
        };
        let id = message.get("id").cloned();
        let method = match message.get("method").and_then(Value::as_str) {
            Some(method) => method,
            None => {
                return id.map(|req_id| {
                    json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": { "code": -32600, "message": "Invalid Request" }
                    })
                });
            }
        };
        let params = message.get("params").cloned().unwrap_or_else(|| json!({}));

        // JSON-RPC notifications have no id and produce no response.
        if id.is_none() {
            if method == "notifications/initialized" {
                self.initialized = true;
            }
            return None;
        }
        let req_id = id.expect("checked Some");

        match method {
            "initialize" => {
                self.initialized = true;
                Some(json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": {
                        "protocolVersion": MCP_PROTOCOL_VERSION,
                        "capabilities": {
                            "tools": { "listChanged": false }
                        },
                        "serverInfo": {
                            "name": SERVER_NAME,
                            "version": env!("CARGO_PKG_VERSION")
                        }
                    }
                }))
            }
            "ping" => Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {}
            })),
            "tools/list" => Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "tools": gateway_tool_definitions()
                }
            })),
            "tools/call" => {
                let tool_name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let result = self.dispatch_tool(tool_name, &args);
                Some(json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": result
                }))
            }
            _ => Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": { "code": -32601, "message": format!("Method not found: {method}") }
            })),
        }
    }

    fn dispatch_tool(&self, name: &str, args: &Value) -> Value {
        if !args.is_object() {
            return tool_failure(CapabilityFailure {
                code: "INVALID_ARGUMENT",
                disposition: "NO_EFFECT",
                recovery: "REPLAN",
                message: "Tool arguments must be a JSON object".to_owned(),
            });
        }
        match name {
            "litecowork.capabilities.search" => tool_ok(json!({
                "scope": self.config.scope,
                "workspace_id": self.config.workspace_id,
                "items": [],
                "note": "No activated capability catalog entries are bound to this session scope."
            })),
            "litecowork.capabilities.list_active" => tool_ok(json!({
                "scope": self.config.scope,
                "workspace_id": self.config.workspace_id,
                "activations": []
            })),
            "litecowork.capabilities.describe" => tool_failure(CapabilityFailure {
                code: "CAPABILITY_NOT_FOUND",
                disposition: "NO_EFFECT",
                recovery: "DISCOVER_ALTERNATIVE",
                message: "Capability reference is not resolved or authorized in this session scope"
                    .to_owned(),
            }),
            "litecowork.capabilities.activate" | "litecowork.capabilities.invoke" => {
                tool_failure(CapabilityFailure {
                    code: "CAPABILITY_GRANT_REQUIRED",
                    disposition: "NO_EFFECT",
                    recovery: "REQUEST_APPROVAL",
                    message: "Mediated capability activation/invocation requires an admitted CapabilityGrant and active Runtime lease"
                        .to_owned(),
                })
            }
            "litecowork.skills.search" => tool_ok(json!({
                "scope": self.config.scope,
                "items": [],
                "note": "No scoped skills are currently pinned for this session."
            })),
            "litecowork.skills.load" => tool_failure(CapabilityFailure {
                code: "SKILL_NOT_FOUND",
                disposition: "NO_EFFECT",
                recovery: "DISCOVER_ALTERNATIVE",
                message: "Requested skill reference is not digest-pinned in this session scope"
                    .to_owned(),
            }),
            "litecowork.agents.search" => {
                let filter = args.get("provider_key").and_then(Value::as_str);
                let rows: Vec<Value> =
                    crate::agents::provider_conformance::provider_conformance_matrix()
                        .iter()
                        .filter(|row| {
                            filter
                                .map(|k| {
                                    row.registry_agent_id.eq_ignore_ascii_case(k)
                                        || row.module_id.eq_ignore_ascii_case(k)
                                })
                                .unwrap_or(true)
                        })
                        .map(|row| {
                            json!({
                                "module_id": row.module_id,
                                "module_version": row.module_version,
                                "registry_agent_id": row.registry_agent_id,
                                "protocol": row.protocol,
                                "production_dispatchable": row.production_dispatchable,
                                "conversation_dispatch": format!("{:?}", row.dimensions.conversation_dispatch),
                                "protocol_version": format!("{:?}", row.dimensions.protocol_version),
                                "permission_allow_deny_defer": format!("{:?}", row.dimensions.permission_allow_deny_defer),
                            })
                        })
                        .collect();
                tool_ok(json!({
                    "scope": self.config.scope,
                    "agents": rows
                }))
            }
            "litecowork.agents.delegate"
            | "litecowork.agents.status"
            | "litecowork.agents.message"
            | "litecowork.agents.cancel" => tool_failure(CapabilityFailure {
                code: "DELEGATION_UNAVAILABLE",
                disposition: "NO_EFFECT",
                recovery: "STOP",
                message: "Multi-agent delegation requires an admitted Task Attempt and authorized worker profile"
                    .to_owned(),
            }),
            "litecowork.task.read" => tool_failure(CapabilityFailure {
                code: "TASK_SCOPE_UNAVAILABLE",
                disposition: "NO_EFFECT",
                recovery: "STOP",
                message: "No durable Task store scope is attached to this MCP bridge session"
                    .to_owned(),
            }),
            "litecowork.task.update_plan" => tool_failure(CapabilityFailure {
                code: "PLAN_APPROVAL_REQUIRED",
                disposition: "NO_EFFECT",
                recovery: "REQUEST_APPROVAL",
                message: "Task plan revisions must be staged and accepted through the authenticated Operator review path"
                    .to_owned(),
            }),
            "litecowork.task.finish" => tool_failure(CapabilityFailure {
                code: "VERIFICATION_REQUIRED",
                disposition: "NO_EFFECT",
                recovery: "STOP",
                message: "Agents cannot self-certify Task completion; independent LiteCowork verification is required"
                    .to_owned(),
            }),
            "litecowork.artifacts.read" => tool_failure(CapabilityFailure {
                code: "ARTIFACT_SCOPE_UNAVAILABLE",
                disposition: "NO_EFFECT",
                recovery: "STOP",
                message: "No durable Artifact store scope is attached to this MCP bridge session"
                    .to_owned(),
            }),
            "litecowork.artifacts.publish" => tool_failure(CapabilityFailure {
                code: "ARTIFACT_GRANT_REQUIRED",
                disposition: "NO_EFFECT",
                recovery: "REQUEST_APPROVAL",
                message: "Publishing an Artifact requires an authorized Workspace/Task write scope"
                    .to_owned(),
            }),
            "litecowork.user.ask" => self.handle_user_ask(args),
            _ => tool_failure(CapabilityFailure {
                code: "UNKNOWN_TOOL",
                disposition: "NO_EFFECT",
                recovery: "REPLAN",
                message: format!("Unknown LiteCowork Gateway tool: {name}"),
            }),
        }
    }

    fn handle_user_ask(&self, args: &Value) -> Value {
        let kind = args.get("kind").and_then(Value::as_str).unwrap_or("");
        if !matches!(kind, "QUESTION" | "DECISION" | "RESOURCE_SELECTION") {
            return tool_failure(CapabilityFailure {
                code: "INVALID_ARGUMENT",
                disposition: "NO_EFFECT",
                recovery: "REPLAN",
                message: "litecowork.user.ask accepts only QUESTION, DECISION, or RESOURCE_SELECTION (never APPROVAL or EXTERNAL_AUTHORIZATION)"
                    .to_owned(),
            });
        }
        if contains_sensitive_pattern(args) {
            return tool_failure(CapabilityFailure {
                code: "SENSITIVE_INPUT_UNSUPPORTED",
                disposition: "NO_EFFECT",
                recovery: "STOP",
                message: "Credentials, tokens, and secrets cannot be requested via litecowork.user.ask; use the owning Connection/SecretStore flow"
                    .to_owned(),
            });
        }
        tool_failure(CapabilityFailure {
            code: "USER_ASK_HOST_UNBOUND",
            disposition: "NO_EFFECT",
            recovery: "STOP",
            message: "No interactive desktop UserRequest channel is attached to this stdio bridge session"
                .to_owned(),
        })
    }

    pub(crate) fn serve_stdio<R: BufRead, W: Write>(
        &mut self,
        mut reader: R,
        mut writer: W,
    ) -> io::Result<()> {
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let mut limited = (&mut reader).take((MAX_MCP_LINE_BYTES + 1) as u64);
            let bytes = limited.read_until(b'\n', &mut buf)?;
            if bytes == 0 {
                break;
            }
            if buf.len() > MAX_MCP_LINE_BYTES {
                // Drain until end of line so framing stays synchronized, then fail closed.
                let mut discard = Vec::new();
                if !buf.ends_with(b"\n") {
                    let _ = reader.read_until(b'\n', &mut discard);
                }
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32600, "message": "Request line exceeds maximum size" }
                });
                writeln!(writer, "{err}")?;
                writer.flush()?;
                continue;
            }
            let line = String::from_utf8_lossy(&buf);
            if let Some(response) = self.handle_line(&line) {
                writeln!(writer, "{response}")?;
                writer.flush()?;
            }
        }
        Ok(())
    }
}

pub(crate) fn run_cli(args: &[String]) -> ExitCode {
    let mut config = BridgeConfig::default();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--help" | "-h" => {
                println!(
                    "litecoworkd mcp-bridge — local LiteCowork Gateway MCP stdio server\n\nUSAGE:\n    litecoworkd mcp-bridge [--scope <conversation|task_planning|attempt_execution>] [--data-dir <dir>] [--workspace-id <id>] [--task-id <id>]"
                );
                return ExitCode::SUCCESS;
            }
            "--data-dir" => {
                let Some(val) = args.get(index + 1) else {
                    eprintln!("litecoworkd mcp-bridge: --data-dir requires a value");
                    return ExitCode::from(2);
                };
                config.data_dir = Some(PathBuf::from(val));
                index += 2;
            }
            "--workspace-id" => {
                let Some(val) = args.get(index + 1) else {
                    eprintln!("litecoworkd mcp-bridge: --workspace-id requires a value");
                    return ExitCode::from(2);
                };
                config.workspace_id = Some(val.clone());
                index += 2;
            }
            "--task-id" => {
                let Some(val) = args.get(index + 1) else {
                    eprintln!("litecoworkd mcp-bridge: --task-id requires a value");
                    return ExitCode::from(2);
                };
                config.task_id = Some(val.clone());
                index += 2;
            }
            "--scope" => {
                let Some(val) = args.get(index + 1) else {
                    eprintln!("litecoworkd mcp-bridge: --scope requires a value");
                    return ExitCode::from(2);
                };
                let Some(scope) = BridgeScope::parse_cli(val) else {
                    eprintln!("litecoworkd mcp-bridge: invalid --scope '{val}'");
                    return ExitCode::from(2);
                };
                config.scope = scope;
                index += 2;
            }
            other => {
                eprintln!("litecoworkd mcp-bridge: unsupported argument '{other}'");
                return ExitCode::from(2);
            }
        }
    }

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut server = McpBridgeServer::new(config);
    match server.serve_stdio(stdin.lock(), stdout.lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("litecoworkd mcp-bridge: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn mcp_bridge_initialize_and_lists_all_18_permanent_gateway_tools() {
        let mut server = McpBridgeServer::new(BridgeConfig::default());
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2026-07-28"}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
            "\n"
        );
        let mut output = Vec::new();
        server
            .serve_stdio(Cursor::new(input.as_bytes()), &mut output)
            .expect("serve stdio");
        let lines: Vec<Value> = String::from_utf8(output)
            .expect("utf8")
            .lines()
            .map(|l| serde_json::from_str(l).expect("json"))
            .collect();
        assert_eq!(lines.len(), 3, "notification must not emit a response");
        assert_eq!(lines[0]["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);
        assert_eq!(lines[0]["result"]["serverInfo"]["name"], SERVER_NAME);
        assert_eq!(lines[1]["id"], 2);

        let tools = lines[2]["result"]["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 18);
        let names: Vec<&str> = tools
            .iter()
            .map(|t| t["name"].as_str().expect("tool name"))
            .collect();
        assert_eq!(names, PERMANENT_GATEWAY_TOOLS.to_vec());
        for tool in tools {
            assert_eq!(tool["inputSchema"]["additionalProperties"], json!(false));
        }
    }

    #[test]
    fn mcp_bridge_agents_search_returns_conformance_matrix_and_mutations_fail_closed() {
        let mut server = McpBridgeServer::new(BridgeConfig::default());

        let agents = server
            .handle_line(
                r#"{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"litecowork.agents.search","arguments":{}}}"#,
            )
            .expect("response");
        assert_eq!(agents["result"]["isError"], json!(false));
        let listed = agents["result"]["structuredContent"]["agents"]
            .as_array()
            .expect("agents list");
        assert!(!listed.is_empty());
        assert!(listed.iter().any(|row| {
            row["registry_agent_id"] == "opencode" && row["production_dispatchable"] == json!(true)
        }));

        let invoke = server
            .handle_line(
                r#"{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"litecowork.capabilities.invoke","arguments":{"activation_id":"act-1","operation":"write"}}}"#,
            )
            .expect("response");
        assert_eq!(invoke["result"]["isError"], json!(true));
        assert_eq!(
            invoke["result"]["structuredContent"]["code"],
            "CAPABILITY_GRANT_REQUIRED"
        );
        assert_eq!(
            invoke["result"]["structuredContent"]["disposition"],
            "NO_EFFECT"
        );

        let finish = server
            .handle_line(
                r#"{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"litecowork.task.finish","arguments":{"task_id":"t-1","summary":"done"}}}"#,
            )
            .expect("response");
        assert_eq!(finish["result"]["isError"], json!(true));
        assert_eq!(
            finish["result"]["structuredContent"]["code"],
            "VERIFICATION_REQUIRED"
        );
    }

    #[test]
    fn mcp_bridge_user_ask_blocks_credentials_and_approvals() {
        let mut server = McpBridgeServer::new(BridgeConfig::default());

        let cred = server
            .handle_line(
                r#"{"jsonrpc":"2.0","id":20,"method":"tools/call","params":{"name":"litecowork.user.ask","arguments":{"kind":"QUESTION","prompt":"Please enter your API_KEY","fields":[{"name":"api_key"}]}}}"#,
            )
            .expect("response");
        assert_eq!(cred["result"]["isError"], json!(true));
        assert_eq!(
            cred["result"]["structuredContent"]["code"],
            "SENSITIVE_INPUT_UNSUPPORTED"
        );

        let approval = server
            .handle_line(
                r#"{"jsonrpc":"2.0","id":21,"method":"tools/call","params":{"name":"litecowork.user.ask","arguments":{"kind":"APPROVAL","prompt":"Approve this"}}}"#,
            )
            .expect("response");
        assert_eq!(approval["result"]["isError"], json!(true));
        assert_eq!(
            approval["result"]["structuredContent"]["code"],
            "INVALID_ARGUMENT"
        );
    }

    #[test]
    fn mcp_bridge_oversized_frame_fails_closed() {
        let mut server = McpBridgeServer::new(BridgeConfig::default());
        let huge = format!("{}\n", "x".repeat(MAX_MCP_LINE_BYTES + 16));
        let mut output = Vec::new();
        server
            .serve_stdio(Cursor::new(huge.as_bytes()), &mut output)
            .expect("serve oversized");
        let resp: Value = serde_json::from_slice(&output).expect("error json");
        assert_eq!(resp["error"]["code"], -32600);
    }

    #[test]
    fn mcp_server_attachment_formats_acp_descriptor() {
        let attachment = McpServerAttachment::litecowork_bridge(
            Path::new("/usr/local/bin/litecoworkd"),
            Some(Path::new("/var/lib/litecowork")),
            Some("ws-1"),
            None,
            BridgeScope::Conversation,
        );
        let value = attachment.to_acp_value();
        assert_eq!(value["name"], SERVER_NAME);
        assert_eq!(value["command"], "/usr/local/bin/litecoworkd");
        assert_eq!(
            value["args"],
            json!([
                "mcp-bridge",
                "--scope",
                "conversation",
                "--data-dir",
                "/var/lib/litecowork",
                "--workspace-id",
                "ws-1"
            ])
        );
        assert_eq!(value["env"], json!([]));

        let opencode_json: Value =
            serde_json::from_str(&attachment.to_opencode_config_json()).expect("valid json");
        assert_eq!(opencode_json["mcp"][SERVER_NAME]["type"], "local");
        assert_eq!(opencode_json["mcp"][SERVER_NAME]["enabled"], json!(true));
        assert_eq!(
            opencode_json["mcp"][SERVER_NAME]["command"],
            json!([
                "/usr/local/bin/litecoworkd",
                "mcp-bridge",
                "--scope",
                "conversation",
                "--data-dir",
                "/var/lib/litecowork",
                "--workspace-id",
                "ws-1"
            ])
        );
    }
}
