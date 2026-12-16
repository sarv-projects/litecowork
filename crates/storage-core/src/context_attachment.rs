//! Immutable retrieval receipts and ContextAttachments bound to a Conversation
//! turn (Feature 003, T09/T10; USER-DELEGATED EXEC-05/A-65/A-69).
//!
//! The receipt and its attachments commit **inside** Feature 001's atomic turn
//! admission transaction: retrieval itself runs outside SQLite before admission,
//! and only the immutable candidate crosses the transaction boundary. Provenance
//! is nullable by design: `root_id` is null for uploaded Resources and
//! `retrieval_receipt_id` is null for explicit @-references (sqlite-v39).

use serde::{Deserialize, Serialize};

use crate::{StoreError, is_sha256_digest};

pub const RETRIEVAL_PROVIDER_LOCAL_LEXICAL: &str = "local-lexical";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RetrievalOutcome {
    Grounded,
    InsufficientEvidence,
    ProviderUnavailable,
}

impl RetrievalOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Grounded => "GROUNDED",
            Self::InsufficientEvidence => "INSUFFICIENT_EVIDENCE",
            Self::ProviderUnavailable => "PROVIDER_UNAVAILABLE",
        }
    }

    pub fn parse(value: &str) -> Result<Self, StoreError> {
        match value {
            "GROUNDED" => Ok(Self::Grounded),
            "INSUFFICIENT_EVIDENCE" => Ok(Self::InsufficientEvidence),
            "PROVIDER_UNAVAILABLE" => Ok(Self::ProviderUnavailable),
            other => Err(StoreError::Integrity(format!(
                "invalid retrieval outcome {other}"
            ))),
        }
    }
}

/// One exact Resource revision cited by a retrieval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CitedRevision {
    pub resource_id: String,
    pub resource_revision_id: String,
}

/// Immutable record of one bounded retrieval performed for a turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetrievalReceiptRecord {
    pub retrieval_receipt_id: String,
    pub workspace_id: String,
    pub conversation_id: String,
    pub turn_id: String,
    pub query_digest: String,
    pub provider_id: String,
    pub cited_revisions: Vec<CitedRevision>,
    pub outcome: RetrievalOutcome,
    pub created_at: String,
    pub idempotency_key: String,
}

/// One committed attachment: an exact Resource revision admitted to a turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextAttachmentRecord {
    pub context_attachment_id: String,
    pub workspace_id: String,
    pub conversation_id: String,
    pub turn_id: String,
    pub resource_id: String,
    pub resource_revision_id: String,
    pub content_digest: String,
    pub root_id: Option<String>,
    pub retrieval_receipt_id: Option<String>,
    pub created_at: String,
    pub idempotency_key: String,
}

/// The immutable candidate produced by read-only retrieval before admission.
/// It carries no turn-external authority: the admission transaction revalidates
/// root status, exact revision digests and workspace scoping before committing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationContextAdmission {
    pub receipt: RetrievalReceiptRecord,
    pub attachments: Vec<ContextAttachmentRecord>,
}

/// Committed context for one turn, read back only from durable records.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextUsedView {
    pub receipt: Option<RetrievalReceiptRecord>,
    pub attachments: Vec<ContextAttachmentRecord>,
}

fn invalid(message: &str) -> StoreError {
    StoreError::Invalid(message.to_owned())
}

fn require_non_empty(value: &str, field: &str) -> Result<(), StoreError> {
    if value.trim().is_empty() {
        return Err(invalid(field));
    }
    Ok(())
}

impl RetrievalReceiptRecord {
    pub fn validate(&self) -> Result<(), StoreError> {
        require_non_empty(&self.retrieval_receipt_id, "retrieval_receipt_id")?;
        require_non_empty(&self.workspace_id, "workspace_id")?;
        require_non_empty(&self.conversation_id, "conversation_id")?;
        require_non_empty(&self.turn_id, "turn_id")?;
        require_non_empty(&self.provider_id, "provider_id")?;
        require_non_empty(&self.created_at, "created_at")?;
        require_non_empty(&self.idempotency_key, "idempotency_key")?;
        if !is_sha256_digest(&self.query_digest) {
            return Err(invalid("query_digest"));
        }
        for cited in &self.cited_revisions {
            require_non_empty(&cited.resource_id, "cited resource_id")?;
            require_non_empty(
                &cited.resource_revision_id,
                "cited resource_revision_id",
            )?;
        }
        if self.outcome == RetrievalOutcome::Grounded && self.cited_revisions.is_empty() {
            return Err(invalid("GROUNDED receipt requires cited revisions"));
        }
        Ok(())
    }
}

impl ContextAttachmentRecord {
    pub fn validate(&self) -> Result<(), StoreError> {
        require_non_empty(&self.context_attachment_id, "context_attachment_id")?;
        require_non_empty(&self.workspace_id, "workspace_id")?;
        require_non_empty(&self.conversation_id, "conversation_id")?;
        require_non_empty(&self.turn_id, "turn_id")?;
        require_non_empty(&self.resource_id, "resource_id")?;
        require_non_empty(&self.resource_revision_id, "resource_revision_id")?;
        require_non_empty(&self.created_at, "created_at")?;
        require_non_empty(&self.idempotency_key, "idempotency_key")?;
        if !is_sha256_digest(&self.content_digest) {
            return Err(invalid("content_digest"));
        }
        Ok(())
    }
}

impl ConversationContextAdmission {
    pub fn validate(&self) -> Result<(), StoreError> {
        self.receipt.validate()?;
        let mut seen_ids = Vec::new();
        let mut seen_keys = Vec::new();
        for attachment in &self.attachments {
            attachment.validate()?;
            if attachment.workspace_id != self.receipt.workspace_id
                || attachment.conversation_id != self.receipt.conversation_id
                || attachment.turn_id != self.receipt.turn_id
            {
                return Err(invalid("attachment scope does not match receipt"));
            }
            if attachment.retrieval_receipt_id.as_deref()
                != Some(self.receipt.retrieval_receipt_id.as_str())
            {
                return Err(invalid("attachment receipt binding mismatch"));
            }
            if seen_ids.contains(&attachment.context_attachment_id)
                || seen_keys.contains(&attachment.idempotency_key)
            {
                return Err(invalid("duplicate attachment identity"));
            }
            seen_ids.push(attachment.context_attachment_id.clone());
            seen_keys.push(attachment.idempotency_key.clone());
        }
        Ok(())
    }
}

/// Read port for committed context. Entries come only from durable records;
/// a bare search hit never appears here (AC-006).
pub trait ContextAttachmentStore: Send + Sync {
    fn list_context_used(
        &self,
        principal_id: &str,
        workspace_id: &str,
        conversation_id: &str,
        turn_id: &str,
    ) -> Result<ContextUsedView, StoreError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receipt(outcome: RetrievalOutcome) -> RetrievalReceiptRecord {
        RetrievalReceiptRecord {
            retrieval_receipt_id: "receipt-1".into(),
            workspace_id: "ws-1".into(),
            conversation_id: "conv-1".into(),
            turn_id: "turn-1".into(),
            query_digest: format!("sha256:{}", "a".repeat(64)),
            provider_id: RETRIEVAL_PROVIDER_LOCAL_LEXICAL.into(),
            cited_revisions: vec![CitedRevision {
                resource_id: "res-1".into(),
                resource_revision_id: "rev-1".into(),
            }],
            outcome,
            created_at: "2026-12-12T00:00:00Z".into(),
            idempotency_key: "key-1".into(),
        }
    }

    fn attachment() -> ContextAttachmentRecord {
        ContextAttachmentRecord {
            context_attachment_id: "att-1".into(),
            workspace_id: "ws-1".into(),
            conversation_id: "conv-1".into(),
            turn_id: "turn-1".into(),
            resource_id: "res-1".into(),
            resource_revision_id: "rev-1".into(),
            content_digest: format!("sha256:{}", "b".repeat(64)),
            root_id: None,
            retrieval_receipt_id: Some("receipt-1".into()),
            created_at: "2026-12-12T00:00:00Z".into(),
            idempotency_key: "att-key-1".into(),
        }
    }

    #[test]
    fn context_attachment_validation_rejects_bad_digests_and_scope() {
        let admission = ConversationContextAdmission {
            receipt: receipt(RetrievalOutcome::Grounded),
            attachments: vec![attachment()],
        };
        admission.validate().expect("valid admission");

        let mut bad_digest = attachment();
        bad_digest.content_digest = "sha256:not-hex".into();
        let bad = ConversationContextAdmission {
            receipt: receipt(RetrievalOutcome::Grounded),
            attachments: vec![bad_digest],
        };
        assert!(bad.validate().is_err(), "digest shape mirrors the DB CHECK");

        let mut grounded_empty = receipt(RetrievalOutcome::Grounded);
        grounded_empty.cited_revisions.clear();
        assert!(grounded_empty.validate().is_err());
        receipt(RetrievalOutcome::InsufficientEvidence)
            .clone()
            .validate()
            .expect("insufficient evidence needs no citations");
    }
}
