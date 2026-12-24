#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> CoworkerLearningPolicy {
        CoworkerLearningPolicy::default_for_coworker("coworker-1", "2026-10-20T00:00:00Z")
    }

    fn base_candidate() -> LearningCandidate {
        LearningCandidate {
            candidate_id: "candidate-1".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            coworker_id: "coworker-1".to_owned(),
            kind: LearningCandidateKind::MemoryPreference,
            source_kind: LearningSourceKind::UserExplicit,
            source_conversation_id: Some("conversation-1".to_owned()),
            source_message_id: Some("message-1".to_owned()),
            source_task_id: None,
            source_attempt_id: None,
            source_demonstration_id: None,
            source_digest: "sha256:abc".to_owned(),
            proposed_payload_ref: "resource:proposal-1".to_owned(),
            redaction_report_ref: "resource:redaction-1".to_owned(),
            classifier_version: "classifier-1".to_owned(),
            confidence: Some(0.95),
            state: LearningCandidateState::Classified,
            reason_codes: Vec::new(),
            created_at: "2026-10-20T00:00:00Z".to_owned(),
            updated_at: "2026-10-20T00:00:00Z".to_owned(),
            version: 1,
        }
    }

    fn payload() -> MemoryCandidatePayload {
        MemoryCandidatePayload {
            subject_ref: "user.reporting.preference".to_owned(),
            predicate: "prefers".to_owned(),
            value: json!("weekly one-page summary"),
            memory_class: LearningMemoryClass::Preference,
            certainty: LearningCertainty::Confirmed,
            sensitivity: LearningSensitivity::Low,
            scope: LearningMemoryScope::CoworkerPrivate,
            expires_at: None,
            supersedes_memory_id: None,
        }
    }

    fn base_context() -> LearningEvaluationContext {
        LearningEvaluationContext {
            policy: policy(),
            source_channel: LearningSourceChannel::OwnerMessage,
            conversation_class: Some(LearningConversationClass::Normal),
            payload: payload(),
            redaction: RedactionReport {
                redacted_text: "weekly one-page summary".to_owned(),
                findings: Vec::new(),
            },
            trust_excluded: false,
            source_resource_labels: Vec::new(),
            current_memories: Vec::new(),
        }
    }

    #[test]
    fn confirmed_owner_preference_auto_commits_under_the_default_private_policy() {
        let evaluation = evaluate_learning_candidate(&base_candidate(), &base_context());
        assert_eq!(evaluation.disposition, LearningDisposition::AutoCommit);
        assert_eq!(evaluation.state, LearningCandidateState::AutoCommitEligible);
        assert!(
            evaluation
                .reason_codes
                .contains(&"ELIGIBLE_FOR_AUTO_COMMIT".to_owned())
        );
    }

    #[test]
    fn review_all_policy_keeps_a_confirmed_candidate_for_the_owner() {
        let mut context = base_context();
        context.policy.memory_mode = LearningMemoryMode::ReviewAll;
        let evaluation = evaluate_learning_candidate(&base_candidate(), &context);
        assert_eq!(evaluation.disposition, LearningDisposition::NeedsReview);
        assert_eq!(evaluation.state, LearningCandidateState::NeedsReview);
        assert!(
            evaluation
                .reason_codes
                .contains(&"REVIEW_ALL_POLICY".to_owned())
        );
    }

    #[test]
    fn private_policy_does_not_auto_commit_an_inferred_claim() {
        let mut context = base_context();
        context.payload.certainty = LearningCertainty::Inferred;
        let evaluation = evaluate_learning_candidate(&base_candidate(), &context);
        assert_eq!(evaluation.disposition, LearningDisposition::NeedsReview);
        assert!(
            evaluation
                .reason_codes
                .contains(&"INFERRED_REQUIRES_REVIEW".to_owned())
        );
    }

    #[test]
    fn low_risk_inferred_policy_commits_only_above_the_threshold() {
        let mut context = base_context();
        context.policy.memory_mode = LearningMemoryMode::AutoConfirmedAndLowRiskInferredPrivate;
        context.payload.certainty = LearningCertainty::Inferred;

        let mut candidate = base_candidate();
        candidate.confidence = Some(0.5);
        let low = evaluate_learning_candidate(&candidate, &context);
        assert_eq!(low.disposition, LearningDisposition::NeedsReview);
        assert!(
            low.reason_codes
                .contains(&"INFERRED_CONFIDENCE_BELOW_THRESHOLD".to_owned())
        );

        candidate.confidence = Some(0.95);
        let high = evaluate_learning_candidate(&candidate, &context);
        assert_eq!(high.disposition, LearningDisposition::AutoCommit);
    }

    #[test]
    fn a_temporary_conversation_never_learns() {
        let mut context = base_context();
        context.conversation_class = Some(LearningConversationClass::Temporary);
        let evaluation = evaluate_learning_candidate(&base_candidate(), &context);
        assert_eq!(evaluation.disposition, LearningDisposition::Rejected);
        assert!(
            evaluation
                .reason_codes
                .contains(&"TEMPORARY_CONVERSATION".to_owned())
        );
    }

    #[test]
    fn a_temporary_conversation_class_is_never_eligible_even_if_the_policy_lists_it() {
        let mut context = base_context();
        context.policy.eligible_conversation_classes = vec![
            LearningConversationClass::Normal,
            LearningConversationClass::Temporary,
        ];
        context.conversation_class = Some(LearningConversationClass::Temporary);
        let evaluation = evaluate_learning_candidate(&base_candidate(), &context);
        assert_eq!(evaluation.disposition, LearningDisposition::Rejected);
        assert!(
            evaluation
                .reason_codes
                .contains(&"TEMPORARY_CONVERSATION".to_owned())
        );
    }

    #[test]
    fn third_party_content_cannot_create_memory() {
        for channel in [
            LearningSourceChannel::ThirdPartyMessage,
            LearningSourceChannel::ImportedDocument,
            LearningSourceChannel::WebContent,
            LearningSourceChannel::ToolDescription,
            LearningSourceChannel::ModelOutput,
            LearningSourceChannel::WorkerOutput,
            LearningSourceChannel::ConnectorEvent,
        ] {
            let mut context = base_context();
            context.source_channel = channel;
            let evaluation = evaluate_learning_candidate(&base_candidate(), &context);
            assert_eq!(
                evaluation.disposition,
                LearningDisposition::Rejected,
                "channel {channel:?} must not create memory"
            );
            assert!(
                evaluation
                    .reason_codes
                    .contains(&"UNTRUSTED_SOURCE_CHANNEL".to_owned())
            );
        }
    }

    #[test]
    fn a_source_kind_outside_the_policy_is_rejected() {
        let mut context = base_context();
        let mut candidate = base_candidate();
        candidate.source_kind = LearningSourceKind::TaskOutcome;
        context.source_channel = LearningSourceChannel::VerifiedTaskOutcome;
        let evaluation = evaluate_learning_candidate(&candidate, &context);
        assert_eq!(evaluation.disposition, LearningDisposition::Rejected);
        assert!(
            evaluation
                .reason_codes
                .contains(&"SOURCE_KIND_NOT_ELIGIBLE".to_owned())
        );
    }

    #[test]
    fn a_feedback_source_kind_requires_the_feedback_channel() {
        let context = base_context();
        let mut candidate = base_candidate();
        candidate.source_kind = LearningSourceKind::UserFeedback;
        let evaluation = evaluate_learning_candidate(&candidate, &context);
        assert_eq!(evaluation.disposition, LearningDisposition::Rejected);
        assert!(
            evaluation
                .reason_codes
                .contains(&"SOURCE_KIND_CHANNEL_MISMATCH".to_owned())
        );
    }

    #[test]
    fn a_task_outcome_cannot_be_mislabeled_as_an_explicit_owner_message() {
        let mut candidate = base_candidate();
        candidate.source_kind = LearningSourceKind::UserExplicit;
        let mut context = base_context();
        context.source_channel = LearningSourceChannel::VerifiedTaskOutcome;

        let evaluation = evaluate_learning_candidate(&candidate, &context);

        assert_eq!(evaluation.disposition, LearningDisposition::Rejected);
        assert!(
            evaluation
                .reason_codes
                .contains(&"SOURCE_KIND_CHANNEL_MISMATCH".to_owned())
        );
    }

    #[test]
    fn untrusted_channels_have_no_permitted_learning_source_kind() {
        for channel in [
            LearningSourceChannel::ThirdPartyMessage,
            LearningSourceChannel::ImportedDocument,
            LearningSourceChannel::WebContent,
            LearningSourceChannel::ToolDescription,
            LearningSourceChannel::ModelOutput,
            LearningSourceChannel::WorkerOutput,
            LearningSourceChannel::ConnectorEvent,
        ] {
            assert_eq!(channel.permitted_source_kind(), None, "{channel:?}");
        }
    }

    #[test]
    fn learning_dispositions_have_stable_wire_tokens() {
        assert_eq!(LearningDisposition::AutoCommit.as_str(), "AUTO_COMMIT");
        assert_eq!(LearningDisposition::NeedsReview.as_str(), "NEEDS_REVIEW");
        assert_eq!(LearningDisposition::Rejected.as_str(), "REJECTED");
        assert_eq!(LearningDisposition::Deduplicated.as_str(), "DEDUPLICATED");
    }

    #[test]
    fn learning_event_payload_uses_stable_disposition_tokens() {
        let candidate = base_candidate();
        for (disposition, state, expected) in [
            (
                LearningDisposition::AutoCommit,
                LearningCandidateState::AutoCommitEligible,
                "AUTO_COMMIT",
            ),
            (
                LearningDisposition::NeedsReview,
                LearningCandidateState::NeedsReview,
                "NEEDS_REVIEW",
            ),
            (
                LearningDisposition::Rejected,
                LearningCandidateState::Rejected,
                "REJECTED",
            ),
            (
                LearningDisposition::Deduplicated,
                LearningCandidateState::Committed,
                "DEDUPLICATED",
            ),
        ] {
            let evaluation = LearningEvaluation {
                disposition,
                state,
                reason_codes: Vec::new(),
                conflict: LearningConflict::None,
            };
            let payload = learning_candidate_event_payload(&candidate, &evaluation);
            assert_eq!(payload["disposition"].as_str(), Some(expected));
        }
    }

    #[test]
    fn instruction_and_skill_proposals_always_require_review() {
        for kind in [
            LearningCandidateKind::InstructionPatch,
            LearningCandidateKind::SkillProposal,
            LearningCandidateKind::RoutineProposal,
            LearningCandidateKind::AutomationProposal,
        ] {
            let mut candidate = base_candidate();
            candidate.kind = kind;
            let evaluation = evaluate_learning_candidate(&candidate, &base_context());
            assert_eq!(evaluation.disposition, LearningDisposition::NeedsReview);
            assert!(
                evaluation
                    .reason_codes
                    .contains(&"KIND_REQUIRES_REVIEW".to_owned())
            );
        }
    }

    #[test]
    fn forbidden_sensitivity_is_rejected_and_reviewable_sensitivity_is_not_auto_committed() {
        let mut forbidden = base_context();
        forbidden.payload.sensitivity = LearningSensitivity::Forbidden;
        let evaluation = evaluate_learning_candidate(&base_candidate(), &forbidden);
        assert_eq!(evaluation.disposition, LearningDisposition::Rejected);
        assert!(
            evaluation
                .reason_codes
                .contains(&"FORBIDDEN_SENSITIVE_CONTENT".to_owned())
        );

        let mut review = base_context();
        review.payload.sensitivity = LearningSensitivity::ReviewRequired;
        let evaluation = evaluate_learning_candidate(&base_candidate(), &review);
        assert_eq!(evaluation.disposition, LearningDisposition::NeedsReview);
        assert!(
            evaluation
                .reason_codes
                .contains(&"SENSITIVE_CONTENT_REQUIRES_REVIEW".to_owned())
        );
    }

    #[test]
    fn a_trust_exclusion_and_an_excluded_resource_label_fail_closed() {
        let mut trusted = base_context();
        trusted.trust_excluded = true;
        let evaluation = evaluate_learning_candidate(&base_candidate(), &trusted);
        assert_eq!(evaluation.disposition, LearningDisposition::Rejected);
        assert!(
            evaluation
                .reason_codes
                .contains(&"TRUST_EXCLUDED_SOURCE".to_owned())
        );

        let mut labelled = base_context();
        labelled.policy.excluded_resource_labels = vec!["private-imports".to_owned()];
        labelled.source_resource_labels = vec!["private-imports".to_owned()];
        let evaluation = evaluate_learning_candidate(&base_candidate(), &labelled);
        assert_eq!(evaluation.disposition, LearningDisposition::Rejected);
        assert!(
            evaluation
                .reason_codes
                .contains(&"EXCLUDED_RESOURCE_LABEL".to_owned())
        );
    }

    #[test]
    fn an_off_policy_never_creates_a_candidate() {
        let mut context = base_context();
        context.policy.memory_mode = LearningMemoryMode::Off;
        let evaluation = evaluate_learning_candidate(&base_candidate(), &context);
        assert_eq!(evaluation.disposition, LearningDisposition::Rejected);
        assert!(
            evaluation
                .reason_codes
                .contains(&"MEMORY_MODE_OFF".to_owned())
        );
    }

    #[test]
    fn a_candidate_for_another_coworker_is_rejected() {
        let mut context = base_context();
        context.policy.coworker_id = "coworker-2".to_owned();
        let evaluation = evaluate_learning_candidate(&base_candidate(), &context);
        assert_eq!(evaluation.disposition, LearningDisposition::Rejected);
        assert!(
            evaluation
                .reason_codes
                .contains(&"POLICY_COWORKER_MISMATCH".to_owned())
        );
    }

    fn memory(certainty: LearningCertainty, value: &str) -> MemoryComparison {
        MemoryComparison {
            memory: MemoryRecordMetadata {
                memory_id: "memory-1".to_owned(),
                workspace_id: "workspace-1".to_owned(),
                coworker_id: "coworker-1".to_owned(),
                context_document_id: "document-1".to_owned(),
                source_candidate_id: "candidate-0".to_owned(),
                memory_class: LearningMemoryClass::Preference,
                certainty,
                scope: LearningMemoryScope::CoworkerPrivate,
                source_digest: "sha256:def".to_owned(),
                committed_at: "2026-10-19T00:00:00Z".to_owned(),
                expires_at: None,
                superseded_by: None,
                status: "ACTIVE".to_owned(),
                version: 1,
            },
            subject_ref: "user.reporting.preference".to_owned(),
            predicate: "prefers".to_owned(),
            value: json!(value),
        }
    }

    #[test]
    fn an_identical_claim_is_deduplicated_instead_of_committed_twice() {
        let mut context = base_context();
        context.current_memories = vec![memory(
            LearningCertainty::Confirmed,
            "weekly one-page summary",
        )];
        let evaluation = evaluate_learning_candidate(&base_candidate(), &context);
        assert_eq!(evaluation.disposition, LearningDisposition::Deduplicated);
        assert!(
            evaluation
                .reason_codes
                .contains(&"DUPLICATE_MEMORY".to_owned())
        );
        assert!(matches!(
            evaluation.conflict,
            LearningConflict::Duplicate { .. }
        ));
    }

    #[test]
    fn a_confirmed_claim_conflicting_with_a_confirmed_claim_requires_review() {
        let mut context = base_context();
        context.current_memories = vec![memory(LearningCertainty::Confirmed, "daily long report")];
        let evaluation = evaluate_learning_candidate(&base_candidate(), &context);
        assert_eq!(evaluation.disposition, LearningDisposition::NeedsReview);
        assert!(matches!(
            evaluation.conflict,
            LearningConflict::Conflicting { .. }
        ));
    }

    #[test]
    fn a_confirmed_claim_supersedes_an_inferred_claim() {
        let mut context = base_context();
        context.current_memories = vec![memory(LearningCertainty::Inferred, "daily long report")];
        let evaluation = evaluate_learning_candidate(&base_candidate(), &context);
        assert_eq!(evaluation.disposition, LearningDisposition::AutoCommit);
        assert!(matches!(
            evaluation.conflict,
            LearningConflict::Supersedes { .. }
        ));
        assert!(
            evaluation
                .reason_codes
                .contains(&"SUPERSEDES_INFERRED_MEMORY".to_owned())
        );
    }

    #[test]
    fn an_inferred_claim_conflicting_with_a_confirmed_claim_requires_review() {
        let mut context = base_context();
        context.payload.certainty = LearningCertainty::Inferred;
        context.policy.memory_mode = LearningMemoryMode::AutoConfirmedAndLowRiskInferredPrivate;
        context.current_memories = vec![memory(LearningCertainty::Confirmed, "daily long report")];
        let evaluation = evaluate_learning_candidate(&base_candidate(), &context);
        assert_eq!(evaluation.disposition, LearningDisposition::NeedsReview);
        assert!(matches!(
            evaluation.conflict,
            LearningConflict::Conflicting { .. }
        ));
    }

    #[test]
    fn a_revoked_memory_does_not_create_a_conflict() {
        let mut context = base_context();
        let mut existing = memory(LearningCertainty::Confirmed, "daily long report");
        existing.memory.status = "REVOKED".to_owned();
        context.current_memories = vec![existing];
        let evaluation = evaluate_learning_candidate(&base_candidate(), &context);
        assert_eq!(evaluation.disposition, LearningDisposition::AutoCommit);
    }

    #[test]
    fn normalized_keys_ignore_case_and_whitespace() {
        let left = normalized_memory_key("User.Reporting ", " Prefers ", &json!("Weekly  Summary"));
        let right = normalized_memory_key("user.reporting", "prefers", &json!("weekly summary"));
        assert_eq!(left, right);
    }

    #[test]
    fn the_detector_finds_a_provider_access_token_and_redacts_it() {
        let report = redact_sensitive_content("my key is sk-ant-api03-abcdefghijklmnop");
        assert!(!report.is_clean());
        assert!(report.has_forbidden_content());
        assert!(report.redacted_text.contains("[redacted]"));
        assert!(!report.redacted_text.contains("abcdefghijklmnop"));
    }

    #[test]
    fn the_detector_finds_a_private_key_block() {
        let report = redact_sensitive_content(
            "-----BEGIN RSA PRIVATE KEY-----\nabcdef\n-----END RSA PRIVATE KEY-----",
        );
        assert!(report.has_forbidden_content());
        assert!(!report.redacted_text.contains("abcdef"));
    }

    #[test]
    fn the_detector_finds_a_secret_assignment() {
        let report = redact_sensitive_content("password = \"hunter2secret\"");
        assert!(report.has_forbidden_content());
        assert!(!report.redacted_text.contains("hunter2secret"));
    }

    #[test]
    fn the_detector_finds_a_payment_card_number() {
        let report = redact_sensitive_content("card 4111 1111 1111 1111");
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.kind == SensitiveFindingKind::PaymentCard)
        );
    }

    #[test]
    fn the_detector_leaves_an_ordinary_preference_alone() {
        let report = redact_sensitive_content("I prefer weekly one-page summaries");
        assert!(report.is_clean());
        assert_eq!(report.redacted_text, "I prefer weekly one-page summaries");
    }

    #[test]
    fn the_detector_flags_a_government_identifier_for_review_rather_than_forbidden() {
        let report = redact_sensitive_content("id 123-45-6789 on file");
        assert!(report.needs_review());
        assert!(!report.has_forbidden_content());
    }

    #[test]
    fn a_redaction_report_with_forbidden_content_blocks_auto_commit() {
        let mut context = base_context();
        context.redaction = redact_sensitive_content("token sk-ant-api03-abcdefghijklmnop");
        let evaluation = evaluate_learning_candidate(&base_candidate(), &context);
        assert_eq!(evaluation.disposition, LearningDisposition::Rejected);
        assert!(
            evaluation
                .reason_codes
                .contains(&"FORBIDDEN_SENSITIVE_CONTENT".to_owned())
        );
    }

    #[test]
    fn a_redaction_report_with_reviewable_content_blocks_auto_commit() {
        let mut context = base_context();
        context.redaction = redact_sensitive_content("id 123-45-6789 on file");
        let evaluation = evaluate_learning_candidate(&base_candidate(), &context);
        assert_eq!(evaluation.disposition, LearningDisposition::NeedsReview);
        assert!(
            evaluation
                .reason_codes
                .contains(&"SENSITIVE_CONTENT_REQUIRES_REVIEW".to_owned())
        );
    }

    #[test]
    fn the_event_payload_never_carries_the_candidate_body() {
        let candidate = base_candidate();
        let evaluation = evaluate_learning_candidate(&candidate, &base_context());
        let payload = learning_candidate_event_payload(&candidate, &evaluation);
        let rendered = payload.to_string();
        assert!(!rendered.contains("weekly one-page summary"));
        assert!(!rendered.contains("user.reporting.preference"));
        assert!(rendered.contains("candidate-1"));
        assert!(rendered.contains("sha256:abc"));
    }

    #[test]
    fn terminal_candidate_states_do_not_move_again() {
        assert!(LearningCandidateState::Committed.is_terminal());
        assert!(LearningCandidateState::Dismissed.is_terminal());
        assert!(LearningCandidateState::Rejected.is_terminal());
        assert!(LearningCandidateState::Superseded.is_terminal());
        assert!(!LearningCandidateState::NeedsReview.is_terminal());
        assert!(!LearningCandidateState::AutoCommitEligible.is_terminal());
    }

    #[test]
    fn redaction_handles_case_expanding_unicode_and_multibyte_boundaries_without_panicking() {
        let input = "İstanbul note: password = supersecretvalue and AKIAéééééééééééé";
        let report = redact_sensitive_content(input);
        assert!(report.has_forbidden_content());
        assert!(report.redacted_text.contains("İstanbul note: [redacted]"));
        assert!(!report.redacted_text.contains("supersecretvalue"));
    }
}
