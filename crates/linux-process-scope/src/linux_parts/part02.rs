    fn observe_process_scope_identity_at(
        pid: u32,
        unit_name: &str,
        cgroup_events: &Path,
        cgroup_relative: &Path,
        cgroup_mount_root: &Path,
        limits: ResourceLimits,
        proc_root: &Path,
        boot_id: &str,
    ) -> Result<ProcessScopeIdentity, ScopeError> {
        use rustix::process::{Pid, PidfdFlags, pidfd_open};
        use std::os::unix::fs::MetadataExt;

        let raw_pid = Pid::from_raw(pid as rustix::process::RawPid)
            .ok_or(ScopeError::QuiescenceUnobservable)?;
        // Pin the PID while all /proc and cgroup observations are read. A later
        // recheck opens a fresh pidfd and compares the durable boot/start identity.
        let _pidfd = pidfd_open(raw_pid, PidfdFlags::empty())
            .map_err(|_| ScopeError::QuiescenceUnobservable)?;
        if boot_id.len() != 36
            || !boot_id.bytes().enumerate().all(|(index, byte)| {
                if matches!(index, 8 | 13 | 18 | 23) {
                    byte == b'-'
                } else {
                    byte.is_ascii_hexdigit()
                }
            })
        {
            return Err(ScopeError::QuiescenceUnobservable);
        }

        let process_directory = proc_root.join(pid.to_string());
        let stat_path = process_directory.join("stat");
        let stat = fs::read_to_string(&stat_path).map_err(ScopeError::Io)?;
        let start_time_ticks = require_live_process_stat(&stat, None)?;
        verify_membership_at(proc_root, pid, cgroup_relative, cgroup_mount_root)?;

        let status =
            fs::read_to_string(process_directory.join("status")).map_err(ScopeError::Io)?;
        let effective_uid = status
            .lines()
            .find(|line| line.starts_with("Uid:"))
            .and_then(|line| line.split_ascii_whitespace().nth(2))
            .and_then(|value| value.parse::<u32>().ok())
            .ok_or(ScopeError::QuiescenceUnobservable)?;
        let executable = fs::metadata(process_directory.join("exe")).map_err(ScopeError::Io)?;
        let cgroup_directory = cgroup_events
            .parent()
            .ok_or(ScopeError::QuiescenceUnobservable)?;
        let cgroup_metadata = fs::symlink_metadata(cgroup_directory).map_err(ScopeError::Io)?;
        if !cgroup_metadata.is_dir() || cgroup_metadata.file_type().is_symlink() {
            return Err(ScopeError::QuiescenceUnobservable);
        }
        if !read_populated(cgroup_events).map_err(ScopeError::Io)? {
            return Err(ScopeError::QuiescenceUnobservable);
        }
        if !read_process_limits(cgroup_directory, limits)? {
            return Err(ScopeError::Unsupported(
                "held Environment resource limits no longer match the requested values".into(),
            ));
        }

        // Re-read mutable procfs membership and process start after cgroup inspection.
        // This prevents accepting a PID that exited or moved while the first snapshot
        // was being assembled.
        let final_stat = fs::read_to_string(&stat_path).map_err(ScopeError::Io)?;
        require_live_process_stat(&final_stat, Some(start_time_ticks))?;
        verify_membership_at(proc_root, pid, cgroup_relative, cgroup_mount_root)?;

        let final_status =
            fs::read_to_string(process_directory.join("status")).map_err(ScopeError::Io)?;
        let final_effective_uid = final_status
            .lines()
            .find(|line| line.starts_with("Uid:"))
            .and_then(|line| line.split_ascii_whitespace().nth(2))
            .and_then(|value| value.parse::<u32>().ok())
            .ok_or(ScopeError::QuiescenceUnobservable)?;
        let final_executable =
            fs::metadata(process_directory.join("exe")).map_err(ScopeError::Io)?;
        let final_cgroup_metadata =
            fs::symlink_metadata(cgroup_directory).map_err(ScopeError::Io)?;
        if !final_cgroup_metadata.is_dir()
            || final_cgroup_metadata.file_type().is_symlink()
            || final_effective_uid != effective_uid
            || final_executable.dev() != executable.dev()
            || final_executable.ino() != executable.ino()
            || final_cgroup_metadata.dev() != cgroup_metadata.dev()
            || final_cgroup_metadata.ino() != cgroup_metadata.ino()
            || !read_populated(cgroup_events).map_err(ScopeError::Io)?
            || !read_process_limits(cgroup_directory, limits)?
        {
            return Err(ScopeError::QuiescenceUnobservable);
        }

        Ok(ProcessScopeIdentity {
            leader_pid: pid,
            leader_start_time_ticks: start_time_ticks,
            process_scope_digest: process_scope_digest(
                boot_id,
                unit_name,
                pid,
                start_time_ticks,
                effective_uid,
                cgroup_relative,
                cgroup_metadata.dev(),
                cgroup_metadata.ino(),
                executable.dev(),
                executable.ino(),
                limits,
            ),
        })
    }
    fn read_process_limits(directory: &Path, expected: ResourceLimits) -> Result<bool, ScopeError> {
        let memory = read_trimmed(directory.join("memory.max"))?;
        let pids = read_trimmed(directory.join("pids.max"))?;
        let cpu = read_trimmed(directory.join("cpu.max"))?;
        let mut fields = cpu.split_ascii_whitespace();
        let quota = fields.next().and_then(|value| value.parse::<u64>().ok());
        let period = fields.next().and_then(|value| value.parse::<u64>().ok());
        let no_extra_cpu_fields = fields.next().is_none();
        let memory_ok = memory.parse::<u64>().ok() == Some(expected.memory_max_bytes);
        let pids_ok = pids.parse::<u32>().ok() == Some(expected.tasks_max);
        let cpu_ok = no_extra_cpu_fields
            && matches!((quota, period), (Some(q), Some(p)) if p > 0 && u128::from(q) * 100 == u128::from(p) * u128::from(expected.cpu_quota_percent));
        Ok(memory_ok && pids_ok && cpu_ok)
    }
    fn safe_environment(env: &AgentEnvironment) -> Result<Vec<(&'static str, String)>, ScopeError> {
        let home = safe_path_value(&env.home)?;
        let mut result = vec![("HOME", home)];
        if env.search_path.is_empty() {
            return Err(ScopeError::InvalidInput("agent PATH must not be empty"));
        }
        let mut paths = Vec::with_capacity(env.search_path.len());
        for path in &env.search_path {
            if !path.is_absolute()
                || path
                    .components()
                    .any(|part| matches!(part, Component::ParentDir))
            {
                return Err(ScopeError::InvalidInput(
                    "PATH entries must be absolute and normalized",
                ));
            }
            let value = safe_path_value(path)?;
            if value.contains(':') {
                return Err(ScopeError::InvalidInput(
                    "PATH entries cannot contain colons",
                ));
            }
            paths.push(value);
        }
        result.push(("PATH", paths.join(":")));
        for (name, value) in [
            ("XDG_CONFIG_HOME", env.config_home.as_ref()),
            ("XDG_DATA_HOME", env.data_home.as_ref()),
            ("XDG_CACHE_HOME", env.cache_home.as_ref()),
            ("TMPDIR", env.temp_dir.as_ref()),
        ] {
            if let Some(value) = value {
                if !value.is_absolute()
                    || value
                        .components()
                        .any(|part| matches!(part, Component::ParentDir))
                {
                    return Err(ScopeError::InvalidInput(
                        "XDG and temporary paths must be absolute and normalized",
                    ));
                }
                result.push((name, safe_path_value(value)?));
            }
        }
        if let Some(locale) = env.locale.as_ref() {
            if locale.is_empty()
                || !locale
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-.@".contains(&b))
            {
                return Err(ScopeError::InvalidInput(
                    "locale contains unsupported characters",
                ));
            }
            result.push(("LANG", locale.clone()));
        }
        Ok(result)
    }
    pub(super) fn sandbox_environment_values(
        env: &AgentEnvironment,
    ) -> Result<Vec<(&'static str, String)>, ScopeError> {
        safe_environment(env)
    }
    fn safe_path_value(path: &Path) -> Result<String, ScopeError> {
        let bytes = path.as_os_str().as_bytes();
        let text = std::str::from_utf8(bytes)
            .map_err(|_| ScopeError::InvalidInput("environment paths must be UTF-8"))?;
        if text.contains(['\0', '\n', '\r']) || text.contains('=') {
            return Err(ScopeError::InvalidInput(
                "environment path contains unsupported characters",
            ));
        }
        Ok(text.to_owned())
    }
    fn unit_name(attempt_id: [u8; 16]) -> String {
        let mut out = String::from(PREFIX);
        for byte in attempt_id {
            out.push_str(&format!("{byte:02x}"));
        }
        out.push_str(".scope");
        out
    }
    fn attempt_slice_name(attempt_id: [u8; 16]) -> String {
        let mut out = String::from(PREFIX);
        for byte in attempt_id {
            out.push_str(&format!("{byte:02x}"));
        }
        out.push_str(".slice");
        out
    }
    fn start_attempt_slice(
        commands: &SystemdCommands,
        slice_unit: &str,
        mount: &CgroupMount,
    ) -> Result<(PathBuf, CgroupPopulatedObserver), ScopeError> {
        start_attempt_slice_with_resolver(commands, slice_unit, mount, resolve_scope_cgroup)
    }
    fn start_attempt_slice_with_resolver(
        commands: &SystemdCommands,
        slice_unit: &str,
        mount: &CgroupMount,
        resolve: impl FnOnce(
            &SystemdCommands,
            &str,
            &CgroupMount,
            Duration,
        ) -> Result<(PathBuf, PathBuf), ScopeError>,
    ) -> Result<(PathBuf, CgroupPopulatedObserver), ScopeError> {
        if let Err(error) = run_control(
            &commands.systemctl,
            ["--user", "--no-pager", "start"],
            Some(slice_unit),
            CONTROL_TIMEOUT,
        ) {
            return Err(fail_started_attempt_slice(
                commands, slice_unit, None, error,
            ));
        }
        let (slice_cgroup, _) = match resolve(commands, slice_unit, mount, CONTROL_TIMEOUT) {
            Ok(resolved) => resolved,
            Err(error) => {
                return Err(fail_started_attempt_slice(
                    commands, slice_unit, None, error,
                ));
            }
        };
        let events_path = slice_cgroup.join("cgroup.events");
        match CgroupPopulatedObserver::require_empty_parent(events_path.clone()) {
            Ok(observer) => Ok((slice_cgroup, observer)),
            Err(error) => Err(fail_started_attempt_slice(
                commands,
                slice_unit,
                Some(events_path),
                error,
            )),
        }
    }
    fn stop_attempt_slice(
        commands: &SystemdCommands,
        slice_unit: &str,
        timeout: Duration,
    ) -> Result<(), ScopeError> {
        run_control(
            &commands.systemctl,
            ["--user", "--no-pager", "stop"],
            Some(slice_unit),
            timeout,
        )?;
        Ok(())
    }
    fn resolve_scope_cgroup(
        commands: &SystemdCommands,
        unit: &str,
        mount: &CgroupMount,
        timeout: Duration,
    ) -> Result<(PathBuf, PathBuf), ScopeError> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Ok(output) = run_control(
                &commands.systemctl,
                [
                    "--user",
                    "--no-pager",
                    "show",
                    "--value",
                    "--property=ControlGroup",
                ],
                Some(unit),
                timeout,
            ) {
                let value = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                if let Some(relative) = cgroup_relative_path(&value, &mount.root) {
                    let path = mount.mountpoint.join(&relative);
                    if path.join("cgroup.events").is_file() {
                        return Ok((path, relative));
                    }
                }
            }
            if Instant::now() >= deadline {
                return Err(ScopeError::Unsupported(
                    "transient scope cgroup could not be resolved".into(),
                ));
            }
            thread::sleep(POLL_INTERVAL);
        }
    }
    fn cgroup_is_descendant(parent: &Path, child: &Path) -> bool {
        child != parent && child.starts_with(parent)
    }
    fn run_control<const N: usize>(
        program: &Path,
        prefix: [&str; N],
        unit: Option<&str>,
        timeout: Duration,
    ) -> Result<Output, ScopeError> {
        let mut command = Command::new(program);
        command.args(prefix);
        if let Some(unit) = unit {
            command.arg(unit);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().map_err(ScopeError::Io)?;
        let stdout = match child.stdout.take() {
            Some(stdout) => stdout,
            None => {
                drop(child.stderr.take());
                let _ = kill_direct_until(&mut child, timeout);
                return Err(ScopeError::Control("control stdout unavailable".into()));
            }
        };
        let stderr = match child.stderr.take() {
            Some(stderr) => stderr,
            None => {
                drop(stdout);
                let _ = kill_direct_until(&mut child, timeout);
                return Err(ScopeError::Control("control stderr unavailable".into()));
            }
        };
        let out_reader = thread::spawn(move || read_limited(stdout, OUTPUT_LIMIT));
        let err_reader = thread::spawn(move || read_limited(stderr, OUTPUT_LIMIT));
        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => thread::sleep(POLL_INTERVAL),
                Ok(None) => {
                    let _ = kill_direct_until(&mut child, timeout);
                    return Err(ScopeError::Control("systemd command timed out".into()));
                }
                Err(error) => {
                    let _ = kill_direct_until(&mut child, timeout);
                    return Err(ScopeError::Io(error));
                }
            }
        };
        let stdout = out_reader
            .join()
            .map_err(|_| ScopeError::Control("systemd stdout reader failed".into()))?
            .map_err(ScopeError::Io)?;
        let stderr = err_reader
            .join()
            .map_err(|_| ScopeError::Control("systemd stderr reader failed".into()))?
            .map_err(ScopeError::Io)?;
        if stdout.1 || stderr.1 {
            return Err(ScopeError::Control(
                "systemd response exceeded its output bound".into(),
            ));
        }
        if !status.success() {
            return Err(ScopeError::Control(
                String::from_utf8_lossy(&stderr.0).trim().to_owned(),
            ));
        }
        Ok(Output {
            status,
            stdout: stdout.0,
            stderr: stderr.0,
        })
    }
    fn read_limited(mut input: impl Read, limit: usize) -> io::Result<(Vec<u8>, bool)> {
        // Read at most limit+1 bytes, then drop the pipe. A writer that exceeds the
        // contract receives EPIPE/SIGPIPE; it cannot block this bounded control path by
        // filling an undrained pipe.
        let mut bytes = Vec::with_capacity(limit.min(1024));
        input
            .by_ref()
            .take((limit + 1) as u64)
            .read_to_end(&mut bytes)?;
        let over = bytes.len() > limit;
        bytes.truncate(limit);
        Ok((bytes, over))
    }
    #[derive(Debug)]
    struct CgroupMount {
        root: PathBuf,
        mountpoint: PathBuf,
    }
    fn cgroup2_mount() -> Result<CgroupMount, ScopeError> {
        let text = fs::read_to_string("/proc/self/mountinfo").map_err(ScopeError::Io)?;
        for line in text.lines() {
            let Some((before, after)) = line.split_once(" - ") else {
                continue;
            };
            let pre = before.split_ascii_whitespace().collect::<Vec<_>>();
            let post = after.split_ascii_whitespace().collect::<Vec<_>>();
            if pre.len() < 5 || post.first() != Some(&"cgroup2") {
                continue;
            }
            let root = decode_mount_path(pre[3])?;
            let mountpoint = decode_mount_path(pre[4])?;
            return Ok(CgroupMount { root, mountpoint });
        }
        Err(ScopeError::Unsupported(
            "unified cgroup-v2 mount is not visible".into(),
        ))
    }
    fn decode_mount_path(text: &str) -> Result<PathBuf, ScopeError> {
        let bytes = text.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'\\' {
                if i + 3 >= bytes.len()
                    || !bytes[i + 1..i + 4]
                        .iter()
                        .all(|b| (b'0'..=b'7').contains(b))
                {
                    return Err(ScopeError::Unsupported(
                        "malformed mountinfo escaping".into(),
                    ));
                }
                let value =
                    (bytes[i + 1] - b'0') * 64 + (bytes[i + 2] - b'0') * 8 + bytes[i + 3] - b'0';
                out.push(value);
                i += 4;
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        }
        let path = PathBuf::from(OsStr::from_bytes(&out));
        if !path.is_absolute() || path.components().any(|p| matches!(p, Component::ParentDir)) {
            return Err(ScopeError::Unsupported("invalid cgroup mount path".into()));
        }
        Ok(path)
    }
    fn cgroup_relative_path(value: &str, mount_root: &Path) -> Option<PathBuf> {
        if value.is_empty() || !value.starts_with('/') || value.contains('\0') {
            return None;
        }
        let path = Path::new(value);
        if path.components().any(|p| matches!(p, Component::ParentDir)) {
            return None;
        }
        let relative = path.strip_prefix(mount_root).ok()?;
        Some(relative.to_path_buf())
    }
    fn read_trimmed(path: PathBuf) -> Result<String, ScopeError> {
        Ok(fs::read_to_string(path)
            .map_err(ScopeError::Io)?
            .trim()
            .to_owned())
    }
    fn read_populated(path: &Path) -> io::Result<bool> {
        let value = fs::read_to_string(path)?;
        for line in value.lines() {
            if let Some(value) = line.strip_prefix("populated ") {
                return match value {
                    "0" => Ok(false),
                    "1" => Ok(true),
                    _ => Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid cgroup populated value",
                    )),
                };
            }
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "cgroup.events has no populated field",
        ))
    }
    trait ChildWait {
        fn try_wait(&mut self) -> io::Result<Option<ExitStatus>>;
    }
    impl ChildWait for Child {
        fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
            Child::try_wait(self)
        }
    }
    fn wait_child_until(
        child: &mut impl ChildWait,
        deadline: Instant,
    ) -> Result<ExitStatus, ScopeError> {
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return Ok(status),
                Ok(None) if Instant::now() < deadline => thread::sleep(POLL_INTERVAL),
                Ok(None) => return Err(ScopeError::QuiescenceTimeout),
                Err(error) => return Err(ScopeError::Io(error)),
            }
        }
    }
    pub use {
        AgentEnvironment as PublicAgentEnvironment, LaunchSpec as PublicLaunchSpec,
        ManagedScope as PublicManagedScope, PendingCleanup as PublicPendingCleanup,
        ProcessScopeIdentity as PublicProcessScopeIdentity, ResourceLimits as PublicResourceLimits,
        ScopeError as PublicScopeError, SystemdCommands as PublicSystemdCommands,
    };
