//! Feature 003 T09: ContextAttachment + retrieval-receipt stores commit inside
//! the atomic Conversation admission transaction (EXEC-05/A-65/A-69).

use super::conversation_turn_tests::fixture;
use super::*;
use std::time::Duration;

use storage_core::{
    ContextAttachmentRecord, ContextAttachmentStore, ConversationContextAdmission, CitedRevision,
    EventDraft, ResourceRecord, ResourceRevisionRecord, ResourceStore, RetrievalOutcome,
    RetrievalReceiptRecord, StoreError, WorkspaceCreateRequest,
};

const WS: &str = "workspace-turn";
const OWNER: &str = "owner-local";
const CONV: &str = "conversation-turn";
const TURN: &str = "turn-one";
const AT: &str = "2026-10-09T12:00:00Z";
const CONTENT: &[u8] = b"grounded context body";

fn create_resource(store: &SqliteWorkspaceStore) -> String {
    let revision_id = "revision-resource-ctx";
    let content_digest = digest(CONTENT);
    let resource = ResourceRecord {
        resource_id: "resource-ctx".into(),
        workspace_id: WS.into(),
        kind: "FILE".into(),
        provider_identity: json!({}),
        identity_digest: None,
        display_name: "Context body".into(),
        current_revision_id: Some(revision_id.into()),
        sensitivity: "PERSONAL".into(),
        provenance: json!({"source_inputs": [], "transformations": [], "tool_reports": []}),
        created_at: AT.into(),
        updated_at: AT.into(),
        version: 1,
    };
    let revision = ResourceRevisionRecord {
        resource_revision_id: revision_id.into(),
        resource_id: "resource-ctx".into(),
        parent_revision_ids: Vec::new(),
        provider_revision: None,
        content_digest: Some(content_digest.clone()),
        size_bytes: Some(CONTENT.len() as u64),
        media_type: Some("text/plain".into()),
        observed_at: AT.into(),
        created_by: json!({"kind": "USER", "principal_id": OWNER}),
    };
    store
        .create_resource(
            WorkspaceCreateRequest {
                principal_id: OWNER.into(),
                request_id: "request-resource-ctx-create".into(),
                request_payload: json!({
                    "operation": "resource.quick_import.v1",
                    "workspace_id": WS,
                    "display_name": "Context body",
                    "media_type": "text/plain",
                    "content_digest": content_digest,
                    "size_bytes": CONTENT.len(),
                }),
            },
            resource,
            revision,
            EventDraft {
                event_id: "event-resource-ctx-create".into(),
                workspace_id: WS.into(),
                entity_type: "Resource".into(),
                entity_id: "resource-ctx".into(),
                origin_runtime_id: "runtime-local".into(),
                entity_revision: 1,
                hlc_timestamp: AT.into(),
                correlation_id: "event-resource-ctx-create".into(),
                causation_id: None,
                schema_version: 1,
                event_type: "resource.created.v1".into(),
                payload: json!({
                    "resource_id": "resource-ctx",
                    "workspace_id": WS,
                    "kind": "FILE",
                    "aggregate_version": 1,
                }),
                recorded_at: AT.into(),
            },
            CONTENT.to_vec(),
        )
        .expect("seed attachable resource");
    content_digest
}

fn admission(content_digest: &str, root_id: Option<String>) -> ConversationContextAdmission {
    ConversationContextAdmission {
        receipt: RetrievalReceiptRecord {
            retrieval_receipt_id: "receipt-ctx-1".into(),
            workspace_id: WS.into(),
            conversation_id: CONV.into(),
            turn_id: TURN.into(),
            query_digest: format!("sha256:{}", "a".repeat(64)),
            provider_id: "local-lexical".into(),
            cited_revisions: vec![CitedRevision {
                resource_id: "resource-ctx".into(),
                resource_revision_id: "revision-resource-ctx".into(),
            }],
            outcome: RetrievalOutcome::Grounded,
            created_at: AT.into(),
            idempotency_key: "receipt-key-1".into(),
        },
        attachments: vec![ContextAttachmentRecord {
            context_attachment_id: "attachment-ctx-1".into(),
            workspace_id: WS.into(),
            conversation_id: CONV.into(),
            turn_id: TURN.into(),
            resource_id: "resource-ctx".into(),
            resource_revision_id: "revision-resource-ctx".into(),
            content_digest: content_digest.to_owned(),
            root_id,
            retrieval_receipt_id: Some("receipt-ctx-1".into()),
            created_at: AT.into(),
            idempotency_key: "attachment-key-1".into(),
        }],
    }
}

#[test]
fn context_attachment_admission_commits_and_reloads_identically() {
    let (directory, store, commit) = fixture();
    let content_digest = create_resource(&store);
    let adapter = SqliteConversationStore::new(store.clone());

    adapter
        .create_conversation_turn_with_context(commit.clone(), Some(admission(&content_digest, None)))
        .expect("turn, receipt and attachments commit atomically");

    let used = adapter
        .list_context_used(OWNER, WS, CONV, TURN)
        .expect("committed context read");
    assert_eq!(
        used.receipt.as_ref().expect("receipt") .retrieval_receipt_id,
        "receipt-ctx-1"
    );
    assert_eq!(used.receipt.as_ref().expect("receipt clone").cited_revisions.len(), 1);
    assert_eq!(used.attachments.len(), 1);
    assert_eq!(used.attachments[0].content_digest, content_digest);
    assert_eq!(used.attachments[0].root_id, None);

    // AC-018: identical after reopening the database.
    drop(adapter);
    drop(store);
    let reopened = test_store(&directory, Duration::from_secs(1));
    let reopened_adapter = SqliteConversationStore::new(reopened);
    let after = reopened_adapter
        .list_context_used(OWNER, WS, CONV, TURN)
        .expect("context survives reopen");
    assert_eq!(after, used);

    // AC-016 (storage half): exact replay returns the original admission.
    let replayed = reopened_adapter
        .create_conversation_turn_with_context(commit, Some(admission(&content_digest, None)))
        .expect("exact replay returns stored receipt");
    assert_eq!(replayed.turn.turn_id, TURN);
    let after_replay = reopened_adapter
        .list_context_used(OWNER, WS, CONV, TURN)
        .expect("context after replay");
    assert_eq!(after_replay.attachments.len(), 1, "replay writes no second attachment");
}

#[test]
fn context_attachment_digest_mismatch_aborts_turn_admission() {
    let (directory, store, commit) = fixture();
    let _digest = create_resource(&store);
    let adapter = SqliteConversationStore::new(store.clone());
    let wrong = format!("sha256:{}", "c".repeat(64));

    let error = adapter
        .create_conversation_turn_with_context(commit, Some(admission(&wrong, None)))
        .expect_err("digest mismatch must refuse admission");
    assert!(
        matches!(&error, StoreError::Integrity(message) if message.contains("INTEGRITY_FAILURE")),
        "typed integrity failure, got {error:?}"
    );
    assert!(
        adapter
            .get_conversation_turn(WS, CONV, TURN)
            .expect("turn lookup")
            .is_none(),
        "atomic admission writes no partial turn"
    );
    let connection = Connection::open(state_database(&directory)).expect("inspect db");
    let receipts: i64 = connection
        .query_row("SELECT COUNT(*) FROM retrieval_receipts", [], |row| row.get(0))
        .expect("count receipts");
    assert_eq!(receipts, 0, "receipt rolled back with the admission");
}

#[test]
fn context_attachment_paused_root_is_refused_without_partial_write() {
    let (directory, store, commit) = fixture();
    let content_digest = create_resource(&store);
    let connection = Connection::open(state_database(&directory)).expect("seed root");
    connection
        .execute(
            "INSERT INTO resource_locations(location_id,resource_id,runtime_id,environment_id,connection_id,provider_ref,locator_ref_id,availability,writable,observed_revision_id,observed_digest,observed_at,last_checked_at) VALUES('location-1','resource-ctx',NULL,NULL,NULL,NULL,'locator-1','AVAILABLE',0,'revision-resource-ctx',NULL,?1,NULL)",
            [AT],
        )
        .expect("seed resource location for the root FK");
    connection
        .execute(
            "INSERT INTO workspace_roots(workspace_root_id,workspace_id,resource_id,location_id,display_name,watch_policy,replication_policy,status,added_by_json,created_at,updated_at,version) VALUES('root-ctx',?1,'resource-ctx','location-1','Root','METADATA','NONE','PAUSED','{}',?2,?2,1)",
            rusqlite::params![WS, AT],
        )
        .expect("seed PAUSED root");
    drop(connection);

    let adapter = SqliteConversationStore::new(store);
    let error = adapter
        .create_conversation_turn_with_context(
            commit,
            Some(admission(&content_digest, Some("root-ctx".into()))),
        )
        .expect_err("PAUSED root must refuse admission");
    assert!(
        matches!(&error, StoreError::Invalid(message) if message.contains("ROOT_NOT_ACTIVE")),
        "typed root-not-active, got {error:?}"
    );
    assert!(
        adapter
            .get_conversation_turn(WS, CONV, TURN)
            .expect("turn lookup")
            .is_none(),
        "no partial turn on root refusal"
    );
}
