#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_frame_origin_is_host_assigned_and_unique_per_frame() {
        let first = app_frame_origin("frame-1");
        let second = app_frame_origin("frame-2");
        assert_eq!(first, "https://app.litecowork.local/mcp-app/frame-1");
        assert_ne!(first, second);
        assert!(storage_core::is_valid_uri(&first));
    }

    #[test]
    fn the_app_frame_origin_never_contains_a_workspace_or_a_secret() {
        let origin = app_frame_origin("frame-1");
        assert!(!origin.contains("workspace"));
        assert!(!origin.to_lowercase().contains("token"));
        assert!(!origin.to_lowercase().contains("secret"));
    }

    #[test]
    fn a_skill_view_never_inlines_the_instruction_content() {
        let revision = SkillRevision {
            revision: 1,
            title: "Invoice cleanup".to_owned(),
            summary: "Clean up an invoice".to_owned(),
            manifest_digest: format!("sha256:{}", "a".repeat(64)),
            content_digest: format!("sha256:{}", "b".repeat(64)),
            content_ref: "res-1".to_owned(),
            declared_capabilities: Vec::new(),
            declared_requirements: Vec::new(),
            origin: SkillOrigin::LocalProposal {
                proposal_id: "proposal-1".to_owned(),
            },
            created_at: "2026-10-20T00:00:00Z".to_owned(),
            created_by: "owner-1".to_owned(),
        };
        let skill = SkillRecord {
            skill_id: "skill-1".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            kind: SkillKind::LocalProcedure,
            status: SkillStatus::Draft,
            capability_ref: SkillCapabilityRef {
                capability_id: "local:skill-1".to_owned(),
                identity_kind: "LOCAL".to_owned(),
                source: "litecowork:local".to_owned(),
                package_version: None,
                digest: format!("sha256:{}", "c".repeat(64)),
                component: "local:skill-1".to_owned(),
            },
            current_revision: 1,
            revisions: vec![revision],
            created_at: "2026-10-20T00:00:00Z".to_owned(),
            updated_at: "2026-10-20T00:00:00Z".to_owned(),
            version: 1,
        };
        let view = skill_view(&skill);
        let encoded = serde_json::to_string(&view).expect("the view encodes");
        assert!(!encoded.contains("content\":"));
        assert!(encoded.contains("content_ref"));
        assert_eq!(view.status, SkillStatus::Draft);
    }

    #[test]
    fn a_skill_proposal_view_reports_the_publication_blocker_truthfully() {
        let proposal = SkillProposalRecord {
            proposal_id: "proposal-1".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            source: SkillProposalSource::Demonstration,
            source_task_id: "task-1".to_owned(),
            source_artifact_id: "artifact-1".to_owned(),
            draft_resource_ref: "res-1".to_owned(),
            draft_digest: format!("sha256:{}", "d".repeat(64)),
            redaction: SkillRedactionSummary {
                status: SkillRedactionStatus::Passed,
                redacted_spans: 1,
                finding_codes: vec!["SECRET_REDACTED".to_owned()],
                redacted_digest: format!("sha256:{}", "d".repeat(64)),
            },
            placeholders: Vec::new(),
            declared_capabilities: Vec::new(),
            status: SkillProposalStatus::Review,
            proposed_by: "owner-1".to_owned(),
            approved_by: None,
            published_capability_ref: None,
            drift: None,
            created_at: "2026-10-20T00:00:00Z".to_owned(),
            updated_at: "2026-10-20T00:00:00Z".to_owned(),
            version: 1,
        };
        let view = proposal_view(&proposal);
        assert_eq!(view.status, SkillProposalStatus::Review);
        assert_eq!(view.redaction_status, SkillRedactionStatus::Passed);
        assert!(
            view.published_capability_ref.is_none(),
            "an unpublished proposal never names a published capability"
        );
        assert_eq!(view.approved_by, None);
    }
}
