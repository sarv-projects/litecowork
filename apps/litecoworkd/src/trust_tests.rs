#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct CaptureApprovalStore(Mutex<Option<RequestApprovalCommit>>);

    impl ApprovalStore for CaptureApprovalStore {
        fn request_approval(
            &self,
            command: RequestApprovalCommit,
        ) -> Result<storage_core::CommittedApproval, StoreError> {
            *self.0.lock().expect("capture mutex") = Some(command);
            Err(StoreError::Busy)
        }

        fn get_approval(
            &self,
            _owner_principal_id: &str,
            _workspace_id: &str,
            _approval_id: &str,
        ) -> Result<Option<ApprovalRecord>, StoreError> {
            Ok(None)
        }

        fn list_approvals_page(
            &self,
            _owner_principal_id: &str,
            _request: storage_core::ApprovalPageRequest,
        ) -> Result<storage_core::ApprovalPage, StoreError> {
            Ok(storage_core::ApprovalPage {
                items: Vec::new(),
                next_cursor: None,
            })
        }

        fn resolve_approval(
            &self,
            _command: storage_core::ResolveApprovalCommit,
        ) -> Result<storage_core::CommittedApproval, StoreError> {
            Err(StoreError::Busy)
        }
    }

    fn fixture() -> (PolicyEngine, AuthorizationRequest, StoredEvaluationContext) {
        let engine = PolicyEngine::core_v1();
        let context = StoredEvaluationContext::test_valid();
        let request = context.authorization_request();
        (engine, request, context)
    }

    fn task_attempt_fixture() -> (PolicyEngine, AuthorizationRequest, StoredEvaluationContext) {
        let engine = PolicyEngine::core_v1();
        let mut context = StoredEvaluationContext::test_valid();
        context.scope = AuthorizationScope::AttemptExecution {
            task_id: "task-1".into(),
            attempt_id: "attempt-1".into(),
        };
        context.grant_scope = context.scope.clone();
        context.task_spec_revision = Some(1);
        context.task_spec_revision_digest = Some(digest_bytes(b"task spec revision"));
        context.lease_epoch = Some(1);
        context.effect_id = Some(EffectId::from("effect-1"));
        context.effect_proposed = true;
        context.operation = OperationId::from("external.message.send");
        context
            .grant_allowed_operations
            .push(context.operation.clone());
        let mut request = context.authorization_request();
        request.request_digest = context.digest_for(&request);
        context.request_digest = request.request_digest.clone();
        (engine, request, context)
    }

    fn approval_envelope() -> ApprovalRequestEnvelope {
        ApprovalRequestEnvelope {
            approval_id: "approval-1".to_owned(),
            request_id: "approval-request-1".to_owned(),
            event_id: "approval-event-1".to_owned(),
            hlc_timestamp: "2026-10-17T10:00:00Z".to_owned(),
            correlation_id: "invocation-1".to_owned(),
            causation_id: Some("invocation-1".to_owned()),
            requested_at: "2026-10-17T10:00:00Z".to_owned(),
        }
    }

    #[test]
    fn request_approval_persists_exact_task_attempt_action_and_expiry() {
        let (policy, request, mut current) = task_attempt_fixture();
        current.principal.kind = PrincipalKind::Agent;
        current.principal.principal_id = PrincipalId::from("agent-1");
        let mut request = request;
        request.principal = current.principal.clone();
        request.request_digest = current.digest_for(&request);
        current.request_digest = request.request_digest.clone();
        let store = CaptureApprovalStore::default();

        assert!(matches!(
            request_approval(&store, &policy, &request, &current, approval_envelope()),
            Err(StoreError::Busy)
        ));
        let commit = store.0.lock().expect("capture mutex").take().unwrap();
        assert_eq!(commit.approval.task_id, "task-1");
        assert_eq!(
            commit.approval.requested_by_attempt.as_deref(),
            Some("attempt-1")
        );
        assert_eq!(commit.approval.kind, "external.message.send");
        assert_eq!(commit.approval.risk, "SENSITIVE");
        assert_eq!(commit.approval.required_assurance, "APPROVE_SENSITIVE");
        assert_eq!(commit.approval.status, "PENDING");
        assert_eq!(commit.approval.version, 1);
        assert_eq!(
            commit.approval.action_digest,
            approval_action_digest(&request).unwrap()
        );
        assert_eq!(
            commit.approval.scope_digest,
            policy.evaluate(&request, &current).scope_digest()
        );
        assert_eq!(
            commit.approval.target_ref,
            serde_json::json!({
                "capability_ref": request.capability_ref,
                "target_digest": request.target_digest,
                "execution_method": request.execution_method,
                "effect_id": request.effect_id,
            })
        );
        assert_eq!(
            commit.approval.target_ref["capability_ref"],
            serde_json::to_value(&request.capability_ref).unwrap()
        );
        assert_eq!(
            commit.approval.target_ref["capability_ref"]["identity_kind"],
            "PACKAGE_COMPONENT"
        );
        assert!(commit.approval.target_ref["capability_ref"]["package_version"].is_string());
        assert_eq!(commit.actor.principal_id, "agent-1");
        assert_eq!(commit.actor.owner_principal_id, "principal-1");
        assert_eq!(commit.event.event_type, "approval.requested.v1");
        assert_eq!(commit.event.payload["from"], "agent-1");
        assert_eq!(commit.event.payload["to"], "principal-1");
        assert_eq!(commit.approval.requested_at, "2026-10-17T10:00:00Z");
        assert_eq!(
            commit.approval.expires_at.as_deref(),
            Some("2026-10-17T10:15:00Z")
        );
    }

    #[test]
    fn capability_ref_requires_complete_canonical_identity_and_lowercase_digest() {
        let mut ref_value = CapabilityRef::from("capability-1");
        assert!(ref_value.validate());
        ref_value.package_version = None;
        assert!(!ref_value.validate());

        let mut skill = CapabilityRef::from("skill-1");
        skill.identity_kind = CapabilityIdentityKind::McpSkill;
        skill.package_version = None;
        skill.component = Some("https://mcp.example.test/skills/exact/SKILL.md".into());
        assert!(skill.validate());
        skill.package_version = Some("1.0.0".into());
        assert!(!skill.validate());

        let mut malformed_digest = CapabilityRef::from("capability-1");
        malformed_digest.digest = format!("sha256:{}", "A".repeat(64));
        assert!(!malformed_digest.validate());
    }

    #[test]
    fn request_approval_refuses_policy_denial_without_storage_write() {
        let (policy, request, mut current) = task_attempt_fixture();
        current.scope_active = false;
        let store = CaptureApprovalStore::default();

        assert!(matches!(
            request_approval(&store, &policy, &request, &current, approval_envelope()),
            Err(StoreError::Invalid(_))
        ));
        assert!(store.0.lock().expect("capture mutex").is_none());
    }

    fn deny_for_context_mismatch(
        mutate: impl FnOnce(&mut StoredEvaluationContext),
        expected: ReasonCode,
    ) {
        let (engine, request, mut context) = fixture();
        mutate(&mut context);
        let result = engine.evaluate(&request, &context);
        assert_eq!(result.decision(), DecisionKind::Deny);
        assert_eq!(result.reason_code(), expected);
    }

    #[test]
    fn mismatched_authenticated_principal_is_denied() {
        deny_for_context_mismatch(
            |context| context.principal.principal_id = PrincipalId::from("principal-other"),
            ReasonCode::PrincipalMismatch,
        );
    }

    #[test]
    fn mismatched_agent_session_is_denied() {
        deny_for_context_mismatch(
            |context| context.agent_session_id = AgentSessionId::from("session-other"),
            ReasonCode::SessionMismatch,
        );
    }

    #[test]
    fn mismatched_scope_is_denied() {
        deny_for_context_mismatch(
            |context| {
                context.scope = AuthorizationScope::conversation("conversation-other", "turn-1")
            },
            ReasonCode::ScopeMismatch,
        );
    }

    #[test]
    fn mismatched_grant_is_denied() {
        deny_for_context_mismatch(
            |context| context.capability_grant_id = CapabilityGrantId::from("grant-other"),
            ReasonCode::GrantMismatch,
        );
    }

    #[test]
    fn mismatched_activation_is_denied() {
        deny_for_context_mismatch(
            |context| context.activation_id = ActivationId::from("activation-other"),
            ReasonCode::ActivationMismatch,
        );
    }

    #[test]
    fn mismatched_operation_is_denied() {
        deny_for_context_mismatch(
            |context| context.operation = OperationId::from("workspace.resource.delete"),
            ReasonCode::OperationMismatch,
        );
    }

    #[test]
    fn unknown_core_policy_bundle_fails_closed_without_versioned_decision() {
        let context = StoredEvaluationContext::test_valid();
        let request = context.authorization_request();
        let engine = PolicyEngine::from_core_bundle(PolicyBundle::test_bundle(
            "unrecognized-core-policy",
            OperationDisposition::Allow,
        ));

        let result = engine.evaluate(&request, &context);
        assert_eq!(result.decision(), DecisionKind::Deny);
        assert_eq!(result.reason_code(), ReasonCode::PolicyUnavailable);
        assert!(matches!(result, PolicyEvaluation::Unavailable(_)));
    }

    #[test]
    fn missing_policy_fails_closed_without_versioned_decision() {
        let context = StoredEvaluationContext::test_valid();
        let request = context.authorization_request();
        let result = PolicyEngine::unavailable().evaluate(&request, &context);
        assert_eq!(result.decision(), DecisionKind::Deny);
        assert_eq!(result.reason_code(), ReasonCode::PolicyUnavailable);
        assert!(matches!(result, PolicyEvaluation::Unavailable(_)));
    }

    #[test]
    fn corrupt_policy_digest_fails_closed_without_versioned_decision() {
        let context = StoredEvaluationContext::test_valid();
        let request = context.authorization_request();
        let mut bundle =
            PolicyBundle::test_bundle("litecowork.standard", OperationDisposition::Allow);
        bundle.content_digest = digest_bytes(b"different rules");
        let result = PolicyEngine::from_core_bundle(bundle).evaluate(&request, &context);
        assert_eq!(result.decision(), DecisionKind::Deny);
        assert_eq!(result.reason_code(), ReasonCode::PolicyUnavailable);
        assert!(matches!(result, PolicyEvaluation::Unavailable(_)));
    }

    #[test]
    fn unknown_operation_under_a_valid_bundle_is_exact_action_deny() {
        let (engine, mut request, mut context) = fixture();
        request.operation = OperationId::from("unknown.provider.operation");
        context.operation = request.operation.clone();
        context
            .grant_allowed_operations
            .push(request.operation.clone());
        request.request_digest = context.digest_for(&request);
        context.request_digest = request.request_digest.clone();

        let result = engine.evaluate(&request, &context);
        assert!(matches!(result, PolicyEvaluation::Versioned(_)));
        assert_eq!(result.decision(), DecisionKind::Deny);
        assert_eq!(result.reason_code(), ReasonCode::OperationNotClassified);
        assert!(is_sha256_digest(result.action_digest()));
    }

    #[test]
    fn allow_binds_exact_action_scope_request_and_storage_context_digests() {
        let (engine, request, context) = fixture();
        let result = engine.evaluate(&request, &context);

        assert_eq!(result.decision(), DecisionKind::Allow);
        assert_eq!(result.reason_code(), ReasonCode::AllowedReadOnlyOperation);
        assert_eq!(result.request_digest(), request.request_digest);
        assert_eq!(result.scope_digest(), context.scope_digest());
        assert_eq!(result.evaluation_context_digest(), context.context_digest());
        assert_eq!(
            result.action_digest(),
            digest_serializable(&ActionDigestInput::from(&request))
        );
        assert_eq!(result.invocation_id(), &request.invocation_id);
        assert_eq!(result.capability_grant_id(), &request.capability_grant_id);
        assert_eq!(result.activation_id(), &request.activation_id);
        let PolicyEvaluation::Versioned(versioned) = &result else {
            panic!("available Core policy must produce a versioned evaluation");
        };
        assert_eq!(versioned.policy_version.policy_id, "litecowork.standard");
        assert_eq!(versioned.policy_version.revision, 1);
        assert_eq!(
            versioned.policy_version.content_digest,
            digest_serializable(&engine.bundle.as_ref().unwrap().body)
        );
    }

    #[test]
    fn grant_context_is_part_of_the_explicit_evaluation_context_digest() {
        let (engine, request, context) = fixture();
        let initial_digest = context.context_digest();
        let initial = engine.evaluate(&request, &context);

        let mut revoked_context = context.clone();
        revoked_context.grant_active = false;
        let changed_digest = revoked_context.context_digest();
        let revoked = engine.evaluate(&request, &revoked_context);

        assert_ne!(initial_digest, changed_digest);
        assert_eq!(initial.evaluation_context_digest(), initial_digest);
        assert_eq!(revoked.evaluation_context_digest(), changed_digest);
        assert_eq!(revoked.decision(), DecisionKind::Deny);
        assert_eq!(revoked.reason_code(), ReasonCode::GrantNotActive);
    }

    #[test]
    fn consequential_operation_requires_approval_and_never_becomes_allow() {
        // A proposed Effect is only admissible inside an admitted Attempt scope:
        // Conversation- and planning-scoped grants are read-only, so a request that
        // attaches an Effect outside `ATTEMPT_EXECUTION` is denied earlier with
        // `EffectRequiresAttemptScope` (see
        // `conversation_scope_cannot_attach_an_effect`). Evaluating the policy
        // disposition therefore has to happen in the scope where the Effect is
        // legal, otherwise the scope gate answers before the disposition does.
        let (engine, request, context) = task_attempt_fixture();

        let result = engine.evaluate(&request, &context);
        assert_ne!(
            result.decision(),
            DecisionKind::Allow,
            "a consequential operation must never become an allow"
        );
        assert_eq!(result.decision(), DecisionKind::RequireApproval);
        assert_eq!(result.reason_code(), ReasonCode::ApprovalRequired);
        assert_eq!(result.effect_id(), request.effect_id.as_ref());
    }

    #[test]
    fn consequential_operation_without_a_proposed_effect_is_denied() {
        let (engine, mut request, mut context) = fixture();
        request.operation = OperationId::from("external.message.send");
        context.operation = request.operation.clone();
        context
            .grant_allowed_operations
            .push(request.operation.clone());
        request.request_digest = context.digest_for(&request);
        context.request_digest = request.request_digest.clone();

        let result = engine.evaluate(&request, &context);
        assert_eq!(result.decision(), DecisionKind::Deny);
        assert_eq!(result.reason_code(), ReasonCode::EffectRequired);
    }

    #[test]
    fn task_planning_scope_denies_consequential_operations_before_approval() {
        let (engine, mut request, mut context) = task_attempt_fixture();
        request.scope = AuthorizationScope::TaskPlanning {
            task_id: "task-1".into(),
        };
        request.operation = OperationId::from("external.message.send");
        request.effect_id = Some(EffectId::from("effect-planning-send"));
        context.scope = request.scope.clone();
        context.grant_scope = request.scope.clone();
        context.operation = request.operation.clone();
        context
            .grant_allowed_operations
            .push(request.operation.clone());
        context.effect_id = request.effect_id.clone();
        context.effect_proposed = true;
        context.request_digest = context.digest_for(&request);
        request.request_digest = context.request_digest.clone();

        let decision = engine.evaluate(&request, &context);
        assert_eq!(decision.decision(), DecisionKind::Deny);
        assert_eq!(
            decision.reason_code(),
            ReasonCode::EffectRequiresAttemptScope
        );
    }

    #[test]
    fn conversation_scope_cannot_attach_an_effect() {
        let (engine, mut request, mut context) = fixture();
        request.operation = OperationId::from("external.message.send");
        request.effect_id = Some(EffectId::from("effect-conversation-send"));
        context.operation = request.operation.clone();
        context
            .grant_allowed_operations
            .push(request.operation.clone());
        context.effect_id = request.effect_id.clone();
        context.effect_proposed = true;
        request.request_digest = context.digest_for(&request);
        context.request_digest = request.request_digest.clone();

        let decision = engine.evaluate(&request, &context);
        assert_eq!(decision.decision(), DecisionKind::Deny);
        assert_eq!(
            decision.reason_code(),
            ReasonCode::EffectRequiresAttemptScope
        );
    }

    #[test]
    fn denied_approval_for_the_exact_action_is_not_treated_as_a_read_allow() {
        let (engine, request, mut context) = task_attempt_fixture();
        context.approval_status = Some(ApprovalStatus::Denied);
        context.approval_action_digest = approval_action_digest(&request);

        let result = engine.evaluate(&request, &context);
        assert_eq!(result.decision(), DecisionKind::Deny);
        assert_eq!(result.reason_code(), ReasonCode::ApprovalDenied);
    }

    #[test]
    fn expired_or_revoked_approval_for_the_exact_action_is_denied() {
        let (engine, request, context) = task_attempt_fixture();
        let approval_action_digest = approval_action_digest(&request);

        for status in [ApprovalStatus::Expired, ApprovalStatus::Revoked] {
            let mut context = context.clone();
            context.approval_status = Some(status);
            context.approval_action_digest = approval_action_digest.clone();

            let result = engine.evaluate(&request, &context);
            assert_eq!(result.decision(), DecisionKind::Deny);
            assert_eq!(result.reason_code(), ReasonCode::ApprovalDenied);
        }
    }

    #[test]
    fn pending_approval_for_the_exact_action_does_not_become_a_read_allow() {
        let (engine, request, mut context) = task_attempt_fixture();
        context.approval_status = Some(ApprovalStatus::Pending);
        context.approval_action_digest = approval_action_digest(&request);

        let result = engine.evaluate(&request, &context);
        assert_eq!(result.decision(), DecisionKind::RequireApproval);
        assert_eq!(result.reason_code(), ReasonCode::ApprovalRequired);
    }

    #[test]
    fn cancelled_approval_for_the_exact_action_is_denied() {
        let (engine, request, mut context) = task_attempt_fixture();
        context.approval_status = Some(
            serde_json::from_value::<ApprovalStatus>(serde_json::json!("CANCELLED"))
                .expect("stored CANCELLED approval state must be representable"),
        );
        context.approval_action_digest = approval_action_digest(&request);

        let result = engine.evaluate(&request, &context);
        assert_eq!(result.decision(), DecisionKind::Deny);
        assert_eq!(result.reason_code(), ReasonCode::ApprovalDenied);
    }

    #[test]
    fn task_attempt_approval_binds_exact_action_target_and_scope() {
        let (engine, request, mut context) = task_attempt_fixture();
        context.approval_status = Some(ApprovalStatus::Approved);
        let expected =
            approval_action_digest(&request).expect("Task Attempt has an approval binding");
        context.approval_action_digest = Some(expected.clone());
        let accepted = engine.evaluate(&request, &context);
        assert_eq!(accepted.decision(), DecisionKind::RequireApproval);
        assert_ne!(accepted.reason_code(), ReasonCode::ApprovalBindingMismatch);

        let mut changed_action = request.clone();
        changed_action.operation = OperationId::from("external.message.delete");
        context.operation = changed_action.operation.clone();
        context
            .grant_allowed_operations
            .push(changed_action.operation.clone());
        changed_action.request_digest = context.digest_for(&changed_action);
        context.request_digest = changed_action.request_digest.clone();
        let rejected = engine.evaluate(&changed_action, &context);
        assert_eq!(rejected.reason_code(), ReasonCode::ApprovalBindingMismatch);

        let (engine, request, mut context) = task_attempt_fixture();
        context.approval_status = Some(ApprovalStatus::Approved);
        context.approval_action_digest = approval_action_digest(&request);
        let mut changed_target = request.clone();
        changed_target.target_digest = digest_bytes(b"different target revision");
        context.target_digest = changed_target.target_digest.clone();
        changed_target.request_digest = context.digest_for(&changed_target);
        context.request_digest = changed_target.request_digest.clone();
        assert_eq!(
            engine.evaluate(&changed_target, &context).reason_code(),
            ReasonCode::ApprovalBindingMismatch
        );

        let (engine, request, mut context) = task_attempt_fixture();
        context.approval_status = Some(ApprovalStatus::Approved);
        context.approval_action_digest = approval_action_digest(&request);
        let mut changed_scope = request.clone();
        changed_scope.scope = AuthorizationScope::AttemptExecution {
            task_id: "task-2".into(),
            attempt_id: "attempt-2".into(),
        };
        context.scope = changed_scope.scope.clone();
        context.grant_scope = context.scope.clone();
        changed_scope.request_digest = context.digest_for(&changed_scope);
        context.request_digest = changed_scope.request_digest.clone();
        assert_eq!(
            engine.evaluate(&changed_scope, &context).reason_code(),
            ReasonCode::ApprovalBindingMismatch
        );
    }

    #[test]
    fn decision_value_contains_digests_and_never_input_or_secret_bytes() {
        let (engine, request, context) = fixture();
        let result = engine.evaluate(&request, &context);
        let encoded = serde_json::to_string(&result).expect("decision value serializes");

        assert!(encoded.contains("sha256:"));
        assert!(!encoded.contains("secret bytes"));
        assert!(!encoded.contains("Bearer"));
        assert!(!encoded.contains("token-value"));
        assert!(!encoded.contains("target-plaintext"));
        assert!(!encoded.contains("input-plaintext"));
    }

    #[test]
    fn unknown_execution_method_is_denied() {
        let (engine, mut request, mut context) = fixture();
        request.execution_method = ExecutionMethod::Unknown;
        context.execution_method = ExecutionMethod::Unknown;
        request.request_digest = context.digest_for(&request);
        context.request_digest = request.request_digest.clone();
        let result = engine.evaluate(&request, &context);
        assert_eq!(result.decision(), DecisionKind::Deny);
        assert_eq!(result.reason_code(), ReasonCode::ExecutionMethodUnknown);
    }

    #[test]
    fn operation_incompatible_execution_method_is_denied() {
        let (engine, mut request, mut context) = fixture();
        request.execution_method = ExecutionMethod::NativeAgentTool;
        context.execution_method = ExecutionMethod::NativeAgentTool;
        request.request_digest = context.digest_for(&request);
        context.request_digest = request.request_digest.clone();
        let result = engine.evaluate(&request, &context);
        assert_eq!(result.decision(), DecisionKind::Deny);
        assert_eq!(result.reason_code(), ReasonCode::ExecutionMethodNotAllowed);
    }

    #[test]
    fn pinned_approval_does_not_mask_unknown_operation_or_method() {
        let (engine, mut request, mut context) = fixture();
        context.coworker_policy_requires_approval = true;
        request.operation = OperationId::from("unknown.operation");
        context.operation = request.operation.clone();
        context
            .grant_allowed_operations
            .push(request.operation.clone());
        request.request_digest = context.digest_for(&request);
        context.request_digest = request.request_digest.clone();

        let unknown_operation = engine.evaluate(&request, &context);
        assert_eq!(unknown_operation.decision(), DecisionKind::Deny);
        assert_eq!(
            unknown_operation.reason_code(),
            ReasonCode::OperationNotClassified
        );

        request.operation = OperationId::from("workspace.resource.read");
        context.operation = request.operation.clone();
        request.execution_method = ExecutionMethod::NativeAgentTool;
        context.execution_method = request.execution_method;
        request.request_digest = context.digest_for(&request);
        context.request_digest = request.request_digest.clone();

        let incompatible_method = engine.evaluate(&request, &context);
        assert_eq!(incompatible_method.decision(), DecisionKind::Deny);
        assert_eq!(
            incompatible_method.reason_code(),
            ReasonCode::ExecutionMethodNotAllowed
        );
    }

    #[test]
    fn request_input_digest_must_match_the_stored_invocation() {
        let (engine, mut request, context) = fixture();
        request.input_digest = digest_bytes(b"different normalized input");
        request.request_digest = context.digest_for(&request);

        let result = engine.evaluate(&request, &context);
        assert_eq!(result.decision(), DecisionKind::Deny);
        assert_eq!(result.reason_code(), ReasonCode::RequestDigestMismatch);
    }

    #[test]
    fn malformed_request_digest_is_denied_before_policy_allow() {
        let (engine, mut request, context) = fixture();
        request.request_digest = "sha256:deadbeef".to_owned();
        let result = engine.evaluate(&request, &context);
        assert_eq!(result.decision(), DecisionKind::Deny);
        assert_eq!(result.reason_code(), ReasonCode::RequestDigestMismatch);
    }

    fn sample_attempt_file_write_pins() -> AttemptFileWriteEvaluationPins {
        AttemptFileWriteEvaluationPins {
            workspace_id: "workspace-1".to_owned(),
            workspace_owner_principal_id: "owner-1".to_owned(),
            agent_principal_id: "agent-1".to_owned(),
            agent_session_id: "session-1".to_owned(),
            runtime_id: "runtime-1".to_owned(),
            runtime_incarnation_id: "incarnation-1".to_owned(),
            task_id: "task-1".to_owned(),
            attempt_id: "attempt-1".to_owned(),
            invocation_id: "invocation-1".to_owned(),
            capability_grant_id: "grant-1".to_owned(),
            activation_id: "activation-1".to_owned(),
            workspace_policy_digest: digest_bytes(b"workspace policy"),
            resource_scope_digest: digest_bytes(b"resource scope"),
            capability_manifest_digest: digest_bytes(b"capability manifest"),
            activation_manifest_digest: digest_bytes(b"activation manifest"),
            input_digest: digest_bytes(b"normalized input"),
            task_spec_revision: 1,
            task_spec_revision_digest: digest_bytes(b"task spec revision"),
            lease_epoch: 1,
            workspace_active: true,
            workspace_policy_allows_operation: true,
            session_active: true,
            grant_active: true,
            activation_active: true,
        }
    }

    #[test]
    fn stored_evaluation_context_for_attempt_file_write_refuses_inactive_pins() {
        let mut pins = sample_attempt_file_write_pins();
        pins.session_active = false;
        assert!(matches!(
            stored_evaluation_context_for_attempt_file_write(&pins),
            Err(StoreError::Invalid(_))
        ));
        pins.session_active = true;
        pins.workspace_policy_digest = "not-a-digest".to_owned();
        assert!(matches!(
            stored_evaluation_context_for_attempt_file_write(&pins),
            Err(StoreError::Invalid(_))
        ));
    }

    #[test]
    fn stored_evaluation_context_for_attempt_file_write_binds_for_request_approval() {
        let pins = sample_attempt_file_write_pins();
        let mut current =
            stored_evaluation_context_for_attempt_file_write(&pins).expect("pins");
        let target = serde_json::json!({
            "kind": "FILE_REPLACEMENT",
            "workspace_root_id": "root-1",
            "target_relative_path": "answer.txt",
            "base_revision_digest": format!("sha256:{}", "a".repeat(64)),
            "content": {
                "workspace_id": "workspace-1",
                "resource_id": "resource-1",
                "revision_id": "revision-1"
            },
            "content_digest": format!("sha256:{}", "b".repeat(64)),
            "content_bytes": 12,
            "plan_action_digest": format!("sha256:{}", "c".repeat(64)),
        });
        let request = bind_core_file_replace_authorization(&mut current, &target, "effect-1");
        let policy = PolicyEngine::core_v1();
        let store = CaptureApprovalStore::default();
        assert!(matches!(
            request_approval(
                &store,
                &policy,
                &request,
                &current,
                ApprovalRequestEnvelope {
                    approval_id: "approval-1".to_owned(),
                    request_id: "approval-request-1".to_owned(),
                    event_id: "approval-event-1".to_owned(),
                    hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                    correlation_id: "corr-1".to_owned(),
                    causation_id: Some("corr-1".to_owned()),
                    requested_at: "2026-11-29T00:00:00Z".to_owned(),
                },
            ),
            Err(StoreError::Busy)
        ));
        let commit = store.0.lock().expect("capture mutex").take().unwrap();
        assert_eq!(commit.approval.status, "PENDING");
        assert_eq!(
            commit.approval.requested_by_attempt.as_deref(),
            Some("attempt-1")
        );
        assert_eq!(commit.approval.kind, CORE_FILE_REPLACE_CAPABILITY_ID);
    }

    #[test]
    fn core_file_replacement_is_a_deterministic_local_action_requiring_exact_approval() {
        let (engine, mut request, mut context) = task_attempt_fixture();
        let operation = OperationId::from(CORE_FILE_REPLACE_CAPABILITY_ID);
        let capability = core_file_replace_capability_ref();
        assert!(capability.validate());

        context.grant_capability_ref = capability.clone();
        context.activation_capability_ref = capability.clone();
        context.capability_ref = capability.clone();
        context.operation = operation.clone();
        context.grant_allowed_operations = vec![operation.clone()];
        context.execution_method = ExecutionMethod::DeterministicLocal;
        request.capability_ref = capability;
        request.operation = operation;
        request.execution_method = ExecutionMethod::DeterministicLocal;
        request.request_digest = context.digest_for(&request);
        context.request_digest = request.request_digest.clone();

        let evaluation = engine.evaluate(&request, &context);
        assert_eq!(evaluation.decision(), DecisionKind::RequireApproval);
        assert_eq!(evaluation.reason_code(), ReasonCode::ApprovalRequired);
        assert_eq!(
            evaluation.details().action_digest,
            digest_serializable(&ActionDigestInput::from(&request))
        );
    }

    #[test]
    fn request_approval_for_core_file_replace_binds_closed_target_digest() {
        let (policy, mut request, mut current) = task_attempt_fixture();
        current.principal.kind = PrincipalKind::Agent;
        current.principal.principal_id = PrincipalId::from("agent-1");
        let capability = core_file_replace_capability_ref();
        let operation = OperationId::from(CORE_FILE_REPLACE_CAPABILITY_ID);
        let target = serde_json::json!({
            "kind": "FILE_REPLACEMENT",
            "workspace_root_id": "root-1",
            "target_relative_path": "src/main.rs",
            "base_revision_digest": format!("sha256:{}", "a".repeat(64)),
            "content": {
                "workspace_id": "workspace-1",
                "resource_id": "resource-1",
                "revision_id": "revision-1"
            },
            "content_digest": format!("sha256:{}", "b".repeat(64)),
            "content_bytes": 12,
            "plan_action_digest": format!("sha256:{}", "c".repeat(64)),
        });
        let target_digest = file_replacement_target_digest(&target);
        current.grant_capability_ref = capability.clone();
        current.activation_capability_ref = capability.clone();
        current.capability_ref = capability.clone();
        current.operation = operation.clone();
        current.grant_allowed_operations = vec![operation.clone()];
        current.execution_method = ExecutionMethod::DeterministicLocal;
        current.target_digest = target_digest.clone();
        current.effect_id = Some(EffectId::from("effect-1"));
        request.principal = current.principal.clone();
        request.capability_ref = capability;
        request.operation = operation;
        request.execution_method = ExecutionMethod::DeterministicLocal;
        request.target_digest = target_digest.clone();
        request.effect_id = Some(EffectId::from("effect-1"));
        request.request_digest = current.digest_for(&request);
        current.request_digest = request.request_digest.clone();

        let store = CaptureApprovalStore::default();
        assert!(matches!(
            request_approval(&store, &policy, &request, &current, approval_envelope()),
            Err(StoreError::Busy)
        ));
        let commit = store.0.lock().expect("capture mutex").take().unwrap();
        assert_eq!(commit.approval.kind, CORE_FILE_REPLACE_CAPABILITY_ID);
        assert_eq!(
            commit.approval.requested_by_attempt.as_deref(),
            Some("attempt-1")
        );
        assert_eq!(commit.approval.target_ref["target_digest"], target_digest);
        assert_eq!(
            commit.approval.target_ref["execution_method"],
            "DETERMINISTIC_LOCAL"
        );
        assert_eq!(commit.approval.target_ref["effect_id"], "effect-1");
        assert_eq!(
            commit.approval.target_ref["capability_ref"]["identity_kind"],
            "CORE_BUILTIN"
        );
        assert_eq!(
            commit.approval.action_digest,
            approval_action_digest(&request).unwrap()
        );
    }

    #[test]
    fn trust_requested_file_replace_approval_binds_for_runtime_require_approved() {
        use crate::task_attempt_service::{
            file_write_attempt_scope_digest, require_approved_file_write_approval,
        };
        use time::OffsetDateTime;
        use time::format_description::well_known::Rfc3339;

        let (policy, mut request, mut current) = task_attempt_fixture();
        current.principal.kind = PrincipalKind::Agent;
        current.principal.principal_id = PrincipalId::from("agent-1");
        let capability = core_file_replace_capability_ref();
        let operation = OperationId::from(CORE_FILE_REPLACE_CAPABILITY_ID);
        let target = serde_json::json!({
            "kind": "FILE_REPLACEMENT",
            "workspace_root_id": "root-1",
            "target_relative_path": "answer.txt",
            "base_revision_digest": format!("sha256:{}", "a".repeat(64)),
            "content": {
                "workspace_id": "workspace-1",
                "resource_id": "resource-1",
                "revision_id": "revision-1"
            },
            "content_digest": format!("sha256:{}", "b".repeat(64)),
            "content_bytes": 12,
            "plan_action_digest": format!("sha256:{}", "c".repeat(64)),
        });
        let target_digest = file_replacement_target_digest(&target);
        current.grant_capability_ref = capability.clone();
        current.activation_capability_ref = capability.clone();
        current.capability_ref = capability.clone();
        current.operation = operation.clone();
        current.grant_allowed_operations = vec![operation.clone()];
        current.execution_method = ExecutionMethod::DeterministicLocal;
        current.target_digest = target_digest.clone();
        current.effect_id = Some(EffectId::from("effect-1"));
        request.principal = current.principal.clone();
        request.capability_ref = capability;
        request.operation = operation;
        request.execution_method = ExecutionMethod::DeterministicLocal;
        request.target_digest = target_digest;
        request.effect_id = Some(EffectId::from("effect-1"));
        request.request_digest = current.digest_for(&request);
        current.request_digest = request.request_digest.clone();

        let store = CaptureApprovalStore::default();
        // Envelope clock must be within Approval TTL of the Runtime require_approved `now`.
        let envelope = ApprovalRequestEnvelope {
            approval_id: "approval-1".to_owned(),
            request_id: "approval-request-1".to_owned(),
            event_id: "approval-event-1".to_owned(),
            hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
            correlation_id: "corr-1".to_owned(),
            causation_id: Some("corr-1".to_owned()),
            requested_at: "2026-11-29T00:00:00Z".to_owned(),
        };
        assert!(matches!(
            request_approval(&store, &policy, &request, &current, envelope),
            Err(StoreError::Busy)
        ));
        let mut approval = store
            .0
            .lock()
            .expect("capture mutex")
            .take()
            .unwrap()
            .approval;
        approval.status = "APPROVED".to_owned();
        approval.resolved_at = Some("2026-11-29T00:01:00Z".to_owned());
        let scope_digest =
            file_write_attempt_scope_digest("workspace-1", "task-1", "attempt-1").expect("scope");
        let now = OffsetDateTime::parse("2026-11-29T00:02:00Z", &Rfc3339).expect("now");
        require_approved_file_write_approval(
            &approval,
            "task-1",
            "attempt-1",
            &target,
            &scope_digest,
            now,
        )
        .expect("Trust-produced Approval must bind for Runtime require_approved");
    }

    fn golden_write_policy_input() -> GoldenWritePolicyInput {
        GoldenWritePolicyInput {
            workspace_id: "workspace-1".to_owned(),
            owner_principal_id: "principal-1".to_owned(),
            runtime_id: "runtime-1".to_owned(),
            runtime_incarnation_id: "incarnation-1".to_owned(),
            connection_id: "connection-1".to_owned(),
            connection_status: "CONNECTED".to_owned(),
            invocation_id: "inv_golden_write_1".to_owned(),
            action_digest: digest_bytes(b"golden-write-action"),
            approval_status: Some(ApprovalStatus::Approved),
            execution_method: ExecutionMethod::StructuredApi,
        }
    }

    #[test]
    fn golden_write_policy_requires_approval_when_connected_and_structured_api() {
        let policy = PolicyEngine::core_v1();
        let eval = evaluate_golden_write_policy(&policy, &golden_write_policy_input());
        assert!(matches!(eval, PolicyEvaluation::Versioned(_)));
        assert_eq!(eval.decision(), DecisionKind::RequireApproval);
        assert_eq!(eval.reason_code(), ReasonCode::ApprovalRequired);
    }

    #[test]
    fn golden_write_policy_fails_closed_on_revoked_connection_bad_method_or_denied_approval() {
        let policy = PolicyEngine::core_v1();

        let mut revoked = golden_write_policy_input();
        revoked.connection_status = "REVOKED".to_owned();
        let eval_revoked = evaluate_golden_write_policy(&policy, &revoked);
        assert_eq!(eval_revoked.decision(), DecisionKind::Deny);
        assert_eq!(eval_revoked.reason_code(), ReasonCode::GrantNotActive);

        let mut bad_method = golden_write_policy_input();
        bad_method.execution_method = ExecutionMethod::ScreenComputerUse;
        let eval_method = evaluate_golden_write_policy(&policy, &bad_method);
        assert_eq!(eval_method.decision(), DecisionKind::Deny);
        assert_eq!(
            eval_method.reason_code(),
            ReasonCode::ExecutionMethodNotAllowed
        );

        let mut denied_approval = golden_write_policy_input();
        denied_approval.approval_status = Some(ApprovalStatus::Denied);
        let eval_denied = evaluate_golden_write_policy(&policy, &denied_approval);
        assert_eq!(eval_denied.decision(), DecisionKind::Deny);
        assert_eq!(eval_denied.reason_code(), ReasonCode::ApprovalDenied);

        let mut bad_digest = golden_write_policy_input();
        bad_digest.action_digest = "not-a-sha256-digest".to_owned();
        let eval_digest = evaluate_golden_write_policy(&policy, &bad_digest);
        assert_eq!(eval_digest.decision(), DecisionKind::Deny);
        assert_eq!(eval_digest.reason_code(), ReasonCode::RequestDigestMismatch);
    }
}
