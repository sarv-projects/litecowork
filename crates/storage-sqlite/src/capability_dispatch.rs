//! Combined Trust + ApprovalUse + Invocation + Effect dispatch admission.
//!
//! One authoritative transaction rechecks the live owner/lease, grant,
//! activation, the exact Trust decision and the exact Approval, then
//! transitions the Invocation, links and starts its Effect, appends the single
//! `ApprovalUse`, and writes the state snapshots, events, audit record and
//! idempotency receipt together. A rejected admission writes nothing, and no
//! provider call may happen before this transaction commits.
//!
//! Migration v26 removes the blanket v15 creation block and allows the first
//! `DISPATCHED` transition only when an exact ApprovalUse has been consumed.
//! The schema's live-authority and ApprovalUse guards remain active; this
//! adapter rechecks Trust, the lease fence and the exact Approval in one writer.

use super::*;
use domain_effects::{EffectRecord, EffectState, ExecutionMethod};
use domain_invocations::{CapabilityInvocationRecord, InvocationStatus};
use serde::Serialize;
use serde_json::{Value, json};
use storage_core::{
    AdmitCapabilityDispatchCommit, AdmitEffectFreeInvocationDispatchCommit,
    CORE_FILE_REPLACE_ACTIVATION_MODE, CapabilityDispatchStore, CapabilityInvocationEventContext,
    CommittedCapabilityActivation, CommittedCapabilityDispatch, CommittedCapabilityInvocation,
    CreateAttemptCapabilityInvocationCommit, CreateEffectFreeCapabilityInvocationCommit,
    EffectEvidenceEventContext, EnsureAttemptCapabilityActivationCommit,
    EnsureCoreBuiltinAttemptActivationCommit,
};

#[derive(Clone)]
pub struct SqliteCapabilityDispatchStore {
    store: SqliteWorkspaceStore,
}

impl SqliteCapabilityDispatchStore {
    pub fn new(store: SqliteWorkspaceStore) -> Self {
        Self { store }
    }

    fn run<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut Connection) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        let (reply, receive) = mpsc::channel();
        self.store.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let _ = reply.send(operation(connection));
                }),
            },
            receive,
        )
    }
}

impl CapabilityDispatchStore for SqliteCapabilityDispatchStore {
    fn admit_capability_dispatch(
        &self,
        mut commit: AdmitCapabilityDispatchCommit,
    ) -> Result<CommittedCapabilityDispatch, StoreError> {
        commit.events.invocation.recorded_at =
            canonicalize_utc_timestamp(&commit.events.invocation.recorded_at)?;
        commit.events.effect.recorded_at =
            canonicalize_utc_timestamp(&commit.events.effect.recorded_at)?;
        commit.events.approval_use.recorded_at =
            canonicalize_utc_timestamp(&commit.events.approval_use.recorded_at)?;
        validate_commit(&commit)?;

        let principal = runtime_principal(&commit.runtime_id, &commit.runtime_incarnation_id);
        let fingerprint = digest(&canonical_json(&json!({
            "workspace_id": commit.workspace_id,
            "invocation_id": commit.invocation_id,
            "expected_invocation_version": commit.expected_invocation_version,
            "effect_id": commit.effect_id,
            "expected_effect_version": commit.expected_effect_version,
            "approval_id": commit.approval_id,
            "approval_use_id": commit.approval_use_id,
            "trust_decision": commit.trust_decision,
        }))?);

        // First pass: authorize, replay-check and run every admission check so
        // the exact resulting records can be hashed into their state blobs.
        let probe = commit.clone();
        let probe_principal = principal.clone();
        let probe_request_id = commit.request_id.clone();
        let probe_fingerprint = fingerprint.clone();
        let (prior, admission) = self.run(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            authorize_runtime(
                &transaction,
                &probe.workspace_id,
                &probe.runtime_id,
                &probe.runtime_incarnation_id,
            )?;
            let prior = load_replay(
                &transaction,
                &probe_principal,
                &probe_request_id,
                &probe_fingerprint,
            )?;
            let admission = if prior.is_none() {
                Some(verify_admission(&transaction, &probe)?)
            } else {
                None
            };
            transaction.commit().map_err(map_database_error)?;
            Ok((prior, admission))
        })?;
        if let Some(prior) = prior {
            return Ok(prior);
        }
        let admission = admission.ok_or_else(|| {
            StoreError::Integrity("Capability dispatch admission state is missing".to_owned())
        })?;

        let invocation_state = put_aggregate_state(
            &self.store,
            &commit.workspace_id,
            &admission.next_invocation,
            "application/vnd.litecowork.capability-invocation+json",
            admission.next_invocation.version,
        )?;
        let effect_state = put_aggregate_state(
            &self.store,
            &commit.workspace_id,
            &admission.next_effect,
            "application/vnd.litecowork.effect+json",
            admission.next_effect.version,
        )?;
        let approval_use_state = put_aggregate_state(
            &self.store,
            &commit.workspace_id,
            &approval_use_record(&commit, &admission),
            "application/vnd.litecowork.approval-use+json",
            1,
        )?;

        self.run(move |connection| {
            admit_transaction(
                connection,
                commit,
                principal,
                fingerprint,
                admission,
                invocation_state,
                effect_state,
                approval_use_state,
            )
        })
    }

    fn create_effect_free_capability_invocation(
        &self,
        mut commit: CreateEffectFreeCapabilityInvocationCommit,
    ) -> Result<CommittedCapabilityInvocation, StoreError> {
        commit.event.recorded_at = canonicalize_utc_timestamp(&commit.event.recorded_at)?;
        validate_effect_free_create_commit(&commit)?;
        let principal = runtime_principal(&commit.runtime_id, &commit.runtime_incarnation_id);
        let fingerprint = digest(&canonical_json(&json!({
            "kind": "effect_free_invocation_create",
            "workspace_id": commit.workspace_id,
            "invocation_id": commit.invocation_id,
            "capability_grant_id": commit.capability_grant_id,
            "scope_kind": commit.scope_kind,
            "conversation_id": commit.conversation_id,
            "task_id": commit.task_id,
            "operation": commit.operation,
            "request_digest": commit.request_digest,
            "execution_method": commit.execution_method,
            "capability_ref": commit.capability_ref,
            "event": commit.event,
        }))?);

        let probe = commit.clone();
        let probe_principal = principal.clone();
        let probe_request = commit.request_id.clone();
        let probe_fingerprint = fingerprint.clone();
        let (prior, authority) = self.run(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            authorize_runtime(
                &transaction,
                &probe.workspace_id,
                &probe.runtime_id,
                &probe.runtime_incarnation_id,
            )?;
            if let Some(prior) = load_effect_free_replay(
                &transaction,
                &probe_principal,
                &probe_request,
                &probe_fingerprint,
            )? {
                transaction.commit().map_err(map_database_error)?;
                return Ok((Some(prior), None));
            }
            let authority = resolve_effect_free_create_authority(&transaction, &probe)?;
            transaction.commit().map_err(map_database_error)?;
            Ok((None, Some(authority)))
        })?;
        if let Some(prior) = prior {
            return Ok(prior);
        }
        let authority = authority.ok_or_else(|| {
            StoreError::Integrity("Effect-free Invocation create authority is missing".to_owned())
        })?;
        let created_at = commit.event.recorded_at.clone();
        let record = CapabilityInvocationRecord {
            invocation_id: commit.invocation_id.clone(),
            workspace_id: commit.workspace_id.clone(),
            scope_kind: commit.scope_kind.clone(),
            conversation_id: commit.conversation_id.clone(),
            task_id: commit.task_id.clone(),
            attempt_id: None,
            agent_session_id: authority.agent_session_id.clone(),
            capability_grant_id: commit.capability_grant_id.clone(),
            activation_id: authority.activation_id.clone(),
            capability_ref: commit.capability_ref.clone(),
            operation: commit.operation.clone(),
            request_digest: commit.request_digest.clone(),
            execution_method: commit.execution_method.clone(),
            action_batch_id: None,
            action_batch_ordinal: None,
            action_batch_operation_count: None,
            action_batch_digest: None,
            idempotency_key: None,
            status: InvocationStatus::Created,
            provider_task_status: None,
            provider_task_created_at: None,
            provider_task_expires_at: None,
            provider_task_ttl_ms: None,
            provider_poll_after_ms: None,
            provider_updated_at: None,
            partial_result_refs: json!([]),
            result_refs: json!([]),
            effect_id: None,
            failure: None,
            created_at: created_at.clone(),
            updated_at: created_at,
            completed_at: None,
            version: 1,
        };
        record.validate().map_err(|_| {
            StoreError::Invalid("EFFECT_FREE_INVOCATION_CREATE_INVALID".to_owned())
        })?;
        let invocation_state = put_aggregate_state(
            &self.store,
            &commit.workspace_id,
            &record,
            "application/vnd.litecowork.capability-invocation+json",
            record.version,
        )?;
        self.run(move |connection| {
            effect_free_create_transaction(
                connection,
                commit,
                principal,
                fingerprint,
                authority,
                record,
                invocation_state,
            )
        })
    }

    fn create_attempt_capability_invocation(
        &self,
        mut commit: CreateAttemptCapabilityInvocationCommit,
    ) -> Result<CommittedCapabilityInvocation, StoreError> {
        commit.event.recorded_at = canonicalize_utc_timestamp(&commit.event.recorded_at)?;
        validate_attempt_create_commit(&commit)?;
        let principal = runtime_principal(&commit.runtime_id, &commit.runtime_incarnation_id);
        let fingerprint = digest(&canonical_json(&json!({
            "kind": "attempt_invocation_create",
            "workspace_id": commit.workspace_id,
            "invocation_id": commit.invocation_id,
            "capability_grant_id": commit.capability_grant_id,
            "task_id": commit.task_id,
            "attempt_id": commit.attempt_id,
            "operation": commit.operation,
            "request_digest": commit.request_digest,
            "execution_method": commit.execution_method,
            "capability_ref": commit.capability_ref,
            "event": commit.event,
        }))?);

        let probe = commit.clone();
        let probe_principal = principal.clone();
        let probe_request = commit.request_id.clone();
        let probe_fingerprint = fingerprint.clone();
        let (prior, authority) = self.run(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            authorize_runtime(
                &transaction,
                &probe.workspace_id,
                &probe.runtime_id,
                &probe.runtime_incarnation_id,
            )?;
            if let Some(prior) = load_effect_free_replay(
                &transaction,
                &probe_principal,
                &probe_request,
                &probe_fingerprint,
            )? {
                transaction.commit().map_err(map_database_error)?;
                return Ok((Some(prior), None));
            }
            let authority = resolve_attempt_create_authority(&transaction, &probe)?;
            transaction.commit().map_err(map_database_error)?;
            Ok((None, Some(authority)))
        })?;
        if let Some(prior) = prior {
            return Ok(prior);
        }
        let authority = authority.ok_or_else(|| {
            StoreError::Integrity("Attempt Invocation create authority is missing".to_owned())
        })?;
        let created_at = commit.event.recorded_at.clone();
        let record = CapabilityInvocationRecord {
            invocation_id: commit.invocation_id.clone(),
            workspace_id: commit.workspace_id.clone(),
            scope_kind: "ATTEMPT_EXECUTION".to_owned(),
            conversation_id: None,
            task_id: Some(commit.task_id.clone()),
            attempt_id: Some(commit.attempt_id.clone()),
            agent_session_id: authority.agent_session_id.clone(),
            capability_grant_id: commit.capability_grant_id.clone(),
            activation_id: authority.activation_id.clone(),
            capability_ref: commit.capability_ref.clone(),
            operation: commit.operation.clone(),
            request_digest: commit.request_digest.clone(),
            execution_method: commit.execution_method.clone(),
            action_batch_id: None,
            action_batch_ordinal: None,
            action_batch_operation_count: None,
            action_batch_digest: None,
            idempotency_key: None,
            status: InvocationStatus::Created,
            provider_task_status: None,
            provider_task_created_at: None,
            provider_task_expires_at: None,
            provider_task_ttl_ms: None,
            provider_poll_after_ms: None,
            provider_updated_at: None,
            partial_result_refs: json!([]),
            result_refs: json!([]),
            effect_id: None,
            failure: None,
            created_at: created_at.clone(),
            updated_at: created_at,
            completed_at: None,
            version: 1,
        };
        record.validate().map_err(|_| {
            StoreError::Invalid("ATTEMPT_INVOCATION_CREATE_INVALID".to_owned())
        })?;
        let invocation_state = put_aggregate_state(
            &self.store,
            &commit.workspace_id,
            &record,
            "application/vnd.litecowork.capability-invocation+json",
            record.version,
        )?;
        self.run(move |connection| {
            attempt_create_transaction(
                connection,
                commit,
                principal,
                fingerprint,
                authority,
                record,
                invocation_state,
            )
        })
    }

    fn ensure_core_builtin_attempt_activation(
        &self,
        mut commit: EnsureCoreBuiltinAttemptActivationCommit,
    ) -> Result<CommittedCapabilityActivation, StoreError> {
        commit.recorded_at = canonicalize_utc_timestamp(&commit.recorded_at)?;
        validate_core_builtin_activation_commit(&commit)?;
        let principal = runtime_principal(&commit.runtime_id, &commit.runtime_incarnation_id);
        let fingerprint = digest(&canonical_json(&json!({
            "kind": "core_builtin_attempt_activation_ensure",
            "workspace_id": commit.workspace_id,
            "activation_id": commit.activation_id,
            "task_id": commit.task_id,
            "attempt_id": commit.attempt_id,
            "capability_ref": commit.capability_ref,
            "runtime_id": commit.runtime_id,
            "runtime_incarnation_id": commit.runtime_incarnation_id,
        }))?);

        let probe = commit.clone();
        let probe_principal = principal.clone();
        let probe_request = commit.request_id.clone();
        let probe_fingerprint = fingerprint.clone();
        self.run(move |connection| {
            ensure_core_builtin_activation_transaction(
                connection,
                probe,
                probe_principal,
                probe_request,
                probe_fingerprint,
            )
        })
    }

    fn ensure_attempt_capability_activation(
        &self,
        mut commit: EnsureAttemptCapabilityActivationCommit,
    ) -> Result<CommittedCapabilityActivation, StoreError> {
        commit.recorded_at = canonicalize_utc_timestamp(&commit.recorded_at)?;
        validate_attempt_activation_commit(&commit)?;
        let principal = runtime_principal(&commit.runtime_id, &commit.runtime_incarnation_id);
        let fingerprint = digest(&canonical_json(&json!({
            "kind": "attempt_capability_activation_ensure",
            "workspace_id": commit.workspace_id,
            "activation_id": commit.activation_id,
            "task_id": commit.task_id,
            "attempt_id": commit.attempt_id,
            "capability_ref": commit.capability_ref,
            "mode": commit.mode,
            "runtime_id": commit.runtime_id,
            "runtime_incarnation_id": commit.runtime_incarnation_id,
        }))?);
        let probe = commit.clone();
        let probe_principal = principal.clone();
        let probe_request = commit.request_id.clone();
        let probe_fingerprint = fingerprint.clone();
        self.run(move |connection| {
            ensure_attempt_capability_activation_transaction(
                connection,
                probe,
                probe_principal,
                probe_request,
                probe_fingerprint,
            )
        })
    }

    fn admit_effect_free_invocation_dispatch(
        &self,
        mut commit: AdmitEffectFreeInvocationDispatchCommit,
    ) -> Result<CommittedCapabilityInvocation, StoreError> {
        commit.event.recorded_at = canonicalize_utc_timestamp(&commit.event.recorded_at)?;
        validate_effect_free_commit(&commit)?;
        let principal = runtime_principal(&commit.runtime_id, &commit.runtime_incarnation_id);
        let fingerprint = digest(&canonical_json(&json!({
            "kind": "effect_free_invocation_dispatch",
            "workspace_id": commit.workspace_id,
            "invocation_id": commit.invocation_id,
            "expected_invocation_version": commit.expected_invocation_version,
            "event": commit.event,
        }))?);

        let probe = commit.clone();
        let probe_principal = principal.clone();
        let probe_request = commit.request_id.clone();
        let probe_fingerprint = fingerprint.clone();
        let (prior, current) = self.run(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            authorize_runtime(
                &transaction,
                &probe.workspace_id,
                &probe.runtime_id,
                &probe.runtime_incarnation_id,
            )?;
            if let Some(prior) = load_effect_free_replay(
                &transaction,
                &probe_principal,
                &probe_request,
                &probe_fingerprint,
            )? {
                transaction.commit().map_err(map_database_error)?;
                return Ok((Some(prior), None));
            }
            let current = verify_effect_free_dispatch(&transaction, &probe)?;
            transaction.commit().map_err(map_database_error)?;
            Ok((None, Some(current)))
        })?;
        if let Some(prior) = prior {
            return Ok(prior);
        }
        let current = current.ok_or_else(|| {
            StoreError::Integrity("Effect-free Invocation admission state is missing".to_owned())
        })?;
        let mut next = current.clone();
        next.status = InvocationStatus::Dispatched;
        next.updated_at = commit.event.recorded_at.clone();
        next.version = current
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("CapabilityInvocation version overflow".to_owned()))?;
        next.validate().map_err(|_| {
            StoreError::Invalid("EFFECT_FREE_INVOCATION_DISPATCH_INVALID".to_owned())
        })?;
        let invocation_state = put_aggregate_state(
            &self.store,
            &commit.workspace_id,
            &next,
            "application/vnd.litecowork.capability-invocation+json",
            next.version,
        )?;
        self.run(move |connection| {
            effect_free_dispatch_transaction(
                connection,
                commit,
                principal,
                fingerprint,
                current,
                next,
                invocation_state,
            )
        })
    }
}

fn validate_effect_free_commit(
    commit: &AdmitEffectFreeInvocationDispatchCommit,
) -> Result<(), StoreError> {
    let texts = [
        commit.workspace_id.as_str(),
        commit.runtime_id.as_str(),
        commit.runtime_incarnation_id.as_str(),
        commit.request_id.as_str(),
        commit.invocation_id.as_str(),
    ];
    if texts.iter().any(|value| {
        value.trim().is_empty() || value.len() > 512 || value.chars().any(char::is_control)
    }) || commit.expected_invocation_version == 0
    {
        return Err(StoreError::Invalid(
            "EFFECT_FREE_INVOCATION_DISPATCH_COMMAND_INVALID".to_owned(),
        ));
    }
    validate_invocation_event_context(&commit.event)
}

#[derive(Clone, Debug)]
struct EffectFreeCreateAuthority {
    agent_session_id: String,
    activation_id: String,
}

type AttemptCreateAuthority = EffectFreeCreateAuthority;

fn load_activation_ensure_replay(
    transaction: &Transaction<'_>,
    principal: &str,
    request_id: &str,
    fingerprint: &str,
) -> Result<Option<CommittedCapabilityActivation>, StoreError> {
    let prior: Option<(String, Option<String>)> = transaction
        .query_row(
            "SELECT request_digest,response_json FROM request_dedup WHERE principal_id=?1 AND request_id=?2",
            params![principal, request_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    match prior {
        None => Ok(None),
        Some((digest, response)) if digest == fingerprint => response
            .map(|value| {
                let mut committed: CommittedCapabilityActivation = serde_json::from_str(&value)
                    .map_err(|_| {
                        StoreError::Integrity(
                            "Core builtin Activation ensure receipt is corrupt".to_owned(),
                        )
                    })?;
                committed.replayed = true;
                Ok(committed)
            })
            .transpose(),
        Some(_) => Err(StoreError::IdempotencyConflict),
    }
}

fn validate_core_builtin_activation_commit(
    commit: &EnsureCoreBuiltinAttemptActivationCommit,
) -> Result<(), StoreError> {
    let texts = [
        commit.workspace_id.as_str(),
        commit.runtime_id.as_str(),
        commit.runtime_incarnation_id.as_str(),
        commit.request_id.as_str(),
        commit.activation_id.as_str(),
        commit.task_id.as_str(),
        commit.attempt_id.as_str(),
        commit.recorded_at.as_str(),
    ];
    if texts.iter().any(|value| {
        value.trim().is_empty() || value.len() > 512 || value.chars().any(char::is_control)
    }) || !commit.capability_ref.is_object()
        || commit.capability_ref.is_null()
    {
        return Err(StoreError::Invalid(
            "CORE_BUILTIN_ACTIVATION_ENSURE_COMMAND_INVALID".to_owned(),
        ));
    }
    let identity_kind = commit
        .capability_ref
        .get("identity_kind")
        .and_then(Value::as_str);
    let capability_id = commit
        .capability_ref
        .get("capability_id")
        .and_then(Value::as_str);
    if identity_kind != Some("CORE_BUILTIN")
        || capability_id != Some(storage_core::CORE_FILE_REPLACE_CAPABILITY_ID)
    {
        return Err(StoreError::Invalid(
            "CORE_BUILTIN_ACTIVATION_ENSURE_CAPABILITY_INVALID".to_owned(),
        ));
    }
    Ok(())
}

fn validate_attempt_activation_commit(
    commit: &EnsureAttemptCapabilityActivationCommit,
) -> Result<(), StoreError> {
    let texts = [
        commit.workspace_id.as_str(),
        commit.runtime_id.as_str(),
        commit.runtime_incarnation_id.as_str(),
        commit.request_id.as_str(),
        commit.activation_id.as_str(),
        commit.task_id.as_str(),
        commit.attempt_id.as_str(),
        commit.mode.as_str(),
        commit.recorded_at.as_str(),
    ];
    if texts.iter().any(|value| {
        value.trim().is_empty() || value.len() > 512 || value.chars().any(char::is_control)
    }) || !commit.capability_ref.is_object()
        || commit.capability_ref.is_null()
    {
        return Err(StoreError::Invalid(
            "ATTEMPT_CAPABILITY_ACTIVATION_ENSURE_COMMAND_INVALID".to_owned(),
        ));
    }
    Ok(())
}

fn ensure_attempt_capability_activation_transaction(
    connection: &mut Connection,
    commit: EnsureAttemptCapabilityActivationCommit,
    principal: String,
    request_id: String,
    fingerprint: String,
) -> Result<CommittedCapabilityActivation, StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    authorize_runtime(
        &transaction,
        &commit.workspace_id,
        &commit.runtime_id,
        &commit.runtime_incarnation_id,
    )?;
    if let Some(prior) =
        load_activation_ensure_replay(&transaction, &principal, &request_id, &fingerprint)?
    {
        transaction.commit().map_err(map_database_error)?;
        return Ok(prior);
    }
    let capability_ref_json = encode(&commit.capability_ref)?;
    let existing: Option<String> = transaction
        .query_row(
            "SELECT activation_id FROM capability_activations
             WHERE workspace_id=?1
               AND scope_kind='ATTEMPT_EXECUTION'
               AND task_id=?2
               AND attempt_id=?3
               AND capability_ref_json=?4
               AND runtime_id=?5
               AND runtime_incarnation_id=?6
               AND status='ACTIVE'
             ORDER BY activation_id COLLATE BINARY
             LIMIT 1",
            params![
                commit.workspace_id,
                commit.task_id,
                commit.attempt_id,
                capability_ref_json,
                commit.runtime_id,
                commit.runtime_incarnation_id,
            ],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    if let Some(activation_id) = existing {
        let result = CommittedCapabilityActivation {
            activation_id,
            workspace_id: commit.workspace_id.clone(),
            scope_kind: "ATTEMPT_EXECUTION".to_owned(),
            task_id: commit.task_id.clone(),
            attempt_id: commit.attempt_id.clone(),
            status: "ACTIVE".to_owned(),
            mode: commit.mode.clone(),
            replayed: true,
        };
        let response = encode(&result)?;
        transaction
            .execute(
                "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at)
                 VALUES(?1,?2,?3,?4,?5,?6,NULL)",
                params![
                    principal,
                    request_id,
                    fingerprint,
                    response,
                    digest(response.as_bytes()),
                    commit.recorded_at,
                ],
            )
            .map_err(map_database_error)?;
        transaction.commit().map_err(map_database_error)?;
        return Ok(result);
    }
    let attempt_ok: bool = transaction
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM attempts a
               JOIN tasks t ON t.task_id=a.task_id AND t.workspace_id=?1
               WHERE a.task_id=?2 AND a.attempt_id=?3
                 AND a.status='RUNNING'
                 AND a.runtime_id=?4
                 AND a.runtime_incarnation_id=?5
             )",
            params![
                commit.workspace_id,
                commit.task_id,
                commit.attempt_id,
                commit.runtime_id,
                commit.runtime_incarnation_id,
            ],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !attempt_ok {
        return Err(StoreError::Invalid(
            "ATTEMPT_CAPABILITY_ACTIVATION_ATTEMPT_UNAVAILABLE".to_owned(),
        ));
    }
    let changed = transaction
        .execute(
            "INSERT INTO capability_activations(
                activation_id,workspace_id,scope_kind,task_id,attempt_id,capability_ref_json,
                runtime_id,runtime_incarnation_id,mode,status,health,created_at,updated_at,version
             ) VALUES (?1,?2,'ATTEMPT_EXECUTION',?3,?4,?5,?6,?7,?8,'ACTIVE','HEALTHY',?9,?9,1)",
            params![
                commit.activation_id,
                commit.workspace_id,
                commit.task_id,
                commit.attempt_id,
                capability_ref_json,
                commit.runtime_id,
                commit.runtime_incarnation_id,
                commit.mode,
                commit.recorded_at,
            ],
        )
        .map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Integrity(
            "Attempt capability Activation ensure did not insert exactly one row".to_owned(),
        ));
    }
    let result = CommittedCapabilityActivation {
        activation_id: commit.activation_id.clone(),
        workspace_id: commit.workspace_id.clone(),
        scope_kind: "ATTEMPT_EXECUTION".to_owned(),
        task_id: commit.task_id.clone(),
        attempt_id: commit.attempt_id.clone(),
        status: "ACTIVE".to_owned(),
        mode: commit.mode.clone(),
        replayed: false,
    };
    let response = encode(&result)?;
    transaction
        .execute(
            "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at)
             VALUES(?1,?2,?3,?4,?5,?6,NULL)",
            params![
                principal,
                request_id,
                fingerprint,
                response,
                digest(response.as_bytes()),
                commit.recorded_at,
            ],
        )
        .map_err(map_database_error)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(result)
}

fn ensure_core_builtin_activation_transaction(
    connection: &mut Connection,
    commit: EnsureCoreBuiltinAttemptActivationCommit,
    principal: String,
    request_id: String,
    fingerprint: String,
) -> Result<CommittedCapabilityActivation, StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    authorize_runtime(
        &transaction,
        &commit.workspace_id,
        &commit.runtime_id,
        &commit.runtime_incarnation_id,
    )?;
    if let Some(prior) =
        load_activation_ensure_replay(&transaction, &principal, &request_id, &fingerprint)?
    {
        transaction.commit().map_err(map_database_error)?;
        return Ok(prior);
    }
    // Prefer an existing ACTIVE Core activation for this Attempt on this incarnation.
    let capability_ref_json = encode(&commit.capability_ref)?;
    let existing: Option<String> = transaction
        .query_row(
            "SELECT activation_id FROM capability_activations
             WHERE workspace_id=?1
               AND scope_kind='ATTEMPT_EXECUTION'
               AND task_id=?2
               AND attempt_id=?3
               AND capability_ref_json=?4
               AND runtime_id=?5
               AND runtime_incarnation_id=?6
               AND status='ACTIVE'
             ORDER BY activation_id COLLATE BINARY
             LIMIT 1",
            params![
                commit.workspace_id,
                commit.task_id,
                commit.attempt_id,
                capability_ref_json,
                commit.runtime_id,
                commit.runtime_incarnation_id,
            ],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    if let Some(activation_id) = existing {
        let result = CommittedCapabilityActivation {
            activation_id,
            workspace_id: commit.workspace_id.clone(),
            scope_kind: "ATTEMPT_EXECUTION".to_owned(),
            task_id: commit.task_id.clone(),
            attempt_id: commit.attempt_id.clone(),
            status: "ACTIVE".to_owned(),
            mode: CORE_FILE_REPLACE_ACTIVATION_MODE.to_owned(),
            replayed: true,
        };
        let response = encode(&result)?;
        transaction
            .execute(
                "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at)
                 VALUES(?1,?2,?3,?4,?5,?6,NULL)",
                params![
                    principal,
                    request_id,
                    fingerprint,
                    response,
                    digest(response.as_bytes()),
                    commit.recorded_at,
                ],
            )
            .map_err(map_database_error)?;
        transaction.commit().map_err(map_database_error)?;
        return Ok(result);
    }

    // Attempt must be RUNNING on this Runtime incarnation before Activation.
    let attempt_ok: bool = transaction
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM attempts a
               JOIN tasks t ON t.task_id=a.task_id AND t.workspace_id=?1
               WHERE a.task_id=?2 AND a.attempt_id=?3
                 AND a.status='RUNNING'
                 AND a.runtime_id=?4
                 AND a.runtime_incarnation_id=?5
             )",
            params![
                commit.workspace_id,
                commit.task_id,
                commit.attempt_id,
                commit.runtime_id,
                commit.runtime_incarnation_id,
            ],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !attempt_ok {
        return Err(StoreError::Invalid(
            "CORE_BUILTIN_ACTIVATION_ATTEMPT_UNAVAILABLE".to_owned(),
        ));
    }

    let changed = transaction
        .execute(
            "INSERT INTO capability_activations(
                activation_id,workspace_id,scope_kind,task_id,attempt_id,capability_ref_json,
                runtime_id,runtime_incarnation_id,mode,status,health,created_at,updated_at,version
             ) VALUES (?1,?2,'ATTEMPT_EXECUTION',?3,?4,?5,?6,?7,?8,'ACTIVE','HEALTHY',?9,?9,1)",
            params![
                commit.activation_id,
                commit.workspace_id,
                commit.task_id,
                commit.attempt_id,
                capability_ref_json,
                commit.runtime_id,
                commit.runtime_incarnation_id,
                CORE_FILE_REPLACE_ACTIVATION_MODE,
                commit.recorded_at,
            ],
        )
        .map_err(map_database_error)?;
    if changed != 1 {
        return Err(StoreError::Integrity(
            "Core builtin Activation ensure did not insert exactly one row".to_owned(),
        ));
    }
    let result = CommittedCapabilityActivation {
        activation_id: commit.activation_id.clone(),
        workspace_id: commit.workspace_id.clone(),
        scope_kind: "ATTEMPT_EXECUTION".to_owned(),
        task_id: commit.task_id.clone(),
        attempt_id: commit.attempt_id.clone(),
        status: "ACTIVE".to_owned(),
        mode: CORE_FILE_REPLACE_ACTIVATION_MODE.to_owned(),
        replayed: false,
    };
    let response = encode(&result)?;
    transaction
        .execute(
            "INSERT INTO request_dedup(principal_id,request_id,request_digest,response_json,response_digest,created_at,expires_at)
             VALUES(?1,?2,?3,?4,?5,?6,NULL)",
            params![
                principal,
                request_id,
                fingerprint,
                response,
                digest(response.as_bytes()),
                commit.recorded_at,
            ],
        )
        .map_err(map_database_error)?;
    transaction.commit().map_err(map_database_error)?;
    Ok(result)
}

fn validate_attempt_create_commit(
    commit: &CreateAttemptCapabilityInvocationCommit,
) -> Result<(), StoreError> {
    let texts = [
        commit.workspace_id.as_str(),
        commit.runtime_id.as_str(),
        commit.runtime_incarnation_id.as_str(),
        commit.request_id.as_str(),
        commit.invocation_id.as_str(),
        commit.capability_grant_id.as_str(),
        commit.task_id.as_str(),
        commit.attempt_id.as_str(),
        commit.operation.as_str(),
        commit.request_digest.as_str(),
        commit.execution_method.as_str(),
    ];
    if texts.iter().any(|value| {
        value.trim().is_empty() || value.len() > 512 || value.chars().any(char::is_control)
    }) || !valid_digest(&commit.request_digest)
        || !commit.capability_ref.is_object()
        || commit.capability_ref.is_null()
    {
        return Err(StoreError::Invalid(
            "ATTEMPT_INVOCATION_CREATE_COMMAND_INVALID".to_owned(),
        ));
    }
    if !matches!(
        commit.execution_method.as_str(),
        "DETERMINISTIC_LOCAL" | "STRUCTURED_API"
    ) {
        return Err(StoreError::Invalid(
            "ATTEMPT_INVOCATION_CREATE_EXECUTION_METHOD_INVALID".to_owned(),
        ));
    }
    validate_invocation_event_context(&commit.event)
}

fn resolve_attempt_create_authority(
    transaction: &Transaction<'_>,
    commit: &CreateAttemptCapabilityInvocationCommit,
) -> Result<AttemptCreateAuthority, StoreError> {
    let capability_ref_json = encode(&commit.capability_ref)?;
    let row: Option<(String, String)> = transaction
        .query_row(
            "SELECT s.agent_session_id, a.activation_id
             FROM agent_sessions s
             JOIN live_agent_session_invocation_authority live
               ON live.agent_session_id = s.agent_session_id
             JOIN attempts att
               ON att.attempt_id = s.attempt_id
              AND att.task_id = s.task_id
             JOIN capability_grants g
               ON g.capability_grant_id = ?1
             JOIN capability_activations a
               ON a.workspace_id = s.workspace_id
             WHERE s.workspace_id = ?2
               AND s.scope_kind = 'ATTEMPT_EXECUTION'
               AND s.task_id = ?3
               AND s.attempt_id = ?4
               AND s.conversation_id IS NULL
               AND s.status = 'ACTIVE'
               AND s.runtime_id = ?5
               AND s.runtime_incarnation_id = ?6
               AND att.status = 'RUNNING'
               AND att.runtime_id = s.runtime_id
               AND att.runtime_incarnation_id = s.runtime_incarnation_id
               AND g.scope_kind = 'ATTEMPT_EXECUTION'
               AND g.task_id = ?3
               AND g.attempt_id = ?4
               AND g.capability_ref_json = ?7
               AND g.status = 'ACTIVE'
               AND (g.expires_at IS NULL OR julianday(g.expires_at) > julianday('now'))
               AND EXISTS (
                     SELECT 1 FROM json_each(g.allowed_operations_json) op
                     WHERE op.value = ?8
               )
               AND a.workspace_id = s.workspace_id
               AND a.scope_kind = 'ATTEMPT_EXECUTION'
               AND a.task_id = s.task_id
               AND a.attempt_id = s.attempt_id
               AND a.capability_ref_json = g.capability_ref_json
               AND a.runtime_id = s.runtime_id
               AND a.runtime_incarnation_id = s.runtime_incarnation_id
               AND a.status = 'ACTIVE'
             ORDER BY s.agent_session_id COLLATE BINARY, a.activation_id COLLATE BINARY
             LIMIT 1",
            params![
                commit.capability_grant_id,
                commit.workspace_id,
                commit.task_id,
                commit.attempt_id,
                commit.runtime_id,
                commit.runtime_incarnation_id,
                capability_ref_json,
                commit.operation,
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((agent_session_id, activation_id)) = row else {
        return Err(StoreError::Invalid(
            "ATTEMPT_INVOCATION_CREATE_AUTHORITY_UNAVAILABLE".to_owned(),
        ));
    };
    Ok(AttemptCreateAuthority {
        agent_session_id,
        activation_id,
    })
}

include!("capability_dispatch_parts/part01.rs");
include!("capability_dispatch_parts/part02.rs");
