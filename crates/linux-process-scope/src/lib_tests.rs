#[cfg(test)]
mod admission_protocol_tests {
    use std::io::Cursor;

    #[test]
    fn held_runner_announces_readiness_and_requires_exact_admission_signal() {
        let mut input = Cursor::new(super::admission_protocol::START_AFTER_RECEIPT);
        let mut output = Vec::new();

        super::admission_protocol::wait_for_admission(&mut input, &mut output)
            .expect("exact admission signal is accepted");

        assert_eq!(output, super::admission_protocol::READY);
    }

    #[test]
    fn held_runner_refuses_any_other_admission_signal() {
        let mut input = Cursor::new(b"START\n".as_slice());
        let mut output = Vec::new();

        assert!(super::admission_protocol::wait_for_admission(&mut input, &mut output).is_err());
        assert_eq!(output, super::admission_protocol::READY);
    }
}

pub use provider_probe::{
    BubblewrapCandidate, LocalProviderProbe, bubblewrap_binary_is_trusted, cgroup_v2_available,
    current_cgroup_path, operating_system_build, probe_local_provider, systemd_available,
    user_namespaces_available,
};

#[cfg(target_os = "linux")]
pub use bubblewrap::{
    BubblewrapLaunchSpec, CandidateCaptureSpec, HeldEnvironmentScope, MAX_SCRATCH_BYTES,
    PreparedBubblewrapCommand, ReadOnlyRuntimeMount, prepare_bubblewrap_capture_command,
    prepare_bubblewrap_command, spawn_bubblewrapped, spawn_bubblewrapped_held,
};

#[cfg(not(target_os = "linux"))]
mod unsupported {
    use std::{
        ffi::OsString,
        path::PathBuf,
        process::{Child, ExitStatus},
        time::Duration,
    };

    #[derive(Clone, Debug)]
    pub struct SystemdCommands {
        pub systemd_run: PathBuf,
        pub systemctl: PathBuf,
        pub scope_gate: PathBuf,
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
    #[derive(Clone, Debug)]
    pub struct LaunchSpec {
        pub attempt_id: [u8; 16],
        pub executable: PathBuf,
        pub args: Vec<OsString>,
        pub working_directory: PathBuf,
        pub environment: AgentEnvironment,
        pub limits: ResourceLimits,
    }
    #[derive(Debug)]
    pub enum ScopeError {
        InvalidInput(&'static str),
        Unsupported(String),
        Io(std::io::Error),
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
                    f.write_str("cgroup quiescence could not be observed")
                }
                Self::QuiescenceTimeout => {
                    f.write_str("cgroup did not become empty before the deadline")
                }
            }
        }
    }
    impl std::error::Error for ScopeError {}
    #[must_use = "dropping ManagedScope does not stop its worker or release its cgroup"]
    #[derive(Debug)]
    pub struct ManagedScope;
    impl ManagedScope {
        pub fn unit_name(&self) -> &str {
            ""
        }
        pub fn child_mut(&mut self) -> Result<&mut Child, ScopeError> {
            Err(unsupported())
        }
        pub fn try_wait(&mut self) -> Result<Option<ExitStatus>, ScopeError> {
            Err(unsupported())
        }
        pub fn wait_for_quiescence(
            &mut self,
            _timeout: Duration,
        ) -> Result<ExitStatus, ScopeError> {
            Err(unsupported())
        }
        pub fn kill_and_wait(&mut self, _timeout: Duration) -> Result<ExitStatus, ScopeError> {
            Err(unsupported())
        }
        pub fn limits_are_enforced(&self) -> Result<bool, ScopeError> {
            Err(unsupported())
        }
    }
    #[must_use = "dropping PendingCleanup loses retry ownership of an unsettled process scope"]
    #[derive(Debug)]
    // Keep the public cleanup shape aligned with the Linux backend on platforms where
    // spawning is fail-closed; no Windows/macOS process scope is constructed here.
    #[allow(clippy::large_enum_variant)]
    pub enum PendingCleanup {
        AttemptSlice {
            commands: SystemdCommands,
            slice_unit: String,
            cgroup_events: Option<PathBuf>,
        },
        PreWorker {
            commands: SystemdCommands,
            unit: String,
            slice_unit: String,
            child: Child,
            cgroup_events: Option<PathBuf>,
        },
        ManagedScope {
            scope: ManagedScope,
        },
    }
    impl PendingCleanup {
        pub fn unit_name(&self) -> &str {
            match self {
                Self::AttemptSlice { slice_unit, .. } => slice_unit,
                Self::PreWorker { unit, .. } => unit,
                Self::ManagedScope { .. } => "",
            }
        }
        pub fn retry_stop(&mut self, _timeout: Duration) -> Result<(), ScopeError> {
            Err(unsupported())
        }
        pub fn retry_kill_and_wait(
            &mut self,
            _timeout: Duration,
        ) -> Result<ExitStatus, ScopeError> {
            Err(unsupported())
        }
        pub fn limits_are_enforced(&self) -> Result<bool, ScopeError> {
            Err(unsupported())
        }
    }
    fn unsupported() -> ScopeError {
        ScopeError::Unsupported("cgroup-v2 transient scopes require Linux".into())
    }
    pub fn spawn(
        _commands: &SystemdCommands,
        _spec: LaunchSpec,
    ) -> Result<ManagedScope, ScopeError> {
        Err(unsupported())
    }
}

#[cfg(not(target_os = "linux"))]
pub use unsupported::{
    AgentEnvironment, LaunchSpec, ManagedScope, PendingCleanup, ResourceLimits, ScopeError,
    SystemdCommands, spawn,
};
