impl AgentHostStore for SqliteWorkspaceStore {
    fn create_agent_host_instance(
        &self,
        mut host: AgentHostInstanceRecord,
    ) -> Result<(), StoreError> {
        host.started_at = canonicalize_utc_timestamp(&host.started_at)?;
        host.last_used_at = canonicalize_utc_timestamp(&host.last_used_at)?;
        host.idle_since = host
            .idle_since
            .as_deref()
            .map(canonicalize_utc_timestamp)
            .transpose()?;
        validate_agent_host_instance(&host)?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::CreateAgentHostInstance {
                host,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn transition_agent_host_instance(
        &self,
        runtime_id: &str,
        runtime_incarnation_id: &str,
        host_instance_id: &str,
        expected_state: &str,
        next_state: &str,
        occurred_at: &str,
        process_identity_ref: Option<&str>,
    ) -> Result<AgentHostInstanceRecord, StoreError> {
        validate_nonempty(&[runtime_id, runtime_incarnation_id, host_instance_id])?;
        let occurred_at = canonicalize_utc_timestamp(occurred_at)?;
        if !valid_agent_host_transition(expected_state, next_state)
            || process_identity_ref
                .is_some_and(|value| value.len() > 512 || value.chars().any(char::is_control))
        {
            return Err(StoreError::Invalid(
                "AgentHostInstance transition is invalid".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::TransitionAgentHostInstance {
                runtime_id: runtime_id.to_owned(),
                runtime_incarnation_id: runtime_incarnation_id.to_owned(),
                host_instance_id: host_instance_id.to_owned(),
                expected_state: expected_state.to_owned(),
                next_state: next_state.to_owned(),
                occurred_at,
                process_identity_ref: process_identity_ref.map(str::to_owned),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn get_agent_host_instance(
        &self,
        runtime_id: &str,
        runtime_incarnation_id: &str,
        host_instance_id: &str,
    ) -> Result<Option<AgentHostInstanceRecord>, StoreError> {
        validate_nonempty(&[runtime_id, runtime_incarnation_id, host_instance_id])?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetAgentHostInstance {
                runtime_id: runtime_id.to_owned(),
                runtime_incarnation_id: runtime_incarnation_id.to_owned(),
                host_instance_id: host_instance_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn list_agent_host_instances(
        &self,
        runtime_id: &str,
        runtime_incarnation_id: &str,
    ) -> Result<Vec<AgentHostInstanceRecord>, StoreError> {
        validate_nonempty(&[runtime_id, runtime_incarnation_id])?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ListAgentHostInstances {
                runtime_id: runtime_id.to_owned(),
                runtime_incarnation_id: runtime_incarnation_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn list_prior_agent_host_instances(
        &self,
        runtime_id: &str,
        current_runtime_incarnation_id: &str,
        after_started_at: Option<&str>,
        after_host_instance_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<AgentHostInstanceRecord>, StoreError> {
        validate_nonempty(&[runtime_id, current_runtime_incarnation_id])?;
        if limit == 0
            || limit > 100
            || after_started_at.is_some() != after_host_instance_id.is_some()
            || after_started_at.is_some_and(str::is_empty)
            || after_host_instance_id.is_some_and(str::is_empty)
        {
            return Err(StoreError::Invalid(
                "prior AgentHostInstance page request is invalid".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ListPriorAgentHostInstances {
                runtime_id: runtime_id.to_owned(),
                current_runtime_incarnation_id: current_runtime_incarnation_id.to_owned(),
                after_started_at: after_started_at.map(str::to_owned),
                after_host_instance_id: after_host_instance_id.map(str::to_owned),
                limit,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }
}

impl TaskStore for SqliteWorkspaceStore {
    fn create_task(
        &self,
        mut commit: TaskCreateCommit,
    ) -> Result<storage_core::CommittedTask, StoreError> {
        canonicalize_task_timestamps(&mut commit)?;
        validate_task_create_commit(&commit)?;
        let idempotency_payload = commit
            .idempotency_payload
            .as_ref()
            .unwrap_or(&commit.request.request_payload);
        if let Some(receipt) = self.get_task_create_receipt(
            &commit.request.principal_id,
            &commit.request.request_id,
            idempotency_payload,
        )? {
            if receipt.view.task.workspace_id != commit.task.workspace_id {
                return Err(StoreError::Conflict {
                    expected: None,
                    actual: None,
                });
            }
            return Ok(receipt);
        }
        commit.initial_spec_revision.delegation_policy_snapshot =
            Some(self.resolve_task_delegation_policy_before_blob(
                &commit.request.principal_id,
                &commit.task.workspace_id,
                commit.task.origin_coworker_id.as_deref(),
                commit.task.origin_coworker_revision,
                &commit.initial_spec_revision.created_at,
            )?);
        let snapshot = TaskAggregateSnapshot {
            task: commit.task.clone(),
            current_spec_revision: commit.initial_spec_revision.clone(),
            current_plan_revision: None,
            current_steps: Vec::new(),
        };
        let state_bytes = canonical_json(&snapshot)?;
        let state_blob = self.inner.blobs.put(
            &commit.task.workspace_id,
            BlobPurpose::AggregateState,
            &state_bytes,
            TASK_STATE_MEDIA_TYPE,
        )?;
        if state_blob.size_bytes != state_bytes.len() as u64
            || self.inner.blobs.get(
                &commit.task.workspace_id,
                BlobPurpose::AggregateState,
                &state_blob,
            )? != state_bytes
        {
            return Err(StoreError::Integrity(
                "Task aggregate state failed blob verification".to_owned(),
            ));
        }
        let state_ref = AggregateStateRef {
            blob: state_blob,
            entity_revision: commit.task.version,
            record_schema_version: 1,
        };
        let occurrence_state_refs = commit
            .automation_admission
            .as_ref()
            .map(|admission| {
                build_automation_occurrence_snapshots(admission, &commit.task).and_then(
                    |snapshots| {
                        snapshots
                            .into_iter()
                            .enumerate()
                            .map(|(index, snapshot)| {
                                let bytes = canonical_json(&snapshot)?;
                                let blob = self.inner.blobs.put(
                                    &commit.task.workspace_id,
                                    BlobPurpose::AggregateState,
                                    &bytes,
                                    "application/vnd.litecow.automation-occurrence+json",
                                )?;
                                if blob.size_bytes != bytes.len() as u64
                                    || self.inner.blobs.get(
                                        &commit.task.workspace_id,
                                        BlobPurpose::AggregateState,
                                        &blob,
                                    )? != bytes
                                {
                                    return Err(StoreError::Integrity(
                                        "AutomationOccurrence snapshot failed blob verification"
                                            .to_owned(),
                                    ));
                                }
                                Ok(AggregateStateRef {
                                    blob,
                                    entity_revision: index as u64 + 1,
                                    record_schema_version: 1,
                                })
                            })
                            .collect::<Result<Vec<_>, StoreError>>()?
                            .try_into()
                            .map_err(|_| {
                                StoreError::Integrity(
                                    "AutomationOccurrence snapshot count is invalid".to_owned(),
                                )
                            })
                    },
                )
            })
            .transpose()?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::CreateTask {
                commit: Box::new(commit),
                state_ref,
                occurrence_state_refs,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn get_task_create_receipt(
        &self,
        principal_id: &str,
        request_id: &str,
        request_payload: &Value,
    ) -> Result<Option<storage_core::CommittedTask>, StoreError> {
        validate_nonempty(&[principal_id, request_id])?;
        let request_digest = digest(&canonical_json(request_payload)?);
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetTaskCreateReceipt {
                principal_id: principal_id.to_owned(),
                request_id: request_id.to_owned(),
                request_digest,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn get_task_spec_revision_receipt(
        &self,
        principal_id: &str,
        request_id: &str,
        request_payload: &Value,
    ) -> Result<Option<CommittedTaskSpecRevision>, StoreError> {
        validate_nonempty(&[principal_id, request_id])?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetTaskSpecRevisionReceipt {
                principal_id: principal_id.to_owned(),
                request_id: request_id.to_owned(),
                request_payload: request_payload.clone(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn revise_task_spec(
        &self,
        mut commit: TaskSpecRevisionCommit,
    ) -> Result<CommittedTaskSpecRevision, StoreError> {
        commit.task_spec_revision.created_at =
            canonicalize_utc_timestamp(&commit.task_spec_revision.created_at)?;
        commit.event.recorded_at = canonicalize_utc_timestamp(&commit.event.recorded_at)?;
        validate_task_spec_revision_commit(&commit)?;
        if let Some(receipt) = self.get_task_spec_revision_receipt(
            &commit.request.principal_id,
            &commit.request.request_id,
            &commit.request.request_payload,
        )? {
            return Ok(receipt);
        }
        let current = self
            .get_task(&commit.task.workspace_id, &commit.task.task_id)?
            .ok_or(StoreError::NotFound)?;
        if current.task.version != commit.expected_task_version
            || current.task.current_spec_revision.checked_add(1)
                != Some(commit.task_spec_revision.revision)
        {
            return Err(StoreError::Conflict {
                expected: Some(commit.expected_task_version),
                actual: Some(current.task.version),
            });
        }
        commit.task_spec_revision.delegation_policy_snapshot =
            Some(self.resolve_task_delegation_policy_before_blob(
                &commit.request.principal_id,
                &commit.task.workspace_id,
                current.task.origin_coworker_id.as_deref(),
                current.task.origin_coworker_revision,
                &commit.task_spec_revision.created_at,
            )?);
        let spec_digest = digest(&canonical_json(&commit.task_spec_revision)?);
        let Some(payload) = commit.event.payload.as_object_mut() else {
            return Err(StoreError::Invalid(
                "TaskSpec revision event payload is invalid".to_owned(),
            ));
        };
        payload.insert("spec_digest".to_owned(), Value::String(spec_digest));
        validate_task_spec_revision_commit(&commit)?;
        let snapshot = TaskAggregateSnapshot {
            task: commit.task.clone(),
            current_spec_revision: commit.task_spec_revision.clone(),
            current_plan_revision: None,
            current_steps: Vec::new(),
        };
        let state_bytes = canonical_json(&snapshot)?;
        let state_blob = self.inner.blobs.put(
            &commit.task.workspace_id,
            BlobPurpose::AggregateState,
            &state_bytes,
            TASK_STATE_MEDIA_TYPE,
        )?;
        if state_blob.size_bytes != state_bytes.len() as u64
            || self.inner.blobs.get(
                &commit.task.workspace_id,
                BlobPurpose::AggregateState,
                &state_blob,
            )? != state_bytes
        {
            return Err(StoreError::Integrity(
                "revised Task aggregate state failed verification".to_owned(),
            ));
        }
        let state_ref = AggregateStateRef {
            blob: state_blob,
            entity_revision: commit.task.version,
            record_schema_version: 1,
        };
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ReviseTaskSpec {
                commit: Box::new(commit),
                state_ref,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn commit_task_lead_handoff(
        &self,
        mut commit: TaskLeadHandoffCommit,
    ) -> Result<CommittedTaskLeadHandoff, StoreError> {
        commit.event.recorded_at = canonicalize_utc_timestamp(&commit.event.recorded_at)?;
        let request_digest = digest(&canonical_json(&commit.request_payload)?);
        let (reply_sender, reply_receiver) = mpsc::channel();
        if let Some(mut receipt) = self.execute_command(
            Command::GetTaskLeadHandoffReceipt {
                request_scope_id: commit.request_scope_id.clone(),
                request_id: commit.request_id.clone(),
                request_digest: request_digest.clone(),
                reply: reply_sender,
            },
            reply_receiver,
        )? {
            receipt.replayed = true;
            return Ok(receipt);
        }

        // Build an immutable candidate snapshot outside the SQLite writer. The
        // transaction below fences it against the exact Task version and spec head;
        // a racing mutation fails CAS and cannot publish this blob as current state.
        let mut view = self
            .get_task(&commit.workspace_id, &commit.task_id)?
            .ok_or(StoreError::NotFound)?;
        if view.task.version != commit.expected_task_version
            || view.task.current_spec_revision != commit.expected_task_spec_revision
        {
            return Err(StoreError::Conflict {
                expected: Some(commit.expected_task_version),
                actual: Some(view.task.version),
            });
        }
        view.task.lead_agent_binding_id = commit.target_agent_binding_id.clone();
        view.task.version = commit
            .expected_task_version
            .checked_add(1)
            .ok_or_else(|| StoreError::Integrity("Task version exhausted".to_owned()))?;
        view.task.updated_at = commit.event.recorded_at.clone();

        let current_plan_revision = view
            .task
            .current_plan_revision
            .map(|revision| {
                self.list_plan_revisions(&commit.workspace_id, &commit.task_id)?
                    .into_iter()
                    .find(|plan| plan.revision == revision)
                    .ok_or_else(|| {
                        StoreError::Integrity("Task current plan revision is missing".to_owned())
                    })
            })
            .transpose()?;
        let current_steps = self.list_steps(
            &commit.workspace_id,
            &commit.task_id,
            view.task.current_plan_revision,
        )?;
        let snapshot = TaskAggregateSnapshot {
            task: view.task.clone(),
            current_spec_revision: view.current_spec_revision,
            current_plan_revision,
            current_steps,
        };
        let state_bytes = canonical_json(&snapshot)?;
        let state_blob = self.inner.blobs.put(
            &commit.workspace_id,
            BlobPurpose::AggregateState,
            &state_bytes,
            TASK_STATE_MEDIA_TYPE,
        )?;
        if state_blob.size_bytes != state_bytes.len() as u64
            || self.inner.blobs.get(
                &commit.workspace_id,
                BlobPurpose::AggregateState,
                &state_blob,
            )? != state_bytes
        {
            return Err(StoreError::Integrity(
                "Task lead handoff aggregate state failed verification".to_owned(),
            ));
        }
        let state_ref = AggregateStateRef {
            blob: state_blob,
            entity_revision: view.task.version,
            record_schema_version: 1,
        };
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::CommitTaskLeadHandoff {
                commit: Box::new(commit),
                state_ref,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn accept_initial_plan(
        &self,
        commit: PlanAcceptanceCommit,
    ) -> Result<PlanAcceptance, StoreError> {
        self.accept_initial_plan_inner(commit, None)
    }

    fn accept_initial_plan_with_proposal(
        &self,
        commit: PlanAcceptanceCommit,
        consume: storage_core::ConsumePendingPlanProposal,
    ) -> Result<PlanAcceptance, StoreError> {
        self.accept_initial_plan_inner(commit, Some(Box::new(consume)))
    }

    fn list_plan_revisions(
        &self,
        workspace_id: &str,
        task_id: &str,
    ) -> Result<Vec<PlanRevisionRecord>, StoreError> {
        validate_nonempty(&[workspace_id, task_id])?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ListPlanRevisions {
                workspace_id: workspace_id.to_owned(),
                task_id: task_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn list_steps(
        &self,
        workspace_id: &str,
        task_id: &str,
        plan_revision: Option<u64>,
    ) -> Result<Vec<StepRecord>, StoreError> {
        validate_nonempty(&[workspace_id, task_id])?;
        if plan_revision == Some(0) {
            return Err(StoreError::Invalid(
                "PlanRevision must be positive".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ListSteps {
                workspace_id: workspace_id.to_owned(),
                task_id: task_id.to_owned(),
                plan_revision,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn get_task(&self, workspace_id: &str, task_id: &str) -> Result<Option<TaskView>, StoreError> {
        if workspace_id.trim().is_empty() || task_id.trim().is_empty() {
            return Err(StoreError::Invalid(
                "Task identity must not be empty".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetTask {
                workspace_id: workspace_id.to_owned(),
                task_id: task_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    /// Owner-directed cancel fence: CAS the Task to `CANCEL_REQUESTED` under If-Match.
    /// Does not wait for Attempt/process quiescence (005-T11); returns the fenced status.


    fn list_task_spec_revisions(
        &self,
        workspace_id: &str,
        task_id: &str,
    ) -> Result<Vec<TaskSpecRevisionRecord>, StoreError> {
        validate_nonempty(&[workspace_id, task_id])?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ListTaskSpecRevisions {
                workspace_id: workspace_id.to_owned(),
                task_id: task_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn list_tasks_page(
        &self,
        workspace_id: &str,
        status: Option<&str>,
        conversation_id: Option<&str>,
        after_created_at: Option<&str>,
        after_task_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<TaskSummaryRecord>, StoreError> {
        const TASK_STATUSES: &[&str] = &[
            "READY",
            "RUNNING",
            "WAITING_USER",
            "BLOCKED",
            "VERIFYING",
            "NEEDS_USER",
            "INCOMPLETE",
            "PAUSE_REQUESTED",
            "PAUSED",
            "COMPLETED",
            "FAILED",
            "CANCEL_REQUESTED",
            "CANCELLED",
        ];
        if workspace_id.trim().is_empty()
            || status.is_some_and(|value| !TASK_STATUSES.contains(&value))
            || conversation_id.is_some_and(|value| value.trim().is_empty())
            || !(1..=201).contains(&limit)
            || after_created_at.is_some() != after_task_id.is_some()
        {
            return Err(StoreError::Invalid("Task page query is invalid".to_owned()));
        }
        let canonical_cursor = after_created_at
            .map(canonicalize_utc_timestamp)
            .transpose()?;
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ListTasksPage {
                workspace_id: workspace_id.to_owned(),
                status: status.map(str::to_owned),
                conversation_id: conversation_id.map(str::to_owned),
                after_created_at: canonical_cursor,
                after_task_id: after_task_id.map(str::to_owned),
                limit,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }
}
