#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pinned_manifest() -> SkillManifest {
        SkillManifest {
            origin_id: "mcp-server-1".to_owned(),
            skill_uri: "https://mcp.example/skills/invoice/SKILL.md".to_owned(),
            kind: SkillManifestKind::Pinned,
            resources: vec![SkillManifestResource {
                uri: "https://mcp.example/skills/invoice/SKILL.md".to_owned(),
                digest: format!("sha256:{}", "a".repeat(64)),
                size_bytes: 512,
            }],
        }
    }

    fn revision() -> SkillRevision {
        SkillRevision {
            revision: 1,
            title: "Invoice cleanup".to_owned(),
            summary: "Clean up an invoice".to_owned(),
            manifest_digest: format!("sha256:{}", "b".repeat(64)),
            content_digest: format!("sha256:{}", "c".repeat(64)),
            content_ref: "resource:draft-1".to_owned(),
            declared_capabilities: vec!["connector.invoice.read".to_owned()],
            declared_requirements: Vec::new(),
            origin: SkillOrigin::LocalProposal {
                proposal_id: "proposal-1".to_owned(),
            },
            created_at: "2026-10-20T00:00:00Z".to_owned(),
            created_by: "owner-1".to_owned(),
        }
    }

    fn skill() -> SkillRecord {
        SkillRecord {
            skill_id: "skill-1".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            kind: SkillKind::LocalProcedure,
            status: SkillStatus::Active,
            capability_ref: SkillCapabilityRef {
                capability_id: "local:skill-1".to_owned(),
                identity_kind: "MCP_SKILL".to_owned(),
                source: "litecowork:local".to_owned(),
                package_version: None,
                digest: format!("sha256:{}", "b".repeat(64)),
                component: "local:skill-1".to_owned(),
            },
            current_revision: 1,
            revisions: vec![revision()],
            created_at: "2026-10-20T00:00:00Z".to_owned(),
            updated_at: "2026-10-20T00:00:00Z".to_owned(),
            version: 1,
        }
    }

    fn grant() -> SkillActivationGrant {
        SkillActivationGrant {
            grant_id: "grant-1".to_owned(),
            capability_ref: "sha256:keydigest".to_owned(),
            manifest_digest: format!("sha256:{}", "b".repeat(64)),
            scope: "TASK_PLANNING".to_owned(),
            status: "ACTIVE".to_owned(),
            allowed_operations: vec!["connector.invoice.read".to_owned()],
            expires_at: Some("2026-10-21T00:00:00Z".to_owned()),
        }
    }

    #[test]
    fn a_pinned_manifest_with_one_verified_file_is_accepted() {
        assert_eq!(validate_skill_manifest(&pinned_manifest()), Ok(()));
    }

    #[test]
    fn a_new_skill_definition_is_always_held_as_a_draft() {
        assert_eq!(
            evaluate_skill_definition_write(None, SkillStatus::Draft),
            Ok(SkillStatus::Draft)
        );
        for status in [
            SkillStatus::Active,
            SkillStatus::Suspended,
            SkillStatus::Revoked,
        ] {
            assert_eq!(
                evaluate_skill_definition_write(None, status),
                Err(SkillGuardError::SkillStatusNotAllowed),
                "a create must never persist {status:?}"
            );
        }
    }

    #[test]
    fn a_draft_definition_cannot_be_promoted_to_active_by_a_write() {
        let mut draft = skill();
        draft.status = SkillStatus::Draft;
        assert_eq!(
            evaluate_skill_definition_write(Some(&draft), SkillStatus::Active),
            Err(SkillGuardError::SkillStatusNotAllowed)
        );
    }

    #[test]
    fn a_write_may_narrow_an_active_definition_but_never_widen_it() {
        let active = skill();
        assert_eq!(
            evaluate_skill_definition_write(Some(&active), SkillStatus::Suspended),
            Ok(SkillStatus::Suspended)
        );
        assert_eq!(
            evaluate_skill_definition_write(Some(&active), SkillStatus::Revoked),
            Ok(SkillStatus::Revoked)
        );
        assert_eq!(
            evaluate_skill_definition_write(Some(&active), SkillStatus::Active),
            Ok(SkillStatus::Active)
        );
    }

    #[test]
    fn a_revoked_definition_can_never_be_revived_by_a_write() {
        let mut revoked = skill();
        revoked.status = SkillStatus::Revoked;
        assert_eq!(
            evaluate_skill_definition_write(Some(&revoked), SkillStatus::Active),
            Err(SkillGuardError::SkillStatusNotAllowed)
        );
    }

    #[test]
    fn a_hostile_manifest_that_lists_a_file_twice_is_rejected() {
        let mut manifest = pinned_manifest();
        manifest.resources.push(manifest.resources[0].clone());
        assert_eq!(
            validate_skill_manifest(&manifest),
            Err(SkillGuardError::DuplicateManifestResource)
        );
    }

    #[test]
    fn a_manifest_with_a_malformed_digest_is_rejected() {
        let mut manifest = pinned_manifest();
        manifest.resources[0].digest = "sha256:not-a-digest".to_owned();
        assert_eq!(
            validate_skill_manifest(&manifest),
            Err(SkillGuardError::InvalidDigest)
        );
    }

    #[test]
    fn a_manifest_that_exceeds_the_total_size_bound_is_rejected() {
        let mut manifest = pinned_manifest();
        manifest.resources[0].size_bytes = SKILL_MANIFEST_MAX_TOTAL_BYTES;
        manifest.resources.push(SkillManifestResource {
            uri: "https://mcp.example/skills/invoice/other.md".to_owned(),
            digest: format!("sha256:{}", "d".repeat(64)),
            size_bytes: 1,
        });
        assert_eq!(
            validate_skill_manifest(&manifest),
            Err(SkillGuardError::ManifestTooLarge)
        );
    }

    #[test]
    fn a_manifest_with_more_than_the_file_bound_is_rejected() {
        let mut manifest = pinned_manifest();
        manifest.resources = (0..=SKILL_MANIFEST_MAX_FILES)
            .map(|index| SkillManifestResource {
                uri: format!("https://mcp.example/skills/invoice/{index}.md"),
                digest: format!("sha256:{}", "a".repeat(64)),
                size_bytes: 1,
            })
            .collect();
        assert_eq!(
            validate_skill_manifest(&manifest),
            Err(SkillGuardError::TooManyManifestResources)
        );
    }

    #[test]
    fn a_dynamic_manifest_is_displayable_but_never_activatable() {
        let manifest = SkillManifest {
            origin_id: "mcp-server-1".to_owned(),
            skill_uri: "https://mcp.example/skills/dynamic/SKILL.md".to_owned(),
            kind: SkillManifestKind::Dynamic,
            resources: Vec::new(),
        };
        assert_eq!(validate_skill_manifest(&manifest), Ok(()));
        assert!(!manifest.is_activatable());
    }

    #[test]
    fn a_skill_without_a_grant_cannot_be_activated() {
        assert_eq!(
            evaluate_skill_activation(&skill(), None, "sha256:keydigest", "2026-10-20T00:00:00Z"),
            Err(SkillGuardError::NoCapabilityGrant)
        );
    }

    #[test]
    fn a_grant_bound_to_another_capability_reference_cannot_activate_a_skill() {
        assert_eq!(
            evaluate_skill_activation(
                &skill(),
                Some(&grant()),
                "sha256:other",
                "2026-10-20T00:00:00Z"
            ),
            Err(SkillGuardError::GrantScopeMismatch)
        );
    }

    #[test]
    fn a_grant_bound_to_another_manifest_digest_cannot_activate_a_skill() {
        let mut grant = grant();
        grant.manifest_digest = format!("sha256:{}", "e".repeat(64));
        assert_eq!(
            evaluate_skill_activation(
                &skill(),
                Some(&grant),
                "sha256:keydigest",
                "2026-10-20T00:00:00Z"
            ),
            Err(SkillGuardError::GrantDigestMismatch)
        );
    }

    #[test]
    fn an_expired_grant_cannot_activate_a_skill() {
        assert_eq!(
            evaluate_skill_activation(
                &skill(),
                Some(&grant()),
                "sha256:keydigest",
                "2026-10-22T00:00:00Z"
            ),
            Err(SkillGuardError::GrantExpired)
        );
    }

    #[test]
    fn skill_text_cannot_grant_a_capability_the_grant_does_not_contain() {
        let mut grant = grant();
        grant.allowed_operations.clear();
        assert_eq!(
            evaluate_skill_activation(
                &skill(),
                Some(&grant),
                "sha256:keydigest",
                "2026-10-20T00:00:00Z"
            ),
            Err(SkillGuardError::CapabilityNotGranted)
        );
    }

    #[test]
    fn a_revoked_skill_cannot_be_activated() {
        let mut skill = skill();
        skill.status = SkillStatus::Revoked;
        assert_eq!(
            evaluate_skill_activation(
                &skill,
                Some(&grant()),
                "sha256:keydigest",
                "2026-10-20T00:00:00Z"
            ),
            Err(SkillGuardError::SkillRevoked)
        );
    }

    #[test]
    fn a_bound_grant_activates_the_pinned_revision() {
        let activation = evaluate_skill_activation(
            &skill(),
            Some(&grant()),
            "sha256:keydigest",
            "2026-10-20T00:00:00Z",
        )
        .expect("a bound grant activates the pinned revision");
        assert_eq!(activation.revision, 1);
        assert_eq!(activation.grant_id, "grant-1");
    }

    fn proposal() -> SkillProposalRecord {
        SkillProposalRecord {
            proposal_id: "proposal-1".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            source: SkillProposalSource::Demonstration,
            source_task_id: "task-1".to_owned(),
            source_artifact_id: "artifact-1".to_owned(),
            draft_resource_ref: "resource:draft-1".to_owned(),
            draft_digest: format!("sha256:{}", "f".repeat(64)),
            redaction: SkillRedactionSummary {
                status: SkillRedactionStatus::Passed,
                redacted_spans: 1,
                finding_codes: vec!["REDACTION_PLACEHOLDERS_1".to_owned()],
                redacted_digest: format!("sha256:{}", "f".repeat(64)),
            },
            placeholders: vec![SkillPlaceholder {
                name: "INVOICE_PATH".to_owned(),
                kind: SkillPlaceholderKind::Path,
                sample: None,
            }],
            declared_capabilities: vec!["connector.invoice.read".to_owned()],
            status: SkillProposalStatus::Review,
            proposed_by: "service:demonstration-capture".to_owned(),
            approved_by: None,
            published_capability_ref: None,
            drift: None,
            created_at: "2026-10-20T00:00:00Z".to_owned(),
            updated_at: "2026-10-20T00:00:00Z".to_owned(),
            version: 1,
        }
    }

    fn reviewer() -> SkillProposalReviewer {
        SkillProposalReviewer {
            principal_id: "owner-1".to_owned(),
            principal_kind: "USER".to_owned(),
            assurance_level: "APPROVE_SAFE".to_owned(),
        }
    }

    #[test]
    fn an_owner_approval_never_activates_or_publishes_a_skill() {
        let outcome = evaluate_skill_proposal_review(
            &proposal(),
            "owner-1",
            &reviewer(),
            SkillProposalDecision::Approve,
            "2026-10-20T00:00:00Z",
        )
        .expect("an authenticated owner may approve a reviewed proposal");
        assert_eq!(outcome.status, SkillProposalStatus::Approved);
        assert_eq!(outcome.activated_skill_id, None);
        assert_eq!(
            outcome.publication_blocker.as_deref(),
            Some(PACKAGE_SERVICE_NOT_QUALIFIED)
        );
    }

    #[test]
    fn a_service_may_never_approve_a_learned_skill() {
        let mut reviewer = reviewer();
        reviewer.principal_kind = "SERVICE".to_owned();
        assert_eq!(
            evaluate_skill_proposal_review(
                &proposal(),
                "owner-1",
                &reviewer,
                SkillProposalDecision::Approve,
                "2026-10-20T00:00:00Z"
            ),
            Err(SkillGuardError::ReviewerNotHuman)
        );
    }

    #[test]
    fn a_reviewer_who_is_not_the_workspace_owner_may_not_approve() {
        let mut reviewer = reviewer();
        reviewer.principal_id = "someone-else".to_owned();
        assert_eq!(
            evaluate_skill_proposal_review(
                &proposal(),
                "owner-1",
                &reviewer,
                SkillProposalDecision::Approve,
                "2026-10-20T00:00:00Z"
            ),
            Err(SkillGuardError::ReviewerNotOwner)
        );
    }

    #[test]
    fn a_draft_proposal_cannot_be_approved_before_review() {
        let mut proposal = proposal();
        proposal.status = SkillProposalStatus::Draft;
        assert_eq!(
            evaluate_skill_proposal_review(
                &proposal,
                "owner-1",
                &reviewer(),
                SkillProposalDecision::Approve,
                "2026-10-20T00:00:00Z"
            ),
            Err(SkillGuardError::ProposalNotInReview)
        );
    }

    #[test]
    fn a_proposal_whose_redaction_failed_cannot_be_approved() {
        let mut proposal = proposal();
        proposal.redaction.status = SkillRedactionStatus::Failed;
        assert_eq!(
            evaluate_skill_proposal_review(
                &proposal,
                "owner-1",
                &reviewer(),
                SkillProposalDecision::Approve,
                "2026-10-20T00:00:00Z"
            ),
            Err(SkillGuardError::ProposalRedactionNotPassed)
        );
    }

    #[test]
    fn a_proposal_whose_redaction_never_ran_cannot_be_approved() {
        let mut proposal = proposal();
        proposal.redaction.status = SkillRedactionStatus::Pending;
        assert_eq!(
            evaluate_skill_proposal_review(
                &proposal,
                "owner-1",
                &reviewer(),
                SkillProposalDecision::Approve,
                "2026-10-20T00:00:00Z"
            ),
            Err(SkillGuardError::ProposalRedactionNotPassed)
        );
    }

    #[test]
    fn a_rejected_proposal_needs_no_publication() {
        let outcome = evaluate_skill_proposal_review(
            &proposal(),
            "owner-1",
            &reviewer(),
            SkillProposalDecision::Reject,
            "2026-10-20T00:00:00Z",
        )
        .expect("an authenticated owner may reject a reviewed proposal");
        assert_eq!(outcome.status, SkillProposalStatus::Rejected);
        assert_eq!(outcome.publication_blocker, None);
        assert_eq!(outcome.activated_skill_id, None);
    }

    #[test]
    fn an_approved_proposal_is_closed_for_further_review() {
        assert!(SkillProposalStatus::Approved.is_review_closed());
        assert!(SkillProposalStatus::Rejected.is_review_closed());
        assert!(!SkillProposalStatus::Review.is_review_closed());
        assert!(!SkillProposalStatus::Draft.is_review_closed());
    }

    #[test]
    fn a_drifted_proposal_cannot_be_approved_without_review() {
        let mut proposal = proposal();
        proposal.drift = detect_skill_drift(
            &format!("sha256:{}", "a".repeat(64)),
            &format!("sha256:{}", "b".repeat(64)),
            vec!["https://mcp.example/skills/invoice/SKILL.md".to_owned()],
            "2026-10-20T00:00:00Z",
        );
        assert_eq!(
            evaluate_skill_proposal_review(
                &proposal,
                "owner-1",
                &reviewer(),
                SkillProposalDecision::Approve,
                "2026-10-20T00:00:00Z"
            ),
            Err(SkillGuardError::DriftDetected)
        );
        assert_eq!(
            SkillGuardError::DriftDetected.reason_code(),
            SKILL_DRIFT_BLOCKER_CODE
        );
    }

    #[test]
    fn a_rejected_proposal_is_terminal() {
        let mut proposal = proposal();
        proposal.status = SkillProposalStatus::Rejected;
        assert_eq!(
            evaluate_skill_proposal_review(
                &proposal,
                "owner-1",
                &reviewer(),
                SkillProposalDecision::Approve,
                "2026-10-20T00:00:00Z"
            ),
            Err(SkillGuardError::ProposalAlreadyTerminal)
        );
    }

    fn policy() -> DemonstrationCapturePolicy {
        DemonstrationCapturePolicy {
            max_duration_ms: 60_000,
            max_actions: 10,
            max_trace_bytes: 4_096,
            allowed_environment_class: "BROWSER".to_owned(),
            sensitive_region_policy: SensitiveRegionPolicy::PauseOnDetection,
        }
    }

    fn action(sensitive: bool) -> DemonstrationAction {
        DemonstrationAction {
            sequence: 1,
            kind: "click".to_owned(),
            target: "invoices.download".to_owned(),
            value: None,
            sensitive,
            coordinate_hint: Some("x=12,y=34".to_owned()),
        }
    }

    #[test]
    fn a_capture_appends_observations_while_it_is_recording() {
        let observation = action(false);
        let decision = evaluate_capture_append(
            &policy(),
            DemonstrationStatus::Capturing,
            "env-1",
            "env-1",
            0,
            0,
            0,
            &observation,
        );
        assert_eq!(
            decision,
            CaptureDecision::Recorded {
                action_count: 1,
                trace_bytes: observation.trace_bytes(),
            }
        );
    }

    #[test]
    fn a_capture_accounts_the_real_observation_size() {
        let observation = action(false);
        let decision = evaluate_capture_append(
            &policy(),
            DemonstrationStatus::Capturing,
            "env-1",
            "env-1",
            0,
            0,
            0,
            &observation,
        );
        match decision {
            CaptureDecision::Recorded { trace_bytes, .. } => {
                assert!(trace_bytes > 1, "the trace budget counts real bytes");
            }
            other => panic!("expected a recorded observation, got {other:?}"),
        }
    }

    #[test]
    fn a_capture_pauses_on_a_detected_sensitive_region() {
        assert_eq!(
            evaluate_capture_append(
                &policy(),
                DemonstrationStatus::Capturing,
                "env-1",
                "env-1",
                0,
                0,
                0,
                &action(true)
            ),
            CaptureDecision::Refused {
                reason: CaptureRefusal::SensitiveRegionPaused
            }
        );
    }

    #[test]
    fn a_capture_that_omits_sensitive_fields_keeps_recording_without_the_value() {
        let mut policy = policy();
        policy.sensitive_region_policy = SensitiveRegionPolicy::OmitSensitiveFields;
        let observation = action(true);
        let decision = evaluate_capture_append(
            &policy,
            DemonstrationStatus::Capturing,
            "env-1",
            "env-1",
            0,
            0,
            0,
            &observation,
        );
        match decision {
            CaptureDecision::RecordedWithSensitiveFieldsOmitted {
                action_count,
                trace_bytes,
            } => {
                assert_eq!(action_count, 1);
                assert!(trace_bytes > 0);
            }
            other => panic!("expected an omitted-fields observation, got {other:?}"),
        }
        let omitted = observation.without_sensitive_fields();
        assert_eq!(omitted.value, None);
        assert_eq!(omitted.coordinate_hint, None);
        assert_eq!(omitted.kind, observation.kind);
        assert_eq!(omitted.target, observation.target);
        assert!(omitted.sensitive);
    }

    #[test]
    fn the_action_cap_stops_recording() {
        assert_eq!(
            evaluate_capture_append(
                &policy(),
                DemonstrationStatus::Capturing,
                "env-1",
                "env-1",
                10,
                0,
                0,
                &action(false)
            ),
            CaptureDecision::Refused {
                reason: CaptureRefusal::ActionCapReached
            }
        );
    }

    #[test]
    fn the_trace_byte_cap_stops_recording() {
        assert_eq!(
            evaluate_capture_append(
                &policy(),
                DemonstrationStatus::Capturing,
                "env-1",
                "env-1",
                0,
                4_096,
                0,
                &action(false)
            ),
            CaptureDecision::Refused {
                reason: CaptureRefusal::TraceCapReached
            }
        );
    }

    #[test]
    fn the_duration_cap_stops_recording() {
        assert_eq!(
            evaluate_capture_append(
                &policy(),
                DemonstrationStatus::Capturing,
                "env-1",
                "env-1",
                0,
                0,
                60_000,
                &action(false)
            ),
            CaptureDecision::Refused {
                reason: CaptureRefusal::DurationReached
            }
        );
    }

    #[test]
    fn an_observation_from_another_environment_is_refused() {
        assert_eq!(
            evaluate_capture_append(
                &policy(),
                DemonstrationStatus::Capturing,
                "env-2",
                "env-1",
                0,
                0,
                0,
                &action(false)
            ),
            CaptureDecision::Refused {
                reason: CaptureRefusal::EnvironmentMismatch
            }
        );
    }

    #[test]
    fn a_paused_capture_records_nothing() {
        assert_eq!(
            evaluate_capture_append(
                &policy(),
                DemonstrationStatus::Paused,
                "env-1",
                "env-1",
                0,
                0,
                0,
                &action(false)
            ),
            CaptureDecision::Refused {
                reason: CaptureRefusal::NotCapturing
            }
        );
    }

    #[test]
    fn a_capture_draft_uses_semantic_steps_not_raw_coordinates() {
        let trace = DemonstrationTrace {
            actions: vec![DemonstrationAction {
                sequence: 1,
                kind: "click".to_owned(),
                target: "invoices.download".to_owned(),
                value: Some("/home/owner/invoices/42.pdf".to_owned()),
                sensitive: false,
                coordinate_hint: Some("x=12,y=34".to_owned()),
            }],
            trace_bytes: 10,
            started_at: "2026-10-20T00:00:00Z".to_owned(),
            ended_at: "2026-10-20T00:00:10Z".to_owned(),
        };
        let draft = derive_skill_proposal_draft(&trace, &policy(), "Invoice export");
        assert!(draft.body.contains("invoices.download"));
        assert!(!draft.body.contains("x=12,y=34"));
        assert!(!draft.body.contains("/home/owner/invoices/42.pdf"));
        assert_eq!(draft.placeholders.len(), 1);
        assert_eq!(draft.placeholders[0].name, "PATH_1");
        assert_eq!(draft.placeholders[0].kind, SkillPlaceholderKind::Path);
        assert_eq!(draft.redaction.status, SkillRedactionStatus::Passed);
    }

    #[test]
    fn a_capture_draft_never_carries_the_observed_value() {
        let trace = DemonstrationTrace {
            actions: vec![DemonstrationAction {
                sequence: 1,
                kind: "type".to_owned(),
                target: "invoice.number".to_owned(),
                value: Some("sk-ant-api03-abcdefghijklmnop".to_owned()),
                sensitive: false,
                coordinate_hint: None,
            }],
            trace_bytes: 10,
            started_at: "2026-10-20T00:00:00Z".to_owned(),
            ended_at: "2026-10-20T00:00:10Z".to_owned(),
        };
        let draft = derive_skill_proposal_draft(&trace, &policy(), "Invoice export");
        assert!(!draft.body.contains("sk-ant-api03"));
        assert!(draft.body.contains("[IDENTIFIER]"));
        assert_eq!(draft.placeholders.len(), 1);
        assert_eq!(draft.placeholders[0].kind, SkillPlaceholderKind::Identifier);
        assert_eq!(draft.placeholders[0].sample, None);
    }

    #[test]
    fn a_capture_draft_whose_body_carries_a_secret_fails_redaction() {
        let trace = DemonstrationTrace {
            actions: vec![DemonstrationAction {
                sequence: 1,
                kind: "type".to_owned(),
                target: "sk-ant-api03-abcdefghijklmnop".to_owned(),
                value: None,
                sensitive: false,
                coordinate_hint: None,
            }],
            trace_bytes: 10,
            started_at: "2026-10-20T00:00:00Z".to_owned(),
            ended_at: "2026-10-20T00:00:10Z".to_owned(),
        };
        let draft = derive_skill_proposal_draft(&trace, &policy(), "Invoice export");
        assert_eq!(draft.redaction.status, SkillRedactionStatus::Failed);
        assert!(!draft.body.contains("sk-ant-api03"));
        assert!(
            draft
                .redaction
                .finding_codes
                .iter()
                .any(|code| code == "ACCESS_TOKEN")
        );
    }

    #[test]
    fn a_capture_policy_outside_the_accepted_bounds_is_rejected() {
        let mut policy = policy();
        policy.max_actions = CAPTURE_MAX_POLICY_ACTIONS + 1;
        assert_eq!(
            policy.validate(),
            Err(SkillGuardError::CapturePolicyInvalid)
        );
    }

    fn frame_policy() -> McpAppFramePolicy {
        McpAppFramePolicy {
            frame_id: "frame-1".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            server_identity: "mcp-server-1".to_owned(),
            resource_uri: "ui://invoice".to_owned(),
            content_digest: format!("sha256:{}", "a".repeat(64)),
            package_version: Some("2026.10.1".to_owned()),
            origin: "https://apps.litecowork.invalid".to_owned(),
            csp: McpAppCsp {
                connect_domains: vec!["https://mcp.example".to_owned()],
                resource_domains: vec!["https://cdn.example".to_owned()],
            },
            task_id: Some("task-1".to_owned()),
            expires_at: "2026-10-21T00:00:00Z".to_owned(),
        }
    }

    #[test]
    fn an_app_frame_sandbox_omits_same_origin_forms_and_popups() {
        let descriptor = build_app_frame(&frame_policy()).expect("a valid frame policy builds");
        assert_eq!(descriptor.sandbox, vec!["allow-scripts".to_owned()]);
        for forbidden in [
            "allow-same-origin",
            "allow-forms",
            "allow-popups",
            "allow-downloads",
            "allow-top-navigation",
        ] {
            assert!(
                !descriptor.sandbox.iter().any(|value| value == forbidden),
                "{forbidden} must not be granted"
            );
        }
    }

    #[test]
    fn an_app_frame_csp_keeps_only_the_exact_declared_domains() {
        let descriptor = build_app_frame(&frame_policy()).expect("a valid frame policy builds");
        assert!(descriptor.csp.starts_with("default-src 'none'"));
        assert!(descriptor.csp.contains("connect-src https://mcp.example"));
        assert!(descriptor.csp.contains("img-src https://cdn.example"));
        assert!(descriptor.csp.contains("style-src https://cdn.example"));
        assert!(descriptor.csp.contains("font-src https://cdn.example"));
        assert!(descriptor.csp.contains("media-src https://cdn.example"));
        assert!(descriptor.csp.contains("script-src https://cdn.example"));
        assert!(!descriptor.csp.contains("resource-src"));
        assert!(!descriptor.csp.contains("https://other.example"));
    }

    #[test]
    fn an_app_frame_without_declared_domains_blocks_every_external_source() {
        let mut policy = frame_policy();
        policy.csp = McpAppCsp::default();
        let descriptor = build_app_frame(&policy).expect("a valid frame policy builds");
        assert_eq!(descriptor.csp, "default-src 'none'");
        assert!(descriptor.connect_domains.is_empty());
        assert!(descriptor.resource_domains.is_empty());
    }

    #[test]
    fn an_invalid_declared_domain_is_rejected_and_never_replaced() {
        let mut policy = frame_policy();
        policy.csp.connect_domains = vec!["not a domain".to_owned()];
        assert_eq!(
            build_app_frame(&policy),
            Err(SkillGuardError::AppCspDomainInvalid)
        );
    }

    fn envelope(method: &str, payload: Value) -> McpAppBridgeEnvelope {
        McpAppBridgeEnvelope {
            frame_id: "frame-1".to_owned(),
            origin: "https://apps.litecowork.invalid".to_owned(),
            nonce: "nonce-1".to_owned(),
            method: method.to_owned(),
            payload,
        }
    }

    #[test]
    fn a_forged_app_message_from_another_origin_is_rejected() {
        let descriptor = build_app_frame(&frame_policy()).expect("a valid frame policy builds");
        let mut message = envelope("tool.invoke", json!({}));
        message.origin = "https://evil.example".to_owned();
        assert_eq!(
            validate_app_bridge_message(&descriptor, &message, "nonce-1", "2026-10-20T00:00:00Z"),
            Err(SkillGuardError::AppOriginMismatch)
        );
    }

    #[test]
    fn a_forged_app_message_without_the_host_nonce_is_rejected() {
        let descriptor = build_app_frame(&frame_policy()).expect("a valid frame policy builds");
        let mut message = envelope("tool.invoke", json!({}));
        message.nonce = "guessed".to_owned();
        assert_eq!(
            validate_app_bridge_message(&descriptor, &message, "nonce-1", "2026-10-20T00:00:00Z"),
            Err(SkillGuardError::AppNonceMismatch)
        );
    }

    #[test]
    fn an_app_message_for_an_unknown_method_is_rejected() {
        let descriptor = build_app_frame(&frame_policy()).expect("a valid frame policy builds");
        let message = envelope("host.readSecret", json!({}));
        assert_eq!(
            validate_app_bridge_message(&descriptor, &message, "nonce-1", "2026-10-20T00:00:00Z"),
            Err(SkillGuardError::AppMethodNotAllowed)
        );
    }

    #[test]
    fn an_app_message_that_carries_a_credential_is_rejected() {
        let descriptor = build_app_frame(&frame_policy()).expect("a valid frame policy builds");
        let message = envelope("tool.invoke", json!({"authorization": "Bearer abc"}));
        assert_eq!(
            validate_app_bridge_message(&descriptor, &message, "nonce-1", "2026-10-20T00:00:00Z"),
            Err(SkillGuardError::AppCredentialInPayload)
        );
    }

    #[test]
    fn an_expired_app_frame_refuses_every_message() {
        let descriptor = build_app_frame(&frame_policy()).expect("a valid frame policy builds");
        let message = envelope("app.ready", json!({}));
        assert_eq!(
            validate_app_bridge_message(&descriptor, &message, "nonce-1", "2026-10-22T00:00:00Z"),
            Err(SkillGuardError::AppFrameExpired)
        );
    }

    #[test]
    fn a_well_formed_app_message_is_accepted() {
        let descriptor = build_app_frame(&frame_policy()).expect("a valid frame policy builds");
        let message = envelope("tool.invoke", json!({"action": "preview"}));
        let request =
            validate_app_bridge_message(&descriptor, &message, "nonce-1", "2026-10-20T00:00:00Z")
                .expect("a bound, non-credential message is accepted");
        assert_eq!(request.method, "tool.invoke");
    }
}
