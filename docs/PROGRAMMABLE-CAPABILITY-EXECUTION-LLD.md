# Programmable capability execution

Experimental design under [Capability Fabric](CAPABILITY-FABRIC.md) and [Invocations](CAPABILITY-INVOCATIONS.md). Feature 023 remains in review. S054–S061, S070, S139–S140 and S151–S153 inform tests. No registered RPCs.

## Admission and execution

Compare direct tools and bounded ActionBatch first. Evaluate a Psychoscript-style resumable VM against a disposable isolated worker. Use a separate execution environment outside the chat renderer with no ambient file, network, credential or process access. Expose only host bindings for already authorized capabilities. Allow bounded loops, predicates, filters, aggregates and parallel reads. Serialize conflicting writes.

An execution references invocation scope, optional Task, program digest, VM build and snapshot ABI, policy revision, pinned capability references, limits, cursor and optional checkpoint blob. Execute, status, cancel and resume are operation intents pending gateway naming review. Charge CPU, wall time, heap, I/O bytes, calls, concurrency and inference to the parent. Cancellation blocks new calls, drains owned workers and reconciles outstanding writes.

## Replay

Journal each call by execution, logical step, loop index and branch with argument digest before dispatch. A repeated key with new arguments conflicts. Return a committed result by receipt. Reconcile an ambiguous Effect with its owner before any retry. Persist a snapshot only at a consistent host boundary with its journal watermark. On resume verify digest, ABI, principal, current policy, grants and posture. Quarantine incompatible snapshots with a reason and retain a recoverable Task checkpoint. Never silently restart the program.

Test concurrent resumes, expired grants, missing activation, failed snapshot load, cancellation during a write and interruption before and after receipt commit. Compare identical outputs, verified success, latency, model round trips, context bytes, cost and duplicate writes. Retain the simpler path unless the experiment improves a measured workload without weakening correctness.

## Candidate interface and recovery

DRAFT / TARGET under 023 / 005 - experimental. See [architecture and promotion rules](DESIGN-REVIEW-HLD.md) and [records](schemas/drafts/dec12/records.schema.json).

**Interface** - startTaskProgram, getInvocationProgram, controlInvocationProgram

**Records** - ProgramStart, ProgramLimits, ProgramView, ProgramControl

### Interaction and ownership

Work selects a versioned resource and reviews activation IDs. Task version fences start. The host computes the digest, intersects all requested limits with policy and obtains current grants. A program is attached to one existing invocation. Use its canonical status and cancellation semantics.

### Transaction and recovery

Commit invocation identity and durable dispatch intent before worker launch. Store the VM checkpoint and call journal cursor separately. Control uses invocation version. CANCEL fences new calls. RESUME is the only program resume command and requires an unexpired review for the exact snapshot and posture. The generic restore command rejects PROGRAM targets.

### Acceptance case

Race two resumes and interrupt after a tool receipt. One owner advances the cursor, no effect repeats and incompatible snapshots remain available for diagnosis.
