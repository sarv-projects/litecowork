# December design review - architecture and contracts

See the [local implementation queue](IMPLEMENTATION-QUEUE.md) and [delivery checks](DELIVERY-CONTRACT.md) for outstanding work and separate holds.

DRAFT / TARGET. Local desktop only. This review extends the [engineering crosswalk](UPGRADE-CROSSWALK-2026-12.md). The [architecture](../ARCHITECTURE.md), owning feature packages and [Operator contract](schemas/operator-api.openapi.yaml) remain authoritative. These candidate interfaces have no production registration, route inventory entries or generated clients.

## Architecture

The desktop requests projections over authenticated local IPC. The Operator resolves the principal, Workspace and owning resource. Domain services own authorization, transactions and durable state. Workers receive a scoped operation after commit. Verified receipts and domain events update projections. Recovery reads the durable owner before resuming work. The client may discard and rebuild every view.

| Boundary | Source of truth | Failure containment |
|---|---|---|
| Home and Usage | Existing Suggestion and binding records | Stale projections cannot grant permission or spend |
| Work and research | Task, Invocation, Effect and Evidence | A failed worker cannot certify completion |
| Imports and Library | Private staging, Workspace and immutable Artifact versions | Publication is atomic and independent of preview |
| Recovery | Runtime incarnation, current grants and ownership generation | Superseded workers cannot commit |
| Desktop measurement | Test fixtures and local evidence | No runtime dependency or production API |

## Candidate contracts

[Operator draft](schemas/drafts/dec12/operator.openapi.yaml) references [JSON Schema definitions](schemas/drafts/dec12/records.schema.json) directly. The root tagged envelope is for offline fixtures only. Each HTTP body is the referenced payload. [Run the checks](schemas/drafts/dec12/verify.py) from the repository root with Python, PyYAML and jsonschema using `python -B docs/schemas/drafts/dec12/verify.py`. The checks exercise reference resolution, collisions, headers, closed objects, variants and selected cross-field rules. They do not simulate storage or providers.

For every command, authenticate and resolve scope before looking up a replay. Bind the canonical request identity to principal, Workspace, operation, resource and body digest including the original precondition. Return the recorded receipt on an identical authorized replay even after the version advances. Reject changed input under the same key. For a fresh request recheck version inside the transaction, serialize competing admissions and write the receipt with the durable change. Never expose raw credentials or native handles. Treat 202 as durable acceptance only. After a timeout use the same key or read the owner. Avoid automatic redispatch of ambiguous effects.

Use existing ApiError codes and correlation IDs. Malformed input requires correction. Authentication failure requires reauthentication. Denial stops execution. Missing scoped resources clear stale selections. Conflict reloads current state and requires review of changed intent. Dependency failure preserves input and allows safe retry. Keep error details free of private content.

## Promotion and rollback

1. Reconcile each candidate with the owning SPEC, DATA-MODEL, TASKS, WIRING, UI action ledger and existing APIs. Retain canonical suggestion decisions, quota observations, invocation statuses and format capability negotiation.
2. Before promotion allocate storage versions and event names through existing owner review. Define keys, retention, deletion, backup classification, replay and projections. Migrate additively. Backfill only from evidenced records. Unknowns stay unknown.
3. Validate machine contracts, negative cases, concurrent writes and crash recovery. Wire one read path before enabling writes. Rebuild the route inventory and generated types only with the corresponding production change.
4. Disable new admissions on rollback. Drain or reconcile in-flight work, retain receipts and quarantine incompatible data. Qualify separately per packaged build, OS, adapter and auth route.

## Review queue

- [ ] [003 / 009 / 011 / 020 - PI01-PI16](PERSONAL-INTELLIGENCE-LLD.md) - getSuggestionRank.
- [ ] [023 / 005 - experimental](PROGRAMMABLE-CAPABILITY-EXECUTION-LLD.md) - startTaskProgram, getInvocationProgram, controlInvocationProgram.
- [ ] [005 / 007 - R01-R20](RESEARCH-CORPUS-LLD.md) - createResearchCorpus, getResearchCoverage.
- [ ] [018 / 002 - U01-U18](USAGE-ENTITLEMENT-GRAPH-LLD.md) - getBindingEntitlement.
- [ ] [017 / 014 - P01-P14](WORKSPACE-MIGRATION-LLD.md) - createImportPreview, getImportProgress, controlImport.
- [ ] [007 - AR01-AR14](PROFESSIONAL-ARTIFACT-FORMATS-LLD.md) - getArtifactValidation.
- [ ] [001 / 005 / 015 / 019 - local recovery](PORTABLE-EXECUTION-CHECKPOINT-LLD.md) - getCheckpointReview, restoreCheckpoint.
- [ ] [011 / 019 - desktop evidence](DESKTOP-PERFORMANCE-BUDGETS.md) - Offline only.

## Integration review

[Storage, events, service signatures, IPC and UI fixtures](schemas/drafts/dec12/README.md) extend these proposed operations.

## Personal work review (2026-12-12)

Local Ask, Work and recurring watches share the existing owners. Device-off execution and inbound ChatGPT or Claude connectors remain deferred to 021/027. See [workload coverage](PERSONAL-WORK.md) and [implementation and acceptance](PERSONAL-WORK-LLD.md). Proposed changes retain existing release scope.
