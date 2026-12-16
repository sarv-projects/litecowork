# Capability Fabric


## LiteSPM cross-agent package boundary

LiteSPM is the independent package-system authority for its currently installable
package kinds only: MCP servers at metadata-verified provenance and skills/plugins at
runtime-verified provenance. Other catalog listing kinds may be discovery-only and are
not thereby installable. LiteSPM owns discovery, native/existing inventory, package
provenance, install, adopt, update, reconcile, unmanage and removal.
**First-class connector packages/runtime are still design-only in LiteSPM**
(ARCH/26 and ARCH/29). LiteCowork V1 app Connections require separately
qualified provider/custody paths, not inference from a package kind enum.
See [LiteSPM interoperability LLD](LITESPM-LITECOWORK-INTEROP-LLD.md).
Do not duplicate its package manager or confuse native observation with grants.

**Owner direction — shared Browser Harness package (2026-10-17):** The intended product
shape is one LiteSPM-managed Browser Harness capability, made available by default to
compatible installed agent hosts after LiteSPM's package contract is ready. LiteSPM owns
its package discovery, install/update/remove and process supervision; LiteCowork binds the
same installed package through each qualified `AgentCapabilityBridge`, rather than
installing a separate browser implementation for every agent. Here, “available by
default” means discoverable and offerable to compatible bindings. It never creates a
browser/site/session Grant, attaches to an existing Chrome profile, transfers control, or
authorizes an action by itself. Native configurations remain untouched unless their
owner explicitly configures a supported bridge. Every consequential browser operation
remains behind LiteCowork's authenticated browser service, Environment/session scope,
Trust decision, current control epoch, Effect/idempotency receipt and reconciliation.
Browser Use source candidates and the exact reviewed revisions are recorded in
[`REFERENCE-IMPLEMENTATIONS.md`](REFERENCE-IMPLEMENTATIONS.md). The upstream LiteSPM
checkout is still under development and its API/package contract is not specified here;
do not invent calls or enable this package integration until that contract is published
and qualified.

LiteCowork owns the **use** of a LiteSPM-managed package in a Conversation/Task:
CapabilityRefs, Offers, Grants, Activations, Invocations, Effects, Evidence, and the
attachment route selected for one agent. The selected AgentModule exposes an
`AgentCapabilityBridge` that classifies a package/capability as
`DIRECT_NATIVE_ATTACHMENT`, `LITECOWORK_GATEWAY`, `HOST_CONTEXT_ONLY`, or
`UNSUPPORTED`. The same LiteSPM package may therefore be usable through multiple agents
without per-agent duplicate installation when each bridge qualifies a route.

Native-only extensions already configured in an agent remain native harness state. They
are never silently deleted/replaced by LiteSPM and LiteCowork never claims Core/LiteSPM
receipts for effects executed outside qualified mediation. See
[`AGENT-CONTROL.md`](AGENT-CONTROL.md).


## Purpose and ownership

LiteCowork gives a Conversation, planning session, or Attempt progressive access to
scope-appropriate capabilities. It owns the scoped reference, compatibility decision,
authorization grant, activation record, invocation policy, provenance, and revocation
edge. LiteSPM owns the package ecosystem and package lifecycle. LiteCowork does not implement a registry, marketplace,
installer, package verifier, or plugin manager of its own.

The current user-facing LiteSPM catalog/browser UI referenced by the product owner is
[https://lite-spm-nine.vercel.app/#/](https://lite-spm-nine.vercel.app/#/). This is a
browser UI, not a machine API. Do not call it as RPC, scrape its rendered pages, or infer
an API hostname from the website domain. The upstream repository's README and STATUS
snapshot still contain a legacy Cloudflare Pages origin; that historical deployment
reference is not an additional LiteCowork service endpoint. The site URL and the local
machine protocol are separate concerns.

### Current upstream bridge evidence

The upstream repository [sarv-projects/LiteSPM](https://github.com/sarv-projects/LiteSPM)
was checked at main commit
`111fd9b8e84573f8fce76b6374b4ff9639502539` (2026-11-05). **Pin resolved (2026-11-09):** the LiteSPM repository was read read-only at HEAD `84d5faba75bc621a651e0cec0f831e936bb2082d` (`git describe` `v0.6.0-143-g84d5fab`, npm `0.6.0`, Apache-2.0) and its published contract transcribed in [LITESPM-INTEGRATION-STUDY-2026-11.md](LITESPM-INTEGRATION-STUDY-2026-11.md). This HEAD supersedes the earlier `9f42b25d` / `111fd9b8` / `f77a3a3` pins; the historical study notes below are kept for provenance. Confirmed: JSON-RPC line-delimited local IPC, `daemon.handshake` plus 19 methods, protocol `2026-07-28`, `planHash` over RFC 8785 canonical JSON, a 17-action effect taxonomy and a central egress/secret model. The pin is re-read at implementation time (013-T02 / 013-T20); wire names come from the published contract, never inferred (AGENTS.md section 6). Its STATUS.md describes
the 13-tool local MCP stdio bridge as **WIRED**. The documented launch surface is
`litespm bridge stdio --host <host-id>`; the bridge is a thin local client of the
LiteSPM daemon, not a public HTTP API. The upstream status claims that read/capability/
invoke tools resolve; `request_install` reaches `install.execute` for supported skill,
MCP-server and pinned-source plugin paths; and `get_invocation` / `cancel_invocation`
reach the invocation registry. It also describes cold-starting the daemon and retrying
a dead-socket handshake. These are upstream-owned implementation claims, not proof
that LiteCowork's adapter or UI is integrated.

The host interaction is not uniform. The current upstream notes say OpenCode v2.2.5
registers the MCP prompt as `/litespm:marketplace`; Qwen Code 0.14.4 does not expose
MCP prompts as slash commands, so the user sees the server through `/mcp` and can call
its tools or paste the prompt. LiteCowork must not promise a universal `/marketplace`
command across agents.

The upstream IPC status also distinguishes transport boundary from verified peer identity:
on Windows, an owner-only Named Pipe DACL is the stated OS boundary, while
`peerAuth.verified` is reported false with the reason because the implementation does
not perform an independent peer-credential query. LiteCowork must inspect the exact
handshake and platform result; it must not promote an owner-only DACL into an application-
level verified principal. Linux/macOS credential verification and Windows pipe ACL
qualification are separate cases.

### LiteCowork integration status and requirements

The LiteCowork client remains TARGET and is not release-qualified. Before enabling package
mutation, it must pin a compatible LiteSPM release/commit and qualify:

1. Exact MCP tool names, input/output JSON Schemas, error taxonomy and protocol version.
2. Bridge process launch, executable resolution, environment, cold daemon start, reconnect,
   stop, timeouts, bounded stdio framing and stderr/log redaction.
3. Exact host ID mapping to the LiteCowork AgentModule, installed version, OS, user/project
   scope and the selected native config target. A host ID is not an AgentBinding.
4. Peer-auth result handling on each OS. If the handshake does not provide a verified
   principal, LiteCowork must rely only on the separately documented OS boundary and
   must not claim stronger identity verification.
5. Read-only inventory/describe and host-compatibility behavior before mutations.
6. Plan digest, exact target/pre-image, user approval identity, one-use approval binding,
   idempotency key, durable operation receipt, cancellation and UNKNOWN reconciliation.
7. Host-specific UX: show the actual prompt/tool entry point supported by that host; do not
   assume slash-command parity.
8. Negative cases: unsupported listing/installability, incompatible host, stale target,
   denied approval, partial plugin install without consent, daemon unavailable, bridge
   restart, timeout-after-write, duplicate replay and user-config drift.

Do not duplicate LiteSPM's catalog, package inventory, resolver, installers or host-config
writer. LiteSPM owns package lifecycle and package mutation. LiteCowork owns Workspace/
Coworker assignment, Connection references, execution grants, mediated invocation and
evidence. A package listing, installed entry, host prompt or successful upstream install
does not itself create a LiteCowork Connection, CapabilityAssignment, Grant, Runtime,
Effect or authorization to invoke.

No machine HTTP endpoint is selected or assumed here. The actual LiteCowork integration
contract is local protocol only after the exact upstream version and platform behavior
are pinned and qualified. This document defines LiteCowork's normalized per-Runtime
provider-host view and scoped Activation-use accounting; it does not redefine LiteSPM's
wire protocol.

### Generic MCP server Connections and MCP Apps

Feature 023 is the USER-DELEGATED TARGET / IN_REVIEW owner package for generic user-selected
MCP server Connections, bounded MCP Core transports, capability discovery, and the MCP Apps
AppBridge data plane. It reuses Feature 006's single Connection/SecretStore lifecycle and this
document's CapabilityGrant/Activation/Invocation boundaries; it does not add a second package
manager or install path. Feature 008-T29 owns the visible contextual Workbench App object.
MCP Apps are separate from Feature 016's canonical RichPresentation schema, and ACP
compatibility does not imply MCP forwarding or mediation. Current frame/message routes are
partial CODE/SERVED plumbing only: no real Connection-bound discovery/invocation/App journey
is integrated. See [Feature 023](../specs/023-mcp-server-connections-capability-host/README.md)
and the current/target boundary in [CAPABILITY-INVOCATIONS](CAPABILITY-INVOCATIONS.md).

## Capability records

```text
CapabilityRef # normalized value defined in SCHEMAS.md

CapabilityLock {
  task_id
  capability_ref
  locked_at
}

CapabilityGrant {
  capability_grant_id
  scope: CONVERSATION | TASK_PLANNING | ATTEMPT_EXECUTION
  conversation_id?     # only for CONVERSATION
  task_id?              # TASK_PLANNING / ATTEMPT_EXECUTION
  attempt_id?           # only for ATTEMPT_EXECUTION
  capability_ref
  operations[]
  resource_scope
  secret_refs[]
  issued_by
  expires_at?
  status
}

CapabilityActivation {
  activation_id
  capability_ref
  scope: CONVERSATION | TASK_PLANNING | ATTEMPT_EXECUTION
  # tagged-union fields identical to the CapabilityGrant/Invocation scope; Conversation
  # scope is the parent Conversation of the AgentSession's one bound turn
  conversation_id?      # CONVERSATION only
  task_id?               # TASK_PLANNING / ATTEMPT_EXECUTION
  attempt_id?            # ATTEMPT_EXECUTION only
  runtime_id
  runtime_incarnation_id
  mode
  status: STARTING | ACTIVE | FAILED | STOPPING | STOPPED
  health: HEALTHY | DEGRADED | UNHEALTHY | UNKNOWN
  created_at
  updated_at
}

CapabilityActivationHostBinding { # origin-Runtime-local operational relation
  activation_id
  host_instance_id
  provider_handle_ref? # opaque, Runtime-private
  bound_at
}
```

CapabilityLock pins a Task's selected capability version/digest for its lifetime. A
Conversation with no Task does not create a Task lock; its exact `CapabilityRef` is pinned
on the scoped Grant and CapabilityInvocation instead.

Definitions and constraints for these records live in `DATA-MODEL.md`. An offer means a
Runtime reports possible compatibility; it is not proof of installation, health, an
account connection, or permission. A grant authorizes a bounded operation; activation
only makes an implementation available. These states are not interchangeable.

Installed, offered, startable, running, granted, activated, and attached remain distinct.
LiteCowork creates an Activation only for a session/Attempt scope after authorization. A
RuntimeOffer records expiring readiness such as `STARTABLE` or `READY`, but does not itself
start a process. LiteSPM owns package launch/stop, process isolation, provider health
probes/restarts, and its global idle shutdown. LiteCowork still needs a normalized,
Runtime-local view of provider instances so placement and the Operator can see where a
provider is running, whether its observation is fresh/healthy, and how many LiteCowork
Activations currently reference it.

`CapabilityHostSupervisor` coordinates that view and the scoped use references; it is not
a second process/package supervisor. Its `active_activation_count` is derived from
nonterminal LiteCowork Activations that point to the host instance, not a claim about
LiteSPM's global client count. A host can be shared only when the provider declares
compatible concurrency and isolation, the pinned capability/configuration digests match,
and the activations occupy the same authorized isolation partition. Otherwise use an
exclusive or Task-isolated instance. Unknown or stateful providers default to Task-isolated;
sharing requires an explicit provider compatibility declaration and Trust approval.
`EXCLUSIVE` uses a unique Activation partition; `TASK_ISOLATED` uses a Task partition;
`TRUST_PARTITION_SHARED` accepts only a TrustService-issued partition. Each invocation
still checks its own Grant, resource scope, lease, and Effect policy; sharing a process
never merges authority. LiteSPM's
provider-instance reference remains opaque, and all wire method names, payloads, and
upstream reference-count semantics remain deferred until LiteSPM defines them.

The durable `CapabilityActivation` never embeds a Runtime-local host ID or opaque provider
handle. It persists its exact scope and origin Runtime/incarnation so Invocation admission
can prove scope equality and reject stale runtime generations. The origin Runtime records
the provider binding separately in a local
`CapabilityActivationHostBinding` while an Activation is using a provider. That binding
does not replicate with the Activation/Task event stream and is not part of Workspace
backup; a new Runtime must resolve a fresh host and create a new Activation when it takes
over work. This prevents a remote Runtime from receiving a dangling local process handle.

## LiteCowork broker contract

The stable internal port is owned by LiteCowork. Wire methods toward LiteSPM are not
specified until its API contract is available.

```text
CapabilityBroker
  search(requirement, session_scope, placement) -> candidates
  describe(capability_ref) -> task-relevant descriptor
  lock(selection, task_id) -> pinned CapabilityLock
  request_grant(scope, capability_ref, operations, resource_scope, expiry) -> grant | approval | denial
  activate(capability_ref, grant, runtime, agent_features) -> activation
  invoke(activation, grant, operation, args, effect_context) -> result
  list_active(session_scope) -> activations
  deactivate(activation) -> result
  health(activation) -> health result
```

The Broker asks `CapabilityHostSupervisor` to obtain/observe a usable host after grant
admission. A nonterminal CapabilityInvocation retains its Activation and provider-host
use reference even after the originating AgentSession closes; release is allowed only
after the owning scope has settled and every linked Invocation is terminal or
reconciled/cancelled. This is required for asynchronous `tasks/get`/`tasks/update` recovery.
The host view reports normalized state/health and the derived LiteCowork Activation count; only the
LiteSPM adapter communicates with LiteSPM. No client or domain service calls its service
URL directly.

The exact request/response schema for LiteCowork's internal methods is specified in
`SERVICES.md` and shared value types in `SCHEMAS.md`. The LiteSPM-side protocol remains
out of scope here.

### Local ZIP intake provider boundary

`capabilities/zip_intake` contains a bounded Python parser and fixture tests. It is not an
activated Capability or general Agent tool. `litecoworkd` serves the owner-scoped
`GET /v1/capabilities/zip-intake` readiness observation and, in a Linux source checkout,
`POST /v1/resources/{resource_id}/archive/preview`. The latter passes only an exact managed
Resource revision to the fixed CLI and supervised Bubblewrap worker, and returns safe
metadata without expanding or returning member bytes. Packaged and non-Linux Runtimes
return `DEPENDENCY_UNAVAILABLE`; readiness remains `UNAVAILABLE` and extraction remains
disabled. Existing resumable upload stores the archive intact as an opaque Resource. Do not
add an in-process parser call, direct UI extraction, or direct Agent attachment of members.
Extraction still requires a cancellable/recoverable worker operation, a Core-mediated path
for publishing each accepted member's Resource, provenance and deletion lifecycle, and
hostile-archive qualification across the supported desktop OS matrix before readiness can
report READY.

`CapabilityRef` is LiteCowork's internal normalization boundary: package references carry
the LiteSPM-normalized source, package version, and package digest; an MCP Skill carries
the host-authenticated server identity in `source`, the exact advertised `SKILL.md` URI
in `component`, and its manifest digest in `digest`, with no synthetic package version.
The identity tuple is defined in `SCHEMAS.md`; `capability_id` and display-name behavior
follow that canonical rule. This shape does not prescribe LiteSPM's API or package model.

Each mediated call creates a durable `CapabilityInvocation` before dispatch. Invocation
tracks read-only work, streams, asynchronous provider tasks, cancellation, results, and
Runtime-local encrypted provider continuation bindings. Shared Invocation records carry
only normalized status and safe cursor digests. A linked Effect is present only when the operation can change external
state. See [`CAPABILITY-INVOCATIONS.md`](CAPABILITY-INVOCATIONS.md); CapabilityInvocation
is not replaced by Effect.

## Progressive discovery

Workers initially receive only the stable LiteCowork Gateway tools. Capability search
returns a bounded number of relevant candidates and summaries. Full operation schemas
are loaded only after the worker selects or describes a candidate. Every active Task
pins the exact resolved digest/version it uses; an update never silently changes an
in-flight Attempt. A Task-free Conversation pins its exact capability reference on the
read-only Grant and Invocation.

Permanent Gateway tool names:

```text
litecowork.capabilities.search
litecowork.capabilities.describe
litecowork.capabilities.activate
litecowork.capabilities.invoke
litecowork.capabilities.list_active
litecowork.skills.search
litecowork.skills.load
litecowork.agents.search
litecowork.agents.delegate
litecowork.agents.status
litecowork.agents.message
litecowork.agents.cancel
litecowork.task.read
litecowork.task.update_plan
litecowork.task.finish
litecowork.artifacts.read
litecowork.artifacts.publish
litecowork.user.ask
```

The Gateway never exposes package-manager internals or every installed tool at once.
`litecowork.user.ask` accepts only non-sensitive `QUESTION`, `DECISION`, or
`RESOURCE_SELECTION` forms. It cannot create an Approval or `EXTERNAL_AUTHORIZATION`
request, and its response must not contain credentials. Sensitive-looking schema fields
are rejected with `SENSITIVE_INPUT_UNSUPPORTED`; credentials are handled by the owning
Connection/SecretStore flow. A compromised agent may lie in natural language, so this
policy is backed by a user-facing “do not enter credentials here” warning and bounded
credential-pattern checks, not a claim that arbitrary prose can be classified perfectly.

## Direct attachment and proxy execution

The adapter negotiates support from the actual agent binding, never from a product name.

- **Direct attachment** means the agent receives the provider's native typed tool
  surface. For LiteCowork-controlled execution, the attached endpoint is a host-managed
  broker relay: every call is authorized and durably recorded as a CapabilityInvocation
  before dispatch, while the worker keeps the provider's native tool names and schemas.
  An independently connected provider is eligible only when its adapter can import an
  equivalent authenticated invocation record and enforce the matching grant/lifecycle
  guarantees. Direct attachment is not permission for an unobserved network bypass.
- **Gateway proxy** is required for consequential mutations when LiteCowork must persist
  an Effect before the call, check the active lease/fence, enforce resource scope, or
  reconcile a lost response and the direct native-tool endpoint cannot guarantee those
  steps. The worker then calls the stable `litecowork.capabilities.invoke` tool.
- **Native agent capability** means the action is outside LiteCowork mediation. Record
  only what the agent reports or what can be independently observed; classify its
  side-effects honestly for recovery. It cannot satisfy LiteCowork's durable Invocation
  or mediated Effect/fencing guarantees.

If the agent cannot attach a capability during a live turn, proxy through the Gateway
for that turn. Attach directly at a later safe session boundary only if it passes the
same policy checks. Capability discovery alone must not restart a session.

Conversation- and planning-scoped grants may contain only read-only operations, must
expire, and cannot reference SecretRefs. Attempt-scoped grants may authorize mutations
only under that Attempt's current policy and lease. Every CapabilityInvocation records
the grant that authorized it. Every mediated mutation has an Effect record before
dispatch. A provider response does not itself prove the desired postcondition. See
`ARTIFACTS-EVIDENCE.md`, `TRUST.md`, and `FAILURE-RECOVERY.md`.

## Skills and plugins

Skill metadata is discovered progressively. Loading resolves a pinned content digest and
adds bounded procedural context using the agent's supported mechanism; otherwise the
content is a bounded Task attachment. Skill text cannot grant capabilities or secrets.
LiteCowork never edits a worker's global configuration or copies a catalog into it.

Plugins and other package forms are whatever LiteSPM defines. LiteCowork does not infer
their component structure. Each capability actually invoked still receives its own
compatibility and authorization decision. Package installation or enabling is never a
blanket Task permission.

Bundled LiteCowork HostSkills are a separate guidance-only facility, not a
`CapabilityRef`, package, grant, activation, or MCP/LiteSPM Skill. They use a distinct
`HostSkillId`, are immutable and digest-verified, and have no tools, network, secrets,
resource scope, invocation, or Effect. A HostSkill load therefore bypasses no Trust
decision because it cannot perform an operation. External MCP/LiteSPM Skills keep the
normal pinned capability and authorization lifecycle. See
[`HOST-GUIDANCE.md`](HOST-GUIDANCE.md).

LiteCowork's current MCP interoperability target is base protocol `2026-07-28`. Its core
is stateless: do not assume an `initialize` handshake or transport session, and do not
make durable invocation state depend on a live connection. A legacy provider may be
supported only through an explicitly negotiated compatibility adapter; new product
contracts cannot depend on legacy sessionful behavior.

The MCP Tasks extension (`io.modelcontextprotocol/tasks`) represents one provider-side
operation; its opaque task handle is stored in the encrypted Runtime-local
`CapabilityInvocationProviderBinding`, not in LiteCowork Task or shared Invocation state.
The current versioned extension page is marked Draft, so support remains
feature-negotiated and adapter-versioned; LiteCowork does not treat it as a mandatory MCP
base feature. MCP Skills server-published `SKILL.md` resources are another discovery
source, identified by the pair of server identity and exact skill URI. A skill is activated
only through LiteCowork's skill-loading path after digest verification and authorization;
merely reading an MCP resource does not activate it. This transport source can be
normalized alongside LiteSPM-managed packages without changing LiteSPM package ownership.
MCP Apps are optional progressive Workbench views. They run in a sandboxed iframe, and
all tool/resource calls return through the host for authorization, invocation/effect
recording, and auditing. Apps degrade to ordinary tool results where the host does not
support them. See `CAPABILITY-INVOCATIONS.md` and `NETWORK-SECURITY.md`.

Primary references checked 2026-10-04:
- [MCP 2026-07-28 base protocol release](https://blog.modelcontextprotocol.io/posts/2026-07-28/)
- [Versioned MCP Tasks extension (currently Draft)](https://tasks.extensions.modelcontextprotocol.io/specification/draft/tasks)
- [Stable MCP Skills extension](https://skills.extensions.modelcontextprotocol.io/specification/stable/skills)
- [MCP Apps overview](https://apps.extensions.modelcontextprotocol.io/api/documents/overview.html)

## Trust and lifecycle

1. Resolve and pin the selected candidate.
2. Check runtime, environment, and agent compatibility.
3. Request the narrow operation and resource scope.
4. Ask TrustService for allow, approval, or denial.
5. Activate only on the authorized Runtime and with eligible secret leases.
6. Invoke through direct attachment or proxy according to the guarantees above.
7. Record provenance and Effect/Evidence state.
8. Revoke or expire grants at their boundary; stop activation when no authorized use
   remains or the provider becomes unhealthy.

Unknown permission, provenance, health, or compatibility facts fail closed for protected
operations. A catalog listing is not trusted merely because it exists.

## Unlimited configured connections with bounded active discovery — target UX

A Coworker may configure any number of qualified installed app connectors, remote/local MCP servers, skills, computer/local-app capabilities and knowledge sources; catalogs paginate and search. This does not promise infinite concurrency, health, token budget, or tool schemas loaded into one native context. The installer/connector is owned by LiteSPM or its qualified provider. Coworker assignment reuses a shared connection without duplicating installation or OAuth, has its own scoped/versioned ceiling, and never grants authority itself. Connection setup can be skipped entirely during creation and added from Settings or from an authorized Task blocker. Consumer Connect does not open a per-tool authorization grid. Manage access exposes advanced restrictions, while Trust enforces consequential action-time decisions. An available executable is not necessarily an automation provider; a discovered Skill does not grant the tools named in its instructions. Expose direct native attachment only when qualified to enforce scope/effect/lease; otherwise Gateway mediation or unavailable, never falsely safe. See [Coworker target](COWORKERS-TARGET.md).


## Task-time Connect and progressive discovery refinement

When an admitted Task is blocked only because an otherwise eligible app/account is not connected, the UI may render a provider-owned **Connect** repair action in conversation/Needs You. After secure authentication and Coworker assignment, the original Task is revalidated and may resume from its durable unfinished state. The repair action never replays an ambiguous external Effect.

Large configured inventories should expose a small search/describe/execute surface to the chief rather than every tool schema at once. The user-facing catalog may list thousands of apps/MCP/skills, but the agent context receives only bounded search results and selected capability descriptions. This matches the strongest desktop pattern seen in OpenWork while preserving LiteCowork's independent Trust/Invocation authority.


## ConnectorPackage and WorkflowBackend provider boundary

[Connectors & Workflows](CONNECTORS-WORKFLOWS.md) defines the accepted target package and
adapter contracts.

A ConnectorPackage is a LiteSPM-managed package that can contribute auth recipes, actions,
triggers and resource normalization. LiteCowork receives a qualified bounded descriptor;
it does not run package installation hooks from model context, copy secrets into package
metadata, or let a self-declared safety class override Trust.

Activepieces community Pieces may be exposed by a future qualified
ActivepiecesPieceProvider. Qualification includes exact source/license path, digest,
dependency/install behavior, descriptor translation, isolation and fixtures. A Piece is
not a Grant and an update creates a new digest requiring compatibility/requalification.

**Target contract only:** a future qualified WorkflowBackendAdapter may expose workflows from a user-owned backend as discoverable bounded capabilities. Workflow execution would be one CapabilityInvocation; external run IDs would remain provider-private/Runtime-local and external node progress would be observation only. No production WorkflowBackendAdapter implementation exists in the active source tree as of 2026-11-06, so this is not a served capability today.

Optional Nango/Arcade/Composio providers fit behind the same capability/connection
boundaries. The catalog must remain useful when none is configured.

## V1 detailed design integration — 2026-10-12

Native agent / commands and @ references are not the same as LiteSPM host commands. NATIVE-COMPOSER-LLD.md and V1-FUNCTION-FILE-CATALOG.md require precise namespaces and conformance. A package install, Connection health or adapter probe is insufficient authority for an Effect. Browser/terminal/computer grants stay scoped and revocable.


## External desktop plugin lifecycle comparison - 2026-10-31

The [Desktop Reference Implementation Audit](DESKTOP-REFERENCE-IMPLEMENTATION-AUDIT.md) reviews DeepSeek Harness's profile-owned plugin management and ZCode's Main-owned guest sandbox. These are comparisons only: LiteSPM remains the single package ecosystem and provider-process lifecycle owner, while this contract owns LiteCowork capability identity, scoped Grants, Activations, Invocation and Effect mediation. DSH's same-Node-process Host/plugin execution is not a sufficient isolation model for untrusted community packages. Do not add a parallel registry, installer, plugin database or process manager to LiteCowork.


## 5-output Agent Capability Compiler & canonical result amendment - 2026-11-29 (TARGET / PROPOSED; B-47)

Extends this owner per [`EXTRAPOLATED-PLATFORM-ARCHITECTURE-2026-11.md`](EXTRAPOLATED-PLATFORM-ARCHITECTURE-2026-11.md) (`DEC-03`, `DEC-04`, `DEC-07`, `CA-003`/`004`/`006`/`010`/`011`/`012`/`015`/`016`); target design only, gated behind Wave W0 closure:

- **5 Independent Compiler Outputs:** Generates independently revisioned & qualified **Tool**, **Guidance**, **Policy**, **Result**, and **Lifecycle** projections per `(agent_build, policy, objective)`. Progressive tool compression is **never** an unconditional default (`CA-003`); full exposure, task-scoped exposure, progressive discovery, and native tool-search are distinct qualified strategies. Generic dispatch (`invoke_capability`) is prohibited wherever it obscures native permission matching or recovery semantics (`CA-004`).
- **Pinned `CapabilityProjection` (`CA-010`):** Captures `(projection_id, session_id, revision, bindings[exposed_name, capability_ref, schema_digest, implementation_digest], policy_revision)`. Upgrades never silently alter an in-flight turn; withdrawn tools refuse unstarted invocations.
- **Scoped `GuidanceBinding` (`CA-012`):** Active skill projections derive strictly from currently authorized/available capabilities so agents never receive instructions for unauthorized or missing tools.
- **Canonical Identity, Delivery & Media Separation (`CA-006`, `CA-011`, `CA-015`, `CA-016`):** Persist `InvocationAttribution` independently of truncated/redacted display args; separate canonical typed results from bounded agent summaries, UI charts, and verifier inputs; track `DynamicToolSettlement` (`delivery_status` separate from `effect_disposition`) so transport errors never erase confirmed external effects; validate `MediaResult` against native support, size caps, and `disclosure_policy_ref` without auto-uploading private media.
- **Typed `CapabilityFailure`:** Every failure reports `(code, disposition: NO_EFFECT|EFFECT_CONFIRMED|EFFECT_UNKNOWN, recovery: REPLAN|REFRESH|REQUEST_APPROVAL|DISCOVER_ALTERNATIVE|RECONCILE|STOP)`.


## December 12 review — proposed checks

Keep LiteSPM responsible for package mutation. Resolve A-77 against a selected published schema and live handshake before integration. Approve exact host and plan digest, verify health and rollback. Rebuild activation per session with version and scope checks. Use stable capability identities and collision-checked native aliases. Refresh changed tools without resetting Chat.

See [Programmable capability execution](PROGRAMMABLE-CAPABILITY-EXECUTION-LLD.md).


## December 12 implementation review

Bind package identity to an independent session activation. An installation receipt carries no use grant. See [delivery details](V1-LITESPM-EXTENSION.md).

## Personal work review (2026-12-12)

Qualify each operation per agent and account. Generated tools and taught Skills require isolated review, installation evidence and fresh grants. See [workload coverage](PERSONAL-WORK.md) and [implementation and acceptance](PERSONAL-WORK-LLD.md). Proposed changes retain existing release scope.
