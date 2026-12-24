/// Authenticated Runtime stop (`requestLocalRuntimeStop`). Fences nothing by
/// itself: it gates on the durable stop preview, then signals the lifecycle
/// thread, which fences admission before persisting DRAINING and reaches
/// STOPPED only after admitted handlers settle within their bound. Durable
/// BLOCKED work refuses for every drain choice; an UNKNOWN preview (no live-
/// work observer yet) refuses unless the owner explicitly chose STOP_ANYWAY,
/// whose receipt still records the UNKNOWN blocker.
async fn request_local_runtime_stop(
    State(state): State<RuntimeLifecycleApiState>,
    headers: HeaderMap,
    Json(request): Json<crate::runtime_stop_operator::StopRuntimeRequest>,
) -> Result<Response, Response> {
    use crate::runtime_stop_operator::{
        DrainChoice, RuntimeDrainReceiptView, StopDecision, StoredStopReceipt,
    };

    let idempotency = idempotency_key(&headers)?;
    let expected_version = parse_if_match(&headers)?;
    let choice = DrainChoice::parse(&request.drain_choice).ok_or_else(|| {
        operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "drain_choice must be CANCEL, HANDOFF_ELIGIBLE or STOP_ANYWAY",
        )
    })?;
    let expected_incarnation_id = request.expected_incarnation_id.trim();
    if expected_incarnation_id.is_empty()
        || expected_incarnation_id.len() > 256
        || expected_incarnation_id.chars().any(char::is_control)
    {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "expected_incarnation_id is invalid",
        ));
    }
    let fingerprint = format!(
        "{}:{}:{}",
        choice.as_str(),
        expected_incarnation_id,
        expected_version
    );
    {
        let receipts = state.stop_receipts.lock().map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Runtime stop is unavailable",
            )
        })?;
        if let Some(stored) = receipts.get(&idempotency) {
            if stored.fingerprint != fingerprint {
                return Err(operator_error(
                    StatusCode::CONFLICT,
                    "CONFLICT",
                    "Idempotency-Key was reused with a different Runtime stop request",
                ));
            }
            let mut response = Json(stored.receipt.clone()).into_response();
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("no-store"),
            );
            *response.status_mut() = StatusCode::ACCEPTED;
            return Ok(response);
        }
    }

    let snapshot = state
        .store
        .read_local_lifecycle_snapshot(&state.runtime_id, &state.local_incarnation_id)
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Runtime lifecycle status is unavailable",
            )
        })?
        .ok_or_else(|| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "RUNTIME_UNAVAILABLE",
                "Current Runtime incarnation could not be verified",
            )
        })?;
    if expected_incarnation_id != state.local_incarnation_id {
        return Err(operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "expected_incarnation_id does not match the current Runtime incarnation",
        ));
    }
    if snapshot.incarnation.version != expected_version {
        return Err(operator_error(
            StatusCode::PRECONDITION_FAILED,
            "STALE_VERSION",
            "Runtime incarnation version does not match If-Match",
        ));
    }
    if matches!(
        snapshot.incarnation.recovery_state.as_str(),
        "DRAINING" | "STOPPING" | "STOPPED"
    ) {
        return Err(operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Runtime incarnation is already stopping",
        ));
    }

    let observation = state
        .store
        .read_runtime_stop_observation(&state.runtime_id, &state.local_incarnation_id)
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Runtime stop preview is unavailable",
            )
        })?
        .ok_or_else(|| {
            operator_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "RUNTIME_UNAVAILABLE",
                "Current Runtime incarnation could not be verified",
            )
        })?;
    let observed_at = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Runtime stop preview is unavailable",
            )
        })?;
    let preview = crate::runtime_stop_operator::build_stop_preview(
        &state.runtime_id,
        &state.local_incarnation_id,
        &observed_at,
        observation,
        crate::runtime_stop_operator::LiveWorkObservation::Unobserved,
    );
    let accepted = match crate::runtime_stop_operator::decide_stop(&preview, choice) {
        StopDecision::Refuse => false,
        StopDecision::Signal => {
            let sender = state.stop_sender.as_ref().ok_or_else(|| {
                operator_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "DEPENDENCY_UNAVAILABLE",
                    "Runtime stop signal is unavailable",
                )
            })?;
            match sender.try_send(()) {
                Ok(()) | Err(std::sync::mpsc::TrySendError::Full(_)) => true,
                Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                    return Err(operator_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "DEPENDENCY_UNAVAILABLE",
                        "Runtime stop signal is unavailable",
                    ));
                }
            }
        }
    };
    let receipt = RuntimeDrainReceiptView {
        runtime_id: state.runtime_id.clone(),
        runtime_incarnation_id: state.local_incarnation_id.clone(),
        accepted,
        affected_task_ids: preview.dependent_task_ids.clone(),
        affected_automation_ids: preview.dependent_automation_ids.clone(),
        blockers: preview.blockers.clone(),
    };
    {
        let mut receipts = state.stop_receipts.lock().map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Runtime stop is unavailable",
            )
        })?;
        receipts.insert(
            idempotency,
            StoredStopReceipt {
                fingerprint,
                receipt: receipt.clone(),
            },
        );
    }
    let mut response = Json(receipt).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    *response.status_mut() = StatusCode::ACCEPTED;
    Ok(response)
}
fn runtime_lifecycle_response(
    snapshot: storage_core::LocalRuntimeLifecycleSnapshot,
    expected_runtime_id: &str,
    expected_incarnation_id: &str,
    lifecycle_blockers: Vec<RuntimeLifecycleBlocker>,
) -> Result<Response, Response> {
    if snapshot.runtime_id != expected_runtime_id
        || snapshot.incarnation.runtime_id != expected_runtime_id
        || snapshot.incarnation.runtime_incarnation_id != expected_incarnation_id
        || !matches!(
            snapshot.startup_policy.as_str(),
            "MANUAL" | "LOGIN_BACKGROUND" | "ALWAYS_ON_SERVICE"
        )
        || !matches!(
            snapshot.availability.as_str(),
            "PAIRING"
                | "STARTING"
                | "RECOVERING"
                | "ONLINE"
                | "DEGRADED"
                | "DRAINING"
                | "OFFLINE"
                | "REVOKED"
        )
        || !matches!(
            snapshot.incarnation.recovery_state.as_str(),
            "STARTING" | "RECOVERING" | "READY" | "DEGRADED" | "DRAINING" | "STOPPING" | "STOPPED"
        )
    {
        return Err(operator_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "RUNTIME_UNAVAILABLE",
            "Current Runtime lifecycle status is invalid",
        ));
    }

    let blockers = lifecycle_blockers
        .into_iter()
        .enumerate()
        .map(|(index, blocker)| {
            let (code, safe_message, resolution_hint) =
                runtime_lifecycle_blocker_copy(&blocker.code);
            RuntimeLifecycleBlockerView {
                blocker_id: format!("local-runtime:{expected_runtime_id}:blocker:{}", index + 1),
                code,
                safe_message,
                resolution_hint,
                created_at: blocker.created_at,
            }
        })
        .collect();
    let view = RuntimeLifecycleView {
        runtime_id: snapshot.runtime_id,
        startup_policy: snapshot.startup_policy,
        incarnation: snapshot.incarnation,
        availability: snapshot.availability,
        blockers,
    };
    let mut response = Json(view).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

fn runtime_lifecycle_blocker_copy(code: &str) -> (&'static str, &'static str, &'static str) {
    match code {
        "TASK_ATTEMPT_ADMISSION_NOT_INTEGRATED" => (
            "DEPENDENCY_UNAVAILABLE",
            "Task execution admission is unavailable in this Runtime.",
            "Wait until local Task execution services are available before assigning work.",
        ),
        "TRUST_EFFECT_RECONCILIATION_NOT_INTEGRATED" => (
            "DEPENDENCY_UNAVAILABLE",
            "Trust and Effect reconciliation is unavailable in this Runtime.",
            "Do not dispatch external work until reconciliation support is available.",
        ),
        "ATTEMPT_PROCESS_SCOPE_RECOVERY_REQUIRED" => (
            "RUNTIME_UNAVAILABLE",
            "Interrupted Attempt containment needs recovery.",
            "Resolve local Attempt process-scope recovery before enabling execution.",
        ),
        "ATTEMPT_PROCESS_SCOPE_IDENTITY_UNAVAILABLE" => (
            "RUNTIME_UNAVAILABLE",
            "Runtime cannot verify prior Attempt containment state.",
            "Review local Runtime recovery state before enabling execution.",
        ),
        "EXPIRED_EXECUTION_LEASE_RECOVERY_FAILED" => (
            "RUNTIME_UNAVAILABLE",
            "Expired execution lease recovery did not complete.",
            "Keep work stopped until the local Runtime has reconciled expired leases.",
        ),
        "CONVERSATION_SESSION_RECOVERY_FAILED" => (
            "RUNTIME_UNAVAILABLE",
            "Conversation turn recovery did not complete.",
            "Review interrupted Conversation turns before sending new messages.",
        ),
        "AGENT_HOST_PROCESS_RECOVERY_FAILED" => (
            "RUNTIME_UNAVAILABLE",
            "A prior native agent process could not be verified as stopped.",
            "Keep agent work paused and review the local Runtime recovery details before retrying.",
        ),
        _ => (
            "RUNTIME_UNAVAILABLE",
            "Runtime recovery has unresolved requirements.",
            "Review the local Runtime status and retry recovery when it is safe.",
        ),
    }
}

#[cfg(test)]
mod runtime_stop_route_tests {
    use super::{
        AuthenticatedLocalPeer, RuntimeLifecycleApiState, SqliteWorkspaceStore,
        runtime_lifecycle_router,
    };
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use serde_json::{Value, json};
    use std::sync::mpsc;
    use storage_core::{
        BlobPurpose, RuntimeIncarnationRecord, RuntimeIncarnationStateUpdate,
        RuntimeLifecycleStore, RuntimeRecord, StoreError,
        
    };
    use storage_sqlite::{
        FileBlobStore, SqliteConfig, WorkspaceBlobKey, WorkspaceBlobKeyProvider,
    };
    use sha2::Digest as _;
    use tower::ServiceExt;
    use zeroize::Zeroizing;

    #[derive(Clone)]
    struct StopTestKeys;

    impl WorkspaceBlobKeyProvider for StopTestKeys {
        fn current_key(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            Ok(WorkspaceBlobKey {
                version: 1,
                bytes: Zeroizing::new([37_u8; 32]),
            })
        }

        fn key_by_version(
            &self,
            _workspace_id: &str,
            _purpose: BlobPurpose,
            version: u32,
        ) -> Result<WorkspaceBlobKey, StoreError> {
            if version != 1 {
                return Err(StoreError::Blob("unknown test key version".to_owned()));
            }
            Ok(WorkspaceBlobKey {
                version: 1,
                bytes: Zeroizing::new([37_u8; 32]),
            })
        }
    }

    const RUNTIME_ID: &str = "runtime-stop-route";
    const INCARNATION_ID: &str = "incarnation-stop-route";
    const NOW: &str = "2026-12-15T10:00:00Z";

    fn stop_router() -> (
        axum::Router,
        tempfile::TempDir,
        mpsc::Receiver<()>,
        u64,
    ) {
        let directory = tempfile::tempdir().expect("temporary Runtime data directory");
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state.sqlite3"),
            std::sync::Arc::new(FileBlobStore::new(
                directory.path().join("blobs"),
                StopTestKeys,
            )),
            SqliteConfig {
                writer_queue_capacity: 4,
                busy_timeout: std::time::Duration::from_secs(2),
            },
        )
        .expect("real SQLite store opens");
        let public_key = [7_u8; 32];
        let device_id = format!(
            "ed25519-sha256:{}",
            hex::encode(sha2::Sha256::digest(public_key))
        );
        store
            .register_local_incarnation(
                RuntimeRecord {
                    runtime_id: RUNTIME_ID.to_owned(),
                    device_identity: storage_core::DeviceIdentityRecord {
                        device_id,
                        public_key: format!("ed25519:{}", hex::encode(public_key)),
                        key_version: 1,
                        issued_at: NOW.to_owned(),
                        display_name: None,
                    },
                    runtime_version: "0.1.0-test".to_owned(),
                    platform: "windows".to_owned(),
                    architecture: "x86_64".to_owned(),
                    roles: vec!["OPERATOR_ENDPOINT".to_owned()],
                    trust_zone: "PERSONAL_DEVICE".to_owned(),
                    availability: "RECOVERING".to_owned(),
                    startup_policy: "MANUAL".to_owned(),
                    current_incarnation_id: INCARNATION_ID.to_owned(),
                    resource_capacity: json!({"sampled_at": NOW}),
                    last_seen: NOW.to_owned(),
                },
                RuntimeIncarnationRecord {
                    runtime_incarnation_id: INCARNATION_ID.to_owned(),
                    runtime_id: RUNTIME_ID.to_owned(),
                    process_started_at: NOW.to_owned(),
                    litecowork_version: "0.1.0-test".to_owned(),
                    recovered_from_unclean_shutdown: false,
                    recovery_state: "RECOVERING".to_owned(),
                    ready_at: None,
                    stopped_at: None,
                    version: 1,
                },
                storage_core::RuntimeIncarnationLocalObservationRecord {
                    runtime_incarnation_id: INCARNATION_ID.to_owned(),
                    os_boot_id: Some("test-boot-id".to_owned()),
                    observed_at: NOW.to_owned(),
                },
            )
            .expect("Runtime and incarnation register atomically");
        store
            .transition_local_incarnation(RuntimeIncarnationStateUpdate {
                runtime_id: RUNTIME_ID.to_owned(),
                runtime_incarnation_id: INCARNATION_ID.to_owned(),
                expected_version: 1,
                recovery_state: "READY".to_owned(),
                availability: "ONLINE".to_owned(),
                observed_at: NOW.to_owned(),
                stopped_at: None,
            })
            .expect("current incarnation becomes ready");
        let (sender, receiver) = mpsc::sync_channel(1);
        let router = runtime_lifecycle_router(RuntimeLifecycleApiState::new_with_stop_sender(
            store,
            RUNTIME_ID.to_owned(),
            INCARNATION_ID.to_owned(),
            Vec::new(),
            sender,
        ));
        (router, directory, receiver, 2)
    }

    #[allow(clippy::too_many_arguments)]
    async fn post_stop(
        router: &axum::Router,
        authenticated: bool,
        idempotency_key: Option<&str>,
        if_match: Option<&str>,
        drain_choice: &str,
        incarnation_id: &str,
    ) -> (StatusCode, Value) {
        let body = json!({
            "drain_choice": drain_choice,
            "expected_incarnation_id": incarnation_id,
        })
        .to_string();
        let mut builder = Request::builder()
            .method("POST")
            .uri("/v1/runtime-lifecycle/stop")
            .header("content-type", "application/json");
        if let Some(key) = idempotency_key {
            builder = builder.header("idempotency-key", key);
        }
        if let Some(version) = if_match {
            builder = builder.header("if-match", version);
        }
        let mut request = builder.body(Body::from(body)).expect("request");
        if authenticated {
            request.extensions_mut().insert(AuthenticatedLocalPeer);
        }
        let response = router
            .clone()
            .oneshot(request)
            .await
            .expect("stop response");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .expect("response body");
        let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, value)
    }

    #[tokio::test]
    async fn runtime_stop_route_gates_replays_and_signals() {
        let (router, _directory, receiver, version) = stop_router();
        let version = version.to_string();

        // Unauthenticated peer is refused by the Operator middleware.
        let (status, _) = post_stop(
            &router,
            false,
            Some("stop-key-1"),
            Some(&version),
            "STOP_ANYWAY",
            INCARNATION_ID,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Missing If-Match and missing Idempotency-Key are invalid arguments.
        let (status, _) = post_stop(
            &router,
            true,
            Some("stop-key-1"),
            None,
            "STOP_ANYWAY",
            INCARNATION_ID,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = post_stop(
            &router,
            true,
            None,
            Some(&version),
            "STOP_ANYWAY",
            INCARNATION_ID,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // Stale If-Match and wrong incarnation are refused before any signal.
        let (status, body) = post_stop(
            &router,
            true,
            Some("stop-key-stale"),
            Some("99"),
            "STOP_ANYWAY",
            INCARNATION_ID,
        )
        .await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        assert_eq!(body["code"], "STALE_VERSION");
        let (status, _) = post_stop(
            &router,
            true,
            Some("stop-key-wrong-inc"),
            Some(&version),
            "STOP_ANYWAY",
            "incarnation-other",
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);

        // Idle but UNKNOWN preview: CANCEL refuses without signalling.
        let (status, body) = post_stop(
            &router,
            true,
            Some("stop-key-cancel"),
            Some(&version),
            "CANCEL",
            INCARNATION_ID,
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(body["accepted"], false);
        assert_eq!(body["runtime_id"], RUNTIME_ID);
        assert_eq!(body["runtime_incarnation_id"], INCARNATION_ID);
        assert_eq!(body["blockers"][0]["code"], "RUNTIME_QUIESCENCE_UNKNOWN");
        assert!(receiver.try_recv().is_err(), "refused stop must not signal");

        // Idempotent replay returns the same receipt; key reuse with a
        // different payload conflicts.
        let (status, replay) = post_stop(
            &router,
            true,
            Some("stop-key-cancel"),
            Some(&version),
            "CANCEL",
            INCARNATION_ID,
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(replay, body);
        let (status, _) = post_stop(
            &router,
            true,
            Some("stop-key-cancel"),
            Some(&version),
            "STOP_ANYWAY",
            INCARNATION_ID,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(receiver.try_recv().is_err());

        // STOP_ANYWAY on the UNKNOWN preview signals the bounded drain path
        // and records the UNKNOWN blocker in the accepted receipt.
        let (status, body) = post_stop(
            &router,
            true,
            Some("stop-key-anyway"),
            Some(&version),
            "STOP_ANYWAY",
            INCARNATION_ID,
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(body["accepted"], true);
        assert_eq!(body["blockers"][0]["code"], "RUNTIME_QUIESCENCE_UNKNOWN");
        assert_eq!(body["affected_task_ids"], json!([]));
        receiver
            .try_recv()
            .expect("accepted STOP_ANYWAY must signal shutdown exactly once");
    }
}
#[cfg(test)]
mod runtime_lifecycle_view_tests {
    use super::{
        RuntimeLifecycleBlocker, runtime_lifecycle_blocker_copy, runtime_lifecycle_response,
    };
    use axum::{
        body::to_bytes,
        http::{StatusCode, header},
    };
    use serde_json::Value;
    use storage_core::{LocalRuntimeLifecycleSnapshot, RuntimeIncarnationRecord};

    fn snapshot() -> LocalRuntimeLifecycleSnapshot {
        LocalRuntimeLifecycleSnapshot {
            runtime_id: "runtime-lifecycle-view".to_owned(),
            startup_policy: "MANUAL".to_owned(),
            availability: "DEGRADED".to_owned(),
            incarnation: RuntimeIncarnationRecord {
                runtime_incarnation_id: "incarnation-current".to_owned(),
                runtime_id: "runtime-lifecycle-view".to_owned(),
                process_started_at: "2026-10-11T09:00:00Z".to_owned(),
                litecowork_version: "0.1.0-test".to_owned(),
                recovered_from_unclean_shutdown: true,
                recovery_state: "DEGRADED".to_owned(),
                ready_at: None,
                stopped_at: None,
                version: 2,
            },
        }
    }

    #[test]
    fn prior_agent_process_recovery_uses_safe_user_facing_copy() {
        let (category, summary, resolution) =
            runtime_lifecycle_blocker_copy("AGENT_HOST_PROCESS_RECOVERY_FAILED");
        assert_eq!(category, "RUNTIME_UNAVAILABLE");
        assert!(summary.contains("could not be verified as stopped"));
        assert!(resolution.contains("review the local Runtime recovery details"));
        assert!(!summary.contains("pid:") && !resolution.contains("executable"));
    }

    #[tokio::test]
    async fn lifecycle_view_is_no_store_safe_and_preserves_late_degraded_blockers() {
        let blocker_created_at = "2026-10-11T09:03:00Z".to_owned();
        let response = runtime_lifecycle_response(
            snapshot(),
            "runtime-lifecycle-view",
            "incarnation-current",
            vec![RuntimeLifecycleBlocker {
                code: "EXPIRED_EXECUTION_LEASE_RECOVERY_FAILED".to_owned(),
                created_at: blocker_created_at.clone(),
            }],
        )
        .expect("valid exact-incarnation lifecycle projection");

        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let body = to_bytes(response.into_body(), 1024 * 1024)
            .await
            .expect("bounded lifecycle response");
        let value: Value = serde_json::from_slice(&body).expect("JSON lifecycle view");
        assert_eq!(value["availability"], "DEGRADED");
        assert_eq!(value["incarnation"]["recovery_state"], "DEGRADED");
        assert_eq!(value["blockers"][0]["created_at"], blocker_created_at);
        assert_eq!(value["blockers"][0]["code"], "RUNTIME_UNAVAILABLE");
        assert_eq!(
            value["blockers"][0]["safe_message"],
            "Expired execution lease recovery did not complete."
        );
        assert_eq!(
            value["blockers"][0]["blocker_id"],
            "local-runtime:runtime-lifecycle-view:blocker:1"
        );
        assert!(value.get("dependent_tasks").is_none());
        assert!(value.get("dependent_automations").is_none());
        assert!(value["blockers"][0].get("code").is_some());
        assert!(
            value
                .to_string()
                .find("EXPIRED_EXECUTION_LEASE_RECOVERY_FAILED")
                .is_none()
        );
        assert!(value.to_string().find("os_boot_id").is_none());
        assert!(value.to_string().find("local_principal_id").is_none());
    }

    #[test]
    fn lifecycle_view_rejects_a_superseded_incarnation() {
        let error = runtime_lifecycle_response(
            snapshot(),
            "runtime-lifecycle-view",
            "incarnation-old",
            Vec::new(),
        )
        .expect_err("old incarnation cannot project current lifecycle state");
        assert_eq!(error.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}

async fn create_resource(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(body): Json<CreateResourceBody>,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    let workspace = state.store.get_workspace(&workspace_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Workspace is unavailable",
        )
    })?;
    if !workspace.is_some_and(|workspace| workspace.owner_principal_id == state.principal_id) {
        return Err(operator_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Workspace access is unavailable",
        ));
    }
    let name = body.display_name.trim();
    let media_type = body.media_type.trim();
    if name.is_empty()
        || name.chars().count() > 240
        || media_type.is_empty()
        || media_type.len() > 160
    {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Resource metadata is invalid",
        ));
    }
    let content = BASE64.decode(body.content_base64.as_bytes()).map_err(|_| {
        operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Resource content encoding is invalid",
        )
    })?;
    const MAX_RESOURCE_BYTES: usize = 10 * 1024 * 1024;
    if content.len() > MAX_RESOURCE_BYTES {
        return Err(operator_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "INVALID_ARGUMENT",
            "Resource must not exceed 10 MiB",
        ));
    }
    let request_id = idempotency_key(&headers)?;
    let correlation_id = new_id("cor").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Resource request could not be initialized",
        )
    })?;
    let context = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Resource request could not be initialized",
        )
    })?;
    let resource_id = new_id("res").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Resource request could not be initialized",
        )
    })?;
    let revision_id = new_id("rrev").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Resource request could not be initialized",
        )
    })?;
    let digest = sha256_digest(&content);
    let resource = ResourceRecord {
        resource_id: resource_id.clone(),
        workspace_id: workspace_id.clone(),
        kind: "FILE".to_owned(),
        provider_identity: json!({"provider_instance_id":"litecowork.local-upload", "stable_object_id":resource_id, "identity_confidence":"WEAK"}),
        identity_digest: None,
        display_name: name.to_owned(),
        current_revision_id: Some(revision_id.clone()),
        sensitivity: "PERSONAL".to_owned(),
        provenance: json!({"source_inputs":[], "transformations":[], "tool_reports":[]}),
        created_at: context.recorded_at.clone(),
        updated_at: context.recorded_at.clone(),
        version: 1,
    };
    let revision = ResourceRevisionRecord {
        resource_revision_id: revision_id.clone(),
        resource_id: resource_id.clone(),
        parent_revision_ids: Vec::new(),
        provider_revision: None,
        content_digest: Some(digest.clone()),
        size_bytes: Some(content.len() as u64),
        media_type: Some(media_type.to_owned()),
        observed_at: context.recorded_at.clone(),
        created_by: json!({"principal_id":state.principal_id.clone(), "kind":"USER"}),
    };
    let event = storage_core::EventDraft {
        event_id: context.event_id,
        workspace_id: workspace_id.clone(),
        entity_type: "Resource".to_owned(),
        entity_id: resource_id.clone(),
        origin_runtime_id: context.origin_runtime_id,
        entity_revision: 1,
        hlc_timestamp: context.hlc_timestamp,
        correlation_id: context.correlation_id.clone(),
        causation_id: None,
        schema_version: 1,
        event_type: "resource.created.v1".to_owned(),
        payload: json!({"resource_id":resource_id, "workspace_id":workspace_id, "kind":"FILE", "provenance":resource.provenance.clone(), "aggregate_version":1}),
        recorded_at: context.recorded_at,
    };
    let store_request = storage_core::WorkspaceCreateRequest {
        principal_id: state.principal_id.clone(),
        request_id: request_id.to_owned(),
        request_payload: json!({"operation":"resource.quick_import.v1", "workspace_id":workspace_id, "display_name":name, "media_type":media_type, "content_digest":digest, "size_bytes":content.len()}),
    };
    let store = state.store.clone();
    let result = tokio::task::spawn_blocking(move || {
        store.create_resource(store_request, resource, revision, event, content)
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Resource storage did not complete",
        )
    })?;
    let committed = result.map_err(|error| {
        if matches!(&error, storage_core::StoreError::Invalid(message) if message == "archived Workspace is read-only") {
            return operator_error(
                StatusCode::CONFLICT,
                "WORKSPACE_ARCHIVED",
                "Archived Workspaces are read-only",
            );
        }
        if matches!(error, storage_core::StoreError::Conflict { .. }) {
            return operator_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Idempotency key was already used for a different Resource",
            );
        }
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Resource could not be stored",
        )
    })?;
    let response = ResourceCreatedResponse {
        resource_id: committed.resource.resource_id,
        workspace_id: committed.resource.workspace_id,
        resource_revision_id: committed.revision.resource_revision_id,
        display_name: committed.resource.display_name,
        media_type: committed
            .revision
            .media_type
            .unwrap_or_else(|| "application/octet-stream".to_owned()),
        content_digest: digest,
        size_bytes: committed.revision.size_bytes.unwrap_or_default(),
    };
    let mut result = (StatusCode::CREATED, Json(response)).into_response();
    if let Ok(value) = header::HeaderValue::from_str(&committed.event.correlation_id) {
        result
            .headers_mut()
            .insert(header::HeaderName::from_static("x-correlation-id"), value);
    }
    Ok(result)
}

async fn create_resource_upload(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(body): Json<CreateResourceUploadBody>,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    if body.workspace_id != workspace_id {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Upload Workspace does not match the selected Workspace",
        ));
    }
    let display_name = body.display_name.trim();
    let media_type = body.media_type.trim();
    let request_id = idempotency_key(&headers)?;
    let upload_id = new_id("upl").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Upload could not be initialized",
        )
    })?;
    let now = time::OffsetDateTime::now_utc();
    let expires_at = (now + time::Duration::hours(24))
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Upload could not be initialized",
            )
        })?;
    let correlation_id = new_id("cor").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Upload could not be initialized",
        )
    })?;
    let event_context = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Upload could not be initialized",
        )
    })?;
    let command = CreateResourceUploadSession {
        upload_id: upload_id.clone(),
        workspace_id,
        principal_id: state.principal_id.clone(),
        request_id: request_id.to_owned(),
        display_name: display_name.to_owned(),
        media_type: media_type.to_owned(),
        size_bytes: body.size_bytes,
        expected_digest: body.expected_digest,
        context_document: body.context_document,
        folder_import: body.folder_import,
        expires_at,
        event: event_context,
    };
    let store = state.store.clone();
    let created = tokio::task::spawn_blocking(move || {
        ResourceUploadService::new(store).create_session(command)
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Upload session creation did not complete",
        )
    })?
    .map_err(|error| match error {
        storage_core::StoreError::Invalid(message)
            if message == "an archived Workspace is read-only" =>
        {
            operator_error(
                StatusCode::CONFLICT,
                "WORKSPACE_ARCHIVED",
                "Archived Workspaces are read-only",
            )
        }
        storage_core::StoreError::Invalid(_) => operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Resource upload metadata is invalid or unsupported",
        ),
        storage_core::StoreError::NotFound => operator_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Workspace access is unavailable",
        ),
        storage_core::StoreError::Conflict { .. } => operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Upload request conflicts with an existing request",
        ),
        _ => upload_store_error(error),
    })?;
    let mut response = (StatusCode::CREATED, Json(created)).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

async fn create_resource_revision_upload(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(resource_id): Path<String>,
    Json(body): Json<CreateResourceRevisionUploadBody>,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    ensure_workspace_owner(&state, &workspace_id)?;
    let expected_resource_version = parse_if_match(&headers)?;
    let request_id = idempotency_key(&headers)?;
    let correlation_id = new_id("cor").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Revision upload could not be initialized",
        )
    })?;
    let event = event_context(&state.runtime_id, &correlation_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Revision upload could not be initialized",
        )
    })?;
    let upload_id = new_id("upl").map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Revision upload could not be initialized",
        )
    })?;
    let now = time::OffsetDateTime::now_utc();
    let expires_at = (now + time::Duration::hours(24))
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Revision upload could not be initialized",
            )
        })?;
    let command = CreateResourceRevisionUploadSession {
        upload_id,
        workspace_id: workspace_id.clone(),
        resource_id: resource_id.clone(),
        expected_resource_version,
        parent_revision_ids: body.parent_revision_ids,
        principal_id: state.principal_id.clone(),
        request_id,
        media_type: body.media_type,
        size_bytes: body.size_bytes,
        expected_digest: body.expected_digest,
        expires_at,
        event,
    };
    let store = state.store.clone();
    let created = tokio::task::spawn_blocking(move || {
        ResourceUploadService::new(store).create_revision_session(command)
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Revision upload did not complete",
        )
    })?
    .map_err(|error| match error {
        storage_core::StoreError::Invalid(message)
            if message == "an archived Workspace is read-only" =>
        {
            operator_error(
                StatusCode::CONFLICT,
                "WORKSPACE_ARCHIVED",
                "Archived Workspaces are read-only",
            )
        }
        storage_core::StoreError::Invalid(_) => operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Resource revision upload metadata is invalid",
        ),
        storage_core::StoreError::Conflict { .. } => operator_error(
            StatusCode::CONFLICT,
            "RESOURCE_CONFLICT",
            "Resource version or revision heads changed; reload and retry",
        ),
        storage_core::StoreError::NotFound => operator_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Workspace access is unavailable",
        ),
        _ => operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Revision upload could not be created",
        ),
    })?;
    let mut response = (StatusCode::CREATED, Json(created)).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

async fn list_resource_revisions(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(resource_id): Path<String>,
    Query(query): Query<ResourceRevisionListQuery>,
) -> Result<Json<ResourceRevisionPageResponse>, Response> {
    let workspace_id = selected_workspace(&headers)?;
    ensure_workspace_owner(&state, &workspace_id)?;
    let limit = query.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Resource revision page limit must be between 1 and 200",
        ));
    }
    let after_revision_id = if let Some(encoded) = query.cursor.as_deref() {
        let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Resource revision cursor is invalid",
            )
        })?;
        let cursor: ResourceRevisionListCursor = serde_json::from_slice(&bytes).map_err(|_| {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Resource revision cursor is invalid",
            )
        })?;
        if cursor.workspace_id != workspace_id || cursor.resource_id != resource_id {
            return Err(operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Resource revision cursor does not match this query",
            ));
        }
        Some(cursor.resource_revision_id)
    } else {
        None
    };
    let mut items = state
        .store
        .list_resource_revisions_page(
            &workspace_id,
            &resource_id,
            after_revision_id.as_deref(),
            limit + 1,
        )
        .map_err(|error| match error {
            storage_core::StoreError::NotFound => operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Resource is unavailable",
            ),
            storage_core::StoreError::Invalid(_) => operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Resource revision cursor is invalid",
            ),
            _ => operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Resource revisions are unavailable",
            ),
        })?;
    let has_more = items.len() > limit;
    if has_more {
        items.pop();
    }
    let next_cursor = if has_more {
        items
            .last()
            .map(|item| {
                serde_json::to_vec(&ResourceRevisionListCursor {
                    workspace_id: workspace_id.clone(),
                    resource_id: resource_id.clone(),
                    resource_revision_id: item.revision.resource_revision_id.clone(),
                })
                .map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
                .map_err(|_| {
                    operator_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "INTERNAL",
                        "Resource revision cursor could not be created",
                    )
                })
            })
            .transpose()?
    } else {
        None
    };
    Ok(Json(ResourceRevisionPageResponse { items, next_cursor }))
}

async fn get_resource_detail(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(resource_id): Path<String>,
) -> Result<Response, Response> {
    let workspace_id = selected_workspace(&headers)?;
    ensure_workspace_owner(&state, &workspace_id)?;
    let detail = state
        .store
        .get_resource_detail(&workspace_id, &resource_id)
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Resource metadata is unavailable",
            )
        })?
        .ok_or_else(|| {
            operator_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Resource is unavailable",
            )
        })?;
    let mut response = Json(detail).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

async fn list_resource_locations(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(resource_id): Path<String>,
) -> Result<Response, Response> {
    resource_locations_response(&state.store, &state.principal_id, &headers, &resource_id)
}

