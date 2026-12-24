fn transition_local_runtime_incarnation_transaction(
    connection: &mut Connection,
    update: RuntimeIncarnationStateUpdate,
) -> Result<RuntimeIncarnationRecord, StoreError> {
    validate_runtime_state_update(&update)?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let row = transaction
        .query_row(
            "SELECT i.process_started_at, i.litecowork_version, i.recovered_from_unclean_shutdown, i.recovery_state, i.ready_at, i.stopped_at, i.version, r.current_incarnation_id FROM runtime_incarnations i JOIN runtimes r ON r.runtime_id = i.runtime_id WHERE i.runtime_id = ?1 AND i.runtime_incarnation_id = ?2",
            params![update.runtime_id, update.runtime_incarnation_id],
            |row| Ok((
                row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?, row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?, row.get::<_, i64>(6)?, row.get::<_, String>(7)?,
            )),
        )
        .optional()
        .map_err(map_database_error)?
        .ok_or(StoreError::NotFound)?;
    let (
        started_at,
        version,
        recovered,
        current_state,
        ready_at,
        old_stopped_at,
        actual_version,
        current_id,
    ) = row;
    let actual_version = u64::try_from(actual_version)
        .map_err(|_| StoreError::Integrity("Runtime incarnation version is invalid".to_owned()))?;
    if current_id != update.runtime_incarnation_id {
        return Err(StoreError::Integrity(
            "Runtime lifecycle update targets a stale incarnation".to_owned(),
        ));
    }
    if actual_version != update.expected_version {
        return Err(StoreError::Conflict {
            expected: Some(update.expected_version),
            actual: Some(actual_version),
        });
    }
    let allowed = matches!(
        (current_state.as_str(), update.recovery_state.as_str()),
        ("RECOVERING", "READY")
            | ("RECOVERING", "DEGRADED")
            | ("READY", "DEGRADED")
            | ("DEGRADED", "READY")
            | ("READY", "DRAINING")
            | ("DEGRADED", "DRAINING")
            | ("DRAINING", "STOPPING")
            | ("STOPPING", "STOPPED")
    );
    if !allowed || old_stopped_at.is_some() {
        return Err(StoreError::Invalid(
            "Runtime lifecycle transition is not allowed".to_owned(),
        ));
    }
    let next_version = actual_version
        .checked_add(1)
        .ok_or_else(|| StoreError::Integrity("Runtime incarnation version exhausted".to_owned()))?;
    transaction.execute(
        "UPDATE runtime_incarnations SET recovery_state = ?1, ready_at = CASE WHEN ?1 = 'READY' THEN ?2 ELSE ready_at END, stopped_at = ?3, version = ?4 WHERE runtime_id = ?5 AND runtime_incarnation_id = ?6 AND version = ?7",
        params![update.recovery_state, update.observed_at, update.stopped_at, to_sql_i64(next_version, "Runtime incarnation version")?, update.runtime_id, update.runtime_incarnation_id, to_sql_i64(update.expected_version, "Runtime incarnation version")?],
    ).map_err(map_database_error)?;
    transaction.execute(
        "UPDATE runtimes SET availability = ?1, last_seen = ?2, version = version + 1 WHERE runtime_id = ?3 AND current_incarnation_id = ?4",
        params![update.availability, update.observed_at, update.runtime_id, update.runtime_incarnation_id],
    ).map_err(map_database_error)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(RuntimeIncarnationRecord {
        runtime_incarnation_id: update.runtime_incarnation_id,
        runtime_id: update.runtime_id,
        process_started_at: started_at,
        litecowork_version: version,
        recovered_from_unclean_shutdown: recovered != 0,
        recovery_state: update.recovery_state,
        ready_at,
        stopped_at: update.stopped_at,
        version: next_version,
    })
}

/// Maximum identifiers a caller should keep per category. One extra row is fetched so the
/// caller can tell that the list was truncated; the verdict is BLOCKED either way.
const STOP_OBSERVATION_LIMIT: i64 = 200;

fn stop_observation_ids(
    connection: &Connection,
    sql: &str,
    runtime_id: &str,
) -> Result<Vec<String>, StoreError> {
    let mut statement = connection.prepare(sql).map_err(map_database_error)?;
    let rows = statement
        .query_map(params![runtime_id, STOP_OBSERVATION_LIMIT + 1], |row| {
            row.get::<_, String>(0)
        })
        .map_err(map_database_error)?;
    let mut ids = Vec::new();
    for row in rows {
        ids.push(row.map_err(map_database_error)?);
    }
    Ok(ids)
}

fn read_runtime_stop_observation(
    connection: &Connection,
    runtime_id: &str,
    expected_incarnation_id: &str,
) -> Result<Option<RuntimeStopObservation>, StoreError> {
    let current: Option<String> = connection
        .query_row(
            "SELECT current_incarnation_id FROM runtimes WHERE runtime_id = ?1 AND current_incarnation_id = ?2",
            params![runtime_id, expected_incarnation_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    if current.is_none() {
        return Ok(None);
    }
    // Conversation turns are not Runtime-scoped rows; one local Runtime owns the database.
    let admitted_turn_ids = stop_observation_ids(
        connection,
        "SELECT turn_id FROM conversation_turns WHERE ?1 IS NOT NULL AND status IN ('OPEN', 'RUNNING', 'WAITING_USER', 'WAITING_DEPENDENCY', 'CANCEL_REQUESTED') ORDER BY turn_id LIMIT ?2",
        runtime_id,
    )?;
    let admitted_attempt_ids = stop_observation_ids(
        connection,
        "SELECT attempt_id FROM attempts WHERE runtime_id = ?1 AND status IN ('CREATED', 'PREPARING', 'RUNNING', 'WAITING_APPROVAL', 'WAITING_RESOURCE', 'CHECKPOINTING', 'CANCEL_REQUESTED') ORDER BY attempt_id LIMIT ?2",
        runtime_id,
    )?;
    let dependent_task_ids = stop_observation_ids(
        connection,
        "SELECT DISTINCT task_id FROM attempts WHERE runtime_id = ?1 AND status IN ('CREATED', 'PREPARING', 'RUNNING', 'WAITING_APPROVAL', 'WAITING_RESOURCE', 'CHECKPOINTING', 'CANCEL_REQUESTED') ORDER BY task_id LIMIT ?2",
        runtime_id,
    )?;
    let unresolved_effect_ids = stop_observation_ids(
        connection,
        "SELECT e.effect_id FROM effects e JOIN attempts a ON a.attempt_id = e.attempt_id WHERE a.runtime_id = ?1 AND e.state IN ('STARTED', 'ACKNOWLEDGED', 'RECONCILING', 'AMBIGUOUS') ORDER BY e.effect_id LIMIT ?2",
        runtime_id,
    )?;
    let execution_lease_ids = stop_observation_ids(
        connection,
        "SELECT lease_id FROM execution_leases WHERE runtime_id = ?1 AND state IN ('ACTIVE', 'RELEASING') ORDER BY lease_id LIMIT ?2",
        runtime_id,
    )?;
    let environment_control_lease_ids = stop_observation_ids(
        connection,
        "SELECT control_lease_id FROM environment_control_leases WHERE runtime_id = ?1 AND state IN ('ACTIVE', 'RELEASING') ORDER BY control_lease_id LIMIT ?2",
        runtime_id,
    )?;
    let pending_cleanup_ids = stop_observation_ids(
        connection,
        "SELECT workspace_root_id FROM workspace_root_cleanup_outbox WHERE ?1 IS NOT NULL AND status = 'PENDING' ORDER BY workspace_root_id LIMIT ?2",
        runtime_id,
    )?;
    Ok(Some(RuntimeStopObservation {
        admitted_turn_ids,
        admitted_attempt_ids,
        dependent_task_ids,
        unresolved_effect_ids,
        execution_lease_ids,
        environment_control_lease_ids,
        pending_cleanup_ids,
    }))
}

fn read_local_runtime_lifecycle_snapshot(
    connection: &Connection,
    runtime_id: &str,
    expected_incarnation_id: &str,
) -> Result<Option<LocalRuntimeLifecycleSnapshot>, StoreError> {
    let row = connection
        .query_row(
            "SELECT r.startup_policy, r.availability, i.runtime_incarnation_id, i.runtime_id, i.process_started_at, i.litecowork_version, i.recovered_from_unclean_shutdown, i.recovery_state, i.ready_at, i.stopped_at, i.version FROM runtimes r JOIN runtime_incarnations i ON i.runtime_id = r.runtime_id AND i.runtime_incarnation_id = r.current_incarnation_id WHERE r.runtime_id = ?1 AND r.current_incarnation_id = ?2 AND i.runtime_incarnation_id = ?2",
            params![runtime_id, expected_incarnation_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, i64>(10)?,
                ))
            },
        )
        .optional()
        .map_err(map_database_error)?;

    let Some((
        startup_policy,
        availability,
        runtime_incarnation_id,
        stored_runtime_id,
        process_started_at,
        litecowork_version,
        recovered_from_unclean_shutdown,
        recovery_state,
        ready_at,
        stopped_at,
        version,
    )) = row
    else {
        return Ok(None);
    };

    if stored_runtime_id != runtime_id
        || runtime_incarnation_id != expected_incarnation_id
        || !matches!(
            startup_policy.as_str(),
            "MANUAL" | "LOGIN_BACKGROUND" | "ALWAYS_ON_SERVICE"
        )
        || !matches!(
            (availability.as_str(), recovery_state.as_str()),
            ("STARTING", "STARTING")
                | ("RECOVERING", "RECOVERING")
                | ("ONLINE", "READY")
                | ("DEGRADED", "DEGRADED")
                | ("DRAINING", "DRAINING")
                | ("DRAINING", "STOPPING")
                | ("OFFLINE", "STOPPED")
        )
        || litecowork_version.trim().is_empty()
        || !matches!(recovered_from_unclean_shutdown, 0 | 1)
    {
        return Err(StoreError::Integrity(
            "stored Runtime lifecycle state is malformed".to_owned(),
        ));
    }
    validate_timestamp(&process_started_at).map_err(|_| {
        StoreError::Integrity("stored Runtime process start time is invalid".to_owned())
    })?;
    if let Some(ready_at) = ready_at.as_deref() {
        validate_timestamp(ready_at).map_err(|_| {
            StoreError::Integrity("stored Runtime ready time is invalid".to_owned())
        })?;
    }
    if let Some(stopped_at) = stopped_at.as_deref() {
        validate_timestamp(stopped_at)
            .map_err(|_| StoreError::Integrity("stored Runtime stop time is invalid".to_owned()))?;
    }
    if (recovery_state == "STOPPED") != stopped_at.is_some()
        || (recovery_state == "READY") != ready_at.is_some()
    {
        return Err(StoreError::Integrity(
            "stored Runtime lifecycle timestamps are inconsistent".to_owned(),
        ));
    }
    let version = from_sql_i64(version, "Runtime incarnation version")?;
    if version == 0 {
        return Err(StoreError::Integrity(
            "stored Runtime incarnation version is invalid".to_owned(),
        ));
    }

    Ok(Some(LocalRuntimeLifecycleSnapshot {
        runtime_id: stored_runtime_id,
        startup_policy,
        availability,
        incarnation: RuntimeIncarnationRecord {
            runtime_incarnation_id,
            runtime_id: runtime_id.to_owned(),
            process_started_at,
            litecowork_version,
            recovered_from_unclean_shutdown: recovered_from_unclean_shutdown != 0,
            recovery_state,
            ready_at,
            stopped_at,
            version,
        },
    }))
}

