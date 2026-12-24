#[cfg(test)]
mod connection_operator_projection_tests {
    use super::*;
    use axum::body::Body;
    use axum::extract::FromRef;
    use axum::http::{HeaderValue, Request};
    use domain_workspace::{CreateWorkspace, WorkspaceService};
    use storage_core::BlobPurpose;
    use storage_sqlite::{
        AuthAttemptPurpose, AuthAttemptRecord, AuthAttemptState, FileBlobStore, SqliteConfig,
        SqliteConnectionStore, WorkspaceBlobKey, WorkspaceBlobKeyProvider,
    };
    use tower::ServiceExt;
    use zeroize::Zeroizing;

    #[derive(Clone)]
    struct TestApiState {
        store: SqliteWorkspaceStore,
        principal_id: String,
        runtime_id: String,
        local_incarnation_id: String,
        connection_service: Arc<crate::connection_service::ConnectionService>,
    }

    impl FromRef<TestApiState> for ConnectionsApiState {
        fn from_ref(state: &TestApiState) -> Self {
            Self {
                store: state.store.clone(),
                principal_id: state.principal_id.clone(),
                runtime_id: state.runtime_id.clone(),
                local_incarnation_id: state.local_incarnation_id.clone(),
                connection_service: Arc::clone(&state.connection_service),
            }
        }
    }

    struct TestKeys;

    impl WorkspaceBlobKeyProvider for TestKeys {
        fn current_key(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
        ) -> Result<WorkspaceBlobKey, storage_core::StoreError> {
            Ok(WorkspaceBlobKey {
                version: 1,
                bytes: Zeroizing::new([7_u8; 32]),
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
                    "unknown Connection route test key version".to_owned(),
                ));
            }
            self.current_key(workspace_id, purpose)
        }
    }

    fn test_router() -> (Router, tempfile::TempDir, String) {
        test_router_inner(None)
    }

    fn test_router_with_fake_broker(
        fake: crate::brokered_http::FakeBrokerExchange,
    ) -> (Router, tempfile::TempDir, String) {
        test_router_inner(Some(fake))
    }

    fn test_router_inner(
        fake: Option<crate::brokered_http::FakeBrokerExchange>,
    ) -> (Router, tempfile::TempDir, String) {
        let directory = tempfile::tempdir().expect("connection route fixture");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict route fixture directory");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
            SqliteConfig {
                writer_queue_capacity: 4,
                busy_timeout: std::time::Duration::from_secs(2),
            },
        )
        .expect("SQLite store opens");
        let workspace_id = "workspace-conn-route".to_owned();
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: workspace_id.clone(),
                name: "Connection route".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-conn-route".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                    correlation_id: "correlation-conn-route".to_owned(),
                    causation_id: None,
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                },
            })
            .expect("workspace");
        let connections = SqliteConnectionStore::new(store.clone());
        connections
            .insert_pending_device_auth(AuthAttemptRecord {
                auth_attempt_id: "auth_attempt_route_1".to_owned(),
                workspace_id: workspace_id.clone(),
                principal_id: "principal-1".to_owned(),
                provider_ref: "github.app".to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                version: 1,
                request_id: "request-route-1".to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            })
            .expect("pending");
        let access = format!("secret_{}", "c".repeat(64));
        let refresh = format!("secret_{}", "d".repeat(64));
        connections
            .stage_token_custody_pending(
                &workspace_id,
                "auth_attempt_route_1",
                1,
                &access,
                &refresh,
            )
            .expect("stage");
        connections
            .commit_connected_device_auth(
                &workspace_id,
                "auth_attempt_route_1",
                2,
                "connection-route-1",
                Some("acct-1"),
            )
            .expect("commit");
        let connection_service = Arc::new(match &fake {
            Some(fake) => crate::connection_service::ConnectionService::with_fake_broker_for_test(
                SqliteConnectionStore::new(store.clone()),
                fake.clone(),
                &workspace_id,
                &access,
                b"test-token",
            )
            .expect("fake connection service"),
            None => crate::connection_service::ConnectionService::new_with_store(
                None,
                SqliteConnectionStore::new(store.clone()),
            )
            .expect("connection service"),
        });
        let router = routes_with_state::<TestApiState>().with_state(TestApiState {
            store,
            principal_id: "principal-1".to_owned(),
            runtime_id: "runtime-local".to_owned(),
            local_incarnation_id: "incarnation-local".to_owned(),
            connection_service,
        });
        (router, directory, workspace_id)
    }

    #[tokio::test]
    async fn connection_list_and_get_require_auth_and_omit_secret_refs() {
        let (router, _directory, workspace_id) = test_router();
        let unauth = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/connections")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        let mut listed = Request::builder()
            .uri("/v1/connections?status=CONNECTED")
            .body(Body::empty())
            .expect("request");
        listed.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        listed.extensions_mut().insert(AuthenticatedLocalPeer);
        let listed = router
            .clone()
            .oneshot(listed)
            .await
            .expect("list response");
        assert_eq!(listed.status(), StatusCode::OK);
        assert_eq!(listed.headers()[header::CACHE_CONTROL], "no-store");
        let listed_body = axum::body::to_bytes(listed.into_body(), 64 * 1024)
            .await
            .expect("body");
        let listed_text = String::from_utf8(listed_body.to_vec()).expect("utf8");
        assert!(listed_text.contains("connection-route-1"));
        assert!(!listed_text.contains("secret_"));
        assert!(!listed_text.contains("secret_refs"));

        let mut got = Request::builder()
            .uri("/v1/connections/connection-route-1")
            .body(Body::empty())
            .expect("request");
        got.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        got.extensions_mut().insert(AuthenticatedLocalPeer);
        let got = router.oneshot(got).await.expect("get response");
        assert_eq!(got.status(), StatusCode::OK);
        let got_body = axum::body::to_bytes(got.into_body(), 64 * 1024)
            .await
            .expect("body");
        let got_json: serde_json::Value = serde_json::from_slice(&got_body).expect("json");
        assert_eq!(got_json["status"], "CONNECTED");
        assert_eq!(got_json["account_ref"], "acct-1");
        assert!(got_json.get("secret_refs_json").is_none());
    }

    #[tokio::test]
    async fn device_authorization_begin_fails_closed_and_cancel_is_version_fenced() {
        let (router, _directory, workspace_id) = test_router();
        let mut begin = Request::builder()
            .method("POST")
            .uri("/v1/connections/device-authorization")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-begin-1")
            .body(Body::from(r#"{"workspace_id":"workspace-conn-route"}"#))
            .expect("request");
        begin.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        begin.extensions_mut().insert(AuthenticatedLocalPeer);
        let begin = router
            .clone()
            .oneshot(begin)
            .await
            .expect("begin response");
        assert_eq!(begin.status(), StatusCode::SERVICE_UNAVAILABLE);

        let mut poll = Request::builder()
            .method("POST")
            .uri("/v1/connections/device-authorization/auth_attempt_missing/poll")
            .header("idempotency-key", "idem-poll-1")
            .header("if-match", "1")
            .body(Body::empty())
            .expect("request");
        poll.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        poll.extensions_mut().insert(AuthenticatedLocalPeer);
        let poll = router
            .clone()
            .oneshot(poll)
            .await
            .expect("poll response");
        // No App client ID → fail closed before inventing provider state.
        assert_eq!(poll.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(poll.headers()[header::CACHE_CONTROL], "no-store");

        let mut cancel = Request::builder()
            .method("POST")
            .uri("/v1/connections/device-authorization/auth_attempt_missing/cancel")
            .header("idempotency-key", "idem-cancel-1")
            .header("if-match", "1")
            .body(Body::empty())
            .expect("request");
        cancel.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        cancel.extensions_mut().insert(AuthenticatedLocalPeer);
        let cancel = router.oneshot(cancel).await.expect("cancel response");
        assert_eq!(cancel.status(), StatusCode::NOT_FOUND);
        assert_eq!(cancel.headers()[header::CACHE_CONTROL], "no-store");
    }

    #[tokio::test]
    async fn disconnect_connection_commits_revoked_with_owner_action_required() {
        let (router, _directory, workspace_id) = test_router();
        let mut stale = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/disconnect")
            .header("idempotency-key", "idem-disconnect-stale")
            .header("if-match", "99")
            .body(Body::empty())
            .expect("request");
        stale.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        stale.extensions_mut().insert(AuthenticatedLocalPeer);
        let stale = router
            .clone()
            .oneshot(stale)
            .await
            .expect("stale disconnect");
        assert_eq!(stale.status(), StatusCode::PRECONDITION_FAILED);

        let mut disconnect = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/disconnect")
            .header("idempotency-key", "idem-disconnect-1")
            .header("if-match", "1")
            .body(Body::empty())
            .expect("request");
        disconnect.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        disconnect.extensions_mut().insert(AuthenticatedLocalPeer);
        let disconnect = router
            .clone()
            .oneshot(disconnect)
            .await
            .expect("disconnect response");
        assert_eq!(disconnect.status(), StatusCode::OK);
        assert_eq!(disconnect.headers()[header::CACHE_CONTROL], "no-store");
        let body = axum::body::to_bytes(disconnect.into_body(), 64 * 1024)
            .await
            .expect("body");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(json["status"], "REVOKED");
        assert_eq!(json["remote_revocation"], "OWNER_ACTION_REQUIRED");
        assert_eq!(json["version"], 2);
        assert!(!body.windows(7).any(|window| window == b"secret_"));

        let mut replay = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/disconnect")
            .header("idempotency-key", "idem-disconnect-2")
            .header("if-match", "2")
            .body(Body::empty())
            .expect("request");
        replay.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        replay.extensions_mut().insert(AuthenticatedLocalPeer);
        let replay = router.oneshot(replay).await.expect("replay");
        assert_eq!(replay.status(), StatusCode::OK);
        let replay_body = axum::body::to_bytes(replay.into_body(), 64 * 1024)
            .await
            .expect("body");
        let replay_json: serde_json::Value =
            serde_json::from_slice(&replay_body).expect("json");
        assert_eq!(replay_json["status"], "REVOKED");
        assert_eq!(replay_json["version"], 2);
    }

    #[tokio::test]
    async fn golden_read_fails_closed_without_connector_grant() {
        let (router, _directory, workspace_id) = test_router();
        let mut read = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/golden-read")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-golden-read-1")
            .body(Body::from(
                r#"{"repository_owner":"octo","repository_name":"hello"}"#,
            ))
            .expect("request");
        read.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        read.extensions_mut().insert(AuthenticatedLocalPeer);
        let read = router.oneshot(read).await.expect("golden read");
        // CONNECTED fixture without durable connector grant must not invent provider success.
        assert_eq!(read.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(read.headers()[header::CACHE_CONTROL], "no-store");
        let body = axum::body::to_bytes(read.into_body(), 64 * 1024)
            .await
            .expect("body");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert!(
            json["message"]
                .as_str()
                .unwrap_or_default()
                .contains("connector read grant"),
            "missing-grant path: {json}"
        );
    }

    #[tokio::test]
    async fn golden_read_with_durable_grant_still_fails_closed_without_invocation() {
        let (router, directory, workspace_id) = test_router();
        {
            let connection = rusqlite::Connection::open(directory.path().join("state.sqlite3"))
                .expect("open fixture db");
            connection
                .execute(
                    "INSERT INTO conversations(conversation_id, workspace_id, created_at, version)
                     VALUES ('conversation-route-grant', ?1, '2026-11-29T00:00:00Z', 1)",
                    [&workspace_id],
                )
                .expect("seed conversation");
            connection
                .execute(
                    "INSERT INTO capability_grants(
                        capability_grant_id, scope_kind, conversation_id, task_id, attempt_id,
                        capability_ref_json, allowed_operations_json, resource_scope_json,
                        secret_refs_json, granted_by_json, expires_at, status, created_at, version
                     ) VALUES (
                        'grant-route-1', 'CONVERSATION', 'conversation-route-grant', NULL, NULL,
                        '{\"kind\":\"CONNECTOR\",\"connection_id\":\"connection-route-1\"}',
                        '[\"github.issues.read\"]',
                        '{\"connection_id\":\"connection-route-1\",\"repository_owner\":\"octo\",\"repository_name\":\"hello\"}',
                        '[]', '{\"kind\":\"USER\",\"principal_id\":\"principal-1\"}',
                        '2099-01-01T00:00:00Z', 'ACTIVE', '2026-11-29T00:00:00Z', 1
                     )",
                    [],
                )
                .expect("seed grant");
        }

        let mut read = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/golden-read")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-golden-read-granted")
            .body(Body::from(
                r#"{"repository_owner":"octo","repository_name":"hello"}"#,
            ))
            .expect("request");
        read.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        read.extensions_mut().insert(AuthenticatedLocalPeer);
        let read = router.oneshot(read).await.expect("golden read");
        assert_eq!(read.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(read.into_body(), 64 * 1024)
            .await
            .expect("body");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert!(
            json["message"]
                .as_str()
                .unwrap_or_default()
                .contains("token resolve failed"),
            "granted path with SQLite SecretRef but no keyring bytes should fail resolve: {json}"
        );
        assert!(!body.windows(7).any(|window| window == b"secret_"));
    }

    #[tokio::test]
    async fn golden_write_fails_closed_without_approval() {
        let (router, _directory, workspace_id) = test_router();
        let mut write = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/golden-write")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-golden-write-1")
            .body(Body::from(
                r#"{"repository_owner":"octo","repository_name":"hello","issue_number":1,"body":"hi"}"#,
            ))
            .expect("request");
        write.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        write.extensions_mut().insert(AuthenticatedLocalPeer);
        let write = router.oneshot(write).await.expect("golden write");
        assert_eq!(write.status(), StatusCode::FORBIDDEN);
        assert_eq!(write.headers()[header::CACHE_CONTROL], "no-store");
        let body = axum::body::to_bytes(write.into_body(), 64 * 1024)
            .await
            .expect("body");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(json["code"], "APPROVAL_REQUIRED");
        assert!(
            json["message"]
                .as_str()
                .unwrap_or_default()
                .contains("Needs You Approval"),
            "missing-approval path: {json}"
        );
    }

    #[tokio::test]
    async fn golden_write_with_approved_digest_still_fails_closed_without_effect_admission() {
        let (router, directory, workspace_id) = test_router();
        let idempotency = "idem-golden-write-approved";
        let request = crate::capability_broker::GoldenWriteRequest {
            connection_id: "connection-route-1".to_owned(),
            repository_owner: "octo".to_owned(),
            repository_name: "hello".to_owned(),
            issue_number: 1,
            body: "hi".to_owned(),
            invocation_id: format!("inv_golden_write_{idempotency}"),
        };
        let digest = crate::capability_broker::golden_write_action_digest(&request).expect("digest");
        {
            let connection = rusqlite::Connection::open(directory.path().join("state.sqlite3"))
                .expect("open fixture db");
            connection
                .pragma_update(None, "foreign_keys", "OFF")
                .expect("disable fixture-only foreign keys");
            connection
                .execute(
                    "INSERT INTO tasks(
                        task_id, workspace_id, current_spec_revision, status,
                        lead_agent_binding_id, priority, created_by_json,
                        created_at, updated_at, version
                     ) VALUES (
                        'task-golden-write-1', ?1, 1, 'READY',
                        'fixture-agent-binding', 'NORMAL',
                        '{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}',
                        '2026-11-29T00:00:00Z', '2026-11-29T00:00:00Z', 1
                     )",
                    [&workspace_id],
                )
                .expect("seed task");
            connection
                .execute(
                    "INSERT INTO approvals(
                        approval_id, task_id, kind, action_summary, target_ref_json,
                        scope_digest, action_digest, risk, required_assurance, status,
                        requested_at, resolved_by_json, resolved_at, version
                     ) VALUES (
                        'approval-golden-write-1', 'task-golden-write-1',
                        'github.issues.comment.create', 'Post approved issue comment',
                        '{\"capability_ref\":{\"kind\":\"CONNECTOR\",\"connection_id\":\"connection-route-1\"},\"target_digest\":null,\"execution_method\":\"STRUCTURED_API\",\"effect_id\":null}',
                        ?1, ?2, 'SENSITIVE', 'APPROVE_SENSITIVE', 'APPROVED',
                        '2026-11-29T00:00:00Z',
                        '{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}',
                        '2026-11-29T00:01:00Z', 2
                     )",
                    rusqlite::params![digest.clone(), digest],
                )
                .expect("seed approved");
        }

        let mut write = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/golden-write")
            .header("content-type", "application/json")
            .header("idempotency-key", idempotency)
            .body(Body::from(
                r#"{"repository_owner":"octo","repository_name":"hello","issue_number":1,"body":"hi"}"#,
            ))
            .expect("request");
        write.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        write.extensions_mut().insert(AuthenticatedLocalPeer);
        let write = router.oneshot(write).await.expect("golden write");
        assert_eq!(write.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(write.into_body(), 64 * 1024)
            .await
            .expect("body");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        let message = json["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("token resolve failed")
                || message.contains("Effect admission and brokered POST"),
            "approved settle must advance past MissingApproval without inventing comments: {json}"
        );
        assert!(!message.contains("Needs You Approval"));
        assert!(!body.windows(7).any(|window| window == b"secret_"));
    }

    #[tokio::test]
    async fn golden_write_attempt_scoped_approval_without_live_attempt_fails_closed() {
        let (router, directory, workspace_id) = test_router();
        let idempotency = "idem-golden-write-attempt";
        let request = crate::capability_broker::GoldenWriteRequest {
            connection_id: "connection-route-1".to_owned(),
            repository_owner: "octo".to_owned(),
            repository_name: "hello".to_owned(),
            issue_number: 1,
            body: "hi".to_owned(),
            invocation_id: format!("inv_golden_write_{idempotency}"),
        };
        let digest =
            crate::capability_broker::golden_write_action_digest(&request).expect("digest");
        {
            let connection =
                rusqlite::Connection::open(directory.path().join("state.sqlite3"))
                    .expect("open fixture db");
            connection
                .pragma_update(None, "foreign_keys", "OFF")
                .expect("disable fixture-only foreign keys");
            connection
                .execute(
                    "INSERT INTO tasks(
                        task_id, workspace_id, current_spec_revision, status,
                        lead_agent_binding_id, priority, created_by_json,
                        created_at, updated_at, version
                     ) VALUES (
                        'task-golden-write-2', ?1, 1, 'READY',
                        'fixture-agent-binding', 'NORMAL',
                        '{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}',
                        '2026-11-29T00:00:00Z', '2026-11-29T00:00:00Z', 1
                     )",
                    [&workspace_id],
                )
                .expect("seed task");
            connection
                .execute(
                    "INSERT INTO approvals(
                        approval_id, task_id, requested_by_attempt, kind, action_summary, target_ref_json,
                        scope_digest, action_digest, risk, required_assurance, status,
                        requested_at, resolved_by_json, resolved_at, version
                     ) VALUES (
                        'approval-golden-write-2', 'task-golden-write-2', 'attempt-golden-1',
                        'github.issues.comment.create', 'Post approved issue comment',
                        '{\"capability_ref\":{\"kind\":\"CONNECTOR\",\"connection_id\":\"connection-route-1\"},\"target_digest\":null,\"execution_method\":\"STRUCTURED_API\",\"effect_id\":null}',
                        ?1, ?2, 'SENSITIVE', 'APPROVE_SENSITIVE', 'APPROVED',
                        '2026-11-29T00:00:00Z',
                        '{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}',
                        '2026-11-29T00:01:00Z', 2
                     )",
                    rusqlite::params![digest.clone(), digest],
                )
                .expect("seed attempt-scoped approved");
        }

        let mut write = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/golden-write")
            .header("content-type", "application/json")
            .header("idempotency-key", idempotency)
            .body(Body::from(
                r#"{"repository_owner":"octo","repository_name":"hello","issue_number":1,"body":"hi"}"#,
            ))
            .expect("request");
        write.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        write.extensions_mut().insert(AuthenticatedLocalPeer);
        let write = router.oneshot(write).await.expect("golden write");
        assert_eq!(write.status(), StatusCode::NOT_FOUND);
        let body = axum::body::to_bytes(write.into_body(), 64 * 1024)
            .await
            .expect("body");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        let message = json["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("Attempt is unavailable for golden write"),
            "attempt-scoped approval without a live Attempt must fail closed: {json}"
        );
        let connection =
            rusqlite::Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
        let status: String = connection
            .query_row(
                "SELECT status FROM approvals WHERE approval_id='approval-golden-write-2'",
                [],
                |row| row.get(0),
            )
            .expect("read approval status");
        assert_eq!(status, "APPROVED", "approval must remain unconsumed");
        let uses: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM approval_uses WHERE approval_id='approval-golden-write-2'",
                [],
                |row| row.get(0),
            )
            .expect("count approval uses");
        assert_eq!(uses, 0, "no approval use may be claimed");
    }

    fn seed_attempt_golden_write(
        directory: &tempfile::TempDir,
        workspace_id: &str,
        idempotency: &str,
    ) -> (String, String, String) {
        use sha2::{Digest, Sha256};
        let digest_hex = |bytes: &[u8]| format!("sha256:{}", hex::encode(Sha256::digest(bytes)));
        let canonical_digest = |value: &serde_json::Value| {
            digest_hex(&serde_json_canonicalizer::to_vec(value).expect("canonical"))
        };
        let invocation_id = format!("inv_golden_write_{idempotency}");
        let tagged = format!("hi\n<!-- litecowork:{invocation_id} -->");
        let target = serde_json::json!({
            "kind": "CONNECTOR_WRITE",
            "connection_id": "connection-route-1",
            "repository_owner": "octo",
            "repository_name": "hello",
            "issue_number": 1,
            "body_digest": digest_hex(tagged.as_bytes()),
        });
        let target_digest = canonical_digest(&target);
        let scope_digest = canonical_digest(&serde_json::json!({
            "workspace_id": workspace_id,
            "scope": {
                "kind": "ATTEMPT_EXECUTION",
                "task_id": "task-golden-admit",
                "attempt_id": "attempt-golden-admit",
            },
        }));
        let effect_id = format!("eff_golden_write_{idempotency}");
        let target_ref = serde_json::json!({
            "capability_ref": {"kind": "CONNECTOR", "connection_id": "connection-route-1"},
            "target_digest": target_digest,
            "execution_method": "STRUCTURED_API",
            "effect_id": effect_id,
        });
        let action_digest = canonical_digest(&serde_json::json!({
            "task_id": "task-golden-admit",
            "attempt_id": "attempt-golden-admit",
            "action": "github.issues.comment.create",
            "target": target_ref,
            "scope_digest": scope_digest,
        }));
        let mut connection =
            rusqlite::Connection::open(directory.path().join("state.sqlite3")).expect("open db");
        connection
            .pragma_update(None, "foreign_keys", false)
            .expect("relax fk");
        let tx = connection.transaction().expect("seed tx");
        tx.execute_batch(
            "INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version) VALUES ('runtime-local','{}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL',NULL,'{}','2026-11-30T00:00:00Z',1);
             INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version) VALUES ('incarnation-local','runtime-local','2026-11-30T00:00:00Z','0.1',0,'READY','2026-11-30T00:00:00Z',1);
             UPDATE runtimes SET current_incarnation_id='incarnation-local' WHERE runtime_id='runtime-local';
             INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version) VALUES ('rwb-golden-admit','runtime-local','workspace-conn-route','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','2026-11-30T00:00:00Z','2026-11-30T00:00:00Z',1);
             INSERT INTO agent_profiles(agent_profile_id,provider_key,display_name,discovered_at) VALUES ('profile-golden-admit','OPENCODE','OpenCode','2026-11-30T00:00:00Z');
             INSERT INTO agent_endpoints(endpoint_id,agent_profile_id,protocol,topology,protocol_version,capabilities_json) VALUES ('endpoint-golden-admit','profile-golden-admit','ACP','PROCESS_ADAPTER','1','{}');
             INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version) VALUES ('binding-golden-admit','workspace-conn-route','profile-golden-admit','runtime-local','{}','{}',1,1,'2026-11-30T00:00:00Z',1);
             INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,priority,created_by_json,created_at,updated_at,version) VALUES ('task-golden-admit','workspace-conn-route',1,1,'RUNNING','binding-golden-admit','NORMAL','{}','2026-11-30T00:00:00Z','2026-11-30T00:00:00Z',2);
             INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json) VALUES ('task-golden-admit','workspace-conn-route',1,'[]','Write a comment.','[]','[]','[]','[]','[]','[]','{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}','[]','\"AUTO\"','{}','2026-11-30T00:00:00Z','{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"2026-11-30T00:00:00Z\"}');
             INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version) VALUES ('planner-golden-admit','workspace-conn-route','TASK_PLANNING','task-golden-admit',1,NULL,'binding-golden-admit','endpoint-golden-admit','runtime-local','incarnation-local','CLOSED','2026-11-30T00:00:00Z','2026-11-30T00:00:00Z',3);
             INSERT INTO plan_revisions(task_id,revision,task_spec_revision,produced_by_agent_session_id,produced_by_attempt_id,steps_json,created_at) VALUES ('task-golden-admit',1,1,'planner-golden-admit',NULL,'[]','2026-11-30T00:00:00Z');
             INSERT INTO steps(step_id,task_id,plan_revision,logical_key,title,objective,dependencies_json,required_capabilities_json,acceptance_criteria_json,status,current_attempt_id,created_at,updated_at,version) VALUES ('step-golden-admit','task-golden-admit',1,'write','Write','Post comment','[]','[]','[]','RUNNING','attempt-golden-admit','2026-11-30T00:00:00Z','2026-11-30T00:00:00Z',2);
             INSERT INTO environments(environment_id,runtime_id,provider_kind,class,lifetime,owner_workspace_id,owner_task_id,owner_attempt_id,sharing_scope,name,created_by_incarnation_id,status,health,budget_enforcement_policy,budget_enforcement,source_resources_json,resource_limits_json,network_policy_json,budget_ceiling_json,backup_policy,isolation_json,created_at,updated_at,version) VALUES ('environment-golden-admit','runtime-local','local-bubblewrap','LOCAL_WORKSPACE','ATTEMPT','workspace-conn-route','task-golden-admit','attempt-golden-admit','ATTEMPT_PRIVATE','attempt-golden-admit-environment','incarnation-local','READY','HEALTHY','ALLOW_HOST_MONITORED','HOST_MONITORED','[]','{\"cpu_millis\":1000,\"memory_bytes\":1048576,\"storage_bytes\":1073741824,\"max_processes\":null,\"max_lifetime_seconds\":null}','{\"mode\":\"NONE\",\"allowed_domains\":[],\"max_response_bytes\":0,\"max_download_bytes\":0,\"deny_private_networks\":true}','{\"max_wall_time_ms\":60000,\"max_cost_minor_units\":null,\"currency\":null,\"max_tokens\":null,\"max_child_attempts\":null,\"max_concurrency\":1}','EXCLUDED','{\"filesystem\":\"PRIVATE_COPY\",\"process\":\"CONTAINER\",\"network\":\"NONE\",\"write_scope\":{\"workspace_id\":\"workspace-conn-route\",\"resource_ids\":[]}}','2026-11-30T00:00:00Z','2026-11-30T00:00:00Z',1);
             INSERT INTO attempts(attempt_id,task_id,step_id,agent_binding_id,runtime_id,runtime_incarnation_id,environment_id,agent_session_id,capability_grant_ids_json,execution_lease_id,failover_class,status,created_at,version) VALUES ('attempt-golden-admit','task-golden-admit','step-golden-admit','binding-golden-admit','runtime-local','incarnation-local','environment-golden-admit','session-golden-admit','[]','lease-golden-admit','SAFE_PORTABLE','RUNNING','2026-11-30T00:00:00Z',2);
             INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version,environment_id) VALUES ('session-golden-admit','workspace-conn-route','ATTEMPT_EXECUTION','task-golden-admit',1,'attempt-golden-admit','binding-golden-admit','endpoint-golden-admit','runtime-local','incarnation-local','ACTIVE','2026-11-30T00:00:00Z','2026-11-30T00:00:00Z',2,'environment-golden-admit');
             INSERT INTO execution_leases(lease_id,task_id,step_id,attempt_id,runtime_id,runtime_incarnation_id,epoch,issuer_key_version,fencing_token_digest,state,checkpoint_ref_json,acquired_at,renew_by,expires_at,version) VALUES ('lease-golden-admit','task-golden-admit','step-golden-admit','attempt-golden-admit','runtime-local','incarnation-local',1,1,'sha256:0000000000000000000000000000000000000000000000000000000000000000','ACTIVE',NULL,'2026-11-30T00:00:00Z','2099-01-01T00:00:00Z','2099-01-01T00:00:00Z',1);",
        )
        .expect("seed attempt chain");
        tx.execute(
            "INSERT INTO approvals(
                approval_id, task_id, requested_by_attempt, kind, action_summary, target_ref_json,
                scope_digest, action_digest, risk, required_assurance, status,
                requested_at, resolved_by_json, resolved_at, version
             ) VALUES (
                'approval-golden-admit', 'task-golden-admit', 'attempt-golden-admit',
                'github.issues.comment.create', 'Post approved issue comment',
                ?1, ?2, ?3, 'SENSITIVE', 'APPROVE_SENSITIVE', 'APPROVED',
                '2026-11-30T00:00:00Z',
                '{\"principal_id\":\"principal-1\",\"kind\":\"USER\"}',
                '2026-11-30T00:01:00Z', 2
             )",
            rusqlite::params![target_ref.to_string(), scope_digest, action_digest],
        )
        .expect("seed approval");
        tx.commit().expect("seed commit");
        drop(connection);

        let store = SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            Arc::new(FileBlobStore::new(directory.path().join("blobs"), TestKeys)),
            SqliteConfig {
                writer_queue_capacity: 4,
                busy_timeout: std::time::Duration::from_secs(2),
            },
        )
        .expect("reopen store for grant");
        let connections = storage_sqlite::SqliteConnectionStore::new(store);
        let issued = connections
            .issue_connector_write_grant(
                workspace_id,
                "principal-1",
                "connection-route-1",
                "task-golden-admit",
                "attempt-golden-admit",
                "octo",
                "hello",
                &format!("req-golden-admit-grant-{idempotency}"),
                "grant-golden-admit",
                "2099-01-01T00:00:00Z",
                "2026-11-30T00:00:00Z",
            )
            .expect("issue write grant");
        assert_eq!(issued.capability_grant_id, "grant-golden-admit");
        (invocation_id, effect_id, action_digest)
    }

    #[tokio::test]
    async fn golden_write_attempt_admission_posts_and_acknowledges_effect() {
        let fake: crate::brokered_http::FakeBrokerExchange =
            std::sync::Arc::new(|_method, _url, _purpose, _headers, _body| {
                Box::pin(async move {
                    Ok(crate::brokered_http::BrokeredHttpResponse {
                        status: 201,
                        headers: reqwest::header::HeaderMap::new(),
                        body: br#"{"id":424242}"#.to_vec(),
                    })
                })
            });
        let (router, directory, workspace_id) = test_router_with_fake_broker(fake);
        let idempotency = "idem-golden-admit-ok";
        let (invocation_id, effect_id, _digest) =
            seed_attempt_golden_write(&directory, &workspace_id, idempotency);
        assert_eq!(invocation_id, format!("inv_golden_write_{idempotency}"));

        let mut write = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/golden-write")
            .header("content-type", "application/json")
            .header("idempotency-key", idempotency)
            .body(Body::from(
                r#"{"repository_owner":"octo","repository_name":"hello","issue_number":1,"body":"hi"}"#,
            ))
            .expect("request");
        write.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        write.extensions_mut().insert(AuthenticatedLocalPeer);
        let write = router.oneshot(write).await.expect("golden write");
        let status = write.status();
        let body = axum::body::to_bytes(write.into_body(), 64 * 1024).await.expect("body");
        assert_eq!(status, StatusCode::OK, "body: {}", String::from_utf8_lossy(&body));
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(json["comment_id"], 424242);
        assert_eq!(json["effect_id"], effect_id);
        let connection =
            rusqlite::Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
        let effect_state: String = connection
            .query_row(
                "SELECT state FROM effects WHERE effect_id=?1",
                [&effect_id],
                |row| row.get(0),
            )
            .expect("effect row");
        assert_eq!(effect_state, "ACKNOWLEDGED");
        let uses: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM approval_uses WHERE approval_id='approval-golden-admit'",
                [],
                |row| row.get(0),
            )
            .expect("count uses");
        assert_eq!(uses, 1);
    }

    #[tokio::test]
    async fn golden_write_attempt_admission_transport_failure_marks_ambiguous() {
        let fake: crate::brokered_http::FakeBrokerExchange =
            std::sync::Arc::new(|_method, _url, _purpose, _headers, _body| {
                Box::pin(async move {
                    Err(crate::brokered_http::BrokeredHttpError::Transport(
                        "boom".to_owned(),
                    ))
                })
            });
        let (router, directory, workspace_id) = test_router_with_fake_broker(fake);
        let idempotency = "idem-golden-admit-err";
        let (_invocation_id, effect_id, _digest) =
            seed_attempt_golden_write(&directory, &workspace_id, idempotency);

        let mut write = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/golden-write")
            .header("content-type", "application/json")
            .header("idempotency-key", idempotency)
            .body(Body::from(
                r#"{"repository_owner":"octo","repository_name":"hello","issue_number":1,"body":"hi"}"#,
            ))
            .expect("request");
        write.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        write.extensions_mut().insert(AuthenticatedLocalPeer);
        let write = router.oneshot(write).await.expect("golden write");
        assert_eq!(write.status(), StatusCode::SERVICE_UNAVAILABLE);
        let connection =
            rusqlite::Connection::open(directory.path().join("state.sqlite3")).expect("reopen");
        let effect_state: String = connection
            .query_row(
                "SELECT state FROM effects WHERE effect_id=?1",
                [&effect_id],
                |row| row.get(0),
            )
            .expect("effect row");
        assert_eq!(effect_state, "AMBIGUOUS");
    }

    #[tokio::test]
    async fn disconnect_revokes_then_golden_read_and_write_fail_closed() {
        let (router, _directory, workspace_id) = test_router();
        let mut disconnect = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/disconnect")
            .header("idempotency-key", "idem-revoke-then-deny")
            .header("if-match", "1")
            .body(Body::empty())
            .expect("request");
        disconnect.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        disconnect.extensions_mut().insert(AuthenticatedLocalPeer);
        let disconnect = router
            .clone()
            .oneshot(disconnect)
            .await
            .expect("disconnect");
        assert_eq!(disconnect.status(), StatusCode::OK);
        let disconnect_body = axum::body::to_bytes(disconnect.into_body(), 64 * 1024)
            .await
            .expect("body");
        let disconnect_json: serde_json::Value =
            serde_json::from_slice(&disconnect_body).expect("json");
        assert_eq!(disconnect_json["status"], "REVOKED");
        assert_eq!(
            disconnect_json["remote_revocation"],
            "OWNER_ACTION_REQUIRED"
        );

        let mut read = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/golden-read")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-read-after-revoke")
            .body(Body::from(
                r#"{"repository_owner":"octo","repository_name":"hello"}"#,
            ))
            .expect("request");
        read.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        read.extensions_mut().insert(AuthenticatedLocalPeer);
        let read = router.clone().oneshot(read).await.expect("golden read");
        assert_eq!(read.status(), StatusCode::CONFLICT);

        let mut write = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/golden-write")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-write-after-revoke")
            .body(Body::from(
                r#"{"repository_owner":"octo","repository_name":"hello","issue_number":1,"body":"hi"}"#,
            ))
            .expect("request");
        write.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        write.extensions_mut().insert(AuthenticatedLocalPeer);
        let write = router.oneshot(write).await.expect("golden write");
        assert_eq!(write.status(), StatusCode::CONFLICT);
        assert_eq!(write.headers()[header::CACHE_CONTROL], "no-store");
    }

    #[tokio::test]
    async fn golden_write_route_enforces_trust_policy_engine_before_dispatch() {
        let (router, _directory, workspace_id) = test_router();

        // Without Needs You Approval, PolicyEngine::core_v1() yields RequireApproval
        // and the route fails closed before token resolve or brokered POST.
        let mut unapproved = Request::builder()
            .method("POST")
            .uri("/v1/connections/connection-route-1/golden-write")
            .header("content-type", "application/json")
            .header("idempotency-key", "idem-policy-unapproved")
            .body(Body::from(
                r#"{"repository_owner":"octo","repository_name":"hello","issue_number":1,"body":"hi"}"#,
            ))
            .expect("request");
        unapproved.headers_mut().insert(
            "x-workspace-id",
            HeaderValue::from_str(&workspace_id).expect("workspace header"),
        );
        unapproved.extensions_mut().insert(AuthenticatedLocalPeer);
        let response = router.oneshot(unapproved).await.expect("golden write");
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .expect("body");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(json["code"], "APPROVAL_REQUIRED");
        assert!(
            json["message"]
                .as_str()
                .unwrap_or_default()
                .contains("Needs You Approval"),
            "expected PolicyEngine RequireApproval gate, got {json}"
        );
    }
}
