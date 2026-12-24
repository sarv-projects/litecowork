//! Authenticated Suggestions projection and event-backed expiry settlement.
//!
//! Expiry is a bounded system transition. Every item is independently atomic with
//! its canonical event, aggregate snapshot reference, and idempotency receipt. Other
//! Suggestion owner mutations and atomic TASK-proposal admission are implemented here;
//! proposal generation remains outside this adapter.

use super::*;
use domain_responsibility::{
    PrincipalKind, PrincipalRef, SUGGESTION_SERVICE_PRINCIPAL_ID, Suggestion, SuggestionAction,
    SuggestionExpiryStore, SuggestionGoalRef, SuggestionKind, SuggestionLatencyClass,
    SuggestionOwnerAction, SuggestionOwnerActionStore, SuggestionPage, SuggestionPreference,
    SuggestionPreferenceStore, SuggestionResourceRef, SuggestionServiceError, SuggestionServiceRef,
    SuggestionStatus, SuggestionVisibility,
};

type StoredSuggestionRow = (
    Option<String>,
    String,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    u64,
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuggestionReadError {
    Unauthorized,
    InvalidRequest,
    ExpiryPending,
    Storage,
}
impl std::fmt::Display for SuggestionReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for SuggestionReadError {}

#[derive(Clone, Debug)]
pub struct SuggestionEventContext {
    pub origin_runtime_id: String,
    pub correlation_id: String,
}

#[derive(Clone)]
pub struct SqliteSuggestionStore {
    store: SqliteWorkspaceStore,
    event_context: Option<SuggestionEventContext>,
}

impl SqliteSuggestionStore {
    pub fn new(store: SqliteWorkspaceStore) -> Self {
        Self {
            store,
            event_context: None,
        }
    }

    pub fn with_event_context(
        store: SqliteWorkspaceStore,
        event_context: SuggestionEventContext,
    ) -> Result<Self, SuggestionServiceError> {
        if event_context.origin_runtime_id.trim().is_empty()
            || event_context.correlation_id.trim().is_empty()
        {
            return Err(SuggestionServiceError::InvalidRequest);
        }
        Ok(Self {
            store,
            event_context: Some(event_context),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn list(
        &self,
        principal_id: &str,
        workspace_id: &str,
        status: Option<SuggestionStatus>,
        visibility: SuggestionVisibility,
        now: &str,
        after: Option<(String, String)>,
        limit: usize,
    ) -> Result<SuggestionPage, SuggestionReadError> {
        if principal_id.trim().is_empty()
            || workspace_id.trim().is_empty()
            || now.trim().is_empty()
            || !(1..=200).contains(&limit)
            || after
                .as_ref()
                .is_some_and(|(time, id)| time.is_empty() || id.is_empty())
        {
            return Err(SuggestionReadError::InvalidRequest);
        }
        let (principal, workspace, now) = (
            principal_id.to_owned(),
            workspace_id.to_owned(),
            now.to_owned(),
        );
        let after = after
            .map(|(time, id)| canonicalize_utc_timestamp(&time).map(|time| (time, id)))
            .transpose()
            .map_err(|_| SuggestionReadError::InvalidRequest)?;
        let status = status.map(status_name);
        let visibility = visibility_name(visibility);
        let (reply, receive) = mpsc::channel();
        self.store.execute_command(
            Command::Operation { operation: Box::new(move |connection| {
                let result = (|| {
                    let tx = connection.transaction().map_err(|_| SuggestionReadError::Storage)?;
                    authorize_owner(&tx, &principal, &workspace)?;
                    let expiry_pending: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM suggestions WHERE workspace_id = ?1 AND status = 'PROPOSED' AND expires_at <= ?2)",
                        params![workspace, now], |row| row.get(0),
                    ).map_err(|_| SuggestionReadError::Storage)?;
                    if expiry_pending { return Err(SuggestionReadError::ExpiryPending); }
                    let mut statement = tx.prepare(
                        "SELECT suggestion_id FROM suggestions WHERE workspace_id = ?1 AND (?2 IS NULL OR status = ?2) AND (status <> 'PROPOSED' OR expires_at > ?3) AND (status <> 'PROPOSED' OR ?4 = 'ALL' OR (?4 = 'VISIBLE' AND (snoozed_until IS NULL OR snoozed_until <= ?3)) OR (?4 = 'SNOOZED' AND snoozed_until > ?3)) AND (?5 IS NULL OR created_at < ?5 OR (created_at = ?5 AND suggestion_id < ?6)) ORDER BY created_at DESC, suggestion_id DESC LIMIT ?7"
                    ).map_err(|_| SuggestionReadError::Storage)?;
                    let ids = statement.query_map(
                        params![workspace, status, now, visibility, after.as_ref().map(|value| value.0.as_str()), after.as_ref().map(|value| value.1.as_str()), (limit + 1) as i64],
                        |row| row.get::<_, String>(0),
                    ).map_err(|_| SuggestionReadError::Storage)?
                        .collect::<rusqlite::Result<Vec<_>>>().map_err(|_| SuggestionReadError::Storage)?;
                    let more = ids.len() > limit;
                    let mut items = Vec::new();
                    for id in ids.into_iter().take(limit) {
                        items.push(load_suggestion(&tx, &workspace, &id)?);
                    }
                    let next = if more { items.last().map(|item| (item.created_at.clone(), item.suggestion_id.clone())) } else { None };
                    Ok(SuggestionPage { items, next })
                })();
                let _ = reply.send(Ok(result));
            }) },
            receive,
        ).map_err(|_| SuggestionReadError::Storage)?
    }

    pub fn get(
        &self,
        principal_id: &str,
        workspace_id: &str,
        suggestion_id: &str,
    ) -> Result<Option<Suggestion>, SuggestionReadError> {
        if principal_id.trim().is_empty()
            || workspace_id.trim().is_empty()
            || suggestion_id.trim().is_empty()
        {
            return Err(SuggestionReadError::InvalidRequest);
        }
        let principal = principal_id.to_owned();
        let workspace = workspace_id.to_owned();
        let id = suggestion_id.to_owned();
        let (reply, receive) = mpsc::channel();
        self.store
            .execute_command(
                Command::Operation {
                    operation: Box::new(move |connection| {
                        let result = (|| {
                            let tx = connection
                                .transaction()
                                .map_err(|_| SuggestionReadError::Storage)?;
                            authorize_owner(&tx, &principal, &workspace)?;
                            load_suggestion_optional(&tx, &workspace, &id)
                        })();
                        let _ = reply.send(Ok(result));
                    }),
                },
                receive,
            )
            .map_err(|_| SuggestionReadError::Storage)?
    }
}

impl SuggestionPreferenceStore for SqliteSuggestionStore {
    fn list_kind_preferences(
        &self,
        owner_principal_id: &str,
        workspace_id: &str,
    ) -> Result<Vec<SuggestionPreference>, SuggestionServiceError> {
        if owner_principal_id.trim().is_empty() || workspace_id.trim().is_empty() {
            return Err(SuggestionServiceError::InvalidRequest);
        }
        let (owner, workspace) = (owner_principal_id.to_owned(), workspace_id.to_owned());
        let (reply, receive) = mpsc::channel();
        self.store.execute_command(
            Command::Operation { operation: Box::new(move |connection| {
                let result = (|| {
                    let tx = connection.transaction().map_err(|_| SuggestionServiceError::Storage)?;
                    authorize_active_suggestion_owner(&tx, &owner, &workspace)?;
                    let mut preferences = vec![
                        default_preference(&workspace, SuggestionKind::TaskOpportunity),
                        default_preference(&workspace, SuggestionKind::RoutineOpportunity),
                        default_preference(&workspace, SuggestionKind::AutomationOpportunity),
                    ];
                    let mut statement = tx.prepare(
                        "SELECT kind, muted, updated_at, version FROM suggestion_preferences WHERE workspace_id = ?1",
                    ).map_err(|_| SuggestionServiceError::Storage)?;
                    let rows = statement.query_map(params![workspace], |row| Ok((
                        row.get::<_, String>(0)?, row.get::<_, bool>(1)?, row.get::<_, String>(2)?, from_row_u64(row, 3)?,
                    ))).map_err(|_| SuggestionServiceError::Storage)?
                        .collect::<rusqlite::Result<Vec<_>>>().map_err(|_| SuggestionServiceError::Storage)?;
                    for (kind, muted, updated_at, version) in rows {
                        let kind = parse_kind(&kind).map_err(map_read_error)?;
                        if let Some(pref) = preferences.iter_mut().find(|pref| pref.kind == kind) {
                            *pref = SuggestionPreference { workspace_id: workspace.clone(), kind, muted, updated_at: Some(updated_at), version };
                        }
                    }
                    Ok(preferences)
                })();
                let _ = reply.send(Ok(result));
            }) }, receive,
        ).map_err(|_| SuggestionServiceError::Storage)?
    }

    fn set_kind_preference(
        &mut self,
        owner_principal_id: &str,
        workspace_id: &str,
        kind: SuggestionKind,
        muted: bool,
        expected_version: u64,
        request_id: &str,
        as_of: &str,
    ) -> Result<SuggestionPreference, SuggestionServiceError> {
        if owner_principal_id.trim().is_empty()
            || workspace_id.trim().is_empty()
            || !super::valid_shared_idempotency_key(request_id)
        {
            return Err(SuggestionServiceError::InvalidRequest);
        }
        let context = self
            .event_context
            .clone()
            .ok_or(SuggestionServiceError::InvalidRequest)?;
        let as_of = canonicalize_utc_timestamp(as_of)
            .map_err(|_| SuggestionServiceError::InvalidRequest)?;
        let owner = owner_principal_id.to_owned();
        let workspace = workspace_id.to_owned();
        let request_id = request_id.to_owned();
        let kind_name = kind_name(kind).to_owned();
        let fingerprint = digest(
            &canonical_json(&json!({
                "workspace_id": workspace,
                "kind": kind_name,
                "muted": muted,
                "expected_version": expected_version,
            }))
            .map_err(|_| SuggestionServiceError::InvalidRequest)?,
        );
        let blobs = Arc::clone(&self.store.inner.blobs);
        let (reply, receive) = mpsc::channel();
        self.store
            .execute_command(
                Command::Operation {
                    operation: Box::new(move |connection| {
                        let result = execute_preference_change(
                            connection,
                            blobs.as_ref(),
                            &owner,
                            &workspace,
                            kind,
                            muted,
                            expected_version,
                            &request_id,
                            &fingerprint,
                            &as_of,
                            &context,
                        );
                        let _ = reply.send(Ok(result));
                    }),
                },
                receive,
            )
            .map_err(|_| SuggestionServiceError::Storage)?
    }
}

impl storage_core::SuggestionTaskAcceptanceStore for SqliteWorkspaceStore {
    fn create_task_from_suggestion(
        &self,
        mut commit: storage_core::SuggestedTaskCreateCommit,
    ) -> Result<storage_core::SuggestionTaskAcceptanceReceipt, StoreError> {
        if commit.suggestion_id.trim().is_empty()
            || commit.expected_suggestion_version == 0
            || commit.task.request.principal_id.trim().is_empty()
            || commit.task.request.request_id.trim().is_empty()
        {
            return Err(StoreError::Invalid(
                "Suggestion acceptance identity is invalid".to_owned(),
            ));
        }

        super::canonicalize_task_timestamps(&mut commit.task)?;
        commit.accepted_at = super::canonicalize_utc_timestamp(&commit.accepted_at)?;
        commit.suggestion_event.recorded_at =
            super::canonicalize_utc_timestamp(&commit.suggestion_event.recorded_at)?;
        super::validate_task_create_commit(&commit.task)?;
        validate_suggestion_acceptance_commit(&commit)?;

        if let Some(receipt) = self.get_suggestion_task_acceptance_receipt(
            &commit.task.request.principal_id,
            &commit.task.task.workspace_id,
            &commit.suggestion_id,
            commit.expected_suggestion_version,
            &commit.task.request.request_id,
            &commit.task.task.task_id,
        )? {
            return Ok(receipt);
        }
        commit.task.initial_spec_revision.delegation_policy_snapshot =
            Some(self.resolve_task_delegation_policy_before_blob(
                &commit.task.request.principal_id,
                &commit.task.task.workspace_id,
                commit.task.task.origin_coworker_id.as_deref(),
                commit.task.task.origin_coworker_revision,
                &commit.task.initial_spec_revision.created_at,
            )?);

        let workspace = commit.task.task.workspace_id.clone();
        let owner = commit.task.request.principal_id.clone();
        let suggestion_id = commit.suggestion_id.clone();
        let current = SqliteSuggestionStore::new(self.clone())
            .get(&owner, &workspace, &suggestion_id)
            .map_err(|error| match error {
                SuggestionReadError::Unauthorized => StoreError::Invalid(
                    "authenticated Principal does not own this Workspace".to_owned(),
                ),
                SuggestionReadError::InvalidRequest => {
                    StoreError::Invalid("Suggestion acceptance is invalid".to_owned())
                }
                _ => StoreError::NotFound,
            })?
            .ok_or(StoreError::NotFound)?;
        // A retry may race the first commit after reading a PROPOSED Suggestion.
        // Keep the accepted snapshot so the transaction can validate the stored Task
        // request receipt and return its original READY link. A different request key
        // conflicts before another Task is admitted.
        let accepted = match current.status {
            SuggestionStatus::Proposed => prepare_task_acceptance(&current, &commit)?,
            SuggestionStatus::Accepted => current.clone(),
            _ => {
                return Err(StoreError::Conflict {
                    expected: Some(commit.expected_suggestion_version),
                    actual: Some(current.version),
                });
            }
        };

        let task_snapshot = storage_core::TaskAggregateSnapshot {
            task: commit.task.task.clone(),
            current_spec_revision: commit.task.initial_spec_revision.clone(),
            current_plan_revision: None,
            current_steps: Vec::new(),
        };
        let task_state_bytes = super::canonical_json(&task_snapshot)?;
        let task_blob = self.inner.blobs.put(
            &workspace,
            BlobPurpose::AggregateState,
            &task_state_bytes,
            super::TASK_STATE_MEDIA_TYPE,
        )?;
        if task_blob.size_bytes != task_state_bytes.len() as u64
            || self
                .inner
                .blobs
                .get(&workspace, BlobPurpose::AggregateState, &task_blob)?
                != task_state_bytes
        {
            return Err(StoreError::Integrity(
                "Task aggregate state failed blob verification".to_owned(),
            ));
        }
        let task_state_ref = AggregateStateRef {
            blob: task_blob,
            entity_revision: commit.task.task.version,
            record_schema_version: 1,
        };

        let suggestion_state_bytes = super::canonical_json(&accepted)?;
        let suggestion_blob = self.inner.blobs.put(
            &workspace,
            BlobPurpose::AggregateState,
            &suggestion_state_bytes,
            "application/vnd.litecow.suggestion+json",
        )?;
        if suggestion_blob.digest != super::digest(&suggestion_state_bytes)
            || suggestion_blob.size_bytes != suggestion_state_bytes.len() as u64
            || self
                .inner
                .blobs
                .get(&workspace, BlobPurpose::AggregateState, &suggestion_blob)?
                != suggestion_state_bytes
        {
            return Err(StoreError::Integrity(
                "Suggestion aggregate state failed blob verification".to_owned(),
            ));
        }

        let event = commit.suggestion_event.clone();
        let expected_version = commit.expected_suggestion_version;
        let accepted_at = commit.accepted_at.clone();
        let context = SuggestionEventContext {
            origin_runtime_id: event.origin_runtime_id.clone(),
            correlation_id: event.correlation_id.clone(),
        };
        let state_blob = suggestion_blob;
        let current_before = current;
        let accepted_for_receipt = accepted.clone();
        let requested_task_id = commit.task.task.task_id.clone();
        let task_commit = commit.task;
        let idempotency_context = serde_json::json!({
            "operation": "suggestion.accept_task.v1",
            "suggestion_id": suggestion_id,
            "expected_suggestion_version": expected_version,
        });
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::Operation { operation: Box::new(move |connection| {
                let result = (|| {
                    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate).map_err(map_database_error)?;
                    authorize_active_suggestion_owner(&tx, &owner, &workspace).map_err(map_suggestion_store_error)?;
                    let current = load_suggestion_optional(&tx, &workspace, &suggestion_id)
                        .map_err(|error| map_suggestion_store_error(map_read_error(error)))?.ok_or(StoreError::NotFound)?;

                    // The idempotency receipt is sufficient only because Task and Suggestion
                    // transition share this transaction. A replay must prove the linked state.
                    if current.status == SuggestionStatus::Accepted {
                        if current.result_task_id.as_deref() != Some(requested_task_id.as_str())
                            || Some(current.version) != expected_version.checked_add(1)
                        { return Err(StoreError::Conflict { expected: Some(expected_version), actual: Some(current.version) }); }
                        let created = super::create_task_in_transaction(&tx, task_commit, task_state_ref, Some(idempotency_context), None)?;
                        if current.result_task_id.as_deref() != Some(created.view.task.task_id.as_str()) {
                            return Err(StoreError::Integrity("Suggestion acceptance receipt does not match its durable Task".to_owned()));
                        }
                        let receipt = build_suggestion_task_acceptance_receipt(
                            &workspace,
                            &current,
                            &created,
                            storage_core::SuggestionAcceptanceDisposition::Replayed,
                        )?;
                        tx.commit().map_err(map_database_error)?;
                        return Ok(receipt);
                    }
                    let created = super::create_task_in_transaction(&tx, task_commit, task_state_ref, Some(idempotency_context), None)?;
                    if current != current_before || current.status != SuggestionStatus::Proposed
                        || current.version != expected_version || current.expires_at <= accepted_at
                    {
                        return Err(StoreError::Conflict { expected: Some(expected_version), actual: Some(current.version) });
                    }
                    let resolved_by = json!({ "principal_id": owner, "kind": "USER" });
                    let changed = tx.execute(
                        "UPDATE suggestions SET status = 'ACCEPTED', snoozed_until = NULL, resolved_at = ?1, resolved_by_json = ?2, resolution_reason = 'ACCEPTED_BY_OWNER', result_task_id = ?3, version = ?4 WHERE workspace_id = ?5 AND suggestion_id = ?6 AND status = 'PROPOSED' AND version = ?7 AND expires_at > ?1",
                        params![accepted_at, encode(&resolved_by).map_err(map_suggestion_store_error)?, created.view.task.task_id, to_sql_i64(accepted.version, "Suggestion version")?, workspace, suggestion_id, to_sql_i64(expected_version, "expected Suggestion version")?],
                    ).map_err(map_database_error)?;
                    if changed != 1 { return Err(StoreError::Conflict { expected: Some(expected_version), actual: Some(current.version) }); }
                    let persisted = load_suggestion(&tx, &workspace, &suggestion_id)
                        .map_err(|error| map_suggestion_store_error(map_read_error(error)))?;
                    if persisted != accepted_for_receipt { return Err(StoreError::Integrity("accepted Suggestion does not match its snapshot".to_owned())); }
                    write_suggestion_event(
                        &tx, &workspace, &context, &accepted_at, &event.event_id, &suggestion_id,
                        accepted.version, "suggestion.resolved.v1", event.payload.clone(), state_blob,
                    ).map_err(|_| StoreError::Integrity("Suggestion event could not be committed".to_owned()))?;
                    let receipt = build_suggestion_task_acceptance_receipt(
                        &workspace,
                        &persisted,
                        &created,
                        storage_core::SuggestionAcceptanceDisposition::Created,
                    )?;
                    tx.commit().map_err(map_database_error)?;
                    Ok(receipt)
                })();
                let _ = reply.send(Ok(result));
            }) }, receive,
        )?
    }

    fn get_suggestion_task_acceptance_receipt(
        &self,
        principal_id: &str,
        workspace_id: &str,
        suggestion_id: &str,
        expected_suggestion_version: u64,
        request_id: &str,
        expected_task_id: &str,
    ) -> Result<Option<storage_core::SuggestionTaskAcceptanceReceipt>, StoreError> {
        if principal_id.trim().is_empty()
            || workspace_id.trim().is_empty()
            || suggestion_id.trim().is_empty()
            || expected_suggestion_version == 0
            || !super::valid_shared_idempotency_key(request_id)
            || expected_task_id.trim().is_empty()
            || expected_task_id.len() > 256
            || expected_task_id.chars().any(char::is_control)
        {
            return Err(StoreError::Invalid(
                "Suggestion acceptance replay identity is invalid".to_owned(),
            ));
        }

        let (principal, workspace, suggestion_id, request_id, expected_task_id) = (
            principal_id.to_owned(),
            workspace_id.to_owned(),
            suggestion_id.to_owned(),
            request_id.to_owned(),
            expected_task_id.to_owned(),
        );
        let expected_request_digest = super::digest(&super::canonical_json(&json!({
            "request": {},
            "context": {
                "operation": "suggestion.accept_task.v1",
                "suggestion_id": suggestion_id.clone(),
                "expected_suggestion_version": expected_suggestion_version,
            },
        }))?);
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::Operation { operation: Box::new(move |connection| {
                let result = (|| {
                    let tx = connection.transaction().map_err(map_database_error)?;
                    authorize_active_suggestion_owner(&tx, &principal, &workspace)
                        .map_err(map_suggestion_store_error)?;
                    let Some(suggestion) = load_suggestion_optional(&tx, &workspace, &suggestion_id)
                        .map_err(|error| map_suggestion_store_error(map_read_error(error)))? else {
                        return Ok(None);
                    };
                    let expected_next = expected_suggestion_version.checked_add(1);
                    if suggestion.status != SuggestionStatus::Accepted
                        || Some(suggestion.version) != expected_next
                        || suggestion.result_task_id.as_deref() != Some(expected_task_id.as_str())
                    { return Ok(None); }

                    // The original Task response is stored with its request id and digest
                    // in the same transaction as Task creation. Read that immutable receipt
                    // rather than the Task's current projection, which may have advanced.
                    let prior: Option<(String, Option<String>, Option<String>)> = tx.query_row(
                        "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
                        params![principal, request_id],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    ).optional().map_err(map_database_error)?;
                    let Some((request_digest, response_json, response_digest)) = prior else {
                        return Ok(None);
                    };
                    if request_digest != expected_request_digest { return Ok(None); }
                    let response_json = response_json.ok_or_else(|| StoreError::Integrity(
                        "Task idempotency receipt is incomplete".to_owned(),
                    ))?;
                    if response_digest.as_deref() != Some(super::digest(response_json.as_bytes()).as_str()) {
                        return Err(StoreError::Integrity("Task idempotency response digest does not match".to_owned()));
                    }
                    let committed: storage_core::CommittedTask = serde_json::from_str(&response_json)
                        .map_err(|error| StoreError::Integrity(format!("Task idempotency receipt is invalid: {error}")))?;
                    if committed.view.task.task_id != expected_task_id
                        || committed.view.task.workspace_id != workspace
                        || committed.view.task.status != "READY"
                        || committed.event.event_type != "task.created.v1"
                        || committed.event.workspace_id != workspace
                        || committed.event.entity_id != expected_task_id
                    { return Err(StoreError::Integrity("Task idempotency receipt does not match the accepted Suggestion".to_owned())); }
                    let receipt = build_suggestion_task_acceptance_receipt_from_view(
                        &workspace,
                        &suggestion,
                        &committed.view,
                        storage_core::SuggestionAcceptanceDisposition::Replayed,
                    )?;
                    tx.commit().map_err(map_database_error)?;
                    Ok(Some(receipt))
                })();
                let _ = reply.send(Ok(result));
            }) }, receive,
        )?
    }
}

fn build_suggestion_task_acceptance_receipt(
    workspace_id: &str,
    suggestion: &Suggestion,
    task: &storage_core::CommittedTask,
    disposition: storage_core::SuggestionAcceptanceDisposition,
) -> Result<storage_core::SuggestionTaskAcceptanceReceipt, StoreError> {
    build_suggestion_task_acceptance_receipt_from_view(
        workspace_id,
        suggestion,
        &task.view,
        disposition,
    )
}

fn build_suggestion_task_acceptance_receipt_from_view(
    workspace_id: &str,
    suggestion: &Suggestion,
    task: &storage_core::TaskView,
    disposition: storage_core::SuggestionAcceptanceDisposition,
) -> Result<storage_core::SuggestionTaskAcceptanceReceipt, StoreError> {
    if suggestion.workspace_id != workspace_id
        || suggestion.status != SuggestionStatus::Accepted
        || suggestion.result_task_id.as_deref() != Some(task.task.task_id.as_str())
        || task.task.workspace_id != workspace_id
        || task.task.status != "READY"
        || suggestion.version == 0
        || task.task.version == 0
    {
        return Err(StoreError::Integrity(
            "Suggestion acceptance receipt links do not match".to_owned(),
        ));
    }
    Ok(storage_core::SuggestionTaskAcceptanceReceipt {
        workspace_id: workspace_id.to_owned(),
        disposition,
        suggestion: storage_core::SuggestionAcceptanceLink {
            suggestion_id: suggestion.suggestion_id.clone(),
            status: suggestion.status,
            result_task_id: suggestion.result_task_id.clone().ok_or_else(|| {
                StoreError::Integrity("accepted Suggestion has no result Task".to_owned())
            })?,
            version: suggestion.version,
        },
        task: storage_core::SuggestedTaskAcceptanceTaskLink {
            task_id: task.task.task_id.clone(),
            workspace_id: task.task.workspace_id.clone(),
            status: storage_core::SuggestedTaskAcceptanceStatus::Ready,
            version: task.task.version,
        },
    })
}

struct PreparedPreferenceChange {
    preference: SuggestionPreference,
    prior_preference_version: u64,
    prior_muted: bool,
    prior_suggestions: Vec<Suggestion>,
    resolved_suggestions: Vec<Suggestion>,
}

#[allow(clippy::too_many_arguments)]
fn execute_preference_change(
    connection: &mut Connection,
    blobs: &dyn BlobStore,
    owner: &str,
    workspace: &str,
    kind: SuggestionKind,
    muted: bool,
    expected_version: u64,
    request_id: &str,
    fingerprint: &str,
    as_of: &str,
    context: &SuggestionEventContext,
) -> Result<SuggestionPreference, SuggestionServiceError> {
    let prepared = {
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| SuggestionServiceError::Storage)?;
        authorize_active_suggestion_owner(&tx, owner, workspace)?;
        if let Some(prior) =
            preference_receipt(&tx, owner, request_id, fingerprint, workspace, kind)?
        {
            return Ok(prior);
        }
        let current = load_preference(&tx, workspace, kind)?;
        let current_version = current.as_ref().map(|value| value.version).unwrap_or(0);
        if current_version != expected_version {
            return Err(SuggestionServiceError::VersionConflict);
        }
        let next_version = expected_version
            .checked_add(1)
            .ok_or(SuggestionServiceError::Storage)?;
        let preference = SuggestionPreference {
            workspace_id: workspace.to_owned(),
            kind,
            muted,
            updated_at: Some(as_of.to_owned()),
            version: next_version,
        };
        let prior_muted = current.as_ref().is_some_and(|value| value.muted);
        let prior_suggestions = load_proposed_kind(&tx, workspace, kind, as_of)?;
        let resolved_suggestions = if muted {
            prior_suggestions
                .iter()
                .cloned()
                .map(|item| prepare_muted_suggestion(item, owner, as_of))
                .collect::<Result<Vec<_>, _>>()?
        } else {
            Vec::new()
        };
        PreparedPreferenceChange {
            preference,
            prior_preference_version: current_version,
            prior_muted,
            prior_suggestions,
            resolved_suggestions,
        }
    };

    let preference_bytes =
        canonical_json(&prepared.preference).map_err(|_| SuggestionServiceError::Storage)?;
    let preference_blob = blobs
        .put(
            workspace,
            BlobPurpose::AggregateState,
            &preference_bytes,
            "application/vnd.litecow.suggestion-preference+json",
        )
        .map_err(|_| SuggestionServiceError::Storage)?;
    if preference_blob.digest != digest(&preference_bytes)
        || preference_blob.size_bytes != preference_bytes.len() as u64
        || blobs
            .get(workspace, BlobPurpose::AggregateState, &preference_blob)
            .map_err(|_| SuggestionServiceError::Storage)?
            != preference_bytes
    {
        return Err(SuggestionServiceError::Storage);
    }

    let mut suggestion_blobs = Vec::with_capacity(prepared.resolved_suggestions.len());
    for suggestion in &prepared.resolved_suggestions {
        let bytes = canonical_json(suggestion).map_err(|_| SuggestionServiceError::Storage)?;
        let blob = blobs
            .put(
                workspace,
                BlobPurpose::AggregateState,
                &bytes,
                "application/vnd.litecow.suggestion+json",
            )
            .map_err(|_| SuggestionServiceError::Storage)?;
        if blob.digest != digest(&bytes)
            || blob.size_bytes != bytes.len() as u64
            || blobs
                .get(workspace, BlobPurpose::AggregateState, &blob)
                .map_err(|_| SuggestionServiceError::Storage)?
                != bytes
        {
            return Err(SuggestionServiceError::Storage);
        }
        suggestion_blobs.push(blob);
    }

    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| SuggestionServiceError::Storage)?;
    authorize_active_suggestion_owner(&tx, owner, workspace)?;
    if let Some(prior) = preference_receipt(&tx, owner, request_id, fingerprint, workspace, kind)? {
        return Ok(prior);
    }
    let current = load_preference(&tx, workspace, kind)?;
    if current.as_ref().map(|value| value.version).unwrap_or(0) != prepared.prior_preference_version
    {
        return Err(SuggestionServiceError::VersionConflict);
    }
    let current_suggestions = load_proposed_kind(&tx, workspace, kind, as_of)?;
    if current_suggestions != prepared.prior_suggestions {
        return Err(SuggestionServiceError::VersionConflict);
    }

    match current {
        Some(_) => {
            let changed = tx.execute(
                "UPDATE suggestion_preferences SET muted = ?1, updated_by_json = ?2, updated_at = ?3, version = ?4 WHERE workspace_id = ?5 AND kind = ?6 AND version = ?7",
                params![muted, encode(&PrincipalRef { principal_id: owner.to_owned(), kind: PrincipalKind::User })?, as_of, sql_suggestion_version(prepared.preference.version)?, workspace, kind_name(kind), sql_suggestion_version(expected_version)?],
            ).map_err(|_| SuggestionServiceError::Storage)?;
            if changed != 1 {
                return Err(SuggestionServiceError::VersionConflict);
            }
        }
        None => {
            if expected_version != 0 {
                return Err(SuggestionServiceError::VersionConflict);
            }
            tx.execute(
                "INSERT INTO suggestion_preferences(workspace_id, kind, muted, updated_by_json, updated_at, version) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![workspace, kind_name(kind), muted, encode(&PrincipalRef { principal_id: owner.to_owned(), kind: PrincipalKind::User })?, as_of, sql_suggestion_version(prepared.preference.version)?],
            ).map_err(|_| SuggestionServiceError::VersionConflict)?;
        }
    }

    for ((suggestion, expected), blob) in prepared
        .resolved_suggestions
        .iter()
        .zip(&prepared.prior_suggestions)
        .zip(&suggestion_blobs)
    {
        let resolved_by = suggestion
            .resolved_by
            .as_ref()
            .ok_or(SuggestionServiceError::Storage)?;
        let changed = tx.execute(
            "UPDATE suggestions SET status = 'DISMISSED', snoozed_until = NULL, resolved_at = ?1, resolved_by_json = ?2, resolution_reason = 'MUTED_KIND', version = ?3 WHERE workspace_id = ?4 AND suggestion_id = ?5 AND status = 'PROPOSED' AND version = ?6 AND expires_at > ?1 AND kind = ?7",
            params![as_of, encode(resolved_by)?, sql_suggestion_version(suggestion.version)?, workspace, suggestion.suggestion_id, sql_suggestion_version(expected.version)?, kind_name(kind)],
        ).map_err(|_| SuggestionServiceError::Storage)?;
        if changed != 1 {
            return Err(SuggestionServiceError::VersionConflict);
        }
        let persisted =
            load_suggestion(&tx, workspace, &suggestion.suggestion_id).map_err(map_read_error)?;
        if persisted != *suggestion {
            return Err(SuggestionServiceError::Storage);
        }
        let event_id = deterministic_preference_event_id(
            owner,
            request_id,
            &format!("suggestion:{}", suggestion.suggestion_id),
        );
        let payload = json!({
            "suggestion_id": suggestion.suggestion_id,
            "from": "PROPOSED",
            "to": "DISMISSED",
            "resolved_by": resolved_by,
            "resolution_reason": "MUTED_KIND",
            "aggregate_version": suggestion.version,
        });
        write_suggestion_event(
            &tx,
            workspace,
            context,
            as_of,
            &event_id,
            &suggestion.suggestion_id,
            suggestion.version,
            "suggestion.resolved.v1",
            payload,
            blob.clone(),
        )?;
    }

    let preference_event_id = deterministic_preference_event_id(
        owner,
        request_id,
        &format!("preference:{}", kind_name(kind)),
    );
    let preference_entity_id = preference_entity_id(kind);
    let preference_payload = json!({
        "workspace_id": workspace,
        "kind": kind_name(kind),
        "from_muted": prepared.prior_muted,
        "to_muted": muted,
        "changed_by": PrincipalRef { principal_id: owner.to_owned(), kind: PrincipalKind::User },
        "aggregate_version": prepared.preference.version,
    });
    write_domain_event(
        &tx,
        workspace,
        context,
        as_of,
        &preference_event_id,
        "SuggestionPreference",
        &preference_entity_id,
        prepared.preference.version,
        "suggestion.preference.changed.v1",
        preference_payload,
        preference_blob,
    )?;

    let response = encode(&prepared.preference)?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![owner, request_id, fingerprint, response, digest(response.as_bytes()), as_of],
    ).map_err(|_| SuggestionServiceError::IdempotencyConflict)?;
    tx.commit().map_err(|_| SuggestionServiceError::Storage)?;
    Ok(prepared.preference)
}

fn prepare_muted_suggestion(
    mut suggestion: Suggestion,
    owner: &str,
    as_of: &str,
) -> Result<Suggestion, SuggestionServiceError> {
    suggestion.status = SuggestionStatus::Dismissed;
    suggestion.snoozed_until = None;
    suggestion.resolved_at = Some(as_of.to_owned());
    suggestion.resolved_by = Some(PrincipalRef {
        principal_id: owner.to_owned(),
        kind: PrincipalKind::User,
    });
    suggestion.resolution_reason = Some("MUTED_KIND".to_owned());
    suggestion.result_task_id = None;
    suggestion.version = suggestion
        .version
        .checked_add(1)
        .ok_or(SuggestionServiceError::Storage)?;
    Ok(suggestion)
}

fn load_proposed_kind(
    tx: &Transaction<'_>,
    workspace: &str,
    kind: SuggestionKind,
    as_of: &str,
) -> Result<Vec<Suggestion>, SuggestionServiceError> {
    let mut statement = tx.prepare("SELECT suggestion_id FROM suggestions WHERE workspace_id = ?1 AND kind = ?2 AND status = 'PROPOSED' AND expires_at > ?3 ORDER BY created_at, suggestion_id")
        .map_err(|_| SuggestionServiceError::Storage)?;
    let ids = statement
        .query_map(params![workspace, kind_name(kind), as_of], |row| {
            row.get::<_, String>(0)
        })
        .map_err(|_| SuggestionServiceError::Storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|_| SuggestionServiceError::Storage)?;
    ids.into_iter()
        .map(|id| load_suggestion(tx, workspace, &id).map_err(map_read_error))
        .collect()
}

fn load_preference(
    connection: &Connection,
    workspace: &str,
    kind: SuggestionKind,
) -> Result<Option<SuggestionPreference>, SuggestionServiceError> {
    let row: Option<(bool, String, u64)> = connection.query_row(
        "SELECT muted, updated_at, version FROM suggestion_preferences WHERE workspace_id = ?1 AND kind = ?2",
        params![workspace, kind_name(kind)], |row| Ok((row.get(0)?, row.get(1)?, from_row_u64(row, 2)?)),
    ).optional().map_err(|_| SuggestionServiceError::Storage)?;
    Ok(
        row.map(|(muted, updated_at, version)| SuggestionPreference {
            workspace_id: workspace.to_owned(),
            kind,
            muted,
            updated_at: Some(updated_at),
            version,
        }),
    )
}

fn preference_receipt(
    tx: &Transaction<'_>,
    owner: &str,
    request_id: &str,
    fingerprint: &str,
    workspace: &str,
    kind: SuggestionKind,
) -> Result<Option<SuggestionPreference>, SuggestionServiceError> {
    let prior: Option<(String, Option<String>, Option<String>)> = tx.query_row(
        "SELECT request_digest, response_json, response_digest FROM request_dedup WHERE principal_id = ?1 AND request_id = ?2",
        params![owner, request_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional().map_err(|_| SuggestionServiceError::Storage)?;
    let Some((actual, response, response_digest)) = prior else {
        return Ok(None);
    };
    if actual != fingerprint {
        return Err(SuggestionServiceError::IdempotencyConflict);
    }
    let response = response.ok_or(SuggestionServiceError::Storage)?;
    if response_digest.as_deref() != Some(digest(response.as_bytes()).as_str()) {
        return Err(SuggestionServiceError::Storage);
    }
    let preference: SuggestionPreference =
        serde_json::from_str(&response).map_err(|_| SuggestionServiceError::Storage)?;
    if preference.workspace_id != workspace || preference.kind != kind {
        return Err(SuggestionServiceError::Storage);
    }
    Ok(Some(preference))
}

fn default_preference(workspace: &str, kind: SuggestionKind) -> SuggestionPreference {
    SuggestionPreference {
        workspace_id: workspace.to_owned(),
        kind,
        muted: false,
        updated_at: None,
        version: 0,
    }
}

fn preference_entity_id(kind: SuggestionKind) -> String {
    kind_name(kind).to_owned()
}

fn deterministic_preference_event_id(owner: &str, request_id: &str, key: &str) -> String {
    format!(
        "ev_{}",
        &digest(
            format!("LiteCowork/SuggestionPreference/v1\0{owner}\0{request_id}\0{key}").as_bytes()
        )[7..]
    )
}

include!("suggestions_parts/part01.rs");
