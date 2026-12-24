//! Linux process ownership using systemd transient scopes.
//!
//! This crate is deliberately only a process/cgroup primitive. It does not create an
//! Environment, mediate capabilities, deliver credentials, reconcile Effects, or admit
//! Task Attempts. A caller must not treat successful scope creation as Task readiness.
//!
//! Launch is delegated to `systemd-run --user --scope`. Upstream systemd's implementation
//! registers the invoking `systemd-run` PID in the transient scope, waits for the unit job,
//! then calls `execvpe()` for the requested command. Thus the agent replaces the same PID
//! only after scope placement, and inherited stdin/stdout/stderr survive the exec. We do
//! not use `--pipe` (systemd-run rejects it with `--scope`); Rust's pipes are inherited by
//! systemd-run and remain attached across exec. A trusted gate emits READY, waits for an
//! exact GO, then emits GO_CONSUMED before attempting target exec; that marker proves only
//! that the handshake bytes were consumed, not that target exec succeeded. The runtime
//! qualification suite must pin supported systemd versions and verify this lifecycle on
//! each supported distribution. A dedicated active parent slice remains available while
//! systemd removes the worker scope, allowing explicit recursive `populated 0` observation.
//!
//! This is not a hostile-code sandbox. Without a separate Environment boundary that hides
//! the user systemd control socket, a same-user worker may request another transient unit
//! and move descendants outside this scope. Do not use this crate alone to admit untrusted
//! workers or claim production-safe process containment.

#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
pub mod environment_probe;

#[cfg(target_os = "linux")]
mod linux {
    use sha2::{Digest, Sha256};
    use std::{
        ffi::{OsStr, OsString},
        fs,
        io::{self, Read, Write},
        os::unix::ffi::OsStrExt,
        path::{Component, Path, PathBuf},
        process::{Child, ChildStdout, Command, ExitStatus, Output, Stdio},
        thread,
        time::{Duration, Instant},
    };
    const PREFIX: &str = "litecowork-attempt-";
    const GATE_READY: &[u8] = b"LITECOWORK_SCOPE_GATE_V1\n";
    const GATE_GO_CONSUMED: &[u8] = b"LITECOWORK_SCOPE_GO_CONSUMED_V1\n";
    const OUTPUT_LIMIT: usize = 4096;
    const CONTROL_TIMEOUT: Duration = Duration::from_secs(3);
    const POLL_INTERVAL: Duration = Duration::from_millis(20);
    #[derive(Clone, Debug)]
    pub struct SystemdCommands {
        /// Absolute, package-qualified paths; PATH lookup is intentionally not used.
        pub systemd_run: PathBuf,
        pub systemctl: PathBuf,
        /// Trusted LiteCowork bootstrap executable, packaged beside the Runtime.
        pub scope_gate: PathBuf,
        /// Trusted `env` utility used to clear the manager's environment before the agent
        /// starts. Its path must refer to the platform's base OS utility.
        pub env: PathBuf,
    }
    #[derive(Clone, Debug)]
    pub struct AgentEnvironment {
        pub home: PathBuf,
        pub search_path: Vec<PathBuf>,
        pub config_home: Option<PathBuf>,
        pub data_home: Option<PathBuf>,
        pub cache_home: Option<PathBuf>,
        pub temp_dir: Option<PathBuf>,
        pub locale: Option<String>,
    }
    #[derive(Clone, Copy, Debug)]
    pub struct ResourceLimits {
        pub memory_max_bytes: u64,
        pub cpu_quota_percent: u32,
        pub tasks_max: u32,
    }
    /// Runtime-private identity for one exact live Linux process scope.
    ///
    /// The digest binds the process start, boot, cgroup location and inode, executable
    /// inode, and resource limits observed from that same scope. It is suitable for a
    /// Runtime-private recovery journal only; it is not an attestation or authority.
    #[derive(Clone, Debug, Eq, PartialEq)]
    pub struct ProcessScopeIdentity {
        pub leader_pid: u32,
        pub leader_start_time_ticks: u64,
        pub process_scope_digest: String,
    }
    #[derive(Clone, Debug)]
    pub struct LaunchSpec {
        /// A stable 128-bit Attempt identifier. The caller must never reuse it, including
        /// after systemd garbage-collects completed units; retries require a new ID.
        pub attempt_id: [u8; 16],
        pub executable: PathBuf,
        /// Must contain non-secret CLI arguments only. Task data and credentials belong on
        /// authenticated protocol/SecretLease channels, never in process arguments.
        pub args: Vec<OsString>,
        pub working_directory: PathBuf,
        pub environment: AgentEnvironment,
        pub limits: ResourceLimits,
    }
    #[derive(Debug)]
    pub enum ScopeError {
        InvalidInput(&'static str),
        Unsupported(String),
        Io(io::Error),
        Control(String),
        CleanupPending {
            cause: Box<ScopeError>,
            cleanup_error: Box<ScopeError>,
            pending: Box<PendingCleanup>,
        },
        QuiescenceUnobservable,
        QuiescenceTimeout,
    }
    impl std::fmt::Display for ScopeError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::InvalidInput(s) => write!(f, "invalid process scope input: {s}"),
                Self::Unsupported(s) => write!(f, "Linux process scope unavailable: {s}"),
                Self::Io(e) => write!(f, "Linux process scope I/O failed: {e}"),
                Self::Control(s) => write!(f, "systemd process scope control failed: {s}"),
                Self::CleanupPending {
                    cause,
                    cleanup_error,
                    ..
                } => write!(
                    f,
                    "process scope cleanup remains pending after {cause}: {cleanup_error}"
                ),
                Self::QuiescenceUnobservable => {
                    write!(f, "cgroup quiescence could not be observed")
                }
                Self::QuiescenceTimeout => {
                    write!(f, "cgroup did not become empty before the deadline")
                }
            }
        }
    }
    impl std::error::Error for ScopeError {}

    impl From<io::Error> for ScopeError {
        fn from(value: io::Error) -> Self {
            Self::Io(value)
        }
    }
    include!("linux_parts/part01.rs");
    include!("linux_parts/part02.rs");
    include!("linux_parts/part03.rs");
}

#[cfg(target_os = "linux")]
pub use linux::{
    PublicAgentEnvironment as AgentEnvironment, PublicLaunchSpec as LaunchSpec,
    PublicManagedScope as ManagedScope, PublicPendingCleanup as PendingCleanup,
    PublicProcessScopeIdentity as ProcessScopeIdentity, PublicResourceLimits as ResourceLimits,
    PublicScopeError as ScopeError, PublicSystemdCommands as SystemdCommands, spawn,
};

#[cfg(target_os = "linux")]
mod bubblewrap;

mod provider_probe;

pub mod output_channel;

/// One-shot protocol for keeping a fully placed Bubblewrap scope idle until the
/// admission transaction has committed. This protocol transports no credentials or
/// authority; the caller must separately prove the exact durable admission receipt.
pub mod admission_protocol {
    use std::io::{self, Read, Write};

    pub const READY: &[u8] = b"LITECOWORK_HELD_ENVIRONMENT_READY_V1\n";
    pub const START_AFTER_RECEIPT: &[u8] = b"LITECOWORK_START_AFTER_RECEIPT_V1\n";

    /// Announce that the trusted runner is live in its requested scope, then block until
    /// the Runtime sends the one exact post-receipt launch signal.
    pub fn wait_for_admission(input: &mut impl Read, output: &mut impl Write) -> io::Result<()> {
        output.write_all(READY)?;
        output.flush()?;

        let mut signal = vec![0; START_AFTER_RECEIPT.len()];
        input.read_exact(&mut signal)?;
        if signal != START_AFTER_RECEIPT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "held Environment admission signal is invalid",
            ));
        }
        Ok(())
    }
}

include!("lib_tests.rs");
