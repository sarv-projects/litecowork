//! Feature 014-T04: conversation search index, fences and backfill.

use super::conversation_turn_tests::fixture;
use super::*;
use storage_core::{
    ConversationHistoryStore, ConversationSearchStore, ConversationStore, RenameConversation,
    WorkspaceCreateRequest,
};

const AT: &str = "2026-10-09T12:05:00Z";

fn committed_fixture() -> (tempfile::TempDir, SqliteWorkspaceStore) {
    let (directory, store, turn_commit) = fixture();
    SqliteConversationStore::new(store.clone())
        .create_conversation_turn_with_context(turn_commit, None)
        .expect("fixture turn commits");
    (directory, store)
}

fn rename_commit(request_id: &str, title: &str, expected_version: u64) -> RenameConversation {
    RenameConversation {
        request: WorkspaceCreateRequest {
            principal_id: "owner-local".to_owned(),
            request_id: request_id.to_owned(),
            request_payload: serde_json::json!({
                "operation": "conversation.rename.v1",
                "workspace_id": "workspace-turn",
                "conversation_id": "conversation-turn",
                "expected_version": expected_version,
                "title": title,
            }),
        },
        principal_id: "owner-local".to_owned(),
        workspace_id: "workspace-turn".to_owned(),
        conversation_id: "conversation-turn".to_owned(),
        expected_version,
        title: title.to_owned(),
        event: EventDraft {
            event_id: format!("event-{request_id}"),
            workspace_id: "workspace-turn".to_owned(),
            entity_type: "Conversation".to_owned(),
            entity_id: "conversation-turn".to_owned(),
            origin_runtime_id: "runtime-history".to_owned(),
            entity_revision: expected_version + 1,
            hlc_timestamp: AT.to_owned(),
            correlation_id: format!("correlation-{request_id}"),
            causation_id: None,
            schema_version: 1,
            event_type: "conversation.renamed.v1".to_owned(),
            payload: serde_json::json!({}),
            recorded_at: AT.to_owned(),
        },
    }
}

#[test]
fn conversation_search_finds_committed_message_and_title_terms() {
    let (_directory, store) = committed_fixture();
    let history = SqliteConversationStore::new(store.clone());

    let page = history
        .search_conversations("owner-local", "workspace-turn", "summarize", false, None, None, 10)
        .expect("message search");
    assert_eq!(page.items.len(), 1);
    assert!(page.items[0].snippet.contains("summarize"), "{}", page.items[0].snippet);
    assert!(page.items[0].matched_message_id.is_some());

    // Rename reindexes the title in the same transaction.
    let current = history
        .get_conversation("owner-local", "workspace-turn", "conversation-turn")
        .expect("load")
        .expect("exists");
    history
        .rename_conversation(rename_commit("rename-search", "Lighthouse quarterly", current.version))
        .expect("rename commits");
    let title_page = history
        .search_conversations("owner-local", "workspace-turn", "lighthouse", false, None, None, 10)
        .expect("title search");
    assert_eq!(title_page.items.len(), 1);
    assert_eq!(title_page.items[0].matched_message_id, None);
    assert!(title_page.items[0].snippet.contains("Lighthouse"));

    // Foreign principal is scoped out; overlong queries fail closed.
    let foreign = history.search_conversations("another-owner", "workspace-turn", "summarize", false, None, None, 10);
    assert!(matches!(foreign, Err(StoreError::NotFound)), "{foreign:?}");
    let long = history.search_conversations(
        "owner-local", "workspace-turn", &"x".repeat(257), false, None, None, 10,
    );
    assert!(matches!(long, Err(StoreError::Invalid(_))), "{long:?}");
    let many_terms = (0..33).map(|i| format!("term{i}")).collect::<Vec<_>>().join(" ");
    let too_many = history.search_conversations("owner-local", "workspace-turn", &many_terms, false, None, None, 10);
    assert!(matches!(too_many, Err(StoreError::Invalid(_))), "{too_many:?}");
}

#[test]
fn conversation_search_fences_archive_delete_and_backfills_raw_rows() {
    let (directory, store) = committed_fixture();
    let history = SqliteConversationStore::new(store.clone());
    let connection = rusqlite::Connection::open(state_database(&directory)).expect("open db");
    connection
        .execute(
            "INSERT INTO conversation_messages(message_id,conversation_id,author_json,role,agent_session_id,agent_binding_id,turn_id,content_json,resource_refs_json,source_channel_ref_json,created_at) VALUES('search-raw-msg','conversation-turn','{\"kind\":\"USER\"}','USER',NULL,NULL,NULL,'[{\"kind\":\"TEXT\",\"text\":\"backfillme rawonly\"}]','[]',NULL,'2026-10-09T12:06:00Z')",
            [],
        )
        .expect("seed raw message");
    connection
        .execute(
            "INSERT INTO conversation_messages(message_id,conversation_id,author_json,role,agent_session_id,agent_binding_id,turn_id,content_json,resource_refs_json,source_channel_ref_json,created_at) VALUES('search-notice-msg','conversation-turn','{\"kind\":\"SYSTEM_NOTICE\"}','SYSTEM_NOTICE',NULL,NULL,NULL,'[{\"kind\":\"TEXT\",\"text\":\"noticecanary only\"}]','[]',NULL,'2026-10-09T12:06:01Z')",
            [],
        )
        .expect("seed notice message");
    drop(connection);

    // Raw rows are invisible until backfill; notices stay invisible after it.
    let before = history
        .search_conversations("owner-local", "workspace-turn", "backfillme", false, None, None, 10)
        .expect("search before backfill");
    assert_eq!(before.items.len(), 0);
    assert_eq!(before.index_state, "BUILDING");
    history
        .backfill_conversation_search_index("workspace-turn", AT)
        .expect("backfill");
    let after = history
        .search_conversations("owner-local", "workspace-turn", "backfillme", false, None, None, 10)
        .expect("search after backfill");
    assert_eq!(after.items.len(), 1);
    assert_eq!(after.index_state, "READY");
    let notice = history
        .search_conversations("owner-local", "workspace-turn", "noticecanary", false, None, None, 10)
        .expect("notice search");
    assert_eq!(notice.items.len(), 0, "SYSTEM_NOTICE rows are never indexed");

    // Settle the fixture turn so the conversation is quiescent before archiving.
    {
        let connection = rusqlite::Connection::open(state_database(&directory)).expect("open db");
        connection
            .execute(
                "UPDATE conversation_turns SET status='COMPLETED' WHERE conversation_id='conversation-turn'",
                [],
            )
            .expect("settle fixture turn");
    }

    // Archived conversations match only on request.
    let current = history
        .get_conversation("owner-local", "workspace-turn", "conversation-turn")
        .expect("load")
        .expect("exists");
    history
        .set_conversation_archived(storage_core::SetConversationArchived {
            request: WorkspaceCreateRequest {
                principal_id: "owner-local".to_owned(),
                request_id: "archive-search".to_owned(),
                request_payload: serde_json::json!({
                    "operation": "conversation.archive.v1",
                    "workspace_id": "workspace-turn",
                    "conversation_id": "conversation-turn",
                    "expected_version": current.version,
                }),
            },
            principal_id: "owner-local".to_owned(),
            workspace_id: "workspace-turn".to_owned(),
            conversation_id: "conversation-turn".to_owned(),
            expected_version: current.version,
            archived: true,
            event: EventDraft {
                event_id: "event-archive-search".to_owned(),
                workspace_id: "workspace-turn".to_owned(),
                entity_type: "Conversation".to_owned(),
                entity_id: "conversation-turn".to_owned(),
                origin_runtime_id: "runtime-history".to_owned(),
                entity_revision: current.version + 1,
                hlc_timestamp: AT.to_owned(),
                correlation_id: "correlation-archive-search".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "conversation.archived.v1".to_owned(),
                payload: serde_json::json!({}),
                recorded_at: AT.to_owned(),
            },
        })
        .expect("archive commits");
    let active_only = history
        .search_conversations("owner-local", "workspace-turn", "summarize", false, None, None, 10)
        .expect("default search");
    assert_eq!(active_only.items.len(), 0);
    let archived_only = history
        .search_conversations("owner-local", "workspace-turn", "summarize", true, None, None, 10)
        .expect("archived search");
    assert_eq!(archived_only.items.len(), 1);
}
