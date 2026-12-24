# Agent Fabric LLD

## Purpose

Agent Fabric normalizes external agents without taking ownership of their internal
reasoning, provider configuration, model choice, prompts, native commands, native
references, extensions, memory, or native subagent implementation. This document owns the
runtime/session protocol boundary. Installation/update/authentication/configuration and
the user-visible native input surface are owned by
[`AGENT-CONTROL.md`](AGENT-CONTROL.md). Host delegation, worker profiles, selection,
cost policy, and warmth are specified in [`DELEGATION.md`](DELEGATION.md).

## AgentAdapter

```text
interface AgentAdapter {
  discover() -> AgentProfile
  probe() -> AgentCapabilities

  start_session(SessionSpec) -> SessionHandle
  resume_session(ResumeSessionSpec) -> SessionHandle

  send(SessionHandle, AgentInput) -> SendAck
  steer(SessionHandle, AgentInput) -> SendAck
  interrupt(SessionHandle) -> Ack
  cancel(SessionHandle) -> Ack

  attach_capabilities(SessionHandle, CapabilityAttachment[]) -> AttachmentResult
  attach_context(SessionHandle, ContextAttachment[]) -> AttachmentResult

  stream_events(SessionHandle, Cursor?) -> Stream<NormalizedAgentEvent>
  snapshot_session(SessionHandle) -> AgentSessionSnapshot? 
  close(SessionHandle) -> Ack
}
```

Optional features are capability-negotiated. Never branch on agent brand name. Native delegation's child model, visibility, cancellation and per-session disable behavior are independent descriptor fields. Unknown is not equivalent to supported; adapters report only observed/enforced guarantees. Native child records remain harness-owned and do not become Core Attempts.


Authentication is intentionally not a universal `AgentAdapter.authenticate()` operation.
The lifecycle/auth surface varies by harness and is owned by the selected
`AgentLifecycleAdapter`: native browser/device flows, native configuration, provider API
keys, or a secure SecretStore-backed credential slot are not equivalent operations. Core
consumes only the normalized auth/control observation required for admission.


## AgentCapabilities

```text
AgentCapabilities {
  protocol
  protocol_version?
  session: { resume, steer, interrupt, cancel, fork, model_switch: LIVE | NEW_SESSION | UNSUPPORTED }
  input: { text, image, file, resources }
  extension: { mcp_stdio, mcp_http, skills, plugins, dynamic_attach }
  output: {
    semantic_text: OutputCapabilityState,
    file_artifact: OutputCapabilityState,
    rich_presentation: OutputCapabilityState,
    interactive_app: OutputCapabilityState
  }
  host_instruction_delivery: NATIVE_SYSTEM | NATIVE_DEVELOPER | SESSION_GUIDANCE | CONTEXT_ATTACHMENT | UNSUPPORTED
  reporting: { tool_calls, plan, usage, native_delegation?: NativeDelegationDescriptor, approvals }
  environment: { cwd, extra_directories }
  limits: { max_context_hint?, max_concurrent_sessions? }
}

OutputCapabilityState =
  SUPPORTED | UNSUPPORTED | UNKNOWN | NOT_EXPOSED

Only SUPPORTED outputs are included as `output.*` AgentFeatures. UNKNOWN and
NOT_EXPOSED stay distinct in the descriptor but are not routable. A missing descriptor
value is a schema error, not an implicit SUPPORTED value.

NativeDelegationDescriptor {
  support: SUPPORTED | UNSUPPORTED | UNKNOWN
  control_scope: PER_TURN | PER_SESSION | UNKNOWN
  child_visibility: NONE | SUMMARY | EVENTS
  child_model_semantics: AGENT_DEFAULT | PARENT_INHERIT_SUPPORTED | EXPLICIT_OVERRIDE_SUPPORTED | UNKNOWN
  model_reporting: EXACT | AGENT_REPORTED | UNKNOWN | NOT_EXPOSED
  cancellation: PER_CHILD | SESSION_ONLY | UNSUPPORTED | UNKNOWN
  disable_per_session: ENFORCED | UNSUPPORTED | UNKNOWN
  max_depth?: u32
  max_concurrent_children?: u32
}
```

## Profiles and Workspace bindings

### AgentModule and control descriptor

Every supported agent is supplied by a versioned `AgentModule` combining one
`AgentLifecycleAdapter`, this runtime `AgentAdapter`, and optionally an
`AgentCapabilityBridge`. The module is selected by registry/agent identity and
descriptor API compatibility, never by brand conditionals inside Core.

The time-bounded `AgentControlDescriptor` defined in
[`AGENT-CONTROL.md`](AGENT-CONTROL.md) is the only normalized source for:

- installation/update projection;
- native authentication state/methods and secure credential-slot declarations;
- non-secret adapter configuration schema;
- agent-owned Model/Reasoning/Effort/session-option schemas;
- text/image/file/resource input support;
- output delivery observations for semantic text, file Artifacts, provider-native RichPresentations, images, and interactive-app packages; these describe exact-route transport only, not quality, safety, or execution authority. LiteCowork's normalized Intelligent UI renderer is product-owned and is not gated by provider-native RichPresentation support;
- slash-command and native reference/mention metadata;
- native configuration targets and extension-state summaries.

Registry listing, installation observation, AgentProfile discovery, Workspace binding,
authentication readiness, lead eligibility and session readiness remain separate facts.

### Local installation inventory

The authenticated local Operator may expose a runtime-local installation inventory
before protocol negotiation. An `INSTALLED` inventory row means a known executable has a
bounded, recognized version from its module-selected version-only command response or,
for Cline's local npm CLI on Linux/macOS, from the first `package.json` found above the
resolved executable. That
manifest must identify the `cline` package and contain a plain numeric release triplet;
an invalid or different nearest manifest cannot be bypassed by a higher ancestor. If
metadata cannot establish that observation, Cline falls back to a bounded version-only
command invocation with inherited daemon environment cleared. The row is
not an `AgentProfile`, `AgentEndpoint`, or `AgentBinding` and does not prove auth,
provider/model access, session support, or lead/delegation eligibility. The curated
roster inventory is the 25-entry owner-directed list in
[`archive/legacy-implementation-c7e9c05/AGENT-PORTFOLIO-2026-10-21.md`](archive/legacy-implementation-c7e9c05/AGENT-PORTFOLIO-2026-10-21.md)
(historical archive). **V1 first-release target agents (14, planning):** see [CURRENT-RUN.md](../CURRENT-RUN.md) §22 — distinct from the archive roster and not implementation-qualified.
The archived roster names include
Codex, OpenCode (v2), Cline, Claude Code, Antigravity CLI, Command Code, Aider, Pi, Oh My Pi, Muse Code, Grok Build, MiMo Code, Devin CLI, Qwen Code, Kiro CLI, Goose, Mistral Vibe,
Cursor CLI, Kimi Code CLI, JetBrains Junie CLI, Factory Droid, Auggie CLI, MiniMax Code, Amp,
and GitHub Copilot CLI. Gemini CLI is not a roster entry. CLI-specific version flags/output formats remain
version-only observations. Copilot has a ten-second cold-start bound; the other native
CLI probes use two seconds. Only Codex and OpenCode have explicit profile-probe
implementations, and neither has a qualified native session path. The inventory
does not persist executable paths or raw command output. Its readiness fields remain
`UNKNOWN` / `NOT_PROBED` permanently; later negotiated auth/session readiness belongs
to separate AgentProfile/RuntimeOffer observations and does not mutate the inventory
row. Creating an enabled binding, launching a turn, or mutating native config is not part
of inventory discovery. The local snapshot may be cached for at most five seconds to
coalesce concurrent UI refreshes.

For the initial desktop Codex and OpenCode adapters, creating or refreshing an
AgentProfile is an explicit owner-triggered operation, separate from installation
inventory. The selected Workspace must already authorize the exact current local Runtime
incarnation through an ACTIVE `LOCAL_ENROLLMENT` RuntimeWorkspaceBinding carrying
`EXECUTOR` and `OPERATOR_ENDPOINT`; serving the authenticated Operator does not imply this
enrollment. The Codex probe performs bounded App Server initialization, account-state
read without refresh, and one bounded model-catalog page. The OpenCode probe runs a bounded `--version` check and accepts only exact read-only transport profiles 2.0.26, 2.0.28, and 2.0.32. This permits profile observation only; it does not qualify session dispatch. All three exact profiles read `/api/provider` and `/api/model`; these V2 routes
return location-bearing `data` envelopes, so the adapter projects only bounded
provider/model IDs and safe display names. Readiness is version specific: 2.0.26 requires `/api/health` to report `healthy: true` and uses its qualified `litecowork` server username; 2.0.28 and 2.0.32 require `/api/info` to report the exact version and the PID of the owned child process, and use the qualified `opencode` username. Provider IDs from
`/api/provider` are labeled as catalog IDs, never as connected/authenticated providers.
Native provider/model objects, location paths, options, headers, keys, URLs, and raw
responses are discarded. A mismatched or unsupported CLI version fails closed without
probing legacy routes. Neither catalog route proves authentication, entitlement, or
inference success.

The connected WSL device has OpenCode CLI 2.0.32. Add an exact 2.0.32
read-only profile observation: start the owned server, require /api/info to
match both exact CLI version and owned child PID, read only bounded provider
and model catalog projections, then observe the direct child exit. A complete
profile probe is not a provider-authentication, entitlement, inference, model
selection, session-dispatch, process-tree, or recovery qualification. Keep its
RuntimeOffer incompatible and Conversation Send unavailable until those
separate native-session gates are proven. The local Windows-only direct CLI smoke on
2026-10-25 observed the exact 2.0.32 version/PID handshake, HTTP 200 from both
catalog routes, and direct child exit under an isolated profile. This is server
contract evidence only. The WSL-discovered command is a Windows executable shim;
a Linux Runtime probe that cannot spawn or observe it must report HOST_UNAVAILABLE,
not mislabel it as an unsupported release. Native Windows and WSL are separate
qualification targets.
For Codex, `RuntimeOffer.compatible` currently means only that the bounded App Server
`initialize` handshake returned a structurally valid response. Authentication, complete
catalog observation, direct-process stop, and Conversation safety remain separate facts.
A compatible Codex offer with `NEEDS_AUTH` or `UNAVAILABLE` readiness is not usable for
binding creation or enablement; storage requires a fresh compatible offer whose readiness
is `AVAILABLE`, `STARTABLE`, or `READY`. This handshake observation is not a version-pinned
provider qualification or evidence of native session support.
OpenCode's catalog is display-only: session model selection is `NOT_QUALIFIED`, and its
RuntimeOffer is always incompatible until session-option semantics, Task admission,
Environment isolation, native capability mediation, process-tree containment, Effect
reconciliation, and lease fencing are integrated and qualified. Both probes stop their
owned direct process and store sanitized observations plus an expiring RuntimeOffer. They
do not start a Task, AgentSession, Environment, or inference turn, and do not prove model
entitlement or descendant-writer quiescence. Catalog metadata is not an entitlement
claim. Runtime-local executable locators remain private to their Runtime incarnation.
See [F95](FLOWS.md#f95-explicit-local-coding-agent-profile-probe-and-binding-setup) for
the end-to-end setup flow.

AgentAdapter discovery yields an `AgentProfile` for an available Runtime offer. Profiles
describe protocol/features; they do not carry credentials or imply authorization. The
owner creates a Workspace `AgentBinding` that refers to a discovered profile, optional
Runtime placement, an explicit endpoint selection policy, an opaque SecretRef, and
non-secret adapter configuration. The policy either pins one endpoint or selects an
eligible endpoint by required feature set and that binding's preferred topologies. A
profile may expose multiple stable `AgentEndpoint` identities; a Runtime-local
`AgentEndpointBinding` supplies the private command/socket/URL locator for one exact
Runtime incarnation, while expiring RuntimeOffers report current readiness. The
Operator sees the stable identity and availability, never the locator. Binding/placement
selects a compatible endpoint using topology and negotiated features, not one global protocol
ranking. If
`runtime_id` is null, placement may choose any eligible Runtime currently advertising
that profile; otherwise only the named Runtime is eligible. New
bindings are disabled until explicitly enabled. Disabling prevents new Conversation
session and Task planning/Attempt admissions. Sessions already admitted stay pinned and
continue under their current Task, lease, and Effect rules.

AgentBinding configuration is adapter-specific but never arbitrary. The target binding
stores only non-secret values validated against the current closed
`AgentConfigurationDescriptor` plus its descriptor digest. Secret-bearing fields are
forbidden from `configuration`. An adapter may instead declare named credential slots:
native-owned slots remain in the native harness; explicitly supported
`LITECOWORK_SECRET_STORE` slots persist only a validated `SecretRef`. Agent-owned
session defaults are validated against the current session-option descriptor and stored
separately from non-secret configuration. Unknown keys, stale descriptor digests and raw
credential bytes are rejected.

The current source implementation still enforces an empty configuration object. That is a
transitional safety gate to be replaced by the typed descriptor path before the final
Agent Registry/configuration UI is enabled.

The profile list includes stable software/protocol identity plus a Runtime inventory
projection with currently observed Runtime IDs and offer expiry; it may go stale when a
Runtime goes offline. Endpoint command paths, sockets, and URLs are local bindings and are
excluded from events and Workspace backups. Binding history remains durable. Agent-specific installation/update/login/configuration flows remain AgentModule-owned;
secret bytes never enter ordinary AgentBinding JSON or replicated domain state. The
privileged local secret-submission path defined in `AGENT-CONTROL.md` returns only a
SecretRef.
Discovery/probe must not keep an agent process alive. `AgentHostSupervisor` lazily starts
or attaches the selected endpoint only when a Conversation turn, planning assignment, or
admitted Attempt needs it; process ownership, incarnation tagging, derived use counts, and
idle stop rules are in `RUNTIME-LIFECYCLE.md`. AgentSession stores the selected Runtime
and incarnation as durable provenance. The host binding and opaque native session/resume
handle live in a Runtime-local `AgentSessionHostBinding`, which is not event state and is
excluded from Workspace backup. Remote API/A2A endpoints use a local binding for their
connection/resume handle but do not imply a local process.

Local native CLI hosts start with a cleared process environment and receive only an
explicit Runtime-selected allowlist needed for the agent's native home/config/data paths,
helper executable search path, operating-system support, and temporary directory. The
daemon's arbitrary environment is not inherited. Provider credentials remain in the
agent's native credential store or an explicitly authorized SecretLease flow; they must
not be copied into this environment, logs, or durable session state. Adapter-specific
allowlists must preserve the native harness without widening process authority.

### OpenCode Server transport identity gate

The current local OpenCode Server transport retains OpenCode's native configuration and
credentials; it does not rewrite the user's config or copy provider secrets. Since the
documented `opencode serve` interface accepts a port rather than an inherited listener,
the adapter may reserve an OS-selected loopback port and then release it before spawn. It
must not send its generated HTTP Basic credential based only on a health response: a local
process could otherwise win that bind race and impersonate the server. Before the first
authenticated request, the adapter requires a bounded `server listening on
http://127.0.0.1:<selected-port>` startup line from the owned child's stdout, emitted after
the native server reports a successful bind. Recognized legacy/current prefixes are
strictly parsed; missing, oversized, unexpected, or mismatched output fails closed and
the direct child is stopped. The reader continues draining bounded stdout after readiness
so the child cannot block on a full pipe. The server password is never sent before this
gate.

This is a process-origin bind-success signal, not general OS peer authentication, child
process containment, or proof that OpenCode's descendants stopped writing. It depends on
the installed CLI's startup output contract and must be covered by the supported-version
qualification matrix ([OpenCode Server documentation](https://opencode.ai/docs/server/)).
The V2 routes are taken from the [OpenCode V2 HTTP API documentation](https://dev.opencode.ai/v2/docs/api/). The V2 session transport uses `/api/session`, `/api/session/{id}/prompt`,
`/api/session/{id}/interrupt`, and `/api/event`; those adapter methods are not called by
Task admission and do not provide durable LiteCowork AgentSession ownership, output
sanitization/projection, Trust grants, or an authorized Environment. They remain unusable
for Task/Attempt execution until
Task admission, isolated Environment, native capability mediation, process-tree
containment, Effect reconciliation, and lease fencing are integrated and qualified.

## SessionSpec

```text
SessionSpec {
  workspace_id
  scope: AgentSessionScope
  task_spec_revision? # required for Task scopes; absent for Conversation
  context_packet_ref?
  environment?
  capability_attachments[]
  context_attachments[]
  host_instruction_bundle_ref? # optional, bounded, digest-pinned presentation guidance
  preloaded_host_skill_refs[]  # zero-authority bundled HostSkills only
  execution_policy
  budget?
  deadline?
}
```

Host guidance is optional and never a required AgentFeature. `UNSUPPORTED` delivery does
not exclude an otherwise eligible lead/worker; host-side deterministic compilation remains
available. By default, response-design guidance is sent only to human-facing
`CONVERSATION` sessions, not Task planners or delegated Attempts. Adapters do not rewrite
native instruction/config files. See [`HOST-GUIDANCE.md`](HOST-GUIDANCE.md).

Session admission rules:
- `CONVERSATION {conversation_id, conversation_turn_id}` is authorized by ConversationService and the active
  AgentBinding override when set, otherwise the Workspace default AgentBinding. If
  neither is enabled, no session starts and the Operator returns `AGENT_UNAVAILABLE`
  without losing the message draft. A disabled explicit override does not silently fall
  back. An enabled binding with `lead_eligible=false` returns
  `AGENT_NOT_LEAD_ELIGIBLE` for a lead selection. Only enabled, lead-eligible bindings
  may be Workspace defaults or explicit Conversation/Task leads. Changing the Workspace
  default affects new turns only; it has no Task mutation, plan submission, Artifact
  publication, or consequential capability authority. It may issue read-only
  CapabilityInvocations scoped to that Conversation. `context_packet_ref` is absent; the
  adapter receives a bounded Conversation projection and selected ResourceRefs from
  ContextService. Codex Conversation admission additionally requires a qualified native
  safety profile: the exact turn must use an enforced read-only policy restricted to the
  explicit authorized roots, shell network must be disabled, and all unmediated native MCP,
  app, plugin, and hook tools must be disabled or moved behind the LiteCowork broker. Every
  control is explicit evidence; missing/unknown evidence makes the binding ineligible for
  Conversation turns. A general profile offer marked `STARTABLE` is not this evidence.
- `TASK_PLANNING {task_id}` is authorized by a transient PlanningAssignment envelope,
  bound to the current lead AgentBinding and TaskSpecRevision, and has no Attempt or
  Environment write access. The envelope is not durable; the AgentSession and Task state
  are. Storage permits at most one active planning session per Task.
  A task-planning context packet is required and is pinned to that TaskSpec revision.
  The durable AgentSession records that revision. If the TaskSpec head changes, the old
  planner is fenced from new Invocations and plan acceptance, its in-flight Invocations
  are settled, and its session is closed before a fresh envelope/session is admitted.
  The Codex App Server documentation now describes `sandboxPolicy.type=readOnly` with
  restricted readable roots. The installed local Codex CLI `0.162.0` schema bundle was
  generated without provider calls and does not expose that `access` field. The current
  LiteCowork transport has not implemented/negotiated it, and has no proven per-session
  mechanism that disables user-configured native MCP, app, plugin, and hook tools. Its
  typed plan constructor therefore remains unqualified and fails the same restricted-read
  boundary. Even after those protocol controls qualify, Task planning still requires the
  Runtime's Task-specific Environment, Task admission, process-tree containment, and writer
  quiescence. A coordinator must fail closed until every boundary is proven for the
  installed protocol version.
  In the current SQLite implementation, `AgentSessionStore` independently rejects both
  planning-session reservation and activation with
  `TASK_PLANNING_ISOLATION_UNAVAILABLE`, before durable session/Task state is written.
  This protects the storage boundary if an internal caller skips PlanningCoordinator's
  preflight. It is an implementation gate, not a new authorization proof and not a
  replacement for the Runtime-owned attestation required by the admission contract.
- `ATTEMPT_EXECUTION {task_id, attempt_id}` requires one admitted Attempt, its
  Runtime/Environment, active lease, and scoped grants. Its TaskPacket is required and
  names the TaskSpecRevision referenced by the Step's accepted PlanRevision, that
  PlanRevision, the relevant Step, and revision-pinned inputs. The durable AgentSession
  records that revision; a later TaskSpec change does not silently rewrite an existing
  Attempt's context.
- The AgentSession's Runtime/incarnation is chosen at admission and cannot be rewritten.
  An existing local binding can resume only after its adapter validates the native handle
  against the current host incarnation. Cross-Runtime continuation creates a new
  AgentSession with a new bounded context packet; the prior session remains history.
- A planning session can search/describe capabilities and load skills for planning, but
  may invoke explicitly granted read-only capabilities, but cannot invoke consequential
  operations or publish Artifacts. Execution authority is
  never implied by an AgentSession alone.

## Agent options and switching

AgentProfile identifies agent software and AgentEndpoint identifies one concrete protocol
route. Model/reasoning/options and native chat affordances are opaque agent-owned
configuration projected by the current AgentControlDescriptor, not a LiteCowork model
catalog/router. The selected agent may expose no model override, one model selector,
multiple provider/model values, reasoning/effort/mode options, slash commands, reference
triggers, file/image/resource inputs, or additional closed session options. The Operator
renders only what the adapter reports and rebuilds dependent controls immediately when the
agent changes. Each turn/Attempt pins the binding, selected endpoint,
and a digest of the normalized agent options used. Changing model/options does not change
the AgentProfile or start another AgentHost; the adapter reports whether the option can
change in the live session, requires a fresh AgentSession, or is unsupported. New sessions
receive a new configuration digest; prior messages/Attempts retain provenance.

Changing a Task's lead AgentBinding affects future planning assignments and plan proposals.
Already-admitted Attempts remain pinned and drain or stop cooperatively at a safe boundary.
The prior planning session closes after the assignment changes; the newly selected host is
started only when a new planning/execution session is actually admitted. Editing a default
binding in Settings does not prewarm or launch an Agent.

## Session lifetime and conversation continuity

An AgentSession is an active adapter interaction, not the durable conversation transcript.
Open one for an admitted Conversation turn, PlanningAssignment, or Attempt execution
period; close it when that operation settles or deliberately yields control. Durable
Conversation messages, Task revisions, decisions, checkpoints, Invocation results, and
Artifacts provide bounded context for a later session. Native agent transcripts and
session handles are optional same-incarnation optimizations and never the continuity source
of truth. Switching the selected AgentBinding keeps the same user-visible Conversation and
uses the immutable committed transcript as the next binding's context source. The target
turn pins its binding in the turn-created event; the context package is a bounded transcript
prefix through that turn's user message. Host resolution is turn-scoped: read that event's
exact binding and resolve only its eligible endpoint and current Runtime incarnation. Never
consult a later Conversation selector or Workspace default to reroute a committed turn; an
ineligible pinned host fails visibly without fallback. Native session IDs, auth, and private agent state
remain local to their original binding. A new provider AgentSession is an internal adapter
boundary and does not create another Conversation. The provider-neutral package must be
translated by an explicit adapter wire projection; it is not a license to import native
history. Current text-only Codex/OpenCode transports require a bounded JSON-escaped transcript
input, preserve prior-agent provenance, reject unmaterialized Resources and over-limit input,
and never silently truncate. See [Native Composer LLD](NATIVE-COMPOSER-LLD.md#provider-wire-projection).

- A Conversation turn gets a fresh Conversation-scoped AgentSession. On final response,
  structured `UserRequest`, cancellation, or failure settlement, close the session and
  release its host-use reference after adapter stop/closure is observed. A turn waiting on
  the user has no live AgentSession. When the user responds, continue that same
  ConversationTurn with a fresh session and a bounded projection containing the request,
  response, and relevant Conversation history. An explicit retry also uses a fresh session.
- A transient PlanningAssignment uses a Task-planning session only while producing a plan proposal
  or clarification. Close it when the assignment settles or waits for user input; a later
  planning assignment opens a fresh session against the then-current TaskSpec revision.
- An Attempt may have sequential AgentSessions under its unchanged AgentBinding, Runtime,
  RuntimeIncarnation, Environment, and lease. Close/release the current session when it
  settles, enters a durable wait for user/resource/provider completion, or is lost. A new
  session may continue that Attempt only in the same Runtime incarnation with the same
  valid lease and reconciled checkpoint/Invocation state. Otherwise abandon the Attempt and
  create a replacement Attempt under a higher lease epoch.
- Provider turn state is not process-quiescence evidence. In the Codex App Server probe,
  `turn/completed` with status `interrupted` arrived while the sandboxed shell command kept
  writing. The adapter must stop or fence the owned host/Environment and observe that its
  writable child processes are quiescent before closing the session as safely stopped or
  admitting a replacement Attempt. If the adapter cannot prove this, retain cancellation as
  pending/ambiguous and block replacement. A provider acknowledgement or UI state alone never
  establishes stale-writer exclusion.
- A long-running CapabilityInvocation is owned by the Invocation runner, not by the
  AgentSession process. It may continue after the agent yields and its session closes. On
  completion, the AttemptRunner can start a replacement session and deliver the durable
  result if the Attempt still has authority. An agent's live tool call that has not become
  a durable Invocation must be observed as stopped or ambiguous before session closure.

For a ConversationTurn, `agent_session_id` identifies the current/most recent session and
is updated on a retry or post-user-response continuation. Each produced message retains
its immutable session/binding provenance. For an Attempt, the pointer similarly names the
current/most recent execution session; replacing it is an audited transition and does not
rewrite the Attempt's pinned execution identity.

## Normalized events

```text
SESSION_STARTED
SESSION_READY
TEXT_DELTA             # ephemeral
MESSAGE_COMPLETED
TOOL_CALL_REPORTED
TOOL_RESULT_REPORTED
PLAN_REPORTED
USAGE_REPORTED
NATIVE_SUBAGENT_STARTED
NATIVE_SUBAGENT_COMPLETED
APPROVAL_REQUEST_REPORTED
CHECKPOINT_AVAILABLE
ERROR
SESSION_LOST
SESSION_CLOSED
```

Only selected events become durable domain events. Token deltas remain ephemeral.

## Delegation

Host delegation is admitted only for a READY Step in the current accepted PlanRevision.
The canonical `DelegateRequest`, TaskPacket, ResultEnvelope, profile pinning, child
Attempt admission, and result applicability rules are defined in
[`DELEGATION.md`](DELEGATION.md). No arbitrary child Step is appended during execution.

## Delegation limits

Core enforces the profile and Task limits in `DELEGATION.md`, without deciding the lead's
reasoning strategy. Every child receives new Attempt-scoped grants; parent authority is
never inherited. Bounded retries create new Attempts and retain the failed try's history.

When the TaskSpec head changes during child execution, mark the result with its
`revision_at_start`; cancel only if the change invalidates the Step at a safe boundary.
Otherwise let it settle and require current-lead applicability review before integration.

## Protocol preference

Select by topology and required feature support:

- ACP for an interactive local/client-to-agent session.
- A2A for an independent remote agent service that remains opaque to the host.
- Vendor SDK/API when it exposes richer supported controls or state.
- Structured CLI/terminal adapter only as a qualified fallback.

This is not a universal preference ranking. Protocol capability/version negotiation is
authoritative; ACP v2 draft behavior must be negotiated and version-gated.

## Native subagents

Native subagents remain agent-owned. LiteCowork may record reported lifecycle if surfaced, but must not assign host grants/leases/environments to invisible native children or represent them as host-controlled Attempts.

## Registry-selected production dispatch and cross-provider conformance (A-127 TARGET)

Conversation dispatch resolves the exact enabled `AgentBinding` to its AgentProfile,
registered AgentModule/version and fresh `AgentControlDescriptor` before choosing an
adapter. The binding, module/version, descriptor digest, Workspace, Conversation, turn,
retry ordinal and Runtime incarnation are host-derived dispatch identity; none may be
chosen or rewritten by provider output. The selected adapter receives only the exact
admitted turn/context and the native session reference owned by its AgentHost. Core uses
the registry and closed capability values, never a provider-brand conditional.

`AgentModule` remains the behavior boundary: native modules own installation observation,
authentication, model catalogs, native configuration, exact option descriptors, session
startup/reuse and provider-specific permission/continuation behavior. `AgentAdapter` is the
protocol/session transport seam used by Conversation dispatch. `AcpClient` can implement
that seam for a declared ACP module, but ACP is not itself a complete module or a universal
feature guarantee. An ACP module must still declare the exact launch identity and prove
which descriptor options, permission requests, cancellation, concurrent sessions, output
formats, reconnect/replay and shutdown semantics are supported. Missing or unproven
capabilities stay unavailable. An ACP `request_permission` is normalized only within that
module's declared permission path; it does not imply support from the current OpenCode HTTP
adapter. Native descriptors are never fabricated from generic ACP initialization fields.

Every module/version has a conformance record bound to the exact OS/provider/build/auth
tuple. It covers initialize/start, descriptor freshness, prompt correlation, ordered
streaming, tool/activity provenance, permission allow/deny/defer, continuation, stop and
observed quiescence, ambiguous dispatch, cancellation race, crash/restart and exact session
reconciliation. A fixture or protocol handshake establishes CODE only. A module is
INTEGRATED only after the product's durable Conversation path works with the real harness;
it is QUALIFIED only after its exact release-row USER journey and recovery evidence pass.

The AgentModule registry, not an ever-growing conditional in `AgentTurnSupervisor`, is the
extension point. The first dispatcher refactor preserves the pinned OpenCode HTTP/SSE
adapter as a distinct module and adds ACP through the same interface only after the published
protocol revision, schema/source digest and implementation are pinned. An SDK is not assumed.
It does not label OpenCode HTTP as ACP, enroll an arbitrary ACP binary,
copy a provider transcript/session between harnesses, or claim a provider count based on
protocol compatibility alone. See Feature 001 T33 and Feature 002 T17/T20.

## V1 detailed design integration — 2026-10-12

Native per-harness session startup, version fencing, authentication, and native input
adaptation are target design in [NATIVE-COMPOSER-LLD.md](NATIVE-COMPOSER-LLD.md) and
[`V1-FUNCTION-FILE-CATALOG.md`](V1-FUNCTION-FILE-CATALOG.md). Current source provides
bounded installation observations for the 25 curated candidates (see the 2026-10-21 roster), Codex/OpenCode profile
observations, and Workspace AgentBinding setup; it does not yet serve native Conversation
session startup or native composer adaptation. Switching selected AgentBinding must not
migrate private provider session state or silently modify a running Attempt. UI option
switching remains separate from
persisted session/Task transition receipts.


## Extrapolated agent augmentation & multidimensional manifest amendment - 2026-11-29 (TARGET / PROPOSED; B-46, B-47)

Extends this owner per [`EXTRAPOLATED-PLATFORM-ARCHITECTURE-2026-11.md`](EXTRAPOLATED-PLATFORM-ARCHITECTURE-2026-11.md) (`DEC-02`, `DEC-05`, `CA-005`, `CA-020`); target design only, gated behind Wave W0 closure:

- **Multidimensional `AgentIntegrationManifest`:** Replaces linear `T0`–`T4` integration tiers with observed per-capability `SupportState` (`native_session_resume`, `live_steering`, `structured_tool_events`, `native_approval_control`, `dynamic_capability_attachment`, `skill_loading`, `rich_presentation`, `interactive_apps`, `native_delegation`, `independent_containment`) bound to `(agent_installation_ref, executable_digest, adapter_revision, protocol_versions, qualification_refs)`.
- **Native Policy Coverage Manifest (`PolicySourceObservation` — `CA-005`):** Every adapter declares per-source observability (`Enforced`, `Observed`, `PartiallyObserved`, `Opaque`, `NotApplicable`) across OS-managed preferences, org/server policies, project subagents, skill/command frontmatter, and plugin hooks. The Capability Compiler refuses permission-altering optimizations whenever any relevant policy source is `Opaque`.
- **Transactional Session Preparation (`SessionPreparationPlan` — `CA-020`):** MCP/extension setup before first prompt is a distinct transaction yielding `READY`, `PARTIALLY_APPLIED`, `CONFLICT`, `ROLLED_BACK`, or `OUTCOME_UNKNOWN`. Required capability projections must reach `READY` before dispatch; optional failures degrade gracefully without blocking ordinary native chat.
- **Agent Augmentation Lifecycle (`AgentAugmentation`):** `inspect -> compile -> prepare -> apply -> qualify -> remove` over the 6-group compulsory logical profile (`Workspace`, `Capability`, `Work`, `Presentation`, `Lifecycle`, `Guidance`) for *fully integrated* agents via LiteSPM (`B-46`), tracking protocol, behavioral (standardized integration probes), and enforcement qualification separately.


## December 12 review — proposed checks

Version profiles by module, executable digest, adapter, OS, auth route and interactive, headless or scheduled use. Remote is future scope. Require factory support AND conformance AND current admission. Treat Codex App Server and ACP as separate routes. Test sign-in, cancel, reconnect, resume, fork and rollback for each. Never promote an adapter by flipping a flag.

See [Account eligibility and consumption](USAGE-ENTITLEMENT-GRAPH-LLD.md).


## December 12 implementation review

Qualify OpenCode, Codex App Server and the native Claude Code route independently. Codex ACP and Claude SDK wrappers are separate eligibility records. See [delivery details](V1-BYOA-ROUTES.md).

## Personal work review (2026-12-12)

Qualify each operation per agent and account. Generated tools and taught Skills require isolated review, installation evidence and fresh grants. See [workload coverage](PERSONAL-WORK.md) and [implementation and acceptance](PERSONAL-WORK-LLD.md). Proposed changes retain existing release scope.

## BYOA Multi-Provider Transports, Token Economics & Relay Hardening (2026-12-18 — P0/P1 TARGET)

1. **OpenCode 2.0.32 Protocol Fixes (P0):**
   - Normalize Code Mode throwing scripts: treat `status: "completed"` combined with `rawOutput.metadata.error === true` as `FAILED`.
   - Always subscribe to `GET /api/event` *before* issuing `POST /api/session` to eliminate early-event race drops.
2. **Static Provider Registry & Native Transports (P1):**
   - Zero-I/O static Rust provider registry + `AgentDialect` trait (`provider_conformance.rs`).
   - **Native Rust Claude Code transport:** `claude --input-format stream-json --output-format stream-json --permission-prompt-tool stdio` (zero Node sidecar).
   - **Hardened Codex App Server:** `CodexHomeGuard` two-layer lock + explicit `serverRequest/resolved` retirement; remove dead-code bypasses and gate promotion on black-box capability-matrix conformance + fail-closed Session Replay Cassettes (`v7`).
3. **BYOA Token & Prompt-Cache Hygiene:**
   - **Task-Scoped Session Lanes (`lane_key` — 100% BYOA):** Partition delegated subtasks into task-scoped session lanes to avoid cross-task context bloat.
   - **MCP Gateway Projection (`view: "compact" | "full"` — 100% BYOA):** Project LiteCowork MCP responses in compact mode by default and prune verbose LiteCowork-mediated outputs (`>500` chars, keeping the 3 newest verbatim) in relay/handoff capsules. *(BYOA boundary: `litecoworkd` does not rewrite an external CLI's opaque internal tool history.)*
   - **Idle Compaction Prompt (Provider-Gated BYOA):** On user return to an idle session (`>= 100k` tokens or `>= 70` min) with **zero background polling**, offer `/compact` vs. resume-as-is *only* on providers declaring token telemetry + `/compact` RPC support.
4. **Cross-Provider Relay, QuotaPool & Model Ladder:**
   - **Relay (`RelayHandoffCapsule`):** Secret-redacted (`domain-redact`) capsule with delta-turn replay capped at ~25% of target context budget; human-confirmed failover on `usageLimitExceeded` and automatic `Parked { not_before }` resume.
   - **Multi-Account QuotaPool & Escalation:** Preemptive rotation at `>= 90%` quota (Provider-Gated on quota telemetry); worker model-ladder escalation (`Cheap -> Balanced -> Best`) with `allow_once`-only worker permission ceilings.
5. **Prompt-Cache-Preserving `/btw` (`/side`) Drawer (Provider-Gated BYOA):**
   - On providers supporting session fork (`--fork-session` / `thread/fork`), fork while keeping parent tool declarations intact so the prompt cache stays hot while enforcing a read-only allowlist at `mcp_bridge.rs` execution time. On providers without fork, degrade cleanly to an ephemeral scoped side-turn with a read-only summary block.

## V1 First-Release Provider Trio & BYOA CLI Matrix (2026-12-18)

V1 focuses first-release qualification on **three architecturally distinct BYOA CLIs** — **Devin CLI**, **OpenCode**, and **OpenAI Codex CLI** — because their auth, transport, and custom-provider models are fundamentally different and cannot be forced through a single naive wrapper:

| Dimension | **Devin CLI (`devin`)** | **OpenCode (`opencode`)** | **OpenAI Codex CLI (`codex`)** |
|---|---|---|---|
| **Primary Transport in LiteCowork** | **`devin acp`** (native ACP JSON-RPC over stdio; reuses `acp_client.rs` + `acp_subprocess.rs`; advertises `/compact`, `/btw`, `/plan`, `/context`, `/fast`, `/session-stats` over ACP). | **`opencode serve`** (loopback HTTP+SSE V2 API via `opencode_server.rs`, `3,100` LOC) + optional **`opencode acp`** (stdio ACP v1 with `loadSession`, `fork`, `resume`, `session.compaction`). | **`codex app-server`** (native JSONL JSON-RPC over stdio via `codex_app_server.rs`, `1,487` LOC; distinct from `@agentclientprotocol/codex-acp` Node wrapper). |
| **Authentication Model** | **Hosted Cognition / Devin account:** `devin auth login` (browser OAuth or `--force-manual-token-flow` for SSH/headless), `devin auth status`, `WINDSURF_API_KEY` env var, ACP `authenticate` request, or enterprise OIDC SSO (`DEVIN_AUTH_FILE` / `C:\ProgramData\Devin\auth.json`). | **Multi-provider DB (`opencode.db`):** `opencode auth login <provider> [--method key]` (API key, OAuth/device code, command), `opencode auth list/switch/logout`, `opencode acp --login` (`auth.terminal`), `opencode service set env`, plus ambient AWS Bedrock / Vertex ADC / Azure `az login` / Claude Agent chains. | **Isolated `CODEX_HOME` (`auth.json` + `config.toml`):** ChatGPT Plus/Pro OAuth (`codex login` / `codex login --device-auth`), `OPENAI_API_KEY` env var, or custom provider `env_key` guarded by `CodexHomeGuard` two-layer lock. |
| **Adding New / Custom Providers** | **Not supported (hosted catalog only):** Users select from Cognition's hosted model catalog (`--model opus\|sonnet\|swe\|codex\|gemini\|fusion`, `agent.model` in `%APPDATA%\devin\config.json`, Adaptive/Fusion routing); LiteCowork must hide "Add custom baseURL provider" UI for Devin and expose model/mode/reasoning pickers instead. | **First-class arbitrary providers:** `opencode.json` / `opencode.jsonc` `providers.<id>` using `@opencode/ai/providers/openai-compatible` (or npm / `file://` packages) with custom `settings.baseURL`, `models`, headers, and variants (Ollama, vLLM, OpenRouter, Azure, custom gateways). | **First-class OpenAI-compatible providers:** `~/.codex/config.toml` `[model_providers.<id>]` (`name`, `base_url`, `env_key`, `wire_api = "responses" \| "chat"`) + `model_provider` / `model` selection (Ollama, vLLM, Azure, OpenRouter, local gateways). |
| **MCP Injection & Permissions** | Dedicated `%APPDATA%\devin\mcp_config.json` / `.devin/mcp_config.json` (stdio & Streamable HTTP w/ SSE fallback; `devin mcp login <name>` for OAuth MCPs; `permissions.allow/deny/ask` with `mcp__<server>__<tool>`). Auto-imports from `opencode.json`, `.claude/`, `.codex/skills/`, `AGENTS.md`. | `opencode.json` MCP server config + ACP `mcpCapabilities` (`http: true`, `sse: false`); V1 permission bridge enforces `once` / `reject` (`always` omitted). | `~/.codex/config.toml` `[mcp_servers.<id>]` (stdio & Streamable HTTP); server-request approval bridge with explicit `serverRequest/resolved` retirement. |
| **Verified Codebase Gap (2026-12-18)** | **`0` hits in codebase:** Add `devin` to `onboarding_catalog.rs`, `modules/acp_providers.rs` (`devin_acp`), `devin_profile_probe.rs`, `provider_conformance.rs`, and `NativeLoginLauncher` (`devin auth login` / `devin auth status`). | **Only dispatchable row today (`CODE`),** but `auth`/`os_build`/`continuation` are `Unproven`; `opencode_server.rs:112` hard-pins only `2.0.26`/`2.0.28`/`2.0.32` (needs semver range + Code Mode error fix + event-before-session ordering + `NativeLoginLauncher`). | **`codex_app_server.rs` (`1,487` LOC) is `#![allow(dead_code)]`:** Promote into `provider_conformance_matrix()` as `CODEX_APP_SERVER` (replace `npx @agentclientprotocol/codex-acp` default in `onboarding_catalog.rs`), wire `CodexHomeGuard` + `codex login --device-auth` in `auth_service.rs`. |

### Additional BYOA CLIs Catering to LiteCowork (Tier-2 / Post-V1 Expansion)

Beyond the V1 trio, LiteCowork's `AgentDialect` + ACP/native transport architecture cleanly accommodates:
1. **Claude Code (`claude`) — Highest-Priority Tier-2 Native:** Native Rust `claude --input-format stream-json --output-format stream-json --permission-prompt-tool stdio` (zero Node sidecar; replaces `npx @agentclientprotocol/claude-agent-acp`); Anthropic OAuth (`claude auth login`) or `ANTHROPIC_API_KEY` / Bedrock / Vertex; `.mcp.json` + Claude hooks.
2. **Antigravity CLI (`agy acp` / `antigravity_acp`) — Promoted to Recommended ACP Provider:** Registered in `onboarding_catalog.rs` (`Recommended`), `modules/acp_providers.rs` (`antigravity_acp`), `adapter.rs` (`AcpProvider::AntigravityCli` / `agy`), `native_provider.rs` (`NativeProviderKey::Antigravity`), `turn_dispatch.rs` (`TurnDispatchKind::AcpAntigravity`), and `provider_conformance.rs` (`ANTIGRAVITY_ACP`, gated `production_dispatchable: false` until live ACP conformance passes); Google OAuth (`agy` / `agy acp --login`) + native ACP + MCP + 1M-context research/workspace workflows. (Gemini CLI is not a roster entry.)
3. **GitHub Copilot CLI (`copilot --acp --stdio`) — Enterprise GitHub Workflows:** Already in `onboarding_catalog.rs`; GitHub OAuth / Enterprise SSO; strong PR/issue workflows.
4. **Goose (`goose`) — Local-First MCP-Native Coworker:** Apache-2.0 Rust CLI designed specifically for non-coding + coding MCP tool orchestration (ideal for LiteCowork's personal/office coworker workflows); supports OpenAI/Anthropic/Ollama/OpenRouter via `goose configure`.
5. **Cline CLI (`cline`) — Existing Scaffold (`cline.rs`, `737` LOC):** Multi-provider BYOK + MCP + strong diff/approval ergonomics; already partially implemented in `apps/litecoworkd/src/agents/cline.rs`.
6. **Open-Source / Specialized ACP CLIs (`onboarding_catalog.rs` `More` tier):** **Mistral Vibe (`vibe-acp`)**, **Kimi Code (`kimi acp`)**, **Qwen Code (`qwen acp`)**, **OpenHands (`openhands acp`)**, **Hermes Agent (`hermes-acp`)**, and **Aider** (headless git-commit specialist for lightweight local/Ollama edits).
