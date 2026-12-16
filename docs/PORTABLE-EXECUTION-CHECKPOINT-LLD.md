# Recovery, activation and handoff

Draft for 001, 004, 005, 015, 019 and 023. Candidate 021 owns future remote continuity. S049–S061 and S087. Keep one local Runtime owner across surfaces.

| Layer | Durable content | Resume condition |
|---|---|---|
| Conversation | Immutable generation, committed messages, allowed context revisions, host-private session reference | Reattach through the owning adapter or disclose a new session with reviewed context |
| Task | Objective, spec, plan, attempt, remaining steps, evidence, receipts and lease generation | Reconcile in-flight effects and acquire exclusive ownership |
| Program | Program digest, compatible suspended state and call journal watermark | Verify engine ABI and posture before loading in an isolated worker |

Capture effective Runtime incarnation, OS, adapter build, Environment, Workspace roots, filesystem and network restrictions, credential classes, policy revision and enforcement evidence before sensitive start or resume. Record unknowns explicitly. Store private references separately from UI receipts. No raw secrets, native transcripts or hidden reasoning in portable data.

## Resume protocol

Freeze old dispatch, reconcile unknown effects, validate snapshot digest and distribution manifest, compare posture, recheck current grants and acquire a new generation atomically. Fence old callbacks. Reconstruct desired capabilities from stable ID, version, scope, origin session, grant reference, requirements and configuration digest. Fork creates a new binding decision. Missing versions prompt repair. Revoked grants stay revoked. Quarantine incompatible snapshots. Show what can continue and what needs review.

The signed distribution manifest binds runtime and component hashes, dependencies, compatible adapter versions, available capabilities, health probes and rollback target. Verify before switching. Retain a known-good build and check data compatibility before rollback.

## Undo and recovery evidence

For Candidate 022, bind eligible preimages to committed receipts with a retention policy. Compare the current head with the recorded postimage before undo. Require new authorization, record compensation separately and reconcile interrupted compensation. A flight recorder shows redacted decisions and evidence. Preview in an isolated copy where supported. Test stale ownership, changed roots, missing Office tools after fork, crash after dispatch, concurrent undo and irreversible effects.

## Candidate interface and recovery

DRAFT / TARGET under 001 / 005 / 015 / 019 - local recovery. See [architecture and promotion rules](DESIGN-REVIEW-HLD.md) and [records](schemas/drafts/dec12/records.schema.json).

**Interface** - getCheckpointReview, restoreCheckpoint

**Records** - CheckpointTarget, RestoreReview, RestoreCommand, RestoreReceipt

### Interaction and ownership

Work opens a read-only review. The owner resolves the selected checkpoint, validates hashes and compares observed posture. If-Match binds the current checkpoint version. review_version binds the reviewed projection. Recompute both before restore. Route PROGRAM through invocation control only.

### Transaction and recovery

Allow only READY with unexpired review and unchanged policy. Reconcile external outcomes before acquiring a new lease. Transactionally advance generation and journal the restore attempt. PENDING returns an attempt reference for the owning Task or Conversation projection. Replay returns the same attempt. Reject old callbacks.

### Acceptance case

Change a root or grant after review and require fresh authorization. Simulate a lost response, double click and late old-generation completion. Restore exactly once.
