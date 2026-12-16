//! Internal Core persistence port for already-admitted CapabilityInvocation lifecycle
//! observations, plus the combined Trust/Approval/Effect dispatch admission boundary.

use crate::{DomainEvent, StoreError};
pub use domain_invocations::{CapabilityInvocationRecord, InvocationStatus};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityInvocationEventContext {
    pub event_id: String,
    pub origin_runtime_id: String,
    pub origin_runtime_incarnation_id: String,
    pub hlc_timestamp: String,
    pub correlation_id: String,
    pub causation_id: Option<String>,
    pub recorded_at: String,
}

#[derive(Clone, Debug)]
pub struct CapabilityInvocationTransitionCommit {
    pub workspace_id: String,
    pub invocation_id: String,
    pub expected_version: u64,
    pub next_status: InvocationStatus,
    pub request_id: String,
    pub event: CapabilityInvocationEventContext,
}

/// Provenance claimed by the provider adapter that has authenticated the
/// external observation. The SQLite store verifies Runtime authority and the
/// bound provider identity, but does not itself authenticate provider responses.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum InvocationProviderObservationSource {
    AuthenticatedCallback,
    AuthenticatedQuery,
}

/// Sanitized provider observation. Only a trusted adapter that has authenticated
/// provider state and matched it to the immutable request may submit this value.
/// No HTTP route exposes this command; it is an internal persistence port.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityInvocationProviderObservation {
    pub invocation_id: String,
    pub request_digest: String,
    pub provider_identity_digest: String,
    pub terminal_status: InvocationStatus,
    pub observed_at: String,
    pub source: InvocationProviderObservationSource,
}

#[derive(Clone, Debug)]
pub struct CapabilityInvocationReconciliationCommit {
    pub workspace_id: String,
    pub invocation_id: String,
    pub expected_version: u64,
    pub request_id: String,
    pub observation: CapabilityInvocationProviderObservation,
    pub event: CapabilityInvocationEventContext,
}

/// Owner-scoped keyset page over durable Invocation history for one Task.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityInvocationPageRequest {
    pub owner_principal_id: String,
    pub workspace_id: String,
    pub task_id: String,
    pub after_created_at: Option<String>,
    pub after_invocation_id: Option<String>,
    /// Storage accepts 1..=201 so the Operator can fetch one extra row to detect a
    /// continuation cursor while exposing at most 200 rows to clients.
    pub limit: usize,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedCapabilityInvocation {
    pub invocation: CapabilityInvocationRecord,
    pub event: DomainEvent,
    pub replayed: bool,
}

/// Internal transition writer. `DISPATCHED` is deliberately absent as a command: a
/// future combined Trust + Effect + ApprovalUse admission transaction must own it.
pub trait CapabilityInvocationStore: Send + Sync {
    fn transition_invocation(
        &self,
        commit: CapabilityInvocationTransitionCommit,
    ) -> Result<CommittedCapabilityInvocation, StoreError>;

    /// Persist an authenticated provider observation for an AMBIGUOUS record.
    /// Implementations must bind its invocation, request, and provider identity,
    /// then atomically commit state, event, and idempotency receipt.
    fn reconcile_terminal_invocation(
        &self,
        commit: CapabilityInvocationReconciliationCommit,
    ) -> Result<CommittedCapabilityInvocation, StoreError>;

    /// Read one Invocation only after checking the authenticated Workspace owner.
    fn get_invocation_for_owner(
        &self,
        owner_principal_id: &str,
        workspace_id: &str,
        invocation_id: &str,
    ) -> Result<Option<CapabilityInvocationRecord>, StoreError>;

    /// Read a stable descending Task history page under owner/Workspace scope.
    fn list_task_invocations_for_owner(
        &self,
        request: CapabilityInvocationPageRequest,
    ) -> Result<Vec<CapabilityInvocationRecord>, StoreError>;
}

/// Core Trust decision issued for one exact Invocation request.
///
/// The storage boundary re-checks every binding of this value against the
/// persisted rows before it starts an Effect. A decision for a different
/// request, grant, activation, scope or Effect never authorizes a dispatch.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TrustDispatchDecision {
    /// `ALLOW` or `REQUIRE_APPROVAL`. `DENY` never authorizes a dispatch.
    pub decision: String,
    pub reason_code: String,
    pub policy_id: String,
    pub policy_revision: u32,
    pub policy_content_digest: String,
    /// Digest of the exact operation request this decision was issued for.
    pub request_digest: String,
    /// Digest of the exact capability/action/target/execution binding.
    pub action_digest: String,
    /// Digest of the Workspace and scope the decision was issued in.
    pub scope_digest: String,
    pub invocation_id: String,
    pub capability_grant_id: String,
    pub activation_id: String,
    pub effect_id: String,
}

/// Event identities for the three durable facts one admission transaction commits.
#[derive(Clone, Debug)]
pub struct CapabilityDispatchEvents {
    pub invocation: CapabilityInvocationEventContext,
    pub effect: crate::EffectEvidenceEventContext,
    pub approval_use: crate::EffectEvidenceEventContext,
}

/// Internal, Runtime-authenticated request to admit one consequential dispatch.
///
/// No Operator route exposes this command. The Broker is the only intended
/// caller, and it may dispatch a provider only after this transaction commits.
#[derive(Clone, Debug)]
pub struct AdmitCapabilityDispatchCommit {
    pub workspace_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub request_id: String,
    pub invocation_id: String,
    pub expected_invocation_version: u64,
    pub effect_id: String,
    pub expected_effect_version: u64,
    /// Approval whose single use this admission consumes for the Effect.
    pub approval_id: String,
    pub approval_use_id: String,
    pub trust_decision: TrustDispatchDecision,
    pub events: CapabilityDispatchEvents,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedCapabilityDispatch {
    pub invocation_id: String,
    pub invocation_version: u64,
    pub effect_id: String,
    pub effect_version: u64,
    pub effect_state: String,
    pub dispatch_ordinal: u32,
    pub approval_use_id: String,
    pub approval_id: String,
    pub events: Vec<DomainEvent>,
    pub replayed: bool,
}

/// Internal Runtime request to CREATE an Effect-free connector READ Invocation.
///
/// Only CONVERSATION / TASK_PLANNING scopes are admitted. The writer resolves a
/// live AgentSession + ACTIVE Activation that match the durable grant before
/// INSERT; SQLite admission triggers remain the hard fence. Attempt-execution
/// and Effect-bound writes must not use this path. No Operator route exposes
/// this command as a free-standing public create API.
#[derive(Clone, Debug)]
pub struct CreateEffectFreeCapabilityInvocationCommit {
    pub workspace_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub request_id: String,
    pub invocation_id: String,
    pub capability_grant_id: String,
    pub scope_kind: String,
    pub conversation_id: Option<String>,
    pub task_id: Option<String>,
    pub capability_ref: serde_json::Value,
    pub operation: String,
    pub request_digest: String,
    pub execution_method: String,
    pub event: CapabilityInvocationEventContext,
}

/// Internal Runtime request to DISPATCH an Effect-free connector READ Invocation.
///
/// Only CONVERSATION / TASK_PLANNING Invocations with `effect_id IS NULL` may use
/// this path (sqlite-v38). Attempt-execution / Effect-bound writes must use
/// `admit_capability_dispatch`. No Operator route exposes this command directly.
#[derive(Clone, Debug)]
pub struct AdmitEffectFreeInvocationDispatchCommit {
    pub workspace_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub request_id: String,
    pub invocation_id: String,
    pub expected_invocation_version: u64,
    pub event: CapabilityInvocationEventContext,
}

/// Internal Runtime request to CREATE an Attempt-scoped Effect-bound Invocation.
///
/// Inserts `CREATED` with `effect_id IS NULL` under ATTEMPT_EXECUTION so a later
/// `propose_effect` / `admit_capability_dispatch` can bind the Effect. Resolves a
/// live Attempt AgentSession + ACTIVE Activation matching the Trust-issued grant.
/// No Operator route exposes this command.
#[derive(Clone, Debug)]
pub struct CreateAttemptCapabilityInvocationCommit {
    pub workspace_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub request_id: String,
    pub invocation_id: String,
    pub capability_grant_id: String,
    pub task_id: String,
    pub attempt_id: String,
    pub capability_ref: serde_json::Value,
    pub operation: String,
    pub request_digest: String,
    pub execution_method: String,
    pub event: CapabilityInvocationEventContext,
}

/// Mode for Core `workspace.file.replace` activations: no host binding required.
pub const CORE_FILE_REPLACE_ACTIVATION_MODE: &str = "CORE_DETERMINISTIC_LOCAL";

/// Internal Runtime request to ensure an ACTIVE Core file-replace Activation exists
/// for an admitted Attempt before Invocation create. Idempotent by exact
/// workspace/task/attempt/capability_ref/runtime incarnation. No Operator route.
#[derive(Clone, Debug)]
pub struct EnsureCoreBuiltinAttemptActivationCommit {
    pub workspace_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub request_id: String,
    pub activation_id: String,
    pub task_id: String,
    pub attempt_id: String,
    pub capability_ref: serde_json::Value,
    pub recorded_at: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedCapabilityActivation {
    pub activation_id: String,
    pub workspace_id: String,
    pub scope_kind: String,
    pub task_id: String,
    pub attempt_id: String,
    pub status: String,
    pub mode: String,
    pub replayed: bool,
}

/// The combined Trust + ApprovalUse + Invocation + Effect admission writer.
///
/// One authoritative transaction rechecks the live owner/lease, grant,
/// activation, exact Trust decision and exact Approval, then transitions the
/// Invocation, links and starts its Effect, appends the single `ApprovalUse`,
/// and writes the state snapshots, events, audit record and idempotency
/// receipt together. A rejected admission writes nothing.
/// Ensure an ACTIVE Attempt-scoped Activation for an arbitrary capability
/// ref (connector writes). Mirrors the Core-builtin ensure contract: replays
/// an existing ACTIVE row with the same Attempt + capability_ref + Runtime
/// incarnation; creates no host binding.
#[derive(Clone, Debug)]
pub struct EnsureAttemptCapabilityActivationCommit {
    pub workspace_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub request_id: String,
    pub activation_id: String,
    pub task_id: String,
    pub attempt_id: String,
    pub capability_ref: serde_json::Value,
    pub mode: String,
    pub recorded_at: String,
}

pub trait CapabilityDispatchStore: Send + Sync {
    fn admit_capability_dispatch(
        &self,
        commit: AdmitCapabilityDispatchCommit,
    ) -> Result<CommittedCapabilityDispatch, StoreError>;

    /// CREATE an Effect-free connector READ Invocation under live authority.
    ///
    /// Resolves ACTIVE AgentSession + Activation for the grant's Conversation
    /// or Task-planning scope on this Runtime incarnation, then inserts
    /// `CREATED` with `effect_id IS NULL`. Refuses Attempt-execution scope and
    /// missing live authority before write.
    fn create_effect_free_capability_invocation(
        &self,
        commit: CreateEffectFreeCapabilityInvocationCommit,
    ) -> Result<CommittedCapabilityInvocation, StoreError>;

    /// CREATE an Attempt-scoped Invocation for a later Effect-bound dispatch.
    ///
    /// Resolves ACTIVE ATTEMPT_EXECUTION AgentSession + Activation for the grant
    /// on this Runtime incarnation, then inserts `CREATED` with `effect_id IS NULL`.
    /// Refuses Conversation/planning scopes and missing live Attempt authority.
    fn create_attempt_capability_invocation(
        &self,
        commit: CreateAttemptCapabilityInvocationCommit,
    ) -> Result<CommittedCapabilityInvocation, StoreError>;

    /// Ensure an ACTIVE Core `workspace.file.replace` Activation for an Attempt.
    ///
    /// Creates no host binding (DETERMINISTIC_LOCAL). Replays an existing ACTIVE
    /// row with the same Attempt + capability_ref + Runtime incarnation. Must run
    /// before `create_attempt_capability_invocation` when no Activation exists.
    fn ensure_core_builtin_attempt_activation(
        &self,
        commit: EnsureCoreBuiltinAttemptActivationCommit,
    ) -> Result<CommittedCapabilityActivation, StoreError>;

    /// Ensure an ACTIVE Attempt Activation for an arbitrary capability ref.
    fn ensure_attempt_capability_activation(
        &self,
        _commit: EnsureAttemptCapabilityActivationCommit,
    ) -> Result<CommittedCapabilityActivation, StoreError> {
        Err(StoreError::Invalid(
            "ATTEMPT_CAPABILITY_ACTIVATION_ENSURE_UNSUPPORTED".to_owned(),
        ))
    }

    /// DISPATCH a connector READ Invocation that stays Effect-free.
    ///
    /// Refuses Attempt-execution scope and any row that already carries an
    /// `effect_id`. Live-authority SQLite triggers still apply.
    fn admit_effect_free_invocation_dispatch(
        &self,
        commit: AdmitEffectFreeInvocationDispatchCommit,
    ) -> Result<CommittedCapabilityInvocation, StoreError>;
}
