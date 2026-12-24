use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;

mod execution;
pub use execution::{
    AdmitStepAttempt, AttemptAdmissionChecks, AttemptAdmissionEvents, AttemptBudgetAdmission,
    BeginStepVerificationCommit, CommittedBeginStepVerification, CompleteVerifyingTaskCommit,
    CommittedCompleteVerifyingTask,
    AttemptBudgetReservationRecord, AttemptRecord, AttemptState, CommittedExecutionLeaseMutation,
    CommittedStepAttempt, ExecutionBudgetReservationState, ExecutionBudgetScope, ExecutionCheck,
    ExecutionEventContext, ExecutionLeaseCommand, ExecutionLeaseMutationSnapshot,
    ExecutionLeaseRecord, ExecutionLeaseState, ExpireExecutionLease, ExpiredAttemptEvents,
    ExpiredExecutionLeaseCandidate, LeaseReleasePhase, ReleaseExecutionLease, RenewExecutionLease,
    StepAttemptAdmissionSnapshot, StepAttemptStore,
};

mod agent_descriptor;
pub use agent_descriptor::{
    AGENT_CONTROL_DESCRIPTOR_MAX_BYTES, AGENT_CONTROL_DESCRIPTOR_TTL_SECONDS,
    AGENT_DESCRIPTOR_PROBES_PER_MINUTE, AgentControlDescriptorRecord, AgentDescriptorGate,
    AgentDescriptorStore, validate_agent_control_descriptor_record,
};
mod agent_auth_observations;
pub use agent_auth_observations::{
    AgentAuthObservationKey, AgentAuthObservationRecord, AgentAuthObservationReservation,
    AgentAuthObservationScope, AgentAuthObservationState, AgentAuthObservationStore,
    validate_agent_auth_observation_key, validate_agent_auth_observation_scope,
};
mod agent_credential_submissions;
pub use agent_credential_submissions::{
    AGENT_CREDENTIAL_IDEMPOTENCY_DIGEST_PREFIX, AGENT_CREDENTIAL_RECEIPT_ID_MAX_BYTES,
    AGENT_CREDENTIAL_RECEIPT_SLOT_MAX_BYTES, AGENT_CREDENTIAL_REQUEST_FINGERPRINT_PREFIX,
    AGENT_CREDENTIAL_SECRET_REF_PREFIX, AgentCredentialSubmissionKey,
    AgentCredentialSubmissionReceipt, AgentCredentialSubmissionReservation,
    AgentCredentialSubmissionReservationOutcome, AgentCredentialSubmissionState,
    AgentCredentialSubmissionStore, validate_agent_credential_submission_key,
    validate_agent_credential_submission_reservation,
    validate_agent_credential_submission_settlement, validate_secret_ref_id,
};

mod agent_registry_cache;
pub use agent_registry_cache::{
    AGENT_REGISTRY_CACHE_MAX_ENTRIES, AGENT_REGISTRY_CACHE_MAX_SNAPSHOT_BYTES,
    AgentRegistryCacheEntry, AgentRegistryCacheSnapshot, AgentRegistryCacheStore,
    validate_agent_registry_cache_snapshot,
};

mod delegation_admission;
pub use delegation_admission::{
    ChildAttemptAdmissionBlocker, ChildAttemptAdmissionProofs, ChildAttemptAdmissionSnapshot,
    DelegationProfileAdmissionProjection, first_unproven_child_admission_gate,
    unproven_child_admission_gates,
};

mod coworker_learning;
pub use coworker_learning::{
    CoworkerLearningPolicy, LEARNING_PAYLOAD_PREVIEW_MAX_BYTES, LEARNING_REASON_CODE_MAX,
    LearningCandidate, LearningCandidateKind, LearningCandidateState, LearningCertainty,
    LearningConflict, LearningConversationClass, LearningDisposition, LearningEvaluation,
    LearningEvaluationContext, LearningMemoryClass, LearningMemoryMode, LearningMemoryScope,
    LearningNotificationMode, LearningReviewMode, LearningSensitivity, LearningSourceChannel,
    LearningSourceKind, MemoryCandidatePayload, MemoryComparison, MemoryRecordMetadata,
    RedactionReport, SensitiveFinding, SensitiveFindingKind, classify_learning_conflict,
    evaluate_learning_candidate, learning_candidate_event_payload, normalize_learning_text,
    normalized_learning_value, normalized_memory_key, redact_sensitive_content,
};

mod discover;
pub use discover::{
    AuthRecipeDescriptor, AuthRecipeKind, CONNECTOR_MAX_ACTIONS, CONNECTOR_MAX_AUTH_RECIPES,
    CONNECTOR_MAX_TRIGGERS, ConnectorActionDescriptor, ConnectorIdempotency,
    ConnectorOperationClass, ConnectorPackageManifest, ConnectorTriggerDescriptor,
    DiscoverAuthState, DiscoverAvailability, DiscoverCapabilitySummary, DiscoverCatalogEntry,
    DiscoverCatalogEntryDetail, DiscoverCompatibility, DiscoverEntryKind, DiscoverEntrySource,
    DiscoverError, DiscoverInstallState, RedirectPolicy, ScopeRisk, connector_capability_summaries,
    connector_catalog_entry, derive_discover_availability, validate_connector_package_manifest,
};

mod skill;
pub use skill::{
    APP_BRIDGE_MAX_PAYLOAD_BYTES, APP_BRIDGE_METHODS, CAPTURE_MAX_POLICY_ACTIONS,
    CAPTURE_MAX_POLICY_DURATION_MS, CAPTURE_MAX_POLICY_TRACE_BYTES, CaptureDecision,
    CaptureRefusal, DemonstrationAction, DemonstrationCaptureConsent, DemonstrationCapturePolicy,
    DemonstrationSessionRecord, DemonstrationStatus, DemonstrationTrace, McpAppBridgeEnvelope,
    McpAppBridgeRequest, McpAppCsp, McpAppFrameDescriptor, McpAppFramePolicy, McpAppFrameRecord,
    PACKAGE_SERVICE_NOT_QUALIFIED, SKILL_DECLARED_CAPABILITY_MAX, SKILL_DRIFT_BLOCKER_CODE,
    SKILL_MANIFEST_MAX_FILES, SKILL_MANIFEST_MAX_TOTAL_BYTES, SKILL_MAX_REVISIONS,
    SKILL_PLACEHOLDER_MAX, SKILL_SUMMARY_MAX_BYTES, SKILL_TITLE_MAX_BYTES, SensitiveRegionPolicy,
    SkillActivation, SkillActivationGrant, SkillCapabilityRef, SkillDrift, SkillGuardError,
    SkillKind, SkillManifest, SkillManifestKind, SkillManifestResource, SkillOrigin,
    SkillPlaceholder, SkillPlaceholderKind, SkillProposalDecision, SkillProposalDraft,
    SkillProposalRecord, SkillProposalReviewOutcome, SkillProposalReviewer, SkillProposalSource,
    SkillProposalStatus, SkillRecord, SkillRedactionStatus, SkillRedactionSummary, SkillRevision,
    SkillStatus, build_app_frame, derive_skill_proposal_draft, detect_skill_drift,
    evaluate_capture_append, evaluate_skill_activation, evaluate_skill_definition_write,
    evaluate_skill_proposal_review, is_valid_identifier, is_valid_uri, validate_app_bridge_message,
    validate_skill_manifest, validate_skill_revision,
};

mod artifact;
pub use artifact::{
    ArtifactAppendHeads, ArtifactContentRecord, ArtifactCreateStore, ArtifactLibraryAction,
    ArtifactLibraryCommand, ArtifactLibraryWriteStore, ArtifactReadStore, ArtifactRecord,
    ArtifactSource, ArtifactVersionAppendCommit, ArtifactVersionRecord, ArtifactVersionWriteStore,
    CommittedArtifactCreate, CommittedArtifactLibraryCommand, CommittedArtifactVersionAppend,
    ConversationOrigin, CreateArtifact, DependencyInvalidationPageRequest, InvalidationRecord,
};
mod dependency;
pub use dependency::{
    DependencyEdgeRecord, DependencyFreshness, ResourceDependencyPageRequest,
    ResourceDependencyReadStore, ResourceDependencyViewRecord,
};
mod resource_edge;
pub use resource_edge::{
    CommittedDerivedResource, DerivedResourceCreateCommit, ResourceEdgeRecord,
};
mod pending_plan_proposal;
pub use pending_plan_proposal::{
    ConsumePendingPlanProposal, PendingPlanProposalRecord, PendingPlanProposalStore,
};
mod context_attachment;
pub use context_attachment::{
    CitedRevision, ContextAttachmentRecord, ContextAttachmentStore, ContextUsedView,
    ConversationContextAdmission, RETRIEVAL_PROVIDER_LOCAL_LEXICAL, RetrievalOutcome,
    RetrievalReceiptRecord,
};
pub mod task_status;
pub mod task_control;
pub use task_status::{
    SteeringClass, TaskControlCommand, TaskStatus, TaskTransitionError,
    UnknownTaskStatus, task_resume_restore, task_transition,
};
pub use task_control::{
    CommittedTaskControlRequest, ConfirmCancelledCommit, ConfirmPausedCommit, RequestPauseCommit, SteerTaskCommit,
    ResumePacketRecord, ResumeTaskCommit, TaskControlKind, TaskControlRequestRecord,
    TaskControlRequestStatus, TaskControlStore,
};

pub mod conversation;
pub use conversation::{
    AppendOwnerSideNote, CommittedConversation, CommittedConversationFirstTurn,
    CommittedConversationTurn, ConversationCoeditStore, ConversationHistoryStore,
    ConversationMessageRecord, ConversationPage, ConversationRecord, ConversationStatus,
    ConversationStore, ConversationTurnReceipt, ConversationTurnStore, CreateConversationCommit,
    CreateConversationTurnCommit, CreateConversationWithFirstTurnCommit, OwnerControlEventInsert,
    CommittedConversationDeletion, ConversationPurgePlanRecord, ConversationSearchHit, ConversationSearchPage, ConversationSearchStore, ConversationPurgeReceiptRecord, ConversationPurgeStore, DeleteConversation, PendingConversationPurge, PurgeTargetKind, OwnerSideNoteRecord, RenameConversation, ResolvedConversationHost, SetConversationAgentBinding,
    SetConversationArchived,
};

mod effect_evidence;
pub use effect_evidence::{
    AppendEvidenceCommit, CommittedEffect, CommittedEvidence, DispatchAdmissionBlocker,
    EffectEvidenceEventContext, EffectEvidenceStore, EffectFenceBinding, EffectRetryAuthorization,
    EffectRetryBasis, EffectTransitionMetadata, ProposeEffectCommit, TransitionEffectCommit,
};
mod capability_invocation;
pub use capability_invocation::{
    AdmitCapabilityDispatchCommit, AdmitEffectFreeInvocationDispatchCommit,
    CORE_FILE_REPLACE_ACTIVATION_MODE, CreateAttemptCapabilityInvocationCommit,
    CapabilityDispatchEvents, CapabilityDispatchStore,
    CapabilityInvocationEventContext, CapabilityInvocationPageRequest,
    CapabilityInvocationProviderObservation, CapabilityInvocationReconciliationCommit,
    CapabilityInvocationRecord, CapabilityInvocationStore, CapabilityInvocationTransitionCommit,
    CommittedCapabilityActivation, CommittedCapabilityDispatch, CommittedCapabilityInvocation,
    CreateEffectFreeCapabilityInvocationCommit, EnsureAttemptCapabilityActivationCommit,
    EnsureCoreBuiltinAttemptActivationCommit,
    InvocationProviderObservationSource, InvocationStatus, TrustDispatchDecision,
};
mod verification_run;
pub use verification_run::{
    CommittedVerificationRun, SettleVerificationRunCommit, StartVerificationRunCommit,
    VerificationRunActor, VerificationRunEventContext, VerificationRunStore,
};
mod trust;
pub use trust::{
    ApprovalActor, ApprovalCursor, ApprovalDecision, ApprovalPage, ApprovalPageRequest,
    ApprovalRecord, ApprovalStore, CORE_FILE_REPLACE_CAPABILITY_DIGEST,
    CORE_FILE_REPLACE_CAPABILITY_ID, CORE_FILE_REPLACE_CAPABILITY_SOURCE, CapabilityGrantRecord,
    CapabilityGrantRevocationCommit, CapabilityGrantScope, CapabilityGrantStatus,
    CapabilityGrantStore, CommittedApproval, CommittedCapabilityGrant,
    CommittedCapabilityGrantRevocation, CommittedSecretLease, FileWriteScopeRequest,
    IssueAttemptFileWriteGrantCommit, IssueCapabilityGrantCommit, IssueSecretLeaseCommit,
    RequestApprovalCommit, ResolveApprovalCommit, RevokeSecretLeaseCommit, SecretKind,
    SecretLeaseRecord, SecretLeaseStore, SecretPlacement, SecretRef, SecretStore,
};
mod user_request_resolutions;
pub use user_request_resolutions::{
    DismissUserRequestCommit, RespondUserRequestCommit, USER_REQUEST_IDEMPOTENCY_KEY_MAX_BYTES,
    USER_REQUEST_RESPONSE_MAX_BYTES, UserRequestResolutionActor, UserRequestResolutionReceipt,
    UserRequestResolutionStore, UserRequestResponseChannelRef, UserRequestResponseInput,
    UserRequestResponseRecord,
};
mod workspace_root_observations;
pub use workspace_root_observations::{
    RootObservationCommitSummary, RootObservationFreshness, RootObservationScanStatus,
    RootObservationSearchRecord, RootObservationSearchRequest, WorkspaceRootFileObservation,
    WorkspaceRootObservationBatch, WorkspaceRootObservationStore,
};
mod task_presentation;
pub use task_presentation::{
    MAX_TASK_PRESENTATION_ARTIFACTS, MAX_TASK_PRESENTATION_STEPS, TaskPresentationActivityEvent,
    TaskPresentationArtifactVersion, TaskPresentationCurrentAttempt, TaskPresentationReadModel,
    TaskPresentationReadStore,
};
pub mod rich_presentation;

pub mod needs_you;
pub use needs_you::{
    NeedsYouCursor, NeedsYouFilter, NeedsYouItem, NeedsYouItemKind, NeedsYouPage,
    NeedsYouPageRequest, NeedsYouReadStore, NeedsYouStatus,
};
pub mod user_request_details;
pub use user_request_details::{
    USER_REQUEST_CHOICES_MAX_BYTES, USER_REQUEST_DETAIL_MAX_BYTES, USER_REQUEST_ID_MAX_BYTES,
    USER_REQUEST_PROMPT_MAX_BYTES, UserRequestChoice, UserRequestDetail,
    UserRequestDetailReadStore, UserRequestScope, UserRequestSummary,
};

mod environment;
pub use environment::{
    AttemptId, BudgetCeiling, BudgetEnforcement, BudgetEnforcementPolicy, CommittedEnvironment,
    CoworkerId, EnvironmentBackupPolicy, EnvironmentClass, EnvironmentConfig,
    EnvironmentCreateRequest, EnvironmentHealth, EnvironmentId, EnvironmentIdentity,
    EnvironmentLifecycleRequest, EnvironmentLifetime, EnvironmentListRequest, EnvironmentOwner,
    EnvironmentRecord, EnvironmentRequestIdentity, EnvironmentSharingScope,
    EnvironmentSharingScopeChangeRequest, EnvironmentStatus, EnvironmentStore, ExpectedState,
    FilesystemIsolation, IsolationSpec, LifecycleHolds, NetworkMode, NetworkPolicy,
    PinnedSourceResource, PrincipalId, ProcessIsolation, ProviderBindingCommit, ResourceId,
    ResourceLimits, ResourceRevisionId, ResourceScope, RuntimeId, RuntimeIncarnationId, TaskId,
    WorkspaceId,
};
mod environment_control_lease;
pub use environment_control_lease::{
    CommittedEnvironmentControlLease, EnvironmentControlLeaseAcquire, EnvironmentControlLeaseEnd,
    EnvironmentControlLeaseEndState, EnvironmentControlLeaseRecord, EnvironmentControlLeaseState,
    EnvironmentControlLeaseStore, EnvironmentControlLeaseTakeover, EnvironmentControlOwner,
    HumanPrincipalKind,
};
mod delegation_result;
pub use delegation_result::{
    CommittedDelegationResult, DelegationResultPublishCommit, DelegationResultReadQuery,
    DelegationResultStore,
};
mod backup;
pub use backup::{
    BACKUP_BLOB_ROOT, BACKUP_CONTAINER_MAGIC, BACKUP_CONTAINER_VERSION,
    BACKUP_CONTENT_ALGORITHM_XCHACHA20POLY1305, BACKUP_DATABASE_SNAPSHOT_PATH,
    BACKUP_EXCLUDED_BLOB_PURPOSES, BACKUP_EXCLUDED_TABLES, BACKUP_INSTALLATION_TABLES,
    BACKUP_KDF_DEFAULT_ITERATIONS, BACKUP_KDF_LEGACY_MINIMUM_ITERATIONS,
    BACKUP_KDF_MAXIMUM_ITERATIONS, BACKUP_KDF_MINIMUM_ITERATIONS, BACKUP_KDF_PBKDF2_HMAC_SHA256,
    BACKUP_MAX_BLOB_DESCRIPTORS, BACKUP_MAX_CHUNK_BYTES, BACKUP_MAX_MANIFEST_BYTES,
    BACKUP_MAX_PAYLOAD_CHUNKS, BACKUP_REVOKED_ON_RESTORE_TABLES, BACKUP_WORKSPACE_SCOPED_TABLES,
    BackupArchiveManifest, BackupBlobDescriptor, BackupCreateOutcome, BackupEventCursor,
    BackupIntegrityPayload, BackupKeyReference, BackupPayloadDescriptor, BackupRestoreOutcome,
    BackupVerification, BackupWorkspaceFilter, BackupWorkspaceTable, SchemaCompatibility,
    backup_integrity_payload, check_schema_compatibility,
};
mod notification;
pub use notification::{NotificationPreferenceRecord, NotificationRecord, QuietHours};
// Domain command values and their transactional write port are defined with the
// domain service; storage-core re-exports the port as the adapter boundary.
pub use domain_responsibility::{
    CommittedDelegationProfile, DelegationProfile, DelegationProfileAppend,
    DelegationProfileCommand, DelegationProfileCommandScope, DelegationProfileError,
    DelegationProfileEvent, DelegationProfileMutation, DelegationProfileRevision,
    DelegationProfileStore, DelegationProfileTransaction,
};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BlobRef {
    pub digest: String,
    pub size_bytes: u64,
    pub media_type: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlobPurpose {
    AggregateState,
    Artifact,
    Resource,
    ResourceIndex,
    Checkpoint,
    ResourceUploadChunk,
    RichPresentation,
}

impl BlobPurpose {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AggregateState => "AGGREGATE_STATE",
            Self::Artifact => "ARTIFACT",
            Self::Resource => "RESOURCE",
            Self::ResourceIndex => "RESOURCE_INDEX",
            Self::Checkpoint => "CHECKPOINT",
            Self::ResourceUploadChunk => "RESOURCE_UPLOAD_CHUNK",
            Self::RichPresentation => "RICH_PRESENTATION",
        }
    }
}

pub trait BlobStore: Send + Sync {
    fn put(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
        bytes: &[u8],
        media_type: &str,
    ) -> Result<BlobRef, StoreError>;

    fn get(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
        blob: &BlobRef,
    ) -> Result<Vec<u8>, StoreError>;

    /// Remove exactly this content-addressed object. Callers must fence new references
    /// and prove it is unreferenced before invoking deletion. Missing objects are a no-op.
    fn remove(
        &self,
        _workspace_id: &str,
        _purpose: BlobPurpose,
        _blob: &BlobRef,
    ) -> Result<(), StoreError> {
        Err(StoreError::Blob(
            "blob deletion is unsupported by this provider".to_owned(),
        ))
    }

    fn verify(
        &self,
        workspace_id: &str,
        purpose: BlobPurpose,
        blob: &BlobRef,
    ) -> Result<(), StoreError> {
        self.get(workspace_id, purpose, blob).map(|_| ())
    }

    /// Produce a workspace-scoped blind token for deterministic local index terms.
    /// Implementations must use a keyed MAC derived from the exact Workspace and
    /// ResourceIndex key scope. The token must not disclose the source term. A version
    /// is returned so indexes remain searchable across key rotation while old keys are
    /// retained. Generic BlobStore providers may leave this unsupported.
    fn resource_index_token(
        &self,
        _workspace_id: &str,
        _key_version: Option<u32>,
        _normalized_term: &str,
    ) -> Result<(u32, String), StoreError> {
        Err(StoreError::Blob(
            "workspace-scoped Resource index tokens are unsupported by this provider".to_owned(),
        ))
    }

    /// Batch variant that lets credential-backed providers load/derive the Workspace
    /// HMAC key once for a bounded set of terms.
    fn resource_index_tokens(
        &self,
        workspace_id: &str,
        key_version: Option<u32>,
        normalized_terms: &[String],
    ) -> Result<(u32, Vec<String>), StoreError> {
        let mut version = key_version;
        let mut tokens = Vec::with_capacity(normalized_terms.len());
        for term in normalized_terms {
            let (resolved_version, token) =
                self.resource_index_token(workspace_id, version, term)?;
            if version.is_some_and(|known| known != resolved_version) {
                return Err(StoreError::Integrity(
                    "Resource index key version changed during token derivation".to_owned(),
                ));
            }
            version = Some(resolved_version);
            tokens.push(token);
        }
        version.map(|value| (value, tokens)).ok_or_else(|| {
            StoreError::Invalid(
                "cannot derive Resource index tokens for an empty term set".to_owned(),
            )
        })
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AggregateStateRef {
    pub blob: BlobRef,
    pub entity_revision: u64,
    pub record_schema_version: u32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DomainEvent {
    pub event_id: String,
    pub workspace_id: String,
    pub entity_type: String,
    pub entity_id: String,
    pub origin_runtime_id: String,
    pub origin_sequence: u64,
    pub entity_revision: u64,
    pub hlc_timestamp: String,
    pub correlation_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub causation_id: Option<String>,
    pub schema_version: u32,
    #[serde(rename = "type")]
    pub event_type: String,
    pub payload: Value,
    pub aggregate_state_ref: AggregateStateRef,
    pub recorded_at: String,
    pub payload_digest: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EventDraft {
    pub event_id: String,
    pub workspace_id: String,
    pub entity_type: String,
    pub entity_id: String,
    pub origin_runtime_id: String,
    pub entity_revision: u64,
    pub hlc_timestamp: String,
    pub correlation_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub causation_id: Option<String>,
    pub schema_version: u32,
    #[serde(rename = "type")]
    pub event_type: String,
    pub payload: Value,
    pub recorded_at: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReplicationPolicy {
    LocalOnly,
    MetadataOnly,
    ActiveTaskInputs,
    SelectedFolders,
    FullWorkspace,
}

impl ReplicationPolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::LocalOnly => "LOCAL_ONLY",
            Self::MetadataOnly => "METADATA_ONLY",
            Self::ActiveTaskInputs => "ACTIVE_TASK_INPUTS",
            Self::SelectedFolders => "SELECTED_FOLDERS",
            Self::FullWorkspace => "FULL_WORKSPACE",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Workspace {
    pub workspace_id: String,
    pub name: String,
    pub owner_principal_id: String,
    pub replication_policy: ReplicationPolicy,
    pub replication_scope_root_ids: Vec<String>,
    pub current_instruction_revision: Option<u64>,
    pub default_agent_binding_id: Option<String>,
    pub primary_coworker_id: Option<String>,
    pub hub_runtime_id: Option<String>,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
    pub version: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct CommittedWorkspace {
    pub workspace: Workspace,
    pub event: DomainEvent,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum WorkspaceArchiveBlockerKind {
    NonterminalTasks,
    EnabledAutomations,
    ActiveAutomationTriggers,
    UnsettledAutomationOccurrences,
    UnsettledConversationTurns,
    UnsettledAgentSessions,
    UnsettledInvocations,
    ActiveCapabilityGrants,
    ActiveCapabilityActivations,
    ActiveSecretLeases,
    ActiveExecutionLeases,
    ActiveControlLeases,
    LivePersistentEnvironments,
    ActiveWorkspaceRoots,
    ActiveChannelHosts,
    UnresolvedEffects,
    PendingApprovals,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceArchiveBlocker {
    pub kind: WorkspaceArchiveBlockerKind,
    pub count: u64,
}

pub trait StateStore: Send + Sync {
    fn get_workspace(&self, workspace_id: &str) -> Result<Option<Workspace>, StoreError>;

    /// Lists all stored Workspaces by `created_at` ascending, then ID ascending.
    fn list_workspaces(&self) -> Result<Vec<Workspace>, StoreError>;

    /// Commits aggregate state and its immutable event through one transaction owner.
    fn commit_workspace(
        &self,
        expected_version: Option<u64>,
        workspace: Workspace,
        event: EventDraft,
    ) -> Result<CommittedWorkspace, StoreError>;
}

pub trait EventStore: Send + Sync {
    fn read_workspace_events(&self, workspace_id: &str) -> Result<Vec<DomainEvent>, StoreError>;

    /// Reads a bounded projection-replay frontier for one event origin. The returned
    /// entries deliberately omit event payloads and aggregate state references; callers
    /// must map committed records to authorized projections before sending anything to
    /// an Operator client.
    fn read_workspace_event_page(
        &self,
        workspace_id: &str,
        origin_runtime_id: &str,
        after_sequence: u64,
        limit: usize,
    ) -> Result<WorkspaceEventReplayPage, StoreError> {
        let _ = (workspace_id, origin_runtime_id, after_sequence, limit);
        Err(StoreError::Invalid(
            "bounded workspace event replay is unsupported by this provider".to_owned(),
        ))
    }
}

pub const MAX_WORKSPACE_EVENT_REPLAY_PAGE_SIZE: usize = 500;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceEventReplayEntry {
    pub origin_sequence: u64,
    pub event_id: String,
    pub entity_type: String,
    pub entity_id: String,
    pub entity_revision: u64,
    pub event_type: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceEventReplayPage {
    pub head_sequence: u64,
    pub retained_from_sequence: Option<u64>,
    pub events: Vec<WorkspaceEventReplayEntry>,
    pub has_more: bool,
    /// True when the requested cursor cannot be advanced contiguously through the
    /// retained event journal. The caller must require an authorized fresh snapshot.
    pub has_gap: bool,
    /// True when the cursor is ahead of the durable origin head and cannot be resumed.
    pub cursor_is_ahead: bool,
}

pub trait WorkspaceStore: StateStore + EventStore {}

/// Public installation identity stored with a Runtime descriptor. Private signing
/// material is owned by the platform credential-store adapter and never crosses this
/// storage port.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceIdentityRecord {
    pub device_id: String,
    /// `ed25519:` followed by lowercase hexadecimal encoding of the raw public key.
    pub public_key: String,
    pub key_version: u32,
    pub issued_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeRecord {
    pub runtime_id: String,
    pub device_identity: DeviceIdentityRecord,
    pub runtime_version: String,
    pub platform: String,
    pub architecture: String,
    pub roles: Vec<String>,
    pub trust_zone: String,
    pub availability: String,
    pub startup_policy: String,
    pub current_incarnation_id: String,
    pub resource_capacity: Value,
    pub last_seen: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeIncarnationRecord {
    pub runtime_incarnation_id: String,
    pub runtime_id: String,
    pub process_started_at: String,
    pub litecowork_version: String,
    pub recovered_from_unclean_shutdown: bool,
    pub recovery_state: String,
    pub ready_at: Option<String>,
    pub stopped_at: Option<String>,
    pub version: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeIncarnationLocalObservationRecord {
    pub runtime_incarnation_id: String,
    pub os_boot_id: Option<String>,
    pub observed_at: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeIncarnationStateUpdate {
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub expected_version: u64,
    pub recovery_state: String,
    pub availability: String,
    pub observed_at: String,
    pub stopped_at: Option<String>,
}

/// Public-safe local lifecycle projection for one exact current daemon incarnation.
/// Device identity, OS observations, and private bootstrap state are excluded.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LocalRuntimeLifecycleSnapshot {
    pub runtime_id: String,
    pub startup_policy: String,
    pub availability: String,
    pub incarnation: RuntimeIncarnationRecord,
}

/// Durable owner records that block a safe Runtime stop, read for one exact current
/// incarnation. This is only what SQLite records show: live processes, provider
/// sessions and terminal or browser sessions are NOT in this observation, so an empty
/// observation never proves quiescence by itself.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeStopObservation {
    pub admitted_turn_ids: Vec<String>,
    pub admitted_attempt_ids: Vec<String>,
    pub dependent_task_ids: Vec<String>,
    pub unresolved_effect_ids: Vec<String>,
    pub execution_lease_ids: Vec<String>,
    pub environment_control_lease_ids: Vec<String>,
    pub pending_cleanup_ids: Vec<String>,
}

/// Local Runtime lifecycle persistence. Registration commits the Runtime descriptor,
/// one fresh incarnation, and its local observation atomically. It does not enroll a
/// Workspace or publish Mesh presence.
pub trait RuntimeLifecycleStore: Send + Sync {
    fn register_local_incarnation(
        &self,
        runtime: RuntimeRecord,
        incarnation: RuntimeIncarnationRecord,
        observation: RuntimeIncarnationLocalObservationRecord,
    ) -> Result<RuntimeIncarnationRecord, StoreError>;

    fn transition_local_incarnation(
        &self,
        update: RuntimeIncarnationStateUpdate,
    ) -> Result<RuntimeIncarnationRecord, StoreError>;

    /// Reads lifecycle state only when `expected_incarnation_id` is still current.
    /// Missing, mismatched, and superseded identities are deliberately indistinguishable.
    fn read_local_lifecycle_snapshot(
        &self,
        runtime_id: &str,
        expected_incarnation_id: &str,
    ) -> Result<Option<LocalRuntimeLifecycleSnapshot>, StoreError>;

    /// Reads the durable stop blockers only when `expected_incarnation_id` is current.
    fn read_runtime_stop_observation(
        &self,
        runtime_id: &str,
        expected_incarnation_id: &str,
    ) -> Result<Option<RuntimeStopObservation>, StoreError>;
}

/// Explicit authorization for one Runtime installation to act within one Workspace.
/// Local enrollment is control-plane state: it is not a Workspace domain event and
/// does not imply Mesh pairing, replication, or Task/AgentSession execution readiness.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeWorkspaceBindingRecord {
    pub runtime_workspace_binding_id: String,
    pub runtime_id: String,
    pub workspace_id: String,
    pub enrollment_mode: String,
    pub status: String,
    pub roles: Vec<String>,
    pub created_at: String,
    pub activated_at: Option<String>,
    pub revoked_at: Option<String>,
    pub version: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LocalRuntimeWorkspaceEnrollmentRequest {
    pub request: WorkspaceCreateRequest,
    pub expected_workspace_version: u64,
    pub runtime_workspace_binding_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub workspace_id: String,
    pub now: String,
    pub correlation_id: String,
}

/// Identifies one exact local Runtime incarnation when refreshing Workspace
/// enrollment state. The lookup never falls back to another Runtime or incarnation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LocalRuntimeWorkspaceBindingLookup {
    pub owner_principal_id: String,
    pub workspace_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
}

/// Owner-scoped keyset page request for the retained Runtime binding inventory.
/// `limit` is the bounded row count requested by the caller (the Operator may ask
/// for one sentinel row to determine whether another page exists).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeWorkspaceBindingPageRequest {
    pub owner_principal_id: String,
    pub workspace_id: String,
    pub after_binding_id: Option<String>,
    pub limit: usize,
}

/// Creates an audited LOCAL_ENROLLMENT control-plane record for the exact current
/// local Runtime incarnation. An active local Runtime may be ONLINE/READY or
/// DEGRADED/DEGRADED; this binding is not proof that Task/AgentSession admission is
/// ready. The operation is idempotent and leaves Workspace version and Workspace
/// event history unchanged.
pub trait RuntimeWorkspaceBindingStore: Send + Sync {
    fn enroll_local_runtime(
        &self,
        request: LocalRuntimeWorkspaceEnrollmentRequest,
    ) -> Result<RuntimeWorkspaceBindingRecord, StoreError>;

    /// Returns the active, nonrevoked enrollment for this owner, Workspace, and
    /// exact current local Runtime incarnation, if one exists and is serving control
    /// plane requests. This does not establish Task/AgentSession execution readiness.
    fn get_current_local_binding(
        &self,
        lookup: LocalRuntimeWorkspaceBindingLookup,
    ) -> Result<Option<RuntimeWorkspaceBindingRecord>, StoreError>;

    /// Lists retained PENDING, ACTIVE, and REVOKED bindings for an owned Workspace
    /// in ascending binding-ID order. The query is Workspace/owner scoped and does
    /// not imply current Runtime presence or readiness.
    fn list_workspace_runtime_bindings(
        &self,
        request: RuntimeWorkspaceBindingPageRequest,
    ) -> Result<Vec<RuntimeWorkspaceBindingRecord>, StoreError>;
}

/// Stable agent software identity. This is a catalog record, not proof that any
/// particular Runtime currently has a usable endpoint for it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentProfileRecord {
    pub agent_profile_id: String,
    pub provider_key: String,
    pub display_name: String,
    pub discovered_at: String,
}

/// Stable protocol route identity. It deliberately contains no command, socket,
/// URL, credentials, or native session handle.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentEndpointRecord {
    pub endpoint_id: String,
    pub agent_profile_id: String,
    pub protocol: String,
    pub topology: String,
    pub protocol_version: Option<String>,
    pub capabilities: Value,
}

/// Private endpoint locator accepted only from the exact local Runtime incarnation.
/// Callers must keep this type inside Runtime-local adapter code; it is never returned
/// by profile, offer, binding, or Workspace Operator projections.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalAgentEndpointBindingInput {
    pub endpoint_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub endpoint_ref: String,
    pub observed_at: String,
    pub expires_at: Option<String>,
}

/// Locator-bearing result for Runtime-local use only. Never serialize this into an
/// event, Workspace response, diagnostic, or backup.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalAgentEndpointBindingRecord {
    pub endpoint_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub endpoint_ref: String,
    pub observed_at: String,
    pub expires_at: Option<String>,
}

/// Runtime-operational readiness observation; it expires and is not a domain event.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeOfferRecord {
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub offer_kind: String,
    pub offer_ref: String,
    pub compatible: bool,
    pub readiness: String,
    pub constraints: Value,
    pub observed_at: String,
    pub expires_at: String,
}

/// Keyset position for reading one Runtime incarnation's ordered offer projection.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeOfferPosition {
    pub runtime_incarnation_id: String,
    pub offer_kind: String,
    pub offer_ref: String,
}

/// Validated scope, freshness point, and keyset position for a bounded Runtime offer
/// projection read. The owner identity is supplied by authenticated local IPC.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeOfferPageRequest {
    pub owner_principal_id: String,
    pub workspace_id: String,
    pub runtime_id: String,
    pub expected_incarnation_id: Option<String>,
    pub now: String,
    pub after: Option<RuntimeOfferPosition>,
    pub limit: usize,
}

/// Closed public capability identity stored on a Runtime-local provider host.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "identity_kind", deny_unknown_fields)]
pub enum RuntimeCapabilityRef {
    #[serde(rename = "PACKAGE_COMPONENT")]
    PackageComponent {
        capability_id: String,
        source: String,
        package_version: String,
        digest: String,
        component: String,
    },
    #[serde(rename = "MCP_SKILL")]
    McpSkill {
        capability_id: String,
        source: String,
        digest: String,
        component: String,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeCapabilityHostRecord {
    pub host_instance_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub capability_ref: RuntimeCapabilityRef,
    pub hosting_mode: String,
    pub sharing_policy: String,
    pub state: String,
    pub health: String,
    pub active_activation_count: u64,
    pub observed_at: String,
    pub expires_at: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeCapabilityHostPosition {
    pub runtime_incarnation_id: String,
    pub host_instance_id: String,
}

/// Workspace-authorized bounded page of the Runtime's current-incarnation host
/// observations. Activation counts and visibility are scoped to `workspace_id`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeCapabilityHostPageRequest {
    pub owner_principal_id: String,
    pub workspace_id: String,
    pub runtime_id: String,
    pub expected_incarnation_id: Option<String>,
    pub now: String,
    pub after: Option<RuntimeCapabilityHostPosition>,
    pub limit: usize,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentEndpointViewRecord {
    pub endpoint: AgentEndpointRecord,
    pub offers: Vec<RuntimeOfferRecord>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentProfileViewRecord {
    pub profile: AgentProfileRecord,
    pub endpoints: Vec<AgentEndpointViewRecord>,
}

/// Workspace-scoped agent authorization. `endpoint_selection_policy` is structured;
/// configuration is accepted only when validated against an adapter-specific
/// non-secret allowlist. Until such an allowlist exists, storage requires `{}`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentBindingRecord {
    pub agent_binding_id: String,
    pub workspace_id: String,
    pub agent_profile_id: String,
    pub runtime_id: Option<String>,
    pub endpoint_selection_policy: Value,
    pub auth_ref: Option<Value>,
    pub configuration: Value,
    pub enabled: bool,
    pub lead_eligible: bool,
    pub created_at: String,
    pub version: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedAgentBinding {
    pub binding: AgentBindingRecord,
    pub event: DomainEvent,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentBindingCreateRequest {
    pub request: WorkspaceCreateRequest,
    pub binding: AgentBindingRecord,
    pub now: String,
    pub event: EventDraft,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentBindingEnableRequest {
    pub request: WorkspaceCreateRequest,
    pub workspace_id: String,
    pub agent_binding_id: String,
    pub expected_version: u64,
    pub now: String,
    pub event: EventDraft,
    /// When set, the profile's module declares an AgentControlDescriptor, so enable
    /// needs `descriptor_revision` to equal the latest fresh descriptor digest of this
    /// stream, checked in the same transaction (specs/002 T06).
    #[serde(default)]
    pub require_descriptor: Option<AgentDescriptorGate>,
    #[serde(default)]
    pub descriptor_revision: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentBindingDisableRequest {
    pub request: WorkspaceCreateRequest,
    pub workspace_id: String,
    pub agent_binding_id: String,
    pub expected_version: u64,
    pub now: String,
    pub event: EventDraft,
}

/// Agent catalog persistence is split by ownership: stable profiles/endpoints are
/// non-secret identities; offers and endpoint locators are Runtime-local observations;
/// AgentBindings are Workspace authorization state and therefore carry domain events.
pub trait AgentCatalogStore: Send + Sync {
    fn put_agent_profile(
        &self,
        profile: AgentProfileRecord,
        endpoints: Vec<AgentEndpointRecord>,
    ) -> Result<(), StoreError>;

    fn register_local_endpoint_binding(
        &self,
        binding: LocalAgentEndpointBindingInput,
    ) -> Result<(), StoreError>;

    /// The only locator-bearing read. The implementation enforces that the requested
    /// Runtime/incarnation is still current and that the local binding has not expired.
    fn get_local_endpoint_binding(
        &self,
        runtime_id: &str,
        runtime_incarnation_id: &str,
        endpoint_id: &str,
        now: &str,
    ) -> Result<Option<LocalAgentEndpointBindingRecord>, StoreError>;

    fn publish_runtime_offer(&self, offer: RuntimeOfferRecord) -> Result<(), StoreError>;

    /// Reads a bounded Workspace-authorized page of fresh offers for a Runtime's
    /// current incarnation. `expected_incarnation_id` fences continuation cursors.
    /// The storage adapter checks Workspace ownership, active EXECUTOR binding,
    /// current Runtime state, observation expiry, and endpoint binding in one read.
    fn list_runtime_offers(
        &self,
        request: RuntimeOfferPageRequest,
    ) -> Result<Vec<RuntimeOfferRecord>, StoreError>;

    /// Lists normalized provider host observations from the exact current Runtime
    /// incarnation. Workspace ownership and EXECUTOR binding are checked in the same
    /// read transaction; derived Activation counts are restricted to that Workspace.
    fn list_runtime_capability_hosts(
        &self,
        request: RuntimeCapabilityHostPageRequest,
    ) -> Result<Vec<RuntimeCapabilityHostRecord>, StoreError>;

    fn list_agent_profiles(
        &self,
        owner_principal_id: &str,
        workspace_id: &str,
        now: &str,
    ) -> Result<Vec<AgentProfileViewRecord>, StoreError>;

    fn create_agent_binding(
        &self,
        request: AgentBindingCreateRequest,
    ) -> Result<CommittedAgentBinding, StoreError>;

    fn get_agent_binding(
        &self,
        owner_principal_id: &str,
        workspace_id: &str,
        agent_binding_id: &str,
    ) -> Result<Option<AgentBindingRecord>, StoreError>;

    fn list_agent_bindings(
        &self,
        owner_principal_id: &str,
        workspace_id: &str,
    ) -> Result<Vec<AgentBindingRecord>, StoreError>;

    /// Resolves an exact principal-scoped enable/disable receipt before current
    /// Workspace or binding state is consulted. A changed payload under the same key
    /// returns a conflict; this read performs no mutation.
    fn get_agent_binding_mutation_receipt(
        &self,
        principal_id: &str,
        request_id: &str,
        request_payload: &serde_json::Value,
    ) -> Result<Option<CommittedAgentBinding>, StoreError>;

    fn enable_agent_binding(
        &self,
        request: AgentBindingEnableRequest,
    ) -> Result<CommittedAgentBinding, StoreError>;

    fn disable_agent_binding(
        &self,
        request: AgentBindingDisableRequest,
    ) -> Result<CommittedAgentBinding, StoreError>;
}

include!("lib_parts/part01.rs");
include!("lib_parts/part02.rs");
