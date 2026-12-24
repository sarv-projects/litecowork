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

include!("execution_parts/part01.rs");
include!("execution_parts/part02.rs");
