mod agent_auth_observations;
mod agent_control_descriptors;
mod agent_credential_submissions;
mod agent_registry_cache;
mod artifacts;
mod automation_admission;
mod automation_host;
mod backup;
mod blob;
mod capability_dispatch;
mod context_attachments;
mod context_document_purge;
mod conversations;
mod coworkers;
mod delegation_failover;
mod delegation_profiles;
mod delegation_results;
mod dependencies;
mod discover;
mod effect_evidence;
mod environments;
mod invocations;
mod lead_failover_choice_request;
mod lead_handoff_boundary;
mod needs_you;
mod notification;
mod pending_plan_proposals;
mod workspace_access;
pub use notification::{NotificationDeliverySettlement, NotificationEventContext};
mod rich_presentations;
pub use rich_presentations::SqliteRichPresentationStore;
#[cfg(test)]
mod agent_binding_tests;
#[cfg(test)]
mod backup_table_map_tests;
#[cfg(test)]
mod pending_plan_proposal_tests;
#[cfg(test)]
mod context_document_migration_tests;
#[cfg(test)]
mod context_document_purge_tests;
#[cfg(test)]
mod delegation_result_migration_tests;
mod execution;
mod goals;
#[cfg(test)]
mod invocation_dispatch_migration_tests;
mod os_key_provider;
mod os_principal_binding;
pub mod rag_retrieval;
#[cfg(test)]
mod rag_retrieval_tests;
#[cfg(test)]
mod resource_edge_migration_tests;
#[cfg(test)]
mod resource_edge_tests;
mod resource_edges;
mod resource_index;
mod routines;
mod runtime_identity;
pub mod search_sidecar;
mod skill;
#[cfg(test)]
mod skill_tests;
mod suggestions;
mod connections;
mod trust;
mod task_control;
mod user_request_details;
mod user_request_resolutions;
mod verification_runs;
mod workspace_archive;
mod workspace_root_cleanup;
#[cfg(all(test, unix))]
mod workspace_root_lifecycle_tests;
#[cfg(test)]
mod workspace_root_membership_migration_tests;
#[cfg(all(test, unix))]
mod workspace_root_scan_tests;

pub use automation_host::{
    AutomationHealthFacts, AutomationHostContext, DueSchedule, OccurrencePageItem,
    SkippedOccurrence, SqliteAutomationHostStore, TriggerHostWorkspace,
};
pub use backup::{
    BackupCreateRequest, BackupPassphrase, LocalBackupService, MINIMUM_SUPPORTED_SCHEMA_VERSION,
};
pub use blob::{FileBlobStore, WorkspaceBlobKey, WorkspaceBlobKeyProvider};
pub use capability_dispatch::SqliteCapabilityDispatchStore;
pub use conversations::SqliteConversationStore;
pub use coworkers::{
    AutomationPage, AutomationRevisionPage, CoworkerEventContext, CoworkerPage, SqliteCoworkerStore,
};
pub use delegation_profiles::{
    DelegationProfileEventContext, DelegationProfilePage, DelegationProfilePerformanceSample,
    DelegationProfileRevisionPage, SqliteDelegationProfileStore,
};
pub use delegation_results::SqliteDelegationResultStore;
pub use discover::{
    DiscoverCatalogPage, DiscoverProviderStatus, PACKAGE_SERVICE_NOT_QUALIFIED, SqliteDiscoverStore,
};
pub use effect_evidence::SqliteEffectEvidenceStore;
pub use environments::SqliteEnvironmentStore;
pub use execution::SqliteStepAttemptStore;
pub use goals::{GoalEventContext, GoalPage, SqliteGoalStore};
pub use invocations::SqliteCapabilityInvocationStore;
pub use lead_failover_choice_request::{
    LeadFailoverChoiceRequestCommit, LeadFailoverChoiceRequestReceipt,
};
pub use os_key_provider::OsWorkspaceBlobKeyProvider;
pub use os_principal_binding::{
    OsRuntimePrincipalBindingProvider, RuntimeOsPlatform, RuntimeOsPrincipal,
    RuntimeOsPrincipalBinding, RuntimeOsPrincipalIdentity, UnixPrincipalId,
};
pub use resource_index::is_allowlisted_text;
pub use routines::{
    RoutineEventContext, RoutineHealthFacts, RoutinePage, RoutineRevisionPage, RoutineTaskOutcome,
    SqliteRoutineStore,
};
pub use runtime_identity::OsRuntimeDeviceIdentityProvider;
pub use skill::{
    AppFrameCreateRequest, CommittedAppFrame, CommittedDemonstrationSession, CommittedSkill,
    CommittedSkillProposal, DemonstrationAppendOutcome, DemonstrationAppendRequest,
    DemonstrationCreateRequest, DemonstrationSessionPage, DemonstrationTransition,
    DemonstrationTransitionRequest, SkillEventContext, SkillMutationRequest, SkillPage,
    SkillProposalCreateRequest, SkillProposalPage, SkillProposalReviewRequest, SqliteSkillStore,
};
pub use suggestions::{SqliteSuggestionStore, SuggestionEventContext, SuggestionReadError};
pub use connections::{
    AuthAttemptPurpose, AuthAttemptRecord, AuthAttemptState, ConnectionProjection,
    DisconnectedConnection, SqliteConnectionStore, StagedSecretCleanupTarget,
    StoredConnectorReadGrant,
};
pub use trust::{KeystoreAvailability, OsSecretStore, SecretResolver, SqliteApprovalStore};
pub use pending_plan_proposals::{PendingPlanProposalLookup, SqlitePendingPlanProposalStore};
pub use user_request_resolutions::SqliteUserRequestResolutionStore;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rusqlite::{
    Connection, ErrorCode, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, RwLock, Weak,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use storage_core::{
    ActivateAttemptExecutionSession, ActivateConversationAgentSession, ActivateTaskPlanningSession,
    AgentBindingCreateRequest, AgentBindingDisableRequest, AgentBindingEnableRequest,
    AgentBindingRecord, AgentCatalogStore, AgentEndpointRecord, AgentEndpointViewRecord,
    AgentHostInstanceRecord, AgentHostStore, AgentProfileRecord, AgentProfileViewRecord,
    AgentSessionRecord, AgentSessionStore, AggregateStateRef, AttemptRecord,
    AutomationTaskAdmission, BlobPurpose, BlobRef, BlobStore, CommittedAgentBinding,
    CommittedAgentSession, CommittedAttemptExecutionActivation, CommittedContextDocumentStatus,
    CommittedConversationActivation, CommittedPlanningActivation, CommittedResource,
    CommittedResourceUpload, CommittedTaskLeadHandoff, CommittedTaskSpecRevision,
    CommittedWorkspace, CommittedWorkspaceInstructionRevision, CommittedWorkspaceRoot,
    CommittedWorkspaceRootRevalidation, CommittedWorkspaceRootStatus, ContextDocumentOwnerStatus,
    ContextDocumentStatusCommand, ContextDocumentStatusStore, ConversationAgentSessionStart,
    DeviceIdentityRecord, DomainEvent, EventDraft, EventStore, IdempotentWorkspaceStore,
    LocalAgentEndpointBindingRecord, LocalRuntimeLifecycleSnapshot,
    LocalRuntimeWorkspaceBindingLookup, LocalRuntimeWorkspaceEnrollmentRequest,
    MAX_WORKSPACE_EVENT_REPLAY_PAGE_SIZE, MAX_WORKSPACE_ROOT_SCAN_ENTRIES,
    MarkStartingAgentSessionLost, MarkStartingConversationAgentSessionLost, PinnedResourceRef,
    PlanAcceptance, PlanAcceptanceCommit, PlanRevisionRecord, PreparedResourceTextIndex,
    ReplicationPolicy, ResourceDependencyPageRequest, ResourceDependencyViewRecord,
    ResourceLocationRecord, ResourceLocationViewRecord, ResourceRecord, ResourceRevisionRecord,
    ResourceSearchRecord, ResourceStore, ResourceSummary, ResourceTextIndexRebuildOutcome,
    ResourceTextIndexRebuildRequest, ResourceTextIndexRebuildResult, ResourceTextIndexSkipReason,
    ResourceTextSearchPage, ResourceTextSearchPosition, ResourceUploadChunkInput,
    ResourceUploadChunkReceiptRequest, ResourceUploadSessionRecord, ResourceUploadState,
    ResourceUploadStore, RootObservationScanStatus, RuntimeCapabilityHostPageRequest,
    RuntimeCapabilityHostRecord, RuntimeCapabilityRef, RuntimeIncarnationLocalObservationRecord,
    RuntimeIncarnationRecord, RuntimeIncarnationStateUpdate, RuntimeLifecycleStore,
    RuntimeOfferPageRequest, RuntimeOfferRecord, RuntimeRecord, RuntimeStopObservation,
    RuntimeWorkspaceBindingRecord, RuntimeWorkspaceBindingStore, StateStore, StepRecord,
    StoreError, StoredResourceContent, TaskAggregateSnapshot, TaskCreateCommit,
    TaskLeadHandoffCommit, TaskPlanningSessionStart, PlanningIsolationAdmissionProof,
    TaskRecord, TaskSpecRevisionCommit,
    TaskSpecRevisionRecord, TaskStore, TaskSummaryRecord, TaskView, Workspace,
    WorkspaceCreateRequest, WorkspaceEventReplayEntry, WorkspaceEventReplayPage,
    WorkspaceInstructionRevisionRecord, WorkspaceRootCreateCommit, WorkspaceRootObservationBatch,
    WorkspaceRootRecord, WorkspaceRootResumeCommit, WorkspaceRootRevalidationBindings,
    WorkspaceRootRevalidationCandidate, WorkspaceRootRevalidationCommit,
    WorkspaceRootRevalidationFailure, WorkspaceRootScanCandidate, WorkspaceRootScanCommit,
    WorkspaceRootScanResult, WorkspaceRootScanStatus, WorkspaceRootStatusAction,
    WorkspaceRootStatusCommit, WorkspaceRootStore,
};

#[cfg(unix)]
const MAX_WORKSPACE_ROOT_PATH_BYTES: usize = 32 * 1024;
const MAX_WORKSPACE_ROOT_ENCODED_LOCATOR_BYTES: usize = 44 * 1024;
const WINDOWS_WORKSPACE_ROOT_LOCATOR_PREFIX: &str = "windows-path-u16le-b64:";
const MAX_WINDOWS_WORKSPACE_ROOT_PATH_UNITS: usize = 16_896;
const MAX_SHARED_IDEMPOTENCY_KEY_BYTES: usize = 200;

/// Shared HTTP mutation keys are bounded by the canonical Operator contract.
/// IPC frame correlation IDs have a separate 128-byte transport limit.
pub(crate) fn valid_shared_idempotency_key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_SHARED_IDEMPOTENCY_KEY_BYTES
        && value.bytes().all(|byte| byte.is_ascii_graphic())
}
use time::{OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};

const SQLITE_V1_DDL: &str = include_str!("../../../docs/schemas/sqlite-v1.sql");
const SQLITE_V2_DDL: &str = include_str!("../../../docs/schemas/sqlite-v2.sql");
const SQLITE_V3_DDL: &str = include_str!("../../../docs/schemas/sqlite-v3.sql");
const SQLITE_V4_DDL: &str = include_str!("../../../docs/schemas/sqlite-v4.sql");
const SQLITE_V5_DDL: &str = include_str!("../../../docs/schemas/sqlite-v5.sql");
const SQLITE_V6_DDL: &str = include_str!("../../../docs/schemas/sqlite-v6.sql");
const SQLITE_V7_DDL: &str = include_str!("../../../docs/schemas/sqlite-v7.sql");
const SQLITE_V8_DDL: &str = include_str!("../../../docs/schemas/sqlite-v8.sql");
const SQLITE_V9_DDL: &str = include_str!("../../../docs/schemas/sqlite-v9.sql");
const SQLITE_V10_DDL: &str = include_str!("../../../docs/schemas/sqlite-v10.sql");
const SQLITE_V11_DDL: &str = include_str!("../../../docs/schemas/sqlite-v11.sql");
const SQLITE_V12_DDL: &str = include_str!("../../../docs/schemas/sqlite-v12.sql");
const SQLITE_V13_DDL: &str = include_str!("../../../docs/schemas/sqlite-v13.sql");
const SQLITE_V14_DDL: &str = include_str!("../../../docs/schemas/sqlite-v14.sql");
const SQLITE_V15_DDL: &str = include_str!("../../../docs/schemas/sqlite-v15.sql");
const SQLITE_V16_DDL: &str = include_str!("../../../docs/schemas/sqlite-v16.sql");
const SQLITE_V17_DDL: &str = include_str!("../../../docs/schemas/sqlite-v17.sql");
const SQLITE_V18_DDL: &str = include_str!("../../../docs/schemas/sqlite-v18.sql");
const SQLITE_V19_DDL: &str = include_str!("../../../docs/schemas/sqlite-v19.sql");
const SQLITE_V20_DDL: &str = include_str!("../../../docs/schemas/sqlite-v20.sql");
const SQLITE_V21_DDL: &str = include_str!("../../../docs/schemas/sqlite-v21.sql");
const SQLITE_V22_DDL: &str = include_str!("../../../docs/schemas/sqlite-v22.sql");
const SQLITE_V23_DDL: &str = include_str!("../../../docs/schemas/sqlite-v23.sql");
const SQLITE_V24_DDL: &str = include_str!("../../../docs/schemas/sqlite-v24.sql");
const SQLITE_V25_DDL: &str = include_str!("../../../docs/schemas/sqlite-v25.sql");
const SQLITE_V26_DDL: &str = include_str!("../../../docs/schemas/sqlite-v26.sql");
const SQLITE_V27_DDL: &str = include_str!("../../../docs/schemas/sqlite-v27.sql");
const SQLITE_V28_DDL: &str = include_str!("../../../docs/schemas/sqlite-v28.sql");
const SQLITE_V29_DDL: &str = include_str!("../../../docs/schemas/sqlite-v29.sql");
const SQLITE_V30_DDL: &str = include_str!("../../../docs/schemas/sqlite-v30.sql");
const SQLITE_V31_DDL: &str = include_str!("../../../docs/schemas/sqlite-v31.sql");
const SQLITE_V32_DDL: &str = include_str!("../../../docs/schemas/sqlite-v32.sql");
const SQLITE_V33_DDL: &str = include_str!("../../../docs/schemas/sqlite-v33.sql");
const SQLITE_V34_DDL: &str = include_str!("../../../docs/schemas/sqlite-v34.sql");
const SQLITE_V35_DDL: &str = include_str!("../../../docs/schemas/sqlite-v35.sql");
const SQLITE_V36_DDL: &str = include_str!("../../../docs/schemas/sqlite-v36.sql");
const SQLITE_V37_DDL: &str = include_str!("../../../docs/schemas/sqlite-v37.sql");
const SQLITE_V38_DDL: &str = include_str!("../../../docs/schemas/sqlite-v38.sql");
const SQLITE_V39_DDL: &str = include_str!("../../../docs/schemas/sqlite-v39.sql");
const SQLITE_V40_DDL: &str = include_str!("../../../docs/schemas/sqlite-v40.sql");
const SQLITE_V41_DDL: &str = include_str!("../../../docs/schemas/sqlite-v41.sql");
const SQLITE_V42_DDL: &str = include_str!("../../../docs/schemas/sqlite-v42.sql");
const SQLITE_V43_DDL: &str = include_str!("../../../docs/schemas/sqlite-v43.sql");
const SQLITE_V44_DDL: &str = include_str!("../../../docs/schemas/sqlite-v44.sql");
const SQLITE_V45_DDL: &str = include_str!("../../../docs/schemas/sqlite-v45.sql");
const SQLITE_V46_DDL: &str = include_str!("../../../docs/schemas/sqlite-v46.sql");
const SCHEMA_VERSION: i64 = 46;
const V3_SCHEMA_VERSION: i64 = 3;
const V4_SCHEMA_VERSION: i64 = 4;
const V5_SCHEMA_VERSION: i64 = 5;
const V6_SCHEMA_VERSION: i64 = 6;
const V7_SCHEMA_VERSION: i64 = 7;
const V8_SCHEMA_VERSION: i64 = 8;
const V9_SCHEMA_VERSION: i64 = 9;
const V10_SCHEMA_VERSION: i64 = 10;
const V11_SCHEMA_VERSION: i64 = 11;
const V12_SCHEMA_VERSION: i64 = 12;
const V13_SCHEMA_VERSION: i64 = 13;
const V14_SCHEMA_VERSION: i64 = 14;
const V15_SCHEMA_VERSION: i64 = 15;
const V16_SCHEMA_VERSION: i64 = 16;
const V17_SCHEMA_VERSION: i64 = 17;
const V18_SCHEMA_VERSION: i64 = 18;
const V19_SCHEMA_VERSION: i64 = 19;
const V20_SCHEMA_VERSION: i64 = 20;
const V21_SCHEMA_VERSION: i64 = 21;
const V22_SCHEMA_VERSION: i64 = 22;
const V23_SCHEMA_VERSION: i64 = 23;
const V24_SCHEMA_VERSION: i64 = 24;
const V25_SCHEMA_VERSION: i64 = 25;
const V26_SCHEMA_VERSION: i64 = 26;
const V27_SCHEMA_VERSION: i64 = 27;
const V28_SCHEMA_VERSION: i64 = 28;
const V29_SCHEMA_VERSION: i64 = 29;
const V30_SCHEMA_VERSION: i64 = 30;
const V31_SCHEMA_VERSION: i64 = 31;
const V32_SCHEMA_VERSION: i64 = 32;
const V33_SCHEMA_VERSION: i64 = 33;
const V34_SCHEMA_VERSION: i64 = 34;
const V35_SCHEMA_VERSION: i64 = 35;
const V36_SCHEMA_VERSION: i64 = 36;
const V37_SCHEMA_VERSION: i64 = 37;
const V38_SCHEMA_VERSION: i64 = 38;
const V39_SCHEMA_VERSION: i64 = 39;
const V40_SCHEMA_VERSION: i64 = 40;
const V41_SCHEMA_VERSION: i64 = 41;
const V42_SCHEMA_VERSION: i64 = 42;
const V43_SCHEMA_VERSION: i64 = 43;
const V44_SCHEMA_VERSION: i64 = 44;
const V45_SCHEMA_VERSION: i64 = 45;
const V46_SCHEMA_VERSION: i64 = 46;

/// Fail closed unless Runtime passed a structural IsolationAttestation proof that
/// matches the planning session identity and reports all four dimensions ENFORCED
/// and unexpired. Attestation bytes stay Runtime-local; this only checks the proof.
fn require_task_planning_isolation_admission(
    proof: Option<&PlanningIsolationAdmissionProof>,
    workspace_id: &str,
    task_id: &str,
    runtime_id: &str,
    runtime_incarnation_id: &str,
) -> Result<(), StoreError> {
    let Some(proof) = proof else {
        return Err(StoreError::Invalid(
            "TASK_PLANNING_ISOLATION_UNAVAILABLE".to_owned(),
        ));
    };
    if proof.environment_id.trim().is_empty()
        || proof.workspace_id != workspace_id
        || proof.task_id != task_id
        || proof.runtime_id != runtime_id
        || proof.runtime_incarnation_id != runtime_incarnation_id
        || proof.filesystem_enforcement != "ENFORCED"
        || proof.process_tree_enforcement != "ENFORCED"
        || proof.network_enforcement != "ENFORCED"
        || proof.resource_limit_enforcement != "ENFORCED"
        || proof.evaluated_at_ms < proof.observed_at_ms
        || proof.evaluated_at_ms >= proof.expires_at_ms
    {
        return Err(StoreError::Invalid(
            "TASK_PLANNING_ISOLATION_UNAVAILABLE".to_owned(),
        ));
    }
    Ok(())
}
const V1_MIGRATION_NAME: &str = "baseline_v1";
const V2_MIGRATION_NAME: &str = "resource_upload_lifecycle_v2";
const V3_MIGRATION_NAME: &str = "runtime_workspace_bindings_v3";
const V4_MIGRATION_NAME: &str = "installation_scoped_runtimes_v4";
const V5_MIGRATION_NAME: &str = "immutable_task_plan_records_v5";
const V6_MIGRATION_NAME: &str = "resource_location_unavailable_v6";
const V7_MIGRATION_NAME: &str = "encrypted_resource_text_index_v7";
const V8_MIGRATION_NAME: &str = "immutable_routine_revisions_v8";
const V9_MIGRATION_NAME: &str = "effect_evidence_guards_v9";
const V10_MIGRATION_NAME: &str = "goal_artifact_revision_links_v10";
const V11_MIGRATION_NAME: &str = "automation_occurrence_aggregate_revision_v11";
const V12_MIGRATION_NAME: &str = "rich_presentation_optional_v12";
const V13_MIGRATION_NAME: &str = "environment_identity_immutable_v13";
const V14_MIGRATION_NAME: &str = "trust_policy_decision_audit_v14";
const V15_MIGRATION_NAME: &str = "invocation_transition_guards_v15";
const V16_MIGRATION_NAME: &str = "agent_registry_v16";
const V17_MIGRATION_NAME: &str = "resource_content_blob_registry_v17";
const V18_MIGRATION_NAME: &str = "resource_upload_chunk_purge_registry_v18";
const V19_MIGRATION_NAME: &str = "resource_index_blob_registry_v19";
const V20_MIGRATION_NAME: &str = "verification_run_lifecycle_v20";
const V21_MIGRATION_NAME: &str = "workspace_root_observations_v21";
const V22_MIGRATION_NAME: &str = "verification_run_evidence_binding_v22";
const V23_MIGRATION_NAME: &str = "workspace_root_file_membership_cleanup_v23";
const V24_MIGRATION_NAME: &str = "immutable_delegation_results_v24";
const V25_MIGRATION_NAME: &str = "immutable_resource_edges_v25";
const V26_MIGRATION_NAME: &str = "invocation_dispatch_admission_v26";
const V27_MIGRATION_NAME: &str = "automation_test_runs_v27";
const V28_MIGRATION_NAME: &str = "workspace_delegation_settings_v28";
const V29_MIGRATION_NAME: &str = "conversation_durable_turn_v29";
const V30_MIGRATION_NAME: &str = "conversation_turn_activity_v30";
const V31_MIGRATION_NAME: &str = "conversation_history_state_v31";
const V32_MIGRATION_NAME: &str = "conversation_coedit_v32";
const V33_MIGRATION_NAME: &str = "task_session_environment_binding_v33";
const V34_MIGRATION_NAME: &str = "resolved_task_delegation_policy_snapshot_v34";
const V35_MIGRATION_NAME: &str = "agent_auth_observations_v35";
const V36_MIGRATION_NAME: &str = "agent_credential_submission_receipts_v36";
const V37_MIGRATION_NAME: &str = "connection_auth_attempts_v37";
const V38_MIGRATION_NAME: &str = "connector_read_invocation_dispatch_v38";
const V39_MIGRATION_NAME: &str = "context_attachments_retrieval_receipts_v39";
const V40_MIGRATION_NAME: &str = "artifact_conversation_origin_export_receipts_v40";
const V41_MIGRATION_NAME: &str = "pending_plan_proposals_v41";
const V42_MIGRATION_NAME: &str = "verifier_evidence_admission_v42";
const V43_MIGRATION_NAME: &str = "task_control_storage_v43";
const V44_MIGRATION_NAME: &str = "conversation_purge_storage_v44";
const V45_MIGRATION_NAME: &str = "conversation_search_storage_v45";
const V46_MIGRATION_NAME: &str = "byoa_next_gen_superset_v46";
#[cfg(test)]
const MIGRATION_NAME: &str = V1_MIGRATION_NAME; // version-one compatibility for schema baseline assertions
const STATE_MEDIA_TYPE: &str = "application/vnd.litecowork.aggregate-state+json";
const TASK_STATE_MEDIA_TYPE: &str = "application/vnd.litecowork.task+json";

type ResourceUploadChunkRow = (u64, BlobRef, String, u64);
type ResourceUploadSessionRow = (
    String,
    String,
    String,
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
    String,
    String,
    String,
    String,
    i64,
    i64,
    i64,
);
type FileIdentityBindingRow = (
    String,
    String,
    Option<String>,
    String,
    Option<String>,
    String,
    String,
);
type RevalidationFileIdentityBindingRow = (
    String,
    Option<String>,
    String,
    Option<String>,
    String,
    String,
    String,
    String,
);
type WorkspaceRootRow = (
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    i64,
);
type ResourceLocationRow = (
    String,
    String,
    String,
    String,
    String,
    i64,
    Option<String>,
    Option<String>,
    String,
);
type ResourceRecordRow = (
    String,
    String,
    Option<String>,
    String,
    Option<String>,
    String,
    String,
    String,
    String,
    i64,
);
type RuntimeWorkspaceBindingRow = (
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    i64,
);
type RuntimeRegistrationRow = (Option<String>, String, String, String, Option<String>);

#[derive(Clone, Debug)]
pub struct SqliteConfig {
    pub writer_queue_capacity: usize,
    pub busy_timeout: Duration,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SqliteWriterMetricsSnapshot {
    /// Public storage commands submitted, including callers waiting for queue capacity.
    pub outstanding_commands: u64,
    /// Maximum simultaneous submitted commands observed since this adapter opened.
    pub outstanding_commands_peak: u64,
    /// Total elapsed time inside bounded-channel `send` calls, in nanoseconds.
    pub send_wait_nanos_total: u64,
    /// Maximum elapsed time inside one bounded-channel `send` call, in nanoseconds.
    pub send_wait_nanos_max: u64,
}

#[derive(Default)]
struct SqliteWriterMetrics {
    outstanding_commands: AtomicU64,
    outstanding_commands_peak: AtomicU64,
    send_wait_nanos_total: AtomicU64,
    send_wait_nanos_max: AtomicU64,
}

impl Default for SqliteConfig {
    fn default() -> Self {
        Self {
            writer_queue_capacity: 64,
            busy_timeout: Duration::from_secs(5),
        }
    }
}

#[derive(Clone)]
pub struct SqliteWorkspaceStore {
    inner: Arc<Inner>,
}

/// Local desktop storage composition using the OS credential store for blob keys.
/// The event/projection store and immutable blob store share one private state root.
pub struct LocalWorkspaceStorage {
    pub store: SqliteWorkspaceStore,
    pub blobs: Arc<dyn BlobStore>,
}

impl LocalWorkspaceStorage {
    pub fn open(
        state_directory: impl AsRef<Path>,
        config: SqliteConfig,
    ) -> Result<Self, StoreError> {
        let state_directory = state_directory.as_ref();
        let blob_root = state_directory.join("blobs");
        let blobs: Arc<dyn BlobStore> =
            Arc::new(FileBlobStore::new(blob_root, OsWorkspaceBlobKeyProvider));
        let store = SqliteWorkspaceStore::open(
            state_directory.join("litecowork.sqlite3"),
            Arc::clone(&blobs),
            config,
        )?;
        Ok(Self { store, blobs })
    }
}

struct Inner {
    sender: SyncSender<Command>,
    join: Mutex<Option<JoinHandle<()>>>,
    blobs: Arc<dyn BlobStore>,
    database_path: PathBuf,
    writer_metrics: SqliteWriterMetrics,
}

type ResourceUploadBlobOperationLockKey = (PathBuf, String, String);
type ResourceUploadBlobOperationLockRegistry =
    HashMap<ResourceUploadBlobOperationLockKey, Weak<Mutex<()>>>;
type ResourceUploadSessionLockKey = (PathBuf, String, String);
type ResourceUploadSessionLockRegistry = HashMap<ResourceUploadSessionLockKey, Weak<RwLock<()>>>;
type CreateRequestLockKey = (PathBuf, String, String);
type CreateRequestLockRegistry = HashMap<CreateRequestLockKey, Weak<Mutex<()>>>;
type ResourceIndexWriteLockKey = (PathBuf, String);
type ResourceIndexWriteLockRegistry = HashMap<ResourceIndexWriteLockKey, Weak<Mutex<()>>>;
type ResourceIndexSnapshotOperationLockKey = (PathBuf, String, String);
type ResourceIndexSnapshotOperationLockRegistry =
    HashMap<ResourceIndexSnapshotOperationLockKey, Weak<Mutex<()>>>;
type ResourceContentBlobOperationLockKey = (PathBuf, String, String);
type ResourceContentBlobOperationLockRegistry =
    HashMap<ResourceContentBlobOperationLockKey, Weak<Mutex<()>>>;
#[cfg(test)]
type ResourceIndexWriteContentionObserverRegistry =
    HashMap<ResourceIndexWriteLockKey, SyncSender<()>>;

static CREATE_REQUEST_LOCKS: OnceLock<Mutex<CreateRequestLockRegistry>> = OnceLock::new();
static RESOURCE_INDEX_WRITE_LOCKS: OnceLock<Mutex<ResourceIndexWriteLockRegistry>> =
    OnceLock::new();
static RESOURCE_INDEX_SNAPSHOT_OPERATION_LOCKS: OnceLock<
    Mutex<ResourceIndexSnapshotOperationLockRegistry>,
> = OnceLock::new();
static RESOURCE_CONTENT_BLOB_OPERATION_LOCKS: OnceLock<
    Mutex<ResourceContentBlobOperationLockRegistry>,
> = OnceLock::new();
static RESOURCE_UPLOAD_BLOB_OPERATION_LOCKS: OnceLock<
    Mutex<ResourceUploadBlobOperationLockRegistry>,
> = OnceLock::new();
static RESOURCE_UPLOAD_SESSION_LOCKS: OnceLock<Mutex<ResourceUploadSessionLockRegistry>> =
    OnceLock::new();
#[cfg(test)]
static RESOURCE_INDEX_WRITE_CONTENTION_OBSERVERS: OnceLock<
    Mutex<ResourceIndexWriteContentionObserverRegistry>,
> = OnceLock::new();

include!("lib_parts/part01.rs");
include!("lib_parts/part02.rs");
include!("lib_parts/part03.rs");
include!("lib_parts/part04.rs");
include!("lib_parts/part05.rs");
include!("lib_parts/part06.rs");
include!("lib_parts/part07.rs");
include!("lib_parts/part08.rs");
include!("lib_parts/part09.rs");
include!("lib_parts/part10.rs");
include!("lib_parts/part11.rs");
include!("lib_parts/part12.rs");
include!("lib_parts/part13.rs");
include!("lib_parts/part14.rs");
include!("lib_parts/part15.rs");
include!("lib_parts/part16.rs");
include!("lib_parts/writer_loop.rs");

include!("lib_parts/part17.rs");
include!("lib_parts/part18.rs");
include!("lib_parts/part19.rs");
