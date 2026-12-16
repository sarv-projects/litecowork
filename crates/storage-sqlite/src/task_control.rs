//! SQLite TaskControlStore (Feature 015 T04 storage slice).
//!
//! Commits pause-request, pause-confirmation (with ResumePacket), and
//! resume transitions atomically with their control-request rows, task
//! status CAS, domain events, and idempotency receipts. Quiescence itself
//! (stopping Attempts through the O-06 execution-control seam, releasing
//! leases) is the service layer's job; storage refuses to confirm PAUSED
//! while any execution lease for the Task is still ACTIVE.

use super::*;
use storage_core::{
    CommittedTaskControlRequest, ConfirmCancelledCommit, ConfirmPausedCommit, RequestPauseCommit, ResumePacketRecord, SteerTaskCommit,
    ResumeTaskCommit, TaskControlKind, TaskControlRequestRecord, TaskControlRequestStatus,
    TaskControlStore, TaskStatus, task_resume_restore, task_transition, TaskControlCommand,
};

fn control_invalid(message: &str) -> StoreError {
    StoreError::Invalid(message.to_owned())
}

fn validate_event(event: &storage_core::EventDraft, workspace_id: &str, task_id: &str) -> Result<(), StoreError> {
    if event.workspace_id != workspace_id
        || event.entity_type != "Task"
        || event.entity_id != task_id
        || event.schema_version != 1
        || event.event_id.is_empty()
        || event.correlation_id.is_empty()
        || event.origin_runtime_id.is_empty()
    {
        return Err(control_invalid("task control event identity is invalid"));
    }
    canonicalize_utc_timestamp(&event.recorded_at)?;
    Ok(())
}

fn load_task_head(
    connection: &Connection,
    workspace_id: &str,
    task_id: &str,
) -> Result<(TaskStatus, u64, Option<String>), StoreError> {
    let row: Option<(String, i64, Option<String>)> = connection
        .query_row(
            "SELECT status, version, resume_status FROM tasks WHERE workspace_id = ?1 AND task_id = ?2",
            params![workspace_id, task_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((status_text, version, resume_status)) = row else {
        return Err(StoreError::NotFound);
    };
    let status = TaskStatus::from_storage_str(&status_text)
        .map_err(|_| StoreError::Integrity("stored Task status is unknown".into()))?;
    Ok((
        status,
        u64::try_from(version).map_err(|_| StoreError::Integrity("Task version overflow".into()))?,
        resume_status,
    ))
}

fn dedup_lookup(
    connection: &Connection,
    principal_id: &str,
    request_id: &str,
    digest_value: &str,
) -> Result<Option<CommittedTaskControlRequest>, StoreError> {
    let prior: Option<(String, Option<String>)> = connection
        .query_row(
            "SELECT request_digest, response_json FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
            params![principal_id, request_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((prior_digest, response_json)) = prior else {
        return Ok(None);
    };
    if prior_digest != digest_value {
        return Err(control_invalid("IDEMPOTENCY_CONFLICT"));
    }
    let mut committed: CommittedTaskControlRequest = serde_json::from_str(
        &response_json.ok_or_else(|| StoreError::Integrity("task control receipt is incomplete".into()))?,
    )
    .map_err(|_| StoreError::Integrity("task control receipt is malformed".into()))?;
    committed.replayed = true;
    Ok(Some(committed))
}

fn dedup_insert(
    tx: &Transaction<'_>,
    principal_id: &str,
    request_id: &str,
    digest_value: &str,
    committed: &CommittedTaskControlRequest,
    recorded_at: &str,
) -> Result<(), StoreError> {
    let response_json = String::from_utf8(canonical_json(committed)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![principal_id, request_id, digest_value, response_json, digest(response_json.as_bytes()), recorded_at],
    )
    .map_err(map_database_error)?;
    Ok(())
}

fn load_control_request(
    connection: &Connection,
    workspace_id: &str,
    request_id: &str,
) -> Result<Option<TaskControlRequestRecord>, StoreError> {
    let row: Option<(
        String, String, String, String, String, i64, String, String, Option<String>, String, Option<String>, i64,
    )> = connection
        .query_row(
            "SELECT request_id, workspace_id, task_id, kind, status, expected_task_version, requested_by_json, payload_digest, result_ref_json, created_at, settled_at, version FROM task_control_requests WHERE workspace_id = ?1 AND request_id = ?2",
            params![workspace_id, request_id],
            |row| {
                Ok((
                    row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?,
                    row.get(6)?, row.get(7)?, row.get(8)?, row.get(9)?, row.get(10)?, row.get(11)?,
                ))
            },
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((request_id, workspace_id, task_id, kind_text, status_text, expected, requested_by, payload_digest, result_ref, created_at, settled_at, version)) = row else {
        return Ok(None);
    };
    let kind = match kind_text.as_str() {
        "PAUSE_REQUEST" => TaskControlKind::PauseRequest,
        "RESUME" => TaskControlKind::Resume,
        "STEERING" => TaskControlKind::Steering,
        "CANCEL" => TaskControlKind::Cancel,
        _ => return Err(StoreError::Integrity("stored control kind is unknown".into())),
    };
    let status = match status_text.as_str() {
        "PENDING" => TaskControlRequestStatus::Pending,
        "SETTLED" => TaskControlRequestStatus::Settled,
        "SUPERSEDED" => TaskControlRequestStatus::Superseded,
        _ => return Err(StoreError::Integrity("stored control status is unknown".into())),
    };
    Ok(Some(TaskControlRequestRecord {
        request_id,
        workspace_id,
        task_id,
        kind,
        status,
        expected_task_version: u64::try_from(expected).map_err(|_| StoreError::Integrity("control version overflow".into()))?,
        requested_by: serde_json::from_str(&requested_by).map_err(|_| StoreError::Integrity("control requested_by malformed".into()))?,
        payload_digest,
        result_ref: result_ref.map(|text: String| serde_json::from_str::<Value>(&text)).transpose().map_err(|_| StoreError::Integrity("control result_ref malformed".into()))?,
        created_at,
        settled_at,
        version: u64::try_from(version).map_err(|_| StoreError::Integrity("control version overflow".into()))?,
    }))
}

impl TaskControlStore for SqliteWorkspaceStore {
    fn request_task_pause(
        &self,
        commit: RequestPauseCommit,
    ) -> Result<CommittedTaskControlRequest, StoreError> {
        validate_nonempty(&[&commit.principal_id, &commit.workspace_id, &commit.task_id, &commit.request_id])?;
        if commit.expected_task_version == 0 {
            return Err(control_invalid("expected_task_version must be positive"));
        }
        validate_event(&commit.event, &commit.workspace_id, &commit.task_id)?;
        let mut commit = commit;
        commit.recorded_at = canonicalize_utc_timestamp(&commit.recorded_at)?;
        commit.event.recorded_at = canonicalize_utc_timestamp(&commit.event.recorded_at)?;
        let fingerprint = digest(&canonical_json(&commit.request_payload)?);
        let blobs = Arc::clone(&self.inner.blobs);
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let result = request_pause_transaction(connection, &blobs, &commit, &fingerprint);
                    let _ = reply.send(result);
                }),
            },
            receive,
        )
    }

    fn confirm_task_paused(
        &self,
        commit: ConfirmPausedCommit,
    ) -> Result<CommittedTaskControlRequest, StoreError> {
        validate_nonempty(&[&commit.principal_id, &commit.workspace_id, &commit.task_id, &commit.request_id, &commit.pause_request_id])?;
        if commit.expected_task_version == 0 {
            return Err(control_invalid("expected_task_version must be positive"));
        }
        validate_event(&commit.event, &commit.workspace_id, &commit.task_id)?;
        let mut commit = commit;
        commit.recorded_at = canonicalize_utc_timestamp(&commit.recorded_at)?;
        commit.event.recorded_at = canonicalize_utc_timestamp(&commit.event.recorded_at)?;
        let mut packet_created = canonicalize_utc_timestamp(&commit.packet.created_at)?;
        commit.packet.created_at = packet_created.clone();
        let _ = &mut packet_created;
        let fingerprint = digest(&canonical_json(&commit.request_payload)?);
        let blobs = Arc::clone(&self.inner.blobs);
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let result = confirm_paused_transaction(connection, &blobs, &commit, &fingerprint);
                    let _ = reply.send(result);
                }),
            },
            receive,
        )
    }

    fn resume_task(
        &self,
        commit: ResumeTaskCommit,
    ) -> Result<CommittedTaskControlRequest, StoreError> {
        validate_nonempty(&[&commit.principal_id, &commit.workspace_id, &commit.task_id, &commit.request_id, &commit.resume_packet_id])?;
        if commit.expected_task_version == 0 {
            return Err(control_invalid("expected_task_version must be positive"));
        }
        validate_event(&commit.event, &commit.workspace_id, &commit.task_id)?;
        let mut commit = commit;
        commit.recorded_at = canonicalize_utc_timestamp(&commit.recorded_at)?;
        commit.event.recorded_at = canonicalize_utc_timestamp(&commit.event.recorded_at)?;
        let fingerprint = digest(&canonical_json(&commit.request_payload)?);
        let blobs = Arc::clone(&self.inner.blobs);
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let result = resume_task_transaction(connection, &blobs, &commit, &fingerprint);
                    let _ = reply.send(result);
                }),
            },
            receive,
        )
    }

    fn get_task_control_request(
        &self,
        workspace_id: &str,
        request_id: &str,
    ) -> Result<Option<TaskControlRequestRecord>, StoreError> {
        let workspace_id = workspace_id.to_owned();
        let request_id = request_id.to_owned();
        let blobs = Arc::clone(&self.inner.blobs);
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let result = load_control_request(connection, &workspace_id, &request_id);
                    let _ = reply.send(result);
                }),
            },
            receive,
        )
    }

    fn get_resume_packet(
        &self,
        workspace_id: &str,
        resume_packet_id: &str,
    ) -> Result<Option<ResumePacketRecord>, StoreError> {
        let workspace_id = workspace_id.to_owned();
        let resume_packet_id = resume_packet_id.to_owned();
        let blobs = Arc::clone(&self.inner.blobs);
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let result = (|| -> Result<Option<ResumePacketRecord>, StoreError> {
                        let row: Option<(String, String, String, String, String, String, String, i64)> = connection
                            .query_row(
                                "SELECT resume_packet_id, workspace_id, task_id, prior_status, packet_digest, payload_json, created_at, version FROM task_resume_packets WHERE workspace_id = ?1 AND resume_packet_id = ?2",
                                params![workspace_id, resume_packet_id],
                                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?, row.get(7)?)),
                            )
                            .optional()
                            .map_err(map_database_error)?;
                        let Some(row) = row else {
                            return Ok(None);
                        };
                        let prior_status = TaskStatus::from_storage_str(&row.3)
                            .map_err(|_| StoreError::Integrity("packet prior status unknown".into()))?;
                        Ok(Some(ResumePacketRecord {
                            resume_packet_id: row.0,
                            workspace_id: row.1,
                            task_id: row.2,
                            prior_status,
                            packet_digest: row.4,
                            payload: serde_json::from_str(&row.5).map_err(|_| StoreError::Integrity("packet payload malformed".into()))?,
                            created_at: row.6,
                            version: u64::try_from(row.7).map_err(|_| StoreError::Integrity("packet version overflow".into()))?,
                        }))
                    })();
                    let _ = reply.send(result);
                }),
            },
            receive,
        )
    }
    fn steer_task(
        &self,
        commit: SteerTaskCommit,
    ) -> Result<CommittedTaskControlRequest, StoreError> {
        validate_nonempty(&[&commit.principal_id, &commit.workspace_id, &commit.task_id, &commit.request_id])?;
        if commit.expected_task_version == 0 {
            return Err(control_invalid("expected_task_version must be positive"));
        }
        if commit.message.trim().is_empty() || commit.message.chars().count() > 16000 || commit.message.len() > 16384 {
            return Err(control_invalid("INVALID_ARGUMENT"));
        }
        if commit.classification == storage_core::SteeringClass::TaskSpecChange && commit.base_spec_revision.unwrap_or(0) == 0 {
            return Err(control_invalid("INVALID_ARGUMENT"));
        }
        validate_event(&commit.event, &commit.workspace_id, &commit.task_id)?;
        let mut commit = commit;
        commit.recorded_at = canonicalize_utc_timestamp(&commit.recorded_at)?;
        commit.event.recorded_at = canonicalize_utc_timestamp(&commit.event.recorded_at)?;
        let fingerprint = digest(&canonical_json(&commit.request_payload)?);
        let blobs = Arc::clone(&self.inner.blobs);
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let result = steer_task_transaction(connection, &blobs, &commit, &fingerprint);
                    let _ = reply.send(result);
                }),
            },
            receive,
        )
    }

    fn confirm_task_cancelled(
        &self,
        commit: ConfirmCancelledCommit,
    ) -> Result<CommittedTaskControlRequest, StoreError> {
        validate_nonempty(&[&commit.principal_id, &commit.workspace_id, &commit.task_id, &commit.request_id, &commit.cancel_request_id])?;
        if commit.expected_task_version == 0 {
            return Err(control_invalid("expected_task_version must be positive"));
        }
        validate_event(&commit.event, &commit.workspace_id, &commit.task_id)?;
        let mut commit = commit;
        commit.recorded_at = canonicalize_utc_timestamp(&commit.recorded_at)?;
        commit.event.recorded_at = canonicalize_utc_timestamp(&commit.event.recorded_at)?;
        let fingerprint = digest(&canonical_json(&commit.request_payload)?);
        let blobs = Arc::clone(&self.inner.blobs);
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let result = confirm_cancelled_transaction(connection, &blobs, &commit, &fingerprint);
                    let _ = reply.send(result);
                }),
            },
            receive,
        )
    }

    fn latest_resume_packet(
        &self,
        workspace_id: &str,
        task_id: &str,
    ) -> Result<Option<ResumePacketRecord>, StoreError> {
        let workspace_id = workspace_id.to_owned();
        let task_id = task_id.to_owned();
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let result = (|| -> Result<Option<ResumePacketRecord>, StoreError> {
                        let row: Option<(String, String, String, String, String, String, String, i64)> = connection
                            .query_row(
                                "SELECT resume_packet_id, workspace_id, task_id, prior_status, packet_digest, payload_json, created_at, version FROM task_resume_packets WHERE workspace_id = ?1 AND task_id = ?2 ORDER BY created_at DESC, resume_packet_id DESC LIMIT 1",
                                params![workspace_id, task_id],
                                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?, row.get(7)?)),
                            )
                            .optional()
                            .map_err(map_database_error)?;
                        let Some(row) = row else {
                            return Ok(None);
                        };
                        let prior_status = TaskStatus::from_storage_str(&row.3)
                            .map_err(|_| StoreError::Integrity("packet prior status unknown".into()))?;
                        Ok(Some(ResumePacketRecord {
                            resume_packet_id: row.0,
                            workspace_id: row.1,
                            task_id: row.2,
                            prior_status,
                            packet_digest: row.4,
                            payload: serde_json::from_str(&row.5).map_err(|_| StoreError::Integrity("packet payload malformed".into()))?,
                            created_at: row.6,
                            version: u64::try_from(row.7).map_err(|_| StoreError::Integrity("packet version overflow".into()))?,
                        }))
                    })();
                    let _ = reply.send(result);
                }),
            },
            receive,
        )
    }

}

fn task_state_ref(
    blobs: &Arc<dyn BlobStore>,
    workspace_id: &str,
    task: &storage_core::TaskRecord,
) -> Result<storage_core::AggregateStateRef, StoreError> {
    let bytes = canonical_json(task)?;
    let blob = blobs.put(
        workspace_id,
        BlobPurpose::AggregateState,
        &bytes,
        TASK_STATE_MEDIA_TYPE,
    )?;
    if blob.digest != digest(&bytes) || blob.size_bytes != bytes.len() as u64 {
        return Err(StoreError::Integrity(
            "Task aggregate-state blob failed verification".into(),
        ));
    }
    Ok(storage_core::AggregateStateRef {
        blob,
        entity_revision: task.version,
        record_schema_version: 1,
    })
}

fn request_pause_transaction(
    connection: &mut Connection,
    blobs: &Arc<dyn BlobStore>,
    commit: &RequestPauseCommit,
    fingerprint: &str,
) -> Result<CommittedTaskControlRequest, StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    if let Some(replayed) = dedup_lookup(&transaction, &commit.principal_id, &commit.request_id, fingerprint)? {
        return Ok(replayed);
    }
    let (current, version, _resume_status) = load_task_head(&transaction, &commit.workspace_id, &commit.task_id)?;
    if version != commit.expected_task_version {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_task_version),
            actual: Some(version),
        });
    }
    let target = task_transition(current, &TaskControlCommand::RequestPause)
        .map_err(|_| {
            let code = match current {
                TaskStatus::Paused => "TASK_ALREADY_PAUSED",
                TaskStatus::Completed | TaskStatus::Failed | TaskStatus::Cancelled => "TASK_TERMINAL",
                _ => "TASK_PAUSE_UNSAFE",
            };
            control_invalid(code)
        })?;
    debug_assert_eq!(target, TaskStatus::PauseRequested);
    let next_version = version.checked_add(1).ok_or_else(|| StoreError::Integrity("Task version overflow".into()))?;
    let changed = transaction
        .execute(
            "UPDATE tasks SET status = 'PAUSE_REQUESTED', resume_status = ?1, updated_at = ?2, version = ?3 WHERE workspace_id = ?4 AND task_id = ?5 AND version = ?6",
            params![current.as_storage_str(), commit.recorded_at, next_version as i64, commit.workspace_id, commit.task_id, commit.expected_task_version as i64],
        )
        .map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_task_version),
            actual: Some(version),
        });
    }
    let requested_by_json = serde_json::to_string(&commit.requested_by)
        .map_err(|_| StoreError::Integrity("requested_by serialization".into()))?;
    transaction
        .execute(
            "INSERT INTO task_control_requests(request_id, workspace_id, task_id, kind, status, expected_task_version, requested_by_json, payload_digest, result_ref_json, created_at, settled_at, version) VALUES (?1, ?2, ?3, 'PAUSE_REQUEST', 'PENDING', ?4, ?5, ?6, NULL, ?7, NULL, 1)",
            params![commit.request_id, commit.workspace_id, commit.task_id, commit.expected_task_version as i64, requested_by_json, commit.payload_digest, commit.recorded_at],
        )
        .map_err(map_database_error)?;
    let _event = {
        let mut task_snapshot = load_task_view(&transaction, &commit.workspace_id, &commit.task_id)?
            .ok_or(StoreError::NotFound)?
            .task;
        task_snapshot.status = TaskStatus::PauseRequested.as_storage_str().to_owned();
        task_snapshot.resume_status = Some(current.as_storage_str().to_owned());
        task_snapshot.updated_at = commit.recorded_at.clone();
        task_snapshot.version = next_version;
        let state_ref = task_state_ref(blobs, &commit.workspace_id, &task_snapshot)?;
        insert_domain_event(&transaction, &commit.event, &state_ref)?
    };
    let result = CommittedTaskControlRequest {
        request: load_control_request(&transaction, &commit.workspace_id, &commit.request_id)?
            .ok_or_else(|| StoreError::Integrity("pause request row missing after insert".into()))?,
        task_status: TaskStatus::PauseRequested,
        task_version: next_version,
        replayed: false,
    };
    dedup_insert(&transaction, &commit.principal_id, &commit.request_id, fingerprint, &result, &commit.recorded_at)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(result)
}

fn confirm_paused_transaction(
    connection: &mut Connection,
    blobs: &Arc<dyn BlobStore>,
    commit: &ConfirmPausedCommit,
    fingerprint: &str,
) -> Result<CommittedTaskControlRequest, StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    if let Some(replayed) = dedup_lookup(&transaction, &commit.principal_id, &commit.request_id, fingerprint)? {
        return Ok(replayed);
    }
    let (current, version, resume_status) = load_task_head(&transaction, &commit.workspace_id, &commit.task_id)?;
    if version != commit.expected_task_version {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_task_version),
            actual: Some(version),
        });
    }
    if current != TaskStatus::PauseRequested {
        return Err(control_invalid("TASK_PAUSE_UNSAFE"));
    }
    let pause_row = load_control_request(&transaction, &commit.workspace_id, &commit.pause_request_id)?
        .ok_or(StoreError::NotFound)?;
    if pause_row.task_id != commit.task_id
        || pause_row.kind != TaskControlKind::PauseRequest
        || pause_row.status != TaskControlRequestStatus::Pending
    {
        return Err(control_invalid("TASK_PAUSE_UNSAFE"));
    }
    // Quiescence gate: storage never reports PAUSED while a lease is ACTIVE.
    let active_leases: i64 = transaction
        .query_row(
            "SELECT COUNT(*) FROM execution_leases WHERE task_id = ?1 AND state = 'ACTIVE'",
            [&commit.task_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if active_leases > 0 {
        return Err(control_invalid("TASK_PAUSE_UNSAFE"));
    }
    let packet = &commit.packet;
    let prior_from_task = resume_status
        .as_deref()
        .map(TaskStatus::from_storage_str)
        .transpose()
        .map_err(|_| StoreError::Integrity("stored resume_status is unknown".into()))?;
    let prior_ok = prior_from_task == Some(packet.prior_status)
        || (matches!(prior_from_task, Some(TaskStatus::Running | TaskStatus::Verifying)) && packet.prior_status == TaskStatus::Ready);
    if !prior_ok {
        return Err(control_invalid("TASK_PAUSE_UNSAFE"));
    }
    task_resume_restore(packet.prior_status)
        .map_err(|_| control_invalid("TASK_PAUSE_UNSAFE"))?;
    let next_version = version.checked_add(1).ok_or_else(|| StoreError::Integrity("Task version overflow".into()))?;
    let changed = transaction
        .execute(
            "UPDATE tasks SET status = 'PAUSED', updated_at = ?1, version = ?2 WHERE workspace_id = ?3 AND task_id = ?4 AND version = ?5",
            params![commit.recorded_at, next_version as i64, commit.workspace_id, commit.task_id, commit.expected_task_version as i64],
        )
        .map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_task_version),
            actual: Some(version),
        });
    }
    let payload_json = serde_json::to_string(&packet.payload)
        .map_err(|_| StoreError::Integrity("packet payload serialization".into()))?;
    transaction
        .execute(
            "INSERT INTO task_resume_packets(resume_packet_id, workspace_id, task_id, prior_status, packet_digest, payload_json, created_at, version) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1)",
            params![packet.resume_packet_id, packet.workspace_id, packet.task_id, packet.prior_status.as_storage_str(), packet.packet_digest, payload_json, packet.created_at],
        )
        .map_err(map_database_error)?;
    let result_ref = serde_json::to_string(&serde_json::json!({ "resume_packet_id": packet.resume_packet_id }))
        .map_err(|_| StoreError::Integrity("result_ref serialization".into()))?;
    transaction
        .execute(
            "UPDATE task_control_requests SET status = 'SETTLED', settled_at = ?1, result_ref_json = ?2, version = version + 1 WHERE workspace_id = ?3 AND request_id = ?4",
            params![commit.recorded_at, result_ref, commit.workspace_id, commit.pause_request_id],
        )
        .map_err(map_database_error)?;
    let _event = {
        let mut task_snapshot = load_task_view(&transaction, &commit.workspace_id, &commit.task_id)?
            .ok_or(StoreError::NotFound)?
            .task;
        task_snapshot.status = TaskStatus::Paused.as_storage_str().to_owned();
        task_snapshot.updated_at = commit.recorded_at.clone();
        task_snapshot.version = next_version;
        let state_ref = task_state_ref(blobs, &commit.workspace_id, &task_snapshot)?;
        insert_domain_event(&transaction, &commit.event, &state_ref)?
    };
    let result = CommittedTaskControlRequest {
        request: load_control_request(&transaction, &commit.workspace_id, &commit.pause_request_id)?
            .ok_or_else(|| StoreError::Integrity("pause request row missing after settle".into()))?,
        task_status: TaskStatus::Paused,
        task_version: next_version,
        replayed: false,
    };
    dedup_insert(&transaction, &commit.principal_id, &commit.request_id, fingerprint, &result, &commit.recorded_at)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(result)
}

fn resume_task_transaction(
    connection: &mut Connection,
    blobs: &Arc<dyn BlobStore>,
    commit: &ResumeTaskCommit,
    fingerprint: &str,
) -> Result<CommittedTaskControlRequest, StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    if let Some(replayed) = dedup_lookup(&transaction, &commit.principal_id, &commit.request_id, fingerprint)? {
        return Ok(replayed);
    }
    let (current, version, _resume_status) = load_task_head(&transaction, &commit.workspace_id, &commit.task_id)?;
    if version != commit.expected_task_version {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_task_version),
            actual: Some(version),
        });
    }
    if current != TaskStatus::Paused {
        return Err(control_invalid("TASK_NOT_PAUSED"));
    }
    let packet_row: Option<(String, String, String, String, String)> = transaction
        .query_row(
            "SELECT resume_packet_id, task_id, prior_status, packet_digest, payload_json FROM task_resume_packets WHERE workspace_id = ?1 AND resume_packet_id = ?2",
            params![commit.workspace_id, commit.resume_packet_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((_pid, packet_task, prior_text, _digest, _payload)) = packet_row else {
        return Err(StoreError::NotFound);
    };
    if packet_task != commit.task_id {
        return Err(control_invalid("TASK_NOT_PAUSED"));
    }
    let prior = TaskStatus::from_storage_str(&prior_text)
        .map_err(|_| StoreError::Integrity("packet prior status unknown".into()))?;
    let restored = task_resume_restore(prior).map_err(|_| control_invalid("TASK_NOT_PAUSED"))?;
    let next_version = version.checked_add(1).ok_or_else(|| StoreError::Integrity("Task version overflow".into()))?;
    let changed = transaction
        .execute(
            "UPDATE tasks SET status = ?1, resume_status = NULL, updated_at = ?2, version = ?3 WHERE workspace_id = ?4 AND task_id = ?5 AND version = ?6",
            params![restored.as_storage_str(), commit.recorded_at, next_version as i64, commit.workspace_id, commit.task_id, commit.expected_task_version as i64],
        )
        .map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_task_version),
            actual: Some(version),
        });
    }
    let requested_by_json = serde_json::to_string(&commit.requested_by)
        .map_err(|_| StoreError::Integrity("requested_by serialization".into()))?;
    let result_ref_json = serde_json::to_string(&serde_json::json!({
        "resume_packet_id": commit.resume_packet_id,
        "restored_status": restored.as_storage_str(),
    }))
    .map_err(|_| StoreError::Integrity("result_ref serialization".into()))?;
    transaction
        .execute(
            "INSERT INTO task_control_requests(request_id, workspace_id, task_id, kind, status, expected_task_version, requested_by_json, payload_digest, result_ref_json, created_at, settled_at, version) VALUES (?1, ?2, ?3, 'RESUME', 'SETTLED', ?4, ?5, ?6, ?7, ?8, ?8, 1)",
            params![commit.request_id, commit.workspace_id, commit.task_id, commit.expected_task_version as i64, requested_by_json, commit.payload_digest, result_ref_json, commit.recorded_at],
        )
        .map_err(map_database_error)?;
    let _event = {
        let mut task_snapshot = load_task_view(&transaction, &commit.workspace_id, &commit.task_id)?
            .ok_or(StoreError::NotFound)?
            .task;
        task_snapshot.status = restored.as_storage_str().to_owned();
        task_snapshot.resume_status = None;
        task_snapshot.updated_at = commit.recorded_at.clone();
        task_snapshot.version = next_version;
        let state_ref = task_state_ref(blobs, &commit.workspace_id, &task_snapshot)?;
        insert_domain_event(&transaction, &commit.event, &state_ref)?
    };
    let result = CommittedTaskControlRequest {
        request: load_control_request(&transaction, &commit.workspace_id, &commit.request_id)?
            .ok_or_else(|| StoreError::Integrity("resume request row missing after insert".into()))?,
        task_status: restored,
        task_version: next_version,
        replayed: false,
    };
    dedup_insert(&transaction, &commit.principal_id, &commit.request_id, fingerprint, &result, &commit.recorded_at)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(result)
}

fn steer_class_str(class: storage_core::SteeringClass) -> &'static str {
    match class {
        storage_core::SteeringClass::ChatOnly => "CHAT_ONLY",
        storage_core::SteeringClass::TaskSpecChange => "TASK_SPEC_CHANGE",
        storage_core::SteeringClass::PlanHint => "PLAN_HINT",
        storage_core::SteeringClass::UrgentInterrupt => "URGENT_INTERRUPT",
        storage_core::SteeringClass::Cancel => "CANCEL",
    }
}

fn insert_spec_revision_row(
    tx: &Transaction<'_>,
    spec: &storage_core::TaskSpecRevisionRecord,
) -> Result<(), StoreError> {
    let parent_json = String::from_utf8(canonical_json(&spec.parent_revisions)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let constraints_json = String::from_utf8(canonical_json(&spec.constraints)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let non_goals_json = String::from_utf8(canonical_json(&spec.non_goals)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let input_refs_json = String::from_utf8(canonical_json(&spec.input_refs)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let required_json = String::from_utf8(canonical_json(&spec.required_outputs)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let criteria_json = String::from_utf8(canonical_json(&spec.acceptance_criteria)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let approvals_json = String::from_utf8(canonical_json(&spec.approvals_required)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let budget_json = spec
        .budget
        .as_ref()
        .map(canonical_json)
        .transpose()?
        .map(String::from_utf8)
        .transpose()
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let delegation_budget_json = spec
        .delegation_budget_policy
        .as_ref()
        .map(canonical_json)
        .transpose()?
        .map(String::from_utf8)
        .transpose()
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let failover_json = String::from_utf8(canonical_json(&spec.lead_failover_policy)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let source_refs_json = String::from_utf8(canonical_json(&spec.source_message_refs)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let placement_json = String::from_utf8(canonical_json(&spec.placement_preference)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let spec_author_json = String::from_utf8(canonical_json(&spec.authored_by)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let delegation_snapshot = delegation_policy_snapshot_json(spec)?;
    tx.execute(
        "INSERT INTO task_spec_revisions(task_id, workspace_id, revision, parent_revisions_json, objective, task_category, constraints_json, non_goals_json, input_refs_json, workspace_instruction_revision, required_outputs_json, acceptance_criteria_json, approvals_required_json, budget_json, delegation_budget_policy_json, lead_failover_policy_json, deadline, source_message_refs_json, placement_preference, preferred_lead_agent_binding_id, authored_by_json, created_at, delegation_policy_snapshot_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)",
        params![
            spec.task_id,
            spec.workspace_id,
            spec.revision as i64,
            parent_json,
            spec.objective,
            spec.task_category,
            constraints_json,
            non_goals_json,
            input_refs_json,
            spec.workspace_instruction_revision
                .map(|value| to_sql_i64(value, "Workspace instruction revision"))
                .transpose()?,
            required_json,
            criteria_json,
            approvals_json,
            budget_json,
            delegation_budget_json,
            failover_json,
            spec.deadline,
            source_refs_json,
            placement_json,
            spec.preferred_lead_agent_binding_id,
            spec_author_json,
            spec.created_at,
            delegation_snapshot,
        ],
    )
    .map_err(map_database_error)?;
    Ok(())
}

fn steer_task_transaction(
    connection: &mut Connection,
    blobs: &Arc<dyn BlobStore>,
    commit: &storage_core::SteerTaskCommit,
    fingerprint: &str,
) -> Result<CommittedTaskControlRequest, StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    if let Some(replayed) = dedup_lookup(&transaction, &commit.principal_id, &commit.request_id, fingerprint)? {
        return Ok(replayed);
    }
    let view = load_task_view(&transaction, &commit.workspace_id, &commit.task_id)?
        .ok_or(StoreError::NotFound)?;
    let current = TaskStatus::from_storage_str(&view.task.status)
        .map_err(|_| StoreError::Integrity("stored Task status is unknown".into()))?;
    let version = view.task.version;
    if version != commit.expected_task_version {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_task_version),
            actual: Some(version),
        });
    }
    let target = task_transition(current, &TaskControlCommand::Steer(commit.classification))
        .map_err(|_| {
            let code = if current.is_terminal() {
                "TASK_TERMINAL"
            } else {
                "TASK_STEER_UNSAFE"
            };
            control_invalid(code)
        })?;
    let class_text = steer_class_str(commit.classification);
    let mut new_spec_revision: Option<u64> = None;
    if commit.classification == storage_core::SteeringClass::TaskSpecChange {
        let base_revision = commit
            .base_spec_revision
            .ok_or_else(|| control_invalid("INVALID_ARGUMENT"))?;
        let base = transaction
            .query_row(
                "SELECT task_id, workspace_id, revision, parent_revisions_json, objective, task_category, constraints_json, non_goals_json, input_refs_json, workspace_instruction_revision, required_outputs_json, acceptance_criteria_json, approvals_required_json, budget_json, delegation_budget_policy_json, lead_failover_policy_json, deadline, source_message_refs_json, placement_preference, preferred_lead_agent_binding_id, authored_by_json, created_at, delegation_policy_snapshot_json FROM task_spec_revisions WHERE workspace_id = ?1 AND task_id = ?2 AND revision = ?3",
                params![commit.workspace_id, commit.task_id, base_revision as i64],
                task_spec_from_row,
            )
            .optional()
            .map_err(map_database_error)?;
        let Some(base) = base else {
            return Err(control_invalid("TASK_NOT_FOUND"));
        };
        let max_revision: i64 = transaction
            .query_row(
                "SELECT COALESCE(MAX(revision), 0) FROM task_spec_revisions WHERE workspace_id = ?1 AND task_id = ?2",
                params![commit.workspace_id, commit.task_id],
                |row| row.get(0),
            )
            .map_err(map_database_error)?;
        let next_revision = u64::try_from(max_revision)
            .map_err(|_| StoreError::Integrity("spec revision overflow".into()))?
            .checked_add(1)
            .ok_or_else(|| StoreError::Integrity("spec revision overflow".into()))?;
        let mut sibling = base;
        sibling.revision = next_revision;
        sibling.parent_revisions = vec![base_revision];
        sibling.objective = format!(
            "{}

[Steering TASK_SPEC_CHANGE] {}",
            sibling.objective, commit.message
        );
        sibling.authored_by = commit.requested_by.clone();
        sibling.created_at = commit.recorded_at.clone();
        insert_spec_revision_row(&transaction, &sibling)?;
        new_spec_revision = Some(next_revision);
    }
    let next_version = version.checked_add(1).ok_or_else(|| StoreError::Integrity("Task version overflow".into()))?;
    let changed = transaction
        .execute(
            "UPDATE tasks SET status = ?1, current_spec_revision = ?2, resume_status = CASE WHEN ?1 = 'CANCEL_REQUESTED' THEN NULL ELSE resume_status END, updated_at = ?3, version = ?4 WHERE workspace_id = ?5 AND task_id = ?6 AND version = ?7",
            params![
                target.as_storage_str(),
                new_spec_revision.unwrap_or(view.task.current_spec_revision) as i64,
                commit.recorded_at,
                next_version as i64,
                commit.workspace_id,
                commit.task_id,
                commit.expected_task_version as i64,
            ],
        )
        .map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_task_version),
            actual: Some(version),
        });
    }
    if target == TaskStatus::CancelRequested && current == TaskStatus::PauseRequested {
        transaction
            .execute(
                "UPDATE task_control_requests SET status = 'SUPERSEDED', settled_at = ?1, version = version + 1 WHERE workspace_id = ?2 AND task_id = ?3 AND kind = 'PAUSE_REQUEST' AND status = 'PENDING'",
                params![commit.recorded_at, commit.workspace_id, commit.task_id],
            )
            .map_err(map_database_error)?;
    }
    let requested_by_json = serde_json::to_string(&commit.requested_by)
        .map_err(|_| StoreError::Integrity("requested_by serialization".into()))?;
    let result_ref_json = serde_json::to_string(&serde_json::json!({
        "classification": class_text,
        "message": commit.message,
        "task_spec_revision": new_spec_revision,
    }))
    .map_err(|_| StoreError::Integrity("result_ref serialization".into()))?;
    transaction
        .execute(
            "INSERT INTO task_control_requests(request_id, workspace_id, task_id, kind, status, expected_task_version, requested_by_json, payload_digest, result_ref_json, created_at, settled_at, version) VALUES (?1, ?2, ?3, 'STEERING', 'SETTLED', ?4, ?5, ?6, ?7, ?8, ?8, 1)",
            params![commit.request_id, commit.workspace_id, commit.task_id, commit.expected_task_version as i64, requested_by_json, commit.payload_digest, result_ref_json, commit.recorded_at],
        )
        .map_err(map_database_error)?;
    let mut event = commit.event.clone();
    if let Some(revision) = new_spec_revision {
        if let Some(payload) = event.payload.as_object_mut() {
            payload.insert(
                "task_spec_revision".to_owned(),
                serde_json::json!(revision),
            );
        }
    }
    let _event = {
        let task_snapshot = load_task_view(&transaction, &commit.workspace_id, &commit.task_id)?
            .ok_or(StoreError::NotFound)?
            .task;
        let state_ref = task_state_ref(blobs, &commit.workspace_id, &task_snapshot)?;
        insert_domain_event(&transaction, &event, &state_ref)?
    };
    let result = CommittedTaskControlRequest {
        request: load_control_request(&transaction, &commit.workspace_id, &commit.request_id)?
            .ok_or_else(|| StoreError::Integrity("steering request row missing after insert".into()))?,
        task_status: target,
        task_version: next_version,
        replayed: false,
    };
    dedup_insert(&transaction, &commit.principal_id, &commit.request_id, fingerprint, &result, &commit.recorded_at)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(result)
}

fn steer_trait_method() {}

fn confirm_cancelled_transaction(
    connection: &mut Connection,
    blobs: &Arc<dyn BlobStore>,
    commit: &storage_core::ConfirmCancelledCommit,
    fingerprint: &str,
) -> Result<CommittedTaskControlRequest, StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    if let Some(replayed) = dedup_lookup(&transaction, &commit.principal_id, &commit.request_id, fingerprint)? {
        return Ok(replayed);
    }
    let (current, version, _resume_status) = load_task_head(&transaction, &commit.workspace_id, &commit.task_id)?;
    if version != commit.expected_task_version {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_task_version),
            actual: Some(version),
        });
    }
    if current != TaskStatus::CancelRequested {
        let code = if current.is_terminal() {
            "TASK_TERMINAL"
        } else {
            "TASK_CANCEL_UNSAFE"
        };
        return Err(control_invalid(code));
    }
    // Settlement gates: every child Attempt terminal, no ACTIVE lease, and
    // no Effect still in an unsettled state. Anything else refuses with
    // TASK_CANCEL_UNSAFE and writes nothing (no fake CANCELLED).
    let open_attempts: i64 = transaction
        .query_row(
            "SELECT COUNT(*) FROM attempts WHERE task_id = ?1 AND status NOT IN ('COMPLETED','FAILED','ABANDONED','CANCELLED')",
            [&commit.task_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    let active_leases: i64 = transaction
        .query_row(
            "SELECT COUNT(*) FROM execution_leases WHERE task_id = ?1 AND state = 'ACTIVE'",
            [&commit.task_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    let open_effects: i64 = transaction
        .query_row(
            "SELECT COUNT(*) FROM effects WHERE task_id = ?1 AND state IN ('PROPOSED','STARTED','ACKNOWLEDGED','RECONCILING','AMBIGUOUS')",
            [&commit.task_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if open_attempts > 0 || active_leases > 0 || open_effects > 0 {
        return Err(control_invalid("TASK_CANCEL_UNSAFE"));
    }
    let settled_attempt_ids: Vec<String> = {
        let mut statement = transaction
            .prepare("SELECT attempt_id FROM attempts WHERE task_id = ?1 ORDER BY attempt_id")
            .map_err(map_database_error)?;
        let rows = statement
            .query_map([&commit.task_id], |row| row.get::<_, String>(0))
            .map_err(map_database_error)?;
        let mut ids = Vec::new();
        for row in rows {
            ids.push(row.map_err(map_database_error)?);
        }
        ids
    };
    let released_lease_ids: Vec<String> = {
        let mut statement = transaction
            .prepare("SELECT lease_id FROM execution_leases WHERE task_id = ?1 AND state IN ('RELEASED','EXPIRED','REVOKED') ORDER BY lease_id")
            .map_err(map_database_error)?;
        let rows = statement
            .query_map([&commit.task_id], |row| row.get::<_, String>(0))
            .map_err(map_database_error)?;
        let mut ids = Vec::new();
        for row in rows {
            ids.push(row.map_err(map_database_error)?);
        }
        ids
    };
    let next_version = version.checked_add(1).ok_or_else(|| StoreError::Integrity("Task version overflow".into()))?;
    let changed = transaction
        .execute(
            "UPDATE tasks SET status = 'CANCELLED', completed_at = ?1, resume_status = NULL, updated_at = ?1, version = ?2 WHERE workspace_id = ?3 AND task_id = ?4 AND version = ?5",
            params![commit.recorded_at, next_version as i64, commit.workspace_id, commit.task_id, commit.expected_task_version as i64],
        )
        .map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Conflict {
            expected: Some(commit.expected_task_version),
            actual: Some(version),
        });
    }
    // A cancel that reached settlement supersedes any still-PENDING pause.
    transaction
        .execute(
            "UPDATE task_control_requests SET status = 'SUPERSEDED', settled_at = ?1, version = version + 1 WHERE workspace_id = ?2 AND task_id = ?3 AND kind = 'PAUSE_REQUEST' AND status = 'PENDING'",
            params![commit.recorded_at, commit.workspace_id, commit.task_id],
        )
        .map_err(map_database_error)?;
    let requested_by_json = serde_json::to_string(&commit.requested_by)
        .map_err(|_| StoreError::Integrity("requested_by serialization".into()))?;
    let result_ref_json = serde_json::to_string(&serde_json::json!({
        "cancel_request_id": commit.cancel_request_id,
        "settled_attempt_ids": settled_attempt_ids,
        "released_lease_ids": released_lease_ids,
    }))
    .map_err(|_| StoreError::Integrity("result_ref serialization".into()))?;
    transaction
        .execute(
            "INSERT INTO task_control_requests(request_id, workspace_id, task_id, kind, status, expected_task_version, requested_by_json, payload_digest, result_ref_json, created_at, settled_at, version) VALUES (?1, ?2, ?3, 'CANCEL', 'SETTLED', ?4, ?5, ?6, ?7, ?8, ?8, 1)",
            params![commit.request_id, commit.workspace_id, commit.task_id, commit.expected_task_version as i64, requested_by_json, commit.payload_digest, result_ref_json, commit.recorded_at],
        )
        .map_err(map_database_error)?;
    let mut event = commit.event.clone();
    if let Some(payload) = event.payload.as_object_mut() {
        payload.insert(
            "settled_attempt_ids".to_owned(),
            serde_json::json!(settled_attempt_ids),
        );
        payload.insert(
            "released_lease_ids".to_owned(),
            serde_json::json!(released_lease_ids),
        );
    }
    let _event = {
        let task_snapshot = load_task_view(&transaction, &commit.workspace_id, &commit.task_id)?
            .ok_or(StoreError::NotFound)?
            .task;
        let state_ref = task_state_ref(blobs, &commit.workspace_id, &task_snapshot)?;
        insert_domain_event(&transaction, &event, &state_ref)?
    };
    let result = CommittedTaskControlRequest {
        request: load_control_request(&transaction, &commit.workspace_id, &commit.request_id)?
            .ok_or_else(|| StoreError::Integrity("cancel request row missing after insert".into()))?,
        task_status: TaskStatus::Cancelled,
        task_version: next_version,
        replayed: false,
    };
    dedup_insert(&transaction, &commit.principal_id, &commit.request_id, fingerprint, &result, &commit.recorded_at)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(result)
}
