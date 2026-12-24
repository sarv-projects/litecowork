# Integration contracts for the December review

Draft only. [Parent design](../../../DESIGN-REVIEW-HLD.md). Nothing here is mounted or allocated a database version.

## Files and ownership

[Operator candidates](operator.openapi.yaml) use [wire records](records.schema.json). The [IPC map](ipc.json) assigns every operation to one control and one [Rust trait](services.rs). The bridge validates inbound and outbound data first. Rust types are internal signatures without serialization or runtime authorization. Keep authentication and selected Workspace in trusted state. Map snake case arguments to path placeholders in declaration order. Reject extra fields, invalid IDs and mismatched scopes before dispatch.

[Event fragments](event-fragments.schema.json) constrain just type and payload. Promote each through EVENTS.md and the [existing envelope](../../domain-event.schema.json) before local publication. The payload reference must match the entity and projection revision. Append state, replay receipt and event atomically through the existing journal. Deduplicate by event ID and re-fetch on sequence gaps. The IPC invalidation field lists a primary refresh hint only. Always revalidate on re-entry, revocation, expiry, reconnect and after writes. Never treat a notification as an authorization decision.

## UI lifecycle

[View reducer](view.ts) uses a fresh scope per Workspace, principal, resource and view instance. Dispose old subscriptions and clear cached content on switch. Preserve the pending request identity outside the view. Loading may retry. Submit requires the reviewed version. A 202 or uncertain result moves to reconciliation. Only send a reconciliation projection after matching the command receipt to the authoritative result. Compare versions within one aggregate. For creates, bind a fresh result view to the returned identity and use its own version. A definitive rejection permits reload. Denial clears protected content and requires a new authorized read. Display partial, quarantined, unknown and failed domain outcomes separately from transport readiness.

## Storage and tests

[SQLite candidate](storage.sql) adds eight tables. Keep recommendation rank rebuildable and benchmark samples outside production storage. Import rows stay private until publication. Retain immutable report references with the corresponding artifact revision. Quarantined checkpoints remain unavailable for resume. Treat allowance constraint IDs as globally namespaced by account and policy. Admission must aggregate across Workspaces sharing a pool without exposing another Workspace's records.

Run from this folder with Python 3.11+, PyYAML, jsonschema, rustc and Node supporting TypeScript transformation.

- [Contract checks](verify.py) via `python -B verify.py`
- [Storage and service checks](verify_layers.py) via `python -B verify_layers.py`
- [UI checks](view.test.mjs) via `node --experimental-transform-types view.test.mjs`

The empty fixture replays SQLite scripts with legacy table handling, restores enforcement and checks integrity. It does not execute the production migration runner or migrate user data.

## Promotion checklist

- [ ] Extend 003/020 suggestion ranking and 018 policy aggregation with expiry and revocation tests.
- [ ] Reconcile 005/023 program recovery with activation, lease, journal and cancellation owners. Review 007 validation profile identity and report visibility.
- [ ] Define 005 corpus claim history and span retention. Complete 017 staging cleanup, content deduplication and backup classification.
- [ ] Bind polymorphic references and updates to owner revisions and Workspace checks. Add concurrent writer, populated migration and crash tests before allocating a schema version.
- [ ] Review the five event names and payloads, generate real wire codecs, connect authenticated handlers and test the 13 controls in packaged builds. Keep 019 benchmarks offline.

## Feature integration fixtures

Apply [guards](guards.sql) immediately after [candidate tables](storage.sql) in the same transaction. They enforce scoped references on insertion, restrict updates and protect active holds. The service still owns disclosure checks, receipt reconciliation, parent deletion handling and retention.

Run [workflow checks](verify_workflows.py) with python -B verify_workflows.py. Each draft_dec12 entry in the owning WIRING.yaml identifies an existing anchor and indexes its commands, schema records, transaction and recovery checks. Feature 005 hosts research and recovery. Features 007, 017, 018, 019, 020 and 023 host the remaining reviews.

The file-backed fixture uses synthetic outcomes and a minimal Workspace table. It exercises rollback after a connection closes and serialized budget admission. It does not parse real provider archives, test process termination, or qualify provider accounting. Promotion still needs populated upgrade fixtures, owner review and packaged evidence.
