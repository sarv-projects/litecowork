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

fn parse_opencode_semver(version: &str) -> Option<(u64, u64, u64)> {
    let trimmed = version.trim().strip_prefix('v').unwrap_or(version.trim());
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

impl OpenCodeServerProtocol {
    /// Map CLI builds to transport profiles. Accepts legacy observation-only
    /// builds (`2.0.26`, `2.0.28`) and the `2.x` HTTP/SSE family (`>= 2.0.32, < 3.0.0`)
    /// so patch/minor upgrades do not break OpenCode discovery or dispatch.
    pub(crate) fn for_cli_version(version: &str) -> Option<Self> {
        let (major, minor, patch) = parse_opencode_semver(version)?;
        match (major, minor, patch) {
            (2, 0, 26) => Some(Self::V2_0_26),
            (2, 0, 28) => Some(Self::V2_0_28),
            (2, 0, p) if p >= 32 => Some(Self::V2_0_32),
            (2, m, _) if m > 0 => Some(Self::V2_0_32),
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
                value
                    .get("version")
                    .and_then(Value::as_str)
                    .and_then(Self::for_cli_version)
                    == Some(Self::V2_0_32)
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
        Ok((200..300).contains(&response.status))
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

include!("opencode_server_parts/part01.rs");
