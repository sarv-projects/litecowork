    #[cfg(test)]
    mod tests {
        use super::*;
        use std::os::unix::fs::{PermissionsExt, symlink};

        #[test]
        fn process_start_time_parser_handles_parentheses_in_command_name() {
            let mut fields = vec!["1"; 20];
            fields[0] = "S";
            fields[19] = "4242";
            let stat = format!("123 (worker ) with ) chars) {}", fields.join(" "));

            assert_eq!(process_start_time_ticks(&stat), Some(4242));
        }

        #[test]
        fn process_start_time_parser_rejects_truncated_or_invalid_stat() {
            assert_eq!(process_start_time_ticks("123 (worker) S 1 2"), None);
            let mut fields = vec!["1"; 20];
            fields[0] = "S";
            fields[19] = "not-a-tick-count";
            assert_eq!(
                process_start_time_ticks(&format!("123 (worker) {}", fields.join(" "))),
                None
            );
        }

        #[test]
        fn process_identity_requires_a_live_matching_start_time() {
            let stat = |state: &str, start_ticks: u64| {
                let mut fields = vec!["1".to_owned(); 20];
                fields[0] = state.to_owned();
                fields[19] = start_ticks.to_string();
                format!("123 (worker) {}", fields.join(" "))
            };

            assert_eq!(
                require_live_process_stat(&stat("S", 4242), Some(4242)).unwrap(),
                4242
            );
            assert!(matches!(
                require_live_process_stat(&stat("Z", 4242), Some(4242)),
                Err(ScopeError::QuiescenceUnobservable)
            ));
            assert!(matches!(
                require_live_process_stat(&stat("S", 4243), Some(4242)),
                Err(ScopeError::QuiescenceUnobservable)
            ));
        }

        #[test]
        fn process_scope_digest_binds_process_cgroup_and_limits() {
            let identity = process_scope_digest(
                "01234567-89ab-cdef-0123-456789abcdef",
                "litecowork-attempt-test.scope",
                123,
                456,
                1000,
                Path::new("user.slice/litecowork.scope"),
                11,
                22,
                33,
                44,
                ResourceLimits {
                    memory_max_bytes: 1024,
                    cpu_quota_percent: 100,
                    tasks_max: 32,
                },
            );
            let changed_limit = process_scope_digest(
                "01234567-89ab-cdef-0123-456789abcdef",
                "litecowork-attempt-test.scope",
                123,
                456,
                1000,
                Path::new("user.slice/litecowork.scope"),
                11,
                22,
                33,
                44,
                ResourceLimits {
                    memory_max_bytes: 2048,
                    cpu_quota_percent: 100,
                    tasks_max: 32,
                },
            );

            assert!(identity.starts_with("sha256:"));
            assert_ne!(identity, changed_limit);
        }

        #[test]
        fn process_limit_observation_requires_exact_memory_cpu_and_task_values() {
            let directory = tempfile::tempdir().expect("temporary cgroup directory");
            fs::write(directory.path().join("memory.max"), "1024\n").expect("memory limit");
            fs::write(directory.path().join("pids.max"), "32\n").expect("task limit");
            fs::write(directory.path().join("cpu.max"), "100000 100000\n").expect("cpu limit");
            let expected = ResourceLimits {
                memory_max_bytes: 1024,
                cpu_quota_percent: 100,
                tasks_max: 32,
            };

            assert!(read_process_limits(directory.path(), expected).expect("read exact limits"));
            fs::write(directory.path().join("pids.max"), "33\n").expect("change task limit");
            assert!(!read_process_limits(directory.path(), expected).expect("read changed limit"));
            fs::write(directory.path().join("pids.max"), "32\n").expect("restore task limit");
            fs::write(directory.path().join("cpu.max"), "100000 100000 extra\n")
                .expect("add unexpected cpu field");
            assert!(!read_process_limits(directory.path(), expected).expect("reject extra field"));
        }

        #[test]
        fn process_scope_observation_rechecks_start_membership_and_limits() {
            let directory = tempfile::tempdir().expect("temporary identity fixture");
            let pid = std::process::id();
            let proc_directory = directory.path().join("proc").join(pid.to_string());
            fs::create_dir_all(&proc_directory).expect("fake proc entry");
            let cgroup_directory = directory.path().join("scope/worker");
            fs::create_dir_all(&cgroup_directory).expect("fake cgroup");
            fs::write(cgroup_directory.join("cgroup.events"), "populated 1\n")
                .expect("active cgroup");
            fs::write(cgroup_directory.join("memory.max"), "1024\n").expect("memory limit");
            fs::write(cgroup_directory.join("pids.max"), "32\n").expect("task limit");
            fs::write(cgroup_directory.join("cpu.max"), "100000 100000\n").expect("cpu limit");
            fs::write(proc_directory.join("cgroup"), "0::/scope/worker\n")
                .expect("process membership");
            let uid = rustix::process::geteuid().as_raw();
            fs::write(
                proc_directory.join("status"),
                format!("Uid:\t{uid}\t{uid}\t{uid}\t{uid}\n"),
            )
            .expect("process status");
            symlink(
                std::env::current_exe().expect("test executable"),
                proc_directory.join("exe"),
            )
            .expect("process executable link");

            let stat_path = proc_directory.join("stat");
            let stat = |start_ticks: u64| {
                let mut fields = vec!["1".to_owned(); 20];
                fields[0] = "S".to_owned();
                fields[19] = start_ticks.to_string();
                format!("{pid} (held supervisor) {}", fields.join(" "))
            };
            fs::write(&stat_path, stat(4242)).expect("live process stat");

            let limits = ResourceLimits {
                memory_max_bytes: 1024,
                cpu_quota_percent: 100,
                tasks_max: 32,
            };
            let observe = || {
                observe_process_scope_identity_at(
                    pid,
                    "litecowork-attempt-test.scope",
                    &cgroup_directory.join("cgroup.events"),
                    Path::new("scope/worker"),
                    Path::new("/"),
                    limits,
                    &directory.path().join("proc"),
                    "01234567-89ab-cdef-0123-456789abcdef",
                )
            };

            let original = observe().expect("capture exact active scope identity");
            assert_eq!(original.leader_pid, pid);
            assert_eq!(original.leader_start_time_ticks, 4242);
            assert_eq!(observe().expect("identical recheck"), original);

            fs::write(&stat_path, stat(4243)).expect("simulate PID identity change");
            assert_ne!(
                observe()
                    .expect("observe changed start")
                    .leader_start_time_ticks,
                4242
            );

            fs::write(&stat_path, stat(4242)).expect("restore process identity");
            fs::write(proc_directory.join("cgroup"), "0::/scope/other\n")
                .expect("simulate cgroup movement");
            assert!(matches!(observe(), Err(ScopeError::Unsupported(_))));

            fs::write(proc_directory.join("cgroup"), "0::/scope/worker\n")
                .expect("restore membership");
            fs::write(cgroup_directory.join("memory.max"), "2048\n")
                .expect("change live configuration");
            assert!(matches!(observe(), Err(ScopeError::Unsupported(_))));
        }

        fn test_systemctl(directory: &Path) -> (PathBuf, PathBuf) {
            let path = directory.join("systemctl-test");
            let log = directory.join("systemctl.log");
            fs::write(
                &path,
                format!(
                    "#!/bin/sh\nprintf '%s\\n' \"$3\" >> \"{}\"\n[ \"$3\" != kill ]\n",
                    log.display()
                ),
            )
            .expect("write fake systemctl executable");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
                .expect("fake systemctl is executable");
            (path, log)
        }

        fn test_systemctl_failing_start(directory: &Path) -> (PathBuf, PathBuf) {
            let path = directory.join("systemctl-failing-start-test");
            let log = directory.join("systemctl-failing-start.log");
            fs::write(
                &path,
                format!(
                    "#!/bin/sh\nprintf '%s\\n' \"$3\" >> \"{}\"\nexit 1\n",
                    log.display()
                ),
            )
            .expect("write failing fake systemctl executable");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
                .expect("fake systemctl is executable");
            (path, log)
        }

        fn test_systemctl_ambiguous_start(directory: &Path) -> (PathBuf, PathBuf) {
            let path = directory.join("systemctl-ambiguous-start-test");
            let log = directory.join("systemctl-ambiguous-start.log");
            let stop_count = directory.join("systemctl-ambiguous-start-stop-count");
            fs::write(
                &path,
                format!(
                    "#!/bin/sh\nprintf '%s %s\\n' \"$3\" \"$4\" >> \"{}\"\ncase \"$3\" in start) exit 1 ;; stop) count=$(cat \"{}\" 2>/dev/null || echo 0); count=$((count + 1)); echo \"$count\" > \"{}\"; [ \"$count\" -gt 1 ] || exit 1 ;; show) echo inactive ;; esac\nexit 0\n",
                    log.display(),
                    stop_count.display(),
                    stop_count.display(),
                ),
            )
            .expect("write ambiguous-start fake systemctl");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
                .expect("fake systemctl is executable");
            (path, log)
        }

        fn test_systemctl_stop_fails_once(directory: &Path) -> (PathBuf, PathBuf) {
            let path = directory.join("systemctl-stop-fails-once-test");
            let log = directory.join("systemctl-stop-fails-once.log");
            let failed_once = directory.join("systemctl-stop-failed-once");
            fs::write(
                &path,
                format!(
                    "#!/bin/sh\nprintf '%s %s\\n' \"$3\" \"$4\" >> \"{}\"\nif [ \"$3\" = stop ] && [ ! -e \"{}\" ]; then touch \"{}\"; exit 1; fi\nexit 0\n",
                    log.display(),
                    failed_once.display(),
                    failed_once.display(),
                ),
            )
            .expect("write one-shot stop failure fake");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
                .expect("fake systemctl is executable");
            (path, log)
        }

        fn test_systemctl_stop_fails_twice(directory: &Path) -> (PathBuf, PathBuf) {
            let path = directory.join("systemctl-stop-fails-twice-test");
            let log = directory.join("systemctl-stop-fails-twice.log");
            let stop_count = directory.join("systemctl-stop-count");
            fs::write(
                &path,
                format!(
                    "#!/bin/sh\nprintf '%s %s\\n' \"$3\" \"$4\" >> \"{}\"\nif [ \"$3\" = stop ]; then count=$(cat \"{}\" 2>/dev/null || echo 0); count=$((count + 1)); echo \"$count\" > \"{}\"; [ \"$count\" -gt 2 ] || exit 1; fi\nexit 0\n",
                    log.display(),
                    stop_count.display(),
                    stop_count.display(),
                ),
            )
            .expect("write two-shot stop failure fake");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
                .expect("fake systemctl is executable");
            (path, log)
        }

        fn test_systemctl_stop_fails_on_retry(directory: &Path) -> (PathBuf, PathBuf) {
            let path = directory.join("systemctl-stop-fails-on-retry-test");
            let log = directory.join("systemctl-stop-fails-on-retry.log");
            let stop_count = directory.join("systemctl-stop-retry-count");
            fs::write(
                &path,
                format!(
                    "#!/bin/sh\nprintf '%s %s\\n' \"$3\" \"$4\" >> \"{}\"\nif [ \"$3\" = stop ]; then count=$(cat \"{}\" 2>/dev/null || echo 0); count=$((count + 1)); echo \"$count\" > \"{}\"; [ \"$count\" -ne 2 ] || exit 1; fi\nexit 0\n",
                    log.display(),
                    stop_count.display(),
                    stop_count.display(),
                ),
            )
            .expect("write retry-stop failure fake");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
                .expect("fake systemctl is executable");
            (path, log)
        }

        fn test_managed_scope(
            systemctl: PathBuf,
            parent_events: PathBuf,
            child: Child,
        ) -> ManagedScope {
            ManagedScope {
                commands: SystemdCommands {
                    systemd_run: PathBuf::from("/usr/bin/systemd-run"),
                    systemctl,
                    scope_gate: PathBuf::from("/usr/bin/litecowork-scope-gate"),
                    env: PathBuf::from("/usr/bin/env"),
                },
                unit: "litecowork-attempt-test.scope".to_owned(),
                slice_unit: "litecowork-attempt-test.slice".to_owned(),
                cgroup_events: parent_events
                    .parent()
                    .expect("parent cgroup directory exists")
                    .join("worker/cgroup.events"),
                cgroup_relative: PathBuf::from("slice/worker"),
                cgroup_mount_root: PathBuf::from("/"),
                cgroup_observer: CgroupPopulatedObserver {
                    events_path: parent_events,
                },
                child,
                limits: ResourceLimits {
                    memory_max_bytes: 1024,
                    cpu_quota_percent: 100,
                    tasks_max: 8,
                },
            }
        }

        fn test_child() -> Child {
            Command::new("/bin/sh")
                .args(["-c", "exec sleep 2"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("test child starts")
        }

        fn valid_spec() -> (SystemdCommands, LaunchSpec) {
            (
                SystemdCommands {
                    systemd_run: PathBuf::from("/usr/bin/systemd-run"),
                    systemctl: PathBuf::from("/usr/bin/systemctl"),
                    scope_gate: PathBuf::from("/usr/bin/litecowork-scope-gate"),
                    env: PathBuf::from("/usr/bin/env"),
                },
                LaunchSpec {
                    attempt_id: [1; 16],
                    executable: PathBuf::from("/usr/bin/codex"),
                    args: vec![OsString::from("app-server")],
                    working_directory: PathBuf::from("/workspace/task"),
                    environment: AgentEnvironment {
                        home: PathBuf::from("/workspace/task/home"),
                        search_path: Vec::new(),
                        config_home: None,
                        data_home: None,
                        cache_home: None,
                        temp_dir: None,
                        locale: None,
                    },
                    limits: ResourceLimits {
                        memory_max_bytes: 1024 * 1024 * 1024,
                        cpu_quota_percent: 200,
                        tasks_max: 128,
                    },
                },
            )
        }

        #[test]
        fn launch_paths_must_be_absolute_and_normalized() {
            let (commands, spec) = valid_spec();
            assert!(validate_paths(&commands, &spec).is_ok());

            let mut unsafe_spec = spec.clone();
            unsafe_spec.working_directory = PathBuf::from("/workspace/../home");
            assert!(matches!(
                validate_paths(&commands, &unsafe_spec),
                Err(ScopeError::InvalidInput(_))
            ));
        }

        #[test]
        fn resource_limits_reject_zero_and_out_of_range_values() {
            let mut limits = valid_spec().1.limits;
            assert!(validate_limits(limits).is_ok());
            limits.cpu_quota_percent = 10_001;
            assert!(validate_limits(limits).is_err());
            limits.cpu_quota_percent = 1;
            limits.tasks_max = 0;
            assert!(validate_limits(limits).is_err());
        }

        #[test]
        fn invalid_environment_is_rejected_before_starting_attempt_slice() {
            let directory = tempfile::tempdir().expect("temporary test directory");
            let (systemctl, log) = test_systemctl_failing_start(directory.path());
            let (mut commands, mut spec) = valid_spec();
            commands.systemctl = systemctl;
            spec.environment.search_path.clear();

            assert!(matches!(
                spawn(&commands, spec),
                Err(ScopeError::InvalidInput("agent PATH must not be empty"))
            ));
            assert!(
                !log.exists(),
                "invalid caller environment must not start or stop a systemd slice"
            );
        }

        #[test]
        fn exec_failure_returns_original_error_when_slice_cleanup_succeeds() {
            let directory = tempfile::tempdir().expect("temporary process-scope fixture");
            let (systemctl, log) = test_systemctl(directory.path());
            let (mut commands, mut spec) = valid_spec();
            commands.systemctl = systemctl;
            spec.environment.search_path = vec![PathBuf::from("/usr/bin")];
            let environment = safe_environment(&spec.environment).expect("valid environment");
            let mount = CgroupMount {
                root: directory.path().to_owned(),
                mountpoint: directory.path().to_owned(),
            };
            let slice_events = directory.path().join("slice/cgroup.events");
            fs::create_dir_all(slice_events.parent().expect("slice directory"))
                .expect("create parent slice fixture");
            fs::write(&slice_events, "populated 0\n").expect("slice is empty");
            let launch_calls = std::cell::Cell::new(0);

            let error = spawn_with(
                &commands,
                spec,
                environment,
                mount,
                |_, _, _| {
                    let observer =
                        CgroupPopulatedObserver::require_empty_parent(slice_events.clone())?;
                    Ok((slice_events.parent().unwrap().to_owned(), observer))
                },
                |_| {
                    launch_calls.set(launch_calls.get() + 1);
                    Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "injected exec failure",
                    ))
                },
            )
            .expect_err("launcher exec failure must be returned");

            assert!(
                matches!(error, ScopeError::Io(ref error) if error.kind() == io::ErrorKind::NotFound)
            );
            assert_eq!(launch_calls.get(), 1, "no worker process was admitted");
            assert_eq!(
                fs::read_to_string(log)
                    .expect("slice stop was logged")
                    .trim(),
                "stop"
            );
        }

        #[test]
        fn exec_failure_retains_slice_cleanup_for_exact_retry() {
            let directory = tempfile::tempdir().expect("temporary process-scope fixture");
            let (systemctl, log) = test_systemctl_stop_fails_twice(directory.path());
            let (mut commands, mut spec) = valid_spec();
            commands.systemctl = systemctl;
            spec.environment.search_path = vec![PathBuf::from("/usr/bin")];
            let environment = safe_environment(&spec.environment).expect("valid environment");
            let mount = CgroupMount {
                root: directory.path().to_owned(),
                mountpoint: directory.path().to_owned(),
            };
            let slice_events = directory.path().join("slice/cgroup.events");
            fs::create_dir_all(slice_events.parent().expect("slice directory"))
                .expect("create parent slice fixture");
            fs::write(&slice_events, "populated 0\n").expect("slice is empty");
            let launch_calls = std::cell::Cell::new(0);

            let error = spawn_with(
                &commands,
                spec,
                environment,
                mount,
                |_, _, _| {
                    let observer =
                        CgroupPopulatedObserver::require_empty_parent(slice_events.clone())?;
                    Ok((slice_events.parent().unwrap().to_owned(), observer))
                },
                |_| {
                    launch_calls.set(launch_calls.get() + 1);
                    Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "injected exec failure",
                    ))
                },
            )
            .expect_err("failed stop must retain cleanup ownership");
            let ScopeError::CleanupPending {
                cause,
                cleanup_error,
                mut pending,
            } = error
            else {
                panic!("failed slice stop must return a retryable cleanup handle");
            };
            assert!(
                matches!(*cause, ScopeError::Io(ref error) if error.kind() == io::ErrorKind::NotFound)
            );
            assert!(matches!(*cleanup_error, ScopeError::Control(_)));
            assert_eq!(
                pending.unit_name(),
                "litecowork-attempt-01010101010101010101010101010101.slice"
            );
            assert!(matches!(*pending, PendingCleanup::AttemptSlice { .. }));
            fs::remove_file(&slice_events).expect("make quiescence proof unavailable");
            assert!(matches!(
                pending.retry_stop(Duration::from_millis(250)),
                Err(ScopeError::QuiescenceTimeout | ScopeError::QuiescenceUnobservable)
            ));
            assert!(matches!(
                pending.retry_stop(Duration::from_millis(250)),
                Err(ScopeError::QuiescenceTimeout | ScopeError::QuiescenceUnobservable)
            ));
            fs::write(&slice_events, "populated 0\n").expect("restore positive empty proof");
            pending
                .retry_stop(Duration::from_secs(1))
                .expect("later retry settles after positive proof returns");
            assert_eq!(launch_calls.get(), 1, "retry never launches a worker");
            let calls = fs::read_to_string(log)
                .expect("stop attempts and quiescence checks were logged")
                .lines()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let stop_indexes = calls
                .iter()
                .enumerate()
                .filter_map(|(index, call)| call.starts_with("stop ").then_some(index))
                .collect::<Vec<_>>();
            assert_eq!(
                stop_indexes.len(),
                4,
                "initial cleanup and all three exact-slice retries must issue stop"
            );
            // The first retry follows the original failed stop immediately; each
            // subsequent retry must follow the prior retry's quiescence attempt.
            for pair in stop_indexes.windows(2).skip(1) {
                assert!(
                    calls[pair[0] + 1..pair[1]]
                        .iter()
                        .any(|call| call == "show --value"),
                    "a retry must attempt a quiescence observation before the next stop: {calls:?}"
                );
            }
            assert!(
                calls[stop_indexes[3] + 1..]
                    .iter()
                    .any(|call| call == "show --value"),
                "the final stop must be followed by a positive quiescence observation"
            );
        }

        #[test]
        fn started_slice_retains_cleanup_when_parent_validation_and_stop_fail() {
            let directory = tempfile::tempdir().expect("temporary process-scope fixture");
            let (systemctl, log) = test_systemctl_stop_fails_once(directory.path());
            let commands = SystemdCommands {
                systemd_run: PathBuf::from("/usr/bin/systemd-run"),
                systemctl,
                scope_gate: PathBuf::from("/usr/bin/litecowork-scope-gate"),
                env: PathBuf::from("/usr/bin/env"),
            };
            let slice_unit = "litecowork-attempt-01010101010101010101010101010101.slice";
            let cgroup = directory.path().join("slice");
            let events = cgroup.join("cgroup.events");
            fs::create_dir_all(&cgroup).expect("create slice cgroup fixture");
            fs::write(&events, "populated 1\n")
                .expect("initially populated slice fails validation");
            let mount = CgroupMount {
                root: directory.path().to_owned(),
                mountpoint: directory.path().to_owned(),
            };

            let error =
                start_attempt_slice_with_resolver(&commands, slice_unit, &mount, |_, _, _, _| {
                    Ok((cgroup.clone(), PathBuf::from("slice")))
                })
                .expect_err("failed validation and stop retain cleanup ownership");
            let ScopeError::CleanupPending {
                cause,
                cleanup_error,
                mut pending,
            } = error
            else {
                panic!("failed stop must retain the started Attempt slice");
            };
            assert!(matches!(*cause, ScopeError::QuiescenceUnobservable));
            assert!(matches!(*cleanup_error, ScopeError::Control(_)));
            assert_eq!(pending.unit_name(), slice_unit);
            assert!(matches!(
                &*pending,
                PendingCleanup::AttemptSlice {
                    cgroup_events: Some(path),
                    ..
                } if path == &events
            ));

            fs::write(&events, "populated 0\n").expect("restore positive empty proof");
            pending
                .retry_stop(Duration::from_secs(1))
                .expect("retry stops the exact slice and proves it empty");
            assert_eq!(
                fs::read_to_string(log)
                    .expect("start and stop operations were logged")
                    .lines()
                    .collect::<Vec<_>>(),
                [
                    "start litecowork-attempt-01010101010101010101010101010101.slice",
                    "stop litecowork-attempt-01010101010101010101010101010101.slice",
                    "stop litecowork-attempt-01010101010101010101010101010101.slice",
                    "show --value",
                ]
            );
        }

        #[test]
        fn ambiguous_slice_start_failure_retains_exact_cleanup_ownership() {
            let directory = tempfile::tempdir().expect("temporary process-scope fixture");
            let (systemctl, log) = test_systemctl_ambiguous_start(directory.path());
            let commands = SystemdCommands {
                systemd_run: PathBuf::from("/usr/bin/systemd-run"),
                systemctl,
                scope_gate: PathBuf::from("/usr/bin/litecowork-scope-gate"),
                env: PathBuf::from("/usr/bin/env"),
            };
            let slice_unit = "litecowork-attempt-01010101010101010101010101010101.slice";
            let mount = CgroupMount {
                root: directory.path().to_owned(),
                mountpoint: directory.path().to_owned(),
            };

            let error =
                start_attempt_slice_with_resolver(&commands, slice_unit, &mount, |_, _, _, _| {
                    panic!("a failed start must not resolve a cgroup")
                })
                .expect_err("ambiguous start failure must preserve cleanup ownership");
            let ScopeError::CleanupPending {
                cause,
                cleanup_error,
                mut pending,
            } = error
            else {
                panic!("ambiguous start and failed stop must retain a retry handle");
            };
            assert!(matches!(*cause, ScopeError::Control(_)));
            assert!(matches!(*cleanup_error, ScopeError::Control(_)));
            assert_eq!(pending.unit_name(), slice_unit);
            pending
                .retry_stop(Duration::from_secs(1))
                .expect("retry stops the slice and observes inactive unit state");
            assert_eq!(
                fs::read_to_string(log)
                    .expect("start, stop, retry, and state query are logged")
                    .lines()
                    .collect::<Vec<_>>(),
                [
                    "start litecowork-attempt-01010101010101010101010101010101.slice",
                    "stop litecowork-attempt-01010101010101010101010101010101.slice",
                    "stop litecowork-attempt-01010101010101010101010101010101.slice",
                    "show --value",
                ]
            );
        }

        #[test]
        fn exec_failure_retains_slice_when_quiescence_cannot_be_proven() {
            let directory = tempfile::tempdir().expect("temporary process-scope fixture");
            let (systemctl, log) = test_systemctl_stop_fails_on_retry(directory.path());
            let (mut commands, mut spec) = valid_spec();
            commands.systemctl = systemctl;
            spec.environment.search_path = vec![PathBuf::from("/usr/bin")];
            let environment = safe_environment(&spec.environment).expect("valid environment");
            let mount = CgroupMount {
                root: directory.path().to_owned(),
                mountpoint: directory.path().to_owned(),
            };
            let slice_events = directory.path().join("slice/cgroup.events");
            fs::create_dir_all(slice_events.parent().expect("slice directory"))
                .expect("create parent slice fixture");
            fs::write(&slice_events, "populated 0\n").expect("slice is initially empty");

            let error = spawn_with(
                &commands,
                spec,
                environment,
                mount,
                |_, _, _| {
                    let observer =
                        CgroupPopulatedObserver::require_empty_parent(slice_events.clone())?;
                    Ok((slice_events.parent().unwrap().to_owned(), observer))
                },
                |_| {
                    fs::remove_file(&slice_events).expect("remove quiescence evidence");
                    Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "injected exec failure",
                    ))
                },
            )
            .expect_err("missing post-stop quiescence evidence must not settle cleanup");
            let ScopeError::CleanupPending {
                cleanup_error,
                mut pending,
                ..
            } = error
            else {
                panic!("unobservable Attempt slice must retain retry ownership");
            };
            assert!(
                matches!(cleanup_error.as_ref(), ScopeError::QuiescenceUnobservable),
                "expected missing cgroup evidence to block cleanup, got {cleanup_error:?}"
            );
            assert_eq!(
                pending.unit_name(),
                "litecowork-attempt-01010101010101010101010101010101.slice"
            );
            fs::write(&slice_events, "populated 0\n").expect("restore positive empty proof");
            pending
                .retry_stop(Duration::from_secs(1))
                .expect("positive empty proof settles cleanup even if repeated stop fails");
            assert_eq!(
                fs::read_to_string(log)
                    .expect("initial stop, retry, and quiescence query are logged")
                    .lines()
                    .collect::<Vec<_>>(),
                [
                    "stop litecowork-attempt-01010101010101010101010101010101.slice",
                    "stop litecowork-attempt-01010101010101010101010101010101.slice",
                    "show --value",
                ]
            );
        }

        #[test]
        fn observer_parent_must_be_a_strict_ancestor_of_worker_cgroup() {
            let parent = Path::new("/sys/fs/cgroup/user.slice/litecowork-attempt.slice");
            assert!(cgroup_is_descendant(
                parent,
                &parent.join("litecowork-attempt.scope")
            ));
            assert!(!cgroup_is_descendant(parent, parent));
            assert!(!cgroup_is_descendant(
                parent,
                Path::new("/sys/fs/cgroup/user.slice/other.scope")
            ));
        }

        #[test]
        fn scope_gate_handshake_accepts_only_the_exact_marker() {
            let mut child = Command::new("sh")
                .args([
                    "-c",
                    "printf 'LITECOWORK_SCOPE_GATE_V1\\nLITECOWORK_SCOPE_GO_CONSUMED_V1\\nnative-output'",
                ])
                .stdout(Stdio::piped())
                .spawn()
                .expect("test shell starts");
            let stdout = child.stdout.take().expect("stdout is piped");
            let stdout = wait_for_marker(stdout, GATE_READY, Duration::from_secs(1))
                .expect("exact gate marker is accepted");
            let mut stdout = wait_for_marker(stdout, GATE_GO_CONSUMED, Duration::from_secs(1))
                .expect("exact GO-consumed marker is accepted");
            let mut native_output = Vec::new();
            stdout
                .read_to_end(&mut native_output)
                .expect("remaining worker stdout is readable");
            assert_eq!(native_output, b"native-output");
            assert!(child.wait().expect("shell is reaped").success());

            let mut child = Command::new("sh")
                .args(["-c", "printf 'UNTRUSTED\\n'"])
                .stdout(Stdio::piped())
                .spawn()
                .expect("test shell starts");
            let stdout = child.stdout.take().expect("stdout is piped");
            assert!(matches!(
                wait_for_marker(stdout, GATE_READY, Duration::from_secs(1)),
                Err(ScopeError::Io(_))
            ));
            assert!(child.wait().expect("shell is reaped").success());
        }

        #[test]
        fn gate_readiness_timeout_is_reported_before_worker_admission() {
            let mut child = Command::new("/bin/sh")
                .args(["-c", "sleep 0.05; printf 'LITECOWORK_SCOPE_GATE_V1\\n'"])
                .stdout(Stdio::piped())
                .spawn()
                .expect("delayed gate starts");
            let stdout = child.stdout.take().expect("gate stdout is piped");
            assert!(matches!(
                wait_for_marker(stdout, GATE_READY, Duration::from_millis(1)),
                Err(ScopeError::Control(message))
                    if message == "scope gate did not become ready before the deadline"
            ));
            assert!(child.wait().expect("delayed gate exits").success());
        }

        #[test]
        fn direct_child_reap_failure_is_not_treated_as_quiescence() {
            let directory = tempfile::tempdir().expect("temporary cgroup fixture");
            let parent_events = directory.path().join("slice/cgroup.events");
            fs::create_dir_all(parent_events.parent().expect("slice directory"))
                .expect("create parent cgroup fixture");
            fs::write(&parent_events, "populated 0\n").expect("parent is observably empty");
            let (systemctl, log) = test_systemctl(directory.path());
            let scope = test_managed_scope(systemctl, parent_events, test_child());

            let error = fail_scope_with(
                scope,
                ScopeError::Control("injected pre-worker failure".to_owned()),
                Duration::from_secs(1),
                |_child, _deadline| {
                    Err(ScopeError::Io(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "injected child reap failure",
                    )))
                },
            );
            let ScopeError::CleanupPending {
                cleanup_error,
                pending,
                ..
            } = error
            else {
                panic!("child reap error must retain cleanup ownership");
            };
            assert!(matches!(
                *cleanup_error,
                ScopeError::Io(error) if error.kind() == io::ErrorKind::PermissionDenied
            ));

            let PendingCleanup::ManagedScope { mut scope } = *pending else {
                panic!("child reap error retains the managed scope");
            };
            let status = scope
                .kill_and_wait(Duration::from_secs(1))
                .expect("retained scope can retry child reaping");
            assert!(!status.success(), "the test worker was terminated");
            assert!(
                fs::read_to_string(&log)
                    .expect("systemctl commands are logged")
                    .lines()
                    .any(|line| line == "stop"),
                "slice teardown follows the successful retry"
            );
        }

        #[test]
        fn failed_systemd_kill_retains_retry_handle_until_cgroup_is_empty() {
            let directory = tempfile::tempdir().expect("temporary cgroup fixture");
            let parent_events = directory.path().join("slice/cgroup.events");
            fs::create_dir_all(parent_events.parent().expect("slice directory"))
                .expect("create parent cgroup fixture");
            fs::write(&parent_events, "populated 1\n").expect("parent has live process");
            let (systemctl, log) = test_systemctl(directory.path());
            let scope = test_managed_scope(systemctl, parent_events.clone(), test_child());

            let error = fail_scope(
                scope,
                ScopeError::Control("injected pre-worker failure".to_owned()),
                Duration::from_millis(40),
            );
            let ScopeError::CleanupPending { pending, .. } = error else {
                panic!("unobserved live cgroup must retain cleanup ownership");
            };
            assert_eq!(pending.unit_name(), "litecowork-attempt-test.scope");
            assert!(
                fs::read_to_string(&log)
                    .expect("systemctl kill invocation is logged")
                    .lines()
                    .any(|line| line == "kill"),
                "the fake systemd kill request fails while cgroup evidence remains populated"
            );

            let PendingCleanup::ManagedScope { mut scope } = *pending else {
                panic!("managed failure retains its managed scope");
            };
            assert!(matches!(
                scope.kill_and_wait(Duration::from_millis(20)),
                Err(ScopeError::QuiescenceTimeout)
            ));
            assert_eq!(scope.unit_name(), "litecowork-attempt-test.scope");

            fs::write(&parent_events, "populated 0\n").expect("publish recursive empty proof");
            let status = scope
                .kill_and_wait(Duration::from_secs(1))
                .expect("retry settles only after empty cgroup and child reap");
            assert!(!status.success(), "the test worker was terminated");
            assert!(
                fs::read_to_string(&log)
                    .expect("systemctl stop invocation is logged")
                    .lines()
                    .any(|line| line == "stop"),
                "slice teardown follows positive empty-cgroup evidence"
            );
        }

        #[test]
        fn cgroup_disappearance_is_unobservable_and_pending_retryable() {
            let directory = tempfile::tempdir().expect("temporary cgroup fixture");
            let parent_events = directory.path().join("slice/cgroup.events");
            fs::create_dir_all(parent_events.parent().expect("slice directory"))
                .expect("create parent cgroup fixture");
            let (systemctl, _) = test_systemctl(directory.path());
            let scope = test_managed_scope(systemctl, parent_events.clone(), test_child());

            let error = fail_scope(
                scope,
                ScopeError::Control("injected cgroup disappearance".to_owned()),
                Duration::from_millis(40),
            );
            let ScopeError::CleanupPending {
                cleanup_error,
                pending,
                ..
            } = error
            else {
                panic!("missing cgroup proof must retain cleanup ownership");
            };
            assert!(matches!(*cleanup_error, ScopeError::QuiescenceUnobservable));
            assert_eq!(pending.unit_name(), "litecowork-attempt-test.scope");
            let PendingCleanup::ManagedScope { mut scope } = *pending else {
                panic!("managed failure retains its managed scope");
            };

            fs::write(&parent_events, "populated 0\n").expect("restore an observable empty proof");
            scope
                .kill_and_wait(Duration::from_secs(1))
                .expect("retry settles after evidence becomes observable");
        }
    }
