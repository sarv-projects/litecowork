# Trust, Authorization, Approvals and Secrets

## Principles

- least privilege
- explicit resource scope
- short-lived authority for risky actions
- user-visible approval for consequential escalation
- channel assurance matters
- package discovery is not trust
- credentials are not replicated as ordinary artifacts

## Core records

```text
Principal {
  principal_id
  kind: USER | SERVICE | RUNTIME | AGENT | CHANNEL_IDENTITY
  display_name
}

PolicyDecision {
  decision_id
  principal
  action
  resource
  decision: ALLOW | DENY | REQUIRE_APPROVAL
  reason_code
  policy_version
  evaluated_at
}

SecretRef {
  secret_ref
  provider
  placement: LOCAL_ONLY | CLOUD_AVAILABLE | RUNTIME_BOUND | EXTERNAL_AGENT_OWNED
  metadata
}

SecretLease {
  secret_lease_id
  secret_ref
  task_id
  attempt_id?
  capability_ref?
  runtime_id
  allowed_usage
  status: ACTIVE | REVOKED | EXPIRED
  issued_at
  expires_at
}
```

## TrustService

```text
interface TrustService {
  authorize(AuthorizationRequest) -> PolicyDecision
  request_approval(ApprovalRequest) -> Approval
  resolve_approval(ResolveApprovalRequest) -> Approval
  create_capability_grant(GrantRequest) -> CapabilityGrant
  revoke_grant(CapabilityGrantId) -> Ack
  lease_secret(SecretLeaseRequest) -> SecretLease
  revoke_secret_lease(SecretLeaseId) -> Ack
  audit(AuditRecord) -> Ack
}
```

`GrantRequest.scope` is one of `CONVERSATION {conversation_id}`, `TASK_PLANNING
{task_id}`, or `ATTEMPT_EXECUTION {task_id, attempt_id}`. Scope identifiers must match
the AgentSession's parent Conversation/Task/Attempt and Workspace; a Conversation-scoped
AgentSession additionally binds one exact `conversation_turn_id`. Conversation- and planning-scoped grants
are read-only, contain no SecretRefs, and expire; an Attempt grant is pinned to the
admitted Attempt and cannot outlive its execution authority. Scope may be narrowed for an
Invocation but never widened.

## Authorization order

1. validate authenticated principal/runtime/channel identity.
2. validate the Conversation/Task/Attempt scope matches the authenticated AgentSession's
   parent scope; validate the current ConversationTurn or live Task/Attempt lease as
   required.
3. validate capability grant exists and is active.
4. validate requested operation is allowed.
5. validate resource scope.
6. validate secret placement/runtime constraints.
7. apply workspace policy.
8. validate effect class, idempotency/reconciliation support, and required approval.
9. if escalation is required, produce an approval request bound to exact action/target.
10. record the decision and issue only the minimum short-lived grant/lease.

Default is DENY when a required fact is unknown.

### V1 Release Superset Policy & Memory Trust Amendments (ACCEPTED — V1 Release Scope, Owner-Adopted 2026-12-25)

The following hardening rules extend the V1 authorization order for the V1 Release Superset without weakening any V1 baseline invariant:

- **Strict Rule Precedence & `all()`-Target `ALLOW`**: Policy evaluation enforces deterministic precedence `DENY (3) > PROMPT (2) > ALLOW (1)`. For multi-target actions (e.g., batch file edits, multi-path copy/move, or composite workspace mutations), an `ALLOW` rule matches **only** when `resource_matches` is non-empty and `all(resource_matches)` holds, preventing target smuggling where one permitted path rides alongside a sensitive path. `DENY` and `PROMPT` rules fire on `any(resource_matches)`.
- **Policy Control-Plane Hard Denies**: Operations that mutate permission rules or profiles (`permission.rule.create`, `permission.profile.modify`, or any action tagged `policy_control_plane`) are hard-denied against autonomous agent execution and auto-reviewers; only direct owner-authenticated UI/CLI sessions may modify policy state.
- **Explicit Auto-Review Allowlist**: Automated/low-friction review modes may auto-approve only an explicit allowlist of bounded operational verbs (`filesystem.write`, `terminal.execute`, `browser.interact`, `connector.write`, `mcp.tool.write`, `git.local_write`, `git.integrate`); actions tagged destructive, credential-access, external-send, git-hook, or arbitrary script execution always escalate to `PROMPT`.
- **7-Tier `source_trust` Memory Precedence**: Memory entries carry an explicit 7-tier `source_trust` rank (from `user_confirmed` down to `legacy_unverified`). Lower-trust observations cannot silently overwrite or supersede higher-trust facts; conflicting updates enqueue a `memory_change_review` reconciliation item for owner confirmation.
- **Zero-Ambient Workflow Node Scoping**: Workflow agent nodes receive zero ambient skills, MCP tools, or extra filesystem roots; every capability available to a node must be explicitly declared on that node's accepted step contract.

### Bounded Task file-write authority (Feature 005 revision 1.1 target)

`FileWriteScopeRequest` is untrusted request data composed by Task Runtime after bounded
post-quiescence candidate capture: Attempt/Step selectors, WorkspaceRoot ID, normalized
root-relative path, base digest, requested byte bound and exact pinned candidate ResourceRef.
It contains no Task/plan
revision, CapabilityGrant, Approval, Trust decision, Environment attestation, provider
handle, lease or fence and cannot create authority by itself. Trust/Storage derives Task
and plan identity from the already admitted Attempt, then checks the current accepted
PlanRevision, active Attempt/session/current Runtime incarnation/live lease, exact Step
requirement, active WorkspaceRoot and exact locally managed immutable candidate revision
whose `Resource.provenance.created_by_attempt` matches the live Attempt.
Trust then issues the durable, expiring Attempt-bound `CapabilityGrant`
through its internal `issue_attempt_file_write_grant` contract; this is not the owner-facing
`POST /v1/capability-grants` route. The grant binds one accepted Step requirement,
root/path/base digest, exact candidate ResourceRevision/digest/size, operation, plan-action
digest and expiry no later than the live lease. It cannot authorize another path, base, content revision, operation,
Attempt, or shell command. Its operation identity is the first-party `CORE_BUILTIN` CapabilityRef
`workspace.file.replace`, not a LiteSPM package or MCP Skill.

Issuing this narrow proposal grant commits the existing grant-created event, aggregate
snapshot, Trust audit record and idempotency receipt in its own transaction. Exact retry
replays that receipt before checking mutable lease/resource state; changed request content
conflicts. It does not consume ApprovalUse. The public generic read-grant contract remains
limited to package/MCP identities and `workspace.resource.read`.

Issuing this narrow proposal grant does not approve or dispatch a file mutation. The owner
separately approves the exact Effect target/content digest. Trust rechecks the persisted
grant and exact Approval at the atomic mediated Invocation dispatch boundary, together
with the current live lease fence; dispatch consumes the ApprovalUse. Missing, stale,
expired or revoked authority fails closed. Direct native agent tools remain outside
LiteCowork Trust unless they cross a qualified mediated boundary. This owner-directed
contract is IN_REVIEW and does not claim that the route, activation, dispatcher or
end-to-end Task journey is served.

## Coworker interaction defaults

The pinned CoworkerRevision may provide narrow interaction defaults for read-only work,
draft creation, external mutation, destructive action, and financial commitment.
`STANDARD_TRUST_POLICY` leaves ordinary evaluation unchanged;
`REQUIRE_OWNER_APPROVAL` adds an exact-action Approval requirement;
`HANDOFF_TO_OWNER` stops before the operation and requires takeover. These defaults may
add friction only. They cannot turn a DENY into ALLOW, satisfy an Approval, create a
CapabilityGrant/SecretLease, widen a scope, or weaken provider/Workspace policy. A missing
Coworker preference uses the platform's ordinary Trust policy, not an allow decision.

ActionBatch members are evaluated independently under these same rules. A grouped
transport cannot combine or reuse ApprovalUses across Effects.

## Delegated-worker authority

A DelegationProfile is a restriction on eligible work, not authority. When a child Attempt
is admitted, TrustService independently evaluates each required capability and issues new
grants scoped to that exact Task/Attempt, Runtime, Environment, operation, and expiry.
Parent Attempt grants, Approval decisions, ApprovalUses, SecretLeases, and native harness
credentials never flow to a child. A child may use only the grant references in its
TaskPacket, and those references resolve only to its own active scopes.

If a required child grant needs escalation, Approval binds to the exact child Attempt and
requested action; approving the parent or profile cannot approve it. Revoking the parent
does not silently cancel an independently authorized child, but Task cancellation,
Workspace archive, profile disable policy, or explicit Trust revocation applies through
the owning service and fences new child admission. Direct native agent effects remain
outside Core receipts unless the provider enforces an equivalent contract.

For deadline-sensitive work, authorization and required approvals may be checked during
preflight. Preflight does not pre-authorize a future target/action whose digest is not yet
known. A consequential action still requires the exact effect-bound decision at execution.

## Approval model

Approval request includes:

```text
ApprovalRequest {
  task_id
  attempt_id?
  requested_action
  target_ref
  scope_digest
  action_digest
  reason
  risk
  required_assurance
  expires_at?
  preview_ref?
}
```

Approval persists target_ref, scope_digest, and action_digest. The action digest binds the
exact operation, target revision, requested scope, Task, and Attempt when present.
Material changes require new approval. `ApprovalUse.request_digest` is the canonical
digest of the actual operation request retained for audit and deduplication. During
consumption, TrustService recomputes the approved action binding from that request and
requires it to equal `Approval.action_digest`; matching only a request ID or a similar
summary is insufficient.

Approval is a one-time authorization decision, not a reusable capability grant. An
approval for capability escalation is consumed by the transaction that creates the
scoped CapabilityGrant, so its `ApprovalUse` names that grant. An approval for a
consequential operation is consumed by the transaction that admits its Effect, so its
`ApprovalUse` names that Effect. These are distinct authorization uses and never share
one approval record. Approval resolution alone does not consume it.

The internal `consume_approval(approval_id, request_digest, target, transaction)` port
validates the approved action binding and atomically appends `ApprovalUse` with its
single target. The enclosing application command creates the target and use in one
authoritative transaction and emits the corresponding domain events together.
Consumption also rechecks the owning Task is active in that transaction. After
`CANCEL_REQUESTED` commits, a previously approved but unused Approval remains immutable
audit state but can no longer authorize a grant or Effect. The cancellation consumer may
move a still-PENDING Approval to `CANCELLED` through TrustService; it cannot rewrite an
already resolved decision.

Consumption is represented by immutable `ApprovalUse`, committed in the same authoritative
transaction as the approved Effect admission or CapabilityGrant issuance. Exactly one
target (`effect_id` or `capability_grant_id`) is recorded; a unique constraint on
`approval_id` permits at most one use. Duplicate delivery of the same command returns its
deduplicated prior result, while any second use is rejected as
`APPROVAL_ALREADY_CONSUMED`. Approval resolution alone does not consume it.

## Channel assurance

```text
AssuranceLevel =
  VIEW_ONLY
  STEER_SAFE
  APPROVE_SAFE
  APPROVE_SENSITIVE
  LOCAL_STRONG
```

A weak email identity may start low-risk Tasks and receive results but may not approve credential disclosure, destructive operations or external publication.

Channel `RESPOND` requires an active, authenticated ChannelBinding with at least
`STEER_SAFE` assurance and the owner-granted `RESPOND` action. It can submit only the
bounded non-sensitive answer to one exact pending FORM UserRequest. It conveys no approval,
Effect, capability-grant, or SecretLease authority. Channel sender identity must resolve to
the Workspace owner Principal in v1; group/member delegation is not inferred from a
provider account or thread.

## Package/capability trust

Track:
- source provenance
- publisher identity
- version/digest
- signature if available
- declared permissions
- compatibility
- last package verification
- runtime health

Registry presence is not trust.

## Threat model requirements

Architecture must defend against:
- malicious MCP server
- malicious Skill/plugin instructions
- prompt injection from external content
- compromised worker agent
- compromised runtime
- stolen device key
- replayed pairing/approval request
- stale fencing token
- artifact poisoning/tampering
- spoofed messaging sender
- excessive privilege retained after Task completion

Mitigations are expanded in `SECURITY.md`.

## Secret lifecycle

SecretRef identifies an object in an implementation-owned SecretStore. Its `provider_ref`
is a stable opaque, non-secret lookup key that cannot grant access by itself; raw
provider-native handles stay inside the SecretStore adapter. A SecretRef may include
non-sensitive display/provider metadata, but never secret bytes or a filesystem path.
Placement values mean:

- `LOCAL_ONLY`: only the bound local Runtime may lease it.
- `CLOUD_AVAILABLE`: cloud use is allowed by the user/workspace policy, but still
  requires a Task/Attempt-scoped lease.
- `RUNTIME_BOUND`: only one explicitly identified Runtime may lease it.
- `EXTERNAL_AGENT_OWNED`: LiteCowork cannot copy or lease the credential; availability
  depends on the agent's own authenticated session.

A SecretLease binds one secret, Task, optional Attempt, optional Capability, Runtime,
allowed use, and expiry. Secret bytes are released only to the authorized provider
boundary and are redacted from logs, event payloads, agent-visible refs, and crash
reports. Revocation blocks new use immediately and terminates/revokes provider handles
where supported. A lease cannot be renewed after its Task/Attempt authority is revoked.
The Agent receives no SecretRef store locator or secret bytes; a host/provider receives a
short-lived lease through the narrowly scoped SecretStore delivery port. AgentBinding
configuration contains declarative non-secret options only, and native agent credentials
remain owned by that agent when `EXTERNAL_AGENT_OWNED` is selected.

Ordinary `UserRequest` responses are non-secret Workspace input and may be replicated
under the Workspace policy; they are never a credential-entry channel. Agent `user.ask`
and MCP form elicitation must not solicit passwords, API keys, recovery codes, tokens, or
other credentials. Credential setup uses the owning Connection/provider authentication
flow or an explicitly supported out-of-band URL handoff. MCP form elicitation is treated
as non-sensitive input; suspicious credential-like schema fields are rejected as a
defense-in-depth check, not assumed to make arbitrary prose safe. An MCP URL-mode request
keeps its potentially state-bearing URL encrypted in the source Runtime's private
provider binding. The Operator receives it only after an authenticated explicit action,
with no-store handling; LiteCowork does not log, replicate, or back it up. Credentials
entered at the provider's HTTPS origin do not pass through a UserRequest response or
LiteCowork's ordinary API request body.

## Policy decisions and audit

PolicyDecision is immutable and records the policy version and reason code. AuditService
stores sensitive decisions and outcomes as append-only AuditRecords. Audit records may
reference a request digest and ResourceRef, but do not contain prompts, raw request
bodies, secrets, or unredacted provider output. Administrative retention does not erase
records needed to explain an active or disputed Effect.

An agent can request an operation, but it cannot grant itself permission, resolve an
Approval, change channel assurance, or mint a SecretLease. UserRequest answers are
ordinary user input and are never interpreted as Approval without this explicit Trust
transition. Only the authenticated
operator or a narrowly authorized service may exercise those transitions.

## Consumer-friendly Coworker connection and autonomy policy target

The default Add Connection UX skips per-operation permission switches; provider OAuth scopes and Core Trust enforce reality. An assignment to a Coworker only restricts eligibility, never creates a Grant, ApprovalUse, SecretLease or native-harness permission. Routine preauthorization may avoid repetitive prompts only within explicit bounded recipients/resources/operations and exact authenticated origin; a new consequential action, changed target, provider policy, expired grant, stale approval or weakly authenticated channel must ask or block. Source documents, MCP tool descriptions, Skills and generated code never self-authorize monitoring, memory-sharing, tool use or delegation. Core must explicitly label operations it cannot mediate/enforce. Removing access fences future calls and safe resume; previously dispatched Effects reconcile before any repeated attempt.


## Plain-language standing rules

Advanced users may create reusable plain-language rules for a Coworker/responsibility, but they compile only into bounded existing policy dimensions; they are never free-form authorization executable by the model. The consumer vocabulary may offer **Allow within this approved routine**, **Ask before acting**, **Hand off to me**, and **Not allowed**. A rule is bound to exact principal/account/resource/action classes and cannot override hard Workspace/admin/provider restrictions.

Routine Test runs use the same rules and approvals as normal execution. A changed recipient, destination, account, capability digest, source scope, or consequential action invalidates stale standing approval. User-friendly rules reduce repeated prompts; they do not weaken the atomic grant/lease/Effect boundary.


## Connector, workflow backend, and learning authority refinements

Connector authentication proves an external account relationship; it does not authorize
every action the account could perform. OAuth scopes are provider ceilings, Coworker
assignment is an eligibility ceiling, CapabilityGrant is LiteCowork authority, ApprovalUse
is a decision where applicable, and SecretLease is the credential-use boundary.

An external workflow backend is treated like any other consequential capability. Starting
a production workflow can have multiple external Effects; a successful start receipt does
not prove desired completion. Cancellation is a request, never assumed rollback.
Unknown/partial outcome blocks unsafe retry until reconciliation or owner decision.

Learning has no permission authority. A memory, instruction patch, SkillProposal, Routine
proposal, external document, email, webpage, MCP description or worker result cannot mint a
Grant, change an Approval, widen Connection scope, enable an Automation or alter channel
assurance. Only normal authenticated/versioned owners may make those transitions.

Automatic learning is allowed only for the narrow private-memory path in
[Learning](LEARNING.md). Instructions, Skills, Routines and Automations require review.

## V1 detailed design integration — 2026-10-12

CHROME-BROWSER-LLD.md clarifies consent, high-trust attach to signed-in Chrome, user/agent exclusive control epochs, site/origin grants, no cookie extraction and ambiguous external submits. Input control, observation permission and actual website action authority are three distinct checks. Browser page/model output cannot grant new scopes. Native harness parity does not excuse bypassing LiteCowork-mediated Effect/Grant policy.


## Non-normative plugin-sandbox reference - 2026-10-31

The [Desktop Reference Implementation Audit](DESKTOP-REFERENCE-IMPLEMENTATION-AUDIT.md) identifies ZCode's Main-owned guest sandbox, application-scoped partition, strict origin/owner binding, restrictive CSP and MessagePort bridge as relevant implementation patterns for interactive content. They are not a replacement for TrustService, Grant/Approval, Environment isolation or Effect mediation. A browser partition or renderer prompt alone is not an OS sandbox or authorization proof; existing TRUST and INTERACTIVE-ARTIFACT-RUNTIME owner semantics remain unchanged.

## Computer observation, disclosure and input revision - 2026-11-12

Feature 008's [Computer LLD](COMPUTER-OBSERVATION-AND-CONTROL-LLD.md) separates permission to preview a selected screen/window locally, disclose selected observations to an agent/provider, and inject input. None follows from selecting a tab, starting chat, approving a package or enabling an Automation. Revoke fences future capture/disclosure/input as appropriate and invalidates buffered frames. Takeover intent blocks new agent input immediately; completion requires provider-confirmed fencing and reconciliation of dispatched effects. Unknown is not manual ownership or a stopped process. Native tools outside this mediated provider retain only their reported/observed provenance.


## Four-dimension assurance, approval correlation & deadline amendment - 2026-11-29 (TARGET / PROPOSED; B-47)

Extends this owner per [`EXTRAPOLATED-PLATFORM-ARCHITECTURE-2026-11.md`](EXTRAPOLATED-PLATFORM-ARCHITECTURE-2026-11.md) (`DEC-05`, `DEC-08`, `CA-001`/`002`/`009`/`014`/`019`); target design only, gated behind Wave W0 closure:

- **Four-Dimension Assurance & Three Execution Profiles (`DEC-05`):** Track `Observability`, `Mediation`, `Containment`, and `Verification` independently (never collapse into one label) across three explicit profiles: `Native` (harness normal policy), `Managed` (LiteCowork mediates its own capabilities and observes supported events), and `Contained` (qualified OS/environment isolation restricts bypass routes).
- **Scoped `ApprovalCorrelation` (`CA-002`):** Bind every pending approval to `(approval_id, agent_session_id, native_request_id, native_tool_call_id?, runtime_incarnation_id, attempt_generation?, intent_digest)`. Never resolve approvals globally by native tool-call ID.
- **Decoupled Delivery vs. Decision Lifecycles & 5 Deadlines (`CA-001`, `CA-019`):** Persist `ApprovalDecisionState` (`Pending`, `Allowed`, `Denied`, `Expired`, `Cancelled`) independently of `ApprovalDeliveryState` (`PendingDelivery`, `Delivered`, `DeliveryFailed`, `AwaitingReconnect`) so synchronous callback throws or client disconnects cannot leak or corrupt pending approvals. Separate **5 independent deadlines**: `Client request`, `Observer wait`, `Approval decision`, `Invocation execution`, and `Task contract` (a single observer timeout must never cancel a multi-device approval).
- **Exact Settlement & `CancellationOutcome` (`CA-009`, `CA-014`):** Approval transitions require exact affected-row (`== 1`) CAS + atomic receipt/event commit across SQLite and future distributed stores. Cancellation reports explicit `CancellationOutcome` (`NotDispatched`, `Quiescent`, `CancellationRequested`, `StillExecuting`, `ExternalOutcomeUnknown`), never claiming success on transport abort alone.


## December 12 review — proposed checks

On fork, resume, program restore or provider change, compare effective enforcement evidence and current policy to the reviewed scope. Revalidate every grant and disclosure. Block sensitive actions on unknown enforcement. Invalidate pending approval after material changes. A reference to a past grant carries no reusable authority.

See [Recovery, activation and handoff](PORTABLE-EXECUTION-CHECKPOINT-LLD.md).

## Personal work review (2026-12-12)

Bind decisions to the exact reviewed payload and recheck before dispatch. Reconcile unknown outcomes before retries. Notification delivery never grants authority. See [workload coverage](PERSONAL-WORK.md) and [implementation and acceptance](PERSONAL-WORK-LLD.md). Proposed changes retain existing release scope.

## Deterministic Shell AST Policy, Egress Proxy & Autonomy Dial (2026-12-18 — P1 TARGET)

All trust upgrades below are 100% BYOA-compatible and enforced inside `litecoworkd` (`trust.rs` + `crates/windows-local-security`):

- **Zero-LLM Recursive Shell AST Unwrapper:** Recursively parses and unwraps shell wrappers (`sudo`, `env`, `xargs`, `sh -c`, `eval`, depth limit 12) with multi-target asymmetry checks and 40+ deferred-execution file detections before policy evaluation.
- **Canonical Approval Arming Delay & Anti-Self-Approval:** Enforce a **400 ms** minimum arming delay on standard approvals and **1,500 ms** on `HardBoundary` escalations (preventing accidental click-through / keystroke hijack). Verify **PID-lineage anti-self-approval** so no agent child process can trigger or approve its own prompt.
- **Zero-Untrusted-Content Auto-Approve:** Maintain a monotonic taint ledger per turn; once untrusted web/file/tool output enters context, disable automatic soft-default approval for consequential actions (`Tier-2` classifier receives user-only context).
- **Below-Browser Egress Proxy:** Enforce `--proxy-bypass-list=<-loopback>` with single-lookup **DNS pinning** to defeat DNS rebinding and localhost SSRF.
- **Zero-Echo Brokered Secrets (`secret_exec`):** Never expose a `secrets get` tool; inject credentials exclusively at execution time via `0600` auto-cleaned temp files or scrubbed ephemeral env vars with an explicit env-override blocklist (`LD_PRELOAD`, `NODE_OPTIONS`, `PYTHONPATH`, etc.).
- **4-Level Autonomy Dial & Policy Precedence Invariant:** Explicit operator control over canonical enum `observe` (*Observe*) → `supervised` (*Approve Consequential*) → `managed_auto_safe` (*Managed Auto-Safe*) → `bounded_autopilot` (*Bounded Overnight Autopilot*). Mandatory evaluation precedence across every subsystem (`trust.rs`, `Autopilot`, `Tier-2 Classifier`, workers): **Hard Denies > `HardBoundary` / Untrusted-Content Taint (NEVER auto-approved under ANY Autonomy Dial level or Autopilot timer) > Autonomy Dial ceiling & worker `allow_once` ceiling > Optional Tier-2 Classifier (`SoftDefault` only, zero untrusted context) > Human Approval Card**.
- **Windows-Safe Worktrees & Checkpoints:** Unlink NTFS junctions before `git worktree remove --force`; set `GIT_OPTIONAL_LOCKS=0 -c core.fsmonitor=false LC_ALL=C` on background probes; snapshot per-turn worktrees into hidden `refs/litecowork/checkpoints/<task_id>/<seq>` using a copied temp `GIT_INDEX_FILE`.
- **Windows Privacy Curtain:** Support `WDA_EXCLUDEFROMCAPTURE` on sensitive windows and overlays when Privacy Mode is enabled.
