# Agent Registry, Configuration, Authentication, and Native Surface LLD

**Status:** vNext target contract.  
**Owner:** Agent Fabric.  
**Related:** [Architecture](../ARCHITECTURE.md), [Agent Fabric](AGENT-FABRIC.md),
[Delegation](DELEGATION.md), [Services](SERVICES.md), [API](API.md),
[Schemas](SCHEMAS.md), [Security](SECURITY.md), [Trust](TRUST.md),
[Experience](EXPERIENCE.md), [Agent/account route matrix](AGENT-ACCOUNT-ROUTE-MATRIX.md),
[LiteSPM capability boundary](CAPABILITY-FABRIC.md).

The existing 25-entry external candidate roster is not an assertion of
25 operational native session adapters.

## 1. Purpose

LiteCowork is built **around external agents, not over a reduced common denominator**.
A user who can install, update, sign in to, configure, select models/options for, invoke
native commands in, reference native resources from, or use native features of an agent
outside LiteCowork must not lose those capabilities merely because the agent is used
through LiteCowork.

The abstraction boundary is therefore:

```text
                         ACP Registry / supported distribution metadata
                                      |
                                      v
Operator Agent Registry -> AgentRegistryService
                                      |
                                      v
                              AgentModuleRegistry
                         / lifecycle       \ runtime
                        v                   v
            AgentLifecycleAdapter      AgentAdapter
          install/update/auth/config   session/input/events
                        \                   /
                         \                 /
                          v               v
                         AgentControlDescriptor
                                  |
                 +----------------+----------------+
                 |                                 |
                 v                                 v
          AgentBindingService              Conversation / Task
      durable Workspace defaults       pins exact option/config digests
                 |
                 v
      AgentBinding + SecretRefs

LiteSPM --------------------------------------------------------------+
  package discovery/install/update/supervision for connectors/MCP/    |
  plugins/skills/capabilities and qualified cross-agent bridges       |
                                                                      |
LiteCowork Capability Fabric <----------------------------------------+
  scoped CapabilityRefs/Grants/Activations/Invocations for actual use
```

Core must never branch on agent brand names. Brand/version-specific behavior belongs in
the agent module.

## 2. Non-negotiable invariants

1. **No global provider/model layer.** LiteCowork has no universal Providers screen,
   universal model catalog, or cost/model router. Provider accounts and provider-specific
   models are native-agent concerns unless a particular AgentModule explicitly exposes a
   secure LiteCowork-managed credential slot.
2. **Native harness integrity is product functionality.** Native configuration, prompts,
   slash commands, mention/reference semantics, skills, hooks, plugins, MCP settings,
   native subagents, memory, provider configuration, and agent-specific controls are not
   silently removed, renamed, copied, or rewritten.
3. **Registry listing is not readiness.** Being present in the ACP Registry means only
   that a distribution is discoverable. It does not prove installation, authentication,
   entitlement, model availability, session support, lead eligibility, or safe execution.
4. **Install state, auth state, compatibility, and session readiness are independent.**
   UI and admission must never collapse them into one “connected” boolean.
5. **Every configuration field has an owner.** It is one of:
   `NATIVE_AGENT`, `LITECOWORK_NON_SECRET`, `LITECOWORK_SECRET_REF`, or
   `LITESPM_CAPABILITY`. Unknown ownership is not configurable.
6. **Secret bytes never enter ordinary configuration JSON.** They are either handled by
   the native agent's own flow or written through the privileged local SecretStore path.
   Domain events, logs, AgentControlDescriptors, AgentBindings, TaskPackets, backups, and
   ordinary Artifacts never contain the secret bytes.
7. **Descriptors are time-bounded observations.** Models, reasoning values, auth methods,
   native commands, input surfaces, and extension support may change after an agent
   update or native configuration change. New work revalidates descriptor freshness.
8. **No silent option substitution.** If a selected model/reasoning/session option is no
   longer supported, new admission fails with a typed setup/configuration error and keeps
   the user draft/work intact.
9. **User-visible native affordances are adapter-driven.** The composer may show Agent,
   Model, Reasoning/session options, `/`, `@`, file/image/resource input, or other
   controls only when the selected adapter currently reports them.
10. **LiteSPM owns package lifecycle, LiteCowork owns scoped use.** LiteSPM can make one
    qualified connector/MCP/plugin/skill/capability available to many agents through
    adapter-supported bridges. LiteCowork still rechecks Task/Conversation authority,
    Grants, Effects, Evidence, and activation scope.
11. **Native extensions remain honest.** If an agent also has native-only MCP/plugins or
    hooks outside LiteSPM mediation, LiteCowork may display them as native harness state
    when safely observable, but must not claim LiteSPM/Core authorization or Effects for
    their actions.
12. **Agent updates are modular.** Upstream changes are handled by updating one
    AgentModule and its conformance fixtures. A Codex/OpenCode/Claude change must not
    require Core conditionals or unrelated agent rewrites.

## 3. Ownership matrix

| Concern | Owner | Durable? | Secret-bearing? |
|---|---|---:|---:|
| ACP Registry/distribution metadata | AgentRegistryService cache | No authority; cache only | No |
| Local installed version | AgentLifecycleAdapter observation | Runtime-local | No |
| Update availability | AgentLifecycleAdapter observation | Runtime-local | No |
| Native sign-in/account state | Native agent + AgentLifecycleAdapter observation | Runtime-local observation | Native store may contain secrets |
| Secure API-key slot explicitly supported by adapter | SecretStore + AgentBinding SecretRef | SecretRef durable; bytes local/private | Yes, bytes only in SecretStore |
| Native provider configuration | Native agent | Native-owned | Possibly |
| Non-secret adapter configuration | AgentBinding | Yes | No |
| Model/reasoning/session defaults | AgentBinding defaults + AgentSession pin | Yes/provenance | No |
| Current model/option catalog | AgentControlDescriptor | Time-bounded | No |
| Native slash commands / @ references | AgentControlDescriptor | Time-bounded display/input contract | No |
| Agent native tools/subagents/hooks | Native harness | Agent-owned | May reference native secrets |
| Cross-agent package lifecycle | LiteSPM | LiteSPM-owned | LiteSPM/SecretStore policy |
| Task/Conversation authorization for package use | LiteCowork Capability Fabric | Yes | SecretRefs only |
| AgentSession | Agent Fabric | Yes, normalized provenance | Native handles stay Runtime-local |

## 4. Module architecture

### 4.1 AgentModule

Every supported agent is one independently versioned module.

```text
interface AgentModule {
  manifest() -> AgentModuleManifest
  lifecycle() -> AgentLifecycleAdapter
  runtime() -> AgentAdapter
  capability_bridge() -> AgentCapabilityBridge?
}
```

`AgentModuleManifest`:

```text
AgentModuleManifest {
  module_id: string
  module_version: SemVer
  descriptor_api_version: u32

  registry_agent_ids: string[]      # ACP registry IDs this module recognizes
  display_name: string
  distribution_kinds: AgentDistributionKind[]
  supported_os: OperatingSystem[]
  supported_architectures: OperatingArchitecture[]

  lifecycle_features: {
    discover_installation: bool
    install: bool
    update: bool
    uninstall: bool
    native_auth: bool
    secure_credential_slots: bool
    open_native_config: bool
  }
}
```

The manifest is compiled/trusted LiteCowork code or a separately verified extension under
the future module policy. Untrusted ACP Registry metadata cannot invent executable
commands, auth callbacks, secret slots, or privileged setup actions.

### 4.2 AgentLifecycleAdapter

```text
interface AgentLifecycleAdapter {
  discover_installation(RuntimeContext) -> AgentInstallationObservation

  install(
    RuntimeContext,
    RegistryDistributionRef,
    InstallRequest
  ) -> AgentLifecycleOperation

  check_update(
    RuntimeContext,
    AgentInstallationObservation
  ) -> AgentUpdateObservation

  update(
    RuntimeContext,
    UpdateRequest
  ) -> AgentLifecycleOperation

  probe_control_descriptor(
    WorkspaceContext,
    AgentInstallationObservation
  ) -> AgentControlDescriptor

  begin_auth(
    WorkspaceContext,
    AgentControlDescriptor,
    AuthMethodId
  ) -> AgentAuthChallenge

  submit_credential(
    WorkspaceContext,
    AgentControlDescriptor,
    CredentialSlotId,
    SecretWriteHandle
  ) -> AgentAuthObservation

  refresh_auth(
    WorkspaceContext,
    AgentControlDescriptor
  ) -> AgentAuthObservation

  open_native_config(
    RuntimeContext,
    NativeConfigTargetId
  ) -> NativeConfigOpenReceipt
}
```

Lifecycle methods do not start a Conversation, Task, Attempt, model inference, or native
session. Installation/update operations are explicit owner actions.

### 4.3 Runtime AgentAdapter

The existing `AgentAdapter` remains the session/protocol boundary. It gains only
descriptor-driven input methods required to preserve the native surface:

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
  snapshot_session(SessionHandle, Cursor?) -> AgentSessionSnapshot?
  close(SessionHandle) -> Ack
}
```

`AgentInput` is not text-only:

```text
AgentInput {
  text?: string
  images?: PinnedResourceRef[]
  files?: PinnedResourceRef[]
  resources?: PinnedResourceRef[]

  native_command?: NativeCommandInvocation
  native_references?: NativeReferenceSelection[]

  # Adapter-owned option override validated against the current descriptor.
  session_options?: JsonObject
  descriptor_digest: Sha256Digest
}
```

If an agent cannot represent one member, the adapter reports it unsupported before send.

## 5. Registry and distribution contracts

### 5.1 AgentRegistryEntry

```text
AgentRegistryEntry {
  registry_agent_id: string
  display_name: string
  description?: string
  homepage?: Uri
  source_registry: string
  source_revision?: string

  distributions: AgentDistribution[]
  metadata_observed_at: Timestamp
  cache_expires_at: Timestamp?
}
```

`AgentDistribution` is descriptive only:

```text
AgentDistribution {
  distribution_id: string
  kind: NPM | PYPI | BINARY | HOMEBREW | WINGET | SCOOP | CARGO | MANUAL | OTHER
  package_ref: string
  version_constraint?: string
  os: OperatingSystem[]
  architecture?: CpuArchitecture[]
}
```

Registry metadata never carries a shell command that LiteCowork executes blindly. The
selected AgentModule translates a recognized distribution into a bounded install plan.

### 5.2 AgentInstallationObservation

```text
AgentInstallationObservation {
  registry_agent_id: string
  module_id: string
  runtime_id: RuntimeId
  runtime_incarnation_id: RuntimeIncarnationId

  state: MISSING | INSTALLING | INSTALLED | UPDATE_AVAILABLE |
         UPDATING | VERSION_UNAVAILABLE | BROKEN
  installed_version?: string
  available_version?: string
  installation_source?: string

  observed_at: Timestamp
  expires_at: Timestamp
}
```

This is operational Runtime truth. It is not an AgentProfile and creates no binding.

## 6. AgentControlDescriptor

```text
AgentControlDescriptor {
  descriptor_digest: Sha256Digest
  descriptor_api_version: u32

  registry_agent_id: string
  module_id: string
  module_version: string
  harness_version?: string
  protocol_version?: string

  installation: AgentInstallationObservation
  auth: AgentAuthDescriptor
  configuration: AgentConfigurationDescriptor
  session_options?: AgentSessionOptionDescriptor
  input_surface: AgentInputSurfaceDescriptor
  native_surface: AgentNativeSurfaceDescriptor
  capabilities: AgentCapabilities

  observed_at: Timestamp
  expires_at: Timestamp
}
```

The digest covers the normalized non-secret descriptor, including the output support
states. `capabilities.output` is required and uses `OutputCapabilityState` for semantic
text, file Artifacts, provider-native RichPresentations, images, and interactive-app
package delivery. Only `SUPPORTED` is routable for that exact native output and appears
in derived `AgentFeature[]`; `UNKNOWN`, `NOT_EXPOSED`, and `UNSUPPORTED` stay
distinct. These flags are transport evidence, not quality, safety, or execution authority.
LiteCowork's normalized Intelligent UI is a product layer above all selected agents; the
provider-native RichPresentation flag does not gate it. Image and interactive-app outputs
remain subject to the selected route's explicit capability and trust contracts.
The descriptor is bounded and closed; raw provider/native config objects are never copied
into it.

### 6.1 Authentication descriptors

```text
AgentAuthDescriptor {
  state: UNKNOWN | NEEDS_AUTH | AUTHENTICATING | AUTHENTICATED |
         EXPIRED | DEGRADED | ERROR
  account_label?: string                 # sanitized display only
  methods: AgentAuthMethodDescriptor[]
  credential_slots: AgentCredentialSlotDescriptor[]  # required; may be empty
}

AgentAuthMethodDescriptor {
  auth_method_id: string
  display_name: string
  kind: NATIVE_FLOW | EXTERNAL_HANDOFF | DEVICE_CODE |
        SECRET_SLOT | NATIVE_CONFIG_ONLY
  credential_slot_id?: string
  requires_restart: bool
}

AgentCredentialSlotDescriptor {
  credential_slot_id: string
  display_name: string
  secret_kind: API_KEY | TOKEN | PASSWORD | OTHER
  storage_owner: NATIVE_AGENT | LITECOWORK_SECRET_STORE
  required: bool
}
```

A provider API key is therefore possible without creating a Providers screen:

- if the agent already owns provider configuration, `storage_owner=NATIVE_AGENT` and
  LiteCowork opens the native flow/config;
- if the adapter explicitly supports secure injection, the secret is written to
  SecretStore and only its `SecretRef` is attached to the binding slot.

### 6.2 Non-secret configuration

```text
AgentConfigurationDescriptor {
  schema_digest: Sha256Digest
  fields: AgentConfigurationField[]
  native_config_targets: NativeConfigTarget[]
}

AgentConfigurationField {
  field_id: string
  display_name: string
  type: BOOLEAN | ENUM | STRING | INTEGER | PATH | STRING_LIST
  required: bool
  default_value?: JsonValue
  constraints: JsonObject
  ownership: LITECOWORK_NON_SECRET
}

NativeConfigTarget {
  target_id: string
  display_name: string
  kind: FILE | DIRECTORY | NATIVE_SETTINGS | EXTERNAL_UI
}
```

No secret field may appear in `AgentConfigurationField`.

### 6.3 Session options

```text
AgentSessionOptionDescriptor {
  descriptor_digest: Sha256Digest
  options: AgentSessionOption[]
}

AgentSessionOption {
  option_id: string
  display_name: string
  semantic_hint?: MODEL | REASONING | EFFORT | MODE | OTHER
  value_schema: JsonSchema
  mutable_scope: LIVE_SESSION | NEW_SESSION | UNSUPPORTED
}
```

The UI may give special visual treatment to `MODEL` or `REASONING`, but the stored
value remains an opaque adapter-owned option. Agents may expose zero, one, or many options.

### 6.4 Native input surface

```text
AgentInputSurfaceDescriptor {
  text: bool
  images: bool
  files: bool
  resources: bool

  slash_commands: NativeCommandDescriptor[]
  reference_kinds: NativeReferenceKindDescriptor[]

  supports_command_discovery: bool
  supports_reference_discovery: bool
}

NativeCommandDescriptor {
  command_id: string
  token: string             # e.g. "/review"
  display_name: string
  description?: string
  argument_schema?: JsonSchema
}

NativeReferenceKindDescriptor {
  reference_kind_id: string
  trigger: string           # commonly "@", but not assumed
  display_name: string
  description?: string
  selection_mode: NATIVE_PICKER | HOST_RESOURCE_PICKER | TEXT_COMPLETION
}
```

Command/reference descriptors are sanitized display/input metadata. They cannot grant
authority or cause command execution until the user/agent actually submits an input.

## 7. AgentBinding target shape

The target AgentBinding remains the durable Workspace authorization/default object, but
its configuration is no longer an untyped empty placeholder.

```text
AgentBinding {
  agent_binding_id
  workspace_id
  agent_profile_id
  runtime_id?
  endpoint_selection_policy

  configuration_descriptor_digest?
  configuration: JsonObject                 # non-secret only
  credential_bindings: AgentCredentialBinding[]
  default_session_options_descriptor_digest?
  default_session_options: JsonObject

  enabled
  lead_eligible
  created_at
  version
}

AgentCredentialBinding {
  credential_slot_id: string
  secret_ref: SecretRef
}
```

Rules:

- configuration keys/values MUST validate against the current
  `AgentConfigurationDescriptor`;
- `credential_slot_id` MUST exist in the descriptor and have
  `storage_owner=LITECOWORK_SECRET_STORE`;
- native-owned credentials are never represented as SecretRefs;
- default session options MUST validate against the pinned session-option descriptor;
- updates increment AgentBinding.version and emit one configuration/defaults event;
- active AgentSessions remain pinned to the option/configuration digest admitted at start;
- new sessions revalidate descriptor freshness and compatibility.

## 8. State machines

### 8.1 Installation

```text
MISSING
  -- explicit Install --> INSTALLING
INSTALLING
  -- success --> INSTALLED
  -- failure --> BROKEN
INSTALLED
  -- newer supported distribution observed --> UPDATE_AVAILABLE
UPDATE_AVAILABLE
  -- explicit Update --> UPDATING
UPDATING
  -- success --> INSTALLED
  -- failure with old version intact --> UPDATE_AVAILABLE
  -- corrupt/unusable --> BROKEN
BROKEN
  -- Repair/Reinstall --> INSTALLING
```

Install/update never silently occurs because a chat selected an unavailable agent.

### 8.2 Authentication

```text
UNKNOWN
  -- probe --> NEEDS_AUTH | AUTHENTICATED | DEGRADED | ERROR
NEEDS_AUTH
  -- explicit method --> AUTHENTICATING
AUTHENTICATING
  -- native/adapter observation --> AUTHENTICATED
  -- cancel --> NEEDS_AUTH
  -- failure --> ERROR
AUTHENTICATED
  -- expiry/revocation/config change --> EXPIRED | NEEDS_AUTH | DEGRADED
EXPIRED
  -- reauth --> AUTHENTICATING
```

Auth state is operational observation; credentials are not replicated domain state.
The durable observation is Runtime-local and never proves more than the exact module's
reported result. The SQLite key is the exact tuple
`(agent_profile_id, runtime_id, runtime_incarnation_id, module_id, module_version,
auth_method_id)`. The row stores only a closed non-`UNKNOWN` state, generation, and
`observed_at`/`expires_at`; a missing, expired, or differently scoped row projects as
`UNKNOWN`. A new Runtime incarnation cannot inherit the prior incarnation's state.
Every completion or cancel is fenced by the generation returned to the trusted launcher
owner; stale callbacks are ignored. This row is not a Workspace aggregate, audit event,
credential, native handle, or proof that dispatch is ready.

### 8.3 Descriptor freshness

```text
ABSENT -> FRESH -> STALE -> REFRESHING -> FRESH
                         \-> FAILED
```

New Conversation/Task admission requires a fresh compatible descriptor when selected
options/configuration depend on it. Existing sessions keep their pinned descriptor digest.

## 9. Services

### 9.1 AgentRegistryService

```text
refresh_registry(force: bool) -> AgentRegistrySnapshot
list_registry(query, cursor?, limit) -> Page<AgentRegistryEntry>
get_registry_entry(registry_agent_id) -> AgentRegistryEntry
```

Pseudocode:

```text
function refresh_registry(force):
    if !force and cache.is_fresh():
        return cache.snapshot

    payload = registry_client.fetch_bounded()
    verified = validate_registry_schema_and_size(payload)

    for entry in verified.entries:
        module = AgentModuleRegistry.match(
            entry.registry_agent_id,
            runtime.os,
            runtime.architecture
        )
        project only safe descriptive distribution metadata
        annotate module support as SUPPORTED | NO_ADAPTER | UNSUPPORTED_OS

    atomically replace local cache
    return snapshot
```

Registry fetch failure leaves the last completely validated cached snapshot visible with a
stale banner, including after its freshness deadline. The cache holds one bounded snapshot
per source; successful refresh atomically replaces it. Expiry changes freshness labeling,
not retention or authority, and cached metadata never changes installed/binding/auth state.

### 9.2 AgentModuleRegistry

```text
register(module: AgentModule)
match(registry_agent_id) -> AgentModule?
get(module_id) -> AgentModule
list_supported() -> AgentModuleManifest[]
```

Pseudocode:

```text
function match(registry_agent_id):
    candidates = modules where registry_agent_id in manifest.registry_agent_ids
    require exactly one compatible highest descriptor_api_version
    if ambiguous:
        return error AGENT_UNAVAILABLE
    return candidate?
```

### 9.3 AgentLifecycleService

```text
list_installations(RuntimeId) -> AgentInstallationObservation[]
install(RegistryAgentId, DistributionId, expected_registry_revision, RequestId)
  -> AgentLifecycleOperation
check_update(RegistryAgentId) -> AgentUpdateObservation
update(RegistryAgentId, expected_installation_version, RequestId)
  -> AgentLifecycleOperation
refresh_control_descriptor(WorkspaceId, RegistryAgentId)
  -> AgentControlDescriptor
begin_auth(WorkspaceId, RegistryAgentId, AuthMethodId)
  -> AgentAuthChallenge
submit_secret(WorkspaceId, RegistryAgentId, CredentialSlotId, SecretInput)
  -> AgentAuthObservation
open_native_config(RegistryAgentId, NativeConfigTargetId)
  -> NativeConfigOpenReceipt
```

Pseudocode for install/update:

```text
function install(agent_id, distribution_id, expected_registry_revision, request_id):
    require_local_owner()
    entry = AgentRegistryService.get(agent_id)
    require entry.revision == expected_registry_revision

    module = AgentModuleRegistry.match(agent_id, runtime.os, runtime.architecture)
      or fail AGENT_UNAVAILABLE

    distribution = exact entry.distributions[distribution_id]
    plan = module.lifecycle().compile_install_plan(distribution)

    require plan contains only module-approved bounded operations
    operation = lifecycle_store.begin_idempotent(request_id, digest(plan))

    result = module.lifecycle().install(runtime_context, distribution, operation)
    observe actual installed executable/version
    persist local operation result + audit metadata
    never create AgentProfile/Binding automatically
    return result
```

Pseudocode for descriptor refresh:

```text
function refresh_control_descriptor(workspace_id, agent_id):
    require_workspace_owner(workspace_id)
    require_active_runtime_workspace_binding(EXECUTOR)

    installation = lifecycle.discover_installation()
    require installation.state in {INSTALLED, UPDATE_AVAILABLE}

    descriptor = module.lifecycle().probe_control_descriptor(
        workspace_context,
        installation
    )

    validate descriptor:
      closed schema and size bounds
      no secret-shaped fields or raw native config
      all SECRET_SLOT methods reference declared credential slots
      all LITECOWORK_SECRET_STORE slots use approved secret kinds
      session option schemas are closed and bounded
      native command/reference tokens are bounded/sanitized
      descriptor API version supported

    store Runtime-local descriptor with expiry
    publish normalized AgentProfile/RuntimeOffer observation if applicable
    return descriptor
```

### 9.4 AgentBindingService additions

```text
get_control_descriptor(AgentBindingId) -> AgentControlDescriptor
configure_binding(
  AgentBindingId,
  expected_version,
  descriptor_digest,
  non_secret_configuration,
  credential_bindings,
  default_session_options,
  RequestId
) -> AgentBinding
```

Pseudocode:

```text
function configure_binding(request):
    binding = require_same_workspace_binding(request.id)
    descriptor = require_fresh_descriptor(binding.agent_profile_id)

    require descriptor.digest == request.descriptor_digest
    validate_json(request.configuration, descriptor.configuration.fields)

    for credential in request.credential_bindings:
        slot = find_unique(descriptor.auth.credential_slots, lambda s: s.credential_slot_id == credential.slot_id)
        require slot.storage_owner == LITECOWORK_SECRET_STORE
        require SecretStore.exists_and_owned(credential.secret_ref)

    validate_session_options(
        request.default_session_options,
        descriptor.session_options
    )

    canonical = normalize_non_secret_binding_config(request)
    in one transaction:
        compare binding.version == expected_version
        update configuration/defaults/credential SecretRefs
        binding.version += 1
        append agent.binding.configuration.changed.v1
        write idempotency receipt
    return projection
```

#### 9.4.1 Native auth begin and observation

Native login UI and authentication remain owned by the native harness. LiteCowork may
launch only a method declared by the fresh trusted module descriptor and may store only
the normalized observation. The reservation and external launch are separate steps:

```text
function begin_native_auth(profile, runtime, incarnation, descriptor, method, now):
    require descriptor is fresh and method is declared as NATIVE_FLOW
    require qualified_launcher.supports(descriptor.module_id, method.id)
    in one SQLite IMMEDIATE transaction:
        if exact scoped observation is unexpired AUTHENTICATING:
            return IN_FLIGHT(existing_generation, existing_expiry)
        generation = previous_generation + 1
        write AUTHENTICATING(exact_scope, generation, now, bounded_expiry)
    launch the provider-owned flow outside SQLite with exact profile/method identity
    return STARTED(generation, bounded_expiry)

function record_native_auth_result(exact_scope, generation, module_report, now):
    require module_report maps to one closed non-UNKNOWN AgentAuthState
    update only if exact scope and generation still match AUTHENTICATING
    bound observation expiry; never write credentials or provider transcript
```

The first transaction is a short single-flight reservation, not an authentication
claim. Launch success alone remains `AUTHENTICATING`. An internal launch failure may
settle only its own generation to `ERROR`; only a trusted module result/re-probe may
establish `AUTHENTICATED`. Unsupported launcher or failed launch fails closed and can
never manufacture authentication. No external process call may be held inside the
SQLite transaction. The per-operation generation is internal to the trusted
launcher/reprobe owner; it is not an agent-supplied authority token.

### 9.5 Secret submission

```text
function submit_secret(workspace_id, agent_profile_id, slot_id, idempotency_key, request):
    principal = require_local_authenticated_owner()
    require 1 <= printable_ascii_bytes(idempotency_key) <= 200
    secret_bytes = decode_into_zeroizing_buffer(request.secret_base64)
    key_digest = SHA256(idempotency_key)  # raw key is not persisted
    fingerprint = HMAC_SHA256(
        RuntimeOsPrincipalIdentity.installation_key,
        length_prefixed(request.descriptor_digest, secret_bytes),
        domain="agent-credential-request-v1",
    )

    receipt = CredentialSubmissionStore.lookup_owner_scoped(
        workspace_id, principal, agent_profile_id, slot_id, key_digest
    )  # before mutable profile/descriptor reads
    if receipt exists:
        require constant_time_equal(receipt.request_fingerprint, fingerprint)
        if receipt.state == COMMITTED: return receipt.original_secret_ref
        return resume_pending(receipt, secret_bytes)

    descriptor = require_fresh_descriptor(agent_profile_id)
    slot = find_unique(descriptor.auth.credential_slots, lambda s: s.credential_slot_id == slot_id)
    require request.descriptor_digest == descriptor.digest
    require slot.storage_owner == LITECOWORK_SECRET_STORE
    receipt = CredentialSubmissionStore.reserve_active_owner(
        workspace_id, principal, agent_profile_id, slot_id, key_digest,
        fingerprint, slot.secret_kind, random_secret_ref_id(),
    )  # short IMMEDIATE transaction; this reservation is the authorization point
    return resume_pending(receipt, secret_bytes)

function resume_pending(receipt, secret_bytes):
    secret_ref = SecretStore.write_idempotent(
        receipt.workspace_id, receipt.secret_kind, receipt.secret_ref_id, secret_bytes
    )  # outside SQLite; same keyring account; compare existing entry before success
    return CredentialSubmissionStore.commit_and_audit(receipt, secret_ref.provider_ref)
    # short transaction; audit includes slot/SecretRef metadata only
```

The ordinary Operator JSON API MUST NOT echo the secret. Desktop IPC should use a
no-log/no-cache privileged command body with strict size limits. Credential submission
requires the shared `Idempotency-Key` header (1–200 printable ASCII bytes). The
credential write route now has CODE/SERVED durable receipt lookup, keyed request
fingerprinting, reservation, idempotent SecretStore mutation and settlement. Focused tests
cover exact replay, changed-request conflict and retry from a seeded PENDING receipt; the
seeded retry does not prove recovery across an actual daemon restart or native keyring.
The route is not a provider sign-in journey: current OpenCode and Claude Code descriptors
declare no LiteCowork-owned slot, so no credential UI is enabled. Before exposing a provider
path, qualify daemon restart and OS keyring recovery for a supported declared slot. Exact
replay returns before re-reading mutable descriptor/profile state; new requests validate the
current descriptor and Workspace owner before touching SecretStore.

**A-67 USER-DELEGATED implementation direction, 2026-11-23:** implement this with a Runtime-local `agent_credential_submission_receipts` table (SQLite v36). The receipt key is `(workspace_id, principal_id, agent_profile_id, credential_slot_id, SHA-256(Idempotency-Key))`; request equality uses only an installation-keyed HMAC of the descriptor digest and decoded secret, never an unkeyed secret digest. New operations verify active Workspace ownership and a unique fresh descriptor slot before reserving a `PENDING` row with a preallocated `secret_<64 lowercase hex>` ID. The public `SecretStore` interface remains write-only; its idempotent write accepts the reserved ID. The private OS-keyring adapter checks whether that exact account already contains the same encoded bytes, returns the same `SecretRef` if so, refuses different content without overwriting it, and does not delete after an ambiguous set error. Keyring I/O happens outside SQLite. A second short transaction commits the provider reference and one metadata-only audit row. The initial reservation is the authorization linearization point; later completion reconciles that accepted operation even if Workspace state changes in between. Exact committed replay requires the authenticated principal to remain the Workspace owner and bypasses mutable profile/descriptor state; PENDING replay may finish the same accepted write. No automatic receipt TTL is allowed. The table is excluded from Workspace backups and events. If the Runtime HMAC key or OS keyring is unavailable, the operation fails closed. Current OpenCode and Claude Code descriptors have no LiteCowork-owned credential slot; no UI control or provider sign-in is implied. This direction is user-delegated engineering authority, not Security/Storage owner ratification or native OS qualification.

### 9.6 Composer projection

```text
resolve_composer_surface(
  workspace_id,
  selected_agent_binding_id?,
  coworker_revision?
) -> ComposerAgentSurface
```

Pseudocode:

```text
function resolve_composer_surface(...):
    binding = explicit selection
           ?? coworker default
           ?? workspace default
           ?? NONE

    if binding == NONE:
        return NO_AGENT_CONFIGURED

    descriptor = get_or_refresh_control_descriptor(binding)
    if auth not AUTHENTICATED and adapter requires auth:
        return SETUP_REQUIRED preserving draft

    options = merge(
      binding.default_session_options,
      conversation explicit overrides
    )
    validate options against descriptor

    return {
      agent picker entry,
      model option if semantic_hint MODEL exists,
      reasoning/effort options if exposed,
      additional agent options in overflow,
      native input flags,
      slash commands,
      reference kinds,
      attachment/resource accept types
    }
```

Typing `/` or a declared reference trigger queries this already-bounded descriptor.
LiteCowork does not reinterpret a native command as a LiteCowork command unless the UI
visibly distinguishes the two namespaces.

### 9.7 Conversation admission

```text
function submit_conversation_turn(draft, surface_selection, idempotency_key):
    principal = authenticate_and_authorize_conversation_access()
    request = validate_and_normalize_semantic_input(draft, surface_selection)
    request_payload = canonical_payload(
      operation, workspace, conversation, deterministic message/turn ids,
      author, normalized content, resource refs, presentation preference
    )

    receipt = lookup_request_receipt(principal, idempotency_key, digest(request_payload))
    if receipt exists:
      binding = require_binding_recorded_in_committed_turn_event(receipt)
      return replay_committed_result_or_continue_only_that_turns_safe_settlement(receipt)

    # Mutable admission state is consulted only for a new idempotency key.
    binding = resolve_selected_binding(surface_selection.agent)
    descriptor = require_fresh_control_descriptor(binding)

    validate:
      binding enabled + lead_eligible
      endpoint currently eligible
      auth state acceptable
      explicit session options supported
      selected model/value still present when descriptor uses enum/catalog
      draft attachments compatible with input_surface
      native command/reference invocation valid for descriptor
      Trust/Workspace read scope

    persist semantic user message + durable ConversationTurn in OPEN
    inside the serialized transaction, stamp the message event with the actual next
      Conversation entity revision from durable state (not the route's earlier snapshot)
    reserve fresh AgentSession as STARTING with:
      binding id, endpoint id, Runtime/incarnation
      descriptor digest
      normalized configuration digest
      normalized session-option digest
      input/resource refs
    invoke native adapter outside the SQLite transaction
    after the supervisor observes exact SESSION_READY:
      revalidate host, Runtime incarnation, pinned binding, and turn version
      atomically set session ACTIVE and turn RUNNING
      attach the current session id and append readiness/status events
      store the opaque native handle only in the Runtime-local host binding
    on setup drift or startup failure:
      settle the turn with a typed failure
      preserve the user's draft and committed message
    do not dispatch the prompt before activation commits
```

A caller-supplied `agent_binding_id` is an identity assertion: it never changes the
Conversation selection. On a receipt replay it is checked against the binding recorded
with the original committed turn; a mismatch is rejected without writing. On a new request
it is checked against the freshly resolved selection.

Disabling an AgentBinding blocks new Conversation sessions and new Task planning or
Attempt sessions from using it. Existing Conversation and Task sessions remain pinned
to their admitted binding and continue under their normal lifecycle, lease, and Effect
rules. A committed `STARTING` Conversation reservation is already admitted; a later
disable or selector change does not reroute that turn or prevent activation of its exact
pinned session while its endpoint, Runtime incarnation, Workspace enrollment, and host
readiness checks still pass. Task-planning reservations follow the same admission rule:
a later disable or lead-eligibility change does not prevent that exact pinned session from
activating if its Task state, active Runtime enrollment for the Task's Workspace, host,
endpoint, and incarnation checks still pass. The activation transaction verifies the
Workspace identity and active Runtime enrollment. Workspace archival is serialized
against admission and blocked while the Task or AgentSession remains unsettled. Disabling
is an admission control; it does not cancel or stop work already in progress. A later Task
step that needs a new session may be unable to proceed until the Task's agent setup is
resolved.

Owner enable and disable transitions on an AgentBinding append an `ALLOW` AuditRecord
with the authenticated principal, binding reference, stable reason code, event correlation
ID, operation time, and digest of the non-secret transition identity. The AuditRecord,
binding projection change, domain event, and idempotency receipt commit atomically. An exact
replay returns the original receipt before current binding state is checked, including
after Workspace archival; it does not add another AuditRecord. A fresh mutation remains
rejected after archival. Rejected or rolled-back transitions add no AuditRecord. Audit data
excludes configuration values and SecretRefs.

## 10. Native command and reference namespaces

LiteCowork has its own host actions (attach Resource, create Task, schedule responsibility,
open Workbench). Native agents may also expose `/`, `@`, commands, references, modes,
or provider-specific input controls.

Rules:

- native tokens remain labeled with the selected agent;
- LiteCowork host actions use a visually separate namespace/menu;
- collisions are never silently resolved;
- changing agents recomputes the entire native palette;
- unknown/stale native commands fail before send and prompt descriptor refresh;
- history records the semantic input and selected descriptor digest, not private native
  autocomplete state.

## 11. LiteSPM boundary

LiteSPM is the package-system authority for cross-agent connectors, MCP servers, plugins,
skills, and related capability packages.

Target flow:

```text
User installs package in LiteSPM
  -> LiteSPM verifies/distributes/supervises exact package version
  -> LiteCowork Capability Fabric discovers qualified CapabilityOffer
  -> AgentCapabilityBridge asks selected AgentModule how that capability can be exposed:
       DIRECT_NATIVE_ATTACHMENT
       LITECOWORK_GATEWAY
       HOST_CONTEXT_ONLY
       UNSUPPORTED
  -> LiteCowork authorizes scoped use for Conversation/Task
  -> Agent receives only the qualified attachment form
```

The same LiteSPM package can therefore be usable from multiple agents without the user
manually installing a different copy into every harness, **when** each AgentModule has a
qualified bridge for that package/capability class.

Pseudocode:

```text
function resolve_capability_attachment(agent_descriptor, capability_offer, grant):
    require grant current
    bridge = AgentModuleRegistry
      .get(agent_descriptor.module_id)
      .capability_bridge()

    route = bridge.select_route(
      agent_descriptor,
      capability_offer
    )

    match route:
      DIRECT_NATIVE_ATTACHMENT:
        require provider can enforce the same scoped grant/effect/fencing contract
        return native attachment
      LITECOWORK_GATEWAY:
        return stable Gateway capability reference
      HOST_CONTEXT_ONLY:
        return read-only bounded context attachment
      UNSUPPORTED:
        return explicit incompatibility
```

Native-only plugins/MCP/hooks that the user already configured remain native harness
state. LiteSPM does not silently delete or rewrite them. The UI distinguishes
`Managed by LiteSPM` from `Native to <Agent>`.

## 12. Operator API target

The machine OpenAPI owns exact wire shapes. Required product operations:

```text
GET    /agent-registry
POST   /agent-registry/refresh

GET    /agent-installations
POST   /agent-registry/{registryAgentId}/install
POST   /agent-registry/{registryAgentId}/update

GET    /agent-profiles
POST   /agent-profiles/{agentProfileId}/refresh
GET    /agent-profiles/{agentProfileId}/control-descriptor

POST   /agent-profiles/{agentProfileId}/auth/{authMethodId}/begin
POST   /agent-profiles/{agentProfileId}/credentials/{credentialSlotId}
POST   /agent-profiles/{agentProfileId}/native-config/{targetId}/open

GET    /agent-bindings
POST   /agent-bindings
GET    /agent-bindings/{agentBindingId}
PUT    /agent-bindings/{agentBindingId}/configuration
POST   /agent-bindings/{agentBindingId}/enable
POST   /agent-bindings/{agentBindingId}/disable
```

Install/update/auth/open-native-config are authenticated local-Operator operations. A
future remote Operator must not receive these privileges merely by having Workspace read
access.

## 13. Events and persistence

### Replicated domain event

`agent.binding.configuration.changed.v1` is emitted when the durable Workspace binding
changes non-secret configuration, credential SecretRefs, or default session options.

Payload contains:

```text
workspace_id
agent_binding_id
aggregate_version
descriptor_digest
configuration_digest
credential_slot_ids[]           # IDs only, never SecretRef target metadata or bytes
default_session_options_digest
requested_by
changed_at
```

Installation/update/auth observations are Runtime-local operational state and do not
become Workspace domain events. Security-relevant owner actions still create AuditRecords;
AgentBinding enable and disable use the atomic transition rule in §9.7.

### Runtime-local storage

Target local operational tables/projections:

- `agent_registry_cache`
- `agent_installation_observations`
- `agent_control_descriptors`
- `agent_lifecycle_operations`
- `agent_auth_observations` (v35; exact profile/Runtime/incarnation/module/version/method
  scope, closed redacted state, generation and bounded timestamps; excluded from
  Workspace backups and domain events)

Durable binding configuration remains under the AgentBinding aggregate. Secret bytes stay
in SecretStore.

## 14. UI contract

### 14.1 Chat composer

Default visible controls:

```text
[ + ] [ Agent ] [ Model? ] [ Reasoning/agent options? ] [ Native / @ ... ] [ Send ]
```

- Agent is always explicit when more than one lead-eligible binding exists.
- Model appears only when the selected agent descriptor exposes a MODEL semantic option.
- Reasoning/Effort appears only when exposed.
- Additional options live in an agent-options popover; LiteCowork does not discard them.
- `/` and `@` autocomplete use the selected agent's current descriptor.
- Changing Agent immediately invalidates/rebuilds dependent Model/Reasoning/native
  controls. Unsupported draft attachments remain visible and block Send with an explicit
  explanation; they are not silently dropped.

### 14.2 Settings > Agent Registry

Left pane:

- live/cached ACP Registry list;
- search/filter;
- Supported / Installed / Setup needed / Update available states;
- no readiness claim from registry listing alone.

Right pane per selected agent:

1. identity and adapter module/version;
2. installation + official distribution/source;
3. update status;
4. native sign-in/account state;
5. API-key/credential slots when that adapter genuinely supports them;
6. native config targets;
7. model/session option descriptor;
8. native input surface (`/`, `@`, text/image/files/resources);
9. native extension state summary;
10. negotiated capabilities;
11. Workspace bindings/default lead;
12. diagnostics/probe timestamps;
13. adapter compatibility/update information.

If not installed, the primary action is **Install**.
If installed but unauthenticated, it is **Sign in / Configure**.
If ready, it is **Use / Set as default** or **Update** when a newer supported version is
available.

There is no separate global Providers page.

### 14.3 Local models

Settings > Local models is inventory only. A local endpoint/model appears in an Agent
Model picker only when that agent adapter exposes it as a valid native/session option.

### 14.4 Provider-scoped model and effort picker

The composer model picker is a compact control attached to one selected AgentProfile and
its active AgentBinding/account. It is not a global provider/model router. The trigger
identifies the selected agent/profile; its popover contains a searchable catalog returned
by that exact adapter/AgentControlDescriptor, one selected option, a provider-declared
default marker where supplied, and a secondary Effort/Reasoning row only when the selected
model descriptor exposes supported values.

The descriptor is the source of truth for model IDs, display labels, default selection,
effort values, model capabilities and option revision. UI does not infer model capabilities
or create generic Low/Medium/High levels. Provider-specific modes remain separate controls
and appear only when the exact adapter declares them. Account changes are explicit; models
from a different account/provider are never silently mixed into the current list.

A selection is stored as an exact provider model identifier plus descriptor revision and
scoped AgentBinding/profile reference. The adapter validates it again when admitting the
next Conversation turn or Task Attempt. A selection changes future admissions/new
sessions only; it cannot rewrite a running native session or provider-wide native config.
If the descriptor is stale, unavailable or incompatible, preserve the draft and previous
committed selection, disable the stale option, and offer a qualified refresh path.

For Task creation, the user first selects an eligible Coworker/AgentBinding; any model or
effort override is subordinate to that binding and its descriptor. A last-used local
preference may preselect but is not authority. Task admission still checks the current
Workspace, enabled binding, descriptor freshness, eligibility, grants and Runtime.

The exact OpenBot comparison is pinned in
[OPENBOT-REFERENCE-IMPLEMENTATION-STUDY.md](OPENBOT-REFERENCE-IMPLEMENTATION-STUDY.md).
It is a profile-specific picker reference, not evidence that LiteCowork's descriptor or
send path is implemented. Feature 002 currently has descriptor read/refresh gaps and
provider execution mismatch; do not surface an active picker until an exact native
Conversation/Task path is qualified.

## 15. Failure and recovery

| Failure | Required behavior |
|---|---|
| Registry offline | Use bounded cached metadata with stale label; installed agents remain usable |
| Installer interrupted | Lifecycle operation records UNKNOWN/FAILED; re-probe actual install before retry |
| Agent updated outside LiteCowork | Version/config digest drift invalidates descriptor; refresh before new admission |
| Native auth expires | New admission blocks with setup-needed; active work follows adapter/provider settlement rules |
| API key rejected | Secret stays private; auth state becomes ERROR/NEEDS_AUTH; do not echo key |
| Model removed | New session override rejected; draft preserved |
| Native command removed | Refresh descriptor; do not send stale command as plain text unless user explicitly chooses |
| Descriptor expires mid-session | Existing session remains pinned; new session/continuation revalidates |
| LiteSPM package unavailable | Capability attachment fails explicitly; native unrelated harness functions remain usable |
| Adapter/module too old | Show “Adapter update required”; never fake unsupported features |
| ACP Registry has agent but no module | Show “Adapter not yet supported”; do not execute registry-provided arbitrary install/auth logic |

## 16. Security requirements

- Registry descriptions, package names, URLs, commands, model labels, native command
  descriptions, and provider output are untrusted input.
- Agent modules define bounded executable/install/auth actions; registry metadata does not.
- Secret submission endpoints are no-store, no-log, size-bounded, local-owner only.
- Account labels must be sanitized and optional.
- Native config paths/locators are Runtime-private and excluded from replication/backups.
- `open_native_config` resolves a module-known target ID; the caller cannot provide an
  arbitrary filesystem path or shell command.
- Update/install subprocesses run under a dedicated lifecycle policy and cannot inherit
  arbitrary daemon environment variables.
- Agent setup never grants Workspace/Task authority by itself.
- Enabling a binding remains a separate owner authorization step.

## 17. Required research/qualification before implementation acceptance

These are named gates, not assumptions:

1. **ACP Registry distribution contract:** exact fields, update/version semantics, cache
   headers, integrity/signature guarantees, and installation metadata supported by the
   current published registry.
2. **ACP authentication methods:** exact protocol support for auth method discovery,
   browser/device-code/API-key flows, cancellation, expiry, and account observation.
3. **Per-agent adapters:** Codex, Claude Agent, OpenCode, Antigravity CLI, Cline, and any
   launch-critical agent require a version matrix of install, update, auth, model/session
   options, `/`, `@`, native resources, extensions, stop/quiescence, and config drift. The
   agent roster and each entry's proposed adapter path are recorded in
   [`archive/legacy-implementation-c7e9c05/AGENT-PORTFOLIO-2026-10-21.md`](archive/legacy-implementation-c7e9c05/AGENT-PORTFOLIO-2026-10-21.md).
4. **SecretStore UX:** OS keychain behavior on Windows/Linux, zeroization boundary,
   crash/log leakage tests, and migration/backup behavior of SecretRefs.
5. **Native command discovery:** determine which agents expose a machine-readable command
   catalogue versus requiring a native passthrough/picker.
6. **Native reference semantics:** verify how each harness represents file/resource/agent
   mentions; do not infer support from documentation screenshots.
7. **Install/update safety:** official package source verification, rollback, concurrent
   installs, partial update recovery, administrator prompts, and Windows/WSL placement.
8. **LiteSPM bridge matrix:** which package classes can be attached natively per agent,
   which require Gateway mediation, and which are unsupported.

## 18. Required CODE / SYSTEM / USER tests

### CODE

- registry schema/size/duplicate ID/pathological metadata;
- module matching ambiguity;
- install plan cannot execute untrusted registry command text;
- auth state transitions;
- secret bytes absent from events/logs/API response/config JSON;
- configuration closed-schema validation;
- credential slot ID and SecretRef ownership validation;
- descriptor expiry/drift;
- model/reasoning option dependency on selected agent;
- unknown option rejection/no silent substitution;
- native command/reference sanitization and stale selection rejection;
- changing agent clears incompatible dependent options;
- binding configure optimistic concurrency/idempotency;
- active AgentSession provenance remains pinned after binding edit;
- LiteSPM capability attachment route cannot widen Grant authority.

### SYSTEM

For every launch-critical agent/version/OS:

- install from missing state;
- update from supported older version;
- failed/interrupted install and recovery;
- native sign-in success/cancel/expiry;
- secure API-key slot if supported;
- native config remains unchanged except explicit native/user action;
- model/session option list compared with the native harness;
- `/` and `@` behavior compared with native harness;
- image/file/resource acceptance compared with native harness;
- external native configuration change invalidates descriptor;
- one LiteSPM-managed capability used through every claimed compatible agent route;
- restart/reprobe without secret or locator leakage.

### USER

Owner acceptance must demonstrate:

1. choose an uninstalled registry agent -> install -> sign in/configure -> create binding;
2. switch Agent in composer and observe Model/Reasoning/`/`/`@` controls change;
3. perform one native action that is available in the original harness and verify it was
   not lost in LiteCowork;
4. configure an API key through the appropriate native/secure path without exposing it in
   chat/logs;
5. update an agent and verify LiteCowork refreshes capabilities instead of using stale UI;
6. use one LiteSPM-managed connector/MCP/skill from two different compatible agents;
7. disable a binding and prove new work cannot silently fall back.

## 19. Implementation decomposition

The implementation plan MUST split this contract into reviewable stories:

1. AgentModuleRegistry + registry cache.
2. Generic installation observation and module matching.
3. Install/update lifecycle operation framework.
4. AgentControlDescriptor + descriptor validator.
5. Auth state/method framework + native auth handoff.
6. Secret credential-slot flow.
7. AgentBinding configuration/default-session-option schema and storage.
8. Operator APIs/Tauri bridge.
9. Agent Registry UI.
10. Composer agent/model/reasoning/native surface.
11. Native command/reference projection.
12. Descriptor-drift/session-admission enforcement.
13. LiteSPM cross-agent capability bridge qualification.
14. Per-agent conformance packs and real-provider acceptance.

No story may claim “supports agent X” merely because it appears in the ACP Registry or its
binary is installed.


## Unified composer preset rule

Agent selection remains the root composer control in every work intent. Code task,
Research, Work with files and similar launch presets may preconfigure host-level defaults,
but they do not replace AgentControlDescriptor or create a second composer protocol.

Agent-native sign-in/provider configuration remains AgentModule-owned. App/connector OAuth
from [Connectors & Workflows](CONNECTORS-WORKFLOWS.md) is a separate ConnectionService
concern; never mix an Agent provider key with a Gmail/Calendar/Slack Connection simply
because both appear in Settings.

## V1 detailed design integration — 2026-10-12

The editor and local control functions required for true native parity are in NATIVE-COMPOSER-LLD.md. The descriptor governs native slash/custom collision, @ file/agent mentions, model/reasoning/mode and per-agent compatibility. Native command execution must occur through the faithful harness adapter, not string execution in React. Cross-agent switches preserve text/attachments and invalidate owner-specific tokens; qualification is per exact OS/harness/version.

## Agent card, auto-discovery and logo qualification — V1

[V1 Agent Discovery & Catalog LLD](V1-AGENT-DISCOVERY-AND-CATALOG-LLD.md) extends the AgentModule discovery/observation UI with distinct DETECTED, INSTALLED, CONFIGURED, AUTHENTICATED and READY axes; versioned safe multi-OS/WSL/PATH/package probes; user-picked exact path only as fallback; offline reviewed logos/attribution; and accessibility/repair actions. An OAuth account, ACP registry record or routing-gateway model catalog never proves that a native agent binary is installed or qualified. Native config is preserved and not silently modified; actual session/model/command support still requires provider conformance. TLM-013–023 are target tests.

## Hosted agent providers — V1

The agent surface has **two axes**, and a Task may use either.

- **Axis A — local harness module.** LiteCowork launches a versioned local binary
  (`AgentModule` + `AgentControlDescriptor`), owns the session, and owns the workspace. The
  roster in
  [`archive/legacy-implementation-c7e9c05/AGENT-PORTFOLIO-2026-10-21.md`](archive/legacy-implementation-c7e9c05/AGENT-PORTFOLIO-2026-10-21.md)
  covers this axis.
- **Axis B — hosted agent provider.** The owner connects a provider account, and the
  provider runs the agent **in the provider's own environment**. LiteCowork never launches
  its binary, never holds its session internals, and never treats provider state as local
  authority. This axis is the one most users actually buy, so it is V1 scope.

A hosted agent provider is reached only through the existing `Connection` /
`ChannelBinding` / `CapabilityGrant` machinery, with these additional rules:

1. **Account and credential ownership.** The provider account is a `Connection`. Provider
   credentials are `SecretRef` with placement `CLOUD_AVAILABLE` (LiteCowork holds a
   Task/Attempt-scoped `SecretLease` and delivers the bytes only to the provider
   boundary) or `EXTERNAL_AGENT_OWNED` (LiteCowork never copies or leases the credential
   and the agent's own session owns it). A provider key is never mixed with an unrelated
   `Connection` credential.
2. **Authorization.** `TrustService.authorize` still decides every step, in the documented
   order, and the default stays DENY when a fact is unknown. The provider is an
   untrusted peer: it does not decide, approve, or widen scope. An approval binds the exact
   action, target, and provider capability.
3. **Egress.** The brokered egress policy applies to the provider endpoints exactly as it
   applies to any other external dependency: an explicit destination/protocol exception per
   provider capability, DNS pinning and revalidation, redirect caps, no arbitrary
   agent-supplied URLs, and no metadata/private-range destinations. Context that leaves the
   device (workspace content, prompts, diffs) is a **disclosed owner-approved boundary**,
   recorded per provider capability; the provider's own retention is disclosed, not
   assumed.
4. **Effects and reconciliation.** A hosted agent's edits are not Core effects by default.
   They land only as `Artifact`/`Resource` revisions with digests, and as `Effect`/
   `Evidence` only where the provider exposes an **equivalent contract** (session identity,
   file/patch results, and effect receipts we can reconcile). Where the provider exposes no
   equivalent contract, the run's outcome is **unproven** and the UI, the ledger, and the
   Task status must say so — the same rule that already applies to direct native agent
   effects.
5. **Provider-private state.** Provider session identifiers, remote workspaces, and
   provider URLs stay provider-private. LiteCowork stores an opaque, non-secret binding
   reference and a digest, exactly as it does for `channel_reply_targets` and provider
   input bindings. The provider's own sandbox is not a LiteCowork `Environment`, and its
   side effects are not silently imported.
6. **Qualification.** Support is claimed per exact **provider × capability × plan/OS**, not
   per agent brand, and never from a marketing page or a chat completion test. The
   qualification matrix carries a hosted-provider axis next to the local-harness axis.
7. **Not post-V1.** This is *using someone else's cloud* from the desktop product. It is
   distinct from the post-V1 cloud work, which moves **our Runtime** into the cloud
   (`E11-S01`..`E11-S05`) and adds pairing, replication, fencing, and handoff.

Rule of thumb for implementers: if LiteCowork can start it, it is Axis A; if the provider
starts it, it is Axis B. Both must satisfy the same Trust, egress, secret, and effect
truthfulness rules.


## December 12 review — proposed checks

Discover shows installed, authenticated, connected, Chat-ready and Task-ready independently. Matchmaker returns explanations and exclusions after filtering by current execution profile. Connect the existing advisory engine to an authenticated read projection. A selection still needs fresh admission. An OAuth callback updates only its originating binding.

See [Account eligibility and consumption](USAGE-ENTITLEMENT-GRAPH-LLD.md).


## December 12 implementation review

Recheck descriptor digest and expiry before dispatch. Re-probe after a host configuration change. See [delivery details](V1-BYOA-ROUTES.md).

## Personal work review (2026-12-12)

Qualify each operation per agent and account. Generated tools and taught Skills require isolated review, installation evidence and fresh grants. See [workload coverage](PERSONAL-WORK.md) and [implementation and acceptance](PERSONAL-WORK-LLD.md). Proposed changes retain existing release scope.
