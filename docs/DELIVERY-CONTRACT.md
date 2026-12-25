# Local delivery contract and remaining design decisions

December 12 review. This document connects implementation tasks to existing owners. It supplies acceptance conditions and unresolved decisions. Changes to canonical wire contracts go through the owning packages. [Queue](IMPLEMENTATION-QUEUE.md) is generated. [Master plan](IMPLEMENTATION-MASTER-PLAN.md) defines ordering. [Feature packages](../specs/README.md) retain dependencies and approvals.

## HLD and viability

Run Chat on a local Runtime with a qualified AgentBinding. Work is an explicit transition to a durable Task. A watch stores a Routine and trigger. The Rust daemon owns admission and replay. The native harness owns reasoning. The desktop projects committed state and bounded previews. A provider may support Chat while being ineligible for writes, background execution or verified citations. Derive readiness separately per operation from build, account, transport, environment, policy and live capability evidence. Never infer subscription eligibility or remaining budget from login. A failed probe disables only dependent actions. Preserve drafts and explain the next recovery step.

Local feasibility has three levels. Typed UI and deterministic transforms can be tested without a provider. Native conversation and mediated effects need real route and OS evidence. Unattended work requires an available runtime, allowed credential lifetime and bounded continuation. Where an agent retains unmediated tools, disable strict source-only or unattended claims until effective isolation is proven. Provider refusal or changing terms require a documented fallback or a visible unsupported state.

## Immediate implementation list

These rows supplement existing owner tasks. Each is an open implementation or verification obligation. Merge duplicate work under its owner ID. Attach a test and exact build evidence before closure.

| Key | Owner | Required outcome |
|---|---|---|
| Q01 | 001/014 | Reproduce reordered settlement before first delta, foreign sessions, duplicate commits and late STOP_UNCONFIRMED through daemon, Tauri and reducer. Preserve committed history across reconnect and bound retry fences. |
| Q02 | 005/015 | Keep proposal identity, session, digest and revision through review. Return typed storage failure separately from absence. Reject stale acceptance. Admit planning isolation and commit accepted revision plus steps atomically. Repeat request must replay the same result. |
| Q03 | 005/008 | Verify B-35 Windows execution and Linux admitted workload against a real output. Cancel process tree, reclaim ownership, verify postconditions and reconcile an interrupted external write before retry. |
| Q04 | 002/004/018 | Qualify OpenCode first, Codex App Server and Claude native independently. Test sign-in, controls, streaming, approval, cancellation, session resume and cost boundaries. Resolve factory and composer disagreement without unlocking unqualified routes. |
| Q05 | 013/023 | Resolve A-62, A-77 and B-46 for public LiteSPM service use. Compare pinned tool schemas and host-only install destination, approval and reconciliation support. Keep user-provided MCP operation independent. |
| Q06 | 003/001 | Connect explicit pinned retrieval to send, v39 receipts and Context Used. Validate quote membership and byte boundaries, empty scope, wrong turn, stale revision, permission loss and handoff. Test lexical baseline before semantic expansion. |
| Q07 | 006/011 | Bind approvals to reviewed payload and exact account. Exercise stale approval, conflicting decisions, pending notification delivery, quiet hours, retry lease, revoked grant and failed acknowledgement. |
| Q08 | 009/010/020 | Verify Coworker profile consumption, scoped learning and pause races. Prove one scheduled and one event-driven Task through terminal settlement. Exercise waiting replies, duplicate wakes, no-change suppression, budgets and offline recovery. |
| Q09 | 007/016 | Qualify native RichPresentation publication and fallback. Compare local table transforms to original rows. Reopen and validate editable Office, PDF and data outputs. Retain provenance, preview limits, undo conflicts and safe revision restore. |
| Q10 | 008/012 | Verify browser consent, isolated profiles, live frames, human input ownership, PTY resize, file diffs and redacted authentication handback. Test stale controller and disconnect. |
| Q11 | 017/014 | Separate preview from transactional ingestion. Import 10,000 branched conversations, interrupt and resume, repeat without duplicates, report omissions, search and restore. Keep imported routines disabled. |
| Q12 | 019/011 | Reconcile every outside-OpenAPI route and generated client. Validate event schemas, storage migration, release manifest, packaged readiness and accessibility. Run all adopted release journeys with build-specific artifacts. |
| Q13 | 018/002 | Model shared pool, route cap, observation freshness and Task budget independently. Test concurrent reservations, stale balances and refusal of unauthorized paid fallback. |
| Q14 | 020/003 | Reconcile suggestion evidence, privacy and cooldown. Capture recommendation acceptance as a separate authorized action. Verify revocation across summaries, caches, exported context and derived artifacts. |
| Q15 | 023/005 | Evaluate bounded program composition against ordinary invocations offline. Measure outcome, latency and token use. Quarantine incompatible snapshots, recheck posture and avoid duplicate effects. Promotion depends on scope review. |
| Q16 | 019/016 | Verify responsive and reduced-motion behavior on every screen, long conversations, large workspaces and provider disposal. Record performance against the proposed budgets. |
| Q17 | 010/006 | Verify external event ingress, replay prevention, cursor recovery, provider rate limits and local-only alternatives. A watch without an eligible event host must show unavailable. |
| Q18 | 005/007 | Verify research corpus coverage over unique inspected sources, multilingual evidence, contradiction handling, inaccessible items, incremental export and resume. Distinguish a scan from semantic review. |

## LLD and wire promotion

Use the existing typed frontend command, Tauri handler, authenticated Operator, owning service, storage transaction, event and projection. Look up method and operationId in [canonical OpenAPI](schemas/operator-api.openapi.yaml). The queue preserves inventory paths and distinguishes served operations, implementation targets, exceptions and draft operations. A local target can be satisfied by a proven equivalent only after reconciling the original contract. Never add a duplicate write route for convenience.

| Boundary | Input and authority | Successful state | Failure and recovery |
|---|---|---|---|
| Chat retrieval | Workspace from authentication, selected resource pins, expected selection revision, turn key | Recheck inside turn transaction, append attachments and receipt, enqueue dispatch | Missing selection refuses scoped mode. Stale pins require review. No implicit entire Workspace search. |
| Plan acceptance | Task version, proposal reference, revision, digest, agent session, idempotency key | Match authoritative producer, create immutable plan and steps with event | Conflict refreshes review. Missing dependency leaves plan unchanged. Storage failure offers retry. |
| External action | Resource scope, target account, canonical payload, policy revision, expiry and attempt | Persist intent and grant consumption before dispatch. Settle with verified provider receipt | Changed payload invalidates approval. Lost receipt enters reconciliation. No blind resend. |
| Watch | Trigger revision, slot or authenticated event identity, cursor, pause state and budget | Atomic unique occurrence plus Task link, then independent execution and settlement | Duplicate reuses occurrence. Revoked work stops at admission. Missed slot follows saved policy. |
| Artifact edit | Base revision, selected range, expected digest and format capability | Save new revision and validation evidence. Update preview after commit | Preserve original on conflict, render failure or invalid output. |
| Notification | Recipient, delivery policy, outcome identity and channel binding | Claim one attempt and record acknowledgement separately from approval | Bounded retry and inbox fallback. Delivery never counts as a decision. |

Events use [domain envelopes](schemas/domain-event.schema.json) and [stream frames](schemas/operator-stream.schema.json). Commit durable state and event together. Validate payload against the declared event type. Deduplicate event ID, enforce entity revision, reload gaps and recheck Workspace after switching. Never promote transient text to committed history without the authoritative message. Keep external secrets out of logs and model context. For every new field review nullability, max size, source, redaction, forward compatibility, migration, invalid fixtures and rollback. A draft schema does not change production behavior.

## UI and motion acceptance

Use [screen contracts](V1-UI-SCREEN-CONTRACT.md), [motion tokens](MOTION.md) and [performance budgets](DESKTOP-PERFORMANCE-BUDGETS.md). Show unavailable, loading, empty, ready, stale, denied and retryable failure distinctly. Preserve keyboard and screen-reader access without motion. Use the existing 80ms instant, 120ms fast, 180ms normal and 280ms slow tokens only where appropriate. Avoid animating measured table rows or announcing every stream delta.

| Surface | Action and feedback | Failure test |
|---|---|---|
| Home, Projects, Recents | Open cached selection immediately, restore focus, load scoped data and explain suggestion sources | Switch Workspace during fetch and suppress late results |
| Chat and composer | Retain draft, visible agent, model, attachments and context. Coalesce updates and preserve scroll anchor | Change agent during streaming, disconnect, retry and verify single committed response |
| Work and Workbench | Open inspector with normal panel transition, expose attempt, evidence and control owner | Handback after permission loss keeps agent input disabled |
| Library and editor | Preserve source and selection. Show comparison, validation and latest committed preview | Failed render preserves downloadable original |
| Coworkers and Automations | Show real availability, next check and last outcome. Explain pause scope | Sleeping host shows missed check without invented activity |
| Discover and Connections | Preview exact account, host, package, permissions and rollback | Failed health check never displays Ready |
| Needs You | Focus action heading, expose payload differences, return focus after resolution | Stale card reloads instead of applying changed action |
| Settings and usage | Separate confirmed, estimated and unknown data. Keep policy changes explicit | Expired observation cannot authorize a paid route |

## Scope holds and verification

Keep device-off execution, remote enrollment, multi-device replication, shared team access and inbound ChatGPT or Claude connectors in 021/027. Keep the optional graph compiler, living executable apps and managed intelligence under 024/025/026 review. Local handoff, reversible actions, normal saved views, reviewed Skills, compatible native onboarding and existing local workflows stay in scope. Feature 013 remains held under A-62 while Q05 tracks the active service-only decision. An active review row permits investigation and design. It does not override a package hold.

Before promotion run the queue drift check, package validator, architecture checks, composed router audit, generated types check and the affected Rust, UI, negative, recovery and packaged tests. Include target OS, provider version, account route, build digest, fixture and evidence location. If external behavior remains uncertain record the unsupported capability and a reproducible probe in the owner task. No market implementation was copied for this reconciliation.

**2026-12-25 Owner Directive (Wave 8 V1 Release Superset):** All local-first superset capabilities in ADRs [0027](adr/0027-embedded-loopback-mcp-and-sleep-watch.md)–[0030](adr/0030-unified-cua-browser-control-and-streaming-ui-v2.md) and Wave 8 (`V1-SUP-01`..`V1-SUP-28` in [V1-RELEASE-BACKLOG.md](V1-RELEASE-BACKLOG.md)) are part of **V1 Release Scope**, additive to `Q01`–`Q18` and subject to the same wire-promotion, schema, negative/recovery, and `E2E-19`..`E2E-22` qualification rules above.
