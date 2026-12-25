/// Migration nine cannot prove that rows written before these triggers were append-only
/// or that higher-assurance Evidence came from an authenticated producer. Refuse a
/// populated legacy Effect/Evidence history instead of blessing unverifiable provenance.
fn preflight_effect_evidence_v9(connection: &Connection) -> Result<(), StoreError> {
    let existing: i64 = connection
        .query_row(
            "SELECT (SELECT COUNT(*) FROM effects) + (SELECT COUNT(*) FROM evidence)",
            [],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if existing != 0 {
        return Err(StoreError::Integrity(
            "schema v9 Effect/Evidence migration requires an empty Effect/Evidence history; existing rows lack enforceable producer and append-only provenance".to_owned(),
        ));
    }
    Ok(())
}

/// The legacy schema records continuity state but not its owner decision or replay proof.
/// Do not manufacture provenance while migrating a previously reassigned host.
fn validate_legacy_channel_host_provenance(connection: &Connection) -> Result<(), StoreError> {
    let requires_repair: i64 = connection
        .query_row(
            "SELECT EXISTS (
               SELECT 1 FROM channel_host_assignments
               WHERE ingress_continuity = 'GAP_ACCEPTED' OR host_epoch > 1
             ) OR EXISTS (
               SELECT 1 FROM channel_host_assignments a
               WHERE NOT EXISTS (
                 SELECT 1 FROM channel_host_lease_records l
                 WHERE l.channel_binding_id = a.channel_binding_id
                   AND l.workspace_id = a.workspace_id AND l.runtime_id = a.runtime_id
                   AND l.host_epoch = a.host_epoch
               )
             ) OR EXISTS (
               SELECT 1 FROM channel_host_assignments a
               JOIN channel_host_lease_records l ON l.channel_binding_id = a.channel_binding_id
               WHERE l.workspace_id <> a.workspace_id OR l.runtime_id <> a.runtime_id
                 OR l.host_epoch <> a.host_epoch
             ) OR EXISTS (
               SELECT 1 FROM channel_host_assignments a
               JOIN channel_host_lease_records l ON l.channel_binding_id = a.channel_binding_id
                 AND l.workspace_id = a.workspace_id AND l.runtime_id = a.runtime_id
                 AND l.host_epoch = a.host_epoch
               WHERE a.status = 'ACTIVE'
                 AND (julianday(l.lease_expires_at) IS NULL
                   OR julianday(l.lease_expires_at) <= julianday('now'))
             )",
            [],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if requires_repair != 0 {
        return Err(StoreError::CorruptSchema(
            "legacy ChannelHost assignments lack verifiable continuity or a live matching lease; repair before Runtime migration"
                .to_owned(),
        ));
    }
    Ok(())
}

/// The v4 table rebuild replaces composite foreign keys with role-aware admission
/// guards. Those guards do not inspect rows copied during migration, so validate their
/// existing scope relationships explicitly before the migration can commit.
fn validate_runtime_workspace_data(connection: &Connection) -> Result<(), StoreError> {
    let invalid: i64 = connection
        .query_row(
            "WITH invalid_runtime_scope AS (
               SELECT 1 FROM environments e
               WHERE NOT EXISTS (
                 SELECT 1 FROM runtime_workspace_bindings b
                 WHERE b.runtime_id = e.runtime_id AND b.workspace_id = e.owner_workspace_id
                   AND EXISTS (SELECT 1 FROM json_each(b.roles_json) r WHERE r.value = 'EXECUTOR')
                   AND (e.status IN ('FAILED', 'DESTROYED') OR b.status = 'ACTIVE')
               )
               UNION ALL
               SELECT 1 FROM channel_host_assignments a
               WHERE NOT EXISTS (
                 SELECT 1 FROM runtime_workspace_bindings b
                 WHERE b.runtime_id = a.runtime_id AND b.workspace_id = a.workspace_id
                   AND EXISTS (SELECT 1 FROM json_each(b.roles_json) r WHERE r.value = 'CHANNEL_HOST')
                   AND (b.status = 'ACTIVE' OR (
                     a.status <> 'ACTIVE' AND NOT EXISTS (
                       SELECT 1 FROM channel_host_lease_records l
                       WHERE l.channel_binding_id = a.channel_binding_id
                         AND l.workspace_id = a.workspace_id AND l.runtime_id = a.runtime_id
                         AND l.host_epoch = a.host_epoch
                         AND (julianday(l.lease_expires_at) > julianday('now')
                           OR julianday(l.lease_expires_at) IS NULL)
                     )
                   ))
               )
               UNION ALL
               SELECT 1 FROM automation_occurrences o
               WHERE NOT EXISTS (
                 SELECT 1 FROM runtime_workspace_bindings b
                 WHERE b.runtime_id = o.trigger_host_runtime_id AND b.workspace_id = o.workspace_id
                   AND EXISTS (SELECT 1 FROM json_each(b.roles_json) r WHERE r.value = 'TRIGGER_HOST')
                   AND (o.status IN ('COMPLETED', 'SKIPPED', 'FAILED') OR b.status = 'ACTIVE')
               )
               UNION ALL
               SELECT 1 FROM automation_cursors c
               JOIN automations a ON a.automation_id = c.automation_id AND a.workspace_id = c.workspace_id
               WHERE a.status = 'ENABLED' AND NOT EXISTS (
                 SELECT 1 FROM runtime_workspace_bindings b
                 WHERE b.runtime_id = c.trigger_host_runtime_id AND b.workspace_id = c.workspace_id
                   AND b.status = 'ACTIVE'
                   AND EXISTS (SELECT 1 FROM json_each(b.roles_json) r WHERE r.value = 'TRIGGER_HOST')
               )
               UNION ALL
               SELECT 1 FROM automation_occurrences o
               LEFT JOIN tasks t ON t.task_id = o.task_id
               WHERE o.task_id IS NOT NULL AND (
                 t.task_id IS NULL OR t.workspace_id IS NOT o.workspace_id
                 OR t.automation_id IS NOT o.automation_id
                   OR t.automation_occurrence_id IS NOT o.occurrence_id
               )
               UNION ALL
               SELECT 1 FROM channel_host_lease_records l
               WHERE l.control_version < 1 OR julianday(l.lease_expires_at) IS NULL
               UNION ALL
               SELECT 1 FROM automation_occurrences o
               WHERE o.claim_epoch < 0
                 OR (o.claim_expires_at IS NOT NULL AND julianday(o.claim_expires_at) IS NULL)
                 OR (o.status = 'PENDING' AND NOT (
                   (o.claim_epoch = 0 AND o.claim_expires_at IS NULL AND o.task_id IS NULL)
                   OR (o.claim_epoch >= 1 AND o.claim_expires_at IS NOT NULL
                     AND julianday(o.claim_expires_at) <= julianday('now') AND o.task_id IS NULL)
                 ))
                 OR (o.status = 'CLAIMED' AND (
                   o.claim_epoch < 1 OR o.claim_expires_at IS NULL OR o.task_id IS NOT NULL
                 ))
                 OR (o.status IN ('STARTED', 'WAITING_DEPENDENCY', 'COMPLETED', 'FAILED')
                   AND (o.claim_epoch < 1 OR o.claim_expires_at IS NULL OR o.task_id IS NULL))
                 OR (o.status = 'SKIPPED' AND NOT (
                   (o.claim_epoch = 0 AND o.claim_expires_at IS NULL AND o.task_id IS NULL)
                   OR (o.claim_epoch >= 1 AND o.claim_expires_at IS NOT NULL AND o.task_id IS NOT NULL)
                 ))
               UNION ALL
               SELECT 1 FROM tasks t
               WHERE t.automation_occurrence_id IS NOT NULL AND NOT EXISTS (
                 SELECT 1 FROM automation_occurrences o
                 WHERE o.occurrence_id = t.automation_occurrence_id
                   AND o.automation_id = t.automation_id AND o.workspace_id = t.workspace_id
                   AND o.task_id = t.task_id
               )
               UNION ALL
               SELECT 1 FROM workspaces w
               WHERE w.hub_runtime_id IS NOT NULL AND NOT EXISTS (
                 SELECT 1 FROM runtime_workspace_bindings b
                 WHERE b.runtime_id = w.hub_runtime_id AND b.workspace_id = w.workspace_id
                   AND b.status = 'ACTIVE' AND b.enrollment_mode = 'MESH_PAIRING'
                   AND EXISTS (SELECT 1 FROM json_each(b.roles_json) r WHERE r.value = 'WORKSPACE_HUB')
               )
             ) SELECT EXISTS(SELECT 1 FROM invalid_runtime_scope)",
            [],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if invalid != 0 {
        return Err(StoreError::CorruptSchema(
            "Runtime/Workspace scoped rows cannot be migrated without explicit binding repair"
                .to_owned(),
        ));
    }
    Ok(())
}

fn record_migration(
    connection: &Connection,
    version: i64,
    name: &str,
    source: &str,
) -> Result<(), StoreError> {
    let fingerprint = schema_fingerprint(connection)?;
    connection
        .execute(
            "INSERT INTO schema_migrations(version, name, source_checksum, schema_fingerprint, applied_at) VALUES (?1, ?2, ?3, ?4, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))",
            params![version, name, digest(source.as_bytes()), fingerprint],
        )
        .map_err(map_database_error)?;
    Ok(())
}

fn verify_migration_record(
    connection: &Connection,
    version: i64,
    expected_name: &str,
    source: &str,
    verify_fingerprint: bool,
) -> Result<(), StoreError> {
    let (name, source_checksum, stored_fingerprint): (String, String, String) = connection
        .query_row(
            "SELECT name, source_checksum, schema_fingerprint FROM schema_migrations WHERE version = ?1",
            [version],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?
        .ok_or_else(|| StoreError::CorruptSchema("migration record is missing".to_owned()))?;
    if name != expected_name || source_checksum != digest(source.as_bytes()) {
        return Err(StoreError::CorruptSchema(
            "applied migration source checksum changed".to_owned(),
        ));
    }
    if verify_fingerprint && stored_fingerprint != schema_fingerprint(connection)? {
        return Err(StoreError::CorruptSchema(
            "database schema objects differ from the applied migration".to_owned(),
        ));
    }
    Ok(())
}

fn validate_schema(connection: &Connection) -> Result<(), StoreError> {
    let violations: Vec<String> = {
        let mut statement = connection
            .prepare("PRAGMA foreign_key_check")
            .map_err(map_database_error)?;
        let rows = statement
            .query_map([], |row| {
                let table: String = row.get(0)?;
                let rowid: Option<i64> = row.get(1)?;
                Ok(format!("{table}:{rowid:?}"))
            })
            .map_err(map_database_error)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(map_database_error)?
    };
    if !violations.is_empty() {
        return Err(StoreError::CorruptSchema(format!(
            "foreign-key violations: {}",
            violations.join(", ")
        )));
    }
    Ok(())
}

fn schema_fingerprint(connection: &Connection) -> Result<String, StoreError> {
    let mut statement = connection
        .prepare(
            "SELECT type, name, tbl_name, COALESCE(sql, '') FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name",
        )
        .map_err(map_database_error)?;
    let rows = statement
        .query_map([], |row| {
            Ok(json!({
                "type": row.get::<_, String>(0)?,
                "name": row.get::<_, String>(1)?,
                "table": row.get::<_, String>(2)?,
                "sql": row.get::<_, String>(3)?,
            }))
        })
        .map_err(map_database_error)?;
    let objects = rows
        .collect::<Result<Vec<Value>, _>>()
        .map_err(map_database_error)?;
    Ok(digest(&canonical_json(&objects)?))
}

fn validate_commit(
    workspace: &Workspace,
    event: &EventDraft,
    expected_version: Option<u64>,
) -> Result<(), StoreError> {
    validate_workspace_event_identity(workspace, event)?;
    let next_version = match expected_version {
        Some(version) => version
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("aggregate version overflow".to_owned()))?,
        None => 1,
    };
    if workspace.workspace_id != event.workspace_id || workspace.version != next_version {
        return Err(StoreError::Invalid(
            "aggregate and event identity/revision do not match".to_owned(),
        ));
    }
    if event.schema_version != 1 || !event.event_type.ends_with(".v1") {
        return Err(StoreError::Invalid(
            "unsupported domain event version".to_owned(),
        ));
    }
    Ok(())
}

fn validate_workspace_event_identity(
    workspace: &Workspace,
    event: &EventDraft,
) -> Result<(), StoreError> {
    if workspace.workspace_id != event.workspace_id
        || workspace.workspace_id != event.entity_id
        || event.entity_type != "Workspace"
        || workspace.version != event.entity_revision
    {
        return Err(StoreError::Invalid(
            "aggregate and event identity/revision do not match".to_owned(),
        ));
    }
    if event.schema_version != 1 || !event.event_type.ends_with(".v1") {
        return Err(StoreError::Invalid(
            "unsupported domain event version".to_owned(),
        ));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Failpoint {
    DuringMigration,
    DuringV4Migration,
    DuringV5Migration,
    DuringV6Migration,
    DuringV7Migration,
    DuringV8Migration,
    DuringV9Migration,
    DuringV10Migration,
    DuringV11Migration,
    DuringV12Migration,
    DuringV13Migration,
    DuringV14Migration,
    DuringV15Migration,
    DuringV16Migration,
    DuringV17Migration,
    DuringV18Migration,
    DuringV19Migration,
    DuringV20Migration,
    DuringV21Migration,
    DuringV22Migration,
    DuringV23Migration,
    DuringV24Migration,
    DuringV25Migration,
    DuringV26Migration,
    DuringV27Migration,
    DuringV28Migration,
    DuringV29Migration,
    DuringV30Migration,
    DuringV31Migration,
    DuringV32Migration,
    DuringV33Migration,
    DuringV34Migration,
    DuringV35Migration,
    DuringV36Migration,
    DuringV37Migration,
    DuringV38Migration,
    DuringV39Migration,
    DuringV40Migration,
    DuringV41Migration,
    DuringV42Migration,
    DuringV43Migration,
    DuringV44Migration,
    DuringV45Migration,
    DuringV46Migration,
    AfterAggregate,
    AfterSequence,
    AfterEvent,
    BeforeCommit,
}

include!("../lib_test_helpers.rs");
