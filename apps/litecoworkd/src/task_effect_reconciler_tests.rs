#[cfg(test)]
mod task_effect_reconciler_tests {
    use super::*;
    use domain_effects::ExecutionMethod;

    fn started_effect() -> EffectRecord {
        EffectRecord {
            effect_id: "effect-1".into(),
            task_id: "task-1".into(),
            attempt_id: "attempt-1".into(),
            capability_ref: Some(json!({"kind": "CORE_BUILTIN"})),
            operation: "workspace.file.replace".into(),
            target: json!({
                "kind": "FILE_REPLACEMENT",
                "workspace_root_id": "root-1",
                "target_relative_path": "notes.txt",
                "base_revision_digest": format!("sha256:{}", "1".repeat(64)),
                "content": {
                    "workspace_id": "workspace-1",
                    "resource_id": "resource-1",
                    "revision_id": "revision-1"
                },
                "content_digest": format!("sha256:{}", "2".repeat(64)),
                "content_bytes": 12,
                "plan_action_digest": format!("sha256:{}", "3".repeat(64))
            }),
            idempotency_key: Some("effect-key-1".into()),
            state: EffectState::Started,
            request_digest: format!("sha256:{}", "4".repeat(64)),
            capability_invocation_id: "invocation-1".into(),
            execution_method: ExecutionMethod::DeterministicLocal,
            dispatch_ordinal: 1,
            result_ref: None,
            observed_state: None,
            verification_ref: None,
            created_at: "2026-11-29T12:00:00Z".into(),
            updated_at: "2026-11-29T12:00:00Z".into(),
            version: 1,
        }
    }

    #[test]
    fn parse_file_replacement_target_accepts_closed_shape_only() {
        let parsed = parse_file_replacement_target(&started_effect().target).expect("parsed");
        assert_eq!(parsed.workspace_root_id, "root-1");
        assert_eq!(parsed.target_relative_path, "notes.txt");
        assert!(parse_file_replacement_target(&json!("mailbox:user")).is_none());
        assert!(parse_file_replacement_target(&json!({
            "kind": "OTHER",
            "workspace_root_id": "root-1",
            "target_relative_path": "notes.txt",
            "base_revision_digest": format!("sha256:{}", "1".repeat(64)),
            "content_digest": format!("sha256:{}", "2".repeat(64)),
        }))
        .is_none());
    }

    #[test]
    fn decide_file_write_reconcile_maps_digest_observations() {
        assert_eq!(
            decide_file_write_reconcile(FileWriteDigestObservation::MatchApproved),
            FileWriteReconcileDecision::ObserveApproved
        );
        assert_eq!(
            decide_file_write_reconcile(FileWriteDigestObservation::MatchBase),
            FileWriteReconcileDecision::NotAppliedKeepReconciling
        );
        assert_eq!(
            decide_file_write_reconcile(FileWriteDigestObservation::Other),
            FileWriteReconcileDecision::Ambiguous
        );
        assert_eq!(
            decide_file_write_reconcile(FileWriteDigestObservation::Unavailable),
            FileWriteReconcileDecision::Ambiguous
        );
    }

    #[test]
    fn observe_file_write_digests_compares_approved_and_base() {
        let approved = format!("sha256:{}", "a".repeat(64));
        let base = format!("sha256:{}", "b".repeat(64));
        assert_eq!(
            observe_file_write_digests(Some(&approved), &approved, &base),
            FileWriteDigestObservation::MatchApproved
        );
        assert_eq!(
            observe_file_write_digests(Some(&base), &approved, &base),
            FileWriteDigestObservation::MatchBase
        );
        assert_eq!(
            observe_file_write_digests(Some("sha256:cccccccc"), &approved, &base),
            FileWriteDigestObservation::Other
        );
        assert_eq!(
            observe_file_write_digests(None, &approved, &base),
            FileWriteDigestObservation::Unavailable
        );
    }

    #[test]
    fn apply_file_write_reconcile_approved_reaches_observed() {
        let effect = started_effect();
        let approved = format!("sha256:{}", "2".repeat(64));
        let decision = decide_file_write_reconcile(FileWriteDigestObservation::MatchApproved);
        let observed = apply_file_write_reconcile(
            &effect,
            decision,
            "2026-11-29T12:01:00Z",
            Some(&approved),
        )
        .expect("observe");
        assert_eq!(observed.state, EffectState::Observed);
        assert_eq!(
            observed.observed_state.as_ref().and_then(|value| value.get("decision")),
            Some(&Value::String("APPROVED_MATCH".into()))
        );
        // Idempotent re-apply on OBSERVED.
        let again = apply_file_write_reconcile(
            &observed,
            decision,
            "2026-11-29T12:02:00Z",
            Some(&approved),
        )
        .expect("replay");
        assert_eq!(again.state, EffectState::Observed);
    }

    #[test]
    fn apply_file_write_reconcile_not_applied_stays_reconciling() {
        let effect = started_effect();
        let base = format!("sha256:{}", "1".repeat(64));
        let decision = decide_file_write_reconcile(FileWriteDigestObservation::MatchBase);
        let reconciling =
            apply_file_write_reconcile(&effect, decision, "2026-11-29T12:01:00Z", Some(&base))
                .expect("not applied");
        assert_eq!(reconciling.state, EffectState::Reconciling);
        assert_eq!(
            reconciling
                .observed_state
                .as_ref()
                .and_then(|value| value.get("decision")),
            Some(&Value::String("NOT_APPLIED".into()))
        );
    }

    #[test]
    fn apply_file_write_reconcile_unavailable_is_ambiguous() {
        let effect = started_effect();
        let decision = decide_file_write_reconcile(FileWriteDigestObservation::Unavailable);
        let ambiguous =
            apply_file_write_reconcile(&effect, decision, "2026-11-29T12:01:00Z", None)
                .expect("ambiguous");
        assert_eq!(ambiguous.state, EffectState::Ambiguous);
    }

    use std::sync::Mutex;
    use storage_core::{
        AggregateStateRef, AppendEvidenceCommit, BlobRef, CommittedEffect, CommittedEvidence,
        DomainEvent, ProposeEffectCommit,
    };

    struct RecordingEffectStore {
        effect: Mutex<EffectRecord>,
        transitions: Mutex<Vec<EffectState>>,
    }

    impl RecordingEffectStore {
        fn new(effect: EffectRecord) -> Self {
            Self {
                effect: Mutex::new(effect),
                transitions: Mutex::new(Vec::new()),
            }
        }

        fn stub_event(effect: &EffectRecord) -> DomainEvent {
            DomainEvent {
                event_id: format!("event-{}", effect.version),
                workspace_id: "workspace-1".into(),
                entity_type: "Effect".into(),
                entity_id: effect.effect_id.clone(),
                origin_runtime_id: "runtime-1".into(),
                origin_sequence: effect.version,
                entity_revision: effect.version,
                hlc_timestamp: effect.updated_at.clone(),
                correlation_id: "corr-1".into(),
                causation_id: None,
                schema_version: 1,
                event_type: "effect.transition.v1".into(),
                payload: json!({}),
                aggregate_state_ref: AggregateStateRef {
                    blob: BlobRef {
                        digest: format!("sha256:{}", "e".repeat(64)),
                        size_bytes: 1,
                        media_type: "application/vnd.litecowork.effect+json".into(),
                    },
                    entity_revision: effect.version,
                    record_schema_version: 1,
                },
                recorded_at: effect.updated_at.clone(),
                payload_digest: format!("sha256:{}", "f".repeat(64)),
            }
        }
    }

    impl EffectEvidenceStore for RecordingEffectStore {
        fn propose_effect(
            &self,
            _command: ProposeEffectCommit,
        ) -> Result<CommittedEffect, StoreError> {
            Err(StoreError::Invalid("propose unused".into()))
        }

        fn transition_effect(
            &self,
            command: TransitionEffectCommit,
        ) -> Result<CommittedEffect, StoreError> {
            let mut effect = self.effect.lock().expect("lock");
            if effect.effect_id != command.effect_id {
                return Err(StoreError::NotFound);
            }
            if effect.version != command.expected_version {
                return Err(StoreError::Conflict {
                    expected: Some(command.expected_version),
                    actual: Some(effect.version),
                });
            }
            let updated = if command.next_state == EffectState::Observed {
                let mut next = effect
                    .transition(command.next_state, command.event.recorded_at.clone())
                    .map_err(|_| StoreError::Invalid("illegal transition".into()))?;
                next.observed_state = command.metadata.observed_state.clone();
                if let Some(evidence_id) = command.metadata.observation_evidence_ref.clone() {
                    let mut state = next
                        .observed_state
                        .take()
                        .unwrap_or_else(|| json!({}));
                    if let Some(object) = state.as_object_mut() {
                        object.insert("_evidence_id".into(), Value::String(evidence_id));
                    }
                    next.observed_state = Some(state);
                }
                next
            } else if command.next_state == EffectState::Verified {
                // Domain validate requires verification_ref before VERIFIED.
                let mut staged = effect.clone();
                staged.verification_ref = command.metadata.verification_ref.clone();
                staged.state = EffectState::Verified;
                staged.updated_at = command.event.recorded_at.clone();
                staged.version = effect
                    .version
                    .checked_add(1)
                    .ok_or_else(|| StoreError::Invalid("version overflow".into()))?;
                staged
                    .validate()
                    .map_err(|_| StoreError::Invalid("illegal verified transition".into()))?;
                staged
            } else {
                let mut next = effect
                    .transition(command.next_state, command.event.recorded_at.clone())
                    .map_err(|_| StoreError::Invalid("illegal transition".into()))?;
                if command.metadata.observed_state.is_some() {
                    next.observed_state = command.metadata.observed_state.clone();
                }
                next
            };
            self.transitions
                .lock()
                .expect("transitions")
                .push(updated.state);
            *effect = updated.clone();
            Ok(CommittedEffect {
                effect: updated,
                event: Self::stub_event(&effect),
                replayed: false,
            })
        }

        fn append_evidence(
            &self,
            _command: AppendEvidenceCommit,
        ) -> Result<CommittedEvidence, StoreError> {
            Err(StoreError::Invalid("append unused".into()))
        }

        fn get_effect(
            &self,
            _workspace_id: &str,
            effect_id: &str,
        ) -> Result<Option<EffectRecord>, StoreError> {
            let effect = self.effect.lock().expect("lock");
            if effect.effect_id == effect_id {
                Ok(Some(effect.clone()))
            } else {
                Ok(None)
            }
        }

        fn list_effects(
            &self,
            _workspace_id: &str,
            _task_id: &str,
            _limit: usize,
        ) -> Result<Vec<EffectRecord>, StoreError> {
            Ok(vec![])
        }

        fn list_evidence(
            &self,
            _workspace_id: &str,
            _task_id: &str,
            _limit: usize,
        ) -> Result<Vec<EvidenceRecord>, StoreError> {
            Ok(vec![])
        }
    }

    fn store_ctx<'a>(evidence: Option<&'a str>) -> FileWriteReconcileStoreContext<'a> {
        FileWriteReconcileStoreContext {
            workspace_id: "workspace-1",
            runtime_id: "runtime-1",
            runtime_incarnation_id: "incarnation-1",
            request_id_prefix: "reconcile-1",
            effect_id: "effect-1",
            at: "2026-11-29T12:01:00Z",
            correlation_id: "corr-1",
            observation_evidence_id: evidence,
        }
    }

    #[test]
    fn store_reconcile_approved_without_evidence_stops_at_acknowledged() {
        let store = RecordingEffectStore::new(started_effect());
        let approved = format!("sha256:{}", "2".repeat(64));
        let effect = reconcile_file_write_effect_in_store(
            &store,
            &store_ctx(None),
            FileWriteDigestObservation::MatchApproved,
            Some(&approved),
        )
        .expect("ack");
        assert_eq!(effect.state, EffectState::Acknowledged);
        assert_eq!(
            *store.transitions.lock().expect("transitions"),
            vec![EffectState::Acknowledged]
        );
    }

    #[test]
    fn store_reconcile_approved_with_evidence_reaches_observed() {
        let store = RecordingEffectStore::new(started_effect());
        let approved = format!("sha256:{}", "2".repeat(64));
        let effect = reconcile_file_write_effect_in_store(
            &store,
            &store_ctx(Some("evidence-observed-1")),
            FileWriteDigestObservation::MatchApproved,
            Some(&approved),
        )
        .expect("observe");
        assert_eq!(effect.state, EffectState::Observed);
        assert_eq!(
            *store.transitions.lock().expect("transitions"),
            vec![EffectState::Acknowledged, EffectState::Observed]
        );
        assert_eq!(
            effect
                .observed_state
                .as_ref()
                .and_then(|value| value.get("_evidence_id")),
            Some(&Value::String("evidence-observed-1".into()))
        );
    }

    #[test]
    fn store_reconcile_not_applied_reaches_reconciling() {
        let store = RecordingEffectStore::new(started_effect());
        let base = format!("sha256:{}", "1".repeat(64));
        let effect = reconcile_file_write_effect_in_store(
            &store,
            &store_ctx(None),
            FileWriteDigestObservation::MatchBase,
            Some(&base),
        )
        .expect("not applied");
        assert_eq!(effect.state, EffectState::Reconciling);
        assert_eq!(
            *store.transitions.lock().expect("transitions"),
            vec![EffectState::Ambiguous, EffectState::Reconciling]
        );
        assert_eq!(
            effect
                .observed_state
                .as_ref()
                .and_then(|value| value.get("decision")),
            Some(&Value::String("NOT_APPLIED".into()))
        );
    }

    #[test]
    fn store_reconcile_unavailable_is_ambiguous() {
        let store = RecordingEffectStore::new(started_effect());
        let effect = reconcile_file_write_effect_in_store(
            &store,
            &store_ctx(None),
            FileWriteDigestObservation::Unavailable,
            None,
        )
        .expect("ambiguous");
        assert_eq!(effect.state, EffectState::Ambiguous);
        assert_eq!(
            *store.transitions.lock().expect("transitions"),
            vec![EffectState::Ambiguous]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn observe_confined_file_write_classifies_fresh_digest() {
        use local_environment_staging::{WorkspaceConfinedPath, WorkspaceRootHandle};
        use rustix::fs::{Mode, OFlags, open};
        use sha2::{Digest, Sha256};
        use std::fs;

        let workspace = tempfile::tempdir().expect("workspace");
        fs::write(workspace.path().join("notes.txt"), b"approved").expect("write");
        let handle = open(
            workspace.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .expect("open root");
        let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
            .expect("verified root");
        let target = WorkspaceConfinedPath::new(root, "notes.txt", "effect-observe-1")
            .expect("confined");
        let approved = format!("sha256:{}", hex::encode(Sha256::digest(b"approved")));
        let base = format!("sha256:{}", hex::encode(Sha256::digest(b"base")));
        let (observation, wire) = observe_confined_file_write(&target, &approved, &base);
        assert_eq!(observation, FileWriteDigestObservation::MatchApproved);
        assert_eq!(wire.as_deref(), Some(approved.as_str()));
    }

    #[test]
    fn verification_run_terminal_from_file_write_maps_outcomes() {
        assert_eq!(
            verification_run_terminal_from_file_write(FileWriteVerificationOutcome::Passed),
            (VerificationRunStatus::Passed, None)
        );
        assert_eq!(
            verification_run_terminal_from_file_write(
                FileWriteVerificationOutcome::FailedIntegrity
            ),
            (
                VerificationRunStatus::Failed,
                Some(VerificationFailureCode::IntegrityFailure)
            )
        );
        assert_eq!(
            verification_run_terminal_from_file_write(
                FileWriteVerificationOutcome::InconclusiveInputUnavailable
            ),
            (
                VerificationRunStatus::Inconclusive,
                Some(VerificationFailureCode::InputUnavailable)
            )
        );
        assert_eq!(
            verification_run_terminal_from_file_write(
                FileWriteVerificationOutcome::InconclusiveTimeout
            ),
            (
                VerificationRunStatus::Inconclusive,
                Some(VerificationFailureCode::Timeout)
            )
        );
    }

    #[test]
    fn decide_file_write_verification_maps_verifier_faults() {
        let evidence = VerificationEvidence {
            content_digest: format!("sha256:{}", "a".repeat(64)),
            observed_at: "2026-11-29T12:01:00Z".into(),
        };
        assert_eq!(
            decide_file_write_verification(Ok(&evidence)),
            FileWriteVerificationOutcome::Passed
        );
        assert_eq!(
            decide_file_write_verification(Err(VerifyError::PathEscape)),
            FileWriteVerificationOutcome::FailedIntegrity
        );
        assert_eq!(
            decide_file_write_verification(Err(VerifyError::InputUnavailable)),
            FileWriteVerificationOutcome::InconclusiveInputUnavailable
        );
        assert_eq!(
            decide_file_write_verification(Err(VerifyError::TimedOut)),
            FileWriteVerificationOutcome::InconclusiveTimeout
        );
    }

    fn observed_effect() -> EffectRecord {
        let mut effect = started_effect();
        effect.state = EffectState::Observed;
        effect.observed_state = Some(json!({
            "kind": "FILE_DIGEST",
            "digest": format!("sha256:{}", "2".repeat(64)),
            "decision": "APPROVED_MATCH",
            "_evidence_id": "evidence-observed-1"
        }));
        effect.version = 3;
        effect
    }

    #[test]
    fn apply_file_write_verification_passed_reaches_verified() {
        let effect = observed_effect();
        let verified = apply_file_write_verification(
            &effect,
            FileWriteVerificationOutcome::Passed,
            "evidence-verified-1",
            "2026-11-29T12:02:00Z",
        )
        .expect("verify");
        assert_eq!(verified.state, EffectState::Verified);
        assert_eq!(
            verified.verification_ref.as_deref(),
            Some("evidence-verified-1")
        );
        let again = apply_file_write_verification(
            &verified,
            FileWriteVerificationOutcome::Passed,
            "evidence-verified-1",
            "2026-11-29T12:03:00Z",
        )
        .expect("idempotent");
        assert_eq!(again.state, EffectState::Verified);
    }

    #[test]
    fn apply_file_write_verification_failed_leaves_observed() {
        let effect = observed_effect();
        let unchanged = apply_file_write_verification(
            &effect,
            FileWriteVerificationOutcome::FailedIntegrity,
            "evidence-verified-1",
            "2026-11-29T12:02:00Z",
        )
        .expect("no invent");
        assert_eq!(unchanged.state, EffectState::Observed);
        assert!(unchanged.verification_ref.is_none());
    }

    #[test]
    fn store_verify_passed_reaches_verified() {
        let store = RecordingEffectStore::new(observed_effect());
        let effect = verify_file_write_effect_in_store(
            &store,
            &store_ctx(None),
            FileWriteVerificationOutcome::Passed,
            "evidence-verified-1",
        )
        .expect("verify");
        assert_eq!(effect.state, EffectState::Verified);
        assert_eq!(
            effect.verification_ref.as_deref(),
            Some("evidence-verified-1")
        );
        assert_eq!(
            *store.transitions.lock().expect("transitions"),
            vec![EffectState::Verified]
        );
    }

    #[test]
    fn store_verify_failed_leaves_observed_unchanged() {
        let store = RecordingEffectStore::new(observed_effect());
        let effect = verify_file_write_effect_in_store(
            &store,
            &store_ctx(None),
            FileWriteVerificationOutcome::InconclusiveInputUnavailable,
            "evidence-verified-1",
        )
        .expect("no invent");
        assert_eq!(effect.state, EffectState::Observed);
        assert!(store.transitions.lock().expect("transitions").is_empty());
    }

    struct RecordingVerificationRunStore {
        status: std::sync::Mutex<Option<VerificationRunStatus>>,
        failure: std::sync::Mutex<Option<VerificationFailureCode>>,
    }

    impl RecordingVerificationRunStore {
        fn new() -> Self {
            Self {
                status: std::sync::Mutex::new(None),
                failure: std::sync::Mutex::new(None),
            }
        }
    }

    impl VerificationRunStore for RecordingVerificationRunStore {
        fn start_verification_run(
            &self,
            _command: storage_core::StartVerificationRunCommit,
        ) -> Result<CommittedVerificationRun, StoreError> {
            Err(StoreError::Invalid("start unused".into()))
        }

        fn settle_verification_run(
            &self,
            command: SettleVerificationRunCommit,
        ) -> Result<CommittedVerificationRun, StoreError> {
            *self.status.lock().expect("status") = Some(command.next_status);
            *self.failure.lock().expect("failure") = command.failure_code;
            let version = command.expected_version + 1;
            Ok(CommittedVerificationRun {
                run: domain_effects::VerificationRunRecord {
                    verification_run_id: command.verification_run_id.clone(),
                    task_id: "task-1".into(),
                    criterion_id: "criterion-1".into(),
                    task_spec_revision: 1,
                    criterion_digest: format!("sha256:{}", "a".repeat(64)),
                    verifier_kind: command.actor.verifier_service_id.clone(),
                    verifier_version: "1.0.0".into(),
                    subject_refs: vec![],
                    inputs: vec![],
                    status: command.next_status,
                    evidence_refs: command.evidence_refs.clone(),
                    started_at: Some("2026-11-29T12:00:00Z".into()),
                    completed_at: Some(command.event.recorded_at.clone()),
                    version,
                    failure_code: command.failure_code,
                },
                event: DomainEvent {
                    event_id: command.event.event_id,
                    workspace_id: command.workspace_id,
                    entity_type: "VerificationRun".into(),
                    entity_id: command.verification_run_id,
                    origin_runtime_id: command.event.origin_runtime_id,
                    origin_sequence: version,
                    entity_revision: version,
                    hlc_timestamp: command.event.hlc_timestamp,
                    correlation_id: command.event.correlation_id,
                    causation_id: command.event.causation_id,
                    schema_version: 1,
                    event_type: "verification.run.settled.v1".into(),
                    payload: json!({}),
                    aggregate_state_ref: AggregateStateRef {
                        blob: BlobRef {
                            digest: format!("sha256:{}", "d".repeat(64)),
                            size_bytes: 1,
                            media_type: "application/vnd.litecowork.verification-run+json"
                                .into(),
                        },
                        entity_revision: version,
                        record_schema_version: 1,
                    },
                    recorded_at: command.event.recorded_at,
                    payload_digest: format!("sha256:{}", "e".repeat(64)),
                },
                replayed: false,
            })
        }

        fn get_verification_run(
            &self,
            _owner_principal_id: &str,
            _workspace_id: &str,
            _verification_run_id: &str,
        ) -> Result<Option<domain_effects::VerificationRunRecord>, StoreError> {
            Ok(None)
        }

        fn list_verification_runs(
            &self,
            _owner_principal_id: &str,
            _workspace_id: &str,
            _task_id: &str,
            _after_started_at: Option<&str>,
            _after_verification_run_id: Option<&str>,
            _limit: usize,
        ) -> Result<Vec<domain_effects::VerificationRunRecord>, StoreError> {
            Ok(vec![])
        }
    }

    fn verification_run_ctx() -> FileWriteVerificationRunContext {
        FileWriteVerificationRunContext {
            workspace_id: "workspace-1".into(),
            actor: VerificationRunActor {
                owner_principal_id: "owner-1".into(),
                verifier_service_id: "file-write-verifier".into(),
            },
            request_id: "settle-verify-1".into(),
            verification_run_id: "verify-1".into(),
            expected_version: 2,
            event: VerificationRunEventContext {
                event_id: "event-verify-1".into(),
                origin_runtime_id: "runtime-1".into(),
                origin_runtime_incarnation_id: "incarnation-1".into(),
                hlc_timestamp: "2026-11-29T12:02:00Z".into(),
                correlation_id: "corr-1".into(),
                causation_id: None,
                recorded_at: "2026-11-29T12:02:00Z".into(),
            },
        }
    }

    fn verified_evidence() -> EvidenceRecord {
        EvidenceRecord {
            evidence_id: "evidence-verified-1".into(),
            task_id: "task-1".into(),
            subject_ref: "task:task-1".into(),
            level: domain_effects::EvidenceLevel::Verified,
            kind: "file-write-digest".into(),
            producer: json!({"service_id":"file-write-verifier"}),
            payload_ref: None,
            payload_digest: Some(format!("sha256:{}", "2".repeat(64))),
            verification_run_id: None,
            created_at: "2026-11-29T12:02:00Z".into(),
        }
    }

    #[test]
    fn settle_commit_for_file_write_outcome_binds_passed_evidence() {
        let commit = settle_commit_for_file_write_outcome(
            &verification_run_ctx(),
            FileWriteVerificationOutcome::Passed,
            vec![verified_evidence()],
        )
        .expect("passed commit");
        assert_eq!(commit.next_status, VerificationRunStatus::Passed);
        assert_eq!(commit.evidence_refs, vec!["evidence-verified-1".to_owned()]);
        assert_eq!(commit.verified_evidence.len(), 1);
        assert!(commit.failure_code.is_none());
    }

    #[test]
    fn settle_commit_for_file_write_outcome_refuses_evidence_on_failure() {
        let error = settle_commit_for_file_write_outcome(
            &verification_run_ctx(),
            FileWriteVerificationOutcome::FailedIntegrity,
            vec![verified_evidence()],
        )
        .expect_err("no evidence on failure");
        assert!(matches!(error, StoreError::Invalid(_)));
        let commit = settle_commit_for_file_write_outcome(
            &verification_run_ctx(),
            FileWriteVerificationOutcome::FailedIntegrity,
            vec![],
        )
        .expect("failed commit");
        assert_eq!(commit.next_status, VerificationRunStatus::Failed);
        assert_eq!(
            commit.failure_code,
            Some(VerificationFailureCode::IntegrityFailure)
        );
        assert!(commit.verified_evidence.is_empty());
    }

    #[test]
    fn settle_file_write_verification_run_passed_verifies_effect() {
        let verification_store = RecordingVerificationRunStore::new();
        let effect_store = RecordingEffectStore::new(observed_effect());
        let (settled, effect) = settle_file_write_verification_run_in_store(
            &verification_store,
            &effect_store,
            &verification_run_ctx(),
            &store_ctx(None),
            FileWriteVerificationOutcome::Passed,
            vec![verified_evidence()],
        )
        .expect("settle+verify");
        assert_eq!(settled.run.status, VerificationRunStatus::Passed);
        assert_eq!(effect.state, EffectState::Verified);
        assert_eq!(
            effect.verification_ref.as_deref(),
            Some("evidence-verified-1")
        );
        assert_eq!(
            *verification_store.status.lock().expect("status"),
            Some(VerificationRunStatus::Passed)
        );
        assert_eq!(
            *effect_store.transitions.lock().expect("transitions"),
            vec![EffectState::Verified]
        );
    }

    #[test]
    fn settle_file_write_verification_run_failed_leaves_effect_observed() {
        let verification_store = RecordingVerificationRunStore::new();
        let effect_store = RecordingEffectStore::new(observed_effect());
        let (settled, effect) = settle_file_write_verification_run_in_store(
            &verification_store,
            &effect_store,
            &verification_run_ctx(),
            &store_ctx(None),
            FileWriteVerificationOutcome::FailedIntegrity,
            vec![],
        )
        .expect("settle failure");
        assert_eq!(settled.run.status, VerificationRunStatus::Failed);
        assert_eq!(effect.state, EffectState::Observed);
        assert!(effect_store.transitions.lock().expect("transitions").is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn confined_file_write_verifier_passes_only_on_approved_digest() {
        use local_environment_staging::{WorkspaceConfinedPath, WorkspaceRootHandle};
        use rustix::fs::{Mode, OFlags, open};
        use sha2::{Digest, Sha256};
        use std::fs;

        let workspace = tempfile::tempdir().expect("workspace");
        fs::write(workspace.path().join("notes.txt"), b"approved").expect("write");
        let open_target = |effect_id: &str| {
            let handle = open(
                workspace.path(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::empty(),
            )
            .expect("open root");
            let root = WorkspaceRootHandle::from_runtime_verified_linux_directory(handle)
                .expect("verified root");
            WorkspaceConfinedPath::new(root, "notes.txt", effect_id).expect("confined")
        };
        let approved = format!("sha256:{}", hex::encode(Sha256::digest(b"approved")));
        let wrong = format!("sha256:{}", hex::encode(Sha256::digest(b"other")));
        let verifier = ConfinedFileWriteVerifier;
        let evidence = verifier
            .verify(&open_target("effect-verify-1"), &approved, "2026-11-29T12:01:00Z")
            .expect("pass");
        assert_eq!(evidence.content_digest, approved);
        assert_eq!(
            decide_file_write_verification(Ok(&evidence)),
            FileWriteVerificationOutcome::Passed
        );
        assert_eq!(
            verifier.verify(&open_target("effect-verify-2"), &wrong, "2026-11-29T12:01:00Z"),
            Err(VerifyError::PathEscape)
        );
        assert_eq!(
            decide_file_write_verification(Err(VerifyError::PathEscape)),
            FileWriteVerificationOutcome::FailedIntegrity
        );
    }
}
