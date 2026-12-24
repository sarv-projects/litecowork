    /// A running worker and its systemd-owned cgroup. Drop does not signal or detach work.
    #[must_use = "dropping ManagedScope does not stop its worker or release its cgroup"]
    #[derive(Debug)]
    pub struct ManagedScope {
        commands: SystemdCommands,
        unit: String,
        slice_unit: String,
        cgroup_events: PathBuf,
        cgroup_relative: PathBuf,
        cgroup_mount_root: PathBuf,
        cgroup_observer: CgroupPopulatedObserver,
        child: Child,
        limits: ResourceLimits,
    }
    /// Observes a dedicated active per-Attempt parent slice. systemd may remove a stopped
    /// transient scope immediately, so the parent's stable cgroup.events path is used as
    /// the recursive observer target. Only explicit `populated 0` is proof.
    #[derive(Debug)]
    struct CgroupPopulatedObserver {
        events_path: PathBuf,
    }
    impl CgroupPopulatedObserver {
        fn require_empty_parent(events_path: PathBuf) -> Result<Self, ScopeError> {
            let populated = read_populated(&events_path).map_err(ScopeError::Io)?;
            if populated {
                return Err(ScopeError::QuiescenceUnobservable);
            }
            Ok(Self { events_path })
        }

        fn wait_until_empty(&self, deadline: Instant) -> Result<(), ScopeError> {
            loop {
                match read_populated(&self.events_path) {
                    Ok(false) => return Ok(()),
                    Ok(true) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        return Err(ScopeError::QuiescenceUnobservable);
                    }
                    Err(error) => return Err(ScopeError::Io(error)),
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(ScopeError::QuiescenceTimeout);
                }
                thread::sleep(POLL_INTERVAL.min(remaining));
            }
        }
    }
    /// Retry handle returned when launch failed and cleanup could not prove it settled.
    /// The pre-worker variant exists only before GO, when the trusted gate has not
    /// launched the agent; it retains the scope/slice units, commands, child process, and
    /// optional cgroup event path. The managed variant retains the stable parent-slice
    /// observer and the resolved worker cgroup path.
    #[must_use = "dropping PendingCleanup loses retry ownership of an unsettled process scope"]
    #[derive(Debug)]
    pub enum PendingCleanup {
        /// The Attempt slice was created but the `systemd-run` process never started.
        /// No worker exists; retry only the exact owned slice stop operation.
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
                Self::ManagedScope { scope } => scope.unit_name(),
            }
        }

        pub fn retry_kill_and_wait(&mut self, timeout: Duration) -> Result<ExitStatus, ScopeError> {
            match self {
                Self::AttemptSlice { .. } => Err(ScopeError::InvalidInput(
                    "Attempt slice cleanup has no launcher child; use retry_stop",
                )),
                Self::PreWorker {
                    commands,
                    unit,
                    slice_unit,
                    child,
                    cgroup_events,
                } => {
                    let _ = run_control(
                        &commands.systemctl,
                        [
                            "--user",
                            "--no-pager",
                            "kill",
                            "--kill-whom=all",
                            "--signal=SIGKILL",
                        ],
                        Some(unit),
                        CONTROL_TIMEOUT,
                    );
                    if !kill_direct_until(child, timeout) {
                        return Err(ScopeError::QuiescenceTimeout);
                    }
                    let status = child
                        .try_wait()
                        .map_err(ScopeError::Io)?
                        .ok_or(ScopeError::QuiescenceTimeout)?;
                    prove_preworker_quiescent(commands, unit, cgroup_events.as_deref(), timeout)?;
                    stop_attempt_slice(commands, slice_unit, timeout)?;
                    Ok(status)
                }
                Self::ManagedScope { scope } => scope.kill_and_wait(timeout),
            }
        }

        /// Retries cleanup when the Attempt slice started but launcher exec never did.
        /// Other pending states require their child/cgroup-aware `retry_kill_and_wait` path.
        pub fn retry_stop(&mut self, timeout: Duration) -> Result<(), ScopeError> {
            match self {
                Self::AttemptSlice {
                    commands,
                    slice_unit,
                    cgroup_events,
                } => {
                    let _ = stop_attempt_slice(commands, slice_unit, timeout);
                    prove_preworker_quiescent(
                        commands,
                        slice_unit,
                        cgroup_events.as_deref(),
                        timeout,
                    )
                }
                Self::PreWorker { .. } | Self::ManagedScope { .. } => Err(
                    ScopeError::InvalidInput("pending cleanup owns a launcher child"),
                ),
            }
        }

        pub fn limits_are_enforced(&self) -> Result<bool, ScopeError> {
            match self {
                Self::AttemptSlice { .. } | Self::PreWorker { .. } => {
                    Err(ScopeError::QuiescenceUnobservable)
                }
                Self::ManagedScope { scope } => scope.limits_are_enforced(),
            }
        }
    }
    impl ManagedScope {
        pub fn unit_name(&self) -> &str {
            &self.unit
        }

        /// Observe the exact launcher process and its live cgroup configuration.
        /// Call again immediately before the owning storage transaction commits.
        /// This operation does not itself admit an Attempt or produce attestation.
        pub fn capture_process_scope_identity(&self) -> Result<ProcessScopeIdentity, ScopeError> {
            observe_process_scope_identity(
                self.child.id(),
                &self.unit,
                &self.cgroup_events,
                &self.cgroup_relative,
                &self.cgroup_mount_root,
                self.limits,
            )
        }

        /// Re-observe and compare the exact process/cgroup/configuration identity.
        /// Any disappearance, PID reuse, movement, or limit change fails closed.
        pub fn recheck_process_scope_identity(
            &self,
            expected: &ProcessScopeIdentity,
        ) -> Result<(), ScopeError> {
            let actual = self.capture_process_scope_identity()?;
            if &actual == expected {
                Ok(())
            } else {
                Err(ScopeError::Unsupported(
                    "held Environment process or cgroup identity changed".into(),
                ))
            }
        }

        /// Wait for a trusted in-scope runner to announce that the exact Bubblewrap
        /// Environment is live and idle. Any malformed, missing, or timed-out marker
        /// aborts the owned scope and retains cleanup ownership if quiescence is unknown.
        pub(crate) fn wait_for_held_environment_ready(
            mut self,
            timeout: Duration,
        ) -> Result<Self, ScopeError> {
            let Some(stdout) = self.child.stdout.take() else {
                return Err(fail_scope(
                    self,
                    ScopeError::Control("held Environment stdout was not piped".into()),
                    timeout,
                ));
            };
            match wait_for_marker(stdout, super::admission_protocol::READY, timeout) {
                Ok(stdout) => {
                    self.child.stdout = Some(stdout);
                    Ok(self)
                }
                Err(error) => Err(fail_scope(self, error, timeout)),
            }
        }

        /// Pipe handles are the worker's inherited descriptors after systemd-run execs it.
        /// Callers must drain stdout and stderr concurrently or the worker can block when
        /// either pipe fills.
        pub fn child_mut(&mut self) -> Result<&mut Child, ScopeError> {
            Ok(&mut self.child)
        }

        pub fn try_wait(&mut self) -> Result<Option<ExitStatus>, ScopeError> {
            self.child.try_wait().map_err(ScopeError::Io)
        }

        /// Observe explicit recursive parent-slice cgroup-v2 `populated=0` and reap the
        /// direct worker process. A missing or unreadable event file is never proof.
        pub fn wait_for_quiescence(&mut self, timeout: Duration) -> Result<ExitStatus, ScopeError> {
            let deadline = Instant::now()
                .checked_add(timeout)
                .ok_or(ScopeError::InvalidInput("timeout overflow"))?;
            self.cgroup_observer.wait_until_empty(deadline)?;
            let status = wait_child_until(&mut self.child, deadline)?;
            stop_attempt_slice(&self.commands, &self.slice_unit, CONTROL_TIMEOUT)?;
            Ok(status)
        }

        /// SIGKILL every process in the scope, then require explicit recursive kernel
        /// cgroup-v2 `populated=0` evidence from the stable parent slice before returning.
        /// This does not reconcile external Effects or prove a provider-side operation stopped.
        pub fn kill_and_wait(&mut self, timeout: Duration) -> Result<ExitStatus, ScopeError> {
            self.kill_and_wait_with(timeout, wait_child_until)
        }

        fn kill_and_wait_with(
            &mut self,
            timeout: Duration,
            wait_child: impl FnOnce(&mut Child, Instant) -> Result<ExitStatus, ScopeError>,
        ) -> Result<ExitStatus, ScopeError> {
            let _ = run_control(
                &self.commands.systemctl,
                [
                    "--user",
                    "--no-pager",
                    "kill",
                    "--kill-whom=all",
                    "--signal=SIGKILL",
                ],
                Some(&self.unit),
                CONTROL_TIMEOUT,
            );
            let deadline = Instant::now()
                .checked_add(timeout)
                .ok_or(ScopeError::InvalidInput("timeout overflow"))?;
            self.cgroup_observer.wait_until_empty(deadline)?;
            let status = wait_child(&mut self.child, deadline)?;
            stop_attempt_slice(&self.commands, &self.slice_unit, CONTROL_TIMEOUT)?;
            Ok(status)
        }

        /// Re-read limit files; a successful systemd request alone is not treated as proof
        /// that the kernel enforced the values.
        pub fn limits_are_enforced(&self) -> Result<bool, ScopeError> {
            let dir = self
                .cgroup_events
                .parent()
                .ok_or(ScopeError::QuiescenceUnobservable)?;
            read_process_limits(dir, self.limits)
        }
    }
    /// Launches the agent as a transient user scope. `systemd-run --scope` executes the
    /// command itself after registering its own PID in the scope; no post-spawn cgroup
    /// attachment race exists. Cgroup limits are installed by systemd before that exec.
    pub fn spawn(commands: &SystemdCommands, spec: LaunchSpec) -> Result<ManagedScope, ScopeError> {
        validate_paths(commands, &spec)?;
        validate_limits(spec.limits)?;
        let environment = safe_environment(&spec.environment)?;
        let mount = cgroup2_mount()?;
        spawn_with(
            commands,
            spec,
            environment,
            mount,
            start_attempt_slice,
            |command| command.spawn(),
        )
    }
    fn spawn_with(
        commands: &SystemdCommands,
        spec: LaunchSpec,
        environment: Vec<(&'static str, String)>,
        mount: CgroupMount,
        start_slice: impl FnOnce(
            &SystemdCommands,
            &str,
            &CgroupMount,
        ) -> Result<(PathBuf, CgroupPopulatedObserver), ScopeError>,
        launch_command: impl FnOnce(&mut Command) -> io::Result<Child>,
    ) -> Result<ManagedScope, ScopeError> {
        let unit = unit_name(spec.attempt_id);
        let slice_unit = attempt_slice_name(spec.attempt_id);
        let (slice_cgroup, cgroup_observer) = start_slice(commands, &slice_unit, &mount)?;

        let mut cmd = Command::new(&commands.systemd_run);
        cmd.arg("--user")
            .arg("--scope")
            .arg("--quiet")
            .arg("--expand-environment=no")
            .arg(format!("--unit={unit}"))
            .arg(format!("--slice={slice_unit}"))
            .arg(format!(
                "--property=MemoryMax={}",
                spec.limits.memory_max_bytes
            ))
            .arg(format!(
                "--property=CPUQuota={}%",
                spec.limits.cpu_quota_percent
            ))
            .arg(format!("--property=TasksMax={}", spec.limits.tasks_max))
            .arg("--property=KillMode=control-group")
            .arg("--property=Delegate=no")
            .arg("--property=SendSIGKILL=yes")
            .arg("--")
            .arg(&commands.env)
            .arg("-i");

        for (name, value) in environment {
            cmd.arg(format!("{name}={value}"));
        }
        cmd.arg(&commands.scope_gate)
            .arg(&spec.executable)
            .args(&spec.args)
            .current_dir(&spec.working_directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        // Keep the manager's user-bus environment for systemd-run itself. `env -i` clears
        // it before the trusted gate/native agent begins; only explicit non-secret
        // path/locale values are placed in the child environment.
        let mut child = match launch_command(&mut cmd) {
            Ok(child) => child,
            Err(error) => {
                return Err(fail_attempt_slice(
                    commands,
                    &slice_unit,
                    cgroup_observer,
                    ScopeError::Io(error),
                ));
            }
        };
        let stdout = match child.stdout.take() {
            Some(stdout) => stdout,
            None => {
                return Err(fail_before_worker(
                    commands,
                    &unit,
                    &slice_unit,
                    child,
                    None,
                    ScopeError::Control("scope gate stdout was not piped".into()),
                ));
            }
        };
        let stdout = match wait_for_marker(stdout, GATE_READY, CONTROL_TIMEOUT) {
            Ok(stdout) => stdout,
            Err(error) => {
                return Err(fail_before_worker(
                    commands,
                    &unit,
                    &slice_unit,
                    child,
                    None,
                    error,
                ));
            }
        };
        let (cgroup, relative) =
            match resolve_scope_cgroup(commands, &unit, &mount, CONTROL_TIMEOUT) {
                Ok(path) => path,
                Err(error) => {
                    return Err(fail_before_worker(
                        commands,
                        &unit,
                        &slice_unit,
                        child,
                        None,
                        error,
                    ));
                }
            };
        if !cgroup_is_descendant(&slice_cgroup, &cgroup) {
            return Err(fail_before_worker(
                commands,
                &unit,
                &slice_unit,
                child,
                Some(cgroup.join("cgroup.events")),
                ScopeError::Unsupported(
                    "worker scope is outside its observed per-Attempt parent slice".into(),
                ),
            ));
        }
        if let Err(error) = verify_membership(child.id(), &relative, &mount.root) {
            return Err(fail_before_worker(
                commands,
                &unit,
                &slice_unit,
                child,
                Some(cgroup.join("cgroup.events")),
                error,
            ));
        }
        let cgroup_events = cgroup.join("cgroup.events");
        let managed = ManagedScope {
            commands: commands.clone(),
            unit,
            slice_unit,
            cgroup_events,
            cgroup_relative: relative,
            cgroup_mount_root: mount.root.clone(),
            cgroup_observer,
            child,
            limits: spec.limits,
        };
        match managed.limits_are_enforced() {
            Ok(true) => {}
            Ok(false) => {
                return Err(fail_scope(
                    managed,
                    ScopeError::Unsupported(
                        "systemd did not apply all requested cgroup-v2 limits".into(),
                    ),
                    CONTROL_TIMEOUT,
                ));
            }
            Err(error) => {
                return Err(fail_scope(managed, error, CONTROL_TIMEOUT));
            }
        }
        let mut managed = managed;
        let mut stdin = match managed.child.stdin.take() {
            Some(stdin) => stdin,
            None => {
                return Err(fail_scope(
                    managed,
                    ScopeError::Control("scope gate stdin was not piped".into()),
                    CONTROL_TIMEOUT,
                ));
            }
        };
        if let Err(error) = stdin.write_all(b"GO\n").and_then(|_| stdin.flush()) {
            return Err(fail_scope(managed, ScopeError::Io(error), CONTROL_TIMEOUT));
        }
        managed.child.stdin = Some(stdin);
        let stdout = match wait_for_marker(stdout, GATE_GO_CONSUMED, CONTROL_TIMEOUT) {
            Ok(stdout) => stdout,
            Err(error) => {
                return Err(fail_scope(managed, error, CONTROL_TIMEOUT));
            }
        };
        managed.child.stdout = Some(stdout);
        Ok(managed)
    }
    fn fail_attempt_slice(
        commands: &SystemdCommands,
        slice_unit: &str,
        cgroup_observer: CgroupPopulatedObserver,
        cause: ScopeError,
    ) -> ScopeError {
        match stop_and_prove_attempt_slice(commands, slice_unit, &cgroup_observer, CONTROL_TIMEOUT)
        {
            Ok(()) => cause,
            Err(cleanup_error) => ScopeError::CleanupPending {
                cause: Box::new(cause),
                cleanup_error: Box::new(cleanup_error),
                pending: Box::new(PendingCleanup::AttemptSlice {
                    commands: commands.clone(),
                    slice_unit: slice_unit.to_owned(),
                    cgroup_events: Some(cgroup_observer.events_path),
                }),
            },
        }
    }
    fn fail_started_attempt_slice(
        commands: &SystemdCommands,
        slice_unit: &str,
        cgroup_events: Option<PathBuf>,
        cause: ScopeError,
    ) -> ScopeError {
        let cleanup = stop_attempt_slice(commands, slice_unit, CONTROL_TIMEOUT).and_then(|()| {
            prove_preworker_quiescent(
                commands,
                slice_unit,
                cgroup_events.as_deref(),
                CONTROL_TIMEOUT,
            )
        });
        match cleanup {
            Ok(()) => cause,
            Err(cleanup_error) => ScopeError::CleanupPending {
                cause: Box::new(cause),
                cleanup_error: Box::new(cleanup_error),
                pending: Box::new(PendingCleanup::AttemptSlice {
                    commands: commands.clone(),
                    slice_unit: slice_unit.to_owned(),
                    cgroup_events,
                }),
            },
        }
    }
    fn stop_and_prove_attempt_slice(
        commands: &SystemdCommands,
        slice_unit: &str,
        cgroup_observer: &CgroupPopulatedObserver,
        timeout: Duration,
    ) -> Result<(), ScopeError> {
        stop_attempt_slice(commands, slice_unit, timeout)?;
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or(ScopeError::InvalidInput("timeout overflow"))?;
        cgroup_observer.wait_until_empty(deadline)
    }
    fn validate_paths(commands: &SystemdCommands, spec: &LaunchSpec) -> Result<(), ScopeError> {
        for path in [
            &commands.systemd_run,
            &commands.systemctl,
            &commands.env,
            &commands.scope_gate,
            &spec.executable,
            &spec.working_directory,
            &spec.environment.home,
        ] {
            if !path.is_absolute()
                || path
                    .components()
                    .any(|part| matches!(part, Component::ParentDir))
            {
                return Err(ScopeError::InvalidInput(
                    "executable and environment paths must be absolute and normalized",
                ));
            }
        }
        if spec.executable.as_os_str().is_empty() {
            return Err(ScopeError::InvalidInput("empty executable"));
        }
        Ok(())
    }
    fn validate_limits(limits: ResourceLimits) -> Result<(), ScopeError> {
        if limits.memory_max_bytes == 0
            || limits.cpu_quota_percent == 0
            || limits.cpu_quota_percent > 10_000
            || limits.tasks_max == 0
            || limits.tasks_max > 65_536
        {
            return Err(ScopeError::InvalidInput(
                "resource limits are zero or outside supported bounds",
            ));
        }
        Ok(())
    }
    fn wait_for_marker(
        mut stdout: ChildStdout,
        expected: &'static [u8],
        timeout: Duration,
    ) -> Result<ChildStdout, ScopeError> {
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        thread::spawn(move || {
            let mut marker = vec![0; expected.len()];
            let result = stdout.read_exact(&mut marker).and_then(|()| {
                if marker == expected {
                    Ok(())
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "scope gate emitted an invalid protocol marker",
                    ))
                }
            });
            let _ = sender.send((stdout, result));
        });
        match receiver.recv_timeout(timeout) {
            Ok((stdout, Ok(()))) => Ok(stdout),
            Ok((_stdout, Err(error))) => Err(ScopeError::Io(error)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(ScopeError::Control(
                "scope gate did not become ready before the deadline".into(),
            )),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(ScopeError::Control(
                "scope gate readiness channel closed".into(),
            )),
        }
    }
    fn abort_scope_with(
        mut scope: ManagedScope,
        timeout: Duration,
        wait_child: impl FnOnce(&mut Child, Instant) -> Result<ExitStatus, ScopeError>,
    ) -> Result<Option<String>, Box<(ManagedScope, ScopeError)>> {
        match scope.kill_and_wait_with(timeout, wait_child) {
            Ok(_) => Ok(take_stderr_diagnostic(&mut scope.child)),
            Err(cleanup_error) => {
                // Try a bounded direct-process reap, but retain the full scope even when
                // that succeeds: it does not prove the recursive cgroup is empty.
                let _ = kill_direct_until(&mut scope.child, timeout);
                Err(Box::new((scope, cleanup_error)))
            }
        }
    }
    fn fail_scope(scope: ManagedScope, cause: ScopeError, timeout: Duration) -> ScopeError {
        fail_scope_with(scope, cause, timeout, wait_child_until)
    }
    fn fail_scope_with(
        scope: ManagedScope,
        cause: ScopeError,
        timeout: Duration,
        wait_child: impl FnOnce(&mut Child, Instant) -> Result<ExitStatus, ScopeError>,
    ) -> ScopeError {
        match abort_scope_with(scope, timeout, wait_child) {
            Ok(diagnostic) => with_gate_diagnostic(cause, diagnostic),
            Err(scope_and_error) => {
                let (scope, cleanup_error) = *scope_and_error;
                ScopeError::CleanupPending {
                    cause: Box::new(cause),
                    cleanup_error: Box::new(cleanup_error),
                    pending: Box::new(PendingCleanup::ManagedScope { scope }),
                }
            }
        }
    }
    fn kill_direct_until(child: &mut Child, timeout: Duration) -> bool {
        let _ = child.kill();
        let deadline = Instant::now()
            .checked_add(timeout)
            .unwrap_or_else(Instant::now);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return true,
                Ok(None) if Instant::now() < deadline => thread::sleep(
                    POLL_INTERVAL.min(deadline.saturating_duration_since(Instant::now())),
                ),
                Ok(None) | Err(_) => return false,
            }
        }
    }
    fn terminate_scope(
        commands: &SystemdCommands,
        unit: &str,
        slice_unit: &str,
        mut child: Child,
        cgroup_events: Option<PathBuf>,
    ) -> Result<Option<String>, Box<(PendingCleanup, ScopeError)>> {
        let _ = run_control(
            &commands.systemctl,
            [
                "--user",
                "--no-pager",
                "kill",
                "--kill-whom=all",
                "--signal=SIGKILL",
            ],
            Some(unit),
            CONTROL_TIMEOUT,
        );
        if !kill_direct_until(&mut child, CONTROL_TIMEOUT) {
            return Err(Box::new((
                PendingCleanup::PreWorker {
                    commands: commands.clone(),
                    unit: unit.to_owned(),
                    slice_unit: slice_unit.to_owned(),
                    child,
                    cgroup_events,
                },
                ScopeError::QuiescenceTimeout,
            )));
        }
        let status = match child.try_wait() {
            Ok(Some(status)) => status,
            Ok(None) => {
                return Err(Box::new((
                    PendingCleanup::PreWorker {
                        commands: commands.clone(),
                        unit: unit.to_owned(),
                        slice_unit: slice_unit.to_owned(),
                        child,
                        cgroup_events,
                    },
                    ScopeError::QuiescenceTimeout,
                )));
            }
            Err(error) => {
                return Err(Box::new((
                    PendingCleanup::PreWorker {
                        commands: commands.clone(),
                        unit: unit.to_owned(),
                        slice_unit: slice_unit.to_owned(),
                        child,
                        cgroup_events,
                    },
                    ScopeError::Io(error),
                )));
            }
        };
        if let Err(error) =
            prove_preworker_quiescent(commands, unit, cgroup_events.as_deref(), CONTROL_TIMEOUT)
        {
            return Err(Box::new((
                PendingCleanup::PreWorker {
                    commands: commands.clone(),
                    unit: unit.to_owned(),
                    slice_unit: slice_unit.to_owned(),
                    child,
                    cgroup_events,
                },
                error,
            )));
        }
        if let Err(error) = stop_attempt_slice(commands, slice_unit, CONTROL_TIMEOUT) {
            return Err(Box::new((
                PendingCleanup::PreWorker {
                    commands: commands.clone(),
                    unit: unit.to_owned(),
                    slice_unit: slice_unit.to_owned(),
                    child,
                    cgroup_events,
                },
                error,
            )));
        }
        let _ = status;
        Ok(take_stderr_diagnostic(&mut child))
    }
    fn fail_before_worker(
        commands: &SystemdCommands,
        unit: &str,
        slice_unit: &str,
        child: Child,
        cgroup_events: Option<PathBuf>,
        cause: ScopeError,
    ) -> ScopeError {
        match terminate_scope(commands, unit, slice_unit, child, cgroup_events) {
            Ok(diagnostic) => with_gate_diagnostic(cause, diagnostic),
            Err(pending_and_error) => {
                let (pending, cleanup_error) = *pending_and_error;
                ScopeError::CleanupPending {
                    cause: Box::new(cause),
                    cleanup_error: Box::new(cleanup_error),
                    pending: Box::new(pending),
                }
            }
        }
    }
    fn prove_preworker_quiescent(
        commands: &SystemdCommands,
        unit: &str,
        known_events: Option<&Path>,
        timeout: Duration,
    ) -> Result<(), ScopeError> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or(ScopeError::InvalidInput("timeout overflow"))?;
        let mount = cgroup2_mount().ok();
        let mut saw_observation = false;
        loop {
            let Some(call_timeout) = remaining_control_timeout(deadline) else {
                return Err(if saw_observation {
                    ScopeError::QuiescenceTimeout
                } else {
                    ScopeError::QuiescenceUnobservable
                });
            };
            if let Ok(output) = run_control(
                &commands.systemctl,
                [
                    "--user",
                    "--no-pager",
                    "show",
                    "--value",
                    "--property=ActiveState",
                ],
                Some(unit),
                call_timeout,
            ) {
                saw_observation = true;
                let active_state = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                if matches!(active_state.as_str(), "inactive" | "dead") {
                    return Ok(());
                }
            }

            let discovered_events = if known_events.is_some() {
                None
            } else if let Some(mount) = mount.as_ref() {
                remaining_control_timeout(deadline).and_then(|call_timeout| {
                    run_control(
                        &commands.systemctl,
                        [
                            "--user",
                            "--no-pager",
                            "show",
                            "--value",
                            "--property=ControlGroup",
                        ],
                        Some(unit),
                        call_timeout,
                    )
                    .ok()
                    .and_then(|output| {
                        let value = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                        let relative = cgroup_relative_path(&value, &mount.root)?;
                        Some(mount.mountpoint.join(relative).join("cgroup.events"))
                    })
                })
            } else {
                None
            };
            if let Some(events) = known_events.or(discovered_events.as_deref()) {
                match read_populated(events) {
                    Ok(false) => return Ok(()),
                    Ok(true) => saw_observation = true,
                    Err(error) if error.kind() != io::ErrorKind::NotFound => saw_observation = true,
                    Err(_) => {}
                }
            }

            if Instant::now() >= deadline {
                return Err(if saw_observation {
                    ScopeError::QuiescenceTimeout
                } else {
                    ScopeError::QuiescenceUnobservable
                });
            }
            thread::sleep(POLL_INTERVAL.min(deadline.saturating_duration_since(Instant::now())));
        }
    }
    fn remaining_control_timeout(deadline: Instant) -> Option<Duration> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            None
        } else {
            Some(remaining.min(CONTROL_TIMEOUT))
        }
    }
    fn take_stderr_diagnostic(child: &mut Child) -> Option<String> {
        child.stderr.take().and_then(|mut stderr| {
            let (bytes, over_limit) = read_limited(&mut stderr, OUTPUT_LIMIT).ok()?;
            let message = String::from_utf8_lossy(&bytes).trim().to_owned();
            if message.is_empty() {
                None
            } else if over_limit {
                Some(format!("{} (stderr truncated)", message))
            } else {
                Some(message)
            }
        })
    }
    fn with_gate_diagnostic(error: ScopeError, diagnostic: Option<String>) -> ScopeError {
        match (error, diagnostic) {
            (ScopeError::Io(error), Some(detail)) => {
                ScopeError::Control(format!("scope gate failed: {detail} ({error})"))
            }
            (ScopeError::Control(error), Some(detail)) => {
                ScopeError::Control(format!("{error}: {detail}"))
            }
            (error, _) => error,
        }
    }
    fn verify_membership(pid: u32, expected: &Path, mount_root: &Path) -> Result<(), ScopeError> {
        verify_membership_at(Path::new("/proc"), pid, expected, mount_root)
    }
    fn verify_membership_at(
        proc_root: &Path,
        pid: u32,
        expected: &Path,
        mount_root: &Path,
    ) -> Result<(), ScopeError> {
        let membership = fs::read_to_string(proc_root.join(pid.to_string()).join("cgroup"))
            .map_err(ScopeError::Io)?;
        let observed = membership
            .lines()
            .find_map(|line| line.strip_prefix("0::"))
            .and_then(|path| cgroup_relative_path(path, mount_root))
            .ok_or_else(|| {
                ScopeError::Unsupported(
                    "worker cgroup membership could not be read as unified cgroup-v2".into(),
                )
            })?;
        if observed != expected {
            return Err(ScopeError::Unsupported(
                "scope gate process is not in the expected Attempt cgroup".into(),
            ));
        }
        Ok(())
    }
    fn process_stat_observation(stat: &str) -> Option<(char, u64)> {
        // `comm` is parenthesized but may itself contain spaces and closing
        // parentheses, so split only after the final `)` before parsing fields.
        let close = stat.rfind(')')?;
        let fields = stat
            .get(close + 1..)?
            .split_ascii_whitespace()
            .collect::<Vec<_>>();
        let state = fields.first()?.chars().next()?;
        // The tail begins at field 3 (state); field 22 starttime is index 19.
        let start_time_ticks = fields.get(19)?.parse().ok()?;
        Some((state, start_time_ticks))
    }
    #[cfg(test)]
    fn process_start_time_ticks(stat: &str) -> Option<u64> {
        process_stat_observation(stat).map(|(_, ticks)| ticks)
    }
    fn require_live_process_stat(
        stat: &str,
        expected_start_time_ticks: Option<u64>,
    ) -> Result<u64, ScopeError> {
        let (state, start_time_ticks) =
            process_stat_observation(stat).ok_or(ScopeError::QuiescenceUnobservable)?;
        if matches!(state, 'Z' | 'X' | 'x')
            || expected_start_time_ticks.is_some_and(|expected| expected != start_time_ticks)
        {
            return Err(ScopeError::QuiescenceUnobservable);
        }
        Ok(start_time_ticks)
    }
    #[allow(clippy::too_many_arguments)]
    fn process_scope_digest(
        boot_id: &str,
        unit_name: &str,
        pid: u32,
        start_time_ticks: u64,
        effective_uid: u32,
        cgroup_relative: &Path,
        cgroup_device: u64,
        cgroup_inode: u64,
        executable_device: u64,
        executable_inode: u64,
        limits: ResourceLimits,
    ) -> String {
        use std::os::unix::ffi::OsStrExt;

        fn append_bytes(target: &mut Vec<u8>, value: &[u8]) {
            target.extend_from_slice(&(value.len() as u64).to_be_bytes());
            target.extend_from_slice(value);
        }

        let mut material = b"LiteCowork/LinuxProcessScopeIdentity/v1\0".to_vec();
        append_bytes(&mut material, boot_id.as_bytes());
        append_bytes(&mut material, unit_name.as_bytes());
        append_bytes(&mut material, cgroup_relative.as_os_str().as_bytes());
        for value in [
            u64::from(pid),
            start_time_ticks,
            u64::from(effective_uid),
            cgroup_device,
            cgroup_inode,
            executable_device,
            executable_inode,
            limits.memory_max_bytes,
            u64::from(limits.cpu_quota_percent),
            u64::from(limits.tasks_max),
        ] {
            material.extend_from_slice(&value.to_be_bytes());
        }
        format!("sha256:{:x}", Sha256::digest(material))
    }
    fn observe_process_scope_identity(
        pid: u32,
        unit_name: &str,
        cgroup_events: &Path,
        cgroup_relative: &Path,
        cgroup_mount_root: &Path,
        limits: ResourceLimits,
    ) -> Result<ProcessScopeIdentity, ScopeError> {
        let boot_id = fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .map_err(ScopeError::Io)?
            .trim()
            .to_ascii_lowercase();
        observe_process_scope_identity_at(
            pid,
            unit_name,
            cgroup_events,
            cgroup_relative,
            cgroup_mount_root,
            limits,
            Path::new("/proc"),
            &boot_id,
        )
    }
