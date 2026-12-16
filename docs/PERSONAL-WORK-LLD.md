# Personal work execution and verification

Proposed implementation delta to [personal work](PERSONAL-WORK.md). Reuse existing Operator routes, Task state machine, Trust decisions, EffectHost, notification outbox and event envelopes. Names below describe logical operations. They do not allocate endpoints, enum values or migrations.

## Admission and continuity

1. Chat or Home opens a reviewable objective. Resolve Workspace, owner, Coworker revision, source selection, data placement, budget, stop criteria and destination. A one-off operation creates one Task. Repetition uses a Routine revision plus Automation. A Goal groups progress and evidence. Recommendations alone have no execution authority.
2. For a schedule store timezone, local time, DST choice, overlap, missed-run policy and next cursor. For events authenticate delivery against the selected Connection, check freshness and subscription, bound payload and deduplicate provider event IDs. Never treat incoming mail or webhook text as user authorization. Without a reachable authorized host, show unavailable or last known check. Test 50 enabled routines per Coworker as a capacity target. Make any limit an explicit policy and show remaining capacity. Ten minutes for teaching is a proposed recording ceiling.
3. Atomically claim a unique occurrence by Automation revision and slot or external event identity. Recheck active Workspace, profile, grants, budget and pause status. Materialize one READY Task and outbox record. Distinguish committed admission from execution. Permission changes invalidate pending execution. Plan, admit isolation, acquire a bounded execution lease, start Attempt and pin the adapter. Parallel workers receive disjoint resources and explicit sub-budgets. Serialize conflicting writes.
4. A wait persists a continuation keyed to Task, expected version, condition, source, correlation, deadline, retry budget, lease generation and checkpoint reference. Release compute. On matching reply, timer, approval or recovery, compare-and-swap the pending continuation once, re-read current state and resume only remaining steps. Late replies after cancellation do nothing. For missed events backfill from provider cursor where supported. Otherwise surface a gap. Expire waits, cap repeated failures and ask for help. No busy polling by the model.
5. Record intended effects before dispatch. Reconcile uncertain outcomes against provider receipts before retry. Block ambiguous non-idempotent operations. Verify actual postconditions with an independent read. Save partial artifacts with outstanding steps. Settle occurrence from terminal Task evidence, then update goals, usage and notification history. Recover after crash by replaying durable state, never by resending the original prompt blindly.

## Commands, storage and projections

| Existing owner | Logical input and concurrency | Persist and project |
|---|---|---|
| Goal and Coworker | Expected revision, edited fields, active policy and owner | Immutable profile revision, goal evidence and current availability |
| Automation | Routine revision, trigger specification, request key, expected version | Definition, unique occurrence, cursor and Task link. Test run cannot enable recurrence. |
| Task | Turn reference, selected source pins, admission receipt, stop rule | Attempt, checkpoint and wait condition. Emit waiting reason and next eligible wake without message bodies. |
| Approval | Approval identity, expected version, decision, payload digest, request key | Decision and audit record. Refresh on stale version. Decision alone performs no external write. |
| Effect | Attempt, grant reference, canonical target, exact payload digest and logical effect key | Started, provider receipt, reconciliation outcome and verification evidence |
| Notification | Outcome identity, recipient, approved channel, policy revision and dedupe key | Pending, leased delivery attempt, provider acknowledgement or bounded retry and dead-letter review |
| Demonstration | Session identity, capture scope, monotonic action sequence and redaction policy | Reviewed semantic trace, isolated test evidence and versioned Skill proposal |

Before promotion compare each field with canonical schemas. Add missing wait, delivery lease and version fields through additive migrations with preflight, backfill, downgrade plan and owner review. Enforce tenant-scoped unique keys. Keep credentials in host vaults. Store opaque references to private artifacts with retention and deletion rules. Apply status and outbox changes in one transaction. Consumers deduplicate event IDs and reload on revision gaps. Constrain delivery transition payloads to canonical states. Regenerate OpenAPI, Tauri types, event schemas, route inventory and feature wiring together. Reject reused keys with changed input. Retry transient failures with bounded jitter. Permanent denial requires user intervention.

## Trust and notifications

Default to manual confirmation for sending, publishing, spending, sharing private data, deleting, pushing changes and consequential external writes. A trusted host constructs a canonical payload including normalized account, target, parameters, attachments and digests, total, currency, policy version and expiry. Show exact recipient, body, files, diff or cart inside the authenticated desktop. Hide secret values and use masked account references. Bind approval to those bytes, principal, Workspace, action and destination. Compare again immediately before dispatch. Any change invalidates the decision.

Deny wins. Allow once is consumed atomically for one logical effect. Always allow applies only to eligible low-risk operations with explicit resource scope, expiry, budget and revocation. Never use an agent-written approval or grant blanket shell access. Keep credential injection, policy evaluation and final dispatch outside model control. Send minimal notifications with authenticated deep links, never approval tokens. Respect quiet hours, urgency and per-channel opt-in. Retry delivery independently of execution. Desktop inbox remains authoritative. Phone, SMS and wearable review are future authenticated surfaces. Offline or dismissed alerts never imply consent.

## Workbench, teaching and new tools

Use an authorized API first. Otherwise select an isolated managed browser, explicitly authorized user session or headless test profile. Bind filesystem, terminal and browser to the admitted Environment. Display origin, active controller and recording state. On takeover invalidate agent input generation and drain pending commands before granting user control. Suspend capture and sensitive frames during login, 2FA, CAPTCHA and payment. Resume only on explicit handback after origin and state validation. Disconnect freezes input. Stop cancels outstanding operations and reconciles effects. A local machine that sleeps cannot supply these capabilities. Future remote hosts need distinct enrollment, storage, authorization, heartbeat, lease fencing and checkpoint transfer. Never assume remote access to local files.

Teach starts from an explicit browser scope with a visible timer, pause, discard and finish. Mask sensitive fields before storage. Convert actions to semantic selectors, variables, allowed sources, validation, failure branches and output schema. Review the diff, test with synthetic inputs and writes disabled, then publish a versioned SKILL.md through the owning package flow. Resolve slash command collisions by qualified name. Another Coworker must reauthorize dependencies. A successful Task can seed the same proposal without recording.

For missing utilities, search approved packages first. If necessary generate code in a disposable workspace with no production credentials, pinned dependencies, time and memory limits and restricted network. Require tests, provenance, permission manifest, digest and review before activation. Never let generated code approve itself. Quarantine failed builds and roll back incompatible versions. Keep one-off tools separate from published packages.

## Release tests in order

- [ ] 009/010 race a pinned Coworker pause against schedule, manual and test admission and restart. Check committed order, cursor, blocked reason and absence of unauthorized Tasks.
- [ ] 005/015 interrupt after provider success before receipt. Recover exactly one external result. Duplicate wake and stale worker must not execute twice.
- [ ] 006/011 mutate recipient, amount, attachment or policy after approval. Verify refusal. Drop desktop delivery, recover inbox and retry without duplicating the action.
- [ ] 008/012 attempt simultaneous human and agent input, disconnect during authentication and verify no private frames enter logs or learning.
- [ ] 013/020/023 record, redact, discard, replay and import. Test changed selectors, missing dependencies, malicious page instructions and revoked grants.
- [ ] 003/007/016 validate citations, arithmetic, editable outputs, accessible fallback and stale artifact refresh under two separately qualified agents.
- [ ] 018/019 test offline schedules, DST changes, 50 routines, bounded usage, cancellation and packaged recovery. Record timings, versions, evidence, failures and supported operating systems.
- [ ] Deferred 021/027 power down the original device, revoke the remote host and prove no second worker performs the same effect. External connector remains out of V1.
