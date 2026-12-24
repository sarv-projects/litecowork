#[cfg(test)]
mod resource_content_search_tests {
    use super::{MAX_CONTENT_SCAN_SNIPPET_CHARS, content_match_snippet, is_allowlisted_plain_text};

    #[test]
    fn content_scan_accepts_allowlisted_utf8_text_and_rejects_containers() {
        assert!(is_allowlisted_plain_text("notes.md", "text/markdown"));
        assert!(is_allowlisted_plain_text("code.rs", "text/plain"));
        assert!(!is_allowlisted_plain_text("archive.zip", "application/zip"));
        assert!(!is_allowlisted_plain_text("report.pdf", "application/pdf"));
        assert!(!is_allowlisted_plain_text(
            "unknown.bin",
            "application/octet-stream"
        ));
    }

    #[test]
    fn content_scan_returns_bounded_case_insensitive_utf8_snippet() {
        let text = format!(
            "{} LiteCowork keeps this result local. {}",
            "a".repeat(500),
            "b".repeat(500)
        );
        let snippet = content_match_snippet(&text, "LITEcowork", MAX_CONTENT_SCAN_SNIPPET_CHARS)
            .expect("matching snippet");
        assert!(snippet.to_ascii_lowercase().contains("litecowork"));
        assert!(snippet.chars().count() <= 320);
    }

    #[test]
    fn content_scan_rejects_binary_control_bytes() {
        assert!(content_match_snippet("one\ntwo", "two", MAX_CONTENT_SCAN_SNIPPET_CHARS).is_some());
        assert!(content_match_snippet("one\0two", "two", MAX_CONTENT_SCAN_SNIPPET_CHARS).is_none());
    }

    #[test]
    fn content_scan_rejects_misleading_text_extensions_for_known_rich_media() {
        assert!(!is_allowlisted_plain_text("report.txt", "application/pdf"));
        assert!(!is_allowlisted_plain_text(
            "report.md",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        ));
        assert!(!is_allowlisted_plain_text("notes.txt", "image/png"));
        assert!(is_allowlisted_plain_text(
            "notes.txt",
            "application/octet-stream"
        ));
    }
}

#[cfg(test)]
mod indexed_resource_source_match_tests {
    use super::{
        resource_text_match_response, search_result_response, valid_indexed_source_match_bundle,
    };
    use storage_core::{
        ResourceSearchRecord, ResourceSummary, ResourceTextMatchSpan, ResourceTextSearchRecord,
    };

    fn record() -> ResourceTextSearchRecord {
        ResourceTextSearchRecord {
            result: ResourceSearchRecord {
                summary: ResourceSummary {
                    resource_id: "resource-1".to_owned(),
                    workspace_id: "workspace-1".to_owned(),
                    resource_revision_id: "revision-4".to_owned(),
                    display_name: "notes.md".to_owned(),
                    media_type: "text/markdown".to_owned(),
                    content_digest: format!("sha256:{}", "a".repeat(64)),
                    size_bytes: 32,
                    created_at: "2026-10-09T12:00:00Z".to_owned(),
                },
                kind: "FILE".to_owned(),
                location_id: "location-1".to_owned(),
                availability: "AVAILABLE".to_owned(),
                writable: false,
                observed_revision_id: Some("revision-4".to_owned()),
                observed_digest: Some(format!("sha256:{}", "a".repeat(64))),
                observed_at: "2026-10-09T12:00:00Z".to_owned(),
                last_checked_at: None,
                freshness: "CURRENT".to_owned(),
                match_reasons: vec!["CONTENT_INDEXED".to_owned()],
            },
            resource_revision_id: "revision-4".to_owned(),
            source_content_digest: format!("sha256:{}", "a".repeat(64)),
            snippet: "mutex and threads".to_owned(),
            matched_spans: vec![ResourceTextMatchSpan {
                term: "mutex".to_owned(),
                start_utf8_byte: 8,
                end_utf8_byte_exclusive: 13,
            }],
            matched_term_count: 1,
            parser_id: "utf8-plain-text-v1".to_owned(),
        }
    }

    #[test]
    fn indexed_result_serializes_a_pinned_revision_digest_and_exact_source_spans() {
        let indexed = record();
        assert!(valid_indexed_source_match_bundle(&indexed));
        let matches = indexed
            .matched_spans
            .clone()
            .into_iter()
            .map(resource_text_match_response)
            .collect::<Vec<_>>();
        let response = search_result_response(
            &indexed.result,
            Some(indexed.snippet.clone()),
            indexed.result.match_reasons.clone(),
            matches,
        );
        let json = serde_json::to_value(response).expect("serialize search response");
        assert_eq!(json["resource_ref"]["workspace_id"], "workspace-1");
        assert_eq!(json["resource_ref"]["resource_id"], "resource-1");
        assert_eq!(json["resource_ref"]["revision_id"], "revision-4");
        assert_eq!(json["source_content_digest"], indexed.source_content_digest);
        assert_eq!(json["source_matches"][0]["term"], "mutex");
        assert_eq!(json["source_matches"][0]["start_utf8_byte"], 8);
        assert_eq!(json["source_matches"][0]["end_utf8_byte_exclusive"], 13);
    }

    #[test]
    fn indexed_result_rejects_revision_digest_and_range_mismatches() {
        let mut mismatch = record();
        mismatch.resource_revision_id = "newer-head".to_owned();
        assert!(!valid_indexed_source_match_bundle(&mismatch));

        let mut mismatch = record();
        mismatch.source_content_digest = format!("sha256:{}", "b".repeat(64));
        assert!(!valid_indexed_source_match_bundle(&mismatch));

        let mut mismatch = record();
        mismatch.matched_spans[0].end_utf8_byte_exclusive = 33;
        assert!(!valid_indexed_source_match_bundle(&mismatch));
    }

    #[test]
    fn indexed_result_accepts_multibyte_terms_within_character_limit() {
        let mut indexed = record();
        let term = "界".repeat(50);
        indexed.result.summary.size_bytes = 256;
        indexed.matched_spans = vec![ResourceTextMatchSpan {
            term,
            start_utf8_byte: 8,
            end_utf8_byte_exclusive: 158,
        }];
        indexed.matched_term_count = 1;

        assert!(valid_indexed_source_match_bundle(&indexed));
    }
}

#[cfg(test)]
mod context_document_status_tests {
    use super::{ContextDocumentOwnerStatus, parse_context_document_owner_status};

    #[test]
    fn owner_status_parser_keeps_purge_transitions_separate_from_revoke_restore() {
        assert_eq!(
            parse_context_document_owner_status("ACTIVE"),
            Some(ContextDocumentOwnerStatus::Active)
        );
        assert_eq!(
            parse_context_document_owner_status("REVOKED"),
            Some(ContextDocumentOwnerStatus::Revoked)
        );
        assert_eq!(
            parse_context_document_owner_status("DELETION_PENDING"),
            None
        );
        assert_eq!(parse_context_document_owner_status("DELETED"), None);
    }
}

#[cfg(test)]
mod task_planning_readiness_tests {
    use super::{
        PlanningDispatchBlocker, parse_task_planning_readiness_request,
        task_planning_readiness_projection,
    };
    use axum::{
        body::to_bytes,
        http::{HeaderMap, HeaderValue, StatusCode, header},
    };
    use domain_task::{CreateStandaloneTask, TaskService};
    use domain_workspace::{CreateWorkspace, EventContext, WorkspaceService};
    use rusqlite::{Connection, params};
    use serde_json::{Value, json};
    use std::{fs, path::PathBuf, sync::Arc, time::Duration};
    use storage_core::{
        AgentCatalogStore, AgentEndpointRecord, AgentProfileRecord, BlobPurpose, StoreError,
    };
    use storage_sqlite::{
        FileBlobStore, SqliteConfig, SqliteWorkspaceStore, WorkspaceBlobKey,
        WorkspaceBlobKeyProvider,
    };
    use zeroize::Zeroizing;

    const OWNER: &str = "owner-readiness";
    const OTHER_OWNER: &str = "other-owner";
    const WORKSPACE: &str = "workspace-readiness";
    const OTHER_WORKSPACE: &str = "other-workspace-readiness";
    const TASK: &str = "task-readiness";
    const BINDING: &str = "binding-readiness";
    const PROFILE: &str = "profile-readiness";
    const ENDPOINT: &str = "endpoint-readiness";
    const NOW: &str = "2026-10-09T12:00:00Z";

    #[derive(Clone)]
    struct TestKeys;

    impl WorkspaceBlobKeyProvider for TestKeys {
        fn current_key(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            Ok(WorkspaceBlobKey {
                version: 1,
                bytes: Zeroizing::new([29_u8; 32]),
            })
        }

        fn key_by_version(
            &self,
            workspace_id: &str,
            purpose: BlobPurpose,
            version: u32,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            if version != 1 {
                return Err(StoreError::Blob("unknown test key version".to_owned()));
            }
            self.current_key(workspace_id, purpose)
        }
    }

    struct Fixture {
        _directory: tempfile::TempDir,
        database: PathBuf,
        store: SqliteWorkspaceStore,
        task_version: u64,
    }

    fn event(event_id: &str) -> EventContext {
        EventContext {
            event_id: event_id.to_owned(),
            origin_runtime_id: "runtime-readiness".to_owned(),
            hlc_timestamp: NOW.to_owned(),
            correlation_id: format!("correlation-{event_id}"),
            causation_id: None,
            recorded_at: NOW.to_owned(),
        }
    }

    fn fixture() -> Fixture {
        let directory = tempfile::tempdir().expect("temporary fixture directory");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700))
                .expect("private fixture directory");
        }
        let database = directory.path().join("state.sqlite3");
        let blobs = Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys));
        let store = SqliteWorkspaceStore::open(
            &database,
            blobs,
            SqliteConfig {
                writer_queue_capacity: 8,
                busy_timeout: Duration::from_secs(2),
            },
        )
        .expect("SQLite store opens");

        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: WORKSPACE.to_owned(),
                name: "Readiness test workspace".to_owned(),
                owner_principal_id: OWNER.to_owned(),
                event: event("workspace-created"),
            })
            .expect("Workspace commits");
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: OTHER_WORKSPACE.to_owned(),
                name: "Other readiness workspace".to_owned(),
                owner_principal_id: OWNER.to_owned(),
                event: event("other-workspace-created"),
            })
            .expect("second Workspace commits");

        store
            .put_agent_profile(
                AgentProfileRecord {
                    agent_profile_id: PROFILE.to_owned(),
                    provider_key: "test-native-agent".to_owned(),
                    display_name: "Test agent".to_owned(),
                    discovered_at: NOW.to_owned(),
                },
                vec![AgentEndpointRecord {
                    endpoint_id: ENDPOINT.to_owned(),
                    agent_profile_id: PROFILE.to_owned(),
                    protocol: "CLI".to_owned(),
                    topology: "PROCESS_ADAPTER".to_owned(),
                    protocol_version: Some("test".to_owned()),
                    capabilities: json!({"input": {"text": true}}),
                }],
            )
            .expect("stable AgentProfile fixture persists");

        // This fixture deliberately has no Runtime endpoint binding/offer. Task
        // creation is still valid, while planning readiness must report that the
        // current lead endpoint cannot be resolved. No process/provider is started.
        let connection = Connection::open(&database).expect("fixture SQLite connection");
        connection.execute(
            "INSERT INTO agent_bindings(agent_binding_id, workspace_id, agent_profile_id, runtime_id, endpoint_selection_policy_json, auth_ref, configuration_json, enabled, lead_eligible, created_at, version)
             VALUES (?1, ?2, ?3, NULL, ?4, NULL, '{}', 1, 1, ?5, 1)",
            params![BINDING, WORKSPACE, PROFILE,
                r#"{"mode":"PINNED_ENDPOINT","endpoint_id":"endpoint-readiness","required_features":[],"preferred_topologies":[]}"#,
                NOW],
        ).expect("authorized lead binding fixture persists");
        drop(connection);

        TaskService::new(store.clone())
            .create_standalone(CreateStandaloneTask {
                task_id: TASK.to_owned(),
                workspace_id: WORKSPACE.to_owned(),
                workspace_instruction_revision: None,
                lead_agent_binding_id: BINDING.to_owned(),
                origin_coworker_id: None,
                origin_coworker_revision: None,
                expected_coworker_version: None,
                coworker_default_lead_failover_policy: None,
                principal_id: OWNER.to_owned(),
                request_id: "request-task-readiness".to_owned(),
                request_payload: json!({
                    "workspace_id": WORKSPACE,
                    "objective": "Inspect readiness without starting work",
                    "preferred_lead_agent_binding_id": BINDING,
                    "source_message_refs": [],
                    "constraints": [], "non_goals": [], "input_refs": [],
                    "required_outputs": [], "acceptance_criteria": [], "approvals_required": [],
                    "placement_preference": "AUTO",
                }),
                event: event("task-created"),
            })
            .expect("READY Task commits");

        Fixture {
            _directory: directory,
            database,
            store,
            task_version: 1,
        }
    }

    fn planning_headers(workspace_id: &str, version: Option<&str>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-workspace-id",
            HeaderValue::from_str(workspace_id).expect("header value"),
        );
        if let Some(version) = version {
            headers.insert(
                header::IF_MATCH,
                HeaderValue::from_str(version).expect("version header"),
            );
        }
        headers
    }

    fn row_counts(database: &PathBuf) -> Vec<(String, i64)> {
        let connection = Connection::open(database).expect("read-only snapshot connection");
        [
            "tasks",
            "task_spec_revisions",
            "plan_revisions",
            "steps",
            "attempts",
            "agent_sessions",
            "execution_leases",
            "environments",
            "domain_events",
        ]
        .into_iter()
        .map(|table| {
            let count = connection
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .expect("count durable rows");
            (table.to_owned(), count)
        })
        .collect()
    }

    async fn body_json(response: axum::response::Response) -> Value {
        let bytes = to_bytes(response.into_body(), 1024 * 1024)
            .await
            .expect("bounded response body");
        serde_json::from_slice(&bytes).expect("JSON response")
    }

    #[test]
    fn planning_readiness_requires_workspace_and_current_positive_if_match() {
        let missing_workspace = HeaderMap::new();
        let missing_workspace = parse_task_planning_readiness_request(TASK, &missing_workspace)
            .expect_err("Workspace header required");
        assert_eq!(missing_workspace.status(), StatusCode::BAD_REQUEST);

        for version in [None, Some("W/\"1\""), Some("\"0\"")] {
            let headers = planning_headers(WORKSPACE, version);
            let error = parse_task_planning_readiness_request(TASK, &headers)
                .expect_err("If-Match must be an exact positive Task version");
            assert_eq!(error.status(), StatusCode::BAD_REQUEST);
        }
    }

    #[tokio::test]
    async fn planning_readiness_enforces_workspace_owner_and_stale_task_version() {
        let fixture = fixture();
        let denied = task_planning_readiness_projection(
            fixture.store.clone(),
            None,
            OTHER_OWNER.to_owned(),
            "runtime-readiness".to_owned(),
            "incarnation-readiness".to_owned(),
            WORKSPACE.to_owned(),
            TASK.to_owned(),
            fixture.task_version,
            NOW.to_owned(),
        )
        .expect_err("foreign principal cannot inspect readiness");
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);

        let cross_workspace = task_planning_readiness_projection(
            fixture.store.clone(),
            None,
            OWNER.to_owned(),
            "runtime-readiness".to_owned(),
            "incarnation-readiness".to_owned(),
            OTHER_WORKSPACE.to_owned(),
            TASK.to_owned(),
            fixture.task_version,
            NOW.to_owned(),
        )
        .expect_err("a Task cannot be read through another owned Workspace");
        assert_eq!(cross_workspace.status(), StatusCode::NOT_FOUND);

        let stale = task_planning_readiness_projection(
            fixture.store.clone(),
            None,
            OWNER.to_owned(),
            "runtime-readiness".to_owned(),
            "incarnation-readiness".to_owned(),
            WORKSPACE.to_owned(),
            TASK.to_owned(),
            fixture.task_version + 1,
            NOW.to_owned(),
        )
        .expect_err("stale Task version rejected");
        assert_eq!(stale.status(), StatusCode::CONFLICT);
        assert_eq!(body_json(stale).await["code"], "STALE_TASK_VERSION");
    }

    #[tokio::test]
    async fn blocker_projection_is_no_store_and_does_not_create_execution_or_provider_state() {
        let fixture = fixture();
        let before = row_counts(&fixture.database);
        let response = task_planning_readiness_projection(
            fixture.store.clone(),
            None,
            OWNER.to_owned(),
            "runtime-readiness".to_owned(),
            "incarnation-readiness".to_owned(),
            WORKSPACE.to_owned(),
            TASK.to_owned(),
            fixture.task_version,
            NOW.to_owned(),
        )
        .expect("owner may read sanitized readiness");

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        let body = body_json(response).await;
        assert_eq!(body["task_id"], TASK);
        assert_eq!(body["task_version"], fixture.task_version);
        assert_eq!(body["task_status"], "READY");
        assert_eq!(body["dispatch_available"], false);
        assert_eq!(body["planning_started"], false);
        assert_eq!(body["agent_session_started"], false);
        assert_eq!(body["plan_created"], false);
        let expected_blockers = vec![PlanningDispatchBlocker::CurrentLeadOrEndpointUnavailable];
        assert_eq!(body["blockers"], json!(expected_blockers));
        assert!(body.get("planning_packet").is_none());
        assert!(body.get("endpoint_id").is_none());
        assert_eq!(row_counts(&fixture.database), before);
    }
}

#[cfg(all(test, unix))]
mod shutdown_settlement_tests {
    use super::{
        OperatorRequestSettlement, drain_operator_workers, finish_operator_runtime,
        finish_operator_thread, finish_operator_thread_with_timeout, poll_ready_future,
        request_worker_failed,
    };
    use std::{sync::mpsc, thread, time::Duration};
    use tokio::{runtime::Builder, task::JoinSet};

    fn run_on_current_thread<F: std::future::Future>(future: F) -> F::Output {
        Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test Tokio runtime")
            .block_on(future)
    }

    #[test]
    fn shutdown_probe_observes_ready_accept_errors_without_waiting_for_new_connections() {
        let (ready, pending) = run_on_current_thread(async {
            (
                poll_ready_future(std::future::ready(Err::<(), _>("listener failed"))).await,
                poll_ready_future(std::future::pending::<()>()).await,
            )
        });

        assert_eq!(ready, Some(Err("listener failed")));
        assert_eq!(pending, None);
    }

    #[test]
    fn completed_request_workers_settle_cleanly() {
        let result = run_on_current_thread(async {
            let mut workers = JoinSet::new();
            workers.spawn(async { OperatorRequestSettlement::Complete });
            drain_operator_workers(
                &mut workers,
                false,
                Duration::from_secs(1),
                Duration::from_millis(10),
            )
            .await
        });

        assert_eq!(result, Ok(()));
    }

    #[test]
    fn cancelled_request_worker_prevents_clean_settlement() {
        let result = run_on_current_thread(async {
            let mut workers = JoinSet::new();
            workers.spawn(std::future::pending::<OperatorRequestSettlement>());
            workers.abort_all();
            drain_operator_workers(
                &mut workers,
                false,
                Duration::from_secs(1),
                Duration::from_millis(10),
            )
            .await
        });

        assert_eq!(
            result.err().as_deref(),
            Some("a local Operator request task failed")
        );
    }

    #[test]
    fn drain_deadline_aborts_and_joins_workers_but_reports_unsettled_shutdown() {
        let (result, workers_empty) = run_on_current_thread(async {
            let mut workers = JoinSet::new();
            workers.spawn(std::future::pending::<OperatorRequestSettlement>());
            let result = drain_operator_workers(
                &mut workers,
                false,
                Duration::from_millis(1),
                Duration::from_millis(10),
            )
            .await;
            (result, workers.is_empty())
        });

        assert_eq!(
            result.err().as_deref(),
            Some("local Operator request drain deadline expired")
        );
        assert!(
            workers_empty,
            "cooperatively cancelled request tasks should settle within the abort window"
        );
    }

    #[test]
    fn unabortable_blocking_worker_does_not_extend_the_drain_deadline() {
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("test Tokio runtime");
        let (started_sender, started_receiver) = mpsc::channel();
        let (release_sender, release_receiver) = mpsc::channel();
        let (finished_sender, finished_receiver) = mpsc::channel();
        let mut workers = JoinSet::new();
        runtime.block_on(async {
            workers.spawn_blocking(move || {
                started_sender.send(()).expect("test start signal");
                release_receiver.recv().expect("test release signal");
                finished_sender.send(()).expect("test finished signal");
                OperatorRequestSettlement::Complete
            });
        });
        started_receiver
            .recv_timeout(Duration::from_secs(1))
            .expect("blocking request starts");

        let result = runtime.block_on(drain_operator_workers(
            &mut workers,
            false,
            Duration::from_millis(10),
            Duration::from_millis(10),
        ));

        assert_eq!(
            result.err().as_deref(),
            Some("local Operator request drain deadline expired")
        );
        assert!(matches!(
            finished_receiver.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        release_sender.send(()).expect("release blocking request");
        runtime.block_on(async { while workers.join_next().await.is_some() {} });
        runtime.shutdown_timeout(Duration::from_secs(1));
        finished_receiver
            .recv_timeout(Duration::from_secs(1))
            .expect("blocking request finishes before test exit");
    }

    #[test]
    fn a_handler_deadline_outcome_prevents_clean_settlement() {
        assert!(request_worker_failed(Ok(
            OperatorRequestSettlement::MayStillBeRunning
        )));
        assert!(request_worker_failed(Ok(OperatorRequestSettlement::Failed)));
        assert!(!request_worker_failed(Ok(
            OperatorRequestSettlement::Complete
        )));
    }

    #[test]
    fn runtime_shutdown_timeout_does_not_wait_for_unfinished_blocking_work() {
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("test Tokio runtime");
        let (started_sender, started_receiver) = mpsc::channel();
        let (release_sender, release_receiver) = mpsc::channel();
        let (finished_sender, finished_receiver) = mpsc::channel();
        runtime.spawn_blocking(move || {
            started_sender.send(()).expect("test start signal");
            release_receiver.recv().expect("test release signal");
            finished_sender.send(()).expect("test finished signal");
        });
        started_receiver
            .recv_timeout(Duration::from_secs(1))
            .expect("blocking operation starts");

        let result = finish_operator_runtime(
            runtime,
            Err("worker did not settle".to_owned()),
            Duration::from_millis(10),
        );

        assert_eq!(result, Err("worker did not settle".to_owned()));
        assert!(matches!(
            finished_receiver.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        release_sender.send(()).expect("release blocking operation");
        finished_receiver
            .recv_timeout(Duration::from_secs(1))
            .expect("detached operation is released before test exit");
    }

    #[test]
    fn endpoint_thread_join_timeout_detaches_and_reports_failure() {
        let (started_sender, started_receiver) = mpsc::channel();
        let (release_sender, release_receiver) = mpsc::channel();
        let (finished_sender, finished_receiver) = mpsc::channel();
        let worker_thread = thread::spawn(move || {
            started_sender.send(()).expect("thread start signal");
            release_receiver.recv().expect("thread release signal");
            finished_sender.send(()).expect("thread finished signal");
            Ok(())
        });
        started_receiver
            .recv_timeout(Duration::from_secs(1))
            .expect("endpoint thread starts");

        let result = finish_operator_thread_with_timeout(worker_thread, Duration::from_millis(10));

        assert_eq!(
            result.err().as_deref(),
            Some("local Operator endpoint thread shutdown deadline expired")
        );
        assert!(matches!(
            finished_receiver.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        release_sender.send(()).expect("release endpoint thread");
        finished_receiver
            .recv_timeout(Duration::from_secs(1))
            .expect("detached endpoint thread is released before test exit");
    }

    #[test]
    fn panicked_operator_thread_is_a_failed_settlement() {
        let joined: thread::Result<Result<(), String>> = Err(Box::new("simulated server panic"));
        let result = finish_operator_thread(joined);

        assert_eq!(
            result.err().as_deref(),
            Some("local Operator endpoint thread panicked")
        );
    }
}

#[cfg(test)]
mod p1_02_proposed_plan_route_tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    #[tokio::test]
    async fn p1_02_operator_route_distinguishes_absent_expired_corrupt_and_restored() {
        use axum::body::Body;
        use axum::http::Request;
        use domain_workspace::{CreateWorkspace, EventContext, WorkspaceService};
        use storage_core::BlobPurpose;
        use storage_sqlite::{
            FileBlobStore, SqliteConfig, SqlitePendingPlanProposalStore, SqliteWorkspaceStore,
            WorkspaceBlobKey, WorkspaceBlobKeyProvider,
        };
        use tower::ServiceExt;
        use zeroize::Zeroizing;

        struct TestKeys;
        impl WorkspaceBlobKeyProvider for TestKeys {
            fn current_key(
                &self,
                _workspace_id: &str,
                _purpose: BlobPurpose,
            ) -> Result<WorkspaceBlobKey, storage_core::StoreError> {
                Ok(WorkspaceBlobKey {
                    version: 1,
                    bytes: Zeroizing::new([7u8; 32]),
                })
            }

            fn key_by_version(
                &self,
                workspace_id: &str,
                purpose: BlobPurpose,
                version: u32,
            ) -> Result<WorkspaceBlobKey, storage_core::StoreError> {
                if version != 1 {
                    return Err(storage_core::StoreError::Blob(
                        "unknown test key version".to_owned(),
                    ));
                }
                self.current_key(workspace_id, purpose)
            }
        }

        let dir = tempfile::tempdir().expect("p1-02 tempdir");
        let db_path = dir.path().join("state.sqlite3");
        let store = SqliteWorkspaceStore::open(
            &db_path,
            Arc::new(FileBlobStore::new(dir.path().join("blobs"), TestKeys)),
            SqliteConfig {
                writer_queue_capacity: 4,
                busy_timeout: Duration::from_secs(2),
            },
        )
        .expect("open store");
        let workspace_id = "ws-p1-02".to_owned();
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: workspace_id.clone(),
                name: "P1-02 Route Check".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                event: EventContext {
                    event_id: "ev-p1-02".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: "2026-12-23T00:00:00Z".to_owned(),
                    correlation_id: "cor-p1-02".to_owned(),
                    causation_id: None,
                    recorded_at: "2026-12-23T00:00:00Z".to_owned(),
                },
            })
            .expect("create workspace");
        {
            let conn = rusqlite::Connection::open(&db_path).expect("reopen sqlite");
            conn.execute_batch("PRAGMA foreign_keys=OFF").expect("fk off");
            conn.execute(
                "INSERT INTO tasks(task_id,workspace_id,current_spec_revision,status,lead_agent_binding_id,priority,created_by_json,created_at,updated_at,version) VALUES('task-p1-02','ws-p1-02',1,'READY','binding-1','NORMAL','{}','2026-12-23T00:00:00Z','2026-12-23T00:00:00Z',1)",
                [],
            )
            .expect("seed task");
        }

        let state = ApiState {
            runtime_stop_sender: None,
            store: store.clone(),
            principal_id: "principal-1".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            local_incarnation_id: "incarnation-local".to_owned(),
            lifecycle_blockers: Vec::new(),
            runtime_identity: Arc::new(
                storage_sqlite::RuntimeOsPrincipalIdentity::test_support("runtime-local")
                    .expect("test identity"),
            ),
            stream_admission: Arc::new(tokio::sync::Semaphore::new(4)),
            runtime_inventory_revision: Arc::new(std::sync::atomic::AtomicU64::new(1)),
            stream_shutdown: tokio::sync::watch::channel(false).1,
            supervisor: test_supervisor(&store, "runtime-local"),
            connection_service: connection_service_for_store(&store),
            isolation_store: None,
            preparation_journal: None,
            file_write_handoff_park: None,
        };
        let router = build_operator_router(state);

        let fetch = |r: axum::Router| async {
            let mut req = Request::builder()
                .method("GET")
                .uri("/v1/tasks/task-p1-02/proposed-plan")
                .header("x-workspace-id", "ws-p1-02")
                .body(Body::empty())
                .expect("req");
            req.extensions_mut().insert(AuthenticatedLocalPeer);
            let resp = r.oneshot(req).await.expect("resp");
            let status = resp.status();
            let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
                .await
                .expect("body");
            let json: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
            (status, json)
        };

        // 1. Missing -> 200 ABSENT
        let (status, body) = fetch(router.clone()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["proposal_state"], "ABSENT");
        assert_eq!(body["items"].as_array().map(|a| a.len()), Some(0));

        // 2. Expired -> 200 EXPIRED
        let staging = SqlitePendingPlanProposalStore::new(store.clone());
        let output = br#"{"steps":[{"logical_key":"s1","title":"Step 1","objective":"Do work","depends_on_logical_keys":[],"required_capabilities":[{"semantic_requirement":"Read","operation_ids":["read"]}],"acceptance_criteria":[{"criterion_id":"c1","description":"Check","mandatory":true,"required_evidence":"VERIFIED"}]}]}"#;
        let _expired = crate::agents::stage_plan_proposal_from_native_output_sqlite(
            &staging,
            &workspace_id,
            "task-p1-02",
            "runtime-local",
            "incarnation-local",
            "sess-1",
            1,
            1_000, // epoch 1970 -> already expired relative to SystemTime::now()
            output,
        )
        .expect("stage expired");
        let (status, body) = fetch(router.clone()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["proposal_state"], "EXPIRED");
        assert_eq!(body["items"].as_array().map(|a| a.len()), Some(0));

        // 3. Unreadable / corrupt storage -> 500 INTERNAL (no suppression)
        {
            let conn = rusqlite::Connection::open(&db_path).expect("reopen corrupt");
            let triggers: Vec<String> = {
                let mut stmt = conn
                    .prepare("SELECT name FROM sqlite_master WHERE type = 'trigger' AND tbl_name = 'pending_plan_proposals'")
                    .expect("list triggers");
                stmt.query_map([], |row| row.get::<_, String>(0))
                    .expect("query triggers")
                    .map(|r| r.expect("trigger name"))
                    .collect()
            };
            for trigger in triggers {
                conn.execute(&format!("DROP TRIGGER \"{trigger}\""), [])
                    .expect("drop trigger");
            }
            conn.execute(
                "UPDATE pending_plan_proposals SET steps_json = '{corrupt' WHERE task_id = 'task-p1-02'",
                [],
            )
            .expect("corrupt steps_json");
        }
        let (status, body) = fetch(router.clone()).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body["code"], "INTERNAL");

        // 4. Restored fresh proposal -> 200 PRESENT with exact digest & step
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let fresh = crate::agents::stage_plan_proposal_from_native_output_sqlite(
            &staging,
            &workspace_id,
            "task-p1-02",
            "runtime-local",
            "incarnation-local",
            "sess-2",
            1,
            now_ms,
            output,
        )
        .expect("stage restored");
        let (status, body) = fetch(router).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["proposal_state"], "PRESENT");
        assert_eq!(body["proposal_digest"], fresh.proposal_digest);
        assert_eq!(body["items"].as_array().map(|a| a.len()), Some(1));
    }
}
