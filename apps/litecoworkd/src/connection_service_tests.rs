#[cfg(test)]
mod connection_service_tests {
    use super::*;

    #[test]
    fn connection_service_begin_fails_closed_without_app_client_id() {
        let service = ConnectionService::new(None).expect("construct");
        assert_eq!(
            service.begin_is_available(),
            Err(ConnectError::MissingAppClientId)
        );
        let service = ConnectionService::new(Some(String::new())).expect("construct");
        assert_eq!(
            service.begin_is_available(),
            Err(ConnectError::MissingAppClientId)
        );
    }

    #[test]
    fn connection_service_cancel_leaves_no_usable_connection() {
        let service = ConnectionService::new(Some("Iv1.test".to_owned())).expect("construct");
        service
            .stage_pending_for_test("auth_attempt_1", "workspace-1")
            .expect("stage");
        assert!(!service.has_usable_connection_for_test("auth_attempt_1"));
        let state = service
            .cancel_device_authorization("workspace-1", "auth_attempt_1", 1)
            .expect("cancel");
        assert_eq!(state, DeviceAuthorizationState::Cancelled);
        assert!(!service.has_usable_connection_for_test("auth_attempt_1"));
        assert_eq!(
            service.cancel_device_authorization("workspace-1", "auth_attempt_1", 1),
            Err(ConnectError::AuthAttemptConflict)
        );
        assert_eq!(
            service.cancel_device_authorization("other-workspace", "auth_attempt_1", 2),
            Err(ConnectError::AuthAttemptNotFound)
        );
    }

    #[test]
    fn connection_service_names_only_allowlisted_device_endpoints() {
        assert_eq!(DEVICE_CODE_URL, "https://github.com/login/device/code");
        assert_eq!(
            DEVICE_TOKEN_URL,
            "https://github.com/login/oauth/access_token"
        );
        assert_eq!(VERIFICATION_URI, "https://github.com/login/device");
        assert_eq!(GITHUB_APP_PROVIDER_REF, "github.app");
    }

    #[test]
    fn connection_service_accepts_device_code_begin_and_keeps_device_code_private() {
        let service = ConnectionService::new(Some("Iv1.test".to_owned())).expect("construct");
        let body = br#"{
            "device_code":"secret-device-code",
            "user_code":"ABCD-EFGH",
            "verification_uri":"https://github.com/login/device",
            "expires_in":900,
            "interval":5
        }"#;
        let view = service
            .accept_device_code_begin(
                "workspace-1",
                "principal-1",
                "auth_attempt_begin_1",
                "request-begin-1",
                body,
            )
            .expect("begin");
        assert_eq!(view.user_code, "ABCD-EFGH");
        assert_eq!(view.verification_uri, VERIFICATION_URI);
        assert_eq!(view.interval_seconds, 5);
        assert_eq!(view.version, 1);
        let encoded = format!("{view:?}");
        assert!(!encoded.contains("secret-device-code"));
        assert!(
            service
                .live_device_codes
                .lock()
                .expect("map")
                .contains_key("auth_attempt_begin_1")
        );
        service
            .cancel_device_authorization("workspace-1", "auth_attempt_begin_1", 1)
            .expect("cancel");
        assert!(
            !service
                .live_device_codes
                .lock()
                .expect("map")
                .contains_key("auth_attempt_begin_1")
        );
    }

    #[test]
    fn connection_service_refuses_foreign_verification_uri_and_malformed_device_code() {
        assert!(matches!(
            parse_device_code_response(
                br#"{"device_code":"x","user_code":"y","verification_uri":"https://evil.example/device","expires_in":900,"interval":5}"#
            ),
            Err(ConnectError::InvalidProviderResponse)
        ));
        assert!(matches!(
            parse_device_code_response(br#"{"not":"a device code"}"#),
            Err(ConnectError::InvalidProviderResponse)
        ));
        let body = device_code_request_body("Iv1.test").expect("body");
        assert!(std::str::from_utf8(&body).unwrap().contains("offline_access"));
        assert!(matches!(
            device_code_request_body(""),
            Err(ConnectError::MissingAppClientId)
        ));
    }

    #[test]
    fn connection_service_poll_without_live_device_code_fails_closed() {
        let service = ConnectionService::new(Some("Iv1.test".to_owned())).expect("construct");
        service
            .stage_pending_for_test("auth_attempt_poll_1", "workspace-1")
            .expect("stage");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let secrets = OsSecretStore;
        let result = runtime.block_on(service.poll_device_authorization(
            "workspace-1",
            "auth_attempt_poll_1",
            1,
            "connection-poll-1",
            &secrets,
        ));
        assert_eq!(result, Err(ConnectError::AuthAttemptNotFound));
        assert!(!service.has_usable_connection_for_test("auth_attempt_poll_1"));
    }

    #[test]
    fn connection_service_parses_device_token_poll_outcomes() {
        assert!(matches!(
            parse_device_token_response(br#"{"error":"authorization_pending"}"#),
            Ok(DeviceTokenPollOutcome::AuthorizationPending)
        ));
        assert!(matches!(
            parse_device_token_response(br#"{"error":"slow_down"}"#),
            Ok(DeviceTokenPollOutcome::SlowDown)
        ));
        assert!(matches!(
            parse_device_token_response(br#"{"error":"access_denied"}"#),
            Ok(DeviceTokenPollOutcome::Denied)
        ));
        assert!(matches!(
            parse_device_token_response(br#"{"error":"expired_token"}"#),
            Ok(DeviceTokenPollOutcome::Expired)
        ));
        let authorized = parse_device_token_response(
            br#"{"access_token":"ghu_access","refresh_token":"ghr_refresh","token_type":"bearer"}"#,
        )
        .expect("authorized");
        match authorized {
            DeviceTokenPollOutcome::Authorized {
                access_token,
                refresh_token,
            } => {
                assert_eq!(access_token.as_str(), "ghu_access");
                assert_eq!(refresh_token.as_str(), "ghr_refresh");
            }
            other => panic!("expected Authorized, got {other:?}"),
        }
        assert!(matches!(
            parse_device_token_response(br#"{"access_token":"only-access"}"#),
            Err(ConnectError::InvalidProviderResponse)
        ));
    }

    #[test]
    fn connection_service_finalizes_authorized_tokens_into_connected_connection() {
        use domain_workspace::{CreateWorkspace, WorkspaceService};
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};
        use storage_core::{BlobPurpose, SecretPlacement, SecretRef};
        use storage_sqlite::{
            FileBlobStore, SqliteConfig, SqliteWorkspaceStore, WorkspaceBlobKey,
            WorkspaceBlobKeyProvider,
        };

        #[derive(Default)]
        struct MemorySecrets {
            values: Mutex<HashMap<String, zeroize::Zeroizing<Vec<u8>>>>,
        }
        impl SecretStore for MemorySecrets {
            fn write(
                &self,
                workspace_id: &str,
                secret_kind: SecretKind,
                secret_bytes: &mut [u8],
            ) -> Result<SecretRef, StoreError> {
                let id = format!("secret_{}", "d".repeat(64));
                self.write_at(workspace_id, secret_kind, &id, secret_bytes)
            }
            fn write_idempotent(
                &self,
                workspace_id: &str,
                secret_kind: SecretKind,
                secret_ref_id: &str,
                secret_bytes: &mut [u8],
            ) -> Result<SecretRef, StoreError> {
                let key = format!("{workspace_id}|{secret_kind:?}|{secret_ref_id}");
                self.values
                    .lock()
                    .expect("lock")
                    .insert(key, zeroize::Zeroizing::new(secret_bytes.to_vec()));
                secret_bytes.fill(0);
                Ok(SecretRef {
                    secret_ref_id: secret_ref_id.to_owned(),
                    provider_ref: format!("memory:{secret_ref_id}"),
                    placement: SecretPlacement::LocalOnly,
                })
            }
            fn remove(
                &self,
                workspace_id: &str,
                secret_kind: SecretKind,
                secret_ref: &SecretRef,
            ) -> Result<(), StoreError> {
                let key = format!(
                    "{workspace_id}|{secret_kind:?}|{}",
                    secret_ref.secret_ref_id
                );
                self.values.lock().expect("lock").remove(&key);
                Ok(())
            }
        }
        struct TestKeys([u8; 32]);
        impl WorkspaceBlobKeyProvider for TestKeys {
            fn current_key(
                &self,
                _workspace_id: &str,
                _purpose: BlobPurpose,
            ) -> Result<WorkspaceBlobKey, StoreError> {
                Ok(WorkspaceBlobKey {
                    version: 1,
                    bytes: zeroize::Zeroizing::new(self.0),
                })
            }
            fn key_by_version(
                &self,
                workspace_id: &str,
                purpose: BlobPurpose,
                version: u32,
            ) -> Result<WorkspaceBlobKey, StoreError> {
                if version != 1 {
                    return Err(StoreError::Blob("unknown key".to_owned()));
                }
                self.current_key(workspace_id, purpose)
            }
        }

        let directory = tempfile::tempdir().expect("temp");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("mode");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state").join("state.sqlite3"),
            Arc::new(FileBlobStore::new(
                directory.path().join("blobs"),
                TestKeys([7_u8; 32]),
            )),
            SqliteConfig {
                writer_queue_capacity: 8,
                busy_timeout: std::time::Duration::from_secs(5),
            },
        )
        .expect("open");
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: "workspace-finalize-1".to_owned(),
                name: "Finalize".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-finalize-1".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                    correlation_id: "correlation-finalize".to_owned(),
                    causation_id: None,
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                },
            })
            .expect("workspace");
        let connections = SqliteConnectionStore::new(store);
        let service = ConnectionService::new_with_store(
            Some("Iv1.test".to_owned()),
            connections,
        )
        .expect("service");
        service
            .stage_pending_device_auth(
                "workspace-finalize-1",
                "principal-1",
                "auth_attempt_finalize_1",
                "request-finalize-1",
                "2099-01-01T00:00:00Z",
            )
            .expect("stage");
        let secrets = MemorySecrets::default();
        let mut access = b"ghu_access_token_bytes".to_vec();
        let mut refresh = b"ghr_refresh_token_bytes".to_vec();
        let state = service
            .finalize_authorized_device_tokens(
                &secrets,
                "workspace-finalize-1",
                "auth_attempt_finalize_1",
                1,
                "connection-finalize-1",
                &mut access,
                &mut refresh,
            )
            .expect("finalize");
        assert!(access.iter().all(|b| *b == 0));
        assert!(refresh.iter().all(|b| *b == 0));
        assert_eq!(
            state,
            DeviceAuthorizationState::Authorized {
                connection_id: "connection-finalize-1".to_owned()
            }
        );
        assert!(service.has_usable_durable_connection_for_test(
            "workspace-finalize-1",
            "connection-finalize-1"
        ));
        assert_eq!(secrets.values.lock().expect("lock").len(), 2);
    }

    #[test]
    fn connection_service_startup_recovery_removes_orphan_staged_refs_and_keeps_connected() {
        use domain_workspace::{CreateWorkspace, WorkspaceService};
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};
        use storage_core::{BlobPurpose, SecretPlacement, SecretRef};
        use storage_sqlite::{
            AuthAttemptPurpose, AuthAttemptRecord, AuthAttemptState, FileBlobStore, SqliteConfig,
            SqliteWorkspaceStore, WorkspaceBlobKey, WorkspaceBlobKeyProvider,
        };

        #[derive(Default)]
        struct MemorySecrets {
            values: Mutex<HashMap<String, zeroize::Zeroizing<Vec<u8>>>>,
        }
        impl SecretStore for MemorySecrets {
            fn write(
                &self,
                workspace_id: &str,
                secret_kind: SecretKind,
                secret_bytes: &mut [u8],
            ) -> Result<SecretRef, StoreError> {
                let id = format!("secret_{}", "e".repeat(64));
                self.write_at(workspace_id, secret_kind, &id, secret_bytes)
            }
            fn write_idempotent(
                &self,
                workspace_id: &str,
                secret_kind: SecretKind,
                secret_ref_id: &str,
                secret_bytes: &mut [u8],
            ) -> Result<SecretRef, StoreError> {
                let key = format!("{workspace_id}|{secret_kind:?}|{secret_ref_id}");
                self.values
                    .lock()
                    .expect("lock")
                    .insert(key, zeroize::Zeroizing::new(secret_bytes.to_vec()));
                secret_bytes.fill(0);
                Ok(SecretRef {
                    secret_ref_id: secret_ref_id.to_owned(),
                    provider_ref: format!("memory:{secret_ref_id}"),
                    placement: SecretPlacement::LocalOnly,
                })
            }
            fn remove(
                &self,
                workspace_id: &str,
                secret_kind: SecretKind,
                secret_ref: &SecretRef,
            ) -> Result<(), StoreError> {
                let key = format!(
                    "{workspace_id}|{secret_kind:?}|{}",
                    secret_ref.secret_ref_id
                );
                self.values.lock().expect("lock").remove(&key);
                Ok(())
            }
        }
        struct TestKeys([u8; 32]);
        impl WorkspaceBlobKeyProvider for TestKeys {
            fn current_key(
                &self,
                _workspace_id: &str,
                _purpose: BlobPurpose,
            ) -> Result<WorkspaceBlobKey, StoreError> {
                Ok(WorkspaceBlobKey {
                    version: 1,
                    bytes: zeroize::Zeroizing::new(self.0),
                })
            }
            fn key_by_version(
                &self,
                workspace_id: &str,
                purpose: BlobPurpose,
                version: u32,
            ) -> Result<WorkspaceBlobKey, StoreError> {
                if version != 1 {
                    return Err(StoreError::Blob("unknown key".to_owned()));
                }
                self.current_key(workspace_id, purpose)
            }
        }

        let directory = tempfile::tempdir().expect("temp");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("mode");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state").join("state.sqlite3"),
            Arc::new(FileBlobStore::new(
                directory.path().join("blobs"),
                TestKeys([9_u8; 32]),
            )),
            SqliteConfig {
                writer_queue_capacity: 8,
                busy_timeout: std::time::Duration::from_secs(5),
            },
        )
        .expect("open");
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: "workspace-recovery-1".to_owned(),
                name: "Recovery".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-recovery-1".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                    correlation_id: "correlation-recovery".to_owned(),
                    causation_id: None,
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                },
            })
            .expect("workspace");
        let connections = SqliteConnectionStore::new(store.clone());
        connections
            .insert_pending_device_auth(AuthAttemptRecord {
                auth_attempt_id: "auth_attempt_orphan_recovery".to_owned(),
                workspace_id: "workspace-recovery-1".to_owned(),
                principal_id: "principal-1".to_owned(),
                provider_ref: "github.app".to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                version: 1,
                request_id: "request-orphan-recovery".to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            })
            .expect("orphan pending");
        let orphan_access = format!("secret_{}", "1".repeat(64));
        let orphan_refresh = format!("secret_{}", "2".repeat(64));
        connections
            .stage_token_custody_pending(
                "workspace-recovery-1",
                "auth_attempt_orphan_recovery",
                1,
                &orphan_access,
                &orphan_refresh,
            )
            .expect("stage orphan");
        connections
            .insert_pending_device_auth(AuthAttemptRecord {
                auth_attempt_id: "auth_attempt_stale_pending".to_owned(),
                workspace_id: "workspace-recovery-1".to_owned(),
                principal_id: "principal-1".to_owned(),
                provider_ref: "github.app".to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                version: 1,
                request_id: "request-stale-pending".to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            })
            .expect("stale pending");

        let service = ConnectionService::new_with_store(
            Some("Iv1.test".to_owned()),
            SqliteConnectionStore::new(store),
        )
        .expect("service");
        // Commit a usable Connection through finalize so recovery must keep its refs.
        service
            .stage_pending_device_auth(
                "workspace-recovery-1",
                "principal-1",
                "auth_attempt_connected_recovery",
                "request-connected-recovery",
                "2099-01-01T00:00:00Z",
            )
            .expect("stage connected");
        let secrets = MemorySecrets::default();
        let mut access = b"connected-access".to_vec();
        let mut refresh = b"connected-refresh".to_vec();
        service
            .finalize_authorized_device_tokens(
                &secrets,
                "workspace-recovery-1",
                "auth_attempt_connected_recovery",
                1,
                "connection-recovery-1",
                &mut access,
                &mut refresh,
            )
            .expect("finalize connected");
        // Seed orphan keyring slots that never transferred to a Connection.
        let mut orphan_a = b"orphan-access".to_vec();
        let mut orphan_b = b"orphan-refresh".to_vec();
        secrets
            .write_at(
                "workspace-recovery-1",
                SecretKind::Token,
                &orphan_access,
                &mut orphan_a,
            )
            .expect("seed orphan access");
        secrets
            .write_at(
                "workspace-recovery-1",
                SecretKind::Token,
                &orphan_refresh,
                &mut orphan_b,
            )
            .expect("seed orphan refresh");
        assert_eq!(secrets.values.lock().expect("lock").len(), 4);

        let report = service
            .recover_staged_secrets_on_startup(&secrets)
            .expect("recover");
        assert_eq!(report.expired_pending, 1);
        assert_eq!(report.cleaned_attempts, 1);
        assert_eq!(report.cleanup_failures, 0);
        assert_eq!(report.removed_secret_refs, 2);
        assert_eq!(secrets.values.lock().expect("lock").len(), 2);
        assert!(service.has_usable_durable_connection_for_test(
            "workspace-recovery-1",
            "connection-recovery-1"
        ));
        // Counts-only report: no opaque SecretRef ids (secret_<64 hex>) appear.
        let encoded = format!("{report:?}");
        assert!(!encoded.contains("secret_1"));
        assert!(!encoded.contains("secret_2"));
        assert!(!encoded.contains(&orphan_access));
        assert!(!encoded.contains(&orphan_refresh));
    }
}
