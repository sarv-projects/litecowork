#[cfg(test)]
mod tests {
    use super::{
        RuntimeLocalState, RuntimeState, StartupPolicy, advance_to_stopping_after_operator_drain,
        ensure_private_state_directory, fail_post_registration_service_start,
        fail_registered_startup, persist_degraded_catalog_transition,
        persist_final_recovery_blockers, persist_state, read_state,
    };
    use std::sync::Mutex;
    use storage_core::{
        LocalRuntimeLifecycleSnapshot, RuntimeIncarnationLocalObservationRecord,
        RuntimeIncarnationRecord, RuntimeIncarnationStateUpdate, RuntimeLifecycleStore,
        RuntimeRecord, StoreError,
    };

    struct StartupFailureStore {
        fail_transition: bool,
        updates: Mutex<Vec<RuntimeIncarnationStateUpdate>>,
    }

    impl RuntimeLifecycleStore for StartupFailureStore {
        fn register_local_incarnation(
            &self,
            _runtime: RuntimeRecord,
            _incarnation: RuntimeIncarnationRecord,
            _observation: RuntimeIncarnationLocalObservationRecord,
        ) -> Result<RuntimeIncarnationRecord, StoreError> {
            Err(StoreError::Io(
                "registration is outside this test".to_owned(),
            ))
        }

        fn read_runtime_stop_observation(
            &self,
            _runtime_id: &str,
            _expected_incarnation_id: &str,
        ) -> Result<Option<storage_core::RuntimeStopObservation>, StoreError> {
            Ok(None)
        }

        fn transition_local_incarnation(
            &self,
            update: RuntimeIncarnationStateUpdate,
        ) -> Result<RuntimeIncarnationRecord, StoreError> {
            self.updates
                .lock()
                .expect("transition update lock")
                .push(update.clone());
            if self.fail_transition {
                return Err(StoreError::Io("injected transition failure".to_owned()));
            }
            Ok(RuntimeIncarnationRecord {
                runtime_incarnation_id: update.runtime_incarnation_id,
                runtime_id: update.runtime_id,
                process_started_at: "2026-10-11T00:00:00Z".to_owned(),
                litecowork_version: "test".to_owned(),
                recovered_from_unclean_shutdown: false,
                recovery_state: update.recovery_state,
                ready_at: None,
                stopped_at: update.stopped_at,
                version: update.expected_version + 1,
            })
        }

        fn read_local_lifecycle_snapshot(
            &self,
            _runtime_id: &str,
            _expected_incarnation_id: &str,
        ) -> Result<Option<LocalRuntimeLifecycleSnapshot>, StoreError> {
            Ok(None)
        }
    }

    fn registered_startup_state() -> RuntimeLocalState {
        RuntimeLocalState {
            schema_version: 1,
            runtime_id: "rt_startup_failure_test".to_owned(),
            local_principal_id: Some("principal_startup_failure_test".to_owned()),
            os_principal_binding_established: true,
            local_incarnation_id: "rli_startup_failure_test".to_owned(),
            startup_policy: StartupPolicy::Manual,
            recovery_state: RuntimeState::Recovering,
            recovered_from_unclean_shutdown: false,
            last_shutdown_clean: false,
            blockers: Vec::new(),
            startup_recovery: super::StartupRecoveryFacts::default(),
            version: 4,
        }
    }

    fn private_test_directory() -> tempfile::TempDir {
        let directory = tempfile::tempdir().expect("temporary Runtime directory");
        #[cfg(unix)]
        std::fs::set_permissions(
            directory.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .expect("restrict temporary Runtime directory");
        directory
    }

    #[test]
    fn registered_startup_failure_persists_matching_degraded_catalog_and_local_state() {
        let directory = private_test_directory();
        let store = StartupFailureStore {
            fail_transition: false,
            updates: Mutex::new(Vec::new()),
        };
        let mut state = registered_startup_state();
        let mut incarnation_version = 7;

        let result = fail_registered_startup(
            directory.path(),
            &store,
            &mut state,
            &mut incarnation_version,
            "WORKSPACE_ROOT_REVALIDATION_COMMIT_FAILED",
            "WorkspaceRoot startup recovery failed",
        );

        assert_eq!(
            result,
            Err("WorkspaceRoot startup recovery failed".to_owned())
        );
        assert_eq!(incarnation_version, 8);
        let updates = store.updates.lock().expect("transition update lock");
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].runtime_id, "rt_startup_failure_test");
        assert_eq!(
            updates[0].runtime_incarnation_id,
            "rli_startup_failure_test"
        );
        assert_eq!(updates[0].expected_version, 7);
        assert_eq!(updates[0].recovery_state, "DEGRADED");
        assert_eq!(updates[0].availability, "DEGRADED");
        assert_eq!(updates[0].stopped_at, None);
        drop(updates);

        let local = read_state(&directory.path().join("runtime-state.json"))
            .expect("read local state")
            .expect("persisted local state");
        assert_eq!(local.recovery_state, RuntimeState::Degraded);
        assert_eq!(
            local.blockers,
            ["WORKSPACE_ROOT_REVALIDATION_COMMIT_FAILED"]
        );
        assert!(!local.last_shutdown_clean);
    }

    #[test]
    fn registered_startup_failure_keeps_local_degraded_state_when_catalog_transition_fails() {
        let directory = private_test_directory();
        let store = StartupFailureStore {
            fail_transition: true,
            updates: Mutex::new(Vec::new()),
        };
        let mut state = registered_startup_state();
        let mut incarnation_version = 7;

        let result = fail_registered_startup(
            directory.path(),
            &store,
            &mut state,
            &mut incarnation_version,
            "WORKSPACE_ROOT_REVALIDATION_COMMIT_FAILED",
            "WorkspaceRoot startup recovery failed",
        );

        let error = result.expect_err("startup failure must be returned");
        assert!(error.contains("WorkspaceRoot startup recovery failed"));
        assert!(error.contains("durable Runtime lifecycle transition failed"));
        assert_eq!(incarnation_version, 7);
        assert_eq!(store.updates.lock().expect("updates").len(), 1);
        let local = read_state(&directory.path().join("runtime-state.json"))
            .expect("read local state")
            .expect("persisted local state despite catalog failure");
        assert_eq!(local.recovery_state, RuntimeState::Degraded);
        assert_eq!(
            local.blockers,
            ["WORKSPACE_ROOT_REVALIDATION_COMMIT_FAILED"]
        );
        assert!(!local.last_shutdown_clean);
    }

    #[test]
    fn initial_degraded_transition_failure_persists_local_blocker_without_retrying_catalog_cas() {
        let directory = private_test_directory();
        let store = StartupFailureStore {
            fail_transition: true,
            updates: Mutex::new(Vec::new()),
        };
        let mut state = registered_startup_state();
        state.transition(
            RuntimeState::Degraded,
            vec![
                "TASK_ATTEMPT_ADMISSION_NOT_INTEGRATED".to_owned(),
                "TRUST_EFFECT_RECONCILIATION_NOT_INTEGRATED".to_owned(),
            ],
        );
        let mut incarnation_version = 7;

        let error = persist_degraded_catalog_transition(
            directory.path(),
            &store,
            &mut state,
            &mut incarnation_version,
        )
        .expect_err("the rejected initial catalog CAS must fail startup");

        assert!(error.contains("durable Runtime lifecycle transition failed"));
        assert!(error.contains("startup failed closed"));
        assert_eq!(incarnation_version, 7);
        let updates = store.updates.lock().expect("transition update lock");
        assert_eq!(
            updates.len(),
            1,
            "an ambiguous CAS failure must not be retried"
        );
        assert_eq!(updates[0].runtime_id, "rt_startup_failure_test");
        assert_eq!(
            updates[0].runtime_incarnation_id,
            "rli_startup_failure_test"
        );
        assert_eq!(updates[0].expected_version, 7);
        assert_eq!(updates[0].recovery_state, "DEGRADED");
        assert_eq!(updates[0].availability, "DEGRADED");
        drop(updates);

        let local = read_state(&directory.path().join("runtime-state.json"))
            .expect("read local state")
            .expect("persisted local state despite catalog failure");
        assert_eq!(local.recovery_state, RuntimeState::Degraded);
        assert_eq!(
            local.blockers,
            [
                "TASK_ATTEMPT_ADMISSION_NOT_INTEGRATED",
                "TRUST_EFFECT_RECONCILIATION_NOT_INTEGRATED",
                "RUNTIME_LIFECYCLE_TRANSITION_FAILED"
            ]
        );
        assert!(!local.last_shutdown_clean);
    }

    #[test]
    fn initial_degraded_transition_failure_returns_local_status_write_failure() {
        let directory = private_test_directory();
        std::fs::create_dir(directory.path().join("runtime-state.json"))
            .expect("block atomic status-file replacement");
        let store = StartupFailureStore {
            fail_transition: true,
            updates: Mutex::new(Vec::new()),
        };
        let mut state = registered_startup_state();
        state.transition(
            RuntimeState::Degraded,
            vec!["TASK_ATTEMPT_ADMISSION_NOT_INTEGRATED".to_owned()],
        );
        let mut incarnation_version = 7;

        let error = persist_degraded_catalog_transition(
            directory.path(),
            &store,
            &mut state,
            &mut incarnation_version,
        )
        .expect_err("startup must fail when the private status cannot be persisted");

        assert!(error.contains("durable Runtime lifecycle transition failed"));
        assert!(error.contains("could not atomically replace Runtime lifecycle state"));
        assert_eq!(incarnation_version, 7);
        assert_eq!(store.updates.lock().expect("updates").len(), 1);
        assert_eq!(state.recovery_state, RuntimeState::Degraded);
        assert!(
            state
                .blockers
                .contains(&"RUNTIME_LIFECYCLE_TRANSITION_FAILED".to_owned())
        );
        assert!(!state.last_shutdown_clean);
    }

    #[test]
    fn registered_startup_failure_reports_local_status_write_failure_without_clean_claim() {
        let directory = private_test_directory();
        std::fs::create_dir(directory.path().join("runtime-state.json"))
            .expect("block atomic status-file replacement");
        let store = StartupFailureStore {
            fail_transition: false,
            updates: Mutex::new(Vec::new()),
        };
        let mut state = registered_startup_state();
        let mut incarnation_version = 7;

        let result = fail_registered_startup(
            directory.path(),
            &store,
            &mut state,
            &mut incarnation_version,
            "WORKSPACE_ROOT_REVALIDATION_COMMIT_FAILED",
            "WorkspaceRoot startup recovery failed",
        );

        assert_eq!(
            result,
            Err("could not atomically replace Runtime lifecycle state".to_owned())
        );
        assert_eq!(incarnation_version, 8);
        assert_eq!(store.updates.lock().expect("updates").len(), 1);
        assert_eq!(state.recovery_state, RuntimeState::Degraded);
        assert_eq!(
            state.blockers,
            ["WORKSPACE_ROOT_REVALIDATION_COMMIT_FAILED"]
        );
        assert!(!state.last_shutdown_clean);
    }

    #[test]
    fn operator_start_failure_after_ready_demotes_the_durable_catalog() {
        let directory = private_test_directory();
        let store = StartupFailureStore {
            fail_transition: false,
            updates: Mutex::new(Vec::new()),
        };
        let mut state = registered_startup_state();
        state.transition(RuntimeState::Ready, Vec::new());
        let mut incarnation_version = 7;

        let result = fail_post_registration_service_start(
            directory.path(),
            &store,
            &mut state,
            &mut incarnation_version,
            "OPERATOR_API_START_FAILED",
            "authenticated local Operator endpoint failed to initialize",
        );

        assert_eq!(
            result,
            Err("authenticated local Operator endpoint failed to initialize".to_owned())
        );
        assert_eq!(incarnation_version, 8);
        let updates = store.updates.lock().expect("transition update lock");
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].recovery_state, "DEGRADED");
        assert_eq!(updates[0].availability, "DEGRADED");
        drop(updates);

        let local = read_state(&directory.path().join("runtime-state.json"))
            .expect("read local state")
            .expect("persisted local state");
        assert_eq!(local.recovery_state, RuntimeState::Degraded);
        assert_eq!(local.blockers, ["OPERATOR_API_START_FAILED"]);
        assert!(!local.last_shutdown_clean);
    }

    #[test]
    fn cleanup_worker_start_failure_while_already_degraded_keeps_catalog_untouched() {
        let directory = private_test_directory();
        let store = StartupFailureStore {
            fail_transition: false,
            updates: Mutex::new(Vec::new()),
        };
        let mut state = registered_startup_state();
        state.transition(
            RuntimeState::Degraded,
            vec!["CONVERSATION_SESSION_RECOVERY_FAILED".to_owned()],
        );
        let mut incarnation_version = 7;

        let result = fail_post_registration_service_start(
            directory.path(),
            &store,
            &mut state,
            &mut incarnation_version,
            "WORKSPACE_ROOT_CLEANUP_WORKER_START_FAILED",
            "Workspace folder access cleanup worker failed to start",
        );

        assert_eq!(
            result,
            Err("Workspace folder access cleanup worker failed to start".to_owned())
        );
        assert_eq!(incarnation_version, 7);
        assert!(
            store.updates.lock().expect("updates").is_empty(),
            "already-DEGRADED catalog must not receive a repeated durable transition"
        );

        let local = read_state(&directory.path().join("runtime-state.json"))
            .expect("read local state")
            .expect("persisted local state");
        assert_eq!(local.recovery_state, RuntimeState::Degraded);
        assert_eq!(
            local.blockers,
            ["WORKSPACE_ROOT_CLEANUP_WORKER_START_FAILED"]
        );
        assert!(!local.last_shutdown_clean);
    }

    #[test]
    fn final_recovery_blockers_are_persisted_before_operator_admission() {
        let directory = private_test_directory();
        let mut state = registered_startup_state();
        state.transition(
            RuntimeState::Degraded,
            vec!["TASK_ATTEMPT_ADMISSION_NOT_INTEGRATED".to_owned()],
        );
        persist_state(directory.path(), &state).expect("persist initial degraded state");
        let blockers = vec![
            super::RuntimeLifecycleBlocker {
                code: "TASK_ATTEMPT_ADMISSION_NOT_INTEGRATED".to_owned(),
                created_at: "2026-10-11T00:00:00Z".to_owned(),
            },
            super::RuntimeLifecycleBlocker {
                code: "EXPIRED_EXECUTION_LEASE_RECOVERY_FAILED".to_owned(),
                created_at: "2026-10-11T00:00:01Z".to_owned(),
            },
        ];

        persist_final_recovery_blockers(directory.path(), &mut state, &blockers)
            .expect("persist completed recovery blocker set");

        let local = read_state(&directory.path().join("runtime-state.json"))
            .expect("read local state")
            .expect("persisted local state");
        assert_eq!(local.recovery_state, RuntimeState::Degraded);
        assert_eq!(
            local.blockers,
            [
                "TASK_ATTEMPT_ADMISSION_NOT_INTEGRATED",
                "EXPIRED_EXECUTION_LEASE_RECOVERY_FAILED"
            ]
        );
        assert!(!local.last_shutdown_clean);
        assert_eq!(state.version, local.version);
    }

    #[test]
    fn existing_state_without_local_principal_fails_closed_instead_of_rotating_identity() {
        let directory = tempfile::tempdir().expect("temporary Runtime directory");
        #[cfg(unix)]
        std::fs::set_permissions(
            directory.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .expect("restrict temporary Runtime directory");
        ensure_private_state_directory(directory.path()).expect("private Runtime directory");
        let legacy_state = RuntimeLocalState {
            schema_version: 1,
            runtime_id: "rt_existing".to_owned(),
            local_principal_id: None,
            os_principal_binding_established: true,
            local_incarnation_id: "rli_previous".to_owned(),
            startup_policy: StartupPolicy::Manual,
            recovery_state: RuntimeState::Stopped,
            recovered_from_unclean_shutdown: false,
            last_shutdown_clean: true,
            blockers: Vec::new(),
            startup_recovery: super::StartupRecoveryFacts::default(),
            version: 1,
        };
        persist_state(directory.path(), &legacy_state).expect("persist existing state");

        let error = RuntimeLocalState::begin(directory.path())
            .expect_err("existing installation must not receive a replacement Principal");

        assert!(error.contains("missing its local Principal identity"));
        assert!(error.contains("explicit local recovery is required"));
    }

    #[test]
    fn failed_operator_drain_keeps_runtime_unclean_and_at_draining() {
        let mut state = RuntimeLocalState {
            schema_version: 1,
            runtime_id: "rt_shutdown".to_owned(),
            local_principal_id: Some("principal_shutdown".to_owned()),
            os_principal_binding_established: true,
            local_incarnation_id: "rli_shutdown".to_owned(),
            startup_policy: StartupPolicy::Manual,
            recovery_state: RuntimeState::Draining,
            recovered_from_unclean_shutdown: false,
            last_shutdown_clean: false,
            blockers: Vec::new(),
            startup_recovery: super::StartupRecoveryFacts::default(),
            version: 2,
        };

        let result = advance_to_stopping_after_operator_drain(
            &mut state,
            vec!["TASK_ATTEMPT_ADMISSION_NOT_INTEGRATED".to_owned()],
            Err("request worker did not settle".to_owned()),
        );

        assert_eq!(result, Err("request worker did not settle".to_owned()));
        assert_eq!(state.recovery_state, RuntimeState::Draining);
        assert!(!state.last_shutdown_clean);
    }
}

#[cfg(all(test, unix))]
mod lifecycle_file_tests {
    use super::{RuntimeLocalState, RuntimeState, StartupPolicy, read_state};
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    #[test]
    fn lifecycle_state_open_rejects_a_symlink_target() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let target = directory.path().join("state-target.json");
        let link = directory.path().join("runtime-state.json");
        let state = RuntimeLocalState {
            schema_version: 1,
            runtime_id: "rt_test".to_owned(),
            local_principal_id: None,
            os_principal_binding_established: false,
            local_incarnation_id: "rli_test".to_owned(),
            startup_policy: StartupPolicy::Manual,
            recovery_state: RuntimeState::Stopped,
            recovered_from_unclean_shutdown: false,
            last_shutdown_clean: true,
            blockers: Vec::new(),
            startup_recovery: super::StartupRecoveryFacts::default(),
            version: 1,
        };
        fs::write(
            &target,
            serde_json::to_vec(&state).expect("serialize state"),
        )
        .expect("write target state");
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600))
            .expect("make target state private");
        symlink(&target, &link).expect("create state symlink");

        assert!(read_state(&link).is_err());
    }
}

#[cfg(test)]
mod bootstrap_state_tests {
    use super::{
        InstanceLock, RuntimeLocalState, RuntimeState, StartupPolicy,
        ensure_private_state_directory, persist_state, read_state,
    };
    use std::{fs, path::Path, process::Command};

    fn private_directory() -> tempfile::TempDir {
        let directory = tempfile::tempdir().expect("temporary Runtime directory");
        #[cfg(unix)]
        fs::set_permissions(
            directory.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .expect("restrict temporary Runtime directory");
        directory
    }

    fn state(last_shutdown_clean: bool, version: u64) -> RuntimeLocalState {
        RuntimeLocalState {
            schema_version: 1,
            runtime_id: "rt_bootstrap_test".to_owned(),
            local_principal_id: Some("principal_bootstrap_test".to_owned()),
            os_principal_binding_established: true,
            local_incarnation_id: "rli_previous".to_owned(),
            startup_policy: StartupPolicy::LoginBackground,
            recovery_state: RuntimeState::Stopped,
            recovered_from_unclean_shutdown: false,
            last_shutdown_clean,
            blockers: Vec::new(),
            startup_recovery: super::StartupRecoveryFacts::default(),
            version,
        }
    }

    #[test]
    fn instance_lock_rejects_duplicate_owner_and_can_be_reacquired_after_drop() {
        let directory = private_directory();
        let first = InstanceLock::acquire(directory.path()).expect("first lock owner");

        assert!(InstanceLock::acquire(directory.path()).is_err());

        drop(first);
        assert!(InstanceLock::acquire(directory.path()).is_ok());
    }

    #[test]
    fn instance_lock_classifies_the_platform_contention_error() {
        assert!(super::is_instance_lock_contention_error(
            &fs2::lock_contended_error()
        ));
        assert!(!super::is_instance_lock_contention_error(
            &std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "unrelated lock failure",
            )
        ));
    }

    #[test]
    fn instance_lock_rejects_a_second_process() {
        const PROBE_DIRECTORY: &str = "LITECOWORK_RUNTIME_LOCK_PROBE_DIRECTORY";
        if let Some(path) = std::env::var_os(PROBE_DIRECTORY) {
            let error = InstanceLock::acquire(Path::new(&path))
                .err()
                .expect("another process already owns this Runtime directory");
            assert!(error.contains("already owns this state directory"));
            return;
        }

        let directory = private_directory();
        let _owner = InstanceLock::acquire(directory.path()).expect("parent owns Runtime lock");
        let output = Command::new(std::env::current_exe().expect("test executable path"))
            .args([
                "--exact",
                "runtime::bootstrap_state_tests::instance_lock_rejects_a_second_process",
                "--nocapture",
            ])
            .env(PROBE_DIRECTORY, directory.path())
            .output()
            .expect("spawn child lock probe");
        assert!(
            output.status.success(),
            "child failed to observe the parent lock: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[cfg(unix)]
    #[test]
    fn instance_lock_is_released_after_owner_is_killed() {
        use std::process::Stdio;

        const PROBE_DIRECTORY: &str = "LITECOWORK_RUNTIME_LOCK_PROBE_DIRECTORY";
        const PROBE_MARKER: &str = "LITECOWORK_RUNTIME_LOCK_PROBE_MARKER";
        let directory = private_directory();
        let marker = directory.path().join("child-lock-held");
        let mut child = Command::new(std::env::current_exe().expect("test executable path"))
            .args([
                "--exact",
                "runtime::bootstrap_state_tests::instance_lock_kill_probe_process",
                "--nocapture",
            ])
            .env(PROBE_DIRECTORY, directory.path())
            .env(PROBE_MARKER, &marker)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn lock owner process");
        let ready = (0..500).any(|_| {
            if marker.exists() {
                true
            } else {
                std::thread::sleep(std::time::Duration::from_millis(10));
                false
            }
        });
        let competing_lock = InstanceLock::acquire(directory.path());
        let kill_result = child.kill();
        let status_result = child.wait();

        assert!(ready, "child did not acquire the Runtime lock in time");
        let error = competing_lock
            .err()
            .expect("parent cannot acquire the child's lock");
        assert!(error.contains("already owns this state directory"));
        kill_result.expect("kill child lock owner");
        let status = status_result.expect("reap child lock owner");
        assert!(!status.success(), "killed child must not exit normally");
        let _restarted_owner = InstanceLock::acquire(directory.path())
            .expect("OS releases the lock after the owner process exits");
        let previous = read_state(&directory.path().join("runtime-state.json"))
            .expect("read persisted child Runtime state")
            .expect("child persisted a Runtime state before termination");
        assert_eq!(previous.recovery_state, RuntimeState::Starting);
        assert!(!previous.last_shutdown_clean);

        let next = RuntimeLocalState::begin(directory.path()).expect("recover a new incarnation");
        assert_eq!(next.runtime_id, previous.runtime_id);
        assert_ne!(next.local_incarnation_id, previous.local_incarnation_id);
        assert!(next.recovered_from_unclean_shutdown);
        assert!(!next.last_shutdown_clean);
        assert_eq!(next.version, previous.version + 1);
    }

    #[cfg(unix)]
    #[test]
    fn instance_lock_kill_probe_process() {
        const PROBE_DIRECTORY: &str = "LITECOWORK_RUNTIME_LOCK_PROBE_DIRECTORY";
        const PROBE_MARKER: &str = "LITECOWORK_RUNTIME_LOCK_PROBE_MARKER";
        let Some(path) = std::env::var_os(PROBE_DIRECTORY) else {
            return;
        };
        let path = Path::new(&path);
        ensure_private_state_directory(path).expect("prepare child Runtime state directory");
        let _lock = InstanceLock::acquire(path).expect("child owns Runtime lock");
        let state = RuntimeLocalState::begin(path).expect("begin child Runtime incarnation");
        persist_state(path, &state).expect("persist child Runtime incarnation");
        fs::write(
            std::env::var_os(PROBE_MARKER).expect("child marker path"),
            b"LOCK_HELD",
        )
        .expect("write lock-ready marker");
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }

    #[test]
    fn new_incarnation_preserves_installation_identity_and_marks_unclean_restart() {
        let directory = private_directory();
        ensure_private_state_directory(directory.path()).expect("private Runtime directory");
        persist_state(directory.path(), &state(false, 7)).expect("persist prior Runtime state");

        let next = RuntimeLocalState::begin(directory.path()).expect("begin new incarnation");

        assert_eq!(next.runtime_id, "rt_bootstrap_test");
        assert_eq!(
            next.local_principal_id.as_deref(),
            Some("principal_bootstrap_test")
        );
        assert!(next.os_principal_binding_established);
        assert_ne!(next.local_incarnation_id, "rli_previous");
        assert_eq!(next.startup_policy, StartupPolicy::LoginBackground);
        assert_eq!(next.recovery_state, RuntimeState::Starting);
        assert!(next.recovered_from_unclean_shutdown);
        assert!(!next.last_shutdown_clean);
        assert_eq!(next.version, 8);
    }

    #[test]
    fn clean_restart_does_not_report_recovery_from_unclean_shutdown() {
        let directory = private_directory();
        ensure_private_state_directory(directory.path()).expect("private Runtime directory");
        persist_state(directory.path(), &state(true, 3)).expect("persist prior Runtime state");

        let next = RuntimeLocalState::begin(directory.path()).expect("begin new incarnation");

        assert!(!next.recovered_from_unclean_shutdown);
        assert_eq!(next.version, 4);
    }

    #[test]
    fn malformed_and_unsupported_lifecycle_state_fail_closed() {
        let directory = private_directory();
        ensure_private_state_directory(directory.path()).expect("private Runtime directory");
        let path = directory.path().join("runtime-state.json");
        fs::write(&path, b"{").expect("write malformed lifecycle state");
        #[cfg(unix)]
        fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .expect("restrict malformed lifecycle state");

        assert!(read_state(&path).is_err());

        let mut unsupported = state(true, 1);
        unsupported.schema_version = 2;
        persist_state(directory.path(), &unsupported).expect("persist unsupported state version");
        assert!(read_state(&path).is_err());

        let mut zero_version = state(true, 0);
        zero_version.schema_version = 1;
        persist_state(directory.path(), &zero_version).expect("persist zero state version");
        assert!(read_state(&path).is_err());

        fs::write(
            &path,
            br#"{"schema_version":1,"runtime_id":"rt","local_principal_id":null,"os_principal_binding_established":false,"local_incarnation_id":"rli","startup_policy":"MANUAL","recovery_state":"STOPPED","recovered_from_unclean_shutdown":false,"last_shutdown_clean":true,"blockers":[],"version":1,"unexpected":true}"#,
        )
        .expect("write state with unsupported field");
        assert!(read_state(&path).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn private_state_directory_rejects_broad_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().expect("temporary Runtime directory");
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o755))
            .expect("broaden temporary directory permissions");

        let error = ensure_private_state_directory(directory.path())
            .expect_err("broad Runtime directory must be rejected");
        assert!(error.contains("permissions are too broad"));
    }

    #[cfg(unix)]
    #[test]
    fn newly_created_state_directory_is_restricted_to_owner() {
        use std::os::unix::fs::PermissionsExt;

        let parent = private_directory();
        let state_directory = parent.path().join("nested/runtime");

        ensure_private_state_directory(&state_directory).expect("create private state directory");

        let mode = fs::metadata(&state_directory)
            .expect("inspect new state directory")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn lifecycle_state_rejects_broad_file_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let directory = private_directory();
        ensure_private_state_directory(directory.path()).expect("private Runtime directory");
        let path = directory.path().join("runtime-state.json");
        persist_state(directory.path(), &state(true, 1)).expect("persist lifecycle state");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644))
            .expect("broaden lifecycle state permissions");

        let error = read_state(&path).expect_err("broad lifecycle state must be rejected");
        assert!(error.contains("permissions are too broad"));
    }

    #[cfg(unix)]
    #[test]
    fn instance_lock_rejects_symlink_and_broad_permissions() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let directory = private_directory();
        let target = directory.path().join("lock-target");
        fs::write(&target, b"").expect("create lock target");
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600))
            .expect("restrict lock target");
        symlink(&target, directory.path().join("runtime.lock")).expect("create lock symlink");
        assert!(InstanceLock::acquire(directory.path()).is_err());

        fs::remove_file(directory.path().join("runtime.lock")).expect("remove lock symlink");
        let lock_path = directory.path().join("runtime.lock");
        fs::write(&lock_path, b"").expect("create broad lock file");
        fs::set_permissions(&lock_path, fs::Permissions::from_mode(0o644))
            .expect("broaden lock permissions");

        let error = InstanceLock::acquire(directory.path())
            .err()
            .expect("broad Runtime lock must be rejected");
        assert!(error.contains("permissions are too broad"));
    }
}
