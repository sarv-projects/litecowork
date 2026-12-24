#[path = "conversation_coedit_tests.rs"]
mod conversation_coedit_tests;
#[path = "conversation_history_tests.rs"]
mod conversation_history_tests;
#[path = "conversation_search_tests.rs"]
mod conversation_search_tests;
#[path = "conversation_turn_tests.rs"]
mod conversation_turn_tests;
#[path = "context_attachment_tests.rs"]
mod context_attachment_tests;
#[path = "task_control_tests.rs"]
mod task_control_tests;
#[path = "invocation_tests.rs"]
mod invocation_tests;
#[path = "needs_you_tests.rs"]
mod needs_you_tests;
#[path = "notification_tests.rs"]
mod notification_tests;
#[path = "resource_upload_gc_tests.rs"]
mod resource_upload_gc_tests;
#[path = "rich_presentation_tests.rs"]
mod rich_presentation_tests;
#[path = "runtime_binding_tests.rs"]
mod runtime_binding_tests;
#[path = "runtime_capability_host_tests.rs"]
mod runtime_capability_host_tests;
#[path = "runtime_lifecycle_tests.rs"]
mod runtime_lifecycle_tests;
#[path = "runtime_offer_tests.rs"]
mod runtime_offer_tests;
#[path = "task_lead_handoff_tests.rs"]
mod task_lead_handoff_tests;
#[path = "workspace_archive_tests.rs"]
mod workspace_archive_tests;
#[path = "workspace_instruction_tests.rs"]
mod workspace_instruction_tests;
#[path = "writer_shutdown_tests.rs"]
mod writer_shutdown_tests;
use super::*;
#[path = "artifact_create_tests.rs"]
mod artifact_create_tests;
#[path = "artifact_tests.rs"]
mod artifact_tests;
#[path = "automation_host_tests.rs"]
mod automation_host_tests;
#[path = "automation_test_run_tests.rs"]
mod automation_test_run_tests;
#[path = "coworker_tests.rs"]
mod coworker_tests;
#[path = "delegation_profile_tests.rs"]
mod delegation_profile_tests;
#[path = "environment_tests.rs"]
mod environment_tests;
#[path = "evidence_run_binding_migration_tests.rs"]
mod evidence_run_binding_migration_tests;
#[path = "goal_tests.rs"]
mod goal_tests;
#[path = "routine_admission_tests.rs"]
mod routine_admission_tests;
#[path = "routine_tests.rs"]
mod routine_tests;
use domain_workspace::{
    ChangeReplicationPolicy, CreateWorkspace, EventContext, ResourceService,
    SetContextDocumentStatus, WorkspaceService,
};
use rusqlite::Connection;
use std::sync::Barrier;
use storage_core::{
    ActivateTaskPlanningSession, AgentSessionRecord, AggregateStateRef, BlobPurpose, BlobRef,
    CommittedWorkspace, DispatchAdmissionBlocker, EffectEvidenceEventContext, EffectEvidenceStore,
    EffectTransitionMetadata, EventDraft, PlanningIsolationAdmissionProof, ReplicationPolicy,
    StoreError, TaskPlanningSessionStart, TransitionEffectCommit, Workspace,
};
use zeroize::Zeroizing;

include!("tests_parts/part1.rs");
include!("tests_parts/part2.rs");
include!("tests_parts/part3.rs");
include!("tests_parts/part4.rs");
include!("tests_parts/part5.rs");
