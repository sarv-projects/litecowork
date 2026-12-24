impl AgentCatalogStore for SqliteWorkspaceStore {
    fn put_agent_profile(
        &self,
        profile: AgentProfileRecord,
        endpoints: Vec<AgentEndpointRecord>,
    ) -> Result<(), StoreError> {
        validate_agent_profile(&profile, &endpoints)?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::PutAgentProfile {
                profile,
                endpoints,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn register_local_endpoint_binding(
        &self,
        binding: storage_core::LocalAgentEndpointBindingInput,
    ) -> Result<(), StoreError> {
        validate_local_endpoint_binding(&binding)?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::RegisterLocalAgentEndpointBinding {
                binding,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn get_local_endpoint_binding(
        &self,
        runtime_id: &str,
        runtime_incarnation_id: &str,
        endpoint_id: &str,
        now: &str,
    ) -> Result<Option<LocalAgentEndpointBindingRecord>, StoreError> {
        validate_nonempty(&[runtime_id, runtime_incarnation_id, endpoint_id])?;
        validate_timestamp(now)?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetLocalAgentEndpointBinding {
                runtime_id: runtime_id.to_owned(),
                runtime_incarnation_id: runtime_incarnation_id.to_owned(),
                endpoint_id: endpoint_id.to_owned(),
                now: now.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn publish_runtime_offer(&self, offer: RuntimeOfferRecord) -> Result<(), StoreError> {
        validate_runtime_offer(&offer)?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::PublishRuntimeOffer {
                offer,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn list_runtime_offers(
        &self,
        request: RuntimeOfferPageRequest,
    ) -> Result<Vec<RuntimeOfferRecord>, StoreError> {
        validate_nonempty(&[
            &request.owner_principal_id,
            &request.workspace_id,
            &request.runtime_id,
        ])?;
        validate_timestamp(&request.now)?;
        if !(1..=201).contains(&request.limit) {
            return Err(StoreError::Invalid(
                "runtime offer page limit is outside 1..=201".to_owned(),
            ));
        }
        if let Some(incarnation_id) = request.expected_incarnation_id.as_deref() {
            validate_nonempty(&[incarnation_id])?;
        }
        if let Some(position) = &request.after {
            validate_nonempty(&[
                &position.runtime_incarnation_id,
                &position.offer_kind,
                &position.offer_ref,
            ])?;
            if request.expected_incarnation_id.as_deref()
                != Some(position.runtime_incarnation_id.as_str())
            {
                return Err(StoreError::Invalid(
                    "runtime offer cursor incarnation is inconsistent".to_owned(),
                ));
            }
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ListRuntimeOffers {
                request,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn list_runtime_capability_hosts(
        &self,
        request: RuntimeCapabilityHostPageRequest,
    ) -> Result<Vec<RuntimeCapabilityHostRecord>, StoreError> {
        validate_nonempty(&[
            &request.owner_principal_id,
            &request.workspace_id,
            &request.runtime_id,
        ])?;
        validate_timestamp(&request.now)?;
        if !(1..=201).contains(&request.limit) {
            return Err(StoreError::Invalid(
                "Runtime capability host page limit is outside 1..=201".to_owned(),
            ));
        }
        if let Some(incarnation_id) = request.expected_incarnation_id.as_deref() {
            validate_nonempty(&[incarnation_id])?;
        }
        if let Some(position) = &request.after {
            validate_nonempty(&[&position.runtime_incarnation_id, &position.host_instance_id])?;
            if request.expected_incarnation_id.as_deref()
                != Some(position.runtime_incarnation_id.as_str())
            {
                return Err(StoreError::Invalid(
                    "Runtime capability host cursor incarnation is inconsistent".to_owned(),
                ));
            }
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ListRuntimeCapabilityHosts {
                request,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn list_agent_profiles(
        &self,
        owner_principal_id: &str,
        workspace_id: &str,
        now: &str,
    ) -> Result<Vec<AgentProfileViewRecord>, StoreError> {
        validate_nonempty(&[owner_principal_id, workspace_id])?;
        validate_timestamp(now)?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ListAgentProfiles {
                owner_principal_id: owner_principal_id.to_owned(),
                workspace_id: workspace_id.to_owned(),
                now: now.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn create_agent_binding(
        &self,
        request: AgentBindingCreateRequest,
    ) -> Result<CommittedAgentBinding, StoreError> {
        validate_agent_binding_create(&request)?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::CreateAgentBinding {
                request,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn get_agent_binding(
        &self,
        owner_principal_id: &str,
        workspace_id: &str,
        agent_binding_id: &str,
    ) -> Result<Option<AgentBindingRecord>, StoreError> {
        validate_nonempty(&[owner_principal_id, workspace_id, agent_binding_id])?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetAgentBinding {
                owner_principal_id: owner_principal_id.to_owned(),
                workspace_id: workspace_id.to_owned(),
                agent_binding_id: agent_binding_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn list_agent_bindings(
        &self,
        owner_principal_id: &str,
        workspace_id: &str,
    ) -> Result<Vec<AgentBindingRecord>, StoreError> {
        validate_nonempty(&[owner_principal_id, workspace_id])?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ListAgentBindings {
                owner_principal_id: owner_principal_id.to_owned(),
                workspace_id: workspace_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn get_agent_binding_mutation_receipt(
        &self,
        principal_id: &str,
        request_id: &str,
        request_payload: &Value,
    ) -> Result<Option<CommittedAgentBinding>, StoreError> {
        validate_nonempty(&[principal_id, request_id])?;
        let request_digest = digest(&canonical_json(request_payload)?);
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetAgentBindingReceipt {
                principal_id: principal_id.to_owned(),
                request_id: request_id.to_owned(),
                request_digest,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn enable_agent_binding(
        &self,
        request: AgentBindingEnableRequest,
    ) -> Result<CommittedAgentBinding, StoreError> {
        validate_agent_binding_enable(&request)?;
        if let Some(replay) = self.get_agent_binding_mutation_receipt(
            &request.request.principal_id,
            &request.request.request_id,
            &request.request.request_payload,
        )? {
            return Ok(replay);
        }
        let binding = self
            .get_agent_binding(
                &request.request.principal_id,
                &request.workspace_id,
                &request.agent_binding_id,
            )?
            .ok_or(StoreError::NotFound)?;
        if binding.version != request.expected_version {
            return Err(StoreError::Conflict {
                expected: Some(request.expected_version),
                actual: Some(binding.version),
            });
        }
        if binding.enabled {
            return Err(StoreError::Invalid(
                "AgentBinding is already enabled".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::EnableAgentBinding {
                request,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn disable_agent_binding(
        &self,
        request: AgentBindingDisableRequest,
    ) -> Result<CommittedAgentBinding, StoreError> {
        validate_agent_binding_disable(&request)?;
        if let Some(replay) = self.get_agent_binding_mutation_receipt(
            &request.request.principal_id,
            &request.request.request_id,
            &request.request.request_payload,
        )? {
            return Ok(replay);
        }

        let current = self
            .get_agent_binding(
                &request.request.principal_id,
                &request.workspace_id,
                &request.agent_binding_id,
            )?
            .ok_or(StoreError::NotFound)?;
        if current.version != request.expected_version {
            return Err(StoreError::Conflict {
                expected: Some(request.expected_version),
                actual: Some(current.version),
            });
        }
        if !current.enabled {
            return Err(StoreError::Invalid(
                "AgentBinding is already disabled".to_owned(),
            ));
        }
        let workspace = self
            .get_workspace(&request.workspace_id)?
            .ok_or(StoreError::NotFound)?;
        if workspace.default_agent_binding_id.as_deref() == Some(request.agent_binding_id.as_str())
        {
            return Err(StoreError::Conflict {
                expected: None,
                actual: None,
            });
        }

        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::DisableAgentBinding {
                request,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }
}

include!("../agent_session_store_impl.rs");

include!("../agent_host_and_task_store_impl.rs");

impl SqliteWorkspaceStore {
    fn accept_initial_plan_inner(
        &self,
        mut commit: PlanAcceptanceCommit,
        proposal_consume: Option<Box<storage_core::ConsumePendingPlanProposal>>,
    ) -> Result<PlanAcceptance, StoreError> {
        commit.plan_revision.created_at =
            canonicalize_utc_timestamp(&commit.plan_revision.created_at)?;
        validate_plan_acceptance_commit(&commit)?;

        let mut task = self
            .get_task(&commit.workspace_id, &commit.task_id)?
            .ok_or(StoreError::NotFound)?;
        task.task.current_plan_revision = Some(1);
        task.task.version = task
            .task
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Integrity("Task version exhausted".to_owned()))?;
        task.task.updated_at = commit.plan_revision.created_at.clone();
        let snapshot = TaskAggregateSnapshot {
            task: task.task.clone(),
            current_spec_revision: task.current_spec_revision,
            current_plan_revision: Some(commit.plan_revision.clone()),
            current_steps: commit.materialized_steps.clone(),
        };
        let snapshot_bytes = canonical_json(&snapshot)?;
        let task_blob = self.inner.blobs.put(
            &commit.workspace_id,
            BlobPurpose::AggregateState,
            &snapshot_bytes,
            TASK_STATE_MEDIA_TYPE,
        )?;
        if task_blob.size_bytes != snapshot_bytes.len() as u64
            || self.inner.blobs.get(
                &commit.workspace_id,
                BlobPurpose::AggregateState,
                &task_blob,
            )? != snapshot_bytes
        {
            return Err(StoreError::Integrity(
                "accepted Task plan snapshot failed verification".to_owned(),
            ));
        }
        let task_state_ref = AggregateStateRef {
            blob: task_blob,
            entity_revision: task.task.version,
            record_schema_version: 1,
        };
        let mut step_state_refs = Vec::with_capacity(commit.materialized_steps.len());
        for step in &commit.materialized_steps {
            let bytes = canonical_json(step)?;
            let blob = self.inner.blobs.put(
                &commit.workspace_id,
                BlobPurpose::AggregateState,
                &bytes,
                "application/vnd.litecowork.step+json",
            )?;
            if blob.size_bytes != bytes.len() as u64
                || self
                    .inner
                    .blobs
                    .get(&commit.workspace_id, BlobPurpose::AggregateState, &blob)?
                    != bytes
            {
                return Err(StoreError::Integrity(
                    "accepted Step snapshot failed verification".to_owned(),
                ));
            }
            step_state_refs.push(AggregateStateRef {
                blob,
                entity_revision: step.version,
                record_schema_version: 1,
            });
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::AcceptInitialPlan {
                commit: Box::new(commit),
                task_state_ref,
                step_state_refs,
                proposal_consume,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    pub fn read_task_version(
        &self,
        workspace_id: &str,
        task_id: &str,
    ) -> Result<Option<u64>, StoreError> {
        validate_nonempty(&[workspace_id, task_id])?;
        let workspace_id = workspace_id.to_owned();
        let task_id = task_id.to_owned();
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let _ = reply.send((|| {
                        let version: Option<i64> = connection
                            .query_row(
                                "SELECT version FROM tasks WHERE workspace_id = ?1 AND task_id = ?2",
                                params![workspace_id, task_id],
                                |row| row.get(0),
                            )
                            .optional()
                            .map_err(map_database_error)?;
                        version
                            .map(|value| from_sql_i64(value, "task version"))
                            .transpose()
                    })());
                }),
            },
            receive,
        )
    }

    pub fn request_task_cancellation(
        &self,
        workspace_id: &str,
        task_id: &str,
        expected_version: u64,
    ) -> Result<(String, u64), StoreError> {
        validate_nonempty(&[workspace_id, task_id])?;
        let workspace_id = workspace_id.to_owned();
        let task_id = task_id.to_owned();
        let (reply, receive) = mpsc::channel();
        self.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let _ = reply.send((|| {
                        let tx = connection
                            .transaction_with_behavior(TransactionBehavior::Immediate)
                            .map_err(map_database_error)?;
                        let row: Option<(String, i64)> = tx
                            .query_row(
                                "SELECT status, version FROM tasks
                                 WHERE workspace_id = ?1 AND task_id = ?2",
                                params![workspace_id, task_id],
                                |row| Ok((row.get(0)?, row.get(1)?)),
                            )
                            .optional()
                            .map_err(map_database_error)?;
                        let Some((status, version)) = row else {
                            return Err(StoreError::NotFound);
                        };
                        let version = from_sql_i64(version, "task version")?;
                        if version != expected_version {
                            return Err(StoreError::Conflict {
                                expected: Some(expected_version),
                                actual: Some(version),
                            });
                        }
                        if matches!(
                            status.as_str(),
                            "CANCELLED" | "COMPLETED" | "FAILED"
                        ) {
                            return Err(StoreError::Invalid(format!(
                                "Task status {status} cannot be cancelled"
                            )));
                        }
                        if status == "CANCEL_REQUESTED" {
                            tx.commit().map_err(map_database_error)?;
                            return Ok((status, version));
                        }
                        let now = OffsetDateTime::now_utc()
                            .format(&Rfc3339)
                            .map_err(|_| StoreError::Invalid("clock unavailable".into()))?;
                        let next = version
                            .checked_add(1)
                            .ok_or_else(|| StoreError::Invalid("task version overflow".into()))?;
                        let updated = tx
                            .execute(
                                "UPDATE tasks
                                 SET status = 'CANCEL_REQUESTED', updated_at = ?1, version = ?2
                                 WHERE workspace_id = ?3 AND task_id = ?4 AND version = ?5
                                   AND status NOT IN ('CANCELLED','COMPLETED','FAILED','CANCEL_REQUESTED')",
                                params![
                                    now,
                                    to_sql_i64(next, "task version")?,
                                    workspace_id,
                                    task_id,
                                    to_sql_i64(expected_version, "expected task version")?
                                ],
                            )
                            .map_err(map_database_error)?;
                        if updated != 1 {
                            return Err(StoreError::Conflict {
                                expected: Some(expected_version),
                                actual: None,
                            });
                        }
                        tx.commit().map_err(map_database_error)?;
                        Ok(("CANCEL_REQUESTED".to_owned(), next))
                    })());
                }),
            },
            receive,
        )
    }
}


impl SqliteWorkspaceStore {
    /// Commit the durable owner-choice request that a pinned `ASK` lead-failover
    /// policy requires. The transaction re-reads the policy, the current lead, the
    /// observation freshness and the fallback eligibility before it writes the
    /// `UserRequest`, its `user.request.created.v1` event and the replay receipt.
    pub fn commit_lead_failover_choice_request(
        &self,
        commit: LeadFailoverChoiceRequestCommit,
    ) -> Result<LeadFailoverChoiceRequestReceipt, StoreError> {
        let (reply_sender, reply_receiver) = mpsc::channel();
        let blobs = Arc::clone(&self.inner.blobs);
        self.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let _ = reply_sender.send(lead_failover_choice_request::commit_transaction(
                        connection,
                        blobs.as_ref(),
                        commit,
                    ));
                }),
            },
            reply_receiver,
        )
    }

    fn read_resource_content_with_limit(
        &self,
        workspace_id: &str,
        resource_id: &str,
        revision_id: Option<&str>,
        maximum_bytes: Option<u64>,
    ) -> Result<Option<StoredResourceContent>, StoreError> {
        let (reply_sender, reply_receiver) = mpsc::channel();
        let resolved = self.execute_command(
            Command::ReadResourceContent {
                workspace_id: workspace_id.to_owned(),
                resource_id: resource_id.to_owned(),
                revision_id: revision_id.map(str::to_owned),
                maximum_bytes,
                reply: reply_sender,
            },
            reply_receiver,
        )?;
        let Some((summary, blob)) = resolved else {
            return Ok(None);
        };
        let operation_lock = self.resource_content_blob_operation_lock(workspace_id, &blob.digest);
        let _operation_guard = operation_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        // The first lookup selects an immutable revision before acquiring its digest lock.
        // Revalidate that exact revision while holding the lock so a concurrent purge or
        // location removal cannot make GC win between selection and BlobStore::get.
        let (reply_sender, reply_receiver) = mpsc::channel();
        let revalidated = self.execute_command(
            Command::ReadResourceContent {
                workspace_id: workspace_id.to_owned(),
                resource_id: resource_id.to_owned(),
                revision_id: Some(summary.resource_revision_id.clone()),
                maximum_bytes,
                reply: reply_sender,
            },
            reply_receiver,
        )?;
        let Some((revalidated_summary, revalidated_blob)) = revalidated else {
            return Ok(None);
        };
        if revalidated_blob != blob
            || revalidated_summary.resource_revision_id != summary.resource_revision_id
        {
            return Err(StoreError::Integrity(
                "Resource revision content changed during read admission".to_owned(),
            ));
        }
        let content = match self
            .inner
            .blobs
            .get(workspace_id, BlobPurpose::Resource, &blob)
        {
            Ok(content) => content,
            Err(error) => {
                return Err(self.resource_read_error_after_blob_failure(
                    workspace_id,
                    resource_id,
                    error,
                ));
            }
        };
        if content.len() as u64 != revalidated_summary.size_bytes
            || digest(&content) != revalidated_summary.content_digest
        {
            return Err(StoreError::Integrity(
                "Resource content does not match its immutable revision".to_owned(),
            ));
        }
        Ok(Some(StoredResourceContent {
            summary: revalidated_summary,
            content,
        }))
    }
}

include!("../resource_and_root_store_impl.rs");

include!("../resource_upload_store_impl.rs");

impl SqliteWorkspaceStore {
    fn lock_resource_index_write<'a>(
        &self,
        workspace_id: &str,
        lock: &'a Mutex<()>,
    ) -> std::sync::MutexGuard<'a, ()> {
        let _ = workspace_id;
        #[cfg(test)]
        if matches!(lock.try_lock(), Err(std::sync::TryLockError::WouldBlock)) {
            let key = (self.inner.database_path.clone(), workspace_id.to_owned());
            if let Some(observer) = RESOURCE_INDEX_WRITE_CONTENTION_OBSERVERS
                .get_or_init(|| Mutex::new(HashMap::new()))
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&key)
            {
                let _ = observer.send(());
            }
        }

        lock.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[cfg(test)]
    fn observe_next_resource_index_write_contention(
        &self,
        workspace_id: &str,
        observer: SyncSender<()>,
    ) {
        let key = (self.inner.database_path.clone(), workspace_id.to_owned());
        RESOURCE_INDEX_WRITE_CONTENTION_OBSERVERS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key, observer);
    }

    fn resource_index_write_lock(&self, workspace_id: &str) -> Arc<Mutex<()>> {
        // Separate handles in this process must share the preflight/preparation
        // critical section. litecoworkd's database instance lock remains the
        // cross-process owner boundary; the transaction guard is the final defense.
        let key = (self.inner.database_path.clone(), workspace_id.to_owned());
        let mut locks = RESOURCE_INDEX_WRITE_LOCKS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(Mutex::new(()));
        locks.insert(key, Arc::downgrade(&lock));
        lock
    }

    fn resource_index_snapshot_operation_lock(
        &self,
        workspace_id: &str,
        digest: &str,
    ) -> Arc<Mutex<()>> {
        // Search materialization and exact-object GC share this lock across separately
        // opened handles for the same canonical database path.
        let key = (
            self.inner.database_path.clone(),
            workspace_id.to_owned(),
            digest.to_owned(),
        );
        let mut locks = RESOURCE_INDEX_SNAPSHOT_OPERATION_LOCKS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(Mutex::new(()));
        locks.insert(key, Arc::downgrade(&lock));
        lock
    }

    fn resource_content_blob_operation_lock(
        &self,
        workspace_id: &str,
        digest: &str,
    ) -> Arc<Mutex<()>> {
        // Writers and the bounded Resource-content collector share this exact-object
        // lock across separately opened store handles for the same canonical database.
        let key = (
            self.inner.database_path.clone(),
            workspace_id.to_owned(),
            digest.to_owned(),
        );
        let mut locks = RESOURCE_CONTENT_BLOB_OPERATION_LOCKS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(Mutex::new(()));
        locks.insert(key, Arc::downgrade(&lock));
        lock
    }

    fn blob_operation_lock(&self, workspace_id: &str, digest: &str) -> Arc<Mutex<()>> {
        // Upload writers, expiry/purge, and the orphan collector coordinate across
        // separately opened store handles for the same canonical database path. The
        // litecoworkd instance lock remains the cross-process owner boundary.
        let key = (
            self.inner.database_path.clone(),
            workspace_id.to_owned(),
            digest.to_owned(),
        );
        let mut locks = RESOURCE_UPLOAD_BLOB_OPERATION_LOCKS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(Mutex::new(()));
        locks.insert(key, Arc::downgrade(&lock));
        lock
    }

    fn upload_session_lock(&self, workspace_id: &str, upload_id: &str) -> Arc<RwLock<()>> {
        // Chunk puts take a shared lease; expiry takes the exclusive lease before it
        // snapshots all accepted/reserved digests. This avoids serializing independent
        // chunk publication while closing the reservation-discovery race.
        let key = (
            self.inner.database_path.clone(),
            workspace_id.to_owned(),
            upload_id.to_owned(),
        );
        let mut locks = RESOURCE_UPLOAD_SESSION_LOCKS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(RwLock::new(()));
        locks.insert(key, Arc::downgrade(&lock));
        lock
    }

    fn create_request_lock(&self, principal_id: &str, request_id: &str) -> Arc<Mutex<()>> {
        // Coordinate separately opened handles in this process; the Runtime's
        // instance lock remains the cross-process owner boundary for this database.
        let key = (
            self.inner.database_path.clone(),
            principal_id.to_owned(),
            request_id.to_owned(),
        );
        let mut locks = CREATE_REQUEST_LOCKS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(Mutex::new(()));
        locks.insert(key, Arc::downgrade(&lock));
        lock
    }

    fn check_resource_upload_create_receipt(
        &self,
        request: &WorkspaceCreateRequest,
    ) -> Result<Option<ResourceUploadSessionRecord>, StoreError> {
        let request_digest = digest(&canonical_json(&request.request_payload)?);
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::CheckResourceUploadCreateReceipt {
                principal_id: request.principal_id.clone(),
                request_id: request.request_id.clone(),
                request_digest,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn check_resource_create_receipt(
        &self,
        request: &WorkspaceCreateRequest,
    ) -> Result<Option<CommittedResource>, StoreError> {
        let request_digest = digest(&canonical_json(&request.request_payload)?);
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::CheckResourceCreateReceipt {
                principal_id: request.principal_id.clone(),
                request_id: request.request_id.clone(),
                request_digest,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn resolve_commit_receipt_inner(
        &self,
        principal_id: &str,
        request_id: &str,
        session: &ResourceUploadSessionRecord,
    ) -> Result<Option<CommittedResource>, StoreError> {
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ResolveResourceUploadCommitReceipt {
                principal_id: principal_id.to_owned(),
                request_id: request_id.to_owned(),
                session: session.clone(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn get_for_chunk(
        &self,
        upload_id: &str,
    ) -> Result<Option<ResourceUploadSessionRecord>, StoreError> {
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetResourceUpload {
                workspace_id: String::new(),
                upload_id: upload_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn append_upload_chunk_blobs(
        &self,
        session: &ResourceUploadSessionRecord,
        content: &mut Vec<u8>,
    ) -> Result<(), StoreError> {
        let chunks = self.upload_chunk_refs(&session.workspace_id, &session.upload_id)?;
        for (index, blob, expected_digest, size) in chunks {
            let bytes = self.inner.blobs.get(
                &session.workspace_id,
                BlobPurpose::ResourceUploadChunk,
                &blob,
            )?;
            if blob.size_bytes != size
                || bytes.len() as u64 != size
                || digest(&bytes) != expected_digest
            {
                return Err(StoreError::Integrity(
                    "stored upload chunk failed verification".to_owned(),
                ));
            }
            let expected_offset = index.checked_mul(session.chunk_size_bytes).ok_or_else(|| {
                StoreError::Integrity("stored upload chunk index overflows".to_owned())
            })?;
            let range = session
                .received_ranges
                .iter()
                .find(|range| range.start_offset == expected_offset)
                .ok_or_else(|| {
                    StoreError::Integrity("stored upload chunk range is missing".to_owned())
                })?;
            if range.sha256 != expected_digest
                || range.end_offset_inclusive.saturating_add(1) != expected_offset + size
            {
                return Err(StoreError::Integrity(
                    "stored upload chunk does not match its indexed range".to_owned(),
                ));
            }
            content.extend_from_slice(&bytes);
        }
        Ok(())
    }

    fn upload_chunk_refs(
        &self,
        workspace_id: &str,
        upload_id: &str,
    ) -> Result<Vec<(u64, BlobRef, String, u64)>, StoreError> {
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetResourceUploadChunks {
                workspace_id: workspace_id.to_owned(),
                upload_id: upload_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn upload_blob_digests(
        &self,
        workspace_id: &str,
        upload_id: &str,
    ) -> Result<Vec<String>, StoreError> {
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetResourceUploadBlobDigests {
                workspace_id: workspace_id.to_owned(),
                upload_id: upload_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn finish_upload_result(
        &self,
        session: ResourceUploadSessionRecord,
        committed: CommittedResource,
    ) -> Result<CommittedResourceUpload, StoreError> {
        Ok(CommittedResourceUpload {
            session,
            resource: committed.resource,
            revision: committed.revision,
            event: committed.event,
        })
    }

    fn fail_upload_integrity(
        &self,
        session: &ResourceUploadSessionRecord,
        event: EventDraft,
    ) -> Result<ResourceUploadSessionRecord, StoreError> {
        let mut failed = session.clone();
        failed.state = ResourceUploadState::Failed;
        failed.version = session
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Invalid("upload lifecycle version overflow".to_owned()))?;
        let state_bytes = canonical_json(&failed)?;
        let state_blob = self.inner.blobs.put(
            &failed.workspace_id,
            BlobPurpose::AggregateState,
            &state_bytes,
            STATE_MEDIA_TYPE,
        )?;
        let state_ref = AggregateStateRef {
            blob: state_blob,
            entity_revision: failed.version,
            record_schema_version: 1,
        };
        if event.workspace_id != failed.workspace_id
            || event.entity_type != "ResourceUpload"
            || event.entity_id != failed.upload_id
            || event.entity_revision != failed.version
            || event.event_type != "resource.upload.status.changed.v1"
            || event.payload.get("upload_id").and_then(Value::as_str)
                != Some(failed.upload_id.as_str())
            || event.payload.get("from").and_then(Value::as_str) != Some("CONTENT_RECEIVED")
            || event.payload.get("to").and_then(Value::as_str) != Some("FAILED")
            || event.payload.get("reason_code").and_then(Value::as_str)
                != Some("UPLOAD_CONTENT_INTEGRITY_FAILED")
            || event
                .payload
                .get("aggregate_version")
                .and_then(Value::as_u64)
                != Some(failed.version)
        {
            return Err(StoreError::Invalid(
                "Resource upload failure event is invalid".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::FailResourceUpload {
                expected_version: session.version,
                expected_progress_version: session.progress_version,
                failed,
                draft: event,
                state_ref,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }
}

fn validate_upload_chunk(
    session: &ResourceUploadSessionRecord,
    chunk: &ResourceUploadChunkInput,
) -> Result<(), StoreError> {
    validate_upload_chunk_geometry(session, chunk)?;
    if session.expected_digest.is_none()
        || session.expected_size_bytes > 104_857_600
        || session.chunk_size_bytes == 0
        || session.chunk_size_bytes > 4_194_304
        || !matches!(
            session.state,
            ResourceUploadState::Open
                | ResourceUploadState::ContentReceived
                | ResourceUploadState::Committed
        )
        || chunk.received_at >= session.expires_at
    {
        return Err(StoreError::Invalid(
            "Resource upload session is not resumable or has expired".to_owned(),
        ));
    }
    Ok(())
}

fn validate_upload_chunk_geometry(
    session: &ResourceUploadSessionRecord,
    chunk: &ResourceUploadChunkInput,
) -> Result<(), StoreError> {
    let expected_start = chunk
        .chunk_index
        .checked_mul(session.chunk_size_bytes)
        .ok_or_else(|| StoreError::Invalid("chunk index is out of range".to_owned()))?;
    let expected_end_exclusive = expected_start
        .saturating_add(session.chunk_size_bytes)
        .min(session.expected_size_bytes);
    if chunk.upload_id != session.upload_id
        || chunk.content.is_empty()
        || chunk.content_range.total_size_bytes != session.expected_size_bytes
        || chunk.content_range.start_offset != expected_start
        || expected_end_exclusive <= expected_start
        || chunk.content_range.end_offset_inclusive.checked_add(1) != Some(expected_end_exclusive)
        || chunk.content.len() as u64 != expected_end_exclusive - expected_start
        || chunk.sha256 != digest(&chunk.content)
    {
        return Err(StoreError::Invalid(
            "Resource upload chunk range or digest is invalid".to_owned(),
        ));
    }
    Ok(())
}

fn predict_content_received_session(
    session: &ResourceUploadSessionRecord,
    chunk: &ResourceUploadChunkInput,
) -> Result<Option<ResourceUploadSessionRecord>, StoreError> {
    if session.state != ResourceUploadState::Open
        || session.received_ranges.iter().any(|range| {
            range.start_offset == chunk.content_range.start_offset
                && range.end_offset_inclusive == chunk.content_range.end_offset_inclusive
                && range.sha256 == chunk.sha256
        })
    {
        return Ok(None);
    }
    let mut completed = session.clone();
    completed
        .received_ranges
        .push(storage_core::ResourceUploadRange {
            start_offset: chunk.content_range.start_offset,
            end_offset_inclusive: chunk.content_range.end_offset_inclusive,
            sha256: chunk.sha256.clone(),
        });
    completed
        .received_ranges
        .sort_by_key(|range| range.start_offset);
    let mut next_missing_offset = 0_u64;
    for range in &completed.received_ranges {
        if range.start_offset != next_missing_offset {
            break;
        }
        next_missing_offset = range.end_offset_inclusive.saturating_add(1);
    }
    if next_missing_offset != session.expected_size_bytes {
        return Ok(None);
    }
    completed.state = ResourceUploadState::ContentReceived;
    completed.version = session
        .version
        .checked_add(1)
        .ok_or_else(|| StoreError::Invalid("upload lifecycle version overflow".to_owned()))?;
    completed.next_missing_offset = next_missing_offset;
    Ok(Some(completed))
}

