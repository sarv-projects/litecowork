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

use operator_ipc::{InFlightBodyBudget, LogicalHeader, PROTOCOL_VERSION, RequestFrame, RequestHeader};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fmt;
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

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
        let mut overlay = serde_json::Map::new();
        // Honor explicit host model override only when requested via environment;
        // never silently override the user's native OpenCode model configuration.
        if let Ok(model) = std::env::var("LITECOWORK_OPENCODE_MODEL") {
            let trimmed = model.trim();
            if !trimmed.is_empty() {
                overlay.insert("model".to_owned(), Value::String(trimmed.to_owned()));
            }
        }
        overlay.insert(
            "mcp".to_owned(),
            json!({
                &self.name: {
                    "type": "local",
                    "command": command,
                    "enabled": true
                }
            }),
        );
        Value::Object(overlay).to_string()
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

const BRIDGE_IPC_BODY_BUDGET_BYTES: usize = 16 * 1024 * 1024;
const MAX_BRIDGE_QUERY_BYTES: usize = 256;
const MAX_BRIDGE_ID_BYTES: usize = 512;
const DEFAULT_BRIDGE_SEARCH_LIMIT: u64 = 20;
const MAX_BRIDGE_SEARCH_LIMIT: u64 = 50;

#[derive(Clone, Debug)]
struct OperatorHttpResponse {
    status: u16,
    body: Value,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum OperatorIpcError {
    Unavailable(String),
    Protocol(String),
}

impl fmt::Display for OperatorIpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(msg) => write!(f, "operator unavailable: {msg}"),
            Self::Protocol(msg) => write!(f, "operator protocol error: {msg}"),
        }
    }
}

trait OperatorTransport: Send + Sync {
    fn get_json(
        &self,
        path_and_query: &str,
        workspace_id: Option<&str>,
    ) -> Result<OperatorHttpResponse, OperatorIpcError>;
}

struct LocalOperatorIpcClient {
    data_dir: PathBuf,
    budget: Arc<InFlightBodyBudget>,
    next_request_seq: AtomicU64,
    runtime: Mutex<Option<tokio::runtime::Runtime>>,
}

impl LocalOperatorIpcClient {
    fn new(data_dir: PathBuf) -> Result<Self, OperatorIpcError> {
        let budget = InFlightBodyBudget::new(BRIDGE_IPC_BODY_BUDGET_BYTES)
            .map_err(|e| OperatorIpcError::Protocol(e.to_string()))?;
        Ok(Self {
            data_dir,
            budget,
            next_request_seq: AtomicU64::new(1),
            runtime: Mutex::new(None),
        })
    }

    fn run_async<F, T>(&self, future: F) -> Result<T, OperatorIpcError>
    where
        F: std::future::Future<Output = Result<T, OperatorIpcError>> + Send,
        T: Send,
    {
        if tokio::runtime::Handle::try_current().is_ok() {
            return std::thread::scope(|scope| {
                let handle = scope.spawn(move || {
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_io()
                        .enable_time()
                        .build()
                        .map_err(|e| OperatorIpcError::Unavailable(e.to_string()))?;
                    rt.block_on(future)
                });
                handle.join().unwrap_or_else(|_| {
                    Err(OperatorIpcError::Unavailable(
                        "local IPC worker thread panicked".to_owned(),
                    ))
                })
            });
        }
        let mut guard = self.runtime.lock().map_err(|_| {
            OperatorIpcError::Unavailable("local IPC runtime lock poisoned".to_owned())
        })?;
        if guard.is_none() {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .enable_time()
                .build()
                .map_err(|e| OperatorIpcError::Unavailable(e.to_string()))?;
            *guard = Some(rt);
        }
        let rt = guard.as_ref().expect("runtime initialized above");
        rt.block_on(future)
    }
}

#[cfg(windows)]
async fn execute_local_ipc_get(
    data_dir: PathBuf,
    frame: RequestFrame,
    budget: Arc<InFlightBodyBudget>,
) -> Result<operator_ipc::ResponseFrame, OperatorIpcError> {
    let endpoint = operator_ipc::windows::WindowsEndpoint::derive(&data_dir)
        .map_err(|e| OperatorIpcError::Unavailable(e.to_string()))?;
    let mut conn = endpoint
        .connect()
        .await
        .map_err(|e| OperatorIpcError::Unavailable(e.to_string()))?;
    conn.write_request(&frame)
        .await
        .map_err(|e| OperatorIpcError::Unavailable(e.to_string()))?;
    conn.read_response(&budget)
        .await
        .map_err(|e| OperatorIpcError::Protocol(e.to_string()))
}

#[cfg(unix)]
async fn execute_local_ipc_get(
    data_dir: PathBuf,
    frame: RequestFrame,
    budget: Arc<InFlightBodyBudget>,
) -> Result<operator_ipc::ResponseFrame, OperatorIpcError> {
    let endpoint = operator_ipc::unix::UnixEndpoint::derive(&data_dir)
        .map_err(|e| OperatorIpcError::Unavailable(e.to_string()))?;
    let expected_uid = rustix::process::geteuid().as_raw();
    let mut conn = endpoint
        .connect(|peer| peer.uid == expected_uid)
        .await
        .map_err(|e| OperatorIpcError::Unavailable(e.to_string()))?;
    conn.write_request(&frame)
        .await
        .map_err(|e| OperatorIpcError::Unavailable(e.to_string()))?;
    conn.read_response(&budget)
        .await
        .map_err(|e| OperatorIpcError::Protocol(e.to_string()))
}

#[cfg(not(any(windows, unix)))]
async fn execute_local_ipc_get(
    _data_dir: PathBuf,
    _frame: RequestFrame,
    _budget: Arc<InFlightBodyBudget>,
) -> Result<operator_ipc::ResponseFrame, OperatorIpcError> {
    Err(OperatorIpcError::Unavailable(
        "OS-authenticated local Operator IPC is unsupported on this platform".to_owned(),
    ))
}

impl OperatorTransport for LocalOperatorIpcClient {
    fn get_json(
        &self,
        path_and_query: &str,
        workspace_id: Option<&str>,
    ) -> Result<OperatorHttpResponse, OperatorIpcError> {
        let mut headers = Vec::new();
        if let Some(ws) = workspace_id {
            let trimmed = ws.trim();
            if trimmed.is_empty()
                || trimmed.len() > 256
                || trimmed.bytes().any(|b| !(0x20..=0x7e).contains(&b))
            {
                return Err(OperatorIpcError::Protocol(
                    "invalid workspace_id for local IPC header".to_owned(),
                ));
            }
            headers.push(LogicalHeader {
                name: "x-workspace-id".to_owned(),
                value: trimmed.to_owned(),
            });
        }
        let seq = self.next_request_seq.fetch_add(1, Ordering::Relaxed);
        let header = RequestHeader {
            protocol_version: PROTOCOL_VERSION,
            request_id: format!("mcp-bridge-{}-{seq}", std::process::id()),
            method: "GET".to_owned(),
            path_and_query: path_and_query.to_owned(),
            headers,
            body_length: 0,
        };
        let frame = RequestFrame::new(header, Vec::new(), &self.budget)
            .map_err(|e| OperatorIpcError::Protocol(e.to_string()))?;
        let response = self.run_async(execute_local_ipc_get(
            self.data_dir.clone(),
            frame,
            Arc::clone(&self.budget),
        ))?;
        let body = if response.body().is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(response.body())
                .map_err(|e| OperatorIpcError::Protocol(format!("invalid JSON body: {e}")))?
        };
        Ok(OperatorHttpResponse {
            status: response.header.status,
            body,
        })
    }
}

fn encode_query_component(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}

fn validate_path_segment(value: &str, field_name: &str) -> Result<String, CapabilityFailure> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_BRIDGE_ID_BYTES
        || trimmed == "."
        || trimmed == ".."
        || trimmed.bytes().any(|b| !b.is_ascii_graphic())
        || trimmed
            .chars()
            .any(|c| matches!(c, '/' | '\\' | '?' | '#' | '%'))
    {
        return Err(CapabilityFailure {
            code: "INVALID_ARGUMENT",
            disposition: "NO_EFFECT",
            recovery: "REPLAN",
            message: format!("{field_name} must be a non-empty safe identifier"),
        });
    }
    Ok(trimmed.to_owned())
}

fn parse_search_limit(args: &Value) -> Result<u64, CapabilityFailure> {
    match args.get("limit") {
        None | Some(Value::Null) => Ok(DEFAULT_BRIDGE_SEARCH_LIMIT),
        Some(val) => {
            let Some(n) = val.as_u64() else {
                return Err(CapabilityFailure {
                    code: "INVALID_ARGUMENT",
                    disposition: "NO_EFFECT",
                    recovery: "REPLAN",
                    message: "limit must be an integer between 1 and 50".to_owned(),
                });
            };
            if !(1..=MAX_BRIDGE_SEARCH_LIMIT).contains(&n) {
                return Err(CapabilityFailure {
                    code: "INVALID_ARGUMENT",
                    disposition: "NO_EFFECT",
                    recovery: "REPLAN",
                    message: "limit must be between 1 and 50".to_owned(),
                });
            }
            Ok(n)
        }
    }
}

fn parse_optional_query(args: &Value) -> Result<Option<String>, CapabilityFailure> {
    match args.get("query") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            if s.len() > MAX_BRIDGE_QUERY_BYTES {
                return Err(CapabilityFailure {
                    code: "INVALID_ARGUMENT",
                    disposition: "NO_EFFECT",
                    recovery: "REPLAN",
                    message: "query exceeds maximum length of 256 bytes".to_owned(),
                });
            }
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_owned()))
            }
        }
        Some(_) => Err(CapabilityFailure {
            code: "INVALID_ARGUMENT",
            disposition: "NO_EFFECT",
            recovery: "REPLAN",
            message: "query must be a string".to_owned(),
        }),
    }
}

fn operator_unavailable_failure(err: &OperatorIpcError) -> CapabilityFailure {
    CapabilityFailure {
        code: "OPERATOR_UNAVAILABLE",
        disposition: "NO_EFFECT",
        recovery: "STOP",
        message: format!("Local litecoworkd Operator IPC is unavailable: {err}"),
    }
}

fn operator_status_failure(status: u16, body: &Value) -> CapabilityFailure {
    let detail = body
        .get("message")
        .or_else(|| body.get("error").and_then(|e| e.get("message")))
        .and_then(Value::as_str)
        .unwrap_or("Operator rejected read request");
    CapabilityFailure {
        code: "OPERATOR_REQUEST_FAILED",
        disposition: "NO_EFFECT",
        recovery: "STOP",
        message: format!("Local litecoworkd Operator returned HTTP {status}: {detail}"),
    }
}

fn json_item_matches_query(item: &Value, query_lower: &str) -> bool {
    let Some(obj) = item.as_object() else {
        return false;
    };
    const SEARCHABLE_KEYS: [&str; 8] = [
        "skill_id",
        "id",
        "name",
        "title",
        "slug",
        "description",
        "summary",
        "capability_ref",
    ];
    SEARCHABLE_KEYS.iter().any(|key| {
        obj.get(*key)
            .and_then(Value::as_str)
            .is_some_and(|val| val.to_ascii_lowercase().contains(query_lower))
    })
}

pub(crate) struct McpBridgeServer {
    config: BridgeConfig,
    initialized: bool,
    operator_transport: Option<Box<dyn OperatorTransport>>,
}

impl McpBridgeServer {
    pub(crate) fn new(config: BridgeConfig) -> Self {
        let operator_transport = match (
            config.data_dir.as_ref(),
            config.workspace_id.as_deref().map(str::trim),
        ) {
            (Some(data_dir), Some(ws)) if !ws.is_empty() => {
                LocalOperatorIpcClient::new(data_dir.clone())
                    .ok()
                    .map(|client| Box::new(client) as Box<dyn OperatorTransport>)
            }
            _ => None,
        };
        Self {
            config,
            initialized: false,
            operator_transport,
        }
    }

    fn bound_operator(&self) -> Option<(&dyn OperatorTransport, &str)> {
        let transport = self.operator_transport.as_deref()?;
        let workspace_id = self.config.workspace_id.as_deref()?.trim();
        if workspace_id.is_empty() {
            return None;
        }
        Some((transport, workspace_id))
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
            "litecowork.capabilities.search" => self.handle_capabilities_search(args),
            "litecowork.capabilities.list_active" => self.handle_capabilities_list_active(),
            "litecowork.capabilities.describe" => self.handle_capabilities_describe(args),
            "litecowork.capabilities.activate" | "litecowork.capabilities.invoke" => {
                tool_failure(CapabilityFailure {
                    code: "CAPABILITY_GRANT_REQUIRED",
                    disposition: "NO_EFFECT",
                    recovery: "REQUEST_APPROVAL",
                    message: "Mediated capability activation/invocation requires an admitted CapabilityGrant and active Runtime lease"
                        .to_owned(),
                })
            }
            "litecowork.skills.search" => self.handle_skills_search(args),
            "litecowork.skills.load" => tool_failure(CapabilityFailure {
                code: "SKILL_NOT_FOUND",
                disposition: "NO_EFFECT",
                recovery: "DISCOVER_ALTERNATIVE",
                message: "Requested skill reference is not digest-pinned in this session scope"
                    .to_owned(),
            }),
            "litecowork.agents.search" => self.handle_agents_search(args),
            "litecowork.agents.status" => self.handle_agents_status(args),
            "litecowork.agents.delegate"
            | "litecowork.agents.message"
            | "litecowork.agents.cancel" => tool_failure(CapabilityFailure {
                code: "DELEGATION_UNAVAILABLE",
                disposition: "NO_EFFECT",
                recovery: "STOP",
                message: "Multi-agent delegation requires an admitted Task Attempt and authorized worker profile"
                    .to_owned(),
            }),
            "litecowork.task.read" => self.handle_task_read(args),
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
            "litecowork.artifacts.read" => self.handle_artifacts_read(args),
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

    fn handle_capabilities_search(&self, args: &Value) -> Value {
        let limit = match parse_search_limit(args) {
            Ok(limit) => limit,
            Err(failure) => return tool_failure(failure),
        };
        let query = match parse_optional_query(args) {
            Ok(query) => query,
            Err(failure) => return tool_failure(failure),
        };
        let Some((transport, workspace_id)) = self.bound_operator() else {
            return tool_ok(json!({
                "scope": self.config.scope,
                "workspace_id": self.config.workspace_id,
                "items": [],
                "note": "No activated capability catalog entries are bound to this session scope."
            }));
        };
        let mut path = format!("/v1/discover/search?limit={limit}");
        if let Some(q) = query.as_deref() {
            path.push_str("&q=");
            path.push_str(&encode_query_component(q));
        }
        match transport.get_json(&path, Some(workspace_id)) {
            Ok(resp) if (200..=299).contains(&resp.status) => {
                let items = resp
                    .body
                    .get("items")
                    .or_else(|| resp.body.get("candidates"))
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                let mut payload = json!({
                    "scope": self.config.scope,
                    "workspace_id": workspace_id,
                    "source": "operator_ipc",
                    "items": items,
                });
                if let Some(obj) = payload.as_object_mut() {
                    if let Some(status) = resp.body.get("provider_status") {
                        obj.insert("provider_status".to_owned(), status.clone());
                    }
                    if let Some(hosts) = resp
                        .body
                        .get("capability_hosts")
                        .or_else(|| resp.body.get("host_observations"))
                    {
                        obj.insert("capability_hosts".to_owned(), hosts.clone());
                    }
                    if let Some(cursor) = resp.body.get("next_cursor") {
                        obj.insert("next_cursor".to_owned(), cursor.clone());
                    }
                }
                tool_ok(payload)
            }
            Ok(resp) => tool_failure(operator_status_failure(resp.status, &resp.body)),
            Err(err) => tool_failure(operator_unavailable_failure(&err)),
        }
    }

    fn handle_capabilities_describe(&self, args: &Value) -> Value {
        let raw_ref = args
            .get("capability_ref")
            .and_then(Value::as_str)
            .unwrap_or("");
        let capability_ref = match validate_path_segment(raw_ref, "capability_ref") {
            Ok(val) => val,
            Err(failure) => return tool_failure(failure),
        };
        let Some((transport, workspace_id)) = self.bound_operator() else {
            return tool_failure(CapabilityFailure {
                code: "CAPABILITY_NOT_FOUND",
                disposition: "NO_EFFECT",
                recovery: "DISCOVER_ALTERNATIVE",
                message: "Capability reference is not resolved or authorized in this session scope"
                    .to_owned(),
            });
        };
        let path = format!("/v1/discover/items/{capability_ref}");
        match transport.get_json(&path, Some(workspace_id)) {
            Ok(resp) if (200..=299).contains(&resp.status) => tool_ok(json!({
                "scope": self.config.scope,
                "workspace_id": workspace_id,
                "source": "operator_ipc",
                "capability": resp.body,
            })),
            Ok(resp) if resp.status == 404 => tool_failure(CapabilityFailure {
                code: "CAPABILITY_NOT_FOUND",
                disposition: "NO_EFFECT",
                recovery: "DISCOVER_ALTERNATIVE",
                message: format!(
                    "Capability reference '{capability_ref}' was not found in Workspace '{workspace_id}'"
                ),
            }),
            Ok(resp) => tool_failure(operator_status_failure(resp.status, &resp.body)),
            Err(err) => tool_failure(operator_unavailable_failure(&err)),
        }
    }

    fn handle_capabilities_list_active(&self) -> Value {
        let Some((transport, workspace_id)) = self.bound_operator() else {
            return tool_ok(json!({
                "scope": self.config.scope,
                "workspace_id": self.config.workspace_id,
                "activations": []
            }));
        };
        let readiness = match transport.get_json("/v1/operator/readiness", Some(workspace_id)) {
            Ok(resp) if (200..=299).contains(&resp.status) => resp.body,
            Ok(resp) => return tool_failure(operator_status_failure(resp.status, &resp.body)),
            Err(err) => return tool_failure(operator_unavailable_failure(&err)),
        };

        let runtime_id = readiness
            .get("runtime_id")
            .or_else(|| readiness.get("local_runtime_id"))
            .or_else(|| readiness.pointer("/runtime/runtime_id"))
            .and_then(Value::as_str)
            .and_then(|id| validate_path_segment(id, "runtime_id").ok());

        if let Some(ref rt_id) = runtime_id {
            let hosts_path = format!("/v1/runtimes/{rt_id}/capability-hosts?limit=50");
            match transport.get_json(&hosts_path, Some(workspace_id)) {
                Ok(resp) if (200..=299).contains(&resp.status) => {
                    let hosts = resp
                        .body
                        .get("items")
                        .or_else(|| resp.body.get("capability_hosts"))
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let activations: Vec<Value> = hosts
                        .iter()
                        .filter(|host| {
                            host.get("active_activation_count")
                                .and_then(Value::as_u64)
                                .unwrap_or(0)
                                > 0
                        })
                        .cloned()
                        .collect();
                    return tool_ok(json!({
                        "scope": self.config.scope,
                        "workspace_id": workspace_id,
                        "runtime_id": rt_id,
                        "source": "operator_ipc",
                        "activations": activations,
                        "capability_hosts": hosts,
                    }));
                }
                Ok(_) => {
                    // Fall through to discover/search host observation projection when the
                    // Runtime has no active EXECUTOR binding for this Workspace.
                }
                Err(err) => return tool_failure(operator_unavailable_failure(&err)),
            }
        }

        match transport.get_json("/v1/discover/search?limit=50", Some(workspace_id)) {
            Ok(resp) if (200..=299).contains(&resp.status) => {
                let hosts = resp
                    .body
                    .get("capability_hosts")
                    .or_else(|| resp.body.get("host_observations"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let activations: Vec<Value> = hosts
                    .iter()
                    .filter(|host| {
                        host.get("active_activation_count")
                            .and_then(Value::as_u64)
                            .unwrap_or(0)
                            > 0
                    })
                    .cloned()
                    .collect();
                tool_ok(json!({
                    "scope": self.config.scope,
                    "workspace_id": workspace_id,
                    "runtime_id": runtime_id,
                    "source": "operator_ipc",
                    "activations": activations,
                    "capability_hosts": hosts,
                }))
            }
            Ok(resp) => tool_failure(operator_status_failure(resp.status, &resp.body)),
            Err(err) => tool_failure(operator_unavailable_failure(&err)),
        }
    }

    fn handle_skills_search(&self, args: &Value) -> Value {
        let limit = match parse_search_limit(args) {
            Ok(limit) => limit,
            Err(failure) => return tool_failure(failure),
        };
        let query = match parse_optional_query(args) {
            Ok(query) => query,
            Err(failure) => return tool_failure(failure),
        };
        let Some((transport, workspace_id)) = self.bound_operator() else {
            return tool_ok(json!({
                "scope": self.config.scope,
                "items": [],
                "note": "No scoped skills are currently pinned for this session."
            }));
        };
        let path = format!("/v1/skills?limit={limit}");
        match transport.get_json(&path, Some(workspace_id)) {
            Ok(resp) if (200..=299).contains(&resp.status) => {
                let mut items = resp
                    .body
                    .get("items")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if let Some(q) = query.as_deref() {
                    let q_lower = q.to_ascii_lowercase();
                    items.retain(|item| json_item_matches_query(item, &q_lower));
                }
                let mut payload = json!({
                    "scope": self.config.scope,
                    "workspace_id": workspace_id,
                    "source": "operator_ipc",
                    "items": items,
                });
                if let Some(obj) = payload.as_object_mut()
                    && let Some(cursor) = resp.body.get("next_cursor")
                {
                    obj.insert("next_cursor".to_owned(), cursor.clone());
                }
                tool_ok(payload)
            }
            Ok(resp) => tool_failure(operator_status_failure(resp.status, &resp.body)),
            Err(err) => tool_failure(operator_unavailable_failure(&err)),
        }
    }

    fn handle_agents_search(&self, args: &Value) -> Value {
        let filter = args.get("provider_key").and_then(Value::as_str);
        let rows: Vec<Value> = crate::agents::provider_conformance::provider_conformance_matrix()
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

        if let Some((transport, workspace_id)) = self.bound_operator() {
            match transport.get_json("/v1/agent-bindings", Some(workspace_id)) {
                Ok(resp) if (200..=299).contains(&resp.status) => {
                    let mut bindings = resp
                        .body
                        .get("items")
                        .or_else(|| resp.body.get("bindings"))
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if let Some(k) = filter {
                        let k_lower = k.to_ascii_lowercase();
                        bindings.retain(|item| {
                            ["provider_key", "registry_agent_id", "agent_id", "module_id"]
                                .iter()
                                .any(|field| {
                                    item.get(*field)
                                        .and_then(Value::as_str)
                                        .is_some_and(|v| v.to_ascii_lowercase() == k_lower)
                                })
                        });
                    }
                    return tool_ok(json!({
                        "scope": self.config.scope,
                        "workspace_id": workspace_id,
                        "source": "operator_ipc",
                        "agents": rows,
                        "bindings": bindings,
                    }));
                }
                Ok(_) | Err(_) => {
                    return tool_ok(json!({
                        "scope": self.config.scope,
                        "workspace_id": workspace_id,
                        "source": "local_conformance_fallback",
                        "operator_status": "unavailable",
                        "agents": rows,
                        "bindings": [],
                    }));
                }
            }
        }

        tool_ok(json!({
            "scope": self.config.scope,
            "agents": rows
        }))
    }

    fn handle_agents_status(&self, args: &Value) -> Value {
        let raw_attempt_id = args
            .get("attempt_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let attempt_id = match validate_path_segment(raw_attempt_id, "attempt_id") {
            Ok(val) => val,
            Err(failure) => return tool_failure(failure),
        };
        let Some((transport, workspace_id)) = self.bound_operator() else {
            return tool_failure(CapabilityFailure {
                code: "DELEGATION_UNAVAILABLE",
                disposition: "NO_EFFECT",
                recovery: "STOP",
                message: "Multi-agent delegation requires an admitted Task Attempt and authorized worker profile"
                    .to_owned(),
            });
        };
        let Some(raw_task_id) = self.config.task_id.as_deref() else {
            return tool_failure(CapabilityFailure {
                code: "DELEGATION_UNAVAILABLE",
                disposition: "NO_EFFECT",
                recovery: "STOP",
                message: "No --task-id scope is bound to inspect delegated Attempt status"
                    .to_owned(),
            });
        };
        let task_id = match validate_path_segment(raw_task_id, "task_id") {
            Ok(val) => val,
            Err(failure) => return tool_failure(failure),
        };
        let path = format!("/v1/tasks/{task_id}/attempts");
        match transport.get_json(&path, Some(workspace_id)) {
            Ok(resp) if (200..=299).contains(&resp.status) => {
                let items = resp
                    .body
                    .get("items")
                    .or_else(|| resp.body.get("attempts"))
                    .and_then(Value::as_array);
                let matched = items.and_then(|arr| {
                    arr.iter().find(|item| {
                        item.get("attempt_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                            == Some(attempt_id.as_str())
                    })
                });
                match matched {
                    Some(attempt) => tool_ok(json!({
                        "scope": self.config.scope,
                        "workspace_id": workspace_id,
                        "task_id": task_id,
                        "source": "operator_ipc",
                        "attempt": attempt,
                    })),
                    None => tool_failure(CapabilityFailure {
                        code: "ATTEMPT_NOT_FOUND",
                        disposition: "NO_EFFECT",
                        recovery: "STOP",
                        message: format!(
                            "Attempt '{attempt_id}' was not found under Task '{task_id}'"
                        ),
                    }),
                }
            }
            Ok(resp) => tool_failure(operator_status_failure(resp.status, &resp.body)),
            Err(err) => tool_failure(operator_unavailable_failure(&err)),
        }
    }

    fn handle_task_read(&self, args: &Value) -> Value {
        let raw_task_id = args.get("task_id").and_then(Value::as_str).unwrap_or("");
        let task_id = match validate_path_segment(raw_task_id, "task_id") {
            Ok(val) => val,
            Err(failure) => return tool_failure(failure),
        };
        let Some((transport, workspace_id)) = self.bound_operator() else {
            return tool_failure(CapabilityFailure {
                code: "TASK_SCOPE_UNAVAILABLE",
                disposition: "NO_EFFECT",
                recovery: "STOP",
                message: "No durable Task store scope is attached to this MCP bridge session"
                    .to_owned(),
            });
        };
        let path = format!("/v1/tasks/{task_id}");
        match transport.get_json(&path, Some(workspace_id)) {
            Ok(resp) if (200..=299).contains(&resp.status) => tool_ok(json!({
                "scope": self.config.scope,
                "workspace_id": workspace_id,
                "source": "operator_ipc",
                "task": resp.body,
            })),
            Ok(resp) if resp.status == 404 => tool_failure(CapabilityFailure {
                code: "TASK_NOT_FOUND",
                disposition: "NO_EFFECT",
                recovery: "STOP",
                message: format!("Task '{task_id}' was not found in Workspace '{workspace_id}'"),
            }),
            Ok(resp) => tool_failure(operator_status_failure(resp.status, &resp.body)),
            Err(err) => tool_failure(operator_unavailable_failure(&err)),
        }
    }

    fn handle_artifacts_read(&self, args: &Value) -> Value {
        let raw_artifact_id = args
            .get("artifact_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let artifact_id = match validate_path_segment(raw_artifact_id, "artifact_id") {
            Ok(val) => val,
            Err(failure) => return tool_failure(failure),
        };
        let Some((transport, workspace_id)) = self.bound_operator() else {
            return tool_failure(CapabilityFailure {
                code: "ARTIFACT_SCOPE_UNAVAILABLE",
                disposition: "NO_EFFECT",
                recovery: "STOP",
                message: "No durable Artifact store scope is attached to this MCP bridge session"
                    .to_owned(),
            });
        };
        let path = format!("/v1/artifacts/{artifact_id}");
        match transport.get_json(&path, Some(workspace_id)) {
            Ok(resp) if (200..=299).contains(&resp.status) => tool_ok(json!({
                "scope": self.config.scope,
                "workspace_id": workspace_id,
                "source": "operator_ipc",
                "artifact": resp.body,
            })),
            Ok(resp) if resp.status == 404 => tool_failure(CapabilityFailure {
                code: "ARTIFACT_NOT_FOUND",
                disposition: "NO_EFFECT",
                recovery: "STOP",
                message: format!(
                    "Artifact '{artifact_id}' was not found in Workspace '{workspace_id}'"
                ),
            }),
            Ok(resp) => tool_failure(operator_status_failure(resp.status, &resp.body)),
            Err(err) => tool_failure(operator_unavailable_failure(&err)),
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
                // Drain until end of line using a fixed-size stack buffer with a strict
                // byte cap so an adversarial oversized frame cannot OOM the bridge.
                const MAX_DRAIN_BYTES: usize = 16 * 1024 * 1024;
                let mut drained = 0usize;
                let mut found_newline = buf.ends_with(b"\n");
                let mut scratch = [0u8; 4096];
                while !found_newline && drained < MAX_DRAIN_BYTES {
                    let read = reader.read(&mut scratch)?;
                    if read == 0 {
                        break;
                    }
                    drained = drained.saturating_add(read);
                    if scratch[..read].contains(&b'\n') {
                        found_newline = true;
                        break;
                    }
                }
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32600, "message": "Request line exceeds maximum size" }
                });
                writeln!(writer, "{err}")?;
                writer.flush()?;
                if !found_newline {
                    break;
                }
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

    fn create_test_ipc_dir() -> tempfile::TempDir {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::tempdir_in("/tmp").expect("tempdir in /tmp");
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
                .expect("chmod 0700");
            dir
        }
        #[cfg(not(unix))]
        {
            tempfile::tempdir().expect("tempdir")
        }
    }

    #[cfg(any(windows, unix))]
    fn mock_operator_route(path_and_query: &str, workspace_header: Option<&str>) -> (u16, Value) {
        if workspace_header != Some("ws-live") {
            return (
                403,
                json!({ "code": "FORBIDDEN", "message": "unexpected workspace header" }),
            );
        }
        match path_and_query {
            "/v1/discover/search?limit=10&q=zip%20intake" => (
                200,
                json!({
                    "items": [{ "id": "cap-zip", "name": "ZIP Intake", "authoritative": false }],
                    "provider_status": { "package_service_qualified": false },
                    "capability_hosts": [{ "host_instance_id": "host-1", "active_activation_count": 1 }]
                }),
            ),
            "/v1/discover/items/cap-zip" => (
                200,
                json!({ "id": "cap-zip", "name": "ZIP Intake", "operations": ["preview"] }),
            ),
            "/v1/operator/readiness" => (
                200,
                json!({ "operator_state": "SERVING", "runtime_id": "rt-local-1" }),
            ),
            "/v1/runtimes/rt-local-1/capability-hosts?limit=50" => (
                200,
                json!({
                    "items": [
                        { "host_instance_id": "host-active", "active_activation_count": 2, "health": "HEALTHY" },
                        { "host_instance_id": "host-idle", "active_activation_count": 0, "health": "HEALTHY" }
                    ]
                }),
            ),
            "/v1/skills?limit=20" => (
                200,
                json!({
                    "items": [
                        { "skill_id": "sk-1", "name": "SQL Audit", "status": "ACTIVE" },
                        { "skill_id": "sk-2", "name": "CSV Summary", "status": "DRAFT" }
                    ]
                }),
            ),
            "/v1/agent-bindings" => (
                200,
                json!({
                    "items": [
                        { "binding_id": "bind-1", "provider_key": "opencode", "status": "ACTIVE" },
                        { "binding_id": "bind-2", "provider_key": "codex", "status": "ACTIVE" }
                    ]
                }),
            ),
            "/v1/tasks/task-42" => (
                200,
                json!({ "task_id": "task-42", "status": "RUNNING", "objective": "Audit IPC" }),
            ),
            "/v1/tasks/task-42/attempts" => (
                200,
                json!({
                    "items": [
                        { "attempt_id": "att-7", "status": "RUNNING", "step_id": "step-1" }
                    ]
                }),
            ),
            "/v1/artifacts/art-9" => (
                200,
                json!({ "artifact_id": "art-9", "title": "Audit Report", "current_version": 2 }),
            ),
            _ => (
                404,
                json!({ "code": "NOT_FOUND", "message": format!("unmatched route: {path_and_query}") }),
            ),
        }
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn mcp_bridge_ipc_serves_live_read_only_tools_and_keeps_writes_fail_closed() {
        use std::sync::atomic::AtomicBool;
        use std::time::Duration;

        let dir = create_test_ipc_dir();
        let data_dir = dir.path().to_path_buf();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let shutdown = Arc::new(AtomicBool::new(false));
        let server_shutdown = Arc::clone(&shutdown);

        let server_dir = data_dir.clone();
        let server_thread = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .enable_time()
                .build()
                .expect("test tokio runtime");
            rt.block_on(async move {
                let budget = InFlightBodyBudget::new(BRIDGE_IPC_BODY_BUDGET_BYTES).expect("budget");
                #[cfg(windows)]
                let listener = operator_ipc::windows::WindowsEndpoint::derive(&server_dir)
                    .expect("derive windows endpoint")
                    .bind()
                    .expect("bind windows endpoint");
                #[cfg(unix)]
                let listener = operator_ipc::unix::UnixEndpoint::derive(&server_dir)
                    .expect("derive unix endpoint")
                    .bind()
                    .expect("bind unix endpoint");
                #[cfg(unix)]
                let expected_uid = rustix::process::geteuid().as_raw();

                ready_tx.send(()).expect("signal ready");

                while !server_shutdown.load(Ordering::Acquire) {
                    #[cfg(windows)]
                    let accept_fut = listener.accept();
                    #[cfg(unix)]
                    let accept_fut = listener.accept(|peer| peer.uid == expected_uid);

                    let conn_res = match tokio::time::timeout(Duration::from_millis(50), accept_fut)
                        .await
                    {
                        Ok(res) => res,
                        Err(_) => continue,
                    };
                    let mut conn = match conn_res {
                        Ok(c) => c,
                        Err(_) => continue,
                    };
                    let req = conn.read_request(&budget).await.expect("read request");
                    assert_eq!(req.header.method, "GET");
                    let ws = req
                        .header
                        .headers
                        .iter()
                        .find(|h| h.name.eq_ignore_ascii_case("x-workspace-id"))
                        .map(|h| h.value.as_str());
                    let (status, payload) = mock_operator_route(&req.header.path_and_query, ws);
                    let body = serde_json::to_vec(&payload).expect("serialize response");
                    let resp_header = operator_ipc::ResponseHeader {
                        protocol_version: PROTOCOL_VERSION,
                        request_id: req.header.request_id.clone(),
                        status,
                        headers: vec![LogicalHeader {
                            name: "content-type".to_owned(),
                            value: "application/json".to_owned(),
                        }],
                        body_length: body.len() as u64,
                    };
                    let resp_frame = operator_ipc::ResponseFrame::new(resp_header, body, &budget)
                        .expect("response frame");
                    conn.write_response(&resp_frame)
                        .await
                        .expect("write response");
                }
            });
        });

        ready_rx.recv().expect("listener ready");

        let mut bridge = McpBridgeServer::new(BridgeConfig {
            data_dir: Some(data_dir),
            workspace_id: Some("ws-live".to_owned()),
            task_id: Some("task-42".to_owned()),
            scope: BridgeScope::TaskPlanning,
        });

        // 1. capabilities.search
        let cap_search = bridge
            .handle_line(
                r#"{"jsonrpc":"2.0","id":101,"method":"tools/call","params":{"name":"litecowork.capabilities.search","arguments":{"query":"zip intake","limit":10}}}"#,
            )
            .expect("response");
        assert_eq!(cap_search["result"]["isError"], json!(false));
        assert_eq!(
            cap_search["result"]["structuredContent"]["source"],
            "operator_ipc"
        );
        assert_eq!(
            cap_search["result"]["structuredContent"]["items"][0]["id"],
            "cap-zip"
        );

        // 2. capabilities.describe
        let cap_desc = bridge
            .handle_line(
                r#"{"jsonrpc":"2.0","id":102,"method":"tools/call","params":{"name":"litecowork.capabilities.describe","arguments":{"capability_ref":"cap-zip"}}}"#,
            )
            .expect("response");
        assert_eq!(cap_desc["result"]["isError"], json!(false));
        assert_eq!(
            cap_desc["result"]["structuredContent"]["capability"]["operations"][0],
            "preview"
        );

        // 3. capabilities.list_active (filters hosts with active_activation_count > 0)
        let cap_active = bridge
            .handle_line(
                r#"{"jsonrpc":"2.0","id":103,"method":"tools/call","params":{"name":"litecowork.capabilities.list_active","arguments":{}}}"#,
            )
            .expect("response");
        assert_eq!(cap_active["result"]["isError"], json!(false));
        assert_eq!(
            cap_active["result"]["structuredContent"]["runtime_id"],
            "rt-local-1"
        );
        let activations = cap_active["result"]["structuredContent"]["activations"]
            .as_array()
            .expect("activations array");
        assert_eq!(activations.len(), 1);
        assert_eq!(activations[0]["host_instance_id"], "host-active");

        // 4. skills.search (with client-side query filter)
        let skills = bridge
            .handle_line(
                r#"{"jsonrpc":"2.0","id":104,"method":"tools/call","params":{"name":"litecowork.skills.search","arguments":{"query":"sql"}}}"#,
            )
            .expect("response");
        assert_eq!(skills["result"]["isError"], json!(false));
        let skill_items = skills["result"]["structuredContent"]["items"]
            .as_array()
            .expect("skills items");
        assert_eq!(skill_items.len(), 1);
        assert_eq!(skill_items[0]["skill_id"], "sk-1");

        // 5. agents.search (conformance matrix + live workspace bindings)
        let agents = bridge
            .handle_line(
                r#"{"jsonrpc":"2.0","id":105,"method":"tools/call","params":{"name":"litecowork.agents.search","arguments":{"provider_key":"opencode"}}}"#,
            )
            .expect("response");
        assert_eq!(agents["result"]["isError"], json!(false));
        assert_eq!(
            agents["result"]["structuredContent"]["source"],
            "operator_ipc"
        );
        let bindings = agents["result"]["structuredContent"]["bindings"]
            .as_array()
            .expect("bindings");
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0]["binding_id"], "bind-1");

        // 6. task.read
        let task = bridge
            .handle_line(
                r#"{"jsonrpc":"2.0","id":106,"method":"tools/call","params":{"name":"litecowork.task.read","arguments":{"task_id":"task-42"}}}"#,
            )
            .expect("response");
        assert_eq!(task["result"]["isError"], json!(false));
        assert_eq!(
            task["result"]["structuredContent"]["task"]["status"],
            "RUNNING"
        );

        // 7. agents.status
        let attempt = bridge
            .handle_line(
                r#"{"jsonrpc":"2.0","id":107,"method":"tools/call","params":{"name":"litecowork.agents.status","arguments":{"attempt_id":"att-7"}}}"#,
            )
            .expect("response");
        assert_eq!(attempt["result"]["isError"], json!(false));
        assert_eq!(
            attempt["result"]["structuredContent"]["attempt"]["attempt_id"],
            "att-7"
        );

        // 8. artifacts.read
        let artifact = bridge
            .handle_line(
                r#"{"jsonrpc":"2.0","id":108,"method":"tools/call","params":{"name":"litecowork.artifacts.read","arguments":{"artifact_id":"art-9"}}}"#,
            )
            .expect("response");
        assert_eq!(artifact["result"]["isError"], json!(false));
        assert_eq!(
            artifact["result"]["structuredContent"]["artifact"]["title"],
            "Audit Report"
        );

        // 9. Mutating / grant-gated tools MUST remain strictly fail-closed even when IPC is live.
        let write_calls = [
            (
                "litecowork.capabilities.activate",
                json!({"capability_ref": "cap-zip", "grant_id": "g-1"}),
                "CAPABILITY_GRANT_REQUIRED",
            ),
            (
                "litecowork.capabilities.invoke",
                json!({"activation_id": "act-1", "operation": "preview"}),
                "CAPABILITY_GRANT_REQUIRED",
            ),
            (
                "litecowork.skills.load",
                json!({"skill_ref": "sk-1"}),
                "SKILL_NOT_FOUND",
            ),
            (
                "litecowork.agents.delegate",
                json!({"task_id": "task-42", "step_id": "s-1", "agent_binding_id": "bind-1"}),
                "DELEGATION_UNAVAILABLE",
            ),
            (
                "litecowork.agents.message",
                json!({"attempt_id": "att-7", "message": "continue"}),
                "DELEGATION_UNAVAILABLE",
            ),
            (
                "litecowork.agents.cancel",
                json!({"attempt_id": "att-7"}),
                "DELEGATION_UNAVAILABLE",
            ),
            (
                "litecowork.task.update_plan",
                json!({"task_id": "task-42", "steps": []}),
                "PLAN_APPROVAL_REQUIRED",
            ),
            (
                "litecowork.task.finish",
                json!({"task_id": "task-42", "summary": "done"}),
                "VERIFICATION_REQUIRED",
            ),
            (
                "litecowork.artifacts.publish",
                json!({"title": "Doc", "media_type": "text/markdown"}),
                "ARTIFACT_GRANT_REQUIRED",
            ),
        ];
        for (idx, (tool, args, expected_code)) in write_calls.iter().enumerate() {
            let req = json!({
                "jsonrpc": "2.0",
                "id": 200 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            });
            let resp = bridge.handle_line(&req.to_string()).expect("response");
            assert_eq!(
                resp["result"]["isError"],
                json!(true),
                "{tool} must fail closed"
            );
            assert_eq!(resp["result"]["structuredContent"]["code"], *expected_code);
            assert_eq!(
                resp["result"]["structuredContent"]["disposition"],
                "NO_EFFECT"
            );
        }

        shutdown.store(true, Ordering::Release);
        server_thread.join().expect("server thread joined");
    }

    #[test]
    fn mcp_bridge_ipc_unavailable_fails_closed_without_effect() {
        let dir = create_test_ipc_dir();
        let mut bridge = McpBridgeServer::new(BridgeConfig {
            data_dir: Some(dir.path().to_path_buf()),
            workspace_id: Some("ws-offline".to_owned()),
            task_id: Some("task-1".to_owned()),
            scope: BridgeScope::Conversation,
        });

        let ipc_read_calls = [
            ("litecowork.capabilities.search", json!({})),
            ("litecowork.capabilities.list_active", json!({})),
            (
                "litecowork.capabilities.describe",
                json!({"capability_ref": "cap-1"}),
            ),
            ("litecowork.skills.search", json!({})),
            ("litecowork.task.read", json!({"task_id": "task-1"})),
            ("litecowork.artifacts.read", json!({"artifact_id": "art-1"})),
            ("litecowork.agents.status", json!({"attempt_id": "att-1"})),
        ];

        for (idx, (tool, args)) in ipc_read_calls.iter().enumerate() {
            let req = json!({
                "jsonrpc": "2.0",
                "id": 300 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            });
            let resp = bridge.handle_line(&req.to_string()).expect("response");
            assert_eq!(
                resp["result"]["isError"],
                json!(true),
                "{tool} must fail closed when daemon is unavailable"
            );
            assert_eq!(
                resp["result"]["structuredContent"]["code"],
                "OPERATOR_UNAVAILABLE"
            );
            assert_eq!(
                resp["result"]["structuredContent"]["disposition"],
                "NO_EFFECT"
            );
        }

        // agents.search still surfaces compiled-in conformance matrix with explicit fallback status.
        let agents = bridge
            .handle_line(
                r#"{"jsonrpc":"2.0","id":350,"method":"tools/call","params":{"name":"litecowork.agents.search","arguments":{}}}"#,
            )
            .expect("response");
        assert_eq!(agents["result"]["isError"], json!(false));
        assert_eq!(
            agents["result"]["structuredContent"]["source"],
            "local_conformance_fallback"
        );
        assert_eq!(
            agents["result"]["structuredContent"]["operator_status"],
            "unavailable"
        );
        assert_eq!(agents["result"]["structuredContent"]["bindings"], json!([]));
    }

    #[test]
    fn mcp_bridge_rejects_path_traversal_and_invalid_arguments_before_ipc() {
        let dir = create_test_ipc_dir();
        let mut bridge = McpBridgeServer::new(BridgeConfig {
            data_dir: Some(dir.path().to_path_buf()),
            workspace_id: Some("ws-1".to_owned()),
            task_id: Some("task-1".to_owned()),
            scope: BridgeScope::Conversation,
        });

        let invalid_calls = [
            ("litecowork.task.read", json!({"task_id": "../secrets"})),
            ("litecowork.artifacts.read", json!({"artifact_id": "a/b"})),
            (
                "litecowork.capabilities.describe",
                json!({"capability_ref": "cap%2e%2e"}),
            ),
            ("litecowork.capabilities.search", json!({"limit": 999})),
            (
                "litecowork.skills.search",
                json!({"query": "x".repeat(300)}),
            ),
        ];
        for (idx, (tool, args)) in invalid_calls.iter().enumerate() {
            let req = json!({
                "jsonrpc": "2.0",
                "id": 400 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            });
            let resp = bridge.handle_line(&req.to_string()).expect("response");
            assert_eq!(resp["result"]["isError"], json!(true));
            assert_eq!(
                resp["result"]["structuredContent"]["code"],
                "INVALID_ARGUMENT"
            );
            assert_eq!(
                resp["result"]["structuredContent"]["disposition"],
                "NO_EFFECT"
            );
        }
    }
}
