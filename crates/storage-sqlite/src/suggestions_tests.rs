#[cfg(test)]
mod acceptance_receipt_tests {
    use super::*;

    fn accepted_suggestion(result_task_id: &str, workspace_id: &str) -> Suggestion {
        Suggestion {
            suggestion_id: "suggestion-1".to_owned(),
            workspace_id: workspace_id.to_owned(),
            coworker_id: None,
            dedupe_key: format!("sha256:{}", "a".repeat(64)),
            kind: SuggestionKind::TaskOpportunity,
            reason: "A bounded proposal".to_owned(),
            source_refs: Vec::new(),
            goal_refs: Vec::new(),
            proposed_action: SuggestionAction::Task,
            proposed_by: SuggestionServiceRef {
                service_id: SUGGESTION_SERVICE_PRINCIPAL_ID.to_owned(),
            },
            proposed_task_spec: None,
            estimated_cost: None,
            latency_class_hint: None,
            status: SuggestionStatus::Accepted,
            created_at: "2026-10-09T10:00:00Z".to_owned(),
            expires_at: "2026-10-10T10:00:00Z".to_owned(),
            snoozed_until: None,
            resolved_at: Some("2026-10-09T10:01:00Z".to_owned()),
            resolved_by: Some(PrincipalRef {
                principal_id: "owner".to_owned(),
                kind: PrincipalKind::User,
            }),
            resolution_reason: Some("ACCEPTED_BY_OWNER".to_owned()),
            result_task_id: Some(result_task_id.to_owned()),
            version: 2,
        }
    }

    fn ready_task_view(workspace_id: &str) -> storage_core::TaskView {
        storage_core::TaskView {
            task: storage_core::TaskRecord {
                task_id: "task-1".to_owned(),
                workspace_id: workspace_id.to_owned(),
                conversation_id: None,
                current_spec_revision: 1,
                current_plan_revision: None,
                status: "READY".to_owned(),
                resume_status: None,
                routine_id: None,
                routine_revision: None,
                automation_id: None,
                automation_occurrence_id: None,
                automation_test_run_id: None,
                origin_coworker_id: None,
                origin_coworker_revision: None,
                lead_agent_binding_id: "lead-1".to_owned(),
                blocking_conditions: Vec::new(),
                priority: "NORMAL".to_owned(),
                created_by: json!({"principal_id": "owner", "kind": "USER"}),
                created_at: "2026-10-09T10:01:00Z".to_owned(),
                updated_at: "2026-10-09T10:01:00Z".to_owned(),
                completed_at: None,
                version: 1,
            },
            current_spec_revision: storage_core::TaskSpecRevisionRecord {
                task_id: "task-1".to_owned(),
                workspace_id: workspace_id.to_owned(),
                revision: 1,
                parent_revisions: Vec::new(),
                objective: "A bounded Task".to_owned(),
                task_category: None,
                constraints: Vec::new(),
                non_goals: Vec::new(),
                input_refs: Vec::new(),
                workspace_instruction_revision: None,
                required_outputs: Vec::new(),
                acceptance_criteria: Vec::new(),
                approvals_required: Vec::new(),
                budget: None,
                delegation_budget_policy: None,
                lead_failover_policy: json!({"mode": "DISABLED"}),
                deadline: None,
                source_message_refs: Vec::new(),
                placement_preference: json!({"mode": "AUTO"}),
                preferred_lead_agent_binding_id: Some("lead-1".to_owned()),
                authored_by: json!({"principal_id": "owner", "kind": "USER"}),
                created_at: "2026-10-09T10:01:00Z".to_owned(),
                delegation_policy_snapshot: None,
            },
        }
    }

    #[test]
    fn acceptance_receipt_requires_same_workspace_and_exact_result_task_link() {
        let suggestion = accepted_suggestion("task-1", "workspace-1");
        let task = ready_task_view("workspace-1");
        let receipt = build_suggestion_task_acceptance_receipt_from_view(
            "workspace-1",
            &suggestion,
            &task,
            storage_core::SuggestionAcceptanceDisposition::Created,
        )
        .expect("matching atomic acceptance produces a receipt");
        assert_eq!(receipt.suggestion.result_task_id, receipt.task.task_id);
        assert_eq!(receipt.suggestion.status, SuggestionStatus::Accepted);
        assert_eq!(
            receipt.task.status,
            storage_core::SuggestedTaskAcceptanceStatus::Ready
        );

        let mismatched_suggestion = accepted_suggestion("another-task", "workspace-1");
        assert!(matches!(
            build_suggestion_task_acceptance_receipt_from_view(
                "workspace-1",
                &mismatched_suggestion,
                &task,
                storage_core::SuggestionAcceptanceDisposition::Created,
            ),
            Err(StoreError::Integrity(_)),
        ));
        let mismatched_task = ready_task_view("workspace-2");
        assert!(matches!(
            build_suggestion_task_acceptance_receipt_from_view(
                "workspace-1",
                &suggestion,
                &mismatched_task,
                storage_core::SuggestionAcceptanceDisposition::Replayed,
            ),
            Err(StoreError::Integrity(_)),
        ));
    }
}
