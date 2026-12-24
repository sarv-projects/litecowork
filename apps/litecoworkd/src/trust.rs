//! Core-internal Trust policy evaluation and approval-request production.
//!
//! Policy evaluation is a pure decision primitive. The approval producer persists
//! only an exact Task/Attempt-bound request through the transactional ApprovalStore;
//! neither path dispatches providers, issues grants/SecretLeases, nor creates an
//! independently reusable permit. CapabilityBroker admission remains fail-closed
//! until its authorization/effect/audit transaction is implemented.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use storage_core::{
    ApprovalActor, ApprovalRecord, ApprovalStore, CORE_FILE_REPLACE_CAPABILITY_DIGEST,
    CORE_FILE_REPLACE_CAPABILITY_ID, CORE_FILE_REPLACE_CAPABILITY_SOURCE, EventDraft,
    RequestApprovalCommit, StoreError,
};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};

const APPROVAL_TTL_MINUTES: i64 = 15;

macro_rules! id_type {
    ($name:ident) => {
        #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
        #[serde(transparent)]
        pub(crate) struct $name(pub(crate) String);

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_owned())
            }
        }
    };
}

id_type!(WorkspaceId);
id_type!(PrincipalId);
id_type!(CapabilityGrantId);
id_type!(AgentSessionId);
id_type!(RuntimeId);
id_type!(RuntimeIncarnationId);
id_type!(InvocationId);
id_type!(ActivationId);
id_type!(OperationId);
id_type!(EffectId);

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum CapabilityIdentityKind {
    PackageComponent,
    McpSkill,
    CoreBuiltin,
}

/// Canonical CapabilityRef value. Keeping the normalized source/version/digest
/// identity typed here prevents an approval target from degrading to a display name
/// or capability ID string.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CapabilityRef {
    pub(crate) capability_id: String,
    pub(crate) identity_kind: CapabilityIdentityKind,
    pub(crate) source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) package_version: Option<String>,
    pub(crate) digest: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) component: Option<String>,
}

impl From<&str> for CapabilityRef {
    fn from(value: &str) -> Self {
        // Compact test fixture constructor. Production callers supply all fields
        // observed from the normalized provider/package identity.
        Self {
            capability_id: value.to_owned(),
            identity_kind: CapabilityIdentityKind::PackageComponent,
            source: "test:litespm".to_owned(),
            package_version: Some("1.0.0".to_owned()),
            digest: digest_bytes(b"test package digest"),
            component: None,
        }
    }
}

impl CapabilityRef {
    fn validate(&self) -> bool {
        let valid_text = |value: &str, maximum: usize| {
            !value.trim().is_empty()
                && value.len() <= maximum
                && !value.chars().any(char::is_control)
        };
        if !valid_text(&self.capability_id, 256)
            || !valid_text(&self.source, 1024)
            || !is_sha256_digest(&self.digest)
        {
            return false;
        }
        match self.identity_kind {
            CapabilityIdentityKind::PackageComponent => {
                self.package_version
                    .as_deref()
                    .is_some_and(|value| valid_text(value, 256))
                    && self
                        .component
                        .as_deref()
                        .is_none_or(|value| valid_text(value, 1024))
            }
            CapabilityIdentityKind::McpSkill => {
                self.package_version.is_none()
                    && self
                        .component
                        .as_deref()
                        .is_some_and(|value| valid_text(value, 2048))
            }
            CapabilityIdentityKind::CoreBuiltin => {
                self.capability_id == CORE_FILE_REPLACE_CAPABILITY_ID
                    && self.source == CORE_FILE_REPLACE_CAPABILITY_SOURCE
                    && self.package_version.is_none()
                    && self.component.as_deref() == Some(CORE_FILE_REPLACE_CAPABILITY_ID)
                    && self.digest == CORE_FILE_REPLACE_CAPABILITY_DIGEST
            }
        }
    }
}

/// Closed Core identity for `workspace.file.replace` Approval / Trust evaluation.
pub(crate) fn core_file_replace_capability_ref() -> CapabilityRef {
    CapabilityRef {
        capability_id: CORE_FILE_REPLACE_CAPABILITY_ID.to_owned(),
        identity_kind: CapabilityIdentityKind::CoreBuiltin,
        source: CORE_FILE_REPLACE_CAPABILITY_SOURCE.to_owned(),
        package_version: None,
        digest: CORE_FILE_REPLACE_CAPABILITY_DIGEST.to_owned(),
        component: Some(CORE_FILE_REPLACE_CAPABILITY_ID.to_owned()),
    }
}

/// Digest of a closed FILE_REPLACEMENT Effect target for AuthorizationRequest binding.
pub(crate) fn file_replacement_target_digest(target: &serde_json::Value) -> String {
    digest_serializable(target)
}

/// Bind a live Attempt evaluation context to Core `workspace.file.replace`.
/// Updates grant/activation/capability/operation/target/effect fields and returns
/// a digest-aligned `AuthorizationRequest` for `request_approval`.
pub(crate) fn bind_core_file_replace_authorization(
    current: &mut StoredEvaluationContext,
    target: &serde_json::Value,
    effect_id: &str,
) -> AuthorizationRequest {
    let capability = core_file_replace_capability_ref();
    let operation = OperationId::from(CORE_FILE_REPLACE_CAPABILITY_ID);
    let target_digest = file_replacement_target_digest(target);
    current.grant_capability_ref = capability.clone();
    current.activation_capability_ref = capability.clone();
    current.capability_ref = capability.clone();
    current.operation = operation.clone();
    current.grant_allowed_operations = vec![operation.clone()];
    current.execution_method = ExecutionMethod::DeterministicLocal;
    current.target_digest = target_digest.clone();
    current.effect_id = Some(EffectId::from(effect_id));
    current.effect_proposed = true;
    current.approval_status = None;
    current.approval_action_digest = None;
    let mut request = current.authorization_request();
    request.capability_ref = capability;
    request.operation = operation;
    request.execution_method = ExecutionMethod::DeterministicLocal;
    request.target_digest = target_digest;
    request.effect_id = Some(EffectId::from(effect_id));
    request.request_digest = current.digest_for(&request);
    current.request_digest = request.request_digest.clone();
    request
}

/// Live Attempt pins required to materialize a Trust evaluation context for
/// Core `workspace.file.replace` Approval. Callers load these from owner
/// records (session/grant/activation/lease); this builder never invents them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AttemptFileWriteEvaluationPins {
    pub(crate) workspace_id: String,
    pub(crate) workspace_owner_principal_id: String,
    pub(crate) agent_principal_id: String,
    pub(crate) agent_session_id: String,
    pub(crate) runtime_id: String,
    pub(crate) runtime_incarnation_id: String,
    pub(crate) task_id: String,
    pub(crate) attempt_id: String,
    pub(crate) invocation_id: String,
    pub(crate) capability_grant_id: String,
    pub(crate) activation_id: String,
    pub(crate) workspace_policy_digest: String,
    pub(crate) resource_scope_digest: String,
    pub(crate) capability_manifest_digest: String,
    pub(crate) activation_manifest_digest: String,
    pub(crate) input_digest: String,
    pub(crate) task_spec_revision: u64,
    pub(crate) task_spec_revision_digest: String,
    pub(crate) lease_epoch: u64,
    pub(crate) workspace_active: bool,
    pub(crate) workspace_policy_allows_operation: bool,
    pub(crate) session_active: bool,
    pub(crate) grant_active: bool,
    pub(crate) activation_active: bool,
}

/// Build a fail-closed Attempt-scoped evaluation context from live pins.
/// Refuses inactive workspace/session/grant/activation or non-sha256 digests.
pub(crate) fn stored_evaluation_context_for_attempt_file_write(
    pins: &AttemptFileWriteEvaluationPins,
) -> Result<StoredEvaluationContext, StoreError> {
    for (label, digest) in [
        ("workspace policy", pins.workspace_policy_digest.as_str()),
        ("resource scope", pins.resource_scope_digest.as_str()),
        ("capability manifest", pins.capability_manifest_digest.as_str()),
        ("activation manifest", pins.activation_manifest_digest.as_str()),
        ("input", pins.input_digest.as_str()),
        ("task spec revision", pins.task_spec_revision_digest.as_str()),
    ] {
        if !is_sha256_digest(digest) {
            return Err(StoreError::Invalid(format!(
                "Attempt file-write evaluation {label} digest is invalid"
            )));
        }
    }
    if !pins.workspace_active
        || !pins.workspace_policy_allows_operation
        || !pins.session_active
        || !pins.grant_active
        || !pins.activation_active
    {
        return Err(StoreError::Invalid(
            "Attempt file-write evaluation requires active workspace, session, grant, and activation"
                .to_owned(),
        ));
    }
    if pins.workspace_id.is_empty()
        || pins.workspace_owner_principal_id.is_empty()
        || pins.agent_principal_id.is_empty()
        || pins.agent_session_id.is_empty()
        || pins.runtime_id.is_empty()
        || pins.runtime_incarnation_id.is_empty()
        || pins.task_id.is_empty()
        || pins.attempt_id.is_empty()
        || pins.invocation_id.is_empty()
        || pins.capability_grant_id.is_empty()
        || pins.activation_id.is_empty()
    {
        return Err(StoreError::Invalid(
            "Attempt file-write evaluation pins are incomplete".to_owned(),
        ));
    }
    let scope = AuthorizationScope::AttemptExecution {
        task_id: pins.task_id.clone(),
        attempt_id: pins.attempt_id.clone(),
    };
    Ok(StoredEvaluationContext {
        workspace_id: WorkspaceId::from(pins.workspace_id.as_str()),
        workspace_owner: PrincipalRef {
            principal_id: PrincipalId::from(pins.workspace_owner_principal_id.as_str()),
            kind: PrincipalKind::User,
        },
        workspace_active: true,
        workspace_policy_digest: pins.workspace_policy_digest.clone(),
        workspace_policy_allows_operation: true,
        principal: PrincipalRef {
            principal_id: PrincipalId::from(pins.agent_principal_id.as_str()),
            kind: PrincipalKind::Agent,
        },
        agent_session_id: AgentSessionId::from(pins.agent_session_id.as_str()),
        runtime_id: RuntimeId::from(pins.runtime_id.as_str()),
        runtime_incarnation_id: RuntimeIncarnationId::from(pins.runtime_incarnation_id.as_str()),
        scope: scope.clone(),
        invocation_id: InvocationId::from(pins.invocation_id.as_str()),
        capability_grant_id: CapabilityGrantId::from(pins.capability_grant_id.as_str()),
        grant_scope: scope,
        grant_capability_ref: core_file_replace_capability_ref(),
        grant_allowed_operations: vec![OperationId::from(CORE_FILE_REPLACE_CAPABILITY_ID)],
        resource_scope_digest: pins.resource_scope_digest.clone(),
        target_within_grant_resource_scope: true,
        activation_id: ActivationId::from(pins.activation_id.as_str()),
        activation_capability_ref: core_file_replace_capability_ref(),
        activation_manifest_digest: pins.activation_manifest_digest.clone(),
        capability_ref: core_file_replace_capability_ref(),
        capability_manifest_digest: pins.capability_manifest_digest.clone(),
        operation: OperationId::from(CORE_FILE_REPLACE_CAPABILITY_ID),
        input_digest: pins.input_digest.clone(),
        request_digest: String::new(),
        target_digest: digest_bytes(b"unset-file-replace-target"),
        execution_method: ExecutionMethod::DeterministicLocal,
        effect_id: None,
        workspace_policy_revision: 1,
        coworker_revision: None,
        task_spec_revision: Some(pins.task_spec_revision),
        lease_epoch: Some(pins.lease_epoch),
        session_active: true,
        scope_active: true,
        grant_active: true,
        activation_active: true,
        effect_proposed: false,
        secret_lease_state: SecretLeaseState::NotRequired,
        secret_lease_digest: None,
        coworker_policy_requires_approval: false,
        scope_version: 1,
        coworker_revision_digest: None,
        task_spec_revision_digest: Some(pins.task_spec_revision_digest.clone()),
        approval_status: None,
        approval_action_digest: None,
    })
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE", deny_unknown_fields)]
pub(crate) enum AuthorizationScope {
    Conversation {
        conversation_id: String,
        conversation_turn_id: String,
    },
    TaskPlanning {
        task_id: String,
    },
    AttemptExecution {
        task_id: String,
        attempt_id: String,
    },
}

impl AuthorizationScope {
    pub(crate) fn conversation(conversation_id: &str, conversation_turn_id: &str) -> Self {
        Self::Conversation {
            conversation_id: conversation_id.to_owned(),
            conversation_turn_id: conversation_turn_id.to_owned(),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum ExecutionMethod {
    StructuredApi,
    StructuredBrowser,
    AccessibilityBrowser,
    ScreenComputerUse,
    DeterministicLocal,
    NativeAgentTool,
    Unknown,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum PrincipalKind {
    User,
    Service,
    Runtime,
    Agent,
    ChannelIdentity,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PrincipalRef {
    pub(crate) principal_id: PrincipalId,
    pub(crate) kind: PrincipalKind,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AuthorizationRequest {
    pub(crate) workspace_id: WorkspaceId,
    pub(crate) principal: PrincipalRef,
    pub(crate) agent_session_id: AgentSessionId,
    pub(crate) runtime_id: RuntimeId,
    pub(crate) runtime_incarnation_id: RuntimeIncarnationId,
    pub(crate) scope: AuthorizationScope,
    pub(crate) invocation_id: InvocationId,
    pub(crate) capability_grant_id: CapabilityGrantId,
    pub(crate) activation_id: ActivationId,
    pub(crate) capability_ref: CapabilityRef,
    pub(crate) operation: OperationId,
    pub(crate) input_digest: String,
    pub(crate) request_digest: String,
    pub(crate) target_digest: String,
    pub(crate) execution_method: ExecutionMethod,
    pub(crate) effect_id: Option<EffectId>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TrustPolicyVersion {
    pub(crate) policy_id: String,
    pub(crate) revision: u32,
    pub(crate) content_digest: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum DecisionKind {
    Allow,
    Deny,
    RequireApproval,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum ReasonCode {
    PrincipalMismatch,
    SessionMismatch,
    ScopeMismatch,
    GrantMismatch,
    ActivationMismatch,
    OperationMismatch,
    RuntimeMismatch,
    WorkspaceMismatch,
    InvocationMismatch,
    CapabilityMismatch,
    RequestDigestMismatch,
    TargetDigestMismatch,
    EffectMismatch,
    SessionNotActive,
    ScopeNotActive,
    GrantNotActive,
    ActivationNotActive,
    EffectRequired,
    EffectUnexpected,
    OperationNotClassified,
    ExecutionMethodUnknown,
    SecretLeaseInvalid,
    EffectRequiresAttemptScope,
    WorkspacePolicyDenied,
    ApprovalBindingMismatch,
    ApprovalDenied,
    ExecutionMethodNotAllowed,
    ApprovalRequired,
    ApprovalRequiredByPinnedPolicy,
    AllowedReadOnlyOperation,
    PolicyUnavailable,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DecisionDetails {
    pub(crate) workspace_id: WorkspaceId,
    pub(crate) request_digest: String,
    pub(crate) action_digest: String,
    pub(crate) scope_digest: String,
    pub(crate) evaluation_context_digest: String,
    pub(crate) invocation_id: InvocationId,
    pub(crate) capability_grant_id: CapabilityGrantId,
    pub(crate) activation_id: ActivationId,
    pub(crate) effect_id: Option<EffectId>,
    pub(crate) decision: DecisionKind,
    pub(crate) reason_code: ReasonCode,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct VersionedEvaluation {
    pub(crate) policy_version: TrustPolicyVersion,
    pub(crate) details: DecisionDetails,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PolicyUnavailableDenial {
    pub(crate) details: DecisionDetails,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "evaluation",
    content = "result",
    rename_all = "SCREAMING_SNAKE_CASE"
)]
pub(crate) enum PolicyEvaluation {
    Versioned(VersionedEvaluation),
    Unavailable(PolicyUnavailableDenial),
}

impl PolicyEvaluation {
    pub(crate) fn decision(&self) -> DecisionKind {
        self.details().decision
    }

    pub(crate) fn reason_code(&self) -> ReasonCode {
        self.details().reason_code
    }

    pub(crate) fn details(&self) -> &DecisionDetails {
        match self {
            Self::Versioned(decision) => &decision.details,
            Self::Unavailable(denial) => &denial.details,
        }
    }

    fn request_digest(&self) -> &str {
        &self.details().request_digest
    }

    fn action_digest(&self) -> &str {
        &self.details().action_digest
    }

    fn scope_digest(&self) -> &str {
        &self.details().scope_digest
    }

    fn evaluation_context_digest(&self) -> &str {
        &self.details().evaluation_context_digest
    }

    fn invocation_id(&self) -> &InvocationId {
        &self.details().invocation_id
    }

    fn capability_grant_id(&self) -> &CapabilityGrantId {
        &self.details().capability_grant_id
    }

    fn activation_id(&self) -> &ActivationId {
        &self.details().activation_id
    }

    fn effect_id(&self) -> Option<&EffectId> {
        self.details().effect_id.as_ref()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum OperationDisposition {
    Allow,
    RequireApproval,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct OperationRule {
    disposition: OperationDisposition,
    allowed_execution_methods: Vec<ExecutionMethod>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct PolicyBundleBody {
    policy_id: String,
    revision: u32,
    operation_rules: BTreeMap<String, OperationRule>,
}

#[derive(Clone, Debug)]
struct PolicyBundle {
    body: PolicyBundleBody,
    content_digest: String,
}

impl PolicyBundle {
    #[cfg(test)]
    fn test_bundle(policy_id: &str, disposition: OperationDisposition) -> Self {
        let mut operation_rules = BTreeMap::new();
        operation_rules.insert(
            "workspace.resource.read".to_owned(),
            OperationRule {
                disposition,
                allowed_execution_methods: vec![ExecutionMethod::StructuredApi],
            },
        );
        operation_rules.insert(
            "external.message.send".to_owned(),
            OperationRule {
                disposition: OperationDisposition::RequireApproval,
                allowed_execution_methods: vec![ExecutionMethod::StructuredApi],
            },
        );
        operation_rules.insert(
            "workspace.file.replace".to_owned(),
            OperationRule {
                disposition: OperationDisposition::RequireApproval,
                allowed_execution_methods: vec![ExecutionMethod::DeterministicLocal],
            },
        );
        Self::from_body(PolicyBundleBody {
            policy_id: policy_id.to_owned(),
            revision: 1,
            operation_rules,
        })
    }

    fn from_body(body: PolicyBundleBody) -> Self {
        let content_digest = digest_serializable(&body);
        Self {
            body,
            content_digest,
        }
    }

    fn version(&self) -> TrustPolicyVersion {
        TrustPolicyVersion {
            policy_id: self.body.policy_id.clone(),
            revision: self.body.revision,
            content_digest: self.content_digest.clone(),
        }
    }

    fn verifies(&self) -> bool {
        self.body.revision > 0
            && is_sha256_digest(&self.content_digest)
            && digest_serializable(&self.body) == self.content_digest
    }
}

/// A Core-owned, immutable rule bundle. Construction is private to this module;
/// no caller can submit or replace rules through an Operator/Gateway command.
pub(crate) struct PolicyEngine {
    bundle: Option<PolicyBundle>,
}

impl PolicyEngine {
    pub(crate) fn version(&self) -> Option<TrustPolicyVersion> {
        self.bundle.as_ref().map(|bundle| bundle.version())
    }

    pub(crate) fn core_v1() -> Self {
        let mut operation_rules = BTreeMap::new();
        // These initial classifications exercise the internal policy path only. No
        // provider dispatch is wired to this evaluator in this milestone.
        operation_rules.insert(
            "workspace.resource.read".to_owned(),
            OperationRule {
                disposition: OperationDisposition::Allow,
                allowed_execution_methods: vec![ExecutionMethod::StructuredApi],
            },
        );
        operation_rules.insert(
            "external.message.send".to_owned(),
            OperationRule {
                disposition: OperationDisposition::RequireApproval,
                allowed_execution_methods: vec![ExecutionMethod::StructuredApi],
            },
        );
        operation_rules.insert(
            "workspace.file.replace".to_owned(),
            OperationRule {
                disposition: OperationDisposition::RequireApproval,
                allowed_execution_methods: vec![ExecutionMethod::DeterministicLocal],
            },
        );
        Self {
            bundle: Some(PolicyBundle::from_body(PolicyBundleBody {
                policy_id: "litecowork.standard".to_owned(),
                revision: 1,
                operation_rules,
            })),
        }
    }

    #[cfg(test)]
    fn from_core_bundle(bundle: PolicyBundle) -> Self {
        Self {
            bundle: Some(bundle),
        }
    }

    #[cfg(test)]
    fn unavailable() -> Self {
        Self { bundle: None }
    }

    pub(crate) fn evaluate(
        &self,
        request: &AuthorizationRequest,
        current: &StoredEvaluationContext,
    ) -> PolicyEvaluation {
        let request_digest = request.request_digest.clone();
        let action_digest = digest_serializable(&ActionDigestInput::from(request));
        let scope_digest = digest_serializable(&ScopeDigestInput {
            workspace_id: request.workspace_id.clone(),
            scope: request.scope.clone(),
        });
        let evaluation_context_digest = current.context_digest();

        let bundle = self.bundle.as_ref();
        let unavailable = bundle.is_none_or(|bundle| {
            !bundle.verifies() || bundle.body.policy_id != "litecowork.standard"
        });
        let result = |decision, reason_code| DecisionDetails {
            workspace_id: request.workspace_id.clone(),
            request_digest: request_digest.clone(),
            action_digest: action_digest.clone(),
            scope_digest: scope_digest.clone(),
            evaluation_context_digest: evaluation_context_digest.clone(),
            invocation_id: request.invocation_id.clone(),
            capability_grant_id: request.capability_grant_id.clone(),
            activation_id: request.activation_id.clone(),
            effect_id: request.effect_id.clone(),
            decision,
            reason_code,
        };

        if unavailable {
            return PolicyEvaluation::Unavailable(PolicyUnavailableDenial {
                details: result(DecisionKind::Deny, ReasonCode::PolicyUnavailable),
            });
        }

        let (decision, reason_code) = match request.matches(current) {
            Ok(()) => {
                // A persisted approval is bound to this exact action by `matches`.
                // Denial and revocation must remain authoritative even when a
                // read-only operation would otherwise be allowed by the policy.
                match current.approval_status {
                    Some(
                        ApprovalStatus::Denied
                        | ApprovalStatus::Expired
                        | ApprovalStatus::Revoked
                        | ApprovalStatus::Cancelled,
                    ) => {
                        return versioned(
                            self.bundle.as_ref().expect("bundle verified above"),
                            result(DecisionKind::Deny, ReasonCode::ApprovalDenied),
                        );
                    }
                    Some(ApprovalStatus::Pending) => {
                        return versioned(
                            self.bundle.as_ref().expect("bundle verified above"),
                            result(DecisionKind::RequireApproval, ReasonCode::ApprovalRequired),
                        );
                    }
                    Some(ApprovalStatus::Approved) | None => {}
                }
                let Some(rule) = self
                    .bundle
                    .as_ref()
                    .expect("bundle verified above")
                    .body
                    .operation_rules
                    .get(request.operation.0.as_str())
                else {
                    return versioned(
                        self.bundle.as_ref().expect("bundle verified above"),
                        result(DecisionKind::Deny, ReasonCode::OperationNotClassified),
                    );
                };
                if !rule
                    .allowed_execution_methods
                    .contains(&request.execution_method)
                {
                    return versioned(
                        self.bundle.as_ref().expect("bundle verified above"),
                        result(DecisionKind::Deny, ReasonCode::ExecutionMethodNotAllowed),
                    );
                }
                if rule.disposition == OperationDisposition::RequireApproval
                    && request.effect_id.is_none()
                {
                    return versioned(
                        self.bundle.as_ref().expect("bundle verified above"),
                        result(DecisionKind::Deny, ReasonCode::EffectRequired),
                    );
                }
                if current.coworker_policy_requires_approval {
                    return versioned(
                        self.bundle.as_ref().expect("bundle verified above"),
                        result(
                            DecisionKind::RequireApproval,
                            ReasonCode::ApprovalRequiredByPinnedPolicy,
                        ),
                    );
                }
                match rule.disposition {
                    OperationDisposition::Allow => {
                        (DecisionKind::Allow, ReasonCode::AllowedReadOnlyOperation)
                    }
                    OperationDisposition::RequireApproval => {
                        (DecisionKind::RequireApproval, ReasonCode::ApprovalRequired)
                    }
                }
            }
            Err(reason) => (DecisionKind::Deny, reason),
        };

        versioned(
            self.bundle.as_ref().expect("bundle verified above"),
            result(decision, reason_code),
        )
    }
}

/// Live pins for evaluating Trust policy before connector golden-write dispatch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct GoldenWritePolicyInput {
    pub(crate) workspace_id: String,
    pub(crate) owner_principal_id: String,
    pub(crate) runtime_id: String,
    pub(crate) runtime_incarnation_id: String,
    pub(crate) connection_id: String,
    pub(crate) connection_status: String,
    pub(crate) invocation_id: String,
    pub(crate) action_digest: String,
    pub(crate) approval_status: Option<ApprovalStatus>,
    pub(crate) execution_method: ExecutionMethod,
}

/// Evaluate `PolicyEngine` for a connector golden-write mediation request.
/// Maps connector write dispatch to the classified `external.message.send`
/// operation and fails closed on inactive connections, invalid digests,
/// disallowed execution methods, or denied/revoked approvals.
pub(crate) fn evaluate_golden_write_policy(
    policy: &PolicyEngine,
    input: &GoldenWritePolicyInput,
) -> PolicyEvaluation {
    let connection_active = input.connection_status == "CONNECTED";
    let connection_id_valid = !input.connection_id.trim().is_empty();
    let capability_ref = CapabilityRef {
        capability_id: "connector.github.issue_comment".to_owned(),
        identity_kind: CapabilityIdentityKind::PackageComponent,
        source: if connection_id_valid {
            format!("connector:{}", input.connection_id)
        } else {
            String::new()
        },
        package_version: Some("1.0.0".to_owned()),
        digest: digest_bytes(format!("connector:{}", input.connection_id).as_bytes()),
        component: Some("github.issues.comment.create".to_owned()),
    };
    let scope = AuthorizationScope::AttemptExecution {
        task_id: format!("golden-write:{}", input.connection_id),
        attempt_id: input.invocation_id.clone(),
    };
    let operation = OperationId::from("external.message.send");
    let effect_id = Some(EffectId::from(
        format!("effect:{}", input.invocation_id).as_str(),
    ));
    let input_digest = digest_bytes(
        format!("{}:{}", input.connection_id, input.action_digest).as_bytes(),
    );
    let mut current = StoredEvaluationContext {
        workspace_id: WorkspaceId::from(input.workspace_id.as_str()),
        workspace_owner: PrincipalRef {
            principal_id: PrincipalId::from(input.owner_principal_id.as_str()),
            kind: PrincipalKind::User,
        },
        workspace_active: !input.workspace_id.trim().is_empty(),
        workspace_policy_digest: digest_bytes(
            format!("workspace-policy:{}", input.workspace_id).as_bytes(),
        ),
        workspace_policy_allows_operation: true,
        principal: PrincipalRef {
            principal_id: PrincipalId::from(input.owner_principal_id.as_str()),
            kind: PrincipalKind::User,
        },
        agent_session_id: AgentSessionId::from(
            format!("operator-session:{}", input.invocation_id).as_str(),
        ),
        runtime_id: RuntimeId::from(input.runtime_id.as_str()),
        runtime_incarnation_id: RuntimeIncarnationId::from(
            input.runtime_incarnation_id.as_str(),
        ),
        scope: scope.clone(),
        invocation_id: InvocationId::from(input.invocation_id.as_str()),
        capability_grant_id: CapabilityGrantId::from(
            format!("connection-grant:{}", input.connection_id).as_str(),
        ),
        grant_scope: scope,
        grant_capability_ref: capability_ref.clone(),
        grant_allowed_operations: vec![operation.clone()],
        resource_scope_digest: digest_bytes(
            format!("connection-scope:{}", input.connection_id).as_bytes(),
        ),
        target_within_grant_resource_scope: true,
        activation_id: ActivationId::from(
            format!("connection-activation:{}", input.connection_id).as_str(),
        ),
        activation_capability_ref: capability_ref.clone(),
        activation_manifest_digest: digest_bytes(b"connector-golden-write-activation-v1"),
        capability_ref,
        capability_manifest_digest: digest_bytes(b"connector-golden-write-manifest-v1"),
        operation,
        input_digest,
        request_digest: String::new(),
        target_digest: input.action_digest.clone(),
        execution_method: input.execution_method,
        effect_id,
        workspace_policy_revision: 1,
        coworker_revision: None,
        task_spec_revision: Some(1),
        lease_epoch: Some(1),
        session_active: true,
        scope_active: true,
        grant_active: connection_active,
        activation_active: connection_active,
        effect_proposed: true,
        secret_lease_state: SecretLeaseState::NotRequired,
        secret_lease_digest: None,
        coworker_policy_requires_approval: false,
        scope_version: 1,
        coworker_revision_digest: None,
        task_spec_revision_digest: Some(digest_bytes(
            format!("golden-write-spec:{}", input.connection_id).as_bytes(),
        )),
        approval_status: input.approval_status,
        approval_action_digest: None,
    };
    let mut request = current.authorization_request();
    let request_digest = current.digest_for(&request);
    request.request_digest = request_digest.clone();
    current.request_digest = request_digest;
    if input.approval_status.is_some() {
        current.approval_action_digest = approval_action_digest(&request);
    }
    policy.evaluate(&request, &current)
}

fn versioned(bundle: &PolicyBundle, details: DecisionDetails) -> PolicyEvaluation {
    PolicyEvaluation::Versioned(VersionedEvaluation {
        policy_version: bundle.version(),
        details,
    })
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct ActionDigestInput {
    capability_ref: CapabilityRef,
    operation: OperationId,
    target_digest: String,
    execution_method: ExecutionMethod,
    effect_id: Option<EffectId>,
}

/// Approval binding is deliberately distinct from the invocation digest. It
/// binds an exact Task/Attempt, requested operation, target digest and scope.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct ApprovalActionDigestInput {
    task_id: String,
    attempt_id: Option<String>,
    action: String,
    target: serde_json::Value,
    scope_digest: String,
}

fn approval_action_digest(request: &AuthorizationRequest) -> Option<String> {
    let (task_id, attempt_id) = match &request.scope {
        AuthorizationScope::TaskPlanning { task_id } => (task_id.clone(), None),
        AuthorizationScope::AttemptExecution {
            task_id,
            attempt_id,
        } => (task_id.clone(), Some(attempt_id.clone())),
        AuthorizationScope::Conversation { .. } => return None,
    };
    let target = serde_json::json!({
        "capability_ref": request.capability_ref,
        "target_digest": request.target_digest,
        "execution_method": request.execution_method,
        "effect_id": request.effect_id,
    });
    let scope_digest = digest_serializable(&ScopeDigestInput {
        workspace_id: request.workspace_id.clone(),
        scope: request.scope.clone(),
    });
    Some(digest_serializable(&ApprovalActionDigestInput {
        task_id,
        attempt_id,
        action: request.operation.0.clone(),
        target,
        scope_digest,
    }))
}

/// Trusted Core metadata needed to produce a pending Approval after policy
/// evaluation. IDs and event clock values are allocated by the caller's Core
/// command boundary; all authorization-bearing fields are derived below.
pub(crate) struct ApprovalRequestEnvelope {
    pub(crate) approval_id: String,
    pub(crate) request_id: String,
    pub(crate) event_id: String,
    pub(crate) hlc_timestamp: String,
    pub(crate) correlation_id: String,
    pub(crate) causation_id: Option<String>,
    pub(crate) requested_at: String,
}

include!("trust_parts/part01.rs");
