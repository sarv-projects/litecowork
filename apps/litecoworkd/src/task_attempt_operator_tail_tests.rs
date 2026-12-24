
#[cfg(test)]
mod proposal_acceptance_digest_tests {
    use super::*;
    use crate::plan_proposal_store::{PendingPlanProposal, PendingPlanProposalStep};

    fn proposal() -> PendingPlanProposal {
        PendingPlanProposal {
            workspace_id: "workspace".into(),
            task_id: "task".into(),
            runtime_id: "runtime".into(),
            runtime_incarnation_id: "incarnation".into(),
            agent_session_id: "planner-session".into(),
            task_spec_revision: 4,
            observed_at_ms: 1_000,
            expires_at_ms: 901_000,
            steps: vec![PendingPlanProposalStep {
                title: "Inspect sources".into(),
                objective: "Read the approved source files".into(),
                logical_key: Some("inspect".into()),
                dependencies: vec![],
                required_capabilities: vec![json!({
                    "semantic_requirement": "Read source files",
                    "operation_ids": ["resource.read"]
                })],
                acceptance_criteria: vec![json!({
                    "criterion_id": "source-check",
                    "description": "Every selected source is accounted for",
                    "mandatory": true,
                    "required_evidence": "VERIFIED"
                })],
            }],
        }
    }

    fn request(proposal: &PendingPlanProposal) -> SubmitTaskPlanBody {
        let step = &proposal.steps[0];
        SubmitTaskPlanBody {
            task_spec_revision: proposal.task_spec_revision,
            proposal_digest: proposal.digest().expect("proposal digest"),
            steps: vec![SubmitTaskPlanStep {
                logical_key: step.logical_key.clone().expect("logical key"),
                title: step.title.clone(),
                objective: step.objective.clone(),
                depends_on_logical_keys: step.dependencies.clone(),
                required_capabilities: step.required_capabilities.clone(),
                acceptance_criteria: step.acceptance_criteria.clone(),
            }],
            reason_for_revision: None,
        }
    }

    #[test]
    fn submitted_plan_must_match_current_digest_and_every_reviewed_step_field() {
        let proposal = proposal();
        let body = request(&proposal);
        assert!(valid_proposal_digest(&body.proposal_digest));
        assert!(submitted_plan_matches_proposal(&proposal, &body));

        let mut changed_steps = request(&proposal);
        changed_steps.steps[0].objective.push_str(" (changed)");
        assert!(!submitted_plan_matches_proposal(&proposal, &changed_steps));

        let mut changed_digest = request(&proposal);
        changed_digest.proposal_digest = format!("sha256:{}", "0".repeat(64));
        assert!(!submitted_plan_matches_proposal(&proposal, &changed_digest));

        let mut changed_revision = request(&proposal);
        changed_revision.task_spec_revision += 1;
        assert!(!submitted_plan_matches_proposal(
            &proposal,
            &changed_revision
        ));

        assert!(!valid_proposal_digest("sha256:ABC"));
        assert!(!valid_proposal_digest("sha256:short"));
    }

    fn record() -> storage_core::PendingPlanProposalRecord {
        storage_core::PendingPlanProposalRecord {
            workspace_id: "workspace".into(),
            task_id: "task".into(),
            runtime_id: "runtime".into(),
            runtime_incarnation_id: "incarnation".into(),
            agent_session_id: "planner-session".into(),
            task_spec_revision: 4,
            proposal_digest: format!("sha256:{}", "a".repeat(64)),
            steps: vec![storage_core::PlannedStepRecord {
                logical_key: "inspect".into(),
                title: "Inspect sources".into(),
                objective: "Read the approved source files".into(),
                depends_on_logical_keys: vec![],
                required_capabilities: vec![json!({
                    "semantic_requirement": "Read source files",
                    "operation_ids": ["resource.read"]
                })],
                acceptance_criteria: vec![json!({
                    "criterion_id": "source-check",
                    "description": "Every selected source is accounted for",
                    "mandatory": true,
                    "required_evidence": "VERIFIED"
                })],
            }],
            observed_at_ms: 1_000,
            expires_at_ms: 901_000,
            recorded_at: "2026-12-13T00:00:00Z".into(),
        }
    }

    fn request_for_record(record: &storage_core::PendingPlanProposalRecord) -> SubmitTaskPlanBody {
        let step = &record.steps[0];
        SubmitTaskPlanBody {
            task_spec_revision: record.task_spec_revision,
            proposal_digest: record.proposal_digest.clone(),
            steps: vec![SubmitTaskPlanStep {
                logical_key: step.logical_key.clone(),
                title: step.title.clone(),
                objective: step.objective.clone(),
                depends_on_logical_keys: step.depends_on_logical_keys.clone(),
                required_capabilities: step.required_capabilities.clone(),
                acceptance_criteria: step.acceptance_criteria.clone(),
            }],
            reason_for_revision: None,
        }
    }

    #[test]
    fn submitted_plan_must_match_sqlite_record_digest_and_every_step_field() {
        let record = record();
        let body = request_for_record(&record);
        assert!(submitted_plan_matches_record(&record, &body));

        let mut changed_steps = request_for_record(&record);
        changed_steps.steps[0].objective.push_str(" (changed)");
        assert!(!submitted_plan_matches_record(&record, &changed_steps));

        let mut changed_digest = request_for_record(&record);
        changed_digest.proposal_digest = format!("sha256:{}", "0".repeat(64));
        assert!(!submitted_plan_matches_record(&record, &changed_digest));

        let mut changed_revision = request_for_record(&record);
        changed_revision.task_spec_revision += 1;
        assert!(!submitted_plan_matches_record(&record, &changed_revision));
    }
}
