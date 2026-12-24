#[cfg(test)]
mod tests {
    use super::*;
    use crate::environment_isolation::PreparationJournalIntent;
    use domain_environment::environment::{
        AttemptId, BudgetCeiling, BudgetEnforcement, BudgetEnforcementPolicy,
        EnvironmentBackupPolicy, EnvironmentClass, EnvironmentConfig, EnvironmentHealth,
        EnvironmentId, EnvironmentIdentity, EnvironmentLifetime, EnvironmentOwner,
        EnvironmentRecord, EnvironmentSharingScope, EnvironmentStatus, FilesystemIsolation,
        IsolationSpec, NetworkMode, NetworkPolicy, PinnedSourceResource, ProcessIsolation,
        ResourceId, ResourceLimits as DomainResourceLimits, ResourceRevisionId, ResourceScope,
        RuntimeId, RuntimeIncarnationId, TaskId, WorkspaceId,
    };
    use linux_process_scope::{ProcessScopeIdentity, ReadOnlyRuntimeMount, ScopeError};
    use local_environment_staging::{PinnedInput, StagingLimits, stage_inputs};
    use sha2::{Digest, Sha256};
    use std::{
        io::{Cursor, Read, Write},
        sync::{Arc, Mutex},
        time::Duration,
    };

    fn test_environment(
        lifetime: EnvironmentLifetime,
        sharing_scope: EnvironmentSharingScope,
        cpu_millis: u32,
    ) -> EnvironmentRecord {
        test_environment_with_sources(lifetime, sharing_scope, cpu_millis, Vec::new())
    }

    fn test_environment_with_sources(
        lifetime: EnvironmentLifetime,
        sharing_scope: EnvironmentSharingScope,
        cpu_millis: u32,
        source_resources: Vec<PinnedSourceResource>,
    ) -> EnvironmentRecord {
        EnvironmentRecord::from_persisted_parts(
            EnvironmentIdentity {
                environment_id: EnvironmentId::new("environment-1").unwrap(),
                runtime_id: RuntimeId::new("runtime-1").unwrap(),
                owner_workspace_id: WorkspaceId::new("workspace-1").unwrap(),
                owner: EnvironmentOwner {
                    task_id: Some(TaskId::new("task-1").unwrap()),
                    attempt_id: Some(AttemptId::new("attempt-1").unwrap()),
                    coworker_id: None,
                    principal_id: None,
                },
                created_by_incarnation_id: Some(
                    RuntimeIncarnationId::new("incarnation-1").unwrap(),
                ),
            },
            EnvironmentConfig {
                name: "attempt environment".to_owned(),
                provider_kind: "local-bubblewrap".to_owned(),
                class: EnvironmentClass::LocalWorkspace,
                lifetime,
                sharing_scope,
                source_resources,
                resource_limits: DomainResourceLimits {
                    cpu_millis,
                    memory_bytes: 256 * 1024 * 1024,
                    storage_bytes: 64 * 1024 * 1024,
                    max_processes: Some(32),
                    max_lifetime_seconds: Some(300),
                },
                network_policy: NetworkPolicy {
                    mode: NetworkMode::None,
                    allowed_domains: Vec::new(),
                    max_response_bytes: 0,
                    max_download_bytes: 0,
                    deny_private_networks: true,
                },
                budget_ceiling: BudgetCeiling {
                    max_wall_time_ms: Some(300_000),
                    max_cost_minor_units: None,
                    currency: None,
                    max_tokens: None,
                    max_child_attempts: None,
                    max_concurrency: None,
                },
                budget_enforcement_policy: BudgetEnforcementPolicy::RequireProviderEnforced,
                budget_enforcement: BudgetEnforcement::Unavailable,
                provision_preview_digest: None,
                retention_expires_at: None,
                backup_policy: EnvironmentBackupPolicy::Excluded,
                isolation: IsolationSpec {
                    filesystem: FilesystemIsolation::PrivateCopy,
                    process: ProcessIsolation::Namespace,
                    network: NetworkMode::None,
                    write_scope: ResourceScope {
                        workspace_id: WorkspaceId::new("workspace-1").unwrap(),
                        resource_ids: Vec::new(),
                    },
                },
            },
            EnvironmentStatus::Ready,
            EnvironmentHealth::Healthy,
            "2026-11-18T00:00:00Z".to_owned(),
            "2026-11-18T00:00:00Z".to_owned(),
            1,
        )
        .unwrap()
    }

    fn prepared(parent: &std::path::Path) -> PreparedEnvironment {
        stage_inputs(
            parent,
            "workspace-1",
            &[],
            StagingLimits {
                max_files: 32,
                max_file_bytes: 1024,
                max_total_input_bytes: 4096,
                max_path_bytes: 256,
            },
        )
        .unwrap()
    }

    fn prepared_with_input(parent: &std::path::Path, bytes: &[u8]) -> PreparedEnvironment {
        let content_digest = format!("sha256:{}", hex::encode(Sha256::digest(bytes)));
        stage_inputs(
            parent,
            "workspace-1",
            &[PinnedInput {
                workspace_id: "workspace-1".to_owned(),
                resource_id: "resource-1".to_owned(),
                revision_id: "revision-1".to_owned(),
                content_digest,
                relative_path: "source.txt".to_owned(),
                bytes,
            }],
            StagingLimits {
                max_files: 32,
                max_file_bytes: 1024,
                max_total_input_bytes: 4096,
                max_path_bytes: 256,
            },
        )
        .unwrap()
    }

    fn content_digest(bytes: &[u8]) -> String {
        format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
    }

    fn request<'a>(
        environment: &'a EnvironmentRecord,
        prepared: &'a PreparedEnvironment,
    ) -> CandidateLaunchRequest<'a> {
        CandidateLaunchRequest {
            environment,
            prepared,
            task_id: "task-1",
            attempt_id: "attempt-1",
            runtime_id: "runtime-1",
            runtime_incarnation_id: "incarnation-1",
            step_id: "step-1",
            candidate_limit_bytes: 4096,
            executable: PathBuf::from("/usr/bin/example-agent"),
            args: vec![OsString::from("--stdio")],
            runtime_mounts: vec![ReadOnlyRuntimeMount {
                source: PathBuf::from("/usr"),
                target: PathBuf::from("/usr"),
            }],
        }
    }

    #[test]
    fn candidate_launch_plan_maps_supported_attempt_limits_exactly() {
        let parent = tempfile::tempdir().unwrap();
        let environment = test_environment(
            EnvironmentLifetime::Attempt,
            EnvironmentSharingScope::AttemptPrivate,
            1_000,
        );
        let prepared = prepared(parent.path());
        let plan = prepare_candidate_launch_with_bubblewrap(
            request(&environment, &prepared),
            PathBuf::from("/usr/bin/bwrap"),
        )
        .unwrap();

        assert_eq!(plan.launch.scratch_limit_bytes, 64 * 1024 * 1024);
        assert_eq!(
            plan.launch.candidate_capture,
            Some(CandidateCaptureSpec {
                max_bytes: 4096,
                start_after_admission: false,
            })
        );
        assert_eq!(
            plan.launch.process.limits.memory_max_bytes,
            256 * 1024 * 1024
        );
        assert_eq!(plan.launch.process.limits.cpu_quota_percent, 100);
        assert_eq!(plan.launch.process.limits.tasks_max, 32);
        assert_eq!(plan.identity.environment_id, "environment-1");
        assert_eq!(plan.identity.runtime_incarnation_id, "incarnation-1");
        assert_eq!(
            plan.roots.pinned_input_set_digest,
            prepared.input_set_digest
        );
        assert_eq!(
            plan.roots.readable_root_set_digest,
            prepared.readable_root_set_digest
        );
        assert_eq!(
            plan.roots.writable_root_set_digest,
            prepared.writable_root_set_digest
        );
    }

    #[test]
    fn candidate_launch_refuses_an_inexact_cpu_limit_mapping() {
        let parent = tempfile::tempdir().unwrap();
        let environment = test_environment(
            EnvironmentLifetime::Attempt,
            EnvironmentSharingScope::AttemptPrivate,
            1_001,
        );
        let prepared = prepared(parent.path());
        assert!(matches!(
            prepare_candidate_launch_with_bubblewrap(
                request(&environment, &prepared),
                PathBuf::from("/usr/bin/bwrap")
            ),
            Err(ProviderError::UnsupportedCpuGranularity)
        ));
    }

    #[test]
    fn candidate_launch_refuses_limits_outside_the_process_scope_contract() {
        let parent = tempfile::tempdir().unwrap();
        let environment = test_environment(
            EnvironmentLifetime::Attempt,
            EnvironmentSharingScope::AttemptPrivate,
            100_010,
        );
        let prepared = prepared(parent.path());
        assert!(matches!(
            prepare_candidate_launch_with_bubblewrap(
                request(&environment, &prepared),
                PathBuf::from("/usr/bin/bwrap")
            ),
            Err(ProviderError::InvalidResourceLimits)
        ));
    }

    #[test]
    fn candidate_launch_refuses_shared_or_stale_environment_identity() {
        let parent = tempfile::tempdir().unwrap();
        let environment = test_environment(
            EnvironmentLifetime::TaskRetained,
            EnvironmentSharingScope::TaskShared,
            1_000,
        );
        let prepared = prepared(parent.path());
        assert!(matches!(
            prepare_candidate_launch_with_bubblewrap(
                request(&environment, &prepared),
                PathBuf::from("/usr/bin/bwrap")
            ),
            Err(ProviderError::AttemptPrivateEnvironmentRequired)
        ));

        let environment = test_environment(
            EnvironmentLifetime::Attempt,
            EnvironmentSharingScope::AttemptPrivate,
            1_000,
        );
        let mut request = request(&environment, &prepared);
        request.runtime_incarnation_id = "incarnation-2";
        assert!(matches!(
            prepare_candidate_launch_with_bubblewrap(request, PathBuf::from("/usr/bin/bwrap")),
            Err(ProviderError::EnvironmentIdentityMismatch)
        ));
    }

    #[test]
    fn candidate_launch_binds_the_staged_source_set_to_exact_environment_pins() {
        let parent = tempfile::tempdir().unwrap();
        let bytes = b"pinned source bytes";
        let digest = content_digest(bytes);
        let pin = PinnedSourceResource {
            resource_id: ResourceId::new("resource-1").unwrap(),
            revision_id: ResourceRevisionId::new("revision-1").unwrap(),
            content_digest: digest,
        };
        let environment = test_environment_with_sources(
            EnvironmentLifetime::Attempt,
            EnvironmentSharingScope::AttemptPrivate,
            1_000,
            vec![pin],
        );
        let prepared = prepared_with_input(parent.path(), bytes);
        let plan = prepare_candidate_launch_with_bubblewrap(
            request(&environment, &prepared),
            PathBuf::from("/usr/bin/bwrap"),
        )
        .unwrap();
        assert_eq!(
            plan.roots.pinned_input_set_digest,
            prepared.input_set_digest
        );

        let environment_with_other_digest = test_environment_with_sources(
            EnvironmentLifetime::Attempt,
            EnvironmentSharingScope::AttemptPrivate,
            1_000,
            vec![PinnedSourceResource {
                resource_id: ResourceId::new("resource-1").unwrap(),
                revision_id: ResourceRevisionId::new("revision-1").unwrap(),
                content_digest: content_digest(b"different source bytes"),
            }],
        );
        assert!(matches!(
            prepare_candidate_launch_with_bubblewrap(
                request(&environment_with_other_digest, &prepared),
                PathBuf::from("/usr/bin/bwrap")
            ),
            Err(ProviderError::PreparedInputsUnavailable)
        ));
    }

    #[derive(Default)]
    struct FakeCandidateScopeState {
        quiescence_failures: usize,
        quiescence_checks: usize,
        killed: bool,
    }

    struct FakeCandidateScope {
        state: Arc<Mutex<FakeCandidateScopeState>>,
        stdin: Option<Vec<u8>>,
        stdout: Option<Cursor<Vec<u8>>>,
        stderr: Option<Cursor<Vec<u8>>>,
        exit_success: bool,
    }

    impl CandidateProcessScope for FakeCandidateScope {
        type AgentStdin = Vec<u8>;
        type AgentStdout = Cursor<Vec<u8>>;
        type CandidateStderr = Cursor<Vec<u8>>;

        fn take_agent_stdio(
            &mut self,
        ) -> Result<(Self::AgentStdin, Self::AgentStdout, Self::CandidateStderr), ScopeError>
        {
            match (self.stdin.take(), self.stdout.take(), self.stderr.take()) {
                (Some(stdin), Some(stdout), Some(stderr)) => Ok((stdin, stdout, stderr)),
                _ => Err(ScopeError::Unsupported("fake stdio unavailable".to_owned())),
            }
        }

        fn wait_for_quiescence(&mut self, _timeout: Duration) -> Result<bool, ScopeError> {
            let mut state = self.state.lock().expect("fake scope state");
            state.quiescence_checks += 1;
            if state.quiescence_failures > 0 {
                state.quiescence_failures -= 1;
                return Err(ScopeError::QuiescenceTimeout);
            }
            Ok(self.exit_success)
        }

        fn kill_and_wait(&mut self, _timeout: Duration) -> Result<(), ScopeError> {
            self.state.lock().expect("fake scope state").killed = true;
            Ok(())
        }
    }

    fn fake_candidate_scope(
        encoded_frame: Vec<u8>,
        quiescence_failures: usize,
        exit_success: bool,
    ) -> (FakeCandidateScope, Arc<Mutex<FakeCandidateScopeState>>) {
        let state = Arc::new(Mutex::new(FakeCandidateScopeState {
            quiescence_failures,
            ..FakeCandidateScopeState::default()
        }));
        (
            FakeCandidateScope {
                state: Arc::clone(&state),
                stdin: Some(Vec::new()),
                stdout: Some(Cursor::new(b"native ACP stdout".to_vec())),
                stderr: Some(Cursor::new(encoded_frame)),
                exit_success,
            },
            state,
        )
    }

    fn fake_identity() -> IsolationIdentity {
        IsolationIdentity {
            environment_id: "environment-1".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            task_id: "task-1".to_owned(),
            runtime_id: "runtime-1".to_owned(),
            runtime_incarnation_id: "incarnation-1".to_owned(),
            normalized_policy_digest: "sha256:policy".to_owned(),
        }
    }

    fn fake_roots() -> PreparedRootDigests {
        PreparedRootDigests {
            pinned_input_set_digest: "sha256:inputs".to_owned(),
            readable_root_set_digest: "sha256:readable".to_owned(),
            writable_root_set_digest: "sha256:writable".to_owned(),
        }
    }

    fn candidate_frame(bytes: &[u8]) -> Vec<u8> {
        let mut frame = Vec::new();
        linux_process_scope::output_channel::write_candidate_frame(&mut frame, bytes).unwrap();
        frame
    }

    #[test]
    fn candidate_capture_withholds_bytes_until_quiescence_and_retries_the_same_scope() {
        let (scope, state) = fake_candidate_scope(candidate_frame(b"approved proposal"), 1, true);
        let mut session = CandidateCaptureSession::new(
            scope,
            fake_identity(),
            fake_roots(),
            "step-1".to_owned(),
            4096,
        )
        .unwrap();

        let exchange = session.exchange(|stdout, stdin| {
            let mut native_output = Vec::new();
            stdout.read_to_end(&mut native_output)?;
            stdin.write_all(b"native ACP request")?;
            Ok::<_, std::io::Error>(native_output)
        });
        assert_eq!(exchange.unwrap().unwrap(), b"native ACP stdout");

        let failure = match session.wait_for_candidate(Duration::from_secs(1)) {
            Ok(_) => panic!("candidate must not escape before quiescence is observed"),
            Err(failure) => failure,
        };
        assert!(matches!(failure.error, CandidateCaptureError::Scope(_)));
        assert_eq!(state.lock().unwrap().quiescence_checks, 1);

        let outcome = failure
            .session
            .wait_for_candidate(Duration::from_secs(1))
            .unwrap();
        let CandidateCaptureOutcome::Candidate(candidate) = outcome else {
            panic!("expected candidate frame");
        };
        assert_eq!(candidate.bytes, b"approved proposal");
        assert_eq!(candidate.identity.runtime_incarnation_id, "incarnation-1");
        assert_eq!(candidate.roots.pinned_input_set_digest, "sha256:inputs");
        assert_eq!(candidate.step_id, "step-1");
        assert_eq!(state.lock().unwrap().quiescence_checks, 2);
    }

    #[test]
    fn candidate_capture_discards_frames_after_failed_native_exchange_or_process_exit() {
        let (scope, _) = fake_candidate_scope(candidate_frame(b"must be discarded"), 0, true);
        let mut session = CandidateCaptureSession::new(
            scope,
            fake_identity(),
            fake_roots(),
            "step-1".to_owned(),
            4096,
        )
        .unwrap();
        assert!(matches!(
            session.exchange(|_, _| Err::<(), _>("native exchange failed")),
            Ok(Err("native exchange failed"))
        ));
        let failure = session
            .wait_for_candidate(Duration::from_secs(1))
            .expect_err("failed exchange cannot release candidate bytes");
        assert!(matches!(
            failure.error,
            CandidateCaptureError::AgentExchangeFailed
        ));
        failure
            .session
            .cancel_and_wait(Duration::from_secs(1))
            .expect("cancel settles fake scope");

        let (scope, _) = fake_candidate_scope(candidate_frame(b"nonzero exit"), 0, false);
        let mut session = CandidateCaptureSession::new(
            scope,
            fake_identity(),
            fake_roots(),
            "step-1".to_owned(),
            4096,
        )
        .unwrap();
        session
            .exchange(|_, _| Ok::<_, std::io::Error>(()))
            .unwrap()
            .unwrap();
        let failure = session
            .wait_for_candidate(Duration::from_secs(1))
            .expect_err("nonzero child exit cannot release candidate bytes");
        assert!(matches!(failure.error, CandidateCaptureError::AgentFailed));
        let retry = failure
            .session
            .wait_for_candidate(Duration::from_secs(1))
            .expect_err("retry after a nonzero child exit cannot release its candidate frame");
        assert!(matches!(retry.error, CandidateCaptureError::AgentFailed));
    }

    #[test]
    fn candidate_capture_cancel_closes_native_channels_and_discards_candidate() {
        let (scope, state) = fake_candidate_scope(candidate_frame(b"discard"), 0, true);
        let mut session = CandidateCaptureSession::new(
            scope,
            fake_identity(),
            fake_roots(),
            "step-1".to_owned(),
            4096,
        )
        .unwrap();
        session
            .exchange(|_, _| Ok::<_, std::io::Error>(()))
            .unwrap()
            .unwrap();
        session
            .cancel_and_wait(Duration::from_secs(1))
            .expect("cancel waits for scope cleanup");
        assert!(state.lock().unwrap().killed);
    }

    fn preparation_journal_test_intent() -> PreparationJournalIntent {
        let digest = |value: &[u8]| format!("sha256:{}", hex::encode(Sha256::digest(value)));
        PreparationJournalIntent {
            attempt_id: "attempt-journal-1".to_owned(),
            environment_id: "environment-journal-1".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            task_id: "task-1".to_owned(),
            step_id: "step-1".to_owned(),
            runtime_id: "runtime-1".to_owned(),
            runtime_incarnation_id: "incarnation-1".to_owned(),
            provider_scope_id: "0123456789abcdef0123456789abcdef".to_owned(),
            admission_idempotency_key: "admit-journal-1".to_owned(),
            request_digest: digest(b"request"),
            normalized_policy_digest: digest(b"policy"),
            pinned_input_set_digest: digest(b"inputs"),
            readable_root_set_digest: digest(b"readable"),
            writable_root_set_digest: digest(b"writable"),
        }
    }

    fn preparation_process_identity() -> ProcessScopeIdentity {
        ProcessScopeIdentity {
            leader_pid: 1234,
            leader_start_time_ticks: 5678,
            process_scope_digest: content_digest(b"held process scope"),
        }
    }

    struct FakeHeldScopeIdentitySource {
        unit_name: String,
        identity: Mutex<ProcessScopeIdentity>,
        last_rechecked: Mutex<Option<ProcessScopeIdentity>>,
    }

    impl FakeHeldScopeIdentitySource {
        fn new(unit_name: String, identity: ProcessScopeIdentity) -> Self {
            Self {
                unit_name,
                identity: Mutex::new(identity),
                last_rechecked: Mutex::new(None),
            }
        }
    }

    impl HeldScopeIdentitySource for FakeHeldScopeIdentitySource {
        fn unit_name(&self) -> &str {
            &self.unit_name
        }

        fn capture_process_scope_identity(&self) -> Result<ProcessScopeIdentity, ScopeError> {
            Ok(self.identity.lock().unwrap().clone())
        }

        fn recheck_process_scope_identity(
            &self,
            expected: &ProcessScopeIdentity,
        ) -> Result<(), ScopeError> {
            *self.last_rechecked.lock().unwrap() = Some(expected.clone());
            if &*self.identity.lock().unwrap() == expected {
                Ok(())
            } else {
                Err(ScopeError::Unsupported(
                    "fake held process identity changed".to_owned(),
                ))
            }
        }
    }

    #[test]
    fn journaled_held_scope_identity_is_persisted_and_rechecked_before_admission() {
        let temp = tempfile::tempdir().unwrap();
        let journal = RuntimeLocalPreparationJournal::open(temp.path(), "runtime-1").unwrap();
        let intent = preparation_journal_test_intent();
        journal.begin(intent.clone()).unwrap();
        let scope_identity = preparation_process_identity();
        let scope = FakeHeldScopeIdentitySource::new(
            format!("litecowork-attempt-{}.scope", intent.provider_scope_id),
            scope_identity.clone(),
        );

        let entry = record_held_scope_identity(&journal, &intent.attempt_id, &scope).unwrap();

        assert_eq!(entry.phase, PreparationJournalPhase::ScopeHeld);
        assert_eq!(
            entry.held_scope,
            Some(HeldProviderScopeIdentity {
                unit_name: scope.unit_name.clone(),
                leader_pid: scope_identity.leader_pid,
                leader_start_time_ticks: scope_identity.leader_start_time_ticks,
                process_scope_digest: scope_identity.process_scope_digest.clone(),
            })
        );
        recheck_journaled_held_scope_before_admission(&journal, &intent.attempt_id, &scope)
            .unwrap();
        assert_eq!(*scope.last_rechecked.lock().unwrap(), Some(scope_identity));
    }

    #[test]
    fn journaled_held_scope_recheck_refuses_changed_live_identity() {
        let temp = tempfile::tempdir().unwrap();
        let journal = RuntimeLocalPreparationJournal::open(temp.path(), "runtime-1").unwrap();
        let intent = preparation_journal_test_intent();
        journal.begin(intent.clone()).unwrap();
        let original_identity = preparation_process_identity();
        let scope = FakeHeldScopeIdentitySource::new(
            format!("litecowork-attempt-{}.scope", intent.provider_scope_id),
            original_identity,
        );
        record_held_scope_identity(&journal, &intent.attempt_id, &scope).unwrap();
        scope.identity.lock().unwrap().leader_start_time_ticks += 1;

        let result =
            recheck_journaled_held_scope_before_admission(&journal, &intent.attempt_id, &scope);

        assert!(matches!(
            result,
            Err(HeldScopeJournalError::Scope(ScopeError::Unsupported(_)))
        ));
    }

    #[test]
    fn journaled_held_scope_recheck_requires_scope_held_phase() {
        let temp = tempfile::tempdir().unwrap();
        let journal = RuntimeLocalPreparationJournal::open(temp.path(), "runtime-1").unwrap();
        let intent = preparation_journal_test_intent();
        journal.begin(intent.clone()).unwrap();
        let scope = FakeHeldScopeIdentitySource::new(
            format!("litecowork-attempt-{}.scope", intent.provider_scope_id),
            preparation_process_identity(),
        );

        let result =
            recheck_journaled_held_scope_before_admission(&journal, &intent.attempt_id, &scope);

        assert!(matches!(
            result,
            Err(HeldScopeJournalError::Journal(
                IsolationStoreError::JournalTransition(_)
            ))
        ));
        assert_eq!(*scope.last_rechecked.lock().unwrap(), None);
    }

    #[test]
    fn held_recheck_persists_attestation_and_marks_process_tree_observed() {
        use crate::environment_isolation::{
            HeldScopeObservation, evaluate_isolation_admission, IsolationAdmissionError,
            IsolationAdmissionRequest,
        };

        let temp = tempfile::tempdir().unwrap();
        let journal = RuntimeLocalPreparationJournal::open(temp.path(), "runtime-1").unwrap();
        let isolation_store =
            RuntimeLocalIsolationStore::open(temp.path(), "runtime-1", "incarnation-1").unwrap();
        let intent = preparation_journal_test_intent();
        journal.begin(intent.clone()).unwrap();
        let scope_identity = preparation_process_identity();
        let scope = FakeHeldScopeIdentitySource::new(
            format!("litecowork-attempt-{}.scope", intent.provider_scope_id),
            scope_identity,
        );
        record_held_scope_identity(&journal, &intent.attempt_id, &scope).unwrap();

        let identity = IsolationIdentity {
            environment_id: intent.environment_id.clone(),
            workspace_id: intent.workspace_id.clone(),
            task_id: intent.task_id.clone(),
            runtime_id: intent.runtime_id.clone(),
            runtime_incarnation_id: intent.runtime_incarnation_id.clone(),
            normalized_policy_digest: intent.normalized_policy_digest.clone(),
        };
        let prepared = PreparedRootDigests {
            pinned_input_set_digest: intent.pinned_input_set_digest.clone(),
            readable_root_set_digest: intent.readable_root_set_digest.clone(),
            writable_root_set_digest: intent.writable_root_set_digest.clone(),
        };
        let observation = HeldScopeObservation {
            operating_system: "linux".to_owned(),
            operating_system_build: "6.8.0-test".to_owned(),
            filesystem_roots_enforced: true,
            process_tree_identity_rechecked: false,
            network_namespace_denied: true,
            resource_limits_matched: true,
        };

        let attestation = persist_attestation_after_held_recheck(
            &journal,
            &isolation_store,
            &intent.attempt_id,
            &scope,
            &identity,
            &prepared,
            observation,
            1_000,
            60_000,
        )
        .expect("persist after recheck");

        assert!(attestation.process_tree_enforcement.is_enforced());
        assert_eq!(
            isolation_store
                .load(&intent.environment_id)
                .expect("load"),
            Some(attestation.clone())
        );
        assert_eq!(
            evaluate_isolation_admission(
                Some(&attestation),
                &IsolationAdmissionRequest {
                    environment_id: attestation.environment_id.clone(),
                    workspace_id: attestation.workspace_id.clone(),
                    task_id: attestation.task_id.clone(),
                    runtime_id: attestation.runtime_id.clone(),
                    runtime_incarnation_id: attestation.runtime_incarnation_id.clone(),
                    normalized_policy_digest: attestation.normalized_policy_digest.clone(),
                    pinned_input_set_digest: attestation.pinned_input_set_digest.clone(),
                    readable_root_set_digest: attestation.readable_root_set_digest.clone(),
                    writable_root_set_digest: attestation.writable_root_set_digest.clone(),
                    now_ms: 2_000,
                }
            ),
            Ok(())
        );

        let incomplete = HeldScopeObservation {
            operating_system: "linux".to_owned(),
            operating_system_build: "6.8.0-test".to_owned(),
            filesystem_roots_enforced: true,
            process_tree_identity_rechecked: false,
            network_namespace_denied: false,
            resource_limits_matched: false,
        };
        let refused = persist_attestation_after_held_recheck(
            &journal,
            &isolation_store,
            &intent.attempt_id,
            &scope,
            &identity,
            &prepared,
            incomplete,
            2_000,
            60_000,
        )
        .expect("incomplete observation may still persist");
        assert_eq!(
            evaluate_isolation_admission(
                Some(&refused),
                &IsolationAdmissionRequest {
                    environment_id: refused.environment_id.clone(),
                    workspace_id: refused.workspace_id.clone(),
                    task_id: refused.task_id.clone(),
                    runtime_id: refused.runtime_id.clone(),
                    runtime_incarnation_id: refused.runtime_incarnation_id.clone(),
                    normalized_policy_digest: refused.normalized_policy_digest.clone(),
                    pinned_input_set_digest: refused.pinned_input_set_digest.clone(),
                    readable_root_set_digest: refused.readable_root_set_digest.clone(),
                    writable_root_set_digest: refused.writable_root_set_digest.clone(),
                    now_ms: 3_000,
                }
            ),
            Err(IsolationAdmissionError::NetworkEnforcementMissing)
        );
    }

    #[test]
    fn held_recheck_attestation_is_visible_to_attempt_admission_lookup() {
        use crate::environment_isolation::HeldScopeObservation;

        let temp = tempfile::tempdir().unwrap();
        let journal = RuntimeLocalPreparationJournal::open(temp.path(), "runtime-1").unwrap();
        let isolation_store =
            RuntimeLocalIsolationStore::open(temp.path(), "runtime-1", "incarnation-1").unwrap();
        let intent = preparation_journal_test_intent();
        journal.begin(intent.clone()).unwrap();
        let scope_identity = preparation_process_identity();
        let scope = FakeHeldScopeIdentitySource::new(
            format!("litecowork-attempt-{}.scope", intent.provider_scope_id),
            scope_identity,
        );
        record_held_scope_identity(&journal, &intent.attempt_id, &scope).unwrap();

        let identity = IsolationIdentity {
            environment_id: intent.environment_id.clone(),
            workspace_id: intent.workspace_id.clone(),
            task_id: intent.task_id.clone(),
            runtime_id: intent.runtime_id.clone(),
            runtime_incarnation_id: intent.runtime_incarnation_id.clone(),
            normalized_policy_digest: intent.normalized_policy_digest.clone(),
        };
        let prepared = PreparedRootDigests {
            pinned_input_set_digest: intent.pinned_input_set_digest.clone(),
            readable_root_set_digest: intent.readable_root_set_digest.clone(),
            writable_root_set_digest: intent.writable_root_set_digest.clone(),
        };
        let observation = HeldScopeObservation {
            operating_system: "linux".to_owned(),
            operating_system_build: "6.8.0-test".to_owned(),
            filesystem_roots_enforced: true,
            process_tree_identity_rechecked: false,
            network_namespace_denied: true,
            resource_limits_matched: true,
        };
        let attestation = persist_attestation_after_held_recheck(
            &journal,
            &isolation_store,
            &intent.attempt_id,
            &scope,
            &identity,
            &prepared,
            observation,
            1_000,
            60_000,
        )
        .expect("persist after recheck");
        let found = isolation_store
            .find_current_for_task(&intent.workspace_id, &intent.task_id, 2_000)
            .expect("lookup");
        assert_eq!(found, Some(attestation));
    }

    #[test]
    fn held_scope_prerequisite_status_is_ready_or_unavailable_without_panic() {
        match held_scope_prerequisite_status() {
            HeldScopePrerequisiteStatus::Ready {
                commands,
                bubblewrap,
            } => {
                assert!(commands.scope_gate.is_file());
                assert!(commands.systemd_run.is_file());
                assert!(commands.systemctl.is_file());
                assert!(commands.env.is_file());
                assert!(bubblewrap.is_file());
                eprintln!("HELD_SCOPE_STATUS=Ready bubblewrap={}", bubblewrap.display());
            }
            HeldScopePrerequisiteStatus::Unavailable(reason) => {
                eprintln!("HELD_SCOPE_STATUS=Unavailable reason={reason}");
                assert!(!reason.is_empty());
            }
        }
    }

    #[test]
    fn plan_attempt_private_held_launch_builds_candidate_plan_without_sqlite() {
        let parent = tempfile::tempdir().unwrap();
        let request = AttemptHeldLaunchPlanRequest {
            workspace_id: "workspace-1".into(),
            task_id: "task-1".into(),
            attempt_id: "attempt-1".into(),
            environment_id: "environment-1".into(),
            runtime_id: "runtime-1".into(),
            runtime_incarnation_id: "incarnation-1".into(),
            step_id: "step-1".into(),
            staging_parent: parent.path().to_path_buf(),
            bubblewrap: PathBuf::from("/usr/bin/bwrap"),
            executable: PathBuf::from("/usr/bin/true"),
            args: Vec::new(),
            runtime_mounts: vec![ReadOnlyRuntimeMount {
                source: PathBuf::from("/usr"),
                target: PathBuf::from("/usr"),
            }],
            candidate_limit_bytes: 4_096,
        };
        let (environment, prepared, plan) =
            plan_attempt_private_held_launch(request).expect("plan");
        assert_eq!(
            environment.config().sharing_scope,
            EnvironmentSharingScope::AttemptPrivate
        );
        assert_eq!(prepared.status, PreparationStatus::PreparedOnly);
        assert_eq!(plan.identity.environment_id, "environment-1");
        assert_eq!(plan.step_id, "step-1");
        assert_eq!(
            plan.launch.candidate_capture,
            Some(CandidateCaptureSpec {
                max_bytes: 4_096,
                start_after_admission: false,
            })
        );
    }

    #[test]
    fn attest_held_candidate_launch_persists_attestation_for_admit_lookup() {
        let parent = tempfile::tempdir().unwrap();
        let request = AttemptHeldLaunchPlanRequest {
            workspace_id: "workspace-1".into(),
            task_id: "task-1".into(),
            attempt_id: "attempt-1".into(),
            environment_id: "environment-1".into(),
            runtime_id: "runtime-1".into(),
            runtime_incarnation_id: "incarnation-1".into(),
            step_id: "step-1".into(),
            staging_parent: parent.path().to_path_buf(),
            bubblewrap: PathBuf::from("/usr/bin/bwrap"),
            executable: PathBuf::from("/usr/bin/true"),
            args: Vec::new(),
            runtime_mounts: vec![ReadOnlyRuntimeMount {
                source: PathBuf::from("/usr"),
                target: PathBuf::from("/usr"),
            }],
            candidate_limit_bytes: 4_096,
        };
        let (_environment, _prepared, plan) =
            plan_attempt_private_held_launch(request).expect("plan");
        let journal = RuntimeLocalPreparationJournal::open(parent.path(), "runtime-1").unwrap();
        let isolation_store =
            RuntimeLocalIsolationStore::open(parent.path(), "runtime-1", "incarnation-1").unwrap();
        let intent = PreparationJournalIntent {
            attempt_id: "attempt-1".to_owned(),
            environment_id: plan.identity.environment_id.clone(),
            workspace_id: plan.identity.workspace_id.clone(),
            task_id: plan.identity.task_id.clone(),
            step_id: plan.step_id.clone(),
            runtime_id: plan.identity.runtime_id.clone(),
            runtime_incarnation_id: plan.identity.runtime_incarnation_id.clone(),
            provider_scope_id: provider_scope_id_from_launch(&plan),
            admission_idempotency_key: "admit-1".to_owned(),
            request_digest: format!("sha256:{}", hex::encode(Sha256::digest(b"request"))),
            normalized_policy_digest: plan.identity.normalized_policy_digest.clone(),
            pinned_input_set_digest: plan.roots.pinned_input_set_digest.clone(),
            readable_root_set_digest: plan.roots.readable_root_set_digest.clone(),
            writable_root_set_digest: plan.roots.writable_root_set_digest.clone(),
        };
        journal.begin(intent).unwrap();
        let scope = FakeHeldScopeIdentitySource::new(
            format!(
                "litecowork-attempt-{}.scope",
                provider_scope_id_from_launch(&plan)
            ),
            preparation_process_identity(),
        );
        let attestation = attest_held_candidate_launch(
            &journal,
            &isolation_store,
            &scope,
            &plan,
            "attempt-1",
            true,
            1_000,
            60_000,
        )
        .expect("attest");
        assert_eq!(attestation.environment_id, "environment-1");
        assert!(attestation.filesystem_enforcement.is_enforced());
        assert!(attestation.process_tree_enforcement.is_enforced());
        assert!(attestation.resource_limit_enforcement.is_enforced());
        assert!(!attestation.network_enforcement.is_enforced());
        let found = isolation_store
            .find_current_for_task("workspace-1", "task-1", 1_000)
            .expect("lookup")
            .expect("attestation present");
        assert_eq!(found, attestation);
    }

    /// Bubblewrap's outer supervisor stays in the host netns; the guest child holds the
    /// distinct ns. Observing only the launcher PID would false-negative as UNKNOWN.
    #[cfg(target_os = "linux")]
    #[test]
    fn observe_network_namespace_denied_sees_bubblewrap_guest_descendant() {
        use std::process::{Command, Stdio};
        use std::thread;
        use std::time::{Duration, Instant};

        let uid = rustix::process::getuid().as_raw().to_string();
        let gid = rustix::process::getgid().as_raw().to_string();
        let mut child = Command::new("/usr/bin/bwrap")
            .args([
                "--unshare-user",
                "--uid",
                &uid,
                "--gid",
                &gid,
                "--unshare-pid",
                "--unshare-net",
                "--as-pid-1",
                "--die-with-parent",
                "--proc",
                "/proc",
                "--dev",
                "/dev",
                "--tmpfs",
                "/tmp",
                "--ro-bind",
                "/usr/bin",
                "/usr/bin",
                "--ro-bind",
                "/usr/lib",
                "/usr/lib",
                "--ro-bind",
                "/lib",
                "/lib",
                "--ro-bind",
                "/lib64",
                "/lib64",
                "--symlink",
                "/usr/bin",
                "/bin",
                "--",
                "/usr/bin/sleep",
                "20",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn bubblewrap");
        let leader = child.id();
        let host = std::fs::read_link("/proc/self/ns/net").expect("host netns");
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut denied = false;
        let mut leader_matched_host = false;
        while Instant::now() < deadline {
            if let Ok(leader_ns) = std::fs::read_link(format!("/proc/{leader}/ns/net")) {
                if leader_ns == host {
                    leader_matched_host = true;
                }
            }
            if observe_network_namespace_denied(leader) {
                denied = true;
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
        assert!(
            denied,
            "guest netns under Bubblewrap leader {leader} must be observable as denied"
        );
        assert!(
            leader_matched_host,
            "regression guard: outer Bubblewrap leader {leader} stayed in host netns"
        );
    }
}
