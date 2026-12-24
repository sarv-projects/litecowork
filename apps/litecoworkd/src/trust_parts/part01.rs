/// Persist an approval only when the canonical policy evaluator requires one.
/// This producer records an auditable request; it does not issue authority,
/// consume an Approval, create a grant/lease, or dispatch an Effect.
pub(crate) fn request_approval(
    store: &impl ApprovalStore,
    policy: &PolicyEngine,
    request: &AuthorizationRequest,
    current: &StoredEvaluationContext,
    envelope: ApprovalRequestEnvelope,
) -> Result<storage_core::CommittedApproval, StoreError> {
    let evaluation = policy.evaluate(request, current);
    if evaluation.decision() != DecisionKind::RequireApproval
        || !matches!(
            evaluation.reason_code(),
            ReasonCode::ApprovalRequired | ReasonCode::ApprovalRequiredByPinnedPolicy
        )
    {
        return Err(StoreError::Invalid(
            "Trust policy did not require a new Approval for this exact request".to_owned(),
        ));
    }
    let (task_id, attempt_id) = match &request.scope {
        AuthorizationScope::TaskPlanning { task_id } => (task_id.clone(), None),
        AuthorizationScope::AttemptExecution {
            task_id,
            attempt_id,
        } => (task_id.clone(), Some(attempt_id.clone())),
        AuthorizationScope::Conversation { .. } => {
            return Err(StoreError::Invalid(
                "Approvals require a Task or Attempt scope".to_owned(),
            ));
        }
    };
    if current.approval_status.is_some()
        || current.workspace_owner.kind != PrincipalKind::User
        || request.principal.kind != PrincipalKind::Agent
        || request.workspace_id != current.workspace_id
        || request.principal != current.principal
    {
        return Err(StoreError::Invalid(
            "Approval request actor, owner, scope, or existing decision is invalid".to_owned(),
        ));
    }
    let action_digest = approval_action_digest(request).ok_or_else(|| {
        StoreError::Invalid("Approval action cannot be bound to a Conversation".to_owned())
    })?;
    let target_ref = serde_json::json!({
        "capability_ref": request.capability_ref,
        "target_digest": request.target_digest,
        "execution_method": request.execution_method,
        "effect_id": request.effect_id,
    });
    let risk = if request.operation.0 == "workspace.resource.read" {
        "SAFE"
    } else {
        // Unknown or external operations take the stronger supported assurance.
        "SENSITIVE"
    };
    let required_assurance = if risk == "SAFE" {
        "APPROVE_SAFE"
    } else {
        "APPROVE_SENSITIVE"
    };
    let recorded_at = canonical_trust_timestamp(&envelope.requested_at)?;
    let expires_at = OffsetDateTime::parse(&recorded_at, &Rfc3339)
        .map_err(|_| StoreError::Invalid("Approval request time is invalid".to_owned()))?
        .checked_add(Duration::minutes(APPROVAL_TTL_MINUTES))
        .ok_or_else(|| StoreError::Invalid("Approval expiry is out of range".to_owned()))?
        .format(&Rfc3339)
        .map_err(|_| StoreError::Invalid("Approval expiry is invalid".to_owned()))?;
    let actor_kind = match request.principal.kind {
        PrincipalKind::Agent => "AGENT",
        _ => unreachable!("request actor kind was validated above"),
    };
    let approval = ApprovalRecord {
        approval_id: envelope.approval_id.clone(),
        task_id: task_id.clone(),
        requested_by_attempt: attempt_id,
        kind: request.operation.0.clone(),
        action_summary: format!("Approve operation {}", request.operation.0),
        target_ref,
        scope_digest: evaluation.scope_digest().to_owned(),
        action_digest,
        risk: risk.to_owned(),
        required_assurance: required_assurance.to_owned(),
        status: "PENDING".to_owned(),
        requested_at: recorded_at.clone(),
        expires_at: Some(expires_at),
        resolved_by: None,
        resolved_at: None,
        version: 1,
    };
    let event = EventDraft {
        event_id: envelope.event_id,
        workspace_id: request.workspace_id.0.clone(),
        entity_type: "approval".to_owned(),
        entity_id: approval.approval_id.clone(),
        origin_runtime_id: request.runtime_id.0.clone(),
        entity_revision: 1,
        hlc_timestamp: envelope.hlc_timestamp,
        correlation_id: envelope.correlation_id,
        causation_id: envelope.causation_id,
        schema_version: 1,
        event_type: "approval.requested.v1".to_owned(),
        payload: serde_json::json!({
            "approval_id": approval.approval_id,
            "task_id": task_id,
            "action_digest": approval.action_digest,
            "required_assurance": required_assurance,
            "from": request.principal.principal_id.0,
            "to": current.workspace_owner.principal_id.0,
        }),
        recorded_at,
    };
    store.request_approval(RequestApprovalCommit {
        workspace_id: request.workspace_id.0.clone(),
        actor: ApprovalActor {
            principal_id: request.principal.principal_id.0.clone(),
            principal_kind: actor_kind.to_owned(),
            owner_principal_id: current.workspace_owner.principal_id.0.clone(),
            assurance_level: "VIEW_ONLY".to_owned(),
        },
        request_id: envelope.request_id,
        approval,
        event,
    })
}

fn canonical_trust_timestamp(value: &str) -> Result<String, StoreError> {
    let parsed = OffsetDateTime::parse(value, &Rfc3339)
        .map_err(|_| StoreError::Invalid("Approval request time is invalid".to_owned()))?;
    parsed
        .format(&Rfc3339)
        .map_err(|_| StoreError::Invalid("Approval request time is invalid".to_owned()))
}

impl From<&AuthorizationRequest> for ActionDigestInput {
    fn from(request: &AuthorizationRequest) -> Self {
        Self {
            capability_ref: request.capability_ref.clone(),
            operation: request.operation.clone(),
            target_digest: request.target_digest.clone(),
            execution_method: request.execution_method,
            effect_id: request.effect_id.clone(),
        }
    }
}

#[derive(Serialize)]
#[serde(deny_unknown_fields)]
struct ScopeDigestInput {
    workspace_id: WorkspaceId,
    scope: AuthorizationScope,
}

/// Storage supplies this typed snapshot from the same transaction snapshot that
/// will later perform dispatch admission. It deliberately contains only IDs,
/// versions, statuses and digests; secret bytes have no representation here.
#[derive(Clone, Debug)]
pub(crate) struct StoredEvaluationContext {
    pub(crate) workspace_id: WorkspaceId,
    pub(crate) workspace_owner: PrincipalRef,
    pub(crate) workspace_active: bool,
    pub(crate) workspace_policy_digest: String,
    pub(crate) workspace_policy_allows_operation: bool,
    pub(crate) principal: PrincipalRef,
    pub(crate) agent_session_id: AgentSessionId,
    pub(crate) runtime_id: RuntimeId,
    pub(crate) runtime_incarnation_id: RuntimeIncarnationId,
    pub(crate) scope: AuthorizationScope,
    pub(crate) invocation_id: InvocationId,
    pub(crate) capability_grant_id: CapabilityGrantId,
    pub(crate) grant_scope: AuthorizationScope,
    pub(crate) grant_capability_ref: CapabilityRef,
    pub(crate) grant_allowed_operations: Vec<OperationId>,
    pub(crate) resource_scope_digest: String,
    pub(crate) target_within_grant_resource_scope: bool,
    pub(crate) activation_id: ActivationId,
    pub(crate) activation_capability_ref: CapabilityRef,
    pub(crate) activation_manifest_digest: String,
    pub(crate) capability_ref: CapabilityRef,
    pub(crate) capability_manifest_digest: String,
    pub(crate) operation: OperationId,
    pub(crate) input_digest: String,
    pub(crate) request_digest: String,
    pub(crate) target_digest: String,
    pub(crate) execution_method: ExecutionMethod,
    pub(crate) effect_id: Option<EffectId>,
    pub(crate) workspace_policy_revision: u64,
    pub(crate) coworker_revision: Option<u64>,
    pub(crate) task_spec_revision: Option<u64>,
    pub(crate) lease_epoch: Option<u64>,
    pub(crate) session_active: bool,
    pub(crate) scope_active: bool,
    pub(crate) grant_active: bool,
    pub(crate) activation_active: bool,
    pub(crate) effect_proposed: bool,
    pub(crate) secret_lease_state: SecretLeaseState,
    pub(crate) secret_lease_digest: Option<String>,
    pub(crate) coworker_policy_requires_approval: bool,
    pub(crate) scope_version: u64,
    pub(crate) coworker_revision_digest: Option<String>,
    pub(crate) task_spec_revision_digest: Option<String>,
    pub(crate) approval_status: Option<ApprovalStatus>,
    pub(crate) approval_action_digest: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum SecretLeaseState {
    NotRequired,
    Valid,
    Invalid,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum ApprovalStatus {
    Pending,
    Approved,
    Denied,
    Expired,
    Revoked,
    Cancelled,
}

impl StoredEvaluationContext {
    pub(crate) fn authorization_request(&self) -> AuthorizationRequest {
        AuthorizationRequest {
            workspace_id: self.workspace_id.clone(),
            principal: self.principal.clone(),
            agent_session_id: self.agent_session_id.clone(),
            runtime_id: self.runtime_id.clone(),
            runtime_incarnation_id: self.runtime_incarnation_id.clone(),
            scope: self.scope.clone(),
            invocation_id: self.invocation_id.clone(),
            capability_grant_id: self.capability_grant_id.clone(),
            activation_id: self.activation_id.clone(),
            capability_ref: self.capability_ref.clone(),
            operation: self.operation.clone(),
            input_digest: self.input_digest.clone(),
            request_digest: self.request_digest.clone(),
            target_digest: self.target_digest.clone(),
            execution_method: self.execution_method,
            effect_id: self.effect_id.clone(),
        }
    }

    pub(crate) fn digest_for(&self, request: &AuthorizationRequest) -> String {
        digest_serializable(&RequestDigestInput {
            invocation_id: request.invocation_id.clone(),
            scope: request.scope.clone(),
            capability_ref: request.capability_ref.clone(),
            operation: request.operation.clone(),
            input_digest: request.input_digest.clone(),
            target_digest: request.target_digest.clone(),
            execution_method: request.execution_method,
            effect_id: request.effect_id.clone(),
        })
    }

    fn scope_digest(&self) -> String {
        digest_serializable(&ScopeDigestInput {
            workspace_id: self.workspace_id.clone(),
            scope: self.scope.clone(),
        })
    }

    fn context_digest(&self) -> String {
        digest_serializable(&EvaluationContextDigestInput {
            workspace_id: self.workspace_id.clone(),
            workspace_owner: self.workspace_owner.clone(),
            workspace_active: self.workspace_active,
            workspace_policy_digest: self.workspace_policy_digest.clone(),
            workspace_policy_allows_operation: self.workspace_policy_allows_operation,
            principal: self.principal.clone(),
            agent_session_id: self.agent_session_id.clone(),
            runtime_id: self.runtime_id.clone(),
            runtime_incarnation_id: self.runtime_incarnation_id.clone(),
            scope: self.scope.clone(),
            invocation_id: self.invocation_id.clone(),
            capability_grant_id: self.capability_grant_id.clone(),
            grant_scope: self.grant_scope.clone(),
            grant_capability_ref: self.grant_capability_ref.clone(),
            grant_allowed_operations: self.grant_allowed_operations.clone(),
            resource_scope_digest: self.resource_scope_digest.clone(),
            target_within_grant_resource_scope: self.target_within_grant_resource_scope,
            activation_id: self.activation_id.clone(),
            activation_capability_ref: self.activation_capability_ref.clone(),
            activation_manifest_digest: self.activation_manifest_digest.clone(),
            capability_ref: self.capability_ref.clone(),
            capability_manifest_digest: self.capability_manifest_digest.clone(),
            operation: self.operation.clone(),
            input_digest: self.input_digest.clone(),
            request_digest: self.request_digest.clone(),
            target_digest: self.target_digest.clone(),
            execution_method: self.execution_method,
            effect_id: self.effect_id.clone(),
            workspace_policy_revision: self.workspace_policy_revision,
            coworker_revision: self.coworker_revision,
            task_spec_revision: self.task_spec_revision,
            lease_epoch: self.lease_epoch,
            session_active: self.session_active,
            scope_active: self.scope_active,
            grant_active: self.grant_active,
            activation_active: self.activation_active,
            effect_proposed: self.effect_proposed,
            secret_lease_state: self.secret_lease_state,
            secret_lease_digest: self.secret_lease_digest.clone(),
            coworker_policy_requires_approval: self.coworker_policy_requires_approval,
            scope_version: self.scope_version,
            coworker_revision_digest: self.coworker_revision_digest.clone(),
            task_spec_revision_digest: self.task_spec_revision_digest.clone(),
            approval_status: self.approval_status,
            approval_action_digest: self.approval_action_digest.clone(),
        })
    }

    #[cfg(test)]
    /// Fixture / production-waiter helper: a closed evaluation context with valid digests.
    /// Callers must still bind Attempt scope, Agent principal, and file-replace fields.
    pub(crate) fn test_valid() -> Self {
        let mut context = Self {
            workspace_id: WorkspaceId::from("workspace-1"),
            workspace_owner: PrincipalRef {
                principal_id: PrincipalId::from("principal-1"),
                kind: PrincipalKind::User,
            },
            workspace_active: true,
            workspace_policy_digest: digest_bytes(b"workspace policy"),
            workspace_policy_allows_operation: true,
            principal: PrincipalRef {
                principal_id: PrincipalId::from("principal-1"),
                kind: PrincipalKind::User,
            },
            agent_session_id: AgentSessionId::from("session-1"),
            runtime_id: RuntimeId::from("runtime-1"),
            runtime_incarnation_id: RuntimeIncarnationId::from("incarnation-1"),
            scope: AuthorizationScope::conversation("conversation-1", "turn-1"),
            invocation_id: InvocationId::from("invocation-1"),
            capability_grant_id: CapabilityGrantId::from("grant-1"),
            grant_scope: AuthorizationScope::conversation("conversation-1", "turn-1"),
            grant_capability_ref: CapabilityRef::from("capability.resource"),
            grant_allowed_operations: vec![OperationId::from("workspace.resource.read")],
            resource_scope_digest: digest_bytes(b"resource scope"),
            target_within_grant_resource_scope: true,
            activation_id: ActivationId::from("activation-1"),
            activation_capability_ref: CapabilityRef::from("capability.resource"),
            activation_manifest_digest: digest_bytes(b"activation manifest"),
            capability_ref: CapabilityRef::from("capability.resource"),
            capability_manifest_digest: digest_bytes(b"capability manifest"),
            operation: OperationId::from("workspace.resource.read"),
            input_digest: digest_bytes(b"normalized input"),
            request_digest: String::new(),
            target_digest: digest_bytes(b"target-plaintext"),
            execution_method: ExecutionMethod::StructuredApi,
            effect_id: None,
            workspace_policy_revision: 1,
            coworker_revision: Some(1),
            task_spec_revision: None,
            lease_epoch: None,
            session_active: true,
            scope_active: true,
            grant_active: true,
            activation_active: true,
            effect_proposed: false,
            secret_lease_state: SecretLeaseState::NotRequired,
            secret_lease_digest: None,
            coworker_policy_requires_approval: false,
            scope_version: 1,
            coworker_revision_digest: Some(digest_bytes(b"coworker revision")),
            task_spec_revision_digest: None,
            approval_status: None,
            approval_action_digest: None,
        };
        context.request_digest = context.digest_for(&context.authorization_request());
        context
    }
}

impl AuthorizationRequest {
    fn matches(&self, current: &StoredEvaluationContext) -> Result<(), ReasonCode> {
        if self.workspace_id != current.workspace_id {
            return Err(ReasonCode::WorkspaceMismatch);
        }
        if !current.workspace_active || !current.workspace_policy_allows_operation {
            return Err(ReasonCode::WorkspacePolicyDenied);
        }
        if !is_sha256_digest(&current.workspace_policy_digest) {
            return Err(ReasonCode::PolicyUnavailable);
        }
        if self.principal != current.principal {
            return Err(ReasonCode::PrincipalMismatch);
        }
        if self.agent_session_id != current.agent_session_id {
            return Err(ReasonCode::SessionMismatch);
        }
        if self.runtime_id != current.runtime_id
            || self.runtime_incarnation_id != current.runtime_incarnation_id
        {
            return Err(ReasonCode::RuntimeMismatch);
        }
        if self.scope != current.scope {
            return Err(ReasonCode::ScopeMismatch);
        }
        let scope_bound = match &current.scope {
            AuthorizationScope::Conversation { .. } => current.scope_version > 0,
            AuthorizationScope::TaskPlanning { .. } => current
                .task_spec_revision
                .is_some_and(|revision| revision > 0),
            AuthorizationScope::AttemptExecution { .. } => {
                current
                    .task_spec_revision
                    .is_some_and(|revision| revision > 0)
                    && current.lease_epoch.is_some_and(|epoch| epoch > 0)
            }
        };
        if !scope_bound {
            return Err(ReasonCode::ScopeNotActive);
        }
        if self.invocation_id != current.invocation_id {
            return Err(ReasonCode::InvocationMismatch);
        }
        if self.capability_grant_id != current.capability_grant_id {
            return Err(ReasonCode::GrantMismatch);
        }
        if self.activation_id != current.activation_id {
            return Err(ReasonCode::ActivationMismatch);
        }
        if self.capability_ref != current.capability_ref {
            return Err(ReasonCode::CapabilityMismatch);
        }
        if !self.capability_ref.validate() {
            return Err(ReasonCode::CapabilityMismatch);
        }
        if current.grant_scope != current.scope
            || current.grant_capability_ref != self.capability_ref
            || !current.grant_allowed_operations.contains(&self.operation)
            || !current.target_within_grant_resource_scope
            || !is_sha256_digest(&current.resource_scope_digest)
        {
            return Err(ReasonCode::GrantMismatch);
        }
        if current.activation_capability_ref != self.capability_ref
            || !is_sha256_digest(&current.activation_manifest_digest)
            || !is_sha256_digest(&current.capability_manifest_digest)
        {
            return Err(ReasonCode::ActivationMismatch);
        }
        if self.operation != current.operation {
            return Err(ReasonCode::OperationMismatch);
        }
        if self.input_digest != current.input_digest {
            return Err(ReasonCode::RequestDigestMismatch);
        }
        if self.target_digest != current.target_digest {
            return Err(ReasonCode::TargetDigestMismatch);
        }
        if self.effect_id != current.effect_id {
            return Err(ReasonCode::EffectMismatch);
        }
        if self.effect_id.is_some()
            && !matches!(&self.scope, AuthorizationScope::AttemptExecution { .. })
        {
            return Err(ReasonCode::EffectRequiresAttemptScope);
        }
        if !is_sha256_digest(&self.request_digest)
            || self.request_digest != current.request_digest
            || self.request_digest != current.digest_for(self)
        {
            return Err(ReasonCode::RequestDigestMismatch);
        }
        if !is_sha256_digest(&self.input_digest) || !is_sha256_digest(&self.target_digest) {
            return Err(ReasonCode::RequestDigestMismatch);
        }
        if !current.session_active {
            return Err(ReasonCode::SessionNotActive);
        }
        if !current.scope_active {
            return Err(ReasonCode::ScopeNotActive);
        }
        if !current.grant_active {
            return Err(ReasonCode::GrantNotActive);
        }
        if !current.activation_active {
            return Err(ReasonCode::ActivationNotActive);
        }
        if current.coworker_revision.is_some()
            && current
                .coworker_revision_digest
                .as_deref()
                .is_none_or(|digest| !is_sha256_digest(digest))
        {
            return Err(ReasonCode::ScopeNotActive);
        }
        if current.task_spec_revision.is_some()
            && current
                .task_spec_revision_digest
                .as_deref()
                .is_none_or(|digest| !is_sha256_digest(digest))
        {
            return Err(ReasonCode::ScopeNotActive);
        }
        if current.approval_status.is_some()
            && current
                .approval_action_digest
                .as_deref()
                .is_none_or(|digest| {
                    !is_sha256_digest(digest)
                        || approval_action_digest(self).as_deref() != Some(digest)
                })
        {
            return Err(ReasonCode::ApprovalBindingMismatch);
        }
        if self.effect_id.is_some() && !current.effect_proposed {
            return Err(ReasonCode::EffectRequired);
        }
        if self.effect_id.is_none() && current.effect_proposed {
            return Err(ReasonCode::EffectUnexpected);
        }
        if self.execution_method == ExecutionMethod::Unknown {
            return Err(ReasonCode::ExecutionMethodUnknown);
        }
        if current.secret_lease_state == SecretLeaseState::Invalid {
            return Err(ReasonCode::SecretLeaseInvalid);
        }
        if current.secret_lease_state == SecretLeaseState::Valid
            && current
                .secret_lease_digest
                .as_deref()
                .is_none_or(|digest| !is_sha256_digest(digest))
        {
            return Err(ReasonCode::SecretLeaseInvalid);
        }
        Ok(())
    }
}

#[derive(Serialize)]
#[serde(deny_unknown_fields)]
struct RequestDigestInput {
    invocation_id: InvocationId,
    scope: AuthorizationScope,
    capability_ref: CapabilityRef,
    operation: OperationId,
    input_digest: String,
    target_digest: String,
    execution_method: ExecutionMethod,
    effect_id: Option<EffectId>,
}

#[derive(Serialize)]
#[serde(deny_unknown_fields)]
struct EvaluationContextDigestInput {
    workspace_id: WorkspaceId,
    workspace_owner: PrincipalRef,
    workspace_active: bool,
    workspace_policy_digest: String,
    workspace_policy_allows_operation: bool,
    principal: PrincipalRef,
    agent_session_id: AgentSessionId,
    runtime_id: RuntimeId,
    runtime_incarnation_id: RuntimeIncarnationId,
    scope: AuthorizationScope,
    invocation_id: InvocationId,
    capability_grant_id: CapabilityGrantId,
    grant_scope: AuthorizationScope,
    grant_capability_ref: CapabilityRef,
    grant_allowed_operations: Vec<OperationId>,
    resource_scope_digest: String,
    target_within_grant_resource_scope: bool,
    activation_id: ActivationId,
    activation_capability_ref: CapabilityRef,
    activation_manifest_digest: String,
    capability_ref: CapabilityRef,
    capability_manifest_digest: String,
    operation: OperationId,
    input_digest: String,
    request_digest: String,
    target_digest: String,
    execution_method: ExecutionMethod,
    effect_id: Option<EffectId>,
    workspace_policy_revision: u64,
    coworker_revision: Option<u64>,
    task_spec_revision: Option<u64>,
    lease_epoch: Option<u64>,
    session_active: bool,
    scope_active: bool,
    grant_active: bool,
    activation_active: bool,
    effect_proposed: bool,
    secret_lease_state: SecretLeaseState,
    secret_lease_digest: Option<String>,
    coworker_policy_requires_approval: bool,
    scope_version: u64,
    coworker_revision_digest: Option<String>,
    task_spec_revision_digest: Option<String>,
    approval_status: Option<ApprovalStatus>,
    approval_action_digest: Option<String>,
}

fn digest_serializable(value: &impl Serialize) -> String {
    let bytes = serde_json_canonicalizer::to_vec(value)
        .expect("closed Trust digest inputs must always be canonicalizable");
    digest_bytes(&bytes)
}

fn digest_bytes(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

fn is_sha256_digest(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

include!("../trust_tests.rs");
