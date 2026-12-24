//! Isolated rebuildable `search.db` FTS5 sidecar, cooperative post-paint
//! maintenance slicer, and bounded in-memory live command stdout hub (Phase A3).
//!
//! Keeps full-text indexing and live process stdout completely off the primary
//! operational SQLite write path so chat turns, approvals, and state commits
//! never contend with FTS backfills or high-frequency terminal output.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use storage_core::StoreError;

/// Current schema version for the rebuildable `search.db` sidecar.
pub const SEARCH_SIDECAR_SCHEMA_VERSION: i64 = 1;

/// Default cooperative maintenance slice budget after first-usable paint.
pub const DEFAULT_MAINTENANCE_SLICE: Duration = Duration::from_millis(20);

/// Default per-run byte cap in [`LiveStdoutHub`] (256 KiB).
pub const DEFAULT_LIVE_STDOUT_MAX_BYTES_PER_RUN: usize = 256 * 1024;

/// Default maximum concurrent runs retained in [`LiveStdoutHub`].
pub const DEFAULT_LIVE_STDOUT_MAX_RUNS: usize = 64;

const SEARCH_SIDECAR_V1_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS search_sidecar_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS conversation_search_docs (
    rowid INTEGER PRIMARY KEY AUTOINCREMENT,
    workspace_id TEXT NOT NULL,
    conversation_id TEXT NOT NULL,
    message_id TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL DEFAULT '',
    body TEXT NOT NULL DEFAULT '',
    updated_at TEXT NOT NULL,
    UNIQUE(workspace_id, conversation_id, message_id)
);

CREATE INDEX IF NOT EXISTS idx_search_docs_workspace_conv
    ON conversation_search_docs(workspace_id, conversation_id);

CREATE VIRTUAL TABLE IF NOT EXISTS conversation_search_fts USING fts5(
    title,
    body,
    content='conversation_search_docs',
    content_rowid='rowid',
    tokenize='unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS trg_conversation_search_docs_ai
AFTER INSERT ON conversation_search_docs BEGIN
    INSERT INTO conversation_search_fts(rowid, title, body)
    VALUES (new.rowid, new.title, new.body);
END;

CREATE TRIGGER IF NOT EXISTS trg_conversation_search_docs_ad
AFTER DELETE ON conversation_search_docs BEGIN
    INSERT INTO conversation_search_fts(conversation_search_fts, rowid, title, body)
    VALUES ('delete', old.rowid, old.title, old.body);
END;

CREATE TRIGGER IF NOT EXISTS trg_conversation_search_docs_au
AFTER UPDATE ON conversation_search_docs BEGIN
    INSERT INTO conversation_search_fts(conversation_search_fts, rowid, title, body)
    VALUES ('delete', old.rowid, old.title, old.body);
    INSERT INTO conversation_search_fts(rowid, title, body)
    VALUES (new.rowid, new.title, new.body);
END;
"#;

/// Document row fed into [`SearchSidecarStore`] for external-content FTS5 indexing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SearchSidecarDoc {
    pub workspace_id: String,
    pub conversation_id: String,
    pub message_id: String,
    pub title: String,
    pub body: String,
    pub updated_at: String,
}

/// Ranked FTS5 match returned by [`SearchSidecarStore::search`].
#[derive(Clone, Debug, PartialEq)]
pub struct SearchSidecarHit {
    pub workspace_id: String,
    pub conversation_id: String,
    pub message_id: String,
    pub title: String,
    pub snippet: String,
    pub rank: f64,
}

/// Outcome of one cooperative post-paint maintenance slice.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MaintenanceSliceOutcome {
    pub processed: usize,
    pub yielded_on_budget: bool,
    pub skipped_before_paint: bool,
    pub elapsed: Duration,
}

/// Isolated, rebuildable `search.db` sidecar using external-content FTS5 + SQL triggers.
pub struct SearchSidecarStore {
    connection: Mutex<Connection>,
    first_usable_paint_ready: AtomicBool,
}

impl SearchSidecarStore {
    /// Opens (or creates) an isolated `search.db` sidecar at `path`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let mut connection = Connection::open(path).map_err(map_sidecar_error)?;
        Self::configure_and_migrate(&mut connection)?;
        Ok(Self {
            connection: Mutex::new(connection),
            first_usable_paint_ready: AtomicBool::new(false),
        })
    }

    /// Opens an in-memory sidecar for deterministic unit tests.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        let mut connection = Connection::open_in_memory().map_err(map_sidecar_error)?;
        Self::configure_and_migrate(&mut connection)?;
        Ok(Self {
            connection: Mutex::new(connection),
            first_usable_paint_ready: AtomicBool::new(false),
        })
    }

    fn configure_and_migrate(connection: &mut Connection) -> Result<(), StoreError> {
        connection
            .busy_timeout(Duration::from_secs(5))
            .map_err(map_sidecar_error)?;
        let _ = connection.pragma_update(None, "journal_mode", "WAL");
        let _ = connection.pragma_update(None, "synchronous", "NORMAL");

        let current_version =
            crate::refuse_newer_schema(connection, SEARCH_SIDECAR_SCHEMA_VERSION)?;
        if current_version < SEARCH_SIDECAR_SCHEMA_VERSION {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sidecar_error)?;
            tx.execute_batch(SEARCH_SIDECAR_V1_DDL)
                .map_err(map_sidecar_error)?;
            tx.pragma_update(None, "user_version", SEARCH_SIDECAR_SCHEMA_VERSION)
                .map_err(map_sidecar_error)?;
            tx.commit().map_err(map_sidecar_error)?;
        }
        Ok(())
    }

    /// Signals that the renderer has completed first-usable paint so cooperative
    /// background maintenance slices are allowed to run.
    pub fn mark_first_usable_paint(&self) {
        self.first_usable_paint_ready.store(true, Ordering::Release);
    }

    /// Returns whether first-usable paint has been signaled.
    pub fn is_first_usable_paint_ready(&self) -> bool {
        self.first_usable_paint_ready.load(Ordering::Acquire)
    }

    /// Inserts or updates a document row; SQL triggers update `conversation_search_fts`.
    pub fn upsert_document(&self, doc: &SearchSidecarDoc) -> Result<(), StoreError> {
        let conn = self
            .connection
            .lock()
            .map_err(|_| StoreError::Integrity("search sidecar lock poisoned".to_owned()))?;
        upsert_document_on_conn(&conn, doc)
    }

    /// Removes a document row; the `AFTER DELETE` trigger clears its FTS5 entry.
    pub fn delete_document(
        &self,
        workspace_id: &str,
        conversation_id: &str,
        message_id: &str,
    ) -> Result<usize, StoreError> {
        let conn = self
            .connection
            .lock()
            .map_err(|_| StoreError::Integrity("search sidecar lock poisoned".to_owned()))?;
        conn.execute(
            "DELETE FROM conversation_search_docs
             WHERE workspace_id = ?1 AND conversation_id = ?2 AND message_id = ?3",
            params![workspace_id, conversation_id, message_id],
        )
        .map_err(map_sidecar_error)
    }

    /// Runs a cooperative maintenance slice strictly after first-usable paint,
    /// committing each small batch independently so no long-lived write transaction
    /// blocks user-facing operations. Yields once `budget` (default 20ms) elapses.
    pub fn run_cooperative_slice(
        &self,
        pending: &mut VecDeque<SearchSidecarDoc>,
        budget: Duration,
        batch_size: usize,
    ) -> Result<MaintenanceSliceOutcome, StoreError> {
        let started = Instant::now();
        if !self.is_first_usable_paint_ready() {
            return Ok(MaintenanceSliceOutcome {
                processed: 0,
                yielded_on_budget: false,
                skipped_before_paint: true,
                elapsed: started.elapsed(),
            });
        }
        let batch_cap = batch_size.max(1);
        let mut processed = 0usize;
        let mut yielded_on_budget = false;

        while !pending.is_empty() {
            if processed > 0 && started.elapsed() >= budget {
                yielded_on_budget = true;
                break;
            }
            let mut batch = Vec::with_capacity(batch_cap.min(pending.len()));
            for _ in 0..batch_cap {
                if let Some(doc) = pending.pop_front() {
                    batch.push(doc);
                } else {
                    break;
                }
            }
            let mut conn = self
                .connection
                .lock()
                .map_err(|_| StoreError::Integrity("search sidecar lock poisoned".to_owned()))?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sidecar_error)?;
            for doc in &batch {
                upsert_document_on_conn(&tx, doc)?;
            }
            tx.commit().map_err(map_sidecar_error)?;
            drop(conn);
            processed += batch.len();

            if started.elapsed() >= budget && !pending.is_empty() {
                yielded_on_budget = true;
                break;
            }
        }

        Ok(MaintenanceSliceOutcome {
            processed,
            yielded_on_budget,
            skipped_before_paint: false,
            elapsed: started.elapsed(),
        })
    }

    /// Rebuilds the external-content FTS5 index from `conversation_search_docs`.
    pub fn rebuild_fts_index(&self) -> Result<(), StoreError> {
        let conn = self
            .connection
            .lock()
            .map_err(|_| StoreError::Integrity("search sidecar lock poisoned".to_owned()))?;
        conn.execute(
            "INSERT INTO conversation_search_fts(conversation_search_fts) VALUES('rebuild')",
            [],
        )
        .map_err(map_sidecar_error)?;
        Ok(())
    }

    /// Queries the FTS5 sidecar for matching documents in a workspace.
    pub fn search(
        &self,
        workspace_id: &str,
        fts_query: &str,
        limit: usize,
    ) -> Result<Vec<SearchSidecarHit>, StoreError> {
        let trimmed = fts_query.trim();
        if trimmed.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self
            .connection
            .lock()
            .map_err(|_| StoreError::Integrity("search sidecar lock poisoned".to_owned()))?;
        let mut stmt = conn
            .prepare(
                "SELECT d.workspace_id,
                        d.conversation_id,
                        d.message_id,
                        d.title,
                        snippet(conversation_search_fts, 1, '[', ']', '...', 18),
                        bm25(conversation_search_fts)
                 FROM conversation_search_fts
                 JOIN conversation_search_docs d ON d.rowid = conversation_search_fts.rowid
                 WHERE conversation_search_fts MATCH ?1
                   AND d.workspace_id = ?2
                 ORDER BY bm25(conversation_search_fts) ASC, d.rowid DESC
                 LIMIT ?3",
            )
            .map_err(map_sidecar_error)?;
        let rows = stmt
            .query_map(
                params![trimmed, workspace_id, i64::try_from(limit).unwrap_or(50)],
                |row| {
                    Ok(SearchSidecarHit {
                        workspace_id: row.get(0)?,
                        conversation_id: row.get(1)?,
                        message_id: row.get(2)?,
                        title: row.get(3)?,
                        snippet: row.get(4)?,
                        rank: row.get(5)?,
                    })
                },
            )
            .map_err(map_sidecar_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_sidecar_error)?;
        Ok(rows)
    }

    /// Reads the stored `user_version` of the sidecar database.
    pub fn schema_version(&self) -> Result<i64, StoreError> {
        let conn = self
            .connection
            .lock()
            .map_err(|_| StoreError::Integrity("search sidecar lock poisoned".to_owned()))?;
        conn.pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(map_sidecar_error)
    }
}

fn upsert_document_on_conn(conn: &Connection, doc: &SearchSidecarDoc) -> Result<(), StoreError> {
    let existing_rowid: Option<i64> = conn
        .query_row(
            "SELECT rowid FROM conversation_search_docs
             WHERE workspace_id = ?1 AND conversation_id = ?2 AND message_id = ?3",
            params![doc.workspace_id, doc.conversation_id, doc.message_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_sidecar_error)?;

    if let Some(rowid) = existing_rowid {
        conn.execute(
            "UPDATE conversation_search_docs
             SET title = ?1, body = ?2, updated_at = ?3
             WHERE rowid = ?4",
            params![doc.title, doc.body, doc.updated_at, rowid],
        )
        .map_err(map_sidecar_error)?;
    } else {
        conn.execute(
            "INSERT INTO conversation_search_docs(
                 workspace_id, conversation_id, message_id, title, body, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                doc.workspace_id,
                doc.conversation_id,
                doc.message_id,
                doc.title,
                doc.body,
                doc.updated_at,
            ],
        )
        .map_err(map_sidecar_error)?;
    }
    Ok(())
}

fn map_sidecar_error(error: rusqlite::Error) -> StoreError {
    StoreError::Database(error.to_string())
}

/// One bounded live stdout/stderr chunk kept in memory by [`LiveStdoutHub`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiveStdoutChunk {
    pub seq: u64,
    pub stream: &'static str,
    pub text: String,
}

#[derive(Default)]
struct RunStdoutRing {
    next_seq: u64,
    total_bytes: usize,
    truncated_bytes: usize,
    chunks: VecDeque<LiveStdoutChunk>,
}

/// Bounded in-memory hub for live command stdout/stderr streams.
/// Prevents high-frequency terminal output from touching SQLite.
#[derive(Clone)]
pub struct LiveStdoutHub {
    max_bytes_per_run: usize,
    max_runs: usize,
    inner: Arc<Mutex<LiveStdoutHubInner>>,
}

#[derive(Default)]
struct LiveStdoutHubInner {
    runs: HashMap<String, RunStdoutRing>,
    lru_order: VecDeque<String>,
}

impl Default for LiveStdoutHub {
    fn default() -> Self {
        Self::new(
            DEFAULT_LIVE_STDOUT_MAX_BYTES_PER_RUN,
            DEFAULT_LIVE_STDOUT_MAX_RUNS,
        )
    }
}

impl LiveStdoutHub {
    pub fn new(max_bytes_per_run: usize, max_runs: usize) -> Self {
        Self {
            max_bytes_per_run: max_bytes_per_run.max(64),
            max_runs: max_runs.max(1),
            inner: Arc::new(Mutex::new(LiveStdoutHubInner::default())),
        }
    }

    /// Appends a live chunk for `run_id`, evicting oldest chunks if over byte cap.
    pub fn push(&self, run_id: &str, stream: &'static str, text: impl Into<String>) -> u64 {
        let mut text = text.into();
        if text.len() > self.max_bytes_per_run {
            let mut cut = text.len() - self.max_bytes_per_run;
            while !text.is_char_boundary(cut) && cut < text.len() {
                cut += 1;
            }
            text = text[cut..].to_owned();
        }
        let Ok(mut inner) = self.inner.lock() else {
            return 0;
        };
        if !inner.runs.contains_key(run_id) {
            while inner.runs.len() >= self.max_runs {
                if let Some(oldest) = inner.lru_order.pop_front() {
                    inner.runs.remove(&oldest);
                } else {
                    break;
                }
            }
            inner.lru_order.push_back(run_id.to_owned());
        }
        let ring = inner.runs.entry(run_id.to_owned()).or_default();
        ring.next_seq += 1;
        let seq = ring.next_seq;
        let chunk_bytes = text.len();
        ring.total_bytes += chunk_bytes;
        ring.chunks.push_back(LiveStdoutChunk { seq, stream, text });
        while ring.total_bytes > self.max_bytes_per_run && ring.chunks.len() > 1 {
            if let Some(evicted) = ring.chunks.pop_front() {
                ring.total_bytes = ring.total_bytes.saturating_sub(evicted.text.len());
                ring.truncated_bytes += evicted.text.len();
            }
        }
        seq
    }

    /// Reads all retained chunks for `run_id` with `seq > after_seq`.
    pub fn read_since(&self, run_id: &str, after_seq: u64) -> Vec<LiveStdoutChunk> {
        let Ok(inner) = self.inner.lock() else {
            return Vec::new();
        };
        let Some(ring) = inner.runs.get(run_id) else {
            return Vec::new();
        };
        ring.chunks
            .iter()
            .filter(|chunk| chunk.seq > after_seq)
            .cloned()
            .collect()
    }

    /// Returns `(retained_bytes, truncated_bytes)` for `run_id`.
    pub fn stats(&self, run_id: &str) -> (usize, usize) {
        let Ok(inner) = self.inner.lock() else {
            return (0, 0);
        };
        inner
            .runs
            .get(run_id)
            .map_or((0, 0), |ring| (ring.total_bytes, ring.truncated_bytes))
    }

    /// Drops retained buffers for a completed/archived run.
    pub fn remove_run(&self, run_id: &str) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.runs.remove(run_id);
            inner.lru_order.retain(|id| id != run_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn sample_doc(id: &str, title: &str, body: &str) -> SearchSidecarDoc {
        SearchSidecarDoc {
            workspace_id: "ws-1".to_owned(),
            conversation_id: format!("conv-{id}"),
            message_id: format!("msg-{id}"),
            title: title.to_owned(),
            body: body.to_owned(),
            updated_at: "2026-12-18T12:00:00Z".to_owned(),
        }
    }

    #[test]
    fn fts5_external_content_triggers_sync_insert_update_and_delete() {
        let sidecar = SearchSidecarStore::open_in_memory().expect("open search sidecar");
        sidecar
            .upsert_document(&sample_doc("1", "Release Plan", "Deploy Rust sidecar FTS5"))
            .expect("insert doc");

        let hits = sidecar.search("ws-1", "sidecar", 10).expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].conversation_id, "conv-1");

        // UPDATE trigger must remove stale term and index replacement term.
        sidecar
            .upsert_document(&sample_doc("1", "Release Plan", "Deploy cooperative slicer"))
            .expect("update doc");
        assert!(
            sidecar
                .search("ws-1", "sidecar", 10)
                .expect("search old")
                .is_empty()
        );
        let updated_hits = sidecar.search("ws-1", "cooperative", 10).expect("search new");
        assert_eq!(updated_hits.len(), 1);

        // DELETE trigger must remove the FTS entry cleanly.
        let removed = sidecar
            .delete_document("ws-1", "conv-1", "msg-1")
            .expect("delete doc");
        assert_eq!(removed, 1);
        assert!(
            sidecar
                .search("ws-1", "cooperative", 10)
                .expect("search deleted")
                .is_empty()
        );
    }

    #[test]
    fn sidecar_refuses_newer_schema_version_on_downgrade() {
        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("search.db");
        {
            let sidecar = SearchSidecarStore::open(&db_path).expect("create sidecar");
            assert_eq!(sidecar.schema_version().unwrap(), SEARCH_SIDECAR_SCHEMA_VERSION);
        }
        {
            let conn = Connection::open(&db_path).expect("reopen raw sqlite");
            conn.pragma_update(None, "user_version", SEARCH_SIDECAR_SCHEMA_VERSION + 5)
                .expect("bump future schema version");
        }
        let err = match SearchSidecarStore::open(&db_path) {
            Ok(_) => panic!("opening a newer sidecar schema must fail closed"),
            Err(err) => err,
        };
        assert!(matches!(
            err,
            StoreError::UnsupportedSchema(v) if v == SEARCH_SIDECAR_SCHEMA_VERSION + 5
        ));
    }

    #[test]
    fn cooperative_maintenance_gates_on_first_usable_paint_and_slices_work() {
        let sidecar = SearchSidecarStore::open_in_memory().expect("open sidecar");
        let mut queue: VecDeque<SearchSidecarDoc> = (0..12)
            .map(|idx| sample_doc(&idx.to_string(), "Title", &format!("payload token_{idx}")))
            .collect();

        // Must not run before first-usable paint.
        let pre_paint = sidecar
            .run_cooperative_slice(&mut queue, DEFAULT_MAINTENANCE_SLICE, 4)
            .expect("pre-paint slice");
        assert!(pre_paint.skipped_before_paint);
        assert_eq!(pre_paint.processed, 0);
        assert_eq!(queue.len(), 12);

        // After paint, a zero-duration budget yields after 1 batch of 4.
        sidecar.mark_first_usable_paint();
        let slice_one = sidecar
            .run_cooperative_slice(&mut queue, Duration::ZERO, 4)
            .expect("post-paint slice 1");
        assert!(!slice_one.skipped_before_paint);
        assert_eq!(slice_one.processed, 4);
        assert!(slice_one.yielded_on_budget);
        assert_eq!(queue.len(), 8);

        // Rebuild FTS index and verify indexed docs remain searchable.
        sidecar.rebuild_fts_index().expect("rebuild fts");
        let hits = sidecar.search("ws-1", "token_2", 10).expect("search token_2");
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn live_stdout_hub_bounds_memory_per_run_and_evicts_oldest_runs() {
        let hub = LiveStdoutHub::new(64, 2);
        let s1 = hub.push("run-a", "stdout", "a".repeat(40));
        let s2 = hub.push("run-a", "stdout", "b".repeat(40));
        assert_eq!(s1, 1);
        assert_eq!(s2, 2);

        let (retained, truncated) = hub.stats("run-a");
        assert_eq!(retained, 40);
        assert_eq!(truncated, 40);
        let chunks = hub.read_since("run-a", 0);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].seq, 2);

        // Adding run-b and run-c must evict run-a (max_runs = 2).
        hub.push("run-b", "stdout", "hello");
        hub.push("run-c", "stderr", "world");
        assert!(hub.read_since("run-a", 0).is_empty());
        assert_eq!(hub.read_since("run-c", 0).len(), 1);
    }
}
