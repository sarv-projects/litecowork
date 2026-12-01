# LiteCowork documentation re-audit — November 29, 2026

This is a point-in-time evidence and backlog index for the local worktree at `53e6e02`. Use [architecture](../../ARCHITECTURE.md), the [V1 release contract](../V1-PRODUCT-RELEASE-CONTRACT.md), the owning contracts and schemas to resolve design questions. Use [implementation status](../IMPLEMENTATION-STATUS.md) and the [current run](../../CURRENT-RUN.md) for newer evidence.

## What was reviewed

The documentation validators scan the active corpus by line for document structure, links, ownership assertions, design depth and task dependencies. Manual checks focused on conflicting current-state claims and traced them into the current source and release evidence. This gives corpus-wide mechanical coverage and targeted semantic review. A complete manual reading and source verification of every assertion across the corpus remains outstanding. Archived snapshots retain their historical scope.

The broader Git-visible Markdown inventory pass decoded 587 files and 135,642 lines, including 116 archived files and 39,531 archived lines. It includes tracked files and non-ignored untracked files visible during the scan. The V1 validators each use their own narrower input sets.

## Corrections

| Claim | Current disposition |
|---|---|
| Workbench has one fixed tab | The checkout has contextual tabs, a searchable chooser and A-156 selected-work visibility. Feature 008 still owns the unfinished Browser, Computer and Terminal providers. |
| November 19 is the latest desktop test run | November 27 is the latest completed aggregate, at 713 passed, 15 failed and 5 skipped. Later focused passes and interrupted runs have their own evidence. |
| Rich presentation preference is missing, or provider ingress and Saved Views exist | The local preference and semantic fallback have CODE/UI evidence. Host-side TABLE/TEXT_SLICE publication exists at CODE level. The provider proposal interface, media provenance, Saved View lifecycle and qualified Interactive Artifact Runtime remain open. |
| Responsive navigation logged a confirmed product focus defect | The static assertion was tied to an old implementation. The rendered check passed More keyboard focus after using real Tab input and later failed before Library. The subsequent rerun's outcome was uncollected at the pause. |
| Earlier forensic ZIP recursion and backup KDF findings still describe current source | The current ZIP parser catches `RecursionError`. Backup read and write paths enforce a KDF maximum. Complete intake and backup release evidence remains open. |

## Task and release evidence

The 21 live feature ledgers contain 429 task headings. Leading status labels are 42 DONE, 4 CODE COMPLETE, 108 PARTIAL, 6 IN PROGRESS, 192 NOT STARTED, 28 BLOCKED, 29 DEFERRED, 14 user-delegated target/direction entries and 6 mixed/checkpoint labels. The last group consists of 003-T04 and 008-T30 through T34, including historical Workbench entries. Zero entries are marked VERIFIED. These are status counts, with the full task sequence and exact gates in the [feature index](../../specs/README.md) and [master plan](../IMPLEMENTATION-MASTER-PLAN.md).

| Release journeys | Remaining dependency |
|---|---|
| 01 Conversation, 02 relay, 03 context, 14 history | Current packaged first-send, native auth, Stop/retry and recovery. Qualify a second adapter and bounded relay. Ingest/revoke exact root revisions, attach receipts, and prove deleted history is excluded from retrieval. |
| 04 safe Task, 05 Connection, 15 Task control | Admit a real Linux Attempt, attest the Environment, mediate and reconcile a bounded write, then verify independently. Add real account auth/read/write and Task control. Windows execution requires B-35. |
| 06 LiteSPM, 08 Workbench | Lift the recorded LiteSPM deferral and pin the public bridge. Complete managed Browser, Terminal and Computer providers with separate capture consent, Take over and Stop run paths. |
| 07 Artifact, 11 rich answer | Create, publish, export and reopen with provenance and receipts. Qualify provider presentation and complete the owner-directed Saved View lifecycle. |
| 09 Coworker, 10 Automation, 17 memory | Complete scoped Coworker chat, effective pause/revoke fences, real scheduled/event-triggered execution, notification delivery and durable memory controls. |
| 12 backup, 16 usage/support | Complete desktop backup and restore, key/tombstone handling, accurate usage, restart recovery and a redacted support bundle. |

All 16 adopted journeys lack a passing release cell. Windows marks 04 and 08 unavailable. Native Ubuntu evidence is outstanding. The [matrix](../release/QUALIFICATION-MATRIX.md), [bundle index](../release/evidence/INDEX.md) and [acceptance plan](../ACCEPTANCE-AND-E2E-PLAN.md) carry the exact row rules. Conditional E2E-13 requires a qualified WorkflowBackend.

## Audit command results

| Command | Result for this audit pass |
|---|---|
| `python scripts/audit_v1_markdown.py --strict` | 379 documents, zero broken links. Refreshed the Markdown inventory. |
| `python scripts/audit_v1_design_depth.py --strict --write` | 385 documents, zero findings. Refreshed the design-depth report. |
| `python scripts/validate_design_owner_consistency.py` | 390 documents, 36 assertions, zero issues. |
| `python .specify/scripts/validate_feature_package.py` | 21 packages passed structural and traceability checks. |
| `python scripts/audit_v1_contracts.py --strict` and `python scripts/audit_served_routes.py` | Zero contract errors. Router and inventory agree on 184 served OpenAPI operations, 4 served outside OpenAPI and 52 target-only. |
