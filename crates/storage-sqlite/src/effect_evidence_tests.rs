#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use serde_json::json;

    #[test]
    fn crash_recovery_marks_started_and_acknowledged_effects_ambiguous() {
        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        conn.execute_batch(
            "CREATE TABLE attempts (
                attempt_id TEXT PRIMARY KEY,
                runtime_id TEXT NOT NULL
             );
             CREATE TABLE effects (
                effect_id TEXT PRIMARY KEY,
                attempt_id TEXT NOT NULL,
                state TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                version INTEGER NOT NULL
             );
             INSERT INTO attempts (attempt_id, runtime_id) VALUES ('att-1', 'rt-1'), ('att-2', 'rt-other');
             INSERT INTO effects (effect_id, attempt_id, state, updated_at, version) VALUES
               ('eff-started', 'att-1', 'STARTED', '2026-12-18T00:00:00Z', 1),
               ('eff-ack', 'att-1', 'ACKNOWLEDGED', '2026-12-18T00:00:00Z', 1),
               ('eff-verified', 'att-1', 'VERIFIED', '2026-12-18T00:00:00Z', 1),
               ('eff-other-rt', 'att-2', 'STARTED', '2026-12-18T00:00:00Z', 1);",
        )
        .expect("seed attempts and effects");

        let updated = mark_inflight_effects_ambiguous_on_connection(
            &mut conn,
            "rt-1",
            "2026-12-18T00:05:00Z",
        )
        .expect("recover inflight effects");
        assert_eq!(updated, 2);

        let states: Vec<(String, String, i64)> = conn
            .prepare("SELECT effect_id, state, version FROM effects ORDER BY effect_id")
            .expect("prepare")
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .expect("query")
            .map(|r| r.expect("row"))
            .collect();
        assert_eq!(
            states,
            vec![
                ("eff-ack".to_owned(), "AMBIGUOUS".to_owned(), 2),
                ("eff-other-rt".to_owned(), "STARTED".to_owned(), 1),
                ("eff-started".to_owned(), "AMBIGUOUS".to_owned(), 2),
                ("eff-verified".to_owned(), "VERIFIED".to_owned(), 1),
            ]
        );
    }

    fn effect() -> EffectRecord {
        EffectRecord {
            effect_id: "effect-1".into(),
            task_id: "task-1".into(),
            attempt_id: "attempt-1".into(),
            capability_ref: None,
            operation: "file.write".into(),
            target: json!("workspace-file"),
            idempotency_key: Some("key-1".into()),
            state: EffectState::Proposed,
            request_digest: format!("sha256:{}", "a".repeat(64)),
            capability_invocation_id: "inv-1".into(),
            execution_method: domain_effects::ExecutionMethod::DeterministicLocal,
            dispatch_ordinal: 0,
            result_ref: None,
            observed_state: None,
            verification_ref: None,
            created_at: "2026-10-08T00:00:00Z".into(),
            updated_at: "2026-10-08T00:00:00Z".into(),
            version: 1,
        }
    }

    fn metadata() -> EffectTransitionMetadata {
        EffectTransitionMetadata {
            result_ref: None,
            observed_state: None,
            observation_evidence_ref: None,
            verification_ref: None,
            retry_authorization: None,
            failure_code: None,
            failure_retryable: None,
            failure_digest: None,
            ambiguity_reason_digest: None,
        }
    }

    fn verification_freshness_db(
        current_spec_revision: i64,
        run_spec_revision: i64,
        current_resource_revision: Option<&str>,
        run_input_revision: Option<&str>,
        conflicting_head: bool,
    ) -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch(
            "CREATE TABLE tasks(task_id TEXT, workspace_id TEXT, current_spec_revision INTEGER);
             CREATE TABLE evidence(evidence_id TEXT, task_id TEXT, level TEXT, subject_ref TEXT, producer_json TEXT, verification_run_id TEXT);
             CREATE TABLE verification_runs(verification_run_id TEXT, task_id TEXT, status TEXT, verifier_kind TEXT, evidence_refs_json TEXT, task_spec_revision INTEGER, subject_refs_json TEXT, inputs_json TEXT);
             CREATE TABLE resources(workspace_id TEXT, resource_id TEXT, current_revision_id TEXT);
             CREATE TABLE resource_revisions(resource_revision_id TEXT, resource_id TEXT);
             CREATE TABLE resource_revision_parents(resource_id TEXT, child_revision_id TEXT, parent_revision_id TEXT);",
        ).unwrap();
        connection
            .execute(
                "INSERT INTO tasks VALUES ('task-1', 'workspace-1', ?1)",
                [current_spec_revision],
            )
            .unwrap();
        connection.execute(
            "INSERT INTO evidence VALUES ('evidence-1', 'task-1', 'VERIFIED', 'effect:effect-1', '{\"service_id\":\"verifier-1\"}', 'run-1')",
            [],
        ).unwrap();
        let inputs = match run_input_revision {
            Some(revision) => json!([{
                "resource_ref": {
                    "workspace_id": "workspace-1",
                    "resource_id": "resource-1",
                    "revision_id": revision,
                },
                "consumed_digest": null,
            }]),
            None => json!([]),
        };
        connection.execute(
            "INSERT INTO verification_runs VALUES ('run-1', 'task-1', 'PASSED', 'verifier-1', '[\"evidence-1\"]', ?1, '[]', ?2)",
            params![run_spec_revision, inputs.to_string()],
        ).unwrap();
        if let Some(revision) = current_resource_revision {
            connection
                .execute(
                    "INSERT INTO resources VALUES ('workspace-1', 'resource-1', ?1)",
                    [revision],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO resource_revisions VALUES (?1, 'resource-1')",
                    [revision],
                )
                .unwrap();
        }
        if let Some(revision) = run_input_revision {
            connection
                .execute(
                    "INSERT OR IGNORE INTO resource_revisions VALUES (?1, 'resource-1')",
                    [revision],
                )
                .unwrap();
        }
        if conflicting_head {
            connection
                .execute(
                    "INSERT INTO resource_revisions VALUES ('revision-other-head', 'resource-1')",
                    [],
                )
                .unwrap();
        }
        connection
    }

    #[test]
    fn proposed_event_payload_matches_zero_dispatch_ordinal_schema() {
        let payload = effect_event_payload(&effect(), None, EffectState::Proposed, None);
        assert_eq!(payload["dispatch_ordinal"], 0);
        assert_eq!(payload["capability_invocation_id"], "inv-1");
    }

    #[test]
    fn sqlite_proposal_validation_accepts_closed_file_replacement_target() {
        let mut proposal = effect();
        proposal.target = json!({
            "kind": "FILE_REPLACEMENT",
            "workspace_root_id": "root-1",
            "target_relative_path": "src/main.rs",
            "base_revision_digest": format!("sha256:{}", "b".repeat(64)),
            "content": {
                "workspace_id": "workspace-1",
                "resource_id": "resource-1",
                "revision_id": "revision-1"
            },
            "content_digest": format!("sha256:{}", "c".repeat(64)),
            "content_bytes": 0,
            "plan_action_digest": format!("sha256:{}", "d".repeat(64))
        });
        let command = ProposeEffectCommit {
            workspace_id: "workspace-1".to_owned(),
            runtime_id: "runtime-1".to_owned(),
            runtime_incarnation_id: "incarnation-1".to_owned(),
            request_id: "request-1".to_owned(),
            fence: EffectFenceBinding {
                lease_id: "lease-1".to_owned(),
                epoch: 1,
                fencing_token_digest: format!("sha256:{}", "e".repeat(64)),
            },
            effect: proposal,
            event: EffectEvidenceEventContext {
                event_id: "event-1".to_owned(),
                origin_runtime_id: "runtime-1".to_owned(),
                origin_runtime_incarnation_id: "incarnation-1".to_owned(),
                hlc_timestamp: "2026-10-08T00:00:00Z".to_owned(),
                correlation_id: "correlation-1".to_owned(),
                causation_id: None,
                recorded_at: "2026-10-08T00:00:00Z".to_owned(),
            },
        };

        assert!(validate_proposal(&command).is_ok());
    }

    #[test]
    fn invocation_match_rejects_missing_effect_capability_identity() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE capability_invocations(
                    invocation_id TEXT, workspace_id TEXT, task_id TEXT, attempt_id TEXT,
                    request_digest TEXT, execution_method TEXT, idempotency_key TEXT,
                    operation TEXT, capability_ref_json TEXT
                 );
                 INSERT INTO capability_invocations VALUES (
                    'inv-1','workspace-1','task-1','attempt-1',
                    'sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
                    'DETERMINISTIC_LOCAL','key-1','file.write',
                    '{\"capability_id\":\"files.write\",\"digest\":\"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\"}'
                 );",
            )
            .unwrap();
        let mut effect = effect();
        effect.capability_ref = None;

        let result = validate_invocation_match(&connection, "workspace-1", &effect);

        assert!(
            result.is_err(),
            "missing capability identity must fail closed"
        );
    }

    #[test]
    fn live_fence_rejects_attempt_grant_for_another_capability_identity() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE tasks(task_id TEXT, workspace_id TEXT, status TEXT);
                 CREATE TABLE steps(step_id TEXT, task_id TEXT, current_attempt_id TEXT, status TEXT);
                 CREATE TABLE attempts(task_id TEXT, attempt_id TEXT, step_id TEXT, status TEXT,
                    execution_lease_id TEXT, runtime_id TEXT, runtime_incarnation_id TEXT);
                 CREATE TABLE execution_leases(lease_id TEXT, task_id TEXT, step_id TEXT, attempt_id TEXT,
                    runtime_id TEXT, runtime_incarnation_id TEXT, epoch INTEGER, fencing_token_digest TEXT,
                    state TEXT, expires_at TEXT);
                 CREATE TABLE capability_invocations(invocation_id TEXT, workspace_id TEXT, scope_kind TEXT,
                    task_id TEXT, attempt_id TEXT, status TEXT, effect_id TEXT, capability_grant_id TEXT,
                    operation TEXT, capability_ref_json TEXT);
                 CREATE TABLE capability_grants(capability_grant_id TEXT, scope_kind TEXT, task_id TEXT,
                    attempt_id TEXT, status TEXT, expires_at TEXT, allowed_operations_json TEXT,
                    capability_ref_json TEXT);
                 INSERT INTO tasks VALUES ('task-1','workspace-1','RUNNING');
                 INSERT INTO steps VALUES ('step-1','task-1','attempt-1','RUNNING');
                 INSERT INTO attempts VALUES ('task-1','attempt-1','step-1','RUNNING','lease-1','runtime-1','incarnation-1');
                 INSERT INTO execution_leases VALUES ('lease-1','task-1','step-1','attempt-1','runtime-1','incarnation-1',7,
                    'sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc','ACTIVE','2099-01-01T00:00:00Z');
                 INSERT INTO capability_invocations VALUES ('inv-1','workspace-1','ATTEMPT_EXECUTION','task-1','attempt-1',
                    'CREATED',NULL,'grant-1','file.write',
                    '{\"capability_id\":\"files.write\",\"digest\":\"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"}');
                 INSERT INTO capability_grants VALUES ('grant-1','ATTEMPT_EXECUTION','task-1','attempt-1','ACTIVE',NULL,
                    '[\"file.write\"]',
                    '{\"capability_id\":\"other.capability\",\"digest\":\"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\"}');",
            )
            .unwrap();
        let fence = EffectFenceBinding {
            lease_id: "lease-1".to_owned(),
            epoch: 7,
            fencing_token_digest: format!("sha256:{}", "c".repeat(64)),
        };

        let result = validate_live_fence(
            &connection,
            "workspace-1",
            "runtime-1",
            "incarnation-1",
            "task-1",
            "attempt-1",
            "inv-1",
            &fence,
        );

        assert!(
            result.is_err(),
            "an operation grant cannot authorize another capability"
        );
    }

    #[test]
    fn observed_transition_requires_evidence_reference() {
        let started = effect()
            .transition(EffectState::Started, "2026-10-08T00:00:01Z".into())
            .unwrap();
        let acknowledged = started
            .transition(EffectState::Acknowledged, "2026-10-08T00:00:02Z".into())
            .unwrap();
        let error = apply_transition(
            &acknowledged,
            &EffectState::Observed,
            &metadata(),
            "2026-10-08T00:00:03Z".into(),
        )
        .unwrap_err();
        assert!(matches!(error, StoreError::Invalid(_)));
    }

    #[test]
    fn failure_and_ambiguity_events_require_safe_provenance() {
        let mut failed_metadata = metadata();
        failed_metadata.failure_code = Some("AGENT_UNAVAILABLE".into());
        failed_metadata.failure_retryable = Some(true);
        let failed = apply_transition(
            &effect(),
            &EffectState::Failed,
            &failed_metadata,
            "2026-10-08T00:00:01Z".into(),
        )
        .unwrap();
        let payload = effect_event_payload(
            &failed,
            Some(EffectState::Proposed),
            EffectState::Failed,
            Some(&failed_metadata),
        );
        assert_eq!(payload["failure_code"], "AGENT_UNAVAILABLE");
        assert_eq!(payload["failure_retryable"], true);

        let started = effect()
            .transition(EffectState::Started, "2026-10-08T00:00:01Z".into())
            .unwrap();
        let mut ambiguous_metadata = metadata();
        ambiguous_metadata.ambiguity_reason_digest = Some(format!("sha256:{}", "d".repeat(64)));
        let ambiguous = apply_transition(
            &started,
            &EffectState::Ambiguous,
            &ambiguous_metadata,
            "2026-10-08T00:00:02Z".into(),
        )
        .unwrap();
        let payload = effect_event_payload(
            &ambiguous,
            Some(EffectState::Started),
            EffectState::Ambiguous,
            Some(&ambiguous_metadata),
        );
        assert_eq!(
            payload["ambiguity_reason_digest"],
            format!("sha256:{}", "d".repeat(64))
        );
    }

    #[test]
    fn runtime_cannot_submit_observed_or_verified_evidence_or_claim_another_producer() {
        let mut evidence = EvidenceRecord {
            evidence_id: "evidence-1".into(),
            task_id: "task-1".into(),
            subject_ref: "effect:effect-1".into(),
            level: EvidenceLevel::Reported,
            kind: "provider_result".into(),
            producer: json!({"principal_id":"runtime:runtime-1:inc-1","kind":"RUNTIME"}),
            payload_ref: None,
            payload_digest: None,
            created_at: "2026-10-08T00:00:00Z".into(),
            verification_run_id: None,
        };
        assert!(validate_evidence_producer("runtime-1", "inc-1", &evidence).is_ok());
        evidence.verification_run_id = Some("verifier-run-1".into());
        assert!(validate_evidence_producer("runtime-1", "inc-1", &evidence).is_err());
        evidence.verification_run_id = None;
        evidence.level = EvidenceLevel::Verified;
        assert!(validate_evidence_producer("runtime-1", "inc-1", &evidence).is_err());
        evidence.level = EvidenceLevel::Reported;
        evidence.producer = json!({"service_id":"forged-verifier"});
        assert!(validate_evidence_producer("runtime-1", "inc-1", &evidence).is_err());
    }

    #[test]
    fn replay_response_is_marked_as_replayed() {
        let mut response = CommittedEvidence {
            evidence: EvidenceRecord {
                evidence_id: "evidence-1".into(),
                task_id: "task-1".into(),
                subject_ref: "task:task-1".into(),
                level: EvidenceLevel::Reported,
                kind: "report".into(),
                producer: json!({"service_id":"test"}),
                payload_ref: None,
                payload_digest: None,
                created_at: "2026-10-08T00:00:00Z".into(),
                verification_run_id: None,
            },
            event: storage_core::DomainEvent {
                event_id: "event-1".into(),
                workspace_id: "workspace-1".into(),
                entity_type: "Evidence".into(),
                entity_id: "evidence-1".into(),
                origin_runtime_id: "runtime-1".into(),
                origin_sequence: 1,
                entity_revision: 1,
                hlc_timestamp: "2026-10-08T00:00:00Z".into(),
                correlation_id: "corr-1".into(),
                causation_id: None,
                schema_version: 1,
                event_type: "evidence.created.v1".into(),
                payload: json!({}),
                aggregate_state_ref: storage_core::AggregateStateRef {
                    blob: storage_core::BlobRef {
                        digest: format!("sha256:{}", "b".repeat(64)),
                        size_bytes: 1,
                        media_type: "application/json".into(),
                    },
                    entity_revision: 1,
                    record_schema_version: 1,
                },
                recorded_at: "2026-10-08T00:00:00Z".into(),
                payload_digest: format!("sha256:{}", "c".repeat(64)),
            },
            replayed: false,
        };
        response.set_replayed();
        assert!(response.replayed);
    }

    #[test]
    fn evidence_row_preserves_verification_run_binding() {
        let connection = Connection::open_in_memory().expect("in-memory SQLite");
        connection
            .execute_batch(
                "CREATE TABLE evidence(evidence_id TEXT, task_id TEXT, subject_ref TEXT, level TEXT, kind TEXT, producer_json TEXT, payload_ref_json TEXT, payload_digest TEXT, created_at TEXT, verification_run_id TEXT);
                 INSERT INTO evidence VALUES ('evidence-1','task-1','task:task-1','REPORTED','report','{\"service_id\":\"verifier-1\"}',NULL,NULL,'2026-10-08T00:00:00Z','verification-1');",
            )
            .expect("evidence row fixture");
        let row = connection
            .query_row(
                "SELECT evidence_id,task_id,subject_ref,level,kind,producer_json,payload_ref_json,payload_digest,created_at,verification_run_id FROM evidence",
                [],
                read_evidence_row,
            )
            .expect("read Evidence row");
        let evidence = parse_evidence_row(row).expect("parse Evidence row");

        assert_eq!(
            evidence.verification_run_id.as_deref(),
            Some("verification-1")
        );
    }

    #[test]
    fn stale_task_spec_verification_cannot_verify_effect() {
        let connection = verification_freshness_db(2, 1, None, None, false);
        assert!(
            validate_verification_evidence(&connection, "workspace-1", &effect(), "evidence-1")
                .is_err()
        );
    }

    #[test]
    fn changed_input_head_invalidates_verification_for_effect() {
        let connection = verification_freshness_db(
            2,
            2,
            Some("revision-current"),
            Some("revision-verified"),
            false,
        );
        assert!(
            validate_verification_evidence(&connection, "workspace-1", &effect(), "evidence-1")
                .is_err()
        );
    }

    #[test]
    fn current_task_spec_and_input_head_allow_exact_verification_evidence() {
        let connection = verification_freshness_db(
            2,
            2,
            Some("revision-current"),
            Some("revision-current"),
            false,
        );
        connection
            .execute(
                "UPDATE verification_runs SET subject_refs_json=?1 WHERE verification_run_id='run-1'",
                [json!([{
                    "workspace_id":"workspace-1",
                    "resource_id":"resource-1",
                    "revision_id":"revision-current"
                }]).to_string()],
            )
            .expect("pin current verifier subject");
        assert!(
            validate_verification_evidence(&connection, "workspace-1", &effect(), "evidence-1")
                .is_ok()
        );
    }

    #[test]
    fn evidence_bound_to_another_verification_run_cannot_verify_effect() {
        let connection = verification_freshness_db(2, 2, None, None, false);
        connection
            .execute(
                "UPDATE evidence SET verification_run_id='other-run' WHERE evidence_id='evidence-1'",
                [],
            )
            .expect("simulate evidence from a different run");
        assert!(
            validate_verification_evidence(&connection, "workspace-1", &effect(), "evidence-1")
                .is_err()
        );
    }

    #[test]
    fn stale_verification_subject_cannot_verify_effect() {
        let connection = verification_freshness_db(2, 2, Some("revision-current"), None, false);
        connection
            .execute(
                "INSERT INTO resource_revisions VALUES ('revision-source-old', 'resource-1')",
                [],
            )
            .expect("old subject revision exists");
        connection
            .execute(
                "INSERT INTO resource_revision_parents VALUES ('resource-1','revision-current','revision-source-old')",
                [],
            )
            .expect("current subject revision descends from old one");
        connection
            .execute(
                "UPDATE verification_runs SET subject_refs_json=?1 WHERE verification_run_id='run-1'",
                [json!([{
                    "workspace_id":"workspace-1",
                    "resource_id":"resource-1",
                    "revision_id":"revision-source-old"
                }]).to_string()],
            )
            .expect("pin stale verifier subject");

        assert!(
            validate_verification_evidence(&connection, "workspace-1", &effect(), "evidence-1")
                .is_err()
        );
    }

    #[test]
    fn conflicted_resource_heads_invalidate_verification_for_effect() {
        let connection = verification_freshness_db(
            2,
            2,
            Some("revision-current"),
            Some("revision-current"),
            true,
        );
        assert!(
            validate_verification_evidence(&connection, "workspace-1", &effect(), "evidence-1")
                .is_err()
        );
    }
}
