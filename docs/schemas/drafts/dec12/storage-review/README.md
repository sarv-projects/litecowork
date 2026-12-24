# Storage repository review

## December 12 storage experiment (017 and 018, review only)

The standalone crate at docs/schemas/drafts/dec12/storage-review uses disposable databases. No production registration, migration allocation or authorization change. From the crate directory run:

- `cargo test --locked --offline` passed 4/4 on native Windows.
- `cargo clippy --offline --locked --all-targets -- -D warnings` passed.

Import preview pins ordered source keys. Staging writes and cursor changes commit together. Publication checks exact membership. The fixture reopens after 4,000 of 10,000 synthetic outcomes. It does not parse archives or create real conversation messages. The owner must supply a verified digest and authorized Workspace. For promotion add streaming manifest ingestion, stable replay receipts, attachment and branch reconciliation, backup classification and cleanup.

Reserve uses immediate transactions across shared constraint windows. Replay is a receipt only and grants no dispatch authority. Resolve keeps ambiguous and settled holds charged at full reservation and rejects conflicting terminal outcomes. External billing, signed consent, policy freshness and actual consumption adjustments remain outside this fixture. Before integration test against populated owner tables and reconcile the existing Usage and Import contracts.

## December 12 evidence and recovery storage review

An isolated Rust prototype in docs/schemas/drafts/dec12/storage-review now covers pinned corpus membership, checkpoint claims, desired activation references and immutable artifact check results. Native Windows runs from this directory passed cargo fmt -- --check, cargo clippy --offline --locked --all-targets -- -D warnings and cargo test --offline --locked (10/10). Empty SQLite v1 through v40 plus draft storage, guards, manifest and evidence DDL passed integrity and foreign-key checks.

Scope limits. Synthetic fixtures supply evidence references, profile requirements and current grants. The caller must authenticate, verify spans, enforce coverage strata, validate actual file contents, reconcile pending effects and recheck runtime ownership before dispatch. A generation claim is not process restoration. No migration number, live routes or qualification assigned.

## December 12 ranking and program journal experiment

Native Windows, docs/schemas/drafts/dec12/storage-review. cargo fmt -- --check, cargo clippy --offline --locked --all-targets -- -D warnings and cargo test --offline --locked passed (17 tests). The empty v1?v40 SQLite fixture plus all review DDL passed integrity and foreign key checks.

The pure ranking function consumes owner-scoped metadata only. It checks source revision, expiry, snooze and current status before sorting and deduplication. Memory transitions affect in-memory metadata only. No content ingestion, physical purge, scheduler or automatic actions. The owner must invalidate cached views, recheck grants and bind source versions at acceptance.

The private program journal commits intent, sequence and event in one transaction. First records intent only. Reconcile requires external owner evidence before further action. Recorded references are not permission to dispatch. The tests cover concurrent connections, uncertain outcomes, replay after reopen, cancellation, projection gaps and rollback on event insert failure. This is not a production event publisher, VM or real external-effect test. Before promotion bind journal keys to canonical invocation identity, budget, current activation and Effect receipts, specify retention and qualify recovery on a packaged build.

## December 12 automatic memory storage experiment

Isolated docs/schemas/drafts/dec12/storage-review only. On Windows, cargo test --locked --offline passed 23/23, cargo fmt -- --check and cargo clippy --locked --offline --all-targets -- -D warnings passed. Empty v1-v40 fixture plus all review DDL passed integrity and foreign key checks.

memory.sql and memory.rs store private automatic metadata and transactional lifecycle changes. The calling service must authenticate Workspace and Coworker, verify candidates, policy and provenance, and resolve exact Context revisions. No text is duplicated. A-91 manual memory, physical purge, real resource access, production integration and UI invalidation remain open.

The WAL regression rank_rechecks_after_grant_callback failed before the fix. A second connection revoked a record during authorization while the ranking reader held an older snapshot. The reader now verifies approved references against a fresh snapshot after callbacks. Always recheck authorization and time again at disclosure or Task admission.
