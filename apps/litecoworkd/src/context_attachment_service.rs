//! Read-only retrieval candidate builder for Conversation turn admission
//! (Feature 003 T10; USER-DELEGATED EXEC-05/A-65).
//!
//! Runs before the atomic admission transaction and performs no writes:
//! every explicit resource ref is reauthorized (same rules as dispatch-time
//! materialization), pinned to its exact current revision, and turned into
//! an immutable `ConversationContextAdmission` candidate. The storage layer
//! revalidates digests and root state inside the admission transaction, so
//! a stale candidate can never commit partially. A pre-commit crash may
//! simply rebuild the candidate; exact replay after commit returns the
//! stored admission receipt without rebuilding (submit path checks replay
//! before calling this service).

use serde_json::Value;
use sha2::{Digest, Sha256};
use storage_core::{
    CitedRevision, ContextAttachmentRecord, ConversationContextAdmission, ResourceStore,
    RetrievalOutcome, RetrievalReceiptRecord,
};
use storage_sqlite::SqliteWorkspaceStore;

use crate::agents::resource_materializer::{MaterializeError, MAX_ATTACHED_RESOURCES_PER_MESSAGE};

struct RefParts {
    resource_id: String,
    revision_id: Option<String>,
}

fn parse_ref(value: &Value, workspace_id: &str) -> Result<RefParts, MaterializeError> {
    let object = value.as_object().ok_or(MaterializeError::NotAuthorized)?;
    let text = |key: &str| object.get(key).and_then(Value::as_str);
    if text("workspace_id") != Some(workspace_id) {
        return Err(MaterializeError::NotAuthorized);
    }
    let resource_id = text("resource_id")
        .filter(|id| !id.trim().is_empty() && id.len() <= 256)
        .ok_or(MaterializeError::NotAuthorized)?;
    let revision_id = match object.get("revision_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) if !id.trim().is_empty() && id.len() <= 256 => Some(id.clone()),
        Some(_) => return Err(MaterializeError::NotAuthorized),
    };
    Ok(RefParts {
        resource_id: resource_id.to_owned(),
        revision_id,
    })
}

fn query_digest(content: &Value) -> String {
    let bytes = serde_json::to_vec(content).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("sha256:{}", hex::encode(hasher.finalize()))
}

/// Builds the immutable context candidate for one admitted turn, or `None`
/// when the turn carries no resource refs (ordinary ungrounded turn; no
/// receipt is fabricated for it).
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_context_admission(
    store: &SqliteWorkspaceStore,
    workspace_id: &str,
    conversation_id: &str,
    turn_id: &str,
    content: &Value,
    refs: &[Value],
    created_at: &str,
) -> Result<Option<ConversationContextAdmission>, MaterializeError> {
    let mut seen: Vec<RefParts> = Vec::new();
    for value in refs {
        let part = parse_ref(value, workspace_id)?;
        if !seen
            .iter()
            .any(|p| p.resource_id == part.resource_id && p.revision_id == part.revision_id)
        {
            seen.push(part);
        }
    }
    if seen.is_empty() {
        return Ok(None);
    }
    if seen.len() > MAX_ATTACHED_RESOURCES_PER_MESSAGE {
        return Err(MaterializeError::TooMany);
    }
    let mut attachments = Vec::new();
    let mut cited_revisions = Vec::new();
    for (index, part) in seen.iter().enumerate() {
        let record = store
            .get_resource_record(workspace_id, &part.resource_id)
            .map_err(|_| MaterializeError::StoreUnavailable)?
            .ok_or(MaterializeError::NotFound)?;
        if record.workspace_id != workspace_id {
            return Err(MaterializeError::NotAuthorized);
        }
        if record.sensitivity == "RESTRICTED" {
            return Err(MaterializeError::Restricted);
        }
        let pinned = match (&part.revision_id, &record.current_revision_id) {
            (Some(pinned), Some(current)) if pinned == current => pinned.clone(),
            (Some(_), _) => return Err(MaterializeError::StaleRevision),
            (None, Some(current)) => current.clone(),
            (None, None) => return Err(MaterializeError::NotFound),
        };
        let stored = store
            .read_resource_content_bounded(
                workspace_id,
                &part.resource_id,
                Some(&pinned),
                crate::agents::resource_materializer::MAX_ATTACHED_RESOURCE_BYTES,
            )
            .map_err(|error| match error {
                storage_core::StoreError::Invalid(_) => MaterializeError::TooLarge,
                storage_core::StoreError::NotFound => MaterializeError::NotFound,
                _ => MaterializeError::StoreUnavailable,
            })?
            .ok_or(MaterializeError::NotFound)?;
        if stored.summary.resource_revision_id != pinned {
            return Err(MaterializeError::StaleRevision);
        }
        // Root-backed Resources are not attachable until 003-T07 ingestion
        // exists, so explicit refs carry no root_id; the storage layer still
        // enforces ACTIVE-root checks for any future root-backed candidate.
        attachments.push(ContextAttachmentRecord {
            context_attachment_id: format!("attachment-{turn_id}-{index}"),
            workspace_id: workspace_id.to_owned(),
            conversation_id: conversation_id.to_owned(),
            turn_id: turn_id.to_owned(),
            resource_id: part.resource_id.clone(),
            resource_revision_id: pinned.clone(),
            content_digest: stored.summary.content_digest.clone(),
            root_id: None,
            retrieval_receipt_id: Some(format!("receipt-{turn_id}")),
            created_at: created_at.to_owned(),
            idempotency_key: format!("{turn_id}:attachment:{index}"),
        });
        cited_revisions.push(CitedRevision {
            resource_id: part.resource_id.clone(),
            resource_revision_id: pinned,
        });
    }
    Ok(Some(ConversationContextAdmission {
        receipt: RetrievalReceiptRecord {
            retrieval_receipt_id: format!("receipt-{turn_id}"),
            workspace_id: workspace_id.to_owned(),
            conversation_id: conversation_id.to_owned(),
            turn_id: turn_id.to_owned(),
            query_digest: query_digest(content),
            provider_id: storage_core::RETRIEVAL_PROVIDER_LOCAL_LEXICAL.to_owned(),
            cited_revisions,
            outcome: RetrievalOutcome::Grounded,
            created_at: created_at.to_owned(),
            idempotency_key: format!("{turn_id}:receipt"),
        },
        attachments,
    }))
}
