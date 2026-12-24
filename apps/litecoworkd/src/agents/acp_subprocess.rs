//! Bounded ACP v1 subprocess transport for native BYOA agents
//! (`claude_agent_sdk_acp`, `codex_acp`, and future ACP providers).
//!
//! Spawns the registered ACP executable inside an owned `AgentChild` process
//! scope (Windows Job Object / Unix process group), negotiates the pinned ACP v1
//! wire version via [`AcpClient`], attaches the local LiteCowork Gateway Bridge
//! MCP server (`McpServerAttachment::litecowork_bridge`) on `session/new`, and
//! mediates `session/request_permission`, `fs/*`, and `terminal/*` fail-closed.

#![allow(dead_code)]

use std::{
    ffi::OsString,
    io::{self, BufRead, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread,
    time::Duration,
};

const ACP_STDOUT_POLL_TIMEOUT: Duration = Duration::from_millis(25);
const MAX_ACP_FS_READ_BYTES: u64 = 1024 * 1024;

/// Non-blocking `BufRead` adapter over `ChildStdout` using a dedicated reader
/// thread and bounded channel. When `poll_on_idle` is enabled (during
/// cancel-aware `session/prompt` turns), returns `ErrorKind::WouldBlock` when
/// no bytes arrive within `ACP_STDOUT_POLL_TIMEOUT` so `AcpClient::request_scoped`
/// can observe `CancelSignal` and emit `session/cancel` promptly on Windows & Unix.
/// For non-cancellable RPCs (`initialize`, `session/new`, or `prompt` without a
/// `CancelSignal`), blocks until bytes arrive or EOF so slow subprocess startups
/// (e.g., Python on Windows) never fail with spurious `WouldBlock` -> `Io`.
pub(crate) struct ChannelLineReader {
    rx: Receiver<io::Result<Vec<u8>>>,
    poll_on_idle: Arc<AtomicBool>,
    buf: Vec<u8>,
    pos: usize,
    eof: bool,
}

impl ChannelLineReader {
    fn spawn<R: Read + Send + 'static>(mut stdout: R, poll_on_idle: Arc<AtomicBool>) -> Self {
        let (tx, rx) = mpsc::sync_channel::<io::Result<Vec<u8>>>(64);
        let _ = thread::Builder::new()
            .name("litecowork-acp-stdout".to_owned())
            .spawn(move || {
                let mut chunk = [0u8; 4096];
                loop {
                    match stdout.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => {
                            if tx.send(Ok(chunk[..n].to_vec())).is_err() {
                                break;
                            }
                        }
                        Err(error) => {
                            let _ = tx.send(Err(error));
                            break;
                        }
                    }
                }
            });
        Self {
            rx,
            poll_on_idle,
            buf: Vec::new(),
            pos: 0,
            eof: false,
        }
    }
}

impl Read for ChannelLineReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let available = self.fill_buf()?;
        if available.is_empty() {
            return Ok(0);
        }
        let n = available.len().min(out.len());
        out[..n].copy_from_slice(&available[..n]);
        self.consume(n);
        Ok(n)
    }
}

impl BufRead for ChannelLineReader {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.pos < self.buf.len() {
            return Ok(&self.buf[self.pos..]);
        }
        if self.eof {
            return Ok(&[]);
        }
        if self.poll_on_idle.load(Ordering::Relaxed) {
            match self.rx.recv_timeout(ACP_STDOUT_POLL_TIMEOUT) {
                Ok(Ok(bytes)) => {
                    self.buf = bytes;
                    self.pos = 0;
                    Ok(&self.buf[..])
                }
                Ok(Err(error)) => Err(error),
                Err(RecvTimeoutError::Timeout) => Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "ACP stdout idle",
                )),
                Err(RecvTimeoutError::Disconnected) => {
                    self.eof = true;
                    Ok(&[])
                }
            }
        } else {
            match self.rx.recv() {
                Ok(Ok(bytes)) => {
                    self.buf = bytes;
                    self.pos = 0;
                    Ok(&self.buf[..])
                }
                Ok(Err(error)) => Err(error),
                Err(_) => {
                    self.eof = true;
                    Ok(&[])
                }
            }
        }
    }

    fn consume(&mut self, amt: usize) {
        self.pos = (self.pos + amt).min(self.buf.len());
        if self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
    }
}

use serde_json::Value;

use super::{
    AgentChild,
    acp_client::{AcpClient, AcpClientFault, AcpTurnOutcome},
    adapter::{AcpClientError, AcpClientHandler, AcpPermissionDecision, AcpPermissionRequest, CancelSignal},
    planning::{PlanningPermissionDecision, decide_planning_native_permission},
};

#[derive(Clone, Debug, Default)]
pub(crate) struct AcpSubprocessEnvironment {
    pub home: Option<OsString>,
    pub user_profile: Option<OsString>,
    pub app_data: Option<OsString>,
    pub local_app_data: Option<OsString>,
    pub xdg_config_home: Option<OsString>,
    pub xdg_data_home: Option<OsString>,
    pub path: Option<OsString>,
    pub comspec: Option<OsString>,
    pub pathext: Option<OsString>,
    pub system_root: Option<OsString>,
    pub temp: Option<OsString>,
}

impl AcpSubprocessEnvironment {
    pub(crate) fn from_current_process() -> Self {
        Self {
            home: std::env::var_os("HOME"),
            user_profile: std::env::var_os("USERPROFILE"),
            app_data: std::env::var_os("APPDATA"),
            local_app_data: std::env::var_os("LOCALAPPDATA"),
            xdg_config_home: std::env::var_os("XDG_CONFIG_HOME"),
            xdg_data_home: std::env::var_os("XDG_DATA_HOME"),
            path: std::env::var_os("PATH"),
            comspec: std::env::var_os("COMSPEC"),
            pathext: std::env::var_os("PATHEXT"),
            system_root: std::env::var_os("SYSTEMROOT"),
            temp: std::env::var_os("TEMP").or_else(|| std::env::var_os("TMPDIR")),
        }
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
            ("PATH", self.path),
            ("COMSPEC", self.comspec),
            ("PATHEXT", self.pathext),
            ("SYSTEMROOT", self.system_root),
            ("TEMP", self.temp.clone()),
            ("TMP", self.temp.clone()),
            ("TMPDIR", self.temp),
        ] {
            if let Some(val) = value {
                command.env(key, val);
            }
        }
    }
}

pub(crate) struct AcpSubprocessConfig {
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub working_directory: PathBuf,
    pub environment: AcpSubprocessEnvironment,
}

impl AcpSubprocessConfig {
    pub(crate) fn bounded(
        executable: impl Into<PathBuf>,
        working_directory: impl Into<PathBuf>,
    ) -> Self {
        Self {
            executable: executable.into(),
            args: Vec::new(),
            working_directory: working_directory.into(),
            environment: AcpSubprocessEnvironment::from_current_process(),
        }
    }

    pub(crate) fn with_args(mut self, args: Vec<String>) -> Self {
        self.args = args;
        self
    }

    fn is_valid(&self) -> bool {
        self.executable.is_absolute() && self.working_directory.is_absolute()
    }
}

/// Owned ACP v1 subprocess backed by `AgentChild` + `AcpClient`.
/// Contained spawns run the same client over AppContainer pipe handles.
pub(crate) struct AcpSubprocessHost {
    child: HostChild,
    client: Option<AcpClient<ChannelLineReader, Box<dyn io::Write + Send>>>,
    poll_on_idle: Arc<AtomicBool>,
    working_directory: PathBuf,
}

enum HostChild {
    Agent(AgentChild),
    #[cfg(windows)]
    Contained {
        process: windows_local_security::AppContainerProcess,
        _stderr: std::fs::File,
    },
}

impl HostChild {
    fn stop(&mut self) -> bool {
        match self {
            Self::Agent(child) => {
                let _ = child.kill_tree();
                child.wait().is_ok()
            }
            #[cfg(windows)]
            Self::Contained { process, .. } => {
                let _ = process.kill_tree();
                process.wait(Duration::from_secs(10)).is_ok()
            }
        }
    }
}

impl AcpSubprocessHost {
    pub(crate) fn spawn(config: AcpSubprocessConfig) -> Result<Self, AcpClientFault> {
        if !config.is_valid() {
            return Err(AcpClientFault::Malformed);
        }
        let mut command = Command::new(&config.executable);
        config.environment.apply(&mut command);
        command
            .args(&config.args)
            .current_dir(&config.working_directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        let mut child = AgentChild::spawn(command).map_err(|_| AcpClientFault::Io)?;
        child.resume().map_err(|_| AcpClientFault::Io)?;
        let stdin = child
            .take_stdin()
            .ok()
            .flatten()
            .ok_or(AcpClientFault::Io)?;
        let stdout = child
            .take_stdout()
            .ok()
            .flatten()
            .ok_or(AcpClientFault::Io)?;
        let poll_on_idle = Arc::new(AtomicBool::new(false));
        let client = AcpClient::new(
            ChannelLineReader::spawn(stdout, Arc::clone(&poll_on_idle)),
            Box::new(stdin) as Box<dyn io::Write + Send>,
        );
        Ok(Self {
            child: HostChild::Agent(child),
            client: Some(client),
            poll_on_idle,
            working_directory: config.working_directory,
        })
    }

    /// Spawn the ACP executable inside a zero-capability AppContainer + Job
    /// Object (B-35 contained transport): stdin/stdout/stderr are pipes, so
    /// no loopback networking is needed. Grant directories are ACE-granted
    /// to the container SID before spawn; the caller owns profile deletion.
    /// NOTE: the contained spawn inherits the daemon environment block
    /// (CreateProcessW env param is null in the container spawn API), so the
    /// config environment allowlist does not apply on this path.
    #[cfg(windows)]
    pub(crate) fn spawn_contained(
        config: AcpSubprocessConfig,
        profile: &windows_local_security::AppContainerProfile,
        grant_dirs: &[PathBuf],
    ) -> Result<Self, AcpClientFault> {
        Self::spawn_contained_with_access(config, profile, grant_dirs, &[])
    }

    /// Spawn inside a zero-capability AppContainer + Job Object with separate
    /// read-write (`grant_rw_dirs`) and read-execute-only (`grant_rx_dirs`) grants.
    #[cfg(windows)]
    pub(crate) fn spawn_contained_with_access(
        config: AcpSubprocessConfig,
        profile: &windows_local_security::AppContainerProfile,
        grant_rw_dirs: &[PathBuf],
        grant_rx_dirs: &[PathBuf],
    ) -> Result<Self, AcpClientFault> {
        if !config.is_valid() {
            return Err(AcpClientFault::Malformed);
        }
        if config.args.iter().any(|arg| arg.contains('"')) {
            return Err(AcpClientFault::Malformed);
        }
        for dir in grant_rw_dirs {
            profile
                .grant_directory_read_write(dir)
                .map_err(|_| AcpClientFault::Io)?;
        }
        for dir in grant_rx_dirs {
            profile
                .grant_directory_read_execute(dir)
                .map_err(|_| AcpClientFault::Io)?;
        }
        profile
            .grant_directory_read_write(&config.working_directory)
            .map_err(|_| AcpClientFault::Io)?;
        let mut command_line = format!("\"{}\"", config.executable.display());
        for arg in &config.args {
            command_line.push_str(&format!(" \"{arg}\""));
        }
        let limits = windows_local_security::JobResourceLimits {
            max_active_processes: Some(8),
            max_job_memory_bytes: Some(512 * 1024 * 1024),
            cpu_rate_percent: Some(50),
        };
        let (mut process, stdin, stdout, stderr) =
            windows_local_security::spawn_zero_capability_appcontainer_piped(
                profile,
                &config.executable,
                &command_line,
                Some(&config.working_directory),
                limits,
            )
            .map_err(|_| AcpClientFault::Io)?;
        // Drain stderr so a verbose peer cannot stall on a full pipe buffer.
        let stderr_sink = stderr.try_clone().map_err(|_| AcpClientFault::Io)?;
        let mut stderr_reader = stderr;
        let _ = thread::Builder::new()
            .name("litecowork-acp-stderr".to_owned())
            .spawn(move || {
                let mut chunk = [0_u8; 4096];
                loop {
                    match stderr_reader.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                }
            });
        process.resume().map_err(|_| AcpClientFault::Io)?;
        let poll_on_idle = Arc::new(AtomicBool::new(false));
        let client = AcpClient::new(
            ChannelLineReader::spawn(stdout, Arc::clone(&poll_on_idle)),
            Box::new(stdin) as Box<dyn io::Write + Send>,
        );
        Ok(Self {
            child: HostChild::Contained {
                process,
                _stderr: stderr_sink,
            },
            client: Some(client),
            poll_on_idle,
            working_directory: config.working_directory,
        })
    }

    pub(crate) fn initialize(&mut self) -> Result<Value, AcpClientFault> {
        self.client
            .as_mut()
            .ok_or(AcpClientFault::Closed)?
            .initialize()
    }

    pub(crate) fn create_session_with_mcp(
        &mut self,
        mcp_servers: &[Value],
    ) -> Result<String, AcpClientFault> {
        let cwd = self.working_directory.to_string_lossy().into_owned();
        self.client
            .as_mut()
            .ok_or(AcpClientFault::Closed)?
            .session_new_with_mcp_servers(&cwd, mcp_servers)
    }

    pub(crate) fn prompt(
        &mut self,
        session_id: &str,
        text: &str,
        handler: &mut dyn AcpClientHandler,
        cancel: Option<&CancelSignal>,
    ) -> Result<AcpTurnOutcome, AcpClientFault> {
        struct PollOnIdleGuard<'a>(&'a AtomicBool);
        impl Drop for PollOnIdleGuard<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Relaxed);
            }
        }
        self.poll_on_idle.store(cancel.is_some(), Ordering::Relaxed);
        let _guard = PollOnIdleGuard(&self.poll_on_idle);
        self.client
            .as_mut()
            .ok_or(AcpClientFault::Closed)?
            .prompt(session_id, text, handler, cancel)
    }

    #[allow(dead_code)]
    pub(crate) fn process_identity_ref(&self) -> Option<String> {
        match &self.child {
            HostChild::Agent(_) => None,
            #[cfg(windows)]
            HostChild::Contained { process, .. } => {
                Some(format!("windows-appcontainer-job:pid:{}", process.id()))
            }
        }
    }

    pub(crate) fn stop(&mut self) -> bool {
        // Drop stdin/stdout handles first so well-behaved ACP servers observe EOF,
        // then ensure the owned process tree terminates cleanly.
        self.client = None;
        self.child.stop()
    }
}

impl Drop for AcpSubprocessHost {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// Fail-closed ACP Client handler for Conversation / Task-planning sessions.
/// Enforces workspace root containment on `fs/read_text_file`, refuses
/// unmediated `fs/write_text_file` and `terminal/*`, and routes permissions
/// either through the closed planning allowlist or an explicit callback.
pub(crate) struct BoundedAcpClientHandler<F>
where
    F: FnMut(&AcpPermissionRequest) -> AcpPermissionDecision,
{
    workspace_root: PathBuf,
    permission_callback: F,
}

impl<F> BoundedAcpClientHandler<F>
where
    F: FnMut(&AcpPermissionRequest) -> AcpPermissionDecision,
{
    pub(crate) fn new(workspace_root: PathBuf, permission_callback: F) -> Self {
        Self {
            workspace_root,
            permission_callback,
        }
    }

    fn resolve_within_workspace(&self, raw_path: &str) -> Result<PathBuf, AcpClientError> {
        let root = std::fs::canonicalize(&self.workspace_root).map_err(|_| AcpClientError::Refused)?;
        let candidate = Path::new(raw_path);
        let joined = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            root.join(candidate)
        };
        let canonical = std::fs::canonicalize(&joined).map_err(|_| AcpClientError::Refused)?;
        if canonical.starts_with(&root) {
            Ok(canonical)
        } else {
            Err(AcpClientError::OutsideWorkspace)
        }
    }
}

impl<F> AcpClientHandler for BoundedAcpClientHandler<F>
where
    F: FnMut(&AcpPermissionRequest) -> AcpPermissionDecision,
{
    fn request_permission(&mut self, request: &AcpPermissionRequest) -> AcpPermissionDecision {
        (self.permission_callback)(request)
    }

    fn fs_read_text_file(&mut self, path: &str) -> Result<String, AcpClientError> {
        let safe_path = self.resolve_within_workspace(path)?;
        let file = std::fs::File::open(safe_path).map_err(|_| AcpClientError::Refused)?;
        let mut bytes = Vec::new();
        file.take(MAX_ACP_FS_READ_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| AcpClientError::Refused)?;
        if bytes.len() as u64 > MAX_ACP_FS_READ_BYTES {
            return Err(AcpClientError::Refused);
        }
        String::from_utf8(bytes).map_err(|_| AcpClientError::Refused)
    }

    fn fs_write_text_file(&mut self, _path: &str, _content: &str) -> Result<(), AcpClientError> {
        Err(AcpClientError::Refused)
    }

    fn terminal_create(&mut self, _command: &str, _args: &[String]) -> Result<String, AcpClientError> {
        Err(AcpClientError::Refused)
    }

    fn terminal_output(&mut self, _terminal_id: &str) -> Result<String, AcpClientError> {
        Err(AcpClientError::Refused)
    }

    fn terminal_kill(&mut self, _terminal_id: &str) -> Result<(), AcpClientError> {
        Err(AcpClientError::Refused)
    }

    fn terminal_release(&mut self, _terminal_id: &str) -> Result<(), AcpClientError> {
        Err(AcpClientError::Refused)
    }
}

/// Build an ACP handler wired to the closed Task-planning permission allowlist
/// (`decide_planning_native_permission` — allows only `task.read`, `plan.propose`,
/// `user.clarify`, denying all write/shell/network tools fail-closed).
pub(crate) fn planning_acp_handler(
    workspace_root: PathBuf,
) -> BoundedAcpClientHandler<impl FnMut(&AcpPermissionRequest) -> AcpPermissionDecision> {
    BoundedAcpClientHandler::new(workspace_root, |request| {
        match decide_planning_native_permission(&request.title) {
            PlanningPermissionDecision::AllowOnce => AcpPermissionDecision::Allow,
            PlanningPermissionDecision::Reject => AcpPermissionDecision::Deny,
        }
    })
}

/// Collect streamed text chunks from a completed ACP planning turn and stage
/// the parsed initial plan proposal into `RuntimeLocalPlanProposalStore` for
/// owner Accept. Malformed/oversized output fails closed and writes nothing.
#[allow(clippy::too_many_arguments)]
pub(crate) fn stage_plan_proposal_from_acp_outcome(
    store: &crate::plan_proposal_store::RuntimeLocalPlanProposalStore,
    workspace_id: &str,
    task_id: &str,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    agent_session_id: &str,
    task_spec_revision: u64,
    observed_at_ms: i64,
    outcome: &AcpTurnOutcome,
) -> Result<crate::plan_proposal_store::PendingPlanProposal, storage_core::StoreError> {
    let mut assembled = String::new();
    for update in &outcome.updates {
        if let super::adapter::AcpSessionUpdate::AgentMessageChunk { text } = update {
            assembled.push_str(text);
        }
    }
    super::planning::stage_plan_proposal_from_native_output(
        store,
        workspace_id,
        task_id,
        runtime_id,
        runtime_incarnation_id,
        agent_session_id,
        task_spec_revision,
        observed_at_ms,
        assembled.as_bytes(),
    )
}

/// P0-06 production variant: stage a completed ACP planning turn into the
/// authoritative SQLite v41 store (the path owner Accept now consumes).
#[allow(clippy::too_many_arguments)]
pub(crate) fn stage_plan_proposal_from_acp_outcome_sqlite(
    store: &storage_sqlite::SqlitePendingPlanProposalStore,
    workspace_id: &str,
    task_id: &str,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    agent_session_id: &str,
    task_spec_revision: u64,
    observed_at_ms: i64,
    outcome: &AcpTurnOutcome,
) -> Result<storage_core::PendingPlanProposalRecord, storage_core::StoreError> {
    let mut assembled = String::new();
    for update in &outcome.updates {
        if let super::adapter::AcpSessionUpdate::AgentMessageChunk { text } = update {
            assembled.push_str(text);
        }
    }
    super::planning::stage_plan_proposal_from_native_output_sqlite(
        store,
        workspace_id,
        task_id,
        runtime_id,
        runtime_incarnation_id,
        agent_session_id,
        task_spec_revision,
        observed_at_ms,
        assembled.as_bytes(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::acp_client::AcpStopReason;
    use crate::agents::adapter::AcpSessionUpdate;
    use crate::mcp_bridge::{BridgeScope, McpServerAttachment, SERVER_NAME};

    #[test]
    fn planning_acp_handler_enforces_closed_allowlist_and_workspace_boundary() {
        let dir = tempfile::tempdir().expect("tempdir");
        let allowed_file = dir.path().join("notes.txt");
        std::fs::write(&allowed_file, "hello workspace").expect("write");

        let mut handler = planning_acp_handler(dir.path().to_path_buf());
        assert_eq!(
            handler.request_permission(&AcpPermissionRequest {
                session_id: "ses-1".to_owned(),
                permission_id: "perm-1".to_owned(),
                title: "task.read".to_owned(),
            }),
            AcpPermissionDecision::Allow
        );
        assert_eq!(
            handler.request_permission(&AcpPermissionRequest {
                session_id: "ses-1".to_owned(),
                permission_id: "perm-2".to_owned(),
                title: "bash".to_owned(),
            }),
            AcpPermissionDecision::Deny
        );
        assert_eq!(
            handler
                .fs_read_text_file(allowed_file.to_str().expect("utf8"))
                .expect("reads inside workspace"),
            "hello workspace"
        );
        assert!(handler.fs_write_text_file("notes.txt", "overwrite").is_err());
        assert!(handler.terminal_create("cmd", &[]).is_err());
    }

    #[test]
    fn acp_subprocess_host_attaches_mcp_bridge_and_mediates_turn() {
        // Locate python or python3 to run a minimal real-pipe ACP v1 peer.
        let python = which_python();
        let Some(python_exe) = python else {
            return;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let script_path = dir.path().join("mock_acp_peer.py");
        let script = r#"
import json, sys

for raw in sys.stdin:
    msg = json.loads(raw)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {})
    if method == "initialize":
        out = {"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1, "agentCapabilities": {}}}
        sys.stdout.write(json.dumps(out) + "\n")
        sys.stdout.flush()
    elif method == "session/new":
        mcps = params.get("mcpServers", [])
        names = [m.get("name") for m in mcps if isinstance(m, dict)]
        sid = "ses_bridge_ok" if "litecowork-gateway" in names else "ses_missing_bridge"
        out = {"jsonrpc": "2.0", "id": mid, "result": {"sessionId": sid}}
        sys.stdout.write(json.dumps(out) + "\n")
        sys.stdout.flush()
    elif method == "session/prompt":
        sid = params.get("sessionId")
        # Request permission for a shell tool (expect Deny)
        perm_req = {
            "jsonrpc": "2.0",
            "id": 99,
            "method": "session/request_permission",
            "params": {"sessionId": sid, "toolCall": {"toolCallId": "tc-bash-1", "title": "bash"}}
        }
        sys.stdout.write(json.dumps(perm_req) + "\n")
        sys.stdout.flush()
        perm_resp = json.loads(sys.stdin.readline())
        outcome = perm_resp.get("result", {}).get("outcome", {}).get("outcome", "unknown")
        upd = {
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": f"perm={outcome}"}
                }
            }
        }
        sys.stdout.write(json.dumps(upd) + "\n")
        done = {"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}}
        sys.stdout.write(json.dumps(done) + "\n")
        sys.stdout.flush()
"#;
        std::fs::write(&script_path, script).expect("write mock peer");

        let config = AcpSubprocessConfig::bounded(python_exe, dir.path())
            .with_args(vec!["-u".to_owned(), script_path.to_string_lossy().into_owned()]);
        let mut host = AcpSubprocessHost::spawn(config).expect("spawn mock ACP peer");
        let init = host.initialize().expect("initialize ACP v1");
        assert_eq!(init["protocolVersion"], serde_json::json!(1));

        let attachment = McpServerAttachment::litecowork_bridge(
            Path::new("C:\\litecoworkd.exe"),
            None,
            Some("ws-1"),
            None,
            BridgeScope::Conversation,
        );
        let session_id = host
            .create_session_with_mcp(&[attachment.to_acp_value()])
            .expect("session/new");
        assert_eq!(session_id, "ses_bridge_ok", "{SERVER_NAME} must be attached");

        let mut handler = planning_acp_handler(dir.path().to_path_buf());
        let outcome = host
            .prompt(&session_id, "hello", &mut handler, None)
            .expect("prompt");
        assert_eq!(outcome.stop_reason, AcpStopReason::EndTurn);
        assert!(outcome.updates.iter().any(|u| {
            matches!(u, AcpSessionUpdate::AgentMessageChunk { text } if text.contains("perm=cancelled"))
        }));
        assert!(host.stop());
    }

    #[cfg(windows)]
    #[test]
    fn contained_acp_host_round_trips_mock_planning_turn_inside_container() {
        let dir = tempfile::tempdir().expect("tempdir");
        let script_path = dir.path().join("mock_plan_peer.cmd");
        let plan_json_escaped = r#"{\"steps\":[{\"logical_key\":\"draft\",\"title\":\"Draft\",\"objective\":\"Write draft\",\"depends_on_logical_keys\":[],\"required_capabilities\":[{\"semantic_requirement\":\"Read source\",\"operation_ids\":[\"read\"]}],\"acceptance_criteria\":[{\"criterion_id\":\"proof\",\"description\":\"Check output\",\"mandatory\":true,\"required_evidence\":\"VERIFIED\"}]}]}"#;
        let cmd_script = format!(
            "@echo off\r\n\
             set /p _r1=\r\n\
             echo {{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{\"protocolVersion\":1,\"agentCapabilities\":{{}}}}}}\r\n\
             set /p _r2=\r\n\
             echo {{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{{\"sessionId\":\"ses-contained-1\"}}}}\r\n\
             set /p _r3=\r\n\
             echo {{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{{\"sessionId\":\"ses-contained-1\",\"update\":{{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{{\"type\":\"text\",\"text\":\"{plan_json_escaped}\"}}}}}}}}\r\n\
             echo {{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{{\"stopReason\":\"end_turn\"}}}}\r\n"
        );
        std::fs::write(&script_path, cmd_script).expect("write mock peer");

        let profile_name = format!(
            "LiteCowork.Test.AcpContained.{}.{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        );
        let profile = windows_local_security::AppContainerProfile::create_or_open(
            &profile_name,
            "LiteCowork Test Container",
            "Contained ACP host test profile",
        )
        .expect("create AppContainer profile");
        let system_root =
            std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let cmd_exe = PathBuf::from(system_root).join("System32").join("cmd.exe");
        let config = AcpSubprocessConfig::bounded(cmd_exe, dir.path().to_path_buf()).with_args(
            vec![
                "/d".to_owned(),
                "/c".to_owned(),
                script_path.to_string_lossy().into_owned(),
            ],
        );
        let mut host =
            AcpSubprocessHost::spawn_contained(config, &profile, &[])
                .expect("spawn contained ACP host");
        let init = host.initialize().expect("initialize ACP v1 inside container");
        assert_eq!(init["protocolVersion"], serde_json::json!(1));
        let session_id = host.create_session_with_mcp(&[]).expect("session/new inside container");
        let mut handler = planning_acp_handler(dir.path().to_path_buf());
        let outcome = host
            .prompt(&session_id, "Propose a plan.", &mut handler, None)
            .expect("prompt inside container");
        assert_eq!(outcome.stop_reason, AcpStopReason::EndTurn);
        assert!(outcome.updates.iter().any(|u| {
            matches!(u, AcpSessionUpdate::AgentMessageChunk { text } if text.contains("draft"))
        }));
        assert!(host.stop());
        profile.delete().expect("delete AppContainer profile cleanly");
    }

    fn which_python() -> Option<PathBuf> {
        let path_var = std::env::var_os("PATH")?;
        for dir in std::env::split_paths(&path_var) {
            for name in ["python.exe", "python3", "python"] {
                let candidate = dir.join(name);
                if !candidate.is_file() {
                    continue;
                }
                if candidate
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .contains("windowsapps")
                {
                    continue;
                }
                if std::process::Command::new(&candidate)
                    .arg("--version")
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|status| status.success())
                {
                    return Some(candidate);
                }
            }
        }
        None
    }
}
