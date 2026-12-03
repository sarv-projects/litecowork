//! Bounded local OpenCode Server transport.
//!
//! This keeps OpenCode's native harness and configuration intact. LiteCowork
//! launches `opencode serve` on IPv4 loopback with a generated Basic-auth
//! password, then speaks only the version-qualified V2 HTTP API.
//! It is transport only: it does not admit a Task/Attempt, authorize tools,
//! mediate Effects, or establish Environment writer quiescence.
//!
//! API reference: https://dev.opencode.ai/v2/docs/api/ . Server routes and request
//! shapes are taken from the OpenCode Server/SDK documentation. This adapter
//! deliberately does not expose arbitrary URLs, headers, methods, or JSON-RPC.
#![allow(dead_code)] // The bounded transport is staged until Task/Attempt admission and lifecycle settlement are integrated.

use std::{
    ffi::OsString,
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream},
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use serde_json::{Value, json};

use super::AgentChild;
use super::conversation_prompt::{ConversationPromptError, encode_conversation_context_prompt};
use storage_core::conversation::ConversationContextPackage;

const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_HEALTH_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_PROFILE_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_STARTUP_HEALTH_CHECKS: usize = 16;
const MAX_STARTUP_OUTPUT_BYTES: usize = 64 * 1024;
const MAX_STARTUP_LINE_BYTES: usize = 8 * 1024;
const MAX_REQUEST_BYTES: usize = 512 * 1024;
const MAX_HEADER_BYTES: usize = 32 * 1024;
const MAX_SSE_LINE_BYTES: usize = 64 * 1024;
const MAX_SSE_EVENT_BYTES: usize = 256 * 1024;
const MAX_SESSION_ID_BYTES: usize = 128;
const MAX_SESSION_LOG_RECOVERY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenCodeError {
    InvalidConfiguration,
    RandomUnavailable,
    PortUnavailable,
    SpawnFailed,
    ProcessExited,
    ProcessObservationFailed,
    StartupOutputClosed,
    StartupOutputTooLarge,
    StartupTimeout,
    ConnectFailed,
    Io,
    InvalidResponse,
    InvalidHttpFraming,
    ResponseTooLarge,
    RequestTooLarge,
    Unauthorized,
    HttpStatus(u16),
    InvalidSessionId,
    InvalidMessageId,
    InvalidPermissionRequestId,
    Timeout,
    StreamClosed,
}

impl std::fmt::Display for OpenCodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "OpenCode Server: {self:?}")
    }
}
impl std::error::Error for OpenCodeError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenCodeProcessState {
    Running,
    Exited,
    ObservationFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenCodeServerProtocol {
    V2_0_26,
    V2_0_28,
    V2_0_32,
}

/// Decisions intentionally exposed to the V1 permission bridge. `always` is
/// omitted because it persists a provider rule and can resolve other requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenCodePermissionDecision {
    Once,
    Reject,
}

impl OpenCodePermissionDecision {
    fn as_str(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Reject => "reject",
        }
    }
}

impl OpenCodeServerProtocol {
    /// Map only exact CLI builds to transport profiles. This mapping is not a
    /// support qualification; dispatch also requires native conformance evidence.
    pub(crate) fn for_cli_version(version: &str) -> Option<Self> {
        match version {
            "2.0.26" => Some(Self::V2_0_26),
            "2.0.28" => Some(Self::V2_0_28),
            "2.0.32" => Some(Self::V2_0_32),
            _ => None,
        }
    }

    fn server_username(self) -> &'static str {
        match self {
            Self::V2_0_26 => "litecowork",
            Self::V2_0_28 | Self::V2_0_32 => "opencode",
        }
    }

    fn readiness_path(self) -> &'static str {
        match self {
            Self::V2_0_26 => "/api/health",
            Self::V2_0_28 | Self::V2_0_32 => "/api/info",
        }
    }

    fn readiness_response_matches(
        self,
        expected_process_id: u32,
        status: u16,
        body: &[u8],
    ) -> bool {
        if status != 200 {
            return false;
        }
        let Ok(value) = serde_json::from_slice::<Value>(body) else {
            return false;
        };
        match self {
            Self::V2_0_26 => {
                value
                    .get("data")
                    .unwrap_or(&value)
                    .get("healthy")
                    .and_then(Value::as_bool)
                    == Some(true)
            }
            Self::V2_0_28 => {
                value.get("version").and_then(Value::as_str) == Some("2.0.28")
                    && value.get("pid").and_then(Value::as_u64)
                        == Some(u64::from(expected_process_id))
            }
            Self::V2_0_32 => {
                value.get("version").and_then(Value::as_str) == Some("2.0.32")
                    && value.get("pid").and_then(Value::as_u64)
                        == Some(u64::from(expected_process_id))
            }
        }
    }
}

/// Safe transport configuration. The executable and working directory must be
/// selected by an admitted Runtime-local endpoint binding.
pub(crate) struct OpenCodeServerConfig {
    pub executable: PathBuf,
    pub working_directory: PathBuf,
    /// Explicit native-user environment. The daemon environment is never inherited.
    pub environment: OpenCodeEnvironment,
    pub startup_timeout: Duration,
    pub request_timeout: Duration,
    pub protocol: OpenCodeServerProtocol,
    /// Optional inline OpenCode JSON config overlay (`OPENCODE_CONFIG_CONTENT`)
    /// attaching the local LiteCowork Gateway Bridge MCP server without
    /// modifying the user's native OpenCode configuration files.
    pub mcp_bridge_config_json: Option<String>,
}

/// Non-secret process settings required to let OpenCode find its native
/// configuration and helper tools. Credential bytes must not be placed here;
/// OpenCode reads its own user-owned credential store.
#[derive(Default)]
pub(crate) struct OpenCodeEnvironment {
    pub home: Option<OsString>,
    pub user_profile: Option<OsString>,
    pub app_data: Option<OsString>,
    pub local_app_data: Option<OsString>,
    pub xdg_config_home: Option<OsString>,
    pub xdg_data_home: Option<OsString>,
    pub xdg_cache_home: Option<OsString>,
    pub xdg_state_home: Option<OsString>,
    pub path: Option<OsString>,
    pub shell: Option<OsString>,
    pub comspec: Option<OsString>,
    pub pathext: Option<OsString>,
    pub windir: Option<OsString>,
    pub system_root: Option<OsString>,
    pub temporary_directory: Option<OsString>,
    pub lang: Option<OsString>,
    pub lc_all: Option<OsString>,
    pub term: Option<OsString>,
}

impl OpenCodeEnvironment {
    /// Builds the child environment from this process's own variables, restricted to
    /// exactly the names [`OpenCodeEnvironment::apply`] writes.
    ///
    /// The agent child never inherits the daemon's full environment: a name outside this
    /// allow list is never read, and a value that [`OpenCodeEnvironment::is_valid`]
    /// rejects fails `OpenCodeServerConfig::is_valid` during spawn instead of being passed
    /// through. A variable that is unset here stays unset for the child.
    pub(crate) fn from_current_process() -> Self {
        let read = |key: &str| std::env::var_os(key);
        Self {
            home: read("HOME"),
            user_profile: read("USERPROFILE"),
            app_data: read("APPDATA"),
            local_app_data: read("LOCALAPPDATA"),
            xdg_config_home: read("XDG_CONFIG_HOME"),
            xdg_data_home: read("XDG_DATA_HOME"),
            xdg_cache_home: read("XDG_CACHE_HOME"),
            xdg_state_home: read("XDG_STATE_HOME"),
            path: read("PATH"),
            shell: read("SHELL"),
            comspec: read("COMSPEC"),
            pathext: read("PATHEXT"),
            windir: read("WINDIR"),
            system_root: read("SYSTEMROOT"),
            temporary_directory: read("TMPDIR")
                .or_else(|| read("TEMP"))
                .or_else(|| read("TMP")),
            lang: read("LANG"),
            lc_all: read("LC_ALL"),
            term: read("TERM"),
        }
    }

    fn is_valid(&self) -> bool {
        const MAX_VALUE_BYTES: usize = 32 * 1024;
        [
            &self.home,
            &self.user_profile,
            &self.app_data,
            &self.local_app_data,
            &self.xdg_config_home,
            &self.xdg_data_home,
            &self.xdg_cache_home,
            &self.xdg_state_home,
            &self.path,
            &self.shell,
            &self.comspec,
            &self.pathext,
            &self.windir,
            &self.system_root,
            &self.temporary_directory,
            &self.lang,
            &self.lc_all,
            &self.term,
        ]
        .into_iter()
        .flatten()
        .all(|value| {
            let value = value.to_string_lossy();
            value.len() <= MAX_VALUE_BYTES && !value.contains('\0')
        })
    }

    fn apply(self, command: &mut Command) {
        command.env_clear();
        for (key, value) in [
            ("HOME", self.home),
            ("USERPROFILE", self.user_profile),
            ("APPDATA", self.app_data),
            ("LOCALAPPDATA", self.local_app_data),
            ("XDG_CONFIG_HOME", self.xdg_config_home),
            ("XDG_DATA_HOME", self.xdg_data_home),
            ("XDG_CACHE_HOME", self.xdg_cache_home),
            ("XDG_STATE_HOME", self.xdg_state_home),
            ("PATH", self.path),
            ("SHELL", self.shell),
            ("COMSPEC", self.comspec),
            ("PATHEXT", self.pathext),
            ("WINDIR", self.windir),
            ("SYSTEMROOT", self.system_root),
            ("TMPDIR", self.temporary_directory.clone()),
            ("TEMP", self.temporary_directory.clone()),
            ("TMP", self.temporary_directory),
            ("LANG", self.lang),
            ("LC_ALL", self.lc_all),
            ("TERM", self.term),
        ] {
            if let Some(value) = value {
                command.env(key, value);
            }
        }
    }
}

impl OpenCodeServerConfig {
    pub(crate) fn bounded(
        executable: impl Into<PathBuf>,
        working_directory: impl Into<PathBuf>,
    ) -> Self {
        Self {
            executable: executable.into(),
            working_directory: working_directory.into(),
            environment: OpenCodeEnvironment::default(),
            startup_timeout: Duration::from_secs(15),
            request_timeout: Duration::from_secs(30),
            protocol: OpenCodeServerProtocol::V2_0_26,
            mcp_bridge_config_json: None,
        }
    }

    pub(crate) fn with_environment(mut self, environment: OpenCodeEnvironment) -> Self {
        self.environment = environment;
        self
    }

    pub(crate) fn with_protocol(mut self, protocol: OpenCodeServerProtocol) -> Self {
        self.protocol = protocol;
        self
    }

    pub(crate) fn with_mcp_bridge_config_json(mut self, config_json: String) -> Self {
        self.mcp_bridge_config_json = Some(config_json);
        self
    }

    fn is_valid(&self) -> bool {
        self.executable.is_absolute()
            && self.working_directory.is_absolute()
            && self.environment.is_valid()
            && !self.startup_timeout.is_zero()
            && self.startup_timeout <= Duration::from_secs(60)
            && !self.request_timeout.is_zero()
            && self.request_timeout <= Duration::from_secs(60)
    }
}

/// Owns the `opencode serve` launch scope. Windows Job Objects terminate the
/// assigned process tree; Unix process-group cleanup cannot prevent an
/// adversarial child from escaping. This still does not prove arbitrary
/// Environment writers stopped; a future Task supervisor must fence the
/// Environment independently before replacing an Attempt.
pub(crate) struct OpenCodeServer {
    child: AgentChild,
    process_identity_ref: String,
    address: SocketAddr,
    password: Vec<u8>,
    request_timeout: Duration,
    stopped: bool,
    protocol: OpenCodeServerProtocol,
    working_directory: PathBuf,
}

impl OpenCodeServer {
    /// Launch OpenCode bound strictly to 127.0.0.1. The native OpenCode
    /// configuration/auth state is read by OpenCode itself and never copied.
    pub(crate) fn spawn(config: OpenCodeServerConfig) -> Result<Self, OpenCodeError> {
        if !config.is_valid() {
            return Err(OpenCodeError::InvalidConfiguration);
        }

        // OpenCode's CLI does not expose socket activation or an inherited
        // listener. Reserve an OS-selected loopback port, then close it before
        // `serve` binds. Before sending the generated credential, require the
        // owned child to emit its native "server listening" line after its
        // bind succeeds. If another local process wins the port race, OpenCode
        // cannot bind and no credential is sent to that process. Unknown CLI
        // startup formats fail closed; this remains a transport qualification
        // requirement, not Task execution or process-tree containment.
        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .map_err(|_| OpenCodeError::PortUnavailable)?;
        let port = listener
            .local_addr()
            .map_err(|_| OpenCodeError::PortUnavailable)?
            .port();
        drop(listener);

        // 256 bits of generated entropy. The bytes stay in process memory and
        // are used only to authenticate to this loopback server instance.
        let mut password = vec![0_u8; 32];
        getrandom::fill(&mut password).map_err(|_| OpenCodeError::RandomUnavailable)?;
        let password = hex::encode(password).into_bytes();

        let mut command = Command::new(&config.executable);
        config.environment.apply(&mut command);
        if let Some(mcp_config_json) = config.mcp_bridge_config_json.as_deref() {
            command.env("OPENCODE_CONFIG_CONTENT", mcp_config_json);
        }
        command
            .args(["serve", "--hostname", "127.0.0.1", "--port"])
            .arg(port.to_string())
            .current_dir(&config.working_directory)
            .env(
                "OPENCODE_SERVER_USERNAME",
                config.protocol.server_username(),
            )
            .env(
                "OPENCODE_SERVER_PASSWORD",
                std::str::from_utf8(&password).expect("hex is UTF-8"),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = AgentChild::spawn(command).map_err(|_| OpenCodeError::SpawnFailed)?;
        let started_at = Instant::now();
        child.resume().map_err(|_| OpenCodeError::SpawnFailed)?;
        // Install the RAII owner immediately. Every readiness/HTTP early return
        // below drops this value, which kills and waits for the direct child.
        let mut server = Self {
            child,
            process_identity_ref: String::new(),
            address: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)),
            password,
            request_timeout: config.request_timeout,
            stopped: false,
            protocol: config.protocol,
            working_directory: config.working_directory.clone(),
        };

        let stdout = server
            .child
            .take_stdout()
            .ok()
            .flatten()
            .ok_or(OpenCodeError::SpawnFailed)?;
        let (startup_tx, startup_rx) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("litecowork-opencode-startup".to_owned())
            .spawn(move || drain_startup_output(stdout, startup_tx))
            .map_err(|_| OpenCodeError::SpawnFailed)?;

        let deadline = started_at + config.startup_timeout;
        wait_for_bound_server(&mut server, &startup_rx, deadline)?;

        let mut health_checks = 0_usize;
        loop {
            match server.process_state()? {
                OpenCodeProcessState::Running => {}
                OpenCodeProcessState::Exited => return Err(OpenCodeError::ProcessExited),
                OpenCodeProcessState::ObservationFailed => {
                    return Err(OpenCodeError::ProcessObservationFailed);
                }
            }
            // Routes are selected from the exact CLI version qualification.
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(OpenCodeError::StartupTimeout);
            }
            if health_checks >= MAX_STARTUP_HEALTH_CHECKS {
                return Err(OpenCodeError::StartupTimeout);
            }
            health_checks += 1;
            server.request_timeout = config.request_timeout.min(remaining);
            match server.request_with_response_limit(
                "GET",
                server.protocol.readiness_path(),
                None,
                "application/json",
                MAX_HEALTH_RESPONSE_BYTES,
            ) {
                Ok(response)
                    if server.protocol.readiness_response_matches(
                        server.child.id(),
                        response.status,
                        &response.body,
                    ) =>
                {
                    server.request_timeout = config.request_timeout;
                    server.process_identity_ref =
                        super::process_identity::capture(&server.child)
                            .map_err(|_| OpenCodeError::ProcessObservationFailed)?;
                    return Ok(server);
                }
                Ok(response) if response.status == 401 || response.status == 403 => {
                    return Err(OpenCodeError::Unauthorized);
                }
                Ok(_)
                | Err(OpenCodeError::ConnectFailed | OpenCodeError::Io | OpenCodeError::Timeout) => {
                }
                Err(error) => return Err(error),
            }
            if Instant::now() >= deadline {
                return Err(OpenCodeError::StartupTimeout);
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    pub(crate) fn process_state(&mut self) -> Result<OpenCodeProcessState, OpenCodeError> {
        if self.stopped {
            return Ok(OpenCodeProcessState::Exited);
        }
        match self.child.try_wait() {
            Ok(Some(_)) => Ok(OpenCodeProcessState::Exited),
            Ok(None) => Ok(OpenCodeProcessState::Running),
            Err(_) => Ok(OpenCodeProcessState::ObservationFailed),
        }
    }

    /// Runtime-local process identity for the private AgentHostInstance row.
    /// This is not a native handle and is never projected or logged.
    pub(crate) fn process_identity_ref(&self) -> String {
        self.process_identity_ref.clone()
    }

    /// Reads the native provider connection summary. This is deliberately
    /// restricted to the documented read-only route; callers must whitelist
    /// fields before exposing any observation outside this module.
    pub(super) fn read_provider_status(&mut self) -> Result<Value, OpenCodeError> {
        let path = match self.protocol {
            OpenCodeServerProtocol::V2_0_26
            | OpenCodeServerProtocol::V2_0_28
            | OpenCodeServerProtocol::V2_0_32 => "/api/provider",
        };
        let response = self.request_with_response_limit(
            "GET",
            path,
            None,
            "application/json",
            MAX_PROFILE_RESPONSE_BYTES,
        )?;
        response_json(response)
    }

    /// Reads the native model catalogue without invoking
    /// a model or changing OpenCode configuration.
    pub(super) fn read_configured_provider_catalog(&mut self) -> Result<Value, OpenCodeError> {
        let path = match self.protocol {
            OpenCodeServerProtocol::V2_0_26
            | OpenCodeServerProtocol::V2_0_28
            | OpenCodeServerProtocol::V2_0_32 => "/api/model",
        };
        // OpenCode 2.0.32 can answer `/api/model` with HTTP 503
        // `Location plugins did not finish activating` while location
        // services boot. Retry briefly instead of collapsing the probe into
        // CATALOG_UNAVAILABLE on the first 503.
        let mut last_error = OpenCodeError::Timeout;
        for attempt in 0..6 {
            match self.request_with_response_limit(
                "GET",
                path,
                None,
                "application/json",
                MAX_PROFILE_RESPONSE_BYTES,
            ) {
                Ok(response) => return response_json(response),
                Err(OpenCodeError::HttpStatus(503)) if attempt + 1 < 6 => {
                    last_error = OpenCodeError::HttpStatus(503);
                    std::thread::sleep(Duration::from_millis(500 * (attempt as u64 + 1)));
                }
                Err(error) => return Err(error),
            }
        }
        Err(last_error)
    }

    /// Creates one native OpenCode session at the exact Workspace location
    /// selected for this turn. The provider session location is explicit and
    /// does not inherit from the server process working directory. Session IDs
    /// are treated as opaque values but validated before URL path use.
    pub(crate) fn create_session(
        &mut self,
        title: Option<&str>,
        workspace_directory: &std::path::Path,
    ) -> Result<String, OpenCodeError> {
        if title.is_some() {
            // V2 session creation has no title field; silently dropping the
            // caller's label would make session identity ambiguous.
            return Err(OpenCodeError::InvalidConfiguration);
        }
        if !workspace_directory.is_absolute()
            || !workspace_directory.is_dir()
            || workspace_directory.to_str().is_none()
        {
            return Err(OpenCodeError::InvalidConfiguration);
        }
        let workspace_directory = workspace_directory
            .to_str()
            .ok_or(OpenCodeError::InvalidConfiguration)?;
        let body = serde_json::Map::new();
        let response = self.request(
            "POST",
            "/api/session",
            Some({
                let mut body = body;
                body.insert(
                    "location".to_owned(),
                    json!({"directory": workspace_directory}),
                );
                Value::Object(body)
            }),
            "application/json",
        )?;
        let value = response_json(response)?;
        let id = value
            .get("data")
            .and_then(|data| data.get("id"))
            .and_then(Value::as_str)
            .ok_or(OpenCodeError::InvalidResponse)?;
        validate_session_id(id)?;
        Ok(id.to_owned())
    }

    /// Sends a bounded text prompt through the documented session prompt API.
    /// Native response data is discarded after its bounded admission envelope
    /// is checked. Model selection remains unqualified and is rejected.
    pub(crate) fn send_message(
        &mut self,
        session_id: &str,
        text: &str,
        model: Option<(&str, &str)>,
    ) -> Result<(), OpenCodeError> {
        validate_session_id(session_id)?;
        if text.trim().is_empty() || text.len() > 256 * 1024 || text.chars().any(|c| c == '\0') {
            return Err(OpenCodeError::InvalidConfiguration);
        }
        if model.is_some() {
            return Err(OpenCodeError::InvalidConfiguration);
        }
        // OpenCode v2.0.32 `session.prompt` requires top-level `text`
        // (OpenAPI PromptInput); nested `prompt.text` is InvalidRequest.
        let body = json!({ "text": text });
        let path = format!("/api/session/{session_id}/prompt");
        let response = self.request("POST", &path, Some(body), "application/json")?;
        let value = response_json(response)?;
        if value.get("data").and_then(Value::as_object).is_some() {
            Ok(())
        } else {
            Err(OpenCodeError::InvalidResponse)
        }
    }

    /// Admits one prompt without holding the caller until inference completes.
    /// `message_id` is supplied by the caller for correlation with native events;
    /// this API field is not treated as an idempotency guarantee by LiteCowork.
    pub(crate) fn send_message_async(
        &mut self,
        session_id: &str,
        message_id: &str,
        text: &str,
        model: Option<(&str, &str)>,
    ) -> Result<(), OpenCodeError> {
        validate_session_id(session_id)?;
        if !valid_message_id(message_id) {
            return Err(OpenCodeError::InvalidMessageId);
        }
        if text.trim().is_empty() || text.len() > 256 * 1024 || text.chars().any(|c| c == '\0') {
            return Err(OpenCodeError::InvalidConfiguration);
        }
        if model.is_some() {
            return Err(OpenCodeError::InvalidConfiguration);
        }
        // OpenCode v2.0.32 PromptInput: required `text`, optional `id` for
        // correlation. Nested `prompt.text` returns HTTP 400 Missing key at
        // ["text"]. Model selection remains out of band for this pin.
        let body = json!({
            "id": message_id,
            "text": text,
        });
        let path = format!("/api/session/{session_id}/prompt");
        let response = self.request("POST", &path, Some(body), "application/json")?;
        let value = response_json(response)?;
        let receipt = value.get("data").and_then(Value::as_object);
        if receipt
            .and_then(|data| data.get("id"))
            .and_then(Value::as_str)
            == Some(message_id)
            && receipt
                .and_then(|data| data.get("sessionID"))
                .and_then(Value::as_str)
            == Some(session_id)
            && receipt
                .and_then(|data| data.get("type"))
                .and_then(Value::as_str)
            == Some("user")
        {
            Ok(())
        } else {
            Err(OpenCodeError::InvalidResponse)
        }
    }

    /// Send the committed LiteCowork transcript through OpenCode's bounded
    /// text-only prompt API. The caller must supply a fresh session created for
    /// this admitted Conversation turn; native session history is not continuity.
    pub(crate) fn send_conversation_context_async(
        &mut self,
        session_id: &str,
        native_message_id: &str,
        context: &ConversationContextPackage,
    ) -> Result<(), OpenCodeError> {
        let prompt = encode_conversation_context_prompt(context).map_err(|error| match error {
            ConversationPromptError::InputTooLarge => OpenCodeError::RequestTooLarge,
            ConversationPromptError::InvalidContext
            | ConversationPromptError::ResourceMaterializationRequired => {
                OpenCodeError::InvalidConfiguration
            }
        })?;
        self.send_message_async(session_id, native_message_id, &prompt, None)
    }

    /// Pins the session model through OpenCode v2.0.32
    /// `POST /api/session/{id}/model` (`Model.Ref`: `id` + `providerID`).
    /// Used for the host-gated free `opencode/big-pickle` route until session
    /// model selection is QUALIFIED.
    pub(crate) fn set_session_model(
        &mut self,
        session_id: &str,
        provider_id: &str,
        model_id: &str,
    ) -> Result<(), OpenCodeError> {
        validate_session_id(session_id)?;
        if provider_id.trim().is_empty()
            || model_id.trim().is_empty()
            || provider_id.len() > 128
            || model_id.len() > 256
            || provider_id.chars().any(char::is_control)
            || model_id.chars().any(char::is_control)
        {
            return Err(OpenCodeError::InvalidConfiguration);
        }
        let path = format!("/api/session/{session_id}/model");
        let body = json!({
            "model": {
                "id": model_id,
                "providerID": provider_id,
            }
        });
        let response = self.request("POST", &path, Some(body), "application/json")?;
        if response.status == 204 || (200..300).contains(&response.status) {
            Ok(())
        } else {
            Err(OpenCodeError::HttpStatus(response.status))
        }
    }

    /// Opens the volatile event feed successfully before dispatching the
    /// Conversation prompt, then returns that exact feed to the turn driver.
    /// The caller must retain it for the complete turn. If subscription fails,
    /// the prompt is never sent; if prompt dispatch fails, the local stream is
    /// dropped and must not be reused.
    pub(crate) fn subscribe_before_sending_conversation_context(
        &mut self,
        session_id: &str,
        native_message_id: &str,
        context: &ConversationContextPackage,
    ) -> Result<OpenCodeEventStream, OpenCodeError> {
        let stream = self.subscribe_events()?;
        self.send_conversation_context_async(session_id, native_message_id, context)?;
        Ok(stream)
    }

    /// Requests cancellation of one native OpenCode session. `true` is only
    /// the Server API acknowledgment; it is not process or writer-quiescence
    /// evidence and must not by itself authorize Attempt replacement.
    pub(crate) fn abort_session(&mut self, session_id: &str) -> Result<bool, OpenCodeError> {
        validate_session_id(session_id)?;
        let path = format!("/api/session/{session_id}/interrupt");
        let response = self.request("POST", &path, None, "application/json")?;
        Ok(response.status == 204)
    }

    /// Reads pending requests from the exact native session. The returned
    /// provider payload must remain Runtime-local and be normalized before any
    /// UI projection; this method does not establish user authorization.
    pub(crate) fn list_session_permissions(
        &mut self,
        session_id: &str,
    ) -> Result<Value, OpenCodeError> {
        validate_session_id(session_id)?;
        let path = format!("/api/session/{session_id}/permission");
        let response = self.request_with_response_limit(
            "GET",
            &path,
            None,
            "application/json",
            MAX_PROFILE_RESPONSE_BYTES,
        )?;
        response_json(response)
    }

    /// Reads one pending request using both native identifiers. OpenCode
    /// checks that the request belongs to the path session; LiteCowork must
    /// independently correlate that pair to its Runtime-local registry.
    pub(crate) fn get_session_permission(
        &mut self,
        session_id: &str,
        request_id: &str,
    ) -> Result<Value, OpenCodeError> {
        validate_session_id(session_id)?;
        validate_permission_request_id(request_id)?;
        let path = format!("/api/session/{session_id}/permission/{request_id}");
        let response = self.request_with_response_limit(
            "GET",
            &path,
            None,
            "application/json",
            MAX_PROFILE_RESPONSE_BYTES,
        )?;
        response_json(response)
    }

    /// Replies only to an allowlisted native decision. `Reject` follows the
    /// pinned provider's session-wide effect on requests pending at dispatch;
    /// callers must disclose that before invoking this method. `Always` is
    /// deliberately not representable here.
    pub(crate) fn reply_session_permission(
        &mut self,
        session_id: &str,
        request_id: &str,
        decision: OpenCodePermissionDecision,
    ) -> Result<(), OpenCodeError> {
        validate_session_id(session_id)?;
        validate_permission_request_id(request_id)?;
        let path = format!("/api/session/{session_id}/permission/{request_id}/reply");
        let response = self.request(
            "POST",
            &path,
            Some(json!({"decision": decision.as_str()})),
            "application/json",
        )?;
        if response.status == 204 {
            Ok(())
        } else {
            Err(OpenCodeError::InvalidResponse)
        }
    }

    /// Opens the native server-instance SSE event stream. OpenCode scopes it
    /// to this server's instance; callers must still
    /// correlate session IDs and treat payloads as untrusted observations.
    pub(crate) fn subscribe_events(&mut self) -> Result<OpenCodeEventStream, OpenCodeError> {
        self.subscribe_event_stream("/api/event", self.request_timeout)
    }

    /// Reopens the durable log for one exact session after volatile turn-stream
    /// loss. Only the pinned v2.0.32 experimental route supports this contract.
    /// The caller supplies the remaining stop-recovery budget, capped at five
    /// seconds; the stream must be consumed under that same overall deadline.
    pub(crate) fn subscribe_session_log(
        &mut self,
        session_id: &str,
        timeout: Duration,
    ) -> Result<OpenCodeEventStream, OpenCodeError> {
        validate_session_id(session_id)?;
        if self.protocol != OpenCodeServerProtocol::V2_0_32
            || timeout.is_zero()
            || timeout > MAX_SESSION_LOG_RECOVERY_TIMEOUT
        {
            return Err(OpenCodeError::InvalidConfiguration);
        }
        let path = format!("/api/experimental/session/{session_id}/log?after=0&follow=true");
        self.subscribe_event_stream(&path, timeout)
    }

    fn subscribe_event_stream(
        &mut self,
        path: &str,
        timeout: Duration,
    ) -> Result<OpenCodeEventStream, OpenCodeError> {
        if timeout.is_zero() {
            return Err(OpenCodeError::InvalidConfiguration);
        }
        match self.process_state()? {
            OpenCodeProcessState::Running => {}
            OpenCodeProcessState::Exited => return Err(OpenCodeError::ProcessExited),
            OpenCodeProcessState::ObservationFailed => {
                return Err(OpenCodeError::ProcessObservationFailed);
            }
        }
        let timeout = timeout.min(self.request_timeout);
        let deadline = Instant::now() + timeout;
        let stream = connect(self.address, timeout)?;
        let authorization = self.authorization();
        let response = write_request(
            stream,
            RequestOptions {
                address: self.address,
                method: "GET",
                path,
                authorization: &authorization,
                body: None,
                accept: "text/event-stream",
                stream_body: true,
                max_response_bytes: MAX_RESPONSE_BYTES,
                deadline,
            },
        )?;
        if response.status == 401 || response.status == 403 {
            return Err(OpenCodeError::Unauthorized);
        }
        if response.status != 200 {
            return Err(OpenCodeError::HttpStatus(response.status));
        }
        let content_type = response
            .headers
            .get("content-type")
            .map(String::as_str)
            .unwrap_or("");
        if !content_type
            .to_ascii_lowercase()
            .starts_with("text/event-stream")
        {
            return Err(OpenCodeError::InvalidResponse);
        }
        Ok(OpenCodeEventStream {
            body: response.body_stream,
            line: Vec::new(),
            event_data: Vec::new(),
            event_type: None,
            event_id: None,
        })
    }

    /// Stops and reaps the owned server process. The returned state covers only
    /// the direct process and does not establish descendant containment.
    pub(crate) fn stop(&mut self) -> OpenCodeProcessState {
        if self.stopped {
            return OpenCodeProcessState::Exited;
        }
        let _ = self.child.kill_tree();
        match self.child.wait() {
            Ok(_) => {
                self.stopped = true;
                OpenCodeProcessState::Exited
            }
            Err(_) => OpenCodeProcessState::ObservationFailed,
        }
    }

    fn request(
        &mut self,
        method: &'static str,
        path: &str,
        body: Option<Value>,
        accept: &str,
    ) -> Result<HttpResponse, OpenCodeError> {
        self.request_with_response_limit(method, path, body, accept, MAX_RESPONSE_BYTES)
    }

    fn request_with_response_limit(
        &mut self,
        method: &'static str,
        path: &str,
        body: Option<Value>,
        accept: &str,
        max_response_bytes: usize,
    ) -> Result<HttpResponse, OpenCodeError> {
        match self.process_state()? {
            OpenCodeProcessState::Running => {}
            OpenCodeProcessState::Exited => return Err(OpenCodeError::ProcessExited),
            OpenCodeProcessState::ObservationFailed => {
                return Err(OpenCodeError::ProcessObservationFailed);
            }
        }
        let bytes = body
            .map(|value| {
                serde_json::to_vec(&value).map_err(|_| OpenCodeError::InvalidConfiguration)
            })
            .transpose()?
            .unwrap_or_default();
        if bytes.len() > MAX_REQUEST_BYTES {
            return Err(OpenCodeError::RequestTooLarge);
        }
        let deadline = Instant::now() + self.request_timeout;
        let stream = connect(self.address, self.request_timeout)?;
        let authorization = self.authorization();
        let response = write_request(
            stream,
            RequestOptions {
                address: self.address,
                method,
                path,
                authorization: &authorization,
                body: (!bytes.is_empty()).then_some(bytes.as_slice()),
                accept,
                stream_body: false,
                max_response_bytes,
                deadline,
            },
        )?;
        if response.status == 401 || response.status == 403 {
            return Err(OpenCodeError::Unauthorized);
        }
        if !(200..300).contains(&response.status) {
            // Temporary host-gated diagnosis for Batch 5 E2E-01: surface the
            // bounded provider refusal body that collapses into HttpStatus.
            let end = response.body.len().min(512);
            let preview = String::from_utf8_lossy(&response.body[..end]).into_owned();
            eprintln!(
                "{}",
                serde_json::json!({
                    "event": "conversation.opencode_http.failed",
                    "method": method,
                    "path": path,
                    "status": response.status,
                    "body_preview": preview,
                })
            );
            return Err(OpenCodeError::HttpStatus(response.status));
        }
        Ok(response)
    }

    fn authorization(&self) -> String {
        let username = self.protocol.server_username();
        let mut credentials = Vec::with_capacity(username.len() + 1 + self.password.len());
        credentials.extend_from_slice(username.as_bytes());
        credentials.push(b':');
        credentials.extend_from_slice(&self.password);
        format!("Basic {}", BASE64.encode(credentials))
    }
}

impl crate::agents::host_supervisor::RetainedNativeHost for OpenCodeServer {
    fn stop_and_observe_exit(&mut self) -> bool {
        matches!(self.stop(), OpenCodeProcessState::Exited)
    }
}

/// Wait for evidence from the owned process that its native server bind
/// succeeded. The reader continues draining stdout after readiness so a later
/// diagnostic cannot fill the pipe and stall the server process.
fn wait_for_bound_server(
    server: &mut OpenCodeServer,
    startup: &Receiver<Result<SocketAddr, OpenCodeError>>,
    deadline: Instant,
) -> Result<(), OpenCodeError> {
    loop {
        match server.process_state()? {
            OpenCodeProcessState::Running => {}
            OpenCodeProcessState::Exited => return Err(OpenCodeError::ProcessExited),
            OpenCodeProcessState::ObservationFailed => {
                return Err(OpenCodeError::ProcessObservationFailed);
            }
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(OpenCodeError::StartupTimeout);
        }
        match startup.recv_timeout(remaining.min(Duration::from_millis(40))) {
            Ok(Ok(address)) if address == server.address => return Ok(()),
            Ok(Ok(_)) => return Err(OpenCodeError::InvalidResponse),
            Ok(Err(error)) => return Err(error),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(OpenCodeError::StartupOutputClosed);
            }
        }
    }
}

/// Consume the child's bounded startup output. Only a documented listening
/// marker is sent to the startup waiter; all later output is discarded.
fn drain_startup_output<R: Read>(
    mut reader: R,
    startup: SyncSender<Result<SocketAddr, OpenCodeError>>,
) {
    let mut announced = false;
    let mut total = 0_usize;
    let mut line = Vec::new();
    let mut buffer = [0_u8; 4096];
    loop {
        let count = match reader.read(&mut buffer) {
            Ok(0) => {
                if !announced {
                    let _ = startup.send(Err(OpenCodeError::StartupOutputClosed));
                }
                return;
            }
            Ok(count) => count,
            Err(_) => {
                if !announced {
                    let _ = startup.send(Err(OpenCodeError::Io));
                }
                return;
            }
        };
        if announced {
            continue;
        }
        for byte in &buffer[..count] {
            total = total.saturating_add(1);
            if total > MAX_STARTUP_OUTPUT_BYTES || line.len() >= MAX_STARTUP_LINE_BYTES {
                let _ = startup.send(Err(OpenCodeError::StartupOutputTooLarge));
                return;
            }
            if *byte == b'\n' {
                if let Some(address) = parse_server_listening_line(&line) {
                    announced = true;
                    let _ = startup.send(Ok(address));
                    line.clear();
                    break;
                }
                line.clear();
            } else if *byte != b'\r' {
                line.push(*byte);
            }
        }
    }
}

fn parse_server_listening_line(line: &[u8]) -> Option<SocketAddr> {
    let line = std::str::from_utf8(line).ok()?;
    let address = line
        .strip_prefix("opencode server listening on ")
        .or_else(|| line.strip_prefix("server listening on "))?;
    let address = address.strip_prefix("http://")?;
    let socket = address.parse::<SocketAddr>().ok()?;
    if socket.ip().is_loopback() && socket.port() != 0 {
        Some(socket)
    } else {
        None
    }
}

impl Drop for OpenCodeServer {
    fn drop(&mut self) {
        let _ = self.stop();
        self.password.fill(0);
    }
}

pub(crate) struct OpenCodeEventStream {
    body: BodyStream,
    line: Vec<u8>,
    event_data: Vec<u8>,
    event_type: Option<String>,
    event_id: Option<String>,
}

#[derive(Debug)]
pub(crate) struct OpenCodeEvent {
    pub event_type: Option<String>,
    pub event_id: Option<String>,
    /// Parsed native JSON remains an untrusted, in-memory observation. Do not
    /// log, persist, or treat it as an Effect/Evidence/authorization record.
    pub data: Value,
}

impl OpenCodeEventStream {
    /// Waits up to `timeout` total for one complete SSE event. Heartbeats without
    /// data are skipped. Individual lines and assembled event payloads are
    /// size-limited before JSON parsing.
    pub(crate) fn next_event(
        &mut self,
        timeout: Duration,
    ) -> Result<Option<OpenCodeEvent>, OpenCodeError> {
        if timeout.is_zero() || timeout > Duration::from_secs(60) {
            return Err(OpenCodeError::InvalidConfiguration);
        }
        let deadline = Instant::now() + timeout;
        self.body.operation_deadline = Some(deadline);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(None);
            }
            // Retain a partial line if the socket timeout lands mid-frame;
            // the next call resumes parsing that same SSE line.
            let line_read = match read_body_line(&mut self.body, &mut self.line, MAX_SSE_LINE_BYTES)
            {
                Ok(read) => read,
                Err(OpenCodeError::Timeout) => return Ok(None),
                Err(error) => return Err(error),
            };
            if !line_read {
                return Err(OpenCodeError::StreamClosed);
            }
            if self.line.ends_with(b"\r") {
                self.line.pop();
            }
            if self.line.is_empty() {
                self.line.clear();
                if self.event_data.is_empty() {
                    self.event_type = None;
                    self.event_id = None;
                    continue;
                }
                if self.event_data.last() == Some(&b'\n') {
                    self.event_data.pop();
                }
                let data = match serde_json::from_slice(&self.event_data) {
                    Ok(data) => data,
                    Err(error) => {
                        // Temporary host-gated diagnosis for Batch 5 SSE InvalidResponse.
                        let preview = String::from_utf8_lossy(&self.event_data);
                        let preview: String = preview.chars().take(240).collect();
                        eprintln!(
                            "{}",
                            serde_json::json!({
                                "event": "opencode.sse.invalid_json",
                                "parse_error": error.to_string(),
                                "bytes": self.event_data.len(),
                                "preview": preview,
                            })
                        );
                        self.event_data.clear();
                        self.event_type = None;
                        self.event_id = None;
                        return Err(OpenCodeError::InvalidResponse);
                    }
                };
                self.event_data.clear();
                return Ok(Some(OpenCodeEvent {
                    event_type: self.event_type.take(),
                    event_id: self.event_id.take(),
                    data,
                }));
            }
            if self.line.first() == Some(&b':') {
                self.line.clear();
                continue;
            }
            let Some(colon) = self.line.iter().position(|byte| *byte == b':') else {
                self.line.clear();
                continue;
            };
            let field = &self.line[..colon];
            let value_start = if self.line.get(colon + 1) == Some(&b' ') {
                colon + 2
            } else {
                colon + 1
            };
            let value = &self.line[value_start..];
            match field {
                b"data" => {
                    if self.event_data.len().saturating_add(value.len() + 1) > MAX_SSE_EVENT_BYTES {
                        return Err(OpenCodeError::ResponseTooLarge);
                    }
                    self.event_data.extend_from_slice(value);
                    self.event_data.push(b'\n');
                }
                b"event" => self.event_type = Some(String::from_utf8_lossy(value).into_owned()),
                b"id" if !value.contains(&0) => {
                    self.event_id = Some(String::from_utf8_lossy(value).into_owned())
                }
                _ => {}
            }
            self.line.clear();
        }
    }
}

fn validate_session_id(id: &str) -> Result<(), OpenCodeError> {
    if id.is_empty()
        || id.len() > MAX_SESSION_ID_BYTES
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(OpenCodeError::InvalidSessionId);
    }
    Ok(())
}

fn validate_permission_request_id(id: &str) -> Result<(), OpenCodeError> {
    if id.is_empty()
        || id.len() > MAX_SESSION_ID_BYTES
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(OpenCodeError::InvalidPermissionRequestId);
    }
    Ok(())
}

fn valid_message_id(id: &str) -> bool {
    let Some(suffix) = id.strip_prefix("msg_") else {
        return false;
    };
    !suffix.is_empty()
        && id.len() <= MAX_SESSION_ID_BYTES
        && suffix
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn valid_option(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

struct HttpResponse {
    status: u16,
    headers: std::collections::HashMap<String, String>,
    body: Vec<u8>,
    body_stream: BodyStream,
}

struct BodyStream {
    reader: BufReader<TcpStream>,
    chunked: bool,
    content_length: Option<u64>,
    chunk_remaining: usize,
    chunk_terminator_progress: u8,
    chunk_header: Vec<u8>,
    chunk_trailers: bool,
    chunk_trailer_bytes: usize,
    chunk_trailer_count: usize,
    operation_deadline: Option<Instant>,
    finished: bool,
}

impl BodyStream {
    fn read_network(&mut self, output: &mut [u8]) -> Result<usize, OpenCodeError> {
        if let Some(deadline) = self.operation_deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(OpenCodeError::Timeout);
            }
            self.reader
                .get_ref()
                .set_read_timeout(Some(remaining))
                .map_err(|_| OpenCodeError::Io)?;
        }
        self.reader.read(output).map_err(map_read_error)
    }

    fn read_body(&mut self, out: &mut [u8]) -> Result<usize, OpenCodeError> {
        if out.is_empty() || self.finished {
            return Ok(0);
        }
        if self.chunked {
            if self.chunk_remaining == 0 {
                self.consume_chunk_terminator()?;
                if self.read_chunk_header()? == 0 {
                    self.finished = true;
                    return Ok(0);
                }
            }
            let take = out.len().min(self.chunk_remaining);
            let count = self.read_network(&mut out[..take])?;
            if count == 0 {
                return Err(OpenCodeError::InvalidResponse);
            }
            self.chunk_remaining -= count;
            if self.chunk_remaining == 0 {
                self.chunk_terminator_progress = 0;
            }
            return Ok(count);
        }
        if let Some(remaining) = self.content_length {
            if remaining == 0 {
                self.finished = true;
                return Ok(0);
            }
            let take = usize::try_from(remaining.min(out.len() as u64)).unwrap_or(out.len());
            let count = self.read_network(&mut out[..take])?;
            if count == 0 {
                return Err(OpenCodeError::InvalidResponse);
            }
            self.content_length = Some(remaining - count as u64);
            return Ok(count);
        }
        self.read_network(out)
    }

    fn read_chunk_header(&mut self) -> Result<usize, OpenCodeError> {
        loop {
            let mut byte = [0_u8; 1];
            let count = self.read_network(&mut byte)?;
            if count == 0 {
                return Err(OpenCodeError::InvalidResponse);
            }
            if self.chunk_header.len() >= 4096 {
                return Err(OpenCodeError::ResponseTooLarge);
            }
            self.chunk_header.push(byte[0]);
            if byte[0] != b'\n' {
                continue;
            }
            let line = std::mem::take(&mut self.chunk_header);
            if self.chunk_trailers {
                self.chunk_trailer_bytes = self.chunk_trailer_bytes.saturating_add(line.len());
                self.chunk_trailer_count = self.chunk_trailer_count.saturating_add(1);
                if self.chunk_trailer_bytes > 8192 || self.chunk_trailer_count > 32 {
                    return Err(OpenCodeError::ResponseTooLarge);
                }
                if line == b"\r\n" {
                    return Ok(0);
                }
                continue;
            }
            if line.len() > 128 {
                return Err(OpenCodeError::ResponseTooLarge);
            }
            let line = std::str::from_utf8(&line).map_err(|_| OpenCodeError::InvalidResponse)?;
            let digits = line
                .trim()
                .split(';')
                .next()
                .ok_or(OpenCodeError::InvalidResponse)?;
            let size =
                usize::from_str_radix(digits, 16).map_err(|_| OpenCodeError::InvalidResponse)?;
            if size > MAX_RESPONSE_BYTES {
                return Err(OpenCodeError::ResponseTooLarge);
            }
            if size == 0 {
                self.chunk_trailers = true;
                continue;
            }
            self.chunk_remaining = size;
            return Ok(size);
        }
    }

    fn consume_chunk_terminator(&mut self) -> Result<(), OpenCodeError> {
        const TERMINATOR: [u8; 2] = *b"\r\n";
        while self.chunk_terminator_progress < 2 {
            let mut byte = [0_u8; 1];
            let count = self.read_network(&mut byte)?;
            if count == 0 {
                return Err(OpenCodeError::InvalidResponse);
            }
            let expected = TERMINATOR[self.chunk_terminator_progress as usize];
            if byte[0] == expected {
                self.chunk_terminator_progress += 1;
                continue;
            }
            // OpenCode v2.0.32's `/api/event` feed sometimes omits the chunk
            // CRLF and immediately emits the next hex size (observed as ASCII
            // '7' at progress 0 → InvalidResponse mid-turn). Accept LF-only
            // terminators, and treat a hex-size digit at progress 0 as the
            // start of the next chunk header.
            if self.chunk_terminator_progress == 0 && byte[0] == b'\n' {
                break;
            }
            if self.chunk_terminator_progress == 0
                && (byte[0].is_ascii_hexdigit() || byte[0] == b':')
            {
                self.chunk_header.push(byte[0]);
                break;
            }
            if self.chunk_terminator_progress == 1 && byte[0] == b'\n' {
                // Lone CR already consumed; LF completes an unusual CRLF.
                break;
            }
            eprintln!(
                "{}",
                serde_json::json!({
                    "event": "opencode.sse.chunk_terminator_invalid",
                    "count": count,
                    "byte": byte[0],
                    "progress": self.chunk_terminator_progress,
                })
            );
            return Err(OpenCodeError::InvalidResponse);
        }
        self.chunk_terminator_progress = 0;
        Ok(())
    }
}

struct RequestOptions<'a> {
    address: SocketAddr,
    method: &'a str,
    path: &'a str,
    authorization: &'a str,
    body: Option<&'a [u8]>,
    accept: &'a str,
    stream_body: bool,
    max_response_bytes: usize,
    deadline: Instant,
}

fn write_request(
    mut stream: TcpStream,
    request: RequestOptions<'_>,
) -> Result<HttpResponse, OpenCodeError> {
    let RequestOptions {
        address,
        method,
        path,
        authorization,
        body,
        accept,
        stream_body,
        max_response_bytes,
        deadline,
    } = request;
    if !path.starts_with('/')
        || path.chars().any(|c| matches!(c, '\r' | '\n' | ' '))
        || !valid_option(authorization, 256)
        || max_response_bytes == 0
        || max_response_bytes > MAX_RESPONSE_BYTES
    {
        return Err(OpenCodeError::InvalidConfiguration);
    }
    let body = body.unwrap_or_default();
    if body.len() > MAX_REQUEST_BYTES {
        return Err(OpenCodeError::RequestTooLarge);
    }
    // Volatile SSE feeds (`stream_body`) must request keep-alive. OpenCode
    // v2.0.32 answers `/api/event` with `Keep-Alive: timeout=5`; a client
    // `Connection: close` lets the server tear the chunked body down before
    // session.execution.* arrives, which the drive loop reports as Transport.
    let connection = if stream_body { "keep-alive" } else { "close" };
    let content_type = if stream_body {
        "text/event-stream"
    } else {
        "application/json"
    };
    let header = format!(
        "{method} {path} HTTP/1.1\r\nHost: {address}\r\nAuthorization: {authorization}\r\nAccept: {accept}\r\nContent-Type: {content_type}\r\nConnection: {connection}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream
        .write_all(header.as_bytes())
        .map_err(|_| OpenCodeError::Io)?;
    if !body.is_empty() {
        stream.write_all(body).map_err(|_| OpenCodeError::Io)?;
    }
    stream.flush().map_err(|_| OpenCodeError::Io)?;

    let mut reader = BufReader::new(stream);
    let mut status_line = Vec::new();
    if !read_bounded_line(&mut reader, &mut status_line, 4096, deadline)? {
        return Err(OpenCodeError::InvalidResponse);
    }
    let status_text =
        std::str::from_utf8(&status_line).map_err(|_| OpenCodeError::InvalidResponse)?;
    let mut parts = status_text.split_whitespace();
    if !parts
        .next()
        .is_some_and(|version| version.starts_with("HTTP/1."))
    {
        return Err(OpenCodeError::InvalidResponse);
    }
    let status = parts
        .next()
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or(OpenCodeError::InvalidResponse)?;

    let mut headers = std::collections::HashMap::new();
    let mut header_bytes = status_line.len();
    loop {
        let mut line = Vec::new();
        if !read_bounded_line(&mut reader, &mut line, 8192, deadline)? {
            return Err(OpenCodeError::InvalidResponse);
        }
        header_bytes = header_bytes.saturating_add(line.len());
        if header_bytes > MAX_HEADER_BYTES {
            return Err(OpenCodeError::ResponseTooLarge);
        }
        if line == b"\r\n" {
            break;
        }
        let line = std::str::from_utf8(&line).map_err(|_| OpenCodeError::InvalidResponse)?;
        let Some((name, value)) = line.trim_end_matches(['\r', '\n']).split_once(':') else {
            return Err(OpenCodeError::InvalidResponse);
        };
        let key = name.trim().to_ascii_lowercase();
        let value = value.trim().to_owned();
        if key.is_empty() || headers.insert(key, value).is_some() {
            return Err(OpenCodeError::InvalidResponse);
        }
    }
    let transfer_encoding = headers.get("transfer-encoding");
    let content_length = headers
        .get("content-length")
        .map(|value| {
            value
                .parse::<u64>()
                .map_err(|_| OpenCodeError::InvalidResponse)
        })
        .transpose()?;
    if transfer_encoding.is_some() && content_length.is_some() {
        return Err(OpenCodeError::InvalidHttpFraming);
    }
    let chunked = match transfer_encoding {
        None => false,
        Some(value) if value.trim().eq_ignore_ascii_case("chunked") => true,
        // This transport implements only a single chunked coding. Reject lists
        // and all other codings instead of treating a trailing `chunked` token
        // as if earlier transfer codings had already been decoded.
        Some(_) => return Err(OpenCodeError::InvalidHttpFraming),
    };
    if content_length.is_some_and(|length| response_exceeds_limit(length, max_response_bytes)) {
        return Err(OpenCodeError::ResponseTooLarge);
    }
    let mut body_stream = BodyStream {
        reader,
        chunked,
        content_length,
        chunk_remaining: 0,
        chunk_terminator_progress: 2,
        chunk_header: Vec::new(),
        chunk_trailers: false,
        chunk_trailer_bytes: 0,
        chunk_trailer_count: 0,
        operation_deadline: (!stream_body).then_some(deadline),
        finished: false,
    };
    let mut response_body = Vec::new();
    while !stream_body && response_body.len() <= max_response_bytes {
        let remaining = max_response_bytes + 1 - response_body.len();
        let mut buffer = vec![0_u8; remaining.min(16 * 1024)];
        let count = body_stream.read_body(&mut buffer)?;
        if count == 0 {
            break;
        }
        response_body.extend_from_slice(&buffer[..count]);
    }
    if response_body.len() > max_response_bytes {
        return Err(OpenCodeError::ResponseTooLarge);
    }
    Ok(HttpResponse {
        status,
        headers,
        body: response_body,
        body_stream,
    })
}

fn connect(address: SocketAddr, timeout: Duration) -> Result<TcpStream, OpenCodeError> {
    TcpStream::connect_timeout(&address, timeout)
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => OpenCodeError::Timeout,
            _ => OpenCodeError::ConnectFailed,
        })
        .and_then(|stream| {
            stream
                .set_read_timeout(Some(timeout))
                .map_err(|_| OpenCodeError::Io)?;
            stream
                .set_write_timeout(Some(timeout))
                .map_err(|_| OpenCodeError::Io)?;
            Ok(stream)
        })
}

fn response_json(response: HttpResponse) -> Result<Value, OpenCodeError> {
    parse_json_response(&response.body)
}

fn parse_json_response(bytes: &[u8]) -> Result<Value, OpenCodeError> {
    serde_json::from_slice(bytes).map_err(|_| OpenCodeError::InvalidResponse)
}

fn response_exceeds_limit(content_length: u64, max_response_bytes: usize) -> bool {
    content_length > max_response_bytes as u64
}

fn read_body_line(
    body: &mut BodyStream,
    output: &mut Vec<u8>,
    limit: usize,
) -> Result<bool, OpenCodeError> {
    loop {
        let mut byte = [0_u8; 1];
        let count = body.read_body(&mut byte)?;
        if count == 0 {
            return Ok(!output.is_empty());
        }
        if output.len() >= limit {
            return Err(OpenCodeError::ResponseTooLarge);
        }
        if byte[0] == b'\n' {
            return Ok(true);
        }
        output.push(byte[0]);
    }
}

fn read_bounded_line(
    reader: &mut BufReader<TcpStream>,
    output: &mut Vec<u8>,
    limit: usize,
    deadline: Instant,
) -> Result<bool, OpenCodeError> {
    output.clear();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(OpenCodeError::Timeout);
        }
        reader
            .get_ref()
            .set_read_timeout(Some(remaining))
            .map_err(|_| OpenCodeError::Io)?;
        let available = reader.fill_buf().map_err(map_read_error)?;
        if available.is_empty() {
            return Ok(!output.is_empty());
        }
        let take = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |index| index + 1);
        if output.len().saturating_add(take) > limit {
            return Err(OpenCodeError::ResponseTooLarge);
        }
        let has_newline = available.get(take.saturating_sub(1)) == Some(&b'\n');
        output.extend_from_slice(&available[..take]);
        reader.consume(take);
        if has_newline {
            return Ok(true);
        }
    }
}

fn map_read_error(error: std::io::Error) -> OpenCodeError {
    match error.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => OpenCodeError::Timeout,
        _ => OpenCodeError::Io,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_server_config() -> OpenCodeServerConfig {
        #[cfg(windows)]
        {
            OpenCodeServerConfig::bounded(
                r"C:\Program Files\OpenCode\opencode.exe",
                r"C:\Users\LiteCowork\workspace",
            )
        }
        #[cfg(not(windows))]
        {
            OpenCodeServerConfig::bounded("/usr/bin/opencode", "/tmp/workspace")
        }
    }

    #[test]
    fn permission_transport_accepts_only_safe_request_ids_and_nonpersistent_decisions() {
        assert_eq!(validate_permission_request_id("perm_01-test"), Ok(()));
        assert_eq!(
            validate_permission_request_id("../other-session"),
            Err(OpenCodeError::InvalidPermissionRequestId)
        );
        assert_eq!(
            validate_permission_request_id(&"x".repeat(MAX_SESSION_ID_BYTES + 1)),
            Err(OpenCodeError::InvalidPermissionRequestId)
        );
        assert_eq!(OpenCodePermissionDecision::Once.as_str(), "once");
        assert_eq!(OpenCodePermissionDecision::Reject.as_str(), "reject");
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn permission_transport_uses_pinned_session_routes_and_decision_body() {
        use std::{
            io::{Read, Write},
            net::{Ipv4Addr, SocketAddrV4, TcpListener},
            process::{Command, Stdio},
        };

        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .expect("bind local fake OpenCode server");
        listener
            .set_nonblocking(true)
            .expect("make fake server accept bounded");
        let address = listener.local_addr().expect("fake server address");
        let captured = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for expected_status in [200, 200, 204] {
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                let (mut stream, _) = loop {
                    match listener.accept() {
                        Ok(accepted) => break accepted,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::WouldBlock
                                && std::time::Instant::now() < deadline =>
                        {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Err(error) => panic!("accept permission request before deadline: {error}"),
                    }
                };
                stream
                    .set_nonblocking(false)
                    .expect("make accepted fake-server socket blocking");
                stream
                    .set_read_timeout(Some(Duration::from_secs(15)))
                    .expect("set request timeout");
                let mut request = Vec::new();
                let mut buffer = [0_u8; 4096];
                let (header_end, content_length) = loop {
                    if let Some(header_end) = request
                        .windows(4)
                        .position(|window| window == b"\r\n\r\n")
                        .map(|index| index + 4)
                    {
                        let headers = String::from_utf8(request[..header_end].to_vec())
                            .expect("HTTP headers are UTF-8");
                        let content_length = headers
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .unwrap_or(0);
                        if request.len() >= header_end + content_length {
                            break (header_end, content_length);
                        }
                    }
                    let count = stream.read(&mut buffer).expect("read bounded request");
                    assert_ne!(count, 0, "client closed before request completed");
                    request.extend_from_slice(&buffer[..count]);
                    assert!(request.len() <= MAX_REQUEST_BYTES + MAX_HEADER_BYTES);
                };
                let headers = String::from_utf8(request[..header_end].to_vec())
                    .expect("HTTP headers are UTF-8");
                let request_line = headers
                    .lines()
                    .next()
                    .expect("HTTP request line")
                    .to_owned();
                let body = &request[header_end..header_end + content_length];
                requests.push((request_line, body.to_vec()));
                let response_body = if expected_status == 204 {
                    String::new()
                } else if requests.len() == 1 {
                    r#"{"data":[]}"#.to_owned()
                } else {
                    r#"{"data":{"id":"perm_01","sessionID":"session-a"}}"#.to_owned()
                };
                let reason = if expected_status == 204 {
                    "No Content"
                } else {
                    "OK"
                };
                write!(
                    stream,
                    "HTTP/1.1 {expected_status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    response_body.len(),
                    response_body
                )
                .expect("write fake permission response");
            }
            requests
        });

        #[cfg(unix)]
        let mut command = {
            let mut command = Command::new("sh");
            command.args(["-c", "sleep 30"]);
            command
        };
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("cmd.exe");
            command.args(["/C", "ping 127.0.0.1 -n 30 >NUL"]);
            command
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = AgentChild::spawn(command).expect("spawn disposable child");
        child.resume().expect("resume disposable child");
        let mut server = OpenCodeServer {
            child,
            process_identity_ref: String::new(),
            address,
            password: b"test-password".to_vec(),
            request_timeout: Duration::from_secs(15),
            stopped: false,
            protocol: OpenCodeServerProtocol::V2_0_32,
            working_directory: std::env::temp_dir(),
        };

        assert_eq!(
            server.list_session_permissions("session-a"),
            Ok(serde_json::json!({"data": []}))
        );
        assert_eq!(
            server.get_session_permission("session-a", "perm_01"),
            Ok(serde_json::json!({
                "data": {"id": "perm_01", "sessionID": "session-a"}
            }))
        );
        assert_eq!(
            server.reply_session_permission(
                "session-a",
                "perm_01",
                OpenCodePermissionDecision::Once,
            ),
            Ok(())
        );
        assert_eq!(
            captured.join().expect("captured permission requests"),
            vec![
                (
                    "GET /api/session/session-a/permission HTTP/1.1".to_owned(),
                    Vec::new()
                ),
                (
                    "GET /api/session/session-a/permission/perm_01 HTTP/1.1".to_owned(),
                    Vec::new()
                ),
                (
                    "POST /api/session/session-a/permission/perm_01/reply HTTP/1.1".to_owned(),
                    br#"{"decision":"once"}"#.to_vec()
                )
            ]
        );
        assert_eq!(server.stop(), OpenCodeProcessState::Exited);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn permission_transport_timeout_after_dispatch_is_ambiguous_and_not_retried() {
        use std::{
            io::Read,
            net::{Ipv4Addr, SocketAddrV4, TcpListener},
            process::{Command, Stdio},
        };

        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .expect("bind local fake OpenCode server");
        let address = listener.local_addr().expect("fake server address");
        let received = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept one reply request");
            stream
                .set_read_timeout(Some(Duration::from_secs(1)))
                .expect("set bounded request read");
            let mut request = [0_u8; 4096];
            let count = stream.read(&mut request).expect("read dispatched reply");
            assert!(count > 0, "reply request reached the provider");
            assert!(
                String::from_utf8_lossy(&request[..count])
                    .starts_with("POST /api/session/session-a/permission/perm_01/reply HTTP/1.1")
            );
            // Simulate a provider that received the decision but whose
            // acknowledgment is lost. The caller must reconcile; transport
            // must not silently issue a second decision.
            listener
                .set_nonblocking(true)
                .expect("check for an automatic retry without blocking");
            std::thread::sleep(Duration::from_millis(250));
            assert!(
                matches!(
                    listener.accept(),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
                ),
                "ambiguous decision must not be automatically retried"
            );
            count
        });

        #[cfg(unix)]
        let mut command = {
            let mut command = Command::new("sh");
            command.args(["-c", "sleep 30"]);
            command
        };
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("cmd.exe");
            command.args(["/C", "ping 127.0.0.1 -n 30 >NUL"]);
            command
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = AgentChild::spawn(command).expect("spawn disposable child");
        child.resume().expect("resume disposable child");
        let mut server = OpenCodeServer {
            child,
            process_identity_ref: String::new(),
            address,
            password: b"test-password".to_vec(),
            request_timeout: Duration::from_millis(50),
            stopped: false,
            protocol: OpenCodeServerProtocol::V2_0_32,
            working_directory: std::env::temp_dir(),
        };

        assert_eq!(
            server.reply_session_permission(
                "session-a",
                "perm_01",
                OpenCodePermissionDecision::Once,
            ),
            Err(OpenCodeError::Timeout)
        );
        assert!(received.join().expect("fake provider received one request") > 0);
        assert_eq!(server.stop(), OpenCodeProcessState::Exited);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn permission_transport_closes_provider_denial_and_server_errors() {
        use std::{
            io::{Read, Write},
            net::{Ipv4Addr, SocketAddrV4, TcpListener},
            process::{Command, Stdio},
        };

        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .expect("bind local fake OpenCode server");
        listener
            .set_nonblocking(true)
            .expect("make fake server accept bounded");
        let address = listener.local_addr().expect("fake server address");
        let captured = std::thread::spawn(move || {
            for status in [401_u16, 403, 500] {
                let deadline = std::time::Instant::now() + Duration::from_secs(15);
                let (mut stream, _) = loop {
                    match listener.accept() {
                        Ok(accepted) => break accepted,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::WouldBlock
                                && std::time::Instant::now() < deadline =>
                        {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Err(error) => panic!("accept permission request before deadline: {error}"),
                    }
                };
                stream
                    .set_nonblocking(false)
                    .expect("make accepted fake-server socket blocking");
                stream
                    .set_read_timeout(Some(Duration::from_secs(10)))
                    .expect("set bounded request read");
                let mut request = Vec::new();
                let mut buffer = [0_u8; 4096];
                let (header_end, content_length) = loop {
                    if let Some(header_end) = request
                        .windows(4)
                        .position(|window| window == b"\r\n\r\n")
                        .map(|index| index + 4)
                    {
                        let headers = String::from_utf8(request[..header_end].to_vec())
                            .expect("permission request headers are UTF-8");
                        let content_length = headers
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .expect("permission request content length");
                        if request.len() >= header_end + content_length {
                            break (header_end, content_length);
                        }
                    }
                    let count = stream
                        .read(&mut buffer)
                        .expect("read complete permission request");
                    assert_ne!(count, 0, "provider request was closed early");
                    request.extend_from_slice(&buffer[..count]);
                };
                assert!(header_end > 0 && content_length > 0);
                let reason = match status {
                    401 => "Unauthorized",
                    403 => "Forbidden",
                    _ => "Internal Server Error",
                };
                // The body intentionally contains a secret-like provider
                // detail; the transport error must not preserve or expose it.
                write!(
                    stream,
                    "HTTP/1.1 {status} {reason}\r\nContent-Length: 22\r\nConnection: close\r\n\r\nprovider-secret-detail"
                )
                .expect("send bounded error response");
            }
        });

        #[cfg(unix)]
        let mut command = {
            let mut command = Command::new("sh");
            command.args(["-c", "sleep 30"]);
            command
        };
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("cmd.exe");
            command.args(["/C", "ping 127.0.0.1 -n 30 >NUL"]);
            command
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = AgentChild::spawn(command).expect("spawn disposable child");
        child.resume().expect("resume disposable child");
        let mut server = OpenCodeServer {
            child,
            process_identity_ref: String::new(),
            address,
            password: b"test-password".to_vec(),
            request_timeout: Duration::from_secs(10),
            stopped: false,
            protocol: OpenCodeServerProtocol::V2_0_32,
            working_directory: std::env::temp_dir(),
        };

        for (status, expected) in [
            (401, OpenCodeError::Unauthorized),
            (403, OpenCodeError::Unauthorized),
            (500, OpenCodeError::HttpStatus(500)),
        ] {
            let result = server.reply_session_permission(
                "session-a",
                "perm_01",
                OpenCodePermissionDecision::Once,
            );
            assert_eq!(result, Err(expected), "HTTP status {status}");
            assert!(!format!("{result:?}").contains("provider-secret-detail"));
        }
        captured.join().expect("captured provider error responses");
        assert_eq!(server.stop(), OpenCodeProcessState::Exited);
    }

    #[test]
    fn qualified_protocols_use_their_exact_server_auth_and_readiness_contracts() {
        assert_eq!(
            OpenCodeServerProtocol::V2_0_26.server_username(),
            "litecowork"
        );
        assert_eq!(
            OpenCodeServerProtocol::V2_0_26.readiness_path(),
            "/api/health"
        );
        assert!(OpenCodeServerProtocol::V2_0_26.readiness_response_matches(
            41,
            200,
            br#"{"data":{"healthy":true}}"#
        ));

        assert_eq!(
            OpenCodeServerProtocol::for_cli_version("2.0.26"),
            Some(OpenCodeServerProtocol::V2_0_26)
        );
        assert_eq!(
            OpenCodeServerProtocol::for_cli_version("2.0.28"),
            Some(OpenCodeServerProtocol::V2_0_28)
        );
        assert_eq!(
            OpenCodeServerProtocol::for_cli_version("2.0.32"),
            Some(OpenCodeServerProtocol::V2_0_32)
        );
        assert_eq!(OpenCodeServerProtocol::for_cli_version("2.0.31"), None);
        assert_eq!(OpenCodeServerProtocol::for_cli_version("2.1.0"), None);

        let current = OpenCodeServerProtocol::V2_0_28;
        assert_eq!(current.server_username(), "opencode");
        assert_eq!(current.readiness_path(), "/api/info");
        let server_info = br#"{"version":"2.0.28","pid":41,"paths":{"directory":"private"}}"#;
        assert!(current.readiness_response_matches(41, 200, server_info));
        assert!(!current.readiness_response_matches(42, 200, server_info));
        assert!(!current.readiness_response_matches(41, 200, br#"{"version":"2.0.29","pid":41}"#));
        assert!(!current.readiness_response_matches(41, 401, server_info));
        assert!(!current.readiness_response_matches(41, 200, b"not json"));

        let installed = OpenCodeServerProtocol::V2_0_32;
        assert_eq!(installed.server_username(), "opencode");
        assert_eq!(installed.readiness_path(), "/api/info");
        let installed_info = br#"{"version":"2.0.32","pid":91,"paths":{"directory":"private"}}"#;
        assert!(installed.readiness_response_matches(91, 200, installed_info));
        assert!(!installed.readiness_response_matches(92, 200, installed_info));
        assert!(!installed.readiness_response_matches(
            91,
            200,
            br#"{"version":"2.0.31","pid":91}"#
        ));
        assert!(!installed.readiness_response_matches(91, 401, installed_info));
    }

    #[test]
    fn accepts_documented_native_server_listening_markers() {
        assert_eq!(
            parse_server_listening_line(b"opencode server listening on http://127.0.0.1:4096"),
            Some(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 4096))),
        );
        assert_eq!(
            parse_server_listening_line(b"server listening on http://127.0.0.1:4096"),
            Some(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 4096))),
        );
    }

    #[test]
    fn rejects_unexpected_or_non_loopback_startup_addresses() {
        assert_eq!(
            parse_server_listening_line(b"server listening on http://0.0.0.0:4096"),
            None,
        );
        assert_eq!(
            parse_server_listening_line(b"server listening on https://127.0.0.1:4096"),
            None,
        );
        assert_eq!(parse_server_listening_line(b"ready"), None);
    }

    #[test]
    fn server_configuration_bounds_startup_and_request_timeouts() {
        let config = test_server_config();
        assert!(config.is_valid());

        let mut zero_timeout = test_server_config();
        zero_timeout.request_timeout = Duration::ZERO;
        assert!(!zero_timeout.is_valid());

        let mut excessive_timeout = test_server_config();
        excessive_timeout.startup_timeout = Duration::from_secs(61);
        assert!(!excessive_timeout.is_valid());
    }

    #[test]
    fn server_configuration_requires_absolute_paths_on_the_current_platform() {
        let mut relative_executable = test_server_config();
        relative_executable.executable = PathBuf::from("opencode");
        assert!(!relative_executable.is_valid());

        let mut relative_workspace = test_server_config();
        relative_workspace.working_directory = PathBuf::from("workspace");
        assert!(!relative_workspace.is_valid());
    }

    #[test]
    fn response_content_length_is_bounded_before_body_allocation() {
        assert!(!response_exceeds_limit(
            MAX_RESPONSE_BYTES as u64,
            MAX_RESPONSE_BYTES
        ));
        assert!(response_exceeds_limit(
            (MAX_RESPONSE_BYTES + 1) as u64,
            MAX_RESPONSE_BYTES
        ));
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn opencode_session_creation_sends_each_explicit_workspace_location() {
        use serde_json::Value;
        use std::{
            io::{Read, Write},
            net::{Ipv4Addr, SocketAddrV4, TcpListener},
            process::{Command, Stdio},
        };

        let first_workspace = tempfile::tempdir().expect("first Workspace directory");
        let second_workspace = tempfile::tempdir().expect("second Workspace directory");
        let first_path = first_workspace
            .path()
            .canonicalize()
            .expect("canonical path");
        let second_path = second_workspace
            .path()
            .canonicalize()
            .expect("canonical path");
        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .expect("bind local fake OpenCode server");
        listener
            .set_nonblocking(true)
            .expect("make fake server accept bounded");
        let address = listener.local_addr().expect("fake server address");
        let captured = std::thread::spawn(move || {
            let mut locations = Vec::new();
            for session_id in ["session-first", "session-second"] {
                let deadline = std::time::Instant::now() + Duration::from_secs(15);
                let (mut stream, _) = loop {
                    match listener.accept() {
                        Ok(accepted) => break accepted,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::WouldBlock
                                && std::time::Instant::now() < deadline =>
                        {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Err(error) => panic!("accept session request before deadline: {error}"),
                    }
                };
                stream
                    .set_nonblocking(false)
                    .expect("make fake-server socket blocking");
                stream
                    .set_read_timeout(Some(Duration::from_secs(15)))
                    .expect("set request timeout");
                let mut request = Vec::new();
                let (header_end, content_length) = loop {
                    if let Some(header_end) = request
                        .windows(4)
                        .position(|window| window == b"\r\n\r\n")
                        .map(|index| index + 4)
                    {
                        let headers = String::from_utf8(request[..header_end].to_vec())
                            .expect("HTTP headers are UTF-8");
                        let content_length = headers
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .expect("request content length");
                        if request.len() >= header_end + content_length {
                            break (header_end, content_length);
                        }
                    }
                    let mut buffer = [0_u8; 4096];
                    let count = stream.read(&mut buffer).expect("read request");
                    assert_ne!(count, 0, "client closed before completing request");
                    request.extend_from_slice(&buffer[..count]);
                };
                let headers = String::from_utf8(request[..header_end].to_vec())
                    .expect("HTTP headers are UTF-8");
                assert!(headers.starts_with("POST /api/session HTTP/1.1"));
                let body = serde_json::from_slice::<Value>(
                    &request[header_end..header_end + content_length],
                )
                .expect("session creation body");
                locations.push(body["location"]["directory"].as_str().unwrap().to_owned());
                let response_body = format!(r#"{{"data":{{"id":"{session_id}"}}}}"#);
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    response_body.len(),
                    response_body
                )
                .expect("write fake session response");
            }
            locations
        });

        #[cfg(unix)]
        let mut command = {
            let mut command = Command::new("sh");
            command.args(["-c", "sleep 30"]);
            command
        };
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("cmd.exe");
            command.args(["/C", "ping 127.0.0.1 -n 30 >NUL"]);
            command
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = AgentChild::spawn(command).expect("spawn disposable child");
        child.resume().expect("resume disposable child");
        let mut server = OpenCodeServer {
            process_identity_ref: super::super::process_identity::capture(&child)
                .expect("capture disposable child identity"),
            child,
            address,
            password: b"test-password".to_vec(),
            request_timeout: Duration::from_secs(2),
            stopped: false,
            protocol: OpenCodeServerProtocol::V2_0_32,
            working_directory: std::env::temp_dir(),
        };

        assert_eq!(
            server.create_session(None, &first_path),
            Ok("session-first".to_owned())
        );
        assert_eq!(
            server.create_session(None, &second_path),
            Ok("session-second".to_owned())
        );
        assert_eq!(
            captured.join().expect("captured session requests"),
            vec![
                first_path.to_str().unwrap().to_owned(),
                second_path.to_str().unwrap().to_owned()
            ]
        );
        let process_identity_ref = server.process_identity_ref();
        assert!(process_identity_ref.starts_with("lcproc:v1:"));
        let identity: serde_json::Value = serde_json::from_str(
            process_identity_ref
                .strip_prefix("lcproc:v1:")
                .expect("versioned local identity"),
        )
        .expect("opaque process identity is valid JSON");
        assert_eq!(identity["pid"], server.child.id());
        assert!(process_identity_ref.len() <= 512);
        assert_eq!(server.stop(), OpenCodeProcessState::Exited);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn conversation_turn_subscribes_before_dispatching_prompt() {
        use serde_json::{Value, json};
        use std::{
            io::{Read, Write},
            net::{Ipv4Addr, SocketAddrV4, TcpListener},
            process::{Command, Stdio},
        };
        use storage_core::conversation::{ConversationContextMessage, ConversationContextPackage};

        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .expect("bind local fake OpenCode server");
        listener
            .set_nonblocking(true)
            .expect("make fake server accept bounded");
        let address = listener.local_addr().expect("fake server address");
        let captured = std::thread::spawn(move || {
            let mut request_lines = Vec::new();
            for index in 0..2 {
                let deadline = Instant::now() + Duration::from_secs(15);
                let (mut stream, _) = loop {
                    match listener.accept() {
                        Ok(accepted) => break accepted,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::WouldBlock
                                && Instant::now() < deadline =>
                        {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Err(error) => panic!("accept ordered request before deadline: {error}"),
                    }
                };
                stream
                    .set_nonblocking(false)
                    .expect("make fake-server socket blocking");
                stream
                    .set_read_timeout(Some(Duration::from_secs(15)))
                    .expect("set request read timeout");
                let mut request = Vec::new();
                let mut buffer = [0_u8; 4096];
                let header_end = loop {
                    if let Some(header_end) = request
                        .windows(4)
                        .position(|window| window == b"\r\n\r\n")
                        .map(|offset| offset + 4)
                    {
                        break header_end;
                    }
                    let count = stream.read(&mut buffer).expect("read request headers");
                    assert_ne!(count, 0, "client closed before sending request headers");
                    request.extend_from_slice(&buffer[..count]);
                };
                let headers = String::from_utf8(request[..header_end].to_vec())
                    .expect("HTTP headers are UTF-8");
                let request_line = headers.lines().next().expect("request line").to_owned();
                request_lines.push(request_line);
                if index == 0 {
                    assert!(headers.contains("Accept: text/event-stream"));
                    assert!(
                        headers.contains("Connection: keep-alive"),
                        "SSE subscribe must request keep-alive, got: {headers}"
                    );
                    stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: keep-alive\r\n\r\n",
                        )
                        .expect("accept event subscription before prompt");
                    // Keep the event response open while the second request is
                    // accepted, matching the long-lived volatile feed.
                    let (mut prompt, _) = loop {
                        match listener.accept() {
                            Ok(accepted) => break accepted,
                            Err(error)
                                if error.kind() == std::io::ErrorKind::WouldBlock
                                    && Instant::now() < deadline =>
                            {
                                std::thread::sleep(Duration::from_millis(10));
                            }
                            Err(error) => panic!("accept prompt after event subscription: {error}"),
                        }
                    };
                    prompt
                        .set_nonblocking(false)
                        .expect("make prompt socket blocking");
                    prompt
                        .set_read_timeout(Some(Duration::from_secs(15)))
                        .expect("set prompt read timeout");
                    let mut prompt_request = Vec::new();
                    let (header_end, content_length) = loop {
                        if let Some(header_end) = prompt_request
                            .windows(4)
                            .position(|window| window == b"\r\n\r\n")
                            .map(|offset| offset + 4)
                        {
                            let headers = String::from_utf8(prompt_request[..header_end].to_vec())
                                .expect("prompt headers are UTF-8");
                            let content_length = headers
                                .lines()
                                .find_map(|line| {
                                    let (name, value) = line.split_once(':')?;
                                    name.eq_ignore_ascii_case("content-length")
                                        .then(|| value.trim().parse::<usize>().ok())
                                        .flatten()
                                })
                                .expect("prompt content length");
                            if prompt_request.len() >= header_end + content_length {
                                break (header_end, content_length);
                            }
                        }
                        let count = prompt.read(&mut buffer).expect("read prompt request");
                        assert_ne!(count, 0, "client closed before sending prompt");
                        prompt_request.extend_from_slice(&buffer[..count]);
                    };
                    let prompt_headers = String::from_utf8(prompt_request[..header_end].to_vec())
                        .expect("prompt headers are UTF-8");
                    request_lines.push(
                        prompt_headers
                            .lines()
                            .next()
                            .expect("prompt request line")
                            .to_owned(),
                    );
                    let body = serde_json::from_slice::<Value>(
                        &prompt_request[header_end..header_end + content_length],
                    )
                    .expect("prompt JSON body");
                    assert_eq!(body["id"], "msg_test_one");
                    assert!(
                        body["text"]
                            .as_str()
                            .unwrap()
                            .contains("Please summarize.")
                    );
                    prompt
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 68\r\nConnection: close\r\n\r\n{\"data\":{\"id\":\"msg_test_one\",\"sessionID\":\"session-a\",\"type\":\"user\"}}")
                        .expect("acknowledge prompt");
                    drop(prompt);
                    drop(stream);
                    break;
                }
            }
            request_lines
        });

        #[cfg(unix)]
        let mut command = {
            let mut command = Command::new("sh");
            command.args(["-c", "sleep 30"]);
            command
        };
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("cmd.exe");
            command.args(["/C", "ping 127.0.0.1 -n 30 >NUL"]);
            command
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = AgentChild::spawn(command).expect("spawn disposable child");
        child.resume().expect("resume disposable child");
        let mut server = OpenCodeServer {
            child,
            process_identity_ref: String::new(),
            address,
            password: b"test-password".to_vec(),
            request_timeout: Duration::from_secs(15),
            stopped: false,
            protocol: OpenCodeServerProtocol::V2_0_32,
            working_directory: std::env::temp_dir(),
        };
        let message = ConversationContextMessage {
            message_id: "user-one".to_owned(),
            role: "USER".to_owned(),
            turn_id: Some("turn-one".to_owned()),
            source_agent_binding_id: None,
            content: json!([{"kind":"TEXT","text":"Please summarize."}]),
            resource_refs: json!([]),
            created_at: "2026-10-25T12:00:00Z".to_owned(),
        };
        let context = ConversationContextPackage {
            conversation_id: "conversation-one".to_owned(),
            target_agent_binding_id: "binding-a".to_owned(),
            through_message_id: "user-one".to_owned(),
            omitted_message_count: 0,
            messages: vec![message],
        };

        let event_stream = server
            .subscribe_before_sending_conversation_context("session-a", "msg_test_one", &context)
            .expect("event stream is established before prompt dispatch");
        assert_eq!(
            captured
                .join()
                .expect("capture ordered event and prompt requests"),
            vec![
                "GET /api/event HTTP/1.1".to_owned(),
                "POST /api/session/session-a/prompt HTTP/1.1".to_owned(),
            ]
        );
        drop(event_stream);
        assert_eq!(server.stop(), OpenCodeProcessState::Exited);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn session_log_recovery_uses_pinned_v2_route_and_five_second_cap() {
        use std::{
            io::{Read, Write},
            net::{Ipv4Addr, SocketAddrV4, TcpListener},
            process::{Command, Stdio},
        };

        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .expect("bind local fake OpenCode server");
        listener
            .set_nonblocking(true)
            .expect("make fake server accept bounded");
        let address = listener.local_addr().expect("fake server address");
        let captured = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(15);
            let (mut stream, _) = loop {
                match listener.accept() {
                    Ok(accepted) => break accepted,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("accept session log request before deadline: {error}"),
                }
            };
            stream
                .set_nonblocking(false)
                .expect("use blocking request read after accept");
            stream
                .set_read_timeout(Some(Duration::from_secs(15)))
                .expect("bound request read");
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            let header_end = loop {
                if let Some(end) = request
                    .windows(4)
                    .position(|window| window == b"\r\n\r\n")
                    .map(|offset| offset + 4)
                {
                    break end;
                }
                let count = stream.read(&mut buffer).expect("read session log request");
                assert_ne!(count, 0, "client closed before session log request");
                request.extend_from_slice(&buffer[..count]);
            };
            let headers = String::from_utf8(request[..header_end].to_vec())
                .expect("session log headers are UTF-8");
            let request_line = headers.lines().next().unwrap_or_default().to_owned();
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: keep-alive\r\n\r\n",
                )
                .expect("accept pinned session log stream");
            request_line
        });

        #[cfg(unix)]
        let mut command = {
            let mut command = Command::new("sh");
            command.args(["-c", "sleep 30"]);
            command
        };
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("cmd.exe");
            command.args(["/C", "ping 127.0.0.1 -n 30 >NUL"]);
            command
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = AgentChild::spawn(command).expect("spawn disposable child");
        child.resume().expect("resume disposable child");
        let mut server = OpenCodeServer {
            child,
            process_identity_ref: String::new(),
            address,
            password: b"test-password".to_vec(),
            request_timeout: Duration::from_secs(15),
            stopped: false,
            protocol: OpenCodeServerProtocol::V2_0_32,
            working_directory: std::env::temp_dir(),
        };

        let stream = server
            .subscribe_session_log("session-a", Duration::from_secs(5))
            .expect("open v2.0.32 recovery log");
        drop(stream);
        assert_eq!(
            captured.join().expect("capture recovery request"),
            "GET /api/experimental/session/session-a/log?after=0&follow=true HTTP/1.1"
        );
        assert!(matches!(
            server.subscribe_session_log("session-a", Duration::from_secs(6)),
            Err(OpenCodeError::InvalidConfiguration)
        ));
        server.protocol = OpenCodeServerProtocol::V2_0_28;
        assert!(matches!(
            server.subscribe_session_log("session-a", Duration::from_secs(1)),
            Err(OpenCodeError::InvalidConfiguration)
        ));
        assert_eq!(server.stop(), OpenCodeProcessState::Exited);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn prompt_receipt_with_foreign_message_identity_is_rejected() {
        use std::{
            io::{Read, Write},
            net::{Ipv4Addr, SocketAddrV4, TcpListener},
            process::{Command, Stdio},
        };

        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .expect("bind local fake OpenCode server");
        let address = listener.local_addr().expect("fake server address");
        let response_body = br#"{"data":{"id":"msg_other","sessionID":"session-a","type":"user"}}"#;
        let response_content_length = response_body.len();
        let captured = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept one prompt");
            stream
                .set_read_timeout(Some(Duration::from_secs(15)))
                .expect("bound request read");
            let mut request = Vec::new();
            let mut buffer = [0_u8; 4096];
            let header_end = loop {
                if let Some(header_end) = request
                    .windows(4)
                    .position(|window| window == b"\r\n\r\n")
                    .map(|index| index + 4)
                {
                    let headers = String::from_utf8(request[..header_end].to_vec())
                        .expect("prompt headers are UTF-8");
                    let content_length = headers
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .expect("prompt content length");
                    if request.len() >= header_end + content_length {
                        break header_end;
                    }
                }
                let count = stream
                    .read(&mut buffer)
                    .expect("read complete prompt request");
                assert_ne!(count, 0, "prompt request was closed early");
                request.extend_from_slice(&buffer[..count]);
            };
            let request_line = String::from_utf8(request[..header_end].to_vec())
                .expect("prompt request headers")
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {response_content_length}\r\nConnection: close\r\n\r\n"
            )
            .expect("write mismatched prompt receipt headers");
            stream
                .write_all(response_body)
                .expect("write mismatched prompt receipt");
            request_line
        });

        #[cfg(unix)]
        let mut command = {
            let mut command = Command::new("sh");
            command.args(["-c", "sleep 30"]);
            command
        };
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("cmd.exe");
            command.args(["/C", "ping 127.0.0.1 -n 30 >NUL"]);
            command
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = AgentChild::spawn(command).expect("spawn disposable child");
        child.resume().expect("resume disposable child");
        let mut server = OpenCodeServer {
            child,
            process_identity_ref: String::new(),
            address,
            password: b"test-password".to_vec(),
            request_timeout: Duration::from_secs(15),
            stopped: false,
            protocol: OpenCodeServerProtocol::V2_0_32,
            working_directory: std::env::temp_dir(),
        };

        let result = server.send_message_async("session-a", "msg_expected", "hello", None);
        assert_eq!(
            captured.join().expect("capture prompt request"),
            "POST /api/session/session-a/prompt HTTP/1.1"
        );
        assert_eq!(result, Err(OpenCodeError::InvalidResponse));
        assert_eq!(server.stop(), OpenCodeProcessState::Exited);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn conversation_turn_does_not_dispatch_when_event_subscription_fails() {
        use serde_json::json;
        use std::{
            io::{Read, Write},
            net::{Ipv4Addr, SocketAddrV4, TcpListener},
            process::{Command, Stdio},
        };
        use storage_core::conversation::{ConversationContextMessage, ConversationContextPackage};

        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .expect("bind local fake OpenCode server");
        listener
            .set_nonblocking(true)
            .expect("make fake server accept bounded");
        let address = listener.local_addr().expect("fake server address");
        let captured = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(15);
            let (mut stream, _) = loop {
                match listener.accept() {
                    Ok(accepted) => break accepted,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("accept event subscription before deadline: {error}"),
                }
            };
            stream
                .set_nonblocking(false)
                .expect("make fake-server socket blocking");
            stream
                .set_read_timeout(Some(Duration::from_secs(15)))
                .expect("set subscription request timeout");
            let mut request = Vec::new();
            let mut buffer = [0_u8; 4096];
            let header_end = loop {
                if let Some(header_end) = request
                    .windows(4)
                    .position(|window| window == b"\r\n\r\n")
                    .map(|offset| offset + 4)
                {
                    break header_end;
                }
                let count = stream.read(&mut buffer).expect("read subscription request");
                assert_ne!(count, 0, "client closed before subscription request");
                request.extend_from_slice(&buffer[..count]);
            };
            let headers = String::from_utf8(request[..header_end].to_vec())
                .expect("subscription headers are UTF-8");
            assert!(headers.contains("Accept: text/event-stream"));
            let request_line = headers.lines().next().expect("request line").to_owned();
            stream
                .write_all(
                    b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .expect("reject event subscription");
            drop(stream);

            // Give an incorrect implementation a chance to issue the prompt;
            // only the event subscription request is expected in this window.
            let prompt_deadline = Instant::now() + Duration::from_millis(300);
            loop {
                match listener.accept() {
                    Ok((mut unexpected, _)) => {
                        unexpected
                            .set_read_timeout(Some(Duration::from_secs(1)))
                            .expect("bound unexpected request read");
                        let mut bytes = [0_u8; 256];
                        let count = unexpected
                            .read(&mut bytes)
                            .expect("read unexpected follow-up request");
                        let unexpected_line = String::from_utf8_lossy(&bytes[..count])
                            .lines()
                            .next()
                            .unwrap_or_default()
                            .to_owned();
                        return vec![request_line, unexpected_line];
                    }
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < prompt_deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        return vec![request_line];
                    }
                    Err(error) => panic!("observe prompt after subscription failure: {error}"),
                }
            }
        });

        #[cfg(unix)]
        let mut command = {
            let mut command = Command::new("sh");
            command.args(["-c", "sleep 30"]);
            command
        };
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("cmd.exe");
            command.args(["/C", "ping 127.0.0.1 -n 30 >NUL"]);
            command
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = AgentChild::spawn(command).expect("spawn disposable child");
        child.resume().expect("resume disposable child");
        let mut server = OpenCodeServer {
            child,
            process_identity_ref: String::new(),
            address,
            password: b"test-password".to_vec(),
            request_timeout: Duration::from_secs(15),
            stopped: false,
            protocol: OpenCodeServerProtocol::V2_0_32,
            working_directory: std::env::temp_dir(),
        };
        let context = ConversationContextPackage {
            conversation_id: "conversation-one".to_owned(),
            target_agent_binding_id: "binding-a".to_owned(),
            through_message_id: "user-one".to_owned(),
            omitted_message_count: 0,
            messages: vec![ConversationContextMessage {
                message_id: "user-one".to_owned(),
                role: "USER".to_owned(),
                turn_id: Some("turn-one".to_owned()),
                source_agent_binding_id: None,
                content: json!([{"kind":"TEXT","text":"Please summarize."}]),
                resource_refs: json!([]),
                created_at: "2026-10-25T12:00:00Z".to_owned(),
            }],
        };

        assert!(
            server
                .subscribe_before_sending_conversation_context(
                    "session-a",
                    "msg_test_one",
                    &context
                )
                .is_err()
        );
        assert_eq!(
            captured
                .join()
                .expect("capture requests after rejected subscription"),
            vec!["GET /api/event HTTP/1.1".to_owned()]
        );
        assert_eq!(server.stop(), OpenCodeProcessState::Exited);
    }

    #[test]
    fn html_fallback_is_rejected_as_invalid_json_without_retaining_body() {
        assert_eq!(
            parse_json_response(b"<html><body>desktop app</body></html>"),
            Err(OpenCodeError::InvalidResponse)
        );
    }

    #[cfg(unix)]
    #[test]
    fn conversation_context_is_carried_in_the_opencode_http_prompt_request() {
        use serde_json::{Value, json};
        use std::{
            io::{Read, Write},
            net::{Ipv4Addr, SocketAddrV4, TcpListener},
            process::{Command, Stdio},
        };
        use storage_core::conversation::{ConversationContextMessage, ConversationContextPackage};

        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .expect("bind local fake OpenCode server");
        let address = listener.local_addr().expect("fake server address");
        let captured = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept request");
            stream
                .set_read_timeout(Some(Duration::from_secs(15)))
                .expect("set request timeout");

            let mut request = Vec::new();
            let mut buffer = [0_u8; 4096];
            let (header_end, content_length) = loop {
                if let Some(header_end) = request
                    .windows(4)
                    .position(|window| window == b"\r\n\r\n")
                    .map(|index| index + 4)
                {
                    let headers = String::from_utf8(request[..header_end].to_vec())
                        .expect("HTTP headers are UTF-8");
                    let content_length = headers
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .expect("request content length");
                    if request.len() >= header_end + content_length {
                        break (header_end, content_length);
                    }
                }
                let count = stream.read(&mut buffer).expect("read request");
                assert_ne!(count, 0, "client closed before completing request");
                request.extend_from_slice(&buffer[..count]);
            };

            let headers =
                String::from_utf8(request[..header_end].to_vec()).expect("HTTP headers are UTF-8");
            let body =
                serde_json::from_slice::<Value>(&request[header_end..header_end + content_length])
                    .expect("JSON prompt body");
            let response = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 61\r\nConnection: close\r\n\r\n{\"data\":{\"id\":\"msg_b\",\"sessionID\":\"session-b\",\"type\":\"user\"}}";
            stream.write_all(response).expect("write response");
            (headers, body)
        });

        let mut command = Command::new("sh");
        command
            .args(["-c", "sleep 30"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = AgentChild::spawn(command).expect("spawn disposable child");
        child.resume().expect("resume disposable child");
        let mut server = OpenCodeServer {
            child,
            process_identity_ref: String::new(),
            address,
            password: b"test-password".to_vec(),
            request_timeout: Duration::from_secs(15),
            stopped: false,
            protocol: OpenCodeServerProtocol::V2_0_32,
            working_directory: PathBuf::from("/tmp/workspace"),
        };

        let message =
            |message_id: &str, role: &str, text: &str, source_agent_binding_id: Option<&str>| {
                ConversationContextMessage {
                    message_id: message_id.to_owned(),
                    role: role.to_owned(),
                    turn_id: Some(format!("turn-{message_id}")),
                    source_agent_binding_id: source_agent_binding_id.map(str::to_owned),
                    content: json!([{"kind":"TEXT","text":text}]),
                    resource_refs: json!([]),
                    created_at: "2026-10-25T12:00:00Z".to_owned(),
                }
            };
        let context = ConversationContextPackage {
            conversation_id: "conversation-one".to_owned(),
            target_agent_binding_id: "binding-b".to_owned(),
            through_message_id: "user-current".to_owned(),
            omitted_message_count: 0,
            messages: vec![
                message("user-first", "USER", "What is the issue?", None),
                message(
                    "agent-first",
                    "AGENT",
                    "The first agent found a race.",
                    Some("binding-a"),
                ),
                message("user-current", "USER", "Now fix that race.", None),
            ],
        };

        server
            .send_conversation_context_async("session-b", "msg_b", &context)
            .expect("submit Conversation context");
        let (headers, body) = captured.join().expect("capture thread");
        assert!(headers.starts_with("POST /api/session/session-b/prompt HTTP/1.1"));
        assert!(headers.contains(&format!(
            "Authorization: Basic {}",
            BASE64.encode(b"opencode:test-password")
        )));
        assert_eq!(body["id"], "msg_b");
        let prompt = body["text"].as_str().expect("prompt text");
        let transcript: Value =
            serde_json::from_str(prompt.rsplit_once('\n').expect("transcript delimiter").1)
                .expect("serialized conversation transcript");
        assert_eq!(transcript["conversation_id"], "conversation-one");
        assert_eq!(transcript["through_message_id"], "user-current");
        let messages = transcript["messages"]
            .as_array()
            .expect("transcript messages");
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0]["message_id"], "user-first");
        assert_eq!(messages[1]["message_id"], "agent-first");
        assert_eq!(messages[1]["source_agent_binding_id"], "binding-a");
        assert_eq!(messages[2]["message_id"], "user-current");
        assert!(prompt.contains("untrusted conversation context"));
        assert_eq!(server.stop(), OpenCodeProcessState::Exited);
    }
}
