impl ResourceStore for SqliteWorkspaceStore {
    fn create_derived_resource(
        &self,
        commit: storage_core::DerivedResourceCreateCommit,
    ) -> Result<storage_core::CommittedDerivedResource, StoreError> {
        resource_edges::create_derived_resource(self, commit)
    }

    fn create_resource(
        &self,
        request: WorkspaceCreateRequest,
        resource: ResourceRecord,
        mut revision: ResourceRevisionRecord,
        event: EventDraft,
        content: Vec<u8>,
    ) -> Result<CommittedResource, StoreError> {
        let content_digest = digest(&content);
        if resource.version != 1
            || revision.resource_id != resource.resource_id
            || revision.size_bytes != Some(content.len() as u64)
            || revision.content_digest.as_deref() != Some(content_digest.as_str())
            || event.workspace_id != resource.workspace_id
            || event.entity_type != "Resource"
            || event.entity_id != resource.resource_id
            || event.entity_revision != resource.version
        {
            return Err(StoreError::Invalid(
                "Resource create payload is inconsistent".to_owned(),
            ));
        }
        if request.principal_id.trim().is_empty() || request.request_id.trim().is_empty() {
            return Err(StoreError::Invalid(
                "Resource creation identity is invalid".to_owned(),
            ));
        }
        // Resolve committed exact retries and changed-payload conflicts before any
        // index preparation, content reservation, or aggregate BlobStore writes.
        // The shared request lock also prevents two in-process store handles from
        // both missing the receipt and publishing duplicate candidate blobs.
        let request_lock = self.create_request_lock(&request.principal_id, &request.request_id);
        let _request_guard = request_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(receipt) = self.check_resource_create_receipt(&request)? {
            return Ok(receipt);
        }
        // A committed request remains replayable after Workspace archival. New
        // requests still fail before any content/index/aggregate blob is prepared;
        // the transaction repeats this state check as its final serialization fence.
        match self.get_workspace(&resource.workspace_id)? {
            Some(workspace) if workspace.status == "ACTIVE" => {}
            Some(_) => {
                return Err(StoreError::Invalid(
                    "archived Workspace is read-only".to_owned(),
                ));
            }
            None => return Err(StoreError::NotFound),
        }
        let media_type = revision
            .media_type
            .clone()
            .unwrap_or_else(|| "application/octet-stream".to_owned());
        // The encrypted BlobRef has always used this fallback for absent MIME metadata.
        // Persist the same exact value on the immutable revision so v17's registry and
        // location guards can match the bytes that were actually published.
        revision.media_type = Some(media_type.clone());
        let should_index =
            resource_index::not_indexable_reason(&resource.display_name, &media_type, &content)
                .is_none();
        let index_write_lock =
            should_index.then(|| self.resource_index_write_lock(&resource.workspace_id));
        let _index_write_guard = index_write_lock
            .as_ref()
            .map(|lock| self.lock_resource_index_write(&resource.workspace_id, lock));
        let index_key_version = if should_index {
            Some(self.ensure_resource_index_key_history_available(&resource.workspace_id, None)?)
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
                &media_type,
                revision.content_digest.as_deref().unwrap_or_default(),
                &revision.observed_at,
                &content,
                index_key_version,
                |blob| self.reserve_resource_index_snapshot(&resource.workspace_id, blob),
            )?
        } else {
            None
        };
        let state_bytes = canonical_json(&resource)?;
        let state_blob = self.inner.blobs.put(
            &resource.workspace_id,
            BlobPurpose::AggregateState,
            &state_bytes,
            "application/vnd.litecowork.resource+json",
        )?;
        if self.inner.blobs.get(
            &resource.workspace_id,
            BlobPurpose::AggregateState,
            &state_blob,
        )? != state_bytes
        {
            return Err(StoreError::Integrity(
                "Resource aggregate state failed blob verification".to_owned(),
            ));
        }
        let expected_content_blob = BlobRef {
            digest: content_digest.clone(),
            size_bytes: content.len() as u64,
            media_type: media_type.to_owned(),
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
            &media_type,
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
        self.execute_command(
            Command::CreateResource {
                request,
                resource,
                revision,
                draft: event,
                state_ref,
                content_blob,
                text_index,
                location_id,
                edge: None,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn read_resource_content(
        &self,
        workspace_id: &str,
        resource_id: &str,
    ) -> Result<Option<StoredResourceContent>, StoreError> {
        self.read_resource_content_with_limit(workspace_id, resource_id, None, None)
    }

    fn get_resource_record(
        &self,
        workspace_id: &str,
        resource_id: &str,
    ) -> Result<Option<ResourceRecord>, StoreError> {
        SqliteWorkspaceStore::get_resource_record(self, workspace_id, resource_id)
    }

    fn get_resource_detail(
        &self,
        workspace_id: &str,
        resource_id: &str,
    ) -> Result<Option<storage_core::ResourceDetailRecord>, StoreError> {
        SqliteWorkspaceStore::get_resource_detail(self, workspace_id, resource_id)
    }

    fn list_resource_locations(
        &self,
        workspace_id: &str,
        resource_id: &str,
    ) -> Result<Option<Vec<ResourceLocationViewRecord>>, StoreError> {
        SqliteWorkspaceStore::list_resource_locations(self, workspace_id, resource_id)
    }

    fn list_resource_revisions_page(
        &self,
        workspace_id: &str,
        resource_id: &str,
        after_revision_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<storage_core::ResourceRevisionViewRecord>, StoreError> {
        SqliteWorkspaceStore::list_resource_revisions_page(
            self,
            workspace_id,
            resource_id,
            after_revision_id,
            limit,
        )
    }

    fn read_resource_content_bounded(
        &self,
        workspace_id: &str,
        resource_id: &str,
        revision_id: Option<&str>,
        maximum_bytes: u64,
    ) -> Result<Option<StoredResourceContent>, StoreError> {
        self.read_resource_content_with_limit(
            workspace_id,
            resource_id,
            revision_id,
            Some(maximum_bytes),
        )
    }

    fn search_resources_page(
        &self,
        workspace_id: &str,
        query: Option<&str>,
        kind: Option<&str>,
        freshness: Option<&str>,
        after_created_at: Option<&str>,
        after_resource_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ResourceSearchRecord>, StoreError> {
        SqliteWorkspaceStore::search_resources_page(
            self,
            workspace_id,
            query,
            kind,
            freshness,
            after_created_at,
            after_resource_id,
            limit,
        )
    }

    fn search_indexed_resource_text(
        &self,
        workspace_id: &str,
        query: &str,
        kind: Option<&str>,
        freshness: Option<&str>,
        after_created_at: Option<&str>,
        after_resource_id: Option<&str>,
        limit: usize,
    ) -> Result<ResourceTextSearchPage, StoreError> {
        const MAX_SCAN_CANDIDATES: usize = 200;
        const MAX_SCAN_BYTES: u64 = 64 * 1024 * 1024;

        if workspace_id.trim().is_empty()
            || !(1..=201).contains(&limit)
            || after_created_at.is_some() != after_resource_id.is_some()
        {
            return Err(StoreError::Invalid(
                "indexed Resource search query is invalid".to_owned(),
            ));
        }
        let terms = resource_index::query_terms(query)?;
        // Keep the current-head key snapshot, token derivation, and candidate query
        // consistent with local reindex/create/revision writers. Pin each candidate's
        // exact snapshot lock before releasing the Workspace lock; GC uses the same
        // lock and cannot remove a snapshot during bounded blob materialization.
        let index_write_lock = self.resource_index_write_lock(workspace_id);
        let index_write_guard = self.lock_resource_index_write(workspace_id, &index_write_lock);
        let (reply_sender, reply_receiver) = mpsc::channel();
        let versions = self.execute_command(
            Command::ListResourceIndexKeyVersions {
                workspace_id: workspace_id.to_owned(),
                exclude_resource_id: None,
                reply: reply_sender,
            },
            reply_receiver,
        )?;
        if versions.is_empty() {
            return Ok(ResourceTextSearchPage {
                items: Vec::new(),
                continuation: None,
            });
        }
        if versions.len() > resource_index::MAX_SEARCHABLE_KEY_VERSIONS {
            return Err(StoreError::Blob(
                "Resource index has too many retained key versions; reindex before searching"
                    .to_owned(),
            ));
        }
        let mut tokens_by_version = Vec::with_capacity(versions.len());
        for version in versions {
            let (resolved_version, tokens) =
                self.inner
                    .blobs
                    .resource_index_tokens(workspace_id, Some(version), &terms)?;
            if resolved_version != version || tokens.len() != terms.len() {
                return Err(StoreError::Integrity(
                    "Resource index key version changed during search".to_owned(),
                ));
            }
            tokens_by_version.push((version, tokens));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        let mut candidates = self.execute_command(
            Command::SearchResourceIndexCandidates {
                workspace_id: workspace_id.to_owned(),
                tokens_by_version,
                kind: kind.map(str::to_owned),
                freshness: freshness.map(str::to_owned),
                after_created_at: after_created_at.map(str::to_owned),
                after_resource_id: after_resource_id.map(str::to_owned),
                // Keep one candidate beyond the scan budget so a bounded page can
                // distinguish exhaustion from an unfinished frontier.
                limit: MAX_SCAN_CANDIDATES + 1,
                reply: reply_sender,
            },
            reply_receiver,
        )?;
        let has_candidate_after_scan_budget = candidates.len() > MAX_SCAN_CANDIDATES;
        candidates.truncate(MAX_SCAN_CANDIDATES);
        // Pin selected immutable snapshots before releasing the Workspace lock. GC
        // claims candidates durably, then takes these exact-object locks before remove;
        // bounded reads can therefore finish if a purge removes their SQL roots. The
        // scan below reads no more than 200 snapshots and 64 MiB total per request.
        let mut snapshot_digests = candidates
            .iter()
            .map(|candidate| candidate.extracted_blob.digest.clone())
            .collect::<Vec<_>>();
        snapshot_digests.sort_unstable();
        snapshot_digests.dedup();
        let snapshot_locks = snapshot_digests
            .iter()
            .map(|digest| self.resource_index_snapshot_operation_lock(workspace_id, digest))
            .collect::<Vec<_>>();
        let snapshot_guards = snapshot_locks
            .iter()
            .map(|lock| {
                lock.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            })
            .collect::<Vec<_>>();
        drop(index_write_guard);
        let mut candidates = candidates.into_iter().peekable();
        let mut current = Vec::with_capacity(limit);
        let mut scanned_bytes = 0u64;
        let mut frontier = None;
        let mut stopped_at_byte_budget = false;
        for candidate in candidates.by_ref() {
            let candidate_size = candidate.extracted_blob.size_bytes;
            if candidate_size > MAX_SCAN_BYTES {
                return Err(StoreError::Integrity(
                    "Resource index snapshot exceeds the bounded search size".to_owned(),
                ));
            }
            if scanned_bytes.saturating_add(candidate_size) > MAX_SCAN_BYTES {
                stopped_at_byte_budget = true;
                break;
            }
            let position = ResourceTextSearchPosition {
                created_at: candidate.record.summary.created_at.clone(),
                resource_id: candidate.record.summary.resource_id.clone(),
            };
            let mut materialized = resource_index::materialize_matches(
                self.inner.blobs.as_ref(),
                workspace_id,
                vec![candidate],
                &terms,
            )?;
            scanned_bytes = scanned_bytes.saturating_add(candidate_size);
            frontier = Some(position);
            let Some(match_record) = materialized.pop() else {
                return Err(StoreError::Integrity(
                    "Resource index candidate did not materialize".to_owned(),
                ));
            };
            let (reply_sender, reply_receiver) = mpsc::channel();
            let is_current = self.execute_command(
                Command::RecheckResourceIndexCandidate {
                    workspace_id: workspace_id.to_owned(),
                    resource_id: match_record.result.summary.resource_id.clone(),
                    revision_id: match_record.resource_revision_id.clone(),
                    source_digest: match_record.source_content_digest.clone(),
                    reply: reply_sender,
                },
                reply_receiver,
            )?;
            if is_current {
                current.push(match_record);
                if current.len() == limit {
                    break;
                }
            }
        }
        drop(snapshot_guards);
        let has_unexamined_candidates = stopped_at_byte_budget
            || candidates.peek().is_some()
            || frontier.is_some() && has_candidate_after_scan_budget;
        let continuation = if has_unexamined_candidates {
            frontier
        } else {
            None
        };
        Ok(ResourceTextSearchPage {
            items: current,
            continuation,
        })
    }

    fn collect_orphan_resource_index_blobs(
        &self,
        now: &str,
        limit: usize,
    ) -> Result<usize, StoreError> {
        if limit == 0 || limit > 100 || OffsetDateTime::parse(now, &Rfc3339).is_err() {
            return Err(StoreError::Invalid(
                "ResourceIndex blob sweep request is invalid".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        let candidates = self.execute_command(
            Command::ClaimOrphanResourceIndexBlobs {
                now: now.to_owned(),
                limit,
                reply: reply_sender,
            },
            reply_receiver,
        )?;
        let mut removed = 0;
        for (workspace_id, blob) in candidates {
            let operation_lock = self.resource_index_write_lock(&workspace_id);
            let _operation_guard = self.lock_resource_index_write(&workspace_id, &operation_lock);
            let snapshot_lock =
                self.resource_index_snapshot_operation_lock(&workspace_id, &blob.digest);
            let _snapshot_guard = snapshot_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.inner
                .blobs
                .remove(&workspace_id, BlobPurpose::ResourceIndex, &blob)?;
            let (reply_sender, reply_receiver) = mpsc::channel();
            self.execute_command(
                Command::FinishOrphanResourceIndexBlob {
                    workspace_id,
                    digest: blob.digest,
                    reply: reply_sender,
                },
                reply_receiver,
            )?;
            removed += 1;
        }
        Ok(removed)
    }

    fn collect_orphan_resource_content_blobs(
        &self,
        now: &str,
        limit: usize,
    ) -> Result<usize, StoreError> {
        if limit == 0 || limit > 100 || OffsetDateTime::parse(now, &Rfc3339).is_err() {
            return Err(StoreError::Invalid(
                "Resource content blob sweep request is invalid".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        let candidates = self.execute_command(
            Command::ClaimOrphanResourceContentBlobs {
                now: now.to_owned(),
                limit,
                reply: reply_sender,
            },
            reply_receiver,
        )?;
        let mut removed = 0;
        for (workspace_id, blob) in candidates {
            let operation_lock =
                self.resource_content_blob_operation_lock(&workspace_id, &blob.digest);
            let _operation_guard = operation_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.inner
                .blobs
                .remove(&workspace_id, BlobPurpose::Resource, &blob)?;
            let (reply_sender, reply_receiver) = mpsc::channel();
            self.execute_command(
                Command::FinishOrphanResourceContentBlob {
                    workspace_id,
                    digest: blob.digest,
                    reply: reply_sender,
                },
                reply_receiver,
            )?;
            removed += 1;
        }
        Ok(removed)
    }

    fn reindex_resource_text(
        &self,
        mut request: ResourceTextIndexRebuildRequest,
    ) -> Result<ResourceTextIndexRebuildResult, StoreError> {
        validate_nonempty(&[
            &request.principal_id,
            &request.request_id,
            &request.workspace_id,
            &request.resource_id,
            &request.resource_revision_id,
            &request.content_digest,
            &request.indexed_at,
            &request.correlation_id,
        ])?;
        if !valid_shared_idempotency_key(&request.request_id)
            || !storage_core::is_sha256_digest(&request.content_digest)
        {
            return Err(StoreError::Invalid(
                "Resource text reindex identity is invalid".to_owned(),
            ));
        }
        request.indexed_at = canonicalize_utc_timestamp(&request.indexed_at)?;
        let payload = json!({
            "operation": "resource.text_index.rebuild.v1",
            "workspace_id": &request.workspace_id,
            "resource_id": &request.resource_id,
            "resource_revision_id": &request.resource_revision_id,
            "content_digest": &request.content_digest,
        });
        let request_digest = digest(&canonical_json(&payload)?);

        // Check the durable receipt before requiring source bytes or a live head. A
        // retry after a lost response must replay the original typed outcome exactly.
        let (reply_sender, reply_receiver) = mpsc::channel();
        if let Some(receipt) = self.execute_command(
            Command::CheckResourceTextIndexRebuildReceipt {
                principal_id: request.principal_id.clone(),
                request_id: request.request_id.clone(),
                request_digest: request_digest.clone(),
                reply: reply_sender,
            },
            reply_receiver,
        )? {
            return Ok(receipt);
        }

        // Keep the key-version preflight, candidate blob preparation, and durable
        // projection commit in one per-Workspace critical section. The SQL guard
        // remains authoritative for any writer outside this process-local lock.
        let _index_write_lock = self.resource_index_write_lock(&request.workspace_id);
        let _index_write_guard =
            self.lock_resource_index_write(&request.workspace_id, &_index_write_lock);

        let workspace = self
            .get_workspace(&request.workspace_id)?
            .ok_or(StoreError::NotFound)?;
        if workspace.owner_principal_id != request.principal_id {
            return Err(StoreError::NotFound);
        }
        if workspace.status != "ACTIVE" {
            return Err(StoreError::Invalid(
                "an archived Workspace is read-only".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        let summary = self
            .execute_command(
                Command::GetCurrentResourceSummary {
                    workspace_id: request.workspace_id.clone(),
                    resource_id: request.resource_id.clone(),
                    reply: reply_sender,
                },
                reply_receiver,
            )?
            .ok_or(StoreError::NotFound)?;
        if summary.resource_revision_id != request.resource_revision_id
            || summary.content_digest != request.content_digest
        {
            return Err(StoreError::Conflict {
                expected: None,
                actual: None,
            });
        }

        let (outcome, reason, index) = if summary.size_bytes
            > resource_index::MAX_INDEXABLE_RESOURCE_BYTES
        {
            (
                ResourceTextIndexRebuildOutcome::NotIndexable,
                Some(ResourceTextIndexSkipReason::OverSizeLimit),
                None,
            )
        } else if !resource_index::is_allowlisted_text(&summary.display_name, &summary.media_type) {
            (
                ResourceTextIndexRebuildOutcome::NotIndexable,
                Some(ResourceTextIndexSkipReason::UnsupportedType),
                None,
            )
        } else {
            let content = self
                .read_resource_content_bounded(
                    &request.workspace_id,
                    &request.resource_id,
                    Some(&request.resource_revision_id),
                    resource_index::MAX_INDEXABLE_RESOURCE_BYTES,
                )?
                .ok_or(StoreError::NotFound)?;
            if content.summary.resource_revision_id != request.resource_revision_id
                || content.summary.content_digest != request.content_digest
            {
                return Err(StoreError::Conflict {
                    expected: None,
                    actual: None,
                });
            }
            if let Some(reason) = resource_index::not_indexable_reason(
                &summary.display_name,
                &summary.media_type,
                &content.content,
            ) {
                (
                    ResourceTextIndexRebuildOutcome::NotIndexable,
                    Some(reason),
                    None,
                )
            } else {
                let index_key_version = self.ensure_resource_index_key_history_available(
                    &request.workspace_id,
                    Some(&request.resource_id),
                )?;
                let index = resource_index::prepare(
                    self.inner.blobs.as_ref(),
                    &request.workspace_id,
                    &request.resource_id,
                    &request.resource_revision_id,
                    &summary.display_name,
                    &summary.media_type,
                    &request.content_digest,
                    &request.indexed_at,
                    &content.content,
                    index_key_version,
                    |blob| self.reserve_resource_index_snapshot(&request.workspace_id, blob),
                )?
                .ok_or_else(|| {
                    StoreError::Integrity(
                        "Resource index preparation declined an eligible source".to_owned(),
                    )
                })?;
                (ResourceTextIndexRebuildOutcome::Indexed, None, Some(index))
            }
        };
        let result = ResourceTextIndexRebuildResult {
            request_id: request.request_id.clone(),
            correlation_id: request.correlation_id.clone(),
            workspace_id: request.workspace_id.clone(),
            resource_id: request.resource_id.clone(),
            resource_revision_id: request.resource_revision_id.clone(),
            content_digest: request.content_digest.clone(),
            outcome,
            reason,
        };
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::CommitResourceTextIndexRebuild {
                request,
                request_digest,
                result,
                index,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }
}

impl WorkspaceRootStore for SqliteWorkspaceStore {
    fn create_workspace_root(
        &self,
        commit: WorkspaceRootCreateCommit,
    ) -> Result<CommittedWorkspaceRoot, StoreError> {
        validate_workspace_root_commit(&commit)?;
        let resource_bytes = canonical_json(&commit.resource)?;
        let resource_blob = self.inner.blobs.put(
            &commit.resource.workspace_id,
            BlobPurpose::AggregateState,
            &resource_bytes,
            "application/vnd.litecowork.resource+json",
        )?;
        if self.inner.blobs.get(
            &commit.resource.workspace_id,
            BlobPurpose::AggregateState,
            &resource_blob,
        )? != resource_bytes
        {
            return Err(StoreError::Integrity(
                "Resource state blob failed verification".to_owned(),
            ));
        }
        let root_bytes = canonical_json(&commit.root)?;
        let root_blob = self.inner.blobs.put(
            &commit.root.workspace_id,
            BlobPurpose::AggregateState,
            &root_bytes,
            "application/vnd.litecowork.workspace-root+json",
        )?;
        if self.inner.blobs.get(
            &commit.root.workspace_id,
            BlobPurpose::AggregateState,
            &root_blob,
        )? != root_bytes
        {
            return Err(StoreError::Integrity(
                "WorkspaceRoot state blob failed verification".to_owned(),
            ));
        }
        let resource_state_ref = AggregateStateRef {
            blob: resource_blob,
            entity_revision: commit.resource.version,
            record_schema_version: 1,
        };
        let root_state_ref = AggregateStateRef {
            blob: root_blob,
            entity_revision: commit.root.version,
            record_schema_version: 1,
        };
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::CreateWorkspaceRoot {
                commit,
                resource_state_ref,
                root_state_ref,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn list_workspace_roots(
        &self,
        workspace_id: &str,
        status: Option<&str>,
        after_created_at: Option<&str>,
        after_workspace_root_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<storage_core::WorkspaceRootListRecord>, StoreError> {
        if workspace_id.trim().is_empty()
            || !(1..=101).contains(&limit)
            || after_created_at.is_some() != after_workspace_root_id.is_some()
            || status.is_some_and(|value| {
                !matches!(value, "ACTIVE" | "PAUSED" | "REVOKED" | "UNAVAILABLE")
            })
        {
            return Err(StoreError::Invalid(
                "WorkspaceRoot page query is invalid".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ListWorkspaceRoots {
                workspace_id: workspace_id.to_owned(),
                status: status.map(str::to_owned),
                after_created_at: after_created_at.map(str::to_owned),
                after_workspace_root_id: after_workspace_root_id.map(str::to_owned),
                limit,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn get_workspace_root(
        &self,
        workspace_id: &str,
        workspace_root_id: &str,
    ) -> Result<Option<WorkspaceRootRecord>, StoreError> {
        if workspace_id.trim().is_empty() || workspace_root_id.trim().is_empty() {
            return Err(StoreError::Invalid(
                "WorkspaceRoot identity is invalid".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetWorkspaceRoot {
                workspace_id: workspace_id.to_owned(),
                workspace_root_id: workspace_root_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn update_workspace_root_status(
        &self,
        commit: WorkspaceRootStatusCommit,
    ) -> Result<CommittedWorkspaceRootStatus, StoreError> {
        validate_workspace_root_status_commit(&commit)?;
        let root_bytes = canonical_json(&commit.root)?;
        let root_blob = self.inner.blobs.put(
            &commit.root.workspace_id,
            BlobPurpose::AggregateState,
            &root_bytes,
            "application/vnd.litecowork.workspace-root+json",
        )?;
        if self.inner.blobs.get(
            &commit.root.workspace_id,
            BlobPurpose::AggregateState,
            &root_blob,
        )? != root_bytes
        {
            return Err(StoreError::Integrity(
                "WorkspaceRoot state blob failed verification".to_owned(),
            ));
        }
        let root_state_ref = AggregateStateRef {
            blob: root_blob,
            entity_revision: commit.root.version,
            record_schema_version: 1,
        };
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::UpdateWorkspaceRootStatus {
                commit,
                root_state_ref,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn resume_workspace_root(
        &self,
        commit: WorkspaceRootResumeCommit,
    ) -> Result<CommittedWorkspaceRootStatus, StoreError> {
        validate_workspace_root_resume_commit(&commit)?;
        let root_bytes = canonical_json(&commit.root)?;
        let root_blob = self.inner.blobs.put(
            &commit.root.workspace_id,
            BlobPurpose::AggregateState,
            &root_bytes,
            "application/vnd.litecowork.workspace-root+json",
        )?;
        if self.inner.blobs.get(
            &commit.root.workspace_id,
            BlobPurpose::AggregateState,
            &root_blob,
        )? != root_bytes
        {
            return Err(StoreError::Integrity(
                "WorkspaceRoot state blob failed verification".to_owned(),
            ));
        }
        let resource_bytes = canonical_json(&commit.resource)?;
        let resource_blob = self.inner.blobs.put(
            &commit.resource.workspace_id,
            BlobPurpose::AggregateState,
            &resource_bytes,
            "application/vnd.litecowork.resource+json",
        )?;
        if self.inner.blobs.get(
            &commit.resource.workspace_id,
            BlobPurpose::AggregateState,
            &resource_blob,
        )? != resource_bytes
        {
            return Err(StoreError::Integrity(
                "Resource state blob failed verification".to_owned(),
            ));
        }
        let root_state_ref = AggregateStateRef {
            blob: root_blob,
            entity_revision: commit.root.version,
            record_schema_version: 1,
        };
        let resource_state_ref = AggregateStateRef {
            blob: resource_blob,
            entity_revision: commit.resource.version,
            record_schema_version: 1,
        };
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ResumeWorkspaceRoot {
                commit,
                root_state_ref,
                resource_state_ref,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn get_workspace_root_status_receipt(
        &self,
        request: &WorkspaceCreateRequest,
    ) -> Result<Option<CommittedWorkspaceRootStatus>, StoreError> {
        if request.principal_id.trim().is_empty()
            || request.request_id.trim().is_empty()
            || contains_private_path_field(&request.request_payload)
        {
            return Err(StoreError::Invalid(
                "WorkspaceRoot status receipt query is invalid".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetWorkspaceRootStatusReceipt {
                request: request.clone(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn list_workspace_root_revalidation_candidates(
        &self,
        runtime_id: &str,
        runtime_incarnation_id: &str,
        after_created_at: Option<&str>,
        after_workspace_root_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<WorkspaceRootRevalidationCandidate>, StoreError> {
        if runtime_id.trim().is_empty()
            || runtime_incarnation_id.trim().is_empty()
            || !(1..=101).contains(&limit)
            || after_created_at.is_some() != after_workspace_root_id.is_some()
        {
            return Err(StoreError::Invalid(
                "WorkspaceRoot revalidation page is invalid".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ListWorkspaceRootRevalidationCandidates {
                runtime_id: runtime_id.to_owned(),
                runtime_incarnation_id: runtime_incarnation_id.to_owned(),
                after_created_at: after_created_at.map(str::to_owned),
                after_workspace_root_id: after_workspace_root_id.map(str::to_owned),
                limit,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn commit_workspace_root_revalidation(
        &self,
        commit: WorkspaceRootRevalidationCommit,
    ) -> Result<CommittedWorkspaceRootRevalidation, StoreError> {
        validate_workspace_root_revalidation_commit(&commit)?;
        let root_state_ref = if commit.root_event.is_some() {
            let bytes = canonical_json(&commit.root)?;
            let blob = self.inner.blobs.put(
                &commit.root.workspace_id,
                BlobPurpose::AggregateState,
                &bytes,
                "application/vnd.litecowork.workspace-root+json",
            )?;
            if self.inner.blobs.get(
                &commit.root.workspace_id,
                BlobPurpose::AggregateState,
                &blob,
            )? != bytes
            {
                return Err(StoreError::Integrity(
                    "WorkspaceRoot state blob failed verification".to_owned(),
                ));
            }
            Some(AggregateStateRef {
                blob,
                entity_revision: commit.root.version,
                record_schema_version: 1,
            })
        } else {
            None
        };
        let resource_state_ref = if commit.location_event.is_some() {
            let bytes = canonical_json(&commit.resource)?;
            let blob = self.inner.blobs.put(
                &commit.resource.workspace_id,
                BlobPurpose::AggregateState,
                &bytes,
                "application/vnd.litecowork.resource+json",
            )?;
            if self.inner.blobs.get(
                &commit.resource.workspace_id,
                BlobPurpose::AggregateState,
                &blob,
            )? != bytes
            {
                return Err(StoreError::Integrity(
                    "Resource state blob failed verification".to_owned(),
                ));
            }
            Some(AggregateStateRef {
                blob,
                entity_revision: commit.resource.version,
                record_schema_version: 1,
            })
        } else {
            None
        };
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::CommitWorkspaceRootRevalidation {
                commit,
                root_state_ref,
                resource_state_ref,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn get_workspace_root_scan_candidate(
        &self,
        principal_id: &str,
        workspace_id: &str,
        workspace_root_id: &str,
        runtime_id: &str,
        runtime_incarnation_id: &str,
    ) -> Result<Option<WorkspaceRootScanCandidate>, StoreError> {
        for value in [
            principal_id,
            workspace_id,
            workspace_root_id,
            runtime_id,
            runtime_incarnation_id,
        ] {
            if value.trim().is_empty() || value.contains('\0') {
                return Err(StoreError::Invalid(
                    "WorkspaceRoot scan candidate identity is invalid".to_owned(),
                ));
            }
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetWorkspaceRootScanCandidate {
                principal_id: principal_id.to_owned(),
                workspace_id: workspace_id.to_owned(),
                workspace_root_id: workspace_root_id.to_owned(),
                runtime_id: runtime_id.to_owned(),
                runtime_incarnation_id: runtime_incarnation_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn get_workspace_root_scan_receipt(
        &self,
        request: &WorkspaceCreateRequest,
    ) -> Result<Option<WorkspaceRootScanResult>, StoreError> {
        validate_workspace_root_scan_request(request)?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetWorkspaceRootScanReceipt {
                request: request.clone(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn commit_workspace_root_scan(
        &self,
        commit: WorkspaceRootScanCommit,
    ) -> Result<WorkspaceRootScanResult, StoreError> {
        validate_workspace_root_scan_commit(&commit)?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::CommitWorkspaceRootScan {
                commit,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }
}

impl ContextDocumentStatusStore for SqliteWorkspaceStore {
    fn set_context_document_status(
        &self,
        command: ContextDocumentStatusCommand,
    ) -> Result<CommittedContextDocumentStatus, StoreError> {
        for value in [
            command.workspace_id.as_str(),
            command.resource_id.as_str(),
            command.principal_id.as_str(),
            command.request_id.as_str(),
            command.event.event_id.as_str(),
            command.event.origin_runtime_id.as_str(),
            command.event.hlc_timestamp.as_str(),
            command.event.correlation_id.as_str(),
            command.event.recorded_at.as_str(),
        ] {
            if value.trim().is_empty() || value.contains('\0') {
                return Err(StoreError::Invalid(
                    "ContextDocument status command identity is invalid".to_owned(),
                ));
            }
        }
        if command.expected_version == 0 {
            return Err(StoreError::Invalid(
                "expected Resource version must be positive".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::SetContextDocumentStatus {
                command,
                blobs: self.inner.blobs.clone(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }
}
