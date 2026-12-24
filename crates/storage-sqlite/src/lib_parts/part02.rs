impl SqliteWorkspaceStore {
    pub fn open(
        database_path: impl AsRef<Path>,
        blobs: Arc<dyn BlobStore>,
        config: SqliteConfig,
    ) -> Result<Self, StoreError> {
        if config.writer_queue_capacity == 0 {
            return Err(StoreError::Invalid(
                "writer queue capacity must be greater than zero".to_owned(),
            ));
        }
        let database_path = database_path.as_ref().to_path_buf();
        let parent = database_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .ok_or_else(|| {
                StoreError::Invalid(
                    "SQLite database must be inside an explicit private state directory".to_owned(),
                )
            })?;
        ensure_private_directory(parent)?;
        let file_name = database_path.file_name().ok_or_else(|| {
            StoreError::Invalid("SQLite database path must name a file".to_owned())
        })?;
        let lock_database_path = fs::canonicalize(parent)
            .map_err(map_io_error)?
            .join(file_name);

        let (sender, receiver) = mpsc::sync_channel(config.writer_queue_capacity);
        let (ready_sender, ready_receiver) = mpsc::sync_channel(1);
        let worker_path = database_path.clone();
        let worker_config = config.clone();
        let worker_blobs = Arc::clone(&blobs);
        let join = thread::Builder::new()
            .name("litecowork-sqlite-writer".to_owned())
            .spawn(move || {
                writer_loop(
                    worker_path,
                    worker_config,
                    worker_blobs,
                    receiver,
                    ready_sender,
                )
            })
            .map_err(|error| StoreError::Io(error.to_string()))?;

        match ready_receiver.recv() {
            Ok(Ok(())) => Ok(Self {
                inner: Arc::new(Inner {
                    sender,
                    join: Mutex::new(Some(join)),
                    blobs,
                    database_path: lock_database_path,
                    writer_metrics: SqliteWriterMetrics::default(),
                }),
            }),
            Ok(Err(error)) => {
                let _ = join.join();
                Err(error)
            }
            Err(_) => {
                let _ = join.join();
                Err(StoreError::ExecutorStopped)
            }
        }
    }

    pub fn rebuild_workspace_projection(
        &self,
        workspace_id: &str,
    ) -> Result<Option<Workspace>, StoreError> {
        let events = self.read_workspace_events(workspace_id)?;
        if events.is_empty() {
            return Ok(None);
        }

        let mut projection: Option<Workspace> = None;
        let mut previous_revision = 0_u64;
        for event in events {
            let state_ref = &event.aggregate_state_ref;
            if event.entity_revision != state_ref.entity_revision
                || event.entity_revision != previous_revision + 1
            {
                return Err(StoreError::Integrity(
                    "Workspace event revisions are not contiguous".to_owned(),
                ));
            }
            let bytes =
                self.inner
                    .blobs
                    .get(workspace_id, BlobPurpose::AggregateState, &state_ref.blob)?;
            let value: Workspace = serde_json::from_slice(&bytes)
                .map_err(|error| StoreError::Integrity(error.to_string()))?;
            let canonical = canonical_json(&value)?;
            if canonical != bytes
                || value.workspace_id != workspace_id
                || value.version != event.entity_revision
            {
                return Err(StoreError::Integrity(
                    "Workspace aggregate-state blob does not match its event".to_owned(),
                ));
            }
            let expected_payload_digest = digest(&canonical_json(&event.payload)?);
            if expected_payload_digest != event.payload_digest {
                return Err(StoreError::Integrity(
                    "event payload digest does not match canonical payload".to_owned(),
                ));
            }
            previous_revision = event.entity_revision;
            projection = Some(value);
        }
        Ok(projection)
    }

    pub fn sqlite_version(&self) -> Result<String, StoreError> {
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::SqliteVersion {
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    /// Lists all stored Workspaces by `created_at` ascending, then ID ascending.
    pub fn list_workspaces(&self) -> Result<Vec<Workspace>, StoreError> {
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ListWorkspaces {
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    /// Returns a stable descending page. The pair must come from a previous row so
    /// concurrent inserts before the cursor do not shift already-read results.
    pub fn list_resources_page(
        &self,
        workspace_id: &str,
        after_created_at: Option<&str>,
        after_resource_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ResourceSummary>, StoreError> {
        if workspace_id.trim().is_empty()
            || !(1..=101).contains(&limit)
            || after_created_at.is_some() != after_resource_id.is_some()
        {
            return Err(StoreError::Invalid(
                "Resource page query is invalid".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ListResourcesPage {
                workspace_id: workspace_id.to_owned(),
                after_created_at: after_created_at.map(str::to_owned),
                after_resource_id: after_resource_id.map(str::to_owned),
                limit,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    pub fn get_resource_record(
        &self,
        workspace_id: &str,
        resource_id: &str,
    ) -> Result<Option<ResourceRecord>, StoreError> {
        validate_nonempty(&[workspace_id, resource_id])?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetResourceRecord {
                workspace_id: workspace_id.to_owned(),
                resource_id: resource_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    pub fn get_resource_detail(
        &self,
        workspace_id: &str,
        resource_id: &str,
    ) -> Result<Option<storage_core::ResourceDetailRecord>, StoreError> {
        validate_nonempty(&[workspace_id, resource_id])?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetResourceDetail {
                workspace_id: workspace_id.to_owned(),
                resource_id: resource_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    pub fn list_resource_locations(
        &self,
        workspace_id: &str,
        resource_id: &str,
    ) -> Result<Option<Vec<ResourceLocationViewRecord>>, StoreError> {
        validate_nonempty(&[workspace_id, resource_id])?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ListResourceLocations {
                workspace_id: workspace_id.to_owned(),
                resource_id: resource_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    pub fn list_resource_revisions_page(
        &self,
        workspace_id: &str,
        resource_id: &str,
        after_revision_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<storage_core::ResourceRevisionViewRecord>, StoreError> {
        validate_nonempty(&[workspace_id, resource_id])?;
        if !(1..=201).contains(&limit)
            || after_revision_id.is_some_and(|value| value.trim().is_empty())
        {
            return Err(StoreError::Invalid(
                "Resource revision page query is invalid".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ListResourceRevisionsPage {
                workspace_id: workspace_id.to_owned(),
                resource_id: resource_id.to_owned(),
                after_revision_id: after_revision_id.map(str::to_owned),
                limit,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn search_resources_page(
        &self,
        workspace_id: &str,
        query: Option<&str>,
        kind: Option<&str>,
        freshness: Option<&str>,
        after_created_at: Option<&str>,
        after_resource_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ResourceSearchRecord>, StoreError> {
        let query = query.filter(|value| !value.is_empty());
        let kind = kind.map(str::trim).filter(|value| !value.is_empty());
        if workspace_id.trim().is_empty()
            || query.is_some_and(|value| value.len() > 256 || value.contains('\0'))
            || kind.is_some_and(|value| value.len() > 64 || value.contains('\0'))
            || kind.is_some_and(|value| {
                !matches!(
                    value,
                    "FILE" | "FOLDER" | "ARTIFACT" | "CONNECTOR_OBJECT" | "WEB_RESOURCE" | "OTHER"
                )
            })
            || freshness.is_some_and(|value| {
                !matches!(value, "CURRENT" | "STALE" | "UNKNOWN" | "UNAVAILABLE")
            })
            || !(1..=201).contains(&limit)
            || after_created_at.is_some() != after_resource_id.is_some()
        {
            return Err(StoreError::Invalid(
                "Resource search query is invalid".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::SearchResourcesPage {
                workspace_id: workspace_id.to_owned(),
                query: query.map(str::to_owned),
                kind: kind.map(str::to_owned),
                freshness: freshness.map(str::to_owned),
                after_created_at: after_created_at.map(str::to_owned),
                after_resource_id: after_resource_id.map(str::to_owned),
                limit,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    pub fn list_workspace_instruction_revisions(
        &self,
        workspace_id: &str,
        after_revision: u64,
        limit: usize,
    ) -> Result<Vec<WorkspaceInstructionRevisionRecord>, StoreError> {
        if workspace_id.trim().is_empty() || !(1..=201).contains(&limit) {
            return Err(StoreError::Invalid(
                "Workspace instruction query is invalid".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ListWorkspaceInstructionRevisions {
                workspace_id: workspace_id.to_owned(),
                after_revision,
                limit,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn commit_workspace_with_request(
        &self,
        request: Option<WorkspaceCreateRequest>,
        expected_version: Option<u64>,
        workspace: Workspace,
        event: EventDraft,
    ) -> Result<CommittedWorkspace, StoreError> {
        if request.is_some() {
            // Idempotent transaction handling must be allowed to inspect an existing
            // receipt before enforcing the caller's old expected version. In
            // particular, a retry may arrive after this Workspace has advanced.
            validate_workspace_event_identity(&workspace, &event)?;
        } else {
            validate_commit(&workspace, &event, expected_version)?;
        }
        if let Some(request) = request.as_ref()
            && let Some(committed) = self.get_workspace_commit_receipt(
                &request.principal_id,
                &request.request_id,
                &request.request_payload,
            )?
        {
            return Ok(committed);
        }
        let request_dedup = request
            .map(|request| {
                if request.principal_id.trim().is_empty() || request.request_id.trim().is_empty() {
                    return Err(StoreError::Invalid(
                        "principal and request IDs must not be empty".to_owned(),
                    ));
                }
                let payload = canonical_json(&request.request_payload)?;
                Ok(RequestDeduplication {
                    principal_id: request.principal_id,
                    request_id: request.request_id,
                    request_digest: digest(&payload),
                    archive_request_payload: (workspace.status == "ARCHIVED")
                        .then_some(request.request_payload),
                    created_at: event.recorded_at.clone(),
                })
            })
            .transpose()?;
        let state_bytes = canonical_json(&workspace)?;
        let state_blob = self.inner.blobs.put(
            &workspace.workspace_id,
            BlobPurpose::AggregateState,
            &state_bytes,
            STATE_MEDIA_TYPE,
        )?;
        if state_blob.size_bytes != state_bytes.len() as u64
            || self.inner.blobs.get(
                &workspace.workspace_id,
                BlobPurpose::AggregateState,
                &state_blob,
            )? != state_bytes
        {
            return Err(StoreError::Integrity(
                "BlobStore did not durably verify aggregate state".to_owned(),
            ));
        }
        let state_ref = AggregateStateRef {
            blob: state_blob,
            entity_revision: workspace.version,
            record_schema_version: 1,
        };
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::CommitWorkspace {
                commit: Box::new(WorkspaceCommit {
                    expected_version,
                    workspace,
                    draft: event,
                    state_ref,
                    request: request_dedup,
                }),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    /// Reports process-local writer dispatch pressure; this is operational telemetry,
    /// not durable Workspace or Task state.
    pub fn writer_metrics_snapshot(&self) -> SqliteWriterMetricsSnapshot {
        SqliteWriterMetricsSnapshot {
            outstanding_commands: self
                .inner
                .writer_metrics
                .outstanding_commands
                .load(Ordering::Relaxed),
            outstanding_commands_peak: self
                .inner
                .writer_metrics
                .outstanding_commands_peak
                .load(Ordering::Relaxed),
            send_wait_nanos_total: self
                .inner
                .writer_metrics
                .send_wait_nanos_total
                .load(Ordering::Relaxed),
            send_wait_nanos_max: self
                .inner
                .writer_metrics
                .send_wait_nanos_max
                .load(Ordering::Relaxed),
        }
    }

    fn reserve_resource_index_snapshot(
        &self,
        workspace_id: &str,
        blob: &BlobRef,
    ) -> Result<(), StoreError> {
        if workspace_id.trim().is_empty()
            || blob.media_type != resource_index::INDEX_MEDIA_TYPE
            || blob.size_bytes > resource_index::MAX_INDEXABLE_RESOURCE_BYTES
            || !blob.digest.starts_with("sha256:")
            || blob.digest.len() != 71
            || !blob.digest[7..]
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(StoreError::Invalid(
                "ResourceIndex blob reservation is invalid".to_owned(),
            ));
        }
        let created_at = OffsetDateTime::now_utc();
        let expires_at = created_at
            .checked_add(time::Duration::hours(24))
            .ok_or_else(|| {
                StoreError::Invalid("ResourceIndex reservation expiry overflow".to_owned())
            })?;
        let created_at = created_at.format(&Rfc3339).map_err(|_| {
            StoreError::Invalid("ResourceIndex reservation time is invalid".to_owned())
        })?;
        let expires_at = expires_at.format(&Rfc3339).map_err(|_| {
            StoreError::Invalid("ResourceIndex reservation expiry is invalid".to_owned())
        })?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ReserveResourceIndexBlob {
                workspace_id: workspace_id.to_owned(),
                blob: blob.clone(),
                created_at,
                expires_at,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn reserve_resource_content_blob(
        &self,
        workspace_id: &str,
        blob: &BlobRef,
    ) -> Result<(), StoreError> {
        if workspace_id.trim().is_empty()
            || blob.media_type.trim().is_empty()
            || blob.size_bytes > i64::MAX as u64
            || blob.digest.len() != 71
            || !blob.digest.starts_with("sha256:")
            || !blob.digest[7..]
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(StoreError::Invalid(
                "Resource content blob reservation is invalid".to_owned(),
            ));
        }
        let created_at = OffsetDateTime::now_utc();
        let expires_at = created_at
            .checked_add(time::Duration::hours(24))
            .ok_or_else(|| {
                StoreError::Invalid("Resource content reservation expiry overflow".to_owned())
            })?;
        let created_at = created_at.format(&Rfc3339).map_err(|_| {
            StoreError::Invalid("Resource content reservation time is invalid".to_owned())
        })?;
        let expires_at = expires_at.format(&Rfc3339).map_err(|_| {
            StoreError::Invalid("Resource content reservation expiry is invalid".to_owned())
        })?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ReserveResourceContentBlob {
                workspace_id: workspace_id.to_owned(),
                blob: blob.clone(),
                created_at,
                expires_at,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    /// Refuse to create new tokens when any key version already referenced by this
    /// Workspace's index is unavailable. Otherwise an OS credential-store reset could
    /// silently provision a fresh key under the old version number and make old index
    /// rows ambiguous. Initial provisioning remains allowed only when no index rows
    /// exist for the Workspace.
    fn ensure_resource_index_key_history_available(
        &self,
        workspace_id: &str,
        exclude_resource_id: Option<&str>,
    ) -> Result<u32, StoreError> {
        let (reply_sender, reply_receiver) = mpsc::channel();
        let versions = self.execute_command(
            Command::ListResourceIndexKeyVersions {
                workspace_id: workspace_id.to_owned(),
                exclude_resource_id: exclude_resource_id.map(str::to_owned),
                reply: reply_sender,
            },
            reply_receiver,
        )?;
        if versions.len() > resource_index::MAX_SEARCHABLE_KEY_VERSIONS {
            return Err(StoreError::Blob(
                "Resource index has too many retained key versions; reindex before writing"
                    .to_owned(),
            ));
        }
        for version in &versions {
            self.inner.blobs.resource_index_token(
                workspace_id,
                Some(*version),
                "__lc_key_availability_check_v1",
            )?;
        }
        let (current_version, _) = self.inner.blobs.resource_index_token(
            workspace_id,
            None,
            "__lc_current_key_availability_check_v1",
        )?;
        let projected_versions = versions.len() + usize::from(!versions.contains(&current_version));
        if projected_versions > resource_index::MAX_SEARCHABLE_KEY_VERSIONS {
            return Err(StoreError::Blob(
                "Resource index would exceed retained key-version limit; reindex before writing"
                    .to_owned(),
            ));
        }
        Ok(current_version)
    }

    fn execute_command<T>(
        &self,
        command: Command,
        reply_receiver: Receiver<Result<T, StoreError>>,
    ) -> Result<T, StoreError> {
        let metrics = &self.inner.writer_metrics;
        let outstanding = metrics
            .outstanding_commands
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        metrics
            .outstanding_commands_peak
            .fetch_max(outstanding, Ordering::Relaxed);

        let send_started = Instant::now();
        let sent = self.inner.sender.send(command);
        let send_wait = duration_as_nanos(send_started.elapsed());
        atomic_saturating_add(&metrics.send_wait_nanos_total, send_wait);
        metrics
            .send_wait_nanos_max
            .fetch_max(send_wait, Ordering::Relaxed);
        if sent.is_err() {
            metrics.outstanding_commands.fetch_sub(1, Ordering::Relaxed);
            return Err(StoreError::ExecutorStopped);
        }

        let response = reply_receiver.recv();
        metrics.outstanding_commands.fetch_sub(1, Ordering::Relaxed);
        response.map_err(|_| StoreError::ExecutorStopped)?
    }

    fn resolve_task_delegation_policy_before_blob(
        &self,
        principal_id: &str,
        workspace_id: &str,
        coworker_id: Option<&str>,
        coworker_revision: Option<u64>,
        resolved_at: &str,
    ) -> Result<storage_core::ResolvedDelegationPolicySnapshot, StoreError> {
        let principal_id = principal_id.to_owned();
        let workspace_id = workspace_id.to_owned();
        let coworker_id = coworker_id.map(str::to_owned);
        let resolved_at = resolved_at.to_owned();
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let result = (|| {
                        let tx = connection
                            .transaction_with_behavior(TransactionBehavior::Deferred)
                            .map_err(map_database_error)?;
                        let workspace: Option<(String, String)> = tx
                            .query_row(
                                "SELECT owner_principal_id, status FROM workspaces WHERE workspace_id = ?1",
                                [&workspace_id],
                                |row| Ok((row.get(0)?, row.get(1)?)),
                            )
                            .optional()
                            .map_err(map_database_error)?;
                        let Some((owner, status)) = workspace else {
                            return Err(StoreError::NotFound);
                        };
                        if owner != principal_id {
                            return Err(StoreError::Invalid(
                                "authenticated Principal does not own this Workspace".to_owned(),
                            ));
                        }
                        if status != "ACTIVE" {
                            return Err(StoreError::Invalid(
                                "archived Workspace is read-only".to_owned(),
                            ));
                        }
                        let snapshot = resolve_task_delegation_policy_snapshot(
                            &tx,
                            &workspace_id,
                            coworker_id.as_deref(),
                            coworker_revision,
                            &resolved_at,
                            None,
                            true,
                        )?;
                        tx.commit().map_err(map_database_error)?;
                        Ok(snapshot)
                    })();
                    let _ = reply.send(result);
                }),
            },
            receive,
        )
    }

    fn resource_read_error_after_blob_failure(
        &self,
        workspace_id: &str,
        resource_id: &str,
        blob_error: StoreError,
    ) -> StoreError {
        let (reply_sender, reply_receiver) = mpsc::channel();
        let status = self.execute_command(
            Command::GetResourceContextDocumentStatus {
                workspace_id: workspace_id.to_owned(),
                resource_id: resource_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        );
        prefer_context_document_status_error_after_read_failure(blob_error, status)
    }
}

impl StateStore for SqliteWorkspaceStore {
    fn get_workspace(&self, workspace_id: &str) -> Result<Option<Workspace>, StoreError> {
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetWorkspace {
                workspace_id: workspace_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn list_workspaces(&self) -> Result<Vec<Workspace>, StoreError> {
        SqliteWorkspaceStore::list_workspaces(self)
    }

    fn commit_workspace(
        &self,
        expected_version: Option<u64>,
        workspace: Workspace,
        event: EventDraft,
    ) -> Result<CommittedWorkspace, StoreError> {
        validate_commit(&workspace, &event, expected_version)?;
        let state_bytes = canonical_json(&workspace)?;
        let state_blob = self.inner.blobs.put(
            &workspace.workspace_id,
            BlobPurpose::AggregateState,
            &state_bytes,
            STATE_MEDIA_TYPE,
        )?;
        if state_blob.size_bytes != state_bytes.len() as u64
            || self.inner.blobs.get(
                &workspace.workspace_id,
                BlobPurpose::AggregateState,
                &state_blob,
            )? != state_bytes
        {
            return Err(StoreError::Integrity(
                "BlobStore did not durably verify aggregate state".to_owned(),
            ));
        }
        let state_ref = AggregateStateRef {
            blob: state_blob,
            entity_revision: workspace.version,
            record_schema_version: 1,
        };
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::CommitWorkspace {
                commit: Box::new(WorkspaceCommit {
                    expected_version,
                    workspace,
                    draft: event,
                    state_ref,
                    request: None,
                }),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }
}

impl IdempotentWorkspaceStore for SqliteWorkspaceStore {
    fn get_workspace_commit_receipt(
        &self,
        principal_id: &str,
        request_id: &str,
        request_payload: &Value,
    ) -> Result<Option<CommittedWorkspace>, StoreError> {
        validate_nonempty(&[principal_id, request_id])?;
        let request_digest = digest(&canonical_json(request_payload)?);
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetWorkspaceCommitReceipt {
                principal_id: principal_id.to_owned(),
                request_id: request_id.to_owned(),
                request_digest,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn get_workspace_instruction_revision_receipt(
        &self,
        principal_id: &str,
        request_id: &str,
        request_payload: &Value,
    ) -> Result<Option<CommittedWorkspaceInstructionRevision>, StoreError> {
        validate_nonempty(&[principal_id, request_id])?;
        let request_digest = digest(&canonical_json(request_payload)?);
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetWorkspaceInstructionRevisionReceipt {
                principal_id: principal_id.to_owned(),
                request_id: request_id.to_owned(),
                request_digest,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn create_workspace_idempotent(
        &self,
        request: WorkspaceCreateRequest,
        workspace: Workspace,
        event: EventDraft,
    ) -> Result<CommittedWorkspace, StoreError> {
        self.commit_workspace_with_request(Some(request), None, workspace, event)
    }

    fn commit_workspace_idempotent(
        &self,
        request: WorkspaceCreateRequest,
        expected_version: u64,
        workspace: Workspace,
        event: EventDraft,
    ) -> Result<CommittedWorkspace, StoreError> {
        self.commit_workspace_with_request(Some(request), Some(expected_version), workspace, event)
    }

    fn create_workspace_instruction_revision_idempotent(
        &self,
        request: WorkspaceCreateRequest,
        expected_version: u64,
        workspace: Workspace,
        instruction_revision: WorkspaceInstructionRevisionRecord,
        event: EventDraft,
    ) -> Result<CommittedWorkspaceInstructionRevision, StoreError> {
        if workspace.workspace_id != instruction_revision.workspace_id
            || workspace.workspace_id != event.workspace_id
            || workspace.workspace_id != event.entity_id
            || event.entity_type != "Workspace"
            || event.entity_revision != workspace.version
            || workspace.current_instruction_revision != Some(instruction_revision.revision)
        {
            return Err(StoreError::Invalid(
                "Workspace instruction revision commit is inconsistent".to_owned(),
            ));
        }
        let state_bytes = canonical_json(&workspace)?;
        let state_blob = self.inner.blobs.put(
            &workspace.workspace_id,
            BlobPurpose::AggregateState,
            &state_bytes,
            STATE_MEDIA_TYPE,
        )?;
        if state_blob.size_bytes != state_bytes.len() as u64
            || self.inner.blobs.get(
                &workspace.workspace_id,
                BlobPurpose::AggregateState,
                &state_blob,
            )? != state_bytes
        {
            return Err(StoreError::Integrity(
                "Workspace instruction aggregate state failed verification".to_owned(),
            ));
        }
        let state_ref = AggregateStateRef {
            blob: state_blob,
            entity_revision: workspace.version,
            record_schema_version: 1,
        };
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::CreateWorkspaceInstructionRevision {
                request,
                expected_version,
                workspace,
                instruction_revision,
                draft: event,
                state_ref,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }
}

impl EventStore for SqliteWorkspaceStore {
    fn read_workspace_events(&self, workspace_id: &str) -> Result<Vec<DomainEvent>, StoreError> {
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ReadWorkspaceEvents {
                workspace_id: workspace_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn read_workspace_event_page(
        &self,
        workspace_id: &str,
        origin_runtime_id: &str,
        after_sequence: u64,
        limit: usize,
    ) -> Result<WorkspaceEventReplayPage, StoreError> {
        if workspace_id.trim().is_empty()
            || origin_runtime_id.trim().is_empty()
            || !(1..=MAX_WORKSPACE_EVENT_REPLAY_PAGE_SIZE).contains(&limit)
        {
            return Err(StoreError::Invalid(
                "workspace event replay page request is invalid".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ReadWorkspaceEventPage {
                workspace_id: workspace_id.to_owned(),
                origin_runtime_id: origin_runtime_id.to_owned(),
                after_sequence,
                limit,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }
}

impl RuntimeLifecycleStore for SqliteWorkspaceStore {
    fn register_local_incarnation(
        &self,
        runtime: RuntimeRecord,
        incarnation: RuntimeIncarnationRecord,
        observation: RuntimeIncarnationLocalObservationRecord,
    ) -> Result<RuntimeIncarnationRecord, StoreError> {
        validate_local_runtime_registration(&runtime, &incarnation, &observation)?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::RegisterLocalRuntimeIncarnation {
                runtime,
                incarnation,
                observation,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn transition_local_incarnation(
        &self,
        update: RuntimeIncarnationStateUpdate,
    ) -> Result<RuntimeIncarnationRecord, StoreError> {
        validate_runtime_state_update(&update)?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::TransitionLocalRuntimeIncarnation {
                update,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn read_local_lifecycle_snapshot(
        &self,
        runtime_id: &str,
        expected_incarnation_id: &str,
    ) -> Result<Option<LocalRuntimeLifecycleSnapshot>, StoreError> {
        validate_nonempty(&[runtime_id, expected_incarnation_id])?;
        if runtime_id.len() > 256 || expected_incarnation_id.len() > 256 {
            return Err(StoreError::Invalid(
                "Runtime lifecycle lookup identifier is too long".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ReadLocalRuntimeLifecycleSnapshot {
                runtime_id: runtime_id.to_owned(),
                expected_incarnation_id: expected_incarnation_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn read_runtime_stop_observation(
        &self,
        runtime_id: &str,
        expected_incarnation_id: &str,
    ) -> Result<Option<RuntimeStopObservation>, StoreError> {
        validate_nonempty(&[runtime_id, expected_incarnation_id])?;
        if runtime_id.len() > 256 || expected_incarnation_id.len() > 256 {
            return Err(StoreError::Invalid(
                "Runtime stop observation identifier is too long".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ReadRuntimeStopObservation {
                runtime_id: runtime_id.to_owned(),
                expected_incarnation_id: expected_incarnation_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }
}

impl RuntimeWorkspaceBindingStore for SqliteWorkspaceStore {
    fn enroll_local_runtime(
        &self,
        request: LocalRuntimeWorkspaceEnrollmentRequest,
    ) -> Result<RuntimeWorkspaceBindingRecord, StoreError> {
        validate_local_runtime_workspace_enrollment(&request)?;
        let binding = RuntimeWorkspaceBindingRecord {
            runtime_workspace_binding_id: request.runtime_workspace_binding_id.clone(),
            runtime_id: request.runtime_id.clone(),
            workspace_id: request.workspace_id.clone(),
            enrollment_mode: "LOCAL_ENROLLMENT".to_owned(),
            status: "ACTIVE".to_owned(),
            roles: vec![
                "EXECUTOR".to_owned(),
                "OPERATOR_ENDPOINT".to_owned(),
                "TRIGGER_HOST".to_owned(),
            ],
            created_at: request.now.clone(),
            activated_at: Some(request.now.clone()),
            revoked_at: None,
            version: 1,
        };
        let request_digest = digest(&canonical_json(&json!({
        "request_payload": request.request.request_payload,
        "workspace_id": request.workspace_id,
        "expected_workspace_version": request.expected_workspace_version,
        "runtime_id": request.runtime_id,
        "runtime_incarnation_id": request.runtime_incarnation_id,
        }))?);
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::EnrollLocalRuntimeInWorkspace {
                request,
                request_digest,
                binding,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn get_current_local_binding(
        &self,
        lookup: LocalRuntimeWorkspaceBindingLookup,
    ) -> Result<Option<RuntimeWorkspaceBindingRecord>, StoreError> {
        validate_local_runtime_workspace_binding_lookup(&lookup)?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetCurrentLocalRuntimeWorkspaceBinding {
                lookup,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn list_workspace_runtime_bindings(
        &self,
        request: storage_core::RuntimeWorkspaceBindingPageRequest,
    ) -> Result<Vec<RuntimeWorkspaceBindingRecord>, StoreError> {
        validate_runtime_workspace_binding_page_request(&request)?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ListWorkspaceRuntimeBindings {
                request,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }
}

