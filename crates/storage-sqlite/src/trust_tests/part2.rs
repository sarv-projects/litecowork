#[test]
fn standalone_attempt_grant_and_unqualified_operation_are_denied() {
    let mut weak_assurance = capability_grant_issue_command();
    weak_assurance.actor.assurance_level = "VIEW_ONLY".into();
    assert!(matches!(
        validate_capability_grant_issue(&weak_assurance),
        Err(StoreError::Invalid(_))
    ));

    let mut unbound_conversation = capability_grant_issue_command();
    unbound_conversation.grant.scope = CapabilityGrantScope::Conversation {
        conversation_id: "conversation-1".into(),
    };
    assert!(matches!(
        validate_capability_grant_issue(&unbound_conversation),
        Err(StoreError::Invalid(_))
    ));

    let mut malformed_capability = capability_grant_issue_command();
    malformed_capability.grant.capability_ref["display_name"] = json!("Mail");
    assert!(matches!(
        validate_capability_grant_issue(&malformed_capability),
        Err(StoreError::Invalid(_))
    ));

    let mut core_builtin = capability_grant_issue_command();
    core_builtin.grant.capability_ref = json!({
        "capability_id": CORE_FILE_REPLACE_CAPABILITY_ID,
        "identity_kind": "CORE_BUILTIN",
        "source": CORE_FILE_REPLACE_CAPABILITY_SOURCE,
        "component": CORE_FILE_REPLACE_CAPABILITY_ID,
        "digest": CORE_FILE_REPLACE_CAPABILITY_DIGEST,
    });
    assert!(matches!(
        validate_capability_grant_issue(&core_builtin),
        Err(StoreError::Invalid(_))
    ));

    let mut foreign_resource = capability_grant_issue_command();
    foreign_resource.grant.resource_scope["resource_refs"] = json!([{
        "workspace_id":"workspace-other",
        "resource_id":"resource-1",
        "revision_id":"revision-1"
    }]);
    assert!(matches!(
        validate_capability_grant_issue(&foreign_resource),
        Err(StoreError::Invalid(_))
    ));

    let mut attempt = capability_grant_issue_command();
    attempt.grant.scope = CapabilityGrantScope::AttemptExecution {
        task_id: "task-1".into(),
        attempt_id: "attempt-1".into(),
    };
    attempt.request_id = "standalone-attempt-grant".into();
    assert!(matches!(
        validate_capability_grant_issue(&attempt),
        Err(StoreError::Invalid(_))
    ));

    let mut mutation = capability_grant_issue_command();
    mutation.grant.allowed_operations = vec!["external.message.send".into()];
    mutation.grant.resource_scope["operation_ids"] = json!(["external.message.send"]);
    mutation.request_id = "unqualified-mutation-grant".into();
    assert!(matches!(
        validate_capability_grant_issue(&mutation),
        Err(StoreError::Invalid(_))
    ));
}

#[test]
fn task_planning_grant_rejects_mutation_and_unbounded_expiry() {
    let mut connection = connection();
    let mut mutation = capability_grant_issue_command();
    mutation.grant.allowed_operations = vec!["mail.send".into()];
    mutation.grant.resource_scope["operation_ids"] = json!(["mail.send"]);
    mutation.request_id = "planning-mutation-grant".into();
    assert!(matches!(
        issue_capability_grant_transaction(
            &mut connection,
            mutation,
            capability_grant_state(),
            "mutation-digest".into(),
        ),
        Err(StoreError::Invalid(_))
    ));

    let mut no_expiry = capability_grant_issue_command();
    no_expiry.grant.expires_at = None;
    no_expiry.request_id = "planning-no-expiry-grant".into();
    assert!(matches!(
        issue_capability_grant_transaction(
            &mut connection,
            no_expiry,
            capability_grant_state(),
            "no-expiry-digest".into()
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
fn owner_revocation_fences_an_active_attempt_grant_and_replays_exact_receipt() {
    let mut connection = connection();
    connection.execute(
        "INSERT INTO capability_grants(capability_grant_id,scope_kind,status,task_id,attempt_id,capability_ref_json,allowed_operations_json,resource_scope_json,secret_refs_json,granted_by_json,expires_at,created_at,version) VALUES ('grant-1','ATTEMPT_EXECUTION','ACTIVE','task-1','attempt-1',?1,'[\"mail.send\"]','{\"resource_refs\":[{\"workspace_id\":\"ws-1\",\"resource_id\":\"resource-1\",\"revision_id\":\"revision-1\"}],\"operation_ids\":[\"mail.send\"],\"constraints\":{}}','[]','{\"kind\":\"USER\",\"principal_id\":\"owner-1\"}',NULL,'2026-10-17T10:00:00Z',1)",
        [serde_json::to_string(&target_ref()["capability_ref"]).unwrap()],
    ).unwrap();

    let commit = CapabilityGrantRevocationCommit {
        workspace_id: "ws-1".into(),
        actor: ApprovalActor {
            principal_id: "owner-1".into(),
            principal_kind: "USER".into(),
            owner_principal_id: "owner-1".into(),
            assurance_level: "LOCAL_STRONG".into(),
        },
        request_id: "revoke-grant-1".into(),
        capability_grant_id: "grant-1".into(),
        expected_version: 1,
        event: EventDraft {
            event_id: "event-grant-revoked-1".into(),
            workspace_id: "ws-1".into(),
            entity_type: "capability_grant".into(),
            entity_id: "grant-1".into(),
            origin_runtime_id: "runtime-1".into(),
            entity_revision: 2,
            hlc_timestamp: "2026-10-17T10:01:00.000Z~00000000~runtime-1".into(),
            correlation_id: "corr-revoke-grant-1".into(),
            causation_id: None,
            schema_version: 1,
            event_type: "capability.grant.revoked.v1".into(),
            payload: Value::Null,
            recorded_at: "2026-10-17T10:01:00Z".into(),
        },
    };
    let state = AggregateStateRef {
        blob: storage_core::BlobRef {
            digest: DIGEST.into(),
            size_bytes: 1,
            media_type: "application/vnd.litecow.capability-grant+json".into(),
        },
        entity_revision: 2,
        record_schema_version: 1,
    };
    let current = {
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let current = load_capability_grant(&tx, "ws-1", "grant-1")
            .unwrap()
            .expect("fixture grant exists");
        tx.commit().unwrap();
        current
    };
    let request_digest = grant_revocation_request_digest(&commit).unwrap();
    let mut unknown_assurance = commit.clone();
    unknown_assurance.actor.assurance_level = "OWNER_ADMIN".into();
    assert!(matches!(
        validate_grant_revocation_command(&unknown_assurance),
        Err(StoreError::Invalid(_))
    ));

    let mut non_owner = commit.clone();
    non_owner.actor.principal_id = "intruder-1".into();
    non_owner.actor.owner_principal_id = "intruder-1".into();
    non_owner.request_id = "intruder-revoke-grant-1".into();
    assert!(matches!(
        revoke_capability_grant_transaction(
            &mut connection,
            non_owner,
            current.clone(),
            state.clone(),
            "not-the-owner-request".into(),
        ),
        Err(StoreError::NotFound)
    ));
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM domain_events", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );

    let committed = revoke_capability_grant_transaction(
        &mut connection,
        commit.clone(),
        current.clone(),
        state.clone(),
        request_digest.clone(),
    )
    .expect("owner revokes grant");
    assert_eq!(committed.capability_grant_id, "grant-1");
    assert_eq!(committed.status, CapabilityGrantStatus::Revoked);
    assert_eq!(committed.version, 2);
    assert!(!committed.replayed);
    let stored: (String, i64) = connection
        .query_row(
            "SELECT status,version FROM capability_grants WHERE capability_grant_id='grant-1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(stored, ("REVOKED".into(), 2));
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM domain_events", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT COUNT(*) FROM audit_records WHERE action='CAPABILITY_GRANT_REVOKED'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );

    let replay = revoke_capability_grant_transaction(
        &mut connection,
        commit,
        current,
        state,
        request_digest,
    )
    .expect("lost response replays");
    assert!(replay.replayed);
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM domain_events", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT COUNT(*) FROM audit_records WHERE action='CAPABILITY_GRANT_REVOKED'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
}

#[test]
fn secret_lease_aggregate_snapshot_redacts_local_provider_locator() {
    let command = secret_lease_issue_command();
    let serialized =
        serde_json::to_string(&secret_lease_aggregate_state(&command.lease)).unwrap();
    assert!(!serialized.contains(&command.lease.secret_ref.provider_ref));
    assert!(serialized.contains(&digest(command.lease.secret_ref.provider_ref.as_bytes())));
    assert!(serialized.contains(&command.lease.secret_ref.secret_ref_id));
}

#[test]
fn secret_lease_issue_revoke_and_replay_are_durable_and_redacted() {
    let mut connection = connection();
    let command = secret_lease_issue_command();
    // `encode<T: Serialize>(&T)` requires a Sized value, so a `&[SecretRef]` slice cannot be passed.
    #[allow(clippy::cloned_ref_to_slice_refs)]
    let secret_refs = encode(&[command.lease.secret_ref.clone()]).unwrap();
    let capability_ref = encode(&command.lease.capability_ref).unwrap();
    connection
        .execute(
            "UPDATE tasks SET status='RUNNING' WHERE task_id='task-1'",
            [],
        )
        .unwrap();
    connection.execute(
        "UPDATE attempts SET status='RUNNING',capability_grant_ids_json='[\"grant-1\"]' WHERE attempt_id='attempt-1'",
        [],
    ).unwrap();
    connection.execute(
        "INSERT INTO capability_grants(capability_grant_id,scope_kind,status,task_id,attempt_id,expires_at,secret_refs_json,capability_ref_json,allowed_operations_json) VALUES ('grant-1','ATTEMPT_EXECUTION','ACTIVE','task-1','attempt-1','2099-01-01T00:00:00Z',?1,?2,'[\"mail.send\"]')",
        params![secret_refs, capability_ref],
    ).unwrap();
    connection.execute(
        "INSERT INTO execution_leases VALUES ('execution-lease-1','task-1','attempt-1','runtime-1','inc-1','ACTIVE','2099-01-01T00:00:00Z')",
        [],
    ).unwrap();

    let state = |version| AggregateStateRef {
        blob: BlobRef {
            digest: DIGEST.into(),
            size_bytes: 1,
            media_type: "application/vnd.litecow.secret-lease+json".into(),
        },
        entity_revision: version,
        record_schema_version: 1,
    };
    let committed = issue_secret_lease_transaction(&mut connection, command.clone(), state(1))
        .expect("exact active Attempt grant issues the lease");
    let event_json = serde_json::to_string(&committed.event).unwrap();
    assert!(!event_json.contains("os-keyring:v1:opaque"));
    assert!(committed.event.payload.get("scope_digest").is_some());

    let mut retry = command.clone();
    retry.lease.secret_lease_id = "regenerated-lease-id".into();
    retry.event.event_id = "regenerated-event-id".into();
    retry.event.entity_id = "regenerated-lease-id".into();
    let replay = issue_secret_lease_transaction(&mut connection, retry, state(1))
        .expect("same idempotency key returns committed issue");
    assert!(replay.replayed);
    assert_eq!(replay.lease.secret_lease_id, "lease-1");

    let mut widened = command.clone();
    widened.request_id = "issue-lease-widened".into();
    widened.lease.secret_lease_id = "lease-widened".into();
    widened.lease.allowed_usage = vec!["mail.delete_all".into()];
    widened.event.event_id = "event-lease-widened".into();
    widened.event.entity_id = "lease-widened".into();
    assert!(matches!(
        issue_secret_lease_transaction(&mut connection, widened, state(1)),
        Err(StoreError::Invalid(_))
    ));

    let mut overlong = command.clone();
    overlong.request_id = "issue-lease-overlong".into();
    overlong.lease.secret_lease_id = "lease-overlong".into();
    overlong.lease.expires_at = "2100-01-01T00:00:00Z".into();
    overlong.event.event_id = "event-lease-overlong".into();
    overlong.event.entity_id = "lease-overlong".into();
    assert!(matches!(
        issue_secret_lease_transaction(&mut connection, overlong, state(1)),
        Err(StoreError::Invalid(_))
    ));
    let leases: i64 = connection
        .query_row("SELECT COUNT(*) FROM secret_leases", [], |row| row.get(0))
        .unwrap();
    assert_eq!(leases, 1);

    let now = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .expect("format revoke time");
    let revoke = RevokeSecretLeaseCommit {
        workspace_id: "ws-1".into(),
        actor: command.actor.clone(),
        request_id: "revoke-lease-1".into(),
        secret_lease_id: "lease-1".into(),
        expected_version: 1,
        event: EventDraft {
            event_id: "event-lease-revoked".into(),
            workspace_id: "ws-1".into(),
            entity_type: "secret_lease".into(),
            entity_id: "lease-1".into(),
            origin_runtime_id: "runtime-1".into(),
            entity_revision: 2,
            hlc_timestamp: format!("{now}#0@runtime-1"),
            correlation_id: "corr-lease-revoked".into(),
            causation_id: None,
            schema_version: 1,
            event_type: "secret.lease.revoked.v1".into(),
            payload: Value::Null,
            recorded_at: now,
        },
    };
    let current = load_secret_lease(&connection.transaction().unwrap(), "ws-1", "lease-1")
        .unwrap()
        .unwrap();
    let mut next = current;
    next.status = "REVOKED".into();
    next.version = 2;
    let mut tampered_next = next.clone();
    tampered_next.allowed_usage = vec!["mail.delete_all".into()];
    let mut tampered_revoke = revoke.clone();
    tampered_revoke.request_id = "revoke-lease-tampered-scope".into();
    tampered_revoke.event.event_id = "event-lease-tampered-scope".into();
    assert!(matches!(
        revoke_secret_lease_transaction(
            &mut connection,
            tampered_revoke,
            tampered_next,
            state(2)
        ),
        Err(StoreError::Invalid(_))
    ));
    let revoked =
        revoke_secret_lease_transaction(&mut connection, revoke.clone(), next, state(2))
            .expect("owner revokes active lease");
    assert_eq!(revoked.lease.status, "REVOKED");
    let replay = revoke_secret_lease_transaction(
        &mut connection,
        revoke,
        revoked.lease.clone(),
        state(2),
    )
    .expect("same idempotency key returns committed revoke");
    assert!(replay.replayed);
    assert_eq!(replay.lease.version, 2);
}

fn command(decision: ApprovalDecision) -> ResolveApprovalCommit {
    ResolveApprovalCommit {
        workspace_id: "ws-1".into(),
        actor: ApprovalActor {
            principal_id: "owner-1".into(),
            principal_kind: "USER".into(),
            owner_principal_id: "owner-1".into(),
            assurance_level: "APPROVE_SENSITIVE".into(),
        },
        request_id: "resolve-approval-1".into(),
        approval_id: "approval-1".into(),
        expected_version: 1,
        decision,
        confirmation_digest: Some(
            "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
        ),
        event: EventDraft {
            event_id: "event-approval-1".into(),
            workspace_id: "ws-1".into(),
            entity_type: "approval".into(),
            entity_id: "approval-1".into(),
            origin_runtime_id: "runtime-1".into(),
            entity_revision: 2,
            hlc_timestamp: "2026-10-17T10:01:00Z#0@runtime-1".into(),
            correlation_id: "corr-1".into(),
            causation_id: None,
            schema_version: 1,
            event_type: "approval.resolved.v1".into(),
            payload: Value::Null,
            recorded_at: "2026-10-17T10:01:00Z".into(),
        },
    }
}

fn state_ref(revision: u64) -> AggregateStateRef {
    AggregateStateRef {
        blob: storage_core::BlobRef {
            digest: DIGEST.into(),
            size_bytes: 1,
            media_type: "application/vnd.litecow.approval+json".into(),
        },
        entity_revision: revision,
        record_schema_version: 1,
    }
}

fn next_record(status: &str) -> ApprovalRecord {
    ApprovalRecord {
        approval_id: "approval-1".into(),
        task_id: "task-1".into(),
        requested_by_attempt: None,
        kind: "CAPABILITY_ESCALATION".into(),
        action_summary: "Send this exact message".into(),
        target_ref: target_ref(),
        scope_digest: format!("sha256:{}", "a".repeat(64)),
        action_digest: format!("sha256:{}", "b".repeat(64)),
        risk: "SENSITIVE".into(),
        required_assurance: "APPROVE_SENSITIVE".into(),
        status: status.into(),
        requested_at: "2026-10-17T10:00:00Z".into(),
        expires_at: None,
        resolved_by: Some(json!({"principal_id":"owner-1","kind":"USER"})),
        resolved_at: Some("2026-10-17T10:01:00Z".into()),
        version: 2,
    }
}

fn request_command() -> RequestApprovalCommit {
    RequestApprovalCommit {
        workspace_id: "ws-1".into(),
        actor: ApprovalActor {
            principal_id: "agent-1".into(),
            principal_kind: "AGENT".into(),
            owner_principal_id: "owner-1".into(),
            assurance_level: "STEER_SAFE".into(),
        },
        request_id: "request-approval-1".into(),
        approval: ApprovalRecord {
            approval_id: "approval-request-1".into(),
            task_id: "task-1".into(),
            requested_by_attempt: Some("attempt-1".into()),
            kind: "EXTERNAL_MUTATION".into(),
            action_summary: "Publish the selected document".into(),
            target_ref: target_ref(),
            scope_digest: format!("sha256:{}", "c".repeat(64)),
            action_digest: String::new(),
            risk: "HIGH_IMPACT".into(),
            required_assurance: "APPROVE_SENSITIVE".into(),
            status: "PENDING".into(),
            requested_at: "2026-10-17T10:00:00Z".into(),
            expires_at: Some("2026-10-17T10:15:00Z".into()),
            resolved_by: None,
            resolved_at: None,
            version: 1,
        },
        event: EventDraft {
            event_id: "event-approval-request-1".into(),
            workspace_id: "ws-1".into(),
            entity_type: "approval".into(),
            entity_id: "approval-request-1".into(),
            origin_runtime_id: "runtime-1".into(),
            entity_revision: 1,
            hlc_timestamp: "2026-10-17T10:00:00Z#0@runtime-1".into(),
            correlation_id: "corr-approval-request-1".into(),
            causation_id: None,
            schema_version: 1,
            event_type: "approval.requested.v1".into(),
            payload: Value::Null,
            recorded_at: "2026-10-17T10:00:00Z".into(),
        },
    }
}

#[test]
fn approval_request_is_task_bound_atomic_and_exactly_replayed() {
    let mut connection = connection();
    let mut command = request_command();
    command.approval.action_digest = approval_action_digest(&command.approval).unwrap();

    let created = request_transaction(&mut connection, command.clone(), state_ref(1)).unwrap();
    assert_eq!(created.approval.status, "PENDING");
    assert_eq!(created.event.event_type, "approval.requested.v1");
    assert_eq!(created.event.payload["to"], "PENDING");
    assert_eq!(
        created.event.payload["action_digest"],
        created.approval.action_digest
    );
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM approvals", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM domain_events", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );

    let mut changed = request_command();
    changed.approval.action_digest = approval_action_digest(&changed.approval).unwrap();
    changed.approval.action_summary = "Publish a different document".into();
    assert!(matches!(
        request_transaction(&mut connection, changed, state_ref(1)),
        Err(StoreError::IdempotencyConflict)
    ));
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM aggregate_snapshots", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );

    let replay = request_transaction(&mut connection, command, state_ref(1)).unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.event.event_id, created.event.event_id);
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM approvals", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM domain_events", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );

    // A caller may lose the first response and regenerate its event IDs and
    // clock values before retrying. The idempotency key identifies the
    // approval intent; generated receipt metadata must not turn that retry
    // into a different action.
    let mut regenerated = request_command();
    regenerated.approval.action_digest = approval_action_digest(&regenerated.approval).unwrap();
    regenerated.approval.approval_id = "approval-request-regenerated".into();
    regenerated.approval.requested_at = "2026-10-17T10:01:00Z".into();
    regenerated.approval.expires_at = Some("2026-10-17T10:16:00Z".into());
    regenerated.event.event_id = "event-approval-request-regenerated".into();
    regenerated.event.entity_id = "approval-request-regenerated".into();
    regenerated.event.hlc_timestamp = "2026-10-17T10:01:00Z#0@runtime-1".into();
    regenerated.event.correlation_id = "corr-approval-request-regenerated".into();
    regenerated.event.recorded_at = "2026-10-17T10:01:00Z".into();
    let regenerated_replay =
        request_transaction(&mut connection, regenerated, state_ref(1)).unwrap();
    assert!(regenerated_replay.replayed);
    assert_eq!(
        regenerated_replay.approval.approval_id,
        created.approval.approval_id
    );
    assert_eq!(regenerated_replay.event.event_id, created.event.event_id);
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM approvals", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM domain_events", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn approval_request_rejects_attempt_task_mismatch_and_wrong_action_digest() {
    let mut connection = connection();
    let mut mismatch = request_command();
    mismatch.approval.requested_by_attempt = Some("attempt-other-task".into());
    mismatch.approval.action_digest = approval_action_digest(&mismatch.approval).unwrap();
    assert!(matches!(
        request_transaction(&mut connection, mismatch, state_ref(1)),
        Err(StoreError::Invalid(_))
    ));

    let mut wrong_task = request_command();
    wrong_task.approval.task_id = "task-outside-workspace".into();
    wrong_task.approval.action_digest = approval_action_digest(&wrong_task.approval).unwrap();
    assert!(matches!(
        request_transaction(&mut connection, wrong_task, state_ref(1)),
        Err(StoreError::Invalid(_))
    ));

    let mut wrong_digest = request_command();
    wrong_digest.approval.action_digest = DIGEST.into();
    assert!(matches!(
        request_transaction(&mut connection, wrong_digest, state_ref(1)),
        Err(StoreError::Invalid(_))
    ));
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM approvals", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn approval_request_rejects_secret_named_and_oversized_target_refs() {
    let mut connection = connection();
    let mut secret = request_command();
    secret.approval.target_ref = json!({
        "capability_ref": null,
        "target_digest": DIGEST,
        "execution_method": "STRUCTURED_API",
        "effect_id": "effect-1",
        "secret_value": "must-not-be-persisted",
    });
    secret.approval.action_digest = approval_action_digest(&secret.approval).unwrap();
    assert!(matches!(
        request_transaction(&mut connection, secret, state_ref(1)),
        Err(StoreError::Invalid(_))
    ));

    let mut oversized = request_command();
    oversized.approval.target_ref["capability_ref"]["capability_id"] =
        Value::String("x".repeat(20_000));
    oversized.approval.action_digest = approval_action_digest(&oversized.approval).unwrap();
    assert!(matches!(
        request_transaction(&mut connection, oversized, state_ref(1)),
        Err(StoreError::Invalid(_))
    ));
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM approvals", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn approval_request_rolls_back_all_rows_when_receipt_commit_fails() {
    let mut connection = connection();
    connection
        .execute_batch(
            "CREATE TRIGGER reject_approval_receipt BEFORE INSERT ON request_dedup
             WHEN NEW.request_id='request-approval-1'
             BEGIN SELECT RAISE(ABORT,'injected receipt failure'); END;",
        )
        .unwrap();
    let mut command = request_command();
    command.approval.action_digest = approval_action_digest(&command.approval).unwrap();

    assert!(request_transaction(&mut connection, command, state_ref(1)).is_err());
    for table in [
        "approvals",
        "domain_events",
        "aggregate_snapshots",
        "request_dedup",
        "audit_records",
    ] {
        let sql = format!("SELECT COUNT(*) FROM {table}");
        let count: i64 = connection.query_row(&sql, [], |row| row.get(0)).unwrap();
        let expected = if table == "approvals" { 1 } else { 0 };
        assert_eq!(
            count, expected,
            "{table} must roll back with the Approval request"
        );
    }
}

#[test]
fn owner_resolution_commits_decision_event_audit_snapshot_and_receipt_atomically() {
    let mut connection = connection();
    let committed = resolve_transaction(
        &mut connection,
        command(ApprovalDecision::Approve),
        next_record("APPROVED"),
        state_ref(2),
    )
    .unwrap();

    assert_eq!(committed.approval.status, "APPROVED");
    assert_eq!(committed.event.event_type, "approval.resolved.v1");
    assert_eq!(
        committed.event.payload["action_digest"],
        format!("sha256:{}", "b".repeat(64))
    );
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM audit_records", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM aggregate_snapshots", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM request_dedup", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );

    let replay = resolve_transaction(
        &mut connection,
        command(ApprovalDecision::Approve),
        next_record("APPROVED"),
        state_ref(2),
    )
    .unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.event.event_id, committed.event.event_id);
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM audit_records", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn approval_resolution_rejects_cross_principal_replay_and_stale_versions() {
    let mut connection = connection();
    let mut wrong_owner = command(ApprovalDecision::Approve);
    wrong_owner.actor.principal_id = "other-user".into();
    wrong_owner.actor.owner_principal_id = "other-user".into();
    assert!(matches!(
        resolve_transaction(
            &mut connection,
            wrong_owner,
            next_record("APPROVED"),
            state_ref(2)
        ),
        Err(StoreError::NotFound)
    ));

    let mut stale = command(ApprovalDecision::Approve);
    stale.expected_version = 7;
    stale.event.entity_revision = 8;
    assert!(matches!(
        resolve_transaction(
            &mut connection,
            stale,
            next_record("APPROVED"),
            state_ref(2)
        ),
        Err(StoreError::Conflict { .. })
    ));
    assert_eq!(
        connection
            .query_row(
                "SELECT status FROM approvals WHERE approval_id='approval-1'",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        "PENDING"
    );
}

#[test]
fn agent_cannot_resolve_an_owner_approval() {
    let mut connection = connection();
    let mut agent = command(ApprovalDecision::Approve);
    agent.actor.principal_id = "agent-1".into();
    agent.actor.principal_kind = "AGENT".into();
    assert!(matches!(
        resolve_transaction(
            &mut connection,
            agent,
            next_record("APPROVED"),
            state_ref(2),
        ),
        Err(StoreError::Invalid(_))
    ));
    assert_eq!(
        connection
            .query_row(
                "SELECT status FROM approvals WHERE approval_id='approval-1'",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        "PENDING"
    );
}

#[test]
fn approval_requires_the_assurance_level_pinned_on_the_request() {
    let mut connection = connection();
    let mut insufficient = command(ApprovalDecision::Approve);
    insufficient.actor.assurance_level = "APPROVE_SAFE".into();
    assert!(matches!(
        resolve_transaction(
            &mut connection,
            insufficient,
            next_record("APPROVED"),
            state_ref(2),
        ),
        Err(StoreError::Invalid(_))
    ));
    assert_eq!(
        connection
            .query_row(
                "SELECT status FROM approvals WHERE approval_id='approval-1'",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        "PENDING"
    );
}

#[test]
fn approval_idempotency_key_cannot_replay_a_different_decision() {
    let mut connection = connection();
    resolve_transaction(
        &mut connection,
        command(ApprovalDecision::Approve),
        next_record("APPROVED"),
        state_ref(2),
    )
    .unwrap();
    assert!(matches!(
        resolve_transaction(
            &mut connection,
            command(ApprovalDecision::Deny),
            next_record("DENIED"),
            state_ref(2),
        ),
        Err(StoreError::IdempotencyConflict)
    ));
}
