//! ACP client over newline-delimited JSON-RPC 2.0 (specs/002 T17).
//!
//! The client drives `initialize`, `session/new`, `session/prompt` and
//! `session/cancel`, consumes correlated `session/update` notifications, and
//! answers the agent-originated `session/request_permission`, `fs/*` and
//! `terminal/*` requests by routing them to an [`AcpClientHandler`]. The handler
//! is the Client owner: it enforces the Workspace boundary and decides on
//! permission. Nothing here records an Effect, receipt or grant; a native tool
//! action stays a REPORTED observation.
//!
//! The transport is any `BufRead` plus `Write`, so a subprocess pair and a test
//! fixture use the same code. Lines are bounded; an oversized line fails the turn
//! closed instead of growing memory. `session/new` and `session/prompt` refuse
//! until `initialize` has negotiated the pinned wire version. When a
//! [`CancelSignal`] is supplied, the prompt loop polls the reader so a silent
//! peer cannot defer the cancel notification; production transports must
//! surface idle reads as `ErrorKind::WouldBlock` (or equivalent) for that
//! path. Retained `session/update` payloads for one prompt are capped.

#![cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "the ACP client is exercised by the fixture-agent tests; no supervisor arm launches an ACP provider until Feature 004 adds the Claude Code dispatch arm"
    )
)]

use super::adapter::{
    ACP_PROTOCOL_VERSION, AcpClientError, AcpClientHandler, AcpPermissionDecision,
    AcpPermissionRequest, AcpSessionUpdate, AdapterCapability, AdapterVersionInfo, AgentAdapter,
    CancelSignal, StreamBudget, TurnFailure, TurnObservation, acp_method,
    parse_acp_session_update,
};
use serde_json::{Value, json};
use std::io::{BufRead, ErrorKind, Write};
use std::path::Path;
use std::thread;
use std::time::Duration;
use storage_core::conversation::ConversationContextPackage;

/// Longest accepted JSON-RPC line. A line over this bound fails the connection.
pub(crate) const ACP_MAX_LINE_BYTES: usize = 1024 * 1024;
/// Maximum retained `session/update` notifications for one prompt turn.
pub(crate) const ACP_MAX_TURN_UPDATES: usize = 4_096;
/// Combined UTF-8 size of retained agent message chunk text for one prompt turn.
pub(crate) const ACP_MAX_TURN_UPDATE_BYTES: usize = 4 * 1024 * 1024;
/// Idle poll while waiting for a cancel-aware read from a quiet peer.
pub(crate) const ACP_CANCEL_POLL: Duration = Duration::from_millis(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AcpClientFault {
    /// The agent closed the stream before answering.
    Closed,
    /// A line exceeded [`ACP_MAX_LINE_BYTES`] or was not a JSON object.
    Malformed,
    /// The agent answered a request with a JSON-RPC error.
    AgentError,
    /// The agent did not negotiate the exact pinned ACP wire version.
    UnsupportedProtocolVersion,
    /// `session/new` or `session/prompt` was called before a successful `initialize`.
    NotInitialized,
    /// Retained prompt updates exceeded the per-turn count or byte budget.
    TurnBudgetExceeded,
    /// Reader reported idle (`WouldBlock`) while a cancel-aware poll is active.
    Idle,
    Io,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AcpStopReason {
    EndTurn,
    Cancelled,
    Other,
}

/// What one prompt produced. Foreign-session traffic is counted, never applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AcpTurnOutcome {
    pub stop_reason: AcpStopReason,
    pub updates: Vec<AcpSessionUpdate>,
    pub foreign_dropped: u32,
    pub refused_requests: u32,
}

pub(crate) struct AcpClient<R: BufRead, W: Write> {
    reader: R,
    writer: W,
    next_id: u64,
    /// Set only after `initialize` accepts the pinned wire version.
    initialized: bool,
    /// Incomplete newline-delimited frame preserved across idle `WouldBlock`
    /// polls so cancel-aware reads never drop already-received bytes.
    pending_line: Vec<u8>,
}

impl<R: BufRead, W: Write> AcpClient<R, W> {
    pub(crate) fn new(reader: R, writer: W) -> Self {
        Self {
            reader,
            writer,
            next_id: 1,
            initialized: false,
            pending_line: Vec::new(),
        }
    }

    /// Negotiates only the pinned ACP v1 wire version and declares the Client
    /// surfaces. The terminal and filesystem capabilities are declared only
    /// because the handler serves them; the agent returns its own capabilities.
    /// Preview versions are not caller-selectable and a mismatched response fails
    /// closed instead of silently accepting a different contract.
    pub(crate) fn initialize(&mut self) -> Result<Value, AcpClientFault> {
        self.initialized = false;
        let outcome = self.request(
            acp_method::INITIALIZE,
            json!({
                "protocolVersion": ACP_PROTOCOL_VERSION,
                "clientCapabilities": {
                    "fs": {"readTextFile": true, "writeTextFile": true},
                    "terminal": true
                }
            }),
            &mut NoHandler,
            None,
        )?;
        if outcome
            .result
            .get("protocolVersion")
            .and_then(Value::as_u64)
            != Some(u64::from(ACP_PROTOCOL_VERSION))
        {
            return Err(AcpClientFault::UnsupportedProtocolVersion);
        }
        self.initialized = true;
        Ok(outcome.result)
    }

    pub(crate) fn session_new(&mut self, cwd: &str) -> Result<String, AcpClientFault> {
        self.session_new_with_mcp_servers(cwd, &[])
    }

    pub(crate) fn session_new_with_mcp_servers(
        &mut self,
        cwd: &str,
        mcp_servers: &[Value],
    ) -> Result<String, AcpClientFault> {
        self.require_initialized()?;
        let result = self
            .request(
                acp_method::SESSION_NEW,
                json!({"cwd": cwd, "mcpServers": mcp_servers}),
                &mut NoHandler,
                None,
            )?
            .result;
        result
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or(AcpClientFault::Malformed)
    }

    /// Sends one prompt and serves the connection until the agent answers it. A
    /// requested cancel sends one `session/cancel` notification even while the
    /// peer is silent; the turn still settles only on the agent's own stop
    /// reason (or a closed/failed transport).
    pub(crate) fn prompt(
        &mut self,
        session_id: &str,
        text: &str,
        handler: &mut dyn AcpClientHandler,
        cancel: Option<&CancelSignal>,
    ) -> Result<AcpTurnOutcome, AcpClientFault> {
        self.require_initialized()?;
        let outcome = self.request_scoped(
            acp_method::SESSION_PROMPT,
            json!({
                "sessionId": session_id,
                "prompt": [{"type": "text", "text": text}]
            }),
            handler,
            cancel,
            Some(session_id),
        )?;
        let stop_reason = match outcome.result.get("stopReason").and_then(Value::as_str) {
            Some("end_turn") => AcpStopReason::EndTurn,
            Some("cancelled") => AcpStopReason::Cancelled,
            _ => AcpStopReason::Other,
        };
        Ok(AcpTurnOutcome {
            stop_reason,
            updates: outcome.updates,
            foreign_dropped: outcome.foreign_dropped,
            refused_requests: outcome.refused_requests,
        })
    }

    fn require_initialized(&self) -> Result<(), AcpClientFault> {
        if self.initialized {
            Ok(())
        } else {
            Err(AcpClientFault::NotInitialized)
        }
    }

    fn request(
        &mut self,
        method: &str,
        params: Value,
        handler: &mut dyn AcpClientHandler,
        cancel: Option<&CancelSignal>,
    ) -> Result<Exchange, AcpClientFault> {
        self.request_scoped(method, params, handler, cancel, None)
    }

    fn request_scoped(
        &mut self,
        method: &str,
        params: Value,
        handler: &mut dyn AcpClientHandler,
        cancel: Option<&CancelSignal>,
        session: Option<&str>,
    ) -> Result<Exchange, AcpClientFault> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        let mut exchange = Exchange::default();
        let mut cancel_sent = false;
        let mut retained_update_bytes = 0usize;
        let poll_on_idle = cancel.is_some() && session.is_some();
        loop {
            if let (Some(signal), Some(session_id)) = (cancel, session)
                && signal.is_requested()
                && !cancel_sent
            {
                cancel_sent = true;
                self.send(&json!({
                    "jsonrpc": "2.0",
                    "method": acp_method::SESSION_CANCEL,
                    "params": {"sessionId": session_id}
                }))?;
            }
            let message = match self.read_message(poll_on_idle) {
                Ok(message) => message,
                Err(AcpClientFault::Idle) => {
                    // Quiet peer: re-check cancel without waiting for the next line.
                    thread::sleep(ACP_CANCEL_POLL);
                    continue;
                }
                Err(fault) => return Err(fault),
            };
            let method_name = message.get("method").and_then(Value::as_str);
            match (method_name, message.get("id")) {
                // Agent response to our request.
                (None, Some(response_id)) => {
                    if response_id != &json!(id) {
                        // A response for a request we are not waiting on cannot settle this one.
                        exchange.foreign_dropped += 1;
                        continue;
                    }
                    if message.get("error").is_some() {
                        return Err(AcpClientFault::AgentError);
                    }
                    exchange.result = message.get("result").cloned().unwrap_or(Value::Null);
                    return Ok(exchange);
                }
                // Agent notification.
                (Some(acp_method::SESSION_UPDATE), None) => {
                    let params = message.get("params").cloned().unwrap_or(Value::Null);
                    match session.and_then(|expected| parse_acp_session_update(expected, &params)) {
                        Some(update) => {
                            if exchange.updates.len() >= ACP_MAX_TURN_UPDATES {
                                return Err(AcpClientFault::TurnBudgetExceeded);
                            }
                            retained_update_bytes = retained_update_bytes
                                .saturating_add(retained_update_cost(&update));
                            if retained_update_bytes > ACP_MAX_TURN_UPDATE_BYTES {
                                return Err(AcpClientFault::TurnBudgetExceeded);
                            }
                            exchange.updates.push(update);
                        }
                        None => exchange.foreign_dropped += 1,
                    }
                }
                // Agent request to the Client owner.
                (Some(name), Some(request_id)) => {
                    let request_id = request_id.clone();
                    let params = message.get("params").cloned().unwrap_or(Value::Null);
                    let reply = self.serve_client_request(name, &params, session, handler);
                    if reply.is_err() {
                        exchange.refused_requests += 1;
                    }
                    self.send(&match reply {
                        Ok(result) => json!({"jsonrpc": "2.0", "id": request_id, "result": result}),
                        Err((code, text)) => json!({
                            "jsonrpc": "2.0",
                            "id": request_id,
                            "error": {"code": code, "message": text}
                        }),
                    })?;
                }
                // Unknown notification: ignored, never applied.
                _ => exchange.foreign_dropped += 1,
            }
        }
    }

    /// Routes one agent-originated request. A request that names another session,
    /// or names none while a session is active, is refused before the handler runs.
    fn serve_client_request(
        &self,
        method: &str,
        params: &Value,
        session: Option<&str>,
        handler: &mut dyn AcpClientHandler,
    ) -> Result<Value, (i64, &'static str)> {
        const METHOD_NOT_FOUND: (i64, &str) = (-32601, "method not found");
        const INVALID_PARAMS: (i64, &str) = (-32602, "invalid params");
        const REFUSED: (i64, &str) = (-32000, "refused by client");
        let known = matches!(
            method,
            acp_method::REQUEST_PERMISSION
                | acp_method::FS_READ_TEXT_FILE
                | acp_method::FS_WRITE_TEXT_FILE
                | acp_method::TERMINAL_CREATE
                | acp_method::TERMINAL_OUTPUT
                | acp_method::TERMINAL_KILL
                | acp_method::TERMINAL_RELEASE
        );
        if !known {
            return Err(METHOD_NOT_FOUND);
        }
        let request_session = params.get("sessionId").and_then(Value::as_str);
        if session.is_none() || request_session != session {
            return Err(INVALID_PARAMS);
        }
        let text = |key: &str| params.get(key).and_then(Value::as_str);
        let map = |_: AcpClientError| REFUSED;
        match method {
            acp_method::REQUEST_PERMISSION => {
                let permission_id = params
                    .get("toolCall")
                    .and_then(|call| call.get("toolCallId"))
                    .and_then(Value::as_str)
                    .ok_or(INVALID_PARAMS)?;
                let title = params
                    .get("toolCall")
                    .and_then(|call| call.get("title"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .chars()
                    .take(256)
                    .collect();
                let request = AcpPermissionRequest {
                    session_id: request_session.unwrap_or_default().to_owned(),
                    permission_id: permission_id.to_owned(),
                    title,
                };
                let wanted_kind = match handler.request_permission(&request) {
                    AcpPermissionDecision::Allow => Some("allow_once"),
                    AcpPermissionDecision::Deny => Some("reject_once"),
                    AcpPermissionDecision::Defer => None,
                };
                let option_id = wanted_kind.and_then(|kind| {
                    params
                        .get("options")
                        .and_then(Value::as_array)?
                        .iter()
                        .find(|option| option.get("kind").and_then(Value::as_str) == Some(kind))
                        .and_then(|option| option.get("optionId").and_then(Value::as_str))
                });
                Ok(match option_id {
                    Some(option_id) => {
                        json!({"outcome": {"outcome": "selected", "optionId": option_id}})
                    }
                    // Defer, or no matching option: answer cancelled, never invent a grant.
                    None => json!({"outcome": {"outcome": "cancelled"}}),
                })
            }
            acp_method::FS_READ_TEXT_FILE => {
                let path = text("path").ok_or(INVALID_PARAMS)?;
                handler
                    .fs_read_text_file(path)
                    .map(|content| json!({"content": content}))
                    .map_err(map)
            }
            acp_method::FS_WRITE_TEXT_FILE => {
                let path = text("path").ok_or(INVALID_PARAMS)?;
                let content = text("content").ok_or(INVALID_PARAMS)?;
                handler
                    .fs_write_text_file(path, content)
                    .map(|()| Value::Null)
                    .map_err(map)
            }
            acp_method::TERMINAL_CREATE => {
                let command = text("command").ok_or(INVALID_PARAMS)?;
                let args: Vec<String> = params
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|item| item.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                handler
                    .terminal_create(command, &args)
                    .map(|terminal_id| json!({"terminalId": terminal_id}))
                    .map_err(map)
            }
            acp_method::TERMINAL_OUTPUT => {
                let terminal_id = text("terminalId").ok_or(INVALID_PARAMS)?;
                handler
                    .terminal_output(terminal_id)
                    .map(|output| json!({"output": output, "truncated": false}))
                    .map_err(map)
            }
            acp_method::TERMINAL_KILL => {
                let terminal_id = text("terminalId").ok_or(INVALID_PARAMS)?;
                handler
                    .terminal_kill(terminal_id)
                    .map(|()| json!({}))
                    .map_err(map)
            }
            _ => {
                let terminal_id = text("terminalId").ok_or(INVALID_PARAMS)?;
                handler
                    .terminal_release(terminal_id)
                    .map(|()| json!({}))
                    .map_err(map)
            }
        }
    }

    fn send(&mut self, message: &Value) -> Result<(), AcpClientFault> {
        let mut line = serde_json::to_vec(message).map_err(|_| AcpClientFault::Malformed)?;
        line.push(b'\n');
        self.writer
            .write_all(&line)
            .and_then(|()| self.writer.flush())
            .map_err(|_| AcpClientFault::Io)
    }

    fn read_message(&mut self, poll_on_idle: bool) -> Result<Value, AcpClientFault> {
        let mut line = std::mem::take(&mut self.pending_line);
        loop {
            let available = match self.reader.fill_buf() {
                Ok(available) => available,
                Err(error) if poll_on_idle && error.kind() == ErrorKind::WouldBlock => {
                    self.pending_line = line;
                    return Err(AcpClientFault::Idle);
                }
                Err(_) => {
                    self.pending_line = line;
                    return Err(AcpClientFault::Io);
                }
            };
            if available.is_empty() {
                return Err(AcpClientFault::Closed);
            }
            let (consumed, done) = match available.iter().position(|byte| *byte == b'\n') {
                Some(end) => (end + 1, true),
                None => (available.len(), false),
            };
            if line.len() + consumed > ACP_MAX_LINE_BYTES + 1 {
                self.pending_line.clear();
                return Err(AcpClientFault::Malformed);
            }
            line.extend_from_slice(&available[..consumed]);
            self.reader.consume(consumed);
            if done {
                break;
            }
        }
        let value: Value = serde_json::from_slice(&line).map_err(|_| AcpClientFault::Malformed)?;
        if value.is_object() {
            Ok(value)
        } else {
            Err(AcpClientFault::Malformed)
        }
    }
}

fn retained_update_cost(update: &AcpSessionUpdate) -> usize {
    match update {
        AcpSessionUpdate::AgentMessageChunk { text } => text.len(),
        _ => 0,
    }
}

#[derive(Default)]
struct Exchange {
    result: Value,
    updates: Vec<AcpSessionUpdate>,
    foreign_dropped: u32,
    refused_requests: u32,
}

/// Handler used before a session exists: every Client-surface call is refused.
struct NoHandler;

impl AcpClientHandler for NoHandler {
    fn request_permission(&mut self, _: &AcpPermissionRequest) -> AcpPermissionDecision {
        AcpPermissionDecision::Deny
    }
    fn fs_read_text_file(&mut self, _: &str) -> Result<String, AcpClientError> {
        Err(AcpClientError::Refused)
    }
    fn fs_write_text_file(&mut self, _: &str, _: &str) -> Result<(), AcpClientError> {
        Err(AcpClientError::Refused)
    }
    fn terminal_create(&mut self, _: &str, _: &[String]) -> Result<String, AcpClientError> {
        Err(AcpClientError::Refused)
    }
    fn terminal_output(&mut self, _: &str) -> Result<String, AcpClientError> {
        Err(AcpClientError::Refused)
    }
    fn terminal_kill(&mut self, _: &str) -> Result<(), AcpClientError> {
        Err(AcpClientError::Refused)
    }
    fn terminal_release(&mut self, _: &str) -> Result<(), AcpClientError> {
        Err(AcpClientError::Refused)
    }
}

fn map_acp_fault(fault: AcpClientFault) -> TurnFailure {
    match fault {
        AcpClientFault::UnsupportedProtocolVersion | AcpClientFault::NotInitialized => {
            TurnFailure::UnsupportedVersion
        }
        AcpClientFault::Closed | AcpClientFault::Io => TurnFailure::Transport,
        AcpClientFault::Idle | AcpClientFault::Malformed | AcpClientFault::AgentError => {
            TurnFailure::ProviderError
        }
        AcpClientFault::TurnBudgetExceeded => TurnFailure::Timeout,
    }
}

fn context_prompt_text(context: &ConversationContextPackage) -> String {
    context
        .messages
        .last()
        .and_then(|message| {
            message
                .content
                .as_str()
                .map(str::to_owned)
                .or_else(|| {
                    message
                        .content
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
        })
        .unwrap_or_default()
}

/// ACP transport as an [`AgentAdapter`] (002-T17/T20 CODE).
///
/// Wraps the pinned ACP v1 client through the Conversation adapter phases.
/// Not a production Conversation dispatch factory: Core still selects OpenCode
/// HTTP only. Fixture/module conformance uses this boundary before any ACP
/// provider is launched.
pub(crate) struct AcpTransportAdapter<R: BufRead, W: Write, H: AcpClientHandler> {
    client: AcpClient<R, W>,
    handler: H,
    session_id: Option<String>,
    pending_prompt: Option<String>,
    cancel: CancelSignal,
}

impl<R: BufRead, W: Write, H: AcpClientHandler> AcpTransportAdapter<R, W, H> {
    pub(crate) fn new(client: AcpClient<R, W>, handler: H) -> Self {
        Self {
            client,
            handler,
            session_id: None,
            pending_prompt: None,
            cancel: CancelSignal::new(),
        }
    }

    pub(crate) fn with_cancel(mut self, cancel: CancelSignal) -> Self {
        self.cancel = cancel;
        self
    }
}

impl<R: BufRead, W: Write, H: AcpClientHandler> AgentAdapter for AcpTransportAdapter<R, W, H> {
    fn probe_version(&mut self) -> Result<AdapterVersionInfo, TurnFailure> {
        self.client.initialize().map_err(map_acp_fault)?;
        Ok(AdapterVersionInfo {
            adapter_version: "acp-transport-1.0.0".to_owned(),
            harness_version: Some(format!("acp-v{ACP_PROTOCOL_VERSION}")),
            capabilities: vec![AdapterCapability::Streaming, AdapterCapability::Interrupt],
        })
    }

    fn create_session(&mut self, workspace_directory: &Path) -> Result<String, TurnFailure> {
        let cwd = workspace_directory
            .to_str()
            .filter(|value| !value.is_empty())
            .ok_or(TurnFailure::StartupFailed)?;
        let session_id = self.client.session_new(cwd).map_err(map_acp_fault)?;
        self.session_id = Some(session_id.clone());
        Ok(session_id)
    }

    fn send_context(
        &mut self,
        native_session_id: &str,
        _native_message_id: &str,
        context: &ConversationContextPackage,
    ) -> Result<(), TurnFailure> {
        if self.session_id.as_deref() != Some(native_session_id) {
            return Err(TurnFailure::Transport);
        }
        self.pending_prompt = Some(context_prompt_text(context));
        Ok(())
    }

    fn drive_turn(
        &mut self,
        native_session_id: &str,
        _budget: StreamBudget,
    ) -> Result<TurnObservation, TurnFailure> {
        if self.session_id.as_deref() != Some(native_session_id) {
            return Err(TurnFailure::Transport);
        }
        let prompt = self
            .pending_prompt
            .take()
            .ok_or(TurnFailure::EmptyResponse)?;
        let cancel = self.cancel.clone();
        let outcome = self
            .client
            .prompt(
                native_session_id,
                &prompt,
                &mut self.handler,
                Some(&cancel),
            )
            .map_err(map_acp_fault)?;
        if cancel.is_requested() && matches!(outcome.stop_reason, AcpStopReason::Cancelled) {
            return Ok(TurnObservation::Stopped);
        }
        let answer_text = outcome
            .updates
            .iter()
            .filter_map(|update| match update {
                AcpSessionUpdate::AgentMessageChunk { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("");
        match outcome.stop_reason {
            AcpStopReason::EndTurn if !answer_text.is_empty() => {
                Ok(TurnObservation::Completed { answer_text })
            }
            AcpStopReason::EndTurn => Err(TurnFailure::EmptyResponse),
            AcpStopReason::Cancelled => Ok(TurnObservation::Stopped),
            AcpStopReason::Other => Err(TurnFailure::ProviderError),
        }
    }

    fn interrupt(&mut self, native_session_id: &str) -> Result<bool, TurnFailure> {
        if self.session_id.as_deref() != Some(native_session_id) {
            return Err(TurnFailure::Transport);
        }
        self.cancel.request();
        Ok(true)
    }

    fn shutdown(&mut self) -> bool {
        self.session_id = None;
        self.pending_prompt = None;
        true
    }
}

#[cfg(test)]
mod acp_client_adapter_tests {
    use super::*;
    use std::io::{self, BufReader, Read};
    use std::path::Path;
    use std::sync::mpsc;
    use std::thread;
    use storage_core::conversation::ConversationContextPackage;

    struct ChannelReader {
        receiver: mpsc::Receiver<Vec<u8>>,
        pending: Vec<u8>,
        /// When set, empty receives time out as `WouldBlock` so cancel can advance.
        poll_idle: bool,
    }

    impl Read for ChannelReader {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.pending.is_empty() {
                let next = if self.poll_idle {
                    match self.receiver.recv_timeout(ACP_CANCEL_POLL) {
                        Ok(bytes) => bytes,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            return Err(io::Error::from(ErrorKind::WouldBlock));
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(0),
                    }
                } else {
                    match self.receiver.recv() {
                        Ok(bytes) => bytes,
                        Err(_) => return Ok(0),
                    }
                };
                self.pending = next;
            }
            let count = buffer.len().min(self.pending.len());
            buffer[..count].copy_from_slice(&self.pending[..count]);
            self.pending.drain(..count);
            Ok(count)
        }
    }

    struct ChannelWriter(mpsc::Sender<Vec<u8>>);

    impl Write for ChannelWriter {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            self.0
                .send(buffer.to_vec())
                .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
            Ok(buffer.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    type Client = AcpClient<BufReader<ChannelReader>, ChannelWriter>;

    /// Connects a client to a fixture agent thread. The agent closure receives the
    /// lines the client sends and a sender for lines to the client.
    fn connect(
        agent: impl FnOnce(mpsc::Receiver<Vec<u8>>, mpsc::Sender<Vec<u8>>) + Send + 'static,
    ) -> (Client, thread::JoinHandle<()>) {
        connect_with_idle_poll(false, agent)
    }

    fn connect_with_idle_poll(
        poll_idle: bool,
        agent: impl FnOnce(mpsc::Receiver<Vec<u8>>, mpsc::Sender<Vec<u8>>) + Send + 'static,
    ) -> (Client, thread::JoinHandle<()>) {
        let (to_agent, agent_in) = mpsc::channel();
        let (to_client, client_in) = mpsc::channel();
        let handle = thread::spawn(move || agent(agent_in, to_client));
        let client = AcpClient::new(
            BufReader::new(ChannelReader {
                receiver: client_in,
                pending: Vec::new(),
                poll_idle,
            }),
            ChannelWriter(to_agent),
        );
        (client, handle)
    }

    fn accept_initialize(input: &mpsc::Receiver<Vec<u8>>, output: &mpsc::Sender<Vec<u8>>) {
        let init = recv_line(input).unwrap();
        assert_eq!(init["method"], "initialize");
        respond(
            output,
            &init,
            json!({"protocolVersion": 1, "agentCapabilities": {}}),
        );
    }

    fn recv_line(receiver: &mpsc::Receiver<Vec<u8>>) -> Option<Value> {
        let mut buffer = Vec::new();
        loop {
            buffer.extend(receiver.recv().ok()?);
            if buffer.ends_with(b"\n") {
                return serde_json::from_slice(&buffer).ok();
            }
        }
    }

    fn emit(sender: &mpsc::Sender<Vec<u8>>, value: Value) {
        let mut bytes = serde_json::to_vec(&value).unwrap();
        bytes.push(b'\n');
        let _ = sender.send(bytes);
    }

    #[derive(Default)]
    struct Recorder {
        permissions: Vec<AcpPermissionRequest>,
        reads: Vec<String>,
        writes: Vec<(String, String)>,
        terminals: Vec<String>,
        decision: Option<AcpPermissionDecision>,
    }

    impl AcpClientHandler for Recorder {
        fn request_permission(&mut self, request: &AcpPermissionRequest) -> AcpPermissionDecision {
            self.permissions.push(request.clone());
            self.decision.unwrap_or(AcpPermissionDecision::Deny)
        }
        fn fs_read_text_file(&mut self, path: &str) -> Result<String, AcpClientError> {
            if path.contains("..") {
                return Err(AcpClientError::OutsideWorkspace);
            }
            self.reads.push(path.to_owned());
            Ok("file body".to_owned())
        }
        fn fs_write_text_file(&mut self, path: &str, contents: &str) -> Result<(), AcpClientError> {
            self.writes.push((path.to_owned(), contents.to_owned()));
            Ok(())
        }
        fn terminal_create(
            &mut self,
            command: &str,
            _: &[String],
        ) -> Result<String, AcpClientError> {
            self.terminals.push(format!("create:{command}"));
            Ok("term-1".to_owned())
        }
        fn terminal_output(&mut self, id: &str) -> Result<String, AcpClientError> {
            self.terminals.push(format!("output:{id}"));
            Ok("ok".to_owned())
        }
        fn terminal_kill(&mut self, id: &str) -> Result<(), AcpClientError> {
            self.terminals.push(format!("kill:{id}"));
            Ok(())
        }
        fn terminal_release(&mut self, id: &str) -> Result<(), AcpClientError> {
            self.terminals.push(format!("release:{id}"));
            Ok(())
        }
    }

    fn respond(sender: &mpsc::Sender<Vec<u8>>, request: &Value, result: Value) {
        emit(
            sender,
            json!({"jsonrpc":"2.0","id":request["id"],"result":result}),
        );
    }

    #[test]
    fn acp_client_adapter_completes_the_lifecycle_and_routes_client_surfaces() {
        let (mut client, agent) = connect(|input, output| {
            let init = recv_line(&input).unwrap();
            assert_eq!(init["method"], "initialize");
            assert_eq!(init["params"]["protocolVersion"], 1);
            assert_eq!(init["params"]["clientCapabilities"]["terminal"], true);
            respond(
                &output,
                &init,
                json!({"protocolVersion": 1, "agentCapabilities": {}}),
            );
            let new = recv_line(&input).unwrap();
            assert_eq!(new["method"], "session/new");
            respond(&output, &new, json!({"sessionId": "s1"}));
            let prompt = recv_line(&input).unwrap();
            assert_eq!(prompt["method"], "session/prompt");
            emit(
                &output,
                json!({"jsonrpc":"2.0","method":"session/update","params":{
                "sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hi"}}}}),
            );
            // Client-surface requests.
            for (id, method, params) in [
                (
                    101,
                    "session/request_permission",
                    json!({"sessionId":"s1","toolCall":{"toolCallId":"t1","title":"Run tests"},
                    "options":[{"optionId":"yes","name":"Allow","kind":"allow_once"},{"optionId":"no","name":"Reject","kind":"reject_once"}]}),
                ),
                (
                    102,
                    "fs/read_text_file",
                    json!({"sessionId":"s1","path":"notes.txt"}),
                ),
                (
                    103,
                    "fs/write_text_file",
                    json!({"sessionId":"s1","path":"out.txt","content":"data"}),
                ),
                (
                    104,
                    "terminal/create",
                    json!({"sessionId":"s1","command":"ls","args":["-l"]}),
                ),
                (
                    105,
                    "terminal/output",
                    json!({"sessionId":"s1","terminalId":"term-1"}),
                ),
                (
                    106,
                    "terminal/kill",
                    json!({"sessionId":"s1","terminalId":"term-1"}),
                ),
                (
                    107,
                    "terminal/release",
                    json!({"sessionId":"s1","terminalId":"term-1"}),
                ),
            ] {
                emit(
                    &output,
                    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
                );
                let reply = recv_line(&input).unwrap();
                assert_eq!(reply["id"], id, "{method}");
                assert!(reply.get("error").is_none(), "{method} must succeed");
                if id == 101 {
                    assert_eq!(reply["result"]["outcome"]["optionId"], "yes");
                }
            }
            respond(&output, &prompt, json!({"stopReason":"end_turn"}));
        });
        client.initialize().unwrap();
        let session = client.session_new("/workspace").unwrap();
        let mut handler = Recorder {
            decision: Some(AcpPermissionDecision::Allow),
            ..Recorder::default()
        };
        let outcome = client
            .prompt(&session, "hello", &mut handler, None)
            .unwrap();
        agent.join().unwrap();
        assert_eq!(outcome.stop_reason, AcpStopReason::EndTurn);
        assert_eq!(
            outcome.updates,
            vec![AcpSessionUpdate::AgentMessageChunk { text: "hi".into() }]
        );
        assert_eq!(handler.permissions.len(), 1);
        assert_eq!(handler.permissions[0].title, "Run tests");
        assert_eq!(handler.reads, ["notes.txt"]);
        assert_eq!(handler.writes, [("out.txt".to_owned(), "data".to_owned())]);
        assert_eq!(handler.terminals.len(), 4);
        assert_eq!(outcome.refused_requests, 0);
    }

    #[test]
    fn acp_client_adapter_rejects_missing_or_non_v1_server_negotiation() {
        for response in [json!({"protocolVersion": 2}), json!({})] {
            let (mut client, agent) = connect(move |input, output| {
                let init = recv_line(&input).unwrap();
                assert_eq!(init["params"]["protocolVersion"], 1);
                respond(&output, &init, response);
            });
            assert_eq!(
                client.initialize().unwrap_err(),
                AcpClientFault::UnsupportedProtocolVersion
            );
            agent.join().unwrap();
        }
    }

    #[test]
    fn acp_client_adapter_never_applies_foreign_session_traffic() {
        let (mut client, agent) = connect(|input, output| {
            accept_initialize(&input, &output);
            respond(
                &output,
                &recv_line(&input).unwrap(),
                json!({"sessionId": "s1"}),
            );
            let prompt = recv_line(&input).unwrap();
            emit(
                &output,
                json!({"jsonrpc":"2.0","method":"session/update","params":{
                "sessionId":"other","update":{"sessionUpdate":"agent_message_chunk","content":{"text":"leak"}}}}),
            );
            // A foreign-session fs write must be refused before the handler runs.
            emit(
                &output,
                json!({"jsonrpc":"2.0","id":9,"method":"fs/write_text_file",
                "params":{"sessionId":"other","path":"x","content":"y"}}),
            );
            let reply = recv_line(&input).unwrap();
            assert!(reply.get("error").is_some());
            // So is an unknown agent method.
            emit(
                &output,
                json!({"jsonrpc":"2.0","id":10,"method":"vendor/unknown","params":{}}),
            );
            assert_eq!(recv_line(&input).unwrap()["error"]["code"], -32601);
            respond(&output, &prompt, json!({"stopReason":"end_turn"}));
        });
        client.initialize().unwrap();
        let session = client.session_new("/w").unwrap();
        let mut handler = Recorder::default();
        let outcome = client.prompt(&session, "p", &mut handler, None).unwrap();
        agent.join().unwrap();
        assert!(outcome.updates.is_empty());
        assert_eq!(outcome.foreign_dropped, 1);
        assert_eq!(outcome.refused_requests, 2);
        assert!(
            handler.writes.is_empty(),
            "foreign session must not reach the handler"
        );
    }

    #[test]
    fn acp_client_adapter_refuses_path_escape_and_never_invents_a_permission_grant() {
        let (mut client, agent) = connect(|input, output| {
            accept_initialize(&input, &output);
            respond(
                &output,
                &recv_line(&input).unwrap(),
                json!({"sessionId": "s1"}),
            );
            let prompt = recv_line(&input).unwrap();
            emit(
                &output,
                json!({"jsonrpc":"2.0","id":1,"method":"fs/read_text_file",
                "params":{"sessionId":"s1","path":"../../etc/passwd"}}),
            );
            assert!(recv_line(&input).unwrap().get("error").is_some());
            emit(
                &output,
                json!({"jsonrpc":"2.0","id":2,"method":"session/request_permission",
                "params":{"sessionId":"s1","toolCall":{"toolCallId":"t","title":"x"},
                "options":[{"optionId":"yes","name":"A","kind":"allow_once"}]}}),
            );
            // Deny with no reject option, and Defer: both answer cancelled, never allow.
            assert_eq!(
                recv_line(&input).unwrap()["result"]["outcome"]["outcome"],
                "cancelled"
            );
            respond(&output, &prompt, json!({"stopReason":"end_turn"}));
        });
        client.initialize().unwrap();
        let session = client.session_new("/w").unwrap();
        let mut handler = Recorder::default();
        client.prompt(&session, "p", &mut handler, None).unwrap();
        agent.join().unwrap();
        assert!(handler.reads.is_empty());
    }

    #[test]
    fn acp_client_adapter_sends_one_cancel_and_settles_on_the_agent_stop_reason() {
        let cancel = CancelSignal::new();
        let for_agent = cancel.clone();
        let (mut client, agent) = connect(move |input, output| {
            accept_initialize(&input, &output);
            respond(
                &output,
                &recv_line(&input).unwrap(),
                json!({"sessionId": "s1"}),
            );
            let prompt = recv_line(&input).unwrap();
            // Wake the client loop so it observes the cancel request.
            for_agent.request();
            emit(
                &output,
                json!({"jsonrpc":"2.0","method":"session/update","params":{
                "sessionId":"s1","update":{"sessionUpdate":"plan","entries":[{}]}}}),
            );
            let cancel_message = recv_line(&input).unwrap();
            assert_eq!(cancel_message["method"], "session/cancel");
            assert!(
                cancel_message.get("id").is_none(),
                "cancel is a notification"
            );
            respond(&output, &prompt, json!({"stopReason":"cancelled"}));
        });
        client.initialize().unwrap();
        let session = client.session_new("/w").unwrap();
        let mut handler = Recorder::default();
        let outcome = client
            .prompt(&session, "p", &mut handler, Some(&cancel))
            .unwrap();
        agent.join().unwrap();
        assert_eq!(outcome.stop_reason, AcpStopReason::Cancelled);
    }

    #[test]
    fn acp_client_adapter_requires_successful_initialize_before_session_or_prompt() {
        let (mut client, agent) = connect(|input, _output| {
            let _ = recv_line(&input);
        });
        assert_eq!(
            client.session_new("/w").unwrap_err(),
            AcpClientFault::NotInitialized
        );
        let mut handler = Recorder::default();
        assert_eq!(
            client
                .prompt("s1", "p", &mut handler, None)
                .unwrap_err(),
            AcpClientFault::NotInitialized
        );
        drop(client);
        let _ = agent.join();
    }

    #[test]
    fn acp_client_adapter_sends_cancel_while_the_provider_is_silent() {
        let cancel = CancelSignal::new();
        let for_agent = cancel.clone();
        let (mut client, agent) = connect_with_idle_poll(true, move |input, output| {
            accept_initialize(&input, &output);
            respond(
                &output,
                &recv_line(&input).unwrap(),
                json!({"sessionId": "s1"}),
            );
            let prompt = recv_line(&input).unwrap();
            // Request cancel while the agent stays silent (no wake update).
            for_agent.request();
            let cancel_message = recv_line(&input).unwrap();
            assert_eq!(cancel_message["method"], "session/cancel");
            respond(&output, &prompt, json!({"stopReason":"cancelled"}));
        });
        client.initialize().unwrap();
        let session = client.session_new("/w").unwrap();
        let mut handler = Recorder::default();
        let outcome = client
            .prompt(&session, "p", &mut handler, Some(&cancel))
            .unwrap();
        agent.join().unwrap();
        assert_eq!(outcome.stop_reason, AcpStopReason::Cancelled);
    }

    #[test]
    fn acp_client_adapter_bounds_retained_prompt_updates() {
        let (mut client, agent) = connect(|input, output| {
            accept_initialize(&input, &output);
            respond(
                &output,
                &recv_line(&input).unwrap(),
                json!({"sessionId": "s1"}),
            );
            let prompt = recv_line(&input).unwrap();
            for _ in 0..=ACP_MAX_TURN_UPDATES {
                emit(
                    &output,
                    json!({"jsonrpc":"2.0","method":"session/update","params":{
                    "sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"x"}}}}),
                );
            }
            let _ = prompt;
        });
        client.initialize().unwrap();
        let session = client.session_new("/w").unwrap();
        let mut handler = Recorder::default();
        assert_eq!(
            client.prompt(&session, "p", &mut handler, None).unwrap_err(),
            AcpClientFault::TurnBudgetExceeded
        );
        agent.join().unwrap();
    }

    #[test]
    fn acp_client_adapter_fails_closed_on_oversized_lines_closed_streams_and_agent_errors() {
        let (mut client, agent) = connect(|input, output| {
            let _ = recv_line(&input);
            let _ = output.send(vec![b'x'; ACP_MAX_LINE_BYTES + 10]);
        });
        assert_eq!(client.initialize().unwrap_err(), AcpClientFault::Malformed);
        agent.join().unwrap();

        let (mut closed, agent) = connect(|input, _output| {
            let _ = recv_line(&input);
        });
        assert_eq!(closed.initialize().unwrap_err(), AcpClientFault::Closed);
        agent.join().unwrap();

        let (mut errored, agent) = connect(|input, output| {
            let request = recv_line(&input).unwrap();
            emit(
                &output,
                json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-1,"message":"no"}}),
            );
        });
        assert_eq!(
            errored.initialize().unwrap_err(),
            AcpClientFault::AgentError
        );
        agent.join().unwrap();
    }

    #[test]
    fn acp_transport_adapter_drives_agent_adapter_phases_on_fixture_peer() {
        let (client, agent) = connect(|input, output| {
            accept_initialize(&input, &output);
            let new = recv_line(&input).unwrap();
            assert_eq!(new["method"], "session/new");
            respond(&output, &new, json!({"sessionId": "acp-adapter-s1"}));
            let prompt = recv_line(&input).unwrap();
            assert_eq!(prompt["method"], "session/prompt");
            emit(
                &output,
                json!({"jsonrpc":"2.0","method":"session/update","params":{
                    "sessionId":"acp-adapter-s1",
                    "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"adapter-hi"}}
                }}),
            );
            respond(&output, &prompt, json!({"stopReason":"end_turn"}));
        });
        let mut adapter = AcpTransportAdapter::new(client, NoHandler);
        let version = adapter.probe_version().expect("initialize");
        assert_eq!(version.adapter_version, "acp-transport-1.0.0");
        let session = adapter
            .create_session(Path::new("/workspace"))
            .expect("session");
        let context = ConversationContextPackage {
            conversation_id: "conversation-acp".to_owned(),
            target_agent_binding_id: "binding-acp".to_owned(),
            through_message_id: "message-acp".to_owned(),
            messages: vec![storage_core::conversation::ConversationContextMessage {
                message_id: "message-acp".to_owned(),
                role: "USER".to_owned(),
                turn_id: None,
                source_agent_binding_id: None,
                content: json!("hello-adapter"),
                resource_refs: json!([]),
                created_at: "2026-11-30T00:00:00Z".to_owned(),
            }],
            omitted_message_count: 0,
        };
        adapter
            .send_context(&session, "msg-1", &context)
            .expect("context");
        let observation = adapter
            .drive_turn(
                &session,
                StreamBudget {
                    idle_timeout: Duration::from_secs(1),
                    poll_interval: Duration::from_millis(50),
                    hard_ceiling: Duration::from_secs(5),
                    quiescence_timeout: Duration::from_secs(1),
                },
            )
            .expect("turn");
        assert_eq!(
            observation,
            TurnObservation::Completed {
                answer_text: "adapter-hi".to_owned(),
            }
        );
        assert!(adapter.shutdown());
        agent.join().unwrap();
    }

    #[test]
    fn acp_client_adapter_is_distinct_from_the_non_acp_opencode_launch_catalog() {
        use crate::agents::adapter::{AcpProvider, select_launch_entry};
        assert!(select_launch_entry(AcpProvider::ClaudeAgentSdk).is_some());
        assert!(select_launch_entry(AcpProvider::CodexAppServer).is_some());
    }
}
