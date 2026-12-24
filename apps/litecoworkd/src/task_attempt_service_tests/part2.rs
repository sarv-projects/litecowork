#[test]
fn task_attempt_service_session_bound_admit_allows_private_environment_id() {
    use crate::environment_isolation::{
        IsolationIdentity, PreparedRootDigests, ProviderIsolationFacts, build_attestation,
    };
    use domain_environment::environment::EnforcementStatus;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct ReachStore(Arc<AtomicBool>);
    impl StepAttemptStore for ReachStore {
        fn admit_step_attempt(
            &self,
            _command: AdmitStepAttempt,
        ) -> Result<CommittedStepAttempt, StoreError> {
            self.0.store(true, Ordering::SeqCst);
            Err(StoreError::Invalid("session-bound gate passed".to_owned()))
        }
    }

    let policy = format!("sha256:{}", "b".repeat(64));
    let pinned = format!("sha256:{}", "c".repeat(64));
    let readable = format!("sha256:{}", "d".repeat(64));
    let writable = format!("sha256:{}", "e".repeat(64));
    let attestation = build_attestation(
        &IsolationIdentity {
            environment_id: "task-shared-environment".to_owned(),
            workspace_id: "workspace".to_owned(),
            task_id: "task".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            normalized_policy_digest: policy.clone(),
        },
        &PreparedRootDigests {
            pinned_input_set_digest: pinned.clone(),
            readable_root_set_digest: readable.clone(),
            writable_root_set_digest: writable.clone(),
        },
        ProviderIsolationFacts {
            provider_kind: "local-bubblewrap".to_owned(),
            provider_version: "1".to_owned(),
            operating_system: "linux".to_owned(),
            operating_system_build: "6.8.0".to_owned(),
            filesystem_enforcement: EnforcementStatus::Enforced,
            process_tree_enforcement: EnforcementStatus::Enforced,
            network_enforcement: EnforcementStatus::Enforced,
            resource_limit_enforcement: EnforcementStatus::Enforced,
        },
        1_700_000_000_000,
        60_000,
    )
    .expect("attestation");
    let request = IsolationAdmissionRequest {
        environment_id: "task-shared-environment".to_owned(),
        workspace_id: "workspace".to_owned(),
        task_id: "task".to_owned(),
        runtime_id: "runtime".to_owned(),
        runtime_incarnation_id: "incarnation".to_owned(),
        normalized_policy_digest: policy,
        pinned_input_set_digest: pinned,
        readable_root_set_digest: readable,
        writable_root_set_digest: writable,
        now_ms: 1_700_000_030_000,
    };
    let mut command = sample_admit_command("workspace");
    command.environment_id = "attempt-private-environment".to_owned();
    command.agent_session_id = Some("session-1".to_owned());
    command.endpoint_id = Some("endpoint-1".to_owned());
    let reached = Arc::new(AtomicBool::new(false));
    let result = admit_step_attempt_with_isolation(
        ReachStore(Arc::clone(&reached)),
        Some(&attestation),
        &request,
        command,
    );
    assert!(
        matches!(result, Err(TaskAttemptError::Storage(detail)) if detail.contains("session-bound gate passed"))
    );
    assert!(reached.load(Ordering::SeqCst));

    let mut legacy = sample_admit_command("workspace");
    legacy.environment_id = "attempt-private-environment".to_owned();
    let legacy_result =
        admit_step_attempt_with_isolation(ReachStore(Arc::new(AtomicBool::new(false))), Some(&attestation), &request, legacy);
    assert!(matches!(
        legacy_result,
        Err(TaskAttemptError::Isolation(
            IsolationAdmissionError::EnvironmentMismatch
        ))
    ));
}

#[cfg(target_os = "linux")]
#[test]
fn task_attempt_service_applies_replace_only_after_started_dispatch() {
    use local_environment_staging::WorkspaceRootHandle;
    use rustix::fs::{Mode, OFlags, open};
    use sha2::{Digest, Sha256};
    use std::fs;

    let workspace = tempfile::tempdir().expect("workspace");
    fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
    let open_confined = |effect_id: &str| {
        let handle = open(
            workspace.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .expect("open root");
        let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
            .expect("verified root");
        WorkspaceConfinedPath::new(root, "answer.txt", effect_id).expect("confined")
    };
    let confined = open_confined("effect-1");
    let receipt = CommittedCapabilityDispatch {
        invocation_id: "inv-1".to_owned(),
        invocation_version: 2,
        effect_id: "effect-1".to_owned(),
        effect_version: 2,
        effect_state: "STARTED".to_owned(),
        dispatch_ordinal: 1,
        approval_use_id: "approval-use-1".to_owned(),
        approval_id: "approval-1".to_owned(),
        events: Vec::new(),
        replayed: false,
    };
    let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
    let content = BoundedBlob::new(b"approved replacement".to_vec()).expect("blob");
    assert_eq!(
        apply_approved_file_replacement(
            &receipt,
            &confined,
            "effect-OTHER",
            &base,
            &content,
        ),
        Err(TaskAttemptError::EffectIdMismatch)
    );
    let outcome =
        apply_approved_file_replacement(&receipt, &confined, "effect-1", &base, &content)
            .expect("replace");
    assert_eq!(outcome.bytes_written, b"approved replacement".len() as u32);
    assert_eq!(
        fs::read(workspace.path().join("answer.txt")).expect("read"),
        b"approved replacement"
    );
    let confined_again = open_confined("effect-1");
    assert_eq!(
        apply_approved_file_replacement(
            &CommittedCapabilityDispatch {
                effect_state: "SUCCEEDED".to_owned(),
                ..receipt
            },
            &confined_again,
            "effect-1",
            &base,
            &content,
        ),
        Err(TaskAttemptError::DispatchNotCommitted)
    );
}

fn sample_dispatch_ids() -> FileWriteDispatchCommitIds {
    FileWriteDispatchCommitIds {
        request_id: "request-dispatch-1".to_owned(),
        runtime_id: "runtime-1".to_owned(),
        runtime_incarnation_id: "inc-1".to_owned(),
        invocation_id: "inv-1".to_owned(),
        expected_invocation_version: 1,
        effect_id: "effect-1".to_owned(),
        expected_effect_version: 1,
        approval_id: "approval-1".to_owned(),
        approval_use_id: "approval-use-1".to_owned(),
        capability_grant_id: "grant-1".to_owned(),
        activation_id: "activation-1".to_owned(),
        correlation_id: "corr-1".to_owned(),
        recorded_at: "2026-11-29T00:00:00Z".to_owned(),
        invocation_event_id: "event-inv-1".to_owned(),
        effect_event_id: "event-effect-1".to_owned(),
        approval_use_event_id: "event-approval-use-1".to_owned(),
    }
}

fn sample_trust_policy() -> FileWriteTrustPolicyBinding {
    FileWriteTrustPolicyBinding {
        decision: "REQUIRE_APPROVAL".to_owned(),
        reason_code: "ApprovalRequired".to_owned(),
        policy_id: "litecowork.standard".to_owned(),
        policy_revision: 1,
        policy_content_digest: sample_digest("policy"),
        request_digest: sample_digest("request"),
    }
}

fn sample_dispatch_commit(request: &FileProposalRequest) -> AdmitCapabilityDispatchCommit {
    let target = propose_file_replacement_target(request).expect("target");
    build_file_write_dispatch_commit(
        &request.workspace_id,
        "task-1",
        &request.admitted_attempt_id,
        &target,
        &sample_trust_policy(),
        &sample_dispatch_ids(),
    )
    .expect("dispatch commit")
}

fn sample_file_write_effect(request: &FileProposalRequest) -> EffectRecord {
    use domain_effects::{EffectState, ExecutionMethod};
    let target = propose_file_replacement_target(request).expect("target");
    EffectRecord {
        effect_id: "effect-1".to_owned(),
        task_id: "task-1".to_owned(),
        attempt_id: request.admitted_attempt_id.clone(),
        capability_ref: Some(core_file_replace_capability_ref()),
        operation: CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
        target,
        idempotency_key: Some("file-write-1".to_owned()),
        state: EffectState::Proposed,
        request_digest: sample_digest("request"),
        capability_invocation_id: "inv-1".to_owned(),
        execution_method: ExecutionMethod::DeterministicLocal,
        dispatch_ordinal: 0,
        result_ref: None,
        observed_state: None,
        verification_ref: None,
        created_at: "2026-11-29T00:00:00Z".to_owned(),
        updated_at: "2026-11-29T00:00:00Z".to_owned(),
        version: 1,
    }
}

fn sample_propose_commit(request: &FileProposalRequest) -> ProposeEffectCommit {
    build_file_write_propose_effect_commit(
        &request.workspace_id,
        sample_file_write_effect(request),
        &FileWriteProposeEffectIds {
            request_id: "request-propose-1".to_owned(),
            runtime_id: "runtime-1".to_owned(),
            runtime_incarnation_id: "inc-1".to_owned(),
            fence: EffectFenceBinding {
                lease_id: "lease-1".to_owned(),
                epoch: 1,
                fencing_token_digest: sample_digest("fence"),
            },
            event_id: "event-propose-1".to_owned(),
            correlation_id: "corr-1".to_owned(),
            recorded_at: "2026-11-29T00:00:00Z".to_owned(),
            hlc_timestamp: "2026-11-29T00:00:00Z#0@runtime-1".to_owned(),
        },
    )
    .expect("propose commit")
}

fn sample_propose_ids() -> FileWriteProposeEffectIds {
    FileWriteProposeEffectIds {
        request_id: "request-propose-1".to_owned(),
        runtime_id: "runtime-1".to_owned(),
        runtime_incarnation_id: "inc-1".to_owned(),
        fence: EffectFenceBinding {
            lease_id: "lease-1".to_owned(),
            epoch: 1,
            fencing_token_digest: sample_digest("fence"),
        },
        event_id: "event-propose-1".to_owned(),
        correlation_id: "corr-1".to_owned(),
        recorded_at: "2026-11-29T00:00:00Z".to_owned(),
        hlc_timestamp: "2026-11-29T00:00:00Z#0@runtime-1".to_owned(),
    }
}

#[test]
fn build_mediated_file_write_candidate_digests_binds_closed_target_and_scope() {
    let request = sample_request();
    let digests = build_mediated_file_write_candidate_digests(
        &request,
        "task-1",
        &sample_trust_policy(),
        &sample_propose_ids(),
        &sample_dispatch_ids(),
    )
    .expect("digests");
    assert_eq!(
        digests.effect_target.get("kind").and_then(Value::as_str),
        Some("FILE_REPLACEMENT")
    );
    assert_eq!(
        digests.effect_target.get("content_digest").and_then(Value::as_str),
        Some(
            crate::task_file_proposal::digest_candidate_bytes(b"safe content")
                .expect("content digest")
                .as_str()
        )
    );
    assert_eq!(digests.effect_id, "effect-1");
    assert_eq!(
        digests.scope_digest,
        file_write_attempt_scope_digest(
            &request.workspace_id,
            "task-1",
            &request.admitted_attempt_id
        )
        .expect("scope")
    );
    assert_eq!(digests.propose.effect.effect_id, "effect-1");
    assert_eq!(digests.admit.effect_id, "effect-1");
    assert_eq!(digests.admit.invocation_id, "inv-1");
    assert_eq!(digests.content.as_bytes(), b"safe content");
}

#[test]
fn build_mediated_file_write_candidate_digests_refuses_empty_candidate() {
    let mut request = sample_request();
    request.capture.bytes.clear();
    let result = build_mediated_file_write_candidate_digests(
        &request,
        "task-1",
        &sample_trust_policy(),
        &sample_propose_ids(),
        &sample_dispatch_ids(),
    );
    assert!(
        matches!(result, Err(TaskAttemptError::Proposal(_))),
        "empty candidate must refuse before propose/admit; got {result:?}"
    );
}

#[test]
fn require_quiescence_before_candidate_refuses_missing_observation() {
    assert_eq!(
        require_quiescence_before_candidate(
            None,
            "environment-1",
            "runtime-1",
            "inc-1",
            "sha256:exec",
            "sha256:scope",
            1_700_000_000_000,
        ),
        Err(TaskAttemptError::Quiescence(
            QuiescenceAdmissionError::ObservationMissing
        ))
    );
}

#[test]
fn require_quiescence_before_candidate_accepts_quiescent_observation() {
    let observation = QuiescenceObservation {
        environment_id: "environment-1".to_owned(),
        runtime_id: "runtime-1".to_owned(),
        runtime_incarnation_id: "inc-1".to_owned(),
        execution_identity_digest: "sha256:exec".to_owned(),
        process_scope_digest: "sha256:scope".to_owned(),
        result: crate::environment_isolation::QuiescenceResult::Quiescent,
        observed_at_ms: 1_700_000_000_000,
    };
    require_quiescence_before_candidate(
        Some(&observation),
        "environment-1",
        "runtime-1",
        "inc-1",
        "sha256:exec",
        "sha256:scope",
        1_700_000_000_100,
    )
    .expect("quiescent");
}

#[cfg(target_os = "linux")]
#[test]
fn execute_approved_file_write_dispatch_refuses_filesystem_when_dispatch_fails() {
    use local_environment_staging::WorkspaceRootHandle;
    use rustix::fs::{Mode, OFlags, open};
    use sha2::{Digest, Sha256};

    struct FailingDispatchStore;
    impl CapabilityDispatchStore for FailingDispatchStore {
        fn admit_capability_dispatch(
            &self,
            _commit: AdmitCapabilityDispatchCommit,
        ) -> Result<CommittedCapabilityDispatch, StoreError> {
            Err(StoreError::Invalid(
                "dispatch admission refused for failure injection".to_owned(),
            ))
        }

        fn create_effect_free_capability_invocation(
            &self,
            _commit: storage_core::CreateEffectFreeCapabilityInvocationCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }

        fn create_attempt_capability_invocation(
            &self,
            _commit: storage_core::CreateAttemptCapabilityInvocationCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }

        fn ensure_core_builtin_attempt_activation(
            &self,
            _commit: storage_core::EnsureCoreBuiltinAttemptActivationCommit,
        ) -> Result<CommittedCapabilityActivation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }

        fn admit_effect_free_invocation_dispatch(
            &self,
            _commit: AdmitEffectFreeInvocationDispatchCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
    }

    let workspace = tempfile::tempdir().expect("workspace");
    std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
    let handle = open(
        workspace.path(),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .expect("open root");
    let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
        .expect("verified root");
    let confined =
        WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");
    let request = sample_request();
    let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
    let content = BoundedBlob::new(b"should-not-write".to_vec()).expect("blob");
    let result = execute_approved_file_write_dispatch(
        &FailingDispatchStore,
        sample_dispatch_commit(&request),
        &confined,
        &base,
        &content,
    );
    assert!(matches!(result, Err(TaskAttemptError::Storage(_))));
    assert_eq!(
        std::fs::read(workspace.path().join("answer.txt")).expect("read"),
        b"before"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn execute_approved_file_write_dispatch_replaces_only_after_started_receipt() {
    use local_environment_staging::WorkspaceRootHandle;
    use rustix::fs::{Mode, OFlags, open};
    use sha2::{Digest, Sha256};

    let workspace = tempfile::tempdir().expect("workspace");
    std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
    let handle = open(
        workspace.path(),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .expect("open root");
    let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
        .expect("verified root");
    let confined =
        WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");
    let request = sample_request();
    let store = RecordingDispatchStore {
        last: Mutex::new(None),
    };
    let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
    let content = BoundedBlob::new(b"approved replacement".to_vec()).expect("blob");
    let (receipt, outcome) = execute_approved_file_write_dispatch(
        &store,
        sample_dispatch_commit(&request),
        &confined,
        &base,
        &content,
    )
    .expect("dispatch+replace");
    assert_eq!(receipt.effect_state, "STARTED");
    assert_eq!(outcome.bytes_written, b"approved replacement".len() as u32);
    assert!(store.last.lock().expect("lock").is_some());
    assert_eq!(
        std::fs::read(workspace.path().join("answer.txt")).expect("read"),
        b"approved replacement"
    );
}

#[test]
fn build_file_write_dispatch_commit_binds_trust_digests_to_closed_target() {
    let request = sample_request();
    let target = propose_file_replacement_target(&request).expect("target");
    let commit = build_file_write_dispatch_commit(
        &request.workspace_id,
        "task-1",
        &request.admitted_attempt_id,
        &target,
        &sample_trust_policy(),
        &sample_dispatch_ids(),
    )
    .expect("commit");
    let capability_ref = core_file_replace_capability_ref();
    let expected_action =
        file_write_trust_action_digest(&capability_ref, &target, "effect-1").expect("action");
    let expected_scope = file_write_attempt_scope_digest(
        &request.workspace_id,
        "task-1",
        &request.admitted_attempt_id,
    )
    .expect("scope");
    assert_eq!(commit.trust_decision.decision, "REQUIRE_APPROVAL");
    assert_eq!(commit.trust_decision.action_digest, expected_action);
    assert_eq!(commit.trust_decision.scope_digest, expected_scope);
    assert_eq!(commit.trust_decision.effect_id, "effect-1");
    assert_eq!(commit.approval_id, "approval-1");
    assert_eq!(
        commit.trust_decision.capability_grant_id,
        "grant-1"
    );
    assert!(
        build_file_write_dispatch_commit(
            &request.workspace_id,
            "task-1",
            &request.admitted_attempt_id,
            &json!({"kind": "OTHER"}),
            &sample_trust_policy(),
            &sample_dispatch_ids(),
        )
        .is_err()
    );
}

#[test]
fn build_file_write_propose_effect_commit_requires_file_replacement_target() {
    let request = sample_request();
    let propose = sample_propose_commit(&request);
    assert_eq!(propose.effect.effect_id, "effect-1");
    assert_eq!(
        propose.effect.target.get("kind").and_then(Value::as_str),
        Some("FILE_REPLACEMENT")
    );
    let mut bad = sample_file_write_effect(&request);
    bad.target = json!({"kind": "OTHER"});
    assert!(
        build_file_write_propose_effect_commit(
            &request.workspace_id,
            bad,
            &FileWriteProposeEffectIds {
                request_id: "request-propose-1".to_owned(),
                runtime_id: "runtime-1".to_owned(),
                runtime_incarnation_id: "inc-1".to_owned(),
                fence: EffectFenceBinding {
                    lease_id: "lease-1".to_owned(),
                    epoch: 1,
                    fencing_token_digest: sample_digest("fence"),
                },
                event_id: "event-propose-1".to_owned(),
                correlation_id: "corr-1".to_owned(),
                recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                hlc_timestamp: "2026-11-29T00:00:00Z#0@runtime-1".to_owned(),
            },
        )
        .is_err()
    );
}

fn sample_approved_file_write_approval(
    request: &FileProposalRequest,
) -> (ApprovalRecord, Value, String) {
    let target = propose_file_replacement_target(request).expect("target");
    let capability_ref = core_file_replace_capability_ref();
    let scope_digest = file_write_attempt_scope_digest(
        &request.workspace_id,
        "task-1",
        &request.admitted_attempt_id,
    )
    .expect("scope");
    let target_ref =
        file_write_approval_target_ref(&capability_ref, &target, "effect-1").expect("target_ref");
    let action_digest = file_write_approval_action_digest(
        "task-1",
        &request.admitted_attempt_id,
        &target_ref,
        &scope_digest,
    )
    .expect("action");
    let approval = ApprovalRecord {
        approval_id: "approval-1".to_owned(),
        task_id: "task-1".to_owned(),
        requested_by_attempt: Some(request.admitted_attempt_id.clone()),
        kind: CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
        action_summary: "Approve operation workspace.file.replace".to_owned(),
        target_ref,
        scope_digest: scope_digest.clone(),
        action_digest,
        risk: "SENSITIVE".to_owned(),
        required_assurance: "APPROVE_SENSITIVE".to_owned(),
        status: "APPROVED".to_owned(),
        requested_at: "2026-11-29T00:00:00Z".to_owned(),
        expires_at: Some("2099-01-01T00:00:00Z".to_owned()),
        resolved_by: None,
        resolved_at: Some("2026-11-29T00:01:00Z".to_owned()),
        version: 2,
    };
    (approval, target, scope_digest)
}

#[test]
fn require_approved_file_write_approval_accepts_exact_binding() {
    let request = sample_request();
    let (approval, target, scope_digest) = sample_approved_file_write_approval(&request);
    let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
    require_approved_file_write_approval(
        &approval,
        "task-1",
        &request.admitted_attempt_id,
        &target,
        &scope_digest,
        now,
    )
    .expect("approved");
}

#[test]
fn require_approved_file_write_approval_refuses_pending_expired_and_mismatched() {
    let request = sample_request();
    let (mut approval, target, scope_digest) = sample_approved_file_write_approval(&request);
    let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");

    approval.status = "PENDING".to_owned();
    assert_eq!(
        require_approved_file_write_approval(
            &approval,
            "task-1",
            &request.admitted_attempt_id,
            &target,
            &scope_digest,
            now,
        ),
        Err(TaskAttemptError::FileWriteApproval(
            FileWriteApprovalError::NotApproved
        ))
    );

    approval.status = "APPROVED".to_owned();
    approval.expires_at = Some("2026-11-29T00:01:00Z".to_owned());
    assert_eq!(
        require_approved_file_write_approval(
            &approval,
            "task-1",
            &request.admitted_attempt_id,
            &target,
            &scope_digest,
            now,
        ),
        Err(TaskAttemptError::FileWriteApproval(
            FileWriteApprovalError::Expired
        ))
    );

    approval.expires_at = Some("2099-01-01T00:00:00Z".to_owned());
    approval.action_digest = sample_digest("wrong-action");
    assert_eq!(
        require_approved_file_write_approval(
            &approval,
            "task-1",
            &request.admitted_attempt_id,
            &target,
            &scope_digest,
            now,
        ),
        Err(TaskAttemptError::FileWriteApproval(
            FileWriteApprovalError::BindingMismatch
        ))
    );
}

#[test]
fn load_approved_file_write_approval_refuses_missing_row() {
    use storage_core::{
        ApprovalPage, ApprovalPageRequest, CommittedApproval, RequestApprovalCommit,
        ResolveApprovalCommit,
    };

    struct EmptyApprovalStore;
    impl ApprovalStore for EmptyApprovalStore {
        fn request_approval(
            &self,
            _command: RequestApprovalCommit,
        ) -> Result<CommittedApproval, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn get_approval(
            &self,
            _owner_principal_id: &str,
            _workspace_id: &str,
            _approval_id: &str,
        ) -> Result<Option<ApprovalRecord>, StoreError> {
            Ok(None)
        }
        fn list_approvals_page(
            &self,
            _owner_principal_id: &str,
            _request: ApprovalPageRequest,
        ) -> Result<ApprovalPage, StoreError> {
            Ok(ApprovalPage {
                items: Vec::new(),
                next_cursor: None,
            })
        }
        fn resolve_approval(
            &self,
            _command: ResolveApprovalCommit,
        ) -> Result<CommittedApproval, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
    }

    let request = sample_request();
    let (_approval, target, scope_digest) = sample_approved_file_write_approval(&request);
    let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
    assert_eq!(
        load_approved_file_write_approval(
            &EmptyApprovalStore,
            "owner-1",
            &request.workspace_id,
            "approval-missing",
            "task-1",
            &request.admitted_attempt_id,
            &target,
            &scope_digest,
            now,
        ),
        Err(TaskAttemptError::FileWriteApproval(
            FileWriteApprovalError::Missing
        ))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn approved_then_propose_execute_refuses_filesystem_when_approval_missing() {
    use local_environment_staging::WorkspaceRootHandle;
    use rustix::fs::{Mode, OFlags, open};
    use domain_effects::EvidenceRecord;
    use storage_core::{
        AppendEvidenceCommit, ApprovalPage, ApprovalPageRequest, CommittedApproval,
        CommittedEvidence, RequestApprovalCommit, ResolveApprovalCommit,
        TransitionEffectCommit,
    };

    struct EmptyApprovalStore;
    impl ApprovalStore for EmptyApprovalStore {
        fn request_approval(
            &self,
            _command: RequestApprovalCommit,
        ) -> Result<CommittedApproval, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn get_approval(
            &self,
            _owner_principal_id: &str,
            _workspace_id: &str,
            _approval_id: &str,
        ) -> Result<Option<ApprovalRecord>, StoreError> {
            Ok(None)
        }
        fn list_approvals_page(
            &self,
            _owner_principal_id: &str,
            _request: ApprovalPageRequest,
        ) -> Result<ApprovalPage, StoreError> {
            Ok(ApprovalPage {
                items: Vec::new(),
                next_cursor: None,
            })
        }
        fn resolve_approval(
            &self,
            _command: ResolveApprovalCommit,
        ) -> Result<CommittedApproval, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
    }

    struct UntouchedEffectStore {
        called: Mutex<bool>,
    }
    impl EffectEvidenceStore for UntouchedEffectStore {
        fn propose_effect(
            &self,
            _command: ProposeEffectCommit,
        ) -> Result<CommittedEffect, StoreError> {
            *self.called.lock().expect("lock") = true;
            Err(StoreError::Invalid("must not run".to_owned()))
        }
        fn transition_effect(
            &self,
            _command: TransitionEffectCommit,
        ) -> Result<CommittedEffect, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn append_evidence(
            &self,
            _command: AppendEvidenceCommit,
        ) -> Result<CommittedEvidence, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn get_effect(
            &self,
            _workspace_id: &str,
            _effect_id: &str,
        ) -> Result<Option<EffectRecord>, StoreError> {
            Ok(None)
        }
        fn list_effects(
            &self,
            _workspace_id: &str,
            _task_id: &str,
            _limit: usize,
        ) -> Result<Vec<EffectRecord>, StoreError> {
            Ok(Vec::new())
        }
        fn list_evidence(
            &self,
            _workspace_id: &str,
            _task_id: &str,
            _limit: usize,
        ) -> Result<Vec<EvidenceRecord>, StoreError> {
            Ok(Vec::new())
        }
    }

    struct UntouchedDispatchStore {
        called: Mutex<bool>,
    }
    impl CapabilityDispatchStore for UntouchedDispatchStore {
        fn admit_capability_dispatch(
            &self,
            _commit: AdmitCapabilityDispatchCommit,
        ) -> Result<CommittedCapabilityDispatch, StoreError> {
            *self.called.lock().expect("lock") = true;
            Err(StoreError::Invalid("must not run".to_owned()))
        }
        fn create_effect_free_capability_invocation(
            &self,
            _commit: storage_core::CreateEffectFreeCapabilityInvocationCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn create_attempt_capability_invocation(
            &self,
            _commit: CreateAttemptCapabilityInvocationCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn ensure_core_builtin_attempt_activation(
            &self,
            _commit: EnsureCoreBuiltinAttemptActivationCommit,
        ) -> Result<CommittedCapabilityActivation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn admit_effect_free_invocation_dispatch(
            &self,
            _commit: AdmitEffectFreeInvocationDispatchCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
    }

    let workspace = tempfile::tempdir().expect("workspace");
    std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
    let handle = open(
        workspace.path(),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .expect("open root");
    let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
        .expect("verified root");
    let confined =
        WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");
    let request = sample_request();
    let (_approval, target, scope_digest) = sample_approved_file_write_approval(&request);
    let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
    let effect_store = UntouchedEffectStore {
        called: Mutex::new(false),
    };
    let dispatch_store = UntouchedDispatchStore {
        called: Mutex::new(false),
    };
    let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
    let content = BoundedBlob::new(b"should-not-write".to_vec()).expect("blob");
    let result = approved_then_propose_execute_file_write(
        &EmptyApprovalStore,
        &effect_store,
        &dispatch_store,
        "owner-1",
        &request.workspace_id,
        "task-1",
        &request.admitted_attempt_id,
        &target,
        &scope_digest,
        now,
        sample_propose_commit(&request),
        sample_dispatch_commit(&request),
        &confined,
        &base,
        &content,
    );
    assert_eq!(
        result.err(),
        Some(TaskAttemptError::FileWriteApproval(
            FileWriteApprovalError::Missing
        ))
    );
    assert!(!*effect_store.called.lock().expect("lock"));
    assert!(!*dispatch_store.called.lock().expect("lock"));
    assert_eq!(
        std::fs::read(workspace.path().join("answer.txt")).expect("read"),
        b"before"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn approved_then_propose_execute_replaces_only_after_approved_binding() {
    use local_environment_staging::WorkspaceRootHandle;
    use rustix::fs::{Mode, OFlags, open};
    use domain_effects::EvidenceRecord;
    use storage_core::{
        AppendEvidenceCommit, ApprovalPage, ApprovalPageRequest, CommittedApproval,
        CommittedEvidence, RequestApprovalCommit, ResolveApprovalCommit,
        TransitionEffectCommit,
    };

    struct FixedApprovalStore(ApprovalRecord);
    impl ApprovalStore for FixedApprovalStore {
        fn request_approval(
            &self,
            _command: RequestApprovalCommit,
        ) -> Result<CommittedApproval, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn get_approval(
            &self,
            _owner_principal_id: &str,
            _workspace_id: &str,
            approval_id: &str,
        ) -> Result<Option<ApprovalRecord>, StoreError> {
            if approval_id == self.0.approval_id {
                Ok(Some(self.0.clone()))
            } else {
                Ok(None)
            }
        }
        fn list_approvals_page(
            &self,
            _owner_principal_id: &str,
            _request: ApprovalPageRequest,
        ) -> Result<ApprovalPage, StoreError> {
            Ok(ApprovalPage {
                items: Vec::new(),
                next_cursor: None,
            })
        }
        fn resolve_approval(
            &self,
            _command: ResolveApprovalCommit,
        ) -> Result<CommittedApproval, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
    }

    struct RecordingProposeStore {
        last: Mutex<Option<ProposeEffectCommit>>,
    }
    impl EffectEvidenceStore for RecordingProposeStore {
        fn propose_effect(
            &self,
            command: ProposeEffectCommit,
        ) -> Result<CommittedEffect, StoreError> {
            let effect = command.effect.clone();
            *self.last.lock().expect("lock") = Some(command);
            Ok(CommittedEffect {
                effect,
                event: DomainEvent {
                    event_id: "event-propose-1".to_owned(),
                    workspace_id: "workspace-1".to_owned(),
                    entity_type: "effect".to_owned(),
                    entity_id: "effect-1".to_owned(),
                    origin_runtime_id: "runtime-1".to_owned(),
                    origin_sequence: 1,
                    entity_revision: 1,
                    hlc_timestamp: "2026-11-29T00:00:00Z#0@runtime-1".to_owned(),
                    correlation_id: "corr-1".to_owned(),
                    causation_id: None,
                    schema_version: 1,
                    event_type: "effect.proposed.v1".to_owned(),
                    payload: json!({}),
                    aggregate_state_ref: AggregateStateRef {
                        blob: BlobRef {
                            digest: sample_digest("state"),
                            size_bytes: 1,
                            media_type: "application/json".to_owned(),
                        },
                        entity_revision: 1,
                        record_schema_version: 1,
                    },
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                    payload_digest: sample_digest("payload"),
                },
                replayed: false,
            })
        }
        fn transition_effect(
            &self,
            _command: TransitionEffectCommit,
        ) -> Result<CommittedEffect, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn append_evidence(
            &self,
            _command: AppendEvidenceCommit,
        ) -> Result<CommittedEvidence, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn get_effect(
            &self,
            _workspace_id: &str,
            _effect_id: &str,
        ) -> Result<Option<EffectRecord>, StoreError> {
            Ok(None)
        }
        fn list_effects(
            &self,
            _workspace_id: &str,
            _task_id: &str,
            _limit: usize,
        ) -> Result<Vec<EffectRecord>, StoreError> {
            Ok(Vec::new())
        }
        fn list_evidence(
            &self,
            _workspace_id: &str,
            _task_id: &str,
            _limit: usize,
        ) -> Result<Vec<EvidenceRecord>, StoreError> {
            Ok(Vec::new())
        }
    }

    let workspace = tempfile::tempdir().expect("workspace");
    std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
    let handle = open(
        workspace.path(),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .expect("open root");
    let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
        .expect("verified root");
    let confined =
        WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");
    let request = sample_request();
    let (approval, target, scope_digest) = sample_approved_file_write_approval(&request);
    let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
    let effect_store = RecordingProposeStore {
        last: Mutex::new(None),
    };
    let dispatch_store = RecordingDispatchStore {
        last: Mutex::new(None),
    };
    let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
    let content = BoundedBlob::new(b"approved replacement".to_vec()).expect("blob");
    let (loaded, proposed, receipt, outcome) = approved_then_propose_execute_file_write(
        &FixedApprovalStore(approval.clone()),
        &effect_store,
        &dispatch_store,
        "owner-1",
        &request.workspace_id,
        "task-1",
        &request.admitted_attempt_id,
        &target,
        &scope_digest,
        now,
        sample_propose_commit(&request),
        sample_dispatch_commit(&request),
        &confined,
        &base,
        &content,
    )
    .expect("approved+propose+dispatch+replace");
    assert_eq!(loaded.approval_id, approval.approval_id);
    assert_eq!(proposed.effect.effect_id, "effect-1");
    assert_eq!(receipt.effect_state, "STARTED");
    assert_eq!(outcome.bytes_written, b"approved replacement".len() as u32);
    assert!(effect_store.last.lock().expect("lock").is_some());
    assert!(dispatch_store.last.lock().expect("lock").is_some());
    assert_eq!(
        std::fs::read(workspace.path().join("answer.txt")).expect("read"),
        b"approved replacement"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn runtime_resume_refuses_while_approval_pending() {
    use local_environment_staging::WorkspaceRootHandle;
    use rustix::fs::{Mode, OFlags, open};
    use domain_effects::EvidenceRecord;
    use storage_core::{
        AppendEvidenceCommit, ApprovalPage, ApprovalPageRequest, CommittedApproval,
        CommittedEvidence, RequestApprovalCommit, ResolveApprovalCommit,
        TransitionEffectCommit,
    };

    struct PendingApprovalStore(ApprovalRecord);
    impl ApprovalStore for PendingApprovalStore {
        fn request_approval(
            &self,
            _command: RequestApprovalCommit,
        ) -> Result<CommittedApproval, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn get_approval(
            &self,
            _owner_principal_id: &str,
            _workspace_id: &str,
            approval_id: &str,
        ) -> Result<Option<ApprovalRecord>, StoreError> {
            if approval_id == self.0.approval_id {
                Ok(Some(self.0.clone()))
            } else {
                Ok(None)
            }
        }
        fn list_approvals_page(
            &self,
            _owner_principal_id: &str,
            _request: ApprovalPageRequest,
        ) -> Result<ApprovalPage, StoreError> {
            Ok(ApprovalPage {
                items: Vec::new(),
                next_cursor: None,
            })
        }
        fn resolve_approval(
            &self,
            _command: ResolveApprovalCommit,
        ) -> Result<CommittedApproval, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
    }

    struct UntouchedEffectStore {
        called: Mutex<bool>,
    }
    impl EffectEvidenceStore for UntouchedEffectStore {
        fn propose_effect(
            &self,
            _command: ProposeEffectCommit,
        ) -> Result<CommittedEffect, StoreError> {
            *self.called.lock().expect("lock") = true;
            Err(StoreError::Invalid("must not run".to_owned()))
        }
        fn transition_effect(
            &self,
            _command: TransitionEffectCommit,
        ) -> Result<CommittedEffect, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn append_evidence(
            &self,
            _command: AppendEvidenceCommit,
        ) -> Result<CommittedEvidence, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn get_effect(
            &self,
            _workspace_id: &str,
            _effect_id: &str,
        ) -> Result<Option<EffectRecord>, StoreError> {
            Ok(None)
        }
        fn list_effects(
            &self,
            _workspace_id: &str,
            _task_id: &str,
            _limit: usize,
        ) -> Result<Vec<EffectRecord>, StoreError> {
            Ok(Vec::new())
        }
        fn list_evidence(
            &self,
            _workspace_id: &str,
            _task_id: &str,
            _limit: usize,
        ) -> Result<Vec<EvidenceRecord>, StoreError> {
            Ok(Vec::new())
        }
    }

    struct UntouchedDispatchStore {
        called: Mutex<bool>,
    }
    impl CapabilityDispatchStore for UntouchedDispatchStore {
        fn admit_capability_dispatch(
            &self,
            _commit: AdmitCapabilityDispatchCommit,
        ) -> Result<CommittedCapabilityDispatch, StoreError> {
            *self.called.lock().expect("lock") = true;
            Err(StoreError::Invalid("must not run".to_owned()))
        }
        fn create_effect_free_capability_invocation(
            &self,
            _commit: storage_core::CreateEffectFreeCapabilityInvocationCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn create_attempt_capability_invocation(
            &self,
            _commit: CreateAttemptCapabilityInvocationCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn ensure_core_builtin_attempt_activation(
            &self,
            _commit: EnsureCoreBuiltinAttemptActivationCommit,
        ) -> Result<CommittedCapabilityActivation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
        fn admit_effect_free_invocation_dispatch(
            &self,
            _commit: AdmitEffectFreeInvocationDispatchCommit,
        ) -> Result<CommittedCapabilityInvocation, StoreError> {
            Err(StoreError::Invalid("unused".to_owned()))
        }
    }

    let workspace = tempfile::tempdir().expect("workspace");
    std::fs::write(workspace.path().join("answer.txt"), b"before").expect("base");
    let handle = open(
        workspace.path(),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .expect("open root");
    let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
        .expect("verified root");
    let confined =
        WorkspaceConfinedPath::new(root, "answer.txt", "effect-1").expect("confined");
    let request = sample_request();
    let (mut approval, target, scope_digest) = sample_approved_file_write_approval(&request);
    approval.status = "PENDING".to_owned();
    approval.resolved_by = None;
    approval.resolved_at = None;
    let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
    let effect_store = UntouchedEffectStore {
        called: Mutex::new(false),
    };
    let dispatch_store = UntouchedDispatchStore {
        called: Mutex::new(false),
    };
    let base = ContentDigest::from_sha256_bytes(Sha256::digest(b"before").into());
    let content = BoundedBlob::new(b"should-not-write".to_vec()).expect("blob");
    let progress = poll_approved_file_write_handoff(
        &PendingApprovalStore(approval),
        &effect_store,
        &dispatch_store,
        "owner-1",
        &request.workspace_id,
        "task-1",
        &request.admitted_attempt_id,
        &target,
        &scope_digest,
        now,
        sample_propose_commit(&request),
        sample_dispatch_commit(&request),
        &confined,
        &base,
        &content,
    )
    .expect("pending wait");
    assert!(progress.is_none());
    assert!(!*effect_store.called.lock().expect("lock"));
    assert!(!*dispatch_store.called.lock().expect("lock"));
    assert_eq!(
        std::fs::read(workspace.path().join("answer.txt")).expect("read"),
        b"before"
    );
}

