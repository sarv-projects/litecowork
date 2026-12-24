impl<S: WorkspaceStore> WorkspaceService<S> {
    pub fn new(store: S) -> Self {
        Self { store }
    }

    pub fn create(&self, command: CreateWorkspace) -> Result<CommittedWorkspace, StoreError> {
        let (workspace, event) = build_workspace_commit(command, ReplicationPolicy::LocalOnly)?;
        self.store.commit_workspace(None, workspace, event)
    }

    pub fn create_with_policy(
        &self,
        command: CreateWorkspace,
        policy: ReplicationPolicy,
    ) -> Result<CommittedWorkspace, StoreError> {
        validate_initial_replication_policy(&policy)?;
        let (workspace, event) = build_workspace_commit(command, policy)?;
        self.store.commit_workspace(None, workspace, event)
    }

    pub fn create_idempotent(
        &self,
        command: CreateWorkspace,
        request_id: String,
        request_payload: serde_json::Value,
    ) -> Result<CommittedWorkspace, StoreError>
    where
        S: IdempotentWorkspaceStore,
    {
        let request = WorkspaceCreateRequest {
            principal_id: command.owner_principal_id.clone(),
            request_id,
            request_payload,
        };
        let (workspace, event) = build_workspace_commit(command, ReplicationPolicy::LocalOnly)?;
        self.store
            .create_workspace_idempotent(request, workspace, event)
    }

    pub fn create_idempotent_with_policy(
        &self,
        command: CreateWorkspace,
        policy: ReplicationPolicy,
        request_id: String,
        request_payload: serde_json::Value,
    ) -> Result<CommittedWorkspace, StoreError>
    where
        S: IdempotentWorkspaceStore,
    {
        validate_initial_replication_policy(&policy)?;
        let request = WorkspaceCreateRequest {
            principal_id: command.owner_principal_id.clone(),
            request_id,
            request_payload,
        };
        let (workspace, event) = build_workspace_commit(command, policy)?;
        self.store
            .create_workspace_idempotent(request, workspace, event)
    }

    /// Archives one owned Workspace through the same idempotent aggregate transaction
    /// used by its versioned event. SQLite performs the authoritative quiescence checks
    /// while holding the write transaction, after exact receipt lookup.
    pub fn archive_idempotent(
        &self,
        command: ArchiveWorkspace,
        request_id: String,
        request_payload: serde_json::Value,
    ) -> Result<CommittedWorkspace, StoreError>
    where
        S: IdempotentWorkspaceStore,
    {
        require_non_empty("workspace_id", &command.workspace_id)?;
        require_non_empty("principal_id", &command.principal_id)?;
        require_non_empty("request_id", &request_id)?;
        if request_payload
            .get("operation")
            .and_then(serde_json::Value::as_str)
            != Some("workspace.archive.v1")
            || request_payload
                .get("workspace_id")
                .and_then(serde_json::Value::as_str)
                != Some(command.workspace_id.as_str())
            || request_payload
                .get("expected_version")
                .and_then(serde_json::Value::as_u64)
                != Some(command.expected_version)
        {
            return Err(StoreError::Invalid(
                "Workspace archive request payload does not match the command".to_owned(),
            ));
        }
        validate_event_context(&command.event)?;

        let mut workspace = self
            .store
            .get_workspace(&command.workspace_id)?
            .ok_or(StoreError::NotFound)?;
        if workspace.owner_principal_id != command.principal_id {
            return Err(StoreError::NotFound);
        }
        if workspace.status != "ACTIVE" && workspace.status != "ARCHIVED" {
            return Err(StoreError::Invalid(
                "Workspace archive transition is not ACTIVE -> ARCHIVED".to_owned(),
            ));
        }
        let archived_version = command
            .expected_version
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("Workspace version is exhausted".to_owned()))?;
        workspace.status = "ARCHIVED".to_owned();
        workspace.version = archived_version;
        workspace.updated_at = command.event.recorded_at.clone();

        let event = EventDraft {
            event_id: command.event.event_id,
            workspace_id: workspace.workspace_id.clone(),
            entity_type: "Workspace".to_owned(),
            entity_id: workspace.workspace_id.clone(),
            origin_runtime_id: command.event.origin_runtime_id,
            entity_revision: archived_version,
            hlc_timestamp: command.event.hlc_timestamp,
            correlation_id: command.event.correlation_id,
            causation_id: command.event.causation_id,
            schema_version: 1,
            event_type: "workspace.archived.v1".to_owned(),
            payload: json!({
                "workspace_id": workspace.workspace_id,
                "archived_by": {"kind": "USER", "principal_id": command.principal_id},
                "aggregate_version": archived_version,
            }),
            recorded_at: command.event.recorded_at,
        };
        self.store.commit_workspace_idempotent(
            WorkspaceCreateRequest {
                principal_id: command.principal_id,
                request_id,
                request_payload,
            },
            command.expected_version,
            workspace,
            event,
        )
    }

    /// Renames an owned ACTIVE Workspace with an exact receipt lookup first, so a
    /// retried request replays its original result and a reused key with a
    /// different payload conflicts. The version CAS and the renamed event commit in
    /// one storage transaction.
    pub fn rename_idempotent(
        &self,
        command: RenameWorkspace,
        request_id: String,
        request_payload: serde_json::Value,
    ) -> Result<CommittedWorkspace, StoreError>
    where
        S: IdempotentWorkspaceStore,
    {
        require_non_empty("workspace_id", &command.workspace_id)?;
        require_non_empty("principal_id", &command.principal_id)?;
        require_non_empty("request_id", &request_id)?;
        if command.expected_version == 0 {
            return Err(StoreError::Invalid(
                "expected Workspace version must be positive".to_owned(),
            ));
        }
        let name = command.name.trim().to_owned();
        if name.is_empty()
            || name.chars().count() > MAX_WORKSPACE_NAME_CHARS
            || name.chars().any(char::is_control)
        {
            return Err(StoreError::Invalid(
                WORKSPACE_NAME_INVALID_MESSAGE.to_owned(),
            ));
        }
        if request_payload
            .get("operation")
            .and_then(serde_json::Value::as_str)
            != Some("workspace.rename.v1")
            || request_payload
                .get("workspace_id")
                .and_then(serde_json::Value::as_str)
                != Some(command.workspace_id.as_str())
            || request_payload
                .get("expected_version")
                .and_then(serde_json::Value::as_u64)
                != Some(command.expected_version)
            || request_payload
                .get("name")
                .and_then(serde_json::Value::as_str)
                != Some(name.as_str())
        {
            return Err(StoreError::Invalid(
                "Workspace rename request payload does not match the command".to_owned(),
            ));
        }
        validate_event_context(&command.event)?;
        if let Some(committed) = self.store.get_workspace_commit_receipt(
            &command.principal_id,
            &request_id,
            &request_payload,
        )? {
            return Ok(committed);
        }

        let mut workspace = self
            .store
            .get_workspace(&command.workspace_id)?
            .ok_or(StoreError::NotFound)?;
        if workspace.owner_principal_id != command.principal_id {
            return Err(StoreError::NotFound);
        }
        if workspace.version != command.expected_version {
            return Err(StoreError::Conflict {
                expected: Some(command.expected_version),
                actual: Some(workspace.version),
            });
        }
        if workspace.status != "ACTIVE" {
            return Err(StoreError::Invalid(
                "an archived Workspace is read-only".to_owned(),
            ));
        }
        let previous_name = workspace.name.clone();
        let next_version = command
            .expected_version
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("Workspace version is exhausted".to_owned()))?;
        workspace.name = name.clone();
        workspace.version = next_version;
        workspace.updated_at = command.event.recorded_at.clone();
        let event = EventDraft {
            event_id: command.event.event_id,
            workspace_id: workspace.workspace_id.clone(),
            entity_type: "Workspace".to_owned(),
            entity_id: workspace.workspace_id.clone(),
            origin_runtime_id: command.event.origin_runtime_id,
            entity_revision: next_version,
            hlc_timestamp: command.event.hlc_timestamp,
            correlation_id: command.event.correlation_id,
            causation_id: command.event.causation_id,
            schema_version: 1,
            event_type: "workspace.renamed.v1".to_owned(),
            payload: json!({
                "workspace_id": workspace.workspace_id,
                "from_name": previous_name,
                "to_name": name,
                "changed_by": {"kind": "USER", "principal_id": command.principal_id},
                "aggregate_version": next_version,
            }),
            recorded_at: command.event.recorded_at,
        };
        self.store.commit_workspace_idempotent(
            WorkspaceCreateRequest {
                principal_id: command.principal_id,
                request_id,
                request_payload,
            },
            command.expected_version,
            workspace,
            event,
        )
    }

    pub fn change_replication_policy(
        &self,
        command: ChangeReplicationPolicy,
    ) -> Result<CommittedWorkspace, StoreError> {
        let (expected_version, workspace, event) =
            self.build_replication_policy_change(command, true)?;
        self.store
            .commit_workspace(Some(expected_version), workspace, event)
    }

    pub fn change_replication_policy_idempotent(
        &self,
        command: ChangeReplicationPolicy,
        principal_id: String,
        request_id: String,
        request_payload: serde_json::Value,
    ) -> Result<CommittedWorkspace, StoreError>
    where
        S: IdempotentWorkspaceStore,
    {
        if let Some(committed) =
            self.store
                .get_workspace_commit_receipt(&principal_id, &request_id, &request_payload)?
        {
            return Ok(committed);
        }
        let (expected_version, workspace, event) =
            self.build_replication_policy_change(command, false)?;
        self.store.commit_workspace_idempotent(
            WorkspaceCreateRequest {
                principal_id,
                request_id,
                request_payload,
            },
            expected_version,
            workspace,
            event,
        )
    }

    /// Sets or clears the Workspace lead used for future admissions. The storage
    /// adapter atomically checks that a selected binding is enabled, lead-eligible,
    /// and belongs to this Workspace while committing the versioned Workspace event.
    pub fn set_default_agent_binding_idempotent(
        &self,
        command: SetWorkspaceDefaultAgentBinding,
    ) -> Result<storage_core::CommittedWorkspace, StoreError>
    where
        S: IdempotentWorkspaceStore,
    {
        require_non_empty("workspace_id", &command.workspace_id)?;
        require_non_empty("principal_id", &command.principal_id)?;
        require_non_empty("request_id", &command.request_id)?;
        if command.expected_version == 0 {
            return Err(StoreError::Invalid(
                "expected Workspace version must be positive".to_owned(),
            ));
        }
        if command
            .agent_binding_id
            .as_ref()
            .is_some_and(|value| value.trim().is_empty())
        {
            return Err(StoreError::Invalid(
                "AgentBinding ID must not be empty".to_owned(),
            ));
        }
        validate_event_context(&command.event)?;

        let mut workspace = self
            .store
            .get_workspace(&command.workspace_id)?
            .ok_or(StoreError::NotFound)?;
        if workspace.status != "ACTIVE" {
            return Err(StoreError::Invalid(
                "an archived Workspace is read-only".to_owned(),
            ));
        }

        let previous = workspace.default_agent_binding_id.clone();
        workspace.default_agent_binding_id = command.agent_binding_id.clone();
        workspace.version = workspace
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("Workspace version overflow".to_owned()))?;
        workspace.updated_at = command.event.recorded_at.clone();
        let event = EventDraft {
            event_id: command.event.event_id,
            workspace_id: workspace.workspace_id.clone(),
            entity_type: "Workspace".to_owned(),
            entity_id: workspace.workspace_id.clone(),
            origin_runtime_id: command.event.origin_runtime_id,
            entity_revision: workspace.version,
            hlc_timestamp: command.event.hlc_timestamp,
            correlation_id: command.event.correlation_id,
            causation_id: command.event.causation_id,
            schema_version: 1,
            event_type: "workspace.default_agent_binding.changed.v1".to_owned(),
            payload: serde_json::json!({
                "workspace_id": workspace.workspace_id,
                "from_agent_binding_id": previous,
                "to_agent_binding_id": workspace.default_agent_binding_id,
                "changed_by": {"kind": "USER", "principal_id": command.principal_id},
                "aggregate_version": workspace.version,
            }),
            recorded_at: command.event.recorded_at,
        };
        self.store.commit_workspace_idempotent(
            WorkspaceCreateRequest {
                principal_id: command.principal_id,
                request_id: command.request_id,
                request_payload: command.request_payload,
            },
            command.expected_version,
            workspace,
            event,
        )
    }

    /// Sets or clears the primary Coworker for future work. Existing Task origins
    /// are immutable and are not changed by this Workspace preference.
    pub fn set_primary_coworker_idempotent(
        &self,
        command: SetWorkspacePrimaryCoworker,
    ) -> Result<storage_core::CommittedWorkspace, StoreError>
    where
        S: IdempotentWorkspaceStore,
    {
        require_non_empty("workspace_id", &command.workspace_id)?;
        require_non_empty("principal_id", &command.principal_id)?;
        require_non_empty("request_id", &command.request_id)?;
        if command.expected_version == 0 {
            return Err(StoreError::Invalid(
                "expected Workspace version must be positive".to_owned(),
            ));
        }
        if command
            .coworker_id
            .as_ref()
            .is_some_and(|value| value.trim().is_empty())
        {
            return Err(StoreError::Invalid(
                "Coworker ID must not be empty".to_owned(),
            ));
        }
        validate_event_context(&command.event)?;

        let mut workspace = self
            .store
            .get_workspace(&command.workspace_id)?
            .ok_or(StoreError::NotFound)?;
        if workspace.status != "ACTIVE" {
            return Err(StoreError::Invalid(
                "an archived Workspace is read-only".to_owned(),
            ));
        }

        let previous = workspace.primary_coworker_id.clone();
        workspace.primary_coworker_id = command.coworker_id.clone();
        workspace.version = workspace
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("Workspace version overflow".to_owned()))?;
        workspace.updated_at = command.event.recorded_at.clone();
        let event = EventDraft {
            event_id: command.event.event_id,
            workspace_id: workspace.workspace_id.clone(),
            entity_type: "Workspace".to_owned(),
            entity_id: workspace.workspace_id.clone(),
            origin_runtime_id: command.event.origin_runtime_id,
            entity_revision: workspace.version,
            hlc_timestamp: command.event.hlc_timestamp,
            correlation_id: command.event.correlation_id,
            causation_id: command.event.causation_id,
            schema_version: 1,
            event_type: "workspace.primary_coworker.changed.v1".to_owned(),
            payload: serde_json::json!({
                "workspace_id": workspace.workspace_id,
                "from_coworker_id": previous,
                "to_coworker_id": workspace.primary_coworker_id,
                "changed_by": {"kind": "USER", "principal_id": command.principal_id},
                "aggregate_version": workspace.version,
            }),
            recorded_at: command.event.recorded_at,
        };
        self.store.commit_workspace_idempotent(
            WorkspaceCreateRequest {
                principal_id: command.principal_id,
                request_id: command.request_id,
                request_payload: command.request_payload,
            },
            command.expected_version,
            workspace,
            event,
        )
    }

    pub fn create_instruction_revision_idempotent(
        &self,
        command: CreateWorkspaceInstructionRevision,
        request_id: String,
        request_payload: serde_json::Value,
    ) -> Result<CommittedWorkspaceInstructionRevision, StoreError>
    where
        S: IdempotentWorkspaceStore,
    {
        require_non_empty("workspace_id", &command.workspace_id)?;
        require_non_empty("principal_id", &command.authored_by_principal_id)?;
        validate_event_context(&command.event)?;
        if let Some(committed) = self.store.get_workspace_instruction_revision_receipt(
            &command.authored_by_principal_id,
            &request_id,
            &request_payload,
        )? {
            return Ok(committed);
        }
        let mut workspace = self
            .store
            .get_workspace(&command.workspace_id)?
            .ok_or(StoreError::NotFound)?;
        if workspace.status != "ACTIVE" {
            return Err(StoreError::Invalid(
                "an archived Workspace is read-only".to_owned(),
            ));
        }
        let expected_revision = workspace
            .current_instruction_revision
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("instruction revision overflow".to_owned()))?;
        workspace.current_instruction_revision = Some(expected_revision);
        workspace.version = workspace
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("Workspace version overflow".to_owned()))?;
        workspace.updated_at = command.event.recorded_at.clone();
        let instruction_revision = WorkspaceInstructionRevisionRecord {
            workspace_id: workspace.workspace_id.clone(),
            revision: expected_revision,
            parent_revisions: command.parent_revisions,
            content_ref: command.content_ref,
            content_digest: command.content_digest,
            authored_by: serde_json::json!({
                "kind": "USER",
                "principal_id": command.authored_by_principal_id,
            }),
            created_at: command.event.recorded_at.clone(),
        };
        let event = EventDraft {
            event_id: command.event.event_id,
            workspace_id: workspace.workspace_id.clone(),
            entity_type: "Workspace".to_owned(),
            entity_id: workspace.workspace_id.clone(),
            origin_runtime_id: command.event.origin_runtime_id,
            entity_revision: workspace.version,
            hlc_timestamp: command.event.hlc_timestamp,
            correlation_id: command.event.correlation_id,
            causation_id: command.event.causation_id,
            schema_version: 1,
            event_type: "workspace.instructions.revision.created.v1".to_owned(),
            payload: serde_json::json!({
                "workspace_id": workspace.workspace_id,
                "revision": instruction_revision.revision,
                "parent_revisions": instruction_revision.parent_revisions,
                "content_ref": instruction_revision.content_ref,
                "content_digest": instruction_revision.content_digest,
                "authored_by": instruction_revision.authored_by,
            }),
            recorded_at: command.event.recorded_at,
        };
        self.store.create_workspace_instruction_revision_idempotent(
            WorkspaceCreateRequest {
                principal_id: command.authored_by_principal_id,
                request_id,
                request_payload,
            },
            command.expected_version,
            workspace,
            instruction_revision,
            event,
        )
    }

    fn build_replication_policy_change(
        &self,
        mut command: ChangeReplicationPolicy,
        enforce_expected_version: bool,
    ) -> Result<(u64, storage_core::Workspace, EventDraft), StoreError> {
        require_non_empty("workspace_id", &command.workspace_id)?;
        validate_event_context(&command.event)?;

        let mut workspace = self
            .store
            .get_workspace(&command.workspace_id)?
            .ok_or(StoreError::NotFound)?;

        if enforce_expected_version && workspace.version != command.expected_version {
            return Err(StoreError::Conflict {
                expected: Some(command.expected_version),
                actual: Some(workspace.version),
            });
        }
        if workspace.status != "ACTIVE" {
            return Err(StoreError::Invalid(
                "an archived Workspace is read-only".to_owned(),
            ));
        }
        if command.policy == ReplicationPolicy::SelectedFolders {
            if command.replication_scope_root_ids.is_empty() {
                return Err(StoreError::Invalid(
                    "SELECTED_FOLDERS requires one or more active WorkspaceRoots".to_owned(),
                ));
            }
            let mut unique_root_ids = std::collections::BTreeSet::new();
            for root_id in &command.replication_scope_root_ids {
                require_non_empty("workspace_root_id", root_id)?;
                if !unique_root_ids.insert(root_id) {
                    return Err(StoreError::Invalid(
                        "selected WorkspaceRoot IDs must be unique".to_owned(),
                    ));
                }
            }
            command.replication_scope_root_ids.sort_unstable();
        }
        if command.policy != ReplicationPolicy::SelectedFolders
            && !command.replication_scope_root_ids.is_empty()
        {
            return Err(StoreError::Invalid(
                "replication roots are valid only with SELECTED_FOLDERS".to_owned(),
            ));
        }

        let previous_policy = workspace.replication_policy.clone();
        workspace.replication_policy = command.policy;
        workspace.replication_scope_root_ids = command.replication_scope_root_ids;
        workspace.version += 1;
        workspace.updated_at = command.event.recorded_at.clone();

        let event = EventDraft {
            event_id: command.event.event_id,
            workspace_id: workspace.workspace_id.clone(),
            entity_type: "Workspace".to_owned(),
            entity_id: workspace.workspace_id.clone(),
            origin_runtime_id: command.event.origin_runtime_id,
            entity_revision: workspace.version,
            hlc_timestamp: command.event.hlc_timestamp,
            correlation_id: command.event.correlation_id,
            causation_id: command.event.causation_id,
            schema_version: 1,
            event_type: "workspace.replication_policy.changed.v1".to_owned(),
            payload: json!({
                "workspace_id": workspace.workspace_id,
                "from": previous_policy.as_str(),
                "to": workspace.replication_policy.as_str(),
                "replication_scope_root_ids": workspace.replication_scope_root_ids,
                "aggregate_version": workspace.version,
            }),
            recorded_at: command.event.recorded_at,
        };

        Ok((command.expected_version, workspace, event))
    }
}

fn validate_initial_replication_policy(policy: &ReplicationPolicy) -> Result<(), StoreError> {
    if *policy == ReplicationPolicy::SelectedFolders {
        return Err(StoreError::Invalid(
            "SELECTED_FOLDERS requires WorkspaceRoots created after the Workspace".to_owned(),
        ));
    }
    Ok(())
}

fn build_workspace_commit(
    command: CreateWorkspace,
    replication_policy: ReplicationPolicy,
) -> Result<(Workspace, EventDraft), StoreError> {
    require_non_empty("workspace_id", &command.workspace_id)?;
    require_non_empty("workspace name", command.name.trim())?;
    require_non_empty("owner_principal_id", &command.owner_principal_id)?;
    validate_event_context(&command.event)?;

    let workspace = Workspace {
        workspace_id: command.workspace_id.clone(),
        name: command.name.trim().to_owned(),
        owner_principal_id: command.owner_principal_id.clone(),
        replication_policy,
        replication_scope_root_ids: Vec::new(),
        current_instruction_revision: None,
        default_agent_binding_id: None,
        primary_coworker_id: None,
        hub_runtime_id: None,
        status: "ACTIVE".to_owned(),
        created_at: command.event.recorded_at.clone(),
        updated_at: command.event.recorded_at.clone(),
        version: 1,
    };

    let event = EventDraft {
        event_id: command.event.event_id,
        workspace_id: workspace.workspace_id.clone(),
        entity_type: "Workspace".to_owned(),
        entity_id: workspace.workspace_id.clone(),
        origin_runtime_id: command.event.origin_runtime_id,
        entity_revision: workspace.version,
        hlc_timestamp: command.event.hlc_timestamp,
        correlation_id: command.event.correlation_id,
        causation_id: command.event.causation_id,
        schema_version: 1,
        event_type: "workspace.created.v1".to_owned(),
        payload: json!({
            "workspace_id": workspace.workspace_id,
            "owner_principal_id": workspace.owner_principal_id,
            "replication_policy": workspace.replication_policy.as_str(),
            "replication_scope_root_ids": workspace.replication_scope_root_ids,
        }),
        recorded_at: command.event.recorded_at,
    };

    Ok((workspace, event))
}

fn validate_workspace_root_scan_command(command: &ScanWorkspaceRoot) -> Result<(), StoreError> {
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
    if command.expected_version == 0 || command.request_id.len() > 200 {
        return Err(StoreError::Invalid(
            "WorkspaceRoot scan precondition is invalid".to_owned(),
        ));
    }
    Ok(())
}

fn workspace_root_scan_receipt_request(command: &ScanWorkspaceRoot) -> WorkspaceCreateRequest {
    WorkspaceCreateRequest {
        principal_id: command.principal_id.clone(),
        request_id: command.request_id.clone(),
        request_payload: json!({
            "operation": "workspace.root.scan.v1",
            "workspace_id": command.workspace_id,
            "workspace_root_id": command.workspace_root_id,
            "root_version": command.expected_version,
        }),
    }
}

fn require_non_empty(field: &str, value: &str) -> Result<(), StoreError> {
    if value.trim().is_empty() {
        return Err(StoreError::Invalid(format!("{field} must not be empty")));
    }
    Ok(())
}

fn validate_event_context(context: &EventContext) -> Result<(), StoreError> {
    require_non_empty("event_id", &context.event_id)?;
    require_non_empty("origin_runtime_id", &context.origin_runtime_id)?;
    require_non_empty("hlc_timestamp", &context.hlc_timestamp)?;
    require_non_empty("correlation_id", &context.correlation_id)?;
    require_non_empty("recorded_at", &context.recorded_at)?;
    Ok(())
}

fn validate_status_event_context(
    context: &ContextDocumentStatusEventContext,
) -> Result<(), StoreError> {
    for (name, value) in [
        ("event_id", context.event_id.as_str()),
        ("origin_runtime_id", context.origin_runtime_id.as_str()),
        ("hlc_timestamp", context.hlc_timestamp.as_str()),
        ("correlation_id", context.correlation_id.as_str()),
        ("recorded_at", context.recorded_at.as_str()),
    ] {
        require_non_empty(name, value)?;
        if value.contains('\0') {
            return Err(StoreError::Invalid(format!("{name} contains a NUL byte")));
        }
    }
    Ok(())
}

include!("../lib_tests.rs");
