impl<S> WorkspaceRootService<S>
where
    S: WorkspaceRootStore + WorkspaceStore,
{
    pub fn new(store: S) -> Self {
        Self { store }
    }

    /// Resolve an exact scan replay before filesystem I/O. Request payload fields are
    /// stable and intentionally exclude paths, identities, scan output, and content.
    pub fn get_scan_receipt(
        &self,
        command: &ScanWorkspaceRoot,
    ) -> Result<Option<WorkspaceRootScanResult>, StoreError> {
        validate_workspace_root_scan_command(command)?;
        self.store
            .get_workspace_root_scan_receipt(&workspace_root_scan_receipt_request(command))
    }

    /// Load the private scan authorization context. The storage adapter applies the
    /// owner, Workspace, root, Runtime, location, and local binding predicates in one
    /// query so a path is never opened from a stale public projection.
    pub fn get_scan_candidate(
        &self,
        command: &ScanWorkspaceRoot,
    ) -> Result<Option<WorkspaceRootScanCandidate>, StoreError> {
        validate_workspace_root_scan_command(command)?;
        self.store.get_workspace_root_scan_candidate(
            &command.principal_id,
            &command.workspace_id,
            &command.workspace_root_id,
            &command.runtime_id,
            &command.runtime_incarnation_id,
        )
    }

    /// Persist the safe scan summary only after filesystem traversal and final CAS
    /// validation have succeeded. SQLite rechecks authorization and replay atomically.
    pub fn commit_scan(
        &self,
        command: &ScanWorkspaceRoot,
        result: WorkspaceRootScanResult,
        observations: Vec<WorkspaceRootFileObservation>,
        memberships: Vec<WorkspaceRootFileMembershipCandidate>,
    ) -> Result<WorkspaceRootScanResult, StoreError> {
        validate_workspace_root_scan_command(command)?;
        if result.workspace_id != command.workspace_id
            || result.workspace_root_id != command.workspace_root_id
            || result.request_id != command.request_id
            || result.root_version != command.expected_version
            || result.entries_examined > storage_core::MAX_WORKSPACE_ROOT_SCAN_ENTRIES
            || result.entries_examined < result.files_observed
            || observations.len() != result.files_observed as usize
            || (!memberships.is_empty()
                && (memberships.len() != observations.len()
                    || memberships
                        .iter()
                        .zip(&observations)
                        .any(|(membership, observation)| {
                            membership.observation.observation_id != observation.observation_id
                                || membership.observation.file_identity_digest
                                    != observation.file_identity_digest
                        })))
            || (result.status == storage_core::WorkspaceRootScanStatus::Complete
                && result.partial_reason.is_some())
            || (result.status == storage_core::WorkspaceRootScanStatus::Partial
                && result.partial_reason.is_none())
        {
            return Err(StoreError::Invalid(
                "WorkspaceRoot scan result does not match its request".to_owned(),
            ));
        }
        self.store
            .commit_workspace_root_scan(WorkspaceRootScanCommit {
                request: workspace_root_scan_receipt_request(command),
                workspace_id: command.workspace_id.clone(),
                workspace_root_id: command.workspace_root_id.clone(),
                expected_root_version: command.expected_version,
                runtime_id: command.runtime_id.clone(),
                runtime_incarnation_id: command.runtime_incarnation_id.clone(),
                result,
                observations,
                memberships,
            })
    }

    pub fn add_root(
        &self,
        command: AddWorkspaceRoot,
    ) -> Result<CommittedWorkspaceRoot, StoreError> {
        for (name, value) in [
            ("workspace_id", command.workspace_id.as_str()),
            ("principal_id", command.principal_id.as_str()),
            ("request_id", command.request_id.as_str()),
            ("resource_id", command.resource_id.as_str()),
            ("location_id", command.location_id.as_str()),
            ("locator_ref_id", command.locator_ref_id.as_str()),
            ("workspace_root_id", command.workspace_root_id.as_str()),
            ("runtime_id", command.runtime_id.as_str()),
            (
                "runtime_incarnation_id",
                command.runtime_incarnation_id.as_str(),
            ),
            ("private_locator", command.private_locator.as_str()),
            ("display_name", command.display_name.as_str()),
        ] {
            require_non_empty(name, value)?;
            if value.contains('\0') {
                return Err(StoreError::Invalid(format!("{name} contains a NUL byte")));
            }
        }
        if !storage_core::is_sha256_digest(&command.identity_digest) {
            return Err(StoreError::Invalid(
                "folder identity digest is invalid".to_owned(),
            ));
        }
        if command.display_name.chars().any(char::is_control)
            || command.display_name.len() > 255
            || !matches!(
                command.watch_policy.as_str(),
                "METADATA" | "CONTENT_DIGESTS" | "SELECTED_TEXT_EXTRACTION"
            )
            || !matches!(
                command.replication_policy.as_str(),
                "NONE" | "ACTIVE_TASKS" | "SELECTED_WORKSPACE_POLICY"
            )
        {
            return Err(StoreError::Invalid(
                "WorkspaceRoot display name or policy is invalid".to_owned(),
            ));
        }
        validate_event_context(&command.event)?;

        let workspace = self
            .store
            .get_workspace(&command.workspace_id)?
            .ok_or(StoreError::NotFound)?;
        if workspace.owner_principal_id != command.principal_id {
            return Err(StoreError::NotFound);
        }
        if workspace.status != "ACTIVE" {
            return Err(StoreError::Invalid(
                "an archived Workspace is read-only".to_owned(),
            ));
        }
        // The SQLite create transaction checks an exact prior receipt before its
        // expected Workspace version. Keep the CAS there so a lost-response retry
        // remains replayable after an unrelated Workspace edit; the serialized
        // transaction still rejects every fresh stale command.

        let provenance = json!({"source_inputs": [], "transformations": [], "tool_reports": []});
        let resource = ResourceRecord {
            resource_id: command.resource_id.clone(),
            workspace_id: command.workspace_id.clone(),
            kind: "FOLDER".to_owned(),
            provider_identity: json!({
                "provider_instance_id": "litecowork.local_filesystem",
                "stable_object_id": command.identity_digest.clone(),
                "identity_confidence": "PROVIDER_SCOPED",
                "file_identity": command.file_identity.clone(),
            }),
            identity_digest: Some(command.identity_digest.clone()),
            display_name: command.display_name.clone(),
            current_revision_id: None,
            sensitivity: "PERSONAL".to_owned(),
            provenance: provenance.clone(),
            created_at: command.event.recorded_at.clone(),
            updated_at: command.event.recorded_at.clone(),
            version: 1,
        };
        let location = ResourceLocationRecord {
            location_id: command.location_id.clone(),
            resource_id: command.resource_id.clone(),
            runtime_id: command.runtime_id.clone(),
            locator_ref_id: command.locator_ref_id.clone(),
            provider_ref: "litecowork.local_filesystem".to_owned(),
            availability: "AVAILABLE".to_owned(),
            writable: false,
            observed_revision_id: None,
            observed_digest: None,
            observed_at: command.event.recorded_at.clone(),
        };
        let added_by = json!({"kind": "USER", "principal_id": command.principal_id.clone()});
        let root = WorkspaceRootRecord {
            workspace_root_id: command.workspace_root_id.clone(),
            workspace_id: command.workspace_id.clone(),
            resource_id: command.resource_id.clone(),
            location_id: command.location_id.clone(),
            display_name: command.display_name.clone(),
            watch_policy: command.watch_policy.clone(),
            replication_policy: command.replication_policy.clone(),
            status: "ACTIVE".to_owned(),
            added_by: added_by.clone(),
            created_at: command.event.recorded_at.clone(),
            updated_at: command.event.recorded_at.clone(),
            version: 1,
        };
        let request = WorkspaceCreateRequest {
            principal_id: command.principal_id.clone(),
            request_id: command.request_id.clone(),
            // Never include the absolute filesystem path or native provider handle.
            request_payload: json!({
                "operation": "workspace.root.create.v1",
                "workspace_id": command.workspace_id.clone(),
                "expected_workspace_version": command.expected_workspace_version,
                "resource_id": command.resource_id.clone(),
                "identity_digest": command.identity_digest.clone(),
                "location_id": command.location_id.clone(),
                "locator_ref_id": command.locator_ref_id.clone(),
                "workspace_root_id": command.workspace_root_id.clone(),
                "runtime_id": command.runtime_id.clone(),
                "runtime_incarnation_id": command.runtime_incarnation_id.clone(),
                "display_name": command.display_name.clone(),
                "watch_policy": command.watch_policy.clone(),
                "replication_policy": command.replication_policy.clone(),
            }),
        };
        let resource_created_event = resource_event(
            &command.event,
            &format!("{}:resource", command.event.event_id),
            &resource,
            "resource.created.v1",
            "Resource",
            json!({
                "resource_id": resource.resource_id.clone(),
                "workspace_id": resource.workspace_id.clone(),
                "kind": resource.kind.clone(),
                "identity_digest": resource.identity_digest.clone(),
                "provenance": provenance.clone(),
                "aggregate_version": resource.version,
            }),
        );
        let location_event = resource_event(
            &command.event,
            &format!("{}:location", command.event.event_id),
            &resource,
            "resource.location.changed.v1",
            "Resource",
            json!({
                "location_id": location.location_id.clone(),
                "resource_id": location.resource_id.clone(),
                "availability": location.availability.clone(),
                "observed_at": location.observed_at.clone(),
            }),
        );
        let root_event = EventDraft {
            event_id: command.event.event_id,
            workspace_id: root.workspace_id.clone(),
            entity_type: "WorkspaceRoot".to_owned(),
            entity_id: root.workspace_root_id.clone(),
            origin_runtime_id: command.event.origin_runtime_id,
            entity_revision: root.version,
            hlc_timestamp: command.event.hlc_timestamp,
            correlation_id: command.event.correlation_id,
            causation_id: command.event.causation_id,
            schema_version: 1,
            event_type: "workspace.root.created.v1".to_owned(),
            payload: json!({
                "workspace_root_id": root.workspace_root_id.clone(),
                "workspace_id": root.workspace_id.clone(),
                "resource_id": root.resource_id.clone(),
                "location_id": root.location_id.clone(),
                "added_by": added_by.clone(),
                "aggregate_version": root.version,
            }),
            recorded_at: command.event.recorded_at,
        };
        let private_binding = LocalResourceLocationBindingRecord {
            location_id: location.location_id.clone(),
            locator_ref_id: location.locator_ref_id.clone(),
            runtime_id: location.runtime_id.clone(),
            runtime_incarnation_id: command.runtime_incarnation_id,
            private_locator: command.private_locator,
            observed_at: location.observed_at.clone(),
        };
        self.store.create_workspace_root(WorkspaceRootCreateCommit {
            request,
            resource,
            location,
            private_binding,
            file_identity_binding: command.file_identity_binding,
            root,
            resource_created_event,
            location_observed_event: location_event,
            root_created_event: root_event,
        })
    }

    pub fn list_roots(
        &self,
        workspace_id: &str,
        principal_id: &str,
        status: Option<&str>,
        after_created_at: Option<&str>,
        after_workspace_root_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<WorkspaceRootListRecord>, StoreError> {
        require_non_empty("workspace_id", workspace_id)?;
        require_non_empty("principal_id", principal_id)?;
        let workspace = self
            .store
            .get_workspace(workspace_id)?
            .ok_or(StoreError::NotFound)?;
        if workspace.owner_principal_id != principal_id {
            return Err(StoreError::NotFound);
        }
        self.store.list_workspace_roots(
            workspace_id,
            status,
            after_created_at,
            after_workspace_root_id,
            limit,
        )
    }

    pub fn revoke_root(
        &self,
        command: RevokeWorkspaceRoot,
    ) -> Result<storage_core::CommittedWorkspaceRootStatus, StoreError> {
        self.change_root_status(ChangeWorkspaceRootStatus {
            workspace_id: command.workspace_id,
            workspace_root_id: command.workspace_root_id,
            principal_id: command.principal_id,
            request_id: command.request_id,
            expected_version: command.expected_version,
            action: WorkspaceRootStatusAction::Revoke,
            runtime_id: None,
            runtime_incarnation_id: None,
            event: command.event,
        })
    }

    /// Resumes a paused root only from a platform provider's fresh, verified directory
    /// observation. The store commits that observation and the owner transition together.
    pub fn resume_root(
        &self,
        command: ResumeWorkspaceRoot,
    ) -> Result<storage_core::CommittedWorkspaceRootStatus, StoreError> {
        for (name, value) in [
            ("workspace_id", command.workspace_id.as_str()),
            ("workspace_root_id", command.workspace_root_id.as_str()),
            ("principal_id", command.principal_id.as_str()),
            ("request_id", command.request_id.as_str()),
            ("runtime_id", command.runtime_id.as_str()),
            (
                "runtime_incarnation_id",
                command.runtime_incarnation_id.as_str(),
            ),
        ] {
            require_non_empty(name, value)?;
            if value.contains('\0') {
                return Err(StoreError::Invalid(format!("{name} contains a NUL byte")));
            }
        }
        validate_event_context(&command.event)?;
        let workspace = self
            .store
            .get_workspace(&command.workspace_id)?
            .ok_or(StoreError::NotFound)?;
        if workspace.owner_principal_id != command.principal_id {
            return Err(StoreError::NotFound);
        }
        let request = workspace_root_status_request(
            &command.workspace_id,
            &command.workspace_root_id,
            &command.principal_id,
            &command.request_id,
            command.expected_version,
            WorkspaceRootStatusAction::Resume,
        );
        if let Some(receipt) = self.store.get_workspace_root_status_receipt(&request)? {
            return Ok(receipt);
        }
        if workspace.status != "ACTIVE" {
            return Err(StoreError::Invalid(
                "an archived Workspace is read-only".to_owned(),
            ));
        }
        let mut root = self
            .store
            .get_workspace_root(&command.workspace_id, &command.workspace_root_id)?
            .ok_or(StoreError::NotFound)?;
        if root.version != command.expected_version || root.status != "PAUSED" {
            return Err(StoreError::Conflict {
                expected: Some(command.expected_version),
                actual: Some(root.version),
            });
        }
        if command.resource.workspace_id != command.workspace_id
            || command.resource.resource_id != root.resource_id
            || command.location.resource_id != root.resource_id
            || command.location.location_id != root.location_id
            || command.location.runtime_id != command.runtime_id
            || command.location.locator_ref_id != command.locator_binding.locator_ref_id
            || command.location.availability == "REVOKED"
            || command.location.writable
            || command.location.observed_revision_id.is_some()
            || command.location.observed_digest.is_some()
            || command.previous_locator_binding.location_id != root.location_id
            || command.previous_file_identity_binding.location_id != root.location_id
            || command.locator_binding.location_id != root.location_id
            || command.file_identity_binding.location_id != root.location_id
            || command.previous_locator_binding.private_locator
                != command.locator_binding.private_locator
            || command.previous_locator_binding.locator_ref_id
                != command.locator_binding.locator_ref_id
            || command
                .previous_file_identity_binding
                .raw_filesystem_instance_id
                != command.file_identity_binding.raw_filesystem_instance_id
            || command.previous_file_identity_binding.raw_volume_id
                != command.file_identity_binding.raw_volume_id
            || command.previous_file_identity_binding.raw_file_id
                != command.file_identity_binding.raw_file_id
            || command.previous_file_identity_binding.raw_generation
                != command.file_identity_binding.raw_generation
            || command.previous_file_identity_binding.platform_kind
                != command.file_identity_binding.platform_kind
            || command.locator_binding.runtime_id != command.runtime_id
            || command.locator_binding.runtime_incarnation_id != command.runtime_incarnation_id
            || command.file_identity_binding.runtime_id != command.runtime_id
            || command.file_identity_binding.runtime_incarnation_id
                != command.runtime_incarnation_id
        {
            return Err(StoreError::Invalid(
                "fresh WorkspaceRoot identity proof is inconsistent".to_owned(),
            ));
        }
        let next_version = root
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("WorkspaceRoot version overflow".to_owned()))?;
        root.status = "ACTIVE".to_owned();
        root.updated_at = command.event.recorded_at.clone();
        root.version = next_version;
        let mut location = command.location;
        location.availability = "AVAILABLE".to_owned();
        location.observed_at = command.event.recorded_at.clone();
        let mut locator_binding = command.locator_binding;
        locator_binding.observed_at = command.event.recorded_at.clone();
        let mut file_identity_binding = command.file_identity_binding;
        file_identity_binding.observed_at = command.event.recorded_at.clone();
        let root_event = EventDraft {
            event_id: command.event.event_id.clone(),
            workspace_id: root.workspace_id.clone(),
            entity_type: "WorkspaceRoot".to_owned(),
            entity_id: root.workspace_root_id.clone(),
            origin_runtime_id: command.event.origin_runtime_id.clone(),
            entity_revision: root.version,
            hlc_timestamp: command.event.hlc_timestamp.clone(),
            correlation_id: command.event.correlation_id.clone(),
            causation_id: command.event.causation_id.clone(),
            schema_version: 1,
            event_type: "workspace.root.status.changed.v1".to_owned(),
            payload: json!({
                "workspace_root_id": root.workspace_root_id,
                "from": "PAUSED",
                "to": "ACTIVE",
                "reason_code": "USER_RESUMED",
                "aggregate_version": root.version,
            }),
            recorded_at: command.event.recorded_at.clone(),
        };
        let location_event = EventDraft {
            event_id: format!("{}:location", command.event.event_id),
            workspace_id: root.workspace_id.clone(),
            entity_type: "Resource".to_owned(),
            entity_id: command.resource.resource_id.clone(),
            origin_runtime_id: command.event.origin_runtime_id,
            entity_revision: command.resource.version,
            hlc_timestamp: command.event.hlc_timestamp,
            correlation_id: command.event.correlation_id,
            causation_id: command.event.causation_id,
            schema_version: 1,
            event_type: "resource.location.changed.v1".to_owned(),
            payload: json!({
                "location_id": location.location_id,
                "resource_id": location.resource_id,
                "availability": "AVAILABLE",
                "observed_at": location.observed_at,
            }),
            recorded_at: command.event.recorded_at,
        };
        self.store.resume_workspace_root(WorkspaceRootResumeCommit {
            request,
            expected_version: command.expected_version,
            runtime_id: command.runtime_id,
            runtime_incarnation_id: command.runtime_incarnation_id,
            previous_locator_binding: command.previous_locator_binding,
            previous_file_identity_binding: command.previous_file_identity_binding,
            resource: command.resource,
            location,
            locator_binding,
            file_identity_binding,
            root,
            root_event,
            location_event,
        })
    }

    /// Looks up the owner-intent receipt before a Resume performs a fresh filesystem
    /// observation. This preserves idempotent replay without returning a stale receipt
    /// only after changing ResourceLocation availability again.
    pub fn get_root_status_receipt(
        &self,
        workspace_id: &str,
        workspace_root_id: &str,
        principal_id: &str,
        request_id: &str,
        expected_version: u64,
        action: WorkspaceRootStatusAction,
    ) -> Result<Option<storage_core::CommittedWorkspaceRootStatus>, StoreError> {
        let workspace = self
            .store
            .get_workspace(workspace_id)?
            .ok_or(StoreError::NotFound)?;
        if workspace.owner_principal_id != principal_id {
            return Err(StoreError::NotFound);
        }
        self.store
            .get_workspace_root_status_receipt(&workspace_root_status_request(
                workspace_id,
                workspace_root_id,
                principal_id,
                request_id,
                expected_version,
                action,
            ))
    }

    pub fn change_root_status(
        &self,
        command: ChangeWorkspaceRootStatus,
    ) -> Result<storage_core::CommittedWorkspaceRootStatus, StoreError> {
        for (name, value) in [
            ("workspace_id", command.workspace_id.as_str()),
            ("workspace_root_id", command.workspace_root_id.as_str()),
            ("principal_id", command.principal_id.as_str()),
            ("request_id", command.request_id.as_str()),
        ] {
            require_non_empty(name, value)?;
            if value.contains('\0') {
                return Err(StoreError::Invalid(format!("{name} contains a NUL byte")));
            }
        }
        validate_event_context(&command.event)?;
        let workspace = self
            .store
            .get_workspace(&command.workspace_id)?
            .ok_or(StoreError::NotFound)?;
        if workspace.owner_principal_id != command.principal_id {
            return Err(StoreError::NotFound);
        }
        let resume_runtime = match command.action {
            WorkspaceRootStatusAction::Resume => {
                let runtime_id = command
                    .runtime_id
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(|| {
                        StoreError::Invalid("root resume requires a Runtime".to_owned())
                    })?;
                let incarnation_id = command
                    .runtime_incarnation_id
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(|| {
                        StoreError::Invalid("root resume requires a Runtime incarnation".to_owned())
                    })?;
                Some((runtime_id.to_owned(), incarnation_id.to_owned()))
            }
            _ if command.runtime_id.is_none() && command.runtime_incarnation_id.is_none() => None,
            _ => {
                return Err(StoreError::Invalid(
                    "only root resume accepts a Runtime incarnation".to_owned(),
                ));
            }
        };
        // The request digest contains only stable owner intent. Runtime identity
        // is a resume admission precondition, not part of the idempotency key:
        // retries after daemon restart must replay the committed response.
        let request = workspace_root_status_request(
            &command.workspace_id,
            &command.workspace_root_id,
            &command.principal_id,
            &command.request_id,
            command.expected_version,
            command.action,
        );
        if let Some(receipt) = self.store.get_workspace_root_status_receipt(&request)? {
            return Ok(receipt);
        }
        if command.action == WorkspaceRootStatusAction::Resume {
            return Err(StoreError::Invalid(
                "root Resume requires a fresh filesystem identity proof".to_owned(),
            ));
        }
        if workspace.status != "ACTIVE" {
            return Err(StoreError::Invalid(
                "an archived Workspace is read-only".to_owned(),
            ));
        }
        let current = self
            .store
            .get_workspace_root(&command.workspace_id, &command.workspace_root_id)?
            .ok_or(StoreError::NotFound)?;
        if current.version != command.expected_version {
            return Err(StoreError::Conflict {
                expected: Some(command.expected_version),
                actual: Some(current.version),
            });
        }
        let transition_allowed = match command.action {
            WorkspaceRootStatusAction::Pause => current.status == "ACTIVE",
            WorkspaceRootStatusAction::Resume => current.status == "PAUSED",
            WorkspaceRootStatusAction::Revoke => {
                matches!(current.status.as_str(), "ACTIVE" | "PAUSED" | "UNAVAILABLE")
            }
        };
        if !transition_allowed {
            return Err(StoreError::Conflict {
                expected: Some(command.expected_version),
                actual: Some(current.version),
            });
        }
        let next_version = current
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("WorkspaceRoot version overflow".to_owned()))?;
        let mut root = current;
        let from_status = root.status.clone();
        root.status = command.action.target_status().to_owned();
        root.updated_at = command.event.recorded_at.clone();
        root.version = next_version;
        let event = EventDraft {
            event_id: command.event.event_id,
            workspace_id: root.workspace_id.clone(),
            entity_type: "WorkspaceRoot".to_owned(),
            entity_id: root.workspace_root_id.clone(),
            origin_runtime_id: command.event.origin_runtime_id,
            entity_revision: root.version,
            hlc_timestamp: command.event.hlc_timestamp,
            correlation_id: command.event.correlation_id,
            causation_id: command.event.causation_id,
            schema_version: 1,
            event_type: "workspace.root.status.changed.v1".to_owned(),
            payload: json!({
                "workspace_root_id": root.workspace_root_id,
                "from": from_status,
                "to": command.action.target_status(),
                "reason_code": command.action.reason_code(),
                "aggregate_version": root.version,
            }),
            recorded_at: command.event.recorded_at,
        };
        self.store
            .update_workspace_root_status(WorkspaceRootStatusCommit {
                request,
                expected_version: command.expected_version,
                action: command.action,
                runtime_id: resume_runtime.as_ref().map(|value| value.0.clone()),
                runtime_incarnation_id: resume_runtime.map(|value| value.1),
                root,
                event,
            })
    }
}

fn workspace_root_status_request(
    workspace_id: &str,
    workspace_root_id: &str,
    principal_id: &str,
    request_id: &str,
    expected_version: u64,
    action: WorkspaceRootStatusAction,
) -> WorkspaceCreateRequest {
    WorkspaceCreateRequest {
        principal_id: principal_id.to_owned(),
        request_id: request_id.to_owned(),
        request_payload: json!({
            "operation": action.operation(),
            "workspace_id": workspace_id,
            "workspace_root_id": workspace_root_id,
            "expected_version": expected_version,
        }),
    }
}

fn resource_event(
    context: &EventContext,
    event_id: &str,
    resource: &ResourceRecord,
    event_type: &str,
    entity_type: &str,
    payload: serde_json::Value,
) -> EventDraft {
    EventDraft {
        event_id: event_id.to_owned(),
        workspace_id: resource.workspace_id.clone(),
        entity_type: entity_type.to_owned(),
        entity_id: resource.resource_id.clone(),
        origin_runtime_id: context.origin_runtime_id.clone(),
        entity_revision: resource.version,
        hlc_timestamp: context.hlc_timestamp.clone(),
        correlation_id: context.correlation_id.clone(),
        causation_id: context.causation_id.clone(),
        schema_version: 1,
        event_type: event_type.to_owned(),
        payload,
        recorded_at: context.recorded_at.clone(),
    }
}

impl<S> ResourceUploadService<S>
where
    S: ResourceUploadStore + WorkspaceStore,
{
    pub fn new(store: S) -> Self {
        Self { store }
    }

    pub fn create_session(
        &self,
        command: CreateResourceUploadSession,
    ) -> Result<ResourceUploadSessionRecord, StoreError> {
        require_non_empty("upload_id", &command.upload_id)?;
        require_non_empty("principal_id", &command.principal_id)?;
        require_non_empty("request_id", &command.request_id)?;
        require_non_empty("display_name", &command.display_name)?;
        require_non_empty("media_type", &command.media_type)?;
        require_non_empty("expires_at", &command.expires_at)?;
        validate_event_context(&command.event)?;

        let mut payload = json!({
            "operation": "resource.upload.create.v1",
            "workspace_id": command.workspace_id,
            "display_name": command.display_name,
            "media_type": command.media_type,
            "size_bytes": command.size_bytes,
            "expected_digest": command.expected_digest,
            "context_document": command.context_document,
        });
        if let Some(folder_import) = &command.folder_import {
            payload["folder_import"] = json!(folder_import);
        }
        let request = WorkspaceCreateRequest {
            principal_id: command.principal_id.clone(),
            request_id: command.request_id.clone(),
            request_payload: payload,
        };
        if let Some(receipt) = self.store.get_create_receipt(&request)? {
            return Ok(receipt);
        }

        let workspace = self
            .store
            .get_workspace(&command.workspace_id)?
            .ok_or(StoreError::NotFound)?;
        if workspace.owner_principal_id != command.principal_id {
            return Err(StoreError::NotFound);
        }
        if workspace.status != "ACTIVE" {
            return Err(StoreError::Invalid(
                "an archived Workspace is read-only".to_owned(),
            ));
        }

        let session = ResourceUploadSessionRecord {
            upload_id: command.upload_id,
            workspace_id: command.workspace_id.clone(),
            display_name: command.display_name,
            media_type: command.media_type,
            expected_size_bytes: command.size_bytes,
            expected_digest: Some(command.expected_digest),
            context_document: command.context_document.clone(),
            folder_import: command.folder_import,
            resource_id: None,
            committed_resource_id: None,
            expected_resource_version: None,
            parent_revision_ids: Vec::new(),
            chunk_size_bytes: 4_194_304,
            received_ranges: Vec::new(),
            next_missing_offset: 0,
            state: ResourceUploadState::Open,
            expires_at: command.expires_at,
            created_at: command.event.recorded_at.clone(),
            version: 1,
            progress_version: 1,
        };
        session.validate_initial_metadata()?;

        if command.context_document.as_ref().is_some_and(|metadata| {
            !valid_context_document_metadata(metadata, &command.workspace_id, &command.principal_id)
        }) {
            return Err(StoreError::Invalid(
                "Context Document metadata does not match the authenticated owner and Workspace"
                    .to_owned(),
            ));
        }

        let event = EventDraft {
            event_id: command.event.event_id,
            workspace_id: session.workspace_id.clone(),
            entity_type: "ResourceUpload".to_owned(),
            entity_id: session.upload_id.clone(),
            origin_runtime_id: command.event.origin_runtime_id,
            entity_revision: session.version,
            hlc_timestamp: command.event.hlc_timestamp,
            correlation_id: command.event.correlation_id,
            causation_id: command.event.causation_id,
            schema_version: 1,
            event_type: "resource.upload.created.v1".to_owned(),
            payload: json!({
                "upload_id": session.upload_id,
                "workspace_id": session.workspace_id,
                "expected_size_bytes": session.expected_size_bytes,
                "expected_digest": session.expected_digest,
                "chunk_size_bytes": session.chunk_size_bytes,
                "expires_at": session.expires_at,
                "aggregate_version": session.version,
            }),
            recorded_at: command.event.recorded_at,
        };
        self.store.create(request, session, event)
    }

    pub fn create_revision_session(
        &self,
        command: CreateResourceRevisionUploadSession,
    ) -> Result<ResourceUploadSessionRecord, StoreError> {
        require_non_empty("upload_id", &command.upload_id)?;
        require_non_empty("resource_id", &command.resource_id)?;
        require_non_empty("principal_id", &command.principal_id)?;
        require_non_empty("request_id", &command.request_id)?;
        require_non_empty("media_type", &command.media_type)?;
        require_non_empty("expires_at", &command.expires_at)?;
        validate_event_context(&command.event)?;
        if command.expected_resource_version == 0
            || command.media_type.len() > 160
            || command.size_bytes > 104_857_600
            || !is_sha256_digest(&command.expected_digest)
            || command.parent_revision_ids.is_empty()
            || command.parent_revision_ids.len() > 16
            || command
                .parent_revision_ids
                .iter()
                .any(|value| value.trim().is_empty())
        {
            return Err(StoreError::Invalid(
                "Resource revision upload metadata is invalid".to_owned(),
            ));
        }
        let payload = json!({
            "operation": "resource.revision.upload.create.v1",
            "workspace_id": command.workspace_id,
            "resource_id": command.resource_id,
            "expected_resource_version": command.expected_resource_version,
            "parent_revision_ids": command.parent_revision_ids,
            "media_type": command.media_type,
            "size_bytes": command.size_bytes,
            "expected_digest": command.expected_digest,
        });
        let request = WorkspaceCreateRequest {
            principal_id: command.principal_id.clone(),
            request_id: command.request_id.clone(),
            request_payload: payload,
        };
        if let Some(receipt) = self.store.get_create_receipt(&request)? {
            return Ok(receipt);
        }
        let workspace = self
            .store
            .get_workspace(&command.workspace_id)?
            .ok_or(StoreError::NotFound)?;
        if workspace.owner_principal_id != command.principal_id {
            return Err(StoreError::NotFound);
        }
        if workspace.status != "ACTIVE" {
            return Err(StoreError::Invalid(
                "an archived Workspace is read-only".to_owned(),
            ));
        }

        let session = ResourceUploadSessionRecord {
            upload_id: command.upload_id,
            workspace_id: command.workspace_id.clone(),
            // ResourceUploadStore derives the display name from the authorized Resource
            // row before persisting its snapshot and response.
            display_name: String::new(),
            media_type: command.media_type,
            expected_size_bytes: command.size_bytes,
            expected_digest: Some(command.expected_digest),
            context_document: None,
            folder_import: None,
            resource_id: Some(command.resource_id.clone()),
            committed_resource_id: None,
            expected_resource_version: Some(command.expected_resource_version),
            parent_revision_ids: command.parent_revision_ids.clone(),
            chunk_size_bytes: 4_194_304,
            received_ranges: Vec::new(),
            next_missing_offset: 0,
            state: ResourceUploadState::Open,
            expires_at: command.expires_at,
            created_at: command.event.recorded_at.clone(),
            version: 1,
            progress_version: 1,
        };
        let event = EventDraft {
            event_id: command.event.event_id,
            workspace_id: session.workspace_id.clone(),
            entity_type: "ResourceUpload".to_owned(),
            entity_id: session.upload_id.clone(),
            origin_runtime_id: command.event.origin_runtime_id,
            entity_revision: session.version,
            hlc_timestamp: command.event.hlc_timestamp,
            correlation_id: command.event.correlation_id,
            causation_id: command.event.causation_id,
            schema_version: 1,
            event_type: "resource.upload.created.v1".to_owned(),
            payload: json!({
                "upload_id": session.upload_id,
                "workspace_id": session.workspace_id,
                "expected_size_bytes": session.expected_size_bytes,
                "expected_digest": session.expected_digest,
                "chunk_size_bytes": session.chunk_size_bytes,
                "expires_at": session.expires_at,
                "resource_id": command.resource_id,
                "expected_resource_version": command.expected_resource_version,
                "parent_revision_ids": command.parent_revision_ids,
                "aggregate_version": session.version,
            }),
            recorded_at: command.event.recorded_at,
        };
        self.store.create_revision(request, session, event)
    }
}

fn valid_context_document_metadata(
    metadata: &serde_json::Value,
    workspace_id: &str,
    principal_id: &str,
) -> bool {
    let Some(object) = metadata.as_object() else {
        return false;
    };
    if object.len() != 2 || !object.contains_key("kind") || !object.contains_key("owner_ref") {
        return false;
    }
    let owner = metadata.get("owner_ref");
    match metadata.get("kind").and_then(serde_json::Value::as_str) {
        Some("PERSONAL_PROFILE") => owner.is_some_and(|owner| {
            owner.as_object().is_some_and(|object| {
                object.len() == 2
                    && object.contains_key("kind")
                    && object.contains_key("principal_id")
            }) && owner.get("kind").and_then(serde_json::Value::as_str) == Some("USER")
                && owner
                    .get("principal_id")
                    .and_then(serde_json::Value::as_str)
                    == Some(principal_id)
        }),
        Some("WORKSPACE_NOTES") => owner.is_some_and(|owner| {
            owner.as_object().is_some_and(|object| {
                object.len() == 2
                    && object.contains_key("kind")
                    && object.contains_key("workspace_id")
            }) && owner.get("kind").and_then(serde_json::Value::as_str) == Some("WORKSPACE")
                && owner
                    .get("workspace_id")
                    .and_then(serde_json::Value::as_str)
                    == Some(workspace_id)
        }),
        // Coworker/Goal ownership requires their authoritative aggregate services.
        _ => false,
    }
}

pub struct WorkspaceService<S> {
    store: S,
}

