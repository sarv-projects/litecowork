//! Feature 014-T06: conversation purge worker.
//!
//! Bounded loop: list DELETION_PENDING conversations, seal each purge plan,
//! physically remove one target at a time (removal outside the receipt
//! transaction), acknowledge the receipt only after removal, and commit
//! DELETED only when every receipt is acknowledged. Failures stay pending
//! and retry on the next pass; restart resumes from the sealed receipts.
//! Started at Runtime startup; content never appears in logs (ids only).

use std::time::Duration;
use storage_core::{ConversationPurgeStore, ConversationSearchStore, EventDraft, StoreError};
use storage_sqlite::SqliteWorkspaceStore;

const PURGE_POLL_INTERVAL: Duration = Duration::from_secs(2);
const PURGE_BATCH_LIMIT: usize = 16;

fn canonical_now() -> String {
    let parsed = time::OffsetDateTime::now_utc();
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:09}Z",
        parsed.year(),
        u8::from(parsed.month()),
        parsed.day(),
        parsed.hour(),
        parsed.minute(),
        parsed.second(),
        parsed.nanosecond()
    )
}

/// One bounded reconciliation pass over pending conversation purges.
/// Returns the number of conversations completed to DELETED in this pass.
pub(crate) fn run_conversation_purge_once(
    store: &SqliteWorkspaceStore,
    runtime_id: &str,
) -> Result<usize, StoreError> {
    let purge_store = storage_sqlite::SqliteConversationStore::new(store.clone());
    // 014-T04: keep conversation search indexes backfilled across all workspaces.
    match store.list_workspaces() {
        Ok(workspaces) => {
            for workspace in &workspaces {
                if let Err(error) = purge_store
                    .backfill_conversation_search_index(&workspace.workspace_id, &canonical_now())
                {
                    eprintln!(
                        "conversation_purge_worker: search backfill failed for workspace_id={}: {error}",
                        workspace.workspace_id
                    );
                }
            }
        }
        Err(error) => {
            eprintln!("conversation_purge_worker: failed to list workspaces for search backfill: {error}");
        }
    }
    let pending = purge_store.list_pending_conversation_purges(PURGE_BATCH_LIMIT)?;
    let mut completed = 0usize;
    for purge in pending {
        let plan = purge_store.seal_conversation_purge_plan(
            &purge.conversation_id,
            &canonical_now(),
        )?;
        loop {
            let receipts = purge_store.list_pending_purge_receipts(&plan.plan_id, 64)?;
            if receipts.is_empty() {
                break;
            }
            let mut progressed = false;
            for receipt in receipts {
                match purge_store.execute_conversation_purge_target(
                    &plan.plan_id,
                    receipt.kind,
                    &receipt.target_id,
                ) {
                    Ok(()) => {
                        purge_store.acknowledge_conversation_purge_target(
                            &plan.plan_id,
                            receipt.kind,
                            &receipt.target_id,
                            &canonical_now(),
                        )?;
                        progressed = true;
                    }
                    Err(_) => {
                        // Failure keeps the receipt pending and retries next pass.
                    }
                }
            }
            if !progressed {
                break;
            }
        }
        if !purge_store
            .list_pending_purge_receipts(&plan.plan_id, 1)?
            .is_empty()
        {
            continue;
        }
        let now = canonical_now();
        let next_version = purge.conversation_version + 1;
        let event = EventDraft {
            event_id: format!("ev_purged_{}", purge.conversation_id),
            workspace_id: purge.workspace_id.clone(),
            entity_type: "Conversation".to_owned(),
            entity_id: purge.conversation_id.clone(),
            origin_runtime_id: runtime_id.to_owned(),
            entity_revision: next_version,
            hlc_timestamp: now.clone(),
            correlation_id: format!("cor_purge_{}", purge.conversation_id),
            causation_id: None,
            schema_version: 1,
            event_type: "conversation.deleted.v1".to_owned(),
            payload: serde_json::json!({
                "workspace_id": purge.workspace_id,
                "conversation_id": purge.conversation_id,
                "plan_id": plan.plan_id,
                "target_count": plan.target_count,
                "aggregate_version": next_version,
            }),
            recorded_at: now,
        };
        match purge_store.complete_conversation_deletion(&plan.plan_id, event) {
            Ok(Some(_)) => completed += 1,
            Ok(None) => {}
            Err(StoreError::Conflict { .. }) => {
                // Version raced; the next pass re-lists with the fresh version.
            }
            Err(error) => return Err(error),
        }
    }
    Ok(completed)
}

/// Start the purge worker thread. It loops until the process exits; storage
/// errors are retried next pass and never surface conversation content.
pub(crate) fn spawn_conversation_purge_worker(
    store: SqliteWorkspaceStore,
    runtime_id: String,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || loop {
        let _ = run_conversation_purge_once(&store, &runtime_id);
        std::thread::sleep(PURGE_POLL_INTERVAL);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain_workspace::{CreateWorkspace, EventContext, WorkspaceService};
    use rusqlite::Connection;
    use std::sync::Arc;
    use storage_core::{
        ConversationHistoryStore, ConversationPurgeStore, ConversationStatus, DeleteConversation,
        WorkspaceCreateRequest,
    };
    use storage_sqlite::{FileBlobStore, SqliteConfig, WorkspaceBlobKey, WorkspaceBlobKeyProvider};
    use zeroize::Zeroizing;

    const NOW: &str = "2026-10-20T12:00:00.000000000Z";
    const CANARY: &str = "CANARY-PURGE-4711";

    struct TestKeys;

    impl WorkspaceBlobKeyProvider for TestKeys {
        fn current_key(
            &self,
            _workspace_id: &str,
            _purpose: storage_core::BlobPurpose,
        ) -> Result<WorkspaceBlobKey, storage_core::StoreError> {
            Ok(WorkspaceBlobKey {
                version: 1,
                bytes: Zeroizing::new([29_u8; 32]),
            })
        }

        fn key_by_version(
            &self,
            workspace_id: &str,
            purpose: storage_core::BlobPurpose,
            version: u32,
        ) -> Result<WorkspaceBlobKey, storage_core::StoreError> {
            if version != 1 {
                return Err(storage_core::StoreError::Blob(
                    "unknown purge test key version".to_owned(),
                ));
            }
            self.current_key(workspace_id, purpose)
        }
    }

    fn open_store(directory: &std::path::Path) -> (SqliteWorkspaceStore, std::path::PathBuf) {
        let database = directory.join("state.sqlite3");
        let store = SqliteWorkspaceStore::open(
            &database,
            Arc::new(FileBlobStore::new(directory.join("blobs"), TestKeys)),
            SqliteConfig {
                writer_queue_capacity: 8,
                busy_timeout: Duration::from_secs(5),
            },
        )
        .expect("purge test store opens");
        (store, database)
    }

    fn seed_tombstoned_conversation(
        store: &SqliteWorkspaceStore,
        database: &std::path::Path,
        workspace_id: &str,
        conversation_id: &str,
        principal: &str,
    ) {
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: workspace_id.to_owned(),
                name: "Purge worker fixture".to_owned(),
                owner_principal_id: principal.to_owned(),
                event: EventContext {
                    event_id: format!("ev-ws-{conversation_id}"),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: NOW.to_owned(),
                    correlation_id: format!("corr-ws-{conversation_id}"),
                    causation_id: None,
                    recorded_at: NOW.to_owned(),
                },
            })
            .expect("workspace commits");
        let connection = Connection::open(database).expect("open fixture db");
        connection
            .execute_batch(&format!(
                "INSERT INTO conversations(conversation_id,workspace_id,title,created_at,version) VALUES('{conversation_id}','{workspace_id}','{CANARY} title', '{NOW}', 1);
                 INSERT INTO conversation_messages(message_id,conversation_id,author_json,role,content_json,resource_refs_json,created_at) VALUES('msg-{conversation_id}','{conversation_id}','{{\"kind\":\"USER\"}}','USER','{{\"text\":\"{CANARY} secret body\"}}','[]','{NOW}');
                 INSERT INTO conversation_turns(turn_id,conversation_id,user_message_id,status,retry_ordinal,created_at,settled_at,version) VALUES('turn-{conversation_id}','{conversation_id}','msg-{conversation_id}','COMPLETED',0,'{NOW}','{NOW}',2);"
            ))
            .expect("seed conversation rows");
        drop(connection);
        let event = EventDraft {
            event_id: format!("ev-delete-{conversation_id}"),
            workspace_id: workspace_id.to_owned(),
            entity_type: "Conversation".to_owned(),
            entity_id: conversation_id.to_owned(),
            origin_runtime_id: "runtime-local".to_owned(),
            entity_revision: 2,
            hlc_timestamp: NOW.to_owned(),
            correlation_id: format!("corr-delete-{conversation_id}"),
            causation_id: None,
            schema_version: 1,
            event_type: "conversation.deletion_requested.v1".to_owned(),
            payload: serde_json::json!({}),
            recorded_at: NOW.to_owned(),
        };
        storage_sqlite::SqliteConversationStore::new(store.clone())
            .request_conversation_deletion(DeleteConversation {
                request: WorkspaceCreateRequest {
                    principal_id: principal.to_owned(),
                    request_id: format!("delete-{conversation_id}"),
                    request_payload: serde_json::json!({
                        "operation": "conversation.delete.v1",
                        "workspace_id": workspace_id,
                        "conversation_id": conversation_id,
                        "expected_version": 1,
                    }),
                },
                principal_id: principal.to_owned(),
                workspace_id: workspace_id.to_owned(),
                conversation_id: conversation_id.to_owned(),
                expected_version: 1,
                event,
            })
            .expect("tombstone commits");
    }

    fn db_bytes(database: &std::path::Path) -> Vec<u8> {
        let mut bytes = std::fs::read(database).unwrap_or_default();
        if let Ok(wal) = std::fs::read(format!("{}-wal", database.display())) {
            bytes.extend_from_slice(&wal);
        }
        bytes
    }

    #[test]
    fn conversation_purge_worker_completes_and_removes_canary() {
        let directory = tempfile::tempdir().expect("purge worker dir");
        let (store, database) = open_store(directory.path());
        seed_tombstoned_conversation(&store, &database, "ws-purge", "conv-purge", "owner-purge");

        let completed = run_conversation_purge_once(&store, "runtime-local").expect("purge pass");
        assert_eq!(completed, 1);
        let history = storage_sqlite::SqliteConversationStore::new(store.clone());
        assert_eq!(
            history
                .get_conversation_status("owner-purge", "ws-purge", "conv-purge")
                .expect("status")
                .expect("status row"),
            ConversationStatus::Deleted
        );
        let connection = Connection::open(&database).expect("reopen");
        let messages: i64 = connection
            .query_row("SELECT COUNT(*) FROM conversation_messages WHERE conversation_id='conv-purge'", [], |r| r.get(0))
            .expect("count messages");
        assert_eq!(messages, 0);
        drop(connection);
        let db_only = std::fs::read(&database).unwrap_or_default();
        let wal_only = std::fs::read(format!("{}-wal", database.display())).unwrap_or_default();
        let in_db = db_only.windows(CANARY.len()).any(|w| w == CANARY.as_bytes());
        let in_wal = wal_only.windows(CANARY.len()).any(|w| w == CANARY.as_bytes());
        eprintln!("canary locations: db={in_db} ({} bytes) wal={in_wal} ({} bytes)", db_only.len(), wal_only.len());
        assert!(!in_db && !in_wal, "canary must be physically absent after DELETED");
    }

    #[test]
    fn conversation_purge_worker_resumes_after_restart_mid_purge() {
        let directory = tempfile::tempdir().expect("purge resume dir");
        let (store, database) = open_store(directory.path());
        seed_tombstoned_conversation(&store, &database, "ws-resume", "conv-resume", "owner-resume");
        // Seal and acknowledge exactly one target, then "restart".
        let purge_store = storage_sqlite::SqliteConversationStore::new(store.clone());
        let plan = purge_store
            .seal_conversation_purge_plan("conv-resume", NOW)
            .expect("seal");
        let first = purge_store
            .list_pending_purge_receipts(&plan.plan_id, 1)
            .expect("pending receipts")[0]
            .clone();
        purge_store
            .execute_conversation_purge_target(&plan.plan_id, first.kind, &first.target_id)
            .expect("execute first target");
        purge_store
            .acknowledge_conversation_purge_target(&plan.plan_id, first.kind, &first.target_id, NOW)
            .expect("ack first target");
        drop(purge_store);
        drop(store);

        let (reopened, _db2) = open_store(directory.path());
        let completed = run_conversation_purge_once(&reopened, "runtime-local").expect("resume pass");
        assert_eq!(completed, 1);
        let history = storage_sqlite::SqliteConversationStore::new(reopened);
        assert_eq!(
            history
                .get_conversation_status("owner-resume", "ws-resume", "conv-resume")
                .expect("status")
                .expect("status row"),
            ConversationStatus::Deleted
        );
    }
}
