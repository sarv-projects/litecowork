# Environment Fabric LLD

## Definition

Runtime is the LiteCowork daemon. Environment is the substrate in which an Attempt acts.

A Runtime may host many Environments.

## Provider contract

```text
interface EnvironmentProvider {
  probe(ProbeRequest) -> EnvironmentProviderCapabilities
  create(EnvironmentSpec) -> EnvironmentHandle
  attach(EnvironmentHandle) -> EnvironmentDescriptor
  execute(EnvironmentHandle, ExecutionRequest) -> ExecutionHandle
  expose_file(EnvironmentHandle, ResourceRef, FileExposureSpec) -> ExposedPath
  expose_port(EnvironmentHandle, PortExposureSpec) -> ExposedPort
  checkpoint(EnvironmentHandle, CheckpointSpec) -> EnvironmentCheckpoint?
  restore(EnvironmentCheckpoint, RestoreSpec) -> EnvironmentHandle?
  destroy(EnvironmentHandle, DestroySpec) -> Ack
}
```

## EnvironmentSpec

```text
EnvironmentSpec {
  class
  runtime_id
  owner_workspace_id
  lifetime: ATTEMPT | TASK_RETAINED | WORKSPACE_PERSISTENT
  owner_task_id?       # required for ATTEMPT / TASK_RETAINED
  attempt_id?         # required for ATTEMPT once bound
  owner_coworker_id?  # required for COWORKER_PRIVATE
  owner_principal_id? # required for USER_SHARED
  sharing_scope: ATTEMPT_PRIVATE | TASK_SHARED | COWORKER_PRIVATE | WORKSPACE_SHARED | USER_SHARED
  isolation
  resource_limits
  budget_ceiling
  budget_enforcement_policy: REQUIRE_PROVIDER_ENFORCED | ALLOW_HOST_MONITORED
  filesystem
  network_policy
  secret_leases[]
  source_resources[]
  ttl?
  cleanup_policy
}
```

`lifetime` controls how long the substrate may exist; `sharing_scope` controls who may
reuse it. Admission enforces these owner bindings:

| Sharing scope | Required owner | Reuse boundary |
|---|---|---|
| `ATTEMPT_PRIVATE` | Task + exact Attempt | That Attempt only; never reused by replacement Attempt |
| `TASK_SHARED` | Task | Read-only Task-planning Environment pinned to one TaskSpec revision and Resource set; execution sharing is not permitted in V1 |
| `COWORKER_PRIVATE` | Same-Workspace Coworker | Tasks pinned to that Coworker; workspace-persistent retention only |
| `WORKSPACE_SHARED` | Workspace | Eligible Tasks in that Workspace |
| `USER_SHARED` | Principal | Reserved for a user-level owner/attachment contract; provision and cross-Workspace mounting are unavailable in v1 |

Share scope is not an authorization grant. Every new Attempt receives current capability
grants, Effect policy, budget admission, and an Environment attachment. A browser's
persisted authentication does not transfer input control: one `EnvironmentControlLease`
owner acts at a time. Parallel code writers default to private worktrees/overlays. A
shared writable base requires an explicit provider write lease or deterministic merge
workflow. A stale/missing provider handle, Runtime incarnation, auth state, or freshness
observation prevents reuse until revalidated.

Task planning and execution use distinct Environment identities. A planning session uses
a Task-owned `TASK_SHARED` / `TASK_RETAINED` Environment with read-only filesystem access,
bound to the current TaskSpec revision, Workspace, pinned Resources and Runtime
incarnation. Its public Environment ID may be stored on the AgentSession; attestation
details and provider handles remain in Runtime-private incarnation-scoped storage. An
execution, delegated-child or verifier Attempt is admitted only with a newly prepared
`ATTEMPT_PRIVATE` Environment owned by that exact Attempt. Planning and prior Attempt
Environments are never reused.

The provider/Attempt boundary has two distinct launches. Before the short admission
transaction, Runtime first persists a private, owner-only preparation-journal record, then
starts a trusted fixed-identity idle supervisor inside the requested OS scope. The
supervisor applies the exact mounts, namespaces, limits and network policy and runs only
bounded built-in enforcement probes. It does not start the native harness, agent tools,
credentials, session or user code. Runtime derives the attestation from the live held scope,
rechecks its process-start identity and policy/input digests immediately before admission,
then commits Environment metadata and the appropriate Session/Attempt/lease reservation.
Only a resolved durable receipt permits a one-time private handoff that starts the native
provider/harness inside that same held scope. If the provider cannot preserve that exact
scope across the commit boundary, admission fails closed; a detached capability probe or
a short-lived test scope cannot attest the later worker's Environment.

The preparation journal is a Runtime recovery aid, not an Environment aggregate, public
event, Operator projection, backup item, credential store or authority source. It records
the proposed owner identities, current/predecessor Runtime incarnation, normalized config
and input digests, and an exact provider-scope reconciliation identity; it contains no
native credentials. The journal is durably written before provider creation and is removed
only after a confirmed handoff or observed cleanup. On startup, Runtime reconciles each
entry against the idempotency receipt and exact provider/process identity. A committed
entry follows ordinary prior-incarnation Attempt recovery; an uncommitted entry is cleaned
only after exact provider identity and quiescence are observed. Unknown identity,
quiescence or journal integrity retains a typed blocker and prevents replacement admission.
Never clean up by PID or process name alone. If admission storage may have committed, query
the original receipt before launching or destroying the scope.

Storage's nullable AgentSession `environment_id` supports historical and Conversation rows;
the Task admission owner must require a valid non-null binding for every new Task-scoped
session before native provider/harness start.

Creation requires a provider request ID and explicit Workspace authorization. ATTEMPT
and TASK_RETAINED require an owner Task in the same Workspace; WORKSPACE_PERSISTENT has
no owner Task and is admitted through an explicit Workspace resource action. Execution
still names the using Task/Attempt and receives fresh scoped authority. A persistent
Environment's provision-time `secret_leases[]` are short-lived allocation credentials,
not retained connector tokens or grants inherited by later work. `REQUIRE_PROVIDER_ENFORCED`
blocks provisioning unless the provider enforces the requested cost cap. The explicit
`ALLOW_HOST_MONITORED` policy is monitor-only and can overshoot when the host is offline,
suspended, or the provider reports charges late; the UI states that limitation before
confirmation. An `UNAVAILABLE` estimate/enforcement state never appears as a guaranteed
ceiling. Persistent Environment cost and wall-time ceilings are cumulative from creation
and do not reset on a schedule. Budget usage is attributed to the Environment and, when
applicable, separately to each using Task; unknown or stale observations remain unknown.
Cost comparisons require the pinned budget currency; v1 performs no implicit FX
conversion. At the limit, admission of new uses stops. EnvironmentManager requests a
safe checkpoint/suspend and reconciles in-flight Invocations and Effects; unresolved
Effects block destructive cleanup. A provider-enforced cap remains active while the
Runtime is offline. A host-monitored threshold may be exceeded during a disconnection and
must not be described as a hard cap.

For v1, `budget_ceiling` and `budget_enforcement_policy` are immutable after successful
provisioning; there is no in-place top-up, reset, or budget-change API. At `LIMIT_REACHED`,
the Environment stops admitting new uses and follows the safe checkpoint/suspend path.
Current consumers are told which Task/Step is blocked. They may select another already
eligible Environment or explicitly provision a replacement through the normal preview
and approval flow. A replacement is a different Environment: LiteCowork does not assume
that provider process state or private filesystem contents can be cloned. Reuse requires
explicitly resolving the needed files/state as Resources or Artifacts and admitting a new
Attempt with fresh grants, leases, and budget checks. Existing Attempt bindings never
silently change.

## Isolation

```text
IsolationSpec {
  filesystem: SHARED_READONLY | PRIVATE_COPY | WORKTREE | CONTAINER_FS | VM_FS
  process: HOST | NAMESPACE | CONTAINER | VM | REMOTE
  network: NONE | RESTRICTED | DEFAULT | CUSTOM
  write_scope: ResourceScope
}
```

Host delegation should default to isolated write scope when two workers can modify related resources.

## Built-in provider classes

### LocalWorkspace
Direct local workspace for owner-controlled files and device resources. It may be
`LOCAL_BOUND`, but a host directory or process working directory is not a security
boundary. A `LocalWorkspace` with `process: HOST` must not be admitted for an external
Agent that can read or write files unless a separately qualified OS containment provider
enforces the requested filesystem, process, and network restrictions.

### Local Task execution isolation

The desktop V1 native-agent path uses a Task-scoped Environment prepared from exact
`PinnedResourceRef`s. The host working directory, Git root, or Git worktree alone is not
containment: a child process may still read the user's home directory, follow a symlink,
or start a descendant that continues writing after the parent exits. `GitWorktree` provides
change isolation and mergeability; it does not by itself provide read isolation or
process-tree fencing.

Before an AgentSession or Attempt can start, the selected provider must return a
Runtime-local, non-secret `IsolationAttestation` bound to the Environment ID, Task ID,
Attempt/session admission, current Runtime incarnation, provider archive/legacy-implementation-c7e9c05/version,
OS build, and normalized isolation policy digest. It records observed enforcement for:

```text
readable roots       exact staged input roots plus explicitly allowed runtime files
writable roots       separate bounded Attempt output/work roots
network              NONE or the exact policy-enforced allowlist
process containment  provider-owned process group/job/container boundary
resource limits      enforced limits or explicit unsupported/unknown results
```

The provider resolves each source only by its exact Workspace/Resource/revision/digest
pin. It verifies bytes against the pinned digest before exposure, rejects missing, stale,
foreign, duplicate, traversal, and symlinked inputs, and presents source inputs read-only
under the enforcing OS boundary. Outputs and generated files go to a distinct bounded
writable root. The provider must not mount a home directory or ambient Workspace path.
For the Linux Bubblewrap provider, these writes live on one size-capped sandbox-private
`/workspace` tmpfs that also backs the worker's `/tmp`; the exact staged input tree is
mounted read-only below it. The cap comes from the admitted `EnvironmentConfig` storage
limit and is enforced by tmpfs, not inferred from a post-run scan. The host staging/output
directory is used only as a trusted launcher working directory and is never bind-mounted
into the worker. A positive cap that cannot be applied or observed fails closed. Any
candidate intended to become a durable proposal must enter through the managed Resource
revision lifecycle; the transient scratch tree is not itself a committed Artifact or
Effect payload.

**Feature 005 Linux quota observation refinement (USER-DELEGATED, 2026-11-25; package
revision 1.1 remains IN_REVIEW):** the configured `storage_bytes` is a maximum. The
Bubblewrap command builder rounds that value down to the kernel page size before mounting and fails closed
when the effective capacity would be zero. Its trusted inner runner receives the exact
effective value, checks `/workspace` filesystem type and capacity with `fstatfs`, verifies
that output/home/tmp aliases share the same tmpfs device, checks writable locations with
small removable canaries, and requires root and staged-input create attempts to fail with
`EROFS` before held readiness. The provider does not fill a production-sized tmpfs to force
`ENOSPC`, because tmpfs allocations consume memory and can trigger the Attempt's memory
limit. `ENOSPC` is tested in a separate disposable small-cap scope; same-scope live
readback remains required for provider attestation. This is a private provider detail and
adds no public Operator/wire API, event, Environment state or authority. The scope-gate
probe is CODE only and has no production Task Runtime caller yet.

For Feature 005, the current revision 1.1 implementation proposal starts a
trusted inner runner as the Bubblewrap command. The native harness writes one candidate to
the fixed `/workspace/outputs/proposal` path on the same bounded tmpfs. The runner becomes
a child subreaper, prevents the untrusted child from reading the runner's own `/proc`
descriptors, waits for the harness and reparented descendants, opens only that regular file
without following symlinks, enforces the accepted Step byte limit, and emits one
versioned, length-framed payload over the existing scope stderr pipe. The harness retains
its native stdin/stdout protocol; harness stderr is separately framed as logs. The Runtime
may parse the candidate frame into a bounded transient buffer, but it returns bytes to
Task Runtime only after the exact process scope reports recursive cgroup-v2
`populated 0` and the direct launcher is reaped. No host output/staging directory or
candidate socket is exposed. The candidate frame contains no host path, target path,
ResourceRef, digest or authority. Runtime computes the content digest and persists the
bytes as an immutable Resource revision with `created_by_attempt` provenance. This capture
is data only and does not issue Trust authority or create an Effect. As of 2026-11-18,
lower-level CODE exists for the Bubblewrap `--cap-drop ALL` launch plan, the trusted
scope-gate runner, fixed-path bounded file reading and the versioned stderr frame format.
The daemon also has CODE for mapping a ready current-incarnation Attempt-private
Environment and exact staged Resource pins into the supported Bubblewrap launch spec,
including fail-closed resource-limit conversion. Five mapper and three capture-session
tests pass on WSL Ubuntu 24.04, and the staging crate passes 38 tests. The private capture
session starts a mapped Bubblewrap scope, retains native harness stdin/stdout, drains the
separate bounded candidate channel concurrently, and releases bytes only after recursive
cgroup quiescence and direct-launcher reap. Timeout before a known exit result retains the same session for retry; a nonzero exit drains/discards its frame and remains terminal on retry. Cancellation discards output after bounded kill-and-wait. These are CODE tests using a
fake process scope, not a real provider run. A separate opt-in WSL Bubblewrap integration
test launches the locally built scope-gate runner as PID 1, blocks the child from forging
a candidate frame, and waits for a delayed reparented descendant before collection. It
bypasses `ManagedScope` and systemd/cgroup supervision, so it does not exercise the daemon
capture helper or establish provider quiescence. A second opt-in WSL Bubblewrap test runs
the production `prepare_bubblewrap_command` output directly, reads back its fixed 1 MiB
`/workspace` tmpfs cap, writes through both `/workspace/outputs` and the in-sandbox `/tmp`
symlink, and observes `ENOSPC` when both paths consume the shared quota. This exposed and
fixed a prior invalid host-side `--bind /workspace/tmp /tmp`; it still does not test mapping
an admitted Environment's configured storage limit, `ManagedScope`, systemd/cgroup, or the
managed provider. The helper has no production Task Runtime caller and creates no attestation
or Resource. Attestation and candidate-to-Resource flow remain TARGET; capture is not
integrated and file dispatch is unavailable until provider integration and native Linux
evidence are complete. The 2026-11-19 T01 cross-check found that this capture helper cannot
attest before Attempt admission because it launches the candidate-producing harness. Source
now has a CODE-level `--held-attempt-runner` protocol that announces readiness inside the
requested Bubblewrap namespace and blocks before native harness creation until a one-shot
signal; its builder, protocol and no-retry helper tests pass. The runner now checks the
same-scope tmpfs type/capacity, writable aliases, root/input `EROFS` behavior and small
write canaries before readiness. A Linux process-scope identity capture/recheck primitive
observes host launcher boot/start identity, exact cgroup membership/directory, executable
inode, UID and resource limits. A daemon-private adapter now persists the captured unit,
PID, start ticks and digest in the journal's existing `HeldProviderScopeIdentity` shape,
then reloads the `ScopeHeld` record and rechecks that exact identity before admission. Three
fake-scope tests cover the adapter's persistence, pre-admission phase gate and changed-identity
refusal; they do not exercise a live managed scope or close a race with an admission
transaction. The adapter is still not called by Task preparation.

A separate `RuntimeLocalPreparationJournal` has CODE for private durable intent/phase/receipt
records and fail-closed recovery classification. Reads are capped at 16 KiB, use no-follow
regular-file opens, validate Unix owner/private mode and canonical Attempt-key filenames, and
phase updates serialize across processes. The native-Windows journal filter passes 6/6; the
WSL Ubuntu 24.04 filter passes 7/7, including oversized-entry, cross-process lock and Unix
symlink denial regressions. The journal and provider adapter are not wired before provider
creation or into startup recovery. Bubblewrap namespace/mount/network probes, exact SQLite
receipt resolution, full attestation, Attempt admission and restart reconciliation remain
absent; the contract remains IN_REVIEW, and no current attestation or qualification claim is
made.
Import limits apply before extraction or copying; an unsupported format is rejected or
exposed as opaque bytes, never silently treated as parsed content.

For the first mediated file replacement (Feature 005 B-18), a host path string is not an
Environment capability. Runtime resolves the WorkspaceRoot's private local identity
binding and opens the root before constructing an opaque, process-local handle plus a
validated relative path. The code uses Linux descriptor-relative `openat2` resolution and
Windows handle-relative no-reparse operations; the Windows replacement path requires an
optional narrowly scoped root handle and NTFS, and fails closed if either is unavailable.
Neither implementation turns a Task-supplied path into a new host root. The file primitive
has focused CODE tests, but it is not wired into a Task Environment/provider or mediated
dispatch. It does not attest Environment isolation and does not grant write authority.
Trust and the committed dispatch transaction remain required, and Windows Task execution
remains unavailable until B-35 qualifies.

> **Implementation boundary (2026-12-06):** User-mode B-35 Windows isolation primitives (zero-capability AppContainer + hardened Job Object limits) have landed in `crates/windows-local-security/src/appcontainer.rs` (**42/42** `windows-local-security` unit tests passing), alongside handle-relative no-reparse root scanning (`local_filesystem.rs`). However, the daemon `prepare-isolation` route on Windows remains unwired and returns `503` until full B-35 provider attestation and packaged denial evidence qualify.
>
> **Live observation (2026-12-14, this Windows host):** `probe_windows_isolation_provider` now OBSERVES each dimension instead of cfg flags (cached per process): Job Object spawn+quiescence, staging DACL, AppContainer filesystem canary (positive control inside granted scratch + denial outside), AppContainer network denial (parent positive control + accept-thread HTTP 200; child `curl` exit 7). Observed: `job=true dacl=true fs=true net=true`; `prepare_windows_attempt_staging` attestation mirrors the probe exactly (ENFORCED only where observed), so the admission proof can now be issued from this provider on this host. The `prepare-isolation` route's Windows branch is now wired (journal intent + persisted observed attestation, 200; foreign-workspace denial writes nothing — route tests 2/2). This does **not** qualify B-35 or lift the Windows planning/dispatch gate. **Packaged evidence (2026-12-14, fresh release binary):** happy prepare 200 ENFORCEDx4 with on-disk attestation+journal files; foreign workspace 403; malformed task id 400; force-stop + restart READY and fresh-idempotency re-prepare 200 under the new incarnation (same-idempotency replay across incarnation conflicts in the journal by design). **Gate decision (implementation ruling, register B-35): the dispatch blocker remains** because the planner host process is not yet spawned inside the AppContainer+Job boundary (attestation covers staging + probe children, not the OpenCode host process); lifting requires the contained planner spawn first.
>
> **Contained transport (2026-12-14):** ACP-stdio contained spawn is implemented and proven (`spawn_zero_capability_appcontainer_piped` + `AcpSubprocessHost::spawn_contained`; mock ACP planning turn round-trips inside a zero-capability container, incl. stop + profile deletion). OpenCode HTTP cannot cross the zero-cap loopback boundary (connect denied, curl exit 7) and loopback exemption requires elevation, so the OpenCode host path stays uncontained and the gate stays closed. Re-decide when an ACP row qualifies (P0-02) or an HTTP-over-pipe broker lands.

Runtime-local evidence is represented as bounded typed values, stored only in the private
incarnation-scoped binding store and never in domain events, aggregate snapshots, backups,
Operator projections, Agent prompts, or Task packets:

```text
IsolationAttestation {
  environment_id: EnvironmentId
  workspace_id: WorkspaceId
  task_id: TaskId
  runtime_id: RuntimeId
  runtime_incarnation_id: RuntimeIncarnationId

  provider_kind: string
  provider_version: string
  operating_system: string
  operating_system_build: string

  normalized_policy_digest: Sha256Digest
  pinned_input_set_digest: Sha256Digest
  readable_root_set_digest: Sha256Digest
  writable_root_set_digest: Sha256Digest

  filesystem_enforcement: ENFORCED | NOT_ENFORCED | UNKNOWN
  process_tree_enforcement: ENFORCED | NOT_ENFORCED | UNKNOWN
  network_enforcement: ENFORCED | NOT_ENFORCED | UNKNOWN
  resource_limit_enforcement: ENFORCED | NOT_ENFORCED | UNKNOWN

  observed_at: Timestamp
  expires_at: Timestamp
}

QuiescenceObservation {
  environment_id: EnvironmentId
  runtime_id: RuntimeId
  runtime_incarnation_id: RuntimeIncarnationId
  execution_identity_digest: Sha256Digest
  process_scope_digest: Sha256Digest

  result: QUIESCENT | UNKNOWN
  observed_at: Timestamp
}
```

Provider adapters do not return raw filesystem paths in these attestations. The Runtime
checks that every required enforcement field is `ENFORCED`, the attestation is current,
and its policy/input digests match the admission request. A quiescence observation is
accepted only for the current Environment/Runtime incarnation and exact private execution
identity; a different or expired observation cannot release a writer fence. `NOT_ENFORCED`
is an observed rejection, while `UNKNOWN` preserves uncertainty. Neither is coerced to
success.

`IsolationAttestation` is operational evidence, not a Grant, CapabilityActivation,
ExecutionLease, or authorization. It is held in Runtime-local private state and cannot be
supplied by an Agent or Operator request. `UNKNOWN`, `UNAVAILABLE`, a version mismatch,
or a provider that cannot prove the requested restriction fails admission closed. Native
agent permissions, hooks, plugins, MCP, and subagents remain intact, but their effective
access is still constrained by the OS boundary and LiteCowork Gateway. A native direct
capability that bypasses required Trust/Effect controls remains unavailable for that
Attempt; prompt instructions and adapter configuration are not substitutes for operating
system enforcement.

Provider stop/cancel acknowledgement is not proof that descendants have stopped. Before
releasing a writer lease, settling an Attempt as safely stopped, reusing a writable root,
or destroying an Environment, the provider must return a current-incarnation
`QuiescenceObservation` tied to the provider execution identity. Only a positive
`QUIESCENT` observation permits those transitions. `UNKNOWN`, timeout, lost provider
identity, or a Runtime restart leaves the Attempt/environment fenced and blocks replacement
writers until recovery revalidates process identity or the owner resolves the blocker.

Local containment is qualified separately by supported OS and implementation mechanism.
An OS/provider combination that has not passed the adversarial system cases is reported as
unavailable and cannot run native Task work. It may still support owner-only file
management and read-only preview. Linux qualification does not imply macOS or Windows
support.

### GitWorktree
Creates an isolated Git worktree pinned to a base commit/branch. It isolates Git changes
and supports deterministic review/merge, but it is not a filesystem or process security
boundary. Native-agent execution still requires an independently qualified OS containment
provider and exact read/write root enforcement.

**Attempt-private worktree target (A-127):** when an admitted Task Attempt is based on a Git
Workspace, Environment preparation may create a detached worktree at the exact accepted
base commit and bind that worktree to the exact Task/Attempt/Runtime incarnation. Parallel
Attempts receive distinct directories and refs. The provider records the base commit and
worktree identity in its private attestation/receipt; it does not infer the base from the
current branch after admission. Workbench Diffs read the resulting exact base/result
revisions. The host alone owns merge, branch promotion, discard and cleanup. Cleanup waits
for positive current-incarnation process quiescence and resolved Task/Effect state.

A normal linked Git worktree may share repository objects and common metadata with the
source repository. It is therefore a change-management convenience, not a boundary against
malicious Git operations. The Environment must restrict writes to the exact Attempt work
root and its private VCS metadata, keep shared host metadata read-only or route mutating Git
operations through an owner-controlled service, and deny symlink/path escapes. If the
provider cannot enforce that layout, use a separately scoped repository copy or report the
worktree execution mode unavailable; do not expose the host `.git` directory as writable.
Worktrees do not isolate local databases, external services, shared caches, named pipes,
Unix sockets or TCP ports. Those require separate Environment/service/port policy and must
be disclosed in the Workbench before execution.

Ignored-input patterns modeled on `.worktreeinclude` are optional, explicit, and scoped
under the selected Workspace. They may stage only individually reviewable, non-secret files
as exact read-only Resource inputs. They do not copy `.env`, credential stores, browser
profiles, SSH material, cloud credentials, agent configuration, or arbitrary ignored files
automatically. A secret needed by a task must use a separately reviewed SecretStore-backed
grant and an Environment-specific projection; it never becomes an ordinary worktree input.
The `.worktreeinclude` name and pattern convention come from Claude Code's product-specific
worktree feature; Git itself does not copy ignored files when it creates a linked worktree.
LiteCowork adopts only the reviewed-input concept, with stricter per-file preview and secret
exclusion. See [Feature 005 worktree research](../specs/005-safe-task-path/RESEARCH.md#git-worktree-ignored-input-comparison-2026-11-26).

### Child process, host-secret and Operator IPC boundary (A-127)

An admitted Environment applies to the entire spawned native-agent process tree, not only
the shell command used by one harness. The provider must observe the same process/container
scope before admission, retain it across the exact Task/Attempt transaction and reconcile
all descendants before releasing leases or accepting a candidate. Parent exit or a native
cancel acknowledgement alone is not quiescence.

Task Environments do not mount the user's home directory. In addition to exact staged input
roots, the default deny surface explicitly includes SSH material (`~/.ssh` and agent
sockets), cloud credentials (`~/.aws` and other declared cloud CLI stores), GitHub CLI
credentials, browser profiles/cookies, native-agent auth/config stores, OS keyring/session
sockets, LiteCowork's Runtime/Operator endpoint and unrelated Workspace roots. Path checks
must resolve symlinks/reparse points and account for case, UNC/device paths, mount points
and alternate names before exposure. Environment-specific required runtime files are a
small reviewed allowlist, never an ambient home mount.

The daemon's authenticated Operator IPC is not available inside an untrusted Task
Environment. Linux launch profiles must omit the Runtime socket path and any host session
socket, and use a distinct enforced identity/user namespace where the threat model needs
peer-credential separation. Windows must use an isolation identity/DACL that denies the
child access to LiteCowork named pipes. A child cannot receive an Operator bearer token,
Tauri command surface, broad Runtime socket or ambient IPC handle. If the selected provider
cannot keep these endpoints outside the child boundary, Task dispatch fails closed.

Linux V1 continues to use the existing Bubblewrap, private mount/network namespaces,
read-only staged roots, bounded writable tmpfs, recursive cgroup ownership and observed
quiescence contract. Landlock and seccomp are defense-in-depth candidates, not assumed
current code or substitutes for these four observed Environment dimensions. Add either to a
released profile only with a versioned policy, per-kernel feature detection, compatibility
fixtures and exact same-scope denial evidence; a missing required feature fails closed.

Windows provider selection is capability-based and pinned. Microsoft MXC ProcessContainer
is an adoption candidate for exact Windows builds where its PSEC contract can enforce the
complete requested filesystem/network policy. Unsupported PSEC returns typed unavailable;
there is no silent policy downgrade. A separate AppContainer/restricted-token/WFP provider
may support a different exact row only if it independently enforces and attests all required
dimensions. Job Objects are useful for descendant lifetime/resource accounting but do not
replace filesystem or network enforcement. MXC itself is not vendored or pinned until its
license, release, distribution, telemetry configuration, update cadence and adversarial
conformance are reviewed. macOS Seatbelt remains a future provider because macOS is outside
the current V1 release matrix.

### Container
Disposable or persistent container with bounded resource/network policy.

### VM
Stronger isolation and checkpoint options; provider-specific.

### CloudSandbox
External sandbox capability exposed through EnvironmentProvider adapter.

### RemoteMachine
SSH/agent-based remote workstation environment.

### Browser
Represents a browser execution context/session. DOM/accessibility/vision operations themselves are capabilities/provider tools.

### Desktop
Represents a human-visible OS session. Computer-use intelligence remains a capability/provider.

## Lifecycle

Provider owns provisioning mechanics. EnvironmentManager owns canonical state and cleanup policy.

Environment is destroyed only when:
- no authoritative Attempt uses it,
- retention policy allows destruction,
- required checkpoints/artifacts are committed,
- unresolved effects do not require the environment for reconciliation.

## Lifetime and reuse

Every Environment declares a lifetime:

```text
ATTEMPT
TASK_RETAINED
WORKSPACE_PERSISTENT
```

Lifetime and sharing scope are independent. Lifetime states how long a provider may
retain an Environment; sharing scope states which principals/tasks may request reuse.
Both are checked during placement. Missing sharing scope defaults to `ATTEMPT_PRIVATE`.
`USER_SHARED` and `WORKSPACE_SHARED` never imply shared write access or authority.
Reuse requires a fresh authorization and current Environment health check.

## Changing persistent Environment sharing

V1 permits an owner to change a `WORKSPACE_PERSISTENT` Environment between
`COWORKER_PRIVATE` and `WORKSPACE_SHARED` through an explicit versioned command. The
Environment must be `SUSPENDED`; there may be no active Attempt, CapabilityInvocation,
EnvironmentControlLease, unresolved Effect, or checkpoint hold. The command does not
resume, copy, clone, or attach the substrate. Changing to `COWORKER_PRIVATE` requires an
active or paused same-Workspace Coworker; changing to `WORKSPACE_SHARED` clears the
Coworker owner. `USER_SHARED` remains unavailable. The mutation and
`environment.sharing_scope.changed.v1` event commit together. Every later attachment
still checks current Environment health, resource freshness, Workspace policy, Trust,
budget, and fresh Attempt authority.

`ATTEMPT` is the default and is eligible for cleanup after that Attempt settles and all
checkpoint/effect-reconciliation holds clear. `TASK_RETAINED` may be reused only within
the owning Task and its explicit recovery policy. `WORKSPACE_PERSISTENT` is an explicit,
user-visible Environment that may retain files, installed dependencies, or processes
between Tasks. It is a provider-owned resource with Workspace owner, retention/expiry,
cost, storage, network, backup, and cleanup policy; it is not implicit in a Task checkpoint
or ordinary cloud sandbox. Reuse never carries grants, approvals, SecretLeases,
EnvironmentControlLeases, or ExecutionLeases into a new Task/Attempt. Each use rechecks
identity, Environment health, resource revisions, trust policy, and current authorization.
Persistent Environments are not destroyed by ordinary Attempt cleanup and require an
explicit owner action or expiry policy.

Providers must report whether an Environment survives a Runtime incarnation. A process
bound to a local daemon is reattached only after process identity verification; a cloud VM
may persist, but its provider must independently verify that the recorded handle points to
the expected Environment before use.

## File exposure

`expose_file` resolves a ResourceRef into an environment-accessible path or mount.

Rules:
- content identity must be checked when reference is revision/digest pinned.
- writable exposure requires explicit grant/scope.
- mutable external files should include version/etag information where available.
- no silent full-home-directory mounts.

## Network exposure

Ports are denied by default for isolated environments unless the provider or Task explicitly requires them.

## Checkpoint semantics

EnvironmentCheckpoint is an optimization, never Task truth. Its opaque provider handle is
stored only in an incarnation-scoped Runtime-local binding and is never accepted as
authorization. The checkpoint digest identifies provider-reported snapshot content; it
does not make that content available to another Runtime. Cross-Runtime Task recovery uses
the ResumePacket and pinned Resource/Artifact inputs to create a new Environment.

A provider that exports actual snapshot bytes may publish them as a content-addressed
`portable_snapshot_ref`; its BlobRef digest must equal the checkpoint digest. Only that
form is eligible for cross-Runtime restore, and only when the receiving provider supports
the exact checkpoint format/version. Blob replication and backup must satisfy both the
Environment's `INCLUDE_CHECKPOINTS` policy and the Workspace replication policy. A
provider-only checkpoint has no portable ref and is never presented as portable merely
because a digest exists. Restore always rechecks provider compatibility, Environment
identity/health, current TaskSpec, grants, current lease ID/epoch and Runtime incarnation,
the private fencing credential at the enforcing provider, and Effect state. The credential
travels only over authenticated private Runtime/provider control; it is not included in the
restore request visible to an Agent or Operator.

A restored Environment receives current TaskSpec, grants, and Effect state. Its enforcing
provider receives the current lease/fence over private authenticated control, never through
the Agent-facing restore request.

## Provider result and isolation rules

- `probe` reports explicit feature flags and limits. Unknown support is unavailable, not
  assumed.
- `create` and `destroy` are idempotent for the same provider request ID. A timeout is
  reconciled through provider state before retrying a non-idempotent allocation.
- Provider handles are opaque, scoped to the Environment, and never treated as user
  authorization.
- `execute` receives a bounded request, Environment, Task/Attempt, lease identity, and
  execution policy. The provider must reject a stale fence for any mutation it mediates.
- `expose_file` resolves a ResourceRef only after TrustService validates resource scope.
  It rejects path traversal, checks pinned digest/revision, and exposes only the selected
  file or folder. No implicit home-directory mount exists.
- Secret bytes are provided only through a current SecretLease, never by serializing a
  SecretRef into an agent prompt or ordinary Environment manifest.
- Network policy is deny-by-default for isolated containers/VMs. A requested exception
  includes destination/protocol scope and passes TrustService policy.
- Output crosses the Environment boundary as a digest-verified ResourceRef/Artifact;
  the provider's private filesystem is not itself durable Task state.
- Environment state changes are written by EnvironmentManager and emitted as
  `environment.*` events. Provider logs do not directly change Task or Attempt state.
- An application attachment records whether the provider attached to a pre-existing user
  process or launched a process it owns. Cleanup may stop only a LiteCowork-launched
  instance under the explicit Environment cleanup policy; it never closes a pre-existing
  application. Browser/desktop UI permission and login/session requirements are rechecked
  at each Attempt.

## Attempt binding

An Attempt binds one Environment ID and provider version/identity at creation. If that
Environment is lost or cannot be restored, create a new Attempt and Environment unless
the same live lease and provider contract permit safe same-Attempt recovery. A replacement
Environment receives the current TaskSpec revision, ResumePacket, active grants, current
lease/fence, input references, and reconciled Effect state.

Providers are qualified with conformance tests for isolation, stale-fence rejection,
resource exposure, cleanup, crash recovery, and output integrity before their offers are
advertised as eligible.

Parallel coding workers use distinct Git worktrees or private overlays by default. Shared
writes require an explicit provider lock/lease or an ordered merge protocol. Browser and
desktop Environments may persist under an explicit scope, but exactly one current
`EnvironmentControlLease` owns user input at a time. A provider unable to prove that
fence is not eligible for concurrent agent/human control. Environment reuse never carries
ExecutionLeases, CapabilityGrants, Approvals, SecretLeases, or control ownership between
Attempts.

## Workspace archive

A persistent workload must be stopped/suspended and observed quiescent before its Workspace
can become read-only. Admission is fenced during archive; unknown provider state blocks
archive rather than pretending a background process stopped. Retained filesystem and
checkpoint state is preserved under the Workspace's storage/backup policy. Archive does
not itself authorize destructive Environment cleanup.

## Desktop Coworker environment availability target

A Coworker has no implicit computer access. Browser, filesystem, terminal and installed local applications are capabilities only after a qualified Environment provider enforces the requested roots, process containment and egress. A merely installed local app is not a qualified automation adapter. Locked display sessions, unavailable browser profiles and sleeping devices are environment blockers; restart may require a new Attempt with fresh lease and authorization. Do not migrate local GUI sessions to cloud by relabeling placement. On-demand activation must obey process/CPU/memory limits despite an unlimited configured connection catalog.


## Consumer file-root mount modes — competitor-informed target

For general desktop users, authorized local roots should support explicit host-enforced modes: **read only**, **read/write**, and **read/write/no delete** where the platform provider can enforce them. This follows the useful security shape documented by Claude Cowork: the user chooses a comprehensible boundary once instead of reviewing shell commands they may not understand.

Mount mode is an Environment/resource boundary, not a model instruction. Symlink/path resolution must occur before containment checks; a child path may not escape an authorized root. Credentials remain outside the execution guest/process where supported. A provider that cannot reliably enforce a requested no-delete/read-only boundary must mark that mode unsupported rather than simulate it in prompt text.


## Coworker-private computer semantics

A Coworker may prefer or own a COWORKER_PRIVATE persistent Environment where explicitly
created, but the product phrase "its own computer" is not a requirement to provision a
permanent VM/container. Default work can use Task/Attempt-private Environments and scoped
browser/terminal/computer leases.

Connector credentials remain separate SecretStore/Connection state and are injected only
for authorized operations; cloning/checkpointing an Environment never clones provider
refresh tokens or makes another Coworker eligible for them.

## V1 detailed design integration — 2026-10-12

The qualified Chrome/browser provider HLD/LLD is CHROME-BROWSER-LLD.md. Tauri WebView is NOT Chrome. Managed browser uses isolated persistent directory; existing Chrome needs user-visible per-session permission and high-trust scope; default Chrome user profile cannot be automated by pointing Playwright at it. Human takeover requires epoch-fenced single input actor, fresh DOM/a11y observation after return, and re-evaluated Trust/Effect/leases. Browser surface and provider are distinct.

## Shell/PTY Environment specialization — V1 target

[Integrated Terminal LLD](V1-INTEGRATED-TERMINAL-LLD.md) refines EnvironmentProvider behavior for local PTY and Windows ConPTY, Linux/macOS PTY, WSL, controlled cwd, session incarnation, viewport stream, manual-vs-Agent Attempt ownership and control epoch. A WebView terminal cannot spawn a process directly. A stopped Runtime/PTY is LOST, not magically resumed; the existing Environment/Task/Effect Trust authority stays intact. New command routes/services are unpromoted proposals until schema and native OS qualification.


## Non-normative desktop sandbox comparison - 2026-10-31

See [DESKTOP-REFERENCE-IMPLEMENTATION-AUDIT.md](DESKTOP-REFERENCE-IMPLEMENTATION-AUDIT.md) for the ZCode plugin guest boundary comparison. Its Chromium partition/CSP/owner checks are useful defense-in-depth for rendered interactive content, but do not prove LiteCowork's process/filesystem/network isolation. Preserve the Environment contract: exact readable/writable roots, process-tree containment, egress policy, stale-fence rejection and provider attestation must be enforced by the selected provider; a WebView, origin allowlist or Git worktree is not sufficient.

## Requested live-computer scope revision - 2026-11-12

The selected screen/window Computer surface is specified in [Computer observation and control LLD](COMPUTER-OBSERVATION-AND-CONTROL-LLD.md) and Feature 008. Observation, disclosure to a native agent/model and injected input require separate explicit permissions and incarnation-scoped provider support. A manual-host desktop is not an attested Task Environment. Screen capture/input capability must not bypass native Task containment, network, filesystem or credential boundaries. No provider is qualified by this scope revision.


## Platform Task-provider compatibility gate — 2026-11-26 (A-129)

Similar policy names across operating systems do not establish equivalent enforcement. Task admission requires an exact provider/build attestation and observed denial tests for filesystem scope, network egress, the entire process tree, host credentials and LiteCowork's Operator/Tauri IPC. A capability probe alone is advisory; a launch that cannot enforce the whole requested profile is `UNAVAILABLE`.

| Platform candidate | V1 disposition | Required evidence |
|---|---|---|
| Linux Bubblewrap + cgroup/process-scope | First Task-provider path; still not production-integrated or qualified | Probe the actual launch policy and host prerequisites, including AppArmor and user namespaces. Do not weaken system policy. Confirm mount/network isolation, child-tree identity, Operator IPC denial, held-scope recovery and quiescence on native Ubuntu 24.04 before admission. Landlock/seccomp are optional defense-in-depth until a pinned profile is specified and attested. |
| Windows MXC ProcessContainer/PSEC v1.1.0 | Candidate only on exact serviced builds; not source-integrated or qualified | Record exact Windows build/servicing and PSEC capabilities; test the exact request and denied accesses. The final product artifact must omit automatic MXC diagnostic routing and packaged network observation must confirm absence. `telemetry.enabled=false`, consent withdrawal and administrative policy do not disable MXC's required events. If the privacy gate cannot be proven, choose a separately complete AppContainer/restricted-token/WFP provider or keep Task unavailable. Job Objects provide lifecycle/resource limits only. |
| macOS MXC Seatbelt v1.1.0 | Not eligible for V1 Task admission; no current V1 release row | Upstream cleanup is best-effort and cannot prove that every descendant stopped after cancellation/timeout/restart. A different provider or OS-backed mechanism must prove complete quiescence, path/secret/IPC denial, egress and recovery before a macOS Task row can be added to Feature 019. Do not change Task semantics to fit Seatbelt. |

The pinned MXC v1.1.0 telemetry documentation describes a source-release no-routing build by setting MXC_TELEMETRY_COMPONENT_PATH to an empty value. This is only a build input: LiteCowork must inspect the final packaged artifact and observe the packaged network behavior before the Windows Task provider can be eligible.

The Linux, Windows and macOS dispositions are based on the pinned [MXC v1.1.0 Windows support table](https://github.com/microsoft/mxc/blob/v1.1.0/docs/backends/process-container/os-version-support.md), [MXC telemetry contract](https://github.com/microsoft/mxc/blob/v1.1.0/docs/telemetry.md), [MXC Seatbelt contract](https://github.com/microsoft/mxc/blob/v1.1.0/docs/backends/seatbelt/seatbelt-backend.md) and the [A-129 alignment decision](CONTRADICTION-AND-ALIGNMENT-REGISTER.md). They define TARGET eligibility rules only; none establishes integration, a native platform run or QUALIFIED evidence.


## Semantic Digital Twin, 6-level interaction hierarchy & placement amendment - 2026-11-29 (TARGET / PROPOSED; B-48)

Extends this owner per [`EXTRAPOLATED-PLATFORM-ARCHITECTURE-2026-11.md`](EXTRAPOLATED-PLATFORM-ARCHITECTURE-2026-11.md) (`DEC-09`, `CA-009`); target design only, gated behind Wave W0 closure:

- **Semantic Digital Twin (`WorldObservation`):** Represents authorized computer/application/browser/process state as scoped, expiring observations over existing `Resource` revisions (`observation_id`, `resource_ref`, `revision`, `source`, `observed_at`, `expires_at`, `state_digest`, `sensitivity`, `visibility_scope`) — never a second authoritative DB and never continuous whole-desktop screenshots.
- **6-Level Universal Semantic Interaction Hierarchy (`InteractionCapability`):** Under equivalent authorization and semantics, prefer: (1) direct application/service API → (2) native document/DB interface → (3) Browser DOM/CDP → (4) OS accessibility (UI Automation / Accessibility / AT-SPI) → (5) computer vision/screenshot → (6) coordinate action. `prepare`/`execute` revalidate `ActionTarget` (`resource_id`, `observation_revision`, `environment_generation`, `semantic_selector`, `expected_state`) immediately before consequential input.
- **Nested Deadline Hierarchy (`CA-009`) & Distributed Placement:** Enforce `Task deadline > Capability invocation > Provider request > Individual OS operation` so inner timeouts settle or report `CancellationOutcome` before transport abort. `DeviceCapabilityManifest` and `ExecutionTarget` (`local`, `wsl`, `ssh`, `container`, `cloud`, `filesystemNamespace`) govern cross-device placement without conflating path namespaces across machines.

## Personal work review (2026-12-12)

Exclusive input ownership and redacted takeover require a live authorized host. Remote continuity and inbound assistant access remain deferred. See [workload coverage](PERSONAL-WORK.md) and [implementation and acceptance](PERSONAL-WORK-LLD.md). Proposed changes retain existing release scope.
