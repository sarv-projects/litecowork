#[cfg(all(test, target_os = "linux"))]
mod blocking_worker_tests {
    use super::{
        ScanBlockingError, ScanDeadlines, ensure_before_scan_deadline, finalize_scan_result,
        run_blocking_filesystem_work,
    };
    use std::{
        cell::Cell,
        fs,
        time::{Duration, Instant},
    };
    use tokio::sync::oneshot;

    #[test]
    fn final_scan_fence_rejects_a_root_recheck_that_exceeds_the_deadline() {
        let directory = tempfile::tempdir().expect("temporary selected root");
        let selected_path = directory.path().join("selected");
        fs::create_dir(&selected_path).expect("create selected root");
        let selection = crate::local_filesystem::open_selected_directory(&selected_path)
            .expect("open selected root");
        let deadlines = ScanDeadlines {
            traversal: Instant::now() - Duration::from_millis(2),
            final_identity_fence: Instant::now() - Duration::from_millis(1),
        };

        assert!(matches!(
            finalize_scan_result(
                &selection,
                deadlines,
                Err(crate::local_filesystem::LocalFileScanError::Cancelled),
            ),
            Err(ScanBlockingError::DeadlineExceeded)
        ));
    }

    #[test]
    fn final_scan_fence_allows_time_limit_partial_within_reserved_allowance() {
        let directory = tempfile::tempdir().expect("temporary selected root");
        let selected_path = directory.path().join("selected");
        fs::create_dir(&selected_path).expect("create selected root");
        let selection = crate::local_filesystem::open_selected_directory(&selected_path)
            .expect("open selected root");
        let started_at = Instant::now() - Duration::from_secs(7) - Duration::from_millis(100);
        let deadlines = super::ScanDeadlines::from_start(started_at);

        assert_eq!(
            deadlines.final_identity_fence - started_at,
            Duration::from_secs(8)
        );
        assert_eq!(
            deadlines.final_identity_fence - deadlines.traversal,
            Duration::from_secs(1)
        );
        assert!(Instant::now() >= deadlines.traversal);
        assert!(Instant::now() < deadlines.final_identity_fence);
        let result = finalize_scan_result(
            &selection,
            deadlines,
            Ok(crate::local_filesystem::LocalFileScanSummary::default()),
        )
        .expect("root identity fence completes within the reserved allowance");
        assert!(matches!(
            result,
            Err(crate::local_filesystem::LocalFileScanError::Cancelled)
        ));
    }

    #[test]
    fn final_scan_fence_keeps_root_replacement_as_a_conflict() {
        let directory = tempfile::tempdir().expect("temporary selected root");
        let selected_path = directory.path().join("selected");
        let replacement_path = directory.path().join("replacement");
        fs::create_dir(&selected_path).expect("create selected root");
        let selection = crate::local_filesystem::open_selected_directory(&selected_path)
            .expect("open selected root");
        fs::rename(&selected_path, &replacement_path).expect("move selected root");
        fs::create_dir(&selected_path).expect("replace selected root");
        let deadlines = ScanDeadlines::from_start(Instant::now());

        assert!(matches!(
            finalize_scan_result(
                &selection,
                deadlines,
                Err(crate::local_filesystem::LocalFileScanError::Cancelled),
            ),
            Err(ScanBlockingError::RootChanged)
        ));
    }

    #[test]
    fn worker_delayed_past_deadline_never_starts_saved_path_reopen() {
        let deadlines = ScanDeadlines::from_start(Instant::now() - Duration::from_secs(9));
        let path_reopened = Cell::new(false);

        let result = (|| {
            ensure_before_scan_deadline(deadlines.final_identity_fence)?;
            path_reopened.set(true);
            Ok::<(), ScanBlockingError>(())
        })();

        assert!(matches!(result, Err(ScanBlockingError::DeadlineExceeded)));
        assert!(
            !path_reopened.get(),
            "expired worker must do no filesystem I/O"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn slow_filesystem_work_does_not_block_the_operator_executor() {
        let (started_tx, started_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        let worker = tokio::spawn(run_blocking_filesystem_work(move || {
            let _ = started_tx.send(());
            let _ = release_rx.blocking_recv();
        }));

        started_rx.await.expect("blocking filesystem task started");
        let (tick_tx, tick_rx) = oneshot::channel();
        tokio::spawn(async move {
            tokio::task::yield_now().await;
            let _ = tick_tx.send(());
        });
        tokio::time::timeout(Duration::from_millis(100), tick_rx)
            .await
            .expect("Operator executor remains schedulable")
            .expect("executor tick sent");

        let _ = release_tx.send(());
        worker
            .await
            .expect("blocking task join")
            .expect("worker completes");
    }

    #[test]
    fn root_file_location_identity_changes_when_a_path_is_replaced() {
        struct TestIdentity;
        impl crate::local_filesystem::RuntimeIdentityKey for TestIdentity {
            fn keyed_pseudonym(&self, namespace: &str, material: &[u8]) -> String {
                use std::hash::{Hash, Hasher};
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                namespace.hash(&mut hasher);
                material.hash(&mut hasher);
                format!("{:016x}", hasher.finish())
            }
        }

        let identity = TestIdentity;
        let first = super::root_file_location_pseudonym(
            &identity,
            "root-a",
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            b"docs/plan.md",
        );
        let exact_retry = super::root_file_location_pseudonym(
            &identity,
            "root-a",
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            b"docs/plan.md",
        );
        let replacement = super::root_file_location_pseudonym(
            &identity,
            "root-a",
            "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            b"docs/plan.md",
        );

        assert_eq!(first, exact_retry, "retries preserve the location identity");
        assert_ne!(
            first, replacement,
            "a replacement file never rebinds the old ResourceLocation"
        );
    }
}

#[cfg(test)]
mod error_mapping_tests {
    use super::{map_store_error, map_workspace_preflight_result, root_scan_no_store};
    use axum::{
        Router,
        body::to_bytes,
        http::{HeaderValue, StatusCode, header},
        middleware,
        routing::get,
    };
    use serde_json::Value;
    use storage_core::StoreError;
    use tower::ServiceExt;

    async fn error_body(response: axum::response::Response) -> Value {
        let bytes = to_bytes(response.into_body(), 4096)
            .await
            .expect("bounded Operator error response");
        serde_json::from_slice(&bytes).expect("Operator error response is JSON")
    }

    #[tokio::test]
    async fn every_folder_scan_route_response_is_no_store() {
        async fn private_ok() -> &'static str {
            "ok"
        }
        async fn private_rejected() -> (StatusCode, &'static str) {
            (StatusCode::BAD_REQUEST, "rejected")
        }
        let router = Router::new()
            .route("/private/ok", get(private_ok))
            .route("/private/rejected", get(private_rejected))
            .route_layer(middleware::from_fn(root_scan_no_store));

        for path in ["/private/ok", "/private/rejected"] {
            let response = router
                .clone()
                .oneshot(
                    axum::http::Request::get(path)
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .expect("layered response");
            assert_eq!(
                response.headers().get(header::CACHE_CONTROL),
                Some(&HeaderValue::from_static("no-store")),
                "{path} must not be cacheable"
            );
        }
    }

    #[tokio::test]
    async fn runtime_incarnation_fence_conflict_is_not_reported_as_a_stale_root_version() {
        let response = map_store_error(StoreError::Conflict {
            expected: None,
            actual: None,
        });

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(error_body(response).await["code"], "RUNTIME_UNAVAILABLE");
    }

    #[tokio::test]
    async fn versioned_conflict_remains_a_stale_workspace_version() {
        let response = map_store_error(StoreError::Conflict {
            expected: Some(4),
            actual: Some(5),
        });

        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(
            error_body(response).await["code"],
            "STALE_WORKSPACE_VERSION"
        );
    }

    #[tokio::test]
    async fn transient_storage_busy_is_reported_as_retryable_scan_unavailable() {
        let response = map_store_error(StoreError::Busy);

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = error_body(response).await;
        assert_eq!(body["code"], "SCAN_UNAVAILABLE");
        assert_eq!(body["retryable"], true);
    }

    #[tokio::test]
    async fn workspace_preflight_busy_is_reported_as_retryable_scan_unavailable() {
        let Err(response) = map_workspace_preflight_result::<Option<storage_core::Workspace>>(Err(
            StoreError::Busy,
        )) else {
            panic!("busy Workspace preflight must return an Operator error");
        };

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = error_body(response).await;
        assert_eq!(body["code"], "SCAN_UNAVAILABLE");
        assert_eq!(body["retryable"], true);
    }
}

/// Real-route coverage for the folder scan and observed-file projection.
///
/// The synthetic middleware test above proves the layer stamps a response, but not that
/// the production routes are the ones being stamped. These checks drive the mounted
/// routes against real SQLite and assert that an authorized page and every rejected
/// read (foreign owner, stale root version, malformed cursor) are all `no-store`.
#[cfg(test)]
mod route_tests {
    use super::routes;
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use domain_workspace::{
        AddWorkspaceRoot, CreateWorkspace, EventContext, WorkspaceRootService, WorkspaceService,
    };
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use std::{sync::Arc, time::Duration};
    use storage_core::{
        BlobPurpose, DeviceIdentityRecord, LocalFileIdentityBindingRecord,
        RuntimeIncarnationLocalObservationRecord, RuntimeIncarnationRecord,
        RuntimeIncarnationStateUpdate, RuntimeLifecycleStore, RuntimeRecord,
        RuntimeWorkspaceBindingStore, StoreError, WorkspaceCreateRequest,
    };
    use storage_sqlite::{
        FileBlobStore, RuntimeOsPrincipalIdentity, SqliteConfig, SqliteWorkspaceStore,
        WorkspaceBlobKey, WorkspaceBlobKeyProvider,
    };
    use tower::ServiceExt;
    use zeroize::Zeroizing;

    const OWNER: &str = "root-scan-route-owner";
    const FOREIGN_OWNER: &str = "root-scan-route-other-owner";
    const WORKSPACE: &str = "workspace-root-scan-route";
    const ROOT: &str = "root-scan-route";
    const RUNTIME: &str = "runtime-root-scan-route";
    const INCARNATION: &str = "incarnation-root-scan-route";
    const NOW: &str = "2026-10-20T10:00:00Z";

    struct RouteTestKeys;

    impl WorkspaceBlobKeyProvider for RouteTestKeys {
        fn current_key(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            Ok(WorkspaceBlobKey {
                version: 1,
                bytes: Zeroizing::new([41_u8; 32]),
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

    struct RouteFixture {
        _directory: tempfile::TempDir,
        state: super::super::ApiState,
    }

    fn fixture() -> RouteFixture {
        let directory = tempfile::tempdir().expect("temporary scan route store");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict the test state directory to its owner");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            Arc::new(FileBlobStore::new(
                directory.path().join("blobs"),
                RouteTestKeys,
            )),
            SqliteConfig {
                writer_queue_capacity: 8,
                busy_timeout: Duration::from_secs(2),
            },
        )
        .expect("real SQLite store opens");
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: WORKSPACE.to_owned(),
                name: "Scan route workspace".to_owned(),
                owner_principal_id: OWNER.to_owned(),
                event: EventContext {
                    event_id: "workspace-created-scan-route".to_owned(),
                    origin_runtime_id: RUNTIME.to_owned(),
                    hlc_timestamp: NOW.to_owned(),
                    correlation_id: "correlation-scan-route".to_owned(),
                    causation_id: None,
                    recorded_at: NOW.to_owned(),
                },
            })
            .expect("Workspace commits");
        let public_key = [29_u8; 32];
        store
            .register_local_incarnation(
                RuntimeRecord {
                    runtime_id: RUNTIME.to_owned(),
                    device_identity: DeviceIdentityRecord {
                        device_id: format!(
                            "ed25519-sha256:{}",
                            hex::encode(Sha256::digest(public_key))
                        ),
                        public_key: format!("ed25519:{}", hex::encode(public_key)),
                        key_version: 1,
                        issued_at: NOW.to_owned(),
                        display_name: None,
                    },
                    runtime_version: "0.1.0-scan-route".to_owned(),
                    platform: std::env::consts::OS.to_owned(),
                    architecture: std::env::consts::ARCH.to_owned(),
                    roles: vec!["OPERATOR_ENDPOINT".to_owned()],
                    trust_zone: "PERSONAL_DEVICE".to_owned(),
                    availability: "RECOVERING".to_owned(),
                    startup_policy: "MANUAL".to_owned(),
                    current_incarnation_id: INCARNATION.to_owned(),
                    resource_capacity: json!({"sampled_at": NOW}),
                    last_seen: NOW.to_owned(),
                },
                RuntimeIncarnationRecord {
                    runtime_incarnation_id: INCARNATION.to_owned(),
                    runtime_id: RUNTIME.to_owned(),
                    process_started_at: NOW.to_owned(),
                    litecowork_version: "0.1.0-scan-route".to_owned(),
                    recovered_from_unclean_shutdown: false,
                    recovery_state: "RECOVERING".to_owned(),
                    ready_at: None,
                    stopped_at: None,
                    version: 1,
                },
                RuntimeIncarnationLocalObservationRecord {
                    runtime_incarnation_id: INCARNATION.to_owned(),
                    os_boot_id: Some("scan-route-boot".to_owned()),
                    observed_at: NOW.to_owned(),
                },
            )
            .expect("local Runtime registers");
        store
            .transition_local_incarnation(RuntimeIncarnationStateUpdate {
                runtime_id: RUNTIME.to_owned(),
                runtime_incarnation_id: INCARNATION.to_owned(),
                expected_version: 1,
                recovery_state: "DEGRADED".to_owned(),
                availability: "DEGRADED".to_owned(),
                observed_at: NOW.to_owned(),
                stopped_at: None,
            })
            .expect("Runtime becomes available for local work");
        store
            .enroll_local_runtime(storage_core::LocalRuntimeWorkspaceEnrollmentRequest {
                request: WorkspaceCreateRequest {
                    principal_id: OWNER.to_owned(),
                    request_id: "runtime-enrollment-scan-route".to_owned(),
                    request_payload: json!({"workspace_id": WORKSPACE}),
                },
                expected_workspace_version: 1,
                runtime_workspace_binding_id: "runtime-binding-scan-route".to_owned(),
                runtime_id: RUNTIME.to_owned(),
                runtime_incarnation_id: INCARNATION.to_owned(),
                workspace_id: WORKSPACE.to_owned(),
                now: NOW.to_owned(),
                correlation_id: "correlation-scan-route-enrollment".to_owned(),
            })
            .expect("Runtime enrolls in Workspace");
        let marker = "scan-route-root-identity";
        let identity_digest = format!("sha256:{}", hex::encode(Sha256::digest(marker.as_bytes())));
        let file_identity_digest = hex::encode(Sha256::digest(marker.as_bytes()));
        let platform_kind = if cfg!(target_os = "windows") {
            "WINDOWS_VOLUME_FILE_ID_128"
        } else if cfg!(target_os = "macos") {
            "MACOS_DEVICE_INODE"
        } else {
            "LINUX_DEVICE_INODE"
        };
        let private_locator = {
            #[cfg(windows)]
            {
                let path = "C:\\Users\\Owner\\LiteCowork\\ScanRouteRoot";
                let bytes = path
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>();
                format!("windows-path-u16le-b64:{}", URL_SAFE_NO_PAD.encode(bytes))
            }
            #[cfg(unix)]
            {
                let path = b"/tmp/litecowork-scan-route";
                format!("unix-path-b64:{}", URL_SAFE_NO_PAD.encode(path))
            }
        };
        let (raw_filesystem_instance_id, raw_file_id) = if cfg!(target_os = "windows") {
            (
                "0123456789abcdef".to_owned(),
                "0123456789abcdef0123456789abcdef".to_owned(),
            )
        } else {
            (
                "scan-route-device".to_owned(),
                "scan-route-inode".to_owned(),
            )
        };
        WorkspaceRootService::new(store.clone())
            .add_root(AddWorkspaceRoot {
                workspace_id: WORKSPACE.to_owned(),
                expected_workspace_version: 1,
                principal_id: OWNER.to_owned(),
                request_id: "root-create-scan-route".to_owned(),
                resource_id: "resource-scan-route".to_owned(),
                identity_digest: identity_digest.clone(),
                file_identity: json!({
                    "filesystem_instance_id": format!("sha256:{file_identity_digest}"),
                    "volume_id": null,
                    "file_id": format!("sha256:{file_identity_digest}"),
                    "generation": null,
                    "platform_kind": platform_kind,
                }),
                location_id: "location-scan-route".to_owned(),
                locator_ref_id: "locator-ref-scan-route".to_owned(),
                workspace_root_id: ROOT.to_owned(),
                runtime_id: RUNTIME.to_owned(),
                runtime_incarnation_id: INCARNATION.to_owned(),
                private_locator,
                file_identity_binding: LocalFileIdentityBindingRecord {
                    location_id: "location-scan-route".to_owned(),
                    runtime_id: RUNTIME.to_owned(),
                    runtime_incarnation_id: INCARNATION.to_owned(),
                    raw_filesystem_instance_id,
                    raw_volume_id: None,
                    raw_file_id,
                    raw_generation: None,
                    platform_kind: platform_kind.to_owned(),
                    observed_at: NOW.to_owned(),
                },
                display_name: "Scan route root".to_owned(),
                watch_policy: "METADATA".to_owned(),
                replication_policy: "NONE".to_owned(),
                event: EventContext {
                    event_id: "root-created-scan-route".to_owned(),
                    origin_runtime_id: RUNTIME.to_owned(),
                    hlc_timestamp: NOW.to_owned(),
                    correlation_id: "correlation-root-scan-route".to_owned(),
                    causation_id: None,
                    recorded_at: NOW.to_owned(),
                },
            })
            .expect("WorkspaceRoot commits");
        let runtime_identity =
            RuntimeOsPrincipalIdentity::test_support(RUNTIME).expect("test OS identity");
        let (_shutdown_sender, stream_shutdown) = tokio::sync::watch::channel(false);
        let supervisor = Arc::new(crate::agents::AgentSessionSupervisor::new(
            store.clone(),
            RUNTIME.to_owned(),
        ));
        let connection_service = crate::operator::connection_service_for_store(&store);
        let state = super::super::ApiState {
                runtime_stop_sender: None,
            store,
            principal_id: OWNER.to_owned(),
            runtime_id: RUNTIME.to_owned(),
            local_incarnation_id: INCARNATION.to_owned(),
            lifecycle_blockers: Vec::new(),
            runtime_identity: Arc::new(runtime_identity),
            stream_admission: Arc::new(tokio::sync::Semaphore::new(1)),
            runtime_inventory_revision: Arc::new(std::sync::atomic::AtomicU64::new(1)),
            stream_shutdown,
            supervisor,
            connection_service,
            isolation_store: None,
            preparation_journal: None,
            file_write_handoff_park: None,
        };
        RouteFixture {
            _directory: directory,
            state,
        }
    }

    fn fork_state(state: &super::super::ApiState, principal_id: &str) -> super::super::ApiState {
        super::super::ApiState {
            runtime_stop_sender: state.runtime_stop_sender.clone(),
            store: state.store.clone(),
            principal_id: principal_id.to_owned(),
            runtime_id: state.runtime_id.clone(),
            local_incarnation_id: state.local_incarnation_id.clone(),
            lifecycle_blockers: state.lifecycle_blockers.clone(),
            runtime_identity: state.runtime_identity.clone(),
            stream_admission: state.stream_admission.clone(),
            runtime_inventory_revision: state.runtime_inventory_revision.clone(),
            stream_shutdown: state.stream_shutdown.clone(),
            supervisor: state.supervisor.clone(),
            connection_service: state.connection_service.clone(),
            isolation_store: state.isolation_store.clone(),
            preparation_journal: state.preparation_journal.clone(),
            file_write_handoff_park: state.file_write_handoff_park.clone(),
        }
    }

    fn observation_request(root_version: &str) -> Request<Body> {
        Request::get(format!("/v1/workspace-roots/{ROOT}/observations"))
            .header("x-workspace-id", WORKSPACE)
            .header("if-match", root_version)
            .body(Body::empty())
            .expect("observation request builds")
    }

    fn scan_request(root_version: &str, key: &str) -> Request<Body> {
        Request::post(format!("/v1/workspace-roots/{ROOT}/scan"))
            .header("x-workspace-id", WORKSPACE)
            .header("if-match", root_version)
            .header("idempotency-key", key)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .expect("scan request builds")
    }

    fn assert_no_store(response: &axum::response::Response) {
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL),
            Some(&header::HeaderValue::from_static("no-store")),
            "folder metadata must never be retained by a cache or intermediary",
        );
    }

    #[tokio::test]
    async fn an_authorized_observation_page_is_never_cacheable() {
        let fixture = fixture();
        let response = routes()
            .with_state(fixture.state)
            .oneshot(observation_request("1"))
            .await
            .expect("observation route responds");

        assert_eq!(response.status(), StatusCode::OK);
        assert_no_store(&response);
        let body = to_bytes(response.into_body(), 64 * 1024)
            .await
            .expect("bounded observation page");
        let body: serde_json::Value = serde_json::from_slice(&body).expect("observation page JSON");
        assert_eq!(body["workspace_id"], WORKSPACE);
        assert_eq!(body["workspace_root_id"], ROOT);
        assert_eq!(body["items"].as_array().map(Vec::len), Some(0));
        assert!(body["next_cursor"].is_null());
    }

    #[tokio::test]
    async fn a_stale_root_version_rejection_is_never_cacheable() {
        let fixture = fixture();
        let response = routes()
            .with_state(fixture.state)
            .oneshot(observation_request("99"))
            .await
            .expect("observation route responds");

        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_no_store(&response);
    }

    #[tokio::test]
    async fn a_foreign_owner_rejection_is_nondisclosing_and_never_cacheable() {
        let fixture = fixture();
        let foreign = fork_state(&fixture.state, FOREIGN_OWNER);
        let response = routes()
            .with_state(foreign)
            .oneshot(observation_request("1"))
            .await
            .expect("observation route responds");

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_no_store(&response);
        let body = to_bytes(response.into_body(), 16 * 1024)
            .await
            .expect("bounded rejection body");
        let body = String::from_utf8_lossy(&body).to_string();
        assert!(!body.contains("Scan route root"));
        assert!(!body.contains(ROOT));
    }

    #[tokio::test]
    async fn a_rejected_scan_request_is_never_cacheable() {
        let fixture = fixture();
        let response = routes()
            .with_state(fixture.state)
            .oneshot(scan_request("99", "scan-route-stale-version"))
            .await
            .expect("scan route responds");

        let expected_status = if cfg!(target_os = "macos") {
            StatusCode::NOT_IMPLEMENTED
        } else {
            StatusCode::CONFLICT
        };
        assert_eq!(response.status(), expected_status);
        assert_no_store(&response);
    }

    #[tokio::test]
    async fn a_rejected_scan_request_for_a_foreign_owner_is_never_cacheable() {
        let fixture = fixture();
        let foreign = fork_state(&fixture.state, FOREIGN_OWNER);
        let response = routes()
            .with_state(foreign)
            .oneshot(scan_request("1", "scan-route-foreign-owner"))
            .await
            .expect("scan route responds");

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_no_store(&response);
    }

    #[tokio::test]
    async fn a_malformed_observation_cursor_is_never_cacheable() {
        let fixture = fixture();
        let request = Request::get(format!(
            "/v1/workspace-roots/{ROOT}/observations?cursor=not-a-cursor"
        ))
        .header("x-workspace-id", WORKSPACE)
        .header("if-match", "1")
        .body(Body::empty())
        .expect("observation request builds");
        let response = routes()
            .with_state(fixture.state)
            .oneshot(request)
            .await
            .expect("observation route responds");

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_no_store(&response);
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn map_local_directory_error(error: crate::local_filesystem::LocalDirectoryError) -> Response {
    use crate::local_filesystem::LocalDirectoryError;
    match error {
        LocalDirectoryError::UnsupportedPlatform => super::operator_error(
            StatusCode::NOT_IMPLEMENTED,
            "SCAN_UNSUPPORTED_PLATFORM",
            "Metadata scanning is not available on this platform",
        ),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        LocalDirectoryError::ScanDeadlineExceeded => super::operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "SCAN_UNAVAILABLE",
            "The scan worker could not verify the selected folder before its time limit; retry with the same idempotency key",
        ),
        _ => super::operator_error(
            StatusCode::CONFLICT,
            "RESOURCE_IDENTITY_UNAVAILABLE",
            "The saved folder could not be verified. Check the folder or remove and add it again.",
        ),
    }
}
