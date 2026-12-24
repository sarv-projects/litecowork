/// Version thirty-eight allows connector READ Invocations to DISPATCH without Effect.
fn migrate_connector_read_invocation_dispatch(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V38_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV38Migration)?;
    record_migration(&transaction, 38, V38_MIGRATION_NAME, SQLITE_V38_DDL)?;
    transaction
        .pragma_update(None, "user_version", V38_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(())
}

/// Version thirty-nine adds immutable retrieval_receipts and context_attachments.
fn migrate_context_attachments_and_retrieval_receipts(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V39_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV39Migration)?;
    record_migration(&transaction, 39, V39_MIGRATION_NAME, SQLITE_V39_DDL)?;
    transaction
        .pragma_update(None, "user_version", V39_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version forty adds Artifact Conversation origin columns and immutable export receipts.
fn migrate_artifact_conversation_origin_and_export_receipts(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V40_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV40Migration)?;
    record_migration(&transaction, 40, V40_MIGRATION_NAME, SQLITE_V40_DDL)?;
    transaction
        .pragma_update(None, "user_version", V40_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version forty-one adds authoritative pending plan proposals (P0-06).
fn migrate_pending_plan_proposals(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V41_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV41Migration)?;
    record_migration(&transaction, 41, V41_MIGRATION_NAME, SQLITE_V41_DDL)?;
    transaction
        .pragma_update(None, "user_version", V41_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version forty-two admits VERIFIED Evidence only through a bound RUNNING
/// VerificationRun (replaces the v9 blanket admission block).
fn migrate_verifier_evidence_admission(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V42_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV42Migration)?;
    record_migration(&transaction, 42, V42_MIGRATION_NAME, SQLITE_V42_DDL)?;
    transaction
        .pragma_update(None, "user_version", V42_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version thirty-two adds Conversation control events and owner side notes.
fn migrate_conversation_coedit(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V32_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV32Migration)?;
    record_migration(&transaction, 32, V32_MIGRATION_NAME, SQLITE_V32_DDL)?;
    transaction
        .pragma_update(None, "user_version", V32_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version thirty-three binds newly reserved Task sessions to their scoped Environment.
fn migrate_task_session_environment_binding(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V33_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV33Migration)?;
    record_migration(&transaction, 33, V33_MIGRATION_NAME, SQLITE_V33_DDL)?;
    transaction
        .pragma_update(None, "user_version", V33_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version thirty-four expands and constrains the immutable TaskSpec policy snapshot.
/// Existing non-null v28 values are reconstructed only from their pinned source rows.
fn migrate_resolved_task_delegation_policy_snapshot(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let legacy: Vec<(
        String,
        String,
        i64,
        String,
        Option<String>,
        Option<String>,
        Option<i64>,
    )> = {
        let mut statement = transaction
            .prepare(
                "SELECT s.task_id, s.workspace_id, s.revision, s.created_at,
                        s.delegation_policy_snapshot_json, t.origin_coworker_id,
                        t.origin_coworker_revision
                 FROM task_spec_revisions s
                 JOIN tasks t ON t.task_id = s.task_id AND t.workspace_id = s.workspace_id
                 WHERE s.delegation_policy_snapshot_json IS NOT NULL
                 ORDER BY s.workspace_id, s.task_id, s.revision",
            )
            .map_err(map_database_error)?;
        statement
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            })
            .map_err(map_database_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_database_error)?
    };
    for (task_id, workspace_id, revision, created_at, old_json, coworker_id, coworker_revision) in
        legacy
    {
        let old_json = old_json.ok_or_else(|| {
            StoreError::CorruptSchema(
                "non-null TaskSpec delegation snapshot disappeared during migration".to_owned(),
            )
        })?;
        let old: Value = serde_json::from_str(&old_json).map_err(|error| {
            StoreError::CorruptSchema(format!("legacy delegation snapshot is invalid: {error}"))
        })?;
        let settings_revision = old
            .get("workspace_settings_revision")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                StoreError::CorruptSchema(
                    "legacy delegation snapshot has no pinned Workspace revision".to_owned(),
                )
            })?;
        let snapshot = resolve_task_delegation_policy_snapshot(
            &transaction,
            &workspace_id,
            coworker_id.as_deref(),
            coworker_revision
                .map(|value| from_sql_i64(value, "Coworker revision"))
                .transpose()?,
            &created_at,
            Some(settings_revision),
            false,
        )
        .map_err(|error| {
            StoreError::CorruptSchema(format!(
                "cannot reconstruct Task {task_id} revision {revision} delegation snapshot: {error}"
            ))
        })?;
        let encoded = String::from_utf8(canonical_json(&snapshot)?)
            .map_err(|error| StoreError::CorruptSchema(error.to_string()))?;
        let changed = transaction
            .execute(
                "UPDATE task_spec_revisions SET delegation_policy_snapshot_json = ?1
                 WHERE task_id = ?2 AND workspace_id = ?3 AND revision = ?4
                   AND delegation_policy_snapshot_json = ?5",
                params![encoded, task_id, workspace_id, revision, old_json],
            )
            .map_err(map_database_error)?;
        if changed != 1 {
            return Err(StoreError::CorruptSchema(
                "TaskSpec snapshot changed during migration".to_owned(),
            ));
        }
    }
    transaction
        .execute_batch(SQLITE_V34_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV34Migration)?;
    record_migration(&transaction, 34, V34_MIGRATION_NAME, SQLITE_V34_DDL)?;
    transaction
        .pragma_update(None, "user_version", V34_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version thirty-five persists redacted auth observations under exact
/// AgentProfile/Runtime/incarnation/module/version/method scope.
fn migrate_agent_auth_observations(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V35_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV35Migration)?;
    record_migration(&transaction, 35, V35_MIGRATION_NAME, SQLITE_V35_DDL)?;
    transaction
        .pragma_update(None, "user_version", V35_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version thirty-six stores Runtime-local credential submission replay receipts.
fn migrate_agent_credential_submission_receipts(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V36_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV36Migration)?;
    record_migration(&transaction, 36, V36_MIGRATION_NAME, SQLITE_V36_DDL)?;
    transaction
        .pragma_update(None, "user_version", V36_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version thirty-seven rebuilds connections for REVOKED/remote_revocation and
/// adds private auth_attempts for staged SecretRef cleanup.
fn migrate_connection_auth_attempts(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let foreign_keys: i64 = connection
        .pragma_query_value(None, "foreign_keys", |row| row.get(0))
        .map_err(map_database_error)?;
    if foreign_keys != 1 {
        return Err(StoreError::CorruptSchema(
            "foreign key enforcement must be enabled before connection migration".to_owned(),
        ));
    }
    let legacy_alter_table: i64 = connection
        .pragma_query_value(None, "legacy_alter_table", |row| row.get(0))
        .map_err(map_database_error)?;

    connection
        .pragma_update(None, "foreign_keys", false)
        .map_err(map_database_error)?;
    if let Err(error) = connection.pragma_update(None, "legacy_alter_table", true) {
        let _ = connection.pragma_update(None, "foreign_keys", true);
        return Err(map_database_error(error));
    }
    let migration_result = (|| {
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_database_error)?;
        transaction
            .execute_batch(SQLITE_V37_DDL)
            .map_err(map_database_error)?;
        fail_if(failpoint, Failpoint::DuringV37Migration)?;
        record_migration(&transaction, 37, V37_MIGRATION_NAME, SQLITE_V37_DDL)?;
        transaction
            .pragma_update(None, "user_version", V37_SCHEMA_VERSION)
            .map_err(map_database_error)?;
        validate_schema(&transaction)?;
        transaction.commit().map_err(map_database_error)
    })();

    let restore_result = (|| {
        connection
            .pragma_update(None, "legacy_alter_table", legacy_alter_table != 0)
            .map_err(map_database_error)?;
        connection
            .pragma_update(None, "foreign_keys", true)
            .map_err(map_database_error)?;
        let restored: i64 = connection
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .map_err(map_database_error)?;
        if restored != 1 {
            return Err(StoreError::CorruptSchema(
                "foreign key enforcement was not restored after connection migration".to_owned(),
            ));
        }
        Ok(())
    })();

    match (migration_result, restore_result) {
        (Ok(()), Ok(())) => validate_schema(connection),
        (Err(error), Ok(())) => Err(error),
        (Ok(()), Err(error)) => Err(error),
        (Err(migration), Err(restore)) => Err(StoreError::CorruptSchema(format!(
            "connection migration failed ({migration}); restoring foreign-key enforcement failed ({restore})"
        ))),
    }
}

/// Version thirty-one adds the Conversation history lifecycle state side table.
fn migrate_conversation_history_state(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V31_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV31Migration)?;
    record_migration(&transaction, 31, V31_MIGRATION_NAME, SQLITE_V31_DDL)?;
    transaction
        .pragma_update(None, "user_version", V31_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version twenty-eight adds Workspace-scoped delegation settings revisions and the
/// immutable per-TaskSpec delegation policy snapshot.
fn migrate_workspace_delegation_settings(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V28_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV28Migration)?;
    record_migration(&transaction, 28, V28_MIGRATION_NAME, SQLITE_V28_DDL)?;
    transaction
        .pragma_update(None, "user_version", V28_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version twenty-nine adds Conversation single-flight admission, the durable
/// dispatch outbox, final-response commit identity and per-turn usage records.
fn migrate_conversation_durable_turn(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V29_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV29Migration)?;
    record_migration(&transaction, 29, V29_MIGRATION_NAME, SQLITE_V29_DDL)?;
    transaction
        .pragma_update(None, "user_version", V29_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version thirty adds REPORTED Conversation turn activity observation records.
fn migrate_conversation_turn_activity(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V30_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV30Migration)?;
    record_migration(&transaction, 30, V30_MIGRATION_NAME, SQLITE_V30_DDL)?;
    transaction
        .pragma_update(None, "user_version", V30_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version twenty-seven adds the Automation test-run reservation and the
/// nullable Task provenance that distinguishes a test Task from an occurrence
/// Task. The table and column are additive; no existing Task is rewritten.
fn migrate_automation_test_runs(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V27_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV27Migration)?;
    record_migration(&transaction, 27, V27_MIGRATION_NAME, SQLITE_V27_DDL)?;
    transaction
        .pragma_update(None, "user_version", V27_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version twenty-six opens Invocation creation to the combined Trust, ApprovalUse,
/// Invocation and Effect admission writer. The version fifteen blanket creation block
/// is dropped and the transition guard learns the CREATED to DISPATCHED step. Scope,
/// grant, activation and live session authority stay enforced by the version one
/// boundary triggers, and a dispatch is revalidated against live authority.
fn migrate_invocation_dispatch_admission(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V26_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV26Migration)?;
    record_migration(&transaction, 26, V26_MIGRATION_NAME, SQLITE_V26_DDL)?;
    transaction
        .pragma_update(None, "user_version", V26_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version twelve adds the optional immutable RichPresentation enhancement. Semantic
/// ConversationMessages remain independently readable if their presentation blob is
/// unavailable.
fn migrate_rich_presentation(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V12_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringMigration)?;
    record_migration(&transaction, 12, V12_MIGRATION_NAME, SQLITE_V12_DDL)?;
    fail_if(failpoint, Failpoint::DuringV12Migration)?;
    transaction
        .pragma_update(None, "user_version", V12_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(())
}

/// Version thirteen makes Environment sharing and principal/Coworker ownership fields
/// immutable at the database boundary, including direct SQL writers.
fn migrate_environment_identity_guard(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V13_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV13Migration)?;
    record_migration(&transaction, 13, V13_MIGRATION_NAME, SQLITE_V13_DDL)?;
    transaction
        .pragma_update(None, "user_version", V13_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version fourteen persists typed Trust decision provenance on append-only AuditRecords.
fn migrate_trust_policy_audit_provenance(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V14_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV14Migration)?;
    record_migration(&transaction, 14, V14_MIGRATION_NAME, SQLITE_V14_DDL)?;
    transaction
        .pragma_update(None, "user_version", V14_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version fifteen installs the Invocation transition guard while deliberately
/// rejecting every transition into DISPATCHED. A future combined admission migration
/// must replace this closed guard only when it can commit Trust, Effect and ApprovalUse
/// state atomically.
fn migrate_invocation_transition_guards(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V15_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV15Migration)?;
    record_migration(&transaction, 15, V15_MIGRATION_NAME, SQLITE_V15_DDL)?;
    transaction
        .pragma_update(None, "user_version", V15_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version sixteen creates the planned Agent Registry/control projections.
fn migrate_agent_registry(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V16_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV16Migration)?;
    record_migration(&transaction, 16, V16_MIGRATION_NAME, SQLITE_V16_DDL)?;
    transaction
        .pragma_update(None, "user_version", V16_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version seventeen tracks exact local Resource content objects across publication and
/// immutable-revision commits, allowing only unreferenced registered objects to be swept.
fn migrate_resource_content_blob_registry(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let incomplete_metadata: bool = transaction
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM resources resource
               JOIN resource_revisions revision ON revision.resource_id = resource.resource_id
               WHERE EXISTS (
                 SELECT 1 FROM resource_locations location
                 WHERE location.resource_id = resource.resource_id
                   AND location.provider_ref = 'litecowork.encrypted_blob'
                   AND location.runtime_id IS NULL
                   AND location.environment_id IS NULL
                   AND location.connection_id IS NULL
               )
                 AND (revision.content_digest IS NULL OR revision.size_bytes IS NULL
                      OR length(COALESCE(revision.media_type, 'application/octet-stream')) = 0)
             )",
            [],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if incomplete_metadata {
        return Err(StoreError::CorruptSchema(
            "managed Resource revision is missing exact blob metadata".to_owned(),
        ));
    }
    let inconsistent_metadata: bool = transaction
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM (
                 SELECT resource.workspace_id, revision.content_digest,
                        MIN(revision.size_bytes) AS min_size,
                        MAX(revision.size_bytes) AS max_size,
                        MIN(COALESCE(revision.media_type, 'application/octet-stream')) AS min_media_type,
                        MAX(COALESCE(revision.media_type, 'application/octet-stream')) AS max_media_type
                 FROM resources resource
                 JOIN resource_revisions revision ON revision.resource_id = resource.resource_id
                 WHERE EXISTS (
                   SELECT 1 FROM resource_locations location
                   WHERE location.resource_id = resource.resource_id
                     AND location.provider_ref = 'litecowork.encrypted_blob'
                     AND location.runtime_id IS NULL
                     AND location.environment_id IS NULL
                     AND location.connection_id IS NULL
                 )
                 GROUP BY resource.workspace_id, revision.content_digest
               ) grouped
               WHERE grouped.min_size <> grouped.max_size
                  OR grouped.min_media_type <> grouped.max_media_type
             )",
            [],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if inconsistent_metadata {
        return Err(StoreError::CorruptSchema(
            "Resource digest is recorded with inconsistent content metadata".to_owned(),
        ));
    }
    transaction
        .execute_batch(SQLITE_V17_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV17Migration)?;
    record_migration(&transaction, 17, V17_MIGRATION_NAME, SQLITE_V17_DDL)?;
    transaction
        .pragma_update(None, "user_version", V17_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version eighteen registers accepted and in-flight upload chunks, then extends the
/// immutable ContextDocument purge target and receipt contract to cover those objects.
fn migrate_resource_upload_chunk_purge_registry(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let inconsistent_sizes: bool = transaction
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM (
                 SELECT workspace_id, digest, MIN(size_bytes) AS min_size,
                        MAX(size_bytes) AS max_size
                 FROM (
                   SELECT session.workspace_id, chunk.temporary_blob_ref AS digest,
                          chunk.end_offset_exclusive - chunk.start_offset AS size_bytes
                   FROM resource_upload_chunks chunk
                   JOIN resource_upload_sessions session ON session.upload_id = chunk.upload_id
                   UNION ALL
                   SELECT workspace_id, digest, size_bytes
                   FROM resource_upload_blob_reservations
                   UNION ALL
                   SELECT workspace_id, digest, size_bytes
                   FROM resource_upload_blob_gc_fences
                 ) objects
                 GROUP BY workspace_id, digest
               ) grouped
               WHERE grouped.min_size <> grouped.max_size
                  OR grouped.min_size NOT BETWEEN 1 AND 4194304
             )",
            [],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    let inconsistent_chunk_digests: bool = transaction
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM resource_upload_chunks chunk
               WHERE chunk.sha256 <> chunk.temporary_blob_ref
                  OR chunk.end_offset_exclusive - chunk.start_offset NOT BETWEEN 1 AND 4194304
             )",
            [],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    let fenced_live_chunk: bool = transaction
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM resource_upload_blob_gc_fences fence
               JOIN resource_upload_chunks chunk
                 ON chunk.temporary_blob_ref = fence.digest
               JOIN resource_upload_sessions session ON session.upload_id = chunk.upload_id
               WHERE fence.workspace_id = session.workspace_id
                 AND session.state IN ('OPEN', 'CONTENT_RECEIVED')
             )",
            [],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    let inconsistent_reservation_owner: bool = transaction
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM resource_upload_blob_reservations reservation
               LEFT JOIN resource_upload_sessions session
                 ON session.upload_id = reservation.upload_id
               WHERE session.upload_id IS NULL
                  OR session.workspace_id <> reservation.workspace_id
             )",
            [],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    let deleting_reservation_without_fence: bool = transaction
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM resource_upload_blob_reservations reservation
               WHERE reservation.state = 'DELETING'
                 AND NOT EXISTS (
                   SELECT 1 FROM resource_upload_blob_gc_fences fence
                   WHERE fence.workspace_id = reservation.workspace_id
                     AND fence.digest = reservation.digest
                     AND fence.size_bytes = reservation.size_bytes
                 )
             )",
            [],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if inconsistent_sizes
        || inconsistent_chunk_digests
        || fenced_live_chunk
        || inconsistent_reservation_owner
        || deleting_reservation_without_fence
    {
        return Err(StoreError::CorruptSchema(
            "ResourceUpload chunk registry backfill found inconsistent object ownership, metadata, or deletion state".to_owned(),
        ));
    }
    transaction
        .execute_batch(SQLITE_V18_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV18Migration)?;
    record_migration(&transaction, 18, V18_MIGRATION_NAME, SQLITE_V18_DDL)?;
    transaction
        .pragma_update(None, "user_version", V18_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version nineteen registers encrypted ResourceIndex snapshots after the Agent Registry,
/// Resource content, and upload-purge schemas have been applied. The backfill is atomic with
/// the migration receipt so a restart either observes the full registry or none of it.
fn migrate_resource_index_blob_registry(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let inconsistent_sizes: bool = transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM resource_text_indexes GROUP BY workspace_id, extracted_blob_digest HAVING MIN(extracted_size_bytes) <> MAX(extracted_size_bytes))",
            [],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if inconsistent_sizes {
        return Err(StoreError::CorruptSchema(
            "ResourceIndex digest is recorded with inconsistent snapshot sizes".to_owned(),
        ));
    }
    transaction
        .execute_batch(SQLITE_V19_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV19Migration)?;
    record_migration(&transaction, 19, V19_MIGRATION_NAME, SQLITE_V19_DDL)?;
    transaction
        .pragma_update(None, "user_version", V19_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version twenty adds immutable, versioned VerificationRun outcomes and typed failure codes.
fn migrate_verification_run_lifecycle(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V20_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV20Migration)?;
    record_migration(&transaction, 20, V20_MIGRATION_NAME, SQLITE_V20_DDL)?;
    transaction
        .pragma_update(None, "user_version", V20_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version twenty-one stores fenced local observations beneath selected WorkspaceRoots.
fn migrate_workspace_root_observations(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V21_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV21Migration)?;
    record_migration(&transaction, 21, V21_MIGRATION_NAME, SQLITE_V21_DDL)?;
    transaction
        .pragma_update(None, "user_version", V21_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

fn migrate_verification_run_evidence_binding(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V22_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV22Migration)?;
    record_migration(&transaction, 22, V22_MIGRATION_NAME, SQLITE_V22_DDL)?;
    transaction
        .pragma_update(None, "user_version", V22_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version twenty-three promotes scanned FILE locations into an explicit WorkspaceRoot
/// membership relation and a bounded, restart-safe revoke cleanup cursor.
fn migrate_workspace_root_file_membership(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V23_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV23Migration)?;
    record_migration(&transaction, 23, V23_MIGRATION_NAME, SQLITE_V23_DDL)?;
    transaction
        .pragma_update(None, "user_version", V23_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version twenty-four stores immutable bounded ResultEnvelopes as child-result
/// aggregates, committed atomically with their publication event.
fn migrate_delegation_results(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V24_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV24Migration)?;
    record_migration(&transaction, 24, V24_MIGRATION_NAME, SQLITE_V24_DDL)?;
    transaction
        .pragma_update(None, "user_version", V24_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version twenty-five makes ResourceEdge provenance append-only. Edges remain present
/// when an owning Resource is revoked or otherwise made unavailable.
fn migrate_resource_edges(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V25_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV25Migration)?;
    record_migration(&transaction, 25, V25_MIGRATION_NAME, SQLITE_V25_DDL)?;
    transaction
        .pragma_update(None, "user_version", V25_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version four removes the legacy Runtime→Workspace ownership column and rebuilds
/// dependent tables. SQLite only permits changing `foreign_keys` outside a transaction,
/// so enforcement is disabled before the immediate migration transaction and restored
/// on every exit path. `foreign_key_check` runs inside the transaction before commit.
fn migrate_installation_scoped_runtimes(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let foreign_keys: i64 = connection
        .pragma_query_value(None, "foreign_keys", |row| row.get(0))
        .map_err(map_database_error)?;
    if foreign_keys != 1 {
        return Err(StoreError::CorruptSchema(
            "foreign key enforcement must be enabled before Runtime migration".to_owned(),
        ));
    }
    let legacy_alter_table: i64 = connection
        .pragma_query_value(None, "legacy_alter_table", |row| row.get(0))
        .map_err(map_database_error)?;

    connection
        .pragma_update(None, "foreign_keys", false)
        .map_err(map_database_error)?;
    if let Err(error) = connection.pragma_update(None, "legacy_alter_table", true) {
        let _ = connection.pragma_update(None, "foreign_keys", true);
        return Err(map_database_error(error));
    }
    let migration_result = (|| {
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_database_error)?;
        // Recheck under the migration write lock so an assignment cannot acquire
        // unrecorded continuity state between preflight and the v4 table rebuild.
        validate_legacy_channel_host_provenance(&transaction)?;
        transaction
            .execute_batch(SQLITE_V4_DDL)
            .map_err(map_database_error)?;
        validate_runtime_workspace_data(&transaction)?;
        fail_if(failpoint, Failpoint::DuringV4Migration)?;
        record_migration(&transaction, 4, V4_MIGRATION_NAME, SQLITE_V4_DDL)?;
        transaction
            .pragma_update(None, "user_version", V4_SCHEMA_VERSION)
            .map_err(map_database_error)?;
        validate_schema(&transaction)?;
        transaction.commit().map_err(map_database_error)
    })();

    let restore_result = (|| {
        connection
            .pragma_update(None, "legacy_alter_table", legacy_alter_table != 0)
            .map_err(map_database_error)?;
        connection
            .pragma_update(None, "foreign_keys", true)
            .map_err(map_database_error)?;
        let restored: i64 = connection
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .map_err(map_database_error)?;
        if restored != 1 {
            return Err(StoreError::CorruptSchema(
                "foreign key enforcement was not restored after Runtime migration".to_owned(),
            ));
        }
        Ok(())
    })();

    match (migration_result, restore_result) {
        (Ok(()), Ok(())) => validate_schema(connection),
        (Err(error), Ok(())) => Err(error),
        (Ok(()), Err(error)) => Err(error),
        (Err(migration), Err(restore)) => Err(StoreError::CorruptSchema(format!(
            "Runtime migration failed ({migration}); restoring foreign-key enforcement failed ({restore})"
        ))),
    }
}

fn migrate_plan_integrity(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V5_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV5Migration)?;
    record_migration(&transaction, 5, V5_MIGRATION_NAME, SQLITE_V5_DDL)?;
    transaction
        .pragma_update(None, "user_version", V5_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)
}

/// Version six extends location availability without changing existing records. Both
/// `legacy_alter_table` and FK enforcement are controlled outside the write transaction
/// so immutable dependent triggers keep their original table-name bindings.
fn migrate_resource_location_unavailable(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let foreign_keys: i64 = connection
        .pragma_query_value(None, "foreign_keys", |row| row.get(0))
        .map_err(map_database_error)?;
    if foreign_keys != 1 {
        return Err(StoreError::CorruptSchema(
            "foreign key enforcement must be enabled before ResourceLocation migration".to_owned(),
        ));
    }
    let legacy_alter_table: i64 = connection
        .pragma_query_value(None, "legacy_alter_table", |row| row.get(0))
        .map_err(map_database_error)?;
    connection
        .pragma_update(None, "foreign_keys", false)
        .map_err(map_database_error)?;
    if let Err(error) = connection.pragma_update(None, "legacy_alter_table", true) {
        let _ = connection.pragma_update(None, "foreign_keys", true);
        return Err(map_database_error(error));
    }
    let migration_result = (|| {
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_database_error)?;
        transaction
            .execute_batch(SQLITE_V6_DDL)
            .map_err(map_database_error)?;
        fail_if(failpoint, Failpoint::DuringV6Migration)?;
        record_migration(&transaction, 6, V6_MIGRATION_NAME, SQLITE_V6_DDL)?;
        transaction
            .pragma_update(None, "user_version", V6_SCHEMA_VERSION)
            .map_err(map_database_error)?;
        validate_schema(&transaction)?;
        transaction.commit().map_err(map_database_error)
    })();
    let restore_result = (|| {
        connection
            .pragma_update(None, "legacy_alter_table", legacy_alter_table != 0)
            .map_err(map_database_error)?;
        connection
            .pragma_update(None, "foreign_keys", true)
            .map_err(map_database_error)?;
        let restored: i64 = connection
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .map_err(map_database_error)?;
        if restored != 1 {
            return Err(StoreError::CorruptSchema(
                "foreign key enforcement was not restored after ResourceLocation migration"
                    .to_owned(),
            ));
        }
        Ok(())
    })();
    match (migration_result, restore_result) {
        (Ok(()), Ok(())) => validate_schema(connection),
        (Err(error), Ok(())) => Err(error),
        (Ok(()), Err(error)) => Err(error),
        (Err(migration), Err(restore)) => Err(StoreError::CorruptSchema(format!(
            "ResourceLocation migration failed ({migration}); restoring foreign-key enforcement failed ({restore})"
        ))),
    }
}

/// Version seven adds an encrypted, revision-scoped lexical Resource projection. The
/// projection starts empty and is rebuilt only from currently authorized source bytes.
fn migrate_encrypted_resource_text_index(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V7_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV7Migration)?;
    record_migration(&transaction, 7, V7_MIGRATION_NAME, SQLITE_V7_DDL)?;
    transaction
        .pragma_update(None, "user_version", V7_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version eight prevents direct SQL callers from rewriting or deleting a Routine
/// revision and enforces the head's append-only/archive transition contract.
fn migrate_immutable_routine_revisions(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V8_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV8Migration)?;
    record_migration(&transaction, 8, V8_MIGRATION_NAME, SQLITE_V8_DDL)?;
    transaction
        .pragma_update(None, "user_version", V8_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version nine makes the already documented Effect lifecycle and append-only Evidence
/// contract resistant to direct SQL updates/deletes.
fn migrate_effect_evidence_guards(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    preflight_effect_evidence_v9(&transaction)?;
    transaction
        .execute_batch(SQLITE_V9_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV9Migration)?;
    record_migration(&transaction, 9, V9_MIGRATION_NAME, SQLITE_V9_DDL)?;
    transaction
        .pragma_update(None, "user_version", V9_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version ten adds append-only Goal links to exact same-Workspace Artifact versions.
fn migrate_goal_artifact_links(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V10_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV10Migration)?;
    record_migration(&transaction, 10, V10_MIGRATION_NAME, SQLITE_V10_DDL)?;
    transaction
        .pragma_update(None, "user_version", V10_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

/// Version eleven gives each AutomationOccurrence an aggregate revision independent
/// of its claim_epoch fencing counter.
fn migrate_automation_occurrence_revision(
    connection: &mut Connection,
    failpoint: Option<Failpoint>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    transaction
        .execute_batch(SQLITE_V11_DDL)
        .map_err(map_database_error)?;
    fail_if(failpoint, Failpoint::DuringV11Migration)?;
    record_migration(&transaction, 11, V11_MIGRATION_NAME, SQLITE_V11_DDL)?;
    transaction
        .pragma_update(None, "user_version", V11_SCHEMA_VERSION)
        .map_err(map_database_error)?;
    validate_schema(&transaction)?;
    transaction.commit().map_err(map_database_error)?;
    validate_schema(connection)
}

