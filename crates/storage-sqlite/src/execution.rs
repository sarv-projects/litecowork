//! SQLite execution authority. Caller snapshots are advisory only; each operation
//! reloads durable Task/Plan/Step/Runtime/Environment rows on the single writer.
//! Lead Attempt admission commits Attempt + ExecutionLease after Runtime has already
//! checked a Runtime-local IsolationAttestation outside this transaction. Child
//! Attempt admission, lease renew/release, and budget/grant producers remain closed.

use super::*;
use storage_core::{
    AdmitStepAttempt, AttemptAdmissionChecks, AttemptBudgetAdmission, AttemptState,
    BeginStepVerificationCommit, ChildAttemptAdmissionProofs, CommittedBeginStepVerification,
    CompleteVerifyingTaskCommit, CommittedCompleteVerifyingTask,
    ChildAttemptAdmissionSnapshot, DelegationProfileAdmissionProjection, ExecutionCheck,
    ExecutionLeaseCommand, ExecutionLeaseMutationSnapshot, ExpireExecutionLease,
    StepAttemptAdmissionSnapshot, StepAttemptStore,
};

struct ExpiryStateRefs {
    task: AggregateStateRef,
    step: AggregateStateRef,
    attempt: AggregateStateRef,
    lease: AggregateStateRef,
}

#[derive(Clone)]
pub struct SqliteStepAttemptStore {
    store: SqliteWorkspaceStore,
}

impl SqliteStepAttemptStore {
    pub fn new(store: SqliteWorkspaceStore) -> Self {
        Self { store }
    }

    fn run<T, F>(&self, operation: F) -> Result<T, StoreError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, StoreError> + Send + 'static,
    {
        let (reply, receive) = mpsc::channel();
        self.store.execute_command(
            Command::Operation {
                operation: Box::new(move |db| {
                    let _ = reply.send(operation(db));
                }),
            },
            receive,
        )
    }
}

impl StepAttemptStore for SqliteStepAttemptStore {
    fn child_attempt_admission_snapshot(
        &self,
        command: &AdmitStepAttempt,
    ) -> Result<ChildAttemptAdmissionSnapshot, StoreError> {
        let command = command.clone();
        self.run(move |connection| {
            let tx = connection.transaction().map_err(map_database_error)?;
            let snapshot = child_attempt_admission_snapshot(&tx, &command)?;
            tx.commit().map_err(map_database_error)?;
            Ok(snapshot)
        })
    }

    fn step_attempt_admission_snapshot(
        &self,
        command: &AdmitStepAttempt,
    ) -> Result<StepAttemptAdmissionSnapshot, StoreError> {
        let command = command.clone();
        self.run(move |connection| {
            let tx = connection.transaction().map_err(map_database_error)?;
            let result = admission_snapshot(&tx, &command)?;
            tx.commit().map_err(map_database_error)?;
            Ok(result)
        })
    }

    fn list_step_attempts(
        &self,
        workspace_id: &str,
        task_id: &str,
        limit: usize,
    ) -> Result<Vec<storage_core::AttemptRecord>, StoreError> {
        if !(1..=200).contains(&limit)
            || workspace_id.trim().is_empty()
            || workspace_id.len() > 256
            || workspace_id.chars().any(char::is_control)
            || task_id.trim().is_empty()
            || task_id.len() > 256
            || task_id.chars().any(char::is_control)
        {
            return Err(StoreError::Invalid(
                "Attempt page query is invalid".to_owned(),
            ));
        }
        let workspace = workspace_id.to_owned();
        let task = task_id.to_owned();
        self.run(move |connection| {
            let tx = connection.transaction().map_err(map_database_error)?;
            let exists: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM tasks WHERE workspace_id=?1 AND task_id=?2)",
                    params![workspace, task],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if !exists {
                return Err(StoreError::NotFound);
            }
            let mut statement = tx
                .prepare(
                    "SELECT a.attempt_id, a.task_id, a.step_id, a.parent_attempt_id, a.agent_binding_id, \
                     a.delegation_profile_id, a.delegation_profile_revision, a.agent_session_id, \
                     a.runtime_id, a.runtime_incarnation_id, a.environment_id, a.capability_grant_ids_json, \
                     a.execution_lease_id, a.failover_class, a.checkpoint_ref_json, a.status, \
                     a.failure_json, a.started_at, a.settled_at, a.created_at, a.version \
                     FROM attempts a JOIN tasks t ON t.task_id = a.task_id \
                     WHERE t.workspace_id = ?1 AND a.task_id = ?2 \
                     ORDER BY a.created_at ASC, a.attempt_id ASC LIMIT ?3",
                )
                .map_err(map_database_error)?;
            let rows = statement
                .query_map(params![workspace, task, limit as i64], attempt_from_row)
                .map_err(map_database_error)?;
            let records = rows
                .map(|row| row.map_err(map_database_error))
                .collect::<Result<Vec<_>, _>>()?;
            drop(statement);
            tx.commit().map_err(map_database_error)?;
            Ok(records)
        })
    }

    fn get_step_attempt(
        &self,
        workspace_id: &str,
        task_id: &str,
        attempt_id: &str,
    ) -> Result<Option<storage_core::AttemptRecord>, StoreError> {
        if workspace_id.trim().is_empty()
            || workspace_id.len() > 256
            || workspace_id.chars().any(char::is_control)
            || task_id.trim().is_empty()
            || task_id.len() > 256
            || task_id.chars().any(char::is_control)
            || attempt_id.trim().is_empty()
            || attempt_id.len() > 256
            || attempt_id.chars().any(char::is_control)
        {
            return Err(StoreError::Invalid(
                "Attempt get query is invalid".to_owned(),
            ));
        }
        let workspace = workspace_id.to_owned();
        let task = task_id.to_owned();
        let attempt = attempt_id.to_owned();
        self.run(move |connection| {
            let tx = connection.transaction().map_err(map_database_error)?;
            let exists: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM tasks WHERE workspace_id=?1 AND task_id=?2)",
                    params![workspace, task],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if !exists {
                return Err(StoreError::NotFound);
            }
            // load_attempt is keyed by task_id+attempt_id; Task ownership was checked above.
            let record = load_attempt(&tx, &task, &attempt)?;
            tx.commit().map_err(map_database_error)?;
            Ok(record)
        })
    }

    fn get_execution_lease(
        &self,
        workspace_id: &str,
        task_id: &str,
        lease_id: &str,
    ) -> Result<Option<storage_core::ExecutionLeaseRecord>, StoreError> {
        if workspace_id.trim().is_empty()
            || workspace_id.len() > 256
            || workspace_id.chars().any(char::is_control)
            || task_id.trim().is_empty()
            || task_id.len() > 256
            || task_id.chars().any(char::is_control)
            || lease_id.trim().is_empty()
            || lease_id.len() > 256
            || lease_id.chars().any(char::is_control)
        {
            return Err(StoreError::Invalid(
                "ExecutionLease get query is invalid".to_owned(),
            ));
        }
        let workspace = workspace_id.to_owned();
        let task = task_id.to_owned();
        let lease = lease_id.to_owned();
        self.run(move |connection| {
            let tx = connection.transaction().map_err(map_database_error)?;
            let exists: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM tasks WHERE workspace_id=?1 AND task_id=?2)",
                    params![workspace, task],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if !exists {
                return Err(StoreError::NotFound);
            }
            let record = load_lease(&tx, &lease)?;
            let Some(lease_row) = record else {
                tx.commit().map_err(map_database_error)?;
                return Ok(None);
            };
            if lease_row.task_id != task {
                tx.commit().map_err(map_database_error)?;
                return Ok(None);
            }
            let owned: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM execution_leases l \
                     JOIN attempts a ON a.attempt_id=l.attempt_id AND a.task_id=l.task_id \
                     JOIN tasks t ON t.task_id=a.task_id \
                     WHERE t.workspace_id=?1 AND l.lease_id=?2 AND l.task_id=?3)",
                    params![workspace, lease, task],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            tx.commit().map_err(map_database_error)?;
            Ok(if owned { Some(lease_row) } else { None })
        })
    }

    fn admit_step_attempt(
        &self,
        command: AdmitStepAttempt,
    ) -> Result<storage_core::CommittedStepAttempt, StoreError> {
        let command_for_read = command.clone();
        let preview = self.run(move |connection| {
            let tx = connection.transaction().map_err(map_database_error)?;
            let request_digest = admit_request_digest(&command_for_read)?;
            if let Some(committed) = load_admit_receipt(
                &tx,
                &command_for_read.owner_principal_id,
                &command_for_read.request_id,
                &request_digest,
            )? {
                tx.commit().map_err(map_database_error)?;
                return Ok(AdmitPreview::Replayed(committed));
            }
            let snapshot = admission_snapshot(&tx, &command_for_read)?;
            let child_snapshot = command_for_read
                .parent_attempt_id
                .as_ref()
                .map(|_| child_attempt_admission_snapshot(&tx, &command_for_read))
                .transpose()?;
            validate_admission_rows(&tx, &command_for_read, &snapshot)?;
            if let Some(child) = child_snapshot {
                let missing = storage_core::unproven_child_admission_gates(&child.proofs);
                if !missing.is_empty() {
                    return Err(StoreError::Invalid(format!(
                        "child Attempt admission denied; required durable proofs are missing or unconfirmed: {missing:?}"
                    )));
                }
                return Err(StoreError::Invalid(
                    "child Attempt admission denied; atomic grant, budget reservation, Attempt, lease, Step, event, and receipt writer is not implemented".to_owned(),
                ));
            }
            if !command_for_read.expected_budget_reservation_ids.is_empty() {
                return Err(StoreError::Invalid(
                    "Attempt admission refuses budget reservation IDs until a BudgetService producer is integrated".to_owned(),
                ));
            }
            let now = sqlite_now(&tx)?;
            tx.commit().map_err(map_database_error)?;
            Ok(AdmitPreview::Fresh {
                snapshot,
                request_digest,
                now,
            })
        })?;
        let (snapshot, request_digest, now) = match preview {
            AdmitPreview::Replayed(committed) => return Ok(committed),
            AdmitPreview::Fresh {
                snapshot,
                request_digest,
                now,
            } => (snapshot, request_digest, now),
        };
        let prepared = prepare_lead_admission_commit(&command, &snapshot, &now)?;
        let attempt_state = put_state(
            &self.store,
            &command.workspace_id,
            &prepared.attempt,
            "application/vnd.litecowork.attempt+json",
            prepared.attempt.version,
        )?;
        let lease_state = put_state(
            &self.store,
            &command.workspace_id,
            &prepared.lease,
            "application/vnd.litecowork.execution-lease+json",
            prepared.lease.version,
        )?;
        let step_state = put_state(
            &self.store,
            &command.workspace_id,
            &prepared.step,
            "application/vnd.litecowork.step+json",
            prepared.step.version,
        )?;
        let task_state = put_state(
            &self.store,
            &command.workspace_id,
            &prepared.task,
            "application/vnd.litecowork.task+json",
            prepared.task.version,
        )?;
        self.run(move |connection| {
            commit_lead_attempt_admission(
                connection,
                command,
                snapshot,
                prepared,
                request_digest,
                LeadAdmissionStateRefs {
                    attempt: attempt_state,
                    lease: lease_state,
                    step: step_state,
                    task: task_state,
                },
            )
        })
    }

    fn execution_lease_mutation_snapshot(
        &self,
        command: &ExecutionLeaseCommand,
    ) -> Result<ExecutionLeaseMutationSnapshot, StoreError> {
        let command = command.clone();
        self.run(move |connection| {
            let tx = connection.transaction().map_err(map_database_error)?;
            let result = lease_snapshot(&tx, &command)?;
            tx.commit().map_err(map_database_error)?;
            Ok(result)
        })
    }

    fn renew_execution_lease(
        &self,
        command: storage_core::RenewExecutionLease,
    ) -> Result<storage_core::CommittedExecutionLeaseMutation, StoreError> {
        self.run(move |connection| {
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate).map_err(map_database_error)?;
            let snapshot = lease_snapshot(&tx, &command.context)?;
            validate_lease_identity(&command.context, &snapshot)?;
            Err(StoreError::Invalid("lease renewal unavailable: authenticated private Runtime control receipt and lease aggregate-state/event commit are not integrated".to_owned()))
        })
    }

    fn release_execution_lease(
        &self,
        command: storage_core::ReleaseExecutionLease,
    ) -> Result<storage_core::CommittedExecutionLeaseMutation, StoreError> {
        self.run(move |connection| {
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate).map_err(map_database_error)?;
            let snapshot = lease_snapshot(&tx, &command.context)?;
            validate_lease_identity(&command.context, &snapshot)?;
            Err(StoreError::Invalid("lease release unavailable: process quiescence, Invocation settlement, Effect reconciliation and private Runtime control proofs are not integrated".to_owned()))
        })
    }

    fn list_expired_execution_leases(
        &self,
        owner_principal_id: &str,
        workspace_id: &str,
        recovery_runtime_id: &str,
        recovery_runtime_incarnation_id: &str,
        limit: usize,
    ) -> Result<Vec<storage_core::ExpiredExecutionLeaseCandidate>, StoreError> {
        let owner_principal_id = owner_principal_id.to_owned();
        let workspace_id = workspace_id.to_owned();
        let recovery_runtime_id = recovery_runtime_id.to_owned();
        let recovery_runtime_incarnation_id = recovery_runtime_incarnation_id.to_owned();
        self.run(move |connection| {
            if limit == 0 || limit > 256 {
                return Err(StoreError::Invalid("execution recovery page size is invalid".to_owned()));
            }
            let tx = connection.transaction().map_err(map_database_error)?;
            let now = sqlite_now(&tx)?;
            let authorized: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM workspaces w JOIN runtime_workspace_bindings b ON b.workspace_id = w.workspace_id AND b.runtime_id = ?3 AND b.status = 'ACTIVE' AND b.revoked_at IS NULL JOIN runtimes r ON r.runtime_id = b.runtime_id AND r.current_incarnation_id = ?4 JOIN runtime_incarnations i ON i.runtime_id = r.runtime_id AND i.runtime_incarnation_id = r.current_incarnation_id WHERE w.workspace_id = ?1 AND w.owner_principal_id = ?2 AND w.status = 'ACTIVE' AND r.trust_zone = 'PERSONAL_DEVICE' AND ((r.availability = 'ONLINE' AND i.recovery_state = 'READY') OR (r.availability = 'DEGRADED' AND i.recovery_state = 'DEGRADED')) AND EXISTS(SELECT 1 FROM json_each(r.roles_json) rr WHERE rr.value = 'OPERATOR_ENDPOINT') AND EXISTS(SELECT 1 FROM json_each(b.roles_json) br WHERE br.value = 'EXECUTOR'))",
                params![workspace_id, owner_principal_id, recovery_runtime_id, recovery_runtime_incarnation_id],
                |row| row.get(0),
            ).map_err(map_database_error)?;
            if !authorized { return Err(StoreError::Invalid("current Runtime is not authorized to recover this Workspace".to_owned())); }
            let mut statement = tx.prepare(
                "SELECT t.workspace_id, t.task_id, s.step_id, a.attempt_id, l.lease_id,
                        t.version, s.version, a.version, l.version
                 FROM execution_leases l
                 JOIN tasks t ON t.task_id = l.task_id AND t.workspace_id = ?1 AND t.status = 'RUNNING'
                 JOIN steps s ON s.task_id = t.task_id AND s.step_id = l.step_id
                 JOIN attempts a ON a.task_id = t.task_id AND a.attempt_id = l.attempt_id
                 JOIN workspaces w ON w.workspace_id = t.workspace_id AND w.owner_principal_id = ?2 AND w.status = 'ACTIVE'
                 WHERE l.state IN ('ACTIVE', 'RELEASING') AND julianday(l.expires_at) <= julianday(?3)
                   AND s.current_attempt_id = a.attempt_id AND s.status IN ('RUNNING', 'WAITING_USER', 'VERIFYING')
                   AND a.status IN ('CREATED', 'PREPARING', 'RUNNING', 'WAITING_APPROVAL', 'WAITING_RESOURCE', 'CHECKPOINTING')
                 ORDER BY l.expires_at ASC, l.lease_id ASC LIMIT ?4",
            ).map_err(map_database_error)?;
            let rows = statement.query_map(
                params![workspace_id, owner_principal_id, now, to_sql_i64(limit as u64, "execution recovery page size")?],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?, row.get::<_, String>(4)?, row.get::<_, i64>(5)?, row.get::<_, i64>(6)?, row.get::<_, i64>(7)?, row.get::<_, i64>(8)?)),
            ).map_err(map_database_error)?;
            let candidates = rows.map(|row| {
                let (workspace_id, task_id, step_id, attempt_id, lease_id, task_version, step_version, attempt_version, lease_version) = row.map_err(map_database_error)?;
                Ok(storage_core::ExpiredExecutionLeaseCandidate {
                    workspace_id, task_id, step_id, attempt_id, lease_id,
                    task_version: from_sql_i64(task_version, "Task version")?,
                    step_version: from_sql_i64(step_version, "Step version")?,
                    attempt_version: from_sql_i64(attempt_version, "Attempt version")?,
                    lease_version: from_sql_i64(lease_version, "ExecutionLease version")?,
                })
            }).collect::<Result<Vec<_>, StoreError>>()?;
            drop(statement);
            tx.commit().map_err(map_database_error)?;
            Ok(candidates)
        })
    }

    fn begin_step_verification(
        &self,
        commit: BeginStepVerificationCommit,
    ) -> Result<CommittedBeginStepVerification, StoreError> {
        let workspace_id = commit.workspace_id.clone();
        let task_id = commit.task_id.clone();
        let attempt_id = commit.attempt_id.clone();
        let step_id = commit.step_id.clone();
        let current_attempt = self
            .get_step_attempt(&workspace_id, &task_id, &attempt_id)?
            .ok_or(StoreError::NotFound)?;
        if current_attempt.status != AttemptState::Running
            || current_attempt.version != commit.expected_attempt_version
            || current_attempt.step_id != step_id
        {
            return Err(StoreError::Conflict {
                expected: Some(commit.expected_attempt_version),
                actual: Some(current_attempt.version),
            });
        }
        let lease_id = current_attempt
            .execution_lease_id
            .clone()
            .ok_or_else(|| StoreError::Integrity("attempt has no execution lease".into()))?;
        let task_view = self
            .store
            .get_task(&workspace_id, &task_id)?
            .ok_or(StoreError::NotFound)?;
        if task_view.task.version != commit.expected_task_version
            || task_view.task.status != "RUNNING"
        {
            return Err(StoreError::Conflict {
                expected: Some(commit.expected_task_version),
                actual: Some(task_view.task.version),
            });
        }
        let plan_revision = task_view.task.current_plan_revision.ok_or_else(|| {
            StoreError::Integrity("task has no accepted plan revision".into())
        })?;
        use storage_core::TaskStore as _;
        let steps = self
            .store
            .list_steps(&workspace_id, &task_id, Some(plan_revision))?;
        let current_step = steps
            .iter()
            .find(|step| step.step_id == step_id)
            .cloned()
            .ok_or(StoreError::NotFound)?;
        if current_step.status != "RUNNING"
            || current_step.version != commit.expected_step_version
            || current_step.current_attempt_id.as_deref() != Some(attempt_id.as_str())
        {
            return Err(StoreError::Conflict {
                expected: Some(commit.expected_step_version),
                actual: Some(current_step.version),
            });
        }
        let task_transitioned = steps.iter().all(|step| {
            step.step_id == step_id
                || matches!(step.status.as_str(), "VERIFYING" | "COMPLETED")
        });
        if task_transitioned != commit.task_event.is_some() {
            return Err(StoreError::Invalid(
                "task verification transition expectation is inconsistent".into(),
            ));
        }

        let mut next_attempt = current_attempt.clone();
        next_attempt.status = AttemptState::Completed;
        next_attempt.settled_at = Some(commit.occurred_at.clone());
        next_attempt.version = next_attempt
            .version
            .checked_add(1)
            .ok_or(StoreError::Integrity("attempt version overflow".into()))?;
        let mut next_step = current_step.clone();
        next_step.status = "VERIFYING".to_owned();
        next_step.updated_at = commit.occurred_at.clone();
        next_step.version = next_step
            .version
            .checked_add(1)
            .ok_or(StoreError::Integrity("step version overflow".into()))?;
        let mut next_task = task_view.task.clone();
        if task_transitioned {
            next_task.status = "VERIFYING".to_owned();
            next_task.updated_at = commit.occurred_at.clone();
            next_task.version = next_task
                .version
                .checked_add(1)
                .ok_or(StoreError::Integrity("task version overflow".into()))?;
        }

        if commit.attempt_event.workspace_id != workspace_id
            || commit.attempt_event.schema_version != 1
            || commit.attempt_event.entity_type != "Attempt"
            || commit.attempt_event.entity_id != attempt_id
            || commit.attempt_event.event_type != "attempt.status.changed.v1"
            || commit.attempt_event.entity_revision != next_attempt.version
            || commit.attempt_event.payload
                != json!({
                    "attempt_id": attempt_id,
                    "from": "RUNNING",
                    "to": "COMPLETED",
                    "reason_code": "EXECUTION_COMPLETED",
                    "aggregate_version": next_attempt.version,
                })
            || commit.step_event.workspace_id != workspace_id
            || commit.step_event.schema_version != 1
            || commit.step_event.entity_type != "Step"
            || commit.step_event.entity_id != step_id
            || commit.step_event.event_type != "step.status.changed.v1"
            || commit.step_event.entity_revision != next_step.version
            || commit.step_event.payload
                != json!({
                    "step_id": step_id,
                    "task_id": task_id,
                    "from": "RUNNING",
                    "to": "VERIFYING",
                    "reason_code": "ATTEMPT_COMPLETED",
                    "aggregate_version": next_step.version,
                })
        {
            return Err(StoreError::Invalid(
                "begin-verification attempt/step events are inconsistent".into(),
            ));
        }
        if let Some(task_event) = &commit.task_event {
            if task_event.workspace_id != workspace_id
                || task_event.schema_version != 1
                || task_event.entity_type != "Task"
                || task_event.entity_id != task_id
                || task_event.event_type != "task.status.changed.v1"
                || task_event.entity_revision != next_task.version
                || task_event.payload
                    != json!({
                        "task_id": task_id,
                        "from": "RUNNING",
                        "to": "VERIFYING",
                        "reason_code": "ALL_STEPS_VERIFYING",
                        "aggregate_version": next_task.version,
                    })
            {
                return Err(StoreError::Invalid(
                    "begin-verification task event is inconsistent".into(),
                ));
            }
        }

        let attempt_state = put_state(
            &self.store,
            &workspace_id,
            &next_attempt,
            "application/vnd.litecowork.attempt+json",
            next_attempt.version,
        )?;
        let step_state = put_state(
            &self.store,
            &workspace_id,
            &next_step,
            "application/vnd.litecowork.step+json",
            next_step.version,
        )?;
        let task_state = if task_transitioned {
            Some(put_state(
                &self.store,
                &workspace_id,
                &next_task,
                "application/vnd.litecowork.task+json",
                next_task.version,
            )?)
        } else {
            None
        };
        let request_digest = digest(&canonical_json(&json!({
            "operation": "step-attempt.begin-verification.v1",
            "request": commit.request_payload,
            "workspace_id": workspace_id,
            "task_id": task_id,
            "step_id": step_id,
            "attempt_id": attempt_id,
            "expected_task_version": commit.expected_task_version,
            "expected_step_version": commit.expected_step_version,
            "expected_attempt_version": commit.expected_attempt_version,
        }))?);
        let result = self.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            let prior: Option<(String, Option<String>, Option<String>)> = tx
                .query_row(
                    "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
                    params![commit.principal_id, commit.request_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .map_err(map_database_error)?;
            if let Some((prior_digest, response_json, response_digest)) = prior {
                if prior_digest != request_digest {
                    return Err(StoreError::Conflict {
                        expected: None,
                        actual: None,
                    });
                }
                let response_json = response_json.ok_or_else(|| {
                    StoreError::Integrity("begin-verification idempotency receipt is incomplete".into())
                })?;
                if response_digest.as_deref() != Some(digest(response_json.as_bytes()).as_str()) {
                    return Err(StoreError::Integrity(
                        "begin-verification idempotency response digest does not match".into(),
                    ));
                }
                let mut replayed: CommittedBeginStepVerification =
                    serde_json::from_str(&response_json)
                        .map_err(|error| StoreError::Integrity(error.to_string()))?;
                replayed.replayed = true;
                return Ok(replayed);
            }
            if tx
                .execute(
                    "UPDATE execution_leases SET state='RELEASED', version=version+1 WHERE lease_id=?1 AND task_id=?2 AND attempt_id=?3 AND state='ACTIVE'",
                    params![lease_id, task_id, attempt_id],
                )
                .map_err(map_database_error)?
                != 1
            {
                return Err(StoreError::Conflict {
                    expected: None,
                    actual: None,
                });
            }
            if tx
                .execute(
                    "UPDATE attempts SET status='COMPLETED', settled_at=?1, version=?2 WHERE task_id=?3 AND attempt_id=?4 AND status='RUNNING' AND version=?5",
                    params![
                        commit.occurred_at,
                        to_sql_i64(next_attempt.version, "Attempt version")?,
                        task_id,
                        attempt_id,
                        to_sql_i64(commit.expected_attempt_version, "Attempt version")?,
                    ],
                )
                .map_err(map_database_error)?
                != 1
            {
                return Err(StoreError::Conflict {
                    expected: Some(commit.expected_attempt_version),
                    actual: None,
                });
            }
            insert_domain_event(&tx, commit.attempt_event, attempt_state)?;
            if tx
                .execute(
                    "UPDATE steps SET status='VERIFYING', updated_at=?1, version=?2 WHERE task_id=?3 AND step_id=?4 AND status='RUNNING' AND version=?5 AND current_attempt_id=?6",
                    params![
                        commit.occurred_at,
                        to_sql_i64(next_step.version, "Step version")?,
                        task_id,
                        step_id,
                        to_sql_i64(commit.expected_step_version, "Step version")?,
                        attempt_id,
                    ],
                )
                .map_err(map_database_error)?
                != 1
            {
                return Err(StoreError::Conflict {
                    expected: Some(commit.expected_step_version),
                    actual: None,
                });
            }
            insert_domain_event(&tx, commit.step_event, step_state)?;
            if task_transitioned {
                if tx
                    .execute(
                        "UPDATE tasks SET status='VERIFYING', updated_at=?1, version=?2 WHERE workspace_id=?3 AND task_id=?4 AND status='RUNNING' AND version=?5",
                        params![
                            commit.occurred_at,
                            to_sql_i64(next_task.version, "Task version")?,
                            workspace_id,
                            task_id,
                            to_sql_i64(commit.expected_task_version, "Task version")?,
                        ],
                    )
                    .map_err(map_database_error)?
                    != 1
                {
                    return Err(StoreError::Conflict {
                        expected: Some(commit.expected_task_version),
                        actual: None,
                    });
                }
                insert_domain_event(
                    &tx,
                    commit.task_event.clone().expect("task event present"),
                    task_state.expect("task state present"),
                )?;
            }
            let committed = CommittedBeginStepVerification {
                attempt: next_attempt.clone(),
                step: next_step.clone(),
                task_version: next_task.version,
                task_transitioned,
                replayed: false,
            };
            let response_json = String::from_utf8(canonical_json(&committed)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?;
            tx.execute(
                "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at) VALUES (?1,?2,?3,?4,?5,?6,NULL)",
                params![
                    commit.principal_id,
                    commit.request_id,
                    request_digest,
                    response_json,
                    digest(response_json.as_bytes()),
                    commit.occurred_at,
                ],
            )
            .map_err(map_database_error)?;
            tx.commit().map_err(map_database_error)?;
            Ok(committed)
        })?;
        Ok(result)
    }    fn complete_verifying_task(
        &self,
        commit: CompleteVerifyingTaskCommit,
    ) -> Result<CommittedCompleteVerifyingTask, StoreError> {
        use storage_core::TaskStore as _;

        let workspace_id = commit.workspace_id.clone();
        let task_id = commit.task_id.clone();
        let task_view = self
            .store
            .get_task(&workspace_id, &task_id)?
            .ok_or(StoreError::NotFound)?;
        if task_view.task.status != "VERIFYING"
            || task_view.task.version != commit.expected_task_version
        {
            return Err(StoreError::Conflict {
                expected: Some(commit.expected_task_version),
                actual: Some(task_view.task.version),
            });
        }
        let plan_revision = task_view.task.current_plan_revision.ok_or_else(|| {
            StoreError::Integrity("task has no accepted plan revision".into())
        })?;
        let mut steps = self
            .store
            .list_steps(&workspace_id, &task_id, Some(plan_revision))?;
        if steps
            .iter()
            .any(|step| !matches!(step.status.as_str(), "VERIFYING" | "COMPLETED"))
        {
            return Err(StoreError::Invalid(
                "task steps are not settled for completion".into(),
            ));
        }
        steps.sort_by(|left, right| left.step_id.cmp(&right.step_id));
        let verifying: Vec<StepRecord> = steps
            .iter()
            .filter(|step| step.status == "VERIFYING")
            .cloned()
            .collect();
        if commit.step_events.len() != verifying.len() {
            return Err(StoreError::Invalid(
                "completion step events do not match VERIFYING steps".into(),
            ));
        }
        let spec = self
            .store
            .list_task_spec_revisions(&workspace_id, &task_id)?
            .into_iter()
            .find(|spec| spec.revision == task_view.task.current_spec_revision)
            .ok_or(StoreError::NotFound)?;
        let mandatory_ids: Vec<String> = spec
            .acceptance_criteria
            .iter()
            .filter(|criterion| criterion.get("mandatory") != Some(&Value::Bool(false)))
            .filter_map(|criterion| {
                criterion
                    .get("criterion_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .collect();

        let mut next_steps: Vec<StepRecord> = Vec::new();
        let mut step_states = Vec::new();
        for step in &verifying {
            let mut next = step.clone();
            next.status = "COMPLETED".to_owned();
            next.updated_at = commit.occurred_at.clone();
            next.version = next
                .version
                .checked_add(1)
                .ok_or(StoreError::Integrity("step version overflow".into()))?;
            step_states.push(put_state(
                &self.store,
                &workspace_id,
                &next,
                "application/vnd.litecowork.step+json",
                next.version,
            )?);
            next_steps.push(next);
        }
        let mut next_task = task_view.task.clone();
        next_task.status = "COMPLETED".to_owned();
        next_task.completed_at = Some(commit.occurred_at.clone());
        next_task.updated_at = commit.occurred_at.clone();
        next_task.version = next_task
            .version
            .checked_add(1)
            .ok_or(StoreError::Integrity("task version overflow".into()))?;
        let task_state = put_state(
            &self.store,
            &workspace_id,
            &next_task,
            "application/vnd.litecowork.task+json",
            next_task.version,
        )?;
        let request_digest = digest(&canonical_json(&json!({
            "operation": "step-attempt.complete-verifying-task.v1",
            "request": commit.request_payload,
            "workspace_id": workspace_id,
            "task_id": task_id,
            "expected_task_version": commit.expected_task_version,
        }))?);
        let completed_step_ids: Vec<String> =
            next_steps.iter().map(|step| step.step_id.clone()).collect();
        self.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            let prior: Option<(String, Option<String>, Option<String>)> = tx
                .query_row(
                    "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
                    params![commit.principal_id, commit.request_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .map_err(map_database_error)?;
            if let Some((prior_digest, response_json, response_digest)) = prior {
                if prior_digest != request_digest {
                    return Err(StoreError::Conflict {
                        expected: None,
                        actual: None,
                    });
                }
                let response_json = response_json.ok_or_else(|| {
                    StoreError::Integrity("completion idempotency receipt is incomplete".into())
                })?;
                if response_digest.as_deref() != Some(digest(response_json.as_bytes()).as_str()) {
                    return Err(StoreError::Integrity(
                        "completion idempotency response digest does not match".into(),
                    ));
                }
                let mut replayed: CommittedCompleteVerifyingTask =
                    serde_json::from_str(&response_json)
                        .map_err(|error| StoreError::Integrity(error.to_string()))?;
                replayed.replayed = true;
                return Ok(replayed);
            }
            let (task_status, task_version): (String, i64) = tx
                .query_row(
                    "SELECT status, version FROM tasks WHERE workspace_id=?1 AND task_id=?2",
                    params![workspace_id, task_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .map_err(map_database_error)?;
            if task_status != "VERIFYING"
                || from_sql_i64(task_version, "Task version")? != commit.expected_task_version
            {
                return Err(StoreError::Conflict {
                    expected: Some(commit.expected_task_version),
                    actual: Some(from_sql_i64(task_version, "Task version")?),
                });
            }
            for criterion_id in &mandatory_ids {
                let passed: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM verification_runs WHERE task_id=?1 AND criterion_id=?2 AND task_spec_revision=?3 AND status='PASSED')",
                    params![task_id, criterion_id, to_sql_i64(spec.revision, "TaskSpec revision")?],
                    |row| row.get(0),
                ).map_err(map_database_error)?;
                if !passed {
                    return Err(StoreError::Invalid(format!(
                        "mandatory criterion {criterion_id} has no PASSED VerificationRun"
                    )));
                }
            }
            let open_effects: i64 = tx.query_row(
                "SELECT COUNT(*) FROM effects WHERE task_id=?1 AND state NOT IN ('VERIFIED','FAILED')",
                params![task_id],
                |row| row.get(0),
            ).map_err(map_database_error)?;
            if open_effects != 0 {
                return Err(StoreError::Invalid(
                    "task has nonterminal Effects blocking completion".into(),
                ));
            }
            let open_attempts: i64 = tx.query_row(
                "SELECT COUNT(*) FROM attempts WHERE task_id=?1 AND status NOT IN ('COMPLETED','FAILED','ABANDONED','CANCELLED')",
                params![task_id],
                |row| row.get(0),
            ).map_err(map_database_error)?;
            if open_attempts != 0 {
                return Err(StoreError::Invalid(
                    "task has nonterminal Attempts blocking completion".into(),
                ));
            }
            let pending_approvals: i64 = tx.query_row(
                "SELECT COUNT(*) FROM approvals WHERE task_id=?1 AND status='PENDING'",
                params![task_id],
                |row| row.get(0),
            ).map_err(map_database_error)?;
            if pending_approvals != 0 {
                return Err(StoreError::Invalid(
                    "task has pending Approvals blocking completion".into(),
                ));
            }
            for ((step, event), state_ref) in verifying
                .iter()
                .zip(commit.step_events.iter())
                .zip(step_states.iter())
            {
                if event.workspace_id != workspace_id
                    || event.schema_version != 1
                    || event.entity_type != "Step"
                    || event.entity_id != step.step_id
                    || event.event_type != "step.status.changed.v1"
                    || event.payload
                        != json!({
                            "step_id": step.step_id,
                            "task_id": task_id,
                            "from": "VERIFYING",
                            "to": "COMPLETED",
                            "reason_code": "CRITERIA_VERIFIED",
                            "aggregate_version": step.version + 1,
                        })
                {
                    return Err(StoreError::Invalid(
                        "completion step event is inconsistent".into(),
                    ));
                }
                if tx
                    .execute(
                        "UPDATE steps SET status='COMPLETED', updated_at=?1, version=?2 WHERE task_id=?3 AND step_id=?4 AND status='VERIFYING' AND version=?5",
                        params![
                            commit.occurred_at,
                            to_sql_i64(step.version + 1, "Step version")?,
                            task_id,
                            step.step_id,
                            to_sql_i64(step.version, "Step version")?,
                        ],
                    )
                    .map_err(map_database_error)?
                    != 1
                {
                    return Err(StoreError::Conflict {
                        expected: Some(step.version),
                        actual: None,
                    });
                }
                insert_domain_event(&tx, event.clone(), state_ref.clone())?;
            }
            if commit.task_event.workspace_id != workspace_id
                || commit.task_event.schema_version != 1
                || commit.task_event.entity_type != "Task"
                || commit.task_event.entity_id != task_id
                || commit.task_event.event_type != "task.status.changed.v1"
                || commit.task_event.payload
                    != json!({
                        "task_id": task_id,
                        "from": "VERIFYING",
                        "to": "COMPLETED",
                        "reason_code": "ALL_CRITERIA_VERIFIED",
                        "aggregate_version": next_task.version,
                    })
            {
                return Err(StoreError::Invalid(
                    "completion task event is inconsistent".into(),
                ));
            }
            if tx
                .execute(
                    "UPDATE tasks SET status='COMPLETED', completed_at=?1, updated_at=?1, version=?2 WHERE workspace_id=?3 AND task_id=?4 AND status='VERIFYING' AND version=?5",
                    params![
                        commit.occurred_at,
                        to_sql_i64(next_task.version, "Task version")?,
                        workspace_id,
                        task_id,
                        to_sql_i64(commit.expected_task_version, "Task version")?,
                    ],
                )
                .map_err(map_database_error)?
                != 1
            {
                return Err(StoreError::Conflict {
                    expected: Some(commit.expected_task_version),
                    actual: None,
                });
            }
            insert_domain_event(&tx, commit.task_event, task_state)?;
            let committed = CommittedCompleteVerifyingTask {
                task_version: next_task.version,
                completed_step_ids: completed_step_ids.clone(),
                replayed: false,
            };
            let response_json = String::from_utf8(canonical_json(&committed)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?;
            tx.execute(
                "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at) VALUES (?1,?2,?3,?4,?5,?6,NULL)",
                params![
                    commit.principal_id,
                    commit.request_id,
                    request_digest,
                    response_json,
                    digest(response_json.as_bytes()),
                    commit.occurred_at,
                ],
            )
            .map_err(map_database_error)?;
            tx.commit().map_err(map_database_error)?;
            Ok(committed)
        })
    }    fn expire_execution_lease(
        &self,
        mut command: ExpireExecutionLease,
    ) -> Result<storage_core::CommittedExecutionLeaseMutation, StoreError> {
        canonicalize_recovery_events(&mut command)?;
        let command_for_read = command.clone();
        let current =
            self.run(move |connection| load_expiry_material(connection, &command_for_read))?;
        // Authoritative content blobs are written and verified before opening the
        // SQLite transaction. A losing CAS leaves only unreferenced GC candidates.
        let updated = current.updated(command.events.lease.recorded_at.clone())?;
        let task_state = put_state(
            &self.store,
            &command.workspace_id,
            &updated.task_snapshot,
            "application/vnd.litecowork.task+json",
            updated.task.version,
        )?;
        let step_state = put_state(
            &self.store,
            &command.workspace_id,
            &updated.step,
            "application/vnd.litecowork.step+json",
            updated.step.version,
        )?;
        let attempt_state = put_state(
            &self.store,
            &command.workspace_id,
            &updated.attempt,
            "application/vnd.litecowork.attempt+json",
            updated.attempt.version,
        )?;
        let lease_state = put_state(
            &self.store,
            &command.workspace_id,
            &updated.lease,
            "application/vnd.litecowork.execution-lease+json",
            updated.lease.version,
        )?;
        self.run(move |connection| {
            expire_transaction(
                connection,
                command,
                current,
                updated,
                ExpiryStateRefs {
                    task: task_state,
                    step: step_state,
                    attempt: attempt_state,
                    lease: lease_state,
                },
            )
        })
    }
}

#[derive(Clone)]
struct ExpiryMaterial {
    task: storage_core::TaskRecord,
    task_spec: storage_core::TaskSpecRevisionRecord,
    plan: storage_core::PlanRevisionRecord,
    steps: Vec<storage_core::StepRecord>,
    step: storage_core::StepRecord,
    attempt: storage_core::AttemptRecord,
    lease: storage_core::ExecutionLeaseRecord,
}

#[derive(Clone)]
struct ExpiryCommitMaterial {
    task_snapshot: storage_core::TaskAggregateSnapshot,
    task: storage_core::TaskRecord,
    step: storage_core::StepRecord,
    attempt: storage_core::AttemptRecord,
    lease: storage_core::ExecutionLeaseRecord,
}

impl ExpiryMaterial {
    fn updated(&self, at: String) -> Result<ExpiryCommitMaterial, StoreError> {
        let mut task = self.task.clone();
        let mut step = self.step.clone();
        let mut attempt = self.attempt.clone();
        let mut lease = self.lease.clone();
        task.status = "BLOCKED".to_owned();
        task.updated_at = at.clone();
        task.version = task
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Integrity("Task version exhausted".to_owned()))?;
        let blocker_id = format!("lease-expired:{}", lease.lease_id);
        let blocker = json!({
            "blocker_id": blocker_id,
            "code": "STALE_FENCE",
            "safe_message": "A worker lease expired. Its external effects must be reconciled before this Step can continue.",
            "resolution_hint": "Review the task's unresolved effects and resume after their state is confirmed.",
            "created_at": at,
        });
        if !task
            .blocking_conditions
            .iter()
            .any(|existing| existing.get("blocker_id") == blocker.get("blocker_id"))
        {
            task.blocking_conditions.push(blocker);
        }
        step.status = "BLOCKED".to_owned();
        step.updated_at = at.clone();
        step.version = step
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Integrity("Step version exhausted".to_owned()))?;
        attempt.status = storage_core::AttemptState::Abandoned;
        attempt.settled_at = Some(at.clone());
        attempt.failure = Some(json!({"reason_code":"LEASE_EXPIRED","recovery_required":true}));
        attempt.version = attempt
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Integrity("Attempt version exhausted".to_owned()))?;
        lease.state = storage_core::ExecutionLeaseState::Expired;
        lease.version = lease
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Integrity("ExecutionLease version exhausted".to_owned()))?;
        let mut steps = self.steps.clone();
        let Some(slot) = steps
            .iter_mut()
            .find(|candidate| candidate.step_id == step.step_id)
        else {
            return Err(StoreError::Integrity(
                "expired Step is absent from its current PlanRevision".to_owned(),
            ));
        };
        *slot = step.clone();
        let task_snapshot = storage_core::TaskAggregateSnapshot {
            task: task.clone(),
            current_spec_revision: self.task_spec.clone(),
            current_plan_revision: Some(self.plan.clone()),
            current_steps: steps,
        };
        Ok(ExpiryCommitMaterial {
            task_snapshot,
            task,
            step,
            attempt,
            lease,
        })
    }
}


fn attempt_private_provider_kind() -> &'static str {
    #[cfg(windows)]
    {
        "local-windows-job-object"
    }
    #[cfg(not(windows))]
    {
        "local-bubblewrap"
    }
}

fn load_expiry_material(
    connection: &Connection,
    command: &ExpireExecutionLease,
) -> Result<ExpiryMaterial, StoreError> {
    let task_view = load_task_view(connection, &command.workspace_id, &command.task_id)?
        .ok_or(StoreError::NotFound)?;
    let plan_revision = task_view.task.current_plan_revision.ok_or_else(|| {
        StoreError::Invalid("expired Attempt Task has no current PlanRevision".to_owned())
    })?;
    let plan = list_plan_revisions(connection, &command.workspace_id, &command.task_id)?
        .into_iter()
        .find(|candidate| candidate.revision == plan_revision)
        .ok_or_else(|| StoreError::Integrity("current PlanRevision is missing".to_owned()))?;
    let steps = list_steps(
        connection,
        &command.workspace_id,
        &command.task_id,
        Some(plan_revision),
    )?;
    let step = steps
        .iter()
        .find(|candidate| candidate.step_id == command.step_id)
        .cloned()
        .ok_or(StoreError::NotFound)?;
    let attempt = load_attempt(connection, &command.task_id, &command.attempt_id)?
        .ok_or(StoreError::NotFound)?;
    let lease = load_lease(connection, &command.lease_id)?.ok_or(StoreError::NotFound)?;
    Ok(ExpiryMaterial {
        task: task_view.task,
        task_spec: task_view.current_spec_revision,
        plan,
        steps,
        step,
        attempt,
        lease,
    })
}

fn put_state<T: serde::Serialize>(
    store: &SqliteWorkspaceStore,
    workspace_id: &str,
    value: &T,
    media_type: &str,
    revision: u64,
) -> Result<AggregateStateRef, StoreError> {
    let bytes = canonical_json(value)?;
    let blob = store.inner.blobs.put(
        workspace_id,
        BlobPurpose::AggregateState,
        &bytes,
        media_type,
    )?;
    if blob.size_bytes != bytes.len() as u64
        || store
            .inner
            .blobs
            .get(workspace_id, BlobPurpose::AggregateState, &blob)?
            != bytes
    {
        return Err(StoreError::Integrity(
            "execution aggregate-state blob failed verification".to_owned(),
        ));
    }
    Ok(AggregateStateRef {
        blob,
        entity_revision: revision,
        record_schema_version: 1,
    })
}

fn canonicalize_recovery_events(command: &mut ExpireExecutionLease) -> Result<(), StoreError> {
    let events = [
        &mut command.events.lease,
        &mut command.events.attempt,
        &mut command.events.step,
        &mut command.events.task,
    ];
    let mut ids = std::collections::HashSet::new();
    for event in events {
        if event.origin_runtime_id != command.recovery_runtime_id
            || event.event_id.trim().is_empty()
            || event.event_id.len() > 256
            || event.event_id.chars().any(char::is_control)
            || event.correlation_id.trim().is_empty()
            || event.correlation_id.len() > 256
            || event.correlation_id.chars().any(char::is_control)
            || !ids.insert(event.event_id.clone())
        {
            return Err(StoreError::Invalid(
                "lease expiry event context is invalid".to_owned(),
            ));
        }
        validate_timestamp(&event.hlc_timestamp)?;
        if let Some(causation_id) = &event.causation_id
            && (causation_id.trim().is_empty()
                || causation_id.len() > 256
                || causation_id.chars().any(char::is_control))
        {
            return Err(StoreError::Invalid(
                "lease expiry event causation ID is invalid".to_owned(),
            ));
        }
        event.recorded_at = canonicalize_utc_timestamp(&event.recorded_at)?;
    }
    let base = &command.events.lease;
    if [
        &command.events.attempt,
        &command.events.step,
        &command.events.task,
    ]
    .iter()
    .any(|event| {
        event.correlation_id != base.correlation_id
            || event.hlc_timestamp != base.hlc_timestamp
            || event.recorded_at != base.recorded_at
    }) {
        return Err(StoreError::Invalid(
            "lease expiry events must share one canonical transaction time and correlation"
                .to_owned(),
        ));
    }
    Ok(())
}

fn expire_transaction(
    connection: &mut Connection,
    command: ExpireExecutionLease,
    expected: ExpiryMaterial,
    updated: ExpiryCommitMaterial,
    state_refs: ExpiryStateRefs,
) -> Result<storage_core::CommittedExecutionLeaseMutation, StoreError> {
    let ExpiryStateRefs {
        task: task_state,
        step: step_state,
        attempt: attempt_state,
        lease: lease_state,
    } = state_refs;
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let runtime_authorized: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspaces w JOIN runtime_workspace_bindings b ON b.workspace_id = w.workspace_id AND b.runtime_id = ?3 AND b.status = 'ACTIVE' AND b.revoked_at IS NULL JOIN runtimes r ON r.runtime_id = b.runtime_id AND r.current_incarnation_id = ?4 AND r.trust_zone = 'PERSONAL_DEVICE' JOIN runtime_incarnations i ON i.runtime_id = r.runtime_id AND i.runtime_incarnation_id = r.current_incarnation_id WHERE w.workspace_id = ?1 AND w.owner_principal_id = ?2 AND w.status = 'ACTIVE' AND r.runtime_id = ?3 AND ((r.availability = 'ONLINE' AND i.recovery_state = 'READY') OR (r.availability = 'DEGRADED' AND i.recovery_state = 'DEGRADED')) AND EXISTS(SELECT 1 FROM json_each(r.roles_json) rr WHERE rr.value = 'OPERATOR_ENDPOINT') AND EXISTS(SELECT 1 FROM json_each(b.roles_json) br WHERE br.value = 'EXECUTOR'))",
        params![command.workspace_id, command.owner_principal_id, command.recovery_runtime_id, command.recovery_runtime_incarnation_id], |row| row.get(0),
    ).map_err(map_database_error)?;
    if !runtime_authorized {
        return Err(StoreError::Invalid(
            "recovery Runtime is not currently authorized for this Workspace".to_owned(),
        ));
    }
    let request_digest = digest(&canonical_json(&json!({
        "operation":"expire_execution_lease", "workspace_id":command.workspace_id, "owner_principal_id":command.owner_principal_id, "task_id":command.task_id,
        "step_id":command.step_id, "attempt_id":command.attempt_id, "lease_id":command.lease_id,
        "recovery_runtime_id":command.recovery_runtime_id,
        "recovery_runtime_incarnation_id":command.recovery_runtime_incarnation_id,
        "expected_task_version":command.expected_task_version, "expected_step_version":command.expected_step_version,
        "expected_attempt_version":command.expected_attempt_version, "expected_lease_version":command.expected_lease_version,
        "events":command.events,
    }))?);
    let receipt: Option<(String, Option<String>, Option<String>)> = tx.query_row(
        "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
        params![command.recovery_runtime_id, command.request_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional().map_err(map_database_error)?;
    if let Some((stored_digest, response, response_digest)) = receipt {
        if stored_digest != request_digest {
            return Err(StoreError::Conflict {
                expected: None,
                actual: None,
            });
        }
        let response = response.ok_or_else(|| {
            StoreError::Integrity("execution recovery receipt has no response".to_owned())
        })?;
        if response_digest.as_deref() != Some(digest(response.as_bytes()).as_str()) {
            return Err(StoreError::Integrity(
                "execution recovery receipt digest does not match its response".to_owned(),
            ));
        }
        let mut committed: storage_core::CommittedExecutionLeaseMutation =
            serde_json::from_str(&response)
                .map_err(|error| StoreError::Integrity(error.to_string()))?;
        committed.replayed = true;
        tx.commit().map_err(map_database_error)?;
        return Ok(committed);
    }
    let current = load_expiry_material(&tx, &command)?;
    if current.task.version != command.expected_task_version
        || current.step.version != command.expected_step_version
        || current.attempt.version != command.expected_attempt_version
        || current.lease.version != command.expected_lease_version
        || current.task.version != expected.task.version
        || current.step.version != expected.step.version
        || current.attempt.version != expected.attempt.version
        || current.lease.version != expected.lease.version
        || current.lease.lease_id != command.lease_id
        || current.lease.task_id != command.task_id
        || current.lease.step_id != command.step_id
        || current.lease.attempt_id != command.attempt_id
        || current.step.current_attempt_id.as_deref() != Some(command.attempt_id.as_str())
    {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_lease_version),
            actual: Some(current.lease.version),
        });
    }
    if !matches!(
        current.lease.state,
        storage_core::ExecutionLeaseState::Active | storage_core::ExecutionLeaseState::Releasing
    ) || !matches!(
        current.attempt.status,
        storage_core::AttemptState::Created
            | storage_core::AttemptState::Preparing
            | storage_core::AttemptState::Running
            | storage_core::AttemptState::WaitingApproval
            | storage_core::AttemptState::WaitingResource
            | storage_core::AttemptState::Checkpointing
    ) || current.task.status != "RUNNING"
        || !matches!(
            current.step.status.as_str(),
            "RUNNING" | "WAITING_USER" | "VERIFYING"
        )
        || current.task.current_plan_revision != Some(current.plan.revision)
        || !accepted_plan_matches_steps(&current.plan, &current.steps)
    {
        return Err(StoreError::Invalid(
            "lease or Task is no longer recoverable".to_owned(),
        ));
    }
    let now = sqlite_now(&tx)?;
    if timestamp_unix_ms(&now)? < timestamp_unix_ms(&current.lease.expires_at)? {
        return Err(StoreError::Invalid(
            "lease has not expired according to the SQLite authority clock".to_owned(),
        ));
    }
    let at = command.events.lease.recorded_at.as_str();
    if updated.task.status != "BLOCKED"
        || updated.step.status != "BLOCKED"
        || updated.lease.state != storage_core::ExecutionLeaseState::Expired
        || task_state.entity_revision != updated.task.version
        || step_state.entity_revision != updated.step.version
        || attempt_state.entity_revision != updated.attempt.version
        || lease_state.entity_revision != updated.lease.version
        || [
            &command.events.lease,
            &command.events.attempt,
            &command.events.step,
            &command.events.task,
        ]
        .iter()
        .any(|e| e.recorded_at != at)
    {
        return Err(StoreError::Invalid(
            "lease expiry snapshots/events are inconsistent".to_owned(),
        ));
    }
    let next_task = to_sql_i64(updated.task.version, "Task version")?;
    let next_step = to_sql_i64(updated.step.version, "Step version")?;
    let next_attempt = to_sql_i64(updated.attempt.version, "Attempt version")?;
    let next_lease = to_sql_i64(updated.lease.version, "lease version")?;
    if tx.execute("UPDATE execution_leases SET state='EXPIRED', version=?1 WHERE lease_id=?2 AND version=?3 AND state IN ('ACTIVE','RELEASING')",
        params![next_lease, command.lease_id, to_sql_i64(command.expected_lease_version, "lease version")?]).map_err(map_database_error)? != 1
        || tx.execute("UPDATE attempts SET status='ABANDONED', failure_json=?1, settled_at=?2, version=?3 WHERE task_id=?4 AND attempt_id=?5 AND version=?6 AND status IN ('CREATED','PREPARING','RUNNING','WAITING_APPROVAL','WAITING_RESOURCE','CHECKPOINTING')",
            params![String::from_utf8(canonical_json(&updated.attempt.failure)?).map_err(|e|StoreError::Invalid(e.to_string()))?, at, next_attempt, command.task_id, command.attempt_id, to_sql_i64(command.expected_attempt_version,"Attempt version")?]).map_err(map_database_error)? != 1
        || tx.execute("UPDATE steps SET status='BLOCKED', updated_at=?1, version=?2 WHERE task_id=?3 AND step_id=?4 AND version=?5 AND current_attempt_id=?6 AND status IN ('RUNNING','WAITING_USER','VERIFYING')",
            params![at, next_step, command.task_id, command.step_id, to_sql_i64(command.expected_step_version,"Step version")?, command.attempt_id]).map_err(map_database_error)? != 1
        || tx.execute("UPDATE tasks SET status='BLOCKED', blocking_conditions_json=?1, updated_at=?2, version=?3 WHERE workspace_id=?4 AND task_id=?5 AND version=?6 AND status='RUNNING'",
            params![String::from_utf8(canonical_json(&updated.task.blocking_conditions)?).map_err(|e|StoreError::Invalid(e.to_string()))?, at, next_task, command.workspace_id, command.task_id, to_sql_i64(command.expected_task_version,"Task version")?]).map_err(map_database_error)? != 1
    { return Err(StoreError::Conflict { expected: Some(command.expected_task_version), actual: None }); }

    let drafts = vec![
        event_draft(
            &command.events.lease,
            &command.workspace_id,
            "ExecutionLease",
            &command.lease_id,
            next_lease as u64,
            "lease.expired.v1",
            json!({"lease_id":command.lease_id,"task_id":command.task_id,"step_id":command.step_id,"attempt_id":command.attempt_id,"runtime_id":current.lease.runtime_id,"runtime_incarnation_id":current.lease.runtime_incarnation_id,"epoch":current.lease.epoch.to_string(),"expires_at":current.lease.expires_at}),
        ),
        event_draft(
            &command.events.attempt,
            &command.workspace_id,
            "Attempt",
            &command.attempt_id,
            next_attempt as u64,
            "attempt.status.changed.v1",
            json!({"attempt_id":command.attempt_id,"from":format!("{:?}",current.attempt.status).to_ascii_uppercase(),"to":"ABANDONED","reason_code":"LEASE_EXPIRED","aggregate_version":updated.attempt.version}),
        ),
        event_draft(
            &command.events.step,
            &command.workspace_id,
            "Step",
            &command.step_id,
            next_step as u64,
            "step.status.changed.v1",
            json!({"step_id":command.step_id,"task_id":command.task_id,"from":current.step.status,"to":"BLOCKED","reason_code":"LEASE_EXPIRED_EFFECT_RECONCILIATION_REQUIRED","aggregate_version":updated.step.version}),
        ),
        event_draft(
            &command.events.task,
            &command.workspace_id,
            "Task",
            &command.task_id,
            next_task as u64,
            "task.status.changed.v1",
            json!({"task_id":command.task_id,"from":current.task.status,"to":"BLOCKED","reason_code":"LEASE_EXPIRED_EFFECT_RECONCILIATION_REQUIRED","actor":{"service_id":"LeaseRecoveryService"},"aggregate_version":updated.task.version,"blocking_conditions":updated.task.blocking_conditions}),
        ),
    ];
    let refs = [&lease_state, &attempt_state, &step_state, &task_state];
    let events = drafts
        .into_iter()
        .zip(refs)
        .map(|(draft, state)| insert_domain_event(&tx, &draft, state))
        .collect::<Result<Vec<_>, _>>()?;
    let mut committed = storage_core::CommittedExecutionLeaseMutation {
        lease: updated.lease.clone(),
        events,
        replayed: false,
    };
    let response_json = String::from_utf8(canonical_json(&committed)?)
        .map_err(|e| StoreError::Invalid(e.to_string()))?;
    tx.execute("INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at) VALUES (?1,?2,?3,?4,?5,?6,NULL)",
        params![command.recovery_runtime_id, command.request_id, request_digest, response_json, digest(response_json.as_bytes()), at]).map_err(map_database_error)?;
    let _ = now;
    tx.commit().map_err(map_database_error)?;
    committed.replayed = false;
    Ok(committed)
}

fn event_draft(
    context: &storage_core::ExecutionEventContext,
    workspace: &str,
    entity_type: &str,
    entity_id: &str,
    revision: u64,
    event_type: &str,
    payload: Value,
) -> EventDraft {
    EventDraft {
        event_id: context.event_id.clone(),
        workspace_id: workspace.to_owned(),
        entity_type: entity_type.to_owned(),
        entity_id: entity_id.to_owned(),
        origin_runtime_id: context.origin_runtime_id.clone(),
        entity_revision: revision,
        hlc_timestamp: context.hlc_timestamp.clone(),
        correlation_id: context.correlation_id.clone(),
        causation_id: context.causation_id.clone(),
        schema_version: 1,
        event_type: event_type.to_owned(),
        payload,
        recorded_at: context.recorded_at.clone(),
    }
}

enum AdmitPreview {
    Replayed(storage_core::CommittedStepAttempt),
    Fresh {
        snapshot: StepAttemptAdmissionSnapshot,
        request_digest: String,
        now: String,
    },
}

struct LeadAdmissionCommit {
    task: storage_core::TaskRecord,
    step: storage_core::StepRecord,
    attempt: storage_core::AttemptRecord,
    lease: storage_core::ExecutionLeaseRecord,
    prior_task_status: String,
    prior_step_status: String,
}

struct LeadAdmissionStateRefs {
    attempt: AggregateStateRef,
    lease: AggregateStateRef,
    step: AggregateStateRef,
    task: AggregateStateRef,
}

fn admit_request_digest(command: &AdmitStepAttempt) -> Result<String, StoreError> {
    Ok(digest(&canonical_json(&json!({
        "operation": "admit_step_attempt",
        "workspace_id": command.workspace_id,
        "owner_principal_id": command.owner_principal_id,
        "task_id": command.task_id,
        "step_id": command.step_id,
        "expected_task_version": command.expected_task_version,
        "expected_step_version": command.expected_step_version,
        "expected_plan_revision": command.expected_plan_revision,
        "expected_task_spec_revision": command.expected_task_spec_revision,
        "expected_previous_epoch": command.expected_previous_epoch,
        "attempt_id": command.attempt_id,
        "lease_id": command.lease_id,
        "parent_attempt_id": command.parent_attempt_id,
        "delegation_profile_id": command.delegation_profile_id,
        "delegation_profile_revision": command.delegation_profile_revision,
        "capability_grant_ids": command.capability_grant_ids,
        "failover_class": command.failover_class,
        "agent_binding_id": command.agent_binding_id,
        "runtime_id": command.runtime_id,
        "runtime_incarnation_id": command.runtime_incarnation_id,
        "environment_id": command.environment_id,
        "agent_session_id": command.agent_session_id,
        "endpoint_id": command.endpoint_id,
        "dependency_plan_digest": command.dependency_plan_digest,
        "fencing_token_digest": command.fencing_token_digest,
        "issuer_key_version": command.issuer_key_version,
        "lease_duration_ms": command.lease_duration_ms,
        "budget_admission_decision_ref": command.budget_admission_decision_ref,
        "expected_budget_reservation_ids": command.expected_budget_reservation_ids,
        "events": command.events,
    }))?))
}

fn load_admit_receipt(
    tx: &rusqlite::Transaction<'_>,
    principal_id: &str,
    request_id: &str,
    request_digest: &str,
) -> Result<Option<storage_core::CommittedStepAttempt>, StoreError> {
    let receipt: Option<(String, Option<String>, Option<String>)> = tx
        .query_row(
            "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
            params![principal_id, request_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((stored_digest, response, response_digest)) = receipt else {
        return Ok(None);
    };
    if stored_digest != request_digest {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let response = response.ok_or_else(|| {
        StoreError::Integrity("Attempt admission receipt has no response".to_owned())
    })?;
    if response_digest.as_deref() != Some(digest(response.as_bytes()).as_str()) {
        return Err(StoreError::Integrity(
            "Attempt admission receipt digest does not match its response".to_owned(),
        ));
    }
    let mut committed: storage_core::CommittedStepAttempt = serde_json::from_str(&response)
        .map_err(|error| StoreError::Integrity(error.to_string()))?;
    committed.replayed = true;
    Ok(Some(committed))
}

fn prepare_lead_admission_commit(
    command: &AdmitStepAttempt,
    snapshot: &StepAttemptAdmissionSnapshot,
    now: &str,
) -> Result<LeadAdmissionCommit, StoreError> {
    let next_epoch = snapshot
        .latest_step_epoch
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("ExecutionLease epoch overflow".to_owned()))?;
    if next_epoch != command.expected_previous_epoch.saturating_add(1)
        || snapshot.latest_step_epoch != command.expected_previous_epoch
    {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_previous_epoch),
            actual: Some(snapshot.latest_step_epoch),
        });
    }
    let acquired_ms = timestamp_unix_ms(now)?;
    let expires_ms = acquired_ms
        .checked_add(command.lease_duration_ms)
        .ok_or_else(|| StoreError::Invalid("lease duration overflows clock".to_owned()))?;
    let renew_ms = acquired_ms
        .checked_add(command.lease_duration_ms / 2)
        .unwrap_or(expires_ms);
    let expires_at = format_unix_ms(expires_ms)?;
    let renew_by = format_unix_ms(renew_ms.min(expires_ms))?;
    let mut task = snapshot.task.clone();
    let prior_task_status = task.status.clone();
    if task.status == "READY" {
        if command.events.task_status.is_none() {
            return Err(StoreError::Invalid(
                "READY Task admission requires a task_status event".to_owned(),
            ));
        }
        task.status = "RUNNING".to_owned();
        task.updated_at = now.to_owned();
        task.version = task
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("Task version overflow".to_owned()))?;
    } else if command.events.task_status.is_some() {
        return Err(StoreError::Invalid(
            "task_status event is only valid when admitting from READY".to_owned(),
        ));
    }
    let mut step = snapshot.step.clone();
    let prior_step_status = step.status.clone();
    step.status = "RUNNING".to_owned();
    step.current_attempt_id = Some(command.attempt_id.clone());
    step.updated_at = now.to_owned();
    step.version = step
        .version
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("Step version overflow".to_owned()))?;
    let attempt = storage_core::AttemptRecord {
        attempt_id: command.attempt_id.clone(),
        task_id: command.task_id.clone(),
        step_id: command.step_id.clone(),
        parent_attempt_id: None,
        agent_binding_id: command.agent_binding_id.clone(),
        delegation_profile_id: None,
        delegation_profile_revision: None,
        agent_session_id: command.agent_session_id.clone(),
        runtime_id: command.runtime_id.clone(),
        runtime_incarnation_id: command.runtime_incarnation_id.clone(),
        environment_id: command.environment_id.clone(),
        capability_grant_ids: vec![],
        execution_lease_id: Some(command.lease_id.clone()),
        failover_class: command.failover_class.clone(),
        checkpoint_ref: None,
        status: storage_core::AttemptState::Preparing,
        failure: None,
        started_at: Some(now.to_owned()),
        settled_at: None,
        created_at: now.to_owned(),
        version: 1,
    };
    let lease = storage_core::ExecutionLeaseRecord {
        lease_id: command.lease_id.clone(),
        task_id: command.task_id.clone(),
        step_id: command.step_id.clone(),
        attempt_id: command.attempt_id.clone(),
        runtime_id: command.runtime_id.clone(),
        runtime_incarnation_id: command.runtime_incarnation_id.clone(),
        epoch: next_epoch,
        issuer_key_version: command.issuer_key_version,
        fencing_token_digest: command.fencing_token_digest.clone(),
        state: storage_core::ExecutionLeaseState::Active,
        checkpoint_ref: None,
        acquired_at: now.to_owned(),
        renew_by,
        expires_at,
        version: 1,
    };
    Ok(LeadAdmissionCommit {
        task,
        step,
        attempt,
        lease,
        prior_task_status,
        prior_step_status,
    })
}

fn format_unix_ms(unix_ms: u64) -> Result<String, StoreError> {
    let seconds = i64::try_from(unix_ms / 1_000)
        .map_err(|_| StoreError::Invalid("lease timestamp out of range".to_owned()))?;
    let nanos = ((unix_ms % 1_000) * 1_000_000) as u32;
    let parsed = OffsetDateTime::from_unix_timestamp(seconds)
        .map_err(|_| StoreError::Invalid("lease timestamp out of range".to_owned()))?
        .replace_nanosecond(nanos)
        .map_err(|_| StoreError::Invalid("lease timestamp nanos invalid".to_owned()))?;
    parsed
        .format(&Rfc3339)
        .map_err(|_| StoreError::Invalid("lease timestamp format failed".to_owned()))
}

fn commit_lead_attempt_admission(
    connection: &mut Connection,
    command: AdmitStepAttempt,
    snapshot: StepAttemptAdmissionSnapshot,
    prepared: LeadAdmissionCommit,
    request_digest: String,
    states: LeadAdmissionStateRefs,
) -> Result<storage_core::CommittedStepAttempt, StoreError> {
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    if let Some(committed) = load_admit_receipt(
        &tx,
        &command.owner_principal_id,
        &command.request_id,
        &request_digest,
    )? {
        tx.commit().map_err(map_database_error)?;
        return Ok(committed);
    }
    let current = admission_snapshot(&tx, &command)?;
    validate_admission_rows(&tx, &command, &current)?;
    if current.task.version != snapshot.task.version
        || current.step.version != snapshot.step.version
        || current.latest_step_epoch != snapshot.latest_step_epoch
        || current.environment_id != snapshot.environment_id
    {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_task_version),
            actual: Some(current.task.version),
        });
    }
    let _authority_now = sqlite_now(&tx)?;
    let at = command.events.attempt.recorded_at.as_str();
    if [
        &command.events.attempt,
        &command.events.lease,
        &command.events.step,
    ]
    .iter()
    .any(|event| event.recorded_at != at)
        || command
            .events
            .task_status
            .as_ref()
            .is_some_and(|event| event.recorded_at != at)
    {
        return Err(StoreError::Invalid(
            "Attempt admission events must share one recorded_at".to_owned(),
        ));
    }
    if command.agent_session_id.is_some() && command.endpoint_id.is_some() {
        // Same-txn ATTEMPT_PRIVATE Environment metadata before Attempt (non-deferred env FK).
        // owner_attempt_id FK is deferred until commit; AgentSession is inserted after Attempt.
        // Reuse a READY ATTEMPT_PRIVATE row prepared outside this transaction when it already
        // matches this Attempt identity (held-scope prep may insert it first).
        let existing: Option<(String, String, Option<String>, String, String)> = tx
            .query_row(
                "SELECT status, sharing_scope, owner_attempt_id, owner_task_id, runtime_id
                 FROM environments WHERE environment_id = ?1",
                params![command.environment_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()
            .map_err(map_database_error)?;
        match existing {
            Some((status, sharing, owner_attempt, owner_task, runtime_id))
                if status == "READY"
                    && sharing == "ATTEMPT_PRIVATE"
                    && owner_attempt.as_deref() == Some(command.attempt_id.as_str())
                    && owner_task == command.task_id
                    && runtime_id == command.runtime_id =>
            {
                // Reuse the pre-prepared Attempt-private Environment.
            }
            Some(_) => {
                return Err(StoreError::Invalid(
                    "Environment already exists and is not a reusable READY ATTEMPT_PRIVATE row for this Attempt"
                        .to_owned(),
                ));
            }
            None => {
                let limits = json!({
                    "cpu_millis": 1000,
                    "memory_bytes": 268435456,
                    "storage_bytes": 67108864,
                    "max_processes": 32,
                    "max_lifetime_seconds": 300
                });
                let network = json!({
                    "mode": "NONE",
                    "allowed_domains": [],
                    "max_response_bytes": 0,
                    "max_download_bytes": 0,
                    "deny_private_networks": true
                });
                let budget = json!({
                    "max_wall_time_ms": 300000,
                    "max_cost_minor_units": null,
                    "currency": null,
                    "max_tokens": null,
                    "max_child_attempts": 0,
                    "max_concurrency": 1
                });
                let isolation = json!({
                    "filesystem": "PRIVATE_COPY",
                    "process": "NAMESPACE",
                    "network": "NONE",
                    "write_scope": {
                        "workspace_id": command.workspace_id,
                        "resource_ids": []
                    }
                });
                tx.execute(
                    "INSERT INTO environments(
                        environment_id,runtime_id,provider_kind,class,lifetime,owner_workspace_id,
                        owner_task_id,owner_attempt_id,sharing_scope,name,created_by_incarnation_id,
                        status,health,budget_enforcement_policy,budget_enforcement,source_resources_json,
                        resource_limits_json,network_policy_json,budget_ceiling_json,backup_policy,
                        isolation_json,created_at,updated_at,version
                     ) VALUES (
                        ?1,?2,?3,'LOCAL_WORKSPACE','ATTEMPT',?4,?5,?6,'ATTEMPT_PRIVATE',?7,?8,
                        'READY','HEALTHY','ALLOW_HOST_MONITORED','HOST_MONITORED','[]',?9,?10,?11,'EXCLUDED',
                        ?12,?13,?13,1
                     )",
                    params![
                        command.environment_id,
                        command.runtime_id,
                        attempt_private_provider_kind(),
                        command.workspace_id,
                        command.task_id,
                        command.attempt_id,
                        format!("attempt-{}-environment", command.attempt_id),
                        command.runtime_incarnation_id,
                        limits.to_string(),
                        network.to_string(),
                        budget.to_string(),
                        isolation.to_string(),
                        at,
                    ],
                )
                .map_err(map_database_error)?;
            }
        }
    }
    tx.execute(
        "INSERT INTO attempts(attempt_id,task_id,step_id,parent_attempt_id,agent_binding_id,delegation_profile_id,delegation_profile_revision,agent_session_id,runtime_id,runtime_incarnation_id,environment_id,capability_grant_ids_json,execution_lease_id,failover_class,checkpoint_ref_json,status,failure_json,started_at,settled_at,created_at,version)
         VALUES (?1,?2,?3,NULL,?4,NULL,NULL,?5,?6,?7,?8,'[]',NULL,?9,NULL,'CREATED',NULL,NULL,NULL,?10,1)",
        params![
            command.attempt_id,
            command.task_id,
            command.step_id,
            command.agent_binding_id,
            command.agent_session_id,
            command.runtime_id,
            command.runtime_incarnation_id,
            command.environment_id,
            command.failover_class,
            prepared.attempt.created_at,
        ],
    )
    .map_err(map_database_error)?;
    if let (Some(agent_session_id), Some(endpoint_id)) =
        (&command.agent_session_id, &command.endpoint_id)
    {
        tx.execute(
            "INSERT INTO agent_sessions(
                agent_session_id,workspace_id,scope_kind,conversation_id,conversation_turn_id,
                task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,
                runtime_incarnation_id,environment_id,status,started_at,last_event_at,version
             ) VALUES (
                ?1,?2,'ATTEMPT_EXECUTION',NULL,NULL,?3,?4,?5,?6,?7,?8,?9,?10,'STARTING',?11,?11,1
             )",
            params![
                agent_session_id,
                command.workspace_id,
                command.task_id,
                to_sql_i64(command.expected_task_spec_revision, "task_spec_revision")?,
                command.attempt_id,
                command.agent_binding_id,
                endpoint_id,
                command.runtime_id,
                command.runtime_incarnation_id,
                command.environment_id,
                at,
            ],
        )
        .map_err(map_database_error)?;
    }
    tx.execute(
        "INSERT INTO execution_leases(lease_id,task_id,step_id,attempt_id,runtime_id,runtime_incarnation_id,epoch,issuer_key_version,fencing_token_digest,state,checkpoint_ref_json,acquired_at,renew_by,expires_at,version)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,'ACTIVE',NULL,?10,?11,?12,1)",
        params![
            command.lease_id,
            command.task_id,
            command.step_id,
            command.attempt_id,
            command.runtime_id,
            command.runtime_incarnation_id,
            to_sql_i64(prepared.lease.epoch, "lease epoch")?,
            to_sql_i64(u64::from(command.issuer_key_version), "issuer key version")?,
            command.fencing_token_digest,
            prepared.lease.acquired_at,
            prepared.lease.renew_by,
            prepared.lease.expires_at,
        ],
    )
    .map_err(map_database_error)?;
    if tx
        .execute(
            "UPDATE attempts SET execution_lease_id=?1, status='PREPARING', started_at=?2, version=1
             WHERE task_id=?3 AND attempt_id=?4 AND status='CREATED' AND execution_lease_id IS NULL",
            params![
                command.lease_id,
                prepared.attempt.started_at,
                command.task_id,
                command.attempt_id,
            ],
        )
        .map_err(map_database_error)?
        != 1
    {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    if tx
        .execute(
            "UPDATE steps SET status='RUNNING', current_attempt_id=?1, updated_at=?2, version=?3
             WHERE task_id=?4 AND step_id=?5 AND version=?6 AND status='READY' AND current_attempt_id IS NULL",
            params![
                command.attempt_id,
                at,
                to_sql_i64(prepared.step.version, "Step version")?,
                command.task_id,
                command.step_id,
                to_sql_i64(command.expected_step_version, "Step version")?,
            ],
        )
        .map_err(map_database_error)?
        != 1
    {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_step_version),
            actual: None,
        });
    }
    if prepared.prior_task_status == "READY" {
        if tx
            .execute(
                "UPDATE tasks SET status='RUNNING', updated_at=?1, version=?2
                 WHERE workspace_id=?3 AND task_id=?4 AND version=?5 AND status='READY'",
                params![
                    at,
                    to_sql_i64(prepared.task.version, "Task version")?,
                    command.workspace_id,
                    command.task_id,
                    to_sql_i64(command.expected_task_version, "Task version")?,
                ],
            )
            .map_err(map_database_error)?
            != 1
        {
            return Err(StoreError::Conflict {
                expected: Some(command.expected_task_version),
                actual: None,
            });
        }
    }
    let mut drafts = vec![
        event_draft(
            &command.events.attempt,
            &command.workspace_id,
            "Attempt",
            &command.attempt_id,
            1,
            "attempt.created.v1",
            json!({
                "attempt_id": command.attempt_id,
                "task_id": command.task_id,
                "step_id": command.step_id,
                "parent_attempt_id": Value::Null,
                "agent_binding_id": command.agent_binding_id,
                "delegation_profile_id": Value::Null,
                "delegation_profile_revision": Value::Null,
                "runtime_id": command.runtime_id,
                "runtime_incarnation_id": command.runtime_incarnation_id,
                "environment_id": command.environment_id,
                "lease_id": command.lease_id,
            }),
        ),
        event_draft(
            &command.events.lease,
            &command.workspace_id,
            "ExecutionLease",
            &command.lease_id,
            1,
            "lease.acquired.v1",
            json!({
                "lease_id": command.lease_id,
                "task_id": command.task_id,
                "step_id": command.step_id,
                "attempt_id": command.attempt_id,
                "runtime_id": command.runtime_id,
                "runtime_incarnation_id": command.runtime_incarnation_id,
                "epoch": prepared.lease.epoch.to_string(),
                "expires_at": prepared.lease.expires_at,
            }),
        ),
        event_draft(
            &command.events.step,
            &command.workspace_id,
            "Step",
            &command.step_id,
            prepared.step.version,
            "step.status.changed.v1",
            json!({
                "step_id": command.step_id,
                "task_id": command.task_id,
                "from": prepared.prior_step_status,
                "to": "RUNNING",
                "reason_code": "ATTEMPT_ADMITTED",
                "aggregate_version": prepared.step.version,
            }),
        ),
    ];
    let mut refs: Vec<&AggregateStateRef> =
        vec![&states.attempt, &states.lease, &states.step];
    if let Some(task_event) = &command.events.task_status {
        drafts.push(event_draft(
            task_event,
            &command.workspace_id,
            "Task",
            &command.task_id,
            prepared.task.version,
            "task.status.changed.v1",
            json!({
                "task_id": command.task_id,
                "from": prepared.prior_task_status,
                "to": "RUNNING",
                "reason_code": "ATTEMPT_ADMITTED",
                "actor": {"service_id": "StepAttemptCoordinator"},
                "aggregate_version": prepared.task.version,
                "blocking_conditions": prepared.task.blocking_conditions,
            }),
        ));
        refs.push(&states.task);
    }
    let events = drafts
        .into_iter()
        .zip(refs)
        .map(|(draft, state)| insert_domain_event(&tx, &draft, state))
        .collect::<Result<Vec<_>, _>>()?;
    let mut committed = storage_core::CommittedStepAttempt {
        task: prepared.task,
        step: prepared.step,
        attempt: prepared.attempt,
        lease: prepared.lease,
        budget_reservations: vec![],
        events,
        replayed: false,
    };
    let response_json = String::from_utf8(canonical_json(&committed)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at)
         VALUES (?1,?2,?3,?4,?5,?6,NULL)",
        params![
            command.owner_principal_id,
            command.request_id,
            request_digest,
            response_json,
            digest(response_json.as_bytes()),
            at,
        ],
    )
    .map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    committed.replayed = false;
    Ok(committed)
}

/// Project durable child-admission facts under one SQLite read transaction. This does
/// not authorize a child or establish the external proofs below; the final writer must
/// repeat these reads when it eventually commits an admitted Attempt.
fn child_attempt_admission_snapshot(
    connection: &Connection,
    command: &AdmitStepAttempt,
) -> Result<ChildAttemptAdmissionSnapshot, StoreError> {
    let (Some(parent_id), Some(profile_id), Some(profile_revision)) = (
        command.parent_attempt_id.as_deref(),
        command.delegation_profile_id.as_deref(),
        command.delegation_profile_revision,
    ) else {
        return Err(StoreError::Invalid(
            "child-admission projection requires a parent Attempt and pinned profile revision"
                .to_owned(),
        ));
    };
    let base = admission_snapshot(connection, command)?;
    let task_view = load_task_view(connection, &command.workspace_id, &command.task_id)?
        .ok_or(StoreError::NotFound)?;
    let parent_attempt =
        load_attempt(connection, &command.task_id, parent_id)?.ok_or(StoreError::NotFound)?;
    let current_plan_steps = list_steps(
        connection,
        &command.workspace_id,
        &command.task_id,
        task_view.task.current_plan_revision,
    )?;
    let parent_step = current_plan_steps
        .iter()
        .find(|step| step.step_id == parent_attempt.step_id)
        .cloned();
    let parent_session = parent_attempt
        .agent_session_id
        .as_deref()
        .map(|session_id| load_agent_session(connection, &command.workspace_id, session_id))
        .transpose()?
        .flatten();
    let parent_lease = parent_attempt
        .execution_lease_id
        .as_deref()
        .map(|lease_id| load_lease(connection, lease_id))
        .transpose()?
        .flatten();
    let sqlite_now = sqlite_now(connection)?;
    let parent_lease_current = parent_lease.as_ref().is_some_and(|lease| {
        lease.state == storage_core::ExecutionLeaseState::Active
            && timestamp_unix_ms(&lease.expires_at)
                .ok()
                .zip(timestamp_unix_ms(&sqlite_now).ok())
                .is_some_and(|(expires, now)| expires > now)
    });

    // The lineage is bounded by the platform's maximum depth. Reject cycles and
    // missing ancestors as integrity errors rather than returning a partial path.
    let mut parent_ancestry = Vec::new();
    let mut current = Some(parent_attempt.clone());
    let mut seen = std::collections::HashSet::new();
    while let Some(attempt) = current {
        if !seen.insert(attempt.attempt_id.clone()) || parent_ancestry.len() > 2 {
            return Err(StoreError::Integrity(
                "child Attempt ancestry is cyclic or exceeds the platform bound".to_owned(),
            ));
        }
        parent_ancestry.push(attempt.attempt_id.clone());
        current = match attempt.parent_attempt_id.as_deref() {
            Some(ancestor_id) => Some(
                load_attempt(connection, &command.task_id, ancestor_id)?.ok_or_else(|| {
                    StoreError::Integrity("parent Attempt ancestry has a missing row".to_owned())
                })?,
            ),
            None => None,
        };
    }
    parent_ancestry.reverse();
    if parent_ancestry.len() > 3 {
        return Err(StoreError::Invalid(
            "host delegation depth exceeds the platform maximum".to_owned(),
        ));
    }

    let profile_row: Option<(String, String, i64, String, i64, i64, bool)> = connection
        .query_row(
            "SELECT p.agent_binding_id, p.status, p.current_revision, r.workspace_id,
                    r.max_concurrency, r.max_host_delegation_depth, b.enabled
             FROM delegation_profiles p
             JOIN agent_bindings b ON b.workspace_id = p.workspace_id AND b.agent_binding_id = p.agent_binding_id
             JOIN delegation_profile_revisions r
               ON r.delegation_profile_id = p.delegation_profile_id
              AND r.revision = ?3 AND r.workspace_id = p.workspace_id
             WHERE p.workspace_id = ?1 AND p.delegation_profile_id = ?2",
            params![
                command.workspace_id,
                profile_id,
                to_sql_i64(profile_revision, "DelegationProfile revision")?
            ],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get::<_, i64>(6)? == 1,
                ))
            },
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((
        profile_binding,
        profile_status,
        current_revision,
        profile_workspace,
        profile_concurrency,
        profile_depth,
        binding_enabled,
    )) = profile_row
    else {
        return Err(StoreError::NotFound);
    };

    let (coworker_enabled_profile_ids, coworker_policy_json): (Vec<String>, Option<String>) =
        if let (Some(coworker_id), Some(coworker_revision)) = (
            task_view.task.origin_coworker_id.as_deref(),
            task_view.task.origin_coworker_revision,
        ) {
            let row: Option<(String, Option<String>)> = connection
                .query_row(
                    "SELECT enabled_delegation_profile_ids_json, delegation_budget_policy_json
                     FROM coworker_revisions WHERE workspace_id = ?1 AND coworker_id = ?2 AND revision = ?3",
                    params![
                        command.workspace_id,
                        coworker_id,
                        to_sql_i64(coworker_revision, "Coworker revision")?
                    ],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(map_database_error)?;
            let (profiles_json, budget_policy) = row.ok_or_else(|| {
                StoreError::Integrity("Task's pinned Coworker revision is missing".to_owned())
            })?;
            (
                serde_json::from_str(&profiles_json)
                    .map_err(|error| StoreError::Integrity(error.to_string()))?,
                budget_policy,
            )
        } else {
            (Vec::new(), None)
        };
    let task_max_concurrency = policy_max_concurrency(
        task_view
            .current_spec_revision
            .delegation_budget_policy
            .as_ref(),
    )?;
    let coworker_max_concurrency = policy_json_max_concurrency(coworker_policy_json.as_deref())?;
    let active_task_children =
        count_active_children(connection, &command.workspace_id, &command.task_id, None)?;
    let active_profile_attempts = count_active_children(
        connection,
        &command.workspace_id,
        &command.task_id,
        Some(profile_id),
    )?;
    let parent_profile_max_delegation_depth = match (
        parent_attempt.delegation_profile_id.as_deref(),
        parent_attempt.delegation_profile_revision,
    ) {
        (Some(parent_profile_id), Some(parent_profile_revision)) => {
            let value: Option<i64> = connection
                .query_row(
                    "SELECT max_host_delegation_depth FROM delegation_profile_revisions
                     WHERE workspace_id = ?1 AND delegation_profile_id = ?2 AND revision = ?3",
                    params![
                        command.workspace_id,
                        parent_profile_id,
                        to_sql_i64(parent_profile_revision, "parent profile revision")?
                    ],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_database_error)?;
            Some(
                u8::try_from(value.ok_or_else(|| {
                    StoreError::Integrity("parent profile revision is missing".to_owned())
                })?)
                .map_err(|_| StoreError::Integrity("parent profile depth is invalid".to_owned()))?,
            )
        }
        (None, None) => None,
        _ => {
            return Err(StoreError::Integrity(
                "parent Attempt has a partial profile pin".to_owned(),
            ));
        }
    };

    Ok(ChildAttemptAdmissionSnapshot {
        task: task_view.task,
        task_spec: task_view.current_spec_revision,
        plan: base.plan,
        step: base.step,
        dependency_steps: base.dependency_steps,
        parent_attempt,
        parent_step,
        parent_session,
        parent_lease,
        parent_lease_current,
        parent_ancestry,
        parent_profile_max_delegation_depth,
        candidate_profile: DelegationProfileAdmissionProjection {
            profile_id: profile_id.to_owned(),
            workspace_id: profile_workspace,
            agent_binding_id: profile_binding,
            current_revision: from_sql_i64(current_revision, "current profile revision")?,
            requested_revision: profile_revision,
            status: profile_status,
            binding_enabled,
            max_concurrency: u8::try_from(profile_concurrency)
                .map_err(|_| StoreError::Integrity("profile concurrency is invalid".to_owned()))?,
            max_host_delegation_depth: u8::try_from(profile_depth)
                .map_err(|_| StoreError::Integrity("profile depth is invalid".to_owned()))?,
        },
        coworker_enabled_profile_ids,
        task_max_concurrency,
        coworker_max_concurrency,
        active_task_child_attempts: active_task_children,
        active_profile_attempts,
        // No durable producer currently proves any of these authority checks.
        proofs: ChildAttemptAdmissionProofs::default(),
    })
}

fn policy_max_concurrency(policy: Option<&Value>) -> Result<Option<u8>, StoreError> {
    let Some(policy) = policy else {
        return Ok(None);
    };
    parse_optional_concurrency(policy.get("max_concurrent_children"))
}

fn policy_json_max_concurrency(policy_json: Option<&str>) -> Result<Option<u8>, StoreError> {
    let Some(policy_json) = policy_json else {
        return Ok(None);
    };
    let policy: Value = serde_json::from_str(policy_json).map_err(|error| {
        StoreError::Integrity(format!("Coworker budget policy JSON is invalid: {error}"))
    })?;
    parse_optional_concurrency(policy.get("max_concurrent_children"))
}

fn parse_optional_concurrency(value: Option<&Value>) -> Result<Option<u8>, StoreError> {
    let Some(value) = value else { return Ok(None) };
    if value.is_null() {
        return Ok(None);
    }
    let Some(value) = value.as_u64() else {
        return Err(StoreError::Integrity(
            "max_concurrent_children is not an unsigned integer".to_owned(),
        ));
    };
    if !(1..=8).contains(&value) {
        return Err(StoreError::Integrity(
            "max_concurrent_children is outside the supported range".to_owned(),
        ));
    }
    Ok(Some(value as u8))
}

fn count_active_children(
    connection: &Connection,
    workspace_id: &str,
    task_id: &str,
    profile_id: Option<&str>,
) -> Result<u8, StoreError> {
    let count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM attempts a JOIN tasks t ON t.task_id = a.task_id
             WHERE t.workspace_id = ?1 AND a.task_id = ?2 AND a.parent_attempt_id IS NOT NULL
               AND a.status NOT IN ('COMPLETED','FAILED','ABANDONED','CANCELLED')
               AND (?3 IS NULL OR a.delegation_profile_id = ?3)",
            params![workspace_id, task_id, profile_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    u8::try_from(count).map_err(|_| {
        StoreError::Invalid(
            "active child Attempt count exceeds the bounded platform limit".to_owned(),
        )
    })
}

fn admission_snapshot(
    connection: &Connection,
    command: &AdmitStepAttempt,
) -> Result<StepAttemptAdmissionSnapshot, StoreError> {
    let tx = connection;
    let (owner, workspace_status): (String, String) = tx
        .query_row(
            "SELECT owner_principal_id, status FROM workspaces WHERE workspace_id = ?1",
            [&command.workspace_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?
        .ok_or(StoreError::NotFound)?;
    if owner != command.owner_principal_id {
        return Err(StoreError::Invalid(
            "Workspace owner authorization failed".to_owned(),
        ));
    }
    let task = load_task_view(tx, &command.workspace_id, &command.task_id)?
        .ok_or(StoreError::NotFound)?
        .task;
    let plan_revision = task
        .current_plan_revision
        .ok_or_else(|| StoreError::Invalid("Task has no accepted PlanRevision".to_owned()))?;
    let plan = list_plan_revisions(tx, &command.workspace_id, &command.task_id)?
        .into_iter()
        .find(|plan| plan.revision == plan_revision)
        .ok_or_else(|| StoreError::Integrity("current PlanRevision is missing".to_owned()))?;
    let steps = list_steps(
        tx,
        &command.workspace_id,
        &command.task_id,
        Some(plan_revision),
    )?;
    if !accepted_plan_matches_steps(&plan, &steps) {
        return Err(StoreError::Integrity(
            "materialized Steps do not match the exact accepted PlanRevision".to_owned(),
        ));
    }
    let step = steps
        .iter()
        .find(|step| step.step_id == command.step_id)
        .cloned()
        .ok_or(StoreError::NotFound)?;
    let dependency_steps = step
        .dependencies
        .iter()
        .map(|dependency| {
            steps
                .iter()
                .find(|candidate| candidate.step_id == *dependency)
                .cloned()
                .ok_or_else(|| {
                    StoreError::Integrity(
                        "Step dependency is not in the accepted PlanRevision".to_owned(),
                    )
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let current_epoch: u64 = tx
        .query_row(
            "SELECT COALESCE(MAX(epoch), 0) FROM execution_leases WHERE step_id = ?1",
            [&command.step_id],
            |row| from_row_u64(row, 0),
        )
        .map_err(map_database_error)?;
    let conflicting_lease = tx.query_row(
        "SELECT lease_id, task_id, step_id, attempt_id, runtime_id, runtime_incarnation_id, epoch, issuer_key_version, fencing_token_digest, state, checkpoint_ref_json, acquired_at, renew_by, expires_at, version FROM execution_leases WHERE step_id = ?1 AND state IN ('ACTIVE','RELEASING') ORDER BY epoch DESC LIMIT 1",
        [&command.step_id], lease_from_row,
    ).optional().map_err(map_database_error)?;
    let creating_attempt_private = matches!(
        (&command.agent_session_id, &command.endpoint_id),
        (Some(_), Some(_))
    );
    let environment: Option<(String, String, String)> = tx.query_row(
        "SELECT e.runtime_id, r.current_incarnation_id, e.status FROM environments e JOIN runtimes r ON r.runtime_id = e.runtime_id WHERE e.environment_id = ?1 AND e.owner_workspace_id = ?2",
        params![command.environment_id, command.workspace_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional().map_err(map_database_error)?;
    let (environment_runtime_id, environment_incarnation, environment_status) =
        match environment {
            Some(row) => row,
            None if creating_attempt_private => (
                command.runtime_id.clone(),
                command.runtime_incarnation_id.clone(),
                "PENDING_CREATE".to_owned(),
            ),
            None => return Err(StoreError::NotFound),
        };
    let runtime_ready: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM runtimes r JOIN runtime_incarnations i ON i.runtime_id = r.runtime_id AND i.runtime_incarnation_id = r.current_incarnation_id JOIN runtime_workspace_bindings b ON b.runtime_id = r.runtime_id AND b.workspace_id = ?1 AND b.status = 'ACTIVE' WHERE r.runtime_id = ?2 AND r.current_incarnation_id = ?3 AND r.availability = 'ONLINE' AND i.recovery_state = 'READY' AND EXISTS(SELECT 1 FROM json_each(b.roles_json) role WHERE role.value = 'EXECUTOR'))",
        params![command.workspace_id, command.runtime_id, command.runtime_incarnation_id], |row| row.get(0),
    ).map_err(map_database_error)?;
    let binding_enabled: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_bindings WHERE workspace_id = ?1 AND agent_binding_id = ?2 AND enabled = 1 AND (?3 IS NOT NULL OR lead_eligible = 1))",
        params![command.workspace_id, command.agent_binding_id, command.parent_attempt_id], |row| row.get(0),
    ).map_err(map_database_error)?;
    let dependency_digest = digest(&canonical_json(&plan.steps)?);
    let checks = AttemptAdmissionChecks {
        owner_authorized: ExecutionCheck::Confirmed,
        workspace_active: if workspace_status == "ACTIVE" {
            ExecutionCheck::Confirmed
        } else {
            ExecutionCheck::Denied
        },
        runtime_ready: if runtime_ready {
            ExecutionCheck::Confirmed
        } else {
            ExecutionCheck::Denied
        },
        runtime_executor_binding: if runtime_ready {
            ExecutionCheck::Confirmed
        } else {
            ExecutionCheck::Denied
        },
        // Enabled/READY catalog state alone does not prove adapter compatibility,
        // an owned Environment control lease, or the required mounted inputs.
        agent_compatible: if binding_enabled {
            ExecutionCheck::Unsupported
        } else {
            ExecutionCheck::Denied
        },
        environment_available: if (environment_status == "READY"
            || (creating_attempt_private && environment_status == "PENDING_CREATE"))
            && environment_runtime_id == command.runtime_id
        {
            ExecutionCheck::Unsupported
        } else {
            ExecutionCheck::Denied
        },
        inputs_available: ExecutionCheck::Unsupported,
        policy_grants_budget: ExecutionCheck::Unsupported,
        dependency_plan_current: if task.current_plan_revision == Some(plan.revision)
            && task.current_spec_revision == plan.task_spec_revision
        {
            ExecutionCheck::Confirmed
        } else {
            ExecutionCheck::Denied
        },
        effects_reconciled: ExecutionCheck::Unsupported,
        mutation_fencing: ExecutionCheck::Unsupported,
        process_containment: ExecutionCheck::Unsupported,
        private_credential_delivery: ExecutionCheck::Unsupported,
        prior_attempt_settled: if step.current_attempt_id.is_none() {
            ExecutionCheck::Confirmed
        } else {
            ExecutionCheck::Unknown
        },
        explicit_recovery_authorized: ExecutionCheck::Unsupported,
    };
    Ok(StepAttemptAdmissionSnapshot {
        task,
        plan,
        step,
        dependency_steps,
        latest_step_epoch: current_epoch,
        conflicting_lease,
        checks,
        environment_runtime_id,
        environment_runtime_incarnation_id: environment_incarnation,
        environment_id: command.environment_id.clone(),
        selected_agent_binding_id: command.agent_binding_id.clone(),
        dependency_plan_digest: dependency_digest,
        budget_admission: AttemptBudgetAdmission::Unsupported,
    })
}

fn validate_admission_rows(
    connection: &Connection,
    command: &AdmitStepAttempt,
    snapshot: &StepAttemptAdmissionSnapshot,
) -> Result<(), StoreError> {
    validate_parent_profile_tuple(
        command.parent_attempt_id.as_deref(),
        command.delegation_profile_id.as_deref(),
        command.delegation_profile_revision,
    )?;
    match (&command.agent_session_id, &command.endpoint_id) {
        (None, None) => {}
        (Some(session_id), Some(endpoint_id)) => {
            if session_id.trim().is_empty() || endpoint_id.trim().is_empty() {
                return Err(StoreError::Invalid(
                    "Attempt AgentSession identity fields must be non-empty when set".to_owned(),
                ));
            }
        }
        _ => {
            return Err(StoreError::Invalid(
                "agent_session_id and endpoint_id must both be set or both be omitted".to_owned(),
            ));
        }
    }
    if snapshot.task.version != command.expected_task_version
        || snapshot.step.version != command.expected_step_version
        || snapshot.plan.revision != command.expected_plan_revision
        || snapshot.plan.task_spec_revision != command.expected_task_spec_revision
        || snapshot.latest_step_epoch != command.expected_previous_epoch
        || snapshot.dependency_plan_digest != command.dependency_plan_digest
        || snapshot.environment_id != command.environment_id
        || snapshot.environment_runtime_id != command.runtime_id
        || snapshot.environment_runtime_incarnation_id != command.runtime_incarnation_id
        || snapshot.selected_agent_binding_id != command.agent_binding_id
    {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_task_version),
            actual: Some(snapshot.task.version),
        });
    }
    if snapshot.conflicting_lease.is_some() {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    if !matches!(snapshot.task.status.as_str(), "READY" | "RUNNING")
        || snapshot.step.status != "READY"
    {
        return Err(StoreError::Invalid(
            "Task or Step is not currently admissible".to_owned(),
        ));
    }
    if !command.capability_grant_ids.is_empty() {
        return Err(StoreError::Invalid(
            "Attempt scoped Grants are not part of the atomic admission transaction yet".to_owned(),
        ));
    }
    if let Some(parent_id) = &command.parent_attempt_id {
        let (Some(profile_id), Some(profile_revision)) = (
            &command.delegation_profile_id,
            command.delegation_profile_revision,
        ) else {
            return Err(StoreError::Invalid(
                "delegated child Attempt requires a complete parent/profile revision tuple"
                    .to_owned(),
            ));
        };
        let parent_eligible: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM attempts p JOIN execution_leases l ON l.lease_id = p.execution_lease_id JOIN delegation_profiles dp ON dp.delegation_profile_id = ?4 AND dp.workspace_id = ?1 AND dp.agent_binding_id = ?5 AND dp.status = 'ENABLED' AND dp.current_revision = ?6 JOIN agent_bindings b ON b.workspace_id = dp.workspace_id AND b.agent_binding_id = dp.agent_binding_id AND b.enabled = 1 JOIN delegation_profile_revisions dpr ON dpr.delegation_profile_id = dp.delegation_profile_id AND dpr.revision = ?6 AND dpr.workspace_id = ?1 JOIN tasks t ON t.task_id = p.task_id WHERE t.workspace_id = ?1 AND p.task_id = ?2 AND p.attempt_id = ?3 AND p.status = 'RUNNING' AND l.state = 'ACTIVE' AND l.expires_at > strftime('%Y-%m-%dT%H:%M:%fZ','now') AND (t.origin_coworker_id IS NULL OR EXISTS(SELECT 1 FROM coworker_revisions cr, json_each(cr.enabled_delegation_profile_ids_json) allowed WHERE cr.coworker_id = t.origin_coworker_id AND cr.revision = t.origin_coworker_revision AND allowed.value = ?4)))",
            params![command.workspace_id, command.task_id, parent_id, profile_id, command.agent_binding_id,
                to_sql_i64(profile_revision, "DelegationProfile revision")?], |row| row.get(0),
        ).map_err(map_database_error)?;
        if !parent_eligible {
            return Err(StoreError::Invalid(
                "delegated parent or pinned worker profile is no longer eligible".to_owned(),
            ));
        }
        return Ok(());
    }
    if snapshot.task.lead_agent_binding_id != command.agent_binding_id {
        return Err(StoreError::Invalid("selected lead differs from the Task's durably selected lead; perform an authorized lead handoff first".to_owned()));
    }
    if !matches!(
        command.failover_class.as_str(),
        "SAFE_PORTABLE" | "REPLAYABLE" | "HANDOFF_REQUIRED" | "LOCAL_BOUND"
    ) {
        return Err(StoreError::Invalid(
            "Attempt failover class is invalid".to_owned(),
        ));
    }
    validate_admission_event_contexts(&command.events, &command.runtime_id)?;
    // There is no durable process-containment or private-credential-delivery evidence
    // in the current schema, so no database facts can authorize starting a provider.
    let _ = connection;
    Ok(())
}

fn validate_parent_profile_tuple(
    parent_attempt_id: Option<&str>,
    profile_id: Option<&str>,
    profile_revision: Option<u64>,
) -> Result<(), StoreError> {
    match (parent_attempt_id, profile_id, profile_revision) {
        (None, None, None) | (Some(_), Some(_), Some(_)) => Ok(()),
        _ => Err(StoreError::Invalid(
            "parent Attempt and DelegationProfile ID/revision must be supplied together".to_owned(),
        )),
    }
}

fn accepted_plan_matches_steps(
    plan: &storage_core::PlanRevisionRecord,
    steps: &[storage_core::StepRecord],
) -> bool {
    if plan.steps.len() != steps.len() {
        return false;
    }
    let by_key = steps
        .iter()
        .filter_map(|step| step.logical_key.as_deref().map(|key| (key, step)))
        .collect::<std::collections::HashMap<_, _>>();
    if by_key.len() != plan.steps.len() {
        return false;
    }
    plan.steps.iter().all(|planned| {
        let Some(step) = by_key.get(planned.logical_key.as_str()) else {
            return false;
        };
        let expected_dependencies = planned
            .depends_on_logical_keys
            .iter()
            .map(|key| by_key.get(key.as_str()).map(|step| step.step_id.as_str()))
            .collect::<Option<Vec<_>>>();
        expected_dependencies.as_ref().is_some_and(|dependencies| {
            step.task_id == plan.task_id
                && step.plan_revision == plan.revision
                && step.title == planned.title
                && step.objective == planned.objective
                && step.required_capabilities == planned.required_capabilities
                && step.acceptance_criteria == planned.acceptance_criteria
                && step
                    .dependencies
                    .iter()
                    .map(String::as_str)
                    .eq(dependencies.iter().copied())
        })
    })
}

fn validate_admission_event_contexts(
    events: &storage_core::AttemptAdmissionEvents,
    runtime_id: &str,
) -> Result<(), StoreError> {
    let all = [&events.attempt, &events.lease, &events.step]
        .into_iter()
        .chain(events.task_status.iter())
        .chain(events.budget.iter())
        .collect::<Vec<_>>();
    if all.len() < 3 || all.len() > 36 {
        return Err(StoreError::Invalid(
            "Attempt event set is incomplete or oversized".to_owned(),
        ));
    }
    let first = all[0];
    let mut ids = std::collections::HashSet::new();
    for event in all {
        if event.origin_runtime_id != runtime_id
            || !ids.insert(event.event_id.as_str())
            || event.correlation_id != first.correlation_id
            || event.hlc_timestamp != first.hlc_timestamp
            || canonicalize_utc_timestamp(&event.recorded_at)? != event.recorded_at
        {
            return Err(StoreError::Invalid(
                "Attempt event contexts are not canonical and mutually bound".to_owned(),
            ));
        }
        validate_timestamp(&event.hlc_timestamp)?;
        if event.causation_id.as_ref().is_some_and(|value| {
            value.trim().is_empty() || value.len() > 256 || value.chars().any(char::is_control)
        }) {
            return Err(StoreError::Invalid(
                "Attempt event causation ID is invalid".to_owned(),
            ));
        }
    }
    Ok(())
}

fn lease_snapshot(
    connection: &Connection,
    command: &ExecutionLeaseCommand,
) -> Result<ExecutionLeaseMutationSnapshot, StoreError> {
    let task = load_task_view(connection, &command.workspace_id, &command.task_id)?
        .ok_or(StoreError::NotFound)?
        .task;
    let step = list_steps(connection, &command.workspace_id, &command.task_id, None)?
        .into_iter()
        .find(|step| step.step_id == command.step_id)
        .ok_or(StoreError::NotFound)?;
    let attempt = load_attempt(connection, &command.task_id, &command.attempt_id)?
        .ok_or(StoreError::NotFound)?;
    let lease = load_lease(connection, &command.lease_id)?.ok_or(StoreError::NotFound)?;
    let latest_step_epoch: u64 = connection
        .query_row(
            "SELECT COALESCE(MAX(epoch),0) FROM execution_leases WHERE step_id = ?1",
            [&command.step_id],
            |row| from_row_u64(row, 0),
        )
        .map_err(map_database_error)?;
    let now = sqlite_now(connection)?;
    let now_unix_ms = timestamp_unix_ms(&now)?;
    let expires_at_unix_ms = timestamp_unix_ms(&lease.expires_at)?;
    let renew_by_unix_ms = timestamp_unix_ms(&lease.renew_by)?;
    Ok(ExecutionLeaseMutationSnapshot {
        task,
        step,
        attempt,
        lease,
        latest_step_epoch,
        now_unix_ms,
        expires_at_unix_ms,
        renew_by_unix_ms,
        authenticated_runtime: ExecutionCheck::Unsupported,
        credential_verified: ExecutionCheck::Unsupported,
        runtime_current: ExecutionCheck::Unsupported,
        mutation_fencing: ExecutionCheck::Unsupported,
        writer_quiescence: ExecutionCheck::Unsupported,
        invocations_settled: ExecutionCheck::Unsupported,
        effects_reconciled: ExecutionCheck::Unsupported,
    })
}
fn validate_lease_identity(
    command: &ExecutionLeaseCommand,
    snapshot: &ExecutionLeaseMutationSnapshot,
) -> Result<(), StoreError> {
    if snapshot.task.workspace_id != command.workspace_id
        || snapshot.task.task_id != command.task_id
        || snapshot.step.step_id != command.step_id
        || snapshot.step.current_attempt_id.as_deref() != Some(command.attempt_id.as_str())
        || snapshot.attempt.attempt_id != command.attempt_id
        || snapshot.lease.lease_id != command.lease_id
        || snapshot.lease.attempt_id != command.attempt_id
        || snapshot.lease.runtime_id != command.runtime_id
        || snapshot.lease.runtime_incarnation_id != command.runtime_incarnation_id
        || snapshot.lease.epoch != command.expected_epoch
    {
        return Err(StoreError::Invalid(
            "lease identity or fencing epoch does not match".to_owned(),
        ));
    }
    if snapshot.task.version != command.expected_task_version
        || snapshot.attempt.version != command.expected_attempt_version
        || snapshot.lease.version != command.expected_lease_version
    {
        return Err(StoreError::Conflict {
            expected: Some(command.expected_lease_version),
            actual: Some(snapshot.lease.version),
        });
    }
    Err(StoreError::Invalid(
        "private Runtime control authorization receipt is absent from SQLite".to_owned(),
    ))
}

pub(crate) fn load_attempt(
    connection: &Connection,
    task_id: &str,
    attempt_id: &str,
) -> Result<Option<storage_core::AttemptRecord>, StoreError> {
    connection.query_row("SELECT attempt_id, task_id, step_id, parent_attempt_id, agent_binding_id, delegation_profile_id, delegation_profile_revision, agent_session_id, runtime_id, runtime_incarnation_id, environment_id, capability_grant_ids_json, execution_lease_id, failover_class, checkpoint_ref_json, status, failure_json, started_at, settled_at, created_at, version FROM attempts WHERE task_id = ?1 AND attempt_id = ?2",
        params![task_id,attempt_id], attempt_from_row).optional().map_err(map_database_error)
}
fn load_lease(
    connection: &Connection,
    lease_id: &str,
) -> Result<Option<storage_core::ExecutionLeaseRecord>, StoreError> {
    connection.query_row("SELECT lease_id, task_id, step_id, attempt_id, runtime_id, runtime_incarnation_id, epoch, issuer_key_version, fencing_token_digest, state, checkpoint_ref_json, acquired_at, renew_by, expires_at, version FROM execution_leases WHERE lease_id = ?1", [lease_id], lease_from_row).optional().map_err(map_database_error)
}
fn attempt_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<storage_core::AttemptRecord> {
    let grants: String = row.get(11)?;
    let checkpoint: Option<String> = row.get(14)?;
    let failure: Option<String> = row.get(16)?;
    let status: String = row.get(15)?;
    Ok(storage_core::AttemptRecord {
        attempt_id: row.get(0)?,
        task_id: row.get(1)?,
        step_id: row.get(2)?,
        parent_attempt_id: row.get(3)?,
        agent_binding_id: row.get(4)?,
        delegation_profile_id: row.get(5)?,
        delegation_profile_revision: row_u64_opt(row, 6)?,
        agent_session_id: row.get(7)?,
        runtime_id: row.get(8)?,
        runtime_incarnation_id: row.get(9)?,
        environment_id: row.get(10)?,
        capability_grant_ids: serde_json::from_str(&grants).map_err(|e| decode_error(11, e))?,
        execution_lease_id: row.get(12)?,
        failover_class: row.get(13)?,
        checkpoint_ref: checkpoint
            .map(|s| serde_json::from_str(&s))
            .transpose()
            .map_err(|e| decode_error(14, e))?,
        status: serde_json::from_str(&format!("\"{status}\"")).map_err(|e| decode_error(15, e))?,
        failure: failure
            .map(|s| serde_json::from_str(&s))
            .transpose()
            .map_err(|e| decode_error(16, e))?,
        started_at: row.get(17)?,
        settled_at: row.get(18)?,
        created_at: row.get(19)?,
        version: from_row_u64(row, 20)?,
    })
}
fn lease_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<storage_core::ExecutionLeaseRecord> {
    let checkpoint: Option<String> = row.get(10)?;
    let state: String = row.get(9)?;
    Ok(storage_core::ExecutionLeaseRecord {
        lease_id: row.get(0)?,
        task_id: row.get(1)?,
        step_id: row.get(2)?,
        attempt_id: row.get(3)?,
        runtime_id: row.get(4)?,
        runtime_incarnation_id: row.get(5)?,
        epoch: from_row_u64(row, 6)?,
        issuer_key_version: u32::try_from(from_row_u64(row, 7)?).map_err(|e| decode_error(7, e))?,
        fencing_token_digest: row.get(8)?,
        state: serde_json::from_str(&format!("\"{state}\"")).map_err(|e| decode_error(9, e))?,
        checkpoint_ref: checkpoint
            .map(|s| serde_json::from_str(&s))
            .transpose()
            .map_err(|e| decode_error(10, e))?,
        acquired_at: row.get(11)?,
        renew_by: row.get(12)?,
        expires_at: row.get(13)?,
        version: from_row_u64(row, 14)?,
    })
}
fn decode_error(
    index: usize,
    error: impl std::error::Error + Send + Sync + 'static,
) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(error))
}
fn sqlite_now(connection: &Connection) -> Result<String, StoreError> {
    let value: String = connection
        .query_row("SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now')", [], |row| {
            row.get(0)
        })
        .map_err(map_database_error)?;
    canonicalize_utc_timestamp(&value)
}
fn timestamp_unix_ms(value: &str) -> Result<u64, StoreError> {
    let parsed = OffsetDateTime::parse(value, &Rfc3339)
        .map_err(|_| StoreError::Integrity("invalid stored execution timestamp".to_owned()))?;
    u64::try_from(parsed.unix_timestamp_nanos() / 1_000_000)
        .map_err(|_| StoreError::Integrity("execution timestamp predates epoch".to_owned()))
}

#[cfg(test)]
mod delegation_admission_tests {
    use super::*;

    #[test]
    fn parent_and_profile_pin_must_be_absent_or_complete() {
        assert!(validate_parent_profile_tuple(None, None, None).is_ok());
        assert!(validate_parent_profile_tuple(Some("parent"), Some("profile"), Some(1)).is_ok());
        assert!(validate_parent_profile_tuple(Some("parent"), None, None).is_err());
        assert!(validate_parent_profile_tuple(None, Some("profile"), Some(1)).is_err());
        assert!(validate_parent_profile_tuple(Some("parent"), Some("profile"), None).is_err());
    }
}

#[cfg(test)]
mod lead_attempt_admission_tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;
    use storage_core::CapabilityDispatchStore;

    const AT: &str = "2026-11-29T12:00:00.000000000Z";
    const FENCE: &str =
        "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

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
                return Err(StoreError::Blob("unknown key version".to_owned()));
            }
            self.current_key(workspace_id, purpose)
        }
    }

    fn state_database(directory: &tempfile::TempDir) -> std::path::PathBuf {
        directory.path().join("state").join("state.sqlite3")
    }

    fn test_store(directory: &tempfile::TempDir) -> SqliteWorkspaceStore {
        SqliteWorkspaceStore::open(
            state_database(directory),
            Arc::new(FileBlobStore::new(
                directory.path().join("blobs"),
                TestKeys([41_u8; 32]),
            )),
            SqliteConfig {
                writer_queue_capacity: 8,
                busy_timeout: Duration::from_secs(1),
            },
        )
        .expect("SQLite store opens")
    }

    fn event(id: &str) -> storage_core::ExecutionEventContext {
        storage_core::ExecutionEventContext {
            event_id: id.to_owned(),
            origin_runtime_id: "runtime".to_owned(),
            hlc_timestamp: AT.to_owned(),
            correlation_id: "correlation-admit".to_owned(),
            causation_id: None,
            recorded_at: AT.to_owned(),
        }
    }

    fn seed_ready_task(directory: &tempfile::TempDir) -> String {
        let planned = json!([{
            "logical_key": "work",
            "title": "Work",
            "objective": "Do work",
            "depends_on_logical_keys": [],
            "required_capabilities": [],
            "acceptance_criteria": [],
        }]);
        let plan_digest = digest(&canonical_json(&planned).expect("plan digest"));
        let planned_json = serde_json::to_string(&planned).expect("encode planned steps");
        let connection =
            Connection::open(state_database(directory)).expect("open fixture database");
        connection
            .pragma_update(None, "foreign_keys", false)
            .expect("disable fixture foreign keys");
        connection
            .execute_batch("DROP TRIGGER IF EXISTS environment_requires_issued_preview;")
            .expect("relax Environment preview guard");
        connection
            .execute_batch(&format!(
                "INSERT INTO workspaces(workspace_id,name,owner_principal_id,replication_policy,status,created_at,updated_at,version)
                 VALUES('ws','Workspace','owner','LOCAL_ONLY','ACTIVE','{AT}','{AT}',1);
                 INSERT INTO runtimes(runtime_id,device_identity_json,runtime_version,platform,architecture,roles_json,trust_zone,availability,startup_policy,current_incarnation_id,resource_capacity_json,last_seen,version)
                 VALUES('runtime','{{}}','0.1','linux','x86_64','[\"OPERATOR_ENDPOINT\"]','PERSONAL_DEVICE','ONLINE','MANUAL','incarnation','{{}}','{AT}',1);
                 INSERT INTO runtime_incarnations(runtime_incarnation_id,runtime_id,process_started_at,litecowork_version,recovered_from_unclean_shutdown,recovery_state,ready_at,version)
                 VALUES('incarnation','runtime','{AT}','0.1',0,'READY','{AT}',1);
                 INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id,runtime_id,workspace_id,enrollment_mode,status,roles_json,created_at,activated_at,version)
                 VALUES('rwb-1','runtime','ws','LOCAL_ENROLLMENT','ACTIVE','[\"EXECUTOR\"]','{AT}','{AT}',1);
                 INSERT INTO agent_bindings(agent_binding_id,workspace_id,agent_profile_id,runtime_id,endpoint_selection_policy_json,configuration_json,enabled,lead_eligible,created_at,version)
                 VALUES('binding-1','ws','profile-1','runtime','{{}}','{{}}',1,1,'{AT}',1);
                 INSERT INTO tasks(task_id,workspace_id,current_spec_revision,current_plan_revision,status,lead_agent_binding_id,blocking_conditions_json,priority,created_by_json,created_at,updated_at,version)
                 VALUES('task-1','ws',1,1,'READY','binding-1','[]','NORMAL','{{\"principal_id\":\"owner\",\"kind\":\"USER\"}}','{AT}','{AT}',1);
                 INSERT INTO task_spec_revisions(task_id,workspace_id,revision,parent_revisions_json,objective,constraints_json,non_goals_json,input_refs_json,required_outputs_json,acceptance_criteria_json,approvals_required_json,lead_failover_policy_json,source_message_refs_json,placement_preference,authored_by_json,created_at,delegation_policy_snapshot_json)
                 VALUES('task-1','ws',1,'[]','objective','[]','[]','[]','[]','[]','[]','{{\"mode\":\"DISABLED\",\"triggers\":[],\"fallback_agent_binding_ids\":[],\"max_lead_changes\":0}}','[]','\"AUTO\"','{{\"principal_id\":\"owner\",\"kind\":\"USER\"}}','{AT}','{{\"source\":\"WORKSPACE_DEFAULT\",\"workspace_settings_revision\":1,\"coworker_id\":null,\"coworker_revision\":null,\"strategy\":\"NATIVE_DEFAULT\",\"native_child_model_policy\":\"AGENT_DEFAULT\",\"worker_profiles\":[],\"resolved_at\":\"{AT}\"}}');
                 INSERT INTO agent_sessions(agent_session_id,workspace_id,scope_kind,task_id,task_spec_revision,attempt_id,agent_binding_id,endpoint_id,runtime_id,runtime_incarnation_id,status,started_at,last_event_at,version)
                 VALUES('planner-session','ws','TASK_PLANNING','task-1',1,NULL,'binding-1','endpoint-1','runtime','incarnation','CLOSED','{AT}','{AT}',1);
                 INSERT INTO plan_revisions(task_id,revision,task_spec_revision,produced_by_agent_session_id,produced_by_attempt_id,steps_json,created_at)
                 VALUES('task-1',1,1,'planner-session',NULL,'{planned_json}','{AT}');
                 INSERT INTO steps(step_id,task_id,plan_revision,logical_key,title,objective,dependencies_json,required_capabilities_json,acceptance_criteria_json,status,current_attempt_id,created_at,updated_at,version)
                 VALUES('step-1','task-1',1,'work','Work','Do work','[]','[]','[]','READY',NULL,'{AT}','{AT}',1);
                 INSERT INTO environments(environment_id,runtime_id,provider_kind,class,lifetime,owner_workspace_id,owner_task_id,owner_attempt_id,sharing_scope,name,created_by_incarnation_id,status,health,budget_enforcement_policy,budget_enforcement,resource_limits_json,network_policy_json,budget_ceiling_json,backup_policy,created_at,updated_at,version)
                 VALUES('environment-1','runtime','LOCAL','DETERMINISTIC','TASK_RETAINED','ws','task-1',NULL,'TASK_SHARED','Local','incarnation','READY','HEALTHY','ALLOW_HOST_MONITORED','HOST_MONITORED','{{}}','{{}}','{{}}','EXCLUDED','{AT}','{AT}',1);"
            ))
            .expect("seed ready Task fixture");
        plan_digest
    }

    #[test]
    fn lead_attempt_admission_commits_attempt_lease_and_replays() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        let plan_digest = seed_ready_task(&directory);
        let attempt_store = SqliteStepAttemptStore::new(store);
        let command = AdmitStepAttempt {
            workspace_id: "ws".to_owned(),
            owner_principal_id: "owner".to_owned(),
            request_id: "admit-request-1".to_owned(),
            task_id: "task-1".to_owned(),
            step_id: "step-1".to_owned(),
            expected_task_version: 1,
            expected_step_version: 1,
            expected_plan_revision: 1,
            expected_task_spec_revision: 1,
            expected_previous_epoch: 0,
            attempt_id: "attempt-1".to_owned(),
            lease_id: "lease-1".to_owned(),
            parent_attempt_id: None,
            delegation_profile_id: None,
            delegation_profile_revision: None,
            capability_grant_ids: vec![],
            failover_class: "SAFE_PORTABLE".to_owned(),
            agent_binding_id: "binding-1".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            environment_id: "environment-1".to_owned(),
            agent_session_id: None,
            endpoint_id: None,
            dependency_plan_digest: plan_digest,
            fencing_token_digest: FENCE.to_owned(),
            issuer_key_version: 1,
            lease_duration_ms: 60_000,
            budget_admission_decision_ref: "budget-unsupported".to_owned(),
            expected_budget_reservation_ids: vec![],
            events: storage_core::AttemptAdmissionEvents {
                attempt: event("attempt-event"),
                lease: event("lease-event"),
                step: event("step-event"),
                task_status: Some(event("task-event")),
                budget: vec![],
            },
        };
        let committed = attempt_store
            .admit_step_attempt(command.clone())
            .expect("lead Attempt admission commits");
        assert!(!committed.replayed);
        assert_eq!(committed.attempt.attempt_id, "attempt-1");
        assert_eq!(
            committed.attempt.status,
            storage_core::AttemptState::Preparing
        );
        assert_eq!(
            committed.lease.state,
            storage_core::ExecutionLeaseState::Active
        );
        assert_eq!(committed.step.status, "RUNNING");
        assert_eq!(committed.task.status, "RUNNING");
        assert_eq!(committed.lease.epoch, 1);
        assert!(
            committed
                .events
                .iter()
                .any(|event| event.event_type == "attempt.created.v1")
        );
        assert!(
            committed
                .events
                .iter()
                .any(|event| event.event_type == "lease.acquired.v1")
        );

        let replayed = attempt_store
            .admit_step_attempt(command)
            .expect("exact admit replay");
        assert!(replayed.replayed);
        assert_eq!(replayed.attempt.attempt_id, committed.attempt.attempt_id);
        assert_eq!(replayed.lease.lease_id, committed.lease.lease_id);

        let listed = attempt_store
            .list_step_attempts("ws", "task-1", 50)
            .expect("list committed Attempts");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].attempt_id, "attempt-1");
        assert_eq!(listed[0].step_id, "step-1");
        assert_eq!(listed[0].status, storage_core::AttemptState::Preparing);

        assert!(matches!(
            attempt_store.list_step_attempts("ws", "task-missing", 50),
            Err(StoreError::NotFound)
        ));

        let loaded = attempt_store
            .get_step_attempt("ws", "task-1", "attempt-1")
            .expect("get committed Attempt");
        assert_eq!(
            loaded.as_ref().map(|row| row.attempt_id.as_str()),
            Some("attempt-1")
        );
        assert_eq!(
            attempt_store
                .get_step_attempt("ws", "task-1", "attempt-missing")
                .expect("missing Attempt is None"),
            None
        );
        assert!(matches!(
            attempt_store.get_step_attempt("ws", "task-missing", "attempt-1"),
            Err(StoreError::NotFound)
        ));

        let lease = attempt_store
            .get_execution_lease("ws", "task-1", "lease-1")
            .expect("get committed ExecutionLease");
        assert_eq!(
            lease.as_ref().map(|row| row.lease_id.as_str()),
            Some("lease-1")
        );
        assert_eq!(
            attempt_store
                .get_execution_lease("ws", "task-1", "lease-missing")
                .expect("missing lease is None"),
            None
        );
        assert!(matches!(
            attempt_store.get_execution_lease("ws", "task-missing", "lease-1"),
            Err(StoreError::NotFound)
        ));
    }

    #[test]
    fn lead_attempt_admission_commits_attempt_private_environment_and_starting_session() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        let plan_digest = seed_ready_task(&directory);
        let connection =
            Connection::open(state_database(&directory)).expect("open fixture database");
        connection
            .execute("DELETE FROM environments WHERE environment_id = 'environment-1'", [])
            .expect("remove seeded TASK_SHARED Environment");
        drop(connection);
        let attempt_store = SqliteStepAttemptStore::new(store);
        let command = AdmitStepAttempt {
            workspace_id: "ws".to_owned(),
            owner_principal_id: "owner".to_owned(),
            request_id: "admit-session-1".to_owned(),
            task_id: "task-1".to_owned(),
            step_id: "step-1".to_owned(),
            expected_task_version: 1,
            expected_step_version: 1,
            expected_plan_revision: 1,
            expected_task_spec_revision: 1,
            expected_previous_epoch: 0,
            attempt_id: "attempt-session-1".to_owned(),
            lease_id: "lease-session-1".to_owned(),
            parent_attempt_id: None,
            delegation_profile_id: None,
            delegation_profile_revision: None,
            capability_grant_ids: vec![],
            failover_class: "SAFE_PORTABLE".to_owned(),
            agent_binding_id: "binding-1".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            environment_id: "environment-attempt-1".to_owned(),
            agent_session_id: Some("session-attempt-1".to_owned()),
            endpoint_id: Some("endpoint-1".to_owned()),
            dependency_plan_digest: plan_digest,
            fencing_token_digest: FENCE.to_owned(),
            issuer_key_version: 1,
            lease_duration_ms: 60_000,
            budget_admission_decision_ref: "budget-unsupported".to_owned(),
            expected_budget_reservation_ids: vec![],
            events: storage_core::AttemptAdmissionEvents {
                attempt: event("attempt-session-event"),
                lease: event("lease-session-event"),
                step: event("step-session-event"),
                task_status: Some(event("task-session-event")),
                budget: vec![],
            },
        };
        let committed = attempt_store
            .admit_step_attempt(command)
            .expect("lead Attempt with STARTING session commits");
        assert_eq!(
            committed.attempt.agent_session_id.as_deref(),
            Some("session-attempt-1")
        );
        assert_eq!(committed.attempt.environment_id, "environment-attempt-1");
        let connection =
            Connection::open(state_database(&directory)).expect("reopen fixture database");
        let (scope, status, environment_id, attempt_id): (String, String, String, String) =
            connection
                .query_row(
                    "SELECT scope_kind, status, environment_id, attempt_id
                     FROM agent_sessions WHERE agent_session_id = 'session-attempt-1'",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .expect("STARTING AgentSession row");
        assert_eq!(scope, "ATTEMPT_EXECUTION");
        assert_eq!(status, "STARTING");
        assert_eq!(environment_id, "environment-attempt-1");
        assert_eq!(attempt_id, "attempt-session-1");
        let (lifetime, sharing, owner_attempt): (String, String, String) = connection
            .query_row(
                "SELECT lifetime, sharing_scope, owner_attempt_id
                 FROM environments WHERE environment_id = 'environment-attempt-1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("ATTEMPT_PRIVATE Environment row");
        assert_eq!(lifetime, "ATTEMPT");
        assert_eq!(sharing, "ATTEMPT_PRIVATE");
        assert_eq!(owner_attempt, "attempt-session-1");
    }

    #[test]
    fn lead_attempt_admission_reuses_preprepared_attempt_private_environment() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        let plan_digest = seed_ready_task(&directory);
        let connection =
            Connection::open(state_database(&directory)).expect("reopen fixture database");
        connection
            .pragma_update(None, "foreign_keys", false)
            .expect("relax fixture foreign keys for pre-prepared Environment");
        connection
            .execute_batch(&format!(
                "INSERT INTO environments(
                    environment_id,runtime_id,provider_kind,class,lifetime,owner_workspace_id,
                    owner_task_id,owner_attempt_id,sharing_scope,name,created_by_incarnation_id,
                    status,health,budget_enforcement_policy,budget_enforcement,source_resources_json,
                    resource_limits_json,network_policy_json,budget_ceiling_json,backup_policy,
                    isolation_json,created_at,updated_at,version
                 ) VALUES (
                    'environment-prepped-1','runtime','local-bubblewrap','LOCAL_WORKSPACE','ATTEMPT','ws',
                    'task-1','attempt-prepped-1','ATTEMPT_PRIVATE','attempt-attempt-prepped-1-environment',
                    'incarnation','READY','HEALTHY','ALLOW_HOST_MONITORED','HOST_MONITORED','[]',
                    '{{\"cpu_millis\":1000,\"memory_bytes\":268435456,\"storage_bytes\":67108864,\"max_processes\":32,\"max_lifetime_seconds\":300}}',
                    '{{\"mode\":\"NONE\",\"allowed_domains\":[],\"max_response_bytes\":0,\"max_download_bytes\":0,\"deny_private_networks\":true}}',
                    '{{\"max_wall_time_ms\":300000,\"max_cost_minor_units\":null,\"currency\":null,\"max_tokens\":null,\"max_child_attempts\":0,\"max_concurrency\":1}}',
                    'EXCLUDED',
                    '{{\"filesystem\":\"PRIVATE_COPY\",\"process\":\"NAMESPACE\",\"network\":\"NONE\",\"write_scope\":{{\"workspace_id\":\"ws\",\"resource_ids\":[]}}}}',
                    '{AT}','{AT}',1
                 );"
            ))
            .expect("seed pre-prepared ATTEMPT_PRIVATE Environment");
        drop(connection);
        let attempt_store = SqliteStepAttemptStore::new(store);
        let command = AdmitStepAttempt {
            workspace_id: "ws".to_owned(),
            owner_principal_id: "owner".to_owned(),
            request_id: "admit-prepped-1".to_owned(),
            task_id: "task-1".to_owned(),
            step_id: "step-1".to_owned(),
            expected_task_version: 1,
            expected_step_version: 1,
            expected_plan_revision: 1,
            expected_task_spec_revision: 1,
            expected_previous_epoch: 0,
            attempt_id: "attempt-prepped-1".to_owned(),
            lease_id: "lease-prepped-1".to_owned(),
            parent_attempt_id: None,
            delegation_profile_id: None,
            delegation_profile_revision: None,
            capability_grant_ids: vec![],
            failover_class: "SAFE_PORTABLE".to_owned(),
            agent_binding_id: "binding-1".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            environment_id: "environment-prepped-1".to_owned(),
            agent_session_id: Some("session-prepped-1".to_owned()),
            endpoint_id: Some("endpoint-1".to_owned()),
            dependency_plan_digest: plan_digest,
            fencing_token_digest: FENCE.to_owned(),
            issuer_key_version: 1,
            lease_duration_ms: 60_000,
            budget_admission_decision_ref: "budget-unsupported".to_owned(),
            expected_budget_reservation_ids: vec![],
            events: storage_core::AttemptAdmissionEvents {
                attempt: event("attempt-prepped-event"),
                lease: event("lease-prepped-event"),
                step: event("step-prepped-event"),
                task_status: Some(event("task-prepped-event")),
                budget: vec![],
            },
        };
        let committed = attempt_store
            .admit_step_attempt(command)
            .expect("lead Attempt reuses pre-prepared ATTEMPT_PRIVATE Environment");
        assert_eq!(committed.attempt.environment_id, "environment-prepped-1");
        let connection =
            Connection::open(state_database(&directory)).expect("reopen fixture database");
        let version: i64 = connection
            .query_row(
                "SELECT version FROM environments WHERE environment_id = 'environment-prepped-1'",
                [],
                |row| row.get(0),
            )
            .expect("reused Environment row");
        assert_eq!(version, 1, "pre-prepared Environment must not be rewritten");
        let session_status: String = connection
            .query_row(
                "SELECT status FROM agent_sessions WHERE agent_session_id = 'session-prepped-1'",
                [],
                |row| row.get(0),
            )
            .expect("STARTING session");
        assert_eq!(session_status, "STARTING");
    }

    const FUTURE: &str = "2099-12-31T00:00:00.000000000Z";
    const HOST_ID: &str = "host-attempt-1";

    fn seed_attempt_execution_host_readiness(directory: &tempfile::TempDir) {
        let connection =
            Connection::open(state_database(directory)).expect("open fixture database");
        connection
            .pragma_update(None, "foreign_keys", false)
            .expect("relax fixture foreign keys");
        connection
            .execute_batch(&format!(
                "INSERT INTO agent_profiles(agent_profile_id,provider_key,display_name,discovered_at)
                 VALUES('profile-1','test-provider','Profile','{AT}');
                 INSERT INTO agent_endpoints(endpoint_id,agent_profile_id,protocol,topology,capabilities_json)
                 VALUES('endpoint-1','profile-1','ACP','PROCESS_ADAPTER','[]');
                 INSERT INTO agent_endpoint_bindings(endpoint_id,runtime_id,runtime_incarnation_id,endpoint_ref,observed_at,expires_at)
                 VALUES('endpoint-1','runtime','incarnation','local://endpoint-1','{AT}',NULL);
                 INSERT INTO agent_host_instances(
                    host_instance_id,runtime_id,runtime_incarnation_id,agent_profile_id,endpoint_id,
                    hosting_mode,state,ownership,started_at,last_used_at
                 ) VALUES (
                    '{HOST_ID}','runtime','incarnation','profile-1','endpoint-1',
                    'LOCAL_PER_SESSION','READY','LITECOWORK','{AT}','{AT}'
                 );
                 -- Empty {{}} policy makes json_extract(mode) NULL and fails host-ready EXISTS.
                 UPDATE agent_bindings
                    SET endpoint_selection_policy_json =
                        '{{\"mode\":\"AUTO_COMPATIBLE\",\"required_features\":[],\"preferred_topologies\":[\"PROCESS_ADAPTER\"]}}'
                  WHERE agent_binding_id='binding-1';"
            ))
            .expect("seed Attempt-execution host readiness");
    }

    fn seed_attempt_grant_and_activation(directory: &tempfile::TempDir, attempt_id: &str) {
        let capability_ref = serde_json::json!({
            "capability_id": storage_core::CORE_FILE_REPLACE_CAPABILITY_ID,
            "identity_kind": "CORE_BUILTIN",
            "source": storage_core::CORE_FILE_REPLACE_CAPABILITY_SOURCE,
            "component": storage_core::CORE_FILE_REPLACE_CAPABILITY_ID,
            "digest": storage_core::CORE_FILE_REPLACE_CAPABILITY_DIGEST,
        });
        let capability_ref_json =
            serde_json::to_string(&capability_ref).expect("encode capability ref");
        let operation = storage_core::CORE_FILE_REPLACE_CAPABILITY_ID;
        let allowed = serde_json::to_string(&serde_json::json!([operation])).expect("ops");
        let resource_scope = serde_json::to_string(&serde_json::json!({
            "resource_refs": [],
            "operation_ids": [operation],
            "constraints": {}
        }))
        .expect("scope");
        let granted_by = serde_json::to_string(&serde_json::json!({
            "kind": "CORE_TRUST",
            "policy_id": "litecowork.standard",
            "policy_revision": 1,
        }))
        .expect("granted_by");
        let connection =
            Connection::open(state_database(directory)).expect("open fixture database");
        connection
            .pragma_update(None, "foreign_keys", false)
            .expect("relax fixture foreign keys");
        connection
            .execute_batch(&format!(
                "INSERT INTO capability_grants(
                    capability_grant_id,scope_kind,task_id,attempt_id,capability_ref_json,
                    allowed_operations_json,resource_scope_json,secret_refs_json,granted_by_json,
                    expires_at,status,created_at,version
                 ) VALUES (
                    'grant-1','ATTEMPT_EXECUTION','task-1','{attempt_id}','{capability_ref_json}',
                    '{allowed}','{resource_scope}','[]','{granted_by}',
                    '{FUTURE}','ACTIVE','{AT}',1
                 );
                 INSERT INTO capability_activations(
                    activation_id,workspace_id,scope_kind,task_id,attempt_id,capability_ref_json,
                    runtime_id,runtime_incarnation_id,mode,status,health,created_at,updated_at,version
                 ) VALUES (
                    'activation-1','ws','ATTEMPT_EXECUTION','task-1','{attempt_id}','{capability_ref_json}',
                    'runtime','incarnation','{mode}','ACTIVE','HEALTHY','{AT}','{AT}',1
                 );",
                mode = storage_core::CORE_FILE_REPLACE_ACTIVATION_MODE
            ))
            .expect("seed Attempt grant and activation");
    }

    fn session_bound_admit_command(plan_digest: String, request_id: &str) -> AdmitStepAttempt {
        AdmitStepAttempt {
            workspace_id: "ws".to_owned(),
            owner_principal_id: "owner".to_owned(),
            request_id: request_id.to_owned(),
            task_id: "task-1".to_owned(),
            step_id: "step-1".to_owned(),
            expected_task_version: 1,
            expected_step_version: 1,
            expected_plan_revision: 1,
            expected_task_spec_revision: 1,
            expected_previous_epoch: 0,
            attempt_id: "attempt-session-1".to_owned(),
            lease_id: "lease-session-1".to_owned(),
            parent_attempt_id: None,
            delegation_profile_id: None,
            delegation_profile_revision: None,
            capability_grant_ids: vec![],
            failover_class: "SAFE_PORTABLE".to_owned(),
            agent_binding_id: "binding-1".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            environment_id: "environment-attempt-1".to_owned(),
            agent_session_id: Some("session-attempt-1".to_owned()),
            endpoint_id: Some("endpoint-1".to_owned()),
            dependency_plan_digest: plan_digest,
            fencing_token_digest: FENCE.to_owned(),
            issuer_key_version: 1,
            // Keep the lease live against wall-clock `now` for Invocation create.
            lease_duration_ms: 31_536_000_000,
            budget_admission_decision_ref: "budget-unsupported".to_owned(),
            expected_budget_reservation_ids: vec![],
            events: storage_core::AttemptAdmissionEvents {
                attempt: event(&format!("{request_id}-attempt")),
                lease: event(&format!("{request_id}-lease")),
                step: event(&format!("{request_id}-step")),
                task_status: Some(event(&format!("{request_id}-task"))),
                budget: vec![],
            },
        }
    }

    fn clear_shared_environment(directory: &tempfile::TempDir) {
        let connection =
            Connection::open(state_database(directory)).expect("open fixture database");
        connection
            .execute(
                "DELETE FROM environments WHERE environment_id = 'environment-1'",
                [],
            )
            .expect("remove seeded TASK_SHARED Environment");
    }

    fn activate_attempt_execution(
        store: &SqliteWorkspaceStore,
        environment_id: &str,
    ) -> storage_core::CommittedAttemptExecutionActivation {
        let activation = storage_core::ActivateAttemptExecutionSession {
            workspace_id: "ws".to_owned(),
            agent_session_id: "session-attempt-1".to_owned(),
            expected_session_version: 1,
            expected_attempt_version: 1,
            occurred_at: AT.to_owned(),
            host_instance_id: HOST_ID.to_owned(),
            native_session_ref: Some("native-attempt-1".to_owned()),
            session_event: storage_core::EventDraft {
                event_id: "event-session-started-1".to_owned(),
                workspace_id: "ws".to_owned(),
                entity_type: "AgentSession".to_owned(),
                entity_id: "session-attempt-1".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                entity_revision: 2,
                hlc_timestamp: AT.to_owned(),
                correlation_id: "corr-activate".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "agent.session.started.v1".to_owned(),
                payload: json!({
                    "agent_session_id": "session-attempt-1",
                    "scope": {
                        "kind": "ATTEMPT_EXECUTION",
                        "task_id": "task-1",
                        "attempt_id": "attempt-session-1",
                    },
                    "environment_id": environment_id,
                    "agent_binding_id": "binding-1",
                    "endpoint_id": "endpoint-1",
                    "runtime_id": "runtime",
                    "runtime_incarnation_id": "incarnation",
                    "task_spec_revision": 1,
                    "session_state": "ACTIVE",
                    "reported_at": AT,
                }),
                recorded_at: AT.to_owned(),
            },
            attempt_status_event: storage_core::EventDraft {
                event_id: "event-attempt-running-1".to_owned(),
                workspace_id: "ws".to_owned(),
                entity_type: "Attempt".to_owned(),
                entity_id: "attempt-session-1".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                entity_revision: 2,
                hlc_timestamp: AT.to_owned(),
                correlation_id: "corr-activate".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "attempt.status.changed.v1".to_owned(),
                payload: json!({
                    "attempt_id": "attempt-session-1",
                    "from": "PREPARING",
                    "to": "RUNNING",
                    "reason_code": "SESSION_READY",
                    "aggregate_version": 2,
                }),
                recorded_at: AT.to_owned(),
            },
        };
        storage_core::AgentSessionStore::activate_attempt_execution_session(store, activation)
            .expect("Attempt-execution activation commits")
    }

    #[test]
    fn attempt_execution_activation_commits_session_active_and_attempt_running() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        let plan_digest = seed_ready_task(&directory);
        clear_shared_environment(&directory);
        seed_attempt_execution_host_readiness(&directory);
        let attempt_store = SqliteStepAttemptStore::new(store.clone());
        attempt_store
            .admit_step_attempt(session_bound_admit_command(plan_digest, "admit-activate-1"))
            .expect("session-bound admit");

        let activated = activate_attempt_execution(&store, "environment-attempt-1");
        assert_eq!(activated.session.status, "ACTIVE");
        assert_eq!(activated.session.version, 2);
        assert_eq!(activated.attempt_id, "attempt-session-1");
        assert_eq!(activated.attempt_status, "RUNNING");
        assert_eq!(activated.attempt_version, 2);
        assert_eq!(
            activated.session_event.event_type,
            "agent.session.started.v1"
        );
        assert_eq!(
            activated.attempt_status_event.event_type,
            "attempt.status.changed.v1"
        );

        let connection =
            Connection::open(state_database(&directory)).expect("reopen fixture database");
        let session_status: String = connection
            .query_row(
                "SELECT status FROM agent_sessions WHERE agent_session_id='session-attempt-1'",
                [],
                |row| row.get(0),
            )
            .expect("session row");
        let attempt_status: String = connection
            .query_row(
                "SELECT status FROM attempts WHERE attempt_id='attempt-session-1'",
                [],
                |row| row.get(0),
            )
            .expect("attempt row");
        let host_state: String = connection
            .query_row(
                "SELECT state FROM agent_host_instances WHERE host_instance_id=?1",
                [HOST_ID],
                |row| row.get(0),
            )
            .expect("host row");
        let binding_count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM agent_session_host_bindings WHERE agent_session_id='session-attempt-1'",
                [],
                |row| row.get(0),
            )
            .expect("host binding count");
        assert_eq!(session_status, "ACTIVE");
        assert_eq!(attempt_status, "RUNNING");
        assert_eq!(host_state, "BUSY");
        assert_eq!(binding_count, 1);
    }

    #[test]
    fn attempt_execution_activation_refuses_expired_or_inactive_lease() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        let plan_digest = seed_ready_task(&directory);
        clear_shared_environment(&directory);
        seed_attempt_execution_host_readiness(&directory);
        let attempt_store = SqliteStepAttemptStore::new(store.clone());
        attempt_store
            .admit_step_attempt(session_bound_admit_command(plan_digest, "admit-activate-expired"))
            .expect("session-bound admit");
        let connection =
            Connection::open(state_database(&directory)).expect("open fixture database");
        connection
            .execute(
                "UPDATE execution_leases SET expires_at='2020-01-01T00:00:00.000000000Z'
                 WHERE lease_id='lease-session-1'",
                [],
            )
            .expect("expire lease");
        drop(connection);

        let activation = storage_core::ActivateAttemptExecutionSession {
            workspace_id: "ws".to_owned(),
            agent_session_id: "session-attempt-1".to_owned(),
            expected_session_version: 1,
            expected_attempt_version: 1,
            occurred_at: AT.to_owned(),
            host_instance_id: HOST_ID.to_owned(),
            native_session_ref: None,
            session_event: storage_core::EventDraft {
                event_id: "event-session-started-expired".to_owned(),
                workspace_id: "ws".to_owned(),
                entity_type: "AgentSession".to_owned(),
                entity_id: "session-attempt-1".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                entity_revision: 2,
                hlc_timestamp: AT.to_owned(),
                correlation_id: "corr-expired".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "agent.session.started.v1".to_owned(),
                payload: json!({
                    "agent_session_id": "session-attempt-1",
                    "scope": {
                        "kind": "ATTEMPT_EXECUTION",
                        "task_id": "task-1",
                        "attempt_id": "attempt-session-1",
                    },
                    "environment_id": "environment-attempt-1",
                    "agent_binding_id": "binding-1",
                    "endpoint_id": "endpoint-1",
                    "runtime_id": "runtime",
                    "runtime_incarnation_id": "incarnation",
                    "task_spec_revision": 1,
                    "session_state": "ACTIVE",
                    "reported_at": AT,
                }),
                recorded_at: AT.to_owned(),
            },
            attempt_status_event: storage_core::EventDraft {
                event_id: "event-attempt-running-expired".to_owned(),
                workspace_id: "ws".to_owned(),
                entity_type: "Attempt".to_owned(),
                entity_id: "attempt-session-1".to_owned(),
                origin_runtime_id: "runtime".to_owned(),
                entity_revision: 2,
                hlc_timestamp: AT.to_owned(),
                correlation_id: "corr-expired".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "attempt.status.changed.v1".to_owned(),
                payload: json!({
                    "attempt_id": "attempt-session-1",
                    "from": "PREPARING",
                    "to": "RUNNING",
                    "reason_code": "SESSION_READY",
                    "aggregate_version": 2,
                }),
                recorded_at: AT.to_owned(),
            },
        };
        let result =
            storage_core::AgentSessionStore::activate_attempt_execution_session(&store, activation);
        assert!(matches!(result, Err(StoreError::Invalid(_))));

        let connection =
            Connection::open(state_database(&directory)).expect("reopen fixture database");
        let session_status: String = connection
            .query_row(
                "SELECT status FROM agent_sessions WHERE agent_session_id='session-attempt-1'",
                [],
                |row| row.get(0),
            )
            .expect("session row");
        let attempt_status: String = connection
            .query_row(
                "SELECT status FROM attempts WHERE attempt_id='attempt-session-1'",
                [],
                |row| row.get(0),
            )
            .expect("attempt row");
        assert_eq!(session_status, "STARTING");
        assert_eq!(attempt_status, "PREPARING");
    }

    #[test]
    fn attempt_invocation_create_refuses_while_session_starting() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        let plan_digest = seed_ready_task(&directory);
        clear_shared_environment(&directory);
        let attempt_store = SqliteStepAttemptStore::new(store.clone());
        attempt_store
            .admit_step_attempt(session_bound_admit_command(plan_digest, "admit-create-starting"))
            .expect("session-bound admit leaves STARTING");
        seed_attempt_grant_and_activation(&directory, "attempt-session-1");
        let dispatch = crate::SqliteCapabilityDispatchStore::new(store);
        let result = dispatch.create_attempt_capability_invocation(
            storage_core::CreateAttemptCapabilityInvocationCommit {
                workspace_id: "ws".to_owned(),
                runtime_id: "runtime".to_owned(),
                runtime_incarnation_id: "incarnation".to_owned(),
                request_id: "request-create-while-starting".to_owned(),
                invocation_id: "inv-while-starting".to_owned(),
                capability_grant_id: "grant-1".to_owned(),
                task_id: "task-1".to_owned(),
                attempt_id: "attempt-session-1".to_owned(),
                capability_ref: json!({
                    "capability_id": storage_core::CORE_FILE_REPLACE_CAPABILITY_ID,
                    "identity_kind": "CORE_BUILTIN",
                    "source": storage_core::CORE_FILE_REPLACE_CAPABILITY_SOURCE,
                    "component": storage_core::CORE_FILE_REPLACE_CAPABILITY_ID,
                    "digest": storage_core::CORE_FILE_REPLACE_CAPABILITY_DIGEST,
                }),
                operation: storage_core::CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
                request_digest: format!("sha256:{}", "d".repeat(64)),
                execution_method: "DETERMINISTIC_LOCAL".to_owned(),
                event: storage_core::CapabilityInvocationEventContext {
                    event_id: "event-create-while-starting".to_owned(),
                    origin_runtime_id: "runtime".to_owned(),
                    origin_runtime_incarnation_id: "incarnation".to_owned(),
                    hlc_timestamp: AT.to_owned(),
                    correlation_id: "corr-create-starting".to_owned(),
                    causation_id: None,
                    recorded_at: AT.to_owned(),
                },
            },
        );
        assert!(matches!(result, Err(StoreError::Invalid(message)) if message.contains(
            "ATTEMPT_INVOCATION_CREATE_AUTHORITY_UNAVAILABLE"
        )));
    }

    #[test]
    fn attempt_execution_activation_then_create_attempt_capability_invocation_succeeds() {
        let directory = tempfile::tempdir().expect("temporary store");
        let store = test_store(&directory);
        let plan_digest = seed_ready_task(&directory);
        clear_shared_environment(&directory);
        seed_attempt_execution_host_readiness(&directory);
        let attempt_store = SqliteStepAttemptStore::new(store.clone());
        attempt_store
            .admit_step_attempt(session_bound_admit_command(
                plan_digest,
                "admit-activate-then-create",
            ))
            .expect("session-bound admit");
        let activated = activate_attempt_execution(&store, "environment-attempt-1");
        assert_eq!(activated.session.status, "ACTIVE");
        assert_eq!(activated.attempt_status, "RUNNING");
        seed_attempt_grant_and_activation(&directory, "attempt-session-1");

        let dispatch = crate::SqliteCapabilityDispatchStore::new(store);
        let committed = dispatch
            .create_attempt_capability_invocation(
                storage_core::CreateAttemptCapabilityInvocationCommit {
                    workspace_id: "ws".to_owned(),
                    runtime_id: "runtime".to_owned(),
                    runtime_incarnation_id: "incarnation".to_owned(),
                    request_id: "request-create-after-activate".to_owned(),
                    invocation_id: "inv-after-activate".to_owned(),
                    capability_grant_id: "grant-1".to_owned(),
                    task_id: "task-1".to_owned(),
                    attempt_id: "attempt-session-1".to_owned(),
                    capability_ref: json!({
                        "capability_id": storage_core::CORE_FILE_REPLACE_CAPABILITY_ID,
                        "identity_kind": "CORE_BUILTIN",
                        "source": storage_core::CORE_FILE_REPLACE_CAPABILITY_SOURCE,
                        "component": storage_core::CORE_FILE_REPLACE_CAPABILITY_ID,
                        "digest": storage_core::CORE_FILE_REPLACE_CAPABILITY_DIGEST,
                    }),
                    operation: storage_core::CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
                    request_digest: format!("sha256:{}", "d".repeat(64)),
                    execution_method: "DETERMINISTIC_LOCAL".to_owned(),
                    event: storage_core::CapabilityInvocationEventContext {
                        event_id: "event-create-after-activate".to_owned(),
                        origin_runtime_id: "runtime".to_owned(),
                        origin_runtime_incarnation_id: "incarnation".to_owned(),
                        hlc_timestamp: AT.to_owned(),
                        correlation_id: "corr-create-after".to_owned(),
                        causation_id: None,
                        recorded_at: AT.to_owned(),
                    },
                },
            )
            .expect("Invocation create after activation");
        assert!(!committed.replayed);
        assert_eq!(committed.invocation.invocation_id, "inv-after-activate");
        assert_eq!(
            committed.invocation.agent_session_id,
            "session-attempt-1"
        );
        assert_eq!(committed.invocation.status, storage_core::InvocationStatus::Created);
    }
}
