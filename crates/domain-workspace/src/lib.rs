use serde_json::json;
use storage_core::{
    AcknowledgeContextDocumentPurgeTargetCommand, CommittedContextDocumentPurge,
    CommittedContextDocumentStatus, CommittedWorkspace, CommittedWorkspaceInstructionRevision,
    CommittedWorkspaceRoot, ContextDocumentDeletionStatus, ContextDocumentOwnerStatus,
    ContextDocumentPurgeStartCommand, ContextDocumentPurgeStore, ContextDocumentStatusCommand,
    ContextDocumentStatusEventContext, ContextDocumentStatusStore, EventDraft,
    FolderImportMetadata, IdempotentWorkspaceStore, LocalFileIdentityBindingRecord,
    LocalResourceLocationBindingRecord, ReplicationPolicy, ResourceLocationRecord, ResourceRecord,
    ResourceStore, ResourceUploadSessionRecord, ResourceUploadState, ResourceUploadStore,
    StoreError, Workspace, WorkspaceCreateRequest, WorkspaceInstructionRevisionRecord,
    WorkspaceRootCreateCommit, WorkspaceRootFileMembershipCandidate, WorkspaceRootFileObservation,
    WorkspaceRootListRecord, WorkspaceRootRecord, WorkspaceRootResumeCommit,
    WorkspaceRootScanCandidate, WorkspaceRootScanCommit, WorkspaceRootScanResult,
    WorkspaceRootStatusAction, WorkspaceRootStatusCommit, WorkspaceRootStore, WorkspaceStore,
    is_sha256_digest,
};

#[cfg(test)]
const RECORD_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug)]
pub struct EventContext {
    pub event_id: String,
    pub origin_runtime_id: String,
    pub hlc_timestamp: String,
    pub correlation_id: String,
    pub causation_id: Option<String>,
    pub recorded_at: String,
}

#[derive(Clone, Debug)]
pub struct CreateWorkspace {
    pub workspace_id: String,
    pub name: String,
    pub owner_principal_id: String,
    pub event: EventContext,
}

#[derive(Clone, Debug)]
pub struct ChangeReplicationPolicy {
    pub workspace_id: String,
    pub expected_version: u64,
    pub policy: ReplicationPolicy,
    pub replication_scope_root_ids: Vec<String>,
    pub event: EventContext,
}

/// Renames one ACTIVE Workspace over the existing `workspaces.name` column.
/// The name is trimmed and bounded; archived Workspaces are read-only.
#[derive(Clone, Debug)]
pub struct RenameWorkspace {
    pub workspace_id: String,
    pub expected_version: u64,
    pub name: String,
    pub principal_id: String,
    pub event: EventContext,
}

pub const MAX_WORKSPACE_NAME_CHARS: usize = 200;

/// Message carried by `StoreError::Invalid` when a rename name fails validation.
pub const WORKSPACE_NAME_INVALID_MESSAGE: &str = "Workspace name is invalid";

#[derive(Clone, Debug)]
pub struct ArchiveWorkspace {
    pub workspace_id: String,
    pub expected_version: u64,
    pub principal_id: String,
    pub event: EventContext,
}

#[derive(Clone, Debug)]
pub struct CreateWorkspaceInstructionRevision {
    pub workspace_id: String,
    pub expected_version: u64,
    pub parent_revisions: Vec<u64>,
    pub content_ref: serde_json::Value,
    pub content_digest: String,
    pub authored_by_principal_id: String,
    pub event: EventContext,
}

#[derive(Clone, Debug)]
pub struct SetWorkspaceDefaultAgentBinding {
    pub workspace_id: String,
    pub expected_version: u64,
    pub agent_binding_id: Option<String>,
    pub principal_id: String,
    pub request_id: String,
    pub request_payload: serde_json::Value,
    pub event: EventContext,
}

/// Sets or clears the default Coworker used to prefill future work. The selected
/// Coworker must belong to this Workspace and be active or paused; storage enforces
/// that relationship in the same transaction as the versioned Workspace update.
#[derive(Clone, Debug)]
pub struct SetWorkspacePrimaryCoworker {
    pub workspace_id: String,
    pub expected_version: u64,
    pub coworker_id: Option<String>,
    pub principal_id: String,
    pub request_id: String,
    pub request_payload: serde_json::Value,
    pub event: EventContext,
}

/// One bounded desktop file or one file selected from a folder. The optional folder
/// path is provenance only; the daemon never resolves it against the filesystem.
#[derive(Clone, Debug)]
pub struct CreateResourceUploadSession {
    pub upload_id: String,
    pub workspace_id: String,
    pub principal_id: String,
    pub request_id: String,
    pub display_name: String,
    pub media_type: String,
    pub size_bytes: u64,
    pub expected_digest: String,
    pub context_document: Option<serde_json::Value>,
    pub folder_import: Option<FolderImportMetadata>,
    pub expires_at: String,
    pub event: EventContext,
}

/// Starts a new immutable ResourceRevision upload. The content is not accepted until
/// storage atomically validates the exact Resource version and complete parent-head set.
#[derive(Clone, Debug)]
pub struct CreateResourceRevisionUploadSession {
    pub upload_id: String,
    pub workspace_id: String,
    pub resource_id: String,
    pub expected_resource_version: u64,
    pub parent_revision_ids: Vec<String>,
    pub principal_id: String,
    pub request_id: String,
    pub media_type: String,
    pub size_bytes: u64,
    pub expected_digest: String,
    pub expires_at: String,
    pub event: EventContext,
}

/// Owner-requested ContextDocument revocation or restoration. Purge transitions are
/// deliberately not represented here; they require the separate purge reconciler.
#[derive(Clone, Debug)]
pub struct SetContextDocumentStatus {
    pub workspace_id: String,
    pub resource_id: String,
    pub principal_id: String,
    pub request_id: String,
    pub expected_version: u64,
    pub target_status: ContextDocumentOwnerStatus,
    pub event: EventContext,
}

/// Owner-authorized request to start the durable ContextDocument purge saga.
#[derive(Clone, Debug)]
pub struct BeginContextDocumentPurge {
    pub workspace_id: String,
    pub resource_id: String,
    pub principal_id: String,
    pub request_id: String,
    pub expected_version: u64,
    pub event: EventContext,
}

/// Counts observed during one bounded purge reconciliation pass. The storage adapter
/// remains authoritative for exact target receipts and empty-inventory proof.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ContextDocumentPurgeReconcileResult {
    pub collected_index_objects: usize,
    pub collected_content_objects: usize,
    pub targets_considered: usize,
    pub targets_acknowledged: usize,
    pub empty_plans_considered: usize,
    pub empty_plans_completed: usize,
}

/// ResourceService owns ContextDocument owner status transitions. Storage performs the
/// final owner/version/status checks and commits the status, snapshot, event and replay
/// receipt as one transaction.
pub struct ResourceService<S> {
    store: S,
}

impl<S> ResourceService<S>
where
    S: ContextDocumentStatusStore,
{
    pub fn new(store: S) -> Self {
        Self { store }
    }

    pub fn set_context_document_status(
        &self,
        command: SetContextDocumentStatus,
    ) -> Result<CommittedContextDocumentStatus, StoreError> {
        for (name, value) in [
            ("workspace_id", command.workspace_id.as_str()),
            ("resource_id", command.resource_id.as_str()),
            ("principal_id", command.principal_id.as_str()),
            ("request_id", command.request_id.as_str()),
        ] {
            require_non_empty(name, value)?;
            if value.contains('\0') {
                return Err(StoreError::Invalid(format!("{name} contains a NUL byte")));
            }
        }
        if command.expected_version == 0 {
            return Err(StoreError::Invalid(
                "expected Resource version must be positive".to_owned(),
            ));
        }
        validate_event_context(&command.event)?;

        let status = match command.target_status {
            ContextDocumentOwnerStatus::Active => "ACTIVE",
            ContextDocumentOwnerStatus::Revoked => "REVOKED",
        };
        let request_payload = json!({
            "workspace_id": &command.workspace_id,
            "resource_id": &command.resource_id,
            "status": status,
            "expected_version": command.expected_version,
        });
        self.store
            .set_context_document_status(ContextDocumentStatusCommand {
                workspace_id: command.workspace_id,
                resource_id: command.resource_id,
                principal_id: command.principal_id,
                request_id: command.request_id,
                expected_version: command.expected_version,
                target_status: command.target_status,
                request_payload,
                event: ContextDocumentStatusEventContext {
                    event_id: command.event.event_id,
                    origin_runtime_id: command.event.origin_runtime_id,
                    hlc_timestamp: command.event.hlc_timestamp,
                    correlation_id: command.event.correlation_id,
                    causation_id: command.event.causation_id,
                    recorded_at: command.event.recorded_at,
                },
            })
    }
}

impl<S> ResourceService<S>
where
    S: ContextDocumentPurgeStore,
{
    /// Seal a provider-inventory-derived immutable purge manifest and begin deletion.
    /// Target discovery and its transaction belong to storage; the domain constructs the
    /// stable replay payload and validated event context.
    pub fn begin_context_document_purge(
        &self,
        command: BeginContextDocumentPurge,
    ) -> Result<CommittedContextDocumentPurge, StoreError> {
        for (name, value) in [
            ("workspace_id", command.workspace_id.as_str()),
            ("resource_id", command.resource_id.as_str()),
            ("principal_id", command.principal_id.as_str()),
            ("request_id", command.request_id.as_str()),
        ] {
            require_non_empty(name, value)?;
            if value.contains('\0') {
                return Err(StoreError::Invalid(format!("{name} contains a NUL byte")));
            }
        }
        if command.expected_version == 0 {
            return Err(StoreError::Invalid(
                "expected Resource version must be positive".to_owned(),
            ));
        }
        validate_event_context(&command.event)?;

        let request_payload = json!({
            "workspace_id": &command.workspace_id,
            "resource_id": &command.resource_id,
            "status": "DELETION_PENDING",
            "expected_version": command.expected_version,
        });
        self.store
            .begin_context_document_purge(ContextDocumentPurgeStartCommand {
                workspace_id: command.workspace_id,
                resource_id: command.resource_id,
                principal_id: command.principal_id,
                request_id: command.request_id,
                expected_version: command.expected_version,
                request_payload,
                event: ContextDocumentStatusEventContext {
                    event_id: command.event.event_id,
                    origin_runtime_id: command.event.origin_runtime_id,
                    hlc_timestamp: command.event.hlc_timestamp,
                    correlation_id: command.event.correlation_id,
                    causation_id: command.event.causation_id,
                    recorded_at: command.event.recorded_at,
                },
            })
    }

    /// Owner-scoped deletion progress. Storage enforces the Workspace owner check in
    /// the same read boundary as the Resource projection.
    pub fn get_context_document_deletion_status(
        &self,
        workspace_id: &str,
        resource_id: &str,
        principal_id: &str,
    ) -> Result<Option<ContextDocumentDeletionStatus>, StoreError> {
        for (name, value) in [
            ("workspace_id", workspace_id),
            ("resource_id", resource_id),
            ("principal_id", principal_id),
        ] {
            require_non_empty(name, value)?;
            if value.contains('\0') {
                return Err(StoreError::Invalid(format!("{name} contains a NUL byte")));
            }
        }
        self.store
            .get_context_document_deletion_status(workspace_id, resource_id, principal_id)
    }
}

impl<S> ResourceService<S>
where
    S: ContextDocumentPurgeStore + ResourceStore,
{
    /// Reconcile at most `limit` non-empty targets and `limit` empty plans per pass;
    /// each fenced object collector also receives that per-queue cap. Collection happens
    /// before conditional acknowledgement, so only the storage adapter's exact durable
    /// target plus absent-registry proof can create a receipt.
    pub fn reconcile_context_document_purges<F>(
        &self,
        now: &str,
        limit: usize,
        mut event_context: F,
    ) -> Result<ContextDocumentPurgeReconcileResult, StoreError>
    where
        F: FnMut() -> Result<ContextDocumentStatusEventContext, StoreError>,
    {
        require_non_empty("now", now)?;
        if !(1..=100).contains(&limit) {
            return Err(StoreError::Invalid(
                "purge reconciliation limit must be between 1 and 100".to_owned(),
            ));
        }

        let pending_targets = self
            .store
            .list_pending_context_document_purge_targets(limit)?;
        let empty_plans = self
            .store
            .list_pending_empty_context_document_purge_plans(limit)?;

        let mut result = ContextDocumentPurgeReconcileResult {
            targets_considered: pending_targets.len(),
            empty_plans_considered: empty_plans.len(),
            ..ContextDocumentPurgeReconcileResult::default()
        };

        result.collected_index_objects =
            self.store.collect_orphan_resource_index_blobs(now, limit)?;
        result.collected_content_objects = self
            .store
            .collect_orphan_resource_content_blobs(now, limit)?;

        for pending in pending_targets {
            let event = event_context()?;
            validate_status_event_context(&event)?;
            let completion_event = event_context()?;
            validate_status_event_context(&completion_event)?;
            let acknowledged = self
                .store
                .acknowledge_context_document_purge_target_if_object_physically_removed(
                    AcknowledgeContextDocumentPurgeTargetCommand {
                        workspace_id: pending.workspace_id,
                        resource_id: pending.resource_id,
                        manifest_digest: pending.manifest_digest,
                        target: pending.target,
                        acknowledged_at: now.to_owned(),
                        completion_event,
                        event,
                    },
                )?;
            result.targets_acknowledged += usize::from(acknowledged);
        }

        for plan in empty_plans {
            let event = event_context()?;
            validate_status_event_context(&event)?;
            let completed = self
                .store
                .complete_empty_context_document_purge_plan_if_verified_empty(
                    &plan.workspace_id,
                    &plan.resource_id,
                    &plan.manifest_digest,
                    event,
                )?;
            result.empty_plans_completed += usize::from(completed);
        }

        Ok(result)
    }
}

/// Domain boundary for starting desktop Resource intake. It performs ownership and
/// Workspace-state checks before invoking the durable resumable-upload store.
pub struct ResourceUploadService<S> {
    store: S,
}

/// A native folder-selection result handed to the domain only after a trusted desktop
/// provider has opened and inspected the selected directory. The raw path is carried to
/// the storage adapter as a private locator and is never copied into an event or public
/// Resource projection.
pub struct AddWorkspaceRoot {
    pub workspace_id: String,
    pub expected_workspace_version: u64,
    pub principal_id: String,
    pub request_id: String,
    pub resource_id: String,
    pub identity_digest: String,
    pub file_identity: serde_json::Value,
    pub location_id: String,
    pub locator_ref_id: String,
    pub workspace_root_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub private_locator: String,
    pub file_identity_binding: LocalFileIdentityBindingRecord,
    pub display_name: String,
    pub watch_policy: String,
    pub replication_policy: String,
    pub event: EventContext,
}

pub struct RevokeWorkspaceRoot {
    pub workspace_id: String,
    pub workspace_root_id: String,
    pub principal_id: String,
    pub request_id: String,
    pub expected_version: u64,
    pub event: EventContext,
}

#[derive(Clone, Debug)]
pub struct ChangeWorkspaceRootStatus {
    pub workspace_id: String,
    pub workspace_root_id: String,
    pub principal_id: String,
    pub request_id: String,
    pub expected_version: u64,
    pub action: WorkspaceRootStatusAction,
    pub runtime_id: Option<String>,
    pub runtime_incarnation_id: Option<String>,
    pub event: EventContext,
}

/// Owner-authorized bounded metadata scan request. The request key identifies the
/// durable summary receipt; no filesystem locator or content crosses this boundary.
#[derive(Clone, Debug)]
pub struct ScanWorkspaceRoot {
    pub workspace_id: String,
    pub workspace_root_id: String,
    pub principal_id: String,
    pub request_id: String,
    pub expected_version: u64,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
}

pub struct ResumeWorkspaceRoot {
    pub workspace_id: String,
    pub workspace_root_id: String,
    pub principal_id: String,
    pub request_id: String,
    pub expected_version: u64,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub previous_locator_binding: LocalResourceLocationBindingRecord,
    pub previous_file_identity_binding: LocalFileIdentityBindingRecord,
    pub resource: ResourceRecord,
    pub location: ResourceLocationRecord,
    pub locator_binding: LocalResourceLocationBindingRecord,
    pub file_identity_binding: LocalFileIdentityBindingRecord,
    pub event: EventContext,
}

/// Owns authorization and canonical event construction for persistent local roots.
/// The platform adapter must supply an identity digest derived from the Runtime's
/// protected identity key and a directory handle it actually verified.
pub struct WorkspaceRootService<S> {
    store: S,
}

include!("lib_parts/part01.rs");
include!("lib_parts/part02.rs");
