//! SQLite ContextAttachment + retrieval-receipt writes inside the atomic
//! Conversation admission transaction (Feature 003 T09; EXEC-05/A-65/A-69).
//!
//! Retrieval runs outside SQLite; this module only commits the immutable
//! candidate after revalidating exact revision digests and ACTIVE roots.
//! Any failure aborts the caller's transaction, so a turn can never commit
//! with partial context (AC-012/AC-004).

use super::*;
use storage_core::{
    CitedRevision, ContextAttachmentRecord, ContextAttachmentStore, ContextUsedView,
    ConversationContextAdmission, RetrievalOutcome, RetrievalReceiptRecord,
};

/// Typed root-state refusal surfaced to the Operator as ROOT_NOT_ACTIVE.
pub(crate) const ROOT_NOT_ACTIVE: &str = "ROOT_NOT_ACTIVE";

fn receipt_conflict() -> StoreError {
    StoreError::IdempotencyConflict
}

/// Inserts the receipt and attachments for one admission. Must be called
/// inside the admission IMMEDIATE transaction after the turn row exists
/// (the FK `turn_id` is co-atomic). Exact replays of the same immutable
/// candidate are no-ops; the same key with different bytes conflicts.
pub(crate) fn insert_context_admission(
    tx: &Transaction<'_>,
    admission: &ConversationContextAdmission,
) -> Result<(), StoreError> {
    admission.validate()?;
    let receipt = &admission.receipt;

    let existing_receipt: Option<(String, String, String)> = tx
        .query_row(
            "SELECT retrieval_receipt_id, query_digest, outcome FROM retrieval_receipts WHERE workspace_id=?1 AND idempotency_key=?2",
            params![receipt.workspace_id, receipt.idempotency_key],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    match &existing_receipt {
        Some((id, digest, outcome)) => {
            if id != &receipt.retrieval_receipt_id
                || digest != &receipt.query_digest
                || outcome != receipt.outcome.as_str()
            {
                return Err(receipt_conflict());
            }
        }
        None => {
            let cited_json = serde_json::to_string(&receipt.cited_revisions)
                .map_err(|_| StoreError::Integrity("cited revisions serialization".into()))?;
            tx.execute(
                "INSERT INTO retrieval_receipts(retrieval_receipt_id,workspace_id,conversation_id,turn_id,query_digest,provider_id,cited_revisions_json,outcome,created_at,idempotency_key) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![
                    receipt.retrieval_receipt_id,
                    receipt.workspace_id,
                    receipt.conversation_id,
                    receipt.turn_id,
                    receipt.query_digest,
                    receipt.provider_id,
                    cited_json,
                    receipt.outcome.as_str(),
                    receipt.created_at,
                    receipt.idempotency_key,
                ],
            )
            .map_err(map_database_error)?;
        }
    }

    for attachment in &admission.attachments {
        // Exact pinned revision digest (AC-012): a mismatch writes nothing.
        let stored_digest: Option<Option<String>> = tx
            .query_row(
                "SELECT content_digest FROM resource_revisions WHERE resource_id=?1 AND resource_revision_id=?2",
                params![attachment.resource_id, attachment.resource_revision_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_database_error)?;
        match stored_digest {
            None => return Err(StoreError::NotFound),
            Some(Some(digest)) if digest == attachment.content_digest => {}
            _ => {
                return Err(StoreError::Integrity(format!(
                    "INTEGRITY_FAILURE: revision digest mismatch for {}@{}",
                    attachment.resource_id, attachment.resource_revision_id
                )));
            }
        }
        // Root-backed attachments require an ACTIVE root at admission (AC-004/005).
        if let Some(root_id) = &attachment.root_id {
            let status: Option<String> = tx
                .query_row(
                    "SELECT status FROM workspace_roots WHERE workspace_id=?1 AND workspace_root_id=?2",
                    params![attachment.workspace_id, root_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_database_error)?;
            match status.as_deref() {
                Some("ACTIVE") => {}
                Some(_) => {
                    return Err(StoreError::Invalid(format!(
                        "{ROOT_NOT_ACTIVE}: root {root_id} is not ACTIVE"
                    )));
                }
                None => return Err(StoreError::NotFound),
            }
        }

        let existing: Option<(
            String,
            String,
            String,
            String,
            Option<String>,
            Option<String>,
        )> = tx
            .query_row(
                "SELECT context_attachment_id, resource_id, resource_revision_id, content_digest, root_id, retrieval_receipt_id FROM context_attachments WHERE workspace_id=?1 AND idempotency_key=?2",
                params![attachment.workspace_id, attachment.idempotency_key],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .optional()
            .map_err(map_database_error)?;
        if let Some((id, resource_id, revision_id, digest, root_id, receipt_id)) = existing {
            if id != attachment.context_attachment_id
                || resource_id != attachment.resource_id
                || revision_id != attachment.resource_revision_id
                || digest != attachment.content_digest
                || root_id != attachment.root_id
                || receipt_id != attachment.retrieval_receipt_id
            {
                return Err(receipt_conflict());
            }
            continue;
        }
        tx.execute(
            "INSERT INTO context_attachments(context_attachment_id,workspace_id,conversation_id,turn_id,resource_id,resource_revision_id,content_digest,root_id,retrieval_receipt_id,created_at,idempotency_key) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                attachment.context_attachment_id,
                attachment.workspace_id,
                attachment.conversation_id,
                attachment.turn_id,
                attachment.resource_id,
                attachment.resource_revision_id,
                attachment.content_digest,
                attachment.root_id,
                attachment.retrieval_receipt_id,
                attachment.created_at,
                attachment.idempotency_key,
            ],
        )
        .map_err(map_database_error)?;
    }
    Ok(())
}

impl ContextAttachmentStore for SqliteConversationStore {
    fn list_context_used(
        &self,
        principal_id: &str,
        workspace_id: &str,
        conversation_id: &str,
        turn_id: &str,
    ) -> Result<ContextUsedView, StoreError> {
        let principal = principal_id.to_owned();
        let workspace = workspace_id.to_owned();
        let conversation = conversation_id.to_owned();
        let turn = turn_id.to_owned();
        self.run(move |connection| {
            let allowed: bool = connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM workspaces WHERE workspace_id=?1 AND owner_principal_id=?2) AND EXISTS(SELECT 1 FROM conversations WHERE workspace_id=?1 AND conversation_id=?3)",
                    params![workspace, principal, conversation],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if !allowed {
                return Err(StoreError::NotFound);
            }
            let receipt_row: Option<(String, String, String, String, String, String, String)> =
                connection
                    .query_row(
                        "SELECT retrieval_receipt_id, query_digest, provider_id, cited_revisions_json, outcome, created_at, idempotency_key FROM retrieval_receipts WHERE workspace_id=?1 AND conversation_id=?2 AND turn_id=?3 ORDER BY created_at, retrieval_receipt_id LIMIT 1",
                        params![workspace, conversation, turn],
                        |row| {
                            Ok((
                                row.get(0)?,
                                row.get(1)?,
                                row.get(2)?,
                                row.get(3)?,
                                row.get(4)?,
                                row.get(5)?,
                                row.get(6)?,
                            ))
                        },
                    )
                    .optional()
                    .map_err(map_database_error)?;
            let receipt = match receipt_row {
                Some((id, query_digest, provider_id, cited_json, outcome, created_at, key)) => {
                    let cited_revisions: Vec<CitedRevision> =
                        serde_json::from_str(&cited_json).map_err(|_| {
                            StoreError::Integrity("invalid cited revisions".into())
                        })?;
                    Some(RetrievalReceiptRecord {
                        retrieval_receipt_id: id,
                        workspace_id: workspace.clone(),
                        conversation_id: conversation.clone(),
                        turn_id: turn.clone(),
                        query_digest,
                        provider_id,
                        cited_revisions,
                        outcome: RetrievalOutcome::parse(&outcome)?,
                        created_at,
                        idempotency_key: key,
                    })
                }
                None => None,
            };
            let mut statement = connection
                .prepare(
                    "SELECT context_attachment_id, resource_id, resource_revision_id, content_digest, root_id, retrieval_receipt_id, created_at, idempotency_key FROM context_attachments WHERE workspace_id=?1 AND conversation_id=?2 AND turn_id=?3 ORDER BY created_at, context_attachment_id",
                )
                .map_err(map_database_error)?;
            let rows = statement
                .query_map(
                    params![workspace, conversation, turn],
                    |row| {
                        Ok(ContextAttachmentRecord {
                            context_attachment_id: row.get(0)?,
                            workspace_id: workspace.clone(),
                            conversation_id: conversation.clone(),
                            turn_id: turn.clone(),
                            resource_id: row.get(1)?,
                            resource_revision_id: row.get(2)?,
                            content_digest: row.get(3)?,
                            root_id: row.get(4)?,
                            retrieval_receipt_id: row.get(5)?,
                            created_at: row.get(6)?,
                            idempotency_key: row.get(7)?,
                        })
                    },
                )
                .map_err(map_database_error)?;
            let mut attachments = Vec::new();
            for row in rows {
                attachments.push(row.map_err(map_database_error)?);
            }
            Ok(ContextUsedView {
                receipt,
                attachments,
            })
        })
    }
}
