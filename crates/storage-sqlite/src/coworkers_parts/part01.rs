fn persist_coworker(
    tx: &Transaction<'_>,
    scope: &OwnerCommandScope,
    context: &CoworkerEventContext,
    mutation: &ResponsibilityMutation,
    blob: BlobRef,
) -> Result<CommittedResponsibility, DomainError> {
    let CommittedResponsibility::Coworker(head) = &mutation.aggregate else {
        return Err(DomainError::TriggerUnsupported);
    };
    let actual = load_coworker(tx, &scope.workspace_id, &head.coworker_id)?;
    if head.workspace_id != scope.workspace_id || head.updated_at != context.recorded_at {
        return Err(DomainError::InvalidDefinition);
    }
    let expected_event = match (&actual, &mutation.append) {
        (None, Some(RevisionAppend::Coworker(revision)))
            if head.created_at == context.recorded_at && revision.revision == 1 =>
        {
            (
                "coworker.created.v1",
                json!({"coworker_id": head.coworker_id, "workspace_id": head.workspace_id, "current_revision": 1, "status": "ACTIVE", "aggregate_version": 1}),
            )
        }
        (Some((current, _)), Some(RevisionAppend::Coworker(revision)))
            if head.status == current.status
                && head.current_revision
                    == current
                        .current_revision
                        .checked_add(1)
                        .ok_or(DomainError::VersionOverflow)? =>
        {
            (
                "coworker.revised.v1",
                json!({"coworker_id": head.coworker_id, "revision": revision.revision, "revision_digest": digest(&canonical_json(revision).map_err(domain_error)?), "authored_by": revision.authored_by, "aggregate_version": head.version}),
            )
        }
        (Some((current, _)), None)
            if head.current_revision == current.current_revision
                && head.status != current.status =>
        {
            (
                "coworker.status.changed.v1",
                json!({"coworker_id": head.coworker_id, "from": current.status, "to": head.status, "aggregate_version": head.version}),
            )
        }
        _ => return Err(DomainError::InvalidDefinition),
    };
    if mutation.event.kind != expected_event.0 || mutation.event.payload != expected_event.1 {
        return Err(DomainError::InvalidDefinition);
    }
    match (mutation.expected_version, &actual) {
        (None, None)
            if head.version == 1
                && head.current_revision == 1
                && head.status == CoworkerStatus::Active =>
        {
            tx.execute("INSERT INTO coworkers(coworker_id, workspace_id, current_revision, status, created_at, updated_at, version) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)", params![head.coworker_id, head.workspace_id, sql_u64(head.current_revision, "Coworker revision")?, coworker_status(head.status), head.created_at, head.updated_at, sql_u64(head.version, "Coworker version")?]).map_err(sql_error)?;
        }
        (Some(expected), Some((current, _)))
            if current.version == expected
                && head.version == next_version(current.version, expected)? =>
        {
            if head.created_at != current.created_at || current.status == CoworkerStatus::Archived {
                return Err(DomainError::CoworkerArchived);
            }
            if current.status != head.status {
                check_coworker_transition(
                    current.status,
                    head.status,
                    &lifecycle_facts(tx, &scope.workspace_id, &head.coworker_id)?,
                )?;
            }
            if head.status == CoworkerStatus::Active && current.status == CoworkerStatus::Paused {
                validate_references(
                    tx,
                    &scope.workspace_id,
                    &actual.as_ref().ok_or(DomainError::Storage)?.1.definition,
                )?;
            }
            let changed = tx.execute("UPDATE coworkers SET current_revision = ?1, status = ?2, updated_at = ?3, version = ?4 WHERE workspace_id = ?5 AND coworker_id = ?6 AND version = ?7", params![sql_u64(head.current_revision, "Coworker revision")?, coworker_status(head.status), head.updated_at, sql_u64(head.version, "Coworker version")?, head.workspace_id, head.coworker_id, sql_u64(expected, "expected Coworker version")?]).map_err(sql_error)?;
            if changed != 1 {
                return Err(DomainError::VersionConflict);
            }
        }
        _ => return Err(DomainError::VersionConflict),
    }
    if let Some(RevisionAppend::Coworker(revision)) = &mutation.append {
        if revision.authored_by
            != (PrincipalRef {
                principal_id: scope.principal_id.clone(),
                kind: PrincipalKind::User,
            })
            || revision.created_at != context.recorded_at
        {
            return Err(DomainError::InvalidDefinition);
        }
        validate_references(tx, &scope.workspace_id, &revision.definition)?;
        let d = &revision.definition;
        let strategy_value = serde_json::to_value(d.delegation_strategy)
            .map_err(|_| DomainError::InvalidDefinition)?;
        let strategy = strategy_value
            .as_str()
            .ok_or(DomainError::InvalidDefinition)?;
        let source_value = serde_json::to_value(d.delegation_policy_source)
            .map_err(|_| DomainError::InvalidDefinition)?;
        let source = source_value
            .as_str()
            .ok_or(DomainError::InvalidDefinition)?;
        tx.execute("INSERT INTO coworker_revisions(coworker_id, revision, workspace_id, name, avatar_ref_json, role_description, default_lead_agent_binding_id, delegation_policy_source, delegation_strategy, enabled_delegation_profile_ids_json, delegation_budget_policy_json, lead_failover_policy_json, interaction_policy_json, context_policy_json, notification_policy_json, authored_by_json, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)", params![revision.coworker_id, sql_u64(revision.revision, "Coworker revision")?, scope.workspace_id, d.name, d.avatar_ref.as_ref().map(encode).transpose()?, d.role_description, d.default_lead_agent_binding_id, source, strategy, encode(&d.enabled_delegation_profile_ids)?, d.delegation_budget_policy.as_ref().map(encode).transpose()?, d.lead_failover_policy.as_ref().map(encode).transpose()?, encode(&d.interaction_policy)?, encode(&d.context_policy)?, encode(&d.notification_policy)?, encode(&revision.authored_by)?, revision.created_at]).map_err(sql_error)?;
    } else if mutation.append.is_some() {
        return Err(DomainError::TriggerUnsupported);
    }
    // Scoped readback verifies the exact head/revision referenced by the state blob.
    let persisted =
        load_coworker(tx, &scope.workspace_id, &head.coworker_id)?.ok_or(DomainError::Storage)?;
    if persisted.0 != *head {
        return Err(DomainError::Storage);
    }
    if mutation.append.as_ref().is_some_and(|append| match append {
        RevisionAppend::Coworker(revision) => *revision != persisted.1,
        _ => true,
    }) {
        return Err(DomainError::Storage);
    }
    write_event(
        tx,
        scope,
        context,
        "Coworker",
        &head.coworker_id,
        head.version,
        &mutation.event,
        blob,
    )?;
    Ok(mutation.aggregate.clone())
}

fn persist_automation(
    tx: &Transaction<'_>,
    scope: &OwnerCommandScope,
    context: &CoworkerEventContext,
    mutation: &ResponsibilityMutation,
    blob: BlobRef,
) -> Result<CommittedResponsibility, DomainError> {
    let CommittedResponsibility::Automation(head) = &mutation.aggregate else {
        return Err(DomainError::InvalidDefinition);
    };
    let actual = load_automation(tx, &scope.workspace_id, &head.automation_id)?;
    if head.workspace_id != scope.workspace_id || head.updated_at != context.recorded_at {
        return Err(DomainError::InvalidDefinition);
    }
    let expected_event = match (&actual, &mutation.append) {
        (None, Some(RevisionAppend::Automation(revision)))
            if head.created_at == context.recorded_at && revision.revision == 1 =>
        {
            (
                "automation.created.v1",
                json!({"automation_id": head.automation_id, "current_revision": 1, "status": "PAUSED", "aggregate_version": 1}),
            )
        }
        (Some((current, _)), Some(RevisionAppend::Automation(revision)))
            if head.status == current.status
                && head.current_revision
                    == current
                        .current_revision
                        .checked_add(1)
                        .ok_or(DomainError::VersionOverflow)? =>
        {
            (
                "automation.revision.created.v1",
                json!({"automation_id": head.automation_id, "revision": revision.revision, "definition_digest": digest(&canonical_json(revision).map_err(domain_error)?), "authored_by": revision.authored_by, "coworker_ref": revision.definition.coworker_ref}),
            )
        }
        (Some((current, _)), None)
            if head.current_revision == current.current_revision
                && head.status != current.status =>
        {
            (
                "automation.status.changed.v1",
                json!({"automation_id": head.automation_id, "from": current.status, "to": head.status, "aggregate_version": head.version}),
            )
        }
        _ => return Err(DomainError::InvalidDefinition),
    };
    if mutation.event.kind != expected_event.0 || mutation.event.payload != expected_event.1 {
        return Err(DomainError::InvalidDefinition);
    }
    match (mutation.expected_version, &actual) {
        (None, None)
            if head.version == 1
                && head.current_revision == 1
                && head.status == AutomationStatus::Paused =>
        {
            tx.execute("INSERT INTO automations(automation_id, workspace_id, name, current_revision, status, created_at, updated_at, version) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)", params![head.automation_id, head.workspace_id, head.name, sql_u64(head.current_revision, "Automation revision")?, automation_status(head.status), head.created_at, head.updated_at, sql_u64(head.version, "Automation version")?]).map_err(sql_error)?;
        }
        (Some(expected), Some((current, _)))
            if current.version == expected
                && head.version == next_version(current.version, expected)? =>
        {
            if head.created_at != current.created_at || current.status == AutomationStatus::Disabled
            {
                return Err(DomainError::AutomationDisabled);
            }
            let changed = tx.execute("UPDATE automations SET name = ?1, current_revision = ?2, status = ?3, updated_at = ?4, version = ?5 WHERE workspace_id = ?6 AND automation_id = ?7 AND version = ?8", params![head.name, sql_u64(head.current_revision, "Automation revision")?, automation_status(head.status), head.updated_at, sql_u64(head.version, "Automation version")?, scope.workspace_id, head.automation_id, sql_u64(expected, "expected Automation version")?]).map_err(sql_error)?;
            if changed != 1 {
                return Err(DomainError::VersionConflict);
            }
        }
        _ => return Err(DomainError::VersionConflict),
    }
    if let Some(RevisionAppend::Automation(revision)) = &mutation.append {
        if revision.authored_by
            != (PrincipalRef {
                principal_id: scope.principal_id.clone(),
                kind: PrincipalKind::User,
            })
            || revision.created_at != context.recorded_at
            || revision.automation_id != head.automation_id
            || revision.revision != head.current_revision
        {
            return Err(DomainError::InvalidDefinition);
        }
        validate_automation_definition(&revision.definition)?;
        if head.status == AutomationStatus::Enabled {
            return Err(DomainError::ReconciliationRequired);
        }
        let coworker = revision.definition.coworker_ref.as_ref();
        tx.execute("INSERT INTO automation_revisions(workspace_id, automation_id, revision, routine_id, routine_revision, coworker_id, coworker_revision, triggers_json, execution_policy_json, authored_by_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)", params![scope.workspace_id, revision.automation_id, sql_u64(revision.revision, "Automation revision")?, revision.definition.routine_id, sql_u64(revision.definition.routine_revision, "Routine revision")?, coworker.map(|value| value.coworker_id.as_str()), coworker.map(|value| value.revision).map(|value| sql_u64(value, "Coworker revision")).transpose()?, encode(&revision.definition.triggers)?, encode(&revision.definition.execution_policy)?, encode(&revision.authored_by)?, revision.created_at]).map_err(sql_error)?;
    } else if mutation.append.is_some() {
        return Err(DomainError::InvalidDefinition);
    }
    let persisted = load_automation(tx, &scope.workspace_id, &head.automation_id)?
        .ok_or(DomainError::Storage)?;
    if persisted.0 != *head
        || mutation.append.as_ref().is_some_and(|append| match append {
            RevisionAppend::Automation(revision) => *revision != persisted.1,
            _ => true,
        })
    {
        return Err(DomainError::Storage);
    }
    write_event(
        tx,
        scope,
        context,
        "Automation",
        &head.automation_id,
        head.version,
        &mutation.event,
        blob.clone(),
    )?;
    if head.status == AutomationStatus::Enabled {
        let (_, revision) = load_automation(tx, &scope.workspace_id, &head.automation_id)?
            .ok_or(DomainError::Storage)?;
        ensure_trigger_cursors(tx, scope, context, head, &revision, blob)?;
    }
    Ok(mutation.aggregate.clone())
}

fn ensure_trigger_cursors(
    tx: &Transaction<'_>,
    scope: &OwnerCommandScope,
    context: &CoworkerEventContext,
    automation: &Automation,
    revision: &AutomationRevision,
    state_blob: BlobRef,
) -> Result<(), DomainError> {
    if revision
        .definition
        .triggers
        .iter()
        .any(|trigger| !locally_reconcilable_trigger(trigger))
    {
        return Err(DomainError::TriggerUnsupported);
    }
    let host_ready: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM runtime_workspace_bindings b WHERE b.workspace_id = ?1 AND b.runtime_id = ?2 AND b.status = 'ACTIVE' AND EXISTS(SELECT 1 FROM json_each(b.roles_json) role WHERE role.value = 'TRIGGER_HOST'))",
        params![scope.workspace_id, context.origin_runtime_id],
        |row| row.get(0),
    ).map_err(sql_error)?;
    if !host_ready {
        return Err(DomainError::ReconciliationRequired);
    }
    for trigger in &revision.definition.triggers {
        let cursor_digest = digest(&canonical_json(trigger).map_err(domain_error)?);
        let current = load_automation_cursor(
            tx,
            &scope.workspace_id,
            &automation.automation_id,
            &trigger.trigger_id,
        )?;
        let (host_epoch, cursor_version) = if let Some((host, epoch, version)) = current {
            if host != context.origin_runtime_id {
                return Err(DomainError::ReconciliationRequired);
            }
            update_automation_cursor_revision(
                tx,
                &scope.workspace_id,
                &automation.automation_id,
                &trigger.trigger_id,
                version,
                revision.revision,
                &cursor_digest,
                &context.recorded_at,
            )?;
            (
                epoch,
                version.checked_add(1).ok_or(DomainError::VersionOverflow)?,
            )
        } else {
            tx.execute(
                "INSERT INTO automation_cursors(workspace_id, automation_id, active_automation_revision, trigger_id, trigger_host_runtime_id, host_epoch, cursor_digest, last_seen_digest, last_observation_ref_json, next_scheduled_at, last_checked_at, observation_gap_since, version) VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, NULL, NULL, NULL, ?7, NULL, 1)",
                params![scope.workspace_id, automation.automation_id, sql_u64(revision.revision, "Automation revision")?, trigger.trigger_id, context.origin_runtime_id, cursor_digest, context.recorded_at],
            ).map_err(sql_error)?;
            (1, 1)
        };
        let event = ResponsibilityEvent {
            kind: "automation.cursor.changed.v1",
            payload: json!({
                "automation_id": automation.automation_id,
                "trigger_id": trigger.trigger_id,
                "active_automation_revision": revision.revision,
                "trigger_host_runtime_id": context.origin_runtime_id,
                "host_epoch": host_epoch,
                "cursor_digest": cursor_digest,
                "last_checked_at": context.recorded_at,
                "aggregate_version": automation.version,
            }),
        };
        let mut cursor_context = context.clone();
        cursor_context.event_id = format!(
            "{}:cursor:{}:{}",
            context.event_id, trigger.trigger_id, cursor_version
        );
        write_event(
            tx,
            scope,
            &cursor_context,
            "Automation",
            &automation.automation_id,
            automation.version,
            &event,
            state_blob.clone(),
        )?;
    }
    Ok(())
}

/// Cursor identity is Workspace-scoped even though current local schemas also use
/// globally unique Automation IDs. Keep the tenant predicate at every read/write
/// boundary so upgrades to Workspace-local IDs cannot cross-link a host cursor.
pub(super) fn load_automation_cursor(
    connection: &Connection,
    workspace_id: &str,
    automation_id: &str,
    trigger_id: &str,
) -> Result<Option<(String, u64, u64)>, DomainError> {
    connection.query_row(
        "SELECT trigger_host_runtime_id, host_epoch, version FROM automation_cursors WHERE workspace_id = ?1 AND automation_id = ?2 AND trigger_id = ?3",
        params![workspace_id, automation_id, trigger_id],
        |row| Ok((row.get(0)?, from_row_u64(row, 1)?, from_row_u64(row, 2)?)),
    ).optional().map_err(sql_error)
}

// The versioned cursor key and update fields stay explicit at this SQLite CAS boundary.
#[allow(clippy::too_many_arguments)]
pub(super) fn update_automation_cursor_revision(
    connection: &Connection,
    workspace_id: &str,
    automation_id: &str,
    trigger_id: &str,
    expected_version: u64,
    revision: u64,
    cursor_digest: &str,
    last_checked_at: &str,
) -> Result<(), DomainError> {
    let changed = connection.execute(
        "UPDATE automation_cursors SET active_automation_revision = ?1, cursor_digest = ?2, last_checked_at = ?3, version = version + 1 WHERE workspace_id = ?4 AND automation_id = ?5 AND trigger_id = ?6 AND version = ?7",
        params![sql_u64(revision, "Automation revision")?, cursor_digest, last_checked_at, workspace_id, automation_id, trigger_id, sql_u64(expected_version, "Automation cursor version")?],
    ).map_err(sql_error)?;
    if changed == 1 {
        Ok(())
    } else {
        Err(DomainError::VersionConflict)
    }
}

// Event identity and aggregate identity remain separate persisted fields at this boundary.
#[allow(clippy::too_many_arguments)]
fn write_event(
    tx: &Transaction<'_>,
    scope: &OwnerCommandScope,
    context: &CoworkerEventContext,
    entity_type: &str,
    entity_id: &str,
    version: u64,
    event: &ResponsibilityEvent,
    blob: BlobRef,
) -> Result<(), DomainError> {
    let allowed = match entity_type {
        "Coworker" => [
            "coworker.created.v1",
            "coworker.revised.v1",
            "coworker.status.changed.v1",
        ]
        .contains(&event.kind),
        "Automation" => [
            "automation.created.v1",
            "automation.revision.created.v1",
            "automation.status.changed.v1",
            "automation.cursor.changed.v1",
        ]
        .contains(&event.kind),
        _ => false,
    };
    if !allowed {
        return Err(DomainError::InvalidDefinition);
    }
    tx.execute("INSERT INTO workspace_origin_sequences(workspace_id, origin_runtime_id, last_sequence) VALUES (?1, ?2, 1) ON CONFLICT(workspace_id, origin_runtime_id) DO UPDATE SET last_sequence = last_sequence + 1", params![scope.workspace_id, context.origin_runtime_id]).map_err(sql_error)?;
    let sequence: i64 = tx.query_row("SELECT last_sequence FROM workspace_origin_sequences WHERE workspace_id = ?1 AND origin_runtime_id = ?2", params![scope.workspace_id, context.origin_runtime_id], |row| row.get(0)).map_err(sql_error)?;
    let payload = encode(&event.payload)?;
    let state_ref = AggregateStateRef {
        blob,
        entity_revision: version,
        record_schema_version: 1,
    };
    tx.execute("INSERT INTO domain_events(event_id, workspace_id, entity_type, entity_id, origin_runtime_id, origin_sequence, entity_revision, hlc_timestamp, correlation_id, causation_id, schema_version, type, payload_json, aggregate_state_ref_json, recorded_at, payload_digest) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 1, ?11, ?12, ?13, ?14, ?15)", params![context.event_id, scope.workspace_id, entity_type, entity_id, context.origin_runtime_id, sequence, sql_u64(version, "aggregate version")?, context.hlc_timestamp, context.correlation_id, context.causation_id, event.kind, payload, encode(&state_ref)?, context.recorded_at, digest(payload.as_bytes())]).map_err(sql_error)?;
    Ok(())
}
