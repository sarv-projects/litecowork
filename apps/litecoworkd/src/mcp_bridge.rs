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
        let rt = match guard.as_ref() {
            Some(rt) => rt,
            None => {
                let built = tokio::runtime::Builder::new_current_thread()
                    .enable_io()
                    .enable_time()
                    .build()
                    .map_err(|e| OperatorIpcError::Unavailable(e.to_string()))?;
                guard.insert(built)
            }
        };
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

include!("mcp_bridge_parts/part01.rs");
