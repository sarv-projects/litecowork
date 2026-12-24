#[test]
fn secret_kind_and_placement_serde_are_closed_contract_values() {
    assert_eq!(
        serde_json::to_string(&SecretKind::ApiKey).unwrap(),
        "\"API_KEY\""
    );
    assert_eq!(
        serde_json::to_string(&SecretPlacement::LocalOnly).unwrap(),
        "\"LOCAL_ONLY\""
    );
    assert!(serde_json::from_str::<SecretKind>("\"ARBITRARY\"").is_err());
    assert!(serde_json::from_str::<SecretPlacement>("\"ARBITRARY\"").is_err());
}

impl SecretCredentialBackend for MemorySecretCredentialBackend {
    fn get_secret(&self, account: &str) -> Result<Option<Zeroizing<String>>, StoreError> {
        Ok(self
            .values
            .lock()
            .expect("secret test backend lock")
            .get(account)
            .map(|secret| Zeroizing::new(secret.to_string())))
    }

    fn set_secret(&self, account: &str, secret: &str) -> Result<(), StoreError> {
        self.values
            .lock()
            .expect("secret test backend lock")
            .insert(account.to_owned(), Zeroizing::new(secret.to_owned()));
        if self.fail_after_write {
            Err(StoreError::Blob(
                "simulated keychain write ambiguity".to_owned(),
            ))
        } else {
            Ok(())
        }
    }

    fn remove_secret(&self, account: &str) -> Result<(), StoreError> {
        self.values
            .lock()
            .expect("secret test backend lock")
            .remove(account);
        Ok(())
    }
}

#[test]
fn secret_write_returns_only_opaque_local_ref_and_zeroizes_input() {
    let backend = MemorySecretCredentialBackend::default();
    let mut secret = b"super-secret-provider-token".to_vec();

    let secret_ref = write_secret_with(
        &backend,
        "workspace-secret-test",
        SecretKind::Token,
        &mut secret,
    )
    .expect("fake OS SecretStore write succeeds");

    assert!(secret.iter().all(|byte| *byte == 0));
    assert_eq!(secret_ref.placement, SecretPlacement::LocalOnly);
    assert!(secret_ref.provider_ref.starts_with("os-keyring:v1:"));
    assert!(!secret_ref.provider_ref.contains("workspace-secret-test"));
    assert!(
        !secret_ref
            .provider_ref
            .contains("super-secret-provider-token")
    );
    let serialized = serde_json::to_string(&secret_ref).expect("serialize opaque ref");
    assert!(!serialized.contains("super-secret-provider-token"));
    assert!(!serialized.contains("c3VwZXItc2VjcmV0"));

    let values = backend.values.lock().expect("secret test backend lock");
    assert_eq!(values.len(), 1);
    let (account, encoded_secret) = values.iter().next().unwrap();
    assert!(account.starts_with("v1:"));
    assert!(!account.contains("workspace-secret-test"));
    let decoded = Zeroizing::new(
        URL_SAFE_NO_PAD
            .decode(encoded_secret.as_bytes())
            .expect("OS credential value is encoded bytes"),
    );
    assert_eq!(decoded.as_slice(), b"super-secret-provider-token");
    // This adapter has no SQLite, event, or logging write in its contract;
    // only the test keychain backend receives the encoded secret.
}

#[test]
fn secret_write_failure_cleans_up_ambiguous_keychain_entry_and_zeroizes() {
    let backend = MemorySecretCredentialBackend {
        values: Mutex::new(HashMap::new()),
        fail_after_write: true,
    };
    let mut secret = b"failed-write-secret".to_vec();

    assert!(matches!(
        write_secret_with(
            &backend,
            "workspace-secret-test",
            SecretKind::ApiKey,
            &mut secret,
        ),
        Err(StoreError::Blob(_))
    ));
    assert!(secret.iter().all(|byte| *byte == 0));
    assert!(
        backend
            .values
            .lock()
            .expect("secret test backend lock")
            .is_empty()
    );
}

#[test]
fn idempotent_secret_write_reconciles_an_ambiguous_keyring_success_at_the_same_ref() {
    let backend = MemorySecretCredentialBackend {
        values: Mutex::new(HashMap::new()),
        fail_after_write: true,
    };
    let secret_ref_id = format!("secret_{}", "a".repeat(64));
    let mut first = b"reconcile-this-secret".to_vec();
    assert!(
        write_secret_at_with(
            &backend,
            "workspace-secret-test",
            SecretKind::ApiKey,
            &secret_ref_id,
            &mut first,
        )
        .is_err()
    );
    assert!(first.iter().all(|byte| *byte == 0));
    assert_eq!(
        backend
            .values
            .lock()
            .expect("secret test backend lock")
            .len(),
        1,
        "ambiguous idempotent writes preserve the keyring entry for reconciliation"
    );

    let mut retry = b"reconcile-this-secret".to_vec();
    let reconciled = write_secret_at_with(
        &backend,
        "workspace-secret-test",
        SecretKind::ApiKey,
        &secret_ref_id,
        &mut retry,
    )
    .expect("retry compares and accepts the exact existing keyring content");
    assert!(retry.iter().all(|byte| *byte == 0));
    assert_eq!(reconciled.secret_ref_id, secret_ref_id);
    assert!(reconciled.provider_ref.starts_with("os-keyring:v1:"));

    let mut changed = b"different-secret".to_vec();
    assert!(matches!(
        write_secret_at_with(
            &backend,
            "workspace-secret-test",
            SecretKind::ApiKey,
            &secret_ref_id,
            &mut changed,
        ),
        Err(StoreError::Integrity(_))
    ));
    assert!(changed.iter().all(|byte| *byte == 0));
    assert_eq!(
        backend
            .values
            .lock()
            .expect("secret test backend lock")
            .len(),
        1,
        "a changed body cannot overwrite a preallocated SecretRef"
    );
}

#[test]
fn secret_write_rejects_empty_or_oversized_input_before_keychain_access() {
    let backend = MemorySecretCredentialBackend::default();
    let mut empty = Vec::new();
    assert!(matches!(
        write_secret_with(&backend, "workspace", SecretKind::Password, &mut empty),
        Err(StoreError::Invalid(_))
    ));
    let mut oversized = vec![b'x'; MAX_SECRET_BYTES + 1];
    assert!(matches!(
        write_secret_with(&backend, "workspace", SecretKind::Other, &mut oversized,),
        Err(StoreError::Invalid(_))
    ));
    assert!(empty.is_empty());
    assert!(oversized.iter().all(|byte| *byte == 0));
    assert!(
        backend
            .values
            .lock()
            .expect("secret test backend lock")
            .is_empty()
    );
}

#[test]
fn secret_store_remove_is_idempotent_and_rejects_mismatched_provider_refs() {
    let backend = MemorySecretCredentialBackend::default();
    let mut secret = b"remove-me-token".to_vec();
    let secret_ref = write_secret_with(
        &backend,
        "workspace-secret-test",
        SecretKind::Token,
        &mut secret,
    )
    .expect("write succeeds");
    assert_eq!(
        backend
            .values
            .lock()
            .expect("secret test backend lock")
            .len(),
        1
    );

    remove_secret_with(
        &backend,
        "workspace-secret-test",
        SecretKind::Token,
        &secret_ref,
    )
    .expect("first remove succeeds");
    assert!(
        backend
            .values
            .lock()
            .expect("secret test backend lock")
            .is_empty()
    );
    remove_secret_with(
        &backend,
        "workspace-secret-test",
        SecretKind::Token,
        &secret_ref,
    )
    .expect("second remove is idempotent");

    let mut foreign = secret_ref.clone();
    foreign.provider_ref = "os-keyring:v1:not-this-hash".to_owned();
    assert!(matches!(
        remove_secret_with(
            &backend,
            "workspace-secret-test",
            SecretKind::Token,
            &foreign,
        ),
        Err(StoreError::Invalid(_))
    ));
}

#[test]
fn secret_resolver_exposes_bytes_only_inside_the_closure_then_zeroizes() {
    let backend = MemorySecretCredentialBackend::default();
    let mut secret = b"broker-only-bytes".to_vec();
    let secret_ref = write_secret_with(
        &backend,
        "workspace-secret-test",
        SecretKind::ApiKey,
        &mut secret,
    )
    .expect("write succeeds");

    let observed = resolve_secret_with(
        &backend,
        "workspace-secret-test",
        SecretKind::ApiKey,
        &secret_ref,
        |bytes| {
            assert_eq!(bytes, b"broker-only-bytes");
            Ok(bytes.len())
        },
    )
    .expect("resolve succeeds");
    assert_eq!(observed, "broker-only-bytes".len());

    assert!(matches!(
        resolve_secret_with(
            &backend,
            "workspace-secret-test",
            SecretKind::Token,
            &secret_ref,
            |_| Ok(()),
        ),
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        resolve_secret_with(
            &backend,
            "missing-workspace",
            SecretKind::ApiKey,
            &SecretRef {
                secret_ref_id: secret_ref.secret_ref_id.clone(),
                provider_ref: secret_ref.provider_ref.clone(),
                placement: SecretPlacement::LocalOnly,
            },
            |_| Ok(()),
        ),
        Err(StoreError::Invalid(_))
    ));
}

#[test]
fn secret_store_probe_reports_backend_errors_as_unavailable() {
    #[derive(Default)]
    struct FailingProbeBackend;
    impl SecretCredentialBackend for FailingProbeBackend {
        fn get_secret(&self, _account: &str) -> Result<Option<Zeroizing<String>>, StoreError> {
            Err(StoreError::Blob("locked keystore".to_owned()))
        }
        fn set_secret(&self, _account: &str, _secret: &str) -> Result<(), StoreError> {
            unreachable!("probe never writes")
        }
        fn remove_secret(&self, _account: &str) -> Result<(), StoreError> {
            unreachable!("probe never removes")
        }
    }
    assert_eq!(
        probe_keystore_availability_with(&MemorySecretCredentialBackend::default()),
        KeystoreAvailability::Available
    );
    assert_eq!(
        probe_keystore_availability_with(&FailingProbeBackend),
        KeystoreAvailability::Unavailable
    );
}

#[test]
fn approval_target_ref_accepts_only_the_canonical_typed_shape() {
    let canonical = target_ref();
    assert!(approval_target_ref_matches_contract(&canonical));

    let mut unknown_field = canonical.clone();
    unknown_field["display_name"] = Value::String("Mail".into());
    assert!(!approval_target_ref_matches_contract(&unknown_field));

    let mut invalid_method = canonical.clone();
    invalid_method["execution_method"] = Value::String("NATIVE_MAGIC".into());
    assert!(!approval_target_ref_matches_contract(&invalid_method));

    let mut invalid_package_ref = canonical;
    invalid_package_ref["capability_ref"]["identity_kind"] =
        Value::String("ARBITRARY_PACKAGE".into());
    assert!(!approval_target_ref_matches_contract(&invalid_package_ref));
}

const DIGEST: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn secret_lease_issue_command() -> IssueSecretLeaseCommit {
    let now = canonicalize_utc_timestamp(
        &time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .expect("format SecretLease test time"),
    )
    .expect("canonicalize SecretLease test time");
    let secret_ref = SecretRef {
        secret_ref_id: "secret-ref-1".into(),
        provider_ref: "os-keyring:v1:opaque".into(),
        placement: SecretPlacement::LocalOnly,
    };
    let lease = SecretLeaseRecord {
        secret_lease_id: "lease-1".into(),
        secret_ref,
        task_id: "task-1".into(),
        attempt_id: "attempt-1".into(),
        capability_ref: json!({"capability_id":"mail.send","digest":DIGEST}),
        runtime_id: "runtime-1".into(),
        allowed_usage: vec!["mail.send".into()],
        status: "ACTIVE".into(),
        issued_at: now.clone(),
        expires_at: "2099-01-01T00:00:00Z".into(),
        version: 1,
    };
    IssueSecretLeaseCommit {
        workspace_id: "ws-1".into(),
        actor: ApprovalActor {
            principal_id: "owner-1".into(),
            principal_kind: "USER".into(),
            owner_principal_id: "owner-1".into(),
            assurance_level: "APPROVE_SENSITIVE".into(),
        },
        request_id: "issue-lease-1".into(),
        event: EventDraft {
            event_id: "event-lease-1".into(),
            workspace_id: "ws-1".into(),
            entity_type: "secret_lease".into(),
            entity_id: "lease-1".into(),
            origin_runtime_id: "runtime-1".into(),
            entity_revision: 1,
            hlc_timestamp: format!("{now}#0@runtime-1"),
            correlation_id: "corr-lease-1".into(),
            causation_id: None,
            schema_version: 1,
            event_type: "secret.lease.issued.v1".into(),
            payload: Value::Null,
            recorded_at: now,
        },
        lease,
    }
}

fn connection() -> Connection {
    let connection = Connection::open_in_memory().unwrap();
    connection.execute_batch(
        "CREATE TABLE workspaces(workspace_id TEXT PRIMARY KEY, owner_principal_id TEXT NOT NULL, status TEXT NOT NULL);
         CREATE TABLE conversations(conversation_id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL);
         CREATE TABLE tasks(task_id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL, status TEXT NOT NULL);
         CREATE TABLE resources(resource_id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL, current_revision_id TEXT, context_document_json TEXT);
         CREATE TABLE resource_revisions(resource_revision_id TEXT PRIMARY KEY, resource_id TEXT NOT NULL);
         CREATE TABLE attempts(attempt_id TEXT PRIMARY KEY, task_id TEXT NOT NULL, status TEXT NOT NULL, runtime_id TEXT NOT NULL DEFAULT 'runtime-1', runtime_incarnation_id TEXT NOT NULL DEFAULT 'inc-1', capability_grant_ids_json TEXT NOT NULL DEFAULT '[]');
         CREATE TABLE runtimes(runtime_id TEXT PRIMARY KEY, availability TEXT NOT NULL, current_incarnation_id TEXT);
         CREATE TABLE runtime_workspace_bindings(runtime_workspace_binding_id TEXT PRIMARY KEY, runtime_id TEXT NOT NULL, workspace_id TEXT NOT NULL, status TEXT NOT NULL, revoked_at TEXT, roles_json TEXT NOT NULL);
         CREATE TABLE runtime_incarnations(runtime_id TEXT NOT NULL, runtime_incarnation_id TEXT NOT NULL, recovery_state TEXT NOT NULL, PRIMARY KEY(runtime_id,runtime_incarnation_id));
         CREATE TABLE capability_grants(capability_grant_id TEXT PRIMARY KEY, scope_kind TEXT NOT NULL, status TEXT NOT NULL, conversation_id TEXT, task_id TEXT, attempt_id TEXT, capability_ref_json TEXT NOT NULL, allowed_operations_json TEXT NOT NULL, resource_scope_json TEXT NOT NULL DEFAULT '{}', secret_refs_json TEXT NOT NULL, granted_by_json TEXT NOT NULL DEFAULT '{}', expires_at TEXT, created_at TEXT NOT NULL DEFAULT '2026-10-17T10:00:00Z', version INTEGER NOT NULL DEFAULT 1);
         CREATE TABLE secret_leases(secret_lease_id TEXT PRIMARY KEY, secret_ref_json TEXT NOT NULL, task_id TEXT NOT NULL, attempt_id TEXT, capability_ref_json TEXT, runtime_id TEXT NOT NULL, allowed_usage_json TEXT NOT NULL, status TEXT NOT NULL, issued_at TEXT NOT NULL, expires_at TEXT NOT NULL, version INTEGER NOT NULL);
         CREATE TABLE execution_leases(lease_id TEXT PRIMARY KEY, task_id TEXT NOT NULL, attempt_id TEXT NOT NULL, runtime_id TEXT NOT NULL, runtime_incarnation_id TEXT NOT NULL, state TEXT NOT NULL, expires_at TEXT NOT NULL);
         CREATE TABLE approvals(approval_id TEXT PRIMARY KEY, task_id TEXT NOT NULL, requested_by_attempt TEXT, kind TEXT NOT NULL, action_summary TEXT NOT NULL, target_ref_json TEXT NOT NULL, scope_digest TEXT NOT NULL, action_digest TEXT NOT NULL, risk TEXT NOT NULL, required_assurance TEXT NOT NULL, status TEXT NOT NULL, requested_at TEXT NOT NULL, expires_at TEXT, resolved_by_json TEXT, resolved_at TEXT, version INTEGER NOT NULL);
         CREATE TABLE workspace_origin_sequences(workspace_id TEXT NOT NULL, origin_runtime_id TEXT NOT NULL, last_sequence INTEGER NOT NULL, PRIMARY KEY(workspace_id,origin_runtime_id));
         CREATE TABLE domain_events(event_id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL, entity_type TEXT NOT NULL, entity_id TEXT NOT NULL, origin_runtime_id TEXT NOT NULL, origin_sequence INTEGER NOT NULL, entity_revision INTEGER NOT NULL, hlc_timestamp TEXT NOT NULL, correlation_id TEXT NOT NULL, causation_id TEXT, schema_version INTEGER NOT NULL, type TEXT NOT NULL, payload_json TEXT NOT NULL, aggregate_state_ref_json TEXT NOT NULL, recorded_at TEXT NOT NULL, payload_digest TEXT NOT NULL);
         CREATE TABLE aggregate_snapshots(workspace_id TEXT NOT NULL, entity_type TEXT NOT NULL, entity_id TEXT NOT NULL, through_revision INTEGER NOT NULL, projection_schema_version INTEGER NOT NULL, state_digest TEXT NOT NULL, blob_ref_json TEXT NOT NULL, created_at TEXT NOT NULL, PRIMARY KEY(workspace_id,entity_type,entity_id,through_revision));
         CREATE TABLE request_dedup(principal_id TEXT NOT NULL, request_id TEXT NOT NULL, request_digest TEXT NOT NULL, response_json TEXT, response_digest TEXT, created_at TEXT NOT NULL, expires_at TEXT, PRIMARY KEY(principal_id,request_id));
         CREATE TABLE audit_records(audit_record_id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL, principal_json TEXT NOT NULL, action TEXT NOT NULL, resource_ref_json TEXT, decision TEXT NOT NULL, reason_code TEXT NOT NULL, correlation_id TEXT NOT NULL, occurred_at TEXT NOT NULL, payload_digest TEXT);
         INSERT INTO runtimes VALUES ('runtime-1','ONLINE','inc-1');
         INSERT INTO runtime_workspace_bindings VALUES ('rwb-1','runtime-1','ws-1','ACTIVE',NULL,'[\"EXECUTOR\"]');
         INSERT INTO runtime_incarnations VALUES ('runtime-1','inc-1','READY');
         INSERT INTO workspaces VALUES ('ws-1','owner-1','ACTIVE');
         INSERT INTO tasks VALUES ('task-1','ws-1','WAITING_USER');
         INSERT INTO resources VALUES ('resource-1','ws-1','revision-1',NULL);
         INSERT INTO resource_revisions VALUES ('revision-1','resource-1');
         INSERT INTO resources VALUES ('resource-other','ws-other','revision-other',NULL);
         INSERT INTO resource_revisions VALUES ('revision-other','resource-other');
         INSERT INTO attempts(attempt_id,task_id,status) VALUES ('attempt-1','task-1','WAITING_APPROVAL');
         INSERT INTO approvals VALUES ('approval-1','task-1',NULL,'CAPABILITY_ESCALATION','Send this exact message','{\"capability_ref\":{\"capability_id\":\"mail.send\",\"identity_kind\":\"PACKAGE_COMPONENT\",\"source\":\"test:litespm\",\"package_version\":\"1.0.0\",\"digest\":\"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"},\"target_digest\":\"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\",\"execution_method\":\"STRUCTURED_API\",\"effect_id\":\"effect-1\"}',
           'sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
           'sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
           'SENSITIVE','APPROVE_SENSITIVE','PENDING','2026-10-17T10:00:00Z',NULL,NULL,NULL,1);",
    ).unwrap();
    connection
}

#[test]
fn secret_lease_issue_fails_closed_without_exact_active_attempt_grant() {
    let mut connection = connection();
    let command = secret_lease_issue_command();
    validate_secret_lease_issue(&command).expect("well-formed lease request");
    let state = AggregateStateRef {
        blob: BlobRef {
            digest: DIGEST.into(),
            size_bytes: 1,
            media_type: "application/vnd.litecow.secret-lease+json".into(),
        },
        entity_revision: 1,
        record_schema_version: 1,
    };
    assert!(matches!(
        issue_secret_lease_transaction(&mut connection, command, state),
        Err(StoreError::Invalid(_))
    ));
    let leases: i64 = connection
        .query_row("SELECT COUNT(*) FROM secret_leases", [], |row| row.get(0))
        .unwrap();
    let events: i64 = connection
        .query_row("SELECT COUNT(*) FROM domain_events", [], |row| row.get(0))
        .unwrap();
    assert_eq!(leases, 0);
    assert_eq!(events, 0);
}

#[test]
fn secret_lease_issue_requires_sensitive_assurance_not_an_owner_label() {
    let mut low_assurance = secret_lease_issue_command();
    low_assurance.actor.assurance_level = "VIEW_ONLY".into();
    assert!(matches!(
        validate_secret_lease_issue(&low_assurance),
        Err(StoreError::Invalid(_))
    ));

    let mut forged_assurance = secret_lease_issue_command();
    forged_assurance.actor.assurance_level = "OWNER_APPROVED".into();
    assert!(matches!(
        validate_secret_lease_issue(&forged_assurance),
        Err(StoreError::Invalid(_))
    ));
}

#[test]
fn secret_lease_revoke_rejects_unrecognized_assurance_labels() {
    let now = "2026-10-17T12:00:00Z";
    let mut command = RevokeSecretLeaseCommit {
        workspace_id: "ws-1".into(),
        actor: ApprovalActor {
            principal_id: "owner-1".into(),
            principal_kind: "USER".into(),
            owner_principal_id: "owner-1".into(),
            assurance_level: "OWNER_APPROVED".into(),
        },
        request_id: "revoke-lease-invalid-assurance".into(),
        secret_lease_id: "lease-1".into(),
        expected_version: 1,
        event: EventDraft {
            event_id: "event-lease-revoked-invalid-assurance".into(),
            workspace_id: "ws-1".into(),
            entity_type: "secret_lease".into(),
            entity_id: "lease-1".into(),
            origin_runtime_id: "runtime-1".into(),
            entity_revision: 2,
            hlc_timestamp: format!("{now}#0@runtime-1"),
            correlation_id: "corr-lease-revoked-invalid-assurance".into(),
            causation_id: None,
            schema_version: 1,
            event_type: "secret.lease.revoked.v1".into(),
            payload: Value::Null,
            recorded_at: now.into(),
        },
    };
    assert!(matches!(
        validate_secret_lease_revoke(&command),
        Err(StoreError::Invalid(_))
    ));

    command.actor.assurance_level = "VIEW_ONLY".into();
    assert!(validate_secret_lease_revoke(&command).is_ok());
}

fn capability_grant_issue_command() -> IssueCapabilityGrantCommit {
    let created_at = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .expect("format grant time");
    let expires_at = time::OffsetDateTime::parse(
        &created_at,
        &time::format_description::well_known::Rfc3339,
    )
    .expect("parse grant time")
    .checked_add(time::Duration::minutes(10))
    .expect("grant expiry within range")
    .format(&time::format_description::well_known::Rfc3339)
    .expect("format grant expiry");
    IssueCapabilityGrantCommit {
        workspace_id: "ws-1".into(),
        actor: ApprovalActor {
            principal_id: "owner-1".into(),
            principal_kind: "USER".into(),
            owner_principal_id: "owner-1".into(),
            assurance_level: "APPROVE_SAFE".into(),
        },
        request_id: "issue-grant-1".into(),
        approval_id: None,
        grant: CapabilityGrantRecord {
            capability_grant_id: "grant-new".into(),
            scope: CapabilityGrantScope::TaskPlanning {
                task_id: "task-1".into(),
            },
            capability_ref: json!({
                "capability_id":"resource.read",
                "identity_kind":"PACKAGE_COMPONENT",
                "source":"test:litespm",
                "package_version":"1.0.0",
                "digest":DIGEST
            }),
            allowed_operations: vec!["workspace.resource.read".into()],
            resource_scope: json!({
                "resource_refs":[{"workspace_id":"ws-1","resource_id":"resource-1","revision_id":"revision-1"}],
                "operation_ids":["workspace.resource.read"],
                "constraints":{}
            }),
            secret_refs: Vec::new(),
            granted_by: json!({"principal_id":"owner-1","kind":"USER"}),
            expires_at: Some(expires_at),
            status: CapabilityGrantStatus::Active,
            created_at: created_at.clone(),
            version: 1,
        },
        event: EventDraft {
            event_id: "event-grant-created-1".into(),
            workspace_id: "ws-1".into(),
            entity_type: "capability_grant".into(),
            entity_id: "grant-new".into(),
            origin_runtime_id: "runtime-1".into(),
            entity_revision: 1,
            hlc_timestamp: format!("{created_at}#0@runtime-1"),
            correlation_id: "corr-grant-created-1".into(),
            causation_id: None,
            schema_version: 1,
            event_type: "capability.grant.created.v1".into(),
            payload: Value::Null,
            recorded_at: created_at,
        },
    }
}

fn grant_store_fixture() -> (tempfile::TempDir, SqliteWorkspaceStore) {
    let directory = tempfile::tempdir().expect("temporary Trust store directory");
    let database_path = directory.path().join("state").join("state.sqlite3");
    let blobs = std::sync::Arc::new(crate::FileBlobStore::new(
        directory.path().join("blobs"),
        GrantRaceKeys,
    ));
    let store = SqliteWorkspaceStore::open(
        &database_path,
        blobs,
        SqliteConfig {
            writer_queue_capacity: 8,
            busy_timeout: std::time::Duration::from_secs(2),
        },
    )
    .expect("SQLite Trust store opens");
    WorkspaceService::new(store.clone())
        .create(CreateWorkspace {
            workspace_id: "ws-1".into(),
            name: "Trust replay workspace".into(),
            owner_principal_id: "owner-1".into(),
            event: EventContext {
                event_id: "workspace-created".into(),
                origin_runtime_id: "runtime-1".into(),
                hlc_timestamp: "2026-10-17T10:00:00Z#0@runtime-1".into(),
                correlation_id: "workspace-created-correlation".into(),
                causation_id: None,
                recorded_at: "2026-10-17T10:00:00Z".into(),
            },
        })
        .expect("owner Workspace exists");
    let fixture = Connection::open(&database_path).expect("open Task fixture connection");
    fixture
        .execute_batch(
            "PRAGMA foreign_keys=OFF;
             INSERT INTO tasks(task_id,workspace_id,current_spec_revision,status,lead_agent_binding_id,priority,created_by_json,created_at,updated_at,version)
             VALUES ('task-1','ws-1',1,'RUNNING','fixture-lead','NORMAL','{}','2026-10-17T10:00:00Z','2026-10-17T10:00:00Z',1);
             INSERT INTO resources(resource_id,workspace_id,kind,provider_identity_json,display_name,current_revision_id,sensitivity,provenance_json,created_at,updated_at,version)
             VALUES ('resource-1','ws-1','FILE','{}','Grant test resource','revision-1','PERSONAL','{}','2026-10-17T10:00:00Z','2026-10-17T10:00:00Z',1);
             INSERT INTO resource_revisions(resource_revision_id,resource_id,observed_at,created_by_json)
             VALUES ('revision-1','resource-1','2026-10-17T10:00:00Z','{}');
             PRAGMA foreign_keys=ON;",
        )
        .expect("insert minimal Task and Resource fixtures");
    drop(fixture);
    (directory, store)
}

fn unpinned_resource_grant_command() -> IssueCapabilityGrantCommit {
    let mut command = capability_grant_issue_command();
    command.grant.resource_scope["resource_refs"] = json!([{
        "workspace_id":"ws-1",
        "resource_id":"resource-1",
    }]);
    command
}

#[test]
fn exact_grant_replay_survives_resource_head_advance_and_keeps_original_pin() {
    let (directory, store) = grant_store_fixture();
    let approval_store = SqliteApprovalStore::new(store);
    let mut command = unpinned_resource_grant_command();
    let committed = approval_store
        .issue_capability_grant(command.clone())
        .expect("first request resolves and pins current Resource revision");
    assert_eq!(
        committed.grant.resource_scope["resource_refs"][0]["revision_id"],
        "revision-1"
    );

    let loaded = approval_store
        .get_capability_grant("ws-1", &committed.grant.capability_grant_id)
        .expect("get committed CapabilityGrant");
    assert_eq!(loaded.as_ref(), Some(&committed.grant));
    assert_eq!(
        approval_store
            .get_capability_grant("ws-1", "grant-missing")
            .expect("missing grant is None"),
        None
    );
    assert_eq!(
        approval_store
            .get_capability_grant("ws-other", &committed.grant.capability_grant_id)
            .expect("cross-workspace grant is None"),
        None
    );

    let connection = Connection::open(directory.path().join("state/state.sqlite3"))
        .expect("open database for head advancement");
    connection
        .execute_batch(
            "INSERT INTO resource_revisions(resource_revision_id,resource_id,observed_at,created_by_json)
             VALUES ('revision-2','resource-1','2026-10-18T10:00:00Z','{}');
             UPDATE resources SET current_revision_id='revision-2' WHERE resource_id='resource-1';",
        )
        .expect("advance Resource current head");
    command.grant.capability_grant_id = "retry-grant-generated-new-id".into();
    command.event.event_id = "retry-event-generated-new-id".into();
    command.event.entity_id = "retry-grant-generated-new-id".into();
    let replay = approval_store
        .issue_capability_grant(command)
        .expect("exact replay is returned before resolving the new current head");
    assert!(replay.replayed);
    assert_eq!(replay.grant, committed.grant);
    assert_eq!(replay.event, committed.event);
}

#[test]
fn exact_grant_replay_survives_scoped_resource_deletion() {
    let (directory, store) = grant_store_fixture();
    let approval_store = SqliteApprovalStore::new(store);
    let mut command = unpinned_resource_grant_command();
    let committed = approval_store
        .issue_capability_grant(command.clone())
        .expect("first request resolves and pins Resource revision");

    let connection = Connection::open(directory.path().join("state/state.sqlite3"))
        .expect("open database for Resource deletion");
    connection
        .execute_batch(
            "PRAGMA foreign_keys=OFF;
             DELETE FROM resource_revisions WHERE resource_id='resource-1';
             DELETE FROM resources WHERE resource_id='resource-1';",
        )
        .expect("delete scoped Resource after grant commit");
    command.grant.capability_grant_id = "retry-grant-generated-new-id".into();
    command.event.event_id = "retry-event-generated-new-id".into();
    command.event.entity_id = "retry-grant-generated-new-id".into();
    let replay = approval_store
        .issue_capability_grant(command)
        .expect("exact replay is returned before mutable Resource existence checks");
    assert!(replay.replayed);
    assert_eq!(replay.grant, committed.grant);
    assert_eq!(replay.event, committed.event);
}

fn capability_grant_state() -> AggregateStateRef {
    AggregateStateRef {
        blob: BlobRef {
            digest: DIGEST.into(),
            size_bytes: 1,
            media_type: "application/vnd.litecow.capability-grant+json".into(),
        },
        entity_revision: 1,
        record_schema_version: 1,
    }
}

#[derive(Clone, Copy)]
struct GrantRaceKeys;

impl crate::WorkspaceBlobKeyProvider for GrantRaceKeys {
    fn current_key(
        &self,
        _workspace_id: &str,
        _purpose: BlobPurpose,
    ) -> Result<crate::WorkspaceBlobKey, StoreError> {
        Ok(crate::WorkspaceBlobKey {
            version: 1,
            bytes: Zeroizing::new([41_u8; 32]),
        })
    }

    fn key_by_version(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
        version: u32,
    ) -> Result<crate::WorkspaceBlobKey, StoreError> {
        if version != 1 {
            return Err(StoreError::Blob(
                "unknown grant-race test key version".into(),
            ));
        }
        self.current_key(workspace_id, purpose)
    }
}

struct GrantRaceBlobs {
    inner: crate::FileBlobStore<GrantRaceKeys>,
    concurrent_grant_state_writes: std::sync::Arc<std::sync::Barrier>,
}

impl BlobStore for GrantRaceBlobs {
    fn put(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
        bytes: &[u8],
        media_type: &str,
    ) -> Result<storage_core::BlobRef, StoreError> {
        if media_type == "application/vnd.litecow.capability-grant+json" {
            self.concurrent_grant_state_writes.wait();
        }
        self.inner.put(workspace_id, purpose, bytes, media_type)
    }

    fn get(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
        blob: &storage_core::BlobRef,
    ) -> Result<Vec<u8>, StoreError> {
        self.inner.get(workspace_id, purpose, blob)
    }

    fn remove(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
        blob: &storage_core::BlobRef,
    ) -> Result<(), StoreError> {
        self.inner.remove(workspace_id, purpose, blob)
    }
}

#[test]
fn concurrent_exact_grant_issue_returns_one_durable_receipt_and_event() {
    use domain_workspace::{CreateWorkspace, EventContext, WorkspaceService};
    use storage_core::CapabilityGrantStore;

    let directory = tempfile::tempdir().expect("temporary Trust store directory");
    let grant_state_barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let blobs = std::sync::Arc::new(GrantRaceBlobs {
        inner: crate::FileBlobStore::new(directory.path().join("blobs"), GrantRaceKeys),
        concurrent_grant_state_writes: std::sync::Arc::clone(&grant_state_barrier),
    });
    let database_path = directory.path().join("state").join("state.sqlite3");
    let store = SqliteWorkspaceStore::open(
        &database_path,
        blobs,
        SqliteConfig {
            writer_queue_capacity: 8,
            busy_timeout: std::time::Duration::from_secs(2),
        },
    )
    .expect("SQLite Trust store opens");
    WorkspaceService::new(store.clone())
        .create(CreateWorkspace {
            workspace_id: "ws-1".into(),
            name: "Trust race workspace".into(),
            owner_principal_id: "owner-1".into(),
            event: EventContext {
                event_id: "workspace-created".into(),
                origin_runtime_id: "runtime-1".into(),
                hlc_timestamp: "2026-10-17T10:00:00Z#0@runtime-1".into(),
                correlation_id: "workspace-created-correlation".into(),
                causation_id: None,
                recorded_at: "2026-10-17T10:00:00Z".into(),
            },
        })
        .expect("owner Workspace exists");

    // Scope foreign keys are deliberately disabled only for this minimal Task
    // fixture; the production grant transaction still checks its Workspace,
    // status and exact Task scope under its own immediate transaction.
    let fixture = Connection::open(&database_path).expect("open Task fixture connection");
    fixture
        .execute_batch(
            "PRAGMA foreign_keys=OFF;
             INSERT INTO tasks(task_id,workspace_id,current_spec_revision,status,lead_agent_binding_id,priority,created_by_json,created_at,updated_at,version)
             VALUES ('task-1','ws-1',1,'RUNNING','fixture-lead','NORMAL','{}','2026-10-17T10:00:00Z','2026-10-17T10:00:00Z',1);
             INSERT INTO resources(resource_id,workspace_id,kind,provider_identity_json,display_name,current_revision_id,sensitivity,provenance_json,created_at,updated_at,version)
             VALUES ('resource-1','ws-1','FILE','{}','Grant test resource','revision-1','PERSONAL','{}','2026-10-17T10:00:00Z','2026-10-17T10:00:00Z',1);
             INSERT INTO resource_revisions(resource_revision_id,resource_id,observed_at,created_by_json)
             VALUES ('revision-1','resource-1','2026-10-17T10:00:00Z','{}');
             PRAGMA foreign_keys=ON;",
        )
        .expect("insert minimal active Task fixture");
    drop(fixture);

    let approval_store = SqliteApprovalStore::new(store.clone());
    let left_store = approval_store.clone();
    let right_store = approval_store;
    let left_command = capability_grant_issue_command();
    let mut right_command = left_command.clone();
    right_command.grant.capability_grant_id = "grant-regenerated".into();
    right_command.event.event_id = "event-regenerated".into();
    right_command.event.entity_id = "grant-regenerated".into();
    let left = std::thread::spawn(move || left_store.issue_capability_grant(left_command));
    let right = std::thread::spawn(move || right_store.issue_capability_grant(right_command));

    let left = left
        .join()
        .expect("first grant request thread finishes")
        .expect("first grant request commits");
    let right = right
        .join()
        .expect("retry grant request thread finishes")
        .expect("concurrent retry replays");
    let (committed, replay) = if left.replayed {
        (&right, &left)
    } else {
        (&left, &right)
    };
    assert!(!committed.replayed);
    assert!(replay.replayed);
    assert!(
        ["grant-new", "grant-regenerated"]
            .contains(&committed.grant.capability_grant_id.as_str())
    );
    assert_eq!(committed.grant.version, 1);
    assert_eq!(committed.grant.status, CapabilityGrantStatus::Active);
    assert_eq!(replay.grant, committed.grant);
    assert_eq!(
        committed.event.entity_id,
        committed.grant.capability_grant_id
    );
    assert_eq!(committed.event.event_type, "capability.grant.created.v1");
    assert_eq!(replay.event, committed.event);

    let connection = Connection::open(&database_path).expect("inspect durable Trust state");
    for (table, query) in [
        (
            "capability_grants",
            "SELECT COUNT(*) FROM capability_grants",
        ),
        (
            "domain_events",
            "SELECT COUNT(*) FROM domain_events WHERE type='capability.grant.created.v1'",
        ),
        (
            "aggregate_snapshots",
            "SELECT COUNT(*) FROM aggregate_snapshots WHERE entity_type='capability_grant' AND entity_id=?1",
        ),
        (
            "audit_records",
            "SELECT COUNT(*) FROM audit_records WHERE action='CAPABILITY_GRANT_ISSUED'",
        ),
        (
            "request_dedup",
            "SELECT COUNT(*) FROM request_dedup WHERE principal_id='owner-1' AND request_id='issue-grant-1'",
        ),
    ] {
        let count: i64 = if table == "aggregate_snapshots" {
            connection.query_row(
                query,
                [committed.grant.capability_grant_id.as_str()],
                |row| row.get(0),
            )
        } else {
            connection.query_row(query, [], |row| row.get(0))
        }
        .expect("read durable row count");
        assert_eq!(count, 1, "concurrent exact retries create one {table} row");
    }
}

#[test]
fn owner_grant_issue_commits_redacted_event_audit_and_exact_replay() {
    let mut connection = connection();
    let mut command = capability_grant_issue_command();
    command.grant.granted_by = json!({"principal_id":"owner-1","kind":"USER"});
    let request_digest = capability_grant_issue_digest(&command).unwrap();
    let committed = issue_capability_grant_transaction(
        &mut connection,
        command.clone(),
        capability_grant_state(),
        request_digest.clone(),
    )
    .expect("owner creates a scoped read-only grant");
    assert_eq!(committed.grant.capability_grant_id, "grant-new");
    assert_eq!(committed.grant.status, CapabilityGrantStatus::Active);
    let event = serde_json::to_string(&committed.event).unwrap();
    assert!(event.contains("capability.grant.created.v1"));
    assert!(!event.contains("provider_ref"));
    let audit: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM audit_records WHERE action='CAPABILITY_GRANT_ISSUED'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(audit, 1);
    let mut retry = command;
    retry.event.event_id = "regenerated-grant-event".into();
    retry.event.entity_id = "regenerated-grant-id".into();
    retry.grant.capability_grant_id = "regenerated-grant-id".into();
    let replay = issue_capability_grant_transaction(
        &mut connection,
        retry,
        capability_grant_state(),
        request_digest,
    )
    .expect("exact idempotency replay returns the committed grant");
    assert!(replay.replayed);
    assert_eq!(replay.grant.capability_grant_id, "grant-new");
    let mut changed = capability_grant_issue_command();
    changed.grant.expires_at = Some(
        time::OffsetDateTime::parse(
            changed.grant.expires_at.as_deref().unwrap(),
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap()
        .checked_add(time::Duration::seconds(1))
        .unwrap()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap(),
    );
    let changed_digest = capability_grant_issue_digest(&changed).unwrap();
    assert!(matches!(
        issue_capability_grant_transaction(
            &mut connection,
            changed,
            capability_grant_state(),
            changed_digest,
        ),
        Err(StoreError::IdempotencyConflict)
    ));
    let count: i64 = connection
        .query_row("SELECT COUNT(*) FROM capability_grants", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 1);
}

#[test]
fn grant_issue_rolls_back_state_event_snapshot_audit_and_receipt_together() {
    let mut connection = connection();
    connection
        .execute_batch(
            "CREATE TRIGGER reject_grant_audit BEFORE INSERT ON audit_records
             WHEN NEW.action='CAPABILITY_GRANT_ISSUED'
             BEGIN SELECT RAISE(ABORT, 'simulated audit writer failure'); END;",
        )
        .unwrap();
    let command = capability_grant_issue_command();
    let request_digest = capability_grant_issue_digest(&command).unwrap();
    assert!(
        issue_capability_grant_transaction(
            &mut connection,
            command,
            capability_grant_state(),
            request_digest,
        )
        .is_err()
    );
    for table in [
        "capability_grants",
        "domain_events",
        "aggregate_snapshots",
        "audit_records",
        "request_dedup",
    ] {
        let count: i64 = connection
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 0, "{table} must roll back with the failed grant");
    }
}

#[test]
fn grant_issue_denies_foreign_owner_and_approval_without_atomic_consumption() {
    let mut connection = connection();
    let mut foreign_owner = capability_grant_issue_command();
    foreign_owner.actor.principal_id = "attacker".into();
    foreign_owner.actor.owner_principal_id = "attacker".into();
    foreign_owner.grant.granted_by = json!({"principal_id":"attacker","kind":"USER"});
    foreign_owner.request_id = "foreign-owner-grant".into();
    assert!(matches!(
        issue_capability_grant_transaction(
            &mut connection,
            foreign_owner,
            capability_grant_state(),
            "foreign-owner-digest".into()
        ),
        Err(StoreError::NotFound)
    ));

    let mut forged_approval = capability_grant_issue_command();
    forged_approval.request_id = "forged-approval-grant".into();
    forged_approval.approval_id = Some("approval-1".into());
    assert!(matches!(
        issue_capability_grant_transaction(
            &mut connection,
            forged_approval,
            capability_grant_state(),
            "forged-approval-digest".into()
        ),
        Err(StoreError::Invalid(_))
    ));
    let count: i64 = connection
        .query_row("SELECT COUNT(*) FROM capability_grants", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn task_planning_grant_rejects_inactive_or_cross_workspace_task_without_writes() {
    for (task_workspace, status) in [("ws-1", "COMPLETED"), ("ws-other", "RUNNING")] {
        let mut connection = connection();
        connection
            .execute(
                "UPDATE tasks SET workspace_id=?1,status=?2 WHERE task_id='task-1'",
                params![task_workspace, status],
            )
            .expect("mutate Task fixture to an unauthorized state");
        let mut command = capability_grant_issue_command();
        command.request_id = format!("grant-denied-{task_workspace}-{status}");
        let request_digest = capability_grant_issue_digest(&command).unwrap();
        assert!(matches!(
            issue_capability_grant_transaction(
                &mut connection,
                command,
                capability_grant_state(),
                request_digest,
            ),
            Err(StoreError::Invalid(_))
        ));
        for table in [
            "capability_grants",
            "domain_events",
            "aggregate_snapshots",
            "audit_records",
            "request_dedup",
        ] {
            let count: i64 = connection
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .expect("read rejected grant side effects");
            assert_eq!(count, 0, "rejected grant must not write {table}");
        }
    }
}

#[test]
fn task_planning_grant_hides_missing_foreign_and_mismatched_resource_refs() {
    for (resource_id, revision_id) in [
        ("resource-missing", "revision-missing"),
        ("resource-other", "revision-other"),
        ("resource-1", "revision-other"),
    ] {
        let mut connection = connection();
        let mut command = capability_grant_issue_command();
        command.request_id = format!("resource-scope-{resource_id}-{revision_id}");
        command.grant.resource_scope["resource_refs"] = json!([{
            "workspace_id":"ws-1",
            "resource_id":resource_id,
            "revision_id":revision_id,
        }]);
        let request_digest = capability_grant_issue_digest(&command).unwrap();

        assert!(matches!(
            issue_capability_grant_transaction(
                &mut connection,
                command,
                capability_grant_state(),
                request_digest,
            ),
            Err(StoreError::NotFound)
        ));
        for table in [
            "capability_grants",
            "domain_events",
            "aggregate_snapshots",
            "audit_records",
            "request_dedup",
        ] {
            let count: i64 = connection
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, 0, "invalid ResourceRef must not write {table}");
        }
    }
}

#[test]
fn task_planning_grant_rejects_revoked_context_document_without_writes() {
    let mut connection = connection();
    connection
        .execute(
            "UPDATE resources SET context_document_json=?1 WHERE resource_id='resource-1'",
            [json!({
                "kind":"WORKSPACE_NOTES",
                "status":"REVOKED",
                "owner_ref":{"kind":"WORKSPACE","workspace_id":"ws-1"}
            })
            .to_string()],
        )
        .expect("mark scoped ContextDocument revoked");
    let command = capability_grant_issue_command();
    let request_digest = capability_grant_issue_digest(&command).unwrap();

    assert!(matches!(
        issue_capability_grant_transaction(
            &mut connection,
            command,
            capability_grant_state(),
            request_digest,
        ),
        Err(StoreError::NotFound)
    ));
    for table in [
        "capability_grants",
        "domain_events",
        "aggregate_snapshots",
        "audit_records",
        "request_dedup",
    ] {
        let count: i64 = connection
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 0, "revoked ContextDocument must not write {table}");
    }
}

