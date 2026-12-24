#[cfg(test)]
mod tests {
    use super::*;

    fn running_run() -> VerificationRunRecord {
        VerificationRunRecord {
            verification_run_id: "verify-1".into(),
            task_id: "task-1".into(),
            criterion_id: "criterion-1".into(),
            task_spec_revision: 7,
            criterion_digest: format!("sha256:{}", "a".repeat(64)),
            verifier_kind: "test-runner".into(),
            verifier_version: "1.2.3".into(),
            subject_refs: vec![],
            inputs: vec![],
            status: VerificationRunStatus::Running,
            evidence_refs: vec![],
            started_at: Some("2026-10-16T11:00:00Z".into()),
            completed_at: None,
            version: 2,
            failure_code: None,
        }
    }

    #[test]
    fn started_v1_payload_omits_the_v2_failure_code_field() {
        let payload = run_payload(&running_run(), None);

        assert_eq!(payload["status"], "RUNNING");
        assert_eq!(payload["aggregate_version"], 2);
        assert!(payload.get("failure_code").is_none());
    }

    #[test]
    fn failed_v2_payload_contains_only_the_typed_failure_code() {
        let mut run = running_run();
        run.status = VerificationRunStatus::Inconclusive;
        run.completed_at = Some("2026-10-16T11:01:00Z".into());
        run.version = 3;
        run.failure_code = Some(VerificationFailureCode::Timeout);
        let payload = run_payload(&run, run.failure_code);

        assert_eq!(payload["status"], "INCONCLUSIVE");
        assert_eq!(payload["failure_code"], "TIMEOUT");
        let encoded = serde_json::to_string(&payload).expect("payload serializes");
        assert!(!encoded.contains("raw verifier output"));
    }

    #[test]
    fn verifier_evidence_must_bind_to_the_exact_task_run_identity_and_subject() {
        let subject = VerificationResourceRef {
            workspace_id: "workspace-1".into(),
            resource_id: "resource-1".into(),
            revision_id: "revision-4".into(),
        };
        let mut run = running_run();
        run.subject_refs = vec![subject];
        let evidence = domain_effects::EvidenceRecord {
            evidence_id: "evidence-1".into(),
            task_id: run.task_id.clone(),
            subject_ref: "resource://workspace-1/resource-1@revision-4".into(),
            level: domain_effects::EvidenceLevel::Verified,
            kind: "criterion-check".into(),
            producer: json!({"service_id":"test-runner"}),
            payload_ref: Some(json!({
                "workspace_id":"workspace-1",
                "resource_id":"resource-1",
                "revision_id":"revision-4"
            })),
            payload_digest: Some(format!("sha256:{}", "b".repeat(64))),
            verification_run_id: None,
            created_at: "2026-10-16T11:00:01Z".into(),
        };

        assert!(validate_verifier_evidence(&run, "test-runner", &evidence).is_ok());

        let mut wrong_task = evidence.clone();
        wrong_task.task_id = "another-task".into();
        assert!(validate_verifier_evidence(&run, "test-runner", &wrong_task).is_err());

        let mut wrong_verifier = evidence.clone();
        wrong_verifier.producer = json!({"service_id":"another-verifier"});
        assert!(validate_verifier_evidence(&run, "test-runner", &wrong_verifier).is_err());

        let mut wrong_subject = evidence.clone();
        wrong_subject.subject_ref = "resource://workspace-1/resource-1@other-revision".into();
        assert!(validate_verifier_evidence(&run, "test-runner", &wrong_subject).is_err());

        let mut wrong_run = evidence;
        wrong_run.verification_run_id = Some("other-run".into());
        assert!(validate_verifier_evidence(&run, "test-runner", &wrong_run).is_err());

        let mut wrong_payload = wrong_task.clone();
        wrong_payload.task_id = run.task_id.clone();
        wrong_payload.payload_ref = Some(json!({
            "workspace_id":"workspace-1",
            "resource_id":"resource-1",
            "revision_id":"stale-revision"
        }));
        assert!(validate_verifier_evidence(&run, "test-runner", &wrong_payload).is_err());
    }

    #[test]
    fn passing_run_atomically_commits_verifier_evidence_and_both_events() {
        let mut connection = verification_settlement_fixture();
        let criterion = json!({"criterion_id":"criterion-1","description":"check"});
        let mut run = running_run();
        run.criterion_digest = digest(&canonical_json(&criterion).unwrap());
        connection
            .execute(
                "UPDATE verification_runs SET criterion_digest=?1 WHERE verification_run_id='verify-1'",
                [run.criterion_digest.as_str()],
            )
            .expect("pin exact criterion digest");
        let evidence = verifier_evidence(&run);
        let settled = run
            .finish(
                VerificationRunStatus::Passed,
                vec![evidence.evidence_id.clone()],
                None,
                "2026-10-16T11:00:01Z".into(),
            )
            .expect("pass run with evidence");
        let context = verification_event_context("completion-event");
        let command = SettleVerificationRunCommit {
            workspace_id: "workspace-1".into(),
            actor: VerificationRunActor {
                owner_principal_id: "owner-1".into(),
                verifier_service_id: "test-runner".into(),
            },
            request_id: "settle-request-1".into(),
            verification_run_id: run.verification_run_id.clone(),
            expected_version: run.version,
            next_status: VerificationRunStatus::Passed,
            evidence_refs: vec![evidence.evidence_id.clone()],
            verified_evidence: vec![evidence],
            failure_code: None,
            event: context,
        };
        let run_state_ref = test_state_ref("verification-run", settled.version);
        let evidence_state_ref = test_state_ref("evidence", 1);
        let evidence = command.verified_evidence[0].clone();
        let evidence_event = verification_evidence_event(
            "workspace-1",
            &evidence,
            &verification_event_context("completion-event"),
        );

        let prepared_evidence = vec![(evidence, evidence_state_ref, evidence_event)];
        let result = settle_transaction(
            &mut connection,
            command.clone(),
            run.clone(),
            settled.clone(),
            run_state_ref.clone(),
            prepared_evidence.clone(),
        )
        .expect("settle verified run");

        assert_eq!(result.run.status, VerificationRunStatus::Passed);
        let stored: (String, String, String) = connection
            .query_row(
                "SELECT level,verification_run_id,producer_json FROM evidence WHERE evidence_id='evidence-1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("read committed Evidence");
        assert_eq!(stored.0, "VERIFIED");
        assert_eq!(stored.1, "verify-1");
        assert_eq!(
            serde_json::from_str::<Value>(&stored.2).unwrap()["service_id"],
            "test-runner"
        );
        let event_count: i64 = connection
            .query_row("SELECT COUNT(*) FROM domain_events", [], |row| row.get(0))
            .expect("count transaction events");
        assert_eq!(event_count, 2);
        let replay = settle_transaction(
            &mut connection,
            command,
            run,
            settled,
            run_state_ref,
            prepared_evidence,
        )
        .expect("replay lost settlement response");
        assert!(replay.replayed);
        let evidence_count: i64 = connection
            .query_row("SELECT COUNT(*) FROM evidence", [], |row| row.get(0))
            .expect("count bound Evidence after replay");
        assert_eq!(evidence_count, 1);
        let replay_event_count: i64 = connection
            .query_row("SELECT COUNT(*) FROM domain_events", [], |row| row.get(0))
            .expect("count events after replay");
        assert_eq!(replay_event_count, 2);
    }

    #[test]
    fn cancelled_run_closes_durably_without_verified_evidence() {
        let mut connection = verification_settlement_fixture();
        let criterion = json!({"criterion_id":"criterion-1","description":"check"});
        let mut run = running_run();
        run.criterion_digest = digest(&canonical_json(&criterion).unwrap());
        connection
            .execute(
                "UPDATE verification_runs SET criterion_digest=?1 WHERE verification_run_id='verify-1'",
                [run.criterion_digest.as_str()],
            )
            .expect("pin exact criterion digest");
        connection
            .execute(
                "UPDATE tasks SET status='CANCEL_REQUESTED' WHERE task_id='task-1'",
                [],
            )
            .expect("request Task cancellation");

        let completed_at = "2026-10-16T11:00:01Z";
        let settled = run
            .finish(
                VerificationRunStatus::Inconclusive,
                vec![],
                Some(VerificationFailureCode::TaskCancelled),
                completed_at.into(),
            )
            .expect("close cancelled verifier run with typed outcome");
        let command = SettleVerificationRunCommit {
            workspace_id: "workspace-1".into(),
            actor: VerificationRunActor {
                owner_principal_id: "owner-1".into(),
                verifier_service_id: "test-runner".into(),
            },
            request_id: "settle-cancelled-request".into(),
            verification_run_id: run.verification_run_id.clone(),
            expected_version: run.version,
            next_status: VerificationRunStatus::Inconclusive,
            evidence_refs: vec![],
            verified_evidence: vec![],
            failure_code: Some(VerificationFailureCode::TaskCancelled),
            event: verification_event_context("cancelled-completion-event"),
        };
        let run_state_ref = test_state_ref("verification-run", settled.version);

        let result = settle_transaction(
            &mut connection,
            command.clone(),
            run.clone(),
            settled.clone(),
            run_state_ref.clone(),
            vec![],
        )
        .expect("persist cancelled run closure");

        assert_eq!(result.run.status, VerificationRunStatus::Inconclusive);
        assert_eq!(
            result.run.failure_code,
            Some(VerificationFailureCode::TaskCancelled)
        );
        let persisted: (String, Option<String>, Option<String>, i64) = connection
            .query_row(
                "SELECT status,failure_code,completed_at,version FROM verification_runs WHERE verification_run_id='verify-1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .expect("read settled cancelled run");
        assert_eq!(
            persisted,
            (
                "INCONCLUSIVE".into(),
                Some("TASK_CANCELLED".into()),
                Some(completed_at.into()),
                3,
            )
        );
        let evidence_count: i64 = connection
            .query_row("SELECT COUNT(*) FROM evidence", [], |row| row.get(0))
            .expect("count verifier Evidence");
        assert_eq!(
            evidence_count, 0,
            "cancellation cannot create VERIFIED Evidence"
        );
        let completion_events: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM domain_events WHERE event_id='cancelled-completion-event' AND type='verification.completed.v2'",
                [],
                |row| row.get(0),
            )
            .expect("count completion event");
        assert_eq!(completion_events, 1);
        let receipts: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM request_dedup WHERE principal_id=?1 AND request_id=?2",
                params![
                    runtime_principal("runtime-1", "incarnation-1"),
                    "settle-cancelled-request"
                ],
                |row| row.get(0),
            )
            .expect("count cancellation receipt");
        assert_eq!(receipts, 1);

        let replay = settle_transaction(
            &mut connection,
            command,
            run,
            settled,
            run_state_ref,
            vec![],
        )
        .expect("replay lost cancellation response");
        assert!(replay.replayed);
        let event_count: i64 = connection
            .query_row("SELECT COUNT(*) FROM domain_events", [], |row| row.get(0))
            .expect("count events after replay");
        assert_eq!(event_count, 1, "exact replay cannot append another event");
    }

    #[test]
    fn completion_evaluator_rejects_unbound_or_stale_verifier_results() {
        use domain_effects::{
            CompletionBlocker, RequiredVerificationCriterion, assess_completion_with_evidence,
        };

        fn assert_criterion_blocked(assessment: domain_effects::CompletionAssessment) {
            assert!(!assessment.eligible);
            assert_eq!(
                assessment.blockers,
                vec![CompletionBlocker::CriterionUnverified(
                    "criterion-1".to_owned()
                )]
            );
        }

        let criterion = RequiredVerificationCriterion {
            criterion_id: "criterion-1".to_owned(),
            task_spec_revision: 7,
            criterion_digest: format!("sha256:{}", "a".repeat(64)),
        };
        let run = VerificationRunRecord {
            verification_run_id: "verification-run-1".to_owned(),
            task_id: "task-1".to_owned(),
            criterion_id: criterion.criterion_id.clone(),
            task_spec_revision: criterion.task_spec_revision,
            criterion_digest: criterion.criterion_digest.clone(),
            verifier_kind: "test-runner".to_owned(),
            verifier_version: "1.2.3".to_owned(),
            subject_refs: vec![VerificationResourceRef {
                workspace_id: "workspace-1".to_owned(),
                resource_id: "resource-1".to_owned(),
                revision_id: "revision-1".to_owned(),
            }],
            inputs: vec![],
            status: VerificationRunStatus::Passed,
            evidence_refs: vec!["evidence-1".to_owned()],
            started_at: Some("2026-10-20T10:00:00Z".to_owned()),
            completed_at: Some("2026-10-20T10:00:01Z".to_owned()),
            version: 3,
            failure_code: None,
        };
        let evidence = EvidenceRecord {
            evidence_id: "evidence-1".to_owned(),
            task_id: "task-1".to_owned(),
            subject_ref: "resource://workspace-1/resource-1@revision-1".to_owned(),
            level: EvidenceLevel::Verified,
            kind: "criterion-check".to_owned(),
            producer: json!({"service_id": "test-runner"}),
            payload_ref: None,
            payload_digest: None,
            verification_run_id: Some("verification-run-1".to_owned()),
            created_at: "2026-10-20T10:00:01Z".to_owned(),
        };

        let accepted = assess_completion_with_evidence(
            "task-1",
            std::slice::from_ref(&criterion),
            std::slice::from_ref(&run),
            std::slice::from_ref(&evidence),
            0,
            0,
            0,
        );
        assert!(
            accepted.eligible,
            "exact PASSED run plus bound VERIFIED Evidence satisfies the criterion"
        );
        assert!(accepted.blockers.is_empty());

        // An agent report or a still-running verifier cannot satisfy a criterion.
        let mut not_passed = run.clone();
        not_passed.status = VerificationRunStatus::Running;
        not_passed.evidence_refs.clear();
        not_passed.completed_at = None;
        not_passed.version = 2;
        assert_criterion_blocked(assess_completion_with_evidence(
            "task-1",
            std::slice::from_ref(&criterion),
            &[not_passed],
            std::slice::from_ref(&evidence),
            0,
            0,
            0,
        ));

        // The run must be pinned to the current criterion digest, not a stale revision.
        let mut stale_criterion = criterion.clone();
        stale_criterion.criterion_digest = format!("sha256:{}", "b".repeat(64));
        assert_criterion_blocked(assess_completion_with_evidence(
            "task-1",
            &[stale_criterion.clone()],
            std::slice::from_ref(&run),
            std::slice::from_ref(&evidence),
            0,
            0,
            0,
        ));

        // Only VERIFIED Evidence counts; REPORTED or OBSERVED cannot close completion.
        for level in [EvidenceLevel::Reported, EvidenceLevel::Observed] {
            let mut unverified = evidence.clone();
            unverified.level = level;
            assert_criterion_blocked(assess_completion_with_evidence(
                "task-1",
                std::slice::from_ref(&criterion),
                std::slice::from_ref(&run),
                &[unverified],
                0,
                0,
                0,
            ));
        }

        // Evidence bound to another run cannot be reused for this run.
        let mut other_run = evidence.clone();
        other_run.verification_run_id = Some("verification-run-other".to_owned());
        assert_criterion_blocked(assess_completion_with_evidence(
            "task-1",
            std::slice::from_ref(&criterion),
            std::slice::from_ref(&run),
            &[other_run],
            0,
            0,
            0,
        ));

        // Evidence must name a subject the run actually pinned.
        let mut unpinned_subject = evidence.clone();
        unpinned_subject.subject_ref =
            "resource://workspace-1/resource-1@revision-other".to_owned();
        assert_criterion_blocked(assess_completion_with_evidence(
            "task-1",
            std::slice::from_ref(&criterion),
            std::slice::from_ref(&run),
            &[unpinned_subject],
            0,
            0,
            0,
        ));

        // Binding must be exact: extra Evidence attached to the run but not listed
        // in its evidence_refs rejects the run instead of being silently ignored.
        let mut extra_bound = evidence.clone();
        extra_bound.evidence_id = "evidence-2".to_owned();
        assert_criterion_blocked(assess_completion_with_evidence(
            "task-1",
            std::slice::from_ref(&criterion),
            std::slice::from_ref(&run),
            &[evidence.clone(), extra_bound],
            0,
            0,
            0,
        ));
    }

    fn verification_settlement_fixture() -> Connection {
        let connection = Connection::open_in_memory().expect("in-memory verification DB");
        connection
            .execute_batch(
                "CREATE TABLE workspaces(workspace_id TEXT, owner_principal_id TEXT, status TEXT);
                 CREATE TABLE runtimes(runtime_id TEXT, current_incarnation_id TEXT, availability TEXT);
                 CREATE TABLE runtime_incarnations(runtime_id TEXT, runtime_incarnation_id TEXT, recovery_state TEXT);
                 CREATE TABLE runtime_workspace_bindings(runtime_id TEXT, workspace_id TEXT, status TEXT, revoked_at TEXT, roles_json TEXT);
                 CREATE TABLE tasks(task_id TEXT, workspace_id TEXT, status TEXT, current_spec_revision INTEGER);
                 CREATE TABLE task_spec_revisions(task_id TEXT, workspace_id TEXT, revision INTEGER, acceptance_criteria_json TEXT);
                 CREATE TABLE verification_runs(verification_run_id TEXT PRIMARY KEY,task_id TEXT,criterion_id TEXT,task_spec_revision INTEGER,criterion_digest TEXT,verifier_kind TEXT,verifier_version TEXT,subject_refs_json TEXT,inputs_json TEXT,status TEXT,evidence_refs_json TEXT,started_at TEXT,completed_at TEXT,version INTEGER,failure_code TEXT);
                 CREATE TABLE evidence(evidence_id TEXT PRIMARY KEY,task_id TEXT,subject_ref TEXT,level TEXT,kind TEXT,producer_json TEXT,payload_ref_json TEXT,payload_digest TEXT,created_at TEXT);
                 CREATE TABLE effects(effect_id TEXT PRIMARY KEY,task_id TEXT,state TEXT,verification_ref TEXT);
                 CREATE TABLE workspace_origin_sequences(workspace_id TEXT,origin_runtime_id TEXT,last_sequence INTEGER,PRIMARY KEY(workspace_id,origin_runtime_id));
                 CREATE TABLE domain_events(event_id TEXT PRIMARY KEY,workspace_id TEXT,entity_type TEXT,entity_id TEXT,origin_runtime_id TEXT,origin_sequence INTEGER,entity_revision INTEGER,hlc_timestamp TEXT,correlation_id TEXT,causation_id TEXT,schema_version INTEGER,type TEXT,payload_json TEXT,aggregate_state_ref_json TEXT,recorded_at TEXT,payload_digest TEXT);
                 CREATE TABLE request_dedup(principal_id TEXT,request_id TEXT,request_digest TEXT,response_json TEXT,response_digest TEXT,created_at TEXT,expires_at TEXT,PRIMARY KEY(principal_id,request_id));
                 INSERT INTO workspaces VALUES ('workspace-1','owner-1','ACTIVE');
                 INSERT INTO runtimes VALUES ('runtime-1','incarnation-1','ONLINE');
                 INSERT INTO runtime_incarnations VALUES ('runtime-1','incarnation-1','READY');
                 INSERT INTO runtime_workspace_bindings VALUES ('runtime-1','workspace-1','ACTIVE',NULL,'[\"EXECUTOR\"]');
                 INSERT INTO tasks VALUES ('task-1','workspace-1','VERIFYING',7);
                 INSERT INTO task_spec_revisions VALUES ('task-1','workspace-1',7,'[{\"criterion_id\":\"criterion-1\",\"description\":\"check\"}]');
                 INSERT INTO verification_runs VALUES ('verify-1','task-1','criterion-1',7,'sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','test-runner','1.2.3','[]','[]','RUNNING','[]','2026-10-16T11:00:00Z',NULL,2,NULL);",
            )
            .expect("create settlement fixture");
        connection
            .execute_batch(SQLITE_V22_DDL)
            .expect("apply same-run Evidence guards");
        connection
    }

    fn verifier_evidence(run: &VerificationRunRecord) -> EvidenceRecord {
        EvidenceRecord {
            evidence_id: "evidence-1".into(),
            task_id: run.task_id.clone(),
            subject_ref: format!("task:{}", run.task_id),
            level: EvidenceLevel::Verified,
            kind: "criterion-check".into(),
            producer: json!({"service_id":"test-runner"}),
            payload_ref: None,
            payload_digest: Some(format!("sha256:{}", "b".repeat(64))),
            verification_run_id: Some(run.verification_run_id.clone()),
            created_at: "2026-10-16T11:00:01Z".into(),
        }
    }

    fn verification_event_context(event_id: &str) -> VerificationRunEventContext {
        VerificationRunEventContext {
            event_id: event_id.into(),
            origin_runtime_id: "runtime-1".into(),
            origin_runtime_incarnation_id: "incarnation-1".into(),
            hlc_timestamp: "2026-10-16T11:00:01Z".into(),
            correlation_id: "correlation-1".into(),
            causation_id: None,
            recorded_at: "2026-10-16T11:00:01Z".into(),
        }
    }

    fn test_state_ref(media_type: &str, version: u64) -> AggregateStateRef {
        AggregateStateRef {
            blob: storage_core::BlobRef {
                digest: format!("sha256:{}", "c".repeat(64)),
                size_bytes: 1,
                media_type: media_type.into(),
            },
            entity_revision: version,
            record_schema_version: 1,
        }
    }

    #[test]
    fn sqlite_v20_trigger_rejects_pass_even_with_a_caller_supplied_evidence_ref() {
        let connection = Connection::open_in_memory().expect("in-memory SQLite");
        connection
            .execute_batch(SQLITE_V1_DDL)
            .expect("baseline schema");
        connection
            .pragma_update(None, "foreign_keys", "OFF")
            .expect("disable unrelated fixture foreign keys");
        connection
            .execute_batch(SQLITE_V20_DDL)
            .expect("VerificationRun transition guards");
        connection
            .execute(
                "INSERT INTO verification_runs(verification_run_id,task_id,criterion_id,task_spec_revision,criterion_digest,verifier_kind,verifier_version,subject_refs_json,inputs_json,status,evidence_refs_json) VALUES ('run','task','criterion',1,?1,'verifier','1','[]','[]','PENDING','[]')",
                [format!("sha256:{}", "a".repeat(64))],
            )
            .expect("insert pending run");
        connection
            .execute(
                "UPDATE verification_runs SET status='RUNNING',started_at='2026-10-16T12:00:00Z',version=2 WHERE verification_run_id='run'",
                [],
            )
            .expect("start run");
        let passed = connection.execute(
            "UPDATE verification_runs SET status='PASSED',evidence_refs_json='[\"caller-evidence\"]',completed_at='2026-10-16T12:00:01Z',version=3 WHERE verification_run_id='run'",
            [],
        );
        assert!(passed.is_err(), "SQLite must reject caller-supplied PASS");

        connection
            .execute(
                "UPDATE verification_runs SET status='INCONCLUSIVE',completed_at='2026-10-16T12:00:01Z',version=3,failure_code='VERIFIER_UNAVAILABLE' WHERE verification_run_id='run'",
                [],
            )
            .expect("typed inconclusive result is legal");
        let terminal_rewrite = connection.execute(
            "UPDATE verification_runs SET status='FAILED',failure_code='TIMEOUT',version=4 WHERE verification_run_id='run'",
            [],
        );
        assert!(
            terminal_rewrite.is_err(),
            "terminal result must be immutable"
        );
    }

    #[test]
    fn conflicted_resource_heads_cannot_be_pinned_as_current_verification_input() {
        let mut connection = Connection::open_in_memory().expect("in-memory SQLite");
        connection
            .execute_batch(
                "CREATE TABLE resources(workspace_id TEXT, resource_id TEXT, current_revision_id TEXT);
                 CREATE TABLE resource_revisions(resource_revision_id TEXT, resource_id TEXT, content_digest TEXT);
                 CREATE TABLE resource_revision_parents(resource_id TEXT, child_revision_id TEXT, parent_revision_id TEXT);
                 INSERT INTO resources VALUES ('workspace-1', 'resource-1', 'head-a');
                 INSERT INTO resource_revisions VALUES ('head-a', 'resource-1', NULL);
                 INSERT INTO resource_revisions VALUES ('head-b', 'resource-1', NULL);",
            )
            .expect("resource revision fixture");
        let tx = connection.transaction().expect("read transaction");
        let input = VerificationInput {
            resource_ref: VerificationResourceRef {
                workspace_id: "workspace-1".into(),
                resource_id: "resource-1".into(),
                revision_id: "head-a".into(),
            },
            consumed_digest: None,
        };

        assert!(validate_input_head(&tx, "workspace-1", &input).is_err());
    }

    #[test]
    fn passed_verification_rejects_stale_subject_but_cancelled_run_can_close() {
        let mut connection = Connection::open_in_memory().expect("in-memory SQLite");
        connection
            .execute_batch(
                "CREATE TABLE tasks(task_id TEXT, workspace_id TEXT, status TEXT, current_spec_revision INTEGER);
                 CREATE TABLE task_spec_revisions(task_id TEXT, workspace_id TEXT, revision INTEGER, acceptance_criteria_json TEXT);
                 CREATE TABLE resources(workspace_id TEXT, resource_id TEXT, current_revision_id TEXT);
                 CREATE TABLE resource_revisions(resource_revision_id TEXT, resource_id TEXT, content_digest TEXT);
                 CREATE TABLE resource_revision_parents(resource_id TEXT, child_revision_id TEXT, parent_revision_id TEXT);
                 INSERT INTO tasks VALUES ('task-1','workspace-1','VERIFYING',7);
                 INSERT INTO task_spec_revisions VALUES ('task-1','workspace-1',7,'[{\"criterion_id\":\"criterion-1\",\"description\":\"check\"}]');
                 INSERT INTO resources VALUES ('workspace-1','resource-1','revision-old');
                 INSERT INTO resource_revisions VALUES ('revision-old','resource-1',NULL);",
            )
            .expect("create subject freshness fixture");
        let criterion = json!({"criterion_id":"criterion-1","description":"check"});
        let mut run = running_run();
        run.criterion_digest = digest(&canonical_json(&criterion).expect("canonical criterion"));
        run.subject_refs = vec![VerificationResourceRef {
            workspace_id: "workspace-1".into(),
            resource_id: "resource-1".into(),
            revision_id: "revision-old".into(),
        }];

        let tx = connection
            .transaction()
            .expect("subject validation transaction");
        assert!(check_task_criterion_and_inputs(&tx, "workspace-1", &run, false).is_ok());
        tx.execute(
            "INSERT INTO resource_revisions VALUES ('revision-current','resource-1',NULL)",
            [],
        )
        .expect("insert new source head");
        tx.execute(
            "INSERT INTO resource_revision_parents VALUES ('resource-1','revision-current','revision-old')",
            [],
        )
        .expect("link source revision history");
        tx.execute(
            "UPDATE resources SET current_revision_id='revision-current' WHERE resource_id='resource-1'",
            [],
        )
        .expect("move source head");

        assert!(
            check_task_criterion_and_inputs(&tx, "workspace-1", &run, false).is_err(),
            "a PASSED run must not settle against a stale subject revision"
        );
        run.subject_refs[0].revision_id = "revision-current".into();
        tx.execute(
            "INSERT INTO resource_revisions VALUES ('revision-branch','resource-1',NULL)",
            [],
        )
        .expect("insert conflicting source head");
        assert!(
            check_task_criterion_and_inputs(&tx, "workspace-1", &run, false).is_err(),
            "a PASSED run must not settle against a conflicted subject head"
        );
        tx.execute(
            "UPDATE tasks SET status='CANCELLED' WHERE task_id='task-1'",
            [],
        )
        .expect("cancel Task for typed closure");
        assert!(check_task_criterion_and_inputs(&tx, "workspace-1", &run, true).is_ok());
    }

    #[test]
    fn verification_run_dependency_edges_include_subjects_and_inputs() {
        let mut connection = Connection::open_in_memory().expect("in-memory SQLite");
        connection
            .execute_batch(
                "CREATE TABLE dependency_edges(
                    dependency_edge_id TEXT PRIMARY KEY,
                    workspace_id TEXT NOT NULL,
                    source_resource_id TEXT NOT NULL,
                    source_revision_id TEXT NOT NULL,
                    dependent_kind TEXT NOT NULL,
                    dependent_ref TEXT NOT NULL,
                    artifact_id TEXT,
                    artifact_version INTEGER,
                    verification_run_id TEXT NOT NULL,
                    created_at TEXT NOT NULL,
                    UNIQUE(source_resource_id,source_revision_id,dependent_kind,dependent_ref)
                 );",
            )
            .expect("create dependency edge fixture");
        let input_ref = VerificationResourceRef {
            workspace_id: "workspace-1".into(),
            resource_id: "input-resource".into(),
            revision_id: "input-revision".into(),
        };
        let subject_ref = VerificationResourceRef {
            workspace_id: "workspace-1".into(),
            resource_id: "subject-resource".into(),
            revision_id: "subject-revision".into(),
        };
        let mut run = running_run();
        run.inputs = vec![
            VerificationInput {
                resource_ref: input_ref,
                consumed_digest: None,
            },
            VerificationInput {
                resource_ref: subject_ref.clone(),
                consumed_digest: None,
            },
        ];
        run.subject_refs = vec![subject_ref];

        let tx = connection
            .transaction()
            .expect("dependency edge transaction");
        insert_dependency_edges(&tx, "workspace-1", &run, "2026-10-17T00:00:00Z")
            .expect("persist all verification dependencies");
        let edges = tx
            .prepare(
                "SELECT source_resource_id,source_revision_id FROM dependency_edges ORDER BY source_resource_id",
            )
            .expect("prepare dependency edge query")
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))
            .expect("query dependency edges")
            .collect::<rusqlite::Result<Vec<_>>>()
            .expect("collect dependency edges");

        assert_eq!(
            edges,
            vec![
                ("input-resource".into(), "input-revision".into()),
                ("subject-resource".into(), "subject-revision".into()),
            ]
        );
    }
}
