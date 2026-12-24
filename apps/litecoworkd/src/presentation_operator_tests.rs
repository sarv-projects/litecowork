#[cfg(test)]
mod tests {
    use super::{
        ConversationBatchStreamCursor, decode_batch_stream_cursor, encode_batch_stream_cursor,
        is_nonterminal_attempt_status, serialize_conversation_batch_pages,
        serialize_conversation_resync_frames, step_presentation_status, task_presentation_status,
    };
    use serde_json::json;
    use storage_core::rich_presentation::ConversationPresentationSnapshot;

    #[test]
    fn task_status_projection_is_total_and_truthful() {
        assert_eq!(task_presentation_status("RUNNING"), "IN_PROGRESS");
        assert_eq!(task_presentation_status("NEEDS_USER"), "NEEDS_USER");
        assert_eq!(task_presentation_status("READY"), "WAITING");
        assert_eq!(task_presentation_status("COMPLETED"), "COMPLETE");
        assert_eq!(task_presentation_status("FAILED"), "FAILED");
        assert_eq!(task_presentation_status("FUTURE_STATUS"), "UNKNOWN");
    }

    #[test]
    fn step_status_projection_does_not_claim_unobserved_activity() {
        assert_eq!(step_presentation_status("RUNNING"), "IN_PROGRESS");
        assert_eq!(step_presentation_status("PENDING"), "WAITING");
        assert_eq!(step_presentation_status("COMPLETED"), "COMPLETE");
        assert_eq!(step_presentation_status("FUTURE_STATUS"), "UNKNOWN");
    }

    #[test]
    fn terminal_current_attempts_are_activity_sources_not_active_workstreams() {
        assert!(is_nonterminal_attempt_status("RUNNING"));
        assert!(is_nonterminal_attempt_status("WAITING_RESOURCE"));
        assert!(!is_nonterminal_attempt_status("COMPLETED"));
        assert!(!is_nonterminal_attempt_status("FAILED"));
        assert!(!is_nonterminal_attempt_status("ABANDONED"));
        assert!(!is_nonterminal_attempt_status("CANCELLED"));
        assert!(!is_nonterminal_attempt_status("FUTURE_STATUS"));
    }

    #[test]
    fn twenty_maximum_escaped_message_frontiers_fit_the_stream_cursor_bound() {
        let cursor = ConversationBatchStreamCursor {
            version: 1,
            workspace_id: "\"".repeat(200),
            origin_runtime_id: "\"".repeat(200),
            filter_digest: "a".repeat(64),
            projection_version: 1,
            origin_sequence: u64::MAX,
            message_frontiers: vec![Some("\"".repeat(200)); 20],
            projection_revisions: vec![u64::MAX; 20],
            snapshot_complete: true,
        };
        let encoded = encode_batch_stream_cursor(&cursor)
            .expect("maximum valid multi-Conversation cursor remains bounded");
        assert!(encoded.len() <= super::MAX_BATCH_STREAM_CURSOR_BYTES);
        assert_eq!(decode_batch_stream_cursor(&encoded), Ok(cursor));
    }

    #[test]
    fn batch_replay_sends_changed_turn_state_and_skips_unchanged_conversations() {
        let snapshots = vec![
            ConversationPresentationSnapshot {
                workspace_id: "workspace-1".to_owned(),
                conversation_id: "conversation-1".to_owned(),
                projection_revision: 2,
                stream_cursor: "conversation:1:2".to_owned(),
                origin_sequence: "7".to_owned(),
                stream_message_frontier: None,
                items: Vec::new(),
                next_cursor: None,
                active_turn: Some(json!({"turn_id": "turn-1", "status": "RUNNING"})),
                retryable_turn: None,
                activity_turn: Some(
                    json!({"turn_id": "turn-1", "retry_ordinal": 0, "status": "RUNNING"}),
                ),
            },
            ConversationPresentationSnapshot {
                workspace_id: "workspace-1".to_owned(),
                conversation_id: "conversation-2".to_owned(),
                projection_revision: 1,
                stream_cursor: "conversation:2:1".to_owned(),
                origin_sequence: "7".to_owned(),
                stream_message_frontier: None,
                items: Vec::new(),
                next_cursor: None,
                active_turn: None,
                retryable_turn: None,
                activity_turn: None,
            },
        ];
        let filter_digest = "a".repeat(64);
        let result = serialize_conversation_batch_pages(
            &snapshots,
            "workspace-1",
            "runtime-1",
            &filter_digest,
            6,
            &[None, None],
            &[1, 1],
        )
        .expect("batch replay serializes bounded snapshots");
        assert_eq!(result.frames.len(), 2);
        let first: serde_json::Value =
            serde_json::from_slice(&result.frames[0]).expect("changed turn snapshot JSON");
        assert_eq!(first["payload"]["conversation_id"], "conversation-1");
        assert_eq!(first["payload"]["active_turn"]["turn_id"], "turn-1");
        assert_eq!(first["payload"]["activity_turn"]["turn_id"], "turn-1");
        let first_cursor =
            decode_batch_stream_cursor(first["cursor"].as_str().expect("snapshot frame cursor"))
                .expect("live batch snapshot cursor is resumable");
        assert!(first_cursor.snapshot_complete);
        let checkpoint: serde_json::Value =
            serde_json::from_slice(&result.frames[1]).expect("final checkpoint JSON");
        assert_eq!(checkpoint["payload"]["conversation_id"], "conversation-2");
        assert_eq!(
            checkpoint["payload"]["activity_turn"],
            serde_json::Value::Null
        );

        let unchanged = serialize_conversation_batch_pages(
            &snapshots,
            "workspace-1",
            "runtime-1",
            &filter_digest,
            6,
            &[None, None],
            &[2, 1],
        )
        .expect("unchanged replay serializes its final checkpoint");
        assert_eq!(unchanged.frames.len(), 1);
        let checkpoint: serde_json::Value =
            serde_json::from_slice(&unchanged.frames[0]).expect("checkpoint JSON");
        assert_eq!(checkpoint["payload"]["conversation_id"], "conversation-2");
    }

    #[test]
    fn batch_resync_cursor_stays_at_delivered_message_pages_and_requests_catch_up() {
        let snapshots = vec![
            ConversationPresentationSnapshot {
                workspace_id: "workspace-1".to_owned(),
                conversation_id: "conversation-1".to_owned(),
                projection_revision: 2,
                stream_cursor: "conversation:1:2".to_owned(),
                origin_sequence: "7".to_owned(),
                stream_message_frontier: Some("message-2".to_owned()),
                items: vec![json!({"message":{"message_id":"message-1"}})],
                next_cursor: Some("message-1".to_owned()),
                active_turn: None,
                retryable_turn: None,
                activity_turn: None,
            },
            ConversationPresentationSnapshot {
                workspace_id: "workspace-1".to_owned(),
                conversation_id: "conversation-2".to_owned(),
                projection_revision: 1,
                stream_cursor: "conversation:2:1".to_owned(),
                origin_sequence: "7".to_owned(),
                stream_message_frontier: Some("message-b".to_owned()),
                items: vec![json!({"message":{"message_id":"message-b"}})],
                next_cursor: None,
                active_turn: None,
                retryable_turn: None,
                activity_turn: None,
            },
        ];

        let result = serialize_conversation_resync_frames(
            &snapshots,
            "workspace-1",
            "runtime-1",
            &"a".repeat(64),
        )
        .expect("bounded replacement snapshots serialize");

        assert!(result.has_more);
        assert_eq!(
            result.message_frontiers,
            vec![Some("message-1".to_owned()), Some("message-b".to_owned())]
        );
        let first: serde_json::Value =
            serde_json::from_slice(&result.frames[1]).expect("first snapshot frame is JSON");
        let first_cursor =
            decode_batch_stream_cursor(first["cursor"].as_str().expect("first cursor is present"))
                .expect("first replacement cursor decodes");
        assert!(!first_cursor.snapshot_complete);
        assert_eq!(
            first_cursor.message_frontiers[0].as_deref(),
            Some("message-1")
        );

        let last: serde_json::Value =
            serde_json::from_slice(&result.frames[2]).expect("last snapshot frame is JSON");
        let last_cursor =
            decode_batch_stream_cursor(last["cursor"].as_str().expect("last cursor is present"))
                .expect("last replacement cursor decodes");
        assert!(last_cursor.snapshot_complete);
        assert_eq!(last_cursor.message_frontiers, result.message_frontiers);
    }
}

#[cfg(test)]
mod rich_presentation_read_tests {
    use super::{conversation_presentation_response, rich_presentation_response};
    use axum::{
        body::to_bytes,
        http::{StatusCode, header},
    };
    use domain_workspace::{CreateWorkspace, EventContext, WorkspaceService};
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::{fs, sync::Arc, time::Duration};
    use storage_core::{BlobPurpose, EventDraft, EventStore, StoreError, rich_presentation::*};
    use storage_sqlite::{
        FileBlobStore, SqliteConfig, SqliteRichPresentationStore, SqliteWorkspaceStore,
        WorkspaceBlobKey, WorkspaceBlobKeyProvider,
    };
    use zeroize::Zeroizing;

    const OWNER: &str = "rich-read-owner";
    const WORKSPACE: &str = "rich-read-workspace";
    const OTHER_WORKSPACE: &str = "rich-read-other-workspace";
    const RUNTIME: &str = "runtime-rich-read";
    const PRESENTATION: &str = "rich-read-presentation";
    const NOW: &str = "2026-10-09T12:00:00.000000000Z";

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
                bytes: Zeroizing::new([31_u8; 32]),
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
        database: std::path::PathBuf,
        store: SqliteWorkspaceStore,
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
                name: "Rich read fixture".to_owned(),
                owner_principal_id: OWNER.to_owned(),
                event: EventContext {
                    event_id: "rich-read-workspace-event".to_owned(),
                    origin_runtime_id: "runtime-rich-read".to_owned(),
                    hlc_timestamp: NOW.to_owned(),
                    correlation_id: "rich-read-workspace-correlation".to_owned(),
                    causation_id: None,
                    recorded_at: NOW.to_owned(),
                },
            })
            .expect("Workspace commits");
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: OTHER_WORKSPACE.to_owned(),
                name: "Other owned Workspace".to_owned(),
                owner_principal_id: OWNER.to_owned(),
                event: EventContext {
                    event_id: "rich-read-other-workspace-event".to_owned(),
                    origin_runtime_id: "runtime-rich-read".to_owned(),
                    hlc_timestamp: NOW.to_owned(),
                    correlation_id: "rich-read-other-workspace-correlation".to_owned(),
                    causation_id: None,
                    recorded_at: NOW.to_owned(),
                },
            })
            .expect("second owned Workspace commits");

        let connection = Connection::open(&database).expect("fixture database opens");
        connection
            .execute(
                "INSERT INTO conversations(conversation_id,workspace_id,created_at) VALUES('rich-read-conversation',?1,?2)",
                rusqlite::params![WORKSPACE, NOW],
            )
            .expect("Conversation fixture persists");
        connection
            .execute(
                "INSERT INTO conversation_messages(message_id,conversation_id,author_json,role,turn_id,content_json,created_at) VALUES('rich-read-message','rich-read-conversation','{}','AGENT','rich-read-turn','[{\"kind\":\"TEXT\",\"text\":\"Hello from LiteCowork\"}]',?1)",
                [NOW],
            )
            .expect("semantic message fixture persists");
        drop(connection);

        let semantic = json!({
            "content": [{"kind": "TEXT", "text": "Hello from LiteCowork"}],
            "resource_refs": []
        });
        let semantic_content_digest = digest(&canonical_json(&semantic));
        let document = json!({
            "schema_version": 1,
            "renderer_contract_version": 1,
            "presentation_id": PRESENTATION,
            "message_id": "rich-read-message",
            "semantic_content_digest": semantic_content_digest,
            "root_blocks": [{
                "kind": "TEXT_SLICE",
                "source": {
                    "start_utf8_byte": 0,
                    "end_utf8_byte_exclusive": "Hello from LiteCowork".len(),
                    "slice_digest": digest(b"Hello from LiteCowork")
                }
            }],
            "block_provenance": [{
                "block_path": "/0",
                "origin": "SEMANTIC_MESSAGE",
                "resource_refs": [],
                "artifact_refs": [],
                "evidence_refs": [],
                "verification_refs": []
            }]
        });
        let canonical_document = canonical_json(&document);
        let document_digest = digest(&canonical_document);
        let record = RichPresentationRecord {
            presentation_id: PRESENTATION.to_owned(),
            workspace_id: WORKSPACE.to_owned(),
            conversation_id: "rich-read-conversation".to_owned(),
            message_id: "rich-read-message".to_owned(),
            schema_version: 1,
            renderer_contract_version: 1,
            semantic_content_digest: semantic_content_digest.clone(),
            document_ref: storage_core::BlobRef {
                digest: document_digest.clone(),
                size_bytes: canonical_document.len() as u64,
                media_type: storage_core::rich_presentation::RICH_PRESENTATION_MEDIA_TYPE
                    .to_owned(),
            },
            document_digest: document_digest.clone(),
            document_size_bytes: canonical_document.len() as u64,
            producer_agent_session_id: None,
            host_instruction_digest: None,
            host_skill_refs: vec![],
            created_at: NOW.to_owned(),
            version: 1,
        };
        let event = EventDraft {
            event_id: "rich-read-publication-event".to_owned(),
            workspace_id: WORKSPACE.to_owned(),
            entity_type: "RichPresentation".to_owned(),
            entity_id: PRESENTATION.to_owned(),
            origin_runtime_id: "runtime-rich-read".to_owned(),
            entity_revision: 1,
            hlc_timestamp: NOW.to_owned(),
            correlation_id: "rich-read-publication-correlation".to_owned(),
            causation_id: None,
            schema_version: 1,
            event_type: "rich.presentation.published.v1".to_owned(),
            payload: json!({
                "presentation_id": PRESENTATION,
                "conversation_id": "rich-read-conversation",
                "message_id": "rich-read-message",
                "schema_version": 1,
                "renderer_contract_version": 1,
                "semantic_content_digest": semantic_content_digest,
                "document_digest": document_digest,
                "document_size_bytes": canonical_document.len(),
                "host_skill_refs": [],
                "aggregate_version": 1
            }),
            recorded_at: NOW.to_owned(),
        };
        SqliteRichPresentationStore::new(store.clone())
            .publish_rich_presentation(PublishRichPresentation {
                principal_id: OWNER.to_owned(),
                presentation: record,
                canonical_document,
                event,
            })
            .expect("RichPresentation publishes");

        Fixture {
            _directory: directory,
            database,
            store,
        }
    }

    async fn body_json(response: axum::response::Response) -> Value {
        let bytes = to_bytes(response.into_body(), 1024 * 1024)
            .await
            .expect("bounded response body");
        serde_json::from_slice(&bytes).expect("JSON response")
    }

    fn canonical_json(value: &Value) -> Vec<u8> {
        serde_json::to_vec(value).expect("JSON serializes")
    }

    fn digest(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        format!("sha256:{:x}", Sha256::digest(bytes))
    }

    #[tokio::test]
    async fn owner_reads_verified_document_without_cache_or_private_session_metadata() {
        let fixture = fixture();
        let response = rich_presentation_response(&fixture.store, OWNER, WORKSPACE, PRESENTATION)
            .expect("Workspace owner can read published document");

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|value| value.to_str().ok()),
            Some("no-store")
        );
        let body = body_json(response).await;
        assert_eq!(body["workspace_id"], WORKSPACE);
        assert_eq!(body["conversation_id"], "rich-read-conversation");
        assert_eq!(body["message_id"], "rich-read-message");
        assert_eq!(body["presentation_id"], PRESENTATION);
        assert_eq!(body["schema_version"], 1);
        assert_eq!(
            body["document_size_bytes"],
            body["document"].to_string().len()
        );
        assert_eq!(body["document"]["root_blocks"][0]["kind"], "TEXT_SLICE");
        assert!(body.get("producer_agent_session_id").is_none());
        assert!(body.get("host_instruction_digest").is_none());
        assert!(body.get("host_skill_refs").is_none());
    }

    #[tokio::test]
    async fn owner_reads_semantic_conversation_snapshot_with_optional_presentation_ref() {
        let fixture = fixture();
        let response = conversation_presentation_response(
            &fixture.store,
            OWNER,
            RUNTIME,
            WORKSPACE,
            "rich-read-conversation",
            None,
            50,
        )
        .expect("Conversation owner can read its bounded snapshot");

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|value| value.to_str().ok()),
            Some("no-store")
        );
        let body = body_json(response).await;
        assert_eq!(body["workspace_id"], WORKSPACE);
        assert_eq!(body["conversation_id"], "rich-read-conversation");
        assert_eq!(
            body["origin_sequence"],
            fixture
                .store
                .read_workspace_events(WORKSPACE)
                .unwrap()
                .last()
                .unwrap()
                .origin_sequence
                .to_string()
        );
        assert_eq!(
            body["items"][0]["message"]["message_id"],
            "rich-read-message"
        );
        assert_eq!(
            body["items"][0]["message"]["content"][0]["text"],
            "Hello from LiteCowork"
        );
        assert_eq!(
            body["items"][0]["rich_presentation"]["presentation_id"],
            PRESENTATION
        );
        assert!(body["items"][0].get("document").is_none());
        assert_eq!(body["items"][0]["linked_items"], json!([]));
    }

    #[tokio::test]
    async fn reading_a_presentation_snapshot_journals_no_transient_item() {
        let fixture = fixture();
        let before = fixture
            .store
            .read_workspace_events(WORKSPACE)
            .expect("the Workspace journal is readable")
            .len();

        for _ in 0..3 {
            let response = conversation_presentation_response(
                &fixture.store,
                OWNER,
                RUNTIME,
                WORKSPACE,
                "rich-read-conversation",
                None,
                50,
            )
            .expect("the owner can read the bounded snapshot");
            assert_eq!(response.status(), StatusCode::OK);
        }

        let after = fixture
            .store
            .read_workspace_events(WORKSPACE)
            .expect("the Workspace journal is readable")
            .len();
        assert_eq!(
            before, after,
            "a transient presentation read must not append a domain event"
        );
    }

    #[test]
    fn conversation_snapshot_uses_the_same_nondisclosing_owner_boundary() {
        let fixture = fixture();
        let denied = conversation_presentation_response(
            &fixture.store,
            "foreign-principal",
            RUNTIME,
            WORKSPACE,
            "rich-read-conversation",
            None,
            50,
        )
        .expect_err("foreign owner is denied");
        assert_eq!(denied.status(), StatusCode::NOT_FOUND);

        let invalid_cursor = conversation_presentation_response(
            &fixture.store,
            OWNER,
            RUNTIME,
            WORKSPACE,
            "rich-read-conversation",
            Some("unknown-message"),
            50,
        )
        .expect_err("cursor cannot cross or invent message scope");
        assert_eq!(invalid_cursor.status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn foreign_principal_cannot_read_or_learn_whether_presentation_exists() {
        let fixture = fixture();
        let denied = rich_presentation_response(
            &fixture.store,
            "foreign-principal",
            WORKSPACE,
            PRESENTATION,
        )
        .expect_err("foreign principal must be denied");
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn selecting_another_owned_workspace_does_not_expose_the_presentation() {
        let fixture = fixture();
        let response =
            rich_presentation_response(&fixture.store, OWNER, OTHER_WORKSPACE, PRESENTATION)
                .expect_err(
                    "a presentation bound to a different selected Workspace is unavailable",
                );

        // The owner is allowed to access the selected Workspace, but the presentation
        // is not in it. Keep the same non-disclosing response as an unknown id.
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn selected_workspace_header_is_required_and_rejects_blank_values() {
        let mut headers = axum::http::HeaderMap::new();
        let missing = super::super::selected_workspace(&headers)
            .expect_err("missing selected Workspace must be rejected");
        assert_eq!(missing.status(), StatusCode::BAD_REQUEST);

        headers.insert("x-workspace-id", "  ".parse().expect("header value"));
        let blank = super::super::selected_workspace(&headers)
            .expect_err("blank selected Workspace must be rejected");
        assert_eq!(blank.status(), StatusCode::BAD_REQUEST);

        headers.insert("x-workspace-id", WORKSPACE.parse().expect("header value"));
        assert_eq!(
            super::super::selected_workspace(&headers)
                .expect("valid selected Workspace is retained"),
            WORKSPACE
        );
    }

    #[test]
    fn malformed_rich_presentation_path_ids_are_rejected_by_the_operator_id_policy() {
        for malformed in ["", " \t", "x\nheader", &"x".repeat(201)] {
            assert!(
                !super::super::valid_task_query_id(malformed),
                "malformed id should be rejected: {malformed:?}"
            );
        }
        assert!(super::super::valid_task_query_id(WORKSPACE));
        assert!(super::super::valid_task_query_id(PRESENTATION));
    }

    #[test]
    fn corrupted_stored_digest_fails_closed_without_returning_document() {
        let fixture = fixture();
        let connection = Connection::open(&fixture.database).expect("database opens");
        // Simulate on-disk tampering below the immutable aggregate boundary.
        connection
            .execute_batch("DROP TRIGGER rich_presentation_no_update")
            .expect("test disables immutability guard for corruption injection");
        connection
            .execute(
                "UPDATE rich_presentations SET document_digest=?1 WHERE presentation_id=?2",
                rusqlite::params![format!("sha256:{}", "0".repeat(64)), PRESENTATION],
            )
            .expect("fixture corruption succeeds");
        drop(connection);

        let response = rich_presentation_response(&fixture.store, OWNER, WORKSPACE, PRESENTATION)
            .expect_err("corrupt document must not be served");
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[test]
    fn document_bound_to_another_message_fails_closed() {
        let fixture = fixture();
        let connection = Connection::open(&fixture.database).expect("database opens");
        // Simulate corruption below the immutable aggregate boundary.
        connection
            .execute_batch("DROP TRIGGER rich_presentation_no_update")
            .expect("test disables immutability guard for corruption injection");
        connection
            .execute(
                "INSERT INTO conversation_messages(message_id,conversation_id,author_json,role,turn_id,content_json,created_at) VALUES('foreign-message','rich-read-conversation','{}','AGENT','foreign-turn','[{\"kind\":\"TEXT\",\"text\":\"Hello from LiteCowork\"}]',?1)",
                [NOW],
            )
            .expect("second committed-message fixture persists");
        connection
            .execute(
                "UPDATE rich_presentations SET message_id='foreign-message' WHERE presentation_id=?1",
                [PRESENTATION],
            )
            .expect("fixture message binding corruption succeeds");
        drop(connection);

        let response = rich_presentation_response(&fixture.store, OWNER, WORKSPACE, PRESENTATION)
            .expect_err("document without its committed message must not be served");
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
}
