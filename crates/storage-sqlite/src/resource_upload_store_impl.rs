impl ResourceUploadStore for SqliteWorkspaceStore {
    fn get_create_receipt(
        &self,
        request: &WorkspaceCreateRequest,
    ) -> Result<Option<ResourceUploadSessionRecord>, StoreError> {
        if request.principal_id.trim().is_empty() || request.request_id.trim().is_empty() {
            return Err(StoreError::Invalid(
                "principal and request IDs must not be empty".to_owned(),
            ));
        }
        self.check_resource_upload_create_receipt(request)
    }

    fn create(
        &self,
        request: WorkspaceCreateRequest,
        mut session: ResourceUploadSessionRecord,
        event: EventDraft,
    ) -> Result<ResourceUploadSessionRecord, StoreError> {
        if session.expected_size_bytes > 104_857_600
            || session.chunk_size_bytes != 4_194_304
            || session.state != ResourceUploadState::Open
            || session.resource_id.is_some()
            || session.expected_resource_version.is_some()
            || !session.parent_revision_ids.is_empty()
            || session.version != 1
            || session.progress_version != 1
        {
            return Err(StoreError::Invalid(
                "Resource upload session is invalid".to_owned(),
            ));
        }
        session.state = if session.expected_size_bytes == 0 {
            ResourceUploadState::ContentReceived
        } else {
            ResourceUploadState::Open
        };
        if event.entity_type != "ResourceUpload"
            || event.entity_id != session.upload_id
            || event.workspace_id != session.workspace_id
            || event.entity_revision != session.version
            || event.event_type != "resource.upload.created.v1"
        {
            return Err(StoreError::Invalid(
                "Resource upload creation event is invalid".to_owned(),
            ));
        }
        if request.principal_id.trim().is_empty() || request.request_id.trim().is_empty() {
            return Err(StoreError::Invalid(
                "principal and request IDs must not be empty".to_owned(),
            ));
        }
        // Serialize same-key retries across store clones through receipt lookup, blob
        // persistence, and the transactional create. Without this lock, concurrent
        // first attempts can both miss the receipt and leave one unreferenced state blob.
        let request_lock = self.create_request_lock(&request.principal_id, &request.request_id);
        let _request_guard = request_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(receipt) = self.check_resource_upload_create_receipt(&request)? {
            return Ok(receipt);
        }
        let state_bytes = canonical_json(&session)?;
        let state_blob = self.inner.blobs.put(
            &session.workspace_id,
            BlobPurpose::AggregateState,
            &state_bytes,
            STATE_MEDIA_TYPE,
        )?;
        let state_ref = AggregateStateRef {
            blob: state_blob,
            entity_revision: session.version,
            record_schema_version: 1,
        };
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::CreateResourceUpload {
                request,
                session,
                draft: event,
                state_ref,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn create_revision(
        &self,
        request: WorkspaceCreateRequest,
        mut session: ResourceUploadSessionRecord,
        event: EventDraft,
    ) -> Result<ResourceUploadSessionRecord, StoreError> {
        let resource_id = session.resource_id.as_deref().ok_or_else(|| {
            StoreError::Invalid("Resource revision upload has no Resource identity".to_owned())
        })?;
        let expected_version = session.expected_resource_version.ok_or_else(|| {
            StoreError::Invalid(
                "Resource revision upload has no expected Resource version".to_owned(),
            )
        })?;
        if session.workspace_id.trim().is_empty()
            || session.upload_id.trim().is_empty()
            || request.principal_id.trim().is_empty()
            || request.request_id.trim().is_empty()
            || expected_version == 0
            || session.expected_size_bytes > 104_857_600
            || session.chunk_size_bytes != 4_194_304
            || session.state != ResourceUploadState::Open
            || session.context_document.is_some()
            || session.folder_import.is_some()
            || session.committed_resource_id.is_some()
            || session.version != 1
            || session.progress_version != 1
            || session.parent_revision_ids.is_empty()
            || session.parent_revision_ids.len() > 16
            || session
                .parent_revision_ids
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
                != session.parent_revision_ids.len()
            || !session
                .expected_digest
                .as_deref()
                .is_some_and(storage_core::is_sha256_digest)
            || event.entity_type != "ResourceUpload"
            || event.entity_id != session.upload_id
            || event.workspace_id != session.workspace_id
            || event.entity_revision != session.version
            || event.event_type != "resource.upload.created.v1"
        {
            return Err(StoreError::Invalid(
                "Resource revision upload session is invalid".to_owned(),
            ));
        }
        // Resolve the durable receipt before depending on the current Resource head.
        // Exact retries and changed-payload conflicts remain authoritative even if
        // mutable Resource state is now unavailable or has advanced.
        let request_lock = self.create_request_lock(&request.principal_id, &request.request_id);
        let _request_guard = request_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(receipt) = self.check_resource_upload_create_receipt(&request)? {
            return Ok(receipt);
        }
        let resource = self
            .get_resource_record(&session.workspace_id, resource_id)?
            .ok_or(StoreError::NotFound)?;
        session.display_name = resource.display_name;
        session.state = if session.expected_size_bytes == 0 {
            ResourceUploadState::ContentReceived
        } else {
            ResourceUploadState::Open
        };
        let state_bytes = canonical_json(&session)?;
        let state_blob = self.inner.blobs.put(
            &session.workspace_id,
            BlobPurpose::AggregateState,
            &state_bytes,
            STATE_MEDIA_TYPE,
        )?;
        let state_ref = AggregateStateRef {
            blob: state_blob,
            entity_revision: session.version,
            record_schema_version: 1,
        };
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::CreateResourceUpload {
                request,
                session,
                draft: event,
                state_ref,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn get(
        &self,
        workspace_id: &str,
        upload_id: &str,
    ) -> Result<Option<ResourceUploadSessionRecord>, StoreError> {
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetResourceUpload {
                workspace_id: workspace_id.to_owned(),
                upload_id: upload_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn get_chunk_receipt(
        &self,
        request: &ResourceUploadChunkReceiptRequest,
    ) -> Result<bool, StoreError> {
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetResourceUploadChunkReceipt {
                request: request.clone(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn committed_resource_for_upload(
        &self,
        principal_id: &str,
        upload_id: &str,
    ) -> Result<Option<CommittedResource>, StoreError> {
        validate_nonempty(&[principal_id, upload_id])?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetCommittedResourceUpload {
                principal_id: principal_id.to_owned(),
                upload_id: upload_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn resolve_commit_receipt(
        &self,
        principal_id: &str,
        request_id: &str,
        session: &ResourceUploadSessionRecord,
    ) -> Result<Option<CommittedResource>, StoreError> {
        validate_nonempty(&[principal_id, request_id, &session.upload_id])?;
        let request_lock = self.create_request_lock(principal_id, request_id);
        let _request_guard = request_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.resolve_commit_receipt_inner(principal_id, request_id, session)
    }

    fn list_expired(
        &self,
        now: &str,
        limit: usize,
    ) -> Result<Vec<ResourceUploadSessionRecord>, StoreError> {
        if limit == 0 || limit > 100 || now.trim().is_empty() {
            return Err(StoreError::Invalid(
                "expired upload page is invalid".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ListExpiredResourceUploads {
                now: now.to_owned(),
                limit,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn collect_orphan_chunks(&self, now: &str, limit: usize) -> Result<usize, StoreError> {
        if now.trim().is_empty() || limit == 0 || limit > 100 {
            return Err(StoreError::Invalid(
                "orphan upload blob sweep request is invalid".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        let candidates = self.execute_command(
            Command::ClaimOrphanResourceUploadBlobs {
                now: now.to_owned(),
                limit,
                reply: reply_sender,
            },
            reply_receiver,
        )?;
        let mut removed = 0;
        for (workspace_id, blob) in candidates {
            let operation_lock = self.blob_operation_lock(&workspace_id, &blob.digest);
            let _operation_guard = operation_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.inner
                .blobs
                .remove(&workspace_id, BlobPurpose::ResourceUploadChunk, &blob)?;
            let (reply_sender, reply_receiver) = mpsc::channel();
            let finished = self.execute_command(
                Command::FinishOrphanResourceUploadBlob {
                    workspace_id,
                    digest: blob.digest,
                    reply: reply_sender,
                },
                reply_receiver,
            )?;
            if finished {
                removed += 1;
            }
        }
        Ok(removed)
    }

    fn expire(
        &self,
        expected_progress_version: u64,
        expired: ResourceUploadSessionRecord,
        event: EventDraft,
    ) -> Result<ResourceUploadSessionRecord, StoreError> {
        let current = self
            .get_for_chunk(&expired.upload_id)?
            .ok_or(StoreError::NotFound)?;
        if current.workspace_id != expired.workspace_id {
            return Err(StoreError::NotFound);
        }
        let resource_lock = current
            .resource_id
            .as_ref()
            .map(|_| self.resource_index_write_lock(&current.workspace_id));
        let _resource_guard = resource_lock
            .as_ref()
            .map(|lock| self.lock_resource_index_write(&current.workspace_id, lock));
        let session_lock = self.upload_session_lock(&current.workspace_id, &current.upload_id);
        let _session_guard = session_lock
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let blob_digests = self.upload_blob_digests(&current.workspace_id, &current.upload_id)?;
        let blob_locks = blob_digests
            .iter()
            .map(|digest| self.blob_operation_lock(&current.workspace_id, digest))
            .collect::<Vec<_>>();
        let _blob_guards = blob_locks
            .iter()
            .map(|lock| {
                lock.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            })
            .collect::<Vec<_>>();
        let current = self
            .get(&expired.workspace_id, &expired.upload_id)?
            .ok_or(StoreError::NotFound)?;
        if matches!(
            current.state,
            ResourceUploadState::Expired
                | ResourceUploadState::Committed
                | ResourceUploadState::Failed
        ) {
            return Ok(current);
        }
        if current.progress_version != expected_progress_version {
            return Err(StoreError::Conflict {
                expected: Some(expected_progress_version),
                actual: Some(current.progress_version),
            });
        }
        if expired.state != ResourceUploadState::Expired
            || event.entity_type != "ResourceUpload"
            || event.entity_id != expired.upload_id
            || event.workspace_id != expired.workspace_id
            || event.entity_revision != expired.version
            || event.event_type != "resource.upload.status.changed.v1"
        {
            return Err(StoreError::Invalid(
                "Resource upload expiry transition is invalid".to_owned(),
            ));
        }
        let state_bytes = canonical_json(&expired)?;
        let state_blob = self.inner.blobs.put(
            &expired.workspace_id,
            BlobPurpose::AggregateState,
            &state_bytes,
            STATE_MEDIA_TYPE,
        )?;
        let state_ref = AggregateStateRef {
            blob: state_blob,
            entity_revision: expired.version,
            record_schema_version: 1,
        };
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ExpireResourceUpload {
                expected_progress_version,
                expired,
                draft: event,
                state_ref,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn put_chunk(
        &self,
        chunk: ResourceUploadChunkInput,
    ) -> Result<ResourceUploadSessionRecord, StoreError> {
        let session = self
            .get_for_chunk(&chunk.upload_id)?
            .ok_or(StoreError::NotFound)?;
        if !valid_shared_idempotency_key(&chunk.request_id)
            || chunk.sha256 != digest(&chunk.content)
        {
            return Err(StoreError::Invalid(
                "Resource upload chunk request or digest is invalid".to_owned(),
            ));
        }
        validate_upload_chunk_geometry(&session, &chunk)?;
        let resource_lock = session
            .resource_id
            .as_ref()
            .map(|_| self.resource_index_write_lock(&session.workspace_id));
        let _resource_guard = resource_lock
            .as_ref()
            .map(|lock| self.lock_resource_index_write(&session.workspace_id, lock));
        let session_lock = self.upload_session_lock(&session.workspace_id, &session.upload_id);
        let _session_guard = session_lock
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let operation_lock = self.blob_operation_lock(&session.workspace_id, &chunk.sha256);
        let _operation_guard = operation_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (reply_sender, reply_receiver) = mpsc::channel();
        let reservation_outcome = self.execute_command(
            Command::ReserveResourceUploadBlob {
                workspace_id: session.workspace_id.clone(),
                upload_id: session.upload_id.clone(),
                request_id: chunk.request_id.clone(),
                chunk_index: chunk.chunk_index,
                digest: chunk.sha256.clone(),
                size_bytes: chunk.content.len() as u64,
                created_at: chunk.received_at.clone(),
                expires_at: session.expires_at.clone(),
                reply: reply_sender,
            },
            reply_receiver,
        )?;
        if reservation_outcome == ResourceUploadBlobReservationOutcome::ExistingRequest {
            return self
                .get_for_chunk(&chunk.upload_id)?
                .ok_or(StoreError::NotFound);
        }
        let blob = match reservation_outcome {
            ResourceUploadBlobReservationOutcome::WriteObject => {
                let blob = self.inner.blobs.put(
                    &session.workspace_id,
                    BlobPurpose::ResourceUploadChunk,
                    &chunk.content,
                    "application/octet-stream",
                )?;
                if blob.digest != chunk.sha256
                    || self.inner.blobs.get(
                        &session.workspace_id,
                        BlobPurpose::ResourceUploadChunk,
                        &blob,
                    )? != chunk.content
                {
                    return Err(StoreError::Integrity(
                        "upload chunk blob verification failed".to_owned(),
                    ));
                }
                blob
            }
            ResourceUploadBlobReservationOutcome::ExistingChunk => BlobRef {
                digest: chunk.sha256.clone(),
                size_bytes: chunk.content.len() as u64,
                media_type: "application/octet-stream".to_owned(),
            },
            ResourceUploadBlobReservationOutcome::ExistingRequest => {
                unreachable!("an exact upload request returns before creating the next receipt")
            }
        };
        let mut completion_event = None;
        let mut completion_state_ref = None;
        if let Some(mut completed) = predict_content_received_session(&session, &chunk)? {
            let expected_progress_version =
                session.progress_version.checked_add(1).ok_or_else(|| {
                    StoreError::Invalid("upload progress version overflow".to_owned())
                })?;
            completed.progress_version = expected_progress_version;
            let mut draft = chunk.lifecycle_event.clone();
            draft.workspace_id = session.workspace_id.clone();
            draft.entity_type = "ResourceUpload".to_owned();
            draft.entity_id = session.upload_id.clone();
            draft.entity_revision = completed.version;
            draft.event_type = "resource.upload.status.changed.v1".to_owned();
            draft.payload = json!({
                "upload_id": session.upload_id,
                "from": "OPEN",
                "to": "CONTENT_RECEIVED",
                "aggregate_version": completed.version
            });
            let state_bytes = canonical_json(&completed)?;
            let state_blob = self.inner.blobs.put(
                &session.workspace_id,
                BlobPurpose::AggregateState,
                &state_bytes,
                STATE_MEDIA_TYPE,
            )?;
            completion_state_ref = Some(AggregateStateRef {
                blob: state_blob,
                entity_revision: completed.version,
                record_schema_version: 1,
            });
            completion_event = Some(draft);
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::PutResourceUploadChunk {
                expected_progress_version: session.progress_version,
                chunk,
                blob,
                completion_event,
                completion_state_ref,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn commit(
        &self,
        mut request: WorkspaceCreateRequest,
        upload_id: &str,
        resource: ResourceRecord,
        mut revision: ResourceRevisionRecord,
        event: EventDraft,
        mut upload_status_event: Option<EventDraft>,
        mut upload_failure_event: Option<EventDraft>,
    ) -> Result<CommittedResourceUpload, StoreError> {
        let session = self
            .get(&resource.workspace_id, upload_id)?
            .ok_or(StoreError::NotFound)?;
        let caller_request_id = request.request_id.clone();
        validate_nonempty(&[&request.principal_id, &caller_request_id])?;
        let request_lock = self.create_request_lock(&request.principal_id, &caller_request_id);
        let _request_guard = request_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        request.request_payload = resource_upload_commit_request_payload(&session)?;
        let request_alias = (caller_request_id != format!("resource-upload-commit:{upload_id}"))
            .then(|| request.clone());
        request.request_id = format!("resource-upload-commit:{upload_id}");
        if let Some(committed) =
            self.resolve_commit_receipt_inner(&request.principal_id, &caller_request_id, &session)?
        {
            return self.finish_upload_result(session, committed);
        }
        if session.state == ResourceUploadState::Committed {
            return Err(StoreError::LegacyUploadCommitNeedsReview {
                committed_resource_id: session.committed_resource_id,
            });
        }
        if session.state != ResourceUploadState::ContentReceived
            && session.state != ResourceUploadState::Committed
        {
            return Err(StoreError::Invalid(
                "Resource upload is not complete".to_owned(),
            ));
        }
        let resource_lock = session
            .resource_id
            .as_ref()
            .map(|_| self.resource_index_write_lock(&session.workspace_id));
        let _resource_guard = resource_lock
            .as_ref()
            .map(|lock| self.lock_resource_index_write(&session.workspace_id, lock));
        let session_lock = self.upload_session_lock(&session.workspace_id, &session.upload_id);
        let _session_guard = session_lock
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let upload_digests = self.upload_blob_digests(&session.workspace_id, &session.upload_id)?;
        let upload_locks = upload_digests
            .iter()
            .map(|digest| self.blob_operation_lock(&session.workspace_id, digest))
            .collect::<Vec<_>>();
        let _upload_guards = upload_locks
            .iter()
            .map(|lock| {
                lock.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            })
            .collect::<Vec<_>>();
        let session = self
            .get(&resource.workspace_id, upload_id)?
            .ok_or(StoreError::NotFound)?;
        if session.state == ResourceUploadState::Committed {
            if let Some(committed) = self.resolve_commit_receipt_inner(
                &request.principal_id,
                &caller_request_id,
                &session,
            )? {
                return self.finish_upload_result(session, committed);
            }
            return Err(StoreError::LegacyUploadCommitNeedsReview {
                committed_resource_id: session.committed_resource_id,
            });
        }
        if session.state != ResourceUploadState::ContentReceived {
            return Err(StoreError::Conflict {
                expected: None,
                actual: Some(session.progress_version),
            });
        }
        let mut content = Vec::with_capacity(session.expected_size_bytes as usize);
        if let Err(error) = self.append_upload_chunk_blobs(&session, &mut content) {
            if session.state == ResourceUploadState::ContentReceived
                && matches!(&error, StoreError::Integrity(_) | StoreError::NotFound)
            {
                let failure_event = upload_failure_event.take().ok_or_else(|| {
                    StoreError::Invalid("Resource upload failure event is required".to_owned())
                })?;
                self.fail_upload_integrity(&session, failure_event)?;
                if matches!(&error, StoreError::NotFound) {
                    return Err(StoreError::Integrity(
                        "stored upload content is unavailable".to_owned(),
                    ));
                }
            }
            return Err(error);
        }
        if content.len() as u64 != session.expected_size_bytes {
            let error =
                StoreError::Integrity("upload content size does not match declaration".to_owned());
            if session.state == ResourceUploadState::ContentReceived {
                let failure_event = upload_failure_event.take().ok_or_else(|| {
                    StoreError::Invalid("Resource upload failure event is required".to_owned())
                })?;
                self.fail_upload_integrity(&session, failure_event)?;
            }
            return Err(error);
        }
        let content_digest = digest(&content);
        if session.expected_digest.as_deref() != Some(content_digest.as_str()) {
            let error = StoreError::Integrity(
                "upload content digest does not match declaration".to_owned(),
            );
            if session.state == ResourceUploadState::ContentReceived {
                let failure_event = upload_failure_event.take().ok_or_else(|| {
                    StoreError::Invalid("Resource upload failure event is required".to_owned())
                })?;
                self.fail_upload_integrity(&session, failure_event)?;
            }
            return Err(error);
        }
        let folder_import_matches = match session.folder_import.as_ref() {
            Some(value) => {
                resource.provenance.get("folder_import")
                    == Some(&json!({"relative_path": value.relative_path.clone()}))
            }
            None => resource
                .provenance
                .as_object()
                .is_some_and(|provenance| !provenance.contains_key("folder_import")),
        };
        let revision_upload = session.resource_id.is_some();
        let expected_revision_event = if revision_upload {
            "resource.revision.created.v1"
        } else if session.folder_import.is_some() {
            "resource.created.v2"
        } else {
            "resource.created.v1"
        };
        let resource_version_matches = if revision_upload {
            session
                .expected_resource_version
                .is_some_and(|version| resource.version == version.saturating_add(1))
                && session.resource_id.as_deref() == Some(resource.resource_id.as_str())
                && revision.parent_revision_ids == session.parent_revision_ids
                && resource.current_revision_id.as_deref()
                    == Some(revision.resource_revision_id.as_str())
        } else {
            resource.version == 1
                && session.expected_resource_version.is_none()
                && session.parent_revision_ids.is_empty()
                && session.resource_id.is_none()
                && revision.parent_revision_ids.is_empty()
        };
        if resource.workspace_id != session.workspace_id
            || resource.display_name != session.display_name
            || !folder_import_matches
            || revision.media_type.as_deref() != Some(session.media_type.as_str())
            || revision.content_digest.as_deref() != Some(content_digest.as_str())
            || revision.size_bytes != Some(content.len() as u64)
            || !resource_version_matches
            || revision.resource_id != resource.resource_id
            || event.workspace_id != resource.workspace_id
            || event.entity_type != "Resource"
            || event.entity_id != resource.resource_id
            || event.entity_revision != resource.version
            || event.event_type != expected_revision_event
        {
            return Err(StoreError::Invalid(
                "upload commit metadata is inconsistent".to_owned(),
            ));
        }
        let media_type = revision
            .media_type
            .as_deref()
            .unwrap_or("application/octet-stream");
        let should_index =
            resource_index::not_indexable_reason(&resource.display_name, media_type, &content)
                .is_none();
        // Any revision upload can advance the current head while a rebuild is preparing
        // an index blob. Serialize that transition even when the new revision itself is
        // not indexable; new-resource uploads have no existing rebuild head to race.
        let index_write_lock = (should_index && !revision_upload)
            .then(|| self.resource_index_write_lock(&resource.workspace_id));
        let _index_write_guard = index_write_lock
            .as_ref()
            .map(|lock| self.lock_resource_index_write(&resource.workspace_id, lock));
        let index_key_version = if should_index {
            Some(self.ensure_resource_index_key_history_available(
                &resource.workspace_id,
                revision_upload.then_some(resource.resource_id.as_str()),
            )?)
        } else {
            None
        };
        let text_index = if let Some(index_key_version) = index_key_version {
            resource_index::prepare(
                self.inner.blobs.as_ref(),
                &resource.workspace_id,
                &resource.resource_id,
                &revision.resource_revision_id,
                &resource.display_name,
                media_type,
                &content_digest,
                &revision.observed_at,
                &content,
                index_key_version,
                |blob| self.reserve_resource_index_snapshot(&resource.workspace_id, blob),
            )?
        } else {
            None
        };
        let upload_commit = if session.state == ResourceUploadState::ContentReceived {
            let status_event = upload_status_event.take().ok_or_else(|| {
                StoreError::Invalid("Resource upload commit event is required".to_owned())
            })?;
            let mut committed_session = session.clone();
            committed_session.state = ResourceUploadState::Committed;
            committed_session.committed_resource_id = Some(resource.resource_id.clone());
            committed_session.version = session.version.checked_add(1).ok_or_else(|| {
                StoreError::Invalid("upload lifecycle version overflow".to_owned())
            })?;
            let state_bytes = canonical_json(&committed_session)?;
            let state_blob = self.inner.blobs.put(
                &session.workspace_id,
                BlobPurpose::AggregateState,
                &state_bytes,
                STATE_MEDIA_TYPE,
            )?;
            let state_ref = AggregateStateRef {
                blob: state_blob,
                entity_revision: committed_session.version,
                record_schema_version: 1,
            };
            if status_event.workspace_id != session.workspace_id
                || status_event.entity_type != "ResourceUpload"
                || status_event.entity_id != session.upload_id
                || status_event.entity_revision != committed_session.version
                || status_event.event_type != "resource.upload.status.changed.v1"
                || status_event
                    .payload
                    .get("upload_id")
                    .and_then(Value::as_str)
                    != Some(session.upload_id.as_str())
                || status_event.payload.get("from").and_then(Value::as_str)
                    != Some("CONTENT_RECEIVED")
                || status_event.payload.get("to").and_then(Value::as_str) != Some("COMMITTED")
                || status_event
                    .payload
                    .get("resource_id")
                    .and_then(Value::as_str)
                    != Some(resource.resource_id.as_str())
                || status_event
                    .payload
                    .get("aggregate_version")
                    .and_then(Value::as_u64)
                    != Some(committed_session.version)
            {
                return Err(StoreError::Invalid(
                    "Resource upload commit event is invalid".to_owned(),
                ));
            }
            Some(UploadCommit {
                expected_version: session.version,
                expected_progress_version: session.progress_version,
                committed_session,
                status_event,
                state_ref,
            })
        } else {
            if upload_status_event.is_some() || upload_failure_event.is_some() {
                return Err(StoreError::Invalid(
                    "committed upload cannot emit a second lifecycle event".to_owned(),
                ));
            }
            None
        };
        revision.content_digest = Some(content_digest.clone());
        let state_bytes = canonical_json(&resource)?;
        let state_blob = self.inner.blobs.put(
            &resource.workspace_id,
            BlobPurpose::AggregateState,
            &state_bytes,
            "application/vnd.litecow.resource+json",
        )?;
        let expected_content_blob = BlobRef {
            digest: content_digest.clone(),
            size_bytes: content.len() as u64,
            media_type: session.media_type.clone(),
        };
        let content_lock =
            self.resource_content_blob_operation_lock(&resource.workspace_id, &content_digest);
        let _content_guard = content_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.reserve_resource_content_blob(&resource.workspace_id, &expected_content_blob)?;
        let content_blob = self.inner.blobs.put(
            &resource.workspace_id,
            BlobPurpose::Resource,
            &content,
            &session.media_type,
        )?;
        if content_blob.digest != expected_content_blob.digest
            || content_blob.size_bytes != expected_content_blob.size_bytes
            || content_blob.media_type != expected_content_blob.media_type
            || self
                .inner
                .blobs
                .get(&resource.workspace_id, BlobPurpose::Resource, &content_blob)?
                != content
        {
            return Err(StoreError::Integrity(
                "Resource content failed blob verification".to_owned(),
            ));
        }
        let state_ref = AggregateStateRef {
            blob: state_blob,
            entity_revision: resource.version,
            record_schema_version: 1,
        };
        let location_id = format!("loc_{}", resource.resource_id);
        let (reply_sender, reply_receiver) = mpsc::channel();
        let committed = self.execute_command(
            Command::CommitResourceUpload {
                request,
                request_alias,
                resource,
                revision,
                draft: event,
                state_ref,
                upload_commit,
                content_blob,
                text_index,
                location_id,
                context_document: session.context_document.clone(),
                reply: reply_sender,
            },
            reply_receiver,
        )?;
        let committed_session = self
            .get(&committed.resource.workspace_id, upload_id)?
            .ok_or(StoreError::NotFound)?;
        self.finish_upload_result(committed_session, committed)
    }
}
