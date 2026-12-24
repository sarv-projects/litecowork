# Runtime and Worker Lifecycle

This document defines process ownership and lifecycle for the LiteCowork Operator,
`litecoworkd`, agent hosts, capability activations, Environments, and OS applications.
Runtime identity and cross-device coordination remain in `RUNTIME-MESH.md`; this document
defines one Runtime's local start, recovery, drain, sleep, and lazy dependency behavior.

## Three independent lifecycles

```text
Operator surfaces (desktop / web / mobile)
    may connect and disconnect at any time
                    │ Operator API
                    ▼
litecoworkd (durable local Runtime)
    scheduler, journal, local resource observation, supervision
                    │ scoped lifecycle leases
                    ▼
workers and services (agents, providers, apps, Environments)
    started only when admitted work or an authorized trigger needs them
```

The desktop Operator is a separate executable from the Runtime service. Closing a window
or quitting the UI does not stop `litecoworkd` when background operation is enabled.
Workers are never launched merely because they are installed, configured, or visible in
Discover. Runtime recovery may inspect prior owned processes and refresh offers, but it
does not start every Agent, MCP server, browser, office application, or Environment.

## Runtime startup policy

```text
RuntimeStartupPolicy = MANUAL | LOGIN_BACKGROUND | ALWAYS_ON_SERVICE
```

- `MANUAL`: the Operator starts the per-user Runtime on demand; the OS does not guarantee
  startup after logout/reboot. Closing the last Operator offers a safe drain and stops the
  daemon only when there are no active local Attempts, required local TriggerHosts,
  enabled local observation duties, or explicitly shared services. Otherwise it remains
  alive or reports the unresolved duty. WorkspaceRoots may become stale while stopped
  and are reconciled on next start.
- `LOGIN_BACKGROUND`: the OS starts the unprivileged per-user Runtime at login. The GUI may
  exit while the Runtime and its authorized background duties continue. This is the
  recommended personal-desktop mode.
- `ALWAYS_ON_SERVICE`: a server/VPS service manager starts the daemon under a dedicated
  unprivileged account. A cloud Runtime is normally always on.

**Target platform integration** uses the native service manager: macOS LaunchAgent;
Windows per-user Scheduled Task or equivalent supported user service; Linux
`systemd --user`; server Linux system service under a dedicated account. Installation,
update, status and uninstall are intended to be owned by RuntimeLifecycleService and require
the OS permissions appropriate to that scope. The Operator is not installed as a privileged
service. The scheduler never depends on an Automation whose purpose is to start the
scheduler; OS/service-manager startup owns daemon startup, while Automation triggers create
user work.

**Current source boundary (2026-11-06):** the desktop Tauri lifecycle adapter integrates a
marked per-user `systemd --user` service on Linux. On Windows and macOS, `start_runtime`
launches the daemon directly as a child process and drops the handle after authenticated
readiness; no Windows Scheduled Task or macOS LaunchAgent registration/install/update/
uninstall path is implemented in this checkout. The current Runtime startup policy is
observed, not mutable from Settings. Packaged service-manager installation and restart
qualification remain open on every declared release OS.

Desktop builds therefore install/register two programs with distinct lifetimes: the
Operator shell (window/tray/optional global Quick Entry) and `litecoworkd` (headless
Runtime). On-demand startup uses authenticated local IPC. The Operator may request a
Runtime start or stop but cannot report the Operator API ready until an authenticated
`GET /v1/operator/readiness` response matches the private connection metadata's Runtime
and local-incarnation IDs. This confirms API serving only; it does not imply Runtime
execution readiness. The authenticated read-only `GET /v1/runtime-lifecycle` projection
additionally reports persisted startup policy, the exact current incarnation,
availability, and sanitized startup/recovery blockers. It is bound to the Runtime and
incarnation returned by the readiness connection, uses a single current-incarnation
storage read, and does not probe providers or change lifecycle state. Task and Automation
dependency lists stay omitted until their inventories are available. Startup-policy
mutation and authenticated stop remain unimplemented until Task Attempt
drain, Effect reconciliation, lease fencing/release, and local service-reference
settlement are integrated. The process signal handler is a daemon/supervisor shutdown
path, not an Operator lifecycle API and not evidence that those domain dependencies were
reconciled.

### Accepted 011 interfaces (renameWorkspace and previewLocalRuntimeStop are served; the stop request and power-assertion interfaces are target-only until handlers land)

- `previewLocalRuntimeStop` is served read-only: it reads durable owner records only and reports `UNKNOWN` (never `QUIESCENT`) until a live-work observer for agent sessions, child processes and terminal or browser sessions exists. Contract: it returns `RuntimeStopPreview` with admitted turn and Attempt IDs, unresolved Effect IDs, execution and environment-control lease IDs, provider reference IDs, pending cleanup IDs and `verdict` of `QUIESCENT`, `BLOCKED` or `UNKNOWN`. `QUIESCENT` requires every list empty and observed; any item that cannot be observed yields `UNKNOWN`, never `QUIESCENT`.
- `requestLocalRuntimeStop` is authenticated, idempotent (`Idempotency-Key`) and `If-Match` on the current incarnation version. Admission is fenced before `DRAINING`. `STOPPED` is never reported while any settlement item is unsettled or `UNKNOWN`; refusals use `RUNTIME_STOP_UNSETTLED` or `RUNTIME_QUIESCENCE_UNKNOWN`. The route stays unmounted until settlement is proven.
- Update quiescence gate: Feature 019 calls the preview for the current incarnation and may proceed with a desktop update or install only on `verdict = QUIESCENT` for that exact incarnation. Any other verdict, a stale incarnation or an unreachable Operator refuses the update and reports what is running or unknown.
- `PowerAssertion { mode: OFF | WHILE_WORK_RUNS | WHILE_WORK_RUNS_ON_POWER, os_state: HELD | RELEASED | UNSUPPORTED | UNKNOWN, observed_at }` is exposed as optional `RuntimeLifecycleView.power_assertion`. It is held by the daemon process, `HELD` is reported only after the OS confirms the assertion, and it is released on drain, stop or when no admitted work runs. Unsupported providers report `UNSUPPORTED`; a mode change there is refused with `KEEP_AWAKE_UNSUPPORTED`.
- `renameWorkspace` (`PUT /workspaces/{workspaceId}/name`, served by the Operator since 011-T08) is a Workspace owner mutation over `workspaces.name` and `Workspace.version` with `If-Match` and `Idempotency-Key`; it emits `workspace.renamed.v1`, rejects archived Workspaces with `WORKSPACE_ARCHIVED` and invalid names with `WORKSPACE_NAME_INVALID`. No migration is needed.

The desktop transport's OS identity, endpoint lifecycle, frame bounds, and reconnection
contract are specified in [`LOCAL-OPERATOR-IPC.md`](LOCAL-OPERATOR-IPC.md). The daemon
and Tauri source use Unix IPC on Linux/macOS and now include a Windows named-pipe path
with a current-logon-SID/SYSTEM DACL and remote-client rejection. The Windows application
builds natively on `x86_64-pc-windows-msvc` using Visual Studio 2022 Build Tools (MSVC `cl.exe`,
`link.exe`) and the Windows SDK (`rc.exe`); no MinGW toolchain is required for native Windows builds.

The local bootstrap currently holds the single-instance lock, persists Runtime/incarnation
state, validates the OS-principal binding, opens local storage, and starts the authenticated
Operator IPC endpoint on the implemented Unix and Windows transports. `litecoworkd status`
probes the lock to distinguish a running daemon from stale state after a crash. Tauri can
start the separate daemon, display status and use the local Workspace/Resource Operator
routes. The Runtime remains `DEGRADED` because Task recovery and execution are not
implemented; an authenticated Operator response is not execution readiness. Windows named-
pipe IPC is source-implemented and the Windows workspace tests pass, but packaged
cross-user peer-authentication/secret-buffer USER qualification remains open. Windows/macOS
native service-manager installation, update and uninstall integration also remain open.

On Unix, bootstrap also requires the Runtime state directory and lifecycle files to be owned
by the current effective user. State and lock files are opened through no-follow file
descriptors and validated as regular files before reading or locking, so the path check is
not the security boundary and a final-component symlink swap cannot redirect lifecycle I/O.
The directory must remain private; these descriptor checks do not defend against arbitrary
malicious code running as the same OS user. This Unix lifecycle-file hardening remains
source-only pending Linux/macOS build and OS qualification. Windows lifecycle-file handling
uses separate non-Unix code paths and must be qualified independently; it does not inherit
the Unix no-follow descriptor guarantee. Windows Operator IPC is separately
source-implemented through the protected named-pipe adapter and has its own packaged-peer
qualification gate.

On Linux, the desktop's current lifecycle slice installs or refreshes a marked, user-owned
`systemd/user/litecoworkd.service` under Tauri's resolved user configuration directory
(typically `~/.config`, subject to XDG configuration). The unit uses `Delegate=yes`,
`KillMode=control-group`, `Restart=on-failure`, and a 90-second `TimeoutStopSec`. The daemon
allows up to 60 seconds for already-admitted Operator handlers to settle after admission
stops, so the service-manager deadline must exceed that drain window and leave time for
Runtime lifecycle persistence. If storage or the OS stalls beyond the manager deadline,
systemd may still force-kill the daemon; the next start must then report an unclean
incarnation and recover before readiness. This is bounded best-effort shutdown, not proof
that external work or Effects settled. The unit also uses escaped absolute daemon/data
paths. The Operator calls
`systemctl --user daemon-reload`, `start`, and `show` with deadlines. It never enables the
unit at login and never directly starts `litecoworkd` when systemd is unavailable. Each
Operator launch rewrites the marked unit for the currently resolved packaged executable;
an already active service is not stopped or restarted for an update, so the refreshed
`ExecStart` takes effect when systemd next starts it. Status requires the exact marked unit
body, active systemd properties, and `/proc` executable plus argument identity matching
the selected daemon and data directory. A mismatch degrades the displayed Runtime status
without changing authenticated Operator API readiness. These checks validate lifecycle
ownership only. A separate Linux-only `linux-process-scope` source primitive now starts a
trusted scope gate inside a transient per-Attempt cgroup, checks the gate's cgroup-v2
membership and requested `memory.max`, `cpu.max`, and `pids.max` before allowing the native
agent to exec, and observes recursive `cgroup.events` state for quiescence. The primitive
is not connected to Attempt admission and remains unbuilt and OS-unqualified. A same-user
worker can still access the user systemd control bus and filesystem; the primitive is not
a hostile-code sandbox or a production-safe switching proof. A separate Environment
boundary must restrict those paths before untrusted worker execution. Task admission
remains unavailable. Uninstall cleanup is not wired; packaging must safely remove
the marked unit only after a future drain protocol and must never kill active work. These
Linux changes are source-only pending build, system and OS qualification.

Before GO, cleanup may be reported settled only after the direct launcher is reaped and a
bounded observation proves the exact transient unit `ActiveState` is `inactive`/`dead` or
its known cgroup-v2 `cgroup.events` reports `populated 0`. A failed kill request, direct
child reap, timeout, malformed evidence, or unobservable unit/cgroup is not proof of
quiescence; the caller retains a retryable `PendingCleanup` handle. It retains the launcher
child and any resolved cgroup event path when a launcher exists. If `systemd-run` itself
could not be spawned, the handle retains the exact started Attempt slice for a stop-only
retry because there is no launcher child to own. If slice startup succeeded but cgroup
resolution or parent validation failed, failed slice teardown also retains a retry handle;
it carries the known parent event path when available and retries stop plus positive
quiescence proof. If the systemd start command returns an ambiguous error, cleanup still
targets that exact slice and retains a retry handle whenever stop and positive proof cannot
settle it. A retry may settle after a stop error only when independent unit or cgroup
evidence proves quiescence. This is a source contract, not yet a qualified systemd guarantee.
Post-GO cleanup continues to require recursive cgroup-v2
quiescence; neither path settles external Effects or provider-side work.

The desktop status command performs the daemon status subprocess and authenticated IPC
readiness probe on Tauri's blocking pool so the command executor remains available. During
on-demand startup, the shell retains the launched process handle only until the readiness
handshake succeeds or the child exits; an early child exit is reported when no process owns
the Runtime lock, while a different lock owner is still observed through its readiness
handshake. After authenticated readiness the shell drops its handle and
the daemon continues under its own single-instance lock and lifecycle. A readiness timeout
does not terminate a possibly recovering daemon; a later status/start request must observe
the process lock and authenticated handshake again. This is source behavior only and has
not been built or platform-qualified. Status probes use a one-second overall deadline,
with the daemon status subprocess and readiness exchange each capped at 400 ms and clamped
to the remaining budget. On-demand startup uses one absolute five-second deadline across
its initial status check and all subsequent probes, rather than restarting the timeout for
each poll.

After registering the current Runtime incarnation and before starting Operator IPC, startup
pages this Runtime's non-revoked local WorkspaceRoots in deterministic bounded batches.
Linux/macOS source reopens each prior private locator from a no-follow directory handle,
compares the prior raw file identity and the Resource's stable keyed identity projection,
then revalidates the handle. One immediate SQLite transaction records either a matching
current-incarnation locator and identity pair plus an AVAILABLE location, or removes any
partial current-incarnation pair and records the location as UNAVAILABLE with a safe
reason-coded event. An ACTIVE root becomes UNAVAILABLE on failed identity validation; an
explicitly PAUSED root stays PAUSED even while its location is unavailable, so recovery
cannot silently resume it. A matching unavailable root may become ACTIVE only after this
identity check succeeds. A root-specific missing, changed, or unsupported identity does not
block unrelated Runtime/Operator startup. A storage/transaction integrity failure blocks
Operator readiness and attempts to persist the registered Runtime incarnation as DEGRADED;
if storage rejects the initial RECOVERING-to-DEGRADED lifecycle CAS, startup records the
safe `RUNTIME_LIFECYCLE_TRANSITION_FAILED` blocker in private local status and exits before
expired-lease recovery or Operator admission. That CAS is never retried because its commit
outcome may be ambiguous; the catalog may remain RECOVERING or may already be DEGRADED.
If the private status write also fails, startup reports both failures and still exits before
admission. Revoked roots are excluded and are never reactivated. This source path is not
OS-qualified; Windows and other platforms fail closed.

After bounded expired-lease recovery, startup persists any newly discovered lifecycle
blocker to the private `runtime-state.json` projection before opening Operator IPC. If that
status update fails, startup exits without admitting requests; the durable Runtime remains
DEGRADED and the process does not claim a clean shutdown.

Startup then settles prior-incarnation Conversation turns and reconciles bounded
Runtime-local `AgentHostInstance` history before Operator admission. The host scan is
keyset-paged (at most 1,024 rows per start) and excludes the current incarnation. Only a
`LITECOWORK`-owned local process mode is eligible for native cleanup; remote and externally
owned providers are never signalled. The process reference is a versioned opaque value in
the existing local-only `process_identity_ref` column. Linux identity binds boot ID,
process start ticks, effective UID, executable device/inode, process group and session; a
pidfd anchors the exact leader while its process group is checked and stopped. Windows
identity binds process creation time, token owner SID and an executable-path digest. The
existing per-session kill-on-close Job is expected to end its process tree when the daemon
exits. If the exact process still exists after a new daemon incarnation starts, startup
does not kill only its leader: it leaves the host nonterminal and blocks Runtime recovery.

Host lifecycle writes preserve `STARTING → DEGRADED → STOPPING → STOPPED`,
`BUSY → READY → STOPPING → STOPPED`, and `READY/DEGRADED → STOPPING → STOPPED`;
`STOPPED` is committed only after the identity-matched process group is gone or its
absence is verified. Missing, legacy PID-only, malformed or unverifiable identity leaves
the host nonterminal and adds `AGENT_HOST_PROCESS_RECOVERY_FAILED`. Any such blocker
discovered after the initial readiness CAS also compare-and-sets the current durable
Runtime incarnation to `DEGRADED` before Operator admission. An ambiguous lifecycle CAS
is not retried and prevents admission. The private `runtime-state.json` records only
examined, stopped and unresolved host counts; it contains no process IDs, executable
names/paths or native handles. These checks are CODE evidence only until hard-kill,
PID-reuse, packaged restart and native Windows/Linux journeys pass their qualification
rows.

The OS-principal/keyring validation still precedes storage open. If that credential is
missing or invalid, the current bootstrap stops before root revalidation and does not persist
WorkspaceRoot UNAVAILABLE transitions; startup remains fail-closed to preserve authenticated
IPC. Handling that key-loss case while keeping unrelated local Runtime services available
requires a separately designed recovery/storage path and is deferred, not claimed here.

If the authenticated Operator endpoint fails to bind or initialize after the Runtime
incarnation has already transitioned to `DEGRADED`, startup records the specific
`OPERATOR_API_START_FAILED` blocker in private local status and keeps the Runtime catalog's
already-durable availability at `DEGRADED`. It then exits nonzero and releases the
single-instance lock. The configured service manager may apply its bounded restart policy;
manual startup reports the error for an explicit retry. If writing the local status fails,
the returned startup error includes that persistence failure; the catalog still records
the prior degraded state but does not contain the specific local blocker. This recovery
does not claim the endpoint failure is transient or that repeated retries will succeed.

After readiness, Runtime observes endpoint-thread completion as well. An unexpected
listener/thread exit signals active streams, settles the bounded request drain, and returns
an error so the daemon exits nonzero and releases its singleton lock. Before a supervisor
shutdown signal, both the private projection and durable catalog remain `DEGRADED` and
unclean; the next incarnation reports recovery from its unclean predecessor. If the failure
races with a graceful signal, failed endpoint settlement still prevents `STOPPING` and
`STOPPED`. This is CODE behavior; live listener, packaged service-manager restart, and OS
qualification remain separate evidence gates.

## Runtime incarnation

`runtime-state.json` is private installation bootstrap/lifecycle state. Its stable
`runtime_id` and current `local_incarnation_id` are mirrored into the local Runtime catalog
after SQLite opens, before the Operator handshake. The local catalog is not published to
Mesh and is not backed up as Workspace content. The authenticated same-installation
`GET /v1/operator/readiness` handshake returns the IDs so the desktop can fence a
connection to the daemon incarnation it observed; readiness does not imply Workspace
execution authority. Creating a Workspace does not enroll the Runtime automatically. The
Workspace owner must explicitly request a `LOCAL_ENROLLMENT` binding. Authenticated Mesh
pairing, Runtime presence, and Workspace replication remain separate operations and require
the corresponding active `MESH_PAIRING` binding. Workspace-scoped local admissions require
an ACTIVE local or Mesh binding plus ordinary Workspace authorization. The bootstrap
record preserves startup policy and clean-shutdown observation; it is not the durable
Runtime catalog or Workspace authorization record.

The public DeviceIdentity is derived from a stable Ed25519 signing key held only by the
platform credential store. The keyring entry is scoped to the canonical local data
directory and binds the bootstrap RuntimeId; loss, corruption, or mismatch fails closed.
No local file, SQLite record, Workspace blob key, or bootstrap field is a fallback for
private signing material. Local registration records only the public key descriptor and
the current daemon observation.

`RuntimeId` identifies one installed daemon across restarts; pairing associates that
installation with Mesh. Every daemon
process that acquires the single-instance lock creates a new `RuntimeIncarnationId` before
recovery begins:

```text
RuntimeIncarnation {
  runtime_id
  runtime_incarnation_id
  process_started_at
  litecowork_version
  recovered_from_unclean_shutdown
  recovery_state
  ready_at?
  stopped_at?
  version
}
```

`RuntimeIncarnation` is persisted in the local Runtime catalog before recovery proceeds.
It is registered with Mesh only over authenticated pairing before publishing offers or
events that refer to it. The OS boot ID and local diagnostic references live in
`RuntimeIncarnationLocalObservation` and never leave the Runtime or enter Workspace
backups. An incarnation is not a second device identity. Agent host process
references, CapabilityHostInstance observations/provider handles, process/application
ownership tokens, watcher cursors, AgentEndpoint command/socket/URL locators, Environment
provider locators, checkpoint handles, ResourceLocation private locators, raw file identity
tuples, offers, and local resource observations are tagged with the incarnation that
observed or created them. `AgentEndpointBinding`, `EnvironmentProviderBinding`,
`EnvironmentCheckpointProviderBinding`, `ResourceLocationBinding`, and
`FileIdentityBinding` rows are local and omitted
from Workspace backups. A new incarnation may receive a binding only after its provider
verifies and reattaches the underlying resource or WorldIndexer revalidates its root/file
identity; it never treats an old binding as current merely
because its RuntimeId matches. A PID alone is never a process identity.
Use the platform process start identity plus executable/owner evidence where available.
After a new incarnation starts, old handles are stale until the owning adapter verifies
them; unverifiable handles are treated as lost and reconciled. Persistent cloud Environments
may survive a daemon incarnation, but must be reattached and checked by their provider.

Each admitted Attempt, AgentSession, ExecutionLease, EnvironmentControlLease, and
provider binding pins the exact Runtime incarnation that owns its execution. A daemon
restart never updates an old Attempt to the new incarnation. After lease expiry or
authoritative release, reconciliation marks the old Attempt abandoned as appropriate;
eligible continuation starts a new Attempt with a fresh AgentSession and higher lease
epoch. A new AgentSession may replace a lost session under the same Attempt only while
the original Runtime incarnation and lease remain valid.

## Boot and recovery sequence

```text
STOPPED → STARTING → RECOVERING → READY | DEGRADED
```

1. Acquire the per-installation single-instance lock; reject a duplicate daemon.
2. Open StateStore and BlobStore, apply forward migrations, and validate journal/checkpoint
   integrity. Unsupported schema or corruption leaves the Runtime unavailable for work.
3. Load or create the installation Ed25519 identity in the OS credential store and verify
   its binding to the bootstrap RuntimeId. Atomically persist the Runtime descriptor, new
   RuntimeIncarnation as `RECOVERING`, and local-only observation in StateStore; keep any
   OS boot identifier local. Credential-store or identity mismatch leaves the daemon
   degraded and Operator API unavailable. Do not advertise execution readiness.
4. Reconcile previous-incarnation AgentHost/CapabilityHost/Environment/application handles
   by verified process identity or provider observation. Do not trust a PID or replay a
   command just because its process is gone.
5. Reconnect to the Workspace Hub and register the authenticated incarnation before
   publishing presence, offers, or domain events that reference it. Exchange
   Workspace-scoped replication receipts, fetch authorized state blobs/snapshots, and
   reject stale leases/fences.
6. Recover claims idempotently, re-evaluate expired leases through their authority, and
   reconcile open Effects/CapabilityInvocations before admitting replacement work.
7. Restore Automation cursors/deadlines and apply the pinned MisfirePolicy. Startup does
   not immediately run all overdue work or launch the workers that might perform it.
8. Resume authorized WorldIndex watchers. Mark observation gaps UNKNOWN/STALE and schedule
   bounded rescans before claiming current freshness.
9. Revalidate each ChannelIngressCursorBinding against the new incarnation and current
   host epoch. Mark stale opaque cursors RECONCILIATION_REQUIRED; use provider replay from
   the last committed event ID when supported. Do not start polling/acknowledging channel
   ingress while continuity or receipt durability is unresolved.
10. Refresh RuntimeOffers and probe non-running adapters without starting worker processes.
11. Publish presence as ONLINE only after incarnation registration and when storage and
    required coordination are ready; use DEGRADED with explicit blockers when safe
    read-only operation is possible but a required subsystem is not ready.

The order may overlap independent recovery tasks, but readiness gates and safety rules are
fixed. A late Hub, corrupt checkpoint, unresolved external Effect, or failed required
storage adapter cannot be hidden by an ONLINE projection.

## Sleep, lock, shutdown, and restart semantics

**Scope note:** desktop/local V1 implements only the local Runtime/local-bound columns.
`Cloud Attempt` and Hub-hosted trigger behavior below describe the post-V1 architecture and
must not be presented as current desktop availability.

| Host state | Local Runtime | Cloud Attempt | Local-bound Attempt | Trigger behavior |
|---|---|---|---|---|
| Operator window closed | Follows startup policy; usually stays alive | Continues | Continues if Runtime remains awake | Continues on its assigned TriggerHost |
| User session locked | Usually alive; OS-specific permissions may be reduced | Continues | Continues only if its required desktop/session access remains valid | Assigned host continues |
| Suspend/lid sleep | OS suspends it; presence expires later | Continues | Stops making progress and is reconciled after wake | Hub triggers continue; local triggers record an observation gap/misfire |
| Powered off | Offline | Continues | Waits for the local Runtime | Hub triggers continue; local trigger policy applies on return |
| Daemon crash | Service manager may restart it | Unaffected | New incarnation recovers before resuming | Durable trigger definitions/cursors reload; no blind replay |
| Graceful Runtime stop | Current supervisor-signal path stops Operator admission, drains bounded in-flight handlers, then records local stop; Task/Effect/lease drain is not integrated | Unaffected | Authenticated Operator stop remains unavailable | Local trigger host stops; Hub schedules remain independent |

The current supervisor path stops Operator admission before persisting `DRAINING`, then
allows admitted request tasks up to 60 seconds to settle. It advances to `STOPPING` and
`STOPPED` only when those tasks and the endpoint thread finish successfully. A handler
deadline is treated as unsettled because its awaited blocking work may continue after the
request returns `504`. A request-task failure, unexpected listener exit, thread failure,
or expired drain after `DRAINING` leaves the durable state at `DRAINING` and the private
`last_shutdown_clean` flag false; an admission-stop failure leaves the prior durable
state unclean. The next incarnation therefore treats either path as unclean. After an
expired drain, the server requests cancellation, allows up to five seconds for tasks to
settle, then gives Tokio runtime teardown up to five seconds. The endpoint thread join is
also bounded; failure to settle within those limits returns an error and cannot advance
the lifecycle to `STOPPING` or `STOPPED`. The systemd 90-second deadline may still force
termination if storage or the filesystem stalls during lifecycle writes.

Locking a laptop does not guarantee GUI automation remains possible: desktop/browser
requirements are rechecked. Sleep/offline does not mean a Task vanished. A local-bound
Task retains its blocker and can continue only after fresh resource, application, lease,
and Effect checks. Remote Tasks are not silently migrated as running processes; eligible
continuation creates a new Attempt under a new lease epoch.

The target `preview_stop` operation reports active Attempts, local trigger duties, roots,
managed processes and eligible handoffs without changing admission. After user
confirmation, `request_stop` checks the expected incarnation and current dependencies
before setting `DRAINING` and rejecting new local admission. `CANCEL` changes nothing.
The user can move eligible work through ordinary handoff or stop with explicit
consequences; a stale preview does not reserve dependencies or authorize shutdown of a
restarted daemon. A graceful stop checkpoints safe work, reconciles Effects, releases
leases, releases scoped provider activation references, stops only LiteCowork-owned worker
processes, marks local observations stale as needed, and records a clean incarnation stop.
**This target flow is not implemented in the current source.** The authenticated
Operator stop route is absent and must remain absent until the Runtime can perform those
reconciliation steps. Forced process termination may leave Ambiguous Effects and
Abandoned Attempts; next startup reconciles them before retry.
Stopping the Runtime is distinct from cancelling Tasks and never implies that a remote
Runtime stopped.

Optional future `WakeProvider` support is best-effort only. `WakePolicy` is `NEVER`,
`TRY_WAKE`, or `REQUIRE_RUNTIME_AWAKE`; hardware, power state, lid policy, and OS support
are rechecked at run time. A powered-off device is never assumed wakeable. Failed wake
leaves the occurrence waiting or applies its configured misfire policy; it never authorizes
cloud access to a local resource.

## Lazy AgentHost lifecycle

Discovery and installation do not imply a process. `AgentHostSupervisor.ensure_ready`
runs only when a Conversation turn, Task-planning session, or admitted Attempt needs the
selected AgentEndpoint and a current, unexpired RuntimeOffer plus matching
`AgentEndpointBinding` are available. It may spawn a local adapter, attach to a shared local service,
attach to a user-owned external process, or connect to a remote API/A2A endpoint. Remote
endpoints need no local OS process. Embedded SDKs run inside a supervised host process.

```text
AgentHostInstance {
  instance_id
  runtime_id
  runtime_incarnation_id
  agent_profile_id
  agent_endpoint_id
  hosting_mode
  state: STARTING | READY | BUSY | DEGRADED | STOPPING | STOPPED | FAILED
  process_identity_ref?       # opaque; never PID alone
  ownership: LITECOWORK | EXTERNAL | REMOTE
  active_session_count: derived from local AgentSessionHostBinding rows joined to
    nonterminal AgentSessions; never maintained as an independent counter
  started_at
  last_used_at
  idle_since?
}

HostingMode = REMOTE_API | REMOTE_A2A | LOCAL_SHARED_DAEMON |
  LOCAL_PER_SESSION | EMBEDDED_SDK | EXTERNAL_PROCESS
```

`AgentHostInstance` is Runtime-operational state, not a Workspace domain object or
replicated Task truth. A durable `AgentSession` records its Runtime/incarnation, endpoint
identity, scope, and lifecycle. The local `AgentSessionHostBinding` stores the host link
and opaque adapter-native session/resume handle; it is excluded from event state and
Workspace backup. A host's displayed session count is derived from live bindings, so
crashes cannot leave a stale reference count. It is not necessarily an OS process:
remote/API endpoints use a connection handle and report no local process identity. Host
process startup success precedes
`AgentSession.ACTIVE`; failures return a typed blocker without creating fake work.

`ensure_ready` is idempotent and single-flight for the same endpoint, Runtime incarnation,
and hosting mode. Concurrent sessions share a host only when the endpoint advertises
compatible concurrency and isolation; otherwise the supervisor creates isolated instances
or queues admission. A new session must acquire its use reference before a host can enter
`STOPPING`. If a session arrives during idle shutdown, the supervisor either cancels the
shutdown before the process stop commits or creates a fresh host instance; it never attaches
to a half-stopped process. Session-count displays are derived from authoritative use refs,
not trusted from a stale counter.

Every live adapter session retains a host-use reference. The owning coordinator closes a
session and releases that reference when its Conversation turn or PlanningAssignment
settles, when it waits for user input, or when an Attempt durably yields while a separately
owned CapabilityInvocation/provider operation continues. The durable ConversationTurn or
Attempt may remain open; its next agent interaction uses a fresh AgentSession populated
from the bounded durable projection. A transient disconnect may resume the same session
only after adapter validation in the same Runtime incarnation. When the reference count
reaches zero, a locally spawned host is stopped after its host-specific idle TTL (initial
default 10 minutes for interactive CLI adapters; providers may set another bounded policy).
Shared/external processes are never killed unless LiteCowork started and owns them and the
configured cleanup policy permits it. Replace the coarse `AgentWarmPolicy` values with
the multidimensional `WarmPolicy` in [`DELEGATION.md`](DELEGATION.md). AgentHostSupervisor
owns only host and native-session warmth. CapabilityHostSupervisor, EnvironmentManager,
browser providers, and local model backends own their respective lifecycle. Default is
cold/demand-start. A warm observation never proves current authorization, session
continuity, browser authentication, or provider cache retention.

Prewarm triggers are bounded hints (`ACTIVE_TASK`, `RECENT_USE`, `USER_SELECTED`,
`QUOTA_LOW`, `PREDICTED_FAILOVER`, `DEADLINE_APPROACHING`). Prewarm may prepare a host,
validate auth/config, or prepare an Environment and bounded handoff packet; it does not
invoke a model solely for warmup. Under resource pressure, drop speculative prewarms and
expire idle sessions/hosts before optional persistent Environments. Never evict a live
Attempt dependency, an Effect-reconciliation dependency, or a human takeover Environment.
Restart creates a new RuntimeIncarnation and invalidates all prior process/session
readiness observations.

A prewarm that starts/attaches a dependency acquires an ephemeral Runtime-local
`WarmHold`; otherwise ordinary idle cleanup may tear it down before a fallback can use it.
`WarmHold` contains a target, reason, priority, creation/expiry times, and is always
evictable. The Runtime grants at most one five-minute hold per target/reason; refresh
requires a fresh trigger observation and never extends past the policy deadline. A hold
creates no AgentSession, Attempt, lease, grant, Approval, or model request. Releasing,
expiry, Runtime restart, or memory pressure destroys the hold. Memory pressure evicts
holds in ascending priority then oldest-first before touching ordinary idle resources.

`PIN_WHILE_ACTIVE` means the host remains resident only while at least one active
AgentSession or nonterminal Attempt currently depends on it. A listed lead fallback is
held only through a bounded `WarmHold`; a Task being open/paused does not pin a process.

Changing a Task lead binding affects future planning assignments. Existing Attempts stay
pinned to their original binding, endpoint, Runtime, and Environment until they settle or
are safely cancelled. The prior planning session drains/closes; the replacement host starts
only when new planning or execution is actually admitted. Changing an agent's model/options
does not by itself change the AgentProfile or start another host. Adapter negotiation says
whether an option is mutable in-session, requires a fresh AgentSession, or is unsupported.

## Lazy capabilities, Environments, and applications

Installed, offered, startable, process-ready, authorized, activated, and attached are
distinct states. RuntimeOffer carries compatibility evidence and an `OfferReadiness`:
`AVAILABLE`, `STARTABLE`, `STARTING`, `READY`, `BUSY`, `DEGRADED`, `OFFLINE`, `NEEDS_AUTH`,
or `UNAVAILABLE`. The observation is scoped to Runtime/incarnation and expires. Placement
rechecks it before admission.

LiteCowork requests a scope-appropriate CapabilityActivation only after selection and
grant. LiteCowork's CapabilityHostSupervisor keeps a Runtime-local view of each normalized
provider instance, current health/readiness observation, and the number of LiteCowork
Activations that reference it. The count is derived from Activation records and is not
LiteSPM's global process reference count. LiteSPM remains authoritative for package
installation, provider process startup/stop, isolation implementation, provider-level
health/restart, and process idle timeout. The Supervisor requests/relinquishes use
references through the future LiteSPM adapter contract; it never starts or kills the
process itself. Sharing requires declared safe concurrency and a matching configuration
and Trust isolation partition. Every invocation retains its own Grant and Effect checks.
Remote MCP/connectors have a logical provider host view but need no local process. Stale or
failed health opens LiteCowork's provider circuit and blocks or triggers an explicitly
eligible fallback; it does not widen grants.

Environment providers create/attach Environments when an admitted Attempt needs them.
Applications such as Excel, Chrome, VS Code, or Figma start only when a selected Environment
requires them. The provider records whether it attached to a pre-existing application or
launched an application it owns. It may close only its own launched instance under an
explicit cleanup policy; it never closes a user's pre-existing app.

The Runtime keeps a small local application inventory/offer projection warm with the
daemon: stable app identity, installed/launchable status, supported Environment/actions,
and fresh readiness. It does not start those applications or collect window titles and
general activity. Process/window identity is resolved only for a selected app attachment
or a user-authorized Quick Entry capture. Raw process/window handles are local to the
current RuntimeIncarnation and are invalid after restart until re-probed.

An application attachment moves `STARTING -> READY | FAILED`, `READY <-> BUSY`, then
`READY | BUSY -> STOPPING -> STOPPED`. Stop is permitted only for a process whose verified
identity is marked `LITECOWORK`-owned and whose dependency references have drained; a
pre-existing USER/EXTERNAL process is detached. A Runtime restart invalidates the binding
and requires process-start identity revalidation before another action.

```text
ExecutionDependencyPlan
  = read-only, digestible Attempt-preparation result
  = candidate Runtime + prerequisite DAG + availability evidence + blockers

Prerequisite kinds:
  resource location/exposure, agent endpoint/host, Environment, capability activation,
  SecretLease, application attachment, Runtime role/capacity
```

The dependency planner is host infrastructure, not an intellectual workflow engine. It
does not create semantic Steps or decide strategy. It can prepare independent prerequisites
in parallel, but the Attempt becomes RUNNING only after all mandatory dependencies are
ready and its lease/fences are current. It de-duplicates shared prerequisites by stable
identity, validates the DAG for cycles, and reports optional versus mandatory dependencies.
Preparation is idempotent for `(attempt_id, plan_digest)`; a stale digest is rejected.
Partial failure releases only leases and resources it acquired, in reverse dependency
order, and never closes a pre-existing user application. Secrets are leased only after
their consumer is ready and are not included in the plan. Plans contain references and
safe status only, never secret bytes. Recompute after sleep, Runtime-incarnation change,
resource revision change, grant revocation, or provider/auth change; do not trust stale
readiness. Unsupported or conflicting dependencies are blockers rather than implicit
fallbacks.

## Persistent Environment lifetime

Environment lifetime is independent of Task lifetime. Default `ATTEMPT` Environments are
disposable/cleanup-eligible when no Attempt, checkpoint, or Effect reconciliation needs
them. Providers may offer explicit `TASK_RETAINED` or `WORKSPACE_PERSISTENT` Environments
for jobs/services that need files, installed dependencies, or processes to survive between
Tasks. Persistent state is user-visible, Workspace-scoped, explicitly authorized, subject
to cost/retention/backup/network policies, and never inferred from a resumable Task. Each
new Task/Attempt still receives fresh grants, SecretLeases, EnvironmentControlLease, and
ExecutionLease; reuse of filesystem/process state does not reuse authority. The provider
must reattach and revalidate a persistent Environment after Runtime restart before use.

## Operational guarantees

- Runtime discovery and resource indexing stay lightweight; workers are demand-started.
- A daemon crash/reboot never implies that an external operation did not happen.
- A worker process exists only while a live session/use reference or explicit warm policy
  justifies it.
- Runtime readiness, AgentHost readiness, CapabilityHost health, Activation readiness, Environment
  readiness, and Task state are separate projections.
- See `STATE-MACHINES.md`, `SERVICES.md`, `FLOWS.md`, and `FAILURE-RECOVERY.md` for the
  canonical transition owners and recovery sequences.

## Desktop Coworker unattended work target

A named Coworker does not require its chat or desktop window to remain open. A separately enabled per-user litecoworkd supervisor hosts eligible due occurrences while the device is awake. GUI close and quit, background-disabled, login startup, locked screen, sleep, poweroff, daemon crash and restart are separate tested states. Locked GUIs may require unlock even if background file/API work continues. Sleeping or powered-off local machines perform no work; on wake the coordinator reconciles missed schedules and provider cursors before Task admission. A stopped native agent is not revived without auth/Environment/lease checks. Global Stop unattended work previews active Routines, triggers, Tasks, native workers and AMBIGUOUS Effects, and never implies an external send was cancelled simply because UI closed.


## Connector-auth and workflow runtime lifecycle

Ephemeral OAuth loopback listeners are Runtime-owned short-lived resources, not durable
services. They bind only during an active AuthAttempt, close on terminal result/cancel/
expiry, and are never restored as listening sockets after daemon restart.

Connector provider processes, compatibility runtimes and workflow backend clients follow
normal demand-driven lifecycle. Catalog presence does not start them. Active provider
handles are fenced by Runtime incarnation; durable Connection/Invocation truth survives
process restart while private handles are reacquired/reconciled.

A Coworker's product-language "own computer" does not mandate a permanent process/VM.
Actual Environment/browser/terminal leases are acquired for admitted work.

## V1 detailed design integration — 2026-10-12

Agent/browser Runtime restart recovery and UI state projection are detailed in V1-WORKFLOW-EVENT-LLD.md and CHROME-BROWSER-LLD.md. A reopened Tauri window can restore pane layout but cannot restore stale ExecutionLease, browser actor control, old CDP handle or authenticated provider session without current-incarnation revalidation. Draining stops new admissions, not already-applied external effects.

## Multi-agent telemetry, discovery and terminal runtime ownership — V1

The [Usage/Health LLD](V1-TELEMETRY-USAGE-RESILIENCE-LLD.md), [Agent Discovery LLD](V1-AGENT-DISCOVERY-AND-CATALOG-LLD.md), and [Integrated Terminal LLD](V1-INTEGRATED-TERMINAL-LLD.md) add target diagnostics, bounded nonblocking native agent probes, shell/profile discovery and scoped PTY supervision. Observer availability is not Runtime execution readiness. Idle-cache observation must not spawn native inference; closing terminal UI does not terminate unrelated Task work; provider session failure must preserve Task/Attempt/Effect reconciliation.


## Non-normative desktop implementation comparison - 2026-10-31

The [Desktop Reference Implementation Audit](DESKTOP-REFERENCE-IMPLEMENTATION-AUDIT.md) records DeepSeek Harness's admission-lock, request-drain, task-reinspection, positive Host-shutdown acknowledgement and fail-closed update sequence. This is a comparison checklist only. It does not promote the current LiteCowork signal/Operator-handler drain into a domain-complete Runtime stop: Task/Attempt drain, Effect reconciliation, lease fencing/release and local service-reference settlement remain the explicit integration gap in this document. A future stop/update contract must be composed and accepted by the owner domains; do not copy upstream timeout values or treat process exit as quiescence evidence.

## Personal work review (2026-12-12)

Exclusive input ownership and redacted takeover require a live authorized host. Remote continuity and inbound assistant access remain deferred. See [workload coverage](PERSONAL-WORK.md) and [implementation and acceptance](PERSONAL-WORK-LLD.md). Proposed changes retain existing release scope.

## Supervision, Windows Containment & Self-Updater Hardening (2026-12-18 — P0/P1 TARGET)

All items below are 100% BYOA-compatible (host-daemon owned, zero provider lock-in):

1. **Attempt Cancellation & Supervision (`apps/litecoworkd/src/agents/supervisor.rs`):**
   - Separate durable cancel acceptance (`CancelRequested`) from terminal settlement (`CANCELLED` / `STOP_UNCONFIRMED`).
   - Enforce **cancel-before-replace**: commit `turn_cancelled` in SQLite *before* closing stdio pipes or killing the child process tree so late frames cannot race into a committed reply.
   - Guard turn slots with an atomic `TurnSlotRegistry`, `RevocationGate`, and SQLite `BEGIN IMMEDIATE` write-authority check (`assert_run_write_allowed`).
   - Enforce first-initiator-wins `AbortCause` and monotonic call high-water marks to fence late subagent/tool callbacks.
2. **Windows Process-Tree, ConPTY & IPC Hardening (`crates/windows-local-security`, `crates/operator-ipc`):**
   - Spawn every child process `CREATE_SUSPENDED` → `AssignProcessToJobObject(KILL_ON_JOB_CLOSE)` → `ResumeThread` with `STARTUPINFOEXW` `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` explicit handle allowlisting (**only the 3 explicitly created child stdio handles**: pipe handles for stdio-piped transports like `devin acp`, `opencode acp`, `codex app-server`, `claude stream-json`, and stdio MCP servers; `NUL` strictly for unused/detached streams).
   - Pin `(pid, creation_time)` before any termination call to eliminate PID-reuse kills.
   - Eliminate `shell: true` on `.cmd`/`.bat` shims (CVE-2024-24576 / CVE-2024-27980) and pass large/untrusted prompts via `stdin` rather than command-line argv.
   - Install a **dual-write synchronous Rust panic hook** (stderr + crash log file) to prevent silent `0xc0000409` log drops.
   - Lock Windows Named Pipes with owner-only Win32 SDDL DACLs (`FILE_FLAG_FIRST_PIPE_INSTANCE`).
3. **5s Renderer-Ack Quit Watchdog (`apps/litecowork-ui/src-tauri`):**
   - On quit, set `APP_QUITTING` and await renderer flush ACK with a hard **5-second watchdog** so a wedged WebView can never block application exit.
4. **Pure-Rust Transactional Self-Updater:**
   - Stage verified binary + atomic pre-upgrade SQLite snapshot; automatically roll back to prior binary + snapshot if the first post-upgrade boot fails health/readiness checks.
