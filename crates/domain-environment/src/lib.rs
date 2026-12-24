//! Pure Environment identity validation and lifecycle decisions.
//!
//! Canonical Environment vocabulary and records live in [`environment`]; the
//! transactional `EnvironmentStore` port stays with the storage adapters in
//! `storage-core`, which converts this crate's `EnvironmentValidationError` into its
//! own error taxonomy. This crate does not call an EnvironmentProvider, authorize a Task,
//! create a lease, dispatch an agent, or persist state. Store adapters must still
//! enforce the supplied version/status compare-and-set and immutable-config checks.

use std::fmt;
mod browser_control;
pub mod environment;
pub use browser_control::{
    BrowserControlActor, BrowserControlError, BrowserControlLease, BrowserObservation,
};
mod browser_pointer;
use crate::environment::{
    BudgetEnforcement, BudgetEnforcementPolicy, CoworkerId, EnvironmentConfig, EnvironmentHealth,
    EnvironmentId, EnvironmentIdentity, EnvironmentLifetime, EnvironmentRecord,
    EnvironmentSharingScope, EnvironmentStatus, ExpectedState, IsolationSpec, LifecycleHolds,
    PinnedSourceResource, RuntimeId, RuntimeIncarnationId,
};
pub use browser_pointer::{
    BrowserFrameGeometry, BrowserPointerError, BrowserViewport, BrowserViewportPosition,
    PaneBounds, PointerClientPosition, transform_browser_pointer,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderReadinessProof {
    pub environment_id: EnvironmentId,
    pub runtime_id: RuntimeId,
    pub runtime_incarnation_id: RuntimeIncarnationId,
    pub provider_kind: String,
    pub source_resources: Vec<PinnedSourceResource>,
    pub isolation: IsolationSpec,
    pub health: EnvironmentHealth,
    pub budget_enforcement: BudgetEnforcement,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProviderProvisionResult {
    Ready(ProviderReadinessProof),
    Failed,
    Ambiguous,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProviderSuspendResult {
    Suspended,
    Failed,
    Ambiguous,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProviderDestroyResult {
    ConfirmedAbsent,
    Failed,
    Ambiguous,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LifecycleDecision {
    Applied(EnvironmentRecord),
    /// The state is deliberately unchanged. Reconcile provider state by stable request
    /// identity before trying again; a timeout is not proof of success or cleanup.
    ReconciliationRequired(EnvironmentRecord),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EnvironmentError {
    EmptyProviderKind,
    InvalidOwner,
    UserSharedUnavailable,
    InvalidSourcePin,
    InvalidNetworkPolicy,
    InvalidBudgetCurrency,
    CostBudgetMissingCurrency,
    BudgetEnforcementUnavailable,
    StaleState {
        expected: ExpectedState,
        actual: ExpectedState,
    },
    InvalidTransition {
        from: EnvironmentStatus,
        operation: &'static str,
    },
    LifecycleHeld(LifecycleHolds),
    InvalidSharingScopeChange,
    SharingScopeChangeHeld(LifecycleHolds),
    RetentionDisallowsDestroy,
    RequiredOutputsUncommitted,
    InvalidProviderProof,
    ImmutableConfigurationChanged,
    InvalidPersistedRecord,
    VersionExhausted,
}

impl fmt::Display for EnvironmentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for EnvironmentError {}

/// Constructs a new canonical record only after validating its ownership/configuration.
pub fn new_environment(
    identity: EnvironmentIdentity,
    config: EnvironmentConfig,
    created_at: impl Into<String>,
    updated_at: impl Into<String>,
) -> Result<EnvironmentRecord, EnvironmentError> {
    validate_configuration(&identity, &config)?;
    let created_at = created_at.into();
    let updated_at = updated_at.into();
    if created_at.trim().is_empty() || updated_at.trim().is_empty() {
        return Err(EnvironmentError::InvalidPersistedRecord);
    }
    EnvironmentRecord::from_persisted_parts(
        identity,
        config,
        EnvironmentStatus::New,
        EnvironmentHealth::Unknown,
        created_at,
        updated_at,
        1,
    )
    .map_err(|_| EnvironmentError::InvalidPersistedRecord)
}

/// Rehydrates persisted canonical fields and revalidates domain invariants. Storage
/// adapters must use this rather than deserializing an EnvironmentRecord unchecked.
pub fn restore_environment(
    identity: EnvironmentIdentity,
    config: EnvironmentConfig,
    status: EnvironmentStatus,
    health: EnvironmentHealth,
    created_at: impl Into<String>,
    updated_at: impl Into<String>,
    version: u64,
) -> Result<EnvironmentRecord, EnvironmentError> {
    validate_configuration(&identity, &config)?;
    let created_at = created_at.into();
    let updated_at = updated_at.into();
    if version == 0 || created_at.trim().is_empty() || updated_at.trim().is_empty() {
        return Err(EnvironmentError::InvalidPersistedRecord);
    }
    EnvironmentRecord::from_persisted_parts(
        identity, config, status, health, created_at, updated_at, version,
    )
    .map_err(|_| EnvironmentError::InvalidPersistedRecord)
}

/// Method-oriented pure lifecycle decisions over the canonical storage record.
pub trait EnvironmentLifecycle {
    fn expected_state(&self) -> ExpectedState;
    fn request_provision(
        &self,
        expected: ExpectedState,
    ) -> Result<LifecycleDecision, EnvironmentError>;
    fn apply_provision_result(
        &self,
        expected: ExpectedState,
        expected_runtime_incarnation_id: &RuntimeIncarnationId,
        result: ProviderProvisionResult,
    ) -> Result<LifecycleDecision, EnvironmentError>;
    fn request_suspend(
        &self,
        expected: ExpectedState,
        holds: LifecycleHolds,
    ) -> Result<LifecycleDecision, EnvironmentError>;
    fn apply_suspend_result(
        &self,
        expected: ExpectedState,
        result: ProviderSuspendResult,
    ) -> Result<LifecycleDecision, EnvironmentError>;
    fn request_resume(
        &self,
        expected: ExpectedState,
        holds: LifecycleHolds,
    ) -> Result<LifecycleDecision, EnvironmentError>;
    fn request_destroy(
        &self,
        expected: ExpectedState,
        holds: LifecycleHolds,
        retention_allows_destroy: bool,
        required_outputs_committed: bool,
    ) -> Result<LifecycleDecision, EnvironmentError>;
    fn apply_destroy_result(
        &self,
        expected: ExpectedState,
        result: ProviderDestroyResult,
    ) -> Result<LifecycleDecision, EnvironmentError>;
}

/// Storage adapters call this while holding the Environment aggregate write lock.
/// It ensures proposed state came from a current CAS and cannot rewrite the pinned
/// provider, owner, source, isolation, or budget configuration.
pub fn validate_transition_proposal(
    current: &EnvironmentRecord,
    expected: ExpectedState,
    proposed: &EnvironmentRecord,
) -> Result<(), EnvironmentError> {
    let actual = ExpectedState {
        version: current.version(),
        status: current.status(),
    };
    if actual != expected {
        return Err(EnvironmentError::StaleState { expected, actual });
    }
    if current.identity() != proposed.identity() || current.config() != proposed.config() {
        return Err(EnvironmentError::ImmutableConfigurationChanged);
    }
    if proposed.version()
        != expected
            .version
            .checked_add(1)
            .ok_or(EnvironmentError::VersionExhausted)?
    {
        return Err(EnvironmentError::InvalidPersistedRecord);
    }
    if !allowed_transition(expected.status, proposed.status()) {
        return Err(EnvironmentError::InvalidTransition {
            from: expected.status,
            operation: "persist transition proposal",
        });
    }
    Ok(())
}

/// Build the canonical state for F65. Storage must independently recheck the CAS,
/// Workspace/Coworker ownership, and live-use holds in the same write transaction.
pub fn change_sharing_scope(
    current: &EnvironmentRecord,
    expected: ExpectedState,
    target_scope: EnvironmentSharingScope,
    target_coworker_id: Option<CoworkerId>,
    holds: LifecycleHolds,
    updated_at: impl Into<String>,
) -> Result<EnvironmentRecord, EnvironmentError> {
    let actual = current.expected_state();
    if actual != expected {
        return Err(EnvironmentError::StaleState { expected, actual });
    }
    if current.config().lifetime != EnvironmentLifetime::WorkspacePersistent
        || current.status() != EnvironmentStatus::Suspended
        || current.config().sharing_scope == EnvironmentSharingScope::UserShared
        || !matches!(
            current.config().sharing_scope,
            EnvironmentSharingScope::CoworkerPrivate | EnvironmentSharingScope::WorkspaceShared
        )
        || !matches!(
            target_scope,
            EnvironmentSharingScope::CoworkerPrivate | EnvironmentSharingScope::WorkspaceShared
        )
    {
        return Err(EnvironmentError::InvalidSharingScopeChange);
    }
    if holds != LifecycleHolds::default() {
        return Err(EnvironmentError::SharingScopeChangeHeld(holds));
    }
    let owner_coworker_id = match (target_scope, target_coworker_id) {
        (EnvironmentSharingScope::CoworkerPrivate, Some(id)) => Some(id),
        (EnvironmentSharingScope::WorkspaceShared, None) => None,
        _ => return Err(EnvironmentError::InvalidSharingScopeChange),
    };
    if target_scope == current.config().sharing_scope {
        return Err(EnvironmentError::InvalidSharingScopeChange);
    }

    let updated_at = updated_at.into();
    if updated_at.trim().is_empty() {
        return Err(EnvironmentError::InvalidPersistedRecord);
    }
    let version = current
        .version()
        .checked_add(1)
        .ok_or(EnvironmentError::VersionExhausted)?;
    let mut identity = current.identity().clone();
    identity.owner.coworker_id = owner_coworker_id;
    let mut config = current.config().clone();
    config.sharing_scope = target_scope;
    validate_configuration(&identity, &config)?;
    EnvironmentRecord::from_persisted_parts(
        identity,
        config,
        current.status(),
        current.health(),
        current.created_at().to_owned(),
        updated_at,
        version,
    )
    .map_err(|_| EnvironmentError::InvalidPersistedRecord)
}

fn allowed_transition(from: EnvironmentStatus, to: EnvironmentStatus) -> bool {
    use EnvironmentStatus::*;
    matches!(
        (from, to),
        (New, Provisioning)
            | (Provisioning, Ready | Failed)
            | (Ready, Busy | Checkpointing | Destroying)
            | (Busy, Ready | Checkpointing)
            | (Checkpointing, Ready | Suspended | Failed)
            | (Suspended, Provisioning | Destroying)
            | (Failed, Destroying)
            | (Destroying, Destroyed | Failed)
    )
}

impl EnvironmentLifecycle for EnvironmentRecord {
    fn expected_state(&self) -> ExpectedState {
        Lifecycle(self).expected_state()
    }
    fn request_provision(
        &self,
        expected: ExpectedState,
    ) -> Result<LifecycleDecision, EnvironmentError> {
        Lifecycle(self).request_provision(expected)
    }
    fn apply_provision_result(
        &self,
        expected: ExpectedState,
        expected_runtime_incarnation_id: &RuntimeIncarnationId,
        result: ProviderProvisionResult,
    ) -> Result<LifecycleDecision, EnvironmentError> {
        Lifecycle(self).apply_provision_result(expected, expected_runtime_incarnation_id, result)
    }
    fn request_suspend(
        &self,
        expected: ExpectedState,
        holds: LifecycleHolds,
    ) -> Result<LifecycleDecision, EnvironmentError> {
        Lifecycle(self).request_suspend(expected, holds)
    }
    fn apply_suspend_result(
        &self,
        expected: ExpectedState,
        result: ProviderSuspendResult,
    ) -> Result<LifecycleDecision, EnvironmentError> {
        Lifecycle(self).apply_suspend_result(expected, result)
    }
    fn request_resume(
        &self,
        expected: ExpectedState,
        holds: LifecycleHolds,
    ) -> Result<LifecycleDecision, EnvironmentError> {
        Lifecycle(self).request_resume(expected, holds)
    }
    fn request_destroy(
        &self,
        expected: ExpectedState,
        holds: LifecycleHolds,
        retention_allows_destroy: bool,
        required_outputs_committed: bool,
    ) -> Result<LifecycleDecision, EnvironmentError> {
        Lifecycle(self).request_destroy(
            expected,
            holds,
            retention_allows_destroy,
            required_outputs_committed,
        )
    }
    fn apply_destroy_result(
        &self,
        expected: ExpectedState,
        result: ProviderDestroyResult,
    ) -> Result<LifecycleDecision, EnvironmentError> {
        Lifecycle(self).apply_destroy_result(expected, result)
    }
}

struct Lifecycle<'a>(&'a EnvironmentRecord);

impl std::ops::Deref for Lifecycle<'_> {
    type Target = EnvironmentRecord;
    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl Lifecycle<'_> {
    pub fn expected_state(&self) -> ExpectedState {
        ExpectedState {
            version: self.version(),
            status: self.status(),
        }
    }

    pub fn request_provision(
        &self,
        expected: ExpectedState,
    ) -> Result<LifecycleDecision, EnvironmentError> {
        self.check_expected(expected)?;
        self.transition(
            EnvironmentStatus::New,
            EnvironmentStatus::Provisioning,
            "provision",
        )
    }

    pub fn apply_provision_result(
        &self,
        expected: ExpectedState,
        expected_runtime_incarnation_id: &RuntimeIncarnationId,
        result: ProviderProvisionResult,
    ) -> Result<LifecycleDecision, EnvironmentError> {
        self.check_expected(expected)?;
        if self.status() != EnvironmentStatus::Provisioning {
            return Err(self.invalid_transition("apply provision result"));
        }
        match result {
            ProviderProvisionResult::Ready(proof) => {
                if !self.proof_matches(&proof, expected_runtime_incarnation_id) {
                    // A malformed/mismatched readiness report does not prove the
                    // provider failed to create the Environment. Keep admission
                    // pending until the provider state and locator are reconciled.
                    return Ok(LifecycleDecision::ReconciliationRequired(self.0.clone()));
                }
                self.transition_with_health(
                    EnvironmentStatus::Provisioning,
                    EnvironmentStatus::Ready,
                    proof.health,
                    "provider ready",
                )
            }
            ProviderProvisionResult::Failed => self.transition(
                EnvironmentStatus::Provisioning,
                EnvironmentStatus::Failed,
                "provider provisioning failed",
            ),
            ProviderProvisionResult::Ambiguous => {
                Ok(LifecycleDecision::ReconciliationRequired(self.0.clone()))
            }
        }
    }

    /// Caller must have closed new-use admission and supply a fresh authoritative hold
    /// snapshot. Holds cause denial; this decision does not wait for them to settle.
    pub fn request_suspend(
        &self,
        expected: ExpectedState,
        holds: LifecycleHolds,
    ) -> Result<LifecycleDecision, EnvironmentError> {
        self.check_expected(expected)?;
        if !matches!(
            self.status(),
            EnvironmentStatus::Ready | EnvironmentStatus::Busy
        ) {
            return Err(self.invalid_transition("suspend"));
        }
        ensure_no_holds(holds)?;
        self.transition(self.status(), EnvironmentStatus::Checkpointing, "suspend")
    }

    pub fn apply_suspend_result(
        &self,
        expected: ExpectedState,
        result: ProviderSuspendResult,
    ) -> Result<LifecycleDecision, EnvironmentError> {
        self.check_expected(expected)?;
        if self.status() != EnvironmentStatus::Checkpointing {
            return Err(self.invalid_transition("apply suspend result"));
        }
        match result {
            ProviderSuspendResult::Suspended => self.transition(
                EnvironmentStatus::Checkpointing,
                EnvironmentStatus::Suspended,
                "provider confirmed suspension",
            ),
            ProviderSuspendResult::Failed => self.transition(
                EnvironmentStatus::Checkpointing,
                EnvironmentStatus::Failed,
                "provider suspension failed",
            ),
            ProviderSuspendResult::Ambiguous => {
                Ok(LifecycleDecision::ReconciliationRequired(self.0.clone()))
            }
        }
    }

    /// Resume reattaches/revalidates only. It never restores prior Task grants,
    /// Secrets, control leases, or ExecutionLeases.
    pub fn request_resume(
        &self,
        expected: ExpectedState,
        holds: LifecycleHolds,
    ) -> Result<LifecycleDecision, EnvironmentError> {
        self.check_expected(expected)?;
        if self.status() != EnvironmentStatus::Suspended {
            return Err(self.invalid_transition("resume"));
        }
        ensure_no_holds(holds)?;
        self.transition(
            EnvironmentStatus::Suspended,
            EnvironmentStatus::Provisioning,
            "resume",
        )
    }

    pub fn request_destroy(
        &self,
        expected: ExpectedState,
        holds: LifecycleHolds,
        retention_allows_destroy: bool,
        required_outputs_committed: bool,
    ) -> Result<LifecycleDecision, EnvironmentError> {
        self.check_expected(expected)?;
        if !matches!(
            self.status(),
            EnvironmentStatus::Ready | EnvironmentStatus::Suspended | EnvironmentStatus::Failed
        ) {
            return Err(self.invalid_transition("destroy"));
        }
        ensure_no_holds(holds)?;
        if !retention_allows_destroy {
            return Err(EnvironmentError::RetentionDisallowsDestroy);
        }
        if !required_outputs_committed {
            return Err(EnvironmentError::RequiredOutputsUncommitted);
        }
        self.transition(self.status(), EnvironmentStatus::Destroying, "destroy")
    }

    pub fn apply_destroy_result(
        &self,
        expected: ExpectedState,
        result: ProviderDestroyResult,
    ) -> Result<LifecycleDecision, EnvironmentError> {
        self.check_expected(expected)?;
        if self.status() != EnvironmentStatus::Destroying {
            return Err(self.invalid_transition("apply destroy result"));
        }
        match result {
            ProviderDestroyResult::ConfirmedAbsent => self.transition(
                EnvironmentStatus::Destroying,
                EnvironmentStatus::Destroyed,
                "provider confirmed absence",
            ),
            ProviderDestroyResult::Failed => self.transition(
                EnvironmentStatus::Destroying,
                EnvironmentStatus::Failed,
                "provider destruction failed",
            ),
            // Timeout/lost response/unknown state is not proof that cleanup completed.
            ProviderDestroyResult::Ambiguous => {
                Ok(LifecycleDecision::ReconciliationRequired(self.0.clone()))
            }
        }
    }

    fn proof_matches(
        &self,
        proof: &ProviderReadinessProof,
        expected_runtime_incarnation_id: &RuntimeIncarnationId,
    ) -> bool {
        proof.environment_id == self.identity().environment_id
            && proof.runtime_id == self.identity().runtime_id
            && &proof.runtime_incarnation_id == expected_runtime_incarnation_id
            && proof.provider_kind == self.config().provider_kind
            && proof.source_resources == self.config().source_resources
            && proof.isolation == self.config().isolation
            && proof.health == EnvironmentHealth::Healthy
            && proof.budget_enforcement == self.config().budget_enforcement
            && match self.config().budget_enforcement_policy {
                BudgetEnforcementPolicy::RequireProviderEnforced => {
                    proof.budget_enforcement == BudgetEnforcement::ProviderEnforced
                }
                BudgetEnforcementPolicy::AllowHostMonitored => matches!(
                    proof.budget_enforcement,
                    BudgetEnforcement::ProviderEnforced | BudgetEnforcement::HostMonitored
                ),
            }
    }

    fn check_expected(&self, expected: ExpectedState) -> Result<(), EnvironmentError> {
        let actual = self.expected_state();
        if actual != expected {
            return Err(EnvironmentError::StaleState { expected, actual });
        }
        Ok(())
    }

    fn transition(
        &self,
        from: EnvironmentStatus,
        to: EnvironmentStatus,
        operation: &'static str,
    ) -> Result<LifecycleDecision, EnvironmentError> {
        let health = if to == EnvironmentStatus::Failed {
            EnvironmentHealth::Unknown
        } else {
            self.health()
        };
        self.transition_with_health(from, to, health, operation)
    }

    fn transition_with_health(
        &self,
        from: EnvironmentStatus,
        to: EnvironmentStatus,
        health: EnvironmentHealth,
        operation: &'static str,
    ) -> Result<LifecycleDecision, EnvironmentError> {
        if self.status() != from {
            return Err(self.invalid_transition(operation));
        }
        let version = self
            .version()
            .checked_add(1)
            .ok_or(EnvironmentError::VersionExhausted)?;
        let record = self
            .0
            .with_domain_state(to, health, version)
            .map_err(|_| EnvironmentError::VersionExhausted)?;
        Ok(LifecycleDecision::Applied(record))
    }

    fn invalid_transition(&self, operation: &'static str) -> EnvironmentError {
        EnvironmentError::InvalidTransition {
            from: self.status(),
            operation,
        }
    }
}

fn ensure_no_holds(holds: LifecycleHolds) -> Result<(), EnvironmentError> {
    if holds.active_attempts > 0
        || holds.unsettled_invocations > 0
        || holds.unsettled_control_leases > 0
        || holds.checkpoint_holds > 0
        || holds.unresolved_effects > 0
    {
        Err(EnvironmentError::LifecycleHeld(holds))
    } else {
        Ok(())
    }
}

pub fn validate_configuration(
    identity: &EnvironmentIdentity,
    config: &EnvironmentConfig,
) -> Result<(), EnvironmentError> {
    if config.provider_kind.trim().is_empty() {
        return Err(EnvironmentError::EmptyProviderKind);
    }
    if config.name.trim().is_empty() {
        return Err(EnvironmentError::InvalidPersistedRecord);
    }
    if config.sharing_scope == EnvironmentSharingScope::UserShared {
        // DATA-MODEL has no durable principal owner/attachment; ENVIRONMENTS defers it in v1.
        return Err(EnvironmentError::UserSharedUnavailable);
    }
    match (config.lifetime, config.provision_preview_digest.as_deref()) {
        (EnvironmentLifetime::WorkspacePersistent, Some(digest)) if valid_sha256(digest) => {}
        (EnvironmentLifetime::WorkspacePersistent, _) => {
            return Err(EnvironmentError::InvalidPersistedRecord);
        }
        (_, None) => {}
        (_, Some(_)) => return Err(EnvironmentError::InvalidPersistedRecord),
    }
    if !config.network_policy.deny_private_networks {
        return Err(EnvironmentError::InvalidNetworkPolicy);
    }
    if config
        .source_resources
        .iter()
        .any(|source| !valid_sha256(&source.content_digest))
    {
        return Err(EnvironmentError::InvalidSourcePin);
    }
    if config.budget_ceiling.max_cost_minor_units.is_some()
        && config
            .budget_ceiling
            .currency
            .as_ref()
            .is_none_or(|currency| !valid_currency(currency))
    {
        return Err(EnvironmentError::CostBudgetMissingCurrency);
    }
    if config
        .budget_ceiling
        .currency
        .as_ref()
        .is_some_and(|currency| !valid_currency(currency))
    {
        return Err(EnvironmentError::InvalidBudgetCurrency);
    }
    if config.budget_enforcement == BudgetEnforcement::Unavailable
        || (config.budget_enforcement_policy == BudgetEnforcementPolicy::RequireProviderEnforced
            && config.budget_enforcement != BudgetEnforcement::ProviderEnforced)
    {
        return Err(EnvironmentError::BudgetEnforcementUnavailable);
    }

    let owner = &identity.owner;
    let owner_fields_match = match config.sharing_scope {
        EnvironmentSharingScope::AttemptPrivate => {
            owner.task_id.is_some()
                && owner.attempt_id.is_some()
                && owner.coworker_id.is_none()
                && owner.principal_id.is_none()
        }
        EnvironmentSharingScope::TaskShared => {
            owner.task_id.is_some()
                && owner.attempt_id.is_none()
                && owner.coworker_id.is_none()
                && owner.principal_id.is_none()
        }
        EnvironmentSharingScope::CoworkerPrivate => {
            owner.task_id.is_none()
                && owner.attempt_id.is_none()
                && owner.coworker_id.is_some()
                && owner.principal_id.is_none()
        }
        EnvironmentSharingScope::WorkspaceShared => {
            owner.task_id.is_none()
                && owner.attempt_id.is_none()
                && owner.coworker_id.is_none()
                && owner.principal_id.is_none()
        }
        EnvironmentSharingScope::UserShared => false,
    };
    if !owner_fields_match {
        return Err(EnvironmentError::InvalidOwner);
    }
    match config.lifetime {
        EnvironmentLifetime::Attempt if owner.task_id.is_none() || owner.attempt_id.is_none() => {
            return Err(EnvironmentError::InvalidOwner);
        }
        EnvironmentLifetime::TaskRetained
            if owner.task_id.is_none() || owner.attempt_id.is_some() =>
        {
            return Err(EnvironmentError::InvalidOwner);
        }
        EnvironmentLifetime::WorkspacePersistent
            if owner.task_id.is_some() || owner.attempt_id.is_some() =>
        {
            return Err(EnvironmentError::InvalidOwner);
        }
        _ => {}
    }
    if config.sharing_scope == EnvironmentSharingScope::CoworkerPrivate
        && config.lifetime != EnvironmentLifetime::WorkspacePersistent
    {
        return Err(EnvironmentError::InvalidOwner);
    }
    if config.isolation.write_scope.workspace_id != identity.owner_workspace_id {
        return Err(EnvironmentError::InvalidOwner);
    }
    Ok(())
}

fn valid_currency(currency: &str) -> bool {
    currency.len() == 3 && currency.bytes().all(|byte| byte.is_ascii_uppercase())
}

fn valid_sha256(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

include!("lib_tests.rs");
