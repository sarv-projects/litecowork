#[cfg(test)]
mod trigger_host_worker_tests {
    use super::*;

    #[test]
    fn the_worker_stops_without_settling_again() {
        let (stop, receiver) = std::sync::mpsc::sync_channel(1);
        let mut calls = 0_u32;
        run_worker_loop(receiver, std::time::Duration::from_millis(1), || {
            calls += 1;
            stop.try_send(()).expect("request worker stop");
            Ok(())
        });
        assert_eq!(calls, 1);
    }

    #[test]
    fn a_failing_settlement_pass_never_stops_the_worker() {
        let (stop, receiver) = std::sync::mpsc::sync_channel(1);
        let mut calls = 0_u32;
        run_worker_loop(receiver, std::time::Duration::from_millis(1), || {
            calls += 1;
            if calls == 1 {
                return Err("TRIGGER_HOST_LOOKUP_FAILED".to_owned());
            }
            stop.try_send(()).expect("request worker stop");
            Ok(())
        });
        assert_eq!(calls, 2);
    }
}

#[cfg(test)]
mod automation_route_tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use domain_responsibility::{
        AutomationDefinition, AutomationExecutionPolicy, ContractObject, PlacementClass,
        PlacementPreference, RetryPolicy, RoutineCommand, RoutineOwnerScope, RoutineRevisionInput,
        RoutineService, TriggerDefinition, TriggerPlacement, TriggerSpec,
    };
    use domain_workspace::{CreateWorkspace, EventContext, WorkspaceService};
    use sha2::Digest;
    use std::sync::Arc;
    use std::time::Duration;
    use storage_core::{
        BlobPurpose, DeviceIdentityRecord, LocalRuntimeWorkspaceEnrollmentRequest,
        RuntimeIncarnationLocalObservationRecord, RuntimeIncarnationRecord,
        RuntimeIncarnationStateUpdate, RuntimeLifecycleStore, RuntimeRecord,
        RuntimeWorkspaceBindingStore, StoreError, WorkspaceCreateRequest,
    };
    use storage_sqlite::{
        FileBlobStore, SqliteConfig, SqliteWorkspaceStore, WorkspaceBlobKey,
        WorkspaceBlobKeyProvider,
    };
    use tower::ServiceExt;
    use zeroize::Zeroizing;

    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    const WORKSPACE: &str = "automation-route-workspace";
    const OWNER: &str = "automation-route-owner";
    const RUNTIME: &str = "automation-route-runtime";
    const INCARNATION: &str = "automation-route-incarnation";
    const NOW: &str = "2026-10-20T09:00:00Z";

    struct RouteTestKeys;

    impl WorkspaceBlobKeyProvider for RouteTestKeys {
        fn current_key(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            Ok(WorkspaceBlobKey {
                version: 1,
                bytes: Zeroizing::new([17_u8; 32]),
            })
        }

        fn key_by_version(
            &self,
            workspace_id: &str,
            purpose: BlobPurpose,
            version: u32,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            if version != 1 {
                return Err(StoreError::Blob(
                    "unknown Automation route test key version".to_owned(),
                ));
            }
            self.current_key(workspace_id, purpose)
        }
    }

    fn fixture() -> (tempfile::TempDir, SqliteWorkspaceStore) {
        let directory = tempfile::tempdir().expect("temporary Automation route directory");
        #[cfg(unix)]
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
            .expect("private Automation route directory");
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
                name: "Automation route Workspace".to_owned(),
                owner_principal_id: OWNER.to_owned(),
                event: EventContext {
                    event_id: "event-automation-route-workspace".to_owned(),
                    origin_runtime_id: RUNTIME.to_owned(),
                    hlc_timestamp: NOW.to_owned(),
                    correlation_id: "correlation-automation-route-workspace".to_owned(),
                    causation_id: None,
                    recorded_at: NOW.to_owned(),
                },
            })
            .expect("owner Workspace commits");
        enroll_local_runtime(&store);
        (directory, store)
    }

    /// Enrolls this local Runtime in the fixture Workspace.
    ///
    /// The Workspace access check requires an `ACTIVE` local binding, so a route
    /// test has to prove the same runtime identity the daemon uses.
    fn enroll_local_runtime(store: &SqliteWorkspaceStore) {
        let public_key = [31_u8; 32];
        store
            .register_local_incarnation(
                RuntimeRecord {
                    runtime_id: RUNTIME.to_owned(),
                    device_identity: DeviceIdentityRecord {
                        device_id: format!(
                            "ed25519-sha256:{}",
                            hex::encode(sha2::Sha256::digest(public_key))
                        ),
                        public_key: format!("ed25519:{}", hex::encode(public_key)),
                        key_version: 1,
                        issued_at: NOW.to_owned(),
                        display_name: None,
                    },
                    runtime_version: "0.1.0-test".to_owned(),
                    platform: "linux".to_owned(),
                    architecture: "x86_64".to_owned(),
                    roles: vec!["OPERATOR_ENDPOINT".to_owned()],
                    trust_zone: "PERSONAL_DEVICE".to_owned(),
                    availability: "RECOVERING".to_owned(),
                    startup_policy: "MANUAL".to_owned(),
                    current_incarnation_id: INCARNATION.to_owned(),
                    resource_capacity: serde_json::json!({"sampled_at": NOW}),
                    last_seen: NOW.to_owned(),
                },
                RuntimeIncarnationRecord {
                    runtime_incarnation_id: INCARNATION.to_owned(),
                    runtime_id: RUNTIME.to_owned(),
                    process_started_at: NOW.to_owned(),
                    litecowork_version: "0.1.0-test".to_owned(),
                    recovered_from_unclean_shutdown: false,
                    recovery_state: "RECOVERING".to_owned(),
                    ready_at: None,
                    stopped_at: None,
                    version: 1,
                },
                RuntimeIncarnationLocalObservationRecord {
                    runtime_incarnation_id: INCARNATION.to_owned(),
                    os_boot_id: Some("boot-automation-route".to_owned()),
                    observed_at: NOW.to_owned(),
                },
            )
            .expect("the local Runtime registers");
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
            .expect("the Runtime enters its serving state");
        store
            .enroll_local_runtime(LocalRuntimeWorkspaceEnrollmentRequest {
                request: WorkspaceCreateRequest {
                    principal_id: OWNER.to_owned(),
                    request_id: "enroll-automation-route".to_owned(),
                    request_payload: serde_json::json!({"workspace_id": WORKSPACE}),
                },
                expected_workspace_version: 1,
                runtime_workspace_binding_id: "binding-automation-route".to_owned(),
                runtime_id: RUNTIME.to_owned(),
                runtime_incarnation_id: INCARNATION.to_owned(),
                workspace_id: WORKSPACE.to_owned(),
                now: NOW.to_owned(),
                correlation_id: "correlation-automation-route-enrollment".to_owned(),
            })
            .expect("the Runtime enrolls in the Workspace");
    }

    fn routine_revision_input() -> RoutineRevisionInput {
        RoutineRevisionInput {
            objective_template: "Review the project".to_owned(),
            instructions: "Review the project and report the findings".to_owned(),
            input_schema: ContractObject::new(),
            constraints: Vec::new(),
            non_goals: Vec::new(),
            required_outputs: Vec::new(),
            acceptance_criteria: Vec::new(),
            approvals_required: Vec::new(),
            input_bindings: Vec::new(),
            required_capabilities: Vec::new(),
            preferred_agent_binding_id: None,
            placement_preference: PlacementPreference::Class(PlacementClass::Auto),
            budget_ceiling: None,
            verification_policy: ContractObject::new(),
        }
    }

    /// Creates the Routine and the paused Automation the read routes project.
    fn seed_definition(store: &SqliteWorkspaceStore) -> String {
        let routine_store = SqliteRoutineStore::new(
            store.clone(),
            RoutineEventContext {
                event_id: "event-automation-route-routine".to_owned(),
                origin_runtime_id: RUNTIME.to_owned(),
                hlc_timestamp: NOW.to_owned(),
                correlation_id: "correlation-automation-route-routine".to_owned(),
                causation_id: None,
                recorded_at: NOW.to_owned(),
            },
        )
        .expect("Routine adapter");
        RoutineService::new(routine_store)
            .execute(
                &RoutineOwnerScope {
                    principal_id: OWNER.to_owned(),
                    workspace_id: WORKSPACE.to_owned(),
                    request_id: "routine-automation-route".to_owned(),
                },
                RoutineCommand::Create {
                    routine_id: "routine-automation-route".to_owned(),
                    name: "Route Routine".to_owned(),
                    revision: routine_revision_input(),
                },
            )
            .expect("the Routine revision commits");
        let trigger = TriggerSpec {
            trigger_id: "trigger-manual".to_owned(),
            placement: TriggerPlacement::Auto,
            runtime_id: None,
            trigger: TriggerDefinition::Manual,
        };
        let definition = AutomationDefinition {
            routine_id: "routine-automation-route".to_owned(),
            routine_revision: 1,
            triggers: vec![trigger],
            execution_policy: AutomationExecutionPolicy {
                placement_preference: PlacementPreference::Class(PlacementClass::Auto),
                max_concurrent_occurrences: 1,
                overlap_policy: domain_responsibility::OverlapPolicy::Skip,
                retry_policy: RetryPolicy {
                    max_attempts: 1,
                    initial_backoff_ms: 100,
                    max_backoff_ms: 100,
                    multiplier: 1.0,
                    jitter: false,
                    retryable_error_codes: Vec::new(),
                },
                budget_ceiling: None,
                notification_policy: domain_responsibility::AutomationNotification::OnFailure,
                wake_policy: domain_responsibility::WakePolicy::Never,
            },
            coworker_ref: None,
        };
        let coworker_store = SqliteCoworkerStore::new(
            store.clone(),
            CoworkerEventContext {
                event_id: "event-automation-route-automation".to_owned(),
                origin_runtime_id: RUNTIME.to_owned(),
                hlc_timestamp: NOW.to_owned(),
                correlation_id: "correlation-automation-route-automation".to_owned(),
                causation_id: None,
                recorded_at: NOW.to_owned(),
            },
        )
        .expect("Automation adapter");
        ResponsibilityService::new(coworker_store)
            .execute(
                &OwnerCommandScope {
                    principal_id: OWNER.to_owned(),
                    workspace_id: WORKSPACE.to_owned(),
                    request_id: "automation-automation-route".to_owned(),
                },
                ResponsibilityCommand::CreateAutomation {
                    automation_id: "automation-automation-route".to_owned(),
                    name: "Route Automation".to_owned(),
                    definition,
                },
            )
            .expect("the paused Automation commits");
        "automation-automation-route".to_owned()
    }

    fn router(store: SqliteWorkspaceStore) -> axum::Router {
        let (_, stream_shutdown) = tokio::sync::watch::channel(false);
        super::build_operator_router(super::ApiState {
                runtime_stop_sender: None,
            supervisor: crate::operator::test_supervisor(&store, RUNTIME),
        connection_service: crate::operator::connection_service_for_store(&store),
        isolation_store: None,
        preparation_journal: None,
        file_write_handoff_park: None,
            store,
            principal_id: OWNER.to_owned(),
            runtime_id: RUNTIME.to_owned(),
            local_incarnation_id: INCARNATION.to_owned(),
            lifecycle_blockers: Vec::new(),
            runtime_identity: Arc::new(
                storage_sqlite::RuntimeOsPrincipalIdentity::test_support(RUNTIME)
                    .expect("test identity"),
            ),
            stream_admission: Arc::new(tokio::sync::Semaphore::new(2)),
            runtime_inventory_revision: Arc::new(std::sync::atomic::AtomicU64::new(1)),
            stream_shutdown,
        })
    }

    async fn get(router: axum::Router, path: &str) -> (StatusCode, serde_json::Value) {
        let mut request = Request::builder()
            .method("GET")
            .uri(path)
            .header("X-Workspace-ID", WORKSPACE)
            .body(Body::empty())
            .expect("the request is well formed");
        // The Operator API only answers an authenticated local peer.
        request
            .extensions_mut()
            .insert(super::super::AuthenticatedLocalPeer);
        let response = router.oneshot(request).await.expect("the route responds");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .expect("the response body is readable");
        let body = if bytes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
        };
        (status, body)
    }

    #[tokio::test]
    async fn the_health_route_reports_the_projection_of_a_stored_automation() {
        let (_directory, store) = fixture();
        let automation_id = seed_definition(&store);
        let (status, body) = get(
            router(store),
            &format!("/v1/automations/{automation_id}/health"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["automation_id"], automation_id.as_str());
        assert_eq!(body["status"], "PAUSED");
        // The enrolled local Runtime is the trigger host of this Workspace.
        assert_eq!(body["host_ready"], true);
        assert_eq!(
            body["routine_health"]["routine_id"],
            "routine-automation-route"
        );
        assert_eq!(body["routine_health"]["sample_size"], 0);
        assert_eq!(body["routine_health"]["drift_state"], "UNKNOWN");
        assert_eq!(body["drift_state"], "UNKNOWN");
        assert!(body["next_occurrence_at"].is_null());
    }

    #[tokio::test]
    async fn the_occurrence_route_reports_an_empty_history_and_a_missing_automation_is_not_found() {
        let (_directory, store) = fixture();
        let automation_id = seed_definition(&store);
        let (status, body) = get(
            router(store.clone()),
            &format!("/v1/automations/{automation_id}/occurrences"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["items"].as_array().map(Vec::len), Some(0));
        assert!(body["next_cursor"].is_null());

        let (missing, _) = get(router(store), "/v1/automations/automation-missing/health").await;
        assert_eq!(missing, StatusCode::NOT_FOUND);
    }
}
