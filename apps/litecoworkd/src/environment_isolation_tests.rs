#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn digest(bytes: &[u8]) -> String {
        format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
    }

    fn prepared() -> PreparedRootDigests {
        PreparedRootDigests {
            pinned_input_set_digest: digest(b"pinned input set"),
            readable_root_set_digest: digest(b"inputs"),
            writable_root_set_digest: digest(b"outputs"),
        }
    }

    fn identity() -> IsolationIdentity {
        IsolationIdentity {
            environment_id: "env-1".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            task_id: "task-1".to_owned(),
            runtime_id: "runtime-1".to_owned(),
            runtime_incarnation_id: "incarnation-1".to_owned(),
            normalized_policy_digest: normalized_policy_digest(&[
                "filesystem=PRIVATE_COPY".to_owned(),
                "network=NONE".to_owned(),
                "process=NAMESPACE".to_owned(),
            ]),
        }
    }

    fn observed_facts() -> ProviderIsolationFacts {
        ProviderIsolationFacts {
            provider_kind: "local-bubblewrap".to_owned(),
            provider_version: "1".to_owned(),
            operating_system: "linux".to_owned(),
            operating_system_build: "6.8.0".to_owned(),
            filesystem_enforcement: EnforcementStatus::Enforced,
            process_tree_enforcement: EnforcementStatus::Enforced,
            network_enforcement: EnforcementStatus::Enforced,
            resource_limit_enforcement: EnforcementStatus::Enforced,
        }
    }

    fn attestation() -> IsolationAttestation {
        build_attestation(&identity(), &prepared(), observed_facts(), 1_000, 60_000)
            .expect("attestation")
    }

    fn request(attestation: &IsolationAttestation) -> IsolationAdmissionRequest {
        IsolationAdmissionRequest {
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
    }

    #[test]
    fn a_fully_observed_attestation_admits_the_matching_request() {
        let attestation = attestation();
        assert_eq!(
            evaluate_isolation_admission(Some(&attestation), &request(&attestation)),
            Ok(())
        );
    }

    #[test]
    fn a_missing_attestation_fails_closed() {
        let attestation = attestation();
        assert_eq!(
            evaluate_isolation_admission(None, &request(&attestation)),
            Err(IsolationAdmissionError::AttestationMissing)
        );
    }

    /// One case of `every_identity_and_digest_mismatch_fails_closed`: the mutated
    /// field's name, the mutation, and the refusal it must produce.
    type MutationCase = (
        &'static str,
        fn(&mut IsolationAdmissionRequest),
        IsolationAdmissionError,
    );

    #[test]
    fn every_identity_and_digest_mismatch_fails_closed() {
        let attestation = attestation();
        let mutations: Vec<MutationCase> = vec![
            (
                "environment",
                |request| request.environment_id = "env-other".to_owned(),
                IsolationAdmissionError::EnvironmentMismatch,
            ),
            (
                "workspace",
                |request| request.workspace_id = "workspace-other".to_owned(),
                IsolationAdmissionError::WorkspaceMismatch,
            ),
            (
                "task",
                |request| request.task_id = "task-other".to_owned(),
                IsolationAdmissionError::TaskMismatch,
            ),
            (
                "runtime",
                |request| request.runtime_id = "runtime-other".to_owned(),
                IsolationAdmissionError::RuntimeMismatch,
            ),
            (
                "incarnation",
                |request| request.runtime_incarnation_id = "incarnation-2".to_owned(),
                IsolationAdmissionError::RuntimeIncarnationMismatch,
            ),
            (
                "policy",
                |request| request.normalized_policy_digest = "sha256:00".to_owned(),
                IsolationAdmissionError::PolicyDigestMismatch,
            ),
            (
                "inputs",
                |request| request.pinned_input_set_digest = "sha256:00".to_owned(),
                IsolationAdmissionError::PinnedInputSetMismatch,
            ),
            (
                "readable",
                |request| request.readable_root_set_digest = "sha256:00".to_owned(),
                IsolationAdmissionError::ReadableRootSetMismatch,
            ),
            (
                "writable",
                |request| request.writable_root_set_digest = "sha256:00".to_owned(),
                IsolationAdmissionError::WritableRootSetMismatch,
            ),
        ];
        for (name, mutate, expected) in mutations {
            let mut request = request(&attestation);
            mutate(&mut request);
            assert_eq!(
                evaluate_isolation_admission(Some(&attestation), &request),
                Err(expected),
                "{name}"
            );
        }
    }

    #[test]
    fn unknown_or_not_enforced_dimensions_fail_closed() {
        for status in [EnforcementStatus::Unknown, EnforcementStatus::NotEnforced] {
            let mut facts = observed_facts();
            facts.filesystem_enforcement = status;
            facts.process_tree_enforcement = status;
            facts.network_enforcement = status;
            facts.resource_limit_enforcement = status;
            let attestation = build_attestation(&identity(), &prepared(), facts, 1_000, 60_000)
                .expect("attestation");
            assert_eq!(
                evaluate_isolation_admission(Some(&attestation), &request(&attestation)),
                Err(IsolationAdmissionError::FilesystemEnforcementMissing)
            );
        }
    }

    #[test]
    fn each_missing_enforcement_dimension_is_reported_individually() {
        let cases = [
            (
                IsolationAdmissionError::FilesystemEnforcementMissing,
                0usize,
            ),
            (IsolationAdmissionError::ProcessTreeEnforcementMissing, 1),
            (IsolationAdmissionError::NetworkEnforcementMissing, 2),
            (IsolationAdmissionError::ResourceLimitEnforcementMissing, 3),
        ];
        for (expected, index) in cases {
            let mut facts = observed_facts();
            match index {
                0 => facts.filesystem_enforcement = EnforcementStatus::Unknown,
                1 => facts.process_tree_enforcement = EnforcementStatus::Unknown,
                2 => facts.network_enforcement = EnforcementStatus::Unknown,
                _ => facts.resource_limit_enforcement = EnforcementStatus::Unknown,
            }
            let attestation = build_attestation(&identity(), &prepared(), facts, 1_000, 60_000)
                .expect("attestation");
            assert_eq!(
                evaluate_isolation_admission(Some(&attestation), &request(&attestation)),
                Err(expected)
            );
        }
    }

    #[test]
    fn an_expired_attestation_fails_closed() {
        let attestation = attestation();
        let mut request = request(&attestation);
        request.now_ms = attestation.expires_at_ms;
        assert_eq!(
            evaluate_isolation_admission(Some(&attestation), &request),
            Err(IsolationAdmissionError::AttestationExpired)
        );
    }

    #[test]
    fn an_observation_from_the_future_fails_closed() {
        let attestation = attestation();
        let mut request = request(&attestation);
        request.now_ms = attestation.observed_at_ms - 1;
        assert_eq!(
            evaluate_isolation_admission(Some(&attestation), &request),
            Err(IsolationAdmissionError::ObservationFromTheFuture)
        );
    }

    #[test]
    fn a_provider_probe_cannot_produce_an_admitting_attestation() {
        let capabilities = probe_local_provider();
        let facts = facts_from_probe(&capabilities);
        let attestation =
            build_attestation(&identity(), &prepared(), facts, 1_000, 60_000).expect("attestation");
        assert_eq!(
            evaluate_isolation_admission(Some(&attestation), &request(&attestation)),
            Err(IsolationAdmissionError::FilesystemEnforcementMissing)
        );
    }

    #[test]
    fn the_store_keeps_evidence_private_to_one_incarnation() {
        let temp = tempdir().unwrap();
        let attestation = attestation();
        let store = RuntimeLocalIsolationStore::open(temp.path(), "runtime-1", "incarnation-1")
            .expect("store");
        store.store(&attestation).expect("stored");

        let loaded = store.load("env-1").expect("load").expect("present");
        assert_eq!(loaded, attestation);

        // A new incarnation has its own directory and cannot see the old evidence.
        let restarted = RuntimeLocalIsolationStore::open(temp.path(), "runtime-1", "incarnation-2")
            .expect("store");
        assert_eq!(restarted.load("env-1").expect("load"), None);
    }

    #[test]
    fn the_store_refuses_evidence_from_another_incarnation() {
        let temp = tempdir().unwrap();
        let attestation = attestation();
        let store = RuntimeLocalIsolationStore::open(temp.path(), "runtime-1", "incarnation-1")
            .expect("store");
        let mut foreign = attestation.clone();
        foreign.runtime_incarnation_id = "incarnation-2".to_owned();
        assert!(matches!(
            store.store(&foreign),
            Err(IsolationStoreError::IncarnationMismatch)
        ));
    }

    #[test]
    fn the_store_never_replaces_newer_evidence_with_older_evidence() {
        let temp = tempdir().unwrap();
        let store = RuntimeLocalIsolationStore::open(temp.path(), "runtime-1", "incarnation-1")
            .expect("store");
        let mut newer = attestation();
        newer.observed_at_ms = 5_000;
        newer.expires_at_ms = 65_000;
        store.store(&newer).expect("stored");

        let mut older = newer.clone();
        older.observed_at_ms = 4_000;
        assert!(matches!(
            store.store(&older),
            Err(IsolationStoreError::StaleAttestation)
        ));
        assert_eq!(
            store
                .load("env-1")
                .expect("load")
                .expect("present")
                .observed_at_ms,
            5_000
        );
    }

    #[test]
    fn removing_evidence_drops_it_for_the_next_admission() {
        let temp = tempdir().unwrap();
        let attestation = attestation();
        let store = RuntimeLocalIsolationStore::open(temp.path(), "runtime-1", "incarnation-1")
            .expect("store");
        store.store(&attestation).expect("stored");
        assert!(store.remove("env-1").expect("removed"));
        assert!(!store.remove("env-1").expect("already absent"));
        assert_eq!(store.load("env-1").expect("load"), None);
    }

    #[test]
    fn stored_evidence_contains_no_host_path() {
        let temp = tempdir().unwrap();
        let attestation = attestation();
        let store = RuntimeLocalIsolationStore::open(temp.path(), "runtime-1", "incarnation-1")
            .expect("store");
        store.store(&attestation).expect("stored");
        let path = store.record_path("env-1").expect("path");
        let rendered = fs::read_to_string(&path).expect("record");
        assert!(!rendered.contains(temp.path().to_string_lossy().as_ref()));
        assert!(rendered.contains("sha256:"));
    }

    #[test]
    fn the_store_rejects_unsafe_identifiers() {
        let temp = tempdir().unwrap();
        assert!(matches!(
            RuntimeLocalIsolationStore::open(temp.path(), "../escape", "incarnation-1"),
            Err(IsolationStoreError::InvalidIdentifier(_))
        ));
        assert!(matches!(
            RuntimeLocalIsolationStore::open(temp.path(), "runtime-1", "incarnation/1"),
            Err(IsolationStoreError::InvalidIdentifier(_))
        ));
    }

    fn preparation_intent() -> PreparationJournalIntent {
        PreparationJournalIntent {
            attempt_id: "attempt-1".to_owned(),
            environment_id: "env-1".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            task_id: "task-1".to_owned(),
            step_id: "step-1".to_owned(),
            runtime_id: "runtime-1".to_owned(),
            runtime_incarnation_id: "incarnation-1".to_owned(),
            provider_scope_id: "0123456789abcdef0123456789abcdef".to_owned(),
            admission_idempotency_key: "attempt-admission-1".to_owned(),
            request_digest: digest(b"admission request"),
            normalized_policy_digest: digest(b"policy"),
            pinned_input_set_digest: digest(b"inputs"),
            readable_root_set_digest: digest(b"readable roots"),
            writable_root_set_digest: digest(b"writable roots"),
        }
    }

    fn held_provider_scope() -> HeldProviderScopeIdentity {
        HeldProviderScopeIdentity {
            unit_name: "litecowork-attempt-0123456789abcdef0123456789abcdef.scope".to_owned(),
            leader_pid: 456,
            leader_start_time_ticks: 789,
            process_scope_digest: digest(b"exact cgroup scope"),
        }
    }

    fn preparation_receipt() -> PreparationAdmissionReceipt {
        PreparationAdmissionReceipt {
            receipt_id: "receipt-1".to_owned(),
            idempotency_key: "attempt-admission-1".to_owned(),
            request_digest: digest(b"admission request"),
            workspace_id: "workspace-1".to_owned(),
            task_id: "task-1".to_owned(),
            attempt_id: "attempt-1".to_owned(),
            environment_id: "env-1".to_owned(),
            runtime_id: "runtime-1".to_owned(),
            runtime_incarnation_id: "incarnation-1".to_owned(),
        }
    }

    #[test]
    fn preparation_journal_is_durable_private_and_visible_to_a_new_incarnation() {
        let temp = tempdir().unwrap();
        let journal = RuntimeLocalPreparationJournal::open(temp.path(), "runtime-1")
            .expect("private preparation journal");
        let intent = preparation_intent();
        journal
            .begin(intent.clone())
            .expect("write ahead of provider creation");

        let restarted = RuntimeLocalPreparationJournal::open(temp.path(), "runtime-1")
            .expect("same Runtime journal after restart");
        let loaded = restarted
            .load(&intent.attempt_id)
            .expect("read journal")
            .expect("durable intent remains visible");
        assert_eq!(loaded.intent, intent);
        assert_eq!(loaded.phase, PreparationJournalPhase::IntentWritten);
        let rendered =
            fs::read_to_string(restarted.record_path(&loaded.intent.attempt_id).unwrap())
                .expect("journal file");
        assert!(!rendered.contains(temp.path().to_string_lossy().as_ref()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(restarted.record_path(&loaded.intent.attempt_id).unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn preparation_journal_pending_scan_rejects_noncanonical_entry_names() {
        let temp = tempdir().unwrap();
        let journal = RuntimeLocalPreparationJournal::open(temp.path(), "runtime-1")
            .expect("private preparation journal");
        let intent = preparation_intent();
        journal.begin(intent.clone()).expect("begin");
        let canonical = journal.record_path(&intent.attempt_id).unwrap();
        let noncanonical = journal.directory.join("other-attempt.json");
        fs::rename(canonical, noncanonical).expect("rename to a noncanonical journal key");

        assert!(matches!(
            journal.list_pending(),
            Err(IsolationStoreError::InvalidRecord(_))
        ));
    }

    #[test]
    fn preparation_journal_reads_reject_oversized_entries_before_parsing() {
        let temp = tempdir().unwrap();
        let journal = RuntimeLocalPreparationJournal::open(temp.path(), "runtime-1")
            .expect("private preparation journal");
        let intent = preparation_intent();
        journal.begin(intent.clone()).expect("begin");
        let path = journal.record_path(&intent.attempt_id).unwrap();
        fs::write(&path, vec![b' '; MAX_PREPARATION_JOURNAL_ENTRY_BYTES + 1])
            .expect("replace with oversized journal record");

        for result in [
            journal.load(&intent.attempt_id).map(|_| ()),
            journal.list_pending().map(|_| ()),
        ] {
            assert!(matches!(
                result,
                Err(IsolationStoreError::InvalidRecord(reason)) if reason.contains("size limit")
            ));
        }
    }

    #[cfg(unix)]
    #[test]
    fn preparation_journal_pending_scan_rejects_symlink_entries() {
        use std::os::unix::fs::symlink;

        let temp = tempdir().unwrap();
        let journal = RuntimeLocalPreparationJournal::open(temp.path(), "runtime-1")
            .expect("private preparation journal");
        let intent = preparation_intent();
        journal.begin(intent.clone()).expect("begin");
        let canonical = journal.record_path(&intent.attempt_id).unwrap();
        let saved = journal.directory.join("saved.json");
        fs::rename(&canonical, &saved).expect("move original entry");
        symlink(&saved, &canonical).expect("replace canonical entry with symlink");

        let listed = journal.list_pending();
        assert!(
            matches!(listed, Err(IsolationStoreError::InvalidRecord(_))),
            "symlink entry returned an unexpected listing error: {listed:?}"
        );
        let loaded = journal.load(&intent.attempt_id);
        assert!(
            matches!(loaded, Err(IsolationStoreError::InvalidRecord(_))),
            "symlink entry returned an unexpected load error: {loaded:?}"
        );
    }

    #[test]
    fn preparation_journal_serializes_mutations_across_processes() {
        use std::{process::Command, thread, time::Duration};

        let temp = tempdir().unwrap();
        let journal =
            RuntimeLocalPreparationJournal::open(temp.path(), "runtime-1").expect("journal handle");
        let held_lock = journal.acquire_exclusive_lock().expect("hold journal lock");
        let started = temp.path().join("child-started");
        let done = temp.path().join("child-done");
        let mut child = Command::new(std::env::current_exe().expect("test executable"))
            .arg("--exact")
            .arg("environment_isolation::tests::preparation_journal_lock_child")
            .arg("--nocapture")
            .env("LITECOWORK_PREPARATION_JOURNAL_TEST_ROOT", temp.path())
            .spawn()
            .expect("start another process against the same journal");

        let started_at = std::time::Instant::now();
        while !started.exists() {
            if let Some(status) = child.try_wait().expect("inspect child test") {
                panic!("child test exited before reaching the journal: {status}");
            }
            assert!(started_at.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(10));
        }
        thread::sleep(Duration::from_millis(100));
        assert!(
            !done.exists(),
            "child mutation must wait for the journal lock"
        );

        drop(held_lock);
        let status = child.wait().expect("wait for journal child");
        assert!(status.success(), "child journal operation must succeed");
        assert!(done.exists(), "child mutation completes after lock release");
    }

    #[test]
    fn preparation_journal_lock_child() {
        let Some(root) = std::env::var_os("LITECOWORK_PREPARATION_JOURNAL_TEST_ROOT") else {
            return;
        };
        let root = PathBuf::from(root);
        let journal = RuntimeLocalPreparationJournal::open(&root, "runtime-1")
            .expect("open journal in child process");
        fs::write(root.join("child-started"), b"started").expect("signal before begin");
        journal
            .begin(preparation_intent())
            .expect("begin after acquiring cross-process lock");
        fs::write(root.join("child-done"), b"done").expect("signal completed begin");
    }

    #[test]
    fn preparation_journal_requires_exact_scope_receipt_and_one_shot_handoff_order() {
        let temp = tempdir().unwrap();
        let journal = RuntimeLocalPreparationJournal::open(temp.path(), "runtime-1")
            .expect("private preparation journal");
        let intent = preparation_intent();
        journal.begin(intent.clone()).expect("begin");
        assert!(matches!(
            journal.mark_launch_handoff_attempted(&intent.attempt_id),
            Err(IsolationStoreError::JournalTransition(_))
        ));
        journal
            .record_scope_held(&intent.attempt_id, held_provider_scope())
            .expect("bind exact held scope");

        let mut mismatched = preparation_receipt();
        mismatched.request_digest = digest(b"different request");
        assert!(matches!(
            journal.record_admission_receipt(&intent.attempt_id, mismatched),
            Err(IsolationStoreError::JournalConflict)
        ));
        journal
            .record_admission_receipt(&intent.attempt_id, preparation_receipt())
            .expect("record exact committed receipt");
        journal
            .mark_launch_handoff_attempted(&intent.attempt_id)
            .expect("persist one-shot intent before signaling runner");
        assert!(matches!(
            journal.mark_launch_handoff_attempted(&intent.attempt_id),
            Err(IsolationStoreError::JournalTransition(_))
        ));
    }

    #[test]
    fn preparation_recovery_never_guesses_when_receipt_lookup_is_unknown() {
        let temp = tempdir().unwrap();
        let journal = RuntimeLocalPreparationJournal::open(temp.path(), "runtime-1")
            .expect("private preparation journal");
        let intent = preparation_intent();
        journal.begin(intent.clone()).expect("begin");
        assert_eq!(
            journal
                .recovery_action(&intent.attempt_id, PreparationReceiptLookup::Unknown)
                .expect("recovery decision"),
            PreparationRecoveryAction::BlockUnknown
        );
        assert!(matches!(
            journal.recovery_action(
                &intent.attempt_id,
                PreparationReceiptLookup::DefinitelyAbsent
            ),
            Ok(PreparationRecoveryAction::InspectExactProviderScope { .. })
        ));
    }

    #[test]
    fn a_quiescence_observation_only_releases_the_exact_execution_identity() {
        let observation = QuiescenceObservation {
            environment_id: "env-1".to_owned(),
            runtime_id: "runtime-1".to_owned(),
            runtime_incarnation_id: "incarnation-1".to_owned(),
            execution_identity_digest: "sha256:aa".to_owned(),
            process_scope_digest: "sha256:bb".to_owned(),
            result: QuiescenceResult::Quiescent,
            observed_at_ms: 1_000,
        };
        assert_eq!(
            evaluate_quiescence(
                Some(&observation),
                "env-1",
                "runtime-1",
                "incarnation-1",
                "sha256:aa",
                "sha256:bb",
                2_000
            ),
            Ok(())
        );
        assert_eq!(
            evaluate_quiescence(
                Some(&observation),
                "env-1",
                "runtime-1",
                "incarnation-2",
                "sha256:aa",
                "sha256:bb",
                2_000
            ),
            Err(QuiescenceAdmissionError::RuntimeIncarnationMismatch)
        );
        assert_eq!(
            evaluate_quiescence(
                Some(&observation),
                "env-1",
                "runtime-1",
                "incarnation-1",
                "sha256:cc",
                "sha256:bb",
                2_000
            ),
            Err(QuiescenceAdmissionError::ExecutionIdentityMismatch)
        );
        assert_eq!(
            evaluate_quiescence(
                None,
                "env-1",
                "runtime-1",
                "incarnation-1",
                "sha256:aa",
                "sha256:bb",
                2_000
            ),
            Err(QuiescenceAdmissionError::ObservationMissing)
        );
    }

    #[test]
    fn an_unknown_quiescence_result_never_releases_a_writer() {
        let observation = QuiescenceObservation {
            environment_id: "env-1".to_owned(),
            runtime_id: "runtime-1".to_owned(),
            runtime_incarnation_id: "incarnation-1".to_owned(),
            execution_identity_digest: "sha256:aa".to_owned(),
            process_scope_digest: "sha256:bb".to_owned(),
            result: QuiescenceResult::Unknown,
            observed_at_ms: 1_000,
        };
        assert_eq!(
            evaluate_quiescence(
                Some(&observation),
                "env-1",
                "runtime-1",
                "incarnation-1",
                "sha256:aa",
                "sha256:bb",
                2_000
            ),
            Err(QuiescenceAdmissionError::ResultNotQuiescent)
        );
    }

    #[test]
    fn a_normalized_policy_digest_is_order_independent() {
        let left = normalized_policy_digest(&[
            "network=NONE".to_owned(),
            "filesystem=PRIVATE_COPY".to_owned(),
        ]);
        let right = normalized_policy_digest(&[
            "filesystem=PRIVATE_COPY".to_owned(),
            "network=NONE".to_owned(),
        ]);
        assert_eq!(left, right);
        assert_ne!(
            left,
            normalized_policy_digest(&["network=DEFAULT".to_owned()])
        );
    }

    #[test]
    fn a_structured_policy_digest_ignores_object_key_order() {
        let left = serde_json::json!({"filesystem": "PRIVATE_COPY", "network": "NONE"});
        let right = serde_json::json!({"network": "NONE", "filesystem": "PRIVATE_COPY"});
        assert_eq!(
            normalized_policy_digest_from_json(&left),
            normalized_policy_digest_from_json(&right)
        );
        assert_ne!(
            normalized_policy_digest_from_json(&left),
            normalized_policy_digest_from_json(&serde_json::json!({"network": "DEFAULT"}))
        );
    }

    #[test]
    fn the_local_provider_probe_is_truthful_about_what_it_cannot_observe() {
        let capabilities = probe_local_provider();
        assert!(!capabilities.operating_system.is_empty());
        let facts = facts_from_probe(&capabilities);
        assert_eq!(facts.filesystem_enforcement, EnforcementStatus::Unknown);
        assert_eq!(facts.process_tree_enforcement, EnforcementStatus::Unknown);
        assert_eq!(facts.network_enforcement, EnforcementStatus::Unknown);
        assert_eq!(facts.resource_limit_enforcement, EnforcementStatus::Unknown);
    }

    fn partial_held_observation() -> HeldScopeObservation {
        HeldScopeObservation {
            operating_system: "linux".to_owned(),
            operating_system_build: "6.8.0".to_owned(),
            filesystem_roots_enforced: true,
            process_tree_identity_rechecked: true,
            network_namespace_denied: false,
            resource_limits_matched: false,
        }
    }

    fn complete_held_observation() -> HeldScopeObservation {
        HeldScopeObservation {
            network_namespace_denied: true,
            resource_limits_matched: true,
            ..partial_held_observation()
        }
    }

    #[test]
    fn held_observation_facts_never_infer_unobserved_dimensions() {
        let facts = facts_from_held_observation(&partial_held_observation());
        assert_eq!(facts.filesystem_enforcement, EnforcementStatus::Enforced);
        assert_eq!(facts.process_tree_enforcement, EnforcementStatus::Enforced);
        assert_eq!(facts.network_enforcement, EnforcementStatus::Unknown);
        assert_eq!(facts.resource_limit_enforcement, EnforcementStatus::Unknown);
    }

    #[test]
    fn incomplete_held_observation_persists_but_admission_fails_closed() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = RuntimeLocalIsolationStore::open(temp.path(), "runtime-1", "incarnation-1")
            .expect("open store");
        let attestation = persist_attestation_from_held_observation(
            &store,
            &identity(),
            &prepared(),
            &partial_held_observation(),
            1_000,
            60_000,
        )
        .expect("persist incomplete observation");
        assert_eq!(
            store.load(&attestation.environment_id).expect("load"),
            Some(attestation.clone())
        );
        assert_eq!(
            evaluate_isolation_admission(Some(&attestation), &request(&attestation)),
            Err(IsolationAdmissionError::NetworkEnforcementMissing)
        );
    }

    #[test]
    fn complete_held_observation_persists_and_admits() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = RuntimeLocalIsolationStore::open(temp.path(), "runtime-1", "incarnation-1")
            .expect("open store");
        let attestation = persist_attestation_from_held_observation(
            &store,
            &identity(),
            &prepared(),
            &complete_held_observation(),
            1_000,
            60_000,
        )
        .expect("persist complete observation");
        assert_eq!(
            evaluate_isolation_admission(Some(&attestation), &request(&attestation)),
            Ok(())
        );
        assert_eq!(
            store.load(&attestation.environment_id).expect("load"),
            Some(attestation)
        );
    }

    #[test]
    fn find_current_for_task_returns_newest_unexpired_attestation() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = RuntimeLocalIsolationStore::open(temp.path(), "runtime-1", "incarnation-1")
            .expect("open store");
        let older = persist_attestation_from_held_observation(
            &store,
            &identity(),
            &prepared(),
            &complete_held_observation(),
            1_000,
            60_000,
        )
        .expect("persist older");
        let mut newer_identity = identity();
        newer_identity.environment_id = "environment-2".to_owned();
        let newer = persist_attestation_from_held_observation(
            &store,
            &newer_identity,
            &prepared(),
            &complete_held_observation(),
            2_000,
            60_000,
        )
        .expect("persist newer");
        let found = store
            .find_current_for_task("workspace-1", "task-1", 1_500)
            .expect("find");
        assert_eq!(found, Some(newer));
        assert_ne!(found.as_ref().map(|row| row.environment_id.as_str()), Some(older.environment_id.as_str()));
        assert!(
            store
                .find_current_for_task("workspace-1", "task-1", 70_000)
                .expect("expired scan")
                .is_none()
        );
    }
}
